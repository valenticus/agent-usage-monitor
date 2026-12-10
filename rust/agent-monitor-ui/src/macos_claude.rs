//! Secure discovery and compatibility checks for the macOS Claude CLI.
//! Provider precedence and Anthropic extension identity are specific to this
//! module; low-level executable and process checks are shared with Codex.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::claude_refresher::ClaudeRefreshFailure;
use crate::macos_discovery::{
    BoundedCommandFailure, DirectoryTrustError, FileIdentity, current_architecture,
    directory_trust, extension_metadata_matches, macho_architectures, read_extension_metadata,
    run_bounded_command, run_bounded_command_with_options, trusted_directory,
};
use tokio_util::sync::CancellationToken;

const ANTHROPIC_TEAM_ID: &str = "Q6L2SF6YDW";
const ANTHROPIC_CODE_IDENTIFIER: &str = "com.anthropic.claude-code";
const EXTENSION_PUBLISHER: &str = "Anthropic";
const EXTENSION_NAME: &str = "claude-code";
const EXTENSION_DIRECTORY_PREFIX: &str = "anthropic.claude-code-";
const DISCOVERY_DEADLINE: Duration = Duration::from_secs(120);
const CLEANUP_GRACE: Duration = Duration::from_secs(2);
const FAILURE_RETRY_DELAY: Duration = Duration::from_secs(30);
const VERIFICATION_DEADLINE: Duration = Duration::from_secs(90);
const COMPATIBILITY_DEADLINE: Duration = Duration::from_secs(6);
const PATH_ENTRY_LIMIT: usize = 128;
const EXTENSION_ENTRY_LIMIT: usize = 1024;
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
const MAX_EXTENSION_REGISTRY_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiscoveryError {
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
    Cancelled,
    Internal,
}

impl DiscoveryError {
    fn refresh_failure(self) -> ClaudeRefreshFailure {
        match self {
            Self::Missing => ClaudeRefreshFailure::CliMissing,
            Self::InvalidOverride => ClaudeRefreshFailure::InvalidOverride,
            Self::PermissionDenied => ClaudeRefreshFailure::PermissionDenied,
            Self::UnsafeExecutable
            | Self::InvalidExtension
            | Self::AmbiguousExtension
            | Self::InvalidSignature => ClaudeRefreshFailure::UntrustedExecutable,
            Self::UnsupportedExecutable => ClaudeRefreshFailure::UnsupportedExecutable,
            Self::Incompatible => ClaudeRefreshFailure::IncompatibleCli,
            Self::Timeout => ClaudeRefreshFailure::Timeout,
            Self::Cancelled => ClaudeRefreshFailure::Cancelled,
            Self::Internal => ClaudeRefreshFailure::DiscoveryFailure,
        }
    }
}

#[derive(Debug, Clone)]
struct SearchContext {
    home: Option<PathBuf>,
    path: Option<OsString>,
    extension_catalog: Option<PathBuf>,
    cwd: PathBuf,
}

