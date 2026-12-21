//! Frozen acceptance tests for Issue #139 (`zonda-plugin` `MediaToolKind::AudioSynth`
//! manifest placeholders, supported audio extensions, Subprocess and `HttpAsync` validation,
//! adversarial secret/shell/SSRF/extension guards, `PluginRegistry` discovery, and offline
//! `zonda-mock-media-tool` WAV synthesis CLI contract).

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use serde_json::json;
use tempfile::TempDir;
use zonda_plugin::{
    AUDIO_SYNTH_OUTPUT_EXTENSIONS, AUDIO_SYNTH_PLACEHOLDERS, DEFAULT_HTTP_MAX_DOWNLOAD_BYTES,
    DEFAULT_HTTP_MAX_RESPONSE_BYTES, DEFAULT_HTTP_MAX_POLL_ATTEMPTS,
    DEFAULT_HTTP_POLL_INTERVAL_MS, DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
    DEFAULT_MEDIA_TOOL_TIMEOUT_MS, HttpAsyncBackendConfig, HttpEndpointPolicy, HttpMethod,
    HttpPollSpec, HttpResultSpec, HttpSubmitSpec, MEDIA_TOOL_MANIFEST_FILE_NAME, MediaToolBackend,
    MediaToolBackendKind, MediaToolKind, MediaToolManifest, MediaToolOutputFormat,
    PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, PluginParseLimits, PluginRegistry,
    PluginSource, PluginWarningCode, SubprocessBackendConfig, is_supported_audio_synth_extension,
};

fn mock_media_tool_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_zonda-mock-media-tool"))
}

fn sample_subprocess_audio_synth_manifest(
    id: &str,
    binary: &str,
    ext: Option<&str>,
) -> MediaToolManifest {
    let mut env = BTreeMap::new();
    env.insert(
        "TTS_API_KEY".to_string(),
        "${secret:TTS_PROVIDER_KEY}".to_string(),
    );
    env.insert("TTS_VOICE_DIR".to_string(), "${env:LOCAL_VOICES}".to_string());

    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: id.to_string(),
        name: "Local TTS Voiceover".to_string(),
        version: "1.0.0".to_string(),
        description: Some("Declarative local TTS subprocess tool".to_string()),
        kind: MediaToolKind::AudioSynth,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: DEFAULT_MEDIA_TOOL_TIMEOUT_MS,
        max_output_bytes: DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: binary.to_string(),
            args_template: vec![
                "--text".to_string(),
                "{text}".to_string(),
                "--text-file".to_string(),
                "{text_file_path}".to_string(),
                "--language".to_string(),
                "{language}".to_string(),
                "--voice-id".to_string(),
                "{voice_id}".to_string(),
                "--speed".to_string(),
                "{speed}".to_string(),
                "--out".to_string(),
                "{output_path}".to_string(),
            ],
            env,
            timeout_ms: 60_000,
            max_output_bytes: 8 * 1024 * 1024,
            output_extension: ext.map(str::to_string),
        })),
    }
}

fn sample_http_async_audio_synth_manifest(
    id: &str,
    submit_url: &str,
    poll_url: &str,
    ext: &str,
) -> MediaToolManifest {
    let mut headers = BTreeMap::new();
    headers.insert(
        "Authorization".to_string(),
        "Bearer ${secret:TTS_PROVIDER_KEY}".to_string(),
    );

    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: id.to_string(),
        name: "BYOK Cloud Voiceover".to_string(),
        version: "1.0.0".to_string(),
        description: Some("Declarative BYOK HTTPS TTS provider".to_string()),
        kind: MediaToolKind::AudioSynth,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: DEFAULT_MEDIA_TOOL_TIMEOUT_MS,
        max_output_bytes: DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
            submit: HttpSubmitSpec {
                url: submit_url.to_string(),
                method: HttpMethod::Post,
                headers: headers.clone(),
                body_template: json!({
                    "text": "{text}",
                    "language": "{language}",
                    "voice_id": "{voice_id}",
                    "speed": "{speed}"
                }),
                job_id_path: Some("job_id".to_string()),
            },
            poll: Some(HttpPollSpec {
                url_template: poll_url.to_string(),
                method: HttpMethod::Get,
                headers,
                interval_ms: DEFAULT_HTTP_POLL_INTERVAL_MS,
                max_attempts: DEFAULT_HTTP_MAX_POLL_ATTEMPTS,
                status_path: "status".to_string(),
                progress_path: Some("progress".to_string()),
                succeeded_values: vec!["succeeded".to_string()],
                failed_values: vec!["failed".to_string()],
                error_path: Some("error".to_string()),
            }),
            result: HttpResultSpec {
                result_url_path: Some("output.url".to_string()),
                result_base64_path: None,
                output_extension: ext.to_string(),
            },
            timeout_ms: 120_000,
            max_response_bytes: DEFAULT_HTTP_MAX_RESPONSE_BYTES,
            max_download_bytes: DEFAULT_HTTP_MAX_DOWNLOAD_BYTES,
        })),
    }
}

