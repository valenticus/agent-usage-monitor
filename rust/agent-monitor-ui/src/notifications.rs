//! Windows toast notifications with AUM's own identity, for an unpackaged
//! Win32 app.
//!
//! Windows shows a toast's sender name and header icon from the app's
//! AppUserModelID (AUMID). An unpackaged app declares that identity per user
//! under `HKCU\Software\Classes\AppUserModelId\<AUMID>` (`DisplayName`,
//! `IconUri`) — the same registration the Windows App SDK's
//! `AppNotificationManager` and the Windows Community Toolkit write for
//! unpackaged apps. AUM writes only that key and one PNG of its static mark
//! in its own data folder. Sign-in launch is managed separately by
//! `autostart.rs` and is disabled by default.
//! Delivery goes through `ToastNotificationManager`, so the Notification
//! Center, Do Not Disturb / Focus and the per-app notification switch apply.
//!
//! Packaged (MSIX / Microsoft Store): the package already gives the process an
//! AUMID (`<PackageFamilyName>!AgentUsageMonitor`) with the manifest's display
//! name and logo. Nothing is registered, no explicit AUMID is set (it would
//! override the package identity) and the default notifier is used.

#[cfg(target_os = "macos")]
use objc2::define_class;
#[cfg(target_os = "macos")]
use objc2_foundation::{NSObject, NSObjectProtocol};
#[cfg(target_os = "macos")]
use objc2_user_notifications::{
    UNAlertStyle, UNNotificationPresentationOptions, UNNotificationSettings,
    UNUserNotificationCenterDelegate,
};

#[cfg(windows)]
pub const APP_USER_MODEL_ID: &str = "Valenticus.AgentUsageMonitor";
#[cfg(windows)]
pub const DISPLAY_NAME: &str = "AgentUsageMonitor";
#[cfg(windows)]
const ICON_FILE: &str = "notification-icon.png";
/// The static AUM mark at 256 px, encoded by `build.rs`.
#[cfg(windows)]
const ICON_PNG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/notification-icon.png"));

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MacAuthorization {
    NotDetermined,
    Denied,
    Authorized,
    Provisional,
    Ephemeral,
    Unavailable,
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MacNotificationAction {
    Deliver,
    RequestPermission,
    Suppress,
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacNotificationStatus {
    Accepted,
    PermissionPending,
    PermissionRequestRequired,
    PermissionRequired,
    Denied,
    BannersDisabled,
    PresentationDisabled,
    Unavailable,
    /// The native permission request itself failed (error, or dismissed
    /// without any decision); the user has not denied anything.
    RequestFailed,
    Failed,
    Duplicate,
}

#[cfg(target_os = "macos")]
define_class!(
    // SAFETY: NSObject has no subclassing requirements and the class has no ivars or Drop impl.
    #[unsafe(super = NSObject)]
    #[thread_kind = objc2::MainThreadOnly]
    #[name = "AUMUserNotificationDelegate"]
    struct MacNotificationDelegate;

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for MacNotificationDelegate {}

    // SAFETY: This optional callback matches Apple's Objective-C protocol signature.
    unsafe impl UNUserNotificationCenterDelegate for MacNotificationDelegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn user_notification_center_will_present_notification_with_completion_handler(
            &self,
            center: &objc2_user_notifications::UNUserNotificationCenter,
            _notification: &objc2_user_notifications::UNNotification,
            completion_handler: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            let completion_handler = completion_handler.copy();
            let settings_handler =
                block2::RcBlock::new(move |settings: std::ptr::NonNull<UNNotificationSettings>| {
                    let settings = unsafe { settings.as_ref() };
                    let options = mac_foreground_options(
                        mac_authorization(settings.authorizationStatus()),
                        settings.alertSetting()
                            == objc2_user_notifications::UNNotificationSetting::Enabled,
                        settings.alertStyle(),
                        settings.notificationCenterSetting()
                            == objc2_user_notifications::UNNotificationSetting::Enabled,
                        mac_sound_enabled(settings.soundSetting()),
                    );
                    completion_handler.call((options,));
                });
            center.getNotificationSettingsWithCompletionHandler(&settings_handler);
        }
    }
);

#[cfg(target_os = "macos")]
thread_local! {
    // UNUserNotificationCenter.delegate is weak. Keep its delegate strongly owned on
    // the main thread for the full event-loop lifetime.
    static MACOS_NOTIFICATION_DELEGATE: std::cell::RefCell<Option<objc2::rc::Retained<MacNotificationDelegate>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(target_os = "macos")]
type InFlightSet = std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>;

#[cfg(target_os = "macos")]
static MACOS_IN_FLIGHT: std::sync::OnceLock<InFlightSet> = std::sync::OnceLock::new();

#[cfg(target_os = "macos")]
struct NotificationReservation {
    identifier: String,
    in_flight: InFlightSet,
}

#[cfg(target_os = "macos")]
impl NotificationReservation {
    fn acquire(identifier: &str, in_flight: InFlightSet) -> Option<Self> {
        let inserted = in_flight
            .lock()
            .is_ok_and(|mut ids| reserve_notification_in(&mut ids, identifier));
        inserted.then(|| Self {
            identifier: identifier.to_owned(),
            in_flight,
        })
    }

    fn finish<T>(self, completion: impl FnOnce() -> T) -> T {
        let result = completion();
        drop(self);
        result
    }
}

#[cfg(target_os = "macos")]
impl Drop for NotificationReservation {
    fn drop(&mut self) {
        if let Ok(mut ids) = self.in_flight.lock() {
            ids.remove(&self.identifier);
        }
    }
}

#[cfg(target_os = "macos")]
fn macos_in_flight_set() -> InFlightSet {
    MACOS_IN_FLIGHT
        .get_or_init(|| std::sync::Arc::new(std::sync::Mutex::new(Default::default())))
        .clone()
}

#[cfg(target_os = "macos")]
fn install_macos_notification_delegate(
    center: &objc2_user_notifications::UNUserNotificationCenter,
) -> bool {
    use objc2::MainThreadOnly;
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_foundation::MainThreadMarker;

    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    MACOS_NOTIFICATION_DELEGATE.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            let allocated = MacNotificationDelegate::alloc(mtm);
            // SAFETY: NSObject's inherited init initializes this ivar-free subclass.
            let delegate: Retained<MacNotificationDelegate> =
                unsafe { objc2::msg_send![allocated, init] };
            *slot = Some(delegate);
        }
        if let Some(delegate) = slot.as_ref() {
            center.setDelegate(Some(ProtocolObject::from_ref(&**delegate)));
            true
        } else {
            false
        }
    })
}

