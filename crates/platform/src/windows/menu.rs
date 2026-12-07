//! Native Windows Shell `IContextMenu` popup host on a background STA thread.

use std::path::PathBuf;
use std::ptr::null_mut;

use everysearch_engine::wide;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    CMF_EXPLORE, CMF_EXTENDEDVERBS, CMF_NORMAL, CMINVOKECOMMANDINFOEX, IContextMenu,
    IShellFolder, SHBindToParent, SHParseDisplayName,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetCursorPos, RegisterClassW, SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenu, WINDOW_EX_STYLE, WINDOW_STYLE, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{PCSTR, PCWSTR, w};

const CMD_FIRST: u32 = 1;
const CMD_LAST: u32 = 0x7FFF;
const CMIC_MASK_UNICODE: u32 = 0x0000_4000;

/// Shows the native Windows Explorer right-click menu for `paths` at the cursor (or `(x, y)`).
/// Runs on a dedicated STA thread so the GPUI UI thread never blocks on shell extensions.
pub fn show_shell_context_menu(
    paths: Vec<PathBuf>,
    screen_pos: Option<(i32, i32)>,
    extended: bool,
) {
    if paths.is_empty() {
        return;
    }
    crate::spawn_thread("everysearch-shell-menu", move || {
        show_on_sta(&paths, screen_pos, extended);
    });
}

fn show_on_sta(paths: &[PathBuf], screen_pos: Option<(i32, i32)>, extended: bool) {
    // SAFETY: initializes STA COM for this menu thread.
    let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let _ = show_impl(paths, screen_pos, extended);
    if com_ok {
        // SAFETY: pairs with CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
}

fn show_impl(paths: &[PathBuf], screen_pos: Option<(i32, i32)>, extended: bool) -> Option<()> {
    // SAFETY: NULL returns current module.
    let instance = unsafe { GetModuleHandleW(None) }.ok()?;
    let cls = w!("EverySearchContextMenuHost");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(menu_wnd_proc),
        hInstance: instance.into(),
        lpszClassName: cls,
        ..Default::default()
    };
    // SAFETY: static class name and wnd_proc.
    let _ = unsafe { RegisterClassW(&raw const wc) };

    let pt = if let Some((x, y)) = screen_pos {
        POINT { x, y }
    } else {
        let mut p = POINT::default();
        // SAFETY: valid out point.
        let _ = unsafe { GetCursorPos(&raw mut p) };
        p
    };

    // SAFETY: tiny hidden popup window that owns TrackPopupMenu cleanly.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WINDOW_EX_STYLE(0),
            cls,
            w!("MenuHost"),
            WS_POPUP | WINDOW_STYLE(0),
            pt.x,
            pt.y,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
    }
    .ok()?;

    let res = run_menu_for_paths(hwnd, paths, pt, extended);

    // SAFETY: destroys the temporary menu host window.
    let _ = unsafe { DestroyWindow(hwnd) };
    res
}

fn run_menu_for_paths(
    hwnd: HWND,
    paths: &[PathBuf],
    pt: POINT,
    extended: bool,
) -> Option<()> {
    let first = paths.first()?;
    let w_first = wide(first.as_os_str());
    let mut full_pidls: Vec<*mut ITEMIDLIST> = Vec::with_capacity(paths.len());

    // Bind parent folder from the first item (typical when selecting in same folder, or single item).
    let mut first_pidl: *mut ITEMIDLIST = null_mut();
    // SAFETY: `w_first` is NUL-terminated.
    unsafe { SHParseDisplayName(PCWSTR(w_first.as_ptr()), None, &raw mut first_pidl, 0, None) }
        .ok()?;
    if first_pidl.is_null() {
        return None;
    }
    full_pidls.push(first_pidl);

    let mut child_pidl: *mut ITEMIDLIST = null_mut();
    // SAFETY: `first_pidl` is valid; `child_pidl` points inside `first_pidl`.
    let folder: IShellFolder =
        unsafe { SHBindToParent(first_pidl.cast_const(), Some(&raw mut child_pidl)) }.ok()?;

    let mut rel_pidls: Vec<*const ITEMIDLIST> = vec![child_pidl.cast_const()];

    // Additional items in the same parent folder.
    let first_parent = first.parent();
    for p in paths.iter().skip(1) {
        if p.parent() != first_parent {
            continue;
        }
        let wp = wide(p.as_os_str());
        let mut pidl: *mut ITEMIDLIST = null_mut();
        // SAFETY: `wp` is NUL-terminated.
        if unsafe { SHParseDisplayName(PCWSTR(wp.as_ptr()), None, &raw mut pidl, 0, None) }.is_ok()
            && !pidl.is_null()
        {
            let mut rel: *mut ITEMIDLIST = null_mut();
            // SAFETY: queries relative child pointer inside `pidl`.
            if unsafe { SHBindToParent::<IShellFolder>(pidl.cast_const(), Some(&raw mut rel)) }
                .is_ok()
            {
                rel_pidls.push(rel.cast_const());
            }
            full_pidls.push(pidl);
        }
    }

    // SAFETY: creates the IContextMenu interface for `rel_pidls`.
    let ctx: IContextMenu = unsafe { folder.GetUIObjectOf(hwnd, &rel_pidls, None) }.ok()?;

    // SAFETY: creates popup menu destroyed below.
    let menu = unsafe { CreatePopupMenu() }.ok()?;
    let mut flags = CMF_NORMAL | CMF_EXPLORE;
    if extended {
        flags |= CMF_EXTENDEDVERBS;
    }
    // SAFETY: `menu` and `ctx` are valid.
    let query_res = unsafe { ctx.QueryContextMenu(menu, 0, CMD_FIRST, CMD_LAST, flags) };
    if query_res.is_ok() {
        // SAFETY: ensures TrackPopupMenu dismisses properly when clicking outside.
        let _ = unsafe { SetForegroundWindow(hwnd) };
        // SAFETY: shows the context menu and returns chosen command id.
        let cmd = unsafe {
            TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                None,
                hwnd,
                None,
            )
        };
        let picked = cmd.0 as u32;
        if (CMD_FIRST..=CMD_LAST).contains(&picked) {
            let offset = (picked - CMD_FIRST) as usize;
            let info = CMINVOKECOMMANDINFOEX {
                cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
                fMask: CMIC_MASK_UNICODE,
                hwnd,
                lpVerb: PCSTR(offset as *const u8),
                lpVerbW: PCWSTR(offset as *const u16),
                nShow: 1, // SW_SHOWNORMAL
                ptInvoke: pt,
                ..Default::default()
            };
            // SAFETY: `info` has valid cbSize and points to command offset.
            let _ = unsafe { ctx.InvokeCommand((&raw const info).cast()) };
        }
    }

    // SAFETY: destroys popup menu.
    let _ = unsafe { DestroyMenu(menu) };
    for pidl in full_pidls {
        // SAFETY: each pidl was allocated by SHParseDisplayName.
        unsafe { CoTaskMemFree(Some(pidl.cast_const().cast())) };
    }
    Some(())
}

unsafe extern "system" fn menu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: default message processing.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
