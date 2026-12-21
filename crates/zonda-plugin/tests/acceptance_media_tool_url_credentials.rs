//! Frozen acceptance tests for Issue #173: declarative Media Tool endpoint URLs must
//! never carry raw credentials in path segments (nor query parameters), and `${secret:...}` /
//! `${env:...}` references are rejected anywhere in submit/poll URLs because they are only ever
//! resolved in headers, body templates, and subprocess env. Ordinary provider URLs, the
//! `{voice_id}` / `{job_id}` placeholders, and presigned result download URLs keep validating.
//!
//! Every credential below is an obviously fake literal.

use std::collections::BTreeMap;
use std::fs;

use serde_json::json;
use tempfile::TempDir;
use zonda_plugin::{
    DEFAULT_HTTP_MAX_DOWNLOAD_BYTES, DEFAULT_HTTP_MAX_POLL_ATTEMPTS,
    DEFAULT_HTTP_MAX_RESPONSE_BYTES, DEFAULT_HTTP_POLL_INTERVAL_MS,
    DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES, DEFAULT_MEDIA_TOOL_TIMEOUT_MS, HttpAsyncBackendConfig,
    HttpEndpointPolicy, HttpMethod, HttpPollSpec, HttpResultSpec, HttpSubmitSpec,
    MEDIA_TOOL_MANIFEST_FILE_NAME, MediaToolBackend, MediaToolKind, MediaToolManifest,
    MediaToolOutputFormat, PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, PluginRegistry,
    PluginWarningCode, parse_validated_http_endpoint_url, validate_http_download_url,
    validate_http_endpoint_url,
};

const GOOD_SUBMIT_URL: &str = "https://api.example.com/v1/images/generations";
const GOOD_POLL_URL: &str = "https://api.example.com/v1/jobs/{job_id}";

/// Marker present in every fake credential, so tests can assert that errors never echo it.
const FAKE_MARKER: &str = "FAKE0000";

fn http_manifest(kind: MediaToolKind, submit_url: &str, poll_url: &str) -> MediaToolManifest {
    let mut headers = BTreeMap::new();
    headers.insert(
        "Authorization".to_string(),
        "Bearer ${secret:PROVIDER_KEY}".to_string(),
    );
    headers.insert(
        "X-Workspace-Org".to_string(),
        "${env:PROVIDER_ORG}".to_string(),
    );

    let (body_template, output_extension) = if kind == MediaToolKind::AudioSynth {
        (
            json!({
                "text": "{text}",
                "language": "{language}",
                "voice_id": "{voice_id}",
                "speed": "{speed}"
            }),
            "mp3",
        )
    } else {
        (json!({ "prompt": "{prompt}" }), "png")
    };

    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "user.cloud.tool".to_string(),
        name: "BYOK Cloud Tool".to_string(),
        version: "1.0.0".to_string(),
        description: None,
        kind,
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
                body_template,
                job_id_path: Some("job_id".to_string()),
            },
            poll: Some(HttpPollSpec {
                url_template: poll_url.to_string(),
                method: HttpMethod::Get,
                headers,
                interval_ms: DEFAULT_HTTP_POLL_INTERVAL_MS,
                max_attempts: DEFAULT_HTTP_MAX_POLL_ATTEMPTS,
                status_path: "status".to_string(),
                progress_path: None,
                succeeded_values: vec!["succeeded".to_string()],
                failed_values: vec!["failed".to_string()],
                error_path: None,
            }),
            result: HttpResultSpec {
                result_url_path: Some("output.url".to_string()),
                result_base64_path: None,
                output_extension: output_extension.to_string(),
            },
            timeout_ms: 120_000,
            max_response_bytes: DEFAULT_HTTP_MAX_RESPONSE_BYTES,
            max_download_bytes: DEFAULT_HTTP_MAX_DOWNLOAD_BYTES,
        })),
    }
}

