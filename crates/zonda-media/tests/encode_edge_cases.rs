use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::init_project_in_dir;
use zonda_media::{
    ColorRange, ColorSpace, ExportJobState, MAX_MP4_EXPORT_FRAMES, MediaError, Mp4EncodeConfig,
    VideoDecoderSession, VideoFrame, decode_frame_at, open_h264_mp4_encoder_in_dir,
    open_project_h264_mp4_encoder, probe_video,
};
use zonda_time::{FrameRate, Ticks};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-media sits two levels below repo root")
        .to_path_buf()
}

fn fixture_bt709_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_bt709_quads.mp4")
}

fn make_gradient_rgba(width: u32, height: u32, frame_idx: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity((width as usize) * (height as usize) * 4);
    let offset = ((frame_idx * 13) % 200) as u8;
    for y in 0..height {
        for x in 0..width {
            let r = ((x * 2) as u8).wrapping_add(offset);
            let g = ((y * 2) as u8).wrapping_add(offset / 2);
            let b = 200u8.saturating_sub(offset / 2);
            out.extend_from_slice(&[r, g, b, 255]);
        }
    }
    out
}

#[test]
fn mp4_encoder_supports_24fps_60fps_and_ntsc_23976_exact_cadences() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("fps-proj"), "FPS Test", "2026-12-15T10:00:00Z")
            .expect("init");

    let cases = [
        ("fps24.mp4", FrameRate::FPS_24, 24u64),
        ("fps60.mp4", FrameRate::FPS_60, 30u64),
        (
            "fps23976.mp4",
            FrameRate::new(24_000, 1_001).expect("23.976fps"),
            24u64,
        ),
    ];

    for (name, fps, total_frames) in cases {
        let cfg = Mp4EncodeConfig::new(96, 64, fps, total_frames);
        let mut enc = open_project_h264_mp4_encoder(&project_dir, name, cfg, None)
            .expect("open encoder");
        for idx in 0..total_frames {
            let frame = make_gradient_rgba(96, 64, idx);
            enc.encode_rgba_frame(&frame, idx).expect("encode frame");
        }
        let report = enc.finish().expect("finish");
        let probe = probe_video(&report.output_path).expect("probe");
        assert_eq!(probe.width, 96);
        assert_eq!(probe.height, 64);
        assert_eq!(probe.codec_name, "h264");
        assert_eq!(probe.frame_count, total_frames);

        let expected_dur = fps.frame_to_ticks(total_frames as i64).expect("expected dur");
        let frame_tick = fps.ticks_per_frame().expect("ticks per frame").as_i64();
        assert!(
            (probe.duration.as_i64() - expected_dur.as_i64()).abs() <= frame_tick,
            "{name}: duration {} vs expected {} exceeded 1 frame tick {}",
            probe.duration.as_i64(),
            expected_dur.as_i64(),
            frame_tick
        );
    }
}

#[test]
fn mp4_encoder_rejects_out_of_order_frames_zero_frame_finish_and_supports_explicit_out_dir() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("order-proj"), "Order", "2026-12-15T10:00:00Z")
            .expect("init");
    let cfg = Mp4EncodeConfig::new(64, 64, FrameRate::FPS_30, 3);

    // 1. Out-of-order frame index fails cleanly and transitions progress to Failed.
    let mut enc =
        open_project_h264_mp4_encoder(&project_dir, "out-of-order.mp4", cfg, None).expect("open");
    let frame = make_gradient_rgba(64, 64, 0);
    let err = enc
        .encode_rgba_frame(&frame, 2)
        .expect_err("out of order must fail");
    assert!(matches!(err, MediaError::EncodeFailed { .. }));
    assert_eq!(enc.progress().state, ExportJobState::Failed);
    drop(enc);

    // 2. Finishing without encoding any frame fails cleanly.
    let enc_empty =
        open_project_h264_mp4_encoder(&project_dir, "empty.mp4", cfg, None).expect("open");
    assert!(matches!(
        enc_empty.finish(),
        Err(MediaError::EncodeFailed { .. })
    ));

    // 3. Explicit validated output_dir works and rejects traversal.
    let custom_dir = tmp.path().join("custom-exports");
    let bad_dir = tmp.path().join("sub").join("..").join("escape");
    assert!(open_h264_mp4_encoder_in_dir(&bad_dir, "bad.mp4", cfg, None).is_err());

    let mut enc_dir =
        open_h264_mp4_encoder_in_dir(&custom_dir, "nested/clip.mp4", cfg, None).expect("open dir");
    for idx in 0..3 {
        enc_dir
            .encode_rgba_frame(&make_gradient_rgba(64, 64, idx), idx)
            .expect("encode");
    }
    let report = enc_dir.finish().expect("finish in dir");
    assert_eq!(
        report.output_path,
        fs::canonicalize(&custom_dir)
            .expect("canonical")
            .join("nested")
            .join("clip.mp4")
    );
    assert!(report.output_path.is_file());
}

