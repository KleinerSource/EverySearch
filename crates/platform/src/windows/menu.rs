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
    BHID_SFUIObject, CMF_EXPLORE, CMF_EXTENDEDVERBS, CMF_NORMAL, CMINVOKECOMMANDINFOEX,
    IContextMenu, IShellFolder, IShellItemArray, SHBindToParent,
    SHCreateShellItemArrayFromIDLists, SHParseDisplayName,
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
    const MAX_MENU_ITEMS: usize = 256;

    struct PidlList(Vec<*mut ITEMIDLIST>);
    impl Drop for PidlList {
        fn drop(&mut self) {
            for &pidl in &self.0 {
                // SAFETY: each PIDL in `PidlList` was returned by `SHParseDisplayName`.
                unsafe { CoTaskMemFree(Some(pidl.cast_const().cast())) };
            }
        }
    }

    let first = paths.first()?;
    let first_parent = first.parent();
    let capped: Vec<&PathBuf> = paths.iter().take(MAX_MENU_ITEMS).collect();
    let same_parent = capped.iter().all(|p| p.parent() == first_parent);

    let mut full_pidls = PidlList(Vec::with_capacity(capped.len()));
    for p in &capped {
        let wp = wide(p.as_os_str());
        let mut pidl: *mut ITEMIDLIST = null_mut();
        // SAFETY: `wp` is NUL-terminated; `pidl` is stored in `full_pidls` and freed on drop.
        if unsafe { SHParseDisplayName(PCWSTR(wp.as_ptr()), None, &raw mut pidl, 0, None) }.is_ok()
            && !pidl.is_null()
        {
            full_pidls.0.push(pidl);
        }
    }
    let first_pidl = *full_pidls.0.first()?;

    let single_folder_menu = || -> Option<IContextMenu> {
        let mut child_pidl: *mut ITEMIDLIST = null_mut();
        // SAFETY: `first_pidl` is valid; `child_pidl` borrows its final segment.
        let folder: IShellFolder =
            unsafe { SHBindToParent(first_pidl.cast_const(), Some(&raw mut child_pidl)) }.ok()?;
        let mut rel_pidls = vec![child_pidl.cast_const()];
        for &pidl in full_pidls.0.iter().skip(1) {
            let mut rel: *mut ITEMIDLIST = null_mut();
            // SAFETY: `pidl` is a valid full ITEMIDLIST alive inside `full_pidls`.
            if unsafe { SHBindToParent::<IShellFolder>(pidl.cast_const(), Some(&raw mut rel)) }
                .is_ok()
                && !rel.is_null()
            {
                rel_pidls.push(rel.cast_const());
            }
        }
        // SAFETY: creates the IContextMenu interface for `rel_pidls` within `folder`.
        unsafe { folder.GetUIObjectOf(hwnd, &rel_pidls, None) }.ok()
    };

    let ctx: IContextMenu = if same_parent || full_pidls.0.len() <= 1 {
        single_folder_menu()?
    } else {
        let const_pidls: Vec<*const ITEMIDLIST> =
            full_pidls.0.iter().map(|p| p.cast_const()).collect();
        // SAFETY: `const_pidls` points to valid PIDLs kept alive inside `full_pidls`.
        let array_res: windows::core::Result<IShellItemArray> =
            unsafe { SHCreateShellItemArrayFromIDLists(&const_pidls) };
        let bound = array_res.ok().and_then(|arr| {
            // SAFETY: binds standard Shell UI context menu handler for the multi-folder item array.
            unsafe { arr.BindToHandler::<_, IContextMenu>(None, &BHID_SFUIObject) }.ok()
        });
        match bound {
            Some(menu_iface) => menu_iface,
            None => single_folder_menu()?,
        }
    };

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
