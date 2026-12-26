//! Unified secure CLI discovery, Mach-O slice validation, VS Code extension
//! verification, and caching for macOS GUI launches (both Claude and Codex).
//!
//! Claude's compatibility probe strictly runs `--version` and
//! `-p --no-session-persistence --help` inside a cleared environment with
//! temporary directories — it never invokes `/usage`, issues model prompts,
//! reads credentials/transcripts, or modifies global Claude settings.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use crate::codex::{CodexAppServerClient, CodexClientConfig};
use crate::models::{ProviderError, RateLimitSnapshot};
use crate::process_tools::macos_child_has_exited;
use crate::provider::RateLimitProvider;

const DISCOVERY_DEADLINE: Duration = Duration::from_secs(120);
const CLEANUP_GRACE: Duration = Duration::from_secs(2);
const FAILURE_RETRY_DELAY: Duration = Duration::from_secs(30);
const CODESIGN_DEADLINE: Duration = Duration::from_secs(90);
const PATH_ENTRY_LIMIT: usize = 128;
const EXTENSION_ENTRY_LIMIT: usize = 1024;
const MAX_REGISTRY_BYTES: u64 = 4 * 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoveryError {
    Missing,
    InvalidOverride,
    PermissionDenied,
    UnsafeExecutable,
    UnsupportedExecutable,
    InvalidExtension,
    AmbiguousExtension,
    InvalidSignature,
    Incompatible,
    Timeout,
    VerificationTimeout,
    Cancelled,
    Internal,
}

impl DiscoveryError {
    pub fn codex_provider_error(self) -> ProviderError {
        let (code, message) = match self {
            Self::Missing => (
                "codex_unavailable",
                "Codex CLI was not found in supported locations.",
            ),
            Self::InvalidOverride => (
                "codex_stale_override",
                "The configured Codex CLI path is invalid or missing.",
            ),
            Self::PermissionDenied => (
                "codex_permission_denied",
                "Codex CLI cannot be accessed or is not executable.",
            ),
            Self::UnsafeExecutable => (
                "codex_untrusted",
                "Codex CLI location, ownership, or permissions are unsafe.",
            ),
            Self::UnsupportedExecutable => (
                "codex_incompatible",
                "Codex CLI is not a supported macOS executable for this architecture.",
            ),
            Self::InvalidExtension => (
                "codex_extension_metadata_invalid",
                "Official Codex extension metadata is invalid or unreadable.",
            ),
            Self::AmbiguousExtension => (
                "codex_extension_ambiguous",
                "Multiple matching active Codex extensions are registered.",
            ),
            Self::InvalidSignature => (
                "codex_signature_invalid",
                "Official Codex executable signature or vendor identity is invalid.",
            ),
            Self::Incompatible => (
                "codex_protocol_incompatible",
                "Codex CLI does not provide the required app-server command.",
            ),
            Self::Timeout => ("codex_discovery_timeout", "Codex discovery timed out."),
            Self::VerificationTimeout => (
                "codex_verification_timeout",
                "Codex executable verification timed out.",
            ),
            Self::Cancelled => ("codex_cancelled", "Codex discovery was cancelled."),
            Self::Internal => ("codex_discovery_failed", "Codex discovery failed."),
        };
        ProviderError {
            code: code.to_owned(),
            message: message.to_owned(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeKind {
    ClaudeUsageHelp,
    CodexAppServerHelp,
}

#[derive(Clone, Copy)]
struct ProviderSpec {
    binary: &'static str,
    trace_prefix: &'static str,
    home_candidates: &'static [&'static str],
    home_before_system: bool,
    extension_id: &'static str,
    extension_prefix: &'static str,
    extension_publisher: &'static str,
    extension_name: &'static str,
    inner_binary: &'static str,
    team_id: &'static str,
    code_identifier: Option<&'static str>,
    probe: ProbeKind,
    probe_timeout: Duration,
    fail_on_path_permission_denied: bool,
    require_single_active_version: bool,
}

const CLAUDE_SPEC: ProviderSpec = ProviderSpec {
    binary: "claude",
    trace_prefix: "CLAUDE_DISCOVERY",
    home_candidates: &[".local/bin/claude", ".claude/local/claude"],
    home_before_system: true,
    extension_id: "anthropic.claude-code",
    extension_prefix: "anthropic.claude-code-",
    extension_publisher: "Anthropic",
    extension_name: "claude-code",
    inner_binary: "resources/native-binary/claude",
    team_id: "Q6L2SF6YDW",
    code_identifier: Some("com.anthropic.claude-code"),
    probe: ProbeKind::ClaudeUsageHelp,
    probe_timeout: Duration::from_secs(6),
    fail_on_path_permission_denied: true,
    require_single_active_version: true,
};

const CODEX_SPEC: ProviderSpec = ProviderSpec {
    binary: "codex",
    trace_prefix: "CODEX_DISCOVERY",
    home_candidates: &[
        ".local/bin/codex",
        ".npm/bin/codex",
        ".npm-global/bin/codex",
        ".volta/bin/codex",
        ".bun/bin/codex",
    ],
    home_before_system: false,
    extension_id: "openai.chatgpt",
    extension_prefix: "openai.chatgpt-",
    extension_publisher: "openai",
    extension_name: "chatgpt",
    inner_binary: if cfg!(target_arch = "x86_64") {
        "bin/macos-x86_64/codex"
    } else {
        "bin/macos-aarch64/codex"
    },
    team_id: "2DC432GLL2",
    code_identifier: None,
    probe: ProbeKind::CodexAppServerHelp,
    probe_timeout: Duration::from_secs(5),
    fail_on_path_permission_denied: false,
    require_single_active_version: false,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileIdentity {
    device: u64,
    inode: u64,
    size: u64,
    modified_seconds: i64,
    modified_nanoseconds: i64,
    mode: u32,
    owner: u32,
    changed_seconds: i64,
    changed_nanoseconds: i64,
}

impl FileIdentity {
    fn read(path: &Path) -> Option<Self> {
        fs::metadata(path).ok().map(|m| Self::from_metadata(&m))
    }

    fn from_metadata(m: &fs::Metadata) -> Self {
        Self {
            device: m.dev(),
            inode: m.ino(),
            size: m.len(),
            modified_seconds: m.mtime(),
            modified_nanoseconds: m.mtime_nsec(),
            mode: m.mode(),
            owner: m.uid(),
            changed_seconds: m.ctime(),
            changed_nanoseconds: m.ctime_nsec(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirectoryTrustError {
    PermissionDenied,
    Untrusted,
}

fn is_trusted_metadata(metadata: &fs::Metadata, uid: u32) -> bool {
    (metadata.uid() == uid || metadata.uid() == 0) && metadata.mode() & 0o022 == 0
}

fn directory_trust(directory: &Path) -> Result<(), DirectoryTrustError> {
    let map_io = |e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            DirectoryTrustError::PermissionDenied
        } else {
            DirectoryTrustError::Untrusted
        }
    };
    let canonical = fs::canonicalize(directory).map_err(map_io)?;
    let uid = unsafe { libc::geteuid() };
    let mut current = Some(canonical.as_path());
    while let Some(path) = current {
        let metadata = fs::symlink_metadata(path).map_err(map_io)?;
        if !is_trusted_metadata(&metadata, uid) {
            return Err(DirectoryTrustError::Untrusted);
        }
        current = path.parent();
    }
    Ok(())
}

fn read_extension_metadata(path: &Path, limit: u64) -> std::io::Result<(Vec<u8>, FileIdentity)> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    let uid = unsafe { libc::geteuid() };
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid extension metadata",
        )
    };
    if !metadata.is_file() || metadata.len() > limit || !is_trusted_metadata(&metadata, uid) {
        return Err(invalid());
    }
    let identity = FileIdentity::from_metadata(&metadata);
    let mut bytes = Vec::new();
    (&file).take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit || FileIdentity::from_metadata(&file.metadata()?) != identity {
        return Err(invalid());
    }
    Ok((bytes, identity))
}

fn extension_metadata_matches(path: &Path, expected: Option<&FileIdentity>) -> bool {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {
            expected == Some(&FileIdentity::from_metadata(&metadata))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => expected.is_none(),
        _ => false,
    }
}

fn current_architecture() -> &'static str {
    if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else {
        "arm64"
    }
}

pub fn macho_architectures(path: &Path) -> std::io::Result<Vec<&'static str>> {
    macho_architectures_from(&mut fs::File::open(path)?)
}

/// Reads the slices from an already opened file, so callers that pin the
/// object with no-follow opens never resolve its path a second time.
pub fn macho_architectures_from(file: &mut fs::File) -> std::io::Result<Vec<&'static str>> {
    let mut bytes = vec![0u8; 8 + 32 * 32];
    let length = file.read(&mut bytes)?;
    bytes.truncate(length);
    if bytes.len() < 8 {
        return Ok(Vec::new());
    }
    let le = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    let be = u32::from_be_bytes(bytes[0..4].try_into().unwrap());
    let mut result = Vec::new();
    let add = |result: &mut Vec<&'static str>, cpu: i32| {
        let arch = match cpu {
            0x01000007 => "x86_64",
            0x0100000c => "arm64",
            _ => return,
        };
        if !result.contains(&arch) {
            result.push(arch);
        }
    };
    if matches!(le, 0xfeedface | 0xfeedfacf) {
        add(
            &mut result,
            i32::from_le_bytes(bytes[4..8].try_into().unwrap()),
        );
    } else if matches!(be, 0xfeedface | 0xfeedfacf) {
        add(
            &mut result,
            i32::from_be_bytes(bytes[4..8].try_into().unwrap()),
        );
    } else if let Some((big_endian, stride)) = match (be, le) {
        (0xcafebabe, _) => Some((true, 20)),
        (0xcafebabf, _) => Some((true, 32)),
        (_, 0xbebafeca) => Some((false, 20)),
        (_, 0xbfbafeca) => Some((false, 32)),
        _ => None,
    } {
        let read_u32 = |slice: &[u8]| {
            let bytes: [u8; 4] = slice.try_into().unwrap();
            if big_endian {
                u32::from_be_bytes(bytes)
            } else {
                u32::from_le_bytes(bytes)
            }
        };
        let count = read_u32(&bytes[4..8]).min(32) as usize;
        for index in 0..count {
            let offset = 8 + index * stride;
            if offset + 4 > bytes.len() {
                break;
            }
            add(&mut result, read_u32(&bytes[offset..offset + 4]) as i32);
        }
    }
    Ok(result)
}

