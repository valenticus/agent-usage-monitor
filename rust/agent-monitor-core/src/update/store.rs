//! Persistent, fail-closed storage of [`TrustState`].
//!
//! Writes `trust-state.floor` first and `trust-state.json` second under a
//! single OS [`FileLock`] using atomic temp-file + `sync_all` + rename, so:
//! - schema-1 bytes remain 100% compatible with released v0.5.0 clients;
//! - rolling back to v0.5.0 always sees `floor.generation >= state.generation`;
//! - concurrent writers serialize directly under the OS lock (no CAS retry loop);
//! - a damaged copy is replaced from the intact one; when the *state* copy is
//!   lost, only a strictly newer signed statement may continue from the floor;
//! - when neither copy is usable, or a newer schema appears, it fails closed.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::authorization::{AuthorizationError, AuthorizedOffer, Current};
use super::channel::Channel;
use super::clock::Clock;
use super::lockfile::{DEFAULT_LOCK_WAIT, FileLock, LockError};
use super::manifest::parse_release_version;
use super::paths::{is_link_or_reparse, read_bounded_nofollow, sha256_hex, write_atomic_nofollow};
use super::rollback::{OfferRejected, TrustState};
use super::trust::VerifiedKeyStatus;

const STATE_FILE: &str = "trust-state.json";
const FLOOR_FILE: &str = "trust-state.floor";
const LOCK_FILE: &str = "trust-state.lock";
const SCHEMA: u32 = 1;
pub const MAX_STATE_FILE_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("trust state storage failed: {self:?}")]
pub enum StoreError {
    Unavailable(std::io::ErrorKind),
    Corrupt,
    TooLarge,
    UnsupportedSchema,
    InvalidState,
    Busy,
    Regression,
    /// Only the floor survived: a strictly newer signed statement is required.
    RecoveryRefused,
    Rejected(OfferRejected),
    Authorization(AuthorizationError),
}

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
    Ok(sha256_hex(&bytes))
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub state: TrustState,
    pub generation: u64,
}

/// One of the two on-disk copies.
enum Slot {
    Missing,
    Damaged(StoreError),
    Valid(TrustState, u64),
}

/// What the two copies amount to. `lost` means the state copy is gone or damaged
/// and `loaded` is the floor: readable, but not writable without a newer statement.
struct Resolved {
    loaded: Loaded,
    lost: bool,
}

pub struct TrustStore {
    dir: PathBuf,
    lock_wait: Duration,
}

impl TrustStore {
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

    fn lock(&self) -> Result<FileLock, StoreError> {
        Ok(FileLock::acquire(
            &self.dir.join(LOCK_FILE),
            self.lock_wait,
        )?)
    }

