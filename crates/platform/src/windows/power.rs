//! System power-saving and low-memory checks used to defer heavy index rebuilds.

use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

/// True if Windows Battery Saver is currently active.
pub fn saving_energy() -> bool {
    let mut power = SYSTEM_POWER_STATUS::default();
    // SAFETY: `power` is a valid out parameter.
    unsafe { GetSystemPowerStatus(&raw mut power) }.is_ok() && power.SystemStatusFlag == 1
}

/// True if available physical memory is under 256 MiB or load exceeds 92%.
pub fn low_memory() -> bool {
    let mut mem = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `dwLength` is initialized to `size_of::<MEMORYSTATUSEX>()`.
    if unsafe { GlobalMemoryStatusEx(&raw mut mem) }.is_err() {
        return false;
    }
    mem.dwMemoryLoad >= 92 || mem.ullAvailPhys < 256 * 1024 * 1024
}

/// Combined policy suitable for `IndexOptions::can_build`.
pub fn can_build_now() -> bool {
    !saving_energy() && !low_memory()
}
