use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::audio_capture::{AudioCapture, AudioPacket};
use crate::audio_track::{
    CHANNELS, TrackBuffer, VOICE_TRACKS, frames_at, mix_into, time_of, to_pcm16,
};
use crate::error::PlatformContext as _;
use crate::input_display::InputOverlay;
use crate::limiter::Limiter;
use crate::media_writer::{Container, Delivery, MediaWriter, VideoFormat};
use crate::output::{self, Output};
use crate::peaks::Peaks;
use crate::platform::{self, CapturePriority, KeepAwake, MediaPlatform};
use crate::screen_capture::ScreenCapture;
use crate::timeline::{HostTime, MediaTime, TICKS_PER_SECOND, Timeline};
use crate::voice::Voice;
use crate::{
    Area, AudioFormat, AudioInput, AudioLayout, AudioSource, Error, Level, RecordingSettings,
    Target, VideoCodec, Volume,
};

/// Frame rates the engine accepts.
const FRAME_RATES: std::ops::RangeInclusive<u32> = 1..=240;
/// How long to wait for sound before treating it as silence, in ticks (200 ms).
const AUDIO_DELAY: i64 = TICKS_PER_SECOND / 5;
/// Audio frames per write; matches the AAC frame size.
const AUDIO_CHUNK: usize = 1_024;
/// Longest sleep between two rounds of work, which bounds the response to commands.
const MAX_SLEEP: Duration = Duration::from_millis(10);

/// What was recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    /// The finished file.
    pub path: PathBuf,
    /// Length of the recording, without pauses.
    pub duration: Duration,
    /// Pictures written to the file.
    pub frames_written: u64,
    /// Pictures lost because the computer could not keep up.
    pub frames_dropped: u64,
}

#[derive(Debug)]
enum Command {
    Begin,
    Pause,
    Resume,
    SetLevel(AudioSource, Level),
    AddInput(AudioSource, AudioInput, AudioCapture),
    Stop,
}

/// A recording in progress.
///
/// Dropping it stops the recording and keeps the file; call [`Recording::stop`] to
/// learn about problems.
#[derive(Debug)]
pub struct Recording {
    commands: Sender<Command>,
    elapsed: Arc<AtomicI64>,
    peaks: Arc<Peaks>,
    /// For inputs that join later.
    packets: Sender<AudioPacket>,
    worker: Option<JoinHandle<Result<Summary, Error>>>,
}

impl Recording {
    /// Starts recording and returns once the screen and audio devices are running.
    ///
    /// # Errors
    ///
    /// Fails if the settings are invalid, the output file exists or cannot be created,
    /// or a device or the encoder cannot be opened.
    pub fn start(settings: RecordingSettings) -> Result<Self, Error> {
        let recording = Self::prepare(settings)?;
        recording.begin();
        Ok(recording)
    }

    /// Opens every device and waits for [`Recording::begin`].
    ///
    /// Opening takes a second or two, so interfaces can hide it behind a countdown.
    /// Stopping before it begins removes the output file.
    ///
    /// # Errors
    ///
    /// Fails for the same reasons as [`Recording::start`].
    pub fn prepare(settings: RecordingSettings) -> Result<Self, Error> {
        if !FRAME_RATES.contains(&settings.frame_rate) {
            return Err(Error::UnsupportedFrameRate(settings.frame_rate));
        }
        let (commands, inbox) = mpsc::channel();
        let (ready, started) = mpsc::channel();
        let elapsed = Arc::new(AtomicI64::new(0));
        let progress = Arc::clone(&elapsed);
        let peaks = Arc::new(Peaks::default());
        let heard = Arc::clone(&peaks);
        let (packets, sound) = mpsc::channel();
        let inputs = packets.clone();
        let worker = thread::Builder::new()
            .name("recording".to_owned())
            .spawn(move || {
                let _platform = MediaPlatform::start()?;
                let _awake = KeepAwake::request();
                let _priority = CapturePriority::request();
                let session = Session::open(settings, progress, heard, &inputs, sound)?;
                // The receiver only disappears if the caller is gone too.
                let _ = ready.send(());
                session.run(&inbox)
            })
            .map_err(|error| Error::Platform {
                action: "starting the recording thread",
                source: error.into(),
            })?;
        if started.recv().is_err() {
            // The worker ended before it was ready, so its result says why.
            return Err(match worker.join() {
                Ok(Err(error)) => error,
                Ok(Ok(_)) | Err(_) => Error::WorkerLost,
            });
        }
        Ok(Self {
            commands,
            elapsed,
            peaks,
            packets,
            worker: Some(worker),
        })
    }

    /// Starts the prepared recording immediately.
    pub fn begin(&self) {
        self.send(Command::Begin);
    }

