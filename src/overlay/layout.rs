//! Turns a metrics [`Snapshot`] into styled text lines. Pure logic, no Win32,
//! so it is fully unit-testable.

use crate::config::Mode;
use crate::metrics::Snapshot;

/// Semantic color of a span; the renderer maps it to an actual color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Plain numbers and names.
    Value,
    /// Secondary text: units, separators, hints.
    Dim,
    Fps,
    Cpu,
    Gpu,
    Ram,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub text: String,
    pub tone: Tone,
}

pub type Line = Vec<Span>;

/// U+2007 FIGURE SPACE has the width of a digit, so padded numbers keep the
/// overlay from jittering as values change.
const FIGURE_SPACE: char = '\u{2007}';
const MISSING: &str = "–";
const SEPARATOR: &str = "  │  ";

fn span(text: impl Into<String>, tone: Tone) -> Span {
    Span { text: text.into(), tone }
}

fn pad(value: String, width: usize) -> String {
    let len = value.chars().count();
    let mut out: String = std::iter::repeat_n(FIGURE_SPACE, width.saturating_sub(len)).collect();
    out.push_str(&value);
    out
}

fn int(value: Option<f32>, width: usize) -> String {
    pad(value.map_or_else(|| MISSING.to_owned(), |v| format!("{:.0}", v.round())), width)
}

fn percent(value: Option<f32>) -> String {
    format!("{}%", int(value, 3))
}

fn bytes(value: Option<u64>) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    match value {
        None => MISSING.to_owned(),
        Some(b) if (b as f64) < GIB => format!("{:.0} MB", b as f64 / MIB),
        Some(b) => format!("{:.1} GB", b as f64 / GIB),
    }
}

fn used_of_total(used: Option<u64>, total: Option<u64>) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    match (used, total) {
        (Some(u), Some(t)) => format!("{:.1}/{:.1} GB", u as f64 / GIB, t as f64 / GIB),
        (Some(u), None) => bytes(Some(u)),
        _ => MISSING.to_owned(),
    }
}

/// Builds the overlay content for `mode`. Returns no lines for [`Mode::Off`].
pub fn build(s: &Snapshot, mode: Mode) -> Vec<Line> {
    match mode {
        Mode::Off => Vec::new(),
        Mode::Fps => vec![fps_only(s)],
        Mode::Compact => vec![compact(s)],
        Mode::Full => full(s),
    }
}

fn fps_only(s: &Snapshot) -> Line {
    if !s.fps_available {
        return vec![span("FPS needs admin", Tone::Dim)];
    }
    vec![span(int(s.fps.map(|f| f.fps), 3), Tone::Fps), span(" FPS", Tone::Dim)]
}

fn fps_value(s: &Snapshot) -> Vec<Span> {
    if !s.fps_available {
        return vec![span("FPS ", Tone::Fps), span("admin", Tone::Dim)];
    }
    vec![span("FPS ", Tone::Fps), span(int(s.fps.map(|f| f.fps), 3), Tone::Value)]
}

fn compact(s: &Snapshot) -> Line {
    let p = s.process.as_ref();
    let mut line = fps_value(s);
    line.extend([
        span(SEPARATOR, Tone::Dim),
        span("CPU ", Tone::Cpu),
        span(percent(p.and_then(|p| p.cpu_percent)), Tone::Value),
        span(SEPARATOR, Tone::Dim),
        span("GPU ", Tone::Gpu),
        span(percent(s.gpu.process_percent), Tone::Value),
        span(SEPARATOR, Tone::Dim),
        span("RAM ", Tone::Ram),
        span(bytes(p.and_then(|p| p.ram_bytes)), Tone::Value),
    ]);
    line
}

