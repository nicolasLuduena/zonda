//! Frozen acceptance tests for Issue #136 (Generalized `MediaToolManifest`,
//! `MediaToolBackend` (`Subprocess` | `HttpAsync`), `MediaToolKind`, `HttpEndpointPolicy`,
//! raw credential rejection, SSRF/HTTPS-only validation, and `MediaProvenanceExt`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;
use tempfile::TempDir;
use zonda_doc::Project;
use zonda_plugin::{
    BUILTIN_WHISPER_TOOL_ID, DEFAULT_HTTP_MAX_DOWNLOAD_BYTES, DEFAULT_HTTP_MAX_RESPONSE_BYTES,
    DEFAULT_HTTP_MAX_POLL_ATTEMPTS, DEFAULT_HTTP_POLL_INTERVAL_MS,
    DEFAULT_MAX_PLUGIN_MANIFEST_BYTES, DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH,
    DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES, DEFAULT_MEDIA_TOOL_TIMEOUT_MS, HttpAsyncBackendConfig,
    HttpEndpointPolicy, HttpMethod, HttpPollSpec, HttpResultSpec, HttpSubmitSpec,
    MAX_HTTP_DOWNLOAD_BYTES, MAX_HTTP_POLL_ATTEMPTS, MAX_HTTP_POLL_INTERVAL_MS,
    MAX_HTTP_RESPONSE_BYTES, MAX_MEDIA_TOOL_OUTPUT_BYTES, MAX_MEDIA_TOOL_TIMEOUT_MS,
    MEDIA_PROVENANCE_EXT_NAMESPACE, MEDIA_PROVENANCE_SCHEMA_VERSION,
    MEDIA_TOOL_MANIFEST_FILE_NAME, MIN_HTTP_POLL_INTERVAL_MS, MediaProvenanceEntry,
    MediaProvenanceExt, MediaToolBackend, MediaToolBackendKind, MediaToolKind, MediaToolManifest,
    MediaToolOutputFormat, PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, PluginError,
    PluginParseLimits, PluginRegistry, PluginSource, PluginWarningCode, SubprocessBackendConfig,
    read_media_provenance_ext, validate_http_endpoint_url, validate_secret_key_name,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-plugin sits two levels below repo root")
        .to_path_buf()
}

fn sample_subprocess_image_manifest(id: &str, binary: &str) -> MediaToolManifest {
    let mut env = BTreeMap::new();
    env.insert(
        "PROVIDER_API_KEY".to_string(),
        "${secret:IMAGE_PROVIDER_KEY}".to_string(),
    );
    env.insert("MODEL_DIR".to_string(), "${env:LOCAL_MODELS_DIR}".to_string());

    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: id.to_string(),
        name: "Local Image Generator".to_string(),
        version: "1.0.0".to_string(),
        description: Some("Declarative subprocess image generation tool".to_string()),
        kind: MediaToolKind::ImageGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: DEFAULT_MEDIA_TOOL_TIMEOUT_MS,
        max_output_bytes: DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: binary.to_string(),
            args_template: vec![
                "--prompt".to_string(),
                "{prompt}".to_string(),
                "--out".to_string(),
                "{output_path}".to_string(),
            ],
            env,
            timeout_ms: 60_000,
            max_output_bytes: 8 * 1024 * 1024,
            output_extension: Some("png".to_string()),
        })),
    }
}

