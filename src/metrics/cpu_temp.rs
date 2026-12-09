//! CPU temperature through the PawnIO kernel driver.
//!
//! Windows has no user-mode API for CPU temperature: the sensors are model
//! specific registers (Intel) or SMN registers (AMD) that only kernel code can
//! read. larp-hud uses [PawnIO](https://pawnio.eu), a signed, open-source
//! driver that the larp-hud setup installs. The driver only runs small
//! modules signed by its author; larp-hud embeds the official `IntelMSR` and
//! `AMDFamily17` modules and only ever calls their *read* functions, on the
//! thermal registers listed below. Nothing here writes to hardware or touches
//! another process.
//!
//! The device is restricted to administrators, so the temperature is only
//! available when larp-hud runs elevated, like FPS. Without the driver, without
//! admin rights or on an unsupported CPU the temperature is simply missing.

use std::time::{Duration, Instant};

/// Retry opening the driver this often while it is unavailable (e.g. PawnIO
/// was installed while larp-hud was running).
const RETRY: Duration = Duration::from_secs(10);

/// Hottest CPU temperature, sampled on the sampler thread.
pub struct CpuTemperature {
    reader: Option<imp::Reader>,
    last_attempt: Option<Instant>,
}

impl CpuTemperature {
    pub fn new() -> Self {
        let mut this = Self { reader: None, last_attempt: None };
        this.connect();
        this
    }

    fn connect(&mut self) {
        self.last_attempt = Some(Instant::now());
        self.reader = imp::Reader::open();
    }

    /// Current temperature in degrees Celsius, if a sensor is readable.
    pub fn sample(&mut self) -> Option<f32> {
        if self.reader.is_none() && self.last_attempt.is_none_or(|t| t.elapsed() >= RETRY) {
            self.connect();
        }
        self.reader.as_ref()?.read()
    }
}

// ---------------------------------------------------------------------------
// Pure decoding helpers (unit-tested).
// ---------------------------------------------------------------------------

/// `IA32_TEMPERATURE_TARGET`: the throttle temperature TjMax, bits 23:16.
/// Some CPUs report 0; Intel's documented default is 100 ℃.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
fn intel_tj_max(temperature_target: u64) -> f32 {
    match (temperature_target >> 16) & 0xFF {
        0 => 100.0,
        tj => tj as f32,
    }
}

/// `IA32_PACKAGE_THERM_STATUS`: bits 22:16 hold how far below TjMax the
/// hottest core of the package is.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
fn intel_package_temperature(tj_max: f32, package_therm_status: u64) -> f32 {
    tj_max - ((package_therm_status >> 16) & 0x7F) as f32
}

/// AMD Zen `THM_TCON_CUR_TMP` (SMN 0x59800): Tctl in 1/8 ℃ in bits 31:21,
/// reported with a +49 ℃ offset when the range-select or TJ-select bits say so.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
fn amd_tctl(cur_tmp: u64) -> f32 {
    let raw = (cur_tmp >> 21) & 0x7FF;
    let offset_49 = cur_tmp & 0x8_0000 != 0 || cur_tmp & 0x3_0000 == 0x3_0000;
    raw as f32 * 0.125 - if offset_49 { 49.0 } else { 0.0 }
}

/// Some Zen 1 / Zen+ parts report Tctl above the real die temperature (Tdie)
/// to tune fan curves. Same table as Linux `k10temp`.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
fn amd_tctl_offset(family: u32, brand: &str) -> f32 {
    if family != 0x17 {
        return 0.0;
    }
    const OFFSETS: [(&str, f32); 6] = [
        ("Ryzen 5 1600X", 20.0),
        ("Ryzen 7 1700X", 20.0),
        ("Ryzen 7 1800X", 20.0),
        ("Ryzen 7 2700X", 10.0),
        ("Ryzen Threadripper 19", 27.0),
        ("Ryzen Threadripper 29", 27.0),
    ];
    OFFSETS.iter().find(|(name, _)| brand.contains(name)).map_or(0.0, |(_, offset)| *offset)
}

/// Rejects readings that cannot be real (sensor not ready, bad decode).
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
fn plausible(celsius: f32) -> Option<f32> {
    (1.0..=150.0).contains(&celsius).then_some(celsius)
}

/// Input of `IOCTL_PIO_EXECUTE_FN`: the function name, NUL-padded to 32
/// bytes, followed by the arguments.
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
fn execute_input(name: &str, args: &[u64]) -> Option<Vec<u8>> {
    const NAME_LEN: usize = 32;
    if name.len() >= NAME_LEN || !name.is_ascii() {
        return None;
    }
    let mut buffer = vec![0u8; NAME_LEN];
    buffer[..name.len()].copy_from_slice(name.as_bytes());
    buffer.extend(args.iter().flat_map(|a| a.to_le_bytes()));
    Some(buffer)
}

/// Display family from CPUID leaf 1 EAX (base family + extended family).
#[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
fn cpu_family(leaf1_eax: u32) -> u32 {
    let base = (leaf1_eax >> 8) & 0xF;
    if base == 0xF { base + ((leaf1_eax >> 20) & 0xFF) } else { base }
}

