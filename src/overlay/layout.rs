//! Turns a metrics [`Snapshot`] into the overlay content: a list of groups
//! (`FPS 143 ↓121 ↑165`, `CPU 27% 62℃`, ...) that mirrors the Steam
//! performance overlay. Pure logic, no Win32, fully unit-testable.
//!
//! The content carries no spacing: the renderer places labels, fields and
//! separators on one spacing scale, so every mode, layout and size keeps the
//! same rhythm.
//!
//! Usage values (CPU %, GPU %, VRAM, RAM) belong to the focused app, or to
//! the whole PC when `system_wide` is set; hardware values (clocks,
//! temperatures, totals) are always system-wide. FPS is always the app's.

use crate::config::{Config, Mode};
use crate::metrics::Snapshot;

/// Semantic color; the renderer maps it to an actual color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Main numbers.
    Value,
    /// Supporting numbers next to a main one (`↓121 ↑165`).
    Secondary,
    /// Explanations instead of a number, e.g. "admin" when FPS is unavailable.
    Dim,
    /// "FPS" and "1% LOW" labels.
    FpsLabel,
    /// The number of the FPS-only mode.
    FpsValue,
    Cpu,
    Gpu,
    Ram,
}

/// Bold colored group name ("FPS", "CPU", ...).
#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub text: String,
    pub tone: Tone,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Field {
    /// A number, optionally followed by a small raised unit ("4.18" "GHz").
    Value { text: String, unit: Option<&'static str>, tone: Tone },
    /// Frame-rate graph of recent frames.
    Graph(Graph),
}

/// One metric group: an optional label and its fields. Horizontally, groups
/// are split by thin bars; vertically, each group gets its own row.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub label: Option<Label>,
    pub fields: Vec<Field>,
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

pub type Line = Vec<Group>;

const MISSING: &str = "–";
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

fn group(label: &str, tone: Tone, fields: Vec<Field>) -> Group {
    Group { label: Some(Label { text: label.to_owned(), tone }), fields }
}

fn value(text: impl Into<String>) -> Field {
    Field::Value { text: text.into(), unit: None, tone: Tone::Value }
}

fn with_unit(text: impl Into<String>, unit: &'static str) -> Field {
    Field::Value { text: text.into(), unit: Some(unit), tone: Tone::Value }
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

/// Builds the overlay content for the configured mode. Empty for [`Mode::Off`].
pub fn build(s: &Snapshot, config: &Config) -> Line {
    let all = config.system_wide;
    match config.mode {
        Mode::Off => Vec::new(),
        Mode::Fps => vec![fps_only(s)],
        Mode::Graph => vec![fps(s), graph(s)],
        Mode::Benchmark => benchmark(s),
        Mode::Compact => vec![fps(s), cpu(s, all, false), gpu(s, all, false)],
        Mode::Hardware => vec![cpu(s, all, true), gpu(s, all, true), ram(s, all)],
        Mode::Full => {
            let mut line = vec![fps(s)];
            line.extend(one_percent_low(s));
            line.extend([graph(s), cpu(s, all, true), gpu(s, all, true), ram(s, all)]);
            line
        }
    }
}

/// FPS once a game presents frames; `None` while unavailable or idle.
fn running_fps(s: &Snapshot) -> Option<&crate::metrics::FpsSample> {
    s.fps.as_ref().filter(|f| s.fps_available && f.fps > 0.0)
}

fn fps_only(s: &Snapshot) -> Group {
    let (text, tone) = if s.fps_available {
        (int(s.fps.as_ref().map(|f| f.fps)), Tone::FpsValue)
    } else {
        ("admin".to_owned(), Tone::Dim)
    };
    Group { label: None, fields: vec![Field::Value { text, unit: None, tone }] }
}

fn fps(s: &Snapshot) -> Group {
    let fields = if !s.fps_available {
        vec![Field::Value { text: "admin".into(), unit: None, tone: Tone::Dim }]
    } else if let Some(f) = running_fps(s) {
        let secondary = |text: String| Field::Value { text, unit: None, tone: Tone::Secondary };
        vec![
            value(int(Some(f.fps))),
            secondary(format!("↓{}", int(Some(f.low)))),
            secondary(format!("↑{}", int(Some(f.high)))),
        ]
    } else if s.fps.is_some() {
        vec![value("0")]
    } else {
        vec![value(MISSING)]
    };
    group("FPS", Tone::FpsLabel, fields)
}

/// `FPS 143 ↓121 ↑165 | 1% LOW 98 | 6.99ms | graph`.
fn benchmark(s: &Snapshot) -> Line {
    let Some(f) = running_fps(s) else { return vec![fps(s)] };
    let frame_time = Group { label: None, fields: vec![with_unit(format!("{:.2}", f.frame_time_ms), "ms")] };
    let mut line = vec![fps(s)];
    line.extend(one_percent_low(s));
    line.extend([frame_time, graph(s)]);
    line
}

/// `1% LOW 98`, absent while FPS is unavailable.
fn one_percent_low(s: &Snapshot) -> Option<Group> {
    running_fps(s).map(|f| group("1% LOW", Tone::FpsLabel, vec![value(int(f.one_percent_low))]))
}

fn graph(s: &Snapshot) -> Group {
    let points = s.fps.as_ref().map(|f| f.frame_fps.clone()).unwrap_or_default();
    Group { label: None, fields: vec![Field::Graph(Graph { points })] }
}

/// Always shown (as `–℃` when unknown) so a missing sensor is visible.
fn temperature(celsius: Option<f32>) -> Field {
    with_unit(int(celsius), "℃")
}

fn cpu(s: &Snapshot, system_wide: bool, detailed: bool) -> Group {
    let usage = if system_wide { s.cpu.total_percent } else { s.process.as_ref().and_then(|p| p.cpu_percent) };
    let mut fields = vec![value(percent(usage))];
    if detailed && let Some(clock) = s.cpu.clock_ghz {
        let max = s.cpu.max_clock_ghz.map(|m| format!("/↑{m:.2}")).unwrap_or_default();
        fields.push(with_unit(format!("{clock:.2}{max}"), "GHz"));
    }
    fields.push(temperature(s.cpu_temperature_c));
    group("CPU", Tone::Cpu, fields)
}

fn gpu(s: &Snapshot, system_wide: bool, detailed: bool) -> Group {
    let (usage, vram) =
        if system_wide { (s.gpu.total_percent, s.gpu.vram_used) } else { (s.gpu.process_percent, s.gpu.process_vram) };
    let mut fields = vec![value(percent(usage))];
    if detailed && let Some(clock) = s.gpu.clock_ghz {
        fields.push(with_unit(format!("{clock:.2}"), "GHz"));
    }
    fields.push(temperature(s.gpu.temperature_c));
    if detailed {
        fields.push(with_unit(gigabytes(vram, s.gpu.vram_total), "GB"));
    }
    group("GPU", Tone::Gpu, fields)
}

fn ram(s: &Snapshot, system_wide: bool) -> Group {
    let used = if system_wide { s.ram.map(|r| r.0) } else { s.process.as_ref().and_then(|p| p.ram_bytes) };
    group("RAM", Tone::Ram, vec![with_unit(gigabytes(used, s.ram.map(|r| r.1)), "GB")])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::{CpuSample, FpsSample, GpuSample, ProcessSample};

    const GB: u64 = 1024 * 1024 * 1024;

    fn group_text(group: &Group) -> String {
        let label = group.label.iter().map(|l| l.text.clone());
        let fields = group.fields.iter().map(|field| match field {
            Field::Value { text, unit, .. } => format!("{text}{}", unit.unwrap_or_default()),
            Field::Graph(_) => "[graph]".into(),
        });
        label.chain(fields).collect::<Vec<_>>().join(" ")
    }

    fn text(line: &Line) -> String {
        line.iter().map(group_text).collect::<Vec<_>>().join(" | ")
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
        assert_eq!(app(&sample(), Mode::Graph), "FPS 57 ↓44 ↑69 | [graph]");
    }

    #[test]
    fn compact_mode() {
        assert_eq!(app(&sample(), Mode::Compact), "FPS 57 ↓44 ↑69 | CPU 27% 62℃ | GPU 58% 57℃");
    }

    #[test]
    fn full_mode() {
        assert_eq!(
            app(&sample(), Mode::Full),
            "FPS 57 ↓44 ↑69 | 1% LOW 38 | [graph] | CPU 27% 4.18/↑4.30GHz 62℃ | GPU 58% 2.61GHz 57℃ 14.0/16.0GB | RAM 1.5/32.0GB"
        );
    }

    #[test]
    fn benchmark_mode() {
        assert_eq!(app(&sample(), Mode::Benchmark), "FPS 57 ↓44 ↑69 | 1% LOW 38 | 17.50ms | [graph]");
        let s = Snapshot { fps_available: false, ..sample() };
        assert_eq!(app(&s, Mode::Benchmark), "FPS admin");
    }

    #[test]
    fn hardware_mode() {
        assert_eq!(
            app(&sample(), Mode::Hardware),
            "CPU 27% 4.18/↑4.30GHz 62℃ | GPU 58% 2.61GHz 57℃ 14.0/16.0GB | RAM 1.5/32.0GB"
        );
    }

    #[test]
    fn system_wide_full_mode() {
        let config = Config { mode: Mode::Full, system_wide: true, ..Default::default() };
        assert_eq!(
            text(&build(&sample(), &config)),
            "FPS 57 ↓44 ↑69 | 1% LOW 38 | [graph] | CPU 41% 4.18/↑4.30GHz 62℃ | GPU 73% 2.61GHz 57℃ 15.0/16.0GB | RAM 14.0/32.0GB"
        );
    }

    #[test]
    fn missing_sensors() {
        let s = Snapshot {
            cpu: CpuSample::default(),
            cpu_temperature_c: None,
            gpu: GpuSample { temperature_c: None, ..sample().gpu },
            ..sample()
        };
        // Unknown clocks are omitted; unknown temperatures stay visible.
        assert_eq!(group_text(&cpu(&s, false, true)), "CPU 27% –℃");
        assert_eq!(group_text(&gpu(&s, false, false)), "GPU 58% –℃");
    }

    #[test]
    fn missing_admin_is_explained() {
        let s = Snapshot { fps_available: false, ..sample() };
        assert_eq!(app(&s, Mode::Fps), "admin");
        assert_eq!(group_text(&fps(&s)), "FPS admin");
        assert_eq!(app(&s, Mode::Full).split(" | ").nth(1), Some("[graph]"));
    }

    #[test]
    fn secondary_values_are_toned_down() {
        let Field::Value { tone, .. } = &fps(&sample()).fields[1] else { panic!("expected a value") };
        assert_eq!(*tone, Tone::Secondary);
    }

    #[test]
    fn graph_range() {
        let g = Graph { points: vec![60.0, 6.0, 190.0] };
        assert_eq!((g.min(), g.max()), (6.0, 190.0));
    }
}
