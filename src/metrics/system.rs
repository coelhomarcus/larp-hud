//! System-wide CPU load, CPU clocks and RAM.

use windows::Win32::System::Performance::PDH_HCOUNTER;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::core::w;

use super::pdh::{self, FMT_DOUBLE, Query};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CpuSample {
    /// Whole-machine CPU usage, 0-100, as Task Manager reports it.
    pub total_percent: Option<f32>,
    /// Average effective clock across all cores, in GHz.
    pub clock_ghz: Option<f32>,
    /// Fastest core's effective clock, in GHz.
    pub max_clock_ghz: Option<f32>,
}

pub struct CpuSampler {
    query: Query,
    utility: PDH_HCOUNTER,
    performance: PDH_HCOUNTER,
    frequency: PDH_HCOUNTER,
    buffer: Vec<u64>,
}

impl CpuSampler {
    pub fn new() -> Option<Self> {
        let query = Query::open()?;
        // "% Processor Utility" is what Task Manager shows (it accounts for boost clocks).
        let utility = query.add(w!("\\Processor Information(_Total)\\% Processor Utility"))?;
        let performance = query.add(w!("\\Processor Information(*)\\% Processor Performance"))?;
        let frequency = query.add(w!("\\Processor Information(*)\\Processor Frequency"))?;
        // Rate counters need a first collection before they produce values.
        query.collect();
        Some(Self { query, utility, performance, frequency, buffer: Vec::new() })
    }

    pub fn sample(&mut self) -> CpuSample {
        if !self.query.collect() {
            return CpuSample::default();
        }
        let mut utility = CoreValues::default();
        let mut performance = CoreValues::default();
        let mut frequency = CoreValues::default();
        for (counter, values) in
            [(self.utility, &mut utility), (self.performance, &mut performance), (self.frequency, &mut frequency)]
        {
            pdh::read_array(counter, FMT_DOUBLE, &mut self.buffer, |name, value| {
                // SAFETY: requested as a double.
                values.push(name, unsafe { value.doubleValue });
            });
        }

        // Effective clock = nominal frequency x performance ratio.
        let base_mhz = frequency.total.or(frequency.cores.iter().copied().reduce(f64::max));
        let ghz = |perf: f64| base_mhz.map(|mhz| (mhz * perf / 100.0 / 1000.0) as f32);
        let max_perf = performance.cores.iter().copied().reduce(f64::max);
        CpuSample {
            // Task Manager caps the boost-adjusted utility at 100%.
            total_percent: utility.total.map(|u| u.clamp(0.0, 100.0) as f32),
            clock_ghz: performance.total.and_then(ghz),
            max_clock_ghz: max_perf.and_then(ghz),
        }
    }
}

/// Values of a `Processor Information(*)` counter split into the overall
/// total (`_Total`) and individual logical cores (`<group>,<core>`).
#[derive(Default)]
struct CoreValues {
    total: Option<f64>,
    cores: Vec<f64>,
}

impl CoreValues {
    fn push(&mut self, instance: &str, value: f64) {
        if instance == "_Total" {
            self.total = Some(value);
        } else if !instance.ends_with("_Total") {
            self.cores.push(value);
        }
    }
}

/// (used, total) physical memory in bytes.
pub fn memory() -> Option<(u64, u64)> {
    let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: dwLength is set as the API requires.
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some((status.ullTotalPhys - status.ullAvailPhys, status.ullTotalPhys))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_total_and_cores() {
        let mut v = CoreValues::default();
        for (name, value) in [("_Total", 50.0), ("0,_Total", 50.0), ("0,0", 20.0), ("0,1", 80.0)] {
            v.push(name, value);
        }
        assert_eq!(v.total, Some(50.0));
        assert_eq!(v.cores.len(), 2);
    }
}
