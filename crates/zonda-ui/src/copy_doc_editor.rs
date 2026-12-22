use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use rune::{Color, El, Key, KeyEvent, ScrollSpec, Tx, col, row, text};
use rune_kit_core::{
    CalloutVariant, ControlSize, Kit, ListRow, Markdown, Progress, ScrollBar, TextArea,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;
use zonda_doc::{
    CompositionKind, CopyDoc, MAX_COPY_DOC_BYTES, Project, validate_bcp47_language_tag,
    validate_copy_doc_content, validate_copy_doc_path, validate_identifier,
};
use zonda_proto::{AudioSynthRequest, Command, Transaction};
use zonda_time::Ticks;

use crate::brand_presets::{PluginPackSource, sanitize_key_segment, validate_pack_id};
use crate::daemon::ReadOnlyMirror;
use crate::i18n::{FluentArgs, I18nCatalog};
use crate::kit::{
    zonda_button_primary, zonda_button_quiet, zonda_button_secondary, zonda_callout_banner,
    zonda_markdown_style, zonda_scroll_bar_style, zonda_selectable,
};
use crate::palette::format_shortcut_display;
use crate::shell::ShellState;
use crate::theme::DirectionCTheme;

/// Root element key for the Markdown Copy Doc editor panel.
pub const COPY_DOC_EDITOR_PANEL_KEY: &str = "copy-doc-editor-panel";
/// Element key for the multi-line Markdown text input control.
pub const COPY_DOC_EDITOR_INPUT_KEY: &str = "copy-doc-editor-input";
/// Element key for the Save Copy Doc button.
pub const COPY_DOC_SAVE_BTN_KEY: &str = "copy-doc-save-btn";
/// Element key for the Revert unsaved edits button.
pub const COPY_DOC_REVERT_BTN_KEY: &str = "copy-doc-revert-btn";
/// Element key for the list of unsaved drafts that have no Copy Doc to open.
pub const COPY_DOC_RECOVERABLE_PANEL_KEY: &str = "copy-doc-recoverable-panel";
/// Element key for the project Undo button in the Copy Doc toolbar.
pub const COPY_DOC_UNDO_BTN_KEY: &str = "copy-doc-undo-btn";
/// Element key for the project Redo button in the Copy Doc toolbar.
pub const COPY_DOC_REDO_BTN_KEY: &str = "copy-doc-redo-btn";
/// Element key for the create new Copy Doc button.
pub const COPY_DOC_NEW_BTN_KEY: &str = "copy-doc-new-btn";
/// Element key for the live grapheme character counter text readout.
pub const COPY_DOC_CHAR_COUNTER_KEY: &str = "copy-doc-char-counter";
/// Element key for the live character-limit compliance badge text.
pub const COPY_DOC_LIMIT_STATUS_KEY: &str = "copy-doc-limit-status";
/// Element key for the remaining/overflow character detail text.
pub const COPY_DOC_LIMIT_DETAIL_KEY: &str = "copy-doc-limit-detail";
/// Element key for the character-limit progress bar fill element.
pub const COPY_DOC_LIMIT_BAR_FILL_KEY: &str = "copy-doc-limit-bar-fill";
/// Element key for the live opening-hook grapheme lint badge.
pub const COPY_DOC_HOOK_BADGE_KEY: &str = "copy-doc-hook-badge";
/// Element key for the live hashtag count lint badge.
pub const COPY_DOC_HASHTAG_BADGE_KEY: &str = "copy-doc-hashtag-badge";
/// Element key for the live call-to-action lint badge.
pub const COPY_DOC_CTA_BADGE_KEY: &str = "copy-doc-cta-badge";
/// Element key for the saved/unsaved status badge text.
pub const COPY_DOC_DIRTY_BADGE_KEY: &str = "copy-doc-dirty-badge";
/// One draft fits without scrolling, and the editor stays on screen in a small window.
const RECOVERABLE_PANEL_MAX_H: f32 = 200.0;
const RECOVERABLE_TEXT_MAX_H: f32 = 58.0;
const MAX_SOURCE_NAME_CHARS: usize = 60;
/// Element key for the external live-sync update notice banner.
pub const COPY_DOC_SYNC_NOTICE_KEY: &str = "copy-doc-sync-notice";
/// Element key for the reload-from-disk button shown when an external update arrives while dirty.
pub const COPY_DOC_RELOAD_EXTERNAL_BTN_KEY: &str = "copy-doc-reload-external-btn";
/// Element key for the platform guide selector chip strip.
pub const COPY_DOC_GUIDE_SELECTOR_KEY: &str = "copy-doc-guide-selector";
/// Element key for the 1-click starter template buttons container.
pub const COPY_DOC_TEMPLATES_SECTION_KEY: &str = "copy-doc-templates-section";
/// Element key for the localized Generate Voiceover (`audio_synth`) button in the Copy Doc editor.
pub const COPY_DOC_GENERATE_VOICEOVER_BTN_KEY: &str = "copy-doc-generate-voiceover-btn";

/// Canonical display ordering for Zonda's six built-in Social Copy platform guides.
pub const CANONICAL_COPY_GUIDE_ORDER: [&str; 6] = [
    "tiktok",
    "instagram-reels",
    "youtube-shorts",
    "linkedin",
    "instagram-carousel",
    "x-post",
];

/// Default soft warning percentage when a platform guide omits `warn_at_graphemes`.
pub const DEFAULT_COPY_WARN_PERCENT: usize = 85;

const DEFAULT_SELECTED_PLATFORM_ID: &str = "tiktok";
const MAX_CATALOG_COPY_GUIDES: usize = 64;
const MAX_CATALOG_COPY_TEMPLATES: usize = 64;
const MAX_RAW_SOCIAL_COPY_SCAN: usize = 256;
const MAX_COPY_GUIDE_CHAR_LIMIT: usize = 100_000;
const MAX_COPY_GUIDE_HASHTAG_LIMIT: usize = 100;
const MAX_COPY_TEMPLATE_BODY_BYTES: usize = 64 * 1024;
const MAX_COPY_TEMPLATE_LOCALES: usize = 32;
const MAX_STRING_FIELD_BYTES: usize = 512;
const MAX_NOTES_FIELD_BYTES: usize = 2048;
const MAX_NEW_COPY_DOC_ATTEMPTS: usize = 512;

/// Structural category for a starter Markdown Copy Doc template.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopyTemplateKindUi {
    Hook,
    Caption,
    Carousel,
    Post,
    Script,
}

/// Visual compliance status for a live Social Copy character-limit evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyLimitStatusUi {
    Ok,
    Warning,
    Overflow,
}

/// Read-only UI view model for a discovered Social Copy platform guide fetched from `zondad`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyGuideItem {
    pub platform_id: String,
    pub name: String,
    pub plugin_id: String,
    pub max_graphemes: usize,
    pub warn_at_graphemes: usize,
    pub hook_max_graphemes: Option<usize>,
    pub max_hashtags: Option<usize>,
    pub recommend_cta: bool,
    pub notes: Option<String>,
    pub source: PluginPackSource,
}

/// Read-only UI view model for a discovered Social Copy starter template fetched from `zondad`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyTemplateItem {
    pub id: String,
    pub name: String,
    pub platform_id: String,
    pub kind: CopyTemplateKindUi,
    pub default_path: String,
    pub default_body: String,
    pub localized_bodies: BTreeMap<String, String>,
    pub description: Option<String>,
    pub plugin_id: String,
    pub source: PluginPackSource,
}

impl CopyTemplateItem {
    /// Resolves the best matching Markdown body for an optional BCP-47 `language` tag:
    /// exact tag match (case-insensitive) -> primary language subtag match -> `default_body`.
    pub fn resolve_body(&self, language: Option<&str>) -> &str {
        let Some(requested) = language.map(str::trim).filter(|s| !s.is_empty()) else {
            return &self.default_body;
        };

        if let Some((_, body)) = self
            .localized_bodies
            .iter()
            .find(|(tag, _)| tag.eq_ignore_ascii_case(requested))
        {
            return body;
        }

        if let Some(primary) = requested.split('-').next()
            && !primary.eq_ignore_ascii_case(requested)
            && let Some((_, body)) = self
                .localized_bodies
                .iter()
                .find(|(tag, _)| tag.eq_ignore_ascii_case(primary))
        {
            return body;
        }

        &self.default_body
    }
}

/// Decoded Social Copy platform guides, starter templates, and discovered `audio_synth` tool IDs
/// returned by `GET /v1/plugins` or `POST /v1/plugins/reload`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SocialCopyCatalog {
    pub copy_guides: Vec<CopyGuideItem>,
    pub copy_templates: Vec<CopyTemplateItem>,
    audio_synth_tool_ids: Vec<String>,
}

impl SocialCopyCatalog {
    /// Parses `/v1/plugins` JSON into a deterministically ordered [`SocialCopyCatalog`],
    /// validating bounds and filtering hostile or malformed entries without panicking.
    pub fn from_plugins_json(value: &Value) -> Result<Self, String> {
        let root = value
            .as_object()
            .ok_or_else(|| "plugins payload must be a JSON object".to_string())?;

        let mut copy_guides = Vec::new();
        let mut seen_guide_ids = BTreeSet::new();
        if let Some(guides_val) = root.get("copy_guides") {
            let guides_arr = guides_val
                .as_array()
                .ok_or_else(|| "copy_guides field must be a JSON array".to_string())?;
            copy_guides.reserve(guides_arr.len().min(MAX_CATALOG_COPY_GUIDES));
            for entry in guides_arr.iter().take(MAX_RAW_SOCIAL_COPY_SCAN) {
                if copy_guides.len() >= MAX_CATALOG_COPY_GUIDES {
                    break;
                }
                if let Some(item) = parse_copy_guide_entry(entry)
                    && seen_guide_ids.insert(item.platform_id.clone())
                {
                    copy_guides.push(item);
                }
            }
        }
        copy_guides.sort_by(|a, b| {
            let rank_a = canonical_guide_rank(&a.platform_id);
            let rank_b = canonical_guide_rank(&b.platform_id);
            rank_a
                .cmp(&rank_b)
                .then_with(|| a.platform_id.cmp(&b.platform_id))
        });

        let mut copy_templates = Vec::new();
        let mut seen_template_ids = BTreeSet::new();
        if let Some(templates_val) = root.get("copy_templates") {
            let templates_arr = templates_val
                .as_array()
                .ok_or_else(|| "copy_templates field must be a JSON array".to_string())?;
            copy_templates.reserve(templates_arr.len().min(MAX_CATALOG_COPY_TEMPLATES));
            for entry in templates_arr.iter().take(MAX_RAW_SOCIAL_COPY_SCAN) {
                if copy_templates.len() >= MAX_CATALOG_COPY_TEMPLATES {
                    break;
                }
                if let Some(item) = parse_copy_template_entry(entry)
                    && seen_template_ids.insert(item.id.clone())
                {
                    copy_templates.push(item);
                }
            }
        }
        copy_templates.sort_by(|a, b| {
            let rank_a = canonical_guide_rank(&a.platform_id);
            let rank_b = canonical_guide_rank(&b.platform_id);
            rank_a.cmp(&rank_b).then_with(|| a.id.cmp(&b.id))
        });

        let mut audio_synth_tool_ids = Vec::new();
        let mut seen_tts_ids = BTreeSet::new();
        if let Some(tools_arr) = root.get("media_tools").and_then(Value::as_array) {
            for entry in tools_arr.iter().take(MAX_RAW_SOCIAL_COPY_SCAN) {
                if audio_synth_tool_ids.len() >= MAX_CATALOG_COPY_TEMPLATES {
                    break;
                }
                let Some(tool_obj) = entry.get("tool").and_then(Value::as_object) else {
                    continue;
                };
                if tool_obj.get("kind").and_then(Value::as_str) != Some("audio_synth") {
                    continue;
                }
                let Some(raw_id) = tool_obj.get("id").and_then(Value::as_str) else {
                    continue;
                };
                if validate_pack_id(raw_id).is_ok()
                    && !raw_id.contains("..")
                    && seen_tts_ids.insert(raw_id.to_string())
                {
                    audio_synth_tool_ids.push(raw_id.to_string());
                }
            }
        }
        audio_synth_tool_ids.sort();

        Ok(Self {
            copy_guides,
            copy_templates,
            audio_synth_tool_ids,
        })
    }

    /// Returns `true` when at least one valid `MediaToolKind::AudioSynth` plugin is discovered.
    pub fn has_audio_synth_tool(&self) -> bool {
        !self.audio_synth_tool_ids.is_empty()
    }

    /// Returns sorted, validated identifiers of discovered `audio_synth` Media Tools.
    pub fn audio_synth_tool_ids(&self) -> &[String] {
        &self.audio_synth_tool_ids
    }

