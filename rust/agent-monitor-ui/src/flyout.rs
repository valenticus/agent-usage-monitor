//! Flyout window state machine.
//!
//! Each controller owns one `MainWindow` instance. The main and compact
//! preview windows have separate lifecycle state and share data in `main.rs`.
//!
//! Hide timing uses deadlines driven by an on-demand 50 ms poll timer that
//! runs only while the cursor is hovering the tray icon or the temporary
//! preview is visible (0 Hz in idle and while only the pinned main window is
//! open). Animations carry a generation token: a newer show/hide/transition
//! invalidates an older one, so an obsolete fade can never hide a window that
//! was re-shown or pinned in the meantime.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::ComponentHandle;

use crate::MainWindow;
use crate::settings_geometry::activate_window;
use crate::tray::IconRect;
#[cfg(windows)]
use crate::tray::cursor_position;

const SHOW_DURATION: Duration = Duration::from_millis(180);
const HIDE_DURATION: Duration = Duration::from_millis(150);
pub(crate) const LEAVE_DELAY: Duration = Duration::from_secs(2);
pub(crate) const REFRESH_HOLD: Duration = Duration::from_secs(5);
/// How long the cursor must rest on the tray icon (Windows default hover time).
pub(crate) const HOVER_DELAY: Duration = Duration::from_millis(400);
/// Safety net: a temporary preview never waits longer than this for a refresh.
pub(crate) const REFRESH_TIMEOUT: Duration = Duration::from_secs(60);
const FRAME: Duration = Duration::from_millis(15);
/// Vertical slide distance of the show/hide animation, logical pixels.
const SLIDE: f32 = 6.0;
/// Distance between the flyout and the taskbar / screen edge, logical pixels.
const EDGE_GAP: f32 = 12.0;
/// Flyout outer corner radius, logical pixels (spec: 16).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Hidden,
    CompactTemporary,
    FullPinned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowRole {
    Main,
    Preview,
}

fn hover_decision(role: WindowRole, mode: Mode, main_is_foreground: bool) -> Option<HoverAction> {
    (role == WindowRole::Preview).then(|| hover_action(mode, main_is_foreground))
}

#[cfg(target_os = "macos")]
fn macos_hover_decision(role: WindowRole, mode: Mode) -> Option<HoverAction> {
    hover_decision(role, mode, false)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenAction {
    /// Main is already on screen: bring it forward where the user left it.
    Focus,
    /// Main is closed (or only Slint believes it is shown): position it from
    /// the current anchor and show it.
    Present,
}

/// `native_on_screen` is AppKit's view of the window (`None` where the
/// platform has no separate native visibility to consult).
fn open_action(mode: Mode, slint_visible: bool, native_on_screen: Option<bool>) -> OpenAction {
    if mode == Mode::FullPinned && slint_visible && native_on_screen.unwrap_or(true) {
        OpenAction::Focus
    } else {
        OpenAction::Present
    }
}

fn compact_presentation(role: WindowRole) -> bool {
    role == WindowRole::Preview
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

pub struct Flyout {
    window: slint::Weak<MainWindow>,
    role: WindowRole,
    /// Read-only foreground eligibility check; preview operations never write here.
    main_window: Option<slint::Weak<MainWindow>>,
    icon_rect: Box<dyn Fn() -> Option<IconRect>>,
    mode: Cell<Mode>,
    /// When the temporary preview should start hiding (cursor left it).
    #[cfg(not(target_os = "macos"))]
    hide_deadline: Cell<Option<Instant>>,
    /// After a context-menu refresh: visible until this instant unless the
    /// user interacts (then the normal 2-second leave rule applies). Hover
    /// events never shorten it.
    #[cfg(not(target_os = "macos"))]
    hold_until: Cell<Option<Instant>>,
    /// First pointer movement over the tray icon while a preview is eligible.
    #[cfg(not(target_os = "macos"))]
    hover_since: Cell<Option<Instant>>,
    /// Set while a context-menu refresh is running; the preview stays visible.
    #[cfg(not(target_os = "macos"))]
    refresh_started: Cell<Option<Instant>>,
    /// On-demand 50 ms timer: active only during tray hover delay or while
    /// `CompactTemporary` is visible (0 Hz when idle or `FullPinned`).
    #[cfg(not(target_os = "macos"))]
    poll_timer: slint::Timer,
    #[cfg(not(target_os = "macos"))]
    poll_running: Cell<bool>,
    /// One-shot post-show style verification (stops immediately after firing).
    #[cfg(windows)]
    style_verify: slint::Timer,
    /// Last position of the pinned flyout (kept across close/open).
    #[cfg(not(target_os = "macos"))]
    pinned_position: Cell<Option<slint::PhysicalPosition>>,
    /// Target on-screen rectangle of the current presentation.
    target: Cell<Option<Rect>>,
    /// DWM corner preference key (hwnd, width, height) last applied.
    #[cfg(windows)]
    corner_key: Cell<Option<(isize, i32, i32)>>,
    hiding: Cell<bool>,
    generation: Cell<u64>,
    animation: slint::Timer,
    /// Native TOPMOST band currently applied (see `sync_native_style`).
    topmost: Cell<bool>,
    /// Last known `WS_EX_NOACTIVATE` state; the live style is re-read on every
    /// sync because winit rewrites it (see `sync_native_style`).
    no_activate: Cell<bool>,
    /// `WS_EX_NOACTIVATE` writes in the current presentation (reset by
    /// `present`); bounds re-application if something keeps resetting it.
    no_activate_writes: Cell<u32>,
    /// A failed native style change was already logged (once per failure run).
    style_error_logged: Cell<bool>,
}

/// Most `WS_EX_NOACTIVATE` writes per presentation: one before the show, one
/// after winit's post-show style rewrite, with headroom for a hide/show pair.
const MAX_NO_ACTIVATE_WRITES: u32 = 4;

/// What to do with the activation style on one sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StyleAction {
    /// The live style already matches.
    Keep,
    /// Write the wanted style.
    Apply,
    /// Something keeps resetting it: stop writing for this presentation.
    GiveUp,
}

/// Decides from the *live* style, never only from what AUM last wrote: winit
/// 0.30.13 rewrites `GWL_EXSTYLE` from its own flags right after
/// `ShowWindow` (`window_state.rs:399–407`), silently dropping
/// `WS_EX_NOACTIVATE`. Writes are bounded per presentation so a style that
/// keeps being reset cannot cause a write on every 50 ms tick.
fn no_activate_action(live: bool, wanted: bool, writes: u32) -> StyleAction {
    if live == wanted {
        StyleAction::Keep
    } else if writes < MAX_NO_ACTIVATE_WRITES {
        StyleAction::Apply
    } else {
        StyleAction::GiveUp
    }
}

/// Native window state wanted for a presentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NativeStyle {
    /// In the TOPMOST band (above the foreground app).
    topmost: bool,
    /// `WS_EX_NOACTIVATE`: showing or clicking never activates the window.
    no_activate: bool,
}

