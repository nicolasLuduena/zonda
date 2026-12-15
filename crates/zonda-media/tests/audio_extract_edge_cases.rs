use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zonda_doc::sha256_file;
use zonda_media::{
    MediaError, WHISPER_AUDIO_CHANNELS, WHISPER_AUDIO_SAMPLE_RATE, extract_audio_to_wav,
    extract_audio_to_wav_with_limit,
};
use zonda_time::Ticks;

fn write_stereo_44100_wav(path: &Path, duration_ms: u32) {
    let sample_rate: u32 = 44_100;
    let channels: u16 = 2;
    let bits_per_sample: u16 = 16;
    let frames = (sample_rate * duration_ms) / 1000;
    let data_bytes = frames * u32::from(channels) * 2;
    let block_align = channels * (bits_per_sample / 8);
    let byte_rate = sample_rate * u32::from(block_align);
    let riff_size = 36 + data_bytes;

    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&channels.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&block_align.to_le_bytes());
    buf.extend_from_slice(&bits_per_sample.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());

    for i in 0..frames {
        let sample = ((i as f32 * 0.05).sin() * 8000.0) as i16;
        buf.extend_from_slice(&sample.to_le_bytes());
        buf.extend_from_slice(&sample.to_le_bytes());
    }
    fs::write(path, buf).expect("write stereo 44.1kHz wav");
}

#[test]
fn resamples_stereo_44100_wav_to_mono_16000_without_mutating_source_and_enforces_limit() {
    let tmp = TempDir::new().expect("tempdir");
    let src = tmp.path().join("stereo.wav");
    write_stereo_44100_wav(&src, 500);

    let sha_before = sha256_file(&src).expect("sha before");
    let dst = tmp.path().join("out").join("mono16k.wav");

    let report = extract_audio_to_wav(&src, &dst).expect("extract wav");
    assert_eq!(report.sample_rate, WHISPER_AUDIO_SAMPLE_RATE);
    assert_eq!(report.channels, WHISPER_AUDIO_CHANNELS);
    assert!(
        (7_500..=8_500).contains(&report.sample_count),
        "expected ~8000 samples for 500ms at 16kHz, got {}",
        report.sample_count
    );
    assert!(report.duration > Ticks::ZERO);
    assert_eq!(sha256_file(&src).expect("sha after"), sha_before);

    // Enforcing a tight PCM byte limit must fail cleanly and leave no leftover `.tmp` files.
    let limited_dir = tmp.path().join("limited");
    let limited_dst = limited_dir.join("too_small.wav");
    let err = extract_audio_to_wav_with_limit(&src, &limited_dst, 256)
        .expect_err("byte limit must reject oversized audio");
    assert!(matches!(err, MediaError::AudioLimitExceeded { .. }));
    assert!(!limited_dst.exists());
    let leftover_tmps: Vec<_> = fs::read_dir(&limited_dir)
        .expect("read limited dir")
        .filter_map(Result::ok)
        .collect();
    assert!(
        leftover_tmps.is_empty(),
        "temp wav file must be cleaned up on limit error: {leftover_tmps:?}"
    );
}

#[test]
fn rejects_traversal_empty_and_corrupt_audio_inputs() {
    let tmp = TempDir::new().expect("tempdir");
    assert!(
        extract_audio_to_wav(Path::new("../escape.wav"), &tmp.path().join("a.wav")).is_err()
    );
    assert!(
        extract_audio_to_wav(&tmp.path().join("a.wav"), Path::new("../escape.wav")).is_err()
    );

    let empty = tmp.path().join("empty.wav");
    fs::write(&empty, b"").expect("write empty");
    assert!(extract_audio_to_wav(&empty, &tmp.path().join("out.wav")).is_err());

    let corrupt = tmp.path().join("corrupt.wav");
    fs::write(&corrupt, b"not an audio file at all").expect("write corrupt");
    assert!(extract_audio_to_wav(&corrupt, &tmp.path().join("out.wav")).is_err());
}
