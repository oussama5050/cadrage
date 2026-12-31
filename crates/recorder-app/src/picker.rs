//! Overlay for drawing a region to record or to take a picture of.

use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use recorder_core::{Area, Monitor, Target, monitors};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter as _, Manager as _, PhysicalPosition, PhysicalSize};

use crate::commands::Failure;
use crate::preferences::{PreferenceStore, Region};
use crate::screenshots;
use crate::windows_setup::{self, MAIN, PICKER};

/// Smallest side of a picture; anything less is a slip of the mouse.
const MIN_PICTURE_SIDE: u32 = 8;

/// Smallest side of a part that scrolls; less shows too little to join the pictures.
const MIN_SCROLLING_SIDE: u32 = 120;

/// What the region is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Purpose {
    Record,
    Screenshot,
    /// A picture of everything the region shows while it scrolls.
    Scroll,
}

/// What happens to the region the user drew.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Outcome {
    /// Do what the overlay was opened for.
    Use,
    /// Put a picture of it on the clipboard and leave everything else as it is.
    Copy,
    /// The user cancelled after drawing it, maybe by mistake.
    Cancel,
}

/// Who opened the overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opener {
    /// The main window, which steps aside meanwhile.
    Interface,
    /// The shortcut; the user wants a picture of what is there, so nothing moves.
    Shortcut,
}

/// Time the message about what happened to a picture stays.
const MESSAGE_TIME: Duration = Duration::from_millis(1_300);

/// What the overlay needs to draw itself.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PickerRequest {
    purpose: Purpose,
    monitor: String,
    width: u32,
    height: u32,
    min_side: u32,
    /// The region drawn last time on this screen.
    region: Option<Region>,
    /// Whether the main window stepped aside and should come back.
    #[serde(skip)]
    restore: bool,
}

static REQUEST: Mutex<Option<PickerRequest>> = Mutex::new(None);

/// Covers a screen with the overlay; `None` is the main screen.
#[tauri::command(async)]
pub(crate) fn open_picker(
    app: AppHandle,
    monitor: Option<String>,
    purpose: Purpose,
) -> Result<(), Failure> {
    let screens = monitors();
    let monitor = screens
        .iter()
        .find(|screen| Some(screen.name()) == monitor.as_deref())
        .or_else(|| screens.iter().find(|screen| screen.is_primary()))
        .ok_or_else(|| Failure::new("monitor", "no display is connected"))?;
    open(&app, monitor, purpose, Opener::Interface)
}

/// Takes a picture while recording, from the bar.
#[tauri::command(async)]
pub(crate) fn shoot_region(app: AppHandle) {
    open_at_pointer(&app);
}

/// Covers the screen the pointer is on, as the screenshot shortcut does.
pub(crate) fn open_at_pointer(app: &AppHandle) {
    let screens = monitors();
    let pointer = app.cursor_position().unwrap_or_default();
    let contains = |screen: &&Monitor| {
        let within = |at: f64, start: i32, length: u32| {
            at >= f64::from(start) && at < f64::from(start) + f64::from(length)
        };
        within(pointer.x, screen.x(), screen.width())
            && within(pointer.y, screen.y(), screen.height())
    };
    let Some(monitor) = screens.iter().find(contains).or(screens.first()) else {
        return;
    };
    if let Err(error) = open(app, monitor, Purpose::Screenshot, Opener::Shortcut) {
        tracing::warn!(error = %error.detail, "the overlay could not be opened");
    }
}

fn open(
    app: &AppHandle,
    monitor: &Monitor,
    purpose: Purpose,
    opener: Opener,
) -> Result<(), Failure> {
    let mut current = REQUEST.lock().expect("lock poisoned");
    if current.is_some() {
        // Already open; pressing the shortcut again must not reset the drawing.
        return Ok(());
    }
    // A picture usually needs a new area; a recording often repeats the last one.
    let region = match purpose {
        Purpose::Record => app.state::<PreferenceStore>().current().region,
        Purpose::Screenshot | Purpose::Scroll => None,
    };
    let request = PickerRequest {
        purpose,
        monitor: monitor.name().to_owned(),
        width: monitor.width(),
        height: monitor.height(),
        min_side: match purpose {
            Purpose::Record => Area::MIN_SIDE,
            Purpose::Screenshot => MIN_PICTURE_SIDE,
            Purpose::Scroll => MIN_SCROLLING_SIDE,
        },
        region: region.filter(|region| region.monitor == monitor.name()),
        restore: opener == Opener::Interface,
    };
    show(app, monitor, &request).map_err(|error| Failure::new("picker", error))?;
    *current = Some(request);
    Ok(())
}

