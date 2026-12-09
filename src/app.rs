//! Application controller: owns the hidden message window, the tray icon, the
//! overlay and the sampler thread, and routes Win32 messages between them.

use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CHANGEFILTERSTRUCT, ChangeWindowMessageFilterEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, HMENU, MENU_ITEM_FLAGS, MF_CHECKED,
    MF_DISABLED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MFT_RADIOCHECK, MSG, MSGFLT_ALLOW, PostMessageW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_DESTROY, WM_LBUTTONUP, WM_NULL,
    WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
};
use windows::core::{PCWSTR, Result, w};

use crate::config::{Config, Corner, Mode, OPACITY_PRESETS, Orientation, SIZE_PRESETS};
use crate::metrics::{SamplerThread, Snapshot};
use crate::overlay::{Overlay, layout, monitors};
use crate::tray::{Tray, WM_TRAY};
use crate::win;

/// Posted by the sampler thread when a new snapshot is ready.
const WM_SNAPSHOT: u32 = WM_APP + 2;

const CMD_MODE_BASE: usize = 100;
const CMD_CORNER_BASE: usize = 200;
const CMD_HIDE_FROM_CAPTURE: usize = 300;
const CMD_AUTOSTART: usize = 301;
const CMD_RESTART_ADMIN: usize = 302;
const CMD_SYSTEM_WIDE: usize = 304;
const CMD_EXIT: usize = 399;
const CMD_OPACITY_BASE: usize = 400;
/// "Follow focused window"; pinned monitors follow at +1, +2, ...
const CMD_MONITOR_FOLLOW: usize = 500;
const CMD_ORIENTATION_BASE: usize = 600;
const CMD_SIZE_BASE: usize = 700;
const MAX_MONITORS: usize = 16;

/// MFT_RADIOCHECK is typed as a menu *type*; AppendMenuW takes it as a flag.
const RADIO: MENU_ITEM_FLAGS = MENU_ITEM_FLAGS(MFT_RADIOCHECK.0);

thread_local! {
    /// UI-thread state. Accessed only from the window procedure.
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

struct App {
    hwnd: HWND,
    config: Config,
    overlay: Overlay,
    tray: Tray,
    sampler: SamplerThread,
    latest: Arc<Mutex<Option<Snapshot>>>,
    snapshot: Snapshot,
    /// Name of the focused app shown in the tray tooltip.
    tracked: Option<String>,
    taskbar_created: u32,
    /// Device names behind the monitor menu items, captured when the menu opened.
    menu_monitors: Vec<String>,
}

/// Creates all windows and runs the message loop until the user exits.
pub fn run() -> Result<()> {
    // SAFETY: Win32 window creation and message loop on the UI thread.
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("larp-hud-controller");
        let wc =
            WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: instance, lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        // A hidden top-level window (not message-only) so the tray menu can take focus.
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!("larp-hud"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )?;

        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        // When elevated, let Explorer (lower integrity) still reach our window.
        for msg in [taskbar_created, WM_TRAY] {
            let _ = ChangeWindowMessageFilterEx(
                hwnd,
                msg,
                MSGFLT_ALLOW,
                Some(&mut CHANGEFILTERSTRUCT { cbSize: size_of::<CHANGEFILTERSTRUCT>() as u32, ..Default::default() }),
            );
        }

        let config = Config::load();
        let overlay = Overlay::new(instance)?;
        overlay.set_hidden_from_capture(config.hide_from_capture);
        let tray = Tray::new(hwnd, instance, &tooltip(config.mode, None));

        let latest: Arc<Mutex<Option<Snapshot>>> = Arc::default();
        let sampler = {
            let latest = Arc::clone(&latest);
            let target = hwnd.0 as isize;
            SamplerThread::spawn(config.update_interval_ms, move |snapshot| {
                if let Ok(mut slot) = latest.lock() {
                    *slot = Some(snapshot);
                }
                // SAFETY: posting to a window owned by the UI thread is thread-safe.
                let _ = PostMessageW(Some(HWND(target as _)), WM_SNAPSHOT, WPARAM(0), LPARAM(0));
            })
        };

        APP.with_borrow_mut(|app| {
            *app = Some(App {
                hwnd,
                config,
                overlay,
                tray,
                sampler,
                latest,
                snapshot: Snapshot::default(),
                tracked: None,
                taskbar_created,
                menu_monitors: Vec::new(),
            })
        });

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Drop order: sampler (stops ETW), then tray icon and overlay window.
        APP.with_borrow_mut(|app| drop(app.take()));
    }
    Ok(())
}

fn tooltip(mode: Mode, app: Option<&str>) -> String {
    let app = app.map(|a| format!("\n{a}")).unwrap_or_default();
    format!("larp-hud · {}{app}\nClick to show / hide, right-click for settings", mode.label())
}

