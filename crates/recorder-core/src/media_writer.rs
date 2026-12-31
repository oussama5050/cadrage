use std::path::{Path, PathBuf};

use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, ID3D11Device, ID3D11Texture2D,
};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoMinQP,
    IMF2DBuffer, IMFAttributes, IMFDXGIBuffer, IMFDXGIDeviceManager, IMFMediaType, IMFSample,
    IMFSinkWriter, IMFVideoSampleAllocatorEx, MF_E_SAMPLEALLOCATOR_EMPTY,
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG_SEQUENCE_HEADER,
    MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_TRANSFER_FUNCTION,
    MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_READWRITE_MMCSS_CLASS, MF_SA_D3D11_BINDFLAGS,
    MF_SINK_WRITER_D3D_MANAGER, MF_SINK_WRITER_DISABLE_THROTTLING, MF_TRANSCODE_CONTAINERTYPE,
    MFAudioFormat_AAC, MFAudioFormat_MP3, MFAudioFormat_PCM, MFCreateAttributes,
    MFCreateDXGIDeviceManager, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFCreateSinkWriterFromURL, MFCreateVideoSampleAllocatorEx, MFMediaType_Audio,
    MFMediaType_Video, MFNominalRange_0_255, MFNominalRange_16_235, MFSampleExtension_CleanPoint,
    MFTranscodeContainerType_FMPEG4, MFTranscodeContainerType_MP3, MFTranscodeContainerType_MPEG4,
    MFVideoFormat_ARGB32, MFVideoInterlace_Progressive, MFVideoPrimaries_BT709,
    MFVideoTransFunc_709, MFVideoTransFunc_sRGB, MFVideoTransferMatrix_BT709,
    eAVEncH264VProfile_High, eAVEncH265VProfile_Main_420_8,
};
use windows::core::{HSTRING, Interface};

use crate::audio_track::{CHANNELS, SAMPLE_RATE};
use crate::av1_encoder::{Av1Encoder, EncodedPicture};
use crate::error::PlatformContext;
use crate::main_sound;
use crate::platform::CAPTURE_TASK;
use crate::screen_capture::is_software;
use crate::timeline::{MediaTime, TICKS_PER_SECOND};
use crate::{Error, VideoCodec};

/// AAC and MP3 bitrate per track in bytes per second (192 kbit/s, the highest for AAC).
const ENCODED_BYTES_PER_SECOND: u32 = 24_000;
/// The same for the sounds on separate tracks. Less than for the mix, which is recognized
/// by it when the file is read.
const ORIGINAL_BYTES_PER_SECOND: u32 = 20_000;
/// Seconds between key frames; shorter helps seeking and crash recovery, but costs size.
const KEY_FRAME_SECONDS: u32 = 2;
/// Pictures that may wait for the encoder before new ones are dropped.
const MAX_QUEUED_PICTURES: u32 = 16;
const BYTES_PER_SAMPLE: u32 = 2;

/// Shape of the video stream.
#[derive(Debug, Clone, Copy)]
pub(crate) struct VideoFormat {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) frame_rate: u32,
    /// Average bits per second for busy pictures.
    pub(crate) bitrate: u32,
    /// Keeps calm pictures small; see [`Quality::finest_quantizer`](crate::Quality).
    pub(crate) finest_quantizer: Option<u32>,
    pub(crate) codec: VideoCodec,
}

/// Layout of an MP4 file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Container {
    /// Stays playable if the program dies.
    Fragmented,
    /// Accepted by every player and website, but only complete at the end.
    Plain,
}

/// Whether a picture reached the encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Delivery {
    Written,
    /// The encoder is still busy with earlier pictures.
    Dropped,
}

/// The picture part of a video file.
#[derive(Debug)]
struct VideoStream {
    index: u32,
    encoder: Encoder,
    frame_duration: i64,
}

/// What compresses the pictures.
#[derive(Debug)]
enum Encoder {
    /// Media Foundation, on the graphics card if it can. Holds textures for it.
    Windows(IMFVideoSampleAllocatorEx),
    Processor(Box<Av1Encoder>),
}

/// Encodes sound, and pictures if there are any, into a media file.
#[derive(Debug)]
pub(crate) struct MediaWriter {
    writer: IMFSinkWriter,
    video: Option<VideoStream>,
    /// The mix first, although it is the last one in the file.
    audio_streams: Vec<u32>,
    path: PathBuf,
}

