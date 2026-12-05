//! AppKit screen geometry used by the shared Slint flyout on macOS.

use objc2::rc::Retained;
use objc2_app_kit::{NSColor, NSScreen, NSStatusBarButton, NSView};
use objc2_foundation::{MainThreadMarker, NSPoint, NSRect};
#[cfg(test)]
use objc2_foundation::{NSPoint as TestPoint, NSSize as TestSize};
use slint::ComponentHandle;
use std::sync::OnceLock;

use crate::flyout::WorkArea;
use crate::tray::IconRect;

/// Apply a clipped transparent AppKit surface to a realized Slint window.
/// The root view's backing layer clips the software-rendered contents, while
/// NSWindow remains non-opaque so the compositor can show rounded corners.
pub fn apply_native_window_corners(window: &crate::MainWindow) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = window.window().window_handle();
    let Ok(handle) = handle.window_handle() else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: Slint owns this NSView and NSWindow for the lifetime of the
    // component. These retained references live only for this main-thread call.
    let Some(view) = (unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }) else {
        return;
    };
    let Some(native_window) = view.window() else {
        return;
    };
    native_window.setOpaque(false);
    native_window.setBackgroundColor(Some(&NSColor::clearColor()));
    native_window.setHasShadow(true);
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        layer.setCornerRadius(12.0);
        layer.setMasksToBounds(true);
    }
}

/// The realized AppKit window behind a Slint window, if any.
fn ns_window(window: &slint::Window) -> Option<Retained<objc2_app_kit::NSWindow>> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let handle = window.window_handle();
    let handle = handle.window_handle().ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: Slint owns this NSView for the lifetime of the component; the
    // retained reference lives only for this main-thread call.
    let view = unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }?;
    view.window()
}

/// What AppKit itself reports about a window's presence on screen. Slint's
/// `is_visible()` only follows Slint's own show/hide calls; AppKit can order a
/// window out without telling Slint (application hide, another Space).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativePresence {
    pub ordered_in: bool,
    pub app_hidden: bool,
    pub on_active_space: bool,
}

impl NativePresence {
    /// The user can currently see (or bring forward without moving) the window.
    pub fn on_screen(self) -> bool {
        self.ordered_in && !self.app_hidden && self.on_active_space
    }
}

pub fn native_presence(window: &slint::Window) -> Option<NativePresence> {
    let native = ns_window(window)?;
    let mtm = MainThreadMarker::new()?;
    Some(NativePresence {
        ordered_in: native.isVisible(),
        app_hidden: objc2_app_kit::NSApplication::sharedApplication(mtm).isHidden(),
        on_active_space: native.isOnActiveSpace(),
    })
}

/// Brings back an application AppKit hid as a whole, without activating it;
/// the caller then orders its own window in explicitly.
pub fn unhide_application_without_activation() {
    if let Some(mtm) = MainThreadMarker::new() {
        let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
        if app.isHidden() {
            app.unhideWithoutActivation();
        }
    }
}

/// The window's real AppKit frame in Winit's global top-left logical space.
pub fn native_frame(window: &slint::Window) -> Option<(f64, f64, f64, f64)> {
    let native = ns_window(window)?;
    let mtm = MainThreadMarker::new()?;
    let main_top = primary_screen_top(NSScreen::screens(mtm).iter().map(|screen| screen.frame()))?;
    let frame = native.frame();
    Some((
        frame.origin.x,
        main_top - (frame.origin.y + frame.size.height),
        frame.size.width,
        frame.size.height,
    ))
}

/// Native Settings metrics, all in logical points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeClientMetrics {
    pub frame_height: f64,
    pub content_width: f64,
    pub content_height: f64,
    /// Frame height minus content height: the native title bar.
    pub title_bar_height: f64,
    pub backing_scale: f64,
    /// Visible frame (menu bar and Dock excluded) of the window's display.
    pub work_area_height: Option<f64>,
}

pub fn native_client_metrics(window: &slint::Window) -> Option<NativeClientMetrics> {
    let native = ns_window(window)?;
    let frame = native.frame();
    let content = native.contentRectForFrameRect(frame);
    let work_area_height = native
        .screen()
        .or_else(|| MainThreadMarker::new().and_then(NSScreen::mainScreen))
        .map(|screen| screen.visibleFrame().size.height);
    Some(NativeClientMetrics {
        frame_height: frame.size.height,
        content_width: content.size.width,
        content_height: content.size.height,
        title_bar_height: frame.size.height - content.size.height,
        backing_scale: native.backingScaleFactor(),
        work_area_height,
    })
}

