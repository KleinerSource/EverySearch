//! Notification area icon (resident tray mode) with TaskbarCreated recovery.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};

use everysearch_engine::wide;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetCursorPos, GetSystemMetrics, HICON, HWND_MESSAGE, IDI_APPLICATION, IMAGE_ICON,
    LR_DEFAULTCOLOR, LoadIconW, LoadImageW, MF_SEPARATOR, MF_STRING, RegisterClassW,
    RegisterWindowMessageW, SM_CXSMICON, SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenu, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_LBUTTONUP,
    WM_RBUTTONUP, WNDCLASSW,
};
use windows::core::{PCWSTR, w};

use crate::tray::{TrayCommand, TrayLabels};

const WM_TRAY: u32 = WM_APP + 1;
const ICON_ID: u32 = 1;
const MENU_OPEN_MAIN: usize = 1;
const MENU_OPEN_LAUNCHER: usize = 2;
const MENU_REBUILD: usize = 3;
const MENU_SETTINGS: usize = 4;
const MENU_QUIT: usize = 5;

static COMMANDS: OnceLock<flume::Sender<TrayCommand>> = OnceLock::new();
static LABELS: OnceLock<parking_lot::RwLock<TrayLabels>> = OnceLock::new();
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

/// Updates the localized strings shown in the tray icon context menu.
pub fn set_labels(labels: TrayLabels) {
    let lock = LABELS.get_or_init(|| parking_lot::RwLock::new(TrayLabels::default()));
    *lock.write() = labels;
}

fn current_labels() -> TrayLabels {
    LABELS
        .get_or_init(|| parking_lot::RwLock::new(TrayLabels::default()))
        .read()
        .clone()
}

/// Initializes the tray command channel once on the UI thread.
pub fn install() -> Option<flume::Receiver<TrayCommand>> {
    let (tx, rx) = flume::unbounded();
    COMMANDS.set(tx).ok()?;
    Some(rx)
}

/// Shows or hides the tray icon. Must be called on the UI thread.
pub fn set_visible(visible: bool) -> bool {
    let shown = WINDOW.load(Ordering::Relaxed) != 0;
    if visible == shown {
        return true;
    }
    if visible {
        create_tray_window()
    } else {
        remove_tray_window();
        true
    }
}

fn create_tray_window() -> bool {
    // SAFETY: NULL returns this executable's HMODULE.
    let instance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
    let class_name = w!("EverySearchTrayWindow");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: instance.into(),
        lpszClassName: class_name,
        ..Default::default()
    };
    // SAFETY: static class name and wnd_proc live for the whole process.
    let _ = unsafe { RegisterClassW(&raw const wc) };

    // SAFETY: registers standard TaskbarCreated message string.
    let tb_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    TASKBAR_CREATED.store(tb_msg, Ordering::Relaxed);

    // SAFETY: message-only window owned by the UI thread.
    let Ok(hwnd) = (unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("EverySearch Tray"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance.into()),
            None,
        )
    }) else {
        return false;
    };
    WINDOW.store(hwnd.0 as isize, Ordering::Relaxed);
    add_icon(hwnd)
}

fn remove_tray_window() {
    let raw = WINDOW.swap(0, Ordering::Relaxed);
    if raw != 0 {
        let hwnd = HWND(raw as *mut std::ffi::c_void);
        let mut nid = icon_data(hwnd);
        // SAFETY: deletes the notification icon registered for hwnd.
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &raw mut nid) };
        // SAFETY: hwnd was created by create_tray_window on this thread.
        let _ = unsafe { DestroyWindow(hwnd) };
    }
}

fn add_icon(hwnd: HWND) -> bool {
    let mut nid = icon_data(hwnd);
    // SAFETY: adds the tray icon for hwnd.
    unsafe { Shell_NotifyIconW(NIM_ADD, &raw mut nid) }.as_bool()
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON_ID,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: load_tray_icon(),
        ..Default::default()
    };
    let tip = wide("EverySearch");
    let copy_len = tip.len().min(nid.szTip.len());
    nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);
    nid
}

fn load_tray_icon() -> HICON {
    // SAFETY: NULL returns current exe module.
    if let Ok(module) = unsafe { GetModuleHandleW(None) } {
        // SAFETY: SM_CXSMICON is a standard metric constant.
        let px = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
        // SAFETY: attempts to load icon resource ID 1 from the exe; falls back below.
        if let Ok(handle) = unsafe {
            LoadImageW(
                Some(module.into()),
                PCWSTR(std::ptr::without_provenance::<u16>(1)),
                IMAGE_ICON,
                px,
                px,
                LR_DEFAULTCOLOR,
            )
        } {
            return HICON(handle.0);
        }
    }
    // SAFETY: standard system default application icon fallback.
    unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default()
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_TRAY {
        let ev = lparam.0 as u32;
        if ev == WM_LBUTTONUP {
            send(TrayCommand::OpenMain);
        } else if ev == WM_RBUTTONUP {
            show_menu(hwnd);
        }
        return LRESULT(0);
    }
    let tb = TASKBAR_CREATED.load(Ordering::Relaxed);
    if tb != 0 && msg == tb {
        let _ = add_icon(hwnd);
        return LRESULT(0);
    }
    // SAFETY: forwards unhandled messages to DefWindowProcW.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn send(cmd: TrayCommand) {
    if let Some(tx) = COMMANDS.get() {
        let _ = tx.send(cmd);
    }
}

fn show_menu(hwnd: HWND) {
    // SAFETY: creates a popup menu destroyed below.
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
        return;
    };
    let add = |id: usize, label: &str| {
        let w = wide(label);
        // SAFETY: menu is valid and w is NUL-terminated.
        let _ = unsafe { AppendMenuW(menu, MF_STRING, id, PCWSTR(w.as_ptr())) };
    };
    let labels = current_labels();
    add(MENU_OPEN_MAIN, &labels.open_main);
    add(MENU_OPEN_LAUNCHER, &labels.open_launcher);
    // SAFETY: appends separator to valid menu.
    let _ = unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()) };
    add(MENU_REBUILD, &labels.rebuild_index);
    add(MENU_SETTINGS, &labels.settings);
    // SAFETY: appends separator to valid menu.
    let _ = unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()) };
    add(MENU_QUIT, &labels.quit);

    let mut pt = POINT::default();
    // SAFETY: valid out pointer.
    let _ = unsafe { GetCursorPos(&raw mut pt) };
    // SAFETY: required by TrackPopupMenu so menu dismisses cleanly on outside click.
    let _ = unsafe { SetForegroundWindow(hwnd) };
    // SAFETY: menu is valid and owned by this thread.
    let picked = unsafe {
        TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            None,
            hwnd,
            None,
        )
    };
    // SAFETY: menu is destroyed immediately after TrackPopupMenu returns.
    let _ = unsafe { DestroyMenu(menu) };

    match picked.0 as usize {
        MENU_OPEN_MAIN => send(TrayCommand::OpenMain),
        MENU_OPEN_LAUNCHER => send(TrayCommand::OpenLauncher),
        MENU_REBUILD => send(TrayCommand::RebuildIndex),
        MENU_SETTINGS => send(TrayCommand::OpenSettings),
        MENU_QUIT => send(TrayCommand::Quit),
        _ => {}
    }
}
