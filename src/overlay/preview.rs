//! Debug-only preview (`LARP_HUD_PREVIEW=<folder>`): renders every mode,
//! layout and size with sample data into BMP files and exits, so visual
//! changes can be reviewed (and screenshotted for a PR) without a game.
//! Compiled out of release builds.

use std::path::Path;

use windows::Win32::Foundation::SIZE;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

use super::{Overlay, layout};
use crate::config::{Config, Mode, Orientation, SIZE_PRESETS};

/// Behind the overlay, so its edges and transparency are visible.
const BACKGROUND: [u8; 3] = [0x4E, 0x63, 0x78];

/// Renders the previews into `dir`; returns the number of files written.
pub fn run(dir: &Path) -> Result<usize, Box<dyn std::error::Error>> {
    std::fs::create_dir_all(dir)?;
    // SAFETY: plain query of our own module handle.
    let instance = unsafe { GetModuleHandleW(None)? }.into();
    let mut overlay = Overlay::new(instance)?;
    let snapshot = crate::metrics::preview_snapshot();
    let mut written = 0;
    for mode in Mode::ALL.into_iter().filter(|m| *m != Mode::Off) {
        for orientation in Orientation::ALL {
            for (size_name, font_size) in SIZE_PRESETS {
                for scale in [1.0f32, 1.5] {
                    let config = Config { mode, orientation, font_size, ..Default::default() };
                    let line = layout::build(&snapshot, &config);
                    let size = overlay.render(&line, &config, scale)?;
                    let name = format!(
                        "{}-{}-{}-{}.bmp",
                        mode.label().to_lowercase().replace(' ', "_"),
                        orientation.label().to_lowercase(),
                        size_name.to_lowercase().replace(' ', "_"),
                        (scale * 100.0) as u32
                    );
                    write_bmp(&dir.join(name), size, &overlay.pixels(size))?;
                    written += 1;
                }
            }
        }
    }
    Ok(written)
}

impl Overlay {
    /// Premultiplied BGRA pixels of the last render, row by row.
    fn pixels(&self, size: SIZE) -> Vec<u8> {
        let Some(surface) = &self.surface else { return Vec::new() };
        let (width, height) = (size.cx.min(surface.width) as usize, size.cy.min(surface.height) as usize);
        let stride = surface.width as usize * 4;
        // SAFETY: the DIB holds `surface.height` rows of `stride` bytes and
        // stays alive (owned by `surface`) while it is read.
        let all = unsafe { std::slice::from_raw_parts(surface.bits as *const u8, stride * surface.height as usize) };
        (0..height).flat_map(|y| all[y * stride..y * stride + width * 4].iter().copied()).collect()
    }
}

/// Writes a 24-bit BMP, compositing the premultiplied pixels over [`BACKGROUND`].
fn write_bmp(path: &Path, size: SIZE, bgra: &[u8]) -> std::io::Result<()> {
    let (width, height) = (size.cx as usize, size.cy as usize);
    let row = (width * 3).div_ceil(4) * 4;
    let data_len = row * height;
    let mut out = Vec::with_capacity(54 + data_len);
    out.extend(b"BM");
    out.extend(((54 + data_len) as u32).to_le_bytes());
    out.extend([0u8; 4]);
    out.extend(54u32.to_le_bytes());
    out.extend(40u32.to_le_bytes());
    out.extend((width as i32).to_le_bytes());
    out.extend((height as i32).to_le_bytes()); // bottom-up
    out.extend(1u16.to_le_bytes());
    out.extend(24u16.to_le_bytes());
    out.extend([0u8; 24]);
    for y in (0..height).rev() {
        let start = out.len();
        for x in 0..width {
            let p = &bgra[(y * width + x) * 4..][..4];
            let alpha = u32::from(p[3]);
            for (channel, bg) in p[..3].iter().zip([BACKGROUND[2], BACKGROUND[1], BACKGROUND[0]]) {
                out.push((u32::from(*channel) + u32::from(bg) * (255 - alpha) / 255).min(255) as u8);
            }
        }
        out.resize(start + row, 0);
    }
    std::fs::write(path, out)
}
