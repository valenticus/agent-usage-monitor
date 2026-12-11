//! Per-user Windows sign-in launch registration.
//!
//! Unpackaged (Inno Setup, portable): AUM owns exactly one value under HKCU's
//! Run key. The command points at the current executable, so installed and
//! portable copies use the same path. These functions are synchronous: they
//! are short registry calls, unchanged from the EXE releases.
//!
//! Packaged (MSIX / Microsoft Store): HKCU writes land in the package's private
//! registry and Windows never reads them for sign-in launch, so the package's
//! `windows.startupTask` (see `packaged::STARTUP_TASK_ID`) is used instead,
//! through [`StartupController`]. Every StartupTask call runs on a worker
//! thread; the UI thread only submits a request and later receives the result,
//! so it never waits on a WinRT async operation. The user can turn the task off
//! in Windows Settings or Task Manager; such a state cannot be overridden by the
//! app and is reported, not fought.
//!
//! When package identity could not be determined (`PackageState::Unknown`),
//! nothing is written: the HKCU `Run` value may only be changed by a process
//! that is confirmed to be unpackaged.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Opt-in, stage-level timing for diagnosing the macOS login-item path.
/// Nothing is logged during normal application use.
#[cfg(target_os = "macos")]
pub(crate) fn trace_macos_timing(stage: &str, elapsed: std::time::Duration) {
    if std::env::var_os("AUM_AUTOSTART_TRACE").as_deref() == Some(std::ffi::OsStr::new("1")) {
        eprintln!(
            "AUTOSTART_TIMING: stage={stage} elapsed_ms={:.3}",
            elapsed.as_secs_f64() * 1000.0
        );
    }
}

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const VALUE_NAME: &str = "AgentUsageMonitor";

/// Configure the AUM-owned HKCU `Run` value (unpackaged builds only). The
/// value is only updated/deleted by name; no other Run entries are enumerated
/// or modified. Packaged builds use [`packaged_controller`] instead.
#[cfg(windows)]
pub fn set_enabled(enabled: bool, executable: &std::path::Path) -> Result<(), String> {
    match crate::packaged::state() {
        crate::packaged::PackageState::Unpackaged => {}
        crate::packaged::PackageState::Packaged => {
            return Err("the packaged build uses its startup task, not the Run key".into());
        }
        crate::packaged::PackageState::Unknown => {
            return Err("package identity is unknown; startup registration was not changed".into());
        }
    }
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW,
        RegSetValueExW,
    };

    let mut key = std::ptr::null_mut();
    let result = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        )
    };
    if result != 0 {
        return Err(format!("could not open per-user startup key ({result})"));
    }

    let outcome = if enabled {
        let command = startup_command(executable);
        let mut data: Vec<u16> = std::ffi::OsStr::new(&command).encode_wide().collect();
        data.push(0);
        unsafe {
            RegSetValueExW(
                key,
                wide(VALUE_NAME).as_ptr(),
                0,
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * std::mem::size_of::<u16>()) as u32,
            )
        }
    } else {
        let result = unsafe { RegDeleteValueW(key, wide(VALUE_NAME).as_ptr()) };
        // Deleting an absent AUM-owned entry is already the requested state.
        if result == 2 { 0 } else { result }
    };
    unsafe { RegCloseKey(key) };
    if outcome == 0 {
        Ok(())
    } else {
        Err(format!(
            "could not update per-user startup entry ({outcome})"
        ))
    }
}

/// Return whether the exact AUM Run value targets this executable. A stale
/// path is reported as disabled until reconciliation succeeds. Read-only; not
/// used by the packaged build (its state comes from [`packaged_controller`]).
#[cfg(windows)]
pub fn is_enabled_for(executable: &std::path::Path) -> Result<bool, String> {
    if crate::packaged::is_packaged() {
        return Err("the packaged build reads its startup task asynchronously".into());
    }
    let Some(command) = read_run_command()? else {
        return Ok(false);
    };
    Ok(command_matches_executable(&command, executable))
}

/// Detect the exact legacy Portable bridge command for this executable.
/// This is read-only; callers persist the opt-in before rewriting the Run value.
#[cfg(windows)]
pub fn has_legacy_bridge_opt_in(executable: &std::path::Path) -> Result<bool, String> {
    if crate::packaged::state() != crate::packaged::PackageState::Unpackaged {
        return Ok(false);
    }
    Ok(read_run_command()?
        .is_some_and(|command| legacy_bridge_command_matches(&command, executable)))
}

#[cfg(not(windows))]
pub fn has_legacy_bridge_opt_in(_executable: &std::path::Path) -> Result<bool, String> {
    Ok(false)
}

/// Remove only the old bridge argument from a verified, exact AUM Run command.
/// The migration caller must persist the explicit preference before calling.
#[cfg(windows)]
pub fn remove_legacy_bridge_flag(executable: &std::path::Path) -> Result<(), String> {
    if !has_legacy_bridge_opt_in(executable)? {
        return Ok(());
    }
    set_enabled(true, executable)
}

#[cfg(not(windows))]
pub fn remove_legacy_bridge_flag(_executable: &std::path::Path) -> Result<(), String> {
    Ok(())
}

