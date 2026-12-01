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
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSColor,
    NSColorSpace, NSSystemColorsDidChangeNotification, NSWorkspace,
    NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSDictionary, NSDistributedNotificationCenter,
    NSKeyValueObservingOptions, NSNotification, NSNotificationCenter, NSObject,
    NSObjectNSKeyValueObserverRegistration, NSObjectProtocol, NSOperationQueue, NSString,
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
    let out: Rc<RefCell<Option<Colors>>> = Rc::new(RefCell::new(None));
    let sink = out.clone();
    let block = RcBlock::new(move || {
        *sink.borrow_mut() = read_colors();
    });
    appearance.performAsCurrentDrawingAppearance(&block);
    let colors = out.borrow_mut().take()?;
    Some(Resolved {
        light: classify(appearance)?,
        colors,
    })
}

fn read_colors() -> Option<Colors> {
    // One NSColor semantic role per token. Nothing here is a literal colour.
    Some(Colors {
        window_background: srgb(&NSColor::windowBackgroundColor())?,
        sidebar_background: srgb(&NSColor::windowBackgroundColor())?,
        card_background: srgb(&NSColor::controlBackgroundColor())?,
        input_background: srgb(&NSColor::textBackgroundColor())?,
        button_background: srgb(&NSColor::controlColor())?,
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
pub fn resolve(mtm: MainThreadMarker) -> Option<Resolved> {
    let appearance = NSApplication::sharedApplication(mtm).effectiveAppearance();
    resolve_in(&appearance)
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

/// Keeps every observer alive; dropping it removes all of them.
pub struct Observation {
    kvo: Option<(Retained<NSApplication>, Retained<AppearanceObserver>)>,
    registrations: Vec<(
        Retained<NSNotificationCenter>,
        Retained<ProtocolObject<dyn NSObjectProtocol>>,
    )>,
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
