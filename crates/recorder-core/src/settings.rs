use std::fmt;
use std::path::PathBuf;

use crate::{AppWindow, InputDisplay, Monitor, VideoCodec};

/// Everything needed to start a recording.
#[derive(Debug, Clone)]
pub struct RecordingSettings {
    /// Where to write the file: an MP4, or the format of [`Target::Sound`]. The file must not exist yet.
    pub output: PathBuf,
    /// What to record.
    pub target: Target,
    /// Frames per second, from 1 to 240.
    pub frame_rate: u32,
    /// Picture quality, which sets the video bitrate.
    pub quality: Quality,
    /// How the pictures are compressed. Only H.264 files survive a crash of the computer.
    pub codec: VideoCodec,
    /// What draws and compresses the pictures. The processor writes only H.264.
    pub engine: Engine,
    /// Whether the mouse cursor appears in the video.
    pub cursor: Cursor,
    /// Which keys and clicks appear in the video.
    pub input_display: InputDisplay,
    /// System audio input; `None` leaves it out.
    pub system_audio: Option<AudioInput>,
    /// Microphone input; `None` leaves it out.
    pub microphone: Option<AudioInput>,
    /// How the inputs are arranged into audio tracks.
    pub audio_layout: AudioLayout,
}

impl RecordingSettings {
    /// Records the primary monitor at 60 fps with system audio and no microphone.
    #[must_use]
    pub fn new(output: PathBuf) -> Self {
        Self {
            output,
            target: Target::PrimaryMonitor,
            frame_rate: 60,
            quality: Quality::default(),
            codec: VideoCodec::default(),
            engine: Engine::default(),
            cursor: Cursor::default(),
            input_display: InputDisplay::default(),
            system_audio: Some(AudioInput::default()),
            microphone: None,
            audio_layout: AudioLayout::default(),
        }
    }
}

/// What to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The main display, whichever it is when recording starts.
    PrimaryMonitor,
    /// A whole display.
    Monitor(Monitor),
    /// Several displays in one picture, arranged as on the desktop.
    Monitors(Vec<Monitor>),
    /// Part of a display.
    Region(Monitor, Area),
    /// One window, wherever it moves. The recording ends when it closes.
    Window(AppWindow),
    /// No picture, only the mixed sound.
    Sound(AudioFormat),
}

/// File type of a sound recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AudioFormat {
    /// Small files at 192 kbit/s.
    #[default]
    Mp3,
    /// Uncompressed sound for editing, about 11 MB per minute.
    Wav,
}

/// A rectangle in physical pixels, measured from the top left of its monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    /// Distance from the left edge.
    pub x: u32,
    /// Distance from the top edge.
    pub y: u32,
    /// Width of the area.
    pub width: u32,
    /// Height of the area.
    pub height: u32,
}

impl Area {
    /// Smallest side of a video, because hardware encoders accept no less.
    pub const MIN_SIDE: u32 = 160;

    pub(crate) fn fits(self, width: u32, height: u32) -> bool {
        let fits = |start: u32, length: u32, limit: u32| {
            length >= 2 && start.checked_add(length).is_some_and(|end| end <= limit)
        };
        fits(self.x, self.width, width) && fits(self.y, self.height, height)
    }
}

/// Picture quality presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Quality {
    /// Small files, visible compression in fast motion.
    Compact,
    /// A good balance for tutorials and calls.
    #[default]
    Standard,
    /// Large files for games and later editing.
    High,
}

impl Quality {
    /// Average video bitrate in bits per second for the given picture.
    pub(crate) fn bitrate(self, width: u32, height: u32, frame_rate: u32) -> u32 {
        let millibits_per_pixel: u64 = match self {
            Self::Compact => 50,
            Self::Standard => 100,
            Self::High => 200,
        };
        let pixels_per_second = u64::from(width) * u64::from(height) * u64::from(frame_rate);
        let bits = pixels_per_second * millibits_per_pixel / 1000;
        // Below 1 Mbit/s text is unreadable; above 240 Mbit/s H.264 levels run out.
        u32::try_from(bits.clamp(1_000_000, 240_000_000)).expect("clamped to the u32 range")
    }

    /// Finest quantizer (0 to 51, lower is finer) that encoders may use.
    ///
    /// Encoders otherwise spend the whole bitrate on differences nobody can see, so
    /// calm pictures would take as much room as moving ones.
    pub(crate) fn finest_quantizer(self) -> u32 {
        match self {
            Self::Compact => 24,
            Self::Standard => 20,
            Self::High => 17,
        }
    }
}