/// Window rules per presentation:
/// - the compact (hover / temporary) preview never takes activation, so the
///   foreground app keeps the keyboard focus. winit shows every window after
///   its first show with `SW_SHOW`, which activates whenever Windows allows
///   it, so the style must be in place *before* the window is shown;
/// - the visible compact preview is TOPMOST; a fading-out one keeps the band
///   until it is actually hidden;
/// - the main statistics window is a normal, activatable window, never TOPMOST.
fn native_style(role: WindowRole, mode: Mode, visible: bool) -> NativeStyle {
    let preview = role == WindowRole::Preview;
    #[cfg(not(target_os = "macos"))]
    let _ = mode;
    #[cfg(windows)]
    let topmost = visible && preview;
    #[cfg(target_os = "macos")]
    let topmost = visible && preview && mode == Mode::CompactTemporary;
    #[cfg(not(any(windows, target_os = "macos")))]
    let topmost = false;
    NativeStyle {
        // The macOS preview host stays realized while hidden to keep Slint's
        // event loop alive. Its actual presentation mode, not `is_visible`,
        // determines whether it belongs at AppKit's status-bar level.
        topmost,
        no_activate: preview,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoverAction {
    KeepFull,
    KeepCompact,
    ShowCompact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(not(target_os = "macos"), test))]
enum HoverTimerAction {
    Cancel,
    Wait,
    Dispatch,
}

#[cfg(any(not(target_os = "macos"), test))]
fn next_hover_since(
    pending_since: Option<Instant>,
    candidate: bool,
    now: Instant,
) -> Option<Instant> {
    candidate.then_some(pending_since.unwrap_or(now))
}

#[cfg(any(not(target_os = "macos"), test))]
fn pointer_hover_candidate(mode: Mode, full_window_is_foreground: bool) -> bool {
    match mode {
        Mode::Hidden => !full_window_is_foreground,
        Mode::FullPinned => !full_window_is_foreground,
        Mode::CompactTemporary => false,
    }
}

#[cfg(any(not(target_os = "macos"), test))]
fn hover_timer_action(
    mode: Mode,
    full_window_is_foreground: bool,
    pointer_is_over_icon: bool,
    elapsed: Duration,
) -> HoverTimerAction {
    if !pointer_hover_candidate(mode, full_window_is_foreground) || !pointer_is_over_icon {
        HoverTimerAction::Cancel
    } else if elapsed >= HOVER_DELAY {
        HoverTimerAction::Dispatch
    } else {
        HoverTimerAction::Wait
    }
}

#[cfg(any(not(target_os = "macos"), test))]
fn poll_timer_needed(hover_pending: bool, mode: Mode, hiding: bool) -> bool {
    hover_pending || (mode == Mode::CompactTemporary && !hiding)
}

#[cfg(any(windows, test))]
const STYLE_GUARD_TOOLWINDOW: usize = 0x1;
#[cfg(any(windows, test))]
const STYLE_GUARD_NOACTIVATE: usize = 0x2;

#[cfg(any(windows, test))]
const CAPTION_STYLE_MASK: u32 = 0x00C0_0000 // WS_CAPTION
    | 0x0008_0000 // WS_SYSMENU
    | 0x0004_0000 // WS_THICKFRAME
    | 0x0002_0000 // WS_MINIMIZEBOX
    | 0x0001_0000; // WS_MAXIMIZEBOX
#[cfg(any(windows, test))]
const EX_TOOLWINDOW_BIT: u32 = 0x0000_0080; // WS_EX_TOOLWINDOW
#[cfg(any(windows, test))]
const EX_APPWINDOW_BIT: u32 = 0x0004_0000; // WS_EX_APPWINDOW
#[cfg(any(windows, test))]
const EX_NOACTIVATE_BIT: u32 = 0x0800_0000; // WS_EX_NOACTIVATE

#[cfg(any(windows, test))]
fn enforce_style_bits(is_exstyle: bool, style_new: u32, guard_flags: usize) -> u32 {
    if !is_exstyle {
        return style_new & !CAPTION_STYLE_MASK;
    }
    let mut updated = style_new;
    if guard_flags & STYLE_GUARD_TOOLWINDOW != 0 {
        updated = (updated | EX_TOOLWINDOW_BIT) & !EX_APPWINDOW_BIT;
    }
    if guard_flags & STYLE_GUARD_NOACTIVATE != 0 {
        updated |= EX_NOACTIVATE_BIT;
    }
    updated
}

fn hover_action(mode: Mode, full_window_is_foreground: bool) -> HoverAction {
    match mode {
        Mode::FullPinned if full_window_is_foreground => HoverAction::KeepFull,
        Mode::Hidden if full_window_is_foreground => HoverAction::KeepFull,
        Mode::FullPinned | Mode::Hidden => HoverAction::ShowCompact,
        Mode::CompactTemporary => HoverAction::KeepCompact,
    }
}

impl Flyout {
    pub fn new(
        window: &MainWindow,
        icon_rect: impl Fn() -> Option<IconRect> + 'static,
    ) -> Rc<Self> {
        Self::new_with_main(window, None, icon_rect)
    }

    pub fn new_with_main(
        window: &MainWindow,
        main_window: Option<&MainWindow>,
        icon_rect: impl Fn() -> Option<IconRect> + 'static,
    ) -> Rc<Self> {
        Rc::new(Self {
            window: window.as_weak(),
            role: if main_window.is_some() {
                WindowRole::Preview
            } else {
                WindowRole::Main
            },
            main_window: main_window.map(MainWindow::as_weak),
            icon_rect: Box::new(icon_rect),
            mode: Cell::new(Mode::Hidden),
            #[cfg(not(target_os = "macos"))]
            hide_deadline: Cell::new(None),
            #[cfg(not(target_os = "macos"))]
            hold_until: Cell::new(None),
            #[cfg(not(target_os = "macos"))]
            hover_since: Cell::new(None),
            #[cfg(not(target_os = "macos"))]
            refresh_started: Cell::new(None),
            #[cfg(not(target_os = "macos"))]
            poll_timer: slint::Timer::default(),
            #[cfg(not(target_os = "macos"))]
            poll_running: Cell::new(false),
            #[cfg(windows)]
            style_verify: slint::Timer::default(),
            #[cfg(not(target_os = "macos"))]
            pinned_position: Cell::new(None),
            target: Cell::new(None),
            #[cfg(windows)]
            corner_key: Cell::new(None),
            hiding: Cell::new(false),
            generation: Cell::new(0),
            animation: slint::Timer::default(),
            topmost: Cell::new(false),
            no_activate: Cell::new(false),
            no_activate_writes: Cell::new(0),
            style_error_logged: Cell::new(false),
        })
    }

    /// The single place that changes the native window style. Called right
    /// after the presentation is chosen (before any show or activation), after
    /// every show/hide, and from `tick` as a safety net, so no path can leave
    /// the window TOPMOST or non-activatable in the wrong mode. A no-op unless
    /// the wanted state differs; never activates or moves the window.
    fn sync_native_style(&self, window: &MainWindow) {
        let wanted = native_style(self.role, self.mode.get(), window.window().is_visible());
        // Activation style first: it must be set before a compact show and
        // cleared before the full flyout is activated. Compare with the live
        // style: winit drops WS_EX_NOACTIVATE right after every ShowWindow,
        // and the next sync (at the latest the 50 ms tick) restores it.
        let live = read_no_activate(window).unwrap_or(self.no_activate.get());
        self.no_activate.set(live);
        match no_activate_action(live, wanted.no_activate, self.no_activate_writes.get()) {
            StyleAction::Keep => {}
            StyleAction::Apply => {
                self.no_activate_writes
                    .set(self.no_activate_writes.get() + 1);
                match set_no_activate(window, wanted.no_activate) {
                    Ok(()) => self.no_activate.set(wanted.no_activate),
                    Err(error) => self.log_style_error("no_activate", wanted.no_activate, &error),
                }
            }
            StyleAction::GiveUp => self.log_style_error(
                "no_activate",
                wanted.no_activate,
                "the style keeps being reset; not retrying until the next presentation",
            ),
        }
        #[cfg(target_os = "macos")]
        let live_topmost = read_topmost(window).unwrap_or(self.topmost.get());
        #[cfg(not(target_os = "macos"))]
        let live_topmost = self.topmost.get();
        if wanted.topmost != live_topmost {
            match set_topmost(window, wanted.topmost) {
                Ok(()) => self.topmost.set(wanted.topmost),
                Err(error) => self.log_style_error("topmost", wanted.topmost, &error),
            }
        } else {
            self.topmost.set(live_topmost);
        }
        if self.no_activate.get() == wanted.no_activate && self.topmost.get() == wanted.topmost {
            self.style_error_logged.set(false);
        }
    }

    fn log_style_error(&self, what: &str, value: bool, error: &str) {
        if !self.style_error_logged.replace(true) {
            eprintln!("FLYOUT: could not change the window style ({what}={value}): {error}");
        }
    }

    /// Creates the native window once, off-screen and fully transparent, so
    /// the first real show can start its fade at zero opacity (no flash).
    pub fn warm_up(&self) {
        self.warm_up_inner(true);
    }

    /// Realizes the macOS hover preview as an off-screen transparent window.
    /// Keeping this component shown retains Slint's event loop in background
    /// Menu Bar mode; the window is moved on-screen only when the flyout opens.
    #[cfg(target_os = "macos")]
    pub fn warm_up_for_background(&self) {
        self.warm_up_inner(false);
    }

    /// Installs/updates the caption+style guard, keeps `WS_EX_TOOLWINDOW`
    /// without `WS_EX_APPWINDOW`, and synchronizes native activation/topmost.
    fn reinforce_window_style(&self, window: &MainWindow) {
        install_caption_guard(window, self.role);
        #[cfg(windows)]
        if window.window().is_visible()
            && let Some(hwnd) = crate::win32_hwnd(window.window())
        {
            crate::apply_tool_window_exstyle(hwnd);
        }
        self.sync_native_style(window);
    }

    fn warm_up_inner(&self, hide_after: bool) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        if self.mode.get() != Mode::Hidden || window.window().is_visible() {
            return;
        }
        window
            .window()
            .set_position(slint::PhysicalPosition::new(-32000, -32000));
        self.sync_native_style(&window);
        let _ = window.show();
        self.reinforce_window_style(&window);
        set_alpha(&window, 0);
        if hide_after {
            let _ = window.hide();
        }
    }

    /// Tray hover is accepted only by the preview controller.
    pub fn hover(self: &Rc<Self>) {
        #[cfg(target_os = "macos")]
        let decision = macos_hover_decision(self.role, self.mode.get());
        #[cfg(not(target_os = "macos"))]
        let decision = hover_decision(self.role, self.mode.get(), self.main_window_is_foreground());
        let Some(decision) = decision else {
            return;
        };
        match decision {
            HoverAction::KeepFull => {}
            HoverAction::ShowCompact => {
                #[cfg(not(target_os = "macos"))]
                self.hover_since.set(None);
                self.mode.set(Mode::CompactTemporary);
                self.clear_timers();
                self.present(false);
                #[cfg(not(target_os = "macos"))]
                self.ensure_poll_timer();
            }
            HoverAction::KeepCompact => {
                #[cfg(not(target_os = "macos"))]
                {
                    self.hover_since.set(None);
                    self.hide_deadline.set(None);
                }
                if self.hiding.get() {
                    self.present(false);
                }
                #[cfg(not(target_os = "macos"))]
                self.ensure_poll_timer();
            }
        }
    }

    /// Read-only foreground check for deciding whether preview is redundant.
    #[cfg(not(target_os = "macos"))]
    fn main_window_is_foreground(&self) -> bool {
        let Some(window) = self.main_window.as_ref().and_then(slint::Weak::upgrade) else {
            return false;
        };
        if !window.window().is_visible() {
            return false;
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
            crate::win32_hwnd(window.window())
                .is_some_and(|hwnd| unsafe { GetForegroundWindow() == hwnd })
        }
        #[cfg(not(windows))]
        {
            use slint::winit_030::WinitWindowAccessor;
            window
                .window()
                .with_winit_window(|native| native.has_focus())
                .unwrap_or(false)
        }
    }

    /// Pointer movement over the tray icon. The preview opens once the cursor
    /// has rested there for `HOVER_DELAY`. The poll timer runs only while this
    /// hover check or a temporary preview is active.
    #[cfg(not(target_os = "macos"))]
    pub fn pointer_over_icon(self: &Rc<Self>) {
        if self.role != WindowRole::Preview {
            return;
        }
        let mode = self.mode.get();
        let full_is_foreground = self.main_window_is_foreground();
        let candidate = pointer_hover_candidate(mode, full_is_foreground);
        let next = next_hover_since(self.hover_since.get(), candidate, Instant::now());
        self.hover_since.set(next);
        if next.is_some() {
            self.ensure_poll_timer();
        } else {
            self.stop_poll_timer_if_idle();
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn ensure_poll_timer(self: &Rc<Self>) {
        if self.poll_running.replace(true) {
            return;
        }
        let this = Rc::downgrade(self);
        self.poll_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(50),
            move || {
                if let Some(this) = this.upgrade() {
                    this.tick();
                }
            },
        );
    }

    #[cfg(not(target_os = "macos"))]
    fn stop_poll_timer(&self) {
        if self.poll_running.replace(false) {
            self.poll_timer.stop();
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn stop_poll_timer_if_idle(&self) {
        if !poll_timer_needed(
            self.hover_since.get().is_some(),
            self.mode.get(),
            self.hiding.get(),
        ) {
            self.stop_poll_timer();
        }
    }

    /// Defense-in-depth single-shot verification after `ShowWindow` in case
    /// winit rewrites styles outside `WM_STYLECHANGING`.
    #[cfg(windows)]
    fn schedule_style_verify(self: &Rc<Self>) {
        let this = Rc::downgrade(self);
        self.style_verify.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(50),
            move || {
                let Some(this) = this.upgrade() else {
                    return;
                };
                if let Some(window) = this.window.upgrade() {
                    this.reinforce_window_style(&window);
                    if window.window().is_visible() {
                        this.apply_native_corners(&window);
                    }
                }
            },
        );
    }

    /// Double-click or menu "Open": the full flyout, pinned until closed.
    pub fn open_full(self: &Rc<Self>) {
        if self.role != WindowRole::Main {
            return;
        }
        let window = self.window.upgrade();
        let slint_visible = window
            .as_ref()
            .is_some_and(|window| window.window().is_visible());
        #[cfg(target_os = "macos")]
        let native = window
            .as_ref()
            .and_then(|window| crate::macos_flyout::native_presence(window.window()));
        #[cfg(not(target_os = "macos"))]
        let native: Option<bool> = None;
        #[cfg(target_os = "macos")]
        let on_screen = native.map(crate::macos_flyout::NativePresence::on_screen);
        #[cfg(not(target_os = "macos"))]
        let on_screen = native;
        let action = open_action(self.mode.get(), slint_visible, on_screen);
        #[cfg(target_os = "macos")]
        crate::macos_flyout::trace(&format!(
            "main open request mode={:?} slint_visible={slint_visible} native={native:?} action={action:?}",
            self.mode.get()
        ));
        if action == OpenAction::Focus {
            if let Some(window) = window {
                crate::settings_geometry::activate_window(window.window());
            }
            self.clear_timers();
            return;
        }
        // AppKit can order Main out without a close request (application
        // hidden, window left on another Space) while Slint still reports
        // it visible. That window is closed for the user: order it out
        // through Slint so the reopening below takes the hidden-window path
        // and derives its frame from the current status-item anchor.
        #[cfg(target_os = "macos")]
        if slint_visible && let Some(window) = window.as_ref() {
            let _ = window.hide();
            crate::macos_flyout::unhide_application_without_activation();
        }
        self.mode.set(Mode::FullPinned);
        self.clear_timers();
        self.present(true);
    }

    /// Close button: hide to the tray (the application keeps running).
    pub fn close(self: &Rc<Self>) {
        #[cfg(not(target_os = "macos"))]
        self.remember_pinned_position();
        self.mode.set(Mode::Hidden);
        self.clear_timers();
        #[cfg(not(target_os = "macos"))]
        self.stop_poll_timer_if_idle();
        self.animate(false, false);
    }

    /// The window was closed by the system (e.g. Alt+F4).
    pub fn closed_externally(&self) {
        #[cfg(not(target_os = "macos"))]
        self.remember_pinned_position();
        self.mode.set(Mode::Hidden);
        self.clear_timers();
        #[cfg(not(target_os = "macos"))]
        self.stop_poll_timer_if_idle();
        self.generation.set(self.generation.get() + 1);
        self.animation.stop();
        self.hiding.set(false);
        if let Some(window) = self.window.upgrade() {
            self.sync_native_style(&window);
        }
    }

    /// Menu "Refresh". `request` triggers the real refresh and returns whether
    /// a completion will be reported through `refresh_finished`.
    pub fn menu_refresh(self: &Rc<Self>, request: impl FnOnce() -> bool) -> bool {
        let will_complete = request();
        if self.role != WindowRole::Preview
            || self.mode.get() == Mode::FullPinned
            || self
                .main_window
                .as_ref()
                .and_then(slint::Weak::upgrade)
                .is_some_and(|main| main.window().is_visible())
        {
            return will_complete;
        }
        if self.mode.get() == Mode::Hidden || self.hiding.get() {
            self.mode.set(Mode::CompactTemporary);
            self.present(false);
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.hover_since.set(None);
            self.hide_deadline.set(None);
            if will_complete {
                self.refresh_started.set(Some(Instant::now()));
                self.hold_until.set(None);
            } else {
                self.refresh_started.set(None);
                self.hold_until.set(Some(Instant::now() + REFRESH_HOLD));
            }
            self.ensure_poll_timer();
        }
        will_complete
    }

    /// A requested refresh completed: keep the temporary preview 5 more seconds.
    pub fn refresh_finished(&self) {
        #[cfg(not(target_os = "macos"))]
        if self.refresh_started.take().is_some() && self.mode.get() == Mode::CompactTemporary {
            self.hold_until.set(Some(Instant::now() + REFRESH_HOLD));
        }
    }

    fn clear_timers(&self) {
        #[cfg(not(target_os = "macos"))]
        {
            self.hide_deadline.set(None);
            self.hold_until.set(None);
            self.refresh_started.set(None);
        }
    }

    /// Lets the user move the pinned flyout by its header.
    pub fn start_drag(&self) {
        if self.role != WindowRole::Main || self.mode.get() != Mode::FullPinned {
            return;
        }
        if let Some(window) = self.window.upgrade() {
            use slint::winit_030::WinitWindowAccessor;
            window.window().with_winit_window(|native| {
                let _ = native.drag_window();
            });
        }
    }

    /// Called every 50 ms on the UI thread **only** while hovering the tray
    /// icon or while the temporary preview is visible. Stops itself as soon as
    /// neither condition holds (0 Hz idle).
    #[cfg(not(target_os = "macos"))]
    pub fn tick(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            self.stop_poll_timer();
            return;
        };
        self.reinforce_window_style(&window);
        if window.window().is_visible() {
            self.apply_native_corners(&window);
        }
        let now = Instant::now();
        if let Some(since) = self.hover_since.get() {
            match hover_timer_action(
                self.mode.get(),
                self.main_window_is_foreground(),
                self.cursor_over_icon(),
                now.duration_since(since),
            ) {
                HoverTimerAction::Cancel => self.hover_since.set(None),
                HoverTimerAction::Wait => {}
                HoverTimerAction::Dispatch => {
                    self.hover_since.set(None);
                    self.hover();
                }
            }
        }
        if !poll_timer_needed(
            self.hover_since.get().is_some(),
            self.mode.get(),
            self.hiding.get(),
        ) {
            self.stop_poll_timer();
            return;
        }
        if self.mode.get() != Mode::CompactTemporary || self.hiding.get() {
            return;
        }
        if let Some(started) = self.refresh_started.get() {
            if now.duration_since(started) < REFRESH_TIMEOUT {
                return;
            }
            self.refresh_started.set(None);
            self.hold_until.set(Some(now + REFRESH_HOLD));
        }
        if let Some(hold) = self.hold_until.get() {
            // Refresh hold: only interacting with the preview itself cancels it
            // (the cursor resting on the tray icon after the menu does not).
            if self.cursor_over_window() {
                self.hold_until.set(None);
                self.hide_deadline.set(None);
            } else if now >= hold {
                self.hide_now();
            }
            return;
        }
        if self.cursor_inside() {
            self.hide_deadline.set(None);
            return;
        }
        match self.hide_deadline.get() {
            None => self.hide_deadline.set(Some(now + LEAVE_DELAY)),
            Some(deadline) if now >= deadline => self.hide_now(),
            Some(_) => {}
        }
    }

    /// Hides a temporary compact preview (e.g. when the tray context menu
    /// opens). A pinned full flyout is left alone.
    pub fn dismiss_preview(self: &Rc<Self>) {
        if self.role == WindowRole::Preview && self.mode.get() == Mode::CompactTemporary {
            self.hide_now();
        }
    }

    fn hide_now(self: &Rc<Self>) {
        if self.mode.get() != Mode::CompactTemporary {
            return;
        }
        self.mode.set(Mode::Hidden);
        self.clear_timers();
        #[cfg(not(target_os = "macos"))]
        self.stop_poll_timer_if_idle();
        self.animate(false, false);
    }

    /// Debug-only review aid: compact preview that stays until closed by timeout.
    #[cfg(debug_assertions)]
    pub fn preview_compact(self: &Rc<Self>) {
        if self.role != WindowRole::Preview {
            return;
        }
        self.hover();
        #[cfg(not(target_os = "macos"))]
        {
            self.refresh_started.set(Some(Instant::now()));
            self.ensure_poll_timer();
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn remember_pinned_position(&self) {
        if self.mode.get() != Mode::FullPinned {
            return;
        }
        if let Some(window) = self.window.upgrade() {
            if window.window().is_visible() {
                self.pinned_position.set(Some(window.window().position()));
            }
        }
    }

    fn physical_size(window: &MainWindow) -> (i32, i32) {
        Self::logical_size_at(window, window.window().scale_factor())
    }

    fn logical_size_at(window: &MainWindow, scale: f32) -> (i32, i32) {
        (
            (window.get_flyout_width() * scale).round() as i32,
            (window.get_flyout_height() * scale).round() as i32,
        )
    }

    /// Shows this controller's fixed presentation; it never changes role.
    #[cfg(target_os = "macos")]
    fn present(self: &Rc<Self>, activate: bool) {
        use slint::winit_030::{WinitWindowAccessor, winit::dpi::LogicalPosition};

        let Some(window) = self.window.upgrade() else {
            return;
        };
        let compact = compact_presentation(self.role);
        window.set_compact(compact);
        self.animation.stop();
        self.hiding.set(false);
        self.no_activate_writes.set(0);
        if !window.window().is_visible() {
            window
                .window()
                .set_position(slint::PhysicalPosition::new(-32000, -32000));
            let _ = window.show();
        }
        self.apply_native_corners(&window);
        let width = window.get_flyout_width().round() as i32;
        let height = window.get_flyout_height().round() as i32;
        let icon = (self.icon_rect)();
        // Main and the hover preview share one anchor directly below the
        // status item; no space is reserved for a preview that may not be shown.
        let position = crate::macos_flyout::placement(icon, width, height, EDGE_GAP as i32);
        window
            .window()
            .set_size(slint::LogicalSize::new(width as f32, height as f32));
        window.window().with_winit_window(|native| {
            native.set_outer_position(LogicalPosition::new(position.0, position.1));
        });
        self.sync_native_style(&window);
        if activate {
            activate_window(window.window());
        }
        if crate::macos_flyout::trace_enabled() {
            crate::macos_flyout::trace(&format!(
                "flyout presentation role={:?} activate={activate} status_anchor={icon:?} position_logical={position:?} size_logical={width}x{height} native_frame={:?}",
                self.role,
                crate::macos_flyout::native_frame(window.window())
            ));
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn present(self: &Rc<Self>, activate: bool) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let visible = window.window().is_visible() && !self.hiding.get();
        let compact = compact_presentation(self.role);
        window.set_compact(compact);
        // Each presentation gets a fresh write budget for activation style.
        self.no_activate_writes.set(0);
        let scale = window.window().scale_factor();
        let (width, height) = Self::logical_size_at(&window, scale);
        let position = if !compact {
            self.pinned_position
                .get()
                .and_then(|position| restore_position(position, width, height, scale))
                .unwrap_or_else(|| self.anchor(width, height, scale))
        } else {
            self.anchor(width, height, scale)
        };
        self.target.set(Some(Rect {
            x: position.x,
            y: position.y,
            width,
            height,
        }));
        window
            .window()
            .set_size(slint::PhysicalSize::new(width as u32, height as u32));
        self.apply_native_corners(&window);
        if visible {
            // Invalidate any running animation and settle at full opacity.
            self.generation.set(self.generation.get() + 1);
            self.animation.stop();
            set_alpha(&window, 255);
            window.window().set_position(position);
            // The HWND keeps the same role and presentation for its lifetime.
            self.sync_native_style(&window);
            if activate {
                activate_window(window.window());
            }
        } else {
            // Install WS_EX_NOACTIVATE before the first ShowWindow call.
            self.sync_native_style(&window);
            self.animate(true, activate);
        }
    }

    /// Fade + 6 px slide: show 180 ms, hide 150 ms. Respects the Windows
    /// "Animation effects" setting (instant when animations are off).
    fn animate(self: &Rc<Self>, showing: bool, activate: bool) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        #[cfg(target_os = "macos")]
        if !showing && self.role == WindowRole::Preview {
            // winit shows an existing macOS window with makeKeyAndOrderFront.
            // Keep the preview realized off-screen so the next hover only
            // moves it and cannot take the key window from Main Usage.
            window
                .window()
                .set_position(slint::PhysicalPosition::new(-32000, -32000));
            self.hiding.set(false);
            self.sync_native_style(&window);
            return;
        }
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        self.animation.stop();
        let target = self.target.get().map_or_else(
            || {
                let position = window.window().position();
                slint::PhysicalPosition::new(position.x, position.y)
            },
            |rect| slint::PhysicalPosition::new(rect.x, rect.y),
        );
        if !showing && !window.window().is_visible() {
            self.hiding.set(false);
            return;
        }
        if !animations_enabled() {
            self.hiding.set(false);
            if showing {
                window.window().set_position(target);
                let _ = window.show();
                self.reinforce_window_style(&window);
                if activate {
                    activate_window(window.window());
                }
                set_alpha(&window, 255);
                #[cfg(windows)]
                self.schedule_style_verify();
            } else {
                let _ = window.hide();
                self.sync_native_style(&window);
            }
            return;
        }
        let offset = (SLIDE * window.window().scale_factor()).round() as i32;
        let duration = if showing {
            SHOW_DURATION
        } else {
            HIDE_DURATION
        };
        self.hiding.set(!showing);
        if showing {
            set_alpha(&window, 0);
            window
                .window()
                .set_position(slint::PhysicalPosition::new(target.x, target.y + offset));
            let _ = window.show();
            self.reinforce_window_style(&window);
            if activate {
                activate_window(window.window());
            }
            set_alpha(&window, 0);
            self.apply_native_corners(&window);
            #[cfg(windows)]
            self.schedule_style_verify();
        }
        let started = Instant::now();
        let this = Rc::downgrade(self);
        self.animation
            .start(slint::TimerMode::Repeated, FRAME, move || {
                let Some(this) = this.upgrade() else {
                    return;
                };
                if this.generation.get() != generation {
                    return;
                }
                let Some(window) = this.window.upgrade() else {
                    return;
                };
                let t = (started.elapsed().as_secs_f32() / duration.as_secs_f32()).min(1.0);
                let eased = 1.0 - (1.0 - t).powi(3);
                let (opacity, shift) = if showing {
                    (eased, (1.0 - eased) * offset as f32)
                } else {
                    (1.0 - eased, eased * offset as f32)
                };
                set_alpha(&window, (opacity * 255.0).round() as u8);
                window.window().set_position(slint::PhysicalPosition::new(
                    target.x,
                    target.y + shift.round() as i32,
                ));
                if t >= 1.0 {
                    this.animation.stop();
                    if !showing {
                        this.hiding.set(false);
                        let _ = window.hide();
                        window.window().set_position(target);
                        this.sync_native_style(&window);
                    }
                }
            });
    }

    #[cfg(not(target_os = "macos"))]
    fn cursor_inside(&self) -> bool {
        let Some((x, y)) = cursor_position() else {
            return true;
        };
        if (self.icon_rect)().is_some_and(|rect| rect.contains(x, y, 2)) {
            return true;
        }
        self.cursor_over_window()
    }

    #[cfg(not(target_os = "macos"))]
    fn cursor_over_icon(&self) -> bool {
        let Some((x, y)) = cursor_position() else {
            return false;
        };
        (self.icon_rect)().is_some_and(|rect| rect.contains(x, y, 2))
    }

    #[cfg(not(target_os = "macos"))]
    fn cursor_over_window(&self) -> bool {
        let Some((x, y)) = cursor_position() else {
            return false;
        };
        self.target.get().is_some_and(|rect| {
            x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
        })
    }

    /// Position near the tray icon inside the work area of its monitor.
    #[cfg(not(target_os = "macos"))]
    fn anchor(&self, width: i32, height: i32, scale: f32) -> slint::PhysicalPosition {
        let gap = (EDGE_GAP * scale).round() as i32;
        let icon = (self.icon_rect)();
        let (ax, ay) = icon
            .map(|rect| ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2))
            .or_else(cursor_position)
            .unwrap_or((0, 0));
        let Some(work) = work_area_at_scaled(ax, ay, scale) else {
            return slint::PhysicalPosition::new(ax - width / 2, ay - height - gap);
        };
        let clamp_x = |x: i32| x.clamp(work.left + gap, (work.right - width - gap).max(work.left));
        let clamp_y = |y: i32| y.clamp(work.top + gap, (work.bottom - height - gap).max(work.top));
        let (x, y) = if ay >= work.bottom {
            (clamp_x(ax - width / 2), work.bottom - height - gap)
        } else if ay < work.top {
            (clamp_x(ax - width / 2), work.top + gap)
        } else if ax >= work.right {
            (work.right - width - gap, clamp_y(ay - height / 2))
        } else if ax < work.left {
            (work.left + gap, clamp_y(ay - height / 2))
        } else {
            // Icon inside the work area (auto-hide taskbar or overflow area).
            let above = icon.map_or(ay, |rect| rect.top) - height - gap;
            (clamp_x(ax - width / 2), clamp_y(above))
        };
        slint::PhysicalPosition::new(x, y)
    }

    /// Requests antialiased, system-drawn Windows 11 corners and removes the
    /// DWM outline. The Slint surface is opaque and full-bleed (the software
    /// renderer has no per-pixel alpha), so DWM's rounded clip is the only
    /// corner. A GDI window region is avoided: it clips to a jagged binary
    /// pixel boundary.
    fn apply_native_corners(&self, window: &MainWindow) {
        #[cfg(target_os = "macos")]
        if window.get_native_controls() {
            // Framed window: AppKit owns the shape, shadow and traffic lights.
            if let Some(controls) = crate::macos_flyout::configure_native_controls(window) {
                window.set_controls_inset(controls.inset);
                window.set_controls_center_y(controls.center_y);
                window.set_controls_pitch(controls.pitch);
                if controls.style_changed {
                    let (width, height) = Self::physical_size(window);
                    window
                        .window()
                        .set_size(slint::PhysicalSize::new(width as u32, height as u32));
                }
            }
            crate::macos_flyout::apply_main_window_surface(window);
        } else {
            crate::macos_flyout::apply_native_window_corners(window);
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::Graphics::Dwm::{
                DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
                DwmSetWindowAttribute,
            };
            let Some(hwnd) = crate::win32_hwnd(window.window()) else {
                return;
            };
            let (width, height) = Self::physical_size(window);
            let key = (hwnd as isize, width, height);
            if width <= 0 || height <= 0 || self.corner_key.get() == Some(key) {
                return;
            }
            unsafe {
                let preference = DWMWCP_ROUND;
                let result = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                    (&preference as *const i32).cast::<std::ffi::c_void>(),
                    std::mem::size_of::<i32>() as u32,
                );
                if result != 0 {
                    eprintln!(
                        "DWM_CORNER: rounded-corner preference unavailable hr={result:#x}; corners stay square"
                    );
                }
                // No DWM outline (Windows 11 22000+); the DWM shadow stays.
                let border: u32 = DWMWA_COLOR_NONE;
                let result = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_BORDER_COLOR as u32,
                    (&border as *const u32).cast::<std::ffi::c_void>(),
                    std::mem::size_of::<u32>() as u32,
                );
                if result != 0 {
                    eprintln!("DWM_CORNER: border color unavailable hr={result:#x}");
                }
            }
            // Avoid retrying an unsupported DWM attribute on every 50 ms tick.
            self.corner_key.set(Some(key));
        }
        #[cfg(not(windows))]
        let _ = window;
    }
}

