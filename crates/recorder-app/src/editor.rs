//! Makes new files from parts of others.

use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

use recorder_core::{
    AudioFormat, Clip, Compression, Error, Export, ExportSettings, MediaFormat, NoiseReduction,
    Pictures, Treatment, VideoCodec, Voices, Volume,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter as _, Manager as _, State};
use tauri_plugin_dialog::DialogExt as _;

use crate::commands::Failure;
use crate::disk::RESERVE;
use crate::library::{check, compressed_file, extension, new_file};
use crate::preferences::{CodecChoice, PreferenceStore, data_directory};
use crate::session::{self, Session};
use crate::shell;
use crate::windows_setup::MAIN;

/// Time between two updates of the progress.
const UPDATE_INTERVAL: Duration = Duration::from_millis(100);
/// A copy must be at least this much smaller, or it only looks worse than the original.
const WORTHWHILE_PERCENT: u64 = 10;
/// Files the interface can play and the engine can read.
const EDITABLE: &[&str] = &["mp4", "mp3", "wav"];

/// Folder for the sound that the user listens to before saving.
const SAMPLES: &str = "samples";
/// Longest sound to make for listening, in seconds.
const SAMPLE_LIMIT: f64 = 30.0;

/// The file being made, if any.
#[derive(Debug, Default)]
pub(crate) struct Editor {
    export: Mutex<Option<Export>>,
    /// Number of the last sample, so each has its own name.
    samples: AtomicU32,
}

