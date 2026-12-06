//! Persistent, fail-closed storage of the [`TrustState`].
//!
//! The high-water marks, the statement identity and the revocations must
//! survive restarts, otherwise a replayed old manifest would be accepted after
//! the next launch. The file is one JSON envelope:
//!
//! ```json
//! { "schema": 1, "generation": 7, "state": { ... }, "sha256": "<hex of state>" }
//! ```
//!
//! * **Atomic**: written to a sibling temporary file, flushed (`sync_all`) and
//!   renamed over the real file. A crash leaves the old or the new file; a
//!   leftover temporary file is never read.
//! * **Monotonic**: a write is accepted only if it is not *older* than what is
//!   stored ([`ensure_not_older`]): no lower statement id, no lower marks under
//!   the same statement, no forgotten revocation, no earlier `last_seen`. The
//!   only way marks go down is a strictly newer statement (the recovery of
//!   `TrustState::accept_status`).
//! * **Compare-and-swap**: every write names the generation it was based on and
//!   fails with [`StoreError::Stale`] if another writer got in between.
//! * **Exclusive**: writers hold a lock file (`create_new`); a lock that is
//!   busy for the whole wait is [`StoreError::Busy`], a lock older than
//!   `LOCK_STALE` is treated as abandoned by a crashed process.
//! * **Fail closed**: an unreadable, truncated, tampered, oversized, linked or
//!   semantically invalid file is an error and is **never** replaced by a
//!   default state (that would silently drop the replay protection). Only a
//!   missing file (first run) yields the empty state.
//!
//! Known limit (documented, not solvable inside the application): a user who
//! deletes the file resets the protection of *their own* installation, exactly
//! as they could replace the binary.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::authorization::Current;
use super::channel::Channel;
use super::clock::Clock;
use super::manifest::parse_release_version;
use super::paths::is_link_or_reparse;
use super::rollback::{OfferRejected, TrustState};

const STATE_FILE: &str = "trust-state.json";
const TEMP_FILE: &str = "trust-state.json.tmp";
const LOCK_FILE: &str = "trust-state.lock";
const SCHEMA: u32 = 1;
/// Revoked lists are bounded (1024 versions, 256 key ids): far below this.
pub const MAX_STATE_FILE_BYTES: u64 = 256 * 1024;
const LOCK_STALE: Duration = Duration::from_secs(60);
const DEFAULT_LOCK_WAIT: Duration = Duration::from_secs(5);
const LOCK_POLL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    /// The folder or file cannot be accessed (permissions, disk, not a folder).
    Unavailable(std::io::ErrorKind),
    /// The file is not a valid envelope (truncated, tampered, wrong checksum,
    /// unknown fields, a link instead of a file).
    Corrupt,
    TooLarge,
    UnsupportedSchema,
    /// The state inside is malformed (`TrustState::validate`).
    InvalidState,
    /// Another writer holds the lock.
    Busy,
    /// The stored generation is not the one this write was based on.
    Stale,
    /// The new state would be older than the stored one.
    Regression,
    /// The caller's update function refused.
    Rejected(OfferRejected),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "trust state storage failed: {self:?}")
    }
}

impl std::error::Error for StoreError {}

impl From<std::io::Error> for StoreError {
    fn from(error: std::io::Error) -> Self {
        StoreError::Unavailable(error.kind())
    }
}

impl From<OfferRejected> for StoreError {
    fn from(error: OfferRejected) -> Self {
        StoreError::Rejected(error)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    schema: u32,
    generation: u64,
    state: TrustState,
    sha256: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn checksum(state: &TrustState) -> Result<String, StoreError> {
    let bytes = serde_json::to_vec(state).map_err(|_| StoreError::Corrupt)?;
    Ok(hex(&Sha256::digest(bytes)))
}

/// A state read from the store together with its generation (0 = first run).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub state: TrustState,
    pub generation: u64,
}

/// Where a simulated failure is injected in tests; production passes none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WriteStage {
    /// The temporary file is complete and flushed, the rename did not happen.
    TempWritten,
}

