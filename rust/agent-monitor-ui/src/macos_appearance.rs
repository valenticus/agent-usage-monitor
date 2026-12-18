//! macOS appearance backend.
//!
//! Every colour comes from AppKit: semantic `NSColor` values are resolved
//! against the effective appearance, converted to sRGB (alpha preserved) and
//! handed to the shared Slint `Theme` as a `NativePalette`. Slint renders these
//! values itself, so the controls are Slint controls coloured with the actual
//! system colours; they are not AppKit controls. There are no hardcoded colour
//! palettes here.
//!
//! Slint's software renderer is not colour managed, so wide-gamut system
//! colours are converted to sRGB and clamped to the sRGB gamut.
//!
//! Thread affinity: reading the effective appearance, changing `NSApp`'s
//! appearance and the observers all run on the main thread (the Slint UI
//! thread). Resolution against an explicit appearance is thread-safe.

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSBackingStoreType, NSBitmapFormat, NSBitmapImageRep, NSColor,
    NSColorRenderingIntent, NSColorSpace, NSColorSpaceModel, NSSystemColorsDidChangeNotification,
    NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
    NSWindow, NSWindowStyleMask, NSWorkspace,
    NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSDictionary, NSDistributedNotificationCenter,
    NSKeyValueObservingOptions, NSNotification, NSNotificationCenter, NSObject,
    NSObjectNSKeyValueObserverRegistration, NSObjectProtocol, NSOperationQueue, NSPoint, NSRect,
    NSSize, NSString,
};

use crate::settings::MacosAppearance;

/// A colour in sRGB with straight (non-premultiplied) alpha, all in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub red: f64,
    pub green: f64,
    pub blue: f64,
    pub alpha: f64,
}

impl Rgba {
    /// This colour drawn over an opaque background (straight alpha).
    #[cfg(test)]
    pub fn over(self, background: Rgba) -> Rgba {
        let mix = |top: f64, bottom: f64| top * self.alpha + bottom * (1.0 - self.alpha);
        Rgba {
            red: mix(self.red, background.red),
            green: mix(self.green, background.green),
            blue: mix(self.blue, background.blue),
            alpha: 1.0,
        }
    }

    /// Same colour with another alpha (used only for the translucent status chips).
    pub fn with_alpha(self, alpha: f64) -> Self {
        Self { alpha, ..self }
    }

    /// 8-bit channels; values outside the sRGB gamut are clamped.
    pub fn to_bytes(self) -> [u8; 4] {
        let byte = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        [
            byte(self.red),
            byte(self.green),
            byte(self.blue),
            byte(self.alpha),
        ]
    }

    pub fn to_slint(self) -> slint::Color {
        let [red, green, blue, alpha] = self.to_bytes();
        slint::Color::from_argb_u8(alpha, red, green, blue)
    }

    /// Relative luminance of the colour itself (alpha ignored); used by tests
    /// to tell the Light and Dark resolutions apart.
    #[cfg(test)]
    pub fn luminance(self) -> f64 {
        let linear = |value: f64| {
            let value = value.clamp(0.0, 1.0);
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.red) + 0.7152 * linear(self.green) + 0.0722 * linear(self.blue)
    }
}

/// Converts any AppKit colour to sRGB. The colour is resolved against the
/// *current drawing appearance*, so call this inside
/// `performAsCurrentDrawingAppearance`. `None` for pattern colours.
pub fn srgb(color: &NSColor) -> Option<Rgba> {
    let converted = color.colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())?;
    Some(Rgba {
        red: converted.redComponent(),
        green: converted.greenComponent(),
        blue: converted.blueComponent(),
        alpha: converted.alphaComponent(),
    })
}

/// Semantic colours the shared UI needs, one field per design token.
#[derive(Debug, Clone, PartialEq)]
pub struct Colors {
    pub window_background: Rgba,
    pub sidebar_background: Rgba,
    pub card_background: Rgba,
    pub popup_background: Rgba,
    pub input_background: Rgba,
    pub button_background: Rgba,
    pub separator: Rgba,
    pub track: Rgba,
    pub hover: Rgba,
    pub pressed: Rgba,
    pub selection: Rgba,
    pub selection_text: Rgba,
    pub shadow: Rgba,
    pub label: Rgba,
    pub secondary_label: Rgba,
    pub disabled_label: Rgba,
    pub accent: Rgba,
    pub focus: Rgba,
    pub switch_off: Rgba,
    pub switch_knob: Rgba,
    pub success: Rgba,
    pub warning: Rgba,
    pub error: Rgba,
    pub neutral: Rgba,
}

/// The result of resolving the system colours for one appearance.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    /// `true` for the Aqua family, `false` for the Dark Aqua family.
    pub light: bool,
    pub colors: Colors,
}

/// Which of the two macOS appearances an `NSAppearance` belongs to, decided by
/// AppKit's own matching (`bestMatchFromAppearancesWithNames:`): Aqua and its
/// accessibility variants (high contrast) are Light, Dark Aqua and its
/// variants are Dark. `None` for anything else (for example a vibrant-only
/// appearance), which the caller treats as unresolved rather than guessing.
pub fn classify(appearance: &NSAppearance) -> Option<bool> {
    // SAFETY: AppKit constants.
    let (aqua, dark) = unsafe { (NSAppearanceNameAqua, NSAppearanceNameDarkAqua) };
    let candidates = NSArray::from_slice(&[aqua, dark]);
    let best = appearance.bestMatchFromAppearancesWithNames(&candidates)?;
    if best.isEqualToString(aqua) {
        Some(true)
    } else if best.isEqualToString(dark) {
        Some(false)
    } else {
        None
    }
}

/// Resolves the semantic colours against an explicit appearance. Thread-safe.
pub fn resolve_in(appearance: &NSAppearance) -> Option<Resolved> {
    let light = classify(appearance)?;
    let out: Rc<RefCell<Option<Colors>>> = Rc::new(RefCell::new(None));
    let sink = out.clone();
    let block = RcBlock::new(move || {
        *sink.borrow_mut() = read_colors(light);
    });
    appearance.performAsCurrentDrawingAppearance(&block);
    let colors = out.borrow_mut().take()?;
    Some(Resolved { light, colors })
}