#[derive(Default)]
struct BoundedCommandOptions<'a> {
    environment: &'a [(OsString, OsString)],
    current_directory: Option<&'a Path>,
    clear_environment: bool,
}

fn run_bounded_command(
    program: &Path,
    args: &[OsString],
    control: &DiscoveryControl,
    command_timeout: Duration,
    options: BoundedCommandOptions<'_>,
) -> Result<ExitStatus, DiscoveryError> {
    control.check()?;
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    if options.clear_environment {
        command.env_clear();
    }
    command.envs(options.environment.iter().cloned());
    if let Some(dir) = options.current_directory {
        command.current_dir(dir);
    }
    let mut child = command.spawn().map_err(|_| DiscoveryError::Internal)?;
    let pid = child.id();
    let deadline = Instant::now()
        .checked_add(command_timeout)
        .unwrap_or(control.deadline)
        .min(control.deadline);
    loop {
        match macos_child_has_exited(pid) {
            Ok(true) => {
                // SAFETY: WNOWAIT keeps the leader PID reserved until the group is killed.
                unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) };
                return child.wait().map_err(|_| DiscoveryError::Internal);
            }
            Ok(false) => {}
            Err(_) => {
                terminate_group(&mut child, pid);
                return Err(DiscoveryError::Internal);
            }
        }
        if control.cancellation.is_cancelled() {
            terminate_group(&mut child, pid);
            return Err(DiscoveryError::Cancelled);
        }
        if Instant::now() >= deadline {
            terminate_group(&mut child, pid);
            return Err(if Instant::now() >= control.deadline {
                DiscoveryError::Timeout
            } else {
                DiscoveryError::VerificationTimeout
            });
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn terminate_group(child: &mut std::process::Child, pid: u32) {
    let result = unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) };
    if result != 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) {
        let _ = child.kill();
    }
    let _ = child.wait();
}

#[derive(Debug, Clone)]
struct SearchContext {
    home: Option<PathBuf>,
    path: Option<OsString>,
    extensions: Option<PathBuf>,
    cwd: PathBuf,
}

impl SearchContext {
    fn from_environment() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        Self {
            extensions: home.as_ref().map(|h| h.join(".vscode/extensions")),
            home,
            path: std::env::var_os("PATH"),
            cwd: std::env::current_dir().unwrap_or_default(),
        }
    }
}

#[derive(Clone)]
struct DiscoveryControl {
    cancellation: CancellationToken,
    deadline: Instant,
}

