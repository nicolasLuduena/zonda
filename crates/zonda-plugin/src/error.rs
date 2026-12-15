use std::path::PathBuf;

/// Structured errors returned by `zonda-plugin` manifest parsing, discovery, and preset command builders.
#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    #[error("plugin manifest exceeds maximum size ({actual} bytes > {max} bytes)")]
    ManifestTooLarge { actual: u64, max: usize },

    #[error("plugin manifest JSON nesting depth exceeds maximum allowed depth of {max_depth}")]
    NestingTooDeep { max_depth: usize },

    #[error("unsupported plugin manifest schema_version {found} (expected {expected})")]
    UnsupportedSchemaVersion { found: u32, expected: u32 },

    #[error("invalid plugin field `{field}`: {reason}")]
    InvalidField {
        field: &'static str,
        reason: &'static str,
    },

    #[error("platform preset `{preset_id}` not found")]
    PresetNotFound { preset_id: String },

    #[error("brand kit `{brand_kit_id}` not found")]
    BrandKitNotFound { brand_kit_id: String },

    #[error("variable `{variable_id}` has type `{actual}` but brand kit requires `{expected}`")]
    VariableTypeMismatch {
        variable_id: String,
        expected: zonda_doc::VariableType,
        actual: zonda_doc::VariableType,
    },

    #[error("media tool `{tool_id}` not found")]
    ToolNotFound { tool_id: String },

    #[error("social copy guide `{platform_id}` not found")]
    CopyGuideNotFound { platform_id: String },

    #[error("social copy template `{template_id}` not found")]
    CopyTemplateNotFound { template_id: String },

    #[error("caption style preset `{preset_id}` not found")]
    CaptionStyleNotFound { preset_id: String },

    #[error("shader effect `{shader_id}` not found")]
    ShaderNotFound { shader_id: String },

    #[error("WGSL shader exceeds maximum size ({actual} bytes > {max} bytes)")]
    ShaderTooLarge { actual: u64, max: usize },

    #[error("WGSL shader failed validation: {reason}")]
    InvalidShader { reason: String },

    #[error("media tool output exceeds maximum size ({actual} bytes > {max} bytes)")]
    OutputTooLarge { actual: u64, max: usize },

    #[error("skill markdown exceeds maximum size ({actual} bytes > {max} bytes)")]
    SkillTooLarge { actual: u64, max: usize },

    #[error("skill `{skill_id}` not found")]
    SkillNotFound { skill_id: String },

    #[error("malformed skill markdown: {reason}")]
    MalformedSkill { reason: String },

    #[error("could not locate zonda-mock-whisper binary (set ZONDA_MOCK_WHISPER_BIN or build zonda-plugin)")]
    MockBinaryNotFound,

    #[error("path traversal or symlink escape rejected: {}", path.display())]
    PathTraversal { path: PathBuf },

    #[error("invalid UTF-8 in plugin manifest: {source}")]
    InvalidUtf8 { source: std::str::Utf8Error },

    #[error("malformed plugin manifest JSON: {source}")]
    MalformedJson { source: serde_json::Error },

    #[error(transparent)]
    Doc(#[from] zonda_doc::DocError),

    #[error(transparent)]
    Proto(#[from] zonda_proto::ProtoError),

    #[error("I/O error at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}