/// Keeps a resized window's title bar inside its display's visible frame.
/// AppKit grows a window from its bottom-left origin, so a taller window can
/// otherwise push its title bar under the menu bar.
pub fn keep_inside_work_area(window: &slint::Window) {
    let Some(native) = ns_window(window) else {
        return;
    };
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(screen) = native.screen().or_else(|| NSScreen::mainScreen(mtm)) else {
        return;
    };
    let visible = screen.visibleFrame();
    let mut frame = native.frame();
    let origin = NSPoint::new(
        clamp_frame_origin(
            frame.origin.x,
            frame.size.width,
            visible.origin.x,
            visible.size.width,
        ),
        clamp_frame_origin(
            frame.origin.y,
            frame.size.height,
            visible.origin.y,
            visible.size.height,
        ),
    );
    if origin.x != frame.origin.x || origin.y != frame.origin.y {
        frame.origin = origin;
        native.setFrameOrigin(frame.origin);
    }
}

fn clamp_frame_origin(
    origin: f64,
    frame_extent: f64,
    visible_origin: f64,
    visible_extent: f64,
) -> f64 {
    let minimum = visible_origin;
    let maximum = visible_origin + visible_extent - frame_extent;
    if frame_extent > visible_extent {
        // AppKit's Y axis grows upward. Align the oversized frame's top edge
        // with the visible area's upper edge so its native title bar remains
        // reachable, even though its lower edge must extend below the area.
        maximum
    } else {
        origin.clamp(minimum, maximum)
    }
}

/// Applies the owner-approved native Main Usage surface. A clear native
/// window background removes the perimeter rim; the square content layer
/// clips the opaque Slint surface while preserving the native shadow.
pub fn apply_main_window_surface(window: &crate::MainWindow) {
    let Some(native) = ns_window(window.window()) else {
        return;
    };
    let Some(view) = native.contentView() else {
        return;
    };
    native.setHasShadow(true);
    native.setOpaque(false);
    native.setBackgroundColor(Some(&NSColor::clearColor()));
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        // Main content stays square and opaque; the native surface is clear
        // outside that clipped content.
        layer.setCornerRadius(0.0);
        layer.setMasksToBounds(true);
        layer.setOpaque(true);
    }
}

/// Traffic-light geometry in the window's logical top-left coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeControls {
    /// Distance from the window's left edge to the close button's left edge.
    pub inset: f32,
    /// Distance from the window's top edge to the buttons' vertical centre.
    pub center_y: f32,
    pub pitch: f32,
    /// The style mask changed, so the content size must be re-applied.
    pub style_changed: bool,
}

/// Disables minimize and zoom/full screen on a realized window (Close stays)
/// and measures the close button. Returns `None` before the window exists.
pub fn configure_native_controls(window: &crate::MainWindow) -> Option<NativeControls> {
    use objc2_app_kit::{NSWindowButton, NSWindowStyleMask, NSWindowTitleVisibility};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use slint::winit_030::{WinitWindowAccessor, winit::window::WindowButtons};

    window.window().with_winit_window(|native| {
        native.set_enabled_buttons(WindowButtons::CLOSE);
    })?;
    let mut changed = false;
    let handle = window.window().window_handle();
    let handle = handle.window_handle().ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: Slint owns this NSView for the lifetime of the component; the
    // retained reference lives only for this main-thread call.
    let view = unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }?;
    let native_window = view.window()?;
    // The winit window exists before its title is known, so the transparent
    // title bar over a full-size content view is applied here, once.
    let wanted = native_window.styleMask() | NSWindowStyleMask::FullSizeContentView;
    if native_window.styleMask() != wanted {
        native_window.setStyleMask(wanted);
        native_window.setTitlebarAppearsTransparent(true);
        native_window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        changed = true;
    }
    let close = native_window.standardWindowButton(NSWindowButton::CloseButton)?;
    let rect = close.convertRect_toView(close.bounds(), None);
    let height = native_window.frame().size.height;
    let next = native_window
        .standardWindowButton(NSWindowButton::MiniaturizeButton)
        .or_else(|| native_window.standardWindowButton(NSWindowButton::ZoomButton));
    let pitch = next.map(|button| {
        let next_rect = button.convertRect_toView(button.bounds(), None);
        let separation = next_rect.origin.x + next_rect.size.width / 2.0
            - (rect.origin.x + rect.size.width / 2.0);
        if native_window
            .standardWindowButton(NSWindowButton::MiniaturizeButton)
            .is_some()
        {
            separation
        } else {
            separation / 2.0
        }
    });
    let mut controls = measured_controls(rect, height, pitch);
    controls.style_changed = changed;
    Some(controls)
}

