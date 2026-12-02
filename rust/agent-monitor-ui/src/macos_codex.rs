//! Secure Codex discovery for macOS GUI launches. Filesystem work and all
//! verifier processes run on the existing provider worker's blocking pool.
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_usage_monitor_core::{
    CodexAppServerClient, CodexClientConfig, ProviderError, RateLimitProvider, RateLimitSnapshot,
};
use tokio_util::sync::CancellationToken;

const OPENAI_TEAM_ID: &str = "2DC432GLL2";
const EXTENSION_PUBLISHER: &str = "openai";
const EXTENSION_NAME: &str = "chatgpt";
const DISCOVERY_DEADLINE: Duration = Duration::from_secs(30);
const DISCOVERY_CLEANUP_GRACE: Duration = Duration::from_secs(2);
const FAILURE_RETRY_DELAY: Duration = Duration::from_secs(30);
const CODESIGN_DEADLINE: Duration = Duration::from_secs(20);
const COMPATIBILITY_DEADLINE: Duration = Duration::from_secs(5);
const PATH_ENTRY_LIMIT: usize = 128;
const EXTENSION_ENTRY_LIMIT: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DiscoveryError {
    pub code: &'static str,
    pub message: &'static str,
}

impl From<DiscoveryError> for ProviderError {
    fn from(error: DiscoveryError) -> Self {
        Self {
            code: error.code.to_owned(),
            message: error.message.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileIdentity {
    device: u64,
    inode: u64,
    size: u64,
    modified_seconds: i64,
    modified_nanoseconds: i64,
    mode: u32,
}

impl FileIdentity {
    fn read(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;
        Some(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.len(),
            modified_seconds: metadata.mtime(),
            modified_nanoseconds: metadata.mtime_nsec(),
            mode: metadata.mode(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiscoveredExecutable {
    path: PathBuf,
    source_path: PathBuf,
    source: &'static str,
    architecture: &'static str,
    file_identity: FileIdentity,
    extension_root: Option<PathBuf>,
    extension_identity: Option<FileIdentity>,
    extension_manifest_identity: Option<FileIdentity>,
    extension_catalog_root: Option<PathBuf>,
    extension_catalog_identity: Option<FileIdentity>,
}

impl DiscoveredExecutable {
    fn still_current(&self) -> bool {
        fs::canonicalize(&self.source_path).ok().as_deref() == Some(self.path.as_path())
            && FileIdentity::read(&self.path).as_ref() == Some(&self.file_identity)
            && match (&self.extension_root, &self.extension_identity) {
                (Some(root), Some(identity)) => FileIdentity::read(root).as_ref() == Some(identity),
                (None, None) => true,
                _ => false,
            }
            && match (&self.extension_root, &self.extension_manifest_identity) {
                (Some(root), Some(identity)) => {
                    FileIdentity::read(&root.join("package.json")).as_ref() == Some(identity)
                }
                (None, None) => true,
                _ => false,
            }
            && match (
                &self.extension_catalog_root,
                &self.extension_catalog_identity,
            ) {
                (Some(root), Some(identity)) => FileIdentity::read(root).as_ref() == Some(identity),
                (None, None) => true,
                _ => false,
            }
    }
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
            extensions: home.as_ref().map(|home| home.join(".vscode/extensions")),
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
            Err(error("codex_cancelled", "Codex discovery was cancelled."))
        } else if Instant::now() >= self.deadline {
            Err(error(
                "codex_discovery_timeout",
                "Codex discovery timed out.",
            ))
        } else {
            Ok(())
        }
    }
}

trait ExecutableVerifier: Send + Sync + 'static {
    fn verify_signature(
        &self,
        executable: &Path,
        control: &DiscoveryControl,
    ) -> Result<(), DiscoveryError>;
    fn supports_app_server(
        &self,
        executable: &Path,
        control: &DiscoveryControl,
    ) -> Result<(), DiscoveryError>;
}

struct SystemExecutableVerifier;
impl ExecutableVerifier for SystemExecutableVerifier {
    fn verify_signature(
        &self,
        executable: &Path,
        control: &DiscoveryControl,
    ) -> Result<(), DiscoveryError> {
        let requirement = openai_signature_requirement();
        let args = signature_arguments(executable, &requirement);
        let valid = run_bounded_command(
            Path::new("/usr/bin/codesign"),
            &args,
            control,
            CODESIGN_DEADLINE,
        )
        .map_err(|failure| match failure.code {
            "codex_verification_timeout" | "codex_discovery_timeout" | "codex_cancelled" => failure,
            _ => error(
                "codex_signature_invalid",
                "Official Codex executable signature or vendor identity is invalid.",
            ),
        })?;
        if valid.success() {
            Ok(())
        } else {
            Err(error(
                "codex_signature_invalid",
                "Official Codex executable signature or vendor identity is invalid.",
            ))
        }
    }

    fn supports_app_server(
        &self,
        executable: &Path,
        control: &DiscoveryControl,
    ) -> Result<(), DiscoveryError> {
        let args = [OsString::from("app-server"), OsString::from("--help")];
        match run_bounded_command(executable, &args, control, COMPATIBILITY_DEADLINE) {
            Ok(status) if status.success() => Ok(()),
            Ok(_) => Err(error(
                "codex_protocol_incompatible",
                "Codex CLI does not provide the required app-server command.",
            )),
            Err(failure) if failure.code == "codex_verification_timeout" => Err(error(
                "codex_protocol_incompatible",
                "Codex app-server availability check timed out.",
            )),
            Err(failure) => Err(failure),
        }
    }
}

/// Codesign evaluates this Apple designated requirement during strict
/// verification; the chain anchor and OpenAI Team ID are both enforced.
fn openai_signature_requirement() -> String {
    format!("anchor apple generic and certificate leaf[subject.OU] = \"{OPENAI_TEAM_ID}\"")
}

fn signature_arguments(executable: &Path, requirement: &str) -> Vec<OsString> {
    vec![
        OsString::from("--verify"),
        OsString::from("--strict"),
        OsString::from("--all-architectures"),
        OsString::from(format!("-R={requirement}")),
        executable.as_os_str().to_owned(),
    ]
}

/// Runs a verifier in its own process group. The leader is observed with
/// WNOWAIT so its PID stays reserved while the group (including descendants)
/// is terminated, then the direct child is reaped.
fn run_bounded_command(
    program: &Path,
    args: &[OsString],
    control: &DiscoveryControl,
    command_deadline: Duration,
) -> Result<ExitStatus, DiscoveryError> {
    control.check()?;
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = command.spawn().map_err(|_| {
        error(
            "codex_verification_failed",
            "Codex executable verification could not start.",
        )
    })?;
    let pid = child.id();
    let deadline = Instant::now()
        .checked_add(command_deadline)
        .unwrap_or(control.deadline)
        .min(control.deadline);
    loop {
        if child_has_exited_unreaped(pid).map_err(|_| {
            terminate_verifier_group(&mut child, pid);
            error(
                "codex_verification_failed",
                "Verifier process state is unavailable.",
            )
        })? {
            // SAFETY: the exited direct child is deliberately unreaped, which
            // reserves its PID and its dedicated process-group identity.
            unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) };
            return child.wait().map_err(|_| {
                error(
                    "codex_verification_failed",
                    "Verifier process could not be reaped.",
                )
            });
        }
        if control.cancellation.is_cancelled() {
            terminate_verifier_group(&mut child, pid);
            return Err(error("codex_cancelled", "Codex discovery was cancelled."));
        }
        if Instant::now() >= deadline {
            terminate_verifier_group(&mut child, pid);
            return Err(if Instant::now() >= control.deadline {
                error("codex_discovery_timeout", "Codex discovery timed out.")
            } else {
                error(
                    "codex_verification_timeout",
                    "Codex executable verification timed out.",
                )
            });
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn child_has_exited_unreaped(pid: u32) -> std::io::Result<bool> {
    loop {
        // SAFETY: waitid observes this process's child without reaping it.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                pid,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result == 0 {
            // SAFETY: waitid initialized the siginfo value.
            return Ok(unsafe { info.si_pid() } != 0);
        }
        let failure = std::io::Error::last_os_error();
        if failure.kind() != std::io::ErrorKind::Interrupted {
            return Err(failure);
        }
    }
}

fn terminate_verifier_group(child: &mut std::process::Child, pid: u32) {
    // SAFETY: this child was spawned with process_group(0), and no wait has
    // reaped its leader, so the negative PID still names its dedicated group.
    let result = unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) };
    if result != 0 {
        let failure = std::io::Error::last_os_error();
        if failure.raw_os_error() != Some(libc::ESRCH) {
            let _ = child.kill();
        }
    }
    let _ = child.wait();
}

struct CacheState {
    executable: Option<DiscoveredExecutable>,
    failure: Option<DiscoveryError>,
    retry_at: Option<Instant>,
}

impl Default for CacheState {
    fn default() -> Self {
        Self {
            executable: None,
            failure: None,
            retry_at: None,
        }
    }
}

#[derive(Default)]
struct DiscoveryCache {
    state: Mutex<CacheState>,
}

impl DiscoveryCache {
    async fn resolve(
        &self,
        override_path: Option<String>,
        cancellation: CancellationToken,
    ) -> Result<DiscoveredExecutable, DiscoveryError> {
        self.resolve_using(
            override_path,
            cancellation,
            SearchContext::from_environment(),
            Arc::new(SystemExecutableVerifier),
            Instant::now(),
        )
        .await
    }

    async fn resolve_using(
        &self,
        override_path: Option<String>,
        cancellation: CancellationToken,
        context: SearchContext,
        verifier: Arc<dyn ExecutableVerifier>,
        now: Instant,
    ) -> Result<DiscoveredExecutable, DiscoveryError> {
        if cancellation.is_cancelled() {
            return Err(error("codex_cancelled", "Codex discovery was cancelled."));
        }
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(executable) = &state.executable {
                if executable.still_current() {
                    return Ok(executable.clone());
                }
                state.executable = None;
                state.failure = None;
                state.retry_at = None;
            }
            if let (Some(failure), Some(retry_at)) = (state.failure, state.retry_at) {
                if now < retry_at {
                    return Err(failure);
                }
            }
        }

        let discovery_cancellation = CancellationToken::new();
        let control = DiscoveryControl {
            cancellation: discovery_cancellation.clone(),
            deadline: Instant::now() + DISCOVERY_DEADLINE,
        };
        let task = tokio::task::spawn_blocking(move || {
            discover_with(
                override_path.as_deref(),
                &context,
                verifier.as_ref(),
                &control,
            )
        });
        tokio::pin!(task);
        let result = tokio::select! {
            _ = cancellation.cancelled() => {
                discovery_cancellation.cancel();
                let _ = tokio::time::timeout(DISCOVERY_CLEANUP_GRACE, &mut task).await;
                return Err(error("codex_cancelled", "Codex discovery was cancelled."));
            }
            result = tokio::time::timeout(DISCOVERY_DEADLINE + DISCOVERY_CLEANUP_GRACE, &mut task) => {
                match result {
                    Ok(Ok(result)) => result,
                    Ok(Err(_)) => Err(error("codex_discovery_failed", "Codex discovery failed.")),
                    Err(_) => {
                        discovery_cancellation.cancel();
                        let _ = tokio::time::timeout(DISCOVERY_CLEANUP_GRACE, &mut task).await;
                        Err(error("codex_discovery_timeout", "Codex discovery timed out."))
                    }
                }
            }
        };

        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match result {
            Ok(executable) => {
                state.executable = Some(executable.clone());
                state.failure = None;
                state.retry_at = None;
                Ok(executable)
            }
            Err(failure) => {
                if failure.code != "codex_cancelled" {
                    state.executable = None;
                    state.failure = Some(failure);
                    state.retry_at = Some(Instant::now() + FAILURE_RETRY_DELAY);
                }
                Err(failure)
            }
        }
    }
}

pub(super) struct MacosCodexRateLimitProvider {
    override_path: Option<String>,
    cache: Arc<DiscoveryCache>,
}

impl MacosCodexRateLimitProvider {
    pub(super) fn new(override_path: Option<String>) -> Self {
        Self {
            override_path,
            cache: Arc::new(DiscoveryCache::default()),
        }
    }

