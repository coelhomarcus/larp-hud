//! Focused-window detection and per-app CPU / memory sampling.
//!
//! An "app" is the process that owns the focused window plus its relatives
//! running the same executable (browsers, Electron apps and launchers split
//! themselves into many processes).
//!
//! Anti-cheat safety: processes are only ever opened with
//! `PROCESS_QUERY_LIMITED_INFORMATION` (the same right Task Manager uses), and
//! every handle is closed before the function returns. The process list comes
//! from a Toolhelp snapshot, which opens no process at all. No memory reads,
//! no injection, no long-lived handles to the target.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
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

/// Owned handle, closed on drop.
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this wrapper and closed exactly once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Process handle with the minimum access right; closed on drop.
struct LimitedHandle(OwnedHandle);

impl LimitedHandle {
    fn open(pid: u32) -> Option<Self> {
        // SAFETY: OpenProcess with a query-only right; the handle is owned by the wrapper.
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok().map(|h| Self(OwnedHandle(h)))
    }

    fn raw(&self) -> HANDLE {
        self.0.0
    }
}

/// One row of the system process list.
#[derive(Debug, Clone, PartialEq)]
struct ProcessEntry {
    pid: u32,
    parent: u32,
    /// Executable file name, e.g. `chrome.exe`.
    name: String,
}

/// Every running process, from a Toolhelp snapshot.
fn process_list() -> Option<Vec<ProcessEntry>> {
    // SAFETY: the snapshot handle is owned and closed by OwnedHandle; the
    // entry struct is sized via dwSize as the API requires.
    unsafe {
        let snapshot = OwnedHandle(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?);
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut list = Vec::new();
        let mut ok = Process32FirstW(snapshot.0, &mut entry).is_ok();
        while ok {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            list.push(ProcessEntry {
                pid: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                name: String::from_utf16_lossy(&entry.szExeFile[..len]),
            });
            ok = Process32NextW(snapshot.0, &mut entry).is_ok();
        }
        Some(list)
    }
}

/// Process ids of the app that owns `pid`: `pid` first, then every ancestor
/// and descendant running the same executable.
pub fn app_group(pid: u32) -> Vec<u32> {
    process_list().map_or_else(|| vec![pid], |list| group(pid, &list))
}

fn group(pid: u32, list: &[ProcessEntry]) -> Vec<u32> {
    let by_pid: HashMap<u32, &ProcessEntry> = list.iter().map(|e| (e.pid, e)).collect();
    let Some(focused) = by_pid.get(&pid) else { return vec![pid] };
    let same_app = |e: &ProcessEntry| e.name.eq_ignore_ascii_case(&focused.name);

    // Climb to the topmost ancestor of the same app (guarding against pid reuse cycles).
    let mut root = *focused;
    let mut seen = HashSet::from([root.pid]);
    while let Some(parent) = by_pid.get(&root.parent).filter(|p| same_app(p) && seen.insert(p.pid)) {
        root = parent;
    }

    let mut children: HashMap<u32, Vec<&ProcessEntry>> = HashMap::new();
    for entry in list.iter().filter(|e| same_app(e)) {
        children.entry(entry.parent).or_default().push(entry);
    }
    let mut members = vec![pid];
    let mut visited = HashSet::from([root.pid]);
    let mut stack = vec![root.pid];
    while let Some(current) = stack.pop() {
        if current != pid {
            members.push(current);
        }
        for child in children.get(&current).into_iter().flatten() {
            if visited.insert(child.pid) {
                stack.push(child.pid);
            }
        }
    }
    members
}

#[derive(Debug, Clone, Default)]
pub struct ProcessSample {
    /// Executable name of the focused process.
    pub name: String,
    /// Number of processes summed into the values below.
    pub processes: usize,
    /// Share of total machine CPU time, 0-100. `None` on the first sample.
    pub cpu_percent: Option<f32>,
    /// Working set in bytes.
    pub ram_bytes: Option<u64>,
}

/// Tracks CPU time deltas for the processes of one app at a time.
pub struct ProcessSampler {
    logical_cpus: u32,
    /// Focused process: (pid, creation time, name).
    focused: Option<(u32, u64, String)>,
    /// Last CPU time per member, keyed by (pid, creation time).
    cpu_times: HashMap<(u32, u64), u64>,
    last_instant: Instant,
}

