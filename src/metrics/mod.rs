//! Metric collection. Everything here runs on a dedicated sampler thread so a
//! slow counter query never stalls the UI thread.

mod cpu_temp;
#[cfg(debug_assertions)]
mod demo;
mod fps;
mod gpu;
mod pdh;
mod process;
mod system;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

#[cfg(debug_assertions)]
pub use demo::preview_snapshot;
pub use fps::FpsSample;
pub use gpu::GpuSample;
pub use process::ProcessSample;
pub use system::CpuSample;

/// Everything the overlay needs for one refresh.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// The focused application, if it could be identified.
    pub process: Option<ProcessSample>,
    /// Foreground window handle (as an integer), used to pick the monitor.
    pub foreground_hwnd: isize,
    pub fps: Option<FpsSample>,
    /// False when ETW could not be started (usually: not running as admin).
    pub fps_available: bool,
    pub gpu: GpuSample,
    pub cpu: CpuSample,
    /// Hottest CPU sensor in degrees Celsius; needs the PawnIO driver and admin rights.
    pub cpu_temperature_c: Option<f32>,
    /// (used, total) physical memory in bytes.
    pub ram: Option<(u64, u64)>,
}

/// Handle to the background sampler thread. Stops the thread on drop.
pub struct SamplerThread {
    stop: Arc<AtomicBool>,
    interval_ms: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

impl SamplerThread {
    /// Spawns the sampler. `publish` is called from the sampler thread after every sample.
    pub fn spawn(interval_ms: u64, publish: impl Fn(Snapshot) + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let interval = Arc::new(AtomicU64::new(interval_ms));
        let thread = {
            let (stop, interval) = (Arc::clone(&stop), Arc::clone(&interval));
            std::thread::Builder::new()
                .name("sampler".into())
                .spawn(move || run(&stop, &interval, publish))
                .expect("failed to spawn sampler thread")
        };
        Self { stop, interval_ms: interval, thread: Some(thread) }
    }

    pub fn set_interval(&self, interval_ms: u64) {
        self.interval_ms.store(interval_ms, Ordering::Relaxed);
    }
}

impl Drop for SamplerThread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(stop: &AtomicBool, interval_ms: &AtomicU64, publish: impl Fn(Snapshot)) {
    let own_pid = std::process::id();
    let mut fps = fps::FpsTracker::start().ok();
    let mut gpu = gpu::GpuSampler::new();
    let mut cpu = system::CpuSampler::new();
    let mut cpu_temperature = cpu_temp::CpuTemperature::new();
    let mut proc_sampler = process::ProcessSampler::new();
    let mut target: Option<(u32, isize)> = None;
    #[cfg(debug_assertions)]
    let (demo, mut tick) = (demo::enabled(), 0u32);

    while !stop.load(Ordering::Relaxed) {
        // Ignore our own windows (tray menu) and keep tracking the last real app.
        if let Some((pid, hwnd)) = process::foreground_pid().filter(|(pid, _)| *pid != own_pid) {
            target = Some((pid, hwnd.0 as isize));
        }
        let pid = target.map(|(pid, _)| pid);
        // The focused process plus its same-executable relatives (browsers, launchers).
        let app = pid.map(process::app_group).unwrap_or_default();

        #[cfg_attr(not(debug_assertions), expect(unused_mut))]
        let mut snapshot = Snapshot {
            process: proc_sampler.sample(&app),
            foreground_hwnd: target.map_or(0, |(_, hwnd)| hwnd),
            fps: fps.as_mut().and_then(|f| f.sample(&app)),
            fps_available: fps.is_some(),
            gpu: gpu.sample(&app),
            cpu: cpu.as_mut().map(|c| c.sample()).unwrap_or_default(),
            cpu_temperature_c: cpu_temperature.sample(),
            ram: system::memory(),
        };
        #[cfg(debug_assertions)]
        if demo {
            tick = tick.wrapping_add(1);
            demo::fill(&mut snapshot, tick);
        }
        publish(snapshot);

        sleep_unless_stopped(stop, Duration::from_millis(interval_ms.load(Ordering::Relaxed)));
    }
}

/// Sleeps in small steps so shutdown is not delayed by a long interval.
fn sleep_unless_stopped(stop: &AtomicBool, total: Duration) {
    let step = Duration::from_millis(50);
    let mut slept = Duration::ZERO;
    while slept < total && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(step);
        slept += step;
    }
}
