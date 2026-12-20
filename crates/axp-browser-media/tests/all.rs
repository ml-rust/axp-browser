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

#[test]
fn ml_rust_media_bridges_end_to_end() -> Result<(), MediaError> {
    // containr: HLS and DASH manifest parsers + streaming fMP4/WebM PushDemuxers.
    let hls = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:6.0,\nseg0.ts\n#EXT-X-ENDLIST\n";
    let playlist = axp_browser_media::parse_hls_manifest(hls)?;
    assert!(matches!(playlist, containr::hls::Playlist::Media(_)));

    let dash = r#"<MPD type="static" mediaPresentationDuration="PT10S"><Period id="1"><AdaptationSet contentType="video"><Representation id="v1" bandwidth="500000"><BaseURL>v1.mp4</BaseURL></Representation></AdaptationSet></Period></MPD>"#;
    let mpd = axp_browser_media::parse_dash_manifest(dash)?;
    assert_eq!(mpd.periods.len(), 1);

    let ftyp = [
        0, 0, 0, 16, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm', 0, 0, 0, 0,
    ];
    let mut mp4_demux = axp_browser_media::StreamingDemuxer::new(
        axp_browser_media::StreamingDemuxFormat::FragmentedMp4,
        64 * 1024,
    )?;
    let _ = mp4_demux.push_bytes(&ftyp)?;
    let _ = mp4_demux.finish()?;

    let mut webm_demux = axp_browser_media::StreamingDemuxer::new(
        axp_browser_media::StreamingDemuxFormat::WebM,
        64 * 1024,
    )?;
    assert!(matches!(
        webm_demux.push_bytes(&[0x1A, 0x45, 0xDF, 0xA3])?,
        containr::PushStatus::NeedMoreData
    ));
    assert!(webm_demux.finish().is_err());

    // vidr: cross-OS hardware decode probes + HDR tone-mapping helper.
    let backends = axp_browser_media::probe_vidr_hw_backends();
    assert!(
        backends
            .iter()
            .any(|b| b.available && b.backend == vidr::HwDecodeBackend::Cpu)
    );
    let mapped = axp_browser_media::tone_map_hdr_scalar(
        2.0,
        vidr::ToneMapOperator::Reinhard,
        vidr::HdrParams::default(),
    );
    assert!(mapped.is_finite() && mapped > 0.0 && mapped < 1.0);

    // voxr::realtime: lock-free SPSC ring buffer + seqlock clock + zero-alloc mixer.
    let (mut producer, consumer) = axp_browser_media::create_audio_ring(128)?;
    let mut bridge = axp_browser_media::RealtimeAudioBridge::new(48_000, 1, 64, 4)?;
    let _stream_id = bridge.add_stream(consumer, 0.5)?;
    bridge.clock().set_playing(true);

    let pushed = producer.push_slice(&[0.5_f32; 64]);
    assert_eq!(pushed, 64);

    let mut out = [0.0_f32; 64];
    let mixed = bridge.mix_and_advance(&mut out);
    assert_eq!(mixed, 64);
    assert!((out[0] - 0.25).abs() < 1e-5);
    assert_eq!(bridge.clock().samples_played(), 64);
    Ok(())
}

#[test]
fn live_media_pipeline_pumps_demux_audio_and_synced_video() -> Result<(), MediaError> {
    let mut pipeline = axp_browser_media::LiveMediaPipeline::new(
        axp_browser_media::StreamingDemuxFormat::FragmentedMp4,
        128 * 1024,
        48_000,
        1,
        2_048,
        8,
    )?;
    assert_eq!(
        pipeline.ready_state(),
        axp_browser_media::MediaReadyState::HaveNothing
    );

    let ftyp = [
        0, 0, 0, 16, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm', 0, 0, 0, 0,
    ];
    let summary = pipeline.push_mse_segment(&ftyp)?;
    assert_eq!(summary.bytes_ingested, ftyp.len());
    assert!(summary.ready_state >= axp_browser_media::MediaReadyState::HaveMetadata);

    pipeline.play();
    let frame_early = axp_browser_media::VideoPlaneFrame {
        width: 2,
        height: 2,
        pts_us: 10_000,
        format: axp_browser_media::VideoPixelFormat::Yuv420p,
        color_matrix: axp_browser_media::ColorMatrix::Bt601,
        y_plane: vec![16; 4],
        u_plane: vec![128; 1],
        v_plane: vec![128; 1],
    };
    let frame_late = axp_browser_media::VideoPlaneFrame {
        pts_us: 50_000,
        ..frame_early.clone()
    };
    pipeline.push_decoded_video_frame(frame_early)?;
    pipeline.push_decoded_video_frame(frame_late)?;
    assert!(pipeline.present_synced_video_frame().is_none());

    // 960 samples at 48 kHz = 20_000 us.
    let pushed = pipeline.push_decoded_audio_pcm(&vec![0.25_f32; 960])?;
    assert_eq!(pushed, 960);
    assert_eq!(pipeline.audio_clock_pts_us(), 20_000);

    let synced = pipeline.present_synced_video_frame();
    assert_eq!(synced.map(|f| f.pts_us), Some(10_000));

    let mut out = vec![0.0_f32; 960];
    let drained = pipeline.drain_audio_to_output(&mut out);
    assert_eq!(drained, 960);
    assert!((out[0] - 0.25).abs() < 1e-5);
    assert_eq!(
        pipeline.session().clock().current_pts_us(),
        pipeline.audio_clock_pts_us()
    );
    Ok(())
}

