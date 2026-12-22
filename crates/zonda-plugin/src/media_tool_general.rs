use std::borrow::Cow;
use std::collections::BTreeMap;
use std::env;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zonda_doc::{Project, validate_identifier, validate_no_traversal};

use crate::error::PluginError;
use crate::media_tool::{
    MAX_MEDIA_TOOL_OUTPUT_BYTES, MAX_MEDIA_TOOL_TIMEOUT_MS, MediaToolKind, validate_tool_binary,
};

/// Default poll interval in milliseconds for `HttpAsync` Media Tools.
pub const DEFAULT_HTTP_POLL_INTERVAL_MS: u64 = 1_000;

/// Minimum allowed poll interval in milliseconds for `HttpAsync` Media Tools.
pub const MIN_HTTP_POLL_INTERVAL_MS: u64 = 10;

/// Maximum allowed poll interval in milliseconds for `HttpAsync` Media Tools (60 seconds).
pub const MAX_HTTP_POLL_INTERVAL_MS: u64 = 60_000;

/// Default maximum poll attempts for `HttpAsync` Media Tools.
pub const DEFAULT_HTTP_MAX_POLL_ATTEMPTS: u32 = 120;

/// Hard upper bound on `max_attempts` configurable on an `HttpAsync` poll specification.
pub const MAX_HTTP_POLL_ATTEMPTS: u32 = 600;

/// Default maximum JSON response size (bytes) read from an `HttpAsync` submit/poll endpoint (4 MiB).
pub const DEFAULT_HTTP_MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// Hard upper bound on `max_response_bytes` for `HttpAsync` JSON responses (16 MiB).
pub const MAX_HTTP_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Default maximum downloaded media artifact size (bytes) for `HttpAsync` (64 MiB).
pub const DEFAULT_HTTP_MAX_DOWNLOAD_BYTES: usize = 64 * 1024 * 1024;

/// Hard upper bound on `max_download_bytes` for `HttpAsync` artifact downloads (256 MiB).
pub const MAX_HTTP_DOWNLOAD_BYTES: usize = 256 * 1024 * 1024;

/// Namespaced key under `Project.ext` storing sanitized Media Tool provenance metadata.
pub const MEDIA_PROVENANCE_EXT_NAMESPACE: &str = "zonda.media_provenance";

/// Current schema version for [`MediaProvenanceExt`].
pub const MEDIA_PROVENANCE_SCHEMA_VERSION: u32 = 1;

/// Canonical `sanitized_params` key linking a derived cutout/edited asset back to its source asset ID.
pub const MEDIA_PROVENANCE_SOURCE_ASSET_ID_KEY: &str = "source_asset_id";

/// Supported raster file extensions for `MediaToolKind::ImageGen` outputs.
pub const IMAGE_GEN_SUPPORTED_EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

/// Returns `true` when `ext` is a supported `image_gen` raster extension (`png`, `jpg`, `jpeg`,
/// or `webp`, matched ASCII case-insensitively without leading dots or control bytes).
pub fn is_supported_image_gen_extension(ext: &str) -> bool {
    !ext.is_empty()
        && !ext.contains('\0')
        && IMAGE_GEN_SUPPORTED_EXTENSIONS
            .iter()
            .any(|allowed| ext.eq_ignore_ascii_case(allowed))
}

/// Supported audio container/codec file extensions for `MediaToolKind::AudioSynth` outputs.
pub const AUDIO_SYNTH_OUTPUT_EXTENSIONS: [&str; 5] = ["wav", "mp3", "flac", "m4a", "ogg"];

/// Canonical manifest placeholders supported by `MediaToolKind::AudioSynth` tools.
pub const AUDIO_SYNTH_PLACEHOLDERS: [&str; 6] = [
    "{text}",
    "{text_file_path}",
    "{language}",
    "{voice_id}",
    "{speed}",
    "{output_path}",
];

/// Returns `true` when `ext` matches one of [`AUDIO_SYNTH_OUTPUT_EXTENSIONS`] (ASCII case-insensitive).
pub fn is_supported_audio_synth_extension(ext: &str) -> bool {
    AUDIO_SYNTH_OUTPUT_EXTENSIONS
        .iter()
        .any(|allowed| ext.eq_ignore_ascii_case(allowed))
}

const MAX_SECRET_KEY_BYTES: usize = 64;
const MAX_SUBPROCESS_ENV_ENTRIES: usize = 32;
const MAX_SUBPROCESS_ENV_VALUE_BYTES: usize = 4096;
const MAX_HTTP_HEADERS: usize = 32;
const MAX_HTTP_HEADER_VALUE_BYTES: usize = 2048;
const MAX_POLL_STATUS_VALUES: usize = 16;
const MAX_SUBPROCESS_ARGS: usize = 64;
const MAX_SUBPROCESS_ARG_BYTES: usize = 1024;
const MAX_OUTPUT_EXT_BYTES: usize = 16;
const MAX_JSON_PATH_BYTES: usize = 256;
const MAX_URL_BYTES: usize = 2048;

/// Coarse execution backend kind for a generalized Media Tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaToolBackendKind {
    Subprocess,
    HttpAsync,
}

/// Host-controlled policy governing outbound HTTP endpoints for `HttpAsync` Media Tools.
///
/// Intentionally NOT `Deserialize` so untrusted plugin manifests can never opt themselves into
/// loopback HTTP access.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpEndpointPolicy {
    allow_loopback_http: bool,
}

impl HttpEndpointPolicy {
    /// Default production policy: HTTPS-only, blocking loopback, private, link-local, and
    /// metadata IP ranges.
    pub const fn strict() -> Self {
        Self {
            allow_loopback_http: false,
        }
    }

    /// Explicit test-only policy permitting loopback HTTP/HTTPS (`127.0.0.1`, `[::1]`, `localhost`)
    /// solely for hermetic local/CI mock HTTP servers while still blocking private/link-local/metadata
    /// SSRF targets and non-loopback `http://`.
    pub const fn allow_loopback_for_tests() -> Self {
        Self {
            allow_loopback_http: true,
        }
    }

    /// Returns `true` only when this host policy explicitly enables test-only loopback HTTP access.
    pub const fn allows_loopback_for_tests(&self) -> bool {
        self.allow_loopback_http
    }
}

impl Default for HttpEndpointPolicy {
    fn default() -> Self {
        Self::strict()
    }
}

/// Declarative execution backend for a Media Tool manifest.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum MediaToolBackend {
    Subprocess(SubprocessBackendConfig),
    HttpAsync(HttpAsyncBackendConfig),
}

impl MediaToolBackend {
    pub const fn kind(&self) -> MediaToolBackendKind {
        match self {
            Self::Subprocess(_) => MediaToolBackendKind::Subprocess,
            Self::HttpAsync(_) => MediaToolBackendKind::HttpAsync,
        }
    }

    pub fn validate(&self, policy: HttpEndpointPolicy) -> Result<(), PluginError> {
        match self {
            Self::Subprocess(cfg) => cfg.validate(),
            Self::HttpAsync(cfg) => cfg.validate(policy),
        }
    }
}

/// Declarative local external-process Media Tool backend configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubprocessBackendConfig {
    pub binary: String,
    pub args_template: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub timeout_ms: u64,
    pub max_output_bytes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_extension: Option<String>,
}

impl SubprocessBackendConfig {
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            binary,
            args_template,
            env,
            timeout_ms,
            max_output_bytes,
            output_extension,
        } = self;

        validate_tool_binary(binary)?;
        validate_general_args_template(args_template)?;
        validate_subprocess_env(env)?;

        if *timeout_ms == 0 || *timeout_ms > MAX_MEDIA_TOOL_TIMEOUT_MS {
            return Err(PluginError::InvalidField {
                field: "media_tool.backend.timeout_ms",
                reason: "timeout_ms must be within 1..=MAX_MEDIA_TOOL_TIMEOUT_MS",
            });
        }
        if *max_output_bytes == 0 || *max_output_bytes > MAX_MEDIA_TOOL_OUTPUT_BYTES {
            return Err(PluginError::InvalidField {
                field: "media_tool.backend.max_output_bytes",
                reason: "max_output_bytes must be within 1..=MAX_MEDIA_TOOL_OUTPUT_BYTES",
            });
        }
        if let Some(ext) = output_extension {
            validate_output_extension(ext, "media_tool.backend.output_extension")?;
        }
        Ok(())
    }
}