fn sample_http_async_manifest(id: &str, submit_url: &str, poll_url: &str) -> MediaToolManifest {
    let mut headers = BTreeMap::new();
    headers.insert(
        "Authorization".to_string(),
        "Bearer ${secret:IMAGE_PROVIDER_KEY}".to_string(),
    );
    headers.insert(
        "X-Workspace-Org".to_string(),
        "${env:PROVIDER_ORG}".to_string(),
    );

    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: id.to_string(),
        name: "BYOK Cloud Image Generator".to_string(),
        version: "1.0.0".to_string(),
        description: Some("Declarative BYOK HTTPS submit+poll Media Tool".to_string()),
        kind: MediaToolKind::ImageGen,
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
                    "prompt": "{prompt}",
                    "width": 1024,
                    "height": 1024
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
                succeeded_values: vec!["succeeded".to_string(), "completed".to_string()],
                failed_values: vec!["failed".to_string(), "error".to_string()],
                error_path: Some("error".to_string()),
            }),
            result: HttpResultSpec {
                result_url_path: Some("output.url".to_string()),
                result_base64_path: None,
                output_extension: "png".to_string(),
            },
            timeout_ms: 120_000,
            max_response_bytes: DEFAULT_HTTP_MAX_RESPONSE_BYTES,
            max_download_bytes: DEFAULT_HTTP_MAX_DOWNLOAD_BYTES,
        })),
    }
}

#[test]
fn legacy_whisper_manifest_json_without_backend_remains_100_percent_backward_compatible() {
    let legacy_json = r#"{
        "schema_version": 1,
        "id": "zonda.tool.whisper",
        "name": "Legacy Whisper",
        "version": "1.0.0",
        "description": "Pre-ADR-0005 Whisper manifest without backend field",
        "kind": "transcribe",
        "binary": "whisper-cli",
        "args_template": ["-f", "{audio_path}", "-l", "{language_primary}", "-of", "{output_prefix}"],
        "timeout_ms": 300000,
        "max_output_bytes": 4194304,
        "output_format": "whisper_json",
        "default_model_path": null
    }"#;

    let manifest =
        MediaToolManifest::from_json_str(legacy_json).expect("legacy Whisper JSON must parse");
    assert_eq!(manifest.id, BUILTIN_WHISPER_TOOL_ID);
    assert_eq!(manifest.kind, MediaToolKind::Transcribe);
    assert!(manifest.backend.is_none());
    assert_eq!(manifest.backend_kind(), MediaToolBackendKind::Subprocess);

    match manifest.effective_backend() {
        MediaToolBackend::Subprocess(cfg) => {
            assert_eq!(cfg.binary, "whisper-cli");
            assert_eq!(cfg.timeout_ms, 300_000);
            assert_eq!(cfg.max_output_bytes, 4_194_304);
            assert!(cfg.env.is_empty());
        }
        MediaToolBackend::HttpAsync(_) => panic!("legacy manifest must resolve to Subprocess"),
    }

    // Re-serialization must not emit a spurious `backend` field for legacy manifests.
    let serialized: serde_json::Value =
        serde_json::to_value(&manifest).expect("serialize legacy manifest");
    assert!(
        serialized.get("backend").is_none(),
        "legacy manifest must omit null backend when serialized: {serialized}"
    );
}

#[test]
fn media_tool_kind_covers_all_adr0005_variants_exhaustively_with_snake_case_serde() {
    let cases = [
        (MediaToolKind::Transcribe, "\"transcribe\""),
        (MediaToolKind::ImageGen, "\"image_gen\""),
        (MediaToolKind::MatteSegment, "\"matte_segment\""),
        (MediaToolKind::AudioSynth, "\"audio_synth\""),
        (MediaToolKind::VideoGen, "\"video_gen\""),
        (MediaToolKind::InpaintEdit, "\"inpaint_edit\""),
    ];

    for (kind, expected_json) in cases {
        let encoded = serde_json::to_string(&kind).expect("serialize MediaToolKind");
        assert_eq!(encoded, expected_json);
        let decoded: MediaToolKind =
            serde_json::from_str(&encoded).expect("deserialize MediaToolKind");
        assert_eq!(decoded, kind);

        // Exhaustive match verifies every media tool capability variant is handled without a wildcard arm.
        let label = match decoded {
            MediaToolKind::Transcribe => "transcribe",
            MediaToolKind::ImageGen => "image_gen",
            MediaToolKind::MatteSegment => "matte_segment",
            MediaToolKind::AudioSynth => "audio_synth",
            MediaToolKind::VideoGen => "video_gen",
            MediaToolKind::InpaintEdit => "inpaint_edit",
        };
        assert_eq!(format!("\"{label}\""), expected_json);
    }

    for (backend_kind, expected_json) in [
        (MediaToolBackendKind::Subprocess, "\"subprocess\""),
        (MediaToolBackendKind::HttpAsync, "\"http_async\""),
    ] {
        let encoded = serde_json::to_string(&backend_kind).expect("serialize backend kind");
        assert_eq!(encoded, expected_json);
        let decoded: MediaToolBackendKind =
            serde_json::from_str(&encoded).expect("deserialize backend kind");
        assert_eq!(decoded, backend_kind);
    }
}