#[cfg(windows)]
fn read_run_command() -> Result<Option<String>, String> {
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };
    let mut key = std::ptr::null_mut();
    let result = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide(RUN_KEY).as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if result == 2 {
        return Ok(None);
    }
    if result != 0 {
        return Err(format!("could not read per-user startup key ({result})"));
    }
    let mut kind = 0;
    let mut bytes = 0u32;
    let mut query = unsafe {
        RegQueryValueExW(
            key,
            wide(VALUE_NAME).as_ptr(),
            std::ptr::null(),
            &mut kind,
            std::ptr::null_mut(),
            &mut bytes,
        )
    };
    if query == 2 {
        unsafe { RegCloseKey(key) };
        return Ok(None);
    }
    if query != 0 || kind != REG_SZ || bytes < 2 || bytes % 2 != 0 {
        unsafe { RegCloseKey(key) };
        return if query == 0 {
            Ok(None)
        } else {
            Err(format!("could not read per-user startup entry ({query})"))
        };
    }
    let mut data = vec![0u16; (bytes / 2) as usize];
    query = unsafe {
        RegQueryValueExW(
            key,
            wide(VALUE_NAME).as_ptr(),
            std::ptr::null(),
            &mut kind,
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    unsafe { RegCloseKey(key) };
    if query != 0 || kind != REG_SZ {
        return Err(format!("could not read per-user startup entry ({query})"));
    }
    let length = data
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(data.len());
    Ok(Some(String::from_utf16_lossy(&data[..length])))
}

/// Who decides whether AUM launches at sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupControl {
    /// AUM's own toggle decides (HKCU `Run`, or a packaged task that is
    /// simply enabled or disabled).
    App,
    /// The user turned launch at sign-in off in the operating system's own
    /// settings, and only the user can turn it back on there: MSIX
    /// `DisabledByUser` (Settings > Apps > Startup or Task Manager), or macOS
    /// `SMAppService` `requiresApproval` (System Settings > Login Items).
    DisabledInWindows,
    /// MSIX only: policy fixes the startup task on or off (or the device does
    /// not support startup tasks).
    Policy,
}

/// Actual sign-in launch state, read from one source of truth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartupStatus {
    pub enabled: bool,
    pub control: StartupControl,
}

pub type StartupResult = Result<StartupStatus, String>;

/// Reads the HKCU `Run` state of an unpackaged build (synchronous registry read).
pub fn status_for(executable: &std::path::Path) -> StartupResult {
    is_enabled_for(executable).map(|enabled| StartupStatus {
        enabled,
        control: StartupControl::App,
    })
}

/// What a change request must do, given the actual current state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangePlan {
    /// Already in the requested state.
    Keep,
    /// Windows (the user or policy) owns the state; the app must not change it.
    Locked,
    Enable,
    Disable,
}

#[cfg(any(windows, test))]
pub fn plan_change(current: StartupStatus, want: bool) -> ChangePlan {
    if current.enabled == want {
        ChangePlan::Keep
    } else if current.control != StartupControl::App {
        ChangePlan::Locked
    } else if want {
        ChangePlan::Enable
    } else {
        ChangePlan::Disable
    }
}

/// A request to the packaged startup controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupRequest {
    /// Read the actual state (launch, Settings opened). Never changes it.
    Refresh,
    /// The user's toggle: ask for this state. Locked states are left alone.
    Set(bool),
}

/// The request a click on the sign-in toggle submits. Without a verified
/// current state the click only re-reads the state, so a stale or unknown UI
/// can never flip the task blindly.
#[cfg(any(windows, test))]
pub fn toggle_request(last: Option<&StartupResult>) -> StartupRequest {
    match last {
        Some(Ok(status)) => StartupRequest::Set(!status.enabled),
        _ => StartupRequest::Refresh,
    }
}

/// Blocking access to the startup mechanism. Called only on the controller's
/// worker thread.
pub trait StartupBackend: Send + Sync + 'static {
    fn query(&self) -> StartupResult;
    /// Applies [`plan_change`] against a fresh read and returns the actual
    /// state afterwards (which can differ from the request, e.g. when locked).
    fn set(&self, enabled: bool) -> StartupResult;
}

type Listener = Box<dyn Fn(StartupRequest, &StartupResult) + Send + Sync>;

struct ControllerState {
    busy: AtomicBool,
    last: Mutex<Option<StartupResult>>,
    listener: OnceLock<Listener>,
}

/// Runs startup requests one at a time on a short-lived worker thread.
///
/// * `submit` never blocks; it returns false while a request is in flight, so
///   repeated clicks cannot start concurrent or duplicate enable requests.
/// * The result is stored (`last`) and then handed to the listener on the
///   worker thread; the listener posts it to the UI event loop.
/// * A panicking backend is reported as an error and never leaves the
///   controller stuck busy.
pub struct StartupController {
    backend: Arc<dyn StartupBackend>,
    state: Arc<ControllerState>,
}

impl StartupController {
    pub fn new(backend: Arc<dyn StartupBackend>) -> Self {
        Self {
            backend,
            state: Arc::new(ControllerState {
                busy: AtomicBool::new(false),
                last: Mutex::new(None),
                listener: OnceLock::new(),
            }),
        }
    }

    /// Installs the completion listener (once; later calls are ignored).
    pub fn set_listener(
        &self,
        listener: impl Fn(StartupRequest, &StartupResult) + Send + Sync + 'static,
    ) {
        let _ = self.state.listener.set(Box::new(listener));
    }

    pub fn busy(&self) -> bool {
        self.state.busy.load(Ordering::Acquire)
    }

    /// The most recent completed result, if any.
    pub fn last(&self) -> Option<StartupResult> {
        self.state.last.lock().ok().and_then(|last| last.clone())
    }

