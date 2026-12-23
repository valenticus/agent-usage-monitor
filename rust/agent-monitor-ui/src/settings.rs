use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[cfg(any(not(target_os = "macos"), test))]
use agent_usage_monitor_core::AlertEngineState;
use serde::{Deserialize, Serialize};

const SETTINGS_MIGRATION_LIMIT: u64 = 64 * 1024;
#[cfg(any(not(target_os = "macos"), test))]
const ALERT_STATE_MIGRATION_LIMIT: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    #[serde(alias = "system")]
    Graphite,
    #[serde(alias = "dark", alias = "navy")]
    BluishDark,
    Light,
}

/// macOS appearance preference. `System` follows the system appearance and is
/// an automatic preference, not a third visual theme: macOS has exactly two
/// appearances, native Light and native Dark. Stored in a separate optional
/// field so the Windows `theme_mode` values and serialization are untouched.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MacosAppearance {
    #[default]
    System,
    Light,
    Dark,
}

impl MacosAppearance {
    /// The macOS preference for a settings file. An explicit macOS choice
    /// wins. Otherwise a legacy `theme_mode` is migrated in memory only: the
    /// default Graphite value (which cannot be told apart from an untouched
    /// profile) follows the system, an explicit Light stays Light, and the
    /// explicit Bluish Dark choice stays Dark. Nothing is rewritten until the
    /// user picks an appearance.
    #[cfg(any(target_os = "macos", test))]
    pub fn resolve(explicit: Option<Self>, legacy: ThemeMode) -> Self {
        explicit.unwrap_or(match legacy {
            ThemeMode::Graphite => Self::System,
            ThemeMode::Light => Self::Light,
            ThemeMode::BluishDark => Self::Dark,
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    #[serde(alias = "system")]
    Ukrainian,
    English,
    Polish,
    Russian,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub schema_version: u32,
    pub theme_mode: ThemeMode,
    /// macOS only; never written by other platforms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub macos_appearance: Option<MacosAppearance>,
    /// Optional absolute macOS Codex CLI path. `None` uses secure discovery.
    /// This is deliberately not exposed in the Settings UI.
    #[cfg(target_os = "macos")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub macos_codex_executable_override: Option<String>,
    /// Optional absolute macOS Claude CLI path. `None` uses secure discovery.
    /// This is deliberately not exposed in the Settings UI.
    #[cfg(target_os = "macos")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub macos_claude_executable_override: Option<String>,
    /// Independent macOS status-line listener opt-in.
    #[cfg(target_os = "macos")]
    pub macos_claude_bridge_enabled: bool,
    /// Separate, per-install update-management choice. It is not inferred from
    /// automatic update-check consent and is only honored for a fresh matching
    /// bundle/signature identity.
    #[cfg(target_os = "macos")]
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_macos_update_management_consent"
    )]
    pub macos_update_management_consent:
        Option<agent_usage_monitor_core::update::MacUpdateManagementConsent>,
    pub language: Language,
    pub codex_enabled: bool,
    pub claude_enabled: bool,
    pub claude_cli_refresh_enabled: bool,
    /// MSIX / Store build only: independent listener opt-in, off by default.
    pub claude_bridge_listener_enabled: bool,
    /// Explicit unpackaged EXE opt-in. `None` means no explicit choice has been
    /// made yet (treated as OFF and available for the one-time v0.2 migration).
    pub exe_claude_bridge_enabled: Option<bool>,
    /// Opt-in for public GitHub release checks; off by default for privacy.
    pub automatic_update_checks_enabled: bool,
    /// Tri-state choice for automatic update checks. `None` means the user has
    /// never chosen (a file written by v0.3.0-v0.4.1 only carries the legacy bool
    /// `false`, which the hidden UI wrote automatically). `Some(_)` is explicit and
    /// is never overwritten by a migration. Mirrored into the legacy bool so a
    /// rollback to an older version reads a consistent file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_checks_choice: Option<bool>,
    /// Unix time of the last successful release metadata check.
    pub last_update_check_success_unix: Option<i64>,
    /// Last automatic attempt; failures also wait a day before retrying.
    pub last_automatic_update_check_attempt_unix: Option<i64>,
    pub launch_at_startup: bool,
    pub alerts_enabled: bool,
    pub warning_threshold: u8,
    pub critical_threshold: u8,
    pub exhausted_alerts_enabled: bool,
    pub include_weekly: bool,
    pub popup_duration_seconds: u16,
}

/// Keep a corrupt or future-version consent record from invalidating unrelated
/// settings. The consent type itself remains strict (`deny_unknown_fields`);
/// any parse or semantic validation failure becomes absence of consent.
#[cfg(any(target_os = "macos", test))]
fn deserialize_macos_update_management_consent<'de, D>(
    deserializer: D,
) -> Result<Option<agent_usage_monitor_core::update::MacUpdateManagementConsent>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| {
        serde_json::from_value(value).ok().filter(
            |consent: &agent_usage_monitor_core::update::MacUpdateManagementConsent| {
                consent.is_valid()
            },
        )
    }))
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema_version: 1,
            theme_mode: ThemeMode::Graphite,
            macos_appearance: None,
            #[cfg(target_os = "macos")]
            macos_codex_executable_override: None,
            #[cfg(target_os = "macos")]
            macos_claude_executable_override: None,
            #[cfg(target_os = "macos")]
            macos_claude_bridge_enabled: false,
            #[cfg(target_os = "macos")]
            macos_update_management_consent: None,
            language: Language::Ukrainian,
            codex_enabled: true,
            claude_enabled: true,
            claude_cli_refresh_enabled: false,
            claude_bridge_listener_enabled: false,
            exe_claude_bridge_enabled: None,
            automatic_update_checks_enabled: false,
            update_checks_choice: None,
            last_update_check_success_unix: None,
            last_automatic_update_check_attempt_unix: None,
            launch_at_startup: false,
            alerts_enabled: true,
            warning_threshold: 25,
            critical_threshold: 10,
            exhausted_alerts_enabled: true,
            include_weekly: true,
            popup_duration_seconds: 8,
        }
    }
}