impl DiscoveryControl {
    fn check(&self) -> Result<(), DiscoveryError> {
        if self.cancellation.is_cancelled() {
            Err(DiscoveryError::Cancelled)
        } else if Instant::now() >= self.deadline {
            Err(DiscoveryError::Timeout)
        } else {
            Ok(())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ExtensionPin {
    root: PathBuf,
    identity: FileIdentity,
    manifest_identity: FileIdentity,
    catalog: PathBuf,
    catalog_identity: FileIdentity,
    registry_identity: FileIdentity,
    obsolete_identity: Option<FileIdentity>,
}

/// Parts of a pin that VS Code changes while it cleans up other extensions.
const CATALOG_LISTING: &str = "extension_catalog";
const OBSOLETE_LIST: &str = "obsolete_list";

impl ExtensionPin {
    fn changes(&self) -> Vec<&'static str> {
        let mut changes = Vec::new();
        if FileIdentity::read(&self.root).as_ref() != Some(&self.identity) {
            changes.push("extension_root");
        }
        if FileIdentity::read(&self.root.join("package.json")).as_ref()
            != Some(&self.manifest_identity)
        {
            changes.push("manifest");
        }
        let catalog = FileIdentity::read(&self.catalog);
        if catalog.as_ref() != Some(&self.catalog_identity) {
            // Only new contents count as a listing change; a replaced
            // directory or new ownership or permissions do not.
            let pinned = &self.catalog_identity;
            let same_directory = catalog.is_some_and(|now| {
                (now.device, now.inode, now.mode, now.owner)
                    == (pinned.device, pinned.inode, pinned.mode, pinned.owner)
            });
            changes.push(if same_directory {
                CATALOG_LISTING
            } else {
                "extension_catalog_access"
            });
        }
        if !extension_metadata_matches(
            &self.catalog.join("extensions.json"),
            Some(&self.registry_identity),
        ) {
            changes.push("registry");
        }
        if !extension_metadata_matches(
            &self.catalog.join(".obsolete"),
            self.obsolete_identity.as_ref(),
        ) {
            changes.push(OBSOLETE_LIST);
        }
        changes
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiscoveredExecutable {
    path: PathBuf,
    source_path: PathBuf,
    source: &'static str,
    architecture: &'static str,
    version: Option<String>,
    file_identity: FileIdentity,
    extension: Option<ExtensionPin>,
}

impl DiscoveredExecutable {
    /// Names what differs from the verified state; empty when nothing does.
    fn changes(&self) -> Vec<&'static str> {
        let mut changes = Vec::new();
        if fs::canonicalize(&self.source_path).ok().as_deref() != Some(self.path.as_path()) {
            changes.push("executable_path");
        }
        if FileIdentity::read(&self.path).as_ref() != Some(&self.file_identity) {
            changes.push("executable");
        }
        if let Some(extension) = &self.extension {
            changes.extend(extension.changes());
        }
        changes
    }

    fn still_current(&self) -> bool {
        self.changes().is_empty()
    }
}

trait ExecutableVerifier: Send + Sync + 'static {
    fn verify_signature(
        &self,
        spec: &ProviderSpec,
        executable: &Path,
        control: &DiscoveryControl,
    ) -> Result<(), DiscoveryError>;
    fn verify_compatibility(
        &self,
        spec: &ProviderSpec,
        executable: &Path,
        control: &DiscoveryControl,
    ) -> Result<(), DiscoveryError>;
}

struct SystemVerifier {
    trace_timings: bool,
    invocations: AtomicUsize,
}

impl SystemVerifier {
    fn trace(&self, prefix: &str, stage: &str, started: Instant, ok: bool) {
        if self.trace_timings {
            eprintln!(
                "{prefix}: stage={stage} duration_ms={} result={}",
                started.elapsed().as_millis(),
                if ok { "success" } else { "failed" }
            );
        }
    }
}

fn signature_requirement(spec: &ProviderSpec) -> String {
    match spec.code_identifier {
        Some(id) => format!(
            "anchor apple generic and identifier \"{id}\" and certificate leaf[subject.OU] = \"{}\"",
            spec.team_id
        ),
        None => format!(
            "anchor apple generic and certificate leaf[subject.OU] = \"{}\"",
            spec.team_id
        ),
    }
}

fn signature_arguments(spec: &ProviderSpec, executable: &Path) -> Vec<OsString> {
    vec![
        OsString::from("--verify"),
        OsString::from("--strict"),
        OsString::from("--all-architectures"),
        OsString::from(format!("-R={}", signature_requirement(spec))),
        executable.as_os_str().to_owned(),
    ]
}

fn claude_probe_env(temporary_home: &Path) -> Vec<(OsString, OsString)> {
    let home = temporary_home.as_os_str().to_owned();
    vec![
        (OsString::from("HOME"), home.clone()),
        (OsString::from("CLAUDE_CONFIG_DIR"), home.clone()),
        (OsString::from("XDG_CONFIG_HOME"), home.clone()),
        (OsString::from("TMPDIR"), home),
        (
            OsString::from("PATH"),
            OsString::from("/usr/bin:/bin:/usr/sbin:/sbin"),
        ),
        (OsString::from("DISABLE_AUTOUPDATER"), OsString::from("1")),
    ]
}

impl ExecutableVerifier for SystemVerifier {
    fn verify_signature(
        &self,
        spec: &ProviderSpec,
        executable: &Path,
        control: &DiscoveryControl,
    ) -> Result<(), DiscoveryError> {
        self.invocations.fetch_add(1, Ordering::Relaxed);
        let args = signature_arguments(spec, executable);
        let started = Instant::now();
        let result = run_bounded_command(
            Path::new("/usr/bin/codesign"),
            &args,
            control,
            CODESIGN_DEADLINE,
            BoundedCommandOptions::default(),
        );
        let ok = result.as_ref().is_ok_and(ExitStatus::success);
        self.trace(spec.trace_prefix, "signature", started, ok);
        match result {
            Ok(status) if status.success() => Ok(()),
            Ok(_) => Err(DiscoveryError::InvalidSignature),
            Err(
                e @ (DiscoveryError::Cancelled
                | DiscoveryError::Timeout
                | DiscoveryError::VerificationTimeout),
            ) => Err(e),
            Err(_) => Err(DiscoveryError::InvalidSignature),
        }
    }

    fn verify_compatibility(
        &self,
        spec: &ProviderSpec,
        executable: &Path,
        control: &DiscoveryControl,
    ) -> Result<(), DiscoveryError> {
        self.invocations.fetch_add(1, Ordering::Relaxed);
        match spec.probe {
            ProbeKind::ClaudeUsageHelp => {
                let temp = tempfile::Builder::new()
                    .prefix("aum-claude-check-")
                    .tempdir()
                    .map_err(|_| DiscoveryError::Internal)?;
                let env = claude_probe_env(temp.path());
                for (stage, args) in [
                    ("version", vec![OsString::from("--version")]),
                    (
                        "help",
                        vec![
                            OsString::from("-p"),
                            OsString::from("--no-session-persistence"),
                            OsString::from("--help"),
                        ],
                    ),
                ] {
                    let started = Instant::now();
                    let status = run_bounded_command(
                        executable,
                        &args,
                        control,
                        spec.probe_timeout,
                        BoundedCommandOptions {
                            environment: &env,
                            current_directory: Some(temp.path()),
                            clear_environment: true,
                        },
                    );
                    let ok = status.as_ref().is_ok_and(ExitStatus::success);
                    self.trace(spec.trace_prefix, stage, started, ok);
                    if !status?.success() {
                        return Err(DiscoveryError::Incompatible);
                    }
                }
                Ok(())
            }
            ProbeKind::CodexAppServerHelp => {
                let args = [OsString::from("app-server"), OsString::from("--help")];
                let started = Instant::now();
                let result = run_bounded_command(
                    executable,
                    &args,
                    control,
                    spec.probe_timeout,
                    BoundedCommandOptions::default(),
                );
                let ok = result.as_ref().is_ok_and(ExitStatus::success);
                self.trace(spec.trace_prefix, "app-server-help", started, ok);
                match result {
                    Ok(status) if status.success() => Ok(()),
                    Ok(_) | Err(DiscoveryError::VerificationTimeout) => {
                        Err(DiscoveryError::Incompatible)
                    }
                    Err(e) => Err(e),
                }
            }
        }
    }
}

struct CacheState {
    executable: Option<DiscoveredExecutable>,
    failure: Option<DiscoveryError>,
    retry_at: Option<Instant>,
}

struct DiscoveryCache {
    state: Mutex<CacheState>,
}

impl Default for DiscoveryCache {
    fn default() -> Self {
        Self {
            state: Mutex::new(CacheState {
                executable: None,
                failure: None,
                retry_at: None,
            }),
        }
    }
}

impl DiscoveryCache {
    async fn resolve_system(
        &self,
        spec: ProviderSpec,
        override_path: Option<String>,
        cancellation: CancellationToken,
    ) -> Result<DiscoveredExecutable, DiscoveryError> {
        self.resolve(
            spec,
            override_path,
            cancellation,
            SearchContext::from_environment(),
            Arc::new(SystemVerifier {
                trace_timings: false,
                invocations: AtomicUsize::new(0),
            }),
            Instant::now(),
        )
        .await
    }

    async fn resolve(
        &self,
        spec: ProviderSpec,
        override_path: Option<String>,
        cancellation: CancellationToken,
        context: SearchContext,
        verifier: Arc<dyn ExecutableVerifier>,
        now: Instant,
    ) -> Result<DiscoveredExecutable, DiscoveryError> {
        if cancellation.is_cancelled() {
            return Err(DiscoveryError::Cancelled);
        }
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(exec) = &state.executable {
                if exec.still_current() {
                    return Ok(exec.clone());
                }
                state.executable = None;
                state.failure = None;
                state.retry_at = None;
            }
            if let (Some(failure), Some(retry_at)) = (state.failure, state.retry_at)
                && now < retry_at
            {
                return Err(failure);
            }
        }

        let inner_cancel = CancellationToken::new();
        let control = DiscoveryControl {
            cancellation: inner_cancel.clone(),
            deadline: Instant::now() + DISCOVERY_DEADLINE,
        };
        let task = tokio::task::spawn_blocking(move || {
            discover_stable(
                &spec,
                override_path.as_deref(),
                &context,
                verifier.as_ref(),
                &control,
            )
        });
        tokio::pin!(task);
        let result = tokio::select! {
            _ = cancellation.cancelled() => {
                inner_cancel.cancel();
                let _ = tokio::time::timeout(CLEANUP_GRACE, &mut task).await;
                return Err(DiscoveryError::Cancelled);
            }
            result = tokio::time::timeout(DISCOVERY_DEADLINE + CLEANUP_GRACE, &mut task) => {
                match result {
                    Ok(Ok(result)) => result,
                    Ok(Err(_)) => Err(DiscoveryError::Internal),
                    Err(_) => {
                        inner_cancel.cancel();
                        let _ = tokio::time::timeout(CLEANUP_GRACE, &mut task).await;
                        Err(DiscoveryError::Timeout)
                    }
                }
            }
        };

        let result = result.and_then(|exec| {
            let changes = exec.changes();
            if changes.is_empty() {
                return Ok(exec);
            }
            eprintln!(
                "{}: stage=final-check result=failed changed={}",
                spec.trace_prefix,
                changes.join(",")
            );
            Err(DiscoveryError::UnsafeExecutable)
        });
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match result {
            Ok(exec) => {
                state.executable = Some(exec.clone());
                state.failure = None;
                state.retry_at = None;
                Ok(exec)
            }
            Err(failure) => {
                if failure != DiscoveryError::Cancelled {
                    state.executable = None;
                    state.failure = Some(failure);
                    state.retry_at = Some(Instant::now() + FAILURE_RETRY_DELAY);
                }
                Err(failure)
            }
        }
    }
}

/// Runs discovery, and once more when the only difference after a successful
/// verification is the extension catalog listing or `.obsolete`, as happens
/// while VS Code removes old versions. The second run repeats every check under
/// the same deadline and cancellation; the caller still rejects a changed result.
fn discover_stable(
    spec: &ProviderSpec,
    override_path: Option<&str>,
    context: &SearchContext,
    verifier: &dyn ExecutableVerifier,
    control: &DiscoveryControl,
) -> Result<DiscoveredExecutable, DiscoveryError> {
    let found = discover_with(spec, override_path, context, verifier, control)?;
    let changes = found.changes();
    if changes.is_empty()
        || !changes
            .iter()
            .all(|part| [CATALOG_LISTING, OBSOLETE_LIST].contains(part))
    {
        return Ok(found);
    }
    control.check()?;
    eprintln!(
        "{}: stage=final-check result=retry changed={}",
        spec.trace_prefix,
        changes.join(",")
    );
    discover_with(spec, override_path, context, verifier, control)
}

fn discover_with(
    spec: &ProviderSpec,
    override_path: Option<&str>,
    context: &SearchContext,
    verifier: &dyn ExecutableVerifier,
    control: &DiscoveryControl,
) -> Result<DiscoveredExecutable, DiscoveryError> {
    control.check()?;
    if let Some(value) = override_path {
        if value.is_empty() || !Path::new(value).is_absolute() {
            return Err(DiscoveryError::InvalidOverride);
        }
        let candidate = Path::new(value);
        // Security fix: enforce extension verification & codesign for BOTH
        // Claude and Codex whenever an explicit override points inside
        // `~/.vscode/extensions`.
        if points_into_extension(candidate, context) {
            let Some(found) = extension_candidate(spec, context, verifier, control)? else {
                return Err(DiscoveryError::InvalidOverride);
            };
            if fs::canonicalize(candidate).ok().as_deref() != Some(found.path.as_path()) {
                return Err(DiscoveryError::InvalidOverride);
            }
            return Ok(found);
        }
        let found = validate_candidate(candidate, "override").map_err(|e| {
            if e == DiscoveryError::Missing {
                DiscoveryError::InvalidOverride
            } else {
                e
            }
        })?;
        verifier.verify_compatibility(spec, &found.path, control)?;
        return Ok(found);
    }

    let mut last_failure = None;
    for (source, candidates) in [
        ("standalone", standalone_candidates(spec, context)),
        ("path", path_candidates(spec, context, control)?),
    ] {
        for candidate in candidates {
            control.check()?;
            if (source == "standalone" && !candidate.exists())
                || points_into_extension(&candidate, context)
            {
                continue;
            }
            match validate_candidate(&candidate, source) {
                Ok(found) => match verifier.verify_compatibility(spec, &found.path, control) {
                    Ok(()) => return Ok(found),
                    Err(e) => last_failure = Some(e),
                },
                Err(e) => last_failure = Some(e),
            }
        }
    }

    if let Some(found) = extension_candidate(spec, context, verifier, control)? {
        return Ok(found);
    }
    Err(last_failure.unwrap_or(DiscoveryError::Missing))
}

fn standalone_candidates(spec: &ProviderSpec, context: &SearchContext) -> Vec<PathBuf> {
    let system = ["/opt/local/bin", "/opt/homebrew/bin", "/usr/local/bin"]
        .into_iter()
        .map(|dir| Path::new(dir).join(spec.binary));
    let home = context
        .home
        .iter()
        .flat_map(|h| spec.home_candidates.iter().map(move |rel| h.join(rel)));
    if spec.home_before_system {
        home.chain(system).collect()
    } else {
        system.chain(home).collect()
    }
}

fn path_candidates(
    spec: &ProviderSpec,
    context: &SearchContext,
    control: &DiscoveryControl,
) -> Result<Vec<PathBuf>, DiscoveryError> {
    let Some(path) = context.path.as_deref() else {
        return Ok(Vec::new());
    };
    let extension_root = context
        .extensions
        .as_deref()
        .and_then(|root| fs::canonicalize(root).ok());
    let cwd = fs::canonicalize(&context.cwd).unwrap_or_else(|_| context.cwd.clone());
    let mut candidates = Vec::new();
    for directory in std::env::split_paths(path).take(PATH_ENTRY_LIMIT) {
        control.check()?;
        if !directory.is_absolute() {
            continue;
        }
        let canonical = match fs::canonicalize(&directory) {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                if spec.fail_on_path_permission_denied {
                    return Err(DiscoveryError::PermissionDenied);
                }
                continue;
            }
            Err(_) => continue,
        };
        if canonical == context.cwd
            || canonical == cwd
            || extension_root
                .as_ref()
                .is_some_and(|root| canonical.starts_with(root))
        {
            continue;
        }
        match directory_trust(&canonical) {
            Ok(()) => candidates.push(directory.join(spec.binary)),
            Err(DirectoryTrustError::PermissionDenied) if spec.fail_on_path_permission_denied => {
                return Err(DiscoveryError::PermissionDenied);
            }
            Err(_) => continue,
        }
    }
    Ok(candidates)
}

