//! Isolated audio mixing, Y4M video encoding, and pure-Rust PDF 1.4 export.

mod audio;
mod error;
mod pdf;
mod video;

pub use audio::{
    MAX_SAMPLE_RATE, MAX_TRACK_GAIN, MIN_SAMPLE_RATE, TabAudioTrack, encode_wav_pcm16,
    mix_tab_audio_f32,
};
pub use error::MediaError;
pub use pdf::encode_rgba_to_pdf;
pub use video::{encode_y4m_frame_from_rgba, encode_y4m_header};