/// Allowed HTTP methods for declarative `HttpAsync` Media Tool requests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    Get,
    #[default]
    Post,
    Put,
}

/// Declarative submit request specification for an `HttpAsync` Media Tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpSubmitSpec {
    pub url: String,
    #[serde(default)]
    pub method: HttpMethod,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body_template: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id_path: Option<String>,
}

/// Declarative async polling specification for an `HttpAsync` Media Tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpPollSpec {
    pub url_template: String,
    #[serde(default)]
    pub method: HttpMethod,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    pub interval_ms: u64,
    pub max_attempts: u32,
    pub status_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress_path: Option<String>,
    pub succeeded_values: Vec<String>,
    pub failed_values: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_path: Option<String>,
}

/// Declarative result extraction specification for an `HttpAsync` Media Tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpResultSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_url_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_base64_path: Option<String>,
    pub output_extension: String,
}

/// Declarative HTTPS / async-poll BYOK Media Tool backend configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpAsyncBackendConfig {
    pub submit: HttpSubmitSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll: Option<HttpPollSpec>,
    pub result: HttpResultSpec,
    pub timeout_ms: u64,
    pub max_response_bytes: usize,
    pub max_download_bytes: usize,
}

impl HttpAsyncBackendConfig {
    pub fn validate(&self, policy: HttpEndpointPolicy) -> Result<(), PluginError> {
        let Self {
            submit,
            poll,
            result,
            timeout_ms,
            max_response_bytes,
            max_download_bytes,
        } = self;

        if submit.url.contains("{voice_id}") {
            if let Some((scheme, after_scheme)) = submit.url.split_once("://") {
                let authority_end = after_scheme
                    .find(['/', '?', '#'])
                    .unwrap_or(after_scheme.len());
                let authority = after_scheme.get(..authority_end).unwrap_or("");
                if scheme.contains('{')
                    || scheme.contains('}')
                    || authority.contains('{')
                    || authority.contains('}')
                {
                    return Err(PluginError::InvalidField {
                        field: "media_tool.backend.submit.url",
                        reason: "template placeholders such as {voice_id} are forbidden in URL scheme or authority",
                    });
                }
            }
            let expanded_submit_url = submit.url.replace("{voice_id}", "voice-placeholder");
            validate_http_endpoint_url(&expanded_submit_url, policy)?;
        } else {
            validate_http_endpoint_url(&submit.url, policy)?;
        }
        validate_http_headers(&submit.headers, "media_tool.backend.submit.headers")?;
        validate_body_template(&submit.body_template, 0)?;
        if let Some(job_id_path) = &submit.job_id_path {
            validate_json_path(job_id_path, "media_tool.backend.submit.job_id_path")?;
        }

        if let Some(poll_spec) = poll {
            if let Some((scheme, after_scheme)) = poll_spec.url_template.split_once("://") {
                let authority_end = after_scheme
                    .find(['/', '?', '#'])
                    .unwrap_or(after_scheme.len());
                let authority = after_scheme.get(..authority_end).unwrap_or("");
                if scheme.contains('{')
                    || scheme.contains('}')
                    || authority.contains('{')
                    || authority.contains('}')
                {
                    return Err(PluginError::InvalidField {
                        field: "media_tool.backend.poll.url_template",
                        reason: "template placeholders such as {job_id} are forbidden in URL scheme or authority",
                    });
                }
            }
            let expanded_url = poll_spec.url_template.replace("{job_id}", "job-placeholder");
            validate_http_endpoint_url(&expanded_url, policy)?;
            if poll_spec.url_template.contains("{job_id}") && submit.job_id_path.is_none() {
                return Err(PluginError::InvalidField {
                    field: "media_tool.backend.submit.job_id_path",
                    reason: "submit.job_id_path is required when poll.url_template references {job_id}",
                });
            }
            validate_http_headers(&poll_spec.headers, "media_tool.backend.poll.headers")?;
            if poll_spec.interval_ms < MIN_HTTP_POLL_INTERVAL_MS
                || poll_spec.interval_ms > MAX_HTTP_POLL_INTERVAL_MS
            {
                return Err(PluginError::InvalidField {
                    field: "media_tool.backend.poll.interval_ms",
                    reason: "poll.interval_ms must be within MIN_HTTP_POLL_INTERVAL_MS..=MAX_HTTP_POLL_INTERVAL_MS",
                });
            }
            if poll_spec.max_attempts == 0 || poll_spec.max_attempts > MAX_HTTP_POLL_ATTEMPTS {
                return Err(PluginError::InvalidField {
                    field: "media_tool.backend.poll.max_attempts",
                    reason: "poll.max_attempts must be within 1..=MAX_HTTP_POLL_ATTEMPTS",
                });
            }
            validate_json_path(&poll_spec.status_path, "media_tool.backend.poll.status_path")?;
            if let Some(progress_path) = &poll_spec.progress_path {
                validate_json_path(progress_path, "media_tool.backend.poll.progress_path")?;
            }
            if let Some(error_path) = &poll_spec.error_path {
                validate_json_path(error_path, "media_tool.backend.poll.error_path")?;
            }
            if poll_spec.succeeded_values.is_empty()
                || poll_spec.succeeded_values.len() > MAX_POLL_STATUS_VALUES
            {
                return Err(PluginError::InvalidField {
                    field: "media_tool.backend.poll.succeeded_values",
                    reason: "poll.succeeded_values must contain between 1 and 16 values",
                });
            }
            if poll_spec.failed_values.is_empty()
                || poll_spec.failed_values.len() > MAX_POLL_STATUS_VALUES
            {
                return Err(PluginError::InvalidField {
                    field: "media_tool.backend.poll.failed_values",
                    reason: "poll.failed_values must contain between 1 and 16 values",
                });
            }
            for val in poll_spec
                .succeeded_values
                .iter()
                .chain(poll_spec.failed_values.iter())
            {
                if val.trim().is_empty() || val.contains('\0') {
                    return Err(PluginError::InvalidField {
                        field: "media_tool.backend.poll.status_values",
                        reason: "poll status values cannot be empty or contain NUL",
                    });
                }
            }
        }

        if result.result_url_path.is_none() && result.result_base64_path.is_none() {
            return Err(PluginError::InvalidField {
                field: "media_tool.backend.result",
                reason: "result must specify result_url_path or result_base64_path",
            });
        }
        if let Some(url_path) = &result.result_url_path {
            validate_json_path(url_path, "media_tool.backend.result.result_url_path")?;
        }
        if let Some(b64_path) = &result.result_base64_path {
            validate_json_path(b64_path, "media_tool.backend.result.result_base64_path")?;
        }
        validate_output_extension(
            &result.output_extension,
            "media_tool.backend.result.output_extension",
        )?;

        if *timeout_ms == 0 || *timeout_ms > MAX_MEDIA_TOOL_TIMEOUT_MS {
            return Err(PluginError::InvalidField {
                field: "media_tool.backend.timeout_ms",
                reason: "timeout_ms must be within 1..=MAX_MEDIA_TOOL_TIMEOUT_MS",
            });
        }
        if *max_response_bytes == 0 || *max_response_bytes > MAX_HTTP_RESPONSE_BYTES {
            return Err(PluginError::InvalidField {
                field: "media_tool.backend.max_response_bytes",
                reason: "max_response_bytes must be within 1..=MAX_HTTP_RESPONSE_BYTES",
            });
        }
        if *max_download_bytes == 0 || *max_download_bytes > MAX_HTTP_DOWNLOAD_BYTES {
            return Err(PluginError::InvalidField {
                field: "media_tool.backend.max_download_bytes",
                reason: "max_download_bytes must be within 1..=MAX_HTTP_DOWNLOAD_BYTES",
            });
        }

        Ok(())
    }
}

/// Sanitized provenance record for a single Smart Media asset produced by a Media Tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaProvenanceEntry {
    pub asset_id: String,
    pub relative_path: String,
    pub tool_id: String,
    pub tool_kind: MediaToolKind,
    pub backend_kind: MediaToolBackendKind,
    pub created_at: String,
    #[serde(default)]
    pub sanitized_params: BTreeMap<String, Value>,
    pub asset_sha256: String,
}

