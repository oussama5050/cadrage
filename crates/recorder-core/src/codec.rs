use std::path::Path;

use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, MFCreateAttributes, MFMediaType_Video, MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_ADAPTER_LUID, MFT_ENUM_FLAG_HARDWARE, MFT_REGISTER_TYPE_INFO, MFTEnum2,
    MFVideoFormat_AV1, MFVideoFormat_H264, MFVideoFormat_HEVC,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::core::{GUID, Interface as _};

use crate::Error;
use crate::media_writer::{Container, MediaWriter, VideoFormat};
use crate::platform::MediaPlatform;
use crate::screen_capture::create_device;
use crate::timeline::{MediaTime, TICKS_PER_SECOND};

/// How pictures are compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum VideoCodec {
    /// Plays everywhere.
    #[default]
    H264,
    /// Smaller files at the same quality; some players need an extension.
    H265,
    /// The smallest files. Only recent graphics cards can record it; the processor is fast
    /// enough to convert finished files.
    Av1,
}

impl VideoCodec {
    /// The codecs that can be recorded; H.264 is always among them.
    #[must_use]
    pub fn available() -> Vec<Self> {
        // A separate thread, because the caller's may use a different COM mode.
        let found = std::thread::spawn(|| {
            let _platform = MediaPlatform::start().ok()?;
            let (device, _) = create_device().ok()?;
            let codecs = [Self::H265, Self::Av1];
            Some(
                codecs
                    .into_iter()
                    .filter(|codec| codec.works_on(&device))
                    .collect(),
            )
        })
        .join();
        let mut codecs = vec![Self::H264];
        codecs.extend(found.ok().flatten().unwrap_or_else(Vec::new));
        codecs
    }

    /// The codecs an [`Export`](crate::Export) can write, which has more time.
    #[must_use]
    pub fn for_export() -> Vec<Self> {
        let mut codecs = Self::available();
        if !codecs.contains(&Self::Av1) {
            codecs.push(Self::Av1);
        }
        codecs
    }

    pub(crate) fn subtype(self) -> GUID {
        match self {
            Self::H264 => MFVideoFormat_H264,
            Self::H265 => MFVideoFormat_HEVC,
            Self::Av1 => MFVideoFormat_AV1,
        }
    }

    /// Bits needed for the quality that takes 100 with H.264.
    pub(crate) fn percent_of_h264(self) -> u32 {
        match self {
            Self::H264 => 100,
            Self::H265 => 65,
            Self::Av1 => 55,
        }
    }

    /// Whether the graphics card can encode this.
    ///
    /// Some drivers list encoders that their card does not have, such as AV1, and
    /// only fail at the first picture. So this encodes a few.
    pub(crate) fn works_on(self, device: &ID3D11Device) -> bool {
        if !self.has_encoder(device).unwrap_or(false) {
            return false;
        }
        let name = format!("cadrage-probe-{}-{self:?}.mp4", std::process::id());
        let path = std::env::temp_dir().join(name);
        let result = self.encode_sample(device, &path);
        if let Err(error) = &result {
            tracing::info!(%error, codec = ?self, "a listed encoder does not work");
        }
        // Nothing is there if the encoder did not even start.
        let _ = std::fs::remove_file(&path);
        result.is_ok()
    }

    fn encode_sample(self, device: &ID3D11Device, path: &Path) -> Result<(), Error> {
        let video = VideoFormat {
            width: 1280,
            height: 720,
            frame_rate: 30,
            bitrate: 1_000_000,
            finest_quantizer: None,
            codec: self,
        };
        let mut writer = MediaWriter::mp4(path, device, video, 0, Container::Plain)?;
        for picture in 0..8 {
            let at = MediaTime(picture * TICKS_PER_SECOND / i64::from(video.frame_rate));
            // What the pictures show does not matter.
            writer.write_picture(at, |_| {})?;
        }
        writer.finish()
    }

    /// Whether the driver lists an encoder for this.
    fn has_encoder(self, device: &ID3D11Device) -> windows::core::Result<bool> {
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: self.subtype(),
        };
        let (mut list, mut count) = (std::ptr::null_mut::<Option<IMFActivate>>(), 0);
        // SAFETY: the pointers are valid, and Windows hands over a list of `count` owned
        // entries, which are dropped before the list is freed.
        unsafe {
            let adapter: LUID = device
                .cast::<IDXGIDevice>()?
                .GetAdapter()?
                .GetDesc()?
                .AdapterLuid;
            let mut options = None;
            MFCreateAttributes(&mut options, 1)?;
            let options = options.expect("a successful call returns the attributes");
            let bytes = std::slice::from_raw_parts((&raw const adapter).cast(), size_of::<LUID>());
            options.SetBlob(&MFT_ENUM_ADAPTER_LUID, bytes)?;
            MFTEnum2(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_HARDWARE,
                None,
                Some(&output),
                &options,
                &mut list,
                &mut count,
            )?;
            for index in 0..count as usize {
                drop(list.add(index).read());
            }
            CoTaskMemFree(Some(list.cast()));
        }
        Ok(count > 0)
    }
}
