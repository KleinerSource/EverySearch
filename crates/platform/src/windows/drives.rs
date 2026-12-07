//! Non-blocking Windows volume & network share discovery (fixed, removable, mapped network
//! drives, and active UNC connections).

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf, Prefix};

use everysearch_engine::wide;
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, HANDLE, NO_ERROR, WIN32_ERROR};
use windows::Win32::NetworkManagement::WNet::{
    NETRESOURCEW, RESOURCE_CONNECTED, RESOURCETYPE_DISK, WNET_OPEN_ENUM_USAGE, WNetCloseEnum,
    WNetEnumResourceW, WNetGetConnectionW, WNetOpenEnumW,
};
use windows::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};
use windows::core::{PCWSTR, PWSTR};

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;
const DRIVE_RAMDISK: u32 = 6;
const ERROR_CONNECTION_UNAVAIL_CODE: u32 = 1201;

/// Physical/logical volume classification reported by Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeKind {
    /// Internal fixed disk (`DRIVE_FIXED`).
    Fixed,
    /// Removable drive such as USB flash/card (`DRIVE_REMOVABLE`).
    Removable,
    /// Mapped network drive or UNC share (`DRIVE_REMOTE` / SMB).
    Network,
    /// Memory-backed RAM disk (`DRIVE_RAMDISK`).
    RamDisk,
}

/// Discovered Windows volume or connected UNC share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VolumeInfo {
    /// Normalized root path (e.g. `C:\`, `Z:\`, or `\\nas\share`).
    pub root: PathBuf,
    /// Drive classification.
    pub kind: VolumeKind,
    /// Optional volume label or derived share name.
    pub label: Option<String>,
    /// Mapped UNC target for network drives (e.g. `\\server\share`).
    pub unc_target: Option<String>,
    /// Whether Windows reports the volume/connection as currently available (non-blocking local check).
    pub online: bool,
}

/// Bitmask of currently assigned drive letters (`A:` = bit 0 .. `Z:` = bit 25).
pub fn logical_drive_mask() -> u32 {
    // SAFETY: parameterless kernel query reading the process/system drive bitmask.
    unsafe { GetLogicalDrives() }
}

