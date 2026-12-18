//! Persistent, fail-closed storage of the [`TrustState`].
//!
//! The high-water marks, the statement identity and the revocations must
//! survive restarts, otherwise a replayed old manifest would be accepted after
//! the next launch.
//!
//! # Two full copies, written ahead
//!
//! Two files live in the distribution's data folder, both the same envelope
//! `{ schema, generation, state, sha256 }`:
//!
//! * `trust-state.floor`: the **floor**, a full copy of the state, written
//!   **first**;
//! * `trust-state.json`: the state, written **second**.
//!
//! Each file is replaced atomically (temporary file, `sync_all`, rename); the
//! generation grows by one per write. Because the floor is a *complete* copy
//! and is always written before the state, every interruption leaves a
//! readable picture and nothing that was ever recorded can be lost:
//!
//! | state file | floor file | meaning | result |
//! |---|---|---|---|
//! | missing | missing | first run | generation 0, empty state |
//! | gen *n* | gen *n* (same bytes) | normal | state |
//! | gen *n* | gen *n*+k | interrupted write (state not yet replaced), or an older state copy | the **floor** (never lower marks); the state file is rewritten |
//! | gen *n*+k | gen *n* / missing / damaged | stale or lost floor (someone else's tampering; the protocol itself never produces this) | the state; the floor is rewritten |
//! | missing | gen 1 | first write interrupted before the state file existed | the floor |
//! | missing | gen > 1 | the state file was lost (it is never absent between two writes) | **[`StoreError::Lost`]** |
//! | damaged | valid | the state file is damaged | **[`StoreError::Lost`]** |
//! | damaged / either unreadable | missing or damaged | nothing trustworthy left | the error (fail closed) |
//! | same generation, different content | | inconsistent | `Corrupt` |
//!
//! The rewriting of a lagging copy ("repair") happens under the lock at the
//! next [`TrustStore::current`] and with every write. Readers take no lock and
//! may see the two files at different points of a concurrent write; both
//! orders resolve to the newer of the two, so a reader never sees a state
//! older than one that was committed.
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
//!   newer than the lost state's floor.
//!
//! Every write is a **compare-and-swap** on the generation the caller read
//! (`Stale` otherwise), **monotonic** (`ensure_not_older`) and serialised
//! across threads and processes by a lock file.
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
//! file is never replaced by a default state (that would silently drop the
//! replay protection).
//!
//! # Lost state and recovery
//!
//! [`StoreError::Lost`] blocks **updating only**; the rest of AUM is
//! unaffected and nothing is reset. The floor still holds the complete last
//! state, so recovery loses nothing:
//! [`TrustStore::recovery_floor`] returns it, the caller verifies the newly
//! downloaded statement **against that floor** (replay, expiry, clock rollback
//! and revoked keys are judged exactly as before the loss), and
//! [`TrustStore::recover`] accepts it only if its `statement_id` is **strictly
//! newer** than the floor's. The new state is `floor.accept_status(statement)`:
//! revoked keys and versions and the clock mark are carried over, only the
//! poisoned-mark relief of a strictly newer statement applies. Used, older or
//! replayed statements are refused and the updater stays blocked.
//!
//! # What this does and does not protect
//!
//! The SHA-256 in the files detects **accidental** damage (truncation, bit
//! rot). It is a checksum, not authentication: anyone who can write the folder
//! can write a consistent file. A local process running as the same user with
//! full write access can delete **both** files (indistinguishable from a first
//! run) or put back an older consistent pair, and thereby reset the protection
//! of *that user's installation*; such a process could equally replace the
//! application binary, which is outside this protection. The bound that
//! remains: a reset installation accepts only what a currently valid
//! `B`-signed statement (at most 365 days) and its manifest allow.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::authorization::{AuthorizationError, AuthorizedOffer, Current};
use super::channel::Channel;
use super::clock::Clock;
use super::lockfile::{DEFAULT_LOCK_WAIT, FileLock, LockError};
use super::manifest::parse_release_version;
use super::paths::is_link_or_reparse;
use super::rollback::{OfferRejected, TrustState};
use super::trust::{VerifiedKeyStatus, hex_encode};