    #[cfg(debug_assertions)]
    pub(super) async fn discover_only(
        &self,
        cancellation: CancellationToken,
    ) -> Result<(&'static str, &'static str), DiscoveryError> {
        self.cache
            .resolve(self.override_path.clone(), cancellation)
            .await
            .map(|found| (found.source, found.architecture))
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
            .resolve(self.override_path.clone(), cancellation.clone())
            .await?;
        CodexAppServerClient::new(CodexClientConfig {
            executable: executable.path.to_string_lossy().into_owned(),
            ..CodexClientConfig::default()
        })
        .read_rate_limits(cancellation)
        .await
    }
}

fn discover_with(
    override_path: Option<&str>,
    context: &SearchContext,
    verifier: &dyn ExecutableVerifier,
    control: &DiscoveryControl,
) -> Result<DiscoveredExecutable, DiscoveryError> {
    control.check()?;
    if let Some(value) = override_path {
        if value.is_empty() || !Path::new(value).is_absolute() {
            return Err(error(
                "codex_stale_override",
                "The configured Codex CLI path is invalid.",
            ));
        }
        let found =
            validate_candidate(Path::new(value), "override", None, control).map_err(|failure| {
                match failure.code {
                    "codex_unavailable" => error(
                        "codex_stale_override",
                        "The configured Codex CLI path is missing.",
                    ),
                    _ => failure,
                }
            })?;
        verifier.supports_app_server(&found.path, control)?;
        return Ok(found);
    }

    let mut last_failure = None;
    for candidate in standalone_candidates(context) {
        control.check()?;
        if candidate.exists() {
            if points_into_extension(&candidate, context) {
                continue;
            }
            match validate_candidate(&candidate, "standalone", None, control) {
                Ok(found) => match verifier.supports_app_server(&found.path, control) {
                    Ok(()) => return Ok(found),
                    Err(failure) => last_failure = Some(failure),
                },
                Err(failure) => last_failure = Some(failure),
            }
        }
    }

    for candidate in trusted_path_candidates(context, control)? {
        control.check()?;
        if points_into_extension(&candidate, context) {
            continue;
        }
        match validate_candidate(&candidate, "path", None, control) {
            Ok(found) => match verifier.supports_app_server(&found.path, control) {
                Ok(()) => return Ok(found),
                Err(failure) => last_failure = Some(failure),
            },
            Err(failure) => last_failure = Some(failure),
        }
    }

    if let Some(root) = &context.extensions {
        if let Some(found) = extension_candidate(root, verifier, control)? {
            return Ok(found);
        }
    }
    Err(last_failure.unwrap_or(error(
        "codex_unavailable",
        "Codex CLI was not found in supported locations.",
    )))
}

fn points_into_extension(candidate: &Path, context: &SearchContext) -> bool {
    let Some(root) = context.extensions.as_deref() else {
        return false;
    };
    fs::canonicalize(root)
        .ok()
        .zip(fs::canonicalize(candidate).ok())
        .is_some_and(|(root, path)| path.starts_with(root))
}

fn standalone_candidates(context: &SearchContext) -> Vec<PathBuf> {
    let mut paths = vec![
        PathBuf::from("/opt/local/bin/codex"),
        PathBuf::from("/opt/homebrew/bin/codex"),
        PathBuf::from("/usr/local/bin/codex"),
    ];
    if let Some(home) = &context.home {
        paths.extend([
            home.join(".local/bin/codex"),
            home.join(".npm/bin/codex"),
            home.join(".npm-global/bin/codex"),
            home.join(".volta/bin/codex"),
            home.join(".bun/bin/codex"),
        ]);
    }
    paths
}

fn trusted_path_candidates(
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
    let mut result = Vec::new();
    for directory in std::env::split_paths(path).take(PATH_ENTRY_LIMIT) {
        control.check()?;
        if !directory.is_absolute() || directory.as_os_str().is_empty() {
            continue;
        }
        let canonical = fs::canonicalize(&directory).unwrap_or_default();
        if canonical.as_os_str().is_empty()
            || canonical == context.cwd
            || canonical == cwd
            || extension_root
                .as_ref()
                .is_some_and(|root| canonical.starts_with(root))
            || !trusted_directory(&canonical)
        {
            continue;
        }
        result.push(directory.join("codex"));
    }
    Ok(result)
}

fn validate_candidate(
    candidate: &Path,
    source: &'static str,
    extension_root: Option<&Path>,
    control: &DiscoveryControl,
) -> Result<DiscoveredExecutable, DiscoveryError> {
    control.check()?;
    if !candidate.is_absolute() {
        return Err(error(
            "codex_incompatible",
            "Codex CLI path must be absolute.",
        ));
    }
    let metadata = fs::metadata(candidate).map_err(|failure| match failure.kind() {
        std::io::ErrorKind::PermissionDenied => {
            error("codex_permission_denied", "Codex CLI cannot be accessed.")
        }
        _ => error("codex_unavailable", "Codex CLI executable is missing."),
    })?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
        return Err(error(
            "codex_permission_denied",
            "Codex CLI is not an executable file.",
        ));
    }
    let canonical = fs::canonicalize(candidate)
        .map_err(|_| error("codex_unavailable", "Codex CLI executable is missing."))?;
    let uid = unsafe { libc::geteuid() };
    if (metadata.uid() != uid && metadata.uid() != 0) || metadata.mode() & 0o022 != 0 {
        return Err(error(
            "codex_untrusted",
            "Codex CLI executable ownership or permissions are unsafe.",
        ));
    }
    let canonical_extension = if let Some(root) = extension_root {
        let canonical_root = fs::canonicalize(root).map_err(|_| {
            error(
                "codex_extension_metadata_invalid",
                "Official Codex extension directory is unavailable.",
            )
        })?;
        if !canonical.starts_with(&canonical_root) {
            return Err(error(
                "codex_signature_invalid",
                "Official Codex extension executable is outside its extension directory.",
            ));
        }
        Some(canonical_root)
    } else {
        None
    };
    let parent = canonical
        .parent()
        .ok_or(error("codex_incompatible", "Codex CLI path is invalid."))?;
    if !trusted_directory(parent) {
        return Err(error(
            "codex_untrusted",
            "Codex CLI is in an untrusted location.",
        ));
    }
    let architectures = macho_architectures(&canonical).map_err(|_| {
        error(
            "codex_incompatible",
            "Codex CLI is not a supported macOS executable.",
        )
    })?;
    let current_arch = if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else {
        "arm64"
    };
    if !architectures.contains(&current_arch) {
        return Err(error(
            "codex_incompatible",
            "Codex CLI does not support this Mac's architecture.",
        ));
    }
    let file_identity = FileIdentity::read(&canonical).ok_or(error(
        "codex_unavailable",
        "Codex CLI executable is missing.",
    ))?;
    let extension_identity = canonical_extension.as_deref().and_then(FileIdentity::read);
    if canonical_extension.is_some() && extension_identity.is_none() {
        return Err(error(
            "codex_extension_metadata_invalid",
            "Official Codex extension directory metadata is unavailable.",
        ));
    }
    let extension_manifest_identity = canonical_extension
        .as_deref()
        .and_then(|root| FileIdentity::read(&root.join("package.json")));
    Ok(DiscoveredExecutable {
        path: canonical,
        source_path: candidate.to_path_buf(),
        source,
        architecture: current_arch,
        file_identity,
        extension_root: canonical_extension,
        extension_identity,
        extension_manifest_identity,
        extension_catalog_root: None,
        extension_catalog_identity: None,
    })
}

