//! Native macOS status item and context menu. All methods are main-thread only.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{AnyThread, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventMask,
    NSEventModifierFlags, NSImage, NSImageRep, NSMenu, NSMenuItem, NSStatusBar, NSStatusBarButton,
    NSStatusItem, NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_foundation::{MainThreadMarker, NSData, NSPoint, NSRect, NSSize, NSString};
use slint::ComponentHandle;

use crate::adapter::UiSnapshot;
use crate::localization::Locale;
use crate::settings::AppSettings;
use crate::tray::{self, IconRect, QuotaValue};

const DOUBLE_CLICK_COUNT: isize = 2;
const MENU_CLICK_EVENT_MASK: NSEventMask =
    NSEventMask::LeftMouseDown.union(NSEventMask::RightMouseUp);

#[derive(Clone)]
pub struct MenuActions {
    pub open: Rc<dyn Fn()>,
    pub refresh: Rc<dyn Fn()>,
    pub settings: Rc<dyn Fn()>,
    /// The pending-update item: opens Settings, About.
    pub update: Rc<dyn Fn()>,
    pub quit: Rc<dyn Fn()>,
    pub icon_entered: Rc<dyn Fn()>,
    pub icon_exited: Rc<dyn Fn()>,
    pub preview_entered: Rc<dyn Fn()>,
    pub preview_exited: Rc<dyn Fn()>,
    pub menu_opened: Rc<dyn Fn()>,
    pub menu_closed: Rc<dyn Fn(bool)>,
}

struct ActionIvars {
    actions: MenuActions,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AUMMenuBarActionTarget"]
    #[ivars = ActionIvars]
    struct MenuActionTarget;

    impl MenuActionTarget {
        #[unsafe(method(open:))]
        fn open(&self, _sender: &AnyObject) {
            trace_menu_event("Open menu action dispatched");
            (self.ivars().actions.open)();
        }

        #[unsafe(method(refresh:))]
        fn refresh(&self, _sender: &AnyObject) {
            trace_menu_event("Refresh limits action dispatched");
            (self.ivars().actions.refresh)();
        }

        #[unsafe(method(settings:))]
        fn settings(&self, _sender: &AnyObject) {
            trace_menu_event("Settings action dispatched");
            (self.ivars().actions.settings)();
        }

        #[unsafe(method(update:))]
        fn update(&self, _sender: &AnyObject) {
            trace_menu_event("Update item action dispatched");
            (self.ivars().actions.update)();
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: &AnyObject) {
            trace_menu_event("Exit action dispatched");
            (self.ivars().actions.quit)();
        }
    }

    unsafe impl NSObjectProtocol for MenuActionTarget {}
);

struct HoverIvars {
    entered: Rc<dyn Fn(NSPoint)>,
    exited: Rc<dyn Fn(NSPoint)>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AUMMenuBarHoverTarget"]
    #[ivars = HoverIvars]
    struct HoverTarget;

    impl HoverTarget {
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &AnyObject) {
            let event_location: NSPoint = unsafe { msg_send![event, locationInWindow] };
            (self.ivars().entered)(event_location);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, event: &AnyObject) {
            let event_location: NSPoint = unsafe { msg_send![event, locationInWindow] };
            (self.ivars().exited)(event_location);
        }
    }

    unsafe impl NSObjectProtocol for HoverTarget {}
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IconKey {
    values: [QuotaValue; 2],
}

pub struct MacosMenuBar {
    status_bar: Retained<NSStatusBar>,
    status_item: Retained<NSStatusItem>,
    button: Retained<NSStatusBarButton>,
    context_menu: Retained<NSMenu>,
    menu_items: [Retained<NSMenuItem>; 4],
    /// "Update available" item, hidden until an update waits (F9.3).
    update_item: Retained<NSMenuItem>,
    update_version: RefCell<Option<String>>,
    action_target: Retained<MenuActionTarget>,
    _hover_target: Retained<HoverTarget>,
    _preview_hover_target: Retained<HoverTarget>,
    icon_tracking: Retained<NSTrackingArea>,
    icon_tracking_view: Retained<NSView>,
    preview_tracking: RefCell<Option<Retained<NSTrackingArea>>>,
    preview_view: RefCell<Option<Retained<NSView>>>,
    event_monitors: Vec<Retained<AnyObject>>,
    last_icon_key: Cell<Option<IconKey>>,
    last_render_error_key: Cell<Option<IconKey>>,
    mtm: MainThreadMarker,
}

struct StatusItemGuard {
    status_bar: Retained<NSStatusBar>,
    status_item: Retained<NSStatusItem>,
    armed: bool,
}

impl Drop for StatusItemGuard {
    fn drop(&mut self) {
        if self.armed {
            self.status_bar.removeStatusItem(&self.status_item);
        }
    }
}

thread_local! {
    static MENU_BAR: RefCell<Option<Weak<MacosMenuBar>>> = const { RefCell::new(None) };
}