/// Runs `f` on the app state; skipped if the state is busy (re-entrant message).
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| cell.try_borrow_mut().ok()?.as_mut().map(f))
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_SNAPSHOT => {
            with_app(App::on_snapshot);
        }
        WM_TRAY => match lparam.0 as u32 {
            // Left click shows / hides the overlay; right click opens the menu.
            WM_LBUTTONUP => {
                with_app(App::toggle);
            }
            WM_RBUTTONUP => show_menu(hwnd),
            _ => {}
        },
        WM_DESTROY => {
            // SAFETY: ends the message loop of this thread.
            unsafe { PostQuitMessage(0) };
        }
        _ => {
            let is_taskbar_created = with_app(|app| app.taskbar_created == msg && msg != 0).unwrap_or(false);
            if is_taskbar_created {
                with_app(|app| app.tray.add());
            }
        }
    }
    // SAFETY: forwarding the unmodified message to the default handler.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

impl App {
    fn on_snapshot(&mut self) {
        let Some(snapshot) = self.latest.lock().ok().and_then(|mut s| s.take()) else { return };
        self.snapshot = snapshot;
        let name = self.snapshot.process.as_ref().map(|p| match p.processes {
            0 | 1 => p.name.clone(),
            n => format!("{} ({n} processes)", p.name),
        });
        if name != self.tracked {
            self.tracked = name;
            self.refresh_tooltip();
        }
        self.redraw();
    }

    fn refresh_tooltip(&mut self) {
        self.tray.set_tooltip(&tooltip(self.config.mode, self.tracked.as_deref()));
    }

    fn redraw(&mut self) {
        let line = layout::build(&self.snapshot, &self.config);
        if self.overlay.show(&line, &self.config, self.snapshot.foreground_hwnd).is_err() {
            self.overlay.hide();
        }
    }

    fn set_mode(&mut self, mode: Mode) {
        self.config.set_mode(mode);
        self.apply_mode();
    }

    fn toggle(&mut self) {
        self.config.toggle();
        self.apply_mode();
    }

    fn apply_mode(&mut self) {
        self.config.save();
        self.refresh_tooltip();
        self.redraw();
    }

    fn apply(&mut self, command: usize) {
        match command {
            c if (CMD_MODE_BASE..CMD_MODE_BASE + Mode::ALL.len()).contains(&c) => {
                self.set_mode(Mode::ALL[c - CMD_MODE_BASE]);
            }
            c if (CMD_CORNER_BASE..CMD_CORNER_BASE + Corner::ALL.len()).contains(&c) => {
                self.config.corner = Corner::ALL[c - CMD_CORNER_BASE];
                self.redraw();
            }
            c if (CMD_ORIENTATION_BASE..CMD_ORIENTATION_BASE + Orientation::ALL.len()).contains(&c) => {
                self.config.orientation = Orientation::ALL[c - CMD_ORIENTATION_BASE];
                self.redraw();
            }
            CMD_MONITOR_FOLLOW => {
                self.config.monitor = None;
                self.redraw();
            }
            c if (CMD_MONITOR_FOLLOW + 1..=CMD_MONITOR_FOLLOW + MAX_MONITORS).contains(&c) => {
                if let Some(device) = self.menu_monitors.get(c - CMD_MONITOR_FOLLOW - 1) {
                    self.config.monitor = Some(device.clone());
                    self.redraw();
                }
            }
            c if (CMD_SIZE_BASE..CMD_SIZE_BASE + SIZE_PRESETS.len()).contains(&c) => {
                self.config.font_size = SIZE_PRESETS[c - CMD_SIZE_BASE].1;
                self.redraw();
            }
            c if (CMD_OPACITY_BASE..CMD_OPACITY_BASE + OPACITY_PRESETS.len()).contains(&c) => {
                self.config.background_opacity = OPACITY_PRESETS[c - CMD_OPACITY_BASE];
                self.redraw();
            }
            CMD_HIDE_FROM_CAPTURE => {
                self.config.hide_from_capture = !self.config.hide_from_capture;
                self.overlay.set_hidden_from_capture(self.config.hide_from_capture);
            }
            CMD_SYSTEM_WIDE => {
                self.config.system_wide = !self.config.system_wide;
                self.redraw();
            }
            CMD_AUTOSTART => {
                win::set_autostart(!win::autostart_enabled());
            }
            CMD_RESTART_ADMIN => {
                if win::relaunch_elevated() {
                    self.quit();
                }
            }
            CMD_EXIT => self.quit(),
            _ => {}
        }
        self.config.save();
        self.sampler.set_interval(self.config.update_interval_ms);
    }

