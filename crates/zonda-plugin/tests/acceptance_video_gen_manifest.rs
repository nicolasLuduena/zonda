//! Frozen acceptance tests for Issue #140 (`VideoGenRequest` / `VideoGenResult` proto bounds,
//! `MediaToolKind::VideoGen` manifest validation for `HttpAsync` and `Subprocess` backends,
//! placeholder & extension validation, SSRF/credential/shell guards, and the built-in BYOK
//! video generation starter manifest).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_doc::MAX_CANVAS_DIMENSION;
use zonda_plugin::{
    ALLOWED_VIDEO_OUTPUT_EXTENSIONS, BUILTIN_VIDEO_GEN_STARTER_PLUGIN_ID,
    BUILTIN_VIDEO_GEN_STARTER_SECRET_KEY, BUILTIN_VIDEO_GEN_STARTER_TOOL_ID,
    DEFAULT_HTTP_MAX_DOWNLOAD_BYTES, DEFAULT_HTTP_MAX_RESPONSE_BYTES,
    DEFAULT_HTTP_MAX_POLL_ATTEMPTS, DEFAULT_HTTP_POLL_INTERVAL_MS,
    DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES, DEFAULT_MEDIA_TOOL_TIMEOUT_MS, HttpAsyncBackendConfig,
    HttpEndpointPolicy, HttpMethod, HttpPollSpec, HttpResultSpec, HttpSubmitSpec,
    MEDIA_TOOL_MANIFEST_FILE_NAME, MediaToolBackend, MediaToolBackendKind, MediaToolKind,
    MediaToolManifest, MediaToolOutputFormat, PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME,
    PluginError, PluginRegistry, PluginSource, SubprocessBackendConfig, VIDEO_GEN_PLACEHOLDERS,
    builtin_video_gen_starter_manifest, validate_video_gen_manifest,
};
use zonda_proto::{
    MAX_VIDEO_GEN_ASPECT_RATIO_BYTES, MAX_VIDEO_GEN_DURATION_SECS, MAX_VIDEO_GEN_PROMPT_BYTES,
    MIN_VIDEO_GEN_DURATION_SECS, ProtoError, VideoGenRequest, VideoGenResult,
};
use zonda_time::{FrameRate, Ticks};

fn sample_video_gen_http_manifest(
    id: &str,
    submit_url: &str,
    poll_url: &str,
    output_ext: &str,
) -> MediaToolManifest {
    let mut headers = BTreeMap::new();
    headers.insert(
        "Authorization".to_string(),
        format!("Bearer ${{secret:{BUILTIN_VIDEO_GEN_STARTER_SECRET_KEY}}}"),
    );

    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: id.to_string(),
        name: "BYOK Video Generator".to_string(),
        version: "1.0.0".to_string(),
        description: Some("Declarative BYOK async video generation tool".to_string()),
        kind: MediaToolKind::VideoGen,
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
                    "reference_image": "{reference_image_path}",
                    "end_frame": "{end_frame_path}",
                    "aspect_ratio": "{aspect_ratio}",
                    "duration_secs": "{duration_secs}",
                    "seed": "{seed}",
                    "width": 1280,
                    "height": 720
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
                output_extension: output_ext.to_string(),
            },
            timeout_ms: 180_000,
            max_response_bytes: DEFAULT_HTTP_MAX_RESPONSE_BYTES,
            max_download_bytes: DEFAULT_HTTP_MAX_DOWNLOAD_BYTES,
        })),
    }
}

