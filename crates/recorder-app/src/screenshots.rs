//! Takes pictures of the screen and hands them to the editor.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use arboard::{Clipboard, ImageData};
use recorder_core::{
    Area, Monitor, Screenshot, ScrollEnd, ScrollingCapture, Target, read_text, text_languages,
};
use serde::Serialize;
use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{AppHandle, Emitter as _, Manager as _, State};

use crate::commands::Failure;
use crate::history::{Entry, History, Kept, now};
use crate::library::new_file;
use crate::preferences::{PreferenceStore, SourceKind};
use crate::session::{self, Session};
use crate::shell;
use crate::windows_setup::MAIN;

/// Time for the main window to disappear before the picture is taken.
const HIDE_DELAY: Duration = Duration::from_millis(250);

/// The picture being edited.
#[derive(Debug)]
struct Current {
    /// Its number in the history.
    id: u64,
    png: Vec<u8>,
}

/// Sent to the interface when a picture was taken.
#[derive(Debug, Clone, Copy, Serialize)]
struct Taken {
    id: u64,
    remark: Option<&'static str>,
}

static CURRENT: Mutex<Option<Current>> = Mutex::new(None);

/// Takes a picture of `source`, or of the source chosen on the record page.
#[tauri::command(async)]
pub(crate) fn take_screenshot(
    app: AppHandle,
    window: Option<String>,
    source: Option<SourceKind>,
) -> Result<(), Failure> {
    let mut preferences = app.state::<PreferenceStore>().current();
    preferences.source = source.unwrap_or(preferences.source);
    let (target, _) = session::target(&app, &preferences, window.and_then(|id| id.parse().ok()))?;
    let main = app.get_webview_window(MAIN);
    if let Some(main) = &main {
        main.hide()
            .map_err(|error| Failure::new("screenshot", error))?;
        thread::sleep(HIDE_DELAY);
    }
    let result = take(&app, &target);
    // Shown again even after a failure, or the program would seem to have closed.
    if let Err(error) = show_main(&app) {
        tracing::warn!(%error, "the main window could not be shown");
    }
    result
}

/// Takes a picture of `target` and opens it in the editor.
pub(crate) fn take(app: &AppHandle, target: &Target) -> Result<(), Failure> {
    let preferences = app.state::<PreferenceStore>().current();
    let cursor = preferences.cursor();
    let picture = Screenshot::take(target, cursor).map_err(|error| session::failure(&error))?;
    deliver(app, &picture, None)
}

/// Takes a picture of `target` and puts it on the clipboard. It is also in the history, but
/// not in the folder of the user.
pub(crate) fn copy(app: &AppHandle, target: &Target) -> Result<(), Failure> {
    let cursor = app.state::<PreferenceStore>().current().cursor();
    let picture = Screenshot::take(target, cursor).map_err(|error| session::failure(&error))?;
    let image = ImageData {
        width: picture.width() as usize,
        height: picture.height() as usize,
        bytes: picture.to_rgba().into(),
    };
    Clipboard::new()
        .and_then(|mut clipboard| clipboard.set_image(image))
        .map_err(|error| Failure::new("copy", error))?;
    remember(app, &picture.to_png());
    Ok(())
}

/// Takes a picture of `target` only for the history.
pub(crate) fn keep(app: &AppHandle, target: &Target) -> Result<(), Failure> {
    let cursor = app.state::<PreferenceStore>().current().cursor();
    let picture = Screenshot::take(target, cursor).map_err(|error| session::failure(&error))?;
    history(app)?
        .add(&picture.to_png(), now())
        .map_err(unkept)?;
    clean_up(app);
    tell_history_changed(app);
    Ok(())
}

/// Scrolls a part of the screen and opens the long picture in the editor.
pub(crate) fn take_scrolling(
    app: &AppHandle,
    monitor: &Monitor,
    area: Area,
) -> Result<(), Failure> {
    let capture =
        ScrollingCapture::take(monitor, area).map_err(|error| session::failure(&error))?;
    let remark = match capture.end {
        ScrollEnd::NothingScrolled => {
            return Err(Failure::new("scroll", "the region did not change"));
        }
        ScrollEnd::PageEnd => "pageEnd",
        ScrollEnd::TooLong => "pageTooLong",
        ScrollEnd::Lost => "pageLost",
        // Stopped by the user.
        _ => "pageStopped",
    };
    deliver(app, &capture.picture, Some(remark))
}

/// Opens a picture in the editor with a remark about it, or saves it while recording.
fn deliver(
    app: &AppHandle,
    picture: &Screenshot,
    remark: Option<&'static str>,
) -> Result<(), Failure> {
    let preferences = app.state::<PreferenceStore>().current();
    let png = picture.to_png();
    if app.state::<Session>().is_active() {
        // Opening the editor would cover what is being recorded.
        save(&preferences.picture_folder, &png)?;
        return Ok(());
    }
    let id = remember(app, &png);
    // Comes back if the program closes now.
    if let Err(error) = History::new(app).and_then(|past| Ok(past.set_open(id)?)) {
        tracing::warn!(%error, "the open screenshot is not remembered");
    }
    *CURRENT.lock().expect("lock poisoned") = Some(Current { id, png });
    app.emit_to(MAIN, "screenshot", Taken { id, remark })
        .map_err(|error| Failure::new("screenshot", error))
}

pub(crate) fn show_main(app: &AppHandle) -> tauri::Result<()> {
    if let Some(main) = app.get_webview_window(MAIN) {
        main.show()?;
        main.unminimize()?;
        main.set_focus()?;
    }
    Ok(())
}

