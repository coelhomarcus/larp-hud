//! System-wide CPU and RAM usage.

use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

use super::process::filetime_to_u64;

#[derive(Default)]
pub struct CpuSampler {
    last: Option<(u64, u64)>, // (idle, total)
}

impl CpuSampler {
    /// Total CPU usage since the previous call, 0-100. `None` on the first call.
    pub fn sample(&mut self) -> Option<f32> {
        let (mut idle, mut kernel, mut user) = Default::default();
        // SAFETY: out-pointers to stack values.
        unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
        let idle = filetime_to_u64(idle);
        // Kernel time already includes idle time.
        let total = filetime_to_u64(kernel) + filetime_to_u64(user);

        let previous = self.last.replace((idle, total));
        let (last_idle, last_total) = previous?;
        let d_total = total.saturating_sub(last_total);
        if d_total == 0 {
            return None;
        }
        let d_idle = idle.saturating_sub(last_idle);
        Some((100.0 * (1.0 - d_idle as f64 / d_total as f64)).clamp(0.0, 100.0) as f32)
    }
}

/// (used, total) physical memory in bytes.
pub fn memory() -> Option<(u64, u64)> {
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: dwLength is set as the API requires.
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some((status.ullTotalPhys - status.ullAvailPhys, status.ullTotalPhys))
}
