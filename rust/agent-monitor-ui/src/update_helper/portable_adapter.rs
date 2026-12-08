//! F9.5e: the Windows Portable channel wired into the existing updater architecture.
//!
//! Nothing here is a second updater. The adapter, the journal, the locks, the helper, the
//! start gate and the recovery are the ones of the Windows Installer channel; this module only
//! supplies what is specific to Portable:
//!
//! * the **target sidecar** `target-<tx>.json` in the update area: which portable folder a
//!   transaction belongs to (the helper runs from a copy and has no registry key to ask) and
//!   whether the application was started with an explicit `--enable-claude-bridge` (DP-8).
//!   It is bound to the transaction (id, versions) and is never trusted by itself: the helper
//!   still classifies the folder from the executable (marker, files, volume, rename right),
//!   and the swap compares every live file with the manifest of the transaction;
//! * the package source over the held, hashed ZIP;
//! * the cleanup of a finished transaction, including the transaction's own folder in the
//!   hidden `_aum-update` and its retry at the next start (only with an authoritative terminal
//!   journal: DP-6);
//! * the environments of the application, of the start-up recovery and of the helper.
//!
//! The adapter is **not ready** in this build ([`PORTABLE_ADAPTER_READY`]).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_usage_monitor_core::update::{Channel, Fact, Journal, TxId, expected_staged_name};
use serde::{Deserialize, Serialize};

use super::adapter::{AdapterEnv, ExitApp, PortableTarget, Target, WaitPolicy};
use super::apply::{self, ProcessLauncher};
use super::backup::Faults;
use super::engine::{ChannelOps, Engine, Outcome};
use super::fsx::{PinnedDir, sha256_hex};
use super::host::{APP_MUTEX_NAME, SystemHost};
use super::lock::{GATE_WAIT, UpdateArea};
use super::portable_ops::{PackageSource, PortableLayout, PortableOps, SystemChecks};
use super::setup_runner::HeldInstaller;
use super::staging::cleanup_transaction;
use crate::portable_zip::MAX_ARCHIVE_BYTES;

/// The Portable adapter is complete but **not enabled** (like `WINDOWS_ADAPTER_READY`).
pub const PORTABLE_ADAPTER_READY: bool = false;

/// The only argument carried to the restarted application (DP-8).
pub const BRIDGE_ARGUMENT: &str = "--enable-claude-bridge";

/// Longest wait for hashing both live executables (OneDrive online-only files took 174 s in S2).
const HASH_BUDGET: Duration = Duration::from_secs(90);
const SIDECAR_SCHEMA: u32 = 1;
const MAX_SIDECAR_BYTES: u64 = 8 * 1024;

// -------------------------------------------------------------------- package source

/// No package is available (start-up recovery and cleanup never read it).
pub struct NoPackage;

impl PackageSource for NoPackage {
    fn read(&self) -> Result<Vec<u8>, String> {
        Err("no package is held in this context".to_string())
    }
}

/// The staged ZIP, read **through the handle that stays open** and compared with the size and
/// SHA-256 that the F9.2 authorization verified through that same handle.
pub struct HeldPackage(pub Arc<Mutex<HeldInstaller>>);

