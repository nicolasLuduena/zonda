#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

mod bounds;
mod document;
mod error;
mod eval;
mod media;
mod paths;
mod project;

pub use bounds::{
    DEFAULT_MAX_JSON_BYTES, DEFAULT_MAX_JSON_DEPTH, ParseLimits, read_bounded_file,
    validate_json_depth,
};
pub use document::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Layer, LayerKind,
    MAX_CANVAS_DIMENSION, MediaKind, MediaStorage, Page, SmartMedia, Transform2D,
};
pub use error::DocError;
pub use eval::{EvaluatedImageLayer, EvaluatedScene, eval_deliverable, eval_static_composition};
pub use media::{
    ASSETS_DIR_NAME, EXPORTS_DIR_NAME, MAX_COPY_IMPORT_BYTES, import_image_copy,
    resolve_project_asset_path, resolve_project_export_path, sha256_bytes, sha256_file,
};
pub use paths::{validate_no_traversal, validate_project_name, verify_existing_child_within_root};
pub use project::{
    INTERNALS_DIR_NAME, PROJECT_FILE_NAME, Project, SCHEMA_VERSION, init_project_in_dir,
    init_project_in_root, load_project_dir, load_project_dir_with_limits, save_project_dir,
    write_atomic,
};
