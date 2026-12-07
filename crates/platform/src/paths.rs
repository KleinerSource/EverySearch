//! Application file paths (`%APPDATA%\EverySearch`, `%LOCALAPPDATA%\EverySearch`, and portable mode).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Folder name under `%APPDATA%` and `%LOCALAPPDATA%`.
pub const APP_DIR: &str = "EverySearch";
/// Folder next to the executable in portable mode.
pub const PORTABLE_DATA_DIR: &str = "data";
const PORTABLE_MARKERS: [&str; 2] = ["portable", "portable.txt"];

/// `%APPDATA%`.
pub fn roaming_root() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(PathBuf::from)
}

/// `%LOCALAPPDATA%`.
pub fn local_root() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

/// Portable `data` folder next to the exe, if enabled.
pub fn portable_dir() -> Option<&'static Path> {
    static PORTABLE: OnceLock<Option<PathBuf>> = OnceLock::new();
    PORTABLE
        .get_or_init(|| {
            let exe = std::env::current_exe().ok()?;
            detect_portable(exe.parent()?)
        })
        .as_deref()
}

/// True if running in portable mode.
pub fn is_portable() -> bool {
    portable_dir().is_some()
}

/// `exe_dir\data` when `exe_dir` has a `data` folder or `portable`/`portable.txt` marker file.
pub fn detect_portable(exe_dir: &Path) -> Option<PathBuf> {
    let data = exe_dir.join(PORTABLE_DATA_DIR);
    let marked = data.is_dir() || PORTABLE_MARKERS.iter().any(|m| exe_dir.join(m).is_file());
    marked.then_some(data)
}

/// `%APPDATA%\EverySearch` (or portable `data`).
pub fn roaming_dir() -> Option<PathBuf> {
    match portable_dir() {
        Some(data) => Some(data.to_path_buf()),
        None => roaming_root().map(|root| root.join(APP_DIR)),
    }
}

/// `%LOCALAPPDATA%\EverySearch` (or portable `data`).
pub fn local_dir() -> Option<PathBuf> {
    match portable_dir() {
        Some(data) => Some(data.to_path_buf()),
        None => local_root().map(|root| root.join(APP_DIR)),
    }
}

/// File under roaming config directory.
pub fn roaming_file(name: &str) -> Option<PathBuf> {
    roaming_dir().map(|dir| dir.join(name))
}

/// File under local cache directory.
pub fn local_file(name: &str) -> Option<PathBuf> {
    local_dir().map(|dir| dir.join(name))
}

/// `%APPDATA%\EverySearch\settings.json`.
pub fn settings_file() -> Option<PathBuf> {
    roaming_file("settings.json")
}

/// `%APPDATA%\EverySearch\filters.json`.
pub fn filters_file() -> Option<PathBuf> {
    roaming_file("filters.json")
}

/// `%APPDATA%\EverySearch\bookmarks.json`.
pub fn bookmarks_file() -> Option<PathBuf> {
    roaming_file("bookmarks.json")
}

/// `%APPDATA%\EverySearch\frecency.json`.
pub fn frecency_file() -> Option<PathBuf> {
    roaming_file("frecency.json")
}

/// `%LOCALAPPDATA%\EverySearch\index.bin`.
pub fn index_cache_file() -> Option<PathBuf> {
    local_file("index.bin")
}

/// `%LOCALAPPDATA%\EverySearch\net-<key>.bin` for an isolated network drive or UNC share.
pub fn network_index_cache_file(key: &str) -> Option<PathBuf> {
    local_file(&format!("net-{key}.bin"))
}

/// `%LOCALAPPDATA%\EverySearch\everysearch.log`.
pub fn log_file() -> Option<PathBuf> {
    local_file("everysearch.log")
}

/// `%LOCALAPPDATA%\EverySearch\updates` (installer download staging folder).
pub fn updates_dir() -> Option<PathBuf> {
    local_dir().map(|d| d.join("updates"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_detection_works() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert_eq!(detect_portable(dir), None);
        std::fs::write(dir.join("portable.txt"), "").unwrap();
        assert_eq!(detect_portable(dir), Some(dir.join("data")));
        std::fs::remove_file(dir.join("portable.txt")).unwrap();
        std::fs::create_dir(dir.join("data")).unwrap();
        assert_eq!(detect_portable(dir), Some(dir.join("data")));
    }
}
