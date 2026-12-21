use rune::{El, ScrollSpec, Spring, Tx, col, el, row, text};
use rune_kit_core::{CalloutVariant, ControlSize, Kit, Progress, ScrollBar, TextInput};
use zonda_proto::{
    MAX_VIDEO_GEN_DURATION_SECS, MAX_VIDEO_GEN_PROMPT_BYTES, MIN_VIDEO_GEN_DURATION_SECS,
    VideoGenRequest, validate_aspect_ratio,
};
use zonda_time::Ticks;

use crate::brand_presets::sanitize_key_segment;
use crate::daemon::MediaJobState;
use crate::i18n::FluentArgs;
use crate::kit::{
    zonda_button_primary, zonda_button_quiet, zonda_button_secondary, zonda_callout_banner,
    zonda_scroll_bar_style,
};
use crate::providers::{media_job_progress_percent, media_job_state_key};
use crate::shell::ShellState;
use crate::theme::DirectionCTheme;

const DRAWER_WIDTH: f32 = 440.0;
const PROGRESS_TRACK_W: f32 = 360.0;

/// UI state for the localized **Generate Video** (`video_gen`) right-side drawer.
///
/// Closed by default so existing desktop snapshots remain untouched.
#[derive(Debug, Clone)]
pub struct VideoGenDrawerState {
    open: bool,
    prompt: String,
    tool_id: Option<String>,
    reference_image_asset_id: Option<String>,
    end_frame_asset_id: Option<String>,
    aspect_ratio: String,
    duration_secs_input: String,
    seed_input: String,
    place_on_timeline: bool,
    deliverable_id: Option<String>,
    track_id: Option<String>,
    timeline_start_ticks: Ticks,
    status_message: Option<String>,
    error_message: Option<String>,
}

impl Default for VideoGenDrawerState {
    fn default() -> Self {
        Self::new()
    }
}

impl VideoGenDrawerState {
    pub fn new() -> Self {
        Self {
            open: false,
            prompt: String::new(),
            tool_id: None,
            reference_image_asset_id: None,
            end_frame_asset_id: None,
            aspect_ratio: String::new(),
            duration_secs_input: String::new(),
            seed_input: String::new(),
            place_on_timeline: false,
            deliverable_id: None,
            track_id: None,
            timeline_start_ticks: Ticks::ZERO,
            status_message: None,
            error_message: None,
        }
    }

    pub const fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        self.open = true;
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn toggle(&mut self) -> bool {
        if self.open {
            self.close();
        } else {
            self.open();
        }
        self.open
    }

    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    pub fn set_prompt(&mut self, value: String) {
        self.prompt = value;
    }

    pub fn tool_id(&self) -> Option<&str> {
        self.tool_id.as_deref()
    }

    pub fn set_tool_id(&mut self, value: Option<String>) {
        self.tool_id = value;
    }

    pub fn reference_image_asset_id(&self) -> Option<&str> {
        self.reference_image_asset_id.as_deref()
    }

    pub fn set_reference_image_asset_id(&mut self, value: Option<String>) {
        self.reference_image_asset_id = value;
    }

    pub fn end_frame_asset_id(&self) -> Option<&str> {
        self.end_frame_asset_id.as_deref()
    }

    pub fn set_end_frame_asset_id(&mut self, value: Option<String>) {
        self.end_frame_asset_id = value;
    }

    pub fn aspect_ratio(&self) -> &str {
        &self.aspect_ratio
    }

    pub fn set_aspect_ratio(&mut self, value: String) {
        self.aspect_ratio = value;
    }

    pub fn duration_secs_input(&self) -> &str {
        &self.duration_secs_input
    }

    pub fn set_duration_secs_input(&mut self, value: String) {
        self.duration_secs_input = value;
    }

    pub fn seed_input(&self) -> &str {
        &self.seed_input
    }

    pub fn set_seed_input(&mut self, value: String) {
        self.seed_input = value;
    }

    pub const fn place_on_timeline(&self) -> bool {
        self.place_on_timeline
    }

    pub fn set_place_on_timeline(&mut self, place: bool) {
        self.place_on_timeline = place;
    }

    pub fn deliverable_id(&self) -> Option<&str> {
        self.deliverable_id.as_deref()
    }

    pub fn set_deliverable_id(&mut self, value: Option<String>) {
        self.deliverable_id = value;
    }

    pub fn track_id(&self) -> Option<&str> {
        self.track_id.as_deref()
    }

