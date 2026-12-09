//! Small, dependency-free helpers around Win32 APIs used across the app.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, CreateMutexW, GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PCWSTR, w};

/// Command-line flag passed to a new instance started by "Restart as administrator".
pub const RESTARTED_FLAG: &str = "--restarted";

/// Command-line flag of the instance started by the elevated scheduled task.
pub const FROM_TASK_FLAG: &str = "--from-task";

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("larp-hud");

/// Null-terminated UTF-16 string for Win32 calls.
pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// Copies `s` into a fixed-size UTF-16 buffer, truncating and always null-terminating.
pub fn copy_wide<const N: usize>(dst: &mut [u16; N], s: &str) {
    let src: Vec<u16> = s.encode_utf16().take(N - 1).collect();
    dst[..src.len()].copy_from_slice(&src);
    dst[src.len()] = 0;
}

pub fn exe_path() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

/// Holds the named mutex that guarantees a single running instance.
pub struct SingleInstance(HANDLE);

impl SingleInstance {
    /// Returns `None` if another instance already owns the mutex.
    pub fn acquire() -> Option<Self> {
        // SAFETY: plain Win32 calls with a static, null-terminated name.
        let (handle, err) = unsafe {
            let handle = CreateMutexW(None, true, w!("Local\\larp-hud-single-instance")).ok()?;
            (handle, windows::Win32::Foundation::GetLastError())
        };
        if err == ERROR_ALREADY_EXISTS || err == ERROR_ACCESS_DENIED {
            // SAFETY: handle was returned by CreateMutexW above.
            unsafe {
                let _ = CloseHandle(handle);
            }
            return None;
        }
        Some(Self(handle))
    }

    /// Like [`Self::acquire`], but keeps retrying for a few seconds. Used after a
    /// self-restart, while the previous instance is still shutting down.
    pub fn acquire_with_retry() -> Option<Self> {
        for _ in 0..50 {
            if let Some(lock) = Self::acquire() {
                return Some(lock);
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        None
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: handle is owned by this struct.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// True when the current process runs with an elevated (administrator) token.
pub fn is_elevated() -> bool {
    // SAFETY: token handle is closed before returning; output buffer is sized correctly.
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut _),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

/// Starts a new elevated copy of this executable (UAC prompt). Returns true if launched.
pub fn relaunch_elevated() -> bool {
    let Some(exe) = exe_path() else { return false };
    let exe = wide(&exe);
    let args = wide(RESTARTED_FLAG);
    // SAFETY: all strings are null-terminated and outlive the call.
    let result = unsafe {
        ShellExecuteW(None, w!("runas"), PCWSTR(exe.as_ptr()), PCWSTR(args.as_ptr()), PCWSTR::null(), SW_SHOWNORMAL)
    };
    // ShellExecuteW returns a value greater than 32 on success.
    result.0 as usize > 32
}

/// Name of the per-user scheduled task that the setup registers for "Always
/// run as administrator". Must match `ElevatedTaskName` in `installer/larp-hud.iss`.
fn elevated_task_name(user: &str) -> String {
    format!("larp-hud-{user}")
}

/// Starts larp-hud through the elevated scheduled task, so it gets admin
/// rights without a UAC prompt. Returns false when the user did not choose
/// "Always run as administrator" in the setup (no such task).
pub fn run_elevated_task() -> bool {
    let (Some(user), Some(windows)) = (std::env::var_os("USERNAME"), std::env::var_os("SystemRoot")) else {
        return false;
    };
    let name = elevated_task_name(&user.to_string_lossy());
    // Full path, so a schtasks.exe next to the working directory is never picked.
    Command::new(PathBuf::from(windows).join("System32").join("schtasks.exe"))
        .args(["/run", "/tn", &name])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .status()
        .is_ok_and(|status| status.success())
}

fn open_run_key(access: windows::Win32::System::Registry::REG_SAM_FLAGS) -> Option<HKEY> {
    let mut key = HKEY::default();
    // SAFETY: valid predefined root key and static sub-key name.
    unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, access, &mut key) }.ok().ok().map(|_| key)
}

fn autostart_command() -> Option<String> {
    exe_path().map(|p| format!("\"{}\"", p.display()))
}

/// True when the per-user Run key points at this exact executable.
pub fn autostart_enabled() -> bool {
    let (Some(key), Some(expected)) = (open_run_key(KEY_READ), autostart_command()) else {
        return false;
    };
    let mut buf = [0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: buffer and size describe the same allocation; key is closed afterwards.
    let ok = unsafe {
        let r = RegQueryValueExW(key, RUN_VALUE, None, None, Some(buf.as_mut_ptr() as *mut u8), Some(&mut size));
        let _ = RegCloseKey(key);
        r.is_ok()
    };
    if !ok {
        return false;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len]).eq_ignore_ascii_case(&expected)
}

/// Adds or removes this executable from the per-user Run key (no admin rights needed).
pub fn set_autostart(enabled: bool) -> bool {
    let Some(key) = open_run_key(KEY_SET_VALUE) else { return false };
    // SAFETY: key is valid until RegCloseKey; data slice is a valid byte view of the UTF-16 buffer.
    unsafe {
        let ok = if enabled {
            match autostart_command() {
                Some(cmd) => {
                    let data = wide(cmd);
                    let bytes = std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2);
                    RegSetValueExW(key, RUN_VALUE, None, REG_SZ, Some(bytes)).is_ok()
                }
                None => false,
            }
        } else {
            RegDeleteValueW(key, RUN_VALUE).is_ok()
        };
        let _ = RegCloseKey(key);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_name_matches_the_setup() {
        assert_eq!(elevated_task_name("Lune"), "larp-hud-Lune");
    }
}
