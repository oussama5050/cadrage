//! Compresses pictures as AV1 with the processor, for computers whose graphics card cannot.

use std::num::NonZeroUsize;
use std::thread;

use rav1e::color::{
    ChromaSampling, ColorDescription, ColorPrimaries, MatrixCoefficients, PixelRange,
    TransferCharacteristics,
};
use rav1e::data::Rational;
use rav1e::prelude::FrameType;
use rav1e::{Config, Context, EncoderConfig, EncoderStatus};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};

use crate::Error;
use crate::error::PlatformContext as _;
use crate::media_writer::VideoFormat;
use crate::screen_capture::create_texture;
use crate::timeline::MediaTime;

/// Fastest level of the encoder, for large pictures. Slower ones take several times longer.
const FAST: u8 = 10;
/// Level for small pictures: about 15 % smaller files in 1.5 times the time.
const THOROUGH: u8 = 8;
/// Most pixels per second that count as small: 720p at 30 pictures per second.
const SMALL: u32 = 1280 * 720 * 30;
/// Seconds between key frames. Finished files need fewer than recordings.
const KEY_FRAME_SECONDS: u32 = 5;

/// A compressed picture, ready for the file.
#[derive(Debug)]
pub(crate) struct EncodedPicture {
    pub(crate) at: MediaTime,
    pub(crate) data: Vec<u8>,
    pub(crate) is_key: bool,
}

/// Takes pictures from textures and returns them compressed, some time later.
pub(crate) struct Av1Encoder {
    encoder: Context<u8>,
    graphics: ID3D11DeviceContext,
    /// Where the next picture is painted.
    canvas: ID3D11Texture2D,
    /// The same picture where the processor can read it.
    readable: ID3D11Texture2D,
    planes: Planes,
    /// When each picture is shown, by picture number.
    times: Vec<MediaTime>,
}

impl std::fmt::Debug for Av1Encoder {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Av1Encoder")
            .field("pictures", &self.times.len())
            .finish_non_exhaustive()
    }
}

impl Av1Encoder {
    pub(crate) fn new(device: &ID3D11Device, video: VideoFormat) -> Result<Self, Error> {
        let threads = thread::available_parallelism().map_or(1, NonZeroUsize::get);
        let speed = if video.width * video.height * video.frame_rate <= SMALL {
            THOROUGH
        } else {
            FAST
        };
        let mut settings = EncoderConfig::with_speed_preset(speed);
        settings.width = video.width as usize;
        settings.height = video.height as usize;
        settings.time_base = Rational::new(1, video.frame_rate.into());
        settings.chroma_sampling = ChromaSampling::Cs420;
        settings.pixel_range = PixelRange::Limited;
        settings.color_description = Some(ColorDescription {
            color_primaries: ColorPrimaries::BT709,
            transfer_characteristics: TransferCharacteristics::BT709,
            matrix_coefficients: MatrixCoefficients::BT709,
        });
        settings.bitrate = i32::try_from(video.bitrate).unwrap_or(i32::MAX);
        settings.max_key_frame_interval = u64::from(video.frame_rate * KEY_FRAME_SECONDS);
        // Tiles are encoded at the same time.
        settings.tiles = threads;
        let encoder = Config::new()
            .with_encoder_config(settings)
            .with_threads(threads)
            .new_context()
            .map_err(failure)?;
        let (canvas, readable) =
            textures(device, video.width, video.height).during("preparing the AV1 encoder")?;
        // SAFETY: plain call on a live device.
        let graphics =
            unsafe { device.GetImmediateContext() }.during("preparing the AV1 encoder")?;
        Ok(Self {
            encoder,
            graphics,
            canvas,
            readable,
            planes: Planes::new(video.width as usize, video.height as usize),
            times: Vec::new(),
        })
    }

    /// The description of the stream that MP4 files keep in front, called `av1C`.
    pub(crate) fn header(&self) -> Vec<u8> {
        self.encoder.container_sequence_header()
    }

    /// Lets `paint` fill the next picture; returns the pictures that are finished by now.
    pub(crate) fn encode(
        &mut self,
        at: MediaTime,
        paint: impl FnOnce(&ID3D11Texture2D),
    ) -> Result<Vec<EncodedPicture>, Error> {
        paint(&self.canvas);
        self.read_canvas().during("reading a picture")?;
        let mut frame = self.encoder.new_frame();
        let width = self.planes.width;
        for (plane, (source, stride)) in frame.planes.iter_mut().zip([
            (&self.planes.luma, width),
            (&self.planes.blue, width / 2),
            (&self.planes.red, width / 2),
        ]) {
            plane.copy_from_raw_u8(source, stride, 1);
        }
        self.times.push(at);
        self.encoder.send_frame(frame).map_err(failure)?;
        self.collect()
    }

    /// Compresses everything still waiting.
    pub(crate) fn finish(&mut self) -> Result<Vec<EncodedPicture>, Error> {
        self.encoder.flush();
        self.collect()
    }

    fn collect(&mut self) -> Result<Vec<EncodedPicture>, Error> {
        let mut pictures = Vec::new();
        loop {
            match self.encoder.receive_packet() {
                Ok(packet) => pictures.push(EncodedPicture {
                    at: self.times[usize::try_from(packet.input_frameno)
                        .expect("fewer pictures than memory addresses")],
                    is_key: packet.frame_type == FrameType::KEY,
                    data: without_delimiter(packet.data),
                }),
                Err(EncoderStatus::Encoded) => {}
                Err(EncoderStatus::NeedMoreData | EncoderStatus::LimitReached) => {
                    return Ok(pictures);
                }
                Err(error) => return Err(failure(error)),
            }
        }
    }