#[cfg(target_os = "macos")]
fn mac_notification_action(
    authorization: MacAuthorization,
    explicitly_requested: bool,
) -> MacNotificationAction {
    match authorization {
        MacAuthorization::Authorized
        | MacAuthorization::Provisional
        | MacAuthorization::Ephemeral => MacNotificationAction::Deliver,
        MacAuthorization::NotDetermined if explicitly_requested => {
            MacNotificationAction::RequestPermission
        }
        MacAuthorization::NotDetermined
        | MacAuthorization::Denied
        | MacAuthorization::Unavailable => MacNotificationAction::Suppress,
    }
}

#[cfg(target_os = "macos")]
fn mac_authorization(status: objc2_user_notifications::UNAuthorizationStatus) -> MacAuthorization {
    use objc2_user_notifications::UNAuthorizationStatus as Status;
    match status {
        Status::NotDetermined => MacAuthorization::NotDetermined,
        Status::Denied => MacAuthorization::Denied,
        Status::Authorized => MacAuthorization::Authorized,
        Status::Provisional => MacAuthorization::Provisional,
        Status::Ephemeral => MacAuthorization::Ephemeral,
        _ => MacAuthorization::Unavailable,
    }
}

#[cfg(target_os = "macos")]
fn mac_status_for_settings(
    authorization: MacAuthorization,
    explicitly_requested: bool,
    alerts_enabled: bool,
    notification_center_enabled: bool,
) -> MacNotificationStatus {
    match mac_notification_action(authorization, explicitly_requested) {
        MacNotificationAction::RequestPermission => {
            MacNotificationStatus::PermissionRequestRequired
        }
        MacNotificationAction::Suppress => match authorization {
            MacAuthorization::Denied => MacNotificationStatus::Denied,
            MacAuthorization::Unavailable => MacNotificationStatus::Unavailable,
            MacAuthorization::NotDetermined => MacNotificationStatus::PermissionRequired,
            _ => MacNotificationStatus::Unavailable,
        },
        MacNotificationAction::Deliver if alerts_enabled => MacNotificationStatus::Accepted,
        MacNotificationAction::Deliver if notification_center_enabled => {
            MacNotificationStatus::BannersDisabled
        }
        MacNotificationAction::Deliver => MacNotificationStatus::PresentationDisabled,
    }
}

/// Outcome of a permission request that did not grant access, decided from
/// the authorization state macOS reports afterwards: only a recorded denial is
/// a user denial. An error with nothing decided is a failed request.
#[cfg(target_os = "macos")]
fn mac_status_after_unsuccessful_request(current: MacNotificationStatus) -> MacNotificationStatus {
    match current {
        MacNotificationStatus::Denied => MacNotificationStatus::Denied,
        MacNotificationStatus::Accepted
        | MacNotificationStatus::BannersDisabled
        | MacNotificationStatus::PresentationDisabled => current,
        MacNotificationStatus::Unavailable => MacNotificationStatus::Unavailable,
        _ => MacNotificationStatus::RequestFailed,
    }
}

#[cfg(target_os = "macos")]
fn mac_status_is_schedulable(status: MacNotificationStatus) -> bool {
    matches!(
        status,
        MacNotificationStatus::Accepted | MacNotificationStatus::BannersDisabled
    )
}

#[cfg(target_os = "macos")]
fn mac_scheduling_result(
    authorization_status: MacNotificationStatus,
    scheduling_accepted: bool,
) -> MacNotificationStatus {
    if scheduling_accepted {
        authorization_status
    } else {
        MacNotificationStatus::Failed
    }
}

#[cfg(target_os = "macos")]
fn mac_foreground_options(
    authorization: MacAuthorization,
    alerts_enabled: bool,
    alert_style: UNAlertStyle,
    notification_center_enabled: bool,
    sound_enabled: bool,
) -> UNNotificationPresentationOptions {
    if !matches!(
        authorization,
        MacAuthorization::Authorized | MacAuthorization::Provisional | MacAuthorization::Ephemeral
    ) {
        return UNNotificationPresentationOptions::empty();
    }
    let mut options = UNNotificationPresentationOptions::empty();
    if alerts_enabled {
        match alert_style {
            UNAlertStyle::Banner => options |= UNNotificationPresentationOptions::Banner,
            UNAlertStyle::Alert => {
                #[allow(deprecated)]
                {
                    options |= UNNotificationPresentationOptions::Alert;
                }
            }
            _ => {}
        }
    }
    if notification_center_enabled {
        options |= UNNotificationPresentationOptions::List;
    }
    if sound_enabled {
        options |= UNNotificationPresentationOptions::Sound;
    }
    options
}