    /// Length recorded so far, without pauses.
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        MediaTime(self.elapsed.load(Ordering::Relaxed)).to_duration()
    }

    /// Pauses the recording; the paused time is left out of the file.
    pub fn pause(&self) {
        self.send(Command::Pause);
    }

    /// Continues after a pause.
    pub fn resume(&self) {
        self.send(Command::Resume);
    }

    /// Changes the volume of an input while recording.
    pub fn set_level(&self, source: AudioSource, level: Level) {
        self.send(Command::SetLevel(source, level));
    }

    /// Adds an input that was off when the recording started.
    ///
    /// Returns at once, because opening a device can take a second. `done` is called on
    /// another thread with the result. An input that is already recorded is not replaced.
    pub fn add_input(
        &self,
        source: AudioSource,
        input: AudioInput,
        done: impl FnOnce(Result<(), Error>) + Send + 'static,
    ) {
        let commands = self.commands.clone();
        let packets = self.packets.clone();
        thread::spawn(move || {
            let opened = AudioCapture::start(source, &input, packets).map(|capture| {
                let command = Command::AddInput(source, input, capture);
                if commands.send(command).is_err() {
                    tracing::debug!("the recording already ended");
                }
            });
            done(opened);
        });
    }

    /// The loudest sample of an input since the last call, before its volume is applied.
    #[must_use]
    pub fn take_peak(&self, source: AudioSource) -> f32 {
        self.peaks.take(source)
    }

    /// Whether the recording ended by itself, for example because the disk is full or
    /// the recorded window closed. [`Recording::stop`] then returns the result.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Stops recording and finishes the file.
    ///
    /// # Errors
    ///
    /// Returns the problem that ended the recording early, if any. What was recorded
    /// before it usually remains playable. Returns [`Error::NeverBegan`] if
    /// [`Recording::begin`] was not called.
    pub fn stop(mut self) -> Result<Summary, Error> {
        self.send(Command::Stop);
        let worker = self.worker.take().ok_or(Error::WorkerLost)?;
        worker.join().map_err(|_| Error::WorkerLost)?
    }

    fn send(&self, command: Command) {
        if self.commands.send(command).is_err() {
            tracing::debug!("the recording already ended");
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        // The worker finishes the file by itself; waiting here could block the interface.
        if self.worker.is_some() {
            self.send(Command::Stop);
        }
    }
}

#[derive(Debug)]
struct Input {
    source: AudioSource,
    level: Level,
    buffer: TrackBuffer,
    voice: Voice,
    _capture: AudioCapture,
}

impl Input {
    fn new(
        source: AudioSource,
        input: &AudioInput,
        buffer: TrackBuffer,
        capture: AudioCapture,
    ) -> Self {
        Self {
            source,
            level: input.level,
            buffer,
            voice: Voice::new(input.treatment),
            _capture: capture,
        }
    }
}

/// The state owned by the recording thread.
#[derive(Debug)]
struct Session {
    path: PathBuf,
    /// `None` records only sound.
    screen: Option<ScreenCapture>,
    /// Draws keys and clicks onto the pictures.
    overlay: Option<InputOverlay>,
    output: Output,
    inputs: Vec<Input>,
    packets: Receiver<AudioPacket>,
    peaks: Arc<Peaks>,
    /// Needed once a volume is changed automatically.
    limiter: Option<Limiter>,
    layout: AudioLayout,
    timeline: Timeline,
    progress: Arc<AtomicI64>,
    frame_rate: u32,
    next_frame: u64,
    audio_written: u64,
    frames_written: u64,
    frames_dropped: u64,
}

impl Session {
    fn open(
        mut settings: RecordingSettings,
        progress: Arc<AtomicI64>,
        peaks: Arc<Peaks>,
        sender: &Sender<AudioPacket>,
        packets: Receiver<AudioPacket>,
    ) -> Result<Self, Error> {
        let screen = match settings.target {
            Target::Sound(_) => None,
            _ => Some(ScreenCapture::start(
                &settings.target,
                settings.cursor,
                settings.frame_rate,
                settings.engine,
            )?),
        };
        if let Some(screen) = &screen
            && screen.width().min(screen.height()) < Area::MIN_SIDE
        {
            return Err(Error::InvalidArea);
        }

        let mut inputs = Vec::new();
        let mut limiter = None;
        for (source, input) in [
            (AudioSource::System, settings.system_audio.take()),
            (AudioSource::Microphone, settings.microphone.take()),
        ] {
            let Some(input) = input else { continue };
            let capture = AudioCapture::start(source, &input, sender.clone())?;
            if input.treatment.volume == Volume::Automatic {
                limiter = Some(Limiter::default());
            }
            inputs.push(Input::new(source, &input, TrackBuffer::default(), capture));
        }
        if screen.is_none() && inputs.is_empty() {
            return Err(Error::NothingToRecord);
        }
        // Sound files hold a single track.
        let layout = if screen.is_some() {
            settings.audio_layout
        } else {
            AudioLayout::Mixed
        };
        let tracks = match layout {
            // Tracks cannot be added later, so there is one even if no input is on yet.
            AudioLayout::Mixed => 1,
            AudioLayout::MixedAndSeparate => VOICE_TRACKS,
        };

        let overlay = match &screen {
            Some(screen) => {
                InputOverlay::new(std::mem::take(&mut settings.input_display), screen.height())
                    .during("preparing the key display")?
            }
            None => None,
        };

        // Created last, so a missing device does not leave an empty file behind.
        output::reserve(&settings.output)?;
        let output = open_output(&settings, screen.as_ref(), tracks)
            .inspect_err(|_| output::remove(&settings.output))?;
        Ok(Self {
            path: settings.output,
            screen,
            overlay,
            output,
            inputs,
            packets,
            peaks,
            limiter,
            layout,
            timeline: Timeline::new(platform::now()),
            progress,
            frame_rate: settings.frame_rate,
            next_frame: 0,
            audio_written: 0,
            frames_written: 0,
            frames_dropped: 0,
        })
    }

