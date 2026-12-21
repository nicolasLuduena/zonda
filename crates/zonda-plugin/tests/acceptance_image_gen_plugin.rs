//! Frozen acceptance tests for Issue #137 (`zonda-plugin` `MediaToolKind::ImageGen` manifest
//! validation, supported raster extension enforcement, starter BYOK/local templates that are NEVER
//! auto-registered by `PluginRegistry::discover`, and `zonda-mock-media-tool` image-gen CLI flags).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use serde_json::json;
use tempfile::TempDir;
use zonda_doc::sha256_file;
use zonda_plugin::{
    DEFAULT_HTTP_MAX_DOWNLOAD_BYTES, DEFAULT_HTTP_MAX_POLL_ATTEMPTS,
    DEFAULT_HTTP_MAX_RESPONSE_BYTES, DEFAULT_HTTP_POLL_INTERVAL_MS,
    DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES, DEFAULT_MEDIA_TOOL_TIMEOUT_MS, HttpAsyncBackendConfig,
    HttpEndpointPolicy, HttpMethod, HttpPollSpec, HttpResultSpec, HttpSubmitSpec,
    IMAGE_GEN_SUPPORTED_EXTENSIONS, MEDIA_TOOL_MANIFEST_FILE_NAME, MediaToolBackend,
    MediaToolBackendKind, MediaToolKind, MediaToolManifest, MediaToolOutputFormat,
    PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, PluginRegistry, PluginSource,
    STARTER_IMAGE_GEN_BYOK_TOOL_ID, STARTER_IMAGE_GEN_LOCAL_TOOL_ID, SubprocessBackendConfig,
    builtin_image_gen_starter_templates, find_mock_media_tool_binary,
    is_supported_image_gen_extension, starter_image_gen_byok_manifest,
    starter_image_gen_local_manifest,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-plugin sits two levels below repo root")
        .to_path_buf()
}

fn fixture_quad_png() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn ensure_mock_media_tool_binary() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        if let Ok(found) = find_mock_media_tool_binary() {
            return found;
        }
        let exe_name = if cfg!(windows) {
            "zonda-mock-media-tool.exe"
        } else {
            "zonda-mock-media-tool"
        };
        let current = std::env::current_exe().expect("current_exe");
        let target_profile = current
            .parent()
            .and_then(|p| {
                if p.file_name().and_then(|n| n.to_str()) == Some("deps") {
                    p.parent()
                } else {
                    Some(p)
                }
            })
            .expect("target profile dir");
        let candidate = target_profile.join(exe_name);
        if candidate.is_file() {
            return candidate;
        }
        let mut cmd = Command::new("cargo");
        cmd.args([
            "build",
            "--package",
            "zonda-plugin",
            "--bin",
            "zonda-mock-media-tool",
        ])
        .current_dir(repo_root());
        if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
            cmd.arg("--release");
        }
        let out = cmd.output().expect("build zonda-mock-media-tool");
        assert!(
            out.status.success(),
            "building zonda-mock-media-tool failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            candidate.is_file(),
            "expected built binary at {}",
            candidate.display()
        );
        candidate
    })
    .clone()
}

fn sample_subprocess_image_gen(output_ext: Option<&str>) -> MediaToolManifest {
    let mut env = BTreeMap::new();
    env.insert(
        "IMAGE_API_KEY".to_string(),
        "${secret:IMAGE_GEN_API_KEY}".to_string(),
    );
    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "user.image.local".to_string(),
        name: "Local ImageGen".to_string(),
        version: "1.0.0".to_string(),
        description: Some("Local subprocess raster image generator".to_string()),
        kind: MediaToolKind::ImageGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: DEFAULT_MEDIA_TOOL_TIMEOUT_MS,
        max_output_bytes: DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::Subprocess(SubprocessBackendConfig {
            binary: "local-image-cli".to_string(),
            args_template: vec![
                "--prompt".to_string(),
                "{prompt}".to_string(),
                "--out".to_string(),
                "{output_path}".to_string(),
            ],
            env,
            timeout_ms: 60_000,
            max_output_bytes: 16 * 1024 * 1024,
            output_extension: output_ext.map(ToOwned::to_owned),
        })),
    }
}

