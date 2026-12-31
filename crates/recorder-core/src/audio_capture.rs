use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use wasapi::{
    AudioCaptureClient, AudioClient, Device, DeviceEnumerator, Direction, SampleType, StreamMode,
    WasapiError, WaveFormat,
};

use crate::audio_track::{CHANNELS, SAMPLE_RATE};
use crate::error::PlatformContext;
use crate::platform::{self, CapturePriority, ComThread};
use crate::timeline::HostTime;
use crate::{AudioInput, AudioSource, Error};

/// How often to collect sound; Windows delivers it in 10 ms packets.
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Sound Windows holds for us if this thread is delayed, in 100 ns units (500 ms).
const DEVICE_BUFFER: i64 = 5_000_000;
/// How often to check whether the default device changed, and to retry lost ones.
const DEVICE_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// Timestamps this far ahead of the clock, in ticks (40 ms), include playback delay.
/// Wired devices stay below 20 ms; Bluetooth headphones reach hundreds.
const PLAYBACK_DELAY_THRESHOLD: i64 = 400_000;

/// A speaker or microphone that can be recorded.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AudioDevice {
    /// Identifier for [`AudioInput::device_id`].
    pub id: String,
    /// Name shown by Windows.
    pub name: String,
}

/// Lists the devices whose playback can be recorded as system audio.
///
/// # Errors
///
/// Fails if Windows cannot list audio devices.
pub fn speakers() -> Result<Vec<AudioDevice>, Error> {
    list_devices(AudioSource::System)
}

/// Lists the connected microphones.
///
/// # Errors
///
/// Fails if Windows cannot list audio devices.
pub fn microphones() -> Result<Vec<AudioDevice>, Error> {
    list_devices(AudioSource::Microphone)
}

fn list_devices(source: AudioSource) -> Result<Vec<AudioDevice>, Error> {
    let list = move || -> Result<Vec<AudioDevice>, Error> {
        let _com = ComThread::enter().during("listing audio devices")?;
        read_devices(source).map_err(|error| open_error(source, error))
    };
    // A separate thread, because the caller's may use a different COM mode.
    thread::spawn(list).join().map_err(|_| Error::WorkerLost)?
}

fn read_devices(source: AudioSource) -> Result<Vec<AudioDevice>, WasapiError> {
    let devices = DeviceEnumerator::new()?.get_device_collection(direction(source))?;
    (0..devices.get_nbr_devices()?)
        .map(|index| {
            let device = devices.get_device_at_index(index)?;
            Ok(AudioDevice {
                id: device.get_id()?,
                name: device.get_friendlyname()?,
            })
        })
        .collect()
}

/// Sound from one input, with the time its first frame was heard.
#[derive(Debug)]
pub(crate) struct AudioPacket {
    pub(crate) source: AudioSource,
    pub(crate) captured_at: HostTime,
    pub(crate) samples: Vec<f32>,
}

/// A running audio input; dropping it stops the capture.
#[derive(Debug)]
pub(crate) struct AudioCapture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AudioCapture {
    /// Starts capturing and waits until the device is open.
    pub(crate) fn start(
        source: AudioSource,
        input: &AudioInput,
        packets: Sender<AudioPacket>,
    ) -> Result<Self, Error> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready, opened) = mpsc::channel();
        let thread = thread::Builder::new()
            .name(format!("{source} audio"))
            .spawn({
                let stop = Arc::clone(&stop);
                let device_id = input.device_id.clone();
                move || {
                    let opened = ComThread::enter().during("starting COM").and_then(|com| {
                        let stream = Stream::open(source, device_id.as_deref())
                            .map_err(|error| open_error(source, error))?;
                        Ok((com, stream))
                    });
                    // `_com` is declared first so that it outlives the stream.
                    let (_com, stream) = match opened {
                        Ok(opened) => opened,
                        Err(error) => {
                            // The receiver only disappears if the caller is gone too.
                            let _ = ready.send(Err(error));
                            return;
                        }
                    };
                    let _priority = CapturePriority::request();
                    let _ = ready.send(Ok(()));
                    capture(source, device_id.as_deref(), stream, &packets, &stop);
                }
            })
            .map_err(|error| Error::OpenAudio {
                input: source,
                source: error.into(),
            })?;
        let capture = Self {
            stop,
            thread: Some(thread),
        };
        opened.recv().map_err(|_| Error::WorkerLost)??;
        Ok(capture)
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("an audio thread panicked");
        }
    }
}

fn open_error(input: AudioSource, error: WasapiError) -> Error {
    Error::OpenAudio {
        input,
        source: error.to_string().into(),
    }
}

fn direction(source: AudioSource) -> Direction {
    match source {
        AudioSource::System => Direction::Render,
        AudioSource::Microphone => Direction::Capture,
    }
}

fn find_device(source: AudioSource, id: Option<&str>) -> Result<Device, WasapiError> {
    let devices = DeviceEnumerator::new()?;
    match id {
        Some(id) => devices.get_device(id),
        None => devices.get_default_device(direction(source)),
    }
}

