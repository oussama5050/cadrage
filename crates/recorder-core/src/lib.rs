//! Screen and audio recording engine for Windows.
//!
//! [`Recording::start`] captures a monitor, region or window plus optional system and
//! microphone audio into a fragmented MP4, which stays playable if the process dies.

mod app_window;
mod audio_capture;
mod audio_track;
mod av1_encoder;
mod codec;
mod denoiser;
mod error;
mod export;
mod graphics;
mod input_display;
mod level_meter;
mod leveler;
mod limiter;
mod main_sound;
mod media_info;
mod media_reader;
mod media_writer;
mod monitor;
mod output;
mod peaks;
mod platform;
mod processor;
mod recording;
mod screen_capture;
mod screenshot;
mod scrolling_capture;
mod settings;
mod stitcher;
mod text_recognition;
mod timeline;
mod voice;
mod wave_file;

pub use app_window::{AppWindow, app_windows};
pub use audio_capture::{AudioDevice, microphones, speakers};
pub use codec::VideoCodec;
pub use error::Error;
pub use export::{Clip, Compression, Export, ExportSettings, Pictures};
pub use graphics::graphics_card;
pub use input_display::{Clicks, InputDisplay, KeyNames, Shade};
pub use level_meter::LevelMeter;
pub use media_info::{AudioTrackInfo, MediaInfo};
pub use media_reader::{MediaFormat, PictureFormat};
pub use monitor::{Monitor, monitors};
pub use platform::KeepAwake;
pub use processor::processor;
pub use recording::{Recording, Summary};
pub use screenshot::Screenshot;
pub use scrolling_capture::{ScrollEnd, ScrollingCapture};
pub use settings::{
    Area, AudioFormat, AudioInput, AudioLayout, AudioSource, Cursor, Engine, Level, NoiseReduction,
    Quality, RecordingSettings, Target, Treatment, Voices, Volume,
};
pub use text_recognition::{read_text, text_languages};