impl Editor {
    /// Stops the work and waits until the unfinished file is removed.
    pub(crate) fn abandon(&self) {
        let export = self.export.lock().expect("lock poisoned").take();
        if let Some(export) = export {
            export.cancel();
            if let Err(error) = export.wait() {
                tracing::info!(%error, "an export was abandoned");
            }
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Media {
    path: PathBuf,
    name: String,
    /// 0 if the file does not say.
    seconds: f64,
    has_video: bool,
    /// Whether the original sounds can be mixed again.
    has_voices: bool,
    bytes: u64,
}

/// Lets the interface play a recording, or a file the user picks; `None` if they cancel.
#[tauri::command(async)]
pub(crate) fn open_media(app: AppHandle, path: Option<PathBuf>) -> Result<Option<Media>, Failure> {
    let store = app.state::<PreferenceStore>();
    let path = match path {
        Some(path) => {
            check(&store, &path)?;
            path
        }
        None => {
            let picked = app
                .dialog()
                .file()
                .add_filter("MP4, MP3, WAV", EDITABLE)
                .blocking_pick_file();
            let Some(picked) = picked else {
                return Ok(None);
            };
            picked
                .into_path()
                .map_err(|error| Failure::new("media", error))?
        }
    };
    let format = MediaFormat::read(&path).map_err(|error| Failure::new("media", error))?;
    if format.video.is_none() && format.audio_tracks == 0 {
        return Err(Failure::new("media", "nothing to play"));
    }
    app.asset_protocol_scope()
        .allow_file(&path)
        .map_err(|error| Failure::new("media", error))?;
    Ok(Some(Media {
        name: path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        seconds: format.duration.as_secs_f64(),
        has_video: format.video.is_some(),
        has_voices: format.has_separate_voices(),
        bytes: std::fs::metadata(&path).map_or(0, |file| file.len()),
        path,
    }))
}

#[derive(Debug, Deserialize)]
pub(crate) struct Part {
    path: PathBuf,
    /// Seconds from the start of the file.
    start: f64,
    end: f64,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SizeChoice {
    Same,
    Smaller,
    Smallest,
}

impl From<SizeChoice> for Compression {
    fn from(choice: SizeChoice) -> Self {
        match choice {
            SizeChoice::Same => Self::None,
            SizeChoice::Smaller => Self::Medium,
            SizeChoice::Smallest => Self::Strong,
        }
    }
}

/// How loud one of the original sounds becomes.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum VolumeChoice {
    Auto,
    Manual,
    Original,
}

#[derive(Debug, Clone, Copy, Deserialize)]
struct VoiceChoice {
    volume: VolumeChoice,
    /// Used if the volume is manual.
    gain: f32,
    clean: bool,
}

/// What to do with the original sounds of a recording.
#[derive(Debug, Clone, Copy, Deserialize)]
pub(crate) struct VoicesChoice {
    system: VoiceChoice,
    microphone: VoiceChoice,
}

impl From<VoiceChoice> for Treatment {
    fn from(choice: VoiceChoice) -> Self {
        Self {
            noise_reduction: reduction(choice.clean),
            volume: match choice.volume {
                VolumeChoice::Auto => Volume::Automatic,
                VolumeChoice::Manual => Volume::Gain(choice.gain),
                VolumeChoice::Original => Volume::Original,
            },
        }
    }
}

impl From<VoicesChoice> for Voices {
    fn from(choice: VoicesChoice) -> Self {
        Self {
            system: choice.system.into(),
            microphone: choice.microphone.into(),
        }
    }
}

fn reduction(clean: bool) -> NoiseReduction {
    if clean {
        NoiseReduction::On
    } else {
        NoiseReduction::Off
    }
}

/// Makes the sound of a part as it would be saved; returns the file to play.
#[tauri::command(async)]
pub(crate) fn sample_voices(
    app: AppHandle,
    mut part: Part,
    voices: VoicesChoice,
) -> Result<PathBuf, Failure> {
    part.end = part.end.min(part.start + SAMPLE_LIMIT);
    let mut settings = settings(&app, vec![part], SizeChoice::Same, CodecChoice::H264, false)?;
    let unusable = |error: std::io::Error| Failure::new("export", error);
    let folder = data_directory(&app)
        .map_err(|error| Failure::new("export", error))?
        .join(SAMPLES);
    fs::create_dir_all(&folder).map_err(unusable)?;
    for old in fs::read_dir(&folder).map_err(unusable)?.flatten() {
        // The one that still plays stays until the next time.
        let _ = fs::remove_file(old.path());
    }
    let number = app
        .state::<Editor>()
        .samples
        .fetch_add(1, Ordering::Relaxed);
    let output = folder.join(format!("{}-{number}.wav", std::process::id()));
    settings.output.clone_from(&output);
    settings.sound_format = AudioFormat::Wav;
    settings.voices = Some(voices.into());
    settings.pictures = Pictures::LeaveOut;
    Export::start(settings)
        .and_then(Export::wait)
        .map_err(|error| failure(&error))?;
    app.asset_protocol_scope()
        .allow_file(&output)
        .map_err(|error| Failure::new("export", error))?;
    Ok(output)
}

/// Joins the parts into a new recording; returns its path.
///
/// Sends the finished part, from 0 to 1, as the `export` event.
#[tauri::command(async)]
pub(crate) fn export_media(
    app: AppHandle,
    parts: Vec<Part>,
    size: SizeChoice,
    codec: CodecChoice,
    clean: bool,
    voices: Option<VoicesChoice>,
) -> Result<PathBuf, Failure> {
    let mut settings = settings(&app, parts, size, codec, clean)?;
    settings.voices = voices.map(Voices::from);
    run(&app, settings)
}

/// A finished attempt to make a video smaller.
#[derive(Debug, Serialize)]
pub(crate) struct Compressed {
    /// `None` if the copy was hardly smaller; it is removed then.
    path: Option<PathBuf>,
    bytes: u64,
}

/// Saves a smaller copy of a video, named after it with `mark`.
///
/// Sends the finished part, from 0 to 1, as the `export` event.
#[tauri::command(async)]
pub(crate) fn compress_video(
    app: AppHandle,
    part: Part,
    size: SizeChoice,
    codec: CodecChoice,
    mark: String,
) -> Result<Compressed, Failure> {
    let source = part.path.clone();
    let mut settings = settings(&app, vec![part], size, codec, false)?;
    let folder = app.state::<PreferenceStore>().current().folder;
    settings.output = compressed_file(&folder, &source, &mark)?;
    let expected = settings
        .estimated_bytes()
        .map_err(|error| failure(&error))?;
    if shell::free_space(&folder).is_some_and(|free| free < expected.saturating_add(RESERVE)) {
        return Err(Failure::new("full", "the disk is almost full"));
    }
    let output = run(&app, settings)?;
    let length = |path| fs::metadata(path).map(|file| file.len());
    let unusable = |error: std::io::Error| Failure::new("export", error);
    let bytes = length(&output).map_err(unusable)?;
    let original = length(&source).map_err(unusable)?;
    if bytes <= original - original * WORTHWHILE_PERCENT / 100 {
        return Ok(Compressed {
            path: Some(output),
            bytes,
        });
    }
    fs::remove_file(&output).map_err(unusable)?;
    Ok(Compressed { path: None, bytes })
}

/// Makes the file and reports the progress until it is done; returns its path.
fn run(app: &AppHandle, settings: ExportSettings) -> Result<PathBuf, Failure> {
    if app.state::<Session>().is_active() {
        return Err(Failure::new("busy", "a recording is running"));
    }
    let output = settings.output.clone();
    let editor = app.state::<Editor>();
    {
        let mut current = editor.export.lock().expect("lock poisoned");
        if current.is_some() {
            return Err(Failure::new("busy", "another file is being made"));
        }
        *current = Some(Export::start(settings).map_err(|error| failure(&error))?);
    }
    loop {
        thread::sleep(UPDATE_INTERVAL);
        let mut current = editor.export.lock().expect("lock poisoned");
        // Gone only when the program is closing.
        let Some(export) = current.take_if(|export| export.is_finished()) else {
            let Some(export) = current.as_ref() else {
                return Err(failure(&Error::Cancelled));
            };
            let progress = export.progress();
            drop(current);
            if let Err(error) = app.emit_to(MAIN, "export", progress) {
                tracing::warn!(%error, "the interface missed the progress");
            }
            continue;
        };
        drop(current);
        return export
            .wait()
            .map(|()| output)
            .map_err(|error| failure(&error));
    }
}

/// Size in bytes that the new file is expected to stay below.
#[tauri::command(async)]
pub(crate) fn estimate_size(
    app: AppHandle,
    parts: Vec<Part>,
    size: SizeChoice,
    codec: CodecChoice,
) -> Result<u64, Failure> {
    settings(&app, parts, size, codec, false)?
        .estimated_bytes()
        .map_err(|error| failure(&error))
}

fn settings(
    app: &AppHandle,
    parts: Vec<Part>,
    size: SizeChoice,
    codec: CodecChoice,
    clean: bool,
) -> Result<ExportSettings, Failure> {
    let scope = app.asset_protocol_scope();
    if let Some(part) = parts
        .iter()
        .find(|part| !scope.is_allowed(&part.path) || !part.path.is_file())
    {
        return Err(Failure::new("missing", part.path.display()));
    }
    let clips: Vec<Clip> = parts
        .into_iter()
        .map(|part| {
            Ok(Clip {
                start: Duration::try_from_secs_f64(part.start)?,
                end: Duration::try_from_secs_f64(part.end)?,
                path: part.path,
            })
        })
        .collect::<Result<_, std::time::TryFromFloatSecsError>>()
        .map_err(|error| Failure::new("export", error))?;
    let kind = clips.first().and_then(|clip| extension(&clip.path));
    let kind = kind.unwrap_or_default();
    let folder = app.state::<PreferenceStore>().current().folder;
    let output = new_file(&folder, &kind)?;
    Ok(ExportSettings {
        clips,
        output,
        sound_format: if kind == "wav" {
            AudioFormat::Wav
        } else {
            AudioFormat::Mp3
        },
        compression: size.into(),
        codec: if session::can_convert(codec) {
            codec.into()
        } else {
            VideoCodec::H264
        },
        noise_reduction: reduction(clean),
        voices: None,
        pictures: Pictures::Keep,
    })
}

fn failure(error: &Error) -> Failure {
    match error {
        Error::Cancelled => Failure::new("cancelled", error),
        _ => Failure {
            code: "export",
            ..session::failure(error)
        },
    }
}

#[tauri::command]
pub(crate) fn cancel_export(editor: State<'_, Editor>) {
    if let Some(export) = &*editor.export.lock().expect("lock poisoned") {
        export.cancel();
    }
}
