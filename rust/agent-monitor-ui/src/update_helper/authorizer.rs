//! The production [`Authorizer`] (F9.4b): everything the helper must confirm
//! **again, in its own process, right before it touches any file**:
//!
//! 1. the distribution channel, classified now from the *installed*
//!    executable (not from the helper's own copy), must be the one the
//!    transaction was started for;
//! 2. the trust decision: trust state read from the store (`TrustStore`),
//!    the key-status statement and the manifest verified against the
//!    compiled-in anchors, `evaluate_offer`, the single artifact of the
//!    channel, and the **SHA-256 and size of the installer computed through
//!    the handle that stays open** until Setup has finished
//!    (`verify_reader`), then `ensure_current` once more;
//! 3. the held installer still hashes to what was verified.
//!
//! Step 2 verifies against the compiled-in production root `B`: documents
//! that are missing, unsigned, invalid or signed by any other key never
//! succeed, so nothing is installed. The signed documents come from the staging folder
//! (written next to the package when the download finished, F9.4c).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use agent_usage_monitor_core::update::{
    Channel, Clock, OfferInputs, TrustAnchors, TrustStore, evaluate_offer, parse_release_version,
    verify_key_status, verify_manifest, verify_reader,
};

use super::engine::Authorizer;
use super::fsx::PinnedDir;
use super::setup_runner::HeldInstaller;

const MAX_DOCUMENT_BYTES: u64 = 256 * 1024;

/// Names of the signed documents that travel with a staged package.
pub fn bundle_names(staged: &str) -> [String; 4] {
    [
        format!("{staged}.manifest"),
        format!("{staged}.manifest.sig"),
        format!("{staged}.status"),
        format!("{staged}.status.sig"),
    ]
}

/// The trust half of the re-check, so the order of the checks can be tested
/// without signing keys (core's own tests cover the signatures).
pub trait TrustCheck {
    fn check(&self, installer: &mut HeldInstaller, channel: Channel) -> Result<(), String>;
}

pub struct CoreTrust {
    pub anchors: TrustAnchors,
    pub trust_dir: PathBuf,
    pub staging: PinnedDir,
    pub staged_name: String,
    pub installed_version: String,
    pub target_version: String,
    pub clock: Box<dyn Clock>,
}

impl CoreTrust {
    fn read(&self, name: &str) -> Result<Vec<u8>, String> {
        let file = self
            .staging
            .open_read(name)
            .map_err(|_| format!("the signed document {name} is missing"))?;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(
            &mut std::io::Read::take(file, MAX_DOCUMENT_BYTES + 1),
            &mut bytes,
        )
        .map_err(|_| format!("the signed document {name} cannot be read"))?;
        if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
            return Err(format!("the signed document {name} is too large"));
        }
        Ok(bytes)
    }
}

impl TrustCheck for CoreTrust {
    fn check(&self, installer: &mut HeldInstaller, channel: Channel) -> Result<(), String> {
        if self.anchors.is_empty() {
            return Err("no trust anchors are compiled into this build".to_string());
        }
        let [manifest, manifest_sig, status, status_sig] = bundle_names(&self.staged_name);
        let (manifest, manifest_sig) = (self.read(&manifest)?, self.read(&manifest_sig)?);
        let (status, status_sig) = (self.read(&status)?, self.read(&status_sig)?);
        let store = TrustStore::open(&self.trust_dir).map_err(|error| error.to_string())?;
        let current = store
            .current(self.clock.as_ref(), channel)
            .map_err(|error| error.to_string())?;
        let now = current.now_unix();
        let verified_status =
            verify_key_status(&status, &status_sig, &self.anchors, now, current.state())
                .map_err(|error| error.to_string())?;
        let verified_manifest = verify_manifest(
            &manifest,
            &manifest_sig,
            &verified_status,
            &self.anchors,
            now,
        )
        .map_err(|error| error.to_string())?;
        let offer = evaluate_offer(OfferInputs {
            current: &self.installed_version,
            channel,
            manifest: Some(&verified_manifest),
            status: Some(&verified_status),
            state: current.state(),
            now_unix: now,
        })
        .map_err(|error| error.to_string())?;
        let target =
            parse_release_version(&self.target_version).map_err(|error| error.to_string())?;
        if offer.target() != &target {
            return Err(
                "the signed manifest offers another version than the transaction".to_string(),
            );
        }
        let artifact = offer
            .authorize_artifact(&current)
            .map_err(|error| error.to_string())?;
        // Size and SHA-256 are computed through the handle that stays open.
        let reader = installer.reader().map_err(|error| error.to_string())?;
        let package =
            verify_reader(&artifact, &current, reader).map_err(|error| error.to_string())?;
        // Nothing changed meanwhile: a fresh read of the store must still accept it.
        let after = store
            .current(self.clock.as_ref(), channel)
            .map_err(|error| error.to_string())?;
        package
            .ensure_current(&after)
            .map_err(|error| error.to_string())?;
        if !store
            .is_current(&current)
            .map_err(|error| error.to_string())?
        {
            // A newer generation was accepted meanwhile; `ensure_current` above
            // decides whether that still permits this package.
        }
        installer.set_verified_package(&package);
        Ok(())
    }
}

