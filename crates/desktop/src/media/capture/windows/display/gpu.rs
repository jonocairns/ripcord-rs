use anyhow::{Context, Result, ensure};
use livekit::webrtc::{native::yuv_helper, video_frame::I420Buffer};
use windows::{
    Graphics::{Capture::Direct3D11CaptureFrame, DirectX::Direct3D11::IDirect3DDevice, SizeInt32},
    Win32::{
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::*,
            Dxgi::{Common::DXGI_FORMAT_B8G8R8A8_UNORM, IDXGIDevice},
        },
        System::WinRT::Direct3D11::{
            CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
        },
    },
    core::Interface,
};

use super::Preset;

pub(super) struct Readback {
    pub device: IDirect3DDevice,
    d3d: ID3D11Device,
    context: ID3D11DeviceContext,
    staging: Option<((u32, u32), ID3D11Texture2D)>,
}

impl Readback {
    pub fn new() -> Result<Self> {
        let (mut device, mut context) = (None, None);
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let d3d = device.context("Missing D3D11 device")?;
            let context = context.context("Missing D3D11 context")?;
            // WGC also uses this device on its own thread.
            let _ = context
                .cast::<ID3D11Multithread>()?
                .SetMultithreadProtected(true);
            let device =
                CreateDirect3D11DeviceFromDXGIDevice(&d3d.cast::<IDXGIDevice>()?)?.cast()?;
            Ok(Self {
                device,
                d3d,
                context,
                staging: None,
            })
        }
    }

    pub fn check_device(&self) -> Result<()> {
        unsafe { self.d3d.GetDeviceRemovedReason() }.context("Capture device disconnected")
    }

    pub fn convert(
        &mut self,
        frame: &Direct3D11CaptureFrame,
        size: SizeInt32,
        preset: Preset,
    ) -> Result<Option<I420Buffer>> {
        let surface = frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?;
        let (w, h) = (size.Width as u32, size.Height as u32);
        let mut buffer;
        unsafe {
            let texture: ID3D11Texture2D = surface.GetInterface()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            ensure!(
                desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM,
                "Unexpected capture surface"
            );
            // Even after Recreate, WGC can pair the new ContentSize with an
            // old, clipped texture. Wait for a complete frame before readback.
            if desc.Width < w || desc.Height < h {
                return Ok(None);
            }
            buffer = I420Buffer::new(w, h);
            let dims = (desc.Width, desc.Height);
            if self.staging.as_ref().is_none_or(|(s, _)| *s != dims) {
                desc.Usage = D3D11_USAGE_STAGING;
                desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                desc.BindFlags = 0;
                desc.MiscFlags = 0;
                let mut staging = None;
                self.d3d.CreateTexture2D(&desc, None, Some(&mut staging))?;
                self.staging = Some((dims, staging.context("Missing D3D11 readback texture")?));
            }
            let (_, staging) = self.staging.as_ref().unwrap();
            self.context.CopyResource(staging, &texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            // A mapped BGRA texture has RowPitch bytes per row, which may
            // include alignment padding. libyuv ARGB is BGRA in memory on LE.
            let bytes = std::slice::from_raw_parts(
                mapped.pData.cast::<u8>(),
                mapped.RowPitch as usize * h as usize,
            );
            let (sy, su, sv) = buffer.strides();
            let (y, u, v) = buffer.data_mut();
            yuv_helper::argb_to_i420(
                bytes,
                mapped.RowPitch,
                y,
                sy,
                u,
                su,
                v,
                sv,
                size.Width,
                size.Height,
            );
            self.context.Unmap(staging, 0);
        }
        let dims = fit(w, h, preset.width, preset.height);
        Ok(Some(if dims == (w, h) {
            buffer
        } else {
            buffer.scale(dims.0 as i32, dims.1 as i32)
        }))
    }
}

// Preserve aspect ratio without upscaling. Keep each axis even for encoders.
fn fit(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let (w, h) = if w <= max_w && h <= max_h {
        (w, h)
    } else if w * max_h >= h * max_w {
        (max_w, h * max_w / w)
    } else {
        (w * max_h / h, max_h)
    };
    ((w & !1).max(2), (h & !1).max(2))
}

#[cfg(test)]
mod tests {
    use super::fit;

    #[test]
    fn frames_fit_the_preset_without_stretching_or_enlarging_small_windows() {
        assert_eq!(fit(3440, 1440, 1920, 1080), (1920, 802));
        assert_eq!(fit(1440, 2560, 2560, 1440), (810, 1440));
        assert_eq!(fit(641, 479, 1920, 1080), (640, 478));
        assert_eq!(fit(2560, 1440, 2560, 1440), (2560, 1440));
    }
}
