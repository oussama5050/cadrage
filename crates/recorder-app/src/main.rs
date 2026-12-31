//! Cadrage, a screen recorder for Windows.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod camera;
mod commands;
mod disk;
mod editor;
mod history;
mod library;
mod meter;
mod outline;
mod overlays;
mod picker;
mod preferences;
mod screenshots;
mod session;
mod shell;
mod shortcuts;
mod startup;
mod tray;
mod windows_setup;

use tauri::{Emitter as _, Manager, WindowEvent};

use crate::camera::CameraState;
use crate::editor::Editor;
use crate::meter::Meters;
use crate::overlays::OverlayState;
use crate::preferences::PreferenceStore;
use crate::session::Session;
use crate::startup::FirstCopy;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().init();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .manage(Session::default())
        .manage(Editor::default())
        .manage(OverlayState::default())
        .manage(CameraState::default())
        .manage(Meters::default())
        .setup(|app| {
            let data = preferences::data_directory(app.handle())?;
            let Some(first) = FirstCopy::claim(&data)? else {
                // The copy that already runs shows its window instead.
                std::process::exit(0);
            };
            let store = PreferenceStore::load(app.handle())?;
            let shortcuts = store.current().shortcuts();
            app.manage(store);
            screenshots::clean_up(app.handle());
            // Before the windows, because the interface asks whether this worked.
            if let Err(error) = shortcuts::register(app.handle(), &shortcuts) {
                tracing::warn!(%error, "shortcuts are not available");
            }
            windows_setup::create(app.handle())?;
            tray::create(app.handle())?;
            first.listen(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != windows_setup::MAIN {
                return;
            }
            let page = window.app_handle().get_webview_window(windows_setup::MAIN);
            match (event, &page) {
                (WindowEvent::Focused(true), Some(page)) => windows_setup::wake(page),
                (WindowEvent::Resized(_), Some(page)) if window.is_minimized().unwrap_or(false) => {
                    windows_setup::rest(page);
                }
                _ => {}
            }
            match event {
                // Closing would cut the recording short, so step aside instead.
                WindowEvent::CloseRequested { api, .. }
                    if window.state::<Session>().is_active() =>
                {
                    api.prevent_close();
                    if let Err(error) = window.minimize() {
                        tracing::warn!(%error, "the main window could not be minimized");
                    }
                }
                // From the taskbar, the user wants the controls back that were put away.
                WindowEvent::Focused(true) => {
                    let session = window.state::<Session>();
                    if session.is_active() && session.controls_hidden() {
                        session::show_controls(window.app_handle(), true);
                        if let Err(error) = window.minimize() {
                            tracing::warn!(%error, "the main window could not be minimized");
                        }
                    }
                }
                WindowEvent::CloseRequested { api, .. }
                    if window
                        .state::<PreferenceStore>()
                        .current()
                        .stay_beside_clock =>
                {
                    api.prevent_close();
                    // The page turns the camera and the meters off.
                    let hidden = window.hide().and_then(|()| window.emit("put-away", ()));
                    if let Err(error) = hidden {
                        tracing::warn!(%error, "the main window could not be hidden");
                    }
                    if let Some(page) = &page {
                        windows_setup::rest(page);
                    }
                }
                // Otherwise half a file would stay behind.
                WindowEvent::CloseRequested { .. } => window.state::<Editor>().abandon(),
                // The others are hidden windows that would keep running.
                WindowEvent::Destroyed => window.app_handle().exit(0),
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::screens,
            commands::sources,
            commands::preferences,
            commands::default_preferences,
            commands::taken_shortcuts,
            commands::save_preferences,
            commands::choose_folder,
            commands::open_folder,
            commands::open_web_page,
            commands::version,
            commands::start_recording,
            commands::stop_recording,
            commands::toggle_pause,
            commands::set_muted,
            commands::set_gain,
            commands::keep_gain,
            commands::session_state,
            session::hide_controls,
            startup::starts_with_windows,
            startup::start_with_windows,
            meter::listen_to,
            camera::set_camera,
            camera::camera_ready,
            picker::shoot_region,
            outline::outline,
            overlays::overlays,
            overlays::set_drawing,
            overlays::hide_board,
            overlays::bar_opens_up,
            overlays::fit_bar,
            overlays::set_prompting,
            overlays::save_script_style,
            picker::open_picker,
            picker::finish_picker,
            screenshots::take_screenshot,
            screenshots::screenshot,
            screenshots::save_screenshot,
            screenshots::past_screenshots,
            screenshots::past_thumbnail,
            screenshots::unfinished_screenshot,
            screenshots::open_screenshot,
            screenshots::keep_edits,
            screenshots::remove_screenshot,
            screenshots::restore_screenshot,
            screenshots::readable_languages,
            screenshots::read_picture,
            editor::open_media,
            editor::export_media,
            editor::compress_video,
            editor::sample_voices,
            editor::estimate_size,
            editor::cancel_export,
            library::recordings,
            library::thumbnail,
            library::open_recording,
            library::reveal_recording,
            library::rename_recording,
            library::recycle_recording,
        ])
        .run(tauri::generate_context!())?;
    Ok(())
}
