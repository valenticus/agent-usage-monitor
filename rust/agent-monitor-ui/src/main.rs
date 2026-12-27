// Release builds are GUI-subsystem apps (no console window). Debug builds
// keep the console for the diagnostic log lines.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adapter;
mod aum_icon;
pub mod autostart;
mod claude_refresher;
mod claude_statusline;
mod flyout;
#[cfg(not(target_os = "macos"))]
mod installer_migration;
mod localization;
#[cfg(target_os = "macos")]
mod macos_appearance;
#[cfg(target_os = "macos")]
pub use agent_usage_monitor_core::macos_discovery;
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
pub mod packaged;
mod portable_channel;
mod portable_zip;
mod provider_icons;
mod settings;
mod settings_geometry;
mod settings_ui;
mod theme;
mod transport_macos;
#[cfg(windows)]
mod transport_winhttp;
pub mod tray;
#[cfg(windows)]
mod tray_menu;
mod update_channel;
mod update_checker;
#[cfg(windows)]
mod update_helper;

use settings_geometry::*;
use settings_ui::*;

#[cfg(target_os = "macos")]
#[path = "update_helper/macos_handoff.rs"]
pub mod macos_update_handoff;
#[cfg(target_os = "macos")]
#[path = "update_helper/macos_runtime.rs"]
pub mod macos_update_runtime;
#[cfg(not(windows))]
#[path = "update_helper/tx.rs"]
pub mod shared_update_engine;
mod update_service;
mod update_ui;
#[cfg(windows)]
mod winrt;

slint::include_modules!();

use std::cell::RefCell;
#[cfg(all(target_os = "macos", any(debug_assertions, test)))]
use std::path::Path;
use std::path::PathBuf;
#[cfg(any(windows, target_os = "macos"))]
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(not(target_os = "macos"))]
use agent_usage_monitor_core::run_claude_status_pipe as run_claude_status_bridge;
#[cfg(target_os = "macos")]
use agent_usage_monitor_core::run_claude_status_socket as run_claude_status_bridge;
use agent_usage_monitor_core::update::Channel;
#[cfg(any(debug_assertions, test))]
use agent_usage_monitor_core::update::UpdateConsent;
use agent_usage_monitor_core::{
    AlertEngine, AlertEvent, AlertSettings, AlertStateStore, AlertWindow, ClaudeStatusLineSnapshot,
    ProviderError, ProviderState, ProviderStatus, RateLimitProvider,
};
#[cfg(not(target_os = "macos"))]
use agent_usage_monitor_core::{CodexAppServerClient, CodexClientConfig};
use localization::Locale;
use settings::AppSettings;
#[cfg(any(debug_assertions, test))]
use settings::Language;
#[cfg(any(not(target_os = "macos"), debug_assertions, test))]
use settings::ThemeMode;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
#[cfg(any(debug_assertions, test))]
use update_checker::Distribution;

const REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);
const UPDATE_DISTRIBUTION_VISIBLE: bool = !cfg!(target_os = "macos");
/// Delay after a Windows resume before the background refresh, so networking
/// is usually back; repeated resume notifications restart (coalesce) it.
#[cfg(windows)]
const RESUME_REFRESH_DELAY: Duration = Duration::from_secs(10);
type SharedSettings = Arc<Mutex<AppSettings>>;
type SharedSnapshot = Arc<Mutex<adapter::UiSnapshot>>;
type SharedAlerts = Arc<Mutex<AlertRuntime>>;
static NEXT_REFRESH_ID: AtomicU64 = AtomicU64::new(1);
static QA_ISOLATED: AtomicBool = AtomicBool::new(false);
#[cfg(debug_assertions)]
static QA_ABOUT_PREVIEW: std::sync::Mutex<Option<AboutPreview>> = std::sync::Mutex::new(None);
#[cfg(debug_assertions)]
static QA_GEOMETRY: AtomicBool = AtomicBool::new(false);
static DEMO_MODE: AtomicBool = AtomicBool::new(false);
static AUTO_UPDATE_CHECK_REQUESTED: AtomicBool = AtomicBool::new(false);
const AUTO_UPDATE_RETRY_FLOOR: Duration = Duration::from_secs(60 * 60);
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
thread_local! {
    static PREVIEW_WINDOW: RefCell<Option<slint::Weak<MainWindow>>> = const { RefCell::new(None) };
}

#[cfg(any(debug_assertions, test))]
fn arg_value<'a>(args: &'a [String], prefix: &str) -> Option<&'a str> {
    args.iter().find_map(|arg| arg.strip_prefix(prefix))
}

#[cfg(any(debug_assertions, test))]
#[derive(Clone, Copy)]
struct AboutPreview {
    distribution: Distribution,
    status: AboutPreviewStatus,
}

#[cfg(any(debug_assertions, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    /// The update was refused because of foreign files in `_aum-update`.
    FailedInstallLeftovers,
}

#[cfg(any(debug_assertions, test))]
impl AboutPreviewStatus {
    const ENTRIES: [(Self, &'static str); 21] = [
        (Self::Idle, "idle"),
        (Self::Checking, "checking"),
        (Self::Available, "available"),
        (Self::AvailableReady, "available-ready"),
        (Self::Current, "current"),
        (Self::Long, "long"),
        (Self::Offline, "offline"),
        (Self::Http, "http"),
        (Self::Invalid, "invalid"),
        (Self::Timeout, "timeout"),
        (Self::Unverified, "unverified"),
        (Self::Invitation, "invitation"),
        (Self::Downloading, "downloading"),
        (Self::Verifying, "verifying"),
        (Self::Preparing, "preparing"),
        (Self::Installing, "installing"),
        (Self::Restarting, "restarting"),
        (Self::FailedDownload, "failed-download"),
        (Self::FailedInstall, "failed-install"),
        (Self::FailedInstallUnconfirmed, "failed-install-unconfirmed"),
        (Self::FailedInstallLeftovers, "failed-install-leftovers"),
    ];

    /// Every preview state, for the QA screenshot sweep and the geometry tests.
    #[cfg(test)]
    const ALL: [Self; Self::ENTRIES.len()] = {
        let mut all = [Self::Idle; Self::ENTRIES.len()];
        let mut i = 0;
        while i < Self::ENTRIES.len() {
            all[i] = Self::ENTRIES[i].0;
            i += 1;
        }
        all
    };

    #[cfg(test)]
    fn name(self) -> &'static str {
        Self::ENTRIES
            .into_iter()
            .find_map(|(status, name)| (status == self).then_some(name))
            .unwrap_or("idle")
    }
}

#[cfg(any(debug_assertions, test))]
impl AboutPreview {
    fn from_args(args: &[String]) -> Option<Self> {
        let distribution = match arg_value(args, "--qa-about-distribution=") {
            Some("portable") => Distribution::GitHubPortable,
            Some("installer") => Distribution::GitHubInstaller,
            Some("store") => Distribution::MicrosoftStore,
            _ => return None,
        };
        let status = match arg_value(args, "--qa-about-status=") {
            None => AboutPreviewStatus::Idle,
            Some(name) => AboutPreviewStatus::ENTRIES
                .into_iter()
                .find_map(|(status, key)| (key == name).then_some(status))?,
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
        preview.map_or(production_distribution, |preview| preview.distribution)
    } else {
        production_distribution
    }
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

#[cfg(all(target_os = "macos", test))]
fn macos_notification_feedback(
    status: notifications::MacNotificationStatus,
    labels: &localization::SettingsStrings,
) -> Option<(&'static str, bool)> {
    if status == notifications::MacNotificationStatus::Failed {
        Some((labels.notification_failed, true))
    } else {
        macos_authorization_feedback(status)
            .map(|feedback| macos_authorization_feedback_copy(feedback, labels))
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
    config: SharedSettings,
    status: notifications::MacNotificationStatus,
    alerts_enabled: bool,
) {
    if let Ok(mut current) = MACOS_NOTIFICATION_AUTH_STATUS.lock() {
        *current = macos_state_feedback(status, alerts_enabled);
    }
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(window) = window.upgrade() {
            let labels = locale_of(&config).settings();
            render_macos_alerts_row(&window, labels);
        }
    });
}

/// Explicit test notification result. Accepted means macOS took the request;
/// it cannot tell whether the banner was visible, so the text says so.
#[cfg(target_os = "macos")]
fn set_macos_test_feedback(
    window: slint::Weak<SettingsWindow>,
    config: SharedSettings,
    status: notifications::MacNotificationStatus,
) {
    use notifications::MacNotificationStatus as Status;
    if !matches!(status, Status::Accepted | Status::Duplicate) {
        set_macos_notification_feedback(window, config, status);
        return;
    }
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(window) = window.upgrade() {
            let labels = locale_of(&config).settings();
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
    config: SharedSettings,
    status: notifications::MacNotificationStatus,
) {
    use notifications::MacNotificationStatus as Status;
    if status == Status::Duplicate {
        return;
    }
    if let Ok(mut current) = MACOS_NOTIFICATION_AUTH_STATUS.lock() {
        if status == Status::Accepted {
            *current = None;
        } else if let Some(feedback) = macos_authorization_feedback(status) {
            *current = Some(feedback);
        }
    }
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(window) = window.upgrade() {
            let labels = locale_of(&config).settings();
            if status == Status::Failed {
                render_macos_alerts_row(&window, labels);
                window.set_alerts_description(labels.notification_failed.into());
                window.set_alerts_error(true);
            } else if status != Status::PermissionRequestRequired {
                render_macos_alerts_row(&window, labels);
            } else {
                let offers_settings = MACOS_NOTIFICATION_AUTH_STATUS
                    .lock()
                    .ok()
                    .and_then(|current| *current)
                    .is_some_and(macos_feedback_offers_system_settings);
                window.set_notification_settings_visible(offers_settings);
                window
                    .set_open_notification_settings_label(labels.open_notification_settings.into());
            }
        }
    });
}

