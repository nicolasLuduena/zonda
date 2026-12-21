#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use zonda_doc::sha256_bytes;

const EMBEDDED_AV_MP4_FIXTURE: &[u8] = include_bytes!("../../../../tests/fixtures/p5_av_sample.mp4");
const EMBEDDED_VIDEO_ONLY_MP4_FIXTURE: &[u8] =
    include_bytes!("../../../../tests/fixtures/v1_bt709_quads.mp4");
const WAV_SAMPLE_RATE: u32 = 48_000;
const WAV_CHANNELS: u16 = 2;
const WAV_BITS_PER_SAMPLE: u16 = 16;
const MAX_GENERATED_WAV_MS: u64 = 60_000;
const MAX_CORRUPT_BYTES: usize = 4 * 1024 * 1024;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, message)) => {
            let _ = writeln!(io::stderr(), "{message}");
            ExitCode::from(code)
        }
    }
}

fn synth_stereo_wav_48khz(duration_ms: u64, freq_hz: f64) -> Result<Vec<u8>, (u8, String)> {
    if duration_ms == 0 || duration_ms > MAX_GENERATED_WAV_MS {
        return Err((
            2,
            format!("--generate-wav-ms must be within 1..={MAX_GENERATED_WAV_MS}"),
        ));
    }
    let frame_count_u64 = (u64::from(WAV_SAMPLE_RATE).saturating_mul(duration_ms)) / 1000;
    let frame_count = u32::try_from(frame_count_u64)
        .map_err(|_| (2, "generated WAV frame count overflows u32".to_string()))?;
    let bytes_per_sample = u32::from(WAV_BITS_PER_SAMPLE / 8);
    let block_align = WAV_CHANNELS.saturating_mul(WAV_BITS_PER_SAMPLE / 8);
    let byte_rate = WAV_SAMPLE_RATE
        .saturating_mul(u32::from(WAV_CHANNELS))
        .saturating_mul(bytes_per_sample);
    let data_bytes = frame_count.saturating_mul(u32::from(block_align));
    let riff_size = 36u32.saturating_add(data_bytes);

    let total_len = usize::try_from(44u32.saturating_add(data_bytes))
        .map_err(|_| (2, "generated WAV byte size overflows usize".to_string()))?;
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&WAV_CHANNELS.to_le_bytes());
    out.extend_from_slice(&WAV_SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&WAV_BITS_PER_SAMPLE.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    let amplitude = 16_000.0_f64;
    for i in 0..frame_count {
        let t = f64::from(i) / f64::from(WAV_SAMPLE_RATE);
        let sample = (amplitude * (2.0 * std::f64::consts::PI * freq_hz * t).sin()).round() as i16;
        let sample_bytes = sample.to_le_bytes();
        out.extend_from_slice(&sample_bytes);
        out.extend_from_slice(&sample_bytes);
    }

    Ok(out)
}

fn write_output(out_path: &Option<PathBuf>, bytes: &[u8]) -> Result<(), (u8, String)> {
    match out_path {
        Some(path) => {
            fs::write(path, bytes)
                .map_err(|e| (1, format!("failed to write {}: {e}", path.display())))?;
        }
        None => {
            let mut stdout = io::stdout().lock();
            stdout
                .write_all(bytes)
                .map_err(|e| (1, format!("failed to write stdout: {e}")))?;
            stdout
                .flush()
                .map_err(|e| (1, format!("failed to flush stdout: {e}")))?;
        }
    }
    Ok(())
}