impl MediaProvenanceEntry {
    /// Returns the recorded `source_asset_id` string from `sanitized_params` when present.
    pub fn source_asset_id(&self) -> Option<&str> {
        self.sanitized_params
            .get(MEDIA_PROVENANCE_SOURCE_ASSET_ID_KEY)
            .and_then(Value::as_str)
    }

    pub fn validate(&self) -> Result<(), PluginError> {
        validate_identifier(&self.asset_id, "media_provenance.asset_id")?;
        if self.relative_path.trim().is_empty() || self.relative_path.contains('\0') {
            return Err(PluginError::InvalidField {
                field: "media_provenance.relative_path",
                reason: "relative_path cannot be empty or contain NUL",
            });
        }
        validate_no_traversal(Path::new(&self.relative_path)).map_err(|_| {
            PluginError::PathTraversal {
                path: PathBuf::from(&self.relative_path),
            }
        })?;
        if self.tool_id.trim().is_empty() || self.tool_id.contains('\0') {
            return Err(PluginError::InvalidField {
                field: "media_provenance.tool_id",
                reason: "tool_id cannot be empty",
            });
        }
        if self.created_at.trim().is_empty() || self.created_at.contains('\0') {
            return Err(PluginError::InvalidField {
                field: "media_provenance.created_at",
                reason: "created_at cannot be empty",
            });
        }
        if self.asset_sha256.len() != 64
            || !self
                .asset_sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(PluginError::InvalidField {
                field: "media_provenance.asset_sha256",
                reason: "asset_sha256 must be a 64-character lowercase hex SHA-256 digest",
            });
        }
        Ok(())
    }
}

/// Namespaced document stored at `Project.ext["zonda.media_provenance"]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaProvenanceExt {
    pub schema_version: u32,
    #[serde(default)]
    pub entries: BTreeMap<String, MediaProvenanceEntry>,
}

impl Default for MediaProvenanceExt {
    fn default() -> Self {
        Self {
            schema_version: MEDIA_PROVENANCE_SCHEMA_VERSION,
            entries: BTreeMap::new(),
        }
    }
}

impl MediaProvenanceExt {
    pub fn validate(&self) -> Result<(), PluginError> {
        if self.schema_version != MEDIA_PROVENANCE_SCHEMA_VERSION {
            return Err(PluginError::UnsupportedSchemaVersion {
                found: self.schema_version,
                expected: MEDIA_PROVENANCE_SCHEMA_VERSION,
            });
        }
        for (key, entry) in &self.entries {
            if key != &entry.asset_id {
                return Err(PluginError::InvalidField {
                    field: "media_provenance.entries",
                    reason: "provenance entry map key must match entry.asset_id",
                });
            }
            entry.validate()?;
        }
        Ok(())
    }
}

/// Reads and validates `Project.ext["zonda.media_provenance"]` if present.
pub fn read_media_provenance_ext(
    project: &Project,
) -> Result<Option<MediaProvenanceExt>, PluginError> {
    let Some(value) = project.ext.get(MEDIA_PROVENANCE_EXT_NAMESPACE) else {
        return Ok(None);
    };
    let parsed: MediaProvenanceExt = serde_json::from_value(value.clone())
        .map_err(|source| PluginError::MalformedJson { source })?;
    parsed.validate()?;
    Ok(Some(parsed))
}

/// Validates a named user secret key (`1..=64` ASCII `[A-Za-z0-9_-]`, no traversal, no whitespace).
pub fn validate_secret_key_name(name: &str) -> Result<(), PluginError> {
    if name.is_empty() || name.len() > MAX_SECRET_KEY_BYTES {
        return Err(PluginError::InvalidField {
            field: "secret.key",
            reason: "secret key name must be 1..=64 ASCII characters",
        });
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(PluginError::InvalidField {
            field: "secret.key",
            reason: "secret key name may only contain ASCII letters, digits, '_' or '-'",
        });
    }
    Ok(())
}

/// Validated and parsed outbound HTTP/HTTPS endpoint URL components.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHttpEndpointUrl {
    pub is_https: bool,
    pub host: String,
    pub port: u16,
    pub host_header: String,
    pub path_and_query: String,
}

/// Validates and parses an outbound HTTP/HTTPS endpoint URL against Zonda's HTTPS-only,
/// raw-credential-free, `${...}`-reference-free, and SSRF rules.
pub fn parse_validated_http_endpoint_url(
    url: &str,
    policy: HttpEndpointPolicy,
) -> Result<ParsedHttpEndpointUrl, PluginError> {
    parse_validated_http_url_inner(url, policy, false)
}

/// Validates and parses a runtime artifact download URL (`result_url`) against Zonda's
/// HTTPS-only, userinfo-free, and SSRF rules while permitting ephemeral cloud presigned query
/// parameters (e.g. S3 `X-Amz-Credential` / `X-Amz-Security-Token`, GCS `token`).
pub fn parse_validated_download_url(
    url: &str,
    policy: HttpEndpointPolicy,
) -> Result<ParsedHttpEndpointUrl, PluginError> {
    parse_validated_http_url_inner(url, policy, true)
}

fn parse_validated_http_url_inner(
    url: &str,
    policy: HttpEndpointPolicy,
    allow_url_credentials: bool,
) -> Result<ParsedHttpEndpointUrl, PluginError> {
    if url.is_empty() || url.len() > MAX_URL_BYTES {
        return Err(PluginError::InvalidField {
            field: "http.url",
            reason: "URL cannot be empty or exceed 2048 bytes",
        });
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(PluginError::InvalidField {
            field: "http.url",
            reason: "URL cannot contain control or whitespace characters",
        });
    }

    if !allow_url_credentials && percent_decode(url).contains("${") {
        return Err(PluginError::InvalidField {
            field: "http.url",
            reason: "${...} references are not resolved in endpoint URLs; pass secrets via headers or body_template",
        });
    }

    let (scheme, after_scheme) = url.split_once("://").ok_or(PluginError::InvalidField {
        field: "http.url",
        reason: "URL must include an explicit scheme (https://)",
    })?;
    let scheme_lower = scheme.to_ascii_lowercase();
    let is_https = match scheme_lower.as_str() {
        "https" => true,
        "http" => false,
        _ => {
            return Err(PluginError::InvalidField {
                field: "http.url",
                reason: "only https:// URLs are permitted for HttpAsync endpoints",
            });
        }
    };

    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = after_scheme.get(..authority_end).unwrap_or("");
    if authority.is_empty() {
        return Err(PluginError::InvalidField {
            field: "http.url",
            reason: "URL must include a non-empty host",
        });
    }
    if authority.contains('@') {
        return Err(PluginError::InvalidField {
            field: "http.url",
            reason: "URL cannot embed userinfo credentials",
        });
    }

    let (host, port_opt) = parse_authority_host_port(authority)?;
    let default_port = if is_https { 443 } else { 80 };
    let port = match port_opt {
        Some(port_str) => port_str.parse::<u16>().map_err(|_| PluginError::InvalidField {
            field: "http.url",
            reason: "URL port must be a valid u16",
        })?,
        None => default_port,
    };

    let rest = after_scheme.get(authority_end..).unwrap_or("");
    let without_fragment = rest.split_once('#').map_or(rest, |(before, _)| before);
    if !allow_url_credentials {
        if let Some((_, query)) = without_fragment.split_once('?') {
            validate_url_query_no_raw_credentials(query)?;
        }
        // `rest` includes the fragment: it is never sent, but the manifest is saved in the Project.
        if contains_url_credential(rest) {
            return Err(PluginError::InvalidField {
                field: "http.url",
                reason: "raw credentials are forbidden in endpoint URLs; pass secrets via headers using ${secret:...}",
            });
        }
    }

    let host_lower = host.to_ascii_lowercase();
    let is_loopback_target = is_loopback_host(&host_lower);

    if !is_https {
        if !(policy.allows_loopback_for_tests() && is_loopback_target) {
            return Err(PluginError::InvalidField {
                field: "http.url",
                reason: "plain http:// is forbidden (https:// required except under explicit test loopback policy)",
            });
        }
    } else if is_loopback_target {
        if !policy.allows_loopback_for_tests() {
            return Err(PluginError::InvalidField {
                field: "http.url",
                reason: "loopback targets are blocked by default SSRF policy",
            });
        }
    } else {
        validate_non_ssrf_host(&host_lower)?;
    }

    let path_and_query = if without_fragment.is_empty() {
        "/".to_string()
    } else if without_fragment.starts_with('?') {
        format!("/{without_fragment}")
    } else {
        without_fragment.to_string()
    };
    let host_header = if port == default_port {
        if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_string()
        }
    } else if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };

    Ok(ParsedHttpEndpointUrl {
        is_https,
        host: host.to_string(),
        port,
        host_header,
        path_and_query,
    })
}

