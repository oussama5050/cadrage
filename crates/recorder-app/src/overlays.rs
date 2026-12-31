//! Windows that help while recording: the drawing board and the script to read.

use std::sync::Mutex;

use recorder_core::{Monitor, Target};
use serde::Serialize;
use tauri::{AppHandle, Emitter as _, Manager as _, PhysicalPosition, PhysicalSize, State};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SetForegroundWindow};

use crate::preferences::{PreferenceStore, Preferences};
use crate::windows_setup::{self, BAR, BOARD, MAIN, PROMPTER};

/// Distance between the script and the top of the screen, in logical pixels. Close to the
/// top, so the eyes stay near a camera.
const PROMPTER_MARGIN: f64 = 24.0;

/// What is open; sent as the `overlays` event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Overlays {
    /// Drawings appear only in recordings of a screen or region.
    can_draw: bool,
    drawing: bool,
    can_prompt: bool,
    prompting: bool,
    /// Window that was in front before drawing began.
    #[serde(skip)]
    previous: isize,
}

/// The current [`Overlays`]. Never locked while calling a window, because that waits for the
/// main thread, which may be waiting for the lock.
#[derive(Debug, Default)]
pub(crate) struct OverlayState(Mutex<Overlays>);

impl OverlayState {
    fn get(&self) -> Overlays {
        *self.0.lock().expect("lock poisoned")
    }

    /// Changes the state and returns the new one.
    fn update(&self, change: impl FnOnce(&mut Overlays)) -> Overlays {
        let mut overlays = self.0.lock().expect("lock poisoned");
        change(&mut overlays);
        *overlays
    }
}

/// Prepares the windows for a recording of `target` on `monitor`.
pub(crate) fn begin(
    app: &AppHandle,
    monitor: &Monitor,
    target: &Target,
    preferences: &Preferences,
) -> tauri::Result<()> {
    let has_script = !preferences.script.trim().is_empty();
    let overlays = app.state::<OverlayState>().update(|overlays| {
        *overlays = Overlays {
            can_draw: matches!(
                target,
                Target::Monitor(_) | Target::Monitors(_) | Target::Region(..)
            ),
            can_prompt: has_script,
            prompting: has_script && preferences.show_script,
            ..Overlays::default()
        };
    });
    let corner = PhysicalPosition::new(monitor.x(), monitor.y());
    if let Some(board) = app.get_webview_window(BOARD) {
        board.set_position(corner)?;
        board.set_size(PhysicalSize::new(monitor.width(), monitor.height()))?;
        board.emit("board-clear", ())?;
    }
    if let Some(prompter) = app.get_webview_window(PROMPTER) {
        prompter.set_position(corner)?;
        let width = prompter.outer_size()?.width;
        let margin = (PROMPTER_MARGIN * prompter.scale_factor()?) as i32;
        prompter.set_position(PhysicalPosition::new(
            corner.x + (monitor.width().saturating_sub(width) / 2).cast_signed(),
            corner.y + margin,
        ))?;
        prompter.emit("script", preferences)?;
        if overlays.prompting {
            windows_setup::show_quietly(&prompter)?;
        }
    }
    app.emit("overlays", overlays)
}

/// Closes everything that [`begin`] or the user opened.
pub(crate) fn end(app: &AppHandle) -> tauri::Result<()> {
    set_drawing(app.clone(), false)?;
    let overlays = app
        .state::<OverlayState>()
        .update(|overlays| *overlays = Overlays::default());
    if let Some(board) = app.get_webview_window(BOARD) {
        board.hide()?;
        windows_setup::rest(&board);
    }
    if let Some(prompter) = app.get_webview_window(PROMPTER) {
        windows_setup::hide_quietly(&prompter)?;
    }
    app.emit("overlays", overlays)
}

/// Starts or ends drawing, as the shortcut does.
pub(crate) fn toggle_drawing(app: &AppHandle) {
    let drawing = app.state::<OverlayState>().get().drawing;
    if let Err(error) = set_drawing(app.clone(), !drawing) {
        tracing::warn!(%error, "the drawing board could not be changed");
    }
}