/// Picks the first supported UI language from macOS-style preferred language
/// tags (`en-US`, `uk`, `pl-PL`, `ru`...), falling back to English.
#[cfg(any(target_os = "macos", test))]
pub fn language_from_preferred<S: AsRef<str>>(preferred: &[S]) -> Language {
    for tag in preferred {
        let primary = tag
            .as_ref()
            .split(['-', '_'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        match primary.as_str() {
            "uk" => return Language::Ukrainian,
            "en" => return Language::English,
            "pl" => return Language::Polish,
            "ru" => return Language::Russian,
            _ => {}
        }
    }
    Language::English
}

#[cfg(target_os = "macos")]
fn system_preferred_languages() -> Vec<String> {
    use objc2_foundation::NSLocale;
    NSLocale::preferredLanguages()
        .iter()
        .map(|tag| tag.to_string())
        .collect()
}

impl AppSettings {
    /// Settings for a profile that has never been saved. Differs from
    /// [`Default`] (which also fills fields missing from an existing file, so
    /// upgrades keep their behaviour) on macOS only: notifications start off
    /// until the user asks for them, and the language follows the system.
    pub fn factory_defaults() -> Self {
        let mut settings = Self::default();
        // A brand-new profile starts with automatic update checks ON. Whether
        // they run at all is decided per distribution channel (the Store,
        // Homebrew and unmanaged builds never self-update); existing files
        // never get this value (see `Default`).
        settings.set_update_checks_choice(true);
        #[cfg(target_os = "macos")]
        {
            settings.language = language_from_preferred(&system_preferred_languages());
            settings.alerts_enabled = false;
        }
        settings
    }

    /// The user's effective wish for automatic update checks: the explicit
    /// choice, else the legacy bool (only a development build or a manual edit
    /// can have set it to `true`).
    pub fn update_checks_requested(&self) -> bool {
        self.update_checks_choice
            .unwrap_or(self.automatic_update_checks_enabled)
    }

    /// Records an explicit choice and mirrors it into the legacy bool.
    pub fn set_update_checks_choice(&mut self, enabled: bool) {
        self.update_checks_choice = Some(enabled);
        self.automatic_update_checks_enabled = enabled;
    }

    /// Legacy migration: a saved legacy `true` without a choice is deliberate and
    /// becomes an explicit `Some(true)`. A legacy `false` stays unset, because
    /// v0.3.0-v0.4.1 wrote it without the user ever seeing the option.
    fn migrate_update_choice(&mut self) {
        if self.update_checks_choice.is_none() && self.automatic_update_checks_enabled {
            self.update_checks_choice = Some(true);
        }
        self.normalize_update_mirror();
    }

    /// An explicit choice always wins over the legacy bool: the legacy field
    /// is rewritten to mirror it, in either direction of disagreement. An unset
    /// choice leaves the legacy field alone (it is the only thing a v0.4.1
    /// reader looks at).
    fn normalize_update_mirror(&mut self) {
        if let Some(choice) = self.update_checks_choice {
            self.automatic_update_checks_enabled = choice;
        }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.schema_version != 1 {
            return Err("unsupported settings version");
        }
        if self.critical_threshold > self.warning_threshold || self.warning_threshold > 100 {
            return Err("thresholds must satisfy 0 <= critical <= warning <= 100");
        }
        if !(1..=120).contains(&self.popup_duration_seconds) {
            return Err("popup duration must be between 1 and 120 seconds");
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("settings file access failed")]
    Io(#[from] std::io::Error),
    #[error("settings data is invalid")]
    Json(#[from] serde_json::Error),
    #[error("settings values are invalid")]
    Invalid,
    #[error("persistent settings storage is unavailable")]
    StorageUnavailable,
}

/// Loads settings. An empty path means "no persistent storage" (see
/// [`settings_directory`]): the defaults are used and nothing is touched.
pub fn load(path: &Path) -> Result<AppSettings, SettingsError> {
    if path.as_os_str().is_empty() {
        return Ok(AppSettings::factory_defaults());
    }
    #[cfg(target_os = "macos")]
    match std::fs::metadata(path) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "settings path is not a regular file",
            )
            .into());
        }
        Ok(_) => {}
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound && path.symlink_metadata().is_err() =>
        {
            return Ok(AppSettings::factory_defaults());
        }
        Err(error) => return Err(error.into()),
    }
    let data = match read_bounded(path, SETTINGS_MIGRATION_LIMIT) {
        Ok(data) => data,
        Err(SettingsError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(AppSettings::factory_defaults());
        }
        Err(error) => return Err(error),
    };
    let mut settings: AppSettings = serde_json::from_slice(&data)?;
    settings.validate().map_err(|_| SettingsError::Invalid)?;
    settings.migrate_update_choice();
    Ok(settings)
}

pub fn save(path: &Path, settings: &AppSettings) -> Result<(), SettingsError> {
    settings.validate().map_err(|_| SettingsError::Invalid)?;
    // The file never records a legacy bool that contradicts the explicit choice.
    let mut normalized = settings.clone();
    normalized.normalize_update_mirror();
    let settings = &normalized;
    if path.as_os_str().is_empty() {
        // No persistent storage: never report a save that did not happen.
        return Err(SettingsError::StorageUnavailable);
    }
    if !cfg!(target_os = "macos")
        && !write_allowed_for(
            crate::packaged::state(),
            path,
            &unpackaged_settings_directory(),
        )
    {
        eprintln!("SETTINGS: refused to write the EXE build's settings from this process");
        return Err(SettingsError::Invalid);
    }
    let parent = path.parent().ok_or(SettingsError::Invalid)?;
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut temporary, settings)?;
    use std::io::Write;
    temporary.write_all(b"\n")?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(path)
        .map_err(|error| SettingsError::Io(error.error))?;
    Ok(())
}

/// Data folder of the EXE builds (Inno, portable) under `%APPDATA%`.
const UNPACKAGED_FOLDER: &str = "Agent Usage Monitor";
const SETTINGS_FILE: &str = "settings.json";
const PROVIDER_ICONS_FOLDER: &str = "provider-icons";

/// `settings.json` in [`settings_directory`], or `None` without persistent storage.
pub fn settings_path() -> Option<PathBuf> {
    settings_directory().map(|directory| directory.join(SETTINGS_FILE))
}

/// AUM's data folder for this process (settings, alert state, user provider
/// icons, notification icon):
///
/// * macOS: `~/Library/Application Support/Agent Usage Monitor`.
/// * EXE builds: `%APPDATA%\Agent Usage Monitor`, unchanged.
/// * Store build: the package's own `LocalState` folder
///   (`ApplicationData.Current.LocalFolder`). It is private to the package,
///   is not subject to AppData virtualization and is removed on uninstall, so
///   the Store build can never overwrite the EXE build's settings.
/// * `None` (no persistent storage): the Store data folder cannot be
///   resolved, or the package identity is unknown. AUM then runs with default
///   settings in memory, refuses every save (`StorageUnavailable`), writes no
///   alert state and shows the problem in Settings. There is no fallback to
///   `%TEMP%` or to the EXE folder.
pub fn settings_directory() -> Option<PathBuf> {
    static DIRECTORY: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIRECTORY
        .get_or_init(|| {
            #[cfg(target_os = "macos")]
            let directory = {
                #[cfg(feature = "macos-qa")]
                {
                    std::env::home_dir()
                        .filter(|home| home.is_absolute())
                        .map(|home| {
                            home.join("Library")
                                .join("Application Support")
                                .join("AUM macOS Updater QA")
                        })
                }
                #[cfg(not(feature = "macos-qa"))]
                {
                    macos_data_directory(std::env::home_dir().as_deref())
                }
            };
            #[cfg(not(target_os = "macos"))]
            let directory = resolve_data_directory(
                crate::packaged::state(),
                &unpackaged_settings_directory(),
                package_local_folder,
            );
            if directory.is_none() {
                eprintln!(
                    "SETTINGS: no persistent storage; settings stay in memory and are not saved"
                );
            }
            directory
        })
        .clone()
}

/// Whether settings can be persisted in this process.
#[cfg(not(target_os = "macos"))]
pub fn storage_available() -> bool {
    settings_directory().is_some()
}

/// The EXE builds' data folder. The Store build only ever reads it, and only
/// for the explicit one-time import ([`import_unpackaged_settings`]).
pub fn unpackaged_settings_directory() -> PathBuf {
    data_root().join(UNPACKAGED_FOLDER)
}

#[cfg(not(target_os = "macos"))]
pub fn legacy_settings_directory() -> PathBuf {
    data_root().join("Agent Monitor")
}

fn data_root() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

#[cfg(target_os = "macos")]
#[cfg(any(not(feature = "macos-qa"), test))]
fn macos_data_directory(home: Option<&Path>) -> Option<PathBuf> {
    home.filter(|home| home.is_absolute()).map(|home| {
        home.join("Library")
            .join("Application Support")
            .join(UNPACKAGED_FOLDER)
    })
}

#[cfg(any(not(target_os = "macos"), test))]
fn resolve_data_directory(
    state: crate::packaged::PackageState,
    unpackaged: &Path,
    package_folder: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    use crate::packaged::PackageState;
    match state {
        PackageState::Unpackaged => Some(unpackaged.to_path_buf()),
        PackageState::Packaged => match package_folder() {
            Some(folder) if folder.is_absolute() && !same_or_inside(&folder, unpackaged) => {
                Some(folder)
            }
            _ => None,
        },
        PackageState::Unknown => None,
    }
}

