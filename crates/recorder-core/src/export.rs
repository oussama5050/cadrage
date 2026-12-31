use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::audio_track::{CHANNELS, SAMPLE_RATE, VOICE_TRACKS, frames_at, time_of, to_pcm16};
use crate::denoiser::Denoiser;
use crate::error::PlatformContext as _;
use crate::graphics::Graphics;
use crate::media_reader::{MediaFormat, PictureFormat, PictureReader, SoundReader, describe};
use crate::media_writer::{Container, Delivery, MediaWriter, VideoFormat};
use crate::output::{self, Output};
use crate::platform::{KeepAwake, MediaPlatform};
use crate::timeline::{MediaTime, TICKS_PER_SECOND};
use crate::voice::VoiceMixer;
use crate::{AudioFormat, Error, NoiseReduction, Quality, VideoCodec, Voices};

/// Audio frames per write; matches the AAC frame size.
const CHUNK: usize = 1_024;
/// Sound handled between two progress updates of a sound file, in ticks (1 s).
const SOUND_STEP: i64 = TICKS_PER_SECOND;
/// Bits per second of one encoded sound track.
const SOUND_BITRATE: u64 = 192_000;
/// Below this, moving pictures are unusable.
const MIN_BITRATE: u64 = 250_000;
/// Limits of [`Compression::Strong`].
const STRONG_HEIGHT: u32 = 720;
const STRONG_FRAME_RATE: u32 = 30;

/// Part of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clip {
    /// The file.
    pub path: PathBuf,
    /// Where the part starts.
    pub start: Duration,
    /// Where the part ends.
    pub end: Duration,
}

/// How much smaller the video becomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Compression {
    /// Looks like the original.
    #[default]
    None,
    /// About half the size.
    Medium,
    /// About a quarter of the size, at most 720 lines and 30 pictures per second.
    Strong,
}

/// Whether the new file has pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Pictures {
    /// As in the clips.
    #[default]
    Keep,
    /// Only the sound, in the chosen sound format.
    LeaveOut,
}

/// Everything needed to make a new file from parts of others.
#[derive(Debug, Clone)]
pub struct ExportSettings {
    /// The parts in order. The first one decides the picture size and file type.
    pub clips: Vec<Clip>,
    /// Where to write the result: an MP4, or MP3 or WAV if the clips are only sound.
    pub output: PathBuf,
    /// File type of the result if the clips are only sound.
    pub sound_format: AudioFormat,
    /// How much smaller the video becomes.
    pub compression: Compression,
    /// How the pictures are compressed. H.264 plays everywhere.
    pub codec: VideoCodec,
    /// Whether to clean the sound, except on separate tracks with system audio.
    pub noise_reduction: NoiseReduction,
    /// Mixes the sound again from the separate tracks, which stay as they are; `None` keeps
    /// the mix. Only for clips recorded with separate tracks.
    pub voices: Option<Voices>,
    /// Whether to keep the pictures.
    pub pictures: Pictures,
}

impl ExportSettings {
    /// Size the new file is expected to stay below; quiet pictures need less.
    ///
    /// # Errors
    ///
    /// Fails if a clip cannot be read, or if there is none.
    pub fn estimated_bytes(&self) -> Result<u64, Error> {
        // A separate thread, because the caller's may use a different COM mode.
        thread::scope(|scope| scope.spawn(|| self.estimate()).join())
            .map_err(|_| Error::WorkerLost)?
    }

    fn estimate(&self) -> Result<u64, Error> {
        let _platform = MediaPlatform::start()?;
        let sources: Vec<Source> = self
            .clips
            .iter()
            .map(Source::open)
            .collect::<Result<_, _>>()?;
        let first = sources.first().ok_or(Error::NothingToRecord)?;
        let pictures = first.format.video.map_or(0, |picture| {
            shape(picture, first.bitrate, self.compression, self.codec).bitrate
        });
        let bits = u64::from(pictures) + SOUND_BITRATE * track_count(&sources) as u64;
        let ticks: i64 = sources.iter().map(Source::length).sum();
        Ok((bits as f64 / 8.0 * ticks as f64 / TICKS_PER_SECOND as f64) as u64)
    }
}

