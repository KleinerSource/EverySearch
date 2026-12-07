//! System icons (`IShellItemImageFactory`) and local/fixed drive queries.

use std::path::{Component, Path, Prefix};

use everysearch_engine::wide;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, HGDIOBJ, ReleaseDC,
};
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDriveStringsW};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_ICONONLY,
};
use windows::core::PCWSTR;

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_RAMDISK: u32 = 6;

/// Decoded RGBA icon bitmap (straight-alpha RGBA, row-major top-down).
#[derive(Clone, Debug)]
pub struct IconPixels {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Straight-alpha RGBA bytes (`width * height * 4`).
    pub rgba: Vec<u8>,
}

struct ComGuard;

impl ComGuard {
    fn init() -> Option<Self> {
        // SAFETY: initializes STA COM for the current worker thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        hr.is_ok().then_some(Self)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY: pairs with the successful CoInitializeEx in `init`.
        unsafe { CoUninitialize() };
    }
}

/// Enumerates all fixed local volume roots (e.g. `C:\`, `D:\`).
pub fn discover_fixed_volumes() -> Vec<std::path::PathBuf> {
    // SAFETY: queries required UTF-16 buffer length.
    let needed = unsafe { GetLogicalDriveStringsW(None) };
    if needed == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u16; needed as usize + 1];
    // SAFETY: `buf` has space for `needed + 1` UTF-16 units.
    let written = unsafe { GetLogicalDriveStringsW(Some(&mut buf)) };
    if written == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for slice in buf[..written as usize].split(|&c| c == 0) {
        if slice.is_empty() {
            continue;
        }
        let wz: Vec<u16> = slice.iter().copied().chain(std::iter::once(0)).collect();
        // SAFETY: `wz` is NUL-terminated.
        if unsafe { GetDriveTypeW(PCWSTR(wz.as_ptr())) } == DRIVE_FIXED {
            out.push(std::path::PathBuf::from(String::from_utf16_lossy(slice)));
        }
    }
    out
}

fn drive_type_of(path: &Path) -> Option<u32> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return None;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return None;
    };
    let root = wide(format!("{}:\\", char::from(letter)));
    // SAFETY: `root` is NUL-terminated.
    Some(unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) })
}

/// True for internal fixed, removable, or RAM disks.
pub fn is_local_disk(path: &Path) -> bool {
    drive_type_of(path).is_some_and(|t| matches!(t, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK))
}

/// True for internal fixed disks.
pub fn is_fixed_disk(path: &Path) -> bool {
    drive_type_of(path) == Some(DRIVE_FIXED)
}

/// Extracts the Windows shell icon for `path` at `size` x `size` pixels (background thread).
pub fn file_icon(path: &Path, size: u32) -> Option<IconPixels> {
    let _com = ComGuard::init()?;
    let w = wide(path.as_os_str());
    // SAFETY: STA COM is active and `w` is NUL-terminated.
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None) }.ok()?;
    let edge = i32::try_from(size).ok()?;
    // SAFETY: `SIIGBF_ICONONLY` skips slow third-party thumbnail providers.
    let hbm = unsafe { factory.GetImage(SIZE { cx: edge, cy: edge }, SIIGBF_ICONONLY) }.ok()?;
    let pixels = read_bitmap(hbm);
    // SAFETY: `GetImage` transferred ownership of `hbm` to us.
    let _ = unsafe { DeleteObject(HGDIOBJ(hbm.0)) };
    pixels
}

fn read_bitmap(hbm: HBITMAP) -> Option<IconPixels> {
    let mut bmp = BITMAP::default();
    // SAFETY: `hbm` is a valid GDI bitmap handle and `bmp` is a valid out struct.
    let got = unsafe {
        GetObjectW(
            HGDIOBJ(hbm.0),
            i32::try_from(size_of::<BITMAP>()).unwrap_or(0),
            Some((&raw mut bmp).cast()),
        )
    };
    if got == 0 || bmp.bmWidth <= 0 || bmp.bmHeight <= 0 {
        return None;
    }
    let w = bmp.bmWidth as u32;
    let h = bmp.bmHeight as u32;
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bmp.bmWidth,
            biHeight: -bmp.bmHeight, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
    // SAFETY: NULL asks for the screen DC; released below.
    let hdc = unsafe { GetDC(None) };
    if hdc.is_invalid() {
        return None;
    }
    // SAFETY: `bgra` has room for `w * h * 4` bytes matching `info`.
    let lines = unsafe {
        GetDIBits(
            hdc,
            hbm,
            0,
            h,
            Some(bgra.as_mut_ptr().cast()),
            &raw mut info,
            DIB_RGB_COLORS,
        )
    };
    // SAFETY: pairs with `GetDC(None)` above.
    let _ = unsafe { ReleaseDC(None, hdc) };
    if lines == 0 {
        return None;
    }
    // Convert premultiplied BGRA -> straight RGBA.
    for px in bgra.as_chunks_mut::<4>().0 {
        let (b, g, r, a) = (px[0], px[1], px[2], px[3]);
        if a == 0 {
            px.copy_from_slice(&[0, 0, 0, 0]);
        } else if a < 255 {
            let af = u16::from(a);
            px[0] = ((u16::from(r) * 255) / af).min(255) as u8;
            px[1] = ((u16::from(g) * 255) / af).min(255) as u8;
            px[2] = ((u16::from(b) * 255) / af).min(255) as u8;
            px[3] = a;
        } else {
            px[0] = r;
            px[1] = g;
            px[2] = b;
            px[3] = a;
        }
    }
    Some(IconPixels {
        width: w,
        height: h,
        rgba: bgra,
    })
}
