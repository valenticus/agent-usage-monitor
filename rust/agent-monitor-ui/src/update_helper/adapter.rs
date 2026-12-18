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
//! is intact and the interface is told `Reverted`. The adapter is enabled
//! for v0.5.0 ([`WINDOWS_ADAPTER_READY`]); a non-ready adapter is never offered.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_usage_monitor_core::update::{Channel, Journal, JournalPhase, TxId};

use super::apply;
use super::backup::{Faults, Layout};
use super::engine::{
    Authorizer, ChannelOps, EXIT_WAIT, Engine, Host, NotReady, Outcome, recovery_marked_broken,
};
use super::fsx::PinnedDir;
use super::installer_ops::InnoOps;
use super::lock::{GATE_WAIT, HELPER_START_GRACE_SECONDS, UpdateArea};
use super::portable_adapter::{self, HeldPackage, NoPackage};
use super::portable_ops::{PortableChecks, PortableLayout, PortableOps};
use super::registry::Registry;
use super::setup_runner::HeldInstaller;
use super::staging::STAGING_DIR;
use crate::update_service::{InstallError, InstallEvent, InstallerAdapter, OfferInfo};

/// The Windows installer adapter is enabled for v0.5.0 (owner decision after
/// the key ceremony). Only the installer channel gets it: the channel is
/// classified at run time, so Microsoft Store (MSIX), Homebrew, Unmanaged and
/// Unknown installs never receive an adapter.
pub const WINDOWS_ADAPTER_READY: bool = true;

pub type AuthorizerFactory =
    Box<dyn Fn(&Journal, Arc<Mutex<HeldInstaller>>) -> Box<dyn Authorizer> + Send + Sync>;
pub type HelperSpawner = Box<dyn Fn(&TxId) -> Result<(), String> + Send + Sync>;

/// The request to end the application, bound to ONE transaction (F-1).
///
/// The application executes it later, on its own UI thread, and that can be
/// much later than the request (a blocked UI thread). By then the helper may
/// have given up. [`ExitRequest::still_wanted`] is asked at that moment: the
/// request is void once the adapter has ended the wait without success, once the
/// journal no longer shows **this** transaction, and once it shows it ended
/// (`Failed`, `RolledBack`). A late exit can therefore never close an
/// application whose update was abandoned.
#[derive(Clone)]
pub struct ExitRequest {
    tx_id: TxId,
    wanted: Arc<AtomicBool>,
    /// `None`: the new version is already healthy, the old process must go
    /// whatever the journal says (it may be cleaned up).
    journal: Option<PathBuf>,
}

impl ExitRequest {
    pub fn new(tx_id: &TxId, journal: PathBuf) -> Self {
        ExitRequest {
            tx_id: tx_id.clone(),
            wanted: Arc::new(AtomicBool::new(true)),
            journal: Some(journal),
        }
    }

    /// Asked again after the helper reported the new version healthy.
    pub fn unconditional(tx_id: &TxId) -> Self {
        ExitRequest {
            tx_id: tx_id.clone(),
            wanted: Arc::new(AtomicBool::new(true)),
            journal: None,
        }
    }

    #[cfg(test)]
    pub fn tx_id(&self) -> &TxId {
        &self.tx_id
    }

    /// The adapter calls this before it returns anything but success.
    pub fn cancel(&self) {
        self.wanted.store(false, Ordering::SeqCst);
    }

    /// True only while this request still belongs to a live transaction.
    pub fn still_wanted(&self) -> bool {
        if !self.wanted.load(Ordering::SeqCst) {
            return false;
        }
        let Some(path) = &self.journal else {
            return true;
        };
        match Journal::read(path) {
            Ok(Some(journal)) if journal.tx_id == self.tx_id => matches!(
                journal.phase,
                JournalPhase::WaitingForExit
                    | JournalPhase::Installing
                    | JournalPhase::Installed
                    | JournalPhase::RollingBack
                    | JournalPhase::Healthy
            ),
            _ => false,
        }
    }
}

pub type ExitApp = Box<dyn Fn(ExitRequest) + Send + Sync>;