impl MacosMenuBar {
    pub fn new(
        mtm: MainThreadMarker,
        actions: MenuActions,
        locale: Locale,
    ) -> Result<Rc<Self>, String> {
        let status_bar = NSStatusBar::systemStatusBar();
        let status_item = status_bar.statusItemWithLength(16.0);
        let mut status_item_guard = StatusItemGuard {
            status_bar: status_bar.clone(),
            status_item: status_item.clone(),
            armed: true,
        };
        status_item.setVisible(true);
        let button = status_item
            .button(mtm)
            .ok_or_else(|| "AppKit did not create an NSStatusBarButton".to_string())?;
        let label = NSString::from_str("Agent Usage Monitor");
        button.setToolTip(None);
        button.setAccessibilityLabel(Some(&label));
        let action_target = MenuActionTarget::alloc(mtm).set_ivars(ActionIvars { actions });
        let action_target: Retained<MenuActionTarget> =
            unsafe { msg_send![super(action_target), init] };
        let context_menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(""));
        let labels = tray::menu_labels(locale);
        let menu_items = [
            menu_item(mtm, labels[0], sel!(open:), &action_target),
            menu_item(mtm, labels[1], sel!(refresh:), &action_target),
            menu_item(mtm, labels[2], sel!(settings:), &action_target),
            menu_item(mtm, labels[3], sel!(quit:), &action_target),
        ];
        menu_items[3].setKeyEquivalent(&NSString::from_str("q"));
        menu_items[3].setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
        for item in &menu_items {
            context_menu.addItem(item);
        }
        let update_item = menu_item(mtm, "", sel!(update:), &action_target);
        update_item.setHidden(true);
        // Between Settings and Quit.
        context_menu.insertItem_atIndex(&update_item, 3);
        // The native button's bounds omit AppKit's horizontal host padding.
        // We therefore classify mouse-down events against the complete host
        // content view instead of attaching a recognizer only to the 16 pt art.

        let status_host_view = button
            .window()
            .and_then(|window| window.contentView())
            .ok_or_else(|| "AppKit status item has no host content view".to_string())?;

        let icon_enter_action = action_target.ivars().actions.icon_entered.clone();
        let icon_enter_button = button.clone();
        let icon_enter = Rc::new(move |event_location: NSPoint| {
            trace_button_pointer(
                "status-item mouseEntered dispatch",
                &icon_enter_button,
                event_location,
            );
            icon_enter_action();
        });
        let icon_exit_action = action_target.ivars().actions.icon_exited.clone();
        let icon_exit_button = button.clone();
        let icon_exit = Rc::new(move |event_location: NSPoint| {
            trace_button_pointer(
                "status-item mouseExited dispatch",
                &icon_exit_button,
                event_location,
            );
            icon_exit_action();
        });
        let hover_target = HoverTarget::alloc(mtm).set_ivars(HoverIvars {
            entered: icon_enter,
            exited: icon_exit,
        });
        let hover_target: Retained<HoverTarget> = unsafe { msg_send![super(hover_target), init] };
        let icon_tracking = tracking_area(status_host_view.as_ref(), hover_target.as_ref(), true)?;

