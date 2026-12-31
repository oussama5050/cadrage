//! Choices that are kept between runs.

use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::Context as _;
use recorder_core::{
    Area, AudioFormat, AudioInput, AudioLayout, AudioSource, Clicks, Cursor, Engine, InputDisplay,
    KeyNames, Level, NoiseReduction, Quality, Shade, Treatment, VideoCodec, Volume,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

/// Keeps every file of the program in another folder, for testing.
const DATA_DIRECTORY_VARIABLE: &str = "CADRAGE_DATA_DIR";

/// A file with this name beside the program makes it portable.
const PORTABLE_MARKER: &str = "portable.txt";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct Preferences {
    /// `None` follows the language of Windows.
    pub language: Option<Language>,
    /// Where videos and sound go.
    pub folder: PathBuf,
    pub picture_folder: PathBuf,
    pub frame_rate: u32,
    /// Frames per second for games.
    pub game_frame_rate: u32,
    pub quality: QualityChoice,
    pub codec: CodecChoice,
    /// What records; the processor if there is no graphics card.
    pub engine: EngineChoice,
    pub show_cursor: bool,
    /// Whether shortcuts and special keys appear in the video.
    pub show_keys: bool,
    pub show_clicks: bool,
    pub click_style: ClickStyle,
    /// Seconds between pressing record and the first picture.
    pub countdown: u32,
    /// Minutes after which recordings stop by themselves; 0 is never.
    pub stop_after: u32,
    pub system: InputChoice,
    pub microphone: InputChoice,
    pub separate_tracks: bool,
    /// Whether to clean the microphone.
    pub noise_reduction: bool,
    /// What meetings do with the sound; other recordings keep their own choices.
    pub meeting: MeetingChoice,
    /// Whether the bar reminds the user to tell everyone that a meeting is recorded.
    pub remind_attendees: bool,
    pub source: SourceKind,
    pub sound_format: SoundFormat,
    /// Device name of the display to record; `None` is the main one.
    pub monitor: Option<String>,
    /// Whether to record every display together instead of `monitor`.
    pub all_screens: bool,
    pub region: Option<Region>,
    /// Language of the text in pictures; `None` follows the interface.
    pub text_language: Option<String>,
    /// Days to keep screenshots that were not saved.
    pub history_days: u32,
    pub theme: Theme,
    /// Whether closing the window leaves the program beside the clock.
    pub stay_beside_clock: bool,
    /// Camera to show, as the interface knows it; `None` is the first one.
    pub camera_device: Option<String>,
    pub camera_shape: CameraShape,
    /// Width over a recording in logical pixels.
    pub camera_size: u32,
    /// Whether the picture is like in a mirror.
    pub camera_mirrored: bool,
    /// Whether a drawn region is kept in the history when the user cancels its screenshot.
    pub keep_cancelled: bool,
    /// Whether overlays may look like a full-screen game to other programs.
    pub game_mode: bool,
    /// Text to read aloud while recording.
    pub script: String,
    pub show_script: bool,
    /// Height of the letters in logical pixels.
    pub script_size: u32,
    /// Lines per minute.
    pub script_speed: u32,
    pub record_shortcut: String,
    pub pause_shortcut: String,
    pub screenshot_shortcut: String,
    pub draw_shortcut: String,
    pub microphone_shortcut: String,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            language: None,
            folder: PathBuf::new(),
            picture_folder: PathBuf::new(),
            frame_rate: 60,
            game_frame_rate: 120,
            quality: QualityChoice::Standard,
            codec: CodecChoice::H264,
            engine: EngineChoice::GraphicsCard,
            show_cursor: true,
            show_keys: false,
            show_clicks: false,
            click_style: ClickStyle::Ring,
            countdown: 3,
            stop_after: 0,
            system: InputChoice {
                enabled: true,
                ..InputChoice::default()
            },
            microphone: InputChoice::default(),
            separate_tracks: false,
            noise_reduction: false,
            meeting: MeetingChoice::default(),
            remind_attendees: false,
            source: SourceKind::Screen,
            sound_format: SoundFormat::Mp3,
            monitor: None,
            all_screens: false,
            region: None,
            text_language: None,
            history_days: 15,
            theme: Theme::Classic,
            stay_beside_clock: true,
            camera_device: None,
            camera_shape: CameraShape::Circle,
            camera_size: 240,
            camera_mirrored: true,
            keep_cancelled: true,
            game_mode: false,
            script: String::new(),
            show_script: true,
            script_size: 30,
            script_speed: 20,
            record_shortcut: "Control+Shift+F9".to_owned(),
            pause_shortcut: "Control+Shift+F10".to_owned(),
            screenshot_shortcut: "Control+Shift+F8".to_owned(),
            draw_shortcut: "Control+Shift+F7".to_owned(),
            microphone_shortcut: "Control+Shift+F6".to_owned(),
        }
    }
}

