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

use everysearch_platform::hotkey::{Chord, HotkeyStatus, HotkeyTarget};
use everysearch_platform::ipc::IpcRequest;
use everysearch_platform::paths;
use everysearch_platform::tray::TrayCommand;
use everysearch_platform::windows::hotkey::{HotkeyConfig, Registration, register};
use everysearch_platform::windows::ipc_pipe::send_request;
use everysearch_platform::windows::shell::launch_elevated_indexd;
use everysearch_platform::windows::tray::{install as install_tray, set_visible as set_tray_visible};
use everysearch_ui::theme::apply_mode;
use gpui::{
    App, AppContext as _, Bounds, DisplayId, QuitMode, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions, point, px,
    size,
};
use gpui_platform::application;

use crate::settings::SavedWindowPlacement;
use crate::state::{AppState, UiEvent};
use crate::windows::dialogs::ActiveDialog;
use crate::windows::main_window::MainWindow;
use crate::windows::quick_launcher::QuickLauncher;

const DEFAULT_MAIN_W: f32 = 1120.0;
const DEFAULT_MAIN_H: f32 = 720.0;
const MIN_MAIN_W: f32 = 640.0;
const MIN_MAIN_H: f32 = 420.0;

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
    let _ = everysearch_platform::windows::autostart::set_enabled(false);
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
pub fn run(initial_query: Option<String>, start_hidden: bool) {
    install_panic_logger();
    let _ = everysearch_platform::windows::autostart::ensure_silent_if_enabled();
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

            let (hk_tx, hk_rx) = flume::unbounded::<HotkeyTarget>();
            let mut hotkey_guard: Option<Registration> = None;
            apply_global_hotkeys(&state, &hk_tx, &mut hotkey_guard);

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

            let mut main_handle: Option<WindowHandle<MainWindow>> = if start_hidden {
                None
            } else {
                open_main_window(cx, &state, initial_query)
            };
            let mut launcher_handle: Option<WindowHandle<QuickLauncher>> = None;

            cx.spawn(async move |cx| {
                let _ipc_keepalive = ipc_guard;
                let mut hotkey_guard = hotkey_guard;
                while let Ok(first) = ui_rx.recv_async().await {
                    let batch =
                        coalesce_ui_events(first, std::iter::from_fn(|| ui_rx.try_recv().ok()));
                    let should_quit = cx.update(|cx| {
                        dispatch_ui_batch(
                            batch,
                            &state,
                            &hk_tx,
                            &mut hotkey_guard,
                            &mut main_handle,
                            &mut launcher_handle,
                            cx,
                        )
                    });
                    if should_quit {
                        drop(hotkey_guard.take());
                        break;
                    }
                }
            })
            .detach();
        });
}

fn parse_slot_chord(raw: &str) -> Result<Option<Chord>, HotkeyStatus> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let Some(chord) = Chord::parse(trimmed) else {
        return Err(HotkeyStatus::Invalid);
    };
    if !chord.is_safe_global() {
        return Err(HotkeyStatus::Invalid);
    }
    Ok(Some(chord))
}

fn apply_global_hotkeys(
    state: &Arc<AppState>,
    hk_tx: &flume::Sender<HotkeyTarget>,
    guard: &mut Option<Registration>,
) {
    // Drop existing Registrations first so Windows finishes UnregisterHotKey before rebinding.
    *guard = None;
    let settings = state.settings.read().clone();
    let main_parsed = parse_slot_chord(&settings.main_hotkey);
    let mut launcher_parsed = parse_slot_chord(&settings.launcher_hotkey);
    if let (Ok(Some(m)), Ok(Some(l))) = (&main_parsed, &launcher_parsed)
        && m.canonical() == l.canonical()
    {
        launcher_parsed = Err(HotkeyStatus::Conflict);
    }

    let outcome = register(
        HotkeyConfig {
            main_window: main_parsed.as_ref().ok().and_then(Option::as_ref),
            quick_launcher: launcher_parsed.as_ref().ok().and_then(Option::as_ref),
        },
        hk_tx.clone(),
    );
    *guard = outcome.registration;
    let main_st = match main_parsed {
        Err(st) => st,
        Ok(_) => outcome.main,
    };
    let launcher_st = match launcher_parsed {
        Err(st) => st,
        Ok(_) => outcome.quick_launcher,
    };
    if matches!(
        (&main_st, &launcher_st),
        (HotkeyStatus::Conflict | HotkeyStatus::Failed(_), _)
            | (_, HotkeyStatus::Conflict | HotkeyStatus::Failed(_))
    ) {
        log::warn!("global hotkey registration status: main={main_st:?}, launcher={launcher_st:?}");
    }
    state.set_hotkey_status(main_st, launcher_st);
}