        let preview_enter_action = action_target.ivars().actions.preview_entered.clone();
        let preview_enter = Rc::new(move |_event_location: NSPoint| preview_enter_action());
        let preview_exit_action = action_target.ivars().actions.preview_exited.clone();
        let preview_exit = Rc::new(move |_event_location: NSPoint| preview_exit_action());
        let preview_hover_target = HoverTarget::alloc(mtm).set_ivars(HoverIvars {
            entered: preview_enter,
            exited: preview_exit,
        });
        let preview_hover_target: Retained<HoverTarget> =
            unsafe { msg_send![super(preview_hover_target), init] };
        // Accessory applications do not reliably receive the normal app-menu
        // Cmd+Q route. A local, event-driven monitor dispatches Command-Q
        // through the same graceful Slint shutdown callback. Shift/Option
        // filtering applies only to Cmd+W, which closes the active window.
        let quit = action_target.ivars().actions.quit.clone();
        let key_block = block2::RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| {
            let event_ref = unsafe { event.as_ref() };
            let modifiers = event_ref.modifierFlags();
            let command_q = command_q_shortcut(modifiers);
            let command_w = command_w_shortcut(modifiers);
            let characters = event_ref
                .charactersIgnoringModifiers()
                .map(|characters| characters.to_string());
            let key_code = event_ref.keyCode();
            let is_q = shortcut_key_matches(characters.as_deref(), key_code, 'q', KEY_CODE_Q);
            let is_w = shortcut_key_matches(characters.as_deref(), key_code, 'w', KEY_CODE_W);
            if command_q && is_q {
                trace_menu_event("Command-Q");
                quit();
                std::ptr::null_mut()
            } else if command_w && is_w && close_key_window(event_ref) {
                trace_menu_event("Command-W");
                std::ptr::null_mut()
            } else {
                event.as_ptr()
            }
        });
        let key_monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &key_block)
        };

        let context_menu_for_monitor = context_menu.clone();
        let button_for_monitor = button.clone();
        let open = action_target.ivars().actions.open.clone();
        let host_view_for_monitor = status_host_view.clone();
        let menu_opened = action_target.ivars().actions.menu_opened.clone();
        let menu_closed = action_target.ivars().actions.menu_closed.clone();
        let click_dispatch_state = Rc::new(RefCell::new(NativeClickDispatchState::default()));
        let click_dispatch_for_monitor = click_dispatch_state.clone();
        let menu_monitor = block2::RcBlock::new(move |event: std::ptr::NonNull<NSEvent>| {
            let event_ref = unsafe { event.as_ref() };
            let native_event = match event_ref.r#type() {
                objc2_app_kit::NSEventType::LeftMouseDown => NativeMouseEvent::LeftMouseDown,
                objc2_app_kit::NSEventType::LeftMouseUp => NativeMouseEvent::LeftMouseUp,
                objc2_app_kit::NSEventType::RightMouseUp => NativeMouseEvent::RightMouseUp,
                _ => return event.as_ptr(),
            };
            let number = event_ref.buttonNumber();
            let control = event_ref
                .modifierFlags()
                .contains(NSEventModifierFlags::Control);
            let hit_button =
                event_hits_status_host(event_ref, &button_for_monitor, &host_view_for_monitor, mtm);
            let event_number = event_ref.eventNumber();
            let dispatch = click_dispatch_for_monitor.borrow_mut().classify(
                native_event,
                number,
                control,
                event_ref.clickCount(),
                hit_button,
                event_number,
            );
            trace_native_mouse(event_ref, &button_for_monitor, mtm, hit_button, dispatch);
            match dispatch.action {
                Some(NativeClickAction::ContextMenu) => {
                    trace_menu_event(if native_event == NativeMouseEvent::RightMouseUp {
                        "right-click"
                    } else {
                        "control-click"
                    });
                    trace_menu_event("context-menu presentation attempted");
                    menu_opened();
                    NSMenu::popUpContextMenu_withEvent_forView(
                        &context_menu_for_monitor,
                        event_ref,
                        &*button_for_monitor,
                    );
                    trace_menu_event("context-menu presentation returned");
                    let pointer = NSEvent::mouseLocation();
                    let pointer_over_icon = crate::macos_flyout::pointer_inside_status_item(
                        &button_for_monitor,
                        pointer,
                    );
                    trace_menu_event(&format!(
                        "context menu closed pointer_screen=({:.1},{:.1}) pointer_over_status_item={pointer_over_icon}",
                        pointer.x, pointer.y
                    ));
                    menu_closed(pointer_over_icon);
                    click_dispatch_for_monitor
                        .borrow_mut()
                        .context_menu_closed();
                    std::ptr::null_mut()
                }
                Some(NativeClickAction::Open) => {
                    trace_menu_event("double-click action dispatched");
                    open();
                    std::ptr::null_mut()
                }
                None if dispatch.consume => {
                    trace_menu_event("duplicate native click event consumed");
                    std::ptr::null_mut()
                }
                None => event.as_ptr(),
            }
        });
        let menu_monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                MENU_CLICK_EVENT_MASK,
                &menu_monitor,
            )
        };

        let manager = Rc::new(Self {
            status_bar,
            status_item,
            button,
            context_menu,
            menu_items,
            update_item,
            update_version: RefCell::new(None),
            action_target,
            _hover_target: hover_target,
            _preview_hover_target: preview_hover_target,
            icon_tracking,
            icon_tracking_view: status_host_view,
            preview_tracking: RefCell::new(None),
            preview_view: RefCell::new(None),
            event_monitors: key_monitor.into_iter().chain(menu_monitor).collect(),
            last_icon_key: Cell::new(None),
            last_render_error_key: Cell::new(None),
            mtm,
        });
        status_item_guard.armed = false;
        MENU_BAR.with(|slot| *slot.borrow_mut() = Some(Rc::downgrade(&manager)));
        Ok(manager)
    }

    /// Attach hover-exit tracking after Slint has completed its first native
    /// event-loop turn. Winit does not expose a raw AppKit handle immediately
    /// after `show()`; attempting to acquire it during startup returns
    /// `HandleError::Unavailable`/`NotSupported`.
    pub fn attach_preview_tracking(&self, preview: &crate::MainWindow) -> Result<(), String> {
        if self.preview_tracking.borrow().is_some() {
            return Ok(());
        }
        let view = native_view(preview)?;
        // AppKit maintains an InVisibleRect area as the Slint view grows or
        // shrinks, so newly exposed preview content remains part of hover.
        let area = tracking_area(view.as_ref(), self._preview_hover_target.as_ref(), true)?;
        *self.preview_view.borrow_mut() = Some(view);
        *self.preview_tracking.borrow_mut() = Some(area);
        Ok(())
    }

    pub fn set_locale(&self, locale: Locale) {
        for (item, title) in self.menu_items.iter().zip(tray::menu_labels(locale)) {
            item.setTitle(&NSString::from_str(title));
        }
        let version = self.update_version.borrow().clone();
        self.set_update(version.as_deref(), locale);
    }

    /// Shows or hides the "update available" item.
    pub fn set_update(&self, version: Option<&str>, locale: Locale) {
        *self.update_version.borrow_mut() = version.map(str::to_string);
        match version {
            Some(version) => {
                self.update_item
                    .setTitle(&NSString::from_str(&crate::update_ui::tray_item(
                        locale, version,
                    )));
                self.update_item.setHidden(false);
            }
            None => self.update_item.setHidden(true),
        }
    }

    pub fn update_icon(&self, values: [QuotaValue; 2]) {
        let key = IconKey { values };
        if !should_attempt_render(self.last_icon_key.get(), key) {
            return;
        }
        let Some(image) = template_image(values) else {
            if should_log_render_error(self.last_render_error_key.get(), key) {
                eprintln!("TRAY_ICON: could not render monochrome AppKit template image");
            }
            // Do not cache failures: each later snapshot still retries. The
            // diagnostic is deduplicated until the input changes or recovers.
            self.last_render_error_key.set(Some(key));
            return;
        };
        self.button.setImage(Some(&image));
        self.last_icon_key.set(Some(key));
        self.last_render_error_key.set(None);
        trace_native_geometry(
            &self.status_item,
            &self.button,
            &self.icon_tracking,
            &image,
            self.mtm,
        );
    }

    pub fn update_from_snapshot(&self, snapshot: &UiSnapshot, settings: &AppSettings) {
        self.update_icon(snapshot.tray_values(
            settings.codex_enabled,
            settings.claude_enabled,
            crate::now_unix(),
        ));
    }

    pub fn icon_rect(&self) -> Option<IconRect> {
        crate::macos_flyout::status_item_rect(&self.button, self.mtm)
    }

    pub fn set_accessory_policy(mtm: MainThreadMarker) -> Result<(), String> {
        let app = NSApplication::sharedApplication(mtm);
        // LSUIElement bundles launch with Accessory already applied. AppKit
        // reports `false` when asked to set the existing policy again, so
        // only request a change when the current policy differs.
        if accessory_policy_change_needed(app.activationPolicy())
            && !app.setActivationPolicy(NSApplicationActivationPolicy::Accessory)
        {
            return Err("AppKit refused accessory activation policy".into());
        }
        if app.activationPolicy() != NSApplicationActivationPolicy::Accessory {
            return Err("AppKit did not retain accessory activation policy".into());
        }
        Ok(())
    }

    pub fn update_installed_icon(snapshot: &UiSnapshot, settings: &AppSettings) {
        MENU_BAR.with(|slot| {
            if let Some(manager) = slot.borrow().as_ref().and_then(Weak::upgrade) {
                manager.update_from_snapshot(snapshot, settings);
            }
        });
    }

    pub fn installed_set_update(version: Option<&str>, locale: Locale) {
        MENU_BAR.with(|slot| {
            if let Some(manager) = slot.borrow().as_ref().and_then(Weak::upgrade) {
                manager.set_update(version, locale);
            }
        });
    }

    pub fn installed_set_locale(locale: Locale) {
        MENU_BAR.with(|slot| {
            if let Some(manager) = slot.borrow().as_ref().and_then(Weak::upgrade) {
                manager.set_locale(locale);
            }
        });
    }
}

