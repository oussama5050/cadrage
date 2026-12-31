//! Creates the windows of the program.

use recorder_core::AppWindow;
use tauri::window::Color;
use tauri::{
    AppHandle, Emitter as _, LogicalSize, Manager as _, PhysicalPosition, PhysicalSize, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE,
    SWP_NOZORDER, SetWindowPos, ShowWindow,
};

use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL, COREWEBVIEW2_PERMISSION_KIND_CAMERA,
    COREWEBVIEW2_PERMISSION_STATE_ALLOW, ICoreWebView2_13, ICoreWebView2_19, ICoreWebView2Profile4,
};
use webview2_com::SetPermissionStateCompletedHandler;
use windows::core::{Interface as _, w};

use crate::preferences::{self, PreferenceStore, Theme};
use crate::startup;

pub(crate) const MAIN: &str = "main";
/// Floating controls shown while recording.
pub(crate) const BAR: &str = "bar";
/// Full screen overlay for drawing a region.
pub(crate) const PICKER: &str = "picker";

/// Transparent sheet to draw on; the only one that appears in recordings.
pub(crate) const BOARD: &str = "board";
/// Picture of the camera, which appears in recordings too.
pub(crate) const CAMERA: &str = "camera";
/// Text to read aloud.
pub(crate) const PROMPTER: &str = "prompter";

/// First size of the bar in logical pixels; the page then makes it fit.
const BAR_SIZE: (f64, f64) = (230.0, 44.0);

/// What the main window needs for a theme; sizes are in logical pixels.
struct Frame {
    size: (f64, f64),
    smallest: (f64, f64),
    /// Whether Windows draws the title bar, or else the page.
    title_bar: bool,
    /// Shown before the page is ready.
    colour: Color,
}

impl Frame {
    fn of(theme: Theme) -> Self {
        match theme {
            Theme::Classic => Self {
                size: (980.0, 704.0),
                smallest: (820.0, 704.0),
                title_bar: true,
                colour: Color(0xe3, 0xeb, 0xea, 0xff),
            },
            Theme::Compact => Self {
                size: (900.0, 480.0),
                smallest: (900.0, 480.0),
                title_bar: false,
                colour: Color(0x19, 0x19, 0x1b, 0xff),
            },
        }
    }
}

/// Gives the main window the size and title bar of `theme`.
pub(crate) fn change_theme(app: &AppHandle, theme: Theme) -> tauri::Result<()> {
    let Some(main) = app.get_webview_window(MAIN) else {
        return Ok(());
    };
    let frame = Frame::of(theme);
    main.unmaximize()?;
    main.set_background_color(Some(frame.colour))?;
    main.set_decorations(frame.title_bar)?;
    main.set_min_size(Some(LogicalSize::new(frame.smallest.0, frame.smallest.1)))?;
    main.set_size(LogicalSize::new(frame.size.0, frame.size.1))?;
    // The larger window could otherwise reach outside the screen.
    main.center()
}

