use std::fs::OpenOptions;
use std::io::ErrorKind;
use std::path::Path;

use crate::media_writer::MediaWriter;
use crate::timeline::MediaTime;
use crate::wave_file::WaveFile;
use crate::{AudioFormat, Error};

/// Where encoded pictures and sound go.
#[derive(Debug)]
pub(crate) enum Output {
    Media(MediaWriter),
    Wave(WaveFile),
}

impl Output {
    pub(crate) fn sound(path: &Path, format: AudioFormat) -> Result<Self, Error> {
        match format {
            AudioFormat::Mp3 => MediaWriter::mp3(path).map(Self::Media),
            AudioFormat::Wav => WaveFile::create(path).map(Self::Wave).map_err(wave_error),
        }
    }

    pub(crate) fn write_audio(
        &mut self,
        track: usize,
        at: MediaTime,
        duration: MediaTime,
        pcm: &[u8],
    ) -> Result<(), Error> {
        match self {
            Self::Media(writer) => writer.write_audio(track, at, duration, pcm),
            Self::Wave(file) => file.write(pcm).map_err(wave_error),
        }
    }

    pub(crate) fn finish(self) -> Result<(), Error> {
        match self {
            Self::Media(writer) => writer.finish(),
            Self::Wave(file) => file.finish().map_err(wave_error),
        }
    }
}

fn wave_error(source: std::io::Error) -> Error {
    Error::Platform {
        action: "writing the sound file",
        source: source.into(),
    }
}

/// Claims the output path without ever replacing an existing file.
pub(crate) fn reserve(path: &Path) -> Result<(), Error> {
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            Err(Error::OutputExists(path.to_owned()))
        }
        Err(source) => Err(Error::CreateOutput {
            path: path.to_owned(),
            source,
        }),
    }
}

/// Removes an unfinished output file created by [`reserve`].
pub(crate) fn remove(path: &Path) {
    if let Err(error) = std::fs::remove_file(path) {
        tracing::warn!(%error, path = %path.display(), "an unfinished file was left behind");
    }
}