fn sample_video_gen_subprocess_manifest(
    id: &str,
    binary: &str,
    output_ext: &str,
) -> MediaToolManifest {
    let mut env = BTreeMap::new();
    env.insert(
        "VIDEO_PROVIDER_KEY".to_string(),
        format!("${{secret:{BUILTIN_VIDEO_GEN_STARTER_SECRET_KEY}}}"),
    );

    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: id.to_string(),
        name: "Local Video Generator CLI".to_string(),
        version: "1.0.0".to_string(),
        description: Some("Local subprocess video generation tool".to_string()),
        kind: MediaToolKind::VideoGen,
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
                "--reference-image".to_string(),
                "{reference_image_path}".to_string(),
                "--end-frame".to_string(),
                "{end_frame_path}".to_string(),
                "--aspect-ratio".to_string(),
                "{aspect_ratio}".to_string(),
                "--duration-secs".to_string(),
                "{duration_secs}".to_string(),
                "--seed".to_string(),
                "{seed}".to_string(),
                "--out".to_string(),
                "{output_path}".to_string(),
            ],
            env,
            timeout_ms: 120_000,
            max_output_bytes: 16 * 1024 * 1024,
            output_extension: Some(output_ext.to_string()),
        })),
    }
}

#[test]
fn video_gen_request_and_result_proto_bounds_and_strict_serde() {
    assert_eq!(MAX_VIDEO_GEN_PROMPT_BYTES, 4096);
    assert_eq!(MIN_VIDEO_GEN_DURATION_SECS, 1);
    assert_eq!(MAX_VIDEO_GEN_DURATION_SECS, 60);
    assert_eq!(MAX_VIDEO_GEN_ASPECT_RATIO_BYTES, 32);

    // 1. Minimal request deserializes optional fields to None and validates cleanly.
    let minimal: VideoGenRequest =
        serde_json::from_value(json!({ "prompt": "Slow push-in on a ceramic cup at dawn" }))
            .expect("minimal VideoGenRequest deserializes");
    assert_eq!(minimal.tool_id, None);
    assert_eq!(minimal.reference_image_asset_id, None);
    assert_eq!(minimal.end_frame_asset_id, None);
    assert_eq!(minimal.aspect_ratio, None);
    assert_eq!(minimal.duration_secs, None);
    assert_eq!(minimal.seed, None);
    assert_eq!(minimal.deliverable_id, None);
    assert_eq!(minimal.track_id, None);
    assert_eq!(minimal.timeline_start_ticks, None);
    minimal.validate().expect("minimal request validates");

    // 2. Full request at exact boundary values validates and roundtrips strictly.
    let full = VideoGenRequest {
        tool_id: Some("zonda.tool.video-gen-byok".to_string()),
        prompt: "a".repeat(MAX_VIDEO_GEN_PROMPT_BYTES),
        reference_image_asset_id: Some("asset-start-frame".to_string()),
        end_frame_asset_id: Some("asset-end-frame".to_string()),
        aspect_ratio: Some("16:9".to_string()),
        duration_secs: Some(MAX_VIDEO_GEN_DURATION_SECS),
        seed: Some(987_654_321),
        deliverable_id: Some("deliv-hero".to_string()),
        track_id: Some("track-v1".to_string()),
        timeline_start_ticks: Some(Ticks::from_seconds(2).expect("2s")),
    };
    full.validate().expect("full boundary request validates");
    let encoded = serde_json::to_value(&full).expect("serialize full request");
    let decoded: VideoGenRequest =
        serde_json::from_value(encoded.clone()).expect("deserialize full request");
    assert_eq!(decoded, full);

    let mut with_unknown = encoded.as_object().cloned().expect("object");
    with_unknown.insert("unexpected_field".to_string(), json!(true));
    assert!(
        serde_json::from_value::<VideoGenRequest>(Value::Object(with_unknown)).is_err(),
        "VideoGenRequest must deny unknown fields"
    );

    // Minimum duration and common aspect ratios pass validation.
    for ar in ["16:9", "9:16", "1:1", "4:5", "21:9"] {
        let req = VideoGenRequest {
            tool_id: None,
            prompt: "editorial tracking shot".to_string(),
            reference_image_asset_id: None,
            end_frame_asset_id: None,
            aspect_ratio: Some(ar.to_string()),
            duration_secs: Some(MIN_VIDEO_GEN_DURATION_SECS),
            seed: None,
            deliverable_id: None,
            track_id: None,
            timeline_start_ticks: Some(Ticks::ZERO),
        };
        req.validate()
            .unwrap_or_else(|err| panic!("aspect_ratio `{ar}` must validate: {err}"));
    }

    // 3. Invalid prompts rejected.
    for bad_prompt in [
        String::new(),
        "   \n\t  ".to_string(),
        "x".repeat(MAX_VIDEO_GEN_PROMPT_BYTES + 1),
    ] {
        let mut req = minimal.clone();
        req.prompt = bad_prompt;
        let err: ProtoError = req
            .validate()
            .expect_err("invalid prompt must fail validation");
        assert!(!err.to_string().is_empty());
    }

    // 4. Invalid durations (zero, negative, excessive) rejected.
    for bad_dur in [0, -1, -60, i32::MIN, MAX_VIDEO_GEN_DURATION_SECS + 1, 9999] {
        let mut req = minimal.clone();
        req.duration_secs = Some(bad_dur);
        assert!(
            req.validate().is_err(),
            "duration_secs `{bad_dur}` must be rejected"
        );
    }

    // 5. Invalid aspect ratios rejected.
    let oversized_ar = format!("{}:9", "1".repeat(MAX_VIDEO_GEN_ASPECT_RATIO_BYTES));
    for bad_ar in [
        "",
        "   ",
        "wide",
        "16x9",
        "0:9",
        "16:0",
        "-16:9",
        "16:-9",
        "16:9:1",
        oversized_ar.as_str(),
    ] {
        let mut req = minimal.clone();
        req.aspect_ratio = Some(bad_ar.to_string());
        assert!(
            req.validate().is_err(),
            "aspect_ratio `{bad_ar:?}` must be rejected"
        );
    }

    // 6. Negative timeline_start_ticks rejected.
    let mut neg_ticks = minimal.clone();
    neg_ticks.timeline_start_ticks = Some(Ticks::new(-1));
    assert!(
        neg_ticks.validate().is_err(),
        "negative timeline_start_ticks must be rejected"
    );

    // 7. Traversal / empty identifiers rejected.
    for bad_id in ["", "   ", "../escape", "bad/id"] {
        let mut bad_tool = minimal.clone();
        bad_tool.tool_id = Some(bad_id.to_string());
        assert!(bad_tool.validate().is_err(), "bad tool_id `{bad_id:?}`");

        let mut bad_ref = minimal.clone();
        bad_ref.reference_image_asset_id = Some(bad_id.to_string());
        assert!(
            bad_ref.validate().is_err(),
            "bad reference_image_asset_id `{bad_id:?}`"
        );

        let mut bad_end = minimal.clone();
        bad_end.end_frame_asset_id = Some(bad_id.to_string());
        assert!(
            bad_end.validate().is_err(),
            "bad end_frame_asset_id `{bad_id:?}`"
        );

        let mut bad_deliv = minimal.clone();
        bad_deliv.deliverable_id = Some(bad_id.to_string());
        assert!(
            bad_deliv.validate().is_err(),
            "bad deliverable_id `{bad_id:?}`"
        );

        let mut bad_track = minimal.clone();
        bad_track.track_id = Some(bad_id.to_string());
        assert!(bad_track.validate().is_err(), "bad track_id `{bad_id:?}`");
    }

    // 8. VideoGenResult validation & strict serde.
    let valid_av_result = VideoGenResult {
        job_id: "mjob-0001".to_string(),
        asset_id: "media-video-1".to_string(),
        relative_path: "assets/media-video-1.mp4".to_string(),
        duration_ticks: Ticks::from_seconds(4).expect("4s"),
        width: 1280,
        height: 720,
        frame_rate: FrameRate::FPS_30,
        has_audio: true,
        clip_id: Some("clip-v1".to_string()),
        audio_clip_id: Some("clip-a1".to_string()),
    };
    valid_av_result.validate().expect("valid av result");

    let res_json = serde_json::to_value(&valid_av_result).expect("serialize VideoGenResult");
    let res_roundtrip: VideoGenResult =
        serde_json::from_value(res_json.clone()).expect("deserialize VideoGenResult");
    assert_eq!(res_roundtrip, valid_av_result);

    let mut res_unknown = res_json.as_object().cloned().expect("object");
    res_unknown.insert("extra".to_string(), json!(123));
    assert!(
        serde_json::from_value::<VideoGenResult>(Value::Object(res_unknown)).is_err(),
        "VideoGenResult must deny unknown fields"
    );

    let valid_video_only = VideoGenResult {
        has_audio: false,
        clip_id: None,
        audio_clip_id: None,
        ..valid_av_result.clone()
    };
    valid_video_only
        .validate()
        .expect("valid video-only result without timeline placement");

    // Reject invalid VideoGenResult fields.
    let mut bad_res = valid_av_result.clone();
    bad_res.job_id = String::new();
    assert!(bad_res.validate().is_err(), "empty job_id must fail");

    let mut bad_res = valid_av_result.clone();
    bad_res.asset_id = String::new();
    assert!(bad_res.validate().is_err(), "empty asset_id must fail");

    for bad_path in ["", "../escape.mp4", "/etc/passwd"] {
        let mut bad_res = valid_av_result.clone();
        bad_res.relative_path = bad_path.to_string();
        assert!(
            bad_res.validate().is_err(),
            "unsafe relative_path `{bad_path:?}` must fail"
        );
    }

    for bad_dur in [Ticks::ZERO, Ticks::new(-100)] {
        let mut bad_res = valid_av_result.clone();
        bad_res.duration_ticks = bad_dur;
        assert!(
            bad_res.validate().is_err(),
            "non-positive duration_ticks `{bad_dur:?}` must fail"
        );
    }

    for (w, h) in [
        (0, 720),
        (1280, 0),
        (MAX_CANVAS_DIMENSION + 1, 720),
        (1280, MAX_CANVAS_DIMENSION + 1),
    ] {
        let mut bad_res = valid_av_result.clone();
        bad_res.width = w;
        bad_res.height = h;
        assert!(
            bad_res.validate().is_err(),
            "invalid dimensions ({w}x{h}) must fail"
        );
    }
}