const STATE_FILE: &str = "trust-state.json";
const FLOOR_FILE: &str = "trust-state.floor";
const STATE_TEMP: &str = "trust-state.json.tmp";
const FLOOR_TEMP: &str = "trust-state.floor.tmp";
const LOCK_FILE: &str = "trust-state.lock";
const SCHEMA: u32 = 1;
/// Revoked lists are bounded (1024 versions, 256 key ids): far below this.
pub const MAX_STATE_FILE_BYTES: u64 = 256 * 1024;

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
    /// The state existed before but its file is gone or damaged. Updating is
    /// blocked until [`TrustStore::recover`] succeeds.
    Lost {
        /// Statements up to this id may not be used to recover.
        floor_statement_id: u64,
        generation: u64,
    },
    /// The statement is not strictly newer than the lost state's, or there is
    /// nothing to recover from.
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

impl From<LockError> for StoreError {
    fn from(error: LockError) -> Self {
        match error {
            LockError::Busy => StoreError::Busy,
            LockError::Io(kind) => StoreError::Unavailable(kind),
        }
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

fn checksum(state: &TrustState) -> Result<String, StoreError> {
    let bytes = serde_json::to_vec(state).map_err(|_| StoreError::Corrupt)?;
    Ok(hex_encode(&Sha256::digest(bytes)))
}

fn parse_envelope(bytes: &[u8]) -> Result<(TrustState, u64), StoreError> {
    let envelope: Envelope = serde_json::from_slice(bytes).map_err(|_| StoreError::Corrupt)?;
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
    Ok((envelope.state, envelope.generation))
}

fn encode(state: &TrustState, generation: u64) -> Result<Vec<u8>, StoreError> {
    let envelope = Envelope {
        schema: SCHEMA,
        generation,
        state: state.clone(),
        sha256: checksum(state)?,
    };
    serde_json::to_vec_pretty(&envelope).map_err(|_| StoreError::Corrupt)
}

/// A state read from the store together with its generation (0 = first run).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub state: TrustState,
    pub generation: u64,
}

/// Where a simulated failure is injected in tests; production passes none.
/// A hook that fails at a stage stands for a crash at exactly that point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WriteStage {
    /// The temporary floor is complete and flushed, not yet renamed.
    FloorTemp,
    /// The floor is replaced; the state file is still the old one.
    FloorPublished,
    /// The temporary state file is complete and flushed, not yet renamed.
    StateTemp,
    /// Both files are replaced.
    StatePublished,
}

#[cfg(test)]
pub(super) const ALL_STAGES: [WriteStage; 4] = [
    WriteStage::FloorTemp,
    WriteStage::FloorPublished,
    WriteStage::StateTemp,
    WriteStage::StatePublished,
];

type Hook<'a> = &'a dyn Fn(WriteStage) -> std::io::Result<()>;

/// What one of the two files holds.
enum Slot {
    Missing,
    Damaged(StoreError),
    Valid(TrustState, u64),
}

/// Which copy lags behind the effective state and must be rewritten.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Repair {
    Nothing,
    Floor,
    State,
}

enum Outcome {
    Ready {
        state: TrustState,
        generation: u64,
        repair: Repair,
    },
    Lost {
        floor: TrustState,
        generation: u64,
    },
}