/// A file being made in the background.
///
/// Dropping it cancels the work.
#[derive(Debug)]
pub struct Export {
    /// Finished part in thousandths.
    progress: Arc<AtomicU32>,
    cancelled: Arc<AtomicBool>,
    worker: Option<JoinHandle<Result<(), Error>>>,
}

impl Export {
    /// Starts making the file.
    ///
    /// # Errors
    ///
    /// Fails if the thread cannot start. [`Export::wait`] reports everything else.
    pub fn start(settings: ExportSettings) -> Result<Self, Error> {
        let progress = Arc::new(AtomicU32::new(0));
        let cancelled = Arc::new(AtomicBool::new(false));
        let job = Job {
            progress: Arc::clone(&progress),
            cancelled: Arc::clone(&cancelled),
        };
        let worker = thread::Builder::new()
            .name("export".to_owned())
            .spawn(move || job.run(&settings))
            .map_err(|error| Error::Platform {
                action: "starting the export thread",
                source: error.into(),
            })?;
        Ok(Self {
            progress,
            cancelled,
            worker: Some(worker),
        })
    }

    /// Finished part, from 0.0 to 1.0.
    #[must_use]
    pub fn progress(&self) -> f32 {
        self.progress.load(Ordering::Relaxed) as f32 / 1_000.0
    }

    /// Whether [`Export::wait`] returns immediately.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Stops the work; the unfinished file is removed.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// Waits for the result.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Cancelled`] after [`Export::cancel`], or the problem that ended
    /// the work. No file is left behind in either case.
    pub fn wait(mut self) -> Result<(), Error> {
        let worker = self.worker.take().ok_or(Error::WorkerLost)?;
        worker.join().map_err(|_| Error::WorkerLost)?
    }
}

impl Drop for Export {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(Debug)]
struct Job {
    progress: Arc<AtomicU32>,
    cancelled: Arc<AtomicBool>,
}

impl Job {
    fn run(&self, settings: &ExportSettings) -> Result<(), Error> {
        let _platform = MediaPlatform::start()?;
        let _awake = KeepAwake::request();
        let sources: Vec<Source> = settings
            .clips
            .iter()
            .map(Source::open)
            .collect::<Result<_, _>>()?;
        output::reserve(&settings.output)?;
        self.write(settings, &sources)
            .inspect_err(|_| output::remove(&settings.output))
    }

    fn write(&self, settings: &ExportSettings, sources: &[Source]) -> Result<(), Error> {
        let first = sources.first().ok_or(Error::NothingToRecord)?;
        let path = &settings.output;
        let tracks = track_count(sources);
        let total: i64 = sources.iter().map(Source::length).sum();
        // A sound file has only one track, but the others may be needed to make it.
        let picture = first
            .format
            .video
            .filter(|_| settings.pictures == Pictures::Keep);
        let written = if picture.is_some() {
            tracks
        } else {
            tracks.min(1)
        };
        let mixer = match settings.voices {
            Some(_) if tracks != VOICE_TRACKS => return Err(Error::NoSeparateTracks),
            voices => voices.map(VoiceMixer::new),
        };
        let tracks = if mixer.is_some() { tracks } else { written };
        let mut sound = Sound::new(written, settings.noise_reduction, mixer);
        let mut start = MediaTime(0);
        let Some(picture) = picture else {
            let mut output = Output::sound(path, settings.sound_format)?;
            for source in sources {
                let mut tracks = source.sound(tracks)?;
                let end = start.0 + source.length();
                let mut at = start.0;
                while at < end {
                    at = (at + SOUND_STEP).min(end);
                    sound.write_until(MediaTime(at), &mut tracks, &mut output)?;
                    self.report(at, total)?;
                }
                start = MediaTime(end);
            }
            sound.finish(&mut output)?;
            return output.finish();
        };

        let graphics = Graphics::open()?;
        let video = shape(picture, first.bitrate, settings.compression, settings.codec);
        let device = graphics.device();
        let by_processor = video.codec == VideoCodec::Av1 && !video.codec.works_on(device);
        let writer = if by_processor {
            MediaWriter::slow_av1(path, device, video, written)?
        } else {
            MediaWriter::mp4(path, device, video, written, Container::Plain)?
        };
        let mut output = Output::Media(writer);
        // Slightly less than a whole picture, because times in files are rounded.
        let interval = TICKS_PER_SECOND / i64::from(video.frame_rate);
        let mut next_picture = i64::MIN;
        for source in sources {
            let mut tracks = source.sound(tracks)?;
            let pictures = graphics
                .manager()
                .and_then(|manager| {
                    PictureReader::open(
                        &source.path,
                        &manager,
                        video.width,
                        video.height,
                        source.start,
                    )
                })
                .during("decoding the video")?;
            while let Some(picture) = pictures.next().during("decoding the video")? {
                if picture.at >= source.end {
                    break;
                }
                let at = MediaTime(start.0 + (picture.at.0 - source.start.0).max(0));
                // Seeking lands before the start, and lower rates skip pictures.
                if picture.at.0 + interval / 2 < source.start.0 || at.0 < next_picture {
                    continue;
                }
                next_picture = at.0 + interval * 3 / 4;
                if let Output::Media(writer) = &mut output {
                    while writer.write_picture(at, |target| graphics.copy(&picture, target))?
                        == Delivery::Dropped
                    {
                        self.check()?;
                        thread::sleep(Duration::from_millis(1));
                    }
                }
                sound.write_until(at, &mut tracks, &mut output)?;
                self.report(at.0, total)?;
            }
            start = MediaTime(start.0 + source.length());
            sound.write_until(start, &mut tracks, &mut output)?;
        }
        sound.finish(&mut output)?;
        output.finish()
    }