#[cfg(target_os = "macos")]
fn recheck_current_macos_alerts(
    alerts: SharedAlerts,
    snapshot: SharedSnapshot,
    settings: SharedSettings,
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
    deliver_macos_alerts(candidates, alerts, snapshot, settings, status_window);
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

fn deliver_alerts(context: &WorkerUiContext, events: Vec<RuntimeAlert>) {
    #[cfg(not(target_os = "macos"))]
    let locale = locale_of(&context.config);
    #[cfg(windows)]
    {
        let Some(notifier) = &context.notifier else {
            return;
        };
        for event in events {
            let (title, message) = alert_notification_copy(&event, locale);
            notifier.notify(&title, &message, event.popup_duration_seconds);
        }
    }
    #[cfg(target_os = "macos")]
    deliver_macos_alerts(
        events,
        context.alerts.clone(),
        context.current.clone(),
        context.config.clone(),
        context.settings_window.clone(),
    );
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = (events, locale);
}

#[cfg(target_os = "macos")]
fn deliver_macos_alerts(
    events: Vec<RuntimeAlert>,
    alerts: SharedAlerts,
    current: SharedSnapshot,
    config: SharedSettings,
    status_window: slint::Weak<SettingsWindow>,
) {
    let locale = locale_of(&config);
    for candidate in events {
        let alerts = alerts.clone();
        let current_snapshot = current.clone();
        let settings = config.clone();
        let status_window = status_window.clone();
        let status_config = config.clone();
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
                        status_config.clone(),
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
                                status_window,
                            );
                        });
                    });
                }
                set_macos_notification_feedback(status_window, status_config, outcome);
                None
            });
        })
        .is_err()
        {
            eprintln!("NOTIFY: macOS event loop unavailable; notification dropped");
        }
    }
}

#[cfg(all(target_os = "macos", debug_assertions))]
fn start_qa_notification_sequence(
    alerts: SharedAlerts,
    current: SharedSnapshot,
    config: SharedSettings,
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
    let hide_window = |window: Option<&slint::Window>| {
        window.is_none_or(|window| {
            let _ = window.hide();
            !window.is_visible()
        })
    };
    let _ = hide_window(
        main_window
            .upgrade()
            .as_ref()
            .map(slint::ComponentHandle::window),
    );
    let _ = hide_window(
        status_window
            .upgrade()
            .as_ref()
            .map(slint::ComponentHandle::window),
    );
    let main_window_to_hide = main_window.clone();
    let status_window_to_hide = status_window.clone();
    slint::Timer::single_shot(Duration::from_millis(750), move || {
        let main_hidden = hide_window(
            main_window_to_hide
                .upgrade()
                .as_ref()
                .map(slint::ComponentHandle::window),
        );
        let settings_hidden = hide_window(
            status_window_to_hide
                .upgrade()
                .as_ref()
                .map(slint::ComponentHandle::window),
        );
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
                deliver_macos_alerts(
                    candidates,
                    step_alerts,
                    step_current,
                    step_config,
                    step_window,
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
    alerts: SharedAlerts,
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "macOS notifies through its own center")
    )]
    notifier: Option<tray::TrayNotifier>,
}