#[test]
fn validate_video_gen_manifest_checks_http_async_and_subprocess_rules_and_adversarial_inputs() {
    // 1. Canonical placeholder and extension constants match the spec.
    let expected_placeholders: BTreeSet<&str> = [
        "{prompt}",
        "{reference_image_path}",
        "{end_frame_path}",
        "{aspect_ratio}",
        "{duration_secs}",
        "{seed}",
        "{output_path}",
    ]
    .into_iter()
    .collect();
    let actual_placeholders: BTreeSet<&str> = VIDEO_GEN_PLACEHOLDERS.into_iter().collect();
    assert_eq!(actual_placeholders, expected_placeholders);

    let expected_exts: BTreeSet<&str> = ["mp4", "mov", "webm"].into_iter().collect();
    let actual_exts: BTreeSet<&str> = ALLOWED_VIDEO_OUTPUT_EXTENSIONS.into_iter().collect();
    assert_eq!(actual_exts, expected_exts);

    let strict = HttpEndpointPolicy::strict();
    let loopback = HttpEndpointPolicy::allow_loopback_for_tests();

    // 2. Valid HttpAsync & Subprocess manifests pass for all allowed video extensions.
    for ext in ALLOWED_VIDEO_OUTPUT_EXTENSIONS {
        let http_manifest = sample_video_gen_http_manifest(
            "user.cloud.video",
            "https://api.provider.example/v1/videos",
            "https://api.provider.example/v1/videos/{job_id}",
            ext,
        );
        validate_video_gen_manifest(&http_manifest, strict)
            .unwrap_or_else(|err| panic!("valid HttpAsync video_gen ({ext}) must pass: {err}"));

        let sub_manifest =
            sample_video_gen_subprocess_manifest("user.local.video", "zonda-video-cli", ext);
        validate_video_gen_manifest(&sub_manifest, strict)
            .unwrap_or_else(|err| panic!("valid Subprocess video_gen ({ext}) must pass: {err}"));
    }

    // Loopback HttpAsync rejected under strict policy, allowed under explicit test loopback policy.
    let loopback_manifest = sample_video_gen_http_manifest(
        "test.loopback.video",
        "http://127.0.0.1:43210/v1/videos",
        "http://127.0.0.1:43210/v1/videos/{job_id}",
        "mp4",
    );
    assert!(
        validate_video_gen_manifest(&loopback_manifest, strict).is_err(),
        "strict policy must reject loopback http:// video_gen manifest"
    );
    validate_video_gen_manifest(&loopback_manifest, loopback)
        .expect("explicit test loopback policy must accept loopback video_gen manifest");

    // 3. Wrong MediaToolKind or wrong output_format rejected.
    let mut wrong_kind = sample_video_gen_http_manifest(
        "bad.kind",
        "https://api.provider.example/v1/videos",
        "https://api.provider.example/v1/videos/{job_id}",
        "mp4",
    );
    wrong_kind.kind = MediaToolKind::ImageGen;
    assert!(validate_video_gen_manifest(&wrong_kind, strict).is_err());

    let mut wrong_format = sample_video_gen_http_manifest(
        "bad.format",
        "https://api.provider.example/v1/videos",
        "https://api.provider.example/v1/videos/{job_id}",
        "mp4",
    );
    wrong_format.output_format = MediaToolOutputFormat::WhisperJson;
    assert!(validate_video_gen_manifest(&wrong_format, strict).is_err());

    // 4. Disallowed video output extensions rejected for both HttpAsync and Subprocess.
    for bad_ext in ["png", "jpg", "webp", "wav", "mp3", "gif", "sh", "exe", "", "../mp4"] {
        let bad_http = sample_video_gen_http_manifest(
            "bad.http.ext",
            "https://api.provider.example/v1/videos",
            "https://api.provider.example/v1/videos/{job_id}",
            bad_ext,
        );
        assert!(
            validate_video_gen_manifest(&bad_http, strict).is_err(),
            "HttpAsync video_gen must reject non-video extension `{bad_ext:?}`"
        );

        let bad_sub =
            sample_video_gen_subprocess_manifest("bad.sub.ext", "zonda-video-cli", bad_ext);
        assert!(
            validate_video_gen_manifest(&bad_sub, strict).is_err(),
            "Subprocess video_gen must reject non-video extension `{bad_ext:?}`"
        );
    }

    // 5. Invalid static dimensions in HttpAsync body_template rejected (0, negative, > MAX_CANVAS_DIMENSION).
    let over_max_dim = i64::from(MAX_CANVAS_DIMENSION) + 1;
    for (w, h) in [
        (0_i64, 720_i64),
        (1280, 0),
        (-1280, 720),
        (1280, -720),
        (over_max_dim, 720),
        (1280, over_max_dim),
    ] {
        let mut bad_dim = sample_video_gen_http_manifest(
            "bad.dim",
            "https://api.provider.example/v1/videos",
            "https://api.provider.example/v1/videos/{job_id}",
            "mp4",
        );
        if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = bad_dim.backend {
            cfg.submit.body_template = json!({
                "prompt": "{prompt}",
                "width": w,
                "height": h
            });
        }
        assert!(
            validate_video_gen_manifest(&bad_dim, strict).is_err(),
            "HttpAsync video_gen must reject static dimensions ({w}x{h})"
        );
    }

    // 6. Invalid static durations in HttpAsync body_template rejected (0, negative, > MAX_VIDEO_GEN_DURATION_SECS).
    for bad_dur in [0_i64, -5, i64::from(MAX_VIDEO_GEN_DURATION_SECS) + 1] {
        let mut bad_dur_manifest = sample_video_gen_http_manifest(
            "bad.dur",
            "https://api.provider.example/v1/videos",
            "https://api.provider.example/v1/videos/{job_id}",
            "mp4",
        );
        if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = bad_dur_manifest.backend {
            cfg.submit.body_template = json!({
                "prompt": "{prompt}",
                "duration_secs": bad_dur
            });
        }
        assert!(
            validate_video_gen_manifest(&bad_dur_manifest, strict).is_err(),
            "HttpAsync video_gen must reject static duration_secs `{bad_dur}`"
        );
    }

    // 7. Unknown / unsupported placeholders rejected in HttpAsync body_template and Subprocess args_template.
    let mut bad_http_ph = sample_video_gen_http_manifest(
        "bad.http.placeholder",
        "https://api.provider.example/v1/videos",
        "https://api.provider.example/v1/videos/{job_id}",
        "mp4",
    );
    if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = bad_http_ph.backend {
        cfg.submit.body_template = json!({
            "prompt": "{prompt}",
            "injected": "{unknown_placeholder}"
        });
    }
    assert!(
        validate_video_gen_manifest(&bad_http_ph, strict).is_err(),
        "unknown placeholder in HttpAsync body_template must be rejected"
    );

    let mut bad_sub_ph =
        sample_video_gen_subprocess_manifest("bad.sub.placeholder", "zonda-video-cli", "mp4");
    if let Some(MediaToolBackend::Subprocess(ref mut cfg)) = bad_sub_ph.backend {
        cfg.args_template.push("{unknown_placeholder}".to_string());
    }
    assert!(
        validate_video_gen_manifest(&bad_sub_ph, strict).is_err(),
        "unknown placeholder in Subprocess args_template must be rejected"
    );

    // 8. Raw credentials rejected in HttpAsync headers/body and Subprocess env/args.
    let mut raw_header = sample_video_gen_http_manifest(
        "bad.raw.header",
        "https://api.provider.example/v1/videos",
        "https://api.provider.example/v1/videos/{job_id}",
        "mp4",
    );
    if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = raw_header.backend {
        cfg.submit.headers.insert(
            "Authorization".to_string(),
            "Bearer sk-live-raw-video-secret-123456".to_string(),
        );
    }
    assert!(validate_video_gen_manifest(&raw_header, strict).is_err());

    let mut raw_sub_env =
        sample_video_gen_subprocess_manifest("bad.raw.env", "zonda-video-cli", "mp4");
    if let Some(MediaToolBackend::Subprocess(ref mut cfg)) = raw_sub_env.backend {
        cfg.env.insert(
            "VIDEO_API_KEY".to_string(),
            "sk-live-raw-video-secret-123456".to_string(),
        );
    }
    assert!(validate_video_gen_manifest(&raw_sub_env, strict).is_err());

    // 9. Forbidden shell binaries rejected in Subprocess video_gen manifests.
    for shell_bin in ["sh", "/bin/bash", "zsh", "cmd.exe", "powershell", "../bin/cli"] {
        let bad_shell = sample_video_gen_subprocess_manifest("bad.shell", shell_bin, "mp4");
        let err: PluginError = validate_video_gen_manifest(&bad_shell, strict)
            .expect_err("shell binary must be rejected");
        assert!(!err.to_string().is_empty());
    }

    // 10. SSRF and plaintext non-loopback HTTP targets rejected.
    for ssrf_url in [
        "http://api.provider.example/v1/videos",
        "https://169.254.169.254/latest/meta-data/",
        "https://10.0.0.1/v1/videos",
        "https://192.168.1.50/v1/videos",
        "https://127.0.0.1/v1/videos",
        "https://[::1]/v1/videos",
    ] {
        let bad_ssrf = sample_video_gen_http_manifest(
            "bad.ssrf",
            ssrf_url,
            "https://api.provider.example/v1/videos/{job_id}",
            "mp4",
        );
        assert!(
            validate_video_gen_manifest(&bad_ssrf, strict).is_err(),
            "SSRF URL `{ssrf_url}` must fail strict validation"
        );
    }
}