/// Moves the flyout into (or out of) the TOPMOST band without activating,
/// moving or resizing it, and without touching the keyboard focus.
#[cfg(windows)]
fn set_topmost(window: &MainWindow, topmost: bool) -> Result<(), String> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE,
        SetWindowPos,
    };
    let hwnd = crate::win32_hwnd(window.window())
        .ok_or_else(|| "no native Win32 window handle".to_string())?;
    let insert_after = if topmost {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    let ok = unsafe {
        SetWindowPos(
            hwnd,
            insert_after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        )
    } != 0;
    if ok {
        Ok(())
    } else {
        Err(format!(
            "SetWindowPos failed with Windows error {}",
            unsafe { GetLastError() }
        ))
    }
}

#[cfg(target_os = "macos")]
fn set_topmost(window: &MainWindow, topmost: bool) -> Result<(), String> {
    use objc2_app_kit::{NSNormalWindowLevel, NSStatusWindowLevel, NSWindowCollectionBehavior};

    let native = crate::macos_flyout::ns_window(window.window())
        .ok_or_else(|| "the AppKit preview view has no NSWindow".to_string())?;
    let wanted_level = if topmost {
        NSStatusWindowLevel
    } else {
        NSNormalWindowLevel
    };
    native.setLevel(wanted_level);
    native.setCollectionBehavior(if topmost {
        NSWindowCollectionBehavior::FullScreenAuxiliary
    } else {
        NSWindowCollectionBehavior::Default
    });
    let actual_level = native.level();
    crate::macos_flyout::trace(&format!(
        "preview native level applied wanted={} actual={} visible={} collection={:?}",
        wanted_level,
        actual_level,
        native.isVisible(),
        native.collectionBehavior()
    ));
    if actual_level == wanted_level {
        Ok(())
    } else {
        Err(format!(
            "NSWindow level remained {actual_level}, expected {wanted_level}"
        ))
    }
}

