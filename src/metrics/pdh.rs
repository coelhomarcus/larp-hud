//! Thin RAII wrapper over Windows performance counters (PDH).

use windows::Win32::System::Performance::{
    PDH_FMT, PDH_FMT_COUNTERVALUE_0, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
    PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW,
};
use windows::core::PCWSTR;

const ERROR_SUCCESS: u32 = 0;
/// Do not clamp percentages to 100 (turbo and multi-engine sums exceed it).
const PDH_FMT_NOCAP100: u32 = 0x8000;
/// Double values without the 100% cap.
pub const FMT_DOUBLE: PDH_FMT = PDH_FMT(PDH_FMT_DOUBLE.0 | PDH_FMT_NOCAP100);
pub use windows::Win32::System::Performance::PDH_FMT_LARGE as FMT_LARGE;

/// An open PDH query; closing it also frees its counters.
pub struct Query(PDH_HQUERY);

impl Query {
    pub fn open() -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        // SAFETY: out-pointer to a stack value.
        (unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } == ERROR_SUCCESS).then_some(Self(query))
    }

    /// Adds a counter by its English (locale-independent) path.
    pub fn add(&self, path: PCWSTR) -> Option<PDH_HCOUNTER> {
        let mut counter = PDH_HCOUNTER::default();
        // SAFETY: valid query handle and null-terminated counter path.
        (unsafe { PdhAddEnglishCounterW(self.0, path, 0, &mut counter) } == ERROR_SUCCESS).then_some(counter)
    }

    pub fn collect(&self) -> bool {
        // SAFETY: valid query handle.
        unsafe { PdhCollectQueryData(self.0) == ERROR_SUCCESS }
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        // SAFETY: the query is owned by this wrapper.
        unsafe { PdhCloseQuery(self.0) };
    }
}

/// Reads every instance of a wildcard counter, calling `f(instance_name, value)`.
/// `buffer` is reused between calls to avoid reallocating every sample.
pub fn read_array(
    counter: PDH_HCOUNTER,
    fmt: PDH_FMT,
    buffer: &mut Vec<u64>,
    mut f: impl FnMut(&str, &PDH_FMT_COUNTERVALUE_0),
) -> bool {
    for _ in 0..3 {
        let mut size = (buffer.len() * 8) as u32;
        let mut count = 0u32;
        let items = (!buffer.is_empty()).then_some(buffer.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W);
        // SAFETY: size matches the buffer passed in (or 0 with no buffer to query the size).
        let status = unsafe { PdhGetFormattedCounterArrayW(counter, fmt, &mut size, &mut count, items) };
        if status == PDH_MORE_DATA {
            // u64 storage keeps the buffer aligned for the item structs; extra room
            // absorbs instances that appear between the size query and the read.
            *buffer = vec![0u64; (size as usize).div_ceil(8) + 512];
            continue;
        }
        if status != ERROR_SUCCESS {
            return false;
        }
        // SAFETY: PDH wrote `count` items at the start of the buffer; names point into the same buffer.
        let items = unsafe {
            std::slice::from_raw_parts(buffer.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W, count as usize)
        };
        for item in items {
            if item.FmtValue.CStatus != ERROR_SUCCESS {
                continue;
            }
            // SAFETY: szName is a valid null-terminated string inside the buffer.
            let Ok(name) = (unsafe { item.szName.to_string() }) else { continue };
            f(&name, &item.FmtValue.Anonymous);
        }
        return true;
    }
    false
}