    pub fn set_track_id(&mut self, value: Option<String>) {
        self.track_id = value;
    }

    pub const fn timeline_start_ticks(&self) -> Ticks {
        self.timeline_start_ticks
    }

    pub fn set_timeline_start_ticks(&mut self, ticks: Ticks) {
        self.timeline_start_ticks = ticks;
    }

    pub fn status_message(&self) -> Option<&str> {
        self.status_message.as_deref()
    }

    pub fn set_status_message(&mut self, msg: Option<String>) {
        self.status_message = msg;
    }

    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    pub fn set_error_message(&mut self, msg: Option<String>) {
        self.error_message = msg;
    }

    pub fn clear_for_project_switch(&mut self) {
        self.deliverable_id = None;
        self.track_id = None;
        self.reference_image_asset_id = None;
        self.end_frame_asset_id = None;
        self.timeline_start_ticks = Ticks::ZERO;
        self.status_message = None;
        self.error_message = None;
    }

    /// Validates all form inputs and constructs a typed [`VideoGenRequest`], returning a
    /// Fluent `.ftl` error key when validation fails.
    pub fn build_request(&self) -> Result<VideoGenRequest, &'static str> {
        let trimmed_prompt = self.prompt.trim();
        if trimmed_prompt.is_empty() {
            return Err("video-gen-err-empty-prompt");
        }
        if self.prompt.len() > MAX_VIDEO_GEN_PROMPT_BYTES || self.prompt.contains('\0') {
            return Err("video-gen-err-prompt-too-long");
        }

        let trimmed_ar = self.aspect_ratio.trim();
        let aspect_ratio = if trimmed_ar.is_empty() {
            None
        } else {
            if validate_aspect_ratio(trimmed_ar).is_err() {
                return Err("video-gen-err-invalid-aspect-ratio");
            }
            Some(trimmed_ar.to_string())
        };

        let trimmed_dur = self.duration_secs_input.trim();
        let duration_secs = if trimmed_dur.is_empty() {
            None
        } else {
            let parsed = trimmed_dur
                .parse::<i32>()
                .map_err(|_| "video-gen-err-invalid-duration")?;
            if !(MIN_VIDEO_GEN_DURATION_SECS..=MAX_VIDEO_GEN_DURATION_SECS).contains(&parsed) {
                return Err("video-gen-err-invalid-duration");
            }
            Some(parsed)
        };

        let trimmed_seed = self.seed_input.trim();
        let seed = if trimmed_seed.is_empty() {
            None
        } else {
            let parsed = trimmed_seed
                .parse::<u64>()
                .map_err(|_| "video-gen-err-invalid-seed")?;
            Some(parsed)
        };

        let (deliverable_id, track_id, timeline_start_ticks) = if self.place_on_timeline {
            if self.timeline_start_ticks < Ticks::ZERO {
                return Err("video-gen-err-negative-start-ticks");
            }
            (
                self.deliverable_id.clone(),
                self.track_id.clone(),
                Some(self.timeline_start_ticks),
            )
        } else {
            (None, None, None)
        };

        let req = VideoGenRequest {
            tool_id: self.tool_id.clone(),
            prompt: trimmed_prompt.to_string(),
            reference_image_asset_id: self.reference_image_asset_id.clone(),
            end_frame_asset_id: self.end_frame_asset_id.clone(),
            aspect_ratio,
            duration_secs,
            seed,
            deliverable_id,
            track_id,
            timeline_start_ticks,
        };
        if req.validate().is_err() {
            return Err("video-gen-err-empty-prompt");
        }
        Ok(req)
    }
}