fn read_colors(light: bool) -> Option<Colors> {
    // One NSColor semantic role per token. Nothing here is a literal colour.
    Some(Colors {
        window_background: srgb(&NSColor::windowBackgroundColor())?,
        sidebar_background: srgb(&NSColor::windowBackgroundColor())?,
        // Raised surface for grouped content. Measured against the window
        // background: `controlBackgroundColor` is +19 lighter in Light but 20
        // darker in Dark (a recessed card). No single current NSColor is
        // raised in both appearances (`controlLightHighlightColor` was, but
        // Apple deprecated it), so Light uses `controlBackgroundColor` and Dark
        // uses `systemFillColor` (10 % white, +20). The step is about the same
        // in both, which a test asserts.
        card_background: srgb(&*if light {
            NSColor::controlBackgroundColor()
        } else {
            NSColor::systemFillColor()
        })?,
        popup_background: srgb(&NSColor::windowBackgroundColor())?,
        // Fields and buttons: a translucent fill over the card (grey in Light,
        // light in Dark), the same depth step in both appearances.
        input_background: srgb(&NSColor::secondarySystemFillColor())?,
        button_background: srgb(&NSColor::secondarySystemFillColor())?,
        separator: srgb(&NSColor::separatorColor())?,
        track: srgb(&NSColor::secondarySystemFillColor())?,
        hover: srgb(&NSColor::quaternarySystemFillColor())?,
        pressed: srgb(&NSColor::tertiarySystemFillColor())?,
        selection: srgb(&NSColor::selectedContentBackgroundColor())?,
        selection_text: srgb(&NSColor::alternateSelectedControlTextColor())?,
        shadow: srgb(&NSColor::shadowColor())?,
        label: srgb(&NSColor::labelColor())?,
        secondary_label: srgb(&NSColor::secondaryLabelColor())?,
        disabled_label: srgb(&NSColor::disabledControlTextColor())?,
        accent: srgb(&NSColor::controlAccentColor())?,
        focus: srgb(&NSColor::keyboardFocusIndicatorColor())?,
        switch_off: srgb(&NSColor::secondarySystemFillColor())?,
        switch_knob: srgb(&NSColor::alternateSelectedControlTextColor())?,
        success: srgb(&NSColor::systemGreenColor())?,
        warning: srgb(&NSColor::systemOrangeColor())?,
        error: srgb(&NSColor::systemRedColor())?,
        neutral: srgb(&NSColor::systemGrayColor())?,
    })
}

/// Resolves against the application's effective appearance (main thread).
///
/// The window surface is then replaced by what AppKit paints behind a native
/// window (see [`sample_window_surface`]); if that sample is not usable the
/// semantic `windowBackgroundColor` stays in place and the reason is logged.
pub fn resolve(mtm: MainThreadMarker) -> Option<Resolved> {
    let appearance = NSApplication::sharedApplication(mtm).effectiveAppearance();
    let resolved = resolve_in(&appearance)?;
    let sample = sample_window_surface(mtm, &appearance);
    if let Err(reason) = &sample {
        eprintln!(
            "APPEARANCE: window surface sample rejected ({reason}); using windowBackgroundColor"
        );
    }
    Some(resolved.with_sampled_surface(sample))
}

/// Why a window-surface sample was not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceError {
    /// AppKit could not create the window, view or bitmap, or the conversion.
    Unavailable,
    /// The bitmap is not 8-bit, chunky RGB or RGBA (or its sizes are inconsistent).
    UnsupportedLayout,
    /// The bitmap's colour space is not an RGB model, so its numbers cannot be
    /// interpreted as red, green and blue.
    UnsupportedColorSpace,
    /// The conversion did not produce an sRGB-tagged bitmap.
    ConversionNotSrgb,
    /// The sampled pixel is translucent (the sample would depend on what is behind it).
    NotOpaque,
    /// The sampled area is not one uniform colour.
    NotUniform,
}

impl std::fmt::Display for SurfaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unavailable => "AppKit could not render the sample",
            Self::UnsupportedLayout => "unsupported bitmap layout",
            Self::UnsupportedColorSpace => "bitmap colour space is not RGB",
            Self::ConversionNotSrgb => "conversion did not yield sRGB",
            Self::NotOpaque => "sample is not opaque",
            Self::NotUniform => "sample is not uniform",
        })
    }
}

/// The colour AppKit paints behind a standard window, as an sRGB colour.
///
/// A native window is not filled with the flat `windowBackgroundColor`; it shows
/// the `windowBackground` material (`NSVisualEffectView`), which is lighter in
/// Light and darker in Dark than the flat colour. Slint's renderer is opaque, so
/// the material cannot be placed behind it. Instead the material is rendered
/// once into a bitmap with the public `cacheDisplay` API and the result is used
/// as the window colour. Nothing is shown and nothing is read from the screen
/// (no Screen Recording permission).
///
/// Colour-space contract, established by measurement (see the docs):
/// * The bitmap is created in the sampling window's colour space
///   (`NSWindow.colorSpace`, the display's space by default), which
///   `NSBitmapImageRep.colorSpace` reports. Its bytes are numbers *in that
///   space*, not sRGB: for the same material they differ between spaces
///   (Dark: 40 in sRGB/P3, 44 in Adobe RGB, 30 in Generic RGB).
/// * Slint's software renderer presents 8-bit values through softbuffer as a
///   `DeviceRGB` image, which AppKit treats as sRGB (converting a bitmap to
///   `NSColorSpace.deviceRGB` returns sRGB-tagged data). So the correct
///   colour for Slint is the bitmap converted to sRGB, done explicitly here with
///   `bitmapImageRepByConvertingToColorSpace`. `colorAtX:y:` is not used: it
///   returns Generic RGB values, which are 2 (Light) and 13 (Dark) levels off.
/// * The sample must be opaque and uniform and the layout understood; otherwise
///   it is rejected and the caller keeps the semantic colour.
///
/// This is a static snapshot: it follows the appearance and Reduce Transparency
/// (re-sampled when they change) but not live wallpaper tinting or translucency.
/// Main thread only (AppKit views).
pub fn sample_window_surface(
    mtm: MainThreadMarker,
    appearance: &NSAppearance,
) -> Result<Rgba, SurfaceError> {
    sample_window_surface_in(mtm, appearance, None)
}

/// As [`sample_window_surface`], with the sampling window pinned to `space`
/// (`None`: the window's default, the display's colour space). The spaces are
/// per-window; no system or user preference is changed. Used by the native QA
/// probe to exercise the conversion with several source colour spaces.
pub fn sample_window_surface_in(
    mtm: MainThreadMarker,
    appearance: &NSAppearance,
    space: Option<&NSColorSpace>,
) -> Result<Rgba, SurfaceError> {
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(16.0, 16.0));
    // SAFETY: plain AppKit construction on the main thread; the window is never
    // ordered in, and `setReleasedWhenClosed(false)` keeps ARC the only owner.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            frame,
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setAppearance(Some(appearance));
    if let Some(space) = space {
        window.setColorSpace(Some(space));
    }
    let view = NSVisualEffectView::initWithFrame(mtm.alloc(), frame);
    view.setMaterial(NSVisualEffectMaterial::WindowBackground);
    view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    view.setState(NSVisualEffectState::Active);
    window.setContentView(Some(&view));
    let bounds = view.bounds();
    let bitmap = view
        .bitmapImageRepForCachingDisplayInRect(bounds)
        .ok_or(SurfaceError::Unavailable)?;
    view.cacheDisplayInRect_toBitmapImageRep(bounds, &bitmap);
    window.close();
    surface_from_bitmap(&bitmap)
}

