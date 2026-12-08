//! `WindowsInstallerAdapter` (F9.4c): the application side of an update on the
//! Windows installer channel, behind the [`InstallerAdapter`] seam of the
//! interface.
//!
//! The download (`CoreEngine` + `WindowsStaging`) has left a transaction at
//! `Verified` with the staged package and its signed documents. `install` then:
//!
//! 1. re-checks channel, trust state, authorization and the SHA-256 of the
//!    package (through a handle) and the versions, makes and verifies the
//!    backup (`Engine::prepare`, journal `Prepared`);
//! 2. hands the transaction over (`WaitingForExit`) and starts the helper from
//!    a verified copy in the update folder;
//! 3. asks the application to exit, so that its single-instance mutex goes away
//!    and the helper can run Setup.
//!
//! Everything before the helper starts is undone if it fails: the old version
//! is intact and the interface is told `Reverted`. The adapter is **not ready**
//! in this build ([`WINDOWS_ADAPTER_READY`]), so the interface never offers it.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use agent_usage_monitor_core::update::{Journal, JournalPhase, TxId};

use super::apply;
use super::backup::{Faults, Layout};
use super::engine::{Authorizer, Engine, Host, NotReady, Outcome};
use super::fsx::PinnedDir;
use super::lock::{GATE_WAIT, UpdateArea};
use super::registry::Registry;
use super::setup_runner::HeldInstaller;
use super::staging::{STAGING_DIR, cleanup_transaction};
use crate::update_service::{InstallError, InstallEvent, InstallerAdapter, OfferInfo};

/// The Windows installer adapter is complete but **not enabled**: the product
/// owner enables updates only after the key ceremony and the release QA
/// (`APP_UPDATES_ENABLED` is separate and also false).
pub const WINDOWS_ADAPTER_READY: bool = false;

pub type AuthorizerFactory =
    Box<dyn Fn(&Journal, Arc<Mutex<HeldInstaller>>) -> Box<dyn Authorizer> + Send + Sync>;
pub type HelperSpawner = Box<dyn Fn(&TxId) -> Result<(), String> + Send + Sync>;

/// Everything the application side needs from its environment, so the same
/// code runs against the real machine and against an isolated test tree.
pub struct AdapterEnv {
    pub area: UpdateArea,
    pub layout: Layout,
    pub registry: Box<dyn Fn() -> Box<dyn Registry> + Send + Sync>,
    pub host: Box<dyn Fn() -> Box<dyn Host> + Send + Sync>,
    /// Builds the fresh-authorization gate over the held installer.
    pub authorizer: AuthorizerFactory,
    /// Starts the helper process for a transaction (detached from this process).
    pub spawn_helper: HelperSpawner,
    /// Asks the application to exit cleanly.
    pub exit_app: Box<dyn Fn() + Send + Sync>,
    /// Failure injection for tests; the production value injects nothing.
    pub faults: Box<dyn Fn() -> Faults + Send + Sync>,
}

pub struct WindowsInstallerAdapter {
    env: AdapterEnv,
    ready: bool,
}

impl WindowsInstallerAdapter {
    /// The production adapter: ready only when [`WINDOWS_ADAPTER_READY`] says so.
    pub fn production(env: AdapterEnv) -> Self {
        WindowsInstallerAdapter {
            env,
            ready: WINDOWS_ADAPTER_READY,
        }
    }

    /// Tests (and the isolated QA harness) enable the adapter explicitly.
    pub fn with_ready(env: AdapterEnv, ready: bool) -> Self {
        WindowsInstallerAdapter { env, ready }
    }

    /// The transaction the download left for `offer`: `Verified`, same target.
    fn verified_journal(&self, offer: &OfferInfo) -> Option<Journal> {
        let _lock = self.env.area.lock_gate(GATE_WAIT).ok()?;
        let journal = Journal::read(&self.env.area.journal_path()).ok()??;
        (journal.phase == JournalPhase::Verified
            && journal.to_version == offer.version
            && journal.channel == agent_usage_monitor_core::update::Channel::WindowsInstaller
            && journal.staged.is_some())
        .then_some(journal)
    }

