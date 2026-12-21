//! Isolated audio mixing, non-blocking media playback pipeline, Y4M video encoding, and pure-Rust PDF 1.4 export.

mod audio;
mod audio_video_bridge;
mod clock;
mod demux_bridge;
mod demux_mp4;
mod demux_wav;
mod demux_y4m;
mod eme;
mod error;
mod live_pump;
mod pdf;
mod playback;
mod range_stream;
mod video;
mod video_frame;

pub use audio::{
    MAX_SAMPLE_RATE, MAX_TRACK_GAIN, MIN_SAMPLE_RATE, TabAudioTrack, encode_wav_pcm16,
    mix_tab_audio_f32,
};
pub use audio_video_bridge::{
    RealtimeAudioBridge, create_audio_ring, probe_vidr_hw_backends, tone_map_hdr_scalar,
};
pub use clock::{AudioMasterClock, MAX_PLAYBACK_RATE, MIN_PLAYBACK_RATE};
pub use demux_bridge::{
    StreamingDemuxFormat, StreamingDemuxer, parse_dash_manifest, parse_hls_manifest,
};
pub use demux_mp4::{MAX_MP4_BOXES, MAX_MP4_DEPTH, Mp4BoxInspector, Mp4Inspection, Mp4TrackInfo};
pub use demux_wav::{AudioChunk, MAX_WAV_CHUNK_FRAMES, WavDemuxer};
pub use demux_y4m::{MAX_Y4M_DIMENSION, Y4mDemuxer};
pub use eme::{
    CLEAR_KEY_SYSTEM_ID, CdmAdapter, CdmKey, CdmSession, ClearKeyCdm, ExternalCdmAdapter,
    KeySystemId, MAX_CDM_KEYS_PER_SESSION, MAX_CDM_SESSIONS, MAX_LICENSE_BYTES,
    PLAYREADY_KEY_SYSTEM_ID, WIDEVINE_KEY_SYSTEM_ID, aes128_ctr_apply, parse_clearkey_jwk_license,
};
pub use error::MediaError;
pub use live_pump::{DemuxSegmentSummary, LiveMediaPipeline, MAX_DEMUXED_PACKETS, MediaReadyState};
pub use pdf::encode_rgba_to_pdf;
pub use playback::{
    DEFAULT_MAX_VIDEO_QUEUE, HwDecodeCapability, MediaPlaybackSession, probe_hw_decode_capabilities,
};
pub use range_stream::*;
pub use video::{encode_y4m_frame_from_rgba, encode_y4m_header};
pub use video_frame::{ColorMatrix, VideoPixelFormat, VideoPlaneFrame};