pub(crate) fn create(app: &AppHandle) -> anyhow::Result<()> {
    let data = preferences::data_directory(app)?.join("webview");
    let window = |label, page: &str| {
        WebviewWindowBuilder::new(app, label, WebviewUrl::App(page.into()))
            .title("Cadrage")
            .data_directory(data.clone())
    };
    let frame = Frame::of(app.state::<PreferenceStore>().current().theme);
    window(MAIN, "index.html")
        .inner_size(frame.size.0, frame.size.1)
        .min_inner_size(frame.smallest.0, frame.smallest.1)
        .decorations(frame.title_bar)
        .background_color(frame.colour)
        .center()
        // Windows starts the program without anybody asking for its window.
        .visible(!startup::in_background())
        .build()?;
    let overlay = |label, page| {
        window(label, page)
            .visible(false)
            .decorations(false)
            .shadow(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
    };
    let board = overlay(BOARD, "board.html").build()?;
    // Owned windows stay above their owner, so drawings never cover the controls.
    overlay(BAR, "bar.html")
        .owner(&board)?
        .inner_size(BAR_SIZE.0, BAR_SIZE.1)
        // Windows leaves protected windows out of every recording.
        .content_protected(true)
        .focused(false)
        .build()?;
    overlay(PROMPTER, "prompter.html")
        .owner(&board)?
        .inner_size(640.0, 230.0)
        .min_inner_size(360.0, 150.0)
        .resizable(true)
        .content_protected(true)
        .focused(false)
        .build()?;
    let camera = overlay(CAMERA, "camera.html")
        .inner_size(320.0, 180.0)
        .focused(false)
        .build()?;
    allow_camera(&camera)?;
    // Protected too, for pictures taken during a recording.
    overlay(PICKER, "picker.html")
        .content_protected(true)
        .build()?;
    for (label, window) in app.webview_windows() {
        if label != MAIN || startup::in_background() {
            rest(&window);
        }
    }
    Ok(())
}

/// Asks a page that nobody sees to use less memory. It keeps running.
pub(crate) fn rest(window: &WebviewWindow) {
    set_memory_target(window, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
}

/// Ends [`rest`], so the page is fast again.
pub(crate) fn wake(window: &WebviewWindow) {
    set_memory_target(window, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL);
}

fn set_memory_target(window: &WebviewWindow, level: COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL) {
    let asked = window.with_webview(move |webview| {
        // SAFETY: plain calls on the thread of the window.
        let set = unsafe {
            webview.controller().CoreWebView2().and_then(|page| {
                page.cast::<ICoreWebView2_19>()?
                    .SetMemoryUsageTargetLevel(level)
            })
        };
        if let Err(error) = set {
            tracing::debug!(%error, "saving memory needs a newer version of WebView2");
        }
    });
    if let Err(error) = asked {
        tracing::warn!(%error, "a window could not be asked to save memory");
    }
}

/// Lets the pages use the camera without asking. They only do after the user turns it on.
fn allow_camera(window: &WebviewWindow) -> tauri::Result<()> {
    let app = window.app_handle().clone();
    window.with_webview(move |webview| {
        // SAFETY: plain calls on the thread of the window, with constant text.
        let allowed = unsafe {
            webview
                .controller()
                .CoreWebView2()
                .and_then(|page| page.cast::<ICoreWebView2_13>()?.Profile())
                .and_then(|profile| {
                    profile.cast::<ICoreWebView2Profile4>()?.SetPermissionState(
                        COREWEBVIEW2_PERMISSION_KIND_CAMERA,
                        w!("http://tauri.localhost"),
                        COREWEBVIEW2_PERMISSION_STATE_ALLOW,
                        &SetPermissionStateCompletedHandler::create(Box::new(move |result| {
                            // Only now does the page learn the names of the cameras.
                            if let Err(error) = app.emit_to(MAIN, "camera-allowed", ()) {
                                tracing::warn!(%error, "the cameras stay without names");
                            }
                            result
                        })),
                    )
                })
        };
        if let Err(error) = allowed {
            tracing::warn!(%error, "the camera needs a newer version of WebView2");
        }
    })
}

/// Lays an overlay that takes the keyboard over a screen. Call it before showing the overlay.
///
/// Programs that help in games take every window that covers the whole screen for a game, and
/// would start working over the desktop. So one row of pixels stays free, unless the user
/// turned game mode on and really is in a full-screen program.
pub(crate) fn cover_screen(
    window: &WebviewWindow,
    position: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
) -> tauri::Result<()> {
    let game_mode = window.state::<PreferenceStore>().current().game_mode;
    let in_game = game_mode && AppWindow::foreground().is_some_and(|front| front.fills_screen());
    let free_rows = u32::from(!in_game);
    wake(window);
    window.set_position(position)?;
    window.set_size(PhysicalSize::new(size.width, size.height - free_rows))
}

/// Shows a window without taking the keyboard from the program in front.
///
/// Tauri does not learn about it, so use [`hide_quietly`] to hide the window again.
pub(crate) fn show_quietly(window: &WebviewWindow) -> tauri::Result<()> {
    let handle = HWND(window.hwnd()?.0);
    wake(window);
    // SAFETY: the window exists as long as the program runs.
    let _ = unsafe { ShowWindow(handle, SW_SHOWNOACTIVATE) };
    Ok(())
}

/// Moves and resizes a window in one step, without taking the keyboard.
pub(crate) fn place_quietly(
    window: &WebviewWindow,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
) -> tauri::Result<()> {
    let handle = HWND(window.hwnd()?.0);
    let flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER;
    // SAFETY: the window exists as long as the program runs.
    if let Err(error) = unsafe { SetWindowPos(handle, None, left, top, width, height, flags) } {
        tracing::warn!(%error, "a window could not be resized");
    }
    Ok(())
}

/// Puts a window right behind another one, so it covers nothing of it.
pub(crate) fn put_behind(window: &WebviewWindow, other: &WebviewWindow) -> tauri::Result<()> {
    let (handle, front) = (HWND(window.hwnd()?.0), HWND(other.hwnd()?.0));
    let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER;
    // SAFETY: both windows exist as long as the program runs.
    if let Err(error) = unsafe { SetWindowPos(handle, Some(front), 0, 0, 0, 0, flags) } {
        tracing::warn!(%error, "a window could not be put behind another one");
    }
    Ok(())
}

/// Hides a window shown by [`show_quietly`].
pub(crate) fn hide_quietly(window: &WebviewWindow) -> tauri::Result<()> {
    let handle = HWND(window.hwnd()?.0);
    // SAFETY: the window exists as long as the program runs.
    let _ = unsafe { ShowWindow(handle, SW_HIDE) };
    rest(window);
    Ok(())
}