fn full(s: &Snapshot) -> Vec<Line> {
    let p = s.process.as_ref();

    let title = match p {
        Some(p) => vec![span(p.name.clone(), Tone::Value), span(format!("  pid {}", p.pid), Tone::Dim)],
        None => vec![span("No focused app", Tone::Dim)],
    };

    let mut frames = fps_value(s);
    if let Some(f) = s.fps.filter(|f| f.fps > 0.0) {
        frames.extend([
            span(format!("  ↓{}  ↑{}", int(Some(f.low), 3), int(Some(f.high), 3)), Tone::Dim),
            span(format!("  {:.1} ms", f.frame_time_ms), Tone::Value),
        ]);
    }

    let app = vec![
        span("APP  ", Tone::Dim),
        span("CPU ", Tone::Cpu),
        span(percent(p.and_then(|p| p.cpu_percent)), Tone::Value),
        span(SEPARATOR, Tone::Dim),
        span("GPU ", Tone::Gpu),
        span(percent(s.gpu.process_percent), Tone::Value),
        span(SEPARATOR, Tone::Dim),
        span("RAM ", Tone::Ram),
        span(bytes(p.and_then(|p| p.ram_bytes)), Tone::Value),
        span(SEPARATOR, Tone::Dim),
        span("VRAM ", Tone::Gpu),
        span(bytes(s.gpu.process_vram), Tone::Value),
    ];

    let system = vec![
        span("SYS  ", Tone::Dim),
        span("CPU ", Tone::Cpu),
        span(percent(s.cpu_percent), Tone::Value),
        span(SEPARATOR, Tone::Dim),
        span("GPU ", Tone::Gpu),
        span(percent(s.gpu.total_percent), Tone::Value),
        span(SEPARATOR, Tone::Dim),
        span("RAM ", Tone::Ram),
        span(used_of_total(s.ram.map(|r| r.0), s.ram.map(|r| r.1)), Tone::Value),
        span(SEPARATOR, Tone::Dim),
        span("VRAM ", Tone::Gpu),
        span(used_of_total(s.gpu.vram_used, s.gpu.vram_total), Tone::Value),
    ];

    vec![title, frames, app, system]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::{FpsSample, ProcessSample};

    fn text(line: &Line) -> String {
        line.iter().map(|s| s.text.as_str()).collect::<String>().replace(FIGURE_SPACE, " ")
    }

    fn sample() -> Snapshot {
        Snapshot {
            process: Some(ProcessSample {
                pid: 42,
                name: "game.exe".into(),
                cpu_percent: Some(27.6),
                ram_bytes: Some(3 * 1024 * 1024 * 1024 / 2),
            }),
            fps: Some(FpsSample { fps: 143.4, frame_time_ms: 6.97, low: 120.0, high: 150.0 }),
            fps_available: true,
            cpu_percent: Some(35.0),
            ram: Some((14 * 1024 * 1024 * 1024, 32 * 1024 * 1024 * 1024)),
            ..Default::default()
        }
    }

    #[test]
    fn off_is_empty() {
        assert!(build(&sample(), Mode::Off).is_empty());
    }

    #[test]
    fn fps_mode() {
        assert_eq!(text(&build(&sample(), Mode::Fps)[0]), "143 FPS");
    }

    #[test]
    fn compact_mode() {
        assert_eq!(text(&build(&sample(), Mode::Compact)[0]), "FPS 143  │  CPU  28%  │  GPU   –%  │  RAM 1.5 GB");
    }

    #[test]
    fn full_mode_has_four_lines() {
        let lines = build(&sample(), Mode::Full);
        assert_eq!(lines.len(), 4);
        assert_eq!(text(&lines[0]), "game.exe  pid 42");
        assert_eq!(text(&lines[1]), "FPS 143  ↓120  ↑150  7.0 ms");
        assert!(text(&lines[3]).contains("RAM 14.0/32.0 GB"));
    }

    #[test]
    fn missing_admin_is_explained() {
        let s = Snapshot { fps_available: false, ..sample() };
        assert_eq!(text(&build(&s, Mode::Fps)[0]), "FPS needs admin");
    }

    #[test]
    fn small_memory_uses_megabytes() {
        assert_eq!(bytes(Some(512 * 1024 * 1024)), "512 MB");
    }
}