fn points_into_extension(candidate: &Path, context: &SearchContext) -> bool {
    context
        .extensions
        .as_deref()
        .and_then(|root| fs::canonicalize(root).ok())
        .zip(fs::canonicalize(candidate).ok())
        .is_some_and(|(root, path)| path.starts_with(root))
}

fn map_candidate_io(error: std::io::Error) -> DiscoveryError {
    match error.kind() {
        std::io::ErrorKind::NotFound => DiscoveryError::Missing,
        std::io::ErrorKind::PermissionDenied => DiscoveryError::PermissionDenied,
        _ => DiscoveryError::Internal,
    }
}

fn check_directory_trust(path: &Path) -> Result<(), DiscoveryError> {
    match directory_trust(path) {
        Ok(()) => Ok(()),
        Err(DirectoryTrustError::PermissionDenied) => Err(DiscoveryError::PermissionDenied),
        Err(DirectoryTrustError::Untrusted) => Err(DiscoveryError::UnsafeExecutable),
    }
}

fn validate_candidate(
    candidate: &Path,
    source: &'static str,
) -> Result<DiscoveredExecutable, DiscoveryError> {
    if !candidate.is_absolute() {
        return Err(DiscoveryError::UnsafeExecutable);
    }
    let canonical = fs::canonicalize(candidate).map_err(map_candidate_io)?;
    // Pin the executable on one open FD so metadata, Mach-O parsing, and
    // FileIdentity all describe the exact same inode without TOCTOU re-resolution.
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&canonical)
        .map_err(|error| {
            if error.raw_os_error() == Some(libc::ELOOP) {
                DiscoveryError::UnsafeExecutable
            } else {
                map_candidate_io(error)
            }
        })?;
    let metadata = file.metadata().map_err(map_candidate_io)?;
    if !metadata.is_file() {
        return Err(DiscoveryError::UnsupportedExecutable);
    }
    if metadata.permissions().mode() & 0o111 == 0 {
        return Err(DiscoveryError::PermissionDenied);
    }
    let uid = unsafe { libc::geteuid() };
    if !is_trusted_metadata(&metadata, uid) {
        return Err(DiscoveryError::UnsafeExecutable);
    }
    let parent = canonical.parent().ok_or(DiscoveryError::UnsafeExecutable)?;
    check_directory_trust(parent)?;
    let architectures = macho_architectures_from(&mut file).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            DiscoveryError::PermissionDenied
        } else {
            DiscoveryError::UnsupportedExecutable
        }
    })?;
    let architecture = current_architecture();
    if !architectures.contains(&architecture) {
        return Err(DiscoveryError::UnsupportedExecutable);
    }
    let file_identity = FileIdentity::from_metadata(&metadata);
    Ok(DiscoveredExecutable {
        path: canonical,
        source_path: candidate.to_path_buf(),
        source,
        architecture,
        version: None,
        file_identity,
        extension: None,
    })
}

