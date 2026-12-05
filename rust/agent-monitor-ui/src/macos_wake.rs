//! Event-driven wake refresh observation for the macOS background app.

use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2_app_kit::{
    NSApplicationDidBecomeActiveNotification, NSWorkspace, NSWorkspaceDidWakeNotification,
};
use objc2_foundation::{MainThreadMarker, NSNotification, NSNotificationCenter, NSOperationQueue};

/// Owns the workspace observer token and unregisters it before releasing it.
pub struct WakeObservation {
    center: Retained<NSNotificationCenter>,
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
}

pub fn observe(mtm: MainThreadMarker, callback: impl Fn() + 'static) -> WakeObservation {
    let callback: Rc<dyn Fn()> = Rc::new(callback);
    let block = RcBlock::new(move |_: NonNull<NSNotification>| callback());
    let center = NSWorkspace::sharedWorkspace().notificationCenter();
    let queue = NSOperationQueue::mainQueue();
    // SAFETY: callbacks are delivered on AppKit's main operation queue and
    // capture main-thread UI state. The returned token is retained until Drop.
    let observer = unsafe {
        center.addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceDidWakeNotification),
            None,
            Some(&queue),
            &block,
        )
    };
    let _ = mtm;
    WakeObservation { center, observer }
}

/// Calls `callback` whenever the application becomes active again.
pub fn observe_activation(mtm: MainThreadMarker, callback: impl Fn() + 'static) -> WakeObservation {
    let callback: Rc<dyn Fn()> = Rc::new(callback);
    let block = RcBlock::new(move |_: NonNull<NSNotification>| callback());
    let center = NSNotificationCenter::defaultCenter();
    let queue = NSOperationQueue::mainQueue();
    // SAFETY: delivered on the main operation queue; the token is retained
    // and removed from this same center on Drop.
    let observer = unsafe {
        center.addObserverForName_object_queue_usingBlock(
            Some(NSApplicationDidBecomeActiveNotification),
            None,
            Some(&queue),
            &block,
        )
    };
    let _ = mtm;
    WakeObservation { center, observer }
}

impl Drop for WakeObservation {
    fn drop(&mut self) {
        // SAFETY: this token was returned by this exact notification center.
        let observer: &AnyObject = self.observer.as_ref();
        unsafe { self.center.removeObserver(observer) };
    }
}