fn run() -> Result<(), (u8, String)> {
    let mut args = env::args_os().skip(1);
    let mut out_path: Option<PathBuf> = None;
    let mut input_image_path: Option<PathBuf> = None;
    let mut hint_json: Option<String> = None;
    let mut write_hint_to: Option<PathBuf> = None;
    let mut fixture_path: Option<PathBuf> = None;
    let mut mask_path: Option<PathBuf> = None;
    let mut mode: Option<String> = None;
    let mut require_mode: Option<String> = None;
    let mut embedded_fixture: Option<&'static [u8]> = None;
    let mut reference_image_path: Option<PathBuf> = None;
    let mut end_frame_path: Option<PathBuf> = None;
    let mut sleep_ms: u64 = 0;
    let mut emit_progress = false;
    let mut require_env: Vec<(String, String)> = Vec::new();
    let mut require_env_sha256: Vec<(String, String)> = Vec::new();
    let mut oversized_bytes: Option<usize> = None;
    let mut invalid_output: Option<String> = None;
    let mut should_fail = false;
    let mut inline_text: Option<String> = None;
    let mut text_file_path: Option<PathBuf> = None;
    let mut require_text_contains: Vec<String> = Vec::new();
    let mut generate_wav_ms: Option<u64> = None;
    let mut corrupt_bytes: Option<usize> = None;

    while let Some(arg) = args.next() {
        let Some(flag) = arg.to_str() else {
            return Err((
                2,
                "non-UTF-8 flag passed to zonda-mock-media-tool".to_string(),
            ));
        };
        match flag {
            "--out" | "--output-path" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, format!("missing value for {flag}")))?;
                out_path = Some(PathBuf::from(value));
            }
            "--input-image" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --input-image".to_string()))?;
                input_image_path = Some(PathBuf::from(value));
            }
            "--hint-json" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --hint-json".to_string()))?;
                hint_json = Some(value.to_string_lossy().into_owned());
            }
            "--write-hint-to" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --write-hint-to".to_string()))?;
                write_hint_to = Some(PathBuf::from(value));
            }
            "--fixture" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --fixture".to_string()))?;
                fixture_path = Some(PathBuf::from(value));
            }
            "--mask" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --mask".to_string()))?;
                mask_path = Some(PathBuf::from(value));
            }
            "--mode" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --mode".to_string()))?;
                mode = Some(value.to_string_lossy().into_owned());
            }
            "--require-mode" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --require-mode".to_string()))?;
                require_mode = Some(value.to_string_lossy().into_owned());
            }
            "--seed" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --seed".to_string()))?;
                let text = value.to_string_lossy();
                if !text.is_empty() && text != "null" && text.parse::<u64>().is_err() {
                    return Err((2, "invalid --seed u64".to_string()));
                }
            }
            "--generate-mp4" => {
                embedded_fixture = Some(EMBEDDED_AV_MP4_FIXTURE);
            }
            "--generate-mp4-video-only" => {
                embedded_fixture = Some(EMBEDDED_VIDEO_ONLY_MP4_FIXTURE);
            }
            "--prompt"
            | "--negative-prompt"
            | "--width"
            | "--height"
            | "--aspect-ratio"
            | "--duration-secs"
            | "--reference-paths" => {
                let _ = args
                    .next()
                    .ok_or_else(|| (2, format!("missing value for {flag}")))?;
            }
            "--invalid-output" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --invalid-output".to_string()))?;
                invalid_output = Some(value.to_string_lossy().into_owned());
            }
            "--text" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --text".to_string()))?;
                inline_text = Some(value.to_string_lossy().into_owned());
            }
            "--text-file" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --text-file".to_string()))?;
                text_file_path = Some(PathBuf::from(value));
            }
            "--require-text-contains" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --require-text-contains".to_string()))?;
                require_text_contains.push(value.to_string_lossy().into_owned());
            }
            "--language" => {
                let _ = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --language".to_string()))?;
            }
            "--voice-id" => {
                let _ = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --voice-id".to_string()))?;
            }
            "--speed" => {
                let _ = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --speed".to_string()))?;
            }
            "--generate-wav-ms" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --generate-wav-ms".to_string()))?;
                let parsed = value
                    .to_string_lossy()
                    .parse::<u64>()
                    .map_err(|_| (2, "invalid --generate-wav-ms integer".to_string()))?;
                generate_wav_ms = Some(parsed);
            }
            "--corrupt-bytes" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --corrupt-bytes".to_string()))?;
                let parsed = value
                    .to_string_lossy()
                    .parse::<usize>()
                    .map_err(|_| (2, "invalid --corrupt-bytes integer".to_string()))?;
                if parsed > MAX_CORRUPT_BYTES {
                    return Err((
                        2,
                        format!("--corrupt-bytes exceeds limit ({MAX_CORRUPT_BYTES})"),
                    ));
                }
                corrupt_bytes = Some(parsed);
            }
            "--reference-image" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --reference-image".to_string()))?;
                if !value.is_empty() {
                    reference_image_path = Some(PathBuf::from(value));
                }
            }
            "--end-frame" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --end-frame".to_string()))?;
                if !value.is_empty() {
                    end_frame_path = Some(PathBuf::from(value));
                }
            }
            "--sleep-ms" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --sleep-ms".to_string()))?;
                sleep_ms = value
                    .to_string_lossy()
                    .parse::<u64>()
                    .map_err(|_| (2, "invalid --sleep-ms integer".to_string()))?;
            }
            "--progress" => {
                emit_progress = true;
            }
            "--require-env" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --require-env".to_string()))?;
                let text = value.to_string_lossy().into_owned();
                let (k, v) = text
                    .split_once('=')
                    .ok_or_else(|| (2, "--require-env expects KEY=VALUE".to_string()))?;
                require_env.push((k.to_string(), v.to_string()));
            }
            "--require-env-sha256" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --require-env-sha256".to_string()))?;
                let text = value.to_string_lossy().into_owned();
                let (k, hex) = text
                    .split_once('=')
                    .ok_or_else(|| (2, "--require-env-sha256 expects KEY=HEX".to_string()))?;
                require_env_sha256.push((k.to_string(), hex.to_ascii_lowercase()));
            }
            "--oversized-bytes" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --oversized-bytes".to_string()))?;
                let parsed = value
                    .to_string_lossy()
                    .parse::<usize>()
                    .map_err(|_| (2, "invalid --oversized-bytes integer".to_string()))?;
                oversized_bytes = Some(parsed);
            }
            "--fail" => {
                should_fail = true;
            }
            other => {
                return Err((2, format!("unexpected argument: {other}")));
            }
        }
    }

    if let Some(ref inp) = input_image_path {
        let meta = fs::metadata(inp)
            .map_err(|e| (3, format!("failed to stat --input-image {}: {e}", inp.display())))?;
        if !meta.is_file() || meta.len() == 0 {
            return Err((3, format!("--input-image {} is not a non-empty file", inp.display())));
        }
    }

    if let Some(ref mask) = mask_path {
        let mask_bytes = fs::read(mask)
            .map_err(|e| (3, format!("failed to read --mask {}: {e}", mask.display())))?;
        if !mask_bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err((3, format!("--mask {} is not a valid PNG", mask.display())));
        }
    }

    if let Some(ref expected) = require_mode {
        match mode.as_deref() {
            Some(actual) if actual == expected => {}
            other => {
                return Err((
                    3,
                    format!("--mode `{other:?}` did not match --require-mode `{expected}`"),
                ));
            }
        }
    }

    for (key, expected) in &require_env {
        let actual = env::var(key).map_err(|_| (3, format!("missing required env `{key}`")))?;
        if &actual != expected {
            return Err((3, format!("env `{key}` did not match expected value")));
        }
    }

    for (key, expected_sha) in &require_env_sha256 {
        let actual = env::var(key).map_err(|_| (3, format!("missing required env `{key}`")))?;
        let actual_sha = sha256_bytes(actual.as_bytes());
        if &actual_sha != expected_sha {
            return Err((
                3,
                format!("env `{key}` SHA-256 did not match expected digest"),
            ));
        }
    }

    // Verify optional reference/end-frame paths exist read-only without mutating them.
    for (label, opt_path) in [
        ("reference image", reference_image_path.as_ref()),
        ("end frame", end_frame_path.as_ref()),
    ] {
        if let Some(p) = opt_path {
            let meta = fs::metadata(p).map_err(|e| {
                (
                    3,
                    format!("failed to read {label} `{}`: {e}", p.display()),
                )
            })?;
            if !meta.is_file() || meta.len() == 0 {
                return Err((
                    3,
                    format!("{label} `{}` is not a non-empty regular file", p.display()),
                ));
            }
        }
    }

    let resolved_text = match (&inline_text, &text_file_path) {
        (Some(t), _) => Some(t.clone()),
        (None, Some(path)) => {
            let content = fs::read_to_string(path)
                .map_err(|e| (3, format!("failed to read --text-file {}: {e}", path.display())))?;
            Some(content)
        }
        (None, None) => None,
    };

    for expected_substr in &require_text_contains {
        let Some(ref text) = resolved_text else {
            return Err((
                3,
                format!("--require-text-contains `{expected_substr}` requires --text or --text-file"),
            ));
        };
        if !text.contains(expected_substr.as_str()) {
            return Err((
                3,
                format!("input text did not contain required substring `{expected_substr}`"),
            ));
        }
    }

    if let Some(input_path) = &input_image_path {
        let file = fs::File::open(input_path).map_err(|e| {
            (
                3,
                format!("failed to open input image {}: {e}", input_path.display()),
            )
        })?;
        let meta = file.metadata().map_err(|e| {
            (
                3,
                format!("failed to stat input image {}: {e}", input_path.display()),
            )
        })?;
        if !meta.is_file() || meta.len() == 0 {
            return Err((3, "input image must be a non-empty regular file".to_string()));
        }
    }

    if let Some(hint_out) = &write_hint_to {
        let payload = hint_json.as_deref().unwrap_or("null");
        fs::write(hint_out, payload).map_err(|e| {
            (
                1,
                format!("failed to write hint to {}: {e}", hint_out.display()),
            )
        })?;
    }
    if emit_progress {
        let mut stderr = io::stderr().lock();
        let _ = writeln!(stderr, "ZONDA_PROGRESS:0.25");
        let _ = stderr.flush();
    }

    if sleep_ms > 0 {
        let half = sleep_ms / 2;
        if half > 0 {
            thread::sleep(Duration::from_millis(half));
        }
        if emit_progress {
            let mut stderr = io::stderr().lock();
            let _ = writeln!(stderr, "ZONDA_PROGRESS:0.75");
            let _ = stderr.flush();
        }
        let rem = sleep_ms.saturating_sub(half);
        if rem > 0 {
            thread::sleep(Duration::from_millis(rem));
        }
    }

    if should_fail {
        return Err((42, "mock media tool intentional failure".to_string()));
    }

    if let Some(target_bytes) = oversized_bytes {
        let chunk = [0xABu8; 4096];
        let mut writer: Box<dyn Write> = match &out_path {
            Some(path) => {
                let file = fs::File::create(path)
                    .map_err(|e| (1, format!("failed to create {}: {e}", path.display())))?;
                Box::new(io::BufWriter::new(file))
            }
            None => Box::new(io::stdout().lock()),
        };
        let mut written = 0usize;
        while written < target_bytes {
            let n = target_bytes.saturating_sub(written).min(chunk.len());
            if let Some(slice) = chunk.get(..n)
                && writer.write_all(slice).is_err()
            {
                break;
            }
            written = written.saturating_add(n);
        }
        let _ = writer.flush();
        return Ok(());
    }

    if let Some(corrupt_len) = corrupt_bytes {
        let garbage = vec![0xDEu8; corrupt_len];
        write_output(&out_path, &garbage)?;
        if emit_progress {
            let mut stderr = io::stderr().lock();
            let _ = writeln!(stderr, "ZONDA_PROGRESS:1.0");
            let _ = stderr.flush();
        }
        return Ok(());
    }

    if let Some(wav_ms) = generate_wav_ms {
        let wav_bytes = synth_stereo_wav_48khz(wav_ms, 440.0)?;
        write_output(&out_path, &wav_bytes)?;
        if emit_progress {
            let mut stderr = io::stderr().lock();
            let _ = writeln!(stderr, "ZONDA_PROGRESS:1.0");
            let _ = stderr.flush();
        }
        return Ok(());
    }

    if let Some(corrupt_text) = invalid_output {
        let bytes = corrupt_text.as_bytes();
        write_output(&out_path, bytes)?;
        return Ok(());
    }

    let bytes: Vec<u8> = if let Some(embedded) = embedded_fixture {
        embedded.to_vec()
    } else {
        let fixture = fixture_path.ok_or_else(|| {
            (
                2,
                "missing required --fixture <path>, --generate-mp4, or --generate-mp4-video-only"
                    .to_string(),
            )
        })?;
        fs::read(&fixture)
            .map_err(|e| (3, format!("failed to read fixture {}: {e}", fixture.display())))?
    };

    write_output(&out_path, &bytes)?;

    if emit_progress {
        let mut stderr = io::stderr().lock();
        let _ = writeln!(stderr, "ZONDA_PROGRESS:1.0");
        let _ = stderr.flush();
    }

    Ok(())
}