    /// Looks up a discovered platform guide by its `platform_id`.
    pub fn find_guide(&self, platform_id: &str) -> Option<&CopyGuideItem> {
        self.copy_guides
            .iter()
            .find(|guide| guide.platform_id == platform_id)
    }

    /// Looks up a discovered starter template by its `id`.
    pub fn find_template(&self, template_id: &str) -> Option<&CopyTemplateItem> {
        self.copy_templates.iter().find(|tpl| tpl.id == template_id)
    }
}

/// Constructs and validates an [`AudioSynthRequest`] from the currently active Copy Doc in
/// `editor`.
///
/// - Clean saved Copy Docs pass `copy_doc_path`; dirty unsaved drafts pass inline `text` so
///   synthesis never reads stale disk content.
/// - Language resolves from the Copy Doc's BCP-47 `language` field if set, falling back to
///   `fallback_language`.
/// - When the active Deliverable binds a timed Composition, populates `deliverable_id` and
///   `timeline_start_ticks: Some(Ticks::ZERO)` for atomic audio Clip placement; static
///   Deliverables omit timeline placement fields.
pub fn build_copy_doc_audio_synth_request(
    project: &Project,
    editor: &CopyDocEditorState,
    fallback_language: &str,
    tool_id: Option<&str>,
    voice_id: Option<&str>,
    speed: Option<f32>,
) -> Result<AudioSynthRequest, String> {
    let deliv_id = editor
        .active_deliverable_id()
        .ok_or_else(|| "copy-doc-err-no-active-doc".to_string())?;
    let copy_doc_id = editor
        .active_copy_doc_id()
        .ok_or_else(|| "copy-doc-err-no-active-doc".to_string())?;
    let deliverable = project
        .deliverables
        .get(deliv_id)
        .ok_or_else(|| "copy-doc-err-deliverable-not-found".to_string())?;
    let doc = deliverable
        .copy_docs
        .iter()
        .find(|d| d.id == copy_doc_id)
        .ok_or_else(|| "copy-doc-err-no-active-doc".to_string())?;

    let (text, copy_doc_path) = if editor.is_dirty() {
        (Some(editor.draft_content().to_string()), None)
    } else {
        (None, Some(doc.path.clone()))
    };

    let language = doc
        .language
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_language)
        .to_string();

    if validate_bcp47_language_tag(&language).is_err() {
        return Err("copy-doc-err-invalid-language".to_string());
    }

    let is_timed = project
        .compositions
        .get(&deliverable.composition_id)
        .is_some_and(|c| matches!(c.body, CompositionKind::Timed { .. }));

    let (deliverable_id, track_id, timeline_start_ticks) = if is_timed {
        (Some(deliverable.id.clone()), None, Some(Ticks::ZERO))
    } else {
        (None, None, None)
    };

    let req = AudioSynthRequest {
        text,
        copy_doc_path,
        language,
        tool_id: tool_id.map(str::to_string),
        voice_id: voice_id.map(str::to_string),
        speed,
        deliverable_id,
        track_id,
        timeline_start_ticks,
    };
    req.validate()
        .map_err(|_| "copy-doc-err-invalid-voiceover-request".to_string())?;
    Ok(req)
}

/// Exact live UTF-8/grapheme character-limit and copy-lint evaluation metrics for the UI.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveCopyGuideMetrics {
    pub platform_id: String,
    pub guide_name: String,
    pub grapheme_count: usize,
    pub utf8_byte_count: usize,
    pub limit: usize,
    pub warn_at: usize,
    pub remaining_count: usize,
    pub overflow_count: usize,
    pub fill_ratio: f32,
    pub status: CopyLimitStatusUi,
    pub hook_grapheme_count: usize,
    pub hook_limit: Option<usize>,
    pub hook_overflow: bool,
    pub hashtag_count: usize,
    pub max_hashtags: Option<usize>,
    pub hashtag_overflow: bool,
    pub has_cta: bool,
    pub missing_cta: bool,
}

/// Unsaved text the user cannot reach by opening its Copy Doc: the doc (or its Deliverable) was
/// removed, its Project is not open, or an Undo/Redo/restore/template insertion replaced the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoverableDraft {
    pub id: u64,
    pub project_title: String,
    pub copy_doc_title: String,
    pub copy_doc_path: String,
    pub text: String,
}

/// An unsaved draft that is not on screen. The visible draft is never in this list.
#[derive(Debug, Clone, PartialEq, Eq)]
struct KeptDraft {
    id: u64,
    project_dir: PathBuf,
    project_title: String,
    deliverable_id: String,
    copy_doc_id: String,
    copy_doc_title: String,
    copy_doc_path: String,
    text: String,
    /// Committed content the user last saw under this draft.
    seen_committed: String,
    external_update: bool,
    /// The Copy Doc was not in its Project at that Project's last sync.
    copy_doc_missing: bool,
    /// A forced sync replaced this text, so it never becomes its Copy Doc's draft again.
    replaced: bool,
}

impl KeptDraft {
    /// Whether this is the draft that opening the given Copy Doc shows.
    /// The path counts because an agent can reuse the ID of a removed doc for a different file.
    fn is_for(&self, open_project: Option<&Path>, deliverable_id: &str, doc: &CopyDoc) -> bool {
        !self.replaced
            && open_project == Some(self.project_dir.as_path())
            && self.deliverable_id == deliverable_id
            && self.copy_doc_id == doc.id
            && self.copy_doc_path == doc.path
    }

    /// Whether opening its Copy Doc in `open_project` brings the draft back on screen.
    fn is_reachable(&self, open_project: Option<&Path>) -> bool {
        !self.replaced
            && !self.copy_doc_missing
            && open_project == Some(self.project_dir.as_path())
    }
}

/// Pure, deterministic state machine for the tabbed Markdown Copy Doc editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyDocEditorState {
    project_dir: Option<PathBuf>,
    project_title: String,
    active_deliverable_id: Option<String>,
    active_copy_doc_id: Option<String>,
    active_copy_doc_title: String,
    active_copy_doc_path: Option<String>,
    committed_content: String,
    draft_content: String,
    kept_drafts: Vec<KeptDraft>,
    next_draft_id: u64,
    dirty: bool,
    external_update: bool,
    selected_platform_id: String,
    status_notice: Option<String>,
    error_message: Option<String>,
    preview_open: bool,
}

impl Default for CopyDocEditorState {
    fn default() -> Self {
        Self::new()
    }
}

impl CopyDocEditorState {
    /// Creates an empty Copy Doc editor state targeting the default platform guide (`"tiktok"`).
    pub fn new() -> Self {
        Self {
            project_dir: None,
            project_title: String::new(),
            active_deliverable_id: None,
            active_copy_doc_id: None,
            active_copy_doc_title: String::new(),
            active_copy_doc_path: None,
            committed_content: String::new(),
            draft_content: String::new(),
            kept_drafts: Vec::new(),
            next_draft_id: 0,
            dirty: false,
            external_update: false,
            selected_platform_id: DEFAULT_SELECTED_PLATFORM_ID.to_string(),
            status_notice: None,
            error_message: None,
            preview_open: false,
        }
    }

    pub fn active_deliverable_id(&self) -> Option<&str> {
        self.active_deliverable_id.as_deref()
    }

    pub fn active_copy_doc_id(&self) -> Option<&str> {
        self.active_copy_doc_id.as_deref()
    }

    pub fn active_copy_doc_path(&self) -> Option<&str> {
        self.active_copy_doc_path.as_deref()
    }

    pub fn committed_content(&self) -> &str {
        &self.committed_content
    }

