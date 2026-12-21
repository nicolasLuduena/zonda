use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zonda_doc::{
    Clip, DocError, MAX_CANVAS_DIMENSION, MAX_TRANSCRIPT_WORD_BYTES, MAX_TRANSCRIPT_WORDS,
    TRANSCRIPT_SCHEMA_VERSION, Track, TrackKind, TranscriptAsset, TranscriptDocument,
    TranscriptWord, Transform2D, validate_bcp47_language_tag, validate_identifier,
    validate_json_depth, validate_label, validate_no_traversal,
};
use zonda_proto::{Command, Transaction};
use zonda_time::{Rational, Ticks};

use crate::error::PluginError;
use crate::manifest::{
    DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH, PLUGIN_MANIFEST_SCHEMA_VERSION, PluginParseLimits,
    validate_plugin_identifier,
};
use crate::media_tool_general::{
    HttpEndpointPolicy, MediaToolBackend, MediaToolBackendKind, SubprocessBackendConfig,
    is_supported_audio_synth_extension,
};

/// Standard manifest filename for standalone Media Tool packs (`<plugins>/<pack>/tool.json`).
pub const MEDIA_TOOL_MANIFEST_FILE_NAME: &str = "tool.json";

/// Default bounded execution timeout for an external Media Tool subprocess (5 minutes).
pub const DEFAULT_MEDIA_TOOL_TIMEOUT_MS: u64 = 300_000;

/// Maximum allowed execution timeout for an external Media Tool subprocess (1 hour).
pub const MAX_MEDIA_TOOL_TIMEOUT_MS: u64 = 3_600_000;

/// Default maximum stdout/JSON byte limit read from an external Media Tool subprocess (4 MiB).
pub const DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

/// Hard upper bound on `max_output_bytes` configurable in a Media Tool manifest (16 MiB).
pub const MAX_MEDIA_TOOL_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

const MAX_MEDIA_TOOL_ARGS: usize = 64;
const MAX_MEDIA_TOOL_ARG_BYTES: usize = 1024;

const FORBIDDEN_SHELL_BINARIES: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "fish",
    "ksh",
    "csh",
    "tcsh",
    "ash",
    "env",
    "cmd",
    "cmd.exe",
    "powershell",
    "powershell.exe",
    "pwsh",
    "pwsh.exe",
];

/// Capability classification of a declarative Media Tool plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaToolKind {
    Transcribe,
    ImageGen,
    MatteSegment,
    AudioSynth,
    VideoGen,
    InpaintEdit,
}

/// Structured output schema expected from a Media Tool plugin.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaToolOutputFormat {
    /// Accepts either Zonda's canonical word-timing JSON or `whisper.cpp` `whisper-cli -ojf` JSON.
    #[default]
    WhisperJson,
    /// Binary media artifact (image, audio, video, matte) imported via Smart Media Import.
    BinaryArtifact,
}

fn default_manifest_timeout_ms() -> u64 {
    DEFAULT_MEDIA_TOOL_TIMEOUT_MS
}

fn default_manifest_max_output_bytes() -> usize {
    DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES
}

/// Declarative Media Tool plugin manifest supporting local external processes and
/// declarative HTTPS/async-poll BYOK backends.
///
/// Legacy Whisper manifests without a `backend` field remain 100% backward-compatible and resolve
/// to [`MediaToolBackend::Subprocess`] via [`Self::effective_backend`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaToolManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    pub kind: MediaToolKind,
    /// Legacy subprocess executable name (e.g. `"whisper-cli"`) or explicit binary path.
    #[serde(default)]
    pub binary: String,
    /// Legacy OS argv template entries passed directly to `Command::new(binary).args(...)`.
    #[serde(default)]
    pub args_template: Vec<String>,
    /// Bounded subprocess execution timeout in milliseconds (`1..=MAX_MEDIA_TOOL_TIMEOUT_MS`).
    #[serde(default = "default_manifest_timeout_ms")]
    pub timeout_ms: u64,
    /// Bounded stdout/JSON output byte limit (`1..=MAX_MEDIA_TOOL_OUTPUT_BYTES`).
    #[serde(default = "default_manifest_max_output_bytes")]
    pub max_output_bytes: usize,
    #[serde(default)]
    pub output_format: MediaToolOutputFormat,
    #[serde(default)]
    pub default_model_path: Option<String>,
    /// Generalized declarative backend (`Subprocess` or `HttpAsync`). Omitted for
    /// backward-compatible legacy Whisper manifests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<MediaToolBackend>,
}

impl MediaToolManifest {
    /// Validates all manifest fields, bounds, binary safety, and backend rules under the strict
    /// default [`HttpEndpointPolicy::strict`] policy.
    pub fn validate(&self) -> Result<(), PluginError> {
        self.validate_with_policy(HttpEndpointPolicy::strict())
    }

