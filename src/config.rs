//! User settings, stored as `larp-hud.toml` next to the executable (portable).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// What the overlay shows. Cycled by the hotkey and the tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Off,
    /// Only the frame rate, e.g. `143`.
    Fps,
    /// FPS with min/max and a frame graph.
    Graph,
    /// FPS, CPU and GPU usage.
    #[default]
    Compact,
    /// Everything: FPS, graph, CPU, GPU, temperatures, clocks and memory.
    Full,
}

impl Mode {
    pub const ALL: [Mode; 5] = [Mode::Off, Mode::Fps, Mode::Graph, Mode::Compact, Mode::Full];

    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|m| *m == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::Off => "Off",
            Mode::Fps => "FPS only",
            Mode::Graph => "FPS + graph",
            Mode::Compact => "Compact",
            Mode::Full => "Full",
        }
    }
}

/// Screen corner the overlay is anchored to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub const ALL: [Corner; 4] = [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight];

    pub fn label(self) -> &'static str {
        match self {
            Corner::TopLeft => "Top left",
            Corner::TopRight => "Top right",
            Corner::BottomLeft => "Bottom left",
            Corner::BottomRight => "Bottom right",
        }
    }
}

/// Background opacity choices offered in the tray menu.
pub const OPACITY_PRESETS: [f32; 6] = [1.0, 0.9, 0.75, 0.5, 0.25, 0.0];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub mode: Mode,
    pub corner: Corner,
    /// Font size in DIPs at 100% scaling.
    pub font_size: f32,
    /// Background opacity, 0.0 (transparent) to 1.0 (solid).
    pub background_opacity: f32,
    /// How often metrics are sampled, in milliseconds.
    pub update_interval_ms: u64,
    /// Hide the overlay from screenshots, recordings and streams.
    pub hide_from_capture: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mode: Mode::default(),
            corner: Corner::default(),
            font_size: 14.0,
            background_opacity: 0.9,
            update_interval_ms: 1000,
            hide_from_capture: false,
        }
    }
}

impl Config {
    fn path() -> Option<PathBuf> {
        Some(crate::win::exe_path()?.with_file_name("larp-hud.toml"))
    }

    /// Loads the config file, falling back to defaults on any error.
    pub fn load() -> Self {
        Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| toml::from_str::<Config>(&s).ok())
            .unwrap_or_default()
            .sanitized()
    }

    /// Best effort: a read-only folder simply means settings are not persisted.
    pub fn save(&self) {
        let (Some(path), Ok(text)) = (Self::path(), toml::to_string_pretty(self)) else { return };
        let _ = std::fs::write(path, text);
    }

    fn sanitized(mut self) -> Self {
        self.font_size = self.font_size.clamp(8.0, 48.0);
        self.background_opacity = self.background_opacity.clamp(0.0, 1.0);
        self.update_interval_ms = self.update_interval_ms.clamp(250, 5000);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_cycles_through_all_values() {
        let mut m = Mode::Off;
        for expected in [Mode::Fps, Mode::Graph, Mode::Compact, Mode::Full, Mode::Off] {
            m = m.next();
            assert_eq!(m, expected);
        }
    }

    #[test]
    fn partial_file_uses_defaults() {
        let cfg: Config = toml::from_str("mode = \"full\"").unwrap();
        assert_eq!(cfg.mode, Mode::Full);
        assert_eq!(cfg.corner, Corner::TopLeft);
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let cfg = toml::from_str::<Config>("update_interval_ms = 1").unwrap().sanitized();
        assert_eq!(cfg.update_interval_ms, 250);
    }

    #[test]
    fn roundtrip() {
        let cfg = Config::default();
        let text = toml::to_string_pretty(&cfg).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), cfg);
    }
}