    fn quit(&self) {
        // SAFETY: our own window; WM_DESTROY then ends the message loop.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }

    fn build_menu(&mut self) -> Option<HMENU> {
        let monitors: Vec<_> = monitors::all().into_iter().take(MAX_MONITORS).collect();
        self.menu_monitors = monitors.iter().map(|m| m.device.clone()).collect();
        let pinned = self.config.monitor.as_deref();
        // SAFETY: menu handles are destroyed by the caller (submenus with their parent).
        unsafe {
            let menu = CreatePopupMenu().ok()?;
            let modes = CreatePopupMenu().ok()?;
            for (i, mode) in Mode::ALL.iter().enumerate() {
                let checked = if *mode == self.config.mode { MF_CHECKED } else { Default::default() };
                append(modes, MF_STRING | RADIO | checked, CMD_MODE_BASE + i, mode.label());
            }
            let corners = CreatePopupMenu().ok()?;
            for (i, corner) in Corner::ALL.iter().enumerate() {
                let checked = if *corner == self.config.corner { MF_CHECKED } else { Default::default() };
                append(corners, MF_STRING | RADIO | checked, CMD_CORNER_BASE + i, corner.label());
            }

            let opacities = CreatePopupMenu().ok()?;
            for (i, opacity) in OPACITY_PRESETS.iter().enumerate() {
                let selected = (opacity - self.config.background_opacity).abs() < 0.005;
                let checked = if selected { MF_CHECKED } else { Default::default() };
                let label = format!("{:.0}%", opacity * 100.0);
                append(opacities, MF_STRING | RADIO | checked, CMD_OPACITY_BASE + i, &label);
            }

            let sizes = CreatePopupMenu().ok()?;
            for (i, (label, font_size)) in SIZE_PRESETS.iter().enumerate() {
                let selected = (font_size - self.config.font_size).abs() < 0.05;
                let checked = if selected { MF_CHECKED } else { Default::default() };
                append(sizes, MF_STRING | RADIO | checked, CMD_SIZE_BASE + i, label);
            }

            let orientations = CreatePopupMenu().ok()?;
            for (i, orientation) in Orientation::ALL.iter().enumerate() {
                let checked = if *orientation == self.config.orientation { MF_CHECKED } else { Default::default() };
                append(orientations, MF_STRING | RADIO | checked, CMD_ORIENTATION_BASE + i, orientation.label());
            }

            let displays = CreatePopupMenu().ok()?;
            let radio = |on: bool| MF_STRING | RADIO | if on { MF_CHECKED } else { Default::default() };
            append(displays, radio(pinned.is_none()), CMD_MONITOR_FOLLOW, "Follow focused window");
            append(displays, MF_SEPARATOR, 0, "");
            for (i, monitor) in monitors.iter().enumerate() {
                let on = pinned.is_some_and(|p| p.eq_ignore_ascii_case(&monitor.device));
                append(displays, radio(on), CMD_MONITOR_FOLLOW + 1 + i, &monitor.label());
            }
            if let Some(missing) = pinned.filter(|p| !monitors.iter().any(|m| m.device.eq_ignore_ascii_case(p))) {
                // The pinned display is gone; the overlay follows focus until it returns.
                let label = format!("{missing} (disconnected)");
                append(displays, radio(true) | MF_DISABLED | MF_GRAYED, 0, &label);
            }

            let title = format!("larp-hud {}", env!("CARGO_PKG_VERSION"));
            append(menu, MF_STRING | MF_DISABLED | MF_GRAYED, 0, &title);
            append(menu, MF_SEPARATOR, 0, "");
            append(menu, MF_POPUP, modes.0 as usize, "Mode");
            append(menu, MF_POPUP, orientations.0 as usize, "Layout");
            append(menu, MF_POPUP, sizes.0 as usize, "Size");
            append(menu, MF_POPUP, displays.0 as usize, "Monitor");
            append(menu, MF_POPUP, corners.0 as usize, "Position");
            append(menu, MF_POPUP, opacities.0 as usize, "Background opacity");
            append(menu, MF_SEPARATOR, 0, "");
            let check = |on: bool| if on { MF_CHECKED } else { Default::default() };
            append(
                menu,
                MF_STRING | check(self.config.system_wide),
                CMD_SYSTEM_WIDE,
                "Whole PC usage (instead of the focused app)",
            );
            append(menu, MF_SEPARATOR, 0, "");
            append(
                menu,
                MF_STRING | check(self.config.hide_from_capture),
                CMD_HIDE_FROM_CAPTURE,
                "Hide from screen capture",
            );
            append(menu, MF_STRING | check(win::autostart_enabled()), CMD_AUTOSTART, "Start with Windows");
            if !win::is_elevated() {
                append(
                    menu,
                    MF_STRING,
                    CMD_RESTART_ADMIN,
                    "Restart as administrator (enables FPS and CPU temperature)",
                );
            }
            append(menu, MF_SEPARATOR, 0, "");
            append(menu, MF_STRING, CMD_EXIT, "Exit");
            Some(menu)
        }
    }
}

fn append(menu: HMENU, flags: MENU_ITEM_FLAGS, id: usize, text: &str) {
    let text = win::wide(text);
    // SAFETY: text is null-terminated and outlives the call (the menu copies it).
    let _ = unsafe { AppendMenuW(menu, flags, id, PCWSTR(text.as_ptr())) };
}

/// Shows the tray menu. The app state is not borrowed while the menu's modal
/// loop runs, so snapshots keep being processed underneath it.
fn show_menu(hwnd: HWND) {
    let Some(menu) = with_app(|app| app.build_menu()).flatten() else { return };
    // SAFETY: standard tray-menu sequence (foreground, track, WM_NULL) on our window.
    let command = unsafe {
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        let _ = SetForegroundWindow(hwnd);
        let command =
            TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, cursor.x, cursor.y, None, hwnd, None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        command.0 as usize
    };
    if command != 0 {
        with_app(|app| app.apply(command));
    }
}