impl SearchContext {
    fn from_environment() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        Self {
            extension_catalog: home.as_ref().map(|home| home.join(".vscode/extensions")),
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

trait ExecutableVerifier: Send + Sync + 'static {
    fn verify_signature(
        &self,
        executable: &Path,
        control: &DiscoveryControl,
    ) -> Result<(), DiscoveryError>;
    fn supports_usage_command(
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
        let args = signature_arguments(executable);
        let started = Instant::now();
        let result = run_bounded_command(
            Path::new("/usr/bin/codesign"),
            &args,
            &control.cancellation,
            control.deadline,
            VERIFICATION_DEADLINE,
        );
        let success = result.as_ref().is_ok_and(|status| status.success());
        self.trace_stage("signature", started, success);
        result.map_err(map_command_failure)?;
        if success {
            Ok(())
        } else {
            Err(DiscoveryError::InvalidSignature)
        }
    }

    fn supports_usage_command(
        &self,
        executable: &Path,
        control: &DiscoveryControl,
    ) -> Result<(), DiscoveryError> {
        self.invocations.fetch_add(1, Ordering::Relaxed);
        // Discovery does not intentionally access Claude credentials or
        // settings. Help and version run with a cleared environment and
        // temporary user directories, but this does not guarantee Keychain
        // isolation.
        let temporary = tempfile::Builder::new()
            .prefix("aum-claude-check-")
            .tempdir()
            .map_err(|_| DiscoveryError::Internal)?;
        let version = run_compatibility_check(
            executable,
            CompatibilityCheck::Version,
            temporary.path(),
            control,
            self.trace_timings,
        )?;
        if !version.success() {
            return Err(DiscoveryError::Incompatible);
        }
        let help = run_compatibility_check(
            executable,
            CompatibilityCheck::Help,
            temporary.path(),
            control,
            self.trace_timings,
        )?;
        if help.success() {
            Ok(())
        } else {
            Err(DiscoveryError::Incompatible)
        }
    }
}

impl SystemExecutableVerifier {
    fn trace_stage(&self, stage: &str, started: Instant, success: bool) {
        if self.trace_timings {
            eprintln!(
                "CLAUDE_DISCOVERY: stage={stage} duration_ms={} result={}",
                started.elapsed().as_millis(),
                if success { "success" } else { "failed" }
            );
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompatibilityCheck {
    Version,
    Help,
}

struct CompatibilityInvocation {
    arguments: Vec<OsString>,
    environment: Vec<(OsString, OsString)>,
    current_directory: PathBuf,
    clear_environment: bool,
}

fn signature_requirement() -> String {
    format!(
        "anchor apple generic and identifier \"{ANTHROPIC_CODE_IDENTIFIER}\" and certificate leaf[subject.OU] = \"{ANTHROPIC_TEAM_ID}\""
    )
}

fn signature_arguments(executable: &Path) -> Vec<OsString> {
    vec![
        OsString::from("--verify"),
        OsString::from("--strict"),
        OsString::from("--all-architectures"),
        OsString::from(format!("-R={}", signature_requirement())),
        executable.as_os_str().to_owned(),
    ]
}

fn compatibility_invocation(
    check: CompatibilityCheck,
    temporary_home: &Path,
) -> CompatibilityInvocation {
    let arguments = match check {
        CompatibilityCheck::Version => vec![OsString::from("--version")],
        CompatibilityCheck::Help => vec![
            OsString::from("-p"),
            OsString::from("--no-session-persistence"),
            OsString::from("--help"),
        ],
    };
    let home = temporary_home.as_os_str().to_owned();
    CompatibilityInvocation {
        arguments,
        environment: vec![
            (OsString::from("HOME"), home.clone()),
            (OsString::from("CLAUDE_CONFIG_DIR"), home.clone()),
            (OsString::from("XDG_CONFIG_HOME"), home.clone()),
            (OsString::from("TMPDIR"), home),
            (
                OsString::from("PATH"),
                OsString::from("/usr/bin:/bin:/usr/sbin:/sbin"),
            ),
            (OsString::from("DISABLE_AUTOUPDATER"), OsString::from("1")),
        ],
        current_directory: temporary_home.to_path_buf(),
        clear_environment: true,
    }
}

fn run_compatibility_check(
    executable: &Path,
    check: CompatibilityCheck,
    temporary_home: &Path,
    control: &DiscoveryControl,
    trace_timings: bool,
) -> Result<std::process::ExitStatus, DiscoveryError> {
    let invocation = compatibility_invocation(check, temporary_home);
    let started = Instant::now();
    let result = run_bounded_command_with_options(
        executable,
        &invocation.arguments,
        &control.cancellation,
        control.deadline,
        COMPATIBILITY_DEADLINE,
        crate::macos_discovery::BoundedCommandOptions {
            environment: &invocation.environment,
            current_directory: Some(&invocation.current_directory),
            clear_environment: invocation.clear_environment,
        },
    )
    .map_err(map_command_failure);
    let success = result.as_ref().is_ok_and(|status| status.success());
    if trace_timings {
        let name = match check {
            CompatibilityCheck::Version => "version",
            CompatibilityCheck::Help => "help",
        };
        eprintln!(
            "CLAUDE_DISCOVERY: stage={name} duration_ms={} result={}",
            started.elapsed().as_millis(),
            if success { "success" } else { "failed" }
        );
    }
    result
}

fn map_command_failure(failure: BoundedCommandFailure) -> DiscoveryError {
    match failure {
        BoundedCommandFailure::Cancelled => DiscoveryError::Cancelled,
        BoundedCommandFailure::DiscoveryDeadline => DiscoveryError::Timeout,
        BoundedCommandFailure::CommandDeadline => DiscoveryError::Timeout,
        BoundedCommandFailure::Spawn
        | BoundedCommandFailure::ProcessState
        | BoundedCommandFailure::Reap => DiscoveryError::Internal,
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
    extension_root: Option<PathBuf>,
    extension_identity: Option<FileIdentity>,
    extension_manifest_identity: Option<FileIdentity>,
    extension_catalog: Option<PathBuf>,
    extension_catalog_identity: Option<FileIdentity>,
    extension_registry_identity: Option<FileIdentity>,
    obsolete_registry_identity: Option<FileIdentity>,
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
            && match (&self.extension_catalog, &self.extension_catalog_identity) {
                (Some(root), Some(identity)) => FileIdentity::read(root).as_ref() == Some(identity),
                (None, None) => true,
                _ => false,
            }
            && self.extension_catalog.as_ref().is_none_or(|root| {
                extension_metadata_matches(
                    &root.join("extensions.json"),
                    self.extension_registry_identity.as_ref(),
                ) && extension_metadata_matches(
                    &root.join(".obsolete"),
                    self.obsolete_registry_identity.as_ref(),
                )
            })
    }
}

#[derive(Default)]
struct CacheState {
    executable: Option<DiscoveredExecutable>,
    failure: Option<DiscoveryError>,
    retry_at: Option<Instant>,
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
            return Err(DiscoveryError::Cancelled);
        }
        {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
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
                let _ = tokio::time::timeout(CLEANUP_GRACE, &mut task).await;
                return Err(DiscoveryError::Cancelled);
            }
            result = tokio::time::timeout(DISCOVERY_DEADLINE + CLEANUP_GRACE, &mut task) => {
                match result {
                    Ok(Ok(result)) => result,
                    Ok(Err(_)) => Err(DiscoveryError::Internal),
                    Err(_) => {
                        discovery_cancellation.cancel();
                        let _ = tokio::time::timeout(CLEANUP_GRACE, &mut task).await;
                        Err(DiscoveryError::Timeout)
                    }
                }
            }
        };

        let result = result.and_then(|executable| {
            executable
                .still_current()
                .then_some(executable)
                .ok_or(DiscoveryError::UnsafeExecutable)
        });
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        match result {
            Ok(executable) => {
                state.executable = Some(executable.clone());
                state.failure = None;
                state.retry_at = None;
                Ok(executable)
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

#[cfg(debug_assertions)]
pub(super) struct DiscoveryDiagnostic {
    pub source: &'static str,
    pub architecture: &'static str,
    pub version: Option<String>,
    pub discovery_ms: u128,
    pub cache_ms: u128,
    pub cache_reused: bool,
}

pub(super) struct MacosClaudeDiscovery {
    override_path: Option<String>,
    cache: DiscoveryCache,
}

impl MacosClaudeDiscovery {
    pub(super) fn new(override_path: Option<String>) -> Self {
        Self {
            override_path,
            cache: DiscoveryCache::default(),
        }
    }

    pub(super) async fn resolve(
        &self,
        cancellation: CancellationToken,
    ) -> Result<PathBuf, ClaudeRefreshFailure> {
        self.cache
            .resolve(self.override_path.clone(), cancellation)
            .await
            .map(|found| found.path)
            .map_err(DiscoveryError::refresh_failure)
    }

    #[cfg(debug_assertions)]
    pub(super) async fn diagnose(
        &self,
        cancellation: CancellationToken,
    ) -> Result<DiscoveryDiagnostic, ClaudeRefreshFailure> {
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
            .await
            .map_err(DiscoveryError::refresh_failure)?;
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
            .await
            .map_err(DiscoveryError::refresh_failure)?;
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
            return Err(DiscoveryError::InvalidOverride);
        }
        let candidate = Path::new(value);
        if points_into_extension(candidate, context) {
            let Some(found) = extension_candidate(context, verifier, control)? else {
                return Err(DiscoveryError::InvalidOverride);
            };
            if fs::canonicalize(candidate).ok().as_deref() != Some(found.path.as_path()) {
                return Err(DiscoveryError::InvalidOverride);
            }
            return Ok(found);
        }
        let found = validate_candidate(candidate, "override", None).map_err(|error| {
            if error == DiscoveryError::Missing {
                DiscoveryError::InvalidOverride
            } else {
                error
            }
        })?;
        verifier.supports_usage_command(&found.path, control)?;
        return Ok(found);
    }

    let mut last_failure = None;
    for candidate in standalone_candidates(context) {
        control.check()?;
        if !candidate.exists() || points_into_extension(&candidate, context) {
            continue;
        }
        match validate_candidate(&candidate, "standalone", None) {
            Ok(found) => match verifier.supports_usage_command(&found.path, control) {
                Ok(()) => return Ok(found),
                Err(failure) => last_failure = Some(failure),
            },
            Err(failure) => last_failure = Some(failure),
        }
    }

    for candidate in path_candidates(context, control)? {
        control.check()?;
        if points_into_extension(&candidate, context) {
            continue;
        }
        match validate_candidate(&candidate, "path", None) {
            Ok(found) => match verifier.supports_usage_command(&found.path, control) {
                Ok(()) => return Ok(found),
                Err(failure) => last_failure = Some(failure),
            },
            Err(failure) => last_failure = Some(failure),
        }
    }

    if let Some(found) = extension_candidate(context, verifier, control)? {
        return Ok(found);
    }
    Err(last_failure.unwrap_or(DiscoveryError::Missing))
}

fn standalone_candidates(context: &SearchContext) -> Vec<PathBuf> {
    let mut candidates = vec![
        PathBuf::from("/opt/local/bin/claude"),
        PathBuf::from("/opt/homebrew/bin/claude"),
        PathBuf::from("/usr/local/bin/claude"),
    ];
    if let Some(home) = &context.home {
        candidates.insert(0, home.join(".claude/local/claude"));
        candidates.insert(0, home.join(".local/bin/claude"));
    }
    candidates
}

fn path_candidates(
    context: &SearchContext,
    control: &DiscoveryControl,
) -> Result<Vec<PathBuf>, DiscoveryError> {
    let Some(path) = context.path.as_deref() else {
        return Ok(Vec::new());
    };
    let extension_root = context
        .extension_catalog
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
            Ok(canonical) => canonical,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(DiscoveryError::PermissionDenied);
            }
            Err(_) => continue,
        };
        if canonical == cwd
            || extension_root
                .as_ref()
                .is_some_and(|root| canonical.starts_with(root))
        {
            continue;
        }
        match directory_trust(&canonical) {
            Ok(()) => {}
            Err(DirectoryTrustError::PermissionDenied) => {
                return Err(DiscoveryError::PermissionDenied);
            }
            Err(DirectoryTrustError::Untrusted) => continue,
        }
        candidates.push(directory.join("claude"));
    }
    Ok(candidates)
}

fn points_into_extension(candidate: &Path, context: &SearchContext) -> bool {
    context
        .extension_catalog
        .as_deref()
        .and_then(|root| fs::canonicalize(root).ok())
        .zip(fs::canonicalize(candidate).ok())
        .is_some_and(|(root, path)| path.starts_with(root))
}

fn validate_candidate(
    candidate: &Path,
    source: &'static str,
    extension_root: Option<&Path>,
) -> Result<DiscoveredExecutable, DiscoveryError> {
    if !candidate.is_absolute() {
        return Err(DiscoveryError::UnsafeExecutable);
    }
    let metadata = fs::metadata(candidate).map_err(map_candidate_io_error)?;
    if !metadata.is_file() {
        return Err(DiscoveryError::UnsupportedExecutable);
    }
    if metadata.permissions().mode() & 0o111 == 0 {
        return Err(DiscoveryError::PermissionDenied);
    }
    let canonical = fs::canonicalize(candidate).map_err(map_candidate_io_error)?;
    let uid = unsafe { libc::geteuid() };
    if (metadata.uid() != uid && metadata.uid() != 0) || metadata.mode() & 0o022 != 0 {
        return Err(DiscoveryError::UnsafeExecutable);
    }
    let canonical_extension = if let Some(root) = extension_root {
        let canonical_root =
            fs::canonicalize(root).map_err(|_| DiscoveryError::InvalidExtension)?;
        if !canonical.starts_with(&canonical_root) {
            return Err(DiscoveryError::InvalidExtension);
        }
        Some(canonical_root)
    } else {
        None
    };
    let parent = canonical.parent().ok_or(DiscoveryError::UnsafeExecutable)?;
    match directory_trust(parent) {
        Ok(()) => {}
        Err(DirectoryTrustError::PermissionDenied) => return Err(DiscoveryError::PermissionDenied),
        Err(DirectoryTrustError::Untrusted) => return Err(DiscoveryError::UnsafeExecutable),
    }
    let architectures = macho_architectures(&canonical).map_err(|error| {
        if error.kind() == std::io::ErrorKind::PermissionDenied {
            DiscoveryError::PermissionDenied
        } else {
            DiscoveryError::UnsupportedExecutable
        }
    })?;
    let architecture = current_architecture();
    if !architectures.contains(&architecture) {
        return Err(DiscoveryError::UnsupportedExecutable);
    }
    let file_identity = FileIdentity::read(&canonical).ok_or(DiscoveryError::Missing)?;
    let extension_identity = canonical_extension.as_deref().and_then(FileIdentity::read);
    if canonical_extension.is_some() && extension_identity.is_none() {
        return Err(DiscoveryError::InvalidExtension);
    }
    let extension_manifest_identity = canonical_extension
        .as_deref()
        .and_then(|root| FileIdentity::read(&root.join("package.json")));
    if canonical_extension.is_some() && extension_manifest_identity.is_none() {
        return Err(DiscoveryError::InvalidExtension);
    }
    Ok(DiscoveredExecutable {
        path: canonical,
        source_path: candidate.to_path_buf(),
        source,
        architecture,
        version: None,
        file_identity,
        extension_root: canonical_extension,
        extension_identity,
        extension_manifest_identity,
        extension_catalog: None,
        extension_catalog_identity: None,
        extension_registry_identity: None,
        obsolete_registry_identity: None,
    })
}

fn map_candidate_io_error(error: std::io::Error) -> DiscoveryError {
    match error.kind() {
        std::io::ErrorKind::NotFound => DiscoveryError::Missing,
        std::io::ErrorKind::PermissionDenied => DiscoveryError::PermissionDenied,
        _ => DiscoveryError::Internal,
    }
}

fn extension_candidate(
    context: &SearchContext,
    verifier: &dyn ExecutableVerifier,
    control: &DiscoveryControl,
) -> Result<Option<DiscoveredExecutable>, DiscoveryError> {
    let Some(root) = context.extension_catalog.as_deref() else {
        return Ok(None);
    };
    let canonical_catalog = match fs::canonicalize(root) {
        Ok(catalog) => catalog,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(DiscoveryError::PermissionDenied);
        }
        Err(_) => return Err(DiscoveryError::InvalidExtension),
    };
    match directory_trust(&canonical_catalog) {
        Ok(()) => {}
        Err(DirectoryTrustError::PermissionDenied) => return Err(DiscoveryError::PermissionDenied),
        Err(DirectoryTrustError::Untrusted) => return Err(DiscoveryError::UnsafeExecutable),
    }
    let registry_path = canonical_catalog.join("extensions.json");
    let (registry_bytes, registry_identity) = match read_bounded_registry(&registry_path) {
        Ok(document) => document,
        Err(DiscoveryError::Missing) => return Ok(None),
        Err(error) => return Err(error),
    };
    let registry: serde_json::Value =
        serde_json::from_slice(&registry_bytes).map_err(|_| DiscoveryError::InvalidExtension)?;
    let entries = registry
        .as_array()
        .ok_or(DiscoveryError::InvalidExtension)?;
    if entries.len() > EXTENSION_ENTRY_LIMIT {
        return Err(DiscoveryError::InvalidExtension);
    }
    let (obsolete, obsolete_identity) = read_obsolete_registry(&canonical_catalog)?;
    let suffix = if cfg!(target_arch = "x86_64") {
        "darwin-x64"
    } else if cfg!(target_arch = "aarch64") {
        "darwin-arm64"
    } else {
        return Err(DiscoveryError::Incompatible);
    };
    let platform_suffix = format!("-{suffix}");
    let mut versions = Vec::new();
    for entry in entries {
        control.check()?;
        if entry
            .get("identifier")
            .and_then(|identifier| identifier.get("id"))
            .and_then(serde_json::Value::as_str)
            .is_none_or(|id| !id.eq_ignore_ascii_case("anthropic.claude-code"))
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
        if relative.components().count() != 1
            || !relative
                .components()
                .all(|component| matches!(component, std::path::Component::Normal(_)))
        {
            return Err(DiscoveryError::InvalidExtension);
        }
        let Some(folder_version) = relative
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix(EXTENSION_DIRECTORY_PREFIX))
            .and_then(|rest| rest.strip_suffix(&platform_suffix))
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
    versions.sort_by(|left, right| version_precedence(&right.0, &left.0));
    let Some((version, version_text, directory, relative_location)) = versions.first() else {
        return Ok(None);
    };
    if obsolete.get(relative_location).copied().unwrap_or(false) {
        return Err(DiscoveryError::InvalidExtension);
    }
    if versions.get(1).is_some_and(|candidate| {
        !obsolete.get(&candidate.3).copied().unwrap_or(false)
            && version_precedence(&candidate.0, version).is_eq()
    }) {
        return Err(DiscoveryError::AmbiguousExtension);
    }
    if versions
        .iter()
        .filter(|candidate| !obsolete.get(&candidate.3).copied().unwrap_or(false))
        .count()
        != 1
    {
        return Err(DiscoveryError::AmbiguousExtension);
    }
    control.check()?;
    let manifest_path = directory.join("package.json");
    let (bytes, manifest_identity) = read_extension_metadata(&manifest_path, MAX_MANIFEST_BYTES)
        .map_err(map_extension_metadata_error)?;
    let manifest: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| DiscoveryError::InvalidExtension)?;
    if manifest.get("publisher").and_then(|value| value.as_str()) != Some(EXTENSION_PUBLISHER)
        || manifest.get("name").and_then(|value| value.as_str()) != Some(EXTENSION_NAME)
        || manifest.get("version").and_then(|value| value.as_str()) != Some(version_text.as_str())
    {
        return Err(DiscoveryError::InvalidExtension);
    }
    let canonical_directory = fs::canonicalize(directory).map_err(map_candidate_io_error)?;
    if !canonical_directory.starts_with(&canonical_catalog)
        || !trusted_directory(&canonical_catalog)
        || !trusted_directory(&canonical_directory)
    {
        return Err(DiscoveryError::UnsafeExecutable);
    }
    let executable = canonical_directory.join("resources/native-binary/claude");
    let mut found =
        validate_candidate(&executable, "vscode-extension", Some(&canonical_directory))?;
    found.version = Some(version_text.clone());
    found.extension_catalog = Some(canonical_catalog.clone());
    found.extension_catalog_identity =
        Some(FileIdentity::read(&canonical_catalog).ok_or(DiscoveryError::InvalidExtension)?);
    found.extension_manifest_identity = Some(manifest_identity);
    found.extension_registry_identity = Some(registry_identity);
    found.obsolete_registry_identity = obsolete_identity;
    verifier.verify_signature(&found.path, control)?;
    verifier.supports_usage_command(&found.path, control)?;
    Ok(Some(found))
}