/// Renders the **Generate Video** right-side overlay drawer when open, exposing the localized
/// prompt/parameter form and live `video_gen` Media Job progress + cancellation controls.
pub(crate) fn view_video_gen_drawer_with_overlays(
    s: &ShellState,
    kit: &Kit,
    overlays: &mut Vec<El>,
) {
    if !s.video_gen_drawer.is_open() {
        return;
    }

    let t = s.theme;
    let catalog = &s.catalog;
    let title = catalog.lookup("video-gen-drawer-title");
    let close_label = catalog.lookup("video-gen-drawer-close");
    let prompt_label = catalog.lookup("video-gen-prompt-label");
    let prompt_placeholder = catalog.lookup("video-gen-prompt-placeholder");
    let aspect_label = catalog.lookup("video-gen-aspect-ratio-label");
    let duration_label = catalog.lookup("video-gen-duration-label");
    let seed_label = catalog.lookup("video-gen-seed-label");
    let place_label = catalog.lookup("video-gen-place-on-timeline-label");
    let submit_label = catalog.lookup("video-gen-submit-button");
    let jobs_heading = catalog.lookup("video-gen-jobs-heading");
    let jobs_empty = catalog.lookup("video-gen-jobs-empty");
    let cancel_label = catalog.lookup("media-job-cancel-button");

    let header = row()
        .key("video-gen-drawer-header")
        .w_full()
        .h(46.0)
        .px(16.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(title.clone())
                .key("video-gen-drawer-title")
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(14.0, 600.0))
                .color(t.text_primary),
        )
        .child(
            zonda_button_quiet(close_label, kit)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.close_video_gen_drawer();
                })
                .build(kit)
                .key("btn-video-gen-drawer-close"),
        );

    let prompt_field = TextInput::new(&s.video_gen_prompt_edit)
        .label(prompt_label.clone())
        .placeholder(prompt_placeholder)
        .text_style(DirectionCTheme::sans(12.0, 400.0))
        .height(32.0)
        .width(None)
        .on_edit(|s: &mut ShellState| &mut s.video_gen_prompt_edit)
        .on_submit(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.trigger_start_video_gen();
        })
        .build(kit)
        .key("video-gen-prompt-input")
        .w_full()
        .min_w(0.0);

    let aspect_field = TextInput::new(&s.video_gen_aspect_edit)
        .label(aspect_label.clone())
        .placeholder("16:9".to_string())
        .text_style(DirectionCTheme::mono_tabular(11.5, 400.0))
        .height(30.0)
        .width(None)
        .on_edit(|s: &mut ShellState| &mut s.video_gen_aspect_edit)
        .build(kit)
        .key("video-gen-aspect-input")
        .w_full()
        .min_w(0.0);

    let duration_field = TextInput::new(&s.video_gen_duration_edit)
        .label(duration_label.clone())
        .placeholder("4".to_string())
        .text_style(DirectionCTheme::mono_tabular(11.5, 400.0))
        .height(30.0)
        .width(None)
        .on_edit(|s: &mut ShellState| &mut s.video_gen_duration_edit)
        .build(kit)
        .key("video-gen-duration-input")
        .w_full()
        .min_w(0.0);

    let seed_field = TextInput::new(&s.video_gen_seed_edit)
        .label(seed_label.clone())
        .placeholder("42".to_string())
        .text_style(DirectionCTheme::mono_tabular(11.5, 400.0))
        .height(30.0)
        .width(None)
        .on_edit(|s: &mut ShellState| &mut s.video_gen_seed_edit)
        .build(kit)
        .key("video-gen-seed-input")
        .w_full()
        .min_w(0.0);

    let place_toggle_btn = if s.video_gen_drawer.place_on_timeline() {
        zonda_button_primary(place_label, kit)
    } else {
        zonda_button_secondary(place_label, kit)
    }
    .control_size(ControlSize::Small)
    .on_press(|s: &mut ShellState, tx: &mut Tx| {
        tx.instant();
        let next = !s.video_gen_drawer.place_on_timeline();
        s.video_gen_drawer.set_place_on_timeline(next);
    })
    .build(kit)
    .key("btn-video-gen-place-toggle");

    let submit_btn = zonda_button_primary(submit_label, kit)
        .control_size(ControlSize::Regular)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.trigger_start_video_gen();
        })
        .build(kit)
        .key("btn-video-gen-submit")
        .w_full()
        .min_w(0.0);

    let mut body = col()
        .key("video-gen-drawer-body")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(12.0)
        .gap(16.0);

    if let Some(status) = s.video_gen_drawer.status_message() {
        body = body.child(zonda_callout_banner(
            "video-gen-status-callout",
            CalloutVariant::Success,
            status.to_string(),
            kit,
        ));
    }
    if let Some(err) = s.video_gen_drawer.error_message() {
        body = body.child(zonda_callout_banner(
            "video-gen-error-callout",
            CalloutVariant::Danger,
            err.to_string(),
            kit,
        ));
    }

    let form_col = col()
        .key("video-gen-form")
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(
            text(prompt_label)
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.text_muted),
        )
        .child(prompt_field)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            text(aspect_label)
                                .font(DirectionCTheme::sans(10.5, 500.0))
                                .color(t.text_muted),
                        )
                        .child(aspect_field),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            text(duration_label)
                                .font(DirectionCTheme::sans(10.5, 500.0))
                                .color(t.text_muted),
                        )
                        .child(duration_field),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            text(seed_label)
                                .font(DirectionCTheme::sans(10.5, 500.0))
                                .color(t.text_muted),
                        )
                        .child(seed_field),
                ),
        )
        .child(place_toggle_btn)
        .child(submit_btn);

    body = body.child(form_col);

    // Live Video Generation jobs list with progress bar and Cancel Job button.
    let video_jobs: Vec<_> = s
        .media_jobs
        .jobs()
        .iter()
        .filter(|j| j.tool_kind == "video_gen")
        .collect();

    let mut jobs_section = col()
        .key("video-gen-jobs-section")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            text(jobs_heading)
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.text_muted),
        );

    if video_jobs.is_empty() {
        jobs_section = jobs_section.child(
            text(jobs_empty)
                .w_full()
                .wrap()
                .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                .color(t.text_muted),
        );
    } else {
        let mut jobs_col = col()
            .key("video-gen-jobs-list")
            .w_full()
            .min_w(0.0)
            .gap(12.0);
        for job in video_jobs {
            let state_text = catalog.lookup(media_job_state_key(&job.state));
            let pct = media_job_progress_percent(&job.state);
            let mut pct_args = FluentArgs::new();
            pct_args.set("percent", i64::from(pct));
            let pct_label = catalog.lookup_args("media-job-progress-percent", &pct_args);
            let job_id_for_cancel = job.job_id.clone();
            let row_key = format!("video-gen-job-row-{}", sanitize_key_segment(&job.job_id));
            let bar_key = format!("video-gen-job-bar-{}", sanitize_key_segment(&job.job_id));
            let state_color = match job.state {
                MediaJobState::Succeeded { .. } => t.status_ok,
                MediaJobState::Failed { .. } => t.status_error,
                MediaJobState::Cancelled => t.text_secondary,
                MediaJobState::Queued | MediaJobState::Running { .. } => t.accent_amber,
            };

            let top_row = row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(job.tool_id.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(11.5, 600.0))
                        .color(t.text_primary),
                )
                .child(
                    text(state_text)
                        .font(DirectionCTheme::sans(11.0, 600.0))
                        .color(state_color),
                );

            let mut progress_row = row()
                .w_full()
                .min_w(0.0)
                .h(24.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(pct_label)
                        .font(DirectionCTheme::mono_tabular(10.5, 500.0))
                        .color(t.text_secondary),
                );

            if !job.state.is_terminal() {
                let cancel_key = format!(
                    "btn-video-gen-cancel-{}",
                    sanitize_key_segment(&job.job_id)
                );
                progress_row = progress_row.child(
                    zonda_button_quiet(cancel_label.clone(), kit)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                            tx.instant();
                            s.trigger_cancel_media_job(job_id_for_cancel.clone());
                        })
                        .build(kit)
                        .key(cancel_key),
                );
            }

            let job_card = col()
                .key(row_key)
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(top_row)
                .child(progress_row)
                .child(
                    Progress::new(Some(f32::from(pct) / 100.0))
                        .height(5.0)
                        .color(state_color)
                        .track_color(t.bg_input)
                        .build(kit)
                        .key(bar_key)
                        .w(PROGRESS_TRACK_W),
                );

            jobs_col = jobs_col.child(job_card);
        }
        jobs_section = jobs_section.child(jobs_col);
    }

    body = body.child(jobs_section);

    let scroll = el()
        .key("video-gen-drawer-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(body)
        .scroll_bar_styled(zonda_scroll_bar_style(kit, &t));

    let drawer = col()
        .key("video-gen-drawer")
        .role("dialog")
        .label(title)
        .w(DRAWER_WIDTH)
        .h_full()
        .px(16.0)
        .py(16.0)
        .gap(12.0)
        .fill(t.bg_surface)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border_subtle)
        .motion(Spring::NONE)
        .instant_changes()
        .instant_entrances()
        .on_press(|_: &mut ShellState| {})
        .child(header)
        .child(scroll);

    let backdrop = row()
        .key("video-gen-drawer-backdrop")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .justify_end()
        .fill(t.bg_canvas.alpha(0.62))
        .raise()
        .modal_trap()
        .motion(Spring::NONE)
        .instant_changes()
        .instant_entrances()
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.close_video_gen_drawer();
        })
        .child(drawer);

    overlays.push(backdrop);
}
