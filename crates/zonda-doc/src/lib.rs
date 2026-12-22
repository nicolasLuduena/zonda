#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

#[cfg(verus_only)]
mod verus_specs;

mod assets;
mod audio;
mod bounds;
mod caption;
mod copy_doc;
mod document;
mod error;
mod eval;
mod font;
mod media;
mod paths;
mod project;
mod shader;
mod shape;
mod source_bounds;
mod transcript;
mod variables;

pub use assets::{
    ImportedFile, checked_import, copy_into_assets, ensure_assets_dir, import_image_copy,
    import_image_file, place_in_assets, requested_asset_name,
};
pub use audio::{
    AudioClip, AudioTrack, MAX_AUDIO_CLIPS_PER_TRACK, MAX_AUDIO_GAIN, MAX_AUDIO_TRACKS,
};
pub use bounds::{
    DEFAULT_MAX_JSON_BYTES, DEFAULT_MAX_JSON_DEPTH, ParseLimits, read_bounded_file,
    validate_json_depth, validate_json_value_depth,
};
pub use caption::{
    AppliedCaptionStyleRef, AppliedCaptionStylesExt, CAPTION_STYLE_EXT_NAMESPACE,
    CAPTION_STYLE_EXT_SCHEMA_VERSION, CaptionAnimationMode, CaptionEasing, CaptionOutlineStyle,
    CaptionPillScope, CaptionPillStyle, CaptionScaleCurve, CaptionShadowStyle, CaptionStyle,
    CaptionTrackStyle, CaptionWordState, DEFAULT_CAPTION_MAX_GAP_TICKS, EvaluatedCaptionLayer,
    EvaluatedCaptionWord, MAX_CAPTION_CLIP_OVERRIDES_PER_TRACK, MAX_CAPTION_OUTLINE_WIDTH_PX,
    MAX_CAPTION_PILL_PADDING_PX, MAX_CAPTION_PILL_RADIUS_PX, MAX_CAPTION_SCALE,
    MAX_CAPTION_SHADOW_BLUR_PX, MAX_CAPTION_SHADOW_OFFSET_PX, MAX_CAPTION_TRACK_STYLES,
    MAX_CAPTION_WORDS_PER_LINE, MIN_CAPTION_SCALE, MIN_CAPTION_WORDS_PER_LINE,
    progress_bps_from_ticks, progress_f32_from_ticks, read_caption_styles_ext,
    write_caption_styles_ext,
};
pub use copy_doc::{
    CopyDoc, DOCS_DIR_NAME, MAX_COPY_DOC_BYTES, MAX_COPY_DOC_PATH_BYTES,
    MAX_COPY_DOCS_PER_DELIVERABLE, MAX_COPY_DOCS_PER_PROJECT, read_copy_doc, read_copy_docs,
    remove_copy_doc, remove_copy_doc_file, resolve_copy_doc_path, sync_copy_docs_to_disk,
    validate_copy_doc_content, validate_copy_doc_path, validate_copy_doc_rel_path,
    validate_copy_doc_sync_targets, write_copy_doc_atomic,
};
pub use document::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Layer, LayerKind,
    MAX_CANVAS_DIMENSION, MAX_FONT_FAMILY_BYTES, MAX_FONT_SIZE, MAX_FONT_WEIGHT, MAX_STATIC_PAGES,
    MAX_TEXT_LANGUAGE_TAG_BYTES, MAX_TEXT_LAYER_BYTES, MIN_FONT_SIZE, MIN_FONT_WEIGHT, MediaKind,
    MediaStorage, Page, SmartMedia, TextAlignment, TextStyle, Timeline, Track, TrackKind,
    Transform2D, validate_bcp47_language_tag, validate_identifier, validate_label,
};
pub use error::DocError;
pub use eval::{
    EvaluatedAudioLayer, EvaluatedAudioPlan, EvaluatedAudioSpan, EvaluatedFrame,
    EvaluatedImageLayer, EvaluatedLayer, EvaluatedScene, EvaluatedTextLayer, EvaluatedVideoLayer,
    eval, eval_audio_plan, eval_deliverable, eval_deliverable_at, eval_deliverable_pages,
    eval_static_composition, eval_static_composition_pages,
};
pub use font::{
    FontFallback, FontProbe, FontUsage, ImportedFont, LOADED_FONT_TABLES, MAX_FONT_FILE_BYTES,
    TextMeasurement, font_family_name, is_font_candidate, probe_font_file, read_font_file,
};
pub use media::{
    ASSETS_DIR_NAME, EXPORTS_DIR_NAME, MAX_COPY_IMPORT_BYTES, MissingMedia, MissingMediaReason,
    ensure_project_export_parent_dirs, format_export_page_rel_path, inspect_missing_media,
    open_regular_file, probe_image_file, resolve_export_path_in_dir, resolve_project_asset_path,
    resolve_project_export_path, resolve_smart_media_path, sha256_bytes, sha256_file,
    validate_asset_file_name, validate_path_reference,
};
pub use paths::{validate_no_traversal, validate_project_name, verify_existing_child_within_root};
pub use project::{
    INTERNALS_DIR_NAME, NewProject, PROJECT_FILE_NAME, Project, SCHEMA_VERSION,
    create_project_in_dir, create_project_in_root, init_project_in_dir, init_project_in_root,
    load_project_dir, load_project_dir_with_diagnostics, load_project_dir_with_limits,
    load_project_dir_with_limits_and_diagnostics, save_project_dir, write_atomic,
};
pub use shader::{
    AppliedShaderEffectsExt, ClipTransitionBinding, EvaluatedFilteredLayer, EvaluatedShaderPass,
    EvaluatedTransitionInput, EvaluatedTransitionLayer, EvaluatedVisualSource, MAX_FILTER_TARGETS,
    MAX_FILTERS_PER_TARGET, MAX_SHADER_ASSETS, MAX_SHADER_PARAMS, MAX_TRANSITIONS_PER_COMPOSITION,
    MAX_WGSL_AST_CONSTANTS, MAX_WGSL_AST_EXPRESSIONS, MAX_WGSL_AST_FUNCTIONS,
    MAX_WGSL_AST_GLOBALS, MAX_WGSL_AST_STATEMENTS, MAX_WGSL_AST_TYPES, MAX_WGSL_NESTING_DEPTH,
    MAX_WGSL_SHADER_BYTES, MAX_WGSL_SHADER_LINES, PLUGINS_SHADER_ROOT_NAME,
    SHADER_EFFECT_UNIFORM_BYTES, SHADER_EFFECTS_EXT_NAMESPACE, SHADER_EFFECTS_EXT_SCHEMA_VERSION,
    SHADER_FILTER_ENTRY_POINT, SHADER_TRANSITION_ENTRY_POINT, ShaderAsset, ShaderFilterBinding,
    ShaderKind, ShaderParamSpec, ShaderParamValue, ShaderSource, read_bounded_wgsl_file,
    read_shader_effects_ext, resolve_project_shader_path, validate_relative_shader_path,
    validate_wgsl_text_bounds, write_shader_effects_ext,
};
pub use shape::{
    EvaluatedShapeLayer, GradientStop, MAX_GRADIENT_STOPS, MAX_SHAPE_DIMENSION,
    MAX_SHAPE_STROKE_WIDTH, MAX_TIMED_SHAPES_PER_COMPOSITION, ShapeFill, ShapeGeometry, ShapeLayer,
    ShapeStroke, TimedShapeLayer,
};
pub use source_bounds::{ClipSourceKind, source_interval_fits};
pub use transcript::{
    MAX_TRANSCRIPT_BYTES, MAX_TRANSCRIPT_WORD_BYTES, MAX_TRANSCRIPT_WORDS,
    TRANSCRIPT_SCHEMA_VERSION, TRANSCRIPTS_DIR_NAME, TranscriptAsset, TranscriptDocument,
    TranscriptWord, load_transcript_asset, load_transcript_asset_with_limits,
    save_transcript_asset, validate_relative_transcript_asset_path,
};
pub use variables::{
    LayerProperty, LayerVariableBinding, MAX_EXT_ENTRIES, MAX_EXT_NAMESPACE_BYTES,
    MAX_VARIABLE_BINDINGS, MAX_VARIABLE_ID_BYTES, MAX_VARIABLE_STRING_BYTES, MAX_VARIABLES,
    Variable, VariableId, VariableType, VariableValue, validate_ext_map, validate_ext_namespace,
};
