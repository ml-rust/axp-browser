//! Integration tests for `axp-browser-media`.

use axp_browser_media::{
    MediaError, TabAudioTrack, encode_rgba_to_pdf, encode_wav_pcm16, encode_y4m_frame_from_rgba,
    encode_y4m_header, mix_tab_audio_f32,
};

#[test]
fn mixes_and_encodes_audio_wav_end_to_end() -> Result<(), MediaError> {
    let tracks = [
        TabAudioTrack {
            tab_id: 1,
            gain: 0.5,
            muted: false,
            samples_f32: vec![0.4; 80],
        },
        TabAudioTrack {
            tab_id: 2,
            gain: 1.0,
            muted: true,
            samples_f32: vec![1.0; 80],
        },
    ];
    let mixed = mix_tab_audio_f32(&tracks, 80);
    let wav = encode_wav_pcm16(&mixed, 8_000, 1)?;
    assert!(wav.starts_with(b"RIFF"));
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(wav.len(), 44 + 80 * 2);
    Ok(())
}

#[test]
fn encodes_y4m_stream_and_pdf_document_end_to_end() -> Result<(), MediaError> {
    let rgba = vec![128_u8; 4 * 4 * 4];
    let mut y4m = encode_y4m_header(4, 4, 15)?;
    y4m.extend_from_slice(&encode_y4m_frame_from_rgba(4, 4, &rgba)?);
    assert!(y4m.starts_with(b"YUV4MPEG2 W4 H4 F15:1"));
    assert!(y4m.windows(6).any(|w| w == b"FRAME\n"));

    let pdf = encode_rgba_to_pdf(4, 4, &rgba, "Integration Test")?;
    assert!(pdf.starts_with(b"%PDF-1.4\n"));
    assert!(pdf.ends_with(b"%%EOF\n"));
    Ok(())
}