impl Preferences {
    pub(crate) fn shortcuts(&self) -> Shortcuts {
        [
            (Action::Record, self.record_shortcut.clone()),
            (Action::Pause, self.pause_shortcut.clone()),
            (Action::Screenshot, self.screenshot_shortcut.clone()),
            (Action::Draw, self.draw_shortcut.clone()),
            (Action::Microphone, self.microphone_shortcut.clone()),
        ]
    }

    /// Keys and clicks to show in the video, in the language of the interface.
    pub(crate) fn input_display(&self) -> InputDisplay {
        InputDisplay {
            keys: self.show_keys.then_some(match self.language {
                Some(Language::French) => KeyNames::French,
                Some(Language::English) | None => KeyNames::English,
            }),
            clicks: if self.show_clicks {
                self.click_style.into()
            } else {
                Clicks::Plain
            },
            shade: match self.theme {
                Theme::Classic => Shade::Pine,
                Theme::Compact => Shade::Charcoal,
            },
            hidden: self
                .shortcuts()
                .map(|(_, keys)| engine_shortcut(&keys))
                .into(),
        }
    }

    /// The input as the current kind of recording uses it.
    pub(crate) fn input(&self, source: AudioSource) -> InputChoice {
        let (input, in_meeting) = match source {
            AudioSource::System => (&self.system, self.meeting.system),
            AudioSource::Microphone => (&self.microphone, self.meeting.microphone),
        };
        let mut input = input.clone();
        if self.source == SourceKind::Meeting {
            input.enabled = in_meeting;
        }
        input
    }

    /// What is done to an input before it is mixed.
    pub(crate) fn treatment(&self, source: AudioSource) -> Treatment {
        let is_meeting = self.source == SourceKind::Meeting;
        let clean = if is_meeting {
            self.meeting.noise_reduction
        } else {
            self.noise_reduction && source == AudioSource::Microphone
        };
        Treatment {
            noise_reduction: if clean {
                NoiseReduction::On
            } else {
                NoiseReduction::Off
            },
            volume: if is_meeting && self.meeting.level_voices {
                Volume::Automatic
            } else {
                Volume::Original
            },
        }
    }

    pub(crate) fn audio_layout(&self) -> AudioLayout {
        if self.separate_tracks || self.source == SourceKind::Meeting {
            AudioLayout::MixedAndSeparate
        } else {
            AudioLayout::Mixed
        }
    }

    pub(crate) fn cursor(&self) -> Cursor {
        if self.show_cursor {
            Cursor::Visible
        } else {
            Cursor::Hidden
        }
    }
}

/// What a shortcut does. Written as the name of its preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) enum Action {
    #[serde(rename = "recordShortcut")]
    Record,
    #[serde(rename = "pauseShortcut")]
    Pause,
    #[serde(rename = "screenshotShortcut")]
    Screenshot,
    #[serde(rename = "drawShortcut")]
    Draw,
    #[serde(rename = "microphoneShortcut")]
    Microphone,
}

/// Every action with its keys.
pub(crate) type Shortcuts = [(Action, String); 5];

/// Outline of the camera over a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CameraShape {
    Circle,
    Rectangle,
}

/// Look of the interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Theme {
    /// Light, with everything spread out.
    Classic,
    /// Dark and small, with its own title bar.
    Compact,
}

/// How a click looks in the video.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ClickStyle {
    Ring,
    Focus,
    Sparks,
}

impl From<ClickStyle> for Clicks {
    fn from(style: ClickStyle) -> Self {
        match style {
            ClickStyle::Ring => Self::Ring,
            ClickStyle::Focus => Self::Focus,
            ClickStyle::Sparks => Self::Sparks,
        }
    }
}

