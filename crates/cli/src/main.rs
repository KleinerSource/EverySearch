//! `es.exe`: EverySearch command-line interface.

#![cfg_attr(
    test,
    expect(clippy::unwrap_used, reason = "test assertions")
)]

mod args;
mod export;

use std::collections::HashMap;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use args::{CliArgs, parse_args, sort_column_name};
use everysearch_engine::{
    AllSearchOpts, Clock, FilterStore, Index, OrPrecedence, ParsedQuery, QueryModifiers, SortOrder,
};
use everysearch_platform::ipc::{IpcHit, IpcRequest, IpcResponse};
use everysearch_platform::paths;
use everysearch_platform::windows::ipc_pipe::send_request;

const HELP: &str = "\
EverySearch CLI (es) - fast global file search

Usage: es [options] [query...]

Options:
  -n <count>             Limit number of results
  -o <offset>            Skip first <offset> results
  -get-result-count      Print only total matched count
  -i                     Case-sensitive search
  -w                     Whole-word matching
  -p                     Match full path
  -r                     Regular expression search
  -h, --hidden           Include hidden files and folders
  -s                     Sort by full path ascending
  -sort <col>[-asc|-desc]  Sort by name|path|ext|size|dm
  -size                  Show file sizes
  -dm                    Show date modified
  --json                 Output JSON Lines
  -export-csv <file>     Export results to CSV
  -export-efu <file>     Export results to Everything File List (.efu)
  --offline              Read saved index.bin directly without IPC
  --no-offline           Require running EverySearch app (fail if not running)
  -v, --version          Show version information
  --help, -?             Show this help
";

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&raw) {
        Ok(a) => a,
        Err(msg) => {
            let _ = writeln!(io::stderr(), "es: {msg}");
            return ExitCode::FAILURE;
        }
    };
    if args.help {
        let _ = io::stdout().write_all(HELP.as_bytes());
        return ExitCode::SUCCESS;
    }
    if args.version {
        let _ = writeln!(io::stdout(), "es {}", env!("EVERYSEARCH_VERSION"));
        return ExitCode::SUCCESS;
    }

    let (total, hits) = match execute(&args) {
        Ok(r) => r,
        Err(msg) => {
            let _ = writeln!(io::stderr(), "es: {msg}");
            return ExitCode::FAILURE;
        }
    };

    if args.count_only {
        let _ = writeln!(io::stdout(), "{total}");
        return ExitCode::SUCCESS;
    }

    if let Some(csv_path) = &args.export_csv
        && let Err(err) = write_file(csv_path, |w| export::write_csv(w, &hits))
    {
        let _ = writeln!(io::stderr(), "es: failed to write CSV: {err}");
        return ExitCode::FAILURE;
    }
    if let Some(efu_path) = &args.export_efu
        && let Err(err) = write_file(efu_path, |w| export::write_efu(w, &hits))
    {
        let _ = writeln!(io::stderr(), "es: failed to write EFU: {err}");
        return ExitCode::FAILURE;
    }
    if args.export_csv.is_none() && args.export_efu.is_none() {
        let stdout = io::stdout();
        let mut out = BufWriter::new(stdout.lock());
        if let Err(err) = export::write_stdout(&mut out, &hits, args.show_size, args.show_dm, args.json)
        {
            let _ = writeln!(io::stderr(), "es: write error: {err}");
            return ExitCode::FAILURE;
        }
        let _ = out.flush();
    }
    ExitCode::SUCCESS
}

fn write_file(path: &str, f: impl FnOnce(&mut BufWriter<std::fs::File>) -> io::Result<()>) -> io::Result<()> {
    let file = std::fs::File::create(path)?;
    let mut w = BufWriter::new(file);
    f(&mut w)?;
    w.flush()
}