/// The table of the module documentation.
fn resolve(state: Slot, floor: Slot) -> Result<Outcome, StoreError> {
    use Slot::{Damaged, Missing, Valid};
    let ready = |state, generation, repair| {
        Ok(Outcome::Ready {
            state,
            generation,
            repair,
        })
    };
    match (state, floor) {
        (Missing, Missing) => ready(TrustState::default(), 0, Repair::Nothing),
        (Valid(s, sg), Missing | Damaged(_)) => ready(s, sg, Repair::Floor),
        (Valid(s, sg), Valid(f, fg)) => match sg.cmp(&fg) {
            std::cmp::Ordering::Equal if s == f => ready(s, sg, Repair::Nothing),
            std::cmp::Ordering::Equal => Err(StoreError::Corrupt),
            std::cmp::Ordering::Greater => ready(s, sg, Repair::Floor),
            // The floor is the newer complete copy: never use the older state.
            std::cmp::Ordering::Less => ready(f, fg, Repair::State),
        },
        (Missing, Valid(f, 1)) => ready(f, 1, Repair::State),
        (Missing | Damaged(_), Valid(f, fg)) => Ok(Outcome::Lost {
            floor: f,
            generation: fg,
        }),
        (Damaged(error), _) | (Missing, Damaged(error)) => Err(error),
    }
}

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

    fn floor_file(&self) -> PathBuf {
        self.dir.join(FLOOR_FILE)
    }

    fn read_slot(&self, path: &Path) -> Result<Slot, StoreError> {
        let metadata = match std::fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Slot::Missing),
            Err(error) => return Err(error.into()),
        };
        if is_link_or_reparse(&metadata) || !metadata.is_file() {
            return Ok(Slot::Damaged(StoreError::Corrupt));
        }
        if metadata.len() > MAX_STATE_FILE_BYTES {
            return Ok(Slot::Damaged(StoreError::TooLarge));
        }
        // An access failure is not damage: it propagates.
        let bytes = std::fs::read(path)?;
        if bytes.len() as u64 > MAX_STATE_FILE_BYTES {
            return Ok(Slot::Damaged(StoreError::TooLarge));
        }
        Ok(match parse_envelope(&bytes) {
            Ok((state, generation)) => Slot::Valid(state, generation),
            Err(error) => Slot::Damaged(error),
        })
    }

    fn outcome(&self) -> Result<Outcome, StoreError> {
        // Either order of reading resolves to the newer copy; no lock needed.
        let floor = self.read_slot(&self.floor_file())?;
        let state = self.read_slot(&self.file())?;
        resolve(state, floor)
    }

    /// Reads and validates the persisted state. First run (neither file):
    /// `generation` 0 and the empty state. A lost state is
    /// [`StoreError::Lost`]; anything else that is wrong fails too.
    pub fn load(&self) -> Result<Loaded, StoreError> {
        match self.outcome()? {
            Outcome::Ready {
                state, generation, ..
            } => Ok(Loaded { state, generation }),
            Outcome::Lost { floor, generation } => Err(StoreError::Lost {
                floor_statement_id: floor.statement_id,
                generation,
            }),
        }
    }

    /// The complete last state of a lost store, to verify a new statement
    /// against and to recover from. `RecoveryRefused` when nothing is lost.
    pub fn recovery_floor(&self) -> Result<Loaded, StoreError> {
        match self.outcome()? {
            Outcome::Lost { floor, generation } => Ok(Loaded {
                state: floor,
                generation,
            }),
            Outcome::Ready { .. } => Err(StoreError::RecoveryRefused),
        }
    }

    fn lock(&self) -> Result<FileLock, StoreError> {
        Ok(FileLock::acquire(
            &self.dir.join(LOCK_FILE),
            self.lock_wait,
        )?)
    }

    /// Rewrites the lagging copy at the same generation (under the lock).
    fn repair(&self) -> Result<(), StoreError> {
        let _lock = self.lock()?;
        if let Outcome::Ready {
            state,
            generation,
            repair,
        } = self.outcome()?
        {
            let bytes = encode(&state, generation)?;
            let none: Hook<'_> = &|_| Ok(());
            match repair {
                Repair::Nothing => {}
                Repair::Floor => self.write_atomic(FLOOR_FILE, FLOOR_TEMP, &bytes, none, None)?,
                Repair::State => self.write_atomic(STATE_FILE, STATE_TEMP, &bytes, none, None)?,
            }
        }
        Ok(())
    }

    /// The authoritative [`Current`]: the persisted state, the clock now and a
    /// freshly classified channel. Fails closed with the store. A lagging copy
    /// is repaired on the way (best effort: a busy lock does not fail a read).
    pub fn current(&self, clock: &dyn Clock, channel: Channel) -> Result<Current, StoreError> {
        let (state, generation, repair) = match self.outcome()? {
            Outcome::Ready {
                state,
                generation,
                repair,
            } => (state, generation, repair),
            Outcome::Lost { floor, generation } => {
                return Err(StoreError::Lost {
                    floor_statement_id: floor.statement_id,
                    generation,
                });
            }
        };
        if repair != Repair::Nothing {
            let _ = self.repair();
        }
        Ok(Current::from_store(
            state,
            generation,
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
    /// strictly newer than the lost state's is accepted. The new state is the
    /// floor advanced by that statement (revocations and the clock mark are
    /// carried over); the generation continues.
    pub fn recover(&self, status: &VerifiedKeyStatus, now_unix: i64) -> Result<u64, StoreError> {
        let _lock = self.lock()?;
        let floor = self.recovery_floor()?;
        if status.status().statement_id <= floor.state.statement_id {
            return Err(StoreError::RecoveryRefused);
        }
        let next = floor.state.accept_status(status, now_unix)?;
        self.write_locked(&floor, &next, &|_| Ok(()))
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

    /// Temp file, flush, (stage), rename, (stage). A failing hook stands for a
    /// crash: the files stay exactly as they are at that point (only a
    /// leftover temporary file of our own is tidied).
    fn write_atomic(
        &self,
        name: &str,
        temp: &str,
        bytes: &[u8],
        hook: Hook<'_>,
        stages: Option<(WriteStage, WriteStage)>,
    ) -> Result<(), StoreError> {
        let temp = self.dir.join(temp);
        let result = (|| -> Result<(), StoreError> {
            {
                let mut file = std::fs::File::create(&temp)?;
                file.write_all(bytes)?;
                file.sync_all()?;
            }
            if let Some((written, _)) = stages {
                hook(written)?;
            }
            std::fs::rename(&temp, self.dir.join(name))?;
            if let Some((_, published)) = stages {
                hook(published)?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        result
    }

    /// Floor first, state second (see the module documentation).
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
        let bytes = encode(next, generation)?;
        self.write_atomic(
            FLOOR_FILE,
            FLOOR_TEMP,
            &bytes,
            hook,
            Some((WriteStage::FloorTemp, WriteStage::FloorPublished)),
        )?;
        self.write_atomic(
            STATE_FILE,
            STATE_TEMP,
            &bytes,
            hook,
            Some((WriteStage::StateTemp, WriteStage::StatePublished)),
        )?;
        Ok(generation)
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
    use crate::update::lockfile::FileLock;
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
                            Err(StoreError::RecoveryRefused) => {
                                // Refused for good only while it is lost and
                                // this statement is not newer; otherwise
                                // someone recovered first: go on normally.
                                match store.load() {
                                    Err(StoreError::Lost {
                                        floor_statement_id, ..
                                    }) if floor_statement_id >= id => return,
                                    _ => continue,
                                }
                            }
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
        assert!(
            FileLock::acquire(&path.join(LOCK_FILE), Duration::from_millis(500)).is_ok(),
            "released"
        );
    }

    #[test]
    fn a_busy_lock_fails_closed_and_is_never_taken_over() {
        let (_dir, store) = store();
        let store = store.with_lock_wait(Duration::from_millis(60));
        let lock = store.dir.join(LOCK_FILE);
        // Another owner (here: a held system lock) keeps it, however old the
        // file looks.
        let held = FileLock::acquire(&lock, Duration::from_secs(1)).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(3600);
        let _ = std::fs::File::options()
            .write(true)
            .open(&lock)
            .and_then(|f| f.set_modified(old));
        assert_eq!(store.commit_raw(0, &accepted(5)), Err(StoreError::Busy));
        assert!(store.load().unwrap().generation == 0, "nothing was written");
        drop(held);
        assert_eq!(store.commit_raw(0, &accepted(5)), Ok(1));
        assert!(lock.exists(), "the lock file is permanent");
    }

    #[test]
    fn the_lock_is_released_after_a_failed_update() {
        let (_dir, store) = store();
        let failed = store.update_raw(|_| Err(OfferRejected::StatusReplay));
        assert_eq!(
            failed,
            Err(StoreError::Rejected(OfferRejected::StatusReplay))
        );
        assert!(
            FileLock::acquire(&store.dir.join(LOCK_FILE), Duration::from_millis(500)).is_ok(),
            "released"
        );
        assert!(store.update_raw(|s| Ok(s.clone())).is_ok());
    }

    // ------------------------------------------------------------ lost state

    fn lost(floor: u64, generation: u64) -> StoreError {
        StoreError::Lost {
            floor_statement_id: floor,
            generation,
        }
    }

    /// A state with marks and revocations, so that losing any of them shows.
    fn rich(statement: u64, sequence: u64) -> TrustState {
        let mut state = accepted(statement);
        state.sequence_high = sequence;
        state.manifest_digest = Some(sha_hex(format!("m{sequence}").as_bytes()));
        state.revoked_versions = vec!["0.5.0".into()];
        state.revoked_key_ids = vec![id(P2).as_str().to_string()];
        state
    }

    fn fail_at(stage: WriteStage) -> impl Fn(WriteStage) -> std::io::Result<()> {
        move |reached| {
            if reached == stage {
                Err(std::io::Error::from(std::io::ErrorKind::Interrupted))
            } else {
                Ok(())
            }
        }
    }

    fn files_agree(store: &TrustStore) -> bool {
        std::fs::read(store.file()).unwrap() == std::fs::read(store.floor_file()).unwrap()
    }

    #[test]
    fn a_crash_at_every_stage_never_lowers_the_marks_or_forgets_revocations() {
        for stage in ALL_STAGES {
            let (dir, store) = store();
            let old = rich(5, 10);
            let g = store.commit_raw(0, &old).unwrap();
            let new = rich(5, 11);
            let result = store.commit_with_hook(g, &new, &fail_at(stage));
            assert!(result.is_err(), "{stage:?}");
            // A leftover temporary file of the crashed write must not matter.
            std::fs::write(store.dir.join(FLOOR_TEMP), b"half").unwrap();
            std::fs::write(store.dir.join(STATE_TEMP), b"half").unwrap();
            // "Restart": a new store object on the same folder.
            let reopened = TrustStore::open(&dir.path().join("update")).unwrap();
            let loaded = reopened.load().unwrap();
            let expected = match stage {
                // The floor was not replaced yet: still the old complete state.
                WriteStage::FloorTemp => (&old, g),
                // From here the new state is complete in the floor.
                _ => (&new, g + 1),
            };
            assert_eq!((&loaded.state, loaded.generation), expected, "{stage:?}");
            assert!(loaded.state.sequence_high >= old.sequence_high, "{stage:?}");
            assert_eq!(loaded.state.revoked_versions, old.revoked_versions);
            assert_eq!(loaded.state.revoked_key_ids, old.revoked_key_ids);
            // Reading repairs the lagging copy; both files agree afterwards.
            reopened
                .current(&ManualClock::new(NOW), Channel::WindowsInstaller)
                .unwrap();
            assert!(files_agree(&reopened), "{stage:?}");
            assert_eq!(reopened.load().unwrap(), loaded, "{stage:?}");
            // And the store works: the next write continues the generation.
            let again = reopened
                .commit_raw(loaded.generation, &rich(5, 12))
                .unwrap();
            assert_eq!(again, loaded.generation + 1, "{stage:?}");
        }
    }

    #[test]
    fn a_crash_at_every_stage_of_the_first_write_is_not_a_loss() {
        for stage in ALL_STAGES {
            let (dir, store) = store();
            let first = rich(5, 10);
            assert!(store.commit_with_hook(0, &first, &fail_at(stage)).is_err());
            let reopened = TrustStore::open(&dir.path().join("update")).unwrap();
            let loaded = reopened.load().unwrap();
            match stage {
                // Nothing was ever recorded: the first run.
                WriteStage::FloorTemp => assert_eq!(loaded.generation, 0, "{stage:?}"),
                _ => assert_eq!((loaded.state, loaded.generation), (first, 1), "{stage:?}"),
            }
        }
    }

    #[test]
    fn a_state_newer_than_the_floor_is_used_and_the_floor_is_repaired() {
        let (_dir, store) = store();
        let g1 = store.commit_raw(0, &rich(5, 10)).unwrap();
        let stale_floor = std::fs::read(store.floor_file()).unwrap();
        let g2 = store.commit_raw(g1, &rich(6, 3)).unwrap();
        std::fs::write(store.floor_file(), stale_floor).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!((loaded.generation, loaded.state.statement_id), (g2, 6));
        store
            .current(&ManualClock::new(NOW), Channel::WindowsInstaller)
            .unwrap();
        assert!(files_agree(&store));
        // Thanks to the repair, losing the state afterwards recovers from the
        // *current* floor, not from the stale one.
        std::fs::remove_file(store.file()).unwrap();
        assert_eq!(store.load().err(), Some(lost(6, g2)));
        assert_eq!(
            store.recover(&status(6), NOW),
            Err(StoreError::RecoveryRefused)
        );
    }

    #[test]
    fn a_floor_newer_than_the_state_is_used_and_marks_never_go_down() {
        let (_dir, store) = store();
        let g1 = store.commit_raw(0, &rich(5, 10)).unwrap();
        let old_state = std::fs::read(store.file()).unwrap();
        let g2 = store.commit_raw(g1, &rich(5, 40)).unwrap();
        // The state file is replaced by an older copy (two generations behind
        // is as good as one).
        std::fs::write(store.file(), old_state).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!((loaded.generation, loaded.state.sequence_high), (g2, 40));
        store
            .current(&ManualClock::new(NOW), Channel::WindowsInstaller)
            .unwrap();
        assert!(files_agree(&store));
    }

    #[test]
    fn a_missing_floor_with_a_present_state_does_not_block_and_is_rewritten() {
        let (_dir, store) = store();
        let g = store.commit_raw(0, &rich(5, 10)).unwrap();
        std::fs::remove_file(store.floor_file()).unwrap();
        assert_eq!(store.load().unwrap().generation, g);
        store
            .current(&ManualClock::new(NOW), Channel::WindowsInstaller)
            .unwrap();
        assert!(store.floor_file().exists() && files_agree(&store));
        // A damaged floor is repaired the same way; the state stays in charge.
        std::fs::write(store.floor_file(), b"{").unwrap();
        assert_eq!(store.load().unwrap().generation, g);
        store.update_raw(|s| Ok(s.clone())).unwrap();
        assert!(files_agree(&store));
    }

    #[test]
    fn a_deleted_state_is_lost_not_a_first_run() {
        let (_dir, store) = store();
        let g1 = store.commit_raw(0, &rich(5, 10)).unwrap();
        let g = store.commit_raw(g1, &rich(5, 11)).unwrap();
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
        // The floor still holds everything.
        let floor = store.recovery_floor().unwrap();
        assert_eq!((floor.generation, floor.state), (g, rich(5, 11)));
    }

    #[test]
    fn a_state_lost_after_an_interrupted_write_recovers_from_the_newer_floor() {
        let (_dir, store) = store();
        let g = store.commit_raw(0, &rich(5, 10)).unwrap();
        // The write of generation g+1 stopped after the floor was replaced.
        let new = rich(5, 11);
        assert!(
            store
                .commit_with_hook(g, &new, &fail_at(WriteStage::FloorPublished))
                .is_err()
        );
        std::fs::remove_file(store.file()).unwrap();
        // The newer floor is the floor: the used marks are not lost.
        assert_eq!(store.load().err(), Some(lost(5, g + 1)));
        assert_eq!(store.recovery_floor().unwrap().state, new);
        // A statement that is not newer than it cannot recover.
        assert_eq!(
            store.recover(&status(5), NOW),
            Err(StoreError::RecoveryRefused)
        );
        let g2 = store.recover(&status(6), NOW).unwrap();
        assert_eq!(g2, g + 2);
        let loaded = store.load().unwrap();
        assert_eq!(loaded.state.statement_id, 6);
        assert_eq!(loaded.state.revoked_versions, new.revoked_versions);
        assert_eq!(loaded.state.revoked_key_ids, new.revoked_key_ids);
    }

    #[test]
    fn a_damaged_copy_is_a_loss_only_while_the_other_is_whole() {
        let (_dir, store) = store();
        let g1 = store.commit_raw(0, &rich(5, 10)).unwrap();
        let g = store.commit_raw(g1, &rich(5, 11)).unwrap();
        // Damaged state, whole floor: lost, recoverable.
        std::fs::write(store.file(), b"damaged").unwrap();
        assert_eq!(store.load().err(), Some(lost(5, g)));
        // Both damaged: nothing trustworthy, the error, never a first run.
        std::fs::write(store.floor_file(), b"damaged").unwrap();
        assert_eq!(store.load().err(), Some(StoreError::Corrupt));
        assert!(store.recover(&status(9), NOW).is_err());
        // State missing, floor damaged: the same.
        std::fs::remove_file(store.file()).unwrap();
        assert_eq!(store.load().err(), Some(StoreError::Corrupt));
        // Same generation, different content: inconsistent.
        let other = TrustStore::open(&_dir.path().join("second")).unwrap();
        let a = other.commit_raw(0, &rich(5, 10)).unwrap();
        let first = String::from_utf8(std::fs::read(other.file()).unwrap()).unwrap();
        other.commit_raw(a, &rich(5, 11)).unwrap();
        // A floor that claims generation 2 but holds the other content.
        std::fs::write(
            other.floor_file(),
            first.replace("\"generation\": 1", "\"generation\": 2"),
        )
        .unwrap();
        assert_eq!(other.load().err(), Some(StoreError::Corrupt));
    }

    #[test]
    fn recovery_keeps_revocations_and_the_clock_mark() {
        let (_dir, store) = store();
        let mut state = rich(5, 10);
        state.last_seen_unix = NOW + 1000;
        let g1 = store.commit_raw(0, &accepted(5)).unwrap();
        let g = store.commit_raw(g1, &state).unwrap();
        std::fs::remove_file(store.file()).unwrap();
        let recovered_at = store.recover(&status(6), NOW).unwrap();
        assert_eq!(recovered_at, g + 1);
        let after = store.load().unwrap().state;
        assert_eq!(after.revoked_versions, state.revoked_versions);
        assert_eq!(after.revoked_key_ids, state.revoked_key_ids);
        assert!(after.last_seen_unix >= state.last_seen_unix);
        assert_eq!(after.statement_id, 6);
    }

    #[test]
    fn recovery_refuses_used_older_and_replayed_statements_and_repeats_safely() {
        let (_dir, store) = store();
        let g1 = store.commit_raw(0, &rich(5, 10)).unwrap();
        let g = store.commit_raw(g1, &rich(6, 2)).unwrap();
        std::fs::remove_file(store.file()).unwrap();
        for id in [1, 5, 6] {
            assert_eq!(
                store.recover(&status(id), NOW),
                Err(StoreError::RecoveryRefused),
                "{id}"
            );
        }
        assert_eq!(store.load().err(), Some(lost(6, g)));
        store.recover(&status(7), NOW).unwrap();
        // Healthy again: a second recovery has nothing to recover from, and the
        // used statements are replays.
        assert_eq!(
            store.recover(&status(8), NOW),
            Err(StoreError::RecoveryRefused)
        );
        for id in [5, 6] {
            assert_eq!(
                store.accept_status(&cur(&store), &status(id)).err(),
                Some(StoreError::Rejected(OfferRejected::StatusReplay)),
                "{id}"
            );
        }
        // Lost again later: the floor is the recovered state, 7 is used now.
        std::fs::remove_file(store.file()).unwrap();
        assert_eq!(
            store.recover(&status(7), NOW),
            Err(StoreError::RecoveryRefused)
        );
        store.recover(&status(8), NOW).unwrap();
        assert_eq!(store.load().unwrap().state.statement_id, 8);
    }

    #[test]
    fn concurrent_writers_and_recoverers_end_in_one_consistent_newest_state() {
        let (dir, store) = store();
        let g1 = store.commit_raw(0, &rich(5, 10)).unwrap();
        store.commit_raw(g1, &rich(5, 11)).unwrap();
        std::fs::remove_file(store.file()).unwrap();
        drop(store);
        let path = dir.path().join("update");
        let threads: Vec<_> = (6..=10u64)
            .map(|id| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let status = status(id);
                    for _ in 0..400 {
                        let store = TrustStore::open(&path).unwrap();
                        let clock = ManualClock::new(NOW);
                        let outcome = match store.current(&clock, Channel::WindowsInstaller) {
                            Err(StoreError::Lost { .. }) => store.recover(&status, NOW),
                            Ok(base) => store.accept_status(&base, &status),
                            Err(other) => Err(other),
                        };
                        match outcome {
                            Ok(_) | Err(StoreError::Rejected(OfferRejected::StatusReplay)) => {
                                return;
                            }
                            Err(StoreError::Stale | StoreError::Busy) => continue,
                            Err(StoreError::RecoveryRefused) => {
                                // Refused for good only while it is lost and
                                // this statement is not newer; otherwise
                                // someone recovered first: go on normally.
                                match store.load() {
                                    Err(StoreError::Lost {
                                        floor_statement_id, ..
                                    }) if floor_statement_id >= id => return,
                                    _ => continue,
                                }
                            }
                            Err(other) => panic!("{id}: {other:?}"),
                        }
                    }
                    panic!("{id}: never settled");
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let store = TrustStore::open(&path).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded.state.statement_id, 10);
        assert_eq!(loaded.state.revoked_versions, vec!["0.5.0".to_string()]);
        assert_eq!(
            loaded.state.revoked_key_ids,
            vec![id(P2).as_str().to_string()]
        );
        store
            .current(&ManualClock::new(NOW), Channel::WindowsInstaller)
            .unwrap();
        assert!(files_agree(&store));
        assert!(
            FileLock::acquire(&path.join(LOCK_FILE), Duration::from_millis(500)).is_ok(),
            "released"
        );
    }

    #[test]
    fn deleting_both_files_is_indistinguishable_from_a_first_run() {
        // The documented limit: a local process with full write access to the
        // folder can reset the protection of this installation.
        let (_dir, store) = store();
        store.commit_raw(0, &accepted(5)).unwrap();
        std::fs::remove_file(store.file()).unwrap();
        std::fs::remove_file(store.floor_file()).unwrap();
        assert_eq!(store.load().unwrap().generation, 0);
    }

    #[test]
    fn a_v0_5_0_state_file_is_loaded_and_written_back_byte_for_byte() {
        // `trust-state.json` after v0.5.0 accepted the published key-status statement.
        const STATE_FILE_V0_5_0: &str = r#"{
  "schema": 1,
  "generation": 1,
  "state": {
    "statement_id": 1,
    "statement_issued_at": 1797553305,
    "statement_digest": "d5a3f075cc0aaa6700f54ba9505a05f14eaa557da984f3537eb7d361f9696f37",
    "last_seen_unix": 1797639705,
    "sequence_high": 0,
    "manifest_digest": null,
    "version_high": null,
    "revoked_versions": [],
    "revoked_key_ids": []
  },
  "sha256": "1d8633e42eb6c883b69194715c555d67948d9b2e5f0d34f4eba66df2571553d4"
}"#;

        let (dir, store) = store();
        std::fs::write(
            dir.path().join("update").join(STATE_FILE),
            STATE_FILE_V0_5_0,
        )
        .unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded.generation, 1);
        assert_eq!(loaded.state.statement_id, 1);
        assert_eq!(loaded.state.last_seen_unix, 1_797_639_705);
        assert_eq!(
            encode(&loaded.state, loaded.generation).unwrap(),
            STATE_FILE_V0_5_0.as_bytes()
        );
    }
}