fn accessory_policy_change_needed(current: NSApplicationActivationPolicy) -> bool {
    current != NSApplicationActivationPolicy::Accessory
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeMouseEvent {
    LeftMouseDown,
    LeftMouseUp,
    RightMouseUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeClickAction {
    Open,
    ContextMenu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NativeClickDispatch {
    action: Option<NativeClickAction>,
    consume: bool,
    duplicate: bool,
}

impl NativeClickDispatch {
    const fn pass_through() -> Self {
        Self {
            action: None,
            consume: false,
            duplicate: false,
        }
    }
}

#[derive(Default)]
struct NativeClickDispatchState {
    last_handled_event: Option<(isize, NativeClickAction)>,
    context_menu_open: bool,
}

impl NativeClickDispatchState {
    fn classify(
        &mut self,
        event: NativeMouseEvent,
        button_number: isize,
        control: bool,
        clicks: isize,
        hit_status_host: bool,
        event_number: isize,
    ) -> NativeClickDispatch {
        if !hit_status_host {
            return NativeClickDispatch::pass_through();
        }
        let Some(action) = classify_native_click(event, button_number, control, clicks) else {
            return NativeClickDispatch::pass_through();
        };
        if self.last_handled_event == Some((event_number, action))
            || (action == NativeClickAction::ContextMenu && self.context_menu_open)
        {
            return NativeClickDispatch {
                action: None,
                consume: true,
                duplicate: true,
            };
        }
        self.last_handled_event = Some((event_number, action));
        if action == NativeClickAction::ContextMenu {
            self.context_menu_open = true;
        }
        NativeClickDispatch {
            action: Some(action),
            consume: true,
            duplicate: false,
        }
    }

    fn context_menu_closed(&mut self) {
        self.context_menu_open = false;
    }
}

fn classify_native_click(
    event: NativeMouseEvent,
    button_number: isize,
    control: bool,
    clicks: isize,
) -> Option<NativeClickAction> {
    if event == NativeMouseEvent::RightMouseUp {
        return Some(NativeClickAction::ContextMenu);
    }
    if event != NativeMouseEvent::LeftMouseDown || button_number != 0 {
        return None;
    }
    if control {
        return Some(NativeClickAction::ContextMenu);
    }
    (clicks == DOUBLE_CLICK_COUNT).then_some(NativeClickAction::Open)
}

impl Drop for MacosMenuBar {
    fn drop(&mut self) {
        MENU_BAR.with(|slot| *slot.borrow_mut() = None);
        self.icon_tracking_view
            .removeTrackingArea(&self.icon_tracking);
        if let (Some(view), Some(area)) = (
            self.preview_view.borrow_mut().take(),
            self.preview_tracking.borrow_mut().take(),
        ) {
            view.removeTrackingArea(&area);
        }
        for monitor in &self.event_monitors {
            unsafe { NSEvent::removeMonitor(monitor) };
        }
        self.status_bar.removeStatusItem(&self.status_item);
        // Explicit reads make the native ownership graph clear: targets remain
        // alive until the item, menu and tracking areas are detached above.
        let _ = (
            &self.context_menu,
            &self.action_target,
            &self._hover_target,
            &self._preview_hover_target,
        );
    }
}

fn event_hits_status_host(
    event: &NSEvent,
    button: &NSStatusBarButton,
    host_view: &NSView,
    mtm: MainThreadMarker,
) -> bool {
    let Some(button_window) = button.window() else {
        return false;
    };
    let Some(event_window) = event.window(mtm) else {
        return false;
    };
    if !std::ptr::eq(&*event_window, &*button_window) {
        return false;
    }
    let host_point = host_view.convertPoint_fromView(event.locationInWindow(), None);
    point_in_rect(host_point, host_view.bounds())
}

fn point_in_rect(point: NSPoint, rect: NSRect) -> bool {
    point.x >= rect.origin.x
        && point.x < rect.origin.x + rect.size.width
        && point.y >= rect.origin.y
        && point.y < rect.origin.y + rect.size.height
}

fn rect_description(rect: NSRect) -> String {
    format!(
        "x={:.1} y={:.1} w={:.1} h={:.1}",
        rect.origin.x, rect.origin.y, rect.size.width, rect.size.height
    )
}

fn trace_native_geometry(
    status_item: &NSStatusItem,
    button: &NSStatusBarButton,
    tracking: &NSTrackingArea,
    image: &NSImage,
    mtm: MainThreadMarker,
) {
    if std::env::var_os("AUM_TRACE_MENU_BAR").is_none() {
        return;
    }
    let bounds = button.bounds();
    let visible = button.visibleRect();
    let image_size = image.size();
    let reps = image.representations();
    let rep_sizes: Vec<String> = (0..reps.count())
        .map(|index| {
            let rep: Retained<NSImageRep> = reps.objectAtIndex(index);
            format!("{}x{}", rep.pixelsWide(), rep.pixelsHigh())
        })
        .collect();
    let scale = button
        .window()
        .and_then(|window| window.screen())
        .map(|screen| screen.backingScaleFactor());
    let window_frame = button
        .window()
        .map(|window| rect_description(window.frame()))
        .unwrap_or_else(|| "unavailable".into());
    let screen_frame = button
        .window()
        .and_then(|window| window.screen())
        .map(|screen| rect_description(screen.frame()))
        .unwrap_or_else(|| "unavailable".into());
    let pointer = NSEvent::mouseLocation();
    let host_anchor = crate::macos_flyout::status_item_rect(button, mtm);
    trace_menu_event(&format!(
        "validated status host geometry status_item_length_pt={:.1} button_frame=({}) button_bounds=({}) visible_rect=({}) host_window_frame=({}) host_screen_frame=({}) host_anchor_winit={:?} pointer_screen=({:.1},{:.1}) backing_scale={:?} image_size_pt={:.1}x{:.1} bitmap_px={:?} image_position={:?} image_scaling={:?} tracking_rect=({}) tracking_options={:?}",
        status_item.length(),
        rect_description(button.frame()),
        rect_description(bounds),
        rect_description(visible),
        window_frame,
        screen_frame,
        host_anchor,
        pointer.x,
        pointer.y,
        scale,
        image_size.width,
        image_size.height,
        rep_sizes,
        button.imagePosition(),
        button.imageScaling(),
        rect_description(tracking.rect()),
        tracking.options(),
    ));
}

fn trace_button_pointer(label: &str, button: &NSStatusBarButton, event_location: NSPoint) {
    if std::env::var_os("AUM_TRACE_MENU_BAR").is_none() {
        return;
    }
    let screen = NSEvent::mouseLocation();
    let local = button.convertPoint_fromView(event_location, None);
    trace_menu_event(&format!(
        "{label} event_location_window=({:.1},{:.1}) event_button_local=({:.1},{:.1}) pointer_screen=({:.1},{:.1}) button_bounds=({})",
        event_location.x,
        event_location.y,
        local.x,
        local.y,
        screen.x,
        screen.y,
        rect_description(button.bounds()),
    ));
}

fn trace_native_mouse(
    event: &NSEvent,
    button: &NSStatusBarButton,
    mtm: MainThreadMarker,
    hit_button: bool,
    dispatch: NativeClickDispatch,
) {
    if std::env::var_os("AUM_TRACE_MENU_BAR").is_none() {
        return;
    }
    let screen = NSEvent::mouseLocation();
    let event_point = event.locationInWindow();
    let local = button.convertPoint_fromView(event_point, None);
    let same_window = event
        .window(mtm)
        .zip(button.window())
        .is_some_and(|(event_window, button_window)| std::ptr::eq(&*event_window, &*button_window));
    let host_geometry = button
        .window()
        .map(|window| rect_description(window.frame()));
    trace_menu_event(&format!(
        "native event monitor type={:?} event_number={} button_number={} click_count={} control={} action={:?} consumed={} duplicate={} event_location_window=({:.1},{:.1}) pointer_screen=({:.1},{:.1}) event_button_local=({:.1},{:.1}) hit_status_host={} same_native_window={} button_bounds=({}) host_window_frame={:?}",
        event.r#type(),
        event.eventNumber(),
        event.buttonNumber(),
        event.clickCount(),
        event
            .modifierFlags()
            .contains(NSEventModifierFlags::Control),
        dispatch.action,
        dispatch.consume,
        dispatch.duplicate,
        event.locationInWindow().x,
        event.locationInWindow().y,
        screen.x,
        screen.y,
        local.x,
        local.y,
        hit_button,
        same_window,
        rect_description(button.bounds()),
        host_geometry,
    ));
}

fn trace_menu_event(event: &str) {
    crate::macos_flyout::trace(event);
}

fn menu_item(
    mtm: MainThreadMarker,
    title: &str,
    action: objc2::runtime::Sel,
    target: &MenuActionTarget,
) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            Some(action),
            &NSString::from_str(""),
        )
    };
    unsafe {
        item.setTarget(Some(target.as_ref()));
    }
    item
}

