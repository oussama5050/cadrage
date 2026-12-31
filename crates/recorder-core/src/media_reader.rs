use std::path::Path;
use std::time::Duration;

use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::{
    IMFDXGIBuffer, IMFDXGIDeviceManager, IMFMediaType, IMFSample, IMFSourceReader,
    MF_E_INVALIDSTREAMNUMBER, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_PD_DURATION,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_D3D_MANAGER, MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
    MF_SOURCE_READER_MEDIASOURCE, MF_SOURCE_READERF_ENDOFSTREAM, MFCreateMediaType,
    MFCreateSourceReaderFromURL, MFMediaType_Audio, MFMediaType_Video, MFVideoArea,
    MFVideoFormat_ARGB32,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{GUID, HSTRING, Interface, Result};

use crate::Error;
use crate::audio_track::VOICE_TRACKS;
use crate::error::PlatformContext as _;
use crate::media_writer::{attributes, pack, pcm_type};
use crate::platform::MediaPlatform;
use crate::timeline::{MediaTime, TICKS_PER_SECOND};

/// Shape of a media file, read from its header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFormat {
    /// Length of the file.
    pub duration: Duration,
    /// The picture, unless the file only has sound.
    pub video: Option<PictureFormat>,
    /// Number of sound tracks.
    pub audio_tracks: usize,
}

/// Size and rate of the pictures in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PictureFormat {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Pictures per second, rounded.
    pub frame_rate: u32,
}

impl MediaFormat {
    /// Reads the header of a media file.
    ///
    /// # Errors
    ///
    /// Fails if Windows cannot open the file.
    pub fn read(path: &Path) -> std::result::Result<Self, Error> {
        let path = path.to_owned();
        // A separate thread, because the caller's may use a different COM mode.
        std::thread::spawn(move || {
            let _platform = MediaPlatform::start()?;
            describe(&path)
        })
        .join()
        .map_err(|_| Error::WorkerLost)?
    }

    /// Whether the original sounds are there besides the mix, so [`Voices`] can be chosen.
    ///
    /// [`Voices`]: crate::Voices
    pub fn has_separate_voices(&self) -> bool {
        self.video.is_some() && self.audio_tracks == VOICE_TRACKS
    }
}

pub(crate) fn describe(path: &Path) -> std::result::Result<MediaFormat, Error> {
    read_format(path).during("opening the file")
}

fn read_format(path: &Path) -> Result<MediaFormat> {
    // SAFETY: plain calls; an unknown stream index is reported as an error.
    unsafe {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), None)?;
        let source = MF_SOURCE_READER_MEDIASOURCE.0.cast_unsigned();
        // Missing in files that were cut off, which still play.
        let ticks = reader
            .GetPresentationAttribute(source, &MF_PD_DURATION)
            .and_then(|value| u64::try_from(&value))
            .unwrap_or(0);
        let mut format = MediaFormat {
            duration: MediaTime(ticks.cast_signed()).to_duration(),
            video: None,
            audio_tracks: 0,
        };
        for (_, media) in streams(&reader)? {
            let major = media.GetGUID(&MF_MT_MAJOR_TYPE)?;
            if major == MFMediaType_Audio {
                format.audio_tracks += 1;
            } else if major == MFMediaType_Video && format.video.is_none() {
                format.video = Some(picture_format(&media)?);
            }
        }
        Ok(format)
    }
}

/// The streams of a file: their numbers for `reader`, and what they hold.
///
/// The main sound comes before the others, which are in file order.
pub(crate) fn streams(reader: &IMFSourceReader) -> Result<Vec<(u32, IMFMediaType)>> {
    let mut found = Vec::new();
    for stream in 0.. {
        // SAFETY: plain call; an unknown stream number is reported as an error.
        let Ok(media) = (unsafe { reader.GetNativeMediaType(stream, 0) }) else {
            break;
        };
        found.push((stream, media));
    }
    // Windows lists the tracks of an MP4 backwards.
    found.reverse();
    let rate = |(_, media): &(u32, IMFMediaType)| {
        // SAFETY: plain calls on a live media type; pictures have no such value.
        unsafe { media.GetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND) }.unwrap_or(0)
    };
    // The mix has the highest rate. In older recordings all are equal and it comes first,
    // so nothing moves.
    found.sort_by_key(|stream| std::cmp::Reverse(rate(stream)));
    if let Some((_, others)) = found.split_first_mut() {
        others.sort_by_key(|(stream, _)| std::cmp::Reverse(*stream));
    }
    Ok(found)
}

/// Size of the visible picture; the stored one may have extra lines at the edges.
pub(crate) fn display_size(media: &IMFMediaType) -> Result<(u32, u32)> {
    let mut area = MFVideoArea::default();
    // SAFETY: plain calls on a live media type; the blob is written into a structure of
    // plain numbers, and Windows refuses if it does not fit.
    unsafe {
        let bytes =
            std::slice::from_raw_parts_mut((&raw mut area).cast::<u8>(), size_of::<MFVideoArea>());
        if media
            .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None)
            .is_ok()
            && area.Area.cx > 0
            && area.Area.cy > 0
        {
            return Ok((area.Area.cx.cast_unsigned(), area.Area.cy.cast_unsigned()));
        }
        let size = media.GetUINT64(&MF_MT_FRAME_SIZE)?;
        Ok(((size >> 32) as u32, size as u32))
    }
}