fn validate_url_query_no_raw_credentials(query: &str) -> Result<(), PluginError> {
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (raw_key, raw_val) = pair.split_once('=').unwrap_or((pair, ""));
        let key_lower = raw_key.to_ascii_lowercase();
        let is_credential_param = key_lower == "key" || is_sensitive_key_name(&key_lower);
        if is_credential_param && !raw_val.is_empty() {
            return Err(PluginError::InvalidField {
                field: "http.url",
                reason: "raw credential query parameters are forbidden in endpoint URLs; pass secrets via headers using ${secret:...}",
            });
        }
        if looks_like_raw_credential_value(raw_val) {
            return Err(PluginError::InvalidField {
                field: "http.url",
                reason: "raw credential tokens are forbidden in endpoint URL query strings",
            });
        }
    }
    Ok(())
}

/// Returns `true` when the decoded path, query, or fragment of an endpoint URL carries a credential,
/// either as a sensitive `name=value` pair or as text shaped like a known token.
fn contains_url_credential(path_query_fragment: &str) -> bool {
    let (before_fragment, fragment) = path_query_fragment
        .split_once('#')
        .unwrap_or((path_query_fragment, ""));
    let (path, query) = before_fragment
        .split_once('?')
        .unwrap_or((before_fragment, ""));
    // Split before decoding: an escaped delimiter belongs to the value it appears in.
    std::iter::once(path)
        .chain(query.split('&'))
        .chain(fragment.split('&'))
        .map(percent_decode)
        .any(|part| contains_sensitive_pair(&part) || contains_credential_token(&part))
}

/// Matches `name=value` anywhere in `text`. The value runs to the end of `text`, since a credential
/// may itself contain, or start with, a character that also delimits names.
fn contains_sensitive_pair(text: &str) -> bool {
    text.match_indices('=').any(|(equals, _)| {
        let (before, value) = text.split_at(equals);
        let name = before
            .rsplit(['/', '?', '#', '&', ';', ','])
            .next()
            .unwrap_or("");
        // In `filter=author=x` only the first `=` separates a name from its value.
        value != "=" && !name.contains('=') && (name.eq_ignore_ascii_case("key") || is_sensitive_key_name(name))
    })
}

/// Decodes `%XX` escapes once, as a server would, so escaping cannot hide text from validation.
fn percent_decode(text: &str) -> Cow<'_, str> {
    percent_encoding::percent_decode_str(text).decode_utf8_lossy()
}

/// Validates an outbound HTTP/HTTPS endpoint URL against Zonda's HTTPS-only,
/// raw-credential-free, and SSRF rules.
pub fn validate_http_endpoint_url(
    url: &str,
    policy: HttpEndpointPolicy,
) -> Result<(), PluginError> {
    parse_validated_http_endpoint_url(url, policy).map(|_| ())
}

/// Validates a runtime artifact download URL (`result_url`) against HTTPS-only, no-userinfo,
/// and SSRF rules while allowing ephemeral presigned query parameters.
pub fn validate_http_download_url(
    url: &str,
    policy: HttpEndpointPolicy,
) -> Result<(), PluginError> {
    parse_validated_download_url(url, policy).map(|_| ())
}

/// Checks whether a resolved IP address is forbidden under `policy` (used both statically and at
/// runtime after DNS resolution to block DNS rebinding / SSRF).
pub fn is_forbidden_endpoint_ip(ip: IpAddr, policy: HttpEndpointPolicy) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_ipv4(v4, policy),
        IpAddr::V6(v6) => is_forbidden_ipv6(v6, policy),
    }
}

fn is_forbidden_ipv4(ip: Ipv4Addr, policy: HttpEndpointPolicy) -> bool {
    if ip.is_loopback() {
        return !policy.allows_loopback_for_tests();
    }
    let [a, b, _, _] = ip.octets();
    let is_cgnat = a == 100 && (64..=127).contains(&b);
    let is_benchmark = a == 198 && (b == 18 || b == 19);
    let is_reserved_high = a >= 240;
    ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        || is_cgnat
        || is_benchmark
        || is_reserved_high
}

fn is_forbidden_ipv6(ip: Ipv6Addr, policy: HttpEndpointPolicy) -> bool {
    if ip.is_loopback() {
        return !policy.allows_loopback_for_tests();
    }
    let [s0, s1, s2, _s3, s4, s5, _s6, _s7] = ip.segments();
    // Strictly allowlist Global Unicast (`2000::/3`) only; everything outside `2000::/3`
    // (unspecified, loopback, IPv4-mapped, IPv4-compatible, SIIT, NAT64 `64:ff9b::/96` &
    // `64:ff9b:1::/48`, Discard `100::/64`, ULA, link-local, site-local, multicast, and
    // unassigned space) is rejected unconditionally.
    if (s0 & 0xe000) != 0x2000 {
        return true;
    }
    let is_teredo = s0 == 0x2001 && s1 == 0x0000;
    let is_benchmarking = s0 == 0x2001 && s1 == 0x0002 && s2 == 0x0000;
    let is_orchid = s0 == 0x2001 && (s1 & 0xfff0) == 0x0010;
    let is_orchid_v2 = s0 == 0x2001 && (s1 & 0xfff0) == 0x0020;
    let is_doc_rfc3849 = s0 == 0x2001 && s1 == 0x0db8;
    let is_doc_rfc9637 = s0 == 0x3fff && (s1 & 0xf000) == 0x0000;
    let is_6to4 = s0 == 0x2002;
    // Reject all ISATAP interface identifiers unconditionally (`0000:5efe:...`, `0200:5efe:...`,
    // etc.) to prevent embedded IPv4 SSRF over global IPv6 prefixes.
    let is_isatap = (s4 & 0xfcff) == 0 && s5 == 0x5efe;

    is_teredo
        || is_benchmarking
        || is_orchid
        || is_orchid_v2
        || is_doc_rfc3849
        || is_doc_rfc9637
        || is_6to4
        || is_isatap
}

fn is_loopback_host(host_lower: &str) -> bool {
    if host_lower == "localhost" || host_lower.ends_with(".localhost") {
        return true;
    }
    if let Ok(ip) = host_lower.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => v4.is_loopback(),
            IpAddr::V6(v6) => v6.is_loopback(),
        };
    }
    false
}

fn validate_non_ssrf_host(host_lower: &str) -> Result<(), PluginError> {
    if host_lower.is_empty()
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".internal")
        || host_lower == "metadata.google.internal"
    {
        return Err(PluginError::InvalidField {
            field: "http.url",
            reason: "local/internal metadata hostname blocked by SSRF policy",
        });
    }
    if let Ok(ip) = host_lower.parse::<IpAddr>() {
        if is_forbidden_endpoint_ip(ip, HttpEndpointPolicy::strict()) {
            return Err(PluginError::InvalidField {
                field: "http.url",
                reason: "private, link-local, loopback, or reserved IP blocked by SSRF policy",
            });
        }
        return Ok(());
    }
    if !host_lower
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
        || host_lower.starts_with('.')
        || host_lower.ends_with('.')
        || host_lower.contains("..")
    {
        return Err(PluginError::InvalidField {
            field: "http.url",
            reason: "invalid hostname syntax",
        });
    }
    Ok(())
}

