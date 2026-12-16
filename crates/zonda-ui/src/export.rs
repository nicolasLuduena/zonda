use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use rune::{Color, El, ScrollSpec, Spring, Tx, col, el, row, text};
use zonda_doc::{
    CompositionKind, EXPORTS_DIR_NAME, ExportFormat, Project, validate_no_traversal,
    verify_existing_child_within_root,
};
use zonda_media::{ExportJobProgress, ExportJobState};

use crate::brand_presets::sanitize_key_segment;
use crate::daemon::ExportJobRecord;
use crate::i18n::{FluentArgs, I18nCatalog};
use crate::theme::DirectionCTheme;

/// Maximum tracked Export Jobs retained in the UI drawer state per open project.
pub const MAX_TRACKED_EXPORT_JOBS: usize = 64;

const DRAWER_WIDTH: f32 = 440.0;
const PROGRESS_TRACK_W: f32 = 360.0;

/// Coarse export compatibility kind derived from a Composition's body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExportTargetKind {
    Static,
    Timed,
}

impl ExportTargetKind {
    pub fn from_composition_kind(kind: &CompositionKind) -> Self {
        match kind {
            CompositionKind::Static { pages: _ } => Self::Static,
            CompositionKind::Timed { timeline: _ } => Self::Timed,
        }
    }
}

/// User-selectable export output profile displayed in the Studio Export drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExportProfile {
    Mp4H264Aac,
    Png,
    Jpg,
    Webp,
    Pdf,
}

const TIMED_PROFILES: [ExportProfile; 1] = [ExportProfile::Mp4H264Aac];
const STATIC_PROFILES: [ExportProfile; 4] = [
    ExportProfile::Png,
    ExportProfile::Jpg,
    ExportProfile::Webp,
    ExportProfile::Pdf,
];

impl ExportProfile {
    pub const fn format(self) -> ExportFormat {
        match self {
            Self::Mp4H264Aac => ExportFormat::Mp4,
            Self::Png => ExportFormat::Png,
            Self::Jpg => ExportFormat::Jpg,
            Self::Webp => ExportFormat::Webp,
            Self::Pdf => ExportFormat::Pdf,
        }
    }

    pub const fn from_format(format: ExportFormat) -> Self {
        match format {
            ExportFormat::Mp4 => Self::Mp4H264Aac,
            ExportFormat::Png => Self::Png,
            ExportFormat::Jpg => Self::Jpg,
            ExportFormat::Webp => Self::Webp,
            ExportFormat::Pdf => Self::Pdf,
        }
    }

    pub const fn is_compatible_with(self, kind: ExportTargetKind) -> bool {
        match (self, kind) {
            (Self::Mp4H264Aac, ExportTargetKind::Timed) => true,
            (Self::Png | Self::Jpg | Self::Webp | Self::Pdf, ExportTargetKind::Static) => true,
            (Self::Mp4H264Aac, ExportTargetKind::Static)
            | (Self::Png | Self::Jpg | Self::Webp | Self::Pdf, ExportTargetKind::Timed) => false,
        }
    }

    pub const fn profiles_for_kind(kind: ExportTargetKind) -> &'static [Self] {
        match kind {
            ExportTargetKind::Timed => &TIMED_PROFILES,
            ExportTargetKind::Static => &STATIC_PROFILES,
        }
    }

    pub const fn default_for_kind(kind: ExportTargetKind) -> Self {
        match kind {
            ExportTargetKind::Timed => Self::Mp4H264Aac,
            ExportTargetKind::Static => Self::Png,
        }
    }

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Mp4H264Aac => "export-profile-mp4-label",
            Self::Png => "export-profile-png-label",
            Self::Jpg => "export-profile-jpg-label",
            Self::Webp => "export-profile-webp-label",
            Self::Pdf => "export-profile-pdf-label",
        }
    }

    pub const fn description_key(self) -> &'static str {
        match self {
            Self::Mp4H264Aac => "export-profile-mp4-desc",
            Self::Png => "export-profile-png-desc",
            Self::Jpg => "export-profile-jpg-desc",
            Self::Webp => "export-profile-webp-desc",
            Self::Pdf => "export-profile-pdf-desc",
        }
    }

    pub const fn element_key(self) -> &'static str {
        match self {
            Self::Mp4H264Aac => "export-profile-mp4",
            Self::Png => "export-profile-png",
            Self::Jpg => "export-profile-jpg",
            Self::Webp => "export-profile-webp",
            Self::Pdf => "export-profile-pdf",
        }
    }
}

/// Returns the valid [`ExportProfile`] choices for a given [`CompositionKind`].
pub fn profiles_for_composition(kind: &CompositionKind) -> &'static [ExportProfile] {
    ExportProfile::profiles_for_kind(ExportTargetKind::from_composition_kind(kind))
}

/// Stable Rune element key for a Deliverable focus row inside the Export drawer.
pub fn deliverable_item_key(deliverable_id: &str) -> String {
    format!(
        "export-deliverable-item-{}",
        sanitize_key_segment(deliverable_id)
    )
}

/// Stable Rune element key for a Deliverable selection checkbox inside the Export drawer.
pub fn deliverable_check_key(deliverable_id: &str) -> String {
    format!(
        "export-deliverable-check-{}",
        sanitize_key_segment(deliverable_id)
    )
}

/// Fluent `.ftl` key for a tracked [`ExportJobState`] badge.
pub const fn export_job_state_key(state: ExportJobState) -> &'static str {
    match state {
        ExportJobState::Queued => "export-state-queued",
        ExportJobState::Running => "export-state-running",
        ExportJobState::Completed => "export-state-completed",
        ExportJobState::Failed => "export-state-failed",
        ExportJobState::Cancelled => "export-state-cancelled",
    }
}