#[cfg(target_arch = "x86_64")]
mod imp {
    use std::arch::x86_64::{__cpuid, CpuidResult};

    use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
    use windows::core::w;

    use super::{
        amd_tctl, amd_tctl_offset, cpu_family, execute_input, intel_package_temperature, intel_tj_max, plausible,
    };

    /// Official signed PawnIO modules (see `assets/pawnio/README.md`).
    const INTEL_MSR: &[u8] = include_bytes!("../../assets/pawnio/IntelMSR.bin");
    const AMD_FAMILY_17: &[u8] = include_bytes!("../../assets/pawnio/AMDFamily17.bin");

    /// `CTL_CODE(0xA1B2, function, METHOD_BUFFERED, FILE_ANY_ACCESS)`.
    const fn ioctl(function: u32) -> u32 {
        (0xA1B2 << 16) | (function << 2)
    }
    const IOCTL_PIO_LOAD_BINARY: u32 = ioctl(0x821);
    const IOCTL_PIO_EXECUTE_FN: u32 = ioctl(0x841);

    const MSR_TEMPERATURE_TARGET: u64 = 0x1A2;
    const MSR_PACKAGE_THERM_STATUS: u64 = 0x1B1;
    const SMN_THM_TCON_CUR_TMP: u64 = 0x0005_9800;

