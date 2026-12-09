//! GPU utilization, video memory, core clock and temperature.
//!
//! Utilization and memory come from the Windows GPU performance counters
//! (the ones Task Manager uses); clock and temperature come from the WDDM
//! adapter performance data (also what Task Manager shows). Both are vendor-neutral
//! (NVIDIA, AMD, Intel), need no driver SDK, no admin rights and no access to
//! the target process.

use std::collections::HashMap;

use windows::Wdk::Graphics::Direct3D::{
    D3DKMT_ADAPTER_PERFDATA, D3DKMT_CLOSEADAPTER, D3DKMT_NODE_PERFDATA, D3DKMT_OPENADAPTERFROMLUID,
    D3DKMT_QUERYADAPTERINFO, D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo,
    KMTQAITYPE_ADAPTERPERFDATA, KMTQAITYPE_NODEPERFDATA, KMTQUERYADAPTERINFOTYPE,
};
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1};
use windows::Win32::System::Performance::PDH_HCOUNTER;
use windows::core::w;

use super::pdh::{self, FMT_DOUBLE, FMT_LARGE, Query};

#[derive(Debug, Clone, Copy, Default)]
pub struct GpuSample {
    /// Busiest engine used by the target app's processes, 0-100.
    pub process_percent: Option<f32>,
    /// Busiest engine across all processes and adapters, 0-100.
    pub total_percent: Option<f32>,
    /// Dedicated video memory installed (hardware adapters only).
    pub vram_total: Option<u64>,
    /// Dedicated video memory used by the target app's processes.
    pub process_vram: Option<u64>,
    /// Dedicated video memory used by all processes.
    pub vram_used: Option<u64>,
    /// Hottest GPU, in degrees Celsius.
    pub temperature_c: Option<f32>,
    /// Fastest GPU's current core (3D engine) clock, in GHz.
    pub clock_ghz: Option<f32>,
}

/// PDH counters for GPU usage; missing on some VMs.
struct Counters {
    query: Query,
    engine: PDH_HCOUNTER,
    process_memory: PDH_HCOUNTER,
    adapter_memory: PDH_HCOUNTER,
}

pub struct GpuSampler {
    counters: Option<Counters>,
    adapters: Vec<LUID>,
    vram_total: Option<u64>,
    buffer: Vec<u64>,
}

impl GpuSampler {
    pub fn new() -> Self {
        let (adapters, vram_total) = hardware_adapters();
        let counters = Query::open().and_then(|query| {
            let engine = query.add(w!(r"\GPU Engine(*)\Utilization Percentage"))?;
            let process_memory = query.add(w!(r"\GPU Process Memory(*)\Dedicated Usage"))?;
            let adapter_memory = query.add(w!(r"\GPU Adapter Memory(*)\Dedicated Usage"))?;
            // Rate counters need a first collection before they produce values.
            query.collect();
            Some(Counters { query, engine, process_memory, adapter_memory })
        });
        Self { counters, adapters, vram_total, buffer: Vec::new() }
    }

