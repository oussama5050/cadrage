use std::sync::mpsc::{self, Receiver};

use crate::audio_capture::{AudioCapture, AudioPacket};
use crate::{AudioInput, AudioSource, Error};

/// Listens to one input without recording it, to show whether it works.
#[derive(Debug)]
pub struct LevelMeter {
    _capture: AudioCapture,
    packets: Receiver<AudioPacket>,
}

impl LevelMeter {
    /// Starts listening; dropping the meter stops it.
    ///
    /// # Errors
    ///
    /// Fails if the device is missing or Windows refuses access to it.
    pub fn start(source: AudioSource, input: &AudioInput) -> Result<Self, Error> {
        let (sender, packets) = mpsc::channel();
        Ok(Self {
            _capture: AudioCapture::start(source, input, sender)?,
            packets,
        })
    }

    /// The loudest sample since the last call, before the volume of the input is applied.
    #[must_use]
    pub fn peak(&self) -> f32 {
        self.packets
            .try_iter()
            .flat_map(|packet| packet.samples)
            .fold(0.0, |peak, sample| sample.abs().max(peak))
    }
}
