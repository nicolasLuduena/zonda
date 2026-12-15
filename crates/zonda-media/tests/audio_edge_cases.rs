use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, EXPORTS_DIR_NAME,
    Timeline, Track, TrackKind, Transform2D, eval_audio_plan, init_project_in_dir,
};
use zonda_media::{
    AudioEncodeConfig, ImportOptions, MediaError, Mp4EncodeConfig, PcmMixClip, StereoPcmBuffer,
    TARGET_AUDIO_SAMPLE_RATE, decode_audio_pcm_48k_stereo, mix_audio_plan, mix_pcm_clips,
    open_project_h264_mp4_encoder, smart_media_import,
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

/// Writes an 8 kHz mono 8-bit unsigned PCM WAV of `total_secs` seconds (~8 KB/s) with silence
/// before `tone_start_secs` and a 440 Hz sine wave from `tone_start_secs` to `total_secs`.
fn write_long_pcm_u8_wav(path: &Path, total_secs: u32, tone_start_secs: u32) {
    let sample_rate: u32 = 8_000;
    let channels: u16 = 1;
    let total_samples = total_secs * sample_rate;
    let data_bytes = total_samples;
    let byte_rate = sample_rate * u32::from(channels);
    let block_align: u16 = channels;

    let mut f = File::create(path).expect("create long wav");
    f.write_all(b"RIFF").expect("riff");
    f.write_all(&(36u32 + data_bytes).to_le_bytes())
        .expect("chunk size");
    f.write_all(b"WAVE").expect("wave");
    f.write_all(b"fmt ").expect("fmt");
    f.write_all(&16u32.to_le_bytes()).expect("fmt len");
    f.write_all(&1u16.to_le_bytes()).expect("pcm format");
    f.write_all(&channels.to_le_bytes()).expect("channels");
    f.write_all(&sample_rate.to_le_bytes())
        .expect("sample rate");
    f.write_all(&byte_rate.to_le_bytes()).expect("byte rate");
    f.write_all(&block_align.to_le_bytes())
        .expect("block align");
    f.write_all(&8u16.to_le_bytes()).expect("bits per sample");
    f.write_all(b"data").expect("data");
    f.write_all(&data_bytes.to_le_bytes()).expect("data size");

    let silent_samples = (tone_start_secs * sample_rate) as usize;
    let silent_chunk = [128u8; 64 * 1024];
    let mut remaining = silent_samples;
    while remaining > 0 {
        let n = remaining.min(silent_chunk.len());
        f.write_all(&silent_chunk[..n]).expect("write silence");
        remaining -= n;
    }

    let tone_samples = ((total_secs - tone_start_secs) * sample_rate) as usize;
    let mut tone_buf = Vec::with_capacity(tone_samples);
    let two_pi = 2.0 * std::f64::consts::PI;
    for i in 0..tone_samples {
        let t = (i as f64) / f64::from(sample_rate);
        let s = (two_pi * 440.0 * t).sin() * 0.8;
        let u = (128.0 + s * 127.0).round().clamp(0.0, 255.0) as u8;
        tone_buf.push(u);
    }
    f.write_all(&tone_buf).expect("write tone");
    f.sync_all().expect("sync long wav");
}

#[test]
fn mix_audio_plan_decodes_short_excerpt_past_max_mix_limit_via_windowed_seek() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) =
        init_project_in_dir(&tmp.path().join("long-src"), "Long Src", "2026-12-15T10:00:00Z")
            .expect("init");

    // 11 minutes (660s) at 48 kHz = 31,680,000 frames > MAX_AUDIO_MIX_SAMPLES (28,800,000 = 10 min).
    // Silence for [0s, 650s), 440 Hz tone for [650s, 660s).
    let long_wav = tmp.path().join("podcast_11min.wav");
    write_long_pcm_u8_wav(&long_wav, 660, 650);

    // Full decode of the entire 11-minute source must still hit the MAX_AUDIO_MIX_SAMPLES cap.
    assert!(
        decode_audio_pcm_48k_stereo(&long_wav).is_err(),
        "full decode of 11-minute source must hit MAX_AUDIO_MIX_SAMPLES"
    );

    let media = smart_media_import(
        &project_dir,
        &long_wav,
        "media-podcast",
        ImportOptions::default(),
    )
    .expect("import 11min wav");
    project.media.insert(media.id.clone(), media);

    let one_sec = Ticks::from_seconds(1).expect("1s");
    let two_secs = Ticks::from_seconds(2).expect("2s");
    project.compositions.insert(
        "comp-excerpt".to_string(),
        Composition {
            id: "comp-excerpt".to_string(),
            name: "Short Excerpt From 11min Source".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: two_secs,
                    tracks: vec![],
                },
            },
        },
    );

    project
        .add_audio_track(
            "comp-excerpt",
            AudioTrack {
                id: "ta-podcast".to_string(),
                name: "Podcast Excerpts".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![
                    AudioClip {
                        id: "clip-silent-part".to_string(),
                        name: "Excerpt at 100s (silent)".to_string(),
                        media_id: "media-podcast".to_string(),
                        timeline_in: Ticks::ZERO,
                        duration: one_sec,
                        source_in: Ticks::from_seconds(100).expect("100s"),
                        playback_rate: Rational::ONE,
                        gain: 1.0,
                        muted: false,
                    },
                    AudioClip {
                        id: "clip-tone-part".to_string(),
                        name: "Excerpt at 652s (440Hz tone past 10min)".to_string(),
                        media_id: "media-podcast".to_string(),
                        timeline_in: one_sec,
                        duration: one_sec,
                        source_in: Ticks::from_seconds(652).expect("652s"),
                        playback_rate: Rational::ONE,
                        gain: 1.0,
                        muted: false,
                    },
                ],
            },
        )
        .expect("add audio track");

    let plan = eval_audio_plan(&project, "comp-excerpt").expect("eval audio plan");
    let mixed = mix_audio_plan(&project_dir, &project, &plan)
        .expect("windowed mix of 11min source must succeed")
        .expect("expected mixed audio");

    assert_eq!(mixed.frame_count(), 96_000);
    let rms_silent = mixed
        .rms_in_range(
            Ticks::from_millis(100).expect("100ms"),
            Ticks::from_millis(900).expect("900ms"),
        )
        .expect("rms silent");
    let rms_tone = mixed
        .rms_in_range(
            Ticks::from_millis(1_100).expect("1100ms"),
            Ticks::from_millis(1_900).expect("1900ms"),
        )
        .expect("rms tone");

    assert!(
        rms_silent < 0.01,
        "excerpt from silent region at 100s should be near-zero, got {rms_silent}"
    );
    assert!(
        rms_tone > 0.35,
        "excerpt from 440Hz tone region at 652s should be strongly non-zero, got {rms_tone}"
    );
}

