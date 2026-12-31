use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::IMFDXGIDeviceManager;

use crate::Error;
use crate::error::PlatformContext as _;
use crate::media_reader::Picture;
use crate::media_writer::device_manager;
use crate::screen_capture::{create_device, description, is_software};

/// The graphics card, shared by a decoder and an encoder.
#[derive(Debug)]
pub(crate) struct Graphics {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
}

impl Graphics {
    pub(crate) fn open() -> Result<Self, Error> {
        let (device, context) = create_device().during("opening the graphics card")?;
        Ok(Self { device, context })
    }

    pub(crate) fn device(&self) -> &ID3D11Device {
        &self.device
    }

    pub(crate) fn manager(&self) -> windows::core::Result<IMFDXGIDeviceManager> {
        device_manager(&self.device)
    }

    /// Copies a decoded picture into `target`, which must have the same size.
    pub(crate) fn copy(&self, picture: &Picture, target: &ID3D11Texture2D) {
        // SAFETY: both textures belong to this device, and the reader was asked for the
        // size and format of the writer.
        unsafe {
            self.context.CopySubresourceRegion(
                target,
                0,
                0,
                0,
                0,
                &picture.texture,
                picture.index,
                None,
            );
        }
    }
}

/// Name of the graphics card that is used, or `None` if the processor does its work.
#[must_use]
pub fn graphics_card() -> Option<String> {
    let (device, _) = create_device().ok()?;
    if is_software(&device).ok()? {
        return None;
    }
    let name = description(&device).ok()?.Description;
    let end = name.iter().position(|unit| *unit == 0);
    Some(String::from_utf16_lossy(&name[..end.unwrap_or(name.len())]))
}