/// Everything the application side needs from its environment, so the same
/// code runs against the real machine and against an isolated test tree.
pub struct AdapterEnv {
    pub area: UpdateArea,
    /// Which channel this adapter serves and where its files live.
    pub target: Target,
    pub host: Box<dyn Fn() -> Box<dyn Host> + Send + Sync>,
    /// Builds the fresh-authorization gate over the held installer.
    pub authorizer: AuthorizerFactory,
    /// Starts the helper process for a transaction (detached from this process).
    pub spawn_helper: HelperSpawner,
    /// Asks the application to exit cleanly.
    pub exit_app: ExitApp,
    /// Failure injection for tests; the production value injects nothing.
    pub faults: Box<dyn Fn() -> Faults + Send + Sync>,
    /// How long `install` waits for the helper's verdict after asking the
    /// application to exit. Production always waits (`WaitPolicy::production`);
    /// `None` only lets a test drive both halves one after the other.
    pub wait: Option<WaitPolicy>,
}

/// The channel an adapter serves. The engine, the journal, the helper and the
/// recovery are the same for both; only the channel operations differ.
pub enum Target {
    Installer {
        layout: Layout,
        registry: Box<dyn Fn() -> Box<dyn Registry> + Send + Sync>,
    },
    Portable(PortableTarget),
}

/// The Windows Portable channel (F9.5e).
pub struct PortableTarget {
    pub layout: PortableLayout,
    pub checks: Box<dyn Fn() -> Box<dyn PortableChecks> + Send + Sync>,
    /// DP-8: this process was started with an explicit `--enable-claude-bridge`.
    /// Only that one argument is carried over to the restarted application.
    pub carry_bridge: bool,
}

impl Target {
    pub fn channel(&self) -> Channel {
        match self {
            Target::Installer { .. } => Channel::WindowsInstaller,
            Target::Portable(_) => Channel::WindowsPortable,
        }
    }
}

/// Runs `f` with the channel operations of `env`. `held` is the verified package
/// (only the Portable preparation reads it).
pub(super) fn with_ops<R>(
    env: &AdapterEnv,
    held: Option<Arc<Mutex<HeldInstaller>>>,
    f: impl for<'a> FnOnce(Box<dyn ChannelOps + 'a>) -> R,
) -> R {
    match &env.target {
        Target::Installer { layout, registry } => {
            let mut registry = registry();
            let mut setup = NotReady;
            f(Box::new(InnoOps {
                layout,
                registry: &mut *registry,
                setup: &mut setup,
            }))
        }
        Target::Portable(portable) => {
            let checks = (portable.checks)();
            match held {
                Some(held) => f(Box::new(
                    PortableOps::new(&portable.layout, &HeldPackage(held), &*checks)
                        .with_update_dir(env.area.root()),
                )),
                None => f(Box::new(
                    PortableOps::new(&portable.layout, &NoPackage, &*checks)
                        .with_update_dir(env.area.root()),
                )),
            }
        }
    }
}

pub struct WindowsInstallerAdapter {
    env: AdapterEnv,
    ready: bool,
}

impl WindowsInstallerAdapter {
    /// The production adapter: ready only when the constant of its channel says so
    /// ([`WINDOWS_ADAPTER_READY`], [`portable_adapter::PORTABLE_ADAPTER_READY`]).
    pub fn production(env: AdapterEnv) -> Self {
        let ready = match env.target {
            Target::Installer { .. } => WINDOWS_ADAPTER_READY,
            Target::Portable(_) => portable_adapter::PORTABLE_ADAPTER_READY,
        };
        WindowsInstallerAdapter { env, ready }
    }

    /// Tests (and the isolated QA harness) enable the adapter explicitly.
    #[cfg(test)]
    pub fn with_ready(env: AdapterEnv, ready: bool) -> Self {
        WindowsInstallerAdapter { env, ready }
    }

