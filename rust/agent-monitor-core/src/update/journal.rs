//! Transaction journal of one update run (types, validation, atomic file I/O).
//!
//! The journal lives in the distribution's data folder, never inside the folder
//! that is replaced. It records enough to recover from a crash at any point;
//! the decision itself is the pure function in [`super::recovery`].
//!
//! A journal is **untrusted input**: it is a file a crash, a bug or another
//! process may have damaged. It stores no paths, only [`TxName`] components
//! derived from its own channel and versions (see [`super::paths`]), and every
//! invariant is re-validated on read.

use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::channel::Channel;
use super::paths::{
    PathError, TxId, TxName, expected_backup_name, expected_staged_name, validate_version,
};
use super::policy::retry_blocked;

pub const JOURNAL_SCHEMA: u32 = 1;
/// A journal is a few hundred bytes; anything larger is rejected unread.
pub const MAX_JOURNAL_BYTES: u64 = 64 * 1024;

/// What failed. Each phase accepts exactly one kind (see
/// [`JournalPhase::permitted_failures`]); a mismatching report is a bug in the
/// caller and is rejected instead of being recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    Check,
    Download,
    Verify,
    Prepare,
    Install,
    Relaunch,
}

impl FailureKind {
    /// Failures that block a new attempt of the same version for 24 hours (and,
    /// after `MAX_ATTEMPTS`, until a newer version exists). A failed check
    /// belongs to no version, and a failed download is a transient network
    /// condition: both are governed by the automatic-check schedule only.
    pub fn blocks_version(self) -> bool {
        matches!(
            self,
            FailureKind::Verify
                | FailureKind::Prepare
                | FailureKind::Install
                | FailureKind::Relaunch
        )
    }

    /// Failures after the replacement began lead to a rollback.
    pub fn requires_rollback(self) -> bool {
        matches!(self, FailureKind::Install | FailureKind::Relaunch)
    }
}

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

    /// Failure kinds a phase may report. Verification happens before the
    /// journal advances to `Verified`, so a failed verification is reported
    /// from `Downloading`.
    pub fn permitted_failures(self) -> &'static [FailureKind] {
        match self {
            JournalPhase::Downloading => &[FailureKind::Download, FailureKind::Verify],
            JournalPhase::Verified | JournalPhase::Prepared | JournalPhase::WaitingForExit => {
                &[FailureKind::Prepare]
            }
            JournalPhase::Installing => &[FailureKind::Install],
            JournalPhase::Installed => &[FailureKind::Relaunch],
            _ => &[],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupRecord {
    /// Name of the snapshot folder below the transaction root (files, registry
    /// export, shortcut). Must equal [`expected_backup_name`].
    pub location: TxName,
    /// Written only after every item of the snapshot was verified.
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Journal {
    pub schema_version: u32,
    pub channel: Channel,
    /// Unique id of this attempt; part of every staging and backup name, so no
    /// attempt can pick up another attempt's leftovers.
    pub tx_id: TxId,
    pub from_version: String,
    pub to_version: String,
    pub phase: JournalPhase,
    /// Number of attempts of this target version, starting at 1.
    pub attempt: u32,
    pub started_unix: i64,
    pub updated_unix: i64,
    /// Name of the staging folder; must equal [`expected_staged_name`].
    pub staged: Option<TxName>,
    pub backup: Option<BackupRecord>,
    /// Why the transaction failed or is rolling back; set only by [`Journal::fail`].
    #[serde(default)]
    pub failure: Option<FailureKind>,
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
    /// The failure kind does not belong to the phase that reported it.
    WrongFailureKind {
        phase: JournalPhase,
        kind: FailureKind,
    },
    /// A name, version or channel cannot be used in a transaction path.
    Path(PathError),
    /// The journal belongs to another channel than the running process.
    ChannelMismatch,
    UnfinishedTransaction,
    /// The previous attempt of this version failed and may not be repeated yet.
    RetryBlocked,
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
            JournalError::WrongFailureKind { phase, kind } => {
                write!(f, "{kind:?} is not a failure of phase {phase:?}")
            }
            JournalError::Path(error) => write!(f, "journal path contract: {error:?}"),
            JournalError::ChannelMismatch => f.write_str("journal belongs to another channel"),
            JournalError::UnfinishedTransaction => {
                f.write_str("an unfinished update transaction exists")
            }
            JournalError::RetryBlocked => f.write_str("this version may not be retried yet"),
        }
    }
}