    /// Ends a transaction that never reached the helper: nothing was replaced,
    /// so the journal records `Failed(Prepare)` and the backup and the staged
    /// files are removed.
    fn abandon(&self, tx: &TxId) {
        let Ok(_lock) = self.env.area.lock_gate(GATE_WAIT) else {
            return;
        };
        let Ok(Some(mut journal)) = Journal::read(&self.env.area.journal_path()) else {
            return;
        };
        if journal.tx_id != *tx {
            return;
        }
        let may_fail = matches!(
            journal.phase,
            JournalPhase::Verified | JournalPhase::Prepared | JournalPhase::WaitingForExit
        );
        if may_fail
            && journal
                .fail(
                    agent_usage_monitor_core::update::FailureKind::Prepare,
                    super::host::unix_now(),
                )
                .is_ok()
        {
            let _ = journal.write_atomic(&self.env.area.journal_path());
        }
        cleanup_transaction(self.env.area.root(), &journal);
    }
}

impl InstallerAdapter for WindowsInstallerAdapter {
    fn is_ready(&self) -> bool {
        self.ready
    }

    fn install(
        &self,
        offer: &OfferInfo,
        events: &mut dyn FnMut(InstallEvent),
    ) -> Result<(), InstallError> {
        if !self.ready {
            return Err(InstallError::NotReady);
        }
        events(InstallEvent::Preparing);
        // Nothing has been replaced yet, so every failure up to the helper's
        // start leaves the previous version intact: `Reverted`.
        let journal = self.verified_journal(offer).ok_or(InstallError::Reverted)?;
        let tx = journal.tx_id.clone();
        let prepared = self.prepare_and_hand_over(&journal);
        if prepared.is_err() {
            self.abandon(&tx);
            return Err(InstallError::Reverted);
        }
        events(InstallEvent::Installing);
        if (self.env.spawn_helper)(&tx).is_err() {
            self.abandon(&tx);
            return Err(InstallError::Reverted);
        }
        events(InstallEvent::Restarting);
        (self.env.exit_app)();
        Ok(())
    }
}

impl WindowsInstallerAdapter {
    fn prepare_and_hand_over(&self, journal: &Journal) -> Result<(), ()> {
        let staged = journal.staged.as_ref().ok_or(())?;
        let staging = PinnedDir::open(self.env.area.root())
            .and_then(|root| root.open_subdir(STAGING_DIR))
            .map_err(|_| ())?;
        let held = Arc::new(Mutex::new(
            HeldInstaller::open(&staging, staged.as_str()).map_err(|_| ())?,
        ));
        let mut auth = (self.env.authorizer)(journal, held);
        let mut registry = (self.env.registry)();
        let host = (self.env.host)();
        let (mut setup, mut launcher) = (NotReady, NotReady);
        let mut faults = (self.env.faults)();
        let mut engine = Engine {
            area: &self.env.area,
            layout: &self.env.layout,
            registry: &mut *registry,
            setup: &mut setup,
            auth: &mut *auth,
            host: &*host,
            launcher: &mut launcher,
            faults: &mut faults,
        };
        match engine.prepare() {
            Ok(Outcome::Nothing) => {}
            _ => return Err(()),
        }
        engine.hand_over().map_err(|_| ())
    }
}

/// The real environment, or `None` when this installation cannot be located
/// (no `InstallLocation`): the adapter is then simply not offered.
pub fn production_env(exit_app: Box<dyn Fn() + Send + Sync>) -> Option<AdapterEnv> {
    let root = crate::settings::settings_directory()?;
    let update_dir = root.join(super::lock::UPDATE_DIR);
    let registry = super::registry::CurrentUserRegistry;
    let (layout, installed_exe) = apply::installed_layout(&registry, &update_dir)?;
    let area = UpdateArea::new(update_dir.clone());
    let auth_dir = update_dir.clone();
    let spawn_dir = update_dir;
    Some(AdapterEnv {
        area,
        layout,
        registry: Box::new(|| Box::new(super::registry::CurrentUserRegistry)),
        host: Box::new(|| {
            Box::new(super::host::SystemHost::new(
                super::host::APP_MUTEX_NAME,
                Box::new(|| agent_usage_monitor_core::update::Fact::Yes),
            ))
        }),
        authorizer: Box::new(move |journal, held| {
            match apply::production_authorizer(journal, &auth_dir, &installed_exe, held) {
                Some(auth) => Box::new(auth),
                None => Box::new(NotReady),
            }
        }),
        spawn_helper: Box::new(move |tx| apply::spawn_helper(&spawn_dir, tx)),
        exit_app,
        faults: Box::new(Faults::none),
    })
}

/// Where the helper copy of a transaction lives (for diagnostics and tests).
pub fn helper_copy_path(update_dir: &std::path::Path, tx: &TxId) -> PathBuf {
    update_dir.join(super::staging::helper_copy_name(tx))
}