    fn check(&self) -> Result<(), Error> {
        if self.cancelled.load(Ordering::Relaxed) {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }

    fn report(&self, done: i64, total: i64) -> Result<(), Error> {
        let thousandths = u32::try_from(done * 1_000 / total.max(1)).unwrap_or(0);
        self.progress.store(thousandths, Ordering::Relaxed);
        self.check()
    }
}

/// A clip with the facts needed to read it.
#[derive(Debug)]
struct Source {
    path: PathBuf,
    start: MediaTime,
    end: MediaTime,
    format: MediaFormat,
    /// Average bits per second of the pictures.
    bitrate: u64,
}

impl Source {
    fn open(clip: &Clip) -> Result<Self, Error> {
        let format = describe(&clip.path)?;
        let ticks = |time: Duration| i64::try_from(time.as_nanos() / 100).unwrap_or(i64::MAX);
        let (start, end) = (MediaTime(ticks(clip.start)), MediaTime(ticks(clip.end)));
        if start >= end {
            return Err(Error::EmptyClip);
        }
        let bytes = std::fs::metadata(&clip.path).map_or(0, |file| file.len());
        let seconds = format.duration.max(clip.end).as_secs_f64().max(0.1);
        let sound = SOUND_BITRATE * format.audio_tracks as u64;
        let bitrate = (bytes as f64 * 8.0 / seconds) as u64;
        Ok(Self {
            path: clip.path.clone(),
            start,
            end,
            format,
            bitrate: bitrate.saturating_sub(sound),
        })
    }

    fn length(&self) -> i64 {
        self.end.0 - self.start.0
    }