fn parse_authority_host_port(authority: &str) -> Result<(&str, Option<&str>), PluginError> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close_idx) = after_open.find(']') else {
            return Err(PluginError::InvalidField {
                field: "http.url",
                reason: "unclosed IPv6 bracket in URL host",
            });
        };
        let host = after_open.get(..close_idx).unwrap_or("");
        let rest = after_open.get(close_idx + 1..).unwrap_or("");
        if rest.is_empty() {
            Ok((host, None))
        } else if let Some(port) = rest.strip_prefix(':') {
            if port.is_empty() {
                return Err(PluginError::InvalidField {
                    field: "http.url",
                    reason: "empty port after colon in URL",
                });
            }
            Ok((host, Some(port)))
        } else {
            Err(PluginError::InvalidField {
                field: "http.url",
                reason: "invalid suffix after IPv6 host literal",
            })
        }
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        if host.contains(':') {
            return Err(PluginError::InvalidField {
                field: "http.url",
                reason: "IPv6 literals in URLs must be enclosed in brackets",
            });
        }
        if host.is_empty() || port.is_empty() {
            return Err(PluginError::InvalidField {
                field: "http.url",
                reason: "invalid host:port in URL",
            });
        }
        Ok((host, Some(port)))
    } else {
        Ok((authority, None))
    }
}

fn validate_output_extension(ext: &str, field: &'static str) -> Result<(), PluginError> {
    if ext.is_empty() || ext.len() > MAX_OUTPUT_EXT_BYTES {
        return Err(PluginError::InvalidField {
            field,
            reason: "output_extension must be 1..=16 ASCII alphanumeric characters",
        });
    }
    if !ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(PluginError::InvalidField {
            field,
            reason: "output_extension must contain only ASCII alphanumeric characters",
        });
    }
    Ok(())
}

fn validate_json_path(path: &str, field: &'static str) -> Result<(), PluginError> {
    if path.is_empty() || path.len() > MAX_JSON_PATH_BYTES || path.contains('\0') {
        return Err(PluginError::InvalidField {
            field,
            reason: "JSON path must be non-empty and within 256 bytes",
        });
    }
    for segment in path.split('.') {
        if segment.is_empty()
            || !segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(PluginError::InvalidField {
                field,
                reason: "JSON path segments must be non-empty ASCII identifiers or indices",
            });
        }
    }
    Ok(())
}

/// Validates an ASCII environment variable name (`[A-Za-z_][A-Za-z0-9_]*`, 1..=64 bytes).
pub fn validate_env_var_name(name: &str, field: &'static str) -> Result<(), PluginError> {
    if name.is_empty() || name.len() > MAX_SECRET_KEY_BYTES {
        return Err(PluginError::InvalidField {
            field,
            reason: "environment variable name must be 1..=64 ASCII characters",
        });
    }
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return Err(PluginError::InvalidField {
            field,
            reason: "environment variable name cannot be empty",
        });
    };
    if !(first.is_ascii_alphabetic() || first == b'_')
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(PluginError::InvalidField {
            field,
            reason: "environment variable name must match [A-Za-z_][A-Za-z0-9_]*",
        });
    }
    Ok(())
}

fn validate_secret_and_env_refs(value: &str, field: &'static str) -> Result<bool, PluginError> {
    let mut found_ref = false;
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let after = rest.get(start + 2..).unwrap_or("");
        let Some(end) = after.find('}') else {
            return Err(PluginError::InvalidField {
                field,
                reason: "unclosed `${...}` secret/env reference",
            });
        };
        let inner = after.get(..end).unwrap_or("");
        if let Some(secret_key) = inner.strip_prefix("secret:") {
            validate_secret_key_name(secret_key)?;
            found_ref = true;
        } else if let Some(env_name) = inner.strip_prefix("env:") {
            validate_env_var_name(env_name, field)?;
            found_ref = true;
        } else {
            return Err(PluginError::InvalidField {
                field,
                reason: "unsupported `${...}` reference scheme (only `${secret:...}` and `${env:...}` are allowed)",
            });
        }
        rest = after.get(end + 1..).unwrap_or("");
    }
    Ok(found_ref)
}

fn strip_secret_and_env_refs(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        if let Some(prefix) = rest.get(..start) {
            out.push_str(prefix);
        }
        let after = rest.get(start + 2..).unwrap_or("");
        if let Some(end) = after.find('}') {
            rest = after.get(end + 1..).unwrap_or("");
        } else {
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Key prefixes that do not occur in ordinary text.
const DISTINCT_KEY_PREFIXES: &[&str] = &[
    "sk_live_",
    "sk_test_",
    "ghp_",
    "github_pat_",
    "AIza",
    "AKIA",
    "xoxb-",
    "xoxp-",
];

/// Key prefixes that also occur in ordinary paths, such as `task-runs` or `opus-mt-sk-en`.
const AMBIGUOUS_KEY_PREFIXES: &[&str] = &["sk-", "r8_"];

fn looks_like_raw_credential_value(text: &str) -> bool {
    for prefix in DISTINCT_KEY_PREFIXES.iter().chain(AMBIGUOUS_KEY_PREFIXES) {
        if text.contains(prefix) {
            return true;
        }
    }
    let lower = text.to_ascii_lowercase();
    if let Some(after) = lower.strip_prefix("bearer ") {
        let trimmed = after.trim();
        if !trimmed.is_empty() && !trimmed.contains("${") {
            return true;
        }
    }
    if let Some(after) = lower.strip_prefix("basic ") {
        let trimmed = after.trim();
        if !trimmed.is_empty() && !trimmed.contains("${") {
            return true;
        }
    }
    false
}

/// Matches known credential formats in decoded URL text.
fn contains_credential_token(text: &str) -> bool {
    DISTINCT_KEY_PREFIXES
        .iter()
        .any(|prefix| text.contains(prefix))
        || text.to_ascii_lowercase().contains("bearer ")
        || AMBIGUOUS_KEY_PREFIXES.iter().any(|prefix| {
            text.match_indices(prefix).any(|(start, _)| {
                let before = text.get(..start).unwrap_or("");
                let after = text.get(start + prefix.len()..).unwrap_or("");
                let is_ordinary_word = *prefix == "sk-" && ends_word_in_sk(before);
                is_key_after_prefix(after, is_ordinary_word)
            })
        })
}

/// Treats what follows an ambiguous prefix as a key unless all of it reads as words, as in
/// `sk-SK-LukasNeural`. After an ordinary word such as `task-`, ids are expected, so only a vendor
/// key format such as `sk-live-<key>` counts.
fn is_key_after_prefix(after: &str, is_ordinary_word: bool) -> bool {
    const VENDOR_KEY_KINDS: &[&str] = &["live", "test", "proj", "svcacct", "admin", "ant"];

    let token = after
        .split(['/', '?', '#', '&', ';', ',', '='])
        .next()
        .unwrap_or("");
    let mut pieces = token
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|piece| !piece.is_empty())
        .peekable();
    let reads_as_words = pieces.clone().all(is_word_shaped);
    let has_vendor_kind = pieces
        .next()
        .is_some_and(|kind| VENDOR_KEY_KINDS.contains(&kind))
        && pieces.peek().is_some();

    if is_ordinary_word {
        has_vendor_kind && !reads_as_words
    } else {
        has_vendor_kind || !reads_as_words
    }
}

/// Returns `true` when `before` followed by `sk` ends in an ordinary word: `task`, or the last part
/// of `videoTask`. A longer word that merely ends the same way, such as `datask`, does not count.
fn ends_word_in_sk(before: &str) -> bool {
    const WORDS: &[&str] = &[
        "ask",
        "task",
        "subtask",
        "multitask",
        "mask",
        "bitmask",
        "disk",
        "desk",
        "helpdesk",
        "risk",
        "flask",
        "kiosk",
    ];
    let lowercase_tail = before
        .rsplit(|c: char| !c.is_ascii_lowercase())
        .next()
        .unwrap_or("");
    let capital = before
        .strip_suffix(lowercase_tail)
        .and_then(|rest| rest.chars().next_back())
        .filter(char::is_ascii_uppercase);
    let word: String = capital
        .iter()
        .map(char::to_ascii_lowercase)
        .chain(lowercase_tail.chars())
        .chain("sk".chars())
        .collect();
    WORDS.contains(&word.as_str())
}

/// Matches one piece of a readable name: a word or camel-case name with a short number (`female001`,
/// `LukasNeural`), a version (`v2`), an abbreviation (`HD`), or a number up to a date (`20200616`).
fn is_word_shaped(piece: &str) -> bool {
    let letters = piece.trim_end_matches(|c: char| c.is_ascii_digit());
    let digit_count = piece.len() - letters.len();
    if letters.is_empty() {
        return digit_count <= 8;
    }
    if letters.bytes().all(|b| b.is_ascii_uppercase()) {
        return letters.len() <= 3 && digit_count == 0;
    }
    if !letters.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    // A number much longer than its word is an id: `abc123`.
    let is_short_number =
        digit_count <= 3 && (letters.len() >= 2 * digit_count || (letters == "v" && digit_count <= 2));
    is_short_number && is_name_cased(letters)
}

/// Matches `word`, `Word`, and camel case such as `LukasNeural`: at most three capitals, each
/// followed by three or more small letters. Random letters switch case far more often.
fn is_name_cased(letters: &str) -> bool {
    let inner = letters.get(1..).unwrap_or("");
    let capitalized = letters.starts_with(|c: char| c.is_ascii_uppercase());
    let capitals = letters.bytes().filter(u8::is_ascii_uppercase).count();
    inner.bytes().all(|b| b.is_ascii_lowercase())
        || (capitals <= 3
            && letters
                .split(|c: char| c.is_ascii_uppercase())
                .skip(usize::from(capitalized))
                .all(|word| word.len() >= 3))
}

/// Returns `true` when `name` resembles a credential-bearing header, env var, or parameter key.
pub fn is_sensitive_key_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "authorization"
            | "proxy-authorization"
            | "x-api-key"
            | "api-key"
            | "api_key"
            | "apikey"
            | "x-auth-token"
            | "x-goog-api-key"
            | "xi-api-key"
            | "cookie"
    ) || lower.contains("secret")
        || lower.contains("token")
        || lower.contains("api_key")
        || lower.contains("api-key")
        || lower.contains("apikey")
        || lower.contains("password")
        || lower.contains("passwd")
        || lower.contains("auth")
        || lower.contains("credential")
        || lower.ends_with("_key")
        || lower.ends_with("-key")
}