/// The part of the computer that draws and compresses the pictures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Engine {
    /// The main graphics card, or the processor if there is none.
    #[default]
    GraphicsCard,
    /// The processor, even if there is a graphics card. Slower, but independent of its driver.
    Processor,
}

/// Whether the mouse cursor is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Cursor {
    /// The cursor appears in the video.
    #[default]
    Visible,
    /// The cursor is left out.
    Hidden,
}

/// One of the two audio inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioSource {
    /// Everything the computer plays.
    System,
    /// The microphone.
    Microphone,
}

impl fmt::Display for AudioSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::System => "system",
            Self::Microphone => "microphone",
        })
    }
}

/// Device and starting volume of an audio input.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AudioInput {
    /// Device identifier; `None` follows the Windows default device.
    pub device_id: Option<String>,
    /// Starting volume.
    pub level: Level,
    /// How the sound is changed in the mix. A separate track keeps the original.
    pub treatment: Treatment,
}

/// How a sound is changed.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Treatment {
    /// Whether everything but voices is removed.
    pub noise_reduction: NoiseReduction,
    /// How loud it becomes.
    pub volume: Volume,
}

/// How loud a sound becomes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Volume {
    /// As it was.
    #[default]
    Original,
    /// Quiet voices are raised and loud ones lowered until they are about the same.
    Automatic,
    /// Linear gain: 1.0 leaves the sound unchanged.
    Gain(f32),
}

/// How the two sounds of a recording with separate tracks are changed.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Voices {
    /// What the computer played.
    pub system: Treatment,
    /// The microphone.
    pub microphone: Treatment,
}

/// Volume of an audio input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Level {
    /// Linear gain: 1.0 leaves the sound unchanged.
    pub gain: f32,
    /// Silences the input and keeps its gain for later.
    pub muted: bool,
}

impl Level {
    /// The factor to multiply samples by.
    pub(crate) fn factor(self) -> f32 {
        if self.muted || !self.gain.is_finite() {
            0.0
        } else {
            self.gain.max(0.0)
        }
    }
}

impl Default for Level {
    fn default() -> Self {
        Self {
            gain: 1.0,
            muted: false,
        }
    }
}

/// Whether everything but voices is removed from a sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NoiseReduction {
    /// The sound stays as it is.
    #[default]
    Off,
    /// Fans, hum and keyboards disappear; music suffers too.
    On,
}

/// How audio inputs become tracks in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AudioLayout {
    /// One track with every input mixed together.
    #[default]
    Mixed,
    /// The mix first, so any player works, then the original system audio and microphone.
    ///
    /// Both have their track even if they are off, because they may be turned on later.
    /// They are silent while muted. Sound files hold only the mix.
    MixedAndSeparate,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitrate_grows_with_quality_and_stays_in_range() {
        let rate = |quality: Quality| quality.bitrate(1920, 1080, 60);
        assert!(rate(Quality::Compact) < rate(Quality::Standard));
        assert!(rate(Quality::Standard) < rate(Quality::High));
        assert_eq!(Quality::Compact.bitrate(16, 16, 1), 1_000_000);
        assert_eq!(Quality::High.bitrate(7680, 4320, 240), 240_000_000);
    }

    #[test]
    fn better_quality_allows_finer_pictures() {
        assert!(Quality::High.finest_quantizer() < Quality::Standard.finest_quantizer());
        assert!(Quality::Standard.finest_quantizer() < Quality::Compact.finest_quantizer());
    }

    #[test]
    fn areas_must_fit_their_monitor() {
        let area = |x, y, width, height| {
            Area {
                x,
                y,
                width,
                height,
            }
            .fits(1920, 1080)
        };
        assert!(area(0, 0, 1920, 1080));
        assert!(area(1760, 920, 160, 160));
        assert!(!area(1, 0, 1920, 1080));
        assert!(!area(0, 0, 1, 500));
        assert!(!area(u32::MAX, 0, 200, 200));
    }

    #[test]
    fn muted_or_invalid_levels_are_silent() {
        let level = |gain, muted| Level { gain, muted }.factor();
        assert_eq!(level(0.5, false), 0.5);
        assert_eq!(level(0.5, true), 0.0);
        assert_eq!(level(-1.0, false), 0.0);
        assert_eq!(level(f32::NAN, false), 0.0);
    }
}
