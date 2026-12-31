use std::path::PathBuf;

use crate::AudioSource;

type Cause = Box<dyn std::error::Error + Send + Sync>;

/// Why a recording could not start or finish.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The output file already exists; recordings never overwrite files.
    #[error("output file already exists: {}", .0.display())]
    OutputExists(PathBuf),
    /// The output file could not be created.
    #[error("cannot create {}", path.display())]
    CreateOutput {
        /// The requested output file.
        path: PathBuf,
        /// The underlying I/O error.
        source: std::io::Error,
    },
    /// The frame rate is outside the supported range.
    #[error("unsupported frame rate: {0}")]
    UnsupportedFrameRate(u32),
    /// No monitor is connected, or the chosen one was unplugged.
    #[error("monitor not found")]
    MonitorNotFound,
    /// The window to record was closed.
    #[error("window not found")]
    WindowNotFound,
    /// The region is too small or reaches outside its monitor.
    #[error("the region does not fit the monitor")]
    InvalidArea,
    /// A sound recording has no input to record.
    #[error("no sound source is selected")]
    NothingToRecord,
    /// The target has nothing to show, for example because it is minimized.
    #[error("the screen sent no picture")]
    NoPicture,
    /// A picture file is damaged or has an unknown form.
    #[error("the picture cannot be read")]
    BadPicture(#[source] Option<Cause>),
    /// A clip ends before it starts.
    #[error("a clip is empty")]
    EmptyClip,
    /// Voices can only be changed one by one if the recording kept them apart.
    #[error("the clips have no separate tracks")]
    NoSeparateTracks,
    /// The export was cancelled; no file is left behind.
    #[error("cancelled")]
    Cancelled,
    /// The recording was stopped before it began; no file is left behind.
    #[error("the recording never began")]
    NeverBegan,
    /// An audio device could not be opened.
    #[error("cannot open the {input} audio device")]
    OpenAudio {
        /// Which input failed.
        input: AudioSource,
        /// The underlying audio error.
        source: Cause,
    },
    /// A Windows call failed.
    #[error("{action} failed")]
    Platform {
        /// What the engine was doing.
        action: &'static str,
        /// The underlying Windows error.
        source: Cause,
    },
    /// The recording thread stopped unexpectedly.
    #[error("the recording thread stopped unexpectedly")]
    WorkerLost,
}

/// Attaches what the engine was doing to a Windows error.
pub(crate) trait PlatformContext<T> {
    fn during(self, action: &'static str) -> Result<T, Error>;
}

impl<T> PlatformContext<T> for windows::core::Result<T> {
    fn during(self, action: &'static str) -> Result<T, Error> {
        self.map_err(|source| Error::Platform {
            action,
            source: source.into(),
        })
    }
}
