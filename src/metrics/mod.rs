//! Metric collection. Everything here runs on a dedicated sampler thread so a
//! slow counter query never stalls the UI thread.

mod fps;
mod gpu;
mod process;
mod system;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

pub use fps::FpsSample;
pub use gpu::GpuSample;
pub use process::ProcessSample;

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
    pub cpu_percent: Option<f32>,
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
    let mut cpu = system::CpuSampler::default();
    let mut proc_sampler = process::ProcessSampler::new();
    let mut target: Option<(u32, isize)> = None;

    // Prime the delta-based counters so the first published sample has values.
    let _ = cpu.sample();

    while !stop.load(Ordering::Relaxed) {
        // Ignore our own windows (tray menu) and keep tracking the last real app.
        if let Some((pid, hwnd)) = process::foreground_pid().filter(|(pid, _)| *pid != own_pid) {
            target = Some((pid, hwnd.0 as isize));
        }
        let pid = target.map(|(pid, _)| pid);

        let snapshot = Snapshot {
            process: pid.and_then(|pid| proc_sampler.sample(pid)),
            foreground_hwnd: target.map_or(0, |(_, hwnd)| hwnd),
            fps: fps.as_mut().zip(pid).and_then(|(f, pid)| f.sample(pid)),
            fps_available: fps.is_some(),
            gpu: gpu.as_mut().map(|g| g.sample(pid)).unwrap_or_default(),
            cpu_percent: cpu.sample(),
            ram: system::memory(),
        };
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
