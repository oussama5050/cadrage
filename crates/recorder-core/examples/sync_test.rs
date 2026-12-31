//! Measures how far sound and picture are apart in a real recording.
//!
//! Shows a small window that flashes white once a second together with a short beep,
//! records it, and compares the two in the finished file. Usage:
//! `cargo run --release --example sync_test -- <new file.mp4> [seconds]`

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use recorder_core::{MediaInfo, Recording, RecordingSettings};
use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, GdiFlush, GetDC, ReleaseDC,
};
use windows::Win32::Media::MediaFoundation::{
    IMFSourceReader, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_AUDIO_STREAM, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_VERSION, MFAudioFormat_PCM, MFCreateAttributes,
    MFCreateMediaType, MFCreateSourceReaderFromURL, MFMediaType_Audio, MFMediaType_Video,
    MFSTARTUP_FULL, MFStartup, MFVideoFormat_RGB32,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};
use windows::core::{GUID, HSTRING, w};

const SAMPLE_RATE: usize = 48_000;
/// Window position and size in screen pixels.
const LEFT: i32 = 40;
const TOP: i32 = 40;
const SIZE: i32 = 80;
const PERIOD: Duration = Duration::from_secs(1);
const FLASH: Duration = Duration::from_millis(200);
/// Largest offset most people do not notice.
const MAX_OFFSET_MS: f64 = 60.0;
/// Quiet enough not to disturb, loud enough to detect.
const VOLUME: f32 = 0.05;

fn main() -> Result<()> {
    let mut arguments = std::env::args().skip(1);
    let output = arguments.next().context("pass the file to create")?;
    let seconds: u64 = arguments.next().map_or(Ok(10), |text| text.parse())?;

    // SAFETY: plain start-up calls; the process exits without needing the platform again.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
    }
    let stop = Arc::new(AtomicBool::new(false));
    let signal = thread::spawn({
        let stop = Arc::clone(&stop);
        move || show_signal(&stop)
    });
    thread::sleep(Duration::from_millis(500));

    let recording = Recording::start(RecordingSettings::new(output.clone().into()))?;
    thread::sleep(Duration::from_secs(seconds));
    let summary = recording.stop()?;
    stop.store(true, Ordering::Relaxed);
    signal.join().expect("the signal thread does not panic")?;

    println!("{summary:#?}\n{:#?}", MediaInfo::read(Path::new(&output))?);
    let flashes = flashes(&output)?;
    let beeps = beeps(&output)?;
    let mut offsets = Vec::new();
    for flash in &flashes {
        let nearest = beeps
            .iter()
            .min_by(|a, b| (*a - flash).abs().total_cmp(&(*b - flash).abs()));
        if let Some(beep) = nearest
            && (beep - flash).abs() < 0.4
        {
            offsets.push((beep - flash) * 1000.0);
        }
    }
    println!("{} flashes, {} beeps", flashes.len(), beeps.len());
    ensure!(!offsets.is_empty(), "no flash and beep pairs found");
    let text: Vec<String> = offsets.iter().map(|ms| format!("{ms:.0}")).collect();
    println!("sound after picture, ms: {}", text.join(" "));
    // The median ignores single beeps hidden by other sound.
    offsets.sort_by(f64::total_cmp);
    let median = offsets[offsets.len() / 2];
    println!("median: {median:.1} ms");
    ensure!(
        median.abs() < MAX_OFFSET_MS,
        "sound and picture are too far apart"
    );
    Ok(())
}

/// Flashes the window and beeps until told to stop.
fn show_signal(stop: &AtomicBool) -> Result<()> {
    // SAFETY: a predefined window class is used, so no window procedure is supplied.
    let window = unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!(""),
            WS_POPUP | WS_VISIBLE,
            LEFT,
            TOP,
            SIZE,
            SIZE,
            None,
            None,
            None,
            None,
        )?
    };
    let device = DeviceEnumerator::new()?.get_default_device(Direction::Render)?;
    let mut client = device.get_iaudioclient()?;
    let format = WaveFormat::new(32, 32, SampleType::Float, SAMPLE_RATE, 2, None);
    let mode = StreamMode::PollingShared {
        autoconvert: true,
        buffer_duration_hns: 1_000_000,
    };
    client.initialize_client(&format, Direction::Render, mode, None)?;
    let speaker = client.get_audiorenderclient()?;
    client.start_stream()?;

    let start = Instant::now();
    let mut lit = false;
    paint(window, 0);
    while !stop.load(Ordering::Relaxed) {
        let phase = Duration::from_nanos((start.elapsed().as_nanos() % PERIOD.as_nanos()) as u64);
        let light = phase < FLASH && start.elapsed() > PERIOD;
        if light && !lit {
            // Nothing is queued, so the beep starts with the next audio period.
            let mut samples: VecDeque<u8> = VecDeque::new();
            for index in 0..SAMPLE_RATE / 20 {
                let angle = index as f32 * 1_000.0 * std::f32::consts::TAU / SAMPLE_RATE as f32;
                let bytes = (angle.sin() * VOLUME).to_le_bytes();
                samples.extend(bytes);
                samples.extend(bytes);
            }
            let frames = (samples.len() / 8).min(client.get_available_space_in_frames()? as usize);
            speaker.write_to_device_from_deque(frames, &mut samples, None)?;
        }
        if light != lit {
            paint(window, if light { 0x00FF_FFFF } else { 0 });
            lit = light;
        }
        let mut message = MSG::default();
        // SAFETY: the message is only used after Windows fills it in.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
    client.stop_stream()?;
    // SAFETY: the window was created on this thread.
    unsafe { DestroyWindow(window) }?;
    Ok(())
}

