//! Persistent, fail-closed storage of the [`TrustState`].
//!
//! The high-water marks, the statement identity and the revocations must
//! survive restarts, otherwise a replayed old manifest would be accepted after
//! the next launch. Two small files live in the distribution's data folder:
//!
//! * `trust-state.json`: `{ schema, generation, state, sha256 }`;
//! * `trust-state.init`: `{ schema, generation, statement_id }`, the witness
//!   that a state was **once initialised** (see "Lost state" below).
//!
//! # Writing
//!
//! There is **no public way to store an arbitrary `TrustState`**. The only
//! writers take the typed results of verified transitions:
//!
//! * [`TrustStore::accept_status`] needs a `VerifiedKeyStatus` (a signature-
//!   checked statement) and computes the next state itself;
//! * [`TrustStore::record_offer`] needs an `AuthorizedOffer` (issued only by
//!   `evaluate_offer`) and re-checks it against the stored state;
//! * [`TrustStore::recover`] needs a `VerifiedKeyStatus` that is strictly
//!   newer than anything the lost state had seen.
//!
//! Every write is **atomic** (temporary file, `sync_all`, rename), a
//! **compare-and-swap** on the generation the caller read (`Stale` otherwise),
//! **monotonic** ([`ensure_not_older`]) and serialised by a lock file.
//!
//! ```compile_fail
//! // No public way to write an arbitrary state.
//! use agent_usage_monitor_core::update::{TrustState, TrustStore};
//! fn f(store: &TrustStore, state: &TrustState) {
//!     let _ = store.commit(0, state);
//! }
//! ```
//!
//! ```compile_fail
//! use agent_usage_monitor_core::update::{TrustState, TrustStore};
//! fn f(store: &TrustStore) {
//!     let _ = store.update(|s: &TrustState| Ok(s.clone()));
//! }
//! ```
//!
//! ```compile_fail
//! // Nor can the monotonicity check be bypassed through the hook entry point.
//! use agent_usage_monitor_core::update::{TrustState, TrustStore};
//! fn f(store: &TrustStore, state: &TrustState) {
//!     let _ = store.commit_with(0, state, &|_| Ok(()));
//! }
//! ```
//!
//! # Reading and failing closed
//!
//! An unreadable, truncated, damaged, oversized, linked or semantically invalid
//! file is an error and is **never** replaced by a default state (that would
//! silently drop the replay protection).
//!
//! # Lost state (first run vs deleted state)
//!
//! A missing state file is the *first run* only if the witness is missing too.
//! If the witness exists (or the state is older than the witness proves), the
//! state was lost or rolled back: [`StoreError::Lost`] blocks **updating** (the
//! rest of AUM is unaffected) and nothing is reset. Safe recovery is
//! [`TrustStore::recover`]: it accepts only a `B`-signed statement with a
//! `statement_id` strictly newer than the witness's, and starts from an empty
//! state under that statement (the same rule as the marks recovery of
//! `TrustState::accept_status`); the generation counter continues. In normal
//! operation the next release's statement does this automatically.
//!
//! # What this does and does not protect
//!
//! The SHA-256 in the file detects **accidental** damage (truncation, bit rot,
//! a half-written file). It is a checksum, not authentication: anyone who can
//! write the folder can write a consistent file. The witness only separates a
//! first run from an accidental or careless loss (a cleanup tool, a profile
//! restore, a partial copy). A local process running as the same user with
//! full write access to the folder can still delete both files, or replace
//! them with an older consistent pair, and thereby reset the protection of
//! *that user's installation*; such a process could equally replace the
//! application binary, which is outside this protection. The bound that
//! remains: a rolled-back state accepts only what a currently valid `B`-signed
//! statement (at most 365 days) and its manifest allow.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::authorization::{AuthorizationError, AuthorizedOffer, Current};
use super::channel::Channel;
use super::clock::Clock;
use super::manifest::parse_release_version;
use super::paths::is_link_or_reparse;
use super::rollback::{OfferRejected, TrustState};
use super::trust::VerifiedKeyStatus;