fn picture_format(media: &IMFMediaType) -> Result<PictureFormat> {
    // SAFETY: plain calls on a live media type.
    let rate = unsafe { media.GetUINT64(&MF_MT_FRAME_RATE) }.unwrap_or(pack(30, 1));
    let (width, height) = display_size(media)?;
    let (count, seconds) = ((rate >> 32) as u32, (rate as u32).max(1));
    Ok(PictureFormat {
        width,
        height,
        frame_rate: ((count + seconds / 2) / seconds).clamp(1, 240),
    })
}

/// Reads one stream of a file from a chosen position.
#[derive(Debug)]
struct StreamReader {
    reader: IMFSourceReader,
    stream: u32,
}

impl StreamReader {
    /// Opens the stream number `index` among those of type `major`.
    fn open(
        path: &Path,
        major: GUID,
        index: usize,
        manager: Option<&IMFDXGIDeviceManager>,
        output: &IMFMediaType,
    ) -> Result<Self> {
        let options = attributes()?;
        // SAFETY: plain calls on live interfaces with valid attribute keys; an unknown
        // stream index is reported as an error.
        unsafe {
            if let Some(manager) = manager {
                options.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, manager)?;
                options.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
                options.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            }
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), &options)?;
            let stream = streams(&reader)?
                .into_iter()
                .filter(|(_, media)| media.GetGUID(&MF_MT_MAJOR_TYPE) == Ok(major))
                .nth(index)
                .map(|(stream, _)| stream)
                .ok_or(MF_E_INVALIDSTREAMNUMBER)?;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0.cast_unsigned(), false)?;
            reader.SetStreamSelection(stream, true)?;
            reader.SetCurrentMediaType(stream, None, output)?;
            Ok(Self { reader, stream })
        }
    }

    /// Continues at `at` or a little before it.
    fn seek(&self, at: MediaTime) -> Result<()> {
        // SAFETY: a null time format means 100 ns ticks, which `at` holds.
        unsafe {
            self.reader
                .SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(at.0))
        }
    }

    fn next(&self) -> Result<Option<(MediaTime, IMFSample)>> {
        loop {
            let (mut flags, mut at, mut sample) = (0, 0, None);
            // SAFETY: the output pointers are valid, and the reader is in blocking mode.
            unsafe {
                self.reader.ReadSample(
                    self.stream,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut at),
                    Some(&mut sample),
                )?;
            }
            if let Some(sample) = sample {
                return Ok(Some((MediaTime(at), sample)));
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0.cast_unsigned() != 0 {
                return Ok(None);
            }
        }
    }
}

/// A decoded picture on the graphics card.
#[derive(Debug)]
pub(crate) struct Picture {
    pub(crate) at: MediaTime,
    pub(crate) texture: ID3D11Texture2D,
    /// Which picture of a texture array this is.
    pub(crate) index: u32,
    /// Keeps the decoder from reusing the texture.
    _sample: IMFSample,
}

/// Decodes the pictures of a file, scaled to a chosen size.
#[derive(Debug)]
pub(crate) struct PictureReader(StreamReader);

impl PictureReader {
    pub(crate) fn open(
        path: &Path,
        manager: &IMFDXGIDeviceManager,
        width: u32,
        height: u32,
        start: MediaTime,
    ) -> Result<Self> {
        // SAFETY: plain calls on a new media type with valid attribute keys.
        let output = unsafe {
            let output = MFCreateMediaType()?;
            output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_ARGB32)?;
            output.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
            output
        };
        let reader = StreamReader::open(path, MFMediaType_Video, 0, Some(manager), &output)?;
        reader.seek(start)?;
        Ok(Self(reader))
    }

    pub(crate) fn next(&self) -> Result<Option<Picture>> {
        let Some((at, sample)) = self.0.next()? else {
            return Ok(None);
        };
        let mut texture: Option<ID3D11Texture2D> = None;
        // SAFETY: a reader with a device manager delivers Direct3D 11 buffers, and the
        // output pointer receives an owned reference of the requested type.
        let index = unsafe {
            let buffer: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast()?;
            buffer.GetResource(&ID3D11Texture2D::IID, (&raw mut texture).cast())?;
            buffer.GetSubresourceIndex()?
        };
        Ok(Some(Picture {
            at,
            texture: texture.expect("a successful call returns the texture"),
            index,
            _sample: sample,
        }))
    }
}

/// Decodes one sound track to interleaved samples.
#[derive(Debug)]
pub(crate) struct SoundReader(StreamReader);

impl SoundReader {
    pub(crate) fn open(path: &Path, track: usize, start: MediaTime) -> Result<Self> {
        let reader = StreamReader::open(path, MFMediaType_Audio, track, None, &pcm_type()?)?;
        // Decoders need a moment before their output is right.
        reader.seek(MediaTime((start.0 - TICKS_PER_SECOND / 10).max(0)))?;
        Ok(Self(reader))
    }

    pub(crate) fn next(&self) -> Result<Option<(MediaTime, Vec<f32>)>> {
        let Some((at, sample)) = self.0.next()? else {
            return Ok(None);
        };
        // SAFETY: the slice covers the locked bytes and is gone before `Unlock`.
        let samples = unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut data, mut length) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut data, None, Some(&mut length))?;
            let bytes = std::slice::from_raw_parts(data, length as usize);
            let samples = bytes
                .as_chunks()
                .0
                .iter()
                .map(|value| f32::from(i16::from_le_bytes(*value)) / f32::from(i16::MAX))
                .collect();
            buffer.Unlock()?;
            samples
        };
        Ok(Some((at, samples)))
    }
}
