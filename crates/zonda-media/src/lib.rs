#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

mod decode;
mod error;
mod handoff;
mod import;

pub use decode::{AsyncVideoDecoder, VideoProbe, WakeupCallback, decode_frame_at, probe_video};
pub use error::MediaError;
pub use handoff::{ColorRange, ColorSpace, FrameHandoff, HandoffStats, VideoFrame};
pub use import::{ImportOptions, smart_media_import};
