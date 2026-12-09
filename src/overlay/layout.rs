//! Turns a metrics [`Snapshot`] into a styled single-line layout that mirrors
//! the Steam performance overlay. Pure logic, no Win32, fully unit-testable.
//!
//! Usage values (CPU %, GPU %, VRAM, RAM) belong to the focused app, or to
//! the whole PC when `system_wide` is set; hardware values (clocks,
//! temperatures, totals) are always system-wide. FPS is always the app's.

use crate::config::{Config, Mode};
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

/// Builds the overlay line for the configured mode. Empty for [`Mode::Off`].
pub fn build(s: &Snapshot, config: &Config) -> Line {
    let all = config.system_wide;
    let sep = || vec![Item::Separator];
    match config.mode {
        Mode::Off => Vec::new(),
        Mode::Fps => fps_only(s),
        Mode::Graph => [fps(s), vec![Item::Separator], graph(s)].concat(),
        Mode::Benchmark => benchmark(s),
        Mode::Temperatures => [
            temperature_only("CPU", Tone::Cpu, s.cpu_temperature_c),
            sep(),
            temperature_only("GPU", Tone::Gpu, s.gpu.temperature_c),
        ]
        .concat(),
        Mode::Hardware => [cpu(s, all, true), sep(), gpu(s, all, true), sep(), ram(s, all)].concat(),
        Mode::Compact => {
            [fps(s), vec![Item::Separator], cpu(s, all, false), vec![Item::Separator], gpu(s, all, false)].concat()
        }
        Mode::Full => [
            fps(s),
            one_percent_low(s),
            vec![Item::Separator],
            graph(s),
            vec![Item::Separator],
            cpu(s, all, true),
            vec![Item::Separator],
            gpu(s, all, true),
            vec![Item::Separator],
            ram(s, all),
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

/// `FPS 143  ↓121 ↑165 | 1% LOW 98 | 6.99ms | graph`.
fn benchmark(s: &Snapshot) -> Line {
    let mut line = fps(s);
    let Some(f) = s.fps.as_ref().filter(|f| s.fps_available && f.fps > 0.0) else { return line };
    line.extend([Item::Separator, label("1% LOW", Tone::FpsLabel), value(format!(" {}", int(f.one_percent_low)))]);
    line.extend([Item::Separator, value(format!("{:.2}", f.frame_time_ms)), unit("ms")]);
    line.push(Item::Separator);
    line.extend(graph(s));
    line
}

fn temperature_only(name: &str, tone: Tone, celsius: Option<f32>) -> Line {
    vec![label(name, tone), value(format!(" {}", int(celsius))), unit("℃")]
}

/// `1% LOW 38`, empty while FPS is unavailable.
fn one_percent_low(s: &Snapshot) -> Line {
    match s.fps.as_ref() {
        Some(f) if s.fps_available && f.fps > 0.0 => {
            vec![value("  "), unit("1% LOW"), value(format!(" {}", int(f.one_percent_low)))]
        }
        _ => Vec::new(),
    }
}

fn graph(s: &Snapshot) -> Line {
    let points = s.fps.as_ref().map(|f| f.frame_fps.clone()).unwrap_or_default();
    vec![Item::Graph(Graph { points })]
}

/// Always shown (as `–℃` when unknown) so a missing sensor is visible.
fn temperature(line: &mut Line, celsius: Option<f32>) {
    line.extend([value(format!("  {}", int(celsius))), unit("℃")]);
}

fn cpu(s: &Snapshot, system_wide: bool, detailed: bool) -> Line {
    let usage = if system_wide { s.cpu.total_percent } else { s.process.as_ref().and_then(|p| p.cpu_percent) };
    let mut line = vec![label("CPU", Tone::Cpu), value(format!(" {}", percent(usage)))];
    if detailed && let Some(clock) = s.cpu.clock_ghz {
        let max = s.cpu.max_clock_ghz.map(|m| format!("/↑{m:.2}")).unwrap_or_default();
        line.extend([value(format!("  {clock:.2}{max}")), unit("GHz")]);
    }
    temperature(&mut line, s.cpu_temperature_c);
    line
}

fn gpu(s: &Snapshot, system_wide: bool, detailed: bool) -> Line {
    let (usage, vram) =
        if system_wide { (s.gpu.total_percent, s.gpu.vram_used) } else { (s.gpu.process_percent, s.gpu.process_vram) };
    let mut line = vec![label("GPU", Tone::Gpu), value(format!(" {}", percent(usage)))];
    if detailed && let Some(clock) = s.gpu.clock_ghz {
        line.extend([value(format!("  {clock:.2}")), unit("GHz")]);
    }
    temperature(&mut line, s.gpu.temperature_c);
    if detailed {
        line.extend([value(format!("  {}", gigabytes(vram, s.gpu.vram_total))), unit("GB")]);
    }
    line
}

fn ram(s: &Snapshot, system_wide: bool) -> Line {
    let used = if system_wide { s.ram.map(|r| r.0) } else { s.process.as_ref().and_then(|p| p.ram_bytes) };
    vec![label("RAM", Tone::Ram), value(format!(" {}", gigabytes(used, s.ram.map(|r| r.1)))), unit("GB")]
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

    /// Builds `mode` for the focused app.
    fn app(s: &Snapshot, mode: Mode) -> String {
        text(&build(s, &Config { mode, ..Default::default() }))
    }

    fn sample() -> Snapshot {
        Snapshot {
            process: Some(ProcessSample {
                name: "game.exe".into(),
                processes: 1,
                cpu_percent: Some(27.4),
                ram_bytes: Some(3 * GB / 2),
            }),
            fps: Some(FpsSample {
                fps: 57.2,
                frame_time_ms: 17.5,
                low: 44.0,
                high: 69.0,
                one_percent_low: Some(38.4),
                frame_fps: vec![60.0, 30.0, 190.0],
            }),
            fps_available: true,
            cpu: CpuSample { total_percent: Some(41.0), clock_ghz: Some(4.18), max_clock_ghz: Some(4.3) },
            cpu_temperature_c: Some(62.4),
            gpu: GpuSample {
                process_percent: Some(58.0),
                total_percent: Some(73.0),
                vram_total: Some(16 * GB),
                process_vram: Some(14 * GB),
                vram_used: Some(15 * GB),
                temperature_c: Some(57.0),
                clock_ghz: Some(2.61),
            },
            ram: Some((14 * GB, 32 * GB)),
            ..Default::default()
        }
    }

    #[test]
    fn off_is_empty() {
        assert!(app(&sample(), Mode::Off).is_empty());
    }

    #[test]
    fn fps_mode() {
        assert_eq!(app(&sample(), Mode::Fps), "57");
    }

    #[test]
    fn graph_mode() {
        assert_eq!(app(&sample(), Mode::Graph), "FPS 57  ↓44 ↑69 | [graph]");
    }

    #[test]
    fn compact_mode() {
        assert_eq!(app(&sample(), Mode::Compact), "FPS 57  ↓44 ↑69 | CPU 27%  62℃ | GPU 58%  57℃");
    }

    #[test]
    fn full_mode() {
        assert_eq!(
            app(&sample(), Mode::Full),
            "FPS 57  ↓44 ↑69  1% LOW 38 | [graph] | CPU 27%  4.18/↑4.30GHz  62℃ | GPU 58%  2.61GHz  57℃  14.0/16.0GB | RAM 1.5/32.0GB"
        );
    }

    #[test]
    fn benchmark_mode() {
        assert_eq!(app(&sample(), Mode::Benchmark), "FPS 57  ↓44 ↑69 | 1% LOW 38 | 17.50ms | [graph]");
        let s = Snapshot { fps_available: false, ..sample() };
        assert_eq!(app(&s, Mode::Benchmark), "FPS admin");
    }

    #[test]
    fn temperatures_mode() {
        assert_eq!(app(&sample(), Mode::Temperatures), "CPU 62℃ | GPU 57℃");
    }

    #[test]
    fn hardware_mode() {
        assert_eq!(
            app(&sample(), Mode::Hardware),
            "CPU 27%  4.18/↑4.30GHz  62℃ | GPU 58%  2.61GHz  57℃  14.0/16.0GB | RAM 1.5/32.0GB"
        );
    }

    #[test]
    fn system_wide_full_mode() {
        let config = Config { mode: Mode::Full, system_wide: true, ..Default::default() };
        assert_eq!(
            text(&build(&sample(), &config)),
            "FPS 57  ↓44 ↑69  1% LOW 38 | [graph] | CPU 41%  4.18/↑4.30GHz  62℃ | GPU 73%  2.61GHz  57℃  15.0/16.0GB | RAM 14.0/32.0GB"
        );
    }

    #[test]
    fn missing_sensors() {
        let s = Snapshot { cpu_temperature_c: None, cpu: CpuSample::default(), ..sample() };
        // Unknown clocks are omitted; unknown temperatures stay visible.
        assert_eq!(text(&cpu(&s, false, true)), "CPU 27%  –℃");
    }

    #[test]
    fn missing_admin_is_explained() {
        let s = Snapshot { fps_available: false, ..sample() };
        assert_eq!(app(&s, Mode::Fps), "admin");
        assert_eq!(text(&fps(&s)), "FPS admin");
    }

    #[test]
    fn graph_range() {
        let g = Graph { points: vec![60.0, 6.0, 190.0] };
        assert_eq!((g.min(), g.max()), (6.0, 190.0));
    }
}