    fn run(mut self, inbox: &Receiver<Command>) -> Result<Summary, Error> {
        if !self.wait_for_begin(inbox) {
            let path = self.path.clone();
            // The file can only be removed once the writer lets go of it.
            drop(self);
            output::remove(&path);
            return Err(Error::NeverBegan);
        }
        while !self.screen.as_ref().is_some_and(ScreenCapture::is_closed) {
            match inbox.try_recv() {
                Ok(Command::Begin) | Err(TryRecvError::Empty) => {}
                Ok(Command::Stop) | Err(TryRecvError::Disconnected) => break,
                Ok(Command::Pause) => self.timeline.pause(platform::now()),
                Ok(Command::Resume) => self.timeline.resume(platform::now()),
                Ok(Command::SetLevel(source, level)) => {
                    self.set_level(source, level);
                }
                Ok(Command::AddInput(source, input, capture)) => {
                    self.add_input(source, &input, capture);
                }
            }
            self.write_due_picture()?;
            self.collect_audio();
            let audible = HostTime(platform::now().0 - AUDIO_DELAY);
            self.write_audio_until(self.timeline.elapsed(audible))?;
            let elapsed = self.timeline.elapsed(platform::now());
            self.progress.store(elapsed.0, Ordering::Relaxed);
            thread::sleep(self.until_next_picture().min(MAX_SLEEP));
        }
        self.finish()
    }

    /// Returns whether the recording should begin.
    fn wait_for_begin(&mut self, inbox: &Receiver<Command>) -> bool {
        loop {
            match inbox.recv_timeout(MAX_SLEEP) {
                Ok(Command::Begin) => break,
                Err(RecvTimeoutError::Timeout) => {
                    // Not recorded yet, but the interface shows how loud it is.
                    for packet in self.packets.try_iter() {
                        self.peaks.listen(&packet);
                    }
                }
                Ok(Command::AddInput(source, input, capture)) => {
                    self.add_input(source, &input, capture);
                }
                Ok(Command::SetLevel(source, level)) => self.set_level(source, level),
                Ok(Command::Pause | Command::Resume) => {}
                Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => return false,
            }
        }
        // Sound from before this moment is dropped when it is matched to the timeline.
        self.timeline = Timeline::new(platform::now());
        true
    }

    fn set_level(&mut self, source: AudioSource, level: Level) {
        if let Some(input) = self.inputs.iter_mut().find(|i| i.source == source) {
            input.level = level;
        }
    }

    fn add_input(&mut self, source: AudioSource, input: &AudioInput, capture: AudioCapture) {
        if self.inputs.iter().any(|input| input.source == source) {
            return;
        }
        tracing::info!(%source, "an input joins the recording");
        if input.treatment.volume == Volume::Automatic {
            self.limiter.get_or_insert_default();
        }
        self.inputs.push(Input::new(
            source,
            input,
            TrackBuffer::starting_at(self.audio_written),
            capture,
        ));
    }

    fn finish(mut self) -> Result<Summary, Error> {
        let end = self.timeline.elapsed(platform::now());
        // Sound from the last moments is still on its way.
        thread::sleep(Duration::from_nanos(AUDIO_DELAY.unsigned_abs() * 100));
        self.collect_audio();
        self.write_audio_until(end)?;
        self.output.finish()?;
        Ok(Summary {
            path: self.path,
            duration: end.to_duration(),
            frames_written: self.frames_written,
            frames_dropped: self.frames_dropped,
        })
    }

