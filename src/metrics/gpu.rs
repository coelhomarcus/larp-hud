//! GPU utilization, video memory and temperature.
//!
//! Utilization and memory come from the Windows GPU performance counters
//! (the ones Task Manager uses); temperature comes from the WDDM adapter
//! performance data (also what Task Manager shows). Both are vendor-neutral
//! (NVIDIA, AMD, Intel), need no driver SDK, no admin rights and no access to
//! the target process.

use std::collections::HashMap;

use windows::Wdk::Graphics::Direct3D::{
    D3DKMT_ADAPTER_PERFDATA, D3DKMT_CLOSEADAPTER, D3DKMT_OPENADAPTERFROMLUID, D3DKMT_QUERYADAPTERINFO,
    D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo, KMTQAITYPE_ADAPTERPERFDATA,
};
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1};
use windows::Win32::System::Performance::PDH_HCOUNTER;
use windows::core::w;

use super::pdh::{self, FMT_DOUBLE, FMT_LARGE, Query};

#[derive(Debug, Clone, Copy, Default)]
pub struct GpuSample {
    /// Busiest engine used by the target process, 0-100.
    pub process_percent: Option<f32>,
    /// Dedicated video memory installed (hardware adapters only).
    pub vram_total: Option<u64>,
    /// Dedicated video memory used by the target process.
    pub process_vram: Option<u64>,
    /// Hottest GPU, in degrees Celsius.
    pub temperature_c: Option<f32>,
}

pub struct GpuSampler {
    query: Option<Query>,
    engine: PDH_HCOUNTER,
    process_memory: PDH_HCOUNTER,
    adapters: Vec<LUID>,
    vram_total: Option<u64>,
    buffer: Vec<u64>,
}

impl GpuSampler {
    pub fn new() -> Self {
        let (adapters, vram_total) = hardware_adapters();
        let counters = Query::open().and_then(|query| {
            let engine = query.add(w!("\\GPU Engine(*)\\Utilization Percentage"))?;
            let process_memory = query.add(w!("\\GPU Process Memory(*)\\Dedicated Usage"))?;
            // Rate counters need a first collection before they produce values.
            query.collect();
            Some((query, engine, process_memory))
        });
        let (query, engine, process_memory) = match counters {
            Some((q, e, m)) => (Some(q), e, m),
            // GPU counters are missing on some VMs; temperature may still work.
            None => (None, PDH_HCOUNTER::default(), PDH_HCOUNTER::default()),
        };
        Self { query, engine, process_memory, adapters, vram_total, buffer: Vec::new() }
    }

    pub fn sample(&mut self, target_pid: Option<u32>) -> GpuSample {
        let mut sample = GpuSample {
            vram_total: self.vram_total,
            temperature_c: self.adapters.iter().filter_map(|luid| adapter_temperature(*luid)).reduce(f32::max),
            ..Default::default()
        };
        let (Some(query), Some(pid)) = (&self.query, target_pid) else { return sample };
        if !query.collect() {
            return sample;
        }

        let mut engines: HashMap<String, f64> = HashMap::new();
        let engine_ok = pdh::read_array(self.engine, FMT_DOUBLE, &mut self.buffer, |name, value| {
            let Some(instance) = EngineInstance::parse(name).filter(|i| i.pid == pid) else { return };
            // SAFETY: requested as a double.
            *engines.entry(instance.engine.to_owned()).or_default() += unsafe { value.doubleValue };
        });
        if engine_ok {
            sample.process_percent = Some(engines.values().copied().fold(0.0f64, f64::max).clamp(0.0, 100.0) as f32);
        }

        let mut vram = 0u64;
        let memory_ok = pdh::read_array(self.process_memory, FMT_LARGE, &mut self.buffer, |name, value| {
            if parse_pid(name) == Some(pid) {
                // SAFETY: requested as a 64-bit integer.
                vram += unsafe { value.largeValue }.max(0) as u64;
            }
        });
        sample.process_vram = memory_ok.then_some(vram);
        sample
    }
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
fn adapter_temperature(luid: LUID) -> Option<f32> {
    // SAFETY: the adapter handle is closed before returning; the query buffer
    // is a properly sized, zero-initialised D3DKMT_ADAPTER_PERFDATA.
    unsafe {
        let mut open = D3DKMT_OPENADAPTERFROMLUID { AdapterLuid: luid, hAdapter: 0 };
        D3DKMTOpenAdapterFromLuid(&mut open).ok().ok()?;
        let mut perf = D3DKMT_ADAPTER_PERFDATA::default();
        let mut query = D3DKMT_QUERYADAPTERINFO {
            hAdapter: open.hAdapter,
            Type: KMTQAITYPE_ADAPTERPERFDATA,
            pPrivateDriverData: &mut perf as *mut _ as *mut _,
            PrivateDriverDataSize: size_of::<D3DKMT_ADAPTER_PERFDATA>() as u32,
        };
        let status = D3DKMTQueryAdapterInfo(&mut query);
        let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: open.hAdapter });
        status.ok().ok()?;
        // Reported in deci-Celsius; 0 means the driver does not expose it.
        (perf.Temperature > 0).then(|| perf.Temperature as f32 / 10.0)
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
