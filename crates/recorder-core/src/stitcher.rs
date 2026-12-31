//! Joins pictures of a page that scrolls into one long picture.

/// Columns compared between pictures; enough to tell lines of text apart.
const SAMPLES: usize = 160;
/// Difference of brightness that still counts as equal, for smoothed letters.
const TOLERANCE: u8 = 12;
/// Part of the visible details that may differ, for videos and scroll bars.
const MAX_MISMATCH: f64 = 0.2;
/// Details needed in the shared part before a match can be trusted.
const MIN_DETAILS: usize = 40;

/// How a picture relates to the one before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// Nothing moved.
    Same,
    /// The page moved up by this many pixels, and the new part was added.
    Moved(usize),
    /// The pictures have nothing in common.
    Lost,
}

/// Brightness of a few columns of a picture.
#[derive(Debug)]
struct Sketch {
    columns: usize,
    rows: usize,
    values: Vec<u8>,
    /// Where the brightness changes from one row to the next.
    details: Vec<bool>,
}

impl Sketch {
    fn new(pixels: &[u8], width: usize) -> Self {
        let columns = SAMPLES.min(width);
        let rows = pixels.len() / (width * 3);
        let mut values = Vec::with_capacity(columns * rows);
        for row in pixels.chunks_exact(width * 3) {
            values.extend((0..columns).map(|column| {
                let start = (column * width / columns) * 3;
                let sum: u32 = row[start..start + 3]
                    .iter()
                    .map(|&part| u32::from(part))
                    .sum();
                (sum / 3) as u8
            }));
        }
        let details = (0..values.len())
            .map(|at| {
                values
                    .get(at + columns)
                    .is_some_and(|below| below.abs_diff(values[at]) > TOLERANCE)
            })
            .collect();
        Self {
            columns,
            rows,
            values,
            details,
        }
    }

    fn row(&self, row: usize) -> &[u8] {
        &self.values[row * self.columns..][..self.columns]
    }

    fn details(&self, row: usize) -> &[bool] {
        &self.details[row * self.columns..][..self.columns]
    }
}

/// A long picture that grows with every step.
#[derive(Debug)]
pub(crate) struct Stitcher {
    width: usize,
    pixels: Vec<u8>,
    last: Sketch,
    /// Row of the long picture where the last picture begins.
    position: usize,
}

impl Stitcher {
    /// Starts with the first picture, as rows of red, green and blue bytes.
    pub(crate) fn new(pixels: Vec<u8>, width: usize) -> Self {
        Self {
            width,
            last: Sketch::new(&pixels, width),
            pixels,
            position: 0,
        }
    }

    pub(crate) fn rows(&self) -> usize {
        self.pixels.len() / (self.width * 3)
    }

    pub(crate) fn into_pixels(self) -> Vec<u8> {
        self.pixels
    }

    /// Adds the next picture, which must have the same size as the first.
    ///
    /// `expected` is the likely distance; it decides between equally good matches.
    pub(crate) fn add(&mut self, pixels: &[u8], expected: Option<usize>) -> Step {
        let next = Sketch::new(pixels, self.width);
        let rows = next.rows;
        // Menus beside the page stand still, so only columns that changed say how far it moved.
        let moving: Vec<usize> = (0..next.columns)
            .filter(|&column| {
                (0..rows).any(|row| differs(self.last.row(row)[column], next.row(row)[column]))
            })
            .collect();
        let is_still = |row: &usize| {
            let (old, new) = (self.last.row(*row), next.row(*row));
            let changed = moving.iter().filter(|&&c| differs(old[c], new[c])).count();
            changed * 50 <= moving.len()
        };
        // Bars that stay at the edges. Too large a guess is harmless: those rows are equal in
        // both pictures and are taken from the new one.
        let top = (0..rows).take_while(is_still).count();
        if top == rows {
            return Step::Same;
        }
        let bottom = rows - (0..rows).rev().take_while(is_still).count();
        let Some(distance) = self.distance(&next, &moving, top..bottom, expected) else {
            return Step::Lost;
        };
        let stride = self.width * 3;
        self.pixels.truncate((self.position + bottom) * stride);
        self.pixels
            .extend_from_slice(&pixels[(bottom - distance) * stride..]);
        self.position += distance;
        self.last = next;
        Step::Moved(distance)
    }