fn dispatch_ui_batch(
    batch: Vec<UiEvent>,
    state: &Arc<AppState>,
    hk_tx: &flume::Sender<HotkeyTarget>,
    hotkey_guard: &mut Option<Registration>,
    main_handle: &mut Option<WindowHandle<MainWindow>>,
    launcher_handle: &mut Option<WindowHandle<QuickLauncher>>,
    cx: &mut App,
) -> bool {
    let mut should_quit = false;
    for ev in batch {
        if ev == UiEvent::Quit {
            should_quit = true;
        }
        match ev {
            UiEvent::HotkeysChanged => {
                apply_global_hotkeys(state, hk_tx, hotkey_guard);
                if let Some(h) = main_handle
                    && h.update(cx, |_, _, cx| cx.notify()).is_err()
                {
                    *main_handle = None;
                }
            }
            UiEvent::SetHotkeysSuspended(true) => {
                *hotkey_guard = None;
            }
            UiEvent::SetHotkeysSuspended(false) => {
                apply_global_hotkeys(state, hk_tx, hotkey_guard);
                if let Some(h) = main_handle
                    && h.update(cx, |_, _, cx| cx.notify()).is_err()
                {
                    *main_handle = None;
                }
            }
            other => handle_ui_event(other, state, main_handle, launcher_handle, cx),
        }
    }
    should_quit
}

