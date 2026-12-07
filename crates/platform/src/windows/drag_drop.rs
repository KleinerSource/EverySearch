//! Clipboard operations (`CF_HDROP` files, `CF_UNICODETEXT` paths/names) and outgoing OLE drag-drop.

use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};

use everysearch_engine::wide;
use windows::Win32::Foundation::{DRAGDROP_S_DROP, GlobalFree, HANDLE, HGLOBAL, POINT};
use windows::Win32::System::Com::{
    CoTaskMemFree, DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
};
use windows::Win32::System::Ole::{
    CF_HDROP, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE,
    DoDragDrop, IDropSource, OleInitialize, OleUninitialize,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    DROPFILES, ILFindLastID, IPersistFolder2, SHBindToParent, SHCreateDataObject, SHDoDragDrop,
    SHParseDisplayName,
};
use windows::core::{PCWSTR, w};

/// Copies Unicode text (`paths`, filenames, etc.) onto the Windows clipboard.
pub fn copy_text_to_clipboard(text: &str) -> bool {
    let w_text = wide(text);
    let bytes: &[u8] = unsafe {
        // SAFETY: `w_text` is a contiguous `[u16]` slice; reading its raw bytes is sound.
        std::slice::from_raw_parts(w_text.as_ptr().cast::<u8>(), w_text.len() * 2)
    };
    write_clipboard(u32::from(CF_UNICODETEXT.0), bytes, None)
}

/// Copies file references (`CF_HDROP` + `Preferred DropEffect`) to the clipboard (`cut` = Move).
pub fn copy_files_to_clipboard(paths: &[PathBuf], cut: bool) -> bool {
    if paths.is_empty() {
        return false;
    }
    let hdrop = hdrop_bytes(paths);
    let effect = if cut { DROPEFFECT_MOVE.0 } else { DROPEFFECT_COPY.0 };
    write_clipboard(u32::from(CF_HDROP.0), &hdrop, Some(&effect.to_le_bytes()))
}

fn alloc_global(bytes: &[u8]) -> Option<HGLOBAL> {
    // SAFETY: allocates movable global memory block of `bytes.len()`.
    let h = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }.ok()?;
    // SAFETY: locks the newly allocated global handle.
    let ptr = unsafe { GlobalLock(h) }.cast::<u8>();
    if ptr.is_null() {
        // SAFETY: frees unhanded HGLOBAL on lock failure.
        let _ = unsafe { GlobalFree(Some(h)) };
        return None;
    }
    // SAFETY: `ptr` has `bytes.len()` bytes and does not overlap `bytes`.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
    // SAFETY: pairs with GlobalLock above.
    let _ = unsafe { GlobalUnlock(h) };
    Some(h)
}

fn write_clipboard(format: u32, primary: &[u8], drop_effect: Option<&[u8]>) -> bool {
    let Some(h_primary) = alloc_global(primary) else {
        return false;
    };
    let h_effect = drop_effect.and_then(alloc_global);

    // SAFETY: opens clipboard for the current process.
    if unsafe { OpenClipboard(None) }.is_err() {
        // SAFETY: frees unhanded HGLOBALs on OpenClipboard error.
        let _ = unsafe { GlobalFree(Some(h_primary)) };
        if let Some(he) = h_effect {
            // SAFETY: frees unhanded HGLOBAL.
            let _ = unsafe { GlobalFree(Some(he)) };
        }
        return false;
    }
    // SAFETY: clipboard is open.
    let _ = unsafe { EmptyClipboard() };
    // SAFETY: clipboard takes ownership of `h_primary` if SetClipboardData succeeds.
    let ok = unsafe { SetClipboardData(format, Some(HANDLE(h_primary.0))) }.is_ok();
    if !ok {
        // SAFETY: ownership stayed with us on failure.
        let _ = unsafe { GlobalFree(Some(h_primary)) };
    }
    if let Some(he) = h_effect {
        // SAFETY: registers standard shell clipboard format name.
        let fmt = unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) };
        if fmt != 0 {
            // SAFETY: clipboard takes ownership on success.
            if unsafe { SetClipboardData(fmt, Some(HANDLE(he.0))) }.is_err() {
                // SAFETY: ownership stayed with us on failure.
                let _ = unsafe { GlobalFree(Some(he)) };
            }
        } else {
            // SAFETY: format registration failed; free handle.
            let _ = unsafe { GlobalFree(Some(he)) };
        }
    }
    // SAFETY: pairs with OpenClipboard above.
    let _ = unsafe { CloseClipboard() };
    ok
}

