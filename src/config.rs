//! User settings, stored as `larp-hud.toml` next to the executable (portable).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// What the overlay shows. Picked from the tray menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Off,
    /// Only the frame rate, e.g. `143`.
    Fps,
    /// FPS with min/max and a frame graph.
    Graph,
    /// Frame pacing: FPS, 1% low, frame time and the frame graph.
    Benchmark,
    /// FPS, CPU and GPU usage and temperatures.
    #[default]
    Compact,
    /// CPU and GPU temperatures only.
    Temperatures,
    /// CPU, GPU and memory in detail, without FPS (for non-game apps).
    Hardware,
    /// Everything: FPS, graph, CPU, GPU, temperatures, clocks and memory.
    Full,
}

impl Mode {
    pub const ALL: [Mode; 8] = [
        Mode::Off,
        Mode::Fps,
        Mode::Graph,
        Mode::Benchmark,
        Mode::Compact,
        Mode::Temperatures,
        Mode::Hardware,
        Mode::Full,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Off => "Off",
            Mode::Fps => "FPS only",
            Mode::Graph => "FPS + graph",
            Mode::Benchmark => "Benchmark",
            Mode::Compact => "Compact",
            Mode::Temperatures => "Temperatures",
            Mode::Hardware => "Hardware",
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

/// How the overlay's groups are arranged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    /// One line with separators, like the Steam overlay.
    #[default]
    Horizontal,
    /// One group per row, for a corner panel.
    Vertical,
}

impl Orientation {
    pub const ALL: [Orientation; 2] = [Orientation::Horizontal, Orientation::Vertical];

    pub fn label(self) -> &'static str {
        match self {
            Orientation::Horizontal => "Horizontal",
            Orientation::Vertical => "Vertical",
        }
    }
}

/// Background opacity choices offered in the tray menu.
pub const OPACITY_PRESETS: [f32; 6] = [1.0, 0.9, 0.75, 0.5, 0.25, 0.0];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub mode: Mode,
    /// Last visible mode, restored when the overlay is toggled back on.
    /// Never `Off`.
    pub last_mode: Mode,
    pub corner: Corner,
    pub orientation: Orientation,
    /// Font size in DIPs at 100% scaling.
    pub font_size: f32,
    /// Background opacity, 0.0 (transparent) to 1.0 (solid).
    pub background_opacity: f32,
    /// How often metrics are sampled, in milliseconds.
    pub update_interval_ms: u64,
    /// Hide the overlay from screenshots, recordings and streams.
    pub hide_from_capture: bool,
    /// Show whole-PC usage instead of the focused app's share. FPS always
    /// belongs to the focused app.
    pub system_wide: bool,
    /// Display to pin the overlay to, by device name (e.g. `\\.\DISPLAY2`).
    /// `None` follows the focused window across monitors.
    pub monitor: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mode: Mode::default(),
            last_mode: Mode::default(),
            corner: Corner::default(),
            orientation: Orientation::default(),
            font_size: 14.0,
            background_opacity: 0.9,
            update_interval_ms: 1000,
            hide_from_capture: false,
            system_wide: false,
            monitor: None,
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

    /// Switches to `mode`, remembering it if it shows something.
    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        if mode != Mode::Off {
            self.last_mode = mode;
        }
    }

    /// Hides the overlay, or shows it again in the last visible mode.
    pub fn toggle(&mut self) {
        if self.mode == Mode::Off {
            self.set_mode(self.last_mode);
        } else {
            self.mode = Mode::Off;
        }
    }

    fn sanitized(mut self) -> Self {
        // An `Off` last mode (hand-edited file) would make toggling do nothing.
        if self.mode != Mode::Off {
            self.last_mode = self.mode;
        } else if self.last_mode == Mode::Off {
            self.last_mode = Mode::default();
        }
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
    fn toggle_restores_the_last_mode() {
        let mut cfg = Config::default();
        cfg.set_mode(Mode::Full);
        cfg.toggle();
        assert_eq!(cfg.mode, Mode::Off);
        cfg.toggle();
        assert_eq!(cfg.mode, Mode::Full);
    }

    #[test]
    fn choosing_off_keeps_the_last_visible_mode() {
        let mut cfg = Config::default();
        cfg.set_mode(Mode::Hardware);
        cfg.set_mode(Mode::Off);
        cfg.toggle();
        assert_eq!(cfg.mode, Mode::Hardware);
    }

    #[test]
    fn off_last_mode_falls_back_to_default() {
        let cfg = toml::from_str::<Config>("mode = 'off'\nlast_mode = 'off'").unwrap().sanitized();
        assert_eq!(cfg.last_mode, Mode::default());
        let mut cfg = cfg;
        cfg.toggle();
        assert_eq!(cfg.mode, Mode::Compact);
    }

    #[test]
    fn visible_mode_in_file_becomes_the_last_mode() {
        let cfg = toml::from_str::<Config>("mode = 'graph'\nlast_mode = 'full'").unwrap().sanitized();
        assert_eq!(cfg.last_mode, Mode::Graph);
    }

    #[test]
    fn roundtrip() {
        let cfg = Config::default();
        let text = toml::to_string_pretty(&cfg).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), cfg);
    }
}
