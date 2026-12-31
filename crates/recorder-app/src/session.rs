//! Runs one recording at a time, from countdown to saved file.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use recorder_core::{
    AppWindow, AudioFormat, AudioInput, AudioSource, Cursor, Error, KeepAwake, Level, Monitor,
    Recording, RecordingSettings, Summary, Target, VideoCodec, app_windows, graphics_card,
    monitors,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter as _, Manager as _, PhysicalPosition};

use crate::commands::Failure;
use crate::disk::{DiskMeter, NEEDED};
use crate::library::new_file;
use crate::meter::{self, Heard};
use crate::preferences::{
    CodecChoice, EngineChoice, InputChoice, PreferenceStore, Preferences, SourceKind,
};
use crate::windows_setup::{self, BAR, MAIN};
use crate::{camera, overlays, shell, tray};

/// Time between two updates of the elapsed time.
const UPDATE_INTERVAL: Duration = Duration::from_millis(200);
/// Distance between the bar and the right and bottom edges of the screen, in logical
/// pixels. The lower one leaves room for the taskbar.
const BAR_MARGINS: (f64, f64) = (16.0, 60.0);

/// Time the bar shows that a game is being recorded, before it leaves the game alone.
const GAME_BAR_TIME: Duration = Duration::from_secs(3);
/// Time the bar shows that the recording of a game was saved.
const GAME_SAVED_TIME: Duration = Duration::from_millis(1_800);

/// Widest picture that H.264 encoders accept.
const H264_WIDTH: u32 = 4096;

/// Failure code for a recording stopped during its countdown, which is not a problem.
const CANCELLED: &str = "cancelled";

/// What the interface shows; sent as the `session` event.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(
    tag = "phase",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum SessionState {
    #[default]
    Idle,
    /// Waiting for the time the user chose.
    Scheduled {
        start_ms: u64,
    },
    Countdown {
        seconds: u32,
        levels: Levels,
    },
    Recording {
        elapsed_ms: u64,
        paused: bool,
        /// Size of the file so far.
        bytes: u64,
        /// Recording time until the disk is full, once it is known.
        left_ms: Option<u64>,
        levels: Levels,
    },
    Saving,
}

/// Volume of each input in the recording.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub(crate) struct Levels {
    system: LiveLevel,
    microphone: LiveLevel,
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub(crate) struct LiveLevel {
    /// Whether the input is part of the recording; otherwise it counts as muted.
    on: bool,
    gain: f32,
    muted: bool,
}

impl From<&InputChoice> for LiveLevel {
    fn from(input: &InputChoice) -> Self {
        Self {
            on: input.enabled,
            gain: input.gain,
            muted: !input.enabled,
        }
    }
}

impl Levels {
    fn of(&mut self, source: AudioSource) -> &mut LiveLevel {
        match source {
            AudioSource::System => &mut self.system,
            AudioSource::Microphone => &mut self.microphone,
        }
    }
}

/// A finished recording; sent as the `saved` event.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    path: PathBuf,
    /// Whether it ended because the disk was almost full.
    disk_full: bool,
}

#[derive(Debug)]
enum Control {
    TogglePause,
    Stop,
    SetLevel(AudioSource, Level),
    /// Records an input that was off until now.
    AddInput(AudioSource, Level),
}

/// The recording in progress, if any.
#[derive(Debug, Default)]
pub(crate) struct Session {
    active: Mutex<Active>,
    /// Whether the user put the bar away for this recording.
    controls_hidden: AtomicBool,
}

#[derive(Debug, Default)]
struct Active {
    controls: Option<Sender<Control>>,
    state: SessionState,
    levels: Levels,
}

impl Session {
    pub(crate) fn is_active(&self) -> bool {
        self.active
            .lock()
            .expect("lock poisoned")
            .controls
            .is_some()
    }

    pub(crate) fn controls_hidden(&self) -> bool {
        self.controls_hidden.load(Ordering::Relaxed)
    }

    pub(crate) fn state(&self) -> SessionState {
        self.active.lock().expect("lock poisoned").state.clone()
    }

