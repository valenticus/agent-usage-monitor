use std::sync::{Arc, Mutex};
use std::thread;

use block2::RcBlock;
use objc2_app_kit::NSApplicationWillTerminateNotification;
use objc2_foundation::NSNotificationCenter;
use tokio::signal::unix::{SignalKind, signal};
use tokio_util::sync::CancellationToken;

pub fn watch_termination_signals(
    cancellation: &CancellationToken,
) -> std::io::Result<thread::JoinHandle<()>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()?;
    // Register before launching either provider. Tokio's handler only wakes
    // the async listener, which requests shutdown on an ordinary thread.
    let (mut sigterm, mut sigint, mut sighup) = {
        let _entered = runtime.enter();
        (
            signal(SignalKind::terminate())?,
            signal(SignalKind::interrupt())?,
            signal(SignalKind::hangup())?,
        )
    };
    let token = cancellation.clone();
    Ok(thread::spawn(move || {
        runtime.block_on(async {
            let received = tokio::select! {
                _ = token.cancelled() => return,
                received = sigterm.recv() => received.map(|()| "SIGTERM"),
                received = sigint.recv() => received.map(|()| "SIGINT"),
                received = sighup.recv() => received.map(|()| "SIGHUP"),
            };
            if let Some(name) = received {
                eprintln!("SHUTDOWN: {name}");
                token.cancel();
                // Queue the callback so even a signal arriving before
                // run_event_loop uses the active loop generation.
                let _ = slint::invoke_from_event_loop(|| {
                    let _ = slint::quit_event_loop();
                });
            }
        });
    }))
}

pub fn observe_native_quit(
    cancellation: CancellationToken,
    worker: Arc<Mutex<Option<thread::JoinHandle<()>>>>,
) -> impl FnOnce() {
    let center = NSNotificationCenter::defaultCenter();
    let on_terminate = RcBlock::new(move |_| {
        // AppKit may exit without returning from the event loop. Finish the
        // same shutdown here before AppKit terminates the process.
        eprintln!("SHUTDOWN: AppKit termination");
        let worker = worker
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        super::stop_live_worker(&cancellation, worker);
    });
    // SAFETY: this is a process-wide AppKit notification, posted on its main
    // thread. Our block captures only thread-safe state, and the returned
    // action unregisters it when the application event loop returns.
    let observer = unsafe {
        center.addObserverForName_object_queue_usingBlock(
            Some(NSApplicationWillTerminateNotification),
            None,
            None,
            &on_terminate,
        )
    };
    move || {
        // SAFETY: this is the observer token returned by the same center.
        unsafe { center.removeObserver((*observer).as_ref()) };
    }
}
