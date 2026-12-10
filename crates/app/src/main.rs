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
use everysearch_platform::windows::autostart::is_silent_flag;
use everysearch_platform::windows::ipc_pipe::send_request;

fn parse_launch_args<I, S>(args: I) -> (Option<String>, bool)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut start_hidden = false;
    let mut parts: Vec<String> = Vec::new();
    for raw in args {
        let s = raw.as_ref();
        if is_silent_flag(s) {
            start_hidden = true;
        } else {
            parts.push(s.to_owned());
        }
    }
    let query = parts.join(" ");
    let initial_query = (!query.trim().is_empty()).then_some(query);
    (initial_query, start_hidden)
}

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

    let (initial_query, start_hidden) = parse_launch_args(args.iter().skip(1));
    if start_hidden {
        if send_request(&IpcRequest::Status, Duration::from_millis(250)).is_ok() {
            return ExitCode::SUCCESS;
        }
    } else {
        let req = IpcRequest::Activate {
            query: initial_query.clone(),
            launcher: false,
        };
        if send_request(&req, Duration::from_millis(250)).is_ok() {
            return ExitCode::SUCCESS;
        }
    }

    everysearch_app::run(initial_query, start_hidden);
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::parse_launch_args;

    #[test]
    fn parses_silent_startup_flags_and_preserves_query() {
        assert_eq!(parse_launch_args(["--startup"]), (None, true));
        assert_eq!(parse_launch_args(["--minimized"]), (None, true));
        assert_eq!(parse_launch_args(["--silent"]), (None, true));
        assert_eq!(parse_launch_args(["--background"]), (None, true));
        assert_eq!(parse_launch_args(["report.pdf"]), (Some("report.pdf".to_owned()), false));
        assert_eq!(
            parse_launch_args(["--startup", "foo", "bar"]),
            (Some("foo bar".to_owned()), true)
        );
        assert_eq!(parse_launch_args::<[&str; 0], &str>([]), (None, false));
    }
}
