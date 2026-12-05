//! Secure Codex discovery for macOS GUI launches. Filesystem work and all
//! verifier processes run on the existing provider worker's blocking pool.
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::macos_discovery::{
    FileIdentity, current_architecture, extension_metadata_matches, macho_architectures,
    read_extension_metadata, run_bounded_command as run_discovery_command, trusted_directory,
};
use agent_usage_monitor_core::{
    CodexAppServerClient, CodexClientConfig, ProviderError, RateLimitProvider, RateLimitSnapshot,
};
#[cfg(test)]
use std::process::Command;
use tokio_util::sync::CancellationToken;

const OPENAI_TEAM_ID: &str = "2DC432GLL2";
const EXTENSION_PUBLISHER: &str = "openai";
const EXTENSION_NAME: &str = "chatgpt";
const DISCOVERY_DEADLINE: Duration = Duration::from_secs(120);
const DISCOVERY_CLEANUP_GRACE: Duration = Duration::from_secs(2);
const FAILURE_RETRY_DELAY: Duration = Duration::from_secs(30);
const CODESIGN_DEADLINE: Duration = Duration::from_secs(90);
const COMPATIBILITY_DEADLINE: Duration = Duration::from_secs(5);
const PATH_ENTRY_LIMIT: usize = 128;
const EXTENSION_ENTRY_LIMIT: usize = 1024;
const MAX_REGISTRY_BYTES: u64 = 4 * 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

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
    registry_identity: Option<FileIdentity>,
    obsolete_identity: Option<FileIdentity>,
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
            && self.extension_catalog_root.as_ref().is_none_or(|root| {
                extension_metadata_matches(
                    &root.join("extensions.json"),
                    self.registry_identity.as_ref(),
                ) && extension_metadata_matches(
                    &root.join(".obsolete"),
                    self.obsolete_identity.as_ref(),
                )
            })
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