#[cfg(target_os = "macos")]
fn read_topmost(window: &MainWindow) -> Option<bool> {
    let native = crate::macos_flyout::ns_window(window.window())?;
    Some(native.level() == objc2_app_kit::NSStatusWindowLevel)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn set_topmost(_window: &MainWindow, _topmost: bool) -> Result<(), String> {
    Ok(())
}

/// Sets or clears `WS_EX_NOACTIVATE` (read-modify-write of the extended
/// style, so `WS_EX_LAYERED` set by `set_alpha` is preserved) and verifies it.
#[cfg(windows)]
fn set_no_activate(window: &MainWindow, no_activate: bool) -> Result<(), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, SetWindowLongPtrW, WS_EX_NOACTIVATE,
    };
    let hwnd = crate::win32_hwnd(window.window())
        .ok_or_else(|| "no native Win32 window handle".to_string())?;
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let wanted = if no_activate {
            style | WS_EX_NOACTIVATE
        } else {
            style & !WS_EX_NOACTIVATE
        };
        if wanted != style {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted as isize);
        }
        let applied = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE != 0;
        if applied == no_activate {
            Ok(())
        } else {
            Err("extended style did not change".into())
        }
    }
}

#[cfg(not(windows))]
fn set_no_activate(_window: &MainWindow, _no_activate: bool) -> Result<(), String> {
    Ok(())
}

