//! Frame rate measurement through Event Tracing for Windows (ETW).
//!
//! This is the same technique PresentMon, CapFrameX and Intel's tools use:
//! Windows already emits a "present" event for every frame, and we simply
//! listen to it. Nothing is injected into the game, no graphics API is hooked
//! and the game process is never opened, which keeps this invisible to
//! anti-cheat software.
//!
//! Two sources are combined per process:
//! - **Runtime** events from the DXGI and D3D9 runtimes (Direct3D 9-12). One
//!   event per `Present` call: the most precise source.
//! - **Kernel** events from the graphics kernel (DxgKrnl), emitted for every
//!   present that reaches the display stack whatever the API. This covers
//!   OpenGL (e.g. Minecraft / `javaw.exe`), Vulkan and anything else that does
//!   not go through DXGI. Used only when a process has no runtime events, so
//!   Direct3D frames are never counted twice.
//!
//! Real-time ETW sessions require administrator rights (or membership in the
//! "Performance Log Users" group). Without them the FPS readout is disabled.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ferrisetw::provider::{EventFilter, Provider};
use ferrisetw::trace::{UserTrace, stop_trace_by_name};
use ferrisetw::{EventRecord, SchemaLocator};
use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;

const SESSION_NAME: &str = "larp-hud-present-tracker";

/// Microsoft-Windows-DXGI (D3D10/11/12 and most modern games).
const DXGI_PROVIDER: &str = "CA11C036-0102-4A2D-A6AD-F03CFED5D3C9";
const DXGI_PRESENT_START: u16 = 42;
const DXGI_PRESENT_MPO_START: u16 = 55;
/// Microsoft-Windows-D3D9 (older games).
const D3D9_PROVIDER: &str = "783ACA0A-790E-4D7F-8451-AA850511C6B9";
const D3D9_PRESENT_START: u16 = 1;
/// "Events" keyword of the DXGI and D3D9 providers.
const RUNTIME_KEYWORD: u64 = 0x2;
/// Microsoft-Windows-DxgKrnl (every API: OpenGL, Vulkan, Direct3D, GDI).
const DXGKRNL_PROVIDER: &str = "802EC45A-1E99-4B83-9920-87C98277BA9D";
/// `Present_Info` (task "Present"): logged at the end of every D3DKMTPresent,
/// in the context of the presenting process.
const DXGKRNL_PRESENT_INFO: u16 = 184;
/// "Present" keyword: keeps the session to present-related kernel events only.
const DXGKRNL_PRESENT_KEYWORD: u64 = 0x800_0000;

/// ETW timestamps are FILETIME values: 100 ns ticks.
const TICKS_PER_SEC: i64 = 10_000_000;
/// How much present history to keep per process.
const KEEP_TICKS: i64 = 2 * TICKS_PER_SEC;
/// Processes with no presents for this long are forgotten.
const FORGET_TICKS: i64 = 10 * TICKS_PER_SEC;
/// A process that stopped presenting for this long reports 0 FPS.
const STALE_TICKS: i64 = 2 * TICKS_PER_SEC;
/// Window used for the min / max readout.
const RANGE_WINDOW: Duration = Duration::from_secs(10);
/// Frames considered for the 1% low.
const LOW_WINDOW_TICKS: i64 = 10 * TICKS_PER_SEC;
const TICKS_PER_MS: f64 = 10_000.0;

/// Present timestamps per process.
type PresentMap = HashMap<u32, VecDeque<i64>>;

#[derive(Default)]
struct Presents {
    runtime: PresentMap,
    kernel: PresentMap,
}

#[derive(Clone, Copy)]
enum Source {
    Runtime,
    Kernel,
}

type SharedPresents = Arc<Mutex<Presents>>;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct FpsSample {
    pub fps: f32,
    pub frame_time_ms: f32,
    /// Lowest and highest FPS seen for this process over the last few seconds.
    pub low: f32,
    pub high: f32,
    /// 1% low: the frame rate that 99% of the frames of the last 10 seconds
    /// beat (1000 / 99th-percentile frame time). Captures stutter that the
    /// average hides.
    pub one_percent_low: Option<f32>,
    /// Instantaneous FPS of every recent frame (1000 / frame time), oldest
    /// first. Drives the frame graph.
    pub frame_fps: Vec<f32>,
}

