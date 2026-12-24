//! Settings window state binding, callback wiring, autostart control,
//! Claude status-line UI state and EXE-to-Store import.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
#[cfg(target_os = "macos")]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use slint::{ComponentHandle, SharedString};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "macos")]
use crate::MacosUpdateManagementView;
use crate::ProviderSettingsView;
use crate::localization::{self, Locale};
#[cfg(not(target_os = "macos"))]
use crate::settings::ThemeMode;
use crate::settings::{self, AppSettings, Language};
use crate::update_checker::{self, Distribution};
use crate::{
    APP_VERSION, AUTO_UPDATE_CHECK_REQUESTED, MainWindow, QA_ISOLATED, SettingsLabels,
    SettingsWindow, SharedAlerts, SharedSettings, SharedSnapshot, StartupView, StatuslineView,
    UPDATE_DISTRIBUTION_VISIBLE, adapter, apply_current_to_both, autostart, claude_statusline,
    locale_of, lock_settings, native_window_handle, now_unix, open_issues, open_repository,
    packaged, provider_icons, render_update_block, resolve_locale, settings_mutation_guard,
    system_light, theme, update_ui_inputs, valid_settings_tab,
};
#[cfg(target_os = "macos")]
use crate::{
    MACOS_SETTINGS_STORAGE, MacosSettingsStorage, macos_menu_bar, macos_storage_warning,
    macos_sync_appearance, macos_update_runtime, notifications, render_macos_alerts_row,
    update_channel,
};
#[cfg(debug_assertions)]
use crate::{QA_ABOUT_PREVIEW, about_display_distribution, preview_inputs};

/// Debug-only `--preview-startup=on|error`: Settings shows that startup-row
/// state regardless of the registry (visual review only).
#[cfg(debug_assertions)]
pub(crate) static PREVIEW_STARTUP: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Store build: whether the import row is shown (EXE settings were valid at
/// launch and the Store build has no settings of its own yet).
pub(crate) static STORE_IMPORT_SOURCE_VALID: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// macOS: this process is the stable AUM bundle and may offer launch at login.
#[cfg(target_os = "macos")]
pub(crate) static MACOS_LOGIN_ITEM_AVAILABLE: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "macos")]
struct MacosStartupState {
    failure_pending: bool,
    optimistic_target: Option<bool>,
    queued_target: Option<bool>,
    confirmed_status: Option<autostart::StartupStatus>,
}

#[cfg(target_os = "macos")]
impl MacosStartupState {
    const fn new() -> Self {
        Self {
            failure_pending: false,
            optimistic_target: None,
            queued_target: None,
            confirmed_status: None,
        }
    }

    fn record_ok(
        &mut self,
        request: autostart::StartupRequest,
        status: autostart::StartupStatus,
    ) -> Option<autostart::StartupRequest> {
        self.confirmed_status = Some(status);
        let queued = self.queued_target.take();
        let follow_up = macos_startup_follow_up(status, queued);
        match request {
            autostart::StartupRequest::Set(_) => {
                self.failure_pending = false;
                self.optimistic_target = match follow_up {
                    Some(autostart::StartupRequest::Set(want)) => Some(want),
                    _ => None,
                };
            }
            autostart::StartupRequest::Refresh => {
                if let Some(autostart::StartupRequest::Set(want)) = follow_up {
                    self.optimistic_target = Some(want);
                } else if queued.is_some() {
                    self.optimistic_target = None;
                }
            }
        }
        follow_up
    }

    fn record_err(
        &mut self,
        request: autostart::StartupRequest,
    ) -> Option<autostart::StartupRequest> {
        self.failure_pending = true;
        let transition = macos_startup_failure_transition(
            request,
            self.queued_target.take(),
            self.confirmed_status,
        );
        self.queued_target = transition.requeued_target;
        self.optimistic_target = transition.optimistic_target;
        transition.follow_up
    }

    fn begin_click(
        &mut self,
        confirmed: Option<bool>,
        controller_busy: bool,
    ) -> Option<(bool, bool)> {
        let want =
            macos_startup_click_target(self.queued_target, self.optimistic_target, confirmed)?;
        let defer = self.optimistic_target.is_some() || controller_busy;
        self.optimistic_target = Some(want);
        if defer {
            self.queued_target = Some(want);
        } else {
            self.failure_pending = false;
        }
        Some((want, defer))
    }

    fn project_row(&self, row: StartupRow) -> StartupRow {
        let row = startup_row_with_confirmed_status(row, self.confirmed_status);
        let optimistic = match self.confirmed_status {
            Some(status) if status.control != autostart::StartupControl::App => None,
            _ => self.optimistic_target,
        };
        startup_row_with_pending_error(
            startup_row_with_optimistic_target(row, optimistic),
            self.failure_pending,
        )
    }
}

#[cfg(target_os = "macos")]
static MACOS_STARTUP: Mutex<MacosStartupState> = Mutex::new(MacosStartupState::new());

#[cfg(not(target_os = "macos"))]
static STATUSLINE_STATE: Mutex<Option<claude_statusline::StatusLineState>> = Mutex::new(None);