/// Computes an integer progress percentage (`0..=100`) from an [`ExportJobProgress`] snapshot.
pub fn progress_percent(progress: &ExportJobProgress) -> u8 {
    match progress.state {
        ExportJobState::Completed => 100,
        ExportJobState::Queued => 0,
        ExportJobState::Running | ExportJobState::Failed | ExportJobState::Cancelled => {
            if progress.total_frames == 0 {
                return 0;
            }
            let clamped = progress.current_frame.min(progress.total_frames);
            let pct = clamped.saturating_mul(100) / progress.total_frames;
            u8::try_from(pct.min(100)).unwrap_or(100)
        }
    }
}

/// Formats an export file path strictly inside `<project_dir>/exports/` as a deterministic
/// POSIX relative display string (`exports/<rel>`), rejecting traversal or outside paths.
pub fn display_export_path(project_dir: &Path, output_path: &Path) -> Option<String> {
    validate_no_traversal(project_dir).ok()?;
    validate_no_traversal(output_path).ok()?;

    let rel_owned: PathBuf = if let Ok(r) = output_path.strip_prefix(project_dir) {
        r.to_path_buf()
    } else if let Ok(canon_proj) = fs::canonicalize(project_dir) {
        if let Ok(r) = output_path.strip_prefix(&canon_proj) {
            r.to_path_buf()
        } else {
            let canon_out = fs::canonicalize(output_path).ok()?;
            canon_out.strip_prefix(&canon_proj).ok()?.to_path_buf()
        }
    } else {
        return None;
    };

    let mut segments = Vec::new();
    for comp in rel_owned.components() {
        match comp {
            Component::Normal(os) => {
                let s = os.to_str()?;
                if s.is_empty() || s.contains('\0') {
                    return None;
                }
                segments.push(s.to_string());
            }
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => return None,
        }
    }

    if segments.len() < 2 {
        return None;
    }
    if segments.first().map(String::as_str) != Some(EXPORTS_DIR_NAME) {
        return None;
    }

    Some(segments.join("/"))
}

/// Validates that `output_path` is an existing, non-symlink regular file strictly within the
/// canonical `<project_dir>/exports/` directory, returning its canonical path on success.
pub fn validate_reveal_export_path(project_dir: &Path, output_path: &Path) -> Result<PathBuf, String> {
    validate_no_traversal(project_dir).map_err(|e| e.to_string())?;
    validate_no_traversal(output_path).map_err(|e| e.to_string())?;

    let canonical_project = fs::canonicalize(project_dir)
        .map_err(|e| format!("failed to canonicalize project directory: {e}"))?;
    if !canonical_project.is_dir() {
        return Err("project path is not a directory".to_string());
    }

    // Reject `<project>/exports` itself when it is a symlink (blocks intra-project symlinks such
    // as `exports -> .` or `exports -> assets` that would otherwise pass `starts_with`).
    let exports_entry = canonical_project.join(EXPORTS_DIR_NAME);
    let exports_meta = fs::symlink_metadata(&exports_entry)
        .map_err(|e| format!("project exports/ directory unavailable: {e}"))?;
    if exports_meta.file_type().is_symlink() {
        return Err("symlink exports/ directory rejected".to_string());
    }

    let canonical_exports = verify_existing_child_within_root(&canonical_project, EXPORTS_DIR_NAME)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "project exports/ directory does not exist".to_string())?;
    if !canonical_exports.is_dir() {
        return Err("project exports/ path is not a directory".to_string());
    }

    let meta = fs::symlink_metadata(output_path)
        .map_err(|e| format!("export output file unavailable: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err("symlink export target rejected".to_string());
    }
    if !meta.file_type().is_file() {
        return Err("export target is not a regular file".to_string());
    }

    let canonical_out = fs::canonicalize(output_path)
        .map_err(|e| format!("failed to canonicalize export output path: {e}"))?;
    if !canonical_out.starts_with(&canonical_exports) || canonical_out == canonical_exports {
        return Err("export target escapes <project>/exports/".to_string());
    }

    // Fail closed unless `output_path` is lexically anchored under `<project>/exports/`, then
    // verify no intermediate path segment under `<project>/exports/` is a symlink.
    let rel_under_exports = output_path
        .strip_prefix(&canonical_exports)
        .or_else(|_| output_path.strip_prefix(project_dir.join(EXPORTS_DIR_NAME)))
        .map_err(|_| "export target must be anchored under <project>/exports/".to_string())?;

    let mut cursor = canonical_exports.clone();
    for comp in rel_under_exports.components() {
        let Component::Normal(seg) = comp else {
            return Err("export target contains forbidden path component".to_string());
        };
        cursor.push(seg);
        let seg_meta = fs::symlink_metadata(&cursor)
            .map_err(|e| format!("failed to inspect export path segment: {e}"))?;
        if seg_meta.file_type().is_symlink() {
            return Err("symlink segment inside exports/ rejected".to_string());
        }
    }

    Ok(canonical_out)
}

/// Launches the host OS file browser pointing at a validated canonical export output path.
/// Only called in interactive desktop windows (skipped in headless verification).
pub fn reveal_export_path_in_os(canonical_path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg("-R").arg(canonical_path);
        c
    };

    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("explorer");
        c.arg(format!("/select,{}", canonical_path.display()));
        c
    };

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let mut cmd = {
        let target = canonical_path.parent().unwrap_or(canonical_path);
        let mut c = Command::new("xdg-open");
        c.arg(target);
        c
    };

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn deliverable_target_kind(project: &Project, deliverable_id: &str) -> Option<ExportTargetKind> {
    let deliv = project.deliverables.get(deliverable_id)?;
    let comp = project.compositions.get(&deliv.composition_id)?;
    Some(ExportTargetKind::from_composition_kind(&comp.body))
}