/// Live `WS_EX_NOACTIVATE` state of the native window, if it exists.
#[cfg(windows)]
fn read_no_activate(window: &MainWindow) -> Option<bool> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, WS_EX_NOACTIVATE,
    };
    let hwnd = crate::win32_hwnd(window.window())?;
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    Some(style & WS_EX_NOACTIVATE != 0)
}

#[cfg(not(windows))]
fn read_no_activate(_window: &MainWindow) -> Option<bool> {
    None
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct WorkArea {
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) right: i32,
    pub(crate) bottom: i32,
}

#[cfg(windows)]
pub(crate) fn work_area_at(x: i32, y: i32) -> Option<WorkArea> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        if monitor.is_null() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
        Some(WorkArea {
            left: info.rcWork.left,
            top: info.rcWork.top,
            right: info.rcWork.right,
            bottom: info.rcWork.bottom,
        })
    }
}

/// Restores a remembered pinned position unchanged while its center remains on
/// a monitor. If that monitor disappeared, the caller falls back to the tray.
#[cfg(not(target_os = "macos"))]
fn restore_position(
    position: slint::PhysicalPosition,
    width: i32,
    height: i32,
    scale: f32,
) -> Option<slint::PhysicalPosition> {
    #[cfg(windows)]
    let _ = scale;
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint};
        let center = POINT {
            x: position.x + width / 2,
            y: position.y + height / 2,
        };
        let center_on_monitor =
            !unsafe { MonitorFromPoint(center, MONITOR_DEFAULTTONULL) }.is_null();
        restore_pinned_position(position, center_on_monitor)
    }
    #[cfg(not(windows))]
    {
        restore_pinned_position(
            position,
            work_area_at_scaled(position.x + width / 2, position.y + height / 2, scale).is_some(),
        )
    }
}