fn map_ext_io(error: std::io::Error) -> DiscoveryError {
    match error.kind() {
        std::io::ErrorKind::NotFound => DiscoveryError::Missing,
        std::io::ErrorKind::PermissionDenied => DiscoveryError::PermissionDenied,
        _ => DiscoveryError::InvalidExtension,
    }
}

fn extension_candidate(
    spec: &ProviderSpec,
    context: &SearchContext,
    verifier: &dyn ExecutableVerifier,
    control: &DiscoveryControl,
) -> Result<Option<DiscoveredExecutable>, DiscoveryError> {
    let Some(root) = context.extensions.as_deref() else {
        return Ok(None);
    };
    let canonical_catalog = match fs::canonicalize(root) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(DiscoveryError::PermissionDenied);
        }
        Err(_) => return Err(DiscoveryError::InvalidExtension),
    };
    check_directory_trust(&canonical_catalog)?;
    let catalog_identity =
        FileIdentity::read(&canonical_catalog).ok_or(DiscoveryError::InvalidExtension)?;
    let (registry_bytes, registry_identity) = match read_extension_metadata(
        &canonical_catalog.join("extensions.json"),
        MAX_REGISTRY_BYTES,
    ) {
        Ok(doc) => doc,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(map_ext_io(e)),
    };
    let registry: Vec<serde_json::Value> =
        serde_json::from_slice(&registry_bytes).map_err(|_| DiscoveryError::InvalidExtension)?;
    let (obsolete, obsolete_identity) =
        match read_extension_metadata(&canonical_catalog.join(".obsolete"), MAX_REGISTRY_BYTES) {
            Ok((bytes, id)) => {
                let map: HashMap<String, bool> =
                    serde_json::from_slice(&bytes).map_err(|_| DiscoveryError::InvalidExtension)?;
                (map, Some(id))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (HashMap::new(), None),
            Err(e) => return Err(map_ext_io(e)),
        };
    if registry.len() > EXTENSION_ENTRY_LIMIT || obsolete.len() > EXTENSION_ENTRY_LIMIT {
        return Err(DiscoveryError::InvalidExtension);
    }
    let platform_suffix = if cfg!(target_arch = "x86_64") {
        "-darwin-x64"
    } else if cfg!(target_arch = "aarch64") {
        "-darwin-arm64"
    } else {
        return Err(DiscoveryError::Incompatible);
    };

    let mut versions = Vec::new();
    for entry in registry {
        control.check()?;
        if entry
            .get("identifier")
            .and_then(|v| v.get("id"))
            .and_then(serde_json::Value::as_str)
            .is_none_or(|id| !id.eq_ignore_ascii_case(spec.extension_id))
        {
            continue;
        }
        let version_text = entry
            .get("version")
            .and_then(serde_json::Value::as_str)
            .ok_or(DiscoveryError::InvalidExtension)?;
        let relative_location = entry
            .get("relativeLocation")
            .and_then(serde_json::Value::as_str)
            .ok_or(DiscoveryError::InvalidExtension)?;
        let relative = Path::new(relative_location);
        if !matches!(
            (relative.components().next(), relative.components().nth(1)),
            (Some(Component::Normal(_)), None)
        ) {
            return Err(DiscoveryError::InvalidExtension);
        }
        let Some(folder_version) = relative_location
            .strip_prefix(spec.extension_prefix)
            .and_then(|rest| rest.strip_suffix(platform_suffix))
        else {
            continue;
        };
        let version =
            semver::Version::parse(version_text).map_err(|_| DiscoveryError::InvalidExtension)?;
        if folder_version != version_text {
            continue;
        }
        versions.push((
            version,
            version_text.to_owned(),
            canonical_catalog.join(relative),
            relative_location.to_owned(),
        ));
    }

    if spec.require_single_active_version {
        versions.sort_by(|l, r| r.0.cmp(&l.0));
        if versions
            .first()
            .is_some_and(|c| obsolete.get(&c.3).copied().unwrap_or(false))
        {
            return Err(DiscoveryError::InvalidExtension);
        }
    }
    let mut active = versions
        .into_iter()
        .filter(|c| !obsolete.get(&c.3).copied().unwrap_or(false));
    let Some((_, version_text, directory, _)) = active.next() else {
        return Ok(None);
    };
    if active.next().is_some() {
        return Err(DiscoveryError::AmbiguousExtension);
    }

    control.check()?;
    let canonical_directory = fs::canonicalize(&directory).map_err(map_ext_io)?;
    if canonical_directory.parent() != Some(canonical_catalog.as_path())
        || directory_trust(&canonical_directory).is_err()
    {
        return Err(DiscoveryError::UnsafeExecutable);
    }
    let (manifest_bytes, manifest_identity) = read_extension_metadata(
        &canonical_directory.join("package.json"),
        MAX_MANIFEST_BYTES,
    )
    .map_err(map_ext_io)?;
    let manifest: serde_json::Value =
        serde_json::from_slice(&manifest_bytes).map_err(|_| DiscoveryError::InvalidExtension)?;
    if manifest.get("publisher").and_then(|v| v.as_str()) != Some(spec.extension_publisher)
        || manifest.get("name").and_then(|v| v.as_str()) != Some(spec.extension_name)
        || manifest.get("version").and_then(|v| v.as_str()) != Some(version_text.as_str())
    {
        return Err(DiscoveryError::InvalidExtension);
    }
    let executable = canonical_directory.join(spec.inner_binary);
    if !executable.is_file() {
        return Err(DiscoveryError::InvalidExtension);
    }
    let mut found = validate_candidate(&executable, "vscode-extension")?;
    if !found.path.starts_with(&canonical_directory) {
        return Err(DiscoveryError::InvalidExtension);
    }
    let extension_identity =
        FileIdentity::read(&canonical_directory).ok_or(DiscoveryError::InvalidExtension)?;
    found.version = Some(version_text);
    found.extension = Some(ExtensionPin {
        root: canonical_directory,
        identity: extension_identity,
        manifest_identity,
        catalog: canonical_catalog,
        catalog_identity,
        registry_identity,
        obsolete_identity,
    });
    verifier.verify_signature(spec, &found.path, control)?;
    verifier.verify_compatibility(spec, &found.path, control)?;
    Ok(Some(found))
}

