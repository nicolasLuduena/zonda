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
fn video_decoder_session_matches_decode_frame_at_and_caches_repeated_ticks() {
    let mp4 = fixture_bt709_mp4();
    let mut session = VideoDecoderSession::open(&mp4).expect("open session");
    assert_eq!(session.probe().codec_name, "h264");
    assert_eq!(session.probe().frame_count, 30);

    assert!(session.decode_at(Ticks::new(-1)).is_err());

    for ticks in [0_i64, 352_800_000_i64, 352_800_000_i64, 588_000_000_i64] {
        let from_session = session.decode_at(Ticks::new(ticks)).expect("session decode");
        let from_one_shot = decode_frame_at(&mp4, Ticks::new(ticks)).expect("one-shot decode");
        assert_eq!(from_session.pts, from_one_shot.pts);
        assert_eq!(from_session.y_plane, from_one_shot.y_plane);
        assert_eq!(from_session.u_plane, from_one_shot.u_plane);
        assert_eq!(from_session.v_plane, from_one_shot.v_plane);
    }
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
}