    /// Validates all manifest fields, bounds, binary safety, and backend rules under `policy`.
    pub fn validate_with_policy(&self, policy: HttpEndpointPolicy) -> Result<(), PluginError> {
        let Self {
            schema_version,
            id,
            name,
            version,
            description,
            kind,
            binary,
            args_template,
            timeout_ms,
            max_output_bytes,
            output_format,
            default_model_path,
            backend,
        } = self;

        if *schema_version != PLUGIN_MANIFEST_SCHEMA_VERSION {
            return Err(PluginError::UnsupportedSchemaVersion {
                found: *schema_version,
                expected: PLUGIN_MANIFEST_SCHEMA_VERSION,
            });
        }
        validate_plugin_identifier(id, "media_tool.id")?;
        validate_label(name, "media_tool.name")?;
        validate_label(version, "media_tool.version")?;
        if let Some(desc) = description
            && desc.contains('\0')
        {
            return Err(PluginError::InvalidField {
                field: "media_tool.description",
                reason: "description cannot contain NUL bytes",
            });
        }
        match kind {
            MediaToolKind::Transcribe
            | MediaToolKind::ImageGen
            | MediaToolKind::MatteSegment
            | MediaToolKind::AudioSynth
            | MediaToolKind::VideoGen
            | MediaToolKind::InpaintEdit => {}
        }
        match output_format {
            MediaToolOutputFormat::WhisperJson | MediaToolOutputFormat::BinaryArtifact => {}
        }

        if let Some(model_path) = default_model_path {
            validate_model_path_str(model_path, "media_tool.default_model_path")?;
        }

        match backend {
            Some(explicit_backend) => {
                explicit_backend.validate(policy)?;
            }
            None => {
                validate_tool_binary(binary)?;
                validate_args_template(args_template)?;

                if *timeout_ms == 0 || *timeout_ms > MAX_MEDIA_TOOL_TIMEOUT_MS {
                    return Err(PluginError::InvalidField {
                        field: "media_tool.timeout_ms",
                        reason: "timeout_ms must be within 1..=MAX_MEDIA_TOOL_TIMEOUT_MS",
                    });
                }
                if *max_output_bytes == 0 || *max_output_bytes > MAX_MEDIA_TOOL_OUTPUT_BYTES {
                    return Err(PluginError::InvalidField {
                        field: "media_tool.max_output_bytes",
                        reason: "max_output_bytes must be within 1..=MAX_MEDIA_TOOL_OUTPUT_BYTES",
                    });
                }
            }
        }

        match kind {
            MediaToolKind::ImageGen => {
                match output_format {
                    MediaToolOutputFormat::BinaryArtifact => {}
                    MediaToolOutputFormat::WhisperJson => {
                        return Err(PluginError::InvalidField {
                            field: "media_tool.output_format",
                            reason: "image_gen media tools require binary_artifact output_format",
                        });
                    }
                }
                match backend {
                    Some(MediaToolBackend::HttpAsync(cfg)) => {
                        if !crate::media_tool_general::is_supported_image_gen_extension(
                            &cfg.result.output_extension,
                        ) {
                            return Err(PluginError::InvalidField {
                                field: "media_tool.backend.result.output_extension",
                                reason: "image_gen output_extension must be png, jpg, jpeg, or webp",
                            });
                        }
                    }
                    Some(MediaToolBackend::Subprocess(cfg)) => {
                        if let Some(ext) = &cfg.output_extension
                            && !crate::media_tool_general::is_supported_image_gen_extension(ext)
                        {
                            return Err(PluginError::InvalidField {
                                field: "media_tool.backend.output_extension",
                                reason: "image_gen output_extension must be png, jpg, jpeg, or webp",
                            });
                        }
                    }
                    None => {}
                }
            }
            MediaToolKind::AudioSynth => {
                if *output_format != MediaToolOutputFormat::BinaryArtifact {
                    return Err(PluginError::InvalidField {
                        field: "media_tool.output_format",
                        reason: "AudioSynth Media Tools require output_format = \"binary_artifact\"",
                    });
                }
                match backend {
                    Some(MediaToolBackend::Subprocess(cfg)) => {
                        if let Some(ext) = &cfg.output_extension
                            && !is_supported_audio_synth_extension(ext)
                        {
                            return Err(PluginError::InvalidField {
                                field: "media_tool.backend.output_extension",
                                reason: "AudioSynth subprocess output_extension must be one of wav, mp3, flac, m4a, ogg",
                            });
                        }
                    }
                    Some(MediaToolBackend::HttpAsync(cfg))
                        if !is_supported_audio_synth_extension(&cfg.result.output_extension) =>
                    {
                        return Err(PluginError::InvalidField {
                            field: "media_tool.backend.result.output_extension",
                            reason: "AudioSynth HttpAsync output_extension must be one of wav, mp3, flac, m4a, ogg",
                        });
                    }
                    Some(MediaToolBackend::HttpAsync(_)) => {}
                    None => {
                        return Err(PluginError::InvalidField {
                            field: "media_tool.backend",
                            reason: "AudioSynth Media Tools require an explicit backend (subprocess or http_async)",
                        });
                    }
                }
            }
            MediaToolKind::VideoGen => {
                crate::video_gen::validate_video_gen_common_rules(self)?;
            }
            MediaToolKind::Transcribe
            | MediaToolKind::MatteSegment
            | MediaToolKind::InpaintEdit => {}
        }

        Ok(())
    }

    /// Returns the effective [`MediaToolBackend`] for this manifest, resolving legacy flat
    /// manifests (`backend: None`) to [`MediaToolBackend::Subprocess`].
    pub fn effective_backend(&self) -> MediaToolBackend {
        match &self.backend {
            Some(explicit) => explicit.clone(),
            None => MediaToolBackend::Subprocess(SubprocessBackendConfig {
                binary: self.binary.clone(),
                args_template: self.args_template.clone(),
                env: std::collections::BTreeMap::new(),
                timeout_ms: self.timeout_ms,
                max_output_bytes: self.max_output_bytes,
                output_extension: None,
            }),
        }
    }

    /// Returns the coarse [`MediaToolBackendKind`] for this manifest.
    pub fn backend_kind(&self) -> MediaToolBackendKind {
        match &self.backend {
            Some(explicit) => explicit.kind(),
            None => MediaToolBackendKind::Subprocess,
        }
    }

    /// Parses and validates an untrusted Media Tool manifest byte slice using
    /// [`PluginParseLimits::default`] and [`HttpEndpointPolicy::strict`].
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, PluginError> {
        Self::from_json_bytes_with_policy(
            bytes,
            PluginParseLimits::default(),
            HttpEndpointPolicy::strict(),
        )
    }

    /// Parses and validates an untrusted Media Tool manifest byte slice with explicit pre-decode
    /// bounds and [`HttpEndpointPolicy::strict`].
    pub fn from_json_bytes_with_limits(
        bytes: &[u8],
        limits: PluginParseLimits,
    ) -> Result<Self, PluginError> {
        Self::from_json_bytes_with_policy(bytes, limits, HttpEndpointPolicy::strict())
    }