#[test]
fn subprocess_backend_validates_env_secret_refs_and_rejects_shells_traversal_and_raw_secrets() {
    let valid = sample_subprocess_image_manifest("user.image.local", "flux-local-cli");
    valid.validate().expect("valid subprocess manifest");
    assert_eq!(valid.backend_kind(), MediaToolBackendKind::Subprocess);

    let json_text = serde_json::to_string_pretty(&valid).expect("serialize subprocess manifest");
    let roundtripped =
        MediaToolManifest::from_json_str(&json_text).expect("roundtrip subprocess manifest");
    assert_eq!(roundtripped, valid);

    // 1. Forbidden shell interpreters and metacharacters rejected in Subprocess backend.
    for forbidden_bin in [
        "sh",
        "/bin/sh",
        "bash",
        "/usr/bin/bash",
        "zsh",
        "dash",
        "fish",
        "env",
        "cmd",
        "cmd.exe",
        "powershell",
        "powershell.exe",
        "pwsh",
        "../bin/flux-local-cli",
        "flux-cli; rm -rf /",
        "flux-cli && echo pwned",
        "",
        "   ",
    ] {
        let bad = sample_subprocess_image_manifest("bad.shell", forbidden_bin);
        assert!(
            bad.validate().is_err(),
            "subprocess binary `{forbidden_bin}` must be rejected"
        );
    }

    // 2. Raw credential tokens in `env` or `args_template` must be rejected (named secret refs required).
    for (env_key, raw_val) in [
        ("OPENAI_API_KEY", "sk-live-1234567890abcdef1234567890"),
        ("REPLICATE_API_TOKEN", "r8_raw_token_literal_value_12345"),
        ("AUTHORIZATION", "Bearer raw-secret-token-value"),
        ("PROVIDER_SECRET", "literal-secret-not-a-reference"),
    ] {
        let mut bad = sample_subprocess_image_manifest("bad.raw_env", "flux-local-cli");
        if let Some(MediaToolBackend::Subprocess(ref mut cfg)) = bad.backend {
            cfg.env.insert(env_key.to_string(), raw_val.to_string());
        }
        assert!(
            bad.validate().is_err(),
            "raw credential in subprocess env `{env_key}={raw_val}` must be rejected"
        );
    }

    let mut raw_in_args = sample_subprocess_image_manifest("bad.raw_arg", "flux-local-cli");
    if let Some(MediaToolBackend::Subprocess(ref mut cfg)) = raw_in_args.backend {
        cfg.args_template
            .push("--api-key=sk-live-1234567890abcdef1234567890".to_string());
    }
    assert!(
        raw_in_args.validate().is_err(),
        "raw credential token in subprocess args_template must be rejected"
    );

    // 3. Malformed `${secret:...}` / `${env:...}` references rejected.
    for bad_ref in [
        "${secret:}",
        "${env:}",
        "${secret:../escape}",
        "${secret:bad space}",
        "${env:BAD/NAME}",
        "${secret:unclosed",
    ] {
        let mut bad = sample_subprocess_image_manifest("bad.ref", "flux-local-cli");
        if let Some(MediaToolBackend::Subprocess(ref mut cfg)) = bad.backend {
            cfg.env
                .insert("PROVIDER_API_KEY".to_string(), bad_ref.to_string());
        }
        assert!(
            bad.validate().is_err(),
            "malformed secret/env reference `{bad_ref}` must be rejected"
        );
    }

    // 4. Invalid bounds and output_extension rejected.
    let mut bad_timeout = sample_subprocess_image_manifest("bad.to", "flux-local-cli");
    if let Some(MediaToolBackend::Subprocess(ref mut cfg)) = bad_timeout.backend {
        cfg.timeout_ms = MAX_MEDIA_TOOL_TIMEOUT_MS + 1;
    }
    assert!(bad_timeout.validate().is_err());

    let mut zero_bytes = sample_subprocess_image_manifest("bad.zero_out", "flux-local-cli");
    if let Some(MediaToolBackend::Subprocess(ref mut cfg)) = zero_bytes.backend {
        cfg.max_output_bytes = 0;
    }
    assert!(zero_bytes.validate().is_err());

    for bad_ext in ["", "../png", "png/sh", ".png", "png\0"] {
        let mut bad = sample_subprocess_image_manifest("bad.ext", "flux-local-cli");
        if let Some(MediaToolBackend::Subprocess(ref mut cfg)) = bad.backend {
            cfg.output_extension = Some(bad_ext.to_string());
        }
        assert!(
            bad.validate().is_err(),
            "unsafe output_extension `{bad_ext:?}` must be rejected"
        );
    }

    const {
        assert!(MAX_MEDIA_TOOL_OUTPUT_BYTES >= DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES);
    }
}

