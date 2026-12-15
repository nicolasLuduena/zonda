use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{DocError, init_project_in_dir};
use zonda_media::{ImportOptions, MediaError, decode_frame_at, smart_media_import};
use zonda_time::{FrameRate, Ticks};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("repo root")
        .to_path_buf()
}

fn fixture_bt709_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_bt709_quads.mp4")
}

fn fixture_yuv444p_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_yuv444p_clip.mp4")
}

#[test]
fn swscale_fallback_decodes_distinct_timestamps_and_clamps_past_eof_gracefully() {
    let mp4 = fixture_yuv444p_mp4();
    let f0 = decode_frame_at(&mp4, Ticks::ZERO).expect("frame 0");
    let f4 = decode_frame_at(&mp4, FrameRate::FPS_30.frame_to_ticks(4).expect("t4"))
        .expect("frame 4");
    assert_eq!(f0.width, 64);
    assert_eq!(f0.height, 64);
    assert_eq!(f4.width, 64);
    assert_eq!(f4.height, 64);
    // Frame 0 is Red (low U, high V), Frame 4 is Blue (high U, low V).
    assert!(f0.v_plane[0] > f4.v_plane[0], "expected frame 0 V > frame 4 V");
    assert!(f4.u_plane[0] > f0.u_plane[0], "expected frame 4 U > frame 0 U");

    // Seeking well past EOF returns the last frame cleanly without hanging or panicking.
    let past_eof = decode_frame_at(&mp4, Ticks::from_seconds(60).expect("60s"))
        .expect("past EOF clamps to last frame");
    assert_eq!(past_eof.width, 64);
    assert_eq!(past_eof.height, 64);
}

#[test]
fn smart_media_import_explicit_name_collision_with_distinct_video_preserves_original() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("proj"), "Collision", "2026-12-15T10:00:00Z")
            .expect("init");

    let first = smart_media_import(
        &project_dir,
        &fixture_bt709_mp4(),
        "vid-a",
        ImportOptions {
            asset_file_name: Some("clip.mp4".to_string()),
            is_ai_generated: false,
        },
    )
    .expect("import first");
    assert_eq!(first.asset_path, "assets/clip.mp4");
    let original_bytes = fs::read(project_dir.join("assets").join("clip.mp4")).expect("read");

    // Re-importing identical bytes with same explicit name succeeds idempotently.
    let dup = smart_media_import(
        &project_dir,
        &fixture_bt709_mp4(),
        "vid-a2",
        ImportOptions {
            asset_file_name: Some("clip.mp4".to_string()),
            is_ai_generated: false,
        },
    )
    .expect("idempotent re-import");
    assert_eq!(dup.asset_path, "assets/clip.mp4");

    // Importing different video bytes with same explicit name fails cleanly and preserves original.
    let err = smart_media_import(
        &project_dir,
        &fixture_yuv444p_mp4(),
        "vid-b",
        ImportOptions {
            asset_file_name: Some("clip.mp4".to_string()),
            is_ai_generated: false,
        },
    )
    .expect_err("explicit name collision must fail");
    assert!(matches!(
        err,
        MediaError::Doc(DocError::InvalidField {
            field: "asset_file_name",
            ..
        })
    ));
    assert_eq!(
        fs::read(project_dir.join("assets").join("clip.mp4")).expect("read after"),
        original_bytes
    );
}

#[test]
fn smart_media_import_validates_media_id_before_touching_assets_and_rejects_oversized_images() {
    use zonda_doc::{ASSETS_DIR_NAME, MAX_COPY_IMPORT_BYTES};

    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("proj-sec"), "Sec", "2026-12-15T10:00:00Z")
            .expect("init");

    // 1. Invalid media_id must fail before creating or writing anything in `<project>/assets/`.
    let bad_id_err = smart_media_import(
        &project_dir,
        &fixture_bt709_mp4(),
        "../bad-id",
        ImportOptions::default(),
    )
    .expect_err("invalid media_id must fail");
    assert!(matches!(
        bad_id_err,
        MediaError::Doc(DocError::InvalidField {
            field: "media.id",
            ..
        })
    ));
    assert!(
        !project_dir.join(ASSETS_DIR_NAME).exists(),
        "assets/ must not be created when media_id validation fails"
    );

    // 2. Oversized PNG (> 25 MiB) must be rejected as AssetTooLarge, never misclassified as Video.
    let huge_png = tmp.path().join("huge.png");
    let mut header = Vec::new();
    header.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    header.extend_from_slice(&13u32.to_be_bytes());
    header.extend_from_slice(b"IHDR");
    header.extend_from_slice(&16u32.to_be_bytes());
    header.extend_from_slice(&16u32.to_be_bytes());
    header.extend_from_slice(&[8, 6, 0, 0, 0]);
    let f = fs::File::create(&huge_png).expect("create huge png");
    use std::io::Write;
    (&f).write_all(&header).expect("write png header");
    f.set_len(MAX_COPY_IMPORT_BYTES + 1024).expect("set_len");

    let img_err = smart_media_import(&project_dir, &huge_png, "img-huge", ImportOptions::default())
        .expect_err("oversized PNG must be rejected");
    assert!(matches!(
        img_err,
        MediaError::Doc(DocError::AssetTooLarge { .. })
    ));
}