/// `ApplicationData.Current.LocalFolder.Path`, read on a dedicated thread
/// inside its own explicitly initialized multithreaded apartment, so the
/// main/UI thread's apartment is never initialized or changed here.
#[cfg(windows)]
fn package_local_folder() -> Option<PathBuf> {
    let result = crate::winrt::run_in_multithreaded_apartment(|| {
        use windows::Storage::ApplicationData;
        let path = ApplicationData::Current()
            .and_then(|data| data.LocalFolder())
            .and_then(|folder| folder.Path())
            .map_err(|error| format!("ApplicationData.LocalFolder: {error}"))?;
        Ok(PathBuf::from(path.to_os_string()))
    });
    match result {
        Ok(path) if !path.as_os_str().is_empty() => Some(path),
        Ok(_) => None,
        Err(error) => {
            eprintln!("SETTINGS: package data folder unavailable: {error}");
            None
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn package_local_folder() -> Option<PathBuf> {
    None
}

/// Case-insensitive (Windows paths) check that `path` is `folder` or inside it.
fn same_or_inside(path: &Path, folder: &Path) -> bool {
    let normalize = |value: &Path| PathBuf::from(value.to_string_lossy().to_lowercase());
    normalize(path).starts_with(normalize(folder))
}

/// Only a confirmed unpackaged process may write into the EXE builds' folder.
fn write_allowed_for(state: crate::packaged::PackageState, path: &Path, unpackaged: &Path) -> bool {
    state == crate::packaged::PackageState::Unpackaged || !same_or_inside(path, unpackaged)
}

/// Result of the Store build's optional import from the EXE build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportOutcome {
    Imported,
    /// The Store build already has its own settings; nothing was changed.
    StoreSettingsExist,
    /// No EXE-build settings file was found.
    Missing,
    /// The EXE-build file is unreadable, too large, malformed (for example
    /// partially written) or has invalid values; nothing was imported.
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportReport {
    pub settings: ImportOutcome,
    pub provider_icons: usize,
}

/// The preferences the Store build takes over from the EXE build. Permissions
/// granted to the other app are never carried over: launch at sign-in, the
/// status-line bridge listener and background Claude CLI refresh stay off
/// until the user turns them on in the Store build.
pub fn sanitize_import(source: &AppSettings) -> AppSettings {
    AppSettings {
        schema_version: 1,
        theme_mode: source.theme_mode,
        macos_appearance: None,
        #[cfg(target_os = "macos")]
        macos_codex_executable_override: None,
        #[cfg(target_os = "macos")]
        macos_claude_executable_override: None,
        #[cfg(target_os = "macos")]
        macos_claude_bridge_enabled: false,
        #[cfg(target_os = "macos")]
        macos_update_management_consent: None,
        language: source.language,
        codex_enabled: source.codex_enabled,
        claude_enabled: source.claude_enabled,
        claude_cli_refresh_enabled: false,
        claude_bridge_listener_enabled: false,
        exe_claude_bridge_enabled: None,
        automatic_update_checks_enabled: false,
        update_checks_choice: None,
        last_update_check_success_unix: None,
        last_automatic_update_check_attempt_unix: None,
        launch_at_startup: false,
        alerts_enabled: source.alerts_enabled,
        warning_threshold: source.warning_threshold,
        critical_threshold: source.critical_threshold,
        exhausted_alerts_enabled: source.exhausted_alerts_enabled,
        include_weekly: source.include_weekly,
        popup_duration_seconds: source.popup_duration_seconds,
    }
}

/// Reads and validates the EXE build's settings without writing anything.
pub fn read_import_source(source_directory: &Path) -> Result<AppSettings, ImportOutcome> {
    let data = match read_bounded(
        &source_directory.join(SETTINGS_FILE),
        SETTINGS_MIGRATION_LIMIT,
    ) {
        Ok(data) => data,
        Err(SettingsError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ImportOutcome::Missing);
        }
        Err(_) => return Err(ImportOutcome::Invalid),
    };
    let settings: AppSettings =
        serde_json::from_slice(&data).map_err(|_| ImportOutcome::Invalid)?;
    settings.validate().map_err(|_| ImportOutcome::Invalid)?;
    Ok(settings)
}

/// Whether the import can be offered: the Store build has no settings yet and
/// the EXE build's settings are valid.
pub fn import_available(source_directory: &Path, destination_directory: &Path) -> bool {
    !destination_directory.join(SETTINGS_FILE).exists()
        && !same_or_inside(destination_directory, source_directory)
        && read_import_source(source_directory).is_ok()
}

/// Explicit, one-time import from the EXE build (Store build only, started by
/// the user). The source folder is only read. Existing Store settings are never
/// overwritten: once `settings.json` exists in the destination, the import is
/// no longer possible. User-supplied provider icons with known file names are
/// copied when the destination has none of that name (used from the next
/// start). Alert history, credentials and anything else are not copied.
pub fn import_unpackaged_settings(
    source_directory: &Path,
    destination_directory: &Path,
    icon_names: &[&str],
    icon_limit: u64,
) -> Result<ImportReport, SettingsError> {
    let report = |settings, provider_icons| ImportReport {
        settings,
        provider_icons,
    };
    if same_or_inside(destination_directory, source_directory)
        || same_or_inside(source_directory, destination_directory)
    {
        return Err(SettingsError::Invalid);
    }
    let destination = destination_directory.join(SETTINGS_FILE);
    if destination.exists() {
        return Ok(report(ImportOutcome::StoreSettingsExist, 0));
    }
    let source = match read_import_source(source_directory) {
        Ok(source) => source,
        Err(outcome) => return Ok(report(outcome, 0)),
    };
    let imported = sanitize_import(&source);
    imported.validate().map_err(|_| SettingsError::Invalid)?;
    std::fs::create_dir_all(destination_directory)?;

    let mut icons = 0;
    for name in icon_names {
        if copy_file_if_absent(
            &source_directory.join(PROVIDER_ICONS_FOLDER).join(name),
            &destination_directory.join(PROVIDER_ICONS_FOLDER).join(name),
            icon_limit,
        )? {
            icons += 1;
        }
    }

    // Settings last: an interrupted import leaves no Store settings and can
    // simply be started again.
    let mut temporary = tempfile::NamedTempFile::new_in(destination_directory)?;
    serde_json::to_writer_pretty(&mut temporary, &imported)?;
    temporary.write_all(b"\n")?;
    temporary.as_file().sync_all()?;
    match temporary.persist_noclobber(&destination) {
        Ok(_) => Ok(report(ImportOutcome::Imported, icons)),
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
            Ok(report(ImportOutcome::StoreSettingsExist, icons))
        }
        Err(error) => Err(error.error.into()),
    }
}

/// Copies one regular file (not a link) of at most `maximum_bytes`, never
/// replacing an existing destination. Returns whether it was copied.
fn copy_file_if_absent(
    source: &Path,
    destination: &Path,
    maximum_bytes: u64,
) -> Result<bool, SettingsError> {
    match std::fs::symlink_metadata(source) {
        Ok(metadata) if metadata.is_file() && metadata.len() <= maximum_bytes => {}
        _ => return Ok(false),
    }
    if destination.exists() {
        return Ok(false);
    }
    let data = match read_bounded(source, maximum_bytes) {
        Ok(data) => data,
        Err(_) => return Ok(false),
    };
    let parent = destination.parent().ok_or(SettingsError::Invalid)?;
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(&data)?;
    temporary.as_file().sync_all()?;
    match temporary.persist_noclobber(destination) {
        Ok(_) => Ok(true),
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error.error.into()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(not(target_os = "macos"), test))]
pub enum MigrationOutcome {
    Copied,
    AlreadyPresent,
    Missing,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(not(target_os = "macos"), test))]
pub struct MigrationReport {
    pub settings: MigrationOutcome,
    pub alert_state: MigrationOutcome,
}