#[cfg(not(target_os = "macos"))]
fn work_area_at_scaled(x: i32, y: i32, _scale: f32) -> Option<WorkArea> {
    work_area_at(x, y)
}

#[cfg(any(not(target_os = "macos"), test))]
fn restore_pinned_position(
    position: slint::PhysicalPosition,
    center_on_monitor: bool,
) -> Option<slint::PhysicalPosition> {
    center_on_monitor.then_some(position)
}

/// Windows "Animation effects" (reduced motion when off).
#[cfg(windows)]
fn animations_enabled() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut enabled: i32 = 1;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut enabled as *mut i32).cast::<std::ffi::c_void>(),
            0,
        )
    };
    ok == 0 || enabled != 0
}

#[cfg(not(windows))]
fn animations_enabled() -> bool {
    false
}

/// Prevents the white native (tool-window) caption from being painted over the
/// frameless flyout on click, drag or focus change. winit keeps
/// `WS_CAPTION | WS_SYSMENU` on undecorated windows (hiding the caption only via
/// `WM_NCCALCSIZE`) and forwards `WM_NCACTIVATE` to `DefWindowProc` unchanged,
/// so Windows still draws the caption, its close button and frame line.
///
/// 1. Remove the caption/system-menu style bits (dragging uses `drag_window`,
///    which does not need a caption). winit may restore them on show/hide, so
///    this runs after the first show and on every tick.
/// 2. Subclass the window: `WM_NCACTIVATE` goes on with `lParam = -1` (activation
///    state still changes, winit still sees it, no non-client repaint),
///    `WM_NCPAINT` is swallowed, and `WM_STYLECHANGING` keeps `WS_EX_TOOLWINDOW`
///    (plus `WS_EX_NOACTIVATE` for the preview) and clears `WS_EX_APPWINDOW` and
///    caption bits synchronously before winit's rewrite takes effect.
fn install_caption_guard(window: &MainWindow, role: WindowRole) {
    #[cfg(windows)]
    if let Some(hwnd) = crate::win32_hwnd(window.window()) {
        guard_popup_hwnd(hwnd, role == WindowRole::Preview);
    }
    #[cfg(not(windows))]
    let _ = (window, role);
}

/// Same guard for any frameless AUM window (tray menu), by handle.
#[cfg(windows)]
pub(crate) fn guard_caption_hwnd(hwnd: windows_sys::Win32::Foundation::HWND) {
    guard_popup_hwnd(hwnd, false);
}

#[cfg(windows)]
fn guard_popup_hwnd(hwnd: windows_sys::Win32::Foundation::HWND, no_activate: bool) {
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetWindowLongPtrW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos,
    };
    let flags = if no_activate {
        STYLE_GUARD_TOOLWINDOW | STYLE_GUARD_NOACTIVATE
    } else {
        STYLE_GUARD_TOOLWINDOW
    };
    unsafe {
        SetWindowSubclass(hwnd, Some(caption_guard_proc), CAPTION_GUARD_ID, flags);
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        if style & CAPTION_STYLE_MASK != 0 {
            SetWindowLongPtrW(hwnd, GWL_STYLE, (style & !CAPTION_STYLE_MASK) as isize);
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

#[cfg(windows)]
const CAPTION_GUARD_ID: usize = 0x4155_4d31; // "AUM1"

#[cfg(windows)]
unsafe extern "system" fn caption_guard_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    message: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
    _id: usize,
    data: usize,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GWL_STYLE, STYLESTRUCT, WM_NCACTIVATE, WM_NCDESTROY, WM_NCPAINT,
        WM_STYLECHANGING,
    };
    match message {
        WM_NCPAINT => 0,
        WM_NCACTIVATE => unsafe { DefSubclassProc(hwnd, message, wparam, -1) },
        WM_STYLECHANGING if lparam != 0 => {
            let selector = wparam as i32;
            if selector == GWL_STYLE || selector == GWL_EXSTYLE {
                let style = unsafe { &mut *(lparam as *mut STYLESTRUCT) };
                style.styleNew = enforce_style_bits(selector == GWL_EXSTYLE, style.styleNew, data);
                return 0;
            }
            unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
        }
        WM_NCDESTROY => {
            unsafe {
                RemoveWindowSubclass(hwnd, Some(caption_guard_proc), CAPTION_GUARD_ID);
            }
            unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
        }
        _ => unsafe { DefSubclassProc(hwnd, message, wparam, lparam) },
    }
}