    fn read_slot(&self, path: &Path) -> Result<Slot, StoreError> {
        let meta = match std::fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Slot::Missing),
            Err(e) => return Err(e.into()),
        };
        if is_link_or_reparse(&meta) || !meta.is_file() {
            return Ok(Slot::Damaged(StoreError::Corrupt));
        }
        if meta.len() > MAX_STATE_FILE_BYTES {
            return Ok(Slot::Damaged(StoreError::TooLarge));
        }
        let bytes = match read_bounded_nofollow(path, MAX_STATE_FILE_BYTES as usize) {
            Ok(bytes) => bytes,
            Err(e) => {
                return match e.kind() {
                    std::io::ErrorKind::InvalidData => Ok(Slot::Damaged(StoreError::TooLarge)),
                    std::io::ErrorKind::InvalidInput => Ok(Slot::Damaged(StoreError::Corrupt)),
                    other => Err(StoreError::Unavailable(other)),
                };
            }
        };
        match parse_envelope(&bytes) {
            Ok((state, generation)) => Ok(Slot::Valid(state, generation)),
            // A newer client wrote it: falling back to the other copy would
            // silently downgrade the history.
            Err(StoreError::UnsupportedSchema) => Err(StoreError::UnsupportedSchema),
            Err(error) => Ok(Slot::Damaged(error)),
        }
    }

    fn load_unlocked(&self) -> Result<Resolved, StoreError> {
        use Slot::{Damaged, Missing, Valid};
        let floor = self.read_slot(&self.floor_file())?;
        let state = self.read_slot(&self.file())?;
        let ok = |state, generation, lost| {
            Ok(Resolved {
                loaded: Loaded { state, generation },
                lost,
            })
        };
        match (state, floor) {
            (Missing, Missing) => ok(TrustState::default(), 0, false),
            (Valid(s, sg), Missing | Damaged(_)) => ok(s, sg, false),
            // The very first write was interrupted before the state rename.
            (Missing, Valid(f, 1)) => ok(f, 1, false),
            (Missing | Damaged(_), Valid(f, fg)) => ok(f, fg, true),
            (Valid(s, sg), Valid(f, fg)) => match sg.cmp(&fg) {
                std::cmp::Ordering::Equal if s == f => ok(s, sg, false),
                std::cmp::Ordering::Equal => Err(StoreError::Corrupt),
                std::cmp::Ordering::Greater => ok(s, sg, false),
                std::cmp::Ordering::Less => ok(f, fg, false),
            },
            (Damaged(error), _) | (Missing, Damaged(error)) => Err(error),
        }
    }

    pub fn load(&self) -> Result<Loaded, StoreError> {
        let _lock = self.lock()?;
        Ok(self.load_unlocked()?.loaded)
    }

    pub fn current(&self, clock: &dyn Clock, channel: Channel) -> Result<Current, StoreError> {
        let loaded = self.load()?;
        Ok(Current::from_store(
            loaded.state,
            loaded.generation,
            clock.now_unix(),
            channel,
        ))
    }

    fn write_locked(&self, loaded: &Loaded, next: &TrustState) -> Result<u64, StoreError> {
        next.validate().map_err(|_| StoreError::InvalidState)?;
        ensure_not_older(&loaded.state, next)?;
        let generation = loaded
            .generation
            .checked_add(1)
            .ok_or(StoreError::Corrupt)?;
        let bytes = encode(next, generation)?;
        // Write floor first so a rollback to v0.5.0 always sees floor.gen >= state.gen.
        write_atomic_nofollow(&self.floor_file(), &bytes)?;
        write_atomic_nofollow(&self.file(), &bytes)?;
        Ok(generation)
    }

    /// Serialized read-modify-write for a signature-verified key-status statement.
    pub fn accept_status(
        &self,
        now_unix: i64,
        status: &VerifiedKeyStatus,
    ) -> Result<u64, StoreError> {
        let _lock = self.lock()?;
        let Resolved { loaded, lost } = self.load_unlocked()?;
        if lost && status.status().statement_id <= loaded.state.statement_id {
            return Err(StoreError::RecoveryRefused);
        }
        let next = loaded.state.accept_status(status, now_unix)?;
        self.write_locked(&loaded, &next)
    }

    /// Serialized read-modify-write for an offer issued by `evaluate_offer`.
    pub fn record_offer(
        &self,
        clock: &dyn Clock,
        channel: Channel,
        offer: &AuthorizedOffer,
    ) -> Result<u64, StoreError> {
        let _lock = self.lock()?;
        let Resolved { loaded, lost } = self.load_unlocked()?;
        if lost {
            return Err(StoreError::RecoveryRefused);
        }
        let cur = Current::from_store(
            loaded.state.clone(),
            loaded.generation,
            clock.now_unix(),
            channel,
        );
        offer
            .ensure_current(&cur)
            .map_err(StoreError::Authorization)?;
        self.write_locked(&loaded, offer.next_state())
    }

    #[cfg(test)]
    pub(super) fn commit_raw(
        &self,
        _base_generation: u64,
        next: &TrustState,
    ) -> Result<u64, StoreError> {
        let _lock = self.lock()?;
        let loaded = self.load_unlocked()?.loaded;
        self.write_locked(&loaded, next)
    }

    #[cfg(test)]
    pub(super) fn update_raw(
        &self,
        change: impl FnOnce(&TrustState) -> Result<TrustState, OfferRejected>,
    ) -> Result<u64, StoreError> {
        let _lock = self.lock()?;
        let loaded = self.load_unlocked()?.loaded;
        let next = change(&loaded.state)?;
        self.write_locked(&loaded, &next)
    }
}

