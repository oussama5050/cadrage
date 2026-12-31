//! Screenshots that were not saved, kept for some days so that none is lost by mistake.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::AppHandle;

use crate::preferences;

/// How long the user can choose to keep screenshots, in days.
const DAYS: std::ops::RangeInclusive<u32> = 7..=30;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// Ending of folders that are deleted for good at the next clean-up.
const REMOVED: &str = "removed";

/// Name of the file with the screenshot that was open when the program closed.
const OPEN: &str = "open";

/// The folder with one folder for each screenshot, named after the time it was taken.
#[derive(Debug)]
pub(crate) struct History {
    folder: PathBuf,
}

/// A screenshot in the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Entry {
    /// When it was taken, in milliseconds since 1970; also its name.
    pub id: u64,
    /// Days until it is deleted, rounded up.
    days_left: u64,
}

/// The files of one screenshot.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Kept {
    pub png: Vec<u8>,
    /// What the interface drew on it, in its own form; empty if nothing.
    pub edits: String,
}

impl History {
    pub(crate) fn new(app: &AppHandle) -> anyhow::Result<Self> {
        let folder = preferences::data_directory(app)?.join("history");
        Ok(Self { folder })
    }

    /// Keeps a new screenshot; returns its number.
    pub(crate) fn add(&self, png: &[u8], now: u64) -> io::Result<u64> {
        let mut id = now;
        while self.entry(id).exists() || self.removed(id).exists() {
            id += 1;
        }
        replace(&self.picture(id), png)?;
        Ok(id)
    }

    /// Keeps what was drawn on a screenshot, which may have been removed after saving it.
    pub(crate) fn update(&self, id: u64, png: &[u8], edits: &str) -> io::Result<()> {
        self.restore(id)?;
        if !self.picture(id).exists() {
            replace(&self.picture(id), png)?;
        }
        replace(&self.edits(id), edits.as_bytes())?;
        self.set_open(id)
    }

    pub(crate) fn read(&self, id: u64) -> io::Result<Kept> {
        Ok(Kept {
            png: fs::read(self.picture(id))?,
            edits: existing(fs::read_to_string(self.edits(id)))?.unwrap_or_default(),
        })
    }

    /// Lists the screenshots, newest first.
    pub(crate) fn entries(&self, days: u32, now: u64) -> io::Result<Vec<Entry>> {
        let mut entries: Vec<Entry> = self
            .names()?
            .iter()
            .filter_map(|name| name.parse().ok())
            .map(|id| Entry {
                id,
                days_left: end(id, days).saturating_sub(now).div_ceil(DAY_MS),
            })
            .collect();
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.id));
        Ok(entries)
    }

    /// Takes a screenshot out of the history. [`Self::restore`] works until the next clean-up.
    pub(crate) fn remove(&self, id: u64) -> io::Result<()> {
        existing(fs::rename(self.entry(id), self.removed(id)))?;
        Ok(())
    }

    pub(crate) fn restore(&self, id: u64) -> io::Result<()> {
        existing(fs::rename(self.removed(id), self.entry(id)))?;
        Ok(())
    }

    /// Deletes what was removed and what is older than `days`.
    pub(crate) fn clean_up(&self, days: u32, now: u64) -> io::Result<()> {
        for name in self.names()? {
            let removed = name
                .strip_suffix(REMOVED)
                .and_then(|name| name.strip_suffix('.'))
                .is_some_and(|id| id.parse::<u64>().is_ok());
            let expired = name.parse().is_ok_and(|id| end(id, days) <= now);
            // Anything else in the folder is not ours.
            if removed || expired {
                fs::remove_dir_all(self.folder.join(name))?;
            }
        }
        Ok(())
    }

    /// Remembers which screenshot to open at the next start.
    pub(crate) fn set_open(&self, id: u64) -> io::Result<()> {
        replace(&self.folder.join(OPEN), id.to_string().as_bytes())
    }

    /// The screenshot that was open last time. Only told once, so that one the user no longer
    /// cares about does not come back at every start.
    pub(crate) fn take_open(&self) -> io::Result<Option<u64>> {
        let file = self.folder.join(OPEN);
        let Some(text) = existing(fs::read_to_string(&file))? else {
            return Ok(None);
        };
        fs::remove_file(&file)?;
        Ok(text.parse().ok().filter(|id| self.picture(*id).exists()))
    }

    pub(crate) fn picture(&self, id: u64) -> PathBuf {
        self.entry(id).join("picture.png")
    }

    fn edits(&self, id: u64) -> PathBuf {
        self.entry(id).join("edits.json")
    }

    fn entry(&self, id: u64) -> PathBuf {
        self.folder.join(id.to_string())
    }

    fn removed(&self, id: u64) -> PathBuf {
        self.folder.join(format!("{id}.{REMOVED}"))
    }

    fn names(&self) -> io::Result<Vec<String>> {
        let Some(files) = existing(fs::read_dir(&self.folder))? else {
            return Ok(Vec::new());
        };
        files
            .map(|file| Ok(file?.file_name().to_string_lossy().into_owned()))
            .collect()
    }
}

