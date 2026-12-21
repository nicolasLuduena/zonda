//! Frozen acceptance tests for Issue #138 (`zonda-plugin` `MediaToolKind::MatteSegment` manifests,
//! `{input_image_path}` / `{output_path}` / `{hint_json}` placeholders, `PluginRegistry` kind
//! filtering, and `MediaProvenanceEntry::source_asset_id()` without breaking frozen struct literals).

use std::collections::BTreeMap;
use std::fs;

use serde_json::json;
use tempfile::TempDir;
use zonda_doc::Project;
use zonda_plugin::{
    DEFAULT_HTTP_MAX_DOWNLOAD_BYTES, DEFAULT_HTTP_MAX_RESPONSE_BYTES,
    DEFAULT_HTTP_POLL_INTERVAL_MS, HttpAsyncBackendConfig, HttpEndpointPolicy, HttpMethod,
    HttpPollSpec, HttpResultSpec, HttpSubmitSpec, MEDIA_PROVENANCE_EXT_NAMESPACE,
    MEDIA_PROVENANCE_SCHEMA_VERSION, MEDIA_PROVENANCE_SOURCE_ASSET_ID_KEY,
    MEDIA_TOOL_MANIFEST_FILE_NAME, MediaProvenanceEntry, MediaProvenanceExt, MediaToolBackend,
    MediaToolBackendKind, MediaToolKind, MediaToolManifest, MediaToolOutputFormat,
    PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, PluginParseLimits, PluginRegistry,
    SubprocessBackendConfig, read_media_provenance_ext,
};

#[test]
fn media_tool_kind_matte_segment_exhaustive_and_serde() {
    let encoded = serde_json::to_value(MediaToolKind::MatteSegment).expect("serialize");
    assert_eq!(encoded, json!("matte_segment"));
    let decoded: MediaToolKind = serde_json::from_value(encoded).expect("deserialize");
    assert_eq!(decoded, MediaToolKind::MatteSegment);

    // Exhaustive match over all MediaToolKind variants.
    let all = [
        MediaToolKind::Transcribe,
        MediaToolKind::ImageGen,
        MediaToolKind::MatteSegment,
        MediaToolKind::AudioSynth,
        MediaToolKind::VideoGen,
        MediaToolKind::InpaintEdit,
    ];
    for kind in all {
        let label = match kind {
            MediaToolKind::Transcribe => "transcribe",
            MediaToolKind::ImageGen => "image_gen",
            MediaToolKind::MatteSegment => "matte_segment",
            MediaToolKind::AudioSynth => "audio_synth",
            MediaToolKind::VideoGen => "video_gen",
            MediaToolKind::InpaintEdit => "inpaint_edit",
        };
        assert_eq!(serde_json::to_value(kind).expect("serialize kind"), json!(label));
    }
}

#[test]
fn matte_segment_subprocess_manifest_supports_input_output_and_hint_placeholders() {
    let with_hint_json = json!({
        "schema_version": PLUGIN_MANIFEST_SCHEMA_VERSION,
        "id": "user.matte.birefnet-local",
        "name": "Local BiRefNet Cutout",
        "version": "1.0.0",
        "description": "Local non-destructive RGBA background removal",
        "kind": "matte_segment",
        "output_format": "binary_artifact",
        "backend": {
            "type": "subprocess",
            "binary": "birefnet-cli",
            "args_template": [
                "--input-image", "{input_image_path}",
                "--out", "{output_path}",
                "--hint-json", "{hint_json}"
            ],
            "env": {
                "OMP_NUM_THREADS": "4"
            },
            "timeout_ms": 60000,
            "max_output_bytes": 16777216,
            "output_extension": "png"
        }
    });
    let bytes = serde_json::to_vec(&with_hint_json).expect("serialize manifest");
    let manifest = MediaToolManifest::from_json_bytes(&bytes)
        .expect("MatteSegment subprocess manifest with {hint_json} must validate");
    assert_eq!(manifest.kind, MediaToolKind::MatteSegment);
    assert_eq!(manifest.output_format, MediaToolOutputFormat::BinaryArtifact);
    assert_eq!(manifest.backend_kind(), MediaToolBackendKind::Subprocess);
    assert!(manifest.uses_output_file());

    // Without optional `{hint_json}` placeholder also validates cleanly.
    let without_hint_json = json!({
        "schema_version": PLUGIN_MANIFEST_SCHEMA_VERSION,
        "id": "user.matte.rembg-local",
        "name": "Local rembg Cutout",
        "version": "1.0.0",
        "kind": "matte_segment",
        "output_format": "binary_artifact",
        "backend": {
            "type": "subprocess",
            "binary": "rembg",
            "args_template": ["i", "{input_image_path}", "{output_path}"],
            "env": {},
            "timeout_ms": 60000,
            "max_output_bytes": 16777216,
            "output_extension": "png"
        }
    });
    let rembg_bytes = serde_json::to_vec(&without_hint_json).expect("serialize rembg manifest");
    let rembg = MediaToolManifest::from_json_bytes(&rembg_bytes)
        .expect("MatteSegment subprocess manifest without {hint_json} must validate");
    assert_eq!(rembg.kind, MediaToolKind::MatteSegment);

    // Adversarial: shell wrapper binary, secret ref in argv, and unclosed placeholder rejected.
    for bad_binary in ["sh", "bash", "cmd.exe", "powershell"] {
        let mut bad = manifest.clone();
        bad.backend = Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: bad_binary.to_string(),
            args_template: vec![
                "--input-image".to_string(),
                "{input_image_path}".to_string(),
                "--out".to_string(),
                "{output_path}".to_string(),
            ],
            env: BTreeMap::new(),
            timeout_ms: 10_000,
            max_output_bytes: 1024 * 1024,
            output_extension: Some("png".to_string()),
        }));
        assert!(
            bad.validate().is_err(),
            "shell binary `{bad_binary}` must be rejected"
        );
    }

    let mut bad_secret_argv = manifest.clone();
    bad_secret_argv.backend = Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
        binary: "rembg".to_string(),
        args_template: vec![
            "--api-key".to_string(),
            "${secret:MY_KEY}".to_string(),
            "{input_image_path}".to_string(),
            "{output_path}".to_string(),
        ],
        env: BTreeMap::new(),
        timeout_ms: 10_000,
        max_output_bytes: 1024 * 1024,
        output_extension: Some("png".to_string()),
    }));
    assert!(
        bad_secret_argv.validate().is_err(),
        "secret refs in subprocess args_template must be rejected"
    );

    let mut unclosed_placeholder = manifest;
    unclosed_placeholder.backend = Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
        binary: "rembg".to_string(),
        args_template: vec!["--hint".to_string(), "{hint_json".to_string()],
        env: BTreeMap::new(),
        timeout_ms: 10_000,
        max_output_bytes: 1024 * 1024,
        output_extension: Some("png".to_string()),
    }));
    assert!(
        unclosed_placeholder.validate().is_err(),
        "unclosed placeholder in args_template must be rejected"
    );
}