fn tracking_area(
    view: &NSView,
    owner: &HoverTarget,
    use_visible_rect: bool,
) -> Result<Retained<NSTrackingArea>, String> {
    let (rect, options) = tracking_area_spec(view.bounds(), use_visible_rect);
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(
            NSTrackingArea::alloc(),
            rect,
            options,
            Some(owner.as_ref()),
            None,
        )
    };
    view.addTrackingArea(&area);
    Ok(area)
}

fn tracking_area_spec(bounds: NSRect, use_visible_rect: bool) -> (NSRect, NSTrackingAreaOptions) {
    let mut options =
        NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveAlways;
    if use_visible_rect {
        options |= NSTrackingAreaOptions::InVisibleRect;
        (
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
            options,
        )
    } else {
        (bounds, options)
    }
}

fn native_view(window: &crate::MainWindow) -> Result<Retained<NSView>, String> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let slint_handle = window.window().window_handle();
    let handle = slint_handle
        .window_handle()
        .map_err(|error| format!("could not get native preview handle: {error}"))?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return Err("Slint preview did not provide an AppKit view".into());
    };
    // SAFETY: Slint owns this NSView for the lifetime of MainWindow; the native
    // manager is dropped before MainWindow, and retain extends the view through
    // removal of its tracking area.
    unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }
        .ok_or_else(|| "AppKit preview view could not be retained".into())
}