    /// Opens the first `count` sound tracks; missing ones stay silent.
    fn sound(&self, count: usize) -> Result<Vec<ClipSound>, Error> {
        (0..count)
            .map(|track| {
                let reader = (track < self.format.audio_tracks)
                    .then(|| SoundReader::open(&self.path, track, self.start))
                    .transpose()
                    .during("decoding the sound")?;
                Ok(ClipSound {
                    reader,
                    start: self.start,
                    pending: VecDeque::new(),
                    started: false,
                })
            })
            .collect()
    }
}

/// Keeps separate tracks only if every clip has the same ones.
fn track_count(sources: &[Source]) -> usize {
    let counts = || sources.iter().map(|source| source.format.audio_tracks);
    let most = counts().max().unwrap_or(0);
    if counts().all(|count| count == most) {
        most
    } else {
        most.min(1)
    }
}

fn shape(
    picture: PictureFormat,
    bitrate: u64,
    compression: Compression,
    codec: VideoCodec,
) -> VideoFormat {
    let PictureFormat {
        mut width,
        mut height,
        mut frame_rate,
    } = picture;
    if compression == Compression::Strong {
        frame_rate = frame_rate.min(STRONG_FRAME_RATE);
        if height > STRONG_HEIGHT {
            width = width * STRONG_HEIGHT / height;
            height = STRONG_HEIGHT;
        }
    }
    // H.264 stores colour for pairs of pixels, so both sides must be even.
    (width, height) = (width & !1, height & !1);
    let standard = u64::from(Quality::Standard.bitrate(width, height, frame_rate));
    let bitrate = match compression {
        // Encoding again needs some room to look the same.
        Compression::None => bitrate.saturating_mul(3) / 2,
        Compression::Medium => (bitrate / 2).min(standard),
        Compression::Strong => (bitrate / 4).min(standard),
    };
    let bitrate = bitrate.saturating_mul(codec.percent_of_h264().into()) / 100;
    VideoFormat {
        width,
        height,
        frame_rate,
        bitrate: u32::try_from(bitrate.clamp(MIN_BITRATE, 240_000_000))
            .expect("clamped to the u32 range"),
        finest_quantizer: None,
        codec,
    }
}

/// One sound track of a clip, starting exactly at the start of the clip.
#[derive(Debug)]
struct ClipSound {
    reader: Option<SoundReader>,
    start: MediaTime,
    pending: VecDeque<f32>,
    started: bool,
}

impl ClipSound {
    /// The next `frames` frames, with silence after the end of the track.
    fn take(&mut self, frames: usize) -> Result<Vec<f32>, Error> {
        let wanted = frames * CHANNELS;
        while self.pending.len() < wanted {
            let Some(reader) = &self.reader else { break };
            let Some((at, samples)) = reader.next().during("decoding the sound")? else {
                self.reader = None;
                break;
            };
            let mut samples = samples.as_slice();
            if !self.started {
                // Seeking lands before the start, so drop what comes first.
                let early = frames_at(MediaTime((self.start.0 - at.0).max(0)));
                let early = usize::try_from(early).unwrap_or(usize::MAX);
                if early >= samples.len() / CHANNELS {
                    continue;
                }
                let late = frames_at(MediaTime((at.0 - self.start.0).max(0)));
                let silence = usize::try_from(late)
                    .unwrap_or(0)
                    .min(SAMPLE_RATE as usize * 60);
                self.pending.resize(silence * CHANNELS, 0.0);
                samples = &samples[early * CHANNELS..];
                self.started = true;
            }
            self.pending.extend(samples);
        }
        let available = wanted.min(self.pending.len());
        let mut samples: Vec<f32> = self.pending.drain(..available).collect();
        samples.resize(wanted, 0.0);
        Ok(samples)
    }
}

/// The sound tracks of the new file.
#[derive(Debug)]
struct Sound {
    tracks: Vec<SoundTrack>,
    /// Replaces the first track with a new mix of the others.
    mixer: Option<VoiceMixer>,
    /// Frames taken from the clips so far.
    taken: u64,
}

#[derive(Debug)]
struct SoundTrack {
    denoiser: Option<Denoiser>,
    waiting: Vec<f32>,
    written: u64,
}

impl Sound {
    fn new(count: usize, noise_reduction: NoiseReduction, mixer: Option<VoiceMixer>) -> Self {
        // The mixer cleans each voice itself, and leaves the originals alone.
        let clean = noise_reduction == NoiseReduction::On && mixer.is_none();
        let tracks = (0..count).map(|index| SoundTrack {
            // With separate tracks, the second holds only what the computer played.
            denoiser: (clean && index != 1).then(Denoiser::new),
            waiting: Vec::new(),
            written: 0,
        });
        Self {
            tracks: tracks.collect(),
            mixer,
            taken: 0,
        }
    }