    /// Samples the GPU; per-app values are summed over `target` pids.
    pub fn sample(&mut self, target: &[u32]) -> GpuSample {
        let mut sample = GpuSample {
            vram_total: self.vram_total,
            temperature_c: self.adapters.iter().filter_map(|luid| adapter_temperature(*luid)).reduce(f32::max),
            clock_ghz: self.adapters.iter().filter_map(|luid| adapter_clock_ghz(*luid)).reduce(f32::max),
            ..Default::default()
        };
        let Some(c) = &self.counters else { return sample };
        if !c.query.collect() {
            return sample;
        }

        // Per engine: summed over all processes, and over the target only.
        let mut all: HashMap<String, f64> = HashMap::new();
        let mut app: HashMap<String, f64> = HashMap::new();
        let engine_ok = pdh::read_array(c.engine, FMT_DOUBLE, &mut self.buffer, |name, value| {
            let Some(instance) = EngineInstance::parse(name) else { return };
            // SAFETY: requested as a double.
            let value = unsafe { value.doubleValue };
            *all.entry(instance.engine.to_owned()).or_default() += value;
            if target.contains(&instance.pid) {
                *app.entry(instance.engine.to_owned()).or_default() += value;
            }
        });
        if engine_ok {
            sample.total_percent = Some(busiest(&all));
            sample.process_percent = (!target.is_empty()).then(|| busiest(&app));
        }

        if !target.is_empty() {
            let mut vram = 0u64;
            let ok = pdh::read_array(c.process_memory, FMT_LARGE, &mut self.buffer, |name, value| {
                if parse_pid(name).is_some_and(|pid| target.contains(&pid)) {
                    // SAFETY: requested as a 64-bit integer.
                    vram += unsafe { value.largeValue }.max(0) as u64;
                }
            });
            sample.process_vram = ok.then_some(vram);
        }

        let mut used = 0u64;
        let ok = pdh::read_array(c.adapter_memory, FMT_LARGE, &mut self.buffer, |_, value| {
            // SAFETY: requested as a 64-bit integer.
            used += unsafe { value.largeValue }.max(0) as u64;
        });
        sample.vram_used = ok.then_some(used);
        sample
    }
}

/// Task Manager's definition of GPU usage: the busiest engine.
fn busiest(engines: &HashMap<String, f64>) -> f32 {
    engines.values().copied().fold(0.0f64, f64::max).clamp(0.0, 100.0) as f32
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

/// LUIDs of hardware adapters and the sum of their dedicated memory.
fn hardware_adapters() -> (Vec<LUID>, Option<u64>) {
    let mut luids = Vec::new();
    let mut total = 0u64;
    // SAFETY: COM factory creation and enumeration; interfaces are released on drop.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return (luids, None) };
        let mut index = 0;
        while let Ok(adapter) = factory.EnumAdapters1(index) {
            index += 1;
            let Ok(desc) = adapter.GetDesc1() else { continue };
            if desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            total += desc.DedicatedVideoMemory as u64;
            luids.push(desc.AdapterLuid);
        }
    }
    (luids, (total > 0).then_some(total))
}

/// GPU temperature reported by the WDDM driver (WDDM 2.5+), in Celsius.
/// Runs one `D3DKMTQueryAdapterInfo` query of type `kind` on the adapter
/// `luid`, starting from `data` (which carries input fields such as the node).
fn query_adapter<T: Copy>(luid: LUID, kind: KMTQUERYADAPTERINFOTYPE, mut data: T) -> Option<T> {
    // SAFETY: the adapter handle is closed before returning; `data` is a
    // plain-old-data D3DKMT struct whose exact size is passed with it.
    unsafe {
        let mut open = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: luid, hAdapter: 0 };
        D3DKMTOpenAdapterFromLuid(&mut open).ok().ok()?;
        let mut query = D3DKMT_QUERYADAPTERINFO {
            hAdapter: open.hAdapter,
            Type: kind,
            pPrivateDriverData: &mut data as *mut T as *mut _,
            PrivateDriverDataSize: size_of::<T>() as u32,
        };
        let status = D3DKMTQueryAdapterInfo(&mut query);
        let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: open.hAdapter });
        status.ok().ok()?;
    }
    Some(data)
}

fn adapter_temperature(luid: LUID) -> Option<f32> {
    let perf = query_adapter(luid, KMTQAITYPE_ADAPTERPERFDATA, D3DKMT_ADAPTER_PERFDATA::default())?;
    // Reported in deci-Celsius; 0 means the driver does not expose it.
    (perf.Temperature > 0).then(|| perf.Temperature as f32 / 10.0)
}

/// Core clock of node 0, the 3D engine on NVIDIA, AMD and Intel drivers.
fn adapter_clock_ghz(luid: LUID) -> Option<f32> {
    let node = D3DKMT_NODE_PERFDATA { NodeOrdinal: 0, ..Default::default() };
    let perf = query_adapter(luid, KMTQAITYPE_NODEPERFDATA, node)?;
    // In Hz; 0 means the driver does not expose it.
    (perf.Frequency > 0).then(|| (perf.Frequency as f64 / 1e9) as f32)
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