#[test]
fn audio_synth_constants_extensions_placeholders_and_manifests_validate() {
    assert_eq!(
        AUDIO_SYNTH_OUTPUT_EXTENSIONS,
        ["wav", "mp3", "flac", "m4a", "ogg"]
    );
    assert_eq!(
        AUDIO_SYNTH_PLACEHOLDERS,
        [
            "{text}",
            "{text_file_path}",
            "{language}",
            "{voice_id}",
            "{speed}",
            "{output_path}",
        ]
    );

    for ext in AUDIO_SYNTH_OUTPUT_EXTENSIONS {
        assert!(
            is_supported_audio_synth_extension(ext),
            "expected `{ext}` to be supported AudioSynth extension"
        );
        assert!(
            is_supported_audio_synth_extension(&ext.to_ascii_uppercase()),
            "AudioSynth extension check must accept uppercase `{ext}`"
        );
    }

    for unsupported in ["", "png", "jpg", "webp", "mp4", "json", "txt", "sh", "exe", ".wav", "../wav"] {
        assert!(
            !is_supported_audio_synth_extension(unsupported),
            "non-audio extension `{unsupported:?}` must be rejected"
        );
    }

    // 1. Subprocess AudioSynth manifest passes for every supported audio extension and roundtrips JSON.
    for ext in AUDIO_SYNTH_OUTPUT_EXTENSIONS {
        let manifest = sample_subprocess_audio_synth_manifest(
            &format!("user.tts.local-{ext}"),
            "piper-tts",
            Some(ext),
        );
        manifest
            .validate()
            .unwrap_or_else(|err| panic!("Subprocess AudioSynth `{ext}` must validate: {err}"));
        assert_eq!(manifest.kind, MediaToolKind::AudioSynth);
        assert_eq!(manifest.backend_kind(), MediaToolBackendKind::Subprocess);

        let serialized = serde_json::to_string_pretty(&manifest).expect("serialize");
        let parsed = MediaToolManifest::from_json_str(&serialized).expect("roundtrip");
        assert_eq!(parsed, manifest);
    }

    // Omitted output_extension on Subprocess AudioSynth defaults cleanly (e.g. wav at runtime).
    let default_ext =
        sample_subprocess_audio_synth_manifest("user.tts.default-ext", "piper-tts", None);
    default_ext
        .validate()
        .expect("Subprocess AudioSynth with omitted output_extension must validate");

    // 2. HttpAsync AudioSynth manifest passes for every supported audio extension.
    for ext in AUDIO_SYNTH_OUTPUT_EXTENSIONS {
        let manifest = sample_http_async_audio_synth_manifest(
            &format!("user.tts.cloud-{ext}"),
            "https://api.tts.example/v1/synthesize",
            "https://api.tts.example/v1/jobs/{job_id}",
            ext,
        );
        manifest
            .validate()
            .unwrap_or_else(|err| panic!("HttpAsync AudioSynth `{ext}` must validate: {err}"));
        assert_eq!(manifest.kind, MediaToolKind::AudioSynth);
        assert_eq!(manifest.backend_kind(), MediaToolBackendKind::HttpAsync);
    }

    // Direct base64 HttpAsync AudioSynth manifest (no poll) validates cleanly.
    let mut direct_b64 = sample_http_async_audio_synth_manifest(
        "user.tts.direct-b64",
        "https://api.tts.example/v1/synthesize",
        "https://api.tts.example/v1/jobs/{job_id}",
        "wav",
    );
    if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = direct_b64.backend {
        cfg.submit.job_id_path = None;
        cfg.poll = None;
        cfg.result.result_url_path = None;
        cfg.result.result_base64_path = Some("data.audio_b64".to_string());
    }
    direct_b64
        .validate()
        .expect("direct base64 AudioSynth manifest must validate");
}