    fn write_until(
        &mut self,
        end: MediaTime,
        clip: &mut [ClipSound],
        output: &mut Output,
    ) -> Result<(), Error> {
        let end = frames_at(end);
        let frames = usize::try_from(end.saturating_sub(self.taken)).unwrap_or(0);
        self.taken += frames as u64;
        let mut sounds: Vec<Vec<f32>> = clip
            .iter_mut()
            .map(|source| source.take(frames))
            .collect::<Result<_, _>>()?;
        if let (Some(mixer), [mix, system, microphone]) = (&mut self.mixer, sounds.as_mut_slice()) {
            *mix = mixer.mix(system, microphone);
        }
        for (index, (track, mut samples)) in self.tracks.iter_mut().zip(sounds).enumerate() {
            if let Some(denoiser) = &mut track.denoiser {
                denoiser.process(&mut samples);
            }
            track.waiting.extend(samples);
            let whole = track.waiting.len() - track.waiting.len() % (CHUNK * CHANNELS);
            let ready: Vec<f32> = track.waiting.drain(..whole).collect();
            for chunk in ready.as_chunks::<{ CHUNK * CHANNELS }>().0 {
                track.write(index, chunk, output)?;
            }
        }
        Ok(())
    }

    fn finish(self, output: &mut Output) -> Result<(), Error> {
        for (index, mut track) in self.tracks.into_iter().enumerate() {
            let rest = std::mem::take(&mut track.waiting);
            if !rest.is_empty() {
                track.write(index, &rest, output)?;
            }
        }
        Ok(())
    }
}

impl SoundTrack {
    fn write(&mut self, index: usize, samples: &[f32], output: &mut Output) -> Result<(), Error> {
        let at = time_of(self.written);
        self.written += (samples.len() / CHANNELS) as u64;
        let duration = MediaTime(time_of(self.written).0 - at.0);
        output.write_audio(index, at, duration, &to_pcm16(samples))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_STAGING, ID3D11Texture2D,
    };

    use super::*;
    use crate::media_reader::Picture;
    use crate::{MediaInfo, Treatment, Volume};

    const FULL_HD: PictureFormat = PictureFormat {
        width: 1920,
        height: 1080,
        frame_rate: 60,
    };

    #[test]
    fn compression_lowers_bitrate_and_size() {
        let shape = |compression| shape(FULL_HD, 8_000_000, compression, VideoCodec::H264);
        assert_eq!(shape(Compression::None).bitrate, 12_000_000);
        assert_eq!(shape(Compression::Medium).bitrate, 4_000_000);
        let strong = shape(Compression::Strong);
        assert_eq!(
            (strong.width, strong.height, strong.frame_rate),
            (1280, 720, 30)
        );
        assert!(strong.bitrate <= 2_000_000);
    }

    #[test]
    fn small_pictures_are_not_enlarged() {
        let small = PictureFormat {
            width: 627,
            height: 471,
            frame_rate: 24,
        };
        let strong = shape(small, 0, Compression::Strong, VideoCodec::H264);
        assert_eq!(
            (strong.width, strong.height, strong.frame_rate),
            (626, 470, 24)
        );
        assert_eq!(u64::from(strong.bitrate), MIN_BITRATE);
    }

    const PICTURE: VideoFormat = VideoFormat {
        width: 320,
        height: 240,
        frame_rate: 30,
        bitrate: 1_000_000,
        finest_quantizer: None,
        codec: VideoCodec::H264,
    };

    fn fill(texture: &ID3D11Texture2D, value: u8) {
        let pixels = vec![value; (PICTURE.width * PICTURE.height * 4) as usize];
        // SAFETY: the texture has the size of `PICTURE`, with four bytes per pixel.
        unsafe {
            let context = texture
                .GetDevice()
                .and_then(|device| device.GetImmediateContext())
                .expect("the device is alive");
            context.UpdateSubresource(
                texture,
                0,
                None,
                pixels.as_ptr().cast(),
                PICTURE.width * 4,
                0,
            );
        }
    }

