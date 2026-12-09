//! larp-hud: a performance overlay for Windows that never touches the game.
//!
//! Shows FPS, CPU, GPU and memory usage of whatever application has focus.

// No console window in release builds; keep it in debug builds for logs and panics.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod config;
mod metrics;
mod overlay;
mod tray;
mod win;

use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
use windows::core::{PCWSTR, w};

fn main() {
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("LARP_HUD_PREVIEW") {
        match overlay::preview::run(std::path::Path::new(&dir)) {
            Ok(count) => println!("wrote {count} previews"),
            Err(error) => eprintln!("preview failed: {error}"),
        }
        return;
    }
    let restarted = std::env::args().any(|a| a == win::RESTARTED_FLAG);
    let from_task = std::env::args().any(|a| a == win::FROM_TASK_FLAG);
    // "Always run as administrator" (a setup option): hand over to the elevated
    // scheduled task. The flags stop a loop if the task cannot elevate.
    if !restarted && !from_task && !win::is_elevated() && win::run_elevated_task() {
        return;
    }
    let lock = if restarted { win::SingleInstance::acquire_with_retry() } else { win::SingleInstance::acquire() };
    let Some(_lock) = lock else {
        // Another instance is already running; it owns the tray icon.
        return;
    };

    // SAFETY: called once at startup, before any window is created.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };

    if let Err(error) = app::run() {
        let text = win::wide(format!("larp-hud failed to start:\n\n{error}"));
        // SAFETY: text is null-terminated and outlives the call.
        unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("larp-hud"), MB_OK | MB_ICONERROR) };
    }
}