/// Writes a shortcut as the engine does: `Control+Shift+KeyA` becomes `Ctrl+Shift+A`.
fn engine_shortcut(shortcut: &str) -> String {
    let part = |part: &str| match part {
        "Control" => "Ctrl".to_owned(),
        "Super" => "Win".to_owned(),
        _ => part
            .strip_prefix("Key")
            .or_else(|| part.strip_prefix("Digit"))
            .unwrap_or(part)
            .to_owned(),
    };
    shortcut.split('+').map(part).collect::<Vec<_>>().join("+")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Language {
    #[serde(rename = "en")]
    English,
    #[serde(rename = "fr")]
    French,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum QualityChoice {
    Compact,
    Standard,
    High,
}

impl From<QualityChoice> for Quality {
    fn from(choice: QualityChoice) -> Self {
        match choice {
            QualityChoice::Compact => Self::Compact,
            QualityChoice::Standard => Self::Standard,
            QualityChoice::High => Self::High,
        }
    }
}

/// What draws and compresses videos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum EngineChoice {
    GraphicsCard,
    Processor,
}

impl From<EngineChoice> for Engine {
    fn from(choice: EngineChoice) -> Self {
        match choice {
            EngineChoice::GraphicsCard => Self::GraphicsCard,
            EngineChoice::Processor => Self::Processor,
        }
    }
}

/// How videos are compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CodecChoice {
    H264,
    H265,
    Av1,
}

impl CodecChoice {
    pub(crate) const ALL: [Self; 3] = [Self::H264, Self::H265, Self::Av1];
}