fn default_profile_for_deliverable(project: &Project, deliverable_id: &str) -> Option<ExportProfile> {
    let deliv = project.deliverables.get(deliverable_id)?;
    let kind = deliverable_target_kind(project, deliverable_id)?;
    let candidate = ExportProfile::from_format(deliv.format);
    if candidate.is_compatible_with(kind) {
        Some(candidate)
    } else {
        Some(ExportProfile::default_for_kind(kind))
    }
}

/// Outcome banner shown after attempting to reveal an exported output file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevealStatus {
    Ready(String),
    Failed(String),
}

impl RevealStatus {
    pub fn message(&self) -> &str {
        match self {
            Self::Ready(msg) | Self::Failed(msg) => msg,
        }
    }

    pub fn is_failed(&self) -> bool {
        matches!(self, Self::Failed(_))
    }
}

/// Stateful controller for the Studio Export drawer (deliverable selection, per-deliverable format
/// profile overrides, tracked jobs streamed over WebSocket, and reveal feedback).
#[derive(Debug, Clone, Default)]
pub struct ExportDrawerState {
    open: bool,
    focused_deliverable_id: Option<String>,
    selected_deliverables: BTreeSet<String>,
    selected_profiles: BTreeMap<String, ExportProfile>,
    jobs: Vec<ExportJobRecord>,
    reveal_status: Option<RevealStatus>,
}

impl ExportDrawerState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self, project: Option<&Project>, active_deliverable_id: Option<&str>) {
        self.open = true;
        self.reveal_status = None;
        if let Some(proj) = project {
            self.sync_with_project(proj, active_deliverable_id);
        } else {
            self.focused_deliverable_id = None;
            self.selected_deliverables.clear();
            self.selected_profiles.clear();
        }
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn clear_for_project_switch(&mut self) {
        self.focused_deliverable_id = None;
        self.selected_deliverables.clear();
        self.selected_profiles.clear();
        self.jobs.clear();
        self.reveal_status = None;
    }

    pub fn sync_with_project(&mut self, project: &Project, active_deliverable_id: Option<&str>) {
        // Drop deliverables that no longer exist in the active project mirror.
        self.selected_deliverables
            .retain(|id| project.deliverables.contains_key(id));
        self.selected_profiles
            .retain(|id, _| project.deliverables.contains_key(id));

        // Ensure every deliverable has a compatible profile entry.
        for deliv_id in project.deliverables.keys() {
            if let Some(kind) = deliverable_target_kind(project, deliv_id) {
                let keep_existing = self
                    .selected_profiles
                    .get(deliv_id)
                    .is_some_and(|p| p.is_compatible_with(kind));
                if !keep_existing
                    && let Some(default_prof) = default_profile_for_deliverable(project, deliv_id)
                {
                    self.selected_profiles.insert(deliv_id.clone(), default_prof);
                }
            }
        }

        // Resolve focused deliverable.
        let keep_focus = self
            .focused_deliverable_id
            .as_deref()
            .is_some_and(|id| project.deliverables.contains_key(id));
        if !keep_focus {
            let preferred = active_deliverable_id
                .filter(|id| project.deliverables.contains_key(*id))
                .map(str::to_string)
                .or_else(|| project.deliverables.keys().next().cloned());
            self.focused_deliverable_id = preferred;
        }

        // Default-select the focused deliverable if nothing is currently selected.
        if self.selected_deliverables.is_empty()
            && let Some(focused) = self.focused_deliverable_id.clone()
        {
            self.selected_deliverables.insert(focused);
        }
    }

    pub fn focused_deliverable_id(&self) -> Option<&str> {
        self.focused_deliverable_id.as_deref()
    }

    pub fn focus_deliverable(&mut self, deliverable_id: &str, project: &Project) {
        if !project.deliverables.contains_key(deliverable_id) {
            return;
        }
        self.focused_deliverable_id = Some(deliverable_id.to_string());
        if !self.selected_profiles.contains_key(deliverable_id)
            && let Some(prof) = default_profile_for_deliverable(project, deliverable_id)
        {
            self.selected_profiles
                .insert(deliverable_id.to_string(), prof);
        }
        if self.selected_deliverables.is_empty() {
            self.selected_deliverables
                .insert(deliverable_id.to_string());
        }
    }

    pub fn is_deliverable_selected(&self, deliverable_id: &str) -> bool {
        self.selected_deliverables.contains(deliverable_id)
    }

    pub fn selected_deliverable_ids(&self) -> Vec<String> {
        self.selected_deliverables.iter().cloned().collect()
    }

    pub fn toggle_deliverable_selection(&mut self, deliverable_id: &str, project: &Project) {
        if !project.deliverables.contains_key(deliverable_id) {
            return;
        }
        if !self.selected_deliverables.remove(deliverable_id) {
            self.selected_deliverables
                .insert(deliverable_id.to_string());
            self.focused_deliverable_id = Some(deliverable_id.to_string());
        }
        if !self.selected_profiles.contains_key(deliverable_id)
            && let Some(prof) = default_profile_for_deliverable(project, deliverable_id)
        {
            self.selected_profiles
                .insert(deliverable_id.to_string(), prof);
        }
    }

    pub fn select_all_deliverables(&mut self, project: &Project) {
        for deliv_id in project.deliverables.keys() {
            self.selected_deliverables.insert(deliv_id.clone());
            if !self.selected_profiles.contains_key(deliv_id)
                && let Some(prof) = default_profile_for_deliverable(project, deliv_id)
            {
                self.selected_profiles.insert(deliv_id.clone(), prof);
            }
        }
        if self.focused_deliverable_id.is_none() {
            self.focused_deliverable_id = project.deliverables.keys().next().cloned();
        }
    }

