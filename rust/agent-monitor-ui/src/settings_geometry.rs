//! Settings window sizing, multi-monitor DPI clamping, native size-loop
//! tracking (Windows) and automatic content fitting (macOS).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use slint::ComponentHandle;

#[cfg(windows)]
use crate::native_window_handle;
use crate::settings::ThemeMode;
use crate::{SettingsWindow, autostart, settings_ui, theme};
#[cfg(target_os = "macos")]
use crate::{macos_flyout, refresh_macos_notification_state};

#[cfg(any(windows, test))]
pub(crate) const SETTINGS_MARGIN_LOGICAL: f32 = 16.0;
#[cfg(any(windows, test))]
pub(crate) const SETTINGS_CAPTION_LOGICAL: f32 = 32.0;
#[cfg(any(windows, test))]
pub(crate) const SETTINGS_MIN_HEIGHT_LOGICAL: f32 = 420.0;

static SETTINGS_OPEN_PENDING: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static SETTINGS_LAYOUT: std::sync::Mutex<SettingsLayoutSnapshot> =
    std::sync::Mutex::new(SettingsLayoutSnapshot::new());
/// Windows: true once the first-show fit is final; false while the window is
/// being opened or hidden.
#[cfg(windows)]
static SETTINGS_FIT_SETTLED: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static SETTINGS_SCREEN_REFRESH_PENDING: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
thread_local! {
    static SETTINGS_WINDOW: std::cell::RefCell<Option<slint::Weak<SettingsWindow>>> =
        const { std::cell::RefCell::new(None) };
}
/// Debug QA only: the logical work area set by `--qa-work-area=<w>x<h>`.
#[cfg(all(windows, debug_assertions))]
pub(crate) static QA_WORK_AREA: std::sync::OnceLock<(f32, f32)> = std::sync::OnceLock::new();

#[cfg(any(windows, test))]
const MSG_EXITSIZEMOVE: u32 = 0x0232;
#[cfg(any(windows, test))]
const MSG_DPICHANGED: u32 = 0x02E0;
#[cfg(any(windows, test))]
const MSG_DISPLAYCHANGE: u32 = 0x007E;
#[cfg(any(windows, test))]
const MSG_SETTINGCHANGE: u32 = 0x001A;

/// Native window messages that can change the Settings window's monitor, DPI,
/// or work area without needing a background polling timer.
#[cfg(any(windows, test))]
pub(crate) fn should_refresh_settings_screen(message: u32) -> bool {
    matches!(
        message,
        MSG_EXITSIZEMOVE | MSG_DPICHANGED | MSG_DISPLAYCHANGE | MSG_SETTINGCHANGE
    )
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg(any(windows, test))]
pub(crate) struct PhysicalWorkArea {
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) right: i32,
    pub(crate) bottom: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg(any(windows, test))]
pub(crate) struct SettingsScreenSignature {
    pub(crate) monitor: usize,
    pub(crate) work_area: PhysicalWorkArea,
    pub(crate) scale_bits: u32,
}

#[cfg(windows)]
#[derive(Debug, Clone, Copy, Default)]
struct SettingsLayoutSnapshot {
    screen: Option<SettingsScreenSignature>,
    size_ownership: SettingsSizeOwnership,
}

#[cfg(windows)]
impl SettingsLayoutSnapshot {
    const fn new() -> Self {
        Self {
            screen: None,
            size_ownership: SettingsSizeOwnership::new(),
        }
    }
}

/// Windows-only tracker for whether the Settings size was chosen by the user.
/// Only a native modal size loop that contains `WM_SIZING` counts: app-requested
/// `SetWindowPos` resizes, DPI changes, maximize and snap never send it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg(any(windows, test))]
pub(crate) struct SettingsSizeOwnership {
    in_size_move: bool,
    user_sizing_seen: bool,
    user_size: Option<(f32, f32)>,
}