#[test]
fn http_async_backend_enforces_https_only_ssrf_policy_bounds_and_named_secret_refs() {
    // 1. Valid HTTPS submit+poll manifest passes strict validation and JSON roundtrip.
    let valid = sample_http_async_manifest(
        "user.cloud.image",
        "https://api.provider.example/v1/images",
        "https://api.provider.example/v1/jobs/{job_id}",
    );
    valid
        .validate()
        .expect("valid HTTPS HttpAsync manifest must pass strict validation");
    assert_eq!(valid.backend_kind(), MediaToolBackendKind::HttpAsync);

    let rendered = serde_json::to_string_pretty(&valid).expect("serialize HttpAsync manifest");
    let parsed = MediaToolManifest::from_json_str(&rendered).expect("parse HttpAsync manifest");
    assert_eq!(parsed, valid);

    // Single-shot base64 manifest (no poll endpoint) also validates cleanly.
    let mut direct_b64 = valid.clone();
    direct_b64.id = "user.cloud.image-b64".to_string();
    if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = direct_b64.backend {
        cfg.submit.job_id_path = None;
        cfg.poll = None;
        cfg.result.result_url_path = None;
        cfg.result.result_base64_path = Some("data.image_b64".to_string());
    }
    direct_b64
        .validate()
        .expect("valid direct base64 HttpAsync manifest must validate");

    // 2. Strict policy rejects non-HTTPS schemes, embedded credentials, and SSRF IP/host targets.
    let strict = HttpEndpointPolicy::strict();
    assert!(!strict.allows_loopback_for_tests());

    for blocked_url in [
        "http://api.provider.example/v1/images",
        "file:///etc/passwd",
        "ftp://api.provider.example/out.png",
        "javascript:alert(1)",
        "https://user:pass@api.provider.example/v1/images",
        "https://127.0.0.1/v1/images",
        "https://127.0.0.1:8443/v1/images",
        "http://127.0.0.1:8080/v1/images",
        "https://localhost/v1/images",
        "https://api.localhost/v1/images",
        "https://[::1]/v1/images",
        "https://0.0.0.0/v1/images",
        "https://[::]/v1/images",
        "https://10.0.0.1/v1/images",
        "https://172.16.0.5/v1/images",
        "https://192.168.1.10/v1/images",
        "https://169.254.169.254/latest/meta-data/",
        "https://100.64.0.1/v1/images",
        "https://[fe80::1]/v1/images",
        "https://[fc00::1]/v1/images",
        "https://[::ffff:127.0.0.1]/v1/images",
        "https://[::ffff:169.254.169.254]/latest/meta-data/",
        "https://api.provider.example/v1\r\nX-Injected: 1",
        "",
    ] {
        assert!(
            validate_http_endpoint_url(blocked_url, strict).is_err(),
            "strict HttpEndpointPolicy must reject `{blocked_url:?}`"
        );
        let bad_submit = sample_http_async_manifest(
            "bad.ssrf.submit",
            blocked_url,
            "https://api.provider.example/v1/jobs/{job_id}",
        );
        assert!(
            bad_submit.validate().is_err(),
            "manifest submit URL `{blocked_url:?}` must fail strict validation"
        );
        let bad_poll = sample_http_async_manifest(
            "bad.ssrf.poll",
            "https://api.provider.example/v1/images",
            blocked_url,
        );
        assert!(
            bad_poll.validate().is_err(),
            "manifest poll URL `{blocked_url:?}` must fail strict validation"
        );
    }

    // 3. Test-only loopback policy permits loopback HTTP/HTTPS while STILL blocking private/metadata/non-loopback HTTP.
    let loopback_policy = HttpEndpointPolicy::allow_loopback_for_tests();
    assert!(loopback_policy.allows_loopback_for_tests());

    for allowed_loopback in [
        "http://127.0.0.1:43210/v1/generate",
        "http://[::1]:43210/v1/generate",
        "http://localhost:43210/v1/generate",
        "https://127.0.0.1:43210/v1/generate",
    ] {
        validate_http_endpoint_url(allowed_loopback, loopback_policy).unwrap_or_else(|err| {
            panic!("test loopback policy must permit `{allowed_loopback}`: {err}")
        });
    }

    for still_blocked in [
        "http://api.provider.example/v1/generate",
        "https://169.254.169.254/latest/meta-data/",
        "http://169.254.169.254/latest/meta-data/",
        "https://10.0.0.1/v1/generate",
        "https://172.16.0.1/v1/generate",
        "https://192.168.1.1/v1/generate",
        "https://0.0.0.0/v1/generate",
        "https://[::ffff:169.254.169.254]/latest/meta-data/",
    ] {
        assert!(
            validate_http_endpoint_url(still_blocked, loopback_policy).is_err(),
            "even under test loopback policy, `{still_blocked}` MUST remain blocked"
        );
    }

    // 4. Untrusted JSON cannot smuggle a loopback override flag (`deny_unknown_fields`).
    let mut smuggled = serde_json::to_value(&valid).expect("to_value");
    smuggled["backend"]["allow_loopback"] = json!(true);
    let smuggled_bytes = serde_json::to_vec(&smuggled).expect("to_vec");
    assert!(
        MediaToolManifest::from_json_bytes(&smuggled_bytes).is_err(),
        "untrusted manifest field attempting to toggle loopback policy must be rejected"
    );

    // 5. Raw credentials in HTTP headers or body_template must be rejected.
    for (header_name, raw_value) in [
        ("Authorization", "Bearer sk-live-rawtoken1234567890"),
        ("authorization", "Basic dXNlcjpwYXNz"),
        ("X-Api-Key", "raw-api-key-literal-123456"),
        ("Api-Key", "r8_raw_replicate_token_123456"),
        ("X-Auth-Token", "literal-token-without-secret-ref"),
    ] {
        let mut bad = valid.clone();
        if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = bad.backend {
            cfg.submit
                .headers
                .insert(header_name.to_string(), raw_value.to_string());
        }
        assert!(
            bad.validate().is_err(),
            "raw credential header `{header_name}: {raw_value}` must be rejected"
        );
    }

    let mut raw_body_secret = valid.clone();
    if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = raw_body_secret.backend {
        cfg.submit.body_template = json!({
            "prompt": "{prompt}",
            "api_key": "sk-live-rawtoken1234567890"
        });
    }
    assert!(
        raw_body_secret.validate().is_err(),
        "raw credential embedded in submit.body_template must be rejected"
    );

    // 6. Resource bounds: poll attempts, poll interval, response bytes, download bytes, timeout, result extractors.
    let mut zero_polls = valid.clone();
    if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = zero_polls.backend {
        cfg.poll.as_mut().expect("poll").max_attempts = 0;
    }
    assert!(zero_polls.validate().is_err());

    let mut excessive_polls = valid.clone();
    if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = excessive_polls.backend {
        cfg.poll.as_mut().expect("poll").max_attempts = MAX_HTTP_POLL_ATTEMPTS + 1;
    }
    assert!(excessive_polls.validate().is_err());

    let mut too_fast_poll = valid.clone();
    if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = too_fast_poll.backend {
        cfg.poll.as_mut().expect("poll").interval_ms = MIN_HTTP_POLL_INTERVAL_MS.saturating_sub(1);
    }
    assert!(too_fast_poll.validate().is_err());

    let mut too_slow_poll = valid.clone();
    if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = too_slow_poll.backend {
        cfg.poll.as_mut().expect("poll").interval_ms = MAX_HTTP_POLL_INTERVAL_MS + 1;
    }
    assert!(too_slow_poll.validate().is_err());

    let mut huge_resp = valid.clone();
    if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = huge_resp.backend {
        cfg.max_response_bytes = MAX_HTTP_RESPONSE_BYTES + 1;
    }
    assert!(huge_resp.validate().is_err());

    let mut huge_dl = valid.clone();
    if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = huge_dl.backend {
        cfg.max_download_bytes = MAX_HTTP_DOWNLOAD_BYTES + 1;
    }
    assert!(huge_dl.validate().is_err());

    let mut missing_extractor = valid.clone();
    if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = missing_extractor.backend {
        cfg.result.result_url_path = None;
        cfg.result.result_base64_path = None;
    }
    assert!(missing_extractor.validate().is_err());

    // 7. Pre-decode manifest bounds still apply under `from_json_bytes_with_policy`.
    let huge = vec![b' '; DEFAULT_MAX_PLUGIN_MANIFEST_BYTES + 1];
    assert!(matches!(
        MediaToolManifest::from_json_bytes_with_policy(
            &huge,
            PluginParseLimits::default(),
            loopback_policy
        ),
        Err(PluginError::ManifestTooLarge { .. })
    ));
    let deep = format!(
        "{}{}",
        "[".repeat(DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH + 4),
        "]".repeat(DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH + 4)
    );
    assert!(matches!(
        MediaToolManifest::from_json_bytes_with_policy(
            deep.as_bytes(),
            PluginParseLimits::default(),
            loopback_policy
        ),
        Err(PluginError::NestingTooDeep { .. })
    ));

    // 8. PluginRegistry::discover (strict) rejects loopback HTTP manifest with warning,
    //    whereas PluginRegistry::discover_with_policy(allow_loopback_for_tests) loads it.
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("project");
    let loopback_manifest = sample_http_async_manifest(
        "test.loopback.image",
        "http://127.0.0.1:49001/v1/generate",
        "http://127.0.0.1:49001/v1/jobs/{job_id}",
    );
    let manifest_path = project_dir
        .join(PLUGINS_DIR_NAME)
        .join("loopback-tool")
        .join(MEDIA_TOOL_MANIFEST_FILE_NAME);
    fs::create_dir_all(manifest_path.parent().expect("parent")).expect("mkdir");
    fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&loopback_manifest).expect("serialize"),
    )
    .expect("write loopback manifest");

    let strict_reg = PluginRegistry::discover(None, Some(&project_dir)).expect("strict discover");
    assert!(
        strict_reg.media_tool("test.loopback.image").is_none(),
        "strict discovery must reject loopback http:// manifest"
    );
    assert!(
        strict_reg
            .warnings()
            .iter()
            .any(|w| w.code == PluginWarningCode::InvalidManifest),
        "strict discovery must emit InvalidManifest warning for loopback URL, got: {:?}",
        strict_reg.warnings()
    );

    let test_reg = PluginRegistry::discover_with_policy(
        None,
        Some(&project_dir),
        PluginParseLimits::default(),
        loopback_policy,
    )
    .expect("loopback policy discover");
    let resolved = test_reg
        .media_tool("test.loopback.image")
        .expect("loopback manifest must load under explicit test host policy");
    assert_eq!(resolved.source, PluginSource::ProjectLocal);
    assert_eq!(resolved.tool.kind, MediaToolKind::ImageGen);
    assert_eq!(
        resolved.tool.backend_kind(),
        MediaToolBackendKind::HttpAsync
    );
}

