//! GPU utilization and video memory through Windows performance counters (PDH).
//!
//! These are the same counters Task Manager uses. They work for any vendor
//! (NVIDIA, AMD, Intel) and need no driver SDK, no admin rights and no access
//! to the target process.

use std::collections::HashMap;

use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1};
use windows::Win32::System::Performance::{
    PDH_FMT, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_FMT_LARGE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
};
use windows::core::{PCWSTR, w};

/// Do not clamp percentages to 100 (multi-engine sums can briefly exceed it).
const PDH_FMT_NOCAP100: u32 = 0x8000;
const ERROR_SUCCESS: u32 = 0;

#[derive(Debug, Clone, Copy, Default)]
pub struct GpuSample {
    /// Busiest GPU engine across all adapters, 0-100.
    pub total_percent: Option<f32>,
    /// Busiest engine used by the target process, 0-100.
    pub process_percent: Option<f32>,
    /// Dedicated video memory in use by all processes.
    pub vram_used: Option<u64>,
    /// Dedicated video memory installed (hardware adapters only).
    pub vram_total: Option<u64>,
    /// Dedicated video memory used by the target process.
    pub process_vram: Option<u64>,
}

pub struct GpuSampler {
    query: PDH_HQUERY,
    engine: PDH_HCOUNTER,
    process_memory: PDH_HCOUNTER,
    adapter_memory: PDH_HCOUNTER,
    vram_total: Option<u64>,
    buffer: Vec<u64>,
}

impl GpuSampler {
    /// Returns `None` when GPU counters are unavailable (e.g. some VMs).
    pub fn new() -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        // SAFETY: out-pointer to a stack value.
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != ERROR_SUCCESS {
            return None;
        }
        let add = |path: PCWSTR| {
            let mut counter = PDH_HCOUNTER::default();
            // SAFETY: valid query handle and static counter path.
            let status = unsafe { PdhAddEnglishCounterW(query, path, 0, &mut counter) };
            (status == ERROR_SUCCESS).then_some(counter)
        };
        let counters = (
            add(w!("\\GPU Engine(*)\\Utilization Percentage")),
            add(w!("\\GPU Process Memory(*)\\Dedicated Usage")),
            add(w!("\\GPU Adapter Memory(*)\\Dedicated Usage")),
        );
        let (Some(engine), Some(process_memory), Some(adapter_memory)) = counters else {
            // SAFETY: query was opened above.
            unsafe { PdhCloseQuery(query) };
            return None;
        };
        // Rate counters need a first collection before they produce values.
        // SAFETY: valid query handle.
        unsafe { PdhCollectQueryData(query) };
        Some(Self {
            query,
            engine,
            process_memory,
            adapter_memory,
            vram_total: dedicated_vram_total(),
            buffer: Vec::new(),
        })
    }

    pub fn sample(&mut self, target_pid: Option<u32>) -> GpuSample {
        // SAFETY: valid query handle.
        if unsafe { PdhCollectQueryData(self.query) } != ERROR_SUCCESS {
            return GpuSample { vram_total: self.vram_total, ..Default::default() };
        }

        let mut engine_totals: HashMap<String, f64> = HashMap::new();
        let mut process_engines: HashMap<String, f64> = HashMap::new();
        let fmt = PDH_FMT(PDH_FMT_DOUBLE.0 | PDH_FMT_NOCAP100);
        let engine_ok = read_array(self.engine, fmt, &mut self.buffer, |name, value| {
            // SAFETY: requested as PDH_FMT_DOUBLE.
            let value = unsafe { value.doubleValue };
            let Some(instance) = EngineInstance::parse(name) else { return };
            *engine_totals.entry(instance.engine.to_owned()).or_default() += value;
            if Some(instance.pid) == target_pid {
                *process_engines.entry(instance.engine.to_owned()).or_default() += value;
            }
        });

        let mut process_vram = None::<u64>;
        read_array(self.process_memory, PDH_FMT_LARGE, &mut self.buffer, |name, value| {
            // SAFETY: requested as PDH_FMT_LARGE.
            let value = unsafe { value.largeValue }.max(0) as u64;
            if target_pid.is_some() && parse_pid(name) == target_pid {
                *process_vram.get_or_insert(0) += value;
            }
        });

        let mut vram_used = None::<u64>;
        read_array(self.adapter_memory, PDH_FMT_LARGE, &mut self.buffer, |_, value| {
            // SAFETY: requested as PDH_FMT_LARGE.
            *vram_used.get_or_insert(0) += unsafe { value.largeValue }.max(0) as u64;
        });

        let busiest = |m: &HashMap<String, f64>| m.values().copied().fold(0.0f64, f64::max).clamp(0.0, 100.0) as f32;
        GpuSample {
            total_percent: engine_ok.then(|| busiest(&engine_totals)),
            process_percent: (engine_ok && target_pid.is_some()).then(|| busiest(&process_engines)),
            vram_used,
            vram_total: self.vram_total,
            process_vram: target_pid.map(|_| process_vram.unwrap_or(0)),
        }
    }
}

