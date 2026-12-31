use std::mem;

use crate::audio_track::{CHANNELS, SAMPLE_RATE};

/// Frames handled at once (5 ms).
const BLOCK: usize = SAMPLE_RATE as usize / 200;
/// Loudest sample that leaves, about 1 dB below the limit of the file, because compressed
/// sound can end up slightly louder.
const CEILING: f32 = 0.89;
/// How much the volume may recover in one block; the whole way takes a quarter of a second.
const RECOVERY: f32 = 0.02;

/// Turns the volume down shortly before sound that is too loud, instead of cutting it off.
///
/// The output is as long as the input and two blocks (10 ms) late.
#[derive(Debug)]
pub(crate) struct Limiter {
    /// The block that is being filled.
    next: Vec<f32>,
    /// The block before it, finished once the next one is known.
    waiting: Vec<f32>,
    /// The block that leaves now, and how much of it is gone.
    ready: Vec<f32>,
    given: usize,
    /// Factor at the end of the last finished block, and the one that `waiting` needs.
    factor: f32,
    needed: f32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self {
            next: Vec::with_capacity(BLOCK * CHANNELS),
            waiting: Vec::new(),
            ready: vec![0.0; BLOCK * CHANNELS],
            given: 0,
            factor: 1.0,
            needed: 1.0,
        }
    }
}

impl Limiter {
    pub(crate) fn process(&mut self, samples: &mut [f32]) {
        for sample in samples {
            self.next.push(*sample);
            *sample = self.ready.get(self.given).copied().unwrap_or(0.0);
            self.given += 1;
            if self.next.len() == BLOCK * CHANNELS {
                self.finish_block();
            }
        }
    }

    fn finish_block(&mut self) {
        let peak = self.next.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
        let limit = if peak > CEILING { CEILING / peak } else { 1.0 };
        let needed = limit.min(self.needed + RECOVERY);
        // Never above what the block itself needs, at either end.
        let end = self.needed.min(needed);
        let start = self.factor.min(self.needed);
        for (index, frame) in self
            .waiting
            .as_chunks_mut::<CHANNELS>()
            .0
            .iter_mut()
            .enumerate()
        {
            let factor = start + (end - start) * index as f32 / BLOCK as f32;
            for sample in frame {
                *sample *= factor;
            }
        }
        self.factor = end;
        self.needed = needed;
        self.ready = mem::replace(&mut self.waiting, mem::take(&mut self.next));
        self.next = Vec::with_capacity(BLOCK * CHANNELS);
        self.given = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loud_sound_stays_below_the_ceiling() {
        let mut limiter = Limiter::default();
        let mut samples: Vec<f32> = (0..SAMPLE_RATE as usize)
            .flat_map(|frame| {
                let amplitude = if frame % 9_000 < 1_000 { 6.0 } else { 0.4 };
                [(frame as f32 * 0.05).sin() * amplitude; CHANNELS]
            })
            .collect();
        for chunk in samples.chunks_mut(1_024 * CHANNELS) {
            limiter.process(chunk);
        }
        let peak = samples.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
        assert!(peak <= CEILING + 1e-4 && peak > 0.8, "peak {peak}");
    }

    #[test]
    fn normal_sound_only_arrives_later() {
        let mut limiter = Limiter::default();
        let input: Vec<f32> = (0..4 * BLOCK * CHANNELS).map(|n| n as f32 * 1e-4).collect();
        let mut output = input.clone();
        limiter.process(&mut output);
        let late = output.iter().position(|s| *s != 0.0).expect("some sound") - 1;
        assert!(late.is_multiple_of(BLOCK * CHANNELS));
        assert_eq!(output[late..], input[..input.len() - late]);
    }
}