fn trusted_directory(directory: &Path) -> bool {
    let Ok(canonical) = fs::canonicalize(directory) else {
        return false;
    };
    let uid = unsafe { libc::geteuid() };
    let mut current = Some(canonical.as_path());
    while let Some(path) = current {
        let Ok(metadata) = fs::symlink_metadata(path) else {
            return false;
        };
        let mode = metadata.mode();
        if (metadata.uid() != uid && metadata.uid() != 0) || mode & 0o022 != 0 {
            return false;
        }
        current = path.parent();
    }
    true
}

fn extension_candidate(
    root: &Path,
    verifier: &dyn ExecutableVerifier,
    control: &DiscoveryControl,
) -> Result<Option<DiscoveredExecutable>, DiscoveryError> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(failure) if failure.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            return Err(error(
                "codex_extension_metadata_invalid",
                "Official Codex extension directory cannot be read.",
            ));
        }
    };
    let (suffix, inner_arch) = extension_arch_paths();
    let prefix = format!("{EXTENSION_PUBLISHER}.{EXTENSION_NAME}-");
    let platform_suffix = format!("-{suffix}");
    let mut candidates = Vec::new();
    for (count, entry) in entries.enumerate() {
        control.check()?;
        if count >= EXTENSION_ENTRY_LIMIT {
            return Err(error(
                "codex_discovery_timeout",
                "Codex extension directory contains too many entries.",
            ));
        }
        let directory = entry
            .map_err(|_| {
                error(
                    "codex_extension_metadata_invalid",
                    "Official Codex extension directory cannot be read.",
                )
            })?
            .path();
        let Some(name) = directory.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(version_part) = name
            .strip_prefix(&prefix)
            .and_then(|rest| rest.strip_suffix(&platform_suffix))
        else {
            continue;
        };
        let version = semver::Version::parse(version_part).map_err(|_| {
            error(
                "codex_extension_metadata_invalid",
                "Official Codex extension version metadata is invalid.",
            )
        })?;
        candidates.push((version, version_part.to_owned(), directory));
    }
    candidates.sort_by(|a, b| compare_version_precedence(&b.0, &a.0));
    let Some((version, version_text, directory)) = candidates.first() else {
        return Ok(None);
    };
    if candidates
        .get(1)
        .is_some_and(|candidate| same_version_precedence(&candidate.0, version))
    {
        return Err(error(
            "codex_extension_ambiguous",
            "Multiple matching Codex extensions have the same version precedence.",
        ));
    }
    control.check()?;
    let manifest_path = directory.join("package.json");
    let manifest_data = fs::read(&manifest_path).map_err(|_| {
        error(
            "codex_extension_metadata_invalid",
            "Selected official Codex extension manifest is missing or unreadable.",
        )
    })?;
    let manifest: serde_json::Value = serde_json::from_slice(&manifest_data).map_err(|_| {
        error(
            "codex_extension_metadata_invalid",
            "Selected official Codex extension manifest is malformed.",
        )
    })?;
    if manifest.get("publisher").and_then(|value| value.as_str()) != Some(EXTENSION_PUBLISHER)
        || manifest.get("name").and_then(|value| value.as_str()) != Some(EXTENSION_NAME)
        || manifest.get("version").and_then(|value| value.as_str()) != Some(version_text.as_str())
    {
        return Err(error(
            "codex_extension_metadata_invalid",
            "Selected extension identity does not match the official Codex extension.",
        ));
    }
    let canonical_root = fs::canonicalize(root).map_err(|_| {
        error(
            "codex_extension_metadata_invalid",
            "Official Codex extension root cannot be canonicalized.",
        )
    })?;
    let canonical_directory = fs::canonicalize(directory).map_err(|_| {
        error(
            "codex_extension_metadata_invalid",
            "Selected official Codex extension directory is missing.",
        )
    })?;
    if !canonical_directory.starts_with(&canonical_root) || !trusted_directory(&canonical_directory)
    {
        return Err(error(
            "codex_untrusted",
            "Official Codex extension is in an untrusted location.",
        ));
    }
    let executable = extension_executable_path(directory, inner_arch);
    if !executable.is_file() {
        return Err(error(
            "codex_extension_executable_missing",
            "Selected official Codex extension executable is missing.",
        ));
    }
    let mut found = validate_candidate(&executable, "vscode-extension", Some(directory), control)?;
    found.extension_catalog_root = Some(canonical_root.clone());
    found.extension_catalog_identity = Some(FileIdentity::read(&canonical_root).ok_or(error(
        "codex_extension_metadata_invalid",
        "Official Codex extension directory metadata is unavailable.",
    ))?);
    verifier.verify_signature(&found.path, control)?;
    verifier.supports_app_server(&found.path, control)?;
    Ok(Some(found))
}