fn sample_http_async_image_gen(output_ext: &str) -> MediaToolManifest {
    let mut headers = BTreeMap::new();
    headers.insert(
        "Authorization".to_string(),
        "Bearer ${secret:IMAGE_GEN_API_KEY}".to_string(),
    );
    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "user.image.cloud".to_string(),
        name: "BYOK Cloud ImageGen".to_string(),
        version: "1.0.0".to_string(),
        description: Some("BYOK HTTPS raster image generator".to_string()),
        kind: MediaToolKind::ImageGen,
        binary: String::new(),
        args_template: Vec::new(),
        timeout_ms: DEFAULT_MEDIA_TOOL_TIMEOUT_MS,
        max_output_bytes: DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
        output_format: MediaToolOutputFormat::BinaryArtifact,
        default_model_path: None,
        backend: Some(MediaToolBackend::HttpAsync(HttpAsyncBackendConfig {
            submit: HttpSubmitSpec {
                url: "https://api.provider.example/v1/images".to_string(),
                method: HttpMethod::Post,
                headers: headers.clone(),
                body_template: json!({
                    "prompt": "{prompt}",
                    "aspect_ratio": "{aspect_ratio}"
                }),
                job_id_path: Some("job_id".to_string()),
            },
            poll: Some(HttpPollSpec {
                url_template: "https://api.provider.example/v1/jobs/{job_id}".to_string(),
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
                output_extension: output_ext.to_string(),
            },
            timeout_ms: 120_000,
            max_response_bytes: DEFAULT_HTTP_MAX_RESPONSE_BYTES,
            max_download_bytes: DEFAULT_HTTP_MAX_DOWNLOAD_BYTES,
        })),
    }
}

#[test]
fn image_gen_manifests_enforce_binary_artifact_format_supported_raster_extensions_and_security_rules()
{
    assert_eq!(IMAGE_GEN_SUPPORTED_EXTENSIONS, ["png", "jpg", "jpeg", "webp"]);

    // 1. Supported raster extensions check (case-insensitive).
    for ok_ext in ["png", "PNG", "jpg", "JPG", "jpeg", "JPEG", "webp", "WebP"] {
        assert!(
            is_supported_image_gen_extension(ok_ext),
            "expected `{ok_ext}` to be a supported image_gen raster extension"
        );
    }
    for bad_ext in [
        "",
        "   ",
        "svg",
        "gif",
        "bmp",
        "tiff",
        "mp4",
        "wav",
        "json",
        "txt",
        "bin",
        "sh",
        ".png",
        "../png",
        "png\0",
    ] {
        assert!(
            !is_supported_image_gen_extension(bad_ext),
            "expected `{bad_ext:?}` to be rejected as an image_gen extension"
        );
    }

    // 2. Valid Subprocess and HttpAsync ImageGen manifests accept PNG/JPG/JPEG/WebP (case-insensitive).
    for ext in [Some("png"), Some("PNG"), Some("jpg"), Some("jpeg"), Some("webp"), None] {
        let m = sample_subprocess_image_gen(ext);
        m.validate_with_policy(HttpEndpointPolicy::strict())
            .unwrap_or_else(|e| panic!("subprocess image_gen with ext `{ext:?}` must validate: {e}"));
    }
    for ext in ["png", "PNG", "jpg", "JPG", "jpeg", "webp", "WEBP"] {
        let m = sample_http_async_image_gen(ext);
        m.validate_with_policy(HttpEndpointPolicy::strict())
            .unwrap_or_else(|e| panic!("http_async image_gen with ext `{ext}` must validate: {e}"));
    }

    // 3. Rejects WhisperJson output_format on MediaToolKind::ImageGen (both backends).
    let mut bad_sub_fmt = sample_subprocess_image_gen(Some("png"));
    bad_sub_fmt.output_format = MediaToolOutputFormat::WhisperJson;
    assert!(
        bad_sub_fmt
            .validate_with_policy(HttpEndpointPolicy::strict())
            .is_err(),
        "ImageGen Subprocess manifest with WhisperJson output_format must be rejected"
    );

    let mut bad_http_fmt = sample_http_async_image_gen("png");
    bad_http_fmt.output_format = MediaToolOutputFormat::WhisperJson;
    assert!(
        bad_http_fmt
            .validate_with_policy(HttpEndpointPolicy::strict())
            .is_err(),
        "ImageGen HttpAsync manifest with WhisperJson output_format must be rejected"
    );

    // 4. Rejects unsupported output_extension on MediaToolKind::ImageGen (both backends).
    for bad_ext in ["svg", "gif", "mp4", "json", "txt", "bin", "wav"] {
        let bad_sub = sample_subprocess_image_gen(Some(bad_ext));
        assert!(
            bad_sub
                .validate_with_policy(HttpEndpointPolicy::strict())
                .is_err(),
            "ImageGen Subprocess manifest with unsupported extension `{bad_ext}` must be rejected"
        );

        let bad_http = sample_http_async_image_gen(bad_ext);
        assert!(
            bad_http
                .validate_with_policy(HttpEndpointPolicy::strict())
                .is_err(),
            "ImageGen HttpAsync manifest with unsupported extension `{bad_ext}` must be rejected"
        );
    }

    // 5. Security invariants remain enforced on ImageGen manifests (no shell, no SSRF, no raw secrets).
    let mut shell_sub = sample_subprocess_image_gen(Some("png"));
    if let Some(MediaToolBackend::Subprocess(ref mut cfg)) = shell_sub.backend {
        cfg.binary = "/bin/sh".to_string();
    }
    assert!(shell_sub.validate().is_err());

    let mut ssrf_http = sample_http_async_image_gen("png");
    if let Some(MediaToolBackend::HttpAsync(ref mut cfg)) = ssrf_http.backend {
        cfg.submit.url = "http://169.254.169.254/latest/meta-data/".to_string();
    }
    assert!(ssrf_http.validate().is_err());
}