    /// The transaction the download left for `offer`: `Verified`, same target.
    fn verified_journal(&self, offer: &OfferInfo) -> Option<Journal> {
        let _lock = self.env.area.lock_gate(GATE_WAIT).ok()?;
        let journal = Journal::read(&self.env.area.journal_path()).ok()??;
        (journal.phase == JournalPhase::Verified
            && journal.to_version == offer.version
            && journal.channel == self.env.target.channel()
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
        if journal.phase.is_terminal() {
            self.cleanup(&journal);
            return;
        }
        let may_fail = matches!(
            journal.phase,
            JournalPhase::Verified | JournalPhase::Prepared | JournalPhase::WaitingForExit
        );
        if !may_fail
            || journal
                .fail(
                    agent_usage_monitor_core::update::FailureKind::Prepare,
                    super::host::unix_now(),
                )
                .is_err()
        {
            return;
        }
        // The gate is still held, and the successful atomic write makes this
        // exact terminal journal authoritative for cleanup.
        if journal.write_atomic(&self.env.area.journal_path()).is_err() {
            return;
        }
        self.cleanup(&journal);
    }

    /// What a finished transaction left behind: the update area's files and, for
    /// Portable, the transaction's own folder in the hidden `_aum-update` (only with
    /// this authoritative terminal journal, DP-6; a pending removal is retried at
    /// the next start).
    fn cleanup(&self, journal: &Journal) {
        portable_adapter::cleanup(&self.env, journal);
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
        // DP-6: without the authoritative journal for an existing Portable leftover, no file
        // under the installation may be adopted, restored or removed automatically.
        match portable_adapter::has_foreign_leftovers(&self.env, &journal) {
            Ok(false) => {}
            Ok(true) | Err(()) => {
                self.abandon(&tx);
                return Err(InstallError::Unconfirmed);
            }
        }
        // Portable: where the folder is, bound to this transaction, before the hand-over.
        if portable_adapter::write_target(&self.env, &journal).is_err() {
            self.abandon(&tx);
            return Err(InstallError::Reverted);
        }
        let prepared = self.prepare_and_hand_over(&journal);
        if prepared.is_err() {
            let foreign_state = matches!(
                portable_adapter::has_foreign_leftovers(&self.env, &journal),
                Ok(true) | Err(())
            );
            self.abandon(&tx);
            return Err(if foreign_state {
                InstallError::Unconfirmed
            } else {
                InstallError::Reverted
            });
        }
        events(InstallEvent::Installing);
        if (self.env.spawn_helper)(&tx).is_err() {
            self.abandon(&tx);
            return Err(InstallError::Reverted);
        }
        events(InstallEvent::Restarting);
        let exit = ExitRequest::new(&tx, self.env.area.journal_path());
        (self.env.exit_app)(exit.clone());
        let result = match &self.env.wait {
            Some(policy) => self.await_result(&tx, policy),
            None => Ok(()),
        };
        if result.is_err() {
            // The update did not happen: a queued exit must not close the
            // application any more (F-1).
            exit.cancel();
        }
        result
    }
}

/// How long this process waits, after asking the application to exit, for the
/// helper's real outcome. The application normally ends during this wait (the
/// process is gone and nothing is reported); if it does not, the wait ends with
/// a confirmed answer instead of an endless "Restarting".
#[derive(Clone)]
pub struct WaitPolicy {
    /// Longest total wait.
    pub total: Duration,
    /// How often the journal is read.
    pub poll: Duration,
    /// How long a helper may take to show up (own `helper.lock`) after the
    /// hand-over before it is considered dead.
    pub helper_grace: Duration,
    /// The time source of the wait. Production uses the real clock; a test
    /// drives a virtual one, so the upper bound is checked exactly and never
    /// depends on how fast the machine is.
    pub clock: Arc<dyn WaitClock>,
}

/// Time as the wait sees it.
pub trait WaitClock: Send + Sync {
    /// Time elapsed since this clock started.
    fn elapsed(&self) -> Duration;
    /// Lets `duration` pass.
    fn pause(&self, duration: Duration);
}

/// The real clock.
pub struct RealClock(Instant);

impl RealClock {
    pub fn start() -> Arc<dyn WaitClock> {
        Arc::new(RealClock(Instant::now()))
    }
}

impl WaitClock for RealClock {
    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }
    fn pause(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

impl WaitPolicy {
    /// The helper waits up to [`EXIT_WAIT`] for the application to go and then
    /// needs a moment to write its verdict; the margin covers both.
    pub fn production() -> Self {
        WaitPolicy {
            total: EXIT_WAIT + Duration::from_secs(30),
            poll: Duration::from_millis(250),
            helper_grace: Duration::from_secs(HELPER_START_GRACE_SECONDS as u64),
            clock: RealClock::start(),
        }
    }
}

impl WindowsInstallerAdapter {
    /// Reads the helper's verdict from the journal until it is final or the
    /// wait is over. Only a **confirmed** state is reported as such:
    ///
    /// * `RolledBack`, or `Failed` (nothing was replaced): `Reverted`;
    /// * a restore that was declared broken, a helper that died with files
    ///   possibly replaced, or no verdict in time: `Unconfirmed`;
    /// * `Healthy` while this old process still runs: the exit is asked for
    ///   again (the new version is up; this process must not linger).
    ///
    /// A transaction that is still active stays in the journal, so no second
    /// update can begin until it is closed (by the helper or by the next start).
    fn await_result(&self, tx: &TxId, policy: &WaitPolicy) -> Result<(), InstallError> {
        let area = &self.env.area;
        let started = policy.clock.elapsed();
        loop {
            let journal = {
                let _lock = area.lock_gate(GATE_WAIT).ok();
                Journal::read(&area.journal_path()).ok().flatten()
            };
            match journal {
                Some(journal) if journal.tx_id == *tx => match journal.phase {
                    JournalPhase::Healthy => {
                        (self.env.exit_app)(ExitRequest::unconditional(tx));
                        return Ok(());
                    }
                    JournalPhase::RolledBack | JournalPhase::Failed => {
                        let error = if recovery_marked_broken(area, tx) {
                            InstallError::Unconfirmed
                        } else {
                            InstallError::Reverted
                        };
                        return Err(self.close(&journal, error));
                    }
                    phase => {
                        if phase == JournalPhase::RollingBack && recovery_marked_broken(area, tx) {
                            return Err(self.close(&journal, InstallError::Unconfirmed));
                        }
                        let helper_gone = matches!(area.helper_alive(), Ok(false));
                        if helper_gone && policy.clock.elapsed() - started >= policy.helper_grace {
                            if phase == JournalPhase::WaitingForExit {
                                // It never started: nothing was replaced. Closing
                                // the transaction re-checks the phase under the
                                // lock, so a helper that starts now still wins.
                                self.abandon(tx);
                                continue;
                            }
                            // It died with the installation possibly replaced.
                            return Err(self.close(&journal, InstallError::Unconfirmed));
                        }
                    }
                },
                // The journal is gone or belongs to another transaction.
                Some(_) | None => return Err(InstallError::Unconfirmed),
            }
            if policy.clock.elapsed() - started >= policy.total {
                return Err(InstallError::Unconfirmed);
            }
            policy.clock.pause(policy.poll);
        }
    }

    /// The outcome is shown now: it is not shown again at the next start, and
    /// what a finished transaction left behind is removed.
    fn close(&self, journal: &Journal, error: InstallError) -> InstallError {
        super::startup::mark_reported(&self.env.area, &journal.tx_id);
        self.cleanup(journal);
        error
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
        let mut auth = (self.env.authorizer)(journal, held.clone());
        let host = (self.env.host)();
        let mut launcher = NotReady;
        let mut faults = (self.env.faults)();
        with_ops(&self.env, Some(held), |ops| {
            let mut engine = Engine {
                area: &self.env.area,
                ops,
                auth: &mut *auth,
                host: &*host,
                launcher: &mut launcher,
                faults: &mut faults,
            };
            // A non-success prepare outcome never reaches `WaitingForExit` nor a helper.
            if engine.prepare().map_err(|_| ())? != Outcome::Nothing {
                return Err(());
            }
            engine.hand_over().map_err(|_| ())
        })
    }
}

/// The real environment, or `None` when this installation cannot be located
/// (no `InstallLocation`): the adapter is then simply not offered.
pub fn production_env(exit_app: ExitApp) -> Option<AdapterEnv> {
    let root = crate::settings::settings_directory()?;
    let update_dir = root.join(super::lock::UPDATE_DIR);
    let registry = super::registry::CurrentUserRegistry;
    let (layout, installed_exe) = apply::installed_layout(&registry, &update_dir)?;
    let area = UpdateArea::new(update_dir.clone());
    let auth_dir = update_dir.clone();
    let spawn_dir = update_dir;
    Some(AdapterEnv {
        area,
        target: Target::Installer {
            layout,
            registry: Box::new(|| Box::new(super::registry::CurrentUserRegistry)),
        },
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
        wait: Some(WaitPolicy::production()),
    })
}
