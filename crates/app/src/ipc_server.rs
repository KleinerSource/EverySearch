//! Application IPC server handling single-instance activation and `es.exe` queries.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Instant, UNIX_EPOCH};

use everysearch_engine::{
    OrPrecedence, QueryModifiers, SortColumn, SortOrder, SortSpec,
};
use everysearch_platform::ipc::{IPC_PIPE_NAME, IpcHit, IpcRequest, IpcResponse};
use everysearch_platform::windows::ipc_pipe::IpcServer;

use crate::state::{AppState, UiEvent};

/// Starts the named-pipe IPC server backed by `state`.
pub(crate) fn start(state: &Arc<AppState>) -> IpcServer {
    let state = Arc::clone(state);
    IpcServer::start(
        IPC_PIPE_NAME,
        Arc::new(move |req| handle_request(&state, req)),
    )
}

fn handle_request(state: &AppState, req: IpcRequest) -> IpcResponse {
    match req {
        IpcRequest::Activate { query, launcher } => {
            if launcher {
                let _ = state.ui_tx.send(UiEvent::ToggleLauncher);
            } else if let Some(q) = query {
                let _ = state.ui_tx.send(UiEvent::ShowMainWithQuery(q));
            } else {
                let _ = state.ui_tx.send(UiEvent::ShowMain);
            }
            IpcResponse::Ack
        }
        IpcRequest::Status => {
            let status = state.index.status();
            IpcResponse::Status {
                count: status.count,
                scanning: status.scanning,
                live: status.live,
            }
        }
        IpcRequest::Rebuild => {
            state.index.rebuild();
            let _ = state.ui_tx.send(UiEvent::RebuildIndex);
            IpcResponse::Ack
        }
        IpcRequest::Quit => {
            let _ = state.ui_tx.send(UiEvent::Quit);
            IpcResponse::Ack
        }
        IpcRequest::Search {
            query,
            offset,
            limit,
            sort,
            desc,
            case_sensitive,
            whole_word,
            match_path,
            regex,
            show_hidden,
        } => handle_search(
            state,
            &query,
            offset,
            limit,
            &sort,
            desc,
            QueryModifiers {
                case_sensitive,
                whole_word,
                match_path,
                regex,
                ..QueryModifiers::default()
            },
            show_hidden,
        ),
    }
}

fn handle_search(
    state: &AppState,
    query: &str,
    offset: usize,
    limit: Option<usize>,
    sort: &str,
    desc: bool,
    mods: QueryModifiers,
    show_hidden: bool,
) -> IpcResponse {
    let started = Instant::now();
    let column = match sort.to_ascii_lowercase().as_str() {
        "path" => SortColumn::Path,
        "ext" => SortColumn::Extension,
        "size" => SortColumn::Size,
        "dm" => SortColumn::DateModified,
        _ => SortColumn::Name,
    };
    let order = if desc { SortOrder::Desc } else { SortOrder::Asc };
    let sort_spec = SortSpec {
        column,
        order,
        dirs_first: true,
    };
    let macros = state.filters.read().macro_map();
    let cancel = AtomicBool::new(false);
    let clock = AppState::clock_now();
    let Some(res) = state.index.search_all(
        query,
        clock,
        mods,
        OrPrecedence::OrTighter,
        &macros,
        sort_spec,
        show_hidden,
        &cancel,
    ) else {
        return IpcResponse::SearchResults {
            total: 0,
            elapsed_us: started.elapsed().as_micros() as u64,
            hits: Vec::new(),
        };
    };
    let total = res.len();
    let end = limit.map_or(total, |n| offset.saturating_add(n).min(total));
    let start = offset.min(end);
    let snap = state.index.snapshot_index();
    let mut hits = Vec::with_capacity(end - start);
    for row in start..end {
        if let Some(item) = res.resolve_row(snap.as_deref(), row) {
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
    IpcResponse::SearchResults {
        total,
        elapsed_us: started.elapsed().as_micros() as u64,
        hits,
    }
}