fn compare_version_precedence(
    left: &semver::Version,
    right: &semver::Version,
) -> std::cmp::Ordering {
    left.major
        .cmp(&right.major)
        .then_with(|| left.minor.cmp(&right.minor))
        .then_with(|| left.patch.cmp(&right.patch))
        .then_with(|| left.pre.cmp(&right.pre))
}

fn same_version_precedence(left: &semver::Version, right: &semver::Version) -> bool {
    compare_version_precedence(left, right).is_eq()
}

fn extension_arch_paths() -> (&'static str, &'static str) {
    extension_arch_paths_for(if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else {
        "arm64"
    })
    .expect("supported macOS target architecture")
}

fn extension_arch_paths_for(architecture: &str) -> Option<(&'static str, &'static str)> {
    match architecture {
        "x86_64" => Some(("darwin-x64", "macos-x86_64")),
        "arm64" => Some(("darwin-arm64", "macos-aarch64")),
        _ => None,
    }
}

fn extension_executable_path(directory: &Path, inner_arch: &str) -> PathBuf {
    directory.join("bin").join(inner_arch).join("codex")
}

fn macho_architectures(path: &Path) -> std::io::Result<Vec<&'static str>> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut bytes = vec![0u8; 8 + 32 * 32];
    let length = file.read(&mut bytes)?;
    bytes.truncate(length);
    if bytes.len() < 8 {
        return Ok(Vec::new());
    }
    let le = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    let be = u32::from_be_bytes(bytes[0..4].try_into().unwrap());
    let mut result = Vec::new();
    if matches!(le, 0xfeedface | 0xfeedfacf) {
        add_arch(
            &mut result,
            i32::from_le_bytes(bytes[4..8].try_into().unwrap()),
        );
    } else if matches!(be, 0xfeedface | 0xfeedfacf) {
        add_arch(
            &mut result,
            i32::from_be_bytes(bytes[4..8].try_into().unwrap()),
        );
    } else if matches!(be, 0xcafebabe | 0xcafebabf) {
        let count = u32::from_be_bytes(bytes[4..8].try_into().unwrap()).min(32) as usize;
        let stride = if be == 0xcafebabf { 32 } else { 20 };
        for index in 0..count {
            let offset = 8 + index * stride;
            if offset + 4 > bytes.len() {
                break;
            }
            add_arch(
                &mut result,
                i32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap()),
            );
        }
    } else if matches!(le, 0xbebafeca | 0xbfbafeca) {
        let count = u32::from_le_bytes(bytes[4..8].try_into().unwrap()).min(32) as usize;
        let stride = if le == 0xbfbafeca { 32 } else { 20 };
        for index in 0..count {
            let offset = 8 + index * stride;
            if offset + 4 > bytes.len() {
                break;
            }
            add_arch(
                &mut result,
                i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()),
            );
        }
    }
    Ok(result)
}

