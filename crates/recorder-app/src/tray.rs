//! Icon beside the clock.

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager as _, Wry};

use crate::editor::Editor;
use crate::preferences::{Language, PreferenceStore};
use crate::session::{self, Session, SessionState};
use crate::{picker, screenshots};

/// Items of the menu whose text or use changes.
struct Items {
    open: MenuItem<Wry>,
    record: MenuItem<Wry>,
    pause: MenuItem<Wry>,
    controls: MenuItem<Wry>,
    screenshot: MenuItem<Wry>,
    quit: MenuItem<Wry>,
}

/// Creates the icon. It stays until the program ends.
pub(crate) fn create(app: &AppHandle) -> tauri::Result<()> {
    let item = |id: &str| MenuItem::with_id(app, id, "", true, None::<&str>);
    let items = Items {
        open: item("open")?,
        record: item("record")?,
        pause: item("pause")?,
        controls: item("controls")?,
        screenshot: item("screenshot")?,
        quit: item("quit")?,
    };
    let line = || PredefinedMenuItem::separator(app);
    let menu = Menu::with_items(
        app,
        &[
            &items.open,
            &line()?,
            &items.record,
            &items.pause,
            &items.controls,
            &items.screenshot,
            &line()?,
            &items.quit,
        ],
    )?;
    let mut icon = TrayIconBuilder::with_id("cadrage")
        .tooltip("Cadrage")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| run(app, event.id().as_ref()))
        .on_tray_icon_event(|icon, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                activate(icon.app_handle());
            }
        });
    if let Some(picture) = app.default_window_icon() {
        icon = icon.icon(picture.clone());
    }
    icon.build(app)?;
    app.manage(items);
    update(app);
    Ok(())
}

/// The controls while recording, or else the program.
fn activate(app: &AppHandle) {
    if app.state::<Session>().is_active() {
        session::toggle_controls(app);
    } else {
        open(app);
    }
}

fn open(app: &AppHandle) {
    if let Err(error) = screenshots::show_main(app) {
        tracing::warn!(%error, "the main window could not be shown");
    }
}

fn run(app: &AppHandle, item: &str) {
    match item {
        "open" => open(app),
        "record" => session::toggle(app),
        "pause" => session::toggle_pause(app),
        "controls" => session::toggle_controls(app),
        "screenshot" => picker::open_at_pointer(app),
        "quit" if !app.state::<Session>().is_active() => {
            // Otherwise half a file would stay behind.
            app.state::<Editor>().abandon();
            app.exit(0);
        }
        _ => {}
    }
}

/// Fits the menu to what the program is doing, in the language of the interface.
pub(crate) fn update(app: &AppHandle) {
    let Some(items) = app.try_state::<Items>() else {
        return;
    };
    let state = app.state::<Session>().state();
    let french = match app.state::<PreferenceStore>().current().language {
        Some(language) => language == Language::French,
        None => windows_speaks_french(),
    };
    let choose = |english: &'static str, other: &'static str| if french { other } else { english };
    let idle = matches!(state, SessionState::Idle);
    let recording = matches!(state, SessionState::Recording { .. });
    let paused = matches!(state, SessionState::Recording { paused: true, .. });
    let hidden = app.state::<Session>().controls_hidden();
    let texts = [
        (&items.open, choose("Open Cadrage", "Ouvrir Cadrage"), true),
        (
            &items.record,
            if idle {
                choose("Start recording", "Démarrer l’enregistrement")
            } else {
                choose("Stop recording", "Arrêter l’enregistrement")
            },
            !matches!(state, SessionState::Saving),
        ),
        (
            &items.pause,
            if paused {
                choose("Resume", "Reprendre")
            } else {
                choose("Pause", "Pause")
            },
            recording,
        ),
        (
            &items.controls,
            if hidden {
                choose("Show the controls", "Afficher les commandes")
            } else {
                choose("Hide the controls", "Masquer les commandes")
            },
            recording,
        ),
        (
            &items.screenshot,
            choose("Screenshot of a region", "Capture d’une zone"),
            true,
        ),
        // Quitting would cut the recording short.
        (&items.quit, choose("Quit", "Quitter"), idle),
    ];
    for (item, text, enabled) in texts {
        if let Err(error) = item.set_text(text).and_then(|()| item.set_enabled(enabled)) {
            tracing::warn!(%error, "the menu beside the clock is not up to date");
        }
    }
}

fn windows_speaks_french() -> bool {
    /// Primary language in the lower ten bits of a Windows language number.
    const FRENCH: u16 = 0x0c;
    // SAFETY: takes no input.
    unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() & 0x3ff == FRENCH }
}