/// Whole-window opacity through a layered window (used for the fade).
fn set_alpha(window: &MainWindow, alpha: u8) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongPtrW, LWA_ALPHA, SetLayeredWindowAttributes,
            SetWindowLongPtrW, WS_EX_LAYERED,
        };
        let Some(hwnd) = crate::win32_hwnd(window.window()) else {
            return;
        };
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            if style & WS_EX_LAYERED == 0 {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (style | WS_EX_LAYERED) as isize);
            }
            let _ = SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA);
        }
    }
    #[cfg(not(windows))]
    let _ = (window, alpha);
}

#[cfg(test)]
mod tests {
    use super::{
        HOVER_DELAY, HoverAction, HoverTimerAction, MAX_NO_ACTIVATE_WRITES, Mode, NativeStyle,
        OpenAction, StyleAction, WindowRole, compact_presentation, hover_action, hover_decision,
        hover_timer_action, native_style, next_hover_since, no_activate_action, open_action,
        pointer_hover_candidate, restore_pinned_position,
    };
    use std::time::{Duration, Instant};

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_hover_routes_to_preview_even_with_an_open_main() {
        assert_eq!(
            super::macos_hover_decision(WindowRole::Preview, Mode::Hidden),
            Some(HoverAction::ShowCompact)
        );
        assert_eq!(
            super::macos_hover_decision(WindowRole::Preview, Mode::CompactTemporary),
            Some(HoverAction::KeepCompact)
        );
        assert_eq!(
            super::macos_hover_decision(WindowRole::Main, Mode::FullPinned),
            None
        );
    }

    #[test]
    fn poll_timer_runs_only_during_hover_or_visible_compact_preview() {
        use super::poll_timer_needed;

        assert!(!poll_timer_needed(false, Mode::Hidden, false));
        assert!(!poll_timer_needed(false, Mode::FullPinned, false));
        assert!(!poll_timer_needed(false, Mode::CompactTemporary, true));
        assert!(poll_timer_needed(true, Mode::Hidden, false));
        assert!(poll_timer_needed(true, Mode::FullPinned, false));
        assert!(poll_timer_needed(false, Mode::CompactTemporary, false));
    }