/// Installs the delegate before app work begins. Must be called from the main
/// thread while the Slint event loop is alive.
#[cfg(target_os = "macos")]
pub fn initialize_macos() -> bool {
    use objc2_user_notifications::UNUserNotificationCenter;

    if !has_main_bundle_identity() {
        return false;
    }
    install_macos_notification_delegate(&UNUserNotificationCenter::currentNotificationCenter())
}

/// Detaches an installed delegate before releasing AUM's strong ownership.
#[cfg(target_os = "macos")]
pub fn shutdown_macos() {
    if objc2_foundation::MainThreadMarker::new().is_some() {
        clear_macos_notification_delegate(|| {
            objc2_user_notifications::UNUserNotificationCenter::currentNotificationCenter()
                .setDelegate(None);
        });
    }
}

#[cfg(target_os = "macos")]
fn clear_macos_notification_delegate(detach: impl FnOnce()) {
    let installed = MACOS_NOTIFICATION_DELEGATE.with(|slot| slot.borrow_mut().take());
    if let Some(_delegate) = installed {
        detach();
    }
}

/// Delivers only when the system has already authorized alerts. Rejected
/// requests report failure without committing the shared AlertEngine candidate.
#[cfg(target_os = "macos")]
pub fn show_macos<Recheck: FnOnce()>(
    title: String,
    message: String,
    identifier: String,
    scope: String,
    completion: impl FnOnce(MacNotificationStatus) -> Option<Recheck> + Send + 'static,
) {
    if !has_main_bundle_identity() {
        let _ = completion(MacNotificationStatus::Unavailable);
        return;
    }
    let Some(reservation) = NotificationReservation::acquire(&scope, macos_in_flight_set()) else {
        let _ = completion(MacNotificationStatus::Duplicate);
        return;
    };
    check_macos_authorization(false, move |status, sound_enabled| {
        if mac_status_is_schedulable(status) {
            schedule_macos_notification(
                &title,
                &message,
                &identifier,
                sound_enabled,
                move |result| {
                    let result =
                        mac_scheduling_result(status, result == MacNotificationStatus::Accepted);
                    if let Some(recheck) = reservation.finish(|| completion(result)) {
                        recheck();
                    }
                },
            );
        } else {
            let _ = reservation.finish(|| completion(status));
        }
    });
}

/// Explicit Settings action: the only path allowed to request authorization.
/// The callback reports scheduling acceptance, not user-visible delivery.
#[cfg(target_os = "macos")]
pub fn request_test_macos(
    title: String,
    message: String,
    identifier: String,
    completion: impl FnOnce(MacNotificationStatus) + Send + 'static,
    authorized: impl FnOnce() + Send + 'static,
    permission_pending: impl FnOnce() + Send + 'static,
) {
    let completion = once_slot(completion);
    let authorized = once_slot(authorized);
    let permission_pending = once_slot(permission_pending);
    if !has_main_bundle_identity() {
        if let Some(cb) = take_once(&completion) {
            cb(MacNotificationStatus::Unavailable);
        }
        return;
    }
    let Some(reservation) = NotificationReservation::acquire(&identifier, macos_in_flight_set())
    else {
        if let Some(cb) = take_once(&completion) {
            cb(MacNotificationStatus::Duplicate);
        }
        return;
    };
    check_macos_authorization(true, move |status, sound_enabled| match status {
        MacNotificationStatus::Accepted | MacNotificationStatus::BannersDisabled => {
            schedule_test_macos(
                &title,
                &message,
                &identifier,
                sound_enabled,
                status,
                reservation,
                completion,
                authorized,
            );
        }
        MacNotificationStatus::PermissionRequestRequired => {
            request_macos_authorization(
                move |granted| {
                    check_macos_authorization(false, move |status, sound_enabled| {
                        if granted && mac_status_is_schedulable(status) {
                            schedule_test_macos(
                                &title,
                                &message,
                                &identifier,
                                sound_enabled,
                                status,
                                reservation,
                                completion,
                                authorized,
                            );
                        } else {
                            let result = if granted {
                                status
                            } else {
                                mac_status_after_unsuccessful_request(status)
                            };
                            reservation.finish(|| {
                                if let Some(cb) = take_once(&completion) {
                                    cb(result);
                                }
                            });
                            if granted && let Some(cb) = take_once(&authorized) {
                                cb();
                            }
                        }
                    });
                },
                move || {
                    if let Some(cb) = take_once(&permission_pending) {
                        cb();
                    }
                },
            );
        }
        other => {
            reservation.finish(|| {
                if let Some(cb) = take_once(&completion) {
                    cb(other);
                }
            });
        }
    });
}

#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
fn schedule_test_macos(
    title: &str,
    message: &str,
    identifier: &str,
    sound_enabled: bool,
    status: MacNotificationStatus,
    reservation: NotificationReservation,
    completion: OnceSlot<impl FnOnce(MacNotificationStatus) + Send + 'static>,
    authorized: OnceSlot<impl FnOnce() + Send + 'static>,
) {
    schedule_macos_notification(title, message, identifier, sound_enabled, move |result| {
        let result = mac_scheduling_result(status, result == MacNotificationStatus::Accepted);
        reservation.finish(|| {
            if let Some(cb) = take_once(&completion) {
                cb(result);
            }
        });
        if let Some(cb) = take_once(&authorized) {
            cb();
        }
    });
}

