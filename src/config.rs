//! User settings, saved to `%LOCALAPPDATA%\larp-hud\config.toml`.
//!
//! Loading never fails: a missing, unreadable or partly invalid file falls
//! back to defaults field by field, and a failed save only means the
//! settings are not remembered.

use std::path::PathBuf;

use serde::{Deserialize, Deserializer, Serialize};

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
    /// CPU, GPU and memory in detail, without FPS (for non-game apps).
    Hardware,
    /// Everything: FPS, graph, CPU, GPU, temperatures, clocks and memory.
    Full,
}

impl Mode {
    pub const ALL: [Mode; 7] =
        [Mode::Off, Mode::Fps, Mode::Graph, Mode::Benchmark, Mode::Compact, Mode::Hardware, Mode::Full];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Off => "Off",
            Mode::Fps => "FPS only",
            Mode::Graph => "FPS + graph",
            Mode::Benchmark => "Benchmark",
            Mode::Compact => "Compact",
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

/// Overlay sizes offered in the tray menu: (label, font size at 100% scaling).
/// Windows display scaling multiplies them, so they stay the same physical
/// size on every monitor.
pub const SIZE_PRESETS: [(&str, f32); 5] =
    [("Small", 12.0), ("Normal", 14.0), ("Large", 18.0), ("Extra large", 24.0), ("Huge", 32.0)];

/// Background opacity choices offered in the tray menu.
pub const OPACITY_PRESETS: [f32; 6] = [1.0, 0.9, 0.75, 0.5, 0.25, 0.0];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    #[serde(deserialize_with = "lenient")]
    pub mode: Mode,
    /// Last visible mode, restored when the overlay is toggled back on.
    /// Never `Off`: change it only through [`Config::set_mode`].
    #[serde(deserialize_with = "lenient")]
    pub last_mode: Mode,
    #[serde(deserialize_with = "lenient")]
    pub corner: Corner,
    #[serde(deserialize_with = "lenient")]
    pub orientation: Orientation,
    /// Font size in DIPs at 100% scaling.
    #[serde(deserialize_with = "lenient")]
    pub font_size: f32,
    /// Background opacity, 0.0 (transparent) to 1.0 (solid).
    #[serde(deserialize_with = "lenient")]
    pub background_opacity: f32,
    /// How often metrics are sampled, in milliseconds.
    #[serde(deserialize_with = "lenient")]
    pub update_interval_ms: u64,
    /// Hide the overlay from screenshots, recordings and streams.
    #[serde(deserialize_with = "lenient")]
    pub hide_from_capture: bool,
    /// Show whole-PC usage instead of the focused app's share. FPS always
    /// belongs to the focused app.
    #[serde(deserialize_with = "lenient")]
    pub system_wide: bool,
    /// Display to pin the overlay to, by device name (e.g. `\\.\DISPLAY2`).
    /// `None` follows the focused window across monitors.
    #[serde(deserialize_with = "lenient")]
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

/// Deserializes a field, falling back to its default when the value is
/// invalid (e.g. a mode removed in a newer version), so one bad entry does
/// not reset every other setting.
fn lenient<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    let value = toml::Value::deserialize(deserializer)?;
    Ok(T::deserialize(value).unwrap_or_default())
}

impl Config {
    fn path() -> Option<PathBuf> {
        let base = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
        Some(PathBuf::from(base).join("larp-hud").join("config.toml"))
    }

    /// Loads the saved settings, or the defaults if there are none.
    pub fn load() -> Self {
        Self::path().and_then(|p| std::fs::read_to_string(p).ok()).map_or_else(Self::default, |text| Self::parse(&text))
    }

    fn parse(text: &str) -> Self {
        toml::from_str::<Config>(text).unwrap_or_default().sanitized()
    }

    /// Best effort. Writes a temporary file and renames it over the old one,
    /// so a crash mid-write never leaves a truncated config behind.
    pub fn save(&self) {
        let (Some(path), Ok(text)) = (Self::path(), toml::to_string_pretty(self)) else { return };
        let Some(dir) = path.parent() else { return };
        let temp = path.with_extension("toml.tmp");
        let _ = std::fs::create_dir_all(dir)
            .and_then(|()| std::fs::write(&temp, text))
            .and_then(|()| std::fs::rename(&temp, &path));
    }

    fn sanitized(mut self) -> Self {
        // A visible mode is the one to restore; an `Off` last mode would make
        // the tray toggle do nothing.
        if self.mode != Mode::Off {
            self.last_mode = self.mode;
        } else if self.last_mode == Mode::Off {
            self.last_mode = Mode::default();
        }
        self.font_size = self.font_size.clamp(8.0, 48.0);
        self.background_opacity = self.background_opacity.clamp(0.0, 1.0);
        self.update_interval_ms = self.update_interval_ms.clamp(250, 5000);
        self.monitor = self.monitor.filter(|m| !m.is_empty());
        self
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_file_uses_defaults() {
        let cfg = Config::parse("mode = 'full'");
        assert_eq!(cfg.mode, Mode::Full);
        assert_eq!(cfg.corner, Corner::TopLeft);
    }

    #[test]
    fn invalid_field_resets_only_itself() {
        // `temperatures` was removed in 0.2.0.
        let cfg = Config::parse("mode = 'temperatures'\ncorner = 'bottom_right'\nsystem_wide = 'yes'");
        assert_eq!(cfg.mode, Mode::default());
        assert_eq!(cfg.corner, Corner::BottomRight);
        assert!(!cfg.system_wide);
    }

    #[test]
    fn broken_file_uses_defaults() {
        assert_eq!(Config::parse("this is not toml ["), Config::default());
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        assert_eq!(Config::parse("update_interval_ms = 1").update_interval_ms, 250);
    }

    #[test]
    fn off_last_mode_falls_back_to_default() {
        let mut cfg = Config::parse("mode = 'off'\nlast_mode = 'off'");
        cfg.toggle();
        assert_eq!(cfg.mode, Mode::Compact);
    }

    #[test]
    fn saved_settings_roundtrip() {
        let mut cfg = Config { corner: Corner::BottomLeft, system_wide: true, ..Default::default() };
        cfg.monitor = Some(r"\\.\DISPLAY2".into());
        cfg.set_mode(Mode::Hardware);
        cfg.toggle();
        let loaded = Config::parse(&toml::to_string_pretty(&cfg).unwrap());
        assert_eq!(loaded, cfg);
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
    fn starting_hidden_toggles_to_the_default_mode() {
        let mut cfg = Config::default();
        cfg.set_mode(Mode::Off);
        cfg.toggle();
        assert_eq!(cfg.mode, Mode::Compact);
    }

    #[test]
    fn choosing_off_keeps_the_last_visible_mode() {
        let mut cfg = Config::default();
        cfg.set_mode(Mode::Hardware);
        cfg.set_mode(Mode::Off);
        cfg.toggle();
        assert_eq!(cfg.mode, Mode::Hardware);
    }
}