    pub(crate) fn stop(&self) {
        self.send(Control::Stop);
    }

    fn levels(&self) -> Levels {
        self.active.lock().expect("lock poisoned").levels
    }

    fn send(&self, control: Control) {
        if let Some(controls) = &self.active.lock().expect("lock poisoned").controls {
            // The receiver is gone only when the recording has just ended.
            let _ = controls.send(control);
        }
    }
}

/// Starts or stops, as the record shortcut does.
pub(crate) fn toggle(app: &AppHandle) {
    let session = app.state::<Session>();
    if session.is_active() {
        session.stop();
    } else if let Err(error) = app.emit_to(MAIN, "record-shortcut", ()) {
        // The interface knows which window is selected, so it starts the recording.
        tracing::warn!(%error, "the interface did not get the shortcut");
    }
}

/// Puts the bar away, or brings it back.
pub(crate) fn toggle_controls(app: &AppHandle) {
    if app.state::<Session>().is_active() {
        // Also hidden during a game, without the user having asked for it.
        let shown = app
            .get_webview_window(BAR)
            .is_some_and(|bar| bar.is_visible().unwrap_or(false));
        show_controls(app, !shown);
    }
}

/// Puts the bar away until the user asks for it at the icon beside the clock.
#[tauri::command(async)]
pub(crate) fn hide_controls(app: AppHandle) {
    show_controls(&app, false);
}

pub(crate) fn show_controls(app: &AppHandle, shown: bool) {
    let session = app.state::<Session>();
    session.controls_hidden.store(!shown, Ordering::Relaxed);
    if let Err(error) = toggle_bar(app, shown) {
        tracing::warn!(%error, "the bar could not be changed");
    }
    tray::update(app);
}

pub(crate) fn toggle_pause(app: &AppHandle) {
    app.state::<Session>().send(Control::TogglePause);
}

/// Changes the volume of an input while recording. One that was off is turned on by
/// unmuting it.
pub(crate) fn change_level(app: &AppHandle, source: AudioSource, change: impl FnOnce(&mut Level)) {
    let session = app.state::<Session>();
    let mut active = session.active.lock().expect("lock poisoned");
    if active.controls.is_none() {
        return;
    }
    let live = active.levels.of(source);
    let mut level = Level {
        gain: live.gain,
        muted: live.muted,
    };
    change(&mut level);
    let joins = !live.on && !level.muted;
    *live = LiveLevel {
        on: live.on || joins,
        gain: level.gain,
        muted: level.muted,
    };
    let control = if joins {
        Control::AddInput(source, level)
    } else {
        Control::SetLevel(source, level)
    };
    if let Some(controls) = &active.controls {
        // The receiver is gone only when the recording has just ended.
        let _ = controls.send(control);
    }
}

fn add_input(app: &AppHandle, recording: &Recording, source: AudioSource, level: Level) {
    let preferences = app.state::<PreferenceStore>().current();
    let input = AudioInput {
        device_id: preferences.input(source).device_id,
        level,
        treatment: preferences.treatment(source),
    };
    let app = app.clone();
    recording.add_input(source, input, move |opened| match opened {
        // It may have been changed while the device was opening.
        Ok(()) => change_level(&app, source, |_| {}),
        Err(error) => {
            tracing::warn!(%source, %error, "the input could not join the recording");
            {
                let session = app.state::<Session>();
                let mut active = session.active.lock().expect("lock poisoned");
                let live = active.levels.of(source);
                live.on = false;
                live.muted = true;
            }
            if let Err(error) = app.emit("input-failed", source.to_string()) {
                tracing::warn!(%error, "the problem was not shown");
            }
        }
    });
}

/// Shows how loud each input of the recording is now.
fn show_heard(app: &AppHandle, recording: &Recording) {
    let levels = app.state::<Session>().levels();
    let heard = |source, level: LiveLevel| level.on.then(|| recording.take_peak(source));
    Heard {
        system: heard(AudioSource::System, levels.system),
        microphone: heard(AudioSource::Microphone, levels.microphone),
    }
    .show(app);
}