fn hdrop_bytes(paths: &[PathBuf]) -> Vec<u8> {
    let header = DROPFILES {
        pFiles: size_of::<DROPFILES>() as u32,
        pt: POINT::default(),
        fNC: false.into(),
        fWide: true.into(),
    };
    // SAFETY: `DROPFILES` is a plain-old-data struct; reading its bytes is sound.
    let header_bytes = unsafe {
        std::slice::from_raw_parts((&raw const header).cast::<u8>(), size_of::<DROPFILES>())
    };
    let mut bytes = header_bytes.to_vec();
    for path in paths {
        for unit in wide(path.as_os_str()) {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes
}

/// An empty `ITEMIDLIST` representing the Shell desktop root.
static DESKTOP_PIDL: [u16; 1] = [0];

fn common_parent(paths: &[PathBuf]) -> Option<&Path> {
    let (first, rest) = paths.split_first()?;
    let parent = first.parent().filter(|p| !p.as_os_str().is_empty())?;
    rest.iter()
        .all(|p| p.parent() == Some(parent))
        .then_some(parent)
}

fn build_drag_data_object(paths: &[PathBuf]) -> windows::core::Result<(IDataObject, bool)> {
    struct Pidls(Vec<*mut ITEMIDLIST>);
    impl Drop for Pidls {
        fn drop(&mut self) {
            for pidl in &self.0 {
                // SAFETY: each PIDL was allocated with CoTaskMemAlloc by SHParseDisplayName or GetCurFolder.
                unsafe { CoTaskMemFree(Some(pidl.cast_const().cast())) };
            }
        }
    }

    let plain = || -> windows::core::Result<(IDataObject, bool)> {
        // SAFETY: builds an empty shell data object without loading third-party handlers.
        let obj = unsafe { SHCreateDataObject::<_, IDataObject>(None, None, None::<&IDataObject>) }?;
        Ok((obj, false))
    };
    if paths.iter().any(|p| crate::windows::drives::is_network_path(p)) {
        return plain();
    }

    let mut pidls = Pidls(Vec::with_capacity(paths.len() + 1));
    for path in paths {
        let wide_name = wide(path.as_os_str());
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        // SAFETY: `wide_name` is NUL-terminated; `pidl` receives an owned allocation.
        if unsafe { SHParseDisplayName(PCWSTR(wide_name.as_ptr()), None, &raw mut pidl, 0, None) }
            .is_err()
        {
            return plain();
        }
        pidls.0.push(pidl);
    }

    let folder_pidl = common_parent(paths).and_then(|_| {
        // SAFETY: `pidls.0[0]` is a valid ITEMIDLIST owned by `pidls`.
        let parent = unsafe { SHBindToParent::<IPersistFolder2>(pidls.0[0].cast_const(), None) }.ok()?;
        // SAFETY: `parent` is valid; `GetCurFolder` returns a CoTaskMemAlloc'ed ITEMIDLIST.
        let pidl = unsafe { parent.GetCurFolder() }.ok()?;
        pidls.0.push(pidl);
        Some(pidl)
    });

    let last_id = |pidl: &*mut ITEMIDLIST| {
        // SAFETY: `pidl` is valid and stays alive inside `pidls`.
        unsafe { ILFindLastID(pidl.cast_const()) }.cast_const()
    };

    let (folder, list): (*const ITEMIDLIST, Vec<*const ITEMIDLIST>) = match folder_pidl {
        Some(folder) => (
            folder.cast_const(),
            pidls.0[..paths.len()].iter().map(last_id).collect(),
        ),
        None => (
            DESKTOP_PIDL.as_ptr().cast::<ITEMIDLIST>(),
            pidls.0.iter().map(|p| p.cast_const()).collect(),
        ),
    };
    // SAFETY: `folder` and every pointer in `list` stay alive for the call; SHCreateDataObject copies them.
    match unsafe { SHCreateDataObject::<_, IDataObject>(Some(folder), Some(&list), None::<&IDataObject>) } {
        Ok(obj) => Ok((obj, true)),
        Err(_) => plain(),
    }
}

fn attach_hdrop(data: &IDataObject, paths: &[PathBuf]) -> bool {
    let Some(handle) = alloc_global(&hdrop_bytes(paths)) else {
        return false;
    };
    let format = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0.cast_unsigned(),
    };
    let medium = STGMEDIUM {
        tymed: TYMED_HGLOBAL.0.cast_unsigned(),
        u: STGMEDIUM_0 { hGlobal: handle },
        pUnkForRelease: ManuallyDrop::new(None),
    };
    // SAFETY: `format` and `medium` are valid; `fRelease = true` hands `handle` to `data` on success.
    let ok = unsafe {
        data.SetData(
            std::ptr::from_ref(&format),
            std::ptr::from_ref(&medium),
            true,
        )
    }
    .is_ok();
    if !ok {
        // SAFETY: `SetData` failed so ownership stayed with us; free `handle`.
        let _ = unsafe { GlobalFree(Some(handle)) };
    }
    ok
}

/// Starts a Windows OLE drag-out operation for `paths` (must be called on the UI thread).
pub fn drag_files_out(paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    // SAFETY: initializes OLE on the calling UI thread if not already initialized.
    let ole_ok = unsafe { OleInitialize(None) }.is_ok();
    let result = (|| -> Option<bool> {
        let (data, has_shell_idlist) = build_drag_data_object(paths).ok()?;
        if !attach_hdrop(&data, paths) {
            return Some(false);
        }
        let source: IDropSource = drop_source::BasicDropSource::new().into();
        let allowed = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0);
        if has_shell_idlist {
            // SAFETY: runs Shell modal drag-drop loop with real Shell PIDLs until drop or cancel.
            let eff = unsafe { SHDoDragDrop(None, &data, &source, allowed) }.ok()?;
            Some(eff.0 != 0)
        } else {
            // Plain CF_HDROP objects without Shell IDList (e.g. UNC paths) skip SHDoDragDrop so
            // Explorer's drag-image helper doesn't draw a blank white rectangle; DoDragDrop uses
            // clean native drag cursors instead.
            let mut eff = DROPEFFECT::default();
            // SAFETY: runs OLE modal drag-drop loop on OLE-initialized UI thread; `eff` is valid.
            let hr = unsafe { DoDragDrop(&data, &source, allowed, &raw mut eff) };
            Some(hr == DRAGDROP_S_DROP && eff.0 != 0)
        }
    })();
    if ole_ok {
        // SAFETY: pairs with OleInitialize above.
        unsafe { OleUninitialize() };
    }
    result.unwrap_or(false)
}