fn map_extension_metadata_error(error: std::io::Error) -> DiscoveryError {
    match error.kind() {
        std::io::ErrorKind::NotFound => DiscoveryError::Missing,
        std::io::ErrorKind::PermissionDenied => DiscoveryError::PermissionDenied,
        _ => DiscoveryError::InvalidExtension,
    }
}

fn read_bounded_registry(path: &Path) -> Result<(Vec<u8>, FileIdentity), DiscoveryError> {
    read_extension_metadata(path, MAX_EXTENSION_REGISTRY_BYTES)
        .map_err(map_extension_metadata_error)
}

fn read_obsolete_registry(
    catalog: &Path,
) -> Result<
    (
        std::collections::HashMap<String, bool>,
        Option<FileIdentity>,
    ),
    DiscoveryError,
> {
    let (bytes, identity) = match read_bounded_registry(&catalog.join(".obsolete")) {
        Ok(document) => document,
        Err(DiscoveryError::Missing) => return Ok(Default::default()),
        Err(error) => return Err(error),
    };
    let entries: std::collections::HashMap<String, bool> =
        serde_json::from_slice(&bytes).map_err(|_| DiscoveryError::InvalidExtension)?;
    if entries.len() > EXTENSION_ENTRY_LIMIT {
        return Err(DiscoveryError::InvalidExtension);
    }
    Ok((entries, Some(identity)))
}