    /// Owned kernel handle, closed on drop.
    struct Handle(HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: the handle is owned by this wrapper and closed exactly once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    /// A PawnIO device handle with one module loaded into it.
    pub struct Device(Handle);

    impl Device {
        /// Opens the driver and loads `module`. Fails without PawnIO, without
        /// admin rights, or when the module does not support this CPU.
        fn open(module: &[u8]) -> Option<Self> {
            // SAFETY: static, null-terminated path; the handle is owned right away.
            let handle = unsafe {
                CreateFileW(
                    w!(r"\\?\GLOBALROOT\Device\PawnIO"),
                    (GENERIC_READ | GENERIC_WRITE).0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            }
            .ok()?;
            let device = Self(Handle(handle));
            let mut returned = 0u32;
            // SAFETY: the input pointer and length describe `module`; no output buffer.
            unsafe {
                DeviceIoControl(
                    device.0.0,
                    IOCTL_PIO_LOAD_BINARY,
                    Some(module.as_ptr().cast()),
                    u32::try_from(module.len()).ok()?,
                    None,
                    0,
                    Some(&mut returned),
                    None,
                )
            }
            .ok()?;
            Some(device)
        }

        /// Calls a one-argument, one-result module function.
        fn call(&self, function: &str, arg: u64) -> Option<u64> {
            let input = execute_input(function, &[arg])?;
            let mut output = 0u64;
            let mut returned = 0u32;
            // SAFETY: both pointers and lengths describe live local buffers.
            unsafe {
                DeviceIoControl(
                    self.0.0,
                    IOCTL_PIO_EXECUTE_FN,
                    Some(input.as_ptr().cast()),
                    input.len() as u32,
                    Some((&raw mut output).cast()),
                    size_of::<u64>() as u32,
                    Some(&mut returned),
                    None,
                )
            }
            .ok()?;
            (returned as usize == size_of::<u64>()).then_some(output)
        }
    }

    /// `Global\Access_PCI`, shared by hardware monitors (LibreHardwareMonitor,
    /// HWiNFO, ...) so two tools never interleave the SMN index/data accesses.
    pub struct PciBusMutex(Handle);

    impl PciBusMutex {
        fn open() -> Option<Self> {
            // SAFETY: static, null-terminated name; the handle is owned right away.
            unsafe { CreateMutexW(None, false, w!(r"Global\Access_PCI")) }.ok().map(|h| Self(Handle(h)))
        }

        /// Runs `f` while holding the mutex; gives up after 10 ms.
        fn with<T>(&self, f: impl FnOnce() -> Option<T>) -> Option<T> {
            // SAFETY: waits on a mutex handle owned by `self`.
            let wait = unsafe { WaitForSingleObject(self.0.0, 10) };
            if wait != WAIT_OBJECT_0 && wait != WAIT_ABANDONED {
                return None;
            }
            let result = f();
            // SAFETY: the mutex is owned by this thread after the successful wait.
            unsafe {
                let _ = ReleaseMutex(self.0.0);
            }
            result
        }
    }

    pub enum Reader {
        /// Package sensor (hottest core); TjMax read once.
        Intel { device: Device, tj_max: f32 },
        /// Tctl, minus the Tdie offset of some Zen 1 / Zen+ parts.
        Amd { device: Device, pci: Option<PciBusMutex>, offset: f32 },
    }

    impl Reader {
        pub fn open() -> Option<Self> {
            let vendor = vendor();
            let family = cpu_family(cpuid(1).eax);
            match vendor.as_str() {
                // The package sensor exists when CPUID.06H:EAX[6] (PTM) is set.
                "GenuineIntel" if max_leaf() >= 6 && cpuid(6).eax & (1 << 6) != 0 => {
                    let device = Device::open(INTEL_MSR)?;
                    let tj_max = device.call("ioctl_read_msr", MSR_TEMPERATURE_TARGET).map_or(100.0, intel_tj_max);
                    Some(Self::Intel { device, tj_max })
                }
                // Zen 1 to Zen 5 (families 17h-1Ah).
                "AuthenticAMD" | "HygonGenuine" if (0x17..=0x1A).contains(&family) => {
                    let device = Device::open(AMD_FAMILY_17)?;
                    Some(Self::Amd { device, pci: PciBusMutex::open(), offset: amd_tctl_offset(family, &brand()) })
                }
                _ => None,
            }
        }

        pub fn read(&self) -> Option<f32> {
            match self {
                Self::Intel { device, tj_max } => {
                    let status = device.call("ioctl_read_msr", MSR_PACKAGE_THERM_STATUS)?;
                    plausible(intel_package_temperature(*tj_max, status))
                }
                Self::Amd { device, pci, offset } => {
                    let read = || device.call("ioctl_read_smn", SMN_THM_TCON_CUR_TMP);
                    let value = match pci {
                        Some(mutex) => mutex.with(read)?,
                        None => read()?,
                    };
                    plausible(amd_tctl(value) - offset)
                }
            }
        }
    }

    #[allow(unused_unsafe, reason = "`__cpuid` is safe on newer toolchains")]
    fn cpuid(leaf: u32) -> CpuidResult {
        // SAFETY: CPUID is available on every x86_64 processor.
        unsafe { __cpuid(leaf) }
    }

    fn max_leaf() -> u32 {
        cpuid(0).eax
    }

    fn vendor() -> String {
        let r = cpuid(0);
        let bytes: Vec<u8> = [r.ebx, r.edx, r.ecx].iter().flat_map(|v| v.to_le_bytes()).collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Processor brand string, e.g. "AMD Ryzen 7 1800X Eight-Core Processor".
    fn brand() -> String {
        if cpuid(0x8000_0000).eax < 0x8000_0004 {
            return String::new();
        }
        let bytes: Vec<u8> = (0x8000_0002..=0x8000_0004)
            .map(cpuid)
            .flat_map(|r| [r.eax, r.ebx, r.ecx, r.edx])
            .flat_map(|v| v.to_le_bytes())
            .collect();
        String::from_utf8_lossy(&bytes).trim_matches(['\0', ' ']).to_owned()
    }
}

/// No PawnIO modules exist for ARM; the temperature is always missing.
#[cfg(not(target_arch = "x86_64"))]
mod imp {
    pub enum Reader {}

    impl Reader {
        pub fn open() -> Option<Self> {
            None
        }

        pub fn read(&self) -> Option<f32> {
            match *self {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intel_decoding() {
        assert_eq!(intel_tj_max(0x0064_0000), 100.0);
        assert_eq!(intel_tj_max(0x005F_0A00), 95.0);
        assert_eq!(intel_tj_max(0), 100.0);
        // 38 ℃ below TjMax.
        assert_eq!(intel_package_temperature(100.0, 0x8826_0000), 62.0);
    }

    #[test]
    fn amd_decoding() {
        // 62 ℃ = 496 eighths.
        assert_eq!(amd_tctl(496 << 21), 62.0);
        // Same raw value with the range-select bit: 49 ℃ lower.
        assert_eq!(amd_tctl((496 << 21) | 0x8_0000), 13.0);
        assert_eq!(amd_tctl((888 << 21) | 0x3_0000), 62.0);
    }

    #[test]
    fn amd_offsets() {
        assert_eq!(amd_tctl_offset(0x17, "AMD Ryzen 7 1800X Eight-Core Processor"), 20.0);
        assert_eq!(amd_tctl_offset(0x17, "AMD Ryzen Threadripper 2990WX 32-Core Processor"), 27.0);
        assert_eq!(amd_tctl_offset(0x17, "AMD Ryzen 7 3700X 8-Core Processor"), 0.0);
        assert_eq!(amd_tctl_offset(0x19, "AMD Ryzen 7 1800X"), 0.0);
    }

    #[test]
    fn families() {
        // Ryzen 7 5800X (family 19h) and Core i7-12700K (family 6).
        assert_eq!(cpu_family(0x00A2_0F10), 0x19);
        assert_eq!(cpu_family(0x0009_0672), 6);
    }

    #[test]
    fn execute_input_layout() {
        let input = execute_input("ioctl_read_msr", &[0x1B1]).unwrap();
        assert_eq!(input.len(), 40);
        assert_eq!(&input[..15], b"ioctl_read_msr\0");
        assert!(input[14..32].iter().all(|&b| b == 0));
        assert_eq!(&input[32..], &0x1B1u64.to_le_bytes());
        assert!(execute_input(&"x".repeat(32), &[]).is_none());
    }

    #[test]
    fn rejects_impossible_readings() {
        assert_eq!(plausible(62.0), Some(62.0));
        assert_eq!(plausible(0.0), None);
        assert_eq!(plausible(-13.0), None);
        assert_eq!(plausible(200.0), None);
    }
}