    #[test]
    fn style_guard_enforces_toolwindow_and_preview_no_activate_synchronously() {
        use super::{
            CAPTION_STYLE_MASK, EX_APPWINDOW_BIT, EX_NOACTIVATE_BIT, EX_TOOLWINDOW_BIT,
            STYLE_GUARD_NOACTIVATE, STYLE_GUARD_TOOLWINDOW, enforce_style_bits,
        };
        const EX_LAYERED: u32 = 0x0008_0000;

        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                WS_CAPTION, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
                WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
            };
            assert_eq!(
                CAPTION_STYLE_MASK,
                WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX
            );
            assert_eq!(EX_TOOLWINDOW_BIT, WS_EX_TOOLWINDOW);
            assert_eq!(EX_APPWINDOW_BIT, WS_EX_APPWINDOW);
            assert_eq!(EX_NOACTIVATE_BIT, WS_EX_NOACTIVATE);
            assert_eq!(EX_LAYERED, WS_EX_LAYERED);
        }
        // Standard style strips caption/frame bits only.
        assert_eq!(
            enforce_style_bits(false, 0x8000_0000 | CAPTION_STYLE_MASK, 0),
            0x8000_0000
        );
        // Main / TrayMenu: keeps WS_EX_TOOLWINDOW & WS_EX_LAYERED, clears
        // WS_EX_APPWINDOW, never forces WS_EX_NOACTIVATE.
        let main_ex =
            enforce_style_bits(true, EX_LAYERED | EX_APPWINDOW_BIT, STYLE_GUARD_TOOLWINDOW);
        assert_eq!(main_ex, EX_LAYERED | EX_TOOLWINDOW_BIT);
        // Preview: also forces WS_EX_NOACTIVATE.
        let preview_ex = enforce_style_bits(
            true,
            EX_LAYERED | EX_APPWINDOW_BIT,
            STYLE_GUARD_TOOLWINDOW | STYLE_GUARD_NOACTIVATE,
        );
        assert_eq!(
            preview_ex,
            EX_LAYERED | EX_TOOLWINDOW_BIT | EX_NOACTIVATE_BIT
        );
    }

    #[test]
    fn no_activate_is_decided_from_the_live_style() {
        // Matching live style: nothing to write, whatever the budget.
        for writes in [0, MAX_NO_ACTIVATE_WRITES, MAX_NO_ACTIVATE_WRITES + 1] {
            assert_eq!(no_activate_action(true, true, writes), StyleAction::Keep);
            assert_eq!(no_activate_action(false, false, writes), StyleAction::Keep);
        }
        // Live style differs (e.g. winit dropped it after ShowWindow): write,
        // even though AUM's own last write was the wanted value.
        assert_eq!(no_activate_action(false, true, 0), StyleAction::Apply);
        assert_eq!(no_activate_action(true, false, 1), StyleAction::Apply);
        // Budget exhausted: stop instead of writing on every tick.
        assert_eq!(
            no_activate_action(false, true, MAX_NO_ACTIVATE_WRITES),
            StyleAction::GiveUp
        );
    }

    /// Simulates one compact show with winit's post-show and post-hide style
    /// rewrites: the style is restored each time and stays within budget.
    #[test]
    fn winit_style_rewrites_are_repaired_within_the_write_budget() {
        let mut live = false;
        let mut writes = 0;
        let sync =
            |live: &mut bool, writes: &mut u32| match no_activate_action(*live, true, *writes) {
                StyleAction::Apply => {
                    *writes += 1;
                    *live = true;
                }
                StyleAction::Keep => {}
                StyleAction::GiveUp => panic!("budget exhausted in a normal show/hide"),
            };
        sync(&mut live, &mut writes); // present(): before the show
        assert!(live);
        live = false; // winit: ShowWindow + GWL_EXSTYLE rewrite
        sync(&mut live, &mut writes); // post-show sync / tick
        assert!(live);
        sync(&mut live, &mut writes); // later ticks: no further writes
        sync(&mut live, &mut writes);
        live = false; // winit: hide + rewrite
        sync(&mut live, &mut writes);
        assert!(live);
        assert_eq!(writes, 3);
    }

    #[test]
    fn a_style_that_keeps_being_reset_stops_after_the_budget() {
        let mut writes = 0;
        let mut applied = 0;
        for _tick in 0..100 {
            // Something resets the style before every sync.
            match no_activate_action(false, true, writes) {
                StyleAction::Apply => {
                    writes += 1;
                    applied += 1;
                }
                StyleAction::GiveUp => {}
                StyleAction::Keep => unreachable!(),
            }
        }
        assert_eq!(applied, MAX_NO_ACTIVATE_WRITES);
    }

    fn style(topmost: bool, no_activate: bool) -> NativeStyle {
        NativeStyle {
            topmost,
            no_activate,
        }
    }

    #[test]
    fn only_the_visible_compact_preview_is_topmost() {
        #[cfg(windows)]
        {
            // Windows retains TOPMOST while a visible preview is fading out,
            // even after the controller has transitioned its mode to Hidden.
            assert!(native_style(WindowRole::Preview, Mode::Hidden, true).topmost);
            assert!(native_style(WindowRole::Preview, Mode::CompactTemporary, true).topmost);
            assert!(!native_style(WindowRole::Preview, Mode::CompactTemporary, false).topmost);
        }
        #[cfg(target_os = "macos")]
        {
            // The realized, off-screen macOS preview host stays at normal level
            // after its visible compact presentation has ended.
            assert!(!native_style(WindowRole::Preview, Mode::Hidden, true).topmost);
            assert!(native_style(WindowRole::Preview, Mode::CompactTemporary, true).topmost);
            assert!(!native_style(WindowRole::Preview, Mode::CompactTemporary, false).topmost);
        }
        assert!(!native_style(WindowRole::Main, Mode::FullPinned, true).topmost);
        assert!(!native_style(WindowRole::Main, Mode::FullPinned, false).topmost);
    }

    #[test]
    fn compact_preview_never_activates_and_full_flyout_always_can() {
        // Compact: non-activatable before it is shown (style must precede
        // winit's SW_SHOW), while shown, and while fading out.
        assert!(native_style(WindowRole::Preview, Mode::Hidden, false).no_activate);
        assert!(native_style(WindowRole::Preview, Mode::CompactTemporary, true).no_activate);
        assert!(!native_style(WindowRole::Main, Mode::FullPinned, false).no_activate);
        assert!(!native_style(WindowRole::Main, Mode::FullPinned, true).no_activate);
    }

    #[test]
    fn tray_hover_decision_distinguishes_closed_active_and_inactive_full_window() {
        assert_eq!(hover_action(Mode::Hidden, false), HoverAction::ShowCompact);
        assert_eq!(
            hover_action(Mode::Hidden, true),
            HoverAction::KeepFull,
            "an active main window must not get a redundant preview"
        );
        assert_eq!(
            hover_action(Mode::CompactTemporary, false),
            HoverAction::KeepCompact
        );
        assert_eq!(
            hover_action(Mode::CompactTemporary, true),
            HoverAction::KeepCompact
        );
        assert_eq!(hover_action(Mode::FullPinned, true), HoverAction::KeepFull);
        assert_eq!(
            hover_action(Mode::FullPinned, false),
            HoverAction::ShowCompact
        );
    }

    #[test]
    fn pointer_hover_scheduler_dispatches_for_inactive_full_and_cancels_for_active_full() {
        let start = Instant::now();
        assert!(pointer_hover_candidate(Mode::Hidden, false));
        assert!(!pointer_hover_candidate(Mode::Hidden, true));
        assert!(pointer_hover_candidate(Mode::FullPinned, false));
        assert!(!pointer_hover_candidate(Mode::FullPinned, true));
        assert!(!pointer_hover_candidate(Mode::CompactTemporary, false));

        let pending = next_hover_since(None, true, start).expect("candidate starts timer");
        assert_eq!(pending, start);
        assert_eq!(
            next_hover_since(Some(pending), true, start + Duration::from_millis(100)),
            Some(start),
            "repeated pointer events must not restart the hover delay"
        );
        assert_eq!(
            hover_timer_action(
                Mode::FullPinned,
                false,
                true,
                HOVER_DELAY - Duration::from_millis(1)
            ),
            HoverTimerAction::Wait
        );
        assert_eq!(
            hover_timer_action(Mode::FullPinned, false, true, HOVER_DELAY),
            HoverTimerAction::Dispatch
        );
        assert_eq!(
            hover_timer_action(Mode::FullPinned, true, true, HOVER_DELAY),
            HoverTimerAction::Cancel,
            "foreground full window must cancel pending compact dispatch"
        );
        assert_eq!(
            hover_timer_action(Mode::FullPinned, false, false, HOVER_DELAY),
            HoverTimerAction::Cancel,
            "fast pointer departure must cancel pending dispatch"
        );
    }

    #[test]
    fn main_and_preview_lifecycles_are_independent() {
        let main = Mode::FullPinned;
        let mut preview = Mode::Hidden;

        // Hover while the main is active leaves it untouched and suppresses preview.
        assert_eq!(hover_action(preview, true), HoverAction::KeepFull);
        assert_eq!(main, Mode::FullPinned);
        assert_eq!(preview, Mode::Hidden);

        // Background hover changes only the reusable preview's lifecycle.
        assert_eq!(hover_action(preview, false), HoverAction::ShowCompact);
        preview = Mode::CompactTemporary;
        assert_eq!(preview, Mode::CompactTemporary);
        assert_eq!(main, Mode::FullPinned);
        assert!(!native_style(WindowRole::Main, Mode::FullPinned, true).topmost);
        assert!(native_style(WindowRole::Preview, Mode::CompactTemporary, true).topmost);
        assert!(native_style(WindowRole::Preview, Mode::CompactTemporary, true).no_activate);

        // Dismissal hides only the preview; main remains visible and pinned.
        preview = Mode::Hidden;
        assert_eq!(main, Mode::FullPinned);
        assert_eq!(preview, Mode::Hidden);

        // Explicit Open reuses/activates the existing main state.
        assert_eq!(main, Mode::FullPinned);
        assert!(!native_style(WindowRole::Main, Mode::FullPinned, true).topmost);
    }

    #[test]
    fn tray_hover_is_owned_only_by_the_preview_controller() {
        assert!(!compact_presentation(WindowRole::Main));
        assert!(compact_presentation(WindowRole::Preview));
        assert_eq!(
            hover_decision(WindowRole::Main, Mode::FullPinned, false),
            None,
            "tray hover must never dispatch a presentation change to main"
        );
        assert_eq!(
            hover_decision(WindowRole::Preview, Mode::Hidden, false),
            Some(HoverAction::ShowCompact)
        );
        assert_eq!(
            hover_decision(WindowRole::Preview, Mode::Hidden, true),
            Some(HoverAction::KeepFull),
            "active main suppresses a redundant compact preview"
        );
    }

    #[test]
    fn native_styles_are_fixed_by_independent_window_role() {
        // Each HWND keeps one role for its entire lifetime, including show,
        // fade, dismissal, hide and reopen.
        #[cfg(windows)]
        let hidden_visible_preview = style(true, true);
        #[cfg(not(windows))]
        let hidden_visible_preview = style(false, true);
        let steps = [
            ((WindowRole::Main, Mode::Hidden, false), style(false, false)),
            (
                (WindowRole::Main, Mode::FullPinned, true),
                style(false, false),
            ),
            (
                (WindowRole::Preview, Mode::Hidden, true),
                hidden_visible_preview,
            ),
            (
                (WindowRole::Preview, Mode::Hidden, false),
                style(false, true),
            ),
            (
                (WindowRole::Preview, Mode::CompactTemporary, true),
                style(true, true),
            ),
        ];
        for ((role, mode, visible), expected) in steps {
            assert_eq!(
                native_style(role, mode, visible),
                expected,
                "{role:?} mode={mode:?} visible={visible}"
            );
        }
    }

    /// M6.7 owner QA: Slint still reports Main shown after AppKit ordered it
    /// out without a close request (application hidden, another Space).
    /// Open must then reposition from the anchor instead of only focusing
    /// the window at its last dragged frame.
    #[test]
    fn open_focuses_only_a_window_that_is_natively_on_screen() {
        assert_eq!(
            open_action(Mode::FullPinned, true, Some(true)),
            OpenAction::Focus,
            "a visible Main keeps its dragged position"
        );
        assert_eq!(
            open_action(Mode::FullPinned, true, Some(false)),
            OpenAction::Present,
            "AppKit hid Main: reopen from the current anchor"
        );
        assert_eq!(
            open_action(Mode::FullPinned, false, Some(false)),
            OpenAction::Present
        );
        assert_eq!(open_action(Mode::Hidden, false, None), OpenAction::Present);
        assert_eq!(
            open_action(Mode::Hidden, true, Some(true)),
            OpenAction::Present
        );
        // Platforms without a separate native visibility keep Slint's view.
        assert_eq!(open_action(Mode::FullPinned, true, None), OpenAction::Focus);
    }

    #[test]
    fn saved_position_is_preserved_while_its_monitor_exists() {
        let saved = slint::PhysicalPosition::new(2, 3);
        assert_eq!(
            restore_pinned_position(saved, true),
            Some(saved),
            "a pinned position on a connected monitor must not be clamped or re-anchored"
        );
        assert_eq!(
            restore_pinned_position(saved, false),
            None,
            "when the monitor containing the saved center disappears, use the tray anchor"
        );
    }
}