fn version_precedence(left: &semver::Version, right: &semver::Version) -> std::cmp::Ordering {
    left.major
        .cmp(&right.major)
        .then_with(|| left.minor.cmp(&right.minor))
        .then_with(|| left.patch.cmp(&right.patch))
        .then_with(|| left.pre.cmp(&right.pre))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MockVerifier {
        signature_ok: bool,
        compatible: bool,
        calls: AtomicUsize,
    }

    impl MockVerifier {
        fn new() -> Self {
            Self {
                signature_ok: true,
                compatible: true,
                calls: AtomicUsize::new(0),
            }
        }
    }

    impl ExecutableVerifier for MockVerifier {
        fn verify_signature(
            &self,
            _executable: &Path,
            control: &DiscoveryControl,
        ) -> Result<(), DiscoveryError> {
            control.check()?;
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.signature_ok
                .then_some(())
                .ok_or(DiscoveryError::InvalidSignature)
        }

        fn supports_usage_command(
            &self,
            _executable: &Path,
            control: &DiscoveryControl,
        ) -> Result<(), DiscoveryError> {
            control.check()?;
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.compatible
                .then_some(())
                .ok_or(DiscoveryError::Incompatible)
        }
    }

    fn control() -> DiscoveryControl {
        DiscoveryControl {
            cancellation: CancellationToken::new(),
            deadline: Instant::now() + DISCOVERY_DEADLINE,
        }
    }

    fn context(home: Option<PathBuf>, path: Option<OsString>, cwd: PathBuf) -> SearchContext {
        let extension_catalog = home.as_ref().map(|home| home.join(".vscode/extensions"));
        SearchContext {
            home,
            path,
            extension_catalog,
            cwd,
        }
    }

    fn make_macho(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut bytes = vec![0u8; 32];
        bytes[0..4].copy_from_slice(&0xfeedfacfu32.to_le_bytes());
        let cpu = if current_architecture() == "x86_64" {
            0x01000007i32
        } else {
            0x0100000ci32
        };
        bytes[4..8].copy_from_slice(&cpu.to_le_bytes());
        fs::write(path, bytes).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn extension(root: &Path, version: &str) -> PathBuf {
        let platform = if cfg!(target_arch = "x86_64") {
            "darwin-x64"
        } else {
            "darwin-arm64"
        };
        let directory = root.join(format!("anthropic.claude-code-{version}-{platform}"));
        fs::create_dir_all(directory.join("resources/native-binary")).unwrap();
        fs::write(
            directory.join("package.json"),
            format!(r#"{{"publisher":"Anthropic","name":"claude-code","version":"{version}"}}"#),
        )
        .unwrap();
        make_macho(&directory.join("resources/native-binary/claude"));
        let relative_location = directory
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let registry_path = root.join("extensions.json");
        let mut registry: Vec<serde_json::Value> = fs::read(&registry_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let obsolete_path = root.join(".obsolete");
        let mut obsolete: serde_json::Map<String, serde_json::Value> = fs::read(&obsolete_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        for existing in &registry {
            if let Some(location) = existing
                .get("relativeLocation")
                .and_then(serde_json::Value::as_str)
            {
                obsolete.insert(location.to_owned(), serde_json::Value::Bool(true));
            }
        }
        obsolete.remove(&relative_location);
        registry.push(serde_json::json!({
            "identifier": { "id": "anthropic.claude-code" },
            "version": version,
            "relativeLocation": relative_location,
        }));
        fs::write(&registry_path, serde_json::to_vec(&registry).unwrap()).unwrap();
        fs::write(&obsolete_path, serde_json::to_vec(&obsolete).unwrap()).unwrap();
        directory
    }

    #[test]
    fn discovery_commands_are_exact_and_never_request_usage_or_send_prompts() {
        let temporary = tempfile::tempdir().unwrap();
        let version = compatibility_invocation(CompatibilityCheck::Version, temporary.path());
        let help = compatibility_invocation(CompatibilityCheck::Help, temporary.path());
        assert_eq!(version.arguments, [OsString::from("--version")]);
        assert_eq!(
            help.arguments,
            [
                OsString::from("-p"),
                OsString::from("--no-session-persistence"),
                OsString::from("--help"),
            ]
        );
        for invocation in [&version, &help] {
            let arguments = invocation
                .arguments
                .iter()
                .map(|argument| argument.to_string_lossy())
                .collect::<Vec<_>>();
            assert!(!arguments.iter().any(|argument| *argument == "/usage"));
            assert!(!arguments.iter().any(|argument| argument.contains("prompt")));
            assert!(invocation.clear_environment);
            assert_eq!(invocation.current_directory, temporary.path());
        }
    }

    #[test]
    fn compatibility_environment_is_isolated_and_temporary() {
        let temporary_path = {
            let temporary = tempfile::Builder::new()
                .prefix("aum-claude-check-test-")
                .tempdir()
                .unwrap();
            let path = temporary.path().to_path_buf();
            for check in [CompatibilityCheck::Version, CompatibilityCheck::Help] {
                let invocation = compatibility_invocation(check, &path);
                let environment = invocation
                    .environment
                    .iter()
                    .map(|(key, value)| {
                        (
                            key.to_string_lossy().into_owned(),
                            value.to_string_lossy().into_owned(),
                        )
                    })
                    .collect::<std::collections::BTreeMap<_, _>>();
                assert_eq!(
                    environment.get("HOME"),
                    Some(&path.to_string_lossy().into_owned())
                );
                assert_eq!(
                    environment.get("CLAUDE_CONFIG_DIR"),
                    Some(&path.to_string_lossy().into_owned())
                );
                assert_eq!(
                    environment.get("XDG_CONFIG_HOME"),
                    Some(&path.to_string_lossy().into_owned())
                );
                assert_eq!(
                    environment.get("TMPDIR"),
                    Some(&path.to_string_lossy().into_owned())
                );
                assert_eq!(environment.len(), 6);
                assert!(!environment.contains_key("ANTHROPIC_API_KEY"));
                assert!(!environment.contains_key("CLAUDE_CODE_OAUTH_TOKEN"));
                assert!(!environment.contains_key("AWS_SECRET_ACCESS_KEY"));
                assert!(invocation.clear_environment);
            }
            assert!(path.exists());
            path
        };
        assert!(!temporary_path.exists());
    }

    #[test]
    fn anthropic_signature_requirement_is_exact_and_distinct_from_codex() {
        assert_eq!(
            signature_requirement(),
            "anchor apple generic and identifier \"com.anthropic.claude-code\" and certificate leaf[subject.OU] = \"Q6L2SF6YDW\""
        );
        let arguments = signature_arguments(Path::new("/tmp/claude"));
        assert_eq!(arguments[0], "--verify");
        assert_eq!(arguments[1], "--strict");
        assert_eq!(arguments[2], "--all-architectures");
        assert_eq!(
            arguments[3],
            OsString::from(format!("-R={}", signature_requirement()))
        );
        assert!(signature_requirement().contains(ANTHROPIC_CODE_IDENTIFIER));
        assert!(signature_requirement().contains(ANTHROPIC_TEAM_ID));
        assert!(!signature_requirement().contains("2DC432GLL2"));
    }

    #[test]
    fn discovery_deadlines_and_signature_timeouts_map_to_timeout() {
        assert_eq!(
            map_command_failure(BoundedCommandFailure::CommandDeadline),
            DiscoveryError::Timeout
        );
        assert_eq!(
            map_command_failure(BoundedCommandFailure::DiscoveryDeadline),
            DiscoveryError::Timeout
        );
        assert_eq!(
            map_command_failure(BoundedCommandFailure::Cancelled),
            DiscoveryError::Cancelled
        );
        let expired = DiscoveryControl {
            cancellation: CancellationToken::new(),
            deadline: Instant::now() - Duration::from_secs(1),
        };
        assert_eq!(expired.check(), Err(DiscoveryError::Timeout));
        let cancelled = DiscoveryControl {
            cancellation: CancellationToken::new(),
            deadline: Instant::now() + Duration::from_secs(10),
        };
        cancelled.cancellation.cancel();
        assert_eq!(cancelled.check(), Err(DiscoveryError::Cancelled));
    }

    #[test]
    fn explicit_override_precedes_standalone_path_and_extension() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let override_path = temp.path().join("override/claude");
        let standalone = home.join(".local/bin/claude");
        let path_dir = temp.path().join("path");
        make_macho(&override_path);
        make_macho(&standalone);
        make_macho(&path_dir.join("claude"));
        let extensions = home.join(".vscode/extensions");
        let extension = extension(&extensions, "2.0.0");
        let verifier = MockVerifier::new();
        let found = discover_with(
            Some(override_path.to_str().unwrap()),
            &context(
                Some(home),
                Some(path_dir.into_os_string()),
                temp.path().to_path_buf(),
            ),
            &verifier,
            &control(),
        )
        .unwrap();
        assert_eq!(found.source, "override");
        assert!(fs::canonicalize(override_path).unwrap() == found.path);
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 1);
        assert!(extension.exists());
    }

    #[test]
    fn standalone_precedes_path_and_extension_fallback() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let standalone = home.join(".local/bin/claude");
        let path_dir = temp.path().join("path");
        make_macho(&standalone);
        make_macho(&path_dir.join("claude"));
        let _extension = extension(&home.join(".vscode/extensions"), "2.0.0");
        let found = discover_with(
            None,
            &context(
                Some(home),
                Some(path_dir.into_os_string()),
                temp.path().to_path_buf(),
            ),
            &MockVerifier::new(),
            &control(),
        )
        .unwrap();
        assert_eq!(found.source, "standalone");
    }

    #[test]
    fn trusted_absolute_path_candidate_precedes_extension_fallback() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let path_dir = temp.path().join("path");
        let path_cli = path_dir.join("claude");
        make_macho(&path_cli);
        extension(&home.join(".vscode/extensions"), "2.0.0");
        let found = discover_with(
            None,
            &context(
                Some(home),
                Some(path_dir.into_os_string()),
                temp.path().to_path_buf(),
            ),
            &MockVerifier::new(),
            &control(),
        )
        .unwrap();
        assert_eq!(found.source, "path");
        assert_eq!(found.path, fs::canonicalize(path_cli).unwrap());
    }

    #[test]
    fn invalid_explicit_override_fails_closed_without_using_path() {
        let temp = tempfile::tempdir().unwrap();
        let path_dir = temp.path().join("path");
        make_macho(&path_dir.join("claude"));
        let verifier = MockVerifier::new();
        let result = discover_with(
            Some("relative/claude"),
            &context(
                None,
                Some(path_dir.clone().into_os_string()),
                temp.path().to_path_buf(),
            ),
            &verifier,
            &control(),
        );
        assert_eq!(result.unwrap_err(), DiscoveryError::InvalidOverride);
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 0);

        let verifier = MockVerifier::new();
        let stale_override = temp.path().join("removed/claude");
        let result = discover_with(
            stale_override.to_str(),
            &context(
                None,
                Some(path_dir.into_os_string()),
                temp.path().to_path_buf(),
            ),
            &verifier,
            &control(),
        );
        assert_eq!(result.unwrap_err(), DiscoveryError::InvalidOverride);
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn relative_path_entries_and_current_directory_are_ignored() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path().join("cwd");
        make_macho(&cwd.join("claude"));
        let relative = PathBuf::from("relative");
        let path = std::env::join_paths([PathBuf::new(), relative, cwd.clone()]).unwrap();
        let failure = discover_with(
            None,
            &context(None, Some(path), cwd),
            &MockVerifier::new(),
            &control(),
        )
        .unwrap_err();
        assert_eq!(failure, DiscoveryError::Missing);
    }

    #[test]
    fn non_executable_and_incompatible_files_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let non_executable = temp.path().join("noexec/claude");
        make_macho(&non_executable);
        fs::set_permissions(&non_executable, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            validate_candidate(&non_executable, "override", None).unwrap_err(),
            DiscoveryError::PermissionDenied
        );
        let incompatible = temp.path().join("wrong-arch/claude");
        make_macho(&incompatible);
        let wrong_cpu = if current_architecture() == "x86_64" {
            0x0100000ci32
        } else {
            0x01000007i32
        };
        let mut bytes = fs::read(&incompatible).unwrap();
        bytes[4..8].copy_from_slice(&wrong_cpu.to_le_bytes());
        fs::write(&incompatible, bytes).unwrap();
        assert_eq!(
            validate_candidate(&incompatible, "override", None).unwrap_err(),
            DiscoveryError::UnsupportedExecutable
        );
    }

    #[test]
    fn extension_requires_exact_publisher_name_version_and_signature() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let catalog = home.join(".vscode/extensions");
        let directory = extension(&catalog, "2.1.334");
        let verifier = MockVerifier::new();
        let found = extension_candidate(
            &context(Some(home.clone()), None, temp.path().into()),
            &verifier,
            &control(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(found.version.as_deref(), Some("2.1.334"));
        assert_eq!(found.source, "vscode-extension");
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 2);

        fs::write(
            directory.join("package.json"),
            r#"{"publisher":"NotAnthropic","name":"claude-code","version":"2.1.334"}"#,
        )
        .unwrap();
        assert_eq!(
            extension_candidate(
                &context(Some(home), None, temp.path().into()),
                &MockVerifier::new(),
                &control()
            )
            .unwrap_err(),
            DiscoveryError::InvalidExtension
        );
    }

    #[test]
    fn signature_and_compatibility_failures_remain_distinct() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let catalog = home.join(".vscode/extensions");
        let directory = extension(&catalog, "2.1.334");
        let signature_rejecting = MockVerifier {
            signature_ok: false,
            compatible: true,
            calls: AtomicUsize::new(0),
        };
        assert_eq!(
            extension_candidate(
                &context(Some(home.clone()), None, temp.path().into()),
                &signature_rejecting,
                &control(),
            )
            .unwrap_err(),
            DiscoveryError::InvalidSignature
        );
        assert_eq!(signature_rejecting.calls.load(Ordering::SeqCst), 1);

        let incompatible = MockVerifier {
            signature_ok: true,
            compatible: false,
            calls: AtomicUsize::new(0),
        };
        assert_eq!(
            extension_candidate(
                &context(Some(home), None, temp.path().into()),
                &incompatible,
                &control(),
            )
            .unwrap_err(),
            DiscoveryError::Incompatible
        );
        assert_eq!(incompatible.calls.load(Ordering::SeqCst), 2);
        assert!(directory.exists());
    }

    #[test]
    fn equal_precedence_extension_versions_fail_closed() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let catalog = home.join(".vscode/extensions");
        let first = extension(&catalog, "2.1.334");
        let second = extension(&catalog, "2.1.334+duplicate");
        let obsolete: serde_json::Map<String, serde_json::Value> = [
            (
                first.file_name().unwrap().to_string_lossy().into_owned(),
                serde_json::Value::Bool(false),
            ),
            (
                second.file_name().unwrap().to_string_lossy().into_owned(),
                serde_json::Value::Bool(false),
            ),
        ]
        .into_iter()
        .collect();
        fs::write(
            catalog.join(".obsolete"),
            serde_json::to_vec(&obsolete).unwrap(),
        )
        .unwrap();
        assert_eq!(
            extension_candidate(
                &context(Some(home), None, temp.path().into()),
                &MockVerifier::new(),
                &control()
            )
            .unwrap_err(),
            DiscoveryError::AmbiguousExtension
        );
    }

    #[test]
    fn vscode_obsolete_entries_are_not_selected_or_used_as_fallbacks() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let catalog = home.join(".vscode/extensions");
        let older = extension(&catalog, "2.1.333");
        let current = extension(&catalog, "2.1.334");
        let selected = extension_candidate(
            &context(Some(home.clone()), None, temp.path().into()),
            &MockVerifier::new(),
            &control(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            selected.path,
            fs::canonicalize(current.join("resources/native-binary/claude")).unwrap()
        );

        let obsolete: serde_json::Map<String, serde_json::Value> = [
            (
                older.file_name().unwrap().to_string_lossy().into_owned(),
                serde_json::Value::Bool(true),
            ),
            (
                current.file_name().unwrap().to_string_lossy().into_owned(),
                serde_json::Value::Bool(true),
            ),
        ]
        .into_iter()
        .collect();
        fs::write(
            catalog.join(".obsolete"),
            serde_json::to_vec(&obsolete).unwrap(),
        )
        .unwrap();
        assert_eq!(
            extension_candidate(
                &context(Some(home), None, temp.path().into()),
                &MockVerifier::new(),
                &control(),
            )
            .unwrap_err(),
            DiscoveryError::InvalidExtension
        );
    }

    #[test]
    fn vscode_registry_selects_newer_active_when_older_entry_is_obsolete() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let catalog = home.join(".vscode/extensions");
        let older = extension(&catalog, "2.1.333");
        let newer = extension(&catalog, "2.1.334");
        let obsolete: serde_json::Map<String, serde_json::Value> = [
            (
                older.file_name().unwrap().to_string_lossy().into_owned(),
                serde_json::Value::Bool(true),
            ),
            (
                newer.file_name().unwrap().to_string_lossy().into_owned(),
                serde_json::Value::Bool(false),
            ),
        ]
        .into_iter()
        .collect();
        fs::write(
            catalog.join(".obsolete"),
            serde_json::to_vec(&obsolete).unwrap(),
        )
        .unwrap();

        let selected = extension_candidate(
            &context(Some(home), None, temp.path().into()),
            &MockVerifier::new(),
            &control(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            selected.path,
            fs::canonicalize(newer.join("resources/native-binary/claude")).unwrap()
        );
    }

    #[test]
    fn vscode_registry_with_multiple_active_versions_fails_closed() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let catalog = home.join(".vscode/extensions");
        let older = extension(&catalog, "2.1.333");
        let newer = extension(&catalog, "2.1.334");
        let obsolete: serde_json::Map<String, serde_json::Value> = [
            (
                older.file_name().unwrap().to_string_lossy().into_owned(),
                serde_json::Value::Bool(false),
            ),
            (
                newer.file_name().unwrap().to_string_lossy().into_owned(),
                serde_json::Value::Bool(false),
            ),
        ]
        .into_iter()
        .collect();
        fs::write(
            catalog.join(".obsolete"),
            serde_json::to_vec(&obsolete).unwrap(),
        )
        .unwrap();

        assert_eq!(
            extension_candidate(
                &context(Some(home), None, temp.path().into()),
                &MockVerifier::new(),
                &control(),
            )
            .unwrap_err(),
            DiscoveryError::AmbiguousExtension
        );
    }

    #[test]
    fn path_alias_into_extension_cannot_bypass_vendor_verification() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let catalog = home.join(".vscode/extensions");
        let selected = extension(&catalog, "2.1.334");
        let alias_dir = temp.path().join("path");
        fs::create_dir_all(&alias_dir).unwrap();
        symlink(
            selected.join("resources/native-binary/claude"),
            alias_dir.join("claude"),
        )
        .unwrap();
        let found = discover_with(
            None,
            &context(
                Some(home),
                Some(alias_dir.into_os_string()),
                temp.path().to_path_buf(),
            ),
            &MockVerifier::new(),
            &control(),
        )
        .unwrap();
        assert_eq!(found.source, "vscode-extension");
    }

    #[tokio::test]
    async fn extension_update_invalidates_the_cached_executable() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let catalog = home.join(".vscode/extensions");
        extension(&catalog, "2.1.333");
        let cache = DiscoveryCache::default();
        let verifier = Arc::new(MockVerifier::new());
        let context = context(Some(home), None, temp.path().to_path_buf());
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
        assert_eq!(first.version.as_deref(), Some("2.1.333"));
        extension(&catalog, "2.1.334");
        let second = cache
            .resolve_using(
                None,
                CancellationToken::new(),
                context,
                verifier,
                Instant::now(),
            )
            .await
            .unwrap();
        assert_eq!(second.version.as_deref(), Some("2.1.334"));
        assert_ne!(first.path, second.path);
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

            fn supports_usage_command(
                &self,
                _: &Path,
                _: &DiscoveryControl,
            ) -> Result<(), DiscoveryError> {
                Ok(())
            }
        }

        let temp = tempfile::Builder::new()
            .prefix("aum-claude-test-")
            .tempdir_in(std::env::var_os("HOME").unwrap())
            .unwrap();
        let context = context(Some(temp.path().into()), None, "/".into());
        let catalog = context.extension_catalog.as_ref().unwrap();
        extension(catalog, "2.1.334");
        let validator = Arc::new(ReplaceRegistry(catalog.join("extensions.json")));
        let result = DiscoveryCache::default()
            .resolve_using(
                None,
                CancellationToken::new(),
                context,
                validator,
                Instant::now(),
            )
            .await;
        assert_eq!(result.unwrap_err(), DiscoveryError::UnsafeExecutable);
    }

    #[tokio::test]
    async fn cached_resolution_reuses_signature_and_compatibility_verification() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let catalog = home.join(".vscode/extensions");
        extension(&catalog, "2.1.334");
        let cache = DiscoveryCache::default();
        let verifier = Arc::new(MockVerifier::new());
        let context = context(Some(home), None, temp.path().to_path_buf());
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
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 2);
        let second = cache
            .resolve_using(
                None,
                CancellationToken::new(),
                context,
                verifier.clone(),
                Instant::now(),
            )
            .await
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn pre_cancelled_discovery_does_not_run_verifiers_or_cache_failure() {
        let temp = tempfile::tempdir().unwrap();
        let cache = DiscoveryCache::default();
        let verifier = Arc::new(MockVerifier::new());
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let result = cache
            .resolve_using(
                None,
                cancellation,
                context(None, None, temp.path().to_path_buf()),
                verifier.clone(),
                Instant::now(),
            )
            .await;
        assert_eq!(result.unwrap_err(), DiscoveryError::Cancelled);
        assert_eq!(verifier.calls.load(Ordering::SeqCst), 0);
        let state = cache.state.lock().unwrap();
        assert!(state.failure.is_none());
        assert!(state.executable.is_none());
    }

    #[tokio::test]
    async fn cancellation_during_extension_verification_stops_discovery() {
        struct WaitingVerifier(Arc<std::sync::atomic::AtomicBool>);
        impl ExecutableVerifier for WaitingVerifier {
            fn verify_signature(
                &self,
                _executable: &Path,
                control: &DiscoveryControl,
            ) -> Result<(), DiscoveryError> {
                self.0.store(true, Ordering::SeqCst);
                loop {
                    control.check()?;
                    std::thread::sleep(Duration::from_millis(2));
                }
            }

            fn supports_usage_command(
                &self,
                _executable: &Path,
                control: &DiscoveryControl,
            ) -> Result<(), DiscoveryError> {
                control.check()?;
                Ok(())
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let catalog = home.join(".vscode/extensions");
        extension(&catalog, "2.1.334");
        let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancellation = CancellationToken::new();
        let cancel_for_task = cancellation.clone();
        let cache = Arc::new(DiscoveryCache::default());
        let cache_for_task = cache.clone();
        let verifier = Arc::new(WaitingVerifier(started.clone()));
        let context = context(Some(home), None, temp.path().to_path_buf());
        let task = tokio::spawn(async move {
            cache_for_task
                .resolve_using(None, cancel_for_task, context, verifier, Instant::now())
                .await
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            while !started.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("extension verification should start within the test deadline");
        cancellation.cancel();
        let result = tokio::time::timeout(CLEANUP_GRACE + Duration::from_secs(1), task)
            .await
            .expect("cancelled discovery should return within its cleanup bound")
            .unwrap();
        assert_eq!(result.unwrap_err(), DiscoveryError::Cancelled);
        let state = cache.state.lock().unwrap();
        assert!(state.failure.is_none());
        assert!(state.executable.is_none());
    }
}