#[cfg(any(windows, test))]
impl SettingsSizeOwnership {
    pub(crate) const fn new() -> Self {
        Self {
            in_size_move: false,
            user_sizing_seen: false,
            user_size: None,
        }
    }

    pub(crate) fn enter_size_move(&mut self) {
        self.in_size_move = true;
        self.user_sizing_seen = false;
    }

    pub(crate) fn user_sizing(&mut self) {
        if self.in_size_move {
            self.user_sizing_seen = true;
        }
    }

    pub(crate) fn exit_size_move(&mut self, client_logical: (f32, f32)) -> Option<(f32, f32)> {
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

    pub(crate) fn user_size(&self) -> Option<(f32, f32)> {
        self.user_size
    }
}

/// Hidden windows open on the cursor monitor; visible ones fit on the monitor
/// that contains them.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsMonitor {
    Cursor,
    Window,
}

#[cfg(any(windows, test))]
pub(crate) fn settings_fit_monitor(window_visible: bool) -> SettingsMonitor {
    if window_visible {
        SettingsMonitor::Window
    } else {
        SettingsMonitor::Cursor
    }
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SettingsGeometry {
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) minimum_height: f32,
    pub(crate) x: i32,
    pub(crate) y: i32,
}

pub(crate) fn show_settings_centered(window: &SettingsWindow) {
    #[cfg(target_os = "macos")]
    refresh_macos_notification_state();
    if window.window().is_visible() {
        activate_window(window.window());
        return;
    }
    if SETTINGS_OPEN_PENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    settings_ui::flush_settings_before_show(window);
    if settings_ui::startup_controller()
        .is_some_and(|controller| controller.submit(autostart::StartupRequest::Refresh))
    {
        let mut startup = window.get_startup();
        startup.busy = true;
        window.set_startup(startup);
    }
    prepare_settings_content_measurement(window);
    let weak = window.as_weak();
    slint::Timer::single_shot(Duration::from_millis(16), move || {
        if let Some(window) = weak.upgrade() {
            show_settings_measured(&window);
        }
        SETTINGS_OPEN_PENDING.store(false, Ordering::Release);
    });
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn macos_settings_client_height(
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

#[cfg(target_os = "macos")]
pub(crate) fn macos_fit_settings_height(window: &SettingsWindow, phase: &str) {
    let native = macos_flyout::native_client_metrics(window.window());
    let scale = window.window().scale_factor().max(0.5);
    let current = window.window().size().to_logical(scale);
    let target = macos_settings_client_height(
        settings_window_height(
            window.get_required_settings_height(),
            current.width.max(window.get_default_width()),
        ),
        native.and_then(|metrics| metrics.work_area_height),
        native.map_or(28.0, |metrics| metrics.title_bar_height),
    );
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
        crate::macos_restrict_window_buttons(window.window());
        macos_fit_settings_height(window, "shown");
    }
    #[cfg(windows)]
    if !install_settings_size_tracker(window) {
        retry_until(window.as_weak(), 20, install_settings_size_tracker);
    }
    activate_window(window.window());
    let mode = match window.get_theme_kind() {
        1 => ThemeMode::BluishDark,
        2 => ThemeMode::Light,
        _ => ThemeMode::Graphite,
    };
    if !theme::apply_title_bar(window.window(), mode) {
        retry_until(window.as_weak(), 20, move |panel| {
            theme::apply_title_bar(panel.window(), mode)
        });
    }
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
            if crate::QA_GEOMETRY.load(Ordering::Acquire) {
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
                if crate::QA_GEOMETRY.load(Ordering::Acquire) {
                    eprintln!("QA_GEOMETRY_PHASE=post_show_before_native_fit");
                    log_settings_native_geometry(&window);
                }
                let _ = recalculate_settings_layout(&window, true, false);
                #[cfg(debug_assertions)]
                if crate::QA_GEOMETRY.load(Ordering::Acquire) {
                    eprintln!("QA_GEOMETRY_PHASE=post_show_after_native_fit");
                    log_settings_native_geometry(&window);
                }
            } else {
                let _ = recalculate_settings_layout(&window, false, true);
            }
            SETTINGS_FIT_SETTLED.store(true, Ordering::Release);
        }
    });
}