#[test]
fn matte_segment_http_async_manifest_validation_and_policy_enforcement() {
    let mut headers = BTreeMap::new();
    headers.insert(
        "Authorization".to_string(),
        "Bearer ${secret:MATTE_CLOUD_KEY}".to_string(),
    );

    let make_manifest = |submit_url: &str, poll_url: &str| MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "user.matte.cloud".to_string(),
        name: "Cloud Matte Cutout".to_string(),
        version: "1.0.0".to_string(),
        description: Some("BYOK HTTPS background removal".to_string()),
        kind: MediaToolKind::MatteSegment,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: 60_000,
        max_output_bytes: 4 * 1024 * 1024,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
            submit: HttpSubmitSpec {
                url: submit_url.to_string(),
                method: HttpMethod::Post,
                headers: headers.clone(),
                body_template: json!({
                    "image_base64": "{input_image_base64}",
                    "hint_json": "{hint_json}"
                }),
                job_id_path: Some("id".to_string()),
            },
            poll: Some(HttpPollSpec {
                url_template: poll_url.to_string(),
                method: HttpMethod::Get,
                headers: headers.clone(),
                interval_ms: DEFAULT_HTTP_POLL_INTERVAL_MS,
                max_attempts: 10,
                status_path: "status".to_string(),
                progress_path: Some("progress".to_string()),
                succeeded_values: vec!["succeeded".to_string()],
                failed_values: vec!["failed".to_string()],
                error_path: Some("error".to_string()),
            }),
            result: HttpResultSpec {
                result_url_path: Some("output.url".to_string()),
                result_base64_path: None,
                output_extension: "png".to_string(),
            },
            timeout_ms: 60_000,
            max_response_bytes: DEFAULT_HTTP_MAX_RESPONSE_BYTES,
            max_download_bytes: DEFAULT_HTTP_MAX_DOWNLOAD_BYTES,
        })),
    };

    // Production HTTPS endpoint validates under strict policy.
    let https_manifest = make_manifest(
        "https://api.example.com/v1/matte/jobs",
        "https://api.example.com/v1/matte/jobs/{job_id}",
    );
    https_manifest
        .validate_with_policy(HttpEndpointPolicy::strict())
        .expect("HTTPS MatteSegment manifest must pass strict policy");

    // Loopback HTTP endpoint rejected under strict policy, accepted under loopback test policy.
    let loopback_manifest = make_manifest(
        "http://127.0.0.1:45555/v1/matte/jobs",
        "http://127.0.0.1:45555/v1/matte/jobs/{job_id}",
    );
    assert!(
        loopback_manifest
            .validate_with_policy(HttpEndpointPolicy::strict())
            .is_err(),
        "loopback HTTP must be rejected under strict policy"
    );
    loopback_manifest
        .validate_with_policy(HttpEndpointPolicy::allow_loopback_for_tests())
        .expect("loopback HTTP must pass explicit test loopback policy");

    // SSRF metadata target rejected under both policies.
    let ssrf_manifest = make_manifest(
        "https://169.254.169.254/latest/meta-data",
        "https://169.254.169.254/latest/{job_id}",
    );
    assert!(ssrf_manifest.validate_with_policy(HttpEndpointPolicy::strict()).is_err());
    assert!(
        ssrf_manifest
            .validate_with_policy(HttpEndpointPolicy::allow_loopback_for_tests())
            .is_err()
    );
}