#[test]
fn audio_synth_manifests_reject_non_audio_extensions_shells_raw_secrets_and_ssrf() {
    // 1. Non-audio output extensions rejected for both Subprocess and HttpAsync AudioSynth manifests.
    for bad_ext in ["png", "jpg", "mp4", "mov", "txt", "json", "sh", "exe"] {
        let sub = sample_subprocess_audio_synth_manifest("bad.tts.sub", "piper-tts", Some(bad_ext));
        assert!(
            sub.validate().is_err(),
            "Subprocess AudioSynth must reject non-audio output_extension `{bad_ext}`"
        );
        let http = sample_http_async_audio_synth_manifest(
            "bad.tts.http",
            "https://api.tts.example/v1/synth",
            "https://api.tts.example/v1/jobs/{job_id}",
            bad_ext,
        );
        assert!(
            http.validate().is_err(),
            "HttpAsync AudioSynth must reject non-audio output_extension `{bad_ext}`"
        );
    }

    // 2. WhisperJson output_format rejected for AudioSynth manifests (BinaryArtifact required).
    let mut wrong_fmt =
        sample_subprocess_audio_synth_manifest("bad.tts.fmt", "piper-tts", Some("wav"));
    wrong_fmt.output_format = MediaToolOutputFormat::WhisperJson;
    assert!(
        wrong_fmt.validate().is_err(),
        "AudioSynth manifest with WhisperJson output_format must be rejected"
    );

    // 3. Forbidden shell binaries, traversal binaries, and metacharacters rejected.
    for forbidden_bin in [
        "sh",
        "/bin/sh",
        "bash",
        "/usr/bin/bash",
        "zsh",
        "env",
        "cmd.exe",
        "powershell",
        "../bin/piper",
        "piper; rm -rf /",
    ] {
        let bad =
            sample_subprocess_audio_synth_manifest("bad.tts.shell", forbidden_bin, Some("wav"));
        assert!(
            bad.validate().is_err(),
            "AudioSynth manifest must reject shell/unsafe binary `{forbidden_bin}`"
        );
    }

    // 4. Raw secrets in env, args_template, headers, or body_template rejected.
    let mut raw_env = sample_subprocess_audio_synth_manifest("bad.tts.env", "piper-tts", Some("wav"));
    if let Some(MediaToolBackend::Subprocess(ref mut cfg)) = raw_env.backend {
        cfg.env.insert(
            "TTS_API_KEY".to_string(),
            "sk-live-raw-tts-secret-0123456789".to_string(),
        );
    }
    assert!(raw_env.validate().is_err());

    let mut secret_in_argv =
        sample_subprocess_audio_synth_manifest("bad.tts.argv", "piper-tts", Some("wav"));
    if let Some(MediaToolBackend::Subprocess(ref mut cfg)) = secret_in_argv.backend {
        cfg.args_template.push("${secret:TTS_PROVIDER_KEY}".to_string());
    }
    assert!(secret_in_argv.validate().is_err());

    let mut raw_header = sample_http_async_audio_synth_manifest(
        "bad.tts.hdr",
        "https://api.tts.example/v1/synth",
        "https://api.tts.example/v1/jobs/{job_id}",
        "mp3",
    );
    if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = raw_header.backend {
        cfg.submit.headers.insert(
            "Authorization".to_string(),
            "Bearer sk-live-raw-header-secret".to_string(),
        );
    }
    assert!(raw_header.validate().is_err());

    // 5. SSRF and plain HTTP URLs rejected under strict policy.
    for blocked_url in [
        "http://api.tts.example/v1/synth",
        "https://127.0.0.1/v1/synth",
        "http://127.0.0.1:8080/v1/synth",
        "https://169.254.169.254/latest/meta-data/",
        "https://10.0.0.1/v1/synth",
        "https://[::ffff:169.254.169.254]/v1/synth",
        "https://api.tts.example/v1/synth?api_key=rawsecret",
    ] {
        let bad = sample_http_async_audio_synth_manifest(
            "bad.tts.ssrf",
            blocked_url,
            "https://api.tts.example/v1/jobs/{job_id}",
            "wav",
        );
        assert!(
            bad.validate().is_err(),
            "AudioSynth manifest must reject blocked URL `{blocked_url}` under strict policy"
        );
    }

    // 6. PluginRegistry discovers valid project-local AudioSynth manifest and warns on invalid ones.
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("tts-proj");
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);

    let good_manifest = sample_http_async_audio_synth_manifest(
        "local.tts.loopback",
        "http://127.0.0.1:49111/v1/tts",
        "http://127.0.0.1:49111/v1/jobs/{job_id}",
        "wav",
    );
    let good_path = plugins_dir
        .join("good-tts")
        .join(MEDIA_TOOL_MANIFEST_FILE_NAME);
    fs::create_dir_all(good_path.parent().expect("parent")).expect("mkdir");
    fs::write(
        &good_path,
        serde_json::to_string_pretty(&good_manifest).expect("serialize"),
    )
    .expect("write good tts manifest");

    let bad_ext_manifest = sample_subprocess_audio_synth_manifest(
        "local.tts.bad-ext",
        "piper-tts",
        Some("png"),
    );
    let bad_path = plugins_dir
        .join("bad-tts")
        .join(MEDIA_TOOL_MANIFEST_FILE_NAME);
    fs::create_dir_all(bad_path.parent().expect("parent")).expect("mkdir");
    fs::write(
        &bad_path,
        serde_json::to_string_pretty(&bad_ext_manifest).expect("serialize"),
    )
    .expect("write bad tts manifest");

    let strict_reg = PluginRegistry::discover(None, Some(&project_dir)).expect("strict discover");
    assert!(strict_reg.media_tool("local.tts.loopback").is_none());
    assert!(strict_reg.media_tool("local.tts.bad-ext").is_none());
    assert!(
        strict_reg
            .warnings()
            .iter()
            .any(|w| w.code == PluginWarningCode::InvalidManifest)
    );

    let test_reg = PluginRegistry::discover_with_policy(
        None,
        Some(&project_dir),
        PluginParseLimits::default(),
        HttpEndpointPolicy::allow_loopback_for_tests(),
    )
    .expect("loopback policy discover");
    let resolved = test_reg
        .media_tool("local.tts.loopback")
        .expect("valid loopback AudioSynth tool must load under test policy");
    assert_eq!(resolved.source, PluginSource::ProjectLocal);
    assert_eq!(resolved.tool.kind, MediaToolKind::AudioSynth);
    assert!(
        test_reg.media_tool("local.tts.bad-ext").is_none(),
        "invalid non-audio extension AudioSynth manifest must remain rejected"
    );
}

