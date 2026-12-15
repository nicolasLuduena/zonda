use std::path::PathBuf;

use zonda_doc::DocError;

/// Structured errors returned by `zonda-render`.
#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error(transparent)]
    Doc(#[from] DocError),

    #[error("no compatible wgpu adapter available for offscreen rendering")]
    NoAdapter,

    #[error("failed to create wgpu device: {message}")]
    RequestDevice { message: String },

    #[error("renderer has no initialized GPU device; call ensure_device first")]
    DeviceNotInitialized,

    #[error("invalid render dimensions {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },

    #[error("invalid pixel buffer length: expected {expected} bytes, got {actual}")]
    InvalidBufferLength { expected: usize, actual: usize },

    #[error("image dimensions mismatch: {left:?} vs {right:?}")]
    ImageDimensionMismatch { left: (u32, u32), right: (u32, u32) },

    #[error("missing uploaded GPU texture for media `{media_id}`")]
    MissingUploadedTexture { media_id: String },

    #[error("missing prepared GPU text texture for layer `{layer_id}`")]
    MissingPreparedText { layer_id: String },

    #[error("invalid text layer: {reason}")]
    InvalidTextLayer { reason: String },

    #[error("text layer exceeded layout or rasterization limits: {reason}")]
    TextLayoutExceededLimits { reason: String },

    #[error("runtime WGSL shader exceeds maximum allowed size ({actual} bytes > {max} bytes)")]
    ShaderTooLarge { actual: u64, max: usize },

    #[error("runtime WGSL shader syntax or semantic validation failed: {message}")]
    InvalidShaderSyntax { message: String },

    #[error("runtime WGSL shader exceeded AST complexity limits: {reason}")]
    ShaderComplexityExceeded { reason: String },

    #[error("runtime WGSL shader violated entry-point or bind-group contract: {reason}")]
    ShaderContractMismatch { reason: String },

    #[error("runtime WGSL shader SHA-256 mismatch (expected `{expected}`, got `{actual}`)")]
    ShaderHashMismatch { expected: String, actual: String },

    #[error("runtime WGSL shader GPU compilation failed: {reason}")]
    ShaderCompile { reason: String },

    #[error("missing prepared runtime shader effect for `{key}`")]
    MissingPreparedShaderEffect { key: String },

    #[error("unsupported offscreen readback texture format: {format:?}")]
    UnsupportedTargetFormat { format: wgpu::TextureFormat },

    #[error("failed to map GPU readback buffer")]
    BufferMapFailed,

    #[error("failed to decode image: {message}")]
    ImageDecode { message: String },

    #[error("failed to encode export output: {message}")]
    ImageEncode { message: String },

    #[error("I/O error at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}
