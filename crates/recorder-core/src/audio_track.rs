use std::collections::VecDeque;

use crate::timeline::{MediaTime, TICKS_PER_SECOND};

/// Sample rate of every input and track; Windows converts devices to it.
pub(crate) const SAMPLE_RATE: u32 = 48_000;
/// Channels of every input and track.
pub(crate) const CHANNELS: usize = 2;
/// Timestamp error to ignore, in frames (30 ms). Smaller values react to normal
/// jitter with audible cuts; larger ones let sound drift away from the picture.
const TOLERANCE: i64 = 1_440;

/// Tracks of a recording that also keeps each sound on its own: the mix comes first.
pub(crate) const VOICE_TRACKS: usize = 3;

/// Number of whole audio frames up to `time`.
pub(crate) fn frames_at(time: MediaTime) -> u64 {
    let frames = i128::from(time.0) * i128::from(SAMPLE_RATE) / i128::from(TICKS_PER_SECOND);
    u64::try_from(frames).unwrap_or(0)
}

/// File position of an audio frame.
pub(crate) fn time_of(frame: u64) -> MediaTime {
    let ticks = i128::from(frame) * i128::from(TICKS_PER_SECOND) / i128::from(SAMPLE_RATE);
    MediaTime(i64::try_from(ticks).unwrap_or(i64::MAX))
}

/// Turns timestamped packets from one input into a gapless stream.
///
/// Missing sound becomes silence (Windows sends no packets while nothing plays) and
/// clock drift is corrected, so the stream always lines up with the video.
#[derive(Debug, Default)]
pub(crate) struct TrackBuffer {
    taken: u64,
    pending: VecDeque<f32>,
}

impl TrackBuffer {
    /// An input that joins when `taken` frames are already in the file.
    pub(crate) fn starting_at(taken: u64) -> Self {
        Self {
            taken,
            pending: VecDeque::new(),
        }
    }

    /// Adds interleaved samples whose first frame belongs at `at`.
    pub(crate) fn push(&mut self, at: MediaTime, samples: &[f32]) {
        let end = self.taken + (self.pending.len() / CHANNELS) as u64;
        let offset = frames_at(at).cast_signed() - end.cast_signed();
        let distance = usize::try_from(offset.unsigned_abs()).unwrap_or(usize::MAX);
        let mut samples = samples;
        if offset > TOLERANCE {
            self.pending
                .resize(self.pending.len() + distance * CHANNELS, 0.0);
        } else if offset < -TOLERANCE {
            let late = distance.saturating_mul(CHANNELS).min(samples.len());
            samples = &samples[late..];
        }
        self.pending.extend(samples);
    }

    /// Removes the next `frames` frames, filling what has not arrived with silence.
    pub(crate) fn take(&mut self, frames: usize) -> Vec<f32> {
        let wanted = frames * CHANNELS;
        let available = wanted.min(self.pending.len());
        let mut samples: Vec<f32> = self.pending.drain(..available).collect();
        samples.resize(wanted, 0.0);
        self.taken += frames as u64;
        samples
    }
}

/// Adds `input` scaled by `factor` onto `mix`.
pub(crate) fn mix_into(mix: &mut [f32], input: &[f32], factor: f32) {
    for (out, sample) in mix.iter_mut().zip(input) {
        *out += sample * factor;
    }
}

/// Converts samples to little-endian 16-bit PCM, limiting overloads.
pub(crate) fn to_pcm16(samples: &[f32]) -> Vec<u8> {
    samples
        .iter()
        .flat_map(|sample| ((sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16).to_le_bytes())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stereo(value: f32, frames: usize) -> Vec<f32> {
        vec![value; frames * CHANNELS]
    }

    #[test]
    fn frame_and_time_conversions_agree() {
        for frame in [0, 1, 1_024, 48_000, 48_000 * 60 * 60 * 10] {
            assert!(frames_at(time_of(frame)).abs_diff(frame) <= 1, "{frame}");
        }
    }

    #[test]
    fn gaps_become_silence() {
        let mut track = TrackBuffer::default();
        track.push(time_of(0), &stereo(0.5, 480));
        track.push(time_of(9_600), &stereo(0.25, 480));
        let samples = track.take(10_080);
        assert_eq!(samples[479 * CHANNELS], 0.5);
        assert_eq!(samples[480 * CHANNELS], 0.0);
        assert_eq!(samples[9_599 * CHANNELS], 0.0);
        assert_eq!(samples[9_601 * CHANNELS], 0.25);
    }

    #[test]
    fn an_input_that_joins_late_is_not_shifted() {
        let mut track = TrackBuffer::starting_at(48_000);
        track.push(time_of(52_800), &stereo(0.5, 480));
        let samples = track.take(5_280);
        assert_eq!(samples[4_799 * CHANNELS], 0.0);
        assert_eq!(samples[4_800 * CHANNELS], 0.5);
    }

    #[test]
    fn jitter_is_ignored() {
        let mut track = TrackBuffer::default();
        track.push(time_of(0), &stereo(0.5, 480));
        track.push(time_of(500), &stereo(0.5, 480));
        track.push(time_of(940), &stereo(0.5, 480));
        assert!(track.take(1_440).iter().all(|sample| *sample == 0.5));
    }

    #[test]
    fn late_packets_do_not_push_sound_back() {
        let mut track = TrackBuffer::default();
        track.take(9_600);
        track.push(time_of(0), &stereo(0.5, 4_800));
        assert!(track.take(100).iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn a_drifting_clock_stays_within_tolerance() {
        // A device running 0.1% slow for ten minutes would end 600 ms off.
        let mut track = TrackBuffer::default();
        for packet in 0..60_000_u64 {
            let real = packet * 480 + packet * 480 / 1_000;
            track.push(time_of(real), &stereo(0.1, 480));
            let end = track.taken + (track.pending.len() / CHANNELS) as u64;
            assert!(end.abs_diff(real + 480) <= TOLERANCE as u64 + 1);
            track.take(480);
        }
    }

    #[test]
    fn mixing_applies_volume_and_limits_overload() {
        let mut mix = stereo(0.0, 1);
        mix_into(&mut mix, &stereo(0.8, 1), 1.0);
        mix_into(&mut mix, &stereo(0.8, 1), 0.5);
        assert!((mix[0] - 1.2).abs() < 1e-6);
        assert_eq!(to_pcm16(&mix)[..2], i16::MAX.to_le_bytes());
    }
}
