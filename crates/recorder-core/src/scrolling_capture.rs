use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
    VK_ESCAPE,
};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos, WHEEL_DELTA};

use crate::error::PlatformContext as _;
use crate::platform::ComThread;
use crate::screen_capture::ScreenCapture;
use crate::stitcher::{Step, Stitcher};
use crate::{Area, Cursor, Engine, Error, Monitor, Screenshot, Target};

const FRAME_RATE: u32 = 60;
/// The page stands still once two pictures this far apart are equal.
const STILL_TIME: Duration = Duration::from_millis(130);
/// Longest wait for that; pages with moving parts never stand still.
const MAX_SETTLE_TIME: Duration = Duration::from_millis(1_600);
/// Extra wait at the end of the page, where some pages load more.
const LOAD_TIME: Duration = Duration::from_millis(700);
/// Part of the visible page to scroll at once; the rest is needed to find the place.
const STEP: f64 = 0.55;
const MAX_NOTCHES: i32 = 12;
/// Pointer movement that means the user wants the mouse back, in pixels.
const POINTER_SLACK: i32 = 25;
/// Size limits, so that editors can still open the picture.
const MAX_ROWS: usize = 30_000;
const MAX_PIXELS: usize = 60_000_000;

/// Why a [`ScrollingCapture`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ScrollEnd {
    /// The page has nothing more to show.
    PageEnd,
    /// Nothing moved at all.
    NothingScrolled,
    /// The user pressed Esc or moved the mouse.
    Stopped,
    /// The picture became as long as allowed.
    TooLong,
    /// The page changed so much that the next part has no known place.
    Lost,
}

/// A long picture of something that scrolls.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ScrollingCapture {
    /// Everything from the starting position down.
    pub picture: Screenshot,
    /// Why it stops there.
    pub end: ScrollEnd,
}

impl ScrollingCapture {
    /// Scrolls what is inside `area` with the mouse wheel and joins the pictures.
    ///
    /// Takes over the pointer until the page ends, the user presses Esc or moves the mouse.
    ///
    /// # Errors
    ///
    /// Fails if the area does not fit the monitor or stays blank.
    pub fn take(monitor: &Monitor, area: Area) -> Result<Self, Error> {
        let monitor = monitor.clone();
        // A separate thread, because the caller's may use a different COM mode.
        thread::spawn(move || {
            let _com = ComThread::enter().during("taking a screenshot")?;
            let target = Target::Region(monitor.clone(), area);
            let screen =
                ScreenCapture::start(&target, Cursor::Hidden, FRAME_RATE, Engine::default())?;
            let center = POINT {
                x: monitor.x() + (area.x + area.width / 2).cast_signed(),
                y: monitor.y() + (area.y + area.height / 2).cast_signed(),
            };
            let pointer = Pointer::take(center).during("moving the pointer")?;
            Scroller { screen, pointer }.run()
        })
        .join()
        .map_err(|_| Error::WorkerLost)?
    }
}

struct Scroller {
    screen: ScreenCapture,
    pointer: Pointer,
}

impl Scroller {
    fn run(mut self) -> Result<ScrollingCapture, Error> {
        let (width, height) = (self.screen.width() as usize, self.screen.height() as usize);
        let mut page = Stitcher::new(self.settled_picture()?, width);
        let end = self.scroll(&mut page, width, height)?;
        let rows = u32::try_from(page.rows()).unwrap_or(u32::MAX);
        Ok(ScrollingCapture {
            picture: Screenshot::from_pixels(self.screen.width(), rows, page.into_pixels()),
            end,
        })
    }

