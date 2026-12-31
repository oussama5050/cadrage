//! Measures how many pictures of a fast animation reach the file.
//!
//! Shows a window behind all others that draws a new number, as black and white blocks,
//! at every screen refresh. Records that window and reads the numbers back. Usage:
//! `cargo run --release --example frame_test -- <new.mp4> [fps] [h264|h265|av1] [width] [height]`

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use recorder_core::{MediaInfo, Recording, RecordingSettings, Target, VideoCodec, app_windows};
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, GdiFlush, GetDC, ReleaseDC,
};
use windows::Win32::Media::MediaFoundation::{
    MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_VERSION, MFCreateAttributes, MFCreateMediaType,
    MFCreateSourceReaderFromURL, MFMediaType_Video, MFSTARTUP_FULL, MFStartup, MFVideoFormat_RGB32,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, HWND_BOTTOM, MSG, PM_REMOVE, PeekMessageW,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos, WINDOW_EX_STYLE, WS_POPUP,
};
use windows::core::{HSTRING, w};

/// First argument of the process that shows the window.
const ANIMATE: &str = "--animate";
const TITLE: &str = "Cadrage frame test";
const SECONDS: u64 = 5;
const BLOCKS: usize = 16;
/// Side of a block in pixels.
const BLOCK: i32 = 32;

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.first().is_some_and(|text| text == ANIMATE) {
        return animate(arguments[1].parse()?, arguments[2].parse()?);
    }
    let text = |index: usize, default: &str| {
        arguments
            .get(index)
            .map_or(default, String::as_str)
            .to_owned()
    };
    let output = arguments.first().context("pass the file to create")?;
    let frame_rate: u32 = text(1, "120").parse()?;
    let codec = match text(2, "h264").as_str() {
        "h264" => VideoCodec::H264,
        "h265" => VideoCodec::H265,
        "av1" => VideoCodec::Av1,
        other => bail!("unknown codec {other}"),
    };
    let (width, height) = (text(3, "1920"), text(4, "1080"));

    // SAFETY: plain start-up calls; the process exits without needing the platform again.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
    }
    // Another process, because the engine leaves the windows of its own program out.
    let mut animation = Command::new(std::env::current_exe()?)
        .args([ANIMATE, &width, &height])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    thread::sleep(Duration::from_secs(1));
    let window = app_windows()
        .into_iter()
        .find(|window| window.title() == TITLE)
        .context("the test window is not listed")?;

    let mut settings = RecordingSettings::new(output.into());
    settings.target = Target::Window(window);
    settings.frame_rate = frame_rate;
    settings.codec = codec;
    let recording = Recording::prepare(settings)?;
    recording.begin();
    thread::sleep(Duration::from_secs(SECONDS));
    let summary = recording.stop()?;
    drop(animation.stdin.take());
    let refreshes = String::from_utf8(animation.wait_with_output()?.stdout)?;

    println!("{summary:?}, {} refreshes per second", refreshes.trim());
    let info = MediaInfo::read(Path::new(output))?;
    println!(
        "{}x{}, longest gap {:?}, {} bytes",
        info.width,
        info.height,
        info.longest_frame_gap,
        std::fs::metadata(output)?.len()
    );
    let numbers = numbers(output)?;
    let repeated = numbers.windows(2).filter(|pair| pair[0] == pair[1]).count();
    let backwards = numbers.windows(2).filter(|pair| pair[0] > pair[1]).count();
    println!(
        "{} pictures read, {repeated} repeated, {backwards} out of order",
        numbers.len()
    );
    Ok(())
}

/// Draws numbers until standard input closes, then prints the refreshes per second.
fn animate(width: i32, height: i32) -> Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    thread::spawn({
        let stop = Arc::clone(&stop);
        move || {
            let _closed = std::io::stdin().read_line(&mut String::new());
            stop.store(true, Ordering::Relaxed);
        }
    });
    // SAFETY: a predefined window class is used, so no window procedure is supplied.
    let window = unsafe {
        let window = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            &HSTRING::from(TITLE),
            WS_POPUP,
            0,
            0,
            width,
            height,
            None,
            None,
            None,
            None,
        )?;
        let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        SetWindowPos(window, Some(HWND_BOTTOM), 0, 0, width, height, flags)?;
        window
    };
    fill(
        window,
        RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        },
        0x0040_3020,
    );
    let start = std::time::Instant::now();
    let mut number = 0_usize;
    while !stop.load(Ordering::Relaxed) {
        number += 1;
        for block in 0..BLOCKS {
            let left = block as i32 * BLOCK;
            let area = RECT {
                left,
                top: 0,
                right: left + BLOCK,
                bottom: BLOCK,
            };
            fill(
                window,
                area,
                if number >> block & 1 == 1 {
                    0x00FF_FFFF
                } else {
                    0
                },
            );
        }
        // Something that moves, so the encoder has work to do.
        let left = (number as i32 * 8) % width;
        for (left, color) in [(left - 8, 0x0040_3020), (left + 192, 0x0040_A0F0)] {
            fill(
                window,
                RECT {
                    left,
                    top: 100,
                    right: left + 8,
                    bottom: height - 100,
                },
                color,
            );
        }
        let mut message = MSG::default();
        // SAFETY: the message is only used after Windows fills it in.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            DwmFlush()?;
        }
    }
    // SAFETY: the window was created on this thread.
    unsafe { DestroyWindow(window) }?;
    println!("{:.0}", number as f64 / start.elapsed().as_secs_f64());
    Ok(())
}

fn fill(window: HWND, area: RECT, color: u32) {
    // SAFETY: every handle is created, used and released here.
    unsafe {
        let canvas = GetDC(Some(window));
        let brush = CreateSolidBrush(COLORREF(color));
        FillRect(canvas, &area, brush);
        let _flushed = GdiFlush();
        let _deleted = DeleteObject(brush.into());
        ReleaseDC(Some(window), canvas);
    }
}

/// Reads the number in every picture.
fn numbers(file: &str) -> Result<Vec<usize>> {
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0.cast_unsigned();
    let mut options = None;
    // SAFETY: plain calls with valid pointers and attribute keys; the pixels are only read
    // while the buffer is locked.
    unsafe {
        MFCreateAttributes(&mut options, 1)?;
        let options = options.context("no attributes")?;
        options.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(file), &options)?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0.cast_unsigned(), false)?;
        reader.SetStreamSelection(stream, true)?;
        let media = MFCreateMediaType()?;
        media.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        media.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        reader
            .SetCurrentMediaType(stream, None, &media)
            .context("no decoder")?;
        let width = (reader
            .GetCurrentMediaType(stream)?
            .GetUINT64(&MF_MT_FRAME_SIZE)?
            >> 32) as usize;
        let mut numbers = Vec::new();
        loop {
            let (mut flags, mut sample) = (0, None);
            reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))?;
            if let Some(sample) = sample {
                let buffer = sample.ConvertToContiguousBuffer()?;
                let (mut data, mut length) = (std::ptr::null_mut(), 0);
                buffer.Lock(&mut data, None, Some(&mut length))?;
                let pixels = std::slice::from_raw_parts(data, length as usize);
                let middle = BLOCK as usize / 2;
                let number = (0..BLOCKS)
                    .filter(|block| {
                        let x = block * BLOCK as usize + middle;
                        pixels[(middle * width + x) * 4] > 127
                    })
                    .map(|block| 1 << block)
                    .sum();
                numbers.push(number);
                buffer.Unlock()?;
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0.cast_unsigned() != 0 {
                return Ok(numbers);
            }
        }
    }
}