/// Describes every public surface that (wrongly) accepts `url` as a declarative endpoint, or that
/// rejects it while echoing the fake credential back; `None` when all surfaces behave.
fn endpoint_violations(url: &str) -> Option<String> {
    let mut violations = Vec::new();
    let mut check = |surface: &str, outcome: Result<(), String>| match outcome {
        Ok(()) => violations.push(format!("accepted by {surface}")),
        Err(message) if message.contains(FAKE_MARKER) => {
            violations.push(format!("credential echoed by {surface}: {message}"));
        }
        Err(_) => {}
    };

    for policy in [
        HttpEndpointPolicy::strict(),
        HttpEndpointPolicy::allow_loopback_for_tests(),
    ] {
        check(
            "validate_http_endpoint_url",
            validate_http_endpoint_url(url, policy).map_err(|e| format!("{e} / {e:?}")),
        );
        check(
            "parse_validated_http_endpoint_url",
            parse_validated_http_endpoint_url(url, policy)
                .map(|_| ())
                .map_err(|e| format!("{e} / {e:?}")),
        );
    }
    for (surface, submit_url, poll_url) in [
        ("manifest submit.url", url, GOOD_POLL_URL),
        ("manifest poll.url_template", GOOD_SUBMIT_URL, url),
    ] {
        let manifest = http_manifest(MediaToolKind::ImageGen, submit_url, poll_url);
        check(
            surface,
            manifest.validate().map_err(|e| format!("{e} / {e:?}")),
        );
        let text = serde_json::to_string(&manifest).expect("serialize manifest");
        check(
            &format!("{surface} (parsed from JSON)"),
            MediaToolManifest::from_json_str(&text)
                .map(|_| ())
                .map_err(|e| format!("{e} / {e:?}")),
        );
    }
    (!violations.is_empty()).then(|| format!("`{url}`: {}", violations.join("; ")))
}

fn assert_all_rejected(urls: &[&str]) {
    let violations: Vec<String> = urls
        .iter()
        .filter_map(|url| endpoint_violations(url))
        .collect();
    assert!(
        violations.is_empty(),
        "{} of {} URLs mishandled:\n{}",
        violations.len(),
        urls.len(),
        violations.join("\n")
    );
}

#[test]
fn raw_credentials_in_endpoint_url_path_segments_are_rejected_for_submit_and_poll() {
    assert_all_rejected(&[
        // First, middle, and last segment; with and without a trailing slash.
        "https://api.example.com/sk-live-FAKE0000FAKE0000FAKE/generate",
        "https://api.example.com/v1/sk-live-FAKE0000FAKE0000FAKE/generate",
        "https://api.example.com/v1/generate/sk-live-FAKE0000FAKE0000FAKE",
        "https://api.example.com/v1/generate/sk-live-FAKE0000FAKE0000FAKE/",
        // Other credential shapes already refused in query strings, headers, and env.
        "https://api.example.com/v1/r8_FAKE0000FAKE0000FAKE0000/predictions",
        "https://api.example.com/v1/ghp_FAKE0000FAKE0000FAKE0000FAKE0000FAKE/run",
        // `name=credential` inside a segment.
        "https://api.example.com/v1/token=sk-live-FAKE0000FAKE0000FAKE/generate",
        // A complete credential glued to a preceding word (`bot<token>` style APIs).
        "https://api.example.com/v1/botsk-live-FAKE0000FAKE0000FAKE/generate",
        // Alongside a harmless query string or the poll placeholder.
        "https://api.example.com/sk-live-FAKE0000FAKE0000FAKE/generate?format=png",
        "https://api.example.com/sk-live-FAKE0000FAKE0000FAKE/jobs/{job_id}",
        "https://api.example.com/v1/jobs/{job_id}/sk-live-FAKE0000FAKE0000FAKE",
    ]);
}

#[test]
fn percent_encoded_raw_credentials_in_endpoint_url_path_and_query_are_rejected() {
    assert_all_rejected(&[
        // `s`, `k`, and `-` escaped, in upper- and lowercase hex.
        "https://api.example.com/%73k-live-FAKE0000FAKE0000FAKE/generate",
        "https://api.example.com/v1/s%6B-live-FAKE0000FAKE0000FAKE/generate",
        "https://api.example.com/v1/generate/%73%6B%2D%6C%69%76%65-FAKE0000FAKE0000FAKE",
        "https://api.example.com/v1/sk%2Dlive-FAKE0000FAKE0000FAKE/generate",
        "https://api.example.com/v1/sk%2dlive-FAKE0000FAKE0000FAKE/jobs/{job_id}",
        "https://api.example.com/v1/r8%5FFAKE0000FAKE0000FAKE0000/predictions",
        // The same escapes in a query value under an innocuous parameter name.
        "https://api.example.com/v1/generate?q=%73k-live-FAKE0000FAKE0000FAKE",
        "https://api.example.com/v1/generate?q=sk%2Dlive-FAKE0000FAKE0000FAKE",
    ]);
}

#[test]
fn raw_credentials_in_endpoint_url_query_stay_rejected() {
    assert_all_rejected(&[
        "https://api.example.com/v1/generate?q=sk-live-FAKE0000FAKE0000FAKE",
        "https://api.example.com/v1/generate?api_key=FAKE0000FAKE0000",
        "https://api.example.com/v1/jobs/{job_id}?token=FAKE0000FAKE0000",
    ]);
}

