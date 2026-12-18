//! Staging of a verified package for the Windows installer channel (F9.4c).
//!
//! [`WindowsStaging`] is the application side of the hand-over's first half:
//!
//! * `begin` opens the transaction (`Downloading`) under `update.lock` and gives
//!   the download the **only** file name the journal allows
//!   (`expected_staged_name`), so a stray or foreign file is never adopted;
//! * `verified` stores the four signed documents next to the package (the
//!   helper verifies that very chain again in its own process) and records the
//!   transaction as `Verified`;
//! * `failed` ends the transaction and removes what it staged.
//!
//! [`cleanup_transaction`] removes everything one *finished* transaction left
//! behind (staged package and documents, helper copy, Setup log, health and
//! recovery markers, backup folder); the journal itself is kept as the record
//! of how the last update ended.

use std::path::Path;
use std::sync::Mutex;

use agent_usage_monitor_core::update::{
    Channel, FailureKind, Journal, JournalError, JournalPhase, TxId, TxName, expected_backup_name,
    expected_staged_name,
};

use super::authorizer::bundle_names;
use super::fsx::PinnedDir;
use super::lock::{GATE_WAIT, JOURNAL_FILE, UpdateArea};
use crate::update_service::{Failure, OfferInfo, SignedBundle, StagingPolicy};

/// Folder of the staged packages below the update folder (see `CoreEngine`).
pub const STAGING_DIR: &str = "staging";

fn portable_download_space_available(available: Option<u64>) -> bool {
    available.is_some_and(|available| {
        available
            >= crate::portable_channel::required_free_bytes(
                crate::portable_zip::MAX_ARCHIVE_BYTES as u64,
            )
    })
}

pub fn helper_copy_name(tx: &TxId) -> String {
    format!("helper-{}.exe", tx.as_str())
}

pub fn setup_log_name(tx: &TxId) -> String {
    format!("setup-{}.log", tx.as_str())
}

/// A fresh transaction id (128 bits from the randomly keyed hasher of the
/// standard library, mixed with the clock and the process id; an all-zero id is
/// never produced). The id names folders, it is not a secret.
pub fn random_tx_id() -> TxId {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let mut bytes = [0u8; 16];
    for (index, half) in bytes.chunks_mut(8).enumerate() {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u128(nanos);
        hasher.write_u32(std::process::id());
        hasher.write_usize(index);
        half.copy_from_slice(&hasher.finish().to_le_bytes());
    }
    // The only invalid value is all zeros; a non-zero byte is guaranteed.
    bytes[0] |= 1;
    TxId::from_bytes(bytes).expect("a non-zero id is valid")
}

/// Removes what a finished transaction left behind. Best effort and idempotent:
/// a file that is still in use (the helper copy while the helper runs) stays
/// and is removed by the next call. A transaction that is not finished (or is
/// declared broken) is never touched.
pub fn cleanup_transaction(update_dir: &Path, journal: &Journal) {
    if !journal.phase.is_terminal() {
        return;
    }
    let Ok(root) = PinnedDir::open(update_dir) else {
        return;
    };
    if let Ok(staged) = expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id)
        && let Ok(staging) = root.open_subdir(STAGING_DIR)
    {
        for name in bundle_names(staged.as_str()) {
            let _ = staging.remove(&name);
        }
        let _ = staging.remove(staged.as_str());
    }
    let id = &journal.tx_id;
    for name in [
        helper_copy_name(id),
        setup_log_name(id),
        format!("health-{}.json", id.as_str()),
        format!("recovery-{}.json", id.as_str()),
    ] {
        let _ = root.remove(&name);
    }
    if let Ok(backup) = expected_backup_name(journal.channel, &journal.from_version, id) {
        let _ = root.remove_subdir(backup.as_str());
    }
}

fn map_journal(error: JournalError) -> Failure {
    match error {
        JournalError::UnfinishedTransaction => Failure::Busy,
        JournalError::RetryBlocked => Failure::Blocked,
        _ => Failure::Storage,
    }
}

pub struct WindowsStaging {
    area: UpdateArea,
    channel: Channel,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
    new_tx: Box<dyn Fn() -> TxId + Send + Sync>,
    current: Mutex<Option<Journal>>,
}

impl WindowsStaging {
    #[cfg(test)]
    pub fn new(area: UpdateArea) -> Self {
        Self::for_channel(area, Channel::WindowsInstaller)
    }