#[test]
fn clearkey_cdm_jwk_aes128_ctr_roundtrip_and_external_boundary() -> Result<(), MediaError> {
    use axp_browser_media::CdmAdapter;

    // 16-byte key id (0x00..=0x0f) and key (0x10..=0x1f) as unpadded base64url.
    let kid: [u8; 16] = core::array::from_fn(|i| i as u8);
    let key: [u8; 16] = core::array::from_fn(|i| 0x10 + i as u8);
    let cdm_key = axp_browser_media::CdmKey::new(kid, key);
    let dbg = format!("{cdm_key:?}");
    assert!(dbg.contains("[REDACTED]"));
    assert!(!dbg.contains("16, 17, 18"));

    let license =
        r#"{"keys":[{"kty":"oct","kid":"AAECAwQFBgcICQoLDA0ODw","k":"EBESExQVFhcYGRobHB0eHw"}]}"#;
    let mut cdm = axp_browser_media::ClearKeyCdm::new();
    let session_id = cdm.create_session(b"pssh-init-data")?;
    let loaded = cdm.update_license(&session_id, license.as_bytes())?;
    assert_eq!(loaded, 1);

    let iv = [0x01u8; 16];
    let plaintext = b"AXP encrypted media sample payload 12345";
    let mut buf = plaintext.to_vec();
    axp_browser_media::aes128_ctr_apply(&key, &iv, &mut buf);
    assert_ne!(&buf[..], &plaintext[..]);

    cdm.decrypt_sample(&session_id, &kid, &iv, &mut buf)?;
    assert_eq!(&buf[..], &plaintext[..]);

    let session_dbg = format!("{:?}", cdm.session(&session_id));
    assert!(!session_dbg.contains("16, 17, 18"));
    cdm.close_session(&session_id)?;

    let missing_wv = axp_browser_media::ExternalCdmAdapter::new(
        axp_browser_media::KeySystemId::Widevine,
        "/nonexistent/path/libwidevinecdm.so",
    );
    assert!(matches!(missing_wv, Err(MediaError::Unsupported(_))));
    Ok(())
}

#[test]
fn live_media_pipeline_clearkey_and_audio_playback_pump_end_to_end() -> Result<(), MediaError> {
    use std::time::{Duration, Instant};

    use axp_browser_media::{
        CdmAdapter, ClearKeyCdm, LiveMediaPipeline, MediaReadyState, StreamingDemuxFormat,
        aes128_ctr_apply,
    };
    use voxr::realtime::{AudioOutConfig, MemoryAudioSink};

    let kid: [u8; 16] = core::array::from_fn(|i| i as u8);
    let key: [u8; 16] = core::array::from_fn(|i| 0x10 + i as u8);
    let iv = [0x02u8; 16];
    let license =
        r#"{"keys":[{"kty":"oct","kid":"AAECAwQFBgcICQoLDA0ODw","k":"EBESExQVFhcYGRobHB0eHw"}]}"#;

    let mut cdm = ClearKeyCdm::new();
    let session_id = cdm.create_session(b"init-data")?;
    assert_eq!(cdm.update_license(&session_id, license.as_bytes())?, 1);

    let mut pipeline = LiveMediaPipeline::new(
        StreamingDemuxFormat::FragmentedMp4,
        64 * 1024,
        48_000,
        2,
        1024,
        8,
    )?;
    pipeline.attach_clearkey_cdm(cdm);

    // Encrypt a minimal ftyp box with ClearKey AES-128-CTR and pump it into MSE.
    let ftyp = [
        0u8, 0, 0, 16, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm', 0, 0, 0, 0,
    ];
    let mut encrypted = ftyp.to_vec();
    aes128_ctr_apply(&key, &iv, &mut encrypted);
    let summary = pipeline.push_encrypted_mse_segment(&session_id, &kid, &iv, &encrypted)?;
    assert_eq!(summary.bytes_ingested, ftyp.len());
    assert!(summary.ready_state >= MediaReadyState::HaveMetadata);

    // Start AudioPlaybackPump backed by MemoryAudioSink and verify clock advances.
    let cfg = AudioOutConfig {
        sample_rate: 48_000,
        channels: 2,
        buffer_frames: 64,
    };
    let sink =
        MemoryAudioSink::new(cfg, 512).map_err(|err| MediaError::InvalidState(err.to_string()))?;
    let capture = sink.capture();
    pipeline.play();
    pipeline.start_audio_playback(Box::new(sink))?;
    assert!(pipeline.is_audio_playback_running());

    let pcm = vec![0.5f32; 128 * 2];
    assert_eq!(pipeline.push_decoded_audio_pcm(&pcm)?, pcm.len());

    let deadline = Instant::now() + Duration::from_secs(2);
    while pipeline.audio_clock_pts_us() == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    pipeline.stop_audio_playback();
    assert!(!pipeline.is_audio_playback_running());
    assert!(pipeline.audio_clock_pts_us() > 0);
    assert!(capture.frames_captured() >= 128);
    Ok(())
}