#[test]
fn plugin_registry_discovers_matte_segment_tools_and_filters_by_kind() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("proj");
    let tool_dir = project_dir.join(PLUGINS_DIR_NAME).join("local-matte");
    fs::create_dir_all(&tool_dir).expect("create tool dir");

    let manifest = json!({
        "schema_version": PLUGIN_MANIFEST_SCHEMA_VERSION,
        "id": "proj.matte.local",
        "name": "Project Local Cutout",
        "version": "1.0.0",
        "kind": "matte_segment",
        "output_format": "binary_artifact",
        "backend": {
            "type": "subprocess",
            "binary": "rembg",
            "args_template": ["--input-image", "{input_image_path}", "--out", "{output_path}"],
            "env": {},
            "timeout_ms": 30000,
            "max_output_bytes": 16777216,
            "output_extension": "png"
        }
    });
    fs::write(
        tool_dir.join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        serde_json::to_vec_pretty(&manifest).expect("serialize tool.json"),
    )
    .expect("write tool.json");

    // Before adding project dir, built-in registry has zero MatteSegment tools.
    let global_only = PluginRegistry::discover_with_policy(
        None,
        None,
        PluginParseLimits::default(),
        HttpEndpointPolicy::strict(),
    )
    .expect("discover builtins");
    assert!(
        global_only
            .media_tools_by_kind(MediaToolKind::MatteSegment)
            .is_empty(),
        "default built-in plugins must not report a MatteSegment tool until user configures one"
    );
    assert!(
        !global_only
            .media_tools_by_kind(MediaToolKind::Transcribe)
            .is_empty(),
        "built-in Whisper tool must appear under MediaToolKind::Transcribe"
    );

    // With project dir, registry discovers the MatteSegment tool and filters by kind cleanly.
    let with_project = PluginRegistry::discover_with_policy(
        None,
        Some(&project_dir),
        PluginParseLimits::default(),
        HttpEndpointPolicy::strict(),
    )
    .expect("discover with project matte tool");
    let matte_tools = with_project.media_tools_by_kind(MediaToolKind::MatteSegment);
    assert_eq!(matte_tools.len(), 1);
    assert_eq!(matte_tools[0].tool.id, "proj.matte.local");
    assert_eq!(matte_tools[0].tool.kind, MediaToolKind::MatteSegment);
}

#[test]
fn media_provenance_entry_source_asset_id_helper_preserves_struct_compatibility() {
    assert_eq!(MEDIA_PROVENANCE_SOURCE_ASSET_ID_KEY, "source_asset_id");

    let mut sanitized_params = BTreeMap::new();
    sanitized_params.insert(
        MEDIA_PROVENANCE_SOURCE_ASSET_ID_KEY.to_string(),
        json!("media-src-hero"),
    );
    sanitized_params.insert("apply_mode".to_string(), json!("replace_layer_asset"));

    // Constructed using the exact frozen MediaProvenanceEntry field set (zero breaking fields).
    let entry = MediaProvenanceEntry {
        asset_id: "media-cutout-1".to_string(),
        relative_path: "assets/media-cutout-1.png".to_string(),
        tool_id: "proj.matte.local".to_string(),
        tool_kind: MediaToolKind::MatteSegment,
        backend_kind: MediaToolBackendKind::Subprocess,
        created_at: "2026-12-21T00:00:00Z".to_string(),
        sanitized_params,
        asset_sha256: "a".repeat(64),
    };
    entry.validate().expect("provenance entry validates");
    assert_eq!(entry.source_asset_id(), Some("media-src-hero"));

    let mut ext = MediaProvenanceExt {
        schema_version: MEDIA_PROVENANCE_SCHEMA_VERSION,
        entries: BTreeMap::new(),
    };
    ext.entries.insert(entry.asset_id.clone(), entry);

    let mut project =
        Project::new("Cutout Provenance Test", "2026-12-21T00:00:00Z").expect("new project");
    project.ext.insert(
        MEDIA_PROVENANCE_EXT_NAMESPACE.to_string(),
        serde_json::to_value(&ext).expect("serialize provenance ext"),
    );

    let loaded = read_media_provenance_ext(&project)
        .expect("read provenance ext")
        .expect("provenance ext present");
    let roundtrip = loaded
        .entries
        .get("media-cutout-1")
        .expect("cutout entry present");
    assert_eq!(roundtrip.tool_kind, MediaToolKind::MatteSegment);
    assert_eq!(roundtrip.source_asset_id(), Some("media-src-hero"));

    // Absent or non-string source_asset_id returns None cleanly.
    let mut without_source = roundtrip.clone();
    without_source.sanitized_params.clear();
    assert_eq!(without_source.source_asset_id(), None);

    without_source.sanitized_params.insert(
        MEDIA_PROVENANCE_SOURCE_ASSET_ID_KEY.to_string(),
        json!(12345),
    );
    assert_eq!(without_source.source_asset_id(), None);
}
