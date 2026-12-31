//! Requests from the interface about devices, preferences and recording.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use recorder_core::{
    AudioDevice, AudioSource, Level, app_windows, microphones, monitors, speakers,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter as _, State};
use tauri_plugin_dialog::DialogExt as _;

use crate::preferences::{Action, CodecChoice, PreferenceStore, Preferences, Shortcuts};
use crate::session::{self, Session, SessionState};
use crate::windows_setup::{self, MAIN};
use crate::{camera, shell, shortcuts, tray};

/// A failure the interface explains in the user's language.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Failure {
    /// Key of the explanation.
    pub code: &'static str,
    /// Technical detail in English.
    pub detail: String,
}

impl Failure {
    pub(crate) fn new(code: &'static str, detail: impl ToString) -> Self {
        Self {
            code,
            detail: detail.to_string(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Sources {
    monitors: Vec<MonitorChoice>,
    windows: Vec<WindowChoice>,
    speakers: Vec<DeviceChoice>,
    microphones: Vec<DeviceChoice>,
    /// Name of the graphics card; `None` if only the processor can record.
    graphics_card: Option<&'static str>,
    processor: Option<String>,
    /// The ones this computer can write.
    codecs: Vec<CodecChoice>,
    /// Codecs that finished videos can be converted to.
    convert_codecs: Vec<CodecChoice>,
}

#[derive(Debug, Serialize)]
pub(crate) struct MonitorChoice {
    name: String,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    primary: bool,
}

#[derive(Debug, Serialize)]
struct WindowChoice {
    /// Text, because JavaScript numbers cannot hold every handle.
    id: String,
    title: String,
}

#[derive(Debug, Serialize)]
struct DeviceChoice {
    id: String,
    name: String,
}

/// The connected displays alone, which are known at once.
#[tauri::command(async)]
pub(crate) fn screens() -> Vec<MonitorChoice> {
    monitors()
        .iter()
        .map(|monitor| MonitorChoice {
            name: monitor.name().to_owned(),
            x: monitor.x(),
            y: monitor.y(),
            width: monitor.width(),
            height: monitor.height(),
            primary: monitor.is_primary(),
        })
        .collect()
}

#[tauri::command(async)]
pub(crate) fn sources() -> Sources {
    let devices = |list: Result<Vec<AudioDevice>, recorder_core::Error>| {
        list.unwrap_or_else(|error| {
            tracing::warn!(%error, "audio devices could not be listed");
            Vec::new()
        })
        .into_iter()
        .map(|AudioDevice { id, name }| DeviceChoice { id, name })
        .collect()
    };
    Sources {
        monitors: screens(),
        windows: app_windows()
            .iter()
            .map(|window| WindowChoice {
                id: window.id().to_string(),
                title: window.title().to_owned(),
            })
            .collect(),
        speakers: devices(speakers()),
        microphones: devices(microphones()),
        graphics_card: session::card(),
        processor: recorder_core::processor(),
        convert_codecs: CodecChoice::ALL
            .into_iter()
            .filter(|codec| session::can_convert(*codec))
            .collect(),
        codecs: CodecChoice::ALL
            .into_iter()
            .filter(|codec| session::can_write(*codec))
            .collect(),
    }
}

#[tauri::command]
pub(crate) fn preferences(store: State<'_, PreferenceStore>) -> Preferences {
    store.current()
}

#[tauri::command]
pub(crate) fn default_preferences(store: State<'_, PreferenceStore>) -> Preferences {
    store.defaults().clone()
}

/// The shortcuts that do nothing, because another program already uses them.
#[tauri::command]
pub(crate) fn taken_shortcuts(app: AppHandle, store: State<'_, PreferenceStore>) -> Vec<Action> {
    shortcuts::taken(&app, &store.current().shortcuts())
}

#[tauri::command(async)]
pub(crate) fn save_preferences(
    app: AppHandle,
    store: State<'_, PreferenceStore>,
    preferences: Preferences,
) -> Result<(), Failure> {
    let old = store.current();
    let old_theme = old.theme;
    let theme = preferences.theme;
    let look = |preferences: &Preferences| (preferences.camera_shape, preferences.camera_size);
    let new_camera =
        look(&old) != look(&preferences) || old.camera_mirrored != preferences.camera_mirrored;
    let previous = store.current().shortcuts();
    let wanted = preferences.shortcuts();
    if wanted != previous {
        let refused = shortcuts::register(&app, &wanted)
            .map_err(|error| Failure::new("shortcut", format!("{error:#}")))?;
        // The others may have been taken all along, which is no reason to refuse this change.
        let is_new = |action: &Action| {
            let keys = |all: &Shortcuts| all.iter().find(|(name, _)| name == action).cloned();
            keys(&wanted) != keys(&previous)
        };
        if refused.iter().any(is_new) {
            if let Err(error) = shortcuts::register(&app, &previous) {
                tracing::warn!(%error, "the previous shortcuts could not be restored");
            }
            return Err(Failure::new("shortcut", "Windows refused the keys"));
        }
    }
    store
        .save(preferences)
        .map_err(|error| Failure::new("save", format!("{error:#}")))?;
    if theme != old_theme
        && let Err(error) = windows_setup::change_theme(&app, theme)
    {
        tracing::warn!(%error, "the window does not fit the theme");
    }
    if new_camera {
        camera::restyle(&app);
    }
    // The language may be another one.
    tray::update(&app);
    Ok(())
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum FolderName {
    Recordings,
    Pictures,
}

impl FolderName {
    fn path(self, preferences: Preferences) -> PathBuf {
        match self {
            Self::Recordings => preferences.folder,
            Self::Pictures => preferences.picture_folder,
        }
    }
}

/// Shows a folder in Explorer, even before anything was saved there.
#[tauri::command(async)]
pub(crate) fn open_folder(
    store: State<'_, PreferenceStore>,
    name: FolderName,
) -> Result<(), Failure> {
    let folder = name.path(store.current());
    fs::create_dir_all(&folder).map_err(|error| Failure::new("folder", error))?;
    shell::open(&folder).map_err(|error| Failure::new("open", error))
}

/// A page about the program on the web.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum WebPage {
    Source,
    Problem,
    Licence,
    Libraries,
}

impl WebPage {
    fn address(self) -> &'static str {
        match self {
            Self::Source => "https://github.com/oussama5050/cadrage",
            Self::Problem => "https://github.com/oussama5050/cadrage/issues",
            Self::Licence => "https://github.com/oussama5050/cadrage/blob/main/LICENSE",
            Self::Libraries => {
                "https://github.com/oussama5050/cadrage/blob/main/THIRD-PARTY-LICENSES.txt"
            }
        }
    }
}

/// Opens a page about the program in the browser.
#[tauri::command(async)]
pub(crate) fn open_web_page(page: WebPage) -> Result<(), Failure> {
    shell::open(Path::new(page.address())).map_err(|error| Failure::new("browser", error))
}

#[tauri::command]
pub(crate) fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Asks for a folder; returns `None` if the user cancels.
#[tauri::command(async)]
pub(crate) fn choose_folder(
    app: AppHandle,
    store: State<'_, PreferenceStore>,
    name: FolderName,
) -> Option<String> {
    let folder = app
        .dialog()
        .file()
        .set_directory(name.path(store.current()))
        .blocking_pick_folder()?;
    Some(folder.to_string())
}

/// Starts recording, now or at `start_at` in milliseconds since 1970.
///
/// `window` is the identifier of the window to record, if any.
#[tauri::command(async)]
pub(crate) fn start_recording(
    app: AppHandle,
    window: Option<String>,
    start_at: Option<u64>,
) -> Result<(), Failure> {
    let start_at = start_at.map(|time| UNIX_EPOCH + Duration::from_millis(time));
    session::start(&app, window.and_then(|id| id.parse().ok()), start_at)
}

#[tauri::command]
pub(crate) fn stop_recording(session: State<'_, Session>) {
    session.stop();
}

#[tauri::command]
pub(crate) fn toggle_pause(app: AppHandle) {
    session::toggle_pause(&app);
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum InputName {
    System,
    Microphone,
}

impl From<InputName> for AudioSource {
    fn from(name: InputName) -> Self {
        match name {
            InputName::System => Self::System,
            InputName::Microphone => Self::Microphone,
        }
    }
}

#[tauri::command]
pub(crate) fn set_muted(app: AppHandle, input: InputName, muted: bool) {
    session::change_level(&app, input.into(), |level| level.muted = muted);
}

/// Changes the volume of the recording in progress; also unmutes it.
#[tauri::command]
pub(crate) fn set_gain(app: AppHandle, input: InputName, gain: f32) {
    session::change_level(&app, input.into(), |level| {
        *level = Level { gain, muted: false };
    });
}

/// Keeps a volume chosen while recording for the next time.
#[tauri::command(async)]
pub(crate) fn keep_gain(
    app: AppHandle,
    store: State<'_, PreferenceStore>,
    input: InputName,
    gain: f32,
) -> Result<(), Failure> {
    let mut preferences = store.current();
    match input {
        InputName::System => preferences.system.gain = gain,
        InputName::Microphone => preferences.microphone.gain = gain,
    }
    store
        .save(preferences.clone())
        .map_err(|error| Failure::new("save", format!("{error:#}")))?;
    // The main window sends all preferences back when one changes, so it must know.
    app.emit_to(MAIN, "preferences", preferences)
        .map_err(|error| Failure::new("save", error))
}

#[tauri::command]
pub(crate) fn session_state(session: State<'_, Session>) -> SessionState {
    session.state()
}
