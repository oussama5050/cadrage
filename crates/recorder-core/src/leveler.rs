use crate::audio_track::{CHANNELS, SAMPLE_RATE};

/// Frames measured at once (10 ms).
const BLOCK: usize = SAMPLE_RATE as usize / 100;
const BLOCKS_PER_SECOND: f32 = SAMPLE_RATE as f32 / BLOCK as f32;
/// Loudness that voices are brought to, in decibels below the loudest possible sound.
const TARGET: f32 = -18.0;
/// Largest change in either direction. More would only raise noise.
const MAX_GAIN: f32 = 30.0;
/// Quieter sound is never taken for a voice.
const SILENCE: f32 = -60.0;
/// How far a voice stands out from the noise around it.
const ABOVE_NOISE: f32 = 9.0;
/// Speed at which steady sound is taken for noise, in decibels per second. Pauses between
/// words reset it, so speech never is.
const NOISE_RISE: f32 = 6.0;
/// A voice falls away when it stops. Sound that is still this close to the measured loudness
/// when it is found to be noise was noise all along.
const STEADY: f32 = 3.0;
/// Share of the way that the measured loudness moves up in one block.
const LOUDER: f32 = 0.2;
/// Speed at which the measured loudness falls, in decibels per second. Slow enough to pass
/// over quiet syllables, quick enough to follow when somebody else speaks.
const QUIETER: f32 = 45.0;
/// Speeds of the volume itself, in decibels per second. Loud voices hurt, quiet ones do not.
const TURN_DOWN: f32 = 80.0;
const TURN_UP: f32 = 40.0;

/// Brings quiet and loud voices to the same loudness.
///
/// The volume holds still while nobody speaks, so noise is not raised in pauses. Loud
/// starts of words can still pass the limit of a file, so a [`Limiter`] must follow.
///
/// [`Limiter`]: crate::limiter::Limiter
#[derive(Debug)]
pub(crate) struct Leveler {
    /// Sum of squares of each channel in the block that is being measured.
    energy: [f32; CHANNELS],
    frames: usize,
    noise: f32,
    /// `None` until the first voice.
    loudness: Option<f32>,
    /// Volume in decibels at the end of the last block.
    gain: f32,
    /// Volume at the end of the last sound that was certainly a voice.
    trusted: f32,
    speaking: bool,
    /// Current factor, and its change per frame.
    factor: f32,
    slope: f32,
}

impl Default for Leveler {
    fn default() -> Self {
        Self {
            energy: [0.0; CHANNELS],
            frames: 0,
            noise: SILENCE,
            loudness: None,
            gain: 0.0,
            trusted: 0.0,
            speaking: false,
            factor: 1.0,
            slope: 0.0,
        }
    }
}

impl Leveler {
    pub(crate) fn process(&mut self, samples: &mut [f32]) {
        for frame in samples.as_chunks_mut::<CHANNELS>().0 {
            for (energy, sample) in self.energy.iter_mut().zip(frame) {
                *energy += *sample * *sample;
                *sample *= self.factor;
            }
            self.factor += self.slope;
            self.frames += 1;
            if self.frames == BLOCK {
                self.measure();
            }
        }
    }

    fn measure(&mut self) {
        // A voice on one side only is as loud as on both.
        let energy = self.energy.iter().fold(0.0_f32, |most, e| most.max(*e));
        let level = (10.0 * (energy / BLOCK as f32).max(1e-12).log10()).max(-120.0);
        self.energy = [0.0; CHANNELS];
        self.frames = 0;

        self.noise = level
            .min(self.noise + NOISE_RISE / BLOCKS_PER_SECOND)
            .max(SILENCE);
        if level > SILENCE && level > self.noise + ABOVE_NOISE {
            let loudness = match self.loudness {
                Some(last) if level > last => last + (level - last) * LOUDER,
                Some(last) => level.max(last - QUIETER / BLOCKS_PER_SECOND),
                None => level,
            };
            self.loudness = Some(loudness);
            let wanted = (TARGET - loudness).clamp(-MAX_GAIN, MAX_GAIN);
            self.gain += (wanted - self.gain)
                .clamp(-TURN_DOWN / BLOCKS_PER_SECOND, TURN_UP / BLOCKS_PER_SECOND);
            self.speaking = true;
        } else {
            let steady = self.loudness.is_some_and(|last| level > last - STEADY);
            if self.speaking && !steady {
                self.trusted = self.gain;
            }
            self.speaking = false;
            // Undoes what was raised for noise.
            let back = (self.trusted - self.gain).min(0.0);
            self.gain += back.max(-TURN_DOWN / BLOCKS_PER_SECOND);
        }
        // Spread over the next block, because steps are heard as clicks.
        let factor = 10.0_f32.powf(self.gain / 20.0);
        self.slope = (factor - self.factor) / BLOCK as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tones of 300 ms with pauses of 120 ms, like syllables and words.
    fn speech(amplitude: f32, seconds: usize) -> Vec<f32> {
        (0..seconds * SAMPLE_RATE as usize)
            .flat_map(|frame| {
                let speaking = frame % 20_160 < 14_400;
                let wave = (frame as f32 * 0.02).sin() * amplitude;
                [if speaking { wave } else { 0.0 }; CHANNELS]
            })
            .collect()
    }

    /// Loudness of the last two seconds in decibels, without the pauses.
    fn loudness(samples: &[f32]) -> f32 {
        let last = &samples[samples.len() - 2 * SAMPLE_RATE as usize * CHANNELS..];
        let spoken: Vec<f32> = last.iter().copied().filter(|s| *s != 0.0).collect();
        10.0 * (spoken.iter().map(|s| s * s).sum::<f32>() / spoken.len() as f32).log10()
    }

    #[test]
    fn quiet_and_loud_voices_become_equally_loud() {
        let mut leveler = Leveler::default();
        // One leveler, because people in a meeting speak in turns.
        for amplitude in [0.02, 0.9, 0.02, 0.2] {
            let mut samples = speech(amplitude, 5);
            leveler.process(&mut samples);
            let loudness = loudness(&samples);
            assert!(
                (loudness - TARGET).abs() < 2.5,
                "amplitude {amplitude} became {loudness} dB"
            );
        }
    }

    #[test]
    fn noise_in_a_pause_is_not_raised() {
        let mut leveler = Leveler::default();
        leveler.process(&mut speech(0.2, 3));
        let gain = leveler.gain;
        // Steady sound of about -46 dB.
        let mut noise: Vec<f32> = (0..10 * SAMPLE_RATE as usize)
            .flat_map(|frame| [(frame as f32 * 0.3).sin() * 0.007; CHANNELS])
            .collect();
        leveler.process(&mut noise);
        // It takes a moment to tell steady sound from a voice, but then it is undone.
        let raised = leveler.gain - gain;
        assert!(raised < 1.0, "raised by {raised} dB");
    }

    #[test]
    fn silence_changes_nothing() {
        let mut leveler = Leveler::default();
        let mut silence = vec![0.0; SAMPLE_RATE as usize * CHANNELS];
        leveler.process(&mut silence);
        assert!(silence.iter().all(|sample| *sample == 0.0));
        assert_eq!(leveler.gain, 0.0);
    }
}
