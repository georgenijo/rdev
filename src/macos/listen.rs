#![allow(improper_ctypes_definitions)]
use crate::macos::common::*;
use crate::rdev::{Event, ListenError};
use core::ptr::NonNull;
use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopCommonModes};
#[cfg(not(feature = "macos_keyboard_only"))]
use objc2_core_graphics::kCGEventMaskForAllEvents;
use objc2_core_graphics::{
    CGEvent, CGEventTapCallBack, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventTapProxy, CGEventType,
};
use objc2_foundation::NSAutoreleasePool;
use std::ffi::c_void;
#[cfg(all(debug_assertions, feature = "macos_test_force_tap_timeout"))]
use std::sync::Once;

struct EventTapContext {
    callback: Box<dyn FnMut(Event)>,
    tap: Option<CFRetained<CFMachPort>>,
}

fn is_tap_disabled_event(event_type: CGEventType) -> bool {
    matches!(
        event_type,
        CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput
    )
}

#[cfg(all(debug_assertions, feature = "macos_test_force_tap_timeout"))]
fn maybe_force_tap_timeout() {
    static FORCE_TIMEOUT_ONCE: Once = Once::new();
    FORCE_TIMEOUT_ONCE.call_once(|| {
        let Ok(delay_ms) = std::env::var("RDEV_TEST_FORCE_TAP_TIMEOUT_MS") else {
            return;
        };
        let Ok(delay_ms) = delay_ms.parse::<u64>() else {
            return;
        };
        if delay_ms > 0 {
            eprintln!("rdev: forcing macOS event tap callback delay of {delay_ms} ms");
            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        }
    });
}

#[cfg(not(all(debug_assertions, feature = "macos_test_force_tap_timeout")))]
fn maybe_force_tap_timeout() {}

#[cfg(feature = "macos_keyboard_only")]
const LISTEN_EVENT_MASK: u64 = (1 << CGEventType::KeyDown.0)
    | (1 << CGEventType::KeyUp.0)
    | (1 << CGEventType::FlagsChanged.0);

#[cfg(not(feature = "macos_keyboard_only"))]
const LISTEN_EVENT_MASK: u64 = kCGEventMaskForAllEvents as u64;

#[link(name = "Cocoa", kind = "framework")]
unsafe extern "C" {}

unsafe extern "C-unwind" fn raw_callback(
    _proxy: CGEventTapProxy,
    event_type: CGEventType,
    cg_event: NonNull<CGEvent>,
    user_info: *mut c_void,
) -> *mut CGEvent {
    let context = unsafe { &mut *user_info.cast::<EventTapContext>() };
    if is_tap_disabled_event(event_type) {
        if let Some(tap) = context.tap.as_deref() {
            CGEvent::tap_enable(tap, true);
            eprintln!("rdev: macOS event tap was disabled ({event_type:?}); re-enabled");
        }
        return cg_event.as_ptr();
    }

    maybe_force_tap_timeout();
    let opt = KEYBOARD_STATE.lock();
    if let Ok(mut keyboard) = opt {
        unsafe {
            if let Some(event) = convert(event_type, cg_event, &mut keyboard) {
                (context.callback)(event);
            }
        }
    }
    cg_event.as_ptr()
}

pub fn listen<T>(callback: T) -> Result<(), ListenError>
where
    T: FnMut(Event) + 'static,
{
    unsafe {
        let _pool = NSAutoreleasePool::new();
        let raw_callback: CGEventTapCallBack = Some(raw_callback);
        let mut context = Box::new(EventTapContext {
            callback: Box::new(callback),
            tap: None,
        });
        let tap = CGEvent::tap_create(
            CGEventTapLocation::HIDEventTap, // HID, Session, AnnotatedSession,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::ListenOnly,
            LISTEN_EVENT_MASK,
            raw_callback,
            (&mut *context as *mut EventTapContext).cast(),
        )
        .ok_or(ListenError::EventTapError)?;
        context.tap = Some(tap.clone());
        let loop_ = CFMachPort::new_run_loop_source(None, Some(&tap), 0)
            .ok_or(ListenError::LoopSourceError)?;

        let current_loop = CFRunLoop::current().unwrap();
        current_loop.add_source(Some(&loop_), kCFRunLoopCommonModes);

        CGEvent::tap_enable(&tap, true);
        CFRunLoop::run();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "macos_keyboard_only")]
    use super::LISTEN_EVENT_MASK;
    use super::is_tap_disabled_event;
    use objc2_core_graphics::CGEventType;

    #[test]
    fn identifies_both_event_tap_disable_reasons() {
        assert!(is_tap_disabled_event(CGEventType::TapDisabledByTimeout));
        assert!(is_tap_disabled_event(CGEventType::TapDisabledByUserInput));
        assert!(!is_tap_disabled_event(CGEventType::FlagsChanged));
    }

    #[cfg(feature = "macos_keyboard_only")]
    fn contains(event_type: CGEventType) -> bool {
        LISTEN_EVENT_MASK & (1 << event_type.0) != 0
    }

    #[test]
    #[cfg(feature = "macos_keyboard_only")]
    fn keyboard_only_mask_excludes_mouse_events() {
        assert!(contains(CGEventType::KeyDown));
        assert!(contains(CGEventType::KeyUp));
        assert!(contains(CGEventType::FlagsChanged));
        assert!(!contains(CGEventType::MouseMoved));
        assert!(!contains(CGEventType::LeftMouseDown));
    }
}