/// Read-only authorization snapshot for Settings. Never prompts and never
/// schedules anything; used when Settings opens or the app becomes active.
#[cfg(target_os = "macos")]
pub fn refresh_macos_authorization(
    completion: impl FnOnce(MacNotificationStatus) + Send + 'static,
) {
    if !has_main_bundle_identity() {
        completion(MacNotificationStatus::Unavailable);
        return;
    }
    check_macos_authorization(false, move |status, _| completion(status));
}

/// Explicit user action: the notifications switch was turned on. This is the
/// only non-test path that may show the system permission prompt, and it
/// schedules no notification. `pending` fires when the prompt is shown.
#[cfg(target_os = "macos")]
pub fn request_enable_macos(
    completion: impl FnOnce(MacNotificationStatus) + Send + 'static,
    pending: impl FnOnce() + Send + 'static,
) {
    if !has_main_bundle_identity() {
        completion(MacNotificationStatus::Unavailable);
        return;
    }
    check_macos_authorization(true, move |status, _| match status {
        MacNotificationStatus::PermissionRequestRequired => {
            request_macos_authorization(
                move |granted| {
                    if granted {
                        check_macos_authorization(false, move |status, _| completion(status));
                    } else {
                        check_macos_authorization(false, move |status, _| {
                            completion(mac_status_after_unsuccessful_request(status));
                        });
                    }
                },
                pending,
            );
        }
        other => completion(other),
    });
}

#[cfg(target_os = "macos")]
fn check_macos_authorization(
    explicitly_requested: bool,
    callback: impl FnOnce(MacNotificationStatus, bool) + Send + 'static,
) {
    use objc2_user_notifications::{UNNotificationSettings, UNUserNotificationCenter};

    let callback = once_slot(callback);
    let block = block2::RcBlock::new(move |settings: std::ptr::NonNull<UNNotificationSettings>| {
        let settings = unsafe { settings.as_ref() };
        let authorization = mac_authorization(settings.authorizationStatus());
        let alerts_enabled =
            settings.alertSetting() == objc2_user_notifications::UNNotificationSetting::Enabled;
        let alerts_enabled = alerts_enabled && settings.alertStyle() != UNAlertStyle::None;
        let notification_center_enabled = settings.notificationCenterSetting()
            == objc2_user_notifications::UNNotificationSetting::Enabled;
        let sound_enabled = mac_sound_enabled(settings.soundSetting());
        let status = mac_status_for_settings(
            authorization,
            explicitly_requested,
            alerts_enabled,
            notification_center_enabled,
        );
        if let Some(cb) = take_once(&callback) {
            cb(status, sound_enabled);
        }
    });
    UNUserNotificationCenter::currentNotificationCenter()
        .getNotificationSettingsWithCompletionHandler(&block);
}

#[cfg(target_os = "macos")]
fn mac_sound_enabled(setting: objc2_user_notifications::UNNotificationSetting) -> bool {
    setting == objc2_user_notifications::UNNotificationSetting::Enabled
}

#[cfg(target_os = "macos")]
fn request_macos_authorization(
    completion: impl FnOnce(bool) + Send + 'static,
    pending: impl FnOnce() + Send + 'static,
) {
    use objc2::runtime::Bool;
    use objc2_foundation::NSError;
    use objc2_user_notifications::{UNAuthorizationOptions, UNUserNotificationCenter};

    static REQUEST_PENDING: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    if !begin_permission_request(&REQUEST_PENDING, pending) {
        return;
    }
    let completion = once_slot(completion);
    let completion_for_system = completion.clone();
    let response = block2::RcBlock::new(move |granted: Bool, error: *mut NSError| {
        REQUEST_PENDING.store(false, std::sync::atomic::Ordering::Release);
        if let Some(cb) = take_once(&completion_for_system) {
            cb(granted.as_bool() && error.is_null());
        }
    });
    UNUserNotificationCenter::currentNotificationCenter()
        .requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &response,
        );
}

#[cfg(target_os = "macos")]
fn try_begin_permission_request(pending: &std::sync::atomic::AtomicBool) -> bool {
    pending
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        )
        .is_ok()
}

#[cfg(target_os = "macos")]
fn begin_permission_request(
    pending: &std::sync::atomic::AtomicBool,
    on_started: impl FnOnce(),
) -> bool {
    if !try_begin_permission_request(pending) {
        return false;
    }
    on_started();
    true
}

#[cfg(target_os = "macos")]
type OnceSlot<F> = std::sync::Arc<std::sync::Mutex<Option<F>>>;
#[cfg(target_os = "macos")]
fn once_slot<F>(callback: F) -> OnceSlot<F> {
    std::sync::Arc::new(std::sync::Mutex::new(Some(callback)))
}
#[cfg(target_os = "macos")]
fn take_once<F>(slot: &OnceSlot<F>) -> Option<F> {
    slot.lock().ok()?.take()
}

#[cfg(target_os = "macos")]
fn reserve_notification_in(
    in_flight: &mut std::collections::HashSet<String>,
    identifier: &str,
) -> bool {
    in_flight.insert(identifier.to_owned())
}

#[cfg(target_os = "macos")]
fn has_main_bundle_identity() -> bool {
    use objc2_foundation::NSBundle;
    NSBundle::mainBundle()
        .bundleIdentifier()
        .is_some_and(|identifier| identifier.length() > 0)
}