impl Drop for GpuSampler {
    fn drop(&mut self) {
        // SAFETY: query is owned by this struct; closing it frees its counters.
        unsafe { PdhCloseQuery(self.query) };
    }
}

/// Reads every instance of a wildcard counter, calling `f(instance_name, value)`.
fn read_array(
    counter: PDH_HCOUNTER,
    fmt: PDH_FMT,
    buffer: &mut Vec<u64>,
    mut f: impl FnMut(&str, &windows::Win32::System::Performance::PDH_FMT_COUNTERVALUE_0),
) -> bool {
    for _ in 0..3 {
        let mut size = (buffer.len() * 8) as u32;
        let mut count = 0u32;
        let items = (!buffer.is_empty()).then_some(buffer.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W);
        // SAFETY: size matches the buffer passed in (or 0 with no buffer to query the size).
        let status = unsafe { PdhGetFormattedCounterArrayW(counter, fmt, &mut size, &mut count, items) };
        if status == PDH_MORE_DATA {
            // u64 storage keeps the buffer aligned for the item structs; extra room
            // absorbs instances that appear between the size query and the read.
            *buffer = vec![0u64; (size as usize).div_ceil(8) + 512];
            continue;
        }
        if status != ERROR_SUCCESS {
            return false;
        }
        // SAFETY: PDH wrote `count` items at the start of the buffer; names point into the same buffer.
        let items = unsafe {
            std::slice::from_raw_parts(buffer.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W, count as usize)
        };
        for item in items {
            if item.FmtValue.CStatus != ERROR_SUCCESS {
                continue;
            }
            // SAFETY: szName is a valid null-terminated string inside the buffer.
            let Ok(name) = (unsafe { item.szName.to_string() }) else { continue };
            f(&name, &item.FmtValue.Anonymous);
        }
        return true;
    }
    false
}

/// A parsed `GPU Engine` instance name, e.g.
/// `pid_1234_luid_0x00000000_0x0000D1B6_phys_0_eng_0_engtype_3D`.
#[derive(Debug, PartialEq)]
struct EngineInstance<'a> {
    pid: u32,
    /// Physical engine identity (`luid_..._eng_N`), shared by all processes using it.
    engine: &'a str,
}

impl<'a> EngineInstance<'a> {
    fn parse(name: &'a str) -> Option<Self> {
        let pid = parse_pid(name)?;
        let start = name.find("luid_")?;
        let end = name.find("_engtype_").unwrap_or(name.len());
        Some(Self { pid, engine: name.get(start..end)? })
    }
}

/// Extracts the pid from instance names that start with `pid_<number>_`.
fn parse_pid(name: &str) -> Option<u32> {
    name.strip_prefix("pid_")?.split('_').next()?.parse().ok()
}

/// Sum of dedicated memory of all hardware adapters.
fn dedicated_vram_total() -> Option<u64> {
    // SAFETY: COM factory creation and enumeration; interfaces are released on drop.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut total = 0u64;
        let mut index = 0;
        while let Ok(adapter) = factory.EnumAdapters1(index) {
            index += 1;
            let Ok(desc) = adapter.GetDesc1() else { continue };
            if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            total += desc.DedicatedVideoMemory as u64;
        }
        (total > 0).then_some(total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_engine_instance() {
        let name = "pid_1234_luid_0x00000000_0x0000D1B6_phys_0_eng_3_engtype_VideoDecode";
        assert_eq!(
            EngineInstance::parse(name),
            Some(EngineInstance { pid: 1234, engine: "luid_0x00000000_0x0000D1B6_phys_0_eng_3" })
        );
    }

    #[test]
    fn parses_process_memory_pid() {
        assert_eq!(parse_pid("pid_42_luid_0x00000000_0x0000D1B6_phys_0"), Some(42));
        assert_eq!(parse_pid("luid_0x00000000_0x0000D1B6_phys_0"), None);
    }
}
