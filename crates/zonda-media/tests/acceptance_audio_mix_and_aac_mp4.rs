use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, EXPORTS_DIR_NAME,
    MediaKind, Timeline, Track, TrackKind, Transform2D, eval_audio_plan, init_project_in_dir,
    sha256_file,
};
use zonda_media::{
    AudioEncodeConfig, ImportOptions, MAX_AUDIO_MIX_SAMPLES, MediaError, Mp4EncodeConfig,
    PcmMixClip, StereoPcmBuffer, TARGET_AUDIO_CHANNELS, TARGET_AUDIO_SAMPLE_RATE,
    decode_audio_pcm_48k_stereo, mix_audio_plan, mix_pcm_clips, open_project_h264_mp4_encoder,
    probe_audio, probe_video, sample_to_ticks, smart_media_import, ticks_to_sample_ceil,
    ticks_to_sample_floor,
};
use zonda_time::{FrameRate, Rational, Ticks};

/// Writes a valid uncompressed PCM 16-bit WAV file deterministically without spawning external tools.
fn write_sine_wav(path: &Path, sample_rate: u32, channels: u16, freq_hz: f64, amplitude: f64, duration_secs: f64) {
    let num_frames = (f64::from(sample_rate) * duration_secs).round() as usize;
    let total_samples = num_frames * usize::from(channels);
    let data_bytes = (total_samples * 2) as u32;
    let byte_rate = sample_rate * u32::from(channels) * 2;
    let block_align = channels * 2;

    let mut f = File::create(path).expect("create wav");
    f.write_all(b"RIFF").expect("riff");
    f.write_all(&(36u32 + data_bytes).to_le_bytes()).expect("chunk size");
    f.write_all(b"WAVE").expect("wave");
    f.write_all(b"fmt ").expect("fmt");
    f.write_all(&16u32.to_le_bytes()).expect("fmt len");
    f.write_all(&1u16.to_le_bytes()).expect("pcm format");
    f.write_all(&channels.to_le_bytes()).expect("channels");
    f.write_all(&sample_rate.to_le_bytes()).expect("sample rate");
    f.write_all(&byte_rate.to_le_bytes()).expect("byte rate");
    f.write_all(&block_align.to_le_bytes()).expect("block align");
    f.write_all(&16u16.to_le_bytes()).expect("bits per sample");
    f.write_all(b"data").expect("data");
    f.write_all(&data_bytes.to_le_bytes()).expect("data size");

    let two_pi = 2.0 * std::f64::consts::PI;
    for i in 0..num_frames {
        let t = (i as f64) / f64::from(sample_rate);
        let v = (two_pi * freq_hz * t).sin() * amplitude;
        let sample_i16 = (v.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
        for _ in 0..channels {
            f.write_all(&sample_i16.to_le_bytes()).expect("sample");
        }
    }
    f.sync_all().expect("sync wav");
}

fn make_solid_rgba_frame(width: u32, height: u32, frame_idx: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity((width as usize) * (height as usize) * 4);
    let r = ((frame_idx * 7) % 200 + 30) as u8;
    let g = 80u8;
    let b = 180u8.saturating_sub(((frame_idx * 3) % 120) as u8);
    for _ in 0..(width as usize * height as usize) {
        out.extend_from_slice(&[r, g, b, 255]);
    }
    out
}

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
fn audio_import_resample_multitrack_mix_clipping_protection_and_aac_mp4_mux() {
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, mut project) =
        init_project_in_dir(&tmp.path().join("av-proj"), "AV Mix", "2026-12-15T10:00:00Z")
            .expect("init project");

    // Verify exact integer tick <-> sample conversions at 48 kHz (zero float drift).
    let one_sec = Ticks::from_seconds(1).expect("1s");
    assert_eq!(
        ticks_to_sample_floor(one_sec, TARGET_AUDIO_SAMPLE_RATE).expect("48k floor"),
        48_000
    );
    assert_eq!(
        ticks_to_sample_ceil(one_sec, TARGET_AUDIO_SAMPLE_RATE).expect("48k ceil"),
        48_000
    );
    assert_eq!(
        sample_to_ticks(48_000, TARGET_AUDIO_SAMPLE_RATE).expect("sample to ticks"),
        one_sec
    );

    // 1. Create a 22_050 Hz mono WAV (tests resampling + upmixing) and a 48_000 Hz stereo WAV.
    let src_dir = tmp.path().join("sources");
    fs::create_dir_all(&src_dir).expect("mkdir sources");
    let wav_mono_22k = src_dir.join("tone_22k_mono.wav");
    let wav_stereo_48k = src_dir.join("tone_48k_stereo.wav");
    write_sine_wav(&wav_mono_22k, 22_050, 1, 440.0, 0.7, 1.0);
    write_sine_wav(&wav_stereo_48k, 48_000, 2, 880.0, 0.7, 1.0);

    let sha_a_before = sha256_file(&wav_mono_22k).expect("sha a before");
    let mtime_a_before = fs::metadata(&wav_mono_22k)
        .expect("meta a")
        .modified()
        .expect("mtime a");
    let sha_b_before = sha256_file(&wav_stereo_48k).expect("sha b before");
    let mtime_b_before = fs::metadata(&wav_stereo_48k)
        .expect("meta b")
        .modified()
        .expect("mtime b");

    // 2. Non-destructive Smart Media Import for audio assets.
    let audio_a = smart_media_import(&project_dir, &wav_mono_22k, "media-tone-a", ImportOptions::default())
        .expect("import 22k mono wav");
    assert_eq!(audio_a.kind, MediaKind::Audio);
    assert_eq!(audio_a.width, 0);
    assert_eq!(audio_a.height, 0);

    let audio_b = smart_media_import(&project_dir, &wav_stereo_48k, "media-tone-b", ImportOptions::default())
        .expect("import 48k stereo wav");
    assert_eq!(audio_b.kind, MediaKind::Audio);

    // 3. Create a synthetic video WITH attached AAC audio via our own encoder, then import it!
    let width = 128u32;
    let height = 96u32;
    let fps = FrameRate::FPS_30;
    let one_sec_frames = 30u64;
    let attached_tone = decode_audio_pcm_48k_stereo(&wav_stereo_48k).expect("decode stereo wav");
    assert_eq!(attached_tone.sample_rate, TARGET_AUDIO_SAMPLE_RATE);

    let seed_cfg =
        Mp4EncodeConfig::new(width, height, fps, one_sec_frames).with_audio(AudioEncodeConfig::stereo_48khz());
    let mut seed_enc =
        open_project_h264_mp4_encoder(&project_dir, "seed-video-with-audio.mp4", seed_cfg, None)
            .expect("open seed av encoder");
    for frame_idx in 0..one_sec_frames {
        let rgba = make_solid_rgba_frame(width, height, frame_idx);
        seed_enc.encode_rgba_frame(&rgba, frame_idx).expect("encode seed frame");
    }
    seed_enc
        .encode_audio_pcm_f32(&attached_tone.samples)
        .expect("encode seed audio");
    let seed_report = seed_enc.finish().expect("finish seed av");
    assert!(seed_report.audio_encoder_name.is_some());
    assert!(seed_report.audio_samples_encoded > 0);

    // Copy seed video into sources/ and import as Video SmartMedia.
    let src_video_with_audio = src_dir.join("clip_with_audio.mp4");
    fs::copy(&seed_report.output_path, &src_video_with_audio).expect("copy seed video");
    let video_media = smart_media_import(
        &project_dir,
        &src_video_with_audio,
        "media-video-av",
        ImportOptions::default(),
    )
    .expect("import video with audio");
    assert_eq!(video_media.kind, MediaKind::Video);

    project.media.insert(audio_a.id.clone(), audio_a);
    project.media.insert(audio_b.id.clone(), audio_b);
    project.media.insert(video_media.id.clone(), video_media);

    // 4. Build a 2.0s timed Composition:
    //    - Video clip with attached audio at [0.0s, 0.5s)
    //    - Audio Track 1: 22k mono clip at [0.0s, 0.7s) with gain 1.0 (overlaps video audio in [0.0s, 0.5s)!)
    //    - Pure silence gap at [0.7s, 1.3s)
    //    - Audio Track 2: 48k stereo clip at [1.3s, 2.0s) with gain 0.4
    let two_secs = Ticks::from_seconds(2).expect("2s");
    project.compositions.insert(
        "comp-mix".to_string(),
        Composition {
            id: "comp-mix".to_string(),
            name: "Multi-Track Mix".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width,
                    height,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: fps,
                    duration: two_secs,
                    tracks: vec![Track {
                        id: "track-v".to_string(),
                        name: "Video".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-v".to_string(),
                            name: "Video With Audio".to_string(),
                            media_id: "media-video-av".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: Ticks::from_millis(500).expect("500ms"),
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
    project
        .add_audio_track(
            "comp-mix",
            AudioTrack {
                id: "track-a1".to_string(),
                name: "Track A1".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![AudioClip {
                    id: "clip-a1".to_string(),
                    name: "Tone A".to_string(),
                    media_id: "media-tone-a".to_string(),
                    timeline_in: Ticks::ZERO,
                    duration: Ticks::from_millis(700).expect("700ms"),
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 1.0,
                    muted: false,
                }],
            },
        )
        .expect("add a1");
    project
        .add_audio_track(
            "comp-mix",
            AudioTrack {
                id: "track-a2".to_string(),
                name: "Track A2".to_string(),
                gain: 0.5,
                muted: false,
                clips: vec![AudioClip {
                    id: "clip-a2".to_string(),
                    name: "Tone B".to_string(),
                    media_id: "media-tone-b".to_string(),
                    timeline_in: Ticks::from_millis(1_300).expect("1300ms"),
                    duration: Ticks::from_millis(700).expect("700ms"),
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 0.8,
                    muted: false,
                }],
            },
        )
        .expect("add a2");

    // 5. Mix timeline to 48 kHz stereo PCM and verify clipping protection, active RMS, and silence RMS.
    let plan = eval_audio_plan(&project, "comp-mix").expect("eval audio plan");
    let mixed = mix_audio_plan(&project_dir, &project, &plan)
        .expect("mix audio plan")
        .expect("expected mixed audio");
    assert_eq!(mixed.sample_rate, TARGET_AUDIO_SAMPLE_RATE);
    assert_eq!(mixed.frame_count(), 96_000);
    assert!(mixed.samples.iter().all(|s| s.is_finite() && (-1.0..=1.0).contains(s)));

    let rms_overlap = mixed
        .rms_in_range(
            Ticks::from_millis(100).expect("100ms"),
            Ticks::from_millis(400).expect("400ms"),
        )
        .expect("rms overlap");
    let rms_solo_a = mixed
        .rms_in_range(
            Ticks::from_millis(520).expect("520ms"),
            Ticks::from_millis(680).expect("680ms"),
        )
        .expect("rms solo a");
    let rms_silence = mixed
        .rms_in_range(
            Ticks::from_millis(800).expect("800ms"),
            Ticks::from_millis(1_200).expect("1200ms"),
        )
        .expect("rms silence");
    let rms_quiet_b = mixed
        .rms_in_range(
            Ticks::from_millis(1_400).expect("1400ms"),
            Ticks::from_millis(1_900).expect("1900ms"),
        )
        .expect("rms quiet b");

    assert!(rms_overlap > rms_solo_a * 1.1, "overlap with video-attached audio ({rms_overlap}) should exceed solo track ({rms_solo_a})");
    assert!(rms_solo_a > 0.3, "active span RMS ({rms_solo_a}) should be non-zero");
    assert!(rms_silence < 1e-6, "silence gap RMS ({rms_silence}) should be exact zero in PCM mix");
    assert!(rms_quiet_b > 0.1 && rms_quiet_b < rms_solo_a * 0.65, "gain-attenuated span ({rms_quiet_b}) should be quieter than unity span ({rms_solo_a})");

    // 6. Mux mixed 48 kHz stereo PCM into an H.264 + AAC MP4 and probe both streams!
    let total_frames = 60u64;
    let out_cfg =
        Mp4EncodeConfig::new(width, height, fps, total_frames).with_audio(AudioEncodeConfig::stereo_48khz());
    let mut enc = open_project_h264_mp4_encoder(&project_dir, "mixed-av.mp4", out_cfg, None)
        .expect("open av mp4 encoder");
    for frame_idx in 0..total_frames {
        let rgba = make_solid_rgba_frame(width, height, frame_idx);
        enc.encode_rgba_frame(&rgba, frame_idx).expect("encode frame");
    }
    enc.encode_audio_pcm_f32(&mixed.samples)
        .expect("encode mixed pcm");
    let report = enc.finish().expect("finish mixed mp4");
    assert!(report.output_path.starts_with(project_dir.join(EXPORTS_DIR_NAME)));

    let vprobe = probe_video(&report.output_path).expect("probe video");
    let aprobe = probe_audio(&report.output_path).expect("probe audio");
    assert_eq!(vprobe.codec_name, "h264");
    assert_eq!(vprobe.frame_count, total_frames);
    assert_eq!(aprobe.codec_name, "aac");
    assert_eq!(aprobe.sample_rate, TARGET_AUDIO_SAMPLE_RATE);
    assert_eq!(aprobe.channels, TARGET_AUDIO_CHANNELS);

    let max_sync_delta = Ticks::from_millis(50).expect("50ms").as_i64();
    let sync_delta = (aprobe.duration.as_i64() - vprobe.duration.as_i64()).abs();
    assert!(
        sync_delta <= max_sync_delta,
        "audio duration ({}t) and video duration ({}t) differ by {}t (> 50ms)",
        aprobe.duration.as_i64(),
        vprobe.duration.as_i64(),
        sync_delta
    );

    // Decode AAC stream back to PCM and confirm active vs silence energy survived AAC encode/decode.
    let decoded_aac = decode_audio_pcm_48k_stereo(&report.output_path).expect("decode exported aac");
    assert_eq!(decoded_aac.sample_rate, TARGET_AUDIO_SAMPLE_RATE);
    let aac_active_1 = decoded_aac
        .rms_in_range(
            Ticks::from_millis(100).expect("100ms"),
            Ticks::from_millis(600).expect("600ms"),
        )
        .expect("aac active 1");
    let aac_silence = decoded_aac
        .rms_in_range(
            Ticks::from_millis(800).expect("800ms"),
            Ticks::from_millis(1_200).expect("1200ms"),
        )
        .expect("aac silence");
    let aac_active_2 = decoded_aac
        .rms_in_range(
            Ticks::from_millis(1_400).expect("1400ms"),
            Ticks::from_millis(1_900).expect("1900ms"),
        )
        .expect("aac active 2");
    assert!(aac_active_1 > 0.2, "decoded AAC active 1 RMS ({aac_active_1}) too low");
    assert!(aac_silence < 0.01, "decoded AAC silence gap RMS ({aac_silence}) too high");
    assert!(aac_active_2 > 0.1, "decoded AAC active 2 RMS ({aac_active_2}) too low");
    assert!(aac_active_2 < aac_active_1, "decoded AAC attenuated clip should have lower RMS");

    // 7. Verify source audio files were NEVER mutated.
    assert_eq!(sha256_file(&wav_mono_22k).expect("sha a after"), sha_a_before);
    assert_eq!(
        fs::metadata(&wav_mono_22k).expect("meta a after").modified().expect("mtime a after"),
        mtime_a_before
    );
    assert_eq!(sha256_file(&wav_stereo_48k).expect("sha b after"), sha_b_before);
    assert_eq!(
        fs::metadata(&wav_stereo_48k).expect("meta b after").modified().expect("mtime b after"),
        mtime_b_before
    );
}

#[test]
fn adversarial_audio_mixer_protects_against_clipping_nan_inf_bounds_and_invalid_media() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. Hot overlapping clips + non-finite input samples produce finite output strictly within [-1.0, 1.0].
    let mut hot_samples = vec![0.95_f32; 4_800 * 2];
    hot_samples[10] = f32::NAN;
    hot_samples[11] = f32::INFINITY;
    hot_samples[12] = f32::NEG_INFINITY;
    let hot_buf = StereoPcmBuffer {
        sample_rate: TARGET_AUDIO_SAMPLE_RATE,
        samples: hot_samples,
    };
    let hundred_ms = Ticks::from_millis(100).expect("100ms");
    let mixed_hot = mix_pcm_clips(
        hundred_ms,
        &[
            PcmMixClip {
                pcm: &hot_buf,
                timeline_in: Ticks::ZERO,
                duration: hundred_ms,
                source_in: Ticks::ZERO,
                playback_rate: Rational::ONE,
                gain: 4.0,
            },
            PcmMixClip {
                pcm: &hot_buf,
                timeline_in: Ticks::ZERO,
                duration: hundred_ms,
                source_in: Ticks::ZERO,
                playback_rate: Rational::ONE,
                gain: 4.0,
            },
        ],
    )
    .expect("clipping-protected mix");
    assert!(mixed_hot.samples.iter().all(|s| s.is_finite() && (-1.0..=1.0).contains(s)));
    assert!(mixed_hot.peak_abs() <= 1.0);
    assert!(mixed_hot.peak_abs() > 0.95, "limiter should preserve loudness without collapsing signal");

    // 2. Invalid gain (NaN / Inf / negative) in mix_pcm_clips is rejected cleanly.
    for bad_gain in [f32::NAN, f32::INFINITY, -0.5] {
        let res = mix_pcm_clips(
            hundred_ms,
            &[PcmMixClip {
                pcm: &hot_buf,
                timeline_in: Ticks::ZERO,
                duration: hundred_ms,
                source_in: Ticks::ZERO,
                playback_rate: Rational::ONE,
                gain: bad_gain,
            }],
        );
        assert!(res.is_err(), "bad gain {bad_gain} must be rejected");
    }

    // 3. Unbounded duration exceeding MAX_AUDIO_MIX_SAMPLES fails before allocation.
    let huge_ticks = sample_to_ticks(MAX_AUDIO_MIX_SAMPLES + 1_000, TARGET_AUDIO_SAMPLE_RATE)
        .expect("huge ticks");
    assert!(mix_pcm_clips(huge_ticks, &[]).is_err());

    // 4. Probing a video-only MP4 for audio returns NoAudioStream cleanly.
    let video_only = fixture_bt709_mp4();
    let probe_err = probe_audio(&video_only).expect_err("video-only MP4 has no audio stream");
    assert!(matches!(probe_err, MediaError::NoAudioStream { .. }));

    // 5. Corrupt / empty audio file and path traversal fail cleanly without panic.
    let corrupt_path = tmp.path().join("corrupt.wav");
    fs::write(&corrupt_path, b"not-a-valid-wav-file").expect("write corrupt");
    assert!(probe_audio(&corrupt_path).is_err());
    assert!(decode_audio_pcm_48k_stereo(&corrupt_path).is_err());
    assert!(probe_audio(Path::new("../escape.wav")).is_err());

    // 6. Calling encode_audio_pcm_f32 with odd sample length or NaN fails cleanly and cleans up staging.
    let (project_dir, _) =
        init_project_in_dir(&tmp.path().join("adv-av-enc"), "Adv AV Enc", "2026-12-15T10:00:00Z")
            .expect("init");
    let cfg = Mp4EncodeConfig::new(64, 64, FrameRate::FPS_30, 5)
        .with_audio(AudioEncodeConfig::stereo_48khz());
    let mut enc = open_project_h264_mp4_encoder(&project_dir, "bad-pcm.mp4", cfg, None)
        .expect("open encoder");
    assert!(enc.encode_audio_pcm_f32(&[0.0, 0.0, 0.0]).is_err(), "odd stereo length must fail");
    drop(enc);
    let exports_dir = project_dir.join(EXPORTS_DIR_NAME);
    assert!(!exports_dir.join("bad-pcm.mp4").exists());
    assert!(fs::read_dir(&exports_dir).expect("read exports").next().is_none());
}
