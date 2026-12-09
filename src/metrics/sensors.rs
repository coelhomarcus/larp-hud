//! CPU temperature.
//!
//! Windows has no user-mode API for real CPU temperatures: they live in CPU
//! model-specific registers that only a kernel driver can read, and the ACPI
//! "thermal zone" counters usually report a fixed, meaningless value on
//! desktops. Loading such a driver ourselves would break the anti-cheat rules
//! (see AGENTS.md), so larp-hud reads the temperature published by HWiNFO
//! when it is running with "Shared Memory Support" enabled. HWiNFO is the
//! de-facto standard source for this (RivaTuner Statistics Server does the
//! same), and reading its shared memory never touches the game.

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Memory::{
    FILE_MAP_READ, MEMORY_BASIC_INFORMATION, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, VirtualQuery,
};
use windows::core::w;

/// "HWiS" in little-endian; "DEAD" means HWiNFO stopped sharing.
const SIGNATURE_ACTIVE: u32 = u32::from_le_bytes(*b"HWiS");
const READING_TEMPERATURE: u32 = 1;
const LABEL_LEN: usize = 128;
const UNIT_LEN: usize = 16;

/// Labels HWiNFO uses for the overall CPU temperature, most preferred first.
const CPU_LABELS: &[&str] = &["CPU Package", "CPU (Tctl/Tdie)", "CPU Die (average)", "Core Max", "CPU"];

/// CPU temperature in Celsius from HWiNFO's shared memory, if available.
pub fn cpu_temperature() -> Option<f32> {
    let view = SharedView::open()?;
    let readings = parse_temperatures(view.bytes())?;
    CPU_LABELS.iter().find_map(|wanted| readings.iter().find(|(label, _)| label == wanted).map(|(_, c)| *c))
}

/// Read-only mapping of HWiNFO's sensor block, unmapped on drop.
struct SharedView {
    mapping: windows::Win32::Foundation::HANDLE,
    view: windows::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
}

impl SharedView {
    fn open() -> Option<Self> {
        // SAFETY: read-only mapping of a named section; both handles are
        // released in Drop (or right here on failure).
        unsafe {
            let mapping = OpenFileMappingW(FILE_MAP_READ.0, false, w!("Global\\HWiNFO_SENS_SM2")).ok()?;
            let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
            if view.Value.is_null() {
                let _ = CloseHandle(mapping);
                return None;
            }
            let mut info = MEMORY_BASIC_INFORMATION::default();
            let mapped = match VirtualQuery(Some(view.Value), &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) {
                0 => 0,
                _ => info.RegionSize,
            };
            // Drop handles the cleanup from here on.
            let mut this = Self { mapping, view, len: 0 };
            if mapped < HEADER_LEN {
                return None;
            }
            this.len = HEADER_LEN;
            // Never trust the header beyond what is actually mapped.
            this.len = required_len(this.bytes()).filter(|len| *len <= mapped)?;
            Some(this)
        }
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: `len` never exceeds the mapped region size (checked in `open`).
        unsafe { std::slice::from_raw_parts(self.view.Value as *const u8, self.len) }
    }
}

impl Drop for SharedView {
    fn drop(&mut self) {
        // SAFETY: view and handle were created in `open`.
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.mapping);
        }
    }
}

/// Size of the fixed header (packed): 3 x u32, i64, 6 x u32.
const HEADER_LEN: usize = 12 + 8 + 24;

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn f64_at(bytes: &[u8], at: usize) -> Option<f64> {
    Some(f64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

fn c_string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Header fields: (reading offset, reading size, reading count).
fn reading_table(bytes: &[u8]) -> Option<(usize, usize, usize)> {
    if u32_at(bytes, 0)? != SIGNATURE_ACTIVE {
        return None;
    }
    Some((u32_at(bytes, 32)? as usize, u32_at(bytes, 36)? as usize, u32_at(bytes, 40)? as usize))
}

/// Total bytes covered by the header and the reading table.
fn required_len(bytes: &[u8]) -> Option<usize> {
    let (offset, size, count) = reading_table(bytes)?;
    offset.checked_add(size.checked_mul(count)?)
}

/// All temperature readings as (original label, Celsius).
fn parse_temperatures(bytes: &[u8]) -> Option<Vec<(String, f32)>> {
    let (offset, size, count) = reading_table(bytes)?;
    // Reading layout (packed): type u32, sensor index u32, id u32,
    // original label [128], user label [128], unit [16], value f64, ...
    let label_at = 12;
    let unit_at = label_at + 2 * LABEL_LEN;
    let value_at = unit_at + UNIT_LEN;
    if size < value_at + 8 {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..count {
        let r = bytes.get(offset + i * size..offset + (i + 1) * size)?;
        if u32_at(r, 0)? != READING_TEMPERATURE {
            continue;
        }
        let label = c_string(&r[label_at..label_at + LABEL_LEN]);
        let mut value = f64_at(r, value_at)? as f32;
        if c_string(&r[unit_at..unit_at + UNIT_LEN]).ends_with('F') {
            value = (value - 32.0) * 5.0 / 9.0;
        }
        out.push((label, value));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(kind: u32, label: &str, unit: &str, value: f64) -> Vec<u8> {
        let mut r = vec![0u8; 12 + 2 * LABEL_LEN + UNIT_LEN + 32];
        r[0..4].copy_from_slice(&kind.to_le_bytes());
        r[12..12 + label.len()].copy_from_slice(label.as_bytes());
        let unit_at = 12 + 2 * LABEL_LEN;
        r[unit_at..unit_at + unit.len()].copy_from_slice(unit.as_bytes());
        r[unit_at + UNIT_LEN..unit_at + UNIT_LEN + 8].copy_from_slice(&value.to_le_bytes());
        r
    }

    fn block(readings: &[Vec<u8>]) -> Vec<u8> {
        let size = readings[0].len() as u32;
        let mut b = vec![0u8; HEADER_LEN];
        b[0..4].copy_from_slice(b"HWiS");
        b[32..36].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
        b[36..40].copy_from_slice(&size.to_le_bytes());
        b[40..44].copy_from_slice(&(readings.len() as u32).to_le_bytes());
        readings.iter().for_each(|r| b.extend_from_slice(r));
        b
    }

    #[test]
    fn reads_temperatures_only() {
        let b = block(&[
            reading(READING_TEMPERATURE, "CPU Package", "\u{b0}C", 61.5),
            reading(7, "Total CPU Usage", "%", 30.0),
            reading(READING_TEMPERATURE, "GPU Hot Spot", "\u{b0}F", 212.0),
        ]);
        assert_eq!(required_len(&b), Some(b.len()));
        let t = parse_temperatures(&b).unwrap();
        assert_eq!(t, vec![("CPU Package".into(), 61.5), ("GPU Hot Spot".into(), 100.0)]);
    }

    #[test]
    fn inactive_block_is_ignored() {
        let mut b = block(&[reading(READING_TEMPERATURE, "CPU Package", "C", 50.0)]);
        b[0..4].copy_from_slice(b"DEAD");
        assert_eq!(parse_temperatures(&b), None);
    }
}
