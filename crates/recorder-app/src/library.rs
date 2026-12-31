//! The list of finished recordings and what can be done with them.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::Serialize;
use tauri::State;
use tauri::ipc::Response;

use crate::commands::Failure;
use crate::preferences::PreferenceStore;
use crate::shell;

/// File types the program creates.
const EXTENSIONS: &[&str] = &["mp4", "mp3", "wav", "png"];

/// Characters Windows does not allow in file names.
const FORBIDDEN: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RecordingFile {
    path: PathBuf,
    name: String,
    /// File extension in lower case.
    kind: String,
    bytes: u64,
    modified_ms: u64,
    duration_ms: Option<u64>,
}

/// Lists recordings, newest first.
#[tauri::command(async)]
pub(crate) fn recordings(store: State<'_, PreferenceStore>) -> Vec<RecordingFile> {
    let preferences = store.current();
    let mut folders = vec![preferences.folder, preferences.picture_folder];
    folders.dedup();
    let mut files: Vec<RecordingFile> = folders
        .iter()
        // A missing folder simply means nothing was recorded yet.
        .filter_map(|folder| fs::read_dir(folder).ok())
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| is_ours(path))
        .filter_map(describe)
        .collect();
    files.sort_by_key(|file| std::cmp::Reverse(file.modified_ms));
    files
}

fn describe(path: PathBuf) -> Option<RecordingFile> {
    let metadata = fs::metadata(&path).ok()?;
    let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(RecordingFile {
        name: path.file_stem()?.to_string_lossy().into_owned(),
        kind: extension(&path)?,
        bytes: metadata.len(),
        modified_ms: modified.as_millis().try_into().ok()?,
        duration_ms: shell::duration(&path).map(|length| length.as_millis() as u64),
        path,
    })
}

pub(crate) fn extension(path: &Path) -> Option<String> {
    Some(path.extension()?.to_str()?.to_ascii_lowercase())
}

fn is_ours(path: &Path) -> bool {
    extension(path).is_some_and(|extension| EXTENSIONS.contains(&extension.as_str()))
}

/// Path for a new file named after the current time; creates the folder if needed.
pub(crate) fn new_file(folder: &Path, extension: &str) -> Result<PathBuf, Failure> {
    let name = format!("Cadrage {}", shell::local_time());
    named_file(folder, &name, extension)
}

/// Path for the smaller copy of `source`: its name and `mark`, such as "(compressed)".
pub(crate) fn compressed_file(
    folder: &Path,
    source: &Path,
    mark: &str,
) -> Result<PathBuf, Failure> {
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    let name = marked(&stem, mark);
    let name = valid_name(&name).ok_or_else(|| Failure::new("name", &name))?;
    named_file(folder, name, "mp4")
}

/// Adds the mark once, however often a video is compressed.
fn marked(name: &str, mark: &str) -> String {
    format!("{} {mark}", name.trim_end_matches(mark).trim_end())
}

/// Path for a new file, numbered if the name is taken; creates the folder if needed.
fn named_file(folder: &Path, name: &str, extension: &str) -> Result<PathBuf, Failure> {
    fs::create_dir_all(folder).map_err(|error| Failure::new("folder", error))?;
    let mut path = folder.join(format!("{name}.{extension}"));
    let mut copy = 2;
    while path.exists() {
        path = folder.join(format!("{name} ({copy}).{extension}"));
        copy += 1;
    }
    Ok(path)
}

/// Refuses paths outside the folders of the program.
pub(crate) fn check(store: &PreferenceStore, path: &Path) -> Result<(), Failure> {
    let preferences = store.current();
    let folders = [&preferences.folder, &preferences.picture_folder];
    let inside = path
        .parent()
        .is_some_and(|parent| folders.iter().any(|folder| folder.as_path() == parent));
    if inside && is_ours(path) && path.is_file() {
        Ok(())
    } else {
        Err(Failure::new("missing", path.display()))
    }
}

/// A small picture of the video as a bitmap file.
#[tauri::command(async)]
pub(crate) fn thumbnail(
    store: State<'_, PreferenceStore>,
    path: PathBuf,
) -> Result<Response, Failure> {
    check(&store, &path)?;
    shell::thumbnail(&path)
        .map(Response::new)
        .map_err(|error| Failure::new("thumbnail", error))
}

#[tauri::command(async)]
pub(crate) fn open_recording(
    store: State<'_, PreferenceStore>,
    path: PathBuf,
) -> Result<(), Failure> {
    check(&store, &path)?;
    shell::open(&path).map_err(|error| Failure::new("open", error))
}

#[tauri::command(async)]
pub(crate) fn reveal_recording(
    store: State<'_, PreferenceStore>,
    path: PathBuf,
) -> Result<(), Failure> {
    check(&store, &path)?;
    shell::reveal(&path).map_err(|error| Failure::new("open", error))
}

#[tauri::command(async)]
pub(crate) fn rename_recording(
    store: State<'_, PreferenceStore>,
    path: PathBuf,
    name: String,
) -> Result<(), Failure> {
    check(&store, &path)?;
    let name = valid_name(&name).ok_or_else(|| Failure::new("name", &name))?;
    let renamed = path.with_file_name(format!("{name}.{}", extension(&path).unwrap_or_default()));
    if renamed == path {
        return Ok(());
    }
    // Renaming replaces existing files without asking, except for a change of case.
    let same_file =
        renamed.to_string_lossy().to_lowercase() == path.to_string_lossy().to_lowercase();
    if renamed.exists() && !same_file {
        return Err(Failure::new("taken", name));
    }
    fs::rename(&path, renamed).map_err(|error| Failure::new("rename", error))
}

fn valid_name(name: &str) -> Option<&str> {
    let name = name.trim().trim_end_matches('.');
    let valid = !name.is_empty()
        && !name
            .chars()
            .any(|letter| letter.is_control() || FORBIDDEN.contains(&letter));
    valid.then_some(name)
}

/// Moves a recording to the Recycle Bin.
#[tauri::command(async)]
pub(crate) fn recycle_recording(
    store: State<'_, PreferenceStore>,
    path: PathBuf,
) -> Result<(), Failure> {
    check(&store, &path)?;
    shell::recycle(&path).map_err(|error| Failure::new("delete", error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_stay_inside_the_folder() {
        assert_eq!(valid_name(" Lesson 1. "), Some("Lesson 1"));
        for name in ["", "  ", "..", "a/b", "a\\b", "C:x", "what?"] {
            assert_eq!(valid_name(name), None, "name {name:?}");
        }
    }

    #[test]
    fn compressed_copies_carry_the_mark_once() {
        for name in ["Lesson", "Lesson (compressed)"] {
            assert_eq!(marked(name, "(compressed)"), "Lesson (compressed)");
        }
    }
}
