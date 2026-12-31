//! Window with the picture of a camera. It is on the screen, so it is recorded with it.

use std::sync::Mutex;

use recorder_core::AppWindow;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter as _, Manager as _, State};

use crate::outline::Bounds;
use crate::preferences::{CameraShape, PreferenceStore};
use crate::windows_setup::{self, CAMERA, MAIN};

/// Distance to the corner of the recorded area, in logical pixels.
const MARGIN: f64 = 24.0;
/// Largest part of the screen for a camera that is recorded alone.
const ALONE_PART: f64 = 0.8;

/// How the camera is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CameraMode {
    /// Small, over the recorded area.
    Corner,
    /// Large and without decoration, because it is all that is recorded.
    Alone,
}

/// Sent to the page as the `camera` event; `None` turns the camera off.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Camera {
    mode: CameraMode,
    /// Identifier the page knows; `None` is the first camera.
    device: Option<String>,
    /// Where it goes: the recorded area, or the screen.
    bounds: Bounds,
}

#[derive(Debug, Default)]
pub(crate) struct CameraState(Mutex<Current>);

#[derive(Debug, Default)]
struct Current {
    camera: Option<Camera>,
    /// Size of the pictures, once the first one has arrived.
    picture: Option<(u32, u32)>,
}

/// Turns the camera on or off, or changes how it is shown.
#[tauri::command(async)]
pub(crate) fn set_camera(app: AppHandle, camera: Option<Camera>) -> tauri::Result<()> {
    let state = app.state::<CameraState>();
    let same_device = {
        let mut current = state.0.lock().expect("lock poisoned");
        let same = matches!((&current.camera, &camera), (Some(old), Some(new)) if old.device == new.device);
        current.camera.clone_from(&camera);
        if !same {
            current.picture = None;
        }
        same
    };
    let Some(window) = app.get_webview_window(CAMERA) else {
        return Ok(());
    };
    if !same_device {
        // It comes back with the first picture, so it is never an empty box.
        windows_setup::hide_quietly(&window)?;
    }
    window.emit("camera", &camera)?;
    if same_device { arrange(&app) } else { Ok(()) }
}

/// The page has the first picture, whose size it tells.
#[tauri::command(async)]
pub(crate) fn camera_ready(
    app: AppHandle,
    state: State<'_, CameraState>,
    width: u32,
    height: u32,
) -> tauri::Result<()> {
    state.0.lock().expect("lock poisoned").picture = Some((width.max(1), height.max(1)));
    arrange(&app)
}

/// Applies a new shape or size.
pub(crate) fn restyle(app: &AppHandle) {
    let arranged = arrange(app).and_then(|()| {
        let camera = {
            let state = app.state::<CameraState>();
            state.0.lock().expect("lock poisoned").camera.clone()
        };
        app.emit_to(CAMERA, "camera", camera)
    });
    if let Err(error) = arranged {
        tracing::warn!(%error, "the camera could not be changed");
    }
}

/// The window to record, if the camera shows something.
pub(crate) fn window(app: &AppHandle) -> Option<AppWindow> {
    let state = app.state::<CameraState>();
    let ready = state.0.lock().expect("lock poisoned").picture.is_some();
    let window = app.get_webview_window(CAMERA).filter(|_| ready)?;
    Some(AppWindow::from_id(window.hwnd().ok()?.0 as isize))
}

/// Gives the window its size and place, and shows it once there is a picture.
fn arrange(app: &AppHandle) -> tauri::Result<()> {
    let (camera, picture) = {
        let state = app.state::<CameraState>();
        let current = state.0.lock().expect("lock poisoned");
        match (current.camera.clone(), current.picture) {
            (Some(camera), Some(picture)) => (camera, picture),
            _ => return Ok(()),
        }
    };
    let Some(window) = app.get_webview_window(CAMERA) else {
        return Ok(());
    };
    let preferences = app.state::<PreferenceStore>().current();
    let area = camera.bounds;
    let (left, top, width, height) = match camera.mode {
        CameraMode::Corner => {
            let scale = window.scale_factor()?;
            let square = preferences.camera_shape == CameraShape::Circle;
            let (width, height) = corner_size(
                picture,
                (f64::from(preferences.camera_size) * scale).round(),
                square,
                area,
            );
            let margin = (MARGIN * scale) as i32;
            (
                area.x + margin.min(area.width - width),
                area.y + (area.height - height - margin).max(0),
                width,
                height,
            )
        }
        CameraMode::Alone => {
            let (width, height) = alone_size(picture, area);
            (
                area.x + (area.width - width) / 2,
                area.y + (area.height - height) / 2,
                width,
                height,
            )
        }
    };
    windows_setup::place_quietly(&window, left, top, width, height)?;
    window.set_always_on_top(camera.mode == CameraMode::Corner)?;
    windows_setup::show_quietly(&window)?;
    if camera.mode == CameraMode::Alone
        && let Some(main) = app.get_webview_window(MAIN)
    {
        // It is large, and would hide the button that starts the recording.
        windows_setup::put_behind(&window, &main)?;
    }
    Ok(())
}

/// Size over the recorded area: `width` wide, but never most of the area.
fn corner_size(picture: (u32, u32), width: f64, square: bool, area: Bounds) -> (i32, i32) {
    let ratio = if square {
        1.0
    } else {
        f64::from(picture.0) / f64::from(picture.1)
    };
    // An upright picture gets the same height as a wide one gets width.
    let width = if ratio < 1.0 { width * ratio } else { width };
    let width = width
        .min(f64::from(area.width) / 2.0)
        .min(f64::from(area.height) / 2.0 * ratio);
    (width.round() as i32, (width / ratio).round() as i32)
}

/// The size of the picture itself, so nothing is lost, or as much as fits.
fn alone_size(picture: (u32, u32), area: Bounds) -> (i32, i32) {
    let (width, height) = (f64::from(picture.0), f64::from(picture.1));
    let scale = (f64::from(area.width) * ALONE_PART / width)
        .min(f64::from(area.height) * ALONE_PART / height)
        .min(1.0);
    let side = |length: f64| (length * scale).round() as i32;
    (side(width), side(height))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Bounds = Bounds {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    };

    #[test]
    fn a_camera_alone_keeps_its_own_size_if_it_fits() {
        assert_eq!(alone_size((1280, 720), SCREEN), (1280, 720));
        assert_eq!(alone_size((1920, 1080), SCREEN), (1536, 864));
        assert_eq!(alone_size((720, 1280), SCREEN), (486, 864));
    }

    #[test]
    fn a_camera_in_the_corner_leaves_room_for_the_recording() {
        assert_eq!(corner_size((1280, 720), 320.0, false, SCREEN), (320, 180));
        assert_eq!(corner_size((720, 1280), 320.0, false, SCREEN), (180, 320));
        assert_eq!(corner_size((1280, 720), 320.0, true, SCREEN), (320, 320));
        let small = Bounds {
            width: 300,
            height: 200,
            ..SCREEN
        };
        assert_eq!(corner_size((1280, 720), 320.0, true, small), (100, 100));
    }
}