    /// Starts `request` unless another one is still running.
    pub fn submit(&self, request: StartupRequest) -> bool {
        #[cfg(target_os = "macos")]
        let submitted_at = std::time::Instant::now();
        if self
            .state
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        let backend = self.backend.clone();
        let state = self.state.clone();
        let spawned = std::thread::Builder::new()
            .name("aum-startup-task".into())
            .spawn(move || {
                #[cfg(target_os = "macos")]
                trace_macos_timing("worker-queue-wait", submitted_at.elapsed());
                #[cfg(target_os = "macos")]
                let backend_started_at = std::time::Instant::now();
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match request {
                        StartupRequest::Refresh => backend.query(),
                        StartupRequest::Set(enabled) => backend.set(enabled),
                    }))
                    .unwrap_or_else(|_| Err("startup task worker panicked".into()));
                #[cfg(target_os = "macos")]
                trace_macos_timing("worker-backend-total", backend_started_at.elapsed());
                finish(&state, request, result);
            });
        if let Err(error) = spawned {
            finish(
                &self.state,
                request,
                Err(format!("startup task worker: {error}")),
            );
        }
        true
    }
}

fn finish(state: &ControllerState, request: StartupRequest, result: StartupResult) {
    if let Ok(mut last) = state.last.lock() {
        *last = Some(result.clone());
    }
    state.busy.store(false, Ordering::Release);
    if let Some(listener) = state.listener.get() {
        listener(request, &result);
    }
}

/// The packaged build's startup controller (StartupTask backend).
pub fn packaged_controller() -> &'static StartupController {
    static CONTROLLER: OnceLock<StartupController> = OnceLock::new();
    CONTROLLER.get_or_init(|| StartupController::new(Arc::new(PackagedBackend)))
}

struct PackagedBackend;

impl StartupBackend for PackagedBackend {
    fn query(&self) -> StartupResult {
        #[cfg(windows)]
        {
            startup_task::query()
        }
        #[cfg(not(windows))]
        {
            Err("startup tasks require Windows".into())
        }
    }

    fn set(&self, enabled: bool) -> StartupResult {
        #[cfg(windows)]
        {
            startup_task::set(enabled)
        }
        #[cfg(not(windows))]
        {
            let _ = enabled;
            Err("startup tasks require Windows".into())
        }
    }
}

/// MSIX `StartupTask` access, called only on the controller's worker thread.
///
/// Microsoft documents a UI-thread requirement for `RequestEnableAsync` only
/// for UWP apps (it shows a consent dialog there). For a packaged desktop app
/// no dialog is shown and the class is agile (`MarshalingType.Agile`,
/// `ThreadingModel.Both`). Each call first initializes the worker thread
/// explicitly into the multithreaded apartment (`winrt::Apartment`,
/// `RoInitialize(RO_INIT_MULTITHREADED)`, balanced on return), where blocking
/// on the async result is allowed; every WinRT object is released before the
/// apartment guard. The Slint UI thread (STA) is never blocked or touched.
#[cfg(windows)]
mod startup_task {
    use super::{ChangePlan, StartupResult, plan_change};
    use windows::ApplicationModel::{StartupTask, StartupTaskState};
    use windows::core::HSTRING;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum State {
        Disabled,
        DisabledByUser,
        Enabled,
        DisabledByPolicy,
        EnabledByPolicy,
    }

    impl State {
        pub fn from_winrt(state: StartupTaskState) -> Result<Self, String> {
            Ok(match state {
                StartupTaskState::Disabled => State::Disabled,
                StartupTaskState::DisabledByUser => State::DisabledByUser,
                StartupTaskState::Enabled => State::Enabled,
                StartupTaskState::DisabledByPolicy => State::DisabledByPolicy,
                StartupTaskState::EnabledByPolicy => State::EnabledByPolicy,
                other => return Err(format!("unknown startup task state {}", other.0)),
            })
        }

        pub fn is_enabled(self) -> bool {
            matches!(self, State::Enabled | State::EnabledByPolicy)
        }

        pub fn control(self) -> super::StartupControl {
            match self {
                State::Disabled | State::Enabled => super::StartupControl::App,
                State::DisabledByUser => super::StartupControl::DisabledInWindows,
                State::DisabledByPolicy | State::EnabledByPolicy => super::StartupControl::Policy,
            }
        }

        pub fn status(self) -> super::StartupStatus {
            super::StartupStatus {
                enabled: self.is_enabled(),
                control: self.control(),
            }
        }
    }

    fn task() -> Result<StartupTask, String> {
        StartupTask::GetAsync(&HSTRING::from(crate::packaged::STARTUP_TASK_ID))
            .and_then(|operation| operation.join())
            .map_err(|error| format!("StartupTask.GetAsync: {error}"))
    }

    fn state_of(task: &StartupTask) -> Result<State, String> {
        State::from_winrt(
            task.State()
                .map_err(|error| format!("StartupTask.State: {error}"))?,
        )
    }

    pub fn query() -> StartupResult {
        // Declared first, dropped last: after every WinRT object below.
        let _apartment = crate::winrt::Apartment::require_multithreaded()?;
        state_of(&task()?).map(State::status)
    }

