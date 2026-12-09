//! Turns a metrics [`Snapshot`] into a styled single-line layout that mirrors
//! the Steam performance overlay. Pure logic, no Win32, fully unit-testable.
//!
//! Per-application values (CPU %, GPU %, VRAM, RAM) belong to the focused
//! app; hardware values (busiest core, clocks, temperatures, totals) are
//! system-wide.

use crate::config::Mode;
use crate::metrics::Snapshot;

/// Semantic color; the renderer maps it to an actual color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Numbers and units.
    Value,
    /// Secondary text, e.g. "admin" when FPS is unavailable.
    Dim,
    /// "FPS" label.
    FpsLabel,
    /// The large number of the FPS-only mode.
    FpsValue,
    Cpu,
    Gpu,
    Ram,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Text {
        text: String,
        tone: Tone,
        /// Labels ("FPS", "CPU", ...) are bold.
        bold: bool,
        /// Units ("GHz", "GB", "℃") are small and raised.
        small: bool,
    },
    /// Thin vertical bar between groups.
    Separator,
    /// Frame-rate graph of recent frames.
    Graph(Graph),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Graph {
    /// Instantaneous FPS of each recent frame, oldest first.
    pub points: Vec<f32>,
}

impl Graph {
    pub fn max(&self) -> f32 {
        self.points.iter().copied().fold(0.0, f32::max)
    }

    pub fn min(&self) -> f32 {
        self.points.iter().copied().reduce(f32::min).unwrap_or(0.0)
    }
}

pub type Line = Vec<Item>;

const MISSING: &str = "–";
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

fn label(text: &str, tone: Tone) -> Item {
    Item::Text { text: text.to_owned(), tone, bold: true, small: false }
}

fn value(text: impl Into<String>) -> Item {
    Item::Text { text: text.into(), tone: Tone::Value, bold: false, small: false }
}

fn unit(text: &str) -> Item {
    Item::Text { text: text.to_owned(), tone: Tone::Value, bold: false, small: true }
}

fn int(v: Option<f32>) -> String {
    v.map_or_else(|| MISSING.to_owned(), |v| format!("{:.0}", v.round()))
}

fn percent(v: Option<f32>) -> String {
    v.map_or_else(|| MISSING.to_owned(), |v| format!("{:.0}%", v.round()))
}

fn gigabytes(used: Option<u64>, total: Option<u64>) -> String {
    let gb = |b: u64| format!("{:.1}", b as f64 / GIB);
    match (used, total) {
        (Some(u), Some(t)) => format!("{}/{}", gb(u), gb(t)),
        (Some(u), None) => gb(u),
        _ => MISSING.to_owned(),
    }
}

/// Builds the overlay line for `mode`. Empty for [`Mode::Off`].
pub fn build(s: &Snapshot, mode: Mode) -> Line {
    match mode {
        Mode::Off => Vec::new(),
        Mode::Fps => fps_only(s),
        Mode::Graph => [fps(s), vec![Item::Separator], graph(s)].concat(),
        Mode::Compact => [fps(s), vec![Item::Separator], cpu(s, false), vec![Item::Separator], gpu(s, false)].concat(),
        Mode::Full => [
            fps(s),
            vec![Item::Separator],
            graph(s),
            vec![Item::Separator],
            cpu(s, true),
            vec![Item::Separator],
            gpu(s, true),
            vec![Item::Separator],
            ram(s),
        ]
        .concat(),
    }
}

fn fps_only(s: &Snapshot) -> Line {
    let text = if s.fps_available { int(s.fps.as_ref().map(|f| f.fps)) } else { "admin".to_owned() };
    vec![Item::Text { text, tone: Tone::FpsValue, bold: false, small: false }]
}

fn fps(s: &Snapshot) -> Line {
    let mut line = vec![label("FPS", Tone::FpsLabel)];
    if !s.fps_available {
        line.push(Item::Text { text: " admin".into(), tone: Tone::Dim, bold: false, small: false });
        return line;
    }
    match s.fps.as_ref() {
        Some(f) if f.fps > 0.0 => {
            line.push(value(format!(" {}  ↓{} ↑{}", int(Some(f.fps)), int(Some(f.low)), int(Some(f.high)))));
        }
        Some(_) => line.push(value(" 0")),
        None => line.push(value(format!(" {MISSING}"))),
    }
    line
}

fn graph(s: &Snapshot) -> Line {
    let points = s.fps.as_ref().map(|f| f.frame_fps.clone()).unwrap_or_default();
    vec![Item::Graph(Graph { points })]
}

