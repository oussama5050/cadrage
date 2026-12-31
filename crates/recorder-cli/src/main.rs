//! Command line front end for the recording engine.

use std::io::{self, BufRead};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use recorder_core::{
    Area, AudioFormat, AudioInput, AudioLayout, Clicks, Clip, Compression, Cursor, Export,
    ExportSettings, InputDisplay, KeyNames, MediaFormat, MediaInfo, Monitor, NoiseReduction,
    Pictures, Quality, Recording, RecordingSettings, Screenshot, ScrollingCapture, Target,
    Treatment, VideoCodec, Voices, Volume, app_windows, microphones, monitors, read_text, speakers,
    text_languages,
};

#[derive(Debug, Parser)]
#[command(about = "Records the screen with sound")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List monitors, speakers and microphones.
    Devices,
    /// Record until the time is up or Enter is pressed; type p to pause or resume.
    Record {
        /// The file to create; .mp3 and .wav record only sound, anything else is MP4.
        output: PathBuf,
        /// Stop after this many seconds.
        #[arg(long)]
        seconds: Option<u64>,
        #[arg(long, default_value_t = 60)]
        fps: u32,
        #[arg(long, value_enum, default_value_t = QualityArg::Standard)]
        quality: QualityArg,
        #[arg(long, value_enum, default_value_t = CodecArg::H264)]
        codec: CodecArg,
        #[arg(long, value_enum, default_value_t = AudioArg::System)]
        audio: AudioArg,
        /// Record only this part of the main monitor: x,y,width,height in pixels.
        #[arg(long, value_parser = parse_area, conflicts_with = "window")]
        region: Option<Area>,
        /// Record the first window whose title contains this text.
        #[arg(long)]
        window: Option<String>,
        /// Show shortcuts and clicks in the video.
        #[arg(long)]
        show_input: bool,
        /// Remove everything but voices from the microphone.
        #[arg(long)]
        denoise: bool,
        /// Make all voices equally loud, and keep the originals on separate tracks.
        #[arg(long)]
        meeting: bool,
        /// Speaker to record, from `devices`.
        #[arg(long)]
        speaker: Option<String>,
        /// Microphone to record, from `devices`.
        #[arg(long)]
        microphone: Option<String>,
    },
    /// Scroll a part of the main monitor and save it as one long PNG picture.
    Scroll {
        /// The file to create.
        output: PathBuf,
        /// The part that scrolls: x,y,width,height in pixels.
        #[arg(long, value_parser = parse_area)]
        region: Area,
    },
    /// Print the text in a PNG picture.
    Read {
        picture: PathBuf,
        /// Language to read, from `devices`.
        #[arg(long, default_value = "en-US")]
        language: String,
    },
    /// Make a new file from parts of others.
    Export {
        /// The file to create.
        output: PathBuf,
        /// A part, as start,end,file with times in seconds; repeat to join parts.
        #[arg(long = "clip", value_parser = parse_clip, required = true)]
        clips: Vec<Clip>,
        #[arg(long, value_enum, default_value_t = CompressionArg::None)]
        compression: CompressionArg,
        #[arg(long, value_enum, default_value_t = CodecArg::H264)]
        codec: CodecArg,
        /// Remove everything but voices.
        #[arg(long)]
        denoise: bool,
        /// Mix the separate tracks again: `auto`, `original` or a gain such as 1.5.
        #[arg(long, value_parser = parse_volume)]
        voices: Option<Volume>,
        /// Leave out the pictures.
        #[arg(long)]
        sound: bool,
        /// Cancel after this many milliseconds, to test cancelling.
        #[arg(long, hide = true)]
        cancel_after: Option<u64>,
    },
    /// Save a picture of the main monitor as a PNG file.
    Screenshot {
        /// The file to create.
        output: PathBuf,
    },
    /// Show what a recording contains.
    Info {
        /// The file to read.
        file: PathBuf,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum QualityArg {
    Compact,
    Standard,
    High,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CodecArg {
    H264,
    H265,
    Av1,
}

impl From<CodecArg> for VideoCodec {
    fn from(codec: CodecArg) -> Self {
        match codec {
            CodecArg::H264 => Self::H264,
            CodecArg::H265 => Self::H265,
            CodecArg::Av1 => Self::Av1,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CompressionArg {
    None,
    Medium,
    Strong,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum AudioArg {
    /// No sound.
    None,
    /// What the computer plays.
    System,
    /// The microphone only.
    Microphone,
    /// Both in one track.
    Both,
    /// Both in one track, plus a separate track for each.
    Separate,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt().with_writer(io::stderr).init();
    match Cli::parse().command {
        Command::Devices => list_devices(),
        Command::Info { file } => {
            println!("{:#?}", MediaInfo::read(&file)?);
            Ok(())
        }
        Command::Export {
            output,
            clips,
            compression,
            codec,
            denoise,
            voices,
            sound,
            cancel_after,
        } => {
            println!("{:?}", MediaFormat::read(&clips[0].path)?);
            let wave = output.extension().is_some_and(|text| text == "wav");
            let started = Instant::now();
            let settings = ExportSettings {
                clips,
                output,
                sound_format: if wave {
                    AudioFormat::Wav
                } else {
                    AudioFormat::Mp3
                },
                compression: match compression {
                    CompressionArg::None => Compression::None,
                    CompressionArg::Medium => Compression::Medium,
                    CompressionArg::Strong => Compression::Strong,
                },
                codec: codec.into(),
                noise_reduction: noise_reduction(denoise),
                voices: voices.map(|volume| {
                    let treatment = Treatment {
                        noise_reduction: noise_reduction(denoise),
                        volume,
                    };
                    Voices {
                        system: treatment,
                        microphone: treatment,
                    }
                }),
                pictures: if sound {
                    Pictures::LeaveOut
                } else {
                    Pictures::Keep
                },
            };
            println!("At most about {} bytes", settings.estimated_bytes()?);
            let export = Export::start(settings)?;
            while !export.is_finished() {
                if cancel_after.is_some_and(|limit| started.elapsed().as_millis() >= limit.into()) {
                    export.cancel();
                }
                thread::sleep(Duration::from_millis(20));
            }
            export.wait().context("making the file")?;
            println!("Done in {:.1} s", started.elapsed().as_secs_f64());
            Ok(())
        }
        Command::Scroll { output, region } => {
            let monitor = monitors()
                .into_iter()
                .find(Monitor::is_primary)
                .context("no monitor is connected")?;
            let capture = ScrollingCapture::take(&monitor, region)?;
            println!("{:?}: {:?}", capture.end, capture.picture);
            std::fs::write(&output, capture.picture.to_png()).context("saving the picture")
        }
        Command::Read { picture, language } => {
            let picture = Screenshot::from_png(&std::fs::read(&picture)?)?;
            println!("{}", read_text(&picture, &language)?);
            Ok(())
        }
        Command::Screenshot { output } => {
            let picture = Screenshot::take(&Target::PrimaryMonitor, Cursor::Hidden)?;
            std::fs::write(&output, picture.to_png()).context("saving the picture")
        }
        Command::Record {
            output,
            seconds,
            fps,
            quality,
            audio,
            region,
            window,
            denoise,
            meeting,
            show_input,
            codec,
            speaker,
            microphone,
        } => {
            let mut settings = RecordingSettings::new(output);
            settings.frame_rate = fps;
            settings.codec = codec.into();
            if show_input {
                settings.input_display = InputDisplay {
                    keys: Some(KeyNames::English),
                    clicks: Clicks::Ring,
                    ..InputDisplay::default()
                };
            }
            if meeting {
                settings.audio_layout = AudioLayout::MixedAndSeparate;
            }
            let extension = settings.output.extension().and_then(|text| text.to_str());
            if let Some("mp3") = extension {
                settings.target = Target::Sound(AudioFormat::Mp3);
            } else if let Some("wav") = extension {
                settings.target = Target::Sound(AudioFormat::Wav);
            } else if let Some(area) = region {
                let monitor = monitors()
                    .into_iter()
                    .find(Monitor::is_primary)
                    .context("no main monitor")?;
                settings.target = Target::Region(monitor, area);
            } else if let Some(text) = window {
                let window = app_windows()
                    .into_iter()
                    .find(|window| window.title().contains(&text))
                    .with_context(|| format!("no window title contains {text:?}"))?;
                settings.target = Target::Window(window);
            }
            settings.quality = match quality {
                QualityArg::Compact => Quality::Compact,
                QualityArg::Standard => Quality::Standard,
                QualityArg::High => Quality::High,
            };
            let input = |device_id, clean| {
                Some(AudioInput {
                    device_id,
                    treatment: Treatment {
                        noise_reduction: noise_reduction(clean),
                        volume: if meeting {
                            Volume::Automatic
                        } else {
                            Volume::Original
                        },
                    },
                    ..AudioInput::default()
                })
            };
            (settings.system_audio, settings.microphone) = match audio {
                AudioArg::None => (None, None),
                AudioArg::System => (input(speaker, denoise && meeting), None),
                AudioArg::Microphone => (None, input(microphone, denoise)),
                AudioArg::Both | AudioArg::Separate => (
                    input(speaker, denoise && meeting),
                    input(microphone, denoise),
                ),
            };
            if matches!(audio, AudioArg::Separate) {
                settings.audio_layout = AudioLayout::MixedAndSeparate;
            }
            record(settings, seconds.map(Duration::from_secs))
        }
    }
}

fn noise_reduction(denoise: bool) -> NoiseReduction {
    if denoise {
        NoiseReduction::On
    } else {
        NoiseReduction::Off
    }
}

fn parse_clip(text: &str) -> Result<Clip, String> {
    let mut parts = text.splitn(3, ',');
    let mut next = || parts.next().ok_or("expected start,end,file");
    let (start, end, path) = (next()?, next()?, next()?);
    let time = |text: &str| {
        let seconds: f64 = text.parse().map_err(|_| "times must be numbers")?;
        Duration::try_from_secs_f64(seconds).map_err(|_| "times must be positive")
    };
    Ok(Clip {
        path: path.into(),
        start: time(start)?,
        end: time(end)?,
    })
}

fn parse_volume(text: &str) -> Result<Volume, String> {
    match text {
        "auto" => Ok(Volume::Automatic),
        "original" => Ok(Volume::Original),
        _ => text
            .parse()
            .map(Volume::Gain)
            .map_err(|_| "expected auto, original or a number".to_owned()),
    }
}

fn parse_area(text: &str) -> Result<Area, String> {
    let numbers: Result<Vec<u32>, _> = text.split(',').map(|part| part.trim().parse()).collect();
    match numbers.as_deref() {
        Ok(&[x, y, width, height]) => Ok(Area {
            x,
            y,
            width,
            height,
        }),
        _ => Err("expected x,y,width,height".to_owned()),
    }
}

fn list_devices() -> Result<()> {
    println!("Codecs: {:?}", VideoCodec::available());
    println!("Text languages: {:?}\nMonitors:", text_languages()?);
    for monitor in monitors() {
        println!(
            "  {} {}x{} at {} Hz{}",
            monitor.name(),
            monitor.width(),
            monitor.height(),
            monitor.refresh_rate(),
            if monitor.is_primary() {
                " (primary)"
            } else {
                ""
            }
        );
    }
    println!("Windows:");
    for window in app_windows() {
        println!("  {}", window.title());
    }
    for (title, devices) in [("Speakers", speakers()?), ("Microphones", microphones()?)] {
        println!("{title}:");
        for device in devices {
            println!("  {}\n    {}", device.name, device.id);
        }
    }
    Ok(())
}

fn record(settings: RecordingSettings, limit: Option<Duration>) -> Result<()> {
    let recording = Recording::start(settings).context("starting the recording")?;
    println!("Recording. Press Enter to stop, or p and Enter to pause or resume.");

    let (sender, lines) = mpsc::channel();
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });

    let started = Instant::now();
    let mut paused = false;
    while !recording.is_finished() && limit.is_none_or(|limit| started.elapsed() < limit) {
        match lines.recv_timeout(Duration::from_millis(50)) {
            Ok(line) if line.trim() == "p" => {
                paused = !paused;
                if paused {
                    recording.pause();
                } else {
                    recording.resume();
                }
                println!("{}", if paused { "Paused." } else { "Recording." });
            }
            Ok(_) => break,
            Err(RecvTimeoutError::Timeout) => {}
            // Without a keyboard, only the time limit can stop the recording.
            Err(RecvTimeoutError::Disconnected) if limit.is_some() => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    let summary = recording.stop().context("finishing the recording")?;
    println!(
        "Saved {} ({:.1} s, {} frames, {} dropped)",
        summary.path.display(),
        summary.duration.as_secs_f64(),
        summary.frames_written,
        summary.frames_dropped
    );
    Ok(())
}
