#![cfg(target_os = "macos")]

use std::io;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication};

struct DemoApp(Child);

impl Drop for DemoApp {
    fn drop(&mut self) {
        if self.0.try_wait().is_ok_and(|status| status.is_none()) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn running_application(pid: libc::pid_t) -> Option<objc2::rc::Retained<NSRunningApplication>> {
    // SAFETY: this is AppKit's nullable lookup by pid_t. The objc2 convenience
    // method requires the optional AppKit libc feature.
    unsafe {
        objc2::msg_send![objc2::class!(NSRunningApplication), runningApplicationWithProcessIdentifier: pid]
    }
}

#[test]
#[ignore = "requires an interactive macOS WindowServer session"]
fn app_stays_accessory_after_winit_finishes_launching() -> io::Result<()> {
    let profile = tempfile::tempdir()?;
    let mut app = DemoApp(
        Command::new(env!("CARGO_BIN_EXE_agent-usage-monitor"))
            .arg("--demo")
            .env_clear()
            .env("HOME", profile.path())
            .env("TMPDIR", profile.path())
            .env("PATH", "/usr/bin:/bin")
            .stdout(Stdio::null())
            .spawn()?,
    );
    let pid = app.0.id() as i32;
    let deadline = Instant::now() + Duration::from_secs(12);

    loop {
        assert!(app.0.try_wait()?.is_none(), "demo exited during launch");
        let finished = objc2::rc::autoreleasepool(|_| {
            running_application(pid).is_some_and(|application| application.isFinishedLaunching())
        });
        if finished {
            break;
        }
        assert!(Instant::now() < deadline, "AppKit never finished launching");
        thread::sleep(Duration::from_millis(50));
    }

    // Sample after winit's launch delegate has applied its activation policy.
    for _ in 0..10 {
        thread::sleep(Duration::from_millis(100));
        assert!(app.0.try_wait()?.is_none(), "demo exited after launch");
        let policy = objc2::rc::autoreleasepool(|_| {
            running_application(pid).map(|application| application.activationPolicy())
        });
        assert_eq!(policy, Some(NSApplicationActivationPolicy::Accessory));
    }

    // SAFETY: this PID belongs to the live child owned by this test.
    let result = unsafe { libc::kill(pid, libc::SIGTERM) };
    assert_eq!(result, 0, "could not request demo shutdown");
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(status) = app.0.try_wait()? {
            assert!(status.success(), "demo shutdown failed: {status}");
            return Ok(());
        }
        assert!(Instant::now() < deadline, "demo did not shut down");
        thread::sleep(Duration::from_millis(50));
    }
}