#[test]
fn mock_media_tool_synthesizes_valid_offline_wav_and_corrupt_bytes_for_tts_tests() {
    let tmp = TempDir::new().expect("tempdir");
    let bin = mock_media_tool_bin();

    // 1. Inline --text + --generate-wav-ms produces a valid RIFF/WAVE 48kHz stereo PCM file.
    let wav_inline = tmp.path().join("inline.wav");
    let out = Command::new(&bin)
        .args([
            "--text",
            "Hello from Zonda Studio",
            "--language",
            "ja",
            "--voice-id",
            "narrator-1",
            "--speed",
            "1.25",
            "--generate-wav-ms",
            "250",
            "--out",
            wav_inline.to_str().expect("wav path"),
        ])
        .output()
        .expect("run zonda-mock-media-tool inline WAV");
    assert!(
        out.status.success(),
        "zonda-mock-media-tool inline WAV failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let wav_bytes = fs::read(&wav_inline).expect("read inline wav");
    assert!(
        wav_bytes.len() > 44 && &wav_bytes[0..4] == b"RIFF" && &wav_bytes[8..12] == b"WAVE",
        "generated output must be a valid RIFF/WAVE file, len={}",
        wav_bytes.len()
    );

    // 2. --text-file + --require-text-contains validates Copy Doc file input.
    let text_file = tmp.path().join("script.md");
    fs::write(&text_file, "¡Hola desde Zonda!\n").expect("write text file");
    let wav_from_file = tmp.path().join("from_file.wav");
    let out_file = Command::new(&bin)
        .args([
            "--text-file",
            text_file.to_str().expect("text file"),
            "--require-text-contains",
            "Hola",
            "--language",
            "es-419",
            "--generate-wav-ms",
            "300",
            "--out",
            wav_from_file.to_str().expect("wav path"),
        ])
        .output()
        .expect("run zonda-mock-media-tool text-file WAV");
    assert!(
        out_file.status.success(),
        "zonda-mock-media-tool text-file WAV failed: {}",
        String::from_utf8_lossy(&out_file.stderr)
    );
    let wav2_bytes = fs::read(&wav_from_file).expect("read from_file wav");
    assert!(wav2_bytes.len() > wav_bytes.len());

    // Mismatched --require-text-contains exits non-zero.
    let mismatch = Command::new(&bin)
        .args([
            "--text-file",
            text_file.to_str().expect("text file"),
            "--require-text-contains",
            "MISSING_PHRASE",
            "--generate-wav-ms",
            "200",
            "--out",
            tmp.path().join("mismatch.wav").to_str().expect("path"),
        ])
        .output()
        .expect("run mismatch check");
    assert!(
        !mismatch.status.success(),
        "mismatched --require-text-contains must fail"
    );

    // 3. --corrupt-bytes writes non-audio garbage for negative probing tests.
    let corrupt_path = tmp.path().join("corrupt.wav");
    let out_corrupt = Command::new(&bin)
        .args([
            "--text",
            "corrupt test",
            "--corrupt-bytes",
            "128",
            "--out",
            corrupt_path.to_str().expect("corrupt path"),
        ])
        .output()
        .expect("run corrupt bytes");
    assert!(out_corrupt.status.success());
    let corrupt_bytes = fs::read(&corrupt_path).expect("read corrupt");
    assert_eq!(corrupt_bytes.len(), 128);
    assert_ne!(&corrupt_bytes[0..4], b"RIFF");
}