fn add_arch(result: &mut Vec<&'static str>, cpu: i32) {
    let architecture = match cpu {
        0x01000007 => "x86_64",
        0x0100000c => "arm64",
        _ => return,
    };
    if !result.contains(&architecture) {
        result.push(architecture);
    }
}

fn error(code: &'static str, message: &'static str) -> DiscoveryError {
    DiscoveryError { code, message }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MockVerifier(AtomicUsize, AtomicUsize);

    impl MockVerifier {
        fn new() -> Self {
            Self(AtomicUsize::new(0), AtomicUsize::new(0))
        }
    }

    impl ExecutableVerifier for MockVerifier {
        fn verify_signature(&self, _: &Path, _: &DiscoveryControl) -> Result<(), DiscoveryError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn supports_app_server(
            &self,
            _: &Path,
            _: &DiscoveryControl,
        ) -> Result<(), DiscoveryError> {
            self.1.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    struct RejectSignature;
    impl ExecutableVerifier for RejectSignature {
        fn verify_signature(&self, _: &Path, _: &DiscoveryControl) -> Result<(), DiscoveryError> {
            Err(error("codex_signature_invalid", "signature rejected"))
        }
        fn supports_app_server(
            &self,
            _: &Path,
            _: &DiscoveryControl,
        ) -> Result<(), DiscoveryError> {
            panic!("app-server check must not run after signature failure")
        }
    }

    fn control() -> DiscoveryControl {
        DiscoveryControl {
            cancellation: CancellationToken::new(),
            deadline: Instant::now() + Duration::from_secs(10),
        }
    }

    fn temporary_directory() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("aum-codex-test-")
            .tempdir_in(std::env::var_os("HOME").map(PathBuf::from).unwrap())
            .unwrap()
    }

    fn fake_macho(path: &Path) {
        fake_macho_for(
            path,
            if cfg!(target_arch = "x86_64") {
                "x86_64"
            } else {
                "arm64"
            },
        );
    }

    fn fake_macho_for(path: &Path, architecture: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let cpu = match architecture {
            "x86_64" => 0x0100_0007u32,
            "arm64" => 0x0100_000c,
            _ => panic!("unsupported test architecture"),
        };
        let mut bytes = vec![0xcf, 0xfa, 0xed, 0xfe];
        bytes.extend_from_slice(&cpu.to_le_bytes());
        fs::write(path, bytes).unwrap();
        let mut permissions = fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(path, permissions).unwrap();
    }

    #[test]
    fn codesign_requirement_enforces_apple_chain_and_openai_vendor() {
        let requirement = openai_signature_requirement();
        assert!(requirement.contains("anchor apple generic"));
        assert!(requirement.contains("certificate leaf[subject.OU] = \"2DC432GLL2\""));
        let args = signature_arguments(Path::new("/tmp/codex"), &requirement);
        let expected = format!("-R={requirement}");
        assert_eq!(args[3], expected.as_str());
        assert_eq!(args[4], "/tmp/codex");
    }

    #[test]
    fn invalid_explicit_override_fails_closed() {
        let verifier = MockVerifier::new();
        let context = SearchContext {
            home: None,
            path: None,
            extensions: None,
            cwd: PathBuf::from("/"),
        };
        let failure =
            discover_with(Some("relative/codex"), &context, &verifier, &control()).unwrap_err();
        assert_eq!(failure.code, "codex_stale_override");
        assert_eq!(verifier.1.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn provider_returns_discovery_error_before_creating_a_core_request() {
        // The provider resolves first and uses `?` before constructing the
        // shared Core client. An invalid override therefore cannot launch a
        // PATH fallback or issue app-server RPC.
        let provider = MacosCodexRateLimitProvider::new(Some("relative/codex".to_owned()));
        let failure = provider
            .read_rate_limits(CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(failure.code, "codex_stale_override");
    }

    #[test]
    fn explicit_override_precedes_standalone_and_path_candidates() {
        let temp = temporary_directory();
        let home = temp.path().join("home");
        let standalone = home.join(".local/bin/codex");
        let path_candidate = temp.path().join("path/codex");
        let override_path = temp.path().join("override/codex");
        fake_macho(&standalone);
        fake_macho(&path_candidate);
        fake_macho(&override_path);
        let context = SearchContext {
            home: Some(home),
            path: Some(temp.path().join("path").into_os_string()),
            extensions: None,
            cwd: temp.path().to_path_buf(),
        };
        let found = discover_with(
            Some(override_path.to_str().unwrap()),
            &context,
            &MockVerifier::new(),
            &control(),
        )
        .unwrap();
        assert_eq!(found.source, "override");
        assert_eq!(found.path, fs::canonicalize(override_path).unwrap());
    }

    #[test]
    fn standalone_installation_precedes_path_candidate() {
        let temp = temporary_directory();
        let home = temp.path().join("home");
        let standalone = home.join(".local/bin/codex");
        let path_dir = temp.path().join("path");
        let path_candidate = path_dir.join("codex");
        fake_macho(&standalone);
        fake_macho(&path_candidate);
        let context = SearchContext {
            home: Some(home),
            path: Some(path_dir.into_os_string()),
            extensions: None,
            cwd: temp.path().to_path_buf(),
        };
        let found = discover_with(None, &context, &MockVerifier::new(), &control()).unwrap();
        assert_eq!(found.source, "standalone");
        assert_eq!(found.path, fs::canonicalize(standalone).unwrap());
    }

    #[test]
    fn path_entries_reject_empty_relative_and_current_directory_entries() {
        let temp = temporary_directory();
        let relative = PathBuf::from("relative");
        let secure = temp.path().join("secure-bin");
        fs::create_dir_all(&secure).unwrap();
        let joined = std::env::join_paths([
            PathBuf::new(),
            relative.clone(),
            temp.path().to_path_buf(),
            secure.clone(),
        ])
        .unwrap();
        let context = SearchContext {
            home: None,
            path: Some(joined),
            extensions: None,
            cwd: temp.path().to_path_buf(),
        };
        let candidates = trusted_path_candidates(&context, &control()).unwrap();
        assert_eq!(candidates, vec![secure.join("codex")]);
        assert!(!candidates.iter().any(|path| path.starts_with(&relative)));
    }

    #[test]
    fn non_executable_candidate_is_rejected() {
        let temp = temporary_directory();
        let path = temp.path().join("bin/codex");
        fake_macho(&path);
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o600);
        fs::set_permissions(&path, permissions).unwrap();
        let failure = validate_candidate(&path, "override", None, &control()).unwrap_err();
        assert_eq!(failure.code, "codex_permission_denied");
    }

    #[test]
    fn incompatible_macho_architecture_is_rejected() {
        let temp = temporary_directory();
        let path = temp.path().join("bin/codex");
        let other_arch = if cfg!(target_arch = "x86_64") {
            "arm64"
        } else {
            "x86_64"
        };
        fake_macho_for(&path, other_arch);
        let failure = validate_candidate(&path, "override", None, &control()).unwrap_err();
        assert_eq!(failure.code, "codex_incompatible");
    }

    #[test]
    fn group_or_other_writable_executable_directories_are_rejected() {
        let temp = temporary_directory();
        for (name, mode) in [("group", 0o770), ("other", 0o707)] {
            let directory = temp.path().join(name);
            fs::create_dir_all(&directory).unwrap();
            let path = directory.join("codex");
            fake_macho(&path);
            let mut permissions = fs::metadata(&directory).unwrap().permissions();
            permissions.set_mode(mode);
            fs::set_permissions(&directory, permissions).unwrap();
            let failure = validate_candidate(&path, "override", None, &control()).unwrap_err();
            assert_eq!(failure.code, "codex_untrusted", "directory mode {mode:o}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn path_symlink_into_extension_cannot_bypass_signature_verification() {
        use std::os::unix::fs::symlink;

        let temp = temporary_directory();
        let catalog = temp.path().join("extensions");
        let selected = catalog.join("openai.chatgpt-2.0.0-darwin-x64");
        fs::create_dir_all(&selected).unwrap();
        fs::write(
            selected.join("package.json"),
            r#"{"publisher":"openai","name":"chatgpt","version":"2.0.0"}"#,
        )
        .unwrap();
        let (_, inner_arch) = extension_arch_paths();
        let extension_cli = extension_executable_path(&selected, inner_arch);
        fake_macho(&extension_cli);
        let path_dir = temp.path().join("path-alias");
        fs::create_dir_all(&path_dir).unwrap();
        symlink(&extension_cli, path_dir.join("codex")).unwrap();
        let context = SearchContext {
            home: None,
            path: Some(path_dir.into_os_string()),
            extensions: Some(catalog),
            cwd: temp.path().to_path_buf(),
        };
        let failure = discover_with(None, &context, &RejectSignature, &control()).unwrap_err();
        assert_eq!(failure.code, "codex_signature_invalid");
    }

    #[test]
    fn equal_precedence_extension_versions_are_rejected_as_ambiguous() {
        let temp = temporary_directory();
        let root = temp.path().join("extensions");
        for build in ["one", "two"] {
            let version = format!("1.2.3+{build}");
            let directory = root.join(format!("openai.chatgpt-{version}-darwin-x64"));
            fs::create_dir_all(&directory).unwrap();
            fs::write(
                directory.join("package.json"),
                format!(r#"{{"publisher":"openai","name":"chatgpt","version":"{version}"}}"#),
            )
            .unwrap();
        }
        let failure = extension_candidate(&root, &MockVerifier::new(), &control()).unwrap_err();
        assert_eq!(failure.code, "codex_extension_ambiguous");
    }

    #[test]
    fn thin_and_universal_macho_headers_report_supported_architectures() {
        let temp = temporary_directory();
        let thin_x86 = temp.path().join("thin-x86");
        let thin_arm = temp.path().join("thin-arm");
        fake_macho_for(&thin_x86, "x86_64");
        fake_macho_for(&thin_arm, "arm64");
        assert_eq!(macho_architectures(&thin_x86).unwrap(), ["x86_64"]);
        assert_eq!(macho_architectures(&thin_arm).unwrap(), ["arm64"]);

        let universal = temp.path().join("universal");
        let mut bytes = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 2];
        for cpu in [0x0100_0007u32, 0x0100_000c] {
            bytes.extend_from_slice(&cpu.to_be_bytes());
            bytes.extend_from_slice(&[0; 16]);
        }
        fs::write(&universal, bytes).unwrap();
        assert_eq!(
            macho_architectures(&universal).unwrap(),
            ["x86_64", "arm64"]
        );
    }

    #[test]
    fn supported_install_roots_and_extension_layouts_cover_both_macs() {
        let home = PathBuf::from("/Users/test-user");
        let candidates = standalone_candidates(&SearchContext {
            home: Some(home.clone()),
            path: None,
            extensions: None,
            cwd: PathBuf::from("/"),
        });
        for expected in [
            "/opt/local/bin/codex",
            "/opt/homebrew/bin/codex",
            "/usr/local/bin/codex",
        ] {
            assert!(candidates.contains(&PathBuf::from(expected)));
        }
        for expected in [
            home.join(".local/bin/codex"),
            home.join(".npm/bin/codex"),
            home.join(".npm-global/bin/codex"),
            home.join(".volta/bin/codex"),
            home.join(".bun/bin/codex"),
        ] {
            assert!(candidates.contains(&expected));
        }
        let (intel_suffix, intel_inner) = extension_arch_paths_for("x86_64").unwrap();
        let (arm_suffix, arm_inner) = extension_arch_paths_for("arm64").unwrap();
        assert_eq!(intel_suffix, "darwin-x64");
        assert_eq!(arm_suffix, "darwin-arm64");
        assert_eq!(
            extension_executable_path(Path::new("/extension"), intel_inner),
            PathBuf::from("/extension/bin/macos-x86_64/codex")
        );
        assert_eq!(
            extension_executable_path(Path::new("/extension"), arm_inner),
            PathBuf::from("/extension/bin/macos-aarch64/codex")
        );
    }

    #[test]
    fn newest_extension_metadata_failure_does_not_fall_back() {
        let temp = temporary_directory();
        let root = temp.path().join("extensions");
        let older = root.join("openai.chatgpt-1.0.0-darwin-x64");
        fs::create_dir_all(&older).unwrap();
        fs::write(
            older.join("package.json"),
            r#"{"publisher":"openai","name":"chatgpt","version":"1.0.0"}"#,
        )
        .unwrap();
        fake_macho(&older.join("bin/macos-x86_64/codex"));
        let newest = root.join("openai.chatgpt-2.0.0-darwin-x64");
        fs::create_dir_all(&newest).unwrap();
        fs::write(newest.join("package.json"), "not json").unwrap();
        let verifier = MockVerifier::new();
        let failure = extension_candidate(&root, &verifier, &control()).unwrap_err();
        assert_eq!(failure.code, "codex_extension_metadata_invalid");
        assert_eq!(verifier.0.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn selected_extension_missing_cli_is_distinct_from_invalid_metadata() {
        let temp = temporary_directory();
        let root = temp.path().join("extensions");
        let selected = root.join("openai.chatgpt-2.0.0-darwin-x64");
        fs::create_dir_all(&selected).unwrap();
        fs::write(
            selected.join("package.json"),
            r#"{"publisher":"openai","name":"chatgpt","version":"2.0.0"}"#,
        )
        .unwrap();
        let failure = extension_candidate(&root, &MockVerifier::new(), &control()).unwrap_err();
        assert_eq!(failure.code, "codex_extension_executable_missing");
    }

    #[test]
    fn valid_extension_is_vendor_verified_and_checked_for_app_server() {
        let temp = temporary_directory();
        let root = temp.path().join("extensions");
        let selected = root.join("openai.chatgpt-2.0.0-darwin-x64");
        fs::create_dir_all(&selected).unwrap();
        fs::write(
            selected.join("package.json"),
            r#"{"publisher":"openai","name":"chatgpt","version":"2.0.0"}"#,
        )
        .unwrap();
        fake_macho(&selected.join("bin/macos-x86_64/codex"));
        let verifier = MockVerifier::new();
        let found = extension_candidate(&root, &verifier, &control())
            .unwrap()
            .unwrap();
        assert_eq!(found.source, "vscode-extension");
        assert_eq!(verifier.0.load(Ordering::SeqCst), 1);
        assert_eq!(verifier.1.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn extension_signature_rejection_fails_closed_before_compatibility_check() {
        let temp = temporary_directory();
        let root = temp.path().join("extensions");
        let selected = root.join("openai.chatgpt-2.0.0-darwin-x64");
        fs::create_dir_all(&selected).unwrap();
        fs::write(
            selected.join("package.json"),
            r#"{"publisher":"openai","name":"chatgpt","version":"2.0.0"}"#,
        )
        .unwrap();
        fake_macho(&selected.join("bin/macos-x86_64/codex"));
        let failure = extension_candidate(&root, &RejectSignature, &control()).unwrap_err();
        assert_eq!(failure.code, "codex_signature_invalid");
    }

    #[tokio::test]
    async fn failed_discovery_is_throttled_then_recovers_and_revalidates_replacement() {
        let temp = temporary_directory();
        let executable = temp.path().join("bin/codex");
        let cache = DiscoveryCache::default();
        let verifier = Arc::new(MockVerifier::new());
        let context = SearchContext {
            home: None,
            path: None,
            extensions: None,
            cwd: PathBuf::from("/"),
        };
        let cancellation = CancellationToken::new();

        let failure = cache
            .resolve_using(
                Some(executable.to_string_lossy().into_owned()),
                cancellation.clone(),
                context.clone(),
                verifier.clone(),
                Instant::now(),
            )
            .await
            .unwrap_err();
        assert_eq!(failure.code, "codex_stale_override");
        let retry_at = cache.state.lock().unwrap().retry_at.unwrap();

        let throttled = cache
            .resolve_using(
                Some(executable.to_string_lossy().into_owned()),
                cancellation.clone(),
                context.clone(),
                verifier.clone(),
                Instant::now(),
            )
            .await
            .unwrap_err();
        assert_eq!(throttled.code, "codex_stale_override");
        assert_eq!(verifier.1.load(Ordering::SeqCst), 0);

        fake_macho(&executable);
        let found = cache
            .resolve_using(
                Some(executable.to_string_lossy().into_owned()),
                cancellation.clone(),
                context.clone(),
                verifier.clone(),
                retry_at + Duration::from_millis(1),
            )
            .await
            .unwrap();
        assert_eq!(found.path, fs::canonicalize(&executable).unwrap());
        assert_eq!(verifier.1.load(Ordering::SeqCst), 1);

        let cached = cache
            .resolve_using(
                Some(executable.to_string_lossy().into_owned()),
                cancellation.clone(),
                context.clone(),
                verifier.clone(),
                Instant::now(),
            )
            .await
            .unwrap();
        assert_eq!(cached.file_identity, found.file_identity);
        assert_eq!(verifier.1.load(Ordering::SeqCst), 1);

        fs::write(&executable, [0xcf, 0xfa, 0xed, 0xfe, 0x07, 0, 0, 1, 0, 0]).unwrap();
        let mut permissions = fs::metadata(&executable).unwrap().permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(&executable, permissions).unwrap();
        let replaced = cache
            .resolve_using(
                Some(executable.to_string_lossy().into_owned()),
                cancellation,
                context,
                verifier.clone(),
                Instant::now(),
            )
            .await
            .unwrap();
        assert_ne!(replaced.file_identity, found.file_identity);
        assert_eq!(verifier.1.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn extension_root_update_invalidates_a_cached_selection() {
        let temp = temporary_directory();
        let root = temp.path().join("extensions");
        let selected = root.join("openai.chatgpt-1.0.0-darwin-x64");
        fs::create_dir_all(&selected).unwrap();
        fs::write(
            selected.join("package.json"),
            r#"{"publisher":"openai","name":"chatgpt","version":"1.0.0"}"#,
        )
        .unwrap();
        fake_macho(&selected.join("bin/macos-x86_64/codex"));
        let cache = DiscoveryCache::default();
        let verifier = Arc::new(MockVerifier::new());
        let context = SearchContext {
            home: None,
            path: None,
            extensions: Some(root.clone()),
            cwd: PathBuf::from("/"),
        };
        let first = cache
            .resolve_using(
                None,
                CancellationToken::new(),
                context.clone(),
                verifier.clone(),
                Instant::now(),
            )
            .await
            .unwrap();
        assert_eq!(first.source, "vscode-extension");
        assert_eq!(verifier.0.load(Ordering::SeqCst), 1);

        let cached = cache
            .resolve_using(
                None,
                CancellationToken::new(),
                context.clone(),
                verifier.clone(),
                Instant::now(),
            )
            .await
            .unwrap();
        assert_eq!(cached.file_identity, first.file_identity);
        assert_eq!(verifier.0.load(Ordering::SeqCst), 1);

        let newest = root.join("openai.chatgpt-2.0.0-darwin-x64");
        fs::create_dir_all(&newest).unwrap();
        fs::write(newest.join("package.json"), "{}").unwrap();
        let failure = cache
            .resolve_using(
                None,
                CancellationToken::new(),
                context,
                verifier.clone(),
                Instant::now(),
            )
            .await
            .unwrap_err();
        assert_eq!(failure.code, "codex_extension_metadata_invalid");
        assert_eq!(verifier.0.load(Ordering::SeqCst), 1);
    }

    fn verifier_shell_fixture(pid_file: &Path) -> Vec<OsString> {
        vec![
            OsString::from("-c"),
            OsString::from("/bin/sleep 30 & echo $! > \"$1\"; wait"),
            OsString::from("aum-verifier-test"),
            pid_file.as_os_str().to_owned(),
        ]
    }

    fn assert_pid_terminated(pid: u32) {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if unsafe { libc::kill(pid as libc::pid_t, 0) } != 0 {
                return;
            }
            // A killed descendant can briefly remain as a zombie while the
            // system reaper collects it; it must never remain runnable.
            let output = Command::new("/bin/ps")
                .args(["-o", "stat=", "-p", &pid.to_string()])
                .output()
                .unwrap();
            let state = String::from_utf8_lossy(&output.stdout);
            if state.trim().starts_with('Z') || state.trim().is_empty() {
                return;
            }
            assert!(Instant::now() < deadline, "pid {pid} still runs: {state}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_for_pid_file(path: &Path) -> u32 {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Ok(value) = fs::read_to_string(path) {
                if let Ok(pid) = value.trim().parse() {
                    return pid;
                }
            }
            assert!(
                Instant::now() < deadline,
                "verifier fixture did not become ready"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn verifier_timeout_terminates_descendant_process_group() {
        let temp = temporary_directory();
        let pid_file = temp.path().join("child.pid");
        let args = verifier_shell_fixture(&pid_file);
        let runner = std::thread::spawn(move || {
            let mut bounded = control();
            bounded.deadline = Instant::now() + Duration::from_secs(5);
            run_bounded_command(
                Path::new("/bin/sh"),
                &args,
                &bounded,
                Duration::from_secs(3),
            )
        });
        let pid = wait_for_pid_file(&pid_file);
        let result = runner.join().unwrap();
        assert_eq!(result.unwrap_err().code, "codex_verification_timeout");
        assert_pid_terminated(pid);
    }

    #[test]
    fn verifier_cancellation_terminates_descendant_process_group() {
        let temp = temporary_directory();
        let pid_file = temp.path().join("child.pid");
        let cancellation = CancellationToken::new();
        let cancel_runner = cancellation.clone();
        let args = verifier_shell_fixture(&pid_file);
        let runner = std::thread::spawn(move || {
            let control = DiscoveryControl {
                cancellation: cancel_runner,
                deadline: Instant::now() + Duration::from_secs(5),
            };
            run_bounded_command(
                Path::new("/bin/sh"),
                &args,
                &control,
                Duration::from_secs(4),
            )
        });
        let pid = wait_for_pid_file(&pid_file);
        cancellation.cancel();
        let result = runner.join().unwrap();
        assert_eq!(result.unwrap_err().code, "codex_cancelled");
        assert_pid_terminated(pid);
    }
}