type Hook<'a> = &'a dyn Fn(WriteStage) -> std::io::Result<()>;

pub struct TrustStore {
    dir: PathBuf,
    lock_wait: Duration,
}

impl TrustStore {
    /// `dir` is the distribution's own data folder (never shared between the
    /// EXE and MSIX builds). It is created if missing; a link or a file in its
    /// place is refused.
    pub fn open(dir: &Path) -> Result<Self, StoreError> {
        std::fs::create_dir_all(dir)?;
        let metadata = std::fs::symlink_metadata(dir)?;
        if is_link_or_reparse(&metadata) || !metadata.is_dir() {
            return Err(StoreError::Unavailable(std::io::ErrorKind::InvalidInput));
        }
        Ok(TrustStore {
            dir: dir.to_path_buf(),
            lock_wait: DEFAULT_LOCK_WAIT,
        })
    }

    #[cfg(test)]
    pub(super) fn with_lock_wait(mut self, wait: Duration) -> Self {
        self.lock_wait = wait;
        self
    }

    fn file(&self) -> PathBuf {
        self.dir.join(STATE_FILE)
    }

    /// Reads and validates the persisted state. A missing file is the first
    /// run (`generation` 0, empty state); anything else that is wrong fails.
    pub fn load(&self) -> Result<Loaded, StoreError> {
        let path = self.file();
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Loaded {
                    state: TrustState::default(),
                    generation: 0,
                });
            }
            Err(error) => return Err(error.into()),
        };
        if is_link_or_reparse(&metadata) || !metadata.is_file() {
            return Err(StoreError::Corrupt);
        }
        if metadata.len() > MAX_STATE_FILE_BYTES {
            return Err(StoreError::TooLarge);
        }
        let bytes = std::fs::read(&path)?;
        if bytes.len() as u64 > MAX_STATE_FILE_BYTES {
            return Err(StoreError::TooLarge);
        }
        let envelope: Envelope = serde_json::from_slice(&bytes).map_err(|_| StoreError::Corrupt)?;
        if envelope.schema != SCHEMA {
            return Err(StoreError::UnsupportedSchema);
        }
        if envelope.generation == 0 || envelope.sha256 != checksum(&envelope.state)? {
            return Err(StoreError::Corrupt);
        }
        envelope
            .state
            .validate()
            .map_err(|_| StoreError::InvalidState)?;
        Ok(Loaded {
            state: envelope.state,
            generation: envelope.generation,
        })
    }

    /// The authoritative [`Current`]: the persisted state, the clock now and a
    /// freshly classified channel. Fails closed with the store.
    pub fn current(&self, clock: &dyn Clock, channel: Channel) -> Result<Current, StoreError> {
        let loaded = self.load()?;
        Ok(Current::from_store(
            loaded.state,
            loaded.generation,
            clock.now_unix(),
            channel,
        ))
    }

    /// True while the store still holds the generation `current` was read from.
    pub fn is_current(&self, current: &Current) -> Result<bool, StoreError> {
        Ok(self.load()?.generation == current.generation())
    }

    /// Compare-and-swap: stores `next` if the generation is still `base` and
    /// `next` is not older than the stored state. Returns the new generation.
    pub fn commit(&self, base_generation: u64, next: &TrustState) -> Result<u64, StoreError> {
        self.commit_with(base_generation, next, &|_| Ok(()))
    }

    /// Read-modify-write under the lock. `change` receives the stored state and
    /// returns the next one; an error from it stores nothing.
    pub fn update(
        &self,
        change: impl FnOnce(&TrustState) -> Result<TrustState, OfferRejected>,
    ) -> Result<u64, StoreError> {
        let _lock = self.lock()?;
        let loaded = self.load()?;
        let next = change(&loaded.state)?;
        self.write_locked(&loaded, &next, &|_| Ok(()))
    }

    pub(super) fn commit_with(
        &self,
        base_generation: u64,
        next: &TrustState,
        hook: Hook<'_>,
    ) -> Result<u64, StoreError> {
        let _lock = self.lock()?;
        let loaded = self.load()?;
        if loaded.generation != base_generation {
            return Err(StoreError::Stale);
        }
        self.write_locked(&loaded, next, hook)
    }

    fn write_locked(
        &self,
        loaded: &Loaded,
        next: &TrustState,
        hook: Hook<'_>,
    ) -> Result<u64, StoreError> {
        next.validate().map_err(|_| StoreError::InvalidState)?;
        ensure_not_older(&loaded.state, next)?;
        let generation = loaded
            .generation
            .checked_add(1)
            .ok_or(StoreError::Corrupt)?;
        let envelope = Envelope {
            schema: SCHEMA,
            generation,
            state: next.clone(),
            sha256: checksum(next)?,
        };
        let bytes = serde_json::to_vec_pretty(&envelope).map_err(|_| StoreError::Corrupt)?;
        let temp = self.dir.join(TEMP_FILE);
        let result = (|| -> Result<(), StoreError> {
            {
                let mut file = std::fs::File::create(&temp)?;
                file.write_all(&bytes)?;
                file.sync_all()?;
            }
            hook(WriteStage::TempWritten)?;
            std::fs::rename(&temp, self.file())?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        result.map(|()| generation)
    }

    fn lock(&self) -> Result<LockGuard, StoreError> {
        let path = self.dir.join(LOCK_FILE);
        let started = std::time::Instant::now();
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => return Ok(LockGuard(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let abandoned = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|modified| modified.elapsed().ok())
                        .is_some_and(|age| age > LOCK_STALE);
                    if abandoned {
                        // A crashed writer left it; the generation check still
                        // protects against a lost update.
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    if started.elapsed() >= self.lock_wait {
                        return Err(StoreError::Busy);
                    }
                    std::thread::sleep(LOCK_POLL);
                }
                Err(error) => return Err(error.into()),
            }
        }
    }
}