    pub fn profile_for_deliverable(
        &self,
        deliverable_id: &str,
        project: &Project,
    ) -> Option<ExportProfile> {
        let kind = deliverable_target_kind(project, deliverable_id)?;
        if let Some(&chosen) = self.selected_profiles.get(deliverable_id)
            && chosen.is_compatible_with(kind)
        {
            return Some(chosen);
        }
        default_profile_for_deliverable(project, deliverable_id)
    }

    pub fn set_profile_for_deliverable(
        &mut self,
        deliverable_id: &str,
        profile: ExportProfile,
        project: &Project,
    ) -> Result<(), String> {
        let Some(kind) = deliverable_target_kind(project, deliverable_id) else {
            return Err(format!("deliverable `{deliverable_id}` not found"));
        };
        if !profile.is_compatible_with(kind) {
            return Err(format!(
                "profile {:?} is not compatible with {:?} composition",
                profile, kind
            ));
        }
        self.selected_profiles
            .insert(deliverable_id.to_string(), profile);
        Ok(())
    }

    pub fn planned_exports(&self, project: &Project) -> Vec<(String, ExportProfile)> {
        let mut out = Vec::new();
        for deliv_id in &self.selected_deliverables {
            if let Some(profile) = self.profile_for_deliverable(deliv_id, project) {
                out.push((deliv_id.clone(), profile));
            }
        }
        out
    }

    pub fn replace_jobs(&mut self, mut jobs: Vec<ExportJobRecord>) {
        if jobs.len() > MAX_TRACKED_EXPORT_JOBS {
            jobs.truncate(MAX_TRACKED_EXPORT_JOBS);
        }
        self.jobs = jobs;
    }

    pub fn upsert_job(&mut self, job: ExportJobRecord) {
        if let Some(existing) = self.jobs.iter_mut().find(|j| j.job_id == job.job_id) {
            // Terminal job state is strictly absorbing: ignore stale out-of-order Running/Queued events.
            if existing.progress.is_terminal() {
                return;
            }
            if !job.progress.is_terminal()
                && existing.progress.state == ExportJobState::Running
                && job.progress.state == ExportJobState::Queued
            {
                return;
            }
            if !job.progress.is_terminal()
                && existing.progress.state == job.progress.state
                && job.progress.current_frame < existing.progress.current_frame
            {
                return;
            }
            *existing = job;
            return;
        }

        self.jobs.insert(0, job);
        while self.jobs.len() > MAX_TRACKED_EXPORT_JOBS {
            if let Some(evict_idx) = self.jobs.iter().rposition(|j| j.progress.is_terminal()) {
                let _ = self.jobs.remove(evict_idx);
            } else {
                let _ = self.jobs.pop();
            }
        }
    }

    pub fn jobs(&self) -> &[ExportJobRecord] {
        &self.jobs
    }

    pub fn has_active_jobs(&self) -> bool {
        self.jobs.iter().any(|j| !j.progress.is_terminal())
    }

    pub fn reveal_status(&self) -> Option<&str> {
        self.reveal_status.as_ref().map(RevealStatus::message)
    }

    pub fn set_reveal_status(&mut self, status: Option<String>) {
        self.reveal_status = status.map(RevealStatus::Ready);
    }

    pub fn reveal_outcome(&self) -> Option<&RevealStatus> {
        self.reveal_status.as_ref()
    }

    pub fn set_reveal_outcome(&mut self, status: Option<RevealStatus>) {
        self.reveal_status = status;
    }
}

/// Read-only view model handed from `shell.rs` to [`view_export_drawer`].
pub struct ExportDrawerViewModel<'a> {
    pub catalog: &'a I18nCatalog,
    pub theme: DirectionCTheme,
    pub state: &'a ExportDrawerState,
    pub active_project: Option<&'a Project>,
    pub active_project_dir: Option<&'a Path>,
    pub daemon_connected: bool,
    pub error_message: Option<&'a str>,
}

/// Action callbacks supplied by `shell.rs` so the Export drawer stays decoupled from `ShellState`.
pub struct ExportDrawerCallbacks<S> {
    pub on_close: fn(&mut S, &mut Tx),
    pub on_focus_deliverable: fn(&mut S, String, &mut Tx),
    pub on_toggle_deliverable: fn(&mut S, String, &mut Tx),
    pub on_select_all: fn(&mut S, &mut Tx),
    pub on_select_profile: fn(&mut S, String, ExportProfile, &mut Tx),
    pub on_start_export: fn(&mut S, &mut Tx),
    pub on_cancel_job: fn(&mut S, String, &mut Tx),
    pub on_reveal_path: fn(&mut S, String, &mut Tx),
}

/// Renders the top chrome bar amber `Export` button (`btn-open-export-drawer`).
pub fn view_export_trigger_button<S: 'static>(
    catalog: &I18nCatalog,
    theme: DirectionCTheme,
    drawer_open: bool,
    on_press: fn(&mut S, &mut Tx),
) -> El {
    let label = catalog.lookup("export-open-button");
    let tooltip = catalog.lookup("export-open-tooltip");

    el().key("btn-open-export-drawer")
        .role("button")
        .label(label.clone())
        .help(tooltip)
        .focusable(true)
        .focus_selected(drawer_open)
        .h(30.0)
        .px(12.0)
        .radius(7.0)
        .fill(theme.accent_amber)
        .hover_fill(theme.accent_amber_hover)
        .center()
        .motion(Spring::NONE)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            on_press(s, tx);
        })
        .child(
            text(label)
                .font(DirectionCTheme::sans(12.0, 600.0))
                .color(theme.accent_amber_ink),
        )
}