/// The current time in the form of [`Entry::id`].
pub(crate) fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |time| time.as_millis() as u64)
}

/// When a screenshot is deleted.
fn end(id: u64, days: u32) -> u64 {
    let days = days.clamp(*DAYS.start(), *DAYS.end());
    id.saturating_add(u64::from(days) * DAY_MS)
}

/// Turns a missing file into `None`.
fn existing<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Writes a file so that a crash leaves the old one or the new one, never half of one.
fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let unfinished = path.with_extension("new");
    fs::write(&unfinished, bytes)?;
    fs::rename(&unfinished, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A history in a new folder that is deleted at the end.
    struct Trial(History);

    impl Trial {
        fn new(name: &str) -> Self {
            let name = format!("cadrage-history-{name}-{}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            Self(History { folder })
        }

        fn ids(&self) -> Vec<u64> {
            let entries = self.0.entries(15, 0).expect("a readable folder");
            entries.iter().map(|entry| entry.id).collect()
        }
    }

    impl Drop for Trial {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0.folder);
        }
    }

    #[test]
    fn screenshots_are_deleted_only_after_the_chosen_days() {
        let trial = Trial::new("days");
        let history = &trial.0;
        let now = 100 * DAY_MS;
        for age in [6, 8, 14, 16, 29, 31] {
            history
                .add(b"png", now - age * DAY_MS)
                .expect("a kept picture");
        }
        fs::write(history.folder.join("notes.txt"), "").expect("a file of someone else");
        let left = || {
            trial
                .ids()
                .iter()
                .map(|id| (now - id) / DAY_MS)
                .collect::<Vec<_>>()
        };

        // More than the longest period counts as the longest.
        history.clean_up(365, now).expect("a clean folder");
        assert_eq!(left(), [6, 8, 14, 16, 29]);
        history.clean_up(15, now).expect("a clean folder");
        assert_eq!(left(), [6, 8, 14]);
        let entries = history.entries(15, now).expect("a readable folder");
        assert_eq!(entries[0].days_left, 9);
        // Nothing damaged can make it delete everything.
        history.clean_up(0, now).expect("a clean folder");
        assert_eq!(left(), [6]);
        assert!(history.folder.join("notes.txt").exists());
    }

    #[test]
    fn every_screenshot_keeps_its_own_drawings() {
        let trial = Trial::new("drawings");
        let history = &trial.0;
        let first = history.add(b"first", 5).expect("a kept picture");
        history
            .update(first, b"first", "an arrow")
            .expect("kept drawings");
        // Taken in the same millisecond.
        let second = history.add(b"second", 5).expect("a kept picture");
        let kept = |id| history.read(id).expect("a kept picture");
        assert_eq!(kept(first).edits, "an arrow");
        assert_eq!(
            (kept(second).png, kept(second).edits),
            (b"second".to_vec(), String::new())
        );

        history.remove(first).expect("a removable picture");
        assert_eq!(trial.ids(), [second]);
        history.restore(first).expect("a restorable picture");
        assert_eq!(kept(first).edits, "an arrow");

        // Drawing on after saving keeps it again, even once it is deleted for good.
        history.remove(first).expect("a removable picture");
        history.clean_up(15, 5).expect("a clean folder");
        history
            .update(first, b"first", "a box")
            .expect("kept drawings");
        assert_eq!(kept(first).edits, "a box");
        assert_eq!(history.take_open().expect("a readable file"), Some(first));
        assert_eq!(history.take_open().expect("a readable file"), None);
    }
}
