//! Display enumeration, so the user can pin the overlay to one monitor.

use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::core::BOOL;

/// A connected display.
#[derive(Debug, Clone)]
pub struct Monitor {
    pub handle: HMONITOR,
    /// GDI device name, e.g. `\\.\DISPLAY1`. Stored in the config.
    pub device: String,
    pub rect: RECT,
    pub primary: bool,
}

impl Monitor {
    /// Menu label, e.g. "Display 1 (1920×1080, primary)".
    pub fn label(&self) -> String {
        let width = self.rect.right - self.rect.left;
        let height = self.rect.bottom - self.rect.top;
        let primary = if self.primary { ", primary" } else { "" };
        format!("{} ({width}×{height}{primary})", display_name(&self.device))
    }
}

/// Every connected display, primary first, then left to right.
pub fn all() -> Vec<Monitor> {
    let mut monitors: Vec<Monitor> = Vec::new();
    // SAFETY: the callback only runs during this call and receives a pointer
    // to `monitors`, which outlives it.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(collect), LPARAM(&mut monitors as *mut Vec<Monitor> as isize));
    }
    monitors.sort_by_key(|m| (!m.primary, m.rect.left, m.rect.top));
    monitors
}

/// Finds a display by device name.
pub fn find(device: &str) -> Option<Monitor> {
    all().into_iter().find(|m| m.device.eq_ignore_ascii_case(device))
}

unsafe extern "system" fn collect(handle: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the `&mut Vec<Monitor>` passed by `all`.
    let monitors = unsafe { &mut *(data.0 as *mut Vec<Monitor>) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: MONITORINFOEXW starts with MONITORINFO and cbSize announces the larger struct.
    if unsafe { GetMonitorInfoW(handle, &mut info.monitorInfo as *mut MONITORINFO) }.as_bool() {
        let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
        monitors.push(Monitor {
            handle,
            device: String::from_utf16_lossy(&info.szDevice[..len]),
            rect: info.monitorInfo.rcMonitor,
            primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        });
    }
    true.into()
}

/// `\\.\DISPLAY2` -> "Display 2"; anything unexpected is shown as is.
fn display_name(device: &str) -> String {
    let short = device.trim_start_matches(['\\', '.']);
    match short.strip_prefix("DISPLAY") {
        Some(n) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => format!("Display {n}"),
        _ => short.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_names() {
        assert_eq!(display_name(r"\\.\DISPLAY2"), "Display 2");
        assert_eq!(display_name(r"\\.\WEIRD"), "WEIRD");
    }

    #[test]
    fn label() {
        let m = Monitor {
            handle: HMONITOR::default(),
            device: r"\\.\DISPLAY1".into(),
            rect: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            primary: true,
        };
        assert_eq!(m.label(), "Display 1 (1920×1080, primary)");
    }
}
