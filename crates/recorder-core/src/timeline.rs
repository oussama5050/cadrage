use std::time::Duration;

/// Ticks per second of both clocks: Windows media time counts 100 ns units.
pub(crate) const TICKS_PER_SECOND: i64 = 10_000_000;

/// A point on the system performance clock, shared by screen and audio capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct HostTime(pub(crate) i64);

/// A position in the recorded file, with pauses removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct MediaTime(pub(crate) i64);

impl MediaTime {
    pub(crate) fn to_duration(self) -> Duration {
        Duration::from_nanos(u64::try_from(self.0).unwrap_or(0) * 100)
    }
}

#[derive(Debug)]
struct Pause {
    from: HostTime,
    to: Option<HostTime>,
}

/// Maps the system clock to positions in the file, skipping pauses.
#[derive(Debug)]
pub(crate) struct Timeline {
    start: HostTime,
    pauses: Vec<Pause>,
}

impl Timeline {
    pub(crate) fn new(start: HostTime) -> Self {
        Self {
            start,
            pauses: Vec::new(),
        }
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.pauses.last().is_some_and(|pause| pause.to.is_none())
    }

    pub(crate) fn pause(&mut self, at: HostTime) {
        if !self.is_paused() {
            self.pauses.push(Pause { from: at, to: None });
        }
    }

    pub(crate) fn resume(&mut self, at: HostTime) {
        if let Some(pause) = self.pauses.last_mut()
            && pause.to.is_none()
        {
            pause.to = Some(at);
        }
    }

    /// Where something captured at `at` belongs, or `None` if it was not recorded.
    pub(crate) fn position(&self, at: HostTime) -> Option<MediaTime> {
        let recorded = at >= self.start
            && !self
                .pauses
                .iter()
                .any(|pause| at >= pause.from && pause.to.is_none_or(|to| at < to));
        recorded.then(|| self.elapsed(at))
    }

    /// Length recorded by `at`; it stands still during a pause.
    pub(crate) fn elapsed(&self, at: HostTime) -> MediaTime {
        let paused: i64 = self
            .pauses
            .iter()
            .filter(|pause| pause.from <= at)
            .map(|pause| pause.to.map_or(at, |to| to.min(at)).0 - pause.from.0)
            .sum();
        MediaTime((at.0 - self.start.0 - paused).max(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_are_cut_out() {
        let mut timeline = Timeline::new(HostTime(100));
        assert_eq!(timeline.position(HostTime(99)), None);
        assert_eq!(timeline.position(HostTime(150)), Some(MediaTime(50)));

        timeline.pause(HostTime(200));
        assert!(timeline.is_paused());
        assert_eq!(timeline.position(HostTime(250)), None);
        assert_eq!(timeline.elapsed(HostTime(250)), MediaTime(100));

        timeline.resume(HostTime(300));
        assert_eq!(timeline.position(HostTime(300)), Some(MediaTime(100)));
        assert_eq!(timeline.position(HostTime(340)), Some(MediaTime(140)));
        // Audio from before the pause can arrive after it.
        assert_eq!(timeline.position(HostTime(190)), Some(MediaTime(90)));
        assert_eq!(timeline.position(HostTime(250)), None);
    }

    #[test]
    fn repeated_pause_and_resume_are_ignored() {
        let mut timeline = Timeline::new(HostTime(0));
        timeline.resume(HostTime(5));
        timeline.pause(HostTime(10));
        timeline.pause(HostTime(20));
        timeline.resume(HostTime(30));
        timeline.resume(HostTime(40));
        assert_eq!(timeline.elapsed(HostTime(50)), MediaTime(30));
    }
}
