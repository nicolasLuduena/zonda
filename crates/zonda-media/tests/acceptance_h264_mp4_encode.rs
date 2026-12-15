use std::fs;
use std::sync::{Arc, Mutex};

use tempfile::TempDir;
use zonda_doc::{EXPORTS_DIR_NAME, init_project_in_dir};
use zonda_media::{
    ExportJobProgress, ExportJobState, MediaError, Mp4EncodeConfig, VideoFrameEncoder,
    decode_frame_at, open_project_h264_mp4_encoder, probe_video,
};
use zonda_time::{FrameRate, Ticks};

fn make_synthetic_rgba_frame(width: u32, height: u32, frame_idx: u64) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width as usize) * (height as usize) * 4);
    let shift = ((frame_idx * 9) % 180) as u8;
    for y in 0..height {
        for x in 0..width {
            let quad_x = x >= width / 2;
            let quad_y = y >= height / 2;
            let (r, g, b) = match (quad_x, quad_y) {
                (false, false) => (220u8.saturating_sub(shift / 2), 40u8.saturating_add(shift / 2), 40),
                (true, false) => (40, 210u8.saturating_sub(shift / 3), 55u8.saturating_add(shift / 2)),
                (false, true) => (45u8.saturating_add(shift / 2), 60, 215u8.saturating_sub(shift / 3)),
                (true, true) => (235u8.saturating_sub(shift / 4), 220u8.saturating_sub(shift / 4), 50),
            };
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    rgba
}

fn compute_psnr_rgba(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let mut sum_sq: f64 = 0.0;
    for (&lhs, &rhs) in a.iter().zip(b.iter()) {
        let d = f64::from(lhs.abs_diff(rhs));
        sum_sq += d * d;
    }
    if sum_sq == 0.0 {
        f64::INFINITY
    } else {
        let mse = sum_sq / (a.len() as f64);
        10.0 * ((255.0_f64 * 255.0_f64) / mse).log10()
    }
}

#[test]
fn h264_mp4_encoder_produces_valid_probed_mp4_tracks_progress_and_meets_psnr_tolerance() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("encode-proj"), "Encode Test", "2026-12-15T10:00:00Z")
            .expect("init project");

    let width = 128u32;
    let height = 96u32;
    let fps = FrameRate::FPS_30;
    let total_frames = 30u64;
    let config = Mp4EncodeConfig::new(width, height, fps, total_frames);

    let progress_log: Arc<Mutex<Vec<ExportJobProgress>>> = Arc::new(Mutex::new(Vec::new()));
    let progress_sink = Arc::clone(&progress_log);

    let mut encoder: Box<dyn VideoFrameEncoder> = open_project_h264_mp4_encoder(
        &project_dir,
        "test-output.mp4",
        config,
        Some(Box::new(move |snap| {
            progress_sink
                .lock()
                .expect("lock progress")
                .push(snap.clone());
        })),
    )
    .expect("open h264 mp4 encoder");

    let initial = encoder.progress();
    assert_eq!(initial.current_frame, 0);
    assert_eq!(initial.total_frames, total_frames);
    assert_eq!(initial.state, ExportJobState::Queued);
    assert!(initial.error.is_none());

    let mut reference_frames = Vec::with_capacity(total_frames as usize);
    for idx in 0..total_frames {
        let rgba = make_synthetic_rgba_frame(width, height, idx);
        encoder
            .encode_rgba_frame(&rgba, idx)
            .expect("encode frame");
        let snap = encoder.progress();
        assert_eq!(snap.current_frame, idx + 1);
        assert_eq!(snap.total_frames, total_frames);
        assert_eq!(snap.state, ExportJobState::Running);
        assert!(snap.error.is_none());
        reference_frames.push(rgba);
    }

    let report = encoder.finish().expect("finish mp4");
    assert_eq!(report.width, width);
    assert_eq!(report.height, height);
    assert_eq!(report.frame_rate, fps);
    assert_eq!(report.frames_encoded, total_frames);
    assert!(!report.encoder_name.is_empty());
    assert_eq!(report.progress.state, ExportJobState::Completed);
    assert_eq!(report.progress.current_frame, total_frames);
    assert_eq!(report.progress.total_frames, total_frames);
    assert!(report.progress.error.is_none());
    assert!(report.output_path.is_file());
    assert!(report.output_path.starts_with(project_dir.join(EXPORTS_DIR_NAME)));

    let recorded = progress_log.lock().expect("lock log");
    assert!(
        recorded.len() >= (total_frames as usize) + 1,
        "expected progress callbacks for every frame plus completion, got {}",
        recorded.len()
    );
    assert_eq!(
        recorded.last().expect("last progress").state,
        ExportJobState::Completed
    );

    // Probe the exported MP4 and verify exact dimensions, H.264 codec, frame count, and duration.
    let probe = probe_video(&report.output_path).expect("probe exported mp4");
    assert_eq!(probe.width, width);
    assert_eq!(probe.height, height);
    assert_eq!(probe.codec_name, "h264");
    assert!(probe.is_yuv420p);
    assert_eq!(probe.frame_count, total_frames);
    assert_eq!(probe.frame_rate, fps);

    let expected_dur = fps.frame_to_ticks(total_frames as i64).expect("expected dur");
    let frame_tick = fps.ticks_per_frame().expect("ticks per frame").as_i64();
    let dur_delta = (probe.duration.as_i64() - expected_dur.as_i64()).abs();
    assert!(
        dur_delta <= frame_tick,
        "probed duration {} differs from expected {} by more than 1 frame tick ({})",
        probe.duration.as_i64(),
        expected_dur.as_i64(),
        frame_tick
    );

    // Sample frames 0, 15, 25 and verify non-blank content + PSNR >= 32 dB against input RGBA.
    let mut decoded_samples = Vec::new();
    for frame_idx in [0u64, 15u64, 25u64] {
        let t = fps.frame_to_ticks(frame_idx as i64).expect("tick");
        let decoded = decode_frame_at(&report.output_path, t).expect("decode sampled frame");
        assert_eq!(decoded.width, width);
        assert_eq!(decoded.height, height);
        let decoded_rgba = decoded.to_rgba8().expect("yuv420p to rgba8");
        let psnr = compute_psnr_rgba(&reference_frames[frame_idx as usize], &decoded_rgba);
        assert!(
            psnr >= 32.0,
            "sampled frame {frame_idx} PSNR {psnr:.2} dB < 32.0 dB"
        );
        decoded_samples.push(decoded_rgba);
    }
    assert_ne!(decoded_samples[0], decoded_samples[1]);
    assert_ne!(decoded_samples[1], decoded_samples[2]);
}

