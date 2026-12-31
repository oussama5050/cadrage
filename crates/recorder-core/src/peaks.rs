use std::sync::atomic::{AtomicU32, Ordering};

use crate::AudioSource;
use crate::audio_capture::AudioPacket;

/// The loudest sample of each input since it was last asked for.
#[derive(Debug, Default)]
pub(crate) struct Peaks {
    system: AtomicU32,
    microphone: AtomicU32,
}

impl Peaks {
    fn of(&self, source: AudioSource) -> &AtomicU32 {
        match source {
            AudioSource::System => &self.system,
            AudioSource::Microphone => &self.microphone,
        }
    }

    pub(crate) fn listen(&self, packet: &AudioPacket) {
        let peak = packet
            .samples
            .iter()
            .fold(0.0_f32, |peak, sample| sample.abs().max(peak));
        // The bits of positive numbers are in the same order as the numbers.
        self.of(packet.source)
            .fetch_max(peak.to_bits(), Ordering::Relaxed);
    }

    pub(crate) fn take(&self, source: AudioSource) -> f32 {
        f32::from_bits(self.of(source).swap(0, Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeline::HostTime;

    #[test]
    fn the_loudest_sample_is_kept_until_it_is_taken() {
        let peaks = Peaks::default();
        for samples in [vec![0.1, -0.6], vec![0.2, 0.0], Vec::new()] {
            peaks.listen(&AudioPacket {
                source: AudioSource::Microphone,
                captured_at: HostTime(0),
                samples,
            });
        }
        assert_eq!(peaks.take(AudioSource::System), 0.0);
        assert_eq!(peaks.take(AudioSource::Microphone), 0.6);
        assert_eq!(peaks.take(AudioSource::Microphone), 0.0);
    }
}