pub struct FpsTracker {
    _trace: UserTrace,
    presents: SharedPresents,
    history_pid: u32,
    history: VecDeque<(Instant, f32)>,
    frames: FrameLog,
}

/// Frame times of the tracked process over the last [`LOW_WINDOW_TICKS`].
#[derive(Default)]
struct FrameLog {
    /// (present timestamp, frame time in ms), oldest first.
    frames: VecDeque<(i64, f32)>,
}

impl FrameLog {
    /// Appends the frames presented after the newest one already logged.
    fn extend(&mut self, presents: &VecDeque<i64>) {
        let after = self.frames.back().map_or(i64::MIN, |&(t, _)| t);
        for (&a, &b) in presents.iter().zip(presents.iter().skip(1)) {
            if b > after && b > a {
                self.frames.push_back((b, ((b - a) as f64 / TICKS_PER_MS) as f32));
            }
        }
        if let Some(&(last, _)) = self.frames.back() {
            while self.frames.front().is_some_and(|&(t, _)| last - t > LOW_WINDOW_TICKS) {
                self.frames.pop_front();
            }
        }
    }

    fn one_percent_low(&self) -> Option<f32> {
        one_percent_low(self.frames.iter().map(|&(_, ms)| ms).collect())
    }
}

/// 1000 / 99th-percentile frame time.
fn one_percent_low(mut frame_times_ms: Vec<f32>) -> Option<f32> {
    if frame_times_ms.len() < 2 {
        return None;
    }
    frame_times_ms.sort_by(f32::total_cmp);
    // Nearest rank: the ceil(1% of n)-th slowest frame.
    let n = frame_times_ms.len();
    let worst = frame_times_ms[n - n.div_ceil(100)];
    (worst > 0.0).then(|| 1000.0 / worst)
}

impl FpsTracker {
    /// Starts the ETW session. Fails without administrator rights.
    pub fn start() -> Result<Self, String> {
        let presents: SharedPresents = Arc::default();
        // If the kernel provider cannot be enabled, Direct3D FPS still works.
        let trace = Self::start_session(&presents, true).or_else(|_| Self::start_session(&presents, false))?;
        Ok(Self { _trace: trace, presents, history_pid: 0, history: VecDeque::new(), frames: FrameLog::default() })
    }

    fn start_session(presents: &SharedPresents, with_kernel: bool) -> Result<UserTrace, String> {
        // A crashed previous run (or a failed attempt) may have left the session alive.
        let _ = stop_trace_by_name(SESSION_NAME);

        let provider = |guid: &str, keyword: u64, ids: Vec<u16>, source: Source| {
            let sink = Arc::clone(presents);
            let wanted = ids.clone();
            Provider::by_guid(guid)
                .any(keyword)
                .level(4)
                .add_filter(EventFilter::ByEventIds(ids))
                .add_callback(move |record: &EventRecord, _: &SchemaLocator| {
                    // The ID filter runs inside ETW; this check keeps us correct
                    // even where a provider ignores it.
                    if wanted.contains(&record.event_id()) {
                        record_present(&sink, record, source);
                    }
                })
                .build()
        };

        let mut builder = UserTrace::new()
            .named(SESSION_NAME.to_owned())
            .enable(provider(
                DXGI_PROVIDER,
                RUNTIME_KEYWORD,
                vec![DXGI_PRESENT_START, DXGI_PRESENT_MPO_START],
                Source::Runtime,
            ))
            .enable(provider(D3D9_PROVIDER, RUNTIME_KEYWORD, vec![D3D9_PRESENT_START], Source::Runtime));
        if with_kernel {
            builder = builder.enable(provider(
                DXGKRNL_PROVIDER,
                DXGKRNL_PRESENT_KEYWORD,
                vec![DXGKRNL_PRESENT_INFO],
                Source::Kernel,
            ));
        }
        builder.start_and_process().map_err(|e| format!("{e:?}"))
    }