#[cfg(target_os = "macos")]
fn schedule_macos_notification(
    title: &str,
    message: &str,
    identifier: &str,
    sound_enabled: bool,
    completion: impl FnOnce(MacNotificationStatus) + Send + 'static,
) {
    use objc2_foundation::{NSError, NSString};
    use objc2_user_notifications::{
        UNMutableNotificationContent, UNNotificationRequest, UNNotificationSound,
        UNUserNotificationCenter,
    };

    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(message));
    let sound = if sound_enabled {
        Some(UNNotificationSound::defaultSound())
    } else {
        None
    };
    content.setSound(sound.as_deref());
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(identifier),
        &content,
        None,
    );
    let callback = once_slot(completion);
    let callback_for_system = callback.clone();
    let completion = block2::RcBlock::new(move |error: *mut NSError| {
        let status = if error.is_null() {
            eprintln!("NOTIFY: macOS notification scheduling accepted");
            MacNotificationStatus::Accepted
        } else {
            eprintln!("NOTIFY: macOS notification scheduling rejected");
            MacNotificationStatus::Failed
        };
        if let Some(cb) = take_once(&callback_for_system) {
            cb(status);
        }
    });
    UNUserNotificationCenter::currentNotificationCenter()
        .addNotificationRequest_withCompletionHandler(&request, Some(&completion));
}

/// Declares the app identity for this process and the current user. Safe to
/// call on every start: the registry values and PNG are rewritten in place.
#[cfg(windows)]
pub fn register_identity() -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

    match crate::packaged::state() {
        crate::packaged::PackageState::Unpackaged => {}
        // The package provides the identity; nothing is registered.
        crate::packaged::PackageState::Packaged => return Ok(()),
        // Never write the unpackaged registration without confirmed identity.
        crate::packaged::PackageState::Unknown => {
            return Err("package identity unknown; AUMID registration skipped".into());
        }
    }
    let aumid = wide(APP_USER_MODEL_ID);
    let result = unsafe { SetCurrentProcessExplicitAppUserModelID(aumid.as_ptr()) };
    if result < 0 {
        return Err(format!(
            "SetCurrentProcessExplicitAppUserModelID failed: 0x{:08X}",
            result as u32
        ));
    }
    let icon = write_icon_png()?;
    let key = format!(r"Software\Classes\AppUserModelId\{APP_USER_MODEL_ID}");
    set_registry_string(&key, "DisplayName", DISPLAY_NAME)?;
    set_registry_string(&key, "IconUri", &icon.to_string_lossy())?;
    Ok(())
}

/// Shows one toast. `tag` replaces an earlier toast with the same tag in the
/// Notification Center instead of stacking duplicates.
#[cfg(windows)]
pub fn show(title: &str, message: &str, duration_seconds: u16, tag: &str) -> Result<(), String> {
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{
        NotificationSetting, ToastNotification, ToastNotificationManager,
    };
    use windows::core::HSTRING;

    let duration = if duration_seconds > 10 {
        "long"
    } else {
        "short"
    };
    let packaged = crate::packaged::is_packaged();
    // Packaged toasts take their logo from the package manifest.
    let logo = crate::settings::settings_directory().map(|directory| directory.join(ICON_FILE));
    let logo_element = if let Some(logo) = logo.filter(|logo| !packaged && logo.is_file()) {
        format!(
            r#"<image placement="appLogoOverride" src="{}"/>"#,
            escape_xml(&file_uri(&logo))
        )
    } else {
        String::new()
    };
    let payload = format!(
        r#"<toast duration="{duration}"><visual><binding template="ToastGeneric"><text hint-maxLines="2">{}</text><text>{}</text>{logo_element}</binding></visual></toast>"#,
        escape_xml(title),
        escape_xml(message),
    );

    let document = XmlDocument::new().map_err(|error| format!("XmlDocument: {error}"))?;
    document
        .LoadXml(&HSTRING::from(payload))
        .map_err(|error| format!("toast XML: {error}"))?;
    let toast = ToastNotification::CreateToastNotification(&document)
        .map_err(|error| format!("CreateToastNotification: {error}"))?;
    let tag: String = tag.chars().take(64).collect();
    // Tag + Group is the toast's key in the Notification Center.
    toast
        .SetTag(&HSTRING::from(tag))
        .map_err(|error| format!("SetTag: {error}"))?;
    toast
        .SetGroup(&HSTRING::from("aum"))
        .map_err(|error| format!("SetGroup: {error}"))?;
    let notifier = if packaged {
        ToastNotificationManager::CreateToastNotifier()
            .map_err(|error| format!("CreateToastNotifier: {error}"))?
    } else {
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_USER_MODEL_ID))
            .map_err(|error| format!("CreateToastNotifierWithId: {error}"))?
    };
    // Windows silently drops toasts the user or policy has turned off; report
    // that state instead of treating it as a delivery failure.
    if let Ok(setting) = notifier.Setting() {
        if setting != NotificationSetting::Enabled {
            eprintln!("NOTIFY: Windows reports notifications disabled for AUM ({setting:?})");
        }
    }
    notifier
        .Show(&toast)
        .map_err(|error| format!("ToastNotifier.Show: {error}"))
}

/// Debug QA: how many AUM toasts Windows holds in the Notification Center.
#[cfg(all(windows, debug_assertions))]
pub fn qa_history_count() -> Result<u32, String> {
    use windows::UI::Notifications::ToastNotificationManager;
    use windows::core::HSTRING;

    let history = ToastNotificationManager::History().map_err(|error| error.to_string())?;
    let list = history
        .GetHistoryWithId(&HSTRING::from(APP_USER_MODEL_ID))
        .map_err(|error| error.to_string())?;
    list.Size().map_err(|error| error.to_string())
}

