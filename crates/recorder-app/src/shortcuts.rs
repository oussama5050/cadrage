//! Keys that work while another program is in front.

use tauri::AppHandle;
use tauri_plugin_global_shortcut::{GlobalShortcutExt as _, ShortcutState};

use crate::preferences::{Action, Shortcuts};
use crate::{overlays, picker, session};

/// The shortcuts that another program already uses.
pub(crate) fn taken(app: &AppHandle, shortcuts: &Shortcuts) -> Vec<Action> {
    let keys = app.global_shortcut();
    shortcuts
        .iter()
        .filter(|(_, shortcut)| !keys.is_registered(shortcut.as_str()))
        .map(|(action, _)| *action)
        .collect()
}

/// Replaces the registered shortcuts; returns the ones Windows refused.
pub(crate) fn register(app: &AppHandle, shortcuts: &Shortcuts) -> anyhow::Result<Vec<Action>> {
    let keys = app.global_shortcut();
    keys.unregister_all()?;
    let mut refused = Vec::new();
    for (action, shortcut) in shortcuts {
        let action = *action;
        let result = keys.on_shortcut(shortcut.as_str(), move |app, _, event| {
            if event.state == ShortcutState::Pressed {
                run(app, action);
            }
        });
        if let Err(error) = result {
            tracing::warn!(%error, %shortcut, "a shortcut is not available");
            refused.push(action);
        }
    }
    Ok(refused)
}

fn run(app: &AppHandle, action: Action) {
    match action {
        Action::Record => session::toggle(app),
        Action::Pause => session::toggle_pause(app),
        Action::Screenshot => picker::open_at_pointer(app),
        Action::Draw => overlays::toggle_drawing(app),
        Action::Microphone => session::toggle_microphone(app),
    }
}