    pub fn draft_content(&self) -> &str {
        &self.draft_content
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Returns whether unsaved text exists anywhere: on screen, on another Copy Doc, or as a
    /// recoverable draft. Quitting would lose all of it.
    pub fn has_any_dirty_draft(&self) -> bool {
        self.dirty || !self.kept_drafts.is_empty()
    }

    /// Returns whether a Copy Doc that exists in the open Project has an unsaved draft. Time
    /// Travel Restore and Turn Undo would change the content under it; recoverable drafts and
    /// other Projects' drafts are out of their reach.
    pub fn has_unsaved_draft_in_current_project(&self) -> bool {
        self.dirty || self.first_reachable_kept_draft().is_some()
    }

    /// Whether text typed in the Project at `project_dir` is kept while another one is open.
    pub(crate) fn keeps_draft_of(&self, project_dir: &Path) -> bool {
        self.kept_drafts
            .iter()
            .any(|draft| draft.project_dir == project_dir)
    }

    /// `(deliverable_id, copy_doc_id)` of an unsaved draft that is one click away but not on screen.
    pub(crate) fn first_reachable_kept_draft(&self) -> Option<(&str, &str)> {
        self.kept_drafts
            .iter()
            .find(|draft| draft.is_reachable(self.project_dir.as_deref()))
            .map(|draft| (draft.deliverable_id.as_str(), draft.copy_doc_id.as_str()))
    }

    pub(crate) fn recoverable_draft_text(&self, id: u64) -> Option<&str> {
        self.recoverable_kept_drafts()
            .find(|draft| draft.id == id)
            .map(|draft| draft.text.as_str())
    }

    fn recoverable_kept_drafts(&self) -> impl Iterator<Item = &KeptDraft> {
        self.kept_drafts
            .iter()
            .filter(|draft| !draft.is_reachable(self.project_dir.as_deref()))
    }

    /// Lists the unsaved text that opening a Copy Doc cannot bring back, oldest first.
    pub fn recoverable_drafts(&self) -> Vec<RecoverableDraft> {
        self.recoverable_kept_drafts()
            .map(|draft| RecoverableDraft {
                id: draft.id,
                project_title: draft.project_title.clone(),
                copy_doc_title: draft.copy_doc_title.clone(),
                copy_doc_path: draft.copy_doc_path.clone(),
                text: draft.text.clone(),
            })
            .collect()
    }

    /// Drops a recoverable draft for good. Returns `false` when `id` is not (or no longer) one.
    pub fn discard_recoverable_draft(&mut self, id: u64) -> bool {
        if !self.recoverable_kept_drafts().any(|draft| draft.id == id) {
            return false;
        }
        self.kept_drafts.retain(|draft| draft.id != id);
        true
    }

    /// Makes the draft of a Copy Doc whose content the user asked to replace, or of a removed doc
    /// whose ID and path a new one took over, a recoverable one. Returns the text to show when that
    /// doc is on screen.
    pub(crate) fn replace_draft_of(
        &mut self,
        deliverable_id: &str,
        copy_doc_id: &str,
    ) -> Option<String> {
        for draft in &mut self.kept_drafts {
            if draft.is_reachable(self.project_dir.as_deref())
                && draft.deliverable_id == deliverable_id
                && draft.copy_doc_id == copy_doc_id
            {
                draft.replaced = true;
            }
        }
        if !self.dirty || !self.is_open(deliverable_id, copy_doc_id) {
            return None;
        }
        self.keep_active_draft(true);
        Some(self.revert_draft())
    }

    pub(crate) fn is_open(&self, deliverable_id: &str, copy_doc_id: &str) -> bool {
        self.active_deliverable_id.as_deref() == Some(deliverable_id)
            && self.active_copy_doc_id.as_deref() == Some(copy_doc_id)
    }

    fn has_kept_draft_for(&self, deliverable_id: &str, doc: &CopyDoc) -> bool {
        self.kept_drafts
            .iter()
            .any(|draft| draft.is_for(self.project_dir.as_deref(), deliverable_id, doc))
    }

    /// Whether a Copy Doc of this Deliverable has unsaved text that is not on screen.
    pub(crate) fn deliverable_has_kept_draft(&self, deliverable_id: &str) -> bool {
        self.kept_drafts.iter().any(|draft| {
            draft.is_reachable(self.project_dir.as_deref())
                && draft.deliverable_id == deliverable_id
        })
    }

    /// Moves the visible draft, if it is unsaved, to the kept drafts.
    fn keep_active_draft(&mut self, replaced: bool) {
        if !self.dirty {
            return;
        }
        let (Some(project_dir), Some(deliverable_id), Some(copy_doc_id), Some(copy_doc_path)) = (
            self.project_dir.clone(),
            self.active_deliverable_id.clone(),
            self.active_copy_doc_id.clone(),
            self.active_copy_doc_path.clone(),
        ) else {
            return;
        };
        let id = self.next_draft_id;
        self.next_draft_id = self.next_draft_id.wrapping_add(1);
        self.kept_drafts.push(KeptDraft {
            id,
            project_dir,
            project_title: self.project_title.clone(),
            deliverable_id,
            copy_doc_id,
            copy_doc_title: self.active_copy_doc_title.clone(),
            copy_doc_path,
            text: std::mem::take(&mut self.draft_content),
            seen_committed: self.committed_content.clone(),
            external_update: self.external_update,
            copy_doc_missing: false,
            replaced,
        });
        self.dirty = false;
    }

    /// Keeps the visible draft and leaves the editor without an active Copy Doc.
    fn close_active_copy_doc(&mut self) {
        self.keep_active_draft(false);
        self.active_copy_doc_id = None;
        self.active_copy_doc_path = None;
        self.active_copy_doc_title.clear();
        self.committed_content.clear();
        self.draft_content.clear();
        self.dirty = false;
        self.external_update = false;
    }

    /// Shows `doc`, with its kept draft when it has one, and returns the text now on screen.
    fn open_copy_doc(&mut self, deliverable_id: &str, doc: &CopyDoc, committed: String) -> String {
        self.close_active_copy_doc();
        let kept = self
            .kept_drafts
            .iter()
            .position(|draft| draft.is_for(self.project_dir.as_deref(), deliverable_id, doc))
            .map(|idx| self.kept_drafts.remove(idx))
            .filter(|draft| draft.text != committed);
        match kept {
            Some(draft) => {
                self.external_update = draft.external_update || draft.seen_committed != committed;
                self.draft_content = draft.text;
                self.dirty = true;
            }
            None => self.draft_content.clone_from(&committed),
        }
        self.active_deliverable_id = Some(deliverable_id.to_string());
        self.active_copy_doc_id = Some(doc.id.clone());
        self.active_copy_doc_path = Some(doc.path.clone());
        self.active_copy_doc_title.clone_from(&doc.title);
        self.committed_content = committed;
        self.draft_content.clone()
    }

    /// Makes `mirror`'s Project the open one, putting another Project's visible draft away first.
    fn open_project(&mut self, mirror: &ReadOnlyMirror) {
        if self.project_dir.as_deref() != Some(mirror.project_dir()) {
            self.clear_for_project_switch();
            self.project_dir = Some(mirror.project_dir().to_path_buf());
        }
        self.project_title.clone_from(&mirror.project().title);
    }

    /// Notes which kept drafts of the open Project lost their Copy Doc, and drops those whose
    /// text is already committed (a save that landed after the user moved on).
    fn refresh_kept_drafts(&mut self, mirror: &ReadOnlyMirror) {
        self.kept_drafts.retain_mut(|draft| {
            if draft.project_dir != mirror.project_dir() {
                return true;
            }
            let doc = mirror
                .project()
                .deliverables
                .get(&draft.deliverable_id)
                .and_then(|d| {
                    d.copy_docs
                        .iter()
                        .find(|doc| doc.id == draft.copy_doc_id && doc.path == draft.copy_doc_path)
                });
            draft.copy_doc_missing = doc.is_none();
            doc.and_then(|doc| mirror.copy_docs().get(&doc.path)) != Some(&draft.text)
        });
    }

    pub fn has_external_update(&self) -> bool {
        self.external_update
    }

    pub fn selected_platform_id(&self) -> &str {
        &self.selected_platform_id
    }

    pub fn status_notice(&self) -> Option<&str> {
        self.status_notice.as_deref()
    }

    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    /// Returns whether the Copy Doc surface is showing rendered Markdown preview mode.
    pub fn is_preview_open(&self) -> bool {
        self.preview_open
    }

    /// Sets whether the Copy Doc surface shows rendered Markdown preview mode.
    pub fn set_preview_open(&mut self, open: bool) {
        self.preview_open = open;
    }

    /// Toggles between editing the Markdown source and previewing its rendered Markdown.
    pub fn toggle_preview(&mut self) {
        self.preview_open = !self.preview_open;
    }

    pub fn set_status_notice(&mut self, notice: Option<String>) {
        self.status_notice = notice;
    }

    pub fn set_error_message(&mut self, error: Option<String>) {
        if error.is_some() {
            self.status_notice = None;
        }
        self.error_message = error;
    }

    /// Clears document-bound editor state when switching or closing a Project. Unsaved text stays
    /// with its Project: it comes back when that Project opens again, and is recoverable until then.
    pub fn clear_for_project_switch(&mut self) {
        self.close_active_copy_doc();
        self.project_dir = None;
        self.project_title.clear();
        self.active_deliverable_id = None;
        self.status_notice = None;
        self.error_message = None;
        self.preview_open = false;
    }

    /// Selects the active Social Copy Helper platform guide ID.
    pub fn select_platform(&mut self, platform_id: impl Into<String>) {
        let next = platform_id.into();
        if !next.trim().is_empty() {
            self.selected_platform_id = next;
        }
    }

    /// Updates the in-memory draft buffer from user typing and refreshes `dirty`.
    pub fn set_draft_content(&mut self, next: String) {
        if self.draft_content == next {
            return;
        }
        self.draft_content = next;
        self.dirty = self.draft_content != self.committed_content;
        if !self.dirty {
            self.external_update = false;
        }
        self.status_notice = None;
        self.error_message = None;
    }

    /// Discards unsaved draft edits and restores the latest committed Copy Doc content.
    pub fn revert_draft(&mut self) -> String {
        self.draft_content = self.committed_content.clone();
        self.dirty = false;
        self.external_update = false;
        self.status_notice = None;
        self.error_message = None;
        self.draft_content.clone()
    }

    /// Accepts an external update received while dirty, replacing the draft with committed content.
    pub fn accept_external_update(&mut self) -> String {
        self.revert_draft()
    }

    /// Reconciles editor state against the latest `ReadOnlyMirror` snapshot or WS diff.
    ///
    /// Returns `Some(new_text)` whenever the caller should replace the UI `TextEdit` buffer
    /// (on initial load, Copy Doc/Deliverable switch, clean external update, or a forced reload
    /// after Undo/Redo/Time Travel restore/template insertion). An update that arrives while
    /// `dirty == true` leaves the draft alone and sets `has_external_update() == true`, unless
    /// `force_replace_draft` is set: then the new content is shown and the replaced text is kept as
    /// a recoverable draft. No sync ever drops unsaved text.
    pub fn sync_with_mirror(
        &mut self,
        mirror: &ReadOnlyMirror,
        selected_deliverable_id: Option<&str>,
        force_replace_draft: bool,
    ) -> Option<String> {
        let had_target = self.active_copy_doc_id.is_some() || !self.draft_content.is_empty();
        self.open_project(mirror);

        let project = mirror.project();
        let deliverable = resolve_active_deliverable_id(project, selected_deliverable_id)
            .and_then(|id| project.deliverables.get(id));
        let resolved = deliverable.and_then(|deliverable| {
            let docs = &deliverable.copy_docs;
            let active = self
                .active_copy_doc_id
                .as_deref()
                .and_then(|id| docs.iter().find(|d| d.id == id));
            let stays = self.active_deliverable_id.as_ref() == Some(&deliverable.id);
            // Coming back to a Deliverable, unsaved text matters more than the first tab.
            let doc = active
                .filter(|_| stays)
                .or_else(|| docs.iter().find(|d| self.has_kept_draft_for(&deliverable.id, d)))
                .or(active)
                .or_else(|| docs.first())?;
            Some((deliverable, doc))
        });

        let new_text = if let Some((deliverable, doc)) = resolved {
            self.sync_with_copy_doc(mirror, &deliverable.id, doc, force_replace_draft)
        } else {
            self.close_active_copy_doc();
            self.active_deliverable_id = deliverable.map(|d| d.id.clone());
            had_target.then(String::new)
        };
        self.refresh_kept_drafts(mirror);
        new_text
    }

    fn sync_with_copy_doc(
        &mut self,
        mirror: &ReadOnlyMirror,
        deliverable_id: &str,
        doc: &CopyDoc,
        force_replace_draft: bool,
    ) -> Option<String> {
        let next_committed = mirror
            .copy_docs()
            .get(&doc.path)
            .cloned()
            .unwrap_or_default();

        let target_changed = self.active_deliverable_id.as_deref() != Some(deliverable_id)
            || self.active_copy_doc_id.as_deref() != Some(doc.id.as_str())
            || self.active_copy_doc_path.as_deref() != Some(doc.path.as_str());
        if target_changed {
            return Some(self.open_copy_doc(deliverable_id, doc, next_committed));
        }

        self.active_copy_doc_title.clone_from(&doc.title);
        if self.committed_content == next_committed {
            return None;
        }
        if self.draft_content == next_committed {
            self.committed_content = next_committed;
            self.dirty = false;
            self.external_update = false;
            return None;
        }
        if self.dirty && !force_replace_draft {
            self.committed_content = next_committed;
            self.external_update = true;
            return None;
        }
        self.keep_active_draft(true);
        self.committed_content.clone_from(&next_committed);
        self.draft_content.clone_from(&next_committed);
        self.external_update = false;
        Some(next_committed)
    }

    /// Switches the active attached Copy Doc tab on the active Deliverable, returning its
    /// committed content when switching to a different Copy Doc. Returns `None` when
    /// `copy_doc_id` is already active on the active Deliverable so unsaved drafts are preserved.
    pub fn select_copy_doc(
        &mut self,
        mirror: &ReadOnlyMirror,
        selected_deliverable_id: Option<&str>,
        copy_doc_id: &str,
    ) -> Option<String> {
        let project = mirror.project();
        let deliverable_id = resolve_active_deliverable_id(project, selected_deliverable_id)?;
        let deliverable = project.deliverables.get(deliverable_id)?;
        let doc = deliverable.copy_docs.iter().find(|d| d.id == copy_doc_id)?;

        if self.project_dir.as_deref() == Some(mirror.project_dir())
            && self.active_deliverable_id.as_deref() == Some(deliverable_id)
            && self.active_copy_doc_id.as_deref() == Some(doc.id.as_str())
        {
            return None;
        }

        let committed = mirror
            .copy_docs()
            .get(&doc.path)
            .cloned()
            .unwrap_or_default();

        self.open_project(mirror);
        let draft = self.open_copy_doc(deliverable_id, doc, committed);
        self.refresh_kept_drafts(mirror);
        self.status_notice = None;
        self.error_message = None;
        Some(draft)
    }

    /// Validates the active Copy Doc target and draft body, building an atomic undoable
    /// `UpdateCopyDoc` [`Transaction`] for `zondad`.
    pub fn build_save_transaction(&self, tx_label: String) -> Result<Transaction, String> {
        let Some(deliverable_id) = self.active_deliverable_id.as_deref() else {
            return Err("copy-doc-err-no-active-doc".to_string());
        };
        let Some(copy_doc_id) = self.active_copy_doc_id.as_deref() else {
            return Err("copy-doc-err-no-active-doc".to_string());
        };
        if self.draft_content.len() > MAX_COPY_DOC_BYTES {
            return Err("copy-doc-err-content-too-large".to_string());
        }
        if self.draft_content.contains('\0') {
            return Err("copy-doc-err-content-nul".to_string());
        }
        validate_copy_doc_content(&self.draft_content)
            .map_err(|_| "copy-doc-err-invalid-content".to_string())?;

        let label = if tx_label.trim().is_empty() {
            "Update Copy Doc".to_string()
        } else {
            tx_label
        };

        Transaction::single(
            label,
            Command::UpdateCopyDoc {
                deliverable_id: deliverable_id.to_string(),
                copy_doc_id: copy_doc_id.to_string(),
                content: self.draft_content.clone(),
            },
        )
        .map_err(|_| "copy-doc-err-invalid-tx".to_string())
    }

    /// Derives a collision-free `CopyDoc` ID and `docs/*.md` path on `deliverable_id` and
    /// builds a validated atomic `CreateCopyDoc` [`Transaction`] for `zondad`.
    pub fn build_create_copy_doc_transaction(
        project: &Project,
        existing_copy_docs: &BTreeMap<String, String>,
        deliverable_id: &str,
        default_title: &str,
        language: Option<String>,
        tx_label: String,
    ) -> Result<(CopyDoc, Transaction), String> {
        validate_identifier(deliverable_id, "deliverable_id")
            .map_err(|_| "copy-doc-err-invalid-deliverable".to_string())?;
        let Some(deliverable) = project.deliverables.get(deliverable_id) else {
            return Err("copy-doc-err-deliverable-not-found".to_string());
        };

        let sanitized_lang = match language {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    validate_bcp47_language_tag(trimmed)
                        .map_err(|_| "copy-doc-err-invalid-language".to_string())?;
                    Some(trimmed.to_string())
                }
            }
            None => None,
        };

        let mut occupied_paths: BTreeSet<&str> =
            existing_copy_docs.keys().map(String::as_str).collect();
        for deliv in project.deliverables.values() {
            for doc in &deliv.copy_docs {
                occupied_paths.insert(doc.path.as_str());
            }
        }
        let existing_ids: BTreeSet<&str> = deliverable
            .copy_docs
            .iter()
            .map(|doc| doc.id.as_str())
            .collect();