#[test]
fn mix_audio_plan_windowed_decode_aligns_trimmed_2x_playback_rate_excerpt() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) =
        init_project_in_dir(&tmp.path().join("trim-2x"), "Trim 2x", "2026-12-15T10:00:00Z")
            .expect("init");

    // 4s WAV: silent [0s, 2s), 440Hz tone [2s, 4s).
    let wav = tmp.path().join("split_4s.wav");
    write_long_pcm_u8_wav(&wav, 4, 2);
    let media =
        smart_media_import(&project_dir, &wav, "media-split", ImportOptions::default())
            .expect("import split wav");
    project.media.insert(media.id.clone(), media);

    // Clip at timeline [0, 1.0s), source_in = 1.0s, playback_rate = 2x:
    //   - timeline [0.0s, 0.5s) reads source [1.0s, 2.0s) -> silent!
    //   - timeline [0.5s, 1.0s) reads source [2.0s, 3.0s) -> 440Hz tone!
    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp-2x".to_string(),
        Composition {
            id: "comp-2x".to_string(),
            name: "Trimmed 2x".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: one_sec,
                    tracks: vec![],
                },
            },
        },
    );
    project
        .add_audio_track(
            "comp-2x",
            AudioTrack {
                id: "ta-2x".to_string(),
                name: "2x Track".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![AudioClip {
                    id: "clip-2x".to_string(),
                    name: "Trimmed 2x".to_string(),
                    media_id: "media-split".to_string(),
                    timeline_in: Ticks::ZERO,
                    duration: one_sec,
                    source_in: one_sec,
                    playback_rate: Rational::new(2, 1).expect("2x"),
                    gain: 1.0,
                    muted: false,
                }],
            },
        )
        .expect("add 2x track");

    let plan = eval_audio_plan(&project, "comp-2x").expect("eval plan");
    let mixed = mix_audio_plan(&project_dir, &project, &plan)
        .expect("mix 2x")
        .expect("expected audio");
    let first_half = mixed
        .rms_in_range(
            Ticks::from_millis(50).expect("50ms"),
            Ticks::from_millis(450).expect("450ms"),
        )
        .expect("rms first half");
    let second_half = mixed
        .rms_in_range(
            Ticks::from_millis(550).expect("550ms"),
            Ticks::from_millis(950).expect("950ms"),
        )
        .expect("rms second half");
    assert!(
        first_half < 0.01,
        "first half (source 1.0..2.0s) should be silent, got {first_half}"
    );
    assert!(
        second_half > 0.35,
        "second half (source 2.0..3.0s) should be active tone, got {second_half}"
    );
}

