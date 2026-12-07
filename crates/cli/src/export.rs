//! Output formatters and exporters (plain, JSON Lines, CSV, Everything EFU).

use std::fmt::Write as _;
use std::io::{self, Write};

use everysearch_engine::time::UNIX_EPOCH_SECS;
use everysearch_platform::ipc::IpcHit;
use serde::Serialize;

#[derive(Serialize)]
struct JsonRow<'a> {
    path: &'a str,
    name: &'a str,
    is_dir: bool,
    size: u64,
    modified_secs: u64,
    attrs: u32,
}

/// Writes hits to `w` in plain text or JSON Lines format.
pub(crate) fn write_stdout(
    w: &mut impl Write,
    hits: &[IpcHit],
    show_size: bool,
    show_dm: bool,
    json: bool,
) -> io::Result<()> {
    for h in hits {
        if json {
            let row = JsonRow {
                path: &h.path,
                name: &h.name,
                is_dir: h.is_dir,
                size: h.size,
                modified_secs: h.modified_secs,
                attrs: h.attrs,
            };
            let line = serde_json::to_string(&row).map_err(io::Error::other)?;
            writeln!(w, "{line}")?;
            continue;
        }
        let mut line = String::new();
        if show_size {
            if h.is_dir {
                line.push_str("<DIR>       ");
            } else {
                let _ = write!(line, "{:>11} ", h.size);
            }
        }
        if show_dm {
            let _ = write!(line, "{} ", format_unix_secs(h.modified_secs));
        }
        line.push_str(&h.path);
        writeln!(w, "{line}")?;
    }
    Ok(())
}

/// Exports hits as RFC 4180 CSV (`Filename,Size,Date Modified,Attributes`).
pub(crate) fn write_csv(w: &mut impl Write, hits: &[IpcHit]) -> io::Result<()> {
    writeln!(w, "Filename,Size,Date Modified,Attributes")?;
    for h in hits {
        let size = if h.is_dir { String::new() } else { h.size.to_string() };
        let dm = format_unix_secs(h.modified_secs);
        writeln!(
            w,
            "{},{},{},{}",
            csv_escape(&h.path),
            size,
            dm,
            h.attrs
        )?;
    }
    Ok(())
}

/// Exports hits in Everything File List (`.efu`) format:
/// `Filename,Size,Date Modified,Date Created,Attributes`.
pub(crate) fn write_efu(w: &mut impl Write, hits: &[IpcHit]) -> io::Result<()> {
    writeln!(w, "Filename,Size,Date Modified,Date Created,Attributes")?;
    for h in hits {
        let size = if h.is_dir { String::new() } else { h.size.to_string() };
        let ft = unix_to_filetime(h.modified_secs);
        let attrs = if h.is_dir { h.attrs | 0x10 } else { h.attrs };
        writeln!(w, "{},{},{},,{attrs}", csv_escape(&h.path), size, ft)?;
    }
    Ok(())
}

fn unix_to_filetime(secs: u64) -> String {
    if secs == 0 {
        return String::new();
    }
    ((secs + UNIX_EPOCH_SECS) * 10_000_000).to_string()
}

fn format_unix_secs(secs: u64) -> String {
    if secs == 0 {
        return "                   ".into();
    }
    jiff::Timestamp::from_second(i64::try_from(secs).unwrap_or(i64::MAX))
        .map_or_else(
            |_| "                   ".into(),
            |ts| ts.strftime("%Y-%m-%d %H:%M:%S").to_string(),
        )
}

fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_owned()
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test assertions")]
mod tests {
    use super::*;

    #[test]
    fn exports_csv_efu_and_json() {
        let hits = vec![IpcHit {
            path: r"C:\work\hello, world.txt".into(),
            name: "hello, world.txt".into(),
            is_dir: false,
            size: 42,
            modified_secs: 1_700_000_000,
            attrs: 0x20,
        }];
        let mut csv = Vec::new();
        write_csv(&mut csv, &hits).unwrap();
        let csv_s = String::from_utf8(csv).unwrap();
        assert!(csv_s.contains("\"C:\\work\\hello, world.txt\",42,"));

        let mut efu = Vec::new();
        write_efu(&mut efu, &hits).unwrap();
        let efu_s = String::from_utf8(efu).unwrap();
        assert!(efu_s.starts_with("Filename,Size,Date Modified,Date Created,Attributes\n"));
        assert!(efu_s.contains(",42,"));

        let mut json = Vec::new();
        write_stdout(&mut json, &hits, false, false, true).unwrap();
        let json_s = String::from_utf8(json).unwrap();
        assert!(json_s.contains("\"size\":42"));
    }
}