fn measured_controls(
    button_in_window: NSRect,
    window_height: f64,
    pitch: Option<f64>,
) -> NativeControls {
    NativeControls {
        // The 12 pt circle is centred in the 14 pt button frame.
        inset: (button_in_window.origin.x + (button_in_window.size.width - 12.0).max(0.0) / 2.0)
            as f32,
        center_y: (window_height - (button_in_window.origin.y + button_in_window.size.height / 2.0))
            as f32,
        pitch: pitch
            .filter(|value| (16.0..=32.0).contains(value))
            .unwrap_or(20.0) as f32,
        style_changed: false,
    }
}

/// Returns the complete AppKit status-item host frame in Winit's global,
/// top-left logical coordinate space. The host frame is valid after AppKit has
/// placed the status item; reject the initial off-screen zero-origin frame.
pub fn status_item_rect(button: &NSStatusBarButton, mtm: MainThreadMarker) -> Option<IconRect> {
    let window = button.window()?;
    let frame = window.frame();
    if frame.size.width <= 0.0 || frame.size.height <= 0.0 {
        return None;
    }
    let screens = objc2_app_kit::NSScreen::screens(mtm);
    let on_screen = screens.iter().any(|screen| {
        let visible = screen.frame();
        frame.origin.x < visible.origin.x + visible.size.width
            && frame.origin.x + frame.size.width > visible.origin.x
            && frame.origin.y < visible.origin.y + visible.size.height
            && frame.origin.y + frame.size.height > visible.origin.y
    });
    if !on_screen {
        return None;
    }
    let main_top = primary_screen_top(screens.iter().map(|screen| screen.frame()))?;
    // The host window is a native NSStatusBar window, and its actual frame is
    // the interaction/anchor rectangle, including AppKit's horizontal padding.
    Some(appkit_rect_to_winit(frame, main_top))
}

/// Tests whether an AppKit screen point lies inside the complete status host.
pub fn pointer_inside_status_item(button: &NSStatusBarButton, point: NSPoint) -> bool {
    button
        .window()
        .is_some_and(|window| rect_contains(window.frame(), point))
}

pub fn rect_contains(rect: NSRect, point: NSPoint) -> bool {
    point.x >= rect.origin.x
        && point.x < rect.origin.x + rect.size.width
        && point.y >= rect.origin.y
        && point.y < rect.origin.y + rect.size.height
}

/// Shared monotonic diagnostics for native Menu Bar and preview lifecycle.
pub fn trace(event: &str) {
    if std::env::var_os("AUM_TRACE_MENU_BAR").is_none() {
        return;
    }
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    let elapsed = START.get_or_init(std::time::Instant::now).elapsed();
    eprintln!(
        "MENU_BAR_TRACE: +{:06}.{:03}s {event}",
        elapsed.as_secs(),
        elapsed.subsec_millis()
    );
}

fn appkit_rect_to_winit(rect: NSRect, main_height: f64) -> IconRect {
    let top = main_height - (rect.origin.y + rect.size.height);
    IconRect {
        left: rect.origin.x.round() as i32,
        top: top.round() as i32,
        right: (rect.origin.x + rect.size.width).round() as i32,
        bottom: (top + rect.size.height).round() as i32,
    }
}

/// Place both flyouts in logical coordinates, independently of the scale of
/// the display on which the window was last visible.
pub fn placement(icon: Option<IconRect>, width: i32, height: i32, gap: i32) -> (i32, i32) {
    let Some(mtm) = MainThreadMarker::new() else {
        return (0, 0);
    };
    let work = icon
        .and_then(|rect| {
            work_area_at(
                f64::from(rect.left + rect.right) / 2.0,
                f64::from(rect.top + rect.bottom) / 2.0,
                mtm,
            )
        })
        .or_else(|| {
            let screens = NSScreen::screens(mtm);
            let primary = screens.iter().next()?;
            let frame = primary.frame();
            Some(visible_frame_to_work_area(
                primary.visibleFrame(),
                frame.origin.y + frame.size.height,
            ))
        });
    work.map_or((0, 0), |work| {
        anchored_position(icon, work, width, height, gap)
    })
}

fn anchored_position(
    icon: Option<IconRect>,
    work: WorkArea,
    width: i32,
    height: i32,
    gap: i32,
) -> (i32, i32) {
    let center = icon.map_or((work.left + work.right) / 2, |icon| {
        (icon.left + icon.right) / 2
    });
    let x = (center - width / 2).clamp(
        work.left + gap,
        (work.right - width - gap).max(work.left + gap),
    );
    let min_y = work.top + gap;
    let max_y = (work.bottom - height - gap).max(min_y);
    let y = icon
        .map_or(min_y, |icon| icon.bottom + gap)
        .clamp(min_y, max_y);
    (x, y)
}