/// Renders the right-anchored modal Studio Export drawer overlay (`export-drawer-backdrop` /
/// `export-drawer-panel`).
pub fn view_export_drawer<S: 'static>(
    vm: &ExportDrawerViewModel<'_>,
    cb: ExportDrawerCallbacks<S>,
) -> El {
    let t = vm.theme;
    let title = vm.catalog.lookup("export-drawer-title");
    let close_label = vm.catalog.lookup("export-drawer-close");

    let on_close_btn = cb.on_close;
    let header = row()
        .key("export-drawer-header")
        .w_full()
        .h(48.0)
        .px(16.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            row()
                .key("export-drawer-title-group")
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(
                    el().key("export-drawer-accent-dot")
                        .size(8.0, 8.0)
                        .radius(4.0)
                        .fill(t.accent_amber)
                        .a11y_hidden(),
                )
                .child(
                    text(title.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(13.5, 600.0))
                        .color(t.text_primary),
                ),
        )
        .child(
            el().key("btn-close-export-drawer")
                .role("button")
                .label(close_label.clone())
                .focusable(true)
                .h(26.0)
                .px(10.0)
                .radius(6.0)
                .fill(t.bg_surface_raised)
                .hover_fill(t.bg_surface_hover)
                .border(1.0, t.border_subtle)
                .center()
                .motion(Spring::NONE)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    on_close_btn(s, tx);
                })
                .child(
                    text(close_label)
                        .font(DirectionCTheme::sans(12.0, 500.0))
                        .color(t.text_secondary),
                ),
        );

    let mut scroll_body = col()
        .key("export-drawer-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .px(16.0)
        .py(14.0)
        .gap(14.0);

    if let Some(err) = vm.error_message {
        scroll_body = scroll_body.child(
            el().key("export-drawer-error-banner")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(8.0)
                .radius(7.0)
                .fill(t.status_error_soft)
                .border(1.0, t.status_error.alpha(0.4))
                .child(
                    text(err.to_string())
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(12.0, 500.0))
                        .color(t.status_error),
                ),
        );
    }

    scroll_body = scroll_body
        .child(view_deliverables_section(vm, &cb))
        .child(view_profile_section(vm, &cb))
        .child(view_start_export_bar(vm, &cb));

    if let Some(outcome) = vm.state.reveal_outcome() {
        let (fill, border, fg, is_failed) = match outcome {
            RevealStatus::Ready(_) => (
                t.status_emerald_soft,
                t.status_emerald.alpha(0.38),
                t.status_emerald,
                false,
            ),
            RevealStatus::Failed(_) => (
                t.status_error_soft,
                t.status_error.alpha(0.42),
                t.status_error,
                true,
            ),
        };
        let mut status_text = text(outcome.message().to_string())
            .w_full()
            .min_w(0.0)
            .font(DirectionCTheme::mono_tabular(10.5, 500.0))
            .color(fg);
        status_text = if is_failed {
            status_text.wrap()
        } else {
            status_text.truncate()
        };
        scroll_body = scroll_body.child(
            el().key("export-reveal-status")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(7.0)
                .radius(7.0)
                .fill(fill)
                .border(1.0, border)
                .child(status_text),
        );
    }

    scroll_body = scroll_body.child(view_jobs_section(vm, &cb));

    let panel = col()
        .key("export-drawer-panel")
        .role("dialog")
        .label(title)
        .w(DRAWER_WIDTH)
        .h_full()
        .fill(t.bg_surface)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border_strong)
        .motion(Spring::NONE)
        .instant_changes()
        .instant_entrances()
        .on_press(|_: &mut S| {})
        .child(header)
        .child(scroll_body);

    let on_close_backdrop = cb.on_close;
    row()
        .key("export-drawer-backdrop")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .justify_end()
        .fill(Color::srgb(0x09090B).alpha(0.62))
        .raise()
        .modal_trap()
        .motion(Spring::NONE)
        .instant_changes()
        .instant_entrances()
        .on_press(move |s: &mut S, tx: &mut Tx| {
            on_close_backdrop(s, tx);
        })
        .child(panel)
}