impl MediaWriter {
    /// Creates an MP4 file.
    pub(crate) fn mp4(
        path: &Path,
        device: &ID3D11Device,
        video: VideoFormat,
        audio_tracks: usize,
        container: Container,
    ) -> Result<Self, Error> {
        Self::open_mp4(path, device, video, audio_tracks, container)
            .during("starting the video encoder")
    }

    /// Creates an MP4 file with AV1 pictures that the processor compresses.
    ///
    /// Too slow to record with.
    pub(crate) fn slow_av1(
        path: &Path,
        device: &ID3D11Device,
        video: VideoFormat,
        audio_tracks: usize,
    ) -> Result<Self, Error> {
        let encoder = Av1Encoder::new(device, video)?;
        Self::open_av1(path, encoder, video, audio_tracks).during("starting the AV1 file")
    }

    /// Creates an MP3 file with one track.
    pub(crate) fn mp3(path: &Path) -> Result<Self, Error> {
        Self::open_mp3(path).during("starting the sound encoder")
    }

    fn open_mp3(path: &Path) -> windows::core::Result<Self> {
        let options = attributes()?;
        // SAFETY: plain calls; the stream index comes from the same writer.
        unsafe {
            options.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MP3)?;
            options.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path), None, &options)?;
            let stream = writer.AddStream(&mp3_type()?)?;
            writer.SetInputMediaType(stream, &pcm_type()?, None)?;
            writer.BeginWriting()?;
            Ok(Self {
                writer,
                video: None,
                audio_streams: vec![stream],
                path: path.to_owned(),
            })
        }
    }

    fn open_mp4(
        path: &Path,
        device: &ID3D11Device,
        video: VideoFormat,
        audio_tracks: usize,
        container: Container,
    ) -> windows::core::Result<Self> {
        let manager = device_manager(device)?;
        // Encoders of a graphics card need pictures that are on it.
        let hardware = !is_software(device)?;
        let options = attributes()?;
        // SAFETY: plain calls on live interfaces with valid attribute keys.
        let writer = unsafe {
            options.SetGUID(
                &MF_TRANSCODE_CONTAINERTYPE,
                match container {
                    Container::Fragmented => &MFTranscodeContainerType_FMPEG4,
                    Container::Plain => &MFTranscodeContainerType_MPEG4,
                },
            )?;
            options.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, hardware.into())?;
            // Capture waits for locks held by encoder threads, so they need its priority too.
            options.SetString(&MF_READWRITE_MMCSS_CLASS, CAPTURE_TASK)?;
            // Live capture must never wait; the picture limit bounds memory instead.
            options.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            options.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, &manager)?;
            MFCreateSinkWriterFromURL(&HSTRING::from(path), None, &options)?
        };

        let encoded = encoded_type(video)?;
        let pictures = picture_type(video)?;
        let encoder_options = attributes()?;
        // SAFETY: plain calls; the stream index comes from the same writer.
        let video_stream = unsafe {
            encoder_options.SetUINT32(
                &CODECAPI_AVEncMPVGOPSize,
                video.frame_rate * KEY_FRAME_SECONDS,
            )?;
            if let Some(quantizer) = video.finest_quantizer {
                // Some drivers ignore this, and their files only stay larger.
                encoder_options.SetUINT32(&CODECAPI_AVEncVideoMinQP, quantizer)?;
            }
            if !hardware {
                // The software encoder of Windows makes pictures that refer to later ones,
                // which arrive late in plain MP4 files. Graphics cards do not, and NVIDIA's
                // lost the last pictures of 120 fps recordings with this setting.
                encoder_options.SetUINT32(&CODECAPI_AVEncMPVDefaultBPictureCount, 0)?;
            }
            let stream = writer.AddStream(&encoded)?;
            writer.SetInputMediaType(stream, &pictures, &encoder_options)?;
            stream
        };

        let audio_streams = add_sound(&writer, audio_tracks)?;
        let allocator = picture_allocator(&manager, &pictures)?;
        // SAFETY: every stream has its input and output types.
        unsafe { writer.BeginWriting() }?;
        Ok(Self {
            writer,
            video: Some(VideoStream {
                index: video_stream,
                encoder: Encoder::Windows(allocator),
                frame_duration: TICKS_PER_SECOND / i64::from(video.frame_rate),
            }),
            audio_streams,
            path: path.to_owned(),
        })
    }

    fn open_av1(
        path: &Path,
        encoder: Av1Encoder,
        video: VideoFormat,
        audio_tracks: usize,
    ) -> windows::core::Result<Self> {
        let options = attributes()?;
        // SAFETY: plain calls on live interfaces with valid attribute keys; the stream
        // index comes from the same writer.
        unsafe {
            options.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
            options.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path), None, &options)?;
            let pictures = encoded_type(video)?;
            pictures.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &encoder.header())?;
            let stream = writer.AddStream(&pictures)?;
            // The same type on both sides means the pictures are already compressed.
            writer.SetInputMediaType(stream, &pictures, None)?;
            let audio_streams = add_sound(&writer, audio_tracks)?;
            writer.BeginWriting()?;
            Ok(Self {
                writer,
                video: Some(VideoStream {
                    index: stream,
                    encoder: Encoder::Processor(Box::new(encoder)),
                    frame_duration: TICKS_PER_SECOND / i64::from(video.frame_rate),
                }),
                audio_streams,
                path: path.to_owned(),
            })
        }
    }

    /// Lets `paint` fill the next picture, then encodes it at `at`.
    pub(crate) fn write_picture(
        &mut self,
        at: MediaTime,
        paint: impl FnOnce(&ID3D11Texture2D),
    ) -> Result<Delivery, Error> {
        let video = self.video.as_mut().expect("only videos have pictures");
        let allocator = match &mut video.encoder {
            Encoder::Windows(allocator) => allocator,
            Encoder::Processor(encoder) => {
                let pictures = encoder.encode(at, paint)?;
                self.write_encoded(&pictures)?;
                return Ok(Delivery::Written);
            }
        };
        // SAFETY: the allocator was initialized in `open_mp4`.
        let sample = match unsafe { allocator.AllocateSample() } {
            Ok(sample) => sample,
            Err(error) if error.code() == MF_E_SAMPLEALLOCATOR_EMPTY => {
                return Ok(Delivery::Dropped);
            }
            Err(error) => return Err(error).during("preparing a picture"),
        };
        self.encode_picture(&sample, at, paint)
            .during("encoding a picture")?;
        Ok(Delivery::Written)
    }

    fn encode_picture(
        &self,
        sample: &IMFSample,
        at: MediaTime,
        paint: impl FnOnce(&ID3D11Texture2D),
    ) -> windows::core::Result<()> {
        let video = self.video.as_ref().expect("only videos have pictures");
        // SAFETY: allocator samples hold one Direct3D 11 texture buffer, and the
        // output pointer receives an owned reference of the requested type.
        unsafe {
            let buffer = sample.GetBufferByIndex(0)?;
            let mut texture: Option<ID3D11Texture2D> = None;
            buffer
                .cast::<IMFDXGIBuffer>()?
                .GetResource(&ID3D11Texture2D::IID, (&raw mut texture).cast())?;
            paint(&texture.expect("a successful call returns the texture"));
            buffer.SetCurrentLength(buffer.cast::<IMF2DBuffer>()?.GetContiguousLength()?)?;
            sample.SetSampleTime(at.0)?;
            sample.SetSampleDuration(video.frame_duration)?;
            self.writer.WriteSample(video.index, sample)
        }
    }

    fn write_encoded(&self, pictures: &[EncodedPicture]) -> Result<(), Error> {
        let video = self.video.as_ref().expect("only videos have pictures");
        for picture in pictures {
            memory_sample(picture.at, MediaTime(video.frame_duration), &picture.data)
                // SAFETY: plain calls on a live sample and a stream of this writer.
                .and_then(|sample| unsafe {
                    sample.SetUINT32(&MFSampleExtension_CleanPoint, picture.is_key.into())?;
                    self.writer.WriteSample(video.index, &sample)
                })
                .during("writing a picture")?;
        }
        Ok(())
    }

    /// Encodes interleaved 16-bit PCM into audio track `track`.
    pub(crate) fn write_audio(
        &self,
        track: usize,
        at: MediaTime,
        duration: MediaTime,
        pcm: &[u8],
    ) -> Result<(), Error> {
        memory_sample(at, duration, pcm)
            // SAFETY: the stream index comes from this writer.
            .and_then(|sample| unsafe {
                self.writer.WriteSample(self.audio_streams[track], &sample)
            })
            .during("encoding sound")
    }

    /// Writes everything still queued and closes the file.
    pub(crate) fn finish(mut self) -> Result<(), Error> {
        if let Some(VideoStream {
            encoder: Encoder::Processor(encoder),
            ..
        }) = &mut self.video
        {
            let pictures = encoder.finish()?;
            self.write_encoded(&pictures)?;
        }
        // SAFETY: called once, because it consumes the writer.
        unsafe { self.writer.Finalize() }.during("finishing the file")?;
        if self.audio_streams.len() > 1 {
            // The file is only closed with its writer.
            drop(self.writer);
            if let Err(error) = main_sound::mark(&self.path) {
                tracing::warn!(%error, "some players may play only one of the sounds");
            }
        }
        Ok(())
    }
}