    /// Parses and validates an untrusted Media Tool manifest byte slice with explicit pre-decode
    /// bounds and host [`HttpEndpointPolicy`].
    pub fn from_json_bytes_with_policy(
        bytes: &[u8],
        limits: PluginParseLimits,
        policy: HttpEndpointPolicy,
    ) -> Result<Self, PluginError> {
        if bytes.len() > limits.max_bytes {
            return Err(PluginError::ManifestTooLarge {
                actual: bytes.len() as u64,
                max: limits.max_bytes,
            });
        }
        if let Err(err) = validate_json_depth(bytes, limits.max_depth) {
            return match err {
                DocError::NestingTooDeep { max_depth } => {
                    Err(PluginError::NestingTooDeep { max_depth })
                }
                other => Err(PluginError::Doc(other)),
            };
        }
        let text =
            std::str::from_utf8(bytes).map_err(|source| PluginError::InvalidUtf8 { source })?;
        let manifest: Self =
            serde_json::from_str(text).map_err(|source| PluginError::MalformedJson { source })?;
        manifest.validate_with_policy(policy)?;
        Ok(manifest)
    }

    /// Parses and validates an untrusted UTF-8 Media Tool manifest JSON string.
    pub fn from_json_str(input: &str) -> Result<Self, PluginError> {
        Self::from_json_bytes(input.as_bytes())
    }

    /// Returns `true` when [`Self::args_template`] writes structured output to a file via
    /// `{output_prefix}` (e.g., `whisper-cli -of {output_prefix}` writing `<prefix>.json`)
    /// or `{output_path}` rather than stdout.
    pub fn uses_output_file(&self) -> bool {
        match self.effective_backend() {
            MediaToolBackend::Subprocess(cfg) => cfg
                .args_template
                .iter()
                .any(|arg| arg.contains("{output_prefix}") || arg.contains("{output_path}")),
            MediaToolBackend::HttpAsync(_) => false,
        }
    }

    /// Renders direct OS argv values from [`Self::args_template`] with zero shell interpolation.
    ///
    /// Accepts any valid BCP-47/ISO `language` tag (no hardcoded language allowlist) and rejects
    /// path traversal in `audio_path` or `model_path`.
    pub fn render_argv(
        &self,
        audio_path: &Path,
        language: &str,
        model_path: Option<&Path>,
    ) -> Result<Vec<OsString>, PluginError> {
        self.render_argv_with_output(audio_path, language, model_path, None)
    }

    /// Renders direct OS argv values from [`Self::args_template`] with optional temporary output
    /// prefix (`{output_prefix}`, where tools like `whisper-cli -of` append `.json`) or exact
    /// output JSON path (`{output_path}` = `<output_prefix>.json`).
    pub fn render_argv_with_output(
        &self,
        audio_path: &Path,
        language: &str,
        model_path: Option<&Path>,
        output_prefix: Option<&Path>,
    ) -> Result<Vec<OsString>, PluginError> {
        self.validate()?;
        validate_no_traversal(audio_path).map_err(|_| PluginError::PathTraversal {
            path: audio_path.to_path_buf(),
        })?;
        validate_bcp47_language_tag(language)?;
        let language_primary = primary_language_subtag(language);

        let effective_model: Option<PathBuf> = match model_path {
            Some(path) => {
                validate_no_traversal(path).map_err(|_| PluginError::PathTraversal {
                    path: path.to_path_buf(),
                })?;
                Some(path.to_path_buf())
            }
            None => self.default_model_path.as_ref().map(PathBuf::from),
        };

        let validated_output_prefix: Option<PathBuf> = match output_prefix {
            Some(prefix) => {
                validate_no_traversal(prefix).map_err(|_| PluginError::PathTraversal {
                    path: prefix.to_path_buf(),
                })?;
                Some(prefix.to_path_buf())
            }
            None => None,
        };
        let validated_output_json: Option<OsString> = validated_output_prefix.as_ref().map(|p| {
            let mut s = p.as_os_str().to_os_string();
            s.push(".json");
            s
        });

        let effective_args: Vec<String> = match self.effective_backend() {
            MediaToolBackend::Subprocess(cfg) => cfg.args_template,
            MediaToolBackend::HttpAsync(_) => {
                return Err(PluginError::InvalidField {
                    field: "media_tool.backend",
                    reason: "HttpAsync Media Tools cannot render subprocess argv",
                });
            }
        };

        let mut rendered = Vec::with_capacity(effective_args.len());
        for template in &effective_args {
            if template == "{audio_path}" {
                rendered.push(audio_path.as_os_str().to_os_string());
                continue;
            }
            if template == "{language}" {
                rendered.push(OsString::from(language));
                continue;
            }
            if template == "{language_primary}" {
                rendered.push(OsString::from(&language_primary));
                continue;
            }
            if template == "{model_path}" {
                let model = effective_model.as_ref().ok_or(PluginError::InvalidField {
                    field: "model_path",
                    reason: "media tool args_template requires {model_path} but none was configured",
                })?;
                rendered.push(model.as_os_str().to_os_string());
                continue;
            }
            if template == "{output_prefix}" {
                let prefix = validated_output_prefix.as_ref().ok_or(PluginError::InvalidField {
                    field: "output_prefix",
                    reason: "media tool args_template requires {output_prefix} but none was provided",
                })?;
                rendered.push(prefix.as_os_str().to_os_string());
                continue;
            }
            if template == "{output_path}" {
                let out_path = validated_output_json.as_ref().ok_or(PluginError::InvalidField {
                    field: "output_path",
                    reason: "media tool args_template requires {output_path} but none was provided",
                })?;
                rendered.push(out_path.clone());
                continue;
            }

            let mut arg = OsString::new();
            let mut rest = template.as_str();
            while let Some(open_idx) = rest.find('{') {
                if let Some(prefix) = rest.get(..open_idx) {
                    arg.push(prefix);
                }
                let after_open = rest.get(open_idx..).unwrap_or("");
                let Some(close_rel) = after_open.find('}') else {
                    return Err(PluginError::InvalidField {
                        field: "media_tool.args_template",
                        reason: "unclosed placeholder in args_template",
                    });
                };
                let token = after_open.get(..=close_rel).unwrap_or("");
                match token {
                    "{audio_path}" => arg.push(audio_path.as_os_str()),
                    "{language}" => arg.push(language),
                    "{language_primary}" => arg.push(&language_primary),
                    "{model_path}" => {
                        let model = effective_model.as_ref().ok_or(PluginError::InvalidField {
                            field: "model_path",
                            reason: "media tool args_template requires {model_path} but none was configured",
                        })?;
                        arg.push(model.as_os_str());
                    }
                    "{output_prefix}" => {
                        let prefix =
                            validated_output_prefix
                                .as_ref()
                                .ok_or(PluginError::InvalidField {
                                    field: "output_prefix",
                                    reason: "media tool args_template requires {output_prefix} but none was provided",
                                })?;
                        arg.push(prefix.as_os_str());
                    }
                    "{output_path}" => {
                        let out_path =
                            validated_output_json
                                .as_ref()
                                .ok_or(PluginError::InvalidField {
                                    field: "output_path",
                                    reason: "media tool args_template requires {output_path} but none was provided",
                                })?;
                        arg.push(out_path);
                    }
                    _ => {
                        return Err(PluginError::InvalidField {
                            field: "media_tool.args_template",
                            reason: "unsupported placeholder in args_template",
                        });
                    }
                }
                rest = after_open.get(close_rel + 1..).unwrap_or("");
            }
            arg.push(rest);
            rendered.push(arg);
        }

        Ok(rendered)
    }
}