const STATE_FILE: &str = "trust-state.json";
const WITNESS_FILE: &str = "trust-state.init";
const TEMP_FILE: &str = "trust-state.json.tmp";
const WITNESS_TEMP_FILE: &str = "trust-state.init.tmp";
const LOCK_FILE: &str = "trust-state.lock";
const SCHEMA: u32 = 1;
/// Revoked lists are bounded (1024 versions, 256 key ids): far below this.
pub const MAX_STATE_FILE_BYTES: u64 = 256 * 1024;
const MAX_WITNESS_BYTES: u64 = 1024;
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
    /// The state existed before but is gone or older than the witness proves.
    /// Updating is blocked until [`TrustStore::recover`] succeeds.
    Lost {
        /// Statements up to this id may not be used to recover.
        floor_statement_id: u64,
        generation: u64,
    },
    /// The statement is not strictly newer than the lost state's.
    RecoveryRefused,
    /// Another writer holds the lock.
    Busy,
    /// The stored generation is not the one this write was based on.
    Stale,
    /// The new state would be older than the stored one.
    Regression,
    /// The transition itself was refused.
    Rejected(OfferRejected),
    /// The offer is not current against the stored state.
    Authorization(AuthorizationError),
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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Witness {
    schema: u32,
    generation: u64,
    statement_id: u64,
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
    /// The temporary state file is complete and flushed, the rename did not
    /// happen.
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

    fn witness_file(&self) -> PathBuf {
        self.dir.join(WITNESS_FILE)
    }

    fn read_small(&self, path: &Path, limit: u64) -> Result<Option<Vec<u8>>, StoreError> {
        let metadata = match std::fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if is_link_or_reparse(&metadata) || !metadata.is_file() {
            return Err(StoreError::Corrupt);
        }
        if metadata.len() > limit {
            return Err(StoreError::TooLarge);
        }
        let bytes = std::fs::read(path)?;
        if bytes.len() as u64 > limit {
            return Err(StoreError::TooLarge);
        }
        Ok(Some(bytes))
    }

    fn read_witness(&self) -> Result<Option<Witness>, StoreError> {
        let Some(bytes) = self.read_small(&self.witness_file(), MAX_WITNESS_BYTES)? else {
            return Ok(None);
        };
        let witness: Witness = serde_json::from_slice(&bytes).map_err(|_| StoreError::Corrupt)?;
        if witness.schema != SCHEMA || witness.generation == 0 {
            return Err(StoreError::Corrupt);
        }
        Ok(Some(witness))
    }

    fn read_state_file(&self) -> Result<Option<(TrustState, u64)>, StoreError> {
        let Some(bytes) = self.read_small(&self.file(), MAX_STATE_FILE_BYTES)? else {
            return Ok(None);
        };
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
        Ok(Some((envelope.state, envelope.generation)))
    }

    /// Reads and validates the persisted state. First run (neither file):
    /// `generation` 0 and the empty state. A lost or rolled-back state is
    /// [`StoreError::Lost`]; anything else that is wrong fails too.
    pub fn load(&self) -> Result<Loaded, StoreError> {
        let state = self.read_state_file()?;
        let witness = self.read_witness()?;
        match (state, witness) {
            (None, None) => Ok(Loaded {
                state: TrustState::default(),
                generation: 0,
            }),
            (None, Some(w)) => Err(StoreError::Lost {
                floor_statement_id: w.statement_id,
                generation: w.generation,
            }),
            (Some((state, generation)), witness) => {
                // The witness is written after the state, so it is never ahead
                // of an intact state; if it is, the state was replaced by an
                // older copy.
                if let Some(w) = witness {
                    if generation < w.generation || state.statement_id < w.statement_id {
                        return Err(StoreError::Lost {
                            floor_statement_id: w.statement_id,
                            generation: w.generation,
                        });
                    }
                }
                Ok(Loaded { state, generation })
            }
        }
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

    /// Stores the state after a signature-verified key-status statement
    /// (monotonic; a strictly newer statement also recovers poisoned marks).
    /// `base` must be the [`Current`] the caller read; returns the new
    /// generation.
    pub fn accept_status(
        &self,
        base: &Current,
        status: &VerifiedKeyStatus,
    ) -> Result<u64, StoreError> {
        let _lock = self.lock()?;
        let loaded = self.load()?;
        if loaded.generation != base.generation() {
            return Err(StoreError::Stale);
        }
        let next = loaded.state.accept_status(status, base.now_unix())?;
        self.write_locked(&loaded, &next, &|_| Ok(()))
    }

    /// Stores the high-water marks of an offer issued by `evaluate_offer`.
    /// `base` is the [`Current`] the offer was evaluated against; the offer is
    /// checked against the stored state again.
    pub fn record_offer(&self, base: &Current, offer: &AuthorizedOffer) -> Result<u64, StoreError> {
        let _lock = self.lock()?;
        let loaded = self.load()?;
        if loaded.generation != base.generation() {
            return Err(StoreError::Stale);
        }
        offer
            .ensure_current(base)
            .map_err(StoreError::Authorization)?;
        self.write_locked(&loaded, offer.next_state(), &|_| Ok(()))
    }

    /// Recovery from [`StoreError::Lost`]: only a `B`-signed statement that is
    /// strictly newer than the lost state's witness is accepted; the new state
    /// starts empty under that statement and the generation continues.
    pub fn recover(&self, status: &VerifiedKeyStatus, now_unix: i64) -> Result<u64, StoreError> {
        let _lock = self.lock()?;
        let (floor, generation) = match self.load() {
            Err(StoreError::Lost {
                floor_statement_id,
                generation,
            }) => (floor_statement_id, generation),
            // Nothing to recover from.
            Ok(_) => return Err(StoreError::RecoveryRefused),
            Err(other) => return Err(other),
        };
        if status.status().statement_id <= floor {
            return Err(StoreError::RecoveryRefused);
        }
        let next = TrustState::default().accept_status(status, now_unix)?;
        let from = Loaded {
            state: TrustState::default(),
            generation,
        };
        self.write_locked(&from, &next, &|_| Ok(()))
    }

    /// Test-only raw writers (absent from every non-test build).
    #[cfg(test)]
    pub(super) fn commit_raw(
        &self,
        base_generation: u64,
        next: &TrustState,
    ) -> Result<u64, StoreError> {
        self.commit_with_hook(base_generation, next, &|_| Ok(()))
    }

    #[cfg(test)]
    pub(super) fn update_raw(
        &self,
        change: impl FnOnce(&TrustState) -> Result<TrustState, OfferRejected>,
    ) -> Result<u64, StoreError> {
        let _lock = self.lock()?;
        let loaded = self.load()?;
        let next = change(&loaded.state)?;
        self.write_locked(&loaded, &next, &|_| Ok(()))
    }

    #[cfg(test)]
    pub(super) fn commit_with_hook(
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

    fn write_atomic(
        &self,
        name: &str,
        temp: &str,
        bytes: &[u8],
        hook: Hook<'_>,
    ) -> Result<(), StoreError> {
        let temp = self.dir.join(temp);
        let result = (|| -> Result<(), StoreError> {
            {
                let mut file = std::fs::File::create(&temp)?;
                file.write_all(bytes)?;
                file.sync_all()?;
            }
            hook(WriteStage::TempWritten)?;
            std::fs::rename(&temp, self.dir.join(name))?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        result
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
        // State first, witness second: the witness is never ahead of the state.
        self.write_atomic(STATE_FILE, TEMP_FILE, &bytes, hook)?;
        let witness = Witness {
            schema: SCHEMA,
            generation,
            statement_id: next.statement_id,
        };
        let witness_bytes = serde_json::to_vec(&witness).map_err(|_| StoreError::Corrupt)?;
        self.write_atomic(WITNESS_FILE, WITNESS_TEMP_FILE, &witness_bytes, &|_| Ok(()))?;
        Ok(generation)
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
                // Windows reports a lock file that another writer has just
                // removed (delete pending) as "access denied": it is contention,
                // not a permanent refusal; a real one still ends the wait.
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                    if started.elapsed() >= self.lock_wait {
                        return Err(error.into());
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
pub(super) fn ensure_not_older(old: &TrustState, new: &TrustState) -> Result<(), StoreError> {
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

    fn status(id: u64) -> VerifiedKeyStatus {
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

    fn cur(store: &TrustStore) -> Current {
        store
            .current(&ManualClock::new(NOW), Channel::WindowsInstaller)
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
        assert_eq!(store.commit_raw(0, &state), Ok(1));
        let again = TrustStore::open(&dir.path().join("update")).unwrap();
        let loaded = again.load().unwrap();
        assert_eq!(loaded.generation, 1);
        assert_eq!(loaded.state, state);
    }

    #[test]
    fn typed_transitions_persist_and_replay_is_rejected_after_a_restart() {
        use crate::update::rollback::{OfferInputs, evaluate_offer};
        let (dir, store) = store();
        let n = status(5);
        let m = {
            let (doc, sig) = signed_manifest(&manifest_value());
            crate::update::trust::verify_manifest(&doc, &sig, &n, &anchors(), NOW).unwrap()
        };
        let base = cur(&store);
        store.accept_status(&base, &n).unwrap();
        let base = cur(&store);
        let offer = offer_for(&n, &m, base.state()).unwrap();
        store.record_offer(&base, &offer).unwrap();
        assert_eq!(store.load().unwrap().state, *offer.next_state());
        // The next statement.
        store.accept_status(&cur(&store), &status(6)).unwrap();
        drop(store);
        let after_restart = TrustStore::open(&dir.path().join("update")).unwrap();
        let loaded = after_restart.load().unwrap();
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
    fn typed_writes_are_compare_and_swap_and_check_the_offer() {
        let (_dir, store) = store();
        let n = status(5);
        let base = cur(&store);
        store.accept_status(&base, &n).unwrap();
        // The same base twice: the second writer lost.
        assert_eq!(
            store.accept_status(&base, &status(6)),
            Err(StoreError::Stale)
        );
        // An offer whose statement is superseded is refused.
        let m = {
            let (doc, sig) = signed_manifest(&manifest_value());
            crate::update::trust::verify_manifest(&doc, &sig, &n, &anchors(), NOW).unwrap()
        };
        let base = cur(&store);
        let offer = offer_for(&n, &m, base.state()).unwrap();
        store.accept_status(&base, &status(6)).unwrap();
        let moved = cur(&store);
        assert_eq!(
            store.record_offer(&moved, &offer),
            Err(StoreError::Authorization(
                AuthorizationError::StatementSuperseded
            ))
        );
        // A stale base is refused before anything else.
        assert_eq!(store.record_offer(&base, &offer), Err(StoreError::Stale));
        // An older statement is a replay, not a write.
        assert_eq!(
            store.accept_status(&cur(&store), &n),
            Err(StoreError::Rejected(OfferRejected::StatusReplay))
        );
    }

    #[test]
    fn an_older_state_cannot_overwrite_a_newer_one() {
        let (_dir, store) = store();
        let newer = accepted(6);
        let g = store.commit_raw(0, &newer).unwrap();
        assert_eq!(
            store.commit_raw(g, &accepted(5)),
            Err(StoreError::Regression)
        );
        let mut marked = newer.clone();
        marked.sequence_high = 10;
        marked.manifest_digest = Some(sha_hex(b"m"));
        let g = store.commit_raw(g, &marked).unwrap();
        assert_eq!(store.commit_raw(g, &newer), Err(StoreError::Regression));
        let mut revoked = marked.clone();
        revoked.revoked_versions = vec!["0.5.0".into()];
        revoked.revoked_key_ids = vec![id(P1).as_str().to_string()];
        let g = store.commit_raw(g, &revoked).unwrap();
        assert_eq!(store.commit_raw(g, &marked), Err(StoreError::Regression));
        let mut earlier = revoked.clone();
        earlier.last_seen_unix -= 1;
        assert_eq!(store.commit_raw(g, &earlier), Err(StoreError::Regression));
        let mut other = revoked.clone();
        other.manifest_digest = Some(sha_hex(b"other"));
        assert_eq!(store.commit_raw(g, &other), Err(StoreError::Regression));
        assert_eq!(store.load().unwrap().state, revoked);
    }

    #[test]
    fn only_a_strictly_newer_statement_may_lower_the_marks() {
        let (_dir, store) = store();
        let mut poisoned = accepted(5);
        poisoned.sequence_high = 9_000_000;
        poisoned.manifest_digest = Some(sha_hex(b"x"));
        let g = store.commit_raw(0, &poisoned).unwrap();
        let mut lowered = poisoned.clone();
        lowered.sequence_high = 1;
        assert_eq!(store.commit_raw(g, &lowered), Err(StoreError::Regression));
        // The same statement again changes nothing and lowers nothing.
        let same = store.accept_status(&cur(&store), &status(5)).unwrap();
        assert_eq!(store.load().unwrap().state.sequence_high, 9_000_000);
        // The strictly newer, signed statement recovers.
        let g = store.accept_status(&cur(&store), &status(6)).unwrap();
        assert!(g > same);
        let loaded = store.load().unwrap();
        assert_eq!((loaded.generation, loaded.state.sequence_high), (g, 0));
    }

    #[test]
    fn a_stale_generation_is_refused() {
        let (_dir, store) = store();
        let g1 = store.commit_raw(0, &accepted(5)).unwrap();
        let g2 = store.commit_raw(g1, &accepted(6)).unwrap();
        assert_eq!(store.commit_raw(g1, &accepted(7)), Err(StoreError::Stale));
        assert_eq!(store.load().unwrap().generation, g2);
        let current = cur(&store);
        assert!(store.is_current(&current).unwrap());
        store.commit_raw(g2, &accepted(7)).unwrap();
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
            assert!(store.commit_raw(0, &accepted(5)).is_err(), "{name}");
            assert!(store.update_raw(|s| Ok(s.clone())).is_err(), "{name}");
            assert!(
                store
                    .accept_status(
                        &Current::for_test(&TrustState::default(), NOW, Channel::WindowsInstaller),
                        &status(5)
                    )
                    .is_err(),
                "{name}"
            );
            assert_eq!(std::fs::read(store.file()).unwrap(), bytes, "{name}");
        }
    }

    #[test]
    fn a_semantically_invalid_state_is_refused_on_load_and_on_save() {
        let (_dir, store) = store();
        let mut invalid = accepted(5);
        invalid.statement_digest = None;
        assert_eq!(store.commit_raw(0, &invalid), Err(StoreError::InvalidState));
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
        assert!(store.commit_raw(0, &accepted(5)).is_err());
    }

    #[test]
    fn an_interrupted_atomic_write_leaves_the_previous_state() {
        let (_dir, store) = store();
        let old = accepted(5);
        let g = store.commit_raw(0, &old).unwrap();
        let result = store.commit_with_hook(g, &accepted(6), &|stage| {
            assert_eq!(stage, WriteStage::TempWritten);
            Err(std::io::Error::from(std::io::ErrorKind::Interrupted))
        });
        assert!(result.is_err());
        let loaded = store.load().unwrap();
        assert_eq!((loaded.generation, loaded.state), (g, old.clone()));
        assert!(!store.dir.join(TEMP_FILE).exists(), "cleaned up");
        std::fs::write(store.dir.join(TEMP_FILE), b"half a write").unwrap();
        assert_eq!(store.load().unwrap().state, old);
        let g2 = store.commit_raw(g, &accepted(6)).unwrap();
        assert_eq!(store.load().unwrap().generation, g2);
    }

    #[test]
    fn concurrent_updates_are_serialised_and_none_is_lost() {
        let (_dir, store) = store();
        let store = Arc::new(store);
        store.commit_raw(0, &accepted(5)).unwrap();
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let store = Arc::clone(&store);
                std::thread::spawn(move || {
                    for _ in 0..5 {
                        store
                            .update_raw(|state| {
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
    fn concurrent_typed_writers_and_restarts_never_lose_or_regress_state() {
        let (dir, store) = store();
        drop(store);
        let path = dir.path().join("update");
        // Every thread has its own store object (a "restart" each round) and
        // races to accept statements 1..=6; whoever loses retries on Stale.
        let threads: Vec<_> = (1..=6u64)
            .map(|id| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let status = status(id);
                    loop {
                        let store = TrustStore::open(&path).unwrap();
                        let base = cur(&store);
                        match store.accept_status(&base, &status) {
                            Ok(_) => break,
                            // Another thread got in between, or this statement
                            // is already outdated: both are final answers for
                            // an older id.
                            Err(StoreError::Stale | StoreError::Busy) => continue,
                            Err(StoreError::Rejected(OfferRejected::StatusReplay)) => break,
                            Err(other) => panic!("{other:?}"),
                        }
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let loaded = TrustStore::open(&path).unwrap().load().unwrap();
        assert_eq!(loaded.state.statement_id, 6, "the newest statement won");
        assert!(loaded.generation >= 1);
        assert!(!path.join(LOCK_FILE).exists());
    }

    #[test]
    fn a_busy_lock_fails_closed_and_an_abandoned_one_is_taken_over() {
        let (_dir, store) = store();
        let store = store.with_lock_wait(Duration::from_millis(60));
        let lock = store.dir.join(LOCK_FILE);
        std::fs::write(&lock, b"").unwrap();
        assert_eq!(store.commit_raw(0, &accepted(5)), Err(StoreError::Busy));
        assert!(lock.exists(), "a live lock is not touched");
        let old = std::time::SystemTime::now() - LOCK_STALE - Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&lock)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(store.commit_raw(0, &accepted(5)), Ok(1));
        assert!(!lock.exists(), "released after the write");
    }

    #[test]
    fn the_lock_is_released_after_a_failed_update() {
        let (_dir, store) = store();
        let failed = store.update_raw(|_| Err(OfferRejected::StatusReplay));
        assert_eq!(
            failed,
            Err(StoreError::Rejected(OfferRejected::StatusReplay))
        );
        assert!(!store.dir.join(LOCK_FILE).exists());
        assert!(store.update_raw(|s| Ok(s.clone())).is_ok());
    }

    // ------------------------------------------------------------ lost state

    fn lost(floor: u64, generation: u64) -> StoreError {
        StoreError::Lost {
            floor_statement_id: floor,
            generation,
        }
    }

    #[test]
    fn a_deleted_state_is_lost_not_a_first_run() {
        let (_dir, store) = store();
        let mut state = accepted(5);
        state.sequence_high = 10;
        state.manifest_digest = Some(sha_hex(b"m"));
        let g = store.commit_raw(0, &state).unwrap();
        std::fs::remove_file(store.file()).unwrap();
        assert_eq!(store.load().err(), Some(lost(5, g)));
        assert_eq!(
            store
                .current(&ManualClock::new(NOW), Channel::WindowsInstaller)
                .err(),
            Some(lost(5, g))
        );
        // Nothing may write a default over it, and nothing was created.
        assert!(store.commit_raw(0, &accepted(5)).is_err());
        assert!(!store.file().exists());
    }

    #[test]
    fn an_older_copy_of_the_state_is_detected_as_a_rollback() {
        let (_dir, store) = store();
        let g1 = store.commit_raw(0, &accepted(5)).unwrap();
        let old_copy = std::fs::read(store.file()).unwrap();
        let g2 = store.commit_raw(g1, &accepted(6)).unwrap();
        std::fs::write(store.file(), old_copy).unwrap();
        assert_eq!(store.load().err(), Some(lost(6, g2)));
    }

    #[test]
    fn a_missing_witness_alone_does_not_block() {
        let (_dir, store) = store();
        store.commit_raw(0, &accepted(5)).unwrap();
        std::fs::remove_file(store.witness_file()).unwrap();
        assert_eq!(store.load().unwrap().state.statement_id, 5);
        // The next write restores it.
        let g = store.update_raw(|s| Ok(s.clone())).unwrap();
        assert_eq!(store.read_witness().unwrap().unwrap().generation, g);
        // A damaged witness fails closed.
        std::fs::write(store.witness_file(), b"{").unwrap();
        assert_eq!(store.load().err(), Some(StoreError::Corrupt));
    }

    #[test]
    fn recovery_needs_a_strictly_newer_signed_statement() {
        let (_dir, store) = store();
        let g = store.commit_raw(0, &accepted(5)).unwrap();
        std::fs::remove_file(store.file()).unwrap();
        // Not a loss, nothing to recover: refused.
        let healthy =
            TrustStore::open(store.dir.parent().unwrap().join("other").as_path()).unwrap();
        assert_eq!(
            healthy.recover(&status(9), NOW),
            Err(StoreError::RecoveryRefused)
        );
        // The same or an older statement does not recover and writes nothing.
        for id in [3, 5] {
            assert_eq!(
                store.recover(&status(id), NOW),
                Err(StoreError::RecoveryRefused)
            );
        }
        assert!(!store.file().exists());
        assert_eq!(store.load().err(), Some(lost(5, g)));
        // A newer one does; the generation continues and the marks start empty.
        let g2 = store.recover(&status(6), NOW).unwrap();
        assert_eq!(g2, g + 1);
        let loaded = store.load().unwrap();
        assert_eq!(loaded.state.statement_id, 6);
        assert_eq!(loaded.state.sequence_high, 0);
        // And it is a normal state again: replays of statement 5 are refused.
        assert_eq!(
            store.accept_status(&cur(&store), &status(5)),
            Err(StoreError::Rejected(OfferRejected::StatusReplay))
        );
    }

    #[test]
    fn deleting_both_files_is_indistinguishable_from_a_first_run() {
        // The documented limit: a local process with full write access to the
        // folder can reset the protection of this installation.
        let (_dir, store) = store();
        store.commit_raw(0, &accepted(5)).unwrap();
        std::fs::remove_file(store.file()).unwrap();
        std::fs::remove_file(store.witness_file()).unwrap();
        assert_eq!(store.load().unwrap().generation, 0);
    }
}
