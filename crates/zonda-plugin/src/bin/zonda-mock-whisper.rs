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
    let mut audio_path: Option<PathBuf> = None;
    let mut output_file_path: Option<PathBuf> = None;
    let mut language: String = "en".to_string();
    let mut mode: Option<String> = None;
    let mut output_json_full = false;
    let mut sleep_ms: u64 = 0;
    let mut oversized_bytes: Option<usize> = None;

    while let Some(arg) = args.next() {
        let Some(flag) = arg.to_str() else {
            return Err((2, "non-UTF-8 flag passed to zonda-mock-whisper".to_string()));
        };
        match flag {
            "--audio" | "-f" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, format!("missing value for {flag}")))?;
                audio_path = Some(PathBuf::from(value));
            }
            "--language" | "-l" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, format!("missing value for {flag}")))?;
                language = value.to_string_lossy().into_owned();
            }
            "--model" | "-m" => {
                let _ = args
                    .next()
                    .ok_or_else(|| (2, format!("missing value for {flag}")))?;
            }
            "--output-file" | "-of" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, format!("missing value for {flag}")))?;
                let mut out_os = value;
                out_os.push(".json");
                output_file_path = Some(PathBuf::from(out_os));
            }
            "--output-path" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --output-path".to_string()))?;
                output_file_path = Some(PathBuf::from(value));
            }
            "--mode" => {
                let value = args
                    .next()
                    .ok_or_else(|| (2, "missing value for --mode".to_string()))?;
                mode = Some(value.to_string_lossy().into_owned());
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
            "--output-json-full" | "-ojf" => {
                output_json_full = true;
            }
            "--split-on-word" => {}
            other => {
                return Err((2, format!("unexpected argument: {other}")));
            }
        }
    }

    if sleep_ms > 0 {
        thread::sleep(Duration::from_millis(sleep_ms));
    }

    if let Some(target_bytes) = oversized_bytes {
        let prefix = b"{\"language\":\"en\",\"padding\":\"";
        let chunk = [b'x'; 4096];
        let mut writer: Box<dyn Write> = match &output_file_path {
            Some(path) => {
                let file = fs::File::create(path)
                    .map_err(|e| (1, format!("failed to create {}: {e}", path.display())))?;
                Box::new(io::BufWriter::new(file))
            }
            None => Box::new(io::stdout().lock()),
        };
        let _ = writer.write_all(prefix);
        let mut written = prefix.len();
        while written < target_bytes {
            let remaining = target_bytes.saturating_sub(written);
            let n = remaining.min(chunk.len());
            if let Some(slice) = chunk.get(..n)
                && writer.write_all(slice).is_err()
            {
                break;
            }
            written = written.saturating_add(n);
        }
        let _ = writer.write_all(b"\",\"words\":[]}\n");
        let _ = writer.flush();
        return Ok(());
    }

    let effective_mode = mode
        .as_deref()
        .unwrap_or(if output_json_full { "whisper-cpp-json" } else { "ok" });
    match effective_mode {
        "fail" => return Err((42, "mock whisper intentional failure".to_string())),
        "malformed" => {
            let payload = b"{\"language\":\"en\",\"words\":[{\"text\":\"truncated";
            match &output_file_path {
                Some(path) => {
                    fs::write(path, payload).map_err(|e| (1, e.to_string()))?;
                }
                None => {
                    let mut stdout = io::stdout().lock();
                    stdout.write_all(payload).map_err(|e| (1, e.to_string()))?;
                    stdout.flush().map_err(|e| (1, e.to_string()))?;
                }
            }
            return Ok(());
        }
        "ok" | "whisper-cpp-json" => {}
        other => return Err((2, format!("unknown --mode `{other}`"))),
    }

    let audio = audio_path.ok_or_else(|| (2, "missing required --audio <path>".to_string()))?;
    let meta = fs::metadata(&audio)
        .map_err(|e| (3, format!("failed to read audio file {}: {e}", audio.display())))?;
    if !meta.is_file() || meta.len() < 44 {
        return Err((
            3,
            format!("audio input is not a valid WAV file: {}", audio.display()),
        ));
    }

    if output_json_full && language.contains('-') {
        return Err((
            2,
            format!(
                "whisper-cli only accepts primary language subtags for -l (got `{language}`)"
            ),
        ));
    }

    let primary = language
        .split('-')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();

    let payload = if effective_mode == "whisper-cpp-json" {
        // Mirrors real `whisper-cli -ojf` output: BPE subword splits (`" Z"` + `"onda"`),
        // zero-duration punctuation tokens (`","`, `"!"`), and special control tokens.
        serde_json::json!({
            "result": { "language": language },
            "transcription": [
                {
                    "offsets": { "from": 0, "to": 900 },
                    "text": " Hello, Zonda captions!",
                    "tokens": [
                        { "text": "[_BEG_]", "offsets": { "from": 0, "to": 0 }, "p": 1.0 },
                        { "text": " Hello", "offsets": { "from": 0, "to": 300 }, "p": 0.99 },
                        { "text": ",", "offsets": { "from": 300, "to": 300 }, "p": 0.95 },
                        { "text": " Z", "offsets": { "from": 300, "to": 450 }, "p": 0.98 },
                        { "text": "onda", "offsets": { "from": 450, "to": 600 }, "p": 0.99 },
                        { "text": " captions", "offsets": { "from": 600, "to": 900 }, "p": 0.97 },
                        { "text": "!", "offsets": { "from": 900, "to": 900 }, "p": 0.96 },
                        { "text": "[_TT_45]", "offsets": { "from": 900, "to": 900 }, "p": 1.0 }
                    ]
                }
            ]
        })
    } else if primary == "es" {
        // Covers every Spanish diacritic and inverted punctuation character (`áéíóúñ¿¡`) within 0..900ms.
        serde_json::json!({
            "language": language,
            "words": [
                { "text": "¡Hola", "start_ms": 0, "end_ms": 120, "confidence_bps": 9900 },
                { "text": "niño,", "start_ms": 120, "end_ms": 240, "confidence_bps": 9850 },
                { "text": "acción", "start_ms": 240, "end_ms": 360, "confidence_bps": 9800 },
                { "text": "rápida,", "start_ms": 360, "end_ms": 480, "confidence_bps": 9750 },
                { "text": "días", "start_ms": 480, "end_ms": 600, "confidence_bps": 9700 },
                { "text": "música", "start_ms": 600, "end_ms": 750, "confidence_bps": 9650 },
                { "text": "¿qué?", "start_ms": 750, "end_ms": 900, "confidence_bps": 9600 }
            ]
        })
    } else if primary == "en" {
        serde_json::json!({
            "language": language,
            "words": [
                { "text": "Hello", "start_ms": 0, "end_ms": 200, "confidence_bps": 9900 },
                { "text": "Zonda", "start_ms": 200, "end_ms": 450, "confidence_bps": 9850 },
                { "text": "local", "start_ms": 450, "end_ms": 680, "confidence_bps": 9800 },
                { "text": "captions", "start_ms": 680, "end_ms": 900, "confidence_bps": 9750 }
            ]
        })
    } else {
        serde_json::json!({
            "language": language,
            "words": [
                { "text": "Zonda", "start_ms": 0, "end_ms": 300, "confidence_bps": 9900 },
                { "text": "multilingual", "start_ms": 300, "end_ms": 600, "confidence_bps": 9800 },
                { "text": "transcript", "start_ms": 600, "end_ms": 900, "confidence_bps": 9700 }
            ]
        })
    };

    let rendered = serde_json::to_string(&payload).map_err(|e| (1, e.to_string()))?;
    match &output_file_path {
        Some(path) => {
            // Match real `whisper-cli -of <prefix> -ojf` behavior: emit console segment lines
            // to stdout and write the structured JSON document to `<prefix>.json`.
            let mut stdout = io::stdout().lock();
            let _ = writeln!(stdout, "[00:00:00.000 --> 00:00:00.900]  mock console output");
            let _ = stdout.flush();
            fs::write(path, format!("{rendered}\n")).map_err(|e| (1, e.to_string()))?;
        }
        None => {
            let mut stdout = io::stdout().lock();
            writeln!(stdout, "{rendered}").map_err(|e| (1, e.to_string()))?;
            stdout.flush().map_err(|e| (1, e.to_string()))?;
        }
    }
    Ok(())
}
