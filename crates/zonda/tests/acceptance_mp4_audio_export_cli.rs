use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;
use zonda_doc::{
    AudioClip, AudioTrack, Clip, ColorRgba, Composition, CompositionKind, Deliverable,
    EXPORTS_DIR_NAME, ExportFormat, Timeline, Track, TrackKind, Transform2D, load_project_dir,
    save_project_dir, sha256_file,
};
use zonda_media::{
    ExportJobState, TARGET_AUDIO_CHANNELS, TARGET_AUDIO_SAMPLE_RATE, decode_audio_pcm_48k_stereo,
    probe_audio, probe_video,
};
use zonda_time::{FrameRate, Rational, Ticks};

fn zonda_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zonda")
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda sits two levels below repo root")
        .to_path_buf()
}

fn fixture_bt709_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_bt709_quads.mp4")
}

fn run_zonda(args: &[&str], config_dir: &Path, projects_dir: &Path) -> Output {
    Command::new(zonda_bin())
        .args(args)
        .env("ZONDA_CONFIG_DIR", config_dir)
        .env("ZONDA_PROJECTS_DIR", projects_dir)
        .env("ZONDA_RUNTIME_DIR", config_dir.join("runtime"))
        .output()
        .expect("execute zonda binary")
}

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

#[test]
fn cli_export_mp4_mixes_two_audio_clips_with_silence_gap_and_gain_syncs_aac_and_preserves_sources()
{
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let project_dir = tmp.path().join("v4-av-export");
    let proj_str = project_dir.to_string_lossy().to_string();

    // Prepare isolated source media files so we can verify SHA-256 and mtime immutability.
    let src_dir = tmp.path().join("sources");
    fs::create_dir_all(&src_dir).expect("mkdir sources");
    let src_video = src_dir.join("bt709_quads.mp4");
    let src_audio_1 = src_dir.join("voice_44k_mono.wav");
    let src_audio_2 = src_dir.join("bed_48k_stereo.wav");
    fs::copy(fixture_bt709_mp4(), &src_video).expect("copy video fixture");
    write_sine_wav(&src_audio_1, 44_100, 1, 440.0, 0.75, 1.0);
    write_sine_wav(&src_audio_2, 48_000, 2, 660.0, 0.75, 1.0);

    let video_sha_before = sha256_file(&src_video).expect("video sha before");
    let video_mtime_before = fs::metadata(&src_video).expect("video meta").modified().expect("mtime");
    let a1_sha_before = sha256_file(&src_audio_1).expect("a1 sha before");
    let a1_mtime_before = fs::metadata(&src_audio_1).expect("a1 meta").modified().expect("mtime");
    let a2_sha_before = sha256_file(&src_audio_2).expect("a2 sha before");
    let a2_mtime_before = fs::metadata(&src_audio_2).expect("a2 meta").modified().expect("mtime");

    // 1. Create project and import video + both audio files via CLI.
    let new_out = run_zonda(
        &["project", "new", "V4 Audio Export", "--dir", &proj_str],
        &config_dir,
        &projects_dir,
    );
    assert!(
        new_out.status.success(),
        "project new failed: {}",
        String::from_utf8_lossy(&new_out.stderr)
    );

    for (path, id) in [
        (&src_video, "media-video"),
        (&src_audio_1, "media-audio-1"),
        (&src_audio_2, "media-audio-2"),
    ] {
        let out = run_zonda(
            &[
                "import",
                path.to_string_lossy().as_ref(),
                "--project",
                &proj_str,
                "--id",
                id,
            ],
            &config_dir,
            &projects_dir,
        );
        assert!(
            out.status.success(),
            "import `{id}` failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // 2. Author a 2.0s timed Composition with video + two audio clips separated by a silence gap,
    //    distinct gains, plus a muted clip during the silence gap.
    let (canonical_dir, mut project) = load_project_dir(&project_dir).expect("load project");
    let one_sec = Ticks::from_seconds(1).expect("1s");
    let two_secs = Ticks::from_seconds(2).expect("2s");
    project.compositions.insert(
        "comp-av".to_string(),
        Composition {
            id: "comp-av".to_string(),
            name: "Video + Multi-Track Audio".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(0, 0, 0, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: two_secs,
                    tracks: vec![Track {
                        id: "track-video".to_string(),
                        name: "Main Video".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![
                            Clip {
                                id: "clip-v1".to_string(),
                                name: "Part 1".to_string(),
                                media_id: "media-video".to_string(),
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
                            },
                            Clip {
                                id: "clip-v2".to_string(),
                                name: "Part 2".to_string(),
                                media_id: "media-video".to_string(),
                                timeline_in: one_sec,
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
                            },
                        ],
                    }],
                },
            },
        },
    );

    project
        .add_audio_track(
            "comp-av",
            AudioTrack {
                id: "track-audio-1".to_string(),
                name: "Primary Audio".to_string(),
                gain: 1.0,
                muted: false,
                clips: vec![
                    AudioClip {
                        id: "clip-audio-1".to_string(),
                        name: "Active Clip 1".to_string(),
                        media_id: "media-audio-1".to_string(),
                        timeline_in: Ticks::ZERO,
                        duration: Ticks::from_millis(700).expect("700ms"),
                        source_in: Ticks::ZERO,
                        playback_rate: Rational::ONE,
                        gain: 1.0,
                        muted: false,
                    },
                    AudioClip {
                        id: "clip-audio-muted-gap".to_string(),
                        name: "Muted During Gap".to_string(),
                        media_id: "media-audio-1".to_string(),
                        timeline_in: Ticks::from_millis(750).expect("750ms"),
                        duration: Ticks::from_millis(500).expect("500ms"),
                        source_in: Ticks::ZERO,
                        playback_rate: Rational::ONE,
                        gain: 1.0,
                        muted: true,
                    },
                ],
            },
        )
        .expect("add audio track 1");

    project
        .add_audio_track(
            "comp-av",
            AudioTrack {
                id: "track-audio-2".to_string(),
                name: "Secondary Audio".to_string(),
                gain: 0.5,
                muted: false,
                clips: vec![AudioClip {
                    id: "clip-audio-2".to_string(),
                    name: "Attenuated Clip 2".to_string(),
                    media_id: "media-audio-2".to_string(),
                    timeline_in: Ticks::from_millis(1_300).expect("1300ms"),
                    duration: Ticks::from_millis(700).expect("700ms"),
                    source_in: Ticks::ZERO,
                    playback_rate: Rational::ONE,
                    gain: 0.7,
                    muted: false,
                }],
            },
        )
        .expect("add audio track 2");

    project.deliverables.insert(
        "deliv-av".to_string(),
        Deliverable {
            id: "deliv-av".to_string(),
            name: "Master AV MP4".to_string(),
            composition_id: "comp-av".to_string(),
            format: ExportFormat::Mp4,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save project");

    // 3. Export MP4 via `zonda export --mp4 --json`.
    let export_out = run_zonda(
        &[
            "export",
            "--mp4",
            "--project",
            &proj_str,
            "--deliverable",
            "deliv-av",
            "--out",
            "master-av.mp4",
            "--json",
        ],
        &config_dir,
        &projects_dir,
    );
    assert!(
        export_out.status.success(),
        "zonda export --mp4 failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&export_out.stdout),
        String::from_utf8_lossy(&export_out.stderr)
    );

    let stdout_json: serde_json::Value =
        serde_json::from_slice(&export_out.stdout).expect("parse export json");
    assert_eq!(stdout_json["frames_encoded"], 60);
    assert_eq!(
        serde_json::from_value::<ExportJobState>(stdout_json["progress"]["state"].clone())
            .expect("state"),
        ExportJobState::Completed
    );

    let mp4_path = canonical_dir.join(EXPORTS_DIR_NAME).join("master-av.mp4");
    assert!(mp4_path.is_file(), "expected MP4 at {}", mp4_path.display());

    // 4. Probe exported MP4 for valid H.264 video + AAC audio and verify A/V duration sync <= 50ms.
    let vprobe = probe_video(&mp4_path).expect("probe video stream");
    let aprobe = probe_audio(&mp4_path).expect("probe audio stream");
    assert_eq!(vprobe.codec_name, "h264");
    assert_eq!(vprobe.width, 128);
    assert_eq!(vprobe.height, 96);
    assert_eq!(vprobe.frame_count, 60);

    assert_eq!(aprobe.codec_name, "aac");
    assert_eq!(aprobe.sample_rate, TARGET_AUDIO_SAMPLE_RATE);
    assert_eq!(aprobe.channels, TARGET_AUDIO_CHANNELS);

    let max_sync_delta = Ticks::from_millis(50).expect("50ms").as_i64();
    let duration_delta = (aprobe.duration.as_i64() - vprobe.duration.as_i64()).abs();
    assert!(
        duration_delta <= max_sync_delta,
        "AAC duration ({}t) differs from H.264 duration ({}t) by {}t (> 50ms)",
        aprobe.duration.as_i64(),
        vprobe.duration.as_i64(),
        duration_delta
    );

    // 5. Decode PCM from the exported MP4 and confirm active vs silence RMS energy + gain scaling.
    let pcm = decode_audio_pcm_48k_stereo(&mp4_path).expect("decode exported AAC PCM");
    assert_eq!(pcm.sample_rate, TARGET_AUDIO_SAMPLE_RATE);

    let rms_active_1 = pcm
        .rms_in_range(
            Ticks::from_millis(100).expect("100ms"),
            Ticks::from_millis(600).expect("600ms"),
        )
        .expect("rms active 1");
    let rms_silence = pcm
        .rms_in_range(
            Ticks::from_millis(800).expect("800ms"),
            Ticks::from_millis(1_200).expect("1200ms"),
        )
        .expect("rms silence");
    let rms_active_2 = pcm
        .rms_in_range(
            Ticks::from_millis(1_400).expect("1400ms"),
            Ticks::from_millis(1_900).expect("1900ms"),
        )
        .expect("rms active 2");

    assert!(rms_active_1 > 0.25, "active span 1 RMS ({rms_active_1}) should be strongly non-zero");
    assert!(rms_silence < 0.01, "silence span RMS ({rms_silence}) should be near-zero");
    assert!(rms_active_2 > 0.08, "active span 2 RMS ({rms_active_2}) should be non-zero");
    assert!(
        rms_active_2 < rms_active_1 * 0.6,
        "gain-attenuated span 2 RMS ({rms_active_2}) should be significantly lower than span 1 ({rms_active_1})"
    );

    // 6. Verify all source media SHA-256 checksums and mtimes remain identical.
    assert_eq!(sha256_file(&src_video).expect("video sha after"), video_sha_before);
    assert_eq!(fs::metadata(&src_video).expect("video meta").modified().expect("mtime"), video_mtime_before);
    assert_eq!(sha256_file(&src_audio_1).expect("a1 sha after"), a1_sha_before);
    assert_eq!(fs::metadata(&src_audio_1).expect("a1 meta").modified().expect("mtime"), a1_mtime_before);
    assert_eq!(sha256_file(&src_audio_2).expect("a2 sha after"), a2_sha_before);
    assert_eq!(fs::metadata(&src_audio_2).expect("a2 meta").modified().expect("mtime"), a2_mtime_before);
}
