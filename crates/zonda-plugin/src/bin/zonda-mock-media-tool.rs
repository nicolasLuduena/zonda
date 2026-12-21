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

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, message)) => {
            let _ = writeln!(io::stderr(), "{message}");
            ExitCode::from(code)
        }
    }
}

fn run() -> Result<(), (u8, String)> {
    let mut args = env::args_os().skip(1);
    let mut out_path: Option<PathBuf> = None;
    let mut input_image_path: Option<PathBuf> = None;
    let mut hint_json: Option<String> = None;
    let mut write_hint_to: Option<PathBuf> = None;
    let mut fixture_path: Option<PathBuf> = None;
    let mut sleep_ms: u64 = 0;
    let mut emit_progress = false;
    let mut require_env: Vec<(String, String)> = Vec::new();
    let mut require_env_sha256: Vec<(String, String)> = Vec::new();
    let mut oversized_bytes: Option<usize> = None;
    let mut invalid_output: Option<String> = None;
    let mut should_fail = false;

    while let Some(arg) = args.next() {
        let Some(flag) = arg.to_str() else {
            return Err((2, "non-UTF-8 flag passed to zonda-mock-media-tool".to_string()));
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
            "--prompt"
            | "--negative-prompt"
            | "--width"
            | "--height"
            | "--aspect-ratio"
            | "--seed"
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

    if let Some(corrupt_text) = invalid_output {
        let bytes = corrupt_text.as_bytes();
        match &out_path {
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
        return Ok(());
    }

    let fixture = fixture_path.ok_or_else(|| (2, "missing required --fixture <path>".to_string()))?;
    let bytes = fs::read(&fixture)
        .map_err(|e| (3, format!("failed to read fixture {}: {e}", fixture.display())))?;

    match &out_path {
        Some(path) => {
            fs::write(path, &bytes)
                .map_err(|e| (1, format!("failed to write {}: {e}", path.display())))?;
        }
        None => {
            let mut stdout = io::stdout().lock();
            stdout
                .write_all(&bytes)
                .map_err(|e| (1, format!("failed to write stdout: {e}")))?;
            stdout
                .flush()
                .map_err(|e| (1, format!("failed to flush stdout: {e}")))?;
        }
    }

    if emit_progress {
        let mut stderr = io::stderr().lock();
        let _ = writeln!(stderr, "ZONDA_PROGRESS:1.0");
        let _ = stderr.flush();
    }

    Ok(())
}
