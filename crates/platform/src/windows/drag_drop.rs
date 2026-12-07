//! Clipboard operations (`CF_HDROP` files, `CF_UNICODETEXT` paths/names) and outgoing OLE drag-drop.

use std::path::PathBuf;

use everysearch_engine::wide;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, POINT};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
};
use windows::Win32::System::Ole::{
    CF_HDROP, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE,
    IDropSource, OleInitialize, OleUninitialize,
};
use windows::Win32::UI::Shell::{DROPFILES, SHDoDragDrop};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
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

/// Starts a Windows OLE drag-out operation for `paths` (must be called on the UI thread).
pub fn drag_files_out(paths: &[PathBuf]) -> bool {
    use windows::Win32::UI::Shell::{IShellFolder, SHBindToParent, SHParseDisplayName};
    if paths.is_empty() {
        return false;
    }
    // SAFETY: initializes OLE on the calling thread if not already initialized.
    let ole_ok = unsafe { OleInitialize(None) }.is_ok();
    let result = (|| -> Option<bool> {
        let first = paths.first()?;
        let wf = wide(first.as_os_str());
        let mut first_pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        // SAFETY: `wf` is NUL-terminated.
        unsafe { SHParseDisplayName(PCWSTR(wf.as_ptr()), None, &raw mut first_pidl, 0, None) }
            .ok()?;
        let mut child_pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        // SAFETY: `first_pidl` is valid.
        let folder: IShellFolder =
            unsafe { SHBindToParent(first_pidl.cast_const(), Some(&raw mut child_pidl)) }.ok()?;
        let data: IDataObject =
            // SAFETY: builds a shell IDataObject for `child_pidl`.
            unsafe { folder.GetUIObjectOf(HWND::default(), &[child_pidl.cast_const()], None) }
                .ok()?;
        // SAFETY: `first_pidl` came from SHParseDisplayName.
        unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(first_pidl.cast_const().cast())) };
        let source: IDropSource = drop_source::BasicDropSource.into();
        let allowed = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0);
        // SAFETY: runs OLE drag-drop loop until drop or Escape.
        let eff = unsafe { SHDoDragDrop(None, &data, &source, allowed) }.ok()?;
        Some(eff.0 != 0)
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
    use windows::Win32::System::Ole::{DROPEFFECT, IDropSource, IDropSource_Impl};
    use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
    use windows::core::{BOOL, HRESULT, implement};

    #[implement(IDropSource)]
    pub(super) struct BasicDropSource;

    impl IDropSource_Impl for BasicDropSource_Impl {
        fn QueryContinueDrag(
            &self,
            fescapepressed: BOOL,
            grfkeystate: MODIFIERKEYS_FLAGS,
        ) -> HRESULT {
            const MK_LBUTTON: u32 = 0x0001;
            const DRAGDROP_S_CANCEL: HRESULT = HRESULT(0x0004_0101);
            const DRAGDROP_S_DROP: HRESULT = HRESULT(0x0004_0100);
            if fescapepressed.as_bool() {
                return DRAGDROP_S_CANCEL;
            }
            if grfkeystate.0 & MK_LBUTTON == 0 {
                return DRAGDROP_S_DROP;
            }
            HRESULT(0) // S_OK
        }

        fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
            const DRAGDROP_S_USEDEFAULTCURSORS: HRESULT = HRESULT(0x0004_0102);
            DRAGDROP_S_USEDEFAULTCURSORS
        }
    }
}