fn show(app: &AppHandle, monitor: &Monitor, request: &PickerRequest) -> tauri::Result<()> {
    if let Some(main) = app.get_webview_window(MAIN)
        && request.restore
    {
        main.minimize()?;
    }
    let Some(picker) = app.get_webview_window(PICKER) else {
        return Ok(());
    };
    windows_setup::cover_screen(
        &picker,
        PhysicalPosition::new(monitor.x(), monitor.y()),
        PhysicalSize::new(monitor.width(), monitor.height()),
    )?;
    // It lets the mouse through while it shows a message.
    picker.set_ignore_cursor_events(false)?;
    picker.emit("picker", request)?;
    picker.show()?;
    picker.set_focus()
}

/// Closes the overlay; `region` is `None` when the user cancels before drawing one.
#[tauri::command(async)]
pub(crate) fn finish_picker(
    app: AppHandle,
    region: Option<Region>,
    outcome: Outcome,
) -> Result<(), Failure> {
    let Some(request) = REQUEST.lock().expect("lock poisoned").take() else {
        return Ok(());
    };
    let window = |error: tauri::Error| Failure::new("picker", error);
    if let Some(picker) = app.get_webview_window(PICKER) {
        picker.hide().map_err(window)?;
        windows_setup::rest(&picker);
    }
    if outcome == Outcome::Cancel {
        let kept = request.purpose == Purpose::Screenshot
            && region.is_some_and(|region| keep_cancelled(&app, &region));
        if request.restore {
            screenshots::show_main(&app).map_err(window)?;
        }
        return if kept {
            say(&app, "kept").map_err(window)
        } else {
            Ok(())
        };
    }
    if let (Outcome::Copy, Some(region)) = (outcome, &region) {
        let result = find_monitor(region)
            .and_then(|monitor| screenshots::copy(&app, &Target::Region(monitor, region.into())));
        if request.restore {
            screenshots::show_main(&app).map_err(window)?;
        }
        return match result {
            Ok(()) => say(&app, "copied").map_err(window),
            Err(_) => report(&app, result),
        };
    }
    let result = match (request.purpose, region) {
        (purpose @ (Purpose::Screenshot | Purpose::Scroll), Some(region)) => {
            let recording = app.state::<crate::session::Session>().is_active();
            let result = picture(&app, &region, purpose);
            if recording {
                return report(&app, result);
            }
            result
        }
        (Purpose::Record, Some(region)) => {
            app.emit_to(MAIN, "region", region).map_err(window)?;
            Ok(())
        }
        (_, None) if request.restore => Ok(()),
        (_, None) => return Ok(()),
    };
    screenshots::show_main(&app).map_err(window)?;
    report(&app, result)
}

/// Shows a failure in the main window, because the overlay is already closed.
fn report(app: &AppHandle, result: Result<(), Failure>) -> Result<(), Failure> {
    if let Err(failure) = result {
        app.emit_to(MAIN, "failed", failure)
            .map_err(|error| Failure::new("picker", error))?;
    }
    Ok(())
}

/// Puts a cancelled picture in the history, if the user wants that. Tells whether it is there;
/// a failure is not worth interrupting someone who wanted nothing.
fn keep_cancelled(app: &AppHandle, region: &Region) -> bool {
    if !app.state::<PreferenceStore>().current().keep_cancelled {
        return false;
    }
    let result = find_monitor(region)
        .and_then(|monitor| screenshots::keep(app, &Target::Region(monitor, region.into())));
    if let Err(failure) = &result {
        tracing::warn!(error = %failure.detail, "the cancelled picture was not kept");
    }
    result.is_ok()
}

/// Shows a short message where the region was, without taking the keyboard or the mouse.
/// `message` is the name of its text in the interface.
fn say(app: &AppHandle, message: &str) -> tauri::Result<()> {
    let Some(picker) = app.get_webview_window(PICKER) else {
        return Ok(());
    };
    picker.set_ignore_cursor_events(true)?;
    picker.emit("message", message)?;
    windows_setup::show_quietly(&picker)?;
    thread::sleep(MESSAGE_TIME);
    // The next region may already be drawn on it. The lock is free while Windows works,
    // because the main thread may be waiting for it.
    let in_use = REQUEST.lock().expect("lock poisoned").is_some();
    if in_use {
        Ok(())
    } else {
        windows_setup::hide_quietly(&picker)
    }
}

fn find_monitor(region: &Region) -> Result<Monitor, Failure> {
    monitors()
        .into_iter()
        .find(|screen| screen.name() == region.monitor)
        .ok_or_else(|| Failure::new("monitor", &region.monitor))
}

fn picture(app: &AppHandle, region: &Region, purpose: Purpose) -> Result<(), Failure> {
    let monitor = find_monitor(region)?;
    if purpose == Purpose::Scroll {
        return screenshots::take_scrolling(app, &monitor, region.into());
    }
    screenshots::take(app, &Target::Region(monitor, region.into()))
}
