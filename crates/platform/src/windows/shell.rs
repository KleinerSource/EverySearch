//! Windows Shell file actions: Open, Open With, Run as Admin, Reveal, Properties, Recycle/Delete.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use everysearch_engine::wide;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOS_FORCEFILESYSTEM,
    FOS_NOCHANGEDIR, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, ILFree, OPENASINFO,
    SEE_MASK_FLAG_LOG_USAGE, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHFileOperationW,
    SHFILEOPSTRUCTW, SHOpenFolderAndSelectItems, SHOpenWithDialog, SHParseDisplayName,
    SHOP_FILEPATH, SHObjectProperties, SIGDN_FILESYSPATH, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::PCWSTR;

struct StaComGuard(bool);

impl StaComGuard {
    fn enter() -> Self {
        // SAFETY: initializes STA COM for the duration of this guard; paired in Drop.
        let ok =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
                .is_ok();
        Self(ok)
    }
}

impl Drop for StaComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: pairs with successful CoInitializeEx in StaComGuard::enter.
            unsafe { CoUninitialize() };
        }
    }
}

fn is_url_like(path: &Path) -> bool {
    let Some(raw) = path.to_str() else {
        return false;
    };
    let lower = raw.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
}

fn parent_dir_for_open(path: &Path, is_dir: bool) -> Option<&Path> {
    if is_dir || is_url_like(path) {
        return None;
    }
    path.parent().filter(|p| !p.as_os_str().is_empty())
}