    /// Staging of the self-updating Windows channel `channel` (Installer or Portable).
    pub fn for_channel(area: UpdateArea, channel: Channel) -> Self {
        Self::with(
            area,
            Box::new(super::host::unix_now),
            Box::new(random_tx_id),
        )
        .with_channel(channel)
    }

    /// The same staging for another self-updating Windows channel.
    pub fn with_channel(mut self, channel: Channel) -> Self {
        self.channel = channel;
        self
    }

    pub fn with(
        area: UpdateArea,
        now: Box<dyn Fn() -> i64 + Send + Sync>,
        new_tx: Box<dyn Fn() -> TxId + Send + Sync>,
    ) -> Self {
        WindowsStaging {
            area,
            channel: Channel::WindowsInstaller,
            now,
            new_tx,
            current: Mutex::new(None),
        }
    }

    fn staging(&self) -> Result<PinnedDir, Failure> {
        PinnedDir::open(self.area.root())
            .and_then(|root| root.open_subdir(STAGING_DIR))
            .map_err(|_| Failure::Storage)
    }

    fn mine(&self) -> Option<Journal> {
        self.current.lock().ok().and_then(|slot| slot.clone())
    }
}

impl StagingPolicy for WindowsStaging {
    fn begin(&self, offer: &OfferInfo, installed: &str) -> Result<TxName, Failure> {
        let _lock = self.area.lock_gate(GATE_WAIT).map_err(|_| Failure::Busy)?;
        // The Portable ZIP is capped by the strict reader. Reserve that maximum and headroom on
        // the update-area volume before download creates the staged archive there.
        if self.channel == Channel::WindowsPortable {
            let available = crate::portable_channel::free_bytes_available(self.area.root());
            if !portable_download_space_available(available) {
                return Err(Failure::Storage);
            }
        }
        let previous = Journal::read(&self.area.journal_path()).map_err(|_| Failure::Storage)?;
        let journal = Journal::begin(
            previous.as_ref(),
            self.channel,
            installed,
            &offer.version,
            (self.new_tx)(),
            (self.now)(),
        )
        .map_err(map_journal)?;
        let staged = expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id)
            .map_err(|_| Failure::Storage)?;
        if let Some(previous) = &previous {
            cleanup_transaction(self.area.root(), previous);
        }
        journal
            .write_atomic(&self.area.journal_path())
            .map_err(|_| Failure::Storage)?;
        if let Ok(mut slot) = self.current.lock() {
            *slot = Some(journal);
        }
        Ok(staged)
    }

    fn verified(&self, bundle: &SignedBundle) -> Result<(), Failure> {
        let mut journal = self.mine().ok_or(Failure::Storage)?;
        let staged = expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id)
            .map_err(|_| Failure::Storage)?;
        let staging = self.staging()?;
        if !staging.exists(staged.as_str()).unwrap_or(false) {
            return Err(Failure::Storage);
        }
        let [manifest, manifest_sig, status, status_sig] = bundle_names(staged.as_str());
        for (name, bytes) in [
            (manifest, &bundle.manifest),
            (manifest_sig, &bundle.manifest_sig),
            (status, &bundle.status),
            (status_sig, &bundle.status_sig),
        ] {
            staging
                .write_atomic(&name, bytes)
                .map_err(|_| Failure::Storage)?;
        }
        let _lock = self.area.lock_gate(GATE_WAIT).map_err(|_| Failure::Busy)?;
        match Journal::read(&self.area.journal_path()) {
            Ok(Some(disk))
                if disk.tx_id == journal.tx_id && disk.phase == JournalPhase::Downloading => {}
            _ => return Err(Failure::Storage),
        }
        journal.record_staged().map_err(|_| Failure::Storage)?;
        journal
            .advance(JournalPhase::Verified, (self.now)())
            .map_err(|_| Failure::Storage)?;
        journal
            .write_atomic(&self.area.journal_path())
            .map_err(|_| Failure::Storage)?;
        if let Ok(mut slot) = self.current.lock() {
            *slot = Some(journal);
        }
        Ok(())
    }

    fn failed(&self, failure: Failure) {
        let Some(mine) = self.current.lock().ok().and_then(|mut slot| slot.take()) else {
            return;
        };
        let Ok(_lock) = self.area.lock_gate(GATE_WAIT) else {
            return;
        };
        let Ok(Some(mut disk)) = Journal::read(&self.area.journal_path()) else {
            return;
        };
        // Only the transaction this staging opened, and only before `Verified`.
        if disk.tx_id != mine.tx_id || disk.phase != JournalPhase::Downloading {
            return;
        }
        if let Ok(staged) = expected_staged_name(mine.channel, &mine.to_version, &mine.tx_id)
            && let Ok(staging) = self.staging()
        {
            for name in bundle_names(staged.as_str()) {
                let _ = staging.remove(&name);
            }
            let _ = staging.remove(staged.as_str());
        }
        if failure == Failure::Cancelled {
            // Nothing happened: no trace, no retry delay.
            if let Ok(root) = PinnedDir::open(self.area.root()) {
                let _ = root.remove(JOURNAL_FILE);
            }
            return;
        }
        let kind = match failure {
            Failure::Integrity | Failure::Unverified => FailureKind::Verify,
            _ => FailureKind::Download,
        };
        if disk.fail(kind, (self.now)()).is_ok() {
            let _ = disk.write_atomic(&self.area.journal_path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "0.4.1";

    #[test]
    fn portable_download_requires_archive_limit_and_headroom_before_begin() {
        let required = crate::portable_channel::required_free_bytes(
            crate::portable_zip::MAX_ARCHIVE_BYTES as u64,
        );
        assert!(!portable_download_space_available(None));
        assert!(!portable_download_space_available(Some(required - 1)));
        assert!(portable_download_space_available(Some(required)));
    }

    struct Lab {
        dir: tempfile::TempDir,
        staging: WindowsStaging,
        next: std::sync::Arc<std::sync::atomic::AtomicU32>,
    }

    fn tx(counter: u32) -> TxId {
        TxId::new(&format!("{counter:032x}")).unwrap()
    }

    fn lab() -> Lab {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(STAGING_DIR)).unwrap();
        let next = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(1));
        let counter = next.clone();
        let staging = WindowsStaging::with(
            UpdateArea::new(dir.path().to_path_buf()),
            Box::new(|| 1_000_000),
            Box::new(move || tx(counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst))),
        );
        Lab { dir, staging, next }
    }

    fn offer(version: &str) -> OfferInfo {
        OfferInfo {
            version: version.to_string(),
            current_revoked: false,
        }
    }

    fn bundle() -> SignedBundle {
        SignedBundle {
            manifest: b"manifest".to_vec(),
            manifest_sig: b"manifest-sig".to_vec(),
            status: b"status".to_vec(),
            status_sig: b"status-sig".to_vec(),
        }
    }

    fn journal(lab: &Lab) -> Journal {
        Journal::read(&lab.staging.area.journal_path())
            .unwrap()
            .unwrap()
    }

    /// What the core does between `begin` and `verified`: publish the package.
    fn publish(lab: &Lab, name: &TxName) {
        std::fs::write(
            lab.dir.path().join(STAGING_DIR).join(name.as_str()),
            b"setup",
        )
        .unwrap();
    }

    #[test]
    fn a_download_is_staged_under_the_journals_name_with_its_signed_documents() {
        let lab = lab();
        let name = lab.staging.begin(&offer("0.5.0"), OLD).unwrap();
        assert_eq!(journal(&lab).phase, JournalPhase::Downloading);
        assert_eq!(
            name,
            expected_staged_name(Channel::WindowsInstaller, "0.5.0", &tx(1)).unwrap()
        );
        publish(&lab, &name);
        lab.staging.verified(&bundle()).unwrap();
        let journal = journal(&lab);
        assert_eq!(journal.phase, JournalPhase::Verified);
        assert_eq!(journal.staged.as_ref(), Some(&name));
        let folder = lab.dir.path().join(STAGING_DIR);
        for (suffix, bytes) in [
            (".manifest", &b"manifest"[..]),
            (".manifest.sig", b"manifest-sig"),
            (".status", b"status"),
            (".status.sig", b"status-sig"),
        ] {
            assert_eq!(
                std::fs::read(folder.join(format!("{}{suffix}", name.as_str()))).unwrap(),
                bytes
            );
        }
    }

    #[test]
    fn a_second_transaction_cannot_start_while_one_is_unfinished() {
        let lab = lab();
        lab.staging.begin(&offer("0.5.0"), OLD).unwrap();
        assert_eq!(
            lab.staging.begin(&offer("0.5.0"), OLD).unwrap_err(),
            Failure::Busy
        );
        assert_eq!(journal(&lab).tx_id, tx(1));
    }

    #[test]
    fn verification_without_the_published_package_is_refused() {
        let lab = lab();
        lab.staging.begin(&offer("0.5.0"), OLD).unwrap();
        assert_eq!(lab.staging.verified(&bundle()), Err(Failure::Storage));
        assert_eq!(journal(&lab).phase, JournalPhase::Downloading);
    }

    #[test]
    fn a_failed_download_ends_the_transaction_and_removes_its_files() {
        for (failure, kind) in [
            (Failure::Offline, FailureKind::Download),
            (Failure::Integrity, FailureKind::Verify),
            (Failure::Unverified, FailureKind::Verify),
        ] {
            let lab = lab();
            let name = lab.staging.begin(&offer("0.5.0"), OLD).unwrap();
            publish(&lab, &name);
            lab.staging.failed(failure);
            let journal = journal(&lab);
            assert_eq!(journal.phase, JournalPhase::Failed);
            assert_eq!(journal.failure, Some(kind));
            assert_eq!(
                std::fs::read_dir(lab.dir.path().join(STAGING_DIR))
                    .unwrap()
                    .count(),
                0,
                "nothing staged is left"
            );
        }
    }

    #[test]
    fn a_cancelled_download_leaves_no_trace_and_no_retry_delay() {
        let lab = lab();
        let name = lab.staging.begin(&offer("0.5.0"), OLD).unwrap();
        publish(&lab, &name);
        lab.staging.failed(Failure::Cancelled);
        assert!(!lab.staging.area.journal_path().exists());
        // The user may try again at once.
        lab.staging.begin(&offer("0.5.0"), OLD).unwrap();
        assert_eq!(journal(&lab).tx_id, tx(2));
    }

    #[test]
    fn a_failure_after_verification_never_rewrites_the_journal() {
        let lab = lab();
        let name = lab.staging.begin(&offer("0.5.0"), OLD).unwrap();
        publish(&lab, &name);
        lab.staging.verified(&bundle()).unwrap();
        lab.staging.failed(Failure::Storage);
        assert_eq!(journal(&lab).phase, JournalPhase::Verified);
    }

    #[test]
    fn a_new_transaction_cleans_up_the_finished_one() {
        let lab = lab();
        let name = lab.staging.begin(&offer("0.5.0"), OLD).unwrap();
        publish(&lab, &name);
        lab.staging.verified(&bundle()).unwrap();
        // The first transaction ends rolled back, leaving its files behind.
        let mut finished = journal(&lab);
        finished.fail(FailureKind::Prepare, 1_000_001).unwrap();
        finished
            .write_atomic(&lab.staging.area.journal_path())
            .unwrap();
        let root = lab.dir.path();
        std::fs::write(root.join(helper_copy_name(&tx(1))), b"helper").unwrap();
        std::fs::write(root.join(setup_log_name(&tx(1))), b"log").unwrap();
        // A different version is not delayed by the failure of 0.5.0.
        let next = lab.staging.begin(&offer("0.5.1"), OLD).unwrap();
        assert_ne!(next, name);
        assert!(!root.join(helper_copy_name(&tx(1))).exists());
        assert!(!root.join(setup_log_name(&tx(1))).exists());
        assert!(!root.join(STAGING_DIR).join(name.as_str()).exists());
        assert_eq!(journal(&lab).tx_id, tx(2));
        let _ = &lab.next;
    }

    #[test]
    fn cleanup_never_touches_an_unfinished_transaction() {
        let lab = lab();
        let name = lab.staging.begin(&offer("0.5.0"), OLD).unwrap();
        publish(&lab, &name);
        lab.staging.verified(&bundle()).unwrap();
        cleanup_transaction(lab.dir.path(), &journal(&lab));
        assert!(
            lab.dir
                .path()
                .join(STAGING_DIR)
                .join(name.as_str())
                .exists()
        );
    }

    #[test]
    fn transaction_ids_are_valid_and_distinct() {
        let a = random_tx_id();
        let b = random_tx_id();
        assert_ne!(a, b);
        assert!(TxId::new(a.as_str()).is_ok());
    }
}