/// Layout parameters used when converting a parsed [`TranscriptDocument`] into caption [`Clip`]s
/// on a `TrackKind::Caption` [`Track`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionLayoutOptions {
    pub track_id: String,
    pub track_name: String,
    pub clip_id_prefix: String,
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub timeline_offset: Ticks,
}

impl CaptionLayoutOptions {
    pub fn validate(&self) -> Result<(), PluginError> {
        let Self {
            track_id,
            track_name,
            clip_id_prefix,
            canvas_width,
            canvas_height,
            timeline_offset,
        } = self;

        validate_identifier(track_id, "caption_layout.track_id")?;
        validate_label(track_name, "caption_layout.track_name")?;
        validate_identifier(clip_id_prefix, "caption_layout.clip_id_prefix")?;
        if *canvas_width == 0
            || *canvas_height == 0
            || *canvas_width > MAX_CANVAS_DIMENSION
            || *canvas_height > MAX_CANVAS_DIMENSION
        {
            return Err(PluginError::InvalidField {
                field: "caption_layout.dimensions",
                reason: "canvas dimensions must be within 1..=MAX_CANVAS_DIMENSION",
            });
        }
        if *timeline_offset < Ticks::ZERO {
            return Err(PluginError::InvalidField {
                field: "caption_layout.timeline_offset",
                reason: "timeline_offset cannot be negative",
            });
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawWhisperPayload {
    Canonical(RawCanonicalWhisperOutput),
    WhisperCpp(RawWhisperCppOutput),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCanonicalWhisperOutput {
    #[serde(default)]
    language: Option<String>,
    words: Vec<RawCanonicalWord>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCanonicalWord {
    text: String,
    #[serde(default)]
    start_ms: Option<i64>,
    #[serde(default)]
    end_ms: Option<i64>,
    #[serde(default)]
    start_ticks: Option<i64>,
    #[serde(default)]
    end_ticks: Option<i64>,
    #[serde(default)]
    confidence_bps: Option<u16>,
}

#[derive(Debug, Deserialize)]
struct RawWhisperCppOutput {
    #[serde(default)]
    result: Option<RawWhisperCppResult>,
    transcription: Vec<RawWhisperCppSegment>,
}

#[derive(Debug, Deserialize)]
struct RawWhisperCppResult {
    #[serde(default)]
    language: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawWhisperCppSegment {
    #[serde(default)]
    offsets: Option<RawWhisperCppOffsets>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    tokens: Vec<RawWhisperCppToken>,
}

#[derive(Debug, Deserialize)]
struct RawWhisperCppToken {
    text: String,
    offsets: RawWhisperCppOffsets,
    #[serde(default)]
    p: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct RawWhisperCppOffsets {
    from: i64,
    to: i64,
}

/// Parses bounded untrusted Whisper JSON stdout into a validated [`TranscriptDocument`] using
/// exact `zonda-time` [`Ticks`] (zero raw floating-point timestamp arithmetic).
///
/// Supports both Zonda's canonical word-timing JSON and `whisper.cpp` `whisper-cli -ojf` JSON.
pub fn parse_whisper_output_bytes(
    bytes: &[u8],
    max_output_bytes: usize,
    fallback_language: &str,
    transcript_id: &str,
    source_media_id: Option<&str>,
) -> Result<TranscriptDocument, PluginError> {
    if max_output_bytes == 0 || max_output_bytes > MAX_MEDIA_TOOL_OUTPUT_BYTES {
        return Err(PluginError::InvalidField {
            field: "max_output_bytes",
            reason: "max_output_bytes must be within 1..=MAX_MEDIA_TOOL_OUTPUT_BYTES",
        });
    }
    if bytes.len() > max_output_bytes {
        return Err(PluginError::OutputTooLarge {
            actual: bytes.len() as u64,
            max: max_output_bytes,
        });
    }
    if let Err(err) = validate_json_depth(bytes, DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH) {
        return match err {
            DocError::NestingTooDeep { max_depth } => Err(PluginError::NestingTooDeep { max_depth }),
            other => Err(PluginError::Doc(other)),
        };
    }

    validate_bcp47_language_tag(fallback_language)?;
    validate_identifier(transcript_id, "transcript.id")?;
    if let Some(media_id) = source_media_id {
        validate_identifier(media_id, "transcript.source_media_id")?;
    }

    let text = std::str::from_utf8(bytes).map_err(|source| PluginError::InvalidUtf8 { source })?;
    let payload: RawWhisperPayload =
        serde_json::from_str(text).map_err(|source| PluginError::MalformedJson { source })?;

    let (language, words) = match payload {
        RawWhisperPayload::Canonical(raw) => {
            let lang = resolve_transcript_language(raw.language.as_deref(), fallback_language);
            validate_bcp47_language_tag(&lang)?;
            if raw.words.len() > MAX_TRANSCRIPT_WORDS {
                return Err(PluginError::InvalidField {
                    field: "whisper.words",
                    reason: "word count exceeds MAX_TRANSCRIPT_WORDS",
                });
            }
            let mut out = Vec::with_capacity(raw.words.len());
            for (idx, word) in raw.words.into_iter().enumerate() {
                let start = match (word.start_ticks, word.start_ms) {
                    (Some(ticks), None) => Ticks::new(ticks),
                    (None, Some(ms)) => {
                        Ticks::from_millis(ms).map_err(|_| PluginError::InvalidField {
                            field: "whisper.words.start_ms",
                            reason: "word start_ms overflowed zonda-time Ticks",
                        })?
                    }
                    _ => {
                        return Err(PluginError::InvalidField {
                            field: "whisper.words.start",
                            reason: "each word must specify exactly one of start_ms or start_ticks",
                        });
                    }
                };
                let end = match (word.end_ticks, word.end_ms) {
                    (Some(ticks), None) => Ticks::new(ticks),
                    (None, Some(ms)) => {
                        Ticks::from_millis(ms).map_err(|_| PluginError::InvalidField {
                            field: "whisper.words.end_ms",
                            reason: "word end_ms overflowed zonda-time Ticks",
                        })?
                    }
                    _ => {
                        return Err(PluginError::InvalidField {
                            field: "whisper.words.end",
                            reason: "each word must specify exactly one of end_ms or end_ticks",
                        });
                    }
                };
                let index = u32::try_from(idx).map_err(|_| PluginError::InvalidField {
                    field: "whisper.words",
                    reason: "word index overflow",
                })?;
                let trimmed = word.text.trim().to_string();
                out.push(TranscriptWord {
                    index,
                    text: trimmed,
                    start,
                    end,
                    confidence_bps: word.confidence_bps,
                });
            }
            (lang, out)
        }
        RawWhisperPayload::WhisperCpp(raw) => {
            let lang = resolve_transcript_language(
                raw.result.as_ref().and_then(|r| r.language.as_deref()),
                fallback_language,
            );
            validate_bcp47_language_tag(&lang)?;

            let out = assemble_whisper_cpp_words(raw.transcription)?;
            (lang, out)
        }
    };

    let doc = TranscriptDocument {
        schema_version: TRANSCRIPT_SCHEMA_VERSION,
        id: transcript_id.to_string(),
        source_media_id: source_media_id.map(str::to_string),
        language,
        words,
    };
    doc.validate()?;
    Ok(doc)
}

/// Emits typed `zonda-proto` [`Command`]s registering `transcript_asset` and inserting a caption
/// [`Track`] with word-timed [`Clip`]s in exact `zonda-time` ticks (never mutating `zonda-doc` directly).
pub fn build_transcript_caption_commands(
    composition_id: &str,
    transcript_asset: &TranscriptAsset,
    transcript_doc: &TranscriptDocument,
    options: &CaptionLayoutOptions,
) -> Result<Vec<Command>, PluginError> {
    validate_identifier(composition_id, "composition_id")?;
    transcript_asset.validate_structure()?;
    transcript_doc.validate()?;
    options.validate()?;

    if transcript_asset.id != transcript_doc.id {
        return Err(PluginError::InvalidField {
            field: "transcript.id",
            reason: "transcript_asset.id must match transcript_doc.id",
        });
    }
    if transcript_asset.language != transcript_doc.language {
        return Err(PluginError::InvalidField {
            field: "transcript.language",
            reason: "transcript_asset.language must match transcript_doc.language",
        });
    }

    let caption_transform = Transform2D {
        x: (options.canvas_width as f32) * 0.5,
        y: (options.canvas_height as f32) * 0.85,
        scale_x: 1.0,
        scale_y: 1.0,
        rotation_deg: 0.0,
    };

    let mut clips = Vec::with_capacity(transcript_doc.words.len());
    for word in &transcript_doc.words {
        let timeline_in = options
            .timeline_offset
            .checked_add(word.start)
            .map_err(|_| PluginError::InvalidField {
                field: "caption_layout.timeline_offset",
                reason: "caption clip timeline_in overflowed zonda-time Ticks",
            })?;
        let duration = word
            .end
            .checked_sub(word.start)
            .map_err(|_| PluginError::InvalidField {
                field: "transcript.words",
                reason: "caption clip duration overflowed zonda-time Ticks",
            })?;
        clips.push(Clip {
            id: format!("{}-{}", options.clip_id_prefix, word.index),
            name: word.text.clone(),
            media_id: transcript_asset.id.clone(),
            timeline_in,
            duration,
            source_in: word.start,
            playback_rate: Rational::ONE,
            opacity: 1.0,
            transform: caption_transform,
        });
    }

    let track = Track {
        id: options.track_id.clone(),
        name: options.track_name.clone(),
        kind: TrackKind::Caption,
        visible: true,
        clips,
    };

    let register_cmd = Command::RegisterTranscript {
        transcript: transcript_asset.clone(),
    };
    let add_track_cmd = Command::AddTrack {
        composition_id: composition_id.to_string(),
        track,
        index: None,
    };
    register_cmd.validate()?;
    add_track_cmd.validate()?;

    Ok(vec![register_cmd, add_track_cmd])
}

/// Builds a validated atomic `zonda-proto` [`Transaction`] registering `transcript_asset` and
/// inserting word-timed caption [`Clip`]s onto a caption [`Track`].
pub fn build_transcript_caption_transaction(
    composition_id: &str,
    transcript_asset: &TranscriptAsset,
    transcript_doc: &TranscriptDocument,
    options: &CaptionLayoutOptions,
) -> Result<Transaction, PluginError> {
    let commands =
        build_transcript_caption_commands(composition_id, transcript_asset, transcript_doc, options)?;
    let label = format!(
        "Transcribe ({}) {}",
        transcript_doc.language, transcript_asset.id
    );
    let tx = Transaction::new(label, commands)?;
    Ok(tx)
}

/// Locates the deterministic `zonda-mock-whisper` binary built alongside `zonda-plugin` tests/CI.
pub fn find_mock_whisper_binary() -> Result<PathBuf, PluginError> {
    if let Ok(explicit) = env::var("ZONDA_MOCK_WHISPER_BIN")
        && !explicit.trim().is_empty()
    {
        let path = PathBuf::from(&explicit);
        validate_no_traversal(&path).map_err(|_| PluginError::PathTraversal { path: path.clone() })?;
        if path.is_file() {
            return Ok(path);
        }
    }

    let bin_name = if cfg!(windows) {
        "zonda-mock-whisper.exe"
    } else {
        "zonda-mock-whisper"
    };

    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let direct = dir.join(bin_name);
        if direct.is_file() {
            return Ok(direct);
        }
        if let Some(parent) = dir.parent() {
            let parent_bin = parent.join(bin_name);
            if parent_bin.is_file() {
                return Ok(parent_bin);
            }
        }
    }

    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    Err(PluginError::MockBinaryNotFound)
}

fn prob_to_bps(p: f64) -> Option<u16> {
    if !p.is_finite() || !(0.0..=1.0).contains(&p) {
        return None;
    }
    let scaled = (p * 10_000.0).round();
    if !(0.0..=10_000.0).contains(&scaled) {
        return None;
    }
    Some(scaled as u16)
}

struct PendingWhisperWord {
    text: String,
    start: Ticks,
    end: Ticks,
    confidence_bps: Option<u16>,
}

fn primary_language_subtag(tag: &str) -> String {
    tag.split('-').next().unwrap_or(tag).to_ascii_lowercase()
}

fn resolve_transcript_language(reported: Option<&str>, requested: &str) -> String {
    let Some(reported_trimmed) = reported.map(str::trim).filter(|s| !s.is_empty()) else {
        return requested.to_string();
    };
    // When a tool (e.g., `whisper-cli -l es`) echoes only the primary subtag for a more specific
    // requested BCP-47 tag (`es-419`, `fr-CA`, `zh-Hant-TW`), preserve the full requested tag.
    if !reported_trimmed.contains('-')
        && requested.contains('-')
        && reported_trimmed.eq_ignore_ascii_case(&primary_language_subtag(requested))
    {
        return requested.to_string();
    }
    reported_trimmed.to_string()
}

fn merge_confidence(a: Option<u16>, b: Option<u16>) -> Option<u16> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

fn is_whisper_control_token(trimmed: &str) -> bool {
    trimmed.is_empty() || (trimmed.starts_with('[') && trimmed.ends_with(']'))
}

fn is_punctuation_only(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| !c.is_alphanumeric())
}

fn fold_zero_duration_into_prev(prev: &mut PendingWhisperWord, zero: PendingWhisperWord) {
    let punct_only = is_punctuation_only(&zero.text);
    let sep_len = usize::from(!punct_only);
    if prev
        .text
        .len()
        .saturating_add(sep_len)
        .saturating_add(zero.text.len())
        <= MAX_TRANSCRIPT_WORD_BYTES
    {
        if !punct_only {
            prev.text.push(' ');
        }
        prev.text.push_str(&zero.text);
        prev.confidence_bps = merge_confidence(prev.confidence_bps, zero.confidence_bps);
    }
}

fn prepend_leading_zero_durations(
    leading: &mut Vec<PendingWhisperWord>,
    target: &mut PendingWhisperWord,
) {
    if leading.is_empty() {
        return;
    }
    let mut combined = String::new();
    let mut conf = target.confidence_bps;
    for item in leading.drain(..) {
        if !combined.is_empty() {
            combined.push(' ');
        }
        combined.push_str(&item.text);
        conf = merge_confidence(conf, item.confidence_bps);
    }
    if !combined.is_empty() {
        combined.push(' ');
    }
    combined.push_str(&target.text);
    if combined.len() <= MAX_TRANSCRIPT_WORD_BYTES {
        target.text = combined;
        target.confidence_bps = conf;
    }
}

fn assemble_whisper_cpp_words(
    segments: Vec<RawWhisperCppSegment>,
) -> Result<Vec<TranscriptWord>, PluginError> {
    let mut assembled: Vec<PendingWhisperWord> = Vec::new();

    for segment in segments {
        if !segment.tokens.is_empty() {
            // Phase 1: merge BPE subword continuation tokens (no leading whitespace) into whole words.
            let mut seg_words: Vec<PendingWhisperWord> = Vec::new();
            let mut force_new_word = true;

            for token in segment.tokens {
                if !token.text.is_empty() && token.text.trim().is_empty() {
                    force_new_word = true;
                    continue;
                }
                let trimmed = token.text.trim();
                if is_whisper_control_token(trimmed) {
                    continue;
                }

                let start = Ticks::from_millis(token.offsets.from).map_err(|_| {
                    PluginError::InvalidField {
                        field: "whisper.tokens.offsets.from",
                        reason: "token offset overflowed zonda-time Ticks",
                    }
                })?;
                let raw_end = Ticks::from_millis(token.offsets.to).map_err(|_| {
                    PluginError::InvalidField {
                        field: "whisper.tokens.offsets.to",
                        reason: "token offset overflowed zonda-time Ticks",
                    }
                })?;
                if start < Ticks::ZERO || raw_end < Ticks::ZERO {
                    return Err(PluginError::InvalidField {
                        field: "whisper.tokens.offsets",
                        reason: "token offsets cannot be negative",
                    });
                }
                let end = raw_end.max(start);
                let token_bps = token.p.and_then(prob_to_bps);

                let starts_with_ws = token.text.starts_with(char::is_whitespace);
                let ends_with_ws = token.text.ends_with(char::is_whitespace);
                let starts_new_word = force_new_word || starts_with_ws || seg_words.is_empty();

                if !starts_new_word
                    && let Some(prev) = seg_words.last_mut()
                    && prev.text.len().saturating_add(trimmed.len()) <= MAX_TRANSCRIPT_WORD_BYTES
                {
                    prev.text.push_str(trimmed);
                    prev.end = prev.end.max(end);
                    prev.confidence_bps = merge_confidence(prev.confidence_bps, token_bps);
                } else {
                    if assembled.len().saturating_add(seg_words.len()) >= MAX_TRANSCRIPT_WORDS {
                        return Err(PluginError::InvalidField {
                            field: "whisper.transcription",
                            reason: "word count exceeds MAX_TRANSCRIPT_WORDS",
                        });
                    }
                    seg_words.push(PendingWhisperWord {
                        text: trimmed.to_string(),
                        start,
                        end,
                        confidence_bps: token_bps,
                    });
                }
                force_new_word = ends_with_ws;
            }

            // Phase 2: fold or drop zero-duration words (`end <= start`) and maintain monotonicity.
            let mut seg_emitted: Vec<PendingWhisperWord> = Vec::new();
            let mut pending_leading: Vec<PendingWhisperWord> = Vec::new();

            for mut word in seg_words {
                let min_start = seg_emitted
                    .last()
                    .or_else(|| assembled.last())
                    .map_or(Ticks::ZERO, |w| w.end);
                let clamped_start = word.start.max(min_start);
                if word.end > clamped_start {
                    word.start = clamped_start;
                    prepend_leading_zero_durations(&mut pending_leading, &mut word);
                    seg_emitted.push(word);
                } else if let Some(prev) = seg_emitted.last_mut() {
                    fold_zero_duration_into_prev(prev, word);
                } else {
                    pending_leading.push(word);
                }
            }

            if seg_emitted.is_empty() && !pending_leading.is_empty() {
                let mut recovered = false;
                if let Some(offsets) = segment.offsets {
                    let seg_start = Ticks::from_millis(offsets.from).map_err(|_| {
                        PluginError::InvalidField {
                            field: "whisper.transcription.offsets.from",
                            reason: "segment offset overflowed zonda-time Ticks",
                        }
                    })?;
                    let seg_end = Ticks::from_millis(offsets.to).map_err(|_| {
                        PluginError::InvalidField {
                            field: "whisper.transcription.offsets.to",
                            reason: "segment offset overflowed zonda-time Ticks",
                        }
                    })?;
                    let min_start = assembled.last().map_or(Ticks::ZERO, |w| w.end);
                    let clamped_start = seg_start.max(min_start);
                    if seg_start >= Ticks::ZERO && seg_end > clamped_start {
                        let mut joined = String::new();
                        let mut conf = None;
                        for item in &pending_leading {
                            if !joined.is_empty() {
                                joined.push(' ');
                            }
                            joined.push_str(&item.text);
                            conf = merge_confidence(conf, item.confidence_bps);
                        }
                        if !joined.is_empty() && joined.len() <= MAX_TRANSCRIPT_WORD_BYTES {
                            seg_emitted.push(PendingWhisperWord {
                                text: joined,
                                start: clamped_start,
                                end: seg_end,
                                confidence_bps: conf,
                            });
                            recovered = true;
                        }
                    }
                }
                if !recovered && let Some(prev) = assembled.last_mut() {
                    for item in pending_leading {
                        fold_zero_duration_into_prev(prev, item);
                    }
                }
            }

            if assembled.len().saturating_add(seg_emitted.len()) > MAX_TRANSCRIPT_WORDS {
                return Err(PluginError::InvalidField {
                    field: "whisper.transcription",
                    reason: "word count exceeds MAX_TRANSCRIPT_WORDS",
                });
            }
            assembled.extend(seg_emitted);
        } else if let (Some(seg_text), Some(offsets)) = (segment.text, segment.offsets) {
            let trimmed = seg_text.trim();
            if is_whisper_control_token(trimmed) {
                continue;
            }
            let start = Ticks::from_millis(offsets.from).map_err(|_| PluginError::InvalidField {
                field: "whisper.transcription.offsets.from",
                reason: "segment offset overflowed zonda-time Ticks",
            })?;
            let end = Ticks::from_millis(offsets.to).map_err(|_| PluginError::InvalidField {
                field: "whisper.transcription.offsets.to",
                reason: "segment offset overflowed zonda-time Ticks",
            })?;
            if start < Ticks::ZERO || end < Ticks::ZERO {
                return Err(PluginError::InvalidField {
                    field: "whisper.transcription.offsets",
                    reason: "segment offsets cannot be negative",
                });
            }
            let min_start = assembled.last().map_or(Ticks::ZERO, |w| w.end);
            let clamped_start = start.max(min_start);
            if end <= clamped_start {
                continue;
            }
            if assembled.len() >= MAX_TRANSCRIPT_WORDS {
                return Err(PluginError::InvalidField {
                    field: "whisper.transcription",
                    reason: "segment count exceeds MAX_TRANSCRIPT_WORDS",
                });
            }
            assembled.push(PendingWhisperWord {
                text: trimmed.to_string(),
                start: clamped_start,
                end,
                confidence_bps: None,
            });
        }
    }

    let mut out = Vec::with_capacity(assembled.len());
    for (idx, word) in assembled.into_iter().enumerate() {
        let index = u32::try_from(idx).map_err(|_| PluginError::InvalidField {
            field: "whisper.transcription",
            reason: "word index overflow",
        })?;
        out.push(TranscriptWord {
            index,
            text: word.text,
            start: word.start,
            end: word.end,
            confidence_bps: word.confidence_bps,
        });
    }
    Ok(out)
}

pub(crate) fn validate_tool_binary(binary: &str) -> Result<(), PluginError> {
    if binary.trim().is_empty() {
        return Err(PluginError::InvalidField {
            field: "media_tool.binary",
            reason: "binary cannot be empty or whitespace",
        });
    }
    if binary.contains('\0') || binary.chars().any(char::is_control) {
        return Err(PluginError::InvalidField {
            field: "media_tool.binary",
            reason: "binary cannot contain NUL or control characters",
        });
    }
    let path = Path::new(binary);
    validate_no_traversal(path).map_err(|_| PluginError::PathTraversal {
        path: path.to_path_buf(),
    })?;

    const SHELL_META: &[char] = &[';', '|', '&', '$', '`', '<', '>', '(', ')', '\'', '"'];
    if binary.chars().any(|c| SHELL_META.contains(&c)) {
        return Err(PluginError::InvalidField {
            field: "media_tool.binary",
            reason: "binary path cannot contain shell metacharacters",
        });
    }
    if !path.is_absolute() && binary.chars().any(char::is_whitespace) {
        return Err(PluginError::InvalidField {
            field: "media_tool.binary",
            reason: "relative binary name cannot contain whitespace (pass arguments in args_template)",
        });
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(PluginError::InvalidField {
            field: "media_tool.binary",
            reason: "binary must resolve to a valid UTF-8 executable name",
        })?;
    let lower_name = file_name.to_ascii_lowercase();
    if FORBIDDEN_SHELL_BINARIES.contains(&lower_name.as_str()) {
        return Err(PluginError::InvalidField {
            field: "media_tool.binary",
            reason: "shell interpreters are forbidden as Media Tool executables (ADR-0003)",
        });
    }

    Ok(())
}

fn validate_model_path_str(path_str: &str, field: &'static str) -> Result<(), PluginError> {
    if path_str.trim().is_empty() {
        return Err(PluginError::InvalidField {
            field,
            reason: "model path cannot be empty or whitespace",
        });
    }
    if path_str.contains('\0') || path_str.chars().any(char::is_control) {
        return Err(PluginError::InvalidField {
            field,
            reason: "model path cannot contain NUL or control characters",
        });
    }
    let path = Path::new(path_str);
    validate_no_traversal(path).map_err(|_| PluginError::PathTraversal {
        path: path.to_path_buf(),
    })?;
    Ok(())
}

fn validate_args_template(args_template: &[String]) -> Result<(), PluginError> {
    if args_template.is_empty() || args_template.len() > MAX_MEDIA_TOOL_ARGS {
        return Err(PluginError::InvalidField {
            field: "media_tool.args_template",
            reason: "args_template must contain between 1 and 64 arguments",
        });
    }

    let mut references_audio = false;
    let mut references_output_prefix = false;
    let mut references_output_path = false;
    for arg in args_template {
        if arg.len() > MAX_MEDIA_TOOL_ARG_BYTES {
            return Err(PluginError::InvalidField {
                field: "media_tool.args_template",
                reason: "args_template entry exceeds maximum byte length",
            });
        }
        if arg.contains('\0') {
            return Err(PluginError::InvalidField {
                field: "media_tool.args_template",
                reason: "args_template entry cannot contain NUL bytes",
            });
        }

        let mut rest = arg.as_str();
        while let Some(open_idx) = rest.find('{') {
            let after_open = rest.get(open_idx..).unwrap_or("");
            let Some(close_rel) = after_open.find('}') else {
                return Err(PluginError::InvalidField {
                    field: "media_tool.args_template",
                    reason: "unclosed placeholder in args_template",
                });
            };
            let token = after_open.get(..=close_rel).unwrap_or("");
            match token {
                "{audio_path}" => references_audio = true,
                "{output_prefix}" => references_output_prefix = true,
                "{output_path}" => references_output_path = true,
                "{language}" | "{language_primary}" | "{model_path}" => {}
                _ => {
                    return Err(PluginError::InvalidField {
                        field: "media_tool.args_template",
                        reason: "unsupported placeholder in args_template (allowed: {audio_path}, {language}, {language_primary}, {model_path}, {output_prefix}, {output_path})",
                    });
                }
            }
            rest = after_open.get(close_rel + 1..).unwrap_or("");
        }
        if rest.contains('}') {
            return Err(PluginError::InvalidField {
                field: "media_tool.args_template",
                reason: "unmatched closing brace in args_template",
            });
        }
    }

    if !references_audio {
        return Err(PluginError::InvalidField {
            field: "media_tool.args_template",
            reason: "args_template must reference {audio_path} at least once",
        });
    }
    if references_output_prefix && references_output_path {
        return Err(PluginError::InvalidField {
            field: "media_tool.args_template",
            reason: "args_template cannot combine both {output_prefix} and {output_path}",
        });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_synth_rejects_legacy_flat_manifest_without_explicit_backend() {
        let flat_audio_synth = MediaToolManifest {
            schema_version: crate::PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "user.tts.legacy-flat".to_string(),
            name: "Flat AudioSynth".to_string(),
            version: "1.0.0".to_string(),
            description: None,
            kind: MediaToolKind::AudioSynth,
            binary: "piper-tts".to_string(),
            args_template: vec!["{audio_path}".to_string(), "{output_path}".to_string()],
            output_format: MediaToolOutputFormat::BinaryArtifact,
            timeout_ms: 10_000,
            max_output_bytes: 1024 * 1024,
            default_model_path: None,
            backend: None,
        };
        let err = flat_audio_synth
            .validate()
            .expect_err("flat AudioSynth manifest with backend: None must be rejected");
        assert!(matches!(
            err,
            PluginError::InvalidField {
                field: "media_tool.backend",
                ..
            }
        ));

        // Legacy flat Transcribe manifests continue to validate cleanly.
        let flat_transcribe = MediaToolManifest {
            schema_version: crate::PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: "user.whisper.legacy-flat".to_string(),
            name: "Flat Whisper".to_string(),
            version: "1.0.0".to_string(),
            description: None,
            kind: MediaToolKind::Transcribe,
            binary: "whisper-cli".to_string(),
            args_template: vec!["-f".to_string(), "{audio_path}".to_string()],
            output_format: MediaToolOutputFormat::WhisperJson,
            timeout_ms: 10_000,
            max_output_bytes: 1024 * 1024,
            default_model_path: None,
            backend: None,
        };
        flat_transcribe
            .validate()
            .expect("legacy flat Transcribe manifest must remain valid");
    }
}