    fn read_canvas(&mut self) -> windows::core::Result<()> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: both textures have the same size and format, and the rows are read before
        // `Unmap`. Direct3D reports how far apart they are.
        unsafe {
            self.graphics.CopyResource(&self.readable, &self.canvas);
            self.graphics
                .Map(&self.readable, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let stride = mapped.RowPitch as usize;
            let bytes = std::slice::from_raw_parts(
                mapped.pData.cast::<u8>(),
                stride * (self.planes.height - 1) + self.planes.width * 4,
            );
            self.planes.fill(bytes, stride);
            self.graphics.Unmap(&self.readable, 0);
        }
        Ok(())
    }
}

/// Removes the mark between pictures, which MP4 files must not contain.
fn without_delimiter(mut data: Vec<u8>) -> Vec<u8> {
    const DELIMITER: [u8; 2] = [0x12, 0x00];
    if data.starts_with(&DELIMITER) {
        data.drain(..DELIMITER.len());
    }
    data
}

fn failure(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::Platform {
        action: "encoding AV1",
        source: std::io::Error::other(error).into(),
    }
}

fn textures(
    device: &ID3D11Device,
    width: u32,
    height: u32,
) -> windows::core::Result<(ID3D11Texture2D, ID3D11Texture2D)> {
    let canvas = create_texture(device, width, height, D3D11_BIND_RENDER_TARGET)?;
    let mut description = D3D11_TEXTURE2D_DESC::default();
    let mut readable = None;
    // SAFETY: the description is complete and the output pointers are valid.
    unsafe {
        canvas.GetDesc(&mut description);
        description.Usage = D3D11_USAGE_STAGING;
        description.BindFlags = 0;
        description.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0.cast_unsigned();
        device.CreateTexture2D(&description, None, Some(&mut readable))?;
    }
    Ok((
        canvas,
        readable.expect("a successful call returns the texture"),
    ))
}

/// Brightness for every pixel, and colour for every four.
#[derive(Debug)]
struct Planes {
    width: usize,
    height: usize,
    luma: Vec<u8>,
    blue: Vec<u8>,
    red: Vec<u8>,
}

impl Planes {
    /// Both sides must be even.
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            luma: vec![0; width * height],
            blue: vec![0; width * height / 4],
            red: vec![0; width * height / 4],
        }
    }

    /// Converts BGRA rows that start `stride` bytes apart, as BT.709 for video.
    fn fill(&mut self, bgra: &[u8], stride: usize) {
        let width = self.width;
        let rows = bgra.chunks(stride).map(|row| &row[..width * 4]);
        for (row, luma) in rows.clone().zip(self.luma.chunks_exact_mut(width)) {
            for (&[blue, green, red, _], luma) in row.as_chunks().0.iter().zip(luma) {
                let sum =
                    4_064 * u32::from(blue) + 40_254 * u32::from(green) + 11_966 * u32::from(red);
                // 16 is black in video.
                *luma = ((sum + (16 << 16) + (1 << 15)) >> 16) as u8;
            }
        }
        let half = width / 2;
        let colours = self
            .blue
            .chunks_exact_mut(half)
            .zip(self.red.chunks_exact_mut(half));
        for ((upper, lower), (blues, reds)) in rows
            .clone()
            .step_by(2)
            .zip(rows.skip(1).step_by(2))
            .zip(colours)
        {
            let squares = upper
                .as_chunks::<8>()
                .0
                .iter()
                .zip(lower.as_chunks::<8>().0);
            for ((upper, lower), (blue_out, red_out)) in squares.zip(blues.iter_mut().zip(reds)) {
                // Sum of four pixels.
                let [blue, green, red] = [0, 1, 2].map(|colour| {
                    [
                        upper[colour],
                        upper[colour + 4],
                        lower[colour],
                        lower[colour + 4],
                    ]
                    .map(i32::from)
                    .iter()
                    .sum::<i32>()
                });
                let middle = (128 << 18) + (1 << 17);
                *blue_out = ((28_784 * blue - 22_188 * green - 6_596 * red + middle) >> 18) as u8;
                *red_out = ((28_784 * red - 26_145 * green - 2_639 * blue + middle) >> 18) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_match_the_video_standard() {
        // Known values of BT.709 with the limited range of video.
        for (name, [red, green, blue], expected) in [
            ("black", [0, 0, 0], [16, 128, 128]),
            ("white", [255, 255, 255], [235, 128, 128]),
            ("red", [255, 0, 0], [63, 102, 240]),
            ("green", [0, 255, 0], [173, 42, 26]),
            ("blue", [0, 0, 255], [32, 240, 118]),
        ] {
            let mut planes = Planes::new(4, 2);
            // Rows are longer than the picture, as Direct3D may make them.
            let bytes: Vec<u8> = [blue, green, red, 255].repeat(6).repeat(2);
            planes.fill(&bytes, 24);
            let found = [&planes.luma, &planes.blue, &planes.red];
            for (plane, expected) in found.into_iter().zip(expected) {
                assert!(
                    plane.iter().all(|value| value.abs_diff(expected) <= 1),
                    "{name}: {found:?}"
                );
            }
        }
    }
}
