//! EverySearch's optional background service `everysearch-indexd`, plus the parts EverySearch itself uses (protocol,
//! client).
//!
//! The service (journal reading, pipe server, install) also lives here, entered through
//! [`cli::run`]: release builds run it as `everysearch.exe --indexd <command>`, and development can use
//! the standalone `everysearch-indexd.exe`.

#![cfg_attr(
    test,
    expect(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        reason = "a failing test should stop right there"
    )
)]

pub mod cli;
pub mod client;
pub mod proto;
pub mod sec;

mod changes;
mod install;
mod logger;
mod mft;
mod power;
mod server;
mod service;
mod usn;

pub use usn::journal_size;

/// Enumerates all fixed local drive roots on the system (e.g. `C:\`, `D:\`).
pub fn discover_fixed_volumes() -> Vec<std::path::PathBuf> {
    #[cfg(windows)]
    {
        use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDriveStringsW};
        use windows::core::PCWSTR;

        const DRIVE_FIXED: u32 = 3;
        // SAFETY: passing None/0 queries the required buffer size in UTF-16 code units.
        let needed = unsafe { GetLogicalDriveStringsW(None) };
        if needed == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u16; needed as usize + 1];
        // SAFETY: buf has room for `needed + 1` UTF-16 code units.
        let written = unsafe { GetLogicalDriveStringsW(Some(&mut buf)) };
        if written == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for slice in buf[..written as usize].split(|&c| c == 0) {
            if slice.is_empty() {
                continue;
            }
            let wide_z: Vec<u16> = slice.iter().copied().chain(std::iter::once(0)).collect();
            // SAFETY: wide_z is NUL-terminated and valid for the duration of the call.
            let kind = unsafe { GetDriveTypeW(PCWSTR(wide_z.as_ptr())) };
            if kind == DRIVE_FIXED {
                let s = String::from_utf16_lossy(slice);
                out.push(std::path::PathBuf::from(s));
            }
        }
        out
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}