impl From<CodecChoice> for VideoCodec {
    fn from(choice: CodecChoice) -> Self {
        match choice {
            CodecChoice::H264 => Self::H264,
            CodecChoice::H265 => Self::H265,
            CodecChoice::Av1 => Self::Av1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SourceKind {
    Screen,
    Region,
    Window,
    /// The window in front when the shortcut is pressed.
    Game,
    Sound,
    /// The window with the picture of the camera, alone.
    Camera,
    /// A window or the whole screen, with every voice equally loud.
    Meeting,
}

/// Sound of meetings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent switches of the interface"
)]
pub(crate) struct MeetingChoice {
    /// Whether the other people are recorded.
    pub system: bool,
    pub microphone: bool,
    pub level_voices: bool,
    pub noise_reduction: bool,
}

impl Default for MeetingChoice {
    fn default() -> Self {
        Self {
            system: true,
            microphone: true,
            level_voices: true,
            noise_reduction: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SoundFormat {
    Mp3,
    Wav,
}

impl From<SoundFormat> for AudioFormat {
    fn from(format: SoundFormat) -> Self {
        match format {
            SoundFormat::Mp3 => Self::Mp3,
            SoundFormat::Wav => Self::Wav,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct InputChoice {
    pub enabled: bool,
    /// `None` follows the Windows default device.
    pub device_id: Option<String>,
    /// Linear gain; 1.0 leaves the sound unchanged.
    pub gain: f32,
}

impl Default for InputChoice {
    fn default() -> Self {
        Self {
            enabled: false,
            device_id: None,
            gain: 1.0,
        }
    }
}

impl InputChoice {
    pub(crate) fn to_input(&self, treatment: Treatment) -> Option<AudioInput> {
        self.enabled.then(|| AudioInput {
            device_id: self.device_id.clone(),
            level: self.level(false),
            treatment,
        })
    }

    pub(crate) fn level(&self, muted: bool) -> Level {
        Level {
            gain: self.gain,
            muted,
        }
    }
}

/// Part of a display, in physical pixels from its top left corner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Region {
    pub monitor: String,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl From<&Region> for Area {
    fn from(region: &Region) -> Self {
        Self {
            x: region.x,
            y: region.y,
            width: region.width,
            height: region.height,
        }
    }
}

/// Current preferences and the file that keeps them.
#[derive(Debug)]
pub(crate) struct PreferenceStore {
    path: PathBuf,
    defaults: Preferences,
    current: Mutex<Preferences>,
}

impl PreferenceStore {
    pub(crate) fn load(app: &AppHandle) -> anyhow::Result<Self> {
        let path = data_directory(app)?.join("preferences.json");
        let mut current = read(&path)?;
        let folders = app.path();
        let videos = folders.video_dir().context("finding the Videos folder")?;
        // Not the Pictures folder of Windows, which OneDrive often moves to the internet.
        let pictures = folders
            .home_dir()
            .context("finding the user folder")?
            .join("Pictures");
        let defaults = Preferences {
            folder: videos.join("Cadrage"),
            picture_folder: pictures.join("Cadrage"),
            ..Preferences::default()
        };
        for (folder, default) in [
            (&mut current.folder, &defaults.folder),
            (&mut current.picture_folder, &defaults.picture_folder),
        ] {
            if folder.as_os_str().is_empty() {
                folder.clone_from(default);
            }
        }
        Ok(Self {
            path,
            defaults,
            current: Mutex::new(current),
        })
    }

    /// What a new user starts with.
    pub(crate) fn defaults(&self) -> &Preferences {
        &self.defaults
    }

    pub(crate) fn current(&self) -> Preferences {
        self.current.lock().expect("lock poisoned").clone()
    }

    pub(crate) fn save(&self, preferences: Preferences) -> anyhow::Result<()> {
        let mut current = self.current.lock().expect("lock poisoned");
        if let Some(folder) = self.path.parent() {
            fs::create_dir_all(folder).context("creating the preferences folder")?;
        }
        // Replacing a finished file means a crash never leaves half of one.
        let draft = self.path.with_extension("json.new");
        fs::write(&draft, serde_json::to_vec_pretty(&preferences)?)
            .and_then(|()| fs::rename(&draft, &self.path))
            .context("saving the preferences")?;
        *current = preferences;
        Ok(())
    }
}

pub(crate) fn data_directory(app: &AppHandle) -> anyhow::Result<PathBuf> {
    if let Some(folder) = env::var_os(DATA_DIRECTORY_VARIABLE) {
        return Ok(folder.into());
    }
    let program = env::current_exe().context("finding the program")?;
    if let Some(folder) = portable_directory(&program) {
        return Ok(folder);
    }
    app.path()
        .app_local_data_dir()
        .context("finding the data folder")
}

/// The data folder of a portable copy, which is beside `program`.
fn portable_directory(program: &Path) -> Option<PathBuf> {
    let folder = program.parent()?;
    folder
        .join(PORTABLE_MARKER)
        .is_file()
        .then(|| folder.join("data"))
}

fn read(path: &Path) -> anyhow::Result<Preferences> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_else(|error| {
            tracing::warn!(%error, "damaged preferences were replaced with the defaults");
            Preferences::default()
        })),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Preferences::default()),
        Err(error) => Err(error).context("reading the preferences"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_copy_with_the_marker_is_portable() {
        let folder = env::temp_dir().join(format!("cadrage-portable-{}", std::process::id()));
        fs::create_dir_all(&folder).expect("a new folder");
        let program = folder.join("cadrage.exe");
        assert_eq!(portable_directory(&program), None);
        fs::write(folder.join(PORTABLE_MARKER), "").expect("a new file");
        assert_eq!(portable_directory(&program), Some(folder.join("data")));
        fs::remove_dir_all(&folder).expect("the folder of this test");
    }

    #[test]
    fn older_files_keep_their_values_and_gain_defaults() {
        let text = r#"{ "language": "fr", "frameRate": 30, "microphone": { "enabled": true } }"#;
        let loaded: Preferences = serde_json::from_str(text).expect("valid preferences");
        assert_eq!(loaded.language, Some(Language::French));
        assert_eq!(loaded.frame_rate, 30);
        assert!(loaded.microphone.enabled);
        assert_eq!(loaded.microphone.gain, 1.0);
        assert_eq!(loaded.countdown, 3);
        assert_eq!(loaded.codec, CodecChoice::H264);
        assert_eq!(loaded.engine, EngineChoice::GraphicsCard);
        assert_eq!(loaded.click_style, ClickStyle::Ring);
        assert!(!loaded.game_mode);
        assert_eq!(loaded.history_days, 15);
        assert!(loaded.keep_cancelled);
        assert_eq!(loaded.theme, Theme::Classic);
        assert!(loaded.stay_beside_clock);
        assert!(!loaded.all_screens);
        assert_eq!(loaded.meeting, MeetingChoice::default());
        assert!(!loaded.remind_attendees);
    }

    #[test]
    fn meetings_do_not_change_other_recordings() {
        let mut preferences = Preferences {
            source: SourceKind::Meeting,
            ..Preferences::default()
        };
        assert!(preferences.input(AudioSource::Microphone).enabled);
        let voice = preferences.treatment(AudioSource::System);
        assert_eq!(voice.volume, Volume::Automatic);
        assert_eq!(voice.noise_reduction, NoiseReduction::On);
        assert_eq!(preferences.audio_layout(), AudioLayout::MixedAndSeparate);

        preferences.source = SourceKind::Screen;
        assert!(!preferences.input(AudioSource::Microphone).enabled);
        for source in [AudioSource::System, AudioSource::Microphone] {
            assert_eq!(preferences.treatment(source), Treatment::default());
        }
        assert_eq!(preferences.audio_layout(), AudioLayout::Mixed);
    }

    #[test]
    fn own_shortcuts_are_left_out_of_the_video() {
        let preferences = Preferences {
            draw_shortcut: "Control+Alt+Super+KeyD".to_owned(),
            ..Preferences::default()
        };
        let hidden = preferences.input_display().hidden;
        assert_eq!(hidden[0], "Ctrl+Shift+F9");
        assert_eq!(hidden[3], "Ctrl+Alt+Win+D");
    }
}
