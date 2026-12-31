use std::fs::File;
use std::io::{self, BufWriter, Seek as _, SeekFrom, Write as _};
use std::path::Path;

use crate::audio_track::{CHANNELS, SAMPLE_RATE};

const HEADER_LENGTH: u32 = 44;
const BYTES_PER_SAMPLE: u32 = 2;
const BYTES_PER_SECOND: u32 = SAMPLE_RATE * CHANNELS as u32 * BYTES_PER_SAMPLE;

/// Writes 16-bit PCM and keeps the header current, so a killed recording still plays.
#[derive(Debug)]
pub(crate) struct WaveFile {
    file: BufWriter<File>,
    length: u64,
    /// Data length in the header on disk.
    announced: u64,
}

impl WaveFile {
    pub(crate) fn create(path: &Path) -> io::Result<Self> {
        let mut wave = Self {
            file: BufWriter::new(File::create(path)?),
            length: 0,
            announced: 0,
        };
        wave.file.write_all(&header(0))?;
        Ok(wave)
    }

    pub(crate) fn write(&mut self, pcm: &[u8]) -> io::Result<()> {
        self.file.write_all(pcm)?;
        self.length += pcm.len() as u64;
        if self.length - self.announced >= u64::from(BYTES_PER_SECOND) {
            self.update_header()?;
        }
        Ok(())
    }

    pub(crate) fn finish(mut self) -> io::Result<()> {
        self.update_header()
    }

    fn update_header(&mut self) -> io::Result<()> {
        // Sound first: the header must never announce more than the file holds.
        self.file.flush()?;
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&header(self.length))?;
        self.file.seek(SeekFrom::End(0))?;
        self.announced = self.length;
        Ok(())
    }
}

fn header(length: u64) -> Vec<u8> {
    // Sizes are 32-bit; past 4 GiB (6 hours) players read to the end of the file.
    let length = u32::try_from(length).unwrap_or(u32::MAX - HEADER_LENGTH);
    let block = CHANNELS as u16 * BYTES_PER_SAMPLE as u16;
    let mut header = Vec::with_capacity(HEADER_LENGTH as usize);
    header.extend(b"RIFF");
    header.extend((length + HEADER_LENGTH - 8).to_le_bytes());
    header.extend(b"WAVEfmt ");
    header.extend(16_u32.to_le_bytes());
    header.extend(1_u16.to_le_bytes());
    header.extend((CHANNELS as u16).to_le_bytes());
    header.extend(SAMPLE_RATE.to_le_bytes());
    header.extend(BYTES_PER_SECOND.to_le_bytes());
    header.extend(block.to_le_bytes());
    header.extend((BYTES_PER_SAMPLE as u16 * 8).to_le_bytes());
    header.extend(b"data");
    header.extend(length.to_le_bytes());
    header
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_announces_the_data() {
        let header = header(1_000);
        assert_eq!(header.len(), HEADER_LENGTH as usize);
        assert_eq!(header[4..8], 1_036_u32.to_le_bytes());
        assert_eq!(header[40..], 1_000_u32.to_le_bytes());
        assert_eq!(super::header(u64::MAX)[4..8], (u32::MAX - 8).to_le_bytes());
    }
}
