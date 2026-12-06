//! Transaction journal of one update run (types, validation, atomic file I/O).
//!
//! The journal lives in the distribution's data folder, never inside the folder
//! that is replaced. It records enough to recover from a crash at any point;
//! the decision itself is the pure function in [`super::recovery`].

use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::channel::Channel;

pub const JOURNAL_SCHEMA: u32 = 1;
/// A journal is a few hundred bytes; anything larger is rejected unread.
pub const MAX_JOURNAL_BYTES: u64 = 64 * 1024;
const MAX_VERSION_BYTES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalPhase {
    Downloading,
    /// Signature and SHA-256 passed (F9.3); staged files exist.
    Verified,
    /// A backup of the installed state is complete and recorded.
    Prepared,
    WaitingForExit,
    /// The replacement started. Requires a complete backup.
    Installing,
    /// The replacement finished; the new version has not reported healthy yet.
    Installed,
    Healthy,
    RollingBack,
    RolledBack,
    Failed,
}

impl JournalPhase {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            JournalPhase::Healthy | JournalPhase::RolledBack | JournalPhase::Failed
        )
    }

    fn rank(self) -> Option<u8> {
        Some(match self {
            JournalPhase::Downloading => 0,
            JournalPhase::Verified => 1,
            JournalPhase::Prepared => 2,
            JournalPhase::WaitingForExit => 3,
            JournalPhase::Installing => 4,
            JournalPhase::Installed => 5,
            JournalPhase::Healthy => 6,
            _ => return None,
        })
    }

    /// A phase after which files may already differ from the installed version.
    fn replacement_started(self) -> bool {
        matches!(self, JournalPhase::Installing | JournalPhase::Installed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupRecord {
    /// Folder holding the snapshot (files, registry export, shortcut).
    pub location: String,
    /// Written only after every item of the snapshot was verified.
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Journal {
    pub schema_version: u32,
    pub channel: Channel,
    pub from_version: String,
    pub to_version: String,
    pub phase: JournalPhase,
    /// Number of attempts of this target version, starting at 1.
    pub attempt: u32,
    pub started_unix: i64,
    pub updated_unix: i64,
    pub staged: Option<String>,
    pub backup: Option<BackupRecord>,
}

#[derive(Debug)]
pub enum JournalError {
    Io(std::io::Error),
    TooLarge,
    Malformed,
    UnsupportedSchema(u32),
    /// The journal violates an invariant (hand-edited or corrupted).
    Invalid(&'static str),
    BadPhaseOrder {
        from: JournalPhase,
        to: JournalPhase,
    },
    UnfinishedTransaction,
}

impl std::fmt::Display for JournalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JournalError::Io(error) => write!(f, "journal I/O error: {error}"),
            JournalError::TooLarge => f.write_str("journal is too large"),
            JournalError::Malformed => f.write_str("journal is not valid JSON"),
            JournalError::UnsupportedSchema(version) => {
                write!(f, "unsupported journal schema {version}")
            }
            JournalError::Invalid(reason) => write!(f, "invalid journal: {reason}"),
            JournalError::BadPhaseOrder { from, to } => {
                write!(f, "journal cannot move from {from:?} to {to:?}")
            }
            JournalError::UnfinishedTransaction => {
                f.write_str("an unfinished update transaction exists")
            }
        }
    }
}

impl std::error::Error for JournalError {}

impl From<std::io::Error> for JournalError {
    fn from(error: std::io::Error) -> Self {
        JournalError::Io(error)
    }
}

impl Journal {
    pub fn new(channel: Channel, from_version: &str, to_version: &str, now_unix: i64) -> Self {
        Journal {
            schema_version: JOURNAL_SCHEMA,
            channel,
            from_version: from_version.to_string(),
            to_version: to_version.to_string(),
            phase: JournalPhase::Downloading,
            attempt: 1,
            started_unix: now_unix,
            updated_unix: now_unix,
            staged: None,
            backup: None,
        }
    }

    /// Moves to `next`. Forward-only along the happy path; a rollback may start
    /// only after the replacement began; any other non-terminal phase may fail.
    /// Terminal phases never change.
    pub fn advance(&mut self, next: JournalPhase, now_unix: i64) -> Result<(), JournalError> {
        let bad = || JournalError::BadPhaseOrder {
            from: self.phase,
            to: next,
        };
        if self.phase.is_terminal() {
            return Err(bad());
        }
        let allowed = match next {
            JournalPhase::RollingBack => self.phase.replacement_started(),
            JournalPhase::RolledBack => self.phase == JournalPhase::RollingBack,
            // A started replacement must be rolled back, never just "failed".
            JournalPhase::Failed => {
                !self.phase.replacement_started() && self.phase != JournalPhase::RollingBack
            }
            _ => match (self.phase.rank(), next.rank()) {
                (Some(current), Some(target)) => target == current + 1,
                _ => false,
            },
        };
        if !allowed {
            return Err(bad());
        }
        if next == JournalPhase::Installing && !self.backup_complete() {
            return Err(JournalError::Invalid(
                "backup must be complete before installing",
            ));
        }
        self.phase = next;
        self.updated_unix = now_unix;
        Ok(())
    }

    pub fn backup_complete(&self) -> bool {
        self.backup.as_ref().is_some_and(|backup| backup.complete)
    }

    pub fn validate(&self) -> Result<(), JournalError> {
        if self.schema_version != JOURNAL_SCHEMA {
            return Err(JournalError::UnsupportedSchema(self.schema_version));
        }
        for version in [&self.from_version, &self.to_version] {
            if version.is_empty() || version.len() > MAX_VERSION_BYTES {
                return Err(JournalError::Invalid("version length"));
            }
        }
        if self.attempt == 0 {
            return Err(JournalError::Invalid("attempt"));
        }
        if self.updated_unix < self.started_unix {
            return Err(JournalError::Invalid("timestamps"));
        }
        if self.phase.replacement_started() && !self.backup_complete() {
            return Err(JournalError::Invalid(
                "replacement without a complete backup",
            ));
        }
        Ok(())
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, JournalError> {
        self.validate()?;
        serde_json::to_vec_pretty(self).map_err(|_| JournalError::Malformed)
    }

    pub fn parse(bytes: &[u8]) -> Result<Journal, JournalError> {
        if bytes.len() as u64 > MAX_JOURNAL_BYTES {
            return Err(JournalError::TooLarge);
        }
        let journal: Journal =
            serde_json::from_slice(bytes).map_err(|_| JournalError::Malformed)?;
        journal.validate()?;
        Ok(journal)
    }

    /// Atomic replace: write a sibling temp file, flush it, rename over the
    /// journal. A crash leaves either the old or the new journal, never a mix.
    pub fn write_atomic(&self, path: &Path) -> Result<(), JournalError> {
        let bytes = self.to_bytes()?;
        let temp = path.with_extension("json.tmp");
        {
            let mut file = std::fs::File::create(&temp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        std::fs::rename(&temp, path)?;
        Ok(())
    }

    /// `Ok(None)` when no journal exists. A leftover `.tmp` file is ignored.
    pub fn read(path: &Path) -> Result<Option<Journal>, JournalError> {
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if metadata.len() > MAX_JOURNAL_BYTES {
            return Err(JournalError::TooLarge);
        }
        Journal::parse(&std::fs::read(path)?).map(Some)
    }
}

/// A new transaction may start only when none is unfinished.
pub fn can_begin_transaction(existing: Option<&Journal>) -> Result<(), JournalError> {
    match existing {
        Some(journal) if !journal.phase.is_terminal() => Err(JournalError::UnfinishedTransaction),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backup(complete: bool) -> BackupRecord {
        BackupRecord {
            location: "backup-0.5.0".into(),
            complete,
        }
    }

    fn journal() -> Journal {
        Journal::new(Channel::WindowsInstaller, "0.5.0", "0.5.1", 1_000)
    }

    fn happy_path() -> Journal {
        let mut journal = journal();
        journal.advance(JournalPhase::Verified, 1_001).unwrap();
        journal.backup = Some(backup(true));
        journal.advance(JournalPhase::Prepared, 1_002).unwrap();
        journal
            .advance(JournalPhase::WaitingForExit, 1_003)
            .unwrap();
        journal.advance(JournalPhase::Installing, 1_004).unwrap();
        journal.advance(JournalPhase::Installed, 1_005).unwrap();
        journal
    }

    #[test]
    fn happy_path_runs_in_order_and_ends_healthy() {
        let mut journal = happy_path();
        journal.advance(JournalPhase::Healthy, 1_006).unwrap();
        assert!(journal.phase.is_terminal());
        assert_eq!(journal.updated_unix, 1_006);
    }

    #[test]
    fn phases_cannot_skip_repeat_or_go_back() {
        let mut journal = journal();
        for target in [
            JournalPhase::Prepared,
            JournalPhase::Installing,
            JournalPhase::Downloading,
            JournalPhase::Healthy,
            JournalPhase::RollingBack,
            JournalPhase::RolledBack,
        ] {
            assert!(
                matches!(
                    journal.advance(target, 2_000),
                    Err(JournalError::BadPhaseOrder { .. })
                ),
                "{target:?}"
            );
        }
        assert_eq!(journal.phase, JournalPhase::Downloading);
        assert_eq!(journal.updated_unix, 1_000);
    }

    #[test]
    fn installing_requires_a_complete_backup() {
        let mut journal = journal();
        journal.advance(JournalPhase::Verified, 1_000).unwrap();
        journal.backup = Some(backup(false));
        journal.advance(JournalPhase::Prepared, 1_001).unwrap();
        journal
            .advance(JournalPhase::WaitingForExit, 1_002)
            .unwrap();
        assert!(matches!(
            journal.advance(JournalPhase::Installing, 1_003),
            Err(JournalError::Invalid(_))
        ));
        assert_eq!(journal.phase, JournalPhase::WaitingForExit);
    }

    #[test]
    fn a_started_replacement_rolls_back_instead_of_failing() {
        let mut installing = happy_path();
        assert!(installing.advance(JournalPhase::Failed, 2_000).is_err());
        installing
            .advance(JournalPhase::RollingBack, 2_001)
            .unwrap();
        assert!(installing.advance(JournalPhase::Failed, 2_002).is_err());
        installing.advance(JournalPhase::RolledBack, 2_003).unwrap();
        // Terminal: nothing moves any more.
        assert!(installing.advance(JournalPhase::Healthy, 2_004).is_err());

        let mut early = journal();
        early.advance(JournalPhase::Failed, 2_000).unwrap();
        assert!(early.advance(JournalPhase::Verified, 2_001).is_err());
        let mut no_replacement = journal();
        assert!(
            no_replacement
                .advance(JournalPhase::RollingBack, 1_001)
                .is_err()
        );
    }

    #[test]
    fn serialization_round_trips_through_an_atomic_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("update-journal.json");
        assert!(Journal::read(&path).unwrap().is_none());
        let journal = happy_path();
        journal.write_atomic(&path).unwrap();
        assert_eq!(Journal::read(&path).unwrap().unwrap(), journal);
        // Overwrite is atomic and leaves no temp file behind.
        let mut next = journal.clone();
        next.advance(JournalPhase::Healthy, 3_000).unwrap();
        next.write_atomic(&path).unwrap();
        assert_eq!(Journal::read(&path).unwrap().unwrap(), next);
        assert!(!dir.path().join("update-journal.json.tmp").exists());
    }

    #[test]
    fn interrupted_write_leaves_the_previous_journal_readable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("update-journal.json");
        let journal = happy_path();
        journal.write_atomic(&path).unwrap();
        // A crash mid-write leaves a truncated temp file and the old journal.
        std::fs::write(dir.path().join("update-journal.json.tmp"), b"{\"schema_ver").unwrap();
        assert_eq!(Journal::read(&path).unwrap().unwrap(), journal);
        // The next write replaces the stale temp file.
        journal.write_atomic(&path).unwrap();
        assert_eq!(Journal::read(&path).unwrap().unwrap(), journal);
    }

    #[test]
    fn corrupt_or_hostile_journals_are_rejected() {
        let good = happy_path();
        let bytes = good.to_bytes().unwrap();
        assert!(matches!(
            Journal::parse(&bytes[..bytes.len() / 2]),
            Err(JournalError::Malformed)
        ));
        assert!(matches!(
            Journal::parse(&vec![b' '; MAX_JOURNAL_BYTES as usize + 1]),
            Err(JournalError::TooLarge)
        ));
        let mut future = good.clone();
        future.schema_version = 2;
        assert!(matches!(
            Journal::parse(&serde_json::to_vec(&future).unwrap()),
            Err(JournalError::UnsupportedSchema(2))
        ));
        let mut no_backup = good.clone();
        no_backup.backup = None;
        assert!(matches!(
            Journal::parse(&serde_json::to_vec(&no_backup).unwrap()),
            Err(JournalError::Invalid(_))
        ));
        let mut empty = journal();
        empty.to_version.clear();
        assert!(matches!(
            Journal::parse(&serde_json::to_vec(&empty).unwrap()),
            Err(JournalError::Invalid(_))
        ));
        let mut time_travel = journal();
        time_travel.updated_unix = 1;
        assert!(Journal::parse(&serde_json::to_vec(&time_travel).unwrap()).is_err());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j.json");
        std::fs::write(&path, vec![b'x'; MAX_JOURNAL_BYTES as usize + 1]).unwrap();
        assert!(matches!(Journal::read(&path), Err(JournalError::TooLarge)));
    }

    #[test]
    fn a_new_transaction_waits_for_the_unfinished_one() {
        assert!(can_begin_transaction(None).is_ok());
        assert!(matches!(
            can_begin_transaction(Some(&journal())),
            Err(JournalError::UnfinishedTransaction)
        ));
        let mut finished = journal();
        finished.advance(JournalPhase::Failed, 1_001).unwrap();
        assert!(can_begin_transaction(Some(&finished)).is_ok());
        let mut healthy = happy_path();
        healthy.advance(JournalPhase::Healthy, 1_010).unwrap();
        assert!(can_begin_transaction(Some(&healthy)).is_ok());
    }
}