impl WorkerUiContext {
    fn commit_snapshot(
        &self,
        mutate: impl FnOnce(&adapter::UiSnapshot) -> adapter::UiSnapshot,
        request_id: Option<u64>,
    ) {
        let updated = if let Ok(mut current) = self.current.lock() {
            let next = mutate(&current);
            *current = next.clone();
            Some(next)
        } else {
            None
        };
        if let Some(updated) = updated {
            if let Ok(mut alert_runtime) = self.alerts.lock() {
                let events =
                    alert_runtime.refresh(&updated, &lock_settings(&self.config), now_unix());
                deliver_alerts(self, events);
            }
            queue_ui_snapshot_for_refresh(
                self.window.clone(),
                self.settings_window.clone(),
                self.current.clone(),
                self.config.clone(),
                request_id,
            );
        }
    }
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

#[cfg(all(debug_assertions, any(windows, target_os = "macos")))]
fn write_window_snapshot_png(window: &slint::Window, path: &std::path::Path) -> bool {
    let Ok(buffer) = window.take_snapshot() else {
        return false;
    };
    let Ok(file) = std::fs::File::create(path) else {
        return false;
    };
    let mut encoder = png::Encoder::new(file, buffer.width(), buffer.height());
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(buffer.as_bytes()))
        .is_ok()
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
        let path = directory.join(format!("{name}-{appearance}.png"));
        if write_window_snapshot_png(window, &path) {
            eprintln!("QA_SNAPSHOT: wrote {}", path.display());
        } else {
            eprintln!("QA_SNAPSHOT: {name} could not be rendered");
        }
    };
    if let Some(main) = main.upgrade() {
        write("usage", main.window());
    }
    if let Some(preview) = preview.upgrade() {
        write("preview", preview.window());
    }
    if let Some(panel) = panel.upgrade() {
        // Every Settings page, in the same window, at the same size.
        for (tab, name) in ["general", "agents", "notifications", "updates", "about"]
            .into_iter()
            .enumerate()
        {
            if tab == UPDATES_TAB && !panel.get_updates_ui_visible() {
                continue;
            }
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
type MacosThemeWindows = (
    slint::Weak<MainWindow>,
    slint::Weak<MainWindow>,
    slint::Weak<SettingsWindow>,
);

#[cfg(target_os = "macos")]
thread_local! {
    /// Windows that receive the native palette (UI thread only).
    static MACOS_THEME_WINDOWS: RefCell<Option<MacosThemeWindows>> = const { RefCell::new(None) };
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
    #[cfg(all(target_os = "macos", feature = "macos-qa"))]
    configure_macos_qa_stderr();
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
    if let Some(fixture) = arg_value(&args, "--qa-validate-synthetic-settings=") {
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
        let discovery = macos_discovery::MacosClaudeDiscovery::new(None);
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
                    claude_refresher::ClaudeRefreshFailure::from(failure).category()
                );
                std::process::exit(2);
            }
        };
    }
    #[cfg(all(target_os = "macos", debug_assertions))]
    if args.iter().any(|arg| arg == "--qa-codex-discovery") {
        let provider = macos_discovery::MacosCodexRateLimitProvider::new(None);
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
                eprintln!("CODEX_QA_DISCOVERY: {}", error.codex_provider_error().code);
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
    let qa_isolated = args.iter().any(|arg| arg == "--qa-isolated") || cfg!(feature = "macos-qa");
    #[cfg(not(debug_assertions))]
    let qa_isolated = cfg!(feature = "macos-qa");
    #[cfg(not(all(target_os = "macos", debug_assertions)))]
    let qa_notification_sequence = false;
    QA_ISOLATED.store(qa_isolated, Ordering::Release);
    let macos_background = cfg!(target_os = "macos") && !qa_isolated;
    #[cfg(debug_assertions)]
    QA_GEOMETRY.store(
        qa_isolated && args.iter().any(|arg| arg == "--qa-geometry"),
        Ordering::Release,
    );

    // F9.4: the updater helper entry. Nothing launches it in this build.
    #[cfg(windows)]
    if args.iter().any(|arg| arg == "--apply-update") {
        std::process::exit(update_helper::run_apply_update(&args));
    }
    #[cfg(target_os = "macos")]
    if args
        .iter()
        .any(|arg| arg == macos_update_handoff::HELPER_FLAG)
    {
        std::process::exit(macos_update_runtime::run_macos_helper(&args[1..]));
    }
    // The start gate and the single-instance mutex are taken under one lock, so
    // an installer transaction and a starting application cannot both win.
    #[cfg(windows)]
    let update_gate = update_helper::start_gate(qa_isolated);
    #[cfg(windows)]
    if update_gate.refused() {
        return Ok(());
    }
    #[cfg(windows)]
    let update_needs_recovery = update_gate.needs_recovery();
    #[cfg(windows)]
    let _instance_guard = match SingleInstance::acquire(qa_isolated) {
        Ok(Some(guard)) => {
            update_gate.release();
            guard
        }
        Ok(None) => return Ok(()),
        Err(()) => {
            eprintln!("Could not establish the single-instance guard.");
            return Ok(());
        }
    };
    // An update transaction an earlier run left unfinished: close it, or hand
    // it to a helper and exit (files cannot be restored under a running exe).
    // Without a journal this does nothing.
    #[cfg(windows)]
    if update_helper::recover_at_start(qa_isolated, update_needs_recovery) {
        return Ok(());
    }
    // App identity for toasts (sender name + static AUM icon); per-user only.
    #[cfg(windows)]
    if !qa_isolated && let Err(error) = notifications::register_identity() {
        eprintln!("NOTIFY: app identity registration failed: {error}");
    }
    #[cfg(debug_assertions)]
    if let Some(state) = arg_value(&args, "--preview-startup=") {
        let _ = PREVIEW_STARTUP.set(state.to_owned());
    }
    let demo_mode = args.iter().any(|arg| arg == "--demo");
    DEMO_MODE.store(demo_mode, Ordering::Release);
    let live_mode = args.iter().any(|arg| arg == "--live");
    let empty_mode = args.iter().any(|arg| arg == "--empty") || cfg!(feature = "macos-qa");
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
    // Startup recovery runs for every normal start. The `macos-qa` updater build
    // is always "isolated" yet uses its own QA settings folder and bundle, so it
    // runs the same production gate; other isolated modes never do.
    #[cfg(target_os = "macos")]
    if !qa_isolated || cfg!(feature = "macos-qa") {
        let update_dir = settings::settings_directory().map(|directory| directory.join("update"));
        if let Some(update_dir) = update_dir
            && !macos_update_runtime::macos_startup_recovery_gate(&update_dir, APP_VERSION)
        {
            return Ok(());
        }
    }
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
    let data_directory = if cfg!(target_os = "macos") && qa_isolated && !cfg!(feature = "macos-qa")
    {
        None
    } else {
        #[cfg(all(target_os = "macos", debug_assertions))]
        if let Some(profile) = qa_notification_profile.as_ref() {
            Some(profile.settings_directory.clone())
        } else {
            settings::settings_directory()
        }
        #[cfg(not(all(target_os = "macos", debug_assertions)))]
        settings::settings_directory()
    };
    let settings_path = if data_directory.is_some() {
        settings::settings_path().unwrap_or_default()
    } else {
        PathBuf::new()
    };
    // The legacy "Agent Monitor" folder belongs to old EXE builds only. The
    // Store build never migrates automatically; it offers an explicit import.
    #[cfg(not(target_os = "macos"))]
    if let Some(directory) = data_directory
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
    // Debug-only visual review aid: override the theme/language in memory (never saved).
    #[cfg(debug_assertions)]
    {
        let preview_theme = arg_value(&args, "--preview-theme=");
        let preview_language = arg_value(&args, "--preview-language=");
        if (preview_theme.is_some() || preview_language.is_some())
            && let Ok(mut current) = config.lock()
        {
            if let Some(theme) = preview_theme {
                current.theme_mode = match theme {
                    "light" => ThemeMode::Light,
                    "bluish" => ThemeMode::BluishDark,
                    _ => ThemeMode::Graphite,
                };
            }
            if let Some(language) = preview_language {
                current.language = match language {
                    "en" => Language::English,
                    "pl" => Language::Polish,
                    "ru" => Language::Russian,
                    _ => Language::Ukrainian,
                };
            }
        }
    }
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
    apply_current_to_both(&window, &initial_snapshot, &config);
    {
        let settings = lock_settings(&config);
        update_settings_window(
            &settings_window,
            &settings,
            resolve_locale(&settings),
            system_light(&settings),
            &initial_snapshot,
            now_unix(),
        );
    }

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
    let app_context = AppContext {
        config: config.clone(),
        path: settings_path.clone(),
        sender: settings_sender.clone(),
        window: window.as_weak(),
        panel: settings_window.as_weak(),
        snapshot: current.clone(),
    };
    register_settings_sync(app_context.clone());
    wire_settings_callbacks(
        &settings_window,
        &app_context,
        qa_isolated,
        claude_bridge_enabled,
        &alerts,
    );
    #[cfg(target_os = "macos")]
    wire_open_notification_settings(&settings_window, open_macos_notification_settings);
    #[cfg(target_os = "macos")]
    {
        let config = config.clone();
        let window = settings_window.as_weak();
        let refresh: Rc<dyn Fn()> = Rc::new(move || {
            let alerts_enabled = lock_settings(&config).alerts_enabled;
            let window = window.clone();
            let config = config.clone();
            notifications::refresh_macos_authorization(move |status| {
                apply_macos_authorization_state(window, config, status, alerts_enabled);
            });
        });
        MACOS_NOTIFICATION_REFRESH.with(|slot| *slot.borrow_mut() = Some(refresh));
    }
    settings_window
        .set_updates_ui_visible(update_checker::APP_UPDATES_ENABLED || cfg!(feature = "macos-qa"));
    #[cfg(debug_assertions)]
    if qa_isolated
        && QA_ABOUT_PREVIEW
            .lock()
            .is_ok_and(|preview| preview.is_some())
    {
        settings_window.set_updates_ui_visible(true);
    }
    #[cfg(windows)]
    let native_tray = match tray::NativeTray::start() {
        Ok(result) => result,
        Err(error) => {
            eprintln!("Windows tray initialization failed: {error}. The application will exit.");
            return Ok(());
        }
    };
    #[cfg(windows)]
    {
        let _ = TRAY_NOTIFIER.set(native_tray.notifier());
        update_installed_tray_icon(&initial_snapshot, &lock_settings(&config));
    }
    #[cfg(windows)]
    if !qa_isolated {
        settings_window.on_show_test_notification({
            let notifier = native_tray.notifier();
            let config = config.clone();
            move || {
                let settings = lock_settings(&config);
                let labels = resolve_locale(&settings).settings();
                notifier.notify(
                    labels.test_title,
                    labels.test_message,
                    settings.popup_duration_seconds,
                );
            }
        });
    }
    #[cfg(target_os = "macos")]
    settings_window.on_show_test_notification({
        let current = current.clone();
        let alerts = alerts.clone();
        let config = config.clone();
        let status_window = settings_window.as_weak();
        move || {
            let labels = locale_of(&config).settings();
            let result_window = status_window.clone();
            let result_config = config.clone();
            let authorized_window = status_window.clone();
            let authorized_alerts = alerts.clone();
            let authorized_snapshot = current.clone();
            let authorized_settings = config.clone();
            let pending_window = status_window.clone();
            let pending_config = config.clone();
            notifications::request_test_macos(
                labels.test_title.into(),
                labels.test_message.into(),
                "aum.test".into(),
                move |status| {
                    set_macos_test_feedback(result_window, result_config, status);
                },
                move || {
                    let _ = slint::invoke_from_event_loop(move || {
                        recheck_current_macos_alerts(
                            authorized_alerts,
                            authorized_snapshot,
                            authorized_settings,
                            authorized_window,
                        );
                    });
                },
                move || {
                    set_macos_notification_feedback(
                        pending_window,
                        pending_config,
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
    let update_wiring = UpdateWiring {
        panel: settings_window.as_weak(),
        config: config.clone(),
        settings_path: settings_path.clone(),
        qa_isolated,
        demo_mode,
        notifier: worker_notifier.clone(),
    };
    let _update_timer = start_update_service(&update_wiring, &settings_window);
    #[cfg(all(any(windows, target_os = "macos"), debug_assertions))]
    let _qa_update_offer = qa_update_offer(&args, qa_isolated, &update_wiring, &settings_window);

    #[cfg(target_os = "macos")]
    let macos_menu_slot = Rc::new(RefCell::new(
        None::<std::rc::Weak<macos_menu_bar::MacosMenuBar>>,
    ));

    // The main and hover-preview windows reuse the same Slint component and
    // shared snapshot, but their lifecycle controllers own different HWNDs.
    let icon_rect: Rc<dyn Fn() -> Option<tray::IconRect>> = {
        #[cfg(windows)]
        {
            let notifier = native_tray.notifier();
            Rc::new(move || notifier.icon_rect())
        }
        #[cfg(target_os = "macos")]
        {
            let slot = macos_menu_slot.clone();
            Rc::new(move || {
                slot.borrow()
                    .as_ref()
                    .and_then(std::rc::Weak::upgrade)
                    .and_then(|manager| manager.icon_rect())
            })
        }
        #[cfg(all(not(windows), not(target_os = "macos")))]
        Rc::new(|| None)
    };
    let flyout = flyout::Flyout::new(&window, {
        let icon_rect = icon_rect.clone();
        move || icon_rect()
    });
    let hover_preview =
        flyout::Flyout::new_with_main(&preview_window, Some(&window), move || icon_rect());
    #[cfg(target_os = "macos")]
    let macos_hover_slot = Rc::new(RefCell::new(None::<std::rc::Weak<macos_hover::MacosHover>>));

    #[cfg(target_os = "macos")]
    let macos_hover_controller = {
        let snapshot = current.clone();
        let config = config.clone();
        macos_hover::MacosHover::new(hover_preview.clone(), &window, move || {
            apply_latest_to_preview(&snapshot, &config);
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
        let refresh_request = request_refresh.clone();
        let settings = settings_window.as_weak();
        let quit = Rc::new(|| {
            let _ = slint::quit_event_loop();
        });
        let actions = macos_menu_bar::MenuActions {
            open: Rc::new(move || {
                apply_latest_to_window(&open_window, &open_snapshot, &open_config);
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
                        open_update_in_settings(&settings);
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
        match macos_menu_bar::MacosMenuBar::new(mtm, actions, locale_of(&config)) {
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
    let icon_retry_timer = Rc::new(slint::Timer::default());
    #[cfg(windows)]
    let dispatch: Rc<dyn Fn(tray::TrayEvent)> = {
        let resume_timer = resume_timer.clone();
        let icon_retry_timer = icon_retry_timer.clone();
        let settings = settings_window.as_weak();
        let live_window = window.as_weak();
        let live_snapshot = current.clone();
        let live_config = config.clone();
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
                apply_latest_to_preview(&live_snapshot, &live_config);
                hover_preview.hover();
            }
            tray::TrayEvent::Pointer => hover_preview.pointer_over_icon(),
            tray::TrayEvent::OpenFull => {
                apply_latest_to_window(&live_window, &live_snapshot, &live_config);
                hover_preview.dismiss_preview();
                flyout.open_full();
            }
            tray::TrayEvent::Refresh => {
                apply_latest_to_window(&live_window, &live_snapshot, &live_config);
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
                let locale = resolve_locale(&settings);
                tray_menu::open(&menu, (x, y), theme, locale);
            }
            tray::TrayEvent::Resumed => {
                if let Ok(snapshot) = live_snapshot.lock() {
                    update_installed_tray_icon(&snapshot, &lock_settings(&live_config));
                }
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
            tray::TrayEvent::IconRefresh { retry_delay_ms } => {
                if retry_delay_ms == 0 {
                    if let Ok(snapshot) = live_snapshot.lock() {
                        update_installed_tray_icon(&snapshot, &lock_settings(&live_config));
                    }
                    // Explorer restarted: re-assert tool-window style on any visible popup.
                    if let Some(popup) = live_window.upgrade()
                        && popup.window().is_visible()
                    {
                        let _ = apply_popup_taskbar_style(&popup);
                    }
                    PREVIEW_WINDOW.with(|preview| {
                        if let Some(preview) =
                            preview.borrow().as_ref().and_then(slint::Weak::upgrade)
                            && preview.window().is_visible()
                        {
                            let _ = apply_popup_taskbar_style(&preview);
                        }
                    });
                } else {
                    let snapshot = live_snapshot.clone();
                    let config = live_config.clone();
                    icon_retry_timer.start(
                        slint::TimerMode::SingleShot,
                        Duration::from_millis(retry_delay_ms),
                        move || {
                            if let Ok(snapshot) = snapshot.lock() {
                                update_installed_tray_icon(&snapshot, &lock_settings(&config));
                            }
                        },
                    );
                }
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
    {
        let dispatch = dispatch.clone();
        native_tray.install_dispatcher(move |event| dispatch(event));
    }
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
        let current = current.clone();
        let refresh: Rc<dyn Fn()> = Rc::new(move || {
            let settings = lock_settings(&config);
            if !macos_sync_appearance(&settings) {
                return;
            }
            apply_latest_to_window(&weak_window, &current, &config);
            #[cfg(debug_assertions)]
            if let Some(directory) = QA_SNAPSHOT_DIRECTORY.get() {
                let light = MACOS_NATIVE_LIGHT.load(Ordering::Acquire);
                let directory = directory.clone();
                slint::Timer::single_shot(Duration::from_millis(400), move || {
                    qa_snapshot_windows(&directory, if light { "light" } else { "dark" });
                });
            }
            if let (Some(panel), Ok(snapshot)) = (weak_panel.upgrade(), current.lock()) {
                if panel.window().is_visible() {
                    update_settings_window(
                        &panel,
                        &settings,
                        resolve_locale(&settings),
                        system_light(&settings),
                        &snapshot,
                        now_unix(),
                    );
                } else {
                    mark_settings_dirty();
                }
            }
        });
        let timer = Rc::new(slint::Timer::default());
        let mtm = objc2_foundation::MainThreadMarker::new()
            .expect("the UI thread is the macOS main thread");
        macos_appearance::observe_changes(mtm, move || {
            eprintln!("APPEARANCE: change signal");
            let refresh = refresh.clone();
            let settle = timer.clone();
            timer.start(slint::TimerMode::SingleShot, Duration::ZERO, move || {
                refresh();
                let refresh = refresh.clone();
                settle.start(
                    slint::TimerMode::SingleShot,
                    Duration::from_millis(400),
                    move || refresh(),
                );
            });
        })
    };
    #[cfg(all(target_os = "macos", debug_assertions))]
    if let Some(directory) = arg_value(&args, "--qa-snapshot=") {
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
    if qa_isolated && let Some(directory) = arg_value(&args, "--qa-snapshot=") {
        let directory = PathBuf::from(directory);
        let _ = std::fs::create_dir_all(&directory);
        if let Some((w, h)) = arg_value(&args, "--qa-work-area=")
            .and_then(|value| value.split_once('x'))
            .and_then(|(w, h)| Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?)))
        {
            let _ = QA_WORK_AREA.set((w, h));
        }
        let tab: i32 = arg_value(&args, "--qa-snapshot-tab=")
            .and_then(|value| value.parse().ok())
            .unwrap_or(UPDATES_TAB as i32);
        let name = arg_value(&args, "--qa-snapshot-name=")
            .unwrap_or("about")
            .to_owned();
        show_settings_centered(&settings_window);
        let panel = settings_window.as_weak();
        slint::Timer::single_shot(Duration::from_millis(1500), move || {
            if let Some(panel) = panel.upgrade() {
                panel.invoke_select_settings_tab(tab);
                let size = panel.window().size();
                let scale = panel.window().scale_factor();
                eprintln!(
                    "QA_SNAPSHOT: {name} scale={scale} required_logical={:.1} window_px={}x{} window_logical={:.1}x{:.1} scroll_extent={} viewport={} content={}",
                    panel.get_required_settings_height(),
                    size.width,
                    size.height,
                    size.width as f32 / scale,
                    size.height as f32 / scale,
                    panel.get_settings_scroll_max_extent(),
                    panel.get_settings_scroll_viewport_height(),
                    panel.get_settings_scroll_content_height(),
                );
                let _ = write_window_snapshot_png(
                    panel.window(),
                    &directory.join(format!("{name}.png")),
                );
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
        let provider = macos_discovery::MacosCodexRateLimitProvider::new(
            lock_settings(&config).macos_codex_executable_override,
        );
        #[cfg(not(target_os = "macos"))]
        let provider = CodexAppServerClient::new(CodexClientConfig::default());
        let worker_snapshot = current.clone();
        let worker_config = config.clone();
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
            window.as_weak(),
            settings_window.as_weak(),
        );
    }

    let countdown_window = window.as_weak();
    let countdown_snapshot = current.clone();
    let countdown_config = config.clone();
    let countdown_timer = slint::Timer::default();
    countdown_timer.start(
        slint::TimerMode::Repeated,
        Duration::from_secs(60),
        move || {
            if let (Some(window), Ok(snapshot)) =
                (countdown_window.upgrade(), countdown_snapshot.lock())
            {
                apply_current_to_both(&window, &snapshot, &countdown_config);
                sync_tray_icon(&snapshot, &lock_settings(&countdown_config));
            }
        },
    );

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
        if let Some(tab) = arg_value(&args, "--preview-settings=")
            .and_then(|tab| tab.parse::<i32>().ok())
            .filter(|tab| valid_settings_tab(*tab))
        {
            settings_window.set_selected_tab(tab);
            show_settings_centered(&settings_window);
        }
        // Font audit: render with another family (in memory only).
        if let Some(family) = arg_value(&args, "--preview-font=") {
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
    // tray dispatcher and macOS from the native status-item callbacks. Windows
    // monitor/DPI/work-area layout updates are event-driven through the
    // Settings window subclass (`settings_geometry.rs`), with no polling timer.

    #[cfg(target_os = "macos")]
    let worker = Arc::new(Mutex::new(worker));
    #[cfg(target_os = "macos")]
    let unregister_quit = macos_shutdown::observe_native_quit(cancellation.clone(), worker.clone());

    // F9.4: after an update, tell the helper that this version started well.
    #[cfg(windows)]
    slint::Timer::single_shot(Duration::from_secs(5), move || {
        update_helper::report_health_if_pending(qa_isolated)
    });
    #[cfg(target_os = "macos")]
    if (!qa_isolated || cfg!(feature = "macos-qa")) && packaged::is_confirmed_unpackaged() {
        if let Some(root) = settings::settings_directory() {
            let update_dir = root.join("update");
            thread::spawn(move || {
                macos_update_runtime::report_health_after_start(&update_dir, APP_VERSION);
            });
        }
    }

    #[cfg(all(target_os = "macos", feature = "macos-qa"))]
    eprintln!("MACOS_UPDATE_QA_SHUTDOWN: event loop entering");
    let result = slint::run_event_loop_until_quit();
    #[cfg(all(target_os = "macos", feature = "macos-qa"))]
    eprintln!("MACOS_UPDATE_QA_SHUTDOWN: event loop returned");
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

/// LaunchServices normally connects GUI app stderr to `/dev/null`. In the
/// disposable updater QA build only, keep app and inherited helper stderr in
/// the private QA profile so handoff failures remain diagnosable.
#[cfg(all(target_os = "macos", feature = "macos-qa"))]
fn configure_macos_qa_stderr() {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let Some(directory) = settings::settings_directory() else {
        return;
    };
    let directory = directory.join("update");
    if std::fs::create_dir_all(&directory).is_err() {
        return;
    }
    let Ok(canonical) = std::fs::canonicalize(&directory) else {
        return;
    };
    if canonical != directory {
        return;
    }
    let path = directory.join("qa-stderr.log");
    let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
    else {
        return;
    };
    let Ok(metadata) = file.metadata() else {
        return;
    };
    if !metadata.is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return;
    }
    unsafe {
        libc::dup2(std::os::fd::AsRawFd::as_raw_fd(&file), libc::STDERR_FILENO);
    }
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
        macos_discovery::MacosCodexRateLimitProvider::new(settings.macos_codex_executable_override);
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
        let wait_signal = async {
            tokio::select! {
                result = tokio::signal::ctrl_c() => result.map_err(|_| "signal_unavailable"),
                _ = sigterm.recv() => Ok(()),
            }
        };
        let result = tokio::select! {
            result = &mut request => result.map(|_| ()),
            signal = wait_signal => {
                signal?;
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

#[cfg(all(windows, debug_assertions))]
use tray::cursor_position;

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
    let claude_ctx = context.clone();
    let claude_cancellation = cancellation.clone();
    let claude_settings = settings.clone();
    let cli_settings = settings.clone();
    let pipe_settings = settings.clone();
    let pipe_wait_cancellation = cancellation.clone();
    let claude_updates = async move {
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
                    claude_ctx.commit_snapshot(|current| current.replace_claude(snapshot), None);
                }
                usage = cli_receiver.recv() => {
                    let Some(usage) = usage else { continue };
                    if !claude_settings.borrow().claude_enabled
                        || !claude_settings.borrow().claude_cli_refresh_enabled
                    { continue; }
                    match usage {
                        claude_refresher::ClaudeRefreshEvent::Completed { request_id, snapshot } => {
                            let cache_started = std::time::Instant::now();
                            claude_ctx.commit_snapshot(|current| current.merge_claude_usage(snapshot), request_id);
                            eprintln!("CLAUDE_REFRESH: cache_updated request_id={} cache_ms={}", request_id.map_or_else(|| "background".into(), |id| id.to_string()), cache_started.elapsed().as_millis());
                        }
                        claude_refresher::ClaudeRefreshEvent::Failed { request_id, failure } => {
                            claude_ctx.commit_snapshot(|current| match failure {
                                claude_refresher::ClaudeRefreshFailure::CliMissing => {
                                    current.replace_claude_cli_missing()
                                }
                                failure => current.replace_claude_refresh_error(failure),
                            }, request_id);
                            eprintln!("CLAUDE_REFRESH: cache_updated request_id={} result=failed category={} retained_last_good=true", request_id.map_or_else(|| "background".into(), |id| id.to_string()), failure.category());
                        }
                    }
                }
            }
        }
    };
    let pipe_snapshot = context.current.clone();
    let pipe_window = context.window.clone();
    let pipe_settings_window = context.settings_window.clone();
    let pipe_config = context.config.clone();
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
            queue_ui_snapshot_for_refresh(
                pipe_window.clone(),
                pipe_settings_window.clone(),
                pipe_snapshot.clone(),
                pipe_config.clone(),
                None,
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
    context.commit_snapshot(
        |current| current.replace_codex(state.snapshot().clone()),
        None,
    );
}

fn apply_current_to_both(
    main: &MainWindow,
    snapshot: &adapter::UiSnapshot,
    config: &SharedSettings,
) {
    let settings = lock_settings(config);
    let locale = resolve_locale(&settings);
    let now = now_unix();
    let light = system_light(&settings);
    adapter::apply_config(main, snapshot, now, &settings, locale, light);
    PREVIEW_WINDOW.with(|preview| {
        if let Some(preview) = preview.borrow().as_ref().and_then(slint::Weak::upgrade) {
            adapter::apply_config(&preview, snapshot, now, &settings, locale, light);
        }
    });
}

fn apply_latest_to_window(
    window: &slint::Weak<MainWindow>,
    snapshot: &SharedSnapshot,
    config: &SharedSettings,
) {
    if let (Some(window), Ok(snapshot)) = (window.upgrade(), snapshot.lock()) {
        apply_current_to_both(&window, &snapshot, config);
    }
}

fn apply_latest_to_preview(snapshot: &SharedSnapshot, config: &SharedSettings) {
    if let Ok(snapshot) = snapshot.lock() {
        let settings = lock_settings(config);
        let locale = resolve_locale(&settings);
        PREVIEW_WINDOW.with(|preview| {
            if let Some(preview) = preview.borrow().as_ref().and_then(slint::Weak::upgrade) {
                adapter::apply_config(
                    &preview,
                    &snapshot,
                    now_unix(),
                    &settings,
                    locale,
                    system_light(&settings),
                );
            }
        });
    }
}

/// Provider workers publish snapshots through Slint's event loop. The shared
/// cache remains authoritative, so a flyout opened later can also apply its
/// newest value even if it was hidden when this callback was queued.
fn queue_ui_snapshot_for_refresh(
    window: slint::Weak<MainWindow>,
    panel: slint::Weak<SettingsWindow>,
    snapshot: SharedSnapshot,
    config: SharedSettings,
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
        apply_current_to_both(&window, &snapshot, &config);
        let settings = lock_settings(&config);
        sync_tray_icon(&snapshot, &settings);
        if let Some(id) = refresh_id {
            eprintln!(
                "CLAUDE_REFRESH: ui_updated request_id={id} propagation_ms={}",
                queued_at.elapsed().as_millis()
            );
            window.invoke_refresh_finished();
        }
        if let Some(panel) = panel.upgrade() {
            sync_settings_on_snapshot(&panel, &settings, &snapshot, now_unix());
        }
    });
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

#[cfg(feature = "macos-qa")]
const APP_VERSION: &str = match option_env!("AUM_MACOS_QA_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};
#[cfg(not(feature = "macos-qa"))]
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Whether closing Settings now leaves the one-time invitation unanswered
/// while it is in front of the user (the Updates tab, update block visible).
fn invitation_closed_unanswered(updates_visible: bool, invitation_visible: bool, tab: i32) -> bool {
    updates_visible && invitation_visible && tab == UPDATES_TAB as i32
}

/// Settings tabs: General, Agents, Notifications, Updates, About.
const UPDATES_TAB: usize = 3;

/// The page of the pending release, or the releases overview.
fn update_release_url() -> String {
    match UPDATE_UI.lock().ok().and_then(|ui| ui.pending.clone()) {
        Some(version) => format!("{RELEASES_PAGE}/tag/v{version}"),
        None => RELEASES_PAGE.to_string(),
    }
}

/// Stores whether an installer is ready and only then repaints, so the update
/// block never shows the previous readiness.
#[cfg(any(target_os = "macos", test))]
fn store_installer_ready(
    state: &std::sync::Mutex<UpdateUiState>,
    ready: bool,
    repaint: impl FnOnce(),
) {
    if let Ok(mut ui) = state.lock() {
        ui.installer_ready = ready;
    }
    // The lock is released: the repaint reads the state again.
    repaint();
}

fn update_ui_inputs(settings: &AppSettings) -> UpdateUiInputs {
    let (phase, channel, ready) = UPDATE_UI
        .lock()
        .map(|ui| (ui.phase.clone(), ui.channel, ui.installer_ready))
        .unwrap_or((update_service::Phase::Idle, Channel::Unknown, false));
    let isolated = (QA_ISOLATED.load(Ordering::Acquire) && !cfg!(feature = "macos-qa"))
        || DEMO_MODE.load(Ordering::Acquire);
    let consent = update_channel::consent_for(settings, channel, isolated);
    (update_service::surface(channel, consent), phase, ready)
}

fn render_update_block(window: &SettingsWindow, locale: Locale, inputs: &UpdateUiInputs) {
    let vm = update_ui::view(locale, inputs.0, &inputs.1, inputs.2, APP_VERSION);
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
        AboutPreviewStatus::FailedInstallLeftovers => {
            (failed(Stage::Install, Failure::ForeignLeftovers), true)
        }
    };
    (update_service::surface(channel, consent), phase, ready)
}

/// Whether the update service may run at all in this process.
fn update_service_enabled(qa_isolated: bool, demo_mode: bool, channel: Channel) -> bool {
    (update_checker::APP_UPDATES_ENABLED || cfg!(feature = "macos-qa"))
        && (!qa_isolated || cfg!(feature = "macos-qa"))
        && !demo_mode
        && channel.may_contact_network()
}

fn automatic_update_tick_due(due: bool, requested: bool, busy: bool) -> bool {
    !busy && (requested || due)
}

/// Everything the update service needs from the application.
struct UpdateWiring {
    panel: slint::Weak<SettingsWindow>,
    config: SharedSettings,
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
    controller: Arc<update_service::Controller>,
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "macOS notifies through its own center")
    )]
    notifier: Option<tray::TrayNotifier>,
}

#[cfg_attr(
    not(windows),
    allow(dead_code, reason = "read by the Windows tray menu")
)]
fn pending_update_version() -> Option<String> {
    UPDATE_UI.lock().ok().and_then(|ui| ui.pending.clone())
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
            let settings = lock_settings(&context.config);
            let locale = resolve_locale(&settings);
            #[cfg(target_os = "macos")]
            macos_menu_bar::MacosMenuBar::installed_set_update(pending.as_deref(), locale);
            if let Some(panel) = context.panel.upgrade() {
                if panel.window().is_visible() {
                    render_update_block(&panel, locale, &update_ui_inputs(&settings));
                } else {
                    mark_settings_dirty();
                }
            }
        }
        update_service::Event::NewVersion(version) => {
            // The existing notification system and its master switch.
            let settings = lock_settings(&context.config);
            if !settings.alerts_enabled {
                return;
            }
            let locale = resolve_locale(&settings);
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
    settings.invoke_select_settings_tab(UPDATES_TAB as i32);
    show_settings_centered(settings);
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

    let version = arg_value(args, "--qa-update-offer=")?.to_owned();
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
                    let locale = locale_of(&context.config);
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
#[cfg(windows)]
fn windows_update_exit_app() -> update_helper::adapter::ExitApp {
    Box::new(|request| {
        let _ = slint::invoke_from_event_loop(move || {
            if request.still_wanted() {
                let _ = slint::quit_event_loop();
            }
        });
    })
}

fn start_update_service(
    wiring: &UpdateWiring,
    window: &SettingsWindow,
) -> Option<(slint::Timer, slint::Timer)> {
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
    if (!update_checker::APP_UPDATES_ENABLED && !cfg!(feature = "macos-qa"))
        || (wiring.qa_isolated && !cfg!(feature = "macos-qa"))
        || wiring.demo_mode
    {
        return None;
    }
    let (qa_isolated, demo_mode) = (wiring.qa_isolated, wiring.demo_mode);
    let channel = update_channel::detect(qa_isolated, demo_mode);
    if let Ok(mut ui) = UPDATE_UI.lock() {
        ui.channel = channel;
    }
    // The Settings window is rendered before native package detection runs.
    // Refresh it now so the initial `Unknown` placeholder does not remain visible.
    {
        let settings = lock_settings(&wiring.config);
        render_update_block(
            window,
            resolve_locale(&settings),
            &update_ui_inputs(&settings),
        );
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
                        (qa_isolated && !cfg!(feature = "macos-qa")) || demo_mode,
                    ),
                    storage: update_channel::storage_health(&path),
                    channel,
                }
            })
        };
        #[cfg(target_os = "macos")]
        let mac_staging = if matches!(
            channel,
            agent_usage_monitor_core::update::Channel::MacDmgIntel
                | agent_usage_monitor_core::update::Channel::MacDmgArm64
        ) {
            // A new profile may not exist until the first Settings change.
            // Create its parent before the updater makes its private 0700 tree.
            match dir.parent() {
                Some(profile_dir) => match std::fs::create_dir_all(profile_dir) {
                    Ok(()) => match macos_update_runtime::MacDmgStaging::create(&dir, channel) {
                        Ok(staging) => Some(Arc::new(staging)),
                        Err(error) => {
                            eprintln!(
                                "MACOS_UPDATE_STAGING: initialization failed ({})",
                                error.kind()
                            );
                            None
                        }
                    },
                    Err(error) => {
                        eprintln!(
                            "MACOS_UPDATE_STAGING: profile directory creation failed ({})",
                            error.kind()
                        );
                        None
                    }
                },
                None => None,
            }
        } else {
            None
        };
        let engine = CoreEngine::new(
            &dir,
            Arc::new(SystemClock::new()),
            transport,
            TrustAnchors::for_channel(channel.trust_channel()),
            source,
            channel,
            APP_VERSION,
        )
        .ok()?;
        #[cfg(target_os = "macos")]
        let engine = match mac_staging.as_ref() {
            Some(staging) => {
                let staging_policy: Arc<dyn update_service::StagingPolicy> = staging.clone();
                engine.with_staging(staging_policy)
            }
            None => engine,
        };
        // The Windows installer channel stages the package under the
        // transaction journal and installs through the helper (F9.4c); every
        // other channel keeps `UnavailableInstaller`.
        #[cfg(windows)]
        let (engine, installer): (CoreEngine, Arc<dyn update_service::InstallerAdapter>) =
            if channel == agent_usage_monitor_core::update::Channel::WindowsPortable {
                // F9.5e: the same helper architecture; the channel operations replace files
                // by rename. Only an explicit `--enable-claude-bridge` is carried (DP-8).
                (
                    update_helper::with_windows_staging(engine, channel),
                    update_helper::windows_portable_adapter(
                        windows_update_exit_app(),
                        claude_bridge_argument(),
                    ),
                )
            } else if channel == agent_usage_monitor_core::update::Channel::WindowsInstaller {
                (
                    update_helper::with_windows_staging(engine, channel),
                    // The exit is executed on the UI thread, which may be late: it is
                    // asked again there whether this transaction still wants it (F-1).
                    update_helper::windows_installer_adapter(windows_update_exit_app()),
                )
            } else {
                (engine, Arc::new(UnavailableInstaller))
            };
        #[cfg(target_os = "macos")]
        let installer: Arc<dyn update_service::InstallerAdapter> = match mac_staging {
            Some(staging) => Arc::new(macos_update_runtime::MacInstallerAdapter::new(
                staging,
                Arc::new(|| {
                    let _ = slint::invoke_from_event_loop(|| {
                        let _ = slint::quit_event_loop();
                    });
                }),
            )),
            None => Arc::new(UnavailableInstaller),
        };
        #[cfg(not(any(windows, target_os = "macos")))]
        let installer: Arc<dyn update_service::InstallerAdapter> = Arc::new(UnavailableInstaller);
        let controller = Arc::new(update_service::Controller::new(
            Arc::new(engine),
            installer,
            NotifiedStore::open(&dir),
        ));
        if let Ok(mut ui) = UPDATE_UI.lock() {
            ui.installer_ready = controller.installer_ready();
        }
        let context = UpdateEventContext {
            panel: wiring.panel.clone(),
            config: wiring.config.clone(),
            controller,
            notifier: wiring.notifier.clone(),
        };
        AUTO_UPDATE_CHECK_REQUESTED.store(false, Ordering::Release);
        // How the last update ended, when it ended badly and the user has not
        // been told: the previous version is confirmed (`Reverted`) or not
        // (`Unconfirmed`).
        #[cfg(windows)]
        if let Some(failure) = update_helper::take_unreported_outcome() {
            let context = context.clone();
            let _ = slint::invoke_from_event_loop(move || {
                apply_update_event(
                    update_service::Event::Phase(update_service::Phase::Failed {
                        stage: update_service::Stage::Install,
                        failure,
                    }),
                    &context,
                )
            });
        }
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
        // The persistent ledger seeds the next wake-up once. Every tick before
        // that deadline touches only this monotonic deadline; the worker, live
        // settings and all other filesystem checks are deferred until due.
        // The Engine still atomically rechecks and reserves the attempt.
        let next_automatic_check = Arc::new(Mutex::new(
            Instant::now() + context.controller.automatic_check_delay(),
        ));
        let tick = {
            let context = context.clone();
            let next_automatic_check = next_automatic_check.clone();
            move || {
                let now = Instant::now();
                let requested = AUTO_UPDATE_CHECK_REQUESTED.load(Ordering::Acquire);
                let due = next_automatic_check
                    .lock()
                    .map(|deadline| now >= *deadline)
                    .unwrap_or(false);
                if !automatic_update_tick_due(due, requested, context.controller.is_busy()) {
                    return;
                }
                if requested {
                    AUTO_UPDATE_CHECK_REQUESTED.store(false, Ordering::Release);
                }
                let settings = lock_settings(&context.config);
                let consent_enabled = matches!(
                    update_ui_inputs(&settings).0,
                    update_service::Surface::Checks {
                        automatic: true,
                        ..
                    }
                );
                if !consent_enabled {
                    if let Ok(mut deadline) = next_automatic_check.lock() {
                        *deadline = Instant::now()
                            + agent_usage_monitor_core::update::AUTOMATIC_CHECK_INTERVAL;
                    }
                    return;
                }
                if context.controller.is_busy() {
                    return;
                }
                if let Ok(mut deadline) = next_automatic_check.lock() {
                    *deadline = Instant::now() + Duration::from_secs(60);
                }
                let next_automatic_check = next_automatic_check.clone();
                spawn_update_worker(&context, move |controller, emit| {
                    controller.run_check(CheckKind::Automatic, emit);
                    let delay = controller.automatic_check_delay();
                    let delay = if delay.is_zero() {
                        AUTO_UPDATE_RETRY_FLOOR
                    } else {
                        delay
                    };
                    let deadline = Instant::now() + delay;
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Ok(mut next) = next_automatic_check.lock() {
                            *next = deadline;
                        }
                    });
                });
            }
        };
        let startup_timer = slint::Timer::default();
        startup_timer.start(
            slint::TimerMode::SingleShot,
            Duration::from_secs(3),
            tick.clone(),
        );
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, Duration::from_secs(60), tick);
        Some((startup_timer, timer))
    }
}

fn settings_mutation_guard() -> std::sync::MutexGuard<'static, ()> {
    SETTINGS_MUTATION_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn sync_tray_icon(snapshot: &adapter::UiSnapshot, settings: &AppSettings) {
    #[cfg(target_os = "macos")]
    macos_menu_bar::MacosMenuBar::update_installed_icon(snapshot, settings);
    #[cfg(windows)]
    update_installed_tray_icon(snapshot, settings);
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = (snapshot, settings);
}

#[cfg(windows)]
static TRAY_NOTIFIER: std::sync::OnceLock<tray::TrayNotifier> = std::sync::OnceLock::new();

#[cfg(windows)]
pub(crate) fn update_installed_tray_icon(snapshot: &adapter::UiSnapshot, settings: &AppSettings) {
    if let Some(notifier) = TRAY_NOTIFIER.get() {
        notifier.update_icon(
            snapshot.tray_values(settings.codex_enabled, settings.claude_enabled, now_unix()),
            !system_light(settings),
            settings.warning_threshold,
            settings.critical_threshold,
        );
    }
}

/// Realized Win32 `HWND` of a Slint window, if available.
#[cfg(windows)]
pub(crate) fn win32_hwnd(window: &slint::Window) -> Option<windows_sys::Win32::Foundation::HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = window.window_handle();
    let handle = handle.window_handle().ok()?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return None;
    };
    Some(handle.hwnd.get() as windows_sys::Win32::Foundation::HWND)
}

/// Native window handle of a Slint window (0 when unavailable).
pub(crate) fn native_window_handle(window: &slint::Window) -> isize {
    #[cfg(windows)]
    {
        win32_hwnd(window).map_or(0, |hwnd| hwnd as isize)
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        0
    }
}

/// Marks a frameless popup/menu window as a tool window (no taskbar/Alt+Tab).
#[cfg(windows)]
pub(crate) fn apply_tool_window_exstyle(hwnd: windows_sys::Win32::Foundation::HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    };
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
}

