//! Provider-neutral rate-limit models and safe provider clients for Agent Usage Monitor.

mod alerts;
mod claude_ipc;
mod claude_pipe;
#[cfg(target_os = "macos")]
mod claude_socket;
mod claude_status_line;
mod claude_usage;
mod codex;
#[cfg(target_os = "macos")]
pub mod macos_discovery;
mod models;
mod process_tools;
mod provider;
pub mod update;
#[cfg(windows)]
mod windows_job;

pub use alerts::{
    AlertCandidate, AlertEngine, AlertEngineState, AlertEvent, AlertKey, AlertSettings,
    AlertSeverity, AlertStateStore, AlertStateStoreError, AlertWindow, AlertWindowState,
};
pub use claude_ipc::now_unix_seconds;
#[cfg(not(target_os = "macos"))]
pub use claude_pipe::send_claude_status_snapshot;
pub use claude_pipe::{
    CLAUDE_PIPE_NAME, CLAUDE_PIPE_OVERRIDE_ENV, CLAUDE_TEST_PIPE_PREFIX, resolve_client_pipe_name,
    run_claude_status_pipe, run_claude_status_pipe_named,
};
#[cfg(target_os = "macos")]
pub use claude_socket::{run_claude_status_socket, send_claude_status_snapshot};
pub use claude_status_line::ClaudeStatusLineSnapshot;
pub use claude_usage::{
    ClaudeCliOutputError, ClaudeUsageSnapshot, ClaudeUsageSource, ClaudeUsageWindow,
    claude_cli_usage_has_reset_text, parse_claude_cli_usage, parse_claude_cli_usage_diagnostic,
};
pub use codex::{CodexAppServerClient, CodexClientConfig};
pub use models::{
    ProviderError, ProviderSnapshot, ProviderStatus, RateLimitSnapshot, RateLimitWindow,
};
#[cfg(windows)]
pub use process_tools::cmd_shim_command_line;
pub use process_tools::{
    ProcessTree, resolve_cli_executable, resolve_cli_in, spawn_in_tree, system_tool_path,
    terminate_child_tree,
};
#[cfg(target_os = "macos")]
pub use process_tools::{
    finish_macos_process_group, macos_child_has_exited, observe_macos_child_exit,
};
pub use provider::{ProviderState, RateLimitProvider};