fn view_deliverables_section<S: 'static>(
    vm: &ExportDrawerViewModel<'_>,
    cb: &ExportDrawerCallbacks<S>,
) -> El {
    let t = vm.theme;
    let heading = vm.catalog.lookup("export-deliverables-heading");
    let select_all_label = vm.catalog.lookup("export-select-all");
    let timed_badge = vm.catalog.lookup("deliverable-kind-timed");
    let static_badge = vm.catalog.lookup("deliverable-kind-static");

    let mut header_row = row()
        .key("export-deliverables-header")
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(heading)
                .font(DirectionCTheme::sans(10.5, 700.0).tracking(0.8))
                .color(t.text_muted),
        );

    if let Some(project) = vm.active_project
        && !project.deliverables.is_empty()
    {
        let on_select_all = cb.on_select_all;
        header_row = header_row.child(
            el().key("btn-export-select-all")
                .role("button")
                .label(select_all_label.clone())
                .focusable(true)
                .h(22.0)
                .px(8.0)
                .radius(5.0)
                .fill(t.bg_surface_raised)
                .hover_fill(t.bg_surface_hover)
                .border(1.0, t.border_subtle)
                .center()
                .motion(Spring::NONE)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    on_select_all(s, tx);
                })
                .child(
                    text(select_all_label)
                        .font(DirectionCTheme::sans(11.0, 400.0))
                        .color(t.text_secondary),
                ),
        );
    }

    let mut section = col()
        .key("export-deliverables-section")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(header_row);

    let Some(project) = vm.active_project else {
        let hint = vm.catalog.lookup("export-no-project");
        return section.child(
            el().key("export-no-project-card")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(10.0)
                .radius(7.0)
                .fill(t.bg_canvas)
                .border(1.0, t.border_subtle)
                .child(
                    text(hint)
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(11.0, 400.0))
                        .color(t.text_muted),
                ),
        );
    };

    if project.deliverables.is_empty() {
        let hint = vm.catalog.lookup("export-no-deliverables");
        return section.child(
            el().key("export-no-deliverables-card")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(10.0)
                .radius(7.0)
                .fill(t.bg_canvas)
                .border(1.0, t.border_subtle)
                .child(
                    text(hint)
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(11.0, 400.0))
                        .color(t.text_muted),
                ),
        );
    }

    let focused_id = vm.state.focused_deliverable_id();
    for (deliv_id, deliv) in &project.deliverables {
        let is_focused = focused_id == Some(deliv_id.as_str());
        let is_selected = vm.state.is_deliverable_selected(deliv_id);
        let kind = deliverable_target_kind(project, deliv_id).unwrap_or(ExportTargetKind::Static);
        let is_timed = kind == ExportTargetKind::Timed;
        let kind_label = if is_timed {
            timed_badge.clone()
        } else {
            static_badge.clone()
        };
        let profile = vm
            .state
            .profile_for_deliverable(deliv_id, project)
            .unwrap_or_else(|| ExportProfile::default_for_kind(kind));
        let profile_badge = profile.format().extension().to_uppercase();

        let toggle_id = deliv_id.clone();
        let on_toggle = cb.on_toggle_deliverable;
        let check_btn = el()
            .key(deliverable_check_key(deliv_id))
            .role("checkbox")
            .label(deliv.name.clone())
            .focusable(true)
            .focus_selected(is_selected)
            .size(22.0, 22.0)
            .radius(5.0)
            .fill(if is_selected {
                t.accent_amber
            } else {
                t.bg_surface_raised
            })
            .hover_fill(if is_selected {
                t.accent_amber_hover
            } else {
                t.bg_surface_hover
            })
            .border(
                1.0,
                if is_selected {
                    t.accent_amber
                } else {
                    t.border_strong
                },
            )
            .center()
            .motion(Spring::NONE)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                on_toggle(s, toggle_id.clone(), tx);
            })
            .child(
                text(if is_selected { "x" } else { "" })
                    .font(DirectionCTheme::mono_tabular(10.5, 600.0))
                    .color(t.accent_amber_ink),
            );

        let focus_id = deliv_id.clone();
        let on_focus = cb.on_focus_deliverable;
        let item_btn = row()
            .key(deliverable_item_key(deliv_id))
            .role("button")
            .label(deliv.name.clone())
            .focusable(true)
            .focus_selected(is_focused)
            .grow(1.0)
            .min_w(0.0)
            .h(34.0)
            .px(9.0)
            .radius(6.0)
            .fill(if is_focused {
                t.bg_surface_raised
            } else {
                t.bg_canvas
            })
            .hover_fill(t.bg_surface_hover)
            .border(
                1.0,
                if is_focused {
                    t.accent_amber.alpha(0.6)
                } else {
                    t.border_subtle
                },
            )
            .items_center()
            .justify_between()
            .gap(6.0)
            .motion(Spring::NONE)
            .on_press(move |s: &mut S, tx: &mut Tx| {
                on_focus(s, focus_id.clone(), tx);
            })
            .child(
                text(deliv.name.clone())
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::sans(
                        12.0,
                        if is_focused { 600.0 } else { 500.0 },
                    ))
                    .color(if is_focused {
                        t.text_primary
                    } else {
                        t.text_secondary
                    }),
            )
            .child(
                row()
                    .key(format!("export-deliv-badges-{}", sanitize_key_segment(deliv_id)))
                    .items_center()
                    .gap(4.0)
                    .child(
                        el().px(5.0)
                            .py(1.5)
                            .radius(4.0)
                            .fill(if is_timed {
                                t.accent_amber_soft
                            } else {
                                t.status_emerald_soft
                            })
                            .child(
                                text(kind_label)
                                    .font(DirectionCTheme::mono_tabular(10.5, 600.0))
                                    .color(if is_timed {
                                        t.accent_amber
                                    } else {
                                        t.status_emerald
                                    }),
                            ),
                    )
                    .child(
                        el().px(5.0)
                            .py(1.5)
                            .radius(4.0)
                            .fill(t.bg_surface)
                            .border(1.0, t.border_subtle)
                            .child(
                                text(profile_badge)
                                    .font(DirectionCTheme::mono_tabular(10.5, 600.0))
                                    .color(t.text_secondary),
                            ),
                    ),
            );

        section = section.child(
            row()
                .key(format!("export-deliv-row-{}", sanitize_key_segment(deliv_id)))
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(7.0)
                .child(check_btn)
                .child(item_btn),
        );
    }

    section
}