struct SystemExecutableVerifier {
    trace_timings: bool,
    invocations: AtomicUsize,
}
impl ExecutableVerifier for SystemExecutableVerifier {
    fn verify_signature(
        &self,
        executable: &Path,
        control: &DiscoveryControl,
    ) -> Result<(), DiscoveryError> {
        self.invocations.fetch_add(1, Ordering::Relaxed);
        let requirement = openai_signature_requirement();
        let args = signature_arguments(executable, &requirement);
        let started = Instant::now();
        let result = run_bounded_command(
            Path::new("/usr/bin/codesign"),
            &args,
            control,
            CODESIGN_DEADLINE,
        );
        self.trace_stage(
            "signature",
            started,
            result.as_ref().is_ok_and(|status| status.success()),
        );
        let valid = result.map_err(|failure| match failure.code {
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
        self.invocations.fetch_add(1, Ordering::Relaxed);
        let args = [OsString::from("app-server"), OsString::from("--help")];
        let started = Instant::now();
        let result = run_bounded_command(executable, &args, control, COMPATIBILITY_DEADLINE);
        self.trace_stage(
            "app-server-help",
            started,
            result.as_ref().is_ok_and(|status| status.success()),
        );
        match result {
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

impl SystemExecutableVerifier {
    fn trace_stage(&self, stage: &str, started: Instant, success: bool) {
        if self.trace_timings {
            eprintln!(
                "CODEX_DISCOVERY: stage={stage} duration_ms={} result={}",
                started.elapsed().as_millis(),
                if success { "success" } else { "failed" }
            );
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
    run_discovery_command(
        program,
        args,
        &control.cancellation,
        control.deadline,
        command_deadline,
    )
    .map_err(|failure| match failure {
        crate::macos_discovery::BoundedCommandFailure::Cancelled => {
            error("codex_cancelled", "Codex discovery was cancelled.")
        }
        crate::macos_discovery::BoundedCommandFailure::DiscoveryDeadline => {
            error("codex_discovery_timeout", "Codex discovery timed out.")
        }
        crate::macos_discovery::BoundedCommandFailure::CommandDeadline => error(
            "codex_verification_timeout",
            "Codex executable verification timed out.",
        ),
        crate::macos_discovery::BoundedCommandFailure::Spawn
        | crate::macos_discovery::BoundedCommandFailure::ProcessState
        | crate::macos_discovery::BoundedCommandFailure::Reap => error(
            "codex_verification_failed",
            "Codex executable verification could not complete.",
        ),
    })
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
            Arc::new(SystemExecutableVerifier {
                trace_timings: false,
                invocations: AtomicUsize::new(0),
            }),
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

        let result = result.and_then(|executable| {
            executable
                .still_current()
                .then_some(executable)
                .ok_or(error(
                    "codex_untrusted",
                    "The Codex executable or extension metadata changed during discovery.",
                ))
        });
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
        let context = SearchContext::from_environment();
        let verifier = Arc::new(SystemExecutableVerifier {
            trace_timings: true,
            invocations: AtomicUsize::new(0),
        });
        let started = Instant::now();
        let first = self
            .cache
            .resolve_using(
                self.override_path.clone(),
                cancellation.clone(),
                context.clone(),
                verifier.clone(),
                Instant::now(),
            )
            .await?;
        let discovery_ms = started.elapsed().as_millis();
        let invocations = verifier.invocations.load(Ordering::Relaxed);
        let cache_started = Instant::now();
        let second = self
            .cache
            .resolve_using(
                self.override_path.clone(),
                cancellation,
                context,
                verifier.clone(),
                Instant::now(),
            )
            .await?;
        let cache_ms = cache_started.elapsed().as_millis();
        eprintln!(
            "CODEX_QA_DISCOVERY: selected source={} architecture={} discovery_ms={} cache_reused={} cache_ms={}",
            first.source,
            first.architecture,
            discovery_ms,
            first == second && verifier.invocations.load(Ordering::Relaxed) == invocations,
            cache_ms,
        );
        Ok((first.source, first.architecture))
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
    let current_arch = current_architecture();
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
        registry_identity: None,
        obsolete_identity: None,
    })
}

fn extension_candidate(
    root: &Path,
    verifier: &dyn ExecutableVerifier,
    control: &DiscoveryControl,
) -> Result<Option<DiscoveredExecutable>, DiscoveryError> {
    let invalid = || {
        error(
            "codex_extension_metadata_invalid",
            "Official Codex extension metadata is invalid or unreadable.",
        )
    };
    let canonical_root = match fs::canonicalize(root) {
        Ok(root) => root,
        Err(failure) if failure.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(invalid()),
    };
    if !trusted_directory(&canonical_root) {
        return Err(error(
            "codex_untrusted",
            "Official Codex extension is in an untrusted location.",
        ));
    }
    let catalog_identity = FileIdentity::read(&canonical_root).ok_or_else(invalid)?;
    let (registry, registry_identity) = match read_extension_metadata(
        &canonical_root.join("extensions.json"),
        MAX_REGISTRY_BYTES,
    ) {
        Ok(registry) => registry,
        Err(failure) if failure.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(invalid()),
    };
    let entries: Vec<serde_json::Value> =
        serde_json::from_slice(&registry).map_err(|_| invalid())?;
    let (obsolete, obsolete_identity) =
        match read_extension_metadata(&canonical_root.join(".obsolete"), MAX_REGISTRY_BYTES) {
            Ok((bytes, identity)) => {
                let entries: std::collections::HashMap<String, bool> =
                    serde_json::from_slice(&bytes).map_err(|_| invalid())?;
                (entries, Some(identity))
            }
            Err(failure) if failure.kind() == std::io::ErrorKind::NotFound => Default::default(),
            Err(_) => return Err(invalid()),
        };
    if entries.len() > EXTENSION_ENTRY_LIMIT || obsolete.len() > EXTENSION_ENTRY_LIMIT {
        return Err(invalid());
    }
    let (suffix, inner_arch) = extension_arch_paths();
    let platform_suffix = format!("-{suffix}");
    let mut selected = None;
    for entry in entries {
        control.check()?;
        if !entry["identifier"]["id"]
            .as_str()
            .is_some_and(|id| id.eq_ignore_ascii_case("openai.chatgpt"))
        {
            continue;
        }
        let location = entry["relativeLocation"].as_str().ok_or_else(invalid)?;
        let mut components = Path::new(location).components();
        if !matches!(
            (components.next(), components.next()),
            (Some(std::path::Component::Normal(_)), None)
        ) {
            return Err(invalid());
        }
        let Some(folder_version) = location
            .strip_prefix("openai.chatgpt-")
            .and_then(|part| part.strip_suffix(&platform_suffix))
        else {
            continue;
        };
        if obsolete.get(location) == Some(&true) {
            continue;
        }
        let version = entry["version"].as_str().ok_or_else(invalid)?;
        if version != folder_version || semver::Version::parse(version).is_err() {
            return Err(invalid());
        }
        if selected
            .replace((version.to_owned(), canonical_root.join(location)))
            .is_some()
        {
            return Err(error(
                "codex_extension_ambiguous",
                "Multiple matching active Codex extensions are registered.",
            ));
        }
    }
    let Some((version_text, directory)) = selected else {
        return Ok(None);
    };
    control.check()?;
    let canonical_directory = fs::canonicalize(&directory).map_err(|_| invalid())?;
    if canonical_directory.parent() != Some(canonical_root.as_path())
        || !trusted_directory(&canonical_directory)
    {
        return Err(error(
            "codex_untrusted",
            "Official Codex extension is in an untrusted location.",
        ));
    }
    let (manifest_data, manifest_identity) = read_extension_metadata(
        &canonical_directory.join("package.json"),
        MAX_MANIFEST_BYTES,
    )
    .map_err(|_| invalid())?;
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
    let executable = extension_executable_path(&directory, inner_arch);
    if !executable.is_file() {
        return Err(error(
            "codex_extension_executable_missing",
            "Selected official Codex extension executable is missing.",
        ));
    }
    let mut found = validate_candidate(&executable, "vscode-extension", Some(&directory), control)?;
    found.extension_manifest_identity = Some(manifest_identity);
    found.extension_catalog_root = Some(canonical_root);
    found.extension_catalog_identity = Some(catalog_identity);
    found.registry_identity = Some(registry_identity);
    found.obsolete_identity = obsolete_identity;
    verifier.verify_signature(&found.path, control)?;
    verifier.supports_app_server(&found.path, control)?;
    Ok(Some(found))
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

    fn extension_directory(root: &Path, version: &str) -> PathBuf {
        root.join(format!(
            "openai.chatgpt-{version}-{}",
            extension_arch_paths().0
        ))
    }

    fn register_extensions(root: &Path, versions: &[&str]) {
        let entries: Vec<_> = versions.iter().map(|version| {
            serde_json::json!({
                "identifier": {"id": "openai.chatgpt"},
                "version": version,
                "relativeLocation": extension_directory(root, version).file_name().unwrap().to_str().unwrap(),
            })
        }).collect();
        fs::write(
            root.join("extensions.json"),
            serde_json::to_vec(&entries).unwrap(),
        )
        .unwrap();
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
        let selected = extension_directory(&catalog, "2.0.0");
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
        register_extensions(&catalog, &["2.0.0"]);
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
            let directory = extension_directory(&root, &version);
            fs::create_dir_all(&directory).unwrap();
            fs::write(
                directory.join("package.json"),
                format!(r#"{{"publisher":"openai","name":"chatgpt","version":"{version}"}}"#),
            )
            .unwrap();
        }
        register_extensions(&root, &["1.2.3+one", "1.2.3+two"]);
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
        let older = extension_directory(&root, "1.0.0");
        fs::create_dir_all(&older).unwrap();
        fs::write(
            older.join("package.json"),
            r#"{"publisher":"openai","name":"chatgpt","version":"1.0.0"}"#,
        )
        .unwrap();
        fake_macho(&extension_executable_path(&older, extension_arch_paths().1));
        let newest = extension_directory(&root, "2.0.0");
        fs::create_dir_all(&newest).unwrap();
        fs::write(newest.join("package.json"), "not json").unwrap();
        register_extensions(&root, &["2.0.0"]);
        let verifier = MockVerifier::new();
        let failure = extension_candidate(&root, &verifier, &control()).unwrap_err();
        assert_eq!(failure.code, "codex_extension_metadata_invalid");
        assert_eq!(verifier.0.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn selected_extension_missing_cli_is_distinct_from_invalid_metadata() {
        let temp = temporary_directory();
        let root = temp.path().join("extensions");
        let selected = extension_directory(&root, "2.0.0");
        fs::create_dir_all(&selected).unwrap();
        fs::write(
            selected.join("package.json"),
            r#"{"publisher":"openai","name":"chatgpt","version":"2.0.0"}"#,
        )
        .unwrap();
        register_extensions(&root, &["2.0.0"]);
        let failure = extension_candidate(&root, &MockVerifier::new(), &control()).unwrap_err();
        assert_eq!(failure.code, "codex_extension_executable_missing");
    }

    #[test]
    fn valid_extension_is_vendor_verified_and_checked_for_app_server() {
        let temp = temporary_directory();
        let root = temp.path().join("extensions");
        let selected = extension_directory(&root, "2.0.0");
        fs::create_dir_all(&selected).unwrap();
        fs::write(
            selected.join("package.json"),
            r#"{"publisher":"openai","name":"chatgpt","version":"2.0.0"}"#,
        )
        .unwrap();
        fake_macho(&extension_executable_path(
            &selected,
            extension_arch_paths().1,
        ));
        register_extensions(&root, &["2.0.0"]);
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
        let selected = extension_directory(&root, "2.0.0");
        fs::create_dir_all(&selected).unwrap();
        fs::write(
            selected.join("package.json"),
            r#"{"publisher":"openai","name":"chatgpt","version":"2.0.0"}"#,
        )
        .unwrap();
        fake_macho(&extension_executable_path(
            &selected,
            extension_arch_paths().1,
        ));
        register_extensions(&root, &["2.0.0"]);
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

        // A replacement for the *host* architecture (an x86_64 header is
        // rejected as incompatible on Apple Silicon) with two extra bytes so
        // its file identity differs from the cached one.
        let host_cpu: u32 = if cfg!(target_arch = "x86_64") {
            0x0100_0007
        } else {
            0x0100_000c
        };
        let mut replacement = vec![0xcf, 0xfa, 0xed, 0xfe];
        replacement.extend_from_slice(&host_cpu.to_le_bytes());
        replacement.extend_from_slice(&[0, 0]);
        fs::write(&executable, replacement).unwrap();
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
        let selected = extension_directory(&root, "1.0.0");
        fs::create_dir_all(&selected).unwrap();
        fs::write(
            selected.join("package.json"),
            r#"{"publisher":"openai","name":"chatgpt","version":"1.0.0"}"#,
        )
        .unwrap();
        fake_macho(&extension_executable_path(
            &selected,
            extension_arch_paths().1,
        ));
        register_extensions(&root, &["1.0.0"]);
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

        let newest = extension_directory(&root, "2.0.0");
        fs::create_dir_all(&newest).unwrap();
        fs::write(newest.join("package.json"), "{}").unwrap();
        register_extensions(&root, &["2.0.0"]);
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

    #[tokio::test]
    async fn registry_rollback_revalidates_older_active_codex_without_scanning() {
        let temp = temporary_directory();
        let root = temp.path();
        for version in ["1.0.0", "2.0.0", "3.0.0"] {
            let directory = extension_directory(root, version);
            fake_macho(&extension_executable_path(
                &directory,
                extension_arch_paths().1,
            ));
            fs::write(
                directory.join("package.json"),
                serde_json::json!({
                    "publisher": "openai", "name": "chatgpt", "version": version,
                })
                .to_string(),
            )
            .unwrap();
        }
        let cache = DiscoveryCache::default();
        let verifier = Arc::new(MockVerifier::new());
        let context = SearchContext {
            home: None,
            path: None,
            extensions: Some(root.into()),
            cwd: "/".into(),
        };
        assert!(
            extension_candidate(root, verifier.as_ref(), &control())
                .unwrap()
                .is_none()
        );
        register_extensions(root, &["2.0.0"]);
        let resolve = || {
            cache.resolve_using(
                None,
                CancellationToken::new(),
                context.clone(),
                verifier.clone(),
                Instant::now(),
            )
        };
        let first = resolve().await.unwrap();
        assert_eq!(
            first.extension_root.as_deref(),
            Some(extension_directory(root, "2.0.0").as_path())
        );
        assert_eq!(resolve().await.unwrap(), first);
        assert_eq!(verifier.0.load(Ordering::SeqCst), 1);

        register_extensions(root, &["1.0.0", "2.0.0"]);
        let obsolete = extension_directory(root, "2.0.0");
        fs::write(
            root.join(".obsolete"),
            serde_json::json!({
                obsolete.file_name().unwrap().to_str().unwrap(): true,
            })
            .to_string(),
        )
        .unwrap();
        let rollback = resolve().await.unwrap();
        assert_eq!(
            rollback.extension_root.as_deref(),
            Some(extension_directory(root, "1.0.0").as_path())
        );
        assert_eq!(verifier.0.load(Ordering::SeqCst), 2);
        fs::write(root.join(".obsolete"), "{}").unwrap();
        assert_eq!(
            resolve().await.unwrap_err().code,
            "codex_extension_ambiguous"
        );
        assert_eq!(verifier.0.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn executable_replaced_during_compatibility_check_is_not_returned() {
        struct ReplaceExecutable;

        impl ExecutableVerifier for ReplaceExecutable {
            fn verify_signature(
                &self,
                _: &Path,
                _: &DiscoveryControl,
            ) -> Result<(), DiscoveryError> {
                Ok(())
            }

            fn supports_app_server(
                &self,
                path: &Path,
                _: &DiscoveryControl,
            ) -> Result<(), DiscoveryError> {
                let replacement = path.with_extension("replacement");
                fake_macho(&replacement);
                fs::rename(replacement, path).unwrap();
                Ok(())
            }
        }

        let temp = temporary_directory();
        let executable = temp.path().join("codex");
        fake_macho(&executable);
        let failure = DiscoveryCache::default()
            .resolve_using(
                Some(executable.to_string_lossy().into_owned()),
                CancellationToken::new(),
                SearchContext {
                    home: None,
                    path: None,
                    extensions: None,
                    cwd: "/".into(),
                },
                Arc::new(ReplaceExecutable),
                Instant::now(),
            )
            .await
            .unwrap_err();
        assert_eq!(failure.code, "codex_untrusted");
    }

    #[tokio::test]
    async fn registry_replaced_during_verification_is_not_cached() {
        struct ReplaceRegistry(PathBuf);

        impl ExecutableVerifier for ReplaceRegistry {
            fn verify_signature(
                &self,
                _: &Path,
                _: &DiscoveryControl,
            ) -> Result<(), DiscoveryError> {
                let replacement = self.0.with_extension("replacement");
                fs::write(&replacement, "[]").unwrap();
                fs::rename(replacement, &self.0).unwrap();
                Ok(())
            }

            fn supports_app_server(
                &self,
                _: &Path,
                _: &DiscoveryControl,
            ) -> Result<(), DiscoveryError> {
                Ok(())
            }
        }

        let temp = temporary_directory();
        let root = temp.path();
        let directory = extension_directory(root, "1.0.0");
        fake_macho(&extension_executable_path(
            &directory,
            extension_arch_paths().1,
        ));
        fs::write(
            directory.join("package.json"),
            r#"{"publisher":"openai","name":"chatgpt","version":"1.0.0"}"#,
        )
        .unwrap();
        register_extensions(root, &["1.0.0"]);
        let context = SearchContext {
            home: None,
            path: None,
            extensions: Some(root.into()),
            cwd: "/".into(),
        };
        let cache = DiscoveryCache::default();
        let before = cache
            .resolve_using(
                None,
                CancellationToken::new(),
                context.clone(),
                Arc::new(ReplaceRegistry(root.join("extensions.json"))),
                Instant::now(),
            )
            .await;
        assert_eq!(before.unwrap_err().code, "codex_untrusted");
        assert!(cache.state.lock().unwrap().executable.is_none());

        let verifier = Arc::new(MockVerifier::new());
        let next = cache
            .resolve_using(
                None,
                CancellationToken::new(),
                context,
                verifier.clone(),
                Instant::now() + FAILURE_RETRY_DELAY,
            )
            .await;
        assert_eq!(next.unwrap_err().code, "codex_unavailable");
        assert_eq!(verifier.0.load(Ordering::SeqCst), 0);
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