        let mut chosen: Option<(String, String)> = None;
        for idx in 1..=MAX_NEW_COPY_DOC_ATTEMPTS {
            let candidate_id = format!("copy-doc-{idx}");
            let candidate_path = if idx == 1 {
                "docs/copy.md".to_string()
            } else {
                format!("docs/copy-{idx}.md")
            };
            if !existing_ids.contains(candidate_id.as_str())
                && !occupied_paths.contains(candidate_path.as_str())
            {
                let validated_path = validate_copy_doc_path(&candidate_path)
                    .map_err(|_| "copy-doc-err-path-allocation-failed".to_string())?;
                chosen = Some((candidate_id, validated_path));
                break;
            }
        }

        let Some((id, path)) = chosen else {
            return Err("copy-doc-err-path-allocation-failed".to_string());
        };

        let title = if default_title.trim().is_empty() {
            "Copy Doc".to_string()
        } else {
            default_title.trim().to_string()
        };

        let copy_doc = CopyDoc {
            id,
            title: title.clone(),
            path,
            language: sanitized_lang,
        };
        copy_doc
            .validate()
            .map_err(|_| "copy-doc-err-invalid-tx".to_string())?;

        let initial_body = format!("# {title}\n\n");
        let label = if tx_label.trim().is_empty() {
            "Create Copy Doc".to_string()
        } else {
            tx_label
        };

        let tx = Transaction::single(
            label,
            Command::CreateCopyDoc {
                deliverable_id: deliverable_id.to_string(),
                copy_doc: copy_doc.clone(),
                content: initial_body,
            },
        )
        .map_err(|_| "copy-doc-err-invalid-tx".to_string())?;

        Ok((copy_doc, tx))
    }
}

/// Counts Unicode extended grapheme clusters (UAX #29) accurately across arbitrary UTF-8 strings,
/// combining marks (`e` + U+0301), Spanish characters (`áéíóúñ¿¡`), and ZWJ/flag emojis.
pub fn count_graphemes(text: &str) -> usize {
    UnicodeSegmentation::graphemes(text, true).count()
}

/// Counts social `#hashtag` tokens in Markdown copy while ignoring Markdown `# Heading` syntax
/// and URL `#fragment` anchors.
pub fn count_hashtags(content: &str) -> usize {
    let mut count = 0usize;
    let mut prev: Option<char> = None;
    let mut chars = content.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '#' {
            let valid_before = match prev {
                None => true,
                Some(p) => {
                    p.is_whitespace()
                        || matches!(p, '(' | '[' | '{' | '"' | '\'' | '¡' | '¿' | ',' | ';')
                }
            };
            let valid_after = chars
                .peek()
                .is_some_and(|next| next.is_alphanumeric() || *next == '_');
            if valid_before && valid_after {
                count = count.saturating_add(1);
            }
        }
        prev = Some(ch);
    }

    count
}

/// Measures the opening hook / lead line in Unicode extended grapheme clusters, skipping blank
/// lines, Markdown ATX heading lines, and horizontal rules, falling back to the first heading.
pub fn measure_hook_graphemes(content: &str) -> usize {
    let mut first_heading_text: Option<&str> = None;

    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || is_horizontal_rule(trimmed) {
            continue;
        }
        if let Some(heading_text) = strip_markdown_heading(trimmed) {
            if first_heading_text.is_none() && !heading_text.is_empty() {
                first_heading_text = Some(heading_text);
            }
            continue;
        }
        return count_graphemes(trimmed);
    }

    first_heading_text.map_or(0, count_graphemes)
}

/// Detects whether a Copy Doc contains a Call-To-Action (CTA) heading, link, or prompt cue
/// across English and Spanish copy conventions.
pub fn detect_cta(content: &str) -> bool {
    const CTA_CUES: &[&str] = &[
        "cta:",
        "link in bio",
        "enlace en bio",
        "enlace en la bio",
        "link below",
        "enlace abajo",
        "comment ",
        "comenta",
        "save this",
        "guarda este",
        "guarda esta",
        "guárdalo",
        "guardalo",
        "share this",
        "comparte",
        "subscribe",
        "suscríbete",
        "suscribete",
        "follow ",
        "síguenos",
        "siguenos",
        "sígueme",
        "sigueme",
        "download",
        "descarga",
        "sign up",
        "regístrate",
        "registrate",
        "learn more",
        "más información",
        "mas informacion",
        "cuéntanos",
        "cuentanos",
        "tell us",
        "let us know",
        "dm us",
        "escríbenos",
        "escribenos",
        "try it",
        "pruébalo",
        "pruebalo",
        "join us",
        "únete",
        "unete",
    ];

    let mut line_lower = String::new();
    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        line_lower.clear();
        for ch in trimmed.chars() {
            for lc in ch.to_lowercase() {
                line_lower.push(lc);
            }
        }
        if let Some(heading_text) = strip_markdown_heading(&line_lower)
            && (heading_text == "cta"
                || heading_text.contains("call to action")
                || heading_text.contains("call-to-action")
                || heading_text.contains("llamada a la acción")
                || heading_text.contains("llamado a la acción")
                || heading_text.contains("llamada a la accion")
                || heading_text.contains("llamado a la accion"))
        {
            return true;
        }
        if line_lower.contains("](http://") || line_lower.contains("](https://") {
            return true;
        }
        if CTA_CUES.iter().any(|cue| line_lower.contains(cue)) {
            return true;
        }
    }

    false
}

/// Evaluates `content` live against `guide` using exact UAX #29 extended grapheme clusters.
pub fn evaluate_copy_guide_live(guide: &CopyGuideItem, content: &str) -> LiveCopyGuideMetrics {
    let grapheme_count = count_graphemes(content);
    let utf8_byte_count = content.len();
    let limit = guide.max_graphemes.max(1);
    let warn_at = guide.warn_at_graphemes.clamp(1, limit);
    let remaining_count = limit.saturating_sub(grapheme_count);
    let overflow_count = grapheme_count.saturating_sub(limit);

    let status = if grapheme_count > limit {
        CopyLimitStatusUi::Overflow
    } else if grapheme_count >= warn_at {
        CopyLimitStatusUi::Warning
    } else {
        CopyLimitStatusUi::Ok
    };

    let fill_ratio = (grapheme_count as f32 / limit as f32).clamp(0.0, 1.0);
    let hook_grapheme_count = measure_hook_graphemes(content);
    let hook_overflow = guide
        .hook_max_graphemes
        .is_some_and(|hook_lim| hook_grapheme_count > hook_lim);
    let hashtag_count = count_hashtags(content);
    let hashtag_overflow = guide
        .max_hashtags
        .is_some_and(|max_tags| hashtag_count > max_tags);
    let has_cta = detect_cta(content);
    let missing_cta = guide.recommend_cta && !has_cta;

    LiveCopyGuideMetrics {
        platform_id: guide.platform_id.clone(),
        guide_name: guide.name.clone(),
        grapheme_count,
        utf8_byte_count,
        limit,
        warn_at,
        remaining_count,
        overflow_count,
        fill_ratio,
        status,
        hook_grapheme_count,
        hook_limit: guide.hook_max_graphemes,
        hook_overflow,
        hashtag_count,
        max_hashtags: guide.max_hashtags,
        hashtag_overflow,
        has_cta,
        missing_cta,
    }
}

/// Resolves the active Deliverable ID in `project` deterministically, falling back to the
/// first Deliverable in `BTreeMap` order when `selected_deliverable_id` is unset or missing.
pub fn resolve_active_deliverable_id<'a>(
    project: &'a Project,
    selected_deliverable_id: Option<&str>,
) -> Option<&'a str> {
    if let Some(selected) = selected_deliverable_id
        && let Some((id, _)) = project.deliverables.get_key_value(selected)
    {
        return Some(id.as_str());
    }
    project.deliverables.keys().next().map(String::as_str)
}

/// Returns the deterministic Rune element key for a Social Copy platform guide chip.
pub fn copy_doc_guide_chip_key(platform_id: &str) -> String {
    format!("copy-doc-guide-chip-{}", sanitize_key_segment(platform_id))
}

/// Returns the deterministic Rune element key for a 1-click starter template button.
pub fn copy_doc_template_btn_key(template_id: &str) -> String {
    format!(
        "copy-doc-template-btn-{}",
        sanitize_key_segment(template_id)
    )
}

/// Returns the localized display name for a Social Copy platform guide via Fluent `.ftl`,
/// falling back to `guide.name` for custom/third-party plugin guides.
pub fn localized_guide_name(catalog: &I18nCatalog, guide: &CopyGuideItem) -> String {
    let key = format!(
        "copy-guide-name-{}",
        sanitize_key_segment(&guide.platform_id)
    );
    let resolved = catalog.lookup(&key);
    if resolved == key {
        guide.name.clone()
    } else {
        resolved
    }
}

/// Returns the localized display name for a Social Copy starter template via Fluent `.ftl`,
/// falling back to `template.name` for custom/third-party plugin templates.
pub fn localized_template_name(catalog: &I18nCatalog, template: &CopyTemplateItem) -> String {
    let key = format!("copy-template-name-{}", sanitize_key_segment(&template.id));
    let resolved = catalog.lookup(&key);
    if resolved == key {
        template.name.clone()
    } else {
        resolved
    }
}

const MAX_COPY_DOC_PREVIEW_CHARS: usize = 256;

/// Per-frame memoization cache for live Social Copy Helper metrics so repeated `view()` rebuilds
/// on unchanged drafts or large Copy Docs avoid redundant grapheme/CTA re-scans.
#[derive(Debug, Default)]
pub(crate) struct CopyDocMetricsCache {
    draft: String,
    platform_id: String,
    guide_name: String,
    max_graphemes: usize,
    warn_at_graphemes: usize,
    hook_max_graphemes: Option<usize>,
    max_hashtags: Option<usize>,
    recommend_cta: bool,
    metrics: Option<LiveCopyGuideMetrics>,
    compute_count: usize,
}

impl CopyDocMetricsCache {
    pub(crate) fn get_or_compute(
        &mut self,
        draft: &str,
        guide: &CopyGuideItem,
    ) -> LiveCopyGuideMetrics {
        if let Some(cached) = self.metrics.as_ref()
            && self.draft == draft
            && self.platform_id == guide.platform_id
            && self.guide_name == guide.name
            && self.max_graphemes == guide.max_graphemes
            && self.warn_at_graphemes == guide.warn_at_graphemes
            && self.hook_max_graphemes == guide.hook_max_graphemes
            && self.max_hashtags == guide.max_hashtags
            && self.recommend_cta == guide.recommend_cta
        {
            return cached.clone();
        }
        self.draft.clear();
        self.draft.push_str(draft);
        self.platform_id.clear();
        self.platform_id.push_str(&guide.platform_id);
        self.guide_name.clear();
        self.guide_name.push_str(&guide.name);
        self.max_graphemes = guide.max_graphemes;
        self.warn_at_graphemes = guide.warn_at_graphemes;
        self.hook_max_graphemes = guide.hook_max_graphemes;
        self.max_hashtags = guide.max_hashtags;
        self.recommend_cta = guide.recommend_cta;
        let computed = evaluate_copy_guide_live(guide, draft);
        self.metrics = Some(computed.clone());
        self.compute_count = self.compute_count.saturating_add(1);
        computed
    }

    #[cfg(test)]
    pub(crate) fn compute_count(&self) -> usize {
        self.compute_count
    }
}

fn allocate_unique_key_segment(seen: &mut HashSet<String>, raw_id: &str) -> String {
    let base = sanitize_key_segment(raw_id);
    if seen.insert(base.clone()) {
        return base;
    }
    for suffix in 2u32..=999 {
        let candidate = format!("{base}-{suffix}");
        if seen.insert(candidate.clone()) {
            return candidate;
        }
    }
    format!("{base}-{}", seen.len().saturating_add(1))
}