#[expect(
    clippy::inline_always,
    clippy::ref_as_ptr,
    reason = "generated by windows::core::implement macro"
)]
mod drop_source {
    use std::cell::Cell;

    use windows::Win32::Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS};
    use windows::Win32::System::Ole::{DROPEFFECT, IDropSource, IDropSource_Impl};
    use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
    use windows::core::{BOOL, HRESULT, implement};

    #[implement(IDropSource)]
    pub(super) struct BasicDropSource {
        seen_down: Cell<bool>,
    }

    impl BasicDropSource {
        pub(super) fn new() -> Self {
            Self {
                seen_down: Cell::new(false),
            }
        }

        /// Evaluates mouse/Escape drag-continuation rules. When the left button was already
        /// released before the deferred drag loop started (`seen_down` never observed), cancel
        /// instead of dropping at the origin.
        pub(super) fn continue_result(
            &self,
            escape_pressed: bool,
            left_button_down: bool,
        ) -> HRESULT {
            if escape_pressed {
                return DRAGDROP_S_CANCEL;
            }
            if !left_button_down {
                return if self.seen_down.get() {
                    DRAGDROP_S_DROP
                } else {
                    DRAGDROP_S_CANCEL
                };
            }
            self.seen_down.set(true);
            HRESULT(0) // S_OK
        }
    }

    impl IDropSource_Impl for BasicDropSource_Impl {
        fn QueryContinueDrag(
            &self,
            fescapepressed: BOOL,
            grfkeystate: MODIFIERKEYS_FLAGS,
        ) -> HRESULT {
            const MK_LBUTTON: u32 = 0x0001;
            self.continue_result(fescapepressed.as_bool(), grfkeystate.0 & MK_LBUTTON != 0)
        }

        fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
            DRAGDROP_S_USEDEFAULTCURSORS
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use windows::Win32::Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP};
    use windows::Win32::UI::Shell::DROPFILES;
    use windows::core::HRESULT;

    use super::{common_parent, drop_source::BasicDropSource, hdrop_bytes};

    #[test]
    fn builds_wide_double_nul_hdrop_payload() {
        let bytes = hdrop_bytes(&[PathBuf::from(r"C:\tmp\a.txt"), PathBuf::from(r"C:\tmp\b.txt")]);
        let hdr_size = size_of::<DROPFILES>();
        assert!(bytes.len() > hdr_size + 4);
        assert_eq!(bytes.len() - 2, hdr_size + 2 * (r"C:\tmp\a.txt".len() + 1 + r"C:\tmp\b.txt".len() + 1));
        assert_eq!(&bytes[bytes.len() - 4..], &[0, 0, 0, 0]);
    }

    #[test]
    fn detects_common_parent_folder() {
        assert_eq!(
            common_parent(&[PathBuf::from(r"C:\a\1.txt"), PathBuf::from(r"C:\a\2.txt")]),
            Some(Path::new(r"C:\a"))
        );
        assert_eq!(
            common_parent(&[PathBuf::from(r"C:\a\1.txt"), PathBuf::from(r"D:\b\2.txt")]),
            None
        );
    }

    #[test]
    fn cancels_when_button_already_released_before_drag_loop() {
        let src = BasicDropSource::new();
        assert_eq!(src.continue_result(false, false), DRAGDROP_S_CANCEL);
    }

    #[test]
    fn drops_when_button_released_after_being_held() {
        let src = BasicDropSource::new();
        assert_eq!(src.continue_result(false, true), HRESULT(0));
        assert_eq!(src.continue_result(false, false), DRAGDROP_S_DROP);
    }

    #[test]
    fn cancels_when_escape_pressed() {
        let src = BasicDropSource::new();
        assert_eq!(src.continue_result(false, true), HRESULT(0));
        assert_eq!(src.continue_result(true, true), DRAGDROP_S_CANCEL);
    }
}