impl std::error::Error for JournalError {}

impl From<std::io::Error> for JournalError {
    fn from(error: std::io::Error) -> Self {
        JournalError::Io(error)
    }
}

impl From<PathError> for JournalError {
    fn from(error: PathError) -> Self {
        JournalError::Path(error)
    }
}

impl Journal {
    /// Starts a transaction. `previous` is the journal left by the last run
    /// (if any): an unfinished one blocks a new start, and a blocking failure
    /// of the same version defers the retry (see `policy::retry_blocked`).
    pub fn begin(
        previous: Option<&Journal>,
        channel: Channel,
        from_version: &str,
        to_version: &str,
        tx_id: TxId,
        now_unix: i64,
    ) -> Result<Journal, JournalError> {
        can_begin_transaction(previous)?;
        // A fresh attempt never reuses the id (hence the folders) of the last one.
        if previous.is_some_and(|previous| previous.tx_id == tx_id) {
            return Err(JournalError::Invalid("transaction id reused"));
        }
        let mut attempt = 1;
        if let Some(previous) = previous
            && previous.channel == channel
            && previous.to_version == to_version
        {
            if let Some(kind) = previous.failure
                && retry_blocked(kind, previous.attempt, previous.updated_unix, now_unix)
            {
                return Err(JournalError::RetryBlocked);
            }
            attempt = previous.attempt.saturating_add(1);
        }
        let journal = Journal {
            schema_version: JOURNAL_SCHEMA,
            tx_id,
            channel,
            from_version: from_version.to_string(),
            to_version: to_version.to_string(),
            phase: JournalPhase::Downloading,
            attempt,
            started_unix: now_unix,
            updated_unix: now_unix,
            staged: None,
            backup: None,
            failure: None,
        };
        journal.validate()?;
        Ok(journal)
    }

    /// A first transaction of a target version (no previous journal).
    pub fn new(
        channel: Channel,
        from_version: &str,
        to_version: &str,
        tx_id: TxId,
        now_unix: i64,
    ) -> Result<Journal, JournalError> {
        Journal::begin(None, channel, from_version, to_version, tx_id, now_unix)
    }

    /// Records the staging folder using the one name this journal may use.
    pub fn record_staged(&mut self) -> Result<(), JournalError> {
        self.staged = Some(expected_staged_name(
            self.channel,
            &self.to_version,
            &self.tx_id,
        )?);
        Ok(())
    }

    /// Records the backup folder using the one name this journal may use.
    pub fn record_backup(&mut self, complete: bool) -> Result<(), JournalError> {
        self.backup = Some(BackupRecord {
            location: expected_backup_name(self.channel, &self.from_version, &self.tx_id)?,
            complete,
        });
        Ok(())
    }

