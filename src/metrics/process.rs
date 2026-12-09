//! Focused-window detection and per-process CPU / memory sampling.
//!
//! Anti-cheat safety: processes are only ever opened with
//! `PROCESS_QUERY_LIMITED_INFORMATION` (the same right Task Manager uses), and
//! every handle is closed before the function returns. No memory reads, no
//! injection, no long-lived handles to the target.

use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{
    ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::PWSTR;

pub fn filetime_to_u64(ft: FILETIME) -> u64 {
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

/// Process id owning the foreground window, if any.
pub fn foreground_pid() -> Option<(u32, HWND)> {
    // SAFETY: read-only window manager queries.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        (pid != 0).then_some((pid, hwnd))
    }
}

/// Owned process handle with the minimum access right; closed on drop.
struct LimitedHandle(HANDLE);

impl LimitedHandle {
    fn open(pid: u32) -> Option<Self> {
        // SAFETY: OpenProcess with a query-only right; the handle is owned by the wrapper.
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok().map(Self)
    }
}

impl Drop for LimitedHandle {
    fn drop(&mut self) {
        // SAFETY: handle came from OpenProcess and is closed exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProcessSample {
    pub pid: u32,
    pub name: String,
    /// Share of total machine CPU time, 0-100. `None` on the first sample.
    pub cpu_percent: Option<f32>,
    /// Working set in bytes.
    pub ram_bytes: Option<u64>,
}

/// Tracks CPU time deltas for one process at a time.
pub struct ProcessSampler {
    logical_cpus: u32,
    current: Option<Tracked>,
}

struct Tracked {
    pid: u32,
    creation: u64,
    name: String,
    last_cpu_time: u64,
    last_instant: Instant,
}

impl ProcessSampler {
    pub fn new() -> Self {
        // SAFETY: no arguments besides a constant.
        let logical_cpus = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1);
        Self { logical_cpus, current: None }
    }

    pub fn sample(&mut self, pid: u32) -> Option<ProcessSample> {
        let handle = LimitedHandle::open(pid);
        let Some(handle) = handle else {
            // Protected or already exited: keep the name if we knew it, report no data.
            let name = self.current.as_ref().filter(|t| t.pid == pid).map(|t| t.name.clone());
            return name.map(|name| ProcessSample { pid, name, ..Default::default() });
        };

        let (creation, cpu_time) = process_times(&handle)?;
        let now = Instant::now();

        let same_process = self.current.as_ref().is_some_and(|t| t.pid == pid && t.creation == creation);
        if !same_process {
            let name = image_name(&handle).unwrap_or_else(|| format!("pid {pid}"));
            self.current = Some(Tracked { pid, creation, name, last_cpu_time: cpu_time, last_instant: now });
            return Some(ProcessSample { pid, name: self.name(), cpu_percent: None, ram_bytes: working_set(&handle) });
        }

        let tracked = self.current.as_mut()?;
        let elapsed_100ns = now.duration_since(tracked.last_instant).as_nanos() as f64 / 100.0;
        let used_100ns = cpu_time.saturating_sub(tracked.last_cpu_time) as f64;
        tracked.last_cpu_time = cpu_time;
        tracked.last_instant = now;

        let cpu_percent = (elapsed_100ns > 0.0)
            .then(|| (used_100ns / elapsed_100ns / f64::from(self.logical_cpus) * 100.0).clamp(0.0, 100.0) as f32);

        Some(ProcessSample { pid, name: self.name(), cpu_percent, ram_bytes: working_set(&handle) })
    }

    fn name(&self) -> String {
        self.current.as_ref().map(|t| t.name.clone()).unwrap_or_default()
    }
}

/// Returns (creation time, kernel + user time) in 100 ns units.
fn process_times(handle: &LimitedHandle) -> Option<(u64, u64)> {
    let (mut creation, mut exit, mut kernel, mut user) = Default::default();
    // SAFETY: valid handle and out-pointers to stack values.
    unsafe { GetProcessTimes(handle.0, &mut creation, &mut exit, &mut kernel, &mut user) }.ok()?;
    Some((filetime_to_u64(creation), filetime_to_u64(kernel) + filetime_to_u64(user)))
}

fn working_set(handle: &LimitedHandle) -> Option<u64> {
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: counters is a properly sized output struct.
    unsafe { GetProcessMemoryInfo(handle.0, &mut counters, size) }.ok()?;
    Some(counters.WorkingSetSize as u64)
}

fn image_name(handle: &LimitedHandle) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: buffer and length describe the same allocation.
    unsafe { QueryFullProcessImageNameW(handle.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.ok()?;
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    path.rsplit(['\\', '/']).next().map(str::to_owned)
}
