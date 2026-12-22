use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune::tok::motion;
use rune::{
    App, AppSpec, Color, CopyError, Cursor, Cx, Drag, El, Key, KeyEvent, Live, LiveText, Phase, Pixels,
    QuitCleanup, QuitReason, QuitResponse, ScrollPos, ScrollSource, ScrollSpec, Spring, SurfaceFit, TextEdit, TextStyle, Tx,
    Waker, col, effect, el, icon, row, text, text_input,
};
use rune_update::machine::View as UpdaterView;
use rune_update::service::{QuitDecision, QuitRequester, UpdaterService};
use zonda_doc::{EvaluatedScene, Page, ShapeFill, TextStyle as DocTextStyle, Transform2D};
use zonda_proto::{ShapeStrokeUpdate, TranscriptCutMode, TurnSnapshotLink};
use zonda_render::GuideOverlayConfig;
use zonda_time::Ticks;

use crate::brand_presets::{
    BrandPresetsCatalog, BrandPresetsViewModel, resolve_active_composition_id,
    view_brand_presets_panel_with_overlays,
};
use crate::canvas_transform::{
    CanvasManipulationState, CanvasViewportTransform, DEFAULT_HANDLE_HIT_RADIUS, DragCommitOutcome,
    DragMode, SELECTION_BOUNDS_KEY, SELECTION_HANDLE_SIZE, SELECTION_READOUT_KEY, ScaleHandle,
    StaticTextMeasurements, TextSafeMarginStatus, ViewportEffectSiteMetrics,
    apply_preview_transform_to_scene, compute_layer_bounds,
    compute_selected_layer_overlay_with_size,
    compute_text_safe_margin_overlays_from_measurements, hit_test_scale_handle,
    layer_natural_size_for_page, measure_page_text_layers, text_overflow_badge_key,
    text_safe_margin_frame_key,
};
use crate::chat::{
    BoundedPreviewCache, ChatAgentProfile, ChatAgentStatus, ChatAttachmentBlockKind,
    ChatAttachmentRecord, ChatAttachmentSourceKind, ChatListing, ChatPaneState, ChatPreviewKey,
    ChatPreviewWorker, ChatThread, ChatTurnStatus, ProjectAttachableAsset, StagedChatAttachment,
};
use crate::chat_view::{
    ChatComposerUiState, ChatHost, view_acp_chat_body, view_acp_chat_composer,
    view_global_permission_banner,
};
use crate::copy_doc_editor::{
    CopyDocEditorState, CopyDocMetricsCache, SocialCopyCatalog, build_copy_doc_audio_synth_request,
    is_copy_doc_save_shortcut, resolve_active_deliverable_id, view_copy_doc_editor_pane,
    view_recoverable_drafts,
};
use crate::daemon::{
    BridgeActionErrorKind, BridgeCommand, BridgeEvent, ChatAttachmentInput,
    CommandRegistryResponse, DaemonBridge, DaemonPaths, NO_ACTIVE_PROJECT_ERR_KEY, ReadOnlyMirror,
    RegistryEntry, SnapshotFrameKey, SnapshotRenderTarget, WorkspaceContextPayload,
};
use crate::deliverables::{
    DeliverableActionError, DeliverableCompositionKind, DeliverableListItem,
    DeliverablesPanelState, build_create_deliverable_transaction,
    build_rename_deliverable_transaction, localize_deliverable_action_error,
    resolve_active_deliverable_item,
};
use crate::deliverables_view::{view_active_deliverable_badge, view_deliverables_sidebar_panel};
use crate::export::{
    ExportDrawerCallbacks, ExportDrawerState, ExportDrawerViewModel, ExportProfile, RevealStatus,
    display_export_path, reveal_export_path_in_os, validate_reveal_export_path,
    view_export_drawer_with_overlays, view_export_trigger_button,
};
use crate::external_mcp::{
    ExternalMcpDrawerState, ExternalMcpServerEntry, ExternalMcpTransport, ExternalMcpTransportKind,
};
use crate::external_mcp_view::{is_external_mcp_shortcut, view_external_mcp_drawer};
use crate::i18n::{FluentArgs, I18nCatalog};
use crate::inpaint_mask::{
    InpaintMaskOverlayError, InpaintMaskOverlayState, KeptInpaintMasks,
    append_inpaint_mask_overlay_children,
};
use crate::inspector_view::{
    build_inspector_clip_opacity_tx, build_inspector_layer_opacity_tx,
    build_inspector_matte_segment_request, build_inspector_shape_corner_radius_tx,
    build_inspector_shape_fill_tx, build_inspector_shape_stroke_tx,
    build_inspector_text_font_size_tx,
    build_inspector_transform_tx, view_inspector_pane,
};
use crate::layers::{
    LayerReorderDirection, LayerTreeActionError, LayersPanelState, QuickShapePreset,
    build_insert_shape_layer_transaction, build_insert_timed_shape_transaction,
    build_reorder_layer_transaction, build_toggle_layer_lock_transaction,
    build_toggle_layer_visibility_transaction, localize_layer_tree_action_error,
};
use crate::layers_view::view_layers_sidebar_panel;
use crate::layout::{
    ChatPaneTab, DEFAULT_WINDOW_WIDTH, PaneSlot, ResourceSection, SplitterHandle, WorkspaceLayout,
    WorkspaceMode,
};
use crate::image_gen::{ImageGenDrawerState, view_image_gen_drawer_with_overlays};
use crate::media::{SmartMediaPanelState, media_kind_label_key, validate_media_input_path};
use crate::media_view::view_smart_media_sidebar_panel;
use crate::palette::{
    PALETTE_CMD_REMOVE_BACKGROUND_ID, PaletteAction, PaletteMatch, PaletteState,
    build_palette_items_for_workspace, format_shortcut_display,
};
use crate::palette_view::{PaletteHost, view_command_palette_overlay};
use crate::playback::{
    ActiveVideoViewportSnapshot, VideoPlaybackController, ViewRebuildCounter, WakeupSlot,
    format_frame_rate, format_timecode, seconds_to_ticks,
};
use crate::providers::{
    MediaJobsState, ProvidersDrawerState, view_media_jobs_top_indicator,
    view_providers_drawer_with_overlays,
};
use crate::video_gen::{VideoGenDrawerState, view_video_gen_drawer_with_overlays};
use crate::safe_zones::{
    ResolvedSafeZonePreset, build_guide_overlay_config, resolve_composition_safe_zones,
    view_safe_zone_indicator, view_safe_zone_toggle_button_with_overlays,
};
use crate::skills::{
    SkillToggleScope, SkillsPanelState, localize_skill_error_reason, validate_skill_id,
};
use crate::skills_view::view_skills_sidebar_panel;
use crate::theme::{DirectionCTheme, doc_color_to_rune};
use crate::time_travel::{
    TIME_TRAVEL_LABEL_INPUT_KEY, TimeTravelState, checkpoint_label_error_key,
    localize_client_error_reason, snapshot_id_error_key,
};
use crate::time_travel_view::{is_time_travel_shortcut, view_time_travel_drawer};
use crate::timeline::{
    SelectedTimelineClip, TimelineLaneKind, build_move_clip_transaction,
    build_ripple_delete_clip_transaction, build_split_clip_transaction, build_timeline_snapshot,
    build_trim_clip_in_transaction, build_trim_clip_out_transaction, compute_edit_availability,
    resolve_nudge_move_target, resolve_selected_clip, resolve_trim_in_target,
    resolve_trim_out_target,
};
use crate::timeline_cache::{
    CompositionCachePlan, TimelineCacheContentKey, TimelineCacheWorker,
    collect_composition_cache_plan,
};
use crate::transcript::{
    ActiveTranscriptView, TranscriptPanelState, build_transcript_cut_transaction,
    localize_transcript_action_error, resolve_active_transcript_view,
};
use crate::transcript_view::{TranscriptHost, view_transcript_panel};
use crate::turn_diff::{
    CompareViewMode, DEFAULT_SPLIT_POSITION, TurnCompareState, TurnUndoGuard,
    VIEWPORT_COMPARE_BAR_KEY, VIEWPORT_COMPARE_DIVIDER_KEY, VIEWPORT_COMPARE_EXIT_BTN_KEY,
    VIEWPORT_COMPARE_MODE_LABEL_KEY, VIEWPORT_COMPARE_OVERLAY_KEY,
    VIEWPORT_COMPARE_TOGGLE_BTN_KEY, check_turn_undo_guard, compute_compare_overlay_layout,
    localize_turn_undo_guard,
};
use crate::updater::start_updater_service;
use crate::viewport::{
    ActiveStaticCanvas, CANVAS_VIEWPORT_SLOT, MAX_VIEWPORT_ZOOM, MIN_VIEWPORT_ZOOM,
    ViewportCompositor, ViewportHost, build_add_page_transaction, build_reorder_page_transaction,
    evaluate_active_static_canvas,
    resolve_active_static_composition,
};

const WINDOW_W: f32 = DEFAULT_WINDOW_WIDTH;
const WINDOW_H: f32 = 720.0;
const MIN_WINDOW_W: f32 = 860.0;
const MIN_WINDOW_H: f32 = 560.0;
const TOP_BAR_H: f32 = 44.0;
const SLIDE_STRIP_H: f32 = 104.0;
const VIDEO_TIMELINE_DOCK_H: f32 = 248.0;
const TIMELINE_LABEL_W: f32 = 88.0;
const TIMELINE_LANE_GAP: f32 = 8.0;
const TIMELINE_LANE_H: f32 = 26.0;
const PLAYHEAD_NEEDLE_W: f32 = 3.0;
const KEYBOARD_SPLITTER_STEP: f32 = 16.0;
const PALETTE_INPUT_KEY: &str = "command-palette-input";
const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest a scripted headless run waits for an agent check: the daemon allows the agent ten
/// seconds for each of the two handshake steps.
const AGENT_CHECK_TIMEOUT: Duration = Duration::from_secs(25);
/// How long a headless run waits for an agent install; the daemon gives npm ten minutes.
const AGENT_INSTALL_TIMEOUT: Duration = Duration::from_secs(630);
const HEADLESS_ACTION_TIMEOUT: Duration = Duration::from_secs(3);
const DISCARD_REPEAT_GUARD: Duration = Duration::from_millis(500);
const HEADLESS_CACHE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_IN_MEMORY_TIMELINE_PIXELS: usize = 256;
const MAX_IN_MEMORY_CHAT_PREVIEW_PIXELS: usize = 64;
const MAX_FAILED_CHAT_PREVIEWS: usize = 256;

/// Custom application launch options parsed from `rune::extra_args()`.
#[derive(Clone, Debug, Default)]
pub struct LaunchConfig {
    pub runtime_dir: Option<PathBuf>,
    pub config_dir: Option<PathBuf>,
    pub projects_dir: Option<PathBuf>,
    pub locale: Option<String>,
    pub project: Option<PathBuf>,
    pub new_project_name: Option<String>,
    pub open_folder_path: Option<PathBuf>,
    pub layout: Option<WorkspaceMode>,
    pub deliverable: Option<String>,
    pub composition: Option<String>,
    pub page: Option<String>,
    pub autoplay: bool,
    pub start_time_secs: Option<f64>,
    pub chat_profile: Option<ChatAgentProfile>,
    pub chat_thread: Option<String>,
    pub chat_prompt: Option<String>,
    /// Check the selected agent in a headless run too. Off by default there, so snapshots do
    /// not depend on which agents the machine has installed.
    pub check_agents: bool,
    pub media_import_path: Option<PathBuf>,
    pub media_relink_path: Option<PathBuf>,
    pub open_external_mcp: bool,
}

impl LaunchConfig {
    pub fn from_extra_args(args: &[String]) -> Self {
        let mut cfg = Self::default();
        let mut i = 0;
        while let Some(arg) = args.get(i) {
            match arg.as_str() {
                "--" => {
                    i += 1;
                    continue;
                }
                "--runtime-dir" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.runtime_dir = Some(PathBuf::from(val));
                        i += 2;
                        continue;
                    }
                }
                "--config-dir" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.config_dir = Some(PathBuf::from(val));
                        i += 2;
                        continue;
                    }
                }
                "--projects-dir" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.projects_dir = Some(PathBuf::from(val));
                        i += 2;
                        continue;
                    }
                }
                "--locale" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.locale = Some(val.clone());
                        i += 2;
                        continue;
                    }
                }
                "--project" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.project = Some(PathBuf::from(val));
                        i += 2;
                        continue;
                    }
                }
                "--new-project-name" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.new_project_name = Some(val.clone());
                        i += 2;
                        continue;
                    }
                }
                "--open-folder-path" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.open_folder_path = Some(PathBuf::from(val));
                        i += 2;
                        continue;
                    }
                }
                "--layout" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.layout = WorkspaceMode::from_cli_arg(val);
                        i += 2;
                        continue;
                    }
                }
                "--deliverable" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.deliverable = Some(val.clone());
                        i += 2;
                        continue;
                    }
                }
                "--composition" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.composition = Some(val.clone());
                        i += 2;
                        continue;
                    }
                }
                "--page" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.page = Some(val.clone());
                        i += 2;
                        continue;
                    }
                }
                "--autoplay" => {
                    cfg.autoplay = true;
                    i += 1;
                    continue;
                }
                "--check-agents" => {
                    cfg.check_agents = true;
                    i += 1;
                    continue;
                }
                "--start-time" => {
                    if let Some(val) = args.get(i + 1) {
                        if let Ok(secs) = val.parse::<f64>()
                            && secs.is_finite()
                            && secs >= 0.0
                        {
                            cfg.start_time_secs = Some(secs);
                        }
                        i += 2;
                        continue;
                    }
                }
                "--chat-profile" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.chat_profile = ChatAgentProfile::from_cli_arg(val);
                        i += 2;
                        continue;
                    }
                }
                "--chat-thread" => {
                    if let Some(val) = args.get(i + 1) {
                        if !val.trim().is_empty() {
                            cfg.chat_thread = Some(val.clone());
                        }
                        i += 2;
                        continue;
                    }
                }
                "--chat-prompt" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.chat_prompt = Some(val.clone());
                        i += 2;
                        continue;
                    }
                }
                "--media-import-path" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.media_import_path = Some(PathBuf::from(val));
                        i += 2;
                        continue;
                    }
                }
                "--media-relink-path" => {
                    if let Some(val) = args.get(i + 1) {
                        cfg.media_relink_path = Some(PathBuf::from(val));
                        i += 2;
                        continue;
                    }
                }
                "--open-external-mcp" => {
                    cfg.open_external_mcp = true;
                    i += 1;
                    continue;
                }
                _ => {}
            }
            i += 1;
        }
        cfg
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DaemonStatus {
    Connecting,
    Connected { pid: u32, port: u16 },
    Disconnected(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingSaveNotice {
    path: String,
    expected_content: String,
}

/// A request of the Copy Doc editor. It stays pending until its own answer arrives, because other
/// requests and other clients' edits update the mirror in the meantime.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CopyDocRequest {
    History,
    Save,
    Create {
        deliverable_id: String,
        copy_doc_id: String,
    },
    Template {
        deliverable_id: String,
        /// `None` when the template makes a new doc.
        copy_doc_id: Option<String>,
        template_name: String,
    },
}

impl CopyDocRequest {
    /// `(deliverable_id, copy_doc_id)` of each doc this request made or filled, given the mirror
    /// before and after its answer.
    fn written_docs(
        &self,
        before: Option<&ReadOnlyMirror>,
        after: &ReadOnlyMirror,
    ) -> Vec<(String, String)> {
        let (deliverable_id, requested) = match self {
            Self::History | Self::Save => return Vec::new(),
            Self::Create {
                deliverable_id,
                copy_doc_id,
            } => return vec![(deliverable_id.clone(), copy_doc_id.clone())],
            Self::Template {
                deliverable_id,
                copy_doc_id,
                template_name: _,
            } => (deliverable_id, copy_doc_id.as_ref()),
        };
        let docs = |mirror: &ReadOnlyMirror| -> Vec<String> {
            mirror
                .project()
                .deliverables
                .get(deliverable_id)
                .map(|d| d.copy_docs.iter().map(|doc| doc.id.clone()).collect())
                .unwrap_or_default()
        };
        let old = before.map(docs).unwrap_or_default();
        docs(after)
            .into_iter()
            .filter(|id| requested == Some(id) || !old.contains(id))
            .map(|id| (deliverable_id.clone(), id))
            .collect()
    }
}

/// The last message about an edit that was refused because its Project was no longer open.
struct RefusedEditNotice {
    project_dir: PathBuf,
    message: String,
    /// The message says where the refused work is kept: a Copy Doc draft or an inpaint mask.
    work_is_kept: bool,
    /// The view rebuild count when it was set. The user has not seen it while this is unchanged.
    view_rebuilds: u64,
}

pub(crate) struct ShellState {
    pub(crate) catalog: I18nCatalog,
    pub(crate) theme: DirectionCTheme,
    pub(crate) kit: rune_kit_core::Kit,
    bridge: DaemonBridge,
    projects_dir: Option<PathBuf>,
    status: DaemonStatus,
    ws_live: bool,
    recent_projects: Vec<RegistryEntry>,
    pub(crate) active_mirror: Option<ReadOnlyMirror>,
    command_registry: Option<CommandRegistryResponse>,
    plugins_catalog: Option<BrandPresetsCatalog>,
    pub(crate) social_copy_catalog: Option<SocialCopyCatalog>,
    pub(crate) copy_doc_editor: CopyDocEditorState,
    pub(crate) copy_doc_edit: TextEdit,
    pub(crate) copy_doc_edit_pending_sync: bool,
    pub(crate) copy_doc_metrics_cache: RefCell<CopyDocMetricsCache>,
    pending_select_copy_doc_id: Option<String>,
    pending_copy_notice: Option<PendingSaveNotice>,
    /// Requests the daemon has not answered yet, oldest first.
    copy_doc_requests: Vec<(u64, CopyDocRequest)>,
    /// Shared by everything sent with `send_tracked`, so a reply has one owner.
    next_tracked_request_id: u64,
    last_draft_discard: Option<Instant>,
    next_audio_synth_request_id: u64,
    pub(crate) pending_audio_synth: Option<(u64, PathBuf)>,
    switcher_expanded: bool,
    new_project_input: TextEdit,
    open_folder_input: TextEdit,
    pub(crate) deliverables_panel: DeliverablesPanelState,
    pub(crate) deliverables_create_input: TextEdit,
    pub(crate) deliverables_rename_input: TextEdit,
    pub(crate) layers_panel: LayersPanelState,
    pub(crate) smart_media_panel: SmartMediaPanelState,
    pub(crate) media_import_input: TextEdit,
    pub(crate) media_relink_input: TextEdit,
    media_requests_in_flight: usize,
    media_pending_import_path: Option<String>,
    media_pending_relink_path: Option<String>,
    default_media_import_path: Option<PathBuf>,
    default_media_relink_path: Option<PathBuf>,
    pub(crate) skills_panel: SkillsPanelState,
    palette: PaletteState,
    palette_input: TextEdit,
    pub(crate) time_travel: TimeTravelState,
    pub(crate) time_travel_label_input: TextEdit,
    pub(crate) turn_compare: TurnCompareState,
    turn_compare_before_pixels: Option<(SnapshotFrameKey, Pixels)>,
    turn_compare_after_pixels: Option<(SnapshotFrameKey, Pixels)>,
    video_viewport_rect: Option<[f32; 4]>,
    export_drawer: ExportDrawerState,
    export_starts_pending: usize,
    pub(crate) external_mcp: ExternalMcpDrawerState,
    pub(crate) external_mcp_name_input: TextEdit,
    pub(crate) external_mcp_endpoint_input: TextEdit,
    pub(crate) external_mcp_args_input: TextEdit,
    pub(crate) external_mcp_secret_key_input: TextEdit,
    pub(crate) external_mcp_secret_value_input: TextEdit,
    pub(crate) providers_drawer: ProvidersDrawerState,
    pub(crate) providers_key_edit: TextEdit,
    pub(crate) providers_value_edit: TextEdit,
    pub(crate) image_gen_drawer: ImageGenDrawerState,
    pub(crate) media_tools_pending_projects: VecDeque<Option<PathBuf>>,
    pub(crate) image_gen_prompt_edit: TextEdit,
    pub(crate) image_gen_negative_edit: TextEdit,
    pub(crate) video_gen_drawer: VideoGenDrawerState,
    pub(crate) video_gen_prompt_edit: TextEdit,
    pub(crate) video_gen_aspect_edit: TextEdit,
    pub(crate) video_gen_duration_edit: TextEdit,
    pub(crate) video_gen_seed_edit: TextEdit,
    pub(crate) video_gen_ref_image_edit: TextEdit,
    pub(crate) video_gen_end_frame_edit: TextEdit,
    pub(crate) video_gen_track_edit: TextEdit,
    pub(crate) media_jobs: MediaJobsState,
    pub(crate) inpaint_mask: InpaintMaskOverlayState,
    pub(crate) inpaint_prompt_edit: TextEdit,
    kept_inpaint_masks: KeptInpaintMasks,
    matte_start_in_flight: bool,
    next_untitled_index: u32,
    error_banner: Option<String>,
    refused_edit_notice: Option<RefusedEditNotice>,
    /// The time of the `poll` that found a switch to another Project and left it for the next one.
    held_switch_at: Option<f64>,
    pub(crate) headless: bool,
    pub(crate) layout: WorkspaceLayout,
    dragging_splitter: Option<SplitterHandle>,
    pub(crate) selected_composition_id: Option<String>,
    pub(crate) selected_page_id: Option<String>,
    pending_select_page_id: Option<String>,
    active_static_canvas: Option<ActiveStaticCanvas>,
    base_static_scene: Option<EvaluatedScene>,
    static_viewport_rect: Option<[f32; 4]>,
    canvas_zoom: f32,
    canvas_pan: [f32; 2],
    viewport_site_metrics: Arc<Mutex<Option<ViewportEffectSiteMetrics>>>,
    canvas_manipulation: CanvasManipulationState,
    pending_layer_preview: Option<(String, String, String, Transform2D)>,
    view_rebuilds: ViewRebuildCounter,
    glyph_warmup_done: bool,
    video_wakeup: WakeupSlot,
    video_playback: Option<VideoPlaybackController>,
    autoplay: bool,
    initial_start_time_secs: Option<f64>,
    playhead_track_width: f32,
    live_timecode: LiveText,
    live_frame_badge: LiveText,
    live_transport_status: LiveText,
    live_video_telemetry: LiveText,
    live_playhead_progress: Live<f32>,
    live_playhead_offset: Live<[f32; 2]>,
    pub(crate) selected_timeline_clip: Option<SelectedTimelineClip>,
    pending_select_clip: Option<(String, String)>,
    cache_wakeup: WakeupSlot,
    timeline_cache_worker: TimelineCacheWorker,
    pending_timeline_cache_jobs: Vec<crate::timeline_cache::TimelineCacheJob>,
    pending_canvas_refresh: bool,
    timeline_clip_keys: HashMap<String, TimelineCacheContentKey>,
    timeline_pixel_cache: HashMap<TimelineCacheContentKey, Pixels>,
    timeline_cache_in_flight: HashSet<TimelineCacheContentKey>,
    safe_zones_enabled: bool,
    active_safe_zone_preset: Option<ResolvedSafeZonePreset>,
    chat: ChatPaneState,
    chat_input: TextEdit,
    chat_composer_ui: ChatComposerUiState,
    chat_bootstrapped: bool,
    chat_agent_checks_enabled: bool,
    chat_mock_config_check_pending: bool,
    chat_submit_pending: bool,
    /// The turn the chat pane follows, from when it is first seen running until another tab or
    /// thread is on screen. It outlasts the turn, so that a last message arriving together with
    /// the turn's end still comes into view.
    chat_followed_turn: Option<FollowedTurn>,
    /// A prompt was accepted since the last poll, so its turn comes into view even if it has
    /// already ended.
    chat_turn_just_sent: bool,
    /// Whether the person has scrolled the chat away from its end since its followed turn came
    /// into view.
    chat_scrolled_by_hand: Rc<Cell<bool>>,
    chat_pending_prompt: Option<String>,
    /// The thread that is being read again and has not arrived yet.
    chat_refresh_pending: Option<String>,
    chat_pending_attachments: Vec<StagedChatAttachment>,
    chat_preview_wakeup: WakeupSlot,
    chat_preview_worker: ChatPreviewWorker,
    chat_preview_cache: BoundedPreviewCache<Pixels>,
    transcript_panel: TranscriptPanelState,
    transcript_find_open: bool,
    transcript_find_input: TextEdit,
    transcript_find_active_match: Option<usize>,
    next_transcript_cut_request_id: u64,
    pending_transcript_cut: Option<(u64, PathBuf)>,
    transcript_undo_pending: bool,
    updater: Option<UpdaterService>,
    updater_runtime_dir: Option<PathBuf>,
    updater_config_dir: Option<PathBuf>,
    updater_quit_requester: Arc<Mutex<Option<QuitRequester>>>,
    video_hud_cache: VideoHudCache,
    restore_in_flight: bool,
}

#[derive(Default)]
struct VideoHudCache {
    locale: String,
    playhead: Option<Ticks>,
    frame_idx: Option<u64>,
    playing: Option<bool>,
    fps: Option<(u32, u32)>,
}

impl ViewportHost for ShellState {
    fn active_static_canvas(&self) -> Option<&ActiveStaticCanvas> {
        self.active_static_canvas.as_ref()
    }

    fn active_video_viewport(&self) -> Option<ActiveVideoViewportSnapshot> {
        self.video_playback
            .as_ref()
            .map(VideoPlaybackController::viewport_snapshot)
    }

    fn active_guide_overlay(&self) -> Option<GuideOverlayConfig> {
        if !self.safe_zones_enabled {
            return None;
        }
        build_guide_overlay_config(true, self.active_safe_zone_preset.as_ref())
    }

    fn viewport_zoom(&self) -> f32 {
        self.canvas_zoom
    }

    fn viewport_pan(&self) -> [f32; 2] {
        self.canvas_pan
    }

    fn viewport_site_metrics_slot(&self) -> Option<Arc<Mutex<Option<ViewportEffectSiteMetrics>>>> {
        Some(Arc::clone(&self.viewport_site_metrics))
    }

    fn has_pending_deferred_work(&self) -> bool {
        self.pending_canvas_refresh
            || !self.pending_timeline_cache_jobs.is_empty()
            || self
                .video_playback
                .as_ref()
                .is_some_and(VideoPlaybackController::has_deferred_open)
    }
}

fn resolve_active_static_page<'a>(
    mirror: Option<&'a ReadOnlyMirror>,
    active: Option<&'a ActiveStaticCanvas>,
    selected_deliverable_id: Option<&str>,
) -> Option<(&'a zonda_doc::Project, &'a ActiveStaticCanvas, &'a Page)> {
    let mirror = mirror?;
    let active = active?;
    let (_, _, pages) = resolve_active_static_composition(
        mirror.project(),
        selected_deliverable_id,
        Some(active.composition_id.as_str()),
    )?;
    let page = pages.get(active.page_index)?;
    Some((mirror.project(), active, page))
}

impl ShellState {
    fn new(config: LaunchConfig, headless: bool) -> Self {
        let mut catalog = I18nCatalog::bundled().unwrap_or_else(|_| {
            // Bundled en/es `.ftl` files are statically embedded and verified by unit tests;
            // fall back to a minimal empty en catalog only if corrupted.
            I18nCatalog::from_sources([("en", "app-brand-name = Zonda\n")])
                .unwrap_or_else(|_| std::process::abort())
        });

        if let Some(tag) = config.locale.as_deref() {
            let _ = catalog.set_locale(tag);
        }

        let bootstrap_timeout = if headless {
            BOOTSTRAP_TIMEOUT
        } else {
            Duration::ZERO
        };

        let updater_runtime_dir = config.runtime_dir.clone();
        let updater_config_dir = config.config_dir.clone();
        let (bridge, projects_dir, initial_event) = match DaemonPaths::resolve(
            config.runtime_dir.clone(),
            config.config_dir.clone(),
            config.projects_dir.clone(),
        ) {
            Ok(paths) => {
                let pdir = paths.projects_dir.clone();
                let (b, ev) = DaemonBridge::start(paths, config.project.clone(), bootstrap_timeout);
                (b, Some(pdir), ev)
            }
            Err(err) => (
                DaemonBridge::disconnected(),
                None,
                Some(BridgeEvent::Disconnected {
                    reason: err.to_string(),
                }),
            ),
        };

        let mut new_project_input = TextEdit::default();
        if let Some(name) = config.new_project_name {
            new_project_input.text = name;
        }
        let mut open_folder_input = TextEdit::default();
        if let Some(folder) = config.open_folder_path {
            open_folder_input.text = folder.to_string_lossy().into_owned();
        }

        let mut layout = WorkspaceLayout::new(WINDOW_W);
        if let Some(initial_mode) = config.layout {
            layout.set_mode(initial_mode);
        }
        if let Some(deliv) = config.deliverable {
            layout.selection_mut().selected_deliverable_id = Some(deliv);
        }

        let cache_wakeup = WakeupSlot::new();
        let timeline_cache_worker = TimelineCacheWorker::start(cache_wakeup.decoder_callback());
        let chat_preview_wakeup = WakeupSlot::new();
        let chat_preview_worker =
            ChatPreviewWorker::start(chat_preview_wakeup.decoder_callback());

        let mut chat =
            ChatPaneState::new(config.chat_profile.unwrap_or(ChatAgentProfile::ClaudeCode));
        chat.set_preferred_thread_id(config.chat_thread);
        let mut chat_input = TextEdit::default();
        if let Some(prompt) = config.chat_prompt {
            chat_input.text = prompt;
        }

        let theme = DirectionCTheme::default();
        let kit = crate::kit::zonda_kit(&theme);

        let mut state = Self {
            catalog,
            theme,
            kit,
            bridge,
            projects_dir,
            status: DaemonStatus::Connecting,
            ws_live: false,
            recent_projects: Vec::new(),
            active_mirror: None,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            copy_doc_editor: CopyDocEditorState::new(),
            copy_doc_edit: TextEdit::default(),
            copy_doc_edit_pending_sync: false,
            copy_doc_metrics_cache: RefCell::new(CopyDocMetricsCache::default()),
            pending_select_copy_doc_id: None,
            pending_copy_notice: None,
            copy_doc_requests: Vec::new(),
            next_tracked_request_id: 0,
            last_draft_discard: None,
            next_audio_synth_request_id: 1,
            pending_audio_synth: None,
            switcher_expanded: true,
            new_project_input,
            open_folder_input,
            deliverables_panel: DeliverablesPanelState::new(),
            deliverables_create_input: TextEdit::default(),
            deliverables_rename_input: TextEdit::default(),
            layers_panel: LayersPanelState::new(),
            smart_media_panel: SmartMediaPanelState::new(),
            media_import_input: TextEdit::default(),
            media_relink_input: TextEdit::default(),
            media_requests_in_flight: 0,
            media_pending_import_path: None,
            media_pending_relink_path: None,
            default_media_import_path: config.media_import_path,
            default_media_relink_path: config.media_relink_path,
            skills_panel: SkillsPanelState::new(),
            palette: PaletteState::new(),
            palette_input: TextEdit::default(),
            time_travel: TimeTravelState::new(),
            time_travel_label_input: TextEdit::default(),
            turn_compare: TurnCompareState::new(),
            turn_compare_before_pixels: None,
            turn_compare_after_pixels: None,
            video_viewport_rect: None,
            export_drawer: ExportDrawerState::new(),
            export_starts_pending: 0,
            external_mcp: ExternalMcpDrawerState::new(),
            external_mcp_name_input: TextEdit::default(),
            external_mcp_endpoint_input: TextEdit::default(),
            external_mcp_args_input: TextEdit::default(),
            external_mcp_secret_key_input: TextEdit::default(),
            external_mcp_secret_value_input: TextEdit::default().secure(),
            providers_drawer: ProvidersDrawerState::new(),
            providers_key_edit: TextEdit::default(),
            providers_value_edit: TextEdit::default().secure(),
            image_gen_drawer: ImageGenDrawerState::new(),
            media_tools_pending_projects: VecDeque::new(),
            image_gen_prompt_edit: TextEdit::default(),
            image_gen_negative_edit: TextEdit::default(),
            video_gen_drawer: VideoGenDrawerState::new(),
            video_gen_prompt_edit: TextEdit::default(),
            video_gen_aspect_edit: TextEdit::default(),
            video_gen_duration_edit: TextEdit::default(),
            video_gen_seed_edit: TextEdit::default(),
            video_gen_ref_image_edit: TextEdit::default(),
            video_gen_end_frame_edit: TextEdit::default(),
            video_gen_track_edit: TextEdit::default(),
            media_jobs: MediaJobsState::new(),
            inpaint_mask: InpaintMaskOverlayState::new(),
            inpaint_prompt_edit: TextEdit::default(),
            kept_inpaint_masks: KeptInpaintMasks::default(),
            matte_start_in_flight: false,
            next_untitled_index: 1,
            error_banner: None,
            refused_edit_notice: None,
            held_switch_at: None,
            headless,
            layout,
            dragging_splitter: None,
            selected_composition_id: config.composition,
            selected_page_id: config.page,
            pending_select_page_id: None,
            active_static_canvas: None,
            base_static_scene: None,
            static_viewport_rect: None,
            canvas_zoom: 1.0,
            canvas_pan: [0.0, 0.0],
            viewport_site_metrics: Arc::new(Mutex::new(None)),
            canvas_manipulation: CanvasManipulationState::new(),
            pending_layer_preview: None,
            view_rebuilds: ViewRebuildCounter::new(),
            glyph_warmup_done: false,
            video_wakeup: WakeupSlot::new(),
            video_playback: None,
            autoplay: config.autoplay,
            initial_start_time_secs: config.start_time_secs,
            playhead_track_width: 320.0,
            live_timecode: LiveText::new(format_timecode(Ticks::ZERO)),
            live_frame_badge: LiveText::new(String::new()),
            live_transport_status: LiveText::new(String::new()),
            live_video_telemetry: LiveText::new(String::new()),
            live_playhead_progress: Live::new(0.0),
            live_playhead_offset: Live::new([0.0, 0.0]),
            selected_timeline_clip: None,
            pending_select_clip: None,
            cache_wakeup,
            timeline_cache_worker,
            pending_timeline_cache_jobs: Vec::new(),
            pending_canvas_refresh: false,
            timeline_clip_keys: HashMap::new(),
            timeline_pixel_cache: HashMap::new(),
            timeline_cache_in_flight: HashSet::new(),
            safe_zones_enabled: false,
            active_safe_zone_preset: None,
            chat,
            chat_input,
            chat_composer_ui: ChatComposerUiState::default(),
            chat_bootstrapped: false,
            chat_agent_checks_enabled: !headless || config.check_agents,
            chat_mock_config_check_pending: false,
            chat_submit_pending: false,
            chat_followed_turn: None,
            chat_turn_just_sent: false,
            chat_scrolled_by_hand: Rc::default(),
            chat_pending_prompt: None,
            chat_refresh_pending: None,
            chat_pending_attachments: Vec::new(),
            chat_preview_wakeup,
            chat_preview_worker,
            chat_preview_cache: BoundedPreviewCache::new(
                MAX_IN_MEMORY_CHAT_PREVIEW_PIXELS,
                MAX_FAILED_CHAT_PREVIEWS,
            ),
            transcript_panel: TranscriptPanelState::new(),
            transcript_find_open: false,
            transcript_find_input: TextEdit::default(),
            transcript_find_active_match: None,
            next_transcript_cut_request_id: 1,
            pending_transcript_cut: None,
            transcript_undo_pending: false,
            updater: None,
            updater_runtime_dir,
            updater_config_dir,
            updater_quit_requester: Arc::new(Mutex::new(None)),
            video_hud_cache: VideoHudCache::default(),
            restore_in_flight: false,
        };

        if let Some(ev) = initial_event {
            state.apply_bridge_event(ev);
        }
        state.bootstrap_chat_state();
        state.chat_bootstrapped = true;
        state.refresh_active_canvas();
        state.sync_copy_doc_editor(true);
        state.refresh_video_live_hud();
        if config.open_external_mcp {
            state.open_external_mcp_drawer();
        }
        state
    }

    /// Asks whether the selected agent can be reached, unless that is already known or being
    /// found out. `force` re-checks an agent last seen ready (after a failed request, or when
    /// the person asks). The answer arrives as [`BridgeEvent::ChatAgentStatusChecked`].
    fn request_chat_agent_check(&mut self, force: bool) {
        if self.active_mirror.is_none()
            || !matches!(self.status, DaemonStatus::Connected { .. })
        {
            return;
        }
        let profile = self.chat.selected_profile();
        if profile == ChatAgentProfile::Mock {
            // The mock agent ships with Zonda and never shows a reachability badge, but its
            // handshake still advertises the session configuration options the composer renders.
            if self.chat.session_config.contains_key(&profile)
                || self.chat_mock_config_check_pending
            {
                return;
            }
            let cmd = BridgeCommand::CheckChatAgent { profile };
            if self.headless {
                match self.bridge.send_blocking(cmd, AGENT_CHECK_TIMEOUT) {
                    Some(ev) => self.apply_bridge_event(ev),
                    None => self
                        .chat
                        .set_chat_error(Some(self.catalog.lookup("chat-agent-status-timeout"))),
                }
            } else {
                self.chat_mock_config_check_pending = true;
                self.bridge.send_async(cmd);
            }
            return;
        }
        if !self.chat_agent_checks_enabled || !self.chat.begin_agent_check(profile, force) {
            return;
        }
        let cmd = BridgeCommand::CheckChatAgent { profile };
        if self.headless {
            match self.bridge.send_blocking(cmd, AGENT_CHECK_TIMEOUT) {
                Some(ev) => self.apply_bridge_event(ev),
                None => self.chat.set_agent_status(
                    profile,
                    ChatAgentStatus::Failed {
                        reason: self.catalog.lookup("chat-agent-status-timeout"),
                    },
                ),
            }
        } else {
            self.bridge.send_async(cmd);
        }
    }

    /// Asks the daemon to install the selected agent into Zonda's own folder, when its status
    /// offers that. The outcome arrives as [`BridgeEvent::ChatAgentStatusChecked`].
    fn request_chat_agent_install(&mut self) {
        if self.active_mirror.is_none() || !matches!(self.status, DaemonStatus::Connected { .. }) {
            return;
        }
        let profile = self.chat.selected_profile();
        if !self.chat.begin_agent_install(profile) {
            return;
        }
        let cmd = BridgeCommand::InstallChatAgent { profile };
        if self.headless {
            match self.bridge.send_blocking(cmd, AGENT_INSTALL_TIMEOUT) {
                Some(ev) => self.apply_bridge_event(ev),
                None => self.chat.set_agent_status(
                    profile,
                    ChatAgentStatus::InstallFailed {
                        reason: self.catalog.lookup("chat-agent-install-timeout"),
                    },
                ),
            }
        } else {
            self.bridge.send_async(cmd);
        }
    }

    fn bootstrap_chat_state(&mut self) {
        if !matches!(self.status, DaemonStatus::Connected { .. }) || self.active_mirror.is_none() {
            return;
        }
        let cmd = BridgeCommand::LoadChatState {
            locale: self.catalog.active_locale().to_string(),
            preferred_thread_id: self.chat.preferred_thread_id().map(ToOwned::to_owned),
        };
        if self.headless {
            if let Some(ev) = self.bridge.send_blocking(cmd, BOOTSTRAP_TIMEOUT) {
                self.apply_bridge_event(ev);
            }
            self.sync_chat_previews(true);
        } else {
            self.bridge.send_async(cmd);
        }
    }

    /// Reads the thread on screen from the daemon again. One read at a time is enough: its answer
    /// is always newer than any event already handled here, because the bridge puts events and
    /// answers in one queue.
    fn request_chat_refresh(&mut self) {
        let Some(thread_id) = self.chat.active_thread().map(|thread| thread.id.clone()) else {
            return;
        };
        if self.chat_refresh_pending.as_ref() == Some(&thread_id) {
            return;
        }
        self.chat_refresh_pending = Some(thread_id.clone());
        self.bridge
            .send_async(BridgeCommand::RefreshChatThread { thread_id });
    }

    /// Shows the project's chats, or adds `thread` to those shown when they could not be listed.
    fn apply_chat_listing(&mut self, listing: Option<ChatListing>, thread: &ChatThread) {
        match listing {
            Some(listing) => self.chat.set_listing(listing),
            None => self.chat.list_thread(thread),
        }
    }

    fn show_chat_error(&mut self, reason: &str) {
        let mut args = FluentArgs::new();
        args.set("reason", localize_client_error_reason(&self.catalog, reason));
        self.chat
            .set_chat_error(Some(self.catalog.lookup_args("chat-action-failed", &args)));
    }

    fn sync_chat_previews(&mut self, settle_headless: bool) {
        let Some(project_dir) = self
            .active_mirror
            .as_ref()
            .map(|m| m.project_dir().to_path_buf())
        else {
            return;
        };
        let mut jobs = self.chat.collect_preview_jobs(&project_dir);
        let max_pixels = self.chat_preview_cache.max_pixels();
        let start = jobs.len().saturating_sub(max_pixels);
        if start > 0 {
            let _ = jobs.drain(..start);
        }
        let mut missing = Vec::new();
        for job in jobs {
            if self.chat_preview_cache.is_tracked(&job.key) {
                continue;
            }
            self.chat_preview_cache.mark_in_flight(job.key.clone());
            missing.push(job);
        }
        if !missing.is_empty() {
            self.chat_preview_worker.submit_jobs(missing);
            if settle_headless {
                let _ = self
                    .chat_preview_worker
                    .wait_until_idle(HEADLESS_CACHE_TIMEOUT);
                let _ = self.drain_chat_preview_results();
            }
        }
    }

    /// Updates which turn the chat pane follows. Returns `true` when the pane must scroll to
    /// pick the turn up: it just started, reached its first step, or came on screen.
    /// From there the viewport sticks to its end unless the person scrolls away.
    fn follow_running_chat_turn(&mut self) -> bool {
        let just_sent = std::mem::take(&mut self.chat_turn_just_sent);
        let on_screen = self.active_mirror.is_some()
            && self.layout.selection().active_chat_tab == ChatPaneTab::Chat;
        let Some(thread) = self.chat.active_thread().filter(|_| on_screen) else {
            self.chat_followed_turn = None;
            return false;
        };
        let mut turns = thread.turns.iter().enumerate();
        // A turn can be over before it is first drawn; the person who sent it still wants to see it.
        let current = if just_sent {
            turns.next_back()
        } else {
            turns.rfind(|(_, turn)| turn.status == ChatTurnStatus::Running)
        };
        let followed = self.chat_followed_turn.as_ref();
        let Some((turn_idx, turn)) = current else {
            if followed.is_some_and(|followed| followed.thread_id != thread.id) {
                self.chat_followed_turn = None;
            }
            return false;
        };
        let next = FollowedTurn {
            thread_id: thread.id.clone(),
            turn_idx,
            has_steps: !turn.steps.is_empty(),
        };
        if followed == Some(&next) {
            return false;
        }
        let same_turn = followed.is_some_and(|followed| {
            followed.thread_id == next.thread_id && followed.turn_idx == next.turn_idx
        });
        self.chat_followed_turn = Some(next);
        if !same_turn {
            self.chat_scrolled_by_hand.set(false);
        }
        !self.chat_scrolled_by_hand.get()
    }

    fn drain_chat_preview_results(&mut self) -> bool {
        let results = self.chat_preview_worker.drain_results();
        if results.is_empty() {
            return false;
        }
        let mut updated = false;
        for result in results {
            if !result.failed && result.width > 0 && result.height > 0 {
                let pixels = Pixels::from_shared(result.width, result.height, result.rgba);
                self.chat_preview_cache.insert_pixel(result.key, pixels);
                updated = true;
            } else {
                self.chat_preview_cache.insert_failed(result.key);
                updated = true;
            }
        }
        updated
    }

    fn apply_bridge_event(&mut self, event: BridgeEvent) {
        match event {
            BridgeEvent::Reply { request_id, event } => {
                let inpaint_started = matches!(*event, BridgeEvent::MediaJobUpdated { .. });
                let answered = self
                    .copy_doc_requests
                    .iter()
                    .position(|(id, _)| *id == request_id)
                    .map(|idx| self.copy_doc_requests.remove(idx).1);
                self.apply_unwrapped_bridge_event(*event, answered);
                self.settle_inpaint_submission(request_id, inpaint_started);
            }
            event => self.apply_unwrapped_bridge_event(event, None),
        }
    }

    fn apply_unwrapped_bridge_event(
        &mut self,
        event: BridgeEvent,
        answered: Option<CopyDocRequest>,
    ) {
        // An event can switch the Project or remove the Copy Doc under text typed this very frame.
        self.sync_copy_doc_draft_from_input();
        let prev_dir = self
            .active_mirror
            .as_ref()
            .map(|m| m.project_dir().to_path_buf());
        let mut force_copy_sync = false;
        let mut confirmed_copy_notice: Option<String> = None;
        let mut written_docs = Vec::new();
        match event {
            BridgeEvent::Connected {
                pid,
                port,
                recent_projects,
                active_mirror,
                ws_live,
                command_registry,
                plugins_catalog,
                social_copy_catalog,
                skills_catalog,
                snapshots,
            } => {
                self.status = DaemonStatus::Connected { pid, port };
                self.recent_projects = recent_projects;
                self.active_mirror = active_mirror;
                self.ws_live = ws_live;
                self.command_registry = command_registry;
                self.plugins_catalog = plugins_catalog;
                self.social_copy_catalog = social_copy_catalog;
                self.error_banner = None;
                self.chat_submit_pending = false;
                self.chat_pending_prompt = None;
                self.chat_refresh_pending = None;
                self.chat_pending_attachments.clear();
                self.chat_preview_cache.clear_in_flight();
                self.transcript_panel.set_cut_pending(false);
                self.pending_transcript_cut = None;
                self.transcript_undo_pending = false;
                self.pending_audio_synth = None;
                let new_dir = self
                    .active_mirror
                    .as_ref()
                    .map(|m| m.project_dir().to_path_buf());
                if prev_dir != new_dir
                    || self.skills_panel.active_project_dir() != new_dir.as_deref()
                {
                    self.skills_panel.reset_for_project_switch(new_dir.clone());
                }
                if prev_dir != new_dir {
                    self.copy_doc_requests.clear();
                    self.restore_in_flight = false;
                    self.pending_select_page_id = None;
                    self.pending_select_clip = None;
                    self.reset_media_panel_state();
                    self.time_travel.clear_for_project_switch();
                    self.dismiss_turn_compare();
                    self.copy_doc_editor.clear_for_project_switch();
                    self.copy_doc_edit = TextEdit::default();
                    self.copy_doc_edit_pending_sync = false;
                    self.pending_select_copy_doc_id = None;
                    self.pending_copy_notice = None;
                    self.export_drawer.clear_for_project_switch();
                    self.export_starts_pending = 0;
                    self.media_jobs.clear_for_project_switch();
                    self.cancel_inpaint_mask_overlay();
                    self.matte_start_in_flight = false;
                    self.image_gen_drawer.clear_for_project_switch();
                    self.image_gen_prompt_edit = TextEdit::default();
                    self.image_gen_negative_edit = TextEdit::default();
                    self.video_gen_drawer.clear_for_project_switch();
                    self.video_gen_ref_image_edit = TextEdit::default();
                    self.video_gen_end_frame_edit = TextEdit::default();
                    self.video_gen_track_edit = TextEdit::default();
                    self.chat.reset_for_project();
                    self.chat_composer_ui = ChatComposerUiState::default();
                    if prev_dir.is_some() {
                        self.chat.set_preferred_thread_id(None);
                    }
                    self.chat_preview_cache.clear_all();
                    if self.export_drawer.is_open()
                        && let Some(mirror) = &self.active_mirror
                    {
                        self.export_drawer.sync_with_project(mirror.project(), None);
                        self.bridge.send_async(BridgeCommand::ListExportJobs);
                    }
                    self.canvas_manipulation.clear_selection();
                    self.pending_layer_preview = None;
                    self.layout.selection_mut().selected_layer_id = None;
                    self.layers_panel.reset();
                    self.transcript_panel.reset();
                    force_copy_sync = true;
                }
                if let Some(sk) = skills_catalog {
                    let locale = self.catalog.active_locale_tag();
                    let active_badges = sk.active_badges(&locale);
                    if self.skills_panel.apply_catalog(new_dir.as_deref(), None, sk) {
                        self.chat.set_active_skills(active_badges);
                    }
                }
                if self.chat_bootstrapped && new_dir.is_some() {
                    self.bridge.send_async(BridgeCommand::LoadChatState {
                        locale: self.catalog.active_locale().to_string(),
                        preferred_thread_id: self
                            .chat
                            .preferred_thread_id()
                            .map(ToOwned::to_owned),
                    });
                }
                if let Some(snaps) = snapshots {
                    self.time_travel.set_snapshots(snaps);
                }
                if self.external_mcp.is_open() {
                    self.external_mcp.set_busy(true);
                    self.bridge
                        .send_async(BridgeCommand::FetchExternalMcpServers);
                }
                self.bridge.send_async(BridgeCommand::ListSecrets);
                if self.active_mirror.is_some() {
                    self.bridge.send_async(BridgeCommand::ListMediaJobs);
                }
                if new_dir.is_some() {
                    self.request_media_tools_refresh();
                }
            }
            BridgeEvent::Disconnected { reason } => {
                self.image_gen_drawer.clear_for_project_switch();
                self.image_gen_prompt_edit = TextEdit::default();
                self.image_gen_negative_edit = TextEdit::default();
                self.video_gen_drawer.clear_for_project_switch();
                self.video_gen_ref_image_edit = TextEdit::default();
                self.video_gen_end_frame_edit = TextEdit::default();
                self.video_gen_track_edit = TextEdit::default();
                self.media_tools_pending_projects.clear();
                self.chat_submit_pending = false;
                self.chat_pending_prompt = None;
                self.chat_refresh_pending = None;
                self.chat_pending_attachments.clear();
                self.chat_mock_config_check_pending = false;
                self.transcript_find_open = false;
                self.transcript_find_input = TextEdit::default();
                self.transcript_find_active_match = None;
                self.chat_composer_ui = ChatComposerUiState::default();
                self.chat_preview_cache.clear_in_flight();
                self.chat.mark_disconnected(Some(reason.clone()));
                self.transcript_panel.reset();
                self.pending_transcript_cut = None;
                self.transcript_undo_pending = false;
                self.status = DaemonStatus::Disconnected(reason);
                self.ws_live = false;
                self.command_registry = None;
                self.plugins_catalog = None;
                self.social_copy_catalog = None;
                self.skills_panel.reset_for_disconnect();
                self.export_drawer.clear_for_project_switch();
                self.export_starts_pending = 0;
                self.media_jobs.clear_for_project_switch();
                self.matte_start_in_flight = false;
                self.media_requests_in_flight = 0;
                self.media_pending_import_path = None;
                self.media_pending_relink_path = None;
                self.smart_media_panel.reset();
                let _ = self.canvas_manipulation.cancel_drag();
                self.pending_layer_preview = None;
                self.pending_select_copy_doc_id = None;
                self.pending_copy_notice = None;
                self.pending_audio_synth = None;
                self.restore_in_flight = false;
                self.dismiss_turn_compare();
                self.external_mcp.set_busy(false);
                self.external_mcp_secret_value_input = TextEdit::default().secure();
                self.force_sync_copy_doc_draft_from_input();
            }
            BridgeEvent::ProjectsUpdated {
                recent_projects,
                active_mirror,
                ws_live,
                command_registry,
                plugins_catalog,
                social_copy_catalog,
                skills_catalog,
                snapshots,
            } => {
                let prev_dir = self
                    .active_mirror
                    .as_ref()
                    .map(|m| m.project_dir().to_path_buf());
                let next_dir = active_mirror
                    .as_ref()
                    .map(|m| m.project_dir().to_path_buf());
                let project_changed = prev_dir != next_dir;
                if project_changed {
                    self.deliverables_panel.reset();
                    self.deliverables_create_input = TextEdit::default();
                    self.deliverables_rename_input = TextEdit::default();
                    self.layers_panel.reset();
                    self.reset_media_panel_state();
                    self.skills_panel.reset_for_project_switch(next_dir.clone());
                    self.transcript_panel.reset();
                    self.pending_transcript_cut = None;
                    self.transcript_undo_pending = false;
                    self.pending_select_page_id = None;
                    self.pending_select_clip = None;
                    self.restore_in_flight = false;
                    self.video_hud_cache = VideoHudCache::default();
                    self.layout.selection_mut().selected_deliverable_id = None;
                    self.selected_composition_id = None;
                    self.selected_page_id = None;
                    self.selected_timeline_clip = None;
                    self.reset_canvas_viewport();
                } else {
                    self.transcript_undo_pending = false;
                    self.transcript_panel.set_error(None);
                    self.transcript_panel.set_notice(None);
                    // Opening the open Project again replaces the WebSocket, and what the agent
                    // streamed in between is not sent again.
                    self.request_chat_refresh();
                }
                self.recent_projects = recent_projects;
                self.active_mirror = active_mirror;
                self.ws_live = ws_live;
                self.command_registry = command_registry;
                if project_changed {
                    self.export_drawer.clear_for_project_switch();
                    self.export_starts_pending = 0;
                    self.media_jobs.clear_for_project_switch();
                    self.cancel_inpaint_mask_overlay();
                    self.matte_start_in_flight = false;
                    self.image_gen_drawer.clear_for_project_switch();
                    self.image_gen_prompt_edit = TextEdit::default();
                    self.image_gen_negative_edit = TextEdit::default();
                    self.video_gen_drawer.clear_for_project_switch();
                    self.video_gen_ref_image_edit = TextEdit::default();
                    self.video_gen_end_frame_edit = TextEdit::default();
                    self.video_gen_track_edit = TextEdit::default();
                    if self.active_mirror.is_some()
                        && matches!(self.status, DaemonStatus::Connected { .. })
                    {
                        self.request_media_tools_refresh();
                    }
                    if (self.providers_drawer.is_open() || self.video_gen_drawer.is_open())
                        && self.active_mirror.is_some()
                        && matches!(self.status, DaemonStatus::Connected { .. })
                    {
                        self.bridge.send_async(BridgeCommand::ListMediaJobs);
                    }
                    if self.export_drawer.is_open()
                        && let Some(mirror) = &self.active_mirror
                    {
                        self.export_drawer.sync_with_project(mirror.project(), None);
                        if matches!(self.status, DaemonStatus::Connected { .. }) {
                            self.bridge.send_async(BridgeCommand::ListExportJobs);
                        }
                    }
                }
                if project_changed || plugins_catalog.is_some() {
                    self.plugins_catalog = plugins_catalog;
                }
                if project_changed || social_copy_catalog.is_some() {
                    self.social_copy_catalog = social_copy_catalog;
                }
                // A refused edit can be followed at once by another update (a second switch, or the
                // list refresh after an agent's switch), which must not hide it unread. Once read, it
                // goes when the Project it asks for is open again.
                let keep_notice = self.shown_refused_edit().is_some_and(|notice| {
                    next_dir.as_ref() != Some(&notice.project_dir)
                        || notice.view_rebuilds == self.view_rebuilds.count()
                });
                if !keep_notice {
                    self.error_banner = None;
                }
                self.time_travel.set_error(None);
                if project_changed {
                    self.time_travel.clear_for_project_switch();
                    self.dismiss_turn_compare();
                    self.copy_doc_editor.clear_for_project_switch();
                    self.copy_doc_edit = TextEdit::default();
                    self.copy_doc_edit_pending_sync = false;
                    self.pending_select_copy_doc_id = None;
                    self.pending_copy_notice = None;
                    self.copy_doc_requests.clear();
                    self.pending_audio_synth = None;
                    self.canvas_manipulation.clear_selection();
                    self.pending_layer_preview = None;
                    self.layout.selection_mut().selected_layer_id = None;
                    self.chat.reset_for_project();
                    self.chat_composer_ui = ChatComposerUiState::default();
                    self.chat.set_preferred_thread_id(None);
                    self.transcript_find_open = false;
                    self.transcript_find_input = TextEdit::default();
                    self.transcript_find_active_match = None;
                    self.chat_submit_pending = false;
                    self.chat_pending_prompt = None;
                    self.chat_refresh_pending = None;
                    self.chat_pending_attachments.clear();
                    self.chat_mock_config_check_pending = false;
                    self.chat_preview_cache.clear_all();
                    if next_dir.is_some() {
                        self.bridge.send_async(BridgeCommand::LoadChatState {
                            locale: self.catalog.active_locale().to_string(),
                            preferred_thread_id: None,
                        });
                    }
                    force_copy_sync = true;
                }
                if let Some(sk) = skills_catalog {
                    let locale = self.catalog.active_locale_tag();
                    let active_badges = sk.active_badges(&locale);
                    if self.skills_panel.apply_catalog(next_dir.as_deref(), None, sk) {
                        self.chat.set_active_skills(active_badges);
                    }
                }
                if let Some(snaps) = snapshots {
                    self.time_travel.set_snapshots(snaps);
                }
            }
            BridgeEvent::CommandsLoaded { registry } => {
                self.command_registry = Some(registry);
                if self.palette.is_open() {
                    self.refresh_palette_items();
                }
                return;
            }
            BridgeEvent::PluginsLoaded {
                project_dir,
                catalog,
                social_copy_catalog,
                skills_catalog,
                command_registry,
            } => {
                let current_dir = self.active_mirror.as_ref().map(|m| m.project_dir());
                if project_dir.as_deref() != current_dir {
                    return;
                }
                self.plugins_catalog = Some(catalog);
                if let Some(sc) = social_copy_catalog {
                    self.social_copy_catalog = Some(sc);
                }
                if let Some(reg) = command_registry {
                    self.command_registry = Some(reg);
                }
                if let Some(sk) = skills_catalog {
                    let count = sk.skills.len();
                    let locale = self.catalog.active_locale_tag();
                    let active_badges = sk.active_badges(&locale);
                    if self
                        .skills_panel
                        .finish_reload_catalog(project_dir.as_deref(), Some(sk))
                    {
                        self.chat.set_active_skills(active_badges);
                        let mut count_args = FluentArgs::new();
                        count_args.set("count", count as i64);
                        let notice = self
                            .catalog
                            .lookup_args("skills-reloaded-notice", &count_args);
                        self.skills_panel.set_status_notice(Some(notice));
                    }
                } else {
                    let _ = self
                        .skills_panel
                        .finish_reload_catalog(project_dir.as_deref(), None);
                }
                self.error_banner = None;
                if matches!(self.status, DaemonStatus::Connected { .. }) {
                    self.request_media_tools_refresh();
                }
            }
            BridgeEvent::SkillsLoaded {
                project_dir,
                catalog,
                request_gen,
            } => {
                let locale = self.catalog.active_locale_tag();
                let active_badges = catalog.active_badges(&locale);
                if self.skills_panel.apply_catalog(
                    project_dir.as_deref(),
                    Some(request_gen),
                    catalog,
                ) {
                    self.chat.set_active_skills(active_badges);
                    self.error_banner = None;
                }
                return;
            }
            BridgeEvent::SkillToggled {
                project_dir,
                skill_id,
                catalog,
                request_gen,
            } => {
                let locale = self.catalog.active_locale_tag();
                let active_badges = catalog.active_badges(&locale);
                if self.skills_panel.apply_toggle_result(
                    project_dir.as_deref(),
                    request_gen,
                    &skill_id,
                    catalog,
                ) {
                    self.chat.set_active_skills(active_badges);
                    self.error_banner = None;
                }
                return;
            }
            BridgeEvent::Reply { .. } => return,
            BridgeEvent::MirrorSynced {
                mirror,
                ws_live,
                command_registry,
                snapshots,
                force_copy_sync: event_force_copy_sync,
                transcript_cut_request_id,
            } => {
                if let Some(active) = &self.active_mirror
                    && active.project_dir() != mirror.project_dir()
                {
                    return;
                }
                if let Some(saved) = &self.pending_copy_notice
                    && mirror.copy_docs().get(&saved.path) == Some(&saved.expected_content)
                {
                    let mut args = FluentArgs::new();
                    args.set("path", saved.path.clone());
                    confirmed_copy_notice =
                        Some(self.catalog.lookup_args("copy-doc-saved-notice", &args));
                    self.pending_copy_notice = None;
                }
                if let Some(request) = &answered {
                    written_docs = request.written_docs(self.active_mirror.as_ref(), &mirror);
                }
                let prev_skills_ext = self
                    .active_mirror
                    .as_ref()
                    .and_then(|m| m.project().ext.get("zonda.skills"))
                    .cloned();
                let next_skills_ext = mirror.project().ext.get("zonda.skills").cloned();
                let matches_pending_cut = self.pending_transcript_cut.as_ref().is_some_and(
                    |(pending_id, pending_dir)| {
                        transcript_cut_request_id == Some(*pending_id)
                            && pending_dir.as_path() == mirror.project_dir()
                    },
                );
                if matches_pending_cut {
                    self.pending_transcript_cut = None;
                    self.transcript_panel.set_cut_pending(false);
                    self.transcript_panel.clear_selection();
                    self.transcript_panel.set_error(None);
                    self.transcript_panel.set_notice(Some(
                        self.catalog.lookup("transcript-cut-applied-notice"),
                    ));
                }
                self.transcript_undo_pending = false;
                self.active_mirror = Some(mirror);
                self.ws_live = ws_live;
                self.command_registry = command_registry;
                self.time_travel.set_error(None);
                self.dismiss_turn_compare();
                force_copy_sync = event_force_copy_sync;
                if let Some(snaps) = snapshots {
                    self.time_travel.set_snapshots(snaps);
                }
                if prev_skills_ext != next_skills_ext
                    && self.is_daemon_connected()
                    && !self.skills_panel.is_reload_in_flight()
                    && !self.skills_panel.has_pending_toggles()
                {
                    let req_gen = self.skills_panel.generation();
                    self.bridge
                        .send_async(BridgeCommand::FetchSkills { request_gen: req_gen });
                }
            }
            BridgeEvent::TranscriptCutFailed {
                project_dir,
                request_id,
                reason,
            } => {
                let matches_pending_cut = self.pending_transcript_cut.as_ref().is_some_and(
                    |(pending_id, pending_dir)| {
                        *pending_id == request_id
                            && pending_dir.as_path() == project_dir.as_path()
                            && self
                                .active_mirror
                                .as_ref()
                                .is_some_and(|m| m.project_dir() == project_dir.as_path())
                    },
                );
                if matches_pending_cut {
                    self.pending_transcript_cut = None;
                    self.transcript_panel.set_cut_pending(false);
                    self.transcript_panel.set_notice(None);
                    let localized_reason = localize_client_error_reason(&self.catalog, &reason);
                    let mut args = FluentArgs::new();
                    args.set("reason", localized_reason);
                    self.transcript_panel.set_error(Some(
                        self.catalog.lookup_args("transcript-cut-failed", &args),
                    ));
                }
                return;
            }
            BridgeEvent::SnapshotsLoaded {
                project_dir,
                snapshots,
            } => {
                if self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| m.project_dir() == project_dir.as_path())
                {
                    self.time_travel.set_snapshots(snapshots);
                }
                if self.palette.is_open() {
                    self.refresh_palette_items();
                }
                return;
            }
            BridgeEvent::SnapshotCreated {
                project_dir,
                snapshot,
            } => {
                if self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| m.project_dir() == project_dir.as_path())
                {
                    let mut args = FluentArgs::new();
                    args.set("label", snapshot.label.clone());
                    let notice = self
                        .catalog
                        .lookup_args("time-travel-created-notice", &args);
                    let snap_id = snapshot.snapshot_id.clone();
                    self.time_travel.insert_newest_snapshot(snapshot);
                    self.time_travel.select_snapshot(snap_id);
                    self.time_travel.set_notice(Some(notice));
                    self.error_banner = None;
                }
            }
            BridgeEvent::SnapshotRestored {
                mirror,
                ws_live,
                command_registry,
                snapshot_id,
            } => {
                let label = self
                    .time_travel
                    .snapshots()
                    .iter()
                    .find(|s| s.snapshot_id == snapshot_id)
                    .map(|s| s.label.clone())
                    .unwrap_or(snapshot_id);
                let mut args = FluentArgs::new();
                args.set("label", label);
                let notice = self
                    .catalog
                    .lookup_args("time-travel-restored-notice", &args);
                self.apply_restored_mirror(mirror, ws_live, command_registry, notice, false);
                force_copy_sync = true;
            }
            BridgeEvent::ChatTurnUndone {
                mirror,
                ws_live,
                command_registry,
                thread_id: _,
                turn_id: _,
                restored_revision,
            } => {
                let mut args = FluentArgs::new();
                args.set("rev", restored_revision.to_string());
                let notice = self.catalog.lookup_args("turn-receipt-undo-success", &args);
                self.apply_restored_mirror(mirror, ws_live, command_registry, notice, true);
                force_copy_sync = true;
            }
            BridgeEvent::ExportJobsLoaded { jobs } => {
                if let Some(active_dir) = self.active_mirror.as_ref().map(|m| m.project_dir()) {
                    let has_foreign = jobs.iter().any(|j| Path::new(&j.project_dir) != active_dir);
                    if !has_foreign {
                        self.export_drawer.replace_jobs(jobs);
                    }
                }
                return;
            }
            BridgeEvent::ExportJobUpdated { job } => {
                if self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| Path::new(&job.project_dir) == m.project_dir())
                {
                    let is_new_job = !self
                        .export_drawer
                        .jobs()
                        .iter()
                        .any(|existing| existing.job_id == job.job_id);
                    if is_new_job {
                        self.export_starts_pending = self.export_starts_pending.saturating_sub(1);
                    }
                    self.export_drawer.upsert_job(job);
                }
                return;
            }
            BridgeEvent::SecretsLoaded { secrets } => {
                self.providers_drawer.set_secrets(secrets);
                return;
            }
            BridgeEvent::SecretSaved { key, secrets } => {
                self.providers_drawer.set_secrets(secrets);
                self.providers_drawer.set_error_message(None);
                let mut args = FluentArgs::new();
                args.set("key", key);
                let notice = self
                    .catalog
                    .lookup_args("providers-key-saved-notice", &args);
                self.providers_drawer.set_status_message(Some(notice));
                return;
            }
            BridgeEvent::SecretDeleted {
                key,
                deleted: _,
                secrets,
            } => {
                self.providers_drawer.set_secrets(secrets);
                self.providers_drawer.set_error_message(None);
                let mut args = FluentArgs::new();
                args.set("key", key);
                let notice = self
                    .catalog
                    .lookup_args("providers-key-deleted-notice", &args);
                self.providers_drawer.set_status_message(Some(notice));
                return;
            }
            BridgeEvent::MediaJobsLoaded { jobs } => {
                if let Some(active_dir) = self.active_mirror.as_ref().map(|m| m.project_dir()) {
                    let has_foreign = jobs.iter().any(|j| Path::new(&j.project_dir) != active_dir);
                    if !has_foreign {
                        self.media_jobs.replace_jobs(jobs);
                    }
                }
                return;
            }
            BridgeEvent::MediaJobUpdated { job } => {
                if self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| Path::new(&job.project_dir) == m.project_dir())
                {
                    if job.tool_kind == "matte_segment" {
                        self.matte_start_in_flight = false;
                    }
                    self.media_jobs.upsert_job(job);
                }
                return;
            }
            BridgeEvent::AudioSynthCompleted {
                mirror,
                ws_live,
                command_registry,
                result,
                request_id,
            } => {
                let is_active_project = self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| m.project_dir() == mirror.project_dir());
                if !is_active_project {
                    return;
                }
                let matches_pending = self.pending_audio_synth.as_ref().is_some_and(
                    |(pending_id, pending_dir)| {
                        request_id == Some(*pending_id)
                            && pending_dir.as_path() == mirror.project_dir()
                    },
                );
                let apply_ui_completion = request_id.is_none() || matches_pending;
                if matches_pending {
                    self.pending_audio_synth = None;
                }
                let should_update_mirror = self
                    .active_mirror
                    .as_ref()
                    .is_none_or(|cur| mirror.revision() >= cur.revision());
                if should_update_mirror {
                    self.active_mirror = Some(mirror);
                    self.ws_live = ws_live;
                    self.command_registry = command_registry;
                }
                if apply_ui_completion {
                    self.error_banner = None;
                    self.copy_doc_editor.set_error_message(None);
                    let mut args = FluentArgs::new();
                    args.set("path", result.relative_path);
                    let notice = self
                        .catalog
                        .lookup_args("audio-synth-completed-notice", &args);
                    self.copy_doc_editor.set_status_notice(Some(notice));
                }
                self.bridge.send_async(BridgeCommand::ListMediaJobs);
            }
            BridgeEvent::AudioSynthFailed {
                project_dir,
                request_id,
                reason,
            } => {
                let matches_pending = self.pending_audio_synth.as_ref().is_some_and(
                    |(pending_id, pending_dir)| {
                        *pending_id == request_id
                            && pending_dir.as_path() == project_dir.as_path()
                            && self
                                .active_mirror
                                .as_ref()
                                .is_some_and(|m| m.project_dir() == project_dir.as_path())
                    },
                );
                if matches_pending {
                    self.pending_audio_synth = None;
                    let localized_reason = localize_client_error_reason(&self.catalog, &reason);
                    let mut args = FluentArgs::new();
                    args.set("reason", localized_reason);
                    let msg = self.catalog.lookup_args("audio-synth-failed-notice", &args);
                    self.copy_doc_editor.set_status_notice(None);
                    self.copy_doc_editor.set_error_message(Some(msg.clone()));
                    self.error_banner = Some(msg);
                }
                return;
            }
            BridgeEvent::MediaToolsLoaded { tools } => {
                let current_dir = self
                    .active_mirror
                    .as_ref()
                    .map(|m| m.project_dir().to_path_buf());
                let is_stale = self
                    .media_tools_pending_projects
                    .pop_front()
                    .is_some_and(|expected_dir| expected_dir != current_dir);
                if !is_stale {
                    self.image_gen_drawer.set_tools(tools);
                    if self.palette.is_open() {
                        self.refresh_palette_items();
                    }
                }
                return;
            }
            BridgeEvent::ImageGenStarted { job } => {
                if self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| Path::new(&job.project_dir) == m.project_dir())
                {
                    self.media_jobs.upsert_job(job);
                    self.image_gen_drawer.set_error_message(None);
                    let notice = self.catalog.lookup("image-gen-started-notice");
                    self.image_gen_drawer.set_status_message(Some(notice));
                }
                return;
            }
            BridgeEvent::VideoGenStarted { job } => {
                if self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| Path::new(&job.project_dir) == m.project_dir())
                {
                    let mut args = FluentArgs::new();
                    args.set("jobId", job.job_id.clone());
                    let notice = self
                        .catalog
                        .lookup_args("video-gen-started-notice", &args);
                    self.video_gen_drawer.set_error_message(None);
                    self.video_gen_drawer.set_status_message(Some(notice));
                    self.media_jobs.upsert_job(job);
                }
                return;
            }
            BridgeEvent::ChatStateLoaded {
                project_dir,
                listing,
                active_thread,
                active_skills,
                error,
            } => {
                if self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| m.project_dir() == project_dir.as_path())
                {
                    if let Some(listing) = listing {
                        self.chat.set_listing(listing);
                    }
                    self.chat.set_active_skills(active_skills);
                    // The person may have opened another thread since this one was asked for.
                    if let Some(snapshot) = active_thread
                        && self
                            .chat
                            .active_thread()
                            .is_none_or(|active| active.id == snapshot.thread.id)
                    {
                        self.chat
                            .apply_thread_snapshot(snapshot.thread, snapshot.live_sequence);
                    }
                    if let Some(reason) = error {
                        self.show_chat_error(&reason);
                    }
                    self.sync_chat_previews(false);
                    self.request_chat_agent_check(false);
                }
                return;
            }
            BridgeEvent::ChatAgentStatusChecked {
                profile,
                status,
                session_config,
                prompt_capabilities,
            } => {
                if profile == ChatAgentProfile::Mock {
                    self.chat_mock_config_check_pending = false;
                    self.chat
                        .apply_agent_status_config(profile, session_config, prompt_capabilities);
                } else {
                    self.chat.set_agent_status(profile, status);
                    self.chat
                        .apply_agent_status_config(profile, session_config, prompt_capabilities);
                }
                return;
            }
            BridgeEvent::ChatSessionConfigUpdated {
                project_dir,
                thread_id,
                profile,
                session_config,
                preferences,
                prompt_capabilities,
            } => {
                let matches_thread = match self.chat.active_thread() {
                    Some(active) => active.id == thread_id,
                    None => self.chat.preferred_thread_id() == Some(thread_id.as_str()),
                };
                let matches_profile = match profile {
                    Some(profile) => profile == self.chat.selected_profile(),
                    None => self.chat.accepts_ws_session_config_update(),
                };
                if matches_thread
                    && matches_profile
                    && self
                        .active_mirror
                        .as_ref()
                        .is_some_and(|m| m.project_dir() == project_dir.as_path())
                {
                    if let Some(profile) = profile {
                        self.chat.sync_active_thread_profile(profile);
                    }
                    let selected_profile = self.chat.selected_profile();
                    self.chat.apply_session_config_update(session_config);
                    self.chat
                        .prompt_capabilities
                        .insert(selected_profile, prompt_capabilities);
                    self.chat
                        .set_fallback_permission_policy(preferences.fallback_permission_policy);
                }
                return;
            }
            BridgeEvent::ChatThreadSelected {
                project_dir,
                snapshot,
                listing,
            } => {
                if self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| m.project_dir() == project_dir.as_path())
                {
                    self.apply_chat_listing(listing, &snapshot.thread);
                    self.chat
                        .apply_thread_snapshot(snapshot.thread, snapshot.live_sequence);
                    self.sync_chat_previews(false);
                }
                return;
            }
            BridgeEvent::ChatThreadRefreshed {
                project_dir,
                thread_id,
                result,
            } => {
                if self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| m.project_dir() == project_dir.as_path())
                {
                    if self.chat_refresh_pending.as_ref() == Some(&thread_id) {
                        self.chat_refresh_pending = None;
                    }
                    let is_open = self
                        .chat
                        .active_thread()
                        .is_some_and(|active| active.id == thread_id);
                    match result {
                        Ok(snapshot) => {
                            if self.chat.refresh_active_thread(snapshot) {
                                self.sync_chat_previews(false);
                            }
                        }
                        Err(reason) if is_open => self.show_chat_error(&reason),
                        Err(_) => {}
                    }
                }
                return;
            }
            BridgeEvent::ChatEventsMissed => {
                self.request_chat_refresh();
                return;
            }
            BridgeEvent::ChatPromptSubmitted {
                project_dir,
                snapshot,
                listing,
                ack,
                prompt,
            } => {
                let pending_attachments = std::mem::take(&mut self.chat_pending_attachments);
                self.chat_submit_pending = false;
                self.chat_pending_prompt = None;
                if self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| m.project_dir() == project_dir.as_path())
                {
                    self.apply_chat_listing(listing, &snapshot.thread);
                    let thread_profile = snapshot.thread.profile;
                    if self
                        .chat
                        .active_thread()
                        .is_none_or(|existing| existing.id != snapshot.thread.id)
                    {
                        self.chat
                            .apply_thread_snapshot(snapshot.thread, snapshot.live_sequence);
                    } else {
                        self.chat.refresh_active_thread(snapshot);
                        self.chat.sync_active_thread_profile(thread_profile);
                    }
                    self.chat.begin_optimistic_turn(
                        &ack.thread_id,
                        &ack.turn_id,
                        ack.turn_index,
                        prompt,
                        String::new(),
                    );
                    self.chat_turn_just_sent = true;
                    if !pending_attachments.is_empty() {
                        let records: Vec<ChatAttachmentRecord> = pending_attachments
                            .iter()
                            .map(optimistic_attachment_record)
                            .collect();
                        self.chat
                            .fill_optimistic_turn_attachments(&ack.turn_id, records);
                    }
                    self.sync_chat_previews(false);
                }
                return;
            }
            BridgeEvent::ChatCancelAck {
                project_dir,
                thread_id,
                cancelled,
            } => {
                if self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| m.project_dir() == project_dir.as_path())
                    && !cancelled
                    && self
                        .chat
                        .active_thread()
                        .is_some_and(|active| active.id == thread_id)
                {
                    // Nothing was running, whatever the pane shows.
                    self.chat.set_cancel_requested(false);
                    self.request_chat_refresh();
                }
                return;
            }
            BridgeEvent::ChatPermissionRequested {
                project_dir,
                thread_id,
                turn_id,
                request,
            } => {
                if self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| m.project_dir() == project_dir.as_path())
                {
                    self.chat
                        .push_permission_request(&thread_id, &turn_id, request);
                }
                return;
            }
            BridgeEvent::ChatPermissionAnswered { .. } => {
                // The question left the pane when the answer was sent. One the daemon no
                // longer had open was closed by its turn ending, which arrives as an event.
                return;
            }
            BridgeEvent::ChatAgentEvent {
                project_dir,
                thread_id,
                turn_id,
                sequence,
                event,
            } => {
                if self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| m.project_dir() == project_dir.as_path())
                    && self
                        .chat
                        .apply_agent_event(&thread_id, &turn_id, sequence, event)
                {
                    self.sync_chat_previews(false);
                }
                if self.chat.take_refresh_request() {
                    self.request_chat_refresh();
                }
                return;
            }
            BridgeEvent::ChatTurnReceiptUpdated {
                project_dir,
                thread_id,
                turn_id,
                snapshot_link,
                diff_summary,
            } => {
                if self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| m.project_dir() == project_dir.as_path())
                {
                    let _ = self.chat.apply_turn_receipt(
                        &thread_id,
                        &turn_id,
                        snapshot_link,
                        *diff_summary,
                    );
                }
                return;
            }
            BridgeEvent::SnapshotFrameRendered {
                project_dir,
                snapshot_id,
                deliverable_id,
                target,
                width,
                height,
                rgba,
            } => {
                let matches_project = self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| m.project_dir() == project_dir.as_path());
                let matches_target = self
                    .active_compare_render_target()
                    .is_some_and(|(d, t)| d == deliverable_id && t == target);
                if matches_project
                    && matches_target
                    && let Some(session) = self.turn_compare.active()
                {
                    let is_before = session.snapshot_link.pre_snapshot_id == snapshot_id;
                    let is_after = self.turn_compare_needs_after_snapshot(&session.snapshot_link)
                        && session.snapshot_link.post_snapshot_id == snapshot_id;
                    if is_before || is_after {
                        let key = SnapshotFrameKey {
                            snapshot_id,
                            deliverable_id,
                            target,
                        };
                        let pixels = Pixels::from_shared(width, height, Arc::from(rgba));
                        if is_before {
                            self.turn_compare_before_pixels = Some((key.clone(), pixels.clone()));
                        }
                        if is_after {
                            self.turn_compare_after_pixels = Some((key, pixels));
                        }
                        if self.is_turn_compare_ready()
                            && self.turn_compare.active().is_some_and(|s| s.error.is_none())
                        {
                            self.turn_compare.set_loading(false);
                        }
                    }
                }
                return;
            }
            BridgeEvent::SnapshotFrameRenderFailed {
                project_dir,
                snapshot_id,
                deliverable_id,
                target,
                reason,
            } => {
                let matches_project = self
                    .active_mirror
                    .as_ref()
                    .is_some_and(|m| m.project_dir() == project_dir.as_path());
                let matches_target = self
                    .active_compare_render_target()
                    .is_some_and(|(d, t)| d == deliverable_id && t == target);
                let matches_compare = self.turn_compare.active().is_some_and(|session| {
                    session.snapshot_link.pre_snapshot_id == snapshot_id
                        || (self.turn_compare_needs_after_snapshot(&session.snapshot_link)
                            && session.snapshot_link.post_snapshot_id == snapshot_id)
                });
                if matches_project && matches_target && matches_compare {
                    let localized = localize_client_error_reason(&self.catalog, &reason);
                    let mut args = FluentArgs::new();
                    args.set("reason", localized);
                    let msg = self.catalog.lookup_args("viewport-compare-error", &args);
                    self.turn_compare.set_error(Some(msg));
                }
                return;
            }
            BridgeEvent::ActiveSkillsLoaded { active_skills } => {
                self.chat.set_active_skills(active_skills);
                return;
            }
            BridgeEvent::MediaImported {
                mirror,
                ws_live,
                command_registry,
                media,
            } => {
                self.media_requests_in_flight = self.media_requests_in_flight.saturating_sub(1);
                self.media_pending_import_path = None;
                self.sync_media_busy();
                let is_stale = self
                    .active_mirror
                    .as_ref()
                    .is_none_or(|m| m.project_dir() != mirror.project_dir());
                if is_stale {
                    return;
                }
                self.active_mirror = Some(mirror);
                self.ws_live = ws_live;
                self.command_registry = command_registry;
                self.error_banner = None;
                self.dismiss_turn_compare();
                self.smart_media_panel.set_error(None);
                let display_name = Path::new(&media.asset_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|n| !n.is_empty())
                    .unwrap_or(media.id.as_str())
                    .to_string();
                let mut args = FluentArgs::new();
                args.set("name", display_name);
                let notice = self
                    .catalog
                    .lookup_args("media-import-success-notice", &args);
                self.smart_media_panel.set_notice(Some(notice));
            }
            BridgeEvent::MediaRelinked {
                mirror,
                ws_live,
                command_registry,
                relinked_count,
                remaining_missing_count: _,
            } => {
                self.media_requests_in_flight = self.media_requests_in_flight.saturating_sub(1);
                self.media_pending_relink_path = None;
                self.sync_media_busy();
                let is_stale = self
                    .active_mirror
                    .as_ref()
                    .is_none_or(|m| m.project_dir() != mirror.project_dir());
                if is_stale {
                    return;
                }
                self.active_mirror = Some(mirror);
                self.ws_live = ws_live;
                self.command_registry = command_registry;
                self.error_banner = None;
                self.dismiss_turn_compare();
                self.smart_media_panel.set_error(None);
                let notice = if relinked_count > 0 {
                    let mut args = FluentArgs::new();
                    args.set("count", relinked_count as i64);
                    self.catalog
                        .lookup_args("media-relink-success-notice", &args)
                } else {
                    self.catalog.lookup("media-relink-none-notice")
                };
                self.smart_media_panel.set_notice(Some(notice));
            }
            BridgeEvent::MediaConsolidated {
                mirror,
                ws_live,
                command_registry,
                consolidated_count,
                already_local_count: _,
            } => {
                self.media_requests_in_flight = self.media_requests_in_flight.saturating_sub(1);
                self.sync_media_busy();
                let is_stale = self
                    .active_mirror
                    .as_ref()
                    .is_none_or(|m| m.project_dir() != mirror.project_dir());
                if is_stale {
                    return;
                }
                self.active_mirror = Some(mirror);
                self.ws_live = ws_live;
                self.command_registry = command_registry;
                self.error_banner = None;
                self.dismiss_turn_compare();
                self.smart_media_panel.set_error(None);
                let notice = if consolidated_count > 0 {
                    let mut args = FluentArgs::new();
                    args.set("count", consolidated_count as i64);
                    self.catalog
                        .lookup_args("media-consolidate-success-notice", &args)
                } else {
                    self.catalog
                        .lookup("media-consolidate-already-local-notice")
                };
                self.smart_media_panel.set_notice(Some(notice));
            }
            BridgeEvent::ExternalMcpServersLoaded { servers } => {
                self.external_mcp.set_error(None);
                self.external_mcp.set_servers(servers);
            }
            BridgeEvent::ExternalMcpServerUpserted { server, servers } => {
                self.external_mcp.set_error(None);
                self.external_mcp.set_servers(servers);
                let mut args = FluentArgs::new();
                args.set("name", server.name);
                let notice = self.catalog.lookup_args("external-mcp-notice-saved", &args);
                self.external_mcp.set_notice(Some(notice));
                self.clear_external_mcp_form_inputs();
            }
            BridgeEvent::ExternalMcpServerToggled { server, servers } => {
                self.external_mcp.set_error(None);
                self.external_mcp.set_servers(servers);
                let mut args = FluentArgs::new();
                args.set("name", server.name);
                let notice = self
                    .catalog
                    .lookup_args("external-mcp-notice-toggled", &args);
                self.external_mcp.set_notice(Some(notice));
            }
            BridgeEvent::ExternalMcpServerDeleted { deleted, servers } => {
                self.external_mcp.set_error(None);
                self.external_mcp.set_servers(servers);
                let mut args = FluentArgs::new();
                args.set("name", deleted);
                let notice = self
                    .catalog
                    .lookup_args("external-mcp-notice-removed", &args);
                self.external_mcp.set_notice(Some(notice));
            }
            BridgeEvent::EditRefused { command } => {
                self.apply_refused_edit(*command);
                return;
            }
            BridgeEvent::ActionError { kind, reason } => {
                if kind == BridgeActionErrorKind::ExportJob {
                    self.export_starts_pending = self.export_starts_pending.saturating_sub(1);
                }
                if matches!(
                    kind,
                    BridgeActionErrorKind::ImportMedia
                        | BridgeActionErrorKind::RelinkMedia
                        | BridgeActionErrorKind::ConsolidateMedia
                ) {
                    self.media_requests_in_flight = self.media_requests_in_flight.saturating_sub(1);
                    self.sync_media_busy();
                    if kind == BridgeActionErrorKind::ImportMedia
                        && let Some(pending) = self.media_pending_import_path.take()
                        && self.media_import_input.text.is_empty()
                    {
                        self.media_import_input = TextEdit::default();
                        self.media_import_input.text = pending;
                    }
                    if kind == BridgeActionErrorKind::RelinkMedia
                        && let Some(pending) = self.media_pending_relink_path.take()
                        && self.media_relink_input.text.is_empty()
                    {
                        self.media_relink_input = TextEdit::default();
                        self.media_relink_input.text = pending;
                    }
                }
                if kind == BridgeActionErrorKind::Undo {
                    self.transcript_undo_pending = false;
                }
                if matches!(
                    kind,
                    BridgeActionErrorKind::RestoreSnapshot | BridgeActionErrorKind::UndoChatTurn
                ) {
                    self.restore_in_flight = false;
                }
                let localized_reason = if matches!(
                    kind,
                    BridgeActionErrorKind::FetchSkills | BridgeActionErrorKind::ToggleSkill
                ) {
                    localize_skill_error_reason(&self.catalog, &reason)
                } else {
                    localize_client_error_reason(&self.catalog, &reason)
                };
                let mut args = FluentArgs::new();
                args.set("reason", localized_reason);
                if kind == BridgeActionErrorKind::TranscriptCut {
                    let matches_active = self.pending_transcript_cut.as_ref().is_some_and(
                        |(_, pending_dir)| {
                            self.active_mirror
                                .as_ref()
                                .is_some_and(|m| m.project_dir() == pending_dir.as_path())
                        },
                    );
                    if matches_active {
                        self.pending_transcript_cut = None;
                        self.transcript_panel.set_cut_pending(false);
                        self.transcript_panel.set_notice(None);
                        self.transcript_panel.set_error(Some(
                            self.catalog.lookup_args("transcript-cut-failed", &args),
                        ));
                    }
                    return;
                }
                if kind == BridgeActionErrorKind::ChatConfig {
                    self.show_chat_error(&reason);
                    return;
                }
                if kind == BridgeActionErrorKind::Chat {
                    // A failed chat request is the moment a stale "ready" would mislead.
                    self.request_chat_agent_check(true);
                    self.chat_submit_pending = false;
                    if let Some(pending) = self.chat_pending_prompt.take()
                        && self.chat_input.text.is_empty()
                    {
                        self.chat_input = TextEdit::default();
                        self.chat_input.text = pending;
                    }
                    let pending_attachments =
                        std::mem::take(&mut self.chat_pending_attachments);
                    self.chat
                        .restore_pending_attachments(pending_attachments);
                    self.chat_pending_attachments.clear();
                    self.chat.set_cancel_requested(false);
                    self.show_chat_error(&reason);
                    return;
                }
                if kind == BridgeActionErrorKind::ListMediaTools {
                    let current_dir = self
                        .active_mirror
                        .as_ref()
                        .map(|m| m.project_dir().to_path_buf());
                    let is_stale = self
                        .media_tools_pending_projects
                        .pop_front()
                        .is_some_and(|expected_dir| expected_dir != current_dir);
                    if is_stale {
                        return;
                    }
                }
                let key = match kind {
                    BridgeActionErrorKind::CreateProject => "switcher-create-failed",
                    BridgeActionErrorKind::OpenProject => "switcher-open-failed",
                    BridgeActionErrorKind::Undo => "palette-undo-failed",
                    BridgeActionErrorKind::Redo => "palette-redo-failed",
                    BridgeActionErrorKind::FetchCommands => "palette-commands-failed",
                    BridgeActionErrorKind::FetchPlugins => "plugins-fetch-failed",
                    BridgeActionErrorKind::FetchSkills => "skills-fetch-failed",
                    BridgeActionErrorKind::ToggleSkill => "skills-toggle-failed",
                    BridgeActionErrorKind::ApplyBrandKit => "brand-kit-apply-failed",
                    BridgeActionErrorKind::ApplyPlatformPreset => "platform-preset-apply-failed",
                    BridgeActionErrorKind::InstantiateCopyTemplate => "copy-doc-template-failed",
                    BridgeActionErrorKind::Transaction => "tx-dispatch-failed",
                    BridgeActionErrorKind::TranscriptCut => "transcript-cut-failed",
                    BridgeActionErrorKind::FetchSnapshots => "time-travel-fetch-failed",
                    BridgeActionErrorKind::CreateSnapshot => "time-travel-create-failed",
                    BridgeActionErrorKind::RestoreSnapshot => "time-travel-restore-failed",
                    BridgeActionErrorKind::UndoChatTurn => "turn-receipt-undo-failed",
                    BridgeActionErrorKind::ExportJob => "export-action-failed",
                    BridgeActionErrorKind::Chat => "chat-action-failed",
                    BridgeActionErrorKind::ChatConfig => "chat-action-failed",
                    BridgeActionErrorKind::ImportMedia => "media-import-failed",
                    BridgeActionErrorKind::RelinkMedia => "media-relink-failed",
                    BridgeActionErrorKind::ConsolidateMedia => "media-consolidate-failed",
                    BridgeActionErrorKind::ExternalMcp => "external-mcp-action-failed",
                    BridgeActionErrorKind::Secrets => "providers-secrets-failed",
                    BridgeActionErrorKind::MediaJob | BridgeActionErrorKind::ListMediaTools => {
                        "media-jobs-action-failed"
                    }
                };
                let msg = self.catalog.lookup_args(key, &args);
                if matches!(kind, BridgeActionErrorKind::MediaJob) {
                    self.matte_start_in_flight = false;
                }
                if kind == BridgeActionErrorKind::Secrets
                    || (kind == BridgeActionErrorKind::MediaJob && self.providers_drawer.is_open())
                {
                    self.providers_drawer.set_status_message(None);
                    self.providers_drawer.set_error_message(Some(msg.clone()));
                }
                if kind == BridgeActionErrorKind::MediaJob && self.video_gen_drawer.is_open() {
                    self.video_gen_drawer.set_status_message(None);
                    self.video_gen_drawer.set_error_message(Some(msg.clone()));
                }
                if matches!(
                    kind,
                    BridgeActionErrorKind::MediaJob | BridgeActionErrorKind::ListMediaTools
                ) && self.image_gen_drawer.is_open()
                {
                    self.image_gen_drawer.set_status_message(None);
                    self.image_gen_drawer.set_error_message(Some(msg.clone()));
                }
                self.error_banner = Some(msg.clone());
                self.time_travel.set_notice(None);
                if kind == BridgeActionErrorKind::ExternalMcp {
                    self.external_mcp.set_notice(None);
                    self.external_mcp.set_error(Some(msg.clone()));
                }
                if matches!(
                    kind,
                    BridgeActionErrorKind::ImportMedia
                        | BridgeActionErrorKind::RelinkMedia
                        | BridgeActionErrorKind::ConsolidateMedia
                ) {
                    self.smart_media_panel.set_notice(None);
                    self.smart_media_panel.set_error(Some(msg.clone()));
                }
                if matches!(
                    kind,
                    BridgeActionErrorKind::FetchPlugins | BridgeActionErrorKind::FetchSkills
                ) {
                    self.skills_panel.fail_reload(msg.clone());
                }
                if kind == BridgeActionErrorKind::ToggleSkill {
                    self.skills_panel.fail_oldest_pending_toggle(msg.clone());
                }
                if matches!(
                    kind,
                    BridgeActionErrorKind::FetchSnapshots
                        | BridgeActionErrorKind::CreateSnapshot
                        | BridgeActionErrorKind::RestoreSnapshot
                        | BridgeActionErrorKind::Undo
                        | BridgeActionErrorKind::Redo
                ) {
                    self.time_travel.set_error(Some(msg.clone()));
                }
                if kind == BridgeActionErrorKind::UndoChatTurn {
                    self.chat.set_chat_error(Some(msg.clone()));
                }
                if answered.as_ref().is_some_and(|request| *request != CopyDocRequest::History) {
                    self.copy_doc_editor.set_error_message(Some(msg));
                }
                self.pending_select_page_id = None;
                self.pending_select_copy_doc_id = None;
                self.pending_copy_notice = None;
                self.pending_layer_preview = None;
                self.deliverables_panel.clear_pending_select();
            }
        }
        // Pace mid-session Time Travel restores/undo/redo across two 8.33 ms frames when the
        // drawer overlay is open (including co-arriving WebSocket `ProjectsUpdated` broadcasts)
        // so updating the drawer/sidebar and mounting a different Static/Timed canvas composition
        // never burst a single 120Hz frame over budget.
        let defer_canvas_refresh =
            self.time_travel.is_open() && self.view_rebuilds.count() > 0;
        if defer_canvas_refresh {
            self.pending_canvas_refresh = true;
        } else {
            self.pending_canvas_refresh = false;
            self.refresh_active_canvas();
        }
        self.sync_copy_doc_editor(force_copy_sync);
        // The user asked to see the new content, also when it equals the committed content (so the
        // sync saw no change) or when the new doc took over the ID and path of a removed one.
        for (deliverable_id, copy_doc_id) in &written_docs {
            if let Some(text) = self
                .copy_doc_editor
                .replace_draft_of(deliverable_id, copy_doc_id)
            {
                self.set_copy_doc_edit_text(text);
            }
            if self.copy_doc_editor.is_open(deliverable_id, copy_doc_id)
                && let Some(CopyDocRequest::Template { template_name, .. }) = &answered
            {
                let mut args = FluentArgs::new();
                args.set("name", template_name.clone());
                confirmed_copy_notice = Some(
                    self.catalog
                        .lookup_args("copy-doc-template-inserted-notice", &args),
                );
            }
        }
        if self.active_mirror.as_ref().map(ReadOnlyMirror::project_dir) != prev_dir.as_deref() {
            self.open_deliverable_with_unsaved_draft();
        }
        if let Some(notice) = confirmed_copy_notice {
            self.copy_doc_editor.set_status_notice(Some(notice));
        }
        if self.export_drawer.is_open()
            && let Some(mirror) = &self.active_mirror
        {
            self.export_drawer.sync_with_project(
                mirror.project(),
                self.layout.selection().selected_deliverable_id.as_deref(),
            );
        }
        if self.palette.is_open() {
            self.refresh_palette_items();
        }
    }

    fn refresh_active_canvas(&mut self) {
        self.pending_canvas_refresh = false;
        let Some(mirror) = self.active_mirror.as_ref() else {
            self.deliverables_panel.reset();
            self.layers_panel.reset();
            self.transcript_panel.reset();
            self.pending_transcript_cut = None;
            self.transcript_undo_pending = false;
            self.active_static_canvas = None;
            self.base_static_scene = None;
            self.canvas_manipulation.clear_selection();
            self.cancel_inpaint_mask_overlay();
            self.pending_layer_preview = None;
            self.layout.selection_mut().selected_layer_id = None;
            self.video_playback = None;
            self.selected_timeline_clip = None;
            self.timeline_clip_keys.clear();
            self.active_safe_zone_preset = None;
            return;
        };
        let proj = mirror.project();
        let prev_selected_deliv = self.layout.selection().selected_deliverable_id.clone();
        let (next_selected_deliv, should_clear_canvas_selection) = self
            .deliverables_panel
            .reconcile_with_project_and_composition(
                proj,
                prev_selected_deliv.as_deref(),
                self.selected_composition_id.as_deref(),
            );
        if next_selected_deliv != prev_selected_deliv {
            self.layout.selection_mut().selected_deliverable_id = next_selected_deliv;
            if should_clear_canvas_selection {
                self.selected_composition_id = None;
                self.selected_page_id = None;
                self.selected_timeline_clip = None;
                self.layers_panel.reset();
                self.canvas_zoom = 1.0;
                self.canvas_pan = [0.0, 0.0];
            }
        }
        let selected_deliv = self.layout.selection().selected_deliverable_id.clone();

        if let Some(pending) = self.pending_select_page_id.as_deref()
            && let Some((_, _, pages)) = resolve_active_static_composition(
                proj,
                selected_deliv.as_deref(),
                self.selected_composition_id.as_deref(),
            )
            && pages.iter().any(|p| p.id == pending)
        {
            self.selected_page_id = self.pending_select_page_id.take();
        }

        let evaluated = evaluate_active_static_canvas(
            mirror.project_dir(),
            proj,
            mirror.revision(),
            selected_deliv.as_deref(),
            self.selected_composition_id.as_deref(),
            self.selected_page_id.as_deref(),
        );
        if let Some(mut canvas) = evaluated {
            let page_was_open = self.active_static_canvas.as_ref().is_some_and(|prev| {
                prev.project_dir == canvas.project_dir
                    && prev.composition_id == canvas.composition_id
                    && prev.page_id == canvas.page_id
            });
            let canvas_target_changed = self.active_static_canvas.as_ref().is_some_and(|prev| {
                prev.composition_id != canvas.composition_id || prev.page_id != canvas.page_id
            });
            self.selected_composition_id = Some(canvas.composition_id.clone());
            self.selected_page_id = Some(canvas.page_id.clone());
            self.video_playback = None;
            self.selected_timeline_clip = None;
            self.timeline_clip_keys.clear();
            self.pending_layer_preview = None;

            if canvas_target_changed {
                self.canvas_manipulation.clear_selection();
            }
            let mut inspected_layer_id = None;
            let mut layer_is_editable_again = false;
            if let Some((_, _, pages)) = resolve_active_static_composition(
                proj,
                selected_deliv.as_deref(),
                Some(canvas.composition_id.as_str()),
            ) && let Some(active_page) = pages.get(canvas.page_index)
            {
                self.canvas_manipulation.sync_with_page(active_page);
                // The Inspector keeps showing a Layer that was locked or hidden. The canvas takes it
                // back as soon as it can be edited again.
                if self.canvas_manipulation.selected_layer_id.is_none()
                    && !canvas_target_changed
                    && let Some(layer_id) = self.layout.selection().selected_layer_id.clone()
                {
                    layer_is_editable_again = self
                        .canvas_manipulation
                        .select_layer(active_page, &layer_id);
                    inspected_layer_id = active_page
                        .layers
                        .iter()
                        .any(|layer| layer.id == layer_id)
                        .then_some(layer_id);
                }
            } else {
                self.canvas_manipulation.clear_selection();
            }
            self.layout.selection_mut().selected_layer_id = self
                .canvas_manipulation
                .selected_layer_id
                .clone()
                .or(inspected_layer_id);

            self.base_static_scene = Some(canvas.scene.clone());
            if let Some(drag) = self.canvas_manipulation.active_drag()
                && drag.composition_id == canvas.composition_id
                && drag.page_id == canvas.page_id
            {
                canvas.scene = apply_preview_transform_to_scene(
                    &canvas.scene,
                    &drag.layer_id,
                    drag.preview_transform,
                );
            }
            self.active_static_canvas = Some(canvas);
            self.layers_panel
                .reconcile_with_project(proj, self.selected_composition_id.as_deref());
            self.transcript_panel.reconcile_with_view(None, 0);
            self.reconcile_inpaint_mask_overlay();
            if (!page_was_open || layer_is_editable_again) && !self.turn_compare.is_active() {
                self.reopen_kept_inpaint_mask();
            }
            self.refresh_active_safe_zone_preset();
            return;
        }
        self.active_static_canvas = None;
        self.base_static_scene = None;
        self.canvas_manipulation.clear_selection();
        self.kept_inpaint_masks
            .close(&mut self.inpaint_mask, &mut self.inpaint_prompt_edit);
        self.pending_layer_preview = None;
        self.layout.selection_mut().selected_layer_id = None;

        // No static composition active: check for a timed video composition.
        let same_timed = self.video_playback.as_ref().is_some_and(|vp| {
            let resolved = crate::playback::resolve_active_timed_composition(
                proj,
                selected_deliv.as_deref(),
                self.selected_composition_id.as_deref(),
            );
            resolved.is_some_and(|meta| meta.composition_id == vp.meta().composition_id)
        });

        if same_timed {
            let proj_dir = mirror.project_dir().to_path_buf();
            let rev = mirror.revision();
            if let Some(vp) = self.video_playback.as_mut()
                && !vp.sync_project(&proj_dir, proj, rev)
            {
                self.video_playback = None;
            }
        } else {
            let initial_ticks = self
                .initial_start_time_secs
                .take()
                .map(seconds_to_ticks)
                .unwrap_or(Ticks::ZERO);
            let settle_initial = self.headless && self.view_rebuilds.count() == 0;
            let controller = VideoPlaybackController::open_for_project_with_settle(
                mirror.project_dir(),
                proj,
                mirror.revision(),
                selected_deliv.as_deref(),
                self.selected_composition_id.as_deref(),
                initial_ticks,
                self.autoplay,
                self.video_wakeup.clone(),
                self.headless,
                settle_initial,
            );
            if let Some(vp) = &controller {
                self.selected_composition_id = Some(vp.meta().composition_id.clone());
            }
            self.video_playback = controller;
        }

        if let Some(vp) = &self.video_playback {
            let comp_id = vp.meta().composition_id.clone();
            if let Some((pending_track, pending_clip)) = self.pending_select_clip.take() {
                let candidate = SelectedTimelineClip {
                    track_id: pending_track,
                    clip_id: pending_clip,
                    is_audio: false,
                };
                self.selected_timeline_clip =
                    resolve_selected_clip(proj, &comp_id, Some(&candidate));
            } else {
                self.selected_timeline_clip =
                    resolve_selected_clip(proj, &comp_id, self.selected_timeline_clip.as_ref());
            }

            self.layers_panel
                .reconcile_with_project(proj, Some(comp_id.as_str()));
            let tr_view = resolve_active_transcript_view(
                proj,
                mirror.transcript_docs(),
                selected_deliv.as_deref(),
                Some(comp_id.as_str()),
                &self.transcript_panel,
            );
            self.transcript_panel.reconcile_with_view(
                tr_view.as_ref().map(|v| v.transcript_id.as_str()),
                tr_view.as_ref().map_or(0, |v| v.total_word_count),
            );
            let plan = collect_composition_cache_plan(mirror.project_dir(), proj, &comp_id);
            self.sync_timeline_media_cache(plan);
        } else {
            self.selected_timeline_clip = None;
            self.timeline_clip_keys.clear();
            let active_comp_id = self.active_composition_id();
            if let Some(mirror) = self.active_mirror.as_ref() {
                self.layers_panel
                    .reconcile_with_project(mirror.project(), active_comp_id.as_deref());
            }
            self.transcript_panel.reconcile_with_view(None, 0);
        }

        self.refresh_active_safe_zone_preset();
        self.refresh_video_live_hud();
    }

    fn sync_timeline_media_cache(&mut self, plan: CompositionCachePlan) {
        self.timeline_clip_keys = plan.clip_keys;

        let mut missing_jobs = Vec::new();
        for job in plan.jobs {
            if self.timeline_pixel_cache.contains_key(&job.key)
                || self.timeline_cache_in_flight.contains(&job.key)
            {
                continue;
            }
            self.timeline_cache_in_flight.insert(job.key.clone());
            missing_jobs.push(job);
        }

        if !missing_jobs.is_empty() {
            // Block synchronously only during pre-frame-0 startup so initial snapshots have
            // warmed filmstrips/waveforms without stalling subsequent 120Hz poll() frames.
            if self.view_rebuilds.count() == 0 {
                self.timeline_cache_worker.submit_jobs(missing_jobs);
                if self.headless {
                    let _ = self
                        .timeline_cache_worker
                        .wait_until_idle(HEADLESS_CACHE_TIMEOUT);
                    let _ = self.drain_timeline_cache_results();
                }
            } else {
                // Defer background FFmpeg filmstrip/waveform decode submission by one tick so it
                // never competes for CPU/L3 cache with the composition-switch layout frame.
                self.pending_timeline_cache_jobs.extend(missing_jobs);
            }
        }

        if self.timeline_pixel_cache.len() > MAX_IN_MEMORY_TIMELINE_PIXELS {
            let active_keys: HashSet<TimelineCacheContentKey> =
                self.timeline_clip_keys.values().cloned().collect();
            self.timeline_pixel_cache
                .retain(|k, _| active_keys.contains(k));
        }
    }

    fn drain_timeline_cache_results(&mut self) -> bool {
        let results = self.timeline_cache_worker.drain_results();
        if results.is_empty() {
            return false;
        }
        let mut updated = false;
        for result in results {
            let _ = self.timeline_cache_in_flight.remove(&result.key);
            if !result.failed && result.width > 0 && result.height > 0 {
                let pixels = Pixels::from_shared(result.width, result.height, result.rgba);
                self.timeline_pixel_cache.insert(result.key, pixels);
                updated = true;
            }
        }
        updated
    }

    fn refresh_video_live_hud(&mut self) {
        let Some(video) = self.video_playback.as_ref() else {
            return;
        };
        let locale = self.catalog.resolved_locale();
        if self.video_hud_cache.locale != locale {
            self.video_hud_cache = VideoHudCache {
                locale: locale.to_string(),
                ..VideoHudCache::default()
            };
        }

        let playhead = video.playhead();
        if self.video_hud_cache.playhead != Some(playhead) {
            self.video_hud_cache.playhead = Some(playhead);
            self.live_timecode.set(format_timecode(playhead));
        }

        let frame_idx = video.current_frame_index();
        if self.video_hud_cache.frame_idx != Some(frame_idx) {
            self.video_hud_cache.frame_idx = Some(frame_idx);
            let mut frame_args = FluentArgs::new();
            frame_args.set("frame", format!("{frame_idx:04}"));
            self.live_frame_badge.set(
                self.catalog
                    .lookup_args("video-hud-frame-badge", &frame_args),
            );
        }

        let playing = video.is_playing();
        if self.video_hud_cache.playing != Some(playing) {
            self.video_hud_cache.playing = Some(playing);
            let status_key = if playing {
                "transport-status-playing"
            } else {
                "transport-status-paused"
            };
            self.live_transport_status
                .set(self.catalog.lookup(status_key));
        }

        let fps = video.frame_rate();
        let fps_key = (fps.num, fps.den);
        if self.video_hud_cache.fps != Some(fps_key) {
            self.video_hud_cache.fps = Some(fps_key);
            let mut fps_args = FluentArgs::new();
            fps_args.set("fps", format_frame_rate(fps));
            self.live_video_telemetry.set(
                self.catalog
                    .lookup_args("video-hud-telemetry-badge", &fps_args),
            );
        }

        let progress = video.normalized_progress();
        self.live_playhead_progress.set(progress);
        let travel = (self.playhead_track_width - PLAYHEAD_NEEDLE_W).max(0.0);
        self.live_playhead_offset.set([progress * travel, 0.0]);
    }

    fn set_playhead_track_width(&mut self, width: f32) {
        if width.is_finite() && width > 0.0 && (width - self.playhead_track_width).abs() > 0.5 {
            self.playhead_track_width = width;
            if let Some(video) = self.video_playback.as_ref() {
                let progress = video.normalized_progress();
                let travel = (self.playhead_track_width - PLAYHEAD_NEEDLE_W).max(0.0);
                self.live_playhead_offset.set([progress * travel, 0.0]);
            }
        }
    }

    fn tick_video_playback(&mut self, t: f64) {
        let stepped = match (&self.active_mirror, self.video_playback.as_mut()) {
            (Some(mirror), Some(video)) => video.tick(mirror.project(), t),
            _ => false,
        };
        if stepped {
            self.refresh_video_live_hud();
        }
    }

    fn toggle_video_playback(&mut self) {
        let mut started_playing = false;
        if let Some(video) = self.video_playback.as_mut() {
            video.toggle_play();
            started_playing = video.is_playing();
            self.refresh_video_live_hud();
        }
        if started_playing {
            self.dismiss_turn_compare();
        }
    }

    fn reset_video_playback(&mut self) {
        if let (Some(mirror), Some(video)) = (&self.active_mirror, self.video_playback.as_mut()) {
            video.seek_to(mirror.project(), Ticks::ZERO);
            self.refresh_video_live_hud();
        }
        self.refresh_turn_compare_for_active_target();
    }

    fn scrub_video_playhead(&mut self, fraction: f32, settle_headless: bool) {
        if let (Some(mirror), Some(video)) = (&self.active_mirror, self.video_playback.as_mut()) {
            let _ = video.scrub_normalized(mirror.project(), fraction, settle_headless);
            self.refresh_video_live_hud();
        }
        if settle_headless {
            self.refresh_turn_compare_for_active_target();
        }
    }

    /// A click on a Deliverable in the sidebar. A click on the open one changes nothing.
    pub(crate) fn choose_deliverable(&mut self, deliverable_id: String) {
        if self.layout.selection().selected_deliverable_id.as_ref() != Some(&deliverable_id) {
            self.select_deliverable(deliverable_id);
        }
    }

    pub(crate) fn select_deliverable(&mut self, deliverable_id: String) {
        self.force_sync_copy_doc_draft_from_input();
        self.layout.selection_mut().selected_deliverable_id = Some(deliverable_id);
        self.selected_composition_id = None;
        self.selected_page_id = None;
        self.selected_timeline_clip = None;
        self.reset_canvas_viewport();
        self.canvas_manipulation.clear_selection();
        self.cancel_inpaint_mask_overlay();
        self.pending_layer_preview = None;
        self.pending_select_copy_doc_id = None;
        self.pending_copy_notice = None;
        self.layout.selection_mut().selected_layer_id = None;
        self.layers_panel.reset();
        self.transcript_panel.clear_selection();
        self.transcript_panel.set_error(None);
        self.transcript_panel.set_notice(None);
        self.refresh_active_canvas();
        self.sync_copy_doc_editor(false);
        self.refresh_turn_compare_for_active_target();
    }

    pub(crate) fn active_deliverable_item(&self) -> Option<DeliverableListItem> {
        let mirror = self.active_mirror.as_ref()?;
        resolve_active_deliverable_item(
            mirror.project(),
            self.layout.selection().selected_deliverable_id.as_deref(),
        )
    }

    pub(crate) fn trigger_create_deliverable(&mut self, kind: DeliverableCompositionKind) {
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let raw_input = self.deliverables_create_input.text.trim().to_string();
        let name = if raw_input.is_empty() {
            let next_idx = mirror.project().deliverables.len().saturating_add(1) as i64;
            let mut args = FluentArgs::new();
            args.set("index", next_idx);
            self.catalog.lookup_args(kind.default_name_key(), &args)
        } else {
            raw_input
        };
        let default_page_name = self.catalog.lookup("deliverables-default-page-name");
        let tx_label = self.catalog.lookup(kind.create_tx_label_key());

        match build_create_deliverable_transaction(
            mirror.project(),
            kind,
            &name,
            &default_page_name,
            tx_label,
        ) {
            Ok(created) => {
                self.deliverables_create_input = TextEdit::default();
                self.deliverables_panel
                    .set_pending_select(created.deliverable_id);
                self.dispatch_tx(created.transaction);
            }
            Err(err) => {
                let reason = localize_deliverable_action_error(&self.catalog, &err);
                let mut args = FluentArgs::new();
                args.set("reason", reason);
                self.error_banner = Some(self.catalog.lookup_args("tx-dispatch-failed", &args));
            }
        }
    }

    pub(crate) fn begin_rename_deliverable(&mut self, deliverable_id: String, tx: &mut Tx) {
        self.deliverables_rename_input = TextEdit::default();
        self.deliverables_panel.begin_rename(deliverable_id.clone());
        tx.focus(format!("deliverable-rename-input-{deliverable_id}"), false);
    }

    pub(crate) fn cancel_rename_deliverable(&mut self) {
        self.deliverables_panel.cancel_rename();
        self.deliverables_rename_input = TextEdit::default();
    }

    pub(crate) fn confirm_rename_deliverable(&mut self) {
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let Some(deliverable_id) = self.deliverables_panel.renaming_id().map(str::to_string) else {
            return;
        };
        let tx_label = self.catalog.lookup("deliverables-tx-rename");
        match build_rename_deliverable_transaction(
            mirror.project(),
            &deliverable_id,
            &self.deliverables_rename_input.text,
            tx_label,
        ) {
            Ok(tx) => {
                self.deliverables_panel.cancel_rename();
                self.deliverables_rename_input = TextEdit::default();
                self.dispatch_tx(tx);
            }
            Err(DeliverableActionError::UnchangedName { id: _ }) => {
                self.cancel_rename_deliverable();
            }
            Err(err) => {
                let reason = localize_deliverable_action_error(&self.catalog, &err);
                let mut args = FluentArgs::new();
                args.set("reason", reason);
                self.error_banner = Some(self.catalog.lookup_args("tx-dispatch-failed", &args));
            }
        }
    }

    pub(crate) fn toggle_layer_container_collapsed(&mut self, container_id: String) {
        let _ = self.layers_panel.toggle_collapsed(&container_id);
    }

    pub(crate) fn select_layer_page_from_tree(&mut self, page_id: String) {
        self.select_slide_page(page_id);
    }

    pub(crate) fn select_layer_from_tree(&mut self, page_id: String, layer_id: String) {
        if self.selected_page_id.as_deref() != Some(page_id.as_str()) {
            self.selected_page_id = Some(page_id);
            self.canvas_manipulation.clear_selection();
            self.cancel_inpaint_mask_overlay();
            self.pending_layer_preview = None;
            self.layout.selection_mut().selected_layer_id = None;
            self.refresh_active_canvas();
            self.refresh_turn_compare_for_active_target();
        }
        // Also a mask that the Page just brought back.
        if self.inpaint_mask.target_layer_id() != Some(layer_id.as_str()) {
            self.cancel_inpaint_mask_overlay();
        }
        if self.canvas_manipulation.is_dragging() {
            self.restore_committed_canvas_scene();
        }
        let selected_deliv = self.layout.selection().selected_deliverable_id.as_deref();
        if let Some((_, _, page)) = resolve_active_static_page(
            self.active_mirror.as_ref(),
            self.active_static_canvas.as_ref(),
            selected_deliv,
        ) && page.layers.iter().any(|l| l.id == layer_id)
        {
            // The canvas refuses a locked or hidden Layer, so that one is only inspected.
            let _ = self.canvas_manipulation.select_layer(page, &layer_id);
            self.layout.selection_mut().selected_layer_id = Some(layer_id);
        }
    }

    pub(crate) fn select_timeline_clip_from_tree(&mut self, track_id: String, clip_id: String) {
        let is_audio = self
            .active_mirror
            .as_ref()
            .zip(self.active_composition_id())
            .is_some_and(|(mirror, comp_id)| {
                mirror
                    .project()
                    .audio_tracks(&comp_id)
                    .iter()
                    .any(|track| track.id == track_id)
            });
        self.select_timeline_clip(track_id, clip_id, is_audio);
    }

    pub(crate) fn trigger_toggle_layer_visibility(
        &mut self,
        composition_id: String,
        page_id: String,
        layer_id: String,
    ) {
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let tx_label = self.catalog.lookup("layers-tx-toggle-visibility");
        match build_toggle_layer_visibility_transaction(
            mirror.project(),
            &composition_id,
            &page_id,
            &layer_id,
            tx_label,
        ) {
            Ok(tx) => {
                self.dispatch_tx(tx);
            }
            Err(err) => {
                let reason = localize_layer_tree_action_error(&self.catalog, &err);
                let mut args = FluentArgs::new();
                args.set("reason", reason);
                self.error_banner = Some(self.catalog.lookup_args("tx-dispatch-failed", &args));
            }
        }
    }

    pub(crate) fn trigger_toggle_layer_lock(
        &mut self,
        composition_id: String,
        page_id: String,
        layer_id: String,
    ) {
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let tx_label = self.catalog.lookup("layers-tx-toggle-lock");
        match build_toggle_layer_lock_transaction(
            mirror.project(),
            &composition_id,
            &page_id,
            &layer_id,
            tx_label,
        ) {
            Ok(tx) => {
                self.dispatch_tx(tx);
            }
            Err(err) => {
                let reason = localize_layer_tree_action_error(&self.catalog, &err);
                let mut args = FluentArgs::new();
                args.set("reason", reason);
                self.error_banner = Some(self.catalog.lookup_args("tx-dispatch-failed", &args));
            }
        }
    }

    pub(crate) fn trigger_reorder_layer(
        &mut self,
        composition_id: String,
        page_id: String,
        layer_id: String,
        direction: LayerReorderDirection,
    ) {
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let tx_label = self.catalog.lookup("layers-tx-reorder");
        match build_reorder_layer_transaction(
            mirror.project(),
            &composition_id,
            &page_id,
            &layer_id,
            direction,
            tx_label,
        ) {
            Ok(tx) => {
                self.dispatch_tx(tx);
            }
            Err(
                LayerTreeActionError::LayerLocked { layer_id: _ }
                | LayerTreeActionError::ReorderOutOfBounds {
                    layer_id: _,
                    direction: _,
                },
            ) => {}
            Err(err) => {
                let reason = localize_layer_tree_action_error(&self.catalog, &err);
                let mut args = FluentArgs::new();
                args.set("reason", reason);
                self.error_banner = Some(self.catalog.lookup_args("tx-dispatch-failed", &args));
            }
        }
    }

    fn select_timeline_clip(&mut self, track_id: String, clip_id: String, is_audio: bool) {
        self.selected_timeline_clip = Some(SelectedTimelineClip {
            track_id,
            clip_id,
            is_audio,
        });
    }

    fn trigger_timeline_split(&mut self) {
        let (Some(mirror), Some(video)) = (&self.active_mirror, &self.video_playback) else {
            return;
        };
        let comp_id = video.meta().composition_id.clone();
        let playhead = video.playhead();
        let Some(sel) = resolve_selected_clip(
            mirror.project(),
            &comp_id,
            self.selected_timeline_clip.as_ref(),
        ) else {
            return;
        };
        if sel.is_audio {
            return;
        }
        let tx_label = self.catalog.lookup("timeline-tx-split");
        if let Some((new_clip_id, tx)) = build_split_clip_transaction(
            mirror.project(),
            &comp_id,
            &sel.track_id,
            &sel.clip_id,
            playhead,
            tx_label,
        ) {
            self.pending_select_clip = Some((sel.track_id, new_clip_id));
            self.dispatch_tx(tx);
        }
    }

    fn trigger_timeline_trim_in(&mut self) {
        let (Some(mirror), Some(video)) = (&self.active_mirror, &self.video_playback) else {
            return;
        };
        let comp_id = video.meta().composition_id.clone();
        let playhead = video.playhead();
        let Some(sel) = resolve_selected_clip(
            mirror.project(),
            &comp_id,
            self.selected_timeline_clip.as_ref(),
        ) else {
            return;
        };
        if sel.is_audio {
            return;
        }
        let Some(target_in) = resolve_trim_in_target(
            mirror.project(),
            &comp_id,
            &sel.track_id,
            &sel.clip_id,
            playhead,
        ) else {
            return;
        };
        let tx_label = self.catalog.lookup("timeline-tx-trim-in");
        if let Some(tx) = build_trim_clip_in_transaction(
            mirror.project(),
            &comp_id,
            &sel.track_id,
            &sel.clip_id,
            target_in,
            tx_label,
        ) {
            self.dispatch_tx(tx);
        }
    }

    fn trigger_timeline_trim_out(&mut self) {
        let (Some(mirror), Some(video)) = (&self.active_mirror, &self.video_playback) else {
            return;
        };
        let comp_id = video.meta().composition_id.clone();
        let playhead = video.playhead();
        let Some(sel) = resolve_selected_clip(
            mirror.project(),
            &comp_id,
            self.selected_timeline_clip.as_ref(),
        ) else {
            return;
        };
        if sel.is_audio {
            return;
        }
        let Some(target_dur) = resolve_trim_out_target(
            mirror.project(),
            &comp_id,
            &sel.track_id,
            &sel.clip_id,
            playhead,
        ) else {
            return;
        };
        let tx_label = self.catalog.lookup("timeline-tx-trim-out");
        if let Some(tx) = build_trim_clip_out_transaction(
            mirror.project(),
            &comp_id,
            &sel.track_id,
            &sel.clip_id,
            target_dur,
            tx_label,
        ) {
            self.dispatch_tx(tx);
        }
    }

    fn trigger_timeline_move(&mut self, direction: i64) {
        let (Some(mirror), Some(video)) = (&self.active_mirror, &self.video_playback) else {
            return;
        };
        let comp_id = video.meta().composition_id.clone();
        let Some(sel) = resolve_selected_clip(
            mirror.project(),
            &comp_id,
            self.selected_timeline_clip.as_ref(),
        ) else {
            return;
        };
        if sel.is_audio {
            return;
        }
        let Some(target_in) = resolve_nudge_move_target(
            mirror.project(),
            &comp_id,
            &sel.track_id,
            &sel.clip_id,
            direction,
        ) else {
            return;
        };
        let tx_label = self.catalog.lookup("timeline-tx-move");
        if let Some(tx) = build_move_clip_transaction(
            mirror.project(),
            &comp_id,
            &sel.track_id,
            &sel.clip_id,
            None,
            target_in,
            tx_label,
        ) {
            self.dispatch_tx(tx);
        }
    }

    fn trigger_timeline_ripple_delete(&mut self) {
        let (Some(mirror), Some(video)) = (&self.active_mirror, &self.video_playback) else {
            return;
        };
        let comp_id = video.meta().composition_id.clone();
        let Some(sel) = resolve_selected_clip(
            mirror.project(),
            &comp_id,
            self.selected_timeline_clip.as_ref(),
        ) else {
            return;
        };
        if sel.is_audio {
            return;
        }
        let tx_label = self.catalog.lookup("timeline-tx-ripple-delete");
        if let Some(tx) = build_ripple_delete_clip_transaction(
            mirror.project(),
            &comp_id,
            &sel.track_id,
            &sel.clip_id,
            tx_label,
        ) {
            self.dispatch_tx(tx);
        }
    }

    fn select_slide_page(&mut self, page_id: String) {
        let is_open = self.selected_page_id.as_ref() == Some(&page_id)
            && self
                .active_static_canvas
                .as_ref()
                .is_some_and(|canvas| canvas.page_id == page_id);
        if is_open {
            return;
        }
        self.selected_page_id = Some(page_id);
        self.canvas_manipulation.clear_selection();
        self.cancel_inpaint_mask_overlay();
        self.pending_layer_preview = None;
        self.layout.selection_mut().selected_layer_id = None;
        self.reset_canvas_viewport();
        self.force_sync_copy_doc_draft_from_input();
        self.refresh_active_canvas();
        self.sync_copy_doc_editor(false);
        self.refresh_turn_compare_for_active_target();
    }

    fn reset_canvas_viewport(&mut self) {
        self.canvas_zoom = 1.0;
        self.canvas_pan = [0.0, 0.0];
    }

    fn is_canvas_zoomed_or_panned(&self) -> bool {
        (self.canvas_zoom - 1.0).abs() > 0.005
            || self.canvas_pan[0].abs() > 0.5
            || self.canvas_pan[1].abs() > 0.5
    }

    fn zoom_canvas_by(&mut self, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let next = (self.canvas_zoom * factor).clamp(MIN_VIEWPORT_ZOOM, MAX_VIEWPORT_ZOOM);
        self.canvas_zoom = if (next - 1.0).abs() < 0.01 { 1.0 } else { next };
    }

    fn pan_canvas_by(&mut self, dx: f32, dy: f32) {
        const MAX_PAN_PT: f32 = 16_384.0;
        if !dx.is_finite() || !dy.is_finite() {
            return;
        }
        self.canvas_pan = [
            (self.canvas_pan[0] + dx).clamp(-MAX_PAN_PT, MAX_PAN_PT),
            (self.canvas_pan[1] + dy).clamp(-MAX_PAN_PT, MAX_PAN_PT),
        ];
    }

    pub(crate) fn selected_static_layer_id(&self) -> Option<&str> {
        self.canvas_manipulation
            .selected_layer_id()
            .or(self.layout.selection().selected_layer_id.as_deref())
    }

    pub(crate) fn active_static_page_ref(
        &self,
    ) -> Option<(&zonda_doc::Project, &ActiveStaticCanvas, &Page)> {
        self.active_static_page()
    }

    pub(crate) fn active_static_page_index(&self) -> usize {
        self.active_static_canvas
            .as_ref()
            .map_or(0, |active| active.page_index)
    }

    pub(crate) fn effective_layer_transform_for_inspector(
        &self,
        layer_id: &str,
        fallback: Transform2D,
    ) -> Transform2D {
        self.effective_selected_layer_transform(layer_id)
            .unwrap_or(fallback)
    }

    pub(crate) fn trigger_inspector_layer_transform(
        &mut self,
        comp_id: String,
        page_id: String,
        layer_id: String,
        transform: Transform2D,
    ) {
        let tx_label = self.catalog.lookup("inspector-tx-transform-layer");
        if let Some(tx) =
            build_inspector_transform_tx(&comp_id, &page_id, &layer_id, transform, tx_label)
        {
            self.dispatch_tx(tx);
        }
    }

    pub(crate) fn trigger_inspector_layer_opacity(
        &mut self,
        comp_id: String,
        page_id: String,
        layer_id: String,
        opacity: f32,
    ) {
        let tx_label = self.catalog.lookup("inspector-tx-layer-opacity");
        if let Some(tx) =
            build_inspector_layer_opacity_tx(&comp_id, &page_id, &layer_id, opacity, tx_label)
        {
            self.dispatch_tx(tx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn trigger_inspector_text_font_size(
        &mut self,
        comp_id: String,
        page_id: String,
        layer_id: String,
        content_text: String,
        language: String,
        style: DocTextStyle,
        next_size: f32,
    ) {
        let tx_label = self.catalog.lookup("inspector-tx-text-font-size");
        if let Some(tx) = build_inspector_text_font_size_tx(
            &comp_id,
            &page_id,
            &layer_id,
            &content_text,
            &language,
            style,
            next_size,
            tx_label,
        ) {
            self.dispatch_tx(tx);
        }
    }

    pub(crate) fn trigger_inspector_clip_opacity(
        &mut self,
        comp_id: String,
        track_id: String,
        clip_id: String,
        opacity: f32,
    ) {
        let tx_label = self.catalog.lookup("inspector-tx-clip-opacity");
        if let Some(tx) =
            build_inspector_clip_opacity_tx(&comp_id, &track_id, &clip_id, opacity, tx_label)
        {
            self.dispatch_tx(tx);
        }
    }

    pub(crate) fn trigger_inspector_shape_fill(
        &mut self,
        comp_id: String,
        page_id: String,
        layer_id: String,
        fill: ShapeFill,
    ) {
        let tx_label = self.catalog.lookup("inspector-tx-shape-fill");
        if let Some(tx) =
            build_inspector_shape_fill_tx(&comp_id, &page_id, &layer_id, fill, tx_label)
        {
            self.dispatch_tx(tx);
        }
    }

    pub(crate) fn trigger_inspector_shape_stroke(
        &mut self,
        comp_id: String,
        page_id: String,
        layer_id: String,
        stroke: ShapeStrokeUpdate,
    ) {
        let tx_label = self.catalog.lookup("inspector-tx-shape-stroke");
        if let Some(tx) =
            build_inspector_shape_stroke_tx(&comp_id, &page_id, &layer_id, stroke, tx_label)
        {
            self.dispatch_tx(tx);
        }
    }

    pub(crate) fn trigger_inspector_shape_corner_radius(
        &mut self,
        comp_id: String,
        page_id: String,
        layer_id: String,
        corner_radius: f32,
    ) {
        let tx_label = self.catalog.lookup("inspector-tx-shape-corner-radius");
        if let Some(tx) = build_inspector_shape_corner_radius_tx(
            &comp_id,
            &page_id,
            &layer_id,
            corner_radius,
            tx_label,
        ) {
            self.dispatch_tx(tx);
        }
    }

    pub(crate) fn trigger_insert_shape_layer(&mut self, preset: QuickShapePreset) {
        let layer_name = self.catalog.lookup(preset.title_key());
        let tx_label = self.catalog.lookup("layers-tx-insert-shape");
        if let Some((project, active, page)) = self.active_static_page() {
            let comp_id = active.composition_id.clone();
            let page_id = page.id.clone();
            match build_insert_shape_layer_transaction(
                project, &comp_id, &page_id, preset, layer_name, tx_label,
            ) {
                Ok(tx) => {
                    self.dispatch_tx(tx);
                }
                Err(err) => {
                    self.error_banner =
                        Some(localize_layer_tree_action_error(&self.catalog, &err));
                }
            }
            return;
        }
        let Some(comp_id) = self.active_composition_id() else {
            return;
        };
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let playhead = self.video_hud_cache.playhead.unwrap_or(Ticks::ZERO);
        match build_insert_timed_shape_transaction(
            mirror.project(),
            &comp_id,
            preset,
            playhead,
            layer_name,
            tx_label,
        ) {
            Ok(tx) => {
                self.dispatch_tx(tx);
            }
            Err(err) => {
                self.error_banner = Some(localize_layer_tree_action_error(&self.catalog, &err));
            }
        }
    }

    fn set_static_viewport_rect(&mut self, rect: [f32; 4]) -> bool {
        if rect.iter().all(|v| v.is_finite()) && rect[2] > 0.0 && rect[3] > 0.0 {
            let changed = self
                .static_viewport_rect
                .is_none_or(|prev| prev.iter().zip(rect.iter()).any(|(a, b)| (a - b).abs() > 0.5));
            self.static_viewport_rect = Some(rect);
            changed
        } else {
            false
        }
    }

    fn set_video_viewport_rect(&mut self, rect: [f32; 4]) -> bool {
        if rect.iter().all(|v| v.is_finite()) && rect[2] > 0.0 && rect[3] > 0.0 {
            let changed = self
                .video_viewport_rect
                .is_none_or(|prev| prev.iter().zip(rect.iter()).any(|(a, b)| (a - b).abs() > 0.5));
            self.video_viewport_rect = Some(rect);
            changed
        } else {
            false
        }
    }

    fn active_static_page(&self) -> Option<(&zonda_doc::Project, &ActiveStaticCanvas, &Page)> {
        resolve_active_static_page(
            self.active_mirror.as_ref(),
            self.active_static_canvas.as_ref(),
            self.layout.selection().selected_deliverable_id.as_deref(),
        )
    }

    fn static_viewport_transform(&self) -> Option<CanvasViewportTransform> {
        let active = self.active_static_canvas.as_ref()?;
        let slot_rect = self.static_viewport_rect?;
        let (pass_origin, scale) = self
            .viewport_site_metrics
            .lock()
            .ok()
            .and_then(|guard| *guard)
            .map_or(([0.0, 0.0], 1.0), |m| (m.pass_origin, m.scale));
        CanvasViewportTransform::new(
            slot_rect,
            active.scene.canvas_width,
            active.scene.canvas_height,
            self.viewport_zoom(),
            self.viewport_pan(),
            pass_origin,
            scale,
        )
    }

    fn effective_selected_layer_transform(&self, layer_id: &str) -> Option<Transform2D> {
        if let Some(t) = self.canvas_manipulation.preview_transform_for(layer_id) {
            return Some(t);
        }
        let active = self.active_static_canvas.as_ref()?;
        if let Some((comp_id, page_id, pending_id, t)) = &self.pending_layer_preview
            && comp_id == &active.composition_id
            && page_id == &active.page_id
            && pending_id == layer_id
        {
            return Some(*t);
        }
        None
    }

    fn apply_live_canvas_preview(&mut self, layer_id: &str, transform: Transform2D) {
        if let (Some(base), Some(active)) = (
            self.base_static_scene.as_ref(),
            self.active_static_canvas.as_mut(),
        ) {
            active.scene = apply_preview_transform_to_scene(base, layer_id, transform);
        }
    }

    fn restore_committed_canvas_scene(&mut self) {
        if let (Some(base), Some(active)) = (
            self.base_static_scene.as_ref(),
            self.active_static_canvas.as_mut(),
        ) {
            active.scene = base.clone();
        }
    }

    fn handle_canvas_viewport_drag(&mut self, d: &Drag) {
        if self.turn_compare.is_active() {
            return;
        }
        if d.w.is_finite() && d.h.is_finite() && d.w > 0.0 && d.h > 0.0 {
            let [sx, sy, _, _] = self.static_viewport_rect.unwrap_or([0.0, 0.0, d.w, d.h]);
            self.static_viewport_rect = Some([sx, sy, d.w, d.h]);
        }
        if self.inpaint_mask.is_active() {
            self.handle_inpaint_mask_drag(d);
            return;
        }
        match d.phase {
            Phase::Down => {
                if self.pending_layer_preview.is_some() {
                    return;
                }
                let Some(vp) = self.static_viewport_transform() else {
                    return;
                };
                let Some(canvas_pt) = vp.slot_local_to_canvas([d.start_x, d.start_y]) else {
                    return;
                };
                {
                    let Some((proj, active, page)) = resolve_active_static_page(
                        self.active_mirror.as_ref(),
                        self.active_static_canvas.as_ref(),
                        self.layout.selection().selected_deliverable_id.as_deref(),
                    ) else {
                        return;
                    };
                    let comp_id = active.composition_id.as_str();

                    // If a Layer is already selected and pointer lands within a corner scale handle,
                    // arm a scale drag; otherwise perform full Z-order hit-testing.
                    let hit_handle =
                        self.canvas_manipulation
                            .selected_layer_id()
                            .and_then(|sel_id| {
                                let layer = page.layers.iter().find(|l| l.id == sel_id)?;
                                if !layer.visible || layer.locked {
                                    return None;
                                }
                                let nat =
                                    layer_natural_size_for_page(proj, Some(comp_id), &page.id, layer)?;
                                let bounds = compute_layer_bounds(nat, layer.transform)?;
                                let handle = hit_test_scale_handle(
                                    &bounds,
                                    &vp,
                                    [d.start_x, d.start_y],
                                    DEFAULT_HANDLE_HIT_RADIUS,
                                )?;
                                Some((sel_id.to_string(), handle))
                            });

                    if let Some((sel_id, handle)) = hit_handle {
                        let _ = self.canvas_manipulation.begin_scale_handle_drag(
                            proj, comp_id, page, &sel_id, handle, canvas_pt,
                        );
                    } else {
                        let _ = self
                            .canvas_manipulation
                            .pointer_down(proj, comp_id, page, canvas_pt);
                    }
                }
                self.layout.selection_mut().selected_layer_id =
                    self.canvas_manipulation.selected_layer_id.clone();
            }
            Phase::Move => {
                self.apply_canvas_drag_delta([d.dx, d.dy]);
            }
            Phase::Up => {
                self.finish_canvas_drag([d.dx, d.dy], d.cancelled());
            }
        }
    }

    pub(crate) fn enter_inpaint_mask_overlay(&mut self) {
        if self.inpaint_mask.is_active() {
            return;
        }
        if self.reopen_kept_inpaint_mask() {
            self.dismiss_turn_compare();
            self.error_banner = None;
            return;
        }
        let Some(sel_id) = self.selected_static_layer_id().map(str::to_string) else {
            self.error_banner = Some(
                self.catalog
                    .lookup(InpaintMaskOverlayError::NoSelectedLayer.message_key()),
            );
            return;
        };
        let Some((proj, active, page)) = resolve_active_static_page(
            self.active_mirror.as_ref(),
            self.active_static_canvas.as_ref(),
            self.layout.selection().selected_deliverable_id.as_deref(),
        ) else {
            self.error_banner = Some(
                self.catalog
                    .lookup(InpaintMaskOverlayError::NoSelectedLayer.message_key()),
            );
            return;
        };
        let comp_id = active.composition_id.clone();
        let page_id = page.id.clone();
        match self
            .inpaint_mask
            .enter_for_selected_layer(proj, &comp_id, &page_id, &sel_id)
        {
            Ok(()) => {
                self.dismiss_turn_compare();
                self.inpaint_prompt_edit.clear();
                self.error_banner = None;
                let _ = self.canvas_manipulation.cancel_drag();
            }
            Err(err) => {
                self.error_banner = Some(self.catalog.lookup(err.message_key()));
            }
        }
    }

    /// Closes the overlay because the user goes elsewhere. A mask that was submitted without success
    /// so far is kept for when they come back.
    pub(crate) fn cancel_inpaint_mask_overlay(&mut self) {
        self.kept_inpaint_masks
            .close(&mut self.inpaint_mask, &mut self.inpaint_prompt_edit);
    }

    /// Closes the overlay and throws its mask and prompt away.
    pub(crate) fn discard_inpaint_mask_overlay(&mut self) {
        self.inpaint_mask.cancel();
        self.inpaint_prompt_edit.clear();
    }

    /// Shows a kept mask of the open Page again: that of the selected Layer, or any without a
    /// selection. Returns whether there was one.
    fn reopen_kept_inpaint_mask(&mut self) -> bool {
        if self.inpaint_mask.is_active() {
            return false;
        }
        let layer_id = self.selected_static_layer_id().map(str::to_string);
        let Some((mirror, (proj, active, page))) = self.active_mirror.as_ref().zip(
            resolve_active_static_page(
                self.active_mirror.as_ref(),
                self.active_static_canvas.as_ref(),
                self.layout.selection().selected_deliverable_id.as_deref(),
            ),
        ) else {
            return false;
        };
        let Some(mask) = self.kept_inpaint_masks.take(
            mirror.project_dir(),
            proj,
            &active.composition_id,
            &page.id,
            layer_id.as_deref(),
        ) else {
            return false;
        };
        if let Some(target) = mask.target_layer_id() {
            let _ = self.canvas_manipulation.select_layer(page, target);
            self.layout.selection_mut().selected_layer_id = Some(target.to_string());
        }
        let prompt = mask.prompt().to_string();
        self.inpaint_prompt_edit.anchor = prompt.len();
        self.inpaint_prompt_edit.focus = prompt.len();
        self.inpaint_prompt_edit.text = prompt;
        self.inpaint_mask = mask;
        true
    }

    fn reconcile_inpaint_mask_overlay(&mut self) {
        if !self.inpaint_mask.is_active() {
            return;
        }
        let still_valid = resolve_active_static_page(
            self.active_mirror.as_ref(),
            self.active_static_canvas.as_ref(),
            self.layout.selection().selected_deliverable_id.as_deref(),
        )
        .is_some_and(|(proj, active, page)| {
            self.inpaint_mask.target_composition_id() == Some(active.composition_id.as_str())
                && self.inpaint_mask.target_page_id() == Some(page.id.as_str())
                && self.inpaint_mask.target_is_editable(proj)
        });
        if !still_valid {
            self.cancel_inpaint_mask_overlay();
        }
    }

    /// Sends the mask to the daemon. The overlay stays open until the daemon has started the job.
    pub(crate) fn submit_inpaint_mask_edit(&mut self, use_prompt: bool) {
        if self.inpaint_mask.is_waiting() {
            return;
        }
        self.inpaint_mask
            .set_prompt(self.inpaint_prompt_edit.text.clone());
        let built = if use_prompt {
            self.inpaint_mask.build_fill_request(None)
        } else {
            self.inpaint_mask.build_erase_request(None)
        };
        match built {
            Ok(request) => {
                self.error_banner = None;
                let Some(project_dir) = self.edited_project_dir(BridgeActionErrorKind::MediaJob)
                else {
                    return;
                };
                let id = self.next_tracked_request_id();
                self.inpaint_mask.mark_submitted(project_dir.clone(), id);
                let cmd = BridgeCommand::StartInpaintEdit {
                    project_dir,
                    request,
                };
                if self.headless {
                    match self.bridge.send_blocking(cmd, HEADLESS_ACTION_TIMEOUT) {
                        Some(event) => self.apply_bridge_event(BridgeEvent::Reply {
                            request_id: id,
                            event: Box::new(event),
                        }),
                        None => self.settle_inpaint_submission(id, false),
                    }
                } else if !self.bridge.send_tracked(id, cmd) {
                    self.settle_inpaint_submission(id, false);
                }
            }
            Err(err) => {
                self.error_banner = Some(self.catalog.lookup(err.message_key()));
            }
        }
    }

    /// Applies the daemon's answer to a submitted mask, if `request_id` is one. A mask whose job did
    /// not start can be edited and sent again.
    fn settle_inpaint_submission(&mut self, request_id: u64, started: bool) {
        if self.inpaint_mask.is_waiting_for(request_id) {
            if started {
                self.discard_inpaint_mask_overlay();
            } else {
                self.inpaint_mask.mark_submission_failed();
            }
        } else if self.kept_inpaint_masks.settle(request_id, started)
            && !self.turn_compare.is_active()
            && !self.canvas_manipulation.is_dragging()
        {
            self.reopen_kept_inpaint_mask();
        }
    }

    fn handle_inpaint_mask_drag(&mut self, d: &Drag) {
        let Some(vp) = self.static_viewport_transform() else {
            return;
        };
        let local_pt = match d.phase {
            Phase::Down => [d.start_x, d.start_y],
            Phase::Move | Phase::Up => [d.start_x + d.dx, d.start_y + d.dy],
        };
        let Some(canvas_pt) = vp.slot_local_to_canvas(local_pt) else {
            return;
        };
        let uv = {
            let Some((proj, active, page)) = resolve_active_static_page(
                self.active_mirror.as_ref(),
                self.active_static_canvas.as_ref(),
                self.layout.selection().selected_deliverable_id.as_deref(),
            ) else {
                return;
            };
            self.inpaint_mask
                .canvas_point_to_layer_uv(proj, &active.composition_id, &page.id, canvas_pt)
        };
        let Some(uv) = uv else {
            return;
        };
        match d.phase {
            Phase::Down => self.inpaint_mask.begin_drag(uv),
            Phase::Move => self.inpaint_mask.update_drag(uv),
            Phase::Up => {
                if d.cancelled() {
                    self.inpaint_mask.set_tool(self.inpaint_mask.tool());
                } else {
                    self.inpaint_mask.update_drag(uv);
                    self.inpaint_mask.end_drag();
                }
            }
        }
    }

    fn handle_canvas_scale_handle_drag(&mut self, handle: ScaleHandle, d: &Drag) {
        self.handle_canvas_scale_handle_drag_phase(handle, d.phase, [d.dx, d.dy], d.cancelled());
    }

    fn handle_canvas_scale_handle_drag_phase(
        &mut self,
        handle: ScaleHandle,
        phase: Phase,
        delta_logical: [f32; 2],
        cancelled: bool,
    ) {
        if self.turn_compare.is_active() {
            return;
        }
        match phase {
            Phase::Down => {
                if self.pending_layer_preview.is_some() {
                    return;
                }
                let Some(sel_id) = self
                    .canvas_manipulation
                    .selected_layer_id()
                    .map(str::to_string)
                else {
                    return;
                };
                let Some((proj, active, page)) = resolve_active_static_page(
                    self.active_mirror.as_ref(),
                    self.active_static_canvas.as_ref(),
                    self.layout.selection().selected_deliverable_id.as_deref(),
                ) else {
                    return;
                };
                let comp_id = active.composition_id.as_str();
                let Some(layer) = page.layers.iter().find(|l| l.id == sel_id) else {
                    return;
                };
                let Some(nat) =
                    layer_natural_size_for_page(proj, Some(comp_id), &page.id, layer)
                else {
                    return;
                };
                let Some(bounds) = compute_layer_bounds(nat, layer.transform) else {
                    return;
                };
                let Some(&corner_pt) = bounds.corners.get(handle.corner_index()) else {
                    return;
                };
                let _ = self
                    .canvas_manipulation
                    .begin_scale_handle_drag(proj, comp_id, page, &sel_id, handle, corner_pt);
            }
            Phase::Move => {
                self.apply_canvas_drag_delta(delta_logical);
            }
            Phase::Up => {
                self.finish_canvas_drag(delta_logical, cancelled);
            }
        }
    }

    fn apply_canvas_drag_delta(&mut self, delta_logical: [f32; 2]) {
        let Some(vp) = self.static_viewport_transform() else {
            return;
        };
        let Some(delta_canvas) = vp.viewport_delta_to_canvas(delta_logical) else {
            return;
        };
        let Some((layer_id, start_pt)) = self
            .canvas_manipulation
            .active_drag()
            .map(|drag| (drag.layer_id.clone(), drag.start_canvas_point))
        else {
            return;
        };
        let next_pt = [start_pt[0] + delta_canvas[0], start_pt[1] + delta_canvas[1]];
        if let Some(preview) = self.canvas_manipulation.pointer_move(next_pt) {
            self.apply_live_canvas_preview(&layer_id, preview);
        }
    }

    fn finish_canvas_drag(&mut self, delta_logical: [f32; 2], cancelled: bool) {
        if cancelled {
            let _ = self.canvas_manipulation.cancel_drag();
            self.restore_committed_canvas_scene();
            return;
        }
        self.apply_canvas_drag_delta(delta_logical);
        let Some((comp_id, page_id, mode)) = self
            .canvas_manipulation
            .active_drag()
            .map(|drag| (drag.composition_id.clone(), drag.page_id.clone(), drag.mode))
        else {
            return;
        };
        let tx_label_key = match mode {
            DragMode::Move => "canvas-tx-move-layer",
            DragMode::Scale(_) => "canvas-tx-scale-layer",
        };
        let tx_label = self.catalog.lookup(tx_label_key);
        match self.canvas_manipulation.pointer_up(tx_label) {
            DragCommitOutcome::Commit {
                layer_id,
                transform,
                transaction,
            } => {
                self.pending_layer_preview = Some((comp_id, page_id, layer_id.clone(), transform));
                self.apply_live_canvas_preview(&layer_id, transform);
                self.dispatch_tx(transaction);
            }
            DragCommitOutcome::NoOp | DragCommitOutcome::Cancelled => {
                self.restore_committed_canvas_scene();
            }
        }
    }

    fn trigger_add_page(&mut self) {
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let Some(active) = self.active_static_canvas.as_ref() else {
            return;
        };
        let selected_deliv = self.layout.selection().selected_deliverable_id.as_deref();
        let Some((comp_id, _, pages)) = resolve_active_static_composition(
            mirror.project(),
            selected_deliv,
            Some(active.composition_id.as_str()),
        ) else {
            return;
        };
        let next_num = pages.len().saturating_add(1) as i64;
        let mut name_args = FluentArgs::new();
        name_args.set("index", next_num);
        let new_name = self
            .catalog
            .lookup_args("slide-strip-default-page-name", &name_args);
        let tx_label = self.catalog.lookup("slide-strip-tx-add-page");

        if let Some((new_page_id, tx)) =
            build_add_page_transaction(comp_id, pages, active.page_index, new_name, tx_label)
        {
            self.pending_select_page_id = Some(new_page_id);
            self.dispatch_tx(tx);
        }
    }

    fn trigger_reorder_active_page(&mut self, delta: isize) {
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let Some(active) = self.active_static_canvas.as_ref() else {
            return;
        };
        let selected_deliv = self.layout.selection().selected_deliverable_id.as_deref();
        let Some((comp_id, _, pages)) = resolve_active_static_composition(
            mirror.project(),
            selected_deliv,
            Some(active.composition_id.as_str()),
        ) else {
            return;
        };
        let Some(target_idx) = active.page_index.checked_add_signed(delta) else {
            return;
        };
        if target_idx >= pages.len() {
            return;
        }
        let tx_label = self.catalog.lookup("slide-strip-tx-reorder-page");
        if let Some(tx) =
            build_reorder_page_transaction(comp_id, pages, &active.page_id, target_idx, tx_label)
        {
            self.dispatch_tx(tx);
        }
    }

    fn apply_restored_mirror(
        &mut self,
        mirror: ReadOnlyMirror,
        ws_live: bool,
        command_registry: Option<CommandRegistryResponse>,
        notice: String,
        clear_chat_error: bool,
    ) {
        let prev_skills_ext = self
            .active_mirror
            .as_ref()
            .and_then(|m| m.project().ext.get("zonda.skills"))
            .cloned();
        let next_skills_ext = mirror.project().ext.get("zonda.skills").cloned();
        self.transcript_panel.set_cut_pending(false);
        self.pending_transcript_cut = None;
        self.transcript_undo_pending = false;
        self.transcript_panel.set_error(None);
        self.transcript_panel.set_notice(None);
        self.active_mirror = Some(mirror);
        self.ws_live = ws_live;
        self.command_registry = command_registry;
        self.error_banner = None;
        if clear_chat_error {
            self.chat.set_chat_error(None);
        }
        if prev_skills_ext != next_skills_ext
            && self.is_daemon_connected()
            && !self.skills_panel.is_reload_in_flight()
            && !self.skills_panel.has_pending_toggles()
        {
            let req_gen = self.skills_panel.generation();
            self.bridge
                .send_async(BridgeCommand::FetchSkills { request_gen: req_gen });
        }
        self.time_travel.set_notice(Some(notice));
        self.pending_copy_notice = None;
        self.restore_in_flight = false;
        self.dismiss_turn_compare();
    }

    fn dismiss_turn_compare(&mut self) {
        self.turn_compare.dismiss();
        self.turn_compare_before_pixels = None;
        self.turn_compare_after_pixels = None;
    }

    fn turn_compare_needs_after_snapshot(&self, link: &TurnSnapshotLink) -> bool {
        self.active_mirror
            .as_ref()
            .is_some_and(|m| m.revision() != link.post_revision)
    }

    fn is_turn_compare_ready(&self) -> bool {
        let Some(session) = self.turn_compare.active() else {
            return false;
        };
        let Some((deliverable_id, target)) = self.active_compare_render_target() else {
            return true;
        };
        let before_key = SnapshotFrameKey {
            snapshot_id: session.snapshot_link.pre_snapshot_id.clone(),
            deliverable_id: deliverable_id.clone(),
            target,
        };
        let has_before = self
            .turn_compare_before_pixels
            .as_ref()
            .is_some_and(|(k, _)| k == &before_key);
        if !has_before {
            return false;
        }
        if self.turn_compare_needs_after_snapshot(&session.snapshot_link) {
            let after_key = SnapshotFrameKey {
                snapshot_id: session.snapshot_link.post_snapshot_id.clone(),
                deliverable_id,
                target,
            };
            return self
                .turn_compare_after_pixels
                .as_ref()
                .is_some_and(|(k, _)| k == &after_key);
        }
        true
    }

    /// Returns `(before_pixels, optional_after_pixels)` ONLY when Compare mode is active with
    /// `error.is_none()`, `before_pixels` matches the active target, and (when comparing an older
    /// turn whose `post_revision != live_revision`) `after_pixels` also matches the active target.
    /// Returning `None` on partial older-turn failure prevents painting `after_pixels` over the
    /// live canvas (which would mislabel the live revision as "Before").
    fn resolved_turn_compare_pixels(&self) -> Option<(&Pixels, Option<&Pixels>)> {
        let session = self.turn_compare.active()?;
        if session.error.is_some() {
            return None;
        }
        let (deliverable_id, target) = self.active_compare_render_target()?;
        let (_, before_pixels) = self.turn_compare_before_pixels.as_ref().filter(|(k, _)| {
            k.snapshot_id == session.snapshot_link.pre_snapshot_id
                && k.deliverable_id == deliverable_id
                && k.target == target
        })?;
        if self.turn_compare_needs_after_snapshot(&session.snapshot_link) {
            let (_, after_pixels) = self.turn_compare_after_pixels.as_ref().filter(|(k, _)| {
                k.snapshot_id == session.snapshot_link.post_snapshot_id
                    && k.deliverable_id == deliverable_id
                    && k.target == target
            })?;
            Some((before_pixels, Some(after_pixels)))
        } else {
            Some((before_pixels, None))
        }
    }

    fn video_viewport_transform(&self) -> Option<CanvasViewportTransform> {
        let video = self.video_playback.as_ref()?;
        let slot_rect = self.video_viewport_rect?;
        let meta = video.meta();
        CanvasViewportTransform::new(
            slot_rect,
            meta.canvas_width,
            meta.canvas_height,
            self.viewport_zoom(),
            self.viewport_pan(),
            [0.0, 0.0],
            1.0,
        )
    }

    fn active_compare_render_target(&self) -> Option<(String, SnapshotRenderTarget)> {
        let mirror = self.active_mirror.as_ref()?;
        let project = mirror.project();
        let selected_deliv = self
            .layout
            .selection()
            .selected_deliverable_id
            .as_deref()
            .filter(|id| project.deliverables.contains_key(*id));

        if let Some(active) = self.active_static_canvas.as_ref() {
            let deliverable_id = selected_deliv
                .and_then(|id| {
                    project
                        .deliverables
                        .get(id)
                        .filter(|d| d.composition_id == active.composition_id)
                        .map(|d| d.id.clone())
                })
                .or_else(|| {
                    project
                        .deliverables
                        .values()
                        .find(|d| d.composition_id == active.composition_id)
                        .map(|d| d.id.clone())
                })?;
            return Some((
                deliverable_id,
                SnapshotRenderTarget::Page {
                    page_index: active.page_index,
                },
            ));
        }

        if let Some(video) = self.video_playback.as_ref() {
            let comp_id = video.meta().composition_id.as_str();
            let deliverable_id = selected_deliv
                .and_then(|id| {
                    project
                        .deliverables
                        .get(id)
                        .filter(|d| d.composition_id == comp_id)
                        .map(|d| d.id.clone())
                })
                .or_else(|| {
                    project
                        .deliverables
                        .values()
                        .find(|d| d.composition_id == comp_id)
                        .map(|d| d.id.clone())
                })?;
            return Some((
                deliverable_id,
                SnapshotRenderTarget::Tick {
                    ticks: video.playhead().as_i64(),
                },
            ));
        }

        None
    }

    fn request_compare_frames_for_active_session(&mut self) {
        let Some(link) = self
            .turn_compare
            .active()
            .map(|session| session.snapshot_link.clone())
        else {
            return;
        };
        let Some((deliverable_id, target)) = self.active_compare_render_target() else {
            self.turn_compare_before_pixels = None;
            self.turn_compare_after_pixels = None;
            let mut args = FluentArgs::new();
            args.set("reason", self.catalog.lookup("deliverables-active-none"));
            let msg = self.catalog.lookup_args("viewport-compare-error", &args);
            self.turn_compare.set_error(Some(msg));
            return;
        };
        let needs_after = self.turn_compare_needs_after_snapshot(&link);
        let before_key = SnapshotFrameKey {
            snapshot_id: link.pre_snapshot_id.clone(),
            deliverable_id: deliverable_id.clone(),
            target,
        };
        let after_key = SnapshotFrameKey {
            snapshot_id: link.post_snapshot_id.clone(),
            deliverable_id: deliverable_id.clone(),
            target,
        };

        // Drop any cached pixels that belong to another snapshot, Deliverable, page, or tick so
        // stale imagery is never painted while replacement frames load.
        if self
            .turn_compare_before_pixels
            .as_ref()
            .is_some_and(|(k, _)| k != &before_key)
        {
            self.turn_compare_before_pixels = None;
        }
        if !needs_after
            || self
                .turn_compare_after_pixels
                .as_ref()
                .is_some_and(|(k, _)| k != &after_key)
        {
            self.turn_compare_after_pixels = None;
        }

        let need_before_fetch = self.turn_compare_before_pixels.is_none();
        let need_after_fetch = needs_after && self.turn_compare_after_pixels.is_none();

        if !need_before_fetch && !need_after_fetch {
            self.turn_compare.set_loading(false);
            self.turn_compare.set_error(None);
            return;
        }

        self.turn_compare.set_loading(true);
        if need_before_fetch {
            let cmd = BridgeCommand::RenderSnapshotFrame {
                snapshot_id: link.pre_snapshot_id,
                deliverable_id: deliverable_id.clone(),
                target,
            };
            if self.headless {
                if let Some(ev) = self.bridge.send_blocking(cmd, HEADLESS_ACTION_TIMEOUT) {
                    self.apply_bridge_event(ev);
                }
            } else {
                self.bridge.send_async(cmd);
            }
        }
        if need_after_fetch {
            let cmd = BridgeCommand::RenderSnapshotFrame {
                snapshot_id: link.post_snapshot_id,
                deliverable_id,
                target,
            };
            if self.headless {
                if let Some(ev) = self.bridge.send_blocking(cmd, HEADLESS_ACTION_TIMEOUT) {
                    self.apply_bridge_event(ev);
                }
            } else {
                self.bridge.send_async(cmd);
            }
        }
    }

    fn refresh_turn_compare_for_active_target(&mut self) {
        if self.turn_compare.is_active() {
            self.request_compare_frames_for_active_session();
        }
    }

    fn handle_compare_divider_drag(&mut self, d: &mut Drag) {
        let vp_opt = self
            .static_viewport_transform()
            .or_else(|| self.video_viewport_transform());
        let Some(vp) = vp_opt else {
            return;
        };
        let canvas_rect = vp.fitted_rect;
        let cw = canvas_rect[2];
        if !cw.is_finite() || cw <= 0.0 {
            return;
        }
        match d.phase {
            Phase::Down => {
                d.data = self
                    .turn_compare
                    .active()
                    .map_or(DEFAULT_SPLIT_POSITION, |s| s.split_position);
            }
            Phase::Move | Phase::Up => {
                let pointer_x = canvas_rect[0] + d.data * cw + d.dx;
                self.turn_compare
                    .set_split_from_pointer_x(pointer_x, canvas_rect);
            }
        }
    }

    /// The Project an edit made now belongs to: the one on screen, which the bridge may already
    /// have left. Without one, the edit fails here like any other failed `kind`.
    fn edited_project_dir(&mut self, kind: BridgeActionErrorKind) -> Option<PathBuf> {
        let project_dir = self
            .active_mirror
            .as_ref()
            .map(|m| m.project_dir().to_path_buf());
        if project_dir.is_none() {
            self.apply_bridge_event(BridgeEvent::ActionError {
                kind,
                reason: NO_ACTIVE_PROJECT_ERR_KEY.to_string(),
            });
        }
        project_dir
    }

    /// Takes what the bridge has sent, or returns `None` while a switch to another Project waits.
    ///
    /// Rune polls before it runs the input that was aimed at the screen of the last frame. A switch
    /// applied then would hand that input to a Project the user has not seen. So a switch waits for
    /// the poll that Rune runs again after the input of the same frame.
    fn drain_bridge_events(&mut self, t: f64, tx: &mut Tx) -> Option<Vec<BridgeEvent>> {
        let input_has_run = self
            .held_switch_at
            .is_some_and(|held_at| held_at == t || !tx.input_waiting());
        let on_screen = self.active_mirror.as_ref().map(|m| m.project_dir());
        let events = self.bridge.drain_events_unless(|events| {
            !input_has_run && events.iter().any(|ev| ev.leaves_project(on_screen))
        });
        self.held_switch_at = events.is_none().then_some(t);
        if events.is_none() {
            tx.request_poll();
        }
        events
    }

    fn dispatch_tx(&mut self, transaction: zonda_proto::Transaction) {
        if let Some(project_dir) = self.edited_project_dir(BridgeActionErrorKind::Transaction) {
            self.dispatch_bridge_command(BridgeCommand::DispatchTx {
                project_dir,
                transaction,
            });
        }
    }

    /// The bridge refused `command` because its Project is no longer the open one. The switch that
    /// caused this has already reset everything the edit left pending, so what the open Project
    /// has pending is not touched.
    fn apply_refused_edit(&mut self, command: BridgeCommand) {
        let Some(project_dir) = command.project_dir() else {
            return;
        };
        let is_copy_doc_save = matches!(
            &command,
            BridgeCommand::DispatchTx { transaction, .. }
                if transaction
                    .commands
                    .iter()
                    .any(|cmd| matches!(cmd, zonda_proto::Command::UpdateCopyDoc { .. }))
        );
        // The user may have reverted the text after the Save.
        let draft_is_kept = is_copy_doc_save && self.copy_doc_editor.keeps_draft_of(project_dir);
        let mask_is_kept = matches!(&command, BridgeCommand::StartInpaintEdit { .. })
            && self.kept_inpaint_masks.has_mask_of(project_dir);
        let kept_key = if draft_is_kept {
            Some("copy-doc-save-refused-other-project")
        } else {
            mask_is_kept.then_some("inpaint-refused-other-project")
        };
        self.show_refused_edit(project_dir, kept_key);
        // The composer was emptied when the prompt was sent, and it is the same for every Project.
        if let BridgeCommand::SendChatPrompt { prompt, .. } = command
            && self.chat_input.text.is_empty()
        {
            self.chat_input = TextEdit::default();
            self.chat_input.text = prompt;
        }
    }

    /// The refused edit that `error_banner` shows now.
    fn shown_refused_edit(&self) -> Option<&RefusedEditNotice> {
        self.refused_edit_notice
            .as_ref()
            .filter(|notice| self.error_banner.as_ref() == Some(&notice.message))
    }

    /// `kept_key` is the message for refused work that is kept in its Project.
    fn show_refused_edit(&mut self, project_dir: &Path, kept_key: Option<&str>) {
        // An Undo refused right after a Save must not hide where the text went.
        if kept_key.is_none()
            && self
                .shown_refused_edit()
                .is_some_and(|shown| shown.work_is_kept && shown.project_dir == project_dir)
        {
            return;
        }
        let title = self
            .recent_projects
            .iter()
            .find(|entry| Path::new(&entry.path) == project_dir)
            .map(|entry| entry.title.clone())
            // A copied Project often has the same title. Then the folder tells them apart.
            .filter(|title| {
                self.active_mirror.as_ref().is_none_or(|active| {
                    active.project_dir() == project_dir || active.project().title != *title
                })
            })
            .or_else(|| Some(project_dir.file_name()?.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let mut args = FluentArgs::new();
        args.set("project", title);
        let message_key = kept_key.unwrap_or("edit-refused-other-project");
        let message = self.catalog.lookup_args(message_key, &args);
        self.error_banner = Some(message.clone());
        self.refused_edit_notice = Some(RefusedEditNotice {
            project_dir: project_dir.to_path_buf(),
            message,
            work_is_kept: kept_key.is_some(),
            view_rebuilds: self.view_rebuilds.count(),
        });
    }

    fn dispatch_bridge_command(&mut self, cmd: BridgeCommand) {
        if matches!(
            cmd,
            BridgeCommand::DispatchTx { .. }
                | BridgeCommand::DispatchTranscriptCut { .. }
                | BridgeCommand::DispatchTranscriptCutTracked { .. }
                | BridgeCommand::Undo { .. }
                | BridgeCommand::Redo { .. }
                | BridgeCommand::RestoreSnapshot { .. }
                | BridgeCommand::UndoChatTurn { .. }
                | BridgeCommand::ApplyBrandKit { .. }
                | BridgeCommand::ApplyPlatformPreset { .. }
                | BridgeCommand::InstantiateCopyTemplate { .. }
        ) {
            self.dismiss_turn_compare();
        }
        self.error_banner = None;
        if self.headless {
            if let Some(ev) = self.bridge.send_blocking(cmd, HEADLESS_ACTION_TIMEOUT) {
                self.apply_bridge_event(ev);
            }
        } else {
            self.bridge.send_async(cmd);
        }
    }

    fn trigger_new_default_project(&mut self) {
        let trimmed = self.new_project_input.text.trim().to_string();
        let project_name = if trimmed.is_empty() {
            let base = self.catalog.lookup("switcher-default-project-name");
            loop {
                let candidate = if self.next_untitled_index == 1 {
                    base.clone()
                } else {
                    format!("{base} {}", self.next_untitled_index)
                };
                self.next_untitled_index = self.next_untitled_index.saturating_add(1);

                let collides_recent = self
                    .recent_projects
                    .iter()
                    .any(|entry| entry.title == candidate);
                let collides_disk = self
                    .projects_dir
                    .as_ref()
                    .is_some_and(|dir| dir.join(&candidate).exists());
                if !collides_recent && !collides_disk {
                    break candidate;
                }
                if self.next_untitled_index > 10_000 {
                    break candidate;
                }
            }
        } else {
            self.new_project_input.text.clear();
            trimmed
        };
        self.dispatch_bridge_command(BridgeCommand::NewDefaultProject { name: project_name });
    }

    fn trigger_open_folder(&mut self) {
        let trimmed = self.open_folder_input.text.trim().to_string();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            self.dispatch_bridge_command(BridgeCommand::OpenFolder { path });
        }
    }

    fn reset_media_panel_state(&mut self) {
        self.smart_media_panel.reset();
        self.media_import_input = TextEdit::default();
        self.media_relink_input = TextEdit::default();
        self.media_requests_in_flight = 0;
        self.media_pending_import_path = None;
        self.media_pending_relink_path = None;
    }

    fn sync_media_busy(&mut self) {
        self.smart_media_panel
            .set_busy(self.media_requests_in_flight > 0);
    }

    fn dispatch_media_bridge_command(&mut self, cmd: BridgeCommand) {
        self.dismiss_turn_compare();
        self.error_banner = None;
        self.smart_media_panel.set_error(None);
        self.smart_media_panel.set_notice(None);
        self.media_requests_in_flight = self.media_requests_in_flight.saturating_add(1);
        self.sync_media_busy();
        if cfg!(debug_assertions) && self.headless {
            if let Some(ev) = self.bridge.send_blocking(cmd, Duration::from_secs(5)) {
                self.apply_bridge_event(ev);
            } else {
                self.media_requests_in_flight = self.media_requests_in_flight.saturating_sub(1);
                self.sync_media_busy();
            }
        } else {
            // Keep release 120Hz UI frames strictly non-blocking during media I/O.
            self.bridge.send_async(cmd);
        }
    }

    pub(crate) fn trigger_import_media(&mut self) {
        if self.media_requests_in_flight > 0 {
            return;
        }
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let project_dir = mirror.project_dir().to_path_buf();
        let raw_input = self.media_import_input.text.trim().to_string();
        let used_typed = !raw_input.is_empty();
        let candidate_raw = if used_typed {
            raw_input.clone()
        } else if let Some(default_path) = &self.default_media_import_path {
            default_path.to_string_lossy().into_owned()
        } else {
            String::new()
        };
        match validate_media_input_path(&candidate_raw) {
            Ok(source_path) => {
                if used_typed {
                    self.media_pending_import_path = Some(raw_input);
                    self.media_import_input = TextEdit::default();
                } else {
                    self.media_pending_import_path = None;
                }
                self.dispatch_media_bridge_command(BridgeCommand::ImportMedia {
                    project_dir,
                    source_path,
                });
            }
            Err(err) => {
                self.smart_media_panel.set_notice(None);
                self.smart_media_panel
                    .set_error(Some(self.catalog.lookup(err.label_key())));
            }
        }
    }

    pub(crate) fn trigger_relink_missing_media(&mut self) {
        if self.media_requests_in_flight > 0 {
            return;
        }
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let project_dir = mirror.project_dir().to_path_buf();
        let raw_input = self.media_relink_input.text.trim().to_string();
        let used_typed = !raw_input.is_empty();
        let candidate_raw = if used_typed {
            raw_input.clone()
        } else if let Some(default_path) = &self.default_media_relink_path {
            default_path.to_string_lossy().into_owned()
        } else {
            String::new()
        };
        match validate_media_input_path(&candidate_raw) {
            Ok(search_dir) => {
                if used_typed {
                    self.media_pending_relink_path = Some(raw_input);
                    self.media_relink_input = TextEdit::default();
                } else {
                    self.media_pending_relink_path = None;
                }
                self.dispatch_media_bridge_command(BridgeCommand::RelinkMissingMedia {
                    project_dir,
                    search_dir,
                    require_checksum_match: false,
                });
            }
            Err(err) => {
                self.smart_media_panel.set_notice(None);
                self.smart_media_panel
                    .set_error(Some(self.catalog.lookup(err.label_key())));
            }
        }
    }

    pub(crate) fn trigger_consolidate_media(&mut self) {
        if self.media_requests_in_flight > 0 {
            return;
        }
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let project_dir = mirror.project_dir().to_path_buf();
        self.dispatch_media_bridge_command(BridgeCommand::ConsolidateMedia {
            project_dir,
            media_ids: Vec::new(),
        });
    }

    fn trigger_switch_project(&mut self, path: PathBuf) {
        self.dispatch_bridge_command(BridgeCommand::SwitchProject { path });
    }

    fn set_locale(&mut self, tag: &str) {
        if self.catalog.set_locale(tag).is_ok() {
            if self.palette.is_open() {
                self.refresh_palette_items();
            }
            self.refresh_video_live_hud();
            if !self.skills_panel.skills().is_empty() {
                let active_tag = self.catalog.active_locale_tag();
                let badges = self
                    .skills_panel
                    .skills()
                    .iter()
                    .filter(|sk| sk.enabled)
                    .map(|sk| sk.to_active_badge(&active_tag))
                    .collect();
                self.chat.set_active_skills(badges);
            } else if matches!(self.status, DaemonStatus::Connected { .. }) {
                self.dispatch_bridge_command(BridgeCommand::RefreshActiveSkills {
                    locale: self.catalog.active_locale().to_string(),
                });
            }
        }
    }

    fn set_workspace_mode(&mut self, mode: WorkspaceMode) {
        self.layout.set_mode(mode);
    }

    fn toggle_safe_zones(&mut self) {
        self.safe_zones_enabled = !self.safe_zones_enabled;
    }

    fn refresh_active_safe_zone_preset(&mut self) {
        self.active_safe_zone_preset = self.compute_active_safe_zone_preset();
    }

    fn compute_active_safe_zone_preset(&self) -> Option<ResolvedSafeZonePreset> {
        let project = self.active_mirror.as_ref()?.project();
        if let Some(video) = &self.video_playback {
            let meta = video.meta();
            return resolve_composition_safe_zones(
                project,
                &meta.composition_id,
                meta.canvas_width,
                meta.canvas_height,
            );
        }
        let active = self.active_static_canvas.as_ref()?;
        resolve_composition_safe_zones(
            project,
            &active.composition_id,
            active.scene.canvas_width,
            active.scene.canvas_height,
        )
    }

    fn active_safe_zone_preset(&self) -> Option<&ResolvedSafeZonePreset> {
        self.active_safe_zone_preset.as_ref()
    }

    fn open_export_drawer(&mut self) {
        if self.palette.is_open() {
            self.close_palette();
        }
        if self.time_travel.is_open() {
            self.time_travel.close();
        }
        if self.external_mcp.is_open() {
            self.close_external_mcp_drawer();
        }
        if self.providers_drawer.is_open() {
            self.close_providers_drawer();
        }
        if self.image_gen_drawer.is_open() {
            self.close_image_gen_drawer();
        }
        if self.video_gen_drawer.is_open() {
            self.close_video_gen_drawer();
        }
        let active_deliv = self.layout.selection().selected_deliverable_id.clone();
        let project_ref = self.active_mirror.as_ref().map(ReadOnlyMirror::project);
        self.export_drawer
            .open(project_ref, active_deliv.as_deref());
        if self.active_mirror.is_some() && matches!(self.status, DaemonStatus::Connected { .. }) {
            // Never block the 120Hz UI thread waiting on HTTP; results stream back via poll().
            self.bridge.send_async(BridgeCommand::ListExportJobs);
        }
    }

    fn close_export_drawer(&mut self) {
        self.export_drawer.close();
    }

    fn toggle_export_drawer(&mut self) {
        if self.export_drawer.is_open() {
            self.close_export_drawer();
        } else {
            self.open_export_drawer();
        }
    }

    pub(crate) fn open_providers_drawer(&mut self) {
        if self.palette.is_open() {
            self.close_palette();
        }
        if self.export_drawer.is_open() {
            self.close_export_drawer();
        }
        if self.time_travel.is_open() {
            self.time_travel.close();
        }
        if self.image_gen_drawer.is_open() {
            self.close_image_gen_drawer();
        }
        if self.video_gen_drawer.is_open() {
            self.close_video_gen_drawer();
        }
        if self.external_mcp.is_open() {
            self.close_external_mcp_drawer();
        }
        self.providers_drawer.set_status_message(None);
        self.providers_drawer.set_error_message(None);
        self.providers_drawer.open();
        if matches!(self.status, DaemonStatus::Connected { .. }) {
            self.bridge.send_async(BridgeCommand::ListSecrets);
            if self.active_mirror.is_some() {
                self.bridge.send_async(BridgeCommand::ListMediaJobs);
            }
        }
    }

    pub(crate) fn close_providers_drawer(&mut self) {
        self.providers_drawer.close();
        self.providers_value_edit = TextEdit::default().secure();
    }

    pub(crate) fn toggle_providers_drawer(&mut self) {
        if self.providers_drawer.is_open() {
            self.close_providers_drawer();
        } else {
            self.open_providers_drawer();
        }
    }

    pub(crate) fn trigger_save_provider_secret(&mut self) {
        self.providers_drawer
            .set_key_input(self.providers_key_edit.text.clone());
        self.providers_drawer
            .set_value_input(self.providers_value_edit.text.clone());
        self.providers_value_edit = TextEdit::default().secure();
        match self.providers_drawer.take_pending_secret() {
            Ok((key, value)) => {
                self.providers_key_edit = TextEdit::default();
                self.providers_drawer.set_error_message(None);
                self.bridge
                    .send_async(BridgeCommand::SetSecret { key, value });
            }
            Err(err_key) => {
                let msg = self.catalog.lookup(err_key);
                self.providers_drawer.set_status_message(None);
                self.providers_drawer.set_error_message(Some(msg));
            }
        }
    }

    pub(crate) fn trigger_delete_provider_secret(&mut self, key: String) {
        self.providers_drawer.set_error_message(None);
        self.bridge.send_async(BridgeCommand::DeleteSecret { key });
    }

    pub(crate) fn trigger_cancel_media_job(&mut self, job_id: String) {
        self.providers_drawer.set_error_message(None);
        self.video_gen_drawer.set_error_message(None);
        let Some(project_dir) = self.edited_project_dir(BridgeActionErrorKind::MediaJob) else {
            return;
        };
        self.bridge.send_async(BridgeCommand::CancelMediaJob {
            project_dir,
            job_id,
        });
    }

    pub(crate) fn has_matte_segment_tool(&self) -> bool {
        self.command_registry.as_ref().is_some_and(|reg| {
            reg.commands
                .iter()
                .any(|c| c.id == PALETTE_CMD_REMOVE_BACKGROUND_ID && c.enabled)
        })
    }

    pub(crate) fn has_active_matte_segment_job(&self) -> bool {
        self.matte_start_in_flight
            || self
                .media_jobs
                .active_jobs()
                .iter()
                .any(|job| job.tool_kind == "matte_segment")
    }

    pub(crate) fn trigger_start_matte_segment(&mut self, request: zonda_proto::MatteSegmentRequest) {
        if self.has_active_matte_segment_job() {
            self.error_banner = Some(self.catalog.lookup("matte-segment-running-hint"));
            return;
        }
        self.error_banner = None;
        let Some(project_dir) = self.edited_project_dir(BridgeActionErrorKind::MediaJob) else {
            return;
        };
        self.matte_start_in_flight = true;
        self.bridge.send_async(BridgeCommand::StartMatteSegmentJob {
            project_dir,
            request,
        });
    }

    fn trigger_remove_background_for_selected_layer(&mut self) {
        if !self.has_matte_segment_tool() {
            self.error_banner = Some(self.catalog.lookup("matte-segment-setup-hint"));
            return;
        }
        if self.has_active_matte_segment_job() {
            self.error_banner = Some(self.catalog.lookup("matte-segment-running-hint"));
            return;
        }
        let target_result = self.selected_static_layer_id().and_then(|sel_id| {
            let (_, active, page) = self.active_static_page_ref()?;
            let layer = page.layers.iter().find(|l| l.id == sel_id)?;
            if !matches!(layer.content, zonda_doc::LayerKind::Image { .. }) {
                return None;
            }
            if layer.locked {
                return Some(Err("inspector-layer-locked-hint"));
            }
            build_inspector_matte_segment_request(
                &active.composition_id,
                &page.id,
                layer,
                zonda_proto::MatteApplyMode::ReplaceLayerAsset,
                None,
            )
            .map(Ok)
        });
        match target_result {
            Some(Ok(request)) => self.trigger_start_matte_segment(request),
            Some(Err(hint_key)) => {
                self.error_banner = Some(self.catalog.lookup(hint_key));
            }
            None => {
                self.error_banner = Some(self.catalog.lookup("matte-segment-select-image-hint"));
            }
        }
    }

    fn request_media_tools_refresh(&mut self) {
        let project_dir = self
            .active_mirror
            .as_ref()
            .map(|m| m.project_dir().to_path_buf());
        self.media_tools_pending_projects.push_back(project_dir);
        self.bridge.send_async(BridgeCommand::ListMediaTools);
    }

    pub(crate) fn open_image_gen_drawer(&mut self) {
        if self.palette.is_open() {
            self.close_palette();
        }
        if self.export_drawer.is_open() {
            self.close_export_drawer();
        }
        if self.time_travel.is_open() {
            self.time_travel.close();
        }
        if self.providers_drawer.is_open() {
            self.close_providers_drawer();
        }
        if self.video_gen_drawer.is_open() {
            self.close_video_gen_drawer();
        }
        if self.external_mcp.is_open() {
            self.close_external_mcp_drawer();
        }
        self.image_gen_drawer.set_status_message(None);
        self.image_gen_drawer.set_error_message(None);
        self.image_gen_drawer.open();
        if matches!(self.status, DaemonStatus::Connected { .. }) {
            self.request_media_tools_refresh();
        }
    }

    pub(crate) fn close_image_gen_drawer(&mut self) {
        self.image_gen_drawer.close();
    }

    pub(crate) fn toggle_image_gen_drawer(&mut self) {
        if self.image_gen_drawer.is_open() {
            self.close_image_gen_drawer();
        } else {
            self.open_image_gen_drawer();
        }
    }

    pub(crate) fn trigger_start_image_gen(&mut self) {
        self.image_gen_drawer
            .set_prompt_input(self.image_gen_prompt_edit.text.clone());
        self.image_gen_drawer
            .set_negative_prompt_input(self.image_gen_negative_edit.text.clone());

        let active_placement = self.active_image_gen_placement();
        match self.image_gen_drawer.build_request(active_placement) {
            Ok(request) => {
                self.image_gen_drawer.set_error_message(None);
                self.image_gen_drawer.set_status_message(None);
                let Some(project_dir) = self.edited_project_dir(BridgeActionErrorKind::MediaJob)
                else {
                    return;
                };
                self.bridge.send_async(BridgeCommand::StartImageGen {
                    project_dir,
                    request,
                });
            }
            Err(err_key) => {
                let msg = self.catalog.lookup(err_key);
                self.image_gen_drawer.set_status_message(None);
                self.image_gen_drawer.set_error_message(Some(msg));
            }
        }
    }

    fn active_image_gen_placement(&self) -> Option<zonda_proto::ImageGenPlacement> {
        let mirror = self.active_mirror.as_ref()?;
        let project = mirror.project();
        let deliverable_id = self
            .layout
            .selection()
            .selected_deliverable_id
            .clone()
            .or_else(|| project.deliverables.keys().next().cloned())?;
        let deliv = project.deliverables.get(&deliverable_id)?;
        let comp = project.compositions.get(&deliv.composition_id)?;
        let zonda_doc::CompositionKind::Static { pages } = &comp.body else {
            return None;
        };
        let page_index = self
            .selected_page_id
            .as_deref()
            .and_then(|pid| pages.iter().position(|p| p.id == pid))
            .unwrap_or(0);
        Some(zonda_proto::ImageGenPlacement {
            deliverable_id,
            page_index,
            layer_name: None,
        })
    }

    pub(crate) fn has_configured_video_gen_trigger(&self) -> bool {
        self.plugins_catalog
            .as_ref()
            .is_some_and(|cat| cat.has_custom_video_gen_tool)
            || self.providers_drawer.has_secret("VIDEO_GEN_API_KEY")
            || self
                .media_jobs
                .jobs()
                .iter()
                .any(|j| j.tool_kind == "video_gen")
    }

    pub(crate) fn open_video_gen_drawer(&mut self) {
        if self.palette.is_open() {
            self.close_palette();
        }
        if self.export_drawer.is_open() {
            self.close_export_drawer();
        }
        if self.time_travel.is_open() {
            self.time_travel.close();
        }
        if self.providers_drawer.is_open() {
            self.close_providers_drawer();
        }
        if self.image_gen_drawer.is_open() {
            self.close_image_gen_drawer();
        }
        if self.external_mcp.is_open() {
            self.close_external_mcp_drawer();
        }
        let mut resolved_timed: Option<(String, bool, Ticks)> = None;
        if let Some(mirror) = self.active_mirror.as_ref() {
            let project = mirror.project();
            let sel_deliv = self.layout.selection().selected_deliverable_id.clone();
            if let Some(did) = sel_deliv
                && let Some(deliv) = project.deliverables.get(&did)
                && let Some(comp) = project.compositions.get(&deliv.composition_id)
                && matches!(comp.body, zonda_doc::CompositionKind::Timed { .. })
            {
                let playhead = self
                    .video_playback
                    .as_ref()
                    .map(|video| video.playhead())
                    .unwrap_or(Ticks::ZERO);
                resolved_timed = Some((did, true, playhead));
            } else if let Some((did, _)) = project.deliverables.iter().find(|(_, deliv)| {
                project
                    .compositions
                    .get(&deliv.composition_id)
                    .is_some_and(|comp| {
                        matches!(comp.body, zonda_doc::CompositionKind::Timed { .. })
                    })
            }) {
                resolved_timed = Some((did.clone(), false, Ticks::ZERO));
            }
        }
        match resolved_timed {
            Some((did, place_default, start_ticks)) => {
                self.video_gen_drawer.set_deliverable_id(Some(did));
                self.video_gen_drawer.set_place_on_timeline(place_default);
                self.video_gen_drawer.set_timeline_start_ticks(start_ticks);
            }
            None => {
                self.video_gen_drawer.set_deliverable_id(None);
                self.video_gen_drawer.set_place_on_timeline(false);
                self.video_gen_drawer.set_timeline_start_ticks(Ticks::ZERO);
            }
        }
        self.video_gen_drawer.set_error_message(None);
        self.video_gen_drawer.open();
        if self.active_mirror.is_some() && matches!(self.status, DaemonStatus::Connected { .. }) {
            self.bridge.send_async(BridgeCommand::ListMediaJobs);
        }
    }

    pub(crate) fn close_video_gen_drawer(&mut self) {
        self.video_gen_drawer.close();
    }

    pub(crate) fn toggle_video_gen_drawer(&mut self) {
        if self.video_gen_drawer.is_open() {
            self.close_video_gen_drawer();
        } else {
            self.open_video_gen_drawer();
        }
    }

    pub(crate) fn trigger_start_video_gen(&mut self) {
        self.video_gen_drawer
            .set_prompt(self.video_gen_prompt_edit.text.clone());
        self.video_gen_drawer
            .set_aspect_ratio(self.video_gen_aspect_edit.text.clone());
        self.video_gen_drawer
            .set_duration_secs_input(self.video_gen_duration_edit.text.clone());
        self.video_gen_drawer
            .set_seed_input(self.video_gen_seed_edit.text.clone());
        let opt_trimmed = |raw: &str| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        };
        self.video_gen_drawer
            .set_reference_image_asset_id(opt_trimmed(&self.video_gen_ref_image_edit.text));
        self.video_gen_drawer
            .set_end_frame_asset_id(opt_trimmed(&self.video_gen_end_frame_edit.text));
        self.video_gen_drawer
            .set_track_id(opt_trimmed(&self.video_gen_track_edit.text));
        match self.video_gen_drawer.build_request() {
            Ok(request) => {
                self.video_gen_drawer.set_error_message(None);
                let Some(project_dir) = self.edited_project_dir(BridgeActionErrorKind::MediaJob)
                else {
                    return;
                };
                self.bridge.send_async(BridgeCommand::StartVideoGen {
                    project_dir,
                    request,
                });
            }
            Err(err_key) => {
                let msg = self.catalog.lookup(err_key);
                self.video_gen_drawer.set_status_message(None);
                self.video_gen_drawer.set_error_message(Some(msg));
            }
        }
    }
    fn trigger_start_planned_exports(&mut self) {
        let Some(mirror) = &self.active_mirror else {
            return;
        };
        self.error_banner = None;
        let planned = self.export_drawer.planned_exports(mirror.project());
        self.export_starts_pending = self.export_starts_pending.saturating_add(planned.len());
        for (deliverable_id, profile) in planned {
            // Keep UI thread strictly non-blocking so 120Hz frame budget (<= 8.33 ms) holds.
            self.bridge.send_async(BridgeCommand::StartExportJob {
                project_dir: mirror.project_dir().to_path_buf(),
                deliverable_id,
                format: profile.format(),
                output_name: None,
            });
        }
    }

    fn trigger_cancel_export_job(&mut self, job_id: String) {
        self.error_banner = None;
        let Some(project_dir) = self.edited_project_dir(BridgeActionErrorKind::ExportJob) else {
            return;
        };
        self.bridge.send_async(BridgeCommand::CancelExportJob {
            project_dir,
            job_id,
        });
    }

    fn trigger_reveal_export_output(&mut self, raw_path: String) {
        let Some(mirror) = &self.active_mirror else {
            return;
        };
        let project_dir = mirror.project_dir();
        match validate_reveal_export_path(project_dir, Path::new(&raw_path)) {
            Ok(canonical_path) => {
                if !self.headless
                    && let Err(reason) = reveal_export_path_in_os(&canonical_path)
                {
                    let mut args = FluentArgs::new();
                    args.set("reason", reason);
                    self.export_drawer
                        .set_reveal_outcome(Some(RevealStatus::Failed(
                            self.catalog.lookup_args("export-reveal-failed", &args),
                        )));
                    return;
                }
                let shown = display_export_path(project_dir, &canonical_path)
                    .unwrap_or_else(|| "exports/".to_string());
                let mut args = FluentArgs::new();
                args.set("path", shown);
                self.export_drawer
                    .set_reveal_outcome(Some(RevealStatus::Ready(
                        self.catalog.lookup_args("export-reveal-ready", &args),
                    )));
            }
            Err(reason) => {
                let mut args = FluentArgs::new();
                args.set("reason", reason);
                self.export_drawer
                    .set_reveal_outcome(Some(RevealStatus::Failed(
                        self.catalog.lookup_args("export-reveal-failed", &args),
                    )));
            }
        }
    }

    fn build_current_palette_items(&self) -> Vec<crate::palette::PaletteItem> {
        let active_dir = self.active_mirror.as_ref().map(|m| m.project_dir());
        let mut items = build_palette_items_for_workspace(
            &self.catalog,
            self.command_registry.as_ref(),
            &self.recent_projects,
            active_dir,
            self.time_travel.snapshots(),
            self.image_gen_drawer.has_configured_tools(),
        );
        if !self.palette_input.text.trim().is_empty()
            && !items
                .iter()
                .any(|item| item.action == PaletteAction::OpenExternalMcpSettings)
        {
            items.push(crate::palette::external_mcp_palette_item(&self.catalog));
        }
        items
    }

    fn refresh_palette_items(&mut self) {
        let items = self.build_current_palette_items();
        self.palette.set_items(items);
    }

    fn sync_palette_query(&mut self) -> bool {
        if self.palette.is_open() && self.palette_input.text != self.palette.query() {
            let was_empty = self.palette.query().trim().is_empty();
            let now_empty = self.palette_input.text.trim().is_empty();
            if was_empty != now_empty {
                self.refresh_palette_items();
            }
            self.palette.set_query(&self.palette_input.text);
            return true;
        }
        false
    }

    fn open_palette_state(&mut self) {
        if self.export_drawer.is_open() {
            self.close_export_drawer();
        }
        if self.time_travel.is_open() {
            self.time_travel.close();
        }
        if self.external_mcp.is_open() {
            self.close_external_mcp_drawer();
        }
        if self.providers_drawer.is_open() {
            self.close_providers_drawer();
        }
        if self.image_gen_drawer.is_open() {
            self.close_image_gen_drawer();
        }
        if self.video_gen_drawer.is_open() {
            self.close_video_gen_drawer();
        }
        if matches!(self.status, DaemonStatus::Connected { .. }) {
            if self.command_registry.is_some() {
                // Keep opening the Command Palette non-blocking on the 120Hz frame thread when
                // the mirror-synced registry is already populated, refreshing asynchronously.
                self.bridge.send_async(BridgeCommand::FetchCommands);
            } else {
                self.dispatch_bridge_command(BridgeCommand::FetchCommands);
            }
            if self.active_mirror.is_some() {
                self.bridge.send_async(BridgeCommand::FetchSnapshots);
            }
        }
        self.palette_input = TextEdit::default();
        let items = self.build_current_palette_items();
        self.palette.open(items);
    }

    fn open_palette(&mut self, tx: &mut Tx) {
        self.open_palette_state();
        tx.focus(PALETTE_INPUT_KEY, false);
    }

    fn close_palette(&mut self) {
        self.palette.close();
        self.palette_input = TextEdit::default();
    }

    fn confirm_palette_selection(&mut self, tx: &mut Tx) {
        self.sync_palette_query();
        if let Some(action) = self.palette.confirm_selected() {
            self.palette_input = TextEdit::default();
            self.execute_palette_action(action, Some(tx));
        }
    }

    fn confirm_palette_action(&mut self, action: PaletteAction, tx: &mut Tx) {
        self.close_palette();
        self.execute_palette_action(action, Some(tx));
    }

    pub(crate) fn is_daemon_command_enabled(&self, command_id: &str) -> bool {
        self.command_registry
            .as_ref()
            .and_then(|reg| reg.commands.iter().find(|c| c.id == command_id))
            .is_some_and(|desc| desc.enabled)
    }

    pub(crate) fn active_composition_id(&self) -> Option<String> {
        let mirror = self.active_mirror.as_ref()?;
        resolve_active_composition_id(
            mirror.project(),
            self.layout.selection().selected_deliverable_id.as_deref(),
            self.selected_composition_id.as_deref(),
        )
    }

    fn capture_workspace_context(&self) -> WorkspaceContextPayload {
        let active_deliverable_id = self.active_deliverable_item().map(|item| item.id);
        let active_composition_id = self.active_composition_id();
        let active_page_id = self.selected_page_id.clone().or_else(|| {
            self.active_static_canvas
                .as_ref()
                .map(|canvas| canvas.page_id.clone())
        });
        let active_page_index = self
            .active_static_canvas
            .as_ref()
            .map(|canvas| canvas.page_index);
        let selected_layer_id = self
            .layout
            .selection()
            .selected_layer_id
            .clone()
            .or_else(|| {
                self.canvas_manipulation
                    .selected_layer_id()
                    .map(ToOwned::to_owned)
            });
        let (selected_track_id, selected_clip_id) = match self.selected_timeline_clip.as_ref() {
            Some(selected) => (
                Some(selected.track_id.clone()),
                Some(selected.clip_id.clone()),
            ),
            None => (None, None),
        };
        let playhead_ticks = self
            .video_playback
            .as_ref()
            .map(|video| video.playhead().as_i64());
        WorkspaceContextPayload {
            active_deliverable_id,
            active_composition_id,
            active_page_id,
            active_page_index,
            selected_layer_id,
            selected_track_id,
            selected_clip_id,
            playhead_ticks,
            selected_range_start_ticks: None,
            selected_range_end_ticks: None,
        }
    }

    fn trigger_apply_brand_kit(&mut self, brand_kit_id: String) {
        let Some(project_dir) = self.edited_project_dir(BridgeActionErrorKind::ApplyBrandKit)
        else {
            return;
        };
        self.dispatch_bridge_command(BridgeCommand::ApplyBrandKit {
            project_dir,
            brand_kit_id,
        });
    }

    fn trigger_apply_platform_preset(&mut self, composition_id: String, preset_id: String) {
        let Some(project_dir) = self.edited_project_dir(BridgeActionErrorKind::ApplyPlatformPreset)
        else {
            return;
        };
        self.dispatch_bridge_command(BridgeCommand::ApplyPlatformPreset {
            project_dir,
            composition_id,
            preset_id,
        });
    }

    pub(crate) fn is_daemon_connected(&self) -> bool {
        matches!(self.status, DaemonStatus::Connected { .. })
    }

    pub(crate) fn set_skills_toggle_scope(&mut self, scope: SkillToggleScope) {
        self.skills_panel
            .set_toggle_scope(scope, self.active_mirror.is_some());
    }

    pub(crate) fn trigger_reload_plugins(&mut self) {
        if !self.is_daemon_connected() {
            let reason = self.catalog.lookup("skills-err-disconnected");
            let mut args = FluentArgs::new();
            args.set("reason", reason);
            let msg = self.catalog.lookup_args("plugins-fetch-failed", &args);
            self.error_banner = Some(msg.clone());
            self.skills_panel.set_error_message(Some(msg));
            return;
        }
        if self.skills_panel.begin_reload().is_none() {
            return;
        }
        self.error_banner = None;
        if self.headless {
            if let Some(ev) = self
                .bridge
                .send_blocking(BridgeCommand::ReloadPlugins, HEADLESS_ACTION_TIMEOUT)
            {
                self.apply_bridge_event(ev);
            } else {
                let reason = self.catalog.lookup("skills-err-disconnected");
                let mut args = FluentArgs::new();
                args.set("reason", reason);
                let msg = self.catalog.lookup_args("plugins-fetch-failed", &args);
                self.skills_panel.fail_reload(msg);
            }
        } else {
            self.bridge.send_async(BridgeCommand::ReloadPlugins);
        }
    }

    pub(crate) fn trigger_toggle_skill(&mut self, skill_id: String) {
        if !self.is_daemon_connected() {
            let reason = self.catalog.lookup("skills-err-disconnected");
            let mut args = FluentArgs::new();
            args.set("reason", reason);
            let msg = self.catalog.lookup_args("skills-toggle-failed", &args);
            self.error_banner = Some(msg.clone());
            self.skills_panel.set_error_message(Some(msg));
            return;
        }
        if let Err(err_key) = validate_skill_id(&skill_id) {
            let reason = self.catalog.lookup(err_key);
            let mut args = FluentArgs::new();
            args.set("reason", reason);
            let msg = self.catalog.lookup_args("skills-toggle-failed", &args);
            self.error_banner = Some(msg.clone());
            self.skills_panel.set_error_message(Some(msg));
            return;
        }
        let Some(current_enabled) = self
            .skills_panel
            .skills()
            .iter()
            .find(|sk| sk.id == skill_id)
            .map(|sk| sk.enabled)
        else {
            return;
        };
        let scope = self
            .skills_panel
            .effective_toggle_scope(&skill_id, self.active_mirror.is_some());
        let Some(request_gen) = self.skills_panel.begin_toggle(&skill_id) else {
            return;
        };
        self.error_banner = None;
        let cmd = BridgeCommand::ToggleSkill {
            project_dir: self
                .active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf()),
            skill_id,
            enabled: !current_enabled,
            scope,
            request_gen,
        };
        if self.headless {
            if let Some(ev) = self.bridge.send_blocking(cmd, HEADLESS_ACTION_TIMEOUT) {
                self.apply_bridge_event(ev);
            } else {
                let reason = self.catalog.lookup("skills-err-disconnected");
                let mut args = FluentArgs::new();
                args.set("reason", reason);
                let msg = self.catalog.lookup_args("skills-toggle-failed", &args);
                self.skills_panel.fail_pending_toggles(msg);
            }
        } else {
            self.bridge.send_async(cmd);
        }
    }

    fn open_time_travel_drawer(&mut self, focus_input: bool, tx: Option<&mut Tx>) {
        if self.active_mirror.is_none() {
            return;
        }
        if self.palette.is_open() {
            self.close_palette();
        }
        if self.export_drawer.is_open() {
            self.close_export_drawer();
        }
        if self.external_mcp.is_open() {
            self.close_external_mcp_drawer();
        }
        if self.providers_drawer.is_open() {
            self.close_providers_drawer();
        }
        if self.image_gen_drawer.is_open() {
            self.close_image_gen_drawer();
        }
        if self.video_gen_drawer.is_open() {
            self.close_video_gen_drawer();
        }
        self.time_travel.open();
        self.time_travel.set_notice(None);
        self.time_travel.set_error(None);
        if matches!(self.status, DaemonStatus::Connected { .. }) {
            if self.headless && !self.time_travel.snapshots().is_empty() {
                // Already hydrated by boot/create/WS sync; refresh off-thread to preserve 120Hz budget.
                self.bridge.send_async(BridgeCommand::FetchSnapshots);
            } else {
                self.dispatch_bridge_command(BridgeCommand::FetchSnapshots);
            }
        }
        if focus_input && let Some(tx) = tx {
            tx.focus(TIME_TRAVEL_LABEL_INPUT_KEY, false);
        }
    }

    fn toggle_time_travel_drawer(&mut self, tx: &mut Tx) {
        if self.time_travel.is_open() {
            self.time_travel.close();
        } else {
            self.open_time_travel_drawer(false, Some(tx));
        }
    }

    fn dispatch_external_mcp_command(&mut self, cmd: BridgeCommand) {
        self.external_mcp.set_busy(true);
        if self.headless {
            if let Some(ev) = self.bridge.send_blocking(cmd, HEADLESS_ACTION_TIMEOUT) {
                self.apply_bridge_event(ev);
            } else {
                self.external_mcp.set_busy(false);
            }
        } else {
            self.bridge.send_async(cmd);
        }
    }

    pub(crate) fn open_external_mcp_drawer(&mut self) {
        if self.palette.is_open() {
            self.close_palette();
        }
        if self.export_drawer.is_open() {
            self.close_export_drawer();
        }
        if self.time_travel.is_open() {
            self.time_travel.close();
        }
        if self.providers_drawer.is_open() {
            self.close_providers_drawer();
        }
        if self.image_gen_drawer.is_open() {
            self.close_image_gen_drawer();
        }
        if self.video_gen_drawer.is_open() {
            self.close_video_gen_drawer();
        }
        self.external_mcp.open();
        self.external_mcp.set_error(None);
        self.external_mcp.set_notice(None);
        if matches!(self.status, DaemonStatus::Connected { .. }) {
            self.dispatch_external_mcp_command(BridgeCommand::FetchExternalMcpServers);
        }
    }

    pub(crate) fn close_external_mcp_drawer(&mut self) {
        self.external_mcp.close();
        self.external_mcp_secret_value_input = TextEdit::default().secure();
    }

    pub(crate) fn toggle_external_mcp_drawer(&mut self) {
        if self.external_mcp.is_open() {
            self.close_external_mcp_drawer();
        } else {
            self.open_external_mcp_drawer();
        }
    }

    pub(crate) fn has_blocking_modal(&self) -> bool {
        self.palette.is_open() || self.has_open_drawer()
    }

    fn clear_external_mcp_form_inputs(&mut self) {
        self.external_mcp_name_input = TextEdit::default();
        self.external_mcp_endpoint_input = TextEdit::default();
        self.external_mcp_args_input = TextEdit::default();
        self.external_mcp_secret_key_input = TextEdit::default();
        self.external_mcp_secret_value_input = TextEdit::default().secure();
        self.external_mcp.set_allow_insecure_loopback(false);
    }

    pub(crate) fn begin_edit_external_mcp_server(&mut self, entry: &ExternalMcpServerEntry) {
        if !self.is_daemon_connected() || self.external_mcp.is_busy() {
            return;
        }
        self.external_mcp.set_error(None);
        self.external_mcp.set_notice(None);
        self.external_mcp
            .set_allow_insecure_loopback(entry.allow_insecure_loopback);
        self.external_mcp_name_input = TextEdit::default();
        self.external_mcp_name_input.text = entry.name.clone();
        self.external_mcp_endpoint_input = TextEdit::default();
        self.external_mcp_args_input = TextEdit::default();
        self.external_mcp_secret_key_input = TextEdit::default();
        self.external_mcp_secret_value_input = TextEdit::default().secure();

        match &entry.transport {
            ExternalMcpTransport::Http { url, headers } => {
                self.external_mcp
                    .set_transport_kind(ExternalMcpTransportKind::Http);
                self.external_mcp_endpoint_input.text = url.clone();
                if let Some(first_key) = headers.keys().next() {
                    self.external_mcp_secret_key_input.text = first_key.clone();
                }
            }
            ExternalMcpTransport::Stdio { command, args, env } => {
                self.external_mcp
                    .set_transport_kind(ExternalMcpTransportKind::Stdio);
                self.external_mcp_endpoint_input.text = command.clone();
                self.external_mcp_args_input.text = args.join(" ");
                if let Some(first_key) = env.keys().next() {
                    self.external_mcp_secret_key_input.text = first_key.clone();
                }
            }
        }
    }

    pub(crate) fn trigger_upsert_external_mcp_server(&mut self) {
        if !self.is_daemon_connected() || self.external_mcp.is_busy() {
            return;
        }
        let name = self.external_mcp_name_input.text.trim().to_string();
        let endpoint = self.external_mcp_endpoint_input.text.trim().to_string();
        let secret_key = self.external_mcp_secret_key_input.text.trim().to_string();
        if !self.external_mcp_secret_value_input.text.is_empty() && secret_key.is_empty() {
            self.external_mcp.set_notice(None);
            self.external_mcp.set_error(Some(
                self.catalog.lookup("external-mcp-err-secret-key-required"),
            ));
            return;
        }

        let existing_server = self
            .external_mcp
            .servers()
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(&name));
        let existing_key_on_same_transport = existing_server.is_some_and(|srv| {
            match (self.external_mcp.transport_kind(), &srv.transport) {
                (ExternalMcpTransportKind::Http, ExternalMcpTransport::Http { headers, .. }) => {
                    headers
                        .keys()
                        .any(|k| k.eq_ignore_ascii_case(&secret_key))
                }
                (ExternalMcpTransportKind::Stdio, ExternalMcpTransport::Stdio { env, .. }) => {
                    env.contains_key(&secret_key)
                }
                _ => false,
            }
        });
        if !secret_key.is_empty()
            && self.external_mcp_secret_value_input.text.is_empty()
            && !existing_key_on_same_transport
        {
            self.external_mcp.set_notice(None);
            self.external_mcp.set_error(Some(
                self.catalog
                    .lookup("external-mcp-err-secret-value-required"),
            ));
            return;
        }

        let existing_enabled = existing_server.is_none_or(|s| s.enabled);
        let preserve_existing_secrets = existing_server.is_some();

        let secret_value = std::mem::take(&mut self.external_mcp_secret_value_input.text);
        self.external_mcp_secret_value_input = TextEdit::default().secure();

        let transport = match self.external_mcp.transport_kind() {
            ExternalMcpTransportKind::Http => {
                let mut headers = std::collections::BTreeMap::new();
                if !secret_key.is_empty() && !secret_value.is_empty() {
                    headers.insert(secret_key, secret_value);
                }
                ExternalMcpTransport::Http {
                    url: endpoint,
                    headers,
                }
            }
            ExternalMcpTransportKind::Stdio => {
                let args: Vec<String> = self
                    .external_mcp_args_input
                    .text
                    .split_whitespace()
                    .map(str::to_string)
                    .collect();
                let mut env = std::collections::BTreeMap::new();
                if !secret_key.is_empty() && !secret_value.is_empty() {
                    env.insert(secret_key, secret_value);
                }
                ExternalMcpTransport::Stdio {
                    command: endpoint,
                    args,
                    env,
                }
            }
        };

        let server = ExternalMcpServerEntry {
            name,
            enabled: existing_enabled,
            transport,
            allow_insecure_loopback: self.external_mcp.allow_insecure_loopback(),
        };
        self.external_mcp.set_error(None);
        self.external_mcp.set_notice(None);
        self.dispatch_external_mcp_command(BridgeCommand::UpsertExternalMcpServer {
            server,
            preserve_existing_secrets,
        });
    }

    pub(crate) fn trigger_toggle_external_mcp_server(&mut self, name: String, enabled: bool) {
        if !self.is_daemon_connected() || self.external_mcp.is_busy() {
            return;
        }
        self.external_mcp.set_error(None);
        self.external_mcp.set_notice(None);
        self.dispatch_external_mcp_command(BridgeCommand::ToggleExternalMcpServer {
            name,
            enabled,
        });
    }

    pub(crate) fn trigger_delete_external_mcp_server(&mut self, name: String) {
        if !self.is_daemon_connected() || self.external_mcp.is_busy() {
            return;
        }
        self.external_mcp.set_error(None);
        self.external_mcp.set_notice(None);
        self.dispatch_external_mcp_command(BridgeCommand::DeleteExternalMcpServer { name });
    }

    pub(crate) fn trigger_create_time_travel_checkpoint(&mut self) {
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let project_dir = mirror.project_dir().to_path_buf();
        let raw = self.time_travel_label_input.text.clone();
        let label = if raw.trim().is_empty() && !raw.chars().any(char::is_control) {
            let mut args = FluentArgs::new();
            args.set("rev", mirror.revision().to_string());
            self.catalog.lookup_args("time-travel-default-label", &args)
        } else if let Some(err_key) = checkpoint_label_error_key(&raw) {
            let reason = self.catalog.lookup(err_key);
            let mut args = FluentArgs::new();
            args.set("reason", reason);
            let msg = self.catalog.lookup_args("time-travel-invalid-label", &args);
            self.error_banner = Some(msg.clone());
            self.time_travel.set_error(Some(msg));
            return;
        } else {
            raw.trim().to_string()
        };
        self.time_travel.set_error(None);
        self.time_travel_label_input = TextEdit::default();
        self.dispatch_bridge_command(BridgeCommand::CreateSnapshot { project_dir, label });
    }

    pub(crate) fn trigger_restore_time_travel_snapshot(&mut self, snapshot_id: String) {
        if self.restore_in_flight {
            return;
        }
        let Some(mirror) = self.active_mirror.as_ref() else {
            let reason = self.catalog.lookup("time-travel-err-no-active-project");
            let mut args = FluentArgs::new();
            args.set("reason", reason);
            let msg = self
                .catalog
                .lookup_args("time-travel-restore-failed", &args);
            self.error_banner = Some(msg.clone());
            self.time_travel.set_error(Some(msg));
            return;
        };
        let project_dir = mirror.project_dir().to_path_buf();
        if let Some(err_key) = snapshot_id_error_key(&snapshot_id) {
            let reason = self.catalog.lookup(err_key);
            let mut args = FluentArgs::new();
            args.set("reason", reason);
            let msg = self
                .catalog
                .lookup_args("time-travel-restore-failed", &args);
            self.error_banner = Some(msg.clone());
            self.time_travel.set_error(Some(msg));
            return;
        }
        if self.chat.is_turn_running() || self.chat_submit_pending {
            let reason = self.catalog.lookup("time-travel-err-agent-running");
            let mut args = FluentArgs::new();
            args.set("reason", reason);
            let msg = self
                .catalog
                .lookup_args("time-travel-restore-failed", &args);
            self.error_banner = Some(msg.clone());
            self.time_travel.set_error(Some(msg));
            return;
        }
        self.force_sync_copy_doc_draft_from_input();
        if self.copy_doc_editor.has_unsaved_draft_in_current_project() {
            self.show_blocking_copy_doc_draft();
            let reason = self.catalog.lookup("time-travel-err-unsaved-copy-doc");
            let mut args = FluentArgs::new();
            args.set("reason", reason);
            let msg = self
                .catalog
                .lookup_args("time-travel-restore-failed", &args);
            self.error_banner = Some(msg.clone());
            self.time_travel.set_error(Some(msg));
            return;
        }
        if self.canvas_manipulation.is_dragging() {
            let _ = self.canvas_manipulation.cancel_drag();
            self.restore_committed_canvas_scene();
        }
        self.error_banner = None;
        self.dismiss_turn_compare();
        self.time_travel.set_error(None);
        self.time_travel.set_notice(None);
        self.restore_in_flight = true;
        // Never block the 120Hz UI thread waiting on snapshot restore HTTP + SQLite I/O.
        self.bridge.send_async(BridgeCommand::RestoreSnapshot {
            project_dir,
            snapshot_id,
        });
    }

    pub(crate) fn trigger_undo_action(&mut self) {
        if self.canvas_manipulation.is_dragging() {
            let _ = self.canvas_manipulation.cancel_drag();
            self.restore_committed_canvas_scene();
        }
        self.dismiss_turn_compare();
        self.error_banner = None;
        self.time_travel.set_error(None);
        self.time_travel.set_notice(None);
        self.pending_copy_notice = None;
        let Some(project_dir) = self.edited_project_dir(BridgeActionErrorKind::Undo) else {
            return;
        };
        self.send_copy_doc_request(CopyDocRequest::History, BridgeCommand::Undo { project_dir });
    }

    pub(crate) fn trigger_redo_action(&mut self) {
        if self.canvas_manipulation.is_dragging() {
            let _ = self.canvas_manipulation.cancel_drag();
            self.restore_committed_canvas_scene();
        }
        self.dismiss_turn_compare();
        self.error_banner = None;
        self.time_travel.set_error(None);
        self.time_travel.set_notice(None);
        self.pending_copy_notice = None;
        let Some(project_dir) = self.edited_project_dir(BridgeActionErrorKind::Redo) else {
            return;
        };
        self.send_copy_doc_request(CopyDocRequest::History, BridgeCommand::Redo { project_dir });
    }

    fn set_copy_doc_edit_text(&mut self, text: String) {
        let end = text.len();
        self.copy_doc_edit.text = text;
        self.copy_doc_edit.anchor = end;
        self.copy_doc_edit.focus = end;
        self.copy_doc_edit_pending_sync = false;
    }

    /// Brings up the unsaved draft that blocks an action when it is not the visible one, so the
    /// user can save, revert or discard it without having to search for it.
    fn show_blocking_copy_doc_draft(&mut self) {
        if !self.copy_doc_editor.is_dirty()
            && let Some((deliverable_id, copy_doc_id)) = self
                .copy_doc_editor
                .first_reachable_kept_draft()
                .map(|(deliv, doc)| (deliv.to_string(), doc.to_string()))
        {
            if self.copy_doc_editor.active_deliverable_id() != Some(deliverable_id.as_str()) {
                if self.inpaint_mask.is_active() {
                    // Leaving this Deliverable would throw the mask and its prompt away.
                    return;
                }
                self.select_deliverable(deliverable_id);
            }
            self.select_copy_doc_tab(copy_doc_id);
        }
        self.layout.selection_mut().active_chat_tab = ChatPaneTab::CopyDoc;
    }

    /// A Project that opens again no longer lists its drafts as recoverable, so it opens on one.
    fn open_deliverable_with_unsaved_draft(&mut self) {
        if self.copy_doc_editor.is_dirty() {
            return;
        }
        if let Some((deliverable_id, _)) = self.copy_doc_editor.first_reachable_kept_draft() {
            let deliverable_id = deliverable_id.to_string();
            self.select_deliverable(deliverable_id);
            // It closes the mask that the Project came back with, also when nothing else changes.
            self.reopen_kept_inpaint_mask();
        }
    }

    /// Quitting for an update loses unsaved text of every Project, so any of it blocks the quit.
    fn unsaved_copy_doc_blocks_update_quit(&mut self) -> bool {
        self.force_sync_copy_doc_draft_from_input();
        if !self.copy_doc_editor.has_any_dirty_draft() {
            return false;
        }
        self.show_blocking_copy_doc_draft();
        self.error_banner = Some(self.catalog.lookup("updater-unsaved-copy-doc"));
        true
    }

    /// Whether a daemon reply that changes the Copy Doc editor is still pending. Headless
    /// `--settle` captures wait for it.
    fn is_copy_doc_work_in_flight(&self) -> bool {
        !self.copy_doc_requests.is_empty() || self.restore_in_flight
    }

    fn copy_doc_tx_in_flight(&self) -> bool {
        self.copy_doc_requests
            .iter()
            .any(|(_, request)| *request != CopyDocRequest::History)
    }

    fn next_tracked_request_id(&mut self) -> u64 {
        let id = self.next_tracked_request_id;
        self.next_tracked_request_id = id.wrapping_add(1);
        id
    }

    fn send_copy_doc_request(&mut self, request: CopyDocRequest, cmd: BridgeCommand) {
        let id = self.next_tracked_request_id();
        if self.bridge.send_tracked(id, cmd) {
            self.copy_doc_requests.push((id, request));
        }
    }

    fn sync_copy_doc_editor(&mut self, force_replace_draft: bool) {
        let Some(mirror) = self.active_mirror.as_ref() else {
            self.copy_doc_editor.clear_for_project_switch();
            self.copy_doc_edit = TextEdit::default();
            self.copy_doc_edit_pending_sync = false;
            return;
        };
        let selected_deliv = self.layout.selection().selected_deliverable_id.clone();
        if let Some(pending_id) = self.pending_select_copy_doc_id.clone() {
            if self.copy_doc_editor.active_copy_doc_id() == Some(pending_id.as_str()) {
                self.pending_select_copy_doc_id = None;
            } else if let Some(new_text) = self.copy_doc_editor.select_copy_doc(
                mirror,
                selected_deliv.as_deref(),
                &pending_id,
            ) {
                self.pending_select_copy_doc_id = None;
                self.set_copy_doc_edit_text(new_text);
                return;
            }
        }
        if let Some(new_text) = self.copy_doc_editor.sync_with_mirror(
            mirror,
            selected_deliv.as_deref(),
            force_replace_draft,
        ) {
            self.set_copy_doc_edit_text(new_text);
        }
    }

    /// Reconciles pending `on_edit` text mutations into `CopyDocEditorState`.
    ///
    /// Runs in O(1) on idle 120Hz frames when no edit occurred, and avoids triggering a redundant
    /// second `view()` rebuild on normal keystrokes (since `view_copy_doc_editor_pane` reads
    /// `s.copy_doc_edit.text` live during Rune's immediate edit rebuild) unless syncing clears a
    /// visible transient banner.
    pub(crate) fn sync_copy_doc_draft_from_input(&mut self) -> bool {
        if !self.copy_doc_edit_pending_sync {
            return false;
        }
        self.copy_doc_edit_pending_sync = false;
        let had_banner = self.copy_doc_editor.error_message().is_some()
            || self.copy_doc_editor.status_notice().is_some()
            || self.copy_doc_editor.has_external_update();
        if self.copy_doc_editor.draft_content() != self.copy_doc_edit.text {
            self.copy_doc_editor
                .set_draft_content(self.copy_doc_edit.text.clone());
            self.pending_copy_notice = None;
            let dismissed_compare = self.turn_compare.is_active();
            if dismissed_compare {
                self.dismiss_turn_compare();
            }
            return had_banner || dismissed_compare;
        }
        false
    }

    fn force_sync_copy_doc_draft_from_input(&mut self) {
        self.copy_doc_edit_pending_sync = false;
        if self.copy_doc_editor.draft_content() != self.copy_doc_edit.text {
            self.copy_doc_editor
                .set_draft_content(self.copy_doc_edit.text.clone());
            self.pending_copy_notice = None;
        }
    }

    fn localize_copy_doc_error(&self, err_key_or_reason: &str) -> String {
        let resolved = self.catalog.lookup(err_key_or_reason);
        if resolved != err_key_or_reason {
            return resolved;
        }
        let localized_reason = localize_client_error_reason(&self.catalog, err_key_or_reason);
        let mut args = FluentArgs::new();
        args.set("reason", localized_reason);
        self.catalog.lookup_args("tx-dispatch-failed", &args)
    }

    pub(crate) fn select_copy_doc_tab(&mut self, copy_doc_id: String) {
        self.force_sync_copy_doc_draft_from_input();
        self.pending_select_copy_doc_id = None;
        self.pending_copy_notice = None;
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let selected_deliv = self.layout.selection().selected_deliverable_id.clone();
        if let Some(content) =
            self.copy_doc_editor
                .select_copy_doc(mirror, selected_deliv.as_deref(), &copy_doc_id)
        {
            self.set_copy_doc_edit_text(content);
        }
    }

    pub(crate) fn trigger_save_copy_doc(&mut self) {
        if self.copy_doc_tx_in_flight() {
            return;
        }
        self.force_sync_copy_doc_draft_from_input();
        if !self.copy_doc_editor.is_dirty() {
            return;
        }
        let Some(project_dir) = self.edited_project_dir(BridgeActionErrorKind::Transaction) else {
            return;
        };
        let tx_label = self.catalog.lookup("copy-doc-tx-update");
        match self.copy_doc_editor.build_save_transaction(tx_label) {
            Ok(tx) => {
                self.error_banner = None;
                self.copy_doc_editor.set_error_message(None);
                self.copy_doc_editor.set_status_notice(None);
                let saved_path = self
                    .copy_doc_editor
                    .active_copy_doc_path()
                    .map(str::to_string);
                let expected_content = self.copy_doc_editor.draft_content().to_string();
                self.pending_copy_notice = saved_path.map(|path| PendingSaveNotice {
                    path,
                    expected_content,
                });
                self.dismiss_turn_compare();
                self.send_copy_doc_request(
                    CopyDocRequest::Save,
                    BridgeCommand::DispatchTx {
                        project_dir,
                        transaction: tx,
                    },
                );
            }
            Err(err_key) => {
                self.pending_copy_notice = None;
                let localized = self.localize_copy_doc_error(&err_key);
                self.copy_doc_editor.set_error_message(Some(localized));
            }
        }
    }

    pub(crate) fn revert_copy_doc_draft(&mut self) {
        self.pending_copy_notice = None;
        let restored = self.copy_doc_editor.revert_draft();
        self.set_copy_doc_edit_text(restored);
    }

    /// Copies a recoverable draft. It stays listed until the user discards it, so a clipboard that
    /// refuses the text or loses it later costs nothing.
    pub(crate) fn copy_recoverable_draft(&mut self, id: u64, tx: &mut Tx) {
        let Some(text) = self.copy_doc_editor.recoverable_draft_text(id) else {
            return;
        };
        tx.copy_then(text.to_string(), |s: &mut ShellState, result, _tx| {
            s.finish_draft_copy(result);
        });
    }

    /// A newer copy (a double click, for example) is not a failure of this one.
    fn finish_draft_copy(&mut self, result: Result<(), CopyError>) {
        if let Err(CopyError::Failed(_)) = result {
            self.error_banner = Some(self.catalog.lookup("copy-doc-recoverable-copy-failed"));
        }
    }

    /// The next draft moves up under the pointer, so a double click must not discard it as well.
    pub(crate) fn discard_recoverable_draft(&mut self, id: u64) {
        let now = Instant::now();
        if self
            .last_draft_discard
            .is_some_and(|last| now.duration_since(last) < DISCARD_REPEAT_GUARD)
        {
            return;
        }
        if self.copy_doc_editor.discard_recoverable_draft(id) {
            self.last_draft_discard = Some(now);
        }
    }

    pub(crate) fn accept_external_copy_doc_update(&mut self) {
        self.pending_copy_notice = None;
        let latest = self.copy_doc_editor.accept_external_update();
        self.set_copy_doc_edit_text(latest);
    }

    pub(crate) fn trigger_copy_doc_undo(&mut self) {
        self.trigger_undo_action();
    }

    pub(crate) fn trigger_copy_doc_redo(&mut self) {
        self.trigger_redo_action();
    }

    pub(crate) fn is_audio_synth_in_flight(&self) -> bool {
        self.pending_audio_synth.is_some()
    }

    pub(crate) fn trigger_generate_voiceover(&mut self) {
        if self.pending_audio_synth.is_some() {
            return;
        }
        self.force_sync_copy_doc_draft_from_input();
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let project_dir = mirror.project_dir().to_path_buf();
        let default_tool_id = self
            .social_copy_catalog
            .as_ref()
            .and_then(|c| c.audio_synth_tool_ids().first())
            .map(String::as_str);
        let fallback_locale = self.catalog.active_locale().to_string();
        match build_copy_doc_audio_synth_request(
            mirror.project(),
            &self.copy_doc_editor,
            &fallback_locale,
            default_tool_id,
            None,
            None,
        ) {
            Ok(request) => {
                self.error_banner = None;
                self.copy_doc_editor.set_error_message(None);
                self.copy_doc_editor.set_status_notice(None);
                let request_id = self.next_audio_synth_request_id;
                self.next_audio_synth_request_id =
                    self.next_audio_synth_request_id.wrapping_add(1).max(1);
                self.pending_audio_synth = Some((request_id, project_dir.clone()));
                self.bridge.send_async(BridgeCommand::AudioSynthTracked {
                    project_dir,
                    request_id,
                    request,
                });
            }
            Err(err_key) => {
                let localized_reason = self.localize_copy_doc_error(&err_key);
                let mut args = FluentArgs::new();
                args.set("reason", localized_reason);
                let msg = self.catalog.lookup_args("audio-synth-failed-notice", &args);
                self.copy_doc_editor.set_status_notice(None);
                self.copy_doc_editor.set_error_message(Some(msg.clone()));
                self.error_banner = Some(msg);
            }
        }
    }

    pub(crate) fn trigger_create_copy_doc(&mut self) {
        if self.copy_doc_tx_in_flight() {
            return;
        }
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let project_dir = mirror.project_dir().to_path_buf();
        let selected_deliv = self.layout.selection().selected_deliverable_id.as_deref();
        let Some(deliv_id) = resolve_active_deliverable_id(mirror.project(), selected_deliv) else {
            return;
        };
        let next_idx = mirror
            .project()
            .deliverables
            .get(deliv_id)
            .map_or(1, |d| d.copy_docs.len().saturating_add(1));
        let mut title_args = FluentArgs::new();
        title_args.set("index", next_idx as i64);
        let default_title = self
            .catalog
            .lookup_args("copy-doc-default-title", &title_args);
        let tx_label = self.catalog.lookup("copy-doc-tx-create");
        let lang = Some(self.catalog.active_locale_tag());

        match CopyDocEditorState::build_create_copy_doc_transaction(
            mirror.project(),
            mirror.copy_docs(),
            deliv_id,
            &default_title,
            lang,
            tx_label,
        ) {
            Ok((doc, tx)) => {
                self.error_banner = None;
                self.copy_doc_editor.set_error_message(None);
                self.copy_doc_editor.set_status_notice(None);
                self.pending_copy_notice = None;
                let request = CopyDocRequest::Create {
                    deliverable_id: deliv_id.to_string(),
                    copy_doc_id: doc.id.clone(),
                };
                self.pending_select_copy_doc_id = Some(doc.id);
                self.dismiss_turn_compare();
                self.send_copy_doc_request(
                    request,
                    BridgeCommand::DispatchTx {
                        project_dir,
                        transaction: tx,
                    },
                );
            }
            Err(err_key) => {
                self.pending_copy_notice = None;
                let localized = self.localize_copy_doc_error(&err_key);
                self.copy_doc_editor.set_error_message(Some(localized));
            }
        }
    }

    pub(crate) fn trigger_insert_copy_template(
        &mut self,
        deliverable_id: String,
        template_id: String,
        platform_id: String,
        template_name: String,
    ) {
        if self.copy_doc_tx_in_flight() {
            return;
        }
        let Some(project_dir) =
            self.edited_project_dir(BridgeActionErrorKind::InstantiateCopyTemplate)
        else {
            return;
        };
        self.force_sync_copy_doc_draft_from_input();
        let active_doc_id = self
            .copy_doc_editor
            .active_copy_doc_id()
            .map(str::to_string);
        let language = Some(self.catalog.active_locale_tag());
        self.copy_doc_editor.select_platform(platform_id);
        self.copy_doc_editor.set_error_message(None);
        self.copy_doc_editor.set_status_notice(None);
        self.error_banner = None;
        self.pending_copy_notice = None;
        self.dismiss_turn_compare();
        self.send_copy_doc_request(
            CopyDocRequest::Template {
                deliverable_id: deliverable_id.clone(),
                copy_doc_id: active_doc_id.clone(),
                template_name,
            },
            BridgeCommand::InstantiateCopyTemplate {
                project_dir,
                deliverable_id,
                template_id,
                copy_doc_id: active_doc_id,
                language,
            },
        );
    }

    pub(crate) fn has_open_drawer(&self) -> bool {
        self.time_travel.is_open()
            || self.export_drawer.is_open()
            || self.external_mcp.is_open()
            || self.providers_drawer.is_open()
            || self.image_gen_drawer.is_open()
            || self.video_gen_drawer.is_open()
    }

    pub(crate) fn handle_global_copy_doc_save_shortcut(&mut self, ev: &KeyEvent) -> bool {
        if !self.has_blocking_modal()
            && self.layout.selection().active_chat_tab == ChatPaneTab::CopyDoc
            && is_copy_doc_save_shortcut(ev)
        {
            self.trigger_save_copy_doc();
            return true;
        }
        false
    }

    pub(crate) fn handle_copy_doc_editor_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if is_command_palette_shortcut(ev) {
            tx.instant();
            self.open_palette(tx);
            return true;
        }
        if is_time_travel_shortcut(ev) && self.active_mirror.is_some() {
            tx.instant();
            self.toggle_time_travel_drawer(tx);
            return true;
        }
        if is_export_shortcut(ev) {
            tx.instant();
            self.toggle_export_drawer();
            return true;
        }
        if is_external_mcp_shortcut(ev) {
            tx.instant();
            self.toggle_external_mcp_drawer();
            return true;
        }
        if !self.has_blocking_modal() && is_copy_doc_save_shortcut(ev) {
            tx.instant();
            self.trigger_save_copy_doc();
            return true;
        }
        false
    }

    pub(crate) fn handle_time_travel_input_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if is_command_palette_shortcut(ev) {
            tx.instant();
            self.open_palette(tx);
            return true;
        }
        match &ev.key {
            Key::Escape => {
                tx.instant();
                self.time_travel.close();
                true
            }
            Key::Enter => {
                tx.instant();
                self.trigger_create_time_travel_checkpoint();
                true
            }
            _ => false,
        }
    }

    fn execute_palette_action(&mut self, action: PaletteAction, tx: Option<&mut Tx>) {
        match action {
            PaletteAction::CreateProject { suggested_name } => {
                if let Some(name) = suggested_name
                    && !name.trim().is_empty()
                {
                    self.dispatch_bridge_command(BridgeCommand::NewDefaultProject { name });
                } else {
                    self.trigger_new_default_project();
                }
            }
            PaletteAction::SwitchProject { path, title: _ } => {
                self.trigger_switch_project(path);
            }
            PaletteAction::Undo => {
                self.trigger_undo_action();
            }
            PaletteAction::Redo => {
                self.trigger_redo_action();
            }
            PaletteAction::OpenTimeTravel => {
                self.open_time_travel_drawer(false, tx);
            }
            PaletteAction::CreateTimeTravelSnapshot => {
                self.open_time_travel_drawer(true, tx);
            }
            PaletteAction::RestoreTimeTravelSnapshot {
                snapshot_id,
                label: _,
            } => {
                self.trigger_restore_time_travel_snapshot(snapshot_id);
            }
            PaletteAction::SwitchLocale { tag } => {
                self.set_locale(&tag);
            }
            PaletteAction::ApplyBrandKit { brand_kit_id } => {
                self.trigger_apply_brand_kit(brand_kit_id);
            }
            PaletteAction::ApplyPlatformPreset { preset_id } => {
                if let Some(composition_id) = self.active_composition_id() {
                    self.trigger_apply_platform_preset(composition_id, preset_id);
                }
            }
            PaletteAction::ReloadPlugins => {
                self.trigger_reload_plugins();
            }
            PaletteAction::ToggleSafeZones => {
                if self.active_mirror.is_some() {
                    self.toggle_safe_zones();
                }
            }
            PaletteAction::OpenExternalMcpSettings => {
                self.open_external_mcp_drawer();
            }
            PaletteAction::InsertShape { preset } => {
                self.trigger_insert_shape_layer(preset);
            }
            PaletteAction::OpenProviders => {
                self.open_providers_drawer();
            }
            PaletteAction::OpenImageGen => {
                self.open_image_gen_drawer();
            }
            PaletteAction::GenerateVideo => {
                self.open_video_gen_drawer();
            }
            PaletteAction::RemoveBackground => {
                self.trigger_remove_background_for_selected_layer();
            }
            PaletteAction::GenerateVoiceover => {
                self.trigger_generate_voiceover();
            }
            PaletteAction::EnterInpaintMaskOverlay => {
                self.enter_inpaint_mask_overlay();
            }
            PaletteAction::DaemonCommand { id } => {
                let mut args = FluentArgs::new();
                args.set("id", id);
                self.error_banner = Some(
                    self.catalog
                        .lookup_args("palette-command-unsupported", &args),
                );
            }
        }
    }
}

pub(crate) fn display_project_path_for_inspector(path: &Path, headless: bool) -> String {
    display_project_path(path, headless)
}

fn display_project_path(path: &Path, headless: bool) -> String {
    if headless {
        // Keep headless snapshot pixels deterministic (no ephemeral temp directory prefixes).
        if let Some(folder) = path.file_name().and_then(|n| n.to_str()) {
            return format!("{folder}/zonda.json");
        }
    }
    path.to_string_lossy().into_owned()
}

fn display_recent_path(raw: &str, headless: bool) -> String {
    if headless {
        let path = Path::new(raw);
        if let Some(folder) = path.file_name().and_then(|n| n.to_str()) {
            return folder.to_string();
        }
    }
    raw.to_string()
}

fn is_command_palette_shortcut(ev: &KeyEvent) -> bool {
    if !ev.mods.shift || ev.mods.alt {
        return false;
    }
    if ev.is_command('p') {
        return true;
    }
    (ev.mods.cmd || ev.mods.ctrl || ev.mods.logo)
        && matches!(&ev.key, Key::Text(s) if s.eq_ignore_ascii_case("p"))
}

fn handle_palette_key(s: &mut ShellState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if is_command_palette_shortcut(ev) {
        tx.instant();
        if s.palette.is_open() {
            s.close_palette();
        } else {
            s.open_palette(tx);
        }
        return true;
    }

    if !s.palette.is_open() {
        return false;
    }

    s.sync_palette_query();
    match &ev.key {
        Key::Escape => {
            tx.instant();
            s.close_palette();
            true
        }
        Key::Down => {
            tx.instant();
            s.palette.move_down();
            true
        }
        Key::Up => {
            tx.instant();
            s.palette.move_up();
            true
        }
        Key::Enter => {
            tx.instant();
            s.confirm_palette_selection(tx);
            true
        }
        _ => false,
    }
}

fn is_undo_or_redo_shortcut(ev: &KeyEvent) -> Option<PaletteAction> {
    if ev.mods.alt {
        return None;
    }
    let is_z = ev.is_command('z')
        || ((ev.mods.cmd || ev.mods.ctrl || ev.mods.logo)
            && matches!(&ev.key, Key::Text(s) if s.eq_ignore_ascii_case("z")));
    if !is_z {
        return None;
    }
    if ev.mods.shift {
        Some(PaletteAction::Redo)
    } else {
        Some(PaletteAction::Undo)
    }
}

fn is_export_shortcut(ev: &KeyEvent) -> bool {
    if ev.mods.alt || ev.mods.shift {
        return false;
    }
    ev.is_command('e')
        || ((ev.mods.cmd || ev.mods.ctrl || ev.mods.logo)
            && matches!(&ev.key, Key::Text(s) if s.eq_ignore_ascii_case("e")))
}

fn is_providers_shortcut(ev: &KeyEvent) -> bool {
    if ev.mods.alt || !ev.mods.shift {
        return false;
    }
    ev.is_command('k')
        || ((ev.mods.cmd || ev.mods.ctrl || ev.mods.logo)
            && matches!(&ev.key, Key::Text(s) if s.eq_ignore_ascii_case("k")))
}

fn is_image_gen_shortcut(ev: &KeyEvent) -> bool {
    if ev.mods.alt || !ev.mods.shift {
        return false;
    }
    ev.is_command('g')
        || ((ev.mods.cmd || ev.mods.ctrl || ev.mods.logo)
            && matches!(&ev.key, Key::Text(s) if s.eq_ignore_ascii_case("g")))
}

fn is_video_gen_shortcut(ev: &KeyEvent) -> bool {
    if ev.mods.alt || !ev.mods.shift {
        return false;
    }
    ev.is_command('v')
        || ((ev.mods.cmd || ev.mods.ctrl || ev.mods.logo)
            && matches!(&ev.key, Key::Text(s) if s.eq_ignore_ascii_case("v")))
}

fn is_inpaint_mask_overlay_shortcut(ev: &KeyEvent) -> bool {
    if ev.mods.alt || !ev.mods.shift {
        return false;
    }
    ev.is_command('m')
        || ((ev.mods.cmd || ev.mods.ctrl || ev.mods.logo)
            && matches!(&ev.key, Key::Text(s) if s.eq_ignore_ascii_case("m")))
}

fn on_key(s: &mut ShellState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if handle_palette_key(s, ev, tx) {
        return true;
    }
    handle_non_palette_key(s, ev, Some(tx))
}

fn handle_non_palette_key(s: &mut ShellState, ev: &KeyEvent, mut tx: Option<&mut Tx>) -> bool {
    macro_rules! instant_tx {
        () => {
            if let Some(t) = tx.as_deref_mut() {
                t.instant();
            }
        };
    }

    // Close any open right-side drawer on Escape before background find/canvas controls.
    if !s.palette.is_open() && matches!(&ev.key, Key::Escape) {
        if s.external_mcp.is_open() {
            instant_tx!();
            s.close_external_mcp_drawer();
            return true;
        }
        if s.video_gen_drawer.is_open() {
            instant_tx!();
            s.close_video_gen_drawer();
            return true;
        }
        if s.image_gen_drawer.is_open() {
            instant_tx!();
            s.close_image_gen_drawer();
            return true;
        }
        if s.providers_drawer.is_open() {
            instant_tx!();
            s.close_providers_drawer();
            return true;
        }
        if s.export_drawer.is_open() {
            instant_tx!();
            s.close_export_drawer();
            return true;
        }
        if s.time_travel.is_open() {
            instant_tx!();
            s.time_travel.close();
            return true;
        }
    }
    if !s.has_blocking_modal()
        && s.transcript_find_open
        && matches!(&ev.key, Key::Escape)
    {
        instant_tx!();
        s.transcript_close_find();
        return true;
    }
    if !s.has_blocking_modal()
        && s.layout.selection().active_chat_tab == ChatPaneTab::Transcript
        && !ev.mods.alt
        && !ev.mods.shift
        && (ev.mods.cmd || ev.mods.ctrl || ev.mods.logo)
        && matches!(&ev.key, Key::Text(text) if text.eq_ignore_ascii_case("f"))
    {
        instant_tx!();
        s.transcript_find_open = true;
        s.transcript_find_active_match = None;
        return true;
    }
    if !s.palette.is_open() && is_time_travel_shortcut(ev) && s.active_mirror.is_some() {
        if let Some(t) = tx.as_deref_mut() {
            t.instant();
            s.toggle_time_travel_drawer(t);
        } else if s.time_travel.is_open() {
            s.time_travel.close();
        } else {
            s.open_time_travel_drawer(false, None);
        }
        return true;
    }
    if !s.palette.is_open() && is_providers_shortcut(ev) {
        instant_tx!();
        s.toggle_providers_drawer();
        return true;
    }
    if !s.palette.is_open() && is_image_gen_shortcut(ev) {
        instant_tx!();
        s.toggle_image_gen_drawer();
        return true;
    }
    if !s.palette.is_open() && is_video_gen_shortcut(ev) && s.active_mirror.is_some() {
        instant_tx!();
        s.toggle_video_gen_drawer();
        return true;
    }
    if !s.palette.is_open() && is_external_mcp_shortcut(ev) {
        instant_tx!();
        s.toggle_external_mcp_drawer();
        return true;
    }
    if !s.palette.is_open() && is_export_shortcut(ev) {
        instant_tx!();
        s.toggle_export_drawer();
        return true;
    }
    if !s.palette.is_open()
        && !s.has_open_drawer()
        && s.inpaint_mask.is_active()
        && matches!(&ev.key, Key::Escape)
    {
        instant_tx!();
        s.discard_inpaint_mask_overlay();
        return true;
    }
    if !s.palette.is_open()
        && !s.has_open_drawer()
        && is_inpaint_mask_overlay_shortcut(ev)
    {
        instant_tx!();
        if s.inpaint_mask.is_active() {
            s.discard_inpaint_mask_overlay();
        } else {
            s.enter_inpaint_mask_overlay();
        }
        return true;
    }
    if !s.palette.is_open()
        && !s.has_open_drawer()
        && s.canvas_manipulation.is_dragging()
        && matches!(&ev.key, Key::Escape)
    {
        instant_tx!();
        let _ = s.canvas_manipulation.cancel_drag();
        s.restore_committed_canvas_scene();
        return true;
    }
    if !s.palette.is_open()
        && !s.has_open_drawer()
        && s.dragging_splitter.is_some()
        && matches!(&ev.key, Key::Escape)
    {
        instant_tx!();
        s.dragging_splitter = None;
        return true;
    }
    if !s.palette.is_open()
        && !s.has_open_drawer()
        && s.turn_compare.is_active()
    {
        if matches!(&ev.key, Key::Escape) {
            instant_tx!();
            s.dismiss_turn_compare();
            return true;
        }
        if !ev.mods.alt
            && !ev.mods.ctrl
            && !ev.mods.cmd
            && !ev.mods.logo
            && matches!(&ev.key, Key::Text(text) if text.eq_ignore_ascii_case("b"))
        {
            instant_tx!();
            let _ = s.turn_compare.toggle_before_after();
            return true;
        }
    }
    if s.handle_global_copy_doc_save_shortcut(ev) {
        instant_tx!();
        return true;
    }
    // `AppSpec::on_key` only sees keys unhandled by the focused control, so focused `text_input`
    // widgets keep their own text Undo/Redo while unfocused Mod+Z / Mod+Shift+Z dispatch project
    // Undo/Redo through `zondad` when enabled in the command registry.
    if !s.has_blocking_modal()
        && let Some(action) = is_undo_or_redo_shortcut(ev)
    {
        let command_id = match action {
            PaletteAction::Undo => "edit.undo",
            PaletteAction::Redo => "edit.redo",
            _ => return false,
        };
        if s.is_daemon_command_enabled(command_id) {
            instant_tx!();
            s.execute_palette_action(action, None);
            return true;
        }
    }
    if !s.has_blocking_modal()
        && !s.chat_composer_ui.has_open_popover()
        && (s.active_static_canvas.is_some() || s.video_playback.is_some())
    {
        let mod_held = ev.mods.cmd || ev.mods.ctrl || ev.mods.logo;
        if mod_held && !ev.mods.alt {
            let zoom_key = match &ev.key {
                Key::Command(ch) => Some(*ch),
                Key::Text(k) => {
                    let mut chars = k.chars();
                    match (chars.next(), chars.next()) {
                        (Some(ch), None) => Some(ch),
                        _ => None,
                    }
                }
                _ => None,
            };
            match zoom_key {
                Some('=' | '+') => {
                    instant_tx!();
                    s.zoom_canvas_by(1.25);
                    return true;
                }
                Some('-' | '_') => {
                    instant_tx!();
                    s.zoom_canvas_by(0.8);
                    return true;
                }
                Some('0') => {
                    instant_tx!();
                    s.reset_canvas_viewport();
                    return true;
                }
                _ => {}
            }
        }
        if ev.mods.alt && !mod_held {
            const PAN_STEP_PT: f32 = 40.0;
            let delta = match &ev.key {
                Key::Left => Some([PAN_STEP_PT, 0.0]),
                Key::Right => Some([-PAN_STEP_PT, 0.0]),
                Key::Up => Some([0.0, PAN_STEP_PT]),
                Key::Down => Some([0.0, -PAN_STEP_PT]),
                _ => None,
            };
            if let Some([dx, dy]) = delta {
                instant_tx!();
                s.pan_canvas_by(dx, dy);
                return true;
            }
        }
    }
    if !s.has_blocking_modal()
        && !s.chat_composer_ui.has_open_popover()
        && s.video_playback.is_some()
        && !ev.mods.cmd
        && !ev.mods.ctrl
        && !ev.mods.alt
        && !ev.mods.logo
        && matches!(&ev.key, Key::Text(text) if text == " ")
    {
        instant_tx!();
        s.toggle_video_playback();
        return true;
    }
    false
}

impl PaletteHost for ShellState {
    fn palette_filtered(&self) -> &[PaletteMatch] {
        self.palette.filtered()
    }

    fn palette_selected_index(&self) -> usize {
        self.palette.selected_index()
    }

    fn palette_input(&self) -> &TextEdit {
        &self.palette_input
    }

    fn palette_input_mut(&mut self) -> &mut TextEdit {
        &mut self.palette_input
    }

    fn palette_catalog(&self) -> &I18nCatalog {
        &self.catalog
    }

    fn palette_theme(&self) -> DirectionCTheme {
        self.theme
    }

    fn palette_kit(&self) -> &rune_kit_core::Kit {
        &self.kit
    }

    fn palette_handle_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        handle_palette_key(self, ev, tx)
    }

    fn palette_close(&mut self) {
        self.close_palette();
    }

    fn palette_confirm_action(&mut self, action: PaletteAction, tx: &mut Tx) {
        self.confirm_palette_action(action, tx);
    }
}

impl TranscriptHost for ShellState {
    fn transcript_state(&self) -> &TranscriptPanelState {
        &self.transcript_panel
    }

    fn transcript_active_view(&self) -> Option<ActiveTranscriptView> {
        let mirror = self.active_mirror.as_ref()?;
        resolve_active_transcript_view(
            mirror.project(),
            mirror.transcript_docs(),
            self.layout.selection().selected_deliverable_id.as_deref(),
            self.selected_composition_id.as_deref(),
            &self.transcript_panel,
        )
    }

    fn transcript_has_timed_composition(&self) -> bool {
        self.video_playback.is_some()
    }

    fn transcript_is_connected(&self) -> bool {
        matches!(self.status, DaemonStatus::Connected { .. }) && self.active_mirror.is_some()
    }

    fn transcript_catalog(&self) -> &I18nCatalog {
        &self.catalog
    }

    fn transcript_theme(&self) -> DirectionCTheme {
        self.theme
    }

    fn transcript_live_timecode(&self) -> &LiveText {
        &self.live_timecode
    }

    fn transcript_select_id(&mut self, transcript_id: String) {
        self.transcript_panel.select_transcript(transcript_id);
    }

    fn transcript_click_word(&mut self, word_index: u32, seek_tick: Ticks) {
        let _ = self.transcript_panel.click_word(word_index, seek_tick, false);
        self.transcript_panel.set_notice(None);
        if let (Some(mirror), Some(video)) = (&self.active_mirror, self.video_playback.as_mut()) {
            video.seek_to_nonblocking(mirror.project(), seek_tick);
            self.refresh_video_live_hud();
        }
        self.refresh_turn_compare_for_active_target();
    }

    fn transcript_toggle_span_extend(&mut self) {
        let _ = self.transcript_panel.toggle_span_extend();
    }

    fn transcript_set_cut_mode(&mut self, mode: TranscriptCutMode) {
        self.transcript_panel.set_cut_mode(mode);
    }

    fn transcript_clear_selection(&mut self) {
        self.transcript_panel.clear_selection();
        self.transcript_panel.set_error(None);
        self.transcript_panel.set_notice(None);
    }

    fn transcript_dispatch_cut(&mut self) {
        if self.transcript_panel.is_cut_pending() {
            return;
        }
        if !matches!(self.status, DaemonStatus::Connected { .. }) {
            return;
        }
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let project_dir = mirror.project_dir().to_path_buf();
        let Some(view) = self.transcript_active_view() else {
            return;
        };
        let Some(selection) = view.selection else {
            let msg = localize_transcript_action_error(
                &self.catalog,
                &crate::transcript::TranscriptActionError::NoWordSpanSelected,
            );
            self.transcript_panel.set_error(Some(msg));
            return;
        };

        let mut label_args = FluentArgs::new();
        label_args.set("transcript", view.transcript_id.clone());
        label_args.set("start", i64::from(selection.start_index()));
        label_args.set("end", i64::from(selection.end_index()));
        let tx_label = self
            .catalog
            .lookup_args("transcript-cut-tx-label", &label_args);

        match build_transcript_cut_transaction(
            mirror.project(),
            mirror.transcript_docs(),
            &view.composition_id,
            &view.transcript_id,
            view.cut_mode,
            selection,
            view.timeline_offset,
            tx_label,
        ) {
            Ok(transaction) => {
                self.dismiss_turn_compare();
                let request_id = self.next_transcript_cut_request_id;
                self.next_transcript_cut_request_id = request_id.saturating_add(1);
                self.transcript_panel.set_cut_pending(true);
                self.transcript_panel.set_error(None);
                self.transcript_panel.set_notice(None);
                self.pending_transcript_cut = Some((request_id, project_dir.clone()));
                self.bridge
                    .send_async(BridgeCommand::DispatchTranscriptCutTracked {
                        project_dir,
                        transaction,
                        request_id,
                    });
            }
            Err(err) => {
                let msg = localize_transcript_action_error(&self.catalog, &err);
                self.transcript_panel.set_notice(None);
                self.transcript_panel.set_error(Some(msg));
            }
        }
    }

    fn transcript_dispatch_undo(&mut self) {
        if !matches!(self.status, DaemonStatus::Connected { .. }) {
            return;
        }
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let project_dir = mirror.project_dir().to_path_buf();
        self.dismiss_turn_compare();
        self.transcript_panel.set_error(None);
        self.transcript_panel.set_notice(None);
        self.transcript_undo_pending = true;
        self.bridge.send_async(BridgeCommand::Undo { project_dir });
    }

    fn transcript_kit(&self) -> rune_kit_core::Kit {
        self.kit.clone()
    }

    fn transcript_find_input(&self) -> Option<&TextEdit> {
        self.transcript_find_open
            .then_some(&self.transcript_find_input)
    }

    fn transcript_find_input_mut(&mut self) -> Option<&mut TextEdit> {
        self.transcript_find_open
            .then_some(&mut self.transcript_find_input)
    }

    fn transcript_find_query(&self) -> &str {
        if self.transcript_find_open {
            &self.transcript_find_input.text
        } else {
            ""
        }
    }

    fn transcript_find_matches(&self) -> (Option<usize>, usize) {
        let total = transcript_find_match_indices(self).len();
        let active = self.transcript_find_active_match.filter(|&idx| idx < total);
        (active, total)
    }

    fn transcript_step_find(&mut self, forward: bool) {
        let total = transcript_find_match_indices(self).len();
        if total == 0 {
            self.transcript_find_active_match = None;
            return;
        }
        let next = match self.transcript_find_active_match {
            Some(current) if current < total => {
                if forward {
                    (current + 1) % total
                } else if current == 0 {
                    total - 1
                } else {
                    current - 1
                }
            }
            _ => {
                if forward {
                    0
                } else {
                    total - 1
                }
            }
        };
        self.transcript_find_active_match = Some(next);
    }

    fn transcript_close_find(&mut self) {
        self.transcript_find_open = false;
        self.transcript_find_input = TextEdit::default();
        self.transcript_find_active_match = None;
    }
}

fn transcript_find_match_indices(s: &ShellState) -> Vec<usize> {
    let query = s.transcript_find_input.text.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let Some(view) = s.transcript_active_view() else {
        return Vec::new();
    };
    view.words
        .iter()
        .enumerate()
        .filter(|(_, word)| word.text.to_lowercase().contains(&query))
        .map(|(idx, _)| idx)
        .collect()
}

fn chat_attachment_input(attachment: &StagedChatAttachment) -> ChatAttachmentInput {
    match attachment {
        StagedChatAttachment::LocalFile { path, .. } => ChatAttachmentInput::LocalFile {
            path: path.to_string_lossy().into_owned(),
        },
        StagedChatAttachment::ProjectSmartMedia { asset_id, .. } => {
            ChatAttachmentInput::ProjectSmartMedia {
                asset_id: asset_id.clone(),
            }
        }
        StagedChatAttachment::ProjectCopyDoc { doc_id, .. } => {
            ChatAttachmentInput::ProjectCopyDoc {
                doc_id: doc_id.clone(),
            }
        }
    }
}

fn optimistic_attachment_record(attachment: &StagedChatAttachment) -> ChatAttachmentRecord {
    match attachment {
        StagedChatAttachment::LocalFile { path, name } => ChatAttachmentRecord {
            name: name.clone(),
            mime_type: String::new(),
            size_bytes: 0,
            source_kind: ChatAttachmentSourceKind::LocalFile,
            block_kind: ChatAttachmentBlockKind::Resource,
            asset_id: None,
            doc_id: None,
            display_path: Some(path.to_string_lossy().into_owned()),
        },
        StagedChatAttachment::ProjectSmartMedia { asset_id, name, .. } => ChatAttachmentRecord {
            name: name.clone(),
            mime_type: String::new(),
            size_bytes: 0,
            source_kind: ChatAttachmentSourceKind::ProjectSmartMedia,
            block_kind: ChatAttachmentBlockKind::Resource,
            asset_id: Some(asset_id.clone()),
            doc_id: None,
            display_path: None,
        },
        StagedChatAttachment::ProjectCopyDoc {
            doc_id,
            title,
            path,
        } => ChatAttachmentRecord {
            name: if title.trim().is_empty() {
                path.clone()
            } else {
                title.clone()
            },
            mime_type: String::new(),
            size_bytes: 0,
            source_kind: ChatAttachmentSourceKind::ProjectCopyDoc,
            block_kind: ChatAttachmentBlockKind::Resource,
            asset_id: None,
            doc_id: Some(doc_id.clone()),
            display_path: Some(path.clone()),
        },
    }
}

fn send_chat_config_update(
    s: &mut ShellState,
    config_id: Option<String>,
    value: Option<String>,
    fallback_permission_policy: Option<crate::chat::ChatFallbackPermissionPolicy>,
) {
    if !matches!(s.status, DaemonStatus::Connected { .. }) {
        return;
    }
    let Some(mirror) = s.active_mirror.as_ref() else {
        return;
    };
    let project_dir = mirror.project_dir().to_path_buf();
    let thread_id = match s.chat.active_thread().map(|t| t.id.clone()) {
        Some(thread_id) => thread_id,
        None => match s.chat.preferred_thread_id().map(ToOwned::to_owned) {
            Some(thread_id) => thread_id,
            None => s.chat.ensure_preferred_thread_id(),
        },
    };
    let profile = s.chat.selected_profile();
    let cmd = BridgeCommand::SetChatConfig {
        project_dir,
        thread_id,
        profile,
        config_id,
        value,
        fallback_permission_policy,
    };
    if s.headless {
        if let Some(ev) = s.bridge.send_blocking(cmd, AGENT_CHECK_TIMEOUT) {
            s.apply_bridge_event(ev);
        }
    } else {
        s.bridge.send_async(cmd);
    }
}

impl ChatHost for ShellState {
    fn chat_state(&self) -> &ChatPaneState {
        &self.chat
    }

    fn chat_input(&self) -> &TextEdit {
        &self.chat_input
    }

    fn chat_input_mut(&mut self) -> &mut TextEdit {
        &mut self.chat_input
    }

    fn chat_catalog(&self) -> &I18nCatalog {
        &self.catalog
    }

    fn chat_theme(&self) -> DirectionCTheme {
        self.theme
    }

    fn chat_active_project_dir(&self) -> Option<&Path> {
        self.active_mirror.as_ref().map(ReadOnlyMirror::project_dir)
    }

    fn chat_is_headless(&self) -> bool {
        self.headless
    }

    fn chat_is_submit_pending(&self) -> bool {
        self.chat_submit_pending
    }

    fn chat_preview_pixels(&self, key: &ChatPreviewKey) -> Option<&Pixels> {
        self.chat_preview_cache.get_pixel(key)
    }

    fn chat_preview_failed(&self, key: &ChatPreviewKey) -> bool {
        self.chat_preview_cache.is_failed(key)
    }

    fn chat_kit(&self) -> rune_kit_core::Kit {
        self.kit.clone()
    }

    fn chat_composer_ui(&self) -> Option<&ChatComposerUiState> {
        Some(&self.chat_composer_ui)
    }

    fn chat_composer_ui_mut(&mut self) -> Option<&mut ChatComposerUiState> {
        Some(&mut self.chat_composer_ui)
    }

    fn chat_project_attachable_assets(&self) -> Vec<ProjectAttachableAsset> {
        let Some(mirror) = self.active_mirror.as_ref() else {
            return Vec::new();
        };
        let project = mirror.project();
        let mut assets = Vec::new();
        for (id, media) in &project.media {
            let name = Path::new(&media.asset_path)
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| !name.is_empty())
                .unwrap_or(id.as_str())
                .to_string();
            let kind_label = self.catalog.lookup(media_kind_label_key(media.kind));
            assets.push(ProjectAttachableAsset::SmartMedia {
                asset_id: id.clone(),
                name,
                kind_label,
            });
        }
        let mut seen_docs = HashSet::new();
        for deliverable in project.deliverables.values() {
            for doc in &deliverable.copy_docs {
                if !seen_docs.insert(doc.id.clone()) {
                    continue;
                }
                assets.push(ProjectAttachableAsset::CopyDoc {
                    doc_id: doc.id.clone(),
                    title: doc.title.clone(),
                    path: doc.path.clone(),
                });
            }
        }
        assets
    }

    fn chat_stage_local_files(&mut self, paths: &[PathBuf]) {
        self.chat.stage_local_files(paths);
    }

    fn chat_stage_project_asset(&mut self, asset: ProjectAttachableAsset) {
        self.chat.stage_project_asset(asset);
    }

    fn chat_remove_staged_attachment(&mut self, index: usize) {
        let _ = self.chat.remove_staged_attachment(index);
    }

    fn chat_set_drop_hovered(&mut self, hovered: bool) {
        self.chat.set_drop_hovered(hovered);
    }

    fn chat_choose_model(&mut self, value: String) {
        let Some(option_id) = self
            .chat
            .active_session_config()
            .and_then(|config| config.model_option())
            .and_then(|option| {
                option
                    .options
                    .iter()
                    .any(|choice| choice.value == value)
                    .then(|| option.id.clone())
            })
        else {
            return;
        };
        send_chat_config_update(self, Some(option_id), Some(value), None);
    }

    fn chat_choose_effort(&mut self, value: String) {
        let Some(option_id) = self
            .chat
            .active_session_config()
            .and_then(|config| config.effort_option())
            .and_then(|option| {
                option
                    .options
                    .iter()
                    .any(|choice| choice.value == value)
                    .then(|| option.id.clone())
            })
        else {
            return;
        };
        send_chat_config_update(self, Some(option_id), Some(value), None);
    }

    fn chat_choose_mode(&mut self, value: String) {
        let Some(option_id) = self
            .chat
            .active_session_config()
            .and_then(|config| config.mode_option())
            .and_then(|option| {
                option
                    .options
                    .iter()
                    .any(|choice| choice.value == value)
                    .then(|| option.id.clone())
            })
        else {
            return;
        };
        send_chat_config_update(self, Some(option_id), Some(value), None);
    }

    fn chat_choose_fallback_policy(&mut self, policy: crate::chat::ChatFallbackPermissionPolicy) {
        send_chat_config_update(self, None, None, Some(policy));
    }

    fn chat_select_profile(&mut self, profile: ChatAgentProfile) {
        self.chat.set_selected_profile(profile);
        self.chat_composer_ui = ChatComposerUiState::default();
        self.request_chat_agent_check(false);
    }

    fn chat_recheck_agent(&mut self) {
        self.request_chat_agent_check(true);
    }

    fn chat_install_agent(&mut self) {
        self.request_chat_agent_install();
    }

    fn chat_select_thread(&mut self, thread_id: String) {
        let Some(project_dir) = self.edited_project_dir(BridgeActionErrorKind::Chat) else {
            return;
        };
        self.bridge.send_async(BridgeCommand::SelectChatThread {
            project_dir,
            thread_id,
        });
    }

    fn chat_start_new_thread(&mut self) {
        let Some(project_dir) = self.edited_project_dir(BridgeActionErrorKind::Chat) else {
            return;
        };
        let profile = self.chat.selected_profile();
        self.chat.set_preferred_thread_id(None);
        self.bridge.send_async(BridgeCommand::StartChatThread {
            project_dir,
            profile,
            thread_id: None,
            title: None,
        });
    }

    fn chat_toggle_step(&mut self, step_expand_key: String) {
        let _ = self.chat.toggle_step_expanded(&step_expand_key);
        // Once nothing new can arrive, the row just clicked matters more than the end of the turn.
        if !self.chat.is_turn_running() {
            self.chat_followed_turn = None;
        }
    }

    fn chat_submit_prompt(&mut self) {
        if self.chat.is_turn_running() || self.chat_submit_pending {
            return;
        }
        let Some(mirror) = self.active_mirror.as_ref() else {
            return;
        };
        let project_dir = mirror.project_dir().to_path_buf();
        let trimmed = self.chat_input.text.trim().to_string();
        if !self.chat.can_submit_prompt(&self.chat_input.text) {
            return;
        }
        let workspace_context = self.capture_workspace_context();
        let staged = self.chat.staged_attachments().to_vec();
        let attachments: Vec<ChatAttachmentInput> =
            staged.iter().map(chat_attachment_input).collect();
        self.chat_input = TextEdit::default();
        self.chat_composer_ui = ChatComposerUiState::default();
        self.chat_submit_pending = true;
        self.chat_pending_prompt = Some(trimmed.clone());
        self.chat_pending_attachments = staged;
        self.chat.set_chat_error(None);
        self.chat.clear_staged_attachments();
        self.dismiss_turn_compare();
        let existing_thread_id = self.chat.active_thread().map(|t| t.id.clone());
        let create_thread_id = if existing_thread_id.is_none() {
            self.chat.preferred_thread_id().map(ToOwned::to_owned)
        } else {
            None
        };
        let profile = self.chat.active_profile();
        self.bridge.send_async(BridgeCommand::SendChatPrompt {
            project_dir,
            existing_thread_id,
            create_thread_id,
            profile,
            prompt: trimmed,
            attachments,
            workspace_context: Some(Box::new(workspace_context)),
        });
    }

    fn chat_cancel_turn(&mut self) {
        let Some(thread_id) = self.chat.active_thread().map(|t| t.id.clone()) else {
            return;
        };
        if !self.chat.is_turn_running() {
            return;
        }
        let Some(project_dir) = self.edited_project_dir(BridgeActionErrorKind::Chat) else {
            return;
        };
        self.chat.set_cancel_requested(true);
        self.chat.clear_permissions(&thread_id, None);
        self.bridge.send_async(BridgeCommand::CancelChatTurn {
            project_dir,
            thread_id,
        });
    }

    fn chat_answer_permission(&mut self, option_index: usize) {
        let Some(prompt) = self.chat.current_permission() else {
            return;
        };
        let Some(option_id) = prompt
            .request
            .options
            .get(option_index)
            .map(|option| option.option_id.clone())
        else {
            return;
        };
        let thread_id = prompt.thread_id.clone();
        let request_id = prompt.request.request_id.clone();
        let Some(project_dir) = self.edited_project_dir(BridgeActionErrorKind::Chat) else {
            return;
        };
        self.chat.take_permission(&thread_id, &request_id);
        self.bridge.send_async(BridgeCommand::AnswerChatPermission {
            project_dir,
            thread_id,
            request_id,
            option_id: Some(option_id),
        });
    }

    fn chat_is_comparing_turn(&self, thread_id: &str, turn_id: &str) -> bool {
        self.turn_compare.is_comparing_turn(thread_id, turn_id)
    }

    fn chat_toggle_compare_turn(
        &mut self,
        thread_id: String,
        turn_id: String,
        link: TurnSnapshotLink,
    ) {
        if self.turn_compare.toggle_turn(thread_id, turn_id, link) {
            self.cancel_inpaint_mask_overlay();
            if let Some(video) = self.video_playback.as_mut()
                && video.is_playing()
            {
                video.pause();
                self.refresh_video_live_hud();
            }
            self.request_compare_frames_for_active_session();
        } else {
            self.dismiss_turn_compare();
        }
    }

    fn chat_undo_turn(&mut self, thread_id: String, turn_id: String) {
        if self.restore_in_flight {
            return;
        }
        let Some(mirror) = self.active_mirror.as_ref() else {
            let reason = self.catalog.lookup("time-travel-err-no-active-project");
            let mut args = FluentArgs::new();
            args.set("reason", reason);
            let msg = self.catalog.lookup_args("turn-receipt-undo-failed", &args);
            self.error_banner = Some(msg.clone());
            self.chat.set_chat_error(Some(msg));
            return;
        };
        let project_dir = mirror.project_dir().to_path_buf();
        self.force_sync_copy_doc_draft_from_input();
        let turn_link = self
            .chat
            .active_thread()
            .filter(|th| th.id == thread_id)
            .and_then(|th| th.turns.iter().find(|t| t.turn_id == turn_id))
            .and_then(|t| t.snapshot_link.clone())
            .filter(|l| l.validate().is_ok());
        let guard = check_turn_undo_guard(
            self.chat.is_turn_running() || self.chat_submit_pending,
            self.copy_doc_editor.has_unsaved_draft_in_current_project(),
            turn_link.is_some(),
        );
        if guard != TurnUndoGuard::Allowed {
            if guard == TurnUndoGuard::UnsavedCopyDocDrafts {
                self.show_blocking_copy_doc_draft();
            }
            if let Some(reason) = localize_turn_undo_guard(&self.catalog, guard) {
                let mut args = FluentArgs::new();
                args.set("reason", reason);
                let msg = self.catalog.lookup_args("turn-receipt-undo-failed", &args);
                self.error_banner = Some(msg.clone());
                self.chat.set_chat_error(Some(msg));
            }
            return;
        }
        let Some(link) = turn_link else {
            return;
        };
        if self.canvas_manipulation.is_dragging() {
            let _ = self.canvas_manipulation.cancel_drag();
            self.restore_committed_canvas_scene();
        }
        self.dismiss_turn_compare();
        self.error_banner = None;
        self.chat.set_chat_error(None);
        self.time_travel.set_error(None);
        self.time_travel.set_notice(None);
        self.restore_in_flight = true;
        self.bridge.send_async(BridgeCommand::UndoChatTurn {
            project_dir,
            thread_id,
            turn_id,
            pre_revision: link.pre_revision,
        });
    }
}

fn setup(s: &mut ShellState, waker: Waker) {
    // Wrap `rune::Waker` (`Arc<dyn Fn() + Send + Sync>`) into opaque closures; invoke as `waker()`.
    let bridge_waker = waker.clone();
    let cache_waker = waker.clone();
    let chat_preview_waker = waker.clone();
    let updater_waker = waker.clone();
    s.bridge.set_waker(Arc::new(move || bridge_waker()));
    s.cache_wakeup.set(Box::new(move || cache_waker()));
    s.chat_preview_wakeup
        .set(Box::new(move || chat_preview_waker()));
    s.video_wakeup.set(Box::new(move || waker()));

    if s.updater.is_none() {
        let quit_requester = s
            .updater_quit_requester
            .lock()
            .ok()
            .and_then(|slot| slot.clone());
        s.updater = start_updater_service(
            s.headless,
            s.updater_runtime_dir.clone(),
            s.updater_config_dir.clone(),
            quit_requester,
            Some(updater_waker),
        );
    }
}

fn updater_top_bar_key(s: &ShellState) -> Option<(u8, String, Option<i64>)> {
    let snap = s.updater.as_ref()?.snapshot();
    let pct = snap
        .progress
        .and_then(|p| p.fraction())
        .map(|f| (f * 100.0).round() as i64);
    match &snap.state {
        UpdaterView::Starting
        | UpdaterView::Disabled
        | UpdaterView::Idle
        | UpdaterView::Checking
        | UpdaterView::UpToDate => None,
        UpdaterView::Downloading(v) => Some((1, v.clone(), pct)),
        UpdaterView::Ready(v) => Some((2, v.clone(), None)),
        UpdaterView::DownloadRequired(v) => Some((3, v.clone(), None)),
        UpdaterView::Installed(v) => Some((4, v.clone(), None)),
        UpdaterView::Installing(v) => Some((5, v.clone(), pct)),
        UpdaterView::Error(r) => Some((6, r.clone(), None)),
    }
}

/// A turn whose newest entry the chat pane keeps in view.
#[derive(Debug, PartialEq)]
struct FollowedTurn {
    thread_id: String,
    turn_idx: usize,
    /// Whether the turn has reached its first step. Until then the pane stops at the top of the
    /// reply, so a long answer reads from its start.
    has_steps: bool,
}

impl FollowedTurn {
    /// The key `chat_view` gives the start of the turn's reply.
    fn reply_key(&self) -> String {
        format!("chat-turn-reply-{}", self.turn_idx)
    }
}

/// How far below the top of the chat pane the start of a long reply stops, in points.
const CHAT_REPLY_STOP_TOP: f32 = 14.0;

fn poll(s: &mut ShellState, t: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    let prev_updater_key = updater_top_bar_key(s);
    if let Some(updater) = s.updater.as_mut() {
        if updater.poll() {
            changed = true;
        }
        if let Some(err) = updater.take_apply_error() {
            s.error_banner = Some(err);
            changed = true;
        }
        if updater.take_handoff_quit() {
            tx.quit();
            return true;
        }
    }
    if updater_top_bar_key(s) != prev_updater_key {
        changed = true;
    }
    if s.pending_canvas_refresh {
        s.pending_canvas_refresh = false;
        s.refresh_active_canvas();
        s.sync_copy_doc_editor(false);
        if s.export_drawer.is_open()
            && let Some(mirror) = &s.active_mirror
        {
            s.export_drawer.sync_with_project(
                mirror.project(),
                s.layout.selection().selected_deliverable_id.as_deref(),
            );
        }
        changed = true;
    }
    if !s.pending_timeline_cache_jobs.is_empty()
        && !changed
        && !s
            .video_playback
            .as_ref()
            .is_some_and(VideoPlaybackController::has_deferred_open)
    {
        let jobs = std::mem::take(&mut s.pending_timeline_cache_jobs);
        s.timeline_cache_worker.submit_jobs(jobs);
    }
    if s.sync_palette_query() {
        changed = true;
    }
    if !s.glyph_warmup_done && t > 0.0 && s.view_rebuilds.count() >= 1 {
        // Release the Frame-0-only glyph warmup subtree on the first idle post-startup tick so
        // steady-state frames carry zero hidden warmup instances while keeping the glyph atlas hot.
        s.glyph_warmup_done = true;
        changed = true;
    }
    if s.sync_copy_doc_draft_from_input() {
        changed = true;
    }
    if s.drain_timeline_cache_results() {
        changed = true;
    }
    if s.drain_chat_preview_results() {
        changed = true;
    }
    let drained = s.drain_bridge_events(t, tx);
    let switch_is_held = drained.is_none();
    let mut events = drained.unwrap_or_default();
    if events.is_empty() && !switch_is_held && s.headless {
        if s.smart_media_panel.busy() {
            // Yield briefly (<= 3 ms, well under the 8.33 ms 120Hz budget) only while a background
            // media import/relink/consolidate request is in flight during scripted headless runs.
            std::thread::sleep(Duration::from_millis(3));
            events = s.drain_bridge_events(t, tx).unwrap_or_default();
        } else if s.export_starts_pending > 0
            || s.export_drawer.has_active_jobs()
            || s.transcript_panel.is_cut_pending()
            || s.transcript_undo_pending
        {
            // Yield briefly (<= 2 ms, well under the 8.33 ms 120Hz budget) while an async daemon
            // job or transcript cut/undo is in flight so WS updates land during scripted headless runs.
            std::thread::sleep(Duration::from_millis(2));
            events = s.drain_bridge_events(t, tx).unwrap_or_default();
        }
    }
    if !events.is_empty() {
        for ev in events {
            s.apply_bridge_event(ev);
        }
        changed = true;
    }
    if s.follow_running_chat_turn() {
        if let Some(turn) = s.chat_followed_turn.as_ref() {
            if turn.has_steps {
                tx.scroll_to_bottom_instant("slot-chat-content");
            } else {
                // Not the bottom: a long reply may have arrived already, and scrolling past its
                // start would switch the viewport's stop there off. A short one lands at the end.
                tx.scroll_key_to(turn.reply_key(), CHAT_REPLY_STOP_TOP);
            }
        }
        changed = true;
    }
    s.tick_video_playback(t);
    if changed {
        return true;
    }
    // Zero-rebuild 120Hz steady state: only Live<T> / LiveText values changed, skip view() and layout.
    tx.live_only();
    false
}

/// Flat segmented button used by the top bar's layout and locale switchers: the selected segment
/// is a raised block with amber text, the rest are bare labels.
fn top_bar_segment(t: DirectionCTheme, label: String, is_selected: bool, font: TextStyle) -> El {
    el().role("button")
        .label(label.clone())
        .focusable(true)
        .focus_selected(is_selected)
        .h(26.0)
        .px(9.0)
        .fill(if is_selected {
            t.bg_surface_raised
        } else {
            t.bg_surface
        })
        .hover_fill(t.bg_surface_hover)
        .center()
        .motion(motion::SNAPPY)
        .child(text(label).font(font).color(if is_selected {
            t.accent_amber
        } else {
            t.text_secondary
        }))
}

fn view_mode_toggle(s: &ShellState) -> El {
    let t = s.theme;
    let active_mode = s.layout.mode();
    let group_label = s.catalog.lookup("layout-mode-switcher-label");

    let make_mode_btn = |mode: WorkspaceMode, key: &'static str| {
        let is_active = active_mode == mode;
        let label = s.catalog.lookup(mode.label_key());
        let tooltip = s.catalog.lookup(mode.tooltip_key());
        top_bar_segment(
            t,
            label,
            is_active,
            DirectionCTheme::sans(12.0, if is_active { 600.0 } else { 500.0 }),
        )
        .key(key)
        .help(tooltip)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            s.set_workspace_mode(mode);
            tx.instant();
        })
    };

    row()
        .key("workspace-mode-toggle")
        .label(group_label)
        .items_center()
        .child(make_mode_btn(
            WorkspaceMode::ChatFirst,
            "mode-btn-chat-first",
        ))
        .child(make_mode_btn(
            WorkspaceMode::EditorFirst,
            "mode-btn-editor-first",
        ))
}

fn view_top_bar(s: &ShellState) -> El {
    let t = s.theme;
    let brand_name = s.catalog.lookup("app-brand-name");
    let active_title = s
        .active_mirror
        .as_ref()
        .map(|m| m.project().title.clone())
        .unwrap_or_else(|| s.catalog.lookup("switcher-no-project"));

    let switcher_trigger = row()
        .key("projects-switcher-trigger")
        .role("button")
        .label(active_title.clone())
        .focusable(true)
        .focus_selected(s.switcher_expanded)
        .h(26.0)
        .px(9.0)
        .fill(if s.switcher_expanded {
            t.bg_surface_raised
        } else {
            t.bg_surface
        })
        .hover_fill(t.bg_surface_hover)
        .items_center()
        .gap(6.0)
        .motion(motion::SNAPPY)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            s.switcher_expanded = !s.switcher_expanded;
            tx.instant();
        })
        .child(
            text(active_title)
                .max_w(220.0)
                .truncate()
                .font(DirectionCTheme::sans(12.5, 500.0))
                .color(t.text_primary),
        )
        .child(
            icon(s.kit.glyph.triangle_down, 12.0)
                .color(t.text_muted)
                .icon_rotation(if s.switcher_expanded {
                    std::f32::consts::PI
                } else {
                    0.0
                })
                .a11y_hidden(),
        );

    let mut left_group = row()
        .key("top-bar-left")
        .items_center()
        .gap(10.0)
        .child(
            text(brand_name)
                .font(DirectionCTheme::sans(14.0, 700.0))
                .color(t.text_primary),
        )
        .child(switcher_trigger);

    if let Some(mirror) = &s.active_mirror {
        let history_label = s.catalog.lookup("history-open-button");
        // The revision beside "History" ticks with every change, undo and restore, so the
        // button doubles as confirmation that an edit was recorded.
        let mut rev_args = FluentArgs::new();
        rev_args.set("rev", mirror.revision() as i64);
        let rev_label = s.catalog.lookup_args("shell-revision-badge", &rev_args);
        let mut tt_args = FluentArgs::new();
        tt_args.set("shortcut", format_shortcut_display("Mod+Shift+H"));
        let history_tooltip = s
            .catalog
            .lookup_args("time-travel-trigger-tooltip", &tt_args);
        left_group = left_group.child(
            el().key("active-revision-badge")
                .role("button")
                .label(history_label.clone())
                .help(history_tooltip)
                .focusable(true)
                .h(26.0)
                .px(9.0)
                .fill(t.bg_surface)
                .hover_fill(t.bg_surface_hover)
                .center()
                .motion(motion::SNAPPY)
                .on_press(|s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.open_time_travel_drawer(false, Some(tx));
                })
                .child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(
                            text(history_label)
                                .font(DirectionCTheme::sans(12.0, 500.0))
                                .color(t.text_secondary),
                        )
                        .child(
                            text(rev_label)
                                .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                                .color(t.text_muted),
                        ),
                ),
        );
    }

    let resolved_locale = s.catalog.resolved_locale().to_string();
    let locale_label = s.catalog.lookup("locale-selector-label");
    let mut locale_row = row()
        .key("locale-switcher")
        .label(locale_label)
        .items_center();

    for tag in s.catalog.available_locales() {
        let is_selected = tag == resolved_locale;
        let tag_for_click = tag.clone();
        locale_row = locale_row.child(
            top_bar_segment(
                t,
                tag.to_uppercase(),
                is_selected,
                DirectionCTheme::mono_tabular(11.0, 600.0),
            )
            .key(format!("locale-btn-{tag}"))
            .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                s.set_locale(&tag_for_click);
                tx.instant();
            }),
        );
    }

    // A healthy daemon shows nothing: there is nothing for the user to do about it. The status
    // stays in the accessibility tree, and only a daemon that is still starting or has gone
    // away earns visible text, because only then is there something to act on.
    let status_chip = match &s.status {
        DaemonStatus::Connected { .. } => {
            let status_text = s.catalog.lookup("status-connected");
            el().key("daemon-status-chip")
                .label(status_text)
                .size(0.0, 0.0)
        }
        DaemonStatus::Connecting => {
            let status_text = s.catalog.lookup("status-connecting");
            el().key("daemon-status-chip")
                .label(status_text.clone())
                .child(
                    text(status_text)
                        .font(DirectionCTheme::sans(11.5, 500.0))
                        .color(t.text_secondary),
                )
        }
        DaemonStatus::Disconnected(_) => {
            let status_text = s.catalog.lookup("status-disconnected");
            el().key("daemon-status-chip")
                .label(status_text.clone())
                .child(
                    text(status_text)
                        .font(DirectionCTheme::sans(11.5, 600.0))
                        .color(t.status_error),
                )
        }
    };

    let has_deliverables = s
        .active_mirror
        .as_ref()
        .is_some_and(|m| !m.project().deliverables.is_empty());
    let export_btn = view_export_trigger_button(
        &s.catalog,
        s.theme,
        s.export_drawer.is_open(),
        has_deliverables,
        |s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.toggle_export_drawer();
        },
    );

    let mut right_group = row()
        .key("top-bar-right")
        .items_center()
        .gap(12.0);
    if let Some(updater_chip) = view_updater_chip(s) {
        right_group = right_group.child(updater_chip);
    }
    if let Some(media_jobs_chip) = view_media_jobs_top_indicator(s) {
        right_group = right_group.child(media_jobs_chip);
    }
    let right_group = right_group
        .child(status_chip)
        .child(view_mode_toggle(s))
        .child(locale_row)
        .child(export_btn);

    row()
        .key("top-chrome-bar")
        .w_full()
        .h(TOP_BAR_H)
        .px(12.0)
        .fill(t.bg_surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .items_center()
        .justify_between()
        .child(left_group)
        .child(right_group)
}

fn view_updater_chip(s: &ShellState) -> Option<El> {
    let updater = s.updater.as_ref()?;
    let snap = updater.snapshot();
    let t = s.theme;

    match &snap.state {
        UpdaterView::Starting
        | UpdaterView::Disabled
        | UpdaterView::Idle
        | UpdaterView::Checking
        | UpdaterView::UpToDate => None,
        UpdaterView::Downloading(version) => {
            let label = if let Some(frac) = snap.progress.and_then(|p| p.fraction()) {
                let pct = (frac * 100.0).round() as i64;
                let mut args = FluentArgs::new();
                args.set("version", version.clone());
                args.set("percent", pct);
                s.catalog.lookup_args("updater-downloading-progress", &args)
            } else {
                let mut args = FluentArgs::new();
                args.set("version", version.clone());
                s.catalog.lookup_args("updater-downloading-label", &args)
            };
            Some(
                el().key("updater-status-chip")
                    .label(label.clone())
                    .h(26.0)
                    .px(6.0)
                    .center()
                    .child(
                        text(label)
                            .font(DirectionCTheme::sans(11.5, 500.0))
                            .color(t.text_secondary),
                    ),
            )
        }
        UpdaterView::Ready(version) => {
            let mut args = FluentArgs::new();
            args.set("version", version.clone());
            let label = s.catalog.lookup_args("updater-ready-button", &args);
            let tooltip = s.catalog.lookup_args("updater-ready-tooltip", &args);
            Some(
                el().key("updater-action-button")
                    .role("button")
                    .label(label.clone())
                    .help(tooltip)
                    .focusable(true)
                    .h(26.0)
                    .px(10.0)
                    .fill(t.bg_surface_raised)
                    .hover_fill(t.bg_surface_hover)
                    .center()
                    .motion(motion::SNAPPY)
                    .on_press(|s: &mut ShellState, tx: &mut Tx| {
                        if let Some(updater) = s.updater.as_mut() {
                            let _ = updater.install();
                        }
                        tx.instant();
                    })
                    .child(
                        text(label)
                            .font(DirectionCTheme::sans(11.5, 600.0))
                            .color(t.text_primary),
                    ),
            )
        }
        UpdaterView::DownloadRequired(version) => {
            let mut args = FluentArgs::new();
            args.set("version", version.clone());
            let label = s
                .catalog
                .lookup_args("updater-download-required-button", &args);
            let tooltip = s
                .catalog
                .lookup_args("updater-download-required-tooltip", &args);
            Some(
                el().key("updater-action-button")
                    .role("button")
                    .label(label.clone())
                    .help(tooltip)
                    .focusable(true)
                    .h(26.0)
                    .px(10.0)
                    .fill(t.bg_surface_raised)
                    .hover_fill(t.bg_surface_hover)
                    .center()
                    .motion(motion::SNAPPY)
                    .on_press(|s: &mut ShellState, tx: &mut Tx| {
                        if let Some(updater) = s.updater.as_mut() {
                            let _ = updater.install();
                        }
                        tx.instant();
                    })
                    .child(
                        text(label)
                            .font(DirectionCTheme::sans(11.5, 600.0))
                            .color(t.text_primary),
                    ),
            )
        }
        UpdaterView::Installed(version) => {
            let mut args = FluentArgs::new();
            args.set("version", version.clone());
            let label = s.catalog.lookup_args("updater-installed-label", &args);
            Some(
                el().key("updater-action-button")
                    .role("button")
                    .label(label.clone())
                    .focusable(true)
                    .h(26.0)
                    .px(10.0)
                    .fill(t.bg_surface_raised)
                    .hover_fill(t.bg_surface_hover)
                    .center()
                    .motion(motion::SNAPPY)
                    .on_press(|_s: &mut ShellState, tx: &mut Tx| {
                        tx.relaunch();
                    })
                    .child(
                        text(label)
                            .font(DirectionCTheme::sans(11.5, 600.0))
                            .color(t.text_primary),
                    ),
            )
        }
        UpdaterView::Installing(_) => {
            let label = s.catalog.lookup("updater-installing-label");
            Some(
                el().key("updater-status-chip")
                    .label(label.clone())
                    .h(26.0)
                    .px(6.0)
                    .center()
                    .child(
                        text(label)
                            .font(DirectionCTheme::sans(11.5, 500.0))
                            .color(t.text_secondary),
                    ),
            )
        }
        UpdaterView::Error(reason) => {
            let label = s.catalog.lookup("updater-error-button");
            let mut args = FluentArgs::new();
            args.set("reason", reason.clone());
            let tooltip = s.catalog.lookup_args("updater-error-tooltip", &args);
            Some(
                el().key("updater-error-button")
                    .role("button")
                    .label(label.clone())
                    .help(tooltip)
                    .focusable(true)
                    .h(26.0)
                    .px(9.0)
                    .fill(t.bg_surface_raised)
                    .hover_fill(t.bg_surface_hover)
                    .center()
                    .motion(motion::SNAPPY)
                    .on_press(|s: &mut ShellState, tx: &mut Tx| {
                        if let Some(updater) = s.updater.as_mut() {
                            let _ = updater.check();
                        }
                        tx.instant();
                    })
                    .child(
                        text(label)
                            .font(DirectionCTheme::sans(11.5, 500.0))
                            .color(t.status_error),
                    ),
            )
        }
    }
}

fn view_projects_switcher(s: &ShellState) -> El {
    let t = s.theme;
    let new_project_label = s.catalog.lookup("switcher-new-project");
    let new_project_placeholder = s.catalog.lookup("switcher-new-project-placeholder");
    let open_folder_label = s.catalog.lookup("switcher-open-folder");
    let open_folder_placeholder = s.catalog.lookup("switcher-open-folder-placeholder");
    let recent_heading = s.catalog.lookup("switcher-recent-heading");
    let recent_empty = s.catalog.lookup("switcher-recent-empty");

    let new_name_field = row()
        .key("new-project-input-box")
        .grow(1.0)
        .min_w(0.0)
        .h(28.0)
        .px(8.0)
        .fill(t.bg_input)
        .items_center()
        .child(
            text_input(&s.new_project_input, DirectionCTheme::sans(12.0, 400.0))
                .key("new-project-name-input")
                .label(new_project_placeholder.clone())
                .single_line()
                .w_full()
                .min_w(0.0)
                .color(t.text_primary)
                .placeholder(new_project_placeholder, t.text_muted)
                .on_edit(|s: &mut ShellState| &mut s.new_project_input)
                .chain_on_submit(|s: &mut ShellState, _tx| {
                    s.trigger_new_default_project();
                }),
        );

    let has_project = s.active_mirror.is_some();
    let btn_new = el()
        .key("btn-new-project")
        .role("button")
        .label(new_project_label.clone())
        .focusable(true)
        .h(28.0)
        .px(10.0)
        // Creating a project is the primary action only while there is no project; once one is
        // open the amber belongs to whatever the project needs next (Export).
        .fill(if has_project {
            t.bg_surface_raised
        } else {
            t.accent_amber
        })
        .hover_fill(if has_project {
            t.bg_surface_hover
        } else {
            t.accent_amber_hover
        })
        .center()
        .motion(motion::SNAPPY)
        .on_press(|s: &mut ShellState| {
            s.trigger_new_default_project();
        })
        .child(
            text(new_project_label)
                .font(DirectionCTheme::sans(12.0, 600.0))
                .color(if has_project {
                    t.text_primary
                } else {
                    t.accent_amber_ink
                }),
        );

    let new_project_card = col()
        .key("new-project-card")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(new_name_field.w_full())
        .child(btn_new.w_full());

    let open_path_field = row()
        .key("open-folder-input-box")
        .w_full()
        .min_w(0.0)
        .h(28.0)
        .px(8.0)
        .fill(t.bg_input)
        .items_center()
        .child(
            text_input(
                &s.open_folder_input,
                DirectionCTheme::mono_tabular(11.0, 400.0),
            )
            .key("open-folder-path-input")
            .label(open_folder_placeholder.clone())
            .single_line()
            .w_full()
            .min_w(0.0)
            .color(t.text_primary)
            .placeholder(open_folder_placeholder, t.text_muted)
            .on_edit(|s: &mut ShellState| &mut s.open_folder_input)
            .chain_on_submit(|s: &mut ShellState, _tx| {
                s.trigger_open_folder();
            }),
        );

    let btn_open = el()
        .key("btn-open-folder")
        .role("button")
        .label(open_folder_label.clone())
        .focusable(true)
        .w_full()
        .h(28.0)
        .px(10.0)
        .fill(t.bg_surface_raised)
        .hover_fill(t.bg_surface_hover)
        .center()
        .motion(motion::SNAPPY)
        .on_press(|s: &mut ShellState| {
            s.trigger_open_folder();
        })
        .child(
            text(open_folder_label)
                .truncate()
                .font(DirectionCTheme::sans(12.0, 500.0))
                .color(t.text_primary),
        );

    let open_folder_card = col()
        .key("open-folder-card")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(open_path_field)
        .child(btn_open);

    let active_dir = s
        .active_mirror
        .as_ref()
        .map(|m| m.project_dir().to_string_lossy().into_owned());

    let mut recent_list = col()
        .key("recent-projects-list")
        .w_full()
        .min_w(0.0)
        .child(
            text(recent_heading)
                .px(12.0)
                .pb(4.0)
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.text_muted),
        );

    if s.recent_projects.is_empty() {
        recent_list = recent_list.child(
            text(recent_empty)
                .key("recent-projects-empty")
                .w_full()
                .min_w(0.0)
                .px(12.0)
                .truncate()
                .font(DirectionCTheme::sans(11.5, 400.0))
                .color(t.text_muted),
        );
    } else {
        for (idx, entry) in s.recent_projects.iter().take(6).enumerate() {
            let is_active = active_dir.as_deref() == Some(entry.path.as_str());
            let entry_path = PathBuf::from(&entry.path);
            let title_text = entry.title.clone();
            let path_display = display_recent_path(&entry.path, s.headless);

            let row_btn = col()
                .key(format!("recent-project-{idx}"))
                .role("button")
                .label(title_text.clone())
                .focusable(true)
                .focus_selected(is_active)
                .w_full()
                .min_w(0.0)
                .px(12.0)
                .py(5.0)
                .fill(if is_active {
                    t.bg_surface_raised
                } else {
                    t.bg_surface
                })
                .hover_fill(t.bg_surface_hover)
                .gap(1.0)
                .motion(motion::SNAPPY)
                .on_press(move |s: &mut ShellState| {
                    s.trigger_switch_project(entry_path.clone());
                })
                .child(
                    text(title_text)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(
                            12.0,
                            if is_active { 600.0 } else { 500.0 },
                        ))
                        .color(t.text_primary),
                )
                .child(
                    text(path_display)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(10.0, 400.0))
                        .color(t.text_muted),
                );

            recent_list = recent_list.child(row_btn);
        }
    }

    col()
        .key("projects-switcher-panel")
        .w_full()
        .min_w(0.0)
        .pt(10.0)
        .pb(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .gap(10.0)
        .child(
            col()
                .key("switcher-actions")
                .w_full()
                .min_w(0.0)
                .px(12.0)
                .gap(10.0)
                .child(new_project_card)
                .child(open_folder_card),
        )
        .child(recent_list)
}

fn view_resource_sections(s: &ShellState, overlays: &mut Vec<El>) -> El {
    let t = s.theme;
    let active_section = s.layout.selection().active_resource_section;
    let deliv_count = s
        .active_mirror
        .as_ref()
        .map(|m| m.project().deliverables.len());

    let mut sections = col().key("slot-resources-sections").w_full().min_w(0.0);

    for section in ResourceSection::ALL {
        let is_selected = active_section == section;
        let label = s.catalog.lookup(section.label_key());

        let mut row_el = row()
            .key(section.element_key())
            .role("button")
            .label(label.clone())
            .focusable(true)
            .focus_selected(is_selected)
            .w_full()
            .min_w(0.0)
            .h(30.0)
            .px(12.0)
            .fill(if is_selected {
                t.bg_surface_raised
            } else {
                t.bg_surface
            })
            .hover_fill(t.bg_surface_hover)
            .items_center()
            .justify_between()
            .gap(6.0)
            .motion(motion::SNAPPY)
            .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                s.layout.selection_mut().active_resource_section = section;
                tx.instant();
            })
            .child(
                text(label)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::sans(
                        12.5,
                        if is_selected { 600.0 } else { 500.0 },
                    ))
                    .color(if is_selected {
                        t.text_primary
                    } else {
                        t.text_secondary
                    }),
            );

        if section == ResourceSection::Deliverables
            && let Some(count) = deliv_count.filter(|&n| n > 0)
        {
            row_el = row_el.child(
                text(format!("{count}"))
                    .font(DirectionCTheme::mono_tabular(10.5, 500.0))
                    .color(t.text_muted),
            );
        }

        if section == ResourceSection::Media
            && let Some(missing_count) = s
                .active_mirror
                .as_ref()
                .map(|m| m.missing_media().len())
                .filter(|&n| n > 0)
        {
            let mut pill_args = FluentArgs::new();
            pill_args.set("count", missing_count as i64);
            let pill_text = s.catalog.lookup_args("media-missing-pill-badge", &pill_args);
            row_el = row_el.child(
                text(pill_text)
                    .key("resource-slot-media-missing-pill")
                    .font(DirectionCTheme::mono_tabular(10.0, 700.0))
                    .color(t.status_error),
            );
        }

        sections = sections.child(row_el);

        let panel = if !is_selected {
            None
        } else {
            match section {
                ResourceSection::Deliverables => s
                    .active_mirror
                    .is_some()
                    .then(|| view_deliverables_sidebar_panel(s, overlays)),
                ResourceSection::Layers => Some(view_layers_sidebar_panel(s, overlays)),
                ResourceSection::Media => s
                    .active_mirror
                    .is_some()
                    .then(|| view_smart_media_sidebar_panel(s, overlays)),
                ResourceSection::BrandPresets => {
                    let active_comp_id = s.active_composition_id();
                    let vm = BrandPresetsViewModel {
                        catalog: &s.catalog,
                        theme: s.theme,
                        plugins_catalog: s.plugins_catalog.as_ref(),
                        active_project: s.active_mirror.as_ref().map(ReadOnlyMirror::project),
                        active_composition_id: active_comp_id.as_deref(),
                    };
                    Some(view_brand_presets_panel_with_overlays(
                        &vm,
                        &s.kit,
                        overlays,
                        |s: &mut ShellState, kit_id| s.trigger_apply_brand_kit(kit_id),
                        |s: &mut ShellState, comp_id, preset_id| {
                            s.trigger_apply_platform_preset(comp_id, preset_id);
                        },
                        |s: &mut ShellState| s.trigger_reload_plugins(),
                    ))
                }
                ResourceSection::Skills => Some(view_skills_sidebar_panel(s, overlays)),
            }
        };
        if let Some(panel) = panel {
            sections = sections.child(
                col()
                    .key(format!("{}-body", section.element_key()))
                    .w_full()
                    .min_w(0.0)
                    .px(12.0)
                    .pt(8.0)
                    .pb(12.0)
                    .child(panel),
            );
        }
    }

    sections
}

fn view_resources_pane(s: &ShellState, width: f32, overlays: &mut Vec<El>) -> El {
    let t = s.theme;
    let title = s
        .catalog
        .lookup(PaneSlot::Resources.title_key(s.layout.mode()));

    let mut scroll_body = col()
        .key("pane-resources-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default());

    if s.switcher_expanded {
        let mut switcher_hasher = std::collections::hash_map::DefaultHasher::new();
        use std::hash::{Hash, Hasher};
        for entry in &s.recent_projects {
            entry.path.hash(&mut switcher_hasher);
            entry.title.hash(&mut switcher_hasher);
        }
        let switcher_key = (
            switcher_hasher.finish(),
            s.active_mirror.as_ref().map(|m| m.project_dir()),
            &s.new_project_input,
            &s.open_folder_input,
            s.catalog.resolved_locale(),
            width.to_bits(),
        );
        scroll_body = scroll_body.child(rune::memo(
            "projects-switcher-panel",
            switcher_key,
            || view_projects_switcher(s),
        ));
    }
    scroll_body = scroll_body.child(view_resource_sections(s, overlays));

    col()
        .key(PaneSlot::Resources.element_key())
        .label(title)
        .w(width)
        .h_full()
        .fill(t.bg_surface)
        .clip_x()
        .child(scroll_body)
}

fn view_chat_pane(
    s: &ShellState,
    fixed_width: Option<f32>,
    overlays: &mut Vec<El>,
    text_metrics: &StaticTextMeasurements,
) -> El {
    let t = s.theme;
    let mode = s.layout.mode();
    let pane_label = s.catalog.lookup(PaneSlot::Chat.title_key(mode));
    let active_tab = s.layout.selection().active_chat_tab;

    let locale = s.catalog.resolved_locale();
    let has_pending_permission = s.chat.has_pending_permissions();
    let tabs = rune::memo(
        "chat-pane-tabs",
        (active_tab, locale, has_pending_permission),
        || {
            let mut tabs = row().key("chat-pane-tabs").min_w(0.0).items_center();

            for tab in ChatPaneTab::ALL {
                let is_selected = active_tab == tab;
                let has_attention =
                    has_pending_permission && tab == ChatPaneTab::Chat && !is_selected;
                let tab_label = s.catalog.lookup(tab.label_key());
                tabs = tabs.child(
                    el().key(tab.element_key())
                        .role("button")
                        .label(tab_label.clone())
                        .focusable(true)
                        .focus_selected(is_selected)
                        .h(36.0)
                        .px(12.0)
                        .fill(t.bg_canvas)
                        .hover_fill(t.bg_surface_raised)
                        // A filled child paints over its parent's border, so each tab draws its own
                        // share of the header hairline; the selected tab thickens it to amber.
                        .border_sides(
                            [0.0, 0.0, if is_selected { 2.0 } else { 1.0 }, 0.0],
                            if is_selected {
                                t.accent_amber
                            } else {
                                t.border_subtle
                            },
                        )
                        .center()
                        .motion(Spring::NONE)
                        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                            tx.instant();
                            s.layout.selection_mut().active_chat_tab = tab;
                        })
                        .child(
                            text(tab_label)
                                .truncate()
                                .font(DirectionCTheme::sans(
                                    12.0,
                                    if is_selected || has_attention {
                                        600.0
                                    } else {
                                        500.0
                                    },
                                ))
                                .color(if is_selected {
                                    t.text_primary
                                } else if has_attention {
                                    t.accent_amber
                                } else {
                                    t.text_secondary
                                }),
                        ),
                );
            }
            tabs
        },
    );

    let show_acp_chat = s.active_mirror.is_some() && active_tab == ChatPaneTab::Chat;
    let show_transcript = s.active_mirror.is_some() && active_tab == ChatPaneTab::Transcript;

    // The tab row is the pane's header. Its right edge names the Deliverable the pane is working
    // on, and reports sync only while the mirror is behind.
    let mut header_status = row()
        .key("pane-chat-header-top")
        .min_w(0.0)
        .shrink()
        .px(12.0)
        .items_center()
        .gap(10.0);
    if s.active_mirror.is_some() && !s.ws_live {
        header_status = header_status.child(
            text(s.catalog.lookup("stage-ws-syncing"))
                .key("active-ws-badge")
                .font(DirectionCTheme::sans(11.0, 500.0))
                .color(t.text_muted),
        );
    }
    // The four tabs need about 300pt. A pane too narrow to also fit a readable name beside them
    // moves the badge to its own line under the tabs instead of clipping it.
    let chat_pane_w = fixed_width.unwrap_or_else(|| {
        let widths = s.layout.resolved_widths();
        match s.layout.mode() {
            WorkspaceMode::ChatFirst => widths.center,
            WorkspaceMode::EditorFirst => widths.right,
        }
    });
    let badge = view_active_deliverable_badge(s, "chat-active-deliverable-badge");
    let badge_fits_beside_tabs = chat_pane_w >= 440.0;
    let mut badge_below_tabs = None;
    if let Some(badge) = badge {
        if badge_fits_beside_tabs {
            header_status = header_status.child(badge);
        } else {
            badge_below_tabs = Some(badge);
        }
    }

    let header = row()
        .key("pane-chat-header")
        .w_full()
        .min_w(0.0)
        .h(36.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .items_center()
        .justify_between()
        .child(tabs)
        .child(header_status);
    let badge_row = badge_below_tabs.map(|badge| {
        row()
            .key("pane-chat-header-deliverable")
            .w_full()
            .min_w(0.0)
            .h(28.0)
            .px(12.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
            .items_center()
            .child(badge)
    });

    let followed_turn = s.chat_followed_turn.as_ref().filter(|_| show_acp_chat);
    let scrolled_by_hand = Rc::clone(&s.chat_scrolled_by_hand);
    let mut content = col()
        .key("slot-chat-content")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: followed_turn.is_some(),
        })
        .on_scroll_offset(move |pos: ScrollPos| {
            if matches!(pos.source, ScrollSource::Direct | ScrollSource::Momentum) {
                scrolled_by_hand.set(pos.offset[1] < pos.max[1] - 1.0);
            }
        })
        .px(16.0)
        .py(14.0)
        .gap(14.0);
    if show_acp_chat {
        // Previews arriving above someone who scrolled away leave what they are reading in place.
        content = content.scroll_anchor();
    }
    if let Some(turn) = followed_turn.filter(|turn| !turn.has_steps) {
        content = content.stick_bottom_stop_at(turn.reply_key(), CHAT_REPLY_STOP_TOP);
    }

    if let Some(err_msg) = &s.error_banner {
        let dismiss_label = s.catalog.lookup("error-banner-dismiss");
        content = content.child(
            row()
                .key("shell-error-banner")
                .w_full()
                .min_w(0.0)
                .pl(12.0)
                .fill(t.status_error_soft)
                .items_center()
                .gap(8.0)
                .child(crate::kit::zonda_selectable(
                    text(err_msg.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .py(8.0)
                        .wrap()
                        .font(DirectionCTheme::sans(12.0, 500.0))
                        .color(t.text_primary),
                    &s.kit,
                ))
                .child(
                    el().key("shell-error-banner-dismiss")
                        .role("button")
                        .label(dismiss_label.clone())
                        .focusable(true)
                        .h(28.0)
                        .px(10.0)
                        .hover_fill(t.status_error)
                        .center()
                        .on_press(|s: &mut ShellState, tx: &mut Tx| {
                            tx.instant();
                            s.error_banner = None;
                        })
                        .child(
                            text(dismiss_label)
                                .font(DirectionCTheme::sans(11.5, 500.0))
                                .color(t.text_secondary),
                        ),
                ),
        );
    }

    if show_acp_chat {
        let widths = s.layout.resolved_widths();
        let chat_memo_key = (
            s.chat.revision(),
            s.chat_preview_cache.revision(),
            s.turn_compare
                .active()
                .map(|c| (c.thread_id.as_str(), c.turn_id.as_str())),
            s.catalog.active_locale(),
            s.active_mirror.as_ref().map(|m| m.project_dir()),
            s.layout.mode(),
            s.layout.viewport_width().to_bits(),
            widths.left.to_bits(),
            widths.right.to_bits(),
        );
        content = content.child(rune::memo("slot-chat-acp-body", chat_memo_key, || {
            view_acp_chat_body(s)
        }));
    } else if show_transcript {
        content = content.child(view_transcript_panel(s, None, overlays));
    } else if let Some(mirror) = &s.active_mirror {
        if active_tab == ChatPaneTab::CopyDoc {
            content = content.child(view_copy_doc_editor_pane(s, mirror, overlays));
        } else {
            content = content.child(view_inspector_pane(s, mirror, text_metrics));
        }
    } else {
        // Without an open Project this is the only place left to reach unsaved Copy Doc text.
        content = content.children(view_recoverable_drafts(s));
        content = content.child(
            col()
                .key("stage-empty-card")
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(s.catalog.lookup("stage-empty-title"))
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(15.0, 600.0))
                        .color(t.text_primary),
                )
                .child(
                    text(s.catalog.lookup("stage-empty-subtitle"))
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(12.5, 400.0).lh(18.0))
                        .color(t.text_secondary),
                ),
        );
    }

    let mut pane = col()
        .key(PaneSlot::Chat.element_key())
        .label(pane_label)
        .h_full()
        .fill(t.bg_canvas)
        .clip_x()
        .child(header);
    if let Some(badge_row) = badge_row {
        pane = pane.child(badge_row);
    }
    if s.active_mirror.is_some()
        && let Some(perm_banner) = view_global_permission_banner(s, show_acp_chat, |s| {
            s.layout.selection_mut().active_chat_tab = ChatPaneTab::Chat;
        })
    {
        pane = pane.child(perm_banner);
    }
    pane = pane.child(content);
    if show_acp_chat {
        pane = pane.child(view_acp_chat_composer(s, overlays));
    }

    pane = match fixed_width {
        Some(w) => pane.w(w),
        None => pane.grow(1.0).min_w(0.0),
    };
    pane
}

fn view_static_gpu_viewport(
    s: &ShellState,
    active: &ActiveStaticCanvas,
    overlays: &mut Vec<El>,
    text_metrics: &StaticTextMeasurements,
) -> El {
    let t = s.theme;
    let aria_label = s.catalog.lookup("viewport-gpu-aria-label");
    // A static composition is always evaluated at t = 0; say so to assistive tech instead of
    // spending a visible badge on it.
    let static_help = s.catalog.lookup("viewport-static-badge");

    let mut dim_args = FluentArgs::new();
    dim_args.set("width", i64::from(active.scene.canvas_width));
    dim_args.set("height", i64::from(active.scene.canvas_height));
    let dims_label = s
        .catalog
        .lookup_args("viewport-dimensions-badge", &dim_args);

    let mut pos_args = FluentArgs::new();
    pos_args.set("index", active.page_index.saturating_add(1) as i64);
    pos_args.set("total", active.page_count as i64);
    let page_pos_label = s.catalog.lookup_args("viewport-page-position", &pos_args);

    let preset = s.active_safe_zone_preset();
    let safe_zone_btn = view_safe_zone_toggle_button_with_overlays(
        t,
        &s.catalog,
        s.safe_zones_enabled,
        |s: &mut ShellState, tx: &mut Tx| {
            s.toggle_safe_zones();
            tx.instant();
        },
        &s.kit,
        overlays,
        false,
    );

    let mut bar_left = row()
        .key("canvas-viewport-bar-left")
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(10.0);
    if let Some(badge) = view_active_deliverable_badge(s, "canvas-active-deliverable-badge") {
        bar_left = bar_left.child(badge);
    }
    // The Composition is named only when its name adds to the Deliverable's.
    let deliverable_name = s.active_deliverable_item().map(|item| item.name);
    if deliverable_name.as_deref() != Some(active.composition_name.as_str()) {
        bar_left = bar_left.child(
            text(active.composition_name.clone())
                .key("canvas-active-composition-name")
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.5, 400.0))
                .color(t.text_muted),
        );
    }

    let mut bar_right = row()
        .key("canvas-viewport-bar-right")
        .items_center()
        .gap(10.0);

    if s.is_canvas_zoomed_or_panned() {
        let pct = (s.canvas_zoom * 100.0).round() as i64;
        let reset_label = s.catalog.lookup("viewport-zoom-reset");
        let reset_tip = s
            .catalog
            .lookup("viewport-zoom-reset-tooltip")
            .replace("Mod+0", &format_shortcut_display("Mod+0"));
        bar_right = bar_right
            .child(
                text(format!("{pct}%"))
                    .key("canvas-zoom-readout")
                    .font(DirectionCTheme::mono_tabular(10.5, 500.0))
                    .color(t.text_secondary),
            )
            .child(
                el().key("canvas-zoom-reset-btn")
                    .role("button")
                    .label(reset_label.clone())
                    .help(reset_tip)
                    .focusable(true)
                    .h(24.0)
                    .px(6.0)
                    .hover_fill(t.bg_surface_hover)
                    .center()
                    .motion(Spring::NONE)
                    .on_press(|s: &mut ShellState, tx: &mut Tx| {
                        tx.instant();
                        s.reset_canvas_viewport();
                    })
                    .child(
                        text(reset_label)
                            .font(DirectionCTheme::sans(11.0, 500.0))
                            .color(t.text_secondary),
                    ),
            );
    }

    bar_right = bar_right
        .child(
            text(page_pos_label)
                .key("canvas-page-position-pill")
                .font(DirectionCTheme::mono_tabular(10.5, 500.0))
                .color(t.text_secondary),
        )
        .child(
            text(dims_label)
                .key("canvas-dimensions-pill")
                .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                .color(t.text_muted),
        )
        .child(safe_zone_btn);

    let info_bar = row()
        .key("canvas-viewport-bar")
        .w_full()
        .min_w(0.0)
        .h(36.0)
        .px(12.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .items_center()
        .justify_between()
        .gap(10.0)
        .child(bar_left)
        .child(bar_right);

    // Place `El::effect(CANVAS_VIEWPORT_SLOT)` inside `.clip_rounded(0.0)` with 12pt inset
    // padding so Rune exercises its isolated layer path (`origin`, `size`, `format`, `scissor`,
    // `srgb_blend`) while keeping the aspect-fitted artwork completely unobstructed.
    let mut viewport_layer = col().w_full().grow(1.0).min_w(0.0).min_h(116.0).child(
        effect(CANVAS_VIEWPORT_SLOT)
            .key("canvas-gpu-viewport")
            .label(aria_label)
            .help(static_help)
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(116.0)
            .on_layout_tx(|s: &mut ShellState, rect: [f32; 4], tx: &mut Tx| {
                let has_visible_text_layer = s.active_static_page().is_some_and(|(_, _, page)| {
                    page.layers.iter().any(|layer| {
                        layer.visible && matches!(layer.content, zonda_doc::LayerKind::Text { .. })
                    })
                });
                if s.set_static_viewport_rect(rect)
                    && (s.canvas_manipulation.selected_layer_id().is_some()
                        || has_visible_text_layer
                        || s.turn_compare.is_active())
                {
                    tx.instant();
                } else {
                    tx.live_only();
                }
            })
            .on_drag(|s: &mut ShellState, d: &mut Drag, tx: &mut Tx| {
                s.handle_canvas_viewport_drag(d);
                tx.instant();
            }),
    );

    let mut overflow_badges: Vec<(String, String)> = Vec::new();
    if !s.turn_compare.is_active()
        && let Some((_, _, page)) = s.active_static_page()
        && let Some(vp) = s.static_viewport_transform()
    {
        let selected_id = s.canvas_manipulation.selected_layer_id();
        let override_pair = selected_id.and_then(|id| {
            s.effective_selected_layer_transform(id)
                .map(|tr| (id, tr))
        });
        let text_overlays = compute_text_safe_margin_overlays_from_measurements(
            page,
            selected_id,
            override_pair,
            &vp,
            text_metrics,
        );
        for text_ov in text_overlays {
            let [fx, fy, fw, fh] = text_ov.frame_slot_local;
            let is_warning = text_ov.status == TextSafeMarginStatus::OverflowWarning;
            let frame_label = if is_warning {
                s.catalog.lookup("canvas-text-overflow-warning-label")
            } else {
                s.catalog.lookup("canvas-text-safe-margin-label")
            };
            let border_color = if is_warning {
                t.status_error
            } else {
                t.status_ok
            };
            viewport_layer = viewport_layer.child(
                el().key(text_safe_margin_frame_key(&text_ov.layer_id))
                    .label(frame_label)
                    .absolute(fx, fy)
                    .size(fw.max(2.0), fh.max(2.0))
                    .border(if is_warning { 2.0 } else { 1.0 }, border_color)
                    .rotate(text_ov.rotation_deg.to_radians())
                    .motion(Spring::NONE),
            );

            if is_warning {
                let mut badge_args = FluentArgs::new();
                badge_args.set("dx", text_ov.overflow_x_px.ceil() as i64);
                badge_args.set("dy", text_ov.overflow_y_px.ceil() as i64);
                let badge_text = s
                    .catalog
                    .lookup_args("canvas-text-overflow-badge", &badge_args);
                overflow_badges.push((text_overflow_badge_key(&text_ov.layer_id), badge_text));
            }
        }
    }

    if !s.turn_compare.is_active()
        && s.inpaint_mask.is_active()
        && let Some((proj, active_canvas, page)) = s.active_static_page()
        && let Some(vp) = s.static_viewport_transform()
    {
        viewport_layer = append_inpaint_mask_overlay_children(
            viewport_layer,
            s,
            proj,
            &active_canvas.composition_id,
            &page.id,
            &vp,
        );
    } else if !s.turn_compare.is_active()
        && let Some(sel_id) = s.canvas_manipulation.selected_layer_id()
        && let Some((proj, _, page)) = s.active_static_page()
        && let Some(vp) = s.static_viewport_transform()
        && let Some(overlay) = compute_selected_layer_overlay_with_size(
            proj,
            page,
            sel_id,
            s.effective_selected_layer_transform(sel_id),
            &vp,
            text_metrics.get(sel_id).map(|m| m.natural_size),
        )
    {
        let [bx, by, bw, bh] = overlay.oriented_rect_slot_local;
        let bounds_label = s.catalog.lookup("canvas-selection-bounds-label");
        viewport_layer = viewport_layer.child(
            el().key(SELECTION_BOUNDS_KEY)
                .label(bounds_label)
                .absolute(bx, by)
                .size(bw.max(2.0), bh.max(2.0))
                .border(1.5, t.accent_amber)
                .rotate(overlay.transform.rotation_deg.to_radians())
                .motion(Spring::NONE),
        );

        let half_handle = SELECTION_HANDLE_SIZE * 0.5;
        for (handle, [hx, hy]) in overlay.handle_centers_slot_local {
            let handle_label = s.catalog.lookup(handle.label_key());
            let cursor = match handle {
                ScaleHandle::TopLeft | ScaleHandle::BottomRight => Cursor::ResizeNwse,
                ScaleHandle::TopRight | ScaleHandle::BottomLeft => Cursor::ResizeNesw,
            };
            viewport_layer = viewport_layer.child(
                el().key(handle.element_key())
                    .label(handle_label)
                    .cursor(cursor)
                    .absolute(hx - half_handle, hy - half_handle)
                    .size(SELECTION_HANDLE_SIZE, SELECTION_HANDLE_SIZE)
                    .fill(t.text_primary)
                    .hover_fill(t.accent_amber)
                    .border(1.5, t.accent_amber)
                    .on_drag(move |s: &mut ShellState, d: &mut Drag, tx: &mut Tx| {
                        s.handle_canvas_scale_handle_drag(handle, d);
                        tx.instant();
                    }),
            );
        }

        let mut readout_args = FluentArgs::new();
        readout_args.set("name", overlay.layer_name);
        readout_args.set("x", format!("{:.0}", overlay.transform.x.round()));
        readout_args.set("y", format!("{:.0}", overlay.transform.y.round()));
        readout_args.set(
            "scaleX",
            format!("{:.0}", (overlay.transform.scale_x * 100.0).round()),
        );
        readout_args.set(
            "scaleY",
            format!("{:.0}", (overlay.transform.scale_y * 100.0).round()),
        );
        let readout_text = s
            .catalog
            .lookup_args("canvas-selection-readout", &readout_args);
        let max_readout_w = (vp.slot_rect[2] - 28.0).max(120.0);
        viewport_layer = viewport_layer.child(
            el().key(SELECTION_READOUT_KEY)
                .absolute(6.0, 6.0)
                .px(8.0)
                .py(3.0)
                .fill(t.bg_surface_raised)
                .child(
                    text(readout_text)
                        .max_w(max_readout_w)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(10.0, 600.0))
                        .color(t.text_primary),
                ),
        );
    }

    if s.turn_compare.is_active() {
        viewport_layer = viewport_layer.child(view_turn_compare_overlay(
            s,
            s.static_viewport_transform(),
        ));
    }

    let mut gpu_stage = col()
        .key("slot-canvas-viewport-surface")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(140.0)
        .px(12.0)
        .py(12.0)
        .clip_rounded(0.0)
        .child(viewport_layer);

    if s.safe_zones_enabled {
        // The legend captions the guide lines from the stage's top margin, above the picture.
        gpu_stage = gpu_stage.child(
            el().key("canvas-safe-zone-overlay")
                .absolute(12.0, 0.0)
                .child(view_safe_zone_indicator(t, &s.catalog, preset)),
        );
    }

    let mut viewport_root = col()
        .key("slot-canvas-viewport")
        .w_full()
        .grow(1.0)
        .min_h(180.0)
        .fill(t.bg_canvas)
        .child(info_bar);
    if s.turn_compare.is_active() {
        viewport_root = viewport_root.child(view_turn_compare_bar(s));
    }
    viewport_root = viewport_root.child(gpu_stage);

    if !overflow_badges.is_empty() {
        // Overflow captions sit in a plain-text line under the preview, never over the picture.
        let mut overflow_row = row()
            .key("canvas-text-overflow-strip")
            .w_full()
            .min_w(0.0)
            .h(22.0)
            .px(14.0)
            .items_center()
            .gap(12.0)
            .clip_x();
        for (badge_key, badge_text) in overflow_badges {
            overflow_row = overflow_row.child(
                text(badge_text)
                    .key(badge_key)
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::sans(11.0, 400.0))
                    .color(t.status_error),
            );
        }
        viewport_root = viewport_root.child(overflow_row);
    }

    viewport_root
}

/// Docked Before/After comparison bar placed above the preview surface (never floating over the
/// artwork), separated by a subtle bottom hairline and exposing mode state, revision span,
/// loading/error feedback, a quick Before/After toggle, and Exit Compare.
fn view_turn_compare_bar(s: &ShellState) -> El {
    let t = s.theme;
    let kit = &s.kit;
    let Some(session) = s.turn_compare.active() else {
        return el().size(0.0, 0.0);
    };

    let mode_label = s.catalog.lookup(session.mode.label_key());
    let mut rev_args = FluentArgs::new();
    rev_args.set("from", session.snapshot_link.pre_revision.to_string());
    rev_args.set("to", session.snapshot_link.post_revision.to_string());
    let rev_label = s.catalog.lookup_args("turn-receipt-rev", &rev_args);
    let toggle_label = s.catalog.lookup("viewport-compare-toggle-btn");
    let toggle_tip = s.catalog.lookup("viewport-compare-toggle-tooltip");
    let exit_label = s.catalog.lookup("viewport-compare-exit-btn");

    let toggle_btn = crate::kit::zonda_button_secondary(toggle_label, kit)
        .help(toggle_tip)
        .control_size(rune_kit_core::ControlSize::Small)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            let _ = s.turn_compare.toggle_before_after();
        })
        .build(kit)
        .key(VIEWPORT_COMPARE_TOGGLE_BTN_KEY);

    let exit_btn = crate::kit::zonda_button_quiet(exit_label, kit)
        .control_size(rune_kit_core::ControlSize::Small)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.dismiss_turn_compare();
        })
        .build(kit)
        .key(VIEWPORT_COMPARE_EXIT_BTN_KEY);

    let mut left = row()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(
            text(mode_label)
                .key(VIEWPORT_COMPARE_MODE_LABEL_KEY)
                .shrink_by(0.0)
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.accent_amber),
        )
        .child(
            text(rev_label)
                .shrink_by(0.0)
                .font(DirectionCTheme::mono_tabular(11.0, 500.0))
                .color(t.text_secondary),
        );

    if let Some(err) = session.error.as_deref() {
        left = left.child(
            text(err.to_string())
                .max_w(220.0)
                .truncate()
                .font(DirectionCTheme::sans(11.0, 500.0))
                .color(t.status_error),
        );
    } else if session.loading {
        let loading = s.catalog.lookup("viewport-compare-loading");
        left = left.child(
            text(loading)
                .max_w(180.0)
                .truncate()
                .font(DirectionCTheme::sans(11.0, 400.0))
                .color(t.text_muted),
        );
    }

    let right = row()
        .items_center()
        .gap(6.0)
        .child(toggle_btn)
        .child(exit_btn);

    row()
        .key(VIEWPORT_COMPARE_BAR_KEY)
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(8.0)
        .px(12.0)
        .py(4.0)
        .fill(t.bg_surface)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .child(left)
        .child(right)
}

fn should_render_compare_split_divider(
    s: &ShellState,
    vp_opt: Option<CanvasViewportTransform>,
) -> bool {
    let Some(session) = s.turn_compare.active() else {
        return false;
    };
    if session.mode != CompareViewMode::SplitWipe {
        return false;
    }
    let Some(vp) = vp_opt else {
        return false;
    };
    let layout = compute_compare_overlay_layout(&vp, session.mode, session.split_position);
    layout.canvas_rect[3] > 0.5 && s.resolved_turn_compare_pixels().is_some()
}

/// Non-destructive Before/After visual comparison overlay layered directly over the live GPU
/// viewport, strictly clipped to `slot_rect` and aligned with canvas zoom/pan.
fn view_turn_compare_overlay(s: &ShellState, vp_opt: Option<CanvasViewportTransform>) -> El {
    let t = s.theme;
    let Some(session) = s.turn_compare.active() else {
        return el().size(0.0, 0.0);
    };

    let mut overlay = el()
        .key(VIEWPORT_COMPARE_OVERLAY_KEY)
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .clip_rounded(0.0);

    let needs_after_snapshot = s.turn_compare_needs_after_snapshot(&session.snapshot_link);

    let maybe_layout = vp_opt.map(|vp| {
        (
            vp.slot_rect,
            compute_compare_overlay_layout(&vp, session.mode, session.split_position),
        )
    });

    if let Some((slot_rect, layout)) = maybe_layout
        && let Some((before_pixels, after_pixels)) = s.resolved_turn_compare_pixels()
    {
        let local_cx = layout.canvas_rect[0] - slot_rect[0];
        let local_cy = layout.canvas_rect[1] - slot_rect[1];
        let cw = layout.canvas_rect[2];
        let ch = layout.canvas_rect[3];
        let local_bx = layout.before_clip_rect[0] - slot_rect[0];
        let local_by = layout.before_clip_rect[1] - slot_rect[1];
        let bw = layout.before_clip_rect[2];
        let bh = layout.before_clip_rect[3];
        let local_ax = layout.after_clip_rect[0] - slot_rect[0];
        let local_ay = layout.after_clip_rect[1] - slot_rect[1];
        let aw = layout.after_clip_rect[2];
        let ah = layout.after_clip_rect[3];

        if bw > 0.5 && cw > 0.5 && ch > 0.5 {
            overlay = overlay.child(
                el().key("viewport-compare-before-clip")
                    .absolute(local_bx, local_by)
                    .size(bw, bh)
                    .clip_rounded(0.0)
                    .child(
                        el().key("viewport-compare-before-image")
                            .absolute(local_cx - local_bx, local_cy - local_by)
                            .size(cw, ch)
                            .pixels_fit(before_pixels, SurfaceFit::Fill),
                    ),
            );
        }

        if needs_after_snapshot
            && aw > 0.5
            && cw > 0.5
            && ch > 0.5
            && let Some(pixels) = after_pixels
        {
            overlay = overlay.child(
                el().key("viewport-compare-after-clip")
                    .absolute(local_ax, local_ay)
                    .size(aw, ah)
                    .clip_rounded(0.0)
                    .child(
                        el().key("viewport-compare-after-image")
                            .absolute(local_cx - local_ax, local_cy - local_ay)
                            .size(cw, ch)
                            .pixels_fit(pixels, SurfaceFit::Fill),
                    ),
            );
        }

        if should_render_compare_split_divider(s, vp_opt) {
            let local_div_x = layout.divider_x - slot_rect[0];
            let divider_line = el().w(2.0).h_full().fill(t.accent_amber);
            overlay = overlay.child(
                el().key(VIEWPORT_COMPARE_DIVIDER_KEY)
                    .role("separator")
                    .label(s.catalog.lookup("viewport-compare-split"))
                    .cursor(Cursor::ResizeColumn)
                    .absolute(local_div_x - 8.0, local_cy)
                    .size(16.0, ch)
                    .center()
                    .on_drag(|s: &mut ShellState, d: &mut Drag, tx: &mut Tx| {
                        tx.instant();
                        s.handle_compare_divider_drag(d);
                    })
                    .child(divider_line),
            );
        }
    }

    overlay
}

fn view_slide_strip(s: &ShellState, active: &ActiveStaticCanvas, pages: &[Page]) -> El {
    let t = s.theme;
    let heading = s.catalog.lookup("slide-strip-heading");
    let mut count_args = FluentArgs::new();
    count_args.set("count", pages.len() as i64);
    let count_label = s.catalog.lookup_args("slide-strip-page-count", &count_args);

    let move_left_label = s.catalog.lookup("slide-strip-move-left");
    let move_left_tip = s.catalog.lookup("slide-strip-move-left-tooltip");
    let move_right_label = s.catalog.lookup("slide-strip-move-right");
    let move_right_tip = s.catalog.lookup("slide-strip-move-right-tooltip");
    let add_page_label = s.catalog.lookup("slide-strip-add-page");
    let add_page_tip = s.catalog.lookup("slide-strip-add-page-tooltip");

    let can_move_left = active.page_index > 0;
    let can_move_right = active.page_index.saturating_add(1) < pages.len();

    let btn_move_left = el()
        .key("btn-slide-move-left")
        .role("button")
        .label(move_left_label)
        .help(move_left_tip)
        .focusable(can_move_left)
        .size(26.0, 24.0)
        .fill(if can_move_left {
            t.bg_surface_raised
        } else {
            t.bg_surface
        })
        .hover_fill(if can_move_left {
            t.bg_surface_hover
        } else {
            t.bg_surface
        })
        .center()
        .motion(motion::SNAPPY)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            if can_move_left {
                s.trigger_reorder_active_page(-1);
                tx.instant();
            }
        })
        .child(
            text("<")
                .font(DirectionCTheme::mono_tabular(11.0, 700.0))
                .color(if can_move_left {
                    t.text_primary
                } else {
                    t.text_muted
                })
                .a11y_hidden(),
        );

    let btn_move_right = el()
        .key("btn-slide-move-right")
        .role("button")
        .label(move_right_label)
        .help(move_right_tip)
        .focusable(can_move_right)
        .size(26.0, 24.0)
        .fill(if can_move_right {
            t.bg_surface_raised
        } else {
            t.bg_surface
        })
        .hover_fill(if can_move_right {
            t.bg_surface_hover
        } else {
            t.bg_surface
        })
        .center()
        .motion(motion::SNAPPY)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            if can_move_right {
                s.trigger_reorder_active_page(1);
                tx.instant();
            }
        })
        .child(
            text(">")
                .font(DirectionCTheme::mono_tabular(11.0, 700.0))
                .color(if can_move_right {
                    t.text_primary
                } else {
                    t.text_muted
                })
                .a11y_hidden(),
        );

    let btn_add_page = el()
        .key("btn-slide-add-page")
        .role("button")
        .label(add_page_label.clone())
        .help(add_page_tip)
        .focusable(true)
        .h(24.0)
        .px(9.0)
        .fill(t.bg_surface_raised)
        .hover_fill(t.bg_surface_hover)
        .center()
        .motion(motion::SNAPPY)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            s.trigger_add_page();
            tx.instant();
        })
        .child(
            text(add_page_label)
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.text_primary),
        );

    let strip_header = row()
        .key("slide-strip-header")
        .w_full()
        .min_w(0.0)
        .h(26.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .key("slide-strip-header-left")
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(7.0)
                .child(
                    text(count_label)
                        .key("slide-strip-page-count")
                        .truncate()
                        .font(DirectionCTheme::sans(11.5, 500.0))
                        .color(t.text_secondary),
                ),
        )
        .child(
            row()
                .key("slide-strip-actions")
                .items_center()
                .gap(2.0)
                .child(btn_move_left)
                .child(btn_move_right)
                .child(btn_add_page),
        );

    let mut cards_row = row()
        .key("slide-strip-cards")
        .w_full()
        .min_w(0.0)
        .h(54.0)
        .scroll_x()
        .items_center()
        .gap(2.0);

    for (idx, page) in pages.iter().enumerate() {
        let is_selected = page.id == active.page_id;
        let page_id = page.id.clone();
        let display_index = format!("{:02}", idx.saturating_add(1));

        let mut tip_args = FluentArgs::new();
        tip_args.set("index", idx.saturating_add(1) as i64);
        tip_args.set("name", page.name.clone());
        tip_args.set("width", i64::from(page.width));
        tip_args.set("height", i64::from(page.height));
        let card_tip = s.catalog.lookup_args("slide-strip-card-tooltip", &tip_args);

        let card_top = row()
            .key(format!("slide-card-top-{}", page.id))
            .w_full()
            .min_w(0.0)
            .items_center()
            .justify_between()
            .gap(6.0)
            .child(
                el().key(format!("slide-card-swatch-{}", page.id))
                    .size(24.0, 15.0)
                    .fill(doc_color_to_rune(page.background))
                    .border(1.0, t.border_strong)
                    .a11y_hidden(),
            )
            .child(
                text(display_index)
                    .font(DirectionCTheme::mono_tabular(10.0, 700.0))
                    .color(if is_selected {
                        t.accent_amber
                    } else {
                        t.text_muted
                    }),
            );

        let card = col()
            .key(format!("slide-card-{}", page.id))
            .role("button")
            .label(page.name.clone())
            .help(card_tip)
            .focusable(true)
            .focus_selected(is_selected)
            .w(116.0)
            .h(48.0)
            .px(8.0)
            .py(6.0)
            .fill(if is_selected {
                t.bg_surface_raised
            } else {
                t.bg_surface
            })
            .hover_fill(t.bg_surface_hover)
            // Cards share the strip's fill, so each draws the hairline that parts it from the last.
            .border_sides([0.0, 0.0, 0.0, 1.0], t.border_subtle)
            .gap(5.0)
            .motion(motion::SNAPPY)
            .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                s.select_slide_page(page_id.clone());
                tx.instant();
            })
            .child(card_top)
            .child(
                text(page.name.clone())
                    .w_full()
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::sans(
                        11.0,
                        if is_selected { 600.0 } else { 500.0 },
                    ))
                    .color(if is_selected {
                        t.text_primary
                    } else {
                        t.text_secondary
                    }),
            );

        cards_row = cards_row.child(card);
    }

    col()
        .key("slot-slide-strip")
        .label(heading)
        .w_full()
        .min_w(0.0)
        .h(SLIDE_STRIP_H)
        .px(14.0)
        .py(8.0)
        .fill(t.bg_surface)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
        .gap(6.0)
        .child(strip_header)
        .child(cards_row)
}

fn view_video_gpu_viewport(
    s: &ShellState,
    video: &VideoPlaybackController,
    overlays: &mut Vec<El>,
) -> El {
    let t = s.theme;
    let meta = video.meta();
    let playing = video.is_playing();
    let aria_label = s.catalog.lookup("viewport-video-aria-label");

    let mut fps_args = FluentArgs::new();
    fps_args.set("fps", format_frame_rate(meta.frame_rate));
    let telemetry_initial = s
        .catalog
        .lookup_args("video-hud-telemetry-badge", &fps_args);

    let mut dim_args = FluentArgs::new();
    dim_args.set("width", i64::from(meta.canvas_width));
    dim_args.set("height", i64::from(meta.canvas_height));
    let dims_label = s
        .catalog
        .lookup_args("viewport-dimensions-badge", &dim_args);

    let status_initial = s.catalog.lookup(if playing {
        "transport-status-playing"
    } else {
        "transport-status-paused"
    });
    let mut frame_args = FluentArgs::new();
    frame_args.set("frame", format!("{:04}", video.current_frame_index()));
    let frame_initial = s.catalog.lookup_args("video-hud-frame-badge", &frame_args);
    let preset = s.active_safe_zone_preset();
    let safe_zone_btn = view_safe_zone_toggle_button_with_overlays(
        t,
        &s.catalog,
        s.safe_zones_enabled,
        |s: &mut ShellState, tx: &mut Tx| {
            s.toggle_safe_zones();
            tx.instant();
        },
        &s.kit,
        overlays,
        false,
    );

    let mut bar_left = row()
        .key("video-viewport-bar-left")
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(10.0);
    if let Some(badge) = view_active_deliverable_badge(s, "canvas-active-deliverable-badge") {
        bar_left = bar_left.child(badge);
    }
    // The Composition is named only when its name adds to the Deliverable's.
    let deliverable_name = s.active_deliverable_item().map(|item| item.name);
    if deliverable_name.as_deref() != Some(meta.composition_name.as_str()) {
        bar_left = bar_left.child(
            text(meta.composition_name.clone())
                .key("video-active-composition-name")
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.5, 400.0))
                .color(t.text_muted),
        );
    }

    let info_bar = row()
        .key("video-viewport-bar")
        .w_full()
        .min_w(0.0)
        .h(36.0)
        .px(12.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .items_center()
        .justify_between()
        .gap(10.0)
        .child(bar_left)
        .child(
            row()
                .key("video-viewport-bar-right")
                .items_center()
                .gap(10.0)
                .child(
                    text(dims_label)
                        .key("video-dimensions-pill")
                        .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                        .color(t.text_muted),
                )
                .child(safe_zone_btn),
        );

    // Playback readouts sit in one line under the picture, never on top of it.
    let hud_row = row()
        .key("video-hud-overlay")
        .w_full()
        .min_w(0.0)
        .h(22.0)
        .px(14.0)
        .items_center()
        .gap(10.0)
        .child(
            text(status_initial)
                .key("video-hud-status")
                .w(96.0)
                .truncate()
                .font(DirectionCTheme::mono_tabular(10.0, 600.0))
                .color(t.text_secondary)
                .live_text(&s.live_transport_status),
        )
        .child(
            text(frame_initial)
                .key("video-hud-frame-badge")
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::mono_tabular(10.0, 400.0))
                .color(t.text_muted)
                .live_text(&s.live_frame_badge),
        )
        .child(
            text(telemetry_initial)
                .key("video-hud-telemetry")
                .w(100.0)
                .truncate()
                .font(DirectionCTheme::mono_tabular(10.0, 400.0))
                .color(t.text_muted)
                .live_text(&s.live_video_telemetry),
        );

    // `.clip_rounded(0.0)` keeps Rune on its isolated layer path for the custom wgpu planar
    // YUV420P video pass.
    let mut video_layer = col().w_full().grow(1.0).min_w(0.0).min_h(100.0).child(
        effect(CANVAS_VIEWPORT_SLOT)
            .key("canvas-gpu-viewport")
            .label(aria_label)
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(100.0)
            .on_layout_tx(|s: &mut ShellState, rect: [f32; 4], tx: &mut Tx| {
                if s.set_video_viewport_rect(rect) && s.turn_compare.is_active() {
                    tx.instant();
                } else {
                    tx.live_only();
                }
            }),
    );
    if s.turn_compare.is_active() {
        video_layer = video_layer.child(view_turn_compare_overlay(
            s,
            s.video_viewport_transform(),
        ));
    }
    let mut gpu_stage = col()
        .key("slot-canvas-viewport-surface")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(120.0)
        .px(12.0)
        .py(12.0)
        .clip_rounded(0.0)
        .child(video_layer);
    if s.safe_zones_enabled {
        // The legend captions the guide lines from the stage's top margin, above the picture.
        gpu_stage = gpu_stage.child(
            el().key("video-hud-safe-zone-row")
                .absolute(12.0, 0.0)
                .child(view_safe_zone_indicator(t, &s.catalog, preset)),
        );
    }

    let mut viewport_col = col()
        .key("slot-canvas-viewport")
        .w_full()
        .grow(1.0)
        .min_h(160.0)
        .fill(t.bg_canvas)
        .child(info_bar);
    if s.turn_compare.is_active() {
        viewport_col = viewport_col.child(view_turn_compare_bar(s));
    }
    viewport_col.child(gpu_stage).child(hud_row)
}

/// Lane color and its clip tint. Amber is reserved for the playhead and the selected clip, so
/// video (whose clips already show their own frames) stays neutral.
fn timeline_lane_accent(t: DirectionCTheme, kind: TimelineLaneKind) -> (Color, Color) {
    match kind {
        TimelineLaneKind::Video => (t.border_strong, t.bg_surface_raised),
        TimelineLaneKind::Overlay => (t.status_ok, t.status_ok_soft),
        TimelineLaneKind::Audio => (t.accent_rose, t.accent_rose_soft),
        TimelineLaneKind::Captions => (t.accent_blush, t.accent_blush_soft),
    }
}

fn view_video_transport_dock(
    s: &ShellState,
    video: &VideoPlaybackController,
    pane_width: f32,
) -> El {
    let t = s.theme;
    let playing = video.is_playing();
    let dock_label = s.catalog.lookup("video-transport-heading");
    let play_pause_label = s.catalog.lookup(if playing {
        "transport-pause"
    } else {
        "transport-play"
    });
    let play_pause_tip = s.catalog.lookup(if playing {
        "transport-pause-tooltip"
    } else {
        "transport-play-tooltip"
    });
    let reset_label = s.catalog.lookup("transport-reset");
    let reset_tip = s.catalog.lookup("transport-reset-tooltip");
    let track_label = s.catalog.lookup("video-playhead-track-label");
    let scrub_tip = s.catalog.lookup("timeline-scrub-tooltip");

    let tc_initial = format_timecode(video.playhead());
    let dur_label = format_timecode(video.duration());
    let rail_w = (pane_width - 28.0 - TIMELINE_LABEL_W - TIMELINE_LANE_GAP).max(120.0);

    let comp_id = video.meta().composition_id.as_str();
    let snapshot = s
        .active_mirror
        .as_ref()
        .and_then(|m| build_timeline_snapshot(m.project(), comp_id));
    let active_sel = s.active_mirror.as_ref().and_then(|m| {
        resolve_selected_clip(m.project(), comp_id, s.selected_timeline_clip.as_ref())
    });
    let avail = s
        .active_mirror
        .as_ref()
        .map(|m| {
            compute_edit_availability(m.project(), comp_id, active_sel.as_ref(), video.playhead())
        })
        .unwrap_or_default();

    let btn_play_pause = el()
        .key("btn-transport-play-pause")
        .role("button")
        .label(play_pause_label.clone())
        .help(play_pause_tip)
        .focusable(true)
        .focus_selected(playing)
        .h(26.0)
        .px(12.0)
        // Secondary on purpose: Export is the screen's one amber action, and the label already
        // says which way the toggle goes.
        .fill(t.bg_surface_raised)
        .hover_fill(t.bg_surface_hover)
        .center()
        .motion(Spring::NONE)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            s.toggle_video_playback();
            tx.instant();
        })
        .child(
            text(play_pause_label)
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.text_primary),
        );

    let btn_reset = el()
        .key("btn-transport-reset")
        .role("button")
        .label(reset_label.clone())
        .help(reset_tip)
        .focusable(true)
        .h(26.0)
        .px(9.0)
        .fill(t.bg_surface_raised)
        .hover_fill(t.bg_surface_hover)
        .center()
        .motion(Spring::NONE)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            s.reset_video_playback();
            tx.instant();
        })
        .child(
            text(reset_label)
                .font(DirectionCTheme::sans(10.5, 500.0))
                .color(t.text_primary),
        );

    let controls_row = row()
        .key("video-transport-controls")
        .w_full()
        .min_w(0.0)
        .h(26.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .key("video-transport-buttons")
                .items_center()
                .gap(2.0)
                .child(btn_play_pause)
                .child(btn_reset),
        )
        .child(
            row()
                .key("video-transport-clock")
                .items_center()
                .gap(5.0)
                .child(
                    text(tc_initial)
                        .key("video-hud-timecode")
                        .w(88.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(11.0, 600.0))
                        .color(t.text_primary)
                        .live_text(&s.live_timecode),
                )
                .child(
                    text("/")
                        .font(DirectionCTheme::mono_tabular(9.5, 500.0))
                        .color(t.text_muted)
                        .a11y_hidden(),
                )
                .child(
                    text(dur_label)
                        .key("video-transport-duration")
                        .w(80.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                        .color(t.text_muted),
                ),
        );

    let make_edit_btn = |key: &'static str,
                         label_key: &'static str,
                         tip_key: &'static str,
                         highlighted: bool,
                         danger: bool,
                         on_click: fn(&mut ShellState)| {
        let label = s.catalog.lookup(label_key);
        let tip = s.catalog.lookup(tip_key);
        // Available edits are raised blocks; unavailable ones recede to bare muted labels.
        let fill_col = if highlighted {
            t.bg_surface_raised
        } else {
            t.bg_surface
        };
        let text_col = if danger && highlighted {
            t.status_error
        } else if highlighted {
            t.text_primary
        } else {
            t.text_muted
        };

        el().key(key)
            .role("button")
            .label(label.clone())
            .help(tip)
            .focusable(true)
            .grow(1.0)
            .min_w(0.0)
            .h(24.0)
            .px(5.0)
            .fill(fill_col)
            .hover_fill(t.bg_surface_hover)
            .center()
            .motion(Spring::NONE)
            .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                on_click(s);
                tx.instant();
            })
            .child(
                text(label)
                    .truncate()
                    .font(DirectionCTheme::sans(10.0, 600.0))
                    .color(text_col),
            )
    };

    let mut edit_actions_row = row()
        .key("timeline-edit-actions")
        .w_full()
        .min_w(0.0)
        .h(24.0)
        .items_center()
        .gap(2.0)
        .child(make_edit_btn(
            "btn-timeline-split",
            "timeline-action-split",
            "timeline-action-split-tooltip",
            avail.can_split || active_sel.is_some(),
            false,
            ShellState::trigger_timeline_split,
        ))
        .child(make_edit_btn(
            "btn-timeline-trim-in",
            "timeline-action-trim-in",
            "timeline-action-trim-in-tooltip",
            avail.can_trim_in,
            false,
            ShellState::trigger_timeline_trim_in,
        ))
        .child(make_edit_btn(
            "btn-timeline-trim-out",
            "timeline-action-trim-out",
            "timeline-action-trim-out-tooltip",
            avail.can_trim_out,
            false,
            ShellState::trigger_timeline_trim_out,
        ))
        .child(make_edit_btn(
            "btn-timeline-move-left",
            "timeline-action-move-left",
            "timeline-action-move-left-tooltip",
            avail.can_move_left,
            false,
            |s: &mut ShellState| s.trigger_timeline_move(-1),
        ))
        .child(make_edit_btn(
            "btn-timeline-move-right",
            "timeline-action-move-right",
            "timeline-action-move-right-tooltip",
            avail.can_move_right,
            false,
            |s: &mut ShellState| s.trigger_timeline_move(1),
        ))
        .child(make_edit_btn(
            "btn-timeline-ripple-delete",
            "timeline-action-ripple-delete",
            "timeline-action-ripple-delete-tooltip",
            avail.can_ripple_delete,
            true,
            ShellState::trigger_timeline_ripple_delete,
        ));
    if s.has_configured_video_gen_trigger() {
        edit_actions_row = edit_actions_row.child(make_edit_btn(
            "btn-timeline-generate-video",
            "video-gen-trigger-button",
            "video-gen-trigger-button",
            true,
            false,
            ShellState::open_video_gen_drawer,
        ));
    }

    let playhead_track = el()
        .key("video-playhead-track")
        .label(track_label)
        .help(scrub_tip)
        .cursor(Cursor::ResizeColumn)
        .grow(1.0)
        .min_w(0.0)
        .h(20.0)
        .clip_rounded(0.0)
        .fill(t.bg_input)
        .on_layout_tx(|s: &mut ShellState, rect: [f32; 4], tx: &mut Tx| {
            s.set_playhead_track_width(rect[2]);
            tx.live_only();
        })
        .on_drag(|s: &mut ShellState, d: &mut Drag, tx: &mut Tx| {
            let width = if d.w.is_finite() && d.w > 0.0 {
                d.w
            } else {
                s.playhead_track_width
            };
            let frac = if width > 0.0 && d.x.is_finite() {
                (d.x / width).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let settle = matches!(d.phase, Phase::Up);
            s.scrub_video_playhead(frac, settle);
            if settle && s.turn_compare.is_active() {
                tx.instant();
            } else {
                // Zero view() rebuilds on 120Hz pointer-move scrubbing: update Live<T> & LiveText only.
                tx.live_only();
            }
        })
        .child(
            el().key("video-playhead-fill")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .origin(0.0, 0.5)
                .fill(t.accent_amber_soft)
                .live_w_frac(&s.live_playhead_progress)
                .a11y_hidden(),
        )
        .child(
            el().key("video-playhead-needle")
                .absolute(0.0, 0.0)
                .size(PLAYHEAD_NEEDLE_W, 20.0)
                .fill(t.accent_amber)
                .live_offset(&s.live_playhead_offset)
                .a11y_hidden(),
        );

    let ruler_row = row()
        .key("timeline-ruler-row")
        .w_full()
        .min_w(0.0)
        .h(20.0)
        .items_center()
        .gap(TIMELINE_LANE_GAP)
        .child(
            text(format_timecode(Ticks::ZERO))
                .w(TIMELINE_LABEL_W)
                .truncate()
                .font(DirectionCTheme::mono_tabular(9.0, 500.0))
                .color(t.text_muted),
        )
        .child(playhead_track);

    let mut tracks_col = col()
        .key("timeline-tracks-container")
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .gap(4.0);

    let empty_lane_hint = s.catalog.lookup("timeline-lane-empty");
    let mut video_lane_idx = 0usize;
    let mut overlay_lane_idx = 0usize;
    let mut audio_lane_idx = 0usize;
    let mut caption_lane_idx = 0usize;

    if let Some(snap) = snapshot {
        for lane in snap.lanes {
            let counter = match lane.lane_kind {
                TimelineLaneKind::Video => &mut video_lane_idx,
                TimelineLaneKind::Overlay => &mut overlay_lane_idx,
                TimelineLaneKind::Audio => &mut audio_lane_idx,
                TimelineLaneKind::Captions => &mut caption_lane_idx,
            };
            let occurrence = *counter;
            *counter = occurrence.saturating_add(1);

            let lane_key = if occurrence == 0 {
                format!("timeline-lane-{}", lane.lane_kind.key_slug())
            } else {
                format!("timeline-lane-{}-{}", lane.lane_kind.key_slug(), occurrence)
            };
            let (accent_color, clip_tint) = timeline_lane_accent(t, lane.lane_kind);
            let lane_title = s.catalog.lookup(lane.lane_kind.label_key());

            let lane_header = row()
                .key(format!("{lane_key}-header"))
                .w(TIMELINE_LABEL_W)
                .h(TIMELINE_LANE_H)
                .items_center()
                .child(
                    text(lane_title)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(10.0, 600.0))
                        .color(if lane.clips.is_empty() {
                            t.text_muted
                        } else {
                            t.text_secondary
                        }),
                );

            let mut clip_rail = el()
                .key(format!("{lane_key}-rail"))
                .grow(1.0)
                .min_w(0.0)
                .h(TIMELINE_LANE_H)
                .clip_rounded(0.0)
                .fill(t.bg_input);

            if lane.clips.is_empty() {
                clip_rail = clip_rail.child(
                    row()
                        .key(format!("{lane_key}-empty"))
                        .w_full()
                        .h_full()
                        .px(8.0)
                        .items_center()
                        .child(
                            text(empty_lane_hint.clone())
                                .truncate()
                                .font(DirectionCTheme::sans(9.5, 400.0))
                                .color(t.text_muted),
                        ),
                );
            } else {
                for clip in lane.clips {
                    let is_selected = active_sel.as_ref().is_some_and(|sel| {
                        sel.track_id == clip.track_id
                            && sel.clip_id == clip.clip_id
                            && sel.is_audio == clip.is_audio
                    });
                    let clip_x = (clip.start_frac * rail_w).clamp(0.0, (rail_w - 4.0).max(0.0));
                    let clip_w = (clip.width_frac * rail_w)
                        .max(8.0)
                        .min((rail_w - clip_x).max(4.0));
                    let clip_track_id = clip.track_id.clone();
                    let clip_id = clip.clip_id.clone();
                    let clip_is_audio = clip.is_audio;

                    let mut tip_args = FluentArgs::new();
                    tip_args.set("name", clip.name.clone());
                    tip_args.set("start", format_timecode(clip.timeline_in));
                    tip_args.set("duration", format_timecode(clip.duration));
                    let clip_tip = s.catalog.lookup_args("timeline-clip-tooltip", &tip_args);

                    let mut clip_el = el()
                        .key(format!("timeline-clip-{}", clip.clip_id))
                        .role("button")
                        .label(clip.name.clone())
                        .help(clip_tip)
                        .focusable(true)
                        .focus_selected(is_selected)
                        .absolute(clip_x, 2.0)
                        .size(clip_w, TIMELINE_LANE_H - 4.0)
                        .clip_rounded(0.0)
                        .fill(clip_tint)
                        .border(
                            if is_selected { 1.5 } else { 1.0 },
                            if is_selected {
                                t.accent_amber
                            } else {
                                accent_color
                            },
                        )
                        .motion(Spring::NONE)
                        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                            s.select_timeline_clip(
                                clip_track_id.clone(),
                                clip_id.clone(),
                                clip_is_audio,
                            );
                            tx.instant();
                        });

                    if let Some(pixels) = s
                        .timeline_clip_keys
                        .get(&clip.clip_id)
                        .and_then(|key| s.timeline_pixel_cache.get(key))
                    {
                        clip_el = clip_el.child(
                            el().key(format!("timeline-clip-media-{}", clip.clip_id))
                                .absolute(0.0, 0.0)
                                .w_full()
                                .h_full()
                                .pixels_fit(pixels, SurfaceFit::Fill)
                                .opacity(if clip.is_audio { 0.92 } else { 0.62 })
                                .a11y_hidden(),
                        );
                    }

                    if clip_w >= 34.0 {
                        clip_el = clip_el.child(
                            row()
                                .key(format!("timeline-clip-label-row-{}", clip.clip_id))
                                .absolute(0.0, 0.0)
                                .w_full()
                                .h_full()
                                .px(5.0)
                                .items_center()
                                .child(
                                    el().key(format!("timeline-clip-scrim-{}", clip.clip_id))
                                        .px(4.0)
                                        .py(1.0)
                                        .fill(t.bg_canvas)
                                        .child(
                                            text(clip.name.clone())
                                                .w((clip_w - 18.0).max(10.0))
                                                .truncate()
                                                .font(DirectionCTheme::sans(9.5, 600.0))
                                                .color(t.text_primary),
                                        ),
                                ),
                        );
                    }

                    clip_rail = clip_rail.child(clip_el);
                }
            }

            // Live 120Hz vertical playhead cursor overlaid cleanly across every track lane.
            clip_rail = clip_rail.child(
                el().key(format!("{lane_key}-playhead"))
                    .absolute(0.0, 0.0)
                    .size(2.0, TIMELINE_LANE_H)
                    .fill(t.accent_amber)
                    .live_offset(&s.live_playhead_offset)
                    .a11y_hidden(),
            );

            tracks_col = tracks_col.child(
                row()
                    .key(lane_key)
                    .w_full()
                    .min_w(0.0)
                    .h(TIMELINE_LANE_H)
                    .items_center()
                    .gap(TIMELINE_LANE_GAP)
                    .child(lane_header)
                    .child(clip_rail),
            );
        }
    }

    col()
        .key("slot-video-transport")
        .w_full()
        .min_w(0.0)
        .h(VIDEO_TIMELINE_DOCK_H)
        .px(14.0)
        .py(8.0)
        .fill(t.bg_surface)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
        .label(dock_label)
        .gap(6.0)
        .child(controls_row)
        .child(edit_actions_row)
        .child(ruler_row)
        .child(tracks_col)
}

fn view_canvas_pane(
    s: &ShellState,
    fixed_width: Option<f32>,
    overlays: &mut Vec<El>,
    text_metrics: &StaticTextMeasurements,
) -> El {
    let t = s.theme;
    // The pane has no visible title; its accessible name says what it currently holds.
    let pane_label = if s.active_static_canvas.is_some() {
        s.catalog.lookup("pane-canvas-static-title")
    } else if s.video_playback.is_some() {
        s.catalog.lookup("pane-canvas-video-title")
    } else {
        s.catalog
            .lookup(PaneSlot::Canvas.title_key(s.layout.mode()))
    };

    let mut pane = col()
        .key(PaneSlot::Canvas.element_key())
        .label(pane_label)
        .h_full()
        .fill(t.bg_canvas)
        .clip_x();

    if let (Some(active), Some(mirror)) = (&s.active_static_canvas, &s.active_mirror)
        && let Some((_, _, pages)) = resolve_active_static_composition(
            mirror.project(),
            s.layout.selection().selected_deliverable_id.as_deref(),
            Some(active.composition_id.as_str()),
        )
    {
        pane = pane
            .child(view_static_gpu_viewport(s, active, overlays, text_metrics))
            .child(view_slide_strip(s, active, pages));
    } else if let Some(video) = &s.video_playback {
        let resolved_pane_w = fixed_width.unwrap_or_else(|| s.layout.resolved_widths().center);
        pane = pane
            .child(view_video_gpu_viewport(s, video, overlays))
            .child(view_video_transport_dock(s, video, resolved_pane_w));
    } else {
        // Nothing to draw yet: say so once, without a stand-in viewport or a mock timeline.
        pane = pane.child(
            col()
                .key("slot-canvas-viewport")
                .w_full()
                .grow(1.0)
                .min_h(160.0)
                .px(24.0)
                .center()
                .gap(4.0)
                .child(
                    text(s.catalog.lookup("pane-viewport-ready-title"))
                        .font(DirectionCTheme::sans(13.0, 600.0))
                        .color(t.text_secondary),
                )
                .child(
                    text(s.catalog.lookup("pane-viewport-ready-subtitle"))
                        .max_w(280.0)
                        .wrap()
                        .font(DirectionCTheme::sans(12.0, 400.0).lh(17.0))
                        .color(t.text_muted),
                ),
        );
    }

    match fixed_width {
        Some(w) => pane.w(w),
        None => pane.grow(1.0).min_w(0.0),
    }
}

fn view_splitter(s: &ShellState, handle: SplitterHandle, width: f32) -> El {
    let t = s.theme;
    let is_dragging = s.dragging_splitter == Some(handle);
    let label = s.catalog.lookup(handle.label_key());
    let tooltip = s.catalog.lookup(handle.tooltip_key());

    el().key(handle.element_key())
        .role("separator")
        .label(label)
        .help(tooltip)
        .focusable(true)
        .cursor(Cursor::ResizeColumn)
        .w(width)
        .h_full()
        .fill(if is_dragging {
            t.accent_amber
        } else {
            t.bg_canvas
        })
        .hover_fill(t.bg_surface_hover)
        .center()
        .on_drag(move |s: &mut ShellState, d: &mut Drag, tx: &mut Tx| {
            tx.instant();
            match d.phase {
                Phase::Down => {
                    let widths = s.layout.resolved_widths();
                    d.data = match handle {
                        SplitterHandle::LeftCenter => widths.left,
                        SplitterHandle::CenterRight => widths.right,
                    };
                    s.dragging_splitter = Some(handle);
                }
                Phase::Move => {
                    s.layout.resize_splitter_from_start(handle, d.data, d.dx);
                }
                Phase::Up => {
                    s.layout.resize_splitter_from_start(handle, d.data, d.dx);
                    s.dragging_splitter = None;
                }
            }
        })
        .on_double_press(|s: &mut ShellState, tx: &mut Tx| {
            s.layout.reset_widths();
            tx.instant();
        })
        .on_key(move |s: &mut ShellState, ev: &KeyEvent, tx: &mut Tx| {
            let delta = match ev.key {
                Key::Left => -KEYBOARD_SPLITTER_STEP,
                Key::Right => KEYBOARD_SPLITTER_STEP,
                _ => return false,
            };
            let widths = s.layout.resolved_widths();
            let current = match handle {
                SplitterHandle::LeftCenter => widths.left,
                SplitterHandle::CenterRight => widths.right,
            };
            s.layout.resize_splitter_from_start(handle, current, delta);
            tx.instant();
            true
        })
        .child(
            el().key(format!("{}-rail", handle.element_key()))
                .w(if is_dragging { 2.0 } else { 1.0 })
                .h_full()
                .fill(if is_dragging {
                    t.accent_amber
                } else {
                    t.border_subtle
                })
                .a11y_hidden(),
        )
}

fn compute_active_page_text_metrics(s: &ShellState) -> StaticTextMeasurements {
    let Some((proj, active, page)) = s.active_static_page() else {
        return StaticTextMeasurements::new();
    };
    let selected_id = s.canvas_manipulation.selected_layer_id();
    let override_pair = selected_id.and_then(|id| {
        s.effective_selected_layer_transform(id)
            .map(|tr| (id, tr))
    });
    measure_page_text_layers(
        proj,
        Some(active.composition_id.as_str()),
        page,
        override_pair,
    )
}

fn view_slot_pane(
    s: &ShellState,
    slot: PaneSlot,
    fixed_width: Option<f32>,
    overlays: &mut Vec<El>,
    text_metrics: &StaticTextMeasurements,
) -> El {
    match slot {
        PaneSlot::Resources => view_resources_pane(
            s,
            fixed_width.unwrap_or_else(|| s.layout.resolved_widths().left),
            overlays,
        ),
        PaneSlot::Chat => view_chat_pane(s, fixed_width, overlays, text_metrics),
        PaneSlot::Canvas => view_canvas_pane(s, fixed_width, overlays, text_metrics),
    }
}

fn view(s: &ShellState, cx: &mut Cx<ShellState>) -> El {
    let rebuilds = s.view_rebuilds.record_rebuild();
    let t = s.theme;
    cx.help_look(
        crate::kit::zonda_tooltip_style(
            &s.kit,
            rune_kit_core::TooltipAppearance::Compact,
        )
        .help_look(),
    );
    let widths = s.layout.resolved_widths();
    let [left_slot, center_slot, right_slot] = s.layout.pane_order();
    let mut overlays: Vec<El> = Vec::new();
    let text_metrics = compute_active_page_text_metrics(s);

    let body = row()
        .key("workspace-body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .on_layout_tx(|s: &mut ShellState, rect: [f32; 4], tx: &mut Tx| {
            if (rect[2] - s.layout.viewport_width()).abs() > 0.5 {
                s.layout.set_viewport_width(rect[2]);
                tx.instant();
            } else {
                tx.live_only();
            }
        })
        .child(view_slot_pane(
            s,
            left_slot,
            Some(widths.left),
            &mut overlays,
            &text_metrics,
        ))
        .child(view_splitter(
            s,
            SplitterHandle::LeftCenter,
            widths.splitter,
        ))
        .child(view_slot_pane(
            s,
            center_slot,
            None,
            &mut overlays,
            &text_metrics,
        ))
        .child(view_splitter(
            s,
            SplitterHandle::CenterRight,
            widths.splitter,
        ))
        .child(view_slot_pane(
            s,
            right_slot,
            Some(widths.right),
            &mut overlays,
            &text_metrics,
        ));

    let mut root = col()
        .key("zonda-shell-root")
        .description(ViewRebuildCounter::format_tree_marker(rebuilds))
        .w_full()
        .h_full()
        .fill(t.bg_canvas);

    // Keep color-emoji fallback hot across tab switches with only 4 transparent glyphs so
    // NotoColorEmoji bitmaps are never evicted mid-session when the bulk startup warmup unmounts.
    root = root.child(rune::memo("emoji-glyph-warmup", 0u8, || {
        const WARMUP_EMOJI: &str = "🚀🔥";
        el()
            .key("emoji-glyph-warmup")
            .absolute(0.0, 0.0)
            .size(80.0, 24.0)
            .a11y_hidden()
            .child(
                text(WARMUP_EMOJI)
                    .key("glyph-warmup-em-0")
                    .absolute(0.0, 0.0)
                    .w(80.0)
                    .truncate()
                    .font(DirectionCTheme::sans(11.5, 400.0))
                    .color(Color::TRANSPARENT)
                    .a11y_hidden(),
            )
            .child(
                text(WARMUP_EMOJI)
                    .key("glyph-warmup-em-1")
                    .absolute(0.0, 0.0)
                    .w(80.0)
                    .truncate()
                    .font(DirectionCTheme::sans(12.0, 400.0))
                    .color(Color::TRANSPARENT)
                    .a11y_hidden(),
            )
    }));

    // Pre-warm only the cold overlay/drawer/timeline font sizes into Rune's glyph atlas on
    // startup frame 0 only (`!s.glyph_warmup_done`), then unmount on frame 1 so steady-state
    // frames carry zero hidden warmup instances without overflowing the glyph atlas.
    if !s.glyph_warmup_done {
        root = root.child(rune::memo("palette-glyph-warmup", 0u8, || {
            const WARMUP_SANS: &str =
                "ABCDEFGHIJKLMNOPQRSTUVWXYZ abcdefghijklmnopqrstuvwxyz 0123456789:.-+/() áéíóúñ¿¡ÁÉÍÓÚÑ…↑↓↵×·";
            const WARMUP_MONO: &str =
                "ABCDEFGHIJKLMNOPQRSTUVWXYZ abcdefghijklmnopqrstuvwxyz 0123456789:.-+/()#_· áéíóúñ×↑↓↵… ";
            let mut warmup = el()
                .key("palette-glyph-warmup")
                .absolute(0.0, 0.0)
                .size(720.0, 56.0)
                .a11y_hidden();
            for (idx, font) in [
                DirectionCTheme::sans(11.0, 400.0),
                DirectionCTheme::sans(11.0, 600.0),
                DirectionCTheme::sans(11.5, 500.0),
                DirectionCTheme::sans(11.5, 600.0),
                DirectionCTheme::sans(12.0, 400.0),
                DirectionCTheme::sans(12.5, 400.0),
                DirectionCTheme::sans(12.5, 600.0),
                DirectionCTheme::sans(13.0, 500.0),
                DirectionCTheme::sans(13.0, 600.0),
                DirectionCTheme::sans(14.0, 500.0),
                DirectionCTheme::sans(14.5, 600.0),
            ]
            .into_iter()
            .enumerate()
            {
                warmup = warmup.child(
                    text(WARMUP_SANS)
                        .key(format!("glyph-warmup-s-{idx}"))
                        .absolute(0.0, 0.0)
                        .w(720.0)
                        .wrap()
                        .font(font)
                        .color(Color::TRANSPARENT)
                        .a11y_hidden(),
                );
            }
            for (idx, font) in [
                DirectionCTheme::mono_tabular(9.5, 500.0),
                DirectionCTheme::mono_tabular(9.5, 600.0),
                DirectionCTheme::mono_tabular(10.0, 400.0),
                DirectionCTheme::mono_tabular(10.0, 500.0),
                DirectionCTheme::mono_tabular(10.0, 600.0),
                DirectionCTheme::mono_tabular(10.5, 500.0),
                DirectionCTheme::mono_tabular(10.5, 600.0),
                DirectionCTheme::mono_tabular(11.0, 600.0),
                DirectionCTheme::mono_tabular(14.0, 600.0),
            ]
            .into_iter()
            .enumerate()
            {
                warmup = warmup.child(
                    text(WARMUP_MONO)
                        .key(format!("glyph-warmup-m-{idx}"))
                        .absolute(0.0, 0.0)
                        .w(720.0)
                        .wrap()
                        .font(font)
                        .color(Color::TRANSPARENT)
                        .a11y_hidden(),
                );
            }
            warmup.child(
                text(">")
                    .key("glyph-warmup-prompt")
                    .absolute(0.0, 0.0)
                    .w(24.0)
                    .font(DirectionCTheme::mono_tabular(15.0, 700.0))
                    .color(Color::TRANSPARENT)
                    .a11y_hidden(),
            )
        }));
    }

    let top_bar_status: u8 = match &s.status {
        DaemonStatus::Connected { .. } => 2,
        DaemonStatus::Connecting => 1,
        DaemonStatus::Disconnected(_) => 0,
    };
    let top_bar_key = (
        s.active_mirror.as_ref().map(|m| m.project().title.as_str()),
        s.switcher_expanded,
        s.catalog.resolved_locale(),
        top_bar_status,
        s.layout.mode(),
        s.export_drawer.is_open(),
        s.layout.viewport_width().to_bits(),
        s.active_mirror
            .as_ref()
            .is_some_and(|m| !m.project().deliverables.is_empty()),
        s.active_mirror.as_ref().map(|m| m.revision()),
        updater_top_bar_key(s),
    );
    root = root
        .child(rune::memo("top-chrome-bar", top_bar_key, || {
            view_top_bar(s)
        }))
        .child(body);

    if s.time_travel.is_open() {
        let _ = view_time_travel_drawer(s, &mut overlays);
    }

    if s.export_drawer.is_open() {
        let vm = ExportDrawerViewModel {
            catalog: &s.catalog,
            theme: s.theme,
            state: &s.export_drawer,
            active_project: s.active_mirror.as_ref().map(ReadOnlyMirror::project),
            active_project_dir: s.active_mirror.as_ref().map(ReadOnlyMirror::project_dir),
            daemon_connected: matches!(s.status, DaemonStatus::Connected { .. }),
            error_message: s.error_banner.as_deref(),
        };
        let cb = ExportDrawerCallbacks {
            on_close: |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.close_export_drawer();
            },
            on_focus_deliverable: |s: &mut ShellState, id: String, tx: &mut Tx| {
                tx.instant();
                if let Some(mirror) = &s.active_mirror {
                    s.export_drawer.focus_deliverable(&id, mirror.project());
                }
            },
            on_toggle_deliverable: |s: &mut ShellState, id: String, tx: &mut Tx| {
                tx.instant();
                if let Some(mirror) = &s.active_mirror {
                    s.export_drawer
                        .toggle_deliverable_selection(&id, mirror.project());
                }
            },
            on_select_all: |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                if let Some(mirror) = &s.active_mirror {
                    s.export_drawer.select_all_deliverables(mirror.project());
                }
            },
            on_select_profile: |s: &mut ShellState,
                                id: String,
                                prof: ExportProfile,
                                tx: &mut Tx| {
                tx.instant();
                if let Some(mirror) = &s.active_mirror {
                    let _ =
                        s.export_drawer
                            .set_profile_for_deliverable(&id, prof, mirror.project());
                }
            },
            on_start_export: |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_start_planned_exports();
            },
            on_cancel_job: |s: &mut ShellState, job_id: String, tx: &mut Tx| {
                tx.instant();
                s.trigger_cancel_export_job(job_id);
            },
            on_reveal_path: |s: &mut ShellState, raw_path: String, tx: &mut Tx| {
                tx.instant();
                s.trigger_reveal_export_output(raw_path);
            },
        };
        let _ = view_export_drawer_with_overlays(&vm, cb, &s.kit, &mut overlays);
    }

    if s.external_mcp.is_open() {
        let _ = view_external_mcp_drawer(s, &mut overlays);
    }

    if s.providers_drawer.is_open() {
        view_providers_drawer_with_overlays(s, &s.kit, &mut overlays);
    }

    if s.image_gen_drawer.is_open() {
        view_image_gen_drawer_with_overlays(s, &s.kit, &mut overlays);
    }

    if s.video_gen_drawer.is_open() {
        view_video_gen_drawer_with_overlays(s, &s.kit, &mut overlays);
    }

    if s.palette.is_open() {
        let _ = view_command_palette_overlay(s, &mut overlays);
    }

    rune_kit_core::root(root, overlays)
}

fn on_quit_request(s: &mut ShellState, reason: QuitReason, tx: &mut Tx) -> QuitResponse {
    if reason == QuitReason::Update {
        if s.export_drawer.has_active_jobs() {
            s.error_banner = Some(s.catalog.lookup("updater-export-in-progress"));
            tx.cancel_quit();
            return QuitResponse::Defer;
        }
        if s.unsaved_copy_doc_blocks_update_quit() {
            tx.cancel_quit();
            return QuitResponse::Defer;
        }
    }
    QuitResponse::Allow
}

fn on_quit_cleanup(s: &mut ShellState, cleanup: QuitCleanup, _tx: &mut Tx) {
    if let Some(updater) = s.updater.as_mut()
        && updater.quitting()
        && let Some(handle) = updater.take_quit_handle()
    {
        let _ = std::thread::Builder::new()
            .name("zonda-updater-quit".to_owned())
            .spawn(move || {
                let _ = handle.join();
                cleanup.finish();
            });
        return;
    }
    cleanup.finish();
}

/// Launches the native 120Hz `anomalyco/rune` Zonda desktop shell (or headless tooling run).
pub fn run_shell() {
    let headless = rune::is_headless();
    let config = LaunchConfig::from_extra_args(rune::extra_args());

    // Use Rune's embedded Inter in headless mode and disable OS system font fallback so
    // snapshots are pixel-deterministic across local RADV and CI lavapipe regardless of
    // host-installed fonts; use system monospace in live desktop windows.
    let families = if headless {
        rune::text::set_system_fonts(false);
        ("Inter", "Inter")
    } else {
        ("Inter", "ui-monospace")
    };

    let spec = AppSpec {
        min_size: Some((MIN_WINDOW_W, MIN_WINDOW_H)),
        families,
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..AppSpec::without_init("Zonda", (WINDOW_W, WINDOW_H), view)
    };

    rune::set_app_id(crate::updater::BUNDLE_ID);

    let quit_requester_slot: Arc<Mutex<Option<QuitRequester>>> = Arc::new(Mutex::new(None));
    let slot_for_init = Arc::clone(&quit_requester_slot);
    let app = App::new_with(spec, move || {
        let mut state = ShellState::new(config.clone(), headless);
        state.updater_quit_requester = Arc::clone(&slot_for_init);
        state
    })
    .app_id(crate::updater::BUNDLE_ID)
    .compositor(ViewportCompositor::new())
    .on_focus(|s, focused, _tx| {
        if let Some(updater) = s.updater.as_mut() {
            updater.set_app_focused(focused);
        }
    })
    .settle_ready(HEADLESS_ACTION_TIMEOUT, |s| {
        !s.is_copy_doc_work_in_flight()
    })
    .on_quit_request_with_reason(on_quit_request)
    .on_quit_cleanup(Duration::from_secs(10), on_quit_cleanup);

    let handle = app.handle();
    let requester: QuitRequester = Arc::new(move |_attempt, reply| {
        handle.request_quit_then(QuitReason::Update, move |approved| {
            reply(if approved {
                QuitDecision::Approved
            } else {
                QuitDecision::Cancelled
            });
        });
    });
    if let Ok(mut guard) = quit_requester_slot.lock() {
        *guard = Some(requester);
    }

    app.run();
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use rune::Mods;

    use super::*;
    use crate::chat::{
        ChatAgentEvent, ChatStopReason, ChatThreadSnapshot, ChatToolCallStatus, ChatToolCallStep,
    };
    use crate::copy_doc_editor::COPY_DOC_EDITOR_INPUT_KEY;
    use crate::daemon::{ChatPromptAck, TestBridgeRecorder};
    use crate::skills::{SkillItem, SkillProvenance, SkillsCatalog};
    use zonda_doc::{
        ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable, ExportFormat, Layer,
        LayerKind, Page, Project, TextAlignment, TextStyle, Timeline, Track, TrackKind,
    };
    use zonda_time::FrameRate;

    fn make_test_mirror(dir: &Path, title: &str) -> ReadOnlyMirror {
        let project = Project::new(title, "2026-12-15T00:00:00Z").expect("test project");
        ReadOnlyMirror::from_parts(dir.to_path_buf(), 1, project)
    }

    fn make_disconnected_shell(preferred_thread: Option<&str>) -> ShellState {
        let config = LaunchConfig {
            runtime_dir: Some(PathBuf::from("/nonexistent/../invalid")),
            chat_profile: Some(ChatAgentProfile::Mock),
            chat_thread: preferred_thread.map(str::to_string),
            ..LaunchConfig::default()
        };
        ShellState::new(config, false)
    }

    fn make_test_thread(project_dir: &Path, id: &str, profile: ChatAgentProfile) -> ChatThread {
        ChatThread {
            schema_version: 1,
            id: id.to_string(),
            project_dir: project_dir.to_string_lossy().into_owned(),
            profile,
            title: Some("QA Thread".to_string()),
            preferences: Default::default(),
            created_at: "2026-12-15T00:00:00Z".to_string(),
            updated_at: "2026-12-15T00:00:00Z".to_string(),
            turns: Vec::new(),
        }
    }

    /// A shell showing `thread-a` with a running turn, and the commands it sends.
    fn make_streaming_shell(project_dir: &Path) -> (ShellState, TestBridgeRecorder) {
        let mut state = make_disconnected_shell(None);
        let (bridge, mut recorder) = DaemonBridge::mock_for_test();
        state.bridge = bridge;
        state.active_mirror = Some(make_test_mirror(project_dir, "Streaming"));
        let thread = make_test_thread(project_dir, "thread-a", ChatAgentProfile::Mock);
        state.chat.select_loaded_thread(thread);
        state.chat.begin_optimistic_turn("thread-a", "turn-1", 1, "go".into(), String::new());
        recorder.drain_commands();
        (state, recorder)
    }

    fn stream_event(state: &mut ShellState, project_dir: &Path, sequence: u64, event: ChatAgentEvent) {
        state.apply_bridge_event(BridgeEvent::ChatAgentEvent {
            project_dir: project_dir.to_path_buf(),
            thread_id: "thread-a".to_string(),
            turn_id: "turn-1".to_string(),
            sequence,
            event,
        });
    }

    fn refreshed_threads(recorder: &mut TestBridgeRecorder) -> Vec<String> {
        let commands = recorder.drain_commands().into_iter();
        commands
            .filter_map(|command| match command {
                BridgeCommand::RefreshChatThread { thread_id } => Some(thread_id),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_open_chat_is_read_again_after_a_gap_and_at_the_end_but_not_for_each_chunk() {
        let dir = PathBuf::from("/tmp/zonda-test-refresh");
        let (mut state, mut recorder) = make_streaming_shell(&dir);
        let say = |text: &str| ChatAgentEvent::MessageChunk { text: text.to_string() };

        for sequence in 1..=20 {
            stream_event(&mut state, &dir, sequence, say("a"));
        }
        assert!(refreshed_threads(&mut recorder).is_empty(), "nothing was missed");

        stream_event(&mut state, &dir, 25, say("b"));
        stream_event(&mut state, &dir, 30, say("c"));
        assert_eq!(refreshed_threads(&mut recorder), ["thread-a"], "one read at a time");

        state.apply_bridge_event(BridgeEvent::ChatThreadRefreshed {
            project_dir: dir.clone(),
            thread_id: "thread-a".to_string(),
            result: Err("busy".to_string()),
        });
        assert!(state.chat.is_turn_running(), "a failed read takes nothing away");
        assert!(state.chat.chat_error().is_some_and(|error| error.contains("busy")));
        let stop_reason = ChatStopReason::EndTurn;
        stream_event(&mut state, &dir, 31, ChatAgentEvent::TurnCompleted { stop_reason });
        assert_eq!(refreshed_threads(&mut recorder), ["thread-a"]);
    }

    /// It comes over a new WebSocket, and the turn may have ended in between.
    #[test]
    fn the_open_chat_is_read_again_when_its_project_is_opened_again() {
        let dir = PathBuf::from("/tmp/zonda-test-reopen");
        let (mut state, mut recorder) = make_streaming_shell(&dir);
        state.apply_bridge_event(BridgeEvent::ProjectsUpdated {
            recent_projects: Vec::new(),
            active_mirror: Some(make_test_mirror(&dir, "Streaming")),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        assert_eq!(refreshed_threads(&mut recorder), ["thread-a"]);
        assert!(state.chat.is_turn_running(), "nothing is known until the answer");
    }

    #[test]
    fn known_reasons_of_chat_errors_are_translated() {
        let dir = PathBuf::from("/tmp/zonda-test-chat-error");
        for kind in [BridgeActionErrorKind::Chat, BridgeActionErrorKind::ChatConfig] {
            let (mut state, _recorder) = make_streaming_shell(&dir);
            let reason = "no active project".to_string();
            state.apply_bridge_event(BridgeEvent::ActionError { kind, reason });
            let known = state.catalog.lookup("time-travel-err-no-active-project");
            let shown = state.chat.chat_error().unwrap_or_default();
            assert!(shown.contains(&known), "{shown}");
        }
    }

    #[test]
    fn a_failed_read_of_one_chat_says_nothing_about_another() {
        let dir = PathBuf::from("/tmp/zonda-test-refresh-error");
        let (mut state, mut recorder) = make_streaming_shell(&dir);
        let failed = || BridgeEvent::ChatThreadRefreshed {
            project_dir: dir.clone(),
            thread_id: "thread-a".to_string(),
            result: Err("busy".to_string()),
        };
        state.apply_bridge_event(BridgeEvent::ChatEventsMissed);
        let other = make_test_thread(&dir, "thread-b", ChatAgentProfile::Mock);
        state.chat.select_loaded_thread(other);
        state.apply_bridge_event(BridgeEvent::ChatEventsMissed);
        assert_eq!(refreshed_threads(&mut recorder), ["thread-a", "thread-b"]);

        state.apply_bridge_event(failed());
        assert_eq!(state.chat.chat_error(), None);
        state.apply_bridge_event(BridgeEvent::ChatEventsMissed);
        assert!(
            refreshed_threads(&mut recorder).is_empty(),
            "the open chat is still being read"
        );
    }

    #[test]
    fn a_late_answer_for_the_first_chat_does_not_close_the_one_opened_since() {
        let dir = PathBuf::from("/tmp/zonda-test-late-state");
        let (mut state, _recorder) = make_streaming_shell(&dir);
        let other = make_test_thread(&dir, "thread-b", ChatAgentProfile::Mock);
        state.apply_bridge_event(BridgeEvent::ChatStateLoaded {
            project_dir: dir.clone(),
            listing: None,
            active_thread: Some(ChatThreadSnapshot {
                thread: other,
                live_sequence: None,
            }),
            active_skills: Vec::new(),
            error: None,
        });
        let open = state.chat.active_thread().map(|thread| thread.id.as_str());
        assert_eq!(open, Some("thread-a"));
        assert!(state.chat.is_turn_running());
    }

    #[test]
    fn a_chat_joins_the_list_on_screen_when_the_list_cannot_be_read() {
        let dir = PathBuf::from("/tmp/zonda-test-unlisted");
        let (mut state, _recorder) = make_streaming_shell(&dir);
        for id in ["thread-a", "thread-b", "thread-b"] {
            state.apply_bridge_event(BridgeEvent::ChatThreadSelected {
                project_dir: dir.clone(),
                snapshot: ChatThreadSnapshot {
                    thread: make_test_thread(&dir, id, ChatAgentProfile::Mock),
                    live_sequence: None,
                },
                listing: None,
            });
        }
        let listed: Vec<&str> = state.chat.threads().iter().map(|t| t.id.as_str()).collect();
        assert_eq!(listed, ["thread-b", "thread-a"]);
    }

    #[test]
    fn disconnect_clears_streaming_pending_submit_and_in_flight_previews_and_reconnect_resets_project()
    {
        let mut state = make_disconnected_shell(Some("thread-cli"));
        assert!(state.chat_bootstrapped);
        assert_eq!(state.chat.preferred_thread_id(), Some("thread-cli"));

        let proj_a = PathBuf::from("/tmp/zonda-test-proj-a");
        let proj_b = PathBuf::from("/tmp/zonda-test-proj-b");

        // Async initial connect from None -> proj_a preserves CLI preferred_thread_id.
        state.apply_bridge_event(BridgeEvent::Connected {
            pid: 42,
            port: 9001,
            recent_projects: Vec::new(),
            active_mirror: Some(make_test_mirror(&proj_a, "Proj A")),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        assert_eq!(state.chat.preferred_thread_id(), Some("thread-cli"));

        // Seed an active running turn, pending submit, cached pixel, and in-flight preview.
        state
            .chat
            .select_loaded_thread(make_test_thread(&proj_a, "thread-cli", ChatAgentProfile::Mock));
        state.chat.begin_optimistic_turn(
            "thread-cli",
            "turn-1",
            1,
            "check frame".to_string(),
            "2026-12-15T00:00:01Z".to_string(),
        );
        state.chat_submit_pending = true;
        state.chat_pending_prompt = Some("check frame".to_string());
        let key_a = ChatPreviewKey {
            project_dir: proj_a.clone(),
            path_key: ".zonda/cache/qa/a.png".to_string(),
            sha256: None,
        };
        let key_inflight = ChatPreviewKey {
            project_dir: proj_a.clone(),
            path_key: ".zonda/cache/qa/b.png".to_string(),
            sha256: None,
        };
        state
            .chat_preview_cache
            .insert_pixel(key_a.clone(), Pixels::from_shared(1, 1, Arc::from([255u8; 4])));
        state.chat_preview_cache.mark_in_flight(key_inflight);
        assert!(state.chat.is_turn_running());

        // Disconnect must clear pending submit, in-flight previews, and Running status.
        state.apply_bridge_event(BridgeEvent::Disconnected {
            reason: "daemon exited".to_string(),
        });
        assert!(!state.chat_submit_pending);
        assert!(state.chat_pending_prompt.is_none());
        assert_eq!(state.chat_preview_cache.in_flight_len(), 0);
        assert!(!state.chat.is_turn_running());
        assert_eq!(
            state.chat.active_thread().expect("thread").turns[0].status,
            ChatTurnStatus::Failed
        );

        // Reconnecting onto a different project clears cached preview pixels and chat state.
        state.apply_bridge_event(BridgeEvent::Connected {
            pid: 43,
            port: 9002,
            recent_projects: Vec::new(),
            active_mirror: Some(make_test_mirror(&proj_b, "Proj B")),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        assert_eq!(state.chat_preview_cache.pixel_len(), 0);
        assert!(state.chat.active_thread().is_none());
        assert!(state.chat.preferred_thread_id().is_none());
    }

    #[test]
    fn chat_pane_scrolls_to_a_running_turn_only_when_there_is_something_new_to_pick_up() {
        let mut state = make_disconnected_shell(None);
        let proj = PathBuf::from("/tmp/zonda-test-follow");
        state.active_mirror = Some(make_test_mirror(&proj, "Follow Proj"));
        state.layout.selection_mut().active_chat_tab = ChatPaneTab::Chat;
        let thread = make_test_thread(&proj, "thread-follow", ChatAgentProfile::Mock);
        state.chat.select_loaded_thread(thread.clone());
        assert!(!state.follow_running_chat_turn(), "nothing runs yet");

        let step = |id: &str| {
            ChatAgentEvent::ToolCall(ChatToolCallStep {
                tool_call_id: id.to_string(),
                title: id.to_string(),
                kind: None,
                status: ChatToolCallStatus::InProgress,
                raw_input: None,
            })
        };
        let say = |text: &str| ChatAgentEvent::MessageChunk { text: text.to_string() };
        let mut sequence = 0;
        let mut send = |state: &mut ShellState, event: ChatAgentEvent| {
            sequence += 1;
            assert!(state.chat.apply_agent_event("thread-follow", "turn-1", sequence, event));
        };
        state.chat.begin_optimistic_turn("thread-follow", "turn-1", 1, "go".into(), String::new());
        assert!(state.follow_running_chat_turn(), "the turn started");
        send(&mut state, say("Looking."));
        assert!(!state.follow_running_chat_turn());
        send(&mut state, step("a"));
        // The first step scrolls there again, but not under a person who has scrolled away.
        state.chat_scrolled_by_hand.set(true);
        assert!(!state.follow_running_chat_turn());
        state.chat_scrolled_by_hand.set(false);
        state.chat_followed_turn.as_mut().expect("followed turn").has_steps = false;
        assert!(state.follow_running_chat_turn(), "the first step arrived");

        // Later steps leave a person who scrolled away where they are.
        send(&mut state, step("b"));
        assert!(!state.follow_running_chat_turn());

        // Another tab shares the viewport, so coming back picks the turn up again.
        state.layout.selection_mut().active_chat_tab = ChatPaneTab::Inspector;
        assert!(!state.follow_running_chat_turn());
        state.layout.selection_mut().active_chat_tab = ChatPaneTab::Chat;
        assert!(state.follow_running_chat_turn());

        // Opening a step mid-turn keeps following; the turn's end does too, for its last text.
        state.chat_toggle_step("b".to_string());
        send(&mut state, say("Done."));
        let stop_reason = ChatStopReason::EndTurn;
        send(&mut state, ChatAgentEvent::TurnCompleted { stop_reason });
        assert!(!state.follow_running_chat_turn());
        assert!(state.chat_followed_turn.is_some());

        // After that, opening a step must not move it.
        state.chat_toggle_step("a".to_string());
        assert!(state.chat_followed_turn.is_none());

        state.chat_followed_turn = Some(FollowedTurn {
            thread_id: "thread-follow".to_string(),
            turn_idx: 0,
            has_steps: true,
        });
        state.chat.select_loaded_thread(ChatThread { id: "thread-other".to_string(), ..thread });
        assert!(!state.follow_running_chat_turn());
        assert!(state.chat_followed_turn.is_none(), "a finished thread opens unfollowed");

        // A turn that failed before it was ever drawn still comes into view for its sender.
        state.chat.begin_optimistic_turn("thread-other", "turn-2", 1, "go".into(), String::new());
        let error = "agent exited".to_string();
        let failed = ChatAgentEvent::TurnFailed { error };
        assert!(state.chat.apply_agent_event("thread-other", "turn-2", 1, failed));
        assert!(!state.follow_running_chat_turn());
        state.chat_turn_just_sent = true;
        assert!(state.follow_running_chat_turn());
        assert!(!state.follow_running_chat_turn());
    }

    #[test]
    fn chat_submit_pending_guard_prevents_duplicates_and_recovers_prompt_on_chat_error() {
        let mut state = make_disconnected_shell(None);
        let proj = PathBuf::from("/tmp/zonda-test-submit");
        state.active_mirror = Some(make_test_mirror(&proj, "Submit Proj"));
        state.chat_input.text = "Render QA frame".to_string();

        // First submit clears TextEdit cleanly and arms pending guard.
        state.chat_submit_prompt();
        assert!(state.chat_is_submit_pending());
        assert!(state.chat_input.text.is_empty());

        // Second submit while pending is ignored (leaves newly typed text untouched).
        state.chat_input.text = "duplicate".to_string();
        state.chat_submit_prompt();
        assert_eq!(state.chat_input.text, "duplicate");
        assert!(state.chat_is_submit_pending());

        // If composer is empty when ActionError::Chat arrives, original prompt is restored.
        state.chat_input = TextEdit::default();
        state.apply_bridge_event(BridgeEvent::ActionError {
            kind: BridgeActionErrorKind::Chat,
            reason: "agent spawn failed".to_string(),
        });
        assert!(!state.chat_is_submit_pending());
        assert_eq!(state.chat_input.text, "Render QA frame");
        assert!(state.chat.chat_error().is_some());

        // Resubmit succeeds and ChatPromptSubmitted clears the pending guard.
        state.chat_submit_prompt();
        assert!(state.chat_is_submit_pending());
        let thread = make_test_thread(&proj, "thread-1", ChatAgentProfile::Mock);
        state.apply_bridge_event(BridgeEvent::ChatPromptSubmitted {
            project_dir: proj.clone(),
            snapshot: ChatThreadSnapshot {
                thread,
                live_sequence: None,
            },
            listing: None,
            ack: ChatPromptAck {
                project_dir: proj.to_string_lossy().into_owned(),
                thread_id: "thread-1".to_string(),
                turn_id: "turn-1".to_string(),
                turn_index: 1,
            },
            prompt: "Render QA frame".to_string(),
        });
        assert!(!state.chat_is_submit_pending());
        assert!(state.chat.is_turn_running());
    }

    #[test]
    fn preview_cache_hard_caps_textures_and_clears_on_project_switch() {
        let mut state = make_disconnected_shell(None);
        let proj_a = PathBuf::from("/tmp/zonda-test-cache-a");
        let proj_b = PathBuf::from("/tmp/zonda-test-cache-b");
        state.active_mirror = Some(make_test_mirror(&proj_a, "Cache A"));

        for idx in 0..(MAX_IN_MEMORY_CHAT_PREVIEW_PIXELS + 12) {
            let key = ChatPreviewKey {
                project_dir: proj_a.clone(),
                path_key: format!(".zonda/cache/qa/frame_{idx}.png"),
                sha256: None,
            };
            state
                .chat_preview_cache
                .insert_pixel(key, Pixels::from_shared(1, 1, Arc::from([128u8; 4])));
        }
        assert_eq!(
            state.chat_preview_cache.pixel_len(),
            MAX_IN_MEMORY_CHAT_PREVIEW_PIXELS
        );

        state.apply_bridge_event(BridgeEvent::ProjectsUpdated {
            recent_projects: Vec::new(),
            active_mirror: Some(make_test_mirror(&proj_b, "Cache B")),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        assert_eq!(state.chat_preview_cache.pixel_len(), 0);
        assert_eq!(state.chat_preview_cache.failed_len(), 0);
        assert_eq!(state.chat_preview_cache.in_flight_len(), 0);
    }

    fn make_text_layer(id: &str, name: &str, x: f32, y: f32) -> Layer {
        Layer {
            id: id.to_string(),
            name: name.to_string(),
            visible: true,
            locked: false,
            opacity: 1.0,
            transform: Transform2D {
                x,
                y,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            content: LayerKind::Text {
                text: name.to_string(),
                language: "en".to_string(),
                style: TextStyle {
                    font_family: "sans-serif".to_string(),
                    font_size: 20.0,
                    font_weight: 600,
                    color: ColorRgba::from_u8(255, 255, 255, 255),
                    alignment: TextAlignment::Center,
                    max_width: Some(180.0),
                },
            },
        }
    }

    fn make_two_deliverable_shared_page_id_project() -> Project {
        let mut project = Project::new("TwoDeliv", "2026-12-16T00:00:00Z").expect("project");
        for (comp_id, deliv_id, name) in [
            ("comp-a", "deliv-a", "Deck A"),
            ("comp-b", "deliv-b", "Deck B"),
        ] {
            project.compositions.insert(
                comp_id.to_string(),
                Composition {
                    id: comp_id.to_string(),
                    name: name.to_string(),
                    body: CompositionKind::Static {
                        pages: vec![Page {
                            id: "page-1".to_string(),
                            name: format!("{name} Slide 1"),
                            width: 320,
                            height: 240,
                            background: ColorRgba::from_u8(20, 24, 30, 255),
                            layers: vec![
                                make_text_layer("layer-a", "Layer A", 120.0, 100.0),
                                make_text_layer("layer-b", "Layer B", 200.0, 140.0),
                            ],
                        }],
                    },
                },
            );
            project.deliverables.insert(
                deliv_id.to_string(),
                Deliverable {
                    id: deliv_id.to_string(),
                    name: name.to_string(),
                    composition_id: comp_id.to_string(),
                    format: ExportFormat::Png,
                    width: 320,
                    height: 240,
                    copy_docs: Vec::new(),
                },
            );
        }
        project
    }

    #[test]
    fn layers_panel_resets_across_deliverable_switches_and_connected_project_switch() {
        let mut state = make_disconnected_shell(None);
        let proj_a = make_two_deliverable_shared_page_id_project();
        state.active_mirror = Some(ReadOnlyMirror::from_parts(
            PathBuf::from("/tmp/proj-a"),
            0,
            proj_a.clone(),
        ));
        state.refresh_active_canvas();
        assert_eq!(
            state.layout.selection().selected_deliverable_id.as_deref(),
            Some("deliv-a")
        );

        // Collapse "page-1" on deliv-a, then switch to deliv-b which also uses "page-1"
        state.toggle_layer_container_collapsed("page-1".to_string());
        assert!(state.layers_panel.is_collapsed("page-1"));

        state.select_deliverable("deliv-b".to_string());
        assert_eq!(
            state.layout.selection().selected_deliverable_id.as_deref(),
            Some("deliv-b")
        );
        assert!(
            !state.layers_panel.is_collapsed("page-1"),
            "switching deliverables with identical page IDs must reset stale collapse state"
        );

        // Collapse "page-1" on deliv-b, then trigger deliverable change via refresh_active_canvas
        state.toggle_layer_container_collapsed("page-1".to_string());
        assert!(state.layers_panel.is_collapsed("page-1"));
        state.deliverables_panel.set_pending_select("deliv-a".to_string());
        state.refresh_active_canvas();
        assert_eq!(
            state.layout.selection().selected_deliverable_id.as_deref(),
            Some("deliv-a")
        );
        assert!(
            !state.layers_panel.is_collapsed("page-1"),
            "refresh_active_canvas deliverable switch must reset stale collapse state"
        );

        // Collapse "page-1" on proj-a, then handle BridgeEvent::Connected pointing to proj-b
        state.toggle_layer_container_collapsed("page-1".to_string());
        assert!(state.layers_panel.is_collapsed("page-1"));
        state.apply_bridge_event(BridgeEvent::Connected {
            pid: 1234,
            port: 0,
            recent_projects: Vec::new(),
            active_mirror: Some(ReadOnlyMirror::from_parts(
                PathBuf::from("/tmp/proj-b"),
                0,
                proj_a,
            )),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        assert!(
            !state.layers_panel.is_collapsed("page-1"),
            "BridgeEvent::Connected with a new project dir must reset stale collapse state"
        );

        // Fallback timed branch (empty timed timeline where VideoPlaybackController::open_for_project returns None)
        let mut timed_proj = Project::new("TimedEmpty", "2026-12-16T00:00:00Z").expect("project");
        timed_proj.compositions.insert(
            "comp-timed".to_string(),
            Composition {
                id: "comp-timed".to_string(),
                name: "Timed Cut".to_string(),
                body: CompositionKind::Timed {
                    timeline: Timeline {
                        width: 1920,
                        height: 1080,
                        background: ColorRgba::from_u8(16, 18, 22, 255),
                        frame_rate: FrameRate::FPS_30,
                        duration: Ticks::from_seconds(5).expect("5s"),
                        tracks: vec![Track {
                            id: "track-empty".to_string(),
                            name: "Overlay".to_string(),
                            kind: TrackKind::Overlay,
                            visible: true,
                            clips: Vec::new(),
                        }],
                    },
                },
            },
        );
        timed_proj.deliverables.insert(
            "deliv-timed".to_string(),
            Deliverable {
                id: "deliv-timed".to_string(),
                name: "Timed Cut".to_string(),
                composition_id: "comp-timed".to_string(),
                format: ExportFormat::Mp4,
                width: 1920,
                height: 1080,
                copy_docs: Vec::new(),
            },
        );

        state.active_mirror = Some(ReadOnlyMirror::from_parts(
            PathBuf::from("/tmp/proj-timed"),
            0,
            timed_proj,
        ));
        state.layout.selection_mut().selected_deliverable_id = Some("deliv-timed".to_string());
        state.selected_composition_id = None;
        state.layers_panel.set_collapsed("track-empty", true);
        state.layers_panel.set_collapsed("stale-id", true);
        state.refresh_active_canvas();
        assert!(
            state.layers_panel.is_collapsed("track-empty"),
            "fallback timed branch must preserve valid container collapse state using active_composition_id"
        );
        assert!(
            !state.layers_panel.is_collapsed("stale-id"),
            "fallback timed branch must prune stale container IDs"
        );
    }

    #[test]
    fn select_layer_from_tree_during_same_page_canvas_drag_restores_committed_scene() {
        let mut state = make_disconnected_shell(None);
        let proj = make_two_deliverable_shared_page_id_project();
        state.active_mirror = Some(ReadOnlyMirror::from_parts(
            PathBuf::from("/tmp/proj-drag"),
            0,
            proj,
        ));
        state.refresh_active_canvas();

        let (proj_ref, active, page) = state.active_static_page().expect("active page");
        let comp_id = active.composition_id.clone();
        let page_clone = page.clone();
        let proj_clone = proj_ref.clone();

        // Arm an active canvas drag on layer-a and apply a live preview transform
        let hit = state
            .canvas_manipulation
            .pointer_down(&proj_clone, &comp_id, &page_clone, [120.0, 100.0]);
        assert_eq!(hit.as_deref(), Some("layer-a"));
        let preview_xf = state
            .canvas_manipulation
            .pointer_move([170.0, 135.0])
            .expect("preview transform");
        state.apply_live_canvas_preview("layer-a", preview_xf);
        assert!(state.canvas_manipulation.is_dragging());
        assert_ne!(
            state.active_static_canvas.as_ref().expect("active").scene,
            *state.base_static_scene.as_ref().expect("base"),
            "live drag preview must mutate active scene relative to committed base scene"
        );

        // Selecting another layer on the SAME page via the Layers tree must restore committed scene
        state.select_layer_from_tree("page-1".to_string(), "layer-b".to_string());
        assert!(!state.canvas_manipulation.is_dragging());
        assert_eq!(state.canvas_manipulation.selected_layer_id(), Some("layer-b"));
        assert_eq!(
            state.layout.selection().selected_layer_id.as_deref(),
            Some("layer-b")
        );
        assert_eq!(
            state.active_static_canvas.as_ref().expect("active").scene,
            *state.base_static_scene.as_ref().expect("base"),
            "select_layer_from_tree during same-page drag must restore committed scene"
        );
    }

    fn build_test_mirror(
        rev: u64,
        caption_body: &str,
        script_body: &str,
        extra_deliverable: bool,
    ) -> ReadOnlyMirror {
        let mut project = Project::new("Shell Copy Test", "en").expect("project");
        let deliv = Deliverable {
            id: "deliv-social".to_string(),
            name: "Campaign Post".to_string(),
            composition_id: "comp-social".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1350,
            copy_docs: vec![
                CopyDoc {
                    id: "copy-caption".to_string(),
                    title: "Launch Caption".to_string(),
                    path: "docs/caption.md".to_string(),
                    language: Some("en".to_string()),
                },
                CopyDoc {
                    id: "copy-script".to_string(),
                    title: "Voiceover Script".to_string(),
                    path: "docs/script.md".to_string(),
                    language: Some("en".to_string()),
                },
            ],
        };
        project.deliverables.insert(deliv.id.clone(), deliv);

        let mut docs = BTreeMap::new();
        docs.insert("docs/caption.md".to_string(), caption_body.to_string());
        docs.insert("docs/script.md".to_string(), script_body.to_string());

        if extra_deliverable {
            let deliv2 = Deliverable {
                id: "deliv-zz-other".to_string(),
                name: "Second Deliverable".to_string(),
                composition_id: "comp-social".to_string(),
                format: ExportFormat::Png,
                width: 1080,
                height: 1350,
                copy_docs: vec![CopyDoc {
                    id: "copy-other".to_string(),
                    title: "Other Copy".to_string(),
                    path: "docs/other.md".to_string(),
                    language: Some("en".to_string()),
                }],
            };
            project.deliverables.insert(deliv2.id.clone(), deliv2);
            docs.insert("docs/other.md".to_string(), "Other body".to_string());
        }

        ReadOnlyMirror::from_parts_with_copy_docs(
            PathBuf::from("/tmp/zonda-shell-unit-test"),
            rev,
            project,
            docs,
        )
    }

    fn build_test_shell(locale_tag: &str, mirror: ReadOnlyMirror) -> (ShellState, TestBridgeRecorder) {
        let (bridge, recorder) = DaemonBridge::mock_for_test();
        let mut catalog = I18nCatalog::bundled().expect("bundled");
        catalog.set_locale(locale_tag).expect("set locale");
        let mut state = make_disconnected_shell(None);
        state.catalog = catalog;
        state.bridge = bridge;
        state.status = DaemonStatus::Connected { pid: 1, port: 7777 };
        state.ws_live = true;
        state.active_mirror = Some(mirror);
        state.sync_copy_doc_editor(true);
        (state, recorder)
    }

    #[test]
    fn localize_copy_doc_error_translates_keys_and_unexpected_reasons_in_spanish() {
        let mirror = build_test_mirror(1, "Hola", "Guion", false);
        let (state, _rec) = build_test_shell("es", mirror);

        let known = state.localize_copy_doc_error("copy-doc-err-deliverable-not-found");
        assert_ne!(known, "copy-doc-err-deliverable-not-found");
        assert!(
            known.contains("entregable"),
            "expected Spanish localized error, got: {known}"
        );

        let fallback = state.localize_copy_doc_error("no active project");
        assert!(
            !fallback.contains("no active project"),
            "client reason must be localized in Spanish, got: {fallback}"
        );
        assert!(
            fallback.contains("transacción") || fallback.contains("proyecto"),
            "unexpected reason must wrap in localized tx-dispatch-failed, got: {fallback}"
        );
    }

    #[test]
    fn sync_copy_doc_draft_from_input_is_idle_noop_and_avoids_redundant_rebuild_on_typing() {
        let mirror = build_test_mirror(1, "Initial", "Script", false);
        let (mut state, _rec) = build_test_shell("en", mirror);

        // Idle frames without `on_edit` do O(1) bool check and request no rebuild.
        assert!(!state.sync_copy_doc_draft_from_input());

        // Normal keystroke via `on_edit` syncs draft state without requesting a second view rebuild.
        state.copy_doc_edit.text = "Initial + typed".to_string();
        state.copy_doc_edit_pending_sync = true;
        assert!(!state.sync_copy_doc_draft_from_input());
        assert_eq!(state.copy_doc_editor.draft_content(), "Initial + typed");
        assert!(state.copy_doc_editor.is_dirty());

        // Typing when a transient notice/error banner is visible requests a rebuild so it clears.
        state
            .copy_doc_editor
            .set_status_notice(Some("Saved docs/caption.md".to_string()));
        state.copy_doc_edit.text = "Initial + typed again".to_string();
        state.copy_doc_edit_pending_sync = true;
        assert!(state.sync_copy_doc_draft_from_input());
        assert_eq!(state.copy_doc_editor.status_notice(), None);
    }

    #[test]
    fn global_mod_s_saves_on_copy_doc_tab_even_when_input_unfocused_and_respects_modals() {
        let mirror = build_test_mirror(1, "Initial", "Script", false);
        let (mut state, mut rec) = build_test_shell("en", mirror);

        state.copy_doc_edit.text = "Edited draft".to_string();
        state.copy_doc_edit_pending_sync = true;
        let mod_s = KeyEvent {
            key: Key::Text("s".to_string()),
            mods: Mods {
                ctrl: true,
                cmd: true,
                shift: false,
                alt: false,
                logo: false,
            },
        };

        // Ignored on Chat tab
        state.layout.selection_mut().active_chat_tab = ChatPaneTab::Chat;
        assert!(!state.handle_global_copy_doc_save_shortcut(&mod_s));
        assert!(rec.drain_commands().is_empty());

        // Ignored while a modal/drawer is open even on CopyDoc tab
        state.layout.selection_mut().active_chat_tab = ChatPaneTab::CopyDoc;
        state.time_travel.open();
        assert!(!state.handle_global_copy_doc_save_shortcut(&mod_s));
        assert!(rec.drain_commands().is_empty());
        state.time_travel.close();

        // Handled on CopyDoc tab with no modal open, even when editor input is not focused
        state.copy_doc_edit.focused = false;
        assert!(state.handle_global_copy_doc_save_shortcut(&mod_s));
        let cmds = rec.drain_commands();
        assert_eq!(cmds.len(), 1);
        assert!(matches!(cmds[0], BridgeCommand::DispatchTx { .. }));
    }

    #[test]
    fn concurrent_ws_diff_and_post_save_typing_never_overwrite_unsaved_drafts() {
        let mirror = build_test_mirror(1, "Initial", "Script", false);
        let (mut state, mut rec) = build_test_shell("en", mirror);

        // User edits and clicks Save (no optimistic status_notice yet!)
        state.copy_doc_edit.text = "Saved v1".to_string();
        state.copy_doc_edit_pending_sync = true;
        state.trigger_save_copy_doc();
        assert_eq!(
            state.copy_doc_editor.status_notice(),
            None,
            "Save must not set status_notice optimistically before daemon confirmation"
        );
        assert_eq!(rec.drain_commands().len(), 1);

        // Case A: User continues typing ("Saved v1 + more") BEFORE the Save reply arrives.
        state.copy_doc_edit.text = "Saved v1 + more".to_string();
        state.copy_doc_edit_pending_sync = true;
        let _ = state.sync_copy_doc_draft_from_input();

        // Save's MirrorSynced arrives with `force_copy_sync: false` and committed "Saved v1".
        answer_copy_doc_request(&mut state, mirror_synced(build_test_mirror(2, "Saved v1", "Script", false), false));
        assert_eq!(
            state.copy_doc_edit.text, "Saved v1 + more",
            "post-Save typing must NOT be overwritten when Save MirrorSynced returns"
        );
        assert!(state.copy_doc_editor.is_dirty());
        assert_eq!(state.copy_doc_editor.status_notice(), None);

        // Case B: An external ACP agent updates docs/caption.md over WS while dirty.
        state.apply_bridge_event(BridgeEvent::MirrorSynced {
            mirror: build_test_mirror(3, "External Agent Edit", "Script", false),
            ws_live: true,
            command_registry: None,
            snapshots: None,
            force_copy_sync: false,
            transcript_cut_request_id: None,
        });
        assert_eq!(
            state.copy_doc_edit.text, "Saved v1 + more",
            "concurrent external WS diff must NOT overwrite unsaved draft"
        );
        assert!(state.copy_doc_editor.has_external_update());

        // Case C: Explicit `force_copy_sync: true` (Undo/Redo/TemplateInsert) DOES replace draft
        // and confirms template insertion notice when pending.
        state.trigger_insert_copy_template(
            "deliv-social".to_string(),
            "tiktok-hook-caption".to_string(),
            "tiktok".to_string(),
            "TikTok Hook & Caption".to_string(),
        );
        assert_eq!(rec.drain_commands().len(), 1);
        answer_copy_doc_request(&mut state, mirror_synced(build_test_mirror(4, "# TikTok Template Body", "Script", false), true));
        assert_eq!(state.copy_doc_edit.text, "# TikTok Template Body");
        assert!(!state.copy_doc_editor.is_dirty());
        assert_eq!(
            state.copy_doc_editor.status_notice(),
            Some("Inserted template: TikTok Hook & Caption")
        );

        // Case D: Confirmed clean Save sets status_notice after MirrorSynced matches saved content.
        state.copy_doc_edit.text = "# Confirmed Saved Body".to_string();
        state.copy_doc_edit_pending_sync = true;
        state.trigger_save_copy_doc();
        assert_eq!(state.copy_doc_editor.status_notice(), None);
        answer_copy_doc_request(&mut state, mirror_synced(build_test_mirror(5, "# Confirmed Saved Body", "Script", false), false));
        assert!(!state.copy_doc_editor.is_dirty());
        assert_eq!(
            state.copy_doc_editor.status_notice(),
            Some("Saved docs/caption.md")
        );
    }

    #[test]
    fn stale_pending_select_copy_doc_id_clears_on_disconnect_tab_and_deliverable_switch() {
        let mirror = build_test_mirror(1, "Initial", "Script", true);
        let (mut state, _rec) = build_test_shell("en", mirror);

        state.pending_select_copy_doc_id = Some("copy-doc-1".to_string());
        state.apply_bridge_event(BridgeEvent::Disconnected {
            reason: "connection reset".to_string(),
        });
        assert_eq!(state.pending_select_copy_doc_id, None);

        state.pending_select_copy_doc_id = Some("copy-doc-2".to_string());
        state.select_copy_doc_tab("copy-script".to_string());
        assert_eq!(state.pending_select_copy_doc_id, None);
        assert_eq!(state.copy_doc_editor.active_copy_doc_id(), Some("copy-script"));

        state.pending_select_copy_doc_id = Some("copy-doc-3".to_string());
        state.select_deliverable("deliv-zz-other".to_string());
        assert_eq!(state.pending_select_copy_doc_id, None);
        assert_eq!(state.copy_doc_editor.active_copy_doc_id(), Some("copy-other"));
    }

    /// [`build_test_mirror`] of another Project directory, or with changed Deliverables.
    fn altered_mirror(
        base: &ReadOnlyMirror,
        dir: &str,
        alter: impl FnOnce(&mut Project),
    ) -> ReadOnlyMirror {
        let mut project = base.project().clone();
        alter(&mut project);
        ReadOnlyMirror::from_parts_with_copy_docs(
            PathBuf::from(dir),
            base.revision() + 1,
            project,
            base.copy_docs().clone(),
        )
    }

    /// Delivers `event` as the answer to the oldest Copy Doc request.
    fn answer_copy_doc_request(state: &mut ShellState, event: BridgeEvent) {
        let request_id = state.copy_doc_requests[0].0;
        state.apply_bridge_event(BridgeEvent::Reply {
            request_id,
            event: Box::new(event),
        });
    }

    fn mirror_synced(mirror: ReadOnlyMirror, force_copy_sync: bool) -> BridgeEvent {
        BridgeEvent::MirrorSynced {
            mirror,
            ws_live: true,
            command_registry: None,
            snapshots: None,
            force_copy_sync,
            transcript_cut_request_id: None,
        }
    }

    fn projects_updated(active_mirror: Option<ReadOnlyMirror>) -> BridgeEvent {
        BridgeEvent::ProjectsUpdated {
            recent_projects: Vec::new(),
            active_mirror,
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        }
    }

    fn connected(active_mirror: Option<ReadOnlyMirror>) -> BridgeEvent {
        BridgeEvent::Connected {
            pid: 2,
            port: 7778,
            recent_projects: Vec::new(),
            active_mirror,
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        }
    }

    const UNIT_TEST_DIR: &str = "/tmp/zonda-shell-unit-test";
    const SNAPSHOT_ID: &str = "snap-0123456789abcdef";

    /// Text typed this frame, which `poll` has not copied into the editor state yet.
    fn type_copy(state: &mut ShellState, text: &str) {
        state.copy_doc_edit.text = text.to_string();
        state.copy_doc_edit_pending_sync = true;
    }

    fn restore_is_allowed(state: &mut ShellState, rec: &mut TestBridgeRecorder) -> bool {
        let _ = rec.drain_commands();
        state.trigger_restore_time_travel_snapshot(SNAPSHOT_ID.to_string());
        let sent = rec
            .drain_commands()
            .iter()
            .any(|cmd| matches!(cmd, BridgeCommand::RestoreSnapshot { .. }));
        assert_eq!(sent, state.time_travel.error().is_none());
        state.restore_in_flight = false;
        sent
    }

    fn turn_undo_is_allowed(state: &mut ShellState, rec: &mut TestBridgeRecorder) -> bool {
        let mut thread = make_test_thread(
            Path::new(UNIT_TEST_DIR),
            "thread-undo",
            ChatAgentProfile::Mock,
        );
        thread.turns.push(
            serde_json::from_value(serde_json::json!({
                "turn_id": "turn-1",
                "turn_index": 1,
                "prompt": "Edit",
                "assistant_text": "Done",
                "status": "completed",
                "started_at": "2026-12-15T00:00:00Z",
                "snapshot_link": {
                    "pre_snapshot_id": "snap-0123456789abcdef",
                    "post_snapshot_id": "snap-fedcba9876543210",
                    "pre_revision": 1,
                    "post_revision": 2,
                },
            }))
            .expect("turn"),
        );
        state.chat.select_loaded_thread(thread);
        let _ = rec.drain_commands();
        state.chat_undo_turn("thread-undo".to_string(), "turn-1".to_string());
        let sent = rec
            .drain_commands()
            .iter()
            .any(|cmd| matches!(cmd, BridgeCommand::UndoChatTurn { .. }));
        state.restore_in_flight = false;
        sent
    }

    #[test]
    fn project_switches_and_reconnects_keep_text_typed_in_the_same_frame() {
        let a = build_test_mirror(1, "Initial", "Script", false);
        let b = altered_mirror(&a, "/tmp/zonda-shell-unit-test-b", |p| {
            p.title = "Project B".to_string();
        });
        for switch in [projects_updated, connected] {
            for other in [Some(b.clone()), None] {
                let (mut state, _rec) = build_test_shell("en", a.clone());
                type_copy(&mut state, "Typed in A");
                state.apply_bridge_event(switch(other.clone()));
                let shown = other.as_ref().map_or("", |_| "Initial");
                assert_eq!(state.copy_doc_edit.text, shown);
                assert!(!state.copy_doc_editor.is_dirty());
                let listed = state.copy_doc_editor.recoverable_drafts();
                assert_eq!(listed.len(), 1);
                assert_eq!(listed[0].text, "Typed in A");
                assert!(view_recoverable_drafts(&state).is_some());

                state.apply_bridge_event(switch(Some(a.clone())));
                assert_eq!(state.copy_doc_edit.text, "Typed in A");
                assert!(state.copy_doc_editor.is_dirty());
                assert!(view_recoverable_drafts(&state).is_none());
            }
        }
    }

    const DIR_B: &str = "/tmp/zonda-shell-unit-test-b";

    /// Two Projects that share every ID, as a duplicated Project folder does.
    fn projects_a_and_b() -> (ReadOnlyMirror, ReadOnlyMirror) {
        let a = build_test_mirror(1, "Initial", "Script", false);
        let b = altered_mirror(&a, DIR_B, |p| p.title = "Project B".to_string());
        (a, b)
    }

    /// The one command that names a Project among those sent since the last call.
    fn sent_edit(rec: &mut TestBridgeRecorder) -> Option<BridgeCommand> {
        let mut edits = rec.drain_commands();
        edits.retain(|cmd| cmd.project_dir().is_some());
        assert!(edits.len() <= 1, "got {edits:?}");
        edits.pop()
    }

    fn recent_project(path: &str, title: &str) -> RegistryEntry {
        serde_json::from_value(serde_json::json!({
            "path": path,
            "title": title,
            "last_opened": "2026-12-15T00:00:00Z",
        }))
        .expect("recent project")
    }

    fn refused(command: BridgeCommand) -> BridgeEvent {
        BridgeEvent::EditRefused {
            command: Box::new(command),
        }
    }

    #[test]
    fn a_save_refused_after_a_switch_is_shown_and_stays_a_draft_of_its_project() {
        for (locale, saying) in [("en", "Not saved"), ("es", "No se guardó")] {
            let (a, b) = projects_a_and_b();
            let (mut state, mut rec) = build_test_shell(locale, a.clone());

            // Project B was clicked, but A is still on screen.
            state.trigger_switch_project(PathBuf::from(DIR_B));
            type_copy(&mut state, "Typed in A");
            state.trigger_save_copy_doc();
            let save = sent_edit(&mut rec).expect("save");
            assert_eq!(save.project_dir(), Some(Path::new(UNIT_TEST_DIR)));
            let request_id = state.copy_doc_requests[0].0;

            state.apply_bridge_event(projects_updated(Some(b.clone())));
            type_copy(&mut state, "Typed in B");
            state.trigger_save_copy_doc();
            let save_b = sent_edit(&mut rec).expect("save in B");
            assert_eq!(save_b.project_dir(), Some(Path::new(DIR_B)));

            state.apply_bridge_event(BridgeEvent::Reply {
                request_id,
                event: Box::new(refused(save)),
            });
            let banner = state.error_banner.clone().expect("visible message");
            assert!(banner.contains(saying), "got {banner}");
            assert!(banner.contains("zonda-shell-unit-test"), "got {banner}");
            // B's own save is still waiting for its answer, and its text is untouched.
            assert_eq!(state.copy_doc_requests.len(), 1);
            assert!(state.pending_copy_notice.is_some());
            assert_eq!(state.copy_doc_edit.text, "Typed in B");
            let listed = state.copy_doc_editor.recoverable_drafts();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].text, "Typed in A");

            // The list refresh that follows an agent's switch does not hide the message.
            state.apply_bridge_event(projects_updated(Some(b)));
            assert_eq!(state.error_banner.as_ref(), Some(&banner));

            state.apply_bridge_event(projects_updated(Some(a)));
            assert_eq!(state.copy_doc_edit.text, "Typed in A");
            assert!(state.copy_doc_editor.is_dirty());
        }
    }

    #[test]
    fn undo_and_redo_name_the_project_on_screen_and_a_refusal_names_it_by_title() {
        for trigger in [
            ShellState::trigger_undo_action,
            ShellState::trigger_redo_action,
            ShellState::transcript_dispatch_undo,
        ] {
            let (a, b) = projects_a_and_b();
            let (mut state, mut rec) = build_test_shell("en", a);
            state.trigger_switch_project(PathBuf::from(DIR_B));
            trigger(&mut state);
            let edit = sent_edit(&mut rec).expect("undo or redo");
            assert_eq!(edit.project_dir(), Some(Path::new(UNIT_TEST_DIR)));

            let mut switched = projects_updated(Some(b));
            if let BridgeEvent::ProjectsUpdated { recent_projects, .. } = &mut switched {
                recent_projects.push(recent_project(UNIT_TEST_DIR, "Spring Launch"));
            }
            state.apply_bridge_event(switched);
            state.apply_bridge_event(refused(edit));
            let banner = state.error_banner.as_deref().expect("visible message");
            assert!(banner.contains("Spring Launch"), "got {banner}");
            assert!(!state.transcript_undo_pending);

            trigger(&mut state);
            let edit = sent_edit(&mut rec).expect("undo or redo in B");
            assert_eq!(edit.project_dir(), Some(Path::new(DIR_B)));
        }
    }

    /// Edits as the user makes them, one per button of [`edits_view`].
    const EDITS: [fn(&mut ShellState); 10] = [
        ShellState::trigger_save_copy_doc,
        ShellState::trigger_undo_action,
        ShellState::trigger_redo_action,
        ShellState::trigger_create_copy_doc,
        ShellState::trigger_create_time_travel_checkpoint,
        |s| s.trigger_apply_brand_kit("brand-kit".to_string()),
        |s| s.trigger_cancel_media_job("job-1".to_string()),
        |s| s.trigger_toggle_skill("hook-writer".to_string()),
        ShellState::revert_copy_doc_draft,
        ShellState::trigger_timeline_split,
    ];

    fn edits_view(s: &ShellState, _cx: &mut Cx<ShellState>) -> El {
        let _ = s.view_rebuilds.record_rebuild();
        EDITS.iter().enumerate().fold(col(), |list, (idx, edit)| {
            list.child(
                el().key(format!("edit-{idx}"))
                    .w(20.0)
                    .h(20.0)
                    .on_press(move |s: &mut ShellState, _tx: &mut Tx| edit(s)),
            )
        })
    }

    /// Runs `state` in real Rune frames, with the shell's own `poll` and `on_key`.
    fn run_in_frames(
        state: ShellState,
        view: fn(&ShellState, &mut Cx<ShellState>) -> El,
    ) -> rune::Runtime<ShellState> {
        let spec = AppSpec {
            poll: Some(poll),
            on_key: Some(on_key),
            ..AppSpec::without_init("Test", (WINDOW_W, WINDOW_H), view)
        };
        let mut rt = App::new_with(spec, move || state)
            .headless_runtime((WINDOW_W, WINDOW_H), rune::Env::default());
        rt.frame(0.0);
        rt.frame(0.1);
        rt
    }

    fn skills_with_hook_writer(disabled_by_project: Option<bool>) -> SkillsCatalog {
        SkillsCatalog {
            skills: vec![SkillItem {
                id: "hook-writer".to_string(),
                name: "Hook Writer".to_string(),
                description: None,
                source: SkillProvenance::Builtin,
                enabled: disabled_by_project != Some(true),
                disabled_by_global: false,
                disabled_by_project,
                localized: BTreeMap::new(),
            }],
            warning_count: 0,
        }
    }

    fn switch_to(mirror: ReadOnlyMirror, skills: SkillsCatalog) -> BridgeEvent {
        let mut event = projects_updated(Some(mirror));
        if let BridgeEvent::ProjectsUpdated { skills_catalog, .. } = &mut event {
            *skills_catalog = Some(skills);
        }
        event
    }

    #[test]
    fn input_in_the_frame_that_applies_a_switch_still_belongs_to_the_project_on_screen() {
        let (a, b) = projects_a_and_b();
        for idx in 0..EDITS.len() {
            let (mut state, mut rec) = build_test_shell("en", b.clone());
            type_copy(&mut state, "Older draft in B");
            // Project A overrides the Skill, and Project B does not.
            state.apply_bridge_event(switch_to(a.clone(), skills_with_hook_writer(Some(true))));
            type_copy(&mut state, "Typed in A");
            let mut rt = run_in_frames(state, edits_view);
            assert!(sent_edit(&mut rec).is_none());

            rec.push_event(switch_to(b.clone(), skills_with_hook_writer(None)));
            let (x, y) = rt.find(&format!("edit-{idx}")).expect("edit button");
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.1);

            let sent = sent_edit(&mut rec);
            match idx {
                8 | 9 => assert!(sent.is_none(), "edit {idx} sent {sent:?}"),
                _ => {
                    let sent = sent.expect("edit of A");
                    assert_eq!(sent.project_dir(), Some(Path::new(UNIT_TEST_DIR)), "{sent:?}");
                    if let BridgeCommand::ToggleSkill { enabled, scope, .. } = sent {
                        assert_eq!((enabled, scope), (true, SkillToggleScope::Project));
                    }
                }
            }
            // The switch is applied in that same frame, and B is as the user left it.
            let state = &rt.state;
            assert_eq!(
                state.active_mirror.as_ref().map(|m| m.project_dir()),
                Some(Path::new(DIR_B))
            );
            assert_eq!(state.copy_doc_edit.text, "Older draft in B", "edit {idx}");
            assert!(state.copy_doc_editor.is_dirty());
            assert!(state.copy_doc_requests.is_empty());
            let listed = state.copy_doc_editor.recoverable_drafts();
            let kept: Vec<_> = listed.iter().map(|draft| draft.text.as_str()).collect();
            let expected: &[&str] = if idx == 8 { &[] } else { &["Typed in A"] };
            assert_eq!(kept, expected, "edit {idx}");

            // From the next frame on, the same button edits B.
            rt.click("edit-0");
            let save = sent_edit(&mut rec).expect("save in B");
            assert_eq!(save.project_dir(), Some(Path::new(DIR_B)));
        }
    }

    #[test]
    fn text_typed_in_the_frame_that_applies_a_switch_stays_in_its_project() {
        let (a, b) = projects_a_and_b();
        let (mut state, mut rec) = build_test_shell("en", a);
        state.layout.selection_mut().active_chat_tab = ChatPaneTab::CopyDoc;
        let mut rt = run_in_frames(state, view);
        rt.click(COPY_DOC_EDITOR_INPUT_KEY);
        rt.frame(0.1);
        let _ = rec.drain_commands();

        rec.push_event(projects_updated(Some(b)));
        rt.key(KeyEvent {
            key: Key::Text("x".to_string()),
            mods: Mods::default(),
        });
        rt.frame(0.1);
        assert_eq!(rt.state.copy_doc_edit.text, "Initial");
        assert!(!rt.state.copy_doc_editor.is_dirty());
        let listed = rt.state.copy_doc_editor.recoverable_drafts();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].text.replace('x', ""), "Initial");
        assert_eq!(listed[0].text.len(), "Initial".len() + 1);
    }

    #[test]
    fn a_switch_is_applied_without_input_and_waits_for_input_that_arrives_after_a_lone_poll() {
        let (a, b) = projects_a_and_b();
        let project = |rt: &rune::Runtime<ShellState>| {
            rt.state
                .active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf())
        };
        let (state, rec) = build_test_shell("en", a.clone());
        let mut rt = run_in_frames(state, edits_view);
        rec.push_event(projects_updated(Some(b.clone())));
        rt.frame(0.1);
        assert_eq!(project(&rt), Some(PathBuf::from(DIR_B)), "in the same frame");

        // A hidden window is only polled, each time at a later clock.
        let (mut state, rec) = build_test_shell("en", a);
        rec.push_event(projects_updated(Some(b)));
        poll(&mut state, 1.0, &mut Tx::default());
        assert!(state.held_switch_at.is_some());
        poll(&mut state, 2.0, &mut Tx::default());
        assert!(state.held_switch_at.is_none());
        assert_eq!(
            state.active_mirror.as_ref().map(|m| m.project_dir()),
            Some(Path::new(DIR_B))
        );
    }

    #[test]
    fn an_undo_refused_after_a_save_does_not_hide_where_the_text_went() {
        for (reverted, saying) in [(false, "Not saved"), (true, "Not applied")] {
            let (a, b) = projects_a_and_b();
            let (mut state, mut rec) = build_test_shell("en", a);
            type_copy(&mut state, "Typed in A");
            state.trigger_save_copy_doc();
            let save = sent_edit(&mut rec).expect("save");
            state.trigger_undo_action();
            let undo = sent_edit(&mut rec).expect("undo");
            if reverted {
                state.revert_copy_doc_draft();
            }
            state.apply_bridge_event(projects_updated(Some(b)));
            assert_eq!(
                state.copy_doc_editor.recoverable_drafts().is_empty(),
                reverted
            );
            state.apply_bridge_event(refused(save));
            state.apply_bridge_event(refused(undo));
            let banner = state.error_banner.as_deref().expect("visible message");
            assert!(banner.contains(saying), "got {banner}");
        }
    }

    #[test]
    fn the_refusal_goes_when_its_project_is_open_again_but_not_before_it_was_seen() {
        for seen in [true, false] {
            let (a, b) = projects_a_and_b();
            let (mut state, mut rec) = build_test_shell("en", a.clone());
            state.trigger_undo_action();
            let undo = sent_edit(&mut rec).expect("undo");
            state.apply_bridge_event(projects_updated(Some(b)));
            state.apply_bridge_event(refused(undo));
            if seen {
                let _ = state.view_rebuilds.record_rebuild();
            }
            state.apply_bridge_event(projects_updated(Some(a.clone())));
            assert_eq!(state.error_banner.is_none(), seen);

            let _ = state.view_rebuilds.record_rebuild();
            state.apply_bridge_event(projects_updated(Some(a)));
            assert_eq!(state.error_banner, None);
        }
    }

    #[test]
    fn what_a_refused_edit_was_going_to_select_is_not_selected_in_another_project() {
        for switch in [projects_updated, connected] {
            let (a, b) = projects_a_and_b();
            let (mut state, _rec) = build_test_shell("en", a);
            state.pending_select_page_id = Some("page-2".to_string());
            state.pending_select_clip = Some(("track-1".to_string(), "clip-2".to_string()));
            state.restore_in_flight = true;
            state.apply_bridge_event(switch(Some(b)));
            assert_eq!(state.pending_select_page_id, None);
            assert_eq!(state.pending_select_clip, None);
            assert!(!state.restore_in_flight);
        }
    }

    #[test]
    fn a_refusal_names_the_folder_when_both_projects_have_the_same_title() {
        let a = build_test_mirror(1, "Initial", "Script", false);
        let b = altered_mirror(&a, DIR_B, |_| {});
        let (mut state, _rec) = build_test_shell("en", b);
        state.recent_projects = vec![recent_project(UNIT_TEST_DIR, &a.project().title)];
        state.apply_bridge_event(refused(BridgeCommand::Undo {
            project_dir: PathBuf::from(UNIT_TEST_DIR),
        }));
        let banner = state.error_banner.as_deref().expect("visible message");
        assert!(banner.contains("zonda-shell-unit-test"), "got {banner}");
    }

    #[test]
    fn a_refused_chat_prompt_goes_back_to_an_empty_composer_only() {
        for (typed_since, shown) in [("", "Make it blue"), ("Something new", "Something new")] {
            let (a, b) = projects_a_and_b();
            let (mut state, mut rec) = build_test_shell("en", a);
            state.chat_input.text = "Make it blue".to_string();
            state.chat_submit_prompt();
            let prompt = sent_edit(&mut rec).expect("prompt");
            assert_eq!(prompt.project_dir(), Some(Path::new(UNIT_TEST_DIR)));
            assert_eq!(state.chat_input.text, "");

            state.apply_bridge_event(projects_updated(Some(b)));
            state.chat_input.text = typed_since.to_string();
            state.apply_bridge_event(refused(prompt));
            assert_eq!(state.chat_input.text, shown);
            assert!(!state.chat_submit_pending);
            assert!(state.error_banner.is_some());
        }
    }

    #[test]
    fn a_draft_whose_copy_doc_was_removed_frees_restore_and_turn_undo_and_can_be_discarded_to_quit()
    {
        let mirror = build_test_mirror(1, "Initial", "Script", false);
        let (mut state, mut rec) = build_test_shell("en", mirror.clone());
        type_copy(&mut state, "Unsaved");
        assert!(!restore_is_allowed(&mut state, &mut rec));
        assert!(!turn_undo_is_allowed(&mut state, &mut rec));

        let removed = altered_mirror(&mirror, UNIT_TEST_DIR, |p| {
            let deliv = p.deliverables.get_mut("deliv-social").expect("deliverable");
            deliv.copy_docs.retain(|doc| doc.id != "copy-caption");
        });
        state.apply_bridge_event(mirror_synced(removed, false));
        assert_eq!(state.copy_doc_edit.text, "Script");
        assert!(restore_is_allowed(&mut state, &mut rec));
        assert!(turn_undo_is_allowed(&mut state, &mut rec));

        // The blocked quit opens the pane that holds the only way out.
        state.layout.selection_mut().active_chat_tab = ChatPaneTab::Chat;
        assert!(state.unsaved_copy_doc_blocks_update_quit());
        assert!(state.error_banner.is_some());
        assert_eq!(
            state.layout.selection().active_chat_tab,
            ChatPaneTab::CopyDoc
        );
        let draft = state.copy_doc_editor.recoverable_drafts().remove(0);
        assert!(state.copy_doc_editor.discard_recoverable_draft(draft.id));
        assert!(!state.unsaved_copy_doc_blocks_update_quit());
    }

    #[test]
    fn a_blocked_restore_turn_undo_or_quit_brings_up_the_draft_in_the_way() {
        let mirror = altered_mirror(
            &build_test_mirror(1, "Initial", "Script", true),
            UNIT_TEST_DIR,
            |p| {
                let mut empty = p.deliverables["deliv-social"].clone();
                empty.id = "deliv-empty".to_string();
                empty.copy_docs.clear();
                p.deliverables.insert(empty.id.clone(), empty);
            },
        );
        let blocked: [fn(&mut ShellState, &mut TestBridgeRecorder) -> bool; 3] = [
            |state, rec| !restore_is_allowed(state, rec),
            |state, rec| !turn_undo_is_allowed(state, rec),
            |state, _| state.unsaved_copy_doc_blocks_update_quit(),
        ];
        for is_blocked in blocked {
            let (mut state, mut rec) = build_test_shell("en", mirror.clone());
            state.select_deliverable("deliv-social".to_string());
            state.select_copy_doc_tab("copy-script".to_string());
            type_copy(&mut state, "Unsaved script");
            state.select_deliverable("deliv-empty".to_string());
            assert_eq!(state.copy_doc_edit.text, "");

            assert!(is_blocked(&mut state, &mut rec));
            assert_eq!(state.copy_doc_edit.text, "Unsaved script");
            assert_eq!(
                state.layout.selection().selected_deliverable_id.as_deref(),
                Some("deliv-social")
            );
            assert_eq!(
                state.layout.selection().active_chat_tab,
                ChatPaneTab::CopyDoc
            );

            // The draft is open, but another tab covers it.
            state.layout.selection_mut().active_chat_tab = ChatPaneTab::Chat;
            assert!(is_blocked(&mut state, &mut rec));
            assert_eq!(
                state.layout.selection().active_chat_tab,
                ChatPaneTab::CopyDoc
            );

            // An inpaint mask is unsaved work too: a refused action must not close it.
            state.select_deliverable("deliv-empty".to_string());
            state
                .inpaint_mask
                .enter_for_selected_layer(&image_layer_project(), "comp", "page", "layer")
                .expect("mask");
            state.inpaint_prompt_edit.text = "Remove the lamp".to_string();
            assert!(is_blocked(&mut state, &mut rec));
            assert!(state.inpaint_mask.is_active());
            assert_eq!(state.inpaint_prompt_edit.text, "Remove the lamp");
            state.cancel_inpaint_mask_overlay();

            assert!(is_blocked(&mut state, &mut rec));
            state.revert_copy_doc_draft();
            assert!(!is_blocked(&mut state, &mut rec));
        }
    }

    fn image_layer_project() -> Project {
        let mut project = Project::new("Mask", "en").expect("project");
        project.compositions.insert(
            "comp".to_string(),
            zonda_doc::Composition {
                id: "comp".to_string(),
                name: "Canvas".to_string(),
                body: zonda_doc::CompositionKind::Static {
                    pages: vec![zonda_doc::Page {
                        id: "page".to_string(),
                        name: "Page".to_string(),
                        width: 320,
                        height: 240,
                        background: zonda_doc::ColorRgba::from_u8(0, 0, 0, 255),
                        layers: vec![zonda_doc::Layer {
                            id: "layer".to_string(),
                            name: "Photo".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: zonda_doc::Transform2D {
                                x: 0.0,
                                y: 0.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                            content: zonda_doc::LayerKind::Image {
                                media_id: "photo".to_string(),
                            },
                        }],
                    }],
                },
            },
        );
        project
    }

    const MASK_DIR: &str = "/tmp/zonda-shell-mask-a";
    const PROMPT: &str = "a red kite";

    /// Two Pages. The first has the Image Layers `photo` and `logo` (on top).
    fn photo_mirror(dir: &str, photo_media: &str) -> ReadOnlyMirror {
        let mut project = Project::new("Photos", "2026-12-22T00:00:00Z").expect("project");
        for id in ["media-a", "media-b"] {
            project.media.insert(
                id.to_string(),
                zonda_doc::SmartMedia {
                    id: id.to_string(),
                    kind: zonda_doc::MediaKind::Image,
                    storage: zonda_doc::MediaStorage::CopiedAsset,
                    asset_path: format!("assets/{id}.png"),
                    sha256: "0".repeat(64),
                    size_bytes: 128,
                    width: 100,
                    height: 80,
                    duration: None,
                },
            );
        }
        let image = |id: &str, media_id: &str, y: f32| {
            let mut layer = make_text_layer(id, id, 160.0, y);
            layer.content = LayerKind::Image {
                media_id: media_id.to_string(),
            };
            layer
        };
        let page = |id: &str, layers| Page {
            id: id.to_string(),
            name: id.to_string(),
            width: 320,
            height: 240,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            layers,
        };
        project.compositions.insert(
            "comp".to_string(),
            Composition {
                id: "comp".to_string(),
                name: "Deck".to_string(),
                body: CompositionKind::Static {
                    pages: vec![
                        page(
                            "page-1",
                            vec![
                                image("photo", photo_media, 60.0),
                                image("logo", "media-b", 180.0),
                            ],
                        ),
                        page("page-2", vec![image("other", "media-a", 60.0)]),
                    ],
                },
            },
        );
        project.deliverables.insert(
            "deliv".to_string(),
            Deliverable {
                id: "deliv".to_string(),
                name: "Deck".to_string(),
                composition_id: "comp".to_string(),
                format: ExportFormat::Png,
                width: 320,
                height: 240,
                copy_docs: Vec::new(),
            },
        );
        ReadOnlyMirror::from_parts(PathBuf::from(dir), 1, project)
    }

    fn uv(x: f32, y: f32) -> zonda_proto::NormalizedMaskPoint {
        zonda_proto::NormalizedMaskPoint { x, y }
    }

    /// A shell that has sent a mask of `photo` with [`PROMPT`] and waits for the answer.
    fn shell_waiting_for_inpaint(locale: &str) -> (ShellState, TestBridgeRecorder, BridgeCommand) {
        let (mut state, mut rec) = build_test_shell(locale, photo_mirror(MASK_DIR, "media-a"));
        state.headless = false;
        state.refresh_active_canvas();
        state.select_layer_from_tree("page-1".to_string(), "photo".to_string());
        state.enter_inpaint_mask_overlay();
        state.inpaint_mask.begin_drag(uv(0.1, 0.1));
        state.inpaint_mask.update_drag(uv(0.6, 0.7));
        state.inpaint_mask.end_drag();
        state.inpaint_prompt_edit.text = PROMPT.to_string();
        let _ = rec.drain_commands();
        state.submit_inpaint_mask_edit(true);
        let mut sent = rec.drain_commands();
        assert_eq!(sent.len(), 1);
        let command = sent.remove(0);
        assert!(matches!(command, BridgeCommand::StartInpaintEdit { .. }));
        assert!(state.inpaint_mask.is_waiting());
        (state, rec, command)
    }

    /// Answers the last tracked request.
    fn answer_inpaint(state: &mut ShellState, event: BridgeEvent) {
        state.apply_bridge_event(BridgeEvent::Reply {
            request_id: state.next_tracked_request_id - 1,
            event: Box::new(event),
        });
    }

    fn inpaint_failed() -> BridgeEvent {
        BridgeEvent::ActionError {
            kind: BridgeActionErrorKind::MediaJob,
            reason: "no tool".to_string(),
        }
    }

    fn inpaint_started() -> BridgeEvent {
        BridgeEvent::MediaJobUpdated {
            job: crate::daemon::MediaJobRecord {
                job_id: "job-1".to_string(),
                project_dir: MASK_DIR.to_string(),
                tool_id: "user.inpaint".to_string(),
                tool_kind: "inpaint_edit".to_string(),
                backend_kind: "subprocess".to_string(),
                state: crate::daemon::MediaJobState::Running { progress: 0.0 },
                created_at: "2026-12-22T00:00:00Z".to_string(),
                updated_at: "2026-12-22T00:00:00Z".to_string(),
            },
        }
    }

    /// The mask and prompt of [`shell_waiting_for_inpaint`] are on screen and can be sent again.
    fn assert_mask_is_editable(state: &ShellState) {
        assert!(state.inpaint_mask.is_active());
        assert!(!state.inpaint_mask.is_waiting());
        assert_eq!(state.inpaint_mask.target_layer_id(), Some("photo"));
        assert_eq!(state.inpaint_mask.rects().len(), 1);
        assert_eq!(state.inpaint_prompt_edit.text, PROMPT);
        assert_eq!(state.selected_static_layer_id(), Some("photo"));
    }

    #[test]
    fn a_sent_mask_waits_for_the_answer_and_closes_only_when_the_job_starts() {
        let (mut state, mut rec, _) = shell_waiting_for_inpaint("en");
        // Sent once, and what is on screen stays what was sent.
        state.submit_inpaint_mask_edit(true);
        assert!(rec.drain_commands().is_empty());
        state.inpaint_mask.begin_drag(uv(0.2, 0.2));
        state.inpaint_mask.update_drag(uv(0.9, 0.9));
        state.inpaint_mask.end_drag();
        assert_eq!(state.inpaint_mask.rects().len(), 1);

        // An answer to something else is not about the mask.
        state.apply_bridge_event(BridgeEvent::Reply {
            request_id: 999,
            event: Box::new(inpaint_started()),
        });
        assert!(state.inpaint_mask.is_waiting());

        answer_inpaint(&mut state, inpaint_failed());
        assert!(state.error_banner.is_some());
        assert_mask_is_editable(&state);

        state.submit_inpaint_mask_edit(true);
        assert_eq!(rec.drain_commands().len(), 1);
        answer_inpaint(&mut state, inpaint_started());
        assert!(!state.inpaint_mask.is_active());
        assert_eq!(state.inpaint_prompt_edit.text, "");
        state.enter_inpaint_mask_overlay();
        assert!(!state.inpaint_mask.has_mask(), "a new mask starts empty");
    }

    #[test]
    fn a_lost_connection_gives_the_mask_back() {
        let (mut state, _rec, _) = shell_waiting_for_inpaint("en");
        let lost = || BridgeEvent::Disconnected {
            reason: "gone".to_string(),
        };
        state.apply_bridge_event(lost());
        answer_inpaint(&mut state, lost());
        assert_mask_is_editable(&state);
        state.apply_bridge_event(connected(Some(photo_mirror(MASK_DIR, "media-a"))));
        assert_mask_is_editable(&state);
    }

    #[test]
    fn a_mask_refused_after_a_project_switch_waits_in_its_own_project() {
        // A copy of the Project: every ID is the same.
        let copy = photo_mirror("/tmp/zonda-shell-mask-b", "media-a");
        for (locale, saying) in [("en", "Your mask is kept"), ("es", "Tu máscara se conserva")] {
            for switch in [projects_updated, connected] {
                let (mut state, mut rec, command) = shell_waiting_for_inpaint(locale);
                state.apply_bridge_event(switch(Some(copy.clone())));
                assert!(!state.inpaint_mask.is_active(), "shown over another Project");
                answer_inpaint(&mut state, refused(command));
                assert!(!state.inpaint_mask.is_active(), "shown over another Project");
                let banner = state.error_banner.clone().expect("banner");
                assert!(banner.contains(saying), "{banner}");

                // Mask mode on the same Layer of the copy starts empty.
                state.select_layer_from_tree("page-1".to_string(), "photo".to_string());
                state.enter_inpaint_mask_overlay();
                assert!(!state.inpaint_mask.has_mask());
                state.discard_inpaint_mask_overlay();

                state.apply_bridge_event(switch(Some(photo_mirror(MASK_DIR, "media-a"))));
                assert_mask_is_editable(&state);
                let _ = rec.drain_commands();
                state.submit_inpaint_mask_edit(true);
                let sent = rec.drain_commands();
                assert_eq!(sent[0].project_dir(), Some(Path::new(MASK_DIR)));
            }
        }
    }

    #[test]
    fn a_kept_mask_never_moves_to_another_image() {
        let original = || photo_mirror(MASK_DIR, "media-a");
        let relinked = altered_mirror(&original(), MASK_DIR, |project| {
            let media = project.media.get_mut("media-a").expect("media");
            media.sha256 = "1".repeat(64);
        });
        for changed in [photo_mirror(MASK_DIR, "media-b"), relinked] {
            // Kept while its Project was closed.
            let (mut state, _rec, command) = shell_waiting_for_inpaint("en");
            state.apply_bridge_event(projects_updated(None));
            answer_inpaint(&mut state, refused(command));
            state.apply_bridge_event(projects_updated(Some(changed.clone())));
            assert!(!state.inpaint_mask.is_active());
            state.select_layer_from_tree("page-1".to_string(), "photo".to_string());
            state.enter_inpaint_mask_overlay();
            assert!(!state.inpaint_mask.has_mask());
            state.discard_inpaint_mask_overlay();

            // The image changes under the open overlay, then Undo brings it back.
            let (mut state, _rec, _) = shell_waiting_for_inpaint("en");
            answer_inpaint(&mut state, inpaint_failed());
            state.inpaint_mask.begin_drag(uv(0.5, 0.5));
            state.inpaint_mask.update_drag(uv(0.9, 0.9));
            state.apply_bridge_event(mirror_synced(changed, false));
            assert!(!state.inpaint_mask.is_active());
            state.apply_bridge_event(mirror_synced(original(), false));
            state.enter_inpaint_mask_overlay();
            assert_mask_is_editable(&state);
            assert_eq!(state.inpaint_mask.active_rect_preview(), None);
        }
    }

    #[test]
    fn a_failed_mask_returns_when_its_layer_is_unlocked() {
        let (mut state, _rec, _) = shell_waiting_for_inpaint("en");
        answer_inpaint(&mut state, inpaint_failed());
        let locked = altered_mirror(&photo_mirror(MASK_DIR, "media-a"), MASK_DIR, |project| {
            if let Some(comp) = project.compositions.get_mut("comp")
                && let CompositionKind::Static { pages } = &mut comp.body
            {
                pages[0].layers[0].locked = true;
            }
        });
        state.apply_bridge_event(mirror_synced(locked, false));
        assert!(!state.inpaint_mask.is_active());
        state.apply_bridge_event(mirror_synced(photo_mirror(MASK_DIR, "media-a"), false));
        assert_mask_is_editable(&state);
    }

    #[test]
    fn a_kept_mask_returns_together_with_an_unsaved_copy_draft() {
        let mirror = |dir: &str| {
            let copy_docs = build_test_mirror(1, "Initial", "Script", false);
            let mut project = photo_mirror(dir, "media-a").project().clone();
            project.deliverables.get_mut("deliv").expect("deliverable").copy_docs =
                copy_docs.project().deliverables["deliv-social"].copy_docs.clone();
            ReadOnlyMirror::from_parts_with_copy_docs(
                PathBuf::from(dir),
                1,
                project,
                copy_docs.copy_docs().clone(),
            )
        };
        let (mut state, _rec, command) = shell_waiting_for_inpaint("en");
        state.apply_bridge_event(mirror_synced(mirror(MASK_DIR), false));
        state.select_copy_doc_tab("copy-script".to_string());
        type_copy(&mut state, "Unsaved script");
        state.apply_bridge_event(projects_updated(Some(mirror("/tmp/zonda-shell-mask-b"))));
        answer_inpaint(&mut state, refused(command));
        state.apply_bridge_event(projects_updated(Some(mirror(MASK_DIR))));
        assert_eq!(state.copy_doc_edit.text, "Unsaved script");
        assert_mask_is_editable(&state);
    }

    #[test]
    fn a_mask_that_fails_after_the_user_left_comes_back_with_its_page_or_layer() {
        // Another Page: the mask returns with its own Page.
        let (mut state, _rec, _) = shell_waiting_for_inpaint("en");
        state.select_slide_page("page-2".to_string());
        assert!(!state.inpaint_mask.is_active());
        answer_inpaint(&mut state, inpaint_failed());
        assert!(!state.inpaint_mask.is_active());
        state.select_slide_page("page-1".to_string());
        assert_mask_is_editable(&state);

        // Another Layer: the failure does not take the selection away.
        let (mut state, _rec, _) = shell_waiting_for_inpaint("en");
        state.select_layer_from_tree("page-1".to_string(), "logo".to_string());
        answer_inpaint(&mut state, inpaint_failed());
        state.refresh_active_canvas();
        assert!(!state.inpaint_mask.is_active());
        assert_eq!(state.selected_static_layer_id(), Some("logo"));
        state.select_layer_from_tree("page-1".to_string(), "photo".to_string());
        state.enter_inpaint_mask_overlay();
        assert_mask_is_editable(&state);

        // Another Layer of its Page, chosen from a third place: that Layer wins.
        let (mut state, _rec, _) = shell_waiting_for_inpaint("en");
        state.select_slide_page("page-2".to_string());
        answer_inpaint(&mut state, inpaint_failed());
        state.select_layer_from_tree("page-1".to_string(), "logo".to_string());
        assert!(!state.inpaint_mask.is_active());
        assert_eq!(state.selected_static_layer_id(), Some("logo"));
        state.select_slide_page("page-2".to_string());
        state.select_layer_from_tree("page-1".to_string(), "photo".to_string());
        assert_mask_is_editable(&state);

        // Turn compare covers the canvas, so the mask stays away until it is asked for.
        state.select_slide_page("page-2".to_string());
        assert!(state.turn_compare.toggle_turn(
            "thread".to_string(),
            "turn".to_string(),
            serde_json::from_value(serde_json::json!({
                "pre_snapshot_id": SNAPSHOT_ID,
                "post_snapshot_id": "snap-fedcba9876543210",
                "pre_revision": 1,
                "post_revision": 2,
            }))
            .expect("link"),
        ));
        state.select_slide_page("page-1".to_string());
        assert!(state.turn_compare.is_active());
        assert!(!state.inpaint_mask.is_active());
        state.select_layer_from_tree("page-1".to_string(), "photo".to_string());
        state.enter_inpaint_mask_overlay();
        assert!(!state.turn_compare.is_active());
        assert_mask_is_editable(&state);

        // Started in the meantime: nothing to come back to.
        let (mut state, _rec, _) = shell_waiting_for_inpaint("en");
        state.select_slide_page("page-2".to_string());
        answer_inpaint(&mut state, inpaint_started());
        state.select_slide_page("page-1".to_string());
        assert!(!state.inpaint_mask.is_active());
    }

    #[test]
    fn a_discarded_mask_does_not_come_back() {
        let (mut state, _rec, _) = shell_waiting_for_inpaint("en");
        state.discard_inpaint_mask_overlay();
        answer_inpaint(&mut state, inpaint_failed());
        assert!(!state.inpaint_mask.is_active());
        state.select_slide_page("page-2".to_string());
        state.select_slide_page("page-1".to_string());
        assert!(!state.inpaint_mask.is_active());
    }

    #[test]
    fn choosing_the_open_slide_keeps_the_selection_zoom_and_mask() {
        let (mut state, _rec) = build_test_shell("en", photo_mirror(MASK_DIR, "media-a"));
        state.refresh_active_canvas();
        state.select_layer_from_tree("page-1".to_string(), "photo".to_string());
        state.canvas_zoom = 2.0;
        state.canvas_pan = [12.0, -8.0];
        state.enter_inpaint_mask_overlay();
        for choose in [
            (|state| state.select_slide_page("page-1".to_string())) as fn(&mut ShellState),
            |state| state.choose_deliverable("deliv".to_string()),
        ] {
            choose(&mut state);
            assert!(state.inpaint_mask.is_active());
            assert_eq!(state.selected_static_layer_id(), Some("photo"));
            assert_eq!((state.canvas_zoom, state.canvas_pan), (2.0, [12.0, -8.0]));
        }
        state.select_slide_page("page-2".to_string());
        assert!(!state.inpaint_mask.is_active());
        assert_eq!(state.selected_static_layer_id(), None);
        assert_eq!((state.canvas_zoom, state.canvas_pan), (1.0, [0.0, 0.0]));
    }

    #[test]
    fn the_inspector_keeps_a_locked_layer_until_it_or_its_page_is_gone() {
        let edited = |edit: fn(&mut Vec<Layer>)| {
            altered_mirror(&photo_mirror(MASK_DIR, "media-a"), MASK_DIR, |project| {
                if let Some(comp) = project.compositions.get_mut("comp")
                    && let CompositionKind::Static { pages } = &mut comp.body
                {
                    edit(&mut pages[0].layers);
                }
            })
        };
        let locked = edited(|layers| layers[0].locked = true);
        let (mut state, _rec) = build_test_shell("en", photo_mirror(MASK_DIR, "media-a"));
        state.refresh_active_canvas();
        state.select_layer_from_tree("page-1".to_string(), "photo".to_string());
        let selection = |state: &ShellState| {
            (
                state.selected_static_layer_id().map(str::to_string),
                state.canvas_manipulation.selected_layer_id().is_some(),
            )
        };
        let photo = Some("photo".to_string());
        assert_eq!(selection(&state), (photo.clone(), true));
        state.apply_bridge_event(mirror_synced(locked.clone(), false));
        assert_eq!(selection(&state), (photo.clone(), false));
        state.apply_bridge_event(mirror_synced(edited(|_| {}), false));
        assert_eq!(selection(&state), (photo.clone(), true));
        state.apply_bridge_event(mirror_synced(edited(|layers| layers[0].visible = false), false));
        assert_eq!(selection(&state), (photo.clone(), false));
        state.apply_bridge_event(mirror_synced(edited(|layers| drop(layers.remove(0))), false));
        assert_eq!(selection(&state), (None, false));

        state.apply_bridge_event(mirror_synced(locked, false));
        state.select_layer_from_tree("page-1".to_string(), "photo".to_string());
        assert_eq!(selection(&state), (photo, false));
        state.select_slide_page("page-2".to_string());
        assert_eq!(selection(&state), (None, false));
    }

    #[test]
    fn coming_back_opens_the_unsaved_draft_instead_of_the_first_tab() {
        let a = altered_mirror(
            &build_test_mirror(1, "Initial", "Script", true),
            UNIT_TEST_DIR,
            |p| {
                let mut empty = p.deliverables["deliv-social"].clone();
                empty.id = "deliv-empty".to_string();
                empty.copy_docs.clear();
                p.deliverables.insert(empty.id.clone(), empty);
            },
        );
        let b = altered_mirror(&a, "/tmp/zonda-shell-unit-test-b", |_| {});

        let (mut state, _rec) = build_test_shell("en", a.clone());
        state.select_deliverable("deliv-social".to_string());
        state.select_copy_doc_tab("copy-script".to_string());
        type_copy(&mut state, "Unsaved script");
        state.select_deliverable("deliv-empty".to_string());
        state.select_deliverable("deliv-social".to_string());
        assert_eq!(state.copy_doc_edit.text, "Unsaved script");
        state.revert_copy_doc_draft();

        // The recoverable list stops showing the draft when its Project opens again, so the draft
        // itself has to be on screen, even on a Deliverable that does not open by default.
        for switch in [projects_updated, connected] {
            state.select_deliverable("deliv-zz-other".to_string());
            type_copy(&mut state, "Unsaved elsewhere");
            state.apply_bridge_event(switch(Some(b.clone())));
            state.layout.selection_mut().selected_deliverable_id = None;
            state.apply_bridge_event(switch(Some(a.clone())));
            assert!(state.copy_doc_editor.recoverable_drafts().is_empty());
            assert_eq!(state.copy_doc_edit.text, "Unsaved elsewhere");
            state.revert_copy_doc_draft();
        }
    }

    #[test]
    fn an_inserted_template_is_shown_and_the_draft_it_covers_is_kept() {
        let insert = |state: &mut ShellState| {
            state.trigger_insert_copy_template(
                "deliv-social".to_string(),
                "copy-caption".to_string(),
                "tiktok".to_string(),
                "Hook".to_string(),
            );
        };
        let assert_template_shown = |state: &ShellState| {
            assert_eq!(state.copy_doc_edit.text, "Template");
            assert!(!state.copy_doc_editor.is_dirty());
            assert!(state.copy_doc_editor.status_notice().is_some());
            let listed = state.copy_doc_editor.recoverable_drafts();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].text, "Edited template");
        };
        let inserted = build_test_mirror(1, "Template", "Script", false);

        // Inserted again over its own edited copy: the committed text does not change.
        let (mut state, _rec) = build_test_shell("en", inserted.clone());
        type_copy(&mut state, "Edited template");
        insert(&mut state);
        answer_copy_doc_request(&mut state, mirror_synced(inserted.clone(), true));
        assert_template_shown(&state);

        // Inserted again after Undo removed the doc: the daemon reuses the doc ID.
        let removed = altered_mirror(&inserted, UNIT_TEST_DIR, |p| {
            let deliv = p.deliverables.get_mut("deliv-social").expect("deliverable");
            deliv.copy_docs.clear();
        });
        let (mut state, _rec) = build_test_shell("en", inserted.clone());
        type_copy(&mut state, "Edited template");
        state.apply_bridge_event(mirror_synced(removed.clone(), true));
        insert(&mut state);
        answer_copy_doc_request(&mut state, mirror_synced(inserted.clone(), true));
        assert_template_shown(&state);

        // The same, but the user looks at another Deliverable when the answer arrives.
        let with_other = |mirror: &ReadOnlyMirror| {
            altered_mirror(mirror, UNIT_TEST_DIR, |p| {
                let mut other = p.deliverables["deliv-social"].clone();
                other.id = "deliv-other".to_string();
                other.copy_docs.clear();
                p.deliverables.insert(other.id.clone(), other);
            })
        };
        let (mut state, _rec) = build_test_shell("en", with_other(&inserted));
        state.select_deliverable("deliv-social".to_string());
        type_copy(&mut state, "Edited template");
        state.apply_bridge_event(mirror_synced(with_other(&removed), true));
        insert(&mut state);
        state.select_deliverable("deliv-other".to_string());
        answer_copy_doc_request(&mut state, mirror_synced(with_other(&inserted), true));
        assert_eq!(state.copy_doc_editor.status_notice(), None);
        state.select_deliverable("deliv-social".to_string());
        assert_eq!(state.copy_doc_edit.text, "Template");
        assert!(!state.copy_doc_editor.is_dirty());
        assert_eq!(
            state.copy_doc_editor.recoverable_drafts()[0].text,
            "Edited template"
        );
    }

    #[test]
    fn a_template_answer_only_touches_the_draft_of_its_own_doc() {
        let mirror = build_test_mirror(1, "Initial", "Script", false);
        let insert = |state: &mut ShellState| {
            state.trigger_insert_copy_template(
                "deliv-social".to_string(),
                "tiktok-hook".to_string(),
                "tiktok".to_string(),
                "Hook".to_string(),
            );
        };

        // An Undo that was already on its way is answered first, and the template then fails.
        let (mut state, _rec) = build_test_shell("en", mirror.clone());
        state.trigger_undo_action();
        type_copy(&mut state, "Unsaved caption");
        insert(&mut state);
        answer_copy_doc_request(&mut state, mirror_synced(mirror.clone(), true));
        assert_eq!(state.copy_doc_editor.status_notice(), None);
        answer_copy_doc_request(
            &mut state,
            BridgeEvent::ActionError {
                kind: BridgeActionErrorKind::InstantiateCopyTemplate,
                reason: "no such template".to_string(),
            },
        );
        assert_eq!(state.copy_doc_edit.text, "Unsaved caption");
        assert!(state.copy_doc_editor.is_dirty());
        assert!(state.copy_doc_editor.recoverable_drafts().is_empty());

        // An agent removes the target first, so the editor shows another doc's draft.
        let (mut state, _rec) = build_test_shell("en", mirror.clone());
        state.select_copy_doc_tab("copy-script".to_string());
        type_copy(&mut state, "Unsaved script");
        state.select_copy_doc_tab("copy-caption".to_string());
        insert(&mut state);
        state.apply_bridge_event(mirror_synced(
            altered_mirror(&mirror, UNIT_TEST_DIR, |p| {
                let deliv = p.deliverables.get_mut("deliv-social").expect("deliverable");
                deliv.copy_docs.remove(0);
            }),
            false,
        ));
        assert_eq!(state.copy_doc_edit.text, "Unsaved script");
        let recreated = altered_mirror(&mirror, UNIT_TEST_DIR, |p| {
            let deliv = p.deliverables.get_mut("deliv-social").expect("deliverable");
            deliv.copy_docs.reverse();
        });
        answer_copy_doc_request(&mut state, mirror_synced(recreated, true));
        assert_eq!(state.copy_doc_edit.text, "Unsaved script");
        assert!(state.copy_doc_editor.is_dirty());
        assert!(state.copy_doc_editor.recoverable_drafts().is_empty());
        assert_eq!(state.copy_doc_editor.status_notice(), None);
    }

    #[test]
    fn a_failed_copy_of_a_draft_is_reported_in_the_users_language() {
        let (mut state, _rec) =
            build_test_shell("es", build_test_mirror(1, "Initial", "Script", false));
        state.finish_draft_copy(Err(CopyError::Superseded));
        assert_eq!(state.error_banner, None);
        state.finish_draft_copy(Err(CopyError::Failed("clipboard owner died".to_string())));
        assert_eq!(
            state.error_banner,
            Some(state.catalog.lookup("copy-doc-recoverable-copy-failed"))
        );
        assert!(
            !state
                .error_banner
                .as_deref()
                .is_some_and(|banner| banner.contains("clipboard owner died"))
        );
    }

    #[test]
    fn a_double_click_discards_only_one_recoverable_draft() {
        let a = build_test_mirror(1, "Initial", "Script", false);
        let (mut state, _rec) = build_test_shell("en", a);
        type_copy(&mut state, "First");
        state.select_copy_doc_tab("copy-script".to_string());
        type_copy(&mut state, "Second");
        state.apply_bridge_event(projects_updated(None));
        let ids: Vec<u64> = state
            .copy_doc_editor
            .recoverable_drafts()
            .iter()
            .map(|draft| draft.id)
            .collect();
        assert_eq!(ids.len(), 2);
        state.discard_recoverable_draft(ids[0]);
        state.discard_recoverable_draft(ids[1]);
        assert_eq!(state.copy_doc_editor.recoverable_drafts()[0].id, ids[1]);

        state.last_draft_discard = Instant::now().checked_sub(DISCARD_REPEAT_GUARD);
        state.discard_recoverable_draft(ids[1]);
        assert!(!state.copy_doc_editor.has_any_dirty_draft());
    }

    #[test]
    fn a_new_copy_doc_does_not_take_over_the_draft_of_a_removed_one() {
        let with_doc = altered_mirror(
            &build_test_mirror(1, "Initial", "Script", false),
            UNIT_TEST_DIR,
            |p| {
                let deliv = p.deliverables.get_mut("deliv-social").expect("deliverable");
                deliv.copy_docs[0].id = "copy-doc-1".to_string();
                deliv.copy_docs[0].path = "docs/copy.md".to_string();
            },
        );
        let without_doc = altered_mirror(&with_doc, UNIT_TEST_DIR, |p| {
            let deliv = p.deliverables.get_mut("deliv-social").expect("deliverable");
            deliv.copy_docs.remove(0);
        });
        let shell_with_removed_doc = || {
            let (mut state, rec) = build_test_shell("en", with_doc.clone());
            type_copy(&mut state, "Draft of the removed doc");
            state.apply_bridge_event(mirror_synced(without_doc.clone(), false));
            state.trigger_create_copy_doc();
            assert_eq!(
                state.pending_select_copy_doc_id.as_deref(),
                Some("copy-doc-1")
            );
            (state, rec)
        };

        // The new doc reuses both the ID and the path.
        let (mut state, _rec) = shell_with_removed_doc();
        answer_copy_doc_request(&mut state, mirror_synced(with_doc.clone(), false));
        assert_eq!(
            state.copy_doc_editor.active_copy_doc_id(),
            Some("copy-doc-1")
        );
        assert!(!state.copy_doc_editor.is_dirty());
        assert_eq!(
            state.copy_doc_editor.recoverable_drafts()[0].text,
            "Draft of the removed doc"
        );

        // When it cannot be made, the removed doc keeps its draft for when it comes back.
        let (mut state, _rec) = shell_with_removed_doc();
        answer_copy_doc_request(
            &mut state,
            BridgeEvent::ActionError {
                kind: BridgeActionErrorKind::Transaction,
                reason: "refused".to_string(),
            },
        );
        state.apply_bridge_event(mirror_synced(with_doc.clone(), false));
        state.select_copy_doc_tab("copy-doc-1".to_string());
        assert_eq!(state.copy_doc_edit.text, "Draft of the removed doc");
    }

    #[test]
    fn a_draft_never_opens_in_another_file_that_reuses_its_copy_doc_id() {
        let mirror = build_test_mirror(1, "Initial", "Script", false);
        let moved = altered_mirror(&mirror, UNIT_TEST_DIR, |p| {
            let deliv = p.deliverables.get_mut("deliv-social").expect("deliverable");
            deliv.copy_docs[0].path = "docs/caption-2.md".to_string();
        });
        let removed = altered_mirror(&mirror, UNIT_TEST_DIR, |p| {
            p.deliverables.clear();
        });
        // With and without a mirror in between that shows the removal.
        for steps in [vec![removed, moved.clone()], vec![moved]] {
            let (mut state, _rec) = build_test_shell("en", mirror.clone());
            type_copy(&mut state, "Unsaved caption");
            for step in steps {
                state.apply_bridge_event(mirror_synced(step, false));
            }
            assert_eq!(
                state.copy_doc_editor.active_copy_doc_path(),
                Some("docs/caption-2.md")
            );
            assert!(!state.copy_doc_editor.is_dirty());
            let listed = state.copy_doc_editor.recoverable_drafts();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].text, "Unsaved caption");
            assert_eq!(listed[0].copy_doc_path, "docs/caption.md");

            // The original file is back, and with it the draft.
            state.apply_bridge_event(mirror_synced(mirror.clone(), false));
            assert_eq!(state.copy_doc_edit.text, "Unsaved caption");
        }
    }

    #[test]
    fn headless_captures_wait_for_every_copy_doc_request() {
        let mirror = build_test_mirror(1, "Initial", "Script", false);
        let (mut state, _rec) = build_test_shell("en", mirror.clone());
        assert!(!state.is_copy_doc_work_in_flight());

        // Each request waits for its own answer, and somebody else's edit is not one of them.
        state.trigger_undo_action();
        assert!(state.is_copy_doc_work_in_flight());
        type_copy(&mut state, "Saved");
        state.trigger_save_copy_doc();
        state.apply_bridge_event(mirror_synced(mirror.clone(), false));
        state.apply_bridge_event(mirror_synced(mirror.clone(), true));
        assert_eq!(state.copy_doc_requests.len(), 2);
        answer_copy_doc_request(&mut state, mirror_synced(mirror.clone(), true));
        assert!(state.is_copy_doc_work_in_flight());
        answer_copy_doc_request(&mut state, mirror_synced(mirror.clone(), false));
        assert!(!state.is_copy_doc_work_in_flight());

        state.trigger_redo_action();
        answer_copy_doc_request(
            &mut state,
            BridgeEvent::ActionError {
                kind: BridgeActionErrorKind::Redo,
                reason: "nothing to redo".to_string(),
            },
        );
        assert!(!state.is_copy_doc_work_in_flight());

        // Nothing waits for a bridge that cannot answer.
        state.bridge = DaemonBridge::disconnected();
        state.trigger_undo_action();
        assert!(!state.is_copy_doc_work_in_flight());
    }

    #[test]
    fn stale_media_bridge_events_do_not_clobber_active_project_and_connected_resets_media_panel() {
        let mut state = make_disconnected_shell(None);
        let proj_a = PathBuf::from("/tmp/zonda-test-media-a");
        let proj_b = PathBuf::from("/tmp/zonda-test-media-b");
        state.active_mirror = Some(make_test_mirror(&proj_a, "Media A"));
        state.media_requests_in_flight = 3;
        state.sync_media_busy();

        let dummy_media = zonda_doc::SmartMedia {
            id: "media-stale".to_string(),
            kind: zonda_doc::MediaKind::Image,
            storage: zonda_doc::MediaStorage::CopiedAsset,
            asset_path: "assets/stale.png".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 120,
            width: 32,
            height: 32,
            duration: None,
        };

        // Stale MediaImported, MediaRelinked, and MediaConsolidated from proj_b must NOT overwrite
        // active proj_a mirror or set notices, while still decrementing in-flight counts.
        state.apply_bridge_event(BridgeEvent::MediaImported {
            mirror: make_test_mirror(&proj_b, "Media B"),
            ws_live: true,
            command_registry: None,
            media: dummy_media,
        });
        assert_eq!(
            state.active_mirror.as_ref().map(ReadOnlyMirror::project_dir),
            Some(proj_a.as_path())
        );
        assert_eq!(state.smart_media_panel.notice(), None);
        assert_eq!(state.media_requests_in_flight, 2);
        assert!(state.smart_media_panel.busy());

        state.apply_bridge_event(BridgeEvent::MediaRelinked {
            mirror: make_test_mirror(&proj_b, "Media B"),
            ws_live: true,
            command_registry: None,
            relinked_count: 1,
            remaining_missing_count: 0,
        });
        assert_eq!(
            state.active_mirror.as_ref().map(ReadOnlyMirror::project_dir),
            Some(proj_a.as_path())
        );
        assert_eq!(state.smart_media_panel.notice(), None);
        assert_eq!(state.media_requests_in_flight, 1);
        assert!(state.smart_media_panel.busy());

        state.apply_bridge_event(BridgeEvent::MediaConsolidated {
            mirror: make_test_mirror(&proj_b, "Media B"),
            ws_live: true,
            command_registry: None,
            consolidated_count: 1,
            already_local_count: 0,
        });
        assert_eq!(
            state.active_mirror.as_ref().map(ReadOnlyMirror::project_dir),
            Some(proj_a.as_path())
        );
        assert_eq!(state.smart_media_panel.notice(), None);
        assert_eq!(state.media_requests_in_flight, 0);
        assert!(!state.smart_media_panel.busy());

        // Populate media panel inputs/notice on proj_a, then reconnect onto proj_b via Connected.
        state.media_import_input.text = "/tmp/old_import.png".to_string();
        state.media_relink_input.text = "/tmp/old_relink".to_string();
        state
            .smart_media_panel
            .set_notice(Some("Imported old".to_string()));
        state.smart_media_panel.set_error(Some("Old error".to_string()));
        state.media_requests_in_flight = 1;
        state.sync_media_busy();

        state.apply_bridge_event(BridgeEvent::Connected {
            pid: 99,
            port: 9100,
            recent_projects: Vec::new(),
            active_mirror: Some(make_test_mirror(&proj_b, "Media B")),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        assert_eq!(
            state.active_mirror.as_ref().map(ReadOnlyMirror::project_dir),
            Some(proj_b.as_path())
        );
        assert!(state.media_import_input.text.is_empty());
        assert!(state.media_relink_input.text.is_empty());
        assert_eq!(state.smart_media_panel.notice(), None);
        assert_eq!(state.smart_media_panel.error(), None);
        assert!(!state.smart_media_panel.busy());
        assert_eq!(state.media_requests_in_flight, 0);
    }

    #[test]
    fn media_in_flight_guard_blocks_duplicate_submits_and_restores_input_on_error() {
        let mut state = make_disconnected_shell(None);
        let proj = PathBuf::from("/tmp/zonda-test-media-inflight");
        state.active_mirror = Some(make_test_mirror(&proj, "Inflight Proj"));
        state.media_import_input.text = "/tmp/studio/hero.png".to_string();

        // First trigger clears input immediately, increments in-flight counter, and marks busy.
        state.trigger_import_media();
        assert_eq!(state.media_requests_in_flight, 1);
        assert!(state.smart_media_panel.busy());
        assert!(state.media_import_input.text.is_empty());

        // Second concurrent trigger while busy is ignored (input left untouched, counter stays 1).
        state.media_import_input.text = "/tmp/studio/second.png".to_string();
        state.trigger_import_media();
        assert_eq!(state.media_requests_in_flight, 1);
        assert_eq!(state.media_import_input.text, "/tmp/studio/second.png");

        // Concurrent consolidate/relink also ignored while busy.
        state.trigger_consolidate_media();
        state.trigger_relink_missing_media();
        assert_eq!(state.media_requests_in_flight, 1);

        // If input is empty when ImportMedia error returns, original submitted path is restored.
        state.media_import_input = TextEdit::default();
        state.apply_bridge_event(BridgeEvent::ActionError {
            kind: BridgeActionErrorKind::ImportMedia,
            reason: "file not found".to_string(),
        });
        assert_eq!(state.media_requests_in_flight, 0);
        assert!(!state.smart_media_panel.busy());
        assert_eq!(state.media_import_input.text, "/tmp/studio/hero.png");
        assert!(state.smart_media_panel.error().is_some());
    }

    #[test]
    fn skills_panel_resets_across_project_switches_and_disconnect_and_guards_stale_or_duplicate_actions() {
        use crate::skills::SkillLocalizedMeta;

        let proj_a = PathBuf::from("/tmp/zonda-skills-proj-a");
        let proj_b = PathBuf::from("/tmp/zonda-skills-proj-b");
        let mirror_a = make_test_mirror(&proj_a, "Proj A");
        let mirror_b = make_test_mirror(&proj_b, "Proj B");
        let (mut state, mut rec) = build_test_shell("en", mirror_a.clone());

        let mut localized = BTreeMap::new();
        localized.insert(
            "en".to_string(),
            SkillLocalizedMeta {
                name: "Hook Writer".to_string(),
                description: None,
            },
        );
        localized.insert(
            "es".to_string(),
            SkillLocalizedMeta {
                name: "Redactor de Ganchos".to_string(),
                description: None,
            },
        );
        let cat_a = SkillsCatalog {
            skills: vec![SkillItem {
                id: "hook-writer".to_string(),
                name: "Hook Writer".to_string(),
                description: None,
                source: SkillProvenance::Builtin,
                enabled: true,
                disabled_by_global: false,
                disabled_by_project: None,
                localized,
            }],
            warning_count: 0,
        };

        // Connected hydrates skills_panel and chat active skills strip.
        state.apply_bridge_event(BridgeEvent::Connected {
            pid: 77,
            port: 9077,
            recent_projects: Vec::new(),
            active_mirror: Some(mirror_a.clone()),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: Some(cat_a.clone()),
            snapshots: None,
        });
        assert_eq!(state.skills_panel.skills().len(), 1);
        assert_eq!(state.chat.active_skills().len(), 1);
        assert_eq!(state.chat.active_skills()[0].name, "Hook Writer");

        // Switching locale to `es` immediately localizes chat active skills strip without waiting on HTTP.
        state.set_locale("es");
        assert_eq!(state.chat.active_skills()[0].name, "Redactor de Ganchos");
        let _ = rec.drain_commands();

        // Double-click toggle guard emits only 1 BridgeCommand::ToggleSkill.
        state.trigger_toggle_skill("hook-writer".to_string());
        state.trigger_toggle_skill("hook-writer".to_string());
        let toggle_cmds = rec.drain_commands();
        assert_eq!(toggle_cmds.len(), 1);
        let first_gen = match &toggle_cmds[0] {
            BridgeCommand::ToggleSkill {
                skill_id,
                enabled,
                request_gen,
                ..
            } => {
                assert_eq!(skill_id, "hook-writer");
                assert!(!*enabled);
                *request_gen
            }
            other => panic!("expected ToggleSkill, got {other:?}"),
        };

        // Switching project via ProjectsUpdated resets skills_panel and invalidates stale toggle result.
        state.apply_bridge_event(BridgeEvent::ProjectsUpdated {
            recent_projects: Vec::new(),
            active_mirror: Some(mirror_b.clone()),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        assert!(state.skills_panel.skills().is_empty());
        assert!(!state.skills_panel.is_toggle_pending("hook-writer"));

        // Stale SkillToggled from proj_a is ignored on proj_b.
        state.apply_bridge_event(BridgeEvent::SkillToggled {
            project_dir: Some(proj_a.clone()),
            skill_id: "hook-writer".to_string(),
            catalog: cat_a.clone(),
            request_gen: first_gen,
        });
        assert!(state.skills_panel.skills().is_empty());

        // Stale PluginsLoaded from proj_a is ignored on proj_b.
        state.apply_bridge_event(BridgeEvent::PluginsLoaded {
            project_dir: Some(proj_a.clone()),
            catalog: BrandPresetsCatalog::default(),
            social_copy_catalog: None,
            skills_catalog: Some(cat_a.clone()),
            command_registry: None,
        });
        assert!(state.skills_panel.skills().is_empty());

        // Double-click Reload guard emits only 1 BridgeCommand::ReloadPlugins.
        let _ = rec.drain_commands();
        state.trigger_reload_plugins();
        state.trigger_reload_plugins();
        let reload_cmds = rec.drain_commands();
        assert_eq!(reload_cmds.len(), 1);
        assert!(matches!(reload_cmds[0], BridgeCommand::ReloadPlugins));

        // Disconnected clears pending reload and skills cleanly, and localized error works in Spanish.
        state.apply_bridge_event(BridgeEvent::Disconnected {
            reason: "daemon exited".to_string(),
        });
        assert!(!state.skills_panel.is_reload_in_flight());
        assert!(state.skills_panel.skills().is_empty());

        state.trigger_toggle_skill("../escape".to_string());
        let es_err = state
            .skills_panel
            .error_message()
            .expect("Spanish localized error");
        assert!(
            es_err.contains("No se pudo actualizar la habilidad"),
            "expected Spanish localized toggle error, got: {es_err}"
        );
    }

    #[test]
    fn shell_skills_fifo_toggle_error_and_unsolicited_projects_updated_preserve_in_flight_state() {
        use crate::skills::{SkillItem, SkillProvenance, SkillsCatalog};

        let proj = PathBuf::from("/tmp/zonda-skills-fifo");
        let mirror = make_test_mirror(&proj, "FIFO Proj");
        let (mut state, mut rec) = build_test_shell("en", mirror.clone());

        let initial_cat = SkillsCatalog {
            skills: vec![
                SkillItem {
                    id: "campaña-q4".to_string(),
                    name: "Campaña Q4".to_string(),
                    description: None,
                    source: SkillProvenance::Project,
                    enabled: true,
                    disabled_by_global: false,
                    disabled_by_project: None,
                    localized: BTreeMap::new(),
                },
                SkillItem {
                    id: "team:qa".to_string(),
                    name: "Team QA".to_string(),
                    description: None,
                    source: SkillProvenance::Global,
                    enabled: true,
                    disabled_by_global: false,
                    disabled_by_project: None,
                    localized: BTreeMap::new(),
                },
            ],
            warning_count: 0,
        };

        state.apply_bridge_event(BridgeEvent::Connected {
            pid: 88,
            port: 9088,
            recent_projects: Vec::new(),
            active_mirror: Some(mirror.clone()),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: Some(initial_cat.clone()),
            snapshots: None,
        });
        let _ = rec.drain_commands();

        // Trigger concurrent toggles on UTF-8 `campaña-q4` (oldest) and namespaced `team:qa` (newer).
        state.trigger_toggle_skill("campaña-q4".to_string());
        state.trigger_toggle_skill("team:qa".to_string());
        let cmds = rec.drain_commands();
        assert_eq!(cmds.len(), 2);
        let gen_b = match &cmds[1] {
            BridgeCommand::ToggleSkill {
                skill_id,
                request_gen,
                ..
            } => {
                assert_eq!(skill_id, "team:qa");
                *request_gen
            }
            other => panic!("expected second ToggleSkill for team:qa, got {other:?}"),
        };

        // First toggle fails -> only oldest (`campaña-q4`) is cleared; `team:qa` stays pending.
        state.apply_bridge_event(BridgeEvent::ActionError {
            kind: BridgeActionErrorKind::ToggleSkill,
            reason: "simulated daemon error".to_string(),
        });
        assert!(!state.skills_panel.is_toggle_pending("campaña-q4"));
        assert!(state.skills_panel.is_toggle_pending("team:qa"));

        // Second toggle succeeds -> applies cleanly and updates chat active skills strip.
        let mut after_b = initial_cat.clone();
        after_b.skills[1].enabled = false;
        after_b.skills[1].disabled_by_global = true;
        state.apply_bridge_event(BridgeEvent::SkillToggled {
            project_dir: Some(proj.clone()),
            skill_id: "team:qa".to_string(),
            catalog: after_b,
            request_gen: gen_b,
        });
        assert!(!state.skills_panel.is_toggle_pending("team:qa"));
        assert!(!state.skills_panel.skills()[1].enabled);
        assert_eq!(state.chat.active_skills().len(), 1);
        assert_eq!(state.chat.active_skills()[0].id, "campaña-q4");

        // Start a manual reload, then receive an unsolicited same-project `ProjectsUpdated`.
        state.trigger_reload_plugins();
        assert_eq!(rec.drain_commands().len(), 1);
        assert!(state.skills_panel.is_reload_in_flight());

        state.apply_bridge_event(BridgeEvent::ProjectsUpdated {
            recent_projects: Vec::new(),
            active_mirror: Some(mirror),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: Some(initial_cat),
            snapshots: None,
        });
        assert!(
            state.skills_panel.is_reload_in_flight(),
            "same-project unsolicited ProjectsUpdated must keep reload in flight"
        );
        // Duplicate reload click while still in flight must be ignored.
        state.trigger_reload_plugins();
        assert!(rec.drain_commands().is_empty());

        // Matching PluginsLoaded with `skills_catalog: None` clears reload_gen cleanly.
        state.apply_bridge_event(BridgeEvent::PluginsLoaded {
            project_dir: Some(proj),
            catalog: BrandPresetsCatalog::default(),
            social_copy_catalog: None,
            skills_catalog: None,
            command_registry: None,
        });
        assert!(!state.skills_panel.is_reload_in_flight());
    }

    #[test]
    fn transcript_panel_resets_across_project_switches_disconnects_and_guards_stale_events() {
        use std::collections::BTreeMap;
        use zonda_doc::{
            ColorRgba, Composition, CompositionKind, Timeline, TranscriptAsset,
            TranscriptDocument, TranscriptWord, sha256_bytes,
        };
        use zonda_time::{FrameRate, Ticks};

        let mut state = make_disconnected_shell(None);
        let dur = Ticks::from_millis(2_000).expect("2s");
        let tr_a = TranscriptDocument {
            schema_version: 1,
            id: "tr-a".to_string(),
            source_media_id: None,
            language: "en".to_string(),
            words: (0..4)
                .map(|idx| TranscriptWord {
                    index: idx,
                    text: format!("w{idx}"),
                    start: Ticks::from_millis((idx as i64) * 500).expect("start"),
                    end: Ticks::from_millis(((idx as i64) + 1) * 500).expect("end"),
                    confidence_bps: None,
                })
                .collect(),
        };
        let tr_a_json = tr_a.to_json_pretty().expect("tr-a json");
        let mut proj_a = Project::new("ProjA", "2026-12-16T00:00:00Z").expect("proj_a");
        proj_a.transcripts.insert(
            tr_a.id.clone(),
            TranscriptAsset {
                id: tr_a.id.clone(),
                source_media_id: None,
                language: tr_a.language.clone(),
                asset_path: "assets/transcripts/tr-a.json".to_string(),
                sha256: sha256_bytes(tr_a_json.as_bytes()),
                size_bytes: tr_a_json.len() as u64,
                word_count: 4,
                duration: dur,
            },
        );
        proj_a.compositions.insert(
            "comp-a".to_string(),
            Composition {
                id: "comp-a".to_string(),
                name: "Main".to_string(),
                body: CompositionKind::Timed {
                    timeline: Timeline {
                        width: 128,
                        height: 96,
                        background: ColorRgba::from_u8(0, 0, 0, 255),
                        frame_rate: FrameRate::FPS_30,
                        duration: dur,
                        tracks: Vec::new(),
                    },
                },
            },
        );
        let mut docs_a = BTreeMap::new();
        docs_a.insert(tr_a.id.clone(), tr_a);
        let make_mirror_a = |rev: u64| {
            ReadOnlyMirror::from_parts_with_docs(
                PathBuf::from("/tmp/tr-proj-a"),
                rev,
                proj_a.clone(),
                BTreeMap::new(),
                docs_a.clone(),
            )
        };
        let proj_b = Project::new("ProjB", "2026-12-16T00:00:00Z").expect("proj_b");

        state.apply_bridge_event(BridgeEvent::Connected {
            pid: 1001,
            port: 0,
            recent_projects: Vec::new(),
            active_mirror: Some(make_mirror_a(0)),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });

        // Populate transcript state + mark tracked cut #1 pending for proj-a
        state.transcript_panel.select_transcript("tr-a".to_string());
        let _ = state.transcript_panel.select_word_span(1, 3);
        state.transcript_panel.set_cut_pending(true);
        state.pending_transcript_cut = Some((1, PathBuf::from("/tmp/tr-proj-a")));

        // Double-click guard: dispatching cut while pending is a no-op
        state.transcript_dispatch_cut();
        assert!(state.transcript_panel.is_cut_pending());
        assert_eq!(state.transcript_panel.error(), None);

        // Unrelated MirrorSynced (no matching transcript_cut_request_id) must NOT prematurely clear
        // cut_pending, selection, or show the cut-applied notice!
        state.apply_bridge_event(BridgeEvent::MirrorSynced {
            mirror: make_mirror_a(1),
            ws_live: true,
            command_registry: None,
            snapshots: None,
            force_copy_sync: false,
            transcript_cut_request_id: None,
        });
        assert!(
            state.transcript_panel.is_cut_pending(),
            "unrelated MirrorSynced must keep cut_pending intact"
        );
        assert_eq!(
            state.pending_transcript_cut,
            Some((1, PathBuf::from("/tmp/tr-proj-a")))
        );
        assert_eq!(
            state.transcript_panel.selection(),
            Some(crate::transcript::WordSpanSelection::range(1, 3))
        );
        assert_eq!(state.transcript_panel.notice(), None);

        // Matching MirrorSynced completing tracked cut #1 clears pending + selection and sets notice
        state.apply_bridge_event(BridgeEvent::MirrorSynced {
            mirror: make_mirror_a(2),
            ws_live: true,
            command_registry: None,
            snapshots: None,
            force_copy_sync: false,
            transcript_cut_request_id: Some(1),
        });
        assert!(!state.transcript_panel.is_cut_pending());
        assert_eq!(state.pending_transcript_cut, None);
        assert_eq!(state.transcript_panel.selection(), None);
        assert!(state.transcript_panel.notice().is_some());

        // Same-project ProjectsUpdated (e.g., Undo) clears stale applied notice
        state.apply_bridge_event(BridgeEvent::ProjectsUpdated {
            recent_projects: Vec::new(),
            active_mirror: Some(make_mirror_a(3)),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        assert_eq!(state.transcript_panel.notice(), None);

        // SnapshotRestored also clears stale applied notice and error
        state
            .transcript_panel
            .set_notice(Some("Applied".to_string()));
        state.apply_bridge_event(BridgeEvent::SnapshotRestored {
            mirror: make_mirror_a(4),
            ws_live: true,
            command_registry: None,
            snapshot_id: "snap-1".to_string(),
        });
        assert_eq!(state.transcript_panel.notice(), None);
        assert_eq!(state.transcript_panel.error(), None);

        // Arm tracked cut #2 on proj-a, then switch to proj-b while cut #2 is in flight
        state.transcript_panel.select_transcript("tr-a".to_string());
        let _ = state.transcript_panel.select_word_span(1, 3);
        state.transcript_panel.set_cut_pending(true);
        state.pending_transcript_cut = Some((2, PathBuf::from("/tmp/tr-proj-a")));

        // BridgeEvent::Connected pointing to proj-b resets all transcript panel state
        state.apply_bridge_event(BridgeEvent::Connected {
            pid: 1002,
            port: 0,
            recent_projects: Vec::new(),
            active_mirror: Some(ReadOnlyMirror::from_parts(
                PathBuf::from("/tmp/tr-proj-b"),
                0,
                proj_b.clone(),
            )),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        assert_eq!(state.transcript_panel, TranscriptPanelState::new());
        assert_eq!(state.pending_transcript_cut, None);

        // Stale cross-project MirrorSynced for proj-a must be ignored while proj-b is active
        state.apply_bridge_event(BridgeEvent::MirrorSynced {
            mirror: make_mirror_a(5),
            ws_live: true,
            command_registry: None,
            snapshots: None,
            force_copy_sync: false,
            transcript_cut_request_id: Some(2),
        });
        assert_eq!(
            state
                .active_mirror
                .as_ref()
                .map(|m| m.project_dir().to_path_buf()),
            Some(PathBuf::from("/tmp/tr-proj-b"))
        );

        // Stale cross-project ActionError AND TranscriptCutFailed arriving after project switch
        // (with pending_transcript_cut naturally None!) must NOT leak into proj-b
        state.apply_bridge_event(BridgeEvent::ActionError {
            kind: BridgeActionErrorKind::TranscriptCut,
            reason: "transcript-err-stale-project".to_string(),
        });
        assert_eq!(
            state.transcript_panel.error(),
            None,
            "stale ActionError::TranscriptCut must not leak into newly active project"
        );
        state.apply_bridge_event(BridgeEvent::TranscriptCutFailed {
            project_dir: PathBuf::from("/tmp/tr-proj-a"),
            request_id: 2,
            reason: "transcript-err-stale-project".to_string(),
        });
        assert_eq!(
            state.transcript_panel.error(),
            None,
            "stale TranscriptCutFailed must not leak into newly active project"
        );
        assert!(!state.transcript_panel.is_cut_pending());

        // ProjectsUpdated switching back to proj-a resets transcript selection/banners cleanly
        state.transcript_panel.select_transcript("tr-b".to_string());
        let _ = state.transcript_panel.select_word_span(0, 1);
        state.apply_bridge_event(BridgeEvent::ProjectsUpdated {
            recent_projects: Vec::new(),
            active_mirror: Some(make_mirror_a(1)),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        assert_eq!(state.transcript_panel.selected_transcript_id(), Some("tr-a"));
        assert_eq!(state.transcript_panel.selection(), None);
        assert_eq!(state.transcript_panel.notice(), None);
        assert_eq!(state.transcript_panel.error(), None);
        assert!(!state.transcript_panel.is_cut_pending());

        // Disconnected clears transient transcript selection, pending cut, and banners cleanly
        state.transcript_panel.select_transcript("tr-a".to_string());
        let _ = state.transcript_panel.select_word_span(0, 2);
        state.transcript_panel.set_cut_pending(true);
        state.transcript_panel.set_notice(Some("Applied".to_string()));
        state.transcript_panel.set_error(Some("Err".to_string()));
        state.pending_transcript_cut = Some((3, PathBuf::from("/tmp/tr-proj-a")));
        state.apply_bridge_event(BridgeEvent::Disconnected {
            reason: "connection lost".to_string(),
        });
        assert_eq!(state.transcript_panel.selection(), None);
        assert!(!state.transcript_panel.is_cut_pending());
        assert_eq!(state.transcript_panel.notice(), None);
        assert_eq!(state.transcript_panel.error(), None);
        assert_eq!(state.pending_transcript_cut, None);
    }

    #[test]
    fn viewport_host_has_pending_deferred_work_tracks_canvas_cache_and_video_deferral() {
        use crate::timeline_cache::{ClipVisualKind, TimelineCacheContentKey, TimelineCacheJob};

        let mirror = build_test_mirror(1, "Initial", "Script", true);
        let (mut state, _rec) = build_test_shell("en", mirror);
        assert!(
            !state.has_pending_deferred_work(),
            "idle shell must not report pending deferred work"
        );

        // 1. pending_canvas_refresh sets deferred work and refresh_active_canvas clears it.
        state.pending_canvas_refresh = true;
        assert!(state.has_pending_deferred_work());
        state.refresh_active_canvas();
        assert!(!state.pending_canvas_refresh);
        assert!(!state.has_pending_deferred_work());

        // select_deliverable also clears pending_canvas_refresh via refresh_active_canvas.
        state.pending_canvas_refresh = true;
        assert!(state.has_pending_deferred_work());
        state.select_deliverable("deliv-other".to_string());
        assert!(!state.pending_canvas_refresh);
        assert!(!state.has_pending_deferred_work());

        // 2. pending_timeline_cache_jobs sets deferred work until drained.
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("repo root")
            .join("tests")
            .join("fixtures")
            .join("v1_bt709_quads.mp4");
        let media = zonda_doc::SmartMedia {
            id: "m1".to_string(),
            kind: zonda_doc::MediaKind::Video,
            storage: zonda_doc::MediaStorage::PathReference,
            asset_path: fixture.to_string_lossy().into_owned(),
            sha256: "a".repeat(64),
            size_bytes: 1024,
            width: 320,
            height: 180,
            duration: Some(zonda_time::Ticks::from_seconds(2).expect("2s")),
        };
        state.pending_timeline_cache_jobs.push(TimelineCacheJob {
            key: TimelineCacheContentKey {
                project_dir: PathBuf::from("/tmp/test-proj"),
                media_id: "m1".to_string(),
                media_sha256: "a".repeat(64),
                kind: ClipVisualKind::VideoFilmstrip,
                source_in: zonda_time::Ticks::ZERO,
                source_duration: zonda_time::Ticks::from_seconds(2).expect("2s"),
            },
            media: media.clone(),
        });
        assert!(state.has_pending_deferred_work());
        state.pending_timeline_cache_jobs.clear();
        assert!(!state.has_pending_deferred_work());

        // 3. VideoPlaybackController with deferred open sets deferred work until ticked past deferral.
        let mut timed_proj =
            zonda_doc::Project::new("Timed Deferred", "2026-12-16T00:00:00Z").expect("proj");
        timed_proj.media.insert("m1".to_string(), media);
        timed_proj.compositions.insert(
            "comp-v".to_string(),
            zonda_doc::Composition {
                id: "comp-v".to_string(),
                name: "Reel".to_string(),
                body: zonda_doc::CompositionKind::Timed {
                    timeline: zonda_doc::Timeline {
                        width: 320,
                        height: 180,
                        background: zonda_doc::ColorRgba::from_u8(0, 0, 0, 255),
                        frame_rate: zonda_time::FrameRate::FPS_30,
                        duration: zonda_time::Ticks::from_seconds(2).expect("2s"),
                        tracks: vec![zonda_doc::Track {
                            id: "t1".to_string(),
                            name: "V1".to_string(),
                            kind: zonda_doc::TrackKind::Video,
                            visible: true,
                            clips: vec![zonda_doc::Clip {
                                id: "c1".to_string(),
                                name: "Clip 1".to_string(),
                                media_id: "m1".to_string(),
                                timeline_in: zonda_time::Ticks::ZERO,
                                duration: zonda_time::Ticks::from_seconds(2).expect("2s"),
                                source_in: zonda_time::Ticks::ZERO,
                                playback_rate: zonda_time::Rational::ONE,
                                opacity: 1.0,
                                transform: zonda_doc::Transform2D::identity(),
                            }],
                        }],
                    },
                },
            },
        );
        let controller = VideoPlaybackController::open_for_project_with_settle(
            Path::new("/tmp/test-proj"),
            &timed_proj,
            1,
            None,
            Some("comp-v"),
            zonda_time::Ticks::ZERO,
            false,
            WakeupSlot::new(),
            true,
            false,
        )
        .expect("timed controller");
        state.video_playback = Some(controller);
        assert!(state.has_pending_deferred_work());
        state
            .video_playback
            .as_mut()
            .expect("vp")
            .tick(&timed_proj, 0.0);
        assert!(state.has_pending_deferred_work());
        state
            .video_playback
            .as_mut()
            .expect("vp")
            .tick(&timed_proj, 0.016);
        assert!(!state.has_pending_deferred_work());
    }

    #[test]
    fn copy_doc_tx_in_flight_blocks_double_submit_and_clears_on_completion_or_error() {
        let mirror = build_test_mirror(1, "Initial", "Script", false);
        let (mut state, mut rec) = build_test_shell("en", mirror);
        assert!(!state.copy_doc_tx_in_flight());

        // Save sets copy_doc_tx_in_flight and dispatches 1 command.
        state.copy_doc_edit.text = "Draft v2".to_string();
        state.copy_doc_edit_pending_sync = true;
        state.trigger_save_copy_doc();
        assert!(state.copy_doc_tx_in_flight());
        assert_eq!(rec.drain_commands().len(), 1);

        // While in flight, Save / Create / Insert Template are all blocked.
        state.copy_doc_edit.text = "Draft v3".to_string();
        state.copy_doc_edit_pending_sync = true;
        state.trigger_save_copy_doc();
        state.trigger_create_copy_doc();
        state.trigger_insert_copy_template(
            "deliv-social".to_string(),
            "tiktok-hook".to_string(),
            "tiktok".to_string(),
            "TikTok".to_string(),
        );
        assert!(
            rec.drain_commands().is_empty(),
            "in-flight guard must block duplicate Copy Doc transactions"
        );
        assert_eq!(state.pending_select_copy_doc_id, None);

        // Unrelated ActionError does not clear copy_doc_tx_in_flight.
        state.apply_bridge_event(BridgeEvent::ActionError {
            kind: BridgeActionErrorKind::FetchPlugins,
            reason: "unrelated".to_string(),
        });
        assert!(state.copy_doc_tx_in_flight());

        // Neither does another client's edit or another panel's failed transaction.
        state.apply_bridge_event(mirror_synced(
            build_test_mirror(2, "Initial", "Script", false),
            false,
        ));
        state.apply_bridge_event(BridgeEvent::ActionError {
            kind: BridgeActionErrorKind::Transaction,
            reason: "layer locked".to_string(),
        });
        assert!(state.copy_doc_tx_in_flight());
        assert_eq!(state.copy_doc_editor.error_message(), None);

        // Its own error clears it.
        answer_copy_doc_request(
            &mut state,
            BridgeEvent::ActionError {
                kind: BridgeActionErrorKind::Transaction,
                reason: "tx failed".to_string(),
            },
        );
        assert!(!state.copy_doc_tx_in_flight());

        // Insert template sets guard; ActionError::InstantiateCopyTemplate clears it.
        state.trigger_insert_copy_template(
            "deliv-social".to_string(),
            "tiktok-hook".to_string(),
            "tiktok".to_string(),
            "TikTok".to_string(),
        );
        assert!(state.copy_doc_tx_in_flight());
        assert_eq!(rec.drain_commands().len(), 1);
        answer_copy_doc_request(
            &mut state,
            BridgeEvent::ActionError {
                kind: BridgeActionErrorKind::InstantiateCopyTemplate,
                reason: "template failed".to_string(),
            },
        );
        assert!(!state.copy_doc_tx_in_flight());

        // Create sets guard; its own MirrorSynced clears it.
        state.trigger_create_copy_doc();
        assert!(state.copy_doc_tx_in_flight());
        assert_eq!(rec.drain_commands().len(), 1);
        answer_copy_doc_request(&mut state, mirror_synced(build_test_mirror(2, "Draft v2", "Script", false), false));
        assert!(!state.copy_doc_tx_in_flight());

        // A restore or a lost connection is not its answer: the bridge answers every request.
        type_copy(&mut state, "Draft v4");
        state.trigger_save_copy_doc();
        state.apply_bridge_event(BridgeEvent::SnapshotRestored {
            mirror: build_test_mirror(3, "Initial", "Script", false),
            ws_live: true,
            command_registry: None,
            snapshot_id: "snap-1".to_string(),
        });
        let offline = || BridgeEvent::Disconnected {
            reason: "offline".to_string(),
        };
        state.apply_bridge_event(offline());
        assert!(state.copy_doc_tx_in_flight());
        answer_copy_doc_request(&mut state, offline());
        assert!(!state.copy_doc_tx_in_flight());

        // Another Project does not wait for this one's request, whose late answer is ignored.
        type_copy(&mut state, "Draft v5");
        state.trigger_save_copy_doc();
        let late_id = state.copy_doc_requests[0].0;
        let other = make_test_mirror(Path::new("/tmp/copy-doc-other-proj"), "Other");
        state.apply_bridge_event(projects_updated(Some(other)));
        assert!(!state.copy_doc_tx_in_flight());
        state.trigger_undo_action();
        state.apply_bridge_event(BridgeEvent::Reply {
            request_id: late_id,
            event: Box::new(mirror_synced(
                build_test_mirror(4, "Draft v5", "Script", false),
                false,
            )),
        });
        assert_eq!(
            state.active_mirror.as_ref().map(ReadOnlyMirror::project_dir),
            Some(Path::new("/tmp/copy-doc-other-proj"))
        );
        assert!(state.is_copy_doc_work_in_flight());
    }

    #[test]
    fn external_mcp_edit_preserves_existing_secrets_case_insensitive_enabled_and_loopback() {
        let mirror = build_test_mirror(1, "Initial", "Script", false);
        let (mut state, mut rec) = build_test_shell("en", mirror);

        let mut headers = std::collections::BTreeMap::new();
        headers.insert("Authorization".to_string(), "[REDACTED]".to_string());
        headers.insert("X-Team-Id".to_string(), "[REDACTED]".to_string());
        let existing = ExternalMcpServerEntry {
            name: "Figma".to_string(),
            enabled: false,
            transport: ExternalMcpTransport::Http {
                url: "https://mcp.figma.example/v1".to_string(),
                headers,
            },
            allow_insecure_loopback: true,
        };
        state.external_mcp.open();
        state.external_mcp.set_servers(vec![existing.clone()]);

        // 1. Begin edit populates form inputs and loopback toggle, leaving secret value blank.
        state.begin_edit_external_mcp_server(&existing);
        assert_eq!(state.external_mcp_name_input.text, "Figma");
        assert_eq!(
            state.external_mcp_endpoint_input.text,
            "https://mcp.figma.example/v1"
        );
        assert_eq!(state.external_mcp_secret_key_input.text, "Authorization");
        assert!(state.external_mcp_secret_value_input.text.is_empty());
        assert!(state.external_mcp.allow_insecure_loopback());

        // 2. Submitting with lowercase name + updated URL + blank secret value preserves disabled
        //    state, loopback toggle, and avoids sending an empty secret overwrite.
        state.external_mcp_name_input.text = "figma".to_string();
        state.external_mcp_endpoint_input.text = "http://127.0.0.1:9001/mcp".to_string();
        state.trigger_upsert_external_mcp_server();

        let cmds = rec.drain_commands();
        assert_eq!(cmds.len(), 1);
        match &cmds[0] {
            BridgeCommand::UpsertExternalMcpServer {
                server,
                preserve_existing_secrets,
            } => {
                assert!(*preserve_existing_secrets);
                assert_eq!(server.name, "figma");
                assert!(
                    !server.enabled,
                    "editing disabled server with different casing must preserve enabled=false"
                );
                assert!(server.allow_insecure_loopback);
                match &server.transport {
                    ExternalMcpTransport::Http { url, headers } => {
                        assert_eq!(url, "http://127.0.0.1:9001/mcp");
                        assert!(
                            headers.is_empty(),
                            "blank secret value on existing key must not send empty overwrite"
                        );
                    }
                    other => panic!("expected Http transport, got {other:?}"),
                }
            }
            other => panic!("expected UpsertExternalMcpServer, got {other:?}"),
        }
        state.external_mcp.set_busy(false);

        // 3. Changing key name on existing server with blank secret value is rejected.
        state.external_mcp_secret_key_input.text = "X-New-Header".to_string();
        state.external_mcp_secret_value_input.text.clear();
        state.trigger_upsert_external_mcp_server();
        assert!(rec.drain_commands().is_empty());
        assert_eq!(
            state.external_mcp.error(),
            Some(
                state
                    .catalog
                    .lookup("external-mcp-err-secret-value-required")
                    .as_str()
            )
        );

        // 4. Creating a brand-new server with non-empty key and blank value is rejected.
        state.external_mcp_name_input.text = "NewServer".to_string();
        state.external_mcp_secret_key_input.text = "Authorization".to_string();
        state.external_mcp_secret_value_input.text.clear();
        state.trigger_upsert_external_mcp_server();
        assert!(rec.drain_commands().is_empty());
        assert_eq!(
            state.external_mcp.error(),
            Some(
                state
                    .catalog
                    .lookup("external-mcp-err-secret-value-required")
                    .as_str()
            )
        );

        // 5. Blank secret key with non-empty value shows error WITHOUT clearing secret value input.
        state.external_mcp_secret_key_input.text.clear();
        state.external_mcp_secret_value_input.text = "Bearer keep-me-typed".to_string();
        state.trigger_upsert_external_mcp_server();
        assert!(rec.drain_commands().is_empty());
        assert_eq!(
            state.external_mcp.error(),
            Some(
                state
                    .catalog
                    .lookup("external-mcp-err-secret-key-required")
                    .as_str()
            )
        );
        assert_eq!(
            state.external_mcp_secret_value_input.text,
            "Bearer keep-me-typed"
        );

        // 6. Toggling loopback off and supplying a key submits with preserve_existing_secrets=false
        //    and clears the secret input after dispatch.
        state.external_mcp.set_allow_insecure_loopback(false);
        state.external_mcp_endpoint_input.text = "https://mcp.new.example/v1".to_string();
        state.external_mcp_secret_key_input.text = "Authorization".to_string();
        state.trigger_upsert_external_mcp_server();
        let cmds = rec.drain_commands();
        assert_eq!(cmds.len(), 1);
        match &cmds[0] {
            BridgeCommand::UpsertExternalMcpServer {
                server,
                preserve_existing_secrets,
            } => {
                assert!(!*preserve_existing_secrets);
                assert!(server.enabled);
                assert!(!server.allow_insecure_loopback);
                match &server.transport {
                    ExternalMcpTransport::Http { headers, .. } => {
                        assert_eq!(
                            headers.get("Authorization").map(String::as_str),
                            Some("Bearer keep-me-typed")
                        );
                    }
                    other => panic!("expected Http transport, got {other:?}"),
                }
            }
            other => panic!("expected UpsertExternalMcpServer, got {other:?}"),
        }
        assert!(state.external_mcp_secret_value_input.text.is_empty());
    }

    #[test]
    fn external_mcp_drawer_fetches_servers_on_initial_connect_and_reconnect() {
        let mirror = build_test_mirror(1, "Initial", "Script", false);
        let (mut state, mut rec) = build_test_shell("en", mirror);

        // Disconnect first, then open drawer while disconnected.
        state.apply_bridge_event(BridgeEvent::Disconnected {
            reason: "booting".to_string(),
        });
        state.open_external_mcp_drawer();
        assert!(state.external_mcp.is_open());
        assert!(!state.external_mcp.is_busy());
        assert!(rec.drain_commands().is_empty());

        // Connecting while drawer is open must fetch External MCP servers.
        state.apply_bridge_event(BridgeEvent::Connected {
            pid: 42,
            port: 12345,
            recent_projects: Vec::new(),
            active_mirror: None,
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        assert!(state.external_mcp.is_busy());
        let cmds = rec.drain_commands();
        assert!(
            cmds.iter()
                .any(|c| matches!(c, BridgeCommand::FetchExternalMcpServers)),
            "expected FetchExternalMcpServers on Connected, got {cmds:?}"
        );

        // Loading completes busy state; disconnect + reconnect must fetch again.
        state.apply_bridge_event(BridgeEvent::ExternalMcpServersLoaded {
            servers: Vec::new(),
        });
        assert!(!state.external_mcp.is_busy());

        state.apply_bridge_event(BridgeEvent::Disconnected {
            reason: "daemon restarted".to_string(),
        });
        assert!(state.external_mcp.is_open());
        assert!(!state.external_mcp.is_busy());

        state.apply_bridge_event(BridgeEvent::Connected {
            pid: 43,
            port: 12346,
            recent_projects: Vec::new(),
            active_mirror: None,
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        assert!(state.external_mcp.is_busy());
        let reconnect_cmds = rec.drain_commands();
        assert!(
            reconnect_cmds
                .iter()
                .any(|c| matches!(c, BridgeCommand::FetchExternalMcpServers)),
            "expected FetchExternalMcpServers on reconnect, got {reconnect_cmds:?}"
        );
    }

    #[test]
    fn drawers_and_palette_mutually_close_providers_drawer_and_clear_secret_edit() {
        let mirror = build_test_mirror(1, "Initial", "Script", false);
        let (mut state, _rec) = build_test_shell("en", mirror);

        // 1. Opening Export closes Providers drawer and clears unsent secret buffer.
        state.open_providers_drawer();
        state.providers_value_edit.text = "sk-unsent-secret-1".to_string();
        assert!(state.providers_drawer.is_open());
        state.open_export_drawer();
        assert!(state.export_drawer.is_open());
        assert!(!state.providers_drawer.is_open());
        assert!(state.providers_value_edit.text.is_empty());

        // 2. Opening Time Travel closes Providers drawer and clears unsent secret buffer.
        state.open_providers_drawer();
        assert!(!state.export_drawer.is_open());
        state.providers_value_edit.text = "sk-unsent-secret-2".to_string();
        state.open_time_travel_drawer(false, None);
        assert!(state.time_travel.is_open());
        assert!(!state.providers_drawer.is_open());
        assert!(state.providers_value_edit.text.is_empty());

        // 3. Opening Command Palette closes Providers drawer and clears unsent secret buffer.
        state.open_providers_drawer();
        assert!(!state.time_travel.is_open());
        state.providers_value_edit.text = "sk-unsent-secret-3".to_string();
        state.open_palette_state();
        assert!(state.palette.is_open());
        assert!(!state.providers_drawer.is_open());
        assert!(state.providers_value_edit.text.is_empty());

        // 4. Opening Providers drawer closes Command Palette.
        state.open_providers_drawer();
        assert!(state.providers_drawer.is_open());
        assert!(!state.palette.is_open());
    }

    #[test]
    fn video_gen_drawer_mutual_exclusion_and_project_switch_clearing() {
        let mirror = build_test_mirror(1, "Initial", "Script", false);
        let (mut state, mut rec) = build_test_shell("en", mirror);

        // Opening Generate Video closes Export, Time Travel, Providers, Image Gen, and Command Palette.
        state.open_export_drawer();
        assert!(state.export_drawer.is_open());
        state.open_video_gen_drawer();
        assert!(state.video_gen_drawer.is_open());
        assert!(!state.export_drawer.is_open());

        state.open_image_gen_drawer();
        assert!(state.image_gen_drawer.is_open());
        assert!(!state.video_gen_drawer.is_open());

        state.open_video_gen_drawer();
        assert!(state.video_gen_drawer.is_open());
        assert!(!state.image_gen_drawer.is_open());

        state.open_providers_drawer();
        assert!(state.providers_drawer.is_open());
        assert!(!state.video_gen_drawer.is_open());

        state.open_video_gen_drawer();
        assert!(state.video_gen_drawer.is_open());
        assert!(!state.providers_drawer.is_open());

        state.open_time_travel_drawer(false, None);
        assert!(state.time_travel.is_open());
        assert!(!state.video_gen_drawer.is_open());

        state.open_video_gen_drawer();
        assert!(state.video_gen_drawer.is_open());
        assert!(!state.time_travel.is_open());

        state.open_palette_state();
        assert!(state.palette.is_open());
        assert!(!state.video_gen_drawer.is_open());

        state.open_video_gen_drawer();
        assert!(state.video_gen_drawer.is_open());
        assert!(!state.palette.is_open());

        // Populate project-scoped fields before switching projects.
        state.video_gen_drawer.set_tool_id(Some("custom.video".to_string()));
        state.video_gen_drawer.set_deliverable_id(Some("deliv-old".to_string()));
        state.video_gen_drawer.set_place_on_timeline(true);
        state.video_gen_ref_image_edit.text = "media-ref".to_string();
        state.video_gen_end_frame_edit.text = "media-end".to_string();
        state.video_gen_track_edit.text = "track-v1".to_string();
        let _ = rec.drain_commands();

        let other_dir = PathBuf::from("/tmp/video-gen-switch-other");
        state.apply_bridge_event(BridgeEvent::ProjectsUpdated {
            recent_projects: Vec::new(),
            active_mirror: Some(make_test_mirror(&other_dir, "Other")),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });

        assert_eq!(state.video_gen_drawer.tool_id(), None);
        assert_eq!(state.video_gen_drawer.deliverable_id(), None);
        assert!(!state.video_gen_drawer.place_on_timeline());
        assert!(state.video_gen_ref_image_edit.text.is_empty());
        assert!(state.video_gen_end_frame_edit.text.is_empty());
        assert!(state.video_gen_track_edit.text.is_empty());

        let cmds = rec.drain_commands();
        assert!(
            cmds.iter().any(|c| matches!(c, BridgeCommand::ListMediaJobs)),
            "switching projects while video_gen_drawer is open must refresh media jobs"
        );
    }

    #[test]
    fn video_gen_trigger_visibility_and_list_secrets_on_connect() {
        let mirror = build_test_mirror(1, "Initial", "Script", false);
        let (mut state, mut rec) = build_test_shell("en", mirror);

        // Default project with only built-in plugins and no saved secrets hides triggers.
        assert!(!state.has_configured_video_gen_trigger());

        // BridgeEvent::Connected dispatches ListSecrets so relaunched BYOK users see triggers.
        let proj_dir = PathBuf::from("/tmp/video-gen-connect-proj");
        state.apply_bridge_event(BridgeEvent::Connected {
            pid: 42,
            port: 9101,
            recent_projects: Vec::new(),
            active_mirror: Some(make_test_mirror(&proj_dir, "Connect Proj")),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        let cmds = rec.drain_commands();
        assert!(
            cmds.iter().any(|c| matches!(c, BridgeCommand::ListSecrets)),
            "BridgeEvent::Connected must fetch user secrets metadata asynchronously"
        );

        // Applying SecretsLoaded with VIDEO_GEN_API_KEY enables triggers without opening Providers.
        state.apply_bridge_event(BridgeEvent::SecretsLoaded {
            secrets: vec![crate::daemon::SecretMetadata {
                key: "VIDEO_GEN_API_KEY".to_string(),
                present: true,
                masked_preview: crate::providers::MASKED_SECRET_DISPLAY.to_string(),
                updated_at: "2026-12-21T00:00:00Z".to_string(),
            }],
        });
        assert!(state.has_configured_video_gen_trigger());

        // Clearing secrets hides triggers unless a custom non-built-in VideoGen tool is loaded.
        state.apply_bridge_event(BridgeEvent::SecretsLoaded {
            secrets: Vec::new(),
        });
        assert!(!state.has_configured_video_gen_trigger());

        let custom_cat = BrandPresetsCatalog::from_plugins_json(&serde_json::json!({
            "brand_kits": [],
            "platform_presets": [],
            "media_tools": [{
                "source": "project_local",
                "tool": { "kind": "video_gen" }
            }],
            "warnings": []
        }))
        .expect("parse custom catalog");
        state.plugins_catalog = Some(custom_cat);
        assert!(state.has_configured_video_gen_trigger());
    }

    #[test]
    fn on_key_isolates_background_shortcuts_while_video_gen_or_providers_drawer_open() {
        let mirror = build_test_mirror(1, "Initial", "Script", false);
        let (mut state, mut rec) = build_test_shell("en", mirror);
        state.command_registry = Some(crate::daemon::CommandRegistryResponse {
            schema_version: 1,
            active_project: Some("/tmp/copy-doc-proj".to_string()),
            commands: vec![crate::daemon::CommandDescriptor {
                id: "edit.undo".to_string(),
                title_key: "cmd-edit-undo".to_string(),
                category_key: "cmd-category-edit".to_string(),
                keywords: Vec::new(),
                shortcut: None,
                enabled: true,
                requires_project: true,
                args: Vec::new(),
            }],
            projects: Vec::new(),
        });
        let initial_zoom = state.canvas_zoom;
        let initial_pan = state.canvas_pan;

        // Open transcript find + Copy Doc dirty draft behind Generate Video drawer.
        state.layout.selection_mut().active_chat_tab = ChatPaneTab::Transcript;
        state.transcript_find_open = true;
        state.copy_doc_edit.text = "Dirty draft".to_string();
        state.copy_doc_edit_pending_sync = true;
        state.open_video_gen_drawer();
        let _ = rec.drain_commands();

        let ctrl_mod = Mods {
            ctrl: true,
            cmd: true,
            shift: false,
            alt: false,
            logo: false,
        };
        let alt_mod = Mods {
            ctrl: false,
            cmd: false,
            shift: false,
            alt: true,
            logo: false,
        };

        // Mod+Z, Mod+F, Mod+=, Mod+-, Alt+Left, Space, Mod+S must all be blocked while drawer open.
        for ev in [
            KeyEvent {
                key: Key::Text("z".to_string()),
                mods: ctrl_mod,
            },
            KeyEvent {
                key: Key::Text("f".to_string()),
                mods: ctrl_mod,
            },
            KeyEvent {
                key: Key::Text("=".to_string()),
                mods: ctrl_mod,
            },
            KeyEvent {
                key: Key::Text("-".to_string()),
                mods: ctrl_mod,
            },
            KeyEvent {
                key: Key::Left,
                mods: alt_mod,
            },
            KeyEvent {
                key: Key::Text(" ".to_string()),
                mods: Mods::default(),
            },
        ] {
            assert!(
                !handle_non_palette_key(&mut state, &ev, None),
                "background shortcut {ev:?} must not fire while video_gen_drawer is open"
            );
        }
        state.layout.selection_mut().active_chat_tab = ChatPaneTab::CopyDoc;
        let mod_s = KeyEvent {
            key: Key::Text("s".to_string()),
            mods: ctrl_mod,
        };
        assert!(!handle_non_palette_key(&mut state, &mod_s, None));
        assert!(rec.drain_commands().is_empty());
        assert_eq!(state.canvas_zoom, initial_zoom);
        assert_eq!(state.canvas_pan, initial_pan);

        // Escape closes Generate Video drawer FIRST without closing transcript_find_open behind it.
        let esc = KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        };
        assert!(handle_non_palette_key(&mut state, &esc, None));
        assert!(!state.video_gen_drawer.is_open());
        assert!(
            state.transcript_find_open,
            "Escape with video_gen_drawer open must not close transcript_find_open behind it"
        );

        // Same Escape priority holds for providers_drawer.
        state.open_providers_drawer();
        assert!(handle_non_palette_key(&mut state, &esc, None));
        assert!(!state.providers_drawer.is_open());
        assert!(state.transcript_find_open);

        // Once all drawers are closed, Escape closes transcript_find_open.
        assert!(handle_non_palette_key(&mut state, &esc, None));
        assert!(!state.transcript_find_open);
    }

    #[test]
    fn audio_synth_scoped_guard_survives_mirror_sync_blocks_stale_cross_project_and_unrelated_errors() {
        let proj_a = PathBuf::from("/tmp/zonda-shell-unit-test");
        let proj_b = PathBuf::from("/tmp/zonda-shell-unit-test-b");
        let mirror_a = build_test_mirror(1, "Initial voiceover line", "Script", false);
        let mirror_b = ReadOnlyMirror::from_parts_with_copy_docs(
            proj_b.clone(),
            1,
            mirror_a.project().clone(),
            BTreeMap::from([("docs/caption.md".to_string(), "Project B caption".to_string())]),
        );
        let (mut state, mut rec) = build_test_shell("es", mirror_a.clone());
        let _ = rec.drain_commands();

        // 1. Triggering Generate Voiceover allocates a scoped `(request_id, project_dir)` and
        //    blocks immediate double-clicks.
        state.trigger_generate_voiceover();
        let (req_1, dir_1) = state
            .pending_audio_synth
            .clone()
            .expect("pending_audio_synth must be set");
        assert_eq!(dir_1, proj_a);
        let cmds = rec.drain_commands();
        assert_eq!(cmds.len(), 1);
        assert!(matches!(
            &cmds[0],
            BridgeCommand::AudioSynthTracked {
                project_dir,
                request_id,
                ..
            } if *project_dir == proj_a && *request_id == req_1
        ));
        state.trigger_generate_voiceover();
        assert!(
            rec.drain_commands().is_empty(),
            "second trigger while pending_audio_synth is set must be ignored"
        );

        // 2. Unrelated MirrorSynced and SnapshotRestored mid-synthesis must preserve the guard.
        let mirror_a_rev2 = build_test_mirror(2, "Initial voiceover line", "Script", false);
        state.apply_bridge_event(BridgeEvent::MirrorSynced {
            mirror: mirror_a_rev2.clone(),
            ws_live: true,
            command_registry: None,
            snapshots: None,
            force_copy_sync: false,
            transcript_cut_request_id: None,
        });
        assert_eq!(
            state.pending_audio_synth,
            Some((req_1, proj_a.clone())),
            "unrelated MirrorSynced must not clear pending_audio_synth"
        );
        state.apply_bridge_event(BridgeEvent::SnapshotRestored {
            mirror: mirror_a_rev2.clone(),
            ws_live: true,
            command_registry: None,
            snapshot_id: "snap-1".to_string(),
        });
        assert_eq!(
            state.pending_audio_synth,
            Some((req_1, proj_a.clone())),
            "SnapshotRestored must not clear pending_audio_synth"
        );
        state.trigger_generate_voiceover();
        assert!(
            rec.drain_commands().is_empty(),
            "double-trigger must remain blocked after unrelated MirrorSynced/SnapshotRestored"
        );

        // 3. Unrelated MediaJob ActionError (e.g. ListMediaJobs/CancelMediaJob) must NOT clear
        //    pending_audio_synth or overwrite the Copy Doc editor error banner.
        state.apply_bridge_event(BridgeEvent::ActionError {
            kind: BridgeActionErrorKind::MediaJob,
            reason: "cancel failed".to_string(),
        });
        assert_eq!(
            state.pending_audio_synth,
            Some((req_1, proj_a.clone())),
            "unrelated ActionError(MediaJob) must not clear pending_audio_synth"
        );
        assert!(
            state.copy_doc_editor.error_message().is_none(),
            "unrelated ActionError(MediaJob) must not overwrite Copy Doc editor error banner"
        );

        // 4. Scoped AudioSynthFailed for the matching request clears guard and localizes in ES.
        state.apply_bridge_event(BridgeEvent::AudioSynthFailed {
            project_dir: proj_a.clone(),
            request_id: req_1,
            reason: "provider timeout".to_string(),
        });
        assert!(state.pending_audio_synth.is_none());
        let err = state
            .copy_doc_editor
            .error_message()
            .expect("Copy Doc editor must receive scoped voiceover error");
        assert!(
            err.contains("Error al generar la locución") && err.contains("provider timeout"),
            "expected Spanish audio-synth-failed-notice, got: {err}"
        );

        // 5. Switch to Project B, start a new voiceover request, and verify stale Project A
        //    completion/failure (and stale request_id on Project B) do NOT clear Project B's guard
        //    or leak into Project B's Copy Doc editor.
        state.apply_bridge_event(BridgeEvent::ProjectsUpdated {
            recent_projects: Vec::new(),
            active_mirror: Some(mirror_b.clone()),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        let _ = rec.drain_commands();
        state.trigger_generate_voiceover();
        let (req_2, dir_2) = state
            .pending_audio_synth
            .clone()
            .expect("Project B pending_audio_synth must be set");
        assert_eq!(dir_2, proj_b);
        assert_ne!(req_2, req_1);

        let dummy_result = zonda_proto::AudioSynthResult {
            job_id: "job-stale-1".to_string(),
            tool_id: "mock.tts".to_string(),
            asset_id: "media-stale-1".to_string(),
            relative_path: "assets/generated/stale.wav".to_string(),
            duration_ticks: zonda_time::Ticks::from_millis(400).expect("400ms"),
            deliverable_id: None,
            composition_id: None,
            track_id: None,
            clip_id: None,
        };
        state.apply_bridge_event(BridgeEvent::AudioSynthCompleted {
            mirror: mirror_a_rev2,
            ws_live: true,
            command_registry: None,
            result: dummy_result.clone(),
            request_id: Some(req_1),
        });
        assert_eq!(
            state.pending_audio_synth,
            Some((req_2, proj_b.clone())),
            "stale cross-project AudioSynthCompleted must not clear Project B guard"
        );
        assert!(state.copy_doc_editor.status_notice().is_none());

        state.apply_bridge_event(BridgeEvent::AudioSynthFailed {
            project_dir: proj_a.clone(),
            request_id: req_1,
            reason: "stale proj-a failure".to_string(),
        });
        assert_eq!(
            state.pending_audio_synth,
            Some((req_2, proj_b.clone())),
            "stale cross-project AudioSynthFailed must not clear Project B guard"
        );
        assert!(state.copy_doc_editor.error_message().is_none());

        state.apply_bridge_event(BridgeEvent::AudioSynthCompleted {
            mirror: mirror_b.clone(),
            ws_live: true,
            command_registry: None,
            result: dummy_result.clone(),
            request_id: Some(req_1),
        });
        assert_eq!(
            state.pending_audio_synth,
            Some((req_2, proj_b.clone())),
            "mismatched request_id on active project must not clear newer pending_audio_synth"
        );
        assert!(state.copy_doc_editor.status_notice().is_none());

        // Matching completion clears guard and shows localized status notice.
        state.apply_bridge_event(BridgeEvent::AudioSynthCompleted {
            mirror: mirror_b,
            ws_live: true,
            command_registry: None,
            result: dummy_result,
            request_id: Some(req_2),
        });
        assert!(state.pending_audio_synth.is_none());
        assert!(state.copy_doc_editor.status_notice().is_some());

        // 6. Pre-validation error with no active Copy Doc stays 100% Spanish (zero hardcoded English).
        state.copy_doc_editor.clear_for_project_switch();
        state.trigger_generate_voiceover();
        assert!(state.pending_audio_synth.is_none());
        let no_doc_err = state
            .copy_doc_editor
            .error_message()
            .expect("Copy Doc editor error when no doc active");
        assert!(
            no_doc_err.contains("Error al generar la locución")
                && !no_doc_err.contains("no active"),
            "Spanish locale must never leak English error copy, got: {no_doc_err}"
        );
    }

    #[test]
    fn matte_segment_start_in_flight_deduplicates_and_clears_across_lifecycle_events() {
        let mirror = build_test_mirror(1, "Initial", "Script", false);
        let project_dir = mirror.project_dir().to_string_lossy().into_owned();
        let (mut state, mut rec) = build_test_shell("en", mirror);

        // 1. Without a configured matte_segment tool, palette action surfaces setup hint and sends nothing.
        assert!(!state.has_matte_segment_tool());
        state.trigger_remove_background_for_selected_layer();
        assert!(rec.drain_commands().is_empty());
        assert_eq!(
            state.error_banner.as_deref(),
            Some(state.catalog.lookup("matte-segment-setup-hint").as_str())
        );

        // 2. Starting a matte job marks `matte_start_in_flight` and blocks a duplicate trigger.
        let req = zonda_proto::MatteSegmentRequest {
            asset_id: Some("img-1".to_string()),
            layer_id: Some("layer-1".to_string()),
            composition_id: Some("comp-social".to_string()),
            page_id: Some("page-1".to_string()),
            tool_id: None,
            apply_mode: zonda_proto::MatteApplyMode::ReplaceLayerAsset,
            foreground_hint: None,
        };
        assert!(!state.has_active_matte_segment_job());
        state.trigger_start_matte_segment(req.clone());
        assert!(state.has_active_matte_segment_job());
        assert_eq!(rec.drain_commands().len(), 1);

        state.trigger_start_matte_segment(req.clone());
        assert!(
            rec.drain_commands().is_empty(),
            "duplicate start must be ignored while matte_start_in_flight is set"
        );
        assert_eq!(
            state.error_banner.as_deref(),
            Some(state.catalog.lookup("matte-segment-running-hint").as_str())
        );

        // 3. ActionError(MediaJob) clears the in-flight guard so the user can retry.
        state.apply_bridge_event(BridgeEvent::ActionError {
            kind: BridgeActionErrorKind::MediaJob,
            reason: "daemon rejected".to_string(),
        });
        assert!(!state.has_active_matte_segment_job());

        // 4. Receiving MediaJobUpdated for matte_segment hands off from in-flight to tracked job state.
        state.trigger_start_matte_segment(req);
        assert!(state.matte_start_in_flight);
        assert_eq!(rec.drain_commands().len(), 1);

        state.apply_bridge_event(BridgeEvent::MediaJobUpdated {
            job: crate::daemon::MediaJobRecord {
                job_id: "job-matte-1".to_string(),
                project_dir: project_dir.clone(),
                tool_id: "user.rembg".to_string(),
                tool_kind: "matte_segment".to_string(),
                backend_kind: "subprocess".to_string(),
                state: crate::daemon::MediaJobState::Running { progress: 0.5 },
                created_at: "2026-12-21T00:00:00Z".to_string(),
                updated_at: "2026-12-21T00:00:01Z".to_string(),
            },
        });
        assert!(!state.matte_start_in_flight);
        assert!(
            state.has_active_matte_segment_job(),
            "running matte_segment job keeps active guard true"
        );

        // 5. Completing the job clears the active guard.
        state.apply_bridge_event(BridgeEvent::MediaJobUpdated {
            job: crate::daemon::MediaJobRecord {
                job_id: "job-matte-1".to_string(),
                project_dir,
                tool_id: "user.rembg".to_string(),
                tool_kind: "matte_segment".to_string(),
                backend_kind: "subprocess".to_string(),
                state: crate::daemon::MediaJobState::Succeeded {
                    asset_id: "cutout-1".to_string(),
                    relative_path: "assets/cutout-1.png".to_string(),
                },
                created_at: "2026-12-21T00:00:00Z".to_string(),
                updated_at: "2026-12-21T00:00:02Z".to_string(),
            },
        });
        assert!(!state.has_active_matte_segment_job());

        // 6. Disconnect clears both `matte_start_in_flight` and stale `media_jobs`, and reconnect
        // requests a fresh `ListMediaJobs` sync when an active project is present.
        state.media_jobs.upsert_job(crate::daemon::MediaJobRecord {
            job_id: "job-matte-stale".to_string(),
            project_dir: state
                .active_mirror
                .as_ref()
                .expect("mirror")
                .project_dir()
                .to_string_lossy()
                .into_owned(),
            tool_id: "user.rembg".to_string(),
            tool_kind: "matte_segment".to_string(),
            backend_kind: "subprocess".to_string(),
            state: crate::daemon::MediaJobState::Running { progress: 0.25 },
            created_at: "2026-12-21T00:00:00Z".to_string(),
            updated_at: "2026-12-21T00:00:01Z".to_string(),
        });
        state.matte_start_in_flight = true;
        assert!(state.has_active_matte_segment_job());

        state.apply_bridge_event(BridgeEvent::Disconnected {
            reason: "offline".to_string(),
        });
        assert!(!state.matte_start_in_flight);
        assert!(state.media_jobs.jobs().is_empty());
        assert!(
            !state.has_active_matte_segment_job(),
            "disconnect must clear stale Running media jobs so Remove Background is not stuck"
        );

        let _ = rec.drain_commands();
        let reconnect_mirror = build_test_mirror(2, "Initial", "Script", false);
        state.apply_bridge_event(BridgeEvent::Connected {
            pid: 42,
            port: 7777,
            recent_projects: Vec::new(),
            active_mirror: Some(reconnect_mirror),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        let reconnect_cmds = rec.drain_commands();
        assert!(
            reconnect_cmds
                .iter()
                .any(|c| matches!(c, BridgeCommand::ListMediaJobs)),
            "reconnecting with an active project must refresh media_jobs via ListMediaJobs"
        );
    }

    #[test]
    fn audio_synth_aba_project_switch_advances_mirror_without_stale_notice_and_localizes_disconnect() {
        let proj_a = PathBuf::from("/tmp/zonda-shell-unit-test");
        let proj_b = PathBuf::from("/tmp/zonda-shell-unit-test-b");
        let mirror_a_rev1 = build_test_mirror(1, "Project A script", "Script", false);
        let mirror_a_rev2 = build_test_mirror(2, "Project A script", "Script", false);
        let mirror_b = ReadOnlyMirror::from_parts_with_copy_docs(
            proj_b.clone(),
            1,
            mirror_a_rev1.project().clone(),
            BTreeMap::from([("docs/caption.md".to_string(), "Project B script".to_string())]),
        );

        let (mut state, mut rec) = build_test_shell("es", mirror_a_rev1.clone());
        let _ = rec.drain_commands();

        // Start voiceover req_1 on Project A (rev 1).
        state.trigger_generate_voiceover();
        let (req_1, _) = state
            .pending_audio_synth
            .clone()
            .expect("req_1 must be pending on Project A");
        let _ = rec.drain_commands();

        // Switch A -> B (clears pending_audio_synth), then B -> A (rev 1, pending_audio_synth still None).
        state.apply_bridge_event(BridgeEvent::ProjectsUpdated {
            recent_projects: Vec::new(),
            active_mirror: Some(mirror_b),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        assert!(state.pending_audio_synth.is_none());
        state.apply_bridge_event(BridgeEvent::ProjectsUpdated {
            recent_projects: Vec::new(),
            active_mirror: Some(mirror_a_rev1.clone()),
            ws_live: true,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        assert_eq!(
            state.active_mirror.as_ref().map(ReadOnlyMirror::revision),
            Some(1)
        );
        let _ = rec.drain_commands();

        // req_1 finishes on Project A (rev 1 -> 2) after the A -> B -> A round-trip.
        let dummy_result = zonda_proto::AudioSynthResult {
            job_id: "job-aba-1".to_string(),
            tool_id: "mock.tts".to_string(),
            asset_id: "media-aba-1".to_string(),
            relative_path: "assets/generated/aba.wav".to_string(),
            duration_ticks: zonda_time::Ticks::from_millis(400).expect("400ms"),
            deliverable_id: None,
            composition_id: None,
            track_id: None,
            clip_id: None,
        };
        state.apply_bridge_event(BridgeEvent::AudioSynthCompleted {
            mirror: mirror_a_rev2,
            ws_live: true,
            command_registry: None,
            result: dummy_result.clone(),
            request_id: Some(req_1),
        });
        assert_eq!(
            state.active_mirror.as_ref().map(ReadOnlyMirror::revision),
            Some(2),
            "A -> B -> A AudioSynthCompleted must advance active_mirror to rev 2"
        );
        assert!(
            state.copy_doc_editor.status_notice().is_none(),
            "A -> B -> A stale request_id must not fire a stale completion notice"
        );
        assert!(
            rec.drain_commands()
                .iter()
                .any(|c| matches!(c, BridgeCommand::ListMediaJobs)),
            "A -> B -> A completion must still refresh ListMediaJobs"
        );

        // An older mirror revision arriving out-of-order must never regress active_mirror.
        state.apply_bridge_event(BridgeEvent::AudioSynthCompleted {
            mirror: mirror_a_rev1,
            ws_live: true,
            command_registry: None,
            result: dummy_result,
            request_id: Some(req_1),
        });
        assert_eq!(
            state.active_mirror.as_ref().map(ReadOnlyMirror::revision),
            Some(2),
            "older AudioSynthCompleted revision must not regress active_mirror"
        );

        // Disconnected and no-active-project DaemonError::MirrorApply Display strings both localize
        // cleanly into Spanish with zero raw Display prefix or raw Fluent key leak.
        for (sentinel, expected_es) in [
            ("skills-err-disconnected", "Zonda no está conectado"),
            (
                "time-travel-err-no-active-project",
                "No hay ningún proyecto activo",
            ),
        ] {
            state.trigger_generate_voiceover();
            let (req_id, _) = state
                .pending_audio_synth
                .clone()
                .expect("voiceover request must be pending");
            let formatted_err = crate::daemon::DaemonError::MirrorApply {
                reason: sentinel.to_string(),
            }
            .to_string();
            state.apply_bridge_event(BridgeEvent::AudioSynthFailed {
                project_dir: proj_a.clone(),
                request_id: req_id,
                reason: formatted_err,
            });
            let err = state
                .copy_doc_editor
                .error_message()
                .expect("localized AudioSynthFailed error");
            assert!(
                err.contains(expected_es)
                    && !err.contains("mirror diff application error")
                    && !err.contains(sentinel),
                "MirrorApply sentinel `{sentinel}` must localize cleanly in ES, got: {err}"
            );
        }
    }

    #[test]
    fn palette_remove_background_surfaces_localized_hints_for_locked_non_image_or_missing_selection()
    {
        let mut proj = Project::new("Matte Palette Test", "en").expect("project");
        proj.media.insert(
            "img-1".to_string(),
            zonda_doc::SmartMedia {
                id: "img-1".to_string(),
                kind: zonda_doc::MediaKind::Image,
                storage: zonda_doc::MediaStorage::CopiedAsset,
                asset_path: "assets/photo.png".to_string(),
                sha256: "a".repeat(64),
                size_bytes: 128,
                width: 64,
                height: 64,
                duration: None,
            },
        );
        proj.compositions.insert(
            "comp-1".to_string(),
            zonda_doc::Composition {
                id: "comp-1".to_string(),
                name: "Canvas".to_string(),
                body: zonda_doc::CompositionKind::Static {
                    pages: vec![zonda_doc::Page {
                        id: "page-1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 640,
                        height: 360,
                        background: zonda_doc::ColorRgba::from_u8(20, 20, 20, 255),
                        layers: vec![
                            zonda_doc::Layer {
                                id: "layer-text".to_string(),
                                name: "Title".to_string(),
                                visible: true,
                                locked: false,
                                opacity: 1.0,
                                transform: zonda_doc::Transform2D::identity(),
                                content: zonda_doc::LayerKind::Text {
                                    text: "Hello".to_string(),
                                    language: "en".to_string(),
                                    style: zonda_doc::TextStyle {
                                        font_family: "sans-serif".to_string(),
                                        font_size: 24.0,
                                        font_weight: 600,
                                        color: zonda_doc::ColorRgba::from_u8(255, 255, 255, 255),
                                        alignment: zonda_doc::TextAlignment::Left,
                                        max_width: None,
                                    },
                                },
                            },
                            zonda_doc::Layer {
                                id: "layer-locked-img".to_string(),
                                name: "Locked Photo".to_string(),
                                visible: true,
                                locked: true,
                                opacity: 1.0,
                                transform: zonda_doc::Transform2D::identity(),
                                content: zonda_doc::LayerKind::Image {
                                    media_id: "img-1".to_string(),
                                },
                            },
                            zonda_doc::Layer {
                                id: "layer-open-img".to_string(),
                                name: "Unlocked Photo".to_string(),
                                visible: true,
                                locked: false,
                                opacity: 1.0,
                                transform: zonda_doc::Transform2D::identity(),
                                content: zonda_doc::LayerKind::Image {
                                    media_id: "img-1".to_string(),
                                },
                            },
                        ],
                    }],
                },
            },
        );
        proj.deliverables.insert(
            "deliv-1".to_string(),
            Deliverable {
                id: "deliv-1".to_string(),
                name: "Post".to_string(),
                composition_id: "comp-1".to_string(),
                format: ExportFormat::Png,
                width: 640,
                height: 360,
                copy_docs: Vec::new(),
            },
        );

        let mirror = ReadOnlyMirror::from_parts(PathBuf::from("/tmp/zonda-matte-palette"), 1, proj);
        let (mut state, mut rec) = build_test_shell("en", mirror);
        state.command_registry = Some(crate::daemon::CommandRegistryResponse {
            schema_version: 1,
            active_project: Some("/tmp/zonda-matte-palette".to_string()),
            commands: vec![crate::daemon::CommandDescriptor {
                id: PALETTE_CMD_REMOVE_BACKGROUND_ID.to_string(),
                title_key: "cmd-layer-remove-background-title".to_string(),
                category_key: "cmd-category-layer".to_string(),
                keywords: Vec::new(),
                shortcut: None,
                enabled: true,
                requires_project: true,
                args: Vec::new(),
            }],
            projects: Vec::new(),
        });
        state.refresh_active_canvas();

        // 1. No layer selected -> localized select-image hint banner (and no command sent).
        state.layout.selection_mut().selected_layer_id = None;
        state.trigger_remove_background_for_selected_layer();
        assert!(rec.drain_commands().is_empty());
        assert_eq!(
            state.error_banner.as_deref(),
            Some(
                state
                    .catalog
                    .lookup("matte-segment-select-image-hint")
                    .as_str()
            )
        );
        assert_ne!(
            state.catalog.lookup_exact_locale("en", "matte-segment-select-image-hint"),
            state.catalog.lookup_exact_locale("es", "matte-segment-select-image-hint")
        );

        // 2. Non-image (Text) layer selected -> localized select-image hint banner.
        state.layout.selection_mut().selected_layer_id = Some("layer-text".to_string());
        state.trigger_remove_background_for_selected_layer();
        assert!(rec.drain_commands().is_empty());
        assert_eq!(
            state.error_banner.as_deref(),
            Some(
                state
                    .catalog
                    .lookup("matte-segment-select-image-hint")
                    .as_str()
            )
        );

        // 3. Locked Image layer selected -> localized locked-layer hint banner.
        state.layout.selection_mut().selected_layer_id = Some("layer-locked-img".to_string());
        state.trigger_remove_background_for_selected_layer();
        assert!(rec.drain_commands().is_empty());
        assert_eq!(
            state.error_banner.as_deref(),
            Some(state.catalog.lookup("inspector-layer-locked-hint").as_str())
        );

        // 4. Unlocked Image layer selected -> dispatches StartMatteSegmentJob & clears banner.
        state.layout.selection_mut().selected_layer_id = Some("layer-open-img".to_string());
        state.trigger_remove_background_for_selected_layer();
        assert_eq!(state.error_banner, None);
        let cmds = rec.drain_commands();
        assert_eq!(cmds.len(), 1);
        assert!(matches!(cmds[0], BridgeCommand::StartMatteSegmentJob { .. }));
    }

    #[test]
    fn image_gen_errors_do_not_leak_into_providers_drawer_and_clear_on_switch_or_disconnect() {
        let mirror = build_test_mirror(1, "Alpha", "Script", false);
        let (mut state, _rec) = build_test_shell("en", mirror);

        // 1. A MediaJob error while Generate Image drawer is open must NOT leak into Providers & Keys.
        state.open_image_gen_drawer();
        assert!(state.image_gen_drawer.is_open());
        assert!(!state.providers_drawer.is_open());
        state.apply_bridge_event(BridgeEvent::ActionError {
            kind: BridgeActionErrorKind::MediaJob,
            reason: "tool rejected prompt".to_string(),
        });
        assert!(state.image_gen_drawer.error_message().is_some());
        assert_eq!(
            state.providers_drawer.error_message(),
            None,
            "MediaJob failure while Generate Image is open must not leak into Providers & Keys"
        );

        // Switching to Providers & Keys clears any stale banners cleanly.
        state.open_providers_drawer();
        assert!(state.providers_drawer.is_open());
        assert_eq!(state.providers_drawer.error_message(), None);

        // 2. Disconnecting wipes Generate Image drawer tools, drafts, and banners.
        state.open_image_gen_drawer();
        state.image_gen_drawer.set_tools(vec![crate::daemon::MediaToolSummary {
            id: "mock.img".to_string(),
            name: "Mock Image".to_string(),
            kind: "image_gen".to_string(),
            backend_kind: "subprocess".to_string(),
        }]);
        state.image_gen_prompt_edit.text = "draft prompt".to_string();
        state.image_gen_negative_edit.text = "draft negative".to_string();
        state.image_gen_drawer.set_status_message(Some("Started".to_string()));
        state.image_gen_drawer.set_error_message(Some("Error".to_string()));

        state.apply_bridge_event(BridgeEvent::Disconnected {
            reason: "daemon stopped".to_string(),
        });
        assert!(!state.image_gen_drawer.has_configured_tools());
        assert!(state.image_gen_prompt_edit.text.is_empty());
        assert!(state.image_gen_negative_edit.text.is_empty());
        assert_eq!(state.image_gen_drawer.status_message(), None);
        assert_eq!(state.image_gen_drawer.error_message(), None);

        // 3. Stale `ImageGenStarted` and stale `MediaToolsLoaded` for a previous project must be ignored.
        let mirror_b = build_test_mirror(2, "Beta", "Script", false);
        let beta_dir = mirror_b.project_dir().to_path_buf();
        let (mut state2, _rec2) = build_test_shell("en", mirror_b);
        state2.open_image_gen_drawer();
        state2.image_gen_prompt_edit.text = "alpha draft".to_string();
        state2.image_gen_negative_edit.text = "alpha neg".to_string();

        // Simulate a pending ListMediaTools issued while project Alpha was active (replacing the
        // refresh queued by open_image_gen_drawer above).
        state2.media_tools_pending_projects.clear();
        state2
            .media_tools_pending_projects
            .push_back(Some(PathBuf::from("/tmp/old-project-alpha")));
        state2.apply_bridge_event(BridgeEvent::MediaToolsLoaded {
            tools: vec![crate::daemon::MediaToolSummary {
                id: "stale.alpha.tool".to_string(),
                name: "Stale Alpha Tool".to_string(),
                kind: "image_gen".to_string(),
                backend_kind: "subprocess".to_string(),
            }],
        });
        assert!(
            !state2.image_gen_drawer.has_configured_tools(),
            "stale MediaToolsLoaded for an older project must not overwrite active project tools"
        );

        // Matching project MediaToolsLoaded applies cleanly.
        state2
            .media_tools_pending_projects
            .push_back(Some(beta_dir.clone()));
        state2.apply_bridge_event(BridgeEvent::MediaToolsLoaded {
            tools: vec![crate::daemon::MediaToolSummary {
                id: "beta.tool".to_string(),
                name: "Beta Tool".to_string(),
                kind: "image_gen".to_string(),
                backend_kind: "subprocess".to_string(),
            }],
        });
        assert_eq!(state2.image_gen_drawer.selected_tool_id(), Some("beta.tool"));

        // Stale ImageGenStarted for an older project must neither record the job nor show a banner.
        state2.apply_bridge_event(BridgeEvent::ImageGenStarted {
            job: crate::daemon::MediaJobRecord {
                job_id: "media-job-stale".to_string(),
                project_dir: "/tmp/old-project-alpha".to_string(),
                tool_id: "stale.alpha.tool".to_string(),
                tool_kind: "image_gen".to_string(),
                backend_kind: "subprocess".to_string(),
                state: crate::daemon::MediaJobState::Queued,
                created_at: "2026-12-21T00:00:00Z".to_string(),
                updated_at: "2026-12-21T00:00:00Z".to_string(),
            },
        });
        assert_eq!(state2.image_gen_drawer.status_message(), None);

        // Connected event switching to a different project clears Generate Image drawer & edits.
        state2.apply_bridge_event(BridgeEvent::Connected {
            pid: 1,
            port: 0,
            ws_live: true,
            recent_projects: Vec::new(),
            active_mirror: None,
            command_registry: None,
            plugins_catalog: None,
            social_copy_catalog: None,
            skills_catalog: None,
            snapshots: None,
        });
        assert!(!state2.image_gen_drawer.has_configured_tools());
        assert!(state2.image_gen_prompt_edit.text.is_empty());
        assert!(state2.image_gen_negative_edit.text.is_empty());

        // 4. A failed `ListMediaTools` for Project A must pop its FIFO entry (and suppress stale
        //    banners) so Project B's subsequent `MediaToolsLoaded` is NOT dropped.
        let mirror_c = build_test_mirror(3, "Gamma", "Script", false);
        let gamma_dir = mirror_c.project_dir().to_path_buf();
        let (mut state3, _rec3) = build_test_shell("en", mirror_c);
        state3.open_image_gen_drawer();
        state3.media_tools_pending_projects.clear();
        state3
            .media_tools_pending_projects
            .push_back(Some(PathBuf::from("/tmp/old-project-a")));
        state3
            .media_tools_pending_projects
            .push_back(Some(gamma_dir));

        state3.apply_bridge_event(BridgeEvent::ActionError {
            kind: BridgeActionErrorKind::ListMediaTools,
            reason: "project A plugin scan failed".to_string(),
        });
        assert_eq!(
            state3.image_gen_drawer.error_message(),
            None,
            "stale ListMediaTools error from Project A must be suppressed on Project B"
        );
        assert_eq!(
            state3.error_banner, None,
            "stale ListMediaTools error from Project A must not set global error_banner on Project B"
        );

        state3.apply_bridge_event(BridgeEvent::MediaToolsLoaded {
            tools: vec![crate::daemon::MediaToolSummary {
                id: "gamma.tool".to_string(),
                name: "Gamma Tool".to_string(),
                kind: "image_gen".to_string(),
                backend_kind: "subprocess".to_string(),
            }],
        });
        assert_eq!(
            state3.image_gen_drawer.selected_tool_id(),
            Some("gamma.tool"),
            "Project B's MediaToolsLoaded must apply cleanly after Project A's ListMediaTools error popped"
        );
    }


    #[test]
    fn viewport_rect_setters_avoid_steady_rebuild_loop_and_trigger_on_resize() {
        let mirror = build_test_mirror(1, "Initial", "Script", false);
        let (mut state, _rec) = build_test_shell("en", mirror);

        // Invalid/degenerate rects are rejected for both static and video viewports.
        assert!(!state.set_static_viewport_rect([0.0, 0.0, 0.0, 100.0]));
        assert!(!state.set_static_viewport_rect([f32::NAN, 0.0, 100.0, 100.0]));
        assert!(!state.set_video_viewport_rect([0.0, 0.0, -10.0, 100.0]));
        assert!(!state.set_video_viewport_rect([0.0, f32::INFINITY, 100.0, 100.0]));

        // First valid rect reports changed; identical or sub-0.5 jitter does not; resize > 0.5 does.
        assert!(state.set_video_viewport_rect([12.0, 48.0, 640.0, 360.0]));
        assert!(!state.set_video_viewport_rect([12.0, 48.0, 640.0, 360.0]));
        assert!(!state.set_video_viewport_rect([12.2, 48.2, 640.3, 360.1]));
        assert!(state.set_video_viewport_rect([12.0, 48.0, 720.0, 360.0]));

        assert!(state.set_static_viewport_rect([12.0, 48.0, 640.0, 360.0]));
        assert!(!state.set_static_viewport_rect([12.0, 48.0, 640.0, 360.0]));
        assert!(state.set_static_viewport_rect([12.0, 48.0, 800.0, 360.0]));
    }

    #[test]
    fn turn_compare_dismisses_on_edits_disconnect_mirror_synced_and_blocks_scale_drag() {
        let mirror = build_test_mirror(2, "Initial", "Script", false);
        let (mut state, mut rec) = build_test_shell("en", mirror);
        let link = TurnSnapshotLink {
            pre_snapshot_id: "snap-000001".to_string(),
            post_snapshot_id: "snap-000002".to_string(),
            pre_revision: 1,
            post_revision: 2,
        };

        // 1. Typing in Copy Doc editor dismisses Compare and returns true to trigger view rebuild.
        state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link.clone());
        assert!(state.turn_compare.is_active());
        state.copy_doc_edit.text = "Edited draft".to_string();
        state.copy_doc_edit_pending_sync = true;
        assert!(state.sync_copy_doc_draft_from_input());
        assert!(!state.turn_compare.is_active());

        // 2. Saving Copy Doc dismisses Compare.
        state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link.clone());
        assert!(state.turn_compare.is_active());
        state.trigger_save_copy_doc();
        assert!(!state.turn_compare.is_active());
        state.copy_doc_requests.clear();

        // 3. Creating Copy Doc dismisses Compare.
        state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link.clone());
        assert!(state.turn_compare.is_active());
        state.trigger_create_copy_doc();
        assert!(!state.turn_compare.is_active());
        state.copy_doc_requests.clear();

        // 4. Submitting a chat prompt dismisses Compare.
        state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link.clone());
        assert!(state.turn_compare.is_active());
        state.chat_input.text = "Make it brighter".to_string();
        state.chat_submit_prompt();
        assert!(!state.turn_compare.is_active());
        state.chat_submit_pending = false;

        // 5. MirrorSynced dismisses Compare.
        state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link.clone());
        assert!(state.turn_compare.is_active());
        state.apply_bridge_event(BridgeEvent::MirrorSynced {
            mirror: build_test_mirror(3, "Synced", "Script", false),
            ws_live: true,
            command_registry: None,
            snapshots: None,
            force_copy_sync: false,
            transcript_cut_request_id: None,
        });
        assert!(!state.turn_compare.is_active());

        // 6. Disconnected dismisses Compare.
        state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link.clone());
        assert!(state.turn_compare.is_active());
        state.apply_bridge_event(BridgeEvent::Disconnected {
            reason: "lost".to_string(),
        });
        assert!(!state.turn_compare.is_active());

        // 7. Scale-handle drags are blocked while Compare is active.
        state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link);
        let _ = rec.drain_commands();
        state.handle_canvas_scale_handle_drag_phase(
            ScaleHandle::BottomRight,
            Phase::Down,
            [20.0, 20.0],
            false,
        );
        assert!(!state.canvas_manipulation.is_dragging());
        assert!(rec.drain_commands().is_empty());
    }

    #[test]
    fn turn_compare_older_turn_requests_both_snapshots_and_keys_pixels_by_target() {
        // Mirror is at revision 5 with a 2-page static Composition while compared turn is Rev 1 -> 2.
        let mut project = Project::new("Compare Target Test", "2026-12-20T00:00:00Z").expect("proj");
        project.compositions.insert(
            "comp-social".to_string(),
            Composition {
                id: "comp-social".to_string(),
                name: "Carousel".to_string(),
                body: CompositionKind::Static {
                    pages: vec![
                        Page {
                            id: "page-1".to_string(),
                            name: "Slide 1".to_string(),
                            width: 320,
                            height: 240,
                            background: ColorRgba::from_u8(16, 24, 40, 255),
                            layers: Vec::new(),
                        },
                        Page {
                            id: "page-2".to_string(),
                            name: "Slide 2".to_string(),
                            width: 320,
                            height: 240,
                            background: ColorRgba::from_u8(40, 24, 16, 255),
                            layers: Vec::new(),
                        },
                    ],
                },
            },
        );
        project.deliverables.insert(
            "deliv-social".to_string(),
            Deliverable {
                id: "deliv-social".to_string(),
                name: "Carousel Post".to_string(),
                composition_id: "comp-social".to_string(),
                format: ExportFormat::Png,
                width: 320,
                height: 240,
                copy_docs: Vec::new(),
            },
        );
        let proj_dir = PathBuf::from("/tmp/zonda-compare-target-test");
        let mirror = ReadOnlyMirror::from_parts(proj_dir.clone(), 5, project);
        let (mut state, mut rec) = build_test_shell("en", mirror);
        state.refresh_active_canvas();
        let _ = rec.drain_commands();

        let link = TurnSnapshotLink {
            pre_snapshot_id: "snap-000001".to_string(),
            post_snapshot_id: "snap-000002".to_string(),
            pre_revision: 1,
            post_revision: 2,
        };
        state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link);
        assert!(state.turn_compare.active().expect("active").loading);

        let cmds = rec.drain_commands();
        let requested_snaps: Vec<String> = cmds
            .into_iter()
            .filter_map(|cmd| match cmd {
                BridgeCommand::RenderSnapshotFrame { snapshot_id, .. } => Some(snapshot_id),
                _ => None,
            })
            .collect();
        assert_eq!(
            requested_snaps,
            vec!["snap-000001".to_string(), "snap-000002".to_string()],
            "comparing an older turn must fetch both pre_snapshot_id and post_snapshot_id"
        );

        let (deliv_id, target) = state
            .active_compare_render_target()
            .expect("active compare render target");
        assert_eq!(target, SnapshotRenderTarget::Page { page_index: 0 });

        // Mismatched target frame must be ignored.
        state.apply_bridge_event(BridgeEvent::SnapshotFrameRendered {
            project_dir: proj_dir.clone(),
            snapshot_id: "snap-000001".to_string(),
            deliverable_id: deliv_id.clone(),
            target: SnapshotRenderTarget::Page { page_index: 99 },
            width: 2,
            height: 2,
            rgba: vec![255; 16],
        });
        assert!(state.turn_compare_before_pixels.is_none());
        assert!(state.turn_compare.active().expect("active").loading);

        // Matching Before frame arrives: still loading until After frame arrives for older turn.
        state.apply_bridge_event(BridgeEvent::SnapshotFrameRendered {
            project_dir: proj_dir.clone(),
            snapshot_id: "snap-000001".to_string(),
            deliverable_id: deliv_id.clone(),
            target,
            width: 2,
            height: 2,
            rgba: vec![255; 16],
        });
        assert!(state.turn_compare_before_pixels.is_some());
        assert!(state.turn_compare.active().expect("active").loading);

        // Matching After frame arrives: Compare is now ready.
        state.apply_bridge_event(BridgeEvent::SnapshotFrameRendered {
            project_dir: proj_dir.clone(),
            snapshot_id: "snap-000002".to_string(),
            deliverable_id: deliv_id.clone(),
            target,
            width: 2,
            height: 2,
            rgba: vec![128; 16],
        });
        assert!(state.turn_compare_after_pixels.is_some());
        assert!(!state.turn_compare.active().expect("active").loading);

        // Navigating to Slide 2 clears stale page-0 pixels and re-requests page_index 1.
        state.select_slide_page("page-2".to_string());
        assert!(state.turn_compare_before_pixels.is_none());
        assert!(state.turn_compare_after_pixels.is_none());
        assert!(state.turn_compare.active().expect("active").loading);
        let page2_targets: Vec<(String, SnapshotRenderTarget)> = rec
            .drain_commands()
            .into_iter()
            .filter_map(|cmd| match cmd {
                BridgeCommand::RenderSnapshotFrame {
                    snapshot_id,
                    target,
                    ..
                } => Some((snapshot_id, target)),
                _ => None,
            })
            .collect();
        assert_eq!(
            page2_targets,
            vec![
                (
                    "snap-000001".to_string(),
                    SnapshotRenderTarget::Page { page_index: 1 }
                ),
                (
                    "snap-000002".to_string(),
                    SnapshotRenderTarget::Page { page_index: 1 }
                ),
            ]
        );
    }

    #[test]
    fn turn_compare_older_turn_preserves_error_when_other_snapshot_arrives_before_or_after() {
        let mut project = Project::new("Compare Error Test", "2026-12-20T00:00:00Z").expect("proj");
        project.compositions.insert(
            "comp-social".to_string(),
            Composition {
                id: "comp-social".to_string(),
                name: "Card".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "page-1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 320,
                        height: 240,
                        background: ColorRgba::from_u8(16, 24, 40, 255),
                        layers: Vec::new(),
                    }],
                },
            },
        );
        project.deliverables.insert(
            "deliv-social".to_string(),
            Deliverable {
                id: "deliv-social".to_string(),
                name: "Card PNG".to_string(),
                composition_id: "comp-social".to_string(),
                format: ExportFormat::Png,
                width: 320,
                height: 240,
                copy_docs: Vec::new(),
            },
        );
        let proj_dir = PathBuf::from("/tmp/zonda-compare-error-test");
        let mirror = ReadOnlyMirror::from_parts(proj_dir.clone(), 5, project);
        let (mut state, mut rec) = build_test_shell("en", mirror);
        state.refresh_active_canvas();
        let _ = rec.drain_commands();

        let link = TurnSnapshotLink {
            pre_snapshot_id: "snap-000001".to_string(),
            post_snapshot_id: "snap-000002".to_string(),
            pre_revision: 1,
            post_revision: 2,
        };
        let (deliv_id, target) = state
            .active_compare_render_target()
            .expect("active compare render target");

        // Case 1: `pre` fails first, then `post` succeeds — error must stay visible and loading false.
        state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link.clone());
        let _ = rec.drain_commands();
        state.apply_bridge_event(BridgeEvent::SnapshotFrameRenderFailed {
            project_dir: proj_dir.clone(),
            snapshot_id: "snap-000001".to_string(),
            deliverable_id: deliv_id.clone(),
            target,
            reason: "pre snapshot corrupt".to_string(),
        });
        let session = state.turn_compare.active().expect("active");
        assert!(!session.loading);
        let pre_err = session.error.clone().expect("pre failure recorded");

        state.apply_bridge_event(BridgeEvent::SnapshotFrameRendered {
            project_dir: proj_dir.clone(),
            snapshot_id: "snap-000002".to_string(),
            deliverable_id: deliv_id.clone(),
            target,
            width: 2,
            height: 2,
            rgba: vec![128; 16],
        });
        let session = state.turn_compare.active().expect("active");
        assert!(
            !session.loading,
            "receiving one snapshot after the other failed must never re-enter infinite loading"
        );
        assert_eq!(
            session.error.as_deref(),
            Some(pre_err.as_str()),
            "receiving the other snapshot must not wipe the recorded error"
        );
        assert!(
            state.resolved_turn_compare_pixels().is_none(),
            "partial older-turn failure (pre failed, post succeeded) must never paint after_pixels over the live canvas"
        );

        // Case 2: `post` succeeds first, then `pre` fails — error must be visible and loading false.
        state.dismiss_turn_compare();
        state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link.clone());
        let _ = rec.drain_commands();
        state.apply_bridge_event(BridgeEvent::SnapshotFrameRendered {
            project_dir: proj_dir.clone(),
            snapshot_id: "snap-000002".to_string(),
            deliverable_id: deliv_id.clone(),
            target,
            width: 2,
            height: 2,
            rgba: vec![128; 16],
        });
        let session = state.turn_compare.active().expect("active");
        assert!(session.loading);
        assert!(session.error.is_none());
        assert!(
            state.resolved_turn_compare_pixels().is_none(),
            "while pre is still loading, after_pixels alone must not paint over the live canvas"
        );

        state.apply_bridge_event(BridgeEvent::SnapshotFrameRenderFailed {
            project_dir: proj_dir.clone(),
            snapshot_id: "snap-000001".to_string(),
            deliverable_id: deliv_id.clone(),
            target,
            reason: "pre snapshot missing".to_string(),
        });
        let session = state.turn_compare.active().expect("active");
        assert!(!session.loading);
        assert!(session.error.is_some());
        assert!(
            state.resolved_turn_compare_pixels().is_none(),
            "once pre fails after post succeeded, Compare overlay must not paint partial pixels"
        );

        // Case 3: `post` fails first, then `pre` succeeds — error must stay visible and loading false.
        state.dismiss_turn_compare();
        state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link.clone());
        let _ = rec.drain_commands();
        state.apply_bridge_event(BridgeEvent::SnapshotFrameRenderFailed {
            project_dir: proj_dir.clone(),
            snapshot_id: "snap-000002".to_string(),
            deliverable_id: deliv_id.clone(),
            target,
            reason: "post snapshot missing".to_string(),
        });
        let post_err = state
            .turn_compare
            .active()
            .expect("active")
            .error
            .clone()
            .expect("post failure recorded");

        state.apply_bridge_event(BridgeEvent::SnapshotFrameRendered {
            project_dir: proj_dir.clone(),
            snapshot_id: "snap-000001".to_string(),
            deliverable_id: deliv_id.clone(),
            target,
            width: 2,
            height: 2,
            rgba: vec![255; 16],
        });
        let session = state.turn_compare.active().expect("active");
        assert!(!session.loading);
        assert_eq!(session.error.as_deref(), Some(post_err.as_str()));
        assert!(
            state.resolved_turn_compare_pixels().is_none(),
            "partial older-turn failure (post failed, pre succeeded) must not paint partial pixels"
        );

        // Case 4: Both `pre` and `post` succeed with no error — both pixels resolve cleanly.
        state.dismiss_turn_compare();
        state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link);
        let _ = rec.drain_commands();
        state.apply_bridge_event(BridgeEvent::SnapshotFrameRendered {
            project_dir: proj_dir.clone(),
            snapshot_id: "snap-000001".to_string(),
            deliverable_id: deliv_id.clone(),
            target,
            width: 2,
            height: 2,
            rgba: vec![64; 16],
        });
        state.apply_bridge_event(BridgeEvent::SnapshotFrameRendered {
            project_dir: proj_dir,
            snapshot_id: "snap-000002".to_string(),
            deliverable_id: deliv_id,
            target,
            width: 2,
            height: 2,
            rgba: vec![192; 16],
        });
        let (_before_px, after_px) = state
            .resolved_turn_compare_pixels()
            .expect("both pre and post ready with no error must resolve");
        assert!(
            after_px.is_some(),
            "older turn must include after_pixels once both frames succeed"
        );
    }

    #[test]
    fn active_compare_render_target_returns_none_for_orphaned_composition_and_media_events_dismiss_compare()
    {
        let mut project =
            Project::new("Orphan Comp Compare", "2026-12-20T00:00:00Z").expect("proj");
        project.compositions.insert(
            "comp-linked".to_string(),
            Composition {
                id: "comp-linked".to_string(),
                name: "Linked".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "p1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 64,
                        height: 64,
                        background: ColorRgba::from_u8(10, 20, 30, 255),
                        layers: Vec::new(),
                    }],
                },
            },
        );
        project.compositions.insert(
            "comp-orphan".to_string(),
            Composition {
                id: "comp-orphan".to_string(),
                name: "Orphan".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "p2".to_string(),
                        name: "Orphan Slide".to_string(),
                        width: 64,
                        height: 64,
                        background: ColorRgba::from_u8(40, 50, 60, 255),
                        layers: Vec::new(),
                    }],
                },
            },
        );
        project.deliverables.insert(
            "deliv-linked".to_string(),
            Deliverable {
                id: "deliv-linked".to_string(),
                name: "Linked PNG".to_string(),
                composition_id: "comp-linked".to_string(),
                format: ExportFormat::Png,
                width: 64,
                height: 64,
                copy_docs: Vec::new(),
            },
        );

        let proj_dir = PathBuf::from("/tmp/zonda-orphan-comp-compare");
        let mirror = ReadOnlyMirror::from_parts(proj_dir.clone(), 2, project.clone());
        let (mut state, mut rec) = build_test_shell("en", mirror);
        state.refresh_active_canvas();
        let _ = rec.drain_commands();

        // Point the static canvas at the orphaned composition: must return `None`, NEVER pick
        // `deliv-linked` (an unrelated Deliverable).
        state
            .active_static_canvas
            .as_mut()
            .expect("static canvas")
            .composition_id = "comp-orphan".to_string();
        assert_eq!(
            state.active_compare_render_target(),
            None,
            "orphaned Composition must not fall back to an unrelated Deliverable"
        );

        // Verify MediaImported, MediaRelinked, and MediaConsolidated all dismiss Compare mode.
        let link = TurnSnapshotLink {
            pre_snapshot_id: "snap-000001".to_string(),
            post_snapshot_id: "snap-000002".to_string(),
            pre_revision: 1,
            post_revision: 2,
        };
        let media = zonda_doc::SmartMedia {
            id: "media-1".to_string(),
            kind: zonda_doc::MediaKind::Image,
            storage: zonda_doc::MediaStorage::CopiedAsset,
            asset_path: "assets/photo.png".to_string(),
            sha256: "0".repeat(64),
            size_bytes: 128,
            width: 64,
            height: 64,
            duration: None,
        };

        state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link.clone());
        assert!(state.turn_compare.is_active());
        state.apply_bridge_event(BridgeEvent::MediaImported {
            mirror: ReadOnlyMirror::from_parts(proj_dir.clone(), 3, project.clone()),
            ws_live: true,
            command_registry: None,
            media,
        });
        assert!(
            !state.turn_compare.is_active(),
            "MediaImported must dismiss active Compare overlay"
        );

        state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link.clone());
        assert!(state.turn_compare.is_active());
        state.apply_bridge_event(BridgeEvent::MediaRelinked {
            mirror: ReadOnlyMirror::from_parts(proj_dir.clone(), 4, project.clone()),
            ws_live: true,
            command_registry: None,
            relinked_count: 1,
            remaining_missing_count: 0,
        });
        assert!(
            !state.turn_compare.is_active(),
            "MediaRelinked must dismiss active Compare overlay"
        );

        state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link);
        assert!(state.turn_compare.is_active());
        state.apply_bridge_event(BridgeEvent::MediaConsolidated {
            mirror: ReadOnlyMirror::from_parts(proj_dir, 5, project),
            ws_live: true,
            command_registry: None,
            consolidated_count: 1,
            already_local_count: 0,
        });
        assert!(
            !state.turn_compare.is_active(),
            "MediaConsolidated must dismiss active Compare overlay"
        );
    }

    #[test]
    fn turn_compare_video_scrub_refreshes_only_on_settle() {
        let mut project = Project::new("Timed Compare Scrub", "2026-12-20T00:00:00Z").expect("proj");
        project.compositions.insert(
            "comp-v".to_string(),
            Composition {
                id: "comp-v".to_string(),
                name: "Reel".to_string(),
                body: CompositionKind::Timed {
                    timeline: zonda_doc::Timeline {
                        width: 320,
                        height: 180,
                        background: ColorRgba::from_u8(0, 0, 0, 255),
                        frame_rate: zonda_time::FrameRate::FPS_30,
                        duration: Ticks::from_seconds(2).expect("2s"),
                        tracks: Vec::new(),
                    },
                },
            },
        );
        project.deliverables.insert(
            "deliv-reel".to_string(),
            Deliverable {
                id: "deliv-reel".to_string(),
                name: "Reel".to_string(),
                composition_id: "comp-v".to_string(),
                format: ExportFormat::Mp4,
                width: 320,
                height: 180,
                copy_docs: Vec::new(),
            },
        );
        let proj_dir = PathBuf::from("/tmp/zonda-compare-video-scrub");
        let controller = VideoPlaybackController::open_for_project_with_settle(
            &proj_dir,
            &project,
            2,
            None,
            Some("comp-v"),
            Ticks::ZERO,
            false,
            WakeupSlot::new(),
            false,
            false,
        )
        .expect("timed controller");
        let mirror = ReadOnlyMirror::from_parts(proj_dir, 2, project);
        let (mut state, mut rec) = build_test_shell("en", mirror);
        state.active_static_canvas = None;
        state.video_playback = Some(controller);
        let _ = rec.drain_commands();

        let link = TurnSnapshotLink {
            pre_snapshot_id: "snap-000001".to_string(),
            post_snapshot_id: "snap-000002".to_string(),
            pre_revision: 1,
            post_revision: 2,
        };
        state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link);
        let initial_cmds = rec.drain_commands();
        assert_eq!(
            initial_cmds
                .iter()
                .filter(|c| matches!(c, BridgeCommand::RenderSnapshotFrame { .. }))
                .count(),
            1
        );

        // Live 120Hz scrubbing (`settle == false`) must NEVER flood DaemonBridge with renders.
        state.scrub_video_playhead(0.25, false);
        state.scrub_video_playhead(0.5, false);
        let move_cmds = rec.drain_commands();
        assert!(
            !move_cmds
                .iter()
                .any(|c| matches!(c, BridgeCommand::RenderSnapshotFrame { .. })),
            "non-settling video scrub must not enqueue RenderSnapshotFrame commands"
        );

        // Settling on pointer release (`settle == true`) refreshes once for the new playhead tick.
        state.scrub_video_playhead(0.5, true);
        let settle_targets: Vec<SnapshotRenderTarget> = rec
            .drain_commands()
            .into_iter()
            .filter_map(|cmd| match cmd {
                BridgeCommand::RenderSnapshotFrame { target, .. } => Some(target),
                _ => None,
            })
            .collect();
        assert_eq!(settle_targets.len(), 1);
        let expected_tick = state
            .video_playback
            .as_ref()
            .expect("vp")
            .playhead()
            .as_i64();
        assert!(expected_tick > 0);
        assert_eq!(
            settle_targets[0],
            SnapshotRenderTarget::Tick {
                ticks: expected_tick,
            }
        );
    }

    #[test]
    fn orphaned_composition_compare_sets_localized_error_and_hides_split_divider() {
        let mut project =
            Project::new("Orphan Compare Error", "2026-12-20T00:00:00Z").expect("proj");
        project.compositions.insert(
            "comp-orphan".to_string(),
            Composition {
                id: "comp-orphan".to_string(),
                name: "Orphan".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "p1".to_string(),
                        name: "Slide 1".to_string(),
                        width: 64,
                        height: 64,
                        background: ColorRgba::from_u8(10, 20, 30, 255),
                        layers: Vec::new(),
                    }],
                },
            },
        );
        let proj_dir = PathBuf::from("/tmp/zonda-orphan-compare-error");
        let vp = CanvasViewportTransform::new(
            [0.0, 0.0, 400.0, 300.0],
            64,
            64,
            1.0,
            [0.0, 0.0],
            [0.0, 0.0],
            1.0,
        )
        .expect("vp");
        let link = TurnSnapshotLink {
            pre_snapshot_id: "snap-000001".to_string(),
            post_snapshot_id: "snap-000002".to_string(),
            pre_revision: 1,
            post_revision: 2,
        };

        let mut err_by_locale = Vec::new();
        for locale in ["en", "es"] {
            let mirror = ReadOnlyMirror::from_parts(proj_dir.clone(), 2, project.clone());
            let (mut state, mut rec) = build_test_shell(locale, mirror);
            state.refresh_active_canvas();
            let _ = rec.drain_commands();

            assert_eq!(state.active_compare_render_target(), None);
            state.chat_toggle_compare_turn("t1".to_string(), "turn-1".to_string(), link.clone());

            let cmds = rec.drain_commands();
            assert!(
                !cmds
                    .iter()
                    .any(|c| matches!(c, BridgeCommand::RenderSnapshotFrame { .. })),
                "orphaned Composition must not dispatch RenderSnapshotFrame"
            );
            let session = state.turn_compare.active().expect("active compare session");
            assert!(!session.loading, "orphaned Compare must stop loading");
            let err = session
                .error
                .as_deref()
                .expect("orphaned Compare must record a localized viewport-compare-error");
            assert!(!err.is_empty() && !err.contains("viewport-compare-error"));
            assert!(
                state.resolved_turn_compare_pixels().is_none(),
                "orphaned Compare must have no active compare pixels"
            );
            assert!(
                !should_render_compare_split_divider(&state, Some(vp)),
                "split divider must NEVER render without resolved Before/After pixels"
            );
            err_by_locale.push(err.to_string());
        }
        assert_ne!(
            err_by_locale[0], err_by_locale[1],
            "missing-deliverable Compare error must localize between EN and ES"
        );
    }
}