pub struct ProductionAuthorizer {
    pub expected_channel: Channel,
    pub installed_exe: PathBuf,
    pub detect: Box<dyn Fn(&std::path::Path) -> Channel>,
    pub installer: Arc<Mutex<HeldInstaller>>,
    pub trust: Box<dyn TrustCheck>,
}

impl Authorizer for ProductionAuthorizer {
    fn recheck(&mut self) -> Result<(), String> {
        let channel = (self.detect)(&self.installed_exe);
        if channel != self.expected_channel
            || !matches!(
                channel,
                Channel::WindowsInstaller | Channel::WindowsPortable
            )
        {
            return Err(format!(
                "the distribution channel is {channel:?} now, not {:?}",
                self.expected_channel
            ));
        }
        let mut installer = self
            .installer
            .lock()
            .map_err(|_| "the installer handle is unavailable".to_string())?;
        installer.clear_verified_package();
        let (len, sha256) = (installer.len, installer.sha256.clone());
        self.trust.check(&mut installer, channel)?;
        // The held installer must still be exactly what was verified at hand-over.
        let (now_len, now_sha) = installer.rehash().map_err(|error| error.to_string())?;
        if (now_len, now_sha) != (len, sha256) {
            installer.clear_verified_package();
            return Err("the installer changed while it was held".to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Verdict(Result<(), String>, std::cell::Cell<u32>);
    impl TrustCheck for Verdict {
        fn check(&self, _: &mut HeldInstaller, _: Channel) -> Result<(), String> {
            self.1.set(self.1.get() + 1);
            self.0.clone()
        }
    }

    fn held() -> (tempfile::TempDir, Arc<Mutex<HeldInstaller>>) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("setup.exe"), b"installer bytes").unwrap();
        let pinned = PinnedDir::open(dir.path()).unwrap();
        let held = HeldInstaller::open(&pinned, "setup.exe").unwrap();
        (dir, Arc::new(Mutex::new(held)))
    }

    fn authorizer(
        installer: Arc<Mutex<HeldInstaller>>,
        channel: Channel,
        verdict: Result<(), String>,
    ) -> ProductionAuthorizer {
        ProductionAuthorizer {
            expected_channel: Channel::WindowsInstaller,
            installed_exe: PathBuf::from("C:\\x\\agent-usage-monitor.exe"),
            detect: Box::new(move |_| channel),
            installer,
            trust: Box::new(Verdict(verdict, std::cell::Cell::new(0))),
        }
    }

    #[test]
    fn a_current_channel_and_trust_authorize() {
        let (_dir, installer) = held();
        assert!(
            authorizer(installer, Channel::WindowsInstaller, Ok(()))
                .recheck()
                .is_ok()
        );
    }

    #[test]
    fn a_changed_channel_is_refused_before_trust_is_even_consulted() {
        for channel in [
            Channel::WindowsPortable,
            Channel::Msix,
            Channel::Unmanaged,
            Channel::Unknown,
        ] {
            let (_dir, installer) = held();
            let mut auth = authorizer(installer, channel, Ok(()));
            let error = auth.recheck().unwrap_err();
            assert!(error.contains("channel"), "{error}");
        }
    }

    #[test]
    fn the_portable_channel_is_authorized_only_for_a_portable_transaction() {
        let portable = |expected: Channel, now: Channel| {
            let (_dir, installer) = held();
            let mut auth = authorizer(installer, now, Ok(()));
            auth.expected_channel = expected;
            auth.recheck()
        };
        assert!(portable(Channel::WindowsPortable, Channel::WindowsPortable).is_ok());
        // A transaction for one channel is never authorized by the other one.
        assert!(portable(Channel::WindowsPortable, Channel::WindowsInstaller).is_err());
        assert!(portable(Channel::WindowsInstaller, Channel::WindowsPortable).is_err());
        // Channels that never self-update are refused even when both sides agree.
        for channel in [
            Channel::Msix,
            Channel::Homebrew,
            Channel::Unmanaged,
            Channel::Unknown,
        ] {
            assert!(portable(channel, channel).is_err(), "{channel:?}");
        }
    }

    #[test]
    fn a_trust_failure_stops_the_install() {
        let (_dir, installer) = held();
        let mut auth = authorizer(
            installer,
            Channel::WindowsInstaller,
            Err("revoked".to_string()),
        );
        assert_eq!(auth.recheck().unwrap_err(), "revoked");
    }

    /// An authorizer wired to the compiled-in production anchors, reading its
    /// signed documents from `dir` (the staging folder of the test).
    fn production_authorizer(
        dir: &std::path::Path,
        installer: Arc<Mutex<HeldInstaller>>,
    ) -> ProductionAuthorizer {
        let trust = CoreTrust {
            anchors: TrustAnchors::production(),
            trust_dir: dir.join("trust"),
            staging: PinnedDir::open(dir).unwrap(),
            staged_name: "staged".to_string(),
            installed_version: "0.4.1".to_string(),
            target_version: "0.5.0".to_string(),
            clock: Box::new(agent_usage_monitor_core::update::SystemClock::new()),
        };
        ProductionAuthorizer {
            expected_channel: Channel::WindowsInstaller,
            installed_exe: PathBuf::from("C:\\x\\agent-usage-monitor.exe"),
            detect: Box::new(|_| Channel::WindowsInstaller),
            installer,
            trust: Box::new(trust),
        }
    }

    #[test]
    fn production_anchors_are_installed_and_missing_signed_documents_fail_closed() {
        let (dir, installer) = held();
        // The production root B is compiled in, so the check gets as far as
        // the signed documents and refuses because they are not there.
        assert!(!TrustAnchors::production().is_empty());
        let mut auth = production_authorizer(dir.path(), installer);
        let error = auth.recheck().unwrap_err();
        assert!(!error.contains("no trust anchors"), "{error}");
        assert!(
            error.contains("staged.manifest") && error.contains("is missing"),
            "{error}"
        );
    }

    #[test]
    fn unsigned_or_invalid_signed_documents_never_authorize_an_install() {
        // Every document present but empty (unsigned) or garbage (invalid):
        // the production verifier must refuse, and not for a missing file.
        let zeros = "0".repeat(64).into_bytes();
        for (document, signature) in [
            (b"".as_slice(), b"".as_slice()),
            (b"{}".as_slice(), b"not-a-signature".as_slice()),
            (b"garbage".as_slice(), zeros.as_slice()),
        ] {
            let (dir, installer) = held();
            for name in bundle_names("staged").iter().take(4) {
                let bytes = if name.ends_with(".sig") {
                    signature
                } else {
                    document
                };
                std::fs::write(dir.path().join(name), bytes).unwrap();
            }
            let mut auth = production_authorizer(dir.path(), installer);
            let error = auth.recheck().unwrap_err();
            assert!(!error.contains("no trust anchors"), "{error}");
            assert!(!error.contains("is missing"), "{error}");
        }
    }

    #[test]
    fn missing_signed_documents_fail_closed() {
        let (dir, installer) = held();
        let staging = PinnedDir::open(dir.path()).unwrap();
        // Anchors that are not empty would be needed to get further; the loader
        // itself must report a missing document, never panic or skip it.
        let trust = CoreTrust {
            anchors: TrustAnchors::production(),
            trust_dir: dir.path().join("trust"),
            staging,
            staged_name: "staged".to_string(),
            installed_version: "0.4.1".to_string(),
            target_version: "0.5.0".to_string(),
            clock: Box::new(agent_usage_monitor_core::update::SystemClock::new()),
        };
        assert!(
            trust
                .read("staged.manifest")
                .unwrap_err()
                .contains("missing")
        );
        let _ = installer;
    }

    #[test]
    fn a_file_replaced_in_the_installer_handle_is_noticed() {
        let (_dir, installer) = held();
        installer.lock().unwrap().sha256 = "0".repeat(64);
        let mut auth = authorizer(installer, Channel::WindowsInstaller, Ok(()));
        assert!(
            auth.recheck()
                .unwrap_err()
                .contains("changed while it was held")
        );
    }

    #[test]
    fn bundle_names_are_derived_from_the_staged_name() {
        let names = bundle_names("staged-x");
        assert_eq!(names[0], "staged-x.manifest");
        assert_eq!(names[3], "staged-x.status.sig");
    }
}