    pub fn set(enabled: bool) -> StartupResult {
        let _apartment = crate::winrt::Apartment::require_multithreaded()?;
        let task = task()?;
        let current = state_of(&task)?;
        match plan_change(current.status(), enabled) {
            ChangePlan::Keep | ChangePlan::Locked => Ok(current.status()),
            ChangePlan::Enable => {
                // Returns the resulting state; DisabledByUser / policy states
                // are reported, never overridden.
                let result = task
                    .RequestEnableAsync()
                    .and_then(|operation| operation.join())
                    .map_err(|error| format!("StartupTask.RequestEnableAsync: {error}"))?;
                State::from_winrt(result).map(State::status)
            }
            ChangePlan::Disable => {
                task.Disable()
                    .map_err(|error| format!("StartupTask.Disable: {error}"))?;
                state_of(&task).map(State::status)
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::super::{StartupControl, StartupStatus};
        use super::*;

        #[test]
        fn startup_task_states_map_to_enabled_and_windows_controlled() {
            use StartupControl::{App, DisabledInWindows, Policy};
            let cases = [
                (StartupTaskState::Disabled, State::Disabled, false, App),
                (
                    StartupTaskState::DisabledByUser,
                    State::DisabledByUser,
                    false,
                    DisabledInWindows,
                ),
                (StartupTaskState::Enabled, State::Enabled, true, App),
                (
                    StartupTaskState::DisabledByPolicy,
                    State::DisabledByPolicy,
                    false,
                    Policy,
                ),
                (
                    StartupTaskState::EnabledByPolicy,
                    State::EnabledByPolicy,
                    true,
                    Policy,
                ),
            ];
            for (winrt, expected, enabled, control) in cases {
                let state = State::from_winrt(winrt).unwrap();
                assert_eq!(state, expected);
                assert_eq!(state.is_enabled(), enabled, "{state:?}");
                assert_eq!(state.control(), control, "{state:?}");
                assert_eq!(state.status(), StartupStatus { enabled, control });
            }
            assert!(State::from_winrt(StartupTaskState(99)).is_err());
        }
    }
}

/// The macOS login-item controller (`SMAppService.mainApp` backend). Like the
/// MSIX task, it is only read at launch and when Settings opens; it is changed
/// solely by the user's own toggle.
#[cfg(target_os = "macos")]
pub fn macos_controller() -> &'static StartupController {
    static CONTROLLER: OnceLock<StartupController> = OnceLock::new();
    CONTROLLER.get_or_init(|| StartupController::new(Arc::new(login_item::MacosBackend)))
}

/// Whether this process is the stable AUM application bundle, the identity
/// `SMAppService.mainApp` registers. A bare executable (development run) or a
/// bundle with another identifier never offers the login item.
#[cfg(target_os = "macos")]
pub fn macos_login_item_available() -> bool {
    objc2_foundation::NSBundle::mainBundle()
        .bundleIdentifier()
        .is_some_and(|identifier| identifier.to_string() == login_item::BUNDLE_IDENTIFIER)
}

/// macOS launch at login through the public `SMAppService.mainApp` API
/// (macOS 13+; AUM's minimum is 14.0). No LaunchAgent plist, script or
/// polling: the system owns the registration, and the user can change it in
/// System Settings > General > Login Items at any time.
///
/// Status mapping (`SMAppServiceStatus`):
/// * `enabled` -> on, operable;
/// * `notRegistered` -> off, operable;
/// * `requiresApproval` -> off, owned by the user in System Settings
///   ([`StartupControl::DisabledInWindows`], the same "turned off by the user
///   in the OS settings" state as the MSIX `DisabledByUser`): AUM never
///   registers again on its own and the toggle is not operable;
/// * `notFound` -> off, operable: no registration record exists for this
///   bundle, so registering stays the user's explicit choice;
/// * any other value -> error.
#[cfg(any(target_os = "macos", test))]
mod login_item {
    #[cfg(target_os = "macos")]
    use super::trace_macos_timing;
    use super::{StartupControl, StartupResult, StartupStatus};

    #[cfg(target_os = "macos")]
    pub const BUNDLE_IDENTIFIER: &str = "com.valenticus.agent-usage-monitor";

    pub const NOT_REGISTERED: isize = 0;
    pub const ENABLED: isize = 1;
    pub const REQUIRES_APPROVAL: isize = 2;
    pub const NOT_FOUND: isize = 3;

    /// A failed `register`/`unregister` call (`NSError` domain and code).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceError {
        pub domain: String,
        pub code: isize,
        pub description: String,
    }

    /// The `SMAppService.mainApp` operations AUM uses.
    pub trait Service {
        fn status(&self) -> Result<isize, String>;
        fn register(&self) -> Result<(), ServiceError>;
        fn unregister(&self) -> Result<(), ServiceError>;
    }

    pub fn status_from_raw(raw: isize) -> StartupResult {
        let (enabled, control) = match raw {
            ENABLED => (true, StartupControl::App),
            NOT_REGISTERED | NOT_FOUND => (false, StartupControl::App),
            REQUIRES_APPROVAL => (false, StartupControl::DisabledInWindows),
            other => return Err(format!("unknown SMAppService status {other}")),
        };
        Ok(StartupStatus { enabled, control })
    }

    pub fn query(service: &dyn Service) -> StartupResult {
        status_from_raw(service.status()?)
    }

