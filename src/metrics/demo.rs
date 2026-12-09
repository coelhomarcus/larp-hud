//! Debug-only synthetic data (`LARP_HUD_DEMO=1`) to preview the overlay
//! without a game or administrator rights. Compiled out of release builds.

use super::{FpsSample, Snapshot};

pub fn enabled() -> bool {
    std::env::var_os("LARP_HUD_DEMO").is_some()
}

/// Fills FPS and sensor fields that need a game, admin rights or HWiNFO.
pub fn fill(snapshot: &mut Snapshot, tick: u32) {
    let frame_fps: Vec<f32> = (0..280)
        .map(|i| {
            let wobble = ((i + tick * 7) as f32 * 0.37).sin() * 6.0;
            if (i + tick * 13) % 97 < 2 { 38.0 } else { 144.0 + wobble }
        })
        .collect();
    snapshot.fps_available = true;
    snapshot.fps = Some(FpsSample {
        fps: 143.0,
        frame_time_ms: 6.99,
        low: 121.0,
        high: 165.0,
        one_percent_low: Some(98.0),
        frame_fps,
    });
    snapshot.cpu_temperature_c.get_or_insert(61.0);
    snapshot.gpu.temperature_c.get_or_insert(57.0);
}
