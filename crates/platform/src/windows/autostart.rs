//! Windows HKCU Run auto-start configuration and silent-startup migration.

use std::path::Path;

use everysearch_engine::wide;
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ,
    REG_VALUE_TYPE, RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::{PCWSTR, w};

const RUN_SUBKEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_VALUE: PCWSTR = w!("EverySearch");

/// Command-line argument passed by Windows auto-start so EverySearch launches silently in tray.
pub const STARTUP_FLAG: &str = "--startup";

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was opened via `RegOpenKeyExW` and has not yet been closed.
            let _ = unsafe { RegCloseKey(self.0) };
        }
    }
}

/// Formats the HKCU `Run` registry command line with silent startup enabled.
pub fn format_run_command(exe: &Path) -> String {
    format!("\"{}\" {STARTUP_FLAG}", exe.display())
}

/// Returns `true` when `arg` requests silent tray-only startup.
pub fn is_silent_flag(arg: &str) -> bool {
    matches!(
        arg.trim().to_ascii_lowercase().as_str(),
        "--startup" | "-startup" | "--minimized" | "--silent" | "--background"
    )
}

/// Returns `true` if a Windows `Run` command string already includes a silent startup flag.
pub fn command_has_silent_flag(cmd: &str) -> bool {
    cmd.split_whitespace().any(is_silent_flag)
}

/// Reads the current `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\EverySearch` value.
pub fn read_command() -> Option<String> {
    let mut key = HKEY::default();
    // SAFETY: reads the user's Run key; handle is wrapped in `RegKeyGuard` immediately.
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, Some(0), KEY_QUERY_VALUE, &raw mut key) };
    if rc.is_err() {
        return None;
    }
    let _guard = RegKeyGuard(key);

    let mut reg_type = REG_VALUE_TYPE::default();
    let mut byte_len: u32 = 0;
    // SAFETY: probes required buffer size in bytes for `RUN_VALUE`.
    let probe = unsafe {
        RegQueryValueExW(
            key,
            RUN_VALUE,
            None,
            Some(&raw mut reg_type),
            None,
            Some(&raw mut byte_len),
        )
    };
    if probe.is_err() || byte_len < 2 || (reg_type != REG_SZ && reg_type != REG_EXPAND_SZ) {
        return None;
    }

    let mut buf = vec![0u8; byte_len as usize];
    let mut actual_len = byte_len;
    // SAFETY: `buf` has `actual_len` bytes writable for the string payload.
    let read_rc = unsafe {
        RegQueryValueExW(
            key,
            RUN_VALUE,
            None,
            Some(&raw mut reg_type),
            Some(buf.as_mut_ptr()),
            Some(&raw mut actual_len),
        )
    };
    if read_rc.is_err() {
        return None;
    }

    let (chunks, _) = buf[..buf.len().min(actual_len as usize)].as_chunks::<2>();
    let units: Vec<u16> = chunks.iter().map(|&c| u16::from_le_bytes(c)).collect();
    let trimmed_len = units
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..trimmed_len]))
}

/// Returns `true` when Windows auto-start is currently registered for the current user.
pub fn is_enabled() -> bool {
    read_command().is_some_and(|v| !v.trim().is_empty())
}

/// Enables or disables Windows auto-start (launching silently in tray with `--startup`).
pub fn set_enabled(enabled: bool) -> bool {
    let mut key = HKEY::default();
    // SAFETY: opens HKCU Run key with write access; wrapped in `RegKeyGuard` immediately.
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, Some(0), KEY_SET_VALUE, &raw mut key) };
    if rc.is_err() {
        return false;
    }
    let _guard = RegKeyGuard(key);

    if enabled {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let w_cmd = wide(format_run_command(&exe));
        // SAFETY: `w_cmd` is a valid contiguous `[u16]` slice whose byte length is `w_cmd.len() * 2`.
        let bytes = unsafe {
            std::slice::from_raw_parts(w_cmd.as_ptr().cast::<u8>(), w_cmd.len() * 2)
        };
        // SAFETY: writes NUL-terminated UTF-16 command string to HKCU Run.
        unsafe { RegSetValueExW(key, RUN_VALUE, Some(0), REG_SZ, Some(bytes)) }.is_ok()
    } else {
        // SAFETY: deletes HKCU Run entry when present.
        let del = unsafe { RegDeleteValueW(key, RUN_VALUE) };
        del.is_ok() || del == ERROR_FILE_NOT_FOUND
    }
}

/// Upgrades an existing HKCU `Run\EverySearch` entry created by older versions to include
/// `--startup` so Windows boot launches remain silent in tray. Returns `true` if updated.
pub fn ensure_silent_if_enabled() -> bool {
    let Some(cmd) = read_command() else {
        return false;
    };
    if cmd.trim().is_empty() || command_has_silent_flag(&cmd) {
        return false;
    }
    set_enabled(true)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{command_has_silent_flag, format_run_command, is_silent_flag};

    #[test]
    fn formats_quoted_silent_startup_command() {
        let formatted = format_run_command(Path::new(r"C:\Program Files\EverySearch\everysearch.exe"));
        assert_eq!(
            formatted,
            r#""C:\Program Files\EverySearch\everysearch.exe" --startup"#
        );
    }

    #[test]
    fn detects_silent_startup_flags_in_run_command() {
        assert!(is_silent_flag("--startup"));
        assert!(is_silent_flag("--MINIMIZED"));
        assert!(is_silent_flag("--silent"));
        assert!(is_silent_flag("--background"));
        assert!(!is_silent_flag("--version"));

        assert!(!command_has_silent_flag(
            r#""C:\Program Files\EverySearch\everysearch.exe""#
        ));
        assert!(command_has_silent_flag(
            r#""C:\Program Files\EverySearch\everysearch.exe" --startup"#
        ));
    }
}
