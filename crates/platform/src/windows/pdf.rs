//! Native Windows PDF page rendering (`Windows.Data.Pdf`) for Quick Look and the preview pane.

use std::path::Path;

use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Storage::StorageFile;
use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::HSTRING;

const MAX_SIDE: u32 = 4096;

/// Rendered RGBA PDF page pixels plus document page metadata.
#[derive(Clone, Debug)]
pub struct PdfPagePixels {
    /// Total pages in the PDF document.
    pub pages: u32,
    /// Zero-based page index actually rendered (clamped to `0..pages`).
    pub page: u32,
    /// Rendered image width in pixels.
    pub width: u32,
    /// Rendered image height in pixels.
    pub height: u32,
    /// Straight-alpha RGBA bytes (`width * height * 4`).
    pub rgba: Vec<u8>,
}

pub(crate) fn fit_page(page_w: f32, page_h: f32, max: (u32, u32)) -> (u32, u32) {
    let (mw, mh) = (
        max.0.clamp(1, MAX_SIDE) as f32,
        max.1.clamp(1, MAX_SIDE) as f32,
    );
    let (pw, ph) = (page_w.max(1.0), page_h.max(1.0));
    let scale = (mw / pw).min(mh / ph);
    let side = |v: f32| ((v * scale).round() as u32).clamp(1, MAX_SIDE);
    (side(pw), side(ph))
}

/// Renders one page of a local PDF file to RGBA pixels on a background worker thread.
pub fn render_page(path: &Path, page: u32, max: (u32, u32)) -> Option<PdfPagePixels> {
    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: pairs with the successful `CoInitializeEx` in `render_page`.
                unsafe { CoUninitialize() };
            }
        }
    }
    // SAFETY: initializes multithreaded COM for WinRT Storage/Pdf async calls on this thread.
    let _com = ComGuard(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok());
    render(path, page, max).ok()
}

fn render(path: &Path, page: u32, max: (u32, u32)) -> windows::core::Result<PdfPagePixels> {
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_os_str()))?.join()?;
    let document = PdfDocument::LoadFromFileAsync(&file)?.join()?;
    let pages = document.PageCount()?;
    if pages == 0 {
        return Err(windows::core::Error::empty());
    }
    let actual_page = page.min(pages - 1);
    let pdf_page = document.GetPage(actual_page)?;
    let size = pdf_page.Size()?;
    let (width, height) = fit_page(size.Width, size.Height, max);
    let options = PdfPageRenderOptions::new()?;
    options.SetDestinationWidth(width)?;
    options.SetDestinationHeight(height)?;
    let stream = InMemoryRandomAccessStream::new()?;
    pdf_page
        .RenderWithOptionsToStreamAsync(&stream, &options)?
        .join()?;
    let _ = pdf_page.Close();
    let len = u32::try_from(stream.Size()?)
        .map_err(|_overflow| windows::core::Error::empty())?;
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    let loaded = reader.LoadAsync(len)?.join()?;
    let mut png = vec![0u8; loaded as usize];
    reader.ReadBytes(&mut png)?;
    let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
        .map_err(|_decode| windows::core::Error::empty())?
        .into_rgba8();
    Ok(PdfPagePixels {
        pages,
        page: actual_page,
        width: decoded.width(),
        height: decoded.height(),
        rgba: decoded.into_raw(),
    })
}

#[cfg(test)]
mod tests {
    use super::{MAX_SIDE, fit_page};

    #[test]
    fn pages_fit_box_preserving_aspect() {
        assert_eq!(fit_page(595.0, 842.0, (1000, 500)), (353, 500));
        assert_eq!(fit_page(842.0, 595.0, (400, 1000)), (400, 283));
        assert_eq!(fit_page(0.0, 0.0, (0, 0)), (1, 1));
        assert_eq!(fit_page(10.0, 20.0, (100_000, 100_000)), (2048, MAX_SIDE));
    }
}