fn copy_doc_preview_snippet(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars));
    for ch in raw.chars().take(max_chars) {
        if ch == '\n' || ch == '\r' {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

/// Returns true when `ev` is the platform primary save shortcut (`Cmd+S` / `Ctrl+S`).
pub(crate) fn is_copy_doc_save_shortcut(ev: &KeyEvent) -> bool {
    if ev.mods.alt || ev.mods.shift {
        return false;
    }
    ev.is_command('s')
        || ((ev.mods.cmd || ev.mods.ctrl || ev.mods.logo)
            && matches!(&ev.key, Key::Text(s) if s.eq_ignore_ascii_case("s")))
}

/// Renders the Studio Markdown Copy Doc editor: the Deliverable's Copy Docs as a list, the editing
/// surface for the selected one, live Social Copy Helper character-limit meters and 1-click
/// starter template actions. It sits in the chat pane's scrolling content, on `bg_canvas`.
pub(crate) fn view_copy_doc_editor_pane(
    s: &ShellState,
    mirror: &ReadOnlyMirror,
    _overlays: &mut Vec<El>,
) -> El {
    let t = s.theme;
    let catalog = &s.catalog;
    let editor = &s.copy_doc_editor;
    let project = mirror.project();
    let selected_deliv_id = s.layout.selection().selected_deliverable_id.as_deref();
    let active_deliverable = resolve_active_deliverable_id(project, selected_deliv_id)
        .and_then(|id| project.deliverables.get(id));

    let editor_heading = catalog.lookup("copy-doc-editor-heading");
    let new_btn_label = catalog.lookup("copy-doc-new-btn");
    let new_btn_tooltip = catalog.lookup("copy-doc-new-tooltip");

    // The pane's tab already names it, so the heading only labels the region.
    let mut panel = col()
        .key(COPY_DOC_EDITOR_PANEL_KEY)
        .label(editor_heading)
        .w_full()
        .min_w(0.0)
        .gap(12.0);

    // 1. Header row: active Deliverable on the left, saved state + New on the right
    let mut header_row = row()
        .key("copy-doc-editor-header")
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_end()
        .gap(8.0);

    if let Some(deliv) = active_deliverable {
        let mut deliv_args = FluentArgs::new();
        deliv_args.set("name", deliv.name.clone());
        let deliv_badge_text = catalog.lookup_args("copy-doc-deliverable-label", &deliv_args);
        header_row = header_row.child(
            text(deliv_badge_text)
                .key("copy-doc-deliverable-badge")
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.5, 500.0))
                .color(t.text_secondary),
        );
    }

    let mut header_actions = row().key("copy-doc-header-actions").items_center().gap(8.0);

    let live_draft = s.copy_doc_edit.text.as_str();
    let live_dirty = editor.active_copy_doc_id().is_some()
        && (editor.is_dirty() || live_draft != editor.committed_content());

    if editor.active_copy_doc_id().is_some() {
        let is_dirty = live_dirty;
        let badge_text = if is_dirty {
            catalog.lookup("copy-doc-dirty-badge")
        } else {
            catalog.lookup("copy-doc-saved-badge")
        };
        header_actions = header_actions.child(
            text(badge_text)
                .key(COPY_DOC_DIRTY_BADGE_KEY)
                .font(DirectionCTheme::sans(11.0, 500.0))
                .color(if is_dirty {
                    t.accent_amber
                } else {
                    t.status_ok
                }),
        );
    }

    let can_create_doc = active_deliverable.is_some();
    let new_visible = new_btn_label.clone();
    let mut new_btn = zonda_button_quiet(new_btn_label, &s.kit)
        .help(new_btn_tooltip)
        .disabled(!can_create_doc)
        .label_with(move |font, ink| {
            text(new_visible)
                .min_w(0.0)
                .truncate()
                .font(font)
                .color(if can_create_doc { ink } else { t.text_muted })
        });
    if can_create_doc {
        new_btn = new_btn.on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.trigger_create_copy_doc();
        });
    }
    header_actions = header_actions.child(
        new_btn
            .build(&s.kit)
            .key(COPY_DOC_NEW_BTN_KEY)
            .shrink()
            .min_w(0.0),
    );

    header_row = header_row.child(header_actions);
    panel = panel.child(header_row);
    panel = panel.children(view_recoverable_drafts(s));

    // No Deliverable fallback
    let Some(deliverable) = active_deliverable else {
        let no_deliv = catalog.lookup("copy-doc-no-deliverable");
        return panel.child(
            text(no_deliv)
                .key("copy-doc-preview-list")
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                .color(t.text_muted),
        );
    };

    // 2. Attached Copy Docs as list rows (title + path, then a one-line preview), preserving the
    //    copy-doc-preview-list / copy-doc-card-{idx} / copy-doc-title-{idx} / copy-doc-path-{idx}
    //    / copy-doc-body-{idx} keys
    let mut tabs_strip = col()
        .key("copy-doc-preview-list")
        .w_full()
        .min_w(0.0);

    if deliverable.copy_docs.is_empty() {
        let empty_hint = catalog.lookup("copy-doc-empty-hint");
        tabs_strip = tabs_strip.child(
            text(empty_hint)
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                .color(t.text_muted),
        );
    } else {
        let active_doc_id = editor.active_copy_doc_id();
        for (idx, doc) in deliverable.copy_docs.iter().enumerate() {
            let is_selected = active_doc_id == Some(doc.id.as_str());
            let doc_id_owned = doc.id.clone();
            let raw_body = mirror
                .copy_docs()
                .get(&doc.path)
                .map_or("", String::as_str);
            let preview_body = copy_doc_preview_snippet(raw_body, MAX_COPY_DOC_PREVIEW_CHARS);

            let title_text = doc.title.clone();
            let path_text = doc.path.clone();
            let unsaved_mark = editor
                .has_kept_draft_for(&deliverable.id, doc)
                .then(|| unsaved_mark(s, format!("copy-doc-unsaved-{idx}")));
            let title_block = col()
                .w_full()
                .min_w(0.0)
                .gap(1.0)
                .child(
                    row()
                        .key(format!("copy-doc-card-head-{idx}"))
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .gap(8.0)
                        .child(
                            text(title_text.clone())
                                .key(format!("copy-doc-title-{idx}"))
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate()
                                .font(DirectionCTheme::sans(
                                    12.0,
                                    if is_selected { 600.0 } else { 500.0 },
                                ))
                                .color(if is_selected {
                                    t.text_primary
                                } else {
                                    t.text_secondary
                                }),
                        )
                        .children(unsaved_mark)
                        .child(
                            text(path_text)
                                .key(format!("copy-doc-path-{idx}"))
                                .shrink()
                                .min_w(0.0)
                                .truncate()
                                .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                                .color(t.text_muted),
                        ),
                )
                .child(
                    text(preview_body)
                        .key(format!("copy-doc-body-{idx}"))
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.0, 400.0))
                        .color(t.text_muted),
                );

            let card = ListRow::new(title_text)
                .key(format!("copy-doc-card-{idx}"))
                .control_size(ControlSize::Small)
                .selected(is_selected)
                .title_with(move |_font, _ink| title_block)
                .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.select_copy_doc_tab(doc_id_owned.clone());
                })
                .build(&s.kit)
                .fill(if is_selected {
                    t.bg_surface_raised
                } else {
                    t.bg_canvas
                });
            tabs_strip = tabs_strip.child(card);
        }
    }
    panel = panel.child(tabs_strip);

    // External update banner (shown when an agent or external edit updates the active doc while dirty)
    if editor.has_external_update() {
        let notice_text = catalog.lookup("copy-doc-external-update-notice");
        let reload_label = catalog.lookup("copy-doc-reload-external-btn");
        let reload_btn = zonda_button_secondary(reload_label, &s.kit)
            .on_press(|s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.accept_external_copy_doc_update();
            })
            .build(&s.kit)
            .key(COPY_DOC_RELOAD_EXTERNAL_BTN_KEY)
            .shrink()
            .min_w(0.0);
        panel = panel.child(
            zonda_callout_banner(
                COPY_DOC_SYNC_NOTICE_KEY,
                CalloutVariant::Warning,
                notice_text,
                &s.kit,
            )
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .justify_end()
                    .child(reload_btn),
            ),
        );
    }

    // Inline error or confirmed status notice feedback
    if let Some(err) = editor.error_message() {
        panel = panel.child(zonda_callout_banner(
            "copy-doc-error-banner",
            CalloutVariant::Danger,
            err.to_string(),
            &s.kit,
        ));
    } else if let Some(notice) = editor.status_notice() {
        panel = panel.child(zonda_callout_banner(
            "copy-doc-status-notice",
            CalloutVariant::Success,
            notice.to_string(),
            &s.kit,
        ));
    }

    // 3. Editor Toolbar + Multi-line Markdown Text Input (when an attached Copy Doc is active)
    let has_active_doc = editor.active_copy_doc_id().is_some();
    let can_save = has_active_doc && live_dirty;
    let can_revert = has_active_doc && live_dirty;
    let can_undo = s.is_daemon_command_enabled("edit.undo");
    let can_redo = s.is_daemon_command_enabled("edit.redo");

    let save_label = catalog.lookup("copy-doc-save-btn");
    let save_tooltip = catalog
        .lookup("copy-doc-save-tooltip")
        .replace("Mod+S", &format_shortcut_display("Mod+S"));
    let revert_label = catalog.lookup("copy-doc-revert-btn");
    let revert_tooltip = catalog.lookup("copy-doc-revert-tooltip");
    let undo_label = catalog.lookup("copy-doc-undo-btn");
    let redo_label = catalog.lookup("copy-doc-redo-btn");

    let preview_open = editor.is_preview_open();
    let preview_label = catalog.lookup(if preview_open {
        "copy-doc-edit-btn"
    } else {
        "copy-doc-preview-btn"
    });
    let preview_tooltip = catalog.lookup(if preview_open {
        "copy-doc-edit-tooltip"
    } else {
        "copy-doc-preview-tooltip"
    });
    let preview_visible = preview_label.clone();
    let preview_base = if preview_open {
        zonda_button_secondary(preview_label, &s.kit)
    } else {
        zonda_button_quiet(preview_label, &s.kit)
    };
    let preview_toggle = preview_base
        .help(preview_tooltip)
        .pressed(preview_open)
        .label_with(move |font, ink| {
            text(preview_visible)
                .min_w(0.0)
                .truncate()
                .font(font)
                .color(if preview_open { t.accent_amber } else { ink })
        })
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.copy_doc_editor.toggle_preview();
        })
        .build(&s.kit)
        .key("copy-doc-preview-toggle")
        .shrink()
        .min_w(0.0);

    let save_visible = save_label.clone();
    let mut save_btn = if can_save {
        zonda_button_primary(save_label, &s.kit)
    } else {
        zonda_button_quiet(save_label, &s.kit).disabled(true)
    };
    if can_save {
        save_btn = save_btn.on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.trigger_save_copy_doc();
        });
    }
    let save_btn = save_btn
        .help(save_tooltip)
        .label_with(move |font, ink| {
            text(save_visible)
                .min_w(0.0)
                .truncate()
                .font(font)
                .color(if can_save { ink } else { t.text_muted })
        })
        .build(&s.kit)
        .key(COPY_DOC_SAVE_BTN_KEY)
        .shrink()
        .min_w(0.0);

    let revert_visible = revert_label.clone();
    let mut revert_btn = zonda_button_quiet(revert_label, &s.kit)
        .disabled(!can_revert)
        .label_with(move |font, ink| {
            text(revert_visible)
                .min_w(0.0)
                .truncate()
                .font(font)
                .color(if can_revert { ink } else { t.text_muted })
        });
    if can_revert {
        revert_btn = revert_btn.on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.revert_copy_doc_draft();
        });
    }
    let revert_btn = revert_btn
        .help(revert_tooltip)
        .build(&s.kit)
        .key(COPY_DOC_REVERT_BTN_KEY)
        .shrink()
        .min_w(0.0);

    let toolbar = row()
        .key("copy-doc-toolbar")
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .key("copy-doc-toolbar-primary")
                .items_center()
                .gap(4.0)
                .child(save_btn)
                .child(revert_btn),
        )
        .child(
            row()
                .key("copy-doc-toolbar-history")
                .items_center()
                .gap(4.0)
                .child(preview_toggle)
                .child(view_small_action_btn(
                    &s.kit,
                    t,
                    COPY_DOC_UNDO_BTN_KEY,
                    undo_label,
                    can_undo,
                    |s| s.trigger_copy_doc_undo(),
                ))
                .child(view_small_action_btn(
                    &s.kit,
                    t,
                    COPY_DOC_REDO_BTN_KEY,
                    redo_label,
                    can_redo,
                    |s| s.trigger_copy_doc_redo(),
                )),
        );

    // Multi-line Markdown editor well, or the rendered Markdown preview.
    let editor_surface = if preview_open {
        let preview_aria = catalog.lookup("copy-doc-preview-aria-label");
        let preview_text = s.copy_doc_edit.text.clone();
        col()
            .key("copy-doc-preview-pane")
            .label(preview_aria)
            .w_full()
            .min_w(0.0)
            .min_h(74.0)
            .max_h(240.0)
            .px(10.0)
            .py(8.0)
            .fill(t.bg_surface)
            .scroll(ScrollSpec::default())
            .child(
                Markdown::new(preview_text)
                    .key("copy-doc-markdown-preview")
                    .style(zonda_markdown_style(&s.kit, &t))
                    .selectable(true)
                    .wrap_anywhere(true)
                    .build(&s.kit)
                    .w_full()
                    .min_w(0.0),
            )
            .scroll_bar_styled(zonda_scroll_bar_style(&s.kit, &t))
    } else {
        let editor_placeholder = catalog.lookup("copy-doc-editor-placeholder");
        let editor_aria = catalog.lookup("copy-doc-editor-aria-label");
        let editor_field = TextArea::new(&s.copy_doc_edit)
            .plain()
            .width(None)
            .rows(3)
            .max_height(92.0)
            .return_inserts_newline(true)
            // Without a Copy Doc there is nowhere to keep or save what is typed.
            .read_only(!has_active_doc)
            .label(editor_aria)
            .placeholder(editor_placeholder)
            .caret_color(t.accent_amber)
            .on_edit(|s: &mut ShellState| {
                s.copy_doc_edit_pending_sync = true;
                &mut s.copy_doc_edit
            })
            .on_submit(|s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_save_copy_doc();
            })
            .on_key(|s: &mut ShellState, ev: &KeyEvent, tx: &mut Tx| {
                s.handle_copy_doc_editor_key(ev, tx)
            })
            .scroll_bar_styled(zonda_scroll_bar_style(&s.kit, &t))
            .build(&s.kit)
            .key(COPY_DOC_EDITOR_INPUT_KEY);
        col()
            .key("copy-doc-editor-box")
            .w_full()
            .min_w(0.0)
            .min_h(92.0)
            .fill(t.bg_surface)
            .child(editor_field)
    };

    let mut editor_group = col()
        .key("copy-doc-editor-group")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(toolbar)
        .child(editor_surface);

    // Render Generate Voiceover action only when an `audio_synth` Media Tool plugin is configured,
    // keeping no-TTS workspaces uncluttered and existing Copy Doc snapshot goldens pixel-identical.
    if s.social_copy_catalog
        .as_ref()
        .is_some_and(SocialCopyCatalog::has_audio_synth_tool)
    {
        let vo_label = catalog.lookup("copy-doc-generate-voiceover-btn");
        let vo_tooltip = catalog.lookup("copy-doc-generate-voiceover-tooltip");
        let vo_visible = vo_label.clone();
        let can_synth = has_active_doc && !s.is_audio_synth_in_flight();
        let mut vo_btn = if can_synth {
            zonda_button_secondary(vo_label, &s.kit)
        } else {
            zonda_button_quiet(vo_label, &s.kit).disabled(true)
        };
        if can_synth {
            vo_btn = vo_btn.on_press(|s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_generate_voiceover();
            });
        }
        let vo_btn = vo_btn
            .help(vo_tooltip)
            .label_with(move |font, ink| {
                text(vo_visible)
                    .min_w(0.0)
                    .truncate()
                    .font(font)
                    .color(if can_synth { ink } else { t.text_muted })
            })
            .build(&s.kit)
            .key(COPY_DOC_GENERATE_VOICEOVER_BTN_KEY)
            .shrink()
            .min_w(0.0);
        editor_group = editor_group.child(
            row()
                .key("copy-doc-voiceover-row")
                .w_full()
                .min_w(0.0)
                .justify_end()
                .child(vo_btn),
        );
    }

    panel = panel.child(editor_group);

    // 4. Live Social Copy Helper Platform Character-Limit Guides
    panel = panel.child(view_social_copy_guides_section(s, catalog, t));

    // 5. 1-Click Starter Template Insertion Section
    panel = panel.child(view_social_copy_templates_section(
        s,
        catalog,
        t,
        &deliverable.id,
    ));

    panel
}