fn shell_execute_sync(
    verb: Option<&str>,
    file: &OsStr,
    params: Option<&OsStr>,
    dir: Option<&Path>,
) -> bool {
    let _com = StaComGuard::enter();
    let w_verb = verb.map(wide);
    let w_file = wide(file);
    let w_params = params.map(wide);
    let w_dir = dir.filter(|d| !d.as_os_str().is_empty()).map(|d| wide(d.as_os_str()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_LOG_USAGE,
        lpVerb: w_verb
            .as_ref()
            .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
        lpFile: PCWSTR(w_file.as_ptr()),
        lpParameters: w_params
            .as_ref()
            .map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
        lpDirectory: w_dir
            .as_ref()
            .map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: all wide buffers live until after ShellExecuteExW completes and STA COM is active.
    unsafe { ShellExecuteExW(&raw mut info) }.is_ok()
}

/// Opens a file, folder, or URL using the default Windows Shell verb on a dedicated STA thread
/// so `ShellExecuteExW` message pumping never re-enters the GPUI event loop.
pub fn open_item(path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    let owned = path.to_path_buf();
    crate::spawn_thread("everysearch-shell-open", move || {
        let is_dir = !is_url_like(&owned) && owned.is_dir();
        let _ = shell_execute_sync(
            None,
            owned.as_os_str(),
            None,
            parent_dir_for_open(&owned, is_dir),
        );
    });
    true
}

/// Runs an executable or script as administrator (`runas` UAC prompt) on a dedicated STA thread.
pub fn run_as_admin(path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    let owned = path.to_path_buf();
    crate::spawn_thread("everysearch-shell-runas", move || {
        let _ = shell_execute_sync(
            Some("runas"),
            owned.as_os_str(),
            None,
            parent_dir_for_open(&owned, false),
        );
    });
    true
}

/// Opens a terminal (`cmd.exe`) in `path` (or its parent folder if `path` is a file) on a
/// dedicated STA thread.
pub fn open_terminal(path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    let owned = path.to_path_buf();
    crate::spawn_thread("everysearch-shell-term", move || {
        let target = if owned.is_dir() {
            owned.as_path()
        } else {
            owned.parent().unwrap_or(owned.as_path())
        };
        let _ = shell_execute_sync(Some("open"), OsStr::new("cmd.exe"), None, Some(target));
    });
    true
}

/// Shows the Windows "Open with..." dialog for `path` on a dedicated STA thread.
pub fn open_with(path: &Path) {
    if path.as_os_str().is_empty() {
        return;
    }
    let owned = path.to_path_buf();
    crate::spawn_thread("everysearch-shell-openwith", move || {
        let _com = StaComGuard::enter();
        let w_path = wide(owned.as_os_str());
        let info = OPENASINFO {
            pcszFile: PCWSTR(w_path.as_ptr()),
            pcszClass: PCWSTR::null(),
            oaifInFlags: windows::Win32::UI::Shell::OAIF_ALLOW_REGISTRATION
                | windows::Win32::UI::Shell::OAIF_EXEC,
        };
        // SAFETY: `w_path` outlives `info` and the modal dialog call.
        let _ = unsafe { SHOpenWithDialog(None, &raw const info) };
    });
}

/// Opens File Explorer and selects `path` on a dedicated STA thread.
pub fn reveal_in_explorer(path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    let owned = path.to_path_buf();
    crate::spawn_thread("everysearch-shell-reveal", move || {
        let _com = StaComGuard::enter();
        let w_path = wide(owned.as_os_str());
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        // SAFETY: `w_path` is NUL-terminated; `pidl` is freed with ILFree below.
        let parsed =
            unsafe { SHParseDisplayName(PCWSTR(w_path.as_ptr()), None, &raw mut pidl, 0, None) };
        if parsed.is_ok() && !pidl.is_null() {
            // SAFETY: `pidl` is a valid full ITEMIDLIST returned by SHParseDisplayName.
            let _ = unsafe { SHOpenFolderAndSelectItems(pidl, None, 0) };
            // SAFETY: `pidl` came from SHParseDisplayName.
            unsafe { ILFree(Some(pidl.cast_const())) };
        }
    });
    true
}

/// Opens the native Windows Properties dialog for `path` on a dedicated STA thread.
pub fn show_properties(path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    let owned = path.to_path_buf();
    crate::spawn_thread("everysearch-shell-props", move || {
        let _com = StaComGuard::enter();
        let w_path = wide(owned.as_os_str());
        // SAFETY: `w_path` is NUL-terminated.
        let _ = unsafe {
            SHObjectProperties(None, SHOP_FILEPATH, PCWSTR(w_path.as_ptr()), PCWSTR::null())
        };
    });
    true
}

/// Sends `paths` to the Recycle Bin (or deletes permanently when `permanent` is true).
/// Must be called from a background worker thread so confirmation UI never re-enters GPUI.
pub fn delete_items(paths: &[PathBuf], permanent: bool, confirm: bool) -> bool {
    if paths.is_empty() {
        return true;
    }
    let _com = StaComGuard::enter();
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
    let _com = StaComGuard::enter();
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
/// Must be called off the GPUI UI thread so the UAC elevation prompt cannot re-enter GPUI.
pub fn launch_elevated_indexd(args: &str) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let full_args = format!("--indexd {args}");
    shell_execute_sync(
        Some("runas"),
        exe.as_os_str(),
        Some(OsStr::new(&full_args)),
        None,
    )
}

#[expect(dead_code, reason = "helper kept for future COM task allocations")]
pub(crate) unsafe fn free_cotask(ptr: *mut std::ffi::c_void) {
    if !ptr.is_null() {
        // SAFETY: caller guarantees `ptr` came from CoTaskMemAlloc.
        unsafe { CoTaskMemFree(Some(ptr)) };
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        is_url_like, open_item, open_terminal, parent_dir_for_open, reveal_in_explorer,
        run_as_admin, show_properties,
    };

    #[test]
    fn detects_url_like_targets() {
        assert!(is_url_like(Path::new("https://github.com/KleinerSource/EverySearch")));
        assert!(is_url_like(Path::new("HTTP://localhost:8080")));
        assert!(is_url_like(Path::new("mailto:test@example.com")));
        assert!(!is_url_like(Path::new(r"C:\Windows\System32")));
        assert!(!is_url_like(Path::new(r"\\Qnap\Share\video.mp4")));
    }

    #[test]
    fn computes_parent_dir_for_open() {
        assert_eq!(
            parent_dir_for_open(Path::new(r"C:\Tools\app.exe"), false),
            Some(Path::new(r"C:\Tools"))
        );
        assert_eq!(
            parent_dir_for_open(Path::new(r"\\Qnap\Share\movie.mp4"), false),
            Some(Path::new(r"\\Qnap\Share"))
        );
        assert_eq!(
            parent_dir_for_open(Path::new(r"C:\Tools"), true),
            None
        );
        assert_eq!(
            parent_dir_for_open(Path::new("https://example.com/a"), false),
            None
        );
        assert_eq!(parent_dir_for_open(Path::new(r"C:\"), false), None);
    }

    #[test]
    fn rejects_empty_paths_without_spawning() {
        let empty = Path::new("");
        assert!(!open_item(empty));
        assert!(!reveal_in_explorer(empty));
        assert!(!show_properties(empty));
        assert!(!open_terminal(empty));
        assert!(!run_as_admin(empty));
    }
}