fn validate_subprocess_env(env: &BTreeMap<String, String>) -> Result<(), PluginError> {
    if env.len() > MAX_SUBPROCESS_ENV_ENTRIES {
        return Err(PluginError::InvalidField {
            field: "media_tool.backend.env",
            reason: "subprocess env cannot declare more than 32 entries",
        });
    }
    for (key, val) in env {
        validate_env_var_name(key, "media_tool.backend.env")?;
        if val.len() > MAX_SUBPROCESS_ENV_VALUE_BYTES {
            return Err(PluginError::InvalidField {
                field: "media_tool.backend.env",
                reason: "subprocess env value exceeds maximum allowed byte length (4096 bytes)",
            });
        }
        if val.contains('\0') {
            return Err(PluginError::InvalidField {
                field: "media_tool.backend.env",
                reason: "subprocess env value cannot contain NUL bytes",
            });
        }
        let has_ref = validate_secret_and_env_refs(val, "media_tool.backend.env")?;
        let remainder = strip_secret_and_env_refs(val);
        if looks_like_raw_credential_value(&remainder) {
            return Err(PluginError::InvalidField {
                field: "media_tool.backend.env",
                reason: "raw credential tokens are forbidden in manifests; use ${secret:...} or ${env:...}",
            });
        }
        if is_sensitive_key_name(key) && !has_ref {
            return Err(PluginError::InvalidField {
                field: "media_tool.backend.env",
                reason: "credential environment variables must reference ${secret:...} or ${env:...}",
            });
        }
    }
    Ok(())
}

fn validate_http_headers(
    headers: &BTreeMap<String, String>,
    field: &'static str,
) -> Result<(), PluginError> {
    if headers.len() > MAX_HTTP_HEADERS {
        return Err(PluginError::InvalidField {
            field,
            reason: "HTTP headers cannot exceed 32 entries",
        });
    }
    for (name, val) in headers {
        if name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(PluginError::InvalidField {
                field,
                reason: "invalid HTTP header name",
            });
        }
        let name_lower = name.to_ascii_lowercase();
        if matches!(
            name_lower.as_str(),
            "host" | "content-length" | "transfer-encoding" | "connection"
        ) {
            return Err(PluginError::InvalidField {
                field,
                reason: "HTTP framing headers (Host, Content-Length, Transfer-Encoding, Connection) are managed by Zonda and cannot be set in manifests",
            });
        }
        if val.len() > MAX_HTTP_HEADER_VALUE_BYTES
            || val.contains('\0')
            || val.contains('\r')
            || val.contains('\n')
        {
            return Err(PluginError::InvalidField {
                field,
                reason: "HTTP header value exceeds bounds or contains CR/LF/NUL",
            });
        }
        let has_ref = validate_secret_and_env_refs(val, field)?;
        let remainder = strip_secret_and_env_refs(val);
        if looks_like_raw_credential_value(&remainder) {
            return Err(PluginError::InvalidField {
                field,
                reason: "raw credential tokens are forbidden in HTTP headers; use ${secret:...} or ${env:...}",
            });
        }
        if is_sensitive_key_name(name) {
            if !has_ref {
                return Err(PluginError::InvalidField {
                    field,
                    reason: "sensitive HTTP header must reference ${secret:...} or ${env:...}",
                });
            }
            let trimmed_rem = remainder.trim();
            let allowed_prefix = trimmed_rem.is_empty()
                || matches!(
                    trimmed_rem.to_ascii_lowercase().as_str(),
                    "bearer" | "basic" | "token" | "key"
                );
            if !allowed_prefix {
                return Err(PluginError::InvalidField {
                    field,
                    reason: "sensitive HTTP header cannot mix hardcoded literal credentials with secret refs",
                });
            }
        }
    }
    Ok(())
}

fn validate_body_template(value: &Value, depth: usize) -> Result<(), PluginError> {
    if depth > 32 {
        return Err(PluginError::NestingTooDeep { max_depth: 32 });
    }
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
        Value::String(s) => {
            if s.contains('\0') {
                return Err(PluginError::InvalidField {
                    field: "media_tool.backend.submit.body_template",
                    reason: "body_template string cannot contain NUL bytes",
                });
            }
            let _ = validate_secret_and_env_refs(s, "media_tool.backend.submit.body_template")?;
            let remainder = strip_secret_and_env_refs(s);
            if looks_like_raw_credential_value(&remainder) {
                return Err(PluginError::InvalidField {
                    field: "media_tool.backend.submit.body_template",
                    reason: "raw credential tokens are forbidden in submit.body_template",
                });
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                validate_body_template(item, depth + 1)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for (k, v) in map {
                if let Value::String(s) = v {
                    let has_ref =
                        validate_secret_and_env_refs(s, "media_tool.backend.submit.body_template")?;
                    let is_param_placeholder = s.starts_with('{') && s.ends_with('}');
                    if is_sensitive_key_name(k) && !has_ref && !is_param_placeholder {
                        return Err(PluginError::InvalidField {
                            field: "media_tool.backend.submit.body_template",
                            reason: "credential-like fields in submit.body_template must use ${secret:...} or ${env:...}",
                        });
                    }
                }
                validate_body_template(v, depth + 1)?;
            }
            Ok(())
        }
    }
}