fn execute(args: &CliArgs) -> Result<(usize, Vec<IpcHit>), String> {
    if !args.force_offline {
        let req = IpcRequest::Search {
            query: args.query.clone(),
            offset: args.offset,
            limit: if args.count_only { Some(0) } else { args.limit },
            sort: sort_column_name(args.sort.column).into(),
            desc: args.sort.order == SortOrder::Desc,
            case_sensitive: args.case_sensitive,
            whole_word: args.whole_word,
            match_path: args.match_path,
            regex: args.regex,
            show_hidden: args.show_hidden,
        };
        match send_request(&req, Duration::from_millis(800)) {
            Ok(IpcResponse::SearchResults { total, hits, .. }) => return Ok((total, hits)),
            Ok(IpcResponse::Error(msg)) => return Err(msg),
            Ok(_) => return Err("unexpected IPC response".into()),
            Err(_) if !args.no_offline => {}
            Err(err) => return Err(format!("EverySearch is not running: {err}")),
        }
    }

    search_offline(args)
}

fn search_offline(args: &CliArgs) -> Result<(usize, Vec<IpcHit>), String> {
    let cache_path = paths::index_cache_file()
        .ok_or_else(|| "cannot locate %LOCALAPPDATA%\\EverySearch\\index.bin".to_owned())?;
    if !cache_path.exists() {
        return Err(format!(
            "no saved index at {} (launch EverySearch once to build it)",
            cache_path.display()
        ));
    }
    search_index_file(&cache_path, args)
}

pub(crate) fn search_index_file(path: &Path, args: &CliArgs) -> Result<(usize, Vec<IpcHit>), String> {
    let index = Index::open(path)
        .map_err(|e| format!("cannot open saved index {}: {e}", path.display()))?;
    let macros: HashMap<String, String> = paths::filters_file()
        .map_or_else(HashMap::new, |p| FilterStore::load_or_default(&p).macro_map());
    let clock = Clock {
        now: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX)),
        utc_offset: 0,
    };
    let mods = QueryModifiers {
        case_sensitive: args.case_sensitive,
        match_path: args.match_path,
        whole_word: args.whole_word,
        regex: args.regex,
        ..QueryModifiers::default()
    };
    let parsed = ParsedQuery::parse(&args.query, clock, mods, OrPrecedence::OrTighter, &macros);
    let threads = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
    let res = index.search_all(
        &parsed,
        &AllSearchOpts {
            show_hidden: args.show_hidden,
            threads,
            sort: args.sort,
            within: None,
            overlay: None,
            cancel: None,
        },
    );
    let total = res.len();
    if args.count_only {
        return Ok((total, Vec::new()));
    }
    let end = args
        .limit
        .map_or(total, |n| args.offset.saturating_add(n).min(total));
    let start = args.offset.min(end);
    let mut hits = Vec::with_capacity(end - start);
    for row in start..end {
        if let Some(item) = res.resolve_row(Some(&index), row) {
            hits.push(IpcHit {
                path: item.path.to_string_lossy().into_owned(),
                name: item.name,
                is_dir: item.is_dir,
                size: item.size,
                modified_secs: item
                    .modified
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs()),
                attrs: u32::from(item.attrs),
            });
        }
    }
    Ok((total, hits))
}

#[cfg(test)]
mod tests {
    use super::*;
    use everysearch_engine::RealFs;
    use everysearch_engine::index::BuildProgress;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn offline_mmap_search_works() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("alpha.rs"), [b'a'; 10]).unwrap();
        std::fs::write(root.join("beta.rs"), [b'b'; 500]).unwrap();
        std::fs::write(root.join("notes.txt"), [b'n'; 20]).unwrap();

        let idx_path = dir.path().join("index.bin");
        let index = Index::build(
            &RealFs,
            &[root],
            2,
            &AtomicBool::new(false),
            &BuildProgress::default(),
            &|| {},
            false,
        );
        let mut f = std::fs::File::create(&idx_path).unwrap();
        index.write_to(&mut f).unwrap();
        drop(f);

        let args = parse_args(["-sort", "size-desc", "-n", "1", "ext:rs"]).unwrap();
        let (total, hits) = search_index_file(&idx_path, &args).unwrap();
        assert_eq!(total, 2);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "beta.rs");
    }
}