/// Normalizes a user-entered drive root or UNC share path into a canonical root.
///
/// Examples: `"z:"` / `"Z:/"` -> `"Z:\\"`, `"\\\\nas\\share\\"` / `"//nas/share/"` -> `"\\\\nas\\share"`.
pub fn normalize_volume_root(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return PathBuf::new();
    }
    let normalized_slashes = trimmed.replace('/', "\\");
    let bytes = normalized_slashes.as_bytes();
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || normalized_slashes[2..].trim_matches('\\').is_empty())
    {
        return PathBuf::from(format!("{}:\\", char::from(bytes[0].to_ascii_uppercase())));
    }
    if normalized_slashes.starts_with(r"\\")
        && !normalized_slashes.starts_with(r"\\?\")
        && !normalized_slashes.starts_with(r"\\.\")
    {
        let body = normalized_slashes.trim_start_matches('\\').trim_end_matches('\\');
        let parts: Vec<&str> = body.split('\\').filter(|s| !s.is_empty()).collect();
        if !parts.is_empty() {
            return PathBuf::from(format!(r"\\{}", parts.join(r"\")));
        }
    }
    PathBuf::from(normalized_slashes)
}

/// Returns `true` when `path` resides on a network share or mapped `DRIVE_REMOTE` volume.
/// Reads only the path prefix and Windows' local drive type record; performs no network I/O.
pub fn is_network_path(path: &Path) -> bool {
    let text = path.to_string_lossy();
    let trimmed = text.trim();
    if trimmed.starts_with(r"\\?\UNC\") || trimmed.starts_with(r"//?/UNC/") {
        return true;
    }
    if (trimmed.starts_with(r"\\") && !trimmed.starts_with(r"\\?\") && !trimmed.starts_with(r"\\.\"))
        || (trimmed.starts_with("//") && !trimmed.starts_with("//?/") && !trimmed.starts_with("//./"))
    {
        return true;
    }
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return false;
    };
    let root = wide(format!("{}:\\", char::from(letter)));
    // SAFETY: `root` is NUL-terminated `"X:\"`; reads local drive type record only.
    unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == DRIVE_REMOTE }
}

/// Returns `(unc_target, is_online)` for a mapped network drive root (`Z:\` -> `("\\\\nas\\share", true)`).
/// Queries Windows' local redirector table only (never sends network traffic).
pub fn mapped_unc_target(root: &Path) -> Option<(String, bool)> {
    let norm = normalize_volume_root(root);
    let s = norm.to_string_lossy();
    let mut chars = s.chars();
    let (Some(letter), Some(':')) = (chars.next(), chars.next()) else {
        return None;
    };
    if !letter.is_ascii_alphabetic() {
        return None;
    }
    let local = wide(format!("{}:", letter.to_ascii_uppercase()));
    let mut cap: u32 = 260;
    let mut buf = vec![0u16; cap as usize];
    // SAFETY: `local` is NUL-terminated `"X:"`, `buf` has `cap` u16 elements.
    let mut res = unsafe {
        WNetGetConnectionW(
            PCWSTR(local.as_ptr()),
            Some(PWSTR(buf.as_mut_ptr())),
            &raw mut cap,
        )
    };
    if res == ERROR_MORE_DATA && cap > buf.len() as u32 {
        buf.resize(cap as usize, 0);
        // SAFETY: resized `buf` to kernel-requested `cap` u16 elements.
        res = unsafe {
            WNetGetConnectionW(
                PCWSTR(local.as_ptr()),
                Some(PWSTR(buf.as_mut_ptr())),
                &raw mut cap,
            )
        };
    }
    let online = match res {
        NO_ERROR => true,
        WIN32_ERROR(code) if code == ERROR_CONNECTION_UNAVAIL_CODE => false,
        _ => return None,
    };
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let unc = String::from_utf16_lossy(&buf[..end]).trim().to_owned();
    (!unc.is_empty()).then_some((unc, online))
}

/// Enumerates currently connected UNC shares without an assigned drive letter using Windows'
/// local `RESOURCE_CONNECTED` table (no network scan/broadcast).
pub fn discover_connected_unc_shares() -> Vec<String> {
    let mut handle = HANDLE::default();
    // SAFETY: enumerates connected disk resources from Windows' local redirector state.
    let open = unsafe {
        WNetOpenEnumW(
            RESOURCE_CONNECTED,
            RESOURCETYPE_DISK,
            WNET_OPEN_ENUM_USAGE(0),
            None,
            &raw mut handle,
        )
    };
    if open != NO_ERROR || handle.is_invalid() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    // Use 8-byte aligned storage so `WNetEnumResourceW` receives properly aligned `NETRESOURCEW` slots.
    let mut buf = vec![0u64; 2048];
    loop {
        let mut count = u32::MAX;
        let mut byte_len = u32::try_from(buf.len() * size_of::<u64>()).unwrap_or(u32::MAX);
        // SAFETY: `handle` is valid; `buf` is 8-byte aligned and writable for `byte_len` bytes.
        let status = unsafe {
            WNetEnumResourceW(
                handle,
                &raw mut count,
                buf.as_mut_ptr().cast(),
                &raw mut byte_len,
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status != NO_ERROR {
            break;
        }
        let n = usize::try_from(count).unwrap_or(0);
        let max_fit = (buf.len() * size_of::<u64>()) / size_of::<NETRESOURCEW>();
        let entries = n.min(max_fit);
        // SAFETY: `buf` is `u64`-aligned (>= `NETRESOURCEW` alignment) and holds `entries` initialized structs.
        let slice = unsafe {
            std::slice::from_raw_parts(buf.as_ptr().cast::<NETRESOURCEW>(), entries)
        };
        for item in slice {
            let local_empty = item.lpLocalName.is_null()
                // SAFETY: `lpLocalName` points into `buf` for this initialized `NETRESOURCEW` entry.
                || unsafe { item.lpLocalName.to_string() }.is_ok_and(|s| s.trim().is_empty());
            if !local_empty || item.lpRemoteName.is_null() {
                continue;
            }
            // SAFETY: `lpRemoteName` is non-null and points into `buf` for this entry.
            if let Ok(remote) = unsafe { item.lpRemoteName.to_string() } {
                let norm = normalize_volume_root(Path::new(&remote));
                let s = norm.to_string_lossy().into_owned();
                if s.starts_with(r"\\") && seen.insert(s.to_ascii_lowercase()) {
                    out.push(s);
                }
            }
        }
    }
    // SAFETY: closes valid handle opened by `WNetOpenEnumW`.
    let _ = unsafe { WNetCloseEnum(handle) };
    out
}

/// Discovers all local (fixed, removable, RAM disk) and network (mapped + connected UNC) volumes.
/// Uses local kernel tables only so offline shares never stall the caller.
pub fn discover_all_volumes() -> Vec<VolumeInfo> {
    let mask = logical_drive_mask();
    let mut out = Vec::new();
    let mut mapped_uncs = HashSet::new();

    for i in 0..26u8 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let root_str = format!("{}:\\", char::from(b'A' + i));
        let root_w = wide(&root_str);
        // SAFETY: `root_w` is NUL-terminated `"X:\"`.
        let dtype = unsafe { GetDriveTypeW(PCWSTR(root_w.as_ptr())) };
        let kind = match dtype {
            DRIVE_FIXED => VolumeKind::Fixed,
            DRIVE_REMOVABLE => VolumeKind::Removable,
            DRIVE_REMOTE => VolumeKind::Network,
            DRIVE_RAMDISK => VolumeKind::RamDisk,
            _ => continue,
        };
        if kind == VolumeKind::Network {
            let (unc_target, online) = match mapped_unc_target(Path::new(&root_str)) {
                Some((unc, ok)) => {
                    mapped_uncs.insert(unc.to_ascii_lowercase());
                    (Some(unc), ok)
                }
                None => (None, false),
            };
            let label = unc_target
                .as_deref()
                .and_then(|u| u.rsplit('\\').find(|seg| !seg.is_empty()).map(str::to_owned));
            out.push(VolumeInfo {
                root: PathBuf::from(root_str),
                kind,
                label,
                unc_target,
                online,
            });
        } else {
            let label = local_volume_label(&root_w);
            out.push(VolumeInfo {
                root: PathBuf::from(root_str),
                kind,
                label,
                unc_target: None,
                online: true,
            });
        }
    }

    for unc in discover_connected_unc_shares() {
        let key = unc.to_ascii_lowercase();
        if mapped_uncs.contains(&key) {
            continue;
        }
        let label = unc
            .rsplit('\\')
            .find(|seg| !seg.is_empty())
            .map(str::to_owned);
        out.push(VolumeInfo {
            root: PathBuf::from(&unc),
            kind: VolumeKind::Network,
            label,
            unc_target: Some(unc),
            online: true,
        });
    }

    out
}

/// Discovers mapped network drives (`DRIVE_REMOTE`) and active UNC connections.
pub fn discover_network_volumes() -> Vec<VolumeInfo> {
    discover_all_volumes()
        .into_iter()
        .filter(|v| v.kind == VolumeKind::Network)
        .collect()
}

/// Lightweight directory-listing probe for background threads to confirm a network root answers.
pub fn is_root_reachable(root: &Path) -> bool {
    std::fs::read_dir(root).is_ok()
}

fn local_volume_label(root_w: &[u16]) -> Option<String> {
    let mut name_buf = [0u16; 260];
    // SAFETY: `root_w` is NUL-terminated local drive root; `GetVolumeInformationW` is only
    // called on local (non-`DRIVE_REMOTE`) volumes.
    let ok = unsafe {
        GetVolumeInformationW(
            PCWSTR(root_w.as_ptr()),
            Some(&mut name_buf),
            None,
            None,
            None,
            None,
        )
    }
    .is_ok();
    if !ok {
        return None;
    }
    let end = name_buf.iter().position(|&c| c == 0).unwrap_or(name_buf.len());
    let s = String::from_utf16_lossy(&name_buf[..end]).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{is_network_path, normalize_volume_root};

    #[test]
    fn normalizes_drive_letters_and_unc_shares() {
        assert_eq!(normalize_volume_root(Path::new("z:")), Path::new(r"Z:\"));
        assert_eq!(normalize_volume_root(Path::new("d:/")), Path::new(r"D:\"));
        assert_eq!(normalize_volume_root(Path::new(r"C:\")), Path::new(r"C:\"));
        assert_eq!(
            normalize_volume_root(Path::new(r"\\nas\share\")),
            Path::new(r"\\nas\share")
        );
        assert_eq!(
            normalize_volume_root(Path::new("//192.168.1.10/work/")),
            Path::new(r"\\192.168.1.10\work")
        );
    }

    #[test]
    fn detects_unc_network_paths_without_io() {
        assert!(is_network_path(Path::new(r"\\nas\share")));
        assert!(is_network_path(Path::new(r"\\nas\share\docs\a.txt")));
        assert!(is_network_path(Path::new(r"\\?\UNC\nas\share\a.txt")));
        assert!(!is_network_path(Path::new(r"\\?\C:\Windows")));
        assert!(!is_network_path(Path::new(r"\\.\PhysicalDrive0")));
    }
}