#[test]
fn media_provenance_ext_roundtrips_and_zonda_doc_stays_free_of_network_and_vendor_deps() {
    // 1. Secret key name validation.
    for valid_key in ["OPENAI_API_KEY", "FAL_KEY", "provider-key_1", "_PRIVATE_1"] {
        validate_secret_key_name(valid_key)
            .unwrap_or_else(|err| panic!("expected `{valid_key}` to be valid secret key: {err}"));
    }
    for invalid_key in [
        "",
        "   ",
        "../secret",
        "key/sub",
        "key with space",
        "key:colon",
        "key$var",
        "key\0nul",
        &"A".repeat(65),
    ] {
        assert!(
            validate_secret_key_name(invalid_key).is_err(),
            "expected `{invalid_key:?}` to be rejected as secret key"
        );
    }

    // 2. `ext["zonda.media_provenance"]` structured roundtrip on `zonda_doc::Project`.
    assert_eq!(MEDIA_PROVENANCE_EXT_NAMESPACE, "zonda.media_provenance");
    let mut project =
        Project::new("Provenance Test", "2026-12-20T00:00:00Z").expect("new project");
    assert!(
        read_media_provenance_ext(&project)
            .expect("read empty provenance")
            .is_none()
    );

    let mut sanitized_params = BTreeMap::new();
    sanitized_params.insert("prompt".to_string(), json!("editorial studio portrait"));
    sanitized_params.insert("seed".to_string(), json!(42));

    let entry = MediaProvenanceEntry {
        asset_id: "media-gen-1".to_string(),
        relative_path: "assets/gen-1.png".to_string(),
        tool_id: "user.cloud.image".to_string(),
        tool_kind: MediaToolKind::ImageGen,
        backend_kind: MediaToolBackendKind::HttpAsync,
        created_at: "2026-12-20T00:01:00Z".to_string(),
        sanitized_params,
        asset_sha256: "a".repeat(64),
    };
    let mut entries = BTreeMap::new();
    entries.insert(entry.asset_id.clone(), entry.clone());
    let ext_doc = MediaProvenanceExt {
        schema_version: MEDIA_PROVENANCE_SCHEMA_VERSION,
        entries,
    };

    project.ext.insert(
        MEDIA_PROVENANCE_EXT_NAMESPACE.to_string(),
        serde_json::to_value(&ext_doc).expect("serialize provenance ext"),
    );
    project.validate().expect("project with provenance ext validates");

    let loaded = read_media_provenance_ext(&project)
        .expect("read provenance ext")
        .expect("provenance present");
    assert_eq!(loaded, ext_doc);
    assert_eq!(loaded.entries.get("media-gen-1"), Some(&entry));

    // 3. Layer firewall: `zonda-doc` must stay strictly free of network/provider/vendor crates.
    let doc_cargo = fs::read_to_string(repo_root().join("crates/zonda-doc/Cargo.toml"))
        .expect("read zonda-doc Cargo.toml")
        .to_ascii_lowercase();
    for forbidden in [
        "reqwest",
        "hyper",
        "axum",
        "tokio",
        "rustls",
        "native-tls",
        "openai",
        "replicate",
        "stability",
        "elevenlabs",
        "fal-ai",
    ] {
        assert!(
            !doc_cargo.contains(forbidden),
            "ADR-0001/ADR-0005 violation: `zonda-doc/Cargo.toml` must not depend on `{forbidden}`"
        );
    }
}