fn view_profile_section<S: 'static>(
    vm: &ExportDrawerViewModel<'_>,
    cb: &ExportDrawerCallbacks<S>,
) -> El {
    let t = vm.theme;
    let heading = vm.catalog.lookup("export-profile-heading");

    let mut section = col()
        .key("export-profile-section")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(
            text(heading)
                .font(DirectionCTheme::sans(10.5, 700.0).tracking(0.8))
                .color(t.text_muted),
        );

    let Some(project) = vm.active_project else {
        return section;
    };
    let Some(focused_id) = vm.state.focused_deliverable_id() else {
        return section;
    };
    let Some(deliv) = project.deliverables.get(focused_id) else {
        return section;
    };
    let Some(comp) = project.compositions.get(&deliv.composition_id) else {
        return section;
    };

    let profiles = profiles_for_composition(&comp.body);
    let current_profile = vm
        .state
        .profile_for_deliverable(focused_id, project)
        .unwrap_or_else(|| {
            ExportProfile::default_for_kind(ExportTargetKind::from_composition_kind(&comp.body))
        });

    for &profile in profiles {
        let is_selected = profile == current_profile;
        let label = vm.catalog.lookup(profile.label_key());
        let desc = vm.catalog.lookup(profile.description_key());
        let deliv_id_owned = focused_id.to_string();
        let on_select = cb.on_select_profile;

        section = section.child(
            row()
                .key(profile.element_key())
                .role("button")
                .label(label.clone())
                .focusable(true)
                .focus_selected(is_selected)
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(8.0)
                .radius(7.0)
                .fill(if is_selected {
                    t.bg_surface_raised
                } else {
                    t.bg_canvas
                })
                .hover_fill(t.bg_surface_hover)
                .border(
                    1.0,
                    if is_selected {
                        t.accent_amber.alpha(0.65)
                    } else {
                        t.border_subtle
                    },
                )
                .items_center()
                .justify_between()
                .gap(8.0)
                .motion(Spring::NONE)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    on_select(s, deliv_id_owned.clone(), profile, tx);
                })
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(label)
                                .w_full()
                                .min_w(0.0)
                                .truncate()
                                .font(DirectionCTheme::sans(12.0, 600.0))
                                .color(if is_selected {
                                    t.accent_amber
                                } else {
                                    t.text_primary
                                }),
                        )
                        .child(
                            text(desc)
                                .w_full()
                                .min_w(0.0)
                                .truncate()
                                .font(DirectionCTheme::sans(11.0, 400.0))
                                .color(t.text_muted),
                        ),
                )
                .child(
                    el().size(10.0, 10.0)
                        .radius(5.0)
                        .fill(if is_selected {
                            t.accent_amber
                        } else {
                            t.border_strong
                        })
                        .a11y_hidden(),
                ),
        );
    }

    section
}

fn view_start_export_bar<S: 'static>(
    vm: &ExportDrawerViewModel<'_>,
    cb: &ExportDrawerCallbacks<S>,
) -> El {
    let t = vm.theme;
    let selected_count = vm
        .active_project
        .map_or(0, |proj| vm.state.planned_exports(proj).len());
    let can_start = vm.daemon_connected && selected_count > 0;

    let label = if selected_count > 1 {
        let mut args = FluentArgs::new();
        args.set("count", selected_count as i64);
        vm.catalog.lookup_args("export-start-selected-button", &args)
    } else {
        vm.catalog.lookup("export-start-button")
    };

    let on_start = cb.on_start_export;
    el().key("btn-start-export")
        .role("button")
        .label(label.clone())
        .focusable(can_start)
        .w_full()
        .h(36.0)
        .px(14.0)
        .radius(8.0)
        .fill(if can_start {
            t.accent_amber
        } else {
            t.bg_surface_raised
        })
        .hover_fill(if can_start {
            t.accent_amber_hover
        } else {
            t.bg_surface_raised
        })
        .border(
            1.0,
            if can_start {
                t.accent_amber
            } else {
                t.border_subtle
            },
        )
        .center()
        .motion(Spring::NONE)
        .on_press(move |s: &mut S, tx: &mut Tx| {
            if can_start {
                on_start(s, tx);
            }
        })
        .child(
            text(label)
                .truncate()
                .font(DirectionCTheme::sans(12.0, 600.0))
                .color(if can_start {
                    t.accent_amber_ink
                } else {
                    t.text_muted
                }),
        )
}