pub(super) fn ensure_not_older(old: &TrustState, new: &TrustState) -> Result<(), StoreError> {
    use std::cmp::Ordering;
    match new.statement_id.cmp(&old.statement_id) {
        Ordering::Less => return Err(StoreError::Regression),
        Ordering::Equal => {
            if new.statement_digest != old.statement_digest
                || new.statement_issued_at != old.statement_issued_at
                || new.sequence_high < old.sequence_high
                || (new.sequence_high == old.sequence_high
                    && old.manifest_digest.is_some()
                    && new.manifest_digest != old.manifest_digest)
            {
                return Err(StoreError::Regression);
            }
            let high = |s: &TrustState| {
                s.version_high
                    .as_deref()
                    .and_then(|v| parse_release_version(v).ok())
            };
            if high(new) < high(old) {
                return Err(StoreError::Regression);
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
            .all(|v| new.revoked_versions.contains(v))
    {
        return Err(StoreError::Regression);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::clock::ManualClock;
    use crate::update::rollback::{OfferInputs, evaluate_offer};
    use crate::update::testkit::*;

    fn store() -> (tempfile::TempDir, TrustStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = TrustStore::open(&dir.path().join("update")).unwrap();
        (dir, store)
    }

    fn accepted(id: u64) -> TrustState {
        TrustState::default()
            .accept_status(&statement(id), NOW)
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
        let (dir, store) = store();
        let clock = ManualClock::new(NOW);
        let n = statement(5);
        let m = {
            let (doc, sig) = signed_manifest(&manifest_value());
            crate::update::trust::verify_manifest(&doc, &sig, &n, &anchors(), NOW).unwrap()
        };
        store.accept_status(NOW, &n).unwrap();
        let base = store.current(&clock, Channel::WindowsInstaller).unwrap();
        let offer = offer_for(&n, &m, base.state()).unwrap();
        store
            .record_offer(&clock, Channel::WindowsInstaller, &offer)
            .unwrap();
        assert_eq!(store.load().unwrap().state, *offer.next_state());
        store.accept_status(NOW, &statement(6)).unwrap();
        drop(store);
        let loaded = TrustStore::open(&dir.path().join("update"))
            .unwrap()
            .load()
            .unwrap();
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
    fn superseded_offer_and_replayed_statement_are_refused() {
        let (_dir, store) = store();
        let clock = ManualClock::new(NOW);
        let n = statement(5);
        store.accept_status(NOW, &n).unwrap();
        let m = {
            let (doc, sig) = signed_manifest(&manifest_value());
            crate::update::trust::verify_manifest(&doc, &sig, &n, &anchors(), NOW).unwrap()
        };
        let base = store.current(&clock, Channel::WindowsInstaller).unwrap();
        let offer = offer_for(&n, &m, base.state()).unwrap();
        store.accept_status(NOW, &statement(6)).unwrap();
        assert_eq!(
            store.record_offer(&clock, Channel::WindowsInstaller, &offer),
            Err(StoreError::Authorization(
                AuthorizationError::StatementSuperseded
            ))
        );
        assert_eq!(
            store.accept_status(NOW, &n),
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
    }

    #[test]
    fn corrupt_oversized_or_conflicting_files_fail_closed() {
        let (_dir, store) = store();
        std::fs::write(store.file(), b"garbage").unwrap();
        assert_eq!(store.load().err(), Some(StoreError::Corrupt));
        std::fs::write(store.floor_file(), b"garbage").unwrap();
        assert_eq!(store.load().err(), Some(StoreError::Corrupt));
        std::fs::remove_file(store.floor_file()).unwrap();
        std::fs::write(store.file(), vec![b' '; MAX_STATE_FILE_BYTES as usize + 1]).unwrap();
        assert_eq!(store.load().err(), Some(StoreError::TooLarge));
        let other = TrustStore::open(&_dir.path().join("second")).unwrap();
        let a = other.commit_raw(0, &accepted(5)).unwrap();
        let first = String::from_utf8(std::fs::read(other.file()).unwrap()).unwrap();
        other.commit_raw(a, &accepted(6)).unwrap();
        std::fs::write(
            other.floor_file(),
            first.replace("\"generation\": 1", "\"generation\": 2"),
        )
        .unwrap();
        assert_eq!(other.load().err(), Some(StoreError::Corrupt));
    }

    #[test]
    fn a_busy_lock_fails_closed() {
        let (_dir, store) = store();
        let store = store.with_lock_wait(Duration::from_millis(50));
        let _held = FileLock::acquire(
            &_dir.path().join("update").join(LOCK_FILE),
            Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(store.load().err(), Some(StoreError::Busy));
    }

    #[test]
    fn proof_one_damaged_copy_is_recovered_without_allowing_replay() {
        for damaged in [FLOOR_FILE, STATE_FILE] {
            let (dir, store) = store();
            store.accept_status(NOW, &statement(5)).unwrap();
            store.accept_status(NOW, &statement(6)).unwrap();
            let before = store.load().unwrap();
            std::fs::write(dir.path().join("update").join(damaged), b"garbage").unwrap();
            assert_eq!(store.load().unwrap(), before, "{damaged}");
            // An older statement is refused whichever copy was lost.
            assert!(
                store.accept_status(NOW, &statement(5)).is_err(),
                "{damaged}"
            );
            if damaged == STATE_FILE {
                assert_eq!(
                    store.accept_status(NOW, &statement(6)),
                    Err(StoreError::RecoveryRefused)
                );
                assert_eq!(store.load().unwrap(), before);
            }
            store.accept_status(NOW, &statement(7)).unwrap();
            assert_eq!(store.load().unwrap().state.statement_id, 7);
        }
    }

    #[test]
    fn a_newer_schema_in_either_copy_fails_closed() {
        for newer in [FLOOR_FILE, STATE_FILE] {
            let (dir, store) = store();
            store.accept_status(NOW, &statement(5)).unwrap();
            let path = dir.path().join("update").join(newer);
            let text = std::fs::read_to_string(&path).unwrap();
            std::fs::write(&path, text.replace("\"schema\": 1", "\"schema\": 2")).unwrap();
            assert_eq!(store.load().err(), Some(StoreError::UnsupportedSchema));
        }
    }

    #[test]
    fn a_floor_survives_a_missing_state_file() {
        let (_dir, store) = store();
        let st = accepted(5);
        store.commit_raw(0, &st).unwrap();
        std::fs::remove_file(store.file()).unwrap();
        assert_eq!(store.load().unwrap().state, st);
    }

    #[test]
    fn deleting_both_files_is_indistinguishable_from_a_first_run() {
        let (_dir, store) = store();
        store.commit_raw(0, &accepted(5)).unwrap();
        std::fs::remove_file(store.file()).unwrap();
        std::fs::remove_file(store.floor_file()).unwrap();
        assert_eq!(store.load().unwrap().generation, 0);
    }

    #[test]
    fn a_v0_5_0_state_file_is_loaded_and_written_back_byte_for_byte() {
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