#[test]
fn adversarial_mp4_encoder_rejects_traversal_symlinks_odd_dimensions_and_reports_failed_state() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("adv-encode"), "Adv Encode", "2026-12-15T10:00:00Z")
            .expect("init");
    let exports_dir = project_dir.join(EXPORTS_DIR_NAME);

    let valid_cfg = Mp4EncodeConfig::new(128, 96, FrameRate::FPS_30, 5);

    // 1. Path traversal & absolute path escapes are rejected before creating `exports/`.
    for bad_rel in ["../escape.mp4", "nested/../../escape.mp4", "/tmp/abs.mp4", ""] {
        let res = open_project_h264_mp4_encoder(&project_dir, bad_rel, valid_cfg, None);
        assert!(res.is_err(), "bad export path `{bad_rel}` must be rejected");
        assert!(
            !exports_dir.exists(),
            "rejected path `{bad_rel}` must not create exports/"
        );
    }

    // 2. Odd dimensions (invalid for YUV420P H.264) fail cleanly before creating files.
    let odd_cfg = Mp4EncodeConfig::new(127, 95, FrameRate::FPS_30, 5);
    let odd_res = open_project_h264_mp4_encoder(&project_dir, "odd.mp4", odd_cfg, None);
    assert!(
        matches!(odd_res, Err(MediaError::InvalidDimensions { width: 127, height: 95 })),
        "odd dimensions must fail with InvalidDimensions"
    );
    assert!(!exports_dir.exists());

    // 3. Zero frames fails cleanly before creating files.
    let zero_cfg = Mp4EncodeConfig::new(128, 96, FrameRate::FPS_30, 0);
    assert!(open_project_h264_mp4_encoder(&project_dir, "zero.mp4", zero_cfg, None).is_err());
    assert!(!exports_dir.exists());

    // 4. Malformed frame buffer transitions ExportJobProgress to Failed with structured error
    //    and leaves no partial output file behind on drop.
    let failed_events: Arc<Mutex<Vec<ExportJobProgress>>> = Arc::new(Mutex::new(Vec::new()));
    let failed_sink = Arc::clone(&failed_events);
    let mut enc = open_project_h264_mp4_encoder(
        &project_dir,
        "fail-midway.mp4",
        valid_cfg,
        Some(Box::new(move |snap| {
            failed_sink.lock().expect("lock").push(snap.clone());
        })),
    )
    .expect("open encoder");

    let err = enc
        .encode_rgba_frame(&[0u8; 16], 0)
        .expect_err("truncated RGBA buffer must fail");
    assert!(matches!(err, MediaError::EncodeFailed { .. }));
    let snap = enc.progress();
    assert_eq!(snap.state, ExportJobState::Failed);
    assert!(snap.error.is_some());
    drop(enc);
    assert!(
        !exports_dir.join("fail-midway.mp4").exists(),
        "failed export must not leave a corrupt final MP4 file behind"
    );
    assert!(
        fs::read_dir(&exports_dir)
            .expect("read exports")
            .next()
            .is_none(),
        "failed export must clean up temporary staging files"
    );

    // 5. Symlinked `<project>/exports` escaping project root is rejected.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let (sym_proj, _) =
            init_project_in_dir(&tmp.path().join("sym-encode"), "Sym", "2026-12-15T10:00:00Z")
                .expect("init sym");
        let outside = tmp.path().join("outside-dir");
        fs::create_dir_all(&outside).expect("mkdir outside");
        symlink(&outside, sym_proj.join(EXPORTS_DIR_NAME)).expect("symlink exports");

        let res = open_project_h264_mp4_encoder(&sym_proj, "escape.mp4", valid_cfg, None);
        assert!(res.is_err(), "symlinked exports/ must be rejected");
        assert!(
            fs::read_dir(&outside).expect("read outside").next().is_none(),
            "symlink escape must not write outside project"
        );
    }

    let _ = Ticks::ZERO;
}