#[test]
fn video_decoder_session_streams_sequentially_buffers_overshoot_and_seeks_only_on_backward_or_large_jumps()
{
    let mp4 = fixture_bt709_mp4();
    let mut session = VideoDecoderSession::open(&mp4).expect("open session");
    assert_eq!(session.probe().codec_name, "h264");
    assert_eq!(session.probe().frame_count, 30);

    assert!(session.decode_at(Ticks::new(-1)).is_err());

    // 1. Sequential 30-frame forward decode must perform ZERO seeks and decode each frame once.
    for frame_idx in 0..30_i64 {
        let t = FrameRate::FPS_30.frame_to_ticks(frame_idx).expect("tick");
        let from_session = session.decode_at(t).expect("session sequential decode");
        if matches!(frame_idx, 0 | 15 | 25 | 29) {
            let from_one_shot = decode_frame_at(&mp4, t).expect("one-shot decode");
            assert_eq!(from_session.pts, from_one_shot.pts);
            assert_eq!(from_session.y_plane, from_one_shot.y_plane);
            assert_eq!(from_session.u_plane, from_one_shot.u_plane);
            assert_eq!(from_session.v_plane, from_one_shot.v_plane);
        }
    }
    assert_eq!(
        session.seek_count(),
        0,
        "sequential forward decode must not seek or flush between consecutive frames"
    );
    assert_eq!(
        session.decoded_frame_count(),
        30,
        "sequential 30-frame decode must decode each frame exactly once"
    );

    // 2. Repeated request at or past EOF hits cache with zero extra decodes or seeks.
    let past_eof = Ticks::from_seconds(2).expect("2s");
    let held = session.decode_at(past_eof).expect("hold last frame at EOF");
    assert_eq!(
        held.pts,
        FrameRate::FPS_30.frame_to_ticks(29).expect("frame 29")
    );
    assert_eq!(session.seek_count(), 0);
    assert_eq!(session.decoded_frame_count(), 30);

    // 3. Backward jump seeks once and still matches one-shot decode pixel-for-pixel.
    let t_f5 = FrameRate::FPS_30.frame_to_ticks(5).expect("f5");
    let back = session.decode_at(t_f5).expect("backward seek");
    let one_shot_f5 = decode_frame_at(&mp4, t_f5).expect("one-shot f5");
    assert_eq!(back.pts, one_shot_f5.pts);
    assert_eq!(back.y_plane, one_shot_f5.y_plane);
    assert_eq!(session.seek_count(), 1);

    // 4. Overshoot buffering: requesting mid-frame timestamps (between frame 0 and 1, then exact
    //    frame 1, then between frame 1 and 2, then exact frame 2) must hold the overshoot frame
    //    and reuse it with zero extra decodes or seeks.
    let mut sub_session = VideoDecoderSession::open(&mp4).expect("open sub-frame session");
    let step = FrameRate::FPS_30
        .ticks_per_frame()
        .expect("step")
        .as_i64();
    let mid_0 = sub_session
        .decode_at(Ticks::new(step / 2))
        .expect("mid 0..1");
    assert_eq!(mid_0.pts, Ticks::ZERO);
    // Decoded frame 0 + overshot frame 1 (buffered).
    assert_eq!(sub_session.decoded_frame_count(), 2);
    assert_eq!(sub_session.seek_count(), 0);

    // Requesting frame 1 must return the buffered overshoot frame with ZERO extra decodes.
    let exact_1 = sub_session
        .decode_at(Ticks::new(step))
        .expect("exact frame 1 from buffer");
    assert_eq!(exact_1.pts, Ticks::new(step));
    assert_eq!(sub_session.decoded_frame_count(), 2);
    assert_eq!(sub_session.seek_count(), 0);

    // Requesting 1.5 * step decodes only frame 2 (buffered as overshoot), returning frame 1.
    let mid_1 = sub_session
        .decode_at(Ticks::new(step + step / 2))
        .expect("mid 1..2");
    assert_eq!(mid_1.pts, Ticks::new(step));
    assert_eq!(sub_session.decoded_frame_count(), 3);

    // Requesting exact frame 2 reuses buffered frame 2 with zero extra decodes.
    let exact_2 = sub_session
        .decode_at(Ticks::new(step * 2))
        .expect("exact frame 2 from buffer");
    assert_eq!(exact_2.pts, Ticks::new(step * 2));
    assert_eq!(sub_session.decoded_frame_count(), 3);
    assert_eq!(sub_session.seek_count(), 0);

    // 5. Large forward jump (> 5s forward window) on a 7-second MP4 triggers a seek instead of
    //    linearly decoding 200+ intermediate frames.
    let tmp = TempDir::new().expect("tempdir");
    let (proj, _) =
        init_project_in_dir(&tmp.path().join("long-clip"), "Long Clip", "2026-12-15T10:00:00Z")
            .expect("init");
    let long_cfg = Mp4EncodeConfig::new(64, 64, FrameRate::FPS_30, 210);
    let mut enc =
        open_project_h264_mp4_encoder(&proj, "long-7s.mp4", long_cfg, None).expect("open enc");
    for idx in 0..210_u64 {
        enc.encode_rgba_frame(&make_gradient_rgba(64, 64, idx), idx)
            .expect("encode");
    }
    let report = enc.finish().expect("finish 7s clip");

    let mut long_session = VideoDecoderSession::open(&report.output_path).expect("open 7s");
    let f0 = long_session.decode_at(Ticks::ZERO).expect("f0");
    assert_eq!(f0.pts, Ticks::ZERO);
    assert_eq!(long_session.seek_count(), 0);

    // Jump straight to 6.5s (frame 195 > 5s forward window) -> seeks directly instead of decoding 195 frames.
    let t_6_5s = FrameRate::FPS_30.frame_to_ticks(195).expect("f195");
    let f195 = long_session.decode_at(t_6_5s).expect("jump to 6.5s");
    let one_shot_195 = decode_frame_at(&report.output_path, t_6_5s).expect("one-shot 195");
    assert_eq!(f195.pts, one_shot_195.pts);
    assert_eq!(f195.y_plane, one_shot_195.y_plane);
    assert_eq!(long_session.seek_count(), 1);
    assert!(
        long_session.decoded_frame_count() < 100,
        "large forward jump should seek rather than decoding all 195 intermediate frames (decoded {})",
        long_session.decoded_frame_count()
    );
}