impl PackageSource for HeldPackage {
    fn read(&self) -> Result<Vec<u8>, String> {
        let mut held = self
            .0
            .lock()
            .map_err(|_| "the package handle is unavailable".to_string())?;
        let (len, sha256) = (held.len, held.sha256.clone());
        if len > MAX_ARCHIVE_BYTES as u64 {
            return Err("the package is too large".to_string());
        }
        let mut bytes = Vec::with_capacity(len as usize);
        held.reader()
            .map_err(|error| error.to_string())?
            .take(MAX_ARCHIVE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        if bytes.len() as u64 != len || sha256_hex(&bytes) != sha256 {
            return Err("the package changed while it was held".to_string());
        }
        Ok(bytes)
    }
}

// ------------------------------------------------------------------------ the sidecar

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetFile {
    pub schema: u32,
    pub tx: String,
    pub from_version: String,
    pub to_version: String,
    /// The portable folder (the folder of `agent-usage-monitor.exe`).
    pub dir: String,
    /// The application was started with an explicit `--enable-claude-bridge`.
    pub enable_claude_bridge: bool,
}

pub fn target_name(tx: &TxId) -> String {
    format!("target-{}.json", tx.as_str())
}

/// Records the target of a Portable transaction (nothing for the Installer channel).
pub fn write_target(env: &AdapterEnv, journal: &Journal) -> Result<(), String> {
    let Target::Portable(portable) = &env.target else {
        return Ok(());
    };
    let file = TargetFile {
        schema: SIDECAR_SCHEMA,
        tx: journal.tx_id.as_str().to_string(),
        from_version: journal.from_version.clone(),
        to_version: journal.to_version.clone(),
        dir: portable.layout.dir.to_string_lossy().into_owned(),
        enable_claude_bridge: portable.carry_bridge,
    };
    let bytes = serde_json::to_vec(&file).map_err(|error| error.to_string())?;
    PinnedDir::open(env.area.root())
        .and_then(|root| root.write_atomic(&target_name(&journal.tx_id), &bytes))
        .map_err(|error| error.to_string())
}

/// The sidecar of `journal`'s transaction, only when it is well formed and bound to exactly
/// this transaction (id and both versions).
pub fn read_target(area: &UpdateArea, journal: &Journal) -> Option<TargetFile> {
    if journal.channel != Channel::WindowsPortable {
        return None;
    }
    let root = PinnedDir::open(area.root()).ok()?;
    let file = root.open_read(&target_name(&journal.tx_id)).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_SIDECAR_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_SIDECAR_BYTES {
        return None;
    }
    let target: TargetFile = serde_json::from_slice(&bytes).ok()?;
    let bound = target.schema == SIDECAR_SCHEMA
        && target.tx == journal.tx_id.as_str()
        && target.from_version == journal.from_version
        && target.to_version == journal.to_version
        && Path::new(&target.dir).is_absolute();
    bound.then_some(target)
}

pub fn remove_target(area: &UpdateArea, tx: &TxId) {
    if let Ok(root) = PinnedDir::open(area.root()) {
        let _ = root.remove(&target_name(tx));
    }
}

// ------------------------------------------------------------------------- cleanup

/// Removes what a **finished** transaction left behind: the update area's files and, for
/// Portable, the transaction's own folder in `_aum-update`. A transaction that is not finished
/// (or is declared broken) is never touched, and the hidden folder is only ever touched
/// by name of this authoritative journal (DP-6). When the folder cannot be removed now
/// (the old bridge still runs), the sidecar stays so that the next start retries.
pub fn cleanup(env: &AdapterEnv, journal: &Journal) {
    cleanup_transaction(env.area.root(), journal);
    if !journal.phase.is_terminal() {
        return;
    }
    let Target::Portable(portable) = &env.target else {
        return;
    };
    let checks = (portable.checks)();
    let ops = PortableOps {
        layout: &portable.layout,
        package: &NoPackage,
        checks: &*checks,
    };
    ops.remove_backup(journal);
    if !ops.cleanup_pending(journal) {
        remove_target(&env.area, &journal.tx_id);
    }
}

// ------------------------------------------------------------------- environments

fn adapter_env(area: UpdateArea, target: PortableTarget, exit_app: ExitApp) -> AdapterEnv {
    let update_dir = area.root().to_path_buf();
    let auth_dir = update_dir.clone();
    let installed_exe = target.layout.dir.join(apply::APP_EXE);
    AdapterEnv {
        area,
        target: Target::Portable(target),
        host: Box::new(|| Box::new(SystemHost::new(APP_MUTEX_NAME, Box::new(|| Fact::Yes)))),
        authorizer: Box::new(move |journal, held| {
            match apply::production_authorizer(journal, &auth_dir, &installed_exe, held) {
                Some(auth) => Box::new(auth),
                None => Box::new(super::engine::NotReady),
            }
        }),
        spawn_helper: Box::new(move |tx| apply::spawn_helper(&update_dir, tx)),
        exit_app,
        faults: Box::new(Faults::none),
        wait: Some(WaitPolicy::production()),
    }
}

fn system_checks() -> Box<dyn super::portable_ops::PortableChecks> {
    Box::new(SystemChecks {
        hash_budget: HASH_BUDGET,
    })
}

fn portable_target(dir: PathBuf, carry_bridge: bool) -> PortableTarget {
    PortableTarget {
        layout: PortableLayout { dir },
        checks: Box::new(system_checks),
        carry_bridge,
    }
}

/// The environment of the running Portable application: its own folder. `None` when the folder
/// of the executable or the settings folder cannot be determined.
pub fn production_env(exit_app: ExitApp, carry_bridge: bool) -> Option<AdapterEnv> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.to_path_buf();
    let root = crate::settings::settings_directory()?;
    let area = UpdateArea::new(root.join(super::lock::UPDATE_DIR));
    Some(adapter_env(
        area,
        portable_target(dir, carry_bridge),
        exit_app,
    ))
}

