//! The real [`Host`]: the system clock, the application's single-instance mutex
//! and sleeping. The mutex is only *probed* (`OpenMutexW`), never created or
//! held by the helper, so the helper can never block the installer's own check.

use std::time::Duration;

use agent_usage_monitor_core::update::Fact;

use super::engine::Host;

/// Name of the application's single-instance mutex (see `main.rs`).
pub const APP_MUTEX_NAME: &str = "Local\\AgentUsageMonitor.Singleton";

pub struct SystemHost {
    mutex_name: Vec<u16>,
    staged: Box<dyn Fn() -> Fact>,
}

impl SystemHost {
    pub fn new(mutex_name: &str, staged: Box<dyn Fn() -> Fact>) -> Self {
        SystemHost {
            mutex_name: mutex_name
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect(),
            staged,
        }
    }
}

pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

impl Host for SystemHost {
    fn now_unix(&self) -> i64 {
        unix_now()
    }

    fn aum_running(&self) -> bool {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE;
        use windows_sys::Win32::System::Threading::OpenMutexW;
        let handle = unsafe { OpenMutexW(SYNCHRONIZE, 0, self.mutex_name.as_ptr()) };
        if handle.is_null() {
            // Absent mutex: not running. Any other failure (access denied) is
            // treated as "running" so Setup is never started next to AUM.
            let error = std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32;
            return error != windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
        }
        unsafe { CloseHandle(handle) };
        true
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }

    fn staged_intact(&self) -> Fact {
        (self.staged)()
    }
}
