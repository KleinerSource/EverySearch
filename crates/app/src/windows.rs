//! Application windows and shared display formatters.

pub(crate) mod dialogs;
pub(crate) mod main_window;
pub(crate) mod preview_pane;
pub(crate) mod quick_launcher;
pub(crate) mod quick_look;
pub(crate) mod result_table;

use std::time::{SystemTime, UNIX_EPOCH};

use everysearch_engine::ResolvedItem;
use jiff::{Timestamp, tz::TimeZone};

/// Formats byte sizes in compact Everything-style KB / MB / GB units.
pub(crate) fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * KB;
    const GB: f64 = 1024.0 * MB;
    const TB: f64 = 1024.0 * GB;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.2} MB", b / MB)
    } else if b < TB {
        format!("{:.2} GB", b / GB)
    } else {
        format!("{:.2} TB", b / TB)
    }
}

/// Formats `SystemTime` as `YYYY-MM-DD HH:MM` in local time.
pub(crate) fn format_modified(time: Option<SystemTime>) -> String {
    let Some(time) = time else {
        return String::new();
    };
    let Ok(dur) = time.duration_since(UNIX_EPOCH) else {
        return String::new();
    };
    let Ok(ts) = Timestamp::from_second(i64::try_from(dur.as_secs()).unwrap_or(i64::MAX)) else {
        return String::new();
    };
    let zdt = ts.to_zoned(TimeZone::system());
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        zdt.year(),
        zdt.month(),
        zdt.day(),
        zdt.hour(),
        zdt.minute()
    )
}

/// Formats DOS file attributes bitmask (`RHSA`) cleanly.
pub(crate) fn format_attrs(attrs: u16) -> String {
    let mut out = String::new();
    if attrs & 0x01 != 0 {
        out.push('R');
    }
    if attrs & 0x02 != 0 {
        out.push('H');
    }
    if attrs & 0x04 != 0 {
        out.push('S');
    }
    if attrs & 0x20 != 0 {
        out.push('A');
    }
    if out.is_empty() {
        "-".to_owned()
    } else {
        out
    }
}

/// Returns parent folder string of `item`.
pub(crate) fn parent_path_string(item: &ResolvedItem) -> String {
    parent_path_string_from_path(&item.path)
}

/// Returns parent folder string of `path`.
pub(crate) fn parent_path_string_from_path(path: &std::path::Path) -> String {
    path.parent()
        .map_or_else(String::new, |p| p.to_string_lossy().into_owned())
}