/// Lets the mouse draw on the screen, or gives it back to the programs below.
#[tauri::command(async)]
pub(crate) fn set_drawing(app: AppHandle, on: bool) -> tauri::Result<()> {
    let state = app.state::<OverlayState>();
    let before = state.get();
    if on == before.drawing || (on && !before.can_draw) {
        return Ok(());
    }
    // SAFETY: takes no input.
    let front = unsafe { GetForegroundWindow() }.0 as isize;
    let overlays = state.update(|overlays| {
        overlays.drawing = on;
        if on {
            overlays.previous = front;
        }
    });
    if let Some(board) = app.get_webview_window(BOARD) {
        if on {
            if let Some(monitor) = board.current_monitor()? {
                windows_setup::cover_screen(&board, *monitor.position(), *monitor.size())?;
            }
            // Tauri must know that the board is visible, or the next change hides it.
            board.show()?;
            board.set_ignore_cursor_events(false)?;
            board.set_focus()?;
        } else {
            // Finished drawings stay visible, but clicks go through them.
            board.set_ignore_cursor_events(true)?;
            // SAFETY: Windows accepts any value here and ignores stale handles.
            let _ = unsafe { SetForegroundWindow(HWND(before.previous as *mut _)) };
        }
    }
    app.emit("overlays", overlays)
}

/// Room the open panel of the bar needs, in logical pixels.
const PANEL_ROOM: f64 = 170.0;

/// Whether the panel of the bar has to open upwards, because there is no room below.
#[tauri::command(async)]
pub(crate) fn bar_opens_up(app: AppHandle) -> tauri::Result<bool> {
    let Some(bar) = app.get_webview_window(BAR) else {
        return Ok(false);
    };
    let Some(monitor) = bar.current_monitor()? else {
        return Ok(false);
    };
    let area = monitor.work_area();
    let end = area.position.y + area.size.height.cast_signed();
    let needed = (PANEL_ROOM * bar.scale_factor()?) as i32;
    let bottom = bar.outer_position()?.y + bar.outer_size()?.height.cast_signed();
    Ok(bottom + needed > end)
}

/// Gives the bar a size in logical pixels. Its right edge stays where it is, and so does the
/// bottom one if the panel opens upwards (`up`), or else the top one.
#[tauri::command(async)]
pub(crate) fn fit_bar(app: AppHandle, width: f64, height: f64, up: bool) -> tauri::Result<()> {
    let Some(bar) = app.get_webview_window(BAR) else {
        return Ok(());
    };
    let scale = bar.scale_factor()?;
    let pixels = |logical: f64| (logical * scale).ceil() as i32;
    let (width, height) = (pixels(width), pixels(height));
    let (position, size) = (bar.outer_position()?, bar.outer_size()?);
    let left = position.x + size.width.cast_signed() - width;
    let top = if up {
        position.y + size.height.cast_signed() - height
    } else {
        position.y
    };
    windows_setup::place_quietly(&bar, left, top, width, height)
}

/// Hides the board once nothing is drawn on it, so it costs nothing.
#[tauri::command(async)]
pub(crate) fn hide_board(app: AppHandle, state: State<'_, OverlayState>) -> tauri::Result<()> {
    match app.get_webview_window(BOARD) {
        Some(board) if !state.get().drawing => {
            windows_setup::rest(&board);
            board.hide()
        }
        _ => Ok(()),
    }
}

#[tauri::command(async)]
pub(crate) fn set_prompting(
    app: AppHandle,
    state: State<'_, OverlayState>,
    on: bool,
) -> tauri::Result<()> {
    let overlays = state.update(|overlays| overlays.prompting = on && overlays.can_prompt);
    if let Some(prompter) = app.get_webview_window(PROMPTER) {
        if overlays.prompting {
            windows_setup::show_quietly(&prompter)?;
        } else {
            windows_setup::hide_quietly(&prompter)?;
        }
    }
    app.emit("overlays", overlays)
}

#[tauri::command]
pub(crate) fn overlays(state: State<'_, OverlayState>) -> Overlays {
    state.get()
}

/// Keeps the text size and speed chosen while reading.
#[tauri::command(async)]
pub(crate) fn save_script_style(
    app: AppHandle,
    store: State<'_, PreferenceStore>,
    size: u32,
    speed: u32,
) -> Result<(), crate::commands::Failure> {
    let failed = |error: String| crate::commands::Failure::new("save", error);
    let mut preferences = store.current();
    preferences.script_size = size;
    preferences.script_speed = speed;
    store
        .save(preferences.clone())
        .map_err(|error| failed(format!("{error:#}")))?;
    // The main window sends all preferences back when one changes, so it must know.
    app.emit_to(MAIN, "preferences", preferences)
        .map_err(|error| failed(error.to_string()))
}