#[cfg(debug_assertions)]
pub struct DiscoveryDiagnostic {
    pub source: &'static str,
    pub architecture: &'static str,
    pub version: Option<String>,
    pub discovery_ms: u128,
    pub cache_ms: u128,
    pub cache_reused: bool,
}

#[cfg(debug_assertions)]
async fn diagnose_cached(
    cache: &DiscoveryCache,
    spec: ProviderSpec,
    override_path: Option<String>,
    cancellation: CancellationToken,
) -> Result<DiscoveryDiagnostic, DiscoveryError> {
    let context = SearchContext::from_environment();
    let verifier = Arc::new(SystemVerifier {
        trace_timings: true,
        invocations: AtomicUsize::new(0),
    });
    let started = Instant::now();
    let first = cache
        .resolve(
            spec,
            override_path.clone(),
            cancellation.clone(),
            context.clone(),
            verifier.clone(),
            Instant::now(),
        )
        .await?;
    let discovery_ms = started.elapsed().as_millis();
    let invocations = verifier.invocations.load(Ordering::Relaxed);
    let cache_started = Instant::now();
    let second = cache
        .resolve(
            spec,
            override_path,
            cancellation,
            context,
            verifier.clone(),
            Instant::now(),
        )
        .await?;
    let cache_ms = cache_started.elapsed().as_millis();
    Ok(DiscoveryDiagnostic {
        source: first.source,
        architecture: first.architecture,
        version: first.version.clone(),
        discovery_ms,
        cache_ms,
        cache_reused: first == second
            && verifier.invocations.load(Ordering::Relaxed) == invocations,
    })
}

pub struct MacosClaudeDiscovery {
    override_path: Option<String>,
    cache: DiscoveryCache,
}

impl MacosClaudeDiscovery {
    pub fn new(override_path: Option<String>) -> Self {
        Self {
            override_path,
            cache: DiscoveryCache::default(),
        }
    }

    pub async fn resolve(
        &self,
        cancellation: CancellationToken,
    ) -> Result<PathBuf, DiscoveryError> {
        self.cache
            .resolve_system(CLAUDE_SPEC, self.override_path.clone(), cancellation)
            .await
            .map(|found| found.path)
    }

    #[cfg(debug_assertions)]
    pub async fn diagnose(
        &self,
        cancellation: CancellationToken,
    ) -> Result<DiscoveryDiagnostic, DiscoveryError> {
        diagnose_cached(
            &self.cache,
            CLAUDE_SPEC,
            self.override_path.clone(),
            cancellation,
        )
        .await
    }
}

pub struct MacosCodexRateLimitProvider {
    override_path: Option<String>,
    cache: DiscoveryCache,
}

impl MacosCodexRateLimitProvider {
    pub fn new(override_path: Option<String>) -> Self {
        Self {
            override_path,
            cache: DiscoveryCache::default(),
        }
    }

    #[cfg(debug_assertions)]
    pub async fn discover_only(
        &self,
        cancellation: CancellationToken,
    ) -> Result<(&'static str, &'static str), DiscoveryError> {
        let diag = diagnose_cached(
            &self.cache,
            CODEX_SPEC,
            self.override_path.clone(),
            cancellation,
        )
        .await?;
        eprintln!(
            "CODEX_QA_DISCOVERY: selected source={} architecture={} discovery_ms={} cache_reused={} cache_ms={}",
            diag.source, diag.architecture, diag.discovery_ms, diag.cache_reused, diag.cache_ms,
        );
        Ok((diag.source, diag.architecture))
    }
}