    /// Applies the user's desired state and returns the actual OS state from
    /// a fresh post-change read. `register` and `unregister` are desired-state
    /// operations, so a preflight status read is redundant: it cost a second
    /// synchronous ServiceManagement round trip and still could not make the
    /// later mutation atomic with System Settings. The mutation result plus a
    /// fresh post-change read handles stale UI safely. A state that needs
    /// approval in System Settings is reported, never overridden.
    pub fn set(service: &dyn Service, want: bool) -> StartupResult {
        #[cfg(target_os = "macos")]
        let change_started_at = std::time::Instant::now();
        let outcome = if want {
            let result = service.register();
            #[cfg(target_os = "macos")]
            trace_macos_timing("register-total", change_started_at.elapsed());
            result
        } else {
            let result = service.unregister();
            #[cfg(target_os = "macos")]
            trace_macos_timing("unregister-total", change_started_at.elapsed());
            result
        };
        match outcome {
            Ok(()) => {
                #[cfg(target_os = "macos")]
                let verification_started_at = std::time::Instant::now();
                let result = query(service);
                #[cfg(target_os = "macos")]
                trace_macos_timing(
                    "verification-status-total",
                    verification_started_at.elapsed(),
                );
                result
            }
            Err(error) => after_failed_change(service, want, &error),
        }
    }

    /// A failed call can still leave the requested state in place (for
    /// example `kSMErrorAlreadyRegistered`) or put registration behind the
    /// user's approval (`kSMErrorLaunchDeniedByUser`). Report that actual
    /// state; anything else is an error and the row shows it.
    fn after_failed_change(
        service: &dyn Service,
        want: bool,
        error: &ServiceError,
    ) -> StartupResult {
        let operation = if want { "register" } else { "unregister" };
        let failure = format!(
            "SMAppService {operation} failed ({} {}): {}",
            error.domain, error.code, error.description
        );
        match query(service) {
            Ok(status)
                if status.enabled == want
                    || status.control == StartupControl::DisabledInWindows =>
            {
                eprintln!("AUTOSTART: {failure}; actual login item state {status:?}");
                Ok(status)
            }
            Ok(_) => Err(failure),
            Err(read) => Err(format!("{failure}; state could not be read: {read}")),
        }
    }

    #[cfg(target_os = "macos")]
    #[link(name = "ServiceManagement", kind = "framework")]
    unsafe extern "C" {}

    /// `SMAppService.mainAppService`, called only on the controller's worker
    /// thread, each call inside its own autorelease pool.
    #[cfg(target_os = "macos")]
    struct MainApp;

    #[cfg(target_os = "macos")]
    impl MainApp {
        fn with_service<T>(
            body: impl FnOnce(&objc2::runtime::AnyObject) -> Result<T, String>,
        ) -> Result<T, String> {
            use objc2::rc::Retained;
            use objc2::runtime::{AnyClass, AnyObject};
            objc2::rc::autoreleasepool(|_| {
                let class = AnyClass::get(c"SMAppService")
                    .ok_or_else(|| "SMAppService is unavailable on this system".to_owned())?;
                let service: Option<Retained<AnyObject>> =
                    unsafe { objc2::msg_send![class, mainAppService] };
                let service =
                    service.ok_or_else(|| "SMAppService.mainApp is unavailable".to_owned())?;
                body(&service)
            })
        }

        fn change(register: bool) -> Result<(), ServiceError> {
            use objc2::rc::Retained;
            use objc2_foundation::NSError;
            let mut failure = None;
            let unavailable = Self::with_service(|service| {
                let native_started_at = std::time::Instant::now();
                let result: Result<(), Retained<NSError>> = unsafe {
                    if register {
                        objc2::msg_send![service, registerAndReturnError: _]
                    } else {
                        objc2::msg_send![service, unregisterAndReturnError: _]
                    }
                };
                trace_macos_timing(
                    if register {
                        "native-register-call"
                    } else {
                        "native-unregister-call"
                    },
                    native_started_at.elapsed(),
                );
                failure = result.err().map(|error| ServiceError {
                    domain: error.domain().to_string(),
                    code: error.code(),
                    description: error.localizedDescription().to_string(),
                });
                Ok(())
            });
            if let Err(message) = unavailable {
                return Err(ServiceError {
                    domain: "AUM".into(),
                    code: -1,
                    description: message,
                });
            }
            failure.map_or(Ok(()), Err)
        }
    }

    #[cfg(target_os = "macos")]
    impl Service for MainApp {
        fn status(&self) -> Result<isize, String> {
            Self::with_service(|service| {
                let native_started_at = std::time::Instant::now();
                let status = unsafe { objc2::msg_send![service, status] };
                trace_macos_timing("native-status-call", native_started_at.elapsed());
                Ok(status)
            })
        }

        fn register(&self) -> Result<(), ServiceError> {
            Self::change(true)
        }

        fn unregister(&self) -> Result<(), ServiceError> {
            Self::change(false)
        }
    }

    #[cfg(target_os = "macos")]
    pub struct MacosBackend;

    #[cfg(target_os = "macos")]
    impl super::StartupBackend for MacosBackend {
        fn query(&self) -> StartupResult {
            query(&MainApp)
        }

