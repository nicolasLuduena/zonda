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
mod image_io;
mod offscreen;
mod renderer;

pub use error::RenderError;
pub use image_io::{
    ParityMetrics, RgbaImageBuffer, compare_rgba_images, decode_png_bytes, encode_png_bytes,
};
pub use offscreen::OffscreenGpu;
pub use renderer::{DeviceKey, SceneRenderer, ViewportDrawParams, clamp_scissor};
