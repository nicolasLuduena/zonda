use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, EXPORTS_DIR_NAME,
    Timeline, Track, TrackKind, Transform2D, eval_audio_plan, init_project_in_dir,
};
use zonda_media::{
    AudioEncodeConfig, ImportOptions, MediaError, Mp4EncodeConfig, PcmMixClip, StereoPcmBuffer,
    TARGET_AUDIO_SAMPLE_RATE, mix_audio_plan, mix_pcm_clips, open_project_h264_mp4_encoder,
    smart_media_import,
};
use zonda_time::{FrameRate, Rational, Ticks};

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

#[test]
fn mix_pcm_clips_honors_source_in_trim_and_rational_playback_rate() {
    // Construct 1.0s buffer: first 500ms silent, second 500ms constant 0.5 amplitude.
    let mut samples = vec![0.0_f32; 48_000 * 2];
    for s in samples.iter_mut().skip(24_000 * 2) {
        *s = 0.5;
    }
    let src = StereoPcmBuffer {
        sample_rate: TARGET_AUDIO_SAMPLE_RATE,
        samples,
    };

    // Trim at source_in = 500ms -> should be active from t = 0..500ms.
    let trimmed = mix_pcm_clips(
        Ticks::from_seconds(1).expect("1s"),
        &[PcmMixClip {
            pcm: &src,
            timeline_in: Ticks::ZERO,
            duration: Ticks::from_millis(500).expect("500ms"),
            source_in: Ticks::from_millis(500).expect("500ms"),
            playback_rate: Rational::ONE,
            gain: 1.0,
        }],
    )
    .expect("trimmed mix");
    let first_half = trimmed
        .rms_in_range(Ticks::ZERO, Ticks::from_millis(500).expect("500ms"))
        .expect("rms first");
    let second_half = trimmed
        .rms_in_range(
            Ticks::from_millis(500).expect("500ms"),
            Ticks::from_seconds(1).expect("1s"),
        )
        .expect("rms second");
    assert!((first_half - 0.5).abs() < 1e-5);
    assert!(second_half < 1e-6);

    // At 2x playback rate starting from source_in = 0: silent for first 250ms, active for 250..500ms.
    let sped_up = mix_pcm_clips(
        Ticks::from_millis(500).expect("500ms"),
        &[PcmMixClip {
            pcm: &src,
            timeline_in: Ticks::ZERO,
            duration: Ticks::from_millis(500).expect("500ms"),
            source_in: Ticks::ZERO,
            playback_rate: Rational::new(2, 1).expect("2x"),
            gain: 1.0,
        }],
    )
    .expect("2x mix");
    let early = sped_up
        .rms_in_range(Ticks::ZERO, Ticks::from_millis(240).expect("240ms"))
        .expect("rms early");
    let late = sped_up
        .rms_in_range(
            Ticks::from_millis(260).expect("260ms"),
            Ticks::from_millis(490).expect("490ms"),
        )
        .expect("rms late");
    assert!(early < 1e-6);
    assert!((late - 0.5).abs() < 1e-4);
}

#[test]
fn mix_audio_plan_returns_none_for_video_only_and_errors_for_explicit_audio_track_without_audio_stream()
{
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) =
        init_project_in_dir(&tmp.path().join("video-only"), "Video Only", "2026-12-15T10:00:00Z")
            .expect("init");
    let video = smart_media_import(
        &project_dir,
        &fixture_bt709_mp4(),
        "media-v",
        ImportOptions::default(),
    )
    .expect("import video");
    project.media.insert(video.id.clone(), video);

    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp".to_string(),
        Composition {
            id: "comp".to_string(),
            name: "Video Only".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![Track {
                        id: "tv".to_string(),
                        name: "Video".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "cv".to_string(),
                            name: "V".to_string(),
                            media_id: "media-v".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: one_sec,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 64.0,
                                y: 48.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                        }],
                    }],
                },
            },
        },
    );

    // 1. Video-only composition with no AudioTracks returns Ok(None) (stays video-only MP4).
    let plan = eval_audio_plan(&project, "comp").expect("eval plan");
    assert!(
        mix_audio_plan(&project_dir, &project, &plan)
            .expect("video-only mix")
            .is_none()
    );

    // 2. Adding an explicit AudioTrack referencing the video-only asset fails with NoAudioStream.
    project
        .add_audio_track(
            "comp",
            AudioTrack {
                id: "ta".to_string(),
                name: "Explicit Audio".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![AudioClip {
                    id: "ca".to_string(),
                    name: "No Audio Stream".to_string(),
                    media_id: "media-v".to_string(),
                    timeline_in: Ticks::ZERO,
                    duration: one_sec,
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                }],
            },
        )
        .expect("add audio track");
    let plan_with_audio = eval_audio_plan(&project, "comp").expect("eval plan 2");
    let err = mix_audio_plan(&project_dir, &project, &plan_with_audio)
        .expect_err("explicit audio clip without audio stream must fail");
    assert!(matches!(err, MediaError::NoAudioStream { .. }));
}

#[test]
fn audio_encode_config_validation_and_video_only_encoder_reject_pcm_cleanly() {
    assert!(AudioEncodeConfig::stereo_48khz().validate().is_ok());
    assert!(
        AudioEncodeConfig {
            sample_rate: 44_100,
            channels: 2,
            bit_rate: 192_000,
        }
        .validate()
        .is_err()
    );
    assert!(
        AudioEncodeConfig {
            sample_rate: 48_000,
            channels: 1,
            bit_rate: 192_000,
        }
        .validate()
        .is_err()
    );
    assert!(
        AudioEncodeConfig {
            sample_rate: 48_000,
            channels: 2,
            bit_rate: 8_000,
        }
        .validate()
        .is_err()
    );

    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("vo-enc"), "VO Enc", "2026-12-15T10:00:00Z")
            .expect("init");
    let cfg = Mp4EncodeConfig::new(64, 64, FrameRate::FPS_30, 5);
    let mut enc = open_project_h264_mp4_encoder(&project_dir, "vo.mp4", cfg, None)
        .expect("open video-only encoder");
    let err = enc
        .encode_audio_pcm_f32(&[0.0, 0.0, 0.0, 0.0])
        .expect_err("video-only encoder must reject PCM");
    assert!(matches!(err, MediaError::EncodeFailed { .. }));
    drop(enc);
    assert!(
        fs::read_dir(project_dir.join(EXPORTS_DIR_NAME))
            .expect("read exports")
            .next()
            .is_none()
    );

    // Finishing an audio-enabled encoder with zero encoded audio samples must fail cleanly.
    let av_cfg = Mp4EncodeConfig::new(64, 64, FrameRate::FPS_30, 2)
        .with_audio(AudioEncodeConfig::stereo_48khz());
    let mut av_enc = open_project_h264_mp4_encoder(&project_dir, "no-audio.mp4", av_cfg, None)
        .expect("open av encoder");
    let frame = vec![128u8; 64 * 64 * 4];
    av_enc.encode_rgba_frame(&frame, 0).expect("frame 0");
    let finish_err = av_enc
        .finish()
        .expect_err("audio-enabled finish with 0 audio samples must fail");
    assert!(matches!(finish_err, MediaError::EncodeFailed { .. }));
    assert!(
        fs::read_dir(project_dir.join(EXPORTS_DIR_NAME))
            .expect("read exports after failed finish")
            .next()
            .is_none()
    );
}