fn template_image(values: [QuotaValue; 2]) -> Option<Retained<NSImage>> {
    let size = 48;
    let alpha = tray::render_macos_template_alpha(size, values)?;
    let rgba: Vec<u8> = alpha.into_iter().flat_map(|a| [0, 0, 0, a]).collect();
    let mut png_bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, size, size);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&rgba).ok()?;
    }
    // SAFETY: NSData copies the complete live buffer during this call.
    let data = unsafe { NSData::dataWithBytes_length(png_bytes.as_ptr().cast(), png_bytes.len()) };
    let image = NSImage::initWithData(NSImage::alloc(), &data)?;
    image.setSize(NSSize::new(16.0, 16.0));
    image.setTemplate(true);
    Some(image)
}

fn should_log_render_error(previous: Option<IconKey>, next: IconKey) -> bool {
    previous != Some(next)
}

fn should_attempt_render(last_success: Option<IconKey>, next: IconKey) -> bool {
    last_success != Some(next)
}

const KEY_CODE_Q: u16 = 12;
const KEY_CODE_W: u16 = 13;

/// A Command shortcut key matches by its Latin letter. Non-Latin layouts (for
/// example Ukrainian or Russian) report a Cyrillic character for the same
/// physical key, so they fall back to the ANSI key code. A Latin layout with a
/// different arrangement (Dvorak) keeps matching the letter, never the code.
fn shortcut_key_matches(
    characters: Option<&str>,
    key_code: u16,
    letter: char,
    ansi_key_code: u16,
) -> bool {
    match characters.and_then(|text| text.chars().next()) {
        Some(first) if first.is_ascii() => first.eq_ignore_ascii_case(&letter),
        _ => key_code == ansi_key_code,
    }
}

fn command_shortcut_without_shift_or_option(flags: NSEventModifierFlags) -> bool {
    flags.contains(NSEventModifierFlags::Command)
        && !flags.contains(NSEventModifierFlags::Shift)
        && !flags.contains(NSEventModifierFlags::Option)
}

fn command_q_shortcut(flags: NSEventModifierFlags) -> bool {
    flags.contains(NSEventModifierFlags::Command)
}

fn command_w_shortcut(flags: NSEventModifierFlags) -> bool {
    command_shortcut_without_shift_or_option(flags)
}