#[test]
fn starter_image_gen_templates_are_valid_declarative_and_never_auto_registered_by_discover() {
    assert_eq!(
        STARTER_IMAGE_GEN_BYOK_TOOL_ID,
        "zonda.starter.image-gen-byok"
    );
    assert_eq!(
        STARTER_IMAGE_GEN_LOCAL_TOOL_ID,
        "zonda.starter.image-gen-local"
    );

    // 1. BYOK starter template: valid strict HTTPS HttpAsync manifest with named `${secret:...}` ref.
    let byok = starter_image_gen_byok_manifest();
    assert_eq!(byok.id, STARTER_IMAGE_GEN_BYOK_TOOL_ID);
    assert_eq!(byok.kind, MediaToolKind::ImageGen);
    assert_eq!(byok.backend_kind(), MediaToolBackendKind::HttpAsync);
    assert_eq!(byok.output_format, MediaToolOutputFormat::BinaryArtifact);
    byok.validate_with_policy(HttpEndpointPolicy::strict())
        .expect("BYOK starter template must pass strict validation");
    let byok_json = serde_json::to_string_pretty(&byok).expect("serialize BYOK starter");
    assert!(
        byok_json.contains("${secret:"),
        "BYOK starter template must reference a named user secret placeholder: {byok_json}"
    );
    let byok_roundtrip =
        MediaToolManifest::from_json_str(&byok_json).expect("roundtrip BYOK starter JSON");
    assert_eq!(byok_roundtrip, byok);

    // 2. Local starter template: valid non-shell Subprocess manifest.
    let local = starter_image_gen_local_manifest();
    assert_eq!(local.id, STARTER_IMAGE_GEN_LOCAL_TOOL_ID);
    assert_eq!(local.kind, MediaToolKind::ImageGen);
    assert_eq!(local.backend_kind(), MediaToolBackendKind::Subprocess);
    assert_eq!(local.output_format, MediaToolOutputFormat::BinaryArtifact);
    local
        .validate_with_policy(HttpEndpointPolicy::strict())
        .expect("local starter template must pass strict validation");
    let local_json = serde_json::to_string_pretty(&local).expect("serialize local starter");
    let local_roundtrip =
        MediaToolManifest::from_json_str(&local_json).expect("roundtrip local starter JSON");
    assert_eq!(local_roundtrip, local);

    // 3. `builtin_image_gen_starter_templates()` exposes both starter templates cleanly.
    let templates = builtin_image_gen_starter_templates();
    assert_eq!(templates.len(), 2);
    assert!(templates.contains(&byok));
    assert!(templates.contains(&local));

    // 4. CRITICAL: Starter templates are NEVER auto-registered as active tools by `PluginRegistry::discover`.
    let tmp = TempDir::new().expect("tempdir");
    let empty_config = tmp.path().join("empty-config");
    let empty_project = tmp.path().join("empty-project");
    fs::create_dir_all(&empty_config).expect("mkdir config");
    fs::create_dir_all(&empty_project).expect("mkdir project");

    let empty_reg =
        PluginRegistry::discover(Some(&empty_config), Some(&empty_project)).expect("discover");
    assert!(
        !empty_reg
            .media_tools()
            .iter()
            .any(|t| t.tool.kind == MediaToolKind::ImageGen),
        "empty workspace discovery must NOT auto-register starter image_gen templates, got: {:?}",
        empty_reg
            .media_tools()
            .iter()
            .map(|t| (&t.tool.id, t.tool.kind))
            .collect::<Vec<_>>()
    );
    assert!(empty_reg.media_tool(STARTER_IMAGE_GEN_BYOK_TOOL_ID).is_none());
    assert!(empty_reg.media_tool(STARTER_IMAGE_GEN_LOCAL_TOOL_ID).is_none());

    // 5. Once explicitly installed by the user under `<project>/plugins/`, discovery loads it cleanly.
    let installed_path = empty_project
        .join(PLUGINS_DIR_NAME)
        .join("my-image-gen")
        .join(MEDIA_TOOL_MANIFEST_FILE_NAME);
    fs::create_dir_all(installed_path.parent().expect("parent")).expect("mkdir plugin dir");
    fs::write(&installed_path, &byok_json).expect("install starter manifest");

    let loaded_reg = PluginRegistry::discover(Some(&empty_config), Some(&empty_project))
        .expect("discover installed starter");
    let resolved = loaded_reg
        .media_tool(STARTER_IMAGE_GEN_BYOK_TOOL_ID)
        .expect("installed BYOK starter template must be discovered");
    assert_eq!(resolved.source, PluginSource::ProjectLocal);
    assert_eq!(resolved.tool.kind, MediaToolKind::ImageGen);
    assert_eq!(resolved.tool.backend_kind(), MediaToolBackendKind::HttpAsync);
}