fn view_jobs_section<S: 'static>(
    vm: &ExportDrawerViewModel<'_>,
    cb: &ExportDrawerCallbacks<S>,
) -> El {
    let t = vm.theme;
    let heading = vm.catalog.lookup("export-jobs-heading");
    let cancel_label = vm.catalog.lookup("export-cancel-button");
    let reveal_label = vm.catalog.lookup("export-reveal-button");

    let mut section = col()
        .key("export-jobs-section")
        .w_full()
        .min_w(0.0)
        .pt(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
        .gap(8.0)
        .child(
            text(heading)
                .font(DirectionCTheme::sans(10.5, 700.0).tracking(0.8))
                .color(t.text_muted),
        );

    if vm.state.jobs().is_empty() {
        let empty = vm.catalog.lookup("export-jobs-empty");
        return section.child(
            text(empty)
                .key("export-jobs-empty-label")
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(11.0, 400.0))
                .color(t.text_muted),
        );
    }

    for (idx, job) in vm.state.jobs().iter().enumerate() {
        let state_label = vm.catalog.lookup(export_job_state_key(job.progress.state));
        let pct = progress_percent(&job.progress);
        let mut prog_args = FluentArgs::new();
        prog_args.set("current", job.progress.current_frame as i64);
        prog_args.set("total", job.progress.total_frames as i64);
        prog_args.set("percent", i64::from(pct));
        let progress_label = vm
            .catalog
            .lookup_args("export-job-progress-frames", &prog_args);

        let (badge_fg, badge_bg) = match job.progress.state {
            ExportJobState::Completed => (t.status_emerald, t.status_emerald_soft),
            ExportJobState::Failed => (t.status_error, t.status_error_soft),
            ExportJobState::Cancelled => (t.text_secondary, t.bg_surface_raised),
            ExportJobState::Queued | ExportJobState::Running => {
                (t.accent_amber, t.accent_amber_soft)
            }
        };

        let bar_fill_w = (PROGRESS_TRACK_W * (f32::from(pct) / 100.0)).clamp(0.0, PROGRESS_TRACK_W);
        let format_tag = job.format.extension().to_uppercase();

        let top_row = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .justify_between()
            .gap(6.0)
            .child(
                row()
                    .grow(1.0)
                    .min_w(0.0)
                    .items_center()
                    .gap(6.0)
                    .child(
                        text(job.deliverable_name.clone())
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate()
                            .font(DirectionCTheme::sans(12.0, 600.0))
                            .color(t.text_primary),
                    )
                    .child(
                        el().px(5.0)
                            .py(1.5)
                            .radius(4.0)
                            .fill(t.bg_surface_raised)
                            .child(
                                text(format_tag)
                                    .font(DirectionCTheme::mono_tabular(10.5, 600.0))
                                    .color(t.text_secondary),
                            ),
                    ),
            )
            .child(
                el().key(format!("export-job-state-{idx}"))
                    .px(7.0)
                    .py(2.0)
                    .radius(4.0)
                    .fill(badge_bg)
                    .child(
                        text(state_label)
                            .font(DirectionCTheme::mono_tabular(10.5, 600.0))
                            .color(badge_fg),
                    ),
            );

        let progress_row = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .justify_between()
            .gap(6.0)
            .child(
                text(progress_label)
                    .key(format!("export-job-progress-{idx}"))
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::mono_tabular(10.5, 500.0))
                    .color(t.text_secondary),
            );

        let progress_bar = el()
            .key(format!("export-job-bar-{idx}"))
            .w(PROGRESS_TRACK_W)
            .h(5.0)
            .radius(3.0)
            .fill(t.bg_surface_raised)
            .clip_rounded(3.0)
            .child(
                el().w(bar_fill_w)
                    .h(5.0)
                    .radius(3.0)
                    .fill(badge_fg),
            );

        let mut card = col()
            .key(format!("export-job-card-{idx}"))
            .w_full()
            .min_w(0.0)
            .px(10.0)
            .py(9.0)
            .radius(8.0)
            .fill(t.bg_canvas)
            .border(1.0, t.border_subtle)
            .gap(6.0)
            .child(top_row)
            .child(progress_row)
            .child(progress_bar);

        if !job.progress.is_terminal() {
            let job_id_cancel = job.job_id.clone();
            let on_cancel = cb.on_cancel_job;
            card = card.child(
                row()
                    .w_full()
                    .justify_end()
                    .child(
                        el().key(format!("btn-cancel-export-job-{idx}"))
                            .role("button")
                            .label(cancel_label.clone())
                            .focusable(true)
                            .h(24.0)
                            .px(10.0)
                            .radius(5.0)
                            .fill(t.status_error_soft)
                            .hover_fill(t.status_error.alpha(0.24))
                            .border(1.0, t.status_error.alpha(0.45))
                            .center()
                            .motion(Spring::NONE)
                            .on_press(move |s: &mut S, tx: &mut Tx| {
                                on_cancel(s, job_id_cancel.clone(), tx);
                            })
                            .child(
                                text(cancel_label.clone())
                                    .font(DirectionCTheme::sans(12.0, 600.0))
                                    .color(t.status_error),
                            ),
                    ),
            );
        }

        if job.progress.state == ExportJobState::Completed {
            for (path_idx, raw_output) in job.output_paths.iter().enumerate() {
                let Some(display_path) = vm
                    .active_project_dir
                    .and_then(|pdir| display_export_path(pdir, Path::new(raw_output)))
                else {
                    continue;
                };
                let raw_target = raw_output.clone();
                let on_reveal = cb.on_reveal_path;
                let path_key = if path_idx == 0 {
                    format!("export-job-output-path-{idx}")
                } else {
                    format!("export-job-output-path-{idx}-{path_idx}")
                };
                let btn_key = if path_idx == 0 {
                    format!("btn-reveal-export-output-{idx}")
                } else {
                    format!("btn-reveal-export-output-{idx}-{path_idx}")
                };

                card = card.child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .child(
                            text(display_path)
                                .key(path_key)
                                .grow(1.0)
                                .min_w(0.0)
                                .truncate()
                                .font(DirectionCTheme::mono_tabular(10.5, 500.0))
                                .color(t.status_emerald),
                        )
                        .child(
                            el().key(btn_key)
                                .role("button")
                                .label(reveal_label.clone())
                                .focusable(true)
                                .h(24.0)
                                .px(9.0)
                                .radius(5.0)
                                .fill(t.bg_surface_raised)
                                .hover_fill(t.bg_surface_hover)
                                .border(1.0, t.border_strong)
                                .center()
                                .motion(Spring::NONE)
                                .on_press(move |s: &mut S, tx: &mut Tx| {
                                    on_reveal(s, raw_target.clone(), tx);
                                })
                                .child(
                                    text(reveal_label.clone())
                                        .font(DirectionCTheme::sans(11.0, 400.0))
                                        .color(t.text_primary),
                                ),
                        ),
                );
            }
        }

        if job.progress.state == ExportJobState::Failed
            && let Some(err_msg) = job.progress.error.as_deref()
        {
            card = card.child(
                el().key(format!("export-job-error-{idx}"))
                    .w_full()
                    .min_w(0.0)
                    .px(8.0)
                    .py(6.0)
                    .radius(5.0)
                    .fill(t.status_error_soft)
                    .border(1.0, t.status_error.alpha(0.4))
                    .child(
                        text(err_msg.to_string())
                            .w_full()
                            .min_w(0.0)
                            .wrap()
                            .font(DirectionCTheme::sans(11.0, 400.0))
                            .color(t.status_error),
                    ),
            );
        }

        section = section.child(card);
    }

    section
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_percent_handles_zero_total_and_overflow() {
        assert_eq!(progress_percent(&ExportJobProgress::queued(10)), 0);
        assert_eq!(progress_percent(&ExportJobProgress::running(0, 0)), 0);
        assert_eq!(progress_percent(&ExportJobProgress::running(5, 10)), 50);
        assert_eq!(progress_percent(&ExportJobProgress::running(25, 10)), 100);
        assert_eq!(progress_percent(&ExportJobProgress::completed(0)), 100);
    }
}
