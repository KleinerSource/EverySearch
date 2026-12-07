//! Windows Shell file actions: Open, Open With, Run as Admin, Reveal, Properties, Recycle/Delete.

use std::path::{Path, PathBuf};

use everysearch_engine::wide;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOS_FORCEFILESYSTEM,
    FOS_NOCHANGEDIR, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, ILFree, OPENASINFO,
    SHFileOperationW, SHFILEOPSTRUCTW, SHOpenFolderAndSelectItems, SHOpenWithDialog,
    SHParseDisplayName, SHOP_FILEPATH, SHObjectProperties, SIGDN_FILESYSPATH, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PCWSTR, w};

/// Opens a file or folder with the default Windows verb (`open`).
pub fn open_item(path: &Path) -> bool {
    shell_verb(path, "open")
}

/// Runs an executable or script as administrator (`runas` UAC prompt).
pub fn run_as_admin(path: &Path) -> bool {
    shell_verb(path, "runas")
}

fn shell_verb(path: &Path, verb: &str) -> bool {
    let w_path = wide(path.as_os_str());
    let w_verb = wide(verb);
    let w_dir = path.parent().map(|p| wide(p.as_os_str()));
    // SAFETY: all wide strings are NUL-terminated and live for the duration of the call.
    let h = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(w_verb.as_ptr()),
            PCWSTR(w_path.as_ptr()),
            PCWSTR::null(),
            w_dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
            SW_SHOWNORMAL,
        )
    };
    h.0 as isize > 32
}

/// Opens a terminal (`pwsh` / `cmd`) in `dir` (or the parent folder if `dir` is a file).
pub fn open_terminal(path: &Path) -> bool {
    let target = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    let w_exe = wide("cmd.exe");
    let w_dir = wide(target.as_os_str());
    // SAFETY: all wide strings are NUL-terminated.
    let h = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(w_exe.as_ptr()),
            PCWSTR::null(),
            PCWSTR(w_dir.as_ptr()),
            SW_SHOWNORMAL,
        )
    };
    h.0 as isize > 32
}

/// Shows the Windows "Open with..." dialog for `path`.
pub fn open_with(path: &Path) {
    let w_path = wide(path.as_os_str());
    let info = OPENASINFO {
        pcszFile: PCWSTR(w_path.as_ptr()),
        pcszClass: PCWSTR::null(),
        oaifInFlags: windows::Win32::UI::Shell::OAIF_ALLOW_REGISTRATION
            | windows::Win32::UI::Shell::OAIF_EXEC,
    };
    // SAFETY: `w_path` outlives `info` and the modal dialog call.
    let _ = unsafe { SHOpenWithDialog(None, &raw const info) };
}