    /// Brightness of the first pixel.
    fn brightness(picture: &Picture) -> u8 {
        let mut description = D3D11_TEXTURE2D_DESC::default();
        let (mut staging, mut mapped) = (None, D3D11_MAPPED_SUBRESOURCE::default());
        // SAFETY: the staging texture copies the size and format of the picture, the output
        // pointers are valid, and a mapped texture has at least one pixel.
        unsafe {
            picture.texture.GetDesc(&mut description);
            description.ArraySize = 1;
            description.Usage = D3D11_USAGE_STAGING;
            description.BindFlags = 0;
            description.MiscFlags = 0;
            description.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0.cast_unsigned();
            let device = picture.texture.GetDevice().expect("the device is alive");
            let context = device.GetImmediateContext().expect("the device is alive");
            device
                .CreateTexture2D(&description, None, Some(&mut staging))
                .expect("room for one picture");
            let staging: ID3D11Texture2D = staging.expect("a successful call returns it");
            context.CopySubresourceRegion(
                &staging,
                0,
                0,
                0,
                0,
                &picture.texture,
                picture.index,
                None,
            );
            context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("a staging texture can be read");
            *mapped.pData.cast::<u8>()
        }
    }

    /// Writes four seconds: black and silent, then white and loud after two seconds.
    fn write_sample(path: &Path, graphics: &Graphics) {
        let mut writer =
            MediaWriter::mp4(path, graphics.device(), PICTURE, 1, Container::Fragmented)
                .expect("an encoder");
        // Alternating, because the encoder waits for sound that belongs to its pictures.
        for frame in 0..120_u64 {
            let at = MediaTime(frame.cast_signed() * TICKS_PER_SECOND / 30);
            let loud = frame >= 60;
            while writer
                .write_picture(at, |texture| fill(texture, if loud { 255 } else { 0 }))
                .expect("a picture")
                == Delivery::Dropped
            {
                thread::sleep(Duration::from_millis(1));
            }
            let samples: Vec<f32> = (0..1_600)
                .flat_map(|index| {
                    let wave = (index as f32 * 0.1).sin() * 0.5;
                    [if loud { wave } else { 0.0 }; CHANNELS]
                })
                .collect();
            let (at, end) = (time_of(frame * 1_600), time_of((frame + 1) * 1_600));
            writer
                .write_audio(0, at, MediaTime(end.0 - at.0), &to_pcm16(&samples))
                .expect("sound");
        }
        writer.finish().expect("a finished file");
    }

    #[test]
    fn voices_are_mixed_again_and_stay_available() {
        let folder =
            std::env::temp_dir().join(format!("cadrage-test-{}-voices", std::process::id()));
        std::fs::create_dir_all(&folder).expect("a temporary folder");
        let (sample, result) = (folder.join("sample.mp4"), folder.join("result.mp4"));
        let _platform = MediaPlatform::start().expect("Media Foundation");
        let graphics = Graphics::open().expect("a graphics card");
        let mut writer = MediaWriter::mp4(
            &sample,
            graphics.device(),
            PICTURE,
            VOICE_TRACKS,
            Container::Fragmented,
        )
        .expect("an encoder");
        for frame in 0..60_u64 {
            let picture_at = MediaTime(frame.cast_signed() * TICKS_PER_SECOND / 30);
            while writer
                .write_picture(picture_at, |texture| fill(texture, 0))
                .expect("a picture")
                == Delivery::Dropped
            {
                thread::sleep(Duration::from_millis(1));
            }
            let (at, end) = (time_of(frame * 1_600), time_of((frame + 1) * 1_600));
            for (track, peak) in [0.1, 0.2, 0.3].into_iter().enumerate() {
                let samples: Vec<f32> = (0..1_600)
                    .flat_map(|index| {
                        let position = (frame * 1_600 + index) as f32;
                        [(position * 0.05).sin() * peak; CHANNELS]
                    })
                    .collect();
                writer
                    .write_audio(track, at, MediaTime(end.0 - at.0), &to_pcm16(&samples))
                    .expect("sound");
            }
        }
        writer.finish().expect("a finished file");

        let gain = |gain| Treatment {
            volume: Volume::Gain(gain),
            ..Treatment::default()
        };
        Export::start(ExportSettings {
            clips: vec![Clip {
                path: sample.clone(),
                start: Duration::ZERO,
                end: Duration::from_secs(2),
            }],
            output: result.clone(),
            sound_format: AudioFormat::default(),
            compression: Compression::None,
            codec: VideoCodec::H264,
            noise_reduction: NoiseReduction::Off,
            voices: Some(Voices {
                system: gain(2.5),
                microphone: gain(0.0),
            }),
            pictures: Pictures::Keep,
        })
        .and_then(Export::wait)
        .expect("an export");

        for (path, expected) in [(&sample, [0.1, 0.2, 0.3]), (&result, [0.5, 0.2, 0.3])] {
            let tracks = MediaInfo::read(path).expect("a readable file").audio_tracks;
            assert_eq!(tracks.len(), VOICE_TRACKS);
            for (track, expected) in tracks.iter().zip(expected) {
                assert!(
                    (track.peak / expected - 1.0).abs() < 0.15,
                    "{tracks:?} in {path:?}"
                );
            }
        }
        std::fs::remove_dir_all(&folder).expect("the test files can be removed");
    }

