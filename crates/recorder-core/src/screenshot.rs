use std::thread;
use std::time::{Duration, Instant};

use crate::error::PlatformContext as _;
use crate::platform::ComThread;
use crate::screen_capture::ScreenCapture;
use crate::{Cursor, Engine, Error, Target};

/// How long to wait for Windows to deliver the first picture.
const PATIENCE: Duration = Duration::from_secs(3);
/// Capture rate while waiting; it only affects how soon the picture arrives.
const FRAME_RATE: u32 = 60;

/// One picture of the screen.
#[derive(Clone, PartialEq, Eq)]
pub struct Screenshot {
    width: u32,
    height: u32,
    /// Red, green and blue bytes, row by row from the top.
    pixels: Vec<u8>,
}

impl std::fmt::Debug for Screenshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Screenshot")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

impl Screenshot {
    /// Takes a picture of a monitor, region or window.
    ///
    /// # Errors
    ///
    /// Fails if the target is gone, has no picture ([`Target::Sound`]) or stays blank.
    pub fn take(target: &Target, cursor: Cursor) -> Result<Self, Error> {
        let target = target.clone();
        // A separate thread, because the caller's may use a different COM mode.
        thread::spawn(move || {
            let _com = ComThread::enter().during("taking a screenshot")?;
            let mut screen = ScreenCapture::start(&target, cursor, FRAME_RATE, Engine::default())?;
            let deadline = Instant::now() + PATIENCE;
            while !screen.refresh()? {
                if Instant::now() > deadline {
                    return Err(Error::NoPicture);
                }
                thread::sleep(Duration::from_millis(5));
            }
            Ok(Self {
                width: screen.width(),
                height: screen.height(),
                pixels: screen.read_pixels()?,
            })
        })
        .join()
        .map_err(|_| Error::WorkerLost)?
    }

    pub(crate) fn from_pixels(width: u32, height: u32, pixels: Vec<u8>) -> Self {
        assert_eq!(
            pixels.len(),
            width as usize * height as usize * 3,
            "three bytes for each of {width} x {height} pixels"
        );
        Self {
            width,
            height,
            pixels,
        }
    }

    /// Opens a PNG file with 8 bits per colour; transparency is ignored.
    ///
    /// # Errors
    ///
    /// Fails if the file is damaged or has another colour format.
    pub fn from_png(file: &[u8]) -> Result<Self, Error> {
        let bad = |cause: png::DecodingError| Error::BadPicture(Some(cause.into()));
        let mut decoder = png::Decoder::new(std::io::Cursor::new(file));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info().map_err(bad)?;
        let size = reader.output_buffer_size().ok_or(Error::BadPicture(None))?;
        let mut pixels = vec![0; size];
        let info = reader.next_frame(&mut pixels).map_err(bad)?;
        pixels.truncate(info.buffer_size());
        match info.color_type {
            png::ColorType::Rgb => {}
            png::ColorType::Rgba => {
                pixels = pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|&[red, green, blue, _]| [red, green, blue])
                    .collect();
            }
            _ => return Err(Error::BadPicture(None)),
        }
        Ok(Self::from_pixels(info.width, info.height, pixels))
    }

    /// Red, green and blue bytes, row by row from the top.
    pub(crate) fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Width in pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The rows from top to bottom as red, green, blue and opacity.
    #[must_use]
    pub fn to_rgba(&self) -> Vec<u8> {
        self.pixels()
            .as_chunks()
            .0
            .iter()
            .flat_map(|&[red, green, blue]| [red, green, blue, u8::MAX])
            .collect()
    }

    /// Encodes the picture as a PNG file.
    #[must_use]
    pub fn to_png(&self) -> Vec<u8> {
        let mut file = Vec::new();
        let mut encoder = png::Encoder::new(&mut file, self.width, self.height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        encoder
            .write_header()
            .and_then(|mut writer| writer.write_image_data(&self.pixels))
            .expect("the pixels match the size, and memory accepts every write");
        file
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_files_keep_every_pixel() {
        let picture = Screenshot::from_pixels(3, 2, (0..18).map(|value| value * 14).collect());
        let opened = Screenshot::from_png(&picture.to_png()).expect("a valid file");
        assert_eq!(opened, picture);
        assert!(matches!(
            Screenshot::from_png(b"not a picture"),
            Err(Error::BadPicture(Some(_)))
        ));
    }
}