#[test]
fn decode_frame_at_adjusts_for_nonzero_stream_start_time_pts_offset() {
    use ffmpeg_next as ffmpeg;

    ffmpeg::init().expect("ffmpeg init");
    let tmp = TempDir::new().expect("tempdir");
    let src_mp4 = fixture_bt709_mp4();
    let shifted_mkv = tmp.path().join("shifted_start_time.mkv");

    // Remux `v1_bt709_quads.mp4` into Matroska with a +2.0s PTS/DTS shift so the container
    // has a genuine non-zero `stream.start_time()` (like MPEG-TS/M2TS or edit-list MOV/MP4).
    {
        let mut ictx = ffmpeg::format::input(&src_mp4).expect("open src mp4");
        let in_stream = ictx
            .streams()
            .best(ffmpeg::media::Type::Video)
            .expect("video stream");
        let in_idx = in_stream.index();
        let in_tb = in_stream.time_base();
        let in_params = in_stream.parameters();

        let mut octx = ffmpeg::format::output(&shifted_mkv).expect("create shifted mkv");
        let mut out_stream = octx
            .add_stream(ffmpeg::encoder::find(ffmpeg::codec::Id::None))
            .expect("add stream");
        out_stream.set_parameters(in_params);
        octx.write_header().expect("write mkv header");
        let out_tb = octx.stream(0).expect("out stream 0").time_base();

        // Shift every packet forward by exactly +2 seconds in the output time base.
        let shift_out_units =
            (2 * i64::from(out_tb.denominator())) / i64::from(out_tb.numerator()).max(1);

        for (stream, mut packet) in ictx.packets() {
            if stream.index() != in_idx {
                continue;
            }
            packet.rescale_ts(in_tb, out_tb);
            packet.set_pts(packet.pts().map(|p| p + shift_out_units));
            packet.set_dts(packet.dts().map(|d| d + shift_out_units));
            packet.set_position(-1);
            packet.set_stream(0);
            packet.write_interleaved(&mut octx).expect("write packet");
        }
        octx.write_trailer().expect("write mkv trailer");
    }

    // Confirm the remuxed container actually carries a non-zero ~2.0s stream start_time.
    {
        let verify_ctx = ffmpeg::format::input(&shifted_mkv).expect("reopen shifted mkv");
        let vstream = verify_ctx
            .streams()
            .best(ffmpeg::media::Type::Video)
            .expect("video stream");
        let start = vstream.start_time();
        assert_ne!(start, ffmpeg::ffi::AV_NOPTS_VALUE);
        let tb = vstream.time_base();
        let start_ticks =
            Ticks::from_time_base(start, i64::from(tb.numerator()), i64::from(tb.denominator()))
                .expect("start ticks");
        assert!(
            start_ticks >= Ticks::from_millis(1900).expect("1.9s"),
            "expected shifted stream start_time >= 1.9s, got {start_ticks:?}"
        );
    }

    // Decoding zero-based timestamps on the shifted file must match the original file identically
    // and report zero-based `pts` values (not shifted by +2.0s).
    for target in [
        Ticks::ZERO,
        Ticks::from_millis(500).expect("500ms"),
        FrameRate::FPS_30.frame_to_ticks(25).expect("frame 25"),
    ] {
        let orig = decode_frame_at(&src_mp4, target).expect("decode original");
        let shifted = decode_frame_at(&shifted_mkv, target).expect("decode shifted");
        assert_eq!(shifted.width, orig.width);
        assert_eq!(shifted.height, orig.height);
        assert_eq!(
            shifted.y_plane, orig.y_plane,
            "Y plane mismatch at zero-based target {target:?}"
        );
        assert_eq!(
            shifted.u_plane, orig.u_plane,
            "U plane mismatch at zero-based target {target:?}"
        );
        assert_eq!(
            shifted.v_plane, orig.v_plane,
            "V plane mismatch at zero-based target {target:?}"
        );
        // Zero-based relative PTS must be within 1ms of original (Matroska uses 1ms time_base).
        let diff = (shifted.pts.as_i64() - orig.pts.as_i64()).abs();
        let one_ms = Ticks::from_millis(1).expect("1ms").as_i64();
        assert!(
            diff <= one_ms,
            "expected zero-based pts near {:?}, got {:?} (diff {diff})",
            orig.pts,
            shifted.pts
        );
    }
}

