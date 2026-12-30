//! GPUI publishes only PNG and hides write failures. Bitmap-only readers also need CF_DIB.
use gpui::{App, Window};
use image::{DynamicImage, GenericImageView as _, Pixel as _};
use windows::{
    Win32::{
        Foundation::{HANDLE, HGLOBAL},
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW,
                SetClipboardData,
            },
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::CF_DIB,
        },
    },
    core::{Owned, w},
};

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
        let hwnd = crate::app::hwnd(window).ok_or_else(|| anyhow::anyhow!("no window"))?;
        unsafe {
            OpenClipboard(Some(hwnd))?;
            let result = EmptyClipboard()
                .and_then(|_| png.publish(format))
                .and_then(|_| dib.publish(CF_DIB.0.into()));
            result.and(CloseClipboard())?;
        }
        Ok(())
    })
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