#[test]
fn video_frame_to_rgba8_handles_bt601_full_range_and_rejects_malformed_planes() {
    let mut frame = VideoFrame::empty();
    frame.width = 4;
    frame.height = 4;
    frame.y_stride = 4;
    frame.uv_stride = 2;
    frame.y_plane = vec![128u8; 16];
    frame.u_plane = vec![128u8; 4];
    frame.v_plane = vec![128u8; 4];
    frame.color_space = ColorSpace::Bt601;
    frame.color_range = ColorRange::Full;

    let rgba = frame.to_rgba8().expect("valid bt601 full frame");
    assert_eq!(rgba.len(), 4 * 4 * 4);
    // Neutral mid-gray (128, 128, 128, 255).
    assert_eq!(&rgba[0..4], &[128, 128, 128, 255]);

    // Truncated Y plane must fail with structured error (no panic).
    frame.y_plane.truncate(4);
    assert!(frame.to_rgba8().is_err());

    // Zero dimensions must fail with InvalidDimensions.
    let empty = VideoFrame::empty();
    assert!(matches!(
        empty.to_rgba8(),
        Err(MediaError::InvalidDimensions {
            width: 0,
            height: 0
        })
    ));
}

#[test]
fn mp4_encoder_enforces_frame_limit_bounds_overflow_and_directory_target_rejection() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("bounds-proj"), "Bounds", "2026-12-15T10:00:00Z")
            .expect("init");

    // 1. Exceeding MAX_MP4_EXPORT_FRAMES is rejected before creating exports/.
    let huge_cfg = Mp4EncodeConfig::new(64, 64, FrameRate::FPS_30, MAX_MP4_EXPORT_FRAMES + 1);
    assert!(matches!(
        open_project_h264_mp4_encoder(&project_dir, "huge.mp4", huge_cfg, None),
        Err(MediaError::EncodeFailed { .. })
    ));
    assert!(!project_dir.join("exports").exists());

    // 2. Encoding past total_frames fails cleanly and marks ExportJobState::Failed.
    let two_frame_cfg = Mp4EncodeConfig::new(64, 64, FrameRate::FPS_30, 2);
    let mut enc = open_project_h264_mp4_encoder(&project_dir, "overflow.mp4", two_frame_cfg, None)
        .expect("open 2-frame encoder");
    let frame = make_gradient_rgba(64, 64, 0);
    enc.encode_rgba_frame(&frame, 0).expect("f0");
    enc.encode_rgba_frame(&frame, 1).expect("f1");
    let over_err = enc
        .encode_rgba_frame(&frame, 2)
        .expect_err("frame_index >= total_frames must fail");
    assert!(matches!(over_err, MediaError::EncodeFailed { .. }));
    assert_eq!(enc.progress().state, ExportJobState::Failed);
    drop(enc);
    assert!(!project_dir.join("exports").join("overflow.mp4").exists());

    // 3. Existing directory at target `.mp4` path fails cleanly upfront.
    let dir_collision = project_dir.join("exports").join("dir-target.mp4");
    fs::create_dir_all(&dir_collision).expect("mkdir target dir");
    assert!(matches!(
        open_project_h264_mp4_encoder(&project_dir, "dir-target.mp4", two_frame_cfg, None),
        Err(MediaError::EncodeFailed { .. })
    ));

    // 4. Pre-planted predictable temp symlinks in `<project>/exports/` must never be followed
    //    or clobber their targets during MP4 export.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let victim = tmp.path().join("immutable-source.mp4");
        fs::write(&victim, b"immutable-victim-payload").expect("write victim");
        let pid = std::process::id();
        for seq in 0..8_u64 {
            let trap = project_dir
                .join("exports")
                .join(format!(".zonda-export-{pid}-{seq}.tmp.mp4"));
            symlink(&victim, &trap).expect("plant predictable symlink trap");
        }

        let mut safe_enc =
            open_project_h264_mp4_encoder(&project_dir, "safe-output.mp4", two_frame_cfg, None)
                .expect("open encoder with traps present");
        safe_enc.encode_rgba_frame(&frame, 0).expect("f0");
        safe_enc.encode_rgba_frame(&frame, 1).expect("f1");
        let report = safe_enc.finish().expect("finish safe export");
        assert!(report.output_path.is_file());
        assert_eq!(
            fs::read(&victim).expect("read victim after export"),
            b"immutable-victim-payload",
            "pre-planted symlink trap target must remain completely untouched"
        );
    }
}