    fn until_next_picture(&self) -> Duration {
        if self.timeline.is_paused() || self.screen.is_none() {
            return MAX_SLEEP;
        }
        let elapsed = self.timeline.elapsed(platform::now());
        MediaTime(picture_time(self.next_frame, self.frame_rate).0 - elapsed.0).to_duration()
    }

    fn write_due_picture(&mut self) -> Result<(), Error> {
        let (Some(screen), Output::Media(writer)) = (&mut self.screen, &mut self.output) else {
            return Ok(());
        };
        let elapsed = self.timeline.elapsed(platform::now());
        if let Some(overlay) = &mut self.overlay {
            overlay.watch();
        }
        if self.timeline.is_paused() || elapsed < picture_time(self.next_frame, self.frame_rate) {
            return Ok(());
        }
        if !screen.refresh()? {
            return Ok(());
        }
        // After a delay, continue with the current picture instead of catching up.
        let current =
            i128::from(elapsed.0) * i128::from(self.frame_rate) / i128::from(TICKS_PER_SECOND);
        let frame = u64::try_from(current).unwrap_or(0).max(self.next_frame);
        if self.frames_written > 0 {
            self.frames_dropped += frame - self.next_frame;
        }
        let at = picture_time(frame, self.frame_rate);
        match writer.write_picture(at, |picture| {
            screen.copy_to(picture);
            if let Some(overlay) = &self.overlay
                && let Err(error) = overlay.paint(picture, screen.desktop_origin())
            {
                tracing::warn!(%error, "keys and clicks are missing in a picture");
            }
        })? {
            Delivery::Written => self.frames_written += 1,
            Delivery::Dropped => self.frames_dropped += 1,
        }
        self.next_frame = frame + 1;
        Ok(())
    }

    fn collect_audio(&mut self) {
        for packet in self.packets.try_iter() {
            self.peaks.listen(&packet);
            let input = self.inputs.iter_mut().find(|i| i.source == packet.source);
            if let Some(input) = input
                && let Some(at) = self.timeline.position(packet.captured_at)
            {
                input.buffer.push(at, &packet.samples);
            }
        }
    }

    fn write_audio_until(&mut self, end: MediaTime) -> Result<(), Error> {
        let end = frames_at(end);
        while self.audio_written + AUDIO_CHUNK as u64 <= end {
            let at = time_of(self.audio_written);
            self.audio_written += AUDIO_CHUNK as u64;
            let duration = MediaTime(time_of(self.audio_written).0 - at.0);

            let mut mix = vec![0.0; AUDIO_CHUNK * CHANNELS];
            let mut originals = [mix.clone(), mix.clone()];
            for input in &mut self.inputs {
                let mut samples = input.buffer.take(AUDIO_CHUNK);
                // Whoever mutes the microphone does not want to be heard on any track.
                if !input.level.muted {
                    let original = match input.source {
                        AudioSource::System => &mut originals[0],
                        AudioSource::Microphone => &mut originals[1],
                    };
                    original.copy_from_slice(&samples);
                }
                input.voice.process(&mut samples);
                mix_into(&mut mix, &samples, input.level.factor());
            }
            if let Some(limiter) = &mut self.limiter {
                limiter.process(&mut mix);
            }
            if self.layout == AudioLayout::MixedAndSeparate {
                for (index, original) in originals.iter().enumerate() {
                    self.output
                        .write_audio(index + 1, at, duration, &to_pcm16(original))?;
                }
            }
            self.output.write_audio(0, at, duration, &to_pcm16(&mix))?;
        }
        Ok(())
    }
}

/// Position of a picture in the file.
fn picture_time(frame: u64, frame_rate: u32) -> MediaTime {
    let ticks = i128::from(frame) * i128::from(TICKS_PER_SECOND) / i128::from(frame_rate);
    MediaTime(i64::try_from(ticks).unwrap_or(i64::MAX))
}

fn open_output(
    settings: &RecordingSettings,
    screen: Option<&ScreenCapture>,
    tracks: usize,
) -> Result<Output, Error> {
    let path = &settings.output;
    let Some(screen) = screen else {
        let format = match settings.target {
            Target::Sound(format) => format,
            _ => AudioFormat::default(),
        };
        return Output::sound(path, format);
    };
    let (width, height) = (screen.width(), screen.height());
    let video = VideoFormat {
        width,
        height,
        frame_rate: settings.frame_rate,
        bitrate: settings.quality.bitrate(width, height, settings.frame_rate) / 100
            * settings.codec.percent_of_h264(),
        finest_quantizer: Some(settings.quality.finest_quantizer()),
        codec: settings.codec,
    };
    let container = match settings.codec {
        VideoCodec::H264 => Container::Fragmented,
        // Windows refuses to write these in fragments.
        VideoCodec::H265 | VideoCodec::Av1 => Container::Plain,
    };
    MediaWriter::mp4(path, screen.device(), video, tracks, container).map(Output::Media)
}
