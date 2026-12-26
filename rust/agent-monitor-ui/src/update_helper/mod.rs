//! Minimal cross-platform update helper façade.
//!
//! Shared transaction driver lives in [`tx`]. Windows Installer & Portable
//! live in `win_fs`, `windows_installer`, `windows_portable`, and
//! `windows_handoff`. macOS Intel & ARM64 live in `macos_handoff` and
//! `macos_runtime`.

pub mod tx;

#[cfg(windows)]
pub mod win_fs;
#[cfg(windows)]
pub mod windows_handoff;
#[cfg(windows)]
pub mod windows_installer;
#[cfg(windows)]
pub mod windows_portable;

#[cfg(windows)]
pub mod adapter {
    pub use super::windows_handoff::ExitApp;
}

#[cfg(windows)]
pub use windows_handoff::{
    recover_at_start, report_health_if_pending, run_apply_update, start_gate,
    take_unreported_outcome, windows_installer_adapter, windows_portable_adapter,
    with_windows_staging,
};
