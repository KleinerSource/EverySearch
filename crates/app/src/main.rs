//! Entry point for `everysearch.exe`.
//!
//! Dispatches `--indexd ...` to the elevated NTFS/ReFS MFT & USN service handler, handles
//! `--version`, `--quit`, and `--uninstall` lifecycle flags for Setup/updater, activates an
//! already-running EverySearch instance when invoked normally, or starts the desktop UI.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::Write as _;
use std::process::ExitCode;
use std::time::Duration;

use everysearch_platform::ipc::IpcRequest;
use everysearch_platform::windows::ipc_pipe::send_request;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "--indexd") {
        let forwarded: Vec<String> = args.into_iter().skip(2).collect();
        return everysearch_indexd::cli::run(forwarded, Some("--indexd"));
    }

    if args.iter().skip(1).any(|a| a == "--version" || a == "-V") {
        let _ = writeln!(std::io::stdout(), "EverySearch {}", everysearch_app::version_line());
        return ExitCode::SUCCESS;
    }

    if args.iter().skip(1).any(|a| a == "--quit") {
        everysearch_app::quit_running_instance();
        return ExitCode::SUCCESS;
    }

    if args.iter().skip(1).any(|a| a == "--uninstall") {
        let keep_settings = args.iter().skip(1).any(|a| a == "--keep-settings");
        everysearch_app::uninstall_cleanup(keep_settings);
        return ExitCode::SUCCESS;
    }

    let query = args.iter().skip(1).cloned().collect::<Vec<_>>().join(" ");
    let req = IpcRequest::Activate {
        query: (!query.trim().is_empty()).then_some(query.clone()),
        launcher: false,
    };
    if send_request(&req, Duration::from_millis(250)).is_ok() {
        return ExitCode::SUCCESS;
    }

    everysearch_app::run(if query.trim().is_empty() {
        None
    } else {
        Some(query)
    });
    ExitCode::SUCCESS
}