#[test]
fn raw_credentials_as_bare_query_parameter_or_parameter_name_are_rejected() {
    assert_all_rejected(&[
        // Bare parameter without `=`, alone and after a harmless parameter.
        "https://api.example.com/v1/generate?sk-live-FAKE0000FAKE0000FAKE",
        "https://api.example.com/v1/generate?format=png&sk-live-FAKE0000FAKE0000FAKE",
        "https://api.example.com/v1/jobs/{job_id}?r8_FAKE0000FAKE0000FAKE0000",
        // Parameter name, with a value and with an empty one.
        "https://api.example.com/v1/generate?ghp_FAKE0000FAKE0000FAKE0000FAKE0000FAKE=1",
        "https://api.example.com/v1/generate?sk-live-FAKE0000FAKE0000FAKE=",
        // Percent-encoded in the same positions.
        "https://api.example.com/v1/generate?%73k-live-FAKE0000FAKE0000FAKE",
        "https://api.example.com/v1/generate?sk%2Dlive-FAKE0000FAKE0000FAKE=1",
    ]);
}

#[test]
fn secret_and_env_references_anywhere_in_endpoint_urls_are_rejected() {
    assert_all_rejected(&[
        // Path: whole segment, embedded in a segment, last segment, next to the placeholder.
        "https://api.example.com/${secret:PROVIDER_KEY}/generate",
        "https://api.example.com/v1/${env:PROVIDER_KEY}/generate",
        "https://api.example.com/v1/bot${secret:PROVIDER_KEY}/generate",
        "https://api.example.com/v1/generate/${env:PROVIDER_KEY}",
        "https://api.example.com/v1/${secret:PROVIDER_KEY}/jobs/{job_id}",
        // Query: sensitive and innocuous parameter names, and in the parameter name itself.
        "https://api.example.com/v1/generate?api_key=${secret:PROVIDER_KEY}",
        "https://api.example.com/v1/generate?format=${secret:PROVIDER_KEY}",
        "https://api.example.com/v1/generate?org=${env:PROVIDER_ORG}",
        "https://api.example.com/v1/generate?${env:PROVIDER_ORG}=1",
        "https://api.example.com/v1/jobs/{job_id}?format=json&org=${env:PROVIDER_ORG}",
        // Authority and fragment are part of the URL too.
        "https://${env:PROVIDER_HOST}/v1/generate",
        "https://api.example.com/v1/generate#${secret:PROVIDER_KEY}",
    ]);
}

#[test]
fn percent_encoded_references_in_endpoint_urls_are_rejected() {
    assert_all_rejected(&[
        "https://api.example.com/v1/%24%7Bsecret:PROVIDER_KEY%7D/generate",
        "https://api.example.com/v1/%24%7bsecret%3aPROVIDER_KEY%7d/generate",
        "https://api.example.com/v1/%24{env:PROVIDER_KEY}/generate",
        "https://api.example.com/v1/$%7Bsecret:PROVIDER_KEY}/jobs/{job_id}",
        "https://api.example.com/v1/generate?format=%24%7Bsecret:PROVIDER_KEY%7D",
        "https://api.example.com/v1/generate?org=%24%7Benv%3APROVIDER_ORG%7D",
    ]);
}

#[test]
fn project_local_manifest_with_credential_in_url_path_never_loads_and_warning_hides_it() {
    let tmp = TempDir::new().expect("tempdir");
    for (case, submit_url, poll_url) in [
        (
            "submit-credential",
            "https://api.example.com/sk-live-FAKE0000FAKE0000FAKE/generate",
            GOOD_POLL_URL,
        ),
        (
            "poll-credential",
            GOOD_SUBMIT_URL,
            "https://api.example.com/sk-live-FAKE0000FAKE0000FAKE/jobs/{job_id}",
        ),
        (
            "submit-reference",
            "https://api.example.com/${secret:PROVIDER_KEY}/generate",
            GOOD_POLL_URL,
        ),
        (
            "poll-reference",
            GOOD_SUBMIT_URL,
            "https://api.example.com/${env:PROVIDER_KEY}/jobs/{job_id}",
        ),
    ] {
        let project_dir = tmp.path().join(case);
        let manifest_path = project_dir
            .join(PLUGINS_DIR_NAME)
            .join("cloud-tool")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME);
        fs::create_dir_all(manifest_path.parent().expect("parent")).expect("mkdir plugin");
        let manifest = http_manifest(MediaToolKind::ImageGen, submit_url, poll_url);
        fs::write(
            &manifest_path,
            serde_json::to_string_pretty(&manifest).expect("serialize manifest"),
        )
        .expect("write manifest");

        let registry =
            PluginRegistry::discover(None, Some(&project_dir)).expect("discover plugins");
        assert!(
            registry.media_tool(&manifest.id).is_none(),
            "{case}: manifest must not be registered"
        );
        assert!(
            registry
                .warnings()
                .iter()
                .any(|w| w.code == PluginWarningCode::InvalidManifest),
            "{case}: expected an InvalidManifest warning, got {:?}",
            registry.warnings()
        );
        assert!(
            !format!("{:?}", registry.warnings()).contains(FAKE_MARKER),
            "{case}: warning echoed the raw credential"
        );
    }
}