/// Opens File Explorer and selects `path`.
pub fn reveal_in_explorer(path: &Path) -> bool {
    // SAFETY: initializes STA COM for SHOpenFolderAndSelectItems; uninitialized below.
    let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let w_path = wide(path.as_os_str());
    let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    // SAFETY: `w_path` is NUL-terminated; `pidl` is freed with ILFree below.
    let parsed = unsafe { SHParseDisplayName(PCWSTR(w_path.as_ptr()), None, &raw mut pidl, 0, None) };
    let ok = if parsed.is_ok() && !pidl.is_null() {
        // SAFETY: `pidl` is a valid full ITEMIDLIST returned by SHParseDisplayName.
        let r = unsafe { SHOpenFolderAndSelectItems(pidl, None, 0) };
        // SAFETY: `pidl` came from SHParseDisplayName.
        unsafe { ILFree(Some(pidl.cast_const())) };
        r.is_ok()
    } else {
        false
    };
    if com_ok {
        // SAFETY: pairs with successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    ok
}

/// Opens the native Windows Properties dialog for `path`.
pub fn show_properties(path: &Path) -> bool {
    let w_path = wide(path.as_os_str());
    // SAFETY: `w_path` is NUL-terminated.
    unsafe { SHObjectProperties(None, SHOP_FILEPATH, PCWSTR(w_path.as_ptr()), PCWSTR::null()) }
        .as_bool()
}

/// Sends `paths` to the Recycle Bin (or deletes permanently when `permanent` is true).
pub fn delete_items(paths: &[PathBuf], permanent: bool, confirm: bool) -> bool {
    if paths.is_empty() {
        return true;
    }
    let mut double_nul: Vec<u16> = Vec::new();
    for p in paths {
        double_nul.extend(wide(p.as_os_str()));
    }
    double_nul.push(0);

    let mut flags = FOF_NOERRORUI.0 as u16;
    if !permanent {
        flags |= FOF_ALLOWUNDO.0 as u16;
    }
    if !confirm {
        flags |= FOF_NOCONFIRMATION.0 as u16;
    }
    let mut op = SHFILEOPSTRUCTW {
        hwnd: HWND::default(),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(double_nul.as_ptr()),
        pTo: PCWSTR::null(),
        fFlags: flags,
        ..Default::default()
    };
    // SAFETY: `double_nul` is double-NUL-terminated and outlives SHFileOperationW.
    let rc = unsafe { SHFileOperationW(&raw mut op) };
    rc == 0 && !op.fAnyOperationsAborted.as_bool()
}

/// Shows a native Windows folder selection dialog (`IFileOpenDialog` + `FOS_PICKFOLDERS`).
/// Must be called from a background worker thread so modal UI never stalls the GPUI loop.
pub fn pick_folder(title: &str) -> Option<PathBuf> {
    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: pairs with successful `CoInitializeEx` in `pick_folder`.
                unsafe { CoUninitialize() };
            }
        }
    }
    // SAFETY: initializes STA COM for `IFileOpenDialog`.
    let _com = ComGuard(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok());
    // SAFETY: creates the standard system `FileOpenDialog` in-process COM object.
    let dialog: IFileOpenDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }.ok()?;
    // SAFETY: standard COM option getter/setter on initialized `IFileOpenDialog`.
    let opts = unsafe { dialog.GetOptions() }.ok()?;
    // SAFETY: configures folder-only filesystem picker without altering current directory.
    unsafe { dialog.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR) }
        .ok()?;
    let w_title = wide(title);
    // SAFETY: `w_title` is NUL-terminated for the duration of the call.
    let _ = unsafe { dialog.SetTitle(PCWSTR(w_title.as_ptr())) };
    // SAFETY: displays modal Windows folder picker.
    if unsafe { dialog.Show(None) }.is_err() {
        return None;
    }
    // SAFETY: `Show` succeeded so a selected `IShellItem` is present.
    let item = unsafe { dialog.GetResult() }.ok()?;
    // SAFETY: asks for Win32 filesystem path; freed with `CoTaskMemFree` below.
    let pwstr = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.ok()?;
    // SAFETY: `pwstr` is a valid NUL-terminated COM-allocated UTF-16 string.
    let path_str = unsafe { pwstr.to_string() }.ok();
    if !pwstr.0.is_null() {
        // SAFETY: `pwstr` was allocated by `IShellItem::GetDisplayName`.
        unsafe { CoTaskMemFree(Some(pwstr.0.cast())) };
    }
    path_str.filter(|s| !s.is_empty()).map(PathBuf::from)
}

/// Launches elevated `everysearch.exe --indexd <args>` via UAC (`runas`).
pub fn launch_elevated_indexd(args: &str) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let w_exe = wide(exe.as_os_str());
    let w_args = wide(format!("--indexd {args}"));
    // SAFETY: wide strings are NUL-terminated.
    let h = unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            PCWSTR(w_exe.as_ptr()),
            PCWSTR(w_args.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    h.0 as isize > 32
}

#[expect(dead_code, reason = "helper kept for future COM task allocations")]
pub(crate) unsafe fn free_cotask(ptr: *mut std::ffi::c_void) {
    if !ptr.is_null() {
        // SAFETY: caller guarantees `ptr` came from CoTaskMemAlloc.
        unsafe { CoTaskMemFree(Some(ptr)) };
    }
}