    /// Finds how far the rows in `part` moved up.
    fn distance(
        &self,
        next: &Sketch,
        moving: &[usize],
        part: std::ops::Range<usize>,
        expected: Option<usize>,
    ) -> Option<usize> {
        let mismatch = |distance: usize| {
            let (mut details, mut wrong) = (0_usize, 0_usize);
            for row in part.start..part.end - distance {
                let (old, new) = (self.last.row(row + distance), next.row(row));
                let (old_details, new_details) =
                    (self.last.details(row + distance), next.details(row));
                for &column in moving {
                    if old_details[column] || new_details[column] {
                        details += 1;
                        wrong += usize::from(differs(old[column], new[column]));
                    }
                }
            }
            (details >= MIN_DETAILS).then(|| wrong as f64 / details as f64)
        };
        let far = |distance: usize| expected.map_or(0, |expected| expected.abs_diff(distance));
        (1..part.len())
            .filter_map(|distance| Some((distance, mismatch(distance)?)))
            .filter(|(_, mismatch)| *mismatch <= MAX_MISMATCH)
            .min_by(|(a, x), (b, y)| {
                // Repeating patterns match at several distances.
                if (x - y).abs() < 0.01 {
                    far(*a).cmp(&far(*b))
                } else {
                    x.total_cmp(y)
                }
            })
            .map(|(distance, _)| distance)
    }
}

fn differs(a: u8, b: u8) -> bool {
    a.abs_diff(b) > TOLERANCE
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: usize = 320;
    const VIEW: usize = 240;

    /// A page with lines of irregular marks, like text.
    fn page(rows: usize) -> Vec<u8> {
        let mut seed = 7_u32;
        let mut pixels = vec![255; rows * WIDTH * 3];
        for line in 0..rows / 16 {
            for mark in 0..WIDTH / 8 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                if seed >> 30 == 0 {
                    continue;
                }
                for row in 0..4 + (seed >> 20) as usize % 7 {
                    let start = ((line * 16 + 3 + row) * WIDTH + mark * 8) * 3;
                    pixels[start..start + 15].fill(20);
                }
            }
        }
        pixels
    }

    fn view(page: &[u8], top: usize) -> Vec<u8> {
        page[top * WIDTH * 3..][..VIEW * WIDTH * 3].to_vec()
    }

    fn fill(
        picture: &mut [u8],
        rows: std::ops::Range<usize>,
        columns: std::ops::Range<usize>,
        value: u8,
    ) {
        for row in rows {
            picture[(row * WIDTH + columns.start) * 3..(row * WIDTH + columns.end) * 3].fill(value);
        }
    }

    #[test]
    fn joins_a_page_exactly() {
        let page = page(800);
        let mut long = Stitcher::new(view(&page, 0), WIDTH);
        for (top, distance) in [(100, 100), (217, 117), (390, 173), (560, 170)] {
            assert_eq!(long.add(&view(&page, top), None), Step::Moved(distance));
        }
        assert_eq!(long.add(&view(&page, 560), None), Step::Same);
        assert_eq!(long.rows(), 800);
        assert!(long.into_pixels() == page, "every pixel is the same");
    }

    #[test]
    fn fixed_bars_appear_once() {
        let page = page(700);
        let framed = |top: usize| {
            let mut picture = view(&page, top);
            fill(&mut picture, 0..30, 0..WIDTH, 60);
            fill(&mut picture, 10..14, 20..90, 250);
            fill(&mut picture, VIEW - 24..VIEW, 0..WIDTH, 90);
            // A menu beside the page, and a scroll bar.
            fill(&mut picture, 30..VIEW - 24, 0..60, 200);
            fill(&mut picture, 50..58, 10..50, 10);
            fill(
                &mut picture,
                30 + top / 5..60 + top / 5,
                WIDTH - 6..WIDTH,
                120,
            );
            picture
        };
        let mut long = Stitcher::new(framed(0), WIDTH);
        for top in [90, 200, 310, 460] {
            assert!(matches!(long.add(&framed(top), None), Step::Moved(_)));
        }
        assert_eq!(long.rows(), 700);
        let pixels = long.into_pixels();
        let part = |pixels: &[u8], row: usize| pixels[(row * WIDTH + 80) * 3..][..200 * 3].to_vec();
        for row in 30..700 - 24 {
            assert!(part(&pixels, row) == part(&page, row), "row {row} is wrong");
        }
        assert_eq!(part(&pixels, 699)[0], 90, "the bottom bar is at the end");
    }

    #[test]
    fn unrelated_pictures_are_not_joined() {
        let long_page = page(4_000);
        let mut long = Stitcher::new(view(&long_page, 0), WIDTH);
        assert_eq!(long.add(&view(&long_page, 3_001), None), Step::Lost);
        assert_eq!(long.rows(), VIEW, "nothing was added");
    }
}