fn open_repository() {
    open_url("https://github.com/valenticus/agent-usage-monitor");
}

fn open_issues() {
    open_url("https://github.com/valenticus/agent-usage-monitor/issues");
}

/// `open` gets the address as one argument after `--`, without a shell, and
/// only an HTTPS address: anything else could name a file or an application.
#[cfg(target_os = "macos")]
fn macos_open_command(address: &str) -> Option<std::process::Command> {
    use std::process::{Command, Stdio};
    if !address.starts_with("https://") {
        return None;
    }
    let mut command = Command::new("/usr/bin/open");
    command
        .arg("--")
        .arg(address)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Some(command)
}

fn open_url(address: &str) {
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = address;
    // Waited for on its own thread, so the UI never blocks and no zombie is left.
    #[cfg(target_os = "macos")]
    if let Some(mut command) = macos_open_command(address) {
        std::thread::spawn(move || {
            if !matches!(command.status(), Ok(status) if status.success()) {
                eprintln!("LINK: could not open the address in the browser");
            }
        });
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        let operation: Vec<u16> = "open\0".encode_utf16().collect();
        let url = notifications::wide(address);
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
    let Some(hwnd) = win32_hwnd(window.window()) else {
        return false;
    };
    apply_tool_window_exstyle(hwnd);
    true
}

fn system_light(settings: &AppSettings) -> bool {
    #[cfg(target_os = "macos")]
    {
        let _ = settings;
        MACOS_NATIVE_LIGHT.load(Ordering::Acquire)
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
pub(crate) fn locale_of(config: &SharedSettings) -> Locale {
    resolve_locale(&lock_settings(config))
}
fn valid_settings_tab(tab: i32) -> bool {
    (0..=4).contains(&tab)
}

fn status_for(error: &ProviderError) -> ProviderStatus {
    if error.code == "codex_unavailable" {
        ProviderStatus::Unavailable
    } else {
        ProviderStatus::Error
    }
}
fn now_unix() -> i64 {
    agent_usage_monitor_core::now_unix_seconds()
}

#[cfg(test)]
mod tests {
    use agent_usage_monitor_core::{AlertKey, AlertSeverity, AlertWindow};

    #[cfg(target_os = "macos")]
    use super::resolve_macos_bridge_path;
    use super::{
        AboutPreview, AboutPreviewStatus, Channel, Distribution, PhysicalWorkArea,
        SettingsScreenSignature, about_display_distribution, alert_notification_copy,
        automatic_update_tick_due, settings_geometry, update_service_enabled,
    };

    #[test]
    fn automatic_update_poll_is_inert_until_due_unless_explicitly_requested() {
        assert!(!automatic_update_tick_due(false, false, false));
        assert!(automatic_update_tick_due(true, false, false));
        assert!(automatic_update_tick_due(false, true, false));
        assert!(!automatic_update_tick_due(true, true, true));
    }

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
        let claude_weekly = agent_usage_monitor_core::AlertEvent {
            key: AlertKey {
                provider_id: "claude".into(),
                window: AlertWindow::Weekly,
            },
            severity: AlertSeverity::Critical,
            remaining_percent: 8,
            reset_at: None,
            popup_duration_seconds: 8,
        };
        let (title, message) = alert_notification_copy(&claude_weekly, Locale::Uk);
        assert!(title.contains("Claude"));
        assert!(title.contains("тижневий ліміт"));
        assert_eq!(message, "Залишилося 8%");
        let (title, message) = alert_notification_copy(&claude_weekly, Locale::Pl);
        assert!(title.contains("limit tygodniowy"));
        assert_eq!(message, "Pozostało 8%");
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
    fn app_updates_run_only_for_channels_that_may_contact_the_release_server() {
        const { assert!(update_checker::APP_UPDATES_ENABLED) };
        for channel in [
            Channel::WindowsInstaller,
            Channel::WindowsPortable,
            Channel::MacDmgIntel,
            Channel::MacDmgArm64,
            Channel::Homebrew,
            Channel::Unmanaged,
        ] {
            assert!(update_service_enabled(false, false, channel), "{channel:?}");
            // QA isolation runs it only with the `macos-qa` feature, which
            // exists to update an isolated profile.
            assert_eq!(
                update_service_enabled(true, false, channel),
                cfg!(feature = "macos-qa"),
                "{channel:?}"
            );
            // Demo mode never does.
            for qa_isolated in [false, true] {
                assert!(
                    !update_service_enabled(qa_isolated, true, channel),
                    "{channel:?} qa={qa_isolated}"
                );
            }
        }
        // Microsoft Store (MSIX) and unknown identity never contact the server.
        for channel in [Channel::Msix, Channel::Unknown] {
            assert!(
                !update_service_enabled(false, false, channel),
                "{channel:?}"
            );
        }
        const UI: &str = include_str!("../ui/main.slint");
        assert!(UI.contains("in property <bool> updates-ui-visible: false;"));
        for gated in [
            "if root.updates-ui-visible && root.update-check-visible: update-check-button",
            "if root.updates-ui-visible && root.update-primary-visible: update-primary-button",
            "if root.updates-ui-visible && root.update-release-visible: update-release-button := SettingsButton",
            "visible: root.updates-ui-visible && root.update-invitation-visible;",
            "visible: root.updates-ui-visible && !root.store-build && root.update-auto-visible;",
            "height: root.updates-ui-visible && root.update-buttons-present ? 32px : 0px;",
        ] {
            assert!(UI.contains(gated), "{gated}");
        }
        // The update buttons use the standard AUM button style: no filled accent.
        assert!(!UI.contains("primary: true;"));
        const MAIN: &str = include_str!("main.rs");
        assert!(MAIN.contains(
            "settings_window.set_updates_ui_visible(update_checker::APP_UPDATES_ENABLED);"
        ));
        // The version stays visible; the distribution caption is platform-gated.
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
            // The distribution caption remains on Windows; macOS hides the
            // Windows-specific classification label.
            assert_eq!(
                window.get_settings_about_distribution_height() > 0.0,
                !cfg!(target_os = "macos")
            );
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
                window.invoke_select_settings_tab(4);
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
        window.invoke_select_settings_tab(4);
        let single_line_page = window.get_about_page_required_height();
        window.set_about_feature_tray(
            "Runs in the system tray and automatically refreshes agent usage limits".into(),
        );
        window.invoke_select_settings_tab(4);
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
    /// caption was squeezed narrower than its natural width. Fails when there
    /// is nothing to check; release builds skip it, they embed no element names.
    #[cfg(any(windows, target_os = "macos"))]
    fn assert_elements_inside_window(window: &SettingsWindow, context: &str) {
        use i_slint_backend_testing::ElementHandle;
        if !cfg!(debug_assertions) {
            return;
        }
        let scale = window.window().scale_factor().max(0.5);
        let size = window.window().size().to_logical(scale);
        for type_name in [
            "SettingsButton",
            "Text",
            "Card",
            "SettingsRow",
            "StatusChip",
        ] {
            let mut checked = 0;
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
                checked += 1;
            }
            // Only the active page is searched; every one of the five has text.
            assert!(
                checked > 0 || type_name != "Text",
                "{context}: no visible {type_name}, nothing was checked"
            );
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
            let (Some(shown), Some(natural)) = (
                width_of("SettingsButton::button-label"),
                width_of("SettingsButton::button-label-natural"),
            ) else {
                panic!("{context}: button caption elements were not found");
            };
            assert!(
                shown + 0.5 >= natural,
                "{context}: button {:?} caption is squeezed: shown {shown} < natural {natural}",
                button.accessible_label()
            );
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
                    // Ends on Updates (3), where the next state change lands.
                    for tab in [0, 1, 2, 4, 3] {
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
                            &format!("{locale:?}/{distribution:?} {} tab 3", status.name()),
                        );
                    }
                }
                // The other four tabs, with the tallest and the most unusual states.
                for status in [
                    AboutPreviewStatus::Idle,
                    AboutPreviewStatus::Invitation,
                    AboutPreviewStatus::Long,
                ] {
                    apply_preview(&window, locale, distribution, status);
                    fit_window_to_content(&window);
                    for tab in [0, 1, 2, 4] {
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
                            for tab in 0..5 {
                                window.invoke_select_settings_tab(tab);
                                assert_elements_inside_window(
                                    &window,
                                    &format!(
                                        "{locale:?}/{distribution:?} theme {theme_kind} tab {tab} {}",
                                        status.name()
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn closing_settings_with_the_invitation_shown_counts_as_no_answer() {
        assert!(invitation_closed_unanswered(true, true, 3));
        // Not in front of the user: another tab, no invitation, or updates off.
        assert!(!invitation_closed_unanswered(true, true, 0));
        assert!(!invitation_closed_unanswered(true, true, 1));
        assert!(!invitation_closed_unanswered(true, true, 2));
        assert!(!invitation_closed_unanswered(true, true, 4));
        assert!(!invitation_closed_unanswered(true, false, 3));
        assert!(!invitation_closed_unanswered(false, true, 3));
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

    /// The two update cards are separated like the Codex and Claude cards.
    /// Debug builds only: release builds embed no element ids or type names.
    #[cfg(all(debug_assertions, target_os = "macos"))]
    #[test]
    fn macos_update_cards_keep_the_card_gap() {
        use i_slint_backend_testing::ElementHandle;
        i_slint_backend_testing::init_no_event_loop();
        let panel = SettingsWindow::new().unwrap();
        panel.set_updates_ui_visible(true);
        panel.set_update_auto_visible(true);
        panel.set_macos_update_management(MacosUpdateManagementView {
            visible: true,
            title: "Management".into(),
            description: "Description".into(),
            checked: false,
        });
        panel.set_selected_tab(3);
        panel.show().unwrap();
        let card = |id: &str| {
            let card = ElementHandle::find_by_element_id(&panel, id)
                .next()
                .unwrap_or_else(|| panic!("{id} is missing"));
            (card.absolute_position().y, card.size().height)
        };
        let (top, height) = card("SettingsWindow::update-auto-card");
        let (next, next_height) = card("SettingsWindow::update-management-card");
        assert!(height > 0.0 && next_height > 0.0);
        assert!(
            (next - top - height - 8.0).abs() < 0.5,
            "gap {}",
            next - top - height
        );

        // Both cards end in the same switch. It only shows the stored consent:
        // a click asks the app, and nothing moves until the app renders it.
        let switches = || {
            let mut found: Vec<ElementHandle> =
                ElementHandle::find_by_element_type_name(&panel, "ToggleSwitch")
                    .filter(|element| {
                        let y = element.absolute_position().y;
                        y >= top && y < next + next_height
                    })
                    .collect();
            found.sort_by(|a, b| a.absolute_position().y.total_cmp(&b.absolute_position().y));
            found
        };
        let requested = std::rc::Rc::new(std::cell::Cell::new(0));
        panel.on_toggle_macos_update_management({
            let requested = requested.clone();
            move || requested.set(requested.get() + 1)
        });
        let pair = switches();
        assert_eq!(pair.len(), 2);
        assert_eq!(pair[0].absolute_position().x, pair[1].absolute_position().x);
        pair[1].invoke_accessible_default_action();
        assert_eq!(requested.get(), 1);
        assert_eq!(switches()[1].accessible_checked(), Some(false));
        let mut view = panel.get_macos_update_management();
        view.checked = true;
        panel.set_macos_update_management(view);
        assert_eq!(switches()[1].accessible_checked(), Some(true));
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
            macos_authorization_feedback_copy(MacAuthorizationFeedback::RequestFailed, labels);
        let (denied, denied_error) =
            macos_authorization_feedback_copy(MacAuthorizationFeedback::Denied, labels);
        assert_ne!(failed, denied);
        assert!(failed_error && denied_error);
        assert_eq!(
            macos_notification_feedback(Status::RequestFailed, labels),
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
        let (sender, _receiver) = watch::channel(settings.clone());
        let snapshot = Arc::new(Mutex::new(adapter::UiSnapshot::unavailable()));
        let context = AppContext {
            config: config.clone(),
            path: path.clone(),
            sender,
            window: window.as_weak(),
            panel: panel.as_weak(),
            snapshot,
        };

        context.save_setting(|settings| settings.theme_mode = ThemeMode::Light);
        context.refresh_settings_panel();
        assert_eq!(lock_settings(&config), settings);
        assert_eq!(
            panel.get_storage_warning(),
            Locale::En.settings().macos_settings_save_failed
        );

        std::fs::remove_file(parent).unwrap();
        context.save_setting(|settings| settings.theme_mode = ThemeMode::Light);
        assert_eq!(settings::load(&path).unwrap().theme_mode, ThemeMode::Light);
        assert!(panel.get_storage_warning().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn second_common_measurement_fits_content_that_grows_after_initial_layout() {
        // Model the About note wrapping after its final text lands.
        assert_second_common_measurement_fits("native text reflow ".repeat(80));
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

        for tab in 0..5 {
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

    /// The duration row is hidden on macOS; its divider must go with it, or the
    /// Display card ends in a stray line.
    /// Debug builds only: release builds embed no element type names.
    #[cfg(all(debug_assertions, any(windows, target_os = "macos")))]
    #[test]
    fn hidden_duration_setting_takes_its_divider_with_it() {
        i_slint_backend_testing::init_no_event_loop();
        let window = SettingsWindow::new().unwrap();
        window.invoke_select_settings_tab(2);
        let dividers = |visible: bool| {
            window.set_duration_setting_visible(visible);
            settle_layout(&window);
            i_slint_backend_testing::ElementHandle::find_by_element_type_name(&window, "Divider")
                .count()
        };
        let shown = dividers(true);
        assert_eq!(dividers(false) + 1, shown);
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn update_button_follows_installer_readiness_on_the_next_repaint() {
        i_slint_backend_testing::init_no_event_loop();
        let window = SettingsWindow::new().unwrap();
        let (surface, phase, _) = super::preview_inputs(AboutPreview {
            distribution: Distribution::GitHubInstaller,
            status: AboutPreviewStatus::Available,
        });
        let state = std::sync::Mutex::new(super::UpdateUiState {
            phase,
            channel: agent_usage_monitor_core::update::Channel::WindowsInstaller,
            installer_ready: false,
            pending: None,
        });
        for ready in [true, false] {
            super::store_installer_ready(&state, ready, || {
                let ui = state.lock().unwrap();
                let inputs = (surface, ui.phase.clone(), ui.installer_ready);
                super::render_update_block(&window, Locale::En, &inputs);
            });
            assert_eq!(window.get_update_primary_visible(), ready);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn links_are_opened_for_https_only_and_after_an_option_terminator() {
        let address = "https://github.com/valenticus/agent-usage-monitor";
        let command = super::macos_open_command(address).unwrap();
        assert_eq!(command.get_program(), "/usr/bin/open");
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["--", address]);
        for refused in ["http://example.com", "file:///etc/hosts", "-a", ""] {
            assert!(super::macos_open_command(refused).is_none(), "{refused}");
        }
    }
    /// The actions of the Updates tab share one geometry: the visible buttons have
    /// the same width and together fill the row (one button takes the whole row),
    /// keep the approved height, and "Update" stays the accent button. Every state,
    /// 4 languages, 3 themes.
    /// Debug builds only: release builds embed no element ids.
    #[cfg(all(debug_assertions, any(windows, target_os = "macos")))]
    #[test]
    fn update_actions_have_equal_widths_and_fill_the_row() {
        use i_slint_backend_testing::ElementHandle;
        i_slint_backend_testing::init_no_event_loop();
        const IDS: [&str; 4] = [
            "SettingsWindow::update-check-button",
            "SettingsWindow::update-primary-button",
            "SettingsWindow::update-cancel-button",
            "SettingsWindow::update-release-button",
        ];
        let mut two_button_states = 0;
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            for theme_kind in 0..=2 {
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
                window.set_theme_kind(theme_kind);
                window.invoke_apply_theme_palette();
                for status in AboutPreviewStatus::ALL {
                    apply_preview(&window, locale, Distribution::GitHubInstaller, status);
                    fit_window_to_content(&window);
                    window.invoke_select_settings_tab(3);
                    settle_layout(&window);
                    let context = format!("{locale:?}/theme {theme_kind}/{}", status.name());
                    let row = ElementHandle::find_by_element_id(
                        &window,
                        "SettingsWindow::update-actions",
                    )
                    .next()
                    .map(|label| label.size().width)
                    .unwrap_or(0.0);
                    let mut widths = Vec::new();
                    for id in IDS {
                        for button in ElementHandle::find_by_element_id(&window, id) {
                            if button.computed_opacity() <= 0.0 || button.size().width <= 0.0 {
                                continue;
                            }
                            assert!(
                                (button.size().height - 32.0).abs() < 0.5,
                                "{context}: {id} height {} is not the approved 32",
                                button.size().height
                            );
                            widths.push(button.size().width);
                        }
                    }
                    if widths.is_empty() {
                        continue;
                    }
                    let first = widths[0];
                    assert!(
                        widths.iter().all(|w| (w - first).abs() < 0.75),
                        "{context}: unequal button widths {widths:?}"
                    );
                    let filled = widths.iter().sum::<f32>() + 8.0 * (widths.len() as f32 - 1.0);
                    assert!(
                        (filled - row).abs() < 1.0,
                        "{context}: buttons {widths:?} do not fill the row {row}"
                    );
                    if widths.len() >= 2 {
                        two_button_states += 1;
                    }
                }
            }
        }
        assert!(
            two_button_states > 0,
            "no state showed two buttons, the test would prove nothing"
        );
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
                            .max(window.get_agents_page_required_height())
                            .max(window.get_notifications_page_required_height())
                            .max(window.get_updates_page_required_height())
                            .max(window.get_about_page_window_required_height()),
                        "{context}"
                    );
                    window.set_settings_window_height(required);
                    window
                        .window()
                        .set_size(slint::LogicalSize::new(720.0, required));
                    for tab in 0..5 {
                        window.invoke_select_settings_tab(tab);
                        settle_layout(&window);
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
                        if tab == 4 {
                            assert!(
                                window.get_settings_about_footer_bottom() <= viewport + 0.1,
                                "{context}: the About footer is clipped"
                            );
                        }
                        if tab == 3 {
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
            window.set_updates_ui_visible(true);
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
            let idle = window.get_updates_page_required_height();

            apply_preview(
                &window,
                locale,
                distribution,
                AboutPreviewStatus::Downloading,
            );
            assert!(window.get_update_progress_visible());
            let with_progress = window.get_updates_page_required_height();
            window.set_update_progress_visible(false);
            let without_progress = window.get_updates_page_required_height();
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
            let with_card = window.get_updates_page_required_height();
            window.set_update_invitation_visible(false);
            assert!(
                window.get_updates_page_required_height() < with_card - 40.0,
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
                window.get_updates_page_required_height() < idle - 40.0,
                "{locale:?}: the toggle card is real content"
            );

            // Going back to idle returns exactly to the starting height.
            apply_preview(&window, locale, distribution, AboutPreviewStatus::Idle);
            assert_eq!(window.get_updates_page_required_height(), idle);

            // Switching tabs never changes the shared window height.
            let required = window.get_required_settings_height();
            for tab in 0..5 {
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
                window.invoke_select_settings_tab(3);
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
        let agents = window.get_agents_page_required_height();
        let updates = window.get_updates_page_required_height();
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
        assert_eq!(
            required,
            general
                .max(notifications)
                .max(about)
                .max(agents)
                .max(updates)
        );
        assert_eq!(about, required, "long About copy is the tallest page");

        window.set_settings_window_height(required);
        window
            .window()
            .set_size(slint::LogicalSize::new(720.0, required));
        let stable_size = window.window().size();

        for selected_tab in 0..5 {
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
        window.invoke_select_settings_tab(4);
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
        let updates_before_status = window.get_updates_page_required_height();
        window.set_update_status(
            ("update available: ".to_owned() + &"localized release details ".repeat(10)).into(),
        );
        window.set_update_available(true);
        window.set_update_release_visible(true);
        assert_eq!(window.window().size(), manually_resized_size);
        let required_after_status = window.get_required_settings_height();
        // The status row is real content of the Updates page and never shrinks
        // the shared height.
        assert!(window.get_updates_page_required_height() > updates_before_status);
        assert!(required_after_status >= required_after_content_change);
        assert_eq!(window.get_about_update_button_gap(), 12.0);
        assert_eq!(
            window.get_update_status_slot_height(),
            window.get_update_status_text_height()
        );
        window.invoke_select_settings_tab(3);
        assert_eq!(window.window().size(), manually_resized_size);
        window.set_settings_window_height(constrained_viewport);
        window
            .window()
            .set_size(slint::LogicalSize::new(720.0, constrained_viewport));
        assert_eq!(
            window.get_active_page_required_height(),
            window.get_updates_page_required_height()
        );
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
                .max(window.get_agents_page_required_height())
                .max(window.get_updates_page_required_height())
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
        let uk = threshold_legend(Locale::Uk.settings(), 30, 15);
        assert_eq!(
            uk,
            [
                "Критично до 15%",
                "Попередження 15\u{2060}–\u{2060}30%",
                "Норма понад 30%"
            ]
        );
        let en = threshold_legend(Locale::En.settings(), 25, 10);
        assert_eq!(
            en,
            [
                "Critical up to 10%",
                "Warning 10\u{2060}–\u{2060}25%",
                "Normal above 25%"
            ]
        );
        for locale in [Locale::Uk, Locale::Pl, Locale::En, Locale::Ru] {
            let legend = threshold_legend(locale.settings(), 25, 10);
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
    fn lazy_settings_defer_rebuild_while_hidden_and_flush_on_show() {
        i_slint_backend_testing::init_no_event_loop();
        let window = MainWindow::new().unwrap();
        let panel = SettingsWindow::new().unwrap();
        let settings = AppSettings {
            language: Language::English,
            ..Default::default()
        };
        let config = Arc::new(Mutex::new(settings.clone()));
        let (sender, _receiver) = watch::channel(settings.clone());
        let snapshot = Arc::new(Mutex::new(adapter::UiSnapshot::unavailable()));
        register_settings_sync(AppContext {
            config: config.clone(),
            path: PathBuf::new(),
            sender,
            window: window.as_weak(),
            panel: panel.as_weak(),
            snapshot,
        });
        assert!(!panel.window().is_visible());
        sync_settings_on_snapshot(&panel, &settings, &adapter::UiSnapshot::demo(100), 100);
        assert!(panel.get_labels().title.is_empty());
        flush_settings_before_show(&panel);
        assert_eq!(panel.get_labels().title, Locale::En.settings().title);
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
                startup_text(labels, StartupText::Normal),
                labels.startup_description
            );
            assert_eq!(
                startup_text(labels, StartupText::WindowsControlled),
                labels.startup_windows_controlled
            );
            assert_eq!(
                startup_text(labels, StartupText::Policy),
                labels.startup_policy_controlled
            );
            assert_eq!(
                startup_text(labels, StartupText::Error),
                labels.startup_error
            );
            assert_eq!(
                startup_text(labels, StartupText::Checking),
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
                    |state: State, bridge| statusline_row(&state, labels, bridge, true, store);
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
                        statusline_row(&state, labels, true, false, store),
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

    /// F9.3 five-tab design: every tab is a single 720px column, the shared
    /// window is vertical (height >= width) and nothing scrolls or clips in
    /// 20 updater states x 4 locales x 3 themes. Prints the measured heights.
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn five_tab_pages_fit_a_vertical_window_without_scroll_or_clipping() {
        i_slint_backend_testing::init_no_event_loop();
        let mut worst = [0.0_f32; 5];
        let mut worst_required = 0.0_f32;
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
            for theme_kind in 0..=2 {
                window.set_theme_kind(theme_kind);
                window.invoke_apply_theme_palette();
                for status in AboutPreviewStatus::ALL {
                    apply_preview(&window, locale, Distribution::GitHubInstaller, status);
                    let required = fit_window_to_content(&window);
                    let height = settings_window_height(required, 720.0);
                    window.set_settings_window_height(height);
                    window
                        .window()
                        .set_size(slint::LogicalSize::new(720.0, height));
                    settle_layout(&window);
                    assert!(height >= 720.0);
                    worst_required = worst_required.max(required);
                    let pages = [
                        window.get_general_page_required_height(),
                        window.get_agents_page_required_height(),
                        window.get_notifications_page_required_height(),
                        window.get_updates_page_required_height(),
                        window.get_about_page_required_height(),
                    ];
                    for (tab, page) in pages.iter().enumerate() {
                        worst[tab] = worst[tab].max(*page);
                    }
                    for tab in 0..5 {
                        window.invoke_select_settings_tab(tab);
                        settle_layout(&window);
                        let context =
                            format!("{locale:?}/theme {theme_kind}/{}/tab {tab}", status.name());
                        assert_eq!(window.get_settings_scroll_max_extent(), 0.0, "{context}");
                        assert_elements_inside_window(&window, &context);
                    }
                }
            }
        }
        eprintln!(
            "FIVE_TAB_HEIGHTS general={:.0} agents={:.0} notifications={:.0} updates={:.0} about={:.0} required={:.0}",
            worst[0], worst[1], worst[2], worst[3], worst[4], worst_required
        );
    }

    #[test]
    fn settings_navigation_uses_exactly_five_valid_tabs() {
        assert!(valid_settings_tab(0));
        assert!(valid_settings_tab(1));
        assert!(valid_settings_tab(2));
        assert!(valid_settings_tab(3));
        assert!(valid_settings_tab(4));
        assert!(!valid_settings_tab(-1));
        assert!(!valid_settings_tab(5));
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
}