/// Stable short tag for a notification title (FNV-1a), so a repeated alert
/// or Test replaces its previous toast rather than piling up.
#[cfg(any(windows, test))]
pub fn tag_for(title: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in title.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("aum-{hash:016x}")
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::{
        MacAuthorization, MacNotificationAction, MacNotificationStatus, NotificationReservation,
        begin_permission_request, mac_authorization, mac_foreground_options,
        mac_notification_action, mac_scheduling_result, mac_sound_enabled, mac_status_for_settings,
        reserve_notification_in,
    };
    use agent_usage_monitor_core::{
        AlertEngine, AlertEngineState, AlertSettings, ProviderSnapshot, ProviderStatus,
        RateLimitSnapshot, RateLimitWindow,
    };
    use objc2_user_notifications::{UNAlertStyle, UNAuthorizationStatus, UNNotificationSetting};
    use std::collections::HashSet;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn notification_shutdown_skips_native_service_when_startup_did_not_install_delegate() {
        super::clear_macos_notification_delegate(|| {
            panic!("shutdown must not look up the native service without an installed delegate");
        });
    }

    #[test]
    fn permission_prompt_is_available_only_from_an_explicit_test_action() {
        assert_eq!(
            mac_notification_action(MacAuthorization::NotDetermined, false),
            MacNotificationAction::Suppress
        );
        assert_eq!(
            mac_notification_action(MacAuthorization::NotDetermined, true),
            MacNotificationAction::RequestPermission
        );
    }

    #[test]
    fn granted_denied_and_unavailable_permission_states_fail_closed() {
        for state in [
            MacAuthorization::Authorized,
            MacAuthorization::Provisional,
            MacAuthorization::Ephemeral,
        ] {
            assert_eq!(
                mac_notification_action(state, false),
                MacNotificationAction::Deliver
            );
        }
        for state in [MacAuthorization::Denied, MacAuthorization::Unavailable] {
            assert_eq!(
                mac_notification_action(state, true),
                MacNotificationAction::Suppress
            );
        }
    }

    #[test]
    fn maps_native_permission_states_without_requesting_or_mutating_them() {
        assert_eq!(
            mac_authorization(UNAuthorizationStatus::NotDetermined),
            MacAuthorization::NotDetermined
        );
        assert_eq!(
            mac_authorization(UNAuthorizationStatus::Denied),
            MacAuthorization::Denied
        );
        assert_eq!(
            mac_authorization(UNAuthorizationStatus::Authorized),
            MacAuthorization::Authorized
        );
        assert_eq!(
            mac_authorization(UNAuthorizationStatus::Provisional),
            MacAuthorization::Provisional
        );
        assert_eq!(
            mac_authorization(UNAuthorizationStatus::Ephemeral),
            MacAuthorization::Ephemeral
        );
        assert_eq!(
            mac_authorization(UNAuthorizationStatus(-1)),
            MacAuthorization::Unavailable
        );
    }

    #[test]
    fn permission_transitions_only_accept_authorized_alerts() {
        assert_eq!(
            mac_status_for_settings(MacAuthorization::NotDetermined, false, false, false),
            MacNotificationStatus::PermissionRequired
        );
        assert_eq!(
            mac_status_for_settings(MacAuthorization::NotDetermined, true, false, false),
            MacNotificationStatus::PermissionRequestRequired
        );
        assert_eq!(
            mac_status_for_settings(MacAuthorization::Denied, true, true, true),
            MacNotificationStatus::Denied
        );
        assert_eq!(
            mac_status_for_settings(MacAuthorization::Unavailable, false, true, true),
            MacNotificationStatus::Unavailable
        );
        assert_eq!(
            mac_status_for_settings(MacAuthorization::Authorized, false, true, true),
            MacNotificationStatus::Accepted
        );
        assert_eq!(
            mac_status_for_settings(MacAuthorization::Authorized, false, false, true),
            MacNotificationStatus::BannersDisabled
        );
        assert_eq!(
            mac_status_for_settings(MacAuthorization::Authorized, false, false, false),
            MacNotificationStatus::PresentationDisabled
        );
    }

    #[test]
    #[allow(deprecated)]
    fn foreground_presentation_follows_authorization_and_os_channels() {
        use objc2_user_notifications::UNNotificationPresentationOptions as Options;

        assert_eq!(
            mac_foreground_options(
                MacAuthorization::Authorized,
                true,
                UNAlertStyle::Banner,
                true,
                true,
            ),
            Options::Banner | Options::List | Options::Sound
        );
        assert_eq!(
            mac_foreground_options(
                MacAuthorization::Authorized,
                false,
                UNAlertStyle::None,
                true,
                false,
            ),
            Options::List
        );
        assert_eq!(
            mac_foreground_options(
                MacAuthorization::Authorized,
                true,
                UNAlertStyle::Banner,
                false,
                false,
            ),
            Options::Banner
        );
        assert_eq!(
            mac_foreground_options(
                MacAuthorization::Authorized,
                false,
                UNAlertStyle::None,
                false,
                false,
            ),
            Options::empty()
        );
        assert_eq!(
            mac_foreground_options(
                MacAuthorization::Denied,
                true,
                UNAlertStyle::Banner,
                true,
                true,
            ),
            Options::empty()
        );
        assert_eq!(
            mac_foreground_options(
                MacAuthorization::Authorized,
                true,
                UNAlertStyle::Alert,
                true,
                false,
            ),
            Options::Alert | Options::List
        );
    }

    #[test]
    fn scheduling_result_keeps_authorization_feedback_separate_from_acceptance() {
        assert_eq!(
            mac_scheduling_result(MacNotificationStatus::Accepted, true),
            MacNotificationStatus::Accepted
        );
        assert_eq!(
            mac_scheduling_result(MacNotificationStatus::BannersDisabled, true),
            MacNotificationStatus::BannersDisabled
        );
        assert_eq!(
            mac_scheduling_result(MacNotificationStatus::Accepted, false),
            MacNotificationStatus::Failed
        );
    }

    #[test]
    fn duplicate_scheduling_is_suppressed_until_the_in_flight_slot_is_released() {
        let mut in_flight = HashSet::new();
        assert!(reserve_notification_in(&mut in_flight, "codex.five-hour"));
        assert!(!reserve_notification_in(&mut in_flight, "codex.five-hour"));
        in_flight.remove("codex.five-hour");
        assert!(reserve_notification_in(&mut in_flight, "codex.five-hour"));
    }

    #[test]
    fn accepted_state_commits_before_reservation_release_and_cancel_releases() {
        let in_flight = std::sync::Arc::new(std::sync::Mutex::new(HashSet::new()));
        let reservation = NotificationReservation::acquire("codex.five-hour", in_flight.clone())
            .expect("first request reserves its key");
        let provider = ProviderSnapshot {
            provider_id: "codex".into(),
            status: ProviderStatus::Available,
            version: None,
            limits: vec![RateLimitSnapshot {
                limit_id: None,
                limit_name: None,
                primary: Some(RateLimitWindow {
                    used_percent: 80.0,
                    window_duration_mins: None,
                    resets_at: Some(200),
                }),
                secondary: None,
                plan_type: None,
                rate_limit_reached_type: None,
            }],
            last_success_unix_seconds: Some(100),
            error: None,
        };
        let mut alerts = AlertEngine::new(AlertSettings::default(), AlertEngineState::default())
            .expect("default alert settings are valid");
        let candidate = alerts
            .candidates(std::slice::from_ref(&provider), 100)
            .remove(0);
        let mut after_release = reservation.finish(|| {
            assert!(alerts.mark_accepted(&candidate));
            assert!(
                NotificationReservation::acquire("codex.five-hour", in_flight.clone()).is_none()
            );
            || {
                assert!(
                    alerts
                        .candidates(std::slice::from_ref(&provider), 101)
                        .is_empty()
                );
                assert!(
                    NotificationReservation::acquire("codex.five-hour", in_flight.clone())
                        .is_some()
                );
            }
        });
        after_release();

        let rejected = NotificationReservation::acquire("codex.weekly", in_flight.clone())
            .expect("rejected request still reserves until its callback runs");
        rejected.finish(|| {
            assert!(NotificationReservation::acquire("codex.weekly", in_flight.clone()).is_none());
        });
        assert!(NotificationReservation::acquire("codex.weekly", in_flight.clone()).is_some());

        let cancelled = NotificationReservation::acquire("claude.weekly", in_flight.clone())
            .expect("request reserves before the callback arrives");
        assert!(NotificationReservation::acquire("claude.weekly", in_flight.clone()).is_none());
        drop(cancelled);
        assert!(NotificationReservation::acquire("claude.weekly", in_flight).is_some());
    }

    #[test]
    fn delayed_native_callback_keeps_the_alert_key_reserved_until_completion() {
        let in_flight = std::sync::Arc::new(std::sync::Mutex::new(HashSet::new()));
        let reservation = NotificationReservation::acquire("codex.weekly", in_flight.clone())
            .expect("request reserves before native callback");
        assert!(NotificationReservation::acquire("codex.weekly", in_flight.clone()).is_none());
        let mut callback_ran = false;
        reservation.finish(|| {
            callback_ran = true;
            assert!(NotificationReservation::acquire("codex.weekly", in_flight.clone()).is_none());
        });
        assert!(callback_ran);
        assert!(NotificationReservation::acquire("codex.weekly", in_flight).is_some());
    }

    #[test]
    fn concurrent_permission_requests_are_coalesced() {
        let pending = AtomicBool::new(false);
        let mut pending_feedback_count = 0;
        assert!(begin_permission_request(&pending, || {
            pending_feedback_count += 1
        }));
        assert!(!begin_permission_request(&pending, || {
            pending_feedback_count += 1
        }));
        assert_eq!(pending_feedback_count, 1);
        pending.store(false, std::sync::atomic::Ordering::Release);
        assert!(begin_permission_request(&pending, || {
            pending_feedback_count += 1
        }));
        assert_eq!(pending_feedback_count, 2);
    }

    #[test]
    fn notification_sound_follows_the_system_sound_setting() {
        assert!(mac_sound_enabled(UNNotificationSetting::Enabled));
        assert!(!mac_sound_enabled(UNNotificationSetting::Disabled));
        assert!(!mac_sound_enabled(UNNotificationSetting(-1)));
    }
}