fn coalesce_ui_events(
    first: UiEvent,
    drained: impl IntoIterator<Item = UiEvent>,
) -> Vec<UiEvent> {
    let mut seen_mask: u8 = 0;
    let mut out = Vec::new();
    for ev in std::iter::once(first).chain(drained) {
        let bit = match ev {
            UiEvent::IndexChanged => 1 << 0,
            UiEvent::IconReady => 1 << 1,
            UiEvent::PreviewReady => 1 << 2,
            UiEvent::DirSizesReady => 1 << 3,
            UiEvent::UpdateChanged => 1 << 4,
            UiEvent::DrivesChanged => 1 << 5,
            _ => 0,
        };
        if bit != 0 {
            if seen_mask & bit != 0 {
                continue;
            }
            seen_mask |= bit;
        }
        out.push(ev);
    }
    out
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
            if let Some(h) = main_handle
                && h.update(cx, |win, window, cx| win.on_index_changed(window, cx))
                    .is_err()
            {
                *main_handle = None;
            }
            if let Some(h) = launcher_handle
                && h.update(cx, |win, _, cx| win.on_index_changed(cx)).is_err()
            {
                *launcher_handle = None;
            }
        }
        UiEvent::IconReady
        | UiEvent::PreviewReady
        | UiEvent::DirSizesReady
        | UiEvent::UpdateChanged
        | UiEvent::DrivesChanged => {
            if let Some(h) = main_handle
                && h.update(cx, |_, _, cx| cx.notify()).is_err()
            {
                *main_handle = None;
            }
            if let Some(h) = launcher_handle
                && h.update(cx, |_, _, cx| cx.notify()).is_err()
            {
                *launcher_handle = None;
            }
        }
        UiEvent::LanguageChanged => {
            if let Some(h) = main_handle
                && h.update(cx, |_, _, cx| cx.notify()).is_err()
            {
                *main_handle = None;
            }
            if let Some(h) = launcher_handle
                && h.update(cx, |win, _, cx| win.sync_language(cx)).is_err()
            {
                *launcher_handle = None;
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
        UiEvent::CloseLauncher => {
            if let Some(h) = launcher_handle.take() {
                let _ = h.update(cx, |_, win, _| win.remove_window());
            }
        }
        UiEvent::RebuildIndex => {
            state.rebuild_all();
            if let Some(h) = main_handle {
                let _ = h.update(cx, |_, _, cx| cx.notify());
            }
        }
        UiEvent::HotkeysChanged | UiEvent::SetHotkeysSuspended(_) => {}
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

fn resolve_window_placement<Id: Copy>(
    saved: Option<SavedWindowPlacement>,
    screens: &[(Id, Bounds<gpui::Pixels>)],
    primary_visible: Option<Bounds<gpui::Pixels>>,
) -> Option<(WindowBounds, Option<Id>)> {
    let p = saved.filter(|s| s.is_valid())?;
    let rect = Bounds::new(
        point(px(p.x), px(p.y)),
        size(px(p.width.max(MIN_MAIN_W)), px(p.height.max(MIN_MAIN_H))),
    );
    let display_id = screens
        .iter()
        .filter_map(|(id, screen)| {
            let overlap = screen.intersect(&rect);
            (overlap.size.width >= px(200.0) && overlap.size.height >= px(100.0))
                .then(|| (*id, f32::from(overlap.size.width) * f32::from(overlap.size.height)))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(id, _)| id);

    let wrap = |b: Bounds<gpui::Pixels>| {
        if p.maximized {
            WindowBounds::Maximized(b)
        } else {
            WindowBounds::Windowed(b)
        }
    };

    if let Some(id) = display_id {
        return Some((wrap(rect), Some(id)));
    }
    let primary = primary_visible?;
    let fitted = size(
        rect.size.width.min(primary.size.width),
        rect.size.height.min(primary.size.height),
    );
    let centered = Bounds::new(
        point(
            primary.origin.x + (primary.size.width - fitted.width) / 2.0,
            primary.origin.y + (primary.size.height - fitted.height) / 2.0,
        ),
        fitted,
    );
    Some((wrap(centered), None))
}

fn open_main_window(
    cx: &mut App,
    state: &Arc<AppState>,
    initial_query: Option<String>,
) -> Option<WindowHandle<MainWindow>> {
    let state_for_view = Arc::clone(state);
    let state_for_close = Arc::clone(state);
    let saved = state.settings.read().main_window;
    let screens: Vec<(DisplayId, Bounds<gpui::Pixels>)> =
        cx.displays().iter().map(|d| (d.id(), d.bounds())).collect();
    let primary_visible = cx.primary_display().map(|d| d.visible_bounds());
    let (window_bounds, display_id) =
        resolve_window_placement(saved, &screens, primary_visible).unwrap_or_else(|| {
            (
                WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(DEFAULT_MAIN_W), px(DEFAULT_MAIN_H)),
                    cx,
                )),
                None,
            )
        });
    cx.open_window(
        WindowOptions {
            window_bounds: Some(window_bounds),
            display_id,
            titlebar: Some(TitlebarOptions {
                title: Some("EverySearch".into()),
                ..Default::default()
            }),
            window_min_size: Some(size(px(MIN_MAIN_W), px(MIN_MAIN_H))),
            window_background: WindowBackgroundAppearance::Opaque,
            focus: true,
            ..Default::default()
        },
        move |window, cx| {
            let entity = cx.new(|cx| MainWindow::new(state_for_view, initial_query, window, cx));
            cx.observe_release(&entity, move |_, _| {
                state_for_close.save_settings_snapshot();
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
            window.activate_window();
            entity.update(cx, |ql, cx| ql.focus_input(window, cx));
            entity
        },
    )
    .ok()
}

fn install_panic_logger() {
    use std::io::Write as _;

    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let cur = std::thread::current();
            let thread_name = cur.name().unwrap_or("unnamed");
            let loc = info
                .location()
                .map_or_else(|| "unknown".to_owned(), |l| format!("{}:{}", l.file(), l.line()));
            let payload = info
                .payload()
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
                .unwrap_or("<non-string panic payload>");
            if let Some(dir) = paths::local_dir() {
                let _ = std::fs::create_dir_all(&dir);
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(dir.join("crash.log"))
                {
                    let _ = writeln!(
                        file,
                        "[{secs}] v{} thread={thread_name} at={loc}: {payload}",
                        build_info::VERSION
                    );
                }
            }
            prev(info);
        }));
    });
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, WindowBounds, point, px, size};

    use super::resolve_window_placement;
    use crate::settings::SavedWindowPlacement;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<gpui::Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn restores_windowed_and_maximized_placement_on_matching_monitor() {
        let screens = [(1u32, rect(0.0, 0.0, 1920.0, 1080.0)), (2u32, rect(1920.0, 0.0, 2560.0, 1440.0))];
        let saved = SavedWindowPlacement {
            x: 2050.0,
            y: 120.0,
            width: 1280.0,
            height: 800.0,
            maximized: true,
        };
        let resolved = resolve_window_placement(Some(saved), &screens, Some(rect(0.0, 0.0, 1920.0, 1040.0)));
        assert_eq!(
            resolved,
            Some((WindowBounds::Maximized(rect(2050.0, 120.0, 1280.0, 800.0)), Some(2)))
        );
    }

    #[test]
    fn recenters_and_preserves_size_when_saved_monitor_disconnected() {
        let primary = rect(0.0, 0.0, 1920.0, 1040.0);
        let screens = [(1u32, rect(0.0, 0.0, 1920.0, 1080.0))];
        let saved = SavedWindowPlacement {
            x: 2400.0,
            y: 160.0,
            width: 1300.0,
            height: 820.0,
            maximized: false,
        };
        let resolved = resolve_window_placement(Some(saved), &screens, Some(primary));
        assert_eq!(
            resolved,
            Some((WindowBounds::Windowed(rect(310.0, 110.0, 1300.0, 820.0)), None))
        );
    }

    #[test]
    fn rejects_invalid_or_degenerate_saved_window_placement() {
        let screens = [(1u32, rect(0.0, 0.0, 1920.0, 1080.0))];
        let tiny = SavedWindowPlacement {
            x: 100.0,
            y: 100.0,
            width: 120.0,
            height: 80.0,
            maximized: false,
        };
        let nan = SavedWindowPlacement {
            x: f32::NAN,
            y: 100.0,
            width: 1000.0,
            height: 700.0,
            maximized: false,
        };
        assert_eq!(resolve_window_placement(Some(tiny), &screens, Some(screens[0].1)), None);
        assert_eq!(resolve_window_placement(Some(nan), &screens, Some(screens[0].1)), None);
    }

    #[test]
    fn coalesce_ui_events_deduplicates_burst_updates_and_preserves_control_order() {
        use crate::state::UiEvent;

        let out = super::coalesce_ui_events(
            UiEvent::IndexChanged,
            [
                UiEvent::IndexChanged,
                UiEvent::IconReady,
                UiEvent::ShowMainWithQuery("foo".to_owned()),
                UiEvent::IndexChanged,
                UiEvent::IconReady,
                UiEvent::DirSizesReady,
                UiEvent::DirSizesReady,
                UiEvent::ShowMainWithQuery("bar".to_owned()),
                UiEvent::Quit,
            ],
        );
        assert_eq!(
            out,
            vec![
                UiEvent::IndexChanged,
                UiEvent::IconReady,
                UiEvent::ShowMainWithQuery("foo".to_owned()),
                UiEvent::DirSizesReady,
                UiEvent::ShowMainWithQuery("bar".to_owned()),
                UiEvent::Quit,
            ]
        );
    }
}