        fn set(&self, enabled: bool) -> StartupResult {
            set(&MainApp, enabled)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::cell::{Cell, RefCell};

        /// A scripted `SMAppService`: status reads return the queued values
        /// (the last one repeats); calls are recorded.
        struct Fake {
            statuses: RefCell<Vec<Result<isize, String>>>,
            change: Result<(), ServiceError>,
            calls: RefCell<Vec<&'static str>>,
            reads: Cell<usize>,
        }

        impl Fake {
            fn new(statuses: &[isize], change: Result<(), ServiceError>) -> Self {
                Self {
                    statuses: RefCell::new(statuses.iter().map(|value| Ok(*value)).collect()),
                    change,
                    calls: RefCell::new(Vec::new()),
                    reads: Cell::new(0),
                }
            }
        }

        impl Service for Fake {
            fn status(&self) -> Result<isize, String> {
                let index = self.reads.get();
                self.reads.set(index + 1);
                let statuses = self.statuses.borrow();
                statuses[index.min(statuses.len() - 1)].clone()
            }
            fn register(&self) -> Result<(), ServiceError> {
                self.calls.borrow_mut().push("register");
                self.change.clone()
            }
            fn unregister(&self) -> Result<(), ServiceError> {
                self.calls.borrow_mut().push("unregister");
                self.change.clone()
            }
        }

        fn error(code: isize) -> ServiceError {
            ServiceError {
                domain: "SMAppServiceErrorDomain".into(),
                code,
                description: "synthetic".into(),
            }
        }

        fn status(enabled: bool, control: StartupControl) -> StartupStatus {
            StartupStatus { enabled, control }
        }

        #[test]
        fn every_sm_app_service_status_maps_to_the_actual_login_state() {
            use StartupControl::{App, DisabledInWindows};
            assert_eq!(status_from_raw(ENABLED), Ok(status(true, App)));
            assert_eq!(status_from_raw(NOT_REGISTERED), Ok(status(false, App)));
            assert_eq!(status_from_raw(NOT_FOUND), Ok(status(false, App)));
            assert_eq!(
                status_from_raw(REQUIRES_APPROVAL),
                Ok(status(false, DisabledInWindows))
            );
            assert!(status_from_raw(4).is_err());
            assert!(status_from_raw(-1).is_err());
        }

        #[test]
        fn reading_the_state_never_registers_or_unregisters() {
            for raw in [NOT_REGISTERED, ENABLED, REQUIRES_APPROVAL, NOT_FOUND] {
                let service = Fake::new(&[raw], Ok(()));
                assert!(query(&service).is_ok());
                assert!(service.calls.borrow().is_empty());
            }
            let unreadable = Fake::new(&[0], Ok(()));
            *unreadable.statuses.borrow_mut() = vec![Err("XPC failure".into())];
            assert!(query(&unreadable).is_err());
            assert!(unreadable.calls.borrow().is_empty());
        }

        #[test]
        fn user_toggle_changes_desired_state_then_reports_the_fresh_state() {
            let service = Fake::new(&[ENABLED], Ok(()));
            assert_eq!(set(&service, true), Ok(status(true, StartupControl::App)));
            assert_eq!(*service.calls.borrow(), ["register"]);
            assert_eq!(service.reads.get(), 1, "only the post-change state is read");

            let service = Fake::new(&[ENABLED], Ok(()));
            assert_eq!(set(&service, true), Ok(status(true, StartupControl::App)));
            assert_eq!(*service.calls.borrow(), ["register"]);
            assert_eq!(service.reads.get(), 1);

            let service = Fake::new(&[NOT_REGISTERED], Ok(()));
            assert_eq!(set(&service, false), Ok(status(false, StartupControl::App)));
            assert_eq!(*service.calls.borrow(), ["unregister"]);
            assert_eq!(service.reads.get(), 1);
        }

        #[test]
        fn stale_desired_state_requests_are_idempotent_and_report_actual_state() {
            // Stale UI asked for "on", but the user already enabled it.
            // SMAppService may return AlreadyRegistered; the follow-up read
            // still reports the OS state instead of claiming an error.
            let service = Fake::new(&[ENABLED], Err(error(12)));
            assert_eq!(set(&service, true), Ok(status(true, StartupControl::App)));
            assert_eq!(*service.calls.borrow(), ["register"]);
            // Stale UI asked for "off", but the user already removed it.
            let service = Fake::new(&[NOT_REGISTERED], Err(error(6)));
            assert_eq!(set(&service, false), Ok(status(false, StartupControl::App)));
            assert_eq!(*service.calls.borrow(), ["unregister"]);
            // Turned off in System Settings: registration is attempted only
            // because the user explicitly requested it. SMAppService's
            // approval error is followed by a read and never overridden.
            let service = Fake::new(&[REQUIRES_APPROVAL], Err(error(11)));
            assert_eq!(
                set(&service, true),
                Ok(status(false, StartupControl::DisabledInWindows))
            );
            assert_eq!(*service.calls.borrow(), ["register"]);
        }

        #[test]
        fn registration_errors_report_the_actual_state_or_fail() {
            use StartupControl::{App, DisabledInWindows};
            // kSMErrorLaunchDeniedByUser: registered behind user approval.
            let service = Fake::new(&[REQUIRES_APPROVAL], Err(error(11)));
            assert_eq!(set(&service, true), Ok(status(false, DisabledInWindows)));
            // kSMErrorAlreadyRegistered: already enabled.
            let service = Fake::new(&[ENABLED], Err(error(12)));
            assert_eq!(set(&service, true), Ok(status(true, App)));
            // kSMErrorInvalidSignature: nothing changed; reported as an error.
            let service = Fake::new(&[NOT_REGISTERED], Err(error(3)));
            let failure = set(&service, true).unwrap_err();
            assert!(failure.contains("register failed"), "{failure}");
            assert!(failure.contains(" 3)"), "{failure}");
            // Unregister failed and the item is still enabled: an error.
            let service = Fake::new(&[ENABLED], Err(error(2)));
            assert!(
                set(&service, false)
                    .unwrap_err()
                    .contains("unregister failed")
            );
            // Unregister reported an error but the item is gone: off.
            let service = Fake::new(&[NOT_REGISTERED], Err(error(6)));
            assert_eq!(set(&service, false), Ok(status(false, App)));
            // A successful native mutation is not presented as verified if
            // the subsequent OS status read fails.
            let service = Fake::new(&[0], Ok(()));
            *service.statuses.borrow_mut() = vec![Err("XPC failure".into())];
            assert!(set(&service, true).unwrap_err().contains("XPC failure"));
            assert_eq!(*service.calls.borrow(), ["register"]);
        }
    }
}

#[cfg(not(windows))]
pub fn set_enabled(_enabled: bool, _executable: &std::path::Path) -> Result<(), String> {
    Err("Windows sign-in startup is only available on Windows".into())
}

#[cfg(not(windows))]
pub fn is_enabled_for(_executable: &std::path::Path) -> Result<bool, String> {
    Ok(false)
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(any(windows, test))]
fn quote_executable(executable: &std::path::Path) -> String {
    format!("\"{}\"", executable.to_string_lossy())
}

#[cfg(any(windows, test))]
fn startup_command(executable: &std::path::Path) -> String {
    quote_executable(executable)
}

#[cfg(any(windows, test))]
fn command_matches_executable(command: &str, executable: &std::path::Path) -> bool {
    let Some((path, arguments)) = command
        .strip_prefix('"')
        .and_then(|value| value.split_once('"'))
    else {
        return false;
    };
    let expected_path = executable.to_string_lossy();
    let path_matches = path.eq_ignore_ascii_case(&expected_path);
    let arguments_match = arguments.is_empty() || arguments == " --enable-claude-bridge";
    path_matches && arguments_match
}

#[cfg(any(windows, test))]
fn legacy_bridge_command_matches(command: &str, executable: &std::path::Path) -> bool {
    let Some((path, arguments)) = command
        .strip_prefix('"')
        .and_then(|value| value.split_once('"'))
    else {
        return false;
    };
    path.eq_ignore_ascii_case(&executable.to_string_lossy())
        && arguments == " --enable-claude-bridge"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn startup_command_quotes_paths_with_spaces_and_unicode() {
        assert_eq!(
            startup_command(Path::new(
                r"C:\Users\Éva Kovács\AUM\agent-usage-monitor.exe"
            )),
            r#""C:\Users\Éva Kovács\AUM\agent-usage-monitor.exe""#
        );
        assert!(
            !startup_command(Path::new(r"C:\AUM\agent-usage-monitor.exe"))
                .contains("--enable-claude-bridge")
        );
    }

    #[test]
    fn only_exact_current_executable_is_reported_enabled() {
        let exe = Path::new(r"C:\Portable AUM\agent-usage-monitor.exe");
        assert!(command_matches_executable(
            r#""C:\Portable AUM\agent-usage-monitor.exe""#,
            exe
        ));
        assert!(command_matches_executable(
            r#""c:\portable aum\AGENT-USAGE-MONITOR.EXE""#,
            exe
        ));
        assert!(command_matches_executable(
            r#""C:\Portable AUM\agent-usage-monitor.exe" --enable-claude-bridge"#,
            exe
        ));
        assert!(!command_matches_executable(
            r#""C:\Old AUM\agent-usage-monitor.exe""#,
            exe
        ));
        assert!(!command_matches_executable(
            r#""C:\Portable AUM\agent-usage-monitor.exe" --demo"#,
            exe
        ));
        assert!(!command_matches_executable("not quoted", exe));
        assert!(legacy_bridge_command_matches(
            r#""C:\Portable AUM\agent-usage-monitor.exe" --enable-claude-bridge"#,
            exe
        ));
        assert!(!legacy_bridge_command_matches(
            r#""C:\Portable AUM\agent-usage-monitor.exe" --enable-claude-bridge --other"#,
            exe
        ));
        assert!(!legacy_bridge_command_matches(
            r#""C:\Other\agent-usage-monitor.exe" --enable-claude-bridge"#,
            exe
        ));
    }

    #[test]
    fn test_processes_never_touch_the_run_key_through_the_packaged_path() {
        // `cargo test` is unpackaged; the packaged controller is a separate
        // path and plain Run-key reads stay available.
        assert!(!crate::packaged::is_packaged());
    }

    fn status(enabled: bool, control: StartupControl) -> StartupStatus {
        StartupStatus { enabled, control }
    }

    #[test]
    fn change_plan_never_overrides_windows_or_policy() {
        use StartupControl::{App, DisabledInWindows, Policy};
        assert_eq!(plan_change(status(false, App), true), ChangePlan::Enable);
        assert_eq!(plan_change(status(true, App), false), ChangePlan::Disable);
        assert_eq!(plan_change(status(true, App), true), ChangePlan::Keep);
        assert_eq!(plan_change(status(false, App), false), ChangePlan::Keep);
        // Disabled by the user in Windows: only the user can re-enable it there.
        assert_eq!(
            plan_change(status(false, DisabledInWindows), true),
            ChangePlan::Locked
        );
        assert_eq!(
            plan_change(status(false, DisabledInWindows), false),
            ChangePlan::Keep
        );
        // Policy, in either direction.
        assert_eq!(plan_change(status(false, Policy), true), ChangePlan::Locked);
        assert_eq!(plan_change(status(true, Policy), false), ChangePlan::Locked);
        assert_eq!(plan_change(status(true, Policy), true), ChangePlan::Keep);
    }

    #[test]
    fn toggle_without_a_verified_state_only_refreshes() {
        assert_eq!(toggle_request(None), StartupRequest::Refresh);
        assert_eq!(
            toggle_request(Some(&Err("unavailable".into()))),
            StartupRequest::Refresh
        );
        assert_eq!(
            toggle_request(Some(&Ok(status(false, StartupControl::App)))),
            StartupRequest::Set(true)
        );
        assert_eq!(
            toggle_request(Some(&Ok(status(true, StartupControl::App)))),
            StartupRequest::Set(false)
        );
    }

    /// Backend whose calls block until the test releases them.
    struct GatedBackend {
        gate: Mutex<mpsc::Receiver<StartupResult>>,
        calls: Mutex<Vec<StartupRequest>>,
    }

    impl GatedBackend {
        fn next(&self, request: StartupRequest) -> StartupResult {
            self.calls.lock().unwrap().push(request);
            self.gate
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap_or_else(|_| Err("test gate timed out".into()))
        }
    }

    impl StartupBackend for GatedBackend {
        fn query(&self) -> StartupResult {
            self.next(StartupRequest::Refresh)
        }
        fn set(&self, enabled: bool) -> StartupResult {
            self.next(StartupRequest::Set(enabled))
        }
    }

    /// Controller, its backend, the gate that releases backend calls, and the
    /// listener's completions.
    type Gated = (
        StartupController,
        Arc<GatedBackend>,
        mpsc::Sender<StartupResult>,
        mpsc::Receiver<(StartupRequest, StartupResult)>,
    );

    fn gated_controller() -> Gated {
        let (release, gate) = mpsc::channel();
        let backend = Arc::new(GatedBackend {
            gate: Mutex::new(gate),
            calls: Mutex::new(Vec::new()),
        });
        let controller = StartupController::new(backend.clone());
        let (done_sender, done) = mpsc::channel();
        let done_sender = Mutex::new(done_sender);
        controller.set_listener(move |request, result| {
            let _ = done_sender.lock().unwrap().send((request, result.clone()));
        });
        (controller, backend, release, done)
    }

    #[test]
    fn controller_runs_one_request_at_a_time_and_reports_the_result() {
        let (controller, backend, release, done) = gated_controller();
        assert!(controller.last().is_none());
        assert!(controller.submit(StartupRequest::Set(true)));
        assert!(controller.busy());
        // A second click while the first request runs is rejected, never queued
        // as a concurrent enable request.
        assert!(!controller.submit(StartupRequest::Set(true)));
        assert!(!controller.submit(StartupRequest::Refresh));
        release.send(Ok(status(true, StartupControl::App))).unwrap();
        let (request, result) = done.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(request, StartupRequest::Set(true));
        assert_eq!(result, Ok(status(true, StartupControl::App)));
        assert!(!controller.busy());
        assert_eq!(
            controller.last(),
            Some(Ok(status(true, StartupControl::App)))
        );
        assert_eq!(
            *backend.calls.lock().unwrap(),
            vec![StartupRequest::Set(true)]
        );
        // The next request is accepted once the first completed.
        assert!(controller.submit(StartupRequest::Refresh));
        release
            .send(Ok(status(false, StartupControl::DisabledInWindows)))
            .unwrap();
        let (request, result) = done.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(request, StartupRequest::Refresh);
        assert_eq!(result, Ok(status(false, StartupControl::DisabledInWindows)));
    }

    #[test]
    fn controller_reports_failures_and_recovers() {
        let (controller, _backend, release, done) = gated_controller();
        assert!(controller.submit(StartupRequest::Set(true)));
        release.send(Err("access denied".into())).unwrap();
        let (_, result) = done.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(result, Err("access denied".into()));
        assert_eq!(controller.last(), Some(Err("access denied".into())));
        assert!(!controller.busy());
    }

    #[test]
    fn startup_operation_finishes_after_settings_listener_is_closed() {
        let (controller, _backend, release, done) = gated_controller();
        drop(done);
        assert!(controller.submit(StartupRequest::Set(true)));
        release.send(Ok(status(true, StartupControl::App))).unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while controller.busy() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }

        assert!(!controller.busy(), "worker did not finish after UI closure");
        assert_eq!(
            controller.last(),
            Some(Ok(status(true, StartupControl::App)))
        );
    }

    struct PanickingBackend;
    impl StartupBackend for PanickingBackend {
        fn query(&self) -> StartupResult {
            panic!("backend failure")
        }
        fn set(&self, _enabled: bool) -> StartupResult {
            panic!("backend failure")
        }
    }

    #[test]
    fn panicking_backend_never_leaves_the_controller_busy() {
        let controller = StartupController::new(Arc::new(PanickingBackend));
        let (sender, done) = mpsc::channel();
        let sender = Mutex::new(sender);
        controller.set_listener(move |_, result| {
            let _ = sender.lock().unwrap().send(result.clone());
        });
        assert!(controller.submit(StartupRequest::Refresh));
        assert!(done.recv_timeout(Duration::from_secs(5)).unwrap().is_err());
        assert!(!controller.busy());
        assert!(controller.submit(StartupRequest::Refresh));
        assert!(done.recv_timeout(Duration::from_secs(5)).unwrap().is_err());
    }
}