/// Marks a list row whose unsaved text is not on screen.
pub(crate) fn unsaved_mark(s: &ShellState, key: String) -> El {
    text(s.catalog.lookup("copy-doc-dirty-badge"))
        .key(key)
        .font(DirectionCTheme::sans(11.0, 500.0))
        .color(s.theme.accent_amber)
}

/// Lists the unsaved text that opening a Copy Doc cannot bring back, each with its own way out:
/// copy the text, or discard it. `None` when there is none.
pub(crate) fn view_recoverable_drafts(s: &ShellState) -> Option<El> {
    let ids: Vec<u64> = s
        .copy_doc_editor
        .recoverable_kept_drafts()
        .map(|draft| draft.id)
        .collect();
    if ids.is_empty() {
        return None;
    }
    // A kept draft never changes, so its id stands for its text.
    let memo_key = (ids, s.catalog.active_locale());
    Some(rune::memo(COPY_DOC_RECOVERABLE_PANEL_KEY, memo_key, || {
        let t = s.theme;
        let catalog = &s.catalog;
        let mut panel = col()
            .key(COPY_DOC_RECOVERABLE_PANEL_KEY)
            .w_full()
            .min_w(0.0)
            .max_h(RECOVERABLE_PANEL_MAX_H)
            .gap(8.0)
            .scroll(ScrollSpec::default())
            .child(
                text(catalog.lookup("copy-doc-recoverable-heading"))
                    .w_full()
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::sans(11.0, 600.0))
                    .color(t.text_muted),
            )
            .child(
                text(catalog.lookup("copy-doc-recoverable-hint"))
                    .w_full()
                    .min_w(0.0)
                    .wrap()
                    .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                    .color(t.text_secondary),
            );
        for (idx, draft) in s.copy_doc_editor.recoverable_kept_drafts().enumerate() {
            panel = panel.child(view_recoverable_draft(s, idx, draft));
        }
        panel.scroll_bar_styled(zonda_scroll_bar_style(&s.kit, &t))
    }))
}

fn view_recoverable_draft(s: &ShellState, idx: usize, draft: &KeptDraft) -> El {
    let t = s.theme;
    let catalog = &s.catalog;
    let id = draft.id;

    let mut source_args = FluentArgs::new();
    source_args.set("title", copy_doc_preview_snippet(&draft.copy_doc_title, MAX_SOURCE_NAME_CHARS));
    source_args.set("path", draft.copy_doc_path.clone());
    source_args.set("project", copy_doc_preview_snippet(&draft.project_title, MAX_SOURCE_NAME_CHARS));

    let copy_btn = zonda_button_secondary(catalog.lookup("copy-doc-recoverable-copy-btn"), &s.kit)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.copy_recoverable_draft(id, tx);
        })
        .build(&s.kit)
        .key(format!("copy-doc-recoverable-copy-{idx}"))
        .shrink()
        .min_w(0.0);
    let discard_btn = zonda_button_quiet(catalog.lookup("copy-doc-recoverable-discard-btn"), &s.kit)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.discard_recoverable_draft(id);
        })
        .build(&s.kit)
        .key(format!("copy-doc-recoverable-discard-{idx}"))
        .shrink()
        .min_w(0.0);

    col()
        .key(format!("copy-doc-recoverable-{idx}"))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(catalog.lookup_args("copy-doc-recoverable-source", &source_args))
                .key(format!("copy-doc-recoverable-source-{idx}"))
                .w_full()
                .min_w(0.0)
                .wrap_anywhere()
                .max_lines(2)
                .font(DirectionCTheme::sans(11.5, 500.0).lh(16.0))
                .color(t.text_primary),
        )
        .child(
            col()
                .key(format!("copy-doc-recoverable-well-{idx}"))
                .w_full()
                .min_w(0.0)
                .max_h(RECOVERABLE_TEXT_MAX_H)
                .px(10.0)
                .py(8.0)
                .fill(t.bg_surface)
                .scroll(ScrollSpec::default())
                .child(zonda_selectable(
                    text(draft.text.clone())
                        .key(format!("copy-doc-recoverable-text-{idx}"))
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere()
                        .font(DirectionCTheme::sans(12.0, 400.0).lh(17.0))
                        .color(t.text_primary),
                    &s.kit,
                ))
                .scroll_bar_styled(zonda_scroll_bar_style(&s.kit, &t)),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .justify_end()
                .gap(4.0)
                .child(discard_btn)
                .child(copy_btn),
        )
}

/// A quiet toolbar button on the editor's `bg_canvas` background.
fn view_small_action_btn(
    kit: &Kit,
    t: DirectionCTheme,
    key: &'static str,
    label: String,
    enabled: bool,
    on_trigger: fn(&mut ShellState),
) -> El {
    let visible = label.clone();
    let mut btn = zonda_button_quiet(label, kit)
        .disabled(!enabled)
        .label_with(move |font, ink| {
            text(visible)
                .min_w(0.0)
                .truncate()
                .font(font)
                .color(if enabled { ink } else { t.text_muted })
        });
    if enabled {
        btn = btn.on_press(move |s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            on_trigger(s);
        });
    }
    btn.build(kit).key(key).shrink().min_w(0.0)
}

fn view_social_copy_guides_section(
    s: &ShellState,
    catalog: &I18nCatalog,
    t: DirectionCTheme,
) -> El {
    let guides_heading = catalog.lookup("copy-doc-guides-heading");
    let draft = s.copy_doc_edit.text.as_str();
    let guides: &[CopyGuideItem] = s
        .social_copy_catalog
        .as_ref()
        .map_or(&[], |c| c.copy_guides.as_slice());

    let selected_guide = guides
        .iter()
        .find(|g| g.platform_id == s.copy_doc_editor.selected_platform_id())
        .or_else(|| guides.first());

    let mut section = col()
        .key("copy-doc-guides-section")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            text(guides_heading)
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.text_muted),
        );

    // Platform choice: a grid of segments, three per row.
    let mut chip_grid = col()
        .key(COPY_DOC_GUIDE_SELECTOR_KEY)
        .w_full()
        .min_w(0.0);
    let mut seen_guide_keys = HashSet::new();

    for chunk in guides.chunks(3) {
        let mut chip_row = row().w_full().min_w(0.0).gap(4.0);
        for guide in chunk {
            let is_selected =
                selected_guide.is_some_and(|active| active.platform_id == guide.platform_id);
            let chip_label = localized_guide_name(catalog, guide);
            let chip_visible = chip_label.clone();
            let platform_id_owned = guide.platform_id.clone();
            let chip_key_seg = allocate_unique_key_segment(&mut seen_guide_keys, &guide.platform_id);

            let chip_base = if is_selected {
                zonda_button_secondary(chip_label, &s.kit)
            } else {
                zonda_button_quiet(chip_label, &s.kit)
            };
            let chip = chip_base
                .pressed(is_selected)
                .label_with(move |font, ink| {
                    text(chip_visible)
                        .min_w(0.0)
                        .truncate()
                        .font(font)
                        .color(if is_selected { t.accent_amber } else { ink })
                })
                .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.copy_doc_editor.select_platform(platform_id_owned.clone());
                })
                .build(&s.kit)
                .key(format!("copy-doc-guide-chip-{chip_key_seg}"))
                .grow(1.0)
                .min_w(0.0);

            chip_row = chip_row.child(chip);
        }
        chip_grid = chip_grid.child(chip_row);
    }
    section = section.child(chip_grid);

    // Cached live metrics for the selected guide, so a large draft is scanned once per change.
    let selected_metrics = selected_guide.map(|guide| {
        s.copy_doc_metrics_cache
            .borrow_mut()
            .get_or_compute(draft, guide)
    });

    if let Some(metrics) = selected_metrics {
        let status_color = limit_status_color(t, metrics.status);

        let mut counter_args = FluentArgs::new();
        counter_args.set("count", metrics.grapheme_count as i64);
        counter_args.set("limit", metrics.limit as i64);
        let counter_text = catalog.lookup_args("copy-doc-char-counter", &counter_args);

        let status_text = match metrics.status {
            CopyLimitStatusUi::Ok => catalog.lookup("copy-doc-status-ok"),
            CopyLimitStatusUi::Warning => catalog.lookup("copy-doc-status-warning"),
            CopyLimitStatusUi::Overflow => catalog.lookup("copy-doc-status-overflow"),
        };

        let detail_text = if metrics.status == CopyLimitStatusUi::Overflow {
            let mut over_args = FluentArgs::new();
            over_args.set("over", metrics.overflow_count as i64);
            catalog.lookup_args("copy-doc-overflow-detail", &over_args)
        } else {
            let mut rem_args = FluentArgs::new();
            rem_args.set("remaining", metrics.remaining_count as i64);
            catalog.lookup_args("copy-doc-remaining-detail", &rem_args)
        };

        let meter_top = row()
            .key("copy-doc-meter-top")
            .w_full()
            .min_w(0.0)
            .items_center()
            .justify_between()
            .gap(8.0)
            .child(
                text(counter_text)
                    .key(COPY_DOC_CHAR_COUNTER_KEY)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::mono_tabular(11.0, 500.0))
                    .color(t.text_primary),
            )
            .child(
                text(status_text)
                    .key(COPY_DOC_LIMIT_STATUS_KEY)
                    .font(DirectionCTheme::sans(11.5, 500.0))
                    .color(status_color),
            );

        // Square progress meter with the neutral track and status-coloured fill.
        let fill_ratio = metrics.fill_ratio.clamp(0.0, 1.0);
        let progress = Progress::new(Some(fill_ratio))
            .height(5.0)
            .color(status_color)
            .track_color(t.bg_surface_raised)
            .build(&s.kit)
            .key(COPY_DOC_LIMIT_BAR_FILL_KEY);
        let bar_track = row()
            .key("copy-doc-limit-bar-track")
            .w_full()
            .min_w(0.0)
            .child(progress);

        // Hook / Hashtag / CTA live lint readouts
        let hook_text = match metrics.hook_limit {
            Some(lim) => {
                let mut a = FluentArgs::new();
                a.set("count", metrics.hook_grapheme_count as i64);
                a.set("limit", lim as i64);
                catalog.lookup_args("copy-doc-hook-badge", &a)
            }
            None => {
                let mut a = FluentArgs::new();
                a.set("count", metrics.hook_grapheme_count as i64);
                catalog.lookup_args("copy-doc-hook-badge-no-limit", &a)
            }
        };

        let hashtag_text = match metrics.max_hashtags {
            Some(lim) => {
                let mut a = FluentArgs::new();
                a.set("count", metrics.hashtag_count as i64);
                a.set("limit", lim as i64);
                catalog.lookup_args("copy-doc-hashtag-badge", &a)
            }
            None => {
                let mut a = FluentArgs::new();
                a.set("count", metrics.hashtag_count as i64);
                catalog.lookup_args("copy-doc-hashtag-badge-no-limit", &a)
            }
        };

        let cta_text = if metrics.has_cta {
            catalog.lookup("copy-doc-cta-present")
        } else {
            catalog.lookup("copy-doc-cta-missing")
        };

        let lint_row = row()
            .key("copy-doc-lint-badges")
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(8.0)
            .child(
                text(hook_text)
                    .key(COPY_DOC_HOOK_BADGE_KEY)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                    .color(if metrics.hook_overflow {
                        t.accent_amber
                    } else {
                        t.text_secondary
                    }),
            )
            .child(
                text(hashtag_text)
                    .key(COPY_DOC_HASHTAG_BADGE_KEY)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                    .color(if metrics.hashtag_overflow {
                        t.accent_amber
                    } else {
                        t.text_secondary
                    }),
            )
            .child(
                text(cta_text)
                    .key(COPY_DOC_CTA_BADGE_KEY)
                    .shrink()
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::sans(11.0, 500.0))
                    .color(if metrics.has_cta {
                        t.status_ok
                    } else if metrics.missing_cta {
                        t.accent_amber
                    } else {
                        t.text_muted
                    }),
            );

        section = section.child(
            col()
                .key("copy-doc-meter")
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(meter_top)
                .child(bar_track)
                .child(
                    text(detail_text)
                        .key(COPY_DOC_LIMIT_DETAIL_KEY)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                        .color(t.text_secondary),
                )
                .child(lint_row),
        );
    }

    section
}

