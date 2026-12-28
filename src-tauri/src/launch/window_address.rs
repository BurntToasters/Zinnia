//! Keeps each native window until the app knows that it is gone.
//!
//! On macOS, Tauri tells windows apart by the address of the native window. The message that one
//! was destroyed comes late. A window that opens in between can get the address of the old one, and
//! then that message removes the new window. This file can go when Tauri does the same itself:
//! <https://github.com/tauri-apps/tauri/issues/16717>

use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::ManuallyDrop;

use objc2::rc::Retained;
use objc2_app_kit::NSWindow;
use tauri::plugin::{Builder, TauriPlugin};
use tauri::{RunEvent, Runtime, WindowEvent};

type NativeWindows = RefCell<HashMap<String, Retained<NSWindow>>>;

thread_local! {
    /// By label, on the main thread. Windows that are open at the end are not released, because
    /// that would come after the end of AppKit.
    static NATIVE_WINDOWS: ManuallyDrop<NativeWindows> = ManuallyDrop::default();
}

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("window-address")
        .on_window_ready(|window| {
            let Ok(native) = window.ns_window() else {
                return;
            };
            // SAFETY: this is the live native window of `window`, and Tauri calls this hook on the
            // main thread.
            let native = unsafe { Retained::retain(native.cast::<NSWindow>()) };
            if let Some(native) = native {
                let label = window.label().to_string();
                NATIVE_WINDOWS.with(|windows| windows.borrow_mut().insert(label, native));
            }
        })
        .on_event(|_app, event| {
            if let RunEvent::WindowEvent {
                label,
                event: WindowEvent::Destroyed,
                ..
            } = event
            {
                let native = NATIVE_WINDOWS.with(|windows| windows.borrow_mut().remove(label));
                drop(native);
            }
        })
        .build()
}
