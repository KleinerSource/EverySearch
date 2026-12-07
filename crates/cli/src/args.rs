//! Argument parser for `es.exe`, aligned with Everything's `es` CLI flags.

use everysearch_engine::{SortColumn, SortOrder, SortSpec};

/// Parsed CLI options.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "CLI boolean flags")]
pub(crate) struct CliArgs {
    /// Query text (positional arguments joined by spaces).
    pub query: String,
    /// Max results to display (`-n`).
    pub limit: Option<usize>,
    /// Starting offset (`-o`).
    pub offset: usize,
    /// Print only the matched count (`-get-result-count`).
    pub count_only: bool,
    /// Case-sensitive (`-i`).
    pub case_sensitive: bool,
    /// Whole word (`-w`).
    pub whole_word: bool,
    /// Match full path (`-p`).
    pub match_path: bool,
    /// Regex mode (`-r`).
    pub regex: bool,
    /// Include hidden items (`-h` / `--hidden`).
    pub show_hidden: bool,
    /// Sort specification (`-s`, `-sort`).
    pub sort: SortSpec,
    /// Print size column (`-size`).
    pub show_size: bool,
    /// Print modified timestamp column (`-dm`).
    pub show_dm: bool,
    /// Emit JSON Lines (`--json`).
    pub json: bool,
    /// Export CSV path (`-export-csv <path>`).
    pub export_csv: Option<String>,
    /// Export EFU path (`-export-efu <path>`).
    pub export_efu: Option<String>,
    /// Force reading saved index file without IPC (`--offline`).
    pub force_offline: bool,
    /// Disallow offline fallback (`--no-offline`).
    pub no_offline: bool,
    /// Print help (`--help` / `-?`).
    pub help: bool,
    /// Print version (`-v` / `--version` / `-V`).
    pub version: bool,
}

/// Parses command-line arguments (excluding `argv[0]`).
pub(crate) fn parse_args<I, S>(args: I) -> Result<CliArgs, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = CliArgs::default();
    let mut terms: Vec<String> = Vec::new();
    let mut iter = args.into_iter().map(|s| s.as_ref().to_owned());

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--help" | "-?" => {
                out.help = true;
                return Ok(out);
            }
            "-v" | "-V" | "--version" => {
                out.version = true;
                return Ok(out);
            }
            "-n" | "--limit" => {
                let v = iter.next().ok_or("-n requires a count")?;
                out.limit = Some(v.parse().map_err(|_e| format!("invalid count: {v}"))?);
            }
            "-o" | "--offset" => {
                let v = iter.next().ok_or("-o requires an offset")?;
                out.offset = v.parse().map_err(|_e| format!("invalid offset: {v}"))?;
            }
            "-get-result-count" => out.count_only = true,
            "-i" | "-case" => out.case_sensitive = true,
            "-w" | "-ww" | "-whole-word" => out.whole_word = true,
            "-p" | "-match-path" => out.match_path = true,
            "-r" | "-regex" => out.regex = true,
            "-h" | "--hidden" => out.show_hidden = true,
            "-s" => {
                out.sort.column = SortColumn::Path;
                out.sort.order = SortOrder::Asc;
            }
            "-sort" => {
                let v = iter.next().ok_or("-sort requires a column")?;
                out.sort = parse_sort_spec(&v)?;
            }
            "-size" => out.show_size = true,
            "-dm" => out.show_dm = true,
            "--json" => out.json = true,
            "-export-csv" => {
                let p = iter.next().ok_or("-export-csv requires a file path")?;
                out.export_csv = Some(p);
            }
            "-export-efu" => {
                let p = iter.next().ok_or("-export-efu requires a file path")?;
                out.export_efu = Some(p);
            }
            "--offline" => out.force_offline = true,
            "--no-offline" => out.no_offline = true,
            _ => terms.push(arg),
        }
    }
    out.query = terms.join(" ");
    Ok(out)
}

fn parse_sort_spec(v: &str) -> Result<SortSpec, String> {
    let lower = v.to_ascii_lowercase();
    let (col_str, order) = if let Some(c) = lower.strip_suffix("-desc") {
        (c, SortOrder::Desc)
    } else if let Some(c) = lower.strip_suffix("-asc") {
        (c, SortOrder::Asc)
    } else if let Some(c) = lower.strip_suffix("-descending") {
        (c, SortOrder::Desc)
    } else if let Some(c) = lower.strip_suffix("-ascending") {
        (c, SortOrder::Asc)
    } else {
        (lower.as_str(), SortOrder::Asc)
    };
    let column = match col_str {
        "name" => SortColumn::Name,
        "path" => SortColumn::Path,
        "ext" | "extension" => SortColumn::Extension,
        "size" => SortColumn::Size,
        "dm" | "date-modified" | "datemodified" => SortColumn::DateModified,
        _ => return Err(format!("unknown sort column: {v}")),
    };
    Ok(SortSpec {
        column,
        order,
        dirs_first: true,
    })
}

/// Converts a [`SortColumn`] to its IPC wire name.
pub(crate) const fn sort_column_name(col: SortColumn) -> &'static str {
    match col {
        SortColumn::Name | SortColumn::Relevance => "name",
        SortColumn::Path => "path",
        SortColumn::Extension => "ext",
        SortColumn::Size => "size",
        SortColumn::DateModified => "dm",
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test assertions")]
mod tests {
    use super::*;

    #[test]
    fn parses_everything_cli_flags() {
        let a = parse_args([
            "-n",
            "25",
            "-o",
            "5",
            "-i",
            "-w",
            "-p",
            "-sort",
            "size-desc",
            "-size",
            "-dm",
            "ext:rs",
            "query",
        ])
        .unwrap();
        assert_eq!(a.limit, Some(25));
        assert_eq!(a.offset, 5);
        assert!(a.case_sensitive && a.whole_word && a.match_path);
        assert_eq!(a.sort.column, SortColumn::Size);
        assert_eq!(a.sort.order, SortOrder::Desc);
        assert!(a.show_size && a.show_dm);
        assert_eq!(a.query, "ext:rs query");
    }
}