fn view_social_copy_templates_section(
    s: &ShellState,
    catalog: &I18nCatalog,
    t: DirectionCTheme,
    deliverable_id: &str,
) -> El {
    let heading = catalog.lookup("copy-doc-templates-heading");
    let templates: &[CopyTemplateItem] = s
        .social_copy_catalog
        .as_ref()
        .map_or(&[], |c| c.copy_templates.as_slice());

    let section = col()
        .key(COPY_DOC_TEMPLATES_SECTION_KEY)
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            text(heading)
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.text_muted),
        );

    if templates.is_empty() {
        let empty = catalog.lookup("copy-doc-templates-empty");
        return section.child(
            text(empty)
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                .color(t.text_muted),
        );
    }

    let mut grid = col()
        .key("copy-doc-templates-grid")
        .w_full()
        .min_w(0.0)
        .gap(4.0);
    let mut seen_template_keys = HashSet::new();
    for chunk in templates.chunks(2) {
        let mut tpl_row = row().w_full().min_w(0.0).gap(4.0);
        for tpl in chunk {
            let label = localized_template_name(catalog, tpl);
            let mut tip_args = FluentArgs::new();
            tip_args.set("name", label.clone());
            let tooltip = catalog.lookup_args("copy-doc-template-insert-tooltip", &tip_args);
            let deliv_owned = deliverable_id.to_string();
            let tpl_id_owned = tpl.id.clone();
            let platform_owned = tpl.platform_id.clone();
            let tpl_name_owned = label.clone();
            let tpl_visible = label.clone();
            let tpl_key_seg = allocate_unique_key_segment(&mut seen_template_keys, &tpl.id);

            let tpl_btn = zonda_button_secondary(label, &s.kit)
                .help(tooltip)
                .label_with(move |font, ink| {
                    text(tpl_visible)
                        .min_w(0.0)
                        .truncate()
                        .font(font)
                        .color(ink)
                })
                .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.trigger_insert_copy_template(
                        deliv_owned.clone(),
                        tpl_id_owned.clone(),
                        platform_owned.clone(),
                        tpl_name_owned.clone(),
                    );
                })
                .build(&s.kit)
                .key(format!("copy-doc-template-btn-{tpl_key_seg}"))
                .grow(1.0)
                .min_w(0.0);

            tpl_row = tpl_row.child(tpl_btn);
        }
        grid = grid.child(tpl_row);
    }

    section.child(grid)
}

fn limit_status_color(t: DirectionCTheme, status: CopyLimitStatusUi) -> Color {
    match status {
        CopyLimitStatusUi::Ok => t.status_ok,
        CopyLimitStatusUi::Warning => t.accent_amber,
        CopyLimitStatusUi::Overflow => t.status_error,
    }
}

fn canonical_guide_rank(platform_id: &str) -> usize {
    CANONICAL_COPY_GUIDE_ORDER
        .iter()
        .position(|&canonical| canonical == platform_id)
        .unwrap_or(CANONICAL_COPY_GUIDE_ORDER.len())
}

fn parse_source(value: Option<&Value>) -> PluginPackSource {
    match value.and_then(Value::as_str) {
        Some("global") => PluginPackSource::Global,
        Some("project_local") => PluginPackSource::ProjectLocal,
        _ => PluginPackSource::BuiltIn,
    }
}

fn bounded_str(raw: &str, max_bytes: usize) -> Option<String> {
    if raw.len() > max_bytes || raw.contains('\0') {
        return None;
    }
    Some(raw.to_string())
}

fn parse_copy_guide_entry(entry: &Value) -> Option<CopyGuideItem> {
    let obj = entry.as_object()?;
    let guide_obj = obj.get("guide")?.as_object()?;
    let platform_id = guide_obj.get("platform_id")?.as_str()?.to_string();
    validate_pack_id(&platform_id).ok()?;
    let name = bounded_str(guide_obj.get("name")?.as_str()?, MAX_STRING_FIELD_BYTES)?;
    if name.trim().is_empty() {
        return None;
    }
    let max_graphemes = usize::try_from(guide_obj.get("max_graphemes")?.as_u64()?).ok()?;
    if max_graphemes == 0 || max_graphemes > MAX_COPY_GUIDE_CHAR_LIMIT {
        return None;
    }
    let warn_at_graphemes = match guide_obj.get("warn_at_graphemes") {
        Some(val) if !val.is_null() => {
            let explicit = usize::try_from(val.as_u64()?).ok()?;
            if explicit == 0 || explicit > max_graphemes {
                return None;
            }
            explicit
        }
        _ => max_graphemes
            .saturating_mul(DEFAULT_COPY_WARN_PERCENT)
            .saturating_div(100)
            .max(1)
            .min(max_graphemes),
    };
    let hook_max_graphemes = match guide_obj.get("hook_max_graphemes") {
        Some(val) if !val.is_null() => {
            let hook_lim = usize::try_from(val.as_u64()?).ok()?;
            if hook_lim == 0 || hook_lim > max_graphemes {
                return None;
            }
            Some(hook_lim)
        }
        _ => None,
    };
    let max_hashtags = match guide_obj.get("max_hashtags") {
        Some(val) if !val.is_null() => {
            let lim = usize::try_from(val.as_u64()?).ok()?;
            if lim > MAX_COPY_GUIDE_HASHTAG_LIMIT {
                return None;
            }
            Some(lim)
        }
        _ => None,
    };
    let recommend_cta = guide_obj
        .get("recommend_cta")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let notes = guide_obj
        .get("notes")
        .and_then(Value::as_str)
        .and_then(|s| bounded_str(s, MAX_NOTES_FIELD_BYTES));
    let plugin_id = obj
        .get("plugin_id")
        .and_then(Value::as_str)
        .and_then(|s| bounded_str(s, MAX_STRING_FIELD_BYTES))
        .unwrap_or_default();
    let source = parse_source(obj.get("source"));

    Some(CopyGuideItem {
        platform_id,
        name,
        plugin_id,
        max_graphemes,
        warn_at_graphemes,
        hook_max_graphemes,
        max_hashtags,
        recommend_cta,
        notes,
        source,
    })
}

fn parse_copy_template_entry(entry: &Value) -> Option<CopyTemplateItem> {
    let obj = entry.as_object()?;
    let tpl_obj = obj.get("template")?.as_object()?;
    let id = tpl_obj.get("id")?.as_str()?.to_string();
    validate_pack_id(&id).ok()?;
    let name = bounded_str(tpl_obj.get("name")?.as_str()?, MAX_STRING_FIELD_BYTES)?;
    if name.trim().is_empty() {
        return None;
    }
    let platform_id = tpl_obj.get("platform_id")?.as_str()?.to_string();
    validate_pack_id(&platform_id).ok()?;

    let kind: CopyTemplateKindUi = serde_json::from_value(tpl_obj.get("kind")?.clone()).ok()?;
    let default_path_raw = tpl_obj.get("default_path")?.as_str()?;
    let default_path = validate_copy_doc_path(default_path_raw).ok()?;
    if default_path != default_path_raw {
        return None;
    }

    let default_body = bounded_str(
        tpl_obj.get("default_body")?.as_str()?,
        MAX_COPY_TEMPLATE_BODY_BYTES,
    )?;
    if default_body.trim().is_empty() {
        return None;
    }

    let mut localized_bodies = BTreeMap::new();
    if let Some(loc_obj) = tpl_obj.get("localized_bodies").and_then(Value::as_object) {
        for (lang_tag, body_val) in loc_obj.iter().take(MAX_COPY_TEMPLATE_LOCALES) {
            if validate_bcp47_language_tag(lang_tag).is_ok()
                && let Some(body) = body_val
                    .as_str()
                    .and_then(|s| bounded_str(s, MAX_COPY_TEMPLATE_BODY_BYTES))
                && !body.trim().is_empty()
            {
                localized_bodies.insert(lang_tag.clone(), body);
            }
        }
    }

    let description = tpl_obj
        .get("description")
        .and_then(Value::as_str)
        .and_then(|s| bounded_str(s, MAX_NOTES_FIELD_BYTES));
    let plugin_id = obj
        .get("plugin_id")
        .and_then(Value::as_str)
        .and_then(|s| bounded_str(s, MAX_STRING_FIELD_BYTES))
        .unwrap_or_default();
    let source = parse_source(obj.get("source"));

    Some(CopyTemplateItem {
        id,
        name,
        platform_id,
        kind,
        default_path,
        default_body,
        localized_bodies,
        description,
        plugin_id,
        source,
    })
}