struct LockGuard(PathBuf);

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `new` must not be older than `old`.
///
/// * the statement id never goes down; under the same id the statement identity
///   and the issue time are unchanged;
/// * under the same statement the sequence and version marks never go down and
///   a sequence is bound to one manifest digest; a strictly newer statement may
///   lower them (recovery from a poisoned mark);
/// * revoked key ids and revoked versions are never forgotten;
/// * `last_seen_unix` never goes down.
pub fn ensure_not_older(old: &TrustState, new: &TrustState) -> Result<(), StoreError> {
    use std::cmp::Ordering;
    let regression = Err(StoreError::Regression);
    match new.statement_id.cmp(&old.statement_id) {
        Ordering::Less => return regression,
        Ordering::Equal => {
            if new.statement_digest != old.statement_digest
                || new.statement_issued_at != old.statement_issued_at
                || new.sequence_high < old.sequence_high
                || (new.sequence_high == old.sequence_high
                    && old.manifest_digest.is_some()
                    && new.manifest_digest != old.manifest_digest)
            {
                return regression;
            }
            let high = |state: &TrustState| {
                state
                    .version_high
                    .as_deref()
                    .and_then(|v| parse_release_version(v).ok())
            };
            if high(new) < high(old) {
                return regression;
            }
        }
        Ordering::Greater => {}
    }
    if new.last_seen_unix < old.last_seen_unix
        || !old
            .revoked_key_ids
            .iter()
            .all(|id| new.revoked_key_ids.contains(id))
        || !old
            .revoked_versions
            .iter()
            .all(|version| new.revoked_versions.contains(version))
    {
        return regression;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::clock::ManualClock;
    use crate::update::testkit::*;
    use crate::update::trust::verify_key_status;
    use std::sync::Arc;

    fn store() -> (tempfile::TempDir, TrustStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = TrustStore::open(&dir.path().join("update")).unwrap();
        (dir, store)
    }

    fn status(id: u64) -> crate::update::trust::VerifiedKeyStatus {
        let mut value = status_value();
        value["statement_id"] = serde_json::json!(id);
        let (doc, sig) = signed_status(&value);
        verify_key_status(&doc, &sig, &anchors(), NOW, &TrustState::default()).unwrap()
    }

    fn accepted(id: u64) -> TrustState {
        TrustState::default()
            .accept_status(&status(id), NOW)
            .unwrap()
    }

    #[test]
    fn a_missing_file_is_the_first_run_and_the_state_survives_a_restart() {
        let (dir, store) = store();
        let first = store.load().unwrap();
        assert_eq!((first.generation, first.state), (0, TrustState::default()));
        let mut state = accepted(5);
        state.sequence_high = 10;
        state.manifest_digest = Some(sha_hex(b"m"));
        state.revoked_versions = vec!["0.5.0".into()];
        state.revoked_key_ids = vec![id(P2).as_str().to_string()];
        assert_eq!(store.commit(0, &state), Ok(1));
        // "Restart": a new store object over the same folder.
        let again = TrustStore::open(&dir.path().join("update")).unwrap();
        let loaded = again.load().unwrap();
        assert_eq!(loaded.generation, 1);
        assert_eq!(loaded.state, state);
    }

    #[test]
    fn replay_is_still_rejected_after_a_restart() {
        use crate::update::rollback::{OfferInputs, evaluate_offer};
        let (dir, store) = store();
        let n = status(5);
        let m = {
            let (doc, sig) = signed_manifest(&manifest_value());
            crate::update::trust::verify_manifest(&doc, &sig, &n, &anchors(), NOW).unwrap()
        };
        let offer = offer_for(&n, &m, &TrustState::default()).unwrap();
        store.commit(0, offer.next_state()).unwrap();
        // The newer statement is persisted too.
        store.update(|s| s.accept_status(&status(6), NOW)).unwrap();
        drop(store);
        let after_restart = TrustStore::open(&dir.path().join("update")).unwrap();
        let loaded = after_restart.load().unwrap();
        // The old manifest + statement are replays now.
        let replay = evaluate_offer(OfferInputs {
            current: "0.5.0",
            channel: Channel::WindowsInstaller,
            manifest: Some(&m),
            status: Some(&n),
            state: &loaded.state,
            now_unix: NOW,
        });
        assert_eq!(replay.err(), Some(OfferRejected::StatusReplay));
        assert_eq!(loaded.state.statement_id, 6);
    }

    #[test]
    fn an_older_state_cannot_overwrite_a_newer_one() {
        let (_dir, store) = store();
        let newer = accepted(6);
        let g = store.commit(0, &newer).unwrap();
        // Lower statement id.
        assert_eq!(store.commit(g, &accepted(5)), Err(StoreError::Regression));
        // Same statement, lower marks.
        let mut marked = newer.clone();
        marked.sequence_high = 10;
        marked.manifest_digest = Some(sha_hex(b"m"));
        let g = store.commit(g, &marked).unwrap();
        assert_eq!(store.commit(g, &newer), Err(StoreError::Regression));
        // A forgotten revocation.
        let mut revoked = marked.clone();
        revoked.revoked_versions = vec!["0.5.0".into()];
        revoked.revoked_key_ids = vec![id(P1).as_str().to_string()];
        let g = store.commit(g, &revoked).unwrap();
        assert_eq!(store.commit(g, &marked), Err(StoreError::Regression));
        // An earlier clock.
        let mut earlier = revoked.clone();
        earlier.last_seen_unix -= 1;
        assert_eq!(store.commit(g, &earlier), Err(StoreError::Regression));
        // A different manifest at the same sequence.
        let mut other = revoked.clone();
        other.manifest_digest = Some(sha_hex(b"other"));
        assert_eq!(store.commit(g, &other), Err(StoreError::Regression));
        // Nothing changed.
        assert_eq!(store.load().unwrap().state, revoked);
    }

    #[test]
    fn only_a_strictly_newer_statement_may_lower_the_marks() {
        let (_dir, store) = store();
        let mut poisoned = accepted(5);
        poisoned.sequence_high = 9_000_000;
        poisoned.manifest_digest = Some(sha_hex(b"x"));
        let g = store.commit(0, &poisoned).unwrap();
        // Same statement: lowering is refused.
        let mut lowered = poisoned.clone();
        lowered.sequence_high = 1;
        assert_eq!(store.commit(g, &lowered), Err(StoreError::Regression));
        // The recovery of a newer statement is stored.
        let g = store.update(|s| s.accept_status(&status(6), NOW)).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!((loaded.generation, loaded.state.sequence_high), (g, 0));
    }

    #[test]
    fn a_stale_generation_is_refused() {
        let (_dir, store) = store();
        let g1 = store.commit(0, &accepted(5)).unwrap();
        let g2 = store.commit(g1, &accepted(6)).unwrap();
        assert_eq!(store.commit(g1, &accepted(7)), Err(StoreError::Stale));
        assert_eq!(store.load().unwrap().generation, g2);
        // `is_current` notices a moved store.
        let clock = ManualClock::new(NOW);
        let current = store.current(&clock, Channel::WindowsInstaller).unwrap();
        assert!(store.is_current(&current).unwrap());
        store.commit(g2, &accepted(7)).unwrap();
        assert!(!store.is_current(&current).unwrap());
    }

    fn corrupt_cases() -> Vec<(&'static str, Vec<u8>, StoreError)> {
        let valid = |edit: &dyn Fn(&mut serde_json::Value)| {
            let state = accepted(5);
            let mut value = serde_json::json!({
                "schema": 1, "generation": 3,
                "state": state, "sha256": checksum(&state).unwrap()
            });
            edit(&mut value);
            serde_json::to_vec(&value).unwrap()
        };
        vec![
            ("empty", Vec::new(), StoreError::Corrupt),
            ("garbage", b"\x00\xffnot json".to_vec(), StoreError::Corrupt),
            (
                "truncated",
                valid(&|_| {})[..40].to_vec(),
                StoreError::Corrupt,
            ),
            (
                "wrong checksum",
                valid(&|v| v["sha256"] = serde_json::json!("00".repeat(32))),
                StoreError::Corrupt,
            ),
            (
                "tampered state",
                valid(&|v| v["state"]["last_seen_unix"] = serde_json::json!(1)),
                StoreError::Corrupt,
            ),
            (
                "unknown field",
                valid(&|v| v["extra"] = serde_json::json!(1)),
                StoreError::Corrupt,
            ),
            (
                "future schema",
                valid(&|v| v["schema"] = serde_json::json!(2)),
                StoreError::UnsupportedSchema,
            ),
            (
                "generation zero",
                valid(&|v| v["generation"] = serde_json::json!(0)),
                StoreError::Corrupt,
            ),
            (
                "oversized",
                vec![b' '; MAX_STATE_FILE_BYTES as usize + 1],
                StoreError::TooLarge,
            ),
        ]
    }

    #[test]
    fn a_damaged_file_fails_closed_and_is_never_replaced_by_a_default() {
        let clock = ManualClock::new(NOW);
        for (name, bytes, expected) in corrupt_cases() {
            let (_dir, store) = store();
            std::fs::write(store.file(), &bytes).unwrap();
            assert_eq!(store.load().err(), Some(expected.clone()), "{name}");
            assert_eq!(
                store.current(&clock, Channel::WindowsInstaller).err(),
                Some(expected),
                "{name}"
            );
            // Writers fail too, and the damaged file is left untouched.
            assert!(store.commit(0, &accepted(5)).is_err(), "{name}");
            assert!(store.update(|s| Ok(s.clone())).is_err(), "{name}");
            assert_eq!(std::fs::read(store.file()).unwrap(), bytes, "{name}");
        }
    }

    #[test]
    fn a_semantically_invalid_state_is_refused_on_load_and_on_save() {
        let (_dir, store) = store();
        let mut invalid = accepted(5);
        invalid.statement_digest = None; // id without digest
        assert_eq!(store.commit(0, &invalid), Err(StoreError::InvalidState));
        // The same state written by hand with a matching checksum.
        let envelope = Envelope {
            schema: 1,
            generation: 1,
            sha256: checksum(&invalid).unwrap(),
            state: invalid,
        };
        std::fs::write(store.file(), serde_json::to_vec(&envelope).unwrap()).unwrap();
        assert_eq!(store.load().err(), Some(StoreError::InvalidState));
    }

    #[test]
    fn an_unavailable_folder_or_a_directory_in_place_of_the_file_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-a-folder");
        std::fs::write(&file, b"x").unwrap();
        assert!(TrustStore::open(&file).is_err());
        let (_d, store) = store();
        std::fs::create_dir(store.file()).unwrap();
        assert_eq!(store.load().err(), Some(StoreError::Corrupt));
        assert!(store.commit(0, &accepted(5)).is_err());
    }

    #[test]
    fn an_interrupted_atomic_write_leaves_the_previous_state() {
        let (_dir, store) = store();
        let old = accepted(5);
        let g = store.commit(0, &old).unwrap();
        // The process "dies" after the temporary file was written and flushed
        // and before the rename: the hook fails exactly there.
        let result = store.commit_with(g, &accepted(6), &|stage| {
            assert_eq!(stage, WriteStage::TempWritten);
            Err(std::io::Error::from(std::io::ErrorKind::Interrupted))
        });
        assert!(result.is_err());
        let loaded = store.load().unwrap();
        assert_eq!((loaded.generation, loaded.state), (g, old.clone()));
        assert!(!store.dir.join(TEMP_FILE).exists(), "cleaned up");
        // A temporary file that a real crash left behind is ignored and the
        // next write succeeds.
        std::fs::write(store.dir.join(TEMP_FILE), b"half a write").unwrap();
        assert_eq!(store.load().unwrap().state, old);
        let g2 = store.commit(g, &accepted(6)).unwrap();
        assert_eq!(store.load().unwrap().generation, g2);
    }

    #[test]
    fn concurrent_updates_are_serialised_and_none_is_lost() {
        let (_dir, store) = store();
        let store = Arc::new(store);
        store.commit(0, &accepted(5)).unwrap();
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let store = Arc::clone(&store);
                std::thread::spawn(move || {
                    for _ in 0..5 {
                        store
                            .update(|state| {
                                let mut next = state.clone();
                                next.last_seen_unix += 1;
                                Ok(next)
                            })
                            .unwrap();
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let loaded = store.load().unwrap();
        assert_eq!(loaded.generation, 1 + 8 * 5);
        assert_eq!(loaded.state.last_seen_unix, NOW + 8 * 5);
    }

    #[test]
    fn two_writers_from_the_same_base_cannot_both_win() {
        let (_dir, store) = store();
        let g = store.commit(0, &accepted(5)).unwrap();
        let mut a = accepted(5);
        a.last_seen_unix += 1;
        let mut b = accepted(5);
        b.last_seen_unix += 2;
        assert!(store.commit(g, &a).is_ok());
        assert_eq!(store.commit(g, &b), Err(StoreError::Stale));
    }

    #[test]
    fn a_busy_lock_fails_closed_and_an_abandoned_one_is_taken_over() {
        let (_dir, store) = store();
        let store = store.with_lock_wait(Duration::from_millis(60));
        let lock = store.dir.join(LOCK_FILE);
        std::fs::write(&lock, b"").unwrap();
        assert_eq!(store.commit(0, &accepted(5)), Err(StoreError::Busy));
        assert!(lock.exists(), "a live lock is not touched");
        // A lock older than the stale limit belongs to a crashed process.
        let old = std::time::SystemTime::now() - LOCK_STALE - Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&lock)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(store.commit(0, &accepted(5)), Ok(1));
        assert!(!lock.exists(), "released after the write");
    }

    #[test]
    fn the_lock_is_released_after_a_failed_update() {
        let (_dir, store) = store();
        let failed = store.update(|_| Err(OfferRejected::StatusReplay));
        assert_eq!(
            failed,
            Err(StoreError::Rejected(OfferRejected::StatusReplay))
        );
        assert!(!store.dir.join(LOCK_FILE).exists());
        assert!(store.update(|s| Ok(s.clone())).is_ok());
    }
}
