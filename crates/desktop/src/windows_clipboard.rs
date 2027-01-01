//! Publish paired Windows formats together under one clipboard lock.
use gpui::{App, Window};
use image::{DynamicImage, GenericImageView as _, Pixel as _};
use windows::{
    Win32::{
        Foundation::{HANDLE, HGLOBAL},
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
                OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
            },
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{CF_DIB, CF_UNICODETEXT},
        },
    },
    core::{Owned, w},
};

#[derive(Clone, Copy)]
pub(super) struct CopyMarker {
    format: u32,
    id: uuid::Uuid,
}

pub(super) fn copy_credential(window: &Window, text: &str) -> anyhow::Result<CopyMarker> {
    // Windows accepts any payload for history/cloud exclusion. Tag this exact copy
    // while locked: closing synthesizes text formats and advances the sequence,
    // and a sequence read after close could already belong to another copy.
    let exclude =
        unsafe { RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")) };
    anyhow::ensure!(exclude != 0, "could not exclude clipboard history");
    let id = uuid::Uuid::new_v4();
    let bytes: Vec<_> = text
        .replace('\n', "\r\n")
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    publish_pair(
        window,
        (exclude, ClipboardData::new(id.as_bytes())?),
        (CF_UNICODETEXT.0.into(), ClipboardData::new(&bytes)?),
    )?;
    Ok(CopyMarker {
        format: exclude,
        id,
    })
}

pub(super) fn clear_if_current(marker: CopyMarker) -> bool {
    // Check while locked so another program cannot copy between the check and clear.
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let done = 'check: {
            if IsClipboardFormatAvailable(marker.format).is_err() {
                break 'check true;
            }
            let Ok(handle) = GetClipboardData(marker.format) else {
                break 'check false;
            };
            let data = HGLOBAL(handle.0);
            // Other apps can use the same format with a shorter payload.
            if GlobalSize(data) < marker.id.as_bytes().len() {
                break 'check true;
            }
            let ptr = GlobalLock(data).cast::<[u8; 16]>();
            if ptr.is_null() {
                break 'check false;
            }
            let matches = ptr.read() == *marker.id.as_bytes();
            let _ = GlobalUnlock(data);
            !matches || EmptyClipboard().is_ok()
        };
        let _ = CloseClipboard();
        done
    }
}

// GPUI publishes only PNG. Bitmap-only readers also need CF_DIB.
pub(super) fn prepare(
    image: DynamicImage,
    bytes: Vec<u8>,
) -> anyhow::Result<impl FnOnce(&mut Window, &mut App) -> anyhow::Result<()>> {
    let format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    anyhow::ensure!(format != 0, "could not register PNG");
    let png = ClipboardData::new(&bytes)?;
    drop(bytes);

    // Composite onto white for 24-bit readers rather than exposing hidden RGB
    // values in transparent pixels. PNG retains the original alpha.
    let rgb = if image.color().has_alpha() {
        image::RgbImage::from_fn(image.width(), image.height(), |x, y| {
            let mut pixel = image::Rgba([255; 4]);
            pixel.blend(&image.get_pixel(x, y));
            pixel.to_rgb()
        })
    } else {
        image.into_rgb8()
    };
    // The clipboard takes the BMP without its 14-byte BITMAPFILEHEADER.
    let mut bmp = std::io::Cursor::new(Vec::new());
    rgb.write_to(&mut bmp, image::ImageFormat::Bmp)?;
    drop(rgb);
    let dib = ClipboardData::new(&bmp.get_ref()[14..])?;

    Ok(move |window: &mut Window, _: &mut App| {
        publish_pair(window, (format, png), (CF_DIB.0.into(), dib))
    })
}

fn publish_pair(
    window: &Window,
    (first, a): (u32, ClipboardData),
    (second, b): (u32, ClipboardData),
) -> anyhow::Result<()> {
    let hwnd = crate::app::hwnd(window).ok_or_else(|| anyhow::anyhow!("no window"))?;
    unsafe {
        OpenClipboard(Some(hwnd))?;
        let result = EmptyClipboard()
            .and_then(|_| a.publish(first))
            .and_then(|_| b.publish(second));
        result.and(CloseClipboard())?;
        Ok(())
    }
}

struct ClipboardData(Owned<HGLOBAL>);

// SAFETY: We transfer exclusive ownership of an unlocked, process-wide allocation.
unsafe impl Send for ClipboardData {}

impl ClipboardData {
    fn new(bytes: &[u8]) -> anyhow::Result<Self> {
        unsafe {
            let data = Owned::new(GlobalAlloc(GMEM_MOVEABLE, bytes.len())?);
            let ptr = GlobalLock(*data);
            anyhow::ensure!(!ptr.is_null(), "could not lock clipboard memory");
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast(), bytes.len());
            // GlobalUnlock also returns zero when the final lock is released.
            let _ = GlobalUnlock(*data);
            Ok(Self(data))
        }
    }

    fn publish(self, format: u32) -> windows::core::Result<()> {
        unsafe { SetClipboardData(format, Some(HANDLE(self.0.0)))? };
        // Windows owns the allocation only after SetClipboardData succeeds.
        std::mem::forget(self);
        Ok(())
    }
}