    /// Frame statistics for `pid`, or `None` if it has not presented any frames.
    /// Samples the app made of `pids` (focused process first). The frame
    /// rate comes from whichever of them is presenting frames.
    pub fn sample(&mut self, pids: &[u32]) -> Option<FpsSample> {
        let now = now_ticks();
        let (fps, frame_time_ms, frame_fps) = {
            let mut guard = self.presents.lock().ok()?;
            let all = &mut *guard;
            for map in [&mut all.runtime, &mut all.kernel] {
                map.retain(|_, q| q.back().is_some_and(|&t| now - t < FORGET_TICKS));
            }
            let pid = pick_pid(all, pids, now)?;
            if self.history_pid != pid {
                self.history_pid = pid;
                self.history.clear();
                self.frames = FrameLog::default();
            }
            let presents = pick_source(all, pid, now)?;
            let (fps, frame_time_ms) = compute_rate(presents, now)?;
            let frame_fps = if fps > 0.0 { frame_rates(presents) } else { Vec::new() };
            self.frames.extend(presents);
            (fps, frame_time_ms, frame_fps)
        };

        let instant = Instant::now();
        self.history.push_back((instant, fps));
        while self.history.front().is_some_and(|(t, _)| instant.duration_since(*t) > RANGE_WINDOW) {
            self.history.pop_front();
        }
        let low = self.history.iter().map(|(_, f)| *f).fold(f32::MAX, f32::min);
        let high = self.history.iter().map(|(_, f)| *f).fold(0.0, f32::max);

        let one_percent_low = self.frames.one_percent_low();
        Some(FpsSample { fps, frame_time_ms, low, high, one_percent_low, frame_fps })
    }
}

fn record_present(presents: &SharedPresents, record: &EventRecord, source: Source) {
    let ts = record.raw_timestamp();
    let Ok(mut all) = presents.lock() else { return };
    let map = match source {
        Source::Runtime => &mut all.runtime,
        Source::Kernel => &mut all.kernel,
    };
    let queue = map.entry(record.process_id()).or_default();
    queue.push_back(ts);
    while queue.front().is_some_and(|&t| ts - t > KEEP_TICKS) {
        queue.pop_front();
    }
}

/// The first of `pids` presenting frames right now, else the first one with
/// any presents, else the focused process.
fn pick_pid(all: &Presents, pids: &[u32], now: i64) -> Option<u32> {
    let presents = |pid: &u32| all.runtime.get(pid).into_iter().chain(all.kernel.get(pid));
    let fresh = |pid: &&u32| presents(pid).any(|q| q.back().is_some_and(|&t| now - t < STALE_TICKS));
    let any = |pid: &&u32| presents(pid).next().is_some();
    pids.iter().find(fresh).or_else(|| pids.iter().find(any)).or(pids.first()).copied()
}

/// Runtime (Direct3D) presents when the process is producing them, otherwise
/// kernel presents (OpenGL, Vulkan, ...). Never mixes both.
fn pick_source(all: &Presents, pid: u32, now: i64) -> Option<&VecDeque<i64>> {
    let fresh = |q: &&VecDeque<i64>| q.back().is_some_and(|&t| now - t < STALE_TICKS);
    let runtime = all.runtime.get(&pid);
    let kernel = all.kernel.get(&pid);
    runtime.filter(fresh).or(kernel.filter(fresh)).or(runtime).or(kernel)
}

/// Returns (fps, average frame time in ms) from the last second of presents.
fn compute_rate(presents: &VecDeque<i64>, now: i64) -> Option<(f32, f32)> {
    let last = *presents.back()?;
    if now - last > STALE_TICKS {
        return Some((0.0, 0.0));
    }
    // ETW delivers events in batches, so measure the second ending at the
    // newest event instead of the second ending "now".
    let window_start = last - TICKS_PER_SEC;
    let mut in_window = presents.iter().rev().take_while(|&&t| t > window_start);
    let mut first = last;
    let mut frames = 0u32;
    for &t in in_window.by_ref() {
        first = t;
        frames += 1;
    }
    if frames < 2 || last <= first {
        return None;
    }
    let span_secs = (last - first) as f64 / TICKS_PER_SEC as f64;
    let intervals = f64::from(frames - 1);
    let fps = intervals / span_secs;
    Some((fps as f32, (span_secs * 1000.0 / intervals) as f32))
}

/// Instantaneous FPS between consecutive presents.
fn frame_rates(presents: &VecDeque<i64>) -> Vec<f32> {
    presents
        .iter()
        .zip(presents.iter().skip(1))
        .filter(|(a, b)| b > a)
        .map(|(a, b)| (TICKS_PER_SEC as f64 / (b - a) as f64) as f32)
        .collect()
}

