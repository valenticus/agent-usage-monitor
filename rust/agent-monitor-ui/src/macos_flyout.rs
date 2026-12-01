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

pub fn status_item_scale(button: &NSStatusBarButton) -> Option<f32> {
    button
        .window()?
        .screen()
        .map(|screen| screen.backingScaleFactor() as f32)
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