#[test]
fn ordinary_endpoint_urls_and_placeholders_still_validate() {
    for url in [
        "https://api.example.com",
        "https://api.example.com/",
        "https://api.example.com/v1/images/generations",
        "https://api.example.com/v1/images/generations/",
        "https://api.example.com/v1/images/generations?format=png&size=1024x1024",
        // Words that merely contain a credential prefix inside a longer word.
        "https://api.example.com/v1/task-runs",
        "https://api.example.com/v1/task-runs-for-generated-images/render",
        "https://api.example.com/v1/desk-lamps/render",
        "https://api.example.com/v1/disk-images",
        "https://api.example.com/v1/risk%2Dscores",
        // Versioned and vendor-prefixed model names, RPC-style suffixes, and opaque ids.
        "https://api.example.com/v1/models/gpt-image-1.5/generations",
        "https://api.example.com/v1beta/models/imagen-4.0-generate-001:predict",
        "https://api.example.com/fal-ai/flux/dev",
        "https://api.example.com/v1/models/black-forest-labs/flux-1.1-pro/predictions",
        "https://api.example.com/v1/models/stable%20diffusion%20xl/generate",
        "https://api.example.com/v1/workspaces/3f2b8c1e-5d47-4a90-9c11-0a1b2c3d4e5f/generate",
    ] {
        validate_http_endpoint_url(url, HttpEndpointPolicy::strict())
            .unwrap_or_else(|err| panic!("ordinary endpoint `{url}` must validate: {err}"));
        http_manifest(MediaToolKind::ImageGen, url, GOOD_POLL_URL)
            .validate()
            .unwrap_or_else(|err| panic!("ordinary submit URL `{url}` must validate: {err}"));
    }

    for poll_url in [
        GOOD_POLL_URL,
        "https://api.example.com/v1/task-runs/{job_id}",
        "https://api.example.com/v1/jobs/{job_id}/status?format=json",
        "https://api.example.com/v1/status?job_id={job_id}",
    ] {
        http_manifest(MediaToolKind::ImageGen, GOOD_SUBMIT_URL, poll_url)
            .validate()
            .unwrap_or_else(|err| panic!("poll URL `{poll_url}` must validate: {err}"));
    }

    for submit_url in [
        "https://api.example.com/v1/text-to-speech/{voice_id}",
        "https://api.example.com/v1/text-to-speech/{voice_id}/stream?output_format=mp3",
    ] {
        http_manifest(MediaToolKind::AudioSynth, submit_url, GOOD_POLL_URL)
            .validate()
            .unwrap_or_else(|err| panic!("voice submit URL `{submit_url}` must validate: {err}"));
    }

    validate_http_endpoint_url(
        "http://127.0.0.1:43210/v1/task-runs",
        HttpEndpointPolicy::allow_loopback_for_tests(),
    )
    .expect("loopback mock endpoint must validate under the test policy");
}

#[test]
fn presigned_result_download_urls_still_validate() {
    for url in [
        "https://bucket.s3.us-east-1.amazonaws.com/renders/out.png?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=AKIAFAKE0000FAKE0000%2F20261220%2Fus-east-1%2Fs3%2Faws4_request&X-Amz-Security-Token=FAKE0000&X-Amz-Signature=deadbeef",
        "https://storage.googleapis.com/renders/out.png?token=FAKE0000&Expires=1893456000",
        "https://cdn.example.com/s--FAKE0000--/v1/task-runs/out.png",
    ] {
        validate_http_download_url(url, HttpEndpointPolicy::strict())
            .unwrap_or_else(|err| panic!("presigned result URL `{url}` must validate: {err}"));
    }
}