/// Finds the screen whose global logical bounds contain the supplied point,
/// then returns that screen's visible work area in Winit coordinates.
pub fn work_area_at(x: f64, y: f64, mtm: MainThreadMarker) -> Option<WorkArea> {
    let screens = NSScreen::screens(mtm);
    let main_top = primary_screen_top(screens.iter().map(|screen| screen.frame()))?;
    screens.iter().find_map(|screen| {
        let frame = screen.frame();
        let top = main_top - (frame.origin.y + frame.size.height);
        let contains = x >= frame.origin.x
            && x < frame.origin.x + frame.size.width
            && y >= top
            && y < top + frame.size.height;
        if !contains {
            return None;
        }
        let visible = screen.visibleFrame();
        Some(visible_frame_to_work_area(visible, main_top))
    })
}

/// AppKit orders `NSScreen.screens` with the primary display first. `mainScreen`
/// instead follows the key window and is not a stable global-coordinate origin.
fn primary_screen_top(mut screens: impl Iterator<Item = NSRect>) -> Option<f64> {
    screens
        .next()
        .map(|frame| frame.origin.y + frame.size.height)
}

fn visible_frame_to_work_area(visible: NSRect, main_height: f64) -> WorkArea {
    let visible_top = main_height - (visible.origin.y + visible.size.height);
    WorkArea {
        left: visible.origin.x.round() as i32,
        top: visible_top.round() as i32,
        right: (visible.origin.x + visible.size.width).round() as i32,
        bottom: (visible_top + visible.size.height).round() as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_area_clamp_handles_both_edges_and_keeps_oversized_title_bar_accessible() {
        // AppKit coordinates grow upward: the lower edge is visible_origin,
        // and the upper edge is visible_origin + visible_extent.
        assert_eq!(clamp_frame_origin(-50.0, 200.0, 0.0, 1000.0), 0.0);
        assert_eq!(clamp_frame_origin(900.0, 200.0, 0.0, 1000.0), 800.0);
        assert_eq!(clamp_frame_origin(400.0, 200.0, 0.0, 1000.0), 400.0);
        assert_eq!(clamp_frame_origin(900.0, 1200.0, 0.0, 1000.0), -200.0);
        assert_eq!(
            clamp_frame_origin(900.0, 700.0, -600.0, 500.0),
            -800.0,
            "an oversized frame aligns its top to a negative-origin work area"
        );
        assert_eq!(
            clamp_frame_origin(-900.0, 100.0, -600.0, 500.0),
            -600.0,
            "negative monitor origins are preserved"
        );
    }

    #[test]
    fn traffic_light_geometry_is_measured_from_the_top_left() {
        let rect = NSRect::new(TestPoint::new(13.0, 242.0), TestSize::new(14.0, 16.0));
        let controls = measured_controls(rect, 270.0, Some(21.0));
        assert_eq!(controls.inset, 14.0);
        assert_eq!(controls.pitch, 21.0);
        assert_eq!(measured_controls(rect, 270.0, Some(0.0)).pitch, 20.0);
        assert_eq!(controls.center_y, 270.0 - 250.0);
    }

    /// Owner QA (M6.7): Main opened 197 pt lower than the preview because
    /// space was reserved for a preview that was not visible. Main and the
    /// preview now share one anchor directly below the status item.
    #[test]
    fn main_and_preview_share_the_status_item_anchor_without_reserved_space() {
        let work = WorkArea {
            left: -1440,
            top: 24,
            right: 0,
            bottom: 900,
        };
        let first = IconRect {
            left: -650,
            top: 0,
            right: -618,
            bottom: 24,
        };
        let moved = IconRect {
            left: -450,
            right: -418,
            ..first
        };
        let preview = anchored_position(Some(moved), work, 480, 185, 12);
        let main = anchored_position(Some(moved), work, 480, 235, 12);
        assert_eq!(preview, (-674, 36));
        assert_eq!(main, preview, "same anchor, no preview clearance");
        assert_eq!(main.1, moved.bottom + 12, "directly below the status item");
        assert_ne!(main, anchored_position(Some(first), work, 480, 235, 12));
        // A manual drag is transient: the next opening after close derives
        // its position from the current status item again.
        let dragged = (-900, 420);
        let reopened = anchored_position(Some(moved), work, 480, 235, 12);
        assert_ne!(reopened, dragged);
        assert_eq!(reopened, main);
        // A short work area clamps Main inside it.
        let short = WorkArea {
            bottom: 200,
            ..work
        };
        assert_eq!(
            anchored_position(Some(moved), short, 480, 235, 12),
            (-674, 36)
        );
        assert_eq!(anchored_position(None, work, 480, 235, 12), (-960, 36));
    }

    #[test]
    fn appkit_screen_geometry_maps_to_global_top_left_coordinates() {
        let rect = appkit_rect_to_winit(
            NSRect::new(TestPoint::new(-1440.0, 980.0), TestSize::new(30.0, 24.0)),
            1080.0,
        );
        assert_eq!(rect.left, -1440);
        assert_eq!(rect.top, 76);
        assert_eq!(rect.right, -1410);
        assert_eq!(rect.bottom, 100);

        let area = visible_frame_to_work_area(
            NSRect::new(TestPoint::new(-1440.0, 22.0), TestSize::new(1440.0, 1034.0)),
            1080.0,
        );
        assert_eq!(area.left, -1440);
        assert_eq!(area.top, 24);
        assert_eq!(area.right, 0);
        assert_eq!(area.bottom, 1058);
    }

    #[test]
    fn coordinate_flip_uses_primary_not_active_screen_and_respects_heights() {
        let primary = NSRect::new(TestPoint::new(0.0, 0.0), TestSize::new(1440.0, 900.0));
        let active = NSRect::new(TestPoint::new(1440.0, 100.0), TestSize::new(1920.0, 1200.0));
        let primary_top = primary_screen_top([primary, active].into_iter()).unwrap();
        assert_eq!(primary_top, 900.0);

        let rect_on_active = NSRect::new(TestPoint::new(1500.0, 1100.0), TestSize::new(30.0, 24.0));
        let converted = appkit_rect_to_winit(rect_on_active, primary_top);
        assert_eq!(converted.left, 1500);
        assert_eq!(converted.top, -224);
        assert_eq!(converted.bottom, -200);
    }

    #[test]
    fn coordinate_flip_handles_negative_origins_and_vertical_offsets() {
        let primary = NSRect::new(TestPoint::new(0.0, 0.0), TestSize::new(1600.0, 1000.0));
        let left_above = NSRect::new(TestPoint::new(-1280.0, 700.0), TestSize::new(1280.0, 900.0));
        let right_below = NSRect::new(
            TestPoint::new(1600.0, -300.0),
            TestSize::new(1920.0, 1080.0),
        );
        let primary_top =
            primary_screen_top([primary, left_above, right_below].into_iter()).unwrap();

        let above = appkit_rect_to_winit(
            NSRect::new(TestPoint::new(-1200.0, 1500.0), TestSize::new(40.0, 20.0)),
            primary_top,
        );
        assert_eq!(
            (above.left, above.top, above.right, above.bottom),
            (-1200, -520, -1160, -500)
        );

        let below = appkit_rect_to_winit(
            NSRect::new(TestPoint::new(1700.0, -250.0), TestSize::new(40.0, 20.0)),
            primary_top,
        );
        assert_eq!(
            (below.left, below.top, below.right, below.bottom),
            (1700, 1230, 1740, 1250)
        );
    }

    #[test]
    fn missing_primary_screen_is_handled_without_a_coordinate_guess() {
        assert_eq!(primary_screen_top(std::iter::empty()), None);
    }

    #[test]
    fn status_host_anchor_is_stable_and_includes_native_padding() {
        let host = NSRect::new(TestPoint::new(1193.0, 1026.0), TestSize::new(32.0, 24.0));
        let anchor = appkit_rect_to_winit(host, 1050.0);
        assert_eq!(anchor.left, 1193);
        assert_eq!(anchor.top, 0);
        assert_eq!(anchor.right, 1225);
        assert_eq!(anchor.bottom, 24);
        assert!(rect_contains(host, TestPoint::new(1194.0, 1030.0)));
        assert!(rect_contains(host, TestPoint::new(1224.0, 1049.0)));
        assert!(!rect_contains(host, TestPoint::new(1225.0, 1030.0)));

        let negative_host = NSRect::new(TestPoint::new(-1440.0, 980.0), TestSize::new(32.0, 24.0));
        let negative_anchor = appkit_rect_to_winit(negative_host, 1080.0);
        assert_eq!(negative_anchor.left, -1440);
        assert_eq!(negative_anchor.top, 76);
        assert_eq!(negative_anchor.right, -1408);
        assert_eq!(negative_anchor.bottom, 100);
    }
}