/// Converts a rendered bitmap to sRGB and reads its (uniform, opaque) colour.
/// Independent of the thread and of how the bitmap was produced, so it is
/// unit-tested with synthetic bitmaps.
pub fn surface_from_bitmap(bitmap: &NSBitmapImageRep) -> Result<Rgba, SurfaceError> {
    // The numbers are only meaningful as RGB if the source space is an RGB model.
    if bitmap.colorSpace().colorSpaceModel() != NSColorSpaceModel::RGB {
        return Err(SurfaceError::UnsupportedColorSpace);
    }
    // Validate the source layout too, so an unsupported bitmap is never converted blindly.
    read_uniform_pixel(bitmap)?;
    let srgb_space = NSColorSpace::sRGBColorSpace();
    let converted = bitmap
        .bitmapImageRepByConvertingToColorSpace_renderingIntent(
            &srgb_space,
            NSColorRenderingIntent::Default,
        )
        .ok_or(SurfaceError::Unavailable)?;
    if !converted.colorSpace().isEqual(Some(&srgb_space)) {
        return Err(SurfaceError::ConversionNotSrgb);
    }
    read_uniform_pixel(&converted)
}

/// Reads an 8-bit chunky RGB or RGBA bitmap and returns the straight-alpha
/// colour if every pixel agrees with the centre pixel within two levels. Channel order is red, green, blue; alpha is last unless the bitmap
/// format says `AlphaFirst`; colour is un-premultiplied unless the format says
/// `AlphaNonpremultiplied`. `bitsPerPixel`, `bytesPerRow` and the buffer size
/// are validated before any byte is read.
fn read_uniform_pixel(bitmap: &NSBitmapImageRep) -> Result<Rgba, SurfaceError> {
    let format = bitmap.bitmapFormat();
    let samples =
        usize::try_from(bitmap.samplesPerPixel()).map_err(|_| SurfaceError::UnsupportedLayout)?;
    let has_alpha = bitmap.hasAlpha();
    let expected_samples = if has_alpha { 4 } else { 3 };
    let layout_ok = bitmap.bitsPerSample() == 8
        && bitmap.bitsPerPixel() == 8 * bitmap.samplesPerPixel()
        && samples == expected_samples
        && !format.contains(NSBitmapFormat::FloatingPointSamples)
        && !bitmap.isPlanar();
    if !layout_ok {
        return Err(SurfaceError::UnsupportedLayout);
    }
    let to_usize =
        |value: isize| usize::try_from(value).map_err(|_| SurfaceError::UnsupportedLayout);
    let (width, height, stride) = (
        to_usize(bitmap.pixelsWide())?,
        to_usize(bitmap.pixelsHigh())?,
        to_usize(bitmap.bytesPerRow())?,
    );
    let data = NonNull::new(bitmap.bitmapData()).ok_or(SurfaceError::Unavailable)?;
    let row_bytes = width
        .checked_mul(samples)
        .ok_or(SurfaceError::UnsupportedLayout)?;
    let total = stride
        .checked_mul(height)
        .ok_or(SurfaceError::UnsupportedLayout)?;
    if width == 0 || height == 0 || stride < row_bytes {
        return Err(SurfaceError::UnsupportedLayout);
    }
    let alpha_first = format.contains(NSBitmapFormat::AlphaFirst);
    let premultiplied = !format.contains(NSBitmapFormat::AlphaNonpremultiplied);
    // SAFETY: AppKit allocated at least `stride * height` bytes for this bitmap
    // (`total`, overflow-checked above), kept alive by `bitmap`; every offset
    // below is bounds-checked by slice indexing.
    let bytes = unsafe { std::slice::from_raw_parts(data.as_ptr(), total) };
    let read = |x: usize, y: usize| -> Rgba {
        let pixel = &bytes[y * stride + x * samples..][..samples];
        let (colour, alpha) = if has_alpha && alpha_first {
            ([pixel[1], pixel[2], pixel[3]], pixel[0])
        } else if has_alpha {
            ([pixel[0], pixel[1], pixel[2]], pixel[3])
        } else {
            ([pixel[0], pixel[1], pixel[2]], 255)
        };
        let unit = |byte: u8| f64::from(byte) / 255.0;
        let alpha = unit(alpha);
        let divisor = if has_alpha && premultiplied && alpha > 0.0 {
            alpha
        } else {
            1.0
        };
        Rgba {
            red: (unit(colour[0]) / divisor).min(1.0),
            green: (unit(colour[1]) / divisor).min(1.0),
            blue: (unit(colour[2]) / divisor).min(1.0),
            alpha,
        }
    };
    let centre = read(width / 2, height / 2);
    if centre.alpha < 0.999 {
        return Err(SurfaceError::NotOpaque);
    }
    let close = |a: Rgba, b: Rgba| {
        let tolerance = 2.0 / 255.0;
        (a.red - b.red).abs() <= tolerance
            && (a.green - b.green).abs() <= tolerance
            && (a.blue - b.blue).abs() <= tolerance
            && (a.alpha - b.alpha).abs() <= tolerance
    };
    // Every pixel of every row (the padding after `row_bytes` is not read).
    for y in 0..height {
        for x in 0..width {
            if !close(read(x, y), centre) {
                return Err(SurfaceError::NotUniform);
            }
        }
    }
    Ok(centre)
}

/// Applies the user's preference to the whole application. `System` clears the
/// override so macOS decides; Light and Dark pin the matching native
/// appearance, which also restyles the native window frame.
pub fn apply_preference(mtm: MainThreadMarker, preference: MacosAppearance) {
    let application = NSApplication::sharedApplication(mtm);
    // SAFETY: the name statics are AppKit constants valid for the whole process.
    let named = |name: &objc2_app_kit::NSAppearanceName| NSAppearance::appearanceNamed(name);
    match preference {
        MacosAppearance::System => application.setAppearance(None),
        MacosAppearance::Light => {
            application.setAppearance(named(unsafe { NSAppearanceNameAqua }).as_deref())
        }
        MacosAppearance::Dark => {
            application.setAppearance(named(unsafe { NSAppearanceNameDarkAqua }).as_deref())
        }
    }
}