impl ProcessSampler {
    pub fn new() -> Self {
        // SAFETY: no arguments besides a constant.
        let logical_cpus = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1);
        Self { logical_cpus, focused: None, cpu_times: HashMap::new(), last_instant: Instant::now() }
    }

    /// Samples the app made of `pids`; the first one is the focused process.
    pub fn sample(&mut self, pids: &[u32]) -> Option<ProcessSample> {
        let &pid = pids.first()?;
        let Some(handle) = LimitedHandle::open(pid) else {
            // Protected or already exited: keep the name if we knew it, report no data.
            let name = self.focused.as_ref().filter(|f| f.0 == pid).map(|f| f.2.clone());
            return name.map(|name| ProcessSample { name, ..Default::default() });
        };
        let (creation, _) = process_times(&handle)?;
        let same_app = self.focused.as_ref().is_some_and(|f| f.0 == pid && f.1 == creation);
        if !same_app {
            let name = image_name(&handle).unwrap_or_else(|| format!("pid {pid}"));
            self.focused = Some((pid, creation, name));
            self.cpu_times.clear();
        }
        drop(handle);

        let now = Instant::now();
        let elapsed_100ns = now.duration_since(self.last_instant).as_nanos() as f64 / 100.0;
        self.last_instant = now;

        let mut cpu_times = HashMap::with_capacity(pids.len());
        let (mut used_100ns, mut ram, mut counted) = (0u64, 0u64, 0usize);
        for &member in pids {
            let Some(handle) = LimitedHandle::open(member) else { continue };
            let Some((created, cpu_time)) = process_times(&handle) else { continue };
            if let Some(previous) = self.cpu_times.get(&(member, created)) {
                used_100ns += cpu_time.saturating_sub(*previous);
            }
            cpu_times.insert((member, created), cpu_time);
            ram += working_set(&handle).unwrap_or(0);
            counted += 1;
        }
        // Processes that exited simply drop out of the map.
        self.cpu_times = cpu_times;

        let cpu_percent = (same_app && elapsed_100ns > 0.0).then(|| {
            (used_100ns as f64 / elapsed_100ns / f64::from(self.logical_cpus) * 100.0).clamp(0.0, 100.0) as f32
        });
        let name = self.focused.as_ref().map(|f| f.2.clone()).unwrap_or_default();
        Some(ProcessSample { name, processes: counted, cpu_percent, ram_bytes: (counted > 0).then_some(ram) })
    }
}

/// Returns (creation time, kernel + user time) in 100 ns units.
fn process_times(handle: &LimitedHandle) -> Option<(u64, u64)> {
    let (mut creation, mut exit, mut kernel, mut user) = Default::default();
    // SAFETY: valid handle and out-pointers to stack values.
    unsafe { GetProcessTimes(handle.raw(), &mut creation, &mut exit, &mut kernel, &mut user) }.ok()?;
    Some((filetime_to_u64(creation), filetime_to_u64(kernel) + filetime_to_u64(user)))
}

fn working_set(handle: &LimitedHandle) -> Option<u64> {
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: counters is a properly sized output struct.
    unsafe { GetProcessMemoryInfo(handle.raw(), &mut counters, size) }.ok()?;
    Some(counters.WorkingSetSize as u64)
}

fn image_name(handle: &LimitedHandle) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: buffer and length describe the same allocation.
    unsafe { QueryFullProcessImageNameW(handle.raw(), PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.ok()?;
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    path.rsplit(['\\', '/']).next().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(pid: u32, parent: u32, name: &str) -> ProcessEntry {
        ProcessEntry { pid, parent, name: name.into() }
    }

    #[test]
    fn groups_same_executable_relatives() {
        let list = [
            entry(1, 0, "explorer.exe"),
            entry(10, 1, "chrome.exe"),
            entry(11, 10, "chrome.exe"),
            entry(12, 10, "Chrome.exe"),
            entry(13, 11, "chrome.exe"),
            entry(14, 10, "crashpad.exe"),
            entry(20, 1, "chrome.exe"), // A separate Chrome launched by Explorer.
        ];
        let mut members = group(11, &list);
        assert_eq!(members[0], 11);
        members.sort();
        assert_eq!(members, vec![10, 11, 12, 13]);
    }

    #[test]
    fn single_process_app() {
        let list = [entry(1, 0, "explorer.exe"), entry(5, 1, "game.exe")];
        assert_eq!(group(5, &list), vec![5]);
        assert_eq!(group(99, &list), vec![99]);
    }

    #[test]
    fn survives_parent_cycles() {
        // Pid reuse can make two processes claim each other as parent.
        let list = [entry(1, 2, "a.exe"), entry(2, 1, "a.exe")];
        let mut members = group(1, &list);
        members.sort();
        assert_eq!(members, vec![1, 2]);
    }
}