/// The environment for the start-up recovery of an unfinished Portable transaction: the folder
/// comes from the transaction's own sidecar. `None` (nothing is touched) when there is no
/// well-formed sidecar bound to the journal.
pub fn recovery_env(area: &UpdateArea, journal: &Journal) -> Option<AdapterEnv> {
    let target = read_target(area, journal)?;
    let update = UpdateArea::new(area.root().to_path_buf());
    Some(adapter_env(
        update,
        portable_target(PathBuf::from(target.dir), target.enable_claude_bridge),
        Box::new(|_| {}),
    ))
}

// ----------------------------------------------------------------------- the helper

/// The relaunch arguments of a transaction: only the explicit bridge flag, nothing else (DP-8).
pub fn relaunch_arguments(target: &TargetFile) -> Vec<String> {
    if target.enable_claude_bridge {
        vec![BRIDGE_ARGUMENT.to_string()]
    } else {
        Vec::new()
    }
}

/// The helper of a Portable transaction (the same `Engine::run_helper` as for the installer).
/// `None` when something needed to start it is missing (nothing was changed then).
pub fn run_helper(
    area: &UpdateArea,
    update_dir: &Path,
    journal: &Journal,
) -> Option<Result<Outcome, super::engine::TxError>> {
    let target = read_target(area, journal)?;
    let dir = PathBuf::from(&target.dir);
    let installed_exe = dir.join(apply::APP_EXE);
    let staged = expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id).ok()?;
    let staging = PinnedDir::open(&update_dir.join(super::staging::STAGING_DIR)).ok()?;
    let held = Arc::new(Mutex::new(
        HeldInstaller::open(&staging, staged.as_str()).ok()?,
    ));
    let mut auth = apply::production_authorizer(journal, update_dir, &installed_exe, held.clone())?;
    let host = SystemHost::new(APP_MUTEX_NAME, Box::new(|| Fact::Yes));
    let mut launcher = ProcessLauncher::with_args(installed_exe, relaunch_arguments(&target));
    let mut faults = Faults::none();
    let checks = system_checks();
    let layout = PortableLayout { dir };
    let package = HeldPackage(held);
    let result = {
        let mut engine = Engine {
            area,
            ops: Box::new(PortableOps {
                layout: &layout,
                package: &package,
                checks: &*checks,
            }),
            auth: &mut auth,
            host: &host,
            launcher: &mut launcher,
            faults: &mut faults,
        };
        engine.run_helper()
    };
    settle(area, &layout, &*checks, &journal.tx_id);
    Some(result)
}

/// After the helper's run: once the transaction is finished and its own folder is gone, the
/// sidecar has done its job. While the folder cannot be removed (the old bridge still runs) the
/// sidecar stays and the next start retries (only for this authoritative journal, DP-6).
pub fn settle(
    area: &UpdateArea,
    layout: &PortableLayout,
    checks: &dyn super::portable_ops::PortableChecks,
    tx: &TxId,
) {
    let Ok(Some(after)) = read_journal_locked(area) else {
        return;
    };
    if after.tx_id != *tx || !after.phase.is_terminal() {
        return;
    }
    let ops = PortableOps {
        layout,
        package: &NoPackage,
        checks,
    };
    if !ops.cleanup_pending(&after) {
        remove_target(area, tx);
    }
}

fn read_journal_locked(area: &UpdateArea) -> Result<Option<Journal>, ()> {
    let _lock = area.lock_gate(GATE_WAIT).map_err(|_| ())?;
    Journal::read(&area.journal_path()).map_err(|_| ())
}

#[cfg(test)]
mod tests;