fn now_ticks() -> i64 {
    // SAFETY: no arguments, returns a value.
    let ft = unsafe { GetSystemTimePreciseAsFileTime() };
    super::process::filetime_to_u64(ft) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(fps: i64, count: i64) -> VecDeque<i64> {
        (0..count).map(|i| 1_000 * TICKS_PER_SEC + i * TICKS_PER_SEC / fps).collect()
    }

    #[test]
    fn steady_sixty_fps() {
        let q = frames(60, 120);
        let (fps, ms) = compute_rate(&q, *q.back().unwrap()).unwrap();
        assert!((fps - 60.0).abs() < 0.5, "fps = {fps}");
        assert!((ms - 16.67).abs() < 0.1, "ms = {ms}");
    }

    #[test]
    fn stale_process_reports_zero() {
        let q = frames(60, 120);
        let now = *q.back().unwrap() + 3 * TICKS_PER_SEC;
        assert_eq!(compute_rate(&q, now), Some((0.0, 0.0)));
    }

    #[test]
    fn prefers_runtime_presents_over_kernel() {
        let mut all = Presents::default();
        all.runtime.insert(1, frames(60, 10));
        all.kernel.insert(1, frames(120, 10));
        let now = *all.runtime[&1].back().unwrap();
        assert_eq!(pick_source(&all, 1, now), all.runtime.get(&1));
    }

    #[test]
    fn falls_back_to_kernel_presents() {
        let mut all = Presents::default();
        all.kernel.insert(7, frames(60, 10));
        let now = *all.kernel[&7].back().unwrap();
        assert_eq!(pick_source(&all, 7, now), all.kernel.get(&7));
        assert_eq!(pick_source(&all, 8, now), None);
    }

    #[test]
    fn stale_runtime_yields_to_live_kernel() {
        let mut all = Presents::default();
        all.runtime.insert(1, frames(60, 10));
        let later: VecDeque<i64> = frames(60, 10).iter().map(|t| t + 5 * TICKS_PER_SEC).collect();
        let now = *later.back().unwrap();
        all.kernel.insert(1, later);
        assert_eq!(pick_source(&all, 1, now), all.kernel.get(&1));
    }

    #[test]
    fn per_frame_rates() {
        let rates = frame_rates(&frames(100, 5));
        assert_eq!(rates.len(), 4);
        assert!(rates.iter().all(|r| (r - 100.0).abs() < 0.01));
    }

    #[test]
    fn single_frame_has_no_rate() {
        let q = frames(60, 1);
        assert_eq!(compute_rate(&q, *q.back().unwrap()), None);
    }

    #[test]
    fn picks_the_presenting_process_of_an_app() {
        let mut all = Presents::default();
        let now = 1_002 * TICKS_PER_SEC;
        all.kernel.insert(7, frames(60, 120));
        // The focused process (5) draws nothing; its child (7) renders.
        assert_eq!(pick_pid(&all, &[5, 6, 7], now), Some(7));
        all.runtime.insert(5, frames(60, 120));
        assert_eq!(pick_pid(&all, &[5, 6, 7], now), Some(5));
        assert_eq!(pick_pid(&all, &[9], now), Some(9));
    }

    #[test]
    fn one_percent_low_uses_the_99th_percentile() {
        // 198 smooth frames at 10 ms and two 50 ms hitches: 1% of 200 = 2 frames.
        let mut times = vec![10.0; 198];
        times.extend([50.0, 50.0]);
        assert_eq!(one_percent_low(times), Some(20.0));
        assert_eq!(one_percent_low(vec![10.0; 100]), Some(100.0));
        assert_eq!(one_percent_low(vec![10.0]), None);
    }

    #[test]
    fn frame_log_appends_only_new_frames() {
        let mut log = FrameLog::default();
        let q = frames(100, 50);
        log.extend(&q);
        log.extend(&q);
        assert_eq!(log.frames.len(), 49);
        let more = frames(100, 60);
        log.extend(&more);
        assert_eq!(log.frames.len(), 59);
        assert!((log.one_percent_low().unwrap() - 100.0).abs() < 0.1);
    }

    #[test]
    fn frame_log_keeps_ten_seconds() {
        let mut log = FrameLog::default();
        log.extend(&frames(10, 150));
        let span = log.frames.back().unwrap().0 - log.frames.front().unwrap().0;
        assert!(span <= LOW_WINDOW_TICKS);
    }
}
