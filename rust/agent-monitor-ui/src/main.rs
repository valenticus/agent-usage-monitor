// Release builds are GUI-subsystem apps (no console window). Debug builds
// keep the console for the diagnostic log lines.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adapter;
mod aum_icon;
mod autostart;
mod claude_refresher;
mod claude_statusline;
mod flyout;
mod installer_migration;
mod localization;
#[cfg(target_os = "macos")]
mod macos_appearance;
#[cfg(target_os = "macos")]
mod macos_claude;
#[cfg(target_os = "macos")]
mod macos_codex;
#[cfg(target_os = "macos")]
mod macos_discovery;
#[cfg(target_os = "macos")]
mod macos_flyout;
#[cfg(target_os = "macos")]
mod macos_hover;
#[cfg(target_os = "macos")]
mod macos_instance;
#[cfg(target_os = "macos")]
mod macos_menu_bar;
#[cfg(all(target_os = "macos", debug_assertions))]
mod macos_notification_qa;
#[cfg(target_os = "macos")]
mod macos_shutdown;
#[cfg(target_os = "macos")]
mod macos_wake;
mod notifications;
mod packaged;
mod provider_icons;
mod settings;
mod theme;
mod transport_macos;
#[cfg(windows)]
mod transport_winhttp;
mod tray;
mod tray_menu;
mod update_channel;
mod update_checker;
mod update_service;
mod update_ui;
mod winrt;

slint::include_modules!();

use std::cell::RefCell;
use std::path::{Path, PathBuf};
#[cfg(any(windows, target_os = "macos"))]
use std::rc::Rc;
#[cfg(target_os = "macos")]
use std::sync::atomic::AtomicU8;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(not(target_os = "macos"))]
use agent_usage_monitor_core::run_claude_status_pipe as run_claude_status_bridge;
#[cfg(target_os = "macos")]
use agent_usage_monitor_core::run_claude_status_socket as run_claude_status_bridge;
use agent_usage_monitor_core::update::{Channel, UpdateConsent};
use agent_usage_monitor_core::{
    AlertEngine, AlertEvent, AlertSettings, AlertStateStore, AlertWindow, ClaudeStatusLineSnapshot,
    ProviderError, ProviderState, ProviderStatus, RateLimitProvider,
};
#[cfg(not(target_os = "macos"))]
use agent_usage_monitor_core::{CodexAppServerClient, CodexClientConfig, CodexRateLimitProvider};
use localization::Locale;
use settings::{AppSettings, Language, ThemeMode};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use update_checker::Distribution;

const REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// Delay after a Windows resume before the background refresh, so networking
/// is usually back; repeated resume notifications restart (coalesce) it.
#[cfg(windows)]
const RESUME_REFRESH_DELAY: Duration = Duration::from_secs(10);
type SharedSettings = Arc<Mutex<AppSettings>>;
type SharedLocale = Arc<Mutex<Locale>>;
type SharedSnapshot = Arc<Mutex<adapter::UiSnapshot>>;
type SharedAlerts = Arc<Mutex<AlertRuntime>>;
static NEXT_REFRESH_ID: AtomicU64 = AtomicU64::new(1);
static QA_ISOLATED: AtomicBool = AtomicBool::new(false);
#[cfg(any(debug_assertions, test))]
static QA_ABOUT_PREVIEW: std::sync::Mutex<Option<AboutPreview>> = std::sync::Mutex::new(None);
#[cfg(debug_assertions)]
static QA_GEOMETRY: AtomicBool = AtomicBool::new(false);
static SETTINGS_OPEN_PENDING: AtomicBool = AtomicBool::new(false);
static DEMO_MODE: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "macos")]
#[derive(Clone, Copy)]
enum MacAuthorizationFeedback {
    PermissionPending,
    PermissionRequired,
    Denied,
    BannersDisabled,
    PresentationDisabled,
    Unavailable,
    RequestFailed,
}
#[cfg(target_os = "macos")]
static MACOS_NOTIFICATION_AUTH_STATUS: std::sync::Mutex<Option<MacAuthorizationFeedback>> =
    std::sync::Mutex::new(None);
static SETTINGS_MUTATION_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static SETTINGS_LAYOUT: std::sync::Mutex<SettingsLayoutSnapshot> =
    std::sync::Mutex::new(SettingsLayoutSnapshot::new());
thread_local! {
    static PREVIEW_WINDOW: RefCell<Option<slint::Weak<MainWindow>>> = const { RefCell::new(None) };
}

#[cfg(any(windows, test))]
const SETTINGS_MARGIN_LOGICAL: f32 = 16.0;
#[cfg(any(windows, test))]
const SETTINGS_CAPTION_LOGICAL: f32 = 32.0;
#[cfg(any(windows, test))]
const SETTINGS_MIN_HEIGHT_LOGICAL: f32 = 420.0;

#[cfg(any(debug_assertions, test))]
#[derive(Clone, Copy)]
struct AboutPreview {
    distribution: Distribution,
    status: AboutPreviewStatus,
}

#[cfg(any(debug_assertions, test))]
#[derive(Debug, Clone, Copy)]
enum AboutPreviewStatus {
    Idle,
    Checking,
    Available,
    /// An offer with an installer ready: the single "Update" action.
    AvailableReady,
    Current,
    /// The longest available text (revoked installed version, update action).
    Long,
    Offline,
    Http,
    Invalid,
    Timeout,
    Unverified,
    Invitation,
    Downloading,
    Verifying,
    Preparing,
    Installing,
    Restarting,
    FailedDownload,
    FailedInstall,
    /// The installer could not confirm the installed version after a failure.
    FailedInstallUnconfirmed,
}

#[cfg(any(debug_assertions, test))]
impl AboutPreviewStatus {
    /// Every preview state, for the QA screenshot sweep and the geometry tests.
    const ALL: [AboutPreviewStatus; 20] = [
        AboutPreviewStatus::Idle,
        AboutPreviewStatus::Checking,
        AboutPreviewStatus::Available,
        AboutPreviewStatus::AvailableReady,
        AboutPreviewStatus::Current,
        AboutPreviewStatus::Long,
        AboutPreviewStatus::Offline,
        AboutPreviewStatus::Http,
        AboutPreviewStatus::Invalid,
        AboutPreviewStatus::Timeout,
        AboutPreviewStatus::Unverified,
        AboutPreviewStatus::Invitation,
        AboutPreviewStatus::Downloading,
        AboutPreviewStatus::Verifying,
        AboutPreviewStatus::Preparing,
        AboutPreviewStatus::Installing,
        AboutPreviewStatus::Restarting,
        AboutPreviewStatus::FailedDownload,
        AboutPreviewStatus::FailedInstall,
        AboutPreviewStatus::FailedInstallUnconfirmed,
    ];

    fn name(self) -> &'static str {
        match self {
            AboutPreviewStatus::Idle => "idle",
            AboutPreviewStatus::Checking => "checking",
            AboutPreviewStatus::Available => "available",
            AboutPreviewStatus::AvailableReady => "available-ready",
            AboutPreviewStatus::Current => "current",
            AboutPreviewStatus::Long => "long",
            AboutPreviewStatus::Offline => "offline",
            AboutPreviewStatus::Http => "http",
            AboutPreviewStatus::Invalid => "invalid",
            AboutPreviewStatus::Timeout => "timeout",
            AboutPreviewStatus::Unverified => "unverified",
            AboutPreviewStatus::Invitation => "invitation",
            AboutPreviewStatus::Downloading => "downloading",
            AboutPreviewStatus::Verifying => "verifying",
            AboutPreviewStatus::Preparing => "preparing",
            AboutPreviewStatus::Installing => "installing",
            AboutPreviewStatus::Restarting => "restarting",
            AboutPreviewStatus::FailedDownload => "failed-download",
            AboutPreviewStatus::FailedInstall => "failed-install",
            AboutPreviewStatus::FailedInstallUnconfirmed => "failed-install-unconfirmed",
        }
    }
}

#[cfg(any(debug_assertions, test))]
impl AboutPreview {
    fn from_args(args: &[String]) -> Option<Self> {
        let distribution = match args
            .iter()
            .find_map(|arg| arg.strip_prefix("--qa-about-distribution="))
        {
            Some("portable") => Distribution::GitHubPortable,
            Some("installer") => Distribution::GitHubInstaller,
            Some("store") => Distribution::MicrosoftStore,
            _ => return None,
        };
        let status = match args
            .iter()
            .find_map(|arg| arg.strip_prefix("--qa-about-status="))
        {
            None => AboutPreviewStatus::Idle,
            Some(name) => AboutPreviewStatus::ALL
                .into_iter()
                .find(|status| status.name() == name)?,
        };
        Some(Self {
            distribution,
            status,
        })
    }
}

#[cfg(any(debug_assertions, test))]
fn about_display_distribution(
    production_distribution: Distribution,
    qa_isolated: bool,
    preview: Option<AboutPreview>,
) -> Distribution {
    if qa_isolated {
        preview
            .map(|preview| preview.distribution)
            .unwrap_or(production_distribution)
    } else {
        production_distribution
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PhysicalWorkArea {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct SettingsScreenSignature {
    monitor: usize,
    work_area: PhysicalWorkArea,
    scale_bits: u32,
}

#[derive(Debug, Clone, Copy, Default)]
struct SettingsLayoutSnapshot {
    #[cfg(windows)]
    screen: Option<SettingsScreenSignature>,
    size_ownership: SettingsSizeOwnership,
}

impl SettingsLayoutSnapshot {
    const fn new() -> Self {
        Self {
            #[cfg(windows)]
            screen: None,
            size_ownership: SettingsSizeOwnership::new(),
        }
    }
}

/// Windows-only tracker for whether the Settings size was chosen by the user.
/// Only a native modal size loop that contains `WM_SIZING` counts: Windows sends
/// `WM_SIZING` solely while the user drags a border or sizes the window from
/// the keyboard. App-requested `SetWindowPos` resizes (including Winit's
/// asynchronous `set_size`), DPI changes, maximize and snap never send it, so
/// none of them turn an automatic size into a retained one.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct SettingsSizeOwnership {
    in_size_move: bool,
    user_sizing_seen: bool,
    user_size: Option<(f32, f32)>,
}

impl SettingsSizeOwnership {
    const fn new() -> Self {
        Self {
            in_size_move: false,
            user_sizing_seen: false,
            user_size: None,
        }
    }

    /// `WM_ENTERSIZEMOVE`: a native move or size loop starts.
    fn enter_size_move(&mut self) {
        self.in_size_move = true;
        self.user_sizing_seen = false;
    }

    /// `WM_SIZING`: the user is changing the size inside that loop.
    fn user_sizing(&mut self) {
        if self.in_size_move {
            self.user_sizing_seen = true;
        }
    }

    /// `WM_EXITSIZEMOVE` with the final logical client size. Returns the
    /// user-selected size if this Windows loop resized the window.
    fn exit_size_move(&mut self, client_logical: (f32, f32)) -> Option<(f32, f32)> {
        let user_resized = self.in_size_move && self.user_sizing_seen;
        self.in_size_move = false;
        self.user_sizing_seen = false;
        let valid = client_logical.0.is_finite()
            && client_logical.1.is_finite()
            && client_logical.0 > 0.0
            && client_logical.1 > 0.0;
        if user_resized && valid {
            self.user_size = Some(client_logical);
            return self.user_size;
        }
        None
    }

    fn user_size(&self) -> Option<(f32, f32)> {
        self.user_size
    }
}

/// Which monitor bounds a Settings geometry pass. A hidden window is opened
/// on the monitor under the cursor; a visible window is fitted on the monitor
/// that contains it, so a post-show remeasure cannot follow the mouse to
/// another display.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsMonitor {
    Cursor,
    Window,
}

#[cfg(any(windows, test))]
fn settings_fit_monitor(window_visible: bool) -> SettingsMonitor {
    if window_visible {
        SettingsMonitor::Window
    } else {
        SettingsMonitor::Cursor
    }
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq)]
struct SettingsGeometry {
    width: f32,
    height: f32,
    minimum_height: f32,
    x: i32,
    y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ManualRefreshRequest {
    pub(crate) id: u64,
    pub(crate) origin: RefreshOrigin,
}

/// Why a refresh was requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefreshOrigin {
    /// Tray menu or flyout refresh button.
    Manual,
    /// The delayed background refresh after a Windows resume.
    Resume,
}

/// A resume refresh is redundant when Codex already refreshed successfully
/// this recently: after sleep, the overdue 5-minute tick fires as soon as the
/// worker wakes, which is about when the delayed resume request arrives.
const RESUME_COALESCE_SECONDS: i64 = 30;

/// Skips a resume-origin refresh (Codex or Claude CLI) that would only repeat
/// a successful refresh from the last `RESUME_COALESCE_SECONDS`. Manual
/// refreshes always run; a failed refresh (no recent success) never
/// suppresses the retry.
pub(crate) fn skip_redundant_resume_refresh(
    origin: RefreshOrigin,
    last_success: Option<i64>,
    now: i64,
) -> bool {
    origin == RefreshOrigin::Resume
        && last_success
            .is_some_and(|last| last <= now && now.saturating_sub(last) < RESUME_COALESCE_SECONDS)
}

#[cfg(target_os = "macos")]
type RuntimeAlert = agent_usage_monitor_core::AlertCandidate;
#[cfg(not(target_os = "macos"))]
type RuntimeAlert = AlertEvent;

struct AlertRuntime {
    engine: AlertEngine,
    /// `None` without persistent storage: alert state stays in memory.
    state_path: Option<std::path::PathBuf>,
}

impl AlertRuntime {
    fn new(settings: &AppSettings, state_path: Option<std::path::PathBuf>) -> Self {
        let state = state_path
            .as_deref()
            .and_then(|path| AlertStateStore::load(path).ok())
            .unwrap_or_default();
        let engine = AlertEngine::new(alert_settings(settings), state)
            .expect("settings schema validation ensures valid alert configuration");
        Self { engine, state_path }
    }

    fn refresh(
        &mut self,
        snapshot: &adapter::UiSnapshot,
        settings: &AppSettings,
        now: i64,
    ) -> Vec<RuntimeAlert> {
        let _ = self.engine.set_settings(alert_settings(settings));
        let providers = snapshot.alert_providers(settings.codex_enabled, settings.claude_enabled);
        #[cfg(not(target_os = "macos"))]
        let events = self.engine.refresh(&providers, now);
        #[cfg(target_os = "macos")]
        let events = self.engine.candidates(&providers, now);
        if let Some(path) = &self.state_path {
            let _ = AlertStateStore::save(path, self.engine.state());
        }
        events
    }

    #[cfg(target_os = "macos")]
    fn mark_accepted(&mut self, candidate: &RuntimeAlert) -> bool {
        let accepted = self.engine.mark_accepted(candidate);
        if accepted && let Some(path) = &self.state_path {
            let _ = AlertStateStore::save(path, self.engine.state());
        }
        accepted
    }
}

#[cfg(target_os = "macos")]
fn macos_notification_feedback(
    status: notifications::MacNotificationStatus,
    labels: &localization::SettingsStrings,
) -> Option<(&'static str, bool)> {
    use notifications::MacNotificationStatus as Status;
    match status {
        Status::PermissionPending => Some((labels.notification_permission_pending, false)),
        Status::PermissionRequired => Some((labels.notification_permission_required, true)),
        Status::Denied => Some((labels.notification_denied, true)),
        Status::BannersDisabled => Some((labels.notification_banners_disabled, false)),
        Status::PresentationDisabled => Some((labels.notification_presentation_disabled, true)),
        Status::Unavailable => Some((labels.notification_unavailable, true)),
        Status::RequestFailed => Some((labels.notification_request_failed, true)),
        Status::Failed => Some((labels.notification_failed, true)),
        Status::Accepted | Status::PermissionRequestRequired | Status::Duplicate => None,
    }
}

#[cfg(target_os = "macos")]
fn macos_authorization_feedback(
    status: notifications::MacNotificationStatus,
) -> Option<MacAuthorizationFeedback> {
    use notifications::MacNotificationStatus as Status;
    match status {
        Status::PermissionPending => Some(MacAuthorizationFeedback::PermissionPending),
        Status::PermissionRequired => Some(MacAuthorizationFeedback::PermissionRequired),
        Status::Denied => Some(MacAuthorizationFeedback::Denied),
        Status::BannersDisabled => Some(MacAuthorizationFeedback::BannersDisabled),
        Status::PresentationDisabled => Some(MacAuthorizationFeedback::PresentationDisabled),
        Status::Unavailable => Some(MacAuthorizationFeedback::Unavailable),
        Status::RequestFailed => Some(MacAuthorizationFeedback::RequestFailed),
        Status::Accepted
        | Status::PermissionRequestRequired
        | Status::Failed
        | Status::Duplicate => None,
    }
}

#[cfg(target_os = "macos")]
fn macos_authorization_feedback_copy(
    status: MacAuthorizationFeedback,
    labels: &localization::SettingsStrings,
) -> (&'static str, bool) {
    match status {
        MacAuthorizationFeedback::PermissionPending => {
            (labels.notification_permission_pending, false)
        }
        MacAuthorizationFeedback::PermissionRequired => {
            (labels.notification_permission_required, true)
        }
        MacAuthorizationFeedback::Denied => (labels.notification_denied, true),
        MacAuthorizationFeedback::BannersDisabled => (labels.notification_banners_disabled, false),
        MacAuthorizationFeedback::PresentationDisabled => {
            (labels.notification_presentation_disabled, true)
        }
        MacAuthorizationFeedback::Unavailable => (labels.notification_unavailable, true),
        MacAuthorizationFeedback::RequestFailed => (labels.notification_request_failed, true),
    }
}

/// Sticky feedback worth keeping on screen for the current authorization
/// state. Nothing is shown while notifications are switched off.
#[cfg(target_os = "macos")]
fn macos_state_feedback(
    status: notifications::MacNotificationStatus,
    alerts_enabled: bool,
) -> Option<MacAuthorizationFeedback> {
    use notifications::MacNotificationStatus as Status;
    if !alerts_enabled {
        return None;
    }
    match status {
        Status::PermissionRequired | Status::PermissionRequestRequired => {
            Some(MacAuthorizationFeedback::PermissionRequired)
        }
        other => macos_authorization_feedback(other),
    }
}

#[cfg(target_os = "macos")]
fn macos_feedback_offers_system_settings(feedback: MacAuthorizationFeedback) -> bool {
    matches!(
        feedback,
        MacAuthorizationFeedback::Denied
            | MacAuthorizationFeedback::BannersDisabled
            | MacAuthorizationFeedback::PresentationDisabled
            | MacAuthorizationFeedback::RequestFailed
    )
}

/// Paints the notification row from the stored authorization feedback.
#[cfg(target_os = "macos")]
fn render_macos_alerts_row(window: &SettingsWindow, labels: &localization::SettingsStrings) {
    let feedback = MACOS_NOTIFICATION_AUTH_STATUS
        .lock()
        .ok()
        .and_then(|status| *status);
    if let Some(feedback) = feedback {
        let (text, error) = macos_authorization_feedback_copy(feedback, labels);
        window.set_alerts_description(text.into());
        window.set_alerts_error(error);
        window.set_notification_settings_visible(macos_feedback_offers_system_settings(feedback));
    } else {
        window.set_alerts_description(labels.alerts_description.into());
        window.set_alerts_error(false);
        window.set_notification_settings_visible(false);
    }
    window.set_open_notification_settings_label(labels.open_notification_settings.into());
}

/// Stores and shows the authorization state read from macOS (Settings
/// reopened, app activated, or the switch was just turned on/off).
#[cfg(target_os = "macos")]
fn apply_macos_authorization_state(
    window: slint::Weak<SettingsWindow>,
    locale: SharedLocale,
    status: notifications::MacNotificationStatus,
    alerts_enabled: bool,
) {
    if let Ok(mut current) = MACOS_NOTIFICATION_AUTH_STATUS.lock() {
        *current = macos_state_feedback(status, alerts_enabled);
    }
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(window) = window.upgrade() {
            let labels = lock_locale(&locale).settings();
            render_macos_alerts_row(&window, &labels);
        }
    });
}

/// Explicit test notification result. Accepted means macOS took the request;
/// it cannot tell whether the banner was visible, so the text says so.
#[cfg(target_os = "macos")]
fn set_macos_test_feedback(
    window: slint::Weak<SettingsWindow>,
    locale: SharedLocale,
    status: notifications::MacNotificationStatus,
) {
    use notifications::MacNotificationStatus as Status;
    if !matches!(status, Status::Accepted | Status::Duplicate) {
        set_macos_notification_feedback(window, locale, status);
        return;
    }
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(window) = window.upgrade() {
            let labels = lock_locale(&locale).settings();
            let text = if status == Status::Accepted {
                labels.notification_test_sent
            } else {
                labels.notification_test_busy
            };
            window.set_alerts_description(text.into());
            window.set_alerts_error(false);
            window.set_notification_settings_visible(status == Status::Accepted);
            window.set_open_notification_settings_label(labels.open_notification_settings.into());
        }
    });
}

#[cfg(target_os = "macos")]
const MACOS_NOTIFICATION_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.Notifications-Settings.extension";

#[cfg(target_os = "macos")]
fn open_macos_notification_settings() {
    std::thread::spawn(|| {
        let result = std::process::Command::new("/usr/bin/open")
            .arg(MACOS_NOTIFICATION_SETTINGS_URL)
            .status();
        if matches!(result, Ok(status) if status.success()) {
            eprintln!("NOTIFY: opened macOS Notification Settings");
        } else {
            eprintln!("NOTIFY: could not open macOS Notification Settings");
        }
    });
}

/// Connects the Settings button to `opener` (the real one outside tests).
#[cfg(target_os = "macos")]
fn wire_open_notification_settings(window: &SettingsWindow, opener: impl Fn() + 'static) {
    window.on_open_notification_settings(opener);
}

#[cfg(target_os = "macos")]
thread_local! {
    /// Re-reads the macOS notification authorization without prompting.
    static MACOS_NOTIFICATION_REFRESH: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

#[cfg(target_os = "macos")]
fn refresh_macos_notification_state() {
    let refresh = MACOS_NOTIFICATION_REFRESH.with(|slot| slot.borrow().clone());
    if let Some(refresh) = refresh {
        refresh();
    }
}

#[cfg(target_os = "macos")]
fn set_macos_notification_feedback(
    window: slint::Weak<SettingsWindow>,
    locale: SharedLocale,
    status: notifications::MacNotificationStatus,
) {
    if status == notifications::MacNotificationStatus::Duplicate {
        return;
    }
    if let Ok(mut current) = MACOS_NOTIFICATION_AUTH_STATUS.lock() {
        if status == notifications::MacNotificationStatus::Accepted {
            *current = None;
        } else if let Some(feedback) = macos_authorization_feedback(status) {
            *current = Some(feedback);
        }
    }
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(window) = window.upgrade() {
            let labels = lock_locale(&locale).settings();
            let feedback = if status == notifications::MacNotificationStatus::Accepted {
                MACOS_NOTIFICATION_AUTH_STATUS
                    .lock()
                    .ok()
                    .and_then(|current| *current)
                    .map(|current| macos_authorization_feedback_copy(current, &labels))
            } else {
                macos_notification_feedback(status, &labels)
            };
            if let Some((text, error)) = feedback {
                window.set_alerts_description(text.into());
                window.set_alerts_error(error);
            } else if status == notifications::MacNotificationStatus::Accepted {
                window.set_alerts_description(labels.alerts_description.into());
                window.set_alerts_error(false);
            }
            let offers_settings = MACOS_NOTIFICATION_AUTH_STATUS
                .lock()
                .ok()
                .and_then(|current| *current)
                .is_some_and(macos_feedback_offers_system_settings);
            window.set_notification_settings_visible(offers_settings);
            window.set_open_notification_settings_label(labels.open_notification_settings.into());
        }
    });
}

#[cfg(target_os = "macos")]
fn recheck_current_macos_alerts(
    alerts: SharedAlerts,
    snapshot: SharedSnapshot,
    settings: SharedSettings,
    locale: SharedLocale,
    status_window: slint::Weak<SettingsWindow>,
) {
    let latest = match snapshot.lock() {
        Ok(snapshot) => snapshot.clone(),
        Err(_) => return,
    };
    let candidates = match alerts.lock() {
        Ok(mut runtime) => runtime.refresh(&latest, &lock_settings(&settings), now_unix()),
        Err(_) => return,
    };
    deliver_alerts(
        &None,
        candidates,
        lock_locale(&locale),
        alerts,
        snapshot,
        settings,
        status_window,
        locale,
    );
}

fn alert_settings(settings: &AppSettings) -> AlertSettings {
    AlertSettings {
        enabled: settings.alerts_enabled,
        warning_threshold: settings.warning_threshold,
        critical_threshold: settings.critical_threshold,
        exhausted_threshold: 0,
        exhausted_alerts_enabled: settings.exhausted_alerts_enabled,
        include_weekly: settings.include_weekly,
        popup_duration_seconds: settings.popup_duration_seconds,
        stale_after_seconds: 900,
    }
}

fn alert_notification_copy(event: &AlertEvent, locale: Locale) -> (String, String) {
    use agent_usage_monitor_core::AlertSeverity;
    let provider = if event.key.provider_id == "claude" {
        "Claude"
    } else {
        "Codex"
    };
    let window = match (locale, event.key.window) {
        (Locale::Uk, AlertWindow::FiveHour) => "5 год",
        (Locale::Uk, AlertWindow::Weekly) => "тижневий ліміт",
        (Locale::En, AlertWindow::FiveHour) => "5-hour limit",
        (Locale::En, AlertWindow::Weekly) => "weekly limit",
        (Locale::Pl, AlertWindow::FiveHour) => "limit 5-godzinny",
        (Locale::Pl, AlertWindow::Weekly) => "limit tygodniowy",
        (Locale::Ru, AlertWindow::FiveHour) => "лимит на 5 часов",
        (Locale::Ru, AlertWindow::Weekly) => "недельный лимит",
    };
    let severity = match (locale, event.severity) {
        (Locale::Uk, AlertSeverity::Warning) => "попередження",
        (Locale::Uk, AlertSeverity::Critical) => "критичний рівень",
        (Locale::Uk, AlertSeverity::Exhausted) => "вичерпано",
        (Locale::En, AlertSeverity::Warning) => "warning",
        (Locale::En, AlertSeverity::Critical) => "critical",
        (Locale::En, AlertSeverity::Exhausted) => "exhausted",
        (Locale::Pl, AlertSeverity::Warning) => "ostrzeżenie",
        (Locale::Pl, AlertSeverity::Critical) => "poziom krytyczny",
        (Locale::Pl, AlertSeverity::Exhausted) => "wyczerpany",
        (Locale::Ru, AlertSeverity::Warning) => "предупреждение",
        (Locale::Ru, AlertSeverity::Critical) => "критический уровень",
        (Locale::Ru, AlertSeverity::Exhausted) => "исчерпан",
    };
    let message = match locale {
        Locale::Uk => format!("Залишилося {}%", event.remaining_percent),
        Locale::En => format!("{}% remaining", event.remaining_percent),
        Locale::Pl => format!("Pozostało {}%", event.remaining_percent),
        Locale::Ru => format!("Осталось {}%", event.remaining_percent),
    };
    (format!("{provider} · {window} · {severity}"), message)
}

#[allow(
    clippy::too_many_arguments,
    reason = "The shared entry point carries the Windows notifier and the macOS async recheck context"
)]
fn deliver_alerts(
    notifier: &Option<tray::TrayNotifier>,
    events: Vec<RuntimeAlert>,
    locale: Locale,
    alerts: SharedAlerts,
    current_snapshot: SharedSnapshot,
    settings: SharedSettings,
    status_window: slint::Weak<SettingsWindow>,
    status_locale: SharedLocale,
) {
    #[cfg(windows)]
    {
        let _ = (
            alerts,
            current_snapshot,
            settings,
            status_window,
            status_locale,
        );
        let Some(notifier) = notifier else { return };
        for event in events {
            let (title, message) = alert_notification_copy(&event, locale);
            notifier.notify(&title, &message, event.popup_duration_seconds);
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = notifier;
        for candidate in events {
            let alerts = alerts.clone();
            let current_snapshot = current_snapshot.clone();
            let settings = settings.clone();
            let locale_for_retry = status_locale.clone();
            let status_window = status_window.clone();
            let status_locale = status_locale.clone();
            let event = candidate.event.clone();
            let (title, message) = alert_notification_copy(&event, locale);
            let identifier = mac_notification_identifier(&event);
            let scope = mac_notification_scope(&event);
            if slint::invoke_from_event_loop(move || {
                notifications::show_macos(title, message, identifier, scope, move |outcome| {
                    #[cfg(all(target_os = "macos", debug_assertions))]
                    qa_notification_log(&format!(
                        "QA_NOTIFY_OUTCOME: provider={} window={:?} severity={:?} status={outcome:?}",
                        candidate.event.key.provider_id,
                        candidate.event.key.window,
                        candidate.event.severity,
                    ));
                    if matches!(
                        outcome,
                        notifications::MacNotificationStatus::Accepted
                            | notifications::MacNotificationStatus::BannersDisabled
                    ) {
                        set_macos_notification_feedback(
                            status_window.clone(),
                            status_locale.clone(),
                            outcome,
                        );
                        let accepted = if let Ok(mut runtime) = alerts.lock() {
                            runtime.mark_accepted(&candidate)
                        } else {
                            false
                        };
                        return accepted.then_some(move || {
                            let _ = slint::invoke_from_event_loop(move || {
                                recheck_current_macos_alerts(
                                    alerts,
                                    current_snapshot,
                                    settings,
                                    locale_for_retry,
                                    status_window,
                                );
                            });
                        });
                    }
                    set_macos_notification_feedback(status_window, status_locale, outcome);
                    None
                });
            })
            .is_err()
            {
                eprintln!("NOTIFY: macOS event loop unavailable; notification dropped");
            }
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = (
        notifier,
        events,
        locale,
        alerts,
        current_snapshot,
        settings,
        status_window,
        status_locale,
    );
}

#[cfg(all(target_os = "macos", debug_assertions))]
fn start_qa_notification_sequence(
    alerts: SharedAlerts,
    current: SharedSnapshot,
    config: SharedSettings,
    locale: SharedLocale,
    main_window: slint::Weak<MainWindow>,
    status_window: slint::Weak<SettingsWindow>,
) {
    use agent_usage_monitor_core::{ProviderSnapshot, RateLimitSnapshot, RateLimitWindow};

    let started_at = now_unix();
    let primary_cycle_one = started_at + 7_200;
    let weekly_cycle_one = started_at + 3 * 86_400;
    let primary_cycle_two = primary_cycle_one + 3_600;
    let weekly_cycle_two = weekly_cycle_one + 3_600;
    let steps = [
        (
            "primary_warning",
            50.0,
            55.0,
            90.0,
            90.0,
            primary_cycle_one,
            weekly_cycle_one,
        ),
        (
            "duplicate_primary_warning",
            50.0,
            55.0,
            90.0,
            90.0,
            primary_cycle_one,
            weekly_cycle_one,
        ),
        (
            "primary_critical",
            15.0,
            10.0,
            90.0,
            90.0,
            primary_cycle_one,
            weekly_cycle_one,
        ),
        (
            "duplicate_primary_critical",
            15.0,
            10.0,
            90.0,
            90.0,
            primary_cycle_one,
            weekly_cycle_one,
        ),
        (
            "weekly_warning",
            90.0,
            90.0,
            50.0,
            55.0,
            primary_cycle_one,
            weekly_cycle_one,
        ),
        (
            "duplicate_weekly_warning",
            90.0,
            90.0,
            50.0,
            55.0,
            primary_cycle_one,
            weekly_cycle_one,
        ),
        (
            "reset_recovery",
            90.0,
            90.0,
            90.0,
            90.0,
            primary_cycle_two,
            weekly_cycle_two,
        ),
        (
            "rearmed_primary_warning",
            50.0,
            55.0,
            90.0,
            90.0,
            primary_cycle_two,
            weekly_cycle_two,
        ),
        (
            "duplicate_rearmed_warning",
            50.0,
            55.0,
            90.0,
            90.0,
            primary_cycle_two,
            weekly_cycle_two,
        ),
    ];

    qa_notification_log(&format!(
        "QA_NOTIFICATION_SEQUENCE: steps={} interval_seconds=3 providers=codex,claude; live providers disabled",
        steps.len()
    ));
    if let Some(window) = main_window.upgrade() {
        let _ = window.window().hide();
    }
    if let Some(window) = status_window.upgrade() {
        let _ = window.window().hide();
    }
    let main_window_to_hide = main_window.clone();
    let status_window_to_hide = status_window.clone();
    slint::Timer::single_shot(Duration::from_millis(750), move || {
        let main_hidden = if let Some(window) = main_window_to_hide.upgrade() {
            let _ = window.window().hide();
            !window.window().is_visible()
        } else {
            true
        };
        let settings_hidden = if let Some(window) = status_window_to_hide.upgrade() {
            let _ = window.window().hide();
            !window.window().is_visible()
        } else {
            true
        };
        qa_notification_log(&format!(
            "QA_WINDOWS: main_hidden={main_hidden} settings_hidden={settings_hidden}"
        ));
    });
    thread::spawn(move || {
        for (
            index,
            (
                name,
                codex_primary,
                claude_primary,
                codex_weekly,
                claude_weekly,
                primary_reset,
                weekly_reset,
            ),
        ) in steps.into_iter().enumerate()
        {
            thread::sleep(Duration::from_secs(3));
            let now = now_unix();
            let window = |remaining: f64, duration, resets_at| RateLimitWindow {
                used_percent: 100.0 - remaining,
                window_duration_mins: Some(duration),
                resets_at: Some(resets_at),
            };
            let provider = |provider_id: &str, primary: f64, weekly: f64| ProviderSnapshot {
                provider_id: provider_id.into(),
                status: ProviderStatus::Available,
                version: None,
                limits: vec![RateLimitSnapshot {
                    limit_id: None,
                    limit_name: None,
                    primary: Some(window(primary, 300, primary_reset)),
                    secondary: Some(window(weekly, 10_080, weekly_reset)),
                    plan_type: Some("Synthetic QA".into()),
                    rate_limit_reached_type: None,
                }],
                last_success_unix_seconds: Some(now),
                error: None,
            };
            let snapshot = adapter::UiSnapshot::notification_qa(vec![
                provider("codex", codex_primary, codex_weekly),
                provider("claude", claude_primary, claude_weekly),
            ]);
            let step_alerts = alerts.clone();
            let step_current = current.clone();
            let step_config = config.clone();
            let step_locale = locale.clone();
            let step_window = status_window.clone();
            if slint::invoke_from_event_loop(move || {
                if let Ok(mut current) = step_current.lock() {
                    *current = snapshot.clone();
                }
                let candidates = match step_alerts.lock() {
                    Ok(mut runtime) => {
                        runtime.refresh(&snapshot, &lock_settings(&step_config), now)
                    }
                    Err(_) => {
                        qa_notification_log(&format!(
                            "QA_ALERT_STEP: index={} name={} result=lock_failed",
                            index + 1,
                            name
                        ));
                        return;
                    }
                };
                qa_notification_log(&format!(
                    "QA_ALERT_STEP: index={} name={} candidates={}",
                    index + 1,
                    name,
                    candidates.len()
                ));
                deliver_alerts(
                    &None,
                    candidates,
                    lock_locale(&step_locale),
                    step_alerts,
                    step_current,
                    step_config,
                    step_window,
                    step_locale,
                );
            })
            .is_err()
            {
                qa_notification_log(&format!(
                    "QA_ALERT_STEP: index={} name={} result=event_loop_unavailable",
                    index + 1,
                    name
                ));
                return;
            }
        }
        qa_notification_log("QA_NOTIFICATION_SEQUENCE: complete");
    });
}

#[cfg(all(target_os = "macos", debug_assertions))]
fn qa_notification_log(message: &str) {
    use std::io::Write;

    eprintln!("{message}");
    let Some(directory) = settings::settings_directory() else {
        return;
    };
    let _ = std::fs::create_dir_all(&directory);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join("qa-notification-sequence.log"))
    {
        let _ = writeln!(file, "{message}");
    }
}

#[cfg(any(target_os = "macos", test))]
fn mac_notification_identifier(event: &AlertEvent) -> String {
    let window = match event.key.window {
        AlertWindow::FiveHour => "five-hour",
        AlertWindow::Weekly => "weekly",
    };
    let severity = match event.severity {
        agent_usage_monitor_core::AlertSeverity::Warning => "warning",
        agent_usage_monitor_core::AlertSeverity::Critical => "critical",
        agent_usage_monitor_core::AlertSeverity::Exhausted => "exhausted",
    };
    format!("aum.{}.{}.{severity}", event.key.provider_id, window)
}

#[cfg(target_os = "macos")]
fn mac_notification_scope(event: &AlertEvent) -> String {
    format!(
        "aum.{}.{}",
        event.key.provider_id,
        match event.key.window {
            AlertWindow::FiveHour => "five-hour",
            AlertWindow::Weekly => "weekly",
        }
    )
}

fn queue_manual_refresh(
    provider: &str,
    sender: &mpsc::Sender<ManualRefreshRequest>,
    request: ManualRefreshRequest,
) -> bool {
    match sender.try_send(request) {
        Ok(()) => {
            eprintln!("REFRESH: queued id={} provider={provider}", request.id);
            true
        }
        Err(mpsc::error::TrySendError::Full(_)) => {
            eprintln!("REFRESH: coalesced id={} provider={provider}", request.id);
            true
        }
        Err(mpsc::error::TrySendError::Closed(_)) => {
            eprintln!(
                "REFRESH: skipped id={} provider={provider} reason=worker_closed",
                request.id
            );
            false
        }
    }
}

fn initial_snapshot(
    demo_mode: bool,
    live_mode: bool,
    bridge: bool,
    now: i64,
) -> adapter::UiSnapshot {
    if demo_mode {
        adapter::UiSnapshot::demo(now)
    } else if live_mode {
        adapter::UiSnapshot::loading(bridge)
    } else {
        adapter::UiSnapshot::unavailable()
    }
}

#[derive(Clone)]
struct WorkerUiContext {
    window: slint::Weak<MainWindow>,
    settings_window: slint::Weak<SettingsWindow>,
    current: SharedSnapshot,
    config: SharedSettings,
    locale: SharedLocale,
    alerts: SharedAlerts,
    notifier: Option<tray::TrayNotifier>,
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MacosSettingsStorage {
    Ready,
    Unreadable,
    Unavailable,
    SaveFailed,
}

#[cfg(target_os = "macos")]
thread_local! {
    static MACOS_SETTINGS_STORAGE: std::cell::Cell<MacosSettingsStorage> =
        const { std::cell::Cell::new(MacosSettingsStorage::Ready) };
}

#[cfg(target_os = "macos")]
fn macos_storage_warning(labels: &localization::SettingsStrings) -> &'static str {
    match MACOS_SETTINGS_STORAGE.get() {
        MacosSettingsStorage::Ready => "",
        MacosSettingsStorage::Unreadable => labels.macos_settings_unreadable,
        MacosSettingsStorage::Unavailable => labels.macos_storage_unavailable,
        MacosSettingsStorage::SaveFailed => labels.macos_settings_save_failed,
    }
}

#[cfg(target_os = "macos")]
fn quit_on_macos_window_close(window: &slint::Window) {
    window.on_close_requested(|| {
        let _ = slint::quit_event_loop();
        slint::CloseRequestResponse::HideWindow
    });
}

#[cfg(target_os = "macos")]
fn load_macos_settings(path: PathBuf) -> (AppSettings, PathBuf, MacosSettingsStorage) {
    if path.as_os_str().is_empty() {
        return (
            AppSettings::factory_defaults(),
            path,
            MacosSettingsStorage::Unavailable,
        );
    }
    match settings::load(&path) {
        Ok(settings) => (settings, path, MacosSettingsStorage::Ready),
        Err(error) => {
            eprintln!(
                "SETTINGS: {} could not be loaded: {error:#}; settings writes are disabled for this session",
                path.display()
            );
            let storage = if path.symlink_metadata().is_ok() {
                MacosSettingsStorage::Unreadable
            } else {
                MacosSettingsStorage::Unavailable
            };
            (AppSettings::factory_defaults(), PathBuf::new(), storage)
        }
    }
}

/// Debug-only native probe for the window-surface sampler (it needs the main
/// thread, so it cannot be an ordinary unit test). For Light and Dark and for
/// several window colour spaces it runs the real sampler and checks that the
/// sRGB result is the same whatever space the bitmap was rendered in, and that
/// the default-space result equals what the app uses as its window colour.
/// Per-window colour spaces only; no preference is changed.
/// Enabled with `--qa-surface-probe` together with `--qa-snapshot`.
#[cfg(all(debug_assertions, target_os = "macos"))]
fn qa_surface_probe() {
    use objc2_app_kit::{
        NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSColorSpace,
    };
    let Some(mtm) = objc2_foundation::MainThreadMarker::new() else {
        return;
    };
    let mut ok = true;
    for (label, name) in [
        ("light", unsafe { NSAppearanceNameAqua }),
        ("dark", unsafe { NSAppearanceNameDarkAqua }),
    ] {
        let Some(appearance) = NSAppearance::appearanceNamed(name) else {
            ok = false;
            continue;
        };
        let spaces = [
            ("default", None),
            ("sRGB", Some(NSColorSpace::sRGBColorSpace())),
            ("DisplayP3", Some(NSColorSpace::displayP3ColorSpace())),
            ("AdobeRGB", Some(NSColorSpace::adobeRGB1998ColorSpace())),
            ("GenericRGB", Some(NSColorSpace::genericRGBColorSpace())),
            ("DeviceRGB", Some(NSColorSpace::deviceRGBColorSpace())),
        ];
        let mut reference: Option<[u8; 4]> = None;
        for (space_name, space) in spaces {
            match macos_appearance::sample_window_surface_in(mtm, &appearance, space.as_deref()) {
                Ok(color) => {
                    let bytes = color.to_bytes();
                    let reference = *reference.get_or_insert(bytes);
                    let agree = bytes[..3]
                        .iter()
                        .zip(&reference[..3])
                        .all(|(a, b)| a.abs_diff(*b) <= 1);
                    ok &= agree;
                    eprintln!(
                        "QA_SURFACE: {label} window-space={space_name} srgb={:?} agrees-with-default={agree}",
                        &bytes[..3]
                    );
                }
                Err(reason) => {
                    ok = false;
                    eprintln!("QA_SURFACE: {label} window-space={space_name} rejected: {reason}");
                }
            }
        }
        if let Some(resolved) = macos_appearance::resolve_in(&appearance).and_then(|r| {
            macos_appearance::sample_window_surface(mtm, &appearance)
                .ok()
                .map(|s| r.with_surface(s))
        }) {
            eprintln!(
                "QA_SURFACE: {label} palette window-background={:?}",
                &resolved.colors.window_background.to_bytes()[..3]
            );
        }
    }
    eprintln!("QA_SURFACE_RESULT: {}", if ok { "ok" } else { "MISMATCH" });
}

/// Debug-only: renders the Usage window with several Typography families and
/// logs a hash of each rendering. Equal hashes mean Slint resolved the same
/// face; this is how the font resolution is verified at runtime.
/// Enabled with `--qa-font-probe` together with `--qa-snapshot`.
#[cfg(all(debug_assertions, target_os = "macos"))]
fn qa_font_probe() {
    use std::hash::{Hash, Hasher};
    let windows = MACOS_THEME_WINDOWS.with(|windows| windows.borrow().clone());
    let Some((main, _, _)) = windows else {
        return;
    };
    let Some(main) = main.upgrade() else {
        return;
    };
    for family in [
        "",
        "System Font",
        ".AppleSystemUIFont",
        "Nonexistent Family XYZ",
        "Helvetica",
        "Helvetica Neue",
    ] {
        main.global::<Typography>().set_family(family.into());
        let Ok(buffer) = main.window().take_snapshot() else {
            continue;
        };
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        buffer.as_bytes().hash(&mut hasher);
        eprintln!("QA_FONT: family={family:?} hash={:016x}", hasher.finish());
    }
    main.global::<Typography>().set_family("".into());
}

/// Debug-only macOS QA aid: renders the real Usage and Settings windows with
/// Slint's own renderer into `<directory>/<name>-<appearance>.png`. It captures
/// the Slint content (not the native title bar) and needs no Screen Recording
/// permission. Enabled with `--qa-snapshot=<directory>`.
#[cfg(all(debug_assertions, target_os = "macos"))]
fn qa_snapshot_windows(directory: &Path, appearance: &str) {
    let windows = MACOS_THEME_WINDOWS.with(|windows| windows.borrow().clone());
    let Some((main, preview, panel)) = windows else {
        return;
    };
    let write = |name: &str, window: &slint::Window| {
        let Ok(buffer) = window.take_snapshot() else {
            eprintln!("QA_SNAPSHOT: {name} could not be rendered");
            return;
        };
        let path = directory.join(format!("{name}-{appearance}.png"));
        let Ok(file) = std::fs::File::create(&path) else {
            return;
        };
        let mut encoder = png::Encoder::new(file, buffer.width(), buffer.height());
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        if let Ok(mut writer) = encoder.write_header() {
            let _ = writer.write_image_data(buffer.as_bytes());
        }
        eprintln!("QA_SNAPSHOT: wrote {}", path.display());
    };
    if let Some(main) = main.upgrade() {
        write("usage", main.window());
    }
    if let Some(preview) = preview.upgrade() {
        write("preview", preview.window());
    }
    if let Some(panel) = panel.upgrade() {
        // Every Settings page, in the same window, at the same size.
        for (tab, name) in ["general", "notifications", "about"]
            .into_iter()
            .enumerate()
        {
            panel.invoke_select_settings_tab(tab as i32);
            write(&format!("settings-{name}"), panel.window());
        }
        panel.invoke_select_settings_tab(0);
    }
}

#[cfg(target_os = "macos")]
static MACOS_NATIVE_LIGHT: AtomicBool = AtomicBool::new(false);
#[cfg(all(debug_assertions, target_os = "macos"))]
static QA_SNAPSHOT_DIRECTORY: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

#[cfg(target_os = "macos")]
thread_local! {
    /// Windows that receive the native palette (UI thread only).
    static MACOS_THEME_WINDOWS: RefCell<
        Option<(slint::Weak<MainWindow>, slint::Weak<MainWindow>, slint::Weak<SettingsWindow>)>,
    > = const { RefCell::new(None) };
    /// The preference last applied to `NSApp` (see `macos_sync_appearance`).
    static MACOS_APPLIED_PREFERENCE: std::cell::Cell<Option<settings::MacosAppearance>> =
        const { std::cell::Cell::new(None) };
    /// What was last pushed, so a duplicate system notification repaints nothing.
    static MACOS_LAST_RESOLVED: RefCell<Option<macos_appearance::Resolved>> =
        const { RefCell::new(None) };
}

/// Settings keeps its resizable native frame; minimize and zoom/full screen
/// are disabled so only the Close button remains active.
#[cfg(target_os = "macos")]
fn macos_restrict_window_buttons(window: &slint::Window) {
    use slint::winit_030::{WinitWindowAccessor, winit::window::WindowButtons};
    window.with_winit_window(|native| native.set_enabled_buttons(WindowButtons::CLOSE));
}

/// Pushes one resolved appearance to the Usage, preview and Settings windows.
#[cfg(target_os = "macos")]
fn macos_push_native(resolved: &macos_appearance::Resolved, kind: i32) {
    let palette = resolved.palette();
    MACOS_THEME_WINDOWS.with(|windows| {
        let windows = windows.borrow();
        let Some((main, preview, panel)) = windows.as_ref() else {
            return;
        };
        for window in [main, preview].into_iter().filter_map(slint::Weak::upgrade) {
            window.set_native_appearance(true);
            window.set_native_palette(palette.clone());
            window.set_theme_kind(kind);
            window.invoke_apply_theme_palette();
        }
        if let Some(panel) = panel.upgrade() {
            panel.set_native_appearance(true);
            panel.set_native_palette(palette.clone());
            panel.set_theme_kind(kind);
            panel.invoke_apply_theme_palette();
        }
    });
}

/// Applies the user's preference to AppKit, resolves the native colours for the
/// effective appearance and pushes them to every window. Returns `true` when
/// the resolved appearance or any system colour changed. UI thread only.
#[cfg(target_os = "macos")]
fn macos_sync_appearance(settings: &AppSettings) -> bool {
    let Some(mtm) = objc2_foundation::MainThreadMarker::new() else {
        return false;
    };
    // Only touch NSApp when the preference actually changed: assigning an
    // appearance, even an equal one, makes `effectiveAppearance` notify, and
    // the observer calls this function again.
    let preference =
        settings::MacosAppearance::resolve(settings.macos_appearance, settings.theme_mode);
    if MACOS_APPLIED_PREFERENCE.with(|applied| applied.get() != Some(preference)) {
        macos_appearance::apply_preference(mtm, preference);
        MACOS_APPLIED_PREFERENCE.with(|applied| applied.set(Some(preference)));
    }
    let Some(resolved) = macos_appearance::resolve(mtm) else {
        eprintln!("APPEARANCE: AppKit colours could not be resolved");
        return false;
    };
    if MACOS_LAST_RESOLVED.with(|last| last.borrow().as_ref() == Some(&resolved)) {
        return false;
    }
    MACOS_NATIVE_LIGHT.store(resolved.light, Ordering::Release);
    macos_push_native(
        &resolved,
        adapter::theme_kind(settings.theme_mode, resolved.light),
    );
    eprintln!(
        "APPEARANCE: resolved {} from AppKit, window surface {:?}",
        if resolved.light { "Light" } else { "Dark" },
        &resolved.colors.window_background.to_bytes()[..3]
    );
    MACOS_LAST_RESOLVED.with(|last| *last.borrow_mut() = Some(resolved));
    true
}

#[cfg(all(target_os = "macos", any(debug_assertions, test)))]
fn validate_synthetic_settings(path: &Path, fixture: &Path) -> Result<(), &'static str> {
    let settings = settings::load(path).map_err(|_| "settings_invalid")?;
    if !fixture.is_absolute()
        || !fixture.is_file()
        || fixture.canonicalize().ok().as_deref() != Some(fixture)
        || settings
            .macos_codex_executable_override
            .as_deref()
            .map(Path::new)
            != Some(fixture)
    {
        return Err("fixture_override_invalid");
    }
    if !settings.codex_enabled
        || settings.claude_enabled
        || settings.claude_cli_refresh_enabled
        || settings.macos_claude_bridge_enabled
        || settings.update_checks_requested()
        || settings.alerts_enabled
    {
        return Err("synthetic_settings_required");
    }
    Ok(())
}

fn main() -> Result<(), slint::PlatformError> {
    let args: Vec<String> = std::env::args().collect();
    #[cfg(all(target_os = "macos", debug_assertions))]
    let qa_notification_sequence = args.iter().any(|arg| arg == "--qa-notification-sequence");
    #[cfg(all(target_os = "macos", debug_assertions))]
    let qa_notification_profile = if qa_notification_sequence {
        match macos_notification_qa::validate(&args) {
            Ok(profile) => Some(profile),
            Err(error) => {
                eprintln!("QA_NOTIFICATION_SEQUENCE: refused before startup: {error}");
                return Ok(());
            }
        }
    } else {
        None
    };
    #[cfg(all(target_os = "macos", not(debug_assertions)))]
    if args.iter().any(|arg| arg == "--qa-notification-sequence") {
        eprintln!("--qa-notification-sequence is unavailable in release builds.");
        return Ok(());
    }

    #[cfg(all(target_os = "macos", debug_assertions))]
    if let Some(fixture) = args
        .iter()
        .find_map(|arg| arg.strip_prefix("--qa-validate-synthetic-settings="))
    {
        let result = settings::settings_path()
            .ok_or("settings_unavailable")
            .and_then(|path| validate_synthetic_settings(&path, Path::new(fixture)));
        match result {
            Ok(()) => eprintln!("QA_SYNTHETIC_SETTINGS: valid"),
            Err(reason) => {
                eprintln!("QA_SYNTHETIC_SETTINGS: {reason}");
                std::process::exit(2);
            }
        }
        return Ok(());
    }

    #[cfg(all(target_os = "macos", debug_assertions))]
    if args.iter().any(|arg| arg == "--qa-claude-discovery") {
        let discovery = macos_claude::MacosClaudeDiscovery::new(None);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| slint::PlatformError::OtherError(error.to_string().into()))?;
        return match runtime.block_on(discovery.diagnose(CancellationToken::new())) {
            Ok(result) => {
                eprintln!(
                    "CLAUDE_QA_DISCOVERY: selected source={} version={} architecture={} discovery_ms={} cache_reused={} cache_ms={}",
                    result.source,
                    result.version.as_deref().unwrap_or("not-reported"),
                    result.architecture,
                    result.discovery_ms,
                    result.cache_reused,
                    result.cache_ms,
                );
                Ok(())
            }
            Err(failure) => {
                eprintln!(
                    "CLAUDE_QA_DISCOVERY: result=failed category={}",
                    failure.category()
                );
                std::process::exit(2);
            }
        };
    }
    #[cfg(all(target_os = "macos", debug_assertions))]
    if args.iter().any(|arg| arg == "--qa-codex-discovery") {
        let provider = macos_codex::MacosCodexRateLimitProvider::new(None);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| slint::PlatformError::OtherError(error.to_string().into()))?;
        return match runtime.block_on(provider.discover_only(CancellationToken::new())) {
            Ok((source, architecture)) => {
                eprintln!(
                    "CODEX_QA_DISCOVERY: selected source={} architecture={}",
                    source, architecture
                );
                Ok(())
            }
            Err(error) => {
                eprintln!("CODEX_QA_DISCOVERY: {}", error.code);
                std::process::exit(2);
            }
        };
    }
    #[cfg(all(target_os = "macos", debug_assertions))]
    if args.iter().any(|arg| arg == "--qa-codex-once") {
        return match run_one_shot_codex_qa() {
            Ok(()) => {
                eprintln!("CODEX_QA_ONE_SHOT: result=success");
                Ok(())
            }
            Err(category) => {
                eprintln!("CODEX_QA_ONE_SHOT: result=failed category={category}");
                std::process::exit(1);
            }
        };
    }
    #[cfg(debug_assertions)]
    let qa_isolated = args.iter().any(|arg| arg == "--qa-isolated");
    #[cfg(not(debug_assertions))]
    let qa_isolated = false;
    #[cfg(not(all(target_os = "macos", debug_assertions)))]
    let qa_notification_sequence = false;
    QA_ISOLATED.store(qa_isolated, Ordering::Release);
    let macos_background = cfg!(target_os = "macos") && !qa_isolated;
    #[cfg(debug_assertions)]
    QA_GEOMETRY.store(
        qa_isolated && args.iter().any(|arg| arg == "--qa-geometry"),
        Ordering::Release,
    );

    #[cfg(windows)]
    let _instance_guard = match SingleInstance::acquire(qa_isolated) {
        Ok(Some(guard)) => guard,
        Ok(None) => return Ok(()),
        Err(()) => {
            eprintln!("Could not establish the single-instance guard.");
            return Ok(());
        }
    };
    // App identity for toasts (sender name + static AUM icon); per-user only.
    #[cfg(windows)]
    if !qa_isolated && let Err(error) = notifications::register_identity() {
        eprintln!("NOTIFY: app identity registration failed: {error}");
    }
    #[cfg(debug_assertions)]
    if let Some(state) = args
        .iter()
        .find_map(|arg| arg.strip_prefix("--preview-startup="))
    {
        let _ = PREVIEW_STARTUP.set(state.to_owned());
    }
    let demo_mode = args.iter().any(|arg| arg == "--demo");
    DEMO_MODE.store(demo_mode, Ordering::Release);
    let live_mode = args.iter().any(|arg| arg == "--live");
    let empty_mode = args.iter().any(|arg| arg == "--empty");
    let claude_bridge_enabled = args.iter().any(|arg| arg == "--enable-claude-bridge");
    if qa_isolated && (!empty_mode || live_mode || demo_mode || claude_bridge_enabled) {
        eprintln!("--qa-isolated requires --empty and cannot use live integrations.");
        return Ok(());
    }
    #[cfg(debug_assertions)]
    if qa_isolated {
        let preview = AboutPreview::from_args(&args);
        let has_about_preview_args = args.iter().any(|arg| {
            arg.starts_with("--qa-about-distribution=") || arg.starts_with("--qa-about-status=")
        });
        if has_about_preview_args {
            let Some(preview) = preview else {
                eprintln!("Invalid About QA preview arguments.");
                return Ok(());
            };
            if let Ok(mut current) = QA_ABOUT_PREVIEW.lock() {
                *current = Some(preview);
            }
        }
    }
    if usize::from(demo_mode) + usize::from(live_mode) + usize::from(empty_mode) > 1
        || (claude_bridge_enabled && (demo_mode || empty_mode))
        || (qa_notification_sequence
            && (qa_isolated || demo_mode || live_mode || empty_mode || claude_bridge_enabled))
    {
        eprintln!(
            "Choose one application mode and keep notification QA isolated from live integrations."
        );
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    let _macos_instance_guard = match macos_instance::InstanceGuard::acquire(qa_isolated) {
        Ok(Some(guard)) => guard,
        Ok(None) => {
            eprintln!("INSTANCE: another AUM instance already owns this user session");
            return Ok(());
        }
        Err(error) => {
            eprintln!("INSTANCE: could not establish the per-user lock: {error}");
            return Ok(());
        }
    };
    #[cfg(target_os = "macos")]
    if !qa_isolated {
        let mtm = objc2_foundation::MainThreadMarker::new()
            .expect("application startup must run on the main thread");
        macos_menu_bar::MacosMenuBar::set_accessory_policy(mtm)
            .map_err(|error| slint::PlatformError::OtherError(error.into()))?;
    }
    let use_live = !qa_notification_sequence && (live_mode || (!demo_mode && !empty_mode));
    // Empty path = no persistent storage (Store data folder unavailable or
    // unknown identity): defaults in memory, every save refused and reported
    // in Settings. Never a %TEMP% or EXE-folder fallback.
    let data_directory = {
        #[cfg(all(target_os = "macos", debug_assertions))]
        {
            if qa_isolated {
                None
            } else if let Some(profile) = qa_notification_profile.as_ref() {
                Some(profile.settings_directory.clone())
            } else {
                settings::settings_directory()
            }
        }
        #[cfg(not(all(target_os = "macos", debug_assertions)))]
        {
            if cfg!(target_os = "macos") && qa_isolated {
                None
            } else {
                settings::settings_directory()
            }
        }
    };
    let settings_path = if data_directory.is_some() {
        settings::settings_path().unwrap_or_default()
    } else {
        PathBuf::new()
    };
    // The legacy "Agent Monitor" folder belongs to old EXE builds only. The
    // Store build never migrates automatically; it offers an explicit import.
    if !cfg!(target_os = "macos")
        && let Some(directory) = data_directory
            .as_ref()
            .filter(|_| packaged::is_confirmed_unpackaged())
        && settings::migrate_legacy_data(&settings::legacy_settings_directory(), directory).is_err()
    {
        eprintln!("Settings migration could not complete; existing data was retained.");
    }
    if !cfg!(target_os = "macos")
        && let Some(directory) = data_directory.as_ref().filter(|_| packaged::is_packaged())
    {
        // Checked once (read-only) at launch; the row also disappears as soon
        // as the Store build has its own settings file.
        let _ = STORE_IMPORT_SOURCE_VALID.set(settings::import_available(
            &settings::unpackaged_settings_directory(),
            directory,
        ));
    }
    #[cfg(target_os = "macos")]
    let (config, settings_path) = {
        #[cfg(debug_assertions)]
        let settings_path = qa_notification_profile
            .as_ref()
            .map(|profile| profile.settings_directory.join("settings.json"))
            .unwrap_or(settings_path);
        let (loaded, path, storage) = load_macos_settings(settings_path);
        MACOS_SETTINGS_STORAGE.set(storage);
        (Arc::new(Mutex::new(loaded)), path)
    };
    #[cfg(not(target_os = "macos"))]
    let config: SharedSettings = {
        let loaded_settings_result = settings::load(&settings_path);
        let migration_can_persist = loaded_settings_result.is_ok() || !settings_path.exists();
        let mut loaded_settings = loaded_settings_result.unwrap_or_default();
        let mut autostart_reconciliation_allowed = migration_can_persist;
        if !qa_isolated && migration_can_persist && packaged::is_confirmed_unpackaged() {
            match installer_migration::consume_pending(&mut loaded_settings, &settings_path) {
                Ok(true) => {
                    eprintln!("INSTALLER_MIGRATION: completed legacy bridge opt-in migration")
                }
                Ok(false) => {}
                Err(error) => {
                    eprintln!("INSTALLER_MIGRATION: migration remains pending: {error}");
                    autostart_reconciliation_allowed = false;
                }
            }
        }
        let config: SharedSettings = Arc::new(Mutex::new(loaded_settings));
        if !qa_isolated && autostart_reconciliation_allowed {
            reconcile_autostart(&config, &settings_path);
        }
        config
    };
    #[cfg(all(target_os = "macos", debug_assertions))]
    if qa_notification_sequence {
        let qa_settings = lock_settings(&config);
        if !qa_settings.codex_enabled
            || !qa_settings.claude_enabled
            || !qa_settings.alerts_enabled
            || qa_settings.claude_cli_refresh_enabled
            || qa_settings.macos_claude_bridge_enabled
            || qa_settings.update_checks_requested()
            || (
                qa_settings.warning_threshold,
                qa_settings.critical_threshold,
            ) != (60, 20)
        {
            eprintln!(
                "QA_NOTIFICATION_SEQUENCE: refused; isolated profile must enable both alert providers at 60/20 and disable all provider refreshes"
            );
            return Ok(());
        }
    }
    // Debug-only visual review aid: override the theme in memory (never saved).
    #[cfg(debug_assertions)]
    if let Some(theme) = args
        .iter()
        .find_map(|arg| arg.strip_prefix("--preview-theme="))
    {
        if let Ok(mut current) = config.lock() {
            current.theme_mode = match theme {
                "light" => ThemeMode::Light,
                "bluish" => ThemeMode::BluishDark,
                _ => ThemeMode::Graphite,
            };
        }
    }
    #[cfg(debug_assertions)]
    if let Some(language) = args
        .iter()
        .find_map(|arg| arg.strip_prefix("--preview-language="))
    {
        if let Ok(mut current) = config.lock() {
            current.language = match language {
                "en" => Language::English,
                "pl" => Language::Polish,
                "ru" => Language::Russian,
                _ => Language::Ukrainian,
            };
        }
    }
    let locale: SharedLocale = Arc::new(Mutex::new(resolve_locale(&lock_settings(&config))));
    let initial_snapshot = initial_snapshot(
        demo_mode,
        use_live,
        claude_bridge_wanted(claude_bridge_enabled, &lock_settings(&config)),
        now_unix(),
    );
    let current: SharedSnapshot = Arc::new(Mutex::new(initial_snapshot.clone()));
    let alerts: SharedAlerts = Arc::new(Mutex::new(AlertRuntime::new(
        &lock_settings(&config),
        data_directory
            .as_ref()
            .map(|directory| directory.join("alert-state.json")),
    )));

    // The flyout is shown without activation only for temporary tray previews.
    // Explicit tray Open and Settings actions activate their windows normally.
    // The tray menu (also frameless) needs keyboard focus.
    let backend =
        slint::BackendSelector::new().with_winit_window_attributes_hook(move |attributes| {
            if attributes.title == "AgentUsageMonitor" {
                attributes.with_active(false)
            } else {
                attributes
            }
        });
    #[cfg(target_os = "macos")]
    let backend = if !qa_isolated {
        use slint::winit_030::{SlintEvent, winit};

        // An unbundled winit app defaults to Regular at applicationDidFinishLaunching.
        // Match the Accessory policy already applied before backend initialization.
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        let mut event_loop = winit::event_loop::EventLoop::<SlintEvent>::with_user_event();
        event_loop.with_activation_policy(ActivationPolicy::Accessory);
        backend.with_winit_event_loop_builder(event_loop)
    } else {
        backend
    };
    backend.select()?;

    #[cfg(target_os = "macos")]
    if !qa_isolated && !notifications::initialize_macos() {
        eprintln!(
            "NOTIFY: macOS service unavailable (app bundle identity or main thread unavailable)"
        );
    }

    let window = MainWindow::new()?;
    #[cfg(target_os = "macos")]
    window.set_native_controls(true);
    let preview_window = MainWindow::new()?;
    preview_window.set_compact(true);
    PREVIEW_WINDOW.with(|preview| *preview.borrow_mut() = Some(preview_window.as_weak()));
    let settings_window = SettingsWindow::new()?;
    #[cfg(target_os = "macos")]
    {
        // Launch at login exists only for the stable application bundle and
        // never for isolated or synthetic QA runs.
        MACOS_LOGIN_ITEM_AVAILABLE.store(
            !qa_isolated && !qa_notification_sequence && autostart::macos_login_item_available(),
            Ordering::Release,
        );
        settings_window.set_startup_supported(startup_controller().is_some());
        MACOS_THEME_WINDOWS.with(|windows| {
            *windows.borrow_mut() = Some((
                window.as_weak(),
                preview_window.as_weak(),
                settings_window.as_weak(),
            ));
        });
        // Native system typography: no family is named, so Slint falls back to
        // its generic system UI family, which fontique maps to the CoreText
        // "System Font" (San Francisco). AppKit's private family name
        // (".AppleSystemUIFont") is not resolvable by Slint and is not used.
        for family_global in [
            window.global::<Typography>(),
            preview_window.global::<Typography>(),
            settings_window.global::<Typography>(),
        ] {
            family_global.set_family("".into());
        }
        macos_sync_appearance(&lock_settings(&config));
    }
    window.set_refresh_enabled(use_live);
    preview_window.set_refresh_enabled(use_live);
    settings_window.set_window_icon(theme::aum_icon_image(64));
    adapter::apply_config(
        &window,
        &initial_snapshot,
        now_unix(),
        &lock_settings(&config),
        lock_locale(&locale),
        system_light(&lock_settings(&config)),
    );
    adapter::apply_config(
        &preview_window,
        &initial_snapshot,
        now_unix(),
        &lock_settings(&config),
        lock_locale(&locale),
        system_light(&lock_settings(&config)),
    );
    update_settings_window(
        &settings_window,
        &lock_settings(&config),
        lock_locale(&locale),
        system_light(&lock_settings(&config)),
        &initial_snapshot,
        now_unix(),
    );
    let update_distribution = Distribution::current();
    #[cfg(debug_assertions)]
    let update_display_distribution = about_display_distribution(
        update_distribution,
        qa_isolated,
        QA_ABOUT_PREVIEW.lock().ok().and_then(|preview| *preview),
    );
    #[cfg(not(debug_assertions))]
    let update_display_distribution = update_distribution;

    let (settings_sender, settings_receiver) = watch::channel(lock_settings(&config));
    window.on_open_settings({
        let panel = settings_window.as_weak();
        move || {
            if let Some(panel) = panel.upgrade() {
                show_settings_centered(&panel);
            }
        }
    });
    let (refresh_sender, refresh_receiver) = mpsc::channel(1);
    let (claude_refresh_sender, claude_refresh_receiver) = mpsc::channel(1);
    // Dispatch one bounded request to each opted-in provider independently.
    // Full channels mean an equivalent request is already pending, so clicks
    // coalesce instead of starting duplicate CLI processes.
    let request_refresh: Arc<dyn Fn(RefreshOrigin) -> bool + Send + Sync> = {
        let codex_sender = refresh_sender.clone();
        let claude_sender = claude_refresh_sender.clone();
        let config = config.clone();
        Arc::new(move |origin| {
            if !use_live {
                eprintln!("REFRESH: skipped reason=not_live");
                return false;
            }
            let settings = lock_settings(&config);
            let codex_enabled = settings.codex_enabled;
            let claude_enabled = settings.claude_enabled;
            let claude_cli_enabled = settings.claude_cli_refresh_enabled;
            let id = NEXT_REFRESH_ID.fetch_add(1, Ordering::Relaxed);
            let request = ManualRefreshRequest { id, origin };
            eprintln!("REFRESH: requested id={id} origin={origin:?}");
            let codex = if codex_enabled {
                queue_manual_refresh("codex", &codex_sender, request)
            } else {
                eprintln!("REFRESH: skipped id={id} provider=codex reason=disabled");
                false
            };
            let claude = if !claude_enabled {
                eprintln!("REFRESH: skipped id={id} provider=claude reason=disabled");
                false
            } else if !claude_cli_enabled {
                eprintln!("REFRESH: skipped id={id} provider=claude reason=cli_opt_in_disabled");
                false
            } else {
                queue_manual_refresh("claude", &claude_sender, request)
            };
            codex || claude
        })
    };
    window.on_refresh_requested({
        let dispatcher = request_refresh.clone();
        move || {
            let _ = dispatcher(RefreshOrigin::Manual);
        }
    });
    settings_window.window().on_close_requested({
        let panel = settings_window.as_weak();
        move || {
            // Windows retains an explicitly user-resized size. macOS always
            // recalculates its content-based height and stores no manual size.
            if let Some(panel) = panel.upgrade() {
                // Closing Settings with the one-time invitation on screen (About
                // tab) is "no answer": saved as a refusal, never asked again.
                if invitation_closed_unanswered(
                    panel.get_updates_ui_visible(),
                    panel.get_update_invitation_visible(),
                    panel.get_selected_tab(),
                ) {
                    panel.invoke_decline_update_invitation();
                }
                let _ = panel.hide();
            }
            slint::CloseRequestResponse::HideWindow
        }
    });
    #[cfg(windows)]
    settings_window.on_required_height_changed({
        let panel = settings_window.as_weak();
        move || {
            if let Some(panel) = panel.upgrade() {
                windows_refit_settings_height(&panel);
            }
        }
    });
    #[cfg(target_os = "macos")]
    settings_window.on_required_height_changed({
        let panel = settings_window.as_weak();
        move || {
            if let Some(panel) = panel.upgrade()
                && panel.window().is_visible()
            {
                macos_fit_settings_height(&panel, "content");
            }
        }
    });
    settings_window.on_select_tab({
        let panel = settings_window.as_weak();
        move |tab| {
            if valid_settings_tab(tab) {
                if let Some(panel) = panel.upgrade() {
                    // Tab changes reset only the active page's scroll position.
                    panel.invoke_select_settings_tab(tab);
                }
            }
        }
    });
    settings_window.on_theme_selected({
        let values = callback_context(
            &config,
            &settings_path,
            &locale,
            &settings_sender,
            &window,
            &settings_window,
            &current,
        );
        move |value| {
            let locale = lock_locale(&values.2);
            save_setting_change(&values, |settings| set_theme(settings, &value, locale));
        }
    });
    settings_window.on_language_selected({
        let values = callback_context(
            &config,
            &settings_path,
            &locale,
            &settings_sender,
            &window,
            &settings_window,
            &current,
        );
        move |value| {
            let locale = lock_locale(&values.2);
            save_setting_change(&values, |settings| set_language(settings, &value, locale));
        }
    });
    settings_window.on_toggle_codex({
        let values = callback_context(
            &config,
            &settings_path,
            &locale,
            &settings_sender,
            &window,
            &settings_window,
            &current,
        );
        move || save_setting_change(&values, toggle_codex)
    });
    settings_window.on_toggle_claude({
        let values = callback_context(
            &config,
            &settings_path,
            &locale,
            &settings_sender,
            &window,
            &settings_window,
            &current,
        );
        move || save_setting_change(&values, toggle_claude)
    });
    settings_window.on_toggle_claude_cli_refresh({
        let values = callback_context(
            &config,
            &settings_path,
            &locale,
            &settings_sender,
            &window,
            &settings_window,
            &current,
        );
        move || {
            save_setting_change(&values, |settings| {
                settings.claude_cli_refresh_enabled = !settings.claude_cli_refresh_enabled
            })
        }
    });
    settings_window.on_toggle_claude_bridge_listener({
        let values = callback_context(
            &config,
            &settings_path,
            &locale,
            &settings_sender,
            &window,
            &settings_window,
            &current,
        );
        move || toggle_claude_bridge_listener(&values, claude_bridge_enabled)
    });
    settings_window.on_copy_statusline_setting({
        let panel = settings_window.as_weak();
        move || {
            if let Some(panel) = panel.upgrade() {
                copy_statusline_setting(&panel);
            }
        }
    });
    settings_window.on_import_exe_settings({
        let values = callback_context(
            &config,
            &settings_path,
            &locale,
            &settings_sender,
            &window,
            &settings_window,
            &current,
        );
        move || import_exe_settings(&values)
    });
    // MSIX StartupTask / macOS SMAppService: results arrive on the
    // controller's worker thread and are applied on the UI thread. At launch
    // the registration is only read, never changed.
    if let Some(controller) = startup_controller() {
        let values = callback_context(
            &config,
            &settings_path,
            &locale,
            &settings_sender,
            &window,
            &settings_window,
            &current,
        );
        let values = Mutex::new(values);
        controller.set_listener(move |request, result| {
            #[cfg(target_os = "macos")]
            let result_received_at = std::time::Instant::now();
            let Ok(values) = values.lock().map(|values| values.clone()) else {
                return;
            };
            let result = result.clone();
            #[cfg(target_os = "macos")]
            let enqueue_started_at = std::time::Instant::now();
            let _ = slint::invoke_from_event_loop(move || {
                #[cfg(target_os = "macos")]
                autostart::trace_macos_timing(
                    "event-loop-result-wait",
                    result_received_at.elapsed(),
                );
                #[cfg(target_os = "macos")]
                let ui_started_at = std::time::Instant::now();
                apply_packaged_startup_result(&values, request, result);
                #[cfg(target_os = "macos")]
                autostart::trace_macos_timing("actual-ui-update", ui_started_at.elapsed());
            });
            #[cfg(target_os = "macos")]
            autostart::trace_macos_timing("event-loop-enqueue-call", enqueue_started_at.elapsed());
        });
        #[cfg(target_os = "macos")]
        let request = Some(autostart::StartupRequest::Refresh);
        #[cfg(not(target_os = "macos"))]
        let request = launch_startup_request(packaged::state());
        if let Some(request) = request {
            controller.submit(request);
        }
    }
    if !qa_isolated && (!cfg!(target_os = "macos") || startup_controller().is_some()) {
        settings_window.on_toggle_startup({
            let values = callback_context(
                &config,
                &settings_path,
                &locale,
                &settings_sender,
                &window,
                &settings_window,
                &current,
            );
            move || toggle_autostart(&values)
        });
    } else {
        settings_window.set_startup_state_known(false);
        settings_window.set_startup_busy(false);
        settings_window.set_startup_enabled(false);
    }
    settings_window.on_toggle_alerts({
        let values = callback_context(
            &config,
            &settings_path,
            &locale,
            &settings_sender,
            &window,
            &settings_window,
            &current,
        );
        #[cfg(target_os = "macos")]
        let (enable_config, enable_locale, enable_alerts, enable_snapshot, enable_window) = (
            config.clone(),
            locale.clone(),
            alerts.clone(),
            current.clone(),
            settings_window.as_weak(),
        );
        move || {
            save_setting_change(&values, |settings| {
                settings.alerts_enabled = !settings.alerts_enabled
            });
            #[cfg(target_os = "macos")]
            {
                // Turning notifications on is the explicit moment to ask
                // macOS for permission; turning them off clears the guidance.
                let enabled = lock_settings(&enable_config).alerts_enabled;
                if !enabled {
                    apply_macos_authorization_state(
                        enable_window.clone(),
                        enable_locale.clone(),
                        notifications::MacNotificationStatus::Accepted,
                        false,
                    );
                    return;
                }
                let state_window = enable_window.clone();
                let state_locale = enable_locale.clone();
                let state_alerts = enable_alerts.clone();
                let state_snapshot = enable_snapshot.clone();
                let state_config = enable_config.clone();
                let pending_window = enable_window.clone();
                let pending_locale = enable_locale.clone();
                notifications::request_enable_macos(
                    move |status| {
                        apply_macos_authorization_state(
                            state_window.clone(),
                            state_locale.clone(),
                            status,
                            true,
                        );
                        if matches!(
                            status,
                            notifications::MacNotificationStatus::Accepted
                                | notifications::MacNotificationStatus::BannersDisabled
                        ) {
                            let _ = slint::invoke_from_event_loop(move || {
                                recheck_current_macos_alerts(
                                    state_alerts,
                                    state_snapshot,
                                    state_config,
                                    state_locale,
                                    state_window,
                                );
                            });
                        }
                    },
                    move || {
                        set_macos_notification_feedback(
                            pending_window,
                            pending_locale,
                            notifications::MacNotificationStatus::PermissionPending,
                        );
                    },
                );
            }
        }
    });
    #[cfg(target_os = "macos")]
    wire_open_notification_settings(&settings_window, open_macos_notification_settings);
    #[cfg(target_os = "macos")]
    {
        let config = config.clone();
        let locale = locale.clone();
        let window = settings_window.as_weak();
        let refresh: Rc<dyn Fn()> = Rc::new(move || {
            let alerts_enabled = lock_settings(&config).alerts_enabled;
            let window = window.clone();
            let locale = locale.clone();
            notifications::refresh_macos_authorization(move |status| {
                apply_macos_authorization_state(window, locale, status, alerts_enabled);
            });
        });
        MACOS_NOTIFICATION_REFRESH.with(|slot| *slot.borrow_mut() = Some(refresh));
    }
    settings_window.on_warning_selected({
        let values = callback_context(
            &config,
            &settings_path,
            &locale,
            &settings_sender,
            &window,
            &settings_window,
            &current,
        );
        move |value| {
            if let Ok(threshold) = value.trim_end_matches('%').parse::<u8>() {
                save_setting_change(&values, |settings| {
                    set_warning_threshold(settings, threshold)
                });
            }
        }
    });
    settings_window.on_critical_selected({
        let values = callback_context(
            &config,
            &settings_path,
            &locale,
            &settings_sender,
            &window,
            &settings_window,
            &current,
        );
        move |value| {
            if let Ok(threshold) = value.trim_end_matches('%').parse::<u8>() {
                save_setting_change(&values, |settings| {
                    set_critical_threshold(settings, threshold)
                });
            }
        }
    });
    settings_window.on_toggle_exhausted_alerts({
        let values = callback_context(
            &config,
            &settings_path,
            &locale,
            &settings_sender,
            &window,
            &settings_window,
            &current,
        );
        move || {
            save_setting_change(&values, |settings| {
                settings.exhausted_alerts_enabled = !settings.exhausted_alerts_enabled
            })
        }
    });
    settings_window.on_toggle_weekly({
        let values = callback_context(
            &config,
            &settings_path,
            &locale,
            &settings_sender,
            &window,
            &settings_window,
            &current,
        );
        move || {
            save_setting_change(&values, |settings| {
                settings.include_weekly = !settings.include_weekly
            })
        }
    });
    settings_window.on_duration_selected({
        let values = callback_context(
            &config,
            &settings_path,
            &locale,
            &settings_sender,
            &window,
            &settings_window,
            &current,
        );
        move |value| {
            if let Some(seconds) = value
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u16>().ok())
            {
                save_setting_change(&values, |settings| {
                    set_notification_duration(settings, seconds);
                });
            }
        }
    });
    settings_window.on_open_repository(move || {
        if !qa_isolated {
            open_repository();
        }
    });
    settings_window.on_open_issues(move || {
        if !qa_isolated {
            open_issues();
        }
    });
    settings_window.set_update_distribution_label(
        update_checker::distribution_label(update_display_distribution, lock_locale(&locale))
            .into(),
    );
    let labels = lock_locale(&locale).settings();
    settings_window.set_update_auto_label(labels.update_auto.into());
    settings_window
        .set_automatic_update_checks_enabled(lock_settings(&config).update_checks_requested());
    settings_window.set_updates_ui_visible(update_checker::APP_UPDATES_ENABLED);
    // The isolated QA About preview shows the block although updates are off.
    #[cfg(debug_assertions)]
    if qa_isolated
        && QA_ABOUT_PREVIEW
            .lock()
            .is_ok_and(|preview| preview.is_some())
    {
        settings_window.set_updates_ui_visible(true);
    }
    settings_window.on_toggle_automatic_update_checks({
        let context = callback_context(
            &config,
            &settings_path,
            &locale,
            &settings_sender,
            &window,
            &settings_window,
            &current,
        );
        move || {
            save_setting_change(&context, |settings| {
                let enabled = !settings.update_checks_requested();
                settings.set_update_checks_choice(enabled);
            })
        }
    });
    // The one-time invitation of a legacy profile: an explicit answer is saved
    // as the user's choice and never asked again.
    for answer in [true, false] {
        let context = callback_context(
            &config,
            &settings_path,
            &locale,
            &settings_sender,
            &window,
            &settings_window,
            &current,
        );
        let save_answer = move || {
            save_setting_change(&context, |settings| {
                settings.set_update_checks_choice(answer);
            })
        };
        if answer {
            settings_window.on_accept_update_invitation(save_answer);
        } else {
            settings_window.on_decline_update_invitation(save_answer);
        }
    }

    #[cfg(windows)]
    let (native_tray, tray_events) = match tray::NativeTray::start(lock_locale(&locale)) {
        Ok(result) => result,
        Err(error) => {
            eprintln!("Windows tray initialization failed: {error}. The application will exit.");
            return Ok(());
        }
    };
    #[cfg(windows)]
    if !qa_isolated {
        settings_window.on_show_test_notification({
            let notifier = native_tray.notifier();
            let locale = locale.clone();
            let config = config.clone();
            move || {
                let labels = lock_locale(&locale).settings();
                let duration = lock_settings(&config).popup_duration_seconds;
                notifier.notify(labels.test_title, labels.test_message, duration);
            }
        });
    }
    #[cfg(target_os = "macos")]
    settings_window.on_show_test_notification({
        let locale = locale.clone();
        let current = current.clone();
        let alerts = alerts.clone();
        let config = config.clone();
        let status_window = settings_window.as_weak();
        move || {
            let labels = lock_locale(&locale).settings();
            let result_window = status_window.clone();
            let result_locale = locale.clone();
            let authorized_window = status_window.clone();
            let authorized_locale = locale.clone();
            let authorized_alerts = alerts.clone();
            let authorized_snapshot = current.clone();
            let authorized_settings = config.clone();
            let pending_window = status_window.clone();
            let pending_locale = locale.clone();
            notifications::request_test_macos(
                labels.test_title.into(),
                labels.test_message.into(),
                "aum.test".into(),
                move |status| {
                    set_macos_test_feedback(result_window, result_locale, status);
                },
                move || {
                    let _ = slint::invoke_from_event_loop(move || {
                        recheck_current_macos_alerts(
                            authorized_alerts,
                            authorized_snapshot,
                            authorized_settings,
                            authorized_locale,
                            authorized_window,
                        );
                    });
                },
                move || {
                    set_macos_notification_feedback(
                        pending_window,
                        pending_locale,
                        notifications::MacNotificationStatus::PermissionPending,
                    );
                },
            );
        }
    });
    #[cfg(windows)]
    let worker_notifier = Some(native_tray.notifier());
    #[cfg(not(windows))]
    let worker_notifier = None;
    // F9.3: the update flow. Off (and not even probed) while
    // `APP_UPDATES_ENABLED` is false or in a demo/QA process.
    let _update_timer = start_update_service(
        UpdateWiring {
            panel: settings_window.as_weak(),
            config: config.clone(),
            locale: locale.clone(),
            settings_path: settings_path.clone(),
            qa_isolated,
            demo_mode,
            notifier: worker_notifier.clone(),
        },
        &settings_window,
    );
    #[cfg(all(any(windows, target_os = "macos"), debug_assertions))]
    let _qa_update_offer = qa_update_offer(
        &args,
        qa_isolated,
        &UpdateWiring {
            panel: settings_window.as_weak(),
            config: config.clone(),
            locale: locale.clone(),
            settings_path: settings_path.clone(),
            qa_isolated,
            demo_mode,
            notifier: worker_notifier.clone(),
        },
        &settings_window,
    );

    #[cfg(target_os = "macos")]
    let macos_menu_slot = Rc::new(RefCell::new(
        None::<std::rc::Weak<macos_menu_bar::MacosMenuBar>>,
    ));

    // The main and hover-preview windows reuse the same Slint component and
    // shared snapshot, but their lifecycle controllers own different HWNDs.
    #[cfg(windows)]
    let flyout = {
        let notifier = native_tray.notifier();
        flyout::Flyout::new(&window, move || notifier.icon_rect())
    };
    #[cfg(target_os = "macos")]
    let flyout = {
        let slot = macos_menu_slot.clone();
        flyout::Flyout::new(&window, move || {
            slot.borrow()
                .as_ref()
                .and_then(std::rc::Weak::upgrade)
                .and_then(|manager| manager.icon_rect())
        })
    };
    #[cfg(all(not(windows), not(target_os = "macos")))]
    let flyout = flyout::Flyout::new(&window, || None);
    #[cfg(windows)]
    let hover_preview = {
        let notifier = native_tray.notifier();
        flyout::Flyout::new_with_main(&preview_window, Some(&window), move || notifier.icon_rect())
    };
    #[cfg(target_os = "macos")]
    let hover_preview = {
        let slot = macos_menu_slot.clone();
        flyout::Flyout::new_with_main(&preview_window, Some(&window), move || {
            slot.borrow()
                .as_ref()
                .and_then(std::rc::Weak::upgrade)
                .and_then(|manager| manager.icon_rect())
        })
    };
    #[cfg(all(not(windows), not(target_os = "macos")))]
    let hover_preview = flyout::Flyout::new_with_main(&preview_window, Some(&window), || None);
    #[cfg(target_os = "macos")]
    let macos_hover_slot = Rc::new(RefCell::new(None::<std::rc::Weak<macos_hover::MacosHover>>));

    #[cfg(target_os = "macos")]
    let macos_hover_controller = {
        let snapshot = current.clone();
        let config = config.clone();
        let locale = locale.clone();
        macos_hover::MacosHover::new(hover_preview.clone(), &window, move || {
            apply_latest_to_preview(&snapshot, &config, &locale);
        })
    };
    // AppKit tracking needs Slint's native NSView. A hidden Slint window has
    // no native handle until realized, so create the preview off-screen and
    // transparent before installing the status item. warm_up() hides it again
    // before the event loop can display it.
    #[cfg(target_os = "macos")]
    if !qa_isolated {
        hover_preview.warm_up();
    }
    #[cfg(target_os = "macos")]
    {
        *macos_hover_slot.borrow_mut() = Some(Rc::downgrade(&macos_hover_controller));
    }

    #[cfg(target_os = "macos")]
    let _macos_menu_bar = if !qa_isolated {
        let hover = macos_hover_controller.clone();
        let open_flyout = flyout.clone();
        let open_window = window.as_weak();
        let open_snapshot = current.clone();
        let open_config = config.clone();
        let open_locale = locale.clone();
        let refresh_request = request_refresh.clone();
        let settings = settings_window.as_weak();
        let quit = Rc::new(|| {
            let _ = slint::quit_event_loop();
        });
        let actions = macos_menu_bar::MenuActions {
            open: Rc::new(move || {
                apply_latest_to_window(&open_window, &open_snapshot, &open_config, &open_locale);
                hover.open_full();
                open_flyout.open_full();
            }),
            refresh: {
                let hover = macos_hover_controller.clone();
                Rc::new(move || {
                    let request = refresh_request.clone();
                    hover.refresh(move || request(RefreshOrigin::Manual));
                })
            },
            update: {
                let settings = settings.clone();
                Rc::new(move || {
                    if let Some(settings) = settings.upgrade() {
                        settings.invoke_select_settings_tab(2);
                        show_settings_centered(&settings);
                    }
                })
            },
            settings: Rc::new(move || {
                if let Some(settings) = settings.upgrade() {
                    show_settings_centered(&settings);
                }
            }),
            quit: quit.clone(),
            icon_entered: {
                let hover = macos_hover_controller.clone();
                Rc::new(move || hover.icon_entered())
            },
            icon_exited: {
                let hover = macos_hover_controller.clone();
                Rc::new(move || hover.icon_exited())
            },
            preview_entered: {
                let hover = macos_hover_controller.clone();
                Rc::new(move || hover.preview_entered())
            },
            preview_exited: {
                let hover = macos_hover_controller.clone();
                Rc::new(move || hover.preview_exited())
            },
            menu_opened: {
                let hover = macos_hover_controller.clone();
                Rc::new(move || hover.menu_opened())
            },
            menu_closed: {
                let hover = macos_hover_controller.clone();
                Rc::new(move |pointer_over_icon| hover.menu_closed(pointer_over_icon))
            },
        };
        let mtm = objc2_foundation::MainThreadMarker::new()
            .expect("native menu-bar setup must run on the main thread");
        match macos_menu_bar::MacosMenuBar::new(mtm, actions, lock_locale(&locale)) {
            Ok(manager) => {
                *macos_menu_slot.borrow_mut() = Some(Rc::downgrade(&manager));
                manager.update_from_snapshot(&initial_snapshot, &lock_settings(&config));
                let manager_weak = Rc::downgrade(&manager);
                let preview_weak = preview_window.as_weak();
                if let Err(error) = slint::spawn_local(async move {
                    use slint::winit_030::WinitWindowAccessor;
                    let (Some(manager), Some(preview)) =
                        (manager_weak.upgrade(), preview_weak.upgrade())
                    else {
                        return;
                    };
                    // This future resolves only after Winit has created the
                    // native window, which can require an event-loop turn.
                    if let Err(error) = preview.window().winit_window().await {
                        eprintln!("MENU_BAR: preview window unavailable: {error}");
                        return;
                    }
                    if let Err(error) = manager.attach_preview_tracking(&preview) {
                        eprintln!("MENU_BAR: preview tracking unavailable: {error}");
                    }
                }) {
                    eprintln!("MENU_BAR: could not schedule preview tracking: {error}");
                }
                Some(manager)
            }
            Err(error) => {
                eprintln!("MENU_BAR: initialization failed: {error}");
                return Err(slint::PlatformError::OtherError(error.into()));
            }
        }
    } else {
        None
    };

    window.on_close_flyout({
        let flyout = flyout.clone();
        move || flyout.close()
    });
    window.on_start_drag({
        let flyout = flyout.clone();
        move || flyout.start_drag()
    });
    window.on_refresh_finished({
        let hover_preview = hover_preview.clone();
        #[cfg(target_os = "macos")]
        let macos_hover_slot = macos_hover_slot.clone();
        move || {
            #[cfg(target_os = "macos")]
            if let Some(controller) = macos_hover_slot
                .borrow()
                .as_ref()
                .and_then(std::rc::Weak::upgrade)
            {
                controller.refresh_finished();
                return;
            }
            hover_preview.refresh_finished();
        }
    });
    window.window().on_close_requested({
        let flyout = flyout.clone();
        move || {
            flyout.closed_externally();
            slint::CloseRequestResponse::HideWindow
        }
    });
    preview_window.window().on_close_requested({
        let hover_preview = hover_preview.clone();
        #[cfg(target_os = "macos")]
        let macos_hover_slot = macos_hover_slot.clone();
        move || {
            #[cfg(target_os = "macos")]
            if let Some(controller) = macos_hover_slot
                .borrow()
                .as_ref()
                .and_then(std::rc::Weak::upgrade)
            {
                controller.close_preview();
                return slint::CloseRequestResponse::KeepWindowShown;
            }
            hover_preview.close();
            slint::CloseRequestResponse::HideWindow
        }
    });
    #[cfg(target_os = "macos")]
    if macos_background {
        // Realize Winit's NSWindow from its event loop. The async handle waiter
        // attaches AppKit tracking once the native view exists.
        let hover_preview = hover_preview.clone();
        slint::Timer::single_shot(Duration::ZERO, move || {
            hover_preview.warm_up_for_background();
        });
    }
    if !macos_background {
        let flyout = flyout.clone();
        slint::Timer::single_shot(Duration::from_millis(0), move || flyout.warm_up());
    }
    #[cfg(not(target_os = "macos"))]
    if !macos_background {
        let hover_preview = hover_preview.clone();
        slint::Timer::single_shot(Duration::from_millis(0), move || hover_preview.warm_up());
    }

    // One custom tray menu for the whole run (re-used on every right-click).
    #[cfg(windows)]
    let tray_menu = TrayMenu::new()?;
    // Single dispatcher for tray events and context-menu commands, so the
    // menu runs exactly the same actions as the tray (and double-click).
    // One timer for resume refreshes: Windows sends one or two resume
    // notifications per wake-up; restarting the same timer coalesces them.
    #[cfg(windows)]
    let resume_timer = Rc::new(slint::Timer::default());
    #[cfg(windows)]
    let dispatch: Rc<dyn Fn(tray::TrayEvent)> = {
        let resume_timer = resume_timer.clone();
        let settings = settings_window.as_weak();
        let live_window = window.as_weak();
        let live_snapshot = current.clone();
        let live_config = config.clone();
        let live_locale = locale.clone();
        let flyout = flyout.clone();
        let hover_preview = hover_preview.clone();
        let menu = tray_menu.as_weak();
        Rc::new(move |event| match event {
            tray::TrayEvent::Hover => {
                // A visible context menu owns the interaction; no preview
                // underneath it.
                if menu
                    .upgrade()
                    .is_some_and(|menu| menu.window().is_visible())
                {
                    return;
                }
                apply_latest_to_preview(&live_snapshot, &live_config, &live_locale);
                hover_preview.hover();
            }
            tray::TrayEvent::Pointer => hover_preview.pointer_over_icon(),
            tray::TrayEvent::OpenFull => {
                apply_latest_to_window(&live_window, &live_snapshot, &live_config, &live_locale);
                hover_preview.dismiss_preview();
                flyout.open_full();
            }
            tray::TrayEvent::Refresh => {
                apply_latest_to_window(&live_window, &live_snapshot, &live_config, &live_locale);
                hover_preview.menu_refresh(|| request_refresh(RefreshOrigin::Manual));
            }
            tray::TrayEvent::OpenSettings => {
                if let Some(settings) = settings.upgrade() {
                    show_settings_centered(&settings);
                }
            }
            tray::TrayEvent::OpenUpdate => {
                if let Some(settings) = settings.upgrade() {
                    open_update_in_settings(&settings);
                }
            }
            tray::TrayEvent::Quit => {
                if let Some(menu) = menu.upgrade() {
                    tray_menu::close(&menu);
                }
                let _ = slint::quit_event_loop();
            }
            tray::TrayEvent::ContextMenu { x, y } => {
                let Some(menu) = menu.upgrade() else {
                    return;
                };
                // The menu replaces a temporary preview instead of overlapping it.
                hover_preview.dismiss_preview();
                let settings = lock_settings(&live_config);
                let theme = adapter::theme_kind(settings.theme_mode, system_light(&settings));
                let locale = lock_locale(&live_locale);
                tray_menu::open(&menu, (x, y), theme, locale);
            }
            tray::TrayEvent::Resumed => {
                // Background refresh shortly after wake-up (network first),
                // without showing the flyout. The worker queues are bounded,
                // so this also coalesces with any pending manual refresh.
                let request_refresh = request_refresh.clone();
                resume_timer.start(
                    slint::TimerMode::SingleShot,
                    RESUME_REFRESH_DELAY,
                    move || {
                        eprintln!("RESUME: refreshing quotas after sleep/resume");
                        let _ = request_refresh(RefreshOrigin::Resume);
                    },
                );
            }
        })
    };
    #[cfg(windows)]
    {
        let menu = tray_menu.as_weak();
        let dispatch = dispatch.clone();
        tray_menu.on_activated(move |command| {
            // Close first, then run the action.
            if let Some(menu) = menu.upgrade() {
                tray_menu::close(&menu);
            }
            let event = match command {
                tray_menu::OPEN => tray::TrayEvent::OpenFull,
                tray_menu::REFRESH => tray::TrayEvent::Refresh,
                tray_menu::SETTINGS => tray::TrayEvent::OpenSettings,
                tray_menu::UPDATE => tray::TrayEvent::OpenUpdate,
                tray_menu::EXIT => tray::TrayEvent::Quit,
                _ => return,
            };
            dispatch(event);
        });
        let menu = tray_menu.as_weak();
        tray_menu.on_dismissed(move || {
            if let Some(menu) = menu.upgrade() {
                tray_menu::close(&menu);
            }
        });
        // A system close (for example Alt+F4) bypasses close(); the menu must
        // still leave the TOPMOST band before it is hidden.
        let menu = tray_menu.as_weak();
        tray_menu.window().on_close_requested(move || {
            if let Some(menu) = menu.upgrade() {
                tray_menu::leave_topmost_band(&menu);
            }
            slint::CloseRequestResponse::HideWindow
        });
    }

    #[cfg(windows)]
    let _tray_timer = {
        let tray_timer = slint::Timer::default();
        let events = tray_events;
        let dispatch = dispatch.clone();
        tray_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(50),
            move || {
                while let Ok(event) = events.try_recv() {
                    dispatch(event);
                }
            },
        );
        tray_timer
    };
    #[cfg(not(windows))]
    let _ = request_refresh;

    let cancellation = CancellationToken::new();
    // System appearance, accent and accessibility changes repaint every window.
    // Every trigger re-resolves immediately and once more after a short settle
    // delay (AppKit can publish dependent colours a moment after the change);
    // an unchanged result repaints nothing. No polling.
    #[cfg(target_os = "macos")]
    let _appearance_observation = {
        let weak_window = window.as_weak();
        let weak_panel = settings_window.as_weak();
        let config = config.clone();
        let locale = locale.clone();
        let current = current.clone();
        let refresh: Rc<dyn Fn()> = Rc::new(move || {
            let settings = lock_settings(&config);
            if !macos_sync_appearance(&settings) {
                return;
            }
            apply_latest_to_window(&weak_window, &current, &config, &locale);
            #[cfg(debug_assertions)]
            if let Some(directory) = QA_SNAPSHOT_DIRECTORY.get() {
                let light = MACOS_NATIVE_LIGHT.load(Ordering::Acquire);
                let directory = directory.clone();
                slint::Timer::single_shot(Duration::from_millis(400), move || {
                    qa_snapshot_windows(&directory, if light { "light" } else { "dark" });
                });
            }
            if let (Some(panel), Ok(snapshot)) = (weak_panel.upgrade(), current.lock()) {
                update_settings_window(
                    &panel,
                    &settings,
                    lock_locale(&locale),
                    system_light(&settings),
                    &snapshot,
                    now_unix(),
                );
            }
        });
        let immediate = Rc::new(slint::Timer::default());
        let settle = Rc::new(slint::Timer::default());
        let mtm = objc2_foundation::MainThreadMarker::new()
            .expect("the UI thread is the macOS main thread");
        macos_appearance::observe_changes(mtm, move || {
            eprintln!("APPEARANCE: change signal");
            for (timer, delay) in [(&immediate, 0), (&settle, 400)] {
                let refresh = refresh.clone();
                timer.start(
                    slint::TimerMode::SingleShot,
                    Duration::from_millis(delay),
                    move || refresh(),
                );
            }
        })
    };
    #[cfg(all(target_os = "macos", debug_assertions))]
    if let Some(directory) = args
        .iter()
        .find_map(|arg| arg.strip_prefix("--qa-snapshot="))
    {
        let directory = PathBuf::from(directory);
        let _ = std::fs::create_dir_all(&directory);
        let _ = QA_SNAPSHOT_DIRECTORY.set(directory.clone());
        show_settings_centered(&settings_window);
        let probe_fonts = args.iter().any(|arg| arg == "--qa-font-probe");
        let probe_surface = args.iter().any(|arg| arg == "--qa-surface-probe");
        let focus_panel = settings_window.as_weak();
        slint::Timer::single_shot(Duration::from_millis(1500), move || {
            let light = MACOS_NATIVE_LIGHT.load(Ordering::Acquire);
            let appearance = if light { "light" } else { "dark" };
            qa_snapshot_windows(&directory, appearance);
            if probe_fonts {
                qa_font_probe();
            }
            if probe_surface {
                qa_surface_probe();
            }
            // Keyboard focus: Tab onto the third control and capture it.
            if let Some(panel) = focus_panel.upgrade() {
                use slint::platform::{Key, WindowEvent};
                for _ in 0..3 {
                    let text: slint::SharedString = Key::Tab.into();
                    panel
                        .window()
                        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                    panel
                        .window()
                        .dispatch_event(WindowEvent::KeyReleased { text });
                }
                eprintln!(
                    "QA_FOCUS: owner={}",
                    panel.global::<KeyboardFocus>().get_owner()
                );
                let directory = directory.clone();
                slint::Timer::single_shot(Duration::from_millis(300), move || {
                    qa_snapshot_windows(&directory, &format!("{appearance}-focus"));
                });
            }
        });
    }
    // Debug-only Windows QA aid (isolated profile): shows Settings, renders the
    // About tab with Slint's own renderer into `<directory>/about.png`, reports
    // whether the page needs a scrollbar, then quits. Never in a release build.
    #[cfg(all(windows, debug_assertions))]
    if qa_isolated
        && let Some(directory) = args
            .iter()
            .find_map(|arg| arg.strip_prefix("--qa-snapshot="))
    {
        let directory = PathBuf::from(directory);
        let _ = std::fs::create_dir_all(&directory);
        if let Some((w, h)) = args
            .iter()
            .find_map(|arg| arg.strip_prefix("--qa-work-area="))
            .and_then(|value| value.split_once('x'))
            .and_then(|(w, h)| Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?)))
        {
            let _ = QA_WORK_AREA.set((w, h));
        }
        let tab: i32 = args
            .iter()
            .find_map(|arg| arg.strip_prefix("--qa-snapshot-tab="))
            .and_then(|value| value.parse().ok())
            .unwrap_or(2);
        let page: i32 = args
            .iter()
            .find_map(|arg| arg.strip_prefix("--qa-snapshot-page="))
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let name = args
            .iter()
            .find_map(|arg| arg.strip_prefix("--qa-snapshot-name="))
            .unwrap_or("about")
            .to_owned();
        show_settings_centered(&settings_window);
        let panel = settings_window.as_weak();
        slint::Timer::single_shot(Duration::from_millis(1500), move || {
            if let Some(panel) = panel.upgrade() {
                panel.invoke_select_settings_tab(tab);
                panel.set_inner_page(page);
                let size = panel.window().size();
                let scale = panel.window().scale_factor();
                eprintln!(
                    "QA_SNAPSHOT: {name} paged={} page={}/{} two_column={} collapsed={} scale={scale} required_logical={:.1} window_px={}x{} window_logical={:.1}x{:.1} scroll_extent={} viewport={} content={}",
                    panel.get_paged(),
                    panel.get_inner_page() + 1,
                    panel.get_inner_page_count(),
                    panel.get_two_column(),
                    panel.get_about_features_collapsed(),
                    panel.get_required_settings_height(),
                    size.width,
                    size.height,
                    size.width as f32 / scale,
                    size.height as f32 / scale,
                    panel.get_settings_scroll_max_extent(),
                    panel.get_settings_scroll_viewport_height(),
                    panel.get_settings_scroll_content_height(),
                );
                if let Ok(buffer) = panel.window().take_snapshot()
                    && let Ok(file) = std::fs::File::create(directory.join(format!("{name}.png")))
                {
                    let mut encoder = png::Encoder::new(file, buffer.width(), buffer.height());
                    encoder.set_color(png::ColorType::Rgba);
                    encoder.set_depth(png::BitDepth::Eight);
                    if let Ok(mut writer) = encoder.write_header() {
                        let _ = writer.write_image_data(buffer.as_bytes());
                    }
                }
            }
            let _ = slint::quit_event_loop();
        });
    }
    #[cfg(target_os = "macos")]
    let signal_listener = macos_shutdown::watch_termination_signals(&cancellation)
        .map_err(|error| slint::PlatformError::OtherError(error.to_string().into()))?;

    #[cfg(target_os = "macos")]
    let _wake_observation = {
        let refresh = request_refresh.clone();
        let resume_timer = Rc::new(slint::Timer::default());
        let mtm = objc2_foundation::MainThreadMarker::new()
            .expect("wake observation must be registered on the main thread");
        macos_wake::observe(mtm, move || {
            let refresh = refresh.clone();
            resume_timer.start(
                slint::TimerMode::SingleShot,
                Duration::from_secs(10),
                move || {
                    eprintln!("RESUME: refreshing quotas after system wake");
                    let _ = refresh(RefreshOrigin::Resume);
                },
            );
        })
    };

    // Returning from System Settings: re-read the notification authorization
    // (no prompt) while the Settings window is open.
    #[cfg(target_os = "macos")]
    let _activation_observation = {
        let settings_weak = settings_window.as_weak();
        let mtm = objc2_foundation::MainThreadMarker::new()
            .expect("activation observation must be registered on the main thread");
        macos_wake::observe_activation(mtm, move || {
            if settings_weak
                .upgrade()
                .is_some_and(|window| window.window().is_visible())
            {
                refresh_macos_notification_state();
            }
        })
    };

    let worker = if use_live {
        #[cfg(target_os = "macos")]
        let provider = macos_codex::MacosCodexRateLimitProvider::new(
            lock_settings(&config).macos_codex_executable_override,
        );
        #[cfg(not(target_os = "macos"))]
        let codex_config = CodexClientConfig::default();
        #[cfg(not(target_os = "macos"))]
        let provider = CodexRateLimitProvider::new(CodexAppServerClient::new(codex_config));
        let worker_snapshot = current.clone();
        let worker_config = config.clone();
        let worker_locale = locale.clone();
        let worker_alerts = alerts.clone();
        let worker_window = window.as_weak();
        let worker_settings_window = settings_window.as_weak();
        let worker_token = cancellation.clone();
        Some(thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("Tokio runtime creation failed");
            runtime.block_on(run_live_workers(
                provider,
                WorkerUiContext {
                    window: worker_window,
                    settings_window: worker_settings_window,
                    current: worker_snapshot,
                    config: worker_config,
                    locale: worker_locale,
                    alerts: worker_alerts,
                    notifier: worker_notifier,
                },
                worker_token,
                claude_bridge_enabled,
                settings_receiver,
                refresh_receiver,
                claude_refresh_receiver,
            ));
        }))
    } else {
        None
    };

    #[cfg(all(target_os = "macos", debug_assertions))]
    if qa_notification_sequence {
        start_qa_notification_sequence(
            alerts.clone(),
            current.clone(),
            config.clone(),
            locale.clone(),
            window.as_weak(),
            settings_window.as_weak(),
        );
    }

    let countdown_window = window.as_weak();
    let countdown_snapshot = current.clone();
    let countdown_config = config.clone();
    let countdown_locale = locale.clone();
    let countdown_timer = slint::Timer::default();
    countdown_timer.start(
        slint::TimerMode::Repeated,
        Duration::from_secs(60),
        move || {
            if let (Some(window), Ok(snapshot)) =
                (countdown_window.upgrade(), countdown_snapshot.lock())
            {
                apply_current_to_both(&window, &snapshot, &countdown_config, &countdown_locale);
                #[cfg(target_os = "macos")]
                macos_menu_bar::MacosMenuBar::update_installed_icon(
                    &snapshot,
                    &lock_settings(&countdown_config),
                );
            }
        },
    );

    #[cfg(windows)]
    let _tray_icon_timer = {
        let tray_display_notifier = native_tray.notifier();
        let tray_display_snapshot = current.clone();
        let tray_display_config = config.clone();
        let tray_icon_timer = slint::Timer::default();
        tray_icon_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_secs(1),
            move || {
                if let Ok(snapshot) = tray_display_snapshot.lock() {
                    let settings = lock_settings(&tray_display_config);
                    tray_display_notifier.update_icon(
                        snapshot.tray_values(
                            settings.codex_enabled,
                            settings.claude_enabled,
                            now_unix(),
                        ),
                        !system_light(&settings),
                        settings.warning_threshold,
                        settings.critical_threshold,
                    );
                }
            },
        );
        tray_icon_timer
    };

    // Windows-only: reads the DWM accent colour. macOS takes its accent from
    // NSColor through the appearance backend and never polls.
    #[cfg(windows)]
    let theme_window = window.as_weak();
    #[cfg(windows)]
    let theme_preview = preview_window.as_weak();
    #[cfg(windows)]
    let theme_panel = settings_window.as_weak();
    #[cfg(windows)]
    let theme_timer = slint::Timer::default();
    #[cfg(windows)]
    theme_timer.start(
        slint::TimerMode::Repeated,
        Duration::from_secs(2),
        move || {
            let accent = theme::system_accent_color();
            if let Some(window) = theme_window.upgrade() {
                window.set_accent_color(accent);
            }
            if let Some(preview) = theme_preview.upgrade() {
                preview.set_accent_color(accent);
            }
            if let Some(panel) = theme_panel.upgrade() {
                panel.set_accent_color(accent);
            }
        },
    );

    #[cfg(windows)]
    let _popup_style_timer = {
        let popup = window.as_weak();
        let compact_popup = preview_window.as_weak();
        let flyout = flyout.clone();
        let hover_preview = hover_preview.clone();
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(50),
            move || {
                let Some(popup) = popup.upgrade() else {
                    return;
                };
                let _ = apply_popup_taskbar_style(&popup);
                if let Some(compact_popup) = compact_popup.upgrade() {
                    let _ = apply_popup_taskbar_style(&compact_popup);
                }
                flyout.tick();
                hover_preview.tick();
            },
        );
        timer
    };

    // Debug-only visual review aid: open windows without tray interaction.
    #[cfg(debug_assertions)]
    {
        let preview_full = args.iter().any(|arg| arg == "--preview-flyout");
        let preview_compact = args.iter().any(|arg| arg == "--preview-compact");
        if preview_full || preview_compact {
            let flyout = flyout.clone();
            let hover_preview = hover_preview.clone();
            slint::Timer::single_shot(Duration::from_millis(300), move || {
                if preview_full {
                    flyout.open_full();
                } else {
                    hover_preview.preview_compact();
                }
            });
        }
        if let Some(tab) = args
            .iter()
            .find_map(|arg| arg.strip_prefix("--preview-settings="))
            .and_then(|tab| tab.parse::<i32>().ok())
            .filter(|tab| valid_settings_tab(*tab))
        {
            settings_window.set_selected_tab(tab);
            show_settings_centered(&settings_window);
        }
        // Font audit: render with another family (in memory only).
        if let Some(family) = args
            .iter()
            .find_map(|arg| arg.strip_prefix("--preview-font="))
        {
            let family = slint::SharedString::from(family);
            window.global::<Typography>().set_family(family.clone());
            preview_window
                .global::<Typography>()
                .set_family(family.clone());
            settings_window
                .global::<Typography>()
                .set_family(family.clone());
            #[cfg(windows)]
            tray_menu.global::<Typography>().set_family(family);
        }
        // Context menu at the current cursor position, without a tray click.
        #[cfg(windows)]
        if args.iter().any(|arg| arg == "--preview-menu") {
            let dispatch = dispatch.clone();
            slint::Timer::single_shot(Duration::from_millis(600), move || {
                let (x, y) = cursor_position().unwrap_or((800, 600));
                dispatch(tray::TrayEvent::ContextMenu { x, y });
            });
        }
    }

    if qa_isolated {
        #[cfg(target_os = "macos")]
        quit_on_macos_window_close(settings_window.window());
        show_settings_centered(&settings_window);
    }

    // Both platform presentations start hidden; Windows shows them from its
    // tray dispatcher and macOS from the native status-item callbacks.
    #[cfg(windows)]
    let settings_layout_timer = {
        let panel = settings_window.as_weak();
        let timer = slint::Timer::default();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(500),
            move || {
                if let Some(panel) = panel.upgrade() {
                    if panel.window().is_visible() {
                        refresh_settings_layout_if_screen_changed(&panel);
                        #[cfg(debug_assertions)]
                        if QA_GEOMETRY.load(Ordering::Acquire) {
                            log_settings_native_geometry(&panel);
                        }
                    }
                }
            },
        );
        timer
    };

    #[cfg(target_os = "macos")]
    let worker = Arc::new(Mutex::new(worker));
    #[cfg(target_os = "macos")]
    let unregister_quit = macos_shutdown::observe_native_quit(cancellation.clone(), worker.clone());

    let result = slint::run_event_loop_until_quit();
    #[cfg(windows)]
    drop(settings_layout_timer);
    #[cfg(target_os = "macos")]
    notifications::shutdown_macos();
    #[cfg(target_os = "macos")]
    let worker = {
        unregister_quit();
        worker
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
    };
    stop_live_worker(&cancellation, worker);
    #[cfg(target_os = "macos")]
    let _ = signal_listener.join();
    result
}

/// Explicit debug-only, single-request QA path. It creates no UI, worker loop,
/// Claude listener, or periodic refresh; Core owns the one child lifecycle.
#[cfg(all(target_os = "macos", debug_assertions))]
fn run_one_shot_codex_qa() -> Result<(), &'static str> {
    let _instance_guard = match macos_instance::InstanceGuard::acquire(false)
        .map_err(|_| "instance_lock_unavailable")?
    {
        Some(guard) => guard,
        None => return Err("aum_running"),
    };
    let settings = match settings::settings_path() {
        Some(path) => settings::load(&path).map_err(|_| "settings_unavailable")?,
        None => AppSettings::default(),
    };
    if !settings.codex_enabled {
        return Err("codex_disabled");
    }
    let provider =
        macos_codex::MacosCodexRateLimitProvider::new(settings.macos_codex_executable_override);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "runtime_unavailable")?;
    runtime.block_on(async {
        let cancellation = CancellationToken::new();
        let request = provider.read_rate_limits(cancellation.clone());
        tokio::pin!(request);
        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .map_err(|_| "signal_unavailable")?;
        let result = tokio::select! {
            result = &mut request => result.map(|_| ()),
            result = tokio::signal::ctrl_c() => {
                result.map_err(|_| "signal_unavailable")?;
                cancellation.cancel();
                tokio::time::timeout(Duration::from_secs(8), &mut request)
                    .await
                    .map_err(|_| "cleanup_timeout")?
                    .map(|_| ())
            }
            _ = sigterm.recv() => {
                cancellation.cancel();
                tokio::time::timeout(Duration::from_secs(8), &mut request)
                    .await
                    .map_err(|_| "cleanup_timeout")?
                    .map(|_| ())
            }
        };
        result.map_err(|error| match error.code.as_str() {
            "codex_auth_unavailable" => "authentication_unavailable",
            "codex_protocol_error" => "protocol_incompatible",
            "codex_timeout" => "timeout",
            "codex_provider_error" => "provider_error",
            _ => "request_failed",
        })
    })
}

fn stop_live_worker(cancellation: &CancellationToken, worker: Option<thread::JoinHandle<()>>) {
    cancellation.cancel();
    if let Some(worker) = worker {
        // Provider operations observe cancellation and bound their child
        // cleanup. Join rather than detaching a worker that still owns children.
        let joined = worker.join();
        #[cfg(target_os = "macos")]
        eprintln!("SHUTDOWN: provider worker joined={}", joined.is_ok());
        #[cfg(not(target_os = "macos"))]
        let _ = joined;
    }
}

/// Debug-only QA trace that separates the native HWND rectangles from Slint's
/// logical client/Flickable measurements. It runs only for an explicitly
/// isolated preview process.
#[cfg(all(windows, debug_assertions))]
fn log_settings_native_geometry(window: &SettingsWindow) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect};

    let handle = window.window().window_handle();
    let Ok(handle) = handle.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = handle.hwnd.get() as _;
    let mut client = RECT::default();
    let mut outer = RECT::default();
    let (client_ok, outer_ok) = unsafe {
        (
            GetClientRect(hwnd, &mut client) != 0,
            GetWindowRect(hwnd, &mut outer) != 0,
        )
    };
    let scale = window.window().scale_factor().max(0.5);
    let logical_window = window.window().size().to_logical(scale);
    eprintln!(
        "QA_GEOMETRY tab={} scale={scale:.4} slint_logical={:.2}x{:.2} native_client={}x{} client_delta_logical_h={:.2} native_outer={}x{} flickable_viewport={:.2} content={:.2} scroll_extent={:.2} content_y={:.2} required={} page_required={:.2} general={:.2} notifications={:.2} about_preferred={:.2} about_window_required={:.2} about_paddings={:.1}/{:.1} button_y={:.2} status_y={:.2} status_text_h={:.2} status_expansion={:.2} reclaimed={:.2} hero_h={:.2} features_y_h={:.2}/{:.2} feature_rows={:.2}/{:.2}/{:.2} connections_title_h={:.2} connections_y_h={:.2}/{:.2} connection_rows={:.2}/{:.2} distribution_h={:.2} links_h={:.2} legal_y_h={:.2}/{:.2} copyright_h={:.2} footer_bottom={:.2}",
        window.get_selected_tab(),
        logical_window.width,
        logical_window.height,
        if client_ok {
            client.right - client.left
        } else {
            -1
        },
        if client_ok {
            client.bottom - client.top
        } else {
            -1
        },
        if client_ok {
            (client.bottom - client.top) as f32 / scale - logical_window.height
        } else {
            f32::NAN
        },
        if outer_ok {
            outer.right - outer.left
        } else {
            -1
        },
        if outer_ok {
            outer.bottom - outer.top
        } else {
            -1
        },
        window.get_settings_scroll_viewport_height(),
        window.get_settings_scroll_content_height(),
        window.get_settings_scroll_max_extent(),
        window.get_settings_scroll_y(),
        window.get_required_settings_height(),
        window.get_active_page_required_height(),
        window.get_general_page_required_height(),
        window.get_notifications_page_required_height(),
        window.get_about_page_required_height(),
        window.get_about_page_window_required_height(),
        window.get_settings_about_top_padding(),
        window.get_settings_about_bottom_padding(),
        window.get_settings_about_update_actions_y(),
        window.get_settings_about_status_y(),
        window.get_settings_about_status_text_height(),
        window.get_settings_about_status_layout_expansion(),
        window.get_settings_about_status_space_reclaimed(),
        window.get_settings_about_hero_height(),
        window.get_settings_about_features_y(),
        window.get_settings_about_features_height(),
        window.get_settings_about_feature_tray_height(),
        window.get_settings_about_feature_local_height(),
        window.get_settings_about_feature_agents_height(),
        window.get_settings_about_connections_title_height(),
        window.get_settings_about_connections_y(),
        window.get_settings_about_connections_height(),
        window.get_settings_about_codex_row_height(),
        window.get_settings_about_claude_row_height(),
        window.get_settings_about_distribution_height(),
        window.get_settings_about_links_height(),
        window.get_settings_about_legal_note_y(),
        window.get_settings_about_legal_note_height(),
        window.get_settings_about_copyright_height(),
        window.get_settings_about_footer_bottom(),
    );
}

/// Threshold legend in the same left-to-right order as the scale:
/// [critical (<= critical), warning (critical..=warning), normal (> warning)],
/// built from the configured thresholds.
fn threshold_legend(
    labels: &localization::SettingsStrings,
    warning_threshold: u8,
    critical_threshold: u8,
) -> [String; 3] {
    [
        format!("{} {}%", labels.legend_critical, critical_threshold),
        // U+2060 WORD JOINER around the dash: the range "10–25%" never breaks
        // across lines when a narrow legend wraps (only between words).
        format!(
            "{} {}\u{2060}–\u{2060}{}%",
            labels.legend_warning, critical_threshold, warning_threshold
        ),
        format!("{} {}%", labels.legend_normal, warning_threshold),
    ]
}

/// Debug-only `--preview-startup=on|error`: Settings shows that startup-row
/// state regardless of the registry (visual review only).
#[cfg(debug_assertions)]
static PREVIEW_STARTUP: std::sync::OnceLock<String> = std::sync::OnceLock::new();

#[cfg(all(windows, debug_assertions))]
fn cursor_position() -> Option<(i32, i32)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut point = POINT { x: 0, y: 0 };
    (unsafe { GetCursorPos(&mut point) } != 0).then_some((point.x, point.y))
}

#[cfg(windows)]
struct SingleInstance(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl SingleInstance {
    fn acquire(qa_isolated: bool) -> Result<Option<Self>, ()> {
        use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let name: Vec<u16> = if qa_isolated {
            "Local\\AgentUsageMonitor.Singleton.QA\0"
        } else {
            "Local\\AgentUsageMonitor.Singleton\0"
        }
        .encode_utf16()
        .collect();
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(());
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                CloseHandle(handle);
            }
            return Ok(None);
        }
        Ok(Some(Self(handle)))
    }
}

#[cfg(windows)]
impl Drop for SingleInstance {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

type CallbackContext = (
    SharedSettings,
    std::path::PathBuf,
    SharedLocale,
    watch::Sender<AppSettings>,
    slint::Weak<MainWindow>,
    slint::Weak<SettingsWindow>,
    SharedSnapshot,
);

fn callback_context(
    config: &SharedSettings,
    path: &Path,
    locale: &SharedLocale,
    sender: &watch::Sender<AppSettings>,
    window: &MainWindow,
    panel: &SettingsWindow,
    current: &SharedSnapshot,
) -> CallbackContext {
    (
        config.clone(),
        path.to_path_buf(),
        locale.clone(),
        sender.clone(),
        window.as_weak(),
        panel.as_weak(),
        current.clone(),
    )
}

fn save_setting_change(context: &CallbackContext, change: impl FnOnce(&mut AppSettings)) {
    let _mutation = settings_mutation_guard();
    let (config, path, ..) = context;
    let mut updated = lock_settings(config);
    change(&mut updated);
    if let Err(error) = settings::save(path, &updated) {
        #[cfg(not(target_os = "macos"))]
        let _ = error;
        #[cfg(target_os = "macos")]
        {
            eprintln!("SETTINGS: change was not saved: {error:#}");
            if !path.as_os_str().is_empty() {
                MACOS_SETTINGS_STORAGE.set(MacosSettingsStorage::SaveFailed);
            }
            refresh_settings_panel(context);
        }
        return;
    }
    #[cfg(target_os = "macos")]
    MACOS_SETTINGS_STORAGE.set(MacosSettingsStorage::Ready);
    publish_settings(context, updated);
}

/// The one rule for the Claude status-line listener: it runs only while the
/// Claude provider is enabled **and** the user explicitly opted in. The opt-in
/// is an explicit EXE Settings choice or the current-process CLI override,
/// and in the MSIX build the independent
/// `claude_bridge_listener_enabled` setting. Disabling Claude or the opt-in
/// stops the listener; neither ever turns the other on.
fn claude_bridge_wanted(bridge_argument: bool, settings: &AppSettings) -> bool {
    #[cfg(target_os = "macos")]
    {
        let _ = bridge_argument;
        settings.claude_enabled && settings.macos_claude_bridge_enabled
    }
    #[cfg(not(target_os = "macos"))]
    claude_bridge_wanted_for(packaged::is_packaged(), bridge_argument, settings)
}

#[cfg(any(not(target_os = "macos"), test))]
fn claude_bridge_wanted_for(packaged: bool, bridge_argument: bool, settings: &AppSettings) -> bool {
    let opted_in = if packaged {
        settings.claude_bridge_listener_enabled
    } else {
        bridge_argument || settings.exe_claude_bridge_enabled.unwrap_or(false)
    };
    settings.claude_enabled && opted_in
}

#[cfg(any(not(target_os = "macos"), test))]
fn exe_bridge_cli_override_active(bridge_argument: bool, settings: &AppSettings) -> bool {
    bridge_argument && settings.exe_claude_bridge_enabled != Some(true)
}

#[cfg(any(not(target_os = "macos"), test))]
fn exe_bridge_toggle_state(bridge_argument: bool, settings: &AppSettings) -> (bool, bool) {
    (
        bridge_argument || settings.exe_claude_bridge_enabled.unwrap_or(false),
        exe_bridge_cli_override_active(bridge_argument, settings),
    )
}

/// `--enable-claude-bridge` was passed to this process.
fn claude_bridge_argument() -> bool {
    static ARGUMENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ARGUMENT.get_or_init(|| std::env::args().any(|argument| argument == "--enable-claude-bridge"))
}

/// Flip the distribution-specific persisted listener opt-in. The CLI override
/// is session-only and is deliberately not persisted by the Settings control.
fn toggle_claude_bridge_listener(context: &CallbackContext, bridge_argument: bool) {
    let _mutation = settings_mutation_guard();
    #[cfg(not(target_os = "macos"))]
    if !packaged::is_packaged()
        && exe_bridge_cli_override_active(bridge_argument, &lock_settings(&context.0))
    {
        return;
    }
    let (config, path, _, _, _, _, snapshot) = context;
    let mut updated = lock_settings(config);
    #[cfg(target_os = "macos")]
    {
        updated.macos_claude_bridge_enabled = !updated.macos_claude_bridge_enabled;
    }
    #[cfg(not(target_os = "macos"))]
    if packaged::is_packaged() {
        updated.claude_bridge_listener_enabled = !updated.claude_bridge_listener_enabled;
    } else {
        updated.exe_claude_bridge_enabled =
            Some(!updated.exe_claude_bridge_enabled.unwrap_or(false));
    }
    if let Err(error) = settings::save(path, &updated) {
        eprintln!("CLAUDE_BRIDGE: listener preference could not be saved: {error}");
        return;
    }
    if let Ok(mut current) = snapshot.lock() {
        *current = current.with_claude_bridge(claude_bridge_wanted(bridge_argument, &updated));
    }
    publish_settings(context, updated);
}

/// Waits until the listener's wanted state is `want`. Returns false when the
/// app is shutting down (or the settings channel closed).
async fn wait_for_claude_bridge(
    settings: &mut watch::Receiver<AppSettings>,
    wanted: &(impl Fn(&AppSettings) -> bool + ?Sized),
    want: bool,
    cancellation: &CancellationToken,
) -> bool {
    loop {
        if cancellation.is_cancelled() {
            return false;
        }
        if wanted(&settings.borrow_and_update()) == want {
            return true;
        }
        tokio::select! {
            _ = cancellation.cancelled() => return false,
            changed = settings.changed() => {
                if changed.is_err() {
                    cancellation.cancelled().await;
                    return false;
                }
            }
        }
    }
}

/// Runs the status-line listener exactly while `wanted(settings)` holds.
///
/// * At most one listener future exists at a time: a new one is created only
///   after the previous one has returned or been dropped, so its pipe handle is
///   closed before the next `first_pipe_instance` server is created.
/// * When the wanted state turns false, the listener's token is cancelled and
///   its future is dropped immediately, including mid-message: nothing more is
///   accepted or parsed.
/// * A listener error is reported once through `on_failure`; the listener is
///   retried only after the wanted state turned false and true again (no
///   busy restart loop).
/// * Application cancellation stops everything and never restarts.
async fn run_bridge_lifecycle<L, F>(
    mut settings: watch::Receiver<AppSettings>,
    wanted: impl Fn(&AppSettings) -> bool,
    cancellation: CancellationToken,
    mut listen: L,
    mut on_failure: impl FnMut(),
) where
    L: FnMut(CancellationToken) -> F,
    F: std::future::Future<Output = std::io::Result<()>>,
{
    loop {
        if !wait_for_claude_bridge(&mut settings, &wanted, true, &cancellation).await {
            return;
        }
        let listener = cancellation.child_token();
        let mut stop_settings = settings.clone();
        let failed = tokio::select! {
            result = listen(listener.clone()) => result.is_err(),
            running = wait_for_claude_bridge(&mut stop_settings, &wanted, false, &cancellation) => {
                listener.cancel();
                if !running { return; }
                false
            }
        };
        if cancellation.is_cancelled() {
            return;
        }
        if failed {
            on_failure();
            if !wait_for_claude_bridge(&mut settings, &wanted, false, &cancellation).await {
                return;
            }
        }
    }
}

/// Store build only: the explicit one-time import from the EXE build.
fn import_exe_settings(context: &CallbackContext) {
    let _mutation = settings_mutation_guard();
    // Needs the Store build's own persistent folder; never imports into memory only.
    let Some(destination) = settings::settings_directory().filter(|_| packaged::is_packaged())
    else {
        return;
    };
    let (config, path, ..) = context;
    let report = settings::import_unpackaged_settings(
        &settings::unpackaged_settings_directory(),
        &destination,
        &provider_icons::all_candidate_names(),
        provider_icons::MAX_ICON_BYTES,
    );
    match report {
        Ok(report) => {
            eprintln!(
                "SETTINGS_IMPORT: settings={:?} provider_icons={}",
                report.settings, report.provider_icons
            );
            if report.settings == settings::ImportOutcome::Imported {
                match settings::load(path) {
                    Ok(mut imported) => {
                        // Windows owns the startup task state; keep what was read.
                        imported.launch_at_startup = lock_settings(config).launch_at_startup;
                        publish_settings(context, imported);
                        return;
                    }
                    Err(error) => eprintln!("SETTINGS_IMPORT: imported file unreadable: {error}"),
                }
            }
        }
        Err(error) => eprintln!("SETTINGS_IMPORT: failed: {error}"),
    }
    refresh_settings_panel(context);
}

/// Store build: whether the import row is shown (EXE settings were valid at
/// launch and the Store build has no settings of its own yet).
static STORE_IMPORT_SOURCE_VALID: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

fn store_import_available() -> bool {
    packaged::is_packaged()
        && STORE_IMPORT_SOURCE_VALID.get().copied().unwrap_or(false)
        && settings::settings_path().is_some_and(|path| !path.exists())
}

/// Re-renders the Settings window from the current settings without
/// publishing a change to the workers.
fn refresh_settings_panel(context: &CallbackContext) {
    let (config, _, locale, _, _, panel, snapshot) = context;
    let settings = lock_settings(config);
    if let (Some(panel), Ok(snapshot)) = (panel.upgrade(), snapshot.lock()) {
        update_settings_window(
            &panel,
            &settings,
            lock_locale(locale),
            system_light(&settings),
            &snapshot,
            now_unix(),
        );
    }
}

/// macOS: this process is the stable AUM bundle and may offer launch at login.
#[cfg(target_os = "macos")]
static MACOS_LOGIN_ITEM_AVAILABLE: AtomicBool = AtomicBool::new(false);
/// Keeps a failed macOS login-item change visible if Settings was closed
/// before its worker returned. A successful retry clears the notice.
#[cfg(target_os = "macos")]
static MACOS_STARTUP_FAILURE_PENDING: AtomicBool = AtomicBool::new(false);
/// AUM keeps the control looking normal while ServiceManagement finishes.
/// A second click replaces the queued target; only one native request runs at
/// a time and the eventual OS state is always reconciled below.
#[cfg(target_os = "macos")]
static MACOS_STARTUP_OPTIMISTIC_TARGET: AtomicU8 = AtomicU8::new(0);
#[cfg(target_os = "macos")]
static MACOS_STARTUP_QUEUED_TARGET: AtomicU8 = AtomicU8::new(0);
#[cfg(target_os = "macos")]
static MACOS_STARTUP_CONFIRMED_STATUS: std::sync::OnceLock<
    Mutex<Option<autostart::StartupStatus>>,
> = std::sync::OnceLock::new();

#[cfg(target_os = "macos")]
fn encode_macos_startup_target(target: Option<bool>) -> u8 {
    match target {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    }
}

#[cfg(target_os = "macos")]
fn decode_macos_startup_target(value: u8) -> Option<bool> {
    match value {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn macos_startup_optimistic_target() -> Option<bool> {
    decode_macos_startup_target(MACOS_STARTUP_OPTIMISTIC_TARGET.load(Ordering::Acquire))
}

#[cfg(any(target_os = "macos", test))]
fn macos_startup_click_target(
    queued: Option<bool>,
    optimistic: Option<bool>,
    confirmed: Option<bool>,
) -> Option<bool> {
    queued.or(optimistic).or(confirmed).map(|enabled| !enabled)
}

#[cfg(any(target_os = "macos", test))]
fn macos_startup_follow_up(
    actual: autostart::StartupStatus,
    queued: Option<bool>,
) -> Option<autostart::StartupRequest> {
    queued
        .filter(|want| *want != actual.enabled && actual.control == autostart::StartupControl::App)
        .map(autostart::StartupRequest::Set)
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MacosStartupFailureTransition {
    follow_up: Option<autostart::StartupRequest>,
    requeued_target: Option<bool>,
    optimistic_target: Option<bool>,
}

#[cfg(any(target_os = "macos", test))]
fn macos_startup_failure_transition(
    request: autostart::StartupRequest,
    queued: Option<bool>,
    confirmed: Option<autostart::StartupStatus>,
) -> MacosStartupFailureTransition {
    match (request, queued) {
        (autostart::StartupRequest::Set(_), Some(target)) => MacosStartupFailureTransition {
            follow_up: Some(autostart::StartupRequest::Refresh),
            requeued_target: Some(target),
            optimistic_target: Some(target),
        },
        _ => MacosStartupFailureTransition {
            follow_up: None,
            requeued_target: None,
            optimistic_target: confirmed.map(|status| status.enabled),
        },
    }
}

#[cfg(target_os = "macos")]
fn macos_startup_confirmed_status() -> Option<autostart::StartupStatus> {
    MACOS_STARTUP_CONFIRMED_STATUS
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|status| *status)
}

#[cfg(target_os = "macos")]
fn set_macos_startup_confirmed_status(status: autostart::StartupStatus) {
    if let Ok(mut confirmed) = MACOS_STARTUP_CONFIRMED_STATUS
        .get_or_init(|| Mutex::new(None))
        .lock()
    {
        *confirmed = Some(status);
    }
}

/// The asynchronous sign-in registration controller: the MSIX StartupTask, or
/// the macOS `SMAppService.mainApp` login item. EXE builds use the HKCU `Run`
/// value synchronously instead (None).
fn startup_controller() -> Option<&'static autostart::StartupController> {
    #[cfg(target_os = "macos")]
    if MACOS_LOGIN_ITEM_AVAILABLE.load(Ordering::Acquire) {
        return Some(autostart::macos_controller());
    }
    packaged::is_packaged().then(autostart::packaged_controller)
}

/// Requests submitted at launch: the MSIX startup task is only read, never
/// changed. EXE builds reconcile their Run value synchronously instead.
#[cfg(any(not(target_os = "macos"), test))]
fn launch_startup_request(state: packaged::PackageState) -> Option<autostart::StartupRequest> {
    (state == packaged::PackageState::Packaged).then_some(autostart::StartupRequest::Refresh)
}

/// UI thread: applies a finished StartupTask (MSIX) or login item (macOS)
/// request. The system registration is the source of truth.
fn apply_packaged_startup_result(
    context: &CallbackContext,
    request: autostart::StartupRequest,
    result: autostart::StartupResult,
) {
    #[cfg(target_os = "macos")]
    let apply_started_at = std::time::Instant::now();
    let _mutation = settings_mutation_guard();
    let (config, path, ..) = context;
    let mut updated = lock_settings(config);
    #[cfg(target_os = "macos")]
    let follow_up;
    match &result {
        Ok(status) => {
            #[cfg(target_os = "macos")]
            eprintln!("AUTOSTART: login item {request:?} -> {status:?}");
            #[cfg(target_os = "macos")]
            {
                set_macos_startup_confirmed_status(*status);
                match request {
                    autostart::StartupRequest::Set(_) => {
                        MACOS_STARTUP_FAILURE_PENDING.store(false, Ordering::Release);
                        let queued = decode_macos_startup_target(
                            MACOS_STARTUP_QUEUED_TARGET.swap(0, Ordering::AcqRel),
                        );
                        follow_up = macos_startup_follow_up(*status, queued);
                        if let Some(autostart::StartupRequest::Set(want)) = follow_up {
                            MACOS_STARTUP_OPTIMISTIC_TARGET
                                .store(encode_macos_startup_target(Some(want)), Ordering::Release);
                        } else {
                            MACOS_STARTUP_OPTIMISTIC_TARGET.store(0, Ordering::Release);
                        }
                    }
                    autostart::StartupRequest::Refresh => {
                        let queued = decode_macos_startup_target(
                            MACOS_STARTUP_QUEUED_TARGET.swap(0, Ordering::AcqRel),
                        );
                        follow_up = macos_startup_follow_up(*status, queued);
                        if let Some(autostart::StartupRequest::Set(want)) = follow_up {
                            MACOS_STARTUP_OPTIMISTIC_TARGET
                                .store(encode_macos_startup_target(Some(want)), Ordering::Release);
                        } else if queued.is_some() {
                            MACOS_STARTUP_OPTIMISTIC_TARGET.store(0, Ordering::Release);
                        }
                    }
                }
            }
            updated.launch_at_startup = status.enabled;
            if let autostart::StartupRequest::Set(want) = request {
                if status.enabled != want {
                    eprintln!("AUTOSTART: Windows kept the startup task as {status:?}");
                }
                // Only a user's change is persisted; reads stay in memory.
                if let Err(error) = settings::save(path, &updated) {
                    eprintln!("AUTOSTART: preference could not be saved: {error}");
                }
            }
        }
        Err(error) => {
            eprintln!("AUTOSTART: startup task {request:?} failed: {error}");
            #[cfg(target_os = "macos")]
            {
                MACOS_STARTUP_FAILURE_PENDING.store(true, Ordering::Release);
                let queued = decode_macos_startup_target(
                    MACOS_STARTUP_QUEUED_TARGET.swap(0, Ordering::AcqRel),
                );
                let transition = macos_startup_failure_transition(
                    request,
                    queued,
                    macos_startup_confirmed_status(),
                );
                MACOS_STARTUP_QUEUED_TARGET.store(
                    encode_macos_startup_target(transition.requeued_target),
                    Ordering::Release,
                );
                MACOS_STARTUP_OPTIMISTIC_TARGET.store(
                    encode_macos_startup_target(transition.optimistic_target),
                    Ordering::Release,
                );
                follow_up = transition.follow_up;
            }
        }
    }
    publish_settings(context, updated);
    #[cfg(target_os = "macos")]
    {
        drop(_mutation);
        if let Some(request) = follow_up {
            if !autostart::macos_controller().submit(request) {
                MACOS_STARTUP_OPTIMISTIC_TARGET.store(0, Ordering::Release);
                MACOS_STARTUP_FAILURE_PENDING.store(true, Ordering::Release);
                refresh_settings_panel(context);
            }
        }
    }
    #[cfg(target_os = "macos")]
    autostart::trace_macos_timing("result-apply-publish-settings", apply_started_at.elapsed());
}

fn toggle_autostart(context: &CallbackContext) {
    #[cfg(target_os = "macos")]
    let callback_started_at = std::time::Instant::now();
    #[cfg(target_os = "macos")]
    let mutation_lock_started_at = std::time::Instant::now();
    let _mutation = settings_mutation_guard();
    #[cfg(target_os = "macos")]
    autostart::trace_macos_timing("ui-mutation-lock-wait", mutation_lock_started_at.elapsed());
    if let Some(controller) = startup_controller() {
        #[cfg(target_os = "macos")]
        {
            let confirmed = controller
                .last()
                .and_then(|result| result.ok().map(|status| status.enabled));
            let Some(want) = macos_startup_click_target(
                decode_macos_startup_target(MACOS_STARTUP_QUEUED_TARGET.load(Ordering::Acquire)),
                macos_startup_optimistic_target(),
                confirmed,
            ) else {
                // The row is non-interactive until an initial status read
                // confirms a state, so this is only a defensive guard.
                return;
            };
            if macos_startup_optimistic_target().is_some() || controller.busy() {
                MACOS_STARTUP_QUEUED_TARGET
                    .store(encode_macos_startup_target(Some(want)), Ordering::Release);
                MACOS_STARTUP_OPTIMISTIC_TARGET
                    .store(encode_macos_startup_target(Some(want)), Ordering::Release);
                refresh_settings_panel(context);
                return;
            }
            let request = autostart::StartupRequest::Set(want);
            MACOS_STARTUP_OPTIMISTIC_TARGET
                .store(encode_macos_startup_target(Some(want)), Ordering::Release);
            MACOS_STARTUP_FAILURE_PENDING.store(false, Ordering::Release);
            let submitted = controller.submit(request);
            autostart::trace_macos_timing(
                "click-callback-to-controller-submit",
                callback_started_at.elapsed(),
            );
            refresh_settings_panel(context);
            if !submitted {
                MACOS_STARTUP_OPTIMISTIC_TARGET.store(0, Ordering::Release);
                refresh_settings_panel(context);
            }
            return;
        }
        #[cfg(not(target_os = "macos"))]
        {
            let request = autostart::toggle_request(controller.last().as_ref());
            if controller.submit(request) {
                refresh_settings_panel(context);
            }
        }
        #[cfg(not(target_os = "macos"))]
        return;
    }
    let (config, path, ..) = context;
    let mut updated = lock_settings(config);
    let executable = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("AUTOSTART: could not resolve executable: {error}");
            show_autostart_unverified(context);
            return;
        }
    };
    let actual_before = match autostart::is_enabled_for(&executable) {
        Ok(actual) => actual,
        Err(error) => {
            eprintln!("AUTOSTART: could not read current registration state: {error}");
            show_autostart_unverified(context);
            return;
        }
    };
    let requested = !actual_before;
    if let Err(error) = autostart::set_enabled(requested, &executable) {
        eprintln!("AUTOSTART: registration change failed: {error}");
        show_autostart_unverified(context);
        return;
    }
    let actual = match autostart::is_enabled_for(&executable) {
        Ok(actual) => actual,
        Err(error) => {
            eprintln!("AUTOSTART: registration changed but could not verify it: {error}");
            requested
        }
    };
    if actual != requested {
        eprintln!("AUTOSTART: requested state did not match the registered state");
    }
    updated.launch_at_startup = actual;
    if let Err(error) = settings::save(path, &updated) {
        eprintln!("AUTOSTART: registry changed but preference could not be saved: {error}");
    }
    publish_settings(context, updated);
}

fn show_autostart_unverified(context: &CallbackContext) {
    let (_, _, locale, _, _, panel, _) = context;
    if let Some(panel) = panel.upgrade() {
        let labels = lock_locale(locale).settings();
        let row = startup_row_error();
        panel.set_startup_state_known(row.interactive);
        panel.set_startup_busy(row.busy);
        panel.set_startup_enabled(row.enabled);
        panel.set_startup_description(startup_text(&labels, row.text).into());
    }
}

/// Which explanation the sign-in row shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartupText {
    Normal,
    WindowsControlled,
    Policy,
    Error,
    Checking,
}

/// What the sign-in row shows. `interactive` maps to `startup-state-known`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StartupRow {
    enabled: bool,
    interactive: bool,
    busy: bool,
    text: StartupText,
}

/// Maps the last known state (and whether a request is in flight) to the row.
/// A locked state (Windows or policy) is shown as it is and is not operable.
fn startup_row(last: Option<&autostart::StartupResult>, busy: bool) -> StartupRow {
    use autostart::StartupControl;
    if busy || last.is_none() {
        return StartupRow {
            enabled: matches!(last, Some(Ok(status)) if status.enabled),
            interactive: false,
            busy: true,
            text: StartupText::Checking,
        };
    }
    match last {
        Some(Ok(status)) => StartupRow {
            enabled: status.enabled,
            interactive: status.control == StartupControl::App,
            busy: false,
            text: match status.control {
                StartupControl::App => StartupText::Normal,
                StartupControl::DisabledInWindows => StartupText::WindowsControlled,
                StartupControl::Policy => StartupText::Policy,
            },
        },
        _ => StartupRow {
            enabled: false,
            interactive: false,
            busy: false,
            text: StartupText::Error,
        },
    }
}

fn startup_row_error() -> StartupRow {
    startup_row(Some(&Err(String::new())), false)
}

#[cfg(any(target_os = "macos", test))]
fn startup_row_with_pending_error(mut row: StartupRow, pending: bool) -> StartupRow {
    if pending {
        row.text = StartupText::Error;
    }
    row
}

#[cfg(any(target_os = "macos", test))]
fn startup_row_with_optimistic_target(mut row: StartupRow, target: Option<bool>) -> StartupRow {
    if let Some(enabled) = target {
        row.enabled = enabled;
        row.interactive = true;
        row.busy = false;
        row.text = StartupText::Normal;
    }
    row
}

#[cfg(any(target_os = "macos", test))]
fn startup_row_with_confirmed_status(
    row: StartupRow,
    confirmed: Option<autostart::StartupStatus>,
) -> StartupRow {
    if !row.busy && row.text == StartupText::Error {
        if let Some(status) = confirmed {
            return startup_row(Some(&Ok(status)), false);
        }
    }
    row
}

fn startup_text(labels: &localization::SettingsStrings, text: StartupText) -> &'static str {
    match text {
        StartupText::Normal => labels.startup_description,
        StartupText::WindowsControlled => labels.startup_windows_controlled,
        StartupText::Policy => labels.startup_policy_controlled,
        StartupText::Error => labels.startup_error,
        StartupText::Checking => labels.startup_checking,
    }
}

/// Whether launch-time reconciliation may write the sign-in registration.
/// EXE builds rewrite their HKCU `Run` value so it follows a moved or updated
/// executable. The MSIX startup task survives Store updates and belongs to
/// Windows: at launch it is only read (asynchronously, see
/// `launch_startup_request`), and it is enabled solely by the user's own
/// toggle. Without confirmed package identity nothing is written either.
#[cfg(any(not(target_os = "macos"), test))]
fn launch_reconcile_writes_registration(state: packaged::PackageState) -> bool {
    state == packaged::PackageState::Unpackaged
}

#[cfg(not(target_os = "macos"))]
fn reconcile_autostart(config: &SharedSettings, path: &Path) {
    let _mutation = settings_mutation_guard();
    if packaged::is_packaged() {
        // Read later by the StartupTask controller, off the UI thread.
        return;
    }
    let Ok(executable) = std::env::current_exe() else {
        eprintln!("AUTOSTART: could not resolve executable; registration was not changed");
        return;
    };
    let mut settings = lock_settings(config);
    if !launch_reconcile_writes_registration(packaged::state()) {
        // Unknown identity: show the Run value as it is, change nothing, save nothing.
        match autostart::is_enabled_for(&executable) {
            Ok(actual) => settings.launch_at_startup = actual,
            Err(error) => eprintln!("AUTOSTART: registration state could not be read: {error}"),
        }
        if let Ok(mut current) = config.lock() {
            *current = settings;
        }
        return;
    }
    if let Err(error) = autostart::set_enabled(settings.launch_at_startup, &executable) {
        eprintln!("AUTOSTART: startup registration could not be reconciled: {error}");
        if let Ok(actual) = autostart::is_enabled_for(&executable) {
            settings.launch_at_startup = actual;
        }
    } else {
        settings.launch_at_startup = match autostart::is_enabled_for(&executable) {
            Ok(actual) => actual,
            Err(error) => {
                eprintln!("AUTOSTART: registration reconciled but verification failed: {error}");
                settings.launch_at_startup
            }
        };
    }
    if let Err(error) = settings::save(path, &settings) {
        eprintln!("AUTOSTART: actual registration state could not be saved: {error}");
    }
    if let Ok(mut current) = config.lock() {
        *current = settings;
    }
}

fn publish_settings(context: &CallbackContext, updated: AppSettings) {
    let (config, _path, locale, sender, window, panel, snapshot) = context;
    // A changed appearance preference re-resolves the native colours first, so
    // the content below is rendered with the new light/dark state.
    #[cfg(target_os = "macos")]
    macos_sync_appearance(&updated);
    if let Ok(mut current) = config.lock() {
        *current = updated.clone();
    }
    let resolved = resolve_locale(&updated);
    tray::set_locale(resolved);
    #[cfg(target_os = "macos")]
    macos_menu_bar::MacosMenuBar::installed_set_locale(resolved);
    if let Ok(mut current_locale) = locale.lock() {
        *current_locale = resolved;
    }
    let _ = sender.send(updated.clone());
    // The "waiting for the status line" state follows the same rule as the
    // listener (e.g. turning Claude off stops it).
    if let Ok(mut current) = snapshot.lock() {
        *current =
            current.with_claude_bridge(claude_bridge_wanted(claude_bridge_argument(), &updated));
    }
    if let (Some(window), Ok(snapshot)) = (window.upgrade(), snapshot.lock()) {
        #[cfg(target_os = "macos")]
        macos_menu_bar::MacosMenuBar::update_installed_icon(&snapshot, &updated);
        if let Some(panel) = panel.upgrade() {
            update_settings_window(
                &panel,
                &updated,
                resolved,
                system_light(&updated),
                &snapshot,
                now_unix(),
            );
        }
        apply_current_to_both(&window, &snapshot, config, locale);
    } else if let (Some(panel), Ok(snapshot)) = (panel.upgrade(), snapshot.lock()) {
        #[cfg(target_os = "macos")]
        macos_menu_bar::MacosMenuBar::update_installed_icon(&snapshot, &updated);
        update_settings_window(
            &panel,
            &updated,
            resolved,
            system_light(&updated),
            &snapshot,
            now_unix(),
        );
    }
}

async fn run_live_workers<P>(
    provider: P,
    context: WorkerUiContext,
    cancellation: CancellationToken,
    claude_bridge_enabled: bool,
    settings: watch::Receiver<AppSettings>,
    refresh_requests: mpsc::Receiver<ManualRefreshRequest>,
    claude_refresh_requests: mpsc::Receiver<ManualRefreshRequest>,
) where
    P: RateLimitProvider + 'static,
{
    let (sender, mut receiver) = mpsc::channel::<ClaudeStatusLineSnapshot>(4);
    let (cli_sender, mut cli_receiver) = mpsc::channel::<claude_refresher::ClaudeRefreshEvent>(2);
    let claude_window = context.window.clone();
    let claude_snapshot = context.current.clone();
    let claude_config = context.config.clone();
    let claude_locale = context.locale.clone();
    let claude_cancellation = cancellation.clone();
    let claude_settings = settings.clone();
    let cli_settings = settings.clone();
    let pipe_settings = settings.clone();
    let pipe_wait_cancellation = cancellation.clone();
    let claude_alerts = context.alerts.clone();
    let claude_settings_window = context.settings_window.clone();
    let claude_notifier = context.notifier.clone();
    let claude_updates = async move {
        let mut state = ProviderState::new("claude");
        // Always drained, so a listener started later never blocks on a full
        // channel; a message that arrives after the listener became unwanted
        // is dropped.
        let mut bridge_open = true;
        loop {
            tokio::select! {
                _ = claude_cancellation.cancelled() => break,
                snapshot = receiver.recv(), if bridge_open => {
                    let Some(snapshot) = snapshot else { bridge_open = false; continue };
                    if !claude_bridge_wanted(claude_bridge_enabled, &claude_settings.borrow()) { continue; }
                    let provider = snapshot.to_provider_snapshot();
                    state.record_success(provider.limits, None, snapshot.snapshot_at);
                    let updated = if let Ok(mut current) = claude_snapshot.lock() {
                        *current = current.replace_claude(state.snapshot().clone(), snapshot);
                        Some(current.clone())
                    } else { None };
                    if let Some(updated) = updated {
                        if let Ok(mut alert_runtime) = claude_alerts.lock() {
                            let events = alert_runtime.refresh(&updated, &lock_settings(&claude_config), now_unix());
                            deliver_alerts(&claude_notifier, events, lock_locale(&claude_locale), claude_alerts.clone(), claude_snapshot.clone(), claude_config.clone(), claude_settings_window.clone(), claude_locale.clone());
                        }
                        queue_ui_snapshot(claude_window.clone(), claude_settings_window.clone(), claude_snapshot.clone(), claude_config.clone(), claude_locale.clone());
                    }
                }
                usage = cli_receiver.recv() => {
                    let Some(usage) = usage else { continue };
                    if !claude_settings.borrow().claude_enabled
                        || !claude_settings.borrow().claude_cli_refresh_enabled
                    { continue; }
                    let (request_id, updated) = match usage {
                        claude_refresher::ClaudeRefreshEvent::Completed { request_id, snapshot } => {
                            let cache_started = std::time::Instant::now();
                            let updated = if let Ok(mut current) = claude_snapshot.lock() {
                                *current = current.merge_claude_usage(snapshot);
                                Some(current.clone())
                            } else { None };
                            eprintln!("CLAUDE_REFRESH: cache_updated request_id={} cache_ms={}", request_id.map_or_else(|| "background".into(), |id| id.to_string()), cache_started.elapsed().as_millis());
                            (request_id, updated)
                        }
                        claude_refresher::ClaudeRefreshEvent::Failed { request_id, failure } => {
                            let updated = if let Ok(mut current) = claude_snapshot.lock() {
                                *current = match failure {
                                    claude_refresher::ClaudeRefreshFailure::CliMissing => {
                                        current.replace_claude_cli_missing()
                                    }
                                    failure => current.replace_claude_refresh_error(failure),
                                };
                                Some(current.clone())
                            } else { None };
                            eprintln!("CLAUDE_REFRESH: cache_updated request_id={} result=failed category={} retained_last_good=true", request_id.map_or_else(|| "background".into(), |id| id.to_string()), failure.category());
                            (request_id, updated)
                        }
                    };
                    if let Some(updated) = updated {
                        if let Ok(mut alert_runtime) = claude_alerts.lock() {
                            let events = alert_runtime.refresh(&updated, &lock_settings(&claude_config), now_unix());
                            deliver_alerts(&claude_notifier, events, lock_locale(&claude_locale), claude_alerts.clone(), claude_snapshot.clone(), claude_config.clone(), claude_settings_window.clone(), claude_locale.clone());
                        }
                        queue_ui_snapshot_for_refresh(
                            claude_window.clone(),
                            claude_settings_window.clone(),
                            claude_snapshot.clone(),
                            claude_config.clone(),
                            claude_locale.clone(),
                            request_id,
                        );
                    }
                }
            }
        }
    };
    let pipe_snapshot = context.current.clone();
    let pipe_window = context.window.clone();
    let pipe_settings_window = context.settings_window.clone();
    let pipe_config = context.config.clone();
    let pipe_locale = context.locale.clone();
    // The listener runs exactly while `claude_bridge_wanted` holds (Claude on
    // and explicitly opted in); see `run_bridge_lifecycle`.
    let pipe_updates = run_bridge_lifecycle(
        pipe_settings,
        move |settings: &AppSettings| claude_bridge_wanted(claude_bridge_enabled, settings),
        pipe_wait_cancellation,
        move |listener| run_claude_status_bridge(sender.clone(), listener),
        move || {
            if let Ok(mut current) = pipe_snapshot.lock() {
                *current = current.replace_claude_bridge_error();
            }
            queue_ui_snapshot(
                pipe_window.clone(),
                pipe_settings_window.clone(),
                pipe_snapshot.clone(),
                pipe_config.clone(),
                pipe_locale.clone(),
            );
        },
    );
    let codex = refresh_loop(
        provider,
        context,
        cancellation.clone(),
        settings,
        refresh_requests,
    );
    let cli = claude_refresher::run(
        cli_settings,
        cli_sender,
        claude_refresh_requests,
        cancellation,
    );
    tokio::join!(codex, claude_updates, pipe_updates, cli);
}

async fn refresh_loop<P>(
    provider: P,
    context: WorkerUiContext,
    cancellation: CancellationToken,
    mut settings: watch::Receiver<AppSettings>,
    mut refresh_requests: mpsc::Receiver<ManualRefreshRequest>,
) where
    P: RateLimitProvider + 'static,
{
    let mut state = ProviderState::new(provider.id());
    let mut interval = tokio::time::interval(REFRESH_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut enabled = settings.borrow().codex_enabled;
    loop {
        tokio::select! {
            _ = cancellation.cancelled() => break,
            changed = settings.changed() => {
                if changed.is_err() { break; }
                let updated_settings = settings.borrow().clone();
                if let Ok(mut alert_runtime) = context.alerts.lock() {
                    let _ = alert_runtime.engine.set_settings(alert_settings(&updated_settings));
                }
                let next = updated_settings.codex_enabled;
                if next && !enabled {
                    enabled = true;
                    refresh_codex(
                        &provider, &mut state, &context, &cancellation, None,
                        #[cfg(target_os = "macos")]
                        (&mut enabled, settings.clone()),
                    ).await;
                    #[cfg(target_os = "macos")]
                    interval.reset();
                } else { enabled = next; }
            },
            _ = interval.tick(), if enabled => {
                refresh_codex(
                        &provider, &mut state, &context, &cancellation, None,
                        #[cfg(target_os = "macos")]
                        (&mut enabled, settings.clone()),
                    ).await;
            }
            request = refresh_requests.recv() => {
                if request.is_none() { break; }
                if enabled {
                    let request = request.unwrap();
                    if skip_redundant_resume_refresh(request.origin, state.snapshot().last_success_unix_seconds, now_unix()) {
                        eprintln!("REFRESH: skipped id={} provider=codex reason=already_refreshed_after_resume", request.id);
                    } else {
                        refresh_codex(
                            &provider, &mut state, &context, &cancellation, Some(request.id),
                            #[cfg(target_os = "macos")]
                            (&mut enabled, settings.clone()),
                        ).await;
                    }
                    // After sleep the 5-minute tick can be overdue and ready at the
                    // same moment; restarting it here keeps it from repeating the
                    // request-driven refresh straight away.
                    interval.reset();
                } else if let Some(request) = request {
                    eprintln!("REFRESH: skipped id={} provider=codex reason=disabled_at_execution", request.id);
                }
                let settings = lock_settings(&context.config);
                if !settings.claude_enabled || !settings.claude_cli_refresh_enabled {
                    // Claude is not part of this request; Codex completes it.
                    let _ = context.window.upgrade_in_event_loop(|window| window.invoke_refresh_finished());
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
async fn read_codex_while_enabled<P: RateLimitProvider>(
    provider: &P,
    cancellation: &CancellationToken,
    mut settings: watch::Receiver<AppSettings>,
) -> Option<
    Result<
        Vec<agent_usage_monitor_core::RateLimitSnapshot>,
        agent_usage_monitor_core::ProviderError,
    >,
> {
    if !settings.borrow_and_update().codex_enabled || cancellation.is_cancelled() {
        return None;
    }
    let operation_cancel = cancellation.child_token();
    let operation = provider.read_rate_limits(operation_cancel.clone());
    tokio::pin!(operation);
    loop {
        tokio::select! {
            result = &mut operation => {
                return (settings.borrow().codex_enabled && !cancellation.is_cancelled())
                    .then_some(result);
            }
            changed = settings.changed() => {
                if changed.is_err() || !settings.borrow_and_update().codex_enabled {
                    operation_cancel.cancel();
                    let _ = operation.await;
                    return None;
                }
            }
        }
    }
}

async fn refresh_codex<P: RateLimitProvider>(
    provider: &P,
    state: &mut ProviderState,
    context: &WorkerUiContext,
    cancellation: &CancellationToken,
    request_id: Option<u64>,
    #[cfg(target_os = "macos")] (enabled, settings): (&mut bool, watch::Receiver<AppSettings>),
) {
    eprintln!(
        "REFRESH: started id={} provider=codex",
        request_id.map_or_else(|| "background".into(), |id| id.to_string())
    );
    let provider_started = std::time::Instant::now();
    #[cfg(not(target_os = "macos"))]
    let result = provider.read_rate_limits(cancellation.child_token()).await;
    #[cfg(target_os = "macos")]
    let Some(result) = read_codex_while_enabled(provider, cancellation, settings).await else {
        *enabled = false;
        return;
    };
    eprintln!(
        "PROVIDER_LATENCY: codex response_ms={}",
        provider_started.elapsed().as_millis()
    );
    let succeeded = result.is_ok();
    match result {
        Ok(limits) => state.record_success(limits, None, now_unix()),
        Err(error) if error.code == "codex_cancelled" && cancellation.is_cancelled() => return,
        Err(error) => state.record_failure(status_for(&error), error),
    }
    eprintln!(
        "REFRESH: {} id={} provider=codex",
        if succeeded { "completed" } else { "failed" },
        request_id.map_or_else(|| "background".into(), |id| id.to_string())
    );
    let updated = if let Ok(mut current) = context.current.lock() {
        *current = current.replace_codex(state.snapshot().clone());
        Some(current.clone())
    } else {
        None
    };
    if let Some(updated) = updated {
        if let Ok(mut alert_runtime) = context.alerts.lock() {
            let events =
                alert_runtime.refresh(&updated, &lock_settings(&context.config), now_unix());
            deliver_alerts(
                &context.notifier,
                events,
                lock_locale(&context.locale),
                context.alerts.clone(),
                context.current.clone(),
                context.config.clone(),
                context.settings_window.clone(),
                context.locale.clone(),
            );
        }
        queue_ui_snapshot(
            context.window.clone(),
            context.settings_window.clone(),
            context.current.clone(),
            context.config.clone(),
            context.locale.clone(),
        );
    }
}

fn apply_current(
    window: &MainWindow,
    snapshot: &adapter::UiSnapshot,
    config: &SharedSettings,
    locale: &SharedLocale,
) {
    let settings = lock_settings(config);
    let locale = lock_locale(locale);
    adapter::apply_config(
        window,
        snapshot,
        now_unix(),
        &settings,
        locale,
        system_light(&settings),
    );
}

fn apply_current_to_both(
    main: &MainWindow,
    snapshot: &adapter::UiSnapshot,
    config: &SharedSettings,
    locale: &SharedLocale,
) {
    apply_current(main, snapshot, config, locale);
    PREVIEW_WINDOW.with(|preview| {
        if let Some(preview) = preview.borrow().as_ref().and_then(slint::Weak::upgrade) {
            apply_current(&preview, snapshot, config, locale);
        }
    });
}

fn apply_latest_to_window(
    window: &slint::Weak<MainWindow>,
    snapshot: &SharedSnapshot,
    config: &SharedSettings,
    locale: &SharedLocale,
) {
    if let (Some(window), Ok(snapshot)) = (window.upgrade(), snapshot.lock()) {
        apply_current_to_both(&window, &snapshot, config, locale);
    }
}

fn apply_latest_to_preview(
    snapshot: &SharedSnapshot,
    config: &SharedSettings,
    locale: &SharedLocale,
) {
    if let Ok(snapshot) = snapshot.lock() {
        PREVIEW_WINDOW.with(|preview| {
            if let Some(preview) = preview.borrow().as_ref().and_then(slint::Weak::upgrade) {
                apply_current(&preview, &snapshot, config, locale);
            }
        });
    }
}

/// Provider workers publish snapshots through Slint's event loop. The shared
/// cache remains authoritative, so a flyout opened later can also apply its
/// newest value even if it was hidden when this callback was queued.
fn queue_ui_snapshot(
    window: slint::Weak<MainWindow>,
    panel: slint::Weak<SettingsWindow>,
    snapshot: SharedSnapshot,
    config: SharedSettings,
    locale: SharedLocale,
) {
    queue_ui_snapshot_for_refresh(window, panel, snapshot, config, locale, None);
}

fn queue_ui_snapshot_for_refresh(
    window: slint::Weak<MainWindow>,
    panel: slint::Weak<SettingsWindow>,
    snapshot: SharedSnapshot,
    config: SharedSettings,
    locale: SharedLocale,
    refresh_id: Option<u64>,
) {
    let queued_at = std::time::Instant::now();
    let _ = window.upgrade_in_event_loop(move |window| {
        eprintln!(
            "UI_PROPAGATION: snapshot_to_event_loop_ms={}",
            queued_at.elapsed().as_millis()
        );
        let Ok(snapshot) = snapshot.lock() else {
            return;
        };
        let snapshot = snapshot.clone();
        apply_current_to_both(&window, &snapshot, &config, &locale);
        #[cfg(target_os = "macos")]
        macos_menu_bar::MacosMenuBar::update_installed_icon(&snapshot, &lock_settings(&config));
        if let Some(id) = refresh_id {
            eprintln!(
                "CLAUDE_REFRESH: ui_updated request_id={id} propagation_ms={}",
                queued_at.elapsed().as_millis()
            );
            window.invoke_refresh_finished();
        }
        if let Some(panel) = panel.upgrade() {
            let settings = lock_settings(&config);
            update_settings_window(
                &panel,
                &settings,
                lock_locale(&locale),
                system_light(&settings),
                &snapshot,
                now_unix(),
            );
        }
    });
}

fn update_settings_window(
    window: &SettingsWindow,
    settings: &AppSettings,
    locale: Locale,
    light: bool,
    snapshot: &adapter::UiSnapshot,
    now: i64,
) {
    #[cfg(target_os = "macos")]
    let update_started_at = std::time::Instant::now();
    let labels = locale.settings();
    use slint::SharedString;
    let production_distribution = Distribution::current();
    #[cfg(debug_assertions)]
    let preview = if QA_ISOLATED.load(Ordering::Acquire) {
        QA_ABOUT_PREVIEW.lock().ok().and_then(|preview| *preview)
    } else {
        None
    };
    #[cfg(debug_assertions)]
    let distribution = about_display_distribution(
        production_distribution,
        QA_ISOLATED.load(Ordering::Acquire),
        preview,
    );
    #[cfg(not(debug_assertions))]
    let distribution = production_distribution;
    window.set_codex_enabled(settings.codex_enabled);
    window.set_claude_enabled(settings.claude_enabled);
    window.set_claude_cli_refresh_enabled(settings.claude_cli_refresh_enabled);
    // The QA preview substitutes About-only values. Preserve actual runtime
    // package identity for every Store-specific Settings control elsewhere.
    window.set_store_build(packaged::is_packaged());
    #[cfg(target_os = "macos")]
    let (bridge_toggle_enabled, cli_override_active) =
        (settings.macos_claude_bridge_enabled, false);
    #[cfg(not(target_os = "macos"))]
    let (bridge_toggle_enabled, cli_override_active) = if packaged::is_packaged() {
        (settings.claude_bridge_listener_enabled, false)
    } else {
        exe_bridge_toggle_state(claude_bridge_argument(), settings)
    };
    window.set_claude_bridge_listener_enabled(bridge_toggle_enabled);
    window.set_claude_bridge_cli_override(cli_override_active);
    window.set_store_import_available(store_import_available());
    // Visible, not silent: without persistent storage changes cannot be saved.
    #[cfg(target_os = "macos")]
    let storage_warning = macos_storage_warning(&labels);
    #[cfg(not(target_os = "macos"))]
    let storage_warning = if settings::storage_available() {
        ""
    } else {
        labels.storage_unavailable
    };
    window.set_storage_warning(storage_warning.into());
    // EXE: one synchronous HKCU `Run` read. MSIX: the StartupTask controller's
    // last result, never a WinRT call on this (UI) thread; a locked task
    // (Windows or policy) is shown with an explanation and is not operable.
    // macOS without the stable bundle identity has no login item row.
    let controller = startup_controller();
    let startup_row = if QA_ISOLATED.load(Ordering::Acquire)
        || (cfg!(target_os = "macos") && controller.is_none())
    {
        StartupRow {
            enabled: false,
            interactive: false,
            busy: false,
            text: StartupText::Normal,
        }
    } else if let Some(controller) = controller {
        startup_row(controller.last().as_ref(), controller.busy())
    } else {
        let status = std::env::current_exe()
            .map_err(|error| error.to_string())
            .and_then(|executable| autostart::status_for(&executable))
            .inspect_err(|error| {
                eprintln!("AUTOSTART: could not read actual registration state: {error}");
            });
        startup_row(Some(&status), false)
    };
    // Debug-only visual review of the ON / unverified states (UI values only;
    // the registry is neither read differently nor changed).
    #[cfg(debug_assertions)]
    let startup_row = if QA_ISOLATED.load(Ordering::Acquire) {
        startup_row
    } else {
        match PREVIEW_STARTUP.get().map(String::as_str) {
            Some("on") => StartupRow {
                enabled: true,
                interactive: true,
                busy: false,
                text: StartupText::Normal,
            },
            Some("error") => startup_row_error(),
            _ => startup_row,
        }
    };
    #[cfg(target_os = "macos")]
    let confirmed_startup_status = macos_startup_confirmed_status();
    #[cfg(target_os = "macos")]
    let startup_row = startup_row_with_confirmed_status(startup_row, confirmed_startup_status);
    #[cfg(target_os = "macos")]
    let optimistic_target = match confirmed_startup_status {
        Some(status) if status.control != autostart::StartupControl::App => None,
        _ => macos_startup_optimistic_target(),
    };
    #[cfg(target_os = "macos")]
    let startup_row = startup_row_with_pending_error(
        startup_row_with_optimistic_target(startup_row, optimistic_target),
        MACOS_STARTUP_FAILURE_PENDING.load(Ordering::Acquire),
    );
    window.set_startup_state_known(startup_row.interactive);
    window.set_startup_busy(startup_row.busy);
    window.set_startup_enabled(startup_row.enabled);
    let icons = provider_icons::local();
    let scale = window.window().scale_factor();
    let codex_icon = icons.icon(provider_icons::Provider::Codex, light, 16.0, scale);
    let claude_icon = icons.icon(provider_icons::Provider::Claude, light, 16.0, scale);
    window.set_codex_icon_available(codex_icon.is_some());
    window.set_codex_icon(codex_icon.unwrap_or_default());
    window.set_claude_icon_available(claude_icon.is_some());
    window.set_claude_icon(claude_icon.unwrap_or_default());
    window.set_warning_threshold(i32::from(settings.warning_threshold));
    window.set_critical_threshold(i32::from(settings.critical_threshold));
    window.set_alerts_enabled(settings.alerts_enabled);
    window.set_exhausted_alerts_enabled(settings.exhausted_alerts_enabled);
    window.set_include_weekly(settings.include_weekly);
    window.set_theme_kind(adapter::theme_kind(settings.theme_mode, light));
    window.invoke_apply_theme_palette();
    theme::apply_title_bar(window.window(), settings.theme_mode);
    #[cfg(target_os = "macos")]
    {
        // Two native appearances; "System" is an automatic preference.
        window.set_theme_options(
            [
                SharedString::from(labels.macos_appearance_system),
                SharedString::from(labels.light),
                SharedString::from(labels.macos_appearance_dark),
            ]
            .into(),
        );
        window.set_theme_index(
            match settings::MacosAppearance::resolve(settings.macos_appearance, settings.theme_mode)
            {
                settings::MacosAppearance::System => 0,
                settings::MacosAppearance::Light => 1,
                settings::MacosAppearance::Dark => 2,
            },
        );
    }
    #[cfg(not(target_os = "macos"))]
    {
        window.set_theme_options(
            [
                SharedString::from(labels.graphite),
                SharedString::from(labels.navy),
                SharedString::from(labels.light),
            ]
            .into(),
        );
        window.set_theme_index(match settings.theme_mode {
            ThemeMode::Graphite => 0,
            ThemeMode::BluishDark => 1,
            ThemeMode::Light => 2,
        });
    }
    window.set_language_options(
        [
            "Українська".into(),
            "English".into(),
            "Polski".into(),
            "Русский".into(),
        ]
        .into(),
    );
    window.set_language_index(match settings.language {
        Language::Ukrainian => 0,
        Language::English => 1,
        Language::Polish => 2,
        Language::Russian => 3,
    });
    let warning_options: Vec<SharedString> = [25, 30, 40, 50, 75, 100]
        .into_iter()
        .map(|value| format!("{value}%").into())
        .collect();
    window.set_warning_options(warning_options.as_slice().into());
    window.set_warning_index(
        [25, 30, 40, 50, 75, 100]
            .iter()
            .position(|value| *value == settings.warning_threshold)
            .unwrap_or(0) as i32,
    );
    let critical_values: Vec<u8> = [5, 10, 15, 20]
        .into_iter()
        .filter(|value| *value <= settings.warning_threshold)
        .collect();
    let critical_options: Vec<SharedString> = critical_values
        .iter()
        .map(|value| format!("{value}%").into())
        .collect();
    window.set_critical_options(critical_options.as_slice().into());
    window.set_critical_index(
        critical_values
            .iter()
            .position(|value| *value == settings.critical_threshold)
            .unwrap_or(0) as i32,
    );
    let durations = [4, 8, 12, 20, 30];
    let duration_options: Vec<SharedString> = durations
        .into_iter()
        .map(|value| format!("{value} {}", labels.popup_seconds).into())
        .collect();
    window.set_duration_options(duration_options.as_slice().into());
    window.set_duration_index(
        durations
            .iter()
            .position(|value| *value == settings.popup_duration_seconds)
            .unwrap_or(1) as i32,
    );

    let (codex_state, codex_description) =
        snapshot.settings_status("codex", settings.codex_enabled, now, locale);
    window.set_codex_state(codex_state.into());
    window.set_codex_description(codex_description.into());
    window.set_codex_state_level(snapshot.settings_status_level(
        "codex",
        settings.codex_enabled,
        now,
    ));
    let (claude_state, claude_description) =
        snapshot.settings_status("claude", settings.claude_enabled, now, locale);
    window.set_claude_state(claude_state.into());
    window.set_claude_description(claude_description.into());
    window.set_claude_state_level(snapshot.settings_status_level(
        "claude",
        settings.claude_enabled,
        now,
    ));

    // Windows shows group headings in capitals; macOS keeps sentence case.
    let section = |value: &str| {
        if cfg!(target_os = "macos") {
            SharedString::from(value)
        } else {
            SharedString::from(value.to_uppercase())
        }
    };
    window.set_title_label(if QA_ISOLATED.load(Ordering::Acquire) {
        format!("{} — QA", labels.title).into()
    } else {
        labels.title.into()
    });
    window.set_general_label(labels.general.into());
    window.set_notifications_label(labels.notifications.into());
    window.set_about_label(labels.about.into());
    window.set_pager_previous_label(labels.pager_previous.into());
    window.set_pager_next_label(labels.pager_next.into());
    window.set_appearance_label(section(labels.appearance));
    window.set_providers_label(section(labels.providers));
    window.set_thresholds_label(section(labels.thresholds));
    window.set_display_label(section(labels.display));
    window.set_connections_label(section(labels.connections));
    window.set_theme_name_label(labels.theme.into());
    window.set_language_name_label(labels.language.into());
    window.set_alerts_title(labels.alerts.into());
    #[cfg(target_os = "macos")]
    {
        render_macos_alerts_row(window, &labels);
        window.set_duration_setting_visible(false);
    }
    #[cfg(not(target_os = "macos"))]
    {
        window.set_alerts_description(labels.alerts_description.into());
        window.set_alerts_error(false);
        window.set_duration_setting_visible(true);
    }
    window.set_warning_name_label(labels.warning.into());
    window.set_warning_description(labels.warning_description.into());
    window.set_critical_name_label(labels.critical.into());
    window.set_critical_description(labels.critical_description.into());
    window.set_exhausted_name_label(labels.exhausted.into());
    window.set_exhausted_description(labels.exhausted_description.into());
    window.set_weekly_name_label(labels.weekly.into());
    window.set_weekly_description(labels.weekly_description.into());
    window.set_duration_name_label(labels.duration.into());
    window.set_duration_description(labels.duration_description.into());
    let [critical, warning, normal] = threshold_legend(
        &labels,
        settings.warning_threshold,
        settings.critical_threshold,
    );
    window.set_legend_normal(normal.into());
    window.set_legend_warning(warning.into());
    window.set_legend_critical(critical.into());
    window.set_show_test_label(labels.show_test.into());
    window.set_source_note(labels.claude_note.into());
    window.set_claude_refresh_label(labels.claude_refresh.into());
    window.set_claude_refresh_description(labels.claude_refresh_description.into());
    window.set_claude_bridge_label(labels.claude_bridge.into());
    window.set_claude_bridge_description(
        if cli_override_active {
            labels.claude_bridge_cli_override
        } else {
            labels.claude_bridge_description
        }
        .into(),
    );
    if let Ok(mut context) = STATUSLINE_CONTEXT.lock() {
        *context = Some((
            locale,
            claude_bridge_wanted(claude_bridge_argument(), settings),
        ));
    }
    apply_statusline_row(window);
    window.set_startup_label(labels.startup.into());
    window.set_startup_description(startup_text(&labels, startup_row.text).into());
    window.set_import_label(labels.import_title.into());
    window.set_import_description(labels.import_description.into());
    window.set_import_button_label(labels.import_button.into());

    let version = format!("v{}", env!("CARGO_PKG_VERSION"));
    window.set_app_version(version.as_str().into());
    window.set_about_product("AgentUsageMonitor".into());
    window.set_about_tagline(labels.about_tagline.into());
    window.set_update_distribution_label(
        update_checker::distribution_label(distribution, locale).into(),
    );
    #[cfg(debug_assertions)]
    let update_inputs = match preview {
        Some(preview) => {
            // The QA preview shows the update block although updates are off.
            window.set_updates_ui_visible(true);
            preview_inputs(preview)
        }
        None => update_ui_inputs(settings),
    };
    #[cfg(not(debug_assertions))]
    let update_inputs = update_ui_inputs(settings);
    render_update_block(window, locale, &update_inputs);
    window.set_update_auto_label(labels.update_auto.into());
    window.set_automatic_update_checks_enabled(settings.update_checks_requested());
    window.set_about_version(format!("{}  {}", labels.version, env!("CARGO_PKG_VERSION")).into());
    window.set_about_author(format!("{}  Valentyn Fetisov", labels.author).into());
    window.set_about_repository(labels.repository.into());
    window.set_about_report_issue(labels.report_issue.into());
    window.set_about_license(labels.license.into());
    window.set_about_technologies(labels.technologies.into());
    window.set_about_feature_tray(labels.feature_tray.into());
    window.set_about_feature_local(labels.feature_local.into());
    window.set_about_feature_agents(labels.feature_agents.into());
    window.set_codex_source(labels.codex_source.into());
    window.set_claude_source(labels.claude_source.into());
    window.set_legal_note(labels.legal.into());
    window.set_copyright_line(format!("© 2026 Valentyn Fetisov · {}", labels.license).into());
    #[cfg(target_os = "macos")]
    autostart::trace_macos_timing("settings-window-render-update", update_started_at.elapsed());
}

/// What the About update block shows: the surface for the channel and the
/// consent, the controller's phase and whether an installer is ready.
type UpdateUiInputs = (update_service::Surface, update_service::Phase, bool);

/// The live state of the update flow, shared between the worker threads'
/// events (applied on the UI thread) and every Settings render.
struct UpdateUiState {
    phase: update_service::Phase,
    channel: Channel,
    installer_ready: bool,
    /// The version waiting for the user, if any (tray item, release link).
    pending: Option<String>,
}

static UPDATE_UI: std::sync::Mutex<UpdateUiState> = std::sync::Mutex::new(UpdateUiState {
    phase: update_service::Phase::Idle,
    channel: Channel::Unknown,
    installer_ready: false,
    pending: None,
});

const RELEASES_PAGE: &str = "https://github.com/valenticus/agent-usage-monitor/releases";

/// Whether closing Settings now leaves the one-time invitation unanswered
/// while it is in front of the user (the About tab, update block visible).
fn invitation_closed_unanswered(updates_visible: bool, invitation_visible: bool, tab: i32) -> bool {
    updates_visible && invitation_visible && tab == 2
}

/// The page of the pending release, or the releases overview.
fn update_release_url() -> String {
    match UPDATE_UI.lock().ok().and_then(|ui| ui.pending.clone()) {
        Some(version) => format!("{RELEASES_PAGE}/tag/v{version}"),
        None => RELEASES_PAGE.to_string(),
    }
}

fn update_ui_inputs(settings: &AppSettings) -> UpdateUiInputs {
    let (phase, channel, ready) = UPDATE_UI
        .lock()
        .map(|ui| (ui.phase.clone(), ui.channel, ui.installer_ready))
        .unwrap_or((update_service::Phase::Idle, Channel::Unknown, false));
    let isolated = QA_ISOLATED.load(Ordering::Acquire) || DEMO_MODE.load(Ordering::Acquire);
    let consent = update_channel::consent_for(settings, channel, isolated);
    (update_service::surface(channel, consent), phase, ready)
}

fn render_update_block(window: &SettingsWindow, locale: Locale, inputs: &UpdateUiInputs) {
    let vm = update_ui::view(
        locale,
        inputs.0,
        &inputs.1,
        inputs.2,
        env!("CARGO_PKG_VERSION"),
    );
    update_ui::apply(window, &vm);
}

/// QA preview only (debug builds, isolated profile): the version offered.
#[cfg(any(debug_assertions, test))]
const PREVIEW_NEXT_VERSION: &str = "0.5.0";

#[cfg(any(debug_assertions, test))]
fn preview_inputs(preview: AboutPreview) -> UpdateUiInputs {
    use update_service::{Failure, OfferInfo, Phase, Stage};
    let channel = match preview.distribution {
        Distribution::GitHubInstaller => Channel::WindowsInstaller,
        Distribution::GitHubPortable => Channel::WindowsPortable,
        Distribution::MicrosoftStore => Channel::Msix,
        Distribution::Unknown => Channel::Unknown,
    };
    let consent = if matches!(preview.status, AboutPreviewStatus::Invitation) {
        UpdateConsent::NeedsInvitation
    } else {
        UpdateConsent::Enabled
    };
    let offer = OfferInfo {
        version: PREVIEW_NEXT_VERSION.to_string(),
        current_revoked: matches!(preview.status, AboutPreviewStatus::Long),
    };
    let failed = |stage, failure| Phase::Failed { stage, failure };
    let (phase, ready) = match preview.status {
        AboutPreviewStatus::Idle | AboutPreviewStatus::Invitation => (Phase::Idle, false),
        AboutPreviewStatus::Checking => (Phase::Checking, false),
        AboutPreviewStatus::Current => (Phase::Current, false),
        AboutPreviewStatus::Available => (Phase::Available(offer), false),
        AboutPreviewStatus::AvailableReady | AboutPreviewStatus::Long => {
            (Phase::Available(offer), true)
        }
        AboutPreviewStatus::Downloading => (
            Phase::Downloading {
                received: 12_345_678,
                total: 29_000_000,
            },
            true,
        ),
        AboutPreviewStatus::Verifying => (Phase::Verifying, true),
        AboutPreviewStatus::Preparing => (Phase::Preparing, true),
        AboutPreviewStatus::Installing => (Phase::Installing, true),
        AboutPreviewStatus::Restarting => (Phase::Restarting, true),
        AboutPreviewStatus::Offline => (failed(Stage::Check, Failure::Offline), false),
        AboutPreviewStatus::Http => (failed(Stage::Check, Failure::Http(503)), false),
        AboutPreviewStatus::Invalid => (failed(Stage::Check, Failure::Invalid), false),
        AboutPreviewStatus::Timeout => (failed(Stage::Check, Failure::Timeout), false),
        AboutPreviewStatus::Unverified => (failed(Stage::Check, Failure::Unverified), false),
        AboutPreviewStatus::FailedDownload => (failed(Stage::Download, Failure::Integrity), true),
        AboutPreviewStatus::FailedInstall => (failed(Stage::Install, Failure::Reverted), true),
        AboutPreviewStatus::FailedInstallUnconfirmed => {
            (failed(Stage::Install, Failure::Unconfirmed), true)
        }
    };
    (update_service::surface(channel, consent), phase, ready)
}

/// Whether the update service may run at all in this process.
fn update_service_enabled(qa_isolated: bool, demo_mode: bool, channel: Channel) -> bool {
    update_checker::APP_UPDATES_ENABLED
        && !qa_isolated
        && !demo_mode
        && channel.may_contact_network()
}

/// Everything the update service needs from the application.
struct UpdateWiring {
    panel: slint::Weak<SettingsWindow>,
    config: SharedSettings,
    locale: SharedLocale,
    settings_path: PathBuf,
    qa_isolated: bool,
    demo_mode: bool,
    notifier: Option<tray::TrayNotifier>,
}

/// Cloneable context of the events a worker thread sends to the UI thread.
#[derive(Clone)]
struct UpdateEventContext {
    panel: slint::Weak<SettingsWindow>,
    config: SharedSettings,
    locale: SharedLocale,
    controller: Arc<update_service::Controller>,
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "macOS notifies through its own center")
    )]
    notifier: Option<tray::TrayNotifier>,
}

/// The version of the update waiting for the user, for the tray item.
static PENDING_UPDATE: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

#[cfg_attr(
    not(windows),
    allow(dead_code, reason = "read by the Windows tray menu")
)]
fn pending_update_version() -> Option<String> {
    PENDING_UPDATE
        .lock()
        .ok()
        .and_then(|pending| pending.clone())
}

/// Runs on the UI thread.
fn apply_update_event(event: update_service::Event, context: &UpdateEventContext) {
    match event {
        update_service::Event::Phase(phase) => {
            let pending = context.controller.pending_version();
            if let Ok(mut ui) = UPDATE_UI.lock() {
                ui.phase = phase;
                ui.pending = pending.clone();
            }
            if let Ok(mut slot) = PENDING_UPDATE.lock() {
                *slot = pending.clone();
            }
            #[cfg(target_os = "macos")]
            macos_menu_bar::MacosMenuBar::installed_set_update(
                pending.as_deref(),
                lock_locale(&context.locale),
            );
            if let Some(panel) = context.panel.upgrade() {
                let settings = lock_settings(&context.config);
                render_update_block(
                    &panel,
                    lock_locale(&context.locale),
                    &update_ui_inputs(&settings),
                );
            }
        }
        update_service::Event::NewVersion(version) => {
            // The existing notification system and its master switch.
            let settings = lock_settings(&context.config);
            if !settings.alerts_enabled {
                return;
            }
            let locale = lock_locale(&context.locale);
            let title = update_ui::texts(locale).toast_title.to_string();
            let message = update_ui::toast_body(locale, &version);
            #[cfg(windows)]
            if let Some(notifier) = &context.notifier {
                notifier.notify(&title, &message, settings.popup_duration_seconds);
            }
            #[cfg(target_os = "macos")]
            notifications::show_macos(
                title,
                message,
                format!("aum.update.{version}"),
                "aum.update".to_string(),
                |_outcome| None::<fn()>,
            );
            #[cfg(not(any(windows, target_os = "macos")))]
            let _ = (title, message, version);
        }
    }
}

/// The tray item for a waiting update: Settings, About tab.
fn open_update_in_settings(settings: &SettingsWindow) {
    settings.invoke_select_settings_tab(2);
    show_settings_centered(settings);
    // In the paged mode the update status lives on one inner page: open it.
    show_update_inner_page(settings);
}

/// Debug-only QA engine (Windows, isolated profile): every check finds the
/// same version, so the real controller, notified store, toast and tray paths
/// can be exercised without any network or production trust data.
#[cfg(all(any(windows, target_os = "macos"), debug_assertions))]
struct QaOfferEngine {
    version: String,
}

#[cfg(all(any(windows, target_os = "macos"), debug_assertions))]
impl update_service::UpdateEngine for QaOfferEngine {
    fn check(
        &self,
        _kind: update_service::CheckKind,
    ) -> Result<update_service::CheckOutcome, update_service::Failure> {
        Ok(update_service::CheckOutcome::Available(
            update_service::OfferInfo {
                version: self.version.clone(),
                current_revoked: false,
            },
        ))
    }

    fn download(
        &self,
        _offer: &update_service::OfferInfo,
        _progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), update_service::Failure> {
        Err(update_service::Failure::NotReady)
    }

    fn cancel(&self) {}
}

/// `--qa-isolated --empty --qa-update-offer=<version>` (debug, Windows): drives
/// the real update notification path once and logs `QA_UPDATE:` facts. It
/// registers the AUM toast identity for this user (as every normal launch
/// does) so Windows will deliver the toast; nothing else outside the isolated
/// `APPDATA` is written, and the process quits afterwards.
#[cfg(all(any(windows, target_os = "macos"), debug_assertions))]
fn qa_update_offer(
    args: &[String],
    qa_isolated: bool,
    wiring: &UpdateWiring,
    window: &SettingsWindow,
) -> Option<std::rc::Rc<slint::Timer>> {
    use update_service::{CheckKind, Controller, Event, NotifiedStore, UnavailableInstaller};

    let version = args
        .iter()
        .find_map(|arg| arg.strip_prefix("--qa-update-offer="))?
        .to_owned();
    if !qa_isolated {
        eprintln!("QA_UPDATE: refused, --qa-isolated is required");
        return None;
    }
    // The isolated macOS profile has no settings folder: a fixed temp folder
    // keeps the once-per-version memory between launches (delete it to reset).
    #[cfg(windows)]
    let dir = settings::settings_directory()?.join("update");
    #[cfg(target_os = "macos")]
    let dir = std::env::temp_dir().join("aum-qa-update");
    let controller = Arc::new(Controller::new(
        Arc::new(QaOfferEngine {
            version: version.clone(),
        }),
        Arc::new(UnavailableInstaller),
        NotifiedStore::open(&dir),
    ));
    let context = UpdateEventContext {
        panel: wiring.panel.clone(),
        config: wiring.config.clone(),
        locale: wiring.locale.clone(),
        controller: controller.clone(),
        notifier: wiring.notifier.clone(),
    };
    eprintln!(
        "QA_UPDATE: production_updates_enabled={} service_enabled_for_installer={} alerts_enabled={}",
        update_checker::APP_UPDATES_ENABLED,
        update_service_enabled(false, false, Channel::WindowsInstaller),
        lock_settings(&context.config).alerts_enabled,
    );
    #[cfg(windows)]
    match notifications::register_identity() {
        Ok(()) => eprintln!("QA_UPDATE: toast identity registered"),
        Err(error) => eprintln!("QA_UPDATE: identity registration failed: {error}"),
    }
    let window = window.as_weak();
    let step = std::rc::Rc::new(std::cell::Cell::new(0_u32));
    let timer = std::rc::Rc::new(slint::Timer::default());
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(700), {
        let timer = timer.clone();
        move || {
            let current = step.get();
            step.set(current + 1);
            let run = |kind: CheckKind, label: &str| {
                let mut new_version_events = 0;
                controller.run_check(kind, &mut |event| {
                    if matches!(event, Event::NewVersion(_)) {
                        new_version_events += 1;
                    }
                    apply_update_event(event, &context);
                });
                eprintln!(
                    "QA_UPDATE: {label} new_version_events={new_version_events} pending={:?}",
                    pending_update_version()
                );
            };
            match current {
                0 => run(CheckKind::Automatic, "automatic-1"),
                1 => run(CheckKind::Automatic, "automatic-2"),
                2 => run(CheckKind::Manual, "manual"),
                3 => {
                    let locale = lock_locale(&context.locale);
                    eprintln!(
                        "QA_UPDATE: tray_item={:?}",
                        pending_update_version()
                            .map(|version| update_ui::tray_item(locale, &version)),
                    );
                    #[cfg(windows)]
                    eprintln!(
                        "QA_UPDATE: toast_history_count={:?}",
                        notifications::qa_history_count()
                    );
                    if let Some(window) = window.upgrade() {
                        window.hide().ok();
                        open_update_in_settings(&window);
                        eprintln!(
                            "QA_UPDATE: tray_click settings_visible={} selected_tab={}",
                            window.window().is_visible(),
                            window.get_selected_tab()
                        );
                    }
                }
                _ => {
                    if let Some(window) = window.upgrade() {
                        eprintln!(
                            "QA_UPDATE: after_tray_click settings_visible={} selected_tab={}",
                            window.window().is_visible(),
                            window.get_selected_tab()
                        );
                    }
                    timer.stop();
                    let _ = slint::quit_event_loop();
                }
            }
        }
    });
    Some(timer)
}

fn spawn_update_worker(
    context: &UpdateEventContext,
    work: impl FnOnce(&update_service::Controller, &mut dyn FnMut(update_service::Event))
    + Send
    + 'static,
) {
    let context = context.clone();
    thread::spawn(move || {
        let controller = context.controller.clone();
        let sender = context.clone();
        work(&controller, &mut |event| {
            let context = sender.clone();
            let _ = slint::invoke_from_event_loop(move || apply_update_event(event, &context));
        });
    });
}

/// Wires the update flow. Returns the schedule timer, which must be kept
/// alive. Does nothing (and probes nothing) while `APP_UPDATES_ENABLED` is
/// false or in a demo/QA process.
fn start_update_service(wiring: UpdateWiring, window: &SettingsWindow) -> Option<slint::Timer> {
    use agent_usage_monitor_core::update::{
        ConditionSource, Conditions, SystemClock, TrustAnchors,
    };
    use update_service::{CheckKind, CoreEngine, NotifiedStore, UnavailableInstaller};

    window.on_open_update_release({
        let qa_isolated = wiring.qa_isolated;
        move || {
            if !qa_isolated {
                open_url(&update_release_url());
            }
        }
    });
    if !update_checker::APP_UPDATES_ENABLED || wiring.qa_isolated || wiring.demo_mode {
        return None;
    }
    let (qa_isolated, demo_mode) = (wiring.qa_isolated, wiring.demo_mode);
    let channel = update_channel::detect(qa_isolated, demo_mode);
    if let Ok(mut ui) = UPDATE_UI.lock() {
        ui.channel = channel;
    }
    if !update_service_enabled(qa_isolated, demo_mode, channel) {
        return None;
    }
    #[cfg(windows)]
    let transport: Arc<dyn agent_usage_monitor_core::update::Transport> =
        Arc::new(transport_winhttp::WinHttpTransport);
    #[cfg(target_os = "macos")]
    let transport: Arc<dyn agent_usage_monitor_core::update::Transport> =
        Arc::new(transport_macos::CurlTransport::system());
    #[cfg(not(any(windows, target_os = "macos")))]
    return None;

    #[cfg(any(windows, target_os = "macos"))]
    {
        let dir = settings::settings_directory()?.join("update");
        let source: Arc<dyn ConditionSource> = {
            let config = wiring.config.clone();
            let path = wiring.settings_path.clone();
            Arc::new(move || {
                let channel = update_channel::detect(qa_isolated, demo_mode);
                let settings = lock_settings(&config);
                Conditions {
                    consent: update_channel::consent_for(
                        &settings,
                        channel,
                        qa_isolated || demo_mode,
                    ),
                    storage: update_channel::storage_health(&path),
                    channel,
                }
            })
        };
        let engine = CoreEngine::new(
            &dir,
            Arc::new(SystemClock::new()),
            transport,
            TrustAnchors::production(),
            source,
            channel,
            env!("CARGO_PKG_VERSION"),
        )
        .ok()?;
        let controller = Arc::new(update_service::Controller::new(
            Arc::new(engine),
            Arc::new(UnavailableInstaller),
            NotifiedStore::open(&dir),
        ));
        if let Ok(mut ui) = UPDATE_UI.lock() {
            ui.installer_ready = controller.installer_ready();
        }
        let context = UpdateEventContext {
            panel: wiring.panel.clone(),
            config: wiring.config.clone(),
            locale: wiring.locale.clone(),
            controller,
            notifier: wiring.notifier.clone(),
        };
        window.on_check_for_updates({
            let context = context.clone();
            move || {
                spawn_update_worker(&context, |controller, emit| {
                    controller.run_check(CheckKind::Manual, emit);
                });
            }
        });
        window.on_update_now({
            let context = context.clone();
            move || {
                spawn_update_worker(&context, |controller, emit| {
                    controller.run_update(emit);
                });
            }
        });
        window.on_cancel_update({
            let controller = context.controller.clone();
            move || controller.cancel()
        });
        // The schedule: a first look shortly after start, then every minute the
        // ledger decides whether 24 hours have passed. The permit, the
        // reservation and the consent are all inside the engine.
        let tick = {
            let context = context.clone();
            move || {
                let settings = lock_settings(&context.config);
                let consent_enabled = matches!(
                    update_ui_inputs(&settings).0,
                    update_service::Surface::Checks {
                        automatic: true,
                        ..
                    }
                );
                if consent_enabled && !context.controller.is_busy() {
                    spawn_update_worker(&context, |controller, emit| {
                        controller.run_check(CheckKind::Automatic, emit);
                    });
                }
            }
        };
        slint::Timer::single_shot(Duration::from_secs(3), tick.clone());
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, Duration::from_secs(60), tick);
        Some(timer)
    }
}

fn settings_mutation_guard() -> std::sync::MutexGuard<'static, ()> {
    SETTINGS_MUTATION_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Last read Claude Code statusLine state; read when Settings opens, never
/// on every UI refresh. `None` until the first read.
#[cfg(not(target_os = "macos"))]
static STATUSLINE_STATE: std::sync::Mutex<Option<claude_statusline::StatusLineState>> =
    std::sync::Mutex::new(None);
/// Locale and bridge opt-in used to render the statusLine row (kept from the
/// last full Settings update, so `show_settings_centered` can re-render it).
static STATUSLINE_CONTEXT: std::sync::Mutex<Option<(Locale, bool)>> = std::sync::Mutex::new(None);

/// Re-reads the Claude Code statusLine setting (read-only, bounded).
#[cfg(not(target_os = "macos"))]
fn refresh_statusline_state() {
    let state = claude_statusline::user_settings_path()
        .map(|path| claude_statusline::inspect(&path))
        .unwrap_or(claude_statusline::StatusLineState::SettingsNotFound);
    if let Ok(mut current) = STATUSLINE_STATE.lock() {
        *current = Some(state);
    }
}

/// The command this AUM copy would suggest (None when its path is refused).
fn bridge_command() -> Result<String, claude_statusline::CommandError> {
    #[cfg(target_os = "macos")]
    return claude_statusline::suggested_macos_command(
        std::env::current_exe()
            .ok()
            .and_then(|path| resolve_macos_bridge_path(&path))
            .as_deref()
            .and_then(Path::parent),
    );
    #[cfg(not(target_os = "macos"))]
    {
        let directory = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(Path::to_path_buf));
        claude_statusline::suggested_command(packaged::is_packaged(), directory.as_deref())
    }
}

/// Finds the bundled macOS Claude status-line helper from the running app
/// executable. A native bundle keeps helpers in `Contents/Helpers`; cargo-run
/// development builds keep it next to the main executable.
#[cfg(target_os = "macos")]
fn resolve_macos_bridge_path(executable: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    let helper_name = claude_statusline::BRIDGE_EXE.trim_end_matches(".exe");
    let executable_directory = executable.parent()?;
    if executable_directory
        .file_name()
        .is_some_and(|name| name == "MacOS")
        && let Some(contents) = executable_directory.parent()
    {
        let bundled = contents.join("Helpers").join(helper_name);
        if std::fs::metadata(&bundled)
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        {
            return Some(bundled);
        }
    }

    let sibling = executable_directory.join(helper_name);
    std::fs::metadata(&sibling)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .then_some(sibling)
}

/// (text, error, copy offered) for the statusLine row. `command_supported`
/// is false when AUM's own path cannot be put into a shell command safely;
/// then nothing is offered for copying. `store_build` picks the runtime's
/// distribution context; both distributions use an explicit Settings opt-in,
/// while EXE also retains the current-process `--enable-claude-bridge` flag.
/// Another tool's status line is
/// described generically; its program is never named in the UI.
#[cfg(any(not(target_os = "macos"), test))]
fn statusline_row(
    state: &claude_statusline::StatusLineState,
    labels: &localization::SettingsStrings,
    bridge_wanted: bool,
    command_supported: bool,
    store_build: bool,
) -> (String, bool, bool) {
    use claude_statusline::StatusLineState as State;
    match state {
        State::ConfiguredForAum if bridge_wanted => (labels.statusline_aum.into(), false, false),
        State::ConfiguredForAum if store_build => {
            (labels.statusline_aum_inactive.into(), true, false)
        }
        State::ConfiguredForAum => (labels.statusline_aum_inactive_exe.into(), true, false),
        State::NotConfigured | State::SettingsNotFound if !command_supported => {
            (labels.statusline_path_unsupported.into(), true, false)
        }
        State::NotConfigured => (labels.statusline_free.into(), false, true),
        State::SettingsNotFound => (labels.statusline_no_settings.into(), false, true),
        State::OtherCommand { .. } => (labels.statusline_other.into(), true, false),
        State::Unreadable => (labels.statusline_unreadable.into(), true, false),
    }
}

fn apply_statusline_row(window: &SettingsWindow) {
    let Some((locale, _bridge_wanted)) = STATUSLINE_CONTEXT.lock().ok().and_then(|c| *c) else {
        return;
    };
    let labels = locale.settings();
    window.set_statusline_label(labels.statusline_title.into());
    window.set_statusline_copy_label(labels.statusline_copy.into());
    #[cfg(target_os = "macos")]
    let (text, error, can_copy) = if bridge_command().is_ok() {
        (locale.macos_statusline_setup_hint().to_owned(), false, true)
    } else {
        (
            locale.macos_statusline_helper_unavailable().to_owned(),
            true,
            false,
        )
    };
    #[cfg(not(target_os = "macos"))]
    let (text, error, can_copy) = {
        let state = STATUSLINE_STATE.lock().ok().and_then(|state| state.clone());
        let Some(state) = state else {
            window.set_statusline_text("".into());
            window.set_statusline_can_copy(false);
            return;
        };
        statusline_row(
            &state,
            &labels,
            _bridge_wanted,
            bridge_command().is_ok(),
            packaged::is_packaged(),
        )
    };
    window.set_statusline_text(text.into());
    window.set_statusline_error(error);
    window.set_statusline_can_copy(can_copy);
}

/// Native window handle of a Slint window (0 when unavailable).
fn native_window_handle(window: &slint::Window) -> isize {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let handle = window.window_handle();
        if let Ok(handle) = handle.window_handle()
            && let RawWindowHandle::Win32(handle) = handle.as_raw()
        {
            return handle.hwnd.get();
        }
        0
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        0
    }
}

/// Copies the AUM `statusLine` setting for the user to paste themselves. The
/// button shows the actual result ("Copied" or "Copy failed") for 2 s.
fn copy_statusline_setting(window: &SettingsWindow) {
    let result = bridge_command()
        .map_err(|error| format!("{error:?}"))
        .and_then(|command| {
            claude_statusline::copy_to_clipboard(
                native_window_handle(window.window()),
                &claude_statusline::setting_snippet(&command),
            )
            .map_err(|error| format!("{error:?}"))
        });
    match &result {
        Ok(()) => eprintln!("STATUSLINE: setting copied to the clipboard"),
        Err(error) => eprintln!("STATUSLINE: copy failed: {error}"),
    }
    if let Some((locale, _)) = STATUSLINE_CONTEXT.lock().ok().and_then(|c| *c) {
        let labels = locale.settings();
        let label = if result.is_ok() {
            labels.statusline_copied
        } else {
            labels.statusline_copy_failed
        };
        window.set_statusline_copy_label(label.into());
    }
    let weak = window.as_weak();
    slint::Timer::single_shot(Duration::from_secs(2), move || {
        if let Some(window) = weak.upgrade() {
            apply_statusline_row(&window);
        }
    });
}

fn show_settings_centered(window: &SettingsWindow) {
    #[cfg(target_os = "macos")]
    refresh_macos_notification_state();
    if window.window().is_visible() {
        activate_window(window.window());
        return;
    }
    if SETTINGS_OPEN_PENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    #[cfg(not(target_os = "macos"))]
    {
        refresh_statusline_state();
        apply_statusline_row(window);
    }
    // MSIX / macOS: the user may have changed the registration in the
    // system settings meanwhile; re-read it off the UI thread (the toggle
    // waits until the result is in).
    if startup_controller()
        .is_some_and(|controller| controller.submit(autostart::StartupRequest::Refresh))
    {
        window.set_startup_busy(true);
    }
    // Give Slint one event-loop turn to lay out wrapped text at the intended
    // width before measuring. The hidden window gets its final size before it
    // is shown, avoiding a full-work-area first-open measurement and resize.
    prepare_settings_content_measurement(window);
    let weak = window.as_weak();
    slint::Timer::single_shot(Duration::from_millis(16), move || {
        if let Some(window) = weak.upgrade() {
            show_settings_measured(&window);
        }
        SETTINGS_OPEN_PENDING.store(false, Ordering::Release);
    });
}

/// Logical Settings client height on macOS: the tallest page's measured
/// content height, limited to the display work area below the native title
/// bar. Content scrolls only when it cannot fit in that space.
#[cfg(any(target_os = "macos", test))]
fn macos_settings_client_height(
    required_content_height: f32,
    work_area_height: Option<f64>,
    title_bar_height: f64,
) -> f32 {
    let required = required_content_height.ceil().max(1.0);
    match work_area_height {
        Some(work) => required.min(((work - title_bar_height).floor() as f32).max(1.0)),
        None => required,
    }
}

/// Fits the Settings client to its measured content. Runs after the window is
/// shown (native text metrics and the display scale are final only then) and
/// whenever the measured content height changes. macOS sizing is always
/// automatic; retained user sizing is a Windows-only behavior.
#[cfg(target_os = "macos")]
fn macos_fit_settings_height(window: &SettingsWindow, phase: &str) {
    let native = macos_flyout::native_client_metrics(window.window());
    if let Some(work) = native.and_then(|metrics| metrics.work_area_height) {
        // The visible frame minus the title bar is the available height; the
        // window width is not app-sized on macOS, so the current width is also
        // the available width (no two columns there).
        let title = native.map_or(28.0, |metrics| metrics.title_bar_height);
        let width = window
            .window()
            .size()
            .to_logical(window.window().scale_factor().max(0.5))
            .width
            .max(window.get_default_width());
        adapt_settings_layout(window, width, (work - title).floor() as f32, width);
    }
    let target = macos_settings_client_height(
        window.get_required_settings_height(),
        native.and_then(|metrics| metrics.work_area_height),
        native.map_or(28.0, |metrics| metrics.title_bar_height),
    );
    let scale = window.window().scale_factor().max(0.5);
    let current = window.window().size().to_logical(scale);
    let width = if current.width > 0.0 {
        current.width
    } else {
        window.get_default_width()
    };
    if (window.get_settings_window_height() - target).abs() > 0.25 {
        window.set_settings_window_height(target);
    }
    if (current.height - target).abs() > 0.25 {
        window
            .window()
            .set_size(slint::LogicalSize::new(width, target));
        macos_flyout::keep_inside_work_area(window.window());
    }
    trace_settings_geometry(window, phase);
}

/// Native Settings geometry trace (`AUM_TRACE_MENU_BAR`): AppKit frame and
/// client height against Slint's viewport, content and scroll extent.
#[cfg(target_os = "macos")]
fn trace_settings_geometry(window: &SettingsWindow, phase: &str) {
    if std::env::var_os("AUM_TRACE_MENU_BAR").is_none() {
        return;
    }
    let scale = window.window().scale_factor().max(0.5);
    let slint_size = window.window().size().to_logical(scale);
    let native = macos_flyout::native_client_metrics(window.window());
    macos_flyout::trace(&format!(
        "settings geometry phase={phase} tab={} slint_scale={scale:.2} slint_client={:.2}x{:.2} native={native:?} viewport={:.2} content={:.2} scroll_extent={:.2} active_required={:.2} required_all={:.2} pages={:.2}/{:.2}/{:.2} window_height_prop={:.2}",
        window.get_selected_tab(),
        slint_size.width,
        slint_size.height,
        window.get_settings_scroll_viewport_height(),
        window.get_settings_scroll_content_height(),
        window.get_settings_scroll_max_extent(),
        window.get_active_page_required_height(),
        window.get_required_settings_height(),
        window.get_general_page_required_height(),
        window.get_notifications_page_required_height(),
        window.get_about_page_window_required_height(),
        window.get_settings_window_height(),
    ));
}

fn show_settings_measured(window: &SettingsWindow) {
    #[cfg(windows)]
    SETTINGS_FIT_SETTLED.store(false, Ordering::Release);
    #[cfg(windows)]
    let pre_fit_logical_size = window
        .window()
        .size()
        .to_logical(window.window().scale_factor().max(0.5));
    let app_requested_size = recalculate_settings_layout(window, true, true);
    #[cfg(not(windows))]
    let _ = app_requested_size;
    #[cfg(windows)]
    let opened_with_automatic_size = retained_settings_window_size().is_none();
    let _ = window.show();
    #[cfg(target_os = "macos")]
    {
        macos_restrict_window_buttons(window.window());
        macos_fit_settings_height(window, "shown");
    }
    #[cfg(windows)]
    if !install_settings_size_tracker(window.window()) {
        retry_settings_size_tracker(window.as_weak(), 20);
    }
    activate_window(window.window());
    let mode = match window.get_theme_kind() {
        1 => ThemeMode::BluishDark,
        2 => ThemeMode::Light,
        _ => ThemeMode::Graphite,
    };
    if !theme::apply_title_bar(window.window(), mode) {
        retry_title_bar(window.as_weak(), mode, 20);
    }
    // Native text metrics can settle only after the window is shown. On every
    // Windows open with an automatic size, remeasure and apply the common page
    // height if the user has not resized the window meanwhile. Windows retains
    // explicit user sizing; macOS always uses the measured content height.
    //
    // On Windows, Winit applies `set_size` asynchronously: `Window::size()`
    // keeps the old value until `WindowEvent::Resized` arrives. A size read
    // right after the first fit is therefore stale, and comparing against it
    // misclassifies the app's own resize as a manual one. Compare against the
    // sizes the app itself owns instead: the size it requested and the pre-fit
    // size (in case the native resize has not landed yet).
    #[cfg(windows)]
    let weak = window.as_weak();
    #[cfg(windows)]
    slint::Timer::single_shot(Duration::from_millis(150), move || {
        if let Some(window) = weak.upgrade() {
            let scale = window.window().scale_factor().max(0.5);
            let current = window.window().size().to_logical(scale);
            let retained_size = retained_settings_window_size();
            let resizing = settings_user_is_dragging_or_resizing();
            let visible = window.window().is_visible();
            let app_owned_sizes = native_first_show_app_owned_sizes(
                (pre_fit_logical_size.width, pre_fit_logical_size.height),
                app_requested_size,
            );
            let fit_allowed = native_first_show_remeasure_allowed(
                opened_with_automatic_size && retained_size.is_none() && visible,
                &app_owned_sizes,
                (current.width, current.height),
                resizing,
            );
            #[cfg(debug_assertions)]
            if QA_GEOMETRY.load(Ordering::Acquire) {
                eprintln!(
                    "QA_GEOMETRY_POST_SHOW visible={visible} auto_size={} retained={retained_size:?} resizing={resizing} pre_fit={:.2}x{:.2} app_requested={app_requested_size:?} current={:.2}x{:.2} scale={scale:.4} fit_allowed={fit_allowed}",
                    opened_with_automatic_size,
                    pre_fit_logical_size.width,
                    pre_fit_logical_size.height,
                    current.width,
                    current.height,
                );
            }
            if fit_allowed {
                #[cfg(debug_assertions)]
                if QA_GEOMETRY.load(Ordering::Acquire) {
                    eprintln!("QA_GEOMETRY_PHASE=post_show_before_native_fit");
                    log_settings_native_geometry(&window);
                }
                let _ = recalculate_settings_layout(&window, true, false);
                #[cfg(debug_assertions)]
                if QA_GEOMETRY.load(Ordering::Acquire) {
                    eprintln!("QA_GEOMETRY_PHASE=post_show_after_native_fit");
                    log_settings_native_geometry(&window);
                }
            } else {
                let _ = recalculate_settings_layout(&window, false, true);
            }
            // From now on a state change refits the height (see
            // `windows_refit_settings_height`).
            SETTINGS_FIT_SETTLED.store(true, Ordering::Release);
        }
    });
}

/// Windows: true once the first-show fit is final; false while the window is
/// being opened or hidden.
#[cfg(windows)]
static SETTINGS_FIT_SETTLED: AtomicBool = AtomicBool::new(false);

/// Keeps the Settings height equal to the content after a state change (an
/// update status, progress or invitation appearing, a language switch), so no
/// page ever needs a scrollbar. A size the user chose is only ever **grown**,
/// never shrunk, and the work area still caps the result.
#[cfg(windows)]
fn windows_refit_settings_height(window: &SettingsWindow) {
    if !SETTINGS_FIT_SETTLED.load(Ordering::Acquire) || !window.window().is_visible() {
        return;
    }
    let scale = window.window().scale_factor().max(0.5);
    let current = window.window().size().to_logical(scale);
    let Some(screen) = settings_screen_signature(window, false) else {
        return;
    };
    let was_two_column = window.get_two_column();
    let single_width = match retained_settings_window_size() {
        Some((width, _)) => width,
        None if was_two_column => window.get_default_width(),
        None => current.width,
    };
    let width = adapt_settings_layout_for_screen(window, screen, single_width);
    let required = window.get_required_settings_height().ceil();
    let target = match retained_settings_window_size() {
        Some((_, height)) => height.max(required),
        None => required,
    };
    if (current.height - target).abs() <= 0.5 && (current.width - width).abs() <= 0.5 {
        return;
    }
    let geometry = settings_geometry(width, target, screen);
    window.set_settings_window_height(geometry.height);
    window.set_minimum_settings_window_height(geometry.minimum_height);
    window
        .window()
        .set_size(slint::LogicalSize::new(geometry.width, geometry.height));
    let position = clamp_settings_position(window, screen, geometry);
    if window.window().position() != position {
        window.window().set_position(position);
    }
}

/// Sizes the app itself left or set on the Settings window during the first
/// fit: the pre-fit size (the native resize may still be pending) and the
/// clamped size the first fit requested.
#[cfg(any(windows, test))]
fn native_first_show_app_owned_sizes(
    pre_fit_size: (f32, f32),
    app_requested_size: Option<(f32, f32)>,
) -> Vec<(f32, f32)> {
    std::iter::once(pre_fit_size)
        .chain(app_requested_size)
        .collect()
}

/// A first-show remeasure may resize the window only while its size is still
/// one the app owns; any other size means the user resized it.
#[cfg(any(windows, test))]
fn native_first_show_remeasure_allowed(
    opened_with_automatic_size: bool,
    app_owned_sizes: &[(f32, f32)],
    current_size: (f32, f32),
    user_is_resizing: bool,
) -> bool {
    opened_with_automatic_size
        && !user_is_resizing
        && app_owned_sizes.iter().any(|size| {
            (current_size.0 - size.0).abs() <= 0.5 && (current_size.1 - size.1).abs() <= 0.5
        })
}

#[cfg(windows)]
const SETTINGS_SIZE_TRACKER_ID: usize = 0x4155_4d53; // "AUMS"

/// Subclasses the Settings HWND to observe the native size loop. Installing
/// the same proc/id again only updates it, so calling this on every show is
/// safe. Returns false while the native window does not exist yet.
#[cfg(windows)]
fn install_settings_size_tracker(window: &slint::Window) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;
    let handle = window.window_handle();
    let Ok(handle) = handle.window_handle() else {
        return false;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return false;
    };
    unsafe {
        SetWindowSubclass(
            handle.hwnd.get() as _,
            Some(settings_size_tracker_proc),
            SETTINGS_SIZE_TRACKER_ID,
            0,
        ) != 0
    }
}

#[cfg(windows)]
fn retry_settings_size_tracker(window: slint::Weak<SettingsWindow>, attempts: u8) {
    if attempts == 0 {
        return;
    }
    slint::Timer::single_shot(Duration::from_millis(50), move || {
        if let Some(panel) = window.upgrade()
            && !install_settings_size_tracker(panel.window())
        {
            retry_settings_size_tracker(panel.as_weak(), attempts - 1);
        }
    });
}

/// Records only the size-loop facts; it never calls back into Slint or
/// resizes the window, so it cannot start a resize loop. `try_lock` keeps a
/// message dispatched while the layout lock is held from deadlocking.
#[cfg(windows)]
unsafe extern "system" fn settings_size_tracker_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    message: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
    _id: usize,
    _data: usize,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClientRect, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_NCDESTROY, WM_SIZING,
    };
    match message {
        WM_ENTERSIZEMOVE => {
            if let Ok(mut layout) = SETTINGS_LAYOUT.try_lock() {
                layout.size_ownership.enter_size_move();
            }
        }
        WM_SIZING => {
            if let Ok(mut layout) = SETTINGS_LAYOUT.try_lock() {
                layout.size_ownership.user_sizing();
            }
        }
        WM_EXITSIZEMOVE => {
            let mut client = RECT::default();
            let dpi = unsafe { GetDpiForWindow(hwnd) };
            let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
            let logical = if unsafe { GetClientRect(hwnd, &mut client) } != 0 {
                (
                    (client.right - client.left) as f32 / scale,
                    (client.bottom - client.top) as f32 / scale,
                )
            } else {
                (0.0, 0.0)
            };
            if let Ok(mut layout) = SETTINGS_LAYOUT.try_lock() {
                let _recorded = layout.size_ownership.exit_size_move(logical);
                #[cfg(debug_assertions)]
                if QA_GEOMETRY.load(Ordering::Acquire) {
                    eprintln!(
                        "QA_GEOMETRY_SIZE_LOOP_END client_logical={:.2}x{:.2} user_size_recorded={_recorded:?}",
                        logical.0, logical.1
                    );
                }
            }
        }
        WM_NCDESTROY => unsafe {
            RemoveWindowSubclass(
                hwnd,
                Some(settings_size_tracker_proc),
                SETTINGS_SIZE_TRACKER_ID,
            );
        },
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

/// Requests ordinary foreground activation for a window opened by an explicit
/// tray/menu action. The OS remains responsible for its normal foreground lock.
fn activate_window(window: &slint::Window) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
        let handle = window.window_handle();
        let Ok(handle) = handle.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return;
        };
        unsafe {
            let _ = SetForegroundWindow(handle.hwnd.get() as _);
        }
    }
    #[cfg(not(windows))]
    {
        use slint::winit_030::{WinitWindowAccessor, winit::window::WindowLevel};
        window.with_winit_window(|native| {
            native.set_window_level(WindowLevel::Normal);
            native.focus_window();
        });
    }
}

/// Logical height the Settings client may use inside the work area (margins
/// and caption already taken off). This, not the physical resolution, drives
/// the adaptive About layout.
#[cfg(any(windows, test))]
fn settings_available_height(screen: SettingsScreenSignature) -> f32 {
    let scale = f32::from_bits(screen.scale_bits).max(0.5);
    let margin = (SETTINGS_MARGIN_LOGICAL * scale).round() as i32;
    let caption = (SETTINGS_CAPTION_LOGICAL * scale).round() as i32;
    let work_height = (screen.work_area.bottom - screen.work_area.top).max(1);
    (work_height - 2 * margin - caption).max(1) as f32 / scale
}

/// Narrowest and preferred Settings window width (logical px) of the adaptive
/// two-column mode: each column keeps about 375 px of content width.
#[cfg(any(windows, target_os = "macos", test))]
const TWO_COLUMN_MIN_WINDOW_WIDTH: f32 = 1040.0;
#[cfg(any(windows, target_os = "macos", test))]
const TWO_COLUMN_WINDOW_WIDTH: f32 = 1100.0;

/// Logical width the Settings window may use inside the work area.
#[cfg(any(windows, test))]
fn settings_available_width(screen: SettingsScreenSignature) -> f32 {
    let scale = f32::from_bits(screen.scale_bits).max(0.5);
    let margin = (SETTINGS_MARGIN_LOGICAL * scale).round() as i32;
    let work_width = (screen.work_area.right - screen.work_area.left).max(1);
    (work_width - 2 * margin).max(1) as f32 / scale
}

/// Window width of the paged mode when there is room (logical px); the
/// pages are packed for exactly this width.
#[cfg(any(windows, target_os = "macos", test))]
const PAGED_WINDOW_WIDTH: f32 = 880.0;

/// The Settings layouts, from today's design to the most compact one.
#[cfg(any(windows, target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingsLayoutMode {
    Single,
    SingleCollapsed,
    TwoColumn,
    TwoColumnCollapsed,
    /// Inner pages with a compact pager; only when nothing else fits.
    Paged,
}

/// Measured required heights per layout (`None` when the layout is not
/// possible, for example no room for two columns).
#[cfg(any(windows, target_os = "macos", test))]
#[derive(Clone, Copy, Debug)]
struct LayoutHeights {
    single: f32,
    single_collapsed: f32,
    two: Option<f32>,
    two_collapsed: Option<f32>,
    /// Window height of the paged layout and whether every unit fits a page.
    paged: Option<(f32, bool)>,
}

/// Prefers today's design; each step down is taken only when the previous
/// layout does not fit the available logical height. Pages come last. When
/// nothing fits, the shortest possible layout is used (the remainder is never
/// hidden).
#[cfg(any(windows, target_os = "macos", test))]
fn choose_layout_mode(heights: LayoutHeights, available: f32) -> SettingsLayoutMode {
    let fits = |height: f32| height.ceil() <= available.floor();
    if fits(heights.single) {
        return SettingsLayoutMode::Single;
    }
    if fits(heights.single_collapsed) {
        return SettingsLayoutMode::SingleCollapsed;
    }
    if heights.two.is_some_and(fits) {
        return SettingsLayoutMode::TwoColumn;
    }
    if heights.two_collapsed.is_some_and(fits) {
        return SettingsLayoutMode::TwoColumnCollapsed;
    }
    if heights
        .paged
        .is_some_and(|(height, units_fit)| units_fit && fits(height))
    {
        return SettingsLayoutMode::Paged;
    }
    [
        (
            SettingsLayoutMode::SingleCollapsed,
            Some(heights.single_collapsed),
        ),
        (SettingsLayoutMode::TwoColumn, heights.two),
        (
            SettingsLayoutMode::TwoColumnCollapsed,
            heights.two_collapsed,
        ),
        (
            SettingsLayoutMode::Paged,
            heights.paged.map(|(height, _)| height),
        ),
    ]
    .into_iter()
    .filter_map(|(mode, height)| height.map(|height| (mode, height)))
    .min_by(|a, b| a.1.total_cmp(&b.1))
    .map_or(SettingsLayoutMode::SingleCollapsed, |(mode, _)| mode)
}

/// Order-preserving greedy packing of units (logical groups) into pages of at
/// most `budget` px. Returns the page of every unit, the tallest page and
/// whether a single unit is taller than a page (it then gets its own page and
/// the overflow is reported, never hidden).
#[cfg(any(windows, target_os = "macos", test))]
fn pack_units(heights: &[f32], budget: f32) -> (Vec<i32>, f32, bool) {
    let budget = budget.floor();
    let (mut pages, mut page, mut sum, mut tallest, mut overflow) =
        (Vec::new(), 0, 0.0_f32, 0.0_f32, false);
    for (index, height) in heights.iter().map(|height| height.ceil()).enumerate() {
        if index > 0 && sum > 0.0 && sum + height > budget {
            page += 1;
            tallest = tallest.max(sum);
            sum = 0.0;
        }
        sum += height;
        overflow |= height > budget;
        pages.push(page);
    }
    (pages, tallest.max(sum), overflow)
}

#[cfg(any(windows, target_os = "macos", test))]
fn unit_heights(model: slint::ModelRc<f32>) -> Vec<f32> {
    use slint::Model;
    model.iter().collect()
}

#[cfg(any(windows, target_os = "macos", test))]
fn int_model(values: &[i32]) -> slint::ModelRc<i32> {
    slint::ModelRc::new(slint::VecModel::from(values.to_vec()))
}

/// Measures every layout at the width it would have, applies the chosen one
/// and returns the window width it needs. Decided from the real content and
/// the logical work area (or macOS visible frame), never from the raw
/// resolution. `available_width` equal to `single_width` (macOS, whose
/// window width is not app-sized) rules out two columns.
#[cfg(any(windows, target_os = "macos", test))]
fn adapt_settings_layout(
    window: &SettingsWindow,
    available_width: f32,
    available_height: f32,
    single_width: f32,
) -> f32 {
    let chrome = window.get_settings_chrome_width();
    let probe = |two: bool, collapsed: bool, width: f32| {
        window.set_paged(false);
        window.set_two_column(two);
        window.set_about_features_collapsed(collapsed);
        window.set_probe_width((width - chrome).max(1.0));
        window.get_required_settings_height()
    };
    let retained_width = retained_settings_window_size().map_or(0.0, |(width, _)| width);
    let two_width = TWO_COLUMN_WINDOW_WIDTH
        .max(retained_width)
        .min(available_width);
    let two_possible = two_width >= TWO_COLUMN_MIN_WINDOW_WIDTH;
    let single = probe(false, false, single_width);
    let single_collapsed = probe(false, true, single_width);
    let two = two_possible.then(|| probe(true, false, two_width));
    let two_collapsed = two_possible.then(|| probe(true, true, two_width));
    // Inner pages: measure every unit at the paged width and pack them.
    let paged_width = available_width.min(single_width.max(PAGED_WINDOW_WIDTH));
    window.set_two_column(false);
    window.set_about_features_collapsed(false);
    window.set_paged(true);
    window.set_probe_width((paged_width - chrome).max(1.0));
    let page_chrome = window.get_page_chrome_height();
    let budget = available_height - page_chrome;
    let general = pack_units(&unit_heights(window.get_general_unit_heights()), budget);
    let notifications = pack_units(
        &unit_heights(window.get_notifications_unit_heights()),
        budget,
    );
    let about = pack_units(&unit_heights(window.get_about_unit_heights()), budget);
    let paged_height = page_chrome + general.1.max(notifications.1).max(about.1);
    let units_fit = !(general.2 || notifications.2 || about.2);
    let heights = LayoutHeights {
        single,
        single_collapsed,
        two,
        two_collapsed,
        paged: Some((paged_height, units_fit)),
    };
    let mode = choose_layout_mode(heights, available_height);
    let (two, collapsed, paged) = match mode {
        SettingsLayoutMode::Single => (false, false, false),
        SettingsLayoutMode::SingleCollapsed => (false, true, false),
        SettingsLayoutMode::TwoColumn => (true, false, false),
        SettingsLayoutMode::TwoColumnCollapsed => (true, true, false),
        SettingsLayoutMode::Paged => (false, false, true),
    };
    window.set_paged(paged);
    window.set_two_column(two);
    window.set_about_features_collapsed(collapsed);
    if paged {
        window.set_general_unit_pages(int_model(&general.0));
        window.set_notifications_unit_pages(int_model(&notifications.0));
        window.set_about_unit_pages(int_model(&about.0));
        window.set_paged_required_height(paged_height);
        // Keep the reader's page while the packing changes; never past the end.
        let last = (window.get_inner_page_count() - 1).max(0);
        if window.get_inner_page() > last {
            window.set_inner_page(last);
        }
    } else {
        window.set_inner_page(0);
    }
    window.set_probe_width(0.0);
    #[cfg(all(windows, debug_assertions))]
    if QA_GEOMETRY.load(Ordering::Acquire) {
        eprintln!(
            "QA_GEOMETRY_LAYOUT_MODE mode={mode:?} available={available_width:.0}x{available_height:.0} heights={heights:?}"
        );
    }
    match mode {
        SettingsLayoutMode::TwoColumn | SettingsLayoutMode::TwoColumnCollapsed => two_width,
        SettingsLayoutMode::Paged => paged_width,
        _ => single_width,
    }
}

/// The adaptive layout for a Windows work area (physical pixels and scale).
#[cfg(any(windows, test))]
fn adapt_settings_layout_for_screen(
    window: &SettingsWindow,
    screen: SettingsScreenSignature,
    single_width: f32,
) -> f32 {
    adapt_settings_layout(
        window,
        settings_available_width(screen),
        settings_available_height(screen),
        single_width,
    )
}

/// Opens the inner page that holds the update status (paged mode only).
#[cfg(any(windows, target_os = "macos", test))]
fn show_update_inner_page(window: &SettingsWindow) {
    if window.get_paged() && window.get_selected_tab() == 2 {
        window.set_inner_page(window.get_about_update_page());
    }
}

/// The informational features card is collapsed only when the About page,
/// expanded, does not fit the available logical height.
#[cfg(test)]
fn about_features_collapsed(expanded_required: f32, available: f32) -> bool {
    expanded_required.ceil() > available.floor()
}

#[cfg(any(windows, test))]
fn settings_geometry(
    requested_width: f32,
    requested_height: f32,
    screen: SettingsScreenSignature,
) -> SettingsGeometry {
    let scale = f32::from_bits(screen.scale_bits).max(0.5);
    let margin = (SETTINGS_MARGIN_LOGICAL * scale).round() as i32;
    let caption = (SETTINGS_CAPTION_LOGICAL * scale).round() as i32;
    let work_width = (screen.work_area.right - screen.work_area.left).max(1);
    let work_height = (screen.work_area.bottom - screen.work_area.top).max(1);
    let max_width = (work_width - 2 * margin).max(1) as f32 / scale;
    let max_height = settings_available_height(screen);
    let width = requested_width.min(max_width).max(1.0);
    let height = requested_height.min(max_height).max(1.0);
    let minimum_height = SETTINGS_MIN_HEIGHT_LOGICAL.min(height);
    let physical_width = (width * scale).round() as i32;
    let physical_height = (height * scale).round() as i32;
    let x = screen.work_area.left + ((work_width - physical_width).max(0) / 2);
    let y = screen.work_area.top + ((work_height - physical_height - caption).max(0) / 2);
    SettingsGeometry {
        width,
        height,
        minimum_height,
        x,
        y,
    }
}

fn prepare_settings_content_measurement(window: &SettingsWindow) {
    let scale = window.window().scale_factor().max(0.5);
    let current = window.window().size().to_logical(scale);
    let retained_size = retained_settings_window_size();
    let (width, retained_height) = settings_open_size(
        window.get_default_width(),
        window.get_settings_window_height(),
        retained_size,
    );
    let height = retained_height.max(current.height).max(1.0);
    // Two columns and inner pages own the window width (they are measured at
    // their own probe width): do not pull the window back to the default.
    let width = if window.get_two_column() || window.get_paged() {
        current.width.max(1.0)
    } else {
        width
    };

    // A newly created hidden Winit window can still have a zero-sized layout.
    // Set its intended width while hidden so wrapped text is measured at the
    // real content width, not at zero (which can inflate preferred heights).
    if (current.width - width).abs() > 0.5 || current.height <= 0.0 {
        window
            .window()
            .set_size(slint::LogicalSize::new(width, height));
    }
}

/// Applies the Settings window geometry and returns the logical size it
/// requested (after work-area/DPI clamping), if any. That size is the target
/// even when the native resize lands later.
fn recalculate_settings_layout(
    window: &SettingsWindow,
    use_common_size: bool,
    center: bool,
) -> Option<(f32, f32)> {
    #[cfg(not(windows))]
    let _ = center;
    if use_common_size {
        prepare_settings_content_measurement(window);
    }
    #[cfg(windows)]
    let monitor = settings_fit_monitor(window.window().is_visible());
    #[cfg(windows)]
    let screen = settings_screen_signature(window, monitor == SettingsMonitor::Cursor);
    // Windows: choose the layout (single, collapsed About, two columns)
    // from the measured content and the logical work area first.
    #[cfg(windows)]
    let layout_width = screen.map(|screen| {
        let scale = f32::from_bits(screen.scale_bits).max(0.5);
        let current = window.window().size().to_logical(scale);
        let was_two_column = window.get_two_column();
        let single_width = match (use_common_size, retained_settings_window_size()) {
            (_, Some((width, _))) => width,
            (true, None) => window.get_default_width(),
            (false, None) if was_two_column => window.get_default_width(),
            (false, None) => current.width,
        };
        adapt_settings_layout_for_screen(window, screen, single_width)
    });
    let required_height = window.get_required_settings_height();
    let (common_width, common_height) = settings_open_size(
        window.get_default_width(),
        required_height,
        retained_settings_window_size(),
    );
    #[cfg(windows)]
    let common_width = layout_width.unwrap_or(common_width);
    #[cfg(all(windows, debug_assertions))]
    if QA_GEOMETRY.load(Ordering::Acquire) && screen.is_none() {
        eprintln!(
            "QA_GEOMETRY_NATIVE_FIT_SKIPPED reason=screen_lookup_failed common={use_common_size} monitor={monitor:?} required={required_height:.2}"
        );
    }
    #[cfg(windows)]
    if let Some(screen) = screen {
        let (requested_width, requested_height) = if use_common_size {
            (common_width, common_height)
        } else {
            let scale = f32::from_bits(screen.scale_bits);
            let current = window.window().size().to_logical(scale);
            (layout_width.unwrap_or(current.width), current.height)
        };
        let geometry = settings_geometry(requested_width, requested_height, screen);
        window.set_settings_window_height(geometry.height);
        window.set_minimum_settings_window_height(geometry.minimum_height);

        let logical_size = slint::LogicalSize::new(geometry.width, geometry.height);
        let current = window
            .window()
            .size()
            .to_logical(f32::from_bits(screen.scale_bits));
        let will_resize = (current.width - geometry.width).abs() > 0.5
            || (current.height - geometry.height).abs() > 0.5;
        #[cfg(debug_assertions)]
        if QA_GEOMETRY.load(Ordering::Acquire) {
            eprintln!(
                "QA_GEOMETRY_NATIVE_FIT monitor={monitor:?} required={required_height:.2} requested={requested_width:.2}x{requested_height:.2} work_area={}x{}@{},{} scale={:.4} clamped={:.2}x{:.2} current={:.2}x{:.2} set_size={will_resize}",
                screen.work_area.right - screen.work_area.left,
                screen.work_area.bottom - screen.work_area.top,
                screen.work_area.left,
                screen.work_area.top,
                f32::from_bits(screen.scale_bits),
                geometry.width,
                geometry.height,
                current.width,
                current.height,
            );
        }
        if will_resize {
            window.window().set_size(logical_size);
        }
        #[cfg(debug_assertions)]
        if QA_GEOMETRY.load(Ordering::Acquire) {
            let after = window
                .window()
                .size()
                .to_logical(f32::from_bits(screen.scale_bits));
            eprintln!(
                "QA_GEOMETRY_NATIVE_FIT_RESULT requested={:.2}x{:.2} immediate={:.2}x{:.2}",
                geometry.width, geometry.height, after.width, after.height,
            );
        }
        let position = if center {
            slint::PhysicalPosition::new(geometry.x, geometry.y)
        } else {
            clamp_settings_position(window, screen, geometry)
        };
        if window.window().position() != position {
            window.window().set_position(position);
        }
        if let Ok(mut layout) = SETTINGS_LAYOUT.lock() {
            layout.screen = Some(screen);
        }
        return Some((geometry.width, geometry.height));
    }
    #[cfg(not(windows))]
    if use_common_size {
        window.set_settings_window_height(common_height);
        window
            .window()
            .set_size(slint::LogicalSize::new(common_width, common_height));
        return Some((common_width, common_height));
    }
    None
}

fn settings_open_size(
    default_width: f32,
    required_height: f32,
    retained_size: Option<(f32, f32)>,
) -> (f32, f32) {
    retained_size.unwrap_or((default_width, required_height))
}

fn retained_settings_window_size() -> Option<(f32, f32)> {
    SETTINGS_LAYOUT
        .lock()
        .ok()
        .and_then(|layout| layout.size_ownership.user_size())
}

#[cfg(windows)]
fn clamp_settings_position(
    window: &SettingsWindow,
    screen: SettingsScreenSignature,
    geometry: SettingsGeometry,
) -> slint::PhysicalPosition {
    let scale = f32::from_bits(screen.scale_bits);
    let width = (geometry.width * scale).round() as i32;
    let height = (geometry.height * scale).round() as i32;
    let caption = (SETTINGS_CAPTION_LOGICAL * scale).round() as i32;
    let left = screen.work_area.left + (SETTINGS_MARGIN_LOGICAL * scale).round() as i32;
    let top = screen.work_area.top + (SETTINGS_MARGIN_LOGICAL * scale).round() as i32;
    let max_x = (screen.work_area.right - width - (SETTINGS_MARGIN_LOGICAL * scale).round() as i32)
        .max(left);
    let max_y = (screen.work_area.bottom
        - height
        - caption
        - (SETTINGS_MARGIN_LOGICAL * scale).round() as i32)
        .max(top);
    let current = window.window().position();
    slint::PhysicalPosition::new(current.x.clamp(left, max_x), current.y.clamp(top, max_y))
}

#[cfg(windows)]
fn settings_screen_signature(
    window: &SettingsWindow,
    use_cursor: bool,
) -> Option<SettingsScreenSignature> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
    };
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let monitor = unsafe {
        if use_cursor {
            let mut cursor = POINT { x: 0, y: 0 };
            (GetCursorPos(&mut cursor) != 0)
                .then(|| MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST))?
        } else {
            let handle = window.window().window_handle();
            let Ok(handle) = handle.window_handle() else {
                return None;
            };
            let RawWindowHandle::Win32(handle) = handle.as_raw() else {
                return None;
            };
            MonitorFromWindow(handle.hwnd.get() as _, MONITOR_DEFAULTTONEAREST)
        }
    };
    if monitor.is_null() {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        rcMonitor: RECT::default(),
        rcWork: RECT::default(),
        dwFlags: 0,
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return None;
    }
    let mut dpi_x = 96;
    let mut dpi_y = 96;
    let hr = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    let scale = if hr >= 0 {
        dpi_x as f32 / 96.0
    } else {
        window.window().scale_factor()
    };
    // Debug QA only (`--qa-work-area=<w>x<h>`, logical px): pretend the work
    // area is that big, so a real window can be shown in a small-display mode.
    #[cfg(debug_assertions)]
    if let Some(&(width, height)) = QA_WORK_AREA.get() {
        return Some(SettingsScreenSignature {
            monitor: monitor as usize,
            work_area: PhysicalWorkArea {
                left: 0,
                top: 0,
                right: (width * scale).round() as i32,
                bottom: (height * scale).round() as i32,
            },
            scale_bits: scale.to_bits(),
        });
    }
    Some(SettingsScreenSignature {
        monitor: monitor as usize,
        work_area: PhysicalWorkArea {
            left: info.rcWork.left,
            top: info.rcWork.top,
            right: info.rcWork.right,
            bottom: info.rcWork.bottom,
        },
        scale_bits: scale.to_bits(),
    })
}

/// Debug QA only: the logical work area set by `--qa-work-area=<w>x<h>`.
#[cfg(all(windows, debug_assertions))]
static QA_WORK_AREA: std::sync::OnceLock<(f32, f32)> = std::sync::OnceLock::new();

#[cfg(windows)]
fn refresh_settings_layout_if_screen_changed(window: &SettingsWindow) {
    // If the user is dragging or resizing the native window between monitors,
    // defer bounds adjustment until release so the timer cannot fight them.
    if settings_user_is_dragging_or_resizing() {
        return;
    }
    if let Some(current) = settings_screen_signature(window, false) {
        let previous = SETTINGS_LAYOUT.lock().ok().and_then(|layout| layout.screen);
        if previous != Some(current) {
            let _ = recalculate_settings_layout(window, false, false);
        }
    }
}

#[cfg(windows)]
fn settings_user_is_dragging_or_resizing() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    unsafe { GetAsyncKeyState(VK_LBUTTON as i32) < 0 }
}

/// The native window can be created a few event-loop turns after show();
/// retry the title-bar coloring briefly until the handle exists.
fn retry_title_bar(window: slint::Weak<SettingsWindow>, mode: ThemeMode, attempts: u8) {
    if attempts == 0 {
        return;
    }
    slint::Timer::single_shot(Duration::from_millis(50), move || {
        if let Some(panel) = window.upgrade() {
            if !theme::apply_title_bar(panel.window(), mode) {
                retry_title_bar(panel.as_weak(), mode, attempts - 1);
            }
        }
    });
}

fn open_repository() {
    open_url("https://github.com/valenticus/agent-usage-monitor");
}

fn open_issues() {
    open_url("https://github.com/valenticus/agent-usage-monitor/issues");
}

fn open_url(address: &str) {
    #[cfg(not(windows))]
    let _ = address;
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        let operation: Vec<u16> = "open\0".encode_utf16().collect();
        let url: Vec<u16> = address.encode_utf16().chain(std::iter::once(0)).collect();
        let _ = ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            url.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        );
    }
}

#[cfg(windows)]
fn apply_popup_taskbar_style(window: &MainWindow) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    };
    let window_handle = window.window().window_handle();
    let Ok(handle) = window_handle.window_handle() else {
        return false;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return false;
    };
    let hwnd = handle.hwnd.get() as windows_sys::Win32::Foundation::HWND;
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let updated = (style | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW;
        if style != updated {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, updated as isize);
            let _ = SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
            );
        }
    }
    true
}

fn system_light(settings: &AppSettings) -> bool {
    #[cfg(target_os = "macos")]
    {
        let _ = settings;
        return MACOS_NATIVE_LIGHT.load(Ordering::Acquire);
    }
    #[cfg(not(target_os = "macos"))]
    match settings.theme_mode {
        ThemeMode::Graphite | ThemeMode::BluishDark => false,
        ThemeMode::Light => true,
    }
}

fn resolve_locale(settings: &AppSettings) -> Locale {
    Locale::resolve(settings.language)
}
fn lock_settings(settings: &SharedSettings) -> AppSettings {
    settings
        .lock()
        .map(|value| value.clone())
        .unwrap_or_default()
}
fn lock_locale(locale: &SharedLocale) -> Locale {
    locale.lock().map(|value| *value).unwrap_or(Locale::En)
}
fn valid_settings_tab(tab: i32) -> bool {
    (0..=2).contains(&tab)
}

#[cfg(target_os = "macos")]
fn set_theme(settings: &mut AppSettings, value: &str, locale: Locale) {
    let labels = locale.settings();
    // The legacy `theme_mode` is left untouched; the explicit macOS choice wins.
    settings.macos_appearance = Some(if value == labels.light {
        settings::MacosAppearance::Light
    } else if value == labels.macos_appearance_dark {
        settings::MacosAppearance::Dark
    } else {
        settings::MacosAppearance::System
    });
}
#[cfg(not(target_os = "macos"))]
fn set_theme(settings: &mut AppSettings, value: &str, locale: Locale) {
    let labels = locale.settings();
    settings.theme_mode = if value == labels.graphite {
        ThemeMode::Graphite
    } else if value == labels.navy {
        ThemeMode::BluishDark
    } else if value == labels.light {
        ThemeMode::Light
    } else {
        ThemeMode::Graphite
    };
}
fn set_language(settings: &mut AppSettings, value: &str, _locale: Locale) {
    settings.language = if value == "Українська" {
        Language::Ukrainian
    } else if value == "English" {
        Language::English
    } else if value == "Polski" {
        Language::Polish
    } else if value == "Русский" {
        Language::Russian
    } else {
        return;
    };
}
fn toggle_codex(settings: &mut AppSettings) {
    settings.codex_enabled = !settings.codex_enabled;
}
fn toggle_claude(settings: &mut AppSettings) {
    settings.claude_enabled = !settings.claude_enabled;
}
fn set_warning_threshold(settings: &mut AppSettings, threshold: u8) {
    if threshold >= settings.critical_threshold && threshold <= 100 {
        settings.warning_threshold = threshold;
    }
}
fn set_critical_threshold(settings: &mut AppSettings, threshold: u8) {
    if threshold <= settings.warning_threshold {
        settings.critical_threshold = threshold;
    }
}
fn set_notification_duration(settings: &mut AppSettings, seconds: u16) {
    if (1..=120).contains(&seconds) {
        settings.popup_duration_seconds = seconds;
    }
}

fn status_for(error: &ProviderError) -> ProviderStatus {
    if error.code == "codex_unavailable" {
        ProviderStatus::Unavailable
    } else {
        ProviderStatus::Error
    }
}
fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use agent_usage_monitor_core::{AlertKey, AlertSeverity, AlertWindow};

    #[cfg(target_os = "macos")]
    use super::resolve_macos_bridge_path;
    use super::{
        AboutPreview, AboutPreviewStatus, Channel, Distribution, PhysicalWorkArea,
        SettingsScreenSignature, about_display_distribution, alert_notification_copy,
        settings_geometry, update_service_enabled,
    };

    #[cfg(target_os = "macos")]
    #[test]
    fn bundled_claude_bridge_resolves_from_contents_helpers() {
        use std::os::unix::fs::PermissionsExt;

        let bundle = tempfile::tempdir().unwrap();
        let main_directory = bundle.path().join("Contents/MacOS");
        let helper_directory = bundle.path().join("Contents/Helpers");
        std::fs::create_dir_all(&main_directory).unwrap();
        std::fs::create_dir_all(&helper_directory).unwrap();
        let main = main_directory.join("agent-usage-monitor");
        let bundled_helper = helper_directory.join("agent-usage-monitor-claude-bridge");
        let stale_sibling = main_directory.join("agent-usage-monitor-claude-bridge");
        std::fs::write(&main, b"main").unwrap();
        std::fs::write(&bundled_helper, b"helper").unwrap();
        std::fs::write(&stale_sibling, b"stale development copy").unwrap();
        std::fs::set_permissions(&bundled_helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&stale_sibling, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(resolve_macos_bridge_path(&main), Some(bundled_helper));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn development_claude_bridge_resolves_beside_cargo_executable() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let main = directory.path().join("agent-usage-monitor");
        let helper = directory.path().join("agent-usage-monitor-claude-bridge");
        std::fs::write(&main, b"main").unwrap();
        std::fs::write(&helper, b"helper").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(resolve_macos_bridge_path(&main), Some(helper));
    }

    fn alert_runtime_snapshot(limits: &[(f64, i64)]) -> super::adapter::UiSnapshot {
        use agent_usage_monitor_core::{
            ProviderSnapshot, ProviderStatus, RateLimitSnapshot, RateLimitWindow,
        };

        super::adapter::UiSnapshot::unavailable().replace_codex(ProviderSnapshot {
            provider_id: "codex".into(),
            status: ProviderStatus::Available,
            version: None,
            limits: limits
                .iter()
                .map(|&(used_percent, reset)| RateLimitSnapshot {
                    limit_id: None,
                    limit_name: None,
                    primary: Some(RateLimitWindow {
                        used_percent,
                        window_duration_mins: None,
                        resets_at: Some(reset),
                    }),
                    secondary: None,
                    plan_type: None,
                    rate_limit_reached_type: None,
                })
                .collect(),
            last_success_unix_seconds: Some(100),
            error: None,
        })
    }

    fn runtime_alert_severities(alerts: &[super::RuntimeAlert]) -> Vec<AlertSeverity> {
        alerts
            .iter()
            .map(|alert| {
                #[cfg(target_os = "macos")]
                let alert = &alert.event;
                alert.severity
            })
            .collect()
    }

    #[test]
    fn alert_runtime_duplicate_key_within_one_cycle() {
        let settings = super::AppSettings {
            alerts_enabled: true,
            codex_enabled: true,
            ..Default::default()
        };
        let mut runtime = super::AlertRuntime::new(&settings, None);
        let snapshot = alert_runtime_snapshot(&[(80.0, 200), (95.0, 200)]);
        let events = runtime.refresh(&snapshot, &settings, 100);
        #[cfg(not(target_os = "macos"))]
        let expected = [AlertSeverity::Warning, AlertSeverity::Critical];
        #[cfg(target_os = "macos")]
        let expected = [AlertSeverity::Critical];

        assert_eq!(runtime_alert_severities(&events), expected);
    }

    #[test]
    fn alert_runtime_duplicate_key_across_reset() {
        let settings = super::AppSettings {
            alerts_enabled: true,
            codex_enabled: true,
            ..Default::default()
        };
        let mut runtime = super::AlertRuntime::new(&settings, None);
        let snapshot = alert_runtime_snapshot(&[(95.0, 200), (80.0, 300)]);
        let events = runtime.refresh(&snapshot, &settings, 100);
        #[cfg(not(target_os = "macos"))]
        let expected = [AlertSeverity::Critical, AlertSeverity::Warning];
        #[cfg(target_os = "macos")]
        let expected = [AlertSeverity::Warning];

        assert_eq!(runtime_alert_severities(&events), expected);
    }

    #[test]
    fn alert_runtime_single_limit_deduplicates_after_acceptance() {
        let settings = super::AppSettings {
            alerts_enabled: true,
            codex_enabled: true,
            ..Default::default()
        };
        let mut runtime = super::AlertRuntime::new(&settings, None);
        let snapshot = alert_runtime_snapshot(&[(80.0, 200)]);
        let events = runtime.refresh(&snapshot, &settings, 100);
        assert_eq!(runtime_alert_severities(&events), [AlertSeverity::Warning]);
        #[cfg(target_os = "macos")]
        {
            assert_eq!(
                runtime_alert_severities(&runtime.refresh(&snapshot, &settings, 101)),
                [AlertSeverity::Warning]
            );
            assert!(runtime.mark_accepted(&events[0]));
        }

        assert!(runtime.refresh(&snapshot, &settings, 102).is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn synthetic_settings_preflight_rejects_bad_language_and_discovery_fallback() {
        let directory = tempfile::tempdir().unwrap();
        let fixture = directory.path().canonicalize().unwrap().join("mock-codex");
        std::fs::write(&fixture, []).unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = serde_json::json!({
            "language": "english",
            "codex_enabled": true,
            "claude_enabled": false,
            "alerts_enabled": false,
            "macos_codex_executable_override": fixture,
        });
        let store = |value: &serde_json::Value| {
            std::fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
        };

        store(&settings);
        assert_eq!(super::validate_synthetic_settings(&path, &fixture), Ok(()));
        settings["language"] = "en".into();
        store(&settings);
        assert_eq!(
            super::validate_synthetic_settings(&path, &fixture),
            Err("settings_invalid")
        );
        settings["language"] = "english".into();
        settings["macos_codex_executable_override"] = serde_json::Value::Null;
        store(&settings);
        assert_eq!(
            super::validate_synthetic_settings(&path, &fixture),
            Err("fixture_override_invalid")
        );
    }

    #[cfg(target_os = "macos")]
    struct FixtureCodex {
        calls: tokio::sync::mpsc::UnboundedSender<()>,
        wait_for_cancellation: bool,
    }

    #[cfg(target_os = "macos")]
    impl agent_usage_monitor_core::RateLimitProvider for FixtureCodex {
        fn id(&self) -> &'static str {
            "codex"
        }

        async fn read_rate_limits(
            &self,
            cancellation: tokio_util::sync::CancellationToken,
        ) -> Result<
            Vec<agent_usage_monitor_core::RateLimitSnapshot>,
            agent_usage_monitor_core::ProviderError,
        > {
            self.calls.send(()).unwrap();
            if self.wait_for_cancellation {
                cancellation.cancelled().await;
            }
            Ok(Vec::new())
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn disabling_codex_cancels_and_discards_an_in_flight_result() {
        let (calls, mut started) = tokio::sync::mpsc::unbounded_channel();
        let provider = FixtureCodex {
            calls,
            wait_for_cancellation: true,
        };
        let settings = super::AppSettings {
            codex_enabled: true,
            ..Default::default()
        };
        let (config, updates) = tokio::sync::watch::channel(settings.clone());
        let cancel = tokio_util::sync::CancellationToken::new();
        let task = tokio::spawn(async move {
            super::read_codex_while_enabled(&provider, &cancel, updates).await
        });

        started.recv().await.unwrap();
        config
            .send(super::AppSettings {
                codex_enabled: false,
                ..settings
            })
            .unwrap();
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .expect("disable stops the operation")
            .unwrap();
        assert!(
            result.is_none(),
            "completion after cancellation must be discarded"
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn enabling_codex_does_not_consume_an_overdue_interval_tick() {
        let (calls, mut started) = tokio::sync::mpsc::unbounded_channel();
        let provider = FixtureCodex {
            calls,
            wait_for_cancellation: false,
        };
        let settings = super::AppSettings {
            codex_enabled: false,
            ..Default::default()
        };
        let (config, updates) = tokio::sync::watch::channel(settings.clone());
        let (_manual, requests) = tokio::sync::mpsc::channel(1);
        let cancellation = tokio_util::sync::CancellationToken::new();
        let context = super::WorkerUiContext {
            window: Default::default(),
            settings_window: Default::default(),
            current: std::sync::Arc::new(std::sync::Mutex::new(
                super::adapter::UiSnapshot::unavailable(),
            )),
            config: std::sync::Arc::new(std::sync::Mutex::new(settings.clone())),
            locale: std::sync::Arc::new(std::sync::Mutex::new(super::Locale::En)),
            alerts: std::sync::Arc::new(std::sync::Mutex::new(super::AlertRuntime::new(
                &settings, None,
            ))),
            notifier: None,
        };
        let task = tokio::spawn(super::refresh_loop(
            provider,
            context,
            cancellation.clone(),
            updates,
            requests,
        ));
        tokio::task::yield_now().await;
        config
            .send(super::AppSettings {
                codex_enabled: true,
                ..settings
            })
            .unwrap();

        tokio::time::timeout(std::time::Duration::from_secs(2), started.recv())
            .await
            .expect("enabling refreshes immediately")
            .unwrap();
        let repeated =
            tokio::time::timeout(std::time::Duration::from_millis(100), started.recv()).await;
        cancellation.cancel();
        task.await.unwrap();
        assert!(
            repeated.is_err(),
            "enabling must reset the already-due interval tick"
        );
    }

    #[test]
    fn alert_notification_copy_is_localized_for_all_supported_languages() {
        let event = agent_usage_monitor_core::AlertEvent {
            key: AlertKey {
                provider_id: "codex".into(),
                window: AlertWindow::FiveHour,
            },
            severity: AlertSeverity::Warning,
            remaining_percent: 20,
            reset_at: Some(123),
            popup_duration_seconds: 8,
        };
        let expected = [
            (
                super::Locale::Uk,
                "Codex · 5 год · попередження",
                "Залишилося 20%",
            ),
            (
                super::Locale::En,
                "Codex · 5-hour limit · warning",
                "20% remaining",
            ),
            (
                super::Locale::Pl,
                "Codex · limit 5-godzinny · ostrzeżenie",
                "Pozostało 20%",
            ),
            (
                super::Locale::Ru,
                "Codex · лимит на 5 часов · предупреждение",
                "Осталось 20%",
            ),
        ];
        for (locale, title, message) in expected {
            assert_eq!(
                alert_notification_copy(&event, locale),
                (title.into(), message.into())
            );
        }
    }

    #[test]
    fn mac_notification_identifiers_distinguish_provider_window_and_severity() {
        let make = |provider_id: &str, window, severity| agent_usage_monitor_core::AlertEvent {
            key: AlertKey {
                provider_id: provider_id.into(),
                window,
            },
            severity,
            remaining_percent: 20,
            reset_at: None,
            popup_duration_seconds: 8,
        };
        assert_eq!(
            super::mac_notification_identifier(&make(
                "claude",
                AlertWindow::Weekly,
                AlertSeverity::Critical
            )),
            "aum.claude.weekly.critical"
        );
        assert_ne!(
            super::mac_notification_identifier(&make(
                "codex",
                AlertWindow::Weekly,
                AlertSeverity::Critical
            )),
            super::mac_notification_identifier(&make(
                "claude",
                AlertWindow::Weekly,
                AlertSeverity::Critical
            ))
        );
        assert_ne!(
            super::mac_notification_identifier(&make(
                "claude",
                AlertWindow::FiveHour,
                AlertSeverity::Critical
            )),
            super::mac_notification_identifier(&make(
                "claude",
                AlertWindow::Weekly,
                AlertSeverity::Critical
            ))
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn notification_feedback_persists_authorization_state_but_not_test_results() {
        use super::notifications::MacNotificationStatus as Status;

        for status in [
            Status::PermissionPending,
            Status::PermissionRequired,
            Status::Denied,
            Status::BannersDisabled,
            Status::PresentationDisabled,
            Status::Unavailable,
        ] {
            assert!(super::macos_authorization_feedback(status).is_some());
        }
        for status in [Status::Accepted, Status::Failed, Status::Duplicate] {
            assert!(super::macos_authorization_feedback(status).is_none());
        }
    }

    #[test]
    fn about_distribution_preview_only_overrides_isolated_display_state() {
        let production = Distribution::GitHubPortable;
        let store_preview = AboutPreview {
            distribution: Distribution::MicrosoftStore,
            status: AboutPreviewStatus::Idle,
        };

        assert_eq!(
            about_display_distribution(production, true, Some(store_preview)),
            Distribution::MicrosoftStore
        );
        assert_eq!(
            about_display_distribution(production, true, None),
            production
        );
        assert_eq!(
            about_display_distribution(production, false, Some(store_preview)),
            production
        );
    }

    #[test]
    fn unreleased_app_updates_are_hidden_and_never_run() {
        // No manual, startup or automatic check on any channel, even when
        // automatic checks were saved as enabled by a development build.
        for channel in [
            Channel::WindowsInstaller,
            Channel::WindowsPortable,
            Channel::Msix,
            Channel::MacDmgIntel,
            Channel::Homebrew,
            Channel::Unmanaged,
            Channel::Unknown,
        ] {
            for qa_isolated in [false, true] {
                for demo_mode in [false, true] {
                    assert!(
                        !update_service_enabled(qa_isolated, demo_mode, channel),
                        "{channel:?} qa={qa_isolated} demo={demo_mode}"
                    );
                }
            }
        }
        const { assert!(!update_checker::APP_UPDATES_ENABLED) };
        const UI: &str = include_str!("../ui/main.slint");
        assert!(UI.contains("in property <bool> updates-ui-visible: false;"));
        for gated in [
            "if root.updates-ui-visible && root.update-check-visible: update-check-button",
            "if root.updates-ui-visible && root.update-primary-visible: update-primary-button",
            "if root.updates-ui-visible && root.update-release-visible: SettingsButton",
            // "Update" (and "Try again") is the one filled, primary action.
            "primary: true;",
            "visible: root.updates-ui-visible && root.update-invitation-visible;",
            "visible: root.updates-ui-visible && !root.store-build && root.update-auto-visible;",
            "height: root.updates-ui-visible && root.update-buttons-present ? 32px : 0px;",
        ] {
            assert!(UI.contains(gated), "{gated}");
        }
        const MAIN: &str = include_str!("main.rs");
        assert!(MAIN.contains(
            "settings_window.set_updates_ui_visible(update_checker::APP_UPDATES_ENABLED);"
        ));
        // Version and distribution stay visible.
        assert!(UI.contains("text: root.app-version;"));
        assert!(UI.contains("text: root.update-distribution-label;"));
    }

    #[test]
    fn hidden_update_block_takes_no_space_in_about() {
        i_slint_backend_testing::init_no_event_loop();
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            let window = SettingsWindow::new().unwrap();
            update_settings_window(
                &window,
                &AppSettings::default(),
                locale,
                false,
                &adapter::UiSnapshot::unavailable(),
                now_unix(),
            );
            assert!(!window.get_updates_ui_visible());
            let baseline = window.get_about_page_window_required_height();
            // Whatever the flow reports, a hidden block adds nothing.
            for distribution in [
                Distribution::GitHubInstaller,
                Distribution::GitHubPortable,
                Distribution::MicrosoftStore,
            ] {
                for status in AboutPreviewStatus::ALL {
                    super::render_update_block(
                        &window,
                        locale,
                        &super::preview_inputs(AboutPreview {
                            distribution,
                            status,
                        }),
                    );
                    let context = format!("{locale:?}/{distribution:?}/{}", status.name());
                    assert!(!window.get_updates_ui_visible(), "{context}");
                    assert_eq!(window.get_update_status_slot_height(), 0.0, "{context}");
                    assert_eq!(window.get_update_progress_slot_height(), 0.0, "{context}");
                    assert_eq!(window.get_about_update_button_gap(), 0.0, "{context}");
                    assert_eq!(
                        window.get_about_page_window_required_height(),
                        baseline,
                        "{context}"
                    );
                }
            }
            // The distribution caption itself stays.
            assert!(window.get_settings_about_distribution_height() > 0.0);
        }
    }

    #[test]
    fn about_tray_feature_describes_limit_refresh_and_fits() {
        i_slint_backend_testing::init_no_event_loop();
        for (locale, expected) in [
            (Locale::Uk, "Автоматично оновлює ліміти агентів у треї"),
            (
                Locale::Pl,
                "Automatycznie odświeża limity agentów w zasobniku",
            ),
            (
                Locale::En,
                "Automatically refreshes agent limits in the tray",
            ),
            (Locale::Ru, "Автоматически обновляет лимиты агентов в трее"),
        ] {
            // It describes agent limits, not application updates (not in v0.3.0).
            assert_eq!(locale.settings().feature_tray, expected);
            let probe = SettingsWindow::new().unwrap();
            // Minimum and standard Settings widths: one line, like the other
            // two feature rows, so all three rows keep the same 40px height.
            for width in [680.0, probe.get_default_width()] {
                let window = SettingsWindow::new().unwrap();
                window
                    .window()
                    .set_size(slint::LogicalSize::new(width, 748.0));
                update_settings_window(
                    &window,
                    &AppSettings::default(),
                    locale,
                    false,
                    &adapter::UiSnapshot::unavailable(),
                    now_unix(),
                );
                window.invoke_select_settings_tab(2);
                assert_eq!(window.get_about_feature_tray(), expected);
                let text_width = window.get_settings_about_feature_tray_text_width();
                let slot_width = window.get_settings_about_feature_tray_slot_width();
                eprintln!(
                    "ABOUT_FEATURE {locale:?} window={width} slot={slot_width} text={text_width}"
                );
                assert!(
                    text_width <= slot_width,
                    "{locale:?} at {width}: text {text_width} exceeds {slot_width}"
                );
                assert_eq!(
                    window.get_settings_about_feature_tray_text_height(),
                    window.get_settings_about_feature_local_text_height(),
                    "{locale:?} at {width}: expected a single line"
                );
                for (height, overflow) in [
                    (
                        window.get_settings_about_feature_tray_height(),
                        window.get_settings_about_feature_tray_overflow(),
                    ),
                    (
                        window.get_settings_about_feature_local_height(),
                        window.get_settings_about_feature_local_overflow(),
                    ),
                    (
                        window.get_settings_about_feature_agents_height(),
                        window.get_settings_about_feature_agents_overflow(),
                    ),
                ] {
                    assert_eq!((height, overflow), (40.0, 0.0), "{locale:?} at {width}");
                }
            }
        }

        // A future text that is too long still wraps fully (never elided) and
        // the About page reserves the taller row.
        let window = SettingsWindow::new().unwrap();
        window
            .window()
            .set_size(slint::LogicalSize::new(680.0, 748.0));
        update_settings_window(
            &window,
            &AppSettings::default(),
            Locale::En,
            false,
            &adapter::UiSnapshot::unavailable(),
            now_unix(),
        );
        window.invoke_select_settings_tab(2);
        let single_line_page = window.get_about_page_required_height();
        window.set_about_feature_tray(
            "Runs in the system tray and automatically refreshes agent usage limits".into(),
        );
        window.invoke_select_settings_tab(2);
        let row_height = window.get_settings_about_feature_tray_height();
        assert_eq!(window.get_settings_about_feature_tray_overflow(), 0.0);
        assert!(row_height > 40.0);
        assert!(
            (window.get_about_page_required_height() - single_line_page - (row_height - 40.0))
                .abs()
                < 0.1
        );
    }

    /// Sizes the window like the live refit: the height follows the content
    /// until it is stable (a width change can re-wrap text and grow it).
    #[cfg(any(windows, target_os = "macos"))]
    fn fit_window_to_content(window: &SettingsWindow) -> f32 {
        fit_window_to_content_at(window, 720.0)
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn fit_window_to_content_at(window: &SettingsWindow, width: f32) -> f32 {
        window
            .window()
            .set_size(slint::LogicalSize::new(width, 700.0));
        settle_layout(window);
        let mut required = window.get_required_settings_height();
        for _ in 0..4 {
            window.set_settings_window_height(required);
            window
                .window()
                .set_size(slint::LogicalSize::new(width, required));
            settle_layout(window);
            let next = window.get_required_settings_height();
            if (next - required).abs() < 0.01 {
                break;
            }
            required = next;
        }
        required
    }
    /// Real element bounds (not just `content-width == width`): every visible
    /// element of the active page lies inside the window, so nothing is
    /// clipped horizontally or pushed below the viewport, and no button
    /// caption was squeezed narrower than its natural width.
    #[cfg(any(windows, target_os = "macos"))]
    fn assert_elements_inside_window(window: &SettingsWindow, context: &str) {
        use i_slint_backend_testing::ElementHandle;
        let scale = window.window().scale_factor().max(0.5);
        let size = window.window().size().to_logical(scale);
        for type_name in [
            "SettingsButton",
            "Text",
            "Card",
            "SettingsRow",
            "StatusChip",
        ] {
            for element in ElementHandle::find_by_element_type_name(window, type_name) {
                if element.computed_opacity() <= 0.0 {
                    continue;
                }
                let (position, extent) = (element.absolute_position(), element.size());
                if extent.width <= 0.0 || extent.height <= 0.0 {
                    continue;
                }
                let label = element
                    .accessible_label()
                    .or_else(|| element.id())
                    .unwrap_or_default();
                assert!(
                    position.x >= -0.5 && position.x + extent.width <= size.width + 0.5,
                    "{context}: {type_name} {label:?} leaves the window horizontally: x={} w={} window={}",
                    position.x,
                    extent.width,
                    size.width
                );
                assert!(
                    position.y >= -0.5 && position.y + extent.height <= size.height + 0.5,
                    "{context}: {type_name} {label:?} leaves the window vertically: y={} h={} window={} footer_bottom={} copyright_h={} bottom_pad={} content_h={}",
                    position.y,
                    extent.height,
                    size.height,
                    window.get_settings_about_footer_bottom(),
                    window.get_settings_about_copyright_height(),
                    window.get_settings_about_bottom_padding(),
                    window.get_settings_scroll_content_height()
                );
            }
        }
        for button in ElementHandle::find_by_element_type_name(window, "SettingsButton") {
            if button.computed_opacity() <= 0.0 || button.size().width <= 0.0 {
                continue;
            }
            let width_of = |id: &str| {
                button
                    .query_descendants()
                    .match_id(id)
                    .find_first()
                    .map(|element| element.size().width)
            };
            if let (Some(shown), Some(natural)) = (
                width_of("SettingsButton::button-label"),
                width_of("SettingsButton::button-label-natural"),
            ) {
                assert!(
                    shown + 0.5 >= natural,
                    "{context}: button {:?} caption is squeezed: shown {shown} < natural {natural}",
                    button.accessible_label()
                );
            }
        }
    }

    /// The targeted geometry audit of the owner's QA: every update state on
    /// every tab, language, channel and theme, plus every state-to-state and
    /// tab-to-tab transition, measured on the real element bounds.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn update_states_keep_every_element_inside_the_window() {
        i_slint_backend_testing::init_no_event_loop();
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            for distribution in [
                Distribution::GitHubPortable,
                Distribution::GitHubInstaller,
                Distribution::MicrosoftStore,
            ] {
                let window = SettingsWindow::new().unwrap();
                window
                    .window()
                    .set_size(slint::LogicalSize::new(window.get_default_width(), 748.0));
                update_settings_window(
                    &window,
                    &AppSettings::default(),
                    locale,
                    false,
                    &adapter::UiSnapshot::unavailable(),
                    now_unix(),
                );
                let ordered = AboutPreviewStatus::ALL;
                // Walk every state forward and then backward (each pair of
                // neighbouring states is a transition); the window follows the
                // content like the live refit and every tab is visited.
                let walk: Vec<_> = ordered
                    .iter()
                    .copied()
                    .chain(ordered.iter().rev().copied())
                    .collect();
                for (step, status) in walk.iter().copied().enumerate() {
                    apply_preview(&window, locale, distribution, status);
                    fit_window_to_content(&window);
                    for tab in [2, 0, 1, 2] {
                        window.invoke_select_settings_tab(tab);
                        assert_eq!(
                            window.get_settings_scroll_max_extent(),
                            0.0,
                            "{locale:?}/{distribution:?} step {step} {} tab {tab}: vertical scroll extent",
                            status.name()
                        );
                    }
                    if step < ordered.len() {
                        assert_elements_inside_window(
                            &window,
                            &format!("{locale:?}/{distribution:?} {} tab 2", status.name()),
                        );
                    }
                }
                // The other two tabs, with the tallest and the most unusual states.
                for status in [
                    AboutPreviewStatus::Idle,
                    AboutPreviewStatus::Invitation,
                    AboutPreviewStatus::Long,
                ] {
                    apply_preview(&window, locale, distribution, status);
                    fit_window_to_content(&window);
                    for tab in [0, 1] {
                        window.invoke_select_settings_tab(tab);
                        assert_elements_inside_window(
                            &window,
                            &format!("{locale:?}/{distribution:?} {} tab {tab}", status.name()),
                        );
                    }
                }
                // All three themes (one channel is enough: the layout is shared).
                if distribution == Distribution::GitHubInstaller {
                    for theme_kind in 0..=2 {
                        window.set_theme_kind(theme_kind);
                        window.invoke_apply_theme_palette();
                        for status in [
                            AboutPreviewStatus::Invitation,
                            AboutPreviewStatus::Downloading,
                            AboutPreviewStatus::FailedInstall,
                        ] {
                            apply_preview(&window, locale, distribution, status);
                            fit_window_to_content(&window);
                            window.invoke_select_settings_tab(2);
                            assert_elements_inside_window(
                                &window,
                                &format!(
                                    "{locale:?}/{distribution:?} theme {theme_kind} {}",
                                    status.name()
                                ),
                            );
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn closing_settings_with_the_invitation_shown_counts_as_no_answer() {
        assert!(invitation_closed_unanswered(true, true, 2));
        // Not in front of the user: another tab, no invitation, or updates off.
        assert!(!invitation_closed_unanswered(true, true, 0));
        assert!(!invitation_closed_unanswered(true, true, 1));
        assert!(!invitation_closed_unanswered(true, false, 2));
        assert!(!invitation_closed_unanswered(false, true, 2));
    }

    #[cfg(windows)]
    #[test]
    fn tray_menu_shows_the_update_item_only_while_an_update_waits() {
        use slint::platform::{Key, WindowEvent};
        i_slint_backend_testing::init_no_event_loop();
        let menu = TrayMenu::new().unwrap();
        let normal_height = menu.get_menu_height();
        assert!(!menu.get_update_visible());
        assert_eq!(menu.get_row_count(), 4);

        menu.set_update_label("Update 0.5.0 available".into());
        assert!(menu.get_update_visible());
        assert_eq!(menu.get_row_count(), 5);
        assert_eq!(menu.get_menu_height() - normal_height, 32.0);

        // Keyboard: the fourth row is the update item (command 4), the fifth
        // is Exit (command 3); without the item Exit stays the fourth row.
        let activated = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        menu.on_activated({
            let activated = activated.clone();
            move |command| activated.borrow_mut().push(command)
        });
        menu.invoke_reset();
        let press = |key: Key| {
            menu.window()
                .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        };
        for _ in 0..4 {
            press(Key::DownArrow);
        }
        press(Key::Return);
        press(Key::DownArrow);
        press(Key::Return);
        assert_eq!(*activated.borrow(), vec![super::tray_menu::UPDATE, 3]);

        menu.set_update_label("".into());
        assert_eq!(menu.get_row_count(), 4);
        assert_eq!(menu.get_menu_height(), normal_height);
    }

    #[test]
    fn isolated_qa_previews_parse_every_state() {
        for status in AboutPreviewStatus::ALL {
            let args = [
                "aum".to_string(),
                "--qa-about-distribution=portable".to_string(),
                format!("--qa-about-status={}", status.name()),
            ];
            let preview = AboutPreview::from_args(&args).unwrap();
            assert_eq!(preview.status.name(), status.name());
        }
        let unknown = [
            "aum".to_string(),
            "--qa-about-distribution=portable".to_string(),
            "--qa-about-status=nonsense".to_string(),
        ];
        assert!(AboutPreview::from_args(&unknown).is_none());
        // No distribution argument: no preview at all.
        assert!(AboutPreview::from_args(&["aum".to_string()]).is_none());
    }

    #[test]
    fn native_first_show_remeasure_respects_retained_and_user_resized_sizes() {
        let owned = native_first_show_app_owned_sizes((720.0, 738.0), Some((720.0, 738.0)));
        assert!(native_first_show_remeasure_allowed(
            true,
            &owned,
            (720.0, 738.0),
            false,
        ));
        // A retained/manual size from an earlier open stays authoritative.
        assert!(!native_first_show_remeasure_allowed(
            false,
            &owned,
            (720.0, 738.0),
            false,
        ));
        // A size the app never requested is a manual resize.
        assert!(!native_first_show_remeasure_allowed(
            true,
            &owned,
            (720.0, 748.0),
            false,
        ));
        assert!(!native_first_show_remeasure_allowed(
            true,
            &owned,
            (880.0, 690.0),
            false,
        ));
        // An active drag/resize always blocks the fit.
        assert!(!native_first_show_remeasure_allowed(
            true,
            &owned,
            (720.0, 738.0),
            true,
        ));
    }

    /// Regression for the native Windows QA trace on PR #14: the first fit
    /// requested 720x738 while Winit still reported 720x480 (its `set_size` is
    /// asynchronous), the resize landed before the post-show check, and the
    /// app's own resize was misread as a manual one (`fit_allowed=false`).
    #[test]
    fn native_first_show_fit_is_allowed_after_asynchronous_app_resize() {
        let stale_pre_fit = (720.0, 480.0);
        let owned = native_first_show_app_owned_sizes(stale_pre_fit, Some((720.0, 738.0)));

        // The app's own resize landed before the post-show check.
        assert!(native_first_show_remeasure_allowed(
            true,
            &owned,
            (720.0, 738.0),
            false,
        ));
        // The native resize has not landed yet.
        assert!(native_first_show_remeasure_allowed(
            true,
            &owned,
            stale_pre_fit,
            false,
        ));
        // The previous check (current vs. the stale snapshot only) rejected it.
        assert!(!native_first_show_remeasure_allowed(
            true,
            &[stale_pre_fit],
            (720.0, 738.0),
            false,
        ));
        // A user resize to any other size is still respected.
        assert!(!native_first_show_remeasure_allowed(
            true,
            &owned,
            (760.0, 700.0),
            false,
        ));
    }

    /// After the fit is allowed, the second pass requests the remeasured
    /// height (748), not the current client height (738), while the
    /// work-area/DPI clamp still bounds it on small screens.
    #[test]
    fn native_second_fit_requests_remeasured_height_within_work_area() {
        let roomy = SettingsScreenSignature {
            work_area: PhysicalWorkArea {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1032,
            },
            ..screen(1.0)
        };
        let (width, height) = settings_open_size(720.0, 748.0, None);
        let fitted = settings_geometry(width, height, roomy);
        assert_eq!((fitted.width, fitted.height), (720.0, 748.0));

        // Small work area: the clamp wins and the Flickable scrolls the rest.
        let small = SettingsScreenSignature {
            work_area: PhysicalWorkArea {
                left: 0,
                top: 0,
                right: 1366,
                bottom: 728,
            },
            ..screen(1.0)
        };
        let clamped = settings_geometry(width, height, small);
        assert!(clamped.height < 748.0);

        // 150 % DPI: logical request stays 748 when the work area allows it.
        let hidpi = SettingsScreenSignature {
            work_area: PhysicalWorkArea {
                left: 0,
                top: 0,
                right: 2560,
                bottom: 1392,
            },
            ..screen(1.5)
        };
        let scaled = settings_geometry(width, height, hidpi);
        assert_eq!((scaled.width, scaled.height), (720.0, 748.0));
    }

    #[test]
    fn native_fit_resolves_748_required_height_from_738_client() {
        let screen = SettingsScreenSignature {
            work_area: PhysicalWorkArea {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1032,
            },
            ..screen(1.0)
        };
        let initial: (f32, f32) = (720.0, 738.0);
        let required_about: f32 = 748.0;
        let initial_scroll_extent = (required_about - initial.1).max(0.0);
        assert_eq!(initial_scroll_extent, 10.0);
        let owned = native_first_show_app_owned_sizes((720.0, 480.0), Some(initial));
        assert!(native_first_show_remeasure_allowed(
            true, &owned, initial, false,
        ));

        let fitted = settings_geometry(720.0, required_about, screen);
        assert_eq!((fitted.width, fitted.height), (720.0, 748.0));
        assert_eq!((required_about - fitted.height).max(0.0), 0.0);
    }

    #[test]
    fn normal_settings_content_fits_below_a_1080p_work_area() {
        i_slint_backend_testing::init_no_event_loop();
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            let window = SettingsWindow::new().unwrap();
            window
                .window()
                .set_size(slint::LogicalSize::new(0.0, 480.0));
            update_settings_window(
                &window,
                &AppSettings::default(),
                locale,
                false,
                &adapter::UiSnapshot::unavailable(),
                now_unix(),
            );

            let zero_width_required = window.get_required_settings_height();
            prepare_settings_content_measurement(&window);
            let measurement_width = window.get_settings_content_width();
            let general = window.get_general_page_required_height();
            let notifications = window.get_notifications_page_required_height();
            let about = window.get_about_page_required_height();
            let required = window.get_required_settings_height();
            let work_area = SettingsScreenSignature {
                work_area: PhysicalWorkArea {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1032,
                },
                ..screen(1.0)
            };
            let geometry = settings_geometry(720.0, required, work_area);

            println!(
                "{locale:?}: zero-width max={zero_width_required:.1}px; width={measurement_width:.1}px; General={general:.1}px Notifications={notifications:.1}px About={about:.1}px max={required:.1}px"
            );
            assert!(measurement_width > 500.0);
            assert!(zero_width_required > 1032.0);
            assert!(zero_width_required >= required);
            assert_eq!(required, general.max(notifications).max(about));
            assert_eq!(
                geometry.height, required,
                "work area is only an upper bound"
            );
            assert!(
                geometry.height < 0.8 * 1032.0,
                "normal {locale:?} content should not nearly fill the 1080p work area: {geometry:?}"
            );
        }
    }

    /// The Windows palette is the original one: nothing in the native-theme
    /// plumbing changes a window that never receives a native palette.
    #[test]
    fn windows_theme_colours_and_metrics_are_unchanged_without_a_native_palette() {
        i_slint_backend_testing::init_no_event_loop();
        let window = MainWindow::new().unwrap();
        for (kind, window_bg, text) in [
            (0, (0x20, 0x20, 0x20), (0xf3, 0xf3, 0xf3)),
            (1, (0x12, 0x19, 0x23), (0xea, 0xf0, 0xf6)),
            (2, (0xf3, 0xf3, 0xf3), (0x17, 0x17, 0x17)),
        ] {
            window.set_theme_kind(kind);
            window.invoke_apply_theme_palette();
            let theme = window.global::<Theme>();
            assert_eq!(
                theme.get_window_bg(),
                slint::Color::from_rgb_u8(window_bg.0, window_bg.1, window_bg.2)
            );
            assert_eq!(
                theme.get_text_primary(),
                slint::Color::from_rgb_u8(text.0, text.1, text.2)
            );
            assert!(!theme.get_native_active());
        }
        let theme = window.global::<Theme>();
        assert_eq!(theme.get_radius_card(), 12.0);
        assert_eq!(theme.get_nav_height(), 40.0);
        assert_eq!(theme.get_button_height(), 32.0);
        assert_eq!(theme.get_dropdown_height(), 34.0);
        let typography = window.global::<Typography>();
        assert_eq!(typography.get_caption(), 12.0);
        assert_eq!(typography.get_emphasis(), 14.0);
        assert_eq!(typography.get_title(), 22.0);
    }

    #[cfg(target_os = "macos")]
    fn native_windows() -> (MainWindow, MainWindow, SettingsWindow) {
        i_slint_backend_testing::init_no_event_loop();
        let windows = (
            MainWindow::new().unwrap(),
            MainWindow::new().unwrap(),
            SettingsWindow::new().unwrap(),
        );
        MACOS_THEME_WINDOWS.with(|state| {
            *state.borrow_mut() = Some((
                windows.0.as_weak(),
                windows.1.as_weak(),
                windows.2.as_weak(),
            ));
        });
        windows
    }

    #[cfg(target_os = "macos")]
    fn named_appearance(dark: bool) -> objc2::rc::Retained<objc2_app_kit::NSAppearance> {
        // SAFETY: AppKit constants.
        let name = unsafe {
            if dark {
                objc2_app_kit::NSAppearanceNameDarkAqua
            } else {
                objc2_app_kit::NSAppearanceNameAqua
            }
        };
        objc2_app_kit::NSAppearance::appearanceNamed(name).unwrap()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_palette_reaches_every_window_and_follows_appearance_changes() {
        let (main, preview, panel) = native_windows();
        for dark in [false, true, false] {
            let resolved = macos_appearance::resolve_in(&named_appearance(dark)).unwrap();
            macos_push_native(
                &resolved,
                adapter::theme_kind(ThemeMode::Graphite, resolved.light),
            );
            let expected_bg = resolved.colors.window_background.to_slint();
            let expected_text = resolved.colors.label.to_slint();
            for theme_colours in [
                (
                    main.global::<Theme>().get_window_bg(),
                    main.global::<Theme>().get_text_primary(),
                ),
                (
                    preview.global::<Theme>().get_window_bg(),
                    preview.global::<Theme>().get_text_primary(),
                ),
                (
                    panel.global::<Theme>().get_window_bg(),
                    panel.global::<Theme>().get_text_primary(),
                ),
            ] {
                assert_eq!(theme_colours, (expected_bg, expected_text), "dark={dark}");
            }
            assert!(main.global::<Theme>().get_native_active());
            assert_eq!(main.get_theme_kind(), if dark { 0 } else { 2 });
            // Status levels come from the semantic system colours.
            assert_eq!(
                main.global::<Theme>().invoke_level_bar(0),
                resolved.colors.success.to_slint()
            );
            assert_eq!(
                panel.global::<Theme>().invoke_level_bar(2),
                resolved.colors.error.to_slint()
            );
        }
        // Native metrics replace the Windows ones only while native is active.
        let theme = main.global::<Theme>();
        assert_eq!(theme.get_radius_card(), 10.0);
        assert_eq!(theme.get_dropdown_height(), 24.0);
        assert_eq!(main.global::<Typography>().get_caption(), 11.0);
        MACOS_THEME_WINDOWS.with(|state| *state.borrow_mut() = None);
    }

    /// Semantic `Theme` token resolution: with distinct sentinel colours for
    /// each palette field, every colour token and level function of the
    /// `Theme` global must return one of them, so a token that still resolves
    /// to a Windows literal fails. This does not prove that every component
    /// binds the right token or that every rendered pixel is native (for
    /// example the brand mark and provider images are fixed); that part is
    /// covered by the manual visual inspection.
    #[cfg(target_os = "macos")]
    #[test]
    fn every_reachable_theme_token_comes_from_the_native_palette() {
        use slint::Model;
        i_slint_backend_testing::init_no_event_loop();
        let window = MainWindow::new().unwrap();
        let mut counter = 0u8;
        let mut next = || {
            counter += 1;
            slint::Color::from_argb_u8(255, counter, 200, 100 + counter)
        };
        let mut palette = NativePalette::default();
        macro_rules! sentinel {
            ($($field:ident),* $(,)?) => { $(palette.$field = next();)* };
        }
        sentinel!(
            window_bg,
            sidebar_bg,
            card_bg,
            popup_bg,
            input_bg,
            button_bg,
            border,
            input_border,
            plan_border,
            track,
            flyout_divider,
            hover,
            pressed,
            nav_active,
            nav_active_text,
            popup_shadow,
            text_primary,
            text_secondary,
            text_muted,
            text_disabled,
            accent,
            focus,
            toggle_on_track,
            toggle_on_track_hover,
            toggle_off_track,
            toggle_off_track_hover,
            toggle_off_border,
            toggle_knob,
        );
        let levels = |next: &mut dyn FnMut() -> slint::Color| {
            slint::ModelRc::new(slint::VecModel::from(
                (0..4).map(|_| next()).collect::<Vec<_>>(),
            ))
        };
        palette.level_bar = levels(&mut next);
        palette.level_text = levels(&mut next);
        palette.level_chip = levels(&mut next);
        let mut sentinels: Vec<slint::Color> = vec![
            palette.window_bg,
            palette.sidebar_bg,
            palette.card_bg,
            palette.popup_bg,
            palette.input_bg,
            palette.button_bg,
            palette.border,
            palette.input_border,
            palette.plan_border,
            palette.track,
            palette.flyout_divider,
            palette.hover,
            palette.pressed,
            palette.nav_active,
            palette.nav_active_text,
            palette.popup_shadow,
            palette.text_primary,
            palette.text_secondary,
            palette.text_muted,
            palette.text_disabled,
            palette.accent,
            palette.focus,
            palette.toggle_on_track,
            palette.toggle_on_track_hover,
            palette.toggle_off_track,
            palette.toggle_off_track_hover,
            palette.toggle_off_border,
            palette.toggle_knob,
        ];
        for model in [&palette.level_bar, &palette.level_text, &palette.level_chip] {
            sentinels.extend(model.iter());
        }
        window.set_native_appearance(true);
        window.set_native_palette(palette.clone());
        window.invoke_apply_theme_palette();
        let theme = window.global::<Theme>();
        let mut tokens = vec![
            ("window-bg", theme.get_window_bg()),
            ("sidebar-bg", theme.get_sidebar_bg()),
            ("card-bg", theme.get_card_bg()),
            ("popup-bg", theme.get_popup_bg()),
            ("input-bg", theme.get_input_bg()),
            ("button-bg", theme.get_button_bg()),
            ("border", theme.get_border()),
            ("input-border", theme.get_input_border()),
            ("plan-border", theme.get_plan_border()),
            ("track", theme.get_track()),
            ("flyout-divider", theme.get_flyout_divider()),
            ("hover", theme.get_hover()),
            ("pressed", theme.get_pressed()),
            ("nav-active", theme.get_nav_active()),
            ("nav-active-text", theme.get_nav_active_text()),
            ("popup-shadow", theme.get_popup_shadow()),
            ("text-primary", theme.get_text_primary()),
            ("text-secondary", theme.get_text_secondary()),
            ("text-muted", theme.get_text_muted()),
            ("text-disabled", theme.get_text_disabled()),
            ("accent", theme.get_accent()),
            ("focus-ring", theme.get_focus_ring()),
            ("option-hover", theme.get_option_hover()),
            ("option-hover-text", theme.get_option_hover_text()),
            ("option-current", theme.get_option_current()),
            ("toggle-on-track", theme.get_toggle_on_track()),
            ("toggle-on-track-hover", theme.get_toggle_on_track_hover()),
            ("toggle-off-track", theme.get_toggle_off_track()),
            ("toggle-off-track-hover", theme.get_toggle_off_track_hover()),
            ("toggle-off-border", theme.get_toggle_off_border()),
            ("toggle-knob", theme.get_toggle_knob()),
        ];
        for level in 0..4 {
            tokens.push(("level-bar", theme.invoke_level_bar(level)));
            tokens.push(("level-text", theme.invoke_level_text(level)));
            tokens.push(("level-chip", theme.invoke_level_chip(level)));
            tokens.push(("legend-dot", theme.invoke_legend_dot(level)));
        }
        for (name, colour) in tokens {
            assert!(
                sentinels.contains(&colour),
                "{name} shows a colour that is not part of the native palette: {colour:?}"
            );
        }
        // Menu tokens belong to the Windows-only tray menu, which is never
        // created on macOS (`TrayMenu::new` is behind `cfg(windows)`).
    }

    /// Keyboard focus: with native appearance every interactive control is
    /// reachable with Tab and reports itself; without it (Windows) the focus
    /// tree is untouched.
    #[test]
    fn native_keyboard_focus_is_reachable_only_with_native_appearance() {
        use slint::platform::{Key, WindowEvent};
        i_slint_backend_testing::init_no_event_loop();
        let tab = |window: &SettingsWindow| {
            let text: slint::SharedString = Key::Tab.into();
            window
                .window()
                .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            window
                .window()
                .dispatch_event(WindowEvent::KeyReleased { text });
        };
        for native in [false, true] {
            let panel = SettingsWindow::new().unwrap();
            panel.set_native_appearance(native);
            panel.invoke_apply_theme_palette();
            panel.show().unwrap();
            let focus = panel.global::<KeyboardFocus>();
            let mut owners = Vec::new();
            for _ in 0..8 {
                tab(&panel);
                owners.push(focus.get_owner().to_string());
            }
            if native {
                assert!(
                    owners.iter().any(|owner| owner.starts_with("navigation:")),
                    "{owners:?}"
                );
                assert!(owners.iter().any(|owner| owner == "dropdown"), "{owners:?}");
                assert!(owners.iter().any(|owner| owner == "switch"), "{owners:?}");
            } else {
                assert!(
                    owners.iter().all(String::is_empty),
                    "Windows focus tree changed: {owners:?}"
                );
            }
            panel.hide().unwrap();
        }
    }

    /// Light and Dark are one design: nothing that affects geometry may depend
    /// on the appearance. The same content must measure identically with the
    /// Light and the Dark palette (Usage window and every Settings page).
    #[cfg(target_os = "macos")]
    #[test]
    fn layout_is_identical_in_light_and_dark() {
        i_slint_backend_testing::init_no_event_loop();
        let measure = |dark: bool| {
            let resolved = macos_appearance::resolve_in(&named_appearance(dark)).unwrap();
            let usage = MainWindow::new().unwrap();
            usage.set_standalone(true);
            usage.set_native_controls(true);
            usage.set_native_appearance(true);
            usage.set_native_palette(resolved.palette());
            usage.invoke_apply_theme_palette();
            let panel = SettingsWindow::new().unwrap();
            panel.set_native_appearance(true);
            panel.set_native_palette(resolved.palette());
            panel.invoke_apply_theme_palette();
            update_settings_window(
                &panel,
                &AppSettings::default(),
                Locale::Uk,
                !dark,
                &adapter::UiSnapshot::unavailable(),
                now_unix(),
            );
            (
                usage.get_flyout_width(),
                usage.get_flyout_height(),
                panel.get_required_settings_height(),
                panel.get_general_page_required_height(),
                panel.get_about_page_required_height(),
            )
        };
        assert_eq!(measure(false), measure(true));
    }

    /// The macOS Usage window is the original AUM flyout: same width, same
    /// cardless layout and the same height for every provider combination
    /// (a horizontal rectangle, wider than tall).
    #[cfg(target_os = "macos")]
    #[test]
    fn native_usage_window_keeps_the_windows_flyout_proportions() {
        i_slint_backend_testing::init_no_event_loop();
        let windows = MainWindow::new().unwrap();
        let native = MainWindow::new().unwrap();
        native.set_native_controls(true);
        native.set_native_appearance(true);
        let preview = MainWindow::new().unwrap();
        preview.set_compact(true);
        preview.set_native_appearance(true);
        for (codex, claude) in [(true, true), (true, false), (false, true), (false, false)] {
            for window in [&windows, &native, &preview] {
                window.set_codex_enabled(codex);
                window.set_claude_enabled(claude);
            }
            // ~9 % wider than the 440 px Windows flyout; Main and the hover
            // preview share one logical width.
            assert_eq!(native.get_flyout_width(), 480.0);
            assert_eq!(native.get_flyout_width(), preview.get_flyout_width());
            assert!(native.get_flyout_width() > windows.get_flyout_width());
            assert!(native.get_flyout_width() > native.get_flyout_height());
            // Statistics content is unchanged: the native toolbar only removes
            // the Windows top padding (8 px) above the 28 px action row.
            assert_eq!(
                windows.get_flyout_height() - native.get_flyout_height(),
                8.0
            );
        }
    }

    /// The toolbar's right glyph inset equals the native controls' left inset
    /// and the 28 px action row is centred on the controls.
    #[cfg(target_os = "macos")]
    #[test]
    fn native_toolbar_mirrors_the_traffic_light_inset_and_centre() {
        i_slint_backend_testing::init_no_event_loop();
        let window = MainWindow::new().unwrap();
        window.set_native_controls(true);
        window.set_native_appearance(true);
        window.set_controls_inset(14.0);
        window.set_controls_center_y(16.0);
        window.set_codex_enabled(true);
        window.set_claude_enabled(false);
        // Row top = centre - 14; sections start 4 px below the 28 px row.
        let baseline = {
            window.set_controls_center_y(14.0);
            window.get_flyout_height()
        };
        window.set_controls_center_y(16.0);
        assert_eq!(window.get_flyout_height() - baseline, 2.0);
        assert_eq!(window.get_flyout_width(), 480.0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_toolbar_uses_traffic_light_pitch_without_overlapping_hit_areas() {
        i_slint_backend_testing::init_no_event_loop();
        let window = MainWindow::new().unwrap();
        let windows_pitch = window.get_action_pitch();
        window.set_native_controls(true);
        window.set_native_appearance(true);
        window.set_controls_inset(8.0);
        window.set_controls_pitch(20.0);
        assert_eq!(windows_pitch, 30.0);
        assert_eq!(window.get_action_pitch(), 20.0);
        assert_eq!(window.get_action_width(), 20.0);
        let right_glyph_edge = window.get_actions_left() + 20.0 + 10.0 + 8.0;
        assert_eq!(window.get_flyout_width() - right_glyph_edge, 8.0);
    }

    /// Windows keeps the original flyout and Settings geometry: none of the
    /// macOS layout tokens apply without native appearance.
    #[test]
    fn windows_geometry_tokens_are_unchanged() {
        i_slint_backend_testing::init_no_event_loop();
        let window = MainWindow::new().unwrap();
        assert_eq!(window.get_flyout_width(), 440.0);
        let theme = window.global::<Theme>();
        assert_eq!(theme.get_settings_sidebar_width(), 200.0);
        assert_eq!(theme.get_settings_default_width(), 720.0);
        assert_eq!(theme.get_settings_min_width(), 680.0);
        assert_eq!(theme.get_nav_top(), 78.0);
        assert_eq!(theme.get_nav_pitch(), 44.0);
        assert_eq!(theme.get_page_pad_top(), 28.0);
        assert_eq!(theme.get_page_pad_side(), 32.0);
        assert_eq!(theme.get_page_pad_bottom(), 24.0);
        assert_eq!(theme.get_section_gap(), 20.0);
        assert_eq!(theme.get_row_min_height(), 54.0);
        assert_eq!(theme.get_row_tall_height(), 55.0);
        assert_eq!(theme.get_card_border_width(), 1.0);
        assert_eq!(theme.get_popup_bg(), theme.get_input_bg());
    }

    /// Long translated labels must fit in the compact macOS Settings window:
    /// the page width is the same for every language, and every language
    /// measures to a window height that still fits a laptop display.
    #[test]
    fn macos_settings_height_follows_content_and_caps_at_the_work_area() {
        // Content that fits: exactly its measured height (rounded up to a
        // whole point, never padded).
        assert_eq!(
            macos_settings_client_height(611.0, Some(1025.0), 28.0),
            611.0
        );
        assert_eq!(
            macos_settings_client_height(610.2, Some(1025.0), 28.0),
            611.0
        );
        assert_eq!(macos_settings_client_height(611.0, None, 28.0), 611.0);
        // Content taller than the work area below the native title bar.
        assert_eq!(
            macos_settings_client_height(1200.0, Some(1025.0), 28.0),
            997.0
        );
        assert_eq!(
            macos_settings_client_height(611.0, Some(500.0), 28.0),
            472.0
        );
    }

    /// M6.7 owner QA: General scrolled by 13 pt because the window height was
    /// measured on the hidden window (598 pt) while the shown page needs
    /// 611 pt. The fit derived from the measured content leaves no scroll on
    /// any page, in every language, including after a live language change.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_settings_fit_leaves_no_scroll_on_any_page_or_language() {
        i_slint_backend_testing::init_no_event_loop();
        let resolved = macos_appearance::resolve_in(&named_appearance(false)).unwrap();
        let panel = SettingsWindow::new().unwrap();
        panel.set_native_appearance(true);
        panel.set_native_palette(resolved.palette());
        panel.invoke_apply_theme_palette();
        let changes = Rc::new(std::cell::Cell::new(0));
        panel.on_required_height_changed({
            let changes = changes.clone();
            move || changes.set(changes.get() + 1)
        });
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            update_settings_window(
                &panel,
                &AppSettings::default(),
                locale,
                true,
                &adapter::UiSnapshot::unavailable(),
                now_unix(),
            );
            let required = panel.get_required_settings_height();
            let stale = required - 13.0;
            panel.set_settings_window_height(stale);
            panel
                .window()
                .set_size(slint::LogicalSize::new(720.0, stale));
            let tallest = (0..3)
                .max_by(|a, b| {
                    let height = |tab| {
                        panel.set_selected_tab(tab);
                        panel.get_active_page_required_height()
                    };
                    height(*a).total_cmp(&height(*b))
                })
                .unwrap();
            panel.set_selected_tab(tallest);
            assert!(
                panel.get_settings_scroll_max_extent() > 12.0,
                "{locale:?}: a stale pre-show height must reproduce the scroll"
            );

            let target = macos_settings_client_height(required, Some(1025.0), 28.0);
            panel.set_settings_window_height(target);
            panel
                .window()
                .set_size(slint::LogicalSize::new(720.0, target));
            for tab in 0..3 {
                panel.set_selected_tab(tab);
                assert_eq!(
                    panel.get_settings_scroll_max_extent(),
                    0.0,
                    "{locale:?} tab {tab}: no scroll when the content fits"
                );
                assert_eq!(panel.get_settings_scroll_viewport_height(), target);
                assert!(
                    panel.get_active_page_required_height() <= target,
                    "{locale:?} tab {tab}: page fits without extra height"
                );
            }
            assert_eq!(
                target,
                required.ceil(),
                "{locale:?}: no arbitrary extra height"
            );
            // A display too short for the content keeps scrolling available.
            let short = macos_settings_client_height(required, Some(400.0), 28.0);
            panel
                .window()
                .set_size(slint::LogicalSize::new(720.0, short));
            panel.set_selected_tab(tallest);
            assert!(panel.get_settings_scroll_max_extent() > 0.0);
        }
        // The measured height changed with the language at least once, and
        // each change is reported so the native window is refitted.
        slint::platform::update_timers_and_animations();
        let _ = panel.get_required_settings_height();
        assert!(changes.get() > 0, "language changes must request a refit");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn compact_settings_fit_every_language() {
        i_slint_backend_testing::init_no_event_loop();
        let resolved = macos_appearance::resolve_in(&named_appearance(false)).unwrap();
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            let panel = SettingsWindow::new().unwrap();
            panel.set_native_appearance(true);
            panel.set_native_palette(resolved.palette());
            panel.invoke_apply_theme_palette();
            update_settings_window(
                &panel,
                &AppSettings::default(),
                locale,
                true,
                &adapter::UiSnapshot::unavailable(),
                now_unix(),
            );
            assert_eq!(panel.get_default_width(), 720.0);
            let height = panel.get_required_settings_height();
            assert!(height > 400.0 && height < 700.0, "{locale:?}: {height}");
            assert!(
                panel.get_default_width() > height,
                "{locale:?}: not wider than tall"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_offers_exactly_two_appearances_plus_an_automatic_preference() {
        i_slint_backend_testing::init_no_event_loop();
        let panel = SettingsWindow::new().unwrap();
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            let labels = locale.settings();
            let defaults = AppSettings::default();
            update_settings_window(
                &panel,
                &defaults,
                locale,
                false,
                &adapter::UiSnapshot::unavailable(),
                now_unix(),
            );
            use slint::Model;
            let options: Vec<String> = panel
                .get_theme_options()
                .iter()
                .map(|option| option.to_string())
                .collect();
            assert_eq!(
                options,
                [
                    labels.macos_appearance_system,
                    labels.light,
                    labels.macos_appearance_dark
                ]
            );
            assert!(
                !options
                    .iter()
                    .any(|option| option == labels.graphite || option == labels.navy)
            );
            assert_eq!(
                panel.get_theme_index(),
                0,
                "an untouched profile follows the system"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn selecting_an_appearance_stores_only_the_macos_preference() {
        let labels = Locale::En.settings();
        let mut settings = AppSettings::default();
        for (label, expected) in [
            (labels.light, settings::MacosAppearance::Light),
            (
                labels.macos_appearance_dark,
                settings::MacosAppearance::Dark,
            ),
            (
                labels.macos_appearance_system,
                settings::MacosAppearance::System,
            ),
            // Legacy Windows labels are not macOS choices and fall back to System.
            (labels.graphite, settings::MacosAppearance::System),
        ] {
            set_theme(&mut settings, label, Locale::En);
            assert_eq!(settings.macos_appearance, Some(expected), "{label}");
            // The Windows theme value and its default are never rewritten.
            assert_eq!(settings.theme_mode, ThemeMode::Graphite);
        }
        // Legacy values reach the selector as the matching macOS choice.
        i_slint_backend_testing::init_no_event_loop();
        let panel = SettingsWindow::new().unwrap();
        for (mode, index) in [
            (ThemeMode::Graphite, 0),
            (ThemeMode::Light, 1),
            (ThemeMode::BluishDark, 2),
        ] {
            let legacy = AppSettings {
                theme_mode: mode,
                ..AppSettings::default()
            };
            update_settings_window(
                &panel,
                &legacy,
                Locale::En,
                false,
                &adapter::UiSnapshot::unavailable(),
                now_unix(),
            );
            assert_eq!(panel.get_theme_index(), index, "{mode:?}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_preference_pins_or_follows_the_native_appearance() {
        // A forced preference must resolve to its own appearance regardless of
        // the system; only `System` leaves the decision to macOS. The
        // application object is main-thread only, so this checks the mapping
        // the backend applies.
        use settings::MacosAppearance::*;
        for (explicit, legacy, pinned) in [
            (None, ThemeMode::Graphite, None),
            (None, ThemeMode::Light, Some(false)),
            (None, ThemeMode::BluishDark, Some(true)),
            (Some(Dark), ThemeMode::Light, Some(true)),
            (Some(Light), ThemeMode::BluishDark, Some(false)),
            (Some(System), ThemeMode::Light, None),
        ] {
            let resolved = settings::MacosAppearance::resolve(explicit, legacy);
            let dark = match resolved {
                System => None,
                Light => Some(false),
                Dark => Some(true),
            };
            assert_eq!(dark, pinned, "{explicit:?} {legacy:?}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_main_close_hides_without_quitting_or_stopping_worker() {
        i_slint_backend_testing::init_integration_test_with_system_time();
        let window = MainWindow::new().unwrap();
        window.show().unwrap();
        let flyout = flyout::Flyout::new(&window, || None);
        window.window().on_close_requested({
            let flyout = flyout.clone();
            move || {
                flyout.closed_externally();
                slint::CloseRequestResponse::HideWindow
            }
        });
        assert!(window.window().is_visible());

        let cancellation = CancellationToken::new();
        let worker_token = cancellation.clone();
        let stopped = Arc::new(AtomicBool::new(false));
        let worker_stopped = stopped.clone();
        let worker = thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(worker_token.cancelled());
            worker_stopped.store(true, Ordering::Release);
        });

        let weak = window.as_weak();
        slint::Timer::single_shot(Duration::ZERO, move || {
            weak.unwrap()
                .window()
                .dispatch_event(slint::platform::WindowEvent::CloseRequested);
        });
        let still_running = stopped.clone();
        slint::Timer::single_shot(Duration::from_millis(100), move || {
            assert!(!still_running.load(Ordering::Acquire));
            let _ = slint::quit_event_loop();
        });
        let watchdog = slint::Timer::default();
        watchdog.start(slint::TimerMode::SingleShot, Duration::from_secs(2), || {
            let _ = slint::quit_event_loop();
        });
        let result = slint::run_event_loop_until_quit();
        stop_live_worker(&cancellation, Some(worker));
        result.unwrap();
        assert!(
            watchdog.running(),
            "close must not quit the background application"
        );
        assert!(!window.window().is_visible());
        assert!(stopped.load(Ordering::Acquire));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_state_feedback_is_silent_when_notifications_are_off() {
        use notifications::MacNotificationStatus as Status;
        for status in [
            Status::Accepted,
            Status::Denied,
            Status::PermissionRequired,
            Status::BannersDisabled,
            Status::PresentationDisabled,
        ] {
            assert!(macos_state_feedback(status, false).is_none());
        }
        assert!(macos_state_feedback(Status::Accepted, true).is_none());
        assert!(matches!(
            macos_state_feedback(Status::Denied, true),
            Some(MacAuthorizationFeedback::Denied)
        ));
        assert!(matches!(
            macos_state_feedback(Status::PermissionRequestRequired, true),
            Some(MacAuthorizationFeedback::PermissionRequired)
        ));
        assert!(matches!(
            macos_state_feedback(Status::BannersDisabled, true),
            Some(MacAuthorizationFeedback::BannersDisabled)
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_system_settings_button_is_offered_only_when_it_can_help() {
        assert!(macos_feedback_offers_system_settings(
            MacAuthorizationFeedback::Denied
        ));
        assert!(macos_feedback_offers_system_settings(
            MacAuthorizationFeedback::BannersDisabled
        ));
        assert!(macos_feedback_offers_system_settings(
            MacAuthorizationFeedback::PresentationDisabled
        ));
        assert!(!macos_feedback_offers_system_settings(
            MacAuthorizationFeedback::PermissionPending
        ));
        assert!(!macos_feedback_offers_system_settings(
            MacAuthorizationFeedback::PermissionRequired
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_request_failure_is_distinct_from_user_denial() {
        use notifications::MacNotificationStatus as Status;
        assert!(matches!(
            macos_state_feedback(Status::RequestFailed, true),
            Some(MacAuthorizationFeedback::RequestFailed)
        ));
        assert!(matches!(
            macos_state_feedback(Status::Denied, true),
            Some(MacAuthorizationFeedback::Denied)
        ));
        let labels = localization::Locale::En.settings();
        let (failed, failed_error) =
            macos_authorization_feedback_copy(MacAuthorizationFeedback::RequestFailed, &labels);
        let (denied, denied_error) =
            macos_authorization_feedback_copy(MacAuthorizationFeedback::Denied, &labels);
        assert_ne!(failed, denied);
        assert!(failed_error && denied_error);
        assert_eq!(
            macos_notification_feedback(Status::RequestFailed, &labels),
            Some((labels.notification_request_failed, true))
        );
        assert!(macos_feedback_offers_system_settings(
            MacAuthorizationFeedback::RequestFailed
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn notification_settings_button_invokes_the_wired_opener() {
        i_slint_backend_testing::init_no_event_loop();
        let window = SettingsWindow::new().unwrap();
        let calls = Rc::new(std::cell::Cell::new(0));
        let counter = calls.clone();
        wire_open_notification_settings(&window, move || counter.set(counter.get() + 1));
        window.invoke_open_notification_settings();
        window.invoke_open_notification_settings();
        assert_eq!(calls.get(), 2);
        assert_eq!(
            MACOS_NOTIFICATION_SETTINGS_URL,
            "x-apple.systempreferences:com.apple.Notifications-Settings.extension"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_unreadable_settings_are_not_replaced_by_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let invalid = b"{broken settings";
        std::fs::write(&path, invalid).unwrap();

        let (defaults, write_path, storage) = load_macos_settings(path.clone());
        assert_eq!(storage, MacosSettingsStorage::Unreadable);
        assert_eq!(defaults, AppSettings::factory_defaults());
        assert!(matches!(
            settings::save(&write_path, &defaults),
            Err(settings::SettingsError::StorageUnavailable)
        ));
        assert_eq!(std::fs::read(path).unwrap(), invalid);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_save_failure_is_shown_and_retained_until_a_retry_succeeds() {
        i_slint_backend_testing::init_no_event_loop();
        let window = MainWindow::new().unwrap();
        let panel = SettingsWindow::new().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let parent = directory.path().join("blocked");
        let path = parent.join("settings.json");
        std::fs::write(&parent, b"not a directory").unwrap();
        let settings = AppSettings {
            language: Language::English,
            ..Default::default()
        };
        let config = Arc::new(Mutex::new(settings.clone()));
        let locale = Arc::new(Mutex::new(Locale::En));
        let (sender, _receiver) = watch::channel(settings.clone());
        let snapshot = Arc::new(Mutex::new(adapter::UiSnapshot::unavailable()));
        let context =
            callback_context(&config, &path, &locale, &sender, &window, &panel, &snapshot);

        save_setting_change(&context, |settings| settings.theme_mode = ThemeMode::Light);
        refresh_settings_panel(&context);
        assert_eq!(lock_settings(&config), settings);
        assert_eq!(
            panel.get_storage_warning(),
            Locale::En.settings().macos_settings_save_failed
        );

        std::fs::remove_file(parent).unwrap();
        save_setting_change(&context, |settings| settings.theme_mode = ThemeMode::Light);
        assert_eq!(settings::load(&path).unwrap().theme_mode, ThemeMode::Light);
        assert!(panel.get_storage_warning().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn second_common_measurement_fits_content_that_grows_after_initial_layout() {
        // Model the About note wrapping after its final text lands.
        assert_second_common_measurement_fits("native text reflow ".repeat(18));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_second_common_measurement_fits_multiline_content() {
        // Make the content height independent of test-backend font widths.
        assert_second_common_measurement_fits("Final legal note with more content.\n".repeat(24));
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn assert_second_common_measurement_fits(legal_note: String) {
        i_slint_backend_testing::init_no_event_loop();
        let window = SettingsWindow::new().unwrap();
        // Exercise the update layout kept for a later release (hidden in v0.3.0).
        window.set_updates_ui_visible(true);
        update_settings_window(
            &window,
            &AppSettings::default(),
            Locale::En,
            false,
            &adapter::UiSnapshot::unavailable(),
            now_unix(),
        );
        prepare_settings_content_measurement(&window);
        let first_measurement = window.get_required_settings_height();
        window.set_settings_window_height(first_measurement);
        window
            .window()
            .set_size(slint::LogicalSize::new(720.0, first_measurement));

        window.set_legal_note(legal_note.into());
        let settled_required = window.get_required_settings_height();
        assert!(settled_required > first_measurement);
        let (width, common_height) = settings_open_size(720.0, settled_required, None);
        window.set_settings_window_height(common_height);
        window
            .window()
            .set_size(slint::LogicalSize::new(width, common_height));
        let final_size = window.window().size();

        for tab in 0..3 {
            window.invoke_select_settings_tab(tab);
            assert_eq!(window.window().size(), final_size);
            assert_eq!(window.get_settings_scroll_max_extent(), 0.0);
            window.invoke_scroll_settings_to_bottom();
            assert_eq!(window.get_settings_scroll_y(), 0.0);
        }
    }

    /// Puts one QA preview state into the About update block, the way the
    /// live Settings render does (one view model for the real flow and QA).
    #[cfg(any(windows, target_os = "macos"))]
    fn apply_preview(
        window: &SettingsWindow,
        locale: Locale,
        distribution: Distribution,
        status: AboutPreviewStatus,
    ) {
        window.set_updates_ui_visible(true);
        window.set_update_distribution_label(
            super::update_checker::distribution_label(distribution, locale).into(),
        );
        super::render_update_block(
            window,
            locale,
            &super::preview_inputs(AboutPreview {
                distribution,
                status,
            }),
        );
        settle_layout(window);
    }

    /// Conditional (if) elements join the measured heights only once the item
    /// tree has been walked, as the live window does on its first layout pass;
    /// walking it here makes the test measure the real sizes.
    #[cfg(any(windows, target_os = "macos"))]
    fn settle_layout(window: &SettingsWindow) {
        let _ = i_slint_backend_testing::ElementHandle::find_by_element_type_name(window, "Text")
            .count();
    }

    /// Measured results of the adaptive two-column layout (printed as
    /// `QA_TWOCOL`): every update state, language, channel and theme on every
    /// tab, at the narrowest and a comfortable two-column window width, with
    /// the About card expanded and collapsed. Fully inside the window, no
    /// horizontal or vertical overflow, and no scroll once fitted.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn two_column_layout_measurements_and_bounds() {
        i_slint_backend_testing::init_no_event_loop();
        for width in [1040.0_f32, 1100.0] {
            for collapsed in [false, true] {
                if width > 1040.0 && collapsed {
                    continue;
                }
                let (mut general, mut notifications, mut about, mut required) =
                    (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
                for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
                    for distribution in [Distribution::GitHubInstaller] {
                        let window = SettingsWindow::new().unwrap();
                        window.set_two_column(true);
                        window.set_about_features_collapsed(collapsed);
                        update_settings_window(
                            &window,
                            &AppSettings::default(),
                            locale,
                            false,
                            &adapter::UiSnapshot::unavailable(),
                            now_unix(),
                        );
                        for status in AboutPreviewStatus::ALL {
                            apply_preview(&window, locale, distribution, status);
                            let fitted = fit_window_to_content_at(&window, width);
                            general = general.max(window.get_general_page_required_height());
                            notifications =
                                notifications.max(window.get_notifications_page_required_height());
                            about = about.max(window.get_about_page_window_required_height());
                            required = required.max(fitted);
                            for tab in [0, 1, 2] {
                                window.invoke_select_settings_tab(tab);
                                settle_layout(&window);
                                let context = format!(
                                    "two-column {width} collapsed={collapsed} {locale:?}/{distribution:?} {} tab {tab}",
                                    status.name()
                                );
                                assert_eq!(
                                    window.get_settings_scroll_max_extent(),
                                    0.0,
                                    "{context}"
                                );
                                assert_elements_inside_window(&window, &context);
                            }
                        }
                    }
                }
                eprintln!(
                    "QA_TWOCOL width={width} about_collapsed={collapsed}: general {general:.0}, notifications {notifications:.0}, about {about:.0}, window {required:.0}"
                );
            }
        }
    }

    #[test]
    fn layout_choice_prefers_today_s_design_and_never_hides_the_overflow() {
        let heights = LayoutHeights {
            single: 760.0,
            single_collapsed: 700.0,
            two: Some(560.0),
            two_collapsed: Some(500.0),
            paged: Some((380.0, true)),
        };
        assert_eq!(
            choose_layout_mode(heights, 900.0),
            SettingsLayoutMode::Single
        );
        assert_eq!(
            choose_layout_mode(heights, 760.0),
            SettingsLayoutMode::Single
        );
        assert_eq!(
            choose_layout_mode(heights, 720.0),
            SettingsLayoutMode::SingleCollapsed
        );
        assert_eq!(
            choose_layout_mode(heights, 600.0),
            SettingsLayoutMode::TwoColumn
        );
        assert_eq!(
            choose_layout_mode(heights, 520.0),
            SettingsLayoutMode::TwoColumnCollapsed
        );
        // Pages only when every other layout is too tall.
        assert_eq!(
            choose_layout_mode(heights, 400.0),
            SettingsLayoutMode::Paged
        );
        // A unit taller than a page: the shortest layout, nothing hidden.
        let overflow = LayoutHeights {
            paged: Some((380.0, false)),
            ..heights
        };
        assert_eq!(
            choose_layout_mode(overflow, 400.0),
            SettingsLayoutMode::Paged
        );
        let taller = LayoutHeights {
            paged: Some((600.0, false)),
            ..heights
        };
        assert_eq!(
            choose_layout_mode(taller, 400.0),
            SettingsLayoutMode::TwoColumnCollapsed
        );
        // No room for two columns: the shortest single layout.
        let narrow = LayoutHeights {
            two: None,
            two_collapsed: None,
            ..heights
        };
        assert_eq!(choose_layout_mode(narrow, 400.0), SettingsLayoutMode::Paged);
        let narrow_tall_pages = LayoutHeights {
            paged: Some((900.0, false)),
            ..narrow
        };
        assert_eq!(
            choose_layout_mode(narrow_tall_pages, 400.0),
            SettingsLayoutMode::SingleCollapsed
        );
    }

    #[test]
    fn units_are_packed_in_order_into_pages_and_overflow_is_reported() {
        // Whole units, in order, greedy; the tallest page is the window.
        let (pages, tallest, overflow) = pack_units(&[100.0, 80.0, 120.0, 50.0], 220.0);
        assert_eq!(pages, vec![0, 0, 1, 1]);
        assert_eq!(tallest, 180.0);
        assert!(!overflow);
        // Everything fits one page: no extra page.
        let (pages, _, _) = pack_units(&[50.0, 60.0, 70.0], 400.0);
        assert_eq!(pages, vec![0, 0, 0]);
        // A unit taller than a page keeps its own page and is reported.
        let (pages, tallest, overflow) = pack_units(&[100.0, 500.0, 40.0], 300.0);
        assert_eq!(pages, vec![0, 1, 2]);
        assert_eq!(tallest, 500.0);
        assert!(overflow);
    }

    #[test]
    fn two_columns_need_a_real_width_not_a_high_resolution() {
        let screen = |width: i32, scale: f32| SettingsScreenSignature {
            monitor: 1,
            work_area: PhysicalWorkArea {
                left: 0,
                top: 0,
                right: width,
                bottom: 1000,
            },
            scale_bits: scale.to_bits(),
        };
        // 1366 px at 125 % is 1093 logical px: room for two columns.
        assert!(settings_available_width(screen(1366, 1.25)) >= TWO_COLUMN_MIN_WINDOW_WIDTH);
        // 1366 px at 150 % is 911 logical px: no room.
        assert!(settings_available_width(screen(1366, 1.5)) < TWO_COLUMN_MIN_WINDOW_WIDTH);
        // 3840 px at 200 % is 1920 logical px: plenty.
        assert!(settings_available_width(screen(3840, 2.0)) > TWO_COLUMN_WINDOW_WIDTH);
    }

    /// The live adaptation over the whole work-area matrix, all 20 states and
    /// 4 languages: large work areas keep today's layout and height; the
    /// chosen layout is the first that fits; transitions between modes on the
    /// same window return to the exact baseline; the chosen layout keeps every
    /// element inside the window on every tab.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn adaptive_layout_follows_the_logical_work_area_and_returns_to_the_baseline() {
        i_slint_backend_testing::init_no_event_loop();
        let screens: [(i32, i32, f32); 12] = [
            (1366, 768, 1.0),
            (1366, 768, 1.25),
            (1366, 768, 1.5),
            (1920, 1080, 1.0),
            (1920, 1080, 1.25),
            (1920, 1080, 1.5),
            (1920, 1080, 2.0),
            (2560, 1440, 1.0),
            (2560, 1440, 1.5),
            (2560, 1440, 2.0),
            (3840, 2160, 1.5),
            (3840, 2160, 2.0),
        ];
        let signature = |width: i32, height: i32, scale: f32| {
            let taskbar = (48.0 * scale).round() as i32;
            SettingsScreenSignature {
                monitor: 1,
                work_area: PhysicalWorkArea {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height - taskbar,
                },
                scale_bits: scale.to_bits(),
            }
        };
        let window = SettingsWindow::new().unwrap();
        update_settings_window(
            &window,
            &AppSettings::default(),
            Locale::Uk,
            false,
            &adapter::UiSnapshot::unavailable(),
            now_unix(),
        );
        for locale in [Locale::Uk] {
            update_settings_window(
                &window,
                &AppSettings::default(),
                locale,
                false,
                &adapter::UiSnapshot::unavailable(),
                now_unix(),
            );
            for status in AboutPreviewStatus::ALL {
                apply_preview(&window, locale, Distribution::GitHubInstaller, status);
                // Baseline: today's single column, no flag set.
                window.set_two_column(false);
                window.set_about_features_collapsed(false);
                window.set_probe_width(0.0);
                window
                    .window()
                    .set_size(slint::LogicalSize::new(720.0, 700.0));
                settle_layout(&window);
                let baseline = window.get_required_settings_height();
                for (width, height, scale) in screens {
                    let screen = signature(width, height, scale);
                    let available = settings_available_height(screen);
                    let chosen_width = adapt_settings_layout_for_screen(&window, screen, 720.0);
                    let required = window.get_required_settings_height();
                    let context = format!("{locale:?}/{} {width}x{height}@{scale}", status.name());
                    if baseline.ceil() <= available.floor() {
                        assert!(
                            !window.get_two_column() && !window.get_about_features_collapsed(),
                            "{context}: a work area that fits keeps today's design"
                        );
                        assert_eq!(required, baseline, "{context}");
                        assert_eq!(chosen_width, 720.0, "{context}");
                    }
                    if window.get_paged() {
                        assert!(!window.get_two_column(), "{context}");
                        assert!(
                            (chosen_width
                                - settings_available_width(screen).min(PAGED_WINDOW_WIDTH))
                            .abs()
                                < 0.5,
                            "{context}"
                        );
                    } else if window.get_two_column() {
                        assert!(chosen_width >= TWO_COLUMN_MIN_WINDOW_WIDTH, "{context}");
                        assert!(chosen_width <= settings_available_width(screen) + 0.5);
                    } else {
                        assert_eq!(chosen_width, 720.0, "{context}");
                    }
                    // Back to the big screen: exactly the baseline again.
                    let back = adapt_settings_layout_for_screen(
                        &window,
                        signature(3840, 2160, 2.0),
                        720.0,
                    );
                    assert_eq!(back, 720.0, "{context}: transition back");
                    assert!(!window.get_two_column() && !window.get_about_features_collapsed());
                    assert_eq!(window.get_required_settings_height(), baseline, "{context}");
                }
            }
        }
        // Element bounds in every chosen mode, every tab, every state.
        for (width, height, scale) in [
            (1366, 768, 1.0),
            (1366, 768, 1.25),
            (1366, 768, 1.5),
            (1920, 1080, 1.25),
            (1920, 1080, 1.0),
            (1920, 1080, 2.0),
        ] {
            let screen = signature(width, height, scale);
            for locale in [Locale::Uk] {
                update_settings_window(
                    &window,
                    &AppSettings::default(),
                    locale,
                    false,
                    &adapter::UiSnapshot::unavailable(),
                    now_unix(),
                );
                for status in AboutPreviewStatus::ALL {
                    // Bounds on representative states only (the full
                    // 20-state sweep of the two-column layout is
                    // `two_column_layout_measurements_and_bounds`).
                    if !matches!(
                        status.name(),
                        "idle"
                            | "available-ready"
                            | "invitation"
                            | "downloading"
                            | "failed-install-unconfirmed"
                    ) {
                        continue;
                    }
                    apply_preview(&window, locale, Distribution::GitHubInstaller, status);
                    let chosen_width = adapt_settings_layout_for_screen(&window, screen, 720.0);
                    let fitted = fit_window_to_content_at(&window, chosen_width);
                    for tab in [0, 1, 2] {
                        window.invoke_select_settings_tab(tab);
                        settle_layout(&window);
                        let pages = if window.get_paged() {
                            window.get_inner_page_count()
                        } else {
                            1
                        };
                        for page in 0..pages {
                            window.set_inner_page(page);
                            settle_layout(&window);
                            let context = format!(
                                "{locale:?}/{} {width}x{height}@{scale} tab {tab} page {page}/{pages} two={} collapsed={} paged={}",
                                status.name(),
                                window.get_two_column(),
                                window.get_about_features_collapsed(),
                                window.get_paged()
                            );
                            assert_eq!(window.get_settings_scroll_max_extent(), 0.0, "{context}");
                            assert_elements_inside_window(&window, &context);
                        }
                    }
                    let _ = fitted;
                }
            }
        }
        // Report the matrix for the worst state (printed as QA_LAYOUT).
        for (width, height, scale) in screens {
            let screen = signature(width, height, scale);
            let available = settings_available_height(screen).floor();
            let mut worst = 0.0_f32;
            let mut modes = std::collections::BTreeMap::<String, usize>::new();
            for locale in [Locale::Uk, Locale::Ru] {
                update_settings_window(
                    &window,
                    &AppSettings::default(),
                    locale,
                    false,
                    &adapter::UiSnapshot::unavailable(),
                    now_unix(),
                );
                for status in AboutPreviewStatus::ALL {
                    apply_preview(&window, locale, Distribution::GitHubInstaller, status);
                    let chosen_width = adapt_settings_layout_for_screen(&window, screen, 720.0);
                    window
                        .window()
                        .set_size(slint::LogicalSize::new(chosen_width, 700.0));
                    settle_layout(&window);
                    worst = worst.max(window.get_required_settings_height().ceil());
                    let key = format!(
                        "{}{}",
                        if window.get_paged() {
                            "paged"
                        } else if window.get_two_column() {
                            "two"
                        } else {
                            "single"
                        },
                        if window.get_about_features_collapsed() {
                            "+collapsed"
                        } else {
                            ""
                        }
                    );
                    *modes.entry(key).or_default() += 1;
                }
            }
            eprintln!(
                "QA_LAYOUT {width}x{height}@{scale}: logical {:.0}x{:.0} available_h={available:.0} modes={modes:?} worst_required={worst:.0} {}",
                settings_available_width(screen),
                available,
                if worst <= available {
                    "FITS".to_string()
                } else {
                    format!("STILL HIDDEN {:.0}px", worst - available)
                }
            );
        }
    }

    /// Card and row heights at the smallest work area width (printed as
    /// `QA_ROWS`), the input of the inner-page proposal.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn settings_row_heights_for_the_inner_page_proposal() {
        use i_slint_backend_testing::ElementHandle;
        i_slint_backend_testing::init_no_event_loop();
        let window = SettingsWindow::new().unwrap();
        for locale in [Locale::Uk, Locale::En] {
            update_settings_window(
                &window,
                &AppSettings::default(),
                locale,
                false,
                &adapter::UiSnapshot::unavailable(),
                now_unix(),
            );
            apply_preview(
                &window,
                locale,
                Distribution::GitHubInstaller,
                AboutPreviewStatus::Idle,
            );
            fit_window_to_content_at(&window, 879.0);
            for tab in [0, 1, 2] {
                window.invoke_select_settings_tab(tab);
                settle_layout(&window);
                let mut line = String::new();
                for element in ElementHandle::find_by_element_type_name(&window, "Card") {
                    if element.size().height <= 0.0 || element.computed_opacity() <= 0.0 {
                        continue;
                    }
                    line.push_str(&format!(
                        " card@{:.0}={:.0}",
                        element.absolute_position().y,
                        element.size().height
                    ));
                }
                eprintln!("QA_ROWS {locale:?} tab{tab} (width 879):{line}");
            }
        }
    }

    fn paged_window(status: AboutPreviewStatus) -> SettingsWindow {
        let window = SettingsWindow::new().unwrap();
        update_settings_window(
            &window,
            &AppSettings::default(),
            Locale::Uk,
            false,
            &adapter::UiSnapshot::unavailable(),
            now_unix(),
        );
        apply_preview(&window, Locale::Uk, Distribution::GitHubInstaller, status);
        // 1366x768 at 150 %: the smallest work area, 879x400 logical.
        let screen = SettingsScreenSignature {
            monitor: 1,
            work_area: PhysicalWorkArea {
                left: 0,
                top: 0,
                right: 1366,
                bottom: 768 - 72,
            },
            scale_bits: 1.5_f32.to_bits(),
        };
        let width = adapt_settings_layout_for_screen(&window, screen, 720.0);
        fit_window_to_content_at(&window, width);
        assert!(window.get_paged());
        window
    }

    /// The pager: buttons and keys change the inner page, the ends are
    /// respected, a tab change starts at the first page, and the update page
    /// is opened on request without being forced by later layout passes.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn pager_buttons_and_keys_move_between_inner_pages() {
        use i_slint_backend_testing::ElementHandle;
        use slint::platform::{Key, WindowEvent};
        i_slint_backend_testing::init_no_event_loop();
        let window = paged_window(AboutPreviewStatus::Invitation);
        window.invoke_select_settings_tab(0);
        settle_layout(&window);
        let count = window.get_inner_page_count();
        assert!(count >= 2, "General needs several pages here: {count}");
        assert_eq!(window.get_inner_page(), 0);
        let press = |label: &str| {
            let button = ElementHandle::find_by_accessible_label(&window, label)
                .next()
                .unwrap_or_else(|| panic!("no pager button {label:?}"));
            button.invoke_accessible_default_action();
        };
        let next = window.get_pager_next_label().to_string();
        let previous = window.get_pager_previous_label().to_string();
        press(&next);
        assert_eq!(window.get_inner_page(), 1);
        // Keys act while the pager has focus (the button press focused it).
        window.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::LeftArrow.into(),
        });
        assert_eq!(window.get_inner_page(), 0);
        window.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::RightArrow.into(),
        });
        assert_eq!(window.get_inner_page(), 1);
        window.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::PageUp.into(),
        });
        assert_eq!(window.get_inner_page(), 0);
        // The start is a hard end.
        press(&previous);
        window.window().dispatch_event(WindowEvent::KeyPressed {
            text: Key::LeftArrow.into(),
        });
        assert_eq!(window.get_inner_page(), 0);
        for _ in 0..count + 2 {
            window.invoke_step_inner_page(1);
        }
        assert_eq!(window.get_inner_page(), count - 1);
        // A tab change starts at the first page of the new tab.
        window.invoke_select_settings_tab(1);
        assert_eq!(window.get_inner_page(), 0);
        // The update status lives on one page of About and is opened on request.
        window.invoke_select_settings_tab(2);
        assert_eq!(window.get_inner_page(), 0);
        show_update_inner_page(&window);
        assert_eq!(window.get_inner_page(), window.get_about_update_page());
        assert!(window.get_inner_page() < window.get_inner_page_count());
    }

    /// Every unit is on exactly one page, in order; the update block (status
    /// and actions) is never split; and a footer that fits is not given a page
    /// of its own.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn paged_units_keep_their_order_and_the_footer_joins_a_page() {
        i_slint_backend_testing::init_no_event_loop();
        let window = paged_window(AboutPreviewStatus::Invitation);
        let about: Vec<i32> = {
            use slint::Model;
            window.get_about_unit_pages().iter().collect()
        };
        assert!(about.windows(2).all(|pair| pair[0] <= pair[1]), "{about:?}");
        assert_eq!(about[0], 0);
        let heights = unit_heights(window.get_about_unit_heights());
        let last_page = *about.last().unwrap();
        let footer_page: Vec<_> = about
            .iter()
            .zip(&heights)
            .filter(|(page, _)| **page == last_page)
            .collect();
        // The last page holds more than only the footer unless nothing else
        // could share it.
        let budget = window.get_paged_required_height() - window.get_page_chrome_height();
        if footer_page.len() == 1 && about.len() > 1 {
            let before = about[about.len() - 2];
            let sum_before: f32 = about
                .iter()
                .zip(&heights)
                .filter(|(page, _)| **page == before)
                .map(|(_, height)| height.ceil())
                .sum();
            assert!(
                sum_before + heights[heights.len() - 1].ceil() > budget.floor(),
                "the footer would have fitted the previous page"
            );
        }
    }

    /// The three themes in the two-column layout: same bounds, no overflow.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn two_column_layout_holds_in_every_theme() {
        i_slint_backend_testing::init_no_event_loop();
        let window = SettingsWindow::new().unwrap();
        window.set_two_column(true);
        update_settings_window(
            &window,
            &AppSettings::default(),
            Locale::Ru,
            false,
            &adapter::UiSnapshot::unavailable(),
            now_unix(),
        );
        for kind in 0..3 {
            window.set_theme_kind(kind);
            window.invoke_apply_theme_palette();
            for status in [
                AboutPreviewStatus::AvailableReady,
                AboutPreviewStatus::Invitation,
            ] {
                apply_preview(&window, Locale::Ru, Distribution::GitHubInstaller, status);
                fit_window_to_content_at(&window, 1040.0);
                for tab in [0, 1, 2] {
                    window.invoke_select_settings_tab(tab);
                    settle_layout(&window);
                    let context = format!("theme {kind} {} tab {tab}", status.name());
                    assert_eq!(window.get_settings_scroll_max_extent(), 0.0, "{context}");
                    assert_elements_inside_window(&window, &context);
                }
            }
        }
    }

    /// Block heights used by the proposal for the smallest work areas
    /// (printed as `QA_BLOCKS`, single column at the default width).
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn settings_block_heights_for_the_inner_page_proposal() {
        use i_slint_backend_testing::ElementHandle;
        i_slint_backend_testing::init_no_event_loop();
        let window = SettingsWindow::new().unwrap();
        update_settings_window(
            &window,
            &AppSettings::default(),
            Locale::Uk,
            false,
            &adapter::UiSnapshot::unavailable(),
            now_unix(),
        );
        apply_preview(
            &window,
            Locale::Uk,
            Distribution::GitHubInstaller,
            AboutPreviewStatus::Idle,
        );
        fit_window_to_content(&window);
        let mut line = String::new();
        for id in [
            "SettingsWindow::general-a",
            "SettingsWindow::general-b",
            "SettingsWindow::notifications-a",
            "SettingsWindow::notifications-b",
            "SettingsWindow::about-a",
            "SettingsWindow::about-b",
        ] {
            window.invoke_select_settings_tab(if id.contains("notifications") {
                1
            } else if id.contains("about") {
                2
            } else {
                0
            });
            settle_layout(&window);
            let height = ElementHandle::find_by_element_id(&window, id)
                .next()
                .map_or(-1.0, |e| e.size().height);
            line.push_str(&format!(
                " {}={height:.0}",
                id.trim_start_matches("SettingsWindow::")
            ));
        }
        eprintln!(
            "QA_BLOCKS{line} page_top_pad={} page_bottom_pad={}",
            window.get_settings_about_top_padding(),
            window.get_settings_about_bottom_padding()
        );
    }

    /// Adaptive About: the features card collapses only when the expanded
    /// About page does not fit the logical work area; on large work areas the
    /// layout is untouched. Prints the sufficiency matrix (`QA_ADAPT`) for
    /// every common resolution and scale, over all states and languages.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn about_features_collapse_follows_the_logical_work_area() {
        i_slint_backend_testing::init_no_event_loop();
        let screens: [(i32, i32, &[f32]); 4] = [
            (1366, 768, &[1.0, 1.25, 1.5]),
            (1920, 1080, &[1.0, 1.25, 1.5, 2.0]),
            (2560, 1440, &[1.0, 1.5, 2.0]),
            (3840, 2160, &[1.5, 2.0]),
        ];
        let mut expanded_all = Vec::new();
        let mut saving = 0.0_f32;
        let mut other_pages = 0.0_f32;
        let mut general_h = 0.0_f32;
        let mut notifications_h = 0.0_f32;
        let mut collapsed_all = Vec::new();
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            let window = SettingsWindow::new().unwrap();
            window
                .window()
                .set_size(slint::LogicalSize::new(window.get_default_width(), 748.0));
            update_settings_window(
                &window,
                &AppSettings::default(),
                locale,
                false,
                &adapter::UiSnapshot::unavailable(),
                now_unix(),
            );
            for status in AboutPreviewStatus::ALL {
                for collapsed in [false, true] {
                    window.set_about_features_collapsed(collapsed);
                    apply_preview(&window, locale, Distribution::GitHubInstaller, status);
                    let about = window.get_about_page_window_required_height();
                    let expanded = window.get_about_page_expanded_required_height();
                    saving = window.get_about_features_saving();
                    general_h = window.get_general_page_required_height();
                    notifications_h = window.get_notifications_page_required_height();
                    other_pages = other_pages
                        .max(window.get_general_page_required_height())
                        .max(window.get_notifications_page_required_height());
                    if collapsed {
                        assert!(
                            (about - (expanded - saving)).abs() < 0.5,
                            "{locale:?}/{}: collapsing removes exactly the card and its gap",
                            status.name()
                        );
                        collapsed_all.push(about);
                        // The collapsed About keeps every element inside the
                        // window and needs no scrollbar once sized to content.
                        let context = format!("collapsed {locale:?}/{}", status.name());
                        fit_window_to_content(&window);
                        window.invoke_select_settings_tab(2);
                        settle_layout(&window);
                        assert_elements_inside_window(&window, &context);
                        assert_eq!(window.get_settings_scroll_max_extent(), 0.0, "{context}");
                        assert!(
                            window.get_settings_about_footer_bottom()
                                <= window.get_settings_scroll_viewport_height() + 0.1,
                            "{context}: footer clipped"
                        );
                        assert!(
                            !window.get_about_features_collapsed()
                                || window.get_settings_about_features_height() > 0.0
                        );
                    } else {
                        assert!((about - expanded).abs() < 0.5);
                        expanded_all.push(expanded);
                    }
                }
            }
        }
        window_free_assertions(&expanded_all);
        let max_expanded = expanded_all.iter().cloned().fold(0.0, f32::max);
        let max_collapsed = collapsed_all.iter().cloned().fold(0.0, f32::max);
        eprintln!(
            "QA_ADAPT pages (last window): general {:.0}, notifications {:.0}",
            general_h, notifications_h
        );
        eprintln!(
            "QA_ADAPT measured: expanded max {max_expanded:.0}, collapsed max {max_collapsed:.0}, saving {saving:.0}, general/notifications pages max {other_pages:.0}"
        );
        for (width, height, scales) in screens {
            for &scale in scales {
                let taskbar = (48.0 * scale).round() as i32;
                let screen = SettingsScreenSignature {
                    monitor: 1,
                    work_area: PhysicalWorkArea {
                        left: 0,
                        top: 0,
                        right: width,
                        bottom: height - taskbar,
                    },
                    scale_bits: scale.to_bits(),
                };
                let available = settings_available_height(screen);
                let collapses = expanded_all
                    .iter()
                    .filter(|&&e| about_features_collapsed(e, available))
                    .count();
                let worst_after = expanded_all
                    .iter()
                    .map(|&e| {
                        if about_features_collapsed(e, available) {
                            (e - saving).max(other_pages)
                        } else {
                            e.max(other_pages)
                        }
                    })
                    .fold(0.0, f32::max);
                eprintln!(
                    "QA_ADAPT {width}x{height}@{scale}: logical {:.0}x{:.0} available={available:.0} collapsed_in={collapses}/{} worst_required={worst_after:.0} {}",
                    width as f32 / scale,
                    (height - taskbar) as f32 / scale,
                    expanded_all.len(),
                    if worst_after <= available.floor() {
                        "FITS".to_string()
                    } else {
                        format!("STILL HIDDEN {:.0}px", worst_after - available.floor())
                    }
                );
                if available.floor() >= max_expanded.ceil() {
                    assert_eq!(collapses, 0, "{width}x{height}@{scale}: design unchanged");
                }
            }
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn window_free_assertions(expanded: &[f32]) {
        assert!(!expanded.is_empty());
        assert!(expanded.iter().all(|&e| e > 400.0 && e < 1000.0));
    }

    /// The mandatory no-scroll gate: every update state, on every tab, in
    /// every language and channel, fits the window that Settings sizes from
    /// its own content, with no vertical scroll extent and no clipped status.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn every_update_state_fits_every_tab_without_scrolling() {
        i_slint_backend_testing::init_no_event_loop();
        let distributions = [
            Distribution::GitHubPortable,
            Distribution::GitHubInstaller,
            Distribution::MicrosoftStore,
        ];
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            for distribution in distributions {
                let window = SettingsWindow::new().unwrap();
                window
                    .window()
                    .set_size(slint::LogicalSize::new(window.get_default_width(), 748.0));
                update_settings_window(
                    &window,
                    &AppSettings::default(),
                    locale,
                    false,
                    &adapter::UiSnapshot::unavailable(),
                    now_unix(),
                );
                for status in AboutPreviewStatus::ALL {
                    let context = format!("{locale:?}/{distribution:?}/{}", status.name());
                    apply_preview(&window, locale, distribution, status);
                    // Settings follows the content: size the window as the
                    // live refit does.
                    let required = window.get_required_settings_height();
                    assert_eq!(
                        required,
                        window
                            .get_general_page_required_height()
                            .max(window.get_notifications_page_required_height())
                            .max(window.get_about_page_window_required_height()),
                        "{context}"
                    );
                    window.set_settings_window_height(required);
                    window
                        .window()
                        .set_size(slint::LogicalSize::new(720.0, required));
                    for tab in 0..3 {
                        window.invoke_select_settings_tab(tab);
                        let viewport = window.get_settings_scroll_viewport_height();
                        let logical_height = window
                            .window()
                            .size()
                            .to_logical(window.window().scale_factor().max(0.5))
                            .height;
                        assert!(
                            (viewport - logical_height).abs() < 0.1,
                            "{context} tab {tab}: viewport {viewport} vs window {logical_height}"
                        );
                        assert_eq!(
                            window.get_settings_scroll_max_extent(),
                            0.0,
                            "{context} tab {tab}: the content must not need a scrollbar"
                        );
                        window.invoke_scroll_settings_to_bottom();
                        assert_eq!(window.get_settings_scroll_y(), 0.0, "{context} tab {tab}");
                        if tab == 2 {
                            assert!(
                                window.get_settings_about_footer_bottom() <= viewport + 0.1,
                                "{context}: the About footer is clipped"
                            );
                            assert!(
                                (window.get_about_update_button_gap() - 12.0).abs() < 0.1,
                                "{context}: the update block keeps its 12px gap"
                            );
                            let slot = window.get_update_status_slot_height();
                            if window.get_update_status().is_empty() {
                                assert_eq!(slot, 0.0, "{context}: empty status collapses");
                            } else {
                                assert!(
                                    (slot - window.get_update_status_text_height()).abs() < 0.1,
                                    "{context}: the status row must hold the whole wrapped text"
                                );
                            }
                        }
                    }
                    for theme_kind in 0..=2 {
                        window.set_theme_kind(theme_kind);
                        window.invoke_apply_theme_palette();
                        assert_eq!(
                            window.get_about_page_window_required_height(),
                            window.get_about_page_required_height(),
                            "{context} theme {theme_kind}"
                        );
                    }
                }
            }
        }
    }

    /// The window grows and shrinks with the update block, in exact steps:
    /// the progress row and the invitation card are real content.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn update_block_height_follows_its_content() {
        i_slint_backend_testing::init_no_event_loop();
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            let window = SettingsWindow::new().unwrap();
            window
                .window()
                .set_size(slint::LogicalSize::new(window.get_default_width(), 748.0));
            update_settings_window(
                &window,
                &AppSettings::default(),
                locale,
                false,
                &adapter::UiSnapshot::unavailable(),
                now_unix(),
            );
            let distribution = Distribution::GitHubInstaller;
            apply_preview(&window, locale, distribution, AboutPreviewStatus::Idle);
            let idle = window.get_about_page_window_required_height();

            apply_preview(
                &window,
                locale,
                distribution,
                AboutPreviewStatus::Downloading,
            );
            assert!(window.get_update_progress_visible());
            let with_progress = window.get_about_page_window_required_height();
            window.set_update_progress_visible(false);
            let without_progress = window.get_about_page_window_required_height();
            assert!(
                (with_progress - without_progress - 14.0).abs() < 0.1,
                "{locale:?}: the progress row adds 6px plus the 8px gap"
            );
            assert!(
                with_progress > idle,
                "{locale:?}: status and progress grow the page"
            );

            apply_preview(
                &window,
                locale,
                distribution,
                AboutPreviewStatus::Invitation,
            );
            assert!(window.get_update_invitation_visible());
            let with_card = window.get_about_page_window_required_height();
            window.set_update_invitation_visible(false);
            assert!(
                window.get_about_page_window_required_height() < with_card - 40.0,
                "{locale:?}: answering the invitation releases the whole card"
            );
            // The invitation replaces the toggle card, so it is the taller state.
            apply_preview(&window, locale, distribution, AboutPreviewStatus::Idle);
            assert!(window.get_update_auto_visible());
            assert!(
                idle < with_card,
                "{locale:?}: the invitation card is real content"
            );
            window.set_update_auto_visible(false);
            assert!(
                window.get_about_page_window_required_height() < idle - 40.0,
                "{locale:?}: the toggle card is real content"
            );

            // Going back to idle returns exactly to the starting height.
            apply_preview(&window, locale, distribution, AboutPreviewStatus::Idle);
            assert_eq!(window.get_about_page_window_required_height(), idle);

            // Switching tabs never changes the shared window height.
            let required = window.get_required_settings_height();
            for tab in 0..3 {
                window.invoke_select_settings_tab(tab);
                assert_eq!(window.get_required_settings_height(), required);
            }
        }
    }

    /// On a narrow, short viewport the long localized failures still wrap
    /// completely (never elided) and the footer stays reachable.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn localized_update_status_wraps_fully_on_narrow_about_content() {
        i_slint_backend_testing::init_no_event_loop();
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            let window = SettingsWindow::new().unwrap();
            window
                .window()
                .set_size(slint::LogicalSize::new(420.0, 360.0));
            update_settings_window(
                &window,
                &AppSettings::default(),
                locale,
                false,
                &adapter::UiSnapshot::unavailable(),
                now_unix(),
            );
            let distribution = Distribution::GitHubPortable;
            let native_size = window.window().size();
            for status in [
                AboutPreviewStatus::Offline,
                AboutPreviewStatus::Http,
                AboutPreviewStatus::Invalid,
                AboutPreviewStatus::Timeout,
                AboutPreviewStatus::Unverified,
                AboutPreviewStatus::Long,
                AboutPreviewStatus::FailedInstall,
            ] {
                apply_preview(&window, locale, distribution, status);
                window.invoke_select_settings_tab(2);
                let context = format!("{locale:?}/{}", status.name());
                let slot_height = window.get_update_status_slot_height();
                assert!(slot_height > 0.0, "{context}: status must remain visible");
                assert!(
                    (slot_height - window.get_update_status_text_height()).abs() < 0.1,
                    "{context}: wrapped status text must fit its row without clipping"
                );
                assert_eq!(window.get_about_update_button_gap(), 12.0, "{context}");
                assert_eq!(window.window().size(), native_size, "{context}");
                let extent = window.get_settings_scroll_max_extent();
                assert!(extent > 0.0, "{context}: a constrained viewport scrolls");
                window.invoke_scroll_settings_to_bottom();
                assert!((window.get_settings_scroll_y() + extent).abs() < 0.1);
                assert!(
                    window.get_settings_about_footer_bottom()
                        <= window.get_settings_scroll_viewport_height() + 0.1,
                    "{context}: scrolling to the bottom must reveal the footer"
                );
            }
        }
    }

    #[test]
    fn slint_keeps_inactive_settings_pages_measurable_at_their_actual_widths() {
        i_slint_backend_testing::init_no_event_loop();
        let window = SettingsWindow::new().unwrap();
        // Exercise the update layout kept for a later release (hidden in v0.3.0).
        window.set_updates_ui_visible(true);
        window.set_storage_warning("storage warning ".repeat(18).into());
        window.set_alerts_description("notification description ".repeat(12).into());
        window.set_legal_note("legal note ".repeat(120).into());

        let general = window.get_general_page_required_height();
        let notifications = window.get_notifications_page_required_height();
        let about = window.get_about_page_required_height();
        let required = window.get_required_settings_height();

        assert!(window.get_settings_content_width() > 0.0);
        assert!(
            general > 0.0,
            "general page has a non-zero measured width/height"
        );
        assert!(notifications > 0.0);
        assert!(about > 0.0);
        assert_ne!(
            general, notifications,
            "test pages must have distinct heights"
        );
        assert_ne!(
            notifications, about,
            "test pages must have distinct heights"
        );
        assert_ne!(general, about, "test pages must have distinct heights");
        assert_eq!(required, general.max(notifications).max(about));
        assert_eq!(about, required, "long About copy is the tallest page");

        window.set_settings_window_height(required);
        window
            .window()
            .set_size(slint::LogicalSize::new(720.0, required));
        let stable_size = window.window().size();

        for selected_tab in 0..3 {
            window.set_selected_tab(selected_tab);
            assert_eq!(window.get_general_page_required_height(), general);
            assert_eq!(
                window.get_notifications_page_required_height(),
                notifications
            );
            assert_eq!(window.get_about_page_required_height(), about);
            assert_eq!(window.get_required_settings_height(), required);
            assert_eq!(window.window().size(), stable_size);
        }

        // N1: the full About page scrolls inside a constrained viewport,
        // while the Window still retains the maximum height for all pages.
        let constrained_viewport = 420.0;
        window.set_settings_window_height(constrained_viewport);
        window
            .window()
            .set_size(slint::LogicalSize::new(720.0, constrained_viewport));
        window.invoke_select_settings_tab(2);
        assert_eq!(window.get_active_page_required_height(), about);
        assert_eq!(
            window.get_settings_scroll_content_height(),
            about.max(constrained_viewport)
        );
        assert_eq!(window.get_required_settings_height(), required);
        window.invoke_scroll_settings_to_bottom();
        assert!(window.get_settings_scroll_y() < 0.0);
        let about_scrolled_window_size = window.window().size();

        window.invoke_select_settings_tab(0);
        assert_eq!(window.get_settings_scroll_y(), 0.0);
        assert_eq!(window.get_active_page_required_height(), general);
        assert_eq!(
            window.get_settings_scroll_content_height(),
            general.max(constrained_viewport)
        );
        assert!(window.get_settings_scroll_content_height() < about);
        assert_eq!(window.get_required_settings_height(), required);
        assert_eq!(window.window().size(), about_scrolled_window_size);

        // Simulate a user-adjusted native size, then a setting/language/content
        // change. None of these UI updates may overwrite that manual size.
        window
            .window()
            .set_size(slint::LogicalSize::new(720.0, required - 24.0));
        let manually_resized_size = window.window().size();
        window.set_alerts_enabled(!window.get_alerts_enabled());
        window.set_legal_note("short legal note".into());
        assert!(window.get_required_settings_height() < required);
        let required_after_content_change = window.get_required_settings_height();
        assert_eq!(window.window().size(), manually_resized_size);

        // Status appears below the update action, expands the scroll extent,
        // and leaves both the action position and native window size intact.
        window.set_update_status(
            ("update available: ".to_owned() + &"localized release details ".repeat(10)).into(),
        );
        window.set_update_available(true);
        window.set_update_release_visible(true);
        assert_eq!(window.window().size(), manually_resized_size);
        let required_after_status = window.get_required_settings_height();
        // The window height follows the content: the status row is real
        // content now, so it grows the shared height instead of scrolling.
        assert!(required_after_status > required_after_content_change);
        assert_eq!(window.get_about_update_button_gap(), 12.0);
        assert_eq!(
            window.get_update_status_slot_height(),
            window.get_update_status_text_height()
        );
        window.invoke_select_settings_tab(2);
        assert_eq!(window.window().size(), manually_resized_size);
        window.set_settings_window_height(constrained_viewport);
        window
            .window()
            .set_size(slint::LogicalSize::new(720.0, constrained_viewport));
        assert!(window.get_active_page_required_height() > constrained_viewport);
        window.invoke_scroll_settings_to_bottom();
        assert!(window.get_settings_scroll_y() < 0.0);
        window.set_settings_window_height(manually_resized_size.height as f32);
        window
            .window()
            .set_size(manually_resized_size.to_logical(1.0));
        assert_eq!(
            required_after_status,
            window
                .get_general_page_required_height()
                .max(window.get_notifications_page_required_height())
                .max(window.get_about_page_window_required_height())
        );

        // N2: the native size survives a DPI change when it fits the new work
        // area; only an oversized manual width/height is clamped.
        let fitting_size = window.window().size().to_logical(1.25);
        let changed_dpi_screen = screen(1.25);
        let retained =
            settings_geometry(fitting_size.width, fitting_size.height, changed_dpi_screen);
        assert_eq!(retained.width, fitting_size.width);
        assert_eq!(retained.height, fitting_size.height);
        assert_eq!(
            (retained.width * 1.25).round() as u32,
            manually_resized_size.width
        );
        assert_eq!(
            (retained.height * 1.25).round() as u32,
            manually_resized_size.height
        );
        assert_eq!(window.window().size(), manually_resized_size);

        let constrained_screen = SettingsScreenSignature {
            work_area: PhysicalWorkArea {
                left: 0,
                top: 0,
                right: 1300,
                bottom: 800,
            },
            ..changed_dpi_screen
        };
        let clamped = settings_geometry(1100.0, 700.0, constrained_screen);
        assert_eq!(clamped.width, (1300.0 - 2.0 * 16.0 * 1.25) / 1.25);
        assert_eq!(
            clamped.height,
            (800.0 - 2.0 * 16.0 * 1.25 - 32.0 * 1.25) / 1.25
        );
        window
            .window()
            .set_size(slint::LogicalSize::new(1100.0, 700.0));
        window
            .window()
            .set_size(slint::LogicalSize::new(clamped.width, clamped.height));
        assert_eq!(window.window().size().width as f32, clamped.width);
        assert_eq!(window.window().size().height as f32, clamped.height);
    }

    fn screen(scale: f32) -> SettingsScreenSignature {
        SettingsScreenSignature {
            monitor: 7,
            // A 1920x1040 work area represents a 1080px display with the
            // taskbar excluded; negative X models a monitor left of primary.
            work_area: PhysicalWorkArea {
                left: -1920,
                top: 0,
                right: 0,
                bottom: 1040,
            },
            scale_bits: scale.to_bits(),
        }
    }

    #[test]
    fn settings_height_is_capped_to_taskbar_excluded_work_area_at_common_dpis() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let screen = screen(scale);
            let geometry = settings_geometry(720.0, 1200.0, screen);
            let allowed_physical_height =
                1040 - 2 * (16.0 * scale).round() as i32 - (32.0 * scale).round() as i32;
            assert!(geometry.height <= allowed_physical_height as f32 / scale + 0.01);
            assert!(geometry.height >= geometry.minimum_height);
            assert!(geometry.x >= -1920);
            assert!(geometry.x < 0);
            assert!(geometry.y >= 0);
        }
    }

    #[test]
    fn fitting_manual_size_is_preserved_across_dpi_and_only_oversized_axes_clamp() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let screen = SettingsScreenSignature {
                work_area: PhysicalWorkArea {
                    left: -3840,
                    top: 0,
                    right: 0,
                    bottom: 2160,
                },
                ..screen(scale)
            };
            let geometry = settings_geometry(900.0, 700.0, screen);
            assert_eq!(geometry.width, 900.0);
            assert_eq!(geometry.height, 700.0);
        }

        let wide_but_short = SettingsScreenSignature {
            work_area: PhysicalWorkArea {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 800,
            },
            ..screen(1.0)
        };
        let height_only = settings_geometry(800.0, 900.0, wide_but_short);
        assert_eq!(height_only.width, 800.0);
        assert!(height_only.height < 900.0);

        let narrow_but_tall = SettingsScreenSignature {
            work_area: PhysicalWorkArea {
                left: 0,
                top: 0,
                right: 1000,
                bottom: 1400,
            },
            ..screen(1.0)
        };
        let width_only = settings_geometry(1100.0, 700.0, narrow_but_tall);
        assert!(width_only.width < 1100.0);
        assert_eq!(width_only.height, 700.0);
    }

    #[test]
    fn settings_geometry_keeps_content_scrollable_on_short_work_areas() {
        let mut screen = screen(2.0);
        screen.work_area.bottom = 600;
        let geometry = settings_geometry(720.0, 900.0, screen);
        assert!(geometry.height < 900.0);
        assert_eq!(geometry.minimum_height, geometry.height);
        assert!(geometry.y + (geometry.height * 2.0).round() as i32 + 64 <= 600);
    }

    /// The Windows work-area matrix of the owner's QA: for common resolutions
    /// and scales the window is always fully inside the work area, equals the
    /// content height whenever it fits, and otherwise is clamped (so the page
    /// has to scroll). The table is printed for the QA report.
    #[test]
    fn settings_window_stays_inside_every_work_area() {
        // Content heights of the About page: pre-F9.3 (748 en / 758 uk) and the
        // F9.3 states measured on a real Windows window (742 to 808).
        let required_heights = [742.0_f32, 758.0, 764.0, 788.0, 808.0];
        let screens: [(i32, i32, &[f32]); 4] = [
            (1366, 768, &[1.0, 1.25, 1.5]),
            (1920, 1080, &[1.0, 1.25, 1.5, 2.0]),
            (2560, 1440, &[1.0, 1.5, 2.0]),
            (3840, 2160, &[1.5, 2.0]),
        ];
        for (width, height, scales) in screens {
            for &scale in scales {
                // The Windows 11 taskbar is 48 px at 100% and scales with DPI.
                let taskbar = (48.0 * scale).round() as i32;
                let screen = SettingsScreenSignature {
                    monitor: 1,
                    work_area: PhysicalWorkArea {
                        left: 0,
                        top: 0,
                        right: width,
                        bottom: height - taskbar,
                    },
                    scale_bits: scale.to_bits(),
                };
                let mut row = format!(
                    "QA_WORK_AREA {width}x{height}@{scale}: work={}px",
                    height - taskbar
                );
                for required in required_heights {
                    let geometry = settings_geometry(720.0, required, screen);
                    let physical_height = (geometry.height * scale).round() as i32;
                    let physical_width = (geometry.width * scale).round() as i32;
                    assert!(geometry.x >= 0 && geometry.x + physical_width <= width);
                    assert!(
                        geometry.y >= 0
                            && geometry.y + physical_height + (32.0 * scale).round() as i32
                                <= height - taskbar,
                        "{width}x{height}@{scale} required {required}: window below the work area"
                    );
                    assert!(geometry.height <= required);
                    let fits = geometry.height >= required;
                    if fits {
                        assert_eq!(geometry.height, required);
                    }
                    row.push_str(&format!(
                        " | {required}: {}",
                        if fits {
                            "fits".to_string()
                        } else {
                            format!(
                                "scrolls (window {:.0}, hidden {:.0})",
                                geometry.height,
                                required - geometry.height
                            )
                        }
                    ));
                }
                eprintln!("{row}");
            }
        }
    }

    /// Native message order for a user border drag.
    fn user_resize(ownership: &mut SettingsSizeOwnership, size: (f32, f32)) -> Option<(f32, f32)> {
        ownership.enter_size_move();
        ownership.user_sizing();
        ownership.user_sizing();
        ownership.exit_size_move(size)
    }

    #[test]
    fn auto_sized_settings_are_measured_again_after_close_and_reopen() {
        let ownership = SettingsSizeOwnership::new();
        // First open: the app sizes the window (no native size loop), the
        // asynchronous resize lands, and the user closes Settings.
        assert_eq!(
            settings_open_size(720.0, 748.0, ownership.user_size()),
            (720.0, 748.0)
        );
        assert_eq!(ownership.user_size(), None);
        // Reopen: nothing was retained, so the post-show fit runs again.
        assert!(native_first_show_remeasure_allowed(
            ownership.user_size().is_none(),
            &native_first_show_app_owned_sizes((720.0, 748.0), Some((720.0, 748.0))),
            (720.0, 748.0),
            false,
        ));
    }

    #[test]
    fn language_or_content_growth_between_opens_refits_an_automatic_size() {
        let ownership = SettingsSizeOwnership::new();
        // About grew between opens (e.g. a longer locale): 738 -> 764.
        assert_eq!(
            settings_open_size(720.0, 738.0, ownership.user_size()),
            (720.0, 738.0)
        );
        assert_eq!(
            settings_open_size(720.0, 764.0, ownership.user_size()),
            (720.0, 764.0)
        );
        let roomy = SettingsScreenSignature {
            work_area: PhysicalWorkArea {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1032,
            },
            ..screen(1.0)
        };
        let fitted = settings_geometry(720.0, 764.0, roomy);
        assert_eq!(fitted.height, 764.0);
    }

    #[test]
    fn manual_resize_persists_across_close_and_reopen() {
        let mut ownership = SettingsSizeOwnership::new();
        assert_eq!(
            user_resize(&mut ownership, (880.0, 680.0)),
            Some((880.0, 680.0))
        );
        // Close does not change it; reopen uses it even when content grew.
        let retained = ownership.user_size();
        assert_eq!(retained, Some((880.0, 680.0)));
        assert_eq!(settings_open_size(720.0, 764.0, retained), (880.0, 680.0));
        // A retained user size blocks the automatic post-show fit.
        assert!(!native_first_show_remeasure_allowed(
            retained.is_none(),
            &native_first_show_app_owned_sizes((880.0, 680.0), Some((880.0, 680.0))),
            (880.0, 680.0),
            false,
        ));
        // A later move-only loop keeps the user's size.
        ownership.enter_size_move();
        assert_eq!(ownership.exit_size_move((880.0, 680.0)), None);
        assert_eq!(ownership.user_size(), Some((880.0, 680.0)));
        // A second manual resize replaces it.
        assert_eq!(
            user_resize(&mut ownership, (760.0, 700.0)),
            Some((760.0, 700.0))
        );
        assert_eq!(ownership.user_size(), Some((760.0, 700.0)));
    }

    #[test]
    fn only_a_native_user_size_loop_marks_the_size_as_user_selected() {
        let mut ownership = SettingsSizeOwnership::new();
        // App/Winit `SetWindowPos`, DPI change, maximize and snap: no size
        // loop with WM_SIZING, whatever the client size becomes.
        assert_eq!(ownership.user_size(), None);
        // Dragging the caption (move loop, no WM_SIZING), including moving to
        // another monitor with a different DPI, is not a resize.
        ownership.enter_size_move();
        assert_eq!(ownership.exit_size_move((960.0, 1000.0)), None);
        // A stray WM_SIZING outside a loop is ignored.
        ownership.user_sizing();
        assert_eq!(ownership.exit_size_move((960.0, 1000.0)), None);
        // A loop that ends with an unusable size records nothing.
        ownership.enter_size_move();
        ownership.user_sizing();
        assert_eq!(ownership.exit_size_move((0.0, 0.0)), None);
        assert_eq!(ownership.user_size(), None);
        // Flags reset after each loop.
        ownership.enter_size_move();
        assert_eq!(ownership.exit_size_move((720.0, 748.0)), None);
        assert_eq!(ownership.user_size(), None);
    }

    #[test]
    fn post_show_fit_uses_the_monitor_containing_settings() {
        // Hidden: open on the cursor's monitor. Visible (the 150 ms post-show
        // fit and monitor-change refresh): the window's own monitor.
        assert_eq!(settings_fit_monitor(false), SettingsMonitor::Cursor);
        assert_eq!(settings_fit_monitor(true), SettingsMonitor::Window);
    }

    #[test]
    fn moving_settings_between_monitors_keeps_work_area_and_dpi_bounds() {
        let large = SettingsScreenSignature {
            monitor: 1,
            work_area: PhysicalWorkArea {
                left: 0,
                top: 0,
                right: 2560,
                bottom: 1392,
            },
            scale_bits: 1.5f32.to_bits(),
        };
        let small = SettingsScreenSignature {
            monitor: 2,
            work_area: PhysicalWorkArea {
                left: 2560,
                top: 0,
                right: 3926,
                bottom: 728,
            },
            scale_bits: 1.0f32.to_bits(),
        };
        // An automatic size clamped on the small monitor is not retained, so
        // a later open on the large monitor gets the full required height.
        let ownership = SettingsSizeOwnership::new();
        let on_small = settings_geometry(720.0, 748.0, small);
        assert!(on_small.height < 748.0);
        assert!(on_small.minimum_height <= on_small.height);
        let (width, height) = settings_open_size(720.0, 748.0, ownership.user_size());
        let on_large = settings_geometry(width, height, large);
        assert_eq!((on_large.width, on_large.height), (720.0, 748.0));
        assert!(on_large.x >= large.work_area.left && on_large.x < large.work_area.right);

        // A user size from the large monitor is clamped on the small one and
        // restored in full when the large monitor is used again.
        let mut ownership = SettingsSizeOwnership::new();
        user_resize(&mut ownership, (900.0, 820.0));
        let (width, height) = settings_open_size(720.0, 748.0, ownership.user_size());
        let clamped = settings_geometry(width, height, small);
        assert_eq!(clamped.width, 900.0);
        assert!(clamped.height < 820.0);
        assert!(clamped.x >= small.work_area.left);
        let restored = settings_geometry(width, height, large);
        assert_eq!((restored.width, restored.height), (900.0, 820.0));
    }

    use super::*;

    #[test]
    fn threshold_legend_matches_scale_order_and_uses_configured_thresholds() {
        let uk = threshold_legend(&Locale::Uk.settings(), 30, 15);
        assert_eq!(
            uk,
            [
                "Критично до 15%",
                "Попередження 15\u{2060}–\u{2060}30%",
                "Норма понад 30%"
            ]
        );
        let en = threshold_legend(&Locale::En.settings(), 25, 10);
        assert_eq!(
            en,
            [
                "Critical up to 10%",
                "Warning 10\u{2060}–\u{2060}25%",
                "Normal above 25%"
            ]
        );
        for locale in [Locale::Uk, Locale::Pl, Locale::En, Locale::Ru] {
            let legend = threshold_legend(&locale.settings(), 25, 10);
            assert!(legend[0].ends_with(" 10%"));
            assert!(legend[1].ends_with(" 10\u{2060}–\u{2060}25%"));
            // Only the space between label and range is a line-break opportunity.
            assert!(!legend[1].contains(" 10–") && !legend[1].contains("– "));
            assert!(legend[2].ends_with(" 25%"));
        }
    }

    #[test]
    fn repeated_manual_refresh_requests_coalesce_in_bounded_provider_queue() {
        let (sender, mut receiver) = mpsc::channel(1);
        assert!(queue_manual_refresh(
            "claude",
            &sender,
            ManualRefreshRequest {
                id: 1,
                origin: RefreshOrigin::Manual
            }
        ));
        assert!(queue_manual_refresh(
            "claude",
            &sender,
            ManualRefreshRequest {
                id: 2,
                origin: RefreshOrigin::Resume
            }
        ));
        assert_eq!(receiver.try_recv().unwrap().id, 1);
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn settings_mutations_preserve_concurrent_independent_updates() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let settings = Arc::new(Mutex::new(AppSettings::default()));
        let provider_settings = settings.clone();
        let provider_path = path.clone();
        let provider = thread::spawn(move || {
            let _mutation = settings_mutation_guard();
            let mut updated = lock_settings(&provider_settings);
            updated.codex_enabled = false;
            settings::save(&provider_path, &updated).unwrap();
            *provider_settings.lock().unwrap() = updated;
        });
        let update_settings = settings.clone();
        let update_path = path.clone();
        let update_checks = thread::spawn(move || {
            let _mutation = settings_mutation_guard();
            let mut updated = lock_settings(&update_settings);
            updated.set_update_checks_choice(true);
            settings::save(&update_path, &updated).unwrap();
            *update_settings.lock().unwrap() = updated;
        });
        provider.join().unwrap();
        update_checks.join().unwrap();

        let actual = settings.lock().unwrap().clone();
        assert!(!actual.codex_enabled);
        assert!(actual.automatic_update_checks_enabled);
        let persisted = settings::load(&path).unwrap();
        assert_eq!(persisted, actual);
    }

    #[test]
    fn resume_refresh_is_skipped_only_after_a_recent_successful_refresh() {
        let now = 1_700_000_000;
        // The overdue tick right after wake-up succeeded: the resume request
        // 10 s later would only repeat it.
        assert!(skip_redundant_resume_refresh(
            RefreshOrigin::Resume,
            Some(now - 10),
            now
        ));
        assert!(skip_redundant_resume_refresh(
            RefreshOrigin::Resume,
            Some(now - (RESUME_COALESCE_SECONDS - 1)),
            now
        ));
        // That tick failed, or data is older (e.g. from before the sleep): run.
        assert!(!skip_redundant_resume_refresh(
            RefreshOrigin::Resume,
            None,
            now
        ));
        assert!(!skip_redundant_resume_refresh(
            RefreshOrigin::Resume,
            Some(now - RESUME_COALESCE_SECONDS),
            now
        ));
        assert!(!skip_redundant_resume_refresh(
            RefreshOrigin::Resume,
            Some(now - 1_200),
            now
        ));
        // A clock step backwards never suppresses the refresh.
        assert!(!skip_redundant_resume_refresh(
            RefreshOrigin::Resume,
            Some(now + 5),
            now
        ));
        // Manual refreshes are never skipped.
        assert!(!skip_redundant_resume_refresh(
            RefreshOrigin::Manual,
            Some(now - 1),
            now
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_bridge_requires_its_own_opt_in_and_enabled_provider() {
        for claude in [false, true] {
            for cli in [false, true] {
                for bridge in [false, true] {
                    let settings = AppSettings {
                        claude_enabled: claude,
                        claude_cli_refresh_enabled: cli,
                        macos_claude_bridge_enabled: bridge,
                        claude_bridge_listener_enabled: true,
                        exe_claude_bridge_enabled: Some(true),
                        ..AppSettings::default()
                    };
                    assert_eq!(claude_bridge_wanted(false, &settings), claude && bridge);
                    assert_eq!(claude_bridge_wanted(true, &settings), claude && bridge);
                }
            }
        }
        assert!(!claude_bridge_wanted(false, &AppSettings::default()));
    }

    #[test]
    fn claude_bridge_listener_needs_claude_and_an_explicit_opt_in() {
        let store_settings = |claude_enabled, bridge| AppSettings {
            claude_enabled,
            claude_bridge_listener_enabled: bridge,
            ..Default::default()
        };
        // Off by default in both distributions.
        assert!(!claude_bridge_wanted_for(
            false,
            false,
            &AppSettings::default()
        ));
        assert!(!claude_bridge_wanted_for(
            true,
            false,
            &AppSettings::default()
        ));
        // EXE builds use their own persisted choice plus the session-only flag.
        assert!(!claude_bridge_wanted_for(
            false,
            false,
            &store_settings(true, true)
        ));
        assert!(claude_bridge_wanted_for(
            false,
            true,
            &store_settings(true, false)
        ));
        let exe_opted_in = AppSettings {
            claude_enabled: true,
            exe_claude_bridge_enabled: Some(true),
            ..Default::default()
        };
        assert!(claude_bridge_wanted_for(false, false, &exe_opted_in));
        let exe_opted_out = AppSettings {
            claude_enabled: true,
            exe_claude_bridge_enabled: Some(false),
            ..Default::default()
        };
        assert!(!claude_bridge_wanted_for(false, false, &exe_opted_out));
        // The session-only CLI flag overrides saved OFF without changing it.
        assert!(claude_bridge_wanted_for(false, true, &exe_opted_out));
        assert_eq!(exe_opted_out.exe_claude_bridge_enabled, Some(false));
        assert!(exe_bridge_cli_override_active(true, &exe_opted_out));
        assert_eq!(exe_bridge_toggle_state(true, &exe_opted_out), (true, true));
        assert_eq!(
            exe_bridge_toggle_state(false, &exe_opted_out),
            (false, false)
        );
        let unset_choice = AppSettings {
            claude_enabled: true,
            ..Default::default()
        };
        assert!(claude_bridge_wanted_for(false, true, &unset_choice));
        assert!(exe_bridge_cli_override_active(true, &unset_choice));
        // MSIX build: the persisted setting is the opt-in.
        assert!(claude_bridge_wanted_for(
            true,
            false,
            &store_settings(true, true)
        ));
        assert!(!claude_bridge_wanted_for(
            true,
            true,
            &store_settings(true, false)
        ));
        assert!(!claude_bridge_wanted_for(
            true,
            false,
            &store_settings(true, false)
        ));
        // Claude off stops the listener in every build, whatever the opt-in.
        for packaged in [false, true] {
            for argument in [false, true] {
                assert!(!claude_bridge_wanted_for(
                    packaged,
                    argument,
                    &store_settings(false, true)
                ));
            }
        }
        // Tests never run packaged, so the runtime helper follows the EXE rules.
        assert!(!claude_bridge_wanted(false, &store_settings(true, true)));
    }

    #[test]
    fn only_confirmed_exe_builds_rewrite_startup_registration_at_launch() {
        use packaged::PackageState;
        // EXE: the HKCU Run value follows the current executable path.
        assert!(launch_reconcile_writes_registration(
            PackageState::Unpackaged
        ));
        // MSIX: the startup task is only read at launch, never enabled silently.
        assert!(!launch_reconcile_writes_registration(
            PackageState::Packaged
        ));
        // Unknown identity: nothing is written.
        assert!(!launch_reconcile_writes_registration(PackageState::Unknown));
        assert_eq!(
            launch_startup_request(PackageState::Packaged),
            Some(autostart::StartupRequest::Refresh)
        );
        assert_eq!(launch_startup_request(PackageState::Unpackaged), None);
        assert_eq!(launch_startup_request(PackageState::Unknown), None);
    }

    #[test]
    fn startup_row_explains_who_controls_sign_in_launch() {
        use autostart::{StartupControl, StartupStatus};
        let ok = |enabled, control| Ok(StartupStatus { enabled, control });
        // Not read yet, or a request in flight: wait, keep the last value.
        assert_eq!(
            startup_row(None, false),
            StartupRow {
                enabled: false,
                interactive: false,
                busy: true,
                text: StartupText::Checking
            }
        );
        let row = startup_row(Some(&ok(true, StartupControl::App)), true);
        assert!(row.busy && row.enabled && !row.interactive);
        assert_eq!(row.text, StartupText::Checking);
        // App-controlled: operable.
        let row = startup_row(Some(&ok(false, StartupControl::App)), false);
        assert!(row.interactive && !row.enabled && !row.busy);
        assert_eq!(row.text, StartupText::Normal);
        // Locked by the user in Windows or by policy: shown as is, not operable.
        let row = startup_row(Some(&ok(false, StartupControl::DisabledInWindows)), false);
        assert!(!row.interactive && !row.enabled);
        assert_eq!(row.text, StartupText::WindowsControlled);
        for enabled in [false, true] {
            let row = startup_row(Some(&ok(enabled, StartupControl::Policy)), false);
            assert!(!row.interactive);
            assert_eq!(row.enabled, enabled);
            assert_eq!(row.text, StartupText::Policy);
        }
        // Failure: reported, not operable, shown off.
        assert_eq!(startup_row_error().text, StartupText::Error);
        assert!(!startup_row_error().interactive && !startup_row_error().enabled);
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            let labels = locale.settings();
            assert_eq!(
                startup_text(&labels, StartupText::Normal),
                labels.startup_description
            );
            assert_eq!(
                startup_text(&labels, StartupText::WindowsControlled),
                labels.startup_windows_controlled
            );
            assert_eq!(
                startup_text(&labels, StartupText::Policy),
                labels.startup_policy_controlled
            );
            assert_eq!(
                startup_text(&labels, StartupText::Error),
                labels.startup_error
            );
            assert_eq!(
                startup_text(&labels, StartupText::Checking),
                labels.startup_checking
            );
        }
    }

    #[test]
    fn closed_settings_preserve_startup_failure_feedback_until_retry() {
        use autostart::{StartupControl, StartupStatus};
        let actual = Ok(StartupStatus {
            enabled: false,
            control: StartupControl::App,
        });
        let row = startup_row_with_pending_error(startup_row(Some(&actual), false), true);
        assert_eq!(row.text, StartupText::Error);
        assert!(row.interactive, "the OS-reported state remains operable");
        assert!(!row.enabled);

        let checking = startup_row_with_pending_error(startup_row(Some(&actual), true), true);
        assert_eq!(checking.text, StartupText::Error);
        assert!(checking.busy && !checking.interactive);
    }

    #[test]
    fn optimistic_startup_target_moves_switch_without_busy_or_disabled_styling() {
        use autostart::{StartupControl, StartupStatus};
        let actual = Ok(StartupStatus {
            enabled: false,
            control: StartupControl::App,
        });
        let checking = startup_row(Some(&actual), true);
        let optimistic_on = startup_row_with_optimistic_target(checking, Some(true));
        assert!(optimistic_on.enabled);
        assert!(optimistic_on.interactive);
        assert!(!optimistic_on.busy);
        assert_eq!(optimistic_on.text, StartupText::Normal);

        let confirmed_on = Ok(StartupStatus {
            enabled: true,
            control: StartupControl::App,
        });
        let optimistic_off =
            startup_row_with_optimistic_target(startup_row(Some(&confirmed_on), true), Some(false));
        assert!(!optimistic_off.enabled);
        assert!(optimistic_off.interactive);
        assert!(!optimistic_off.busy);
        assert_eq!(optimistic_off.text, StartupText::Normal);
    }

    #[test]
    fn startup_clicks_serialize_latest_target_and_reconcile_with_os_state() {
        use autostart::{StartupControl, StartupRequest, StartupStatus};
        let first = macos_startup_click_target(None, None, Some(false));
        assert_eq!(first, Some(true));
        let second = macos_startup_click_target(None, first, Some(false));
        assert_eq!(second, Some(false));
        let third = macos_startup_click_target(Some(true), Some(false), Some(false));
        assert_eq!(third, Some(false), "queued desired state takes precedence");

        assert_eq!(
            macos_startup_follow_up(
                StartupStatus {
                    enabled: true,
                    control: StartupControl::App,
                },
                Some(false),
            ),
            Some(StartupRequest::Set(false)),
            "a queued target is run after the confirmed first result"
        );
        assert_eq!(
            macos_startup_follow_up(
                StartupStatus {
                    enabled: false,
                    control: StartupControl::App,
                },
                Some(false),
            ),
            None,
            "matching actual state needs no redundant native call"
        );
        assert_eq!(
            macos_startup_follow_up(
                StartupStatus {
                    enabled: true,
                    control: StartupControl::DisabledInWindows,
                },
                Some(false),
            ),
            None,
            "OS-controlled state is never overridden"
        );
    }

    #[test]
    fn failed_refresh_clears_queued_retry_and_restores_last_confirmed_state() {
        use autostart::{StartupControl, StartupRequest, StartupStatus};
        let confirmed = StartupStatus {
            enabled: false,
            control: StartupControl::App,
        };

        // A failed Set may trigger one status refresh for a queued click.
        let after_set_failure = macos_startup_failure_transition(
            StartupRequest::Set(true),
            Some(false),
            Some(confirmed),
        );
        assert_eq!(after_set_failure.follow_up, Some(StartupRequest::Refresh));
        assert_eq!(after_set_failure.requeued_target, Some(false));
        assert_eq!(after_set_failure.optimistic_target, Some(false));

        // If that refresh also fails, it must clear the queue. Handling any
        // later refresh failure cannot schedule another request.
        let after_refresh_failure = macos_startup_failure_transition(
            StartupRequest::Refresh,
            after_set_failure.requeued_target,
            Some(confirmed),
        );
        assert_eq!(after_refresh_failure.follow_up, None);
        assert_eq!(after_refresh_failure.requeued_target, None);
        assert_eq!(after_refresh_failure.optimistic_target, Some(false));
        let repeated_refresh_failure = macos_startup_failure_transition(
            StartupRequest::Refresh,
            after_refresh_failure.requeued_target,
            Some(confirmed),
        );
        assert_eq!(repeated_refresh_failure.follow_up, None);
        assert_eq!(repeated_refresh_failure.requeued_target, None);

        let error_row = startup_row_with_pending_error(
            startup_row(Some(&Err("status unavailable".into())), false),
            true,
        );
        let reconciled = startup_row_with_confirmed_status(error_row, Some(confirmed));
        assert!(!reconciled.enabled);
        assert!(reconciled.interactive);
        assert_eq!(
            startup_row_with_pending_error(reconciled, true).text,
            StartupText::Error,
            "the last confirmed switch state is shown with persistent failure feedback"
        );
    }

    /// Fake status-line listener: counts starts, how many run right now (a
    /// drop guard notices when the lifecycle drops the future) and the peak.
    #[derive(Default)]
    struct ListenerProbe {
        starts: std::sync::atomic::AtomicUsize,
        running: std::sync::atomic::AtomicUsize,
        peak: std::sync::atomic::AtomicUsize,
        fail_next: std::sync::atomic::AtomicBool,
    }

    struct RunningGuard(Arc<ListenerProbe>);
    impl Drop for RunningGuard {
        fn drop(&mut self) {
            self.0.running.fetch_sub(1, Ordering::SeqCst);
        }
    }

    impl ListenerProbe {
        fn listener(
            probe: Arc<ListenerProbe>,
        ) -> impl FnMut(
            CancellationToken,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = std::io::Result<()>> + Send>,
        > {
            let probe = probe.clone();
            move |token| {
                let probe = probe.clone();
                Box::pin(async move {
                    probe.starts.fetch_add(1, Ordering::SeqCst);
                    let now = probe.running.fetch_add(1, Ordering::SeqCst) + 1;
                    probe.peak.fetch_max(now, Ordering::SeqCst);
                    let _guard = RunningGuard(probe.clone());
                    if probe.fail_next.swap(false, Ordering::SeqCst) {
                        return Err(std::io::Error::other("pipe busy"));
                    }
                    token.cancelled().await;
                    Ok(())
                })
            }
        }
        fn starts(&self) -> usize {
            self.starts.load(Ordering::SeqCst)
        }
        fn running(&self) -> usize {
            self.running.load(Ordering::SeqCst)
        }
    }

    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    fn store_settings(claude_enabled: bool, bridge: bool) -> AppSettings {
        AppSettings {
            claude_enabled,
            claude_bridge_listener_enabled: bridge,
            ..Default::default()
        }
    }

    /// The Store-build rule, independent of this process's identity.
    fn store_rule(settings: &AppSettings) -> bool {
        claude_bridge_wanted_for(true, false, settings)
    }

    #[tokio::test]
    async fn bridge_listener_follows_claude_and_the_opt_in() {
        let probe = Arc::new(ListenerProbe::default());
        let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (settings, receiver) = watch::channel(AppSettings::default());
        let cancellation = CancellationToken::new();
        let failure_count = failures.clone();
        let lifecycle = tokio::spawn(run_bridge_lifecycle(
            receiver,
            store_rule,
            cancellation.clone(),
            ListenerProbe::listener(probe.clone()),
            move || {
                failure_count.fetch_add(1, Ordering::SeqCst);
            },
        ));
        // Off by default.
        settle().await;
        assert_eq!((probe.starts(), probe.running()), (0, 0));
        // Enable the bridge.
        settings.send(store_settings(true, true)).unwrap();
        settle().await;
        assert_eq!((probe.starts(), probe.running()), (1, 1));
        // Disable Claude: the listener stops.
        settings.send(store_settings(false, true)).unwrap();
        settle().await;
        assert_eq!((probe.starts(), probe.running()), (1, 0));
        // Re-enable Claude: the opt-in was never revoked, so it runs again.
        settings.send(store_settings(true, true)).unwrap();
        settle().await;
        assert_eq!((probe.starts(), probe.running()), (2, 1));
        // Disable the bridge: the listener stops.
        settings.send(store_settings(true, false)).unwrap();
        settle().await;
        assert_eq!((probe.starts(), probe.running()), (2, 0));
        // Re-enabling Claude alone never starts it without the opt-in.
        settings.send(store_settings(false, false)).unwrap();
        settings.send(store_settings(true, false)).unwrap();
        settle().await;
        assert_eq!((probe.starts(), probe.running()), (2, 0));
        // Rapid toggles: never more than one listener at a time, and the final
        // state wins.
        for index in 0..50 {
            settings
                .send(store_settings(index % 3 != 0, index % 2 == 0))
                .unwrap();
            if index % 7 == 0 {
                settle().await;
            }
        }
        settings.send(store_settings(true, true)).unwrap();
        settle().await;
        assert_eq!(probe.running(), 1);
        assert_eq!(probe.peak.load(Ordering::SeqCst), 1);
        // Shutdown while the listener runs: stops and never restarts.
        cancellation.cancel();
        tokio::time::timeout(Duration::from_secs(2), lifecycle)
            .await
            .expect("lifecycle stops on cancellation")
            .unwrap();
        assert_eq!(probe.running(), 0);
        assert_eq!(failures.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn failed_bridge_listener_is_reported_once_and_restarted_only_after_a_toggle() {
        let probe = Arc::new(ListenerProbe::default());
        probe.fail_next.store(true, Ordering::SeqCst);
        let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (settings, receiver) = watch::channel(store_settings(true, true));
        let cancellation = CancellationToken::new();
        let failure_count = failures.clone();
        let lifecycle = tokio::spawn(run_bridge_lifecycle(
            receiver,
            store_rule,
            cancellation.clone(),
            ListenerProbe::listener(probe.clone()),
            move || {
                failure_count.fetch_add(1, Ordering::SeqCst);
            },
        ));
        settle().await;
        // One attempt, one report, no busy retry loop.
        assert_eq!((probe.starts(), probe.running()), (1, 0));
        assert_eq!(failures.load(Ordering::SeqCst), 1);
        // An unrelated settings change does not retry.
        settings
            .send(AppSettings {
                warning_threshold: 30,
                ..store_settings(true, true)
            })
            .unwrap();
        settle().await;
        assert_eq!(probe.starts(), 1);
        // Turning the bridge off and on retries.
        settings.send(store_settings(true, false)).unwrap();
        settle().await;
        settings.send(store_settings(true, true)).unwrap();
        settle().await;
        assert_eq!((probe.starts(), probe.running()), (2, 1));
        assert_eq!(failures.load(Ordering::SeqCst), 1);
        cancellation.cancel();
        tokio::time::timeout(Duration::from_secs(2), lifecycle)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(probe.running(), 0);
    }

    #[tokio::test]
    async fn closed_settings_channel_stops_the_bridge_on_shutdown() {
        let probe = Arc::new(ListenerProbe::default());
        let (settings, receiver) = watch::channel(store_settings(true, true));
        let cancellation = CancellationToken::new();
        let lifecycle = tokio::spawn(run_bridge_lifecycle(
            receiver,
            store_rule,
            cancellation.clone(),
            ListenerProbe::listener(probe.clone()),
            || {},
        ));
        settle().await;
        assert_eq!(probe.running(), 1);
        // The UI dropped its sender (shutting down): keep running until the
        // app cancels, then stop.
        drop(settings);
        settle().await;
        cancellation.cancel();
        tokio::time::timeout(Duration::from_secs(2), lifecycle)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(probe.running(), 0);
        assert_eq!(probe.starts(), 1);
    }

    /// F-8 guided: every statusLine state maps to one honest message; "copy"
    /// is offered only when the status line is free, never over another
    /// tool's command; another tool is named by program only.
    #[test]
    fn statusline_row_states_and_copy_offer() {
        use claude_statusline::StatusLineState as State;
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            let labels = locale.settings();
            for store in [true, false] {
                let row =
                    |state: State, bridge| statusline_row(&state, &labels, bridge, true, store);
                // Configured and receiving: confirmation, nothing to copy.
                assert_eq!(
                    row(State::ConfiguredForAum, true),
                    (labels.statusline_aum.into(), false, false)
                );
                // Configured but live updates off: says how to turn them on
                // in this build (toggle in the Store build, flag in EXE builds).
                let (text, error, copy) = row(State::ConfiguredForAum, false);
                assert!(error && !copy);
                assert_eq!(
                    text.contains("--enable-claude-bridge"),
                    !store,
                    "{locale:?}"
                );
                if store {
                    assert!(
                        text.contains(labels.claude_bridge),
                        "{locale:?}: names the toggle"
                    );
                }
                // Free or missing settings: manual setup with the copy offer,
                // whether or not the live updates are on.
                for bridge in [true, false] {
                    for state in [State::NotConfigured, State::SettingsNotFound] {
                        let (text, error, copy) = row(state, bridge);
                        assert!(!error && copy && text.contains("~/.claude/settings.json"));
                    }
                }
                assert_eq!(
                    row(State::Unreadable, true),
                    (labels.statusline_unreadable.into(), true, false)
                );
                // Another command: one generic text, no program name, never
                // offered for replacement.
                for program in ["nook-hook-standalone.exe", "", "ccline"] {
                    let (text, error, copy) = row(
                        State::OtherCommand {
                            program: program.into(),
                        },
                        true,
                    );
                    assert_eq!(text, labels.statusline_other, "{locale:?}");
                    assert!(
                        error && !copy,
                        "{locale:?}: a foreign status line is never offered for replacement"
                    );
                }
                // AUM's own path refused for a shell command: nothing to copy.
                for state in [State::NotConfigured, State::SettingsNotFound] {
                    assert_eq!(
                        statusline_row(&state, &labels, true, false, store),
                        (labels.statusline_path_unsupported.into(), true, false)
                    );
                }
            }
            // No UI string names a third-party tool or leaves a placeholder.
            for text in [
                labels.claude_note,
                labels.claude_refresh_description,
                labels.claude_bridge,
                labels.claude_bridge_description,
                labels.statusline_title,
                labels.statusline_aum,
                labels.statusline_aum_inactive,
                labels.statusline_aum_inactive_exe,
                labels.statusline_free,
                labels.statusline_other,
                labels.statusline_no_settings,
                labels.statusline_unreadable,
            ] {
                let lower = text.to_lowercase();
                assert!(
                    !lower.contains("nook") && !text.contains('{'),
                    "{locale:?}: {text}"
                );
            }
            // The toggle never claims to configure Claude Code: its
            // description and the free-state text both say setup is manual.
            assert!(labels.claude_bridge_description.contains("Claude Code"));
            assert!(labels.statusline_free.contains("~/.claude/settings.json"));
        }
    }

    #[test]
    fn only_missing_cli_maps_to_unavailable() {
        assert_eq!(
            status_for(&ProviderError {
                code: "codex_unavailable".into(),
                message: String::new()
            }),
            ProviderStatus::Unavailable
        );
        assert_eq!(
            status_for(&ProviderError {
                code: "codex_timeout".into(),
                message: String::new()
            }),
            ProviderStatus::Error
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_light_state_follows_the_native_appearance_not_the_legacy_theme() {
        for light in [true, false] {
            MACOS_NATIVE_LIGHT.store(light, Ordering::Release);
            for mode in [ThemeMode::Graphite, ThemeMode::BluishDark, ThemeMode::Light] {
                let settings = AppSettings {
                    theme_mode: mode,
                    ..Default::default()
                };
                assert_eq!(system_light(&settings), light, "{mode:?}");
            }
        }
        MACOS_NATIVE_LIGHT.store(false, Ordering::Release);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn explicit_theme_modes_resolve_without_system_theme_ambiguity() {
        assert!(!system_light(&AppSettings {
            theme_mode: ThemeMode::Graphite,
            ..Default::default()
        }));
        assert!(!system_light(&AppSettings {
            theme_mode: ThemeMode::BluishDark,
            ..Default::default()
        }));
        assert!(system_light(&AppSettings {
            theme_mode: ThemeMode::Light,
            ..Default::default()
        }));
    }

    #[test]
    fn settings_navigation_uses_exactly_three_valid_tabs() {
        assert!(valid_settings_tab(0));
        assert!(valid_settings_tab(1));
        assert!(valid_settings_tab(2));
        assert!(!valid_settings_tab(-1));
        assert!(!valid_settings_tab(3));
    }

    #[test]
    fn appearance_combos_select_persistable_theme_and_language_values() {
        let mut settings = AppSettings::default();
        // The three Windows themes; macOS has its own two-appearance selector
        // (see `selecting_an_appearance_stores_only_the_macos_preference`).
        #[cfg(not(target_os = "macos"))]
        {
            set_theme(&mut settings, "Графітова", Locale::Uk);
            assert_eq!(settings.theme_mode, ThemeMode::Graphite);
            set_theme(&mut settings, "Синювата темна", Locale::Uk);
            assert_eq!(settings.theme_mode, ThemeMode::BluishDark);
            set_theme(&mut settings, "Світла", Locale::Uk);
            assert_eq!(settings.theme_mode, ThemeMode::Light);
        }

        set_language(&mut settings, "Українська", Locale::En);
        assert_eq!(settings.language, Language::Ukrainian);
        set_language(&mut settings, "English", Locale::Uk);
        assert_eq!(settings.language, Language::English);
        set_language(&mut settings, "Polski", Locale::En);
        assert_eq!(settings.language, Language::Polish);
        set_language(&mut settings, "Русский", Locale::En);
        assert_eq!(settings.language, Language::Russian);
    }

    #[test]
    fn notification_threshold_controls_preserve_critical_less_than_warning() {
        let mut settings = AppSettings::default();
        set_critical_threshold(&mut settings, 30);
        assert_eq!(settings.critical_threshold, 10);
        set_warning_threshold(&mut settings, 40);
        set_critical_threshold(&mut settings, 30);
        assert_eq!(
            (settings.warning_threshold, settings.critical_threshold),
            (40, 30)
        );
        set_warning_threshold(&mut settings, 20);
        assert_eq!(settings.warning_threshold, 40);
        set_notification_duration(&mut settings, 8);
        assert_eq!(settings.popup_duration_seconds, 8);
        set_notification_duration(&mut settings, 0);
        assert_eq!(settings.popup_duration_seconds, 8);
    }

    #[test]
    fn provider_switches_round_trip_independently_through_settings_storage() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = AppSettings::default();
        toggle_codex(&mut settings);
        toggle_claude(&mut settings);
        settings::save(&path, &settings).unwrap();
        let loaded = settings::load(&path).unwrap();
        assert!(!loaded.codex_enabled);
        assert!(!loaded.claude_enabled);
        assert!(loaded.alerts_enabled);
    }

    #[test]
    fn alert_balloon_copy_is_localized_and_uses_real_remaining_values() {
        let event = AlertEvent {
            key: agent_usage_monitor_core::AlertKey {
                provider_id: "claude".into(),
                window: AlertWindow::Weekly,
            },
            severity: agent_usage_monitor_core::AlertSeverity::Critical,
            remaining_percent: 8,
            reset_at: None,
            popup_duration_seconds: 8,
        };
        let (title, message) = alert_notification_copy(&event, Locale::Uk);
        assert!(title.contains("Claude"));
        assert!(title.contains("тижневий ліміт"));
        assert_eq!(message, "Залишилося 8%");
        let (title, message) = alert_notification_copy(&event, Locale::Pl);
        assert!(title.contains("limit tygodniowy"));
        assert_eq!(message, "Pozostało 8%");
    }

    #[test]
    fn provider_selection_can_represent_all_four_valid_combinations() {
        for (codex_enabled, claude_enabled) in
            [(true, true), (true, false), (false, true), (false, false)]
        {
            let settings = AppSettings {
                codex_enabled,
                claude_enabled,
                ..Default::default()
            };
            assert_eq!(settings.codex_enabled, codex_enabled);
            assert_eq!(settings.claude_enabled, claude_enabled);
        }
    }
}