/// Copies only recognized, validated app-owned JSON files. Existing target files
/// always win; source files and directories are never removed.
#[cfg(any(not(target_os = "macos"), test))]
pub fn migrate_legacy_data(
    old_directory: &Path,
    new_directory: &Path,
) -> Result<MigrationReport, SettingsError> {
    let settings = migrate_file::<AppSettings>(
        &old_directory.join("settings.json"),
        &new_directory.join("settings.json"),
        SETTINGS_MIGRATION_LIMIT,
        |settings| settings.validate().is_ok(),
    )?;
    let alert_state = migrate_file::<AlertEngineState>(
        &old_directory.join("alert-state.json"),
        &new_directory.join("alert-state.json"),
        ALERT_STATE_MIGRATION_LIMIT,
        |_| true,
    )?;
    Ok(MigrationReport {
        settings,
        alert_state,
    })
}

#[cfg(any(not(target_os = "macos"), test))]
fn migrate_file<T: for<'de> Deserialize<'de>>(
    source: &Path,
    destination: &Path,
    maximum_bytes: u64,
    validate: impl FnOnce(&T) -> bool,
) -> Result<MigrationOutcome, SettingsError> {
    if destination.exists() {
        return Ok(MigrationOutcome::AlreadyPresent);
    }
    let data = match read_bounded(source, maximum_bytes) {
        Ok(data) => data,
        Err(SettingsError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(MigrationOutcome::Missing);
        }
        Err(SettingsError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidData => {
            return Ok(MigrationOutcome::Invalid);
        }
        Err(error) => return Err(error),
    };
    let parsed: T = match serde_json::from_slice(&data) {
        Ok(value) => value,
        Err(_) => return Ok(MigrationOutcome::Invalid),
    };
    if !validate(&parsed) {
        return Ok(MigrationOutcome::Invalid);
    }
    let parent = destination.parent().ok_or(SettingsError::Invalid)?;
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(&data)?;
    temporary.as_file().sync_all()?;
    match temporary.persist_noclobber(destination) {
        Ok(_) => Ok(MigrationOutcome::Copied),
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
            Ok(MigrationOutcome::AlreadyPresent)
        }
        Err(error) => Err(error.error.into()),
    }
}