    fn scroll(
        &mut self,
        page: &mut Stitcher,
        width: usize,
        height: usize,
    ) -> Result<ScrollEnd, Error> {
        let mut notches = 1;
        // Pixels per notch, known after the first step.
        let mut pace: Option<f64> = None;
        let mut has_moved = false;
        loop {
            if self.pointer.is_taken_back() {
                return Ok(ScrollEnd::Stopped);
            }
            if page.rows() >= MAX_ROWS || page.rows() * width >= MAX_PIXELS {
                return Ok(ScrollEnd::TooLong);
            }
            scroll_down(notches).during("scrolling")?;
            let expected = pace.map(|pace| (pace * f64::from(notches)) as usize);
            let mut step = page.add(&self.settled_picture()?, expected);
            if !matches!(step, Step::Moved(_)) {
                // The page may still be loading, or something in it was moving.
                thread::sleep(LOAD_TIME);
                if self.pointer.is_taken_back() {
                    return Ok(ScrollEnd::Stopped);
                }
                if step == Step::Same {
                    scroll_down(1).during("scrolling")?;
                }
                step = page.add(&self.settled_picture()?, None);
            }
            match step {
                Step::Moved(distance) => {
                    has_moved = true;
                    // The last step is often shorter, so only the fastest one counts.
                    let measured = distance as f64 / f64::from(notches);
                    let fastest = pace.map_or(measured, |pace| pace.max(measured));
                    pace = Some(fastest);
                    notches = ((height as f64 * STEP / fastest) as i32).clamp(1, MAX_NOTCHES);
                }
                Step::Same if has_moved => return Ok(ScrollEnd::PageEnd),
                Step::Same => return Ok(ScrollEnd::NothingScrolled),
                Step::Lost => return Ok(ScrollEnd::Lost),
            }
        }
    }

    /// Waits until the page stands still and returns its picture.
    fn settled_picture(&mut self) -> Result<Vec<u8>, Error> {
        let start = Instant::now();
        let mut last: Option<Vec<u8>> = None;
        loop {
            thread::sleep(STILL_TIME);
            if self.screen.refresh()? {
                let picture = self.screen.read_pixels()?;
                if last.as_ref() == Some(&picture) || start.elapsed() > MAX_SETTLE_TIME {
                    return Ok(picture);
                }
                last = Some(picture);
            } else if start.elapsed() > MAX_SETTLE_TIME {
                return Err(Error::NoPicture);
            }
        }
    }
}

/// Holds the pointer over the page and puts it back at the end.
struct Pointer {
    before: POINT,
    held: POINT,
}

impl Pointer {
    fn take(held: POINT) -> windows::core::Result<Self> {
        let mut before = POINT::default();
        // SAFETY: the output pointer is valid, and the rest are plain numbers. Reading the key
        // forgets an earlier press of Esc.
        unsafe {
            GetCursorPos(&mut before)?;
            SetCursorPos(held.x, held.y)?;
            let _ = GetAsyncKeyState(VK_ESCAPE.0.into());
        }
        Ok(Self { before, held })
    }

    fn was_moved(&self) -> bool {
        let mut now = POINT::default();
        // SAFETY: the output pointer is valid.
        let known = unsafe { GetCursorPos(&mut now) }.is_ok();
        known
            && ((now.x - self.held.x).abs() > POINTER_SLACK
                || (now.y - self.held.y).abs() > POINTER_SLACK)
    }

    fn is_taken_back(&self) -> bool {
        // SAFETY: takes a plain number. The lowest bit reports taps since the last call.
        let escape = unsafe { GetAsyncKeyState(VK_ESCAPE.0.into()) };
        escape != 0 || self.was_moved()
    }
}

impl Drop for Pointer {
    fn drop(&mut self) {
        if !self.was_moved() {
            // SAFETY: takes plain numbers.
            if let Err(error) = unsafe { SetCursorPos(self.before.x, self.before.y) } {
                tracing::debug!(%error, "the pointer stays where it is");
            }
        }
    }
}

fn scroll_down(notches: i32) -> windows::core::Result<()> {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                mouseData: (-notches * WHEEL_DELTA.cast_signed()).cast_unsigned(),
                dwFlags: MOUSEEVENTF_WHEEL,
                ..Default::default()
            },
        },
    };
    // SAFETY: the input is complete, and the size is that of one item.
    if unsafe { SendInput(&[input], size_of::<INPUT>() as i32) } == 1 {
        Ok(())
    } else {
        Err(windows::core::Error::from_thread())
    }
}