fn paint(window: HWND, color: u32) {
    let area = RECT {
        left: 0,
        top: 0,
        right: SIZE,
        bottom: SIZE,
    };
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

fn open(file: &str, stream: u32, major: &GUID, format: &GUID) -> Result<IMFSourceReader> {
    let mut options = None;
    // SAFETY: plain calls with valid pointers and attribute keys.
    unsafe {
        MFCreateAttributes(&mut options, 1)?;
        let options = options.context("no attributes")?;
        options.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(file), &options)?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0.cast_unsigned(), false)?;
        reader.SetStreamSelection(stream, true)?;
        let media = MFCreateMediaType()?;
        media.SetGUID(&MF_MT_MAJOR_TYPE, major)?;
        media.SetGUID(&MF_MT_SUBTYPE, format)?;
        reader.SetCurrentMediaType(stream, None, &media)?;
        Ok(reader)
    }
}

fn for_each_buffer(
    reader: &IMFSourceReader,
    stream: u32,
    mut visit: impl FnMut(f64, &[u8]),
) -> Result<()> {
    loop {
        let (mut flags, mut at, mut sample) = (0, 0, None);
        // SAFETY: the output pointers are valid; the slice is gone before `Unlock`.
        unsafe {
            reader.ReadSample(
                stream,
                0,
                None,
                Some(&mut flags),
                Some(&mut at),
                Some(&mut sample),
            )?;
            if let Some(sample) = sample {
                let buffer = sample.ConvertToContiguousBuffer()?;
                let (mut data, mut length) = (std::ptr::null_mut(), 0);
                buffer.Lock(&mut data, None, Some(&mut length))?;
                visit(
                    at as f64 / 1e7,
                    std::slice::from_raw_parts(data, length as usize),
                );
                buffer.Unlock()?;
            }
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0.cast_unsigned() != 0 {
            return Ok(());
        }
    }
}

/// Times at which the middle of the window turns white.
fn flashes(file: &str) -> Result<Vec<f64>> {
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0.cast_unsigned();
    let reader = open(file, stream, &MFMediaType_Video, &MFVideoFormat_RGB32)?;
    // SAFETY: plain calls on live interfaces.
    let size = unsafe {
        reader
            .GetCurrentMediaType(stream)?
            .GetUINT64(&MF_MT_FRAME_SIZE)?
    };
    let stride = (size >> 32) as usize * 4;
    let (x, y) = ((LEFT + SIZE / 2) as usize, (TOP + SIZE / 2) as usize);
    let mut times = Vec::new();
    let mut previous = true;
    for_each_buffer(&reader, stream, |at, pixels| {
        let lit = pixels[y * stride + x * 4] > 128;
        if lit && !previous {
            times.push(at);
        }
        previous = lit;
    })?;
    Ok(times)
}

/// Times at which a 1 kHz tone starts after silence in that band.
fn beeps(file: &str) -> Result<Vec<f64>> {
    let stream = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0.cast_unsigned();
    let reader = open(file, stream, &MFMediaType_Audio, &MFAudioFormat_PCM)?;
    let mut left = Vec::new();
    let mut first = None;
    for_each_buffer(&reader, stream, |at, bytes| {
        first.get_or_insert(at);
        left.extend(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f64::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0),
        );
    })?;
    // 2 ms blocks hold two whole periods of the tone, so other sound mostly cancels.
    let block = SAMPLE_RATE / 500;
    let mut times = Vec::new();
    let mut quiet_blocks = 0;
    for (index, samples) in left.chunks_exact(block).enumerate() {
        let (mut sine, mut cosine) = (0.0, 0.0);
        for (offset, sample) in samples.iter().enumerate() {
            let angle = offset as f64 * 1_000.0 * std::f64::consts::TAU / SAMPLE_RATE as f64;
            sine += sample * angle.sin();
            cosine += sample * angle.cos();
        }
        let tone = f64::hypot(sine, cosine) * 2.0 / block as f64;
        if tone > f64::from(VOLUME) / 4.0 {
            if quiet_blocks > 100 {
                times.push(first.unwrap_or(0.0) + (index * block) as f64 / SAMPLE_RATE as f64);
            }
            quiet_blocks = 0;
        } else {
            quiet_blocks += 1;
        }
    }
    Ok(times)
}
