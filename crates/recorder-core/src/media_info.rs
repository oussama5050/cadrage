use std::path::Path;
use std::time::Duration;

use windows::Win32::Media::MediaFoundation::{
    IMFMediaType, IMFSample, IMFSourceReader, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_MAJOR_TYPE,
    MF_MT_SUBTYPE, MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READERF_ENDOFSTREAM, MFAudioFormat_PCM,
    MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Audio, MFMediaType_Video,
};
use windows::core::HSTRING;

use crate::Error;
use crate::error::PlatformContext;
use crate::media_reader::{display_size, streams};
use crate::platform::MediaPlatform;
use crate::timeline::MediaTime;

/// What a media file contains, found by reading all of it.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaInfo {
    /// Picture width in pixels.
    pub width: u32,
    /// Picture height in pixels.
    pub height: u32,
    /// Number of pictures.
    pub frames: u64,
    /// Longest time between two pictures.
    pub longest_frame_gap: Duration,
    /// End of the last picture.
    pub video_duration: Duration,
    /// Audio tracks in file order.
    pub audio_tracks: Vec<AudioTrackInfo>,
}

/// What an audio track contains.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioTrackInfo {
    /// End of the last sound.
    pub duration: Duration,
    /// Loudest sample, from 0.0 (silence) to 1.0.
    pub peak: f32,
}

impl MediaInfo {
    /// Reads a whole media file.
    ///
    /// # Errors
    ///
    /// Fails if Windows cannot open or decode the file.
    pub fn read(path: &Path) -> Result<Self, Error> {
        let path = HSTRING::from(path);
        // A separate thread, because the caller's may use a different COM mode.
        std::thread::spawn(move || {
            let _platform = MediaPlatform::start()?;
            read(&path).during("reading a media file")
        })
        .join()
        .map_err(|_| Error::WorkerLost)?
    }
}

fn read(path: &HSTRING) -> windows::core::Result<MediaInfo> {
    let mut info = MediaInfo {
        width: 0,
        height: 0,
        frames: 0,
        longest_frame_gap: Duration::ZERO,
        video_duration: Duration::ZERO,
        audio_tracks: Vec::new(),
    };
    // SAFETY: plain call on a valid path.
    let first = unsafe { MFCreateSourceReaderFromURL(path, None) }?;
    for (stream, media) in streams(&first)? {
        // One reader per stream: reading a stream to its end discards the others.
        // SAFETY: plain calls with a stream number of this file.
        let reader = unsafe {
            let reader = MFCreateSourceReaderFromURL(path, None)?;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0.cast_unsigned(), false)?;
            reader.SetStreamSelection(stream, true)?;
            reader
        };
        // SAFETY: plain call on a live media type.
        let major = unsafe { media.GetGUID(&MF_MT_MAJOR_TYPE) }?;
        if major == MFMediaType_Video {
            read_video(&reader, stream, &media, &mut info)?;
        } else if major == MFMediaType_Audio {
            info.audio_tracks.push(read_audio(&reader, stream)?);
        }
    }
    Ok(info)
}

fn read_video(
    reader: &IMFSourceReader,
    stream: u32,
    media: &IMFMediaType,
    info: &mut MediaInfo,
) -> windows::core::Result<()> {
    (info.width, info.height) = display_size(media)?;
    let mut times = Vec::new();
    for_each_sample(reader, stream, |sample, at| {
        // SAFETY: plain call on a live sample.
        let end = at + unsafe { sample.GetSampleDuration() }?;
        info.video_duration = info.video_duration.max(MediaTime(end).to_duration());
        times.push(at);
        Ok(())
    })?;
    // Encoders may store pictures out of display order.
    times.sort_unstable();
    info.frames = times.len() as u64;
    let longest = times.windows(2).map(|pair| pair[1] - pair[0]).max();
    info.longest_frame_gap = MediaTime(longest.unwrap_or(0)).to_duration();
    Ok(())
}

fn read_audio(reader: &IMFSourceReader, stream: u32) -> windows::core::Result<AudioTrackInfo> {
    // SAFETY: plain calls on live interfaces with valid attribute keys.
    unsafe {
        let pcm = MFCreateMediaType()?;
        pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        reader.SetCurrentMediaType(stream, None, &pcm)?;
    }
    let mut track = AudioTrackInfo {
        duration: Duration::ZERO,
        peak: 0.0,
    };
    for_each_sample(reader, stream, |sample, at| {
        // SAFETY: the slice covers the locked bytes and is gone before `Unlock`.
        unsafe {
            let end = at + sample.GetSampleDuration()?;
            track.duration = MediaTime(end).to_duration();
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut data, mut length) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut data, None, Some(&mut length))?;
            let bytes = std::slice::from_raw_parts(data, length as usize);
            for value in bytes.as_chunks().0 {
                let level = f32::from(i16::from_le_bytes(*value)) / f32::from(i16::MAX);
                track.peak = track.peak.max(level.abs().min(1.0));
            }
            buffer.Unlock()
        }
    })?;
    Ok(track)
}

fn for_each_sample(
    reader: &IMFSourceReader,
    stream: u32,
    mut visit: impl FnMut(&IMFSample, i64) -> windows::core::Result<()>,
) -> windows::core::Result<()> {
    loop {
        let (mut flags, mut at, mut sample) = (0, 0, None);
        // SAFETY: the output pointers are valid, and the reader is in blocking mode.
        unsafe {
            reader.ReadSample(
                stream,
                0,
                None,
                Some(&mut flags),
                Some(&mut at),
                Some(&mut sample),
            )?;
        }
        if let Some(sample) = &sample {
            visit(sample, at)?;
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0.cast_unsigned() != 0 {
            return Ok(());
        }
    }
}