    /// Moves forward along the happy path, or to `RolledBack` after a rollback.
    /// Failures go through [`Journal::fail`] so a kind is always recorded.
    /// Terminal phases never change.
    pub fn advance(&mut self, next: JournalPhase, now_unix: i64) -> Result<(), JournalError> {
        let bad = || JournalError::BadPhaseOrder {
            from: self.phase,
            to: next,
        };
        if self.phase.is_terminal() {
            return Err(bad());
        }
        if matches!(next, JournalPhase::Failed | JournalPhase::RollingBack) {
            return Err(JournalError::Invalid("failures are recorded with fail()"));
        }
        let allowed = match next {
            JournalPhase::RolledBack => self.phase == JournalPhase::RollingBack,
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
        if next == JournalPhase::Prepared && !self.backup_complete() {
            return Err(JournalError::Invalid(
                "backup must be complete before the update is prepared",
            ));
        }
        self.phase = next;
        self.updated_unix = now_unix;
        Ok(())
    }

    /// Records a failure of the current phase. Before the replacement started
    /// the transaction is `Failed`; afterwards it must be rolled back.
    pub fn fail(&mut self, kind: FailureKind, now_unix: i64) -> Result<(), JournalError> {
        if self.phase.is_terminal() || self.phase == JournalPhase::RollingBack {
            return Err(JournalError::BadPhaseOrder {
                from: self.phase,
                to: JournalPhase::Failed,
            });
        }
        if !self.phase.permitted_failures().contains(&kind) {
            return Err(JournalError::WrongFailureKind {
                phase: self.phase,
                kind,
            });
        }
        self.phase = if kind.requires_rollback() {
            JournalPhase::RollingBack
        } else {
            JournalPhase::Failed
        };
        self.failure = Some(kind);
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
        validate_version(&self.from_version)?;
        validate_version(&self.to_version)?;
        // Also fails for channels that never own transaction folders.
        let staged = expected_staged_name(self.channel, &self.to_version, &self.tx_id)?;
        let backup = expected_backup_name(self.channel, &self.from_version, &self.tx_id)?;
        if self.staged.as_ref().is_some_and(|name| *name != staged) {
            return Err(JournalError::Invalid(
                "staging name does not match the journal",
            ));
        }
        if self
            .backup
            .as_ref()
            .is_some_and(|record| record.location != backup)
        {
            return Err(JournalError::Invalid(
                "backup name does not match the journal",
            ));
        }
        if self.attempt == 0 {
            return Err(JournalError::Invalid("attempt"));
        }
        if self.updated_unix < self.started_unix {
            return Err(JournalError::Invalid("timestamps"));
        }
        if (self.phase.replacement_started() || self.phase == JournalPhase::Prepared)
            && !self.backup_complete()
        {
            return Err(JournalError::Invalid("update without a complete backup"));
        }
        let failure_ok = match (self.phase, self.failure) {
            (JournalPhase::Failed, Some(kind)) => {
                !kind.requires_rollback() && kind != FailureKind::Check
            }
            (JournalPhase::RollingBack | JournalPhase::RolledBack, Some(kind)) => {
                kind.requires_rollback()
            }
            (
                JournalPhase::Downloading
                | JournalPhase::Verified
                | JournalPhase::Prepared
                | JournalPhase::WaitingForExit
                | JournalPhase::Installing
                | JournalPhase::Installed
                | JournalPhase::Healthy,
                None,
            ) => true,
            _ => false,
        };
        if !failure_ok {
            return Err(JournalError::Invalid("failure does not match the phase"));
        }
        Ok(())
    }

    /// A journal found at startup must belong to the channel detected now.
    pub fn validate_for_channel(&self, current: Channel) -> Result<(), JournalError> {
        self.validate()?;
        if self.channel != current {
            return Err(JournalError::ChannelMismatch);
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
    use crate::update::policy::{MAX_ATTEMPTS, VERSION_RETRY_BACKOFF_SECONDS};

    fn id(n: u8) -> TxId {
        TxId::from_bytes([n; 16]).unwrap()
    }

    /// A fresh id for an attempt that starts at `now` (distinct from `id(1..)`).
    fn fresh(now: i64) -> TxId {
        id(0x80 | (now & 0x7f) as u8)
    }

    fn journal() -> Journal {
        Journal::new(Channel::WindowsInstaller, "0.5.0", "0.5.1", id(1), 1_000).unwrap()
    }

    fn happy_path() -> Journal {
        let mut journal = journal();
        journal.record_staged().unwrap();
        journal.advance(JournalPhase::Verified, 1_001).unwrap();
        journal.record_backup(true).unwrap();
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
        assert_eq!(journal.failure, None);
    }

    #[test]
    fn phases_cannot_skip_repeat_or_go_back() {
        let mut journal = journal();
        for target in [
            JournalPhase::Prepared,
            JournalPhase::Installing,
            JournalPhase::Downloading,
            JournalPhase::Healthy,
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
        // Failures never bypass fail().
        for target in [JournalPhase::Failed, JournalPhase::RollingBack] {
            assert!(matches!(
                journal.advance(target, 2_000),
                Err(JournalError::Invalid(_))
            ));
        }
    }

    #[test]
    fn installing_and_prepared_require_a_complete_backup() {
        let mut journal = journal();
        journal.advance(JournalPhase::Verified, 1_000).unwrap();
        assert!(matches!(
            journal.advance(JournalPhase::Prepared, 1_001),
            Err(JournalError::Invalid(_))
        ));
        journal.record_backup(false).unwrap();
        assert!(journal.advance(JournalPhase::Prepared, 1_001).is_err());
        journal.record_backup(true).unwrap();
        journal.advance(JournalPhase::Prepared, 1_001).unwrap();
        journal
            .advance(JournalPhase::WaitingForExit, 1_002)
            .unwrap();
        journal.backup.as_mut().unwrap().complete = false;
        assert!(matches!(
            journal.advance(JournalPhase::Installing, 1_003),
            Err(JournalError::Invalid(_))
        ));
        assert_eq!(journal.phase, JournalPhase::WaitingForExit);
    }

    #[test]
    fn failure_kinds_must_belong_to_the_phase() {
        let phases: Vec<Journal> = {
            let mut list = Vec::new();
            let mut j = journal();
            list.push(j.clone());
            j.record_staged().unwrap();
            j.advance(JournalPhase::Verified, 1_001).unwrap();
            list.push(j.clone());
            j.record_backup(true).unwrap();
            j.advance(JournalPhase::Prepared, 1_002).unwrap();
            list.push(j.clone());
            j.advance(JournalPhase::WaitingForExit, 1_003).unwrap();
            list.push(j.clone());
            j.advance(JournalPhase::Installing, 1_004).unwrap();
            list.push(j.clone());
            j.advance(JournalPhase::Installed, 1_005).unwrap();
            list.push(j);
            list
        };
        let kinds = [
            FailureKind::Check,
            FailureKind::Download,
            FailureKind::Verify,
            FailureKind::Prepare,
            FailureKind::Install,
            FailureKind::Relaunch,
        ];
        for base in phases {
            for kind in kinds {
                let mut attempt = base.clone();
                let result = attempt.fail(kind, 2_000);
                if base.phase.permitted_failures().contains(&kind) {
                    result.unwrap();
                    assert_eq!(attempt.failure, Some(kind));
                    assert_eq!(
                        attempt.phase,
                        if kind.requires_rollback() {
                            JournalPhase::RollingBack
                        } else {
                            JournalPhase::Failed
                        }
                    );
                    attempt.validate().unwrap();
                    assert_eq!(
                        Journal::parse(&attempt.to_bytes().unwrap()).unwrap(),
                        attempt
                    );
                } else {
                    assert!(
                        matches!(result, Err(JournalError::WrongFailureKind { .. })),
                        "{:?} {kind:?}",
                        base.phase
                    );
                    assert_eq!(attempt, base, "a rejected failure must not change anything");
                }
            }
        }
    }

    #[test]
    fn a_started_replacement_rolls_back_instead_of_failing() {
        let mut installing = happy_path();
        installing.phase = JournalPhase::Installing;
        installing.fail(FailureKind::Install, 2_001).unwrap();
        assert_eq!(installing.phase, JournalPhase::RollingBack);
        assert!(installing.fail(FailureKind::Install, 2_002).is_err());
        installing.advance(JournalPhase::RolledBack, 2_003).unwrap();
        assert_eq!(installing.failure, Some(FailureKind::Install));
        // Terminal: nothing moves any more.
        assert!(installing.advance(JournalPhase::Healthy, 2_004).is_err());
        assert!(installing.fail(FailureKind::Install, 2_005).is_err());
        installing.validate().unwrap();

        let mut early = journal();
        early.fail(FailureKind::Download, 2_000).unwrap();
        assert_eq!(early.phase, JournalPhase::Failed);
        assert!(early.advance(JournalPhase::Verified, 2_001).is_err());
    }

    #[test]
    fn serialization_round_trips_through_an_atomic_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("update-journal.json");
        assert!(Journal::read(&path).unwrap().is_none());
        let journal = happy_path();
        journal.write_atomic(&path).unwrap();
        assert_eq!(Journal::read(&path).unwrap().unwrap(), journal);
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
        std::fs::write(dir.path().join("update-journal.json.tmp"), b"{\"schema_ver").unwrap();
        assert_eq!(Journal::read(&path).unwrap().unwrap(), journal);
        journal.write_atomic(&path).unwrap();
        assert_eq!(Journal::read(&path).unwrap().unwrap(), journal);
    }

    #[test]
    fn schema_1_compatibility_fixture_remains_readable() {
        const JOURNAL_SCHEMA_1: &str = r#"{"schema_version":1,"channel":"windows_installer","tx_id":"00000000000000000000000000000001","from_version":"0.5.0","to_version":"0.5.1","phase":"downloading","attempt":1,"started_unix":1000,"updated_unix":1000,"staged":null,"backup":null,"failure":null}"#;

        let journal = Journal::parse(JOURNAL_SCHEMA_1.as_bytes()).unwrap();
        assert_eq!(journal.schema_version, JOURNAL_SCHEMA);
        assert_eq!(journal.channel, Channel::WindowsInstaller);
        assert_eq!(journal.phase, JournalPhase::Downloading);
        assert_eq!(journal.to_version, "0.5.1");

        // Every field populated, as v0.5.0 writes a rolled-back macOS transaction.
        const JOURNAL_SCHEMA_1_ROLLED_BACK: &str = r#"{"schema_version":1,"channel":"mac_dmg_intel","tx_id":"123e4567e89b42d3a456426614174001","from_version":"0.5.0","to_version":"0.5.1","phase":"rolled_back","attempt":2,"started_unix":1000,"updated_unix":2000,"staged":"staged-mac_dmg_intel-0.5.1-123e4567e89b42d3a456426614174001","backup":{"location":"backup-mac_dmg_intel-0.5.0-123e4567e89b42d3a456426614174001","complete":true},"failure":"install"}"#;

        let journal = Journal::parse(JOURNAL_SCHEMA_1_ROLLED_BACK.as_bytes()).unwrap();
        assert_eq!(journal.channel, Channel::MacDmgIntel);
        assert_eq!(journal.phase, JournalPhase::RolledBack);
        assert_eq!(journal.failure, Some(FailureKind::Install));
        assert!(journal.backup_complete());
        assert_eq!(
            serde_json::to_string(&journal).unwrap(),
            JOURNAL_SCHEMA_1_ROLLED_BACK
        );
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
        let encode = |j: &Journal| serde_json::to_vec(j).unwrap();
        let mut future = good.clone();
        future.schema_version = 2;
        assert!(matches!(
            Journal::parse(&encode(&future)),
            Err(JournalError::UnsupportedSchema(2))
        ));
        let mut no_backup = good.clone();
        no_backup.backup = None;
        assert!(matches!(
            Journal::parse(&encode(&no_backup)),
            Err(JournalError::Invalid(_))
        ));
        let mut empty = journal();
        empty.to_version.clear();
        assert!(Journal::parse(&encode(&empty)).is_err());
        let mut time_travel = journal();
        time_travel.updated_unix = 1;
        assert!(Journal::parse(&encode(&time_travel)).is_err());
        // A failure that does not match the phase.
        let mut stray = good.clone();
        stray.failure = Some(FailureKind::Install);
        assert!(Journal::parse(&encode(&stray)).is_err());
        let mut missing = journal();
        missing.phase = JournalPhase::Failed;
        assert!(Journal::parse(&encode(&missing)).is_err());
        let mut check = journal();
        check.phase = JournalPhase::Failed;
        check.failure = Some(FailureKind::Check);
        assert!(Journal::parse(&encode(&check)).is_err());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j.json");
        std::fs::write(&path, vec![b'x'; MAX_JOURNAL_BYTES as usize + 1]).unwrap();
        assert!(matches!(Journal::read(&path), Err(JournalError::TooLarge)));
    }

    fn with_field(journal: &Journal, edit: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
        let mut value = serde_json::to_value(journal).unwrap();
        edit(&mut value);
        serde_json::to_vec(&value).unwrap()
    }

    #[test]
    fn hostile_journal_paths_are_rejected_on_parse() {
        let good = happy_path();
        let hostile_names = [
            "../../Windows/System32",
            "..\\..\\x",
            "/etc/cron.d",
            "C:\\Windows",
            "C:",
            "\\\\server\\share\\x",
            "\\\\?\\C:\\x",
            "\\\\.\\PhysicalDrive0",
            "CON",
            "NUL.txt",
            "backup:stream",
            "back\0up",
            "",
            ".",
            "..",
            "staged-windows_installer-0.5.1/../x",
        ];
        for name in hostile_names {
            let staged = with_field(&good, |v| v["staged"] = name.into());
            assert!(Journal::parse(&staged).is_err(), "staged {name:?}");
            let backup = with_field(&good, |v| v["backup"]["location"] = name.into());
            assert!(Journal::parse(&backup).is_err(), "backup {name:?}");
        }
        // Valid-looking names that do not belong to this journal.
        for name in [
            "staged-windows_portable-0.5.1",
            "staged-windows_installer-0.9.9",
            "backup-windows_installer-0.5.0",
            "other",
        ] {
            let staged = with_field(&good, |v| v["staged"] = name.into());
            assert!(Journal::parse(&staged).is_err(), "staged {name:?}");
        }
        for name in [
            "backup-windows_portable-0.5.0",
            "backup-windows_installer-0.4.0",
            "staged-windows_installer-0.5.1",
        ] {
            let backup = with_field(&good, |v| v["backup"]["location"] = name.into());
            assert!(Journal::parse(&backup).is_err(), "backup {name:?}");
        }
        // Versions are part of names, so they are validated too.
        for version in ["../1", "1/2", "1\\2", "C:\\x", "a b", "1\u{0}"] {
            let from = with_field(&good, |v| v["from_version"] = version.into());
            assert!(Journal::parse(&from).is_err(), "from {version:?}");
            let to = with_field(&good, |v| v["to_version"] = version.into());
            assert!(Journal::parse(&to).is_err(), "to {version:?}");
        }
        // Unknown extra path-like fields are not part of the contract.
        assert!(Journal::parse(&with_field(&good, |v| v["staged_path"] = "C:\\x".into())).is_ok());
        assert_eq!(
            Journal::parse(&with_field(&good, |v| v["staged_path"] = "C:\\x".into())).unwrap(),
            good,
            "unknown fields are ignored, never used"
        );
    }

    #[test]
    fn journals_of_channels_without_transaction_folders_are_rejected() {
        let good = happy_path();
        for channel in ["msix", "homebrew", "unmanaged", "unknown"] {
            let bytes = with_field(&good, |v| v["channel"] = channel.into());
            assert!(Journal::parse(&bytes).is_err(), "{channel}");
            assert!(matches!(
                Journal::begin(
                    None,
                    match channel {
                        "msix" => Channel::Msix,
                        "homebrew" => Channel::Homebrew,
                        "unmanaged" => Channel::Unmanaged,
                        _ => Channel::Unknown,
                    },
                    "0.5.0",
                    "0.5.1",
                    id(1),
                    1
                ),
                Err(JournalError::Path(PathError::ChannelNotSelfUpdating))
            ));
        }
    }

    #[test]
    fn a_journal_must_match_the_channel_detected_now() {
        let good = happy_path();
        good.validate_for_channel(Channel::WindowsInstaller)
            .unwrap();
        for other in [
            Channel::WindowsPortable,
            Channel::MacDmgArm64,
            Channel::Msix,
            Channel::Homebrew,
            Channel::Unmanaged,
        ] {
            assert!(matches!(
                good.validate_for_channel(other),
                Err(JournalError::ChannelMismatch)
            ));
        }
        // A portable journal under the installer's names is invalid outright.
        let moved = with_field(&good, |v| v["channel"] = "windows_portable".into());
        assert!(Journal::parse(&moved).is_err());
    }

    #[test]
    fn a_new_transaction_waits_for_the_unfinished_one() {
        assert!(can_begin_transaction(None).is_ok());
        assert!(matches!(
            can_begin_transaction(Some(&journal())),
            Err(JournalError::UnfinishedTransaction)
        ));
        let mut finished = journal();
        finished.fail(FailureKind::Download, 1_001).unwrap();
        assert!(can_begin_transaction(Some(&finished)).is_ok());
        let mut healthy = happy_path();
        healthy.advance(JournalPhase::Healthy, 1_010).unwrap();
        assert!(can_begin_transaction(Some(&healthy)).is_ok());
        assert!(matches!(
            Journal::begin(
                Some(&journal()),
                Channel::WindowsInstaller,
                "0.5.0",
                "0.5.2",
                id(2),
                5
            ),
            Err(JournalError::UnfinishedTransaction)
        ));
    }

    fn failed(kind: FailureKind, phase_setup: impl FnOnce(&mut Journal)) -> Journal {
        let mut journal = happy_path();
        journal.phase = JournalPhase::Downloading;
        journal.backup = None;
        journal.staged = None;
        phase_setup(&mut journal);
        journal.fail(kind, 10_000).unwrap();
        journal
    }

    #[test]
    fn retry_policy_follows_the_recorded_failure() {
        let day = VERSION_RETRY_BACKOFF_SECONDS;
        let start = |previous: &Journal, now: i64, to: &str| {
            Journal::begin(
                Some(previous),
                Channel::WindowsInstaller,
                "0.5.0",
                to,
                fresh(now),
                now,
            )
        };
        // A failed download is transient: retry at once, attempt counted.
        let download = failed(FailureKind::Download, |_| {});
        assert_eq!(start(&download, 10_001, "0.5.1").unwrap().attempt, 2);
        // A verification failure blocks the version for 24 h, not a newer one.
        let verify = failed(FailureKind::Verify, |_| {});
        assert!(matches!(
            start(&verify, 10_001, "0.5.1"),
            Err(JournalError::RetryBlocked)
        ));
        assert!(matches!(
            start(&verify, 10_000 + day - 1, "0.5.1"),
            Err(JournalError::RetryBlocked)
        ));
        assert_eq!(start(&verify, 10_000 + day, "0.5.1").unwrap().attempt, 2);
        assert_eq!(start(&verify, 10_001, "0.5.2").unwrap().attempt, 1);
        // A rolled-back install blocks the same way.
        let mut rolled = happy_path();
        rolled.phase = JournalPhase::Installing;
        rolled.fail(FailureKind::Install, 10_000).unwrap();
        rolled.advance(JournalPhase::RolledBack, 10_000).unwrap();
        assert!(matches!(
            start(&rolled, 10_001, "0.5.1"),
            Err(JournalError::RetryBlocked)
        ));
        // Exhausted attempts block until a newer version exists.
        let mut exhausted = failed(FailureKind::Prepare, |j| j.phase = JournalPhase::Verified);
        exhausted.attempt = MAX_ATTEMPTS;
        assert!(matches!(
            start(&exhausted, 10_000 + day * 100, "0.5.1"),
            Err(JournalError::RetryBlocked)
        ));
        assert_eq!(
            start(&exhausted, 10_000 + day * 100, "0.5.2")
                .unwrap()
                .attempt,
            1
        );
    }

    #[test]
    fn names_carry_the_attempt_id_and_repeat_attempts_get_distinct_folders() {
        let mut first = journal();
        first.record_staged().unwrap();
        first.record_backup(true).unwrap();
        first.fail(FailureKind::Download, 1_001).unwrap();
        // A retry of the same target version starts a new attempt.
        let mut second = Journal::begin(
            Some(&first),
            Channel::WindowsInstaller,
            "0.5.0",
            "0.5.1",
            id(2),
            1_002,
        )
        .unwrap();
        second.record_staged().unwrap();
        second.record_backup(true).unwrap();
        assert_ne!(first.staged, second.staged);
        assert_ne!(first.backup, second.backup);
        assert!(
            first
                .staged
                .as_ref()
                .unwrap()
                .as_str()
                .ends_with(first.tx_id.as_str())
        );
    }

    #[test]
    fn a_new_attempt_may_not_reuse_the_previous_transaction_id() {
        let mut previous = journal();
        previous.fail(FailureKind::Download, 1_001).unwrap();
        assert!(matches!(
            Journal::begin(
                Some(&previous),
                Channel::WindowsInstaller,
                "0.5.0",
                "0.5.1",
                previous.tx_id.clone(),
                1_002,
            ),
            Err(JournalError::Invalid("transaction id reused"))
        ));
    }

    #[test]
    fn a_journal_with_a_foreign_or_missing_attempt_id_is_rejected() {
        let good = happy_path();
        // Names built for another attempt of the same versions do not match.
        let other = crate::update::paths::TxId::from_bytes([0x55; 16]).unwrap();
        let foreign_staged =
            crate::update::paths::expected_staged_name(good.channel, &good.to_version, &other)
                .unwrap();
        let bytes = with_field(&good, |v| v["staged"] = foreign_staged.as_str().into());
        assert!(matches!(
            Journal::parse(&bytes),
            Err(JournalError::Invalid(_))
        ));
        let foreign_backup =
            crate::update::paths::expected_backup_name(good.channel, &good.from_version, &other)
                .unwrap();
        let bytes = with_field(&good, |v| {
            v["backup"]["location"] = foreign_backup.as_str().into()
        });
        assert!(matches!(
            Journal::parse(&bytes),
            Err(JournalError::Invalid(_))
        ));
        // Changing only the id orphans the recorded names.
        let bytes = with_field(&good, |v| v["tx_id"] = other.as_str().into());
        assert!(Journal::parse(&bytes).is_err());
        // Missing, malformed, empty, traversal and uppercase ids never parse.
        let bytes = with_field(&good, |v| {
            v.as_object_mut().unwrap().remove("tx_id");
        });
        assert!(Journal::parse(&bytes).is_err());
        for bad in ["", "../x", "0", &"A".repeat(32), &"0".repeat(32)] {
            let bytes = with_field(&good, |v| v["tx_id"] = bad.into());
            assert!(Journal::parse(&bytes).is_err(), "{bad:?}");
        }
    }
}
