//! Frame rate measurement through Event Tracing for Windows (ETW).
//!
//! This is the same technique PresentMon, CapFrameX and Intel's tools use:
//! the Direct3D runtime already emits a "present" event for every frame, and
//! we simply listen to it. Nothing is injected into the game, no graphics API
//! is hooked and the game process is never opened, which keeps this invisible
//! to anti-cheat software.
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

type Presents = Arc<Mutex<HashMap<u32, VecDeque<i64>>>>;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct FpsSample {
    pub fps: f32,
    pub frame_time_ms: f32,
    /// Lowest and highest FPS seen for this process over the last few seconds.
    pub low: f32,
    pub high: f32,
    /// Instantaneous FPS of every recent frame (1000 / frame time), oldest
    /// first. Drives the frame graph.
    pub frame_fps: Vec<f32>,
}

pub struct FpsTracker {
    _trace: UserTrace,
    presents: Presents,
    history_pid: u32,
    history: VecDeque<(Instant, f32)>,
}

impl FpsTracker {
    /// Starts the ETW session. Fails without administrator rights.
    pub fn start() -> Result<Self, String> {
        // A crashed previous run may have left the session alive.
        let _ = stop_trace_by_name(SESSION_NAME);

        let presents: Presents = Arc::default();
        let provider = |guid: &str, ids: Vec<u16>| {
            let sink = Arc::clone(&presents);
            Provider::by_guid(guid)
                .add_filter(EventFilter::ByEventIds(ids))
                .add_callback(move |record: &EventRecord, _: &SchemaLocator| record_present(&sink, record))
                .build()
        };

        let trace = UserTrace::new()
            .named(SESSION_NAME.to_owned())
            .enable(provider(DXGI_PROVIDER, vec![DXGI_PRESENT_START, DXGI_PRESENT_MPO_START]))
            .enable(provider(D3D9_PROVIDER, vec![D3D9_PRESENT_START]))
            .start_and_process()
            .map_err(|e| format!("{e:?}"))?;

        Ok(Self { _trace: trace, presents, history_pid: 0, history: VecDeque::new() })
    }

    /// Frame statistics for `pid`, or `None` if it has not presented any frames.
    pub fn sample(&mut self, pid: u32) -> Option<FpsSample> {
        let now = now_ticks();
        let (fps, frame_time_ms, frame_fps) = {
            let mut map = self.presents.lock().ok()?;
            map.retain(|_, q| q.back().is_some_and(|&t| now - t < FORGET_TICKS));
            let presents = map.get(&pid)?;
            let (fps, frame_time_ms) = compute_rate(presents, now)?;
            let frame_fps = if fps > 0.0 { frame_rates(presents) } else { Vec::new() };
            (fps, frame_time_ms, frame_fps)
        };

        if self.history_pid != pid {
            self.history_pid = pid;
            self.history.clear();
        }
        let instant = Instant::now();
        self.history.push_back((instant, fps));
        while self.history.front().is_some_and(|(t, _)| instant.duration_since(*t) > RANGE_WINDOW) {
            self.history.pop_front();
        }
        let low = self.history.iter().map(|(_, f)| *f).fold(f32::MAX, f32::min);
        let high = self.history.iter().map(|(_, f)| *f).fold(0.0, f32::max);

        Some(FpsSample { fps, frame_time_ms, low, high, frame_fps })
    }
}

fn record_present(presents: &Presents, record: &EventRecord) {
    let ts = record.raw_timestamp();
    let Ok(mut map) = presents.lock() else { return };
    let queue = map.entry(record.process_id()).or_default();
    queue.push_back(ts);
    while queue.front().is_some_and(|&t| ts - t > KEEP_TICKS) {
        queue.pop_front();
    }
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
}