#[cfg(windows)]
pub(crate) fn windows_refit_settings_height(window: &SettingsWindow) {
    if !SETTINGS_FIT_SETTLED.load(Ordering::Acquire) || !window.window().is_visible() {
        return;
    }
    let scale = window.window().scale_factor().max(0.5);
    let current = window.window().size().to_logical(scale);
    let Some(screen) = settings_screen_signature(window, false) else {
        return;
    };
    let width = current.width;
    let required = settings_window_height(window.get_required_settings_height(), width).ceil();
    let target = match retained_settings_window_size() {
        Some((_, height)) => height.max(required),
        None => required,
    };
    if (current.height - target).abs() <= 0.5 && (current.width - width).abs() <= 0.5 {
        return;
    }
    let geometry = settings_geometry(width, target, screen);
    apply_settings_geometry(window, screen, geometry, false);
}

#[cfg(any(windows, test))]
pub(crate) fn native_first_show_app_owned_sizes(
    pre_fit_size: (f32, f32),
    app_requested_size: Option<(f32, f32)>,
) -> Vec<(f32, f32)> {
    std::iter::once(pre_fit_size)
        .chain(app_requested_size)
        .collect()
}

#[cfg(any(windows, test))]
pub(crate) fn native_first_show_remeasure_allowed(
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

#[cfg(windows)]
fn install_settings_size_tracker(window: &SettingsWindow) -> bool {
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;
    let hwnd = native_window_handle(window.window());
    if hwnd == 0 {
        return false;
    }
    SETTINGS_WINDOW.with(|slot| *slot.borrow_mut() = Some(window.as_weak()));
    unsafe {
        SetWindowSubclass(
            hwnd as _,
            Some(settings_size_tracker_proc),
            SETTINGS_SIZE_TRACKER_ID,
            0,
        ) != 0
    }
}

#[cfg(windows)]
fn schedule_settings_screen_refresh() {
    if SETTINGS_SCREEN_REFRESH_PENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    if slint::invoke_from_event_loop(|| {
        SETTINGS_SCREEN_REFRESH_PENDING.store(false, Ordering::Release);
        let panel = SETTINGS_WINDOW.with(|slot| slot.borrow().clone());
        if let Some(panel) = panel.and_then(|weak| weak.upgrade())
            && panel.window().is_visible()
        {
            refresh_settings_layout_if_screen_changed(&panel);
            #[cfg(debug_assertions)]
            if crate::QA_GEOMETRY.load(Ordering::Acquire) {
                log_settings_native_geometry(&panel);
            }
        }
    })
    .is_err()
    {
        SETTINGS_SCREEN_REFRESH_PENDING.store(false, Ordering::Release);
    }
}

/// Posted out of the window procedure: the row is set from the event loop.
#[cfg(windows)]
fn schedule_startup_row_refresh() {
    let _ = slint::invoke_from_event_loop(|| {
        let panel = SETTINGS_WINDOW.with(|slot| slot.borrow().clone());
        if let Some(panel) = panel.and_then(|weak| weak.upgrade()) {
            settings_ui::refresh_startup_row(&panel);
        }
    });
}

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
        GetClientRect, WA_INACTIVE, WM_ACTIVATE, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_NCDESTROY,
        WM_SIZING,
    };
    match message {
        WM_ACTIVATE if (wparam & 0xffff) as u32 != WA_INACTIVE => schedule_startup_row_refresh(),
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
                if crate::QA_GEOMETRY.load(Ordering::Acquire) {
                    eprintln!(
                        "QA_GEOMETRY_SIZE_LOOP_END client_logical={:.2}x{:.2} user_size_recorded={_recorded:?}",
                        logical.0, logical.1
                    );
                }
            }
            schedule_settings_screen_refresh();
        }
        message if should_refresh_settings_screen(message) => {
            schedule_settings_screen_refresh();
        }
        WM_NCDESTROY => {
            SETTINGS_SCREEN_REFRESH_PENDING.store(false, Ordering::Release);
            SETTINGS_WINDOW.with(|slot| *slot.borrow_mut() = None);
            unsafe {
                RemoveWindowSubclass(
                    hwnd,
                    Some(settings_size_tracker_proc),
                    SETTINGS_SIZE_TRACKER_ID,
                );
            }
        }
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

