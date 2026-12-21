#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

pub mod brand_presets;
pub mod canvas_transform;
pub mod chat;
mod chat_view;
pub mod copy_doc_editor;
pub mod daemon;
pub mod deliverables;
mod deliverables_view;
pub mod export;
pub mod external_mcp;
mod external_mcp_view;
pub mod i18n;
pub mod image_gen;
pub mod inpaint_mask;
pub mod inspector_view;
pub mod kit;
pub mod layers;
mod layers_view;
pub mod layout;
pub mod media;
mod media_view;
pub mod palette;
mod palette_view;
pub mod playback;
pub mod providers;
pub mod safe_zones;
pub mod shell;
pub mod skills;
mod skills_view;
pub mod theme;
pub mod time_travel;
pub(crate) mod time_travel_view;
pub mod timeline;
pub mod timeline_cache;
pub mod transcript;
mod transcript_view;
pub mod turn_diff;
pub mod updater;
pub(crate) mod updater_identity;
pub mod video_gen;
pub mod viewport;
