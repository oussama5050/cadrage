use std::collections::VecDeque;

use nnnoiseless::DenoiseState;

use crate::audio_track::CHANNELS;

/// Frames the noise model processes at once (10 ms).
const BLOCK: usize = DenoiseState::FRAME_SIZE;

/// Keeps voices and removes the rest, such as fans, hum and keyboards.
///
/// The output is as long as the input and 10 ms late.
pub(crate) struct Denoiser {
    channels: [Box<DenoiseState<'static>>; CHANNELS],
    input: Vec<f32>,
    output: VecDeque<f32>,
}

impl std::fmt::Debug for Denoiser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Denoiser").finish_non_exhaustive()
    }
}

impl Denoiser {
    pub(crate) fn new() -> Self {
        Self {
            channels: std::array::from_fn(|_| DenoiseState::new()),
            input: Vec::with_capacity(BLOCK * CHANNELS),
            // One silent block, so there is always enough output for the input.
            output: vec![0.0; BLOCK * CHANNELS].into(),
        }
    }

    /// Replaces interleaved samples with their cleaned version.
    pub(crate) fn process(&mut self, samples: &mut [f32]) {
        for sample in samples {
            self.input.push(*sample);
            if self.input.len() == BLOCK * CHANNELS {
                self.clean_block();
            }
            *sample = self.output.pop_front().unwrap_or(0.0);
        }
    }

    fn clean_block(&mut self) {
        // The model expects the value range of 16-bit samples.
        const SCALE: f32 = 32_768.0;
        let mut cleaned = [[0.0; BLOCK]; CHANNELS];
        for (channel, state) in self.channels.iter_mut().enumerate() {
            let mut noisy = [0.0; BLOCK];
            for (value, frame) in noisy.iter_mut().zip(self.input.as_chunks::<CHANNELS>().0) {
                *value = frame[channel] * SCALE;
            }
            state.process_frame(&mut cleaned[channel], &noisy);
        }
        self.input.clear();
        self.output
            .extend((0..BLOCK).flat_map(|frame| cleaned.map(|channel| channel[frame] / SCALE)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_noise_is_reduced_and_length_is_kept() {
        // A fixed linear congruential generator makes the same noise every run.
        let mut seed = 1_u32;
        let mut noise: Vec<f32> = (0..48_000 * CHANNELS)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed as f32 / u32::MAX as f32 - 0.5) * 0.1
            })
            .collect();
        let power = |samples: &[f32]| samples.iter().map(|s| s * s).sum::<f32>();
        // The model needs a moment to recognize noise, so only the end counts. Without any
        // voice it stays careful; between sentences it removes far more.
        let before = power(&noise[48_000..]);
        let mut denoiser = Denoiser::new();
        for chunk in noise.chunks_mut(1_024 * CHANNELS) {
            denoiser.process(chunk);
        }
        let after = power(&noise[48_000..]);
        assert!(after < before / 3.0, "before {before}, after {after}");
    }
}
