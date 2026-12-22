#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

mod error;
mod fonts;
mod image_io;
mod offscreen;
mod pdf;
mod renderer;
mod text;
mod wgsl_runtime;

pub use error::RenderError;
pub use fonts::{MAX_PROJECT_FONT_BYTES, MAX_PROJECT_FONTS, ProjectFonts};
pub use image_io::{
    DEFAULT_JPG_QUALITY, ParityMetrics, RgbaImageBuffer, compare_rgba_images, decode_image_bytes,
    decode_png_bytes, encode_jpg_bytes, encode_png_bytes, encode_webp_bytes,
    validate_raster_image_bytes, validate_rgba_png_file,
};
pub use offscreen::{ExportReport, OffscreenGpu};
pub use pdf::{PdfInspection, PdfPageInfo, encode_pdf_bytes, inspect_pdf_bytes};
pub use renderer::{
    DeviceKey, GuideOverlayConfig, GuideRect, SceneRenderer, ViewportDrawParams, Yuv420pPlaneData,
    YuvColorRange, YuvColorSpace, clamp_scissor, shape_wgsl_source, validate_shape_wgsl,
    yuv_layer_cache_key,
};
pub use text::{
    MAX_TEXT_GLYPHS, MAX_TEXT_LINES, MAX_TEXT_TEXTURE_DIMENSION, TextLayoutMetrics,
    measure_caption, measure_caption_layout_bounds, measure_text,
    measure_text_layout_bounds,
};
pub use wgsl_runtime::validate_runtime_wgsl;