fn validate_general_args_template(args_template: &[String]) -> Result<(), PluginError> {
    if args_template.is_empty() || args_template.len() > MAX_SUBPROCESS_ARGS {
        return Err(PluginError::InvalidField {
            field: "media_tool.backend.args_template",
            reason: "args_template must contain between 1 and 64 arguments",
        });
    }

    for arg in args_template {
        if arg.len() > MAX_SUBPROCESS_ARG_BYTES {
            return Err(PluginError::InvalidField {
                field: "media_tool.backend.args_template",
                reason: "args_template entry exceeds maximum byte length",
            });
        }
        if arg.contains('\0') {
            return Err(PluginError::InvalidField {
                field: "media_tool.backend.args_template",
                reason: "args_template entry cannot contain NUL bytes",
            });
        }
        if arg.contains("${secret:") || arg.contains("${env:") {
            return Err(PluginError::InvalidField {
                field: "media_tool.backend.args_template",
                reason: "${secret:...} and ${env:...} references are forbidden in args_template (argv is process-list visible); pass them via backend.env",
            });
        }
        let _ = validate_secret_and_env_refs(arg, "media_tool.backend.args_template")?;
        let without_refs = strip_secret_and_env_refs(arg);
        if looks_like_raw_credential_value(&without_refs) {
            return Err(PluginError::InvalidField {
                field: "media_tool.backend.args_template",
                reason: "raw credential tokens are forbidden in args_template; pass secrets via env ${secret:...}",
            });
        }

        // Validate `{placeholder}` tokens in `without_refs`.
        let mut rest = without_refs.as_str();
        while let Some(open_idx) = rest.find('{') {
            let after_open = rest.get(open_idx + 1..).unwrap_or("");
            let Some(close_rel) = after_open.find('}') else {
                return Err(PluginError::InvalidField {
                    field: "media_tool.backend.args_template",
                    reason: "unclosed placeholder in args_template",
                });
            };
            let name = after_open.get(..close_rel).unwrap_or("");
            if name.is_empty()
                || name.len() > 64
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                return Err(PluginError::InvalidField {
                    field: "media_tool.backend.args_template",
                    reason: "invalid placeholder name in args_template",
                });
            }
            rest = after_open.get(close_rel + 1..).unwrap_or("");
        }
        if rest.contains('}') {
            return Err(PluginError::InvalidField {
                field: "media_tool.backend.args_template",
                reason: "unmatched closing brace in args_template",
            });
        }
    }

    Ok(())
}