thread_local! {
    static SETTINGS_SYNC_CTX: std::cell::RefCell<Option<AppContext>> =
        const { std::cell::RefCell::new(None) };
    static SETTINGS_DIRTY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn register_settings_sync(ctx: AppContext) {
    SETTINGS_SYNC_CTX.with(|slot| *slot.borrow_mut() = Some(ctx));
    SETTINGS_DIRTY.set(false);
}

fn has_registered_settings_sync() -> bool {
    SETTINGS_SYNC_CTX.with(|slot| slot.borrow().is_some())
}

pub(crate) fn mark_settings_dirty() {
    SETTINGS_DIRTY.set(true);
}

/// Synchronizes Settings after a live provider snapshot: skips all work while
/// hidden (marking dirty for the next open), runs a full rebuild if dirty, or
/// updates only the two provider status cards when already clean and visible.
pub(crate) fn sync_settings_on_snapshot(
    panel: &SettingsWindow,
    settings: &AppSettings,
    snapshot: &adapter::UiSnapshot,
    now: i64,
) {
    if !panel.window().is_visible() {
        SETTINGS_DIRTY.set(true);
        return;
    }
    let locale = resolve_locale(settings);
    let light = system_light(settings);
    if SETTINGS_DIRTY.replace(false) {
        update_settings_window(panel, settings, locale, light, snapshot, now);
    } else {
        update_provider_views(panel, settings, locale, light, snapshot, now);
    }
}

/// Flushes deferred Settings updates right before showing the window and
/// refreshes the read-only Claude status-line state on non-macOS builds.
pub(crate) fn flush_settings_before_show(window: &SettingsWindow) {
    #[cfg(not(target_os = "macos"))]
    refresh_statusline_state();
    let Some(ctx) = SETTINGS_SYNC_CTX.with(|slot| slot.borrow().clone()) else {
        return;
    };
    let settings = lock_settings(&ctx.config);
    let locale = resolve_locale(&settings);
    if SETTINGS_DIRTY.replace(false) {
        if let Ok(snapshot) = ctx.snapshot.lock() {
            update_settings_window(
                window,
                &settings,
                locale,
                system_light(&settings),
                &snapshot,
                now_unix(),
            );
        }
    } else {
        #[cfg(not(target_os = "macos"))]
        apply_statusline_row(
            window,
            locale,
            claude_bridge_wanted(claude_bridge_argument(), &settings),
        );
    }
}

#[derive(Clone)]
pub(crate) struct AppContext {
    pub(crate) config: SharedSettings,
    pub(crate) path: PathBuf,
    pub(crate) sender: watch::Sender<AppSettings>,
    pub(crate) window: slint::Weak<MainWindow>,
    pub(crate) panel: slint::Weak<SettingsWindow>,
    pub(crate) snapshot: SharedSnapshot,
}

impl AppContext {
    pub(crate) fn save_setting(&self, change: impl FnOnce(&mut AppSettings)) {
        let _mutation = settings_mutation_guard();
        let mut updated = lock_settings(&self.config);
        change(&mut updated);
        if let Err(error) = settings::save(&self.path, &updated) {
            #[cfg(not(target_os = "macos"))]
            let _ = error;
            #[cfg(target_os = "macos")]
            {
                eprintln!("SETTINGS: change was not saved: {error:#}");
                if !self.path.as_os_str().is_empty() {
                    MACOS_SETTINGS_STORAGE.set(MacosSettingsStorage::SaveFailed);
                }
                self.refresh_settings_panel();
            }
            return;
        }
        #[cfg(target_os = "macos")]
        MACOS_SETTINGS_STORAGE.set(MacosSettingsStorage::Ready);
        self.publish_settings(updated);
    }

    pub(crate) fn publish_settings(&self, updated: AppSettings) {
        #[cfg(target_os = "macos")]
        macos_sync_appearance(&updated);
        if let Ok(mut current) = self.config.lock() {
            *current = updated.clone();
        }
        let resolved = resolve_locale(&updated);
        #[cfg(target_os = "macos")]
        macos_menu_bar::MacosMenuBar::installed_set_locale(resolved);
        let _ = self.sender.send(updated.clone());
        let bridge_wanted = claude_bridge_wanted(claude_bridge_argument(), &updated);
        let snapshot = if let Ok(mut current) = self.snapshot.lock() {
            *current = current.with_claude_bridge(bridge_wanted);
            current.clone()
        } else {
            return;
        };
        #[cfg(target_os = "macos")]
        macos_menu_bar::MacosMenuBar::update_installed_icon(&snapshot, &updated);
        #[cfg(windows)]
        crate::update_installed_tray_icon(&snapshot, &updated);
        if let Some(panel) = self.panel.upgrade() {
            if panel.window().is_visible() || !has_registered_settings_sync() {
                SETTINGS_DIRTY.set(false);
                update_settings_window(
                    &panel,
                    &updated,
                    resolved,
                    system_light(&updated),
                    &snapshot,
                    now_unix(),
                );
            } else {
                SETTINGS_DIRTY.set(true);
            }
        }
        if let Some(window) = self.window.upgrade() {
            apply_current_to_both(&window, &snapshot, &self.config);
        }
    }

    pub(crate) fn refresh_settings_panel(&self) {
        let settings = lock_settings(&self.config);
        if let (Some(panel), Ok(snapshot)) = (self.panel.upgrade(), self.snapshot.lock()) {
            SETTINGS_DIRTY.set(false);
            update_settings_window(
                &panel,
                &settings,
                resolve_locale(&settings),
                system_light(&settings),
                &snapshot,
                now_unix(),
            );
        }
    }
}

/// Wires every Settings window callback against the shared [`AppContext`].
pub(crate) fn wire_settings_callbacks(
    settings_window: &SettingsWindow,
    ctx: &AppContext,
    qa_isolated: bool,
    claude_bridge_enabled: bool,
    alerts: &SharedAlerts,
) {
    #[cfg(not(target_os = "macos"))]
    let _ = alerts;

    settings_window.window().on_close_requested({
        let panel = settings_window.as_weak();
        move || {
            if let Some(panel) = panel.upgrade() {
                if crate::invitation_closed_unanswered(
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
                crate::settings_geometry::windows_refit_settings_height(&panel);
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
                crate::settings_geometry::macos_fit_settings_height(&panel, "content");
            }
        }
    });
    settings_window.on_select_tab({
        let panel = settings_window.as_weak();
        move |tab| {
            if valid_settings_tab(tab)
                && let Some(panel) = panel.upgrade()
            {
                panel.invoke_select_settings_tab(tab);
            }
        }
    });
    settings_window.on_theme_selected({
        let ctx = ctx.clone();
        move |value| {
            let locale = locale_of(&ctx.config);
            ctx.save_setting(|settings| set_theme(settings, &value, locale));
        }
    });
    settings_window.on_language_selected({
        let ctx = ctx.clone();
        move |value| {
            let locale = locale_of(&ctx.config);
            ctx.save_setting(|settings| set_language(settings, &value, locale));
        }
    });
    settings_window.on_toggle_codex({
        let ctx = ctx.clone();
        move || ctx.save_setting(toggle_codex)
    });
    settings_window.on_toggle_claude({
        let ctx = ctx.clone();
        move || ctx.save_setting(toggle_claude)
    });
    settings_window.on_toggle_claude_cli_refresh({
        let ctx = ctx.clone();
        move || {
            ctx.save_setting(|settings| {
                settings.claude_cli_refresh_enabled = !settings.claude_cli_refresh_enabled;
            });
        }
    });
    settings_window.on_toggle_claude_bridge_listener({
        let ctx = ctx.clone();
        move || toggle_claude_bridge_listener(&ctx, claude_bridge_enabled)
    });
    settings_window.on_copy_statusline_setting({
        let ctx = ctx.clone();
        let panel = settings_window.as_weak();
        move || {
            if let Some(panel) = panel.upgrade() {
                copy_statusline_setting(&ctx, &panel);
            }
        }
    });
    settings_window.on_import_exe_settings({
        let ctx = ctx.clone();
        move || import_exe_settings(&ctx)
    });
    if let Some(controller) = startup_controller() {
        let listener_ctx = Mutex::new(ctx.clone());
        controller.set_listener(move |request, result| {
            #[cfg(target_os = "macos")]
            let result_received_at = std::time::Instant::now();
            let Ok(ctx) = listener_ctx.lock().map(|c| c.clone()) else {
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
                apply_packaged_startup_result(&ctx, request, result);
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
            let ctx = ctx.clone();
            move || toggle_autostart(&ctx)
        });
    } else {
        let mut startup = settings_window.get_startup();
        startup.state_known = false;
        startup.busy = false;
        startup.enabled = false;
        settings_window.set_startup(startup);
    }
    settings_window.on_toggle_alerts({
        let ctx = ctx.clone();
        #[cfg(target_os = "macos")]
        let alerts = alerts.clone();
        move || {
            ctx.save_setting(|settings| settings.alerts_enabled = !settings.alerts_enabled);
            #[cfg(target_os = "macos")]
            {
                let enabled = lock_settings(&ctx.config).alerts_enabled;
                if !enabled {
                    crate::apply_macos_authorization_state(
                        ctx.panel.clone(),
                        ctx.config.clone(),
                        notifications::MacNotificationStatus::Accepted,
                        false,
                    );
                    return;
                }
                let state_ctx = ctx.clone();
                let state_alerts = alerts.clone();
                let pending_window = ctx.panel.clone();
                let pending_config = ctx.config.clone();
                notifications::request_enable_macos(
                    move |status| {
                        crate::apply_macos_authorization_state(
                            state_ctx.panel.clone(),
                            state_ctx.config.clone(),
                            status,
                            true,
                        );
                        if matches!(
                            status,
                            notifications::MacNotificationStatus::Accepted
                                | notifications::MacNotificationStatus::BannersDisabled
                        ) {
                            let _ = slint::invoke_from_event_loop(move || {
                                crate::recheck_current_macos_alerts(
                                    state_alerts,
                                    state_ctx.snapshot,
                                    state_ctx.config,
                                    state_ctx.panel,
                                );
                            });
                        }
                    },
                    move || {
                        crate::set_macos_notification_feedback(
                            pending_window,
                            pending_config,
                            notifications::MacNotificationStatus::PermissionPending,
                        );
                    },
                );
            }
        }
    });
    settings_window.on_warning_selected({
        let ctx = ctx.clone();
        move |value| {
            if let Ok(threshold) = value.trim_end_matches('%').parse::<u8>() {
                ctx.save_setting(|settings| set_warning_threshold(settings, threshold));
            }
        }
    });
    settings_window.on_critical_selected({
        let ctx = ctx.clone();
        move |value| {
            if let Ok(threshold) = value.trim_end_matches('%').parse::<u8>() {
                ctx.save_setting(|settings| set_critical_threshold(settings, threshold));
            }
        }
    });
    settings_window.on_toggle_exhausted_alerts({
        let ctx = ctx.clone();
        move || {
            ctx.save_setting(|settings| {
                settings.exhausted_alerts_enabled = !settings.exhausted_alerts_enabled;
            });
        }
    });
    settings_window.on_toggle_weekly({
        let ctx = ctx.clone();
        move || {
            ctx.save_setting(|settings| settings.include_weekly = !settings.include_weekly);
        }
    });
    settings_window.on_duration_selected({
        let ctx = ctx.clone();
        move |value| {
            if let Some(seconds) = value
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u16>().ok())
            {
                ctx.save_setting(|settings| set_notification_duration(settings, seconds));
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
    #[cfg(target_os = "macos")]
    settings_window.on_toggle_macos_update_management({
        use agent_usage_monitor_core::update::MacUpdateManagementConsent;
        let ctx = ctx.clone();
        move || {
            let existing = lock_settings(&ctx.config).macos_update_management_consent;
            let (identity, granted) = match existing.as_ref() {
                Some(consent)
                    if macos_update_runtime::MacOps::fresh_consented_identity(consent).is_ok() =>
                {
                    (consent.identity().clone(), false)
                }
                _ => match macos_update_runtime::MacOps::current_install_identity() {
                    Ok(identity) => (identity, true),
                    Err(error) => {
                        eprintln!(
                            "MACOS_UPDATE_CONSENT: unable to establish app identity: {error}"
                        );
                        return;
                    }
                },
            };
            ctx.save_setting(move |settings| {
                settings.macos_update_management_consent =
                    Some(MacUpdateManagementConsent::record(identity, granted));
            });
            let persisted_consent = settings::load(&ctx.path)
                .ok()
                .and_then(|settings| settings.macos_update_management_consent)
                .is_some_and(|consent| {
                    macos_update_runtime::MacOps::fresh_consented_identity(&consent).is_ok()
                });
            if let Ok(mut update_ui) = crate::UPDATE_UI.lock() {
                update_ui.installer_ready = persisted_consent;
            }
        }
    });
    settings_window.on_toggle_automatic_update_checks({
        let ctx = ctx.clone();
        move || {
            let mut enabled = false;
            ctx.save_setting(|settings| {
                enabled = !settings.update_checks_requested();
                settings.set_update_checks_choice(enabled);
            });
            if enabled {
                AUTO_UPDATE_CHECK_REQUESTED.store(true, Ordering::Release);
            }
        }
    });
    for answer in [true, false] {
        let ctx = ctx.clone();
        let save_answer = move || {
            ctx.save_setting(|settings| settings.set_update_checks_choice(answer));
            if answer {
                AUTO_UPDATE_CHECK_REQUESTED.store(true, Ordering::Release);
            }
        };
        if answer {
            settings_window.on_accept_update_invitation(save_answer);
        } else {
            settings_window.on_decline_update_invitation(save_answer);
        }
    }
}

pub(crate) fn claude_bridge_wanted(bridge_argument: bool, settings: &AppSettings) -> bool {
    #[cfg(target_os = "macos")]
    {
        let _ = bridge_argument;
        settings.claude_enabled && settings.macos_claude_bridge_enabled
    }
    #[cfg(not(target_os = "macos"))]
    claude_bridge_wanted_for(packaged::is_packaged(), bridge_argument, settings)
}

#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn claude_bridge_wanted_for(
    packaged: bool,
    bridge_argument: bool,
    settings: &AppSettings,
) -> bool {
    let opted_in = if packaged {
        settings.claude_bridge_listener_enabled
    } else {
        bridge_argument || settings.exe_claude_bridge_enabled.unwrap_or(false)
    };
    settings.claude_enabled && opted_in
}

#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn exe_bridge_cli_override_active(
    bridge_argument: bool,
    settings: &AppSettings,
) -> bool {
    bridge_argument && settings.exe_claude_bridge_enabled != Some(true)
}

#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn exe_bridge_toggle_state(
    bridge_argument: bool,
    settings: &AppSettings,
) -> (bool, bool) {
    (
        bridge_argument || settings.exe_claude_bridge_enabled.unwrap_or(false),
        exe_bridge_cli_override_active(bridge_argument, settings),
    )
}

pub(crate) fn claude_bridge_argument() -> bool {
    static ARGUMENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ARGUMENT.get_or_init(|| std::env::args().any(|argument| argument == "--enable-claude-bridge"))
}

fn toggle_claude_bridge_listener(context: &AppContext, bridge_argument: bool) {
    let _mutation = settings_mutation_guard();
    #[cfg(not(target_os = "macos"))]
    if !packaged::is_packaged()
        && exe_bridge_cli_override_active(bridge_argument, &lock_settings(&context.config))
    {
        return;
    }
    let mut updated = lock_settings(&context.config);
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
    if let Err(error) = settings::save(&context.path, &updated) {
        eprintln!("CLAUDE_BRIDGE: listener preference could not be saved: {error}");
        return;
    }
    if let Ok(mut current) = context.snapshot.lock() {
        *current = current.with_claude_bridge(claude_bridge_wanted(bridge_argument, &updated));
    }
    context.publish_settings(updated);
}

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

pub(crate) async fn run_bridge_lifecycle<L, F>(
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

fn import_exe_settings(context: &AppContext) {
    let _mutation = settings_mutation_guard();
    let Some(destination) = settings::settings_directory().filter(|_| packaged::is_packaged())
    else {
        return;
    };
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
                match settings::load(&context.path) {
                    Ok(mut imported) => {
                        imported.launch_at_startup =
                            lock_settings(&context.config).launch_at_startup;
                        context.publish_settings(imported);
                        return;
                    }
                    Err(error) => eprintln!("SETTINGS_IMPORT: imported file unreadable: {error}"),
                }
            }
        }
        Err(error) => eprintln!("SETTINGS_IMPORT: failed: {error}"),
    }
    context.refresh_settings_panel();
}

pub(crate) fn store_import_available() -> bool {
    packaged::is_packaged()
        && STORE_IMPORT_SOURCE_VALID.get().copied().unwrap_or(false)
        && settings::settings_path().is_some_and(|path| !path.exists())
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn macos_startup_click_target(
    queued: Option<bool>,
    optimistic: Option<bool>,
    confirmed: Option<bool>,
) -> Option<bool> {
    queued.or(optimistic).or(confirmed).map(|enabled| !enabled)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn macos_startup_follow_up(
    actual: autostart::StartupStatus,
    queued: Option<bool>,
) -> Option<autostart::StartupRequest> {
    queued
        .filter(|want| *want != actual.enabled && actual.control == autostart::StartupControl::App)
        .map(autostart::StartupRequest::Set)
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MacosStartupFailureTransition {
    pub(crate) follow_up: Option<autostart::StartupRequest>,
    pub(crate) requeued_target: Option<bool>,
    pub(crate) optimistic_target: Option<bool>,
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn macos_startup_failure_transition(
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

pub(crate) fn startup_controller() -> Option<&'static autostart::StartupController> {
    #[cfg(target_os = "macos")]
    if MACOS_LOGIN_ITEM_AVAILABLE.load(Ordering::Acquire) {
        return Some(autostart::macos_controller());
    }
    packaged::is_packaged().then(autostart::packaged_controller)
}

#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn launch_startup_request(
    state: packaged::PackageState,
) -> Option<autostart::StartupRequest> {
    (state == packaged::PackageState::Packaged).then_some(autostart::StartupRequest::Refresh)
}

fn apply_packaged_startup_result(
    context: &AppContext,
    request: autostart::StartupRequest,
    result: autostart::StartupResult,
) {
    #[cfg(target_os = "macos")]
    let apply_started_at = std::time::Instant::now();
    let _mutation = settings_mutation_guard();
    let mut updated = lock_settings(&context.config);
    #[cfg(target_os = "macos")]
    let follow_up;
    match &result {
        Ok(status) => {
            #[cfg(target_os = "macos")]
            eprintln!("AUTOSTART: login item {request:?} -> {status:?}");
            #[cfg(target_os = "macos")]
            {
                follow_up = MACOS_STARTUP
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .record_ok(request, *status);
            }
            updated.launch_at_startup = status.enabled;
            if let autostart::StartupRequest::Set(want) = request {
                if status.enabled != want {
                    eprintln!("AUTOSTART: Windows kept the startup task as {status:?}");
                }
                if let Err(error) = settings::save(&context.path, &updated) {
                    eprintln!("AUTOSTART: preference could not be saved: {error}");
                }
            }
        }
        Err(error) => {
            eprintln!("AUTOSTART: startup task {request:?} failed: {error}");
            #[cfg(target_os = "macos")]
            {
                follow_up = MACOS_STARTUP
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .record_err(request);
            }
        }
    }
    context.publish_settings(updated);
    #[cfg(target_os = "macos")]
    {
        drop(_mutation);
        if let Some(request) = follow_up
            && !autostart::macos_controller().submit(request)
        {
            if let Ok(mut state) = MACOS_STARTUP.lock() {
                state.optimistic_target = None;
                state.failure_pending = true;
            }
            context.refresh_settings_panel();
        }
    }
    #[cfg(target_os = "macos")]
    autostart::trace_macos_timing("result-apply-publish-settings", apply_started_at.elapsed());
}

fn toggle_autostart(context: &AppContext) {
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
            let Some((want, defer)) = MACOS_STARTUP
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .begin_click(confirmed, controller.busy())
            else {
                return;
            };
            if defer {
                context.refresh_settings_panel();
                return;
            }
            let submitted = controller.submit(autostart::StartupRequest::Set(want));
            autostart::trace_macos_timing(
                "click-callback-to-controller-submit",
                callback_started_at.elapsed(),
            );
            context.refresh_settings_panel();
            if !submitted {
                if let Ok(mut state) = MACOS_STARTUP.lock() {
                    state.optimistic_target = None;
                }
                context.refresh_settings_panel();
            }
            return;
        }
        #[cfg(not(target_os = "macos"))]
        {
            let request = autostart::toggle_request(controller.last().as_ref());
            if controller.submit(request) {
                context.refresh_settings_panel();
            }
            return;
        }
    }
    let mut updated = lock_settings(&context.config);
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
    if let Err(error) = settings::save(&context.path, &updated) {
        eprintln!("AUTOSTART: registry changed but preference could not be saved: {error}");
    }
    context.publish_settings(updated);
}

fn show_autostart_unverified(context: &AppContext) {
    if let Some(panel) = context.panel.upgrade() {
        let labels = locale_of(&context.config).settings();
        let row = startup_row_error();
        panel.set_startup(StartupView {
            enabled: row.enabled,
            state_known: row.interactive,
            busy: row.busy,
            description: startup_text(labels, row.text).into(),
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartupText {
    Normal,
    WindowsControlled,
    Policy,
    Error,
    Checking,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StartupRow {
    pub(crate) enabled: bool,
    pub(crate) interactive: bool,
    pub(crate) busy: bool,
    pub(crate) text: StartupText,
}

pub(crate) fn startup_row(last: Option<&autostart::StartupResult>, busy: bool) -> StartupRow {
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

pub(crate) fn startup_row_error() -> StartupRow {
    startup_row(Some(&Err(String::new())), false)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn startup_row_with_pending_error(mut row: StartupRow, pending: bool) -> StartupRow {
    if pending {
        row.text = StartupText::Error;
    }
    row
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn startup_row_with_optimistic_target(
    mut row: StartupRow,
    target: Option<bool>,
) -> StartupRow {
    if let Some(enabled) = target {
        row.enabled = enabled;
        row.interactive = true;
        row.busy = false;
        row.text = StartupText::Normal;
    }
    row
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn startup_row_with_confirmed_status(
    row: StartupRow,
    confirmed: Option<autostart::StartupStatus>,
) -> StartupRow {
    if !row.busy
        && row.text == StartupText::Error
        && let Some(status) = confirmed
    {
        return startup_row(Some(&Ok(status)), false);
    }
    row
}

pub(crate) fn startup_text(
    labels: &localization::SettingsStrings,
    text: StartupText,
) -> &'static str {
    match text {
        StartupText::Normal => labels.startup_description,
        StartupText::WindowsControlled => labels.startup_windows_controlled,
        StartupText::Policy => labels.startup_policy_controlled,
        StartupText::Error => labels.startup_error,
        StartupText::Checking => labels.startup_checking,
    }
}

#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn launch_reconcile_writes_registration(state: packaged::PackageState) -> bool {
    state == packaged::PackageState::Unpackaged
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn reconcile_autostart(config: &SharedSettings, path: &Path) {
    let _mutation = settings_mutation_guard();
    if packaged::is_packaged() {
        return;
    }
    let Ok(executable) = std::env::current_exe() else {
        eprintln!("AUTOSTART: could not resolve executable; registration was not changed");
        return;
    };
    let mut settings = lock_settings(config);
    if !launch_reconcile_writes_registration(packaged::state()) {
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

pub(crate) fn threshold_legend(
    labels: &localization::SettingsStrings,
    warning_threshold: u8,
    critical_threshold: u8,
) -> [String; 3] {
    [
        format!("{} {}%", labels.legend_critical, critical_threshold),
        format!(
            "{} {}\u{2060}–\u{2060}{}%",
            labels.legend_warning, critical_threshold, warning_threshold
        ),
        format!("{} {}%", labels.legend_normal, warning_threshold),
    ]
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn refresh_statusline_state() {
    let state = claude_statusline::user_settings_path()
        .map(|path| claude_statusline::inspect(&path))
        .unwrap_or(claude_statusline::StatusLineState::SettingsNotFound);
    if let Ok(mut slot) = STATUSLINE_STATE.lock() {
        *slot = Some(state);
    }
}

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

#[cfg(target_os = "macos")]
pub(crate) fn resolve_macos_bridge_path(executable: &Path) -> Option<PathBuf> {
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

#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn statusline_row(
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

pub(crate) fn apply_statusline_row(window: &SettingsWindow, locale: Locale, bridge_wanted: bool) {
    let labels = locale.settings();
    #[cfg(target_os = "macos")]
    let (text, error, can_copy) = {
        let _ = bridge_wanted;
        if bridge_command().is_ok() {
            (locale.macos_statusline_setup_hint().to_owned(), false, true)
        } else {
            (
                locale.macos_statusline_helper_unavailable().to_owned(),
                true,
                false,
            )
        }
    };
    #[cfg(not(target_os = "macos"))]
    let (text, error, can_copy) = {
        let state = STATUSLINE_STATE.lock().ok().and_then(|slot| slot.clone());
        match state.as_ref() {
            Some(state) => statusline_row(
                state,
                labels,
                bridge_wanted,
                bridge_command().is_ok(),
                packaged::is_packaged(),
            ),
            None => (String::new(), false, false),
        }
    };
    window.set_statusline(StatuslineView {
        label: labels.statusline_title.into(),
        text: text.into(),
        error,
        can_copy,
        copy_label: labels.statusline_copy.into(),
    });
}

fn copy_statusline_setting(context: &AppContext, window: &SettingsWindow) {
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
    let labels = locale_of(&context.config).settings();
    let mut statusline = window.get_statusline();
    statusline.copy_label = if result.is_ok() {
        labels.statusline_copied
    } else {
        labels.statusline_copy_failed
    }
    .into();
    window.set_statusline(statusline);
    let weak = window.as_weak();
    let config = context.config.clone();
    slint::Timer::single_shot(Duration::from_secs(2), move || {
        if let Some(window) = weak.upgrade() {
            let settings = lock_settings(&config);
            apply_statusline_row(
                &window,
                resolve_locale(&settings),
                claude_bridge_wanted(claude_bridge_argument(), &settings),
            );
        }
    });
}

fn provider_settings_view(
    snapshot: &adapter::UiSnapshot,
    id: &str,
    enabled: bool,
    now: i64,
    locale: Locale,
    icon: Option<slint::Image>,
    source: &'static str,
) -> ProviderSettingsView {
    let (state, detail) = snapshot.settings_status(id, enabled, now, locale);
    ProviderSettingsView {
        has_icon: icon.is_some(),
        icon: icon.unwrap_or_default(),
        state: state.into(),
        state_level: snapshot.settings_status_level(id, enabled, now),
        detail: detail.into(),
        source: source.into(),
    }
}

pub(crate) fn update_provider_views(
    window: &SettingsWindow,
    settings: &AppSettings,
    locale: Locale,
    light: bool,
    snapshot: &adapter::UiSnapshot,
    now: i64,
) {
    let labels = locale.settings();
    let icons = provider_icons::local();
    let scale = window.window().scale_factor();
    window.set_codex_view(provider_settings_view(
        snapshot,
        "codex",
        settings.codex_enabled,
        now,
        locale,
        icons.icon(provider_icons::Provider::Codex, light, 16.0, scale),
        labels.codex_source,
    ));
    window.set_claude_view(provider_settings_view(
        snapshot,
        "claude",
        settings.claude_enabled,
        now,
        locale,
        icons.icon(provider_icons::Provider::Claude, light, 16.0, scale),
        labels.claude_source,
    ));
}

fn select_index<T: Copy + PartialEq>(values: &[T], current: T, fallback: usize) -> i32 {
    values
        .iter()
        .position(|value| *value == current)
        .unwrap_or(fallback) as i32
}

pub(crate) fn update_settings_window(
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
    #[cfg(target_os = "macos")]
    let storage_warning = macos_storage_warning(labels);
    #[cfg(not(target_os = "macos"))]
    let storage_warning = if settings::storage_available() {
        ""
    } else {
        labels.storage_unavailable
    };
    window.set_storage_warning(storage_warning.into());

    let controller = startup_controller();
    let startup = if QA_ISOLATED.load(Ordering::Acquire)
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
    #[cfg(debug_assertions)]
    let startup = if QA_ISOLATED.load(Ordering::Acquire) {
        startup
    } else {
        match PREVIEW_STARTUP.get().map(String::as_str) {
            Some("on") => StartupRow {
                enabled: true,
                interactive: true,
                busy: false,
                text: StartupText::Normal,
            },
            Some("error") => startup_row_error(),
            _ => startup,
        }
    };
    #[cfg(target_os = "macos")]
    let startup = MACOS_STARTUP
        .lock()
        .map(|s| s.project_row(startup))
        .unwrap_or(startup);
    window.set_startup(StartupView {
        enabled: startup.enabled,
        state_known: startup.interactive,
        busy: startup.busy,
        description: startup_text(labels, startup.text).into(),
    });

    update_provider_views(window, settings, locale, light, snapshot, now);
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
    let warning_values = [25u8, 30, 40, 50, 75, 100];
    let warning_options: Vec<SharedString> = warning_values
        .into_iter()
        .map(|value| format!("{value}%").into())
        .collect();
    window.set_warning_options(warning_options.as_slice().into());
    window.set_warning_index(select_index(&warning_values, settings.warning_threshold, 0));
    let critical_values: Vec<u8> = [5, 10, 15, 20]
        .into_iter()
        .filter(|value| *value <= settings.warning_threshold)
        .collect();
    let critical_options: Vec<SharedString> = critical_values
        .iter()
        .map(|value| format!("{value}%").into())
        .collect();
    window.set_critical_options(critical_options.as_slice().into());
    window.set_critical_index(select_index(
        &critical_values,
        settings.critical_threshold,
        0,
    ));
    let durations = [4u16, 8, 12, 20, 30];
    let duration_options: Vec<SharedString> = durations
        .into_iter()
        .map(|value| format!("{value} {}", labels.popup_seconds).into())
        .collect();
    window.set_duration_options(duration_options.as_slice().into());
    window.set_duration_index(select_index(&durations, settings.popup_duration_seconds, 1));

    let section = |value: &str| {
        if cfg!(target_os = "macos") {
            SharedString::from(value)
        } else {
            SharedString::from(value.to_uppercase())
        }
    };
    let [critical, warning, normal] = threshold_legend(
        labels,
        settings.warning_threshold,
        settings.critical_threshold,
    );
    window.set_labels(SettingsLabels {
        title: if QA_ISOLATED.load(Ordering::Acquire) {
            format!("{} — QA", labels.title).into()
        } else {
            labels.title.into()
        },
        general: labels.general.into(),
        agents: labels.agents.into(),
        notifications: labels.notifications.into(),
        updates: labels.updates.into(),
        about: labels.about.into(),
        appearance: section(labels.appearance),
        thresholds: section(labels.thresholds),
        display: section(labels.display),
        theme_name: labels.theme.into(),
        language_name: labels.language.into(),
        alerts_title: labels.alerts.into(),
        claude_refresh: labels.claude_refresh.into(),
        claude_refresh_description: labels.claude_refresh_description.into(),
        claude_bridge: labels.claude_bridge.into(),
        claude_bridge_description: if cli_override_active {
            labels.claude_bridge_cli_override
        } else {
            labels.claude_bridge_description
        }
        .into(),
        startup: labels.startup.into(),
        import_title: labels.import_title.into(),
        import_description: labels.import_description.into(),
        import_button: labels.import_button.into(),
        warning_name: labels.warning.into(),
        warning_description: labels.warning_description.into(),
        critical_name: labels.critical.into(),
        critical_description: labels.critical_description.into(),
        exhausted_name: labels.exhausted.into(),
        exhausted_description: labels.exhausted_description.into(),
        weekly_name: labels.weekly.into(),
        weekly_description: labels.weekly_description.into(),
        duration_name: labels.duration.into(),
        duration_description: labels.duration_description.into(),
        legend_normal: normal.into(),
        legend_warning: warning.into(),
        legend_critical: critical.into(),
        show_test: labels.show_test.into(),
        about_tagline: labels.about_tagline.into(),
        about_repository: labels.repository.into(),
        about_report_issue: labels.report_issue.into(),
        about_feature_local: labels.feature_local.into(),
        about_feature_agents: labels.feature_agents.into(),
        copyright_line: format!("© 2026 Valentyn Fetisov · {}", labels.license).into(),
        source_note: labels.claude_note.into(),
    });
    #[cfg(target_os = "macos")]
    {
        render_macos_alerts_row(window, labels);
        window.set_duration_setting_visible(false);
    }
    #[cfg(not(target_os = "macos"))]
    {
        window.set_alerts_description(labels.alerts_description.into());
        window.set_alerts_error(false);
        window.set_duration_setting_visible(true);
    }
    apply_statusline_row(
        window,
        locale,
        claude_bridge_wanted(claude_bridge_argument(), settings),
    );
    window.set_app_version(format!("v{APP_VERSION}").into());
    window.set_about_product("AgentUsageMonitor".into());
    window.set_about_feature_tray(labels.feature_tray.into());
    window.set_legal_note(labels.legal.into());
    window.set_update_distribution_label(
        update_checker::distribution_label(distribution, locale).into(),
    );
    window.set_update_distribution_visible(UPDATE_DISTRIBUTION_VISIBLE);
    #[cfg(debug_assertions)]
    let update_inputs = match preview {
        Some(preview) => {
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
    #[cfg(target_os = "macos")]
    {
        let channel = update_channel::detect(
            QA_ISOLATED.load(Ordering::Acquire),
            crate::DEMO_MODE.load(Ordering::Acquire),
        );
        let direct_channel = matches!(
            channel,
            agent_usage_monitor_core::update::Channel::MacDmgIntel
                | agent_usage_monitor_core::update::Channel::MacDmgArm64
        );
        let management_granted = settings
            .macos_update_management_consent
            .as_ref()
            .is_some_and(|consent| {
                macos_update_runtime::MacOps::fresh_consented_identity(consent).is_ok()
            });
        let current_identity_available = direct_channel
            && (management_granted
                || macos_update_runtime::MacOps::current_install_identity().is_ok());
        window.set_macos_update_management(MacosUpdateManagementView {
            visible: direct_channel && current_identity_available,
            title: labels.macos_update_management_title.into(),
            description: labels.macos_update_management_description.into(),
            button: if management_granted {
                labels.macos_update_management_disable
            } else {
                labels.macos_update_management_enable
            }
            .into(),
        });
    }
    #[cfg(target_os = "macos")]
    autostart::trace_macos_timing("settings-window-render-update", update_started_at.elapsed());
}

#[cfg(target_os = "macos")]
pub(crate) fn set_theme(settings: &mut AppSettings, value: &str, locale: Locale) {
    let labels = locale.settings();
    settings.macos_appearance = Some(if value == labels.light {
        settings::MacosAppearance::Light
    } else if value == labels.macos_appearance_dark {
        settings::MacosAppearance::Dark
    } else {
        settings::MacosAppearance::System
    });
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn set_theme(settings: &mut AppSettings, value: &str, locale: Locale) {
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

pub(crate) fn set_language(settings: &mut AppSettings, value: &str, _locale: Locale) {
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

pub(crate) fn toggle_codex(settings: &mut AppSettings) {
    settings.codex_enabled = !settings.codex_enabled;
}

pub(crate) fn toggle_claude(settings: &mut AppSettings) {
    settings.claude_enabled = !settings.claude_enabled;
}

pub(crate) fn set_warning_threshold(settings: &mut AppSettings, threshold: u8) {
    if threshold >= settings.critical_threshold && threshold <= 100 {
        settings.warning_threshold = threshold;
    }
}

pub(crate) fn set_critical_threshold(settings: &mut AppSettings, threshold: u8) {
    if threshold <= settings.warning_threshold {
        settings.critical_threshold = threshold;
    }
}

pub(crate) fn set_notification_duration(settings: &mut AppSettings, seconds: u16) {
    if (1..=120).contains(&seconds) {
        settings.popup_duration_seconds = seconds;
    }
}