/// Adds the sound tracks; the first one returned is the mix, which players should choose.
fn add_sound(writer: &IMFSinkWriter, tracks: usize) -> windows::core::Result<Vec<u32>> {
    // SAFETY: plain calls; the stream index comes from the same writer.
    let add = |bytes_per_second| unsafe {
        let stream = writer.AddStream(&aac_type(bytes_per_second)?)?;
        writer.SetInputMediaType(stream, &pcm_type()?, None)?;
        Ok(stream)
    };
    let mut streams = (1..tracks)
        .map(|_| add(ORIGINAL_BYTES_PER_SECOND))
        .collect::<windows::core::Result<Vec<_>>>()?;
    if tracks > 0 {
        // Windows plays the last sound of a file.
        streams.insert(0, add(ENCODED_BYTES_PER_SECOND)?);
    }
    Ok(streams)
}

pub(crate) fn attributes() -> windows::core::Result<IMFAttributes> {
    let mut attributes = None;
    // SAFETY: the output pointer is valid.
    unsafe { MFCreateAttributes(&mut attributes, 4) }?;
    Ok(attributes.expect("a successful call returns the attributes"))
}

pub(crate) fn device_manager(device: &ID3D11Device) -> windows::core::Result<IMFDXGIDeviceManager> {
    let (mut token, mut manager) = (0, None);
    // SAFETY: the output pointers are valid.
    unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager) }?;
    let manager: IMFDXGIDeviceManager = manager.expect("a successful call returns the manager");
    // SAFETY: the token comes from this manager.
    unsafe { manager.ResetDevice(device, token) }?;
    Ok(manager)
}