impl RateLimitProvider for MacosCodexRateLimitProvider {
    fn id(&self) -> &'static str {
        "codex"
    }

    async fn read_rate_limits(
        &self,
        cancellation: CancellationToken,
    ) -> Result<Vec<RateLimitSnapshot>, ProviderError> {
        let executable = self
            .cache
            .resolve_system(CODEX_SPEC, self.override_path.clone(), cancellation.clone())
            .await
            .map_err(DiscoveryError::codex_provider_error)?;
        CodexAppServerClient::new(CodexClientConfig {
            executable: executable.path.to_string_lossy().into_owned(),
            ..CodexClientConfig::default()
        })
        .read_rate_limits(cancellation)
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockVerifier {
        sig_ok: bool,
        compat_ok: bool,
        sig_calls: AtomicUsize,
        compat_calls: AtomicUsize,
        /// Runs inside each compatibility check with its number (from 1), to
        /// change the fixture while discovery is in progress.
        during_compat: Box<dyn Fn(usize) + Send + Sync>,
    }

    impl MockVerifier {
        fn ok() -> Arc<Self> {
            Arc::new(Self {
                sig_ok: true,
                compat_ok: true,
                sig_calls: AtomicUsize::new(0),
                compat_calls: AtomicUsize::new(0),
                during_compat: Box::new(|_| {}),
            })
        }

        fn during_compat(hook: impl Fn(usize) + Send + Sync + 'static) -> Arc<Self> {
            Arc::new(Self {
                sig_ok: true,
                compat_ok: true,
                sig_calls: AtomicUsize::new(0),
                compat_calls: AtomicUsize::new(0),
                during_compat: Box::new(hook),
            })
        }
    }

    impl ExecutableVerifier for MockVerifier {
        fn verify_signature(
            &self,
            _spec: &ProviderSpec,
            _executable: &Path,
            _control: &DiscoveryControl,
        ) -> Result<(), DiscoveryError> {
            self.sig_calls.fetch_add(1, Ordering::Relaxed);
            self.sig_ok
                .then_some(())
                .ok_or(DiscoveryError::InvalidSignature)
        }
        fn verify_compatibility(
            &self,
            _spec: &ProviderSpec,
            _executable: &Path,
            _control: &DiscoveryControl,
        ) -> Result<(), DiscoveryError> {
            let call = self.compat_calls.fetch_add(1, Ordering::Relaxed) + 1;
            (self.during_compat)(call);
            self.compat_ok
                .then_some(())
                .ok_or(DiscoveryError::Incompatible)
        }
    }

    fn make_macho(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
            fs::set_permissions(parent, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let cpu: i32 = if cfg!(target_arch = "x86_64") {
            0x01000007
        } else {
            0x0100000c
        };
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0xfeedfacfu32.to_le_bytes());
        bytes.extend_from_slice(&cpu.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 24]);
        fs::write(path, bytes).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn control() -> DiscoveryControl {
        DiscoveryControl {
            cancellation: CancellationToken::new(),
            deadline: Instant::now() + Duration::from_secs(30),
        }
    }

    #[test]
    fn signature_requirements_bind_vendor_team_ids_and_claude_identifier() {
        let claude = signature_requirement(&CLAUDE_SPEC);
        assert!(claude.contains("anchor apple generic"));
        assert!(claude.contains("identifier \"com.anthropic.claude-code\""));
        assert!(claude.contains("Q6L2SF6YDW"));
        let codex = signature_requirement(&CODEX_SPEC);
        assert!(codex.contains("anchor apple generic"));
        assert!(codex.contains("2DC432GLL2"));
        assert!(!codex.contains("identifier"));
    }

    #[test]
    fn claude_probe_environment_is_isolated_and_never_runs_usage() {
        let temp = tempfile::tempdir().unwrap();
        let env = claude_probe_env(temp.path());
        for key in [
            "HOME",
            "CLAUDE_CONFIG_DIR",
            "XDG_CONFIG_HOME",
            "TMPDIR",
            "DISABLE_AUTOUPDATER",
            "PATH",
        ] {
            assert!(env.iter().any(|(k, _)| k == key), "missing {key}");
        }
        let path_val = env.iter().find(|(k, _)| k == "PATH").unwrap();
        assert_eq!(path_val.1, "/usr/bin:/bin:/usr/sbin:/sbin");
    }

    #[test]
    fn invalid_relative_or_missing_override_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let ctx = SearchContext {
            home: Some(temp.path().to_path_buf()),
            path: None,
            extensions: None,
            cwd: temp.path().to_path_buf(),
        };
        let v = MockVerifier::ok();
        for bad in ["", "relative/claude", "/nonexistent/aum-missing-cli"] {
            assert_eq!(
                discover_with(&CLAUDE_SPEC, Some(bad), &ctx, v.as_ref(), &control()).unwrap_err(),
                DiscoveryError::InvalidOverride
            );
            assert_eq!(
                discover_with(&CODEX_SPEC, Some(bad), &ctx, v.as_ref(), &control()).unwrap_err(),
                DiscoveryError::InvalidOverride
            );
        }
    }

    #[test]
    fn extension_override_enforces_codesign_for_both_providers() {
        let temp = tempfile::tempdir().unwrap();
        let ext_root = temp.path().join(".vscode/extensions");
        let suffix = if cfg!(target_arch = "x86_64") {
            "darwin-x64"
        } else {
            "darwin-arm64"
        };
        let rel = format!("openai.chatgpt-1.0.0-{suffix}");
        let ext_dir = ext_root.join(&rel);
        let exe = ext_dir.join(CODEX_SPEC.inner_binary);
        make_macho(&exe);
        fs::write(
            ext_dir.join("package.json"),
            r#"{"publisher":"openai","name":"chatgpt","version":"1.0.0"}"#,
        )
        .unwrap();
        fs::write(
            ext_root.join("extensions.json"),
            format!(
                r#"[{{"identifier":{{"id":"openai.chatgpt"}},"version":"1.0.0","relativeLocation":"{rel}"}}]"#
            ),
        )
        .unwrap();
        let ctx = SearchContext {
            home: Some(temp.path().to_path_buf()),
            path: None,
            extensions: Some(ext_root),
            cwd: temp.path().to_path_buf(),
        };
        let bad_sig = Arc::new(MockVerifier {
            sig_ok: false,
            compat_ok: true,
            sig_calls: AtomicUsize::new(0),
            compat_calls: AtomicUsize::new(0),
            during_compat: Box::new(|_| {}),
        });
        assert_eq!(
            discover_with(
                &CODEX_SPEC,
                Some(&exe.to_string_lossy()),
                &ctx,
                bad_sig.as_ref(),
                &control()
            )
            .unwrap_err(),
            DiscoveryError::InvalidSignature
        );
        assert_eq!(bad_sig.sig_calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn path_discovery_skips_relative_cwd_and_world_writable_dirs() {
        let temp = tempfile::tempdir().unwrap();
        let good_dir = temp.path().join("good");
        let bad_dir = temp.path().join("bad");
        make_macho(&good_dir.join("claude"));
        make_macho(&bad_dir.join("claude"));
        fs::set_permissions(&bad_dir, fs::Permissions::from_mode(0o777)).unwrap();
        let ctx = SearchContext {
            home: Some(temp.path().join("home")),
            path: Some(
                std::env::join_paths([
                    ".",
                    "",
                    "rel",
                    bad_dir.to_str().unwrap(),
                    good_dir.to_str().unwrap(),
                ])
                .unwrap(),
            ),
            extensions: None,
            cwd: temp.path().to_path_buf(),
        };
        let found = discover_with(
            &CLAUDE_SPEC,
            None,
            &ctx,
            MockVerifier::ok().as_ref(),
            &control(),
        )
        .unwrap();
        assert_eq!(found.source, "path");
        assert_eq!(
            found.path,
            fs::canonicalize(good_dir.join("claude")).unwrap()
        );
    }

    #[tokio::test]
    async fn cache_reuses_valid_entry_and_invalidates_on_file_change() {
        let temp = tempfile::tempdir().unwrap();
        let exe = temp.path().join("bin/codex");
        make_macho(&exe);
        let ctx = SearchContext {
            home: None,
            path: None,
            extensions: None,
            cwd: temp.path().to_path_buf(),
        };
        let cache = DiscoveryCache::default();
        let v = MockVerifier::ok();
        let first = cache
            .resolve(
                CODEX_SPEC,
                Some(exe.to_string_lossy().into_owned()),
                CancellationToken::new(),
                ctx.clone(),
                v.clone(),
                Instant::now(),
            )
            .await
            .unwrap();
        let second = cache
            .resolve(
                CODEX_SPEC,
                Some(exe.to_string_lossy().into_owned()),
                CancellationToken::new(),
                ctx.clone(),
                v.clone(),
                Instant::now(),
            )
            .await
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(v.compat_calls.load(Ordering::Relaxed), 1);

        // Mutating the executable invalidates the cache on the next resolve.
        fs::write(&exe, b"changed").unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            cache
                .resolve(
                    CODEX_SPEC,
                    Some(exe.to_string_lossy().into_owned()),
                    CancellationToken::new(),
                    ctx,
                    v,
                    Instant::now(),
                )
                .await
                .unwrap_err(),
            DiscoveryError::UnsupportedExecutable
        );
    }

    #[tokio::test]
    async fn extension_pin_invalidates_cache_and_rejects_escape_or_non_executable() {
        let temp = tempfile::tempdir().unwrap();
        let ext_root = temp.path().join(".vscode/extensions");
        let suffix = if cfg!(target_arch = "x86_64") {
            "darwin-x64"
        } else {
            "darwin-arm64"
        };
        let rel = format!("openai.chatgpt-1.0.0-{suffix}");
        let ext_dir = ext_root.join(&rel);
        let exe = ext_dir.join(CODEX_SPEC.inner_binary);
        let manifest = ext_dir.join("package.json");
        let registry = ext_root.join("extensions.json");
        make_macho(&exe);
        fs::write(
            &manifest,
            r#"{"publisher":"openai","name":"chatgpt","version":"1.0.0"}"#,
        )
        .unwrap();
        fs::write(
            &registry,
            format!(
                r#"[{{"identifier":{{"id":"openai.chatgpt"}},"version":"1.0.0","relativeLocation":"{rel}"}}]"#
            ),
        )
        .unwrap();
        let ctx = SearchContext {
            home: Some(temp.path().to_path_buf()),
            path: None,
            extensions: Some(ext_root.clone()),
            cwd: temp.path().to_path_buf(),
        };
        let cache = DiscoveryCache::default();
        let v = MockVerifier::ok();
        let first = cache
            .resolve(
                CODEX_SPEC,
                None,
                CancellationToken::new(),
                ctx.clone(),
                v.clone(),
                Instant::now(),
            )
            .await
            .unwrap();
        assert!(first.extension.is_some());
        assert_eq!(v.sig_calls.load(Ordering::Relaxed), 1);

        // Mutating package.json invalidates the pinned extension entry.
        fs::write(
            &manifest,
            r#"{"publisher":"other","name":"chatgpt","version":"1.0.0"}"#,
        )
        .unwrap();
        assert_eq!(
            cache
                .resolve(
                    CODEX_SPEC,
                    None,
                    CancellationToken::new(),
                    ctx.clone(),
                    v.clone(),
                    Instant::now(),
                )
                .await
                .unwrap_err(),
            DiscoveryError::InvalidExtension
        );

        // Restore manifest, mutate extensions.json to verify registry pin invalidation.
        fs::write(
            &manifest,
            r#"{"publisher":"openai","name":"chatgpt","version":"1.0.0"}"#,
        )
        .unwrap();
        let fresh = DiscoveryCache::default();
        fresh
            .resolve(
                CODEX_SPEC,
                None,
                CancellationToken::new(),
                ctx.clone(),
                v.clone(),
                Instant::now(),
            )
            .await
            .unwrap();
        fs::write(&registry, b"[]").unwrap();
        assert_eq!(
            fresh
                .resolve(
                    CODEX_SPEC,
                    None,
                    CancellationToken::new(),
                    ctx.clone(),
                    v.clone(),
                    Instant::now(),
                )
                .await
                .unwrap_err(),
            DiscoveryError::Missing
        );

        // Restore registry, test non-executable rejection and symlink escape rejection.
        fs::write(
            &registry,
            format!(
                r#"[{{"identifier":{{"id":"openai.chatgpt"}},"version":"1.0.0","relativeLocation":"{rel}"}}]"#
            ),
        )
        .unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            discover_with(&CODEX_SPEC, None, &ctx, v.as_ref(), &control()).unwrap_err(),
            DiscoveryError::PermissionDenied
        );
        let outside = temp.path().join("outside/codex");
        make_macho(&outside);
        fs::remove_file(&exe).unwrap();
        std::os::unix::fs::symlink(&outside, &exe).unwrap();
        assert_eq!(
            discover_with(&CODEX_SPEC, None, &ctx, v.as_ref(), &control()).unwrap_err(),
            DiscoveryError::InvalidExtension
        );
    }

    /// The v0.6.2 post-reboot layout: one registered Claude extension and an
    /// older, unregistered folder that VS Code is about to delete.
    struct ClaudeCatalog {
        _temp: tempfile::TempDir,
        root: PathBuf,
        selected: String,
        stale: PathBuf,
        context: SearchContext,
    }

    fn claude_catalog() -> ClaudeCatalog {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(".vscode/extensions");
        let suffix = if cfg!(target_arch = "x86_64") {
            "darwin-x64"
        } else {
            "darwin-arm64"
        };
        let selected = format!("anthropic.claude-code-2.1.358-{suffix}");
        make_macho(&root.join(&selected).join(CLAUDE_SPEC.inner_binary));
        fs::write(
            root.join(&selected).join("package.json"),
            r#"{"publisher":"Anthropic","name":"claude-code","version":"2.1.358"}"#,
        )
        .unwrap();
        fs::write(
            root.join("extensions.json"),
            format!(
                r#"[{{"identifier":{{"id":"anthropic.claude-code"}},"version":"2.1.358","relativeLocation":"{selected}"}}]"#
            ),
        )
        .unwrap();
        let stale = root.join(format!("anthropic.claude-code-2.1.357-{suffix}"));
        fs::create_dir(&stale).unwrap();
        let context = SearchContext {
            home: Some(temp.path().join("home")),
            path: None,
            extensions: Some(root.clone()),
            cwd: temp.path().to_path_buf(),
        };
        ClaudeCatalog {
            _temp: temp,
            root,
            selected,
            stale,
            context,
        }
    }

    async fn resolve_claude(
        catalog: &ClaudeCatalog,
        verifier: Arc<MockVerifier>,
    ) -> Result<DiscoveredExecutable, DiscoveryError> {
        DiscoveryCache::default()
            .resolve(
                CLAUDE_SPEC,
                None,
                CancellationToken::new(),
                catalog.context.clone(),
                verifier,
                Instant::now(),
            )
            .await
    }

    #[tokio::test]
    async fn stale_version_removed_during_discovery_is_verified_again() {
        let catalog = claude_catalog();
        let (stale, obsolete) = (catalog.stale.clone(), catalog.root.join(".obsolete"));
        let v = MockVerifier::during_compat(move |call| {
            if call == 1 {
                fs::remove_dir(&stale).unwrap();
                fs::write(&obsolete, "{}").unwrap();
            }
        });
        let found = resolve_claude(&catalog, v.clone()).await.unwrap();
        assert_eq!(found.version.as_deref(), Some("2.1.358"));
        assert_eq!(v.sig_calls.load(Ordering::Relaxed), 2);
        assert_eq!(v.compat_calls.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn selected_version_marked_obsolete_during_discovery_is_rejected() {
        let catalog = claude_catalog();
        let obsolete = catalog.root.join(".obsolete");
        let marked = format!(r#"{{"{}":true}}"#, catalog.selected);
        let v = MockVerifier::during_compat(move |call| {
            if call == 1 {
                fs::write(&obsolete, &marked).unwrap();
            }
        });
        assert_eq!(
            resolve_claude(&catalog, v.clone()).await.unwrap_err(),
            DiscoveryError::InvalidExtension
        );
        assert_eq!(v.compat_calls.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn binary_replaced_during_discovery_is_rejected_without_retry() {
        // Alone, and together with the cleanup that would otherwise retry.
        for with_cleanup in [false, true] {
            let catalog = claude_catalog();
            let binary = catalog
                .root
                .join(&catalog.selected)
                .join(CLAUDE_SPEC.inner_binary);
            let stale = catalog.stale.clone();
            let v = MockVerifier::during_compat(move |call| {
                if call == 1 {
                    let replacement = binary.with_extension("new");
                    make_macho(&replacement);
                    fs::rename(&replacement, &binary).unwrap();
                    if with_cleanup {
                        fs::remove_dir(&stale).unwrap();
                    }
                }
            });
            assert_eq!(
                resolve_claude(&catalog, v.clone()).await.unwrap_err(),
                DiscoveryError::UnsafeExecutable
            );
            assert_eq!(v.compat_calls.load(Ordering::Relaxed), 1);
        }
    }

    #[tokio::test]
    async fn catalog_changed_again_during_the_retry_is_rejected() {
        let catalog = claude_catalog();
        let root = catalog.root.clone();
        let v = MockVerifier::during_compat(move |call| {
            fs::create_dir(root.join(format!("unrelated-{call}"))).unwrap();
        });
        assert_eq!(
            resolve_claude(&catalog, v.clone()).await.unwrap_err(),
            DiscoveryError::UnsafeExecutable
        );
        assert_eq!(v.sig_calls.load(Ordering::Relaxed), 2);
        assert_eq!(v.compat_calls.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn catalog_permission_change_during_discovery_is_not_retried() {
        let catalog = claude_catalog();
        let root = catalog.root.clone();
        let v = MockVerifier::during_compat(move |_| {
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        });
        assert_eq!(
            resolve_claude(&catalog, v.clone()).await.unwrap_err(),
            DiscoveryError::UnsafeExecutable
        );
        assert_eq!(v.compat_calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn cancellation_or_deadline_during_verification_prevents_the_retry() {
        for cancel in [true, false] {
            let catalog = claude_catalog();
            let mut control = control();
            if !cancel {
                control.deadline = Instant::now() + Duration::from_millis(500);
            }
            let (token, deadline) = (control.cancellation.clone(), control.deadline);
            let stale = catalog.stale.clone();
            let v = MockVerifier::during_compat(move |_| {
                fs::remove_dir(&stale).unwrap();
                if cancel {
                    token.cancel();
                } else {
                    std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                }
            });
            let expected = if cancel {
                DiscoveryError::Cancelled
            } else {
                DiscoveryError::Timeout
            };
            assert_eq!(
                discover_stable(&CLAUDE_SPEC, None, &catalog.context, v.as_ref(), &control)
                    .unwrap_err(),
                expected
            );
            assert_eq!(v.compat_calls.load(Ordering::Relaxed), 1);
        }
    }

    #[tokio::test]
    async fn codex_provider_fails_closed_on_invalid_override() {
        let provider = MacosCodexRateLimitProvider::new(Some("relative/codex".to_owned()));
        let err = provider
            .read_rate_limits(CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(err.code, "codex_stale_override");
    }
}
