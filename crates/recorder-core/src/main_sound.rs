use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Largest index that is read into memory; hours of video need a few megabytes.
const MAX_INDEX: u64 = 256 << 20;
/// Type of the box that holds the index of an MP4 file.
const INDEX: [u8; 4] = *b"moov";

/// Marks the last sound track of an MP4 file as the one to play.
///
/// Windows plays the last sound track, and most other players the first one that is
/// enabled. The mix therefore comes last, and the others are only offered as a choice.
pub(crate) fn mark(path: &Path) -> io::Result<()> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let (start, index) = read_index(&mut file)?;
    let flags = sound_flags(&index);
    let Some((_, others)) = flags.split_last() else {
        return Ok(());
    };
    for offset in others {
        file.seek(SeekFrom::Start(start + *offset as u64))?;
        // The lowest bit says that the track is enabled.
        file.write_all(&[index[*offset] & !1])?;
    }
    Ok(())
}

/// The content of the index and its position in the file.
fn read_index(file: &mut File) -> io::Result<(u64, Vec<u8>)> {
    let damaged = || io::Error::from(ErrorKind::InvalidData);
    let mut start = 0;
    loop {
        file.seek(SeekFrom::Start(start))?;
        let mut header = [0; 16];
        file.read_exact(&mut header[..8])?;
        let mut size = u64::from(number(&header, 0));
        let mut content = 8;
        if size == 1 {
            file.read_exact(&mut header[8..])?;
            size = u64::from(number(&header, 8)) << 32 | u64::from(number(&header, 12));
            content = 16;
        }
        if size < content {
            return Err(damaged());
        }
        if header[4..8] == INDEX {
            if size > MAX_INDEX {
                return Err(damaged());
            }
            let length = usize::try_from(size - content).map_err(|_| damaged())?;
            let mut index = vec![0; length];
            file.read_exact(&mut index)?;
            return Ok((start + content, index));
        }
        start = start.checked_add(size).ok_or_else(damaged)?;
    }
}

/// Positions in the index of the flags of every sound track, in file order.
fn sound_flags(index: &[u8]) -> Vec<usize> {
    boxes(index, 0, index.len())
        .into_iter()
        .filter(|(kind, ..)| kind == b"trak")
        .filter_map(|(_, start, end)| {
            let parts = boxes(index, start, end);
            let find = |parts: &[([u8; 4], usize, usize)], wanted: &[u8; 4]| {
                parts
                    .iter()
                    .find(|(kind, ..)| kind == wanted)
                    .map(|(_, start, end)| (*start, *end))
            };
            let (header, _) = find(&parts, b"tkhd")?;
            let (start, end) = find(&parts, b"mdia")?;
            let (handler, _) = find(&boxes(index, start, end), b"hdlr")?;
            // After the version, the flags and an unused number.
            let is_sound = index.get(handler + 8..handler + 12)? == b"soun";
            (is_sound && header + 4 <= index.len()).then_some(header + 3)
        })
        .collect()
}

/// The boxes between two positions: their type, and where their content starts and ends.
fn boxes(bytes: &[u8], mut at: usize, end: usize) -> Vec<([u8; 4], usize, usize)> {
    let mut found = Vec::new();
    while at + 8 <= end {
        let size = number(bytes, at) as usize;
        if size < 8 || at + size > end {
            break;
        }
        let kind = [bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]];
        found.push((kind, at + 8, at + size));
        at += size;
    }
    found
}

fn number(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(kind: &[u8; 4], content: &[u8]) -> Vec<u8> {
        let size = u32::try_from(content.len() + 8).expect("a small box");
        [&size.to_be_bytes(), &kind[..], content].concat()
    }

    fn track(handler: &[u8; 4]) -> Vec<u8> {
        let handler = block(b"hdlr", &[&[0; 8], &handler[..], &[0; 12]].concat());
        let header = block(b"tkhd", &[0, 0, 0, 3, 9, 9, 9, 9]);
        block(b"trak", &[header, block(b"mdia", &handler)].concat())
    }

    #[test]
    fn only_the_last_sound_stays_enabled() {
        let index = [track(b"vide"), track(b"soun"), track(b"soun")].concat();
        let file = [block(b"ftyp", b"isom"), block(b"moov", &index)].concat();
        let path = std::env::temp_dir().join(format!("cadrage-test-{}.box", std::process::id()));
        std::fs::write(&path, &file).expect("a temporary file");
        mark(&path).expect("a readable file");
        let marked = std::fs::read(&path).expect("the same file");
        std::fs::remove_file(&path).expect("the test file can be removed");
        let changed: Vec<_> = (0..file.len())
            .filter(|at| file[*at] != marked[*at])
            .collect();
        assert_eq!(changed.len(), 1);
        assert_eq!((file[changed[0]], marked[changed[0]]), (3, 2));
        assert_eq!(changed[0], 12 + 8 + track(b"vide").len() + 8 + 8 + 3);
    }

    #[test]
    fn damaged_sizes_are_refused() {
        assert!(boxes(&[0, 0, 0, 200, 1, 1, 1, 1, 0], 0, 9).is_empty());
        assert!(boxes(&[0, 0, 0, 0, 1, 1, 1, 1], 0, 8).is_empty());
    }
}
