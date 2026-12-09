//! Notification-area (system tray) icon.

use windows::Win32::Foundation::{HINSTANCE, HWND};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, HICON, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SM_CXSMICON, SM_CYSMICON, WM_APP,
};
use windows::core::PCWSTR;

/// Message the shell sends to the controller window for tray mouse events.
pub const WM_TRAY: u32 = WM_APP + 1;
/// Resource ID of the icon embedded by build.rs.
const ICON_RESOURCE_ID: u16 = 1;

pub struct Tray {
    data: NOTIFYICONDATAW,
}

impl Tray {
    pub fn new(hwnd: HWND, instance: HINSTANCE, tooltip: &str) -> Self {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: load_icon(instance),
            ..Default::default()
        };
        crate::win::copy_wide(&mut data.szTip, tooltip);
        let tray = Self { data };
        tray.add();
        tray
    }

    /// (Re)adds the icon. Also called when Explorer restarts ("TaskbarCreated").
    pub fn add(&self) {
        // SAFETY: data is a fully initialised NOTIFYICONDATAW.
        let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &self.data) };
    }

    pub fn set_tooltip(&mut self, tooltip: &str) {
        crate::win::copy_wide(&mut self.data.szTip, tooltip);
        // SAFETY: data is a fully initialised NOTIFYICONDATAW.
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &self.data) };
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // SAFETY: removes the icon we added.
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &self.data) };
    }
}

fn load_icon(instance: HINSTANCE) -> HICON {
    // SAFETY: loads a resource embedded in our own module (MAKEINTRESOURCE).
    unsafe {
        LoadImageW(
            Some(instance),
            PCWSTR(ICON_RESOURCE_ID as usize as *const u16),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_DEFAULTCOLOR,
        )
    }
    .map(|h| HICON(h.0))
    .unwrap_or_default()
}