/// Locates the `zonda-mock-media-tool` binary via `ZONDA_MOCK_MEDIA_TOOL_BIN` or next to the
/// current executable (target debug/release directory), mirroring `find_mock_whisper_binary`.
pub fn find_mock_media_tool_binary() -> Result<PathBuf, PluginError> {
    if let Ok(explicit) = env::var("ZONDA_MOCK_MEDIA_TOOL_BIN")
        && !explicit.trim().is_empty()
    {
        let path = PathBuf::from(&explicit);
        validate_no_traversal(&path).map_err(|_| PluginError::PathTraversal { path: path.clone() })?;
        if path.is_file() {
            return Ok(path);
        }
    }

    let exe_name = if cfg!(windows) {
        "zonda-mock-media-tool.exe"
    } else {
        "zonda-mock-media-tool"
    };

    if let Ok(current_exe) = env::current_exe()
        && let Some(dir) = current_exe.parent()
    {
        let direct = dir.join(exe_name);
        if direct.is_file() {
            return Ok(direct);
        }
        if dir.file_name().and_then(|n| n.to_str()) == Some("deps")
            && let Some(parent) = dir.parent()
        {
            let sibling = parent.join(exe_name);
            if sibling.is_file() {
                return Ok(sibling);
            }
        }
    }

    Err(PluginError::MockBinaryNotFound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_http_cfg(submit_url: &str, poll_url: &str) -> HttpAsyncBackendConfig {
        let mut headers = BTreeMap::new();
        headers.insert(
            "Authorization".to_string(),
            "Bearer ${secret:TEST_KEY}".to_string(),
        );
        HttpAsyncBackendConfig {
            submit: HttpSubmitSpec {
                url: submit_url.to_string(),
                method: HttpMethod::Post,
                headers: headers.clone(),
                body_template: json!({"prompt": "{prompt}"}),
                job_id_path: Some("id".to_string()),
            },
            poll: Some(HttpPollSpec {
                url_template: poll_url.to_string(),
                method: HttpMethod::Get,
                headers,
                interval_ms: DEFAULT_HTTP_POLL_INTERVAL_MS,
                max_attempts: 4,
                status_path: "status".to_string(),
                progress_path: None,
                succeeded_values: vec!["ok".to_string()],
                failed_values: vec!["err".to_string()],
                error_path: None,
            }),
            result: HttpResultSpec {
                result_url_path: Some("url".to_string()),
                result_base64_path: None,
                output_extension: "png".to_string(),
            },
            timeout_ms: 30_000,
            max_response_bytes: DEFAULT_HTTP_MAX_RESPONSE_BYTES,
            max_download_bytes: DEFAULT_HTTP_MAX_DOWNLOAD_BYTES,
        }
    }

    #[test]
    fn rejects_raw_credentials_in_url_query_strings() {
        for bad_url in [
            "https://api.example.com/v1/gen?api_key=abc123",
            "https://api.example.com/v1/gen?key=secretval",
            "https://api.example.com/v1/gen?token=xyz987",
            "https://api.example.com/v1/gen?access_token=tok123",
            "https://api.example.com/v1/gen?secret=mysecret",
            "https://api.example.com/v1/gen?q=sk-raw1234567890",
        ] {
            let res = validate_http_endpoint_url(bad_url, HttpEndpointPolicy::strict());
            assert!(res.is_err(), "query credential URL must be rejected: {bad_url}");
        }
        assert!(
            validate_http_endpoint_url(
                "https://api.example.com/v1/gen?format=png&job_id=job-123",
                HttpEndpointPolicy::strict()
            )
            .is_ok()
        );
    }

    #[test]
    fn endpoint_url_credential_check_covers_every_url_part() {
        for bad_url in [
            "https://api.example.com/v1/token=abc123/gen",
            "https://api.example.com/v1/gen;api%5Fkey=abc123",
            "https://api.example.com/v1%2Fsk-raw1234567890/gen",
            "https://api.example.com/v1/my-sk-raw1234567890/gen",
            "https://api.example.com/v1/botsk-live-raw1234567890abcd/gen",
            "https://api.example.com/v1/sk-SK-raw1234567890abcd/gen",
            "https://api.example.com/v1/sk-SKraw1234567890/gen",
            "https://api.example.com/v1/botAIzaRaw1234567890/gen",
            "https://api.example.com/v1/Bearer%20abc123/gen",
            "https://api.example.com/v1/gen?api%5Fkey=abc123",
            "https://api.example.com/v1/gen?format=png;api_key=abc123",
            "https://api.example.com/v1/gen?sk-raw1234567890",
            "https://api.example.com/v1/gen?ghp_raw1234567890=1",
            "https://api.example.com/v1/gen#sk-raw1234567890",
            "https://api.example.com/v1/gen#access_token=abc123",
        ] {
            assert!(
                validate_http_endpoint_url(bad_url, HttpEndpointPolicy::strict()).is_err(),
                "credential URL must be rejected: {bad_url}"
            );
        }
        let glued_to_placeholder = sample_http_cfg(
            "https://api.example.com/v1/submit",
            "https://api.example.com/v1/jobs/{job_id}sk-live-raw1234567890abcd",
        );
        assert!(
            glued_to_placeholder
                .validate(HttpEndpointPolicy::strict())
                .is_err()
        );
    }

    #[test]
    fn endpoint_urls_accept_ordinary_words_locales_and_malformed_escapes() {
        for good_url in [
            "https://api.example.com/sk-SK/v1/speech",
            "https://api.example.com/sk-sk/v1/speech",
            "https://api.example.com/v1/text-to-speech/sk-SK-LukasNeural",
            "https://api.example.com/v1/task-3f2b8c1e-5d47-4a90-9c11-0a1b2c3d4e5f/gen",
            "https://api.example.com/v1/gen?style=basic%20sketch",
            "https://api.example.com/v1/modelver8_final/gen",
            "https://api.example.com/v1/100%/gen%2",
            "https://api.example.com/v1/%FF%FE/gen",
        ] {
            validate_http_endpoint_url(good_url, HttpEndpointPolicy::strict())
                .unwrap_or_else(|err| panic!("`{good_url}` must validate: {err}"));
        }
    }

    #[test]
    fn rejects_job_id_placeholder_in_scheme_or_authority() {
        for bad_poll in [
            "https://{job_id}.evil.example/status",
            "https://api.example.com:{job_id}/status",
            "{job_id}://api.example.com/status",
        ] {
            let cfg = sample_http_cfg("https://api.example.com/v1/submit", bad_poll);
            assert!(
                cfg.validate(HttpEndpointPolicy::strict()).is_err(),
                "placeholder in scheme/authority must be rejected: {bad_poll}"
            );
        }
        let good = sample_http_cfg(
            "https://api.example.com/v1/submit",
            "https://api.example.com/v1/jobs/{job_id}?format=json",
        );
        assert!(good.validate(HttpEndpointPolicy::strict()).is_ok());

        // `{voice_id}` is allowed in submit URL path (e.g. ElevenLabs) and forbidden in scheme/authority.
        let voice_path = sample_http_cfg(
            "https://api.example.com/v1/text-to-speech/{voice_id}",
            "https://api.example.com/v1/jobs/{job_id}",
        );
        assert!(voice_path.validate(HttpEndpointPolicy::strict()).is_ok());
        let voice_auth = sample_http_cfg(
            "https://{voice_id}.evil.example/v1/tts",
            "https://api.example.com/v1/jobs/{job_id}",
        );
        assert!(voice_auth.validate(HttpEndpointPolicy::strict()).is_err());
    }

    #[test]
    fn rejects_forbidden_http_framing_headers() {
        for forbidden in ["Host", "host", "Content-Length", "Transfer-Encoding", "Connection"] {
            let mut cfg = sample_http_cfg(
                "https://api.example.com/v1/submit",
                "https://api.example.com/v1/jobs/{job_id}",
            );
            cfg.submit
                .headers
                .insert(forbidden.to_string(), "override".to_string());
            assert!(
                cfg.validate(HttpEndpointPolicy::strict()).is_err(),
                "framing header `{forbidden}` must be rejected"
            );
        }
    }

    #[test]
    fn rejects_secret_and_env_refs_in_subprocess_args_template() {
        for forbidden_arg in ["${secret:MY_KEY}", "${env:MY_SECRET_ENV}", "prefix-${env:TOKEN}"] {
            let cfg = SubprocessBackendConfig {
                binary: "tool-bin".to_string(),
                args_template: vec!["--flag".to_string(), forbidden_arg.to_string()],
                env: BTreeMap::new(),
                timeout_ms: 10_000,
                max_output_bytes: 1024 * 1024,
                output_extension: Some("png".to_string()),
            };
            assert!(
                cfg.validate().is_err(),
                "args_template reference must be rejected: {forbidden_arg}"
            );
        }
    }

    #[test]
    fn presigned_download_url_passes_download_validation_but_fails_manifest_validation() {
        let s3_presigned = "https://bucket.s3.us-east-1.amazonaws.com/renders/out.png?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=AKIAIOSFODNN7EXAMPLE%2F20261220%2Fus-east-1%2Fs3%2Faws4_request&X-Amz-Security-Token=IQoJb3JpZ2luX2Vj&X-Amz-Signature=deadbeef";
        let gcs_presigned = "https://storage.googleapis.com/zonda-renders/out.png?token=ephemeral-gcs-token-123&Expires=1893456000";

        for url in [s3_presigned, gcs_presigned] {
            assert!(
                validate_http_endpoint_url(url, HttpEndpointPolicy::strict()).is_err(),
                "manifest endpoint validation must still reject credential-bearing query: {url}"
            );
            assert!(
                validate_http_download_url(url, HttpEndpointPolicy::strict()).is_ok(),
                "runtime download validation must allow presigned cloud URL: {url}"
            );
            let parsed = parse_validated_download_url(url, HttpEndpointPolicy::strict())
                .expect("parsed presigned download URL");
            assert!(parsed.is_https);
            assert!(parsed.path_and_query.contains('?'));
        }

        // Download validation still enforces HTTPS-only, no userinfo, and SSRF checks.
        for bad_download in [
            "http://bucket.s3.amazonaws.com/out.png?X-Amz-Credential=AKIAIOSFODNN7EXAMPLE",
            "https://user:pass@bucket.s3.amazonaws.com/out.png?token=abc",
            "https://169.254.169.254/latest/meta-data?token=abc",
            "https://127.0.0.1/internal.png?token=abc",
            "https://[64:ff9b::169.254.169.254]/meta?token=abc",
        ] {
            assert!(
                validate_http_download_url(bad_download, HttpEndpointPolicy::strict()).is_err(),
                "unsafe download URL must still be rejected: {bad_download}"
            );
        }
    }

    #[test]
    fn rejects_oversized_subprocess_env_values() {
        let mut env = BTreeMap::new();
        env.insert("SAFE_VAR".to_string(), "A".repeat(MAX_SUBPROCESS_ENV_VALUE_BYTES + 1));
        let cfg = SubprocessBackendConfig {
            binary: "tool-bin".to_string(),
            args_template: vec!["--out".to_string(), "{output_path}".to_string()],
            env,
            timeout_ms: 10_000,
            max_output_bytes: 1024 * 1024,
            output_extension: Some("png".to_string()),
        };
        assert!(
            cfg.validate().is_err(),
            "subprocess env value exceeding 4096 bytes must be rejected"
        );

        let mut ok_env = BTreeMap::new();
        ok_env.insert("SAFE_VAR".to_string(), "A".repeat(MAX_SUBPROCESS_ENV_VALUE_BYTES));
        let ok_cfg = SubprocessBackendConfig {
            env: ok_env,
            ..cfg
        };
        assert!(ok_cfg.validate().is_ok());
    }

    #[test]
    fn rejects_non_mapped_ipv4_in_ipv6_ssrf_encodings() {
        let forbidden_ips = [
            "64:ff9b::169.254.169.254",
            "64:ff9b:1::10.0.0.1",
            "::127.0.0.1",
            "::ffff:0:10.0.0.1",
            "::ffff:169.254.169.254",
            "2002:0a00:0001::1",
            "2001:0000:4136:e378:8000:63bf:3fff:fdd2",
            "2606:4700::5efe:169.254.169.254",
            "2606:4700::200:5efe:10.0.0.1",
            "3fff::1",
            "100::1",
            "2001:2::1",
            "2001:10::1",
            "2001:20::1",
        ];
        for raw_ip in forbidden_ips {
            let ip: IpAddr = raw_ip.parse().expect("valid IPv6 literal");
            assert!(
                is_forbidden_endpoint_ip(ip, HttpEndpointPolicy::strict()),
                "IPv6 transition/embedded/special-use IP must be forbidden: {raw_ip}"
            );
            assert!(
                is_forbidden_endpoint_ip(ip, HttpEndpointPolicy::allow_loopback_for_tests()),
                "IPv6 transition/embedded/special-use IP must stay forbidden under loopback test policy: {raw_ip}"
            );
            let url = format!("https://[{raw_ip}]/v1/submit");
            assert!(
                validate_http_endpoint_url(&url, HttpEndpointPolicy::strict()).is_err(),
                "URL with forbidden IPv6 literal must be rejected: {url}"
            );
        }

        // Exact ISATAP and special-use URL forms also rejected directly.
        for bad_url in [
            "https://[2606:4700::5efe:169.254.169.254]/latest/meta-data",
            "https://[2606:4700::200:5efe:10.0.0.1]/",
            "https://[3fff::1]/",
            "https://[100::1]/",
            "https://[2001:2::1]/",
            "https://[2001:10::1]/",
            "https://[2001:20::1]/",
        ] {
            assert!(
                validate_http_endpoint_url(bad_url, HttpEndpointPolicy::strict()).is_err(),
                "special-use/ISATAP IPv6 URL must be rejected: {bad_url}"
            );
        }

        // Standard global unicast IPv6 continues to pass.
        let public_v6: IpAddr = "2606:4700:4700::1111".parse().expect("public v6");
        assert!(!is_forbidden_endpoint_ip(
            public_v6,
            HttpEndpointPolicy::strict()
        ));
        assert!(
            validate_http_endpoint_url(
                "https://[2606:4700:4700::1111]/",
                HttpEndpointPolicy::strict()
            )
            .is_ok()
        );
        assert!(
            validate_http_endpoint_url(
                "https://[2606:4700:4700::1111]/v1/submit",
                HttpEndpointPolicy::strict()
            )
            .is_ok()
        );
    }
}
