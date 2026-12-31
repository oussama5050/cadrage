use crate::audio_track::mix_into;
use crate::denoiser::Denoiser;
use crate::leveler::Leveler;
use crate::limiter::Limiter;
use crate::{NoiseReduction, Treatment, Voices, Volume};

/// Changes one sound as the user asked.
#[derive(Debug)]
pub(crate) struct Voice {
    denoiser: Option<Denoiser>,
    leveler: Option<Leveler>,
    gain: f32,
}

impl Voice {
    pub(crate) fn new(treatment: Treatment) -> Self {
        Self {
            denoiser: (treatment.noise_reduction == NoiseReduction::On).then(Denoiser::new),
            leveler: (treatment.volume == Volume::Automatic).then(Leveler::default),
            gain: match treatment.volume {
                Volume::Gain(gain) if gain.is_finite() => gain.max(0.0),
                Volume::Gain(_) | Volume::Original | Volume::Automatic => 1.0,
            },
        }
    }

    pub(crate) fn process(&mut self, samples: &mut [f32]) {
        // First, so that noise is neither measured nor raised.
        if let Some(denoiser) = &mut self.denoiser {
            denoiser.process(samples);
        }
        if let Some(leveler) = &mut self.leveler {
            leveler.process(samples);
        }
        if self.gain != 1.0 {
            for sample in samples {
                *sample *= self.gain;
            }
        }
    }
}

/// Mixes the original sounds of a recording again.
#[derive(Debug)]
pub(crate) struct VoiceMixer {
    system: Voice,
    microphone: Voice,
    limiter: Limiter,
}

impl VoiceMixer {
    pub(crate) fn new(voices: Voices) -> Self {
        Self {
            system: Voice::new(voices.system),
            microphone: Voice::new(voices.microphone),
            limiter: Limiter::default(),
        }
    }

    pub(crate) fn mix(&mut self, system: &[f32], microphone: &[f32]) -> Vec<f32> {
        let mut mix = system.to_vec();
        self.system.process(&mut mix);
        let mut voice = microphone.to_vec();
        self.microphone.process(&mut voice);
        mix_into(&mut mix, &voice, 1.0);
        self.limiter.process(&mut mix);
        mix
    }
}
