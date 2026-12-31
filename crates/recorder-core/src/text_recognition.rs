use windows::Globalization::{Language, LanguageLayoutDirection};
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::core::HSTRING;

use crate::error::PlatformContext as _;
use crate::platform::ComThread;
use crate::{Error, Screenshot};

/// Rows read at once; Windows refuses pictures above 10 000 pixels.
const STRIP_ROWS: usize = 2_400;
/// Rows that neighbouring strips share, so no line of text is cut in half in both.
const SHARED_ROWS: usize = 160;
/// Pictures are doubled up to this width, because small letters are read much better then.
const MAX_DOUBLED_WIDTH: u32 = 4_000;

/// Lists the languages that [`read_text`] accepts, as standard codes such as `en-US`.
///
/// # Errors
///
/// Fails if Windows has no text recognition.
pub fn text_languages() -> Result<Vec<String>, Error> {
    let list = || -> windows::core::Result<_> {
        OcrEngine::AvailableRecognizerLanguages()?
            .into_iter()
            .map(|language| Ok(language.LanguageTag()?.to_string()))
            .collect()
    };
    on_worker(move || list().during("listing the languages"))
}

/// Reads the text in a picture, line by line. Nothing leaves the computer.
///
/// # Errors
///
/// Fails if Windows cannot read `language`; see [`text_languages`].
pub fn read_text(picture: &Screenshot, language: &str) -> Result<String, Error> {
    let picture = picture.clone();
    let language = HSTRING::from(language);
    on_worker(move || read(&picture, &language).during("reading the text"))
}

/// Runs `work` where waiting for Windows cannot block the caller's messages.
fn on_worker<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    std::thread::spawn(move || {
        let _com = ComThread::enter().during("reading the text")?;
        work()
    })
    .join()
    .map_err(|_| Error::WorkerLost)?
}

fn read(picture: &Screenshot, language: &HSTRING) -> windows::core::Result<String> {
    let language = Language::CreateLanguage(language)?;
    let is_right_to_left = language.LayoutDirection()? == LanguageLayoutDirection::Rtl;
    let engine = OcrEngine::TryCreateFromLanguage(&language)?;
    let scale = if picture.width() * 2 <= MAX_DOUBLED_WIDTH {
        2
    } else {
        1
    };
    let height = picture.height() as usize;
    let mut text = String::new();
    let mut top = 0;
    loop {
        let bottom = (top + STRIP_ROWS).min(height);
        let bitmap = strip(picture, top..bottom, scale)?;
        let result = engine.RecognizeAsync(&bitmap)?.join()?;
        // Each strip owns the lines whose middle lies outside the half shared with the next.
        let first = if top == 0 { 0 } else { top + SHARED_ROWS / 2 };
        let last = if bottom == height {
            height
        } else {
            bottom - SHARED_ROWS / 2
        };
        for line in result.Lines()? {
            let mut middle = 0.0;
            let mut words: Vec<String> = Vec::new();
            let mut last_edge = f32::NEG_INFINITY;
            let mut count = 0;
            for word in line.Words()? {
                let area = word.BoundingRect()?;
                middle += f64::from(area.Y + area.Height / 2.0);
                count += 1;
                let text = word.Text()?.to_string();
                let gap = (area.X - last_edge) / area.Height;
                last_edge = area.X + area.Width;
                match words.last_mut() {
                    Some(last) if is_split_number(last, &text, gap) => last.push_str(&text),
                    _ => words.push(text),
                }
            }
            let middle = middle / f64::from(count.max(1)) / scale as f64 + top as f64;
            if (first as f64..last as f64).contains(&middle) {
                if is_right_to_left {
                    order_from_right(&mut words);
                }
                text.push_str(&words.join(" "));
                text.push('\n');
            }
        }
        if bottom == height {
            break;
        }
        top = bottom - SHARED_ROWS;
    }
    text.truncate(text.trim_end().len());
    Ok(text)
}

/// Whether Windows saw a space inside a number, as it does between two thin ones.
///
/// `gap` is relative to the height of the digits: 0.41 inside numbers, 0.55 or more for a space.
fn is_split_number(before: &str, after: &str, gap: f32) -> bool {
    before.ends_with('1') && after.starts_with('1') && gap < 0.48
}

/// Puts words listed from left to right into the order they are read in Arabic or Hebrew.
fn order_from_right(words: &mut [String]) {
    words.reverse();
    // Names and numbers inside such a line still run from left to right.
    let is_from_right = |word: &String| {
        word.chars()
            .any(|letter| matches!(letter, '\u{590}'..='\u{8FF}' | '\u{FB1D}'..='\u{FEFC}'))
            || !word.chars().any(char::is_alphanumeric)
    };
    for run in words.chunk_by_mut(|a, b| is_from_right(a) == is_from_right(b)) {
        if !is_from_right(&run[0]) {
            run.reverse();
        }
    }
}

/// Copies rows of the picture, enlarged `scale` times, as shades of grey.
fn strip(
    picture: &Screenshot,
    rows: std::ops::Range<usize>,
    scale: usize,
) -> windows::core::Result<SoftwareBitmap> {
    let width = picture.width() as usize;
    let grey: Vec<u8> = picture.pixels()[rows.start * width * 3..rows.end * width * 3]
        .as_chunks::<3>()
        .0
        .iter()
        .map(|&[red, green, blue]| {
            ((u32::from(red) * 77 + u32::from(green) * 150 + u32::from(blue) * 29) >> 8) as u8
        })
        .collect();
    let (columns, lines) = (width * scale, rows.len() * scale);
    let at = |x: usize, y: usize| u32::from(grey[y.min(rows.len() - 1) * width + x.min(width - 1)]);
    let mut pixels = Vec::with_capacity(columns * lines);
    for y in 0..lines {
        for x in 0..columns {
            // Averaging neighbours keeps the edges of enlarged letters smooth.
            let (left, top) = (x / scale, y / scale);
            let (right, bottom) = (x.div_ceil(scale), y.div_ceil(scale));
            let sum = at(left, top) + at(right, top) + at(left, bottom) + at(right, bottom);
            pixels.push((sum / 4) as u8);
        }
    }
    let writer = DataWriter::new()?;
    writer.WriteBytes(&pixels)?;
    SoftwareBitmap::CreateCopyFromBuffer(
        &writer.DetachBuffer()?,
        BitmapPixelFormat::Gray8,
        i32::try_from(columns).unwrap_or(i32::MAX),
        i32::try_from(lines).unwrap_or(i32::MAX),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_narrow_gaps_between_ones_are_closed() {
        assert!(is_split_number("1", "1559", 0.41));
        assert!(!is_split_number("11", "11", 0.64));
        assert!(!is_split_number("25", "30", 0.37));
    }

    #[test]
    fn lines_from_the_right_keep_foreign_names_readable() {
        // Hebrew letters stand for any script written from the right.
        let mut words =
            ["\u{5D2}", "Visual", "Studio", "2026", "\u{5D1}", "\u{5D0}"].map(str::to_owned);
        order_from_right(&mut words);
        assert_eq!(
            words.join(" "),
            "\u{5D0} \u{5D1} Visual Studio 2026 \u{5D2}"
        );
    }
}
