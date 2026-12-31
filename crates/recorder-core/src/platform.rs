use std::marker::PhantomData;
use std::sync::OnceLock;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_FULL, MFShutdown, MFStartup};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoIncrementMTAUsage, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
};
use windows::core::{PCWSTR, w};

use crate::Error;
use crate::error::PlatformContext;
use crate::timeline::{HostTime, TICKS_PER_SECOND};

/// Keeps COM usable on the current thread.
#[derive(Debug)]
pub(crate) struct ComThread {
    // COM initialization belongs to one thread, so the guard must not move.
    _thread_bound: PhantomData<*const ()>,
}

impl ComThread {
    pub(crate) fn enter() -> windows::core::Result<Self> {
        // Windows keeps threads for screen capture and text recognition. Unloading COM while
        // they still work crashes the program, so it stays loaded once it was used.
        static LOADED: OnceLock<bool> = OnceLock::new();
        LOADED.get_or_init(|| {
            // SAFETY: takes no input. The cookie is dropped, so nothing ends this early.
            unsafe { CoIncrementMTAUsage() }.is_ok()
        });
        // SAFETY: no reserved pointer is passed; `Drop` balances a successful call.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok()?;
        Ok(Self {
            _thread_bound: PhantomData,
        })
    }
}

impl Drop for ComThread {
    fn drop(&mut self) {
        // SAFETY: balances the call in `enter`, on the same thread.
        unsafe { CoUninitialize() };
    }
}

/// Keeps COM and Media Foundation usable on the current thread.
#[derive(Debug)]
pub(crate) struct MediaPlatform {
    // Dropped after `MFShutdown` runs.
    _com: ComThread,
}

impl MediaPlatform {
    pub(crate) fn start() -> Result<Self, Error> {
        let com = ComThread::enter().during("starting COM")?;
        // SAFETY: plain call; `Drop` balances it when it succeeds.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.during("starting Media Foundation")?;
        Ok(Self { _com: com })
    }
}

impl Drop for MediaPlatform {
    fn drop(&mut self) {
        // SAFETY: balances the call in `start`, on the same thread.
        if let Err(error) = unsafe { MFShutdown() } {
            tracing::warn!(%error, "Media Foundation did not shut down cleanly");
        }
    }
}

/// Keeps the computer and display awake while it exists.
#[derive(Debug)]
pub struct KeepAwake {
    // The request belongs to the calling thread.
    _thread_bound: PhantomData<*const ()>,
}

impl KeepAwake {
    /// Starts keeping the computer awake; ends when the value is dropped.
    #[must_use]
    pub fn request() -> Self {
        // SAFETY: the call only sets flags for the current thread.
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED)
        };
        Self {
            _thread_bound: PhantomData,
        }
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        // SAFETY: clears the flags set in `request`, on the same thread.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    }
}

/// Windows scheduling class for threads that must keep up with live media.
pub(crate) const CAPTURE_TASK: PCWSTR = w!("Capture");

/// Gives the current thread the priority Windows reserves for media capture.
///
/// Without it, other programs using the whole processor cause gaps in the video.
#[derive(Debug)]
pub(crate) struct CapturePriority {
    // `HANDLE` holds a raw pointer, which also keeps the guard on its own thread.
    task: Option<HANDLE>,
}

impl CapturePriority {
    pub(crate) fn request() -> Self {
        let mut task_index = 0;
        // SAFETY: the name is a static string and the index is writable.
        let task = unsafe { AvSetMmThreadCharacteristicsW(CAPTURE_TASK, &mut task_index) };
        let task = task
            .inspect_err(|error| tracing::warn!(%error, "capture runs at normal priority"))
            .ok();
        Self { task }
    }
}

impl Drop for CapturePriority {
    fn drop(&mut self) {
        if let Some(task) = self.task {
            // SAFETY: the handle comes from `request`, on the same thread.
            if let Err(error) = unsafe { AvRevertMmThreadCharacteristics(task) } {
                tracing::debug!(%error, "capture priority was not released");
            }
        }
    }
}

/// The current system performance clock, as used by capture timestamps.
pub(crate) fn now() -> HostTime {
    let (mut count, mut frequency) = (0, 0);
    // SAFETY: both pointers are valid for writes for the duration of the calls.
    let result = unsafe {
        QueryPerformanceCounter(&mut count).and_then(|()| QueryPerformanceFrequency(&mut frequency))
    };
    result.expect("the performance counter exists on every supported Windows version");
    let ticks = i128::from(count) * i128::from(TICKS_PER_SECOND) / i128::from(frequency);
    HostTime(i64::try_from(ticks).expect("uptime fits in 64 bits of 100 ns ticks"))
}