/// Reads until stopped, reopening the input when its device changes or disappears.
fn capture(
    source: AudioSource,
    device_id: Option<&str>,
    first: Stream,
    packets: &Sender<AudioPacket>,
    stop: &AtomicBool,
) {
    let mut stream = Some(first);
    let mut checked = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        thread::sleep(POLL_INTERVAL);
        if let Some(open) = &mut stream
            && let Err(error) = open.read(source, packets)
        {
            tracing::warn!(%source, %error, "audio device lost; recording silence");
            stream = None;
        }
        if checked.elapsed() < DEVICE_CHECK_INTERVAL {
            continue;
        }
        checked = Instant::now();
        let current = stream.as_ref().map(|open| open.device_id.as_str());
        if current.is_some() && device_id.is_some() {
            continue;
        }
        let wanted = find_device(source, device_id).and_then(|device| device.get_id());
        if let Ok(wanted) = wanted
            && current != Some(&wanted)
        {
            match Stream::open(source, Some(&wanted)) {
                Ok(reopened) => stream = Some(reopened),
                Err(error) => tracing::debug!(%source, %error, "audio device not ready"),
            }
        }
    }
}

/// Removes the playback delay of wireless speakers from timestamps.
///
/// Windows stamps recorded playback with the moment the speaker will play it, but
/// programs draw the matching picture when they send the sound.
#[derive(Debug, Default)]
struct PlaybackDelay {
    longest_lead: i64,
}

impl PlaybackDelay {
    fn correct(&mut self, stamped: HostTime, now: HostTime) -> HostTime {
        // Packets can be read late but never early, so the longest lead is the real one.
        self.longest_lead = self.longest_lead.max(stamped.0 - now.0);
        if self.longest_lead > PLAYBACK_DELAY_THRESHOLD {
            HostTime(stamped.0 - self.longest_lead)
        } else {
            stamped
        }
    }
}

struct Stream {
    device_id: String,
    client: AudioClient,
    reader: AudioCaptureClient,
    bytes: VecDeque<u8>,
    delay: PlaybackDelay,
}

impl Stream {
    fn open(source: AudioSource, id: Option<&str>) -> Result<Self, WasapiError> {
        let device = find_device(source, id)?;
        let mut client = device.get_iaudioclient()?;
        let bits = 8 * size_of::<f32>();
        let format = WaveFormat::new(
            bits,
            bits,
            SampleType::Float,
            SAMPLE_RATE as usize,
            CHANNELS,
            None,
        );
        let mode = StreamMode::PollingShared {
            autoconvert: true,
            buffer_duration_hns: DEVICE_BUFFER,
        };
        // Capturing from a playback device records what it plays.
        client.initialize_client(&format, Direction::Capture, mode, None)?;
        let reader = client.get_audiocaptureclient()?;
        client.start_stream()?;
        Ok(Self {
            device_id: device.get_id()?,
            client,
            reader,
            bytes: VecDeque::new(),
            delay: PlaybackDelay::default(),
        })
    }

    fn read(
        &mut self,
        source: AudioSource,
        packets: &Sender<AudioPacket>,
    ) -> Result<(), WasapiError> {
        while self.reader.get_next_packet_size()?.unwrap_or(0) > 0 {
            let info = self.reader.read_from_device_to_deque(&mut self.bytes)?;
            let samples: Vec<f32> = self
                .bytes
                .make_contiguous()
                .as_chunks()
                .0
                .iter()
                .map(|bytes| f32::from_le_bytes(*bytes))
                .collect();
            self.bytes.clear();
            let now = platform::now();
            let captured_at = match i64::try_from(info.timestamp) {
                Ok(stamped) if !info.flags.timestamp_error => {
                    self.delay.correct(HostTime(stamped), now)
                }
                _ => now,
            };
            let packet = AudioPacket {
                source,
                captured_at,
                samples,
            };
            // The recording stops listening just before it stops this thread.
            if packets.send(packet).is_err() {
                break;
            }
        }
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Err(error) = self.client.stop_stream() {
            tracing::debug!(%error, "audio stream was already stopped");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MILLISECOND: i64 = 10_000;

    fn corrected(leads: &[i64]) -> Vec<i64> {
        let mut delay = PlaybackDelay::default();
        let correct = |(packet, lead): (usize, &i64)| {
            let sent = packet as i64 * 10 * MILLISECOND;
            let stamped = HostTime(sent + leads[0] * MILLISECOND);
            let now = HostTime(stamped.0 - lead * MILLISECOND);
            (delay.correct(stamped, now).0 - sent) / MILLISECOND
        };
        leads.iter().enumerate().map(correct).collect()
    }

    #[test]
    fn wireless_playback_delay_is_removed_even_when_read_late() {
        assert_eq!(corrected(&[245, 240, 200, 245]), [0, 0, 0, 0]);
    }

    #[test]
    fn wired_timestamps_are_kept() {
        assert_eq!(corrected(&[9, 2, -30]), [9, 9, 9]);
    }
}
