//! Integration tests for `axp-browser-media`.

use axp_browser_media::{
    DEFAULT_MAX_VIDEO_QUEUE, HwDecodeCapability, MediaError, MediaPlaybackSession, Mp4BoxInspector,
    TabAudioTrack, WavDemuxer, Y4mDemuxer, encode_rgba_to_pdf, encode_wav_pcm16,
    encode_y4m_frame_from_rgba, encode_y4m_header, mix_tab_audio_f32, probe_hw_decode_capabilities,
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

#[test]
fn runs_non_blocking_media_playback_pipeline_end_to_end() -> Result<(), MediaError> {
    let wav_bytes = encode_wav_pcm16(&[0.25_f32; 960], 48_000, 1)?;
    let mut wav = WavDemuxer::from_bytes(&wav_bytes)?;

    let rgba = vec![200_u8; 4 * 2 * 4];
    let mut y4m_bytes = encode_y4m_header(4, 2, 50)?;
    y4m_bytes.extend_from_slice(&encode_y4m_frame_from_rgba(4, 2, &rgba)?);
    y4m_bytes.extend_from_slice(&encode_y4m_frame_from_rgba(4, 2, &rgba)?);
    let mut y4m = Y4mDemuxer::from_bytes(&y4m_bytes)?;

    let mut session = MediaPlaybackSession::new(DEFAULT_MAX_VIDEO_QUEUE)?;
    session.play();

    while let Some(frame) = y4m.next_frame()? {
        session.push_video_frame(frame)?;
    }
    assert_eq!(session.queued_video_frames(), 2);

    let chunk = wav.next_chunk(960)?;
    assert!(chunk.is_some());
    if let Some(audio) = chunk {
        let track = TabAudioTrack {
            tab_id: 7,
            gain: 1.0,
            muted: false,
            samples_f32: audio.samples_f32,
        };
        let mixed = session.mix_audio_frame(&[track], 960);
        assert_eq!(mixed.len(), 960);
        let clock_pts = session.clock().advance_samples(960, audio.sample_rate)?;
        assert_eq!(clock_pts, 20_000);

        let due = session.next_due_video_frame(clock_pts);
        assert_eq!(due.map(|f| f.pts_us), Some(20_000));
        assert_eq!(session.queued_video_frames(), 0);
    }

    let caps = probe_hw_decode_capabilities();
    assert!(caps.contains(&HwDecodeCapability::SoftwareFallback));

    let ftyp = [
        0, 0, 0, 16, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm', 0, 0, 0, 0,
    ];
    let inspection = Mp4BoxInspector::inspect(&ftyp)?;
    assert_eq!(inspection.major_brand, Some(*b"isom"));
    assert_eq!(inspection.box_count, 1);
    Ok(())
}