fn read_bounded(path: &Path, maximum_bytes: u64) -> Result<Vec<u8>, SettingsError> {
    let file = std::fs::File::open(path)?;
    let length = file.metadata()?.len();
    if length > maximum_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "file exceeds size limit",
        )
        .into());
    }
    let mut bytes = Vec::with_capacity(length as usize);
    file.take(maximum_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > maximum_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "file exceeds size limit",
        )
        .into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    #[test]
    fn invalid_macos_consent_is_discarded_without_losing_other_settings() {
        #[derive(serde::Deserialize)]
        struct SettingsSubset {
            language: String,
            claude_enabled: bool,
            #[serde(
                default,
                deserialize_with = "super::deserialize_macos_update_management_consent"
            )]
            consent: Option<agent_usage_monitor_core::update::MacUpdateManagementConsent>,
        }

        for invalid_consent in [
            serde_json::json!({"schema": 2, "granted": true, "identity": {}}),
            serde_json::json!({"schema": 1, "granted": true, "identity": {}, "future": true}),
            serde_json::json!("not-an-object"),
            serde_json::json!({"schema": 1, "granted": "yes", "identity": {}}),
        ] {
            let input = serde_json::json!({
                "language": "polish",
                "claude_enabled": false,
                "consent": invalid_consent,
            });
            let settings: SettingsSubset = serde_json::from_value(input).unwrap();
            assert_eq!(settings.language, "polish");
            assert!(!settings.claude_enabled);
            assert!(settings.consent.is_none());
        }
    }

    #[test]
    fn a_v0_5_0_consent_record_is_read_back_and_grants_for_its_identity() {
        use agent_usage_monitor_core::update::{AUM_MACOS_BUNDLE_ID, MacInstallIdentity};

        // `settings.json` as v0.5.0 wrote it after the user turned update management on.
        const SETTINGS_V0_5_0: &str = r#"{"schema_version":1,"update_checks_choice":true,"macos_update_management_consent":{"schema":1,"granted":true,"identity":{"install_id":"8de2a9b4-2118-4c25-9a63-123456789abc","bundle_id":"com.valenticus.agent-usage-monitor","canonical_bundle_path":"/Applications/Agent Usage Monitor.app","designated_requirement":"identifier \"com.valenticus.agent-usage-monitor\"","team_id":""}}}"#;

        #[derive(serde::Deserialize)]
        struct SettingsSubset {
            update_checks_choice: Option<bool>,
            #[serde(
                default,
                deserialize_with = "super::deserialize_macos_update_management_consent"
            )]
            macos_update_management_consent:
                Option<agent_usage_monitor_core::update::MacUpdateManagementConsent>,
        }

        let settings: SettingsSubset = serde_json::from_str(SETTINGS_V0_5_0).unwrap();
        let identity = MacInstallIdentity::new(
            "8de2a9b4-2118-4c25-9a63-123456789abc".into(),
            AUM_MACOS_BUNDLE_ID.into(),
            "/Applications/Agent Usage Monitor.app".into(),
            "identifier \"com.valenticus.agent-usage-monitor\"".into(),
            String::new(),
        )
        .unwrap();
        assert_eq!(settings.update_checks_choice, Some(true));
        let consent = settings.macos_update_management_consent.unwrap();
        assert!(consent.grants_for(&identity));
        assert_eq!(consent.identity(), &identity);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_management_consent_persists_separately_from_update_check_choice() {
        use super::*;
        use agent_usage_monitor_core::update::{
            AUM_MACOS_BUNDLE_ID, MacInstallIdentity, MacUpdateManagementConsent,
        };

        let identity = MacInstallIdentity::new(
            "8de2a9b4-2118-4c25-9a63-123456789abc".into(),
            AUM_MACOS_BUNDLE_ID.into(),
            "/Applications/Agent Usage Monitor.app".into(),
            "identifier \"com.valenticus.agent-usage-monitor\" and anchor apple generic and certificate leaf[subject.OU] = \"TESTTEAM42\"".into(),
            "TESTTEAM42".into(),
        )
        .unwrap();
        let settings = AppSettings {
            macos_update_management_consent: Some(MacUpdateManagementConsent::record(
                identity, true,
            )),
            ..AppSettings::default()
        };

        let encoded = serde_json::to_vec(&settings).unwrap();
        let restored: AppSettings = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(
            restored.macos_update_management_consent,
            settings.macos_update_management_consent
        );
        assert_eq!(restored.update_checks_choice, None);

        let old: AppSettings = serde_json::from_slice(b"{\"schema_version\":1}").unwrap();
        assert_eq!(old.macos_update_management_consent, None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn invalid_macos_consent_does_not_reject_other_settings() {
        let settings: AppSettings = serde_json::from_str(
            r#"{"language":"polish","claude_enabled":false,"macos_update_management_consent":{"schema":99,"granted":true,"identity":{}}}"#,
        )
        .unwrap();
        assert_eq!(settings.language, Language::Polish);
        assert!(!settings.claude_enabled);
        assert_eq!(settings.macos_update_management_consent, None);
    }

    #[test]
    fn preferred_language_picks_first_supported_else_english() {
        assert_eq!(
            language_from_preferred(&["uk-UA", "en"]),
            Language::Ukrainian
        );
        assert_eq!(
            language_from_preferred(&["de-DE", "pl_PL"]),
            Language::Polish
        );
        assert_eq!(language_from_preferred(&["RU"]), Language::Russian);
        assert_eq!(language_from_preferred(&["en-GB"]), Language::English);
        assert_eq!(language_from_preferred(&["de-DE", "fr"]), Language::English);
        assert_eq!(language_from_preferred::<&str>(&[]), Language::English);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_factory_defaults_start_quiet_and_keep_other_defaults() {
        let factory = AppSettings::factory_defaults();
        assert!(!factory.alerts_enabled);
        assert!(!factory.launch_at_startup);
        assert!(factory.codex_enabled && factory.claude_enabled);
        assert!(!factory.claude_cli_refresh_enabled);
        assert!(!factory.macos_claude_bridge_enabled);
        assert_eq!(factory.macos_appearance, None);
        // Fields missing from an existing file keep the historical defaults.
        assert!(AppSettings::default().alerts_enabled);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn existing_macos_settings_keep_saved_choices() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, br#"{"language":"ukrainian","alerts_enabled":true}"#).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.language, Language::Ukrainian);
        assert!(loaded.alerts_enabled);
        std::fs::write(&path, br#"{"language":"english","alerts_enabled":false}"#).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.language, Language::English);
        assert!(!loaded.alerts_enabled);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn non_macos_factory_defaults_differ_only_in_the_update_choice() {
        let factory = AppSettings::factory_defaults();
        assert_eq!(factory.update_checks_choice, Some(true));
        let reset = AppSettings {
            update_checks_choice: None,
            automatic_update_checks_enabled: false,
            ..factory
        };
        assert_eq!(reset, AppSettings::default());
    }

    use super::*;

    #[test]
    fn legacy_theme_values_migrate_to_the_two_macos_appearances() {
        use MacosAppearance::*;
        assert_eq!(MacosAppearance::resolve(None, ThemeMode::Graphite), System);
        assert_eq!(MacosAppearance::resolve(None, ThemeMode::Light), Light);
        assert_eq!(MacosAppearance::resolve(None, ThemeMode::BluishDark), Dark);
        // An explicit macOS choice always wins over the legacy value.
        assert_eq!(MacosAppearance::resolve(Some(Dark), ThemeMode::Light), Dark);
        assert_eq!(
            MacosAppearance::resolve(Some(System), ThemeMode::BluishDark),
            System
        );
    }

    #[test]
    fn macos_appearance_is_optional_and_never_serialized_for_windows_profiles() {
        let defaults = serde_json::to_string(&AppSettings::default()).unwrap();
        assert!(!defaults.contains("macos_appearance"), "{defaults}");
        // Files written before the field existed still load unchanged.
        let loaded: AppSettings = serde_json::from_str(r#"{"theme_mode":"light"}"#).unwrap();
        assert_eq!(loaded.macos_appearance, None);
        assert_eq!(loaded.theme_mode, ThemeMode::Light);
        let chosen = AppSettings {
            macos_appearance: Some(MacosAppearance::Dark),
            ..AppSettings::default()
        };
        let text = serde_json::to_string(&chosen).unwrap();
        assert!(text.contains(r#""macos_appearance":"dark""#), "{text}");
        assert_eq!(serde_json::from_str::<AppSettings>(&text).unwrap(), chosen);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_bridge_preference_round_trips_and_legacy_settings_stay_off() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        std::fs::write(&path, r#"{"claude_enabled":true,"claude_cli_refresh_enabled":true,"claude_bridge_listener_enabled":true,"exe_claude_bridge_enabled":true}"#).unwrap();
        let mut settings = load(&path).unwrap();
        assert!(!settings.macos_claude_bridge_enabled);
        settings.macos_claude_bridge_enabled = true;
        save(&path, &settings).unwrap();
        assert_eq!(load(&path).unwrap(), settings);
        assert!(!sanitize_import(&settings).macos_claude_bridge_enabled);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn optional_codex_cli_override_is_absent_by_default_and_round_trips() {
        let defaults = serde_json::to_string(&AppSettings::default()).unwrap();
        assert!(!defaults.contains("macos_codex_executable_override"));
        assert!(!defaults.contains("macos_claude_executable_override"));
        let configured = AppSettings {
            macos_codex_executable_override: Some("/Applications/Codex CLI/bin/codex".to_owned()),
            macos_claude_executable_override: Some("/Users/example/.local/bin/claude".to_owned()),
            ..AppSettings::default()
        };
        let text = serde_json::to_string(&configured).unwrap();
        assert!(text.contains("macos_codex_executable_override"));
        assert!(text.contains("macos_claude_executable_override"));
        assert_eq!(
            serde_json::from_str::<AppSettings>(&text).unwrap(),
            configured
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_storage_requires_an_absolute_home_directory() {
        assert_eq!(
            macos_data_directory(Some(Path::new("/Users/example"))),
            Some(PathBuf::from(
                "/Users/example/Library/Application Support/Agent Usage Monitor"
            ))
        );
        for home in [None, Some(Path::new("")), Some(Path::new("relative/home"))] {
            assert!(macos_data_directory(home).is_none());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_settings_round_trip_in_a_new_data_directory() {
        let home = tempfile::tempdir().unwrap();
        let path = macos_data_directory(Some(home.path()))
            .unwrap()
            .join(SETTINGS_FILE);
        assert!(!path.parent().unwrap().exists());
        assert_eq!(load(&path).unwrap(), AppSettings::factory_defaults());
        let chosen = AppSettings {
            theme_mode: ThemeMode::Light,
            codex_enabled: false,
            claude_enabled: true,
            claude_cli_refresh_enabled: false,
            ..AppSettings::default()
        };
        save(&path, &chosen).unwrap();
        assert_eq!(load(&path).unwrap(), chosen);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_storage_reports_unavailable_and_invalid_paths() {
        assert!(matches!(
            save(Path::new(""), &AppSettings::default()),
            Err(SettingsError::StorageUnavailable)
        ));
        let home = tempfile::tempdir().unwrap();
        let directory = macos_data_directory(Some(home.path())).unwrap();
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(SETTINGS_FILE);
        std::fs::create_dir(&path).unwrap();
        assert!(matches!(load(&path), Err(SettingsError::Io(_))));
        assert!(matches!(
            save(&path, &AppSettings::default()),
            Err(SettingsError::Io(_))
        ));
        assert!(path.is_dir());
    }

    use agent_usage_monitor_core::{
        AlertKey, AlertSeverity, AlertStateStore, AlertWindow, AlertWindowState,
    };

    #[test]
    fn defaults_match_approved_provider_and_alert_settings() {
        let settings = AppSettings::default();
        assert!(settings.codex_enabled && settings.claude_enabled && settings.alerts_enabled);
        assert!(!settings.claude_cli_refresh_enabled);
        assert!(!settings.claude_bridge_listener_enabled);
        assert!(!settings.launch_at_startup);
        assert_eq!(
            (settings.warning_threshold, settings.critical_threshold),
            (25, 10)
        );
        assert!(settings.exhausted_alerts_enabled && settings.include_weekly);
        assert_eq!(settings.popup_duration_seconds, 8);
        assert_eq!(settings.theme_mode, ThemeMode::Graphite);
        assert_eq!(settings.language, Language::Ukrainian);
    }

    #[test]
    fn legacy_theme_settings_map_to_the_three_supported_themes() {
        let settings: AppSettings =
            serde_json::from_str(r#"{"schema_version":1,"theme_mode":"dark"}"#).unwrap();
        assert_eq!(settings.theme_mode, ThemeMode::BluishDark);
        let settings: AppSettings =
            serde_json::from_str(r#"{"schema_version":1,"theme_mode":"system"}"#).unwrap();
        assert_eq!(settings.theme_mode, ThemeMode::Graphite);
    }

    #[test]
    fn settings_round_trip_atomically_and_older_missing_fields_use_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let settings = AppSettings {
            codex_enabled: false,
            claude_cli_refresh_enabled: true,
            launch_at_startup: true,
            language: Language::Polish,
            automatic_update_checks_enabled: true,
            update_checks_choice: Some(true),
            last_update_check_success_unix: Some(1_700_000_000),
            last_automatic_update_check_attempt_unix: Some(1_700_000_000),
            ..Default::default()
        };
        save(&path, &settings).unwrap();
        assert_eq!(load(&path).unwrap(), settings);
        std::fs::write(&path, r#"{"schema_version":1,"codex_enabled":false}"#).unwrap();
        let loaded = load(&path).unwrap();
        assert!(!loaded.codex_enabled);
        assert!(loaded.claude_enabled);
        assert!(!loaded.claude_cli_refresh_enabled);
        assert!(!loaded.claude_bridge_listener_enabled);
        assert_eq!(loaded.exe_claude_bridge_enabled, None);
        assert!(!loaded.automatic_update_checks_enabled);
        assert_eq!(loaded.last_update_check_success_unix, None);
        assert_eq!(loaded.last_automatic_update_check_attempt_unix, None);
        assert!(!loaded.launch_at_startup);
        assert_eq!(loaded.warning_threshold, 25);
        // Distribution-specific bridge opt-ins survive a save/load round trip.
        let opted_in = AppSettings {
            claude_bridge_listener_enabled: true,
            exe_claude_bridge_enabled: Some(false),
            ..Default::default()
        };
        save(&path, &opted_in).unwrap();
        let loaded = load(&path).unwrap();
        assert!(loaded.claude_bridge_listener_enabled);
        assert_eq!(loaded.exe_claude_bridge_enabled, Some(false));
        let exe_opted_in = AppSettings {
            exe_claude_bridge_enabled: Some(true),
            ..Default::default()
        };
        save(&path, &exe_opted_in).unwrap();
        assert_eq!(load(&path).unwrap().exe_claude_bridge_enabled, Some(true));
    }

    #[test]
    fn invalid_or_malformed_settings_are_rejected_without_silent_clamping() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let invalid = AppSettings {
            critical_threshold: 30,
            warning_threshold: 25,
            ..Default::default()
        };
        assert!(save(&path, &invalid).is_err());
        std::fs::write(&path, b"{").unwrap();
        assert!(load(&path).is_err());
    }

    #[test]
    fn migration_copies_only_valid_allowlisted_files_and_is_idempotent() {
        let directory = tempfile::tempdir().unwrap();
        let old = directory.path().join("Agent Monitor");
        let new = directory.path().join("Agent Usage Monitor");
        std::fs::create_dir_all(&old).unwrap();
        let settings = AppSettings {
            theme_mode: ThemeMode::Light,
            language: Language::Ukrainian,
            codex_enabled: false,
            ..Default::default()
        };
        let settings_bytes = serde_json::to_vec(&settings).unwrap();
        std::fs::write(old.join("settings.json"), &settings_bytes).unwrap();
        let mut alert_state = AlertEngineState::default();
        alert_state.windows.insert(
            AlertKey {
                provider_id: "claude".into(),
                window: AlertWindow::Weekly,
            },
            AlertWindowState {
                reset_at: Some(1_800_000_000),
                highest_severity: Some(AlertSeverity::Critical),
                cycle_generation: 0,
            },
        );
        AlertStateStore::save(&old.join("alert-state.json"), &alert_state).unwrap();
        std::fs::write(old.join("credentials.json"), "must not be copied").unwrap();

        let first = migrate_legacy_data(&old, &new).unwrap();
        assert_eq!(first.settings, MigrationOutcome::Copied);
        assert_eq!(first.alert_state, MigrationOutcome::Copied);
        assert_eq!(
            std::fs::read(new.join("settings.json")).unwrap(),
            settings_bytes
        );
        assert_eq!(
            AlertStateStore::load(&new.join("alert-state.json")).unwrap(),
            alert_state
        );
        assert!(!new.join("credentials.json").exists());
        assert!(old.join("settings.json").exists());

        let repeated = migrate_legacy_data(&old, &new).unwrap();
        assert_eq!(repeated.settings, MigrationOutcome::AlreadyPresent);
        assert_eq!(repeated.alert_state, MigrationOutcome::AlreadyPresent);
        assert_eq!(load(&new.join("settings.json")).unwrap(), settings);
    }

    #[test]
    fn migration_preserves_existing_target_and_skips_invalid_or_oversized_sources() {
        let directory = tempfile::tempdir().unwrap();
        let old = directory.path().join("old");
        let new = directory.path().join("new");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(old.join("settings.json"), b"{").unwrap();
        std::fs::write(new.join("settings.json"), b"target-owned").unwrap();
        std::fs::write(old.join("alert-state.json"), vec![b' '; 1024 * 1024 + 1]).unwrap();

        let report = migrate_legacy_data(&old, &new).unwrap();
        assert_eq!(report.settings, MigrationOutcome::AlreadyPresent);
        assert_eq!(report.alert_state, MigrationOutcome::Invalid);
        assert_eq!(
            std::fs::read(new.join("settings.json")).unwrap(),
            b"target-owned"
        );
        assert_eq!(std::fs::read(old.join("settings.json")).unwrap(), b"{");

        let invalid_old = directory.path().join("invalid-old");
        let invalid_new = directory.path().join("invalid-new");
        std::fs::create_dir_all(&invalid_old).unwrap();
        std::fs::write(invalid_old.join("settings.json"), b"{").unwrap();
        let invalid = migrate_legacy_data(&invalid_old, &invalid_new).unwrap();
        assert_eq!(invalid.settings, MigrationOutcome::Invalid);
        assert!(!invalid_new.join("settings.json").exists());
    }

    use crate::packaged::PackageState;

    #[test]
    fn store_and_exe_builds_use_separate_data_folders() {
        let root = std::path::absolute("test-settings").unwrap();
        let unpackaged = root.join("Roaming").join(UNPACKAGED_FOLDER);
        let unpackaged = unpackaged.as_path();
        let local_state = root.join("Packages").join("LocalState");
        // EXE builds: the existing path, exactly.
        assert_eq!(
            resolve_data_directory(PackageState::Unpackaged, unpackaged, || None),
            Some(unpackaged.to_path_buf())
        );
        // Store build: the package's LocalState.
        assert_eq!(
            resolve_data_directory(PackageState::Packaged, unpackaged, || Some(
                local_state.clone()
            )),
            Some(local_state)
        );
        // Store build without a usable package folder: no persistent storage at
        // all (no %TEMP% fallback, never the EXE folder, never a relative path).
        for folder in [
            None,
            Some(unpackaged.to_path_buf()),
            Some(unpackaged.join("nested")),
            Some(PathBuf::from("LocalState")),
        ] {
            assert_eq!(
                resolve_data_directory(PackageState::Packaged, unpackaged, || folder),
                None
            );
        }
        // Unknown identity: no storage, and the package folder is not consulted.
        assert_eq!(
            resolve_data_directory(PackageState::Unknown, unpackaged, || panic!(
                "not consulted"
            )),
            None
        );
    }

    #[test]
    fn without_storage_nothing_is_read_or_saved() {
        // The empty path stands for "no persistent storage".
        let none = Path::new("");
        assert_eq!(load(none).unwrap(), AppSettings::factory_defaults());
        assert!(matches!(
            save(none, &AppSettings::default()),
            Err(SettingsError::StorageUnavailable)
        ));
        // Validation still comes first.
        let invalid = AppSettings {
            critical_threshold: 50,
            ..Default::default()
        };
        assert!(matches!(save(none, &invalid), Err(SettingsError::Invalid)));
    }

    #[test]
    fn only_confirmed_unpackaged_processes_write_the_exe_settings() {
        let root = std::path::absolute("test-settings").unwrap();
        let roaming = root.join("Roaming");
        let unpackaged = roaming.join(UNPACKAGED_FOLDER);
        let unpackaged = unpackaged.as_path();
        let exe_file = unpackaged.join("settings.json");
        let exe_file_other_case = roaming
            .join(UNPACKAGED_FOLDER.to_ascii_lowercase())
            .join("SETTINGS.json");
        let store_file = root
            .join("Packages")
            .join("LocalState")
            .join("settings.json");
        assert!(write_allowed_for(
            PackageState::Unpackaged,
            &exe_file,
            unpackaged
        ));
        for state in [PackageState::Packaged, PackageState::Unknown] {
            assert!(!write_allowed_for(state, &exe_file, unpackaged));
            assert!(!write_allowed_for(state, &exe_file_other_case, unpackaged));
            assert!(write_allowed_for(state, &store_file, unpackaged));
        }
        // A sibling folder with a longer name is not "inside".
        assert!(write_allowed_for(
            PackageState::Packaged,
            &roaming
                .join(format!("{UNPACKAGED_FOLDER} 2"))
                .join("settings.json"),
            unpackaged
        ));
    }

    fn exe_settings() -> AppSettings {
        AppSettings {
            theme_mode: ThemeMode::Light,
            language: Language::Polish,
            codex_enabled: false,
            claude_enabled: true,
            claude_cli_refresh_enabled: true,
            claude_bridge_listener_enabled: true,
            exe_claude_bridge_enabled: Some(true),
            launch_at_startup: true,
            alerts_enabled: false,
            warning_threshold: 40,
            critical_threshold: 15,
            exhausted_alerts_enabled: false,
            include_weekly: false,
            popup_duration_seconds: 20,
            ..Default::default()
        }
    }

    #[test]
    fn import_copies_preferences_but_never_permissions() {
        let imported = sanitize_import(&exe_settings());
        assert_eq!(imported.theme_mode, ThemeMode::Light);
        assert_eq!(imported.language, Language::Polish);
        assert!(!imported.codex_enabled && imported.claude_enabled);
        assert!(!imported.alerts_enabled);
        assert_eq!(
            (imported.warning_threshold, imported.critical_threshold),
            (40, 15)
        );
        assert!(!imported.exhausted_alerts_enabled && !imported.include_weekly);
        assert_eq!(imported.popup_duration_seconds, 20);
        // Autostart is never enabled implicitly; the bridge and the background
        // CLI stay off until the user opts in again in the Store build.
        assert!(!imported.launch_at_startup);
        assert!(!imported.claude_bridge_listener_enabled);
        assert_eq!(imported.exe_claude_bridge_enabled, None);
        assert!(!imported.claude_cli_refresh_enabled);
        assert!(imported.validate().is_ok());
    }

    #[test]
    fn import_is_read_only_toward_the_source_and_one_time() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("Roaming").join("Agent Usage Monitor");
        let destination = root.path().join("LocalState");
        std::fs::create_dir_all(source.join("provider-icons")).unwrap();
        let source_bytes = serde_json::to_vec_pretty(&exe_settings()).unwrap();
        std::fs::write(source.join("settings.json"), &source_bytes).unwrap();
        std::fs::write(source.join("alert-state.json"), b"{}").unwrap();
        std::fs::write(source.join("credentials.json"), b"never copied").unwrap();
        std::fs::write(source.join("provider-icons").join("codex.svg"), b"<svg/>").unwrap();
        std::fs::write(source.join("provider-icons").join("other.svg"), b"<svg/>").unwrap();
        std::fs::write(
            source.join("provider-icons").join("claude.png"),
            vec![0u8; 33],
        )
        .unwrap();

        assert!(import_available(&source, &destination));
        let report =
            import_unpackaged_settings(&source, &destination, &["codex.svg", "claude.png"], 32)
                .unwrap();
        assert_eq!(report.settings, ImportOutcome::Imported);
        // Only known names within the size limit.
        assert_eq!(report.provider_icons, 1);
        assert!(
            destination
                .join("provider-icons")
                .join("codex.svg")
                .exists()
        );
        assert!(
            !destination
                .join("provider-icons")
                .join("claude.png")
                .exists()
        );
        assert!(
            !destination
                .join("provider-icons")
                .join("other.svg")
                .exists()
        );
        assert!(!destination.join("credentials.json").exists());
        assert!(!destination.join("alert-state.json").exists());
        let loaded = load(&destination.join("settings.json")).unwrap();
        assert_eq!(loaded, sanitize_import(&exe_settings()));
        // The source is untouched.
        assert_eq!(
            std::fs::read(source.join("settings.json")).unwrap(),
            source_bytes
        );

        // One time: Store settings now exist and are never overwritten.
        assert!(!import_available(&source, &destination));
        let store_bytes = std::fs::read(destination.join("settings.json")).unwrap();
        let mut changed = exe_settings();
        changed.language = Language::Russian;
        std::fs::write(
            source.join("settings.json"),
            serde_json::to_vec(&changed).unwrap(),
        )
        .unwrap();
        let repeated =
            import_unpackaged_settings(&source, &destination, &["codex.svg"], 32).unwrap();
        assert_eq!(repeated.settings, ImportOutcome::StoreSettingsExist);
        assert_eq!(
            std::fs::read(destination.join("settings.json")).unwrap(),
            store_bytes
        );
    }

    #[test]
    fn existing_store_settings_block_the_import() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("exe");
        let destination = root.path().join("store");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::write(
            source.join("settings.json"),
            serde_json::to_vec(&exe_settings()).unwrap(),
        )
        .unwrap();
        std::fs::write(destination.join("settings.json"), b"store-owned").unwrap();
        assert!(!import_available(&source, &destination));
        let report = import_unpackaged_settings(&source, &destination, &[], 32).unwrap();
        assert_eq!(report.settings, ImportOutcome::StoreSettingsExist);
        assert_eq!(
            std::fs::read(destination.join("settings.json")).unwrap(),
            b"store-owned"
        );
    }

    #[test]
    fn missing_invalid_and_partial_sources_are_rejected_without_writes() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("store");
        let missing = root.path().join("missing");
        assert_eq!(
            import_unpackaged_settings(&missing, &destination, &[], 32)
                .unwrap()
                .settings,
            ImportOutcome::Missing
        );
        let full = serde_json::to_vec(&exe_settings()).unwrap();
        let cases: [(&str, Vec<u8>); 5] = [
            ("partial", full[..full.len() / 2].to_vec()),
            ("empty", Vec::new()),
            (
                "invalid-values",
                br#"{"schema_version":1,"warning_threshold":10,"critical_threshold":50}"#.to_vec(),
            ),
            ("future-schema", br#"{"schema_version":2}"#.to_vec()),
            (
                "oversized",
                vec![b' '; SETTINGS_MIGRATION_LIMIT as usize + 1],
            ),
        ];
        for (name, bytes) in cases {
            let source = root.path().join(name);
            std::fs::create_dir_all(&source).unwrap();
            std::fs::write(source.join("settings.json"), &bytes).unwrap();
            assert!(!import_available(&source, &destination), "{name}");
            let report = import_unpackaged_settings(&source, &destination, &[], 32).unwrap();
            assert_eq!(report.settings, ImportOutcome::Invalid, "{name}");
            assert!(!destination.join("settings.json").exists(), "{name}");
            assert_eq!(
                std::fs::read(source.join("settings.json")).unwrap(),
                bytes,
                "{name}"
            );
        }
    }

    #[test]
    fn import_refuses_overlapping_folders() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("Agent Usage Monitor");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(
            source.join("settings.json"),
            serde_json::to_vec(&exe_settings()).unwrap(),
        )
        .unwrap();
        assert!(import_unpackaged_settings(&source, &source, &[], 32).is_err());
        assert!(import_unpackaged_settings(&source, &source.join("store"), &[], 32).is_err());
        assert!(!import_available(&source, &source.join("store")));
    }
}

#[cfg(test)]
mod update_choice_tests {
    use super::*;

    fn load_text(text: &str) -> AppSettings {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, text).unwrap();
        load(&path).unwrap()
    }

    #[test]
    fn scenario_1_brand_new_profile_starts_with_checks_on() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = load(&dir.path().join("settings.json")).unwrap();
        assert_eq!(loaded.update_checks_choice, Some(true));
        assert!(loaded.update_checks_requested());
        assert!(loaded.automatic_update_checks_enabled, "legacy mirror");
        assert_eq!(loaded.schema_version, 1);
        // No persistent storage uses the same factory defaults.
        assert_eq!(
            load(Path::new("")).unwrap().update_checks_choice,
            Some(true)
        );
    }

    #[test]
    fn scenario_2_v01_v02_file_without_update_fields_is_unchosen() {
        let loaded = load_text(r#"{"schema_version":1,"language":"polish","codex_enabled":false}"#);
        assert_eq!(loaded.update_checks_choice, None);
        assert!(!loaded.update_checks_requested());
        assert_eq!(loaded.language, Language::Polish);
        assert!(!loaded.codex_enabled);
    }

    #[test]
    fn scenario_3_v03_to_v041_legacy_false_is_not_an_explicit_refusal() {
        let loaded = load_text(
            r#"{"schema_version":1,"automatic_update_checks_enabled":false,
                "last_update_check_success_unix":null,"language":"english"}"#,
        );
        assert_eq!(loaded.update_checks_choice, None);
        assert!(!loaded.update_checks_requested());
    }

    #[test]
    fn scenario_4_legacy_true_without_a_choice_is_deliberate_and_migrates() {
        let loaded = load_text(r#"{"schema_version":1,"automatic_update_checks_enabled":true}"#);
        assert_eq!(loaded.update_checks_choice, Some(true));
        assert!(loaded.update_checks_requested());
    }

    #[test]
    fn scenario_5_explicit_refusal_is_never_overwritten() {
        // Even an inconsistent file (legacy true) keeps the explicit refusal, and
        // the legacy mirror is normalized to it.
        let loaded = load_text(
            r#"{"schema_version":1,"update_checks_choice":false,
                "automatic_update_checks_enabled":true}"#,
        );
        assert_eq!(loaded.update_checks_choice, Some(false));
        assert!(!loaded.update_checks_requested());
        assert!(!loaded.automatic_update_checks_enabled);
    }

    #[test]
    fn scenario_6_explicit_acceptance_is_kept() {
        let loaded = load_text(
            r#"{"schema_version":1,"update_checks_choice":true,
                "automatic_update_checks_enabled":false}"#,
        );
        assert_eq!(loaded.update_checks_choice, Some(true));
        assert!(loaded.update_checks_requested());
        assert!(loaded.automatic_update_checks_enabled, "mirror normalized");
    }

    #[test]
    fn scenario_7_store_import_resets_the_choice() {
        let mut source = AppSettings::factory_defaults();
        source.language = Language::Russian;
        source.set_update_checks_choice(true);
        let imported = sanitize_import(&source);
        assert_eq!(imported.update_checks_choice, None);
        assert!(!imported.automatic_update_checks_enabled);
        assert_eq!(imported.language, Language::Russian);
    }

    #[test]
    fn setting_a_choice_mirrors_the_legacy_field_both_ways() {
        let mut settings = AppSettings::default();
        settings.set_update_checks_choice(true);
        assert!(settings.automatic_update_checks_enabled);
        settings.set_update_checks_choice(false);
        assert_eq!(settings.update_checks_choice, Some(false));
        assert!(!settings.automatic_update_checks_enabled);
    }

    #[test]
    fn unset_choice_is_not_written_and_schema_stays_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        save(&path, &AppSettings::default()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("update_checks_choice"));
        assert!(text.contains("\"schema_version\": 1"));
        assert!(text.contains("\"automatic_update_checks_enabled\": false"));
        let explicit = AppSettings {
            update_checks_choice: Some(false),
            ..AppSettings::default()
        };
        save(&path, &explicit).unwrap();
        assert_eq!(load(&path).unwrap(), explicit);
    }

    #[test]
    fn loading_and_saving_keeps_every_other_setting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original = AppSettings {
            language: Language::Polish,
            theme_mode: ThemeMode::Light,
            codex_enabled: false,
            claude_enabled: true,
            claude_cli_refresh_enabled: true,
            claude_bridge_listener_enabled: true,
            exe_claude_bridge_enabled: Some(true),
            launch_at_startup: true,
            alerts_enabled: false,
            warning_threshold: 40,
            critical_threshold: 15,
            exhausted_alerts_enabled: false,
            include_weekly: false,
            popup_duration_seconds: 20,
            last_update_check_success_unix: Some(1_700_000_000),
            last_automatic_update_check_attempt_unix: Some(1_700_000_100),
            ..AppSettings::default()
        };
        save(&path, &original).unwrap();
        let migrated = load(&path).unwrap();
        // Migration of the unset choice changes nothing else.
        assert_eq!(migrated, original);
        save(&path, &migrated).unwrap();
        assert_eq!(load(&path).unwrap(), original);
    }

    #[test]
    fn saving_normalizes_a_contradicting_legacy_field_in_both_directions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        for (choice, legacy) in [(false, true), (true, false), (true, true), (false, false)] {
            let settings = AppSettings {
                update_checks_choice: Some(choice),
                automatic_update_checks_enabled: legacy,
                ..AppSettings::default()
            };
            save(&path, &settings).unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            let value: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(value["update_checks_choice"], choice, "{choice}/{legacy}");
            assert_eq!(
                value["automatic_update_checks_enabled"], choice,
                "file must mirror the explicit choice: {choice}/{legacy}"
            );
            assert_eq!(value["schema_version"], 1);
            let loaded = load(&path).unwrap();
            assert_eq!(loaded.update_checks_choice, Some(choice));
            assert_eq!(loaded.automatic_update_checks_enabled, choice);
        }
        // The caller's in-memory value is not changed by saving.
        let settings = AppSettings {
            update_checks_choice: Some(false),
            automatic_update_checks_enabled: true,
            ..AppSettings::default()
        };
        save(&path, &settings).unwrap();
        assert!(settings.automatic_update_checks_enabled);
        assert!(!settings.update_checks_requested());
    }

    #[test]
    fn loading_both_contradictions_keeps_the_explicit_choice() {
        let refused = load_text(
            r#"{"schema_version":1,"update_checks_choice":false,"automatic_update_checks_enabled":true}"#,
        );
        assert_eq!(refused.update_checks_choice, Some(false));
        assert!(!refused.automatic_update_checks_enabled);
        let accepted = load_text(
            r#"{"schema_version":1,"update_checks_choice":true,"automatic_update_checks_enabled":false}"#,
        );
        assert_eq!(accepted.update_checks_choice, Some(true));
        assert!(accepted.automatic_update_checks_enabled);
    }

    /// The v0.4.1 settings struct as far as updates are concerned: it knows only
    /// the legacy bool and ignores any other key.
    #[derive(Deserialize)]
    #[serde(default)]
    struct V041Reader {
        schema_version: u32,
        automatic_update_checks_enabled: bool,
        last_update_check_success_unix: Option<i64>,
    }

    impl Default for V041Reader {
        fn default() -> Self {
            V041Reader {
                schema_version: 1,
                automatic_update_checks_enabled: false,
                last_update_check_success_unix: None,
            }
        }
    }

    #[test]
    fn a_v041_reader_sees_a_consistent_file_in_every_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let states = [
            (None, false, false),
            (Some(true), false, true),
            (Some(false), true, false),
            (Some(true), true, true),
            (Some(false), false, false),
        ];
        for (choice, legacy, seen_by_old) in states {
            let settings = AppSettings {
                update_checks_choice: choice,
                automatic_update_checks_enabled: legacy,
                last_update_check_success_unix: Some(1_700_000_000),
                ..AppSettings::default()
            };
            save(&path, &settings).unwrap();
            let old: V041Reader = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(old.schema_version, 1);
            assert_eq!(
                old.automatic_update_checks_enabled, seen_by_old,
                "{choice:?}/{legacy}"
            );
            assert_eq!(old.last_update_check_success_unix, Some(1_700_000_000));
        }
    }
}
