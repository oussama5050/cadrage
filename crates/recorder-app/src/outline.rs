//! Red frame on the screen around what will be recorded.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::CreateSolidBrush;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, HWND_TOPMOST, LWA_ALPHA, RegisterClassW, SW_HIDE,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetWindowDisplayAffinity,
    SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

/// Thickness of the line around the area, in physical pixels.
const LINE: i32 = 1;
/// Thickness and length of the strokes that mark the corners.
const CORNER: (i32, i32) = (3, 26);
/// Four sides, then two strokes for each corner.
const PIECES: usize = 12;

/// How solid the line and the corners are, so the screen shows through a little.
const LINE_ALPHA: u8 = 150;
const CORNER_ALPHA: u8 = 235;

/// A soft red, in the order Windows uses: blue, green, red.
const RED: COLORREF = COLORREF(0x0052_4fe8);

/// Area of the desktop in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Bounds {
    /// The parts of the frame, which lies inside the area.
    fn pieces(self) -> [Self; PIECES] {
        let Self {
            x,
            y,
            width,
            height,
        } = self;
        let piece = |x, y, width, height| Self {
            x,
            y,
            width,
            height,
        };
        let (thick, length) = (CORNER.0, CORNER.1.min(width / 2).min(height / 2));
        let (right, bottom) = (x + width, y + height);
        [
            piece(x, y, width, LINE),
            piece(x, bottom - LINE, width, LINE),
            piece(x, y, LINE, height),
            piece(right - LINE, y, LINE, height),
            piece(x, y, length, thick),
            piece(x, y, thick, length),
            piece(right - length, y, length, thick),
            piece(right - thick, y, thick, length),
            piece(x, bottom - thick, length, thick),
            piece(x, bottom - length, thick, length),
            piece(right - length, bottom - thick, length, thick),
            piece(right - thick, bottom - length, thick, length),
        ]
    }
}

/// One small window for each piece. A single window over the whole screen would look like a
/// full-screen game to other programs. The numbers are window handles.
static WINDOWS: OnceLock<[isize; PIECES]> = OnceLock::new();

/// Shows the frame around `bounds`, or hides it. Not async, because windows belong to the
/// thread that made them, and only the main one handles their messages.
#[tauri::command]
pub(crate) fn outline(bounds: Option<Bounds>) {
    if bounds.is_none() && WINDOWS.get().is_none() {
        return;
    }
    let windows = WINDOWS.get_or_init(|| {
        create().unwrap_or_else(|error| {
            tracing::warn!(%error, "the frame around the recorded area is not available");
            [0; PIECES]
        })
    });
    for (index, window) in windows
        .iter()
        .enumerate()
        .filter(|(_, window)| **window != 0)
    {
        let window = HWND(*window as *mut _);
        // SAFETY: the windows live as long as the program.
        unsafe {
            let Some(place) = bounds.map(|bounds| bounds.pieces()[index]) else {
                let _ = ShowWindow(window, SW_HIDE);
                continue;
            };
            let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
            if let Err(error) = SetWindowPos(
                window,
                Some(HWND_TOPMOST),
                place.x,
                place.y,
                place.width,
                place.height,
                flags,
            ) {
                tracing::warn!(%error, "the frame could not be moved");
            }
        }
    }
}

fn create() -> windows::core::Result<[isize; PIECES]> {
    // SAFETY: the names are constants, and `message` has the form Windows expects.
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(message),
            lpszClassName: w!("CadrageOutline"),
            hbrBackground: CreateSolidBrush(RED),
            ..Default::default()
        };
        if RegisterClassW(&raw const class) == 0 {
            return Err(windows::core::Error::from_thread());
        }
        let mut windows = [0; PIECES];
        for (index, piece) in windows.iter_mut().enumerate() {
            let alpha = if index < 4 { LINE_ALPHA } else { CORNER_ALPHA };
            let window = CreateWindowExW(
                // Lets the mouse through and stays out of the taskbar.
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                class.lpszClassName,
                None,
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )?;
            SetLayeredWindowAttributes(window, COLORREF(0), alpha, LWA_ALPHA)?;
            // Never part of a recording or a screenshot.
            SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE)?;
            *piece = window.0 as isize;
        }
        Ok(windows)
    }
}

unsafe extern "system" fn message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: the values come unchanged from Windows.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_stays_inside_the_area() {
        // A screen left of the main one.
        let area = Bounds {
            x: -1920,
            y: 40,
            width: 1920,
            height: 1080,
        };
        for side in area.pieces() {
            assert!(side.x >= area.x && side.y >= area.y, "{side:?}");
            assert!(side.x + side.width <= area.x + area.width, "{side:?}");
            assert!(side.y + side.height <= area.y + area.height, "{side:?}");
        }
    }
}