fn picture_allocator(
    manager: &IMFDXGIDeviceManager,
    pictures: &IMFMediaType,
) -> windows::core::Result<IMFVideoSampleAllocatorEx> {
    let mut allocator: Option<IMFVideoSampleAllocatorEx> = None;
    let options = attributes()?;
    let usage = D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0;
    // SAFETY: the output pointer receives an owned reference of the requested type.
    unsafe {
        MFCreateVideoSampleAllocatorEx(
            &IMFVideoSampleAllocatorEx::IID,
            (&raw mut allocator).cast(),
        )?;
        let allocator = allocator.expect("a successful call returns the allocator");
        allocator.SetDirectXManager(manager)?;
        options.SetUINT32(&MF_SA_D3D11_BINDFLAGS, usage.cast_unsigned())?;
        allocator.InitializeSampleAllocatorEx(2, MAX_QUEUED_PICTURES, &options, pictures)?;
        Ok(allocator)
    }
}

/// Packs two values the way Media Foundation stores sizes and ratios.
pub(crate) fn pack(high: u32, low: u32) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

fn video_type(video: VideoFormat) -> windows::core::Result<IMFMediaType> {
    // SAFETY: plain calls on a new media type with valid attribute keys.
    unsafe {
        let media = MFCreateMediaType()?;
        media.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        media.SetUINT64(&MF_MT_FRAME_SIZE, pack(video.width, video.height))?;
        media.SetUINT64(&MF_MT_FRAME_RATE, pack(video.frame_rate, 1))?;
        media.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        media.SetUINT32(
            &MF_MT_INTERLACE_MODE,
            MFVideoInterlace_Progressive.0.cast_unsigned(),
        )?;
        media.SetUINT32(
            &MF_MT_VIDEO_PRIMARIES,
            MFVideoPrimaries_BT709.0.cast_unsigned(),
        )?;
        Ok(media)
    }
}