#[cfg(any(windows, test))]
fn escape_xml(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

#[cfg(windows)]
fn file_uri(path: &std::path::Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut uri = String::from("file:///");
    for character in text.chars() {
        match character {
            ' ' => uri.push_str("%20"),
            '#' => uri.push_str("%23"),
            '%' => uri.push_str("%25"),
            _ => uri.push(character),
        }
    }
    uri
}

#[cfg(windows)]
fn write_icon_png() -> Result<std::path::PathBuf, String> {
    // Only reached for confirmed unpackaged processes (see register_identity).
    let directory = crate::settings::settings_directory()
        .ok_or_else(|| "no persistent data folder".to_string())?;
    std::fs::create_dir_all(&directory).map_err(|error| format!("data folder: {error}"))?;
    let path = directory.join(ICON_FILE);
    if std::fs::read(&path).ok().as_deref() != Some(ICON_PNG) {
        std::fs::write(&path, ICON_PNG).map_err(|error| format!("PNG write: {error}"))?;
    }
    Ok(path)
}

#[cfg(windows)]
pub(crate) fn set_registry_string(key: &str, name: &str, value: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };

    let key_name = wide(key);
    let mut handle: HKEY = std::ptr::null_mut();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            key_name.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut handle,
            std::ptr::null_mut(),
        )
    };
    if status != 0 {
        return Err(format!("RegCreateKeyExW({key}) failed: {status}"));
    }
    let value_name = wide(name);
    let data = wide(value);
    let status = unsafe {
        RegSetValueExW(
            handle,
            value_name.as_ptr(),
            0,
            REG_SZ,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        )
    };
    unsafe { RegCloseKey(handle) };
    if status != 0 {
        return Err(format!("RegSetValueExW({name}) failed: {status}"));
    }
    Ok(())
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RegistryProbe {
    Missing,
    Read,
}