#[test]
fn mix_audio_plan_falls_back_to_video_only_when_optional_video_audio_fails_or_exceeds_limit() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("opt-video-audio"),
        "Optional Video Audio",
        "2026-12-15T10:00:00Z",
    )
    .expect("init");

    // 1. Corrupt media referenced by an optional video clip must NOT abort mix_audio_plan;
    //    it should gracefully skip and fall back to Ok(None) (video-only), whereas an explicit
    //    AudioTrack referencing the same corrupt file MUST still return an error.
    let assets_dir = project_dir.join("assets");
    fs::create_dir_all(&assets_dir).expect("mkdir assets");
    let corrupt_file = assets_dir.join("corrupt_video.mp4");
    fs::write(&corrupt_file, b"not-a-real-media-stream").expect("write corrupt");
    let corrupt_sha = zonda_doc::sha256_file(&corrupt_file).expect("sha");
    project.media.insert(
        "media-corrupt-v".to_string(),
        zonda_doc::SmartMedia {
            id: "media-corrupt-v".to_string(),
            kind: zonda_doc::MediaKind::Video,
            storage: zonda_doc::MediaStorage::CopiedAsset,
            asset_path: "assets/corrupt_video.mp4".to_string(),
            sha256: corrupt_sha,
            size_bytes: 23,
            width: 128,
            height: 96,
            duration: None,
        },
    );

    let one_sec = Ticks::from_seconds(1).expect("1s");
    project.compositions.insert(
        "comp-corrupt-opt".to_string(),
        Composition {
            id: "comp-corrupt-opt".to_string(),
            name: "Corrupt Optional Audio".to_string(),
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
                            name: "Corrupt Video".to_string(),
                            media_id: "media-corrupt-v".to_string(),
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

    let opt_plan = eval_audio_plan(&project, "comp-corrupt-opt").expect("eval opt plan");
    assert!(
        mix_audio_plan(&project_dir, &project, &opt_plan)
            .expect("optional video audio error must fall back to video-only")
            .is_none()
    );

    // Explicit AudioTrack referencing the same corrupt file MUST still surface a real error.
    project
        .add_audio_track(
            "comp-corrupt-opt",
            AudioTrack {
                id: "ta-corrupt".to_string(),
                name: "Explicit Audio".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![AudioClip {
                    id: "ca-corrupt".to_string(),
                    name: "Explicit Corrupt".to_string(),
                    media_id: "media-corrupt-v".to_string(),
                    timeline_in: Ticks::ZERO,
                    duration: one_sec,
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                }],
            },
        )
        .expect("add explicit audio track");
    let explicit_plan = eval_audio_plan(&project, "comp-corrupt-opt").expect("eval explicit plan");
    assert!(
        mix_audio_plan(&project_dir, &project, &explicit_plan).is_err(),
        "explicit AudioTrack referencing corrupt source must fail loudly"
    );

    // 2. Timeline > 10 minutes (> MAX_AUDIO_MIX_SAMPLES) with NO explicit AudioTracks falls back
    //    cleanly to Ok(None) (video-only), whereas with an explicit AudioTrack it still rejects.
    let eleven_mins = Ticks::from_seconds(660).expect("11m");
    project.compositions.insert(
        "comp-long-vo".to_string(),
        Composition {
            id: "comp-long-vo".to_string(),
            name: "Long Video Only".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: eleven_mins,
                    tracks: vec![Track {
                        id: "tv-long".to_string(),
                        name: "Video".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "cv-long".to_string(),
                            name: "Long Clip".to_string(),
                            media_id: "media-corrupt-v".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: eleven_mins,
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
    let long_vo_plan = eval_audio_plan(&project, "comp-long-vo").expect("eval long vo");
    assert!(
        mix_audio_plan(&project_dir, &project, &long_vo_plan)
            .expect(">10m timeline without explicit audio tracks must fall back to video-only")
            .is_none()
    );

    project
        .add_audio_track(
            "comp-long-vo",
            AudioTrack {
                id: "ta-long".to_string(),
                name: "Long Audio".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![],
            },
        )
        .expect("add empty audio track");
    let long_audio_plan = eval_audio_plan(&project, "comp-long-vo").expect("eval long audio");
    assert!(
        mix_audio_plan(&project_dir, &project, &long_audio_plan).is_err(),
        ">10m timeline WITH explicit AudioTrack must still enforce MAX_AUDIO_MIX_SAMPLES"
    );
}