fn temperature(line: &mut Line, celsius: Option<f32>) {
    if let Some(c) = celsius {
        line.extend([value(format!("  {}", int(Some(c)))), unit("℃")]);
    }
}

fn cpu(s: &Snapshot, detailed: bool) -> Line {
    let app = s.process.as_ref().and_then(|p| p.cpu_percent);
    let mut text = format!(" {}", percent(app));
    if let Some(core) = s.cpu.busiest_core_percent {
        text.push_str(&format!("/↑{}", percent(Some(core))));
    }
    let mut line = vec![label("CPU", Tone::Cpu), value(text)];
    if detailed {
        if let Some(clock) = s.cpu.clock_ghz {
            let max = s.cpu.max_clock_ghz.map(|m| format!("/↑{m:.2}")).unwrap_or_default();
            line.extend([value(format!("  {clock:.2}{max}")), unit("GHz")]);
        }
        temperature(&mut line, s.cpu_temperature_c);
    }
    line
}

fn gpu(s: &Snapshot, detailed: bool) -> Line {
    let mut line = vec![label("GPU", Tone::Gpu), value(format!(" {}", percent(s.gpu.process_percent)))];
    if detailed {
        temperature(&mut line, s.gpu.temperature_c);
        line.extend([value(format!("  {}", gigabytes(s.gpu.process_vram, s.gpu.vram_total))), unit("GB")]);
    }
    line
}

fn ram(s: &Snapshot) -> Line {
    let app = s.process.as_ref().and_then(|p| p.ram_bytes);
    vec![label("RAM", Tone::Ram), value(format!(" {}", gigabytes(app, s.ram.map(|r| r.1)))), unit("GB")]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::{CpuSample, FpsSample, GpuSample, ProcessSample};

    const GB: u64 = 1024 * 1024 * 1024;

    fn text(line: &Line) -> String {
        line.iter()
            .map(|item| match item {
                Item::Text { text, .. } => text.clone(),
                Item::Separator => " | ".into(),
                Item::Graph(_) => "[graph]".into(),
            })
            .collect()
    }

    fn sample() -> Snapshot {
        Snapshot {
            process: Some(ProcessSample {
                name: "game.exe".into(),
                cpu_percent: Some(27.4),
                ram_bytes: Some(3 * GB / 2),
            }),
            fps: Some(FpsSample {
                fps: 57.2,
                frame_time_ms: 17.5,
                low: 44.0,
                high: 69.0,
                frame_fps: vec![60.0, 30.0, 190.0],
            }),
            fps_available: true,
            cpu: CpuSample { busiest_core_percent: Some(119.2), clock_ghz: Some(4.18), max_clock_ghz: Some(4.3) },
            cpu_temperature_c: Some(62.4),
            gpu: GpuSample {
                process_percent: Some(58.0),
                vram_total: Some(16 * GB),
                process_vram: Some(14 * GB),
                temperature_c: Some(57.0),
            },
            ram: Some((14 * GB, 32 * GB)),
            ..Default::default()
        }
    }

    #[test]
    fn off_is_empty() {
        assert!(build(&sample(), Mode::Off).is_empty());
    }

    #[test]
    fn fps_mode() {
        assert_eq!(text(&build(&sample(), Mode::Fps)), "57");
    }

    #[test]
    fn graph_mode() {
        assert_eq!(text(&build(&sample(), Mode::Graph)), "FPS 57  ↓44 ↑69 | [graph]");
    }

    #[test]
    fn compact_mode() {
        assert_eq!(text(&build(&sample(), Mode::Compact)), "FPS 57  ↓44 ↑69 | CPU 27%/↑119% | GPU 58%");
    }

    #[test]
    fn full_mode() {
        assert_eq!(
            text(&build(&sample(), Mode::Full)),
            "FPS 57  ↓44 ↑69 | [graph] | CPU 27%/↑119%  4.18/↑4.30GHz  62℃ | GPU 58%  57℃  14.0/16.0GB | RAM 1.5/32.0GB"
        );
    }

    #[test]
    fn missing_sensors_are_omitted() {
        let s = Snapshot { cpu_temperature_c: None, cpu: CpuSample::default(), ..sample() };
        assert_eq!(text(&cpu(&s, true)), "CPU 27%");
    }

    #[test]
    fn missing_admin_is_explained() {
        let s = Snapshot { fps_available: false, ..sample() };
        assert_eq!(text(&build(&s, Mode::Fps)), "admin");
        assert_eq!(text(&fps(&s)), "FPS admin");
    }

    #[test]
    fn graph_range() {
        let g = Graph { points: vec![60.0, 6.0, 190.0] };
        assert_eq!((g.min(), g.max()), (6.0, 190.0));
    }
}