#[cfg(any(windows, test))]
pub(crate) fn classify_registry_probe(
    name: &str,
    result: u32,
    kind: u32,
    bytes: u32,
    reg_sz: u32,
    treat_malformed_as_missing: bool,
) -> Result<RegistryProbe, String> {
    if result == 2 {
        return Ok(RegistryProbe::Missing);
    }
    if result != 0 {
        return Err(format!("could not read registry value {name} ({result})"));
    }
    if kind != reg_sz || bytes < 2 || bytes % 2 != 0 {
        return if treat_malformed_as_missing {
            Ok(RegistryProbe::Missing)
        } else {
            Err(format!("invalid registry value {name} ({result})"))
        };
    }
    Ok(RegistryProbe::Read)
}

#[cfg(windows)]
pub(crate) fn query_registry_string(
    key: windows_sys::Win32::System::Registry::HKEY,
    name: &str,
    treat_malformed_as_missing: bool,
) -> Result<Option<String>, String> {
    use windows_sys::Win32::System::Registry::{REG_SZ, RegQueryValueExW};
    let mut kind = 0;
    let mut bytes = 0u32;
    let value_name = wide(name);
    let mut result = unsafe {
        RegQueryValueExW(
            key,
            value_name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            std::ptr::null_mut(),
            &mut bytes,
        )
    };
    if classify_registry_probe(
        name,
        result,
        kind,
        bytes,
        REG_SZ,
        treat_malformed_as_missing,
    )? == RegistryProbe::Missing
    {
        return Ok(None);
    }
    let mut value = vec![0u16; (bytes / 2) as usize];
    result = unsafe {
        RegQueryValueExW(
            key,
            value_name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if result != 0 || kind != REG_SZ {
        return Err(format!("could not read registry value {name} ({result})"));
    }
    let len = value
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(value.len());
    Ok(Some(String::from_utf16_lossy(&value[..len])))
}

#[cfg(windows)]
pub(crate) fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {

    #[cfg(windows)]
    #[test]
    fn embedded_notification_icon_is_the_256_px_mark() {
        let mut reader = png::Decoder::new(std::io::Cursor::new(super::ICON_PNG))
            .read_info()
            .unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((info.width, info.height), (256, 256));
        assert_eq!(info.color_type, png::ColorType::Rgba);
        assert_eq!(pixels, crate::aum_icon::render_rgba(256));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn unsuccessful_permission_request_is_denial_only_when_macos_recorded_one() {
        use MacNotificationStatus as S;
        assert_eq!(mac_status_after_unsuccessful_request(S::Denied), S::Denied);
        // An error with nothing decided (still not determined) is not a denial.
        assert_eq!(
            mac_status_after_unsuccessful_request(S::PermissionRequired),
            S::RequestFailed
        );
        assert_eq!(
            mac_status_after_unsuccessful_request(S::PermissionRequestRequired),
            S::RequestFailed
        );
        assert_eq!(
            mac_status_after_unsuccessful_request(S::Unavailable),
            S::Unavailable
        );
        // Authorized after all (error raced with a grant): report the real state.
        assert_eq!(
            mac_status_after_unsuccessful_request(S::Accepted),
            S::Accepted
        );
        assert_eq!(
            mac_status_after_unsuccessful_request(S::BannersDisabled),
            S::BannersDisabled
        );
    }
    use super::*;

    #[test]
    fn escapes_toast_text() {
        assert_eq!(
            escape_xml(r#"Codex <5 год> & "Claude" 'x'"#),
            "Codex &lt;5 год&gt; &amp; &quot;Claude&quot; &apos;x&apos;"
        );
    }

    #[test]
    fn tags_are_stable_short_and_distinct() {
        let a = tag_for("Codex · 5 год · попередження");
        assert_eq!(a, tag_for("Codex · 5 год · попередження"));
        assert_ne!(a, tag_for("Claude · 5 год · попередження"));
        assert!(a.len() <= 64);
    }

    #[test]
    fn static_mark_has_tile_and_bars_only_small_frame() {
        let large = crate::aum_icon::render_rgba(32);
        // Tile corner is transparent (radius), tile centre-top is opaque.
        assert_eq!(large[3], 0);
        assert_eq!(large[((32 + 16) * 4 + 3) as usize], 255);
        let small = crate::aum_icon::render_rgba(16);
        // Bars-only frame: the gap between the bars stays transparent.
        assert_eq!(small[((8 * 16 + 8) * 4 + 3) as usize], 0);
    }
}