fn strip_markdown_heading(trimmed: &str) -> Option<&str> {
    if !trimmed.starts_with('#') {
        return None;
    }
    let after_hashes = trimmed.trim_start_matches('#');
    if after_hashes.is_empty() {
        return Some("");
    }
    if after_hashes.starts_with(char::is_whitespace) {
        return Some(after_hashes.trim());
    }
    None
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let mut marker: Option<char> = None;
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if !matches!(ch, '-' | '*' | '_') {
            return false;
        }
        match marker {
            None => marker = Some(ch),
            Some(m) if m != ch => return false,
            _ => {}
        }
        count += 1;
    }
    count >= 3
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_guides_and_templates_keep_first_valid_entry() {
        let json = serde_json::json!({
            "copy_guides": [
                {
                    "guide": {
                        "platform_id": "tiktok",
                        "name": "First TikTok",
                        "max_graphemes": 100
                    },
                    "plugin_id": "first.pack",
                    "source": "project_local"
                },
                {
                    "guide": {
                        "platform_id": "tiktok",
                        "name": "Duplicate TikTok",
                        "max_graphemes": 500
                    },
                    "plugin_id": "second.pack",
                    "source": "built_in"
                }
            ],
            "copy_templates": []
        });
        let catalog = SocialCopyCatalog::from_plugins_json(&json).expect("parse");
        assert_eq!(catalog.copy_guides.len(), 1);
        assert_eq!(catalog.copy_guides[0].name, "First TikTok");
        assert_eq!(catalog.copy_guides[0].max_graphemes, 100);
    }

    #[test]
    fn empty_content_evaluates_cleanly_at_zero_fill_ratio() {
        let guide = CopyGuideItem {
            platform_id: "x-post".to_string(),
            name: "X Short Post".to_string(),
            plugin_id: "zonda.builtin.social-copy".to_string(),
            max_graphemes: 280,
            warn_at_graphemes: 240,
            hook_max_graphemes: Some(120),
            max_hashtags: Some(2),
            recommend_cta: false,
            notes: None,
            source: PluginPackSource::BuiltIn,
        };
        let metrics = evaluate_copy_guide_live(&guide, "");
        assert_eq!(metrics.grapheme_count, 0);
        assert_eq!(metrics.remaining_count, 280);
        assert_eq!(metrics.overflow_count, 0);
        assert_eq!(metrics.fill_ratio, 0.0);
        assert_eq!(metrics.status, CopyLimitStatusUi::Ok);
    }

    fn sample_mirror_with_docs(docs: Vec<(CopyDoc, &str)>) -> ReadOnlyMirror {
        use std::path::PathBuf;
        use zonda_doc::{Deliverable, ExportFormat};

        let mut project = Project::new("Copy Test", "en").expect("project");
        let mut copy_docs = Vec::new();
        let mut map = BTreeMap::new();
        for (doc, body) in docs {
            map.insert(doc.path.clone(), body.to_string());
            copy_docs.push(doc);
        }
        let deliverable = Deliverable {
            id: "deliv-social".to_string(),
            name: "Campaign Post".to_string(),
            composition_id: "comp-social".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1350,
            copy_docs,
        };
        project
            .deliverables
            .insert(deliverable.id.clone(), deliverable);
        ReadOnlyMirror::from_parts_with_copy_docs(
            PathBuf::from("/tmp/zonda-copy-unit-test"),
            1,
            project,
            map,
        )
    }

    #[test]
    fn selecting_already_active_copy_doc_preserves_unsaved_draft() {
        let mirror = sample_mirror_with_docs(vec![
            (
                CopyDoc {
                    id: "copy-caption".to_string(),
                    title: "Launch Caption".to_string(),
                    path: "docs/caption.md".to_string(),
                    language: Some("en".to_string()),
                },
                "Original caption",
            ),
            (
                CopyDoc {
                    id: "copy-script".to_string(),
                    title: "Voiceover Script".to_string(),
                    path: "docs/script.md".to_string(),
                    language: Some("en".to_string()),
                },
                "Script body",
            ),
        ]);

        let mut editor = CopyDocEditorState::new();
        assert_eq!(
            editor
                .sync_with_mirror(&mirror, Some("deliv-social"), false)
                .as_deref(),
            Some("Original caption")
        );

        editor.set_draft_content("Original caption with unsaved edits".to_string());
        assert!(editor.is_dirty());

        // Clicking the already-selected Copy Doc tab must be a no-op so unsaved edits survive.
        assert_eq!(
            editor.select_copy_doc(&mirror, Some("deliv-social"), "copy-caption"),
            None
        );
        assert!(editor.is_dirty());
        assert_eq!(editor.draft_content(), "Original caption with unsaved edits");

        // Switching to a different Copy Doc tab loads its committed body cleanly.
        assert_eq!(
            editor
                .select_copy_doc(&mirror, Some("deliv-social"), "copy-script")
                .as_deref(),
            Some("Script body")
        );
        assert!(!editor.is_dirty());
        assert_eq!(editor.active_copy_doc_id(), Some("copy-script"));
    }

    #[test]
    fn copy_doc_transaction_errors_return_localized_fluent_keys_in_en_and_es() {
        let mut en = I18nCatalog::bundled().expect("bundled en");
        en.set_locale("en").expect("set en");
        let mut es = I18nCatalog::bundled().expect("bundled es");
        es.set_locale("es").expect("set es");

        let mut editor = CopyDocEditorState::new();
        let no_active = editor.build_save_transaction("Save".to_string()).unwrap_err();
        assert_eq!(no_active, "copy-doc-err-no-active-doc");

        let mirror = sample_mirror_with_docs(vec![(
            CopyDoc {
                id: "copy-caption".to_string(),
                title: "Caption".to_string(),
                path: "docs/caption.md".to_string(),
                language: Some("en".to_string()),
            },
            "Hello",
        )]);
        editor.sync_with_mirror(&mirror, Some("deliv-social"), false);
        editor.set_draft_content("x".repeat(MAX_COPY_DOC_BYTES + 1));
        let too_large = editor.build_save_transaction("Save".to_string()).unwrap_err();
        assert_eq!(too_large, "copy-doc-err-content-too-large");

        editor.set_draft_content("bad\0body".to_string());
        let nul_err = editor.build_save_transaction("Save".to_string()).unwrap_err();
        assert_eq!(nul_err, "copy-doc-err-content-nul");

        let invalid_deliv = CopyDocEditorState::build_create_copy_doc_transaction(
            mirror.project(),
            mirror.copy_docs(),
            "../bad",
            "Title",
            None,
            "Create".to_string(),
        )
        .unwrap_err();
        assert_eq!(invalid_deliv, "copy-doc-err-invalid-deliverable");

        let missing_deliv = CopyDocEditorState::build_create_copy_doc_transaction(
            mirror.project(),
            mirror.copy_docs(),
            "missing-deliv",
            "Title",
            None,
            "Create".to_string(),
        )
        .unwrap_err();
        assert_eq!(missing_deliv, "copy-doc-err-deliverable-not-found");

        let invalid_lang = CopyDocEditorState::build_create_copy_doc_transaction(
            mirror.project(),
            mirror.copy_docs(),
            "deliv-social",
            "Title",
            Some("not a valid tag!!!".to_string()),
            "Create".to_string(),
        )
        .unwrap_err();
        assert_eq!(invalid_lang, "copy-doc-err-invalid-language");

        let mut saturated_docs = mirror.copy_docs().clone();
        for idx in 1..=MAX_NEW_COPY_DOC_ATTEMPTS {
            let path = if idx == 1 {
                "docs/copy.md".to_string()
            } else {
                format!("docs/copy-{idx}.md")
            };
            saturated_docs.insert(path, "occupied".to_string());
        }
        let exhausted = CopyDocEditorState::build_create_copy_doc_transaction(
            mirror.project(),
            &saturated_docs,
            "deliv-social",
            "Title",
            None,
            "Create".to_string(),
        )
        .unwrap_err();
        assert_eq!(exhausted, "copy-doc-err-path-allocation-failed");

        for key in [
            no_active,
            too_large,
            nul_err,
            invalid_deliv,
            missing_deliv,
            invalid_lang,
            exhausted,
            "copy-doc-err-invalid-content".to_string(),
            "copy-doc-err-invalid-tx".to_string(),
        ] {
            let en_msg = en.lookup(&key);
            let es_msg = es.lookup(&key);
            assert_ne!(en_msg, key, "EN catalog must define {key}");
            assert_ne!(es_msg, key, "ES catalog must define {key}");
            assert_ne!(en_msg, es_msg, "ES translation for {key} must not fall back to EN");
        }
    }

    #[test]
    fn allocate_unique_key_segment_disambiguates_colliding_plugin_ids() {
        let mut seen = HashSet::new();
        assert_eq!(allocate_unique_key_segment(&mut seen, "x:post"), "x-post");
        assert_eq!(allocate_unique_key_segment(&mut seen, "x-post"), "x-post-2");
        assert_eq!(allocate_unique_key_segment(&mut seen, "TikTok"), "tiktok");
        assert_eq!(allocate_unique_key_segment(&mut seen, "tiktok"), "tiktok-2");

        let mut seen_tpl = HashSet::new();
        assert_eq!(
            allocate_unique_key_segment(&mut seen_tpl, "promo:v1"),
            "promo-v1"
        );
        assert_eq!(
            allocate_unique_key_segment(&mut seen_tpl, "promo-v1"),
            "promo-v1-2"
        );
    }

    #[test]
    fn metrics_cache_preview_snippet_and_horizontal_rule_scale_cleanly_on_large_docs() {
        // Zero-allocation horizontal rule checks
        assert!(is_horizontal_rule("---"));
        assert!(is_horizontal_rule("* * *"));
        assert!(is_horizontal_rule("___ _"));
        assert!(!is_horizontal_rule("--"));
        assert!(!is_horizontal_rule("-*-"));
        assert!(!is_horizontal_rule("--- hello"));

        // Bounded preview snippet never clones huge body and collapses newlines
        let huge_line = format!("Line 1\nLine 2\r\n{}", "á".repeat(10_000));
        let snippet = copy_doc_preview_snippet(&huge_line, MAX_COPY_DOC_PREVIEW_CHARS);
        assert_eq!(snippet.chars().count(), MAX_COPY_DOC_PREVIEW_CHARS);
        assert!(!snippet.contains('\n'));
        assert!(!snippet.contains('\r'));
        assert!(snippet.starts_with("Line 1 Line 2  ááá"));

        // Line-by-line CTA detection on a large multi-line doc
        let mut large_doc = String::with_capacity(220_000);
        large_doc.push_str("# Lanzamiento\n---\nGancho breve en español áéíóúñ.\n");
        for _ in 0..4_000 {
            large_doc.push_str("Bloque descriptivo de producción local en Zonda.\n");
        }
        assert!(!detect_cta(&large_doc));
        large_doc.push_str("## Llamada a la Acción\n¡Comenta abajo!\n");
        assert!(detect_cta(&large_doc));

        let tiktok = CopyGuideItem {
            platform_id: "tiktok".to_string(),
            name: "TikTok Caption".to_string(),
            plugin_id: "builtin".to_string(),
            max_graphemes: 2200,
            warn_at_graphemes: 1870,
            hook_max_graphemes: Some(100),
            max_hashtags: Some(5),
            recommend_cta: true,
            notes: None,
            source: PluginPackSource::BuiltIn,
        };
        let x_post = CopyGuideItem {
            platform_id: "x-post".to_string(),
            name: "X Short Post".to_string(),
            plugin_id: "builtin".to_string(),
            max_graphemes: 280,
            warn_at_graphemes: 240,
            hook_max_graphemes: Some(120),
            max_hashtags: Some(2),
            recommend_cta: false,
            notes: None,
            source: PluginPackSource::BuiltIn,
        };

        let mut cache = CopyDocMetricsCache::default();
        let m1 = cache.get_or_compute(&large_doc, &tiktok);
        let m2 = cache.get_or_compute(&large_doc, &tiktok);
        assert_eq!(m1, m2);
        assert_eq!(
            cache.compute_count(),
            1,
            "unchanged large draft + guide must hit metrics cache"
        );

        let m3 = cache.get_or_compute(&large_doc, &x_post);
        assert_eq!(m3.platform_id, "x-post");
        assert_eq!(cache.compute_count(), 2);

        large_doc.push_str(" #zonda");
        let m4 = cache.get_or_compute(&large_doc, &x_post);
        assert_eq!(m4.hashtag_count, 1);
        assert_eq!(cache.compute_count(), 3);
    }

    #[test]
    fn switching_copy_docs_preserves_unsaved_drafts_per_document() {
        let mirror = sample_mirror_with_docs(vec![
            (
                CopyDoc {
                    id: "doc-1".to_string(),
                    title: "Hook".to_string(),
                    path: "docs/hook.md".to_string(),
                    language: Some("en".to_string()),
                },
                "Original hook",
            ),
            (
                CopyDoc {
                    id: "doc-2".to_string(),
                    title: "Caption".to_string(),
                    path: "docs/caption.md".to_string(),
                    language: Some("en".to_string()),
                },
                "Original caption",
            ),
        ]);

        let mut editor = CopyDocEditorState::new();
        assert_eq!(
            editor.sync_with_mirror(&mirror, Some("deliv-social"), false),
            Some("Original hook".to_string())
        );
        editor.set_draft_content("Unsaved hook draft".to_string());
        assert!(editor.is_dirty());
        assert!(editor.has_any_dirty_draft());

        // Switching to doc-2 stashes doc-1's dirty draft instead of discarding it.
        assert_eq!(
            editor.select_copy_doc(&mirror, Some("deliv-social"), "doc-2"),
            Some("Original caption".to_string())
        );
        assert!(!editor.is_dirty());
        assert!(editor.has_any_dirty_draft());

        // Switching back to doc-1 restores its unsaved draft cleanly.
        assert_eq!(
            editor.select_copy_doc(&mirror, Some("deliv-social"), "doc-1"),
            Some("Unsaved hook draft".to_string())
        );
        assert!(editor.is_dirty());
        assert_eq!(editor.draft_content(), "Unsaved hook draft");

        // Closing the Project puts the draft away without losing it.
        editor.clear_for_project_switch();
        assert!(!editor.has_unsaved_draft_in_current_project());
        assert_eq!(editor.recoverable_drafts()[0].text, "Unsaved hook draft");
    }
}