pub(crate) fn activate_window(window: &slint::Window) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
        let hwnd = native_window_handle(window);
        if hwnd != 0 {
            unsafe {
                let _ = SetForegroundWindow(hwnd as _);
            }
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

pub(crate) fn settings_window_height(required_content_height: f32, width: f32) -> f32 {
    required_content_height.max(width)
}

#[cfg(any(windows, test))]
pub(crate) fn settings_available_height(screen: SettingsScreenSignature) -> f32 {
    let scale = f32::from_bits(screen.scale_bits).max(0.5);
    let margin = (SETTINGS_MARGIN_LOGICAL * scale).round() as i32;
    let caption = (SETTINGS_CAPTION_LOGICAL * scale).round() as i32;
    let work_height = (screen.work_area.bottom - screen.work_area.top).max(1);
    (work_height - 2 * margin - caption).max(1) as f32 / scale
}

#[cfg(any(windows, test))]
pub(crate) fn settings_geometry(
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

pub(crate) fn prepare_settings_content_measurement(window: &SettingsWindow) {
    let scale = window.window().scale_factor().max(0.5);
    let current = window.window().size().to_logical(scale);
    let (width, retained_height) = settings_open_size(
        window.get_default_width(),
        window.get_settings_window_height(),
        retained_settings_window_size(),
    );
    let height = retained_height.max(current.height).max(1.0);
    if (current.width - width).abs() > 0.5 || current.height <= 0.0 {
        window
            .window()
            .set_size(slint::LogicalSize::new(width, height));
    }
}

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
    let required_height = window.get_required_settings_height();
    let (common_width, common_height) = settings_open_size(
        window.get_default_width(),
        settings_window_height(required_height, window.get_default_width()),
        retained_settings_window_size(),
    );
    #[cfg(all(windows, debug_assertions))]
    if crate::QA_GEOMETRY.load(Ordering::Acquire) && screen.is_none() {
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
            (current.width, current.height)
        };
        let geometry = settings_geometry(requested_width, requested_height, screen);
        #[cfg(debug_assertions)]
        if crate::QA_GEOMETRY.load(Ordering::Acquire) {
            let current = window
                .window()
                .size()
                .to_logical(f32::from_bits(screen.scale_bits));
            let will_resize = (current.width - geometry.width).abs() > 0.5
                || (current.height - geometry.height).abs() > 0.5;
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
        apply_settings_geometry(window, screen, geometry, center);
        #[cfg(debug_assertions)]
        if crate::QA_GEOMETRY.load(Ordering::Acquire) {
            let after = window
                .window()
                .size()
                .to_logical(f32::from_bits(screen.scale_bits));
            eprintln!(
                "QA_GEOMETRY_NATIVE_FIT_RESULT requested={:.2}x{:.2} immediate={:.2}x{:.2}",
                geometry.width, geometry.height, after.width, after.height,
            );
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

#[cfg(windows)]
fn apply_settings_geometry(
    window: &SettingsWindow,
    screen: SettingsScreenSignature,
    geometry: SettingsGeometry,
    center: bool,
) {
    window.set_settings_window_height(geometry.height);
    window.set_minimum_settings_window_height(geometry.minimum_height);
    let current = window
        .window()
        .size()
        .to_logical(f32::from_bits(screen.scale_bits));
    if (current.width - geometry.width).abs() > 0.5
        || (current.height - geometry.height).abs() > 0.5
    {
        window
            .window()
            .set_size(slint::LogicalSize::new(geometry.width, geometry.height));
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
}

pub(crate) fn settings_open_size(
    default_width: f32,
    required_height: f32,
    retained_size: Option<(f32, f32)>,
) -> (f32, f32) {
    retained_size.unwrap_or((default_width, required_height))
}

#[cfg(windows)]
fn retained_settings_window_size() -> Option<(f32, f32)> {
    SETTINGS_LAYOUT
        .lock()
        .ok()
        .and_then(|layout| layout.size_ownership.user_size())
}

#[cfg(not(windows))]
fn retained_settings_window_size() -> Option<(f32, f32)> {
    None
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
            let hwnd = native_window_handle(window.window());
            if hwnd == 0 {
                return None;
            }
            MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTONEAREST)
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

#[cfg(windows)]
fn refresh_settings_layout_if_screen_changed(window: &SettingsWindow) {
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

fn retry_until(
    window: slint::Weak<SettingsWindow>,
    attempts: u8,
    check: impl Fn(&SettingsWindow) -> bool + 'static,
) {
    if attempts == 0 {
        return;
    }
    slint::Timer::single_shot(Duration::from_millis(50), move || {
        if let Some(panel) = window.upgrade()
            && !check(&panel)
        {
            retry_until(panel.as_weak(), attempts - 1, check);
        }
    });
}

#[cfg(all(windows, debug_assertions))]
fn log_settings_native_geometry(window: &SettingsWindow) {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect};

    let hwnd = native_window_handle(window.window());
    if hwnd == 0 {
        return;
    }
    let hwnd = hwnd as _;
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
        "QA_GEOMETRY tab={} scale={scale:.4} slint_logical={:.2}x{:.2} native_client={}x{} client_delta_logical_h={:.2} native_outer={}x{} flickable_viewport={:.2} content={:.2} scroll_extent={:.2} content_y={:.2} required={} page_required={:.2} general={:.2} notifications={:.2} about_preferred={:.2} about_window_required={:.2} about_paddings={:.1}/{:.1} button_y={:.2} status_y={:.2} status_text_h={:.2} status_expansion={:.2} reclaimed={:.2} hero_h={:.2} features_y_h={:.2}/{:.2} feature_rows={:.2}/{:.2}/{:.2} distribution_h={:.2} links_h={:.2} legal_y_h={:.2}/{:.2} copyright_h={:.2} footer_bottom={:.2}",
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
        window.get_settings_about_distribution_height(),
        window.get_settings_about_links_height(),
        window.get_settings_about_legal_note_y(),
        window.get_settings_about_legal_note_height(),
        window.get_settings_about_copyright_height(),
        window.get_settings_about_footer_bottom(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_refresh_triggers_only_for_monitor_dpi_and_work_area_messages() {
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                WM_DISPLAYCHANGE, WM_DPICHANGED, WM_EXITSIZEMOVE, WM_MOUSEMOVE, WM_PAINT,
                WM_SETTINGCHANGE, WM_SIZING,
            };
            assert_eq!(MSG_EXITSIZEMOVE, WM_EXITSIZEMOVE);
            assert_eq!(MSG_DPICHANGED, WM_DPICHANGED);
            assert_eq!(MSG_DISPLAYCHANGE, WM_DISPLAYCHANGE);
            assert_eq!(MSG_SETTINGCHANGE, WM_SETTINGCHANGE);
            for ignored in [WM_PAINT, WM_MOUSEMOVE, WM_SIZING] {
                assert!(!should_refresh_settings_screen(ignored));
            }
        }
        for trigger in [
            MSG_EXITSIZEMOVE,
            MSG_DPICHANGED,
            MSG_DISPLAYCHANGE,
            MSG_SETTINGCHANGE,
        ] {
            assert!(should_refresh_settings_screen(trigger));
        }
        assert!(!should_refresh_settings_screen(0x000F)); // WM_PAINT
    }
}
