//! Watches how fast a recording fills the disk.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::shell;

/// Space that stays free, so the file can be finished and Windows keeps working.
pub(crate) const RESERVE: u64 = 300 * 1024 * 1024;
/// Space a new recording needs, so it does not end right after it began.
pub(crate) const NEEDED: u64 = RESERVE + 100 * 1024 * 1024;
/// Shortest recording whose speed says something.
const FIRST_ESTIMATE: Duration = Duration::from_secs(3);
/// Time after which older speeds hardly count.
const MEMORY: f64 = 20.0;

/// Size of the growing file and room for more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DiskUse {
    pub bytes: u64,
    /// Recording time until the disk is full; `None` while it is unknown.
    pub left: Option<Duration>,
    pub is_full: bool,
}

/// Follows one file.
#[derive(Debug)]
pub(crate) struct DiskMeter {
    path: PathBuf,
    speed: Speed,
}

impl DiskMeter {
    pub(crate) fn new(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
            speed: Speed::default(),
        }
    }

    /// Looks at the file after `elapsed` of recording.
    pub(crate) fn measure(&mut self, elapsed: Duration) -> DiskUse {
        let bytes = fs::metadata(&self.path).map_or(0, |file| file.len());
        let free = self.path.parent().and_then(shell::free_space);
        self.speed.update(elapsed, bytes);
        DiskUse {
            bytes,
            left: free.and_then(|free| self.speed.time_for(free.saturating_sub(RESERVE))),
            // Unknown space must not end a recording.
            is_full: free.is_some_and(|free| free < RESERVE),
        }
    }
}

/// Bytes per second, mostly of the last seconds.
#[derive(Debug, Default)]
struct Speed {
    elapsed: Duration,
    bytes: u64,
    average: f64,
}

impl Speed {
    fn update(&mut self, elapsed: Duration, bytes: u64) {
        // Longer steps even out that files grow in bursts.
        let step = elapsed.saturating_sub(self.elapsed);
        if elapsed < FIRST_ESTIMATE || step < Duration::from_secs(1) {
            return;
        }
        let latest = bytes.saturating_sub(self.bytes) as f64 / step.as_secs_f64();
        let weight = if self.average == 0.0 {
            1.0
        } else {
            (step.as_secs_f64() / MEMORY).min(1.0)
        };
        self.average += (latest - self.average) * weight;
        (self.elapsed, self.bytes) = (elapsed, bytes);
    }

    fn time_for(&self, bytes: u64) -> Option<Duration> {
        (self.average >= 1.0)
            .then(|| Duration::try_from_secs_f64(bytes as f64 / self.average).ok())
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_estimate_follows_the_speed() {
        let mut speed = Speed::default();
        speed.update(Duration::from_secs(1), 1_000);
        assert_eq!(speed.time_for(10_000), None, "too early to tell");
        for second in 3..60 {
            speed.update(Duration::from_secs(second), second * 1_000);
        }
        let left = speed.time_for(60_000).expect("a known speed").as_secs();
        assert!((59..=61).contains(&left), "{left} s at a steady speed");
        // Pauses change neither the length nor the estimate.
        speed.update(Duration::from_secs(59), 59_000);
        assert_eq!(
            speed.time_for(60_000).map(|time| time.as_secs()),
            Some(left)
        );
        for second in 60..180 {
            speed.update(Duration::from_secs(second), 59_000 + (second - 59) * 4_000);
        }
        let left = speed.time_for(60_000).expect("a known speed").as_secs();
        assert!((14..=16).contains(&left), "{left} s when it grows faster");
    }
}