pub(crate) fn toggle_microphone(app: &AppHandle) {
    change_level(app, AudioSource::Microphone, |level| {
        level.muted = !level.muted;
    });
}

/// Starts the countdown, now or at a later time, and prepares the recording behind it.
pub(crate) fn start(
    app: &AppHandle,
    window: Option<isize>,
    start_at: Option<SystemTime>,
) -> Result<(), Failure> {
    let store = app.state::<PreferenceStore>();
    // Checked now even for later, so mistakes show while the user is still here.
    settings(app, &store.current(), window)?;
    let controls = {
        let session = app.state::<Session>();
        let mut active = session.active.lock().expect("lock poisoned");
        if active.controls.is_some() {
            return Ok(());
        }
        let (sender, controls) = mpsc::channel();
        active.controls = Some(sender);
        controls
    };
    let app = app.clone();
    thread::spawn(move || {
        if let Some(time) = start_at
            && wait_until(&app, time, &controls) == Wait::Cancelled
        {
            end(&app);
            return;
        }
        // Read again, because they may have changed while waiting.
        let mut preferences = app.state::<PreferenceStore>().current();
        let is_game = preferences.source == SourceKind::Game;
        if is_game {
            // The player is in the middle of it.
            preferences.countdown = 0;
        }
        let levels = Levels {
            system: (&preferences.input(AudioSource::System)).into(),
            microphone: (&preferences.input(AudioSource::Microphone)).into(),
        };
        let session = app.state::<Session>();
        session.active.lock().expect("lock poisoned").levels = levels;
        let result = settings(&app, &preferences, window).and_then(|(settings, monitor)| {
            publish(
                &app,
                SessionState::Countdown {
                    seconds: preferences.countdown,
                    levels,
                },
            );
            if let Err(error) = show_windows(&app, &monitor, &settings.target, &preferences) {
                tracing::warn!(%error, "the bar could not be shown");
            }
            record(&app, settings, &preferences, &controls).map_err(|error| failure(&error))
        });
        finish(&app, result, preferences.source);
    });
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum Wait {
    Over,
    Cancelled,
}

fn wait_until(app: &AppHandle, time: SystemTime, controls: &Receiver<Control>) -> Wait {
    let _awake = KeepAwake::request();
    let start_ms = time
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    publish(
        app,
        SessionState::Scheduled {
            start_ms: start_ms.try_into().unwrap_or(u64::MAX),
        },
    );
    // Short waits, because the clock of the computer may be changed meanwhile.
    while let Ok(left) = time.duration_since(SystemTime::now()) {
        match controls.recv_timeout(left.min(Duration::from_secs(1))) {
            Ok(Control::Stop) | Err(RecvTimeoutError::Disconnected) => return Wait::Cancelled,
            Ok(Control::TogglePause | Control::SetLevel(..) | Control::AddInput(..))
            | Err(RecvTimeoutError::Timeout) => {}
        }
    }
    Wait::Over
}

fn record(
    app: &AppHandle,
    settings: RecordingSettings,
    preferences: &Preferences,
    controls: &Receiver<Control>,
) -> Result<Saved, Error> {
    let begin_at = Instant::now() + Duration::from_secs(preferences.countdown.into());
    let limit = match preferences.stop_after {
        0 => Duration::MAX,
        minutes => Duration::from_secs(u64::from(minutes) * 60),
    };
    let mut disk = DiskMeter::new(&settings.output);
    let recording = Recording::prepare(settings)?;
    let saved = |summary: Summary, disk_full| Saved {
        path: summary.path,
        disk_full,
    };
    loop {
        let left = begin_at.saturating_duration_since(Instant::now());
        match controls.recv_timeout(left.min(meter::INTERVAL)) {
            Ok(Control::AddInput(source, level)) => add_input(app, &recording, source, level),
            Ok(Control::SetLevel(source, level)) => recording.set_level(source, level),
            Ok(Control::TogglePause) => {}
            // Stopping before it begins leaves no file behind.
            Ok(Control::Stop) | Err(RecvTimeoutError::Disconnected) => {
                return recording.stop().map(|summary| saved(summary, false));
            }
            Err(RecvTimeoutError::Timeout) if left.is_zero() => break,
            Err(RecvTimeoutError::Timeout) => show_heard(app, &recording),
        }
    }
    recording.begin();
    let mut update_at = Instant::now();
    let mut paused = false;
    let mut resumed_at = Duration::ZERO;
    let mut bar_shown = true;
    let mut disk_full = false;
    while !recording.is_finished() && recording.elapsed() < limit {
        if Instant::now() < update_at {
            // The levels move more often than the rest.
            show_heard(app, &recording);
        } else {
            update_at = Instant::now() + UPDATE_INTERVAL;
            let bar_wanted = preferences.source != SourceKind::Game
                || paused
                || recording.elapsed() < resumed_at + GAME_BAR_TIME;
            if bar_wanted != bar_shown && !app.state::<Session>().controls_hidden() {
                bar_shown = bar_wanted;
                if let Err(error) = toggle_bar(app, bar_shown) {
                    tracing::warn!(%error, "the bar could not be changed");
                }
            }
            let elapsed = recording.elapsed();
            let disk_use = disk.measure(elapsed);
            disk_full = disk_use.is_full;
            if disk_full {
                // Stopping now still leaves room to finish the file.
                break;
            }
            publish(
                app,
                SessionState::Recording {
                    elapsed_ms: milliseconds(elapsed),
                    paused,
                    bytes: disk_use.bytes,
                    left_ms: disk_use.left.map(milliseconds),
                    levels: app.state::<Session>().levels(),
                },
            );
        }
        match controls.recv_timeout(meter::INTERVAL) {
            Ok(Control::TogglePause) => {
                update_at = Instant::now();
                paused = !paused;
                if paused {
                    recording.pause();
                } else {
                    resumed_at = recording.elapsed();
                    recording.resume();
                }
            }
            Ok(Control::SetLevel(source, level)) => {
                update_at = Instant::now();
                recording.set_level(source, level);
            }
            Ok(Control::AddInput(source, level)) => {
                update_at = Instant::now();
                add_input(app, &recording, source, level);
            }
            Ok(Control::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
    publish(app, SessionState::Saving);
    recording.stop().map(|summary| saved(summary, disk_full))
}

fn milliseconds(time: Duration) -> u64 {
    time.as_millis().try_into().unwrap_or(u64::MAX)
}

/// Makes room for the next recording.
fn end(app: &AppHandle) {
    let session = app.state::<Session>();
    session.active.lock().expect("lock poisoned").controls = None;
    publish(app, SessionState::Idle);
}

fn finish(app: &AppHandle, result: Result<Saved, Failure>, source: SourceKind) {
    end(app);
    let restored = overlays::end(app).and_then(|()| match source {
        SourceKind::Game => leave_game(app, result.is_ok()),
        _ => restore_main(app),
    });
    if let Err(error) = restored {
        tracing::warn!(%error, "the windows could not be restored");
    }
    let sent = match result {
        Ok(saved) => app.emit("saved", saved),
        Err(failure) if failure.code == CANCELLED => Ok(()),
        Err(failure) => app.emit("failed", failure),
    };
    if let Err(error) = sent {
        tracing::warn!(%error, "the result was not shown");
    }
}

pub(crate) fn failure(error: &Error) -> Failure {
    let code = match error {
        Error::MonitorNotFound => "monitor",
        Error::WindowNotFound => "window",
        Error::InvalidArea => "area",
        Error::NothingToRecord => "silent",
        Error::NoPicture => "picture",
        Error::NeverBegan => CANCELLED,
        _ => "recording",
    };
    let cause = std::error::Error::source(error).map(|cause| format!(": {cause}"));
    Failure::new(code, format!("{error}{}", cause.unwrap_or_default()))
}

fn publish(app: &AppHandle, state: SessionState) {
    let session = app.state::<Session>();
    let changed = {
        let mut active = session.active.lock().expect("lock poisoned");
        let kind = |state: &SessionState| {
            let paused = matches!(state, SessionState::Recording { paused: true, .. });
            (std::mem::discriminant(state), paused)
        };
        let changed = kind(&active.state) != kind(&state);
        active.state = state.clone();
        changed
    };
    if changed {
        tray::update(app);
    }
    if let Err(error) = app.emit("session", state) {
        tracing::warn!(%error, "the interface missed an update");
    }
}

/// Finds what to record; also returns the screen it is on.
pub(crate) fn target(
    app: &AppHandle,
    preferences: &Preferences,
    window: Option<isize>,
) -> Result<(Target, Monitor), Failure> {
    let missing = || failure(&Error::MonitorNotFound);
    let screens = monitors();
    let find = |name: Option<&str>| {
        screens
            .iter()
            .find(|screen| name.map_or(screen.is_primary(), |name| screen.name() == name))
            .cloned()
    };
    Ok(match preferences.source {
        SourceKind::Screen => {
            let monitor = find(preferences.monitor.as_deref())
                .or_else(|| find(None))
                .ok_or_else(missing)?;
            if preferences.all_screens && screens.len() > 1 {
                (Target::Monitors(screens.clone()), monitor)
            } else {
                (Target::Monitor(monitor.clone()), monitor)
            }
        }
        SourceKind::Region => {
            let region = preferences
                .region
                .as_ref()
                .ok_or_else(|| failure(&Error::InvalidArea))?;
            let monitor = find(Some(&region.monitor)).ok_or_else(missing)?;
            (Target::Region(monitor.clone(), region.into()), monitor)
        }
        SourceKind::Meeting if window.is_none() => {
            let monitor = find(preferences.monitor.as_deref())
                .or_else(|| find(None))
                .ok_or_else(missing)?;
            (Target::Monitor(monitor.clone()), monitor)
        }
        SourceKind::Window | SourceKind::Meeting => {
            let window = app_windows()
                .into_iter()
                .find(|candidate| Some(candidate.id()) == window)
                .ok_or_else(|| failure(&Error::WindowNotFound))?;
            (Target::Window(window), find(None).ok_or_else(missing)?)
        }
        SourceKind::Game => {
            let window = AppWindow::foreground()
                .ok_or_else(|| Failure::new("game", "no other program is in front"))?;
            (Target::Window(window), find(None).ok_or_else(missing)?)
        }
        SourceKind::Camera => {
            let window = camera::window(app)
                .ok_or_else(|| Failure::new("camera", "the camera shows nothing yet"))?;
            (Target::Window(window), find(None).ok_or_else(missing)?)
        }
        SourceKind::Sound => (
            Target::Sound(preferences.sound_format.into()),
            find(None).ok_or_else(missing)?,
        ),
    })
}

/// Name of the graphics card, if there is one.
pub(crate) fn card() -> Option<&'static str> {
    static CARD: OnceLock<Option<String>> = OnceLock::new();
    CARD.get_or_init(graphics_card).as_deref()
}

/// Whether this computer can write videos with `codec`.
pub(crate) fn can_write(codec: CodecChoice) -> bool {
    static AVAILABLE: OnceLock<Vec<VideoCodec>> = OnceLock::new();
    AVAILABLE
        .get_or_init(VideoCodec::available)
        .contains(&codec.into())
}

/// Whether finished videos can be converted to `codec`.
pub(crate) fn can_convert(codec: CodecChoice) -> bool {
    // The processor writes AV1 if the graphics card cannot.
    codec == CodecChoice::Av1 || can_write(codec)
}

/// Translates preferences for the engine; also returns the screen that is recorded.
fn settings(
    app: &AppHandle,
    preferences: &Preferences,
    window: Option<isize>,
) -> Result<(RecordingSettings, Monitor), Failure> {
    let (target, monitor) = target(app, preferences, window)?;
    let extension = match target {
        Target::Sound(AudioFormat::Wav) => "wav",
        Target::Sound(_) => "mp3",
        _ => "mp4",
    };
    let mut settings = RecordingSettings::new(new_file(&preferences.folder, extension)?);
    if shell::free_space(&preferences.folder).is_some_and(|free| free < NEEDED) {
        return Err(Failure::new("full", "the disk is almost full"));
    }
    settings.target = target;
    settings.frame_rate = match preferences.source {
        SourceKind::Game => preferences.game_frame_rate,
        _ => preferences.frame_rate,
    };
    settings.engine = preferences.engine.into();
    // The processor writes only H.264.
    if preferences.engine == EngineChoice::GraphicsCard && can_write(preferences.codec) {
        settings.codec = preferences.codec.into();
    }
    if let Target::Monitors(screens) = &settings.target
        && total_width(screens) > H264_WIDTH
    {
        if settings.codec == VideoCodec::H264 && !can_write(CodecChoice::H265) {
            return Err(Failure::new("wide", "the screens are too wide for H.264"));
        }
        if settings.codec == VideoCodec::H264 {
            settings.codec = VideoCodec::H265;
        }
    }
    settings.quality = preferences.quality.into();
    settings.cursor = preferences.cursor();
    if preferences.source == SourceKind::Camera {
        // The mouse and the keys have nothing to do with it.
        settings.cursor = Cursor::Hidden;
    } else {
        settings.input_display = preferences.input_display();
    }
    let input = |source| {
        preferences
            .input(source)
            .to_input(preferences.treatment(source))
    };
    settings.system_audio = input(AudioSource::System);
    settings.microphone = input(AudioSource::Microphone);
    settings.audio_layout = preferences.audio_layout();
    Ok((settings, monitor))
}

fn total_width(screens: &[Monitor]) -> u32 {
    let left = screens.iter().map(Monitor::x).min().unwrap_or(0);
    let right = |screen: &Monitor| screen.x() + screen.width().cast_signed();
    let right = screens.iter().map(right).max().unwrap_or(0);
    (right - left).cast_unsigned()
}

fn show_windows(
    app: &AppHandle,
    monitor: &Monitor,
    target: &Target,
    preferences: &Preferences,
) -> tauri::Result<()> {
    let is_game = preferences.source == SourceKind::Game;
    app.state::<Session>()
        .controls_hidden
        .store(false, Ordering::Relaxed);
    if let Some(main) = app.get_webview_window(MAIN)
        && !is_game
        // Minimizing would bring back a window that is only beside the clock.
        && main.is_visible()?
    {
        main.minimize()?;
    }
    if !is_game {
        overlays::begin(app, monitor, target, preferences)?;
    }
    let Some(bar) = app.get_webview_window(BAR) else {
        return Ok(());
    };
    let corner = PhysicalPosition::new(monitor.x(), monitor.y());
    // Moving first makes Windows apply the scale of that screen.
    bar.set_position(corner)?;
    let size = bar.outer_size()?;
    let scale = bar.scale_factor()?;
    let margin = |logical: f64| (logical * scale) as i32;
    bar.set_position(PhysicalPosition::new(
        corner.x + monitor.width().saturating_sub(size.width).cast_signed() - margin(BAR_MARGINS.0),
        corner.y + monitor.height().saturating_sub(size.height).cast_signed()
            - margin(BAR_MARGINS.1),
    ))?;
    windows_setup::show_quietly(&bar)
}

fn toggle_bar(app: &AppHandle, shown: bool) -> tauri::Result<()> {
    match app.get_webview_window(BAR) {
        Some(bar) if shown => windows_setup::show_quietly(&bar),
        Some(bar) => windows_setup::hide_quietly(&bar),
        None => Ok(()),
    }
}

fn restore_main(app: &AppHandle) -> tauri::Result<()> {
    toggle_bar(app, false)?;
    if let Some(main) = app.get_webview_window(MAIN) {
        main.show()?;
        main.unminimize()?;
        main.set_focus()?;
    }
    Ok(())
}

/// Tells the player that the video was saved, without leaving the game.
fn leave_game(app: &AppHandle, saved: bool) -> tauri::Result<()> {
    if saved {
        toggle_bar(app, true)?;
        thread::sleep(GAME_SAVED_TIME);
    }
    // The next recording may have begun meanwhile and needs the bar.
    if app.state::<Session>().is_active() {
        return Ok(());
    }
    toggle_bar(app, false)
}
