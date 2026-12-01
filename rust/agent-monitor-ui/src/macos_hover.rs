//! Event-driven macOS hover timing around the shared Flyout state machine.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, Timer, TimerMode};

use crate::MainWindow;
use crate::flyout::Flyout;

const HOVER_DELAY: Duration = Duration::from_millis(400);
const LEAVE_DELAY: Duration = Duration::from_secs(2);
const REFRESH_HOLD: Duration = Duration::from_secs(5);
const REFRESH_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoverTimer {
    Enter,
    Leave,
    RefreshHold,
    RefreshTimeout,
}

fn timer_delay(timer: HoverTimer) -> Duration {
    match timer {
        HoverTimer::Enter => HOVER_DELAY,
        HoverTimer::Leave => LEAVE_DELAY,
        HoverTimer::RefreshHold => REFRESH_HOLD,
        HoverTimer::RefreshTimeout => REFRESH_TIMEOUT,
    }
}

#[cfg(test)]
fn timer_deadline(start: Duration, timer: HoverTimer) -> Duration {
    start + timer_delay(timer)
}

#[cfg(test)]
fn timer_is_due(now: Duration, deadline: Duration) -> bool {
    now >= deadline
}

pub struct MacosHover {
    preview: Rc<Flyout>,
    main: slint::Weak<MainWindow>,
    refresh_preview: Rc<dyn Fn()>,
    icon_hovered: Cell<bool>,
    preview_hovered: Cell<bool>,
    preview_interacted_during_refresh: Cell<bool>,
    refresh_pending: Cell<bool>,
    menu_open: Cell<bool>,
    show_timer: Timer,
    hide_timer: Timer,
    refresh_timer: Timer,
    hold_timer: Timer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuCloseAction {
    ResumeHover,
    WaitForLeave,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct HoverFlags {
    icon_hovered: bool,
    preview_hovered: bool,
    preview_interacted_during_refresh: bool,
    refresh_pending: bool,
    menu_open: bool,
}

impl HoverFlags {
    fn should_show(self, main_active: bool) -> bool {
        self.icon_hovered && !self.menu_open && !main_active
    }

    fn should_schedule_leave(self) -> bool {
        !self.menu_open && !self.icon_hovered && !self.preview_hovered && !self.refresh_pending
    }

    fn should_dismiss_after_leave(self) -> bool {
        self.should_schedule_leave()
    }

    fn should_dismiss_after_hold(self) -> bool {
        !self.icon_hovered && !self.preview_hovered
    }

    fn opened_menu(mut self) -> Self {
        self.menu_open = true;
        self.icon_hovered = false;
        self.preview_hovered = false;
        self.preview_interacted_during_refresh = false;
        self.refresh_pending = false;
        self
    }

    fn closed_menu(mut self, pointer_over_status_item: bool) -> (Self, MenuCloseAction) {
        self.menu_open = false;
        self.icon_hovered = pointer_over_status_item;
        let action = if pointer_over_status_item {
            MenuCloseAction::ResumeHover
        } else {
            MenuCloseAction::WaitForLeave
        };
        (self, action)
    }

    fn finish_refresh_timeout(&mut self) -> bool {
        std::mem::replace(&mut self.refresh_pending, false)
    }
}

impl MacosHover {
    fn flags(&self) -> HoverFlags {
        HoverFlags {
            icon_hovered: self.icon_hovered.get(),
            preview_hovered: self.preview_hovered.get(),
            preview_interacted_during_refresh: self.preview_interacted_during_refresh.get(),
            refresh_pending: self.refresh_pending.get(),
            menu_open: self.menu_open.get(),
        }
    }

    fn set_flags(&self, flags: HoverFlags) {
        self.icon_hovered.set(flags.icon_hovered);
        self.preview_hovered.set(flags.preview_hovered);
        self.preview_interacted_during_refresh
            .set(flags.preview_interacted_during_refresh);
        self.refresh_pending.set(flags.refresh_pending);
        self.menu_open.set(flags.menu_open);
    }

    pub fn new(
        preview: Rc<Flyout>,
        main: &MainWindow,
        refresh_preview: impl Fn() + 'static,
    ) -> Rc<Self> {
        Rc::new(Self {
            preview,
            main: main.as_weak(),
            refresh_preview: Rc::new(refresh_preview),
            icon_hovered: Cell::new(false),
            preview_hovered: Cell::new(false),
            preview_interacted_during_refresh: Cell::new(false),
            refresh_pending: Cell::new(false),
            menu_open: Cell::new(false),
            show_timer: Timer::default(),
            hide_timer: Timer::default(),
            refresh_timer: Timer::default(),
            hold_timer: Timer::default(),
        })
    }

    pub fn icon_entered(self: &Rc<Self>) {
        self.icon_hovered.set(true);
        self.hide_timer.stop();
        self.hold_timer.stop();
        self.schedule_show();
    }

    /// Re-evaluate the hover after the main window loses focus. AppKit does
    /// not send a second mouse-enter event when the pointer remains over the
    /// status item while the foreground window changes.
    pub fn main_became_inactive(self: &Rc<Self>) {
        trace_hover(&format!(
            "main window became inactive; icon_hovered={} menu_open={}",
            self.icon_hovered.get(),
            self.menu_open.get()
        ));
        if self.icon_hovered.get() && !self.menu_open.get() {
            self.schedule_show();
        }
    }

    fn schedule_show(self: &Rc<Self>) {
        if self.menu_open.get() {
            return;
        }
        trace_hover("scheduled 400 ms hover timer");
        let weak = Rc::downgrade(self);
        self.show_timer
            .start(TimerMode::SingleShot, timer_delay(HoverTimer::Enter), move || {
                let Some(this) = weak.upgrade() else { return };
                let icon_hovered = this.icon_hovered.get();
                let menu_open = this.menu_open.get();
                let main_active = this.main_is_active();
                if this.flags().should_show(main_active) {
                    trace_hover("hover delay elapsed; showing preview");
                    (this.refresh_preview)();
                    this.preview.hover();
                } else {
                    trace_hover(&format!(
                        "hover delay elapsed; suppressed icon_hovered={icon_hovered} menu_open={menu_open} main_active={main_active}"
                    ));
                }
            });
    }

    pub fn icon_exited(self: &Rc<Self>) {
        trace_hover("status item pointer exited");
        self.icon_hovered.set(false);
        self.show_timer.stop();
        self.schedule_leave();
    }

    pub fn preview_entered(&self) {
        trace_hover("preview pointer entered");
        self.preview_hovered.set(true);
        if self.refresh_pending.get() {
            self.preview_interacted_during_refresh.set(true);
        }
        self.hide_timer.stop();
        self.hold_timer.stop();
    }

    pub fn preview_exited(self: &Rc<Self>) {
        trace_hover("preview pointer exited");
        self.preview_hovered.set(false);
        self.schedule_leave();
    }

    pub fn menu_opened(&self) {
        trace_hover("menu opened; preview dismissed");
        self.set_flags(self.flags().opened_menu());
        self.show_timer.stop();
        self.hide_timer.stop();
        self.refresh_timer.stop();
        self.hold_timer.stop();
        self.preview.dismiss_preview();
    }

    pub fn menu_closed(self: &Rc<Self>, pointer_over_icon: bool) {
        trace_hover(&format!(
            "menu closed pointer_over_status_item={pointer_over_icon}"
        ));
        let (flags, action) = self.flags().closed_menu(pointer_over_icon);
        self.set_flags(flags);
        self.show_timer.stop();
        self.hide_timer.stop();
        self.hold_timer.stop();
        match action {
            MenuCloseAction::ResumeHover => self.icon_entered(),
            MenuCloseAction::WaitForLeave => self.schedule_leave(),
        }
    }

    pub fn open_full(&self) {
        self.menu_open.set(false);
        self.icon_hovered.set(false);
        self.preview_hovered.set(false);
        self.show_timer.stop();
        self.hide_timer.stop();
        self.refresh_timer.stop();
        self.hold_timer.stop();
        self.refresh_pending.set(false);
        self.preview_interacted_during_refresh.set(false);
        self.preview.dismiss_preview();
    }

    pub fn refresh(self: &Rc<Self>, request: impl FnOnce() -> bool) {
        let will_complete = self.preview.menu_refresh(request);
        let main_visible = self
            .main
            .upgrade()
            .is_some_and(|window| window.window().is_visible());
        if main_visible {
            return;
        }
        self.refresh_pending.set(will_complete);
        self.preview_interacted_during_refresh.set(false);
        self.hide_timer.stop();
        let weak = Rc::downgrade(self);
        if will_complete {
            self.refresh_timer.start(
                TimerMode::SingleShot,
                timer_delay(HoverTimer::RefreshTimeout),
                move || {
                    if let Some(this) = weak.upgrade() {
                        if this.flags().refresh_pending {
                            let mut flags = this.flags();
                            flags.finish_refresh_timeout();
                            this.set_flags(flags);
                            this.preview.refresh_finished();
                            this.after_refresh();
                        }
                    }
                },
            );
        } else {
            self.start_refresh_hold();
        }
    }

    pub fn refresh_finished(self: &Rc<Self>) {
        if !self.refresh_pending.replace(false) {
            return;
        }
        self.refresh_timer.stop();
        self.preview.refresh_finished();
        self.after_refresh();
    }

    pub fn close_preview(&self) {
        self.icon_hovered.set(false);
        self.preview_hovered.set(false);
        self.show_timer.stop();
        self.hide_timer.stop();
        self.refresh_timer.stop();
        self.hold_timer.stop();
        self.refresh_pending.set(false);
        self.preview_interacted_during_refresh.set(false);
        self.preview.close();
    }

    fn after_refresh(self: &Rc<Self>) {
        if self.preview_interacted_during_refresh.replace(false) {
            self.schedule_leave();
        } else {
            self.start_refresh_hold();
        }
    }

    fn start_refresh_hold(self: &Rc<Self>) {
        if self.preview_hovered.get() || self.icon_hovered.get() {
            return;
        }
        let weak = Rc::downgrade(self);
        self.hold_timer.start(
            TimerMode::SingleShot,
            timer_delay(HoverTimer::RefreshHold),
            move || {
                if let Some(this) = weak.upgrade() {
                    if this.flags().should_dismiss_after_hold() {
                        this.preview.dismiss_preview();
                    }
                }
            },
        );
    }

    fn schedule_leave(self: &Rc<Self>) {
        if !self.flags().should_schedule_leave() {
            return;
        }
        self.show_timer.stop();
        self.hold_timer.stop();
        let weak = Rc::downgrade(self);
        trace_hover("scheduled 2 s leave timer");
        self.hide_timer.start(
            TimerMode::SingleShot,
            timer_delay(HoverTimer::Leave),
            move || {
                if let Some(this) = weak.upgrade() {
                    if this.flags().should_dismiss_after_leave() {
                        trace_hover("leave timer elapsed; dismissing preview");
                        this.preview.dismiss_preview();
                    }
                }
            },
        );
    }
}

impl MacosHover {
    fn main_is_active(&self) -> bool {
        self.main
            .upgrade()
            .is_some_and(|_| self.preview.main_is_foreground())
    }
}

fn trace_hover(event: &str) {
    crate::macos_flyout::trace(event);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_parity_delays_remain_explicit() {
        assert_eq!(HOVER_DELAY, Duration::from_millis(400));
        assert_eq!(LEAVE_DELAY, Duration::from_secs(2));
        assert_eq!(REFRESH_HOLD, Duration::from_secs(5));
        assert_eq!(REFRESH_TIMEOUT, Duration::from_secs(60));
        assert_eq!(timer_delay(HoverTimer::Enter), Duration::from_millis(400));
        assert_eq!(timer_delay(HoverTimer::Leave), Duration::from_secs(2));
        assert_eq!(timer_delay(HoverTimer::RefreshHold), Duration::from_secs(5));
        assert_eq!(
            timer_delay(HoverTimer::RefreshTimeout),
            Duration::from_secs(60)
        );
    }

    #[test]
    fn manual_timeline_shows_after_400_ms_unless_suppressed() {
        let deadline = timer_deadline(Duration::ZERO, HoverTimer::Enter);
        assert!(!timer_is_due(Duration::from_millis(399), deadline));
        assert!(timer_is_due(Duration::from_millis(400), deadline));

        let hovering = HoverFlags {
            icon_hovered: true,
            ..HoverFlags::default()
        };
        assert!(hovering.should_show(false));
        assert!(
            !hovering.should_show(true),
            "foreground main window suppresses hover"
        );
        assert!(
            !hovering.opened_menu().should_show(false),
            "an open context menu suppresses a stale show callback"
        );
    }

    #[test]
    fn manual_timeline_leaves_after_two_seconds_and_cancels_stale_dismissals() {
        let deadline = timer_deadline(Duration::ZERO, HoverTimer::Leave);
        assert!(!timer_is_due(Duration::from_millis(1999), deadline));
        assert!(timer_is_due(Duration::from_secs(2), deadline));

        let outside = HoverFlags::default();
        assert!(outside.should_schedule_leave());
        assert!(outside.should_dismiss_after_leave());
        let reentered = HoverFlags {
            icon_hovered: true,
            ..outside
        };
        assert!(!reentered.should_dismiss_after_leave());
        assert!(!outside.opened_menu().should_dismiss_after_leave());
        assert!(
            !HoverFlags {
                refresh_pending: true,
                ..outside
            }
            .should_schedule_leave()
        );
    }

    #[test]
    fn refresh_hold_and_timeout_preserve_interaction_and_pending_state() {
        let hold_deadline = timer_deadline(Duration::ZERO, HoverTimer::RefreshHold);
        assert!(!timer_is_due(Duration::from_secs(4), hold_deadline));
        assert!(timer_is_due(Duration::from_secs(5), hold_deadline));
        let timeout_deadline = timer_deadline(Duration::ZERO, HoverTimer::RefreshTimeout);
        assert!(!timer_is_due(Duration::from_secs(59), timeout_deadline));
        assert!(timer_is_due(Duration::from_secs(60), timeout_deadline));

        let mut pending = HoverFlags {
            refresh_pending: true,
            ..HoverFlags::default()
        };
        assert!(!pending.should_dismiss_after_leave());
        assert!(pending.finish_refresh_timeout());
        assert!(
            !pending.finish_refresh_timeout(),
            "stale timeout is ignored"
        );
        assert!(pending.should_dismiss_after_hold());
        pending.preview_hovered = true;
        assert!(
            !pending.should_dismiss_after_hold(),
            "preview interaction cancels hold"
        );
    }

    #[test]
    fn menu_open_and_dismissal_reconcile_pointer_and_cancel_stale_callbacks() {
        let before_menu = HoverFlags {
            icon_hovered: true,
            preview_hovered: true,
            preview_interacted_during_refresh: true,
            refresh_pending: true,
            menu_open: false,
        };
        let menu = before_menu.opened_menu();
        assert!(menu.menu_open);
        assert!(!menu.icon_hovered);
        assert!(!menu.preview_hovered);
        assert!(!menu.refresh_pending);
        assert!(!menu.preview_interacted_during_refresh);
        assert!(!menu.should_show(false));
        assert!(!menu.should_dismiss_after_leave());

        let (over_icon, action) = menu.closed_menu(true);
        assert_eq!(action, MenuCloseAction::ResumeHover);
        assert!(over_icon.should_show(false));
        assert!(!over_icon.should_dismiss_after_leave());

        let (away, action) = menu.closed_menu(false);
        assert_eq!(action, MenuCloseAction::WaitForLeave);
        assert!(away.should_schedule_leave());
        assert!(!away.should_show(false));
    }
}
