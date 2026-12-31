//! Live sound levels, before and during a recording.

use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use recorder_core::{AudioInput, AudioSource, LevelMeter};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter as _, Manager as _, State};

use crate::windows_setup::{BAR, MAIN};

/// Time between two updates, short enough to follow speech.
pub(crate) const INTERVAL: Duration = Duration::from_millis(50);
/// Time between two tries to open a device that is busy or missing.
const RETRY: Duration = Duration::from_secs(1);

/// The loudest sample of each input lately, before its volume is applied; sent as the
/// `heard` event. `None` is an input that is off or cannot be opened.
#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct Heard {
    pub system: Option<f32>,
    pub microphone: Option<f32>,
}

impl Heard {
    pub(crate) fn show(self, app: &AppHandle) {
        for window in [MAIN, BAR] {
            if let Err(error) = app.emit_to(window, "heard", self) {
                tracing::debug!(%error, "a level was not shown");
            }
        }
    }
}

/// Keeps the meters running; dropping the sender ends them.
#[derive(Debug, Default)]
pub(crate) struct Meters(Mutex<Option<Sender<()>>>);

/// An input to listen to.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Listened {
    /// `None` follows the Windows default device.
    device_id: Option<String>,
}

/// Listens to the given inputs and to no others; `None` for both stops listening.
#[tauri::command]
pub(crate) fn listen_to(
    app: AppHandle,
    meters: State<'_, Meters>,
    system: Option<Listened>,
    microphone: Option<Listened>,
) {
    let mut running = meters.0.lock().expect("lock poisoned");
    *running = None;
    if system.is_none() && microphone.is_none() {
        return;
    }
    let (sender, ended) = mpsc::channel();
    *running = Some(sender);
    let mut system = system.map(|input| Meter::new(AudioSource::System, input));
    let mut microphone = microphone.map(|input| Meter::new(AudioSource::Microphone, input));
    thread::spawn(move || run(&app, &mut system, &mut microphone, &ended));
}

fn run(
    app: &AppHandle,
    system: &mut Option<Meter>,
    microphone: &mut Option<Meter>,
    ended: &Receiver<()>,
) {
    while let Err(RecvTimeoutError::Timeout) = ended.recv_timeout(INTERVAL) {
        // Nobody sees the levels, so Windows must not show the microphone as in use.
        if is_minimized(app) {
            for meter in [&mut *system, &mut *microphone].into_iter().flatten() {
                meter.close();
            }
            continue;
        }
        let heard = Heard {
            system: system.as_mut().and_then(Meter::read),
            microphone: microphone.as_mut().and_then(Meter::read),
        };
        heard.show(app);
    }
}

fn is_minimized(app: &AppHandle) -> bool {
    app.get_webview_window(MAIN)
        .is_some_and(|window| window.is_minimized().unwrap_or(false))
}

/// One input, opened again until it works.
#[derive(Debug)]
struct Meter {
    source: AudioSource,
    input: AudioInput,
    open: Option<LevelMeter>,
    retry_at: Instant,
}

impl Meter {
    fn new(source: AudioSource, input: Listened) -> Self {
        Self {
            source,
            input: AudioInput {
                device_id: input.device_id,
                ..AudioInput::default()
            },
            open: None,
            retry_at: Instant::now(),
        }
    }

    fn close(&mut self) {
        self.open = None;
        self.retry_at = Instant::now();
    }

    fn read(&mut self) -> Option<f32> {
        if self.open.is_none() && Instant::now() >= self.retry_at {
            self.retry_at = Instant::now() + RETRY;
            self.open = LevelMeter::start(self.source, &self.input)
                .inspect_err(|error| {
                    tracing::debug!(source = %self.source, %error, "the level cannot be shown yet");
                })
                .ok();
        }
        self.open.as_ref().map(LevelMeter::peak)
    }
}
