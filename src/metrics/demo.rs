//! Debug-only synthetic data (`LARP_HUD_DEMO=1`) to preview the overlay
//! without a game or administrator rights. Compiled out of release builds.

use super::{CpuSample, FpsSample, GpuSample, ProcessSample, Snapshot};

pub fn enabled() -> bool {
    std::env::var_os("LARP_HUD_DEMO").is_some()
}

/// Fills the FPS and sensor fields that need a game or admin rights.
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
    snapshot.gpu.temperature_c.get_or_insert(57.0);
    snapshot.cpu_temperature_c.get_or_insert(62.0);
}

/// A complete snapshot of a game in full swing, for `LARP_HUD_PREVIEW`.
pub fn preview_snapshot() -> Snapshot {
    const GB: u64 = 1024 * 1024 * 1024;
    let mut snapshot = Snapshot {
        process: Some(ProcessSample {
            name: "game.exe".into(),
            processes: 1,
            cpu_percent: Some(27.0),
            ram_bytes: Some(21 * GB / 10),
        }),
        cpu: CpuSample { total_percent: Some(41.0), clock_ghz: Some(4.18), max_clock_ghz: Some(4.3) },
        gpu: GpuSample {
            process_percent: Some(58.0),
            total_percent: Some(73.0),
            vram_total: Some(8 * GB),
            process_vram: Some(34 * GB / 10),
            vram_used: Some(5 * GB),
            temperature_c: Some(57.0),
            clock_ghz: Some(2.61),
        },
        ram: Some((14 * GB, 32 * GB)),
        ..Default::default()
    };
    fill(&mut snapshot, 3);
    snapshot
}