fn encoded_type(video: VideoFormat) -> windows::core::Result<IMFMediaType> {
    let media = video_type(video)?;
    // SAFETY: plain calls on a live media type with valid attribute keys.
    unsafe {
        media.SetGUID(&MF_MT_SUBTYPE, &video.codec.subtype())?;
        media.SetUINT32(&MF_MT_AVG_BITRATE, video.bitrate)?;
        let profile = match video.codec {
            VideoCodec::H264 => Some(eAVEncH264VProfile_High.0),
            VideoCodec::H265 => Some(eAVEncH265VProfile_Main_420_8.0),
            VideoCodec::Av1 => None,
        };
        if let Some(profile) = profile {
            media.SetUINT32(&MF_MT_MPEG2_PROFILE, profile.cast_unsigned())?;
        }
        media.SetUINT32(
            &MF_MT_YUV_MATRIX,
            MFVideoTransferMatrix_BT709.0.cast_unsigned(),
        )?;
        let transfer = match video.codec {
            // What screens use. With the usual tag for video, browsers show H.265 from
            // NVIDIA cards too dark; the other codecs look right with it.
            VideoCodec::H265 => MFVideoTransFunc_sRGB,
            VideoCodec::H264 | VideoCodec::Av1 => MFVideoTransFunc_709,
        };
        media.SetUINT32(&MF_MT_TRANSFER_FUNCTION, transfer.0.cast_unsigned())?;
        media.SetUINT32(
            &MF_MT_VIDEO_NOMINAL_RANGE,
            MFNominalRange_16_235.0.cast_unsigned(),
        )?;
    }
    Ok(media)
}

fn picture_type(video: VideoFormat) -> windows::core::Result<IMFMediaType> {
    let media = video_type(video)?;
    // SAFETY: plain calls on a live media type with valid attribute keys.
    unsafe {
        media.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_ARGB32)?;
        media.SetUINT32(
            &MF_MT_TRANSFER_FUNCTION,
            MFVideoTransFunc_sRGB.0.cast_unsigned(),
        )?;
        media.SetUINT32(
            &MF_MT_VIDEO_NOMINAL_RANGE,
            MFNominalRange_0_255.0.cast_unsigned(),
        )?;
    }
    Ok(media)
}

fn audio_type() -> windows::core::Result<IMFMediaType> {
    // SAFETY: plain calls on a new media type with valid attribute keys.
    unsafe {
        let media = MFCreateMediaType()?;
        media.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        media.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
        media.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
        media.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, BYTES_PER_SAMPLE * 8)?;
        Ok(media)
    }
}

fn aac_type(bytes_per_second: u32) -> windows::core::Result<IMFMediaType> {
    let media = audio_type()?;
    // SAFETY: plain calls on a live media type with valid attribute keys.
    unsafe {
        media.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
        media.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_second)?;
    }
    Ok(media)
}

fn mp3_type() -> windows::core::Result<IMFMediaType> {
    // SAFETY: plain calls on a new media type with valid attribute keys.
    unsafe {
        let media = MFCreateMediaType()?;
        media.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        media.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_MP3)?;
        media.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
        media.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
        media.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 1)?;
        media.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, ENCODED_BYTES_PER_SECOND)?;
        Ok(media)
    }
}

pub(crate) fn pcm_type() -> windows::core::Result<IMFMediaType> {
    let media = audio_type()?;
    let block = CHANNELS as u32 * BYTES_PER_SAMPLE;
    // SAFETY: plain calls on a live media type with valid attribute keys.
    unsafe {
        media.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        media.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block)?;
        media.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, block * SAMPLE_RATE)?;
    }
    Ok(media)
}

fn memory_sample(
    at: MediaTime,
    duration: MediaTime,
    data: &[u8],
) -> windows::core::Result<IMFSample> {
    let length = u32::try_from(data.len()).expect("samples are far below 4 GiB");
    // SAFETY: the locked buffer holds at least `length` bytes and does not overlap `data`.
    unsafe {
        let buffer = MFCreateMemoryBuffer(length)?;
        let mut target = std::ptr::null_mut();
        buffer.Lock(&mut target, None, None)?;
        target.copy_from_nonoverlapping(data.as_ptr(), data.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(length)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(at.0)?;
        sample.SetSampleDuration(duration.0)?;
        Ok(sample)
    }
}