/// Cmd+W closes the window that received the key event through its own Close
/// button path (hide, never quit). Only closable framed windows qualify.
fn close_key_window(event: &NSEvent) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        trace_menu_event("Command-W: ignored outside the main thread");
        return false;
    };
    // Prefer the event's window; fall back to the key window for events that
    // carry no window number.
    let Some(window) = event
        .window(mtm)
        .or_else(|| NSApplication::sharedApplication(mtm).keyWindow())
    else {
        trace_menu_event("Command-W: no event or key window");
        return false;
    };
    trace_menu_event(&format!(
        "Command-W: target style={:?} key={}",
        window.styleMask(),
        window.isKeyWindow()
    ));
    if !window
        .styleMask()
        .contains(objc2_app_kit::NSWindowStyleMask::Closable)
    {
        return false;
    }
    window.performClose(None);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tray::DataFreshness;

    #[test]
    fn existing_lsui_element_accessory_policy_needs_no_second_set() {
        assert!(!accessory_policy_change_needed(
            NSApplicationActivationPolicy::Accessory
        ));
        assert!(accessory_policy_change_needed(
            NSApplicationActivationPolicy::Regular
        ));
        assert!(accessory_policy_change_needed(
            NSApplicationActivationPolicy::Prohibited
        ));
    }

    #[test]
    fn command_shortcuts_match_latin_letters_and_non_latin_layout_key_codes() {
        assert!(shortcut_key_matches(Some("w"), 99, 'w', KEY_CODE_W));
        assert!(shortcut_key_matches(Some("W"), 99, 'w', KEY_CODE_W));
        // Ukrainian / Russian layouts report Cyrillic for the same keys.
        assert!(shortcut_key_matches(Some("ц"), KEY_CODE_W, 'w', KEY_CODE_W));
        assert!(shortcut_key_matches(Some("й"), KEY_CODE_Q, 'q', KEY_CODE_Q));
        assert!(!shortcut_key_matches(
            Some("ц"),
            KEY_CODE_Q,
            'w',
            KEY_CODE_W
        ));
        // Dvorak: key code 13 is a different Latin letter.
        assert!(!shortcut_key_matches(
            Some(","),
            KEY_CODE_W,
            'w',
            KEY_CODE_W
        ));
        assert!(!shortcut_key_matches(
            Some("e"),
            KEY_CODE_W,
            'w',
            KEY_CODE_W
        ));
    }

    #[test]
    fn command_shortcuts_ignore_shift_and_option_combinations() {
        let command = NSEventModifierFlags::Command;
        assert!(command_w_shortcut(command));
        assert!(!command_w_shortcut(
            command.union(NSEventModifierFlags::Shift)
        ));
        assert!(!command_w_shortcut(
            command.union(NSEventModifierFlags::Option)
        ));
        assert!(!command_w_shortcut(
            command
                .union(NSEventModifierFlags::Shift)
                .union(NSEventModifierFlags::Option)
        ));
        assert!(!command_w_shortcut(NSEventModifierFlags::Shift));
    }

    #[test]
    fn command_q_keeps_accepted_shift_and_option_modifier_behavior() {
        let command = NSEventModifierFlags::Command;
        for modifiers in [
            command,
            command.union(NSEventModifierFlags::Shift),
            command.union(NSEventModifierFlags::Option),
            command
                .union(NSEventModifierFlags::Shift)
                .union(NSEventModifierFlags::Option),
        ] {
            assert!(command_q_shortcut(modifiers));
        }
        assert!(!command_q_shortcut(NSEventModifierFlags::Shift));
        assert!(shortcut_key_matches(Some("й"), KEY_CODE_Q, 'q', KEY_CODE_Q));
    }

    #[test]
    fn renderer_errors_are_logged_once_per_input_and_still_retried() {
        let value = QuotaValue {
            remaining_percent: Some(50),
            freshness: DataFreshness::Fresh,
        };
        let key = IconKey { values: [value; 2] };
        let changed = IconKey {
            values: [
                value,
                QuotaValue {
                    remaining_percent: Some(49),
                    freshness: DataFreshness::Fresh,
                },
            ],
        };

        assert!(should_attempt_render(None, key));
        assert!(should_log_render_error(None, key));
        // A failed render does not populate the successful cache, so the next
        // update retries while suppressing an identical repeated diagnostic.
        assert!(should_attempt_render(None, key));
        assert!(!should_log_render_error(Some(key), key));
        assert!(should_log_render_error(Some(key), changed));
        assert!(!should_attempt_render(Some(key), key));
        // A successful update clears the error key, allowing a later identical
        // failure to produce a fresh diagnostic.
        assert!(should_log_render_error(None, key));
    }

    #[test]
    fn preview_tracking_area_tracks_the_dynamic_visible_rect() {
        let bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(320.0, 180.0));
        let (rect, options) = tracking_area_spec(bounds, true);
        assert_eq!(rect.size.width, 0.0);
        assert_eq!(rect.size.height, 0.0);
        assert!(options.contains(NSTrackingAreaOptions::InVisibleRect));
        assert!(options.contains(NSTrackingAreaOptions::MouseEnteredAndExited));
        assert!(options.contains(NSTrackingAreaOptions::ActiveAlways));
    }

    #[test]
    fn fixed_tracking_area_keeps_the_requested_view_bounds() {
        let bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(32.0, 24.0));
        let (rect, options) = tracking_area_spec(bounds, false);
        assert_eq!(rect.size.width, 32.0);
        assert_eq!(rect.size.height, 24.0);
        assert!(!options.contains(NSTrackingAreaOptions::InVisibleRect));
    }

    #[test]
    fn all_context_actions_have_expected_order_and_titles() {
        assert_eq!(
            tray::menu_labels(Locale::En),
            ["Open", "Refresh limits", "Settings", "Exit"]
        );
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            let labels = tray::menu_labels(locale);
            assert_eq!(labels.len(), 4);
            assert!(labels.iter().all(|label| !label.is_empty()));
        }
    }

    #[test]
    fn native_click_dispatch_is_single_click_inert_and_consumes_handled_actions() {
        let mut state = NativeClickDispatchState::default();
        let single = state.classify(NativeMouseEvent::LeftMouseDown, 0, false, 1, true, 1);
        assert_eq!(single, NativeClickDispatch::pass_through());

        let double = state.classify(NativeMouseEvent::LeftMouseDown, 0, false, 2, true, 2);
        assert_eq!(
            double,
            NativeClickDispatch {
                action: Some(NativeClickAction::Open),
                consume: true,
                duplicate: false,
            }
        );
    }

    #[test]
    fn triple_click_does_not_dispatch_a_second_open() {
        let mut state = NativeClickDispatchState::default();
        let mut open_dispatches = 0;
        for (click_count, event_number) in [(1, 10), (2, 11), (3, 12)] {
            let dispatch = state.classify(
                NativeMouseEvent::LeftMouseDown,
                0,
                false,
                click_count,
                true,
                event_number,
            );
            if dispatch.action == Some(NativeClickAction::Open) {
                open_dispatches += 1;
            }
            if click_count == 3 {
                assert_eq!(dispatch, NativeClickDispatch::pass_through());
            }
        }
        assert_eq!(open_dispatches, 1);
    }

    #[test]
    fn left_mouse_up_never_dispatches_open_or_context_menu() {
        assert!(MENU_CLICK_EVENT_MASK.contains(NSEventMask::LeftMouseDown));
        assert!(MENU_CLICK_EVENT_MASK.contains(NSEventMask::RightMouseUp));
        assert!(!MENU_CLICK_EVENT_MASK.contains(NSEventMask::LeftMouseUp));
        assert_eq!(
            classify_native_click(NativeMouseEvent::LeftMouseUp, 0, false, 2),
            None
        );
        assert_eq!(
            classify_native_click(NativeMouseEvent::LeftMouseUp, 0, true, 2),
            None
        );
    }

    #[test]
    fn right_mouse_up_dispatches_and_consumes_context_menu() {
        let mut state = NativeClickDispatchState::default();
        let dispatch = state.classify(NativeMouseEvent::RightMouseUp, 1, false, 1, true, 20);
        assert_eq!(dispatch.action, Some(NativeClickAction::ContextMenu));
        assert!(dispatch.consume);
        assert!(!dispatch.duplicate);
    }

    #[test]
    fn control_left_mouse_down_dispatches_context_menu_before_double_open() {
        let mut state = NativeClickDispatchState::default();
        let dispatch = state.classify(NativeMouseEvent::LeftMouseDown, 0, true, 2, true, 30);
        assert_eq!(dispatch.action, Some(NativeClickAction::ContextMenu));
        assert!(dispatch.consume);
        assert!(!dispatch.duplicate);
    }

    #[test]
    fn alternate_control_click_event_path_does_not_open_context_menu_twice() {
        let mut state = NativeClickDispatchState::default();
        let down = state.classify(NativeMouseEvent::LeftMouseDown, 0, true, 1, true, 40);
        assert_eq!(down.action, Some(NativeClickAction::ContextMenu));
        assert!(down.consume);

        state.context_menu_closed();
        let alternate_path = state.classify(NativeMouseEvent::RightMouseUp, 1, true, 1, true, 40);
        assert_eq!(
            alternate_path,
            NativeClickDispatch {
                action: None,
                consume: true,
                duplicate: true,
            }
        );

        let next_click = state.classify(NativeMouseEvent::RightMouseUp, 1, false, 1, true, 41);
        assert_eq!(next_click.action, Some(NativeClickAction::ContextMenu));
    }

    #[test]
    fn menu_reentrant_context_event_is_consumed_without_second_dispatch() {
        let mut state = NativeClickDispatchState::default();
        let first = state.classify(NativeMouseEvent::LeftMouseDown, 0, true, 1, true, 50);
        assert_eq!(first.action, Some(NativeClickAction::ContextMenu));
        let nested = state.classify(NativeMouseEvent::RightMouseUp, 1, false, 1, true, 51);
        assert_eq!(
            nested,
            NativeClickDispatch {
                action: None,
                consume: true,
                duplicate: true,
            }
        );
        state.context_menu_closed();
        let later = state.classify(NativeMouseEvent::RightMouseUp, 1, false, 1, true, 52);
        assert_eq!(later.action, Some(NativeClickAction::ContextMenu));
    }

    #[test]
    fn duplicate_open_event_is_consumed_without_second_dispatch() {
        let mut state = NativeClickDispatchState::default();
        let first = state.classify(NativeMouseEvent::LeftMouseDown, 0, false, 2, true, 60);
        assert_eq!(first.action, Some(NativeClickAction::Open));
        let duplicate = state.classify(NativeMouseEvent::LeftMouseDown, 0, false, 2, true, 60);
        assert_eq!(
            duplicate,
            NativeClickDispatch {
                action: None,
                consume: true,
                duplicate: true,
            }
        );
    }

    #[test]
    fn events_outside_status_host_are_not_consumed_or_recorded() {
        let mut state = NativeClickDispatchState::default();
        let outside = state.classify(NativeMouseEvent::LeftMouseDown, 0, false, 2, false, 70);
        assert_eq!(outside, NativeClickDispatch::pass_through());
        let inside_same_event =
            state.classify(NativeMouseEvent::LeftMouseDown, 0, false, 2, true, 70);
        assert_eq!(inside_same_event.action, Some(NativeClickAction::Open));
    }

    #[test]
    fn status_item_host_hit_test_covers_columns_gap_and_padding() {
        let host = NSRect::new(NSPoint::new(100.0, 200.0), NSSize::new(32.0, 24.0));
        for point in [
            NSPoint::new(101.0, 212.0), // left native padding
            NSPoint::new(108.0, 212.0), // left quota column
            NSPoint::new(116.0, 212.0), // center gap
            NSPoint::new(124.0, 212.0), // right quota column
            NSPoint::new(130.5, 201.0), // right native padding
        ] {
            assert!(point_in_rect(point, host));
        }
        assert!(!point_in_rect(NSPoint::new(99.9, 212.0), host));
        assert!(!point_in_rect(NSPoint::new(132.0, 212.0), host));
    }
}
