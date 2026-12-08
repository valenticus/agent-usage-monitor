//! Windows installer channel, F9.4a: journal-driven transaction engine, backup
//! and restore, the race-free start gate and the `--apply-update` helper entry.
//!
//! Nothing here can install anything in this build: the production runner and
//! authorizer are [`engine::NotReady`], so a transaction fails before any file
//! changes. The real Setup runner, health report and relaunch are F9.4b.
#![allow(dead_code)]

pub mod apply;
pub mod authorizer;
pub mod backup;
pub mod engine;
pub mod fsx;
pub mod host;
pub mod lock;
pub mod registry;
pub mod setup_runner;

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

/// The result of the application's start gate (see [`lock`]).
pub struct StartGate {
    refused: bool,
    guard: Option<lock::UpdateLock>,
}

impl StartGate {
    pub fn refused(&self) -> bool {
        self.refused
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
/// it while a Setup is running); recovery itself is wired in F9.4c.
pub fn start_gate(qa_isolated: bool) -> StartGate {
    let open = StartGate {
        refused: false,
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
        lock::Entry::Proceed(guard) | lock::Entry::NeedsRecovery(guard) => StartGate {
            refused: false,
            guard,
        },
        lock::Entry::Refuse => StartGate {
            refused: true,
            guard: None,
        },
    }
}