impl Resolved {
    /// Adopts a window-surface sample, or keeps the semantic `windowBackgroundColor`
    /// when sampling failed.
    pub fn with_sampled_surface(self, sample: Result<Rgba, SurfaceError>) -> Self {
        match sample {
            Ok(surface) => self.with_surface(surface),
            Err(_) => self,
        }
    }

    /// Uses `surface` (an opaque colour) as the base of the window, sidebar and
    /// popup. Translucent fills, separators and cards are composited over it
    /// by the renderer, so they land on the same base a native window has.
    pub fn with_surface(mut self, surface: Rgba) -> Self {
        self.colors.window_background = surface;
        self.colors.sidebar_background = surface;
        self.colors.popup_background = surface;
        self
    }

    /// Converts the semantic colours into the shared Slint `NativePalette`.
    pub fn palette(&self) -> crate::NativePalette {
        use slint::{ModelRc, VecModel};
        let c = &self.colors;
        let levels = |colors: [slint::Color; 4]| ModelRc::new(VecModel::from(colors.to_vec()));
        let status = [c.success, c.warning, c.error, c.neutral];
        crate::NativePalette {
            window_bg: c.window_background.to_slint(),
            sidebar_bg: c.sidebar_background.to_slint(),
            card_bg: c.card_background.to_slint(),
            popup_bg: c.popup_background.to_slint(),
            input_bg: c.input_background.to_slint(),
            button_bg: c.button_background.to_slint(),
            border: c.separator.to_slint(),
            input_border: c.separator.to_slint(),
            plan_border: c.separator.to_slint(),
            track: c.track.to_slint(),
            flyout_divider: c.separator.to_slint(),
            hover: c.hover.to_slint(),
            pressed: c.pressed.to_slint(),
            nav_active: c.selection.to_slint(),
            nav_active_text: c.selection_text.to_slint(),
            popup_shadow: c.shadow.to_slint(),
            text_primary: c.label.to_slint(),
            text_secondary: c.secondary_label.to_slint(),
            text_muted: c.secondary_label.to_slint(),
            text_disabled: c.disabled_label.to_slint(),
            accent: c.accent.to_slint(),
            focus: c.focus.to_slint(),
            toggle_on_track: c.accent.to_slint(),
            toggle_on_track_hover: c.accent.to_slint(),
            toggle_off_track: c.switch_off.to_slint(),
            toggle_off_track_hover: c.track.to_slint(),
            toggle_off_border: c.separator.to_slint(),
            toggle_knob: c.switch_knob.to_slint(),
            level_bar: levels(status.map(Rgba::to_slint)),
            // Status text is always the primary label colour (neutral: secondary
            // label): system orange and red are meant for indicators and are too
            // faint for small text on a light background. The colour stays on
            // the bar, dot and chip; the percentage also turns semibold at
            // warning and critical (see QuotaRow), so the state is not carried
            // by colour alone.
            level_text: levels([c.label, c.label, c.label, c.secondary_label].map(Rgba::to_slint)),
            level_chip: levels(status.map(|color| color.with_alpha(0.16).to_slint())),
        }
    }
}

struct ObserverIvars {
    callback: Rc<dyn Fn()>,
}

define_class!(
    /// Key-value observer for `NSApplication.effectiveAppearance`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AUMAppearanceObserver"]
    #[ivars = ObserverIvars]
    struct AppearanceObserver;

    impl AppearanceObserver {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observe_value(
            &self,
            _key_path: Option<&NSString>,
            _object: Option<&AnyObject>,
            _change: Option<&NSDictionary<NSString, AnyObject>>,
            _context: *mut c_void,
        ) {
            (self.ivars().callback)();
        }
    }
);

type NotificationRegistration = (
    Retained<NSNotificationCenter>,
    Retained<ProtocolObject<dyn NSObjectProtocol>>,
);

/// Keeps every observer alive; dropping it removes all of them.
pub struct Observation {
    kvo: Option<(Retained<NSApplication>, Retained<AppearanceObserver>)>,
    registrations: Vec<NotificationRegistration>,
}

const EFFECTIVE_APPEARANCE_KEY: &str = "effectiveAppearance";

impl Drop for Observation {
    fn drop(&mut self) {
        if let Some((application, observer)) = self.kvo.take() {
            // SAFETY: registered with the same key path in `observe_changes`.
            unsafe {
                application.removeObserver_forKeyPath(
                    &observer,
                    &NSString::from_str(EFFECTIVE_APPEARANCE_KEY),
                );
            }
        }
        for (center, observer) in self.registrations.drain(..) {
            // SAFETY: each token was returned by the same centre.
            unsafe { center.removeObserver(observer.as_ref()) };
        }
    }
}