#[test]
fn mock_media_tool_binary_accepts_image_gen_flags_and_invalid_output_mode() {
    let bin = ensure_mock_media_tool_binary();
    let fixture = fixture_quad_png();
    let fixture_sha = sha256_file(&fixture).expect("fixture sha");
    let tmp = TempDir::new().expect("tempdir");

    // 1. Valid invocation with all image_gen flags copies deterministic fixture bytes.
    let good_out = tmp.path().join("generated.png");
    let out = Command::new(&bin)
        .args([
            "--prompt",
            "warm editorial portrait",
            "--negative-prompt",
            "blurry",
            "--width",
            "1024",
            "--height",
            "1024",
            "--aspect-ratio",
            "1:1",
            "--seed",
            "137",
            "--reference-paths",
            fixture.to_str().expect("fixture str"),
            "--fixture",
            fixture.to_str().expect("fixture str"),
            "--out",
            good_out.to_str().expect("out str"),
        ])
        .output()
        .expect("run zonda-mock-media-tool with image_gen flags");
    assert!(
        out.status.success(),
        "zonda-mock-media-tool failed with image_gen flags:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(sha256_file(&good_out).expect("good_out sha"), fixture_sha);

    // 2. `--invalid-output <text>` writes non-raster bytes for adversarial daemon testing.
    let bad_out = tmp.path().join("corrupt.png");
    let bad = Command::new(&bin)
        .args([
            "--prompt",
            "corrupt output test",
            "--invalid-output",
            "not-a-valid-raster-image",
            "--out",
            bad_out.to_str().expect("bad out str"),
        ])
        .output()
        .expect("run zonda-mock-media-tool --invalid-output");
    assert!(
        bad.status.success(),
        "zonda-mock-media-tool --invalid-output failed:\n{}",
        String::from_utf8_lossy(&bad.stderr)
    );
    assert_eq!(
        fs::read_to_string(&bad_out).expect("read corrupt out"),
        "not-a-valid-raster-image"
    );
}