#[test]
fn builtin_video_gen_starter_manifest_is_valid_unconfigured_byok_and_discovered_in_registry() {
    assert_eq!(
        BUILTIN_VIDEO_GEN_STARTER_PLUGIN_ID,
        "zonda.builtin.video-gen-byok"
    );
    assert_eq!(BUILTIN_VIDEO_GEN_STARTER_TOOL_ID, "zonda.tool.video-gen-byok");
    assert_eq!(BUILTIN_VIDEO_GEN_STARTER_SECRET_KEY, "VIDEO_GEN_API_KEY");

    let starter = builtin_video_gen_starter_manifest();
    assert_eq!(starter.id, BUILTIN_VIDEO_GEN_STARTER_TOOL_ID);
    assert_eq!(starter.kind, MediaToolKind::VideoGen);
    assert_eq!(starter.output_format, MediaToolOutputFormat::BinaryArtifact);
    assert_eq!(starter.backend_kind(), MediaToolBackendKind::HttpAsync);

    validate_video_gen_manifest(&starter, HttpEndpointPolicy::strict())
        .expect("built-in video_gen BYOK starter manifest must pass strict validation");

    let serialized = serde_json::to_string(&starter).expect("serialize starter manifest");
    assert!(
        serialized.contains(&format!("${{secret:{BUILTIN_VIDEO_GEN_STARTER_SECRET_KEY}}}")),
        "built-in starter manifest must reference `${{secret:{BUILTIN_VIDEO_GEN_STARTER_SECRET_KEY}}}`: {serialized}"
    );
    assert!(
        serialized.contains("{prompt}"),
        "built-in starter manifest must reference `{{prompt}}` placeholder: {serialized}"
    );

    // Discovered automatically in PluginRegistry::discover as Builtin.
    let registry = PluginRegistry::discover(None, None).expect("discover built-in registry");
    let resolved = registry
        .media_tool(BUILTIN_VIDEO_GEN_STARTER_TOOL_ID)
        .expect("PluginRegistry::discover must register built-in video_gen starter tool");
    assert_eq!(resolved.source, PluginSource::BuiltIn);
    assert_eq!(resolved.plugin_id, BUILTIN_VIDEO_GEN_STARTER_PLUGIN_ID);
    assert_eq!(resolved.tool, starter);

    // Project-local manifest can cleanly override the built-in starter tool ID.
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("proj");
    let override_manifest = sample_video_gen_http_manifest(
        BUILTIN_VIDEO_GEN_STARTER_TOOL_ID,
        "https://custom-video.provider.example/v1/generate",
        "https://custom-video.provider.example/v1/jobs/{job_id}",
        "mp4",
    );
    let override_path = project_dir
        .join(PLUGINS_DIR_NAME)
        .join("custom-video-gen")
        .join(MEDIA_TOOL_MANIFEST_FILE_NAME);
    fs::create_dir_all(override_path.parent().expect("parent")).expect("mkdir");
    fs::write(
        &override_path,
        serde_json::to_string_pretty(&override_manifest).expect("serialize override"),
    )
    .expect("write override manifest");

    let overridden_reg =
        PluginRegistry::discover(None, Some(&project_dir)).expect("discover with project override");
    let overridden = overridden_reg
        .media_tool(BUILTIN_VIDEO_GEN_STARTER_TOOL_ID)
        .expect("overridden starter tool present");
    assert_eq!(overridden.source, PluginSource::ProjectLocal);
    assert_eq!(overridden.tool, override_manifest);
}
