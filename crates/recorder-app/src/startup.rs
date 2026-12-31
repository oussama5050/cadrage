//! Starting with Windows, and keeping to one running program.

use std::env;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::Path;
use std::thread;

use tauri::AppHandle;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HANDLE};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
use windows::core::{HSTRING, PCWSTR, w};

use crate::commands::Failure;
use crate::screenshots;

/// Starts the program without its window, only beside the clock.
const BACKGROUND_ARGUMENT: &str = "--background";
/// Where Windows keeps what to start when the user signs in.
const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_NAME: PCWSTR = w!("Cadrage");

/// Whether Windows started the program, so the user did not ask for its window.
pub(crate) fn in_background() -> bool {
    env::args().any(|argument| argument == BACKGROUND_ARGUMENT)
}

/// Told by the next copy of the program that the user wants to see this one.
#[derive(Debug)]
pub(crate) struct FirstCopy(isize);

impl FirstCopy {
    /// Returns `None` after calling the copy that already runs with the same `data`.
    pub(crate) fn claim(data: &Path) -> windows::core::Result<Option<Self>> {
        let mut hasher = DefaultHasher::new();
        data.hash(&mut hasher);
        let name = HSTRING::from(format!("Local\\Cadrage-{:x}", hasher.finish()));
        // SAFETY: the name is valid during the call. The last error tells whether the event
        // existed, and nothing runs in between.
        unsafe {
            let event = CreateEventW(None, false, false, &name)?;
            if GetLastError() != ERROR_ALREADY_EXISTS {
                return Ok(Some(Self(event.0 as isize)));
            }
            // Otherwise Windows would only flash the taskbar button.
            if let Err(error) = AllowSetForegroundWindow(ASFW_ANY) {
                tracing::debug!(%error, "the running copy may stay behind other windows");
            }
            SetEvent(event)?;
        }
        Ok(None)
    }

    /// Shows the main window whenever the program is started again.
    pub(crate) fn listen(self, app: AppHandle) {
        thread::spawn(move || {
            // SAFETY: the event stays open as long as the program runs.
            while unsafe { WaitForSingleObject(HANDLE(self.0 as *mut _), INFINITE) }.0 == 0 {
                if let Err(error) = screenshots::show_main(&app) {
                    tracing::warn!(%error, "the main window could not be shown");
                }
            }
        });
    }
}

/// Whether Windows starts this program when the user signs in.
#[tauri::command]
pub(crate) fn starts_with_windows() -> bool {
    // SAFETY: only asks whether the text exists.
    let found = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            RUN_NAME,
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        )
    };
    found == ERROR_SUCCESS
}

#[tauri::command]
pub(crate) fn start_with_windows(on: bool) -> Result<(), Failure> {
    if !on && !starts_with_windows() {
        return Ok(());
    }
    let program = env::current_exe().map_err(|error| Failure::new("startup", error))?;
    let command = HSTRING::from(format!("\"{}\" {BACKGROUND_ARGUMENT}", program.display()));
    // SAFETY: the text ends with a null, which its size includes.
    let result = unsafe {
        if on {
            let bytes = (command.len() + 1) * size_of::<u16>();
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                RUN_NAME,
                REG_SZ.0,
                Some(command.as_ptr().cast()),
                bytes as u32,
            )
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME)
        }
    };
    result.ok().map_err(|error| Failure::new("startup", error))
}