/// The picture to edit.
#[tauri::command]
pub(crate) fn screenshot() -> Result<Response, Failure> {
    let current = CURRENT.lock().expect("lock poisoned");
    current
        .as_ref()
        .map(|current| Response::new(current.png.clone()))
        .ok_or_else(|| Failure::new("screenshot", "no picture was taken"))
}

/// Saves the PNG file in the request body; returns its path.
#[tauri::command(async)]
pub(crate) fn save_screenshot(
    store: State<'_, PreferenceStore>,
    request: Request<'_>,
) -> Result<PathBuf, Failure> {
    let InvokeBody::Raw(png) = request.body() else {
        return Err(Failure::new("screenshot", "the picture has the wrong form"));
    };
    save(&store.current().picture_folder, png)
}

fn unkept(error: impl Into<anyhow::Error>) -> Failure {
    Failure::new("history", format!("{:#}", error.into()))
}

fn history(app: &AppHandle) -> Result<History, Failure> {
    History::new(app).map_err(unkept)
}

/// Deletes screenshots that were kept long enough.
pub(crate) fn clean_up(app: &AppHandle) {
    let days = app.state::<PreferenceStore>().current().history_days;
    let result = History::new(app).and_then(|past| Ok(past.clean_up(days, now())?));
    if let Err(error) = result {
        tracing::warn!(%error, "old screenshots could not be deleted");
    }
}

/// Puts a new picture in the history; returns its number there.
fn remember(app: &AppHandle, png: &[u8]) -> u64 {
    clean_up(app);
    let now = now();
    let id = History::new(app)
        .and_then(|past| Ok(past.add(png, now)?))
        .unwrap_or_else(|error| {
            // The picture can still be edited and saved without it.
            tracing::warn!(%error, "the screenshot is not in the history");
            now
        });
    tell_history_changed(app);
    id
}

/// Makes an open list show a new picture. The main window is often back in front before the
/// picture is stored, so looking when it gets the focus is too early.
fn tell_history_changed(app: &AppHandle) {
    if let Err(error) = app.emit_to(MAIN, "history", ()) {
        tracing::warn!(%error, "the interface missed a new screenshot");
    }
}

/// Lists screenshots that were not saved, newest first.
#[tauri::command(async)]
pub(crate) fn past_screenshots(app: AppHandle) -> Result<Vec<Entry>, Failure> {
    let days = app.state::<PreferenceStore>().current().history_days;
    history(&app)?.entries(days, now()).map_err(unkept)
}

/// A small picture of a screenshot in the history, as a bitmap file.
#[tauri::command(async)]
pub(crate) fn past_thumbnail(app: AppHandle, id: u64) -> Result<Response, Failure> {
    shell::thumbnail(&history(&app)?.picture(id))
        .map(Response::new)
        .map_err(|error| Failure::new("thumbnail", error))
}

/// The screenshot that was open when the program closed.
#[tauri::command(async)]
pub(crate) fn unfinished_screenshot(app: AppHandle) -> Result<Option<u64>, Failure> {
    history(&app)?.take_open().map_err(unkept)
}

/// Makes a screenshot from the history the one to edit; returns what was drawn on it.
#[tauri::command(async)]
pub(crate) fn open_screenshot(app: AppHandle, id: u64) -> Result<String, Failure> {
    let Kept { png, edits } = history(&app)?.read(id).map_err(unkept)?;
    *CURRENT.lock().expect("lock poisoned") = Some(Current { id, png });
    Ok(edits)
}

/// Keeps what was drawn on the current picture. Not async, so that changes stay in order.
#[tauri::command]
pub(crate) fn keep_edits(app: AppHandle, edits: String) -> Result<(), Failure> {
    let current = CURRENT.lock().expect("lock poisoned");
    let Some(Current { id, png }) = &*current else {
        return Ok(());
    };
    history(&app)?.update(*id, png, &edits).map_err(unkept)
}

/// Takes a screenshot out of the history, once it is saved or no longer wanted.
#[tauri::command]
pub(crate) fn remove_screenshot(app: AppHandle, id: u64) -> Result<(), Failure> {
    history(&app)?.remove(id).map_err(unkept)
}

#[tauri::command]
pub(crate) fn restore_screenshot(app: AppHandle, id: u64) -> Result<(), Failure> {
    history(&app)?.restore(id).map_err(unkept)
}

/// Languages whose text can be read in pictures.
#[tauri::command(async)]
pub(crate) fn readable_languages() -> Vec<String> {
    text_languages().unwrap_or_else(|error| {
        tracing::warn!(%error, "text recognition is not available");
        Vec::new()
    })
}

/// Reads the text in the PNG file in the request body, in the language of its header.
#[tauri::command(async)]
pub(crate) fn read_picture(request: Request<'_>) -> Result<String, Failure> {
    let unreadable = |detail: String| Failure::new("text", detail);
    let InvokeBody::Raw(png) = request.body() else {
        return Err(unreadable("the picture has the wrong form".to_owned()));
    };
    let language = request
        .headers()
        .get("language")
        .and_then(|language| language.to_str().ok())
        .ok_or_else(|| unreadable("no language was chosen".to_owned()))?;
    Screenshot::from_png(png)
        .and_then(|picture| read_text(&picture, language))
        .map_err(|error| unreadable(error.to_string()))
}

fn save(folder: &Path, png: &[u8]) -> Result<PathBuf, Failure> {
    let path = new_file(folder, "png")?;
    std::fs::write(&path, png).map_err(|error| Failure::new("folder", error))?;
    Ok(path)
}
