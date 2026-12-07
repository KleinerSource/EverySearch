//! Desktop entry module for EverySearch: bootstraps GPUI, shared [`state::AppState`], IPC pipe,
//! notification-area tray icon, dual global hotkeys, Classic Main Window, and Quick Launcher.

mod build_info;
mod i18n;
mod ipc_server;
mod settings;
mod state;
mod update;
mod windows;

use std::sync::Arc;
use std::time::{Duration, Instant};

use everysearch_platform::hotkey::{Chord, HotkeyTarget};
use everysearch_platform::ipc::IpcRequest;
use everysearch_platform::paths;
use everysearch_platform::tray::TrayCommand;
use everysearch_platform::windows::hotkey::{HotkeyConfig, register};
use everysearch_platform::windows::ipc_pipe::send_request;
use everysearch_platform::windows::shell::launch_elevated_indexd;
use everysearch_platform::windows::tray::{install as install_tray, set_visible as set_tray_visible};
use everysearch_ui::theme::apply_mode;
use gpui::{
    App, AppContext as _, Bounds, QuitMode, TitlebarOptions, WindowBackgroundAppearance,
    WindowBounds, WindowHandle, WindowKind, WindowOptions, px, size,
};
use gpui_platform::application;

use crate::state::{AppState, UiEvent};
use crate::windows::dialogs::ActiveDialog;
use crate::windows::main_window::MainWindow;
use crate::windows::quick_launcher::QuickLauncher;

/// Returns the formatted build version string (`vX.Y.Z · channel · commit`).
pub fn version_line() -> String {
    build_info::describe()
}

/// Asks any running EverySearch desktop instance to quit cleanly and waits up to 5 seconds.
pub fn quit_running_instance() {
    if send_request(&IpcRequest::Quit, Duration::from_millis(300)).is_err() {
        return;
    }
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        if send_request(&IpcRequest::Status, Duration::from_millis(120)).is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Cleans up local cache, optional roaming config, and installed `EverySearchIndex` service.
pub fn uninstall_cleanup(keep_settings: bool) {
    quit_running_instance();
    if everysearch_indexd::client::installed() {
        let _ = launch_elevated_indexd("uninstall");
    }
    if let Some(local) = paths::local_dir() {
        let _ = std::fs::remove_dir_all(local);
    }
    if !keep_settings && let Some(roaming) = paths::roaming_dir() {
        let _ = std::fs::remove_dir_all(roaming);
    }
}

/// Starts the EverySearch desktop application.
pub fn run(initial_query: Option<String>) {
    application()
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx: &mut App| {
            everysearch_ui::init(cx);
            windows::main_window::bind_keys(cx);
            windows::quick_launcher::bind_keys(cx);

            let (ui_tx, ui_rx) = flume::unbounded::<UiEvent>();
            let state = AppState::new(ui_tx.clone());

            let initial_settings = state.settings.read().clone();
            apply_mode(initial_settings.theme, false);
            i18n::apply_language(initial_settings.language);

            let ipc_guard = ipc_server::start(&state);

            if let Some(tray_rx) = install_tray() {
                set_tray_visible(true);
                let tx = ui_tx.clone();
                let _ = std::thread::Builder::new()
                    .name("everysearch-tray-bridge".into())
                    .spawn(move || {
                        while let Ok(cmd) = tray_rx.recv() {
                            let ev = match cmd {
                                TrayCommand::OpenMain => UiEvent::ShowMain,
                                TrayCommand::OpenLauncher => UiEvent::ToggleLauncher,
                                TrayCommand::RebuildIndex => UiEvent::RebuildIndex,
                                TrayCommand::OpenSettings => UiEvent::OpenSettings,
                                TrayCommand::Quit => UiEvent::Quit,
                            };
                            if tx.send(ev).is_err() {
                                break;
                            }
                        }
                    });
            }

            let main_chord = Chord::parse(&initial_settings.main_hotkey);
            let launcher_chord = Chord::parse(&initial_settings.launcher_hotkey);
            let (hk_tx, hk_rx) = flume::unbounded::<HotkeyTarget>();
            let hotkey_guard = register(
                HotkeyConfig {
                    main_window: main_chord.as_ref(),
                    quick_launcher: launcher_chord.as_ref(),
                },
                hk_tx,
            )
            .map_err(|err| {
                log::warn!("global hotkey registration partial/failed: {err}");
                err
            })
            .ok();

            {
                let tx = ui_tx;
                let _ = std::thread::Builder::new()
                    .name("everysearch-hotkey-bridge".into())
                    .spawn(move || {
                        while let Ok(target) = hk_rx.recv() {
                            let ev = match target {
                                HotkeyTarget::MainWindow => UiEvent::ToggleMain,
                                HotkeyTarget::QuickLauncher => UiEvent::ToggleLauncher,
                            };
                            if tx.send(ev).is_err() {
                                break;
                            }
                        }
                    });
            }

            let mut main_handle: Option<WindowHandle<MainWindow>> =
                open_main_window(cx, &state, initial_query);
            let mut launcher_handle: Option<WindowHandle<QuickLauncher>> = None;

            cx.spawn(async move |cx| {
                let _ipc_keepalive = ipc_guard;
                let _hk_keepalive = hotkey_guard;
                while let Ok(ev) = ui_rx.recv_async().await {
                    let should_quit = ev == UiEvent::Quit;
                    cx.update(|cx| {
                        handle_ui_event(
                            ev,
                            &state,
                            &mut main_handle,
                            &mut launcher_handle,
                            cx,
                        );
                    });
                    if should_quit {
                        break;
                    }
                }
            })
            .detach();
        });
}