#[test]
fn async_decoder_request_frame_suppresses_duplicate_publishes_between_120hz_ticks() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use zonda_media::AsyncVideoDecoder;

    let mp4 = fixture_bt709_mp4();
    let wake_count = Arc::new(AtomicUsize::new(0));
    let wake_cb = Arc::clone(&wake_count);
    let mut decoder = AsyncVideoDecoder::open(
        &mp4,
        Box::new(move || {
            wake_cb.fetch_add(1, Ordering::SeqCst);
        }),
    )
    .expect("open async decoder");
    let handoff = decoder.handoff();

    // Simulate 16 ticks at 120Hz over a 30fps video (= 4 video frames, 4 UI ticks per video frame).
    let tick_120hz = FrameRate::FPS_120.ticks_per_frame().expect("120hz tick");
    let mut uploaded_seq = 0u64;
    let mut gpu_uploads = 0u64;
    for i in 0..16_i64 {
        let target = Ticks::new(tick_120hz.as_i64() * i);
        decoder.request_frame(target);
        assert!(
            decoder.wait_until_settled(Duration::from_secs(2)),
            "decoder should settle cleanly at tick {i}"
        );
        if let Some(frame) = handoff.try_take_newer(uploaded_seq) {
            uploaded_seq = frame.seq;
            gpu_uploads += 1;
            handoff.recycle(frame);
        }
    }

    assert_eq!(
        gpu_uploads, 4,
        "16 ticks at 120Hz over a 30fps clip must upload exactly 4 unique video frames (0 redundant uploads)"
    );
    assert_eq!(handoff.stats().published_count, 4);
    assert_eq!(wake_count.load(Ordering::SeqCst), 4);
    decoder.stop();
}

#[test]
fn async_decoder_preempted_mid_stream_then_seek_zero_returns_exact_frame_zero() {
    use std::time::Duration;
    use zonda_media::AsyncVideoDecoder;

    let mp4 = fixture_bt709_mp4();
    let expected_f0 = decode_frame_at(&mp4, Ticks::ZERO).expect("reference frame 0");

    let mut decoder = AsyncVideoDecoder::open(&mp4, Box::new(|| {})).expect("open async decoder");
    let handoff = decoder.handoff();

    // Advance mid-stream to frame 15 (0.5s), then repeatedly preempt a forward decode with a
    // seek back to Ticks::ZERO (Start button) to ensure the demuxer never stays mid-stream.
    let t_mid = FrameRate::FPS_30.frame_to_ticks(15).expect("frame 15");
    let t_late = FrameRate::FPS_30.frame_to_ticks(28).expect("frame 28");

    for _ in 0..8 {
        decoder.request_frame(t_mid);
        assert!(decoder.wait_until_settled(Duration::from_secs(2)));
        if let Some(mid) = handoff.try_take_newer(0) {
            handoff.recycle(mid);
        }

        // Start a forward decode toward frame 28 and immediately preempt with seek(0).
        decoder.request_frame(t_late);
        decoder.request_seek(Ticks::ZERO);
        assert!(decoder.wait_until_settled(Duration::from_secs(2)));

        let landed = handoff
            .try_take_newer(0)
            .expect("seek(0) after preemption must publish frame 0");
        assert_eq!(
            landed.pts,
            Ticks::ZERO,
            "seek(0) after mid-stream preemption must land on PTS 0, not mid-stream"
        );
        assert_eq!(landed.y_plane, expected_f0.y_plane);
        handoff.recycle(landed);
    }

    decoder.stop();
}
