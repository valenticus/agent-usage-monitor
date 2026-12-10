//! Windows installer channel, F9.4a: journal-driven transaction engine, backup
//! and restore, the race-free start gate and the `--apply-update` helper entry.
//!
//! Nothing here can install anything in this build: the production runner and
//! authorizer are [`engine::NotReady`], so a transaction fails before any file
//! changes. The real Setup runner, health report and relaunch are F9.4b.
#![allow(dead_code)]

pub mod adapter;
pub mod apply;
pub mod authorizer;
pub mod backup;
pub mod engine;
pub mod fsx;
pub mod host;
pub mod installer_ops;
pub mod lock;
pub mod portable_adapter;
pub mod portable_ops;
pub mod registry;
pub mod setup_runner;
pub mod staging;
pub mod startup;

#[cfg(test)]
mod integration;

use std::sync::Arc;

use crate::update_service::{CoreEngine, Failure, InstallerAdapter, UnavailableInstaller};

/// True for symlinks and junctions (reparse points).
pub(crate) fn is_link(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_type().is_symlink() || metadata.file_attributes() & 0x400 != 0
}

/// Entry of `--apply-update` (see [`apply`]).
pub fn run_apply_update(args: &[String]) -> i32 {
    apply::run(args)
}

/// Called by the running application a few seconds after it started: when the
/// journal says this very version was just installed, report that it is healthy.
pub fn report_health_if_pending(qa_isolated: bool) {
    if qa_isolated || !crate::packaged::is_confirmed_unpackaged() {
        return;
    }
    let Some(root) = crate::settings::settings_directory() else {
        return;
    };
    let area = lock::UpdateArea::new(root.join(lock::UPDATE_DIR));
    let _ = engine::report_health_in(&area, env!("CARGO_PKG_VERSION"));
}

/// Wires the Windows installer channel into the update engine: the package is
/// staged under the transaction journal's name together with its signed
/// documents. `None` outside the confirmed Windows installer channel.
pub fn with_windows_staging(
    engine: CoreEngine,
    channel: agent_usage_monitor_core::update::Channel,
) -> CoreEngine {
    match crate::settings::settings_directory() {
        Some(root) => engine.with_staging(Arc::new(staging::WindowsStaging::for_channel(
            lock::UpdateArea::new(root.join(lock::UPDATE_DIR)),
            channel,
        ))),
        None => engine,
    }
}

/// The Portable adapter of the running application (same architecture as the installer
/// adapter, channel operations of [`portable_ops`]). `carry_bridge` is true only when this
/// process was started with an explicit `--enable-claude-bridge` (DP-8). Not ready in this
/// build (`portable_adapter::PORTABLE_ADAPTER_READY`).
pub fn windows_portable_adapter(
    exit_app: adapter::ExitApp,
    carry_bridge: bool,
) -> Arc<dyn InstallerAdapter> {
    match portable_adapter::production_env(exit_app, carry_bridge) {
        Some(env) => Arc::new(adapter::WindowsInstallerAdapter::production(env)),
        None => Arc::new(UnavailableInstaller),
    }
}

/// The installer adapter of the running application. It asks the application
/// to exit through `exit_app` once the helper has taken over. Not ready in
/// this build (`adapter::WINDOWS_ADAPTER_READY`), and unavailable when this
/// installation cannot be located.
pub fn windows_installer_adapter(exit_app: adapter::ExitApp) -> Arc<dyn InstallerAdapter> {
    match adapter::production_env(exit_app) {
        Some(env) => Arc::new(adapter::WindowsInstallerAdapter::production(env)),
        None => Arc::new(UnavailableInstaller),
    }
}

/// Start-up recovery of an unfinished transaction. Returns true when a helper
/// has taken over and the application must exit now. Does nothing (and
/// creates nothing) without a journal.
pub fn recover_at_start(qa_isolated: bool, needs_recovery: bool) -> bool {
    if qa_isolated || !crate::packaged::is_confirmed_unpackaged() {
        return false;
    }
    let Some(root) = crate::settings::settings_directory() else {
        return false;
    };
    let area = lock::UpdateArea::new(root.join(lock::UPDATE_DIR));
    if !startup::journal_present(&area) {
        return false;
    }
    let Some(journal) = startup::journal(&area) else {
        return false;
    };
    let env = match journal.channel {
        agent_usage_monitor_core::update::Channel::WindowsPortable => {
            match portable_adapter::recovery_env(&area, &journal) {
                Some(env) => Some(env),
                None => {
                    startup::refuse_unbound_portable_recovery(&area, &journal, needs_recovery);
                    None
                }
            }
        }
        _ => adapter::production_env(Box::new(|_| {})),
    };
    let Some(env) = env else {
        return false;
    };
    startup::recover_at_start(&env, needs_recovery, env!("CARGO_PKG_VERSION"))
        == startup::Startup::HandedOver
}

/// How the last transaction ended, when it ended badly and the user has not
/// been told yet (then it is marked as told).
pub fn take_unreported_outcome() -> Option<Failure> {
    let root = crate::settings::settings_directory()?;
    let area = lock::UpdateArea::new(root.join(lock::UPDATE_DIR));
    let (tx, failure) = startup::unreported_outcome(&area)?;
    startup::mark_reported(&area, &tx);
    Some(failure)
}

/// The result of the application's start gate (see [`lock`]).
pub struct StartGate {
    refused: bool,
    needs_recovery: bool,
    guard: Option<lock::UpdateLock>,
}

impl StartGate {
    pub fn refused(&self) -> bool {
        self.refused
    }

    /// A transaction is past the point where the application may run and no
    /// helper is alive or starting: the caller runs [`recover_at_start`].
    pub fn needs_recovery(&self) -> bool {
        self.needs_recovery
    }

    /// Releases `update.lock`; call it right after the single-instance mutex
    /// exists (the lock and the mutex together close the start/install race).
    pub fn release(self) {
        drop(self.guard);
    }
}

/// Decides whether this process may start. Only a confirmed-unpackaged,
/// non-QA process takes part; every other start proceeds untouched. A start
/// that needs recovery proceeds too (the single-instance mutex still refuses
/// it while a Setup is running); the caller then runs [`recover_at_start`].
pub fn start_gate(qa_isolated: bool) -> StartGate {
    let open = StartGate {
        refused: false,
        needs_recovery: false,
        guard: None,
    };
    if qa_isolated || !crate::packaged::is_confirmed_unpackaged() {
        return open;
    }
    let Some(root) = crate::settings::settings_directory() else {
        return open;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let area = lock::UpdateArea::new(root.join(lock::UPDATE_DIR));
    match lock::enter(&area, now) {
        lock::Entry::Proceed(guard) => StartGate {
            refused: false,
            needs_recovery: false,
            guard,
        },
        lock::Entry::NeedsRecovery(guard) => StartGate {
            refused: false,
            needs_recovery: true,
            guard,
        },
        lock::Entry::Refuse => StartGate {
            refused: true,
            needs_recovery: false,
            guard: None,
        },
    }
}