/// Calls `on_change` on the main thread when the appearance may have changed.
///
/// Sources, in order of authority:
/// * **Documented, authoritative:** key-value observing of
///   `NSApplication.effectiveAppearance` (fires for system Light/Dark changes,
///   accessibility appearance variants and explicit `NSApp.appearance`
///   changes), `NSSystemColorsDidChangeNotification` (system colours such as
///   the accent colour) and
///   `NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification`
///   (increase contrast, reduce transparency).
/// * **Undocumented, only an extra hint:** the distributed notifications
///   `AppleInterfaceThemeChangedNotification` and
///   `AppleColorPreferencesChangedNotification`. Correctness never depends on
///   them; the callback re-resolves and compares before repainting.
pub fn observe_changes(mtm: MainThreadMarker, on_change: impl Fn() + 'static) -> Observation {
    let on_change: Rc<dyn Fn()> = Rc::new(on_change);
    let queue = NSOperationQueue::mainQueue();
    let mut registrations = Vec::new();
    let mut register = |center: Retained<NSNotificationCenter>, name: &NSString| {
        let callback = on_change.clone();
        let block = RcBlock::new(move |_: NonNull<NSNotification>| callback());
        // SAFETY: the block runs on the main queue; it only captures
        // main-thread state and is removed again when `Observation` drops.
        let observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(name),
                None,
                Some(&queue),
                &block,
            )
        };
        registrations.push((center, observer));
    };
    // SAFETY (all three statics): AppKit constants.
    register(NSNotificationCenter::defaultCenter(), unsafe {
        NSSystemColorsDidChangeNotification
    });
    register(
        NSWorkspace::sharedWorkspace().notificationCenter(),
        unsafe { NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification },
    );
    let distributed: Retained<NSNotificationCenter> =
        NSDistributedNotificationCenter::defaultCenter().into_super();
    register(
        distributed.clone(),
        &NSString::from_str("AppleInterfaceThemeChangedNotification"),
    );
    register(
        distributed,
        &NSString::from_str("AppleColorPreferencesChangedNotification"),
    );

    let application = NSApplication::sharedApplication(mtm);
    let observer = mtm.alloc::<AppearanceObserver>().set_ivars(ObserverIvars {
        callback: on_change,
    });
    // SAFETY: plain NSObject initialisation of the defined subclass.
    let observer: Retained<AppearanceObserver> = unsafe { msg_send![super(observer), init] };
    // SAFETY: the observer outlives the registration (held by `Observation`,
    // which removes it before releasing it); the key path names a KVO-compliant
    // property of NSApplication.
    unsafe {
        application.addObserver_forKeyPath_options_context(
            &observer,
            &NSString::from_str(EFFECTIVE_APPEARANCE_KEY),
            NSKeyValueObservingOptions::empty(),
            std::ptr::null_mut(),
        );
    }
    Observation {
        kvo: Some((application, observer)),
        registrations,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn appearance(dark: bool) -> Retained<NSAppearance> {
        // SAFETY: AppKit constants.
        let name = unsafe {
            if dark {
                NSAppearanceNameDarkAqua
            } else {
                NSAppearanceNameAqua
            }
        };
        NSAppearance::appearanceNamed(name).unwrap()
    }

    #[test]
    fn light_and_dark_resolve_to_opposite_native_colours() {
        let light = resolve_in(&appearance(false)).unwrap();
        let dark = resolve_in(&appearance(true)).unwrap();
        assert!(light.light && !dark.light);
        assert!(light.colors.window_background.luminance() > 0.5);
        assert!(dark.colors.window_background.luminance() < 0.2);
        assert!(light.colors.label.luminance() < 0.2);
        assert!(dark.colors.label.luminance() > 0.8);
    }

    /// The owner's requirement: the card surface is subtly lighter than the
    /// window in both appearances, by about the same amount (no recessed cards).
    // --- window-surface sampling: extraction and colour-space conversion ---
    use objc2::AnyThread;
    use objc2_app_kit::{NSDeviceCMYKColorSpace, NSDeviceRGBColorSpace, NSDeviceWhiteColorSpace};
    use objc2_foundation::NSInteger;

    struct Layout {
        bits_per_sample: NSInteger,
        samples: NSInteger,
        alpha: bool,
        planar: bool,
        format: NSBitmapFormat,
    }

    impl Layout {
        fn rgba() -> Self {
            Self {
                bits_per_sample: 8,
                samples: 4,
                alpha: true,
                planar: false,
                format: NSBitmapFormat::empty(),
            }
        }
    }

    /// A 16x16 bitmap in `space` whose pixels are `fill(x, y)` (bytes in the
    /// layout's own order). `None` if AppKit rejects the layout.
    fn bitmap(
        layout: &Layout,
        name: &objc2_app_kit::NSColorSpaceName,
        space: Option<&NSColorSpace>,
        fill: impl Fn(usize, usize) -> [u8; 4],
    ) -> Option<Retained<NSBitmapImageRep>> {
        let bits = layout.bits_per_sample * layout.samples;
        // SAFETY: a null plane pointer asks AppKit to allocate the buffer.
        let created = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                16,
                16,
                layout.bits_per_sample,
                layout.samples,
                layout.alpha,
                layout.planar,
                name,
                layout.format,
                0,
                if layout.planar { 0 } else { bits },
            )
        }?;
        let rep = match space {
            Some(space) => created.bitmapImageRepByRetaggingWithColorSpace(space)?,
            None => created,
        };
        let stride = usize::try_from(rep.bytesPerRow()).ok()?;
        let samples = usize::try_from(layout.samples).ok()?;
        let data = rep.bitmapData();
        if data.is_null() || layout.planar || layout.bits_per_sample != 8 {
            return Some(rep);
        }
        for y in 0..16 {
            for x in 0..16 {
                let pixel = fill(x, y);
                for (i, byte) in pixel.iter().take(samples).enumerate() {
                    // SAFETY: inside the buffer AppKit allocated (16 rows of `stride`).
                    unsafe { *data.add(y * stride + x * samples + i) = *byte };
                }
            }
        }
        Some(rep)
    }

    fn rgb_name() -> &'static objc2_app_kit::NSColorSpaceName {
        // SAFETY: AppKit constant.
        unsafe { NSDeviceRGBColorSpace }
    }

    fn near(a: Rgba, b: Rgba, levels: f64) -> bool {
        let tolerance = levels / 255.0;
        (a.red - b.red).abs() <= tolerance
            && (a.green - b.green).abs() <= tolerance
            && (a.blue - b.blue).abs() <= tolerance
    }

    fn unit(r: u8, g: u8, b: u8) -> Rgba {
        Rgba {
            red: f64::from(r) / 255.0,
            green: f64::from(g) / 255.0,
            blue: f64::from(b) / 255.0,
            alpha: 1.0,
        }
    }

    #[test]
    fn rgba_bitmap_keeps_channel_order_and_opaque_alpha() {
        // Distinct channels expose any red/blue or alpha-position mix-up.
        let srgb = NSColorSpace::sRGBColorSpace();
        let rep = bitmap(&Layout::rgba(), rgb_name(), Some(&srgb), |_, _| {
            [200, 100, 50, 255]
        })
        .unwrap();
        let sample = surface_from_bitmap(&rep).unwrap();
        assert!(near(sample, unit(200, 100, 50), 1.0), "{sample:?}");
        assert_eq!(sample.alpha, 1.0);
    }

    #[test]
    fn alpha_first_and_nonpremultiplied_layouts_are_read_correctly() {
        let srgb = NSColorSpace::sRGBColorSpace();
        for format in [
            NSBitmapFormat::AlphaFirst,
            NSBitmapFormat::AlphaFirst | NSBitmapFormat::AlphaNonpremultiplied,
            NSBitmapFormat::AlphaNonpremultiplied,
        ] {
            let layout = Layout {
                format,
                ..Layout::rgba()
            };
            let alpha_first = format.contains(NSBitmapFormat::AlphaFirst);
            let rep = bitmap(&layout, rgb_name(), Some(&srgb), |_, _| {
                if alpha_first {
                    [255, 200, 100, 50]
                } else {
                    [200, 100, 50, 255]
                }
            })
            .unwrap();
            let sample = surface_from_bitmap(&rep).unwrap();
            assert!(
                near(sample, unit(200, 100, 50), 1.0),
                "{format:?}: {sample:?}"
            );
        }
    }

    #[test]
    fn rgb_without_alpha_is_opaque() {
        let srgb = NSColorSpace::sRGBColorSpace();
        let layout = Layout {
            samples: 3,
            alpha: false,
            ..Layout::rgba()
        };
        let rep = bitmap(&layout, rgb_name(), Some(&srgb), |_, _| [200, 100, 50, 0]).unwrap();
        let sample = surface_from_bitmap(&rep).unwrap();
        assert!(near(sample, unit(200, 100, 50), 1.0), "{sample:?}");
        assert_eq!(sample.alpha, 1.0);
    }

    #[test]
    fn translucent_sample_is_rejected_not_averaged_in() {
        let srgb = NSColorSpace::sRGBColorSpace();
        for alpha in [0u8, 128, 254] {
            // Premultiplied colour for the given alpha so the bitmap is valid.
            let premul = |c: u8| (u16::from(c) * u16::from(alpha) / 255) as u8;
            let rep = bitmap(&Layout::rgba(), rgb_name(), Some(&srgb), |_, _| {
                [premul(200), premul(100), premul(50), alpha]
            })
            .unwrap();
            assert_eq!(
                surface_from_bitmap(&rep).unwrap_err(),
                SurfaceError::NotOpaque,
                "alpha {alpha}"
            );
        }
    }

    #[test]
    fn unsupported_bitmap_layouts_are_rejected_before_any_read() {
        let srgb = NSColorSpace::sRGBColorSpace();
        // 16-bit samples.
        let sixteen = Layout {
            bits_per_sample: 16,
            ..Layout::rgba()
        };
        let rep = bitmap(&sixteen, rgb_name(), Some(&srgb), |_, _| [0; 4]).unwrap();
        assert_eq!(
            surface_from_bitmap(&rep).unwrap_err(),
            SurfaceError::UnsupportedLayout
        );
        // Floating-point samples.
        let float = Layout {
            bits_per_sample: 32,
            format: NSBitmapFormat::FloatingPointSamples,
            ..Layout::rgba()
        };
        let rep = bitmap(&float, rgb_name(), Some(&srgb), |_, _| [0; 4]).unwrap();
        assert_eq!(
            surface_from_bitmap(&rep).unwrap_err(),
            SurfaceError::UnsupportedLayout
        );
        // Planar storage.
        let planar = Layout {
            planar: true,
            ..Layout::rgba()
        };
        let rep = bitmap(&planar, rgb_name(), Some(&srgb), |_, _| [0; 4]).unwrap();
        assert_eq!(
            surface_from_bitmap(&rep).unwrap_err(),
            SurfaceError::UnsupportedLayout
        );
    }

    #[test]
    fn non_rgb_colour_spaces_are_rejected() {
        // Grey and CMYK numbers cannot be read as red, green and blue.
        let grey = Layout {
            samples: 2,
            ..Layout::rgba()
        };
        // SAFETY: AppKit constants.
        let grey_name = unsafe { NSDeviceWhiteColorSpace };
        let rep = bitmap(&grey, grey_name, None, |_, _| [128, 255, 0, 0]).unwrap();
        assert_eq!(
            surface_from_bitmap(&rep).unwrap_err(),
            SurfaceError::UnsupportedColorSpace
        );
        let cmyk = Layout {
            samples: 5,
            ..Layout::rgba()
        };
        let cmyk_name = unsafe { NSDeviceCMYKColorSpace };
        let rep = bitmap(&cmyk, cmyk_name, None, |_, _| [0; 4]).unwrap();
        assert_eq!(
            surface_from_bitmap(&rep).unwrap_err(),
            SurfaceError::UnsupportedColorSpace
        );
    }

    #[test]
    fn a_differing_pixel_anywhere_is_rejected() {
        // Positions the former five-point check never read: edges, the first and
        // last pixel, and an interior pixel next to the centre.
        let srgb = NSColorSpace::sRGBColorSpace();
        for odd in [
            (0, 0),
            (15, 15),
            (0, 15),
            (15, 0),
            (7, 0),
            (0, 8),
            (9, 8),
            (4, 11),
            (15, 7),
        ] {
            let rep = bitmap(&Layout::rgba(), rgb_name(), Some(&srgb), |x, y| {
                if (x, y) == odd {
                    [200, 200, 200, 255]
                } else {
                    [100, 100, 100, 255]
                }
            })
            .unwrap();
            assert_eq!(
                surface_from_bitmap(&rep).unwrap_err(),
                SurfaceError::NotUniform,
                "differing pixel at {odd:?}"
            );
        }
        // A translucent stray pixel is non-uniform too (alpha is compared).
        let rep = bitmap(&Layout::rgba(), rgb_name(), Some(&srgb), |x, y| {
            if (x, y) == (3, 12) {
                [50, 50, 50, 128]
            } else {
                [100, 100, 100, 255]
            }
        })
        .unwrap();
        assert_eq!(
            surface_from_bitmap(&rep).unwrap_err(),
            SurfaceError::NotUniform
        );
        // A difference within the two-level tolerance is still uniform.
        let rep = bitmap(&Layout::rgba(), rgb_name(), Some(&srgb), |x, y| {
            if (x, y) == (3, 12) {
                [101, 99, 100, 255]
            } else {
                [100, 100, 100, 255]
            }
        })
        .unwrap();
        assert!(surface_from_bitmap(&rep).is_ok());
    }

    #[test]
    fn rows_are_read_by_stride_and_padding_is_ignored() {
        // A 16x16 RGBA bitmap with 64 bytes of data per row but a wider stride:
        // the padding bytes differ and must be neither read as pixels nor fail.
        let srgb = NSColorSpace::sRGBColorSpace();
        let layout = Layout::rgba();
        // SAFETY: a null plane pointer asks AppKit to allocate the buffer.
        let created = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                16,
                16,
                8,
                4,
                true,
                false,
                rgb_name(),
                layout.format,
                96,
                32,
            )
        }
        .unwrap();
        let rep = created
            .bitmapImageRepByRetaggingWithColorSpace(&srgb)
            .unwrap();
        let stride = usize::try_from(rep.bytesPerRow()).unwrap();
        assert!(stride >= 96, "stride {stride}");
        let data = rep.bitmapData();
        for y in 0..16 {
            for i in 0..stride {
                let byte = if i < 64 {
                    [200u8, 100, 50, 255][i % 4]
                } else {
                    7
                };
                // SAFETY: inside the buffer AppKit allocated (16 rows of `stride`).
                unsafe { *data.add(y * stride + i) = byte };
            }
        }
        let sample = surface_from_bitmap(&rep).unwrap();
        assert!(near(sample, unit(200, 100, 50), 1.0), "{sample:?}");
    }

    #[test]
    fn non_uniform_sample_is_rejected() {
        let srgb = NSColorSpace::sRGBColorSpace();
        let rep = bitmap(&Layout::rgba(), rgb_name(), Some(&srgb), |x, y| {
            if (x, y) == (13, 13) {
                [10, 10, 10, 255]
            } else {
                [200, 200, 200, 255]
            }
        })
        .unwrap();
        assert_eq!(
            surface_from_bitmap(&rep).unwrap_err(),
            SurfaceError::NotUniform
        );
    }

    #[test]
    fn conversion_goes_through_the_bitmaps_own_colour_space() {
        // The same bytes mean different colours in different spaces; the result
        // must equal AppKit's own conversion of that colour to sRGB, and for a
        // saturated colour in a wide-gamut space it must differ from the raw bytes.
        let spaces = [
            NSColorSpace::sRGBColorSpace(),
            NSColorSpace::displayP3ColorSpace(),
            NSColorSpace::adobeRGB1998ColorSpace(),
            NSColorSpace::genericRGBColorSpace(),
        ];
        for space in spaces {
            for rgb in [[200u8, 100, 50], [246, 246, 246], [40, 40, 40]] {
                let rep = bitmap(&Layout::rgba(), rgb_name(), Some(&space), |_, _| {
                    [rgb[0], rgb[1], rgb[2], 255]
                })
                .unwrap();
                let sample = surface_from_bitmap(&rep).unwrap();
                let components = rgb.map(|c| f64::from(c) / 255.0);
                let mut channels = [components[0], components[1], components[2], 1.0];
                // SAFETY: four valid channels for an RGB space plus alpha.
                let expected = unsafe {
                    NSColor::colorWithColorSpace_components_count(
                        &space,
                        NonNull::new(channels.as_mut_ptr()).unwrap(),
                        4,
                    )
                };
                let expected = srgb(&expected).unwrap();
                assert!(
                    near(sample, expected, 1.5),
                    "{:?} {rgb:?}: {sample:?} vs {expected:?}",
                    space.localizedName()
                );
            }
        }
        let p3 = NSColorSpace::displayP3ColorSpace();
        let rep = bitmap(&Layout::rgba(), rgb_name(), Some(&p3), |_, _| {
            [200, 100, 50, 255]
        })
        .unwrap();
        assert!(
            !near(surface_from_bitmap(&rep).unwrap(), unit(200, 100, 50), 3.0),
            "a Display P3 bitmap must not be passed through as sRGB"
        );
    }

    #[test]
    fn colour_at_returns_generic_rgb_which_is_why_it_is_not_used() {
        // Regression guard for the measured 246 -> 248 / 40 -> 53 error.
        let space = NSColorSpace::sRGBColorSpace();
        let rep = bitmap(&Layout::rgba(), rgb_name(), Some(&space), |_, _| {
            [246, 246, 246, 255]
        })
        .unwrap();
        let color = rep.colorAtX_y(8, 8).unwrap();
        let via_color = srgb(&color).unwrap();
        let converted = surface_from_bitmap(&rep).unwrap();
        assert!(near(converted, unit(246, 246, 246), 1.0));
        assert!(
            !near(via_color, converted, 1.0),
            "colorAtX:y: now agrees with the explicit conversion; revisit the docs"
        );
    }

    #[test]
    fn failed_sample_keeps_the_semantic_window_background_in_both_appearances() {
        for dark in [false, true] {
            let resolved = resolve_in(&appearance(dark)).unwrap();
            for error in [
                SurfaceError::Unavailable,
                SurfaceError::UnsupportedLayout,
                SurfaceError::UnsupportedColorSpace,
                SurfaceError::ConversionNotSrgb,
                SurfaceError::NotOpaque,
                SurfaceError::NotUniform,
            ] {
                assert_eq!(resolved.clone().with_sampled_surface(Err(error)), resolved);
            }
            let surface = unit(120, 120, 120);
            let adopted = resolved.clone().with_sampled_surface(Ok(surface));
            assert_eq!(adopted.colors.window_background, surface);
        }
    }

    #[test]
    fn sampled_surface_replaces_only_the_three_window_surfaces() {
        let base = resolve_in(&appearance(false)).unwrap();
        // Any opaque grey stands in for the AppKit sample here.
        let surface = Rgba {
            red: 0.9,
            green: 0.9,
            blue: 0.9,
            alpha: 1.0,
        };
        let updated = base.clone().with_surface(surface);
        assert_eq!(updated.colors.window_background, surface);
        assert_eq!(updated.colors.sidebar_background, surface);
        assert_eq!(updated.colors.popup_background, surface);
        let mut restored = updated.clone();
        restored.colors.window_background = base.colors.window_background;
        restored.colors.sidebar_background = base.colors.sidebar_background;
        restored.colors.popup_background = base.colors.popup_background;
        assert_eq!(restored, base, "no other token may change");
    }

    #[test]
    fn cards_stay_raised_over_a_material_surface_in_both_appearances() {
        // The material is lighter than the flat colour in Light and darker in
        // Dark; model that by moving the flat base 10/255 each way.
        for dark in [false, true] {
            let resolved = resolve_in(&appearance(dark)).unwrap();
            let shift = if dark { -10.0 } else { 10.0 } / 255.0;
            let flat = resolved.colors.window_background;
            let surface = Rgba {
                red: flat.red + shift,
                green: flat.green + shift,
                blue: flat.blue + shift,
                alpha: 1.0,
            };
            let colors = resolved.with_surface(surface).colors;
            let card = colors.card_background.over(colors.window_background);
            let step = (card.red - surface.red) * 255.0;
            assert!(step > 5.0, "dark={dark}: card step {step} too faint");
        }
    }

    #[test]
    fn cards_are_equally_raised_in_light_and_dark() {
        let mut depth = Vec::new();
        for dark in [false, true] {
            let colors = resolve_in(&appearance(dark)).unwrap().colors;
            let card = colors.card_background.over(colors.window_background);
            let gap = card.luminance() - colors.window_background.luminance();
            let gray = |c: Rgba| (c.red + c.green + c.blue) / 3.0 * 255.0;
            let step = gray(card) - gray(colors.window_background);
            assert!(step > 10.0 && step < 30.0, "dark={dark}: step {step}");
            assert!(
                gap > 0.0,
                "dark={dark}: card is not lighter than the window"
            );
            depth.push(step);
        }
        assert!((depth[0] - depth[1]).abs() < 6.0, "{depth:?}");
    }

    #[test]
    fn semantic_tokens_come_from_the_matching_nscolor() {
        for dark in [false, true] {
            let appearance = appearance(dark);
            let resolved = resolve_in(&appearance).unwrap();
            let direct = |color: Retained<NSColor>| {
                let out = Rc::new(RefCell::new(None));
                let sink = out.clone();
                let block = RcBlock::new(move || *sink.borrow_mut() = srgb(&color));
                appearance.performAsCurrentDrawingAppearance(&block);
                out.borrow_mut().take().unwrap()
            };
            let c = &resolved.colors;
            assert_eq!(c.label, direct(NSColor::labelColor()));
            assert_eq!(c.secondary_label, direct(NSColor::secondaryLabelColor()));
            assert_eq!(c.separator, direct(NSColor::separatorColor()));
            assert_eq!(c.accent, direct(NSColor::controlAccentColor()));
            assert_eq!(c.success, direct(NSColor::systemGreenColor()));
            assert_eq!(c.error, direct(NSColor::systemRedColor()));
            assert_eq!(
                c.window_background,
                direct(NSColor::windowBackgroundColor())
            );
            assert_eq!(c.popup_background, c.window_background);
            assert_eq!(
                c.card_background,
                direct(if dark {
                    NSColor::systemFillColor()
                } else {
                    NSColor::controlBackgroundColor()
                })
            );
            assert_ne!(
                c.popup_background, c.card_background,
                "the dropdown popup surface stays distinct from raised Settings cards"
            );
        }
    }

    #[test]
    fn dynamic_colours_differ_between_appearances_and_keep_alpha() {
        let light = resolve_in(&appearance(false)).unwrap().colors;
        let dark = resolve_in(&appearance(true)).unwrap().colors;
        assert_ne!(light.label, dark.label);
        assert_ne!(light.window_background, dark.window_background);
        // The separator is translucent in both appearances.
        assert!(light.separator.alpha < 1.0 && light.separator.alpha > 0.0);
        assert!(dark.separator.alpha < 1.0 && dark.separator.alpha > 0.0);
        assert_eq!(
            light.separator.to_bytes()[3],
            (light.separator.alpha * 255.0).round() as u8
        );
    }

    #[test]
    fn colour_space_conversion_preserves_srgb_and_maps_display_p3() {
        let exact = srgb(&NSColor::colorWithSRGBRed_green_blue_alpha(
            0.2, 0.4, 0.6, 0.5,
        ))
        .unwrap();
        assert_eq!(exact.to_bytes(), [51, 102, 153, 128]);
        // Mid grey is identical in Display P3 and sRGB (same white point and curve).
        let grey = srgb(&NSColor::colorWithDisplayP3Red_green_blue_alpha(
            0.5, 0.5, 0.5, 1.0,
        ))
        .unwrap();
        assert_eq!(grey.to_bytes(), [128, 128, 128, 255]);
        // Fully saturated P3 red lies outside sRGB and is clamped, not wrapped.
        let red = srgb(&NSColor::colorWithDisplayP3Red_green_blue_alpha(
            1.0, 0.0, 0.0, 1.0,
        ))
        .unwrap();
        assert_eq!(red.to_bytes(), [255, 0, 0, 255]);
    }

    #[test]
    fn byte_conversion_rounds_and_clamps() {
        let color = Rgba {
            red: 1.2,
            green: -0.3,
            blue: 0.5,
            alpha: 0.25,
        };
        assert_eq!(color.to_bytes(), [255, 0, 128, 64]);
        assert_eq!(color.with_alpha(1.0).to_bytes()[3], 255);
    }

    #[test]
    fn palette_exposes_four_status_levels_and_native_text() {
        let resolved = resolve_in(&appearance(false)).unwrap();
        let palette = resolved.palette();
        use slint::Model;
        assert_eq!(palette.level_bar.row_count(), 4);
        assert_eq!(palette.level_text.row_count(), 4);
        // Status text is the label colour; only indicators carry the status colour.
        for level in 0..3 {
            assert_eq!(
                palette.level_text.row_data(level).unwrap(),
                resolved.colors.label.to_slint()
            );
            assert_eq!(
                palette.level_bar.row_data(level).unwrap(),
                [
                    resolved.colors.success,
                    resolved.colors.warning,
                    resolved.colors.error
                ][level]
                    .to_slint()
            );
        }
        assert_eq!(palette.level_chip.row_count(), 4);
        assert_eq!(palette.text_primary, resolved.colors.label.to_slint());
        // Chips are translucent versions of the semantic status colour.
        let chip = palette.level_chip.row_data(0).unwrap();
        assert!(chip.alpha() < 255);
    }

    #[test]
    fn appearance_classification_uses_appkit_matching_for_all_variants() {
        use objc2_app_kit::*;
        // SAFETY: AppKit constants.
        let names = unsafe {
            [
                (NSAppearanceNameAqua, Some(true)),
                (NSAppearanceNameAccessibilityHighContrastAqua, Some(true)),
                (NSAppearanceNameDarkAqua, Some(false)),
                (
                    NSAppearanceNameAccessibilityHighContrastDarkAqua,
                    Some(false),
                ),
            ]
        };
        for (name, expected) in names {
            let appearance = NSAppearance::appearanceNamed(name).unwrap();
            assert_eq!(classify(&appearance), expected, "{name}");
            // The accessibility variants resolve real colours too.
            assert_eq!(resolve_in(&appearance).map(|r| r.light), expected, "{name}");
        }
    }

    /// Slint resolves fonts through fontique. Naming the family AppKit reports
    /// (".AppleSystemUIFont") cannot work: fontique does not know it. The
    /// supported route is Slint's built-in fallback to the generic system UI
    /// family, which fontique maps to the CoreText "System Font" (San Francisco).
    #[test]
    fn slint_font_fallback_reaches_the_system_font_not_helvetica() {
        use fontique::{Collection, CollectionOptions, GenericFamily, SourceKind};
        let mut collection = Collection::new(CollectionOptions::default());
        assert!(
            collection.family_by_name(".AppleSystemUIFont").is_none(),
            "AppKit's private family name must not be used as a Slint family"
        );
        let ids: Vec<_> = collection
            .generic_families(GenericFamily::SystemUi)
            .collect();
        assert!(!ids.is_empty(), "no generic system UI family");
        let family = collection.family(ids[0]).unwrap();
        let paths: Vec<String> = family
            .fonts()
            .iter()
            .filter_map(|font| match font.source().kind {
                SourceKind::Path(ref path) => Some(path.display().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            paths
                .iter()
                .any(|path| path.starts_with("/System/Library/Fonts/SFNS")),
            "{paths:?}"
        );
        // The second Slint fallback (sans-serif) is Helvetica, so a failed
        // system-font lookup would be visible as a different face.
        let sans: Vec<_> = collection
            .generic_families(GenericFamily::SansSerif)
            .collect();
        let sans_name = collection.family(sans[0]).unwrap().name().to_string();
        assert_eq!(sans_name, "Helvetica");
    }
}