fn handle_ui_event(
    ev: UiEvent,
    state: &Arc<AppState>,
    main_handle: &mut Option<WindowHandle<MainWindow>>,
    launcher_handle: &mut Option<WindowHandle<QuickLauncher>>,
    cx: &mut App,
) {
    match ev {
        UiEvent::IndexChanged => {
            if let Some(h) = main_handle {
                let _ = h.update(cx, |win, _, cx| win.refresh_search(cx));
            }
            if let Some(h) = launcher_handle {
                let _ = h.update(cx, |win, _, cx| win.run_query(cx));
            }
        }
        UiEvent::IconReady
        | UiEvent::PreviewReady
        | UiEvent::DirSizesReady
        | UiEvent::UpdateChanged
        | UiEvent::DrivesChanged => {
            if let Some(h) = main_handle {
                let _ = h.update(cx, |_, _, cx| cx.notify());
            }
            if let Some(h) = launcher_handle {
                let _ = h.update(cx, |_, _, cx| cx.notify());
            }
        }
        UiEvent::LanguageChanged => {
            if let Some(h) = main_handle {
                let _ = h.update(cx, |_, _, cx| cx.notify());
            }
            if let Some(h) = launcher_handle {
                let _ = h.update(cx, |win, _, cx| win.sync_language(cx));
            }
        }
        UiEvent::ShowMain | UiEvent::ToggleMain => {
            ensure_main_window(main_handle, state, None, false, cx);
        }
        UiEvent::ShowMainWithQuery(q) => {
            ensure_main_window(main_handle, state, Some(q), false, cx);
        }
        UiEvent::OpenSettings => {
            ensure_main_window(main_handle, state, None, true, cx);
        }
        UiEvent::ToggleLauncher => {
            if let Some(h) = launcher_handle.take()
                && h.update(cx, |_, win, _| win.remove_window()).is_ok()
            {
                return;
            }
            *launcher_handle = open_launcher_window(cx, state);
        }
        UiEvent::RebuildIndex => {
            state.rebuild_all();
            if let Some(h) = main_handle {
                let _ = h.update(cx, |_, _, cx| cx.notify());
            }
        }
        UiEvent::Quit => {
            set_tray_visible(false);
            cx.quit();
        }
    }
}

fn ensure_main_window(
    main_handle: &mut Option<WindowHandle<MainWindow>>,
    state: &Arc<AppState>,
    query: Option<String>,
    open_settings: bool,
    cx: &mut App,
) {
    if let Some(h) = main_handle
        && h.update(cx, |view, win, cx| {
            win.activate_window();
            if let Some(q) = &query {
                view.set_query(q, win, cx);
            } else {
                view.focus_search(win, cx);
            }
            if open_settings {
                view.active_dialog = ActiveDialog::Settings;
            }
            cx.notify();
        })
        .is_ok()
    {
        return;
    }
    *main_handle = open_main_window(cx, state, query);
    if open_settings && let Some(h) = main_handle {
        let _ = h.update(cx, |view, _, cx| {
            view.active_dialog = ActiveDialog::Settings;
            cx.notify();
        });
    }
}

fn open_main_window(
    cx: &mut App,
    state: &Arc<AppState>,
    initial_query: Option<String>,
) -> Option<WindowHandle<MainWindow>> {
    let state_for_view = Arc::clone(state);
    let state_for_close = Arc::clone(state);
    let bounds = Bounds::centered(None, size(px(1120.0), px(720.0)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("EverySearch".into()),
                ..Default::default()
            }),
            window_min_size: Some(size(px(640.0), px(420.0))),
            window_background: WindowBackgroundAppearance::Opaque,
            focus: true,
            ..Default::default()
        },
        move |window, cx| {
            let entity = cx.new(|cx| MainWindow::new(state_for_view, initial_query, window, cx));
            cx.observe_release(&entity, move |_, _| {
                if !state_for_close.settings.read().minimize_to_tray {
                    let _ = state_for_close.ui_tx.send(UiEvent::Quit);
                }
            })
            .detach();
            entity
        },
    )
    .ok()
}

fn open_launcher_window(
    cx: &mut App,
    state: &Arc<AppState>,
) -> Option<WindowHandle<QuickLauncher>> {
    let state = Arc::clone(state);
    let mut bounds = Bounds::centered(None, size(px(680.0), px(440.0)), cx);
    bounds.origin.y = (bounds.origin.y - px(90.0)).max(px(48.0));
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            kind: WindowKind::PopUp,
            titlebar: None,
            is_movable: false,
            is_resizable: false,
            window_background: WindowBackgroundAppearance::Blurred,
            focus: true,
            ..Default::default()
        },
        move |window, cx| {
            let entity = cx.new(|cx| QuickLauncher::new(state, window, cx));
            entity.update(cx, |ql, cx| ql.focus_input(window, cx));
            entity
        },
    )
    .ok()
}