    /// Times in seconds at which the values of `levels` cross one half.
    fn changes(levels: impl Iterator<Item = (f64, bool)>) -> Vec<f64> {
        let mut last = false;
        levels
            .filter_map(|(at, high)| (std::mem::replace(&mut last, high) != high).then_some(at))
            .collect()
    }

    #[test]
    fn joined_parts_keep_pictures_and_sound_together() {
        check_joined_parts(VideoCodec::H264);
    }

    #[test]
    fn av1_works_on_every_computer() {
        check_joined_parts(VideoCodec::Av1);
    }

    fn check_joined_parts(codec: VideoCodec) {
        let name = format!("cadrage-test-{}-{codec:?}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&folder).expect("a temporary folder");
        let (sample, result) = (folder.join("sample.mp4"), folder.join("result.mp4"));
        let _platform = MediaPlatform::start().expect("Media Foundation");
        let graphics = Graphics::open().expect("a graphics card");
        write_sample(&sample, &graphics);

        let clip = |start, end| Clip {
            path: sample.clone(),
            start: Duration::from_millis(start),
            end: Duration::from_millis(end),
        };
        Export::start(ExportSettings {
            clips: vec![clip(1_300, 3_000), clip(1_700, 2_500)],
            output: result.clone(),
            sound_format: AudioFormat::default(),
            compression: Compression::None,
            codec,
            noise_reduction: NoiseReduction::Off,
            voices: None,
            pictures: Pictures::Keep,
        })
        .and_then(Export::wait)
        .expect("an export");

        let manager = graphics.manager().expect("a device manager");
        let pictures = PictureReader::open(&result, &manager, 320, 240, MediaTime(0))
            .expect("a readable result");
        let mut levels = Vec::new();
        while let Some(picture) = pictures.next().expect("a picture") {
            levels.push((
                picture.at.to_duration().as_secs_f64(),
                brightness(&picture) > 127,
            ));
        }
        let sound = SoundReader::open(&result, 0, MediaTime(0)).expect("readable sound");
        let mut loud = Vec::new();
        while let Some((at, samples)) = sound.next().expect("sound") {
            // Blocks of 5 ms are longer than one wave of the tone.
            for (block, samples) in samples.chunks(240 * CHANNELS).enumerate() {
                let at = at.to_duration().as_secs_f64() + block as f64 * 0.005;
                loud.push((at, samples.iter().any(|sample| sample.abs() > 0.25)));
            }
        }
        drop((pictures, sound));
        std::fs::remove_dir_all(&folder).expect("the test files are closed");

        // White from 0.7 s, black where the second part starts, white 0.3 s later.
        let expected = [0.7, 1.7, 2.0];
        for (name, found, tolerance) in [
            ("pictures", changes(levels.into_iter()), 0.034),
            (
                "sound",
                changes(loud.into_iter().filter(|(at, _)| *at < 2.45)),
                0.03,
            ),
        ] {
            assert_eq!(found.len(), expected.len(), "{name} changed at {found:?}");
            for (found, expected) in found.iter().zip(expected) {
                assert!(
                    (found - expected).abs() <= tolerance,
                    "{name}: {found} instead of {expected}"
                );
            }
        }
    }
}
