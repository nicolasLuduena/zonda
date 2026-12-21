use rune::{El, ScrollSpec, Spring, Tx, col, el, row, text};
use rune_kit_core::{CalloutVariant, ControlSize, Kit, ScrollBar, TextInput};
use zonda_proto::{
    MAX_VIDEO_GEN_DURATION_SECS, MAX_VIDEO_GEN_PROMPT_BYTES, MIN_VIDEO_GEN_DURATION_SECS,
    VideoGenRequest, validate_aspect_ratio,
};
use zonda_time::Ticks;

use crate::i18n::FluentArgs;
use crate::kit::{
    zonda_button_primary, zonda_button_quiet, zonda_button_secondary, zonda_callout_banner,
    zonda_scroll_bar_style,
};
use crate::providers::view_media_job_card;
use crate::shell::ShellState;
use crate::theme::DirectionCTheme;

const DRAWER_WIDTH: f32 = 440.0;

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
        self.tool_id = None;
        self.place_on_timeline = false;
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
        if trimmed_prompt.len() > MAX_VIDEO_GEN_PROMPT_BYTES || trimmed_prompt.contains('\0') {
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
            let Some(deliv_id) = self.deliverable_id.clone() else {
                return Err("video-gen-err-no-timed-deliverable");
            };
            (
                Some(deliv_id),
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
            return Err("video-gen-err-invalid-field");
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
    let aspect_placeholder = catalog.lookup("video-gen-aspect-ratio-placeholder");
    let duration_label = catalog.lookup("video-gen-duration-label");
    let duration_placeholder = catalog.lookup("video-gen-duration-placeholder");
    let seed_label = catalog.lookup("video-gen-seed-label");
    let seed_placeholder = catalog.lookup("video-gen-seed-placeholder");
    let ref_image_label = catalog.lookup("video-gen-reference-image-label");
    let ref_image_placeholder = catalog.lookup("video-gen-reference-image-placeholder");
    let end_frame_label = catalog.lookup("video-gen-end-frame-label");
    let end_frame_placeholder = catalog.lookup("video-gen-end-frame-placeholder");
    let track_id_label = catalog.lookup("video-gen-track-id-label");
    let track_id_placeholder = catalog.lookup("video-gen-track-id-placeholder");
    let place_label = catalog.lookup("video-gen-place-on-timeline-label");
    let submit_label = catalog.lookup("video-gen-submit-button");
    let jobs_heading = catalog.lookup("video-gen-jobs-heading");
    let jobs_empty = catalog.lookup("video-gen-jobs-empty");
    let cancel_label = catalog.lookup("media-job-cancel-button");

    let header = row()
        .key("video-gen-drawer-header")
        .w_full()
        .h(46.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(title.clone())
                .key("video-gen-drawer-title")
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(15.0, 600.0))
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
        .height(28.0)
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
        .placeholder(aspect_placeholder)
        .text_style(DirectionCTheme::mono_tabular(11.5, 400.0))
        .height(28.0)
        .width(None)
        .on_edit(|s: &mut ShellState| &mut s.video_gen_aspect_edit)
        .build(kit)
        .key("video-gen-aspect-input")
        .w_full()
        .min_w(0.0);

    let duration_field = TextInput::new(&s.video_gen_duration_edit)
        .label(duration_label.clone())
        .placeholder(duration_placeholder)
        .text_style(DirectionCTheme::mono_tabular(11.5, 400.0))
        .height(28.0)
        .width(None)
        .on_edit(|s: &mut ShellState| &mut s.video_gen_duration_edit)
        .build(kit)
        .key("video-gen-duration-input")
        .w_full()
        .min_w(0.0);

    let seed_field = TextInput::new(&s.video_gen_seed_edit)
        .label(seed_label.clone())
        .placeholder(seed_placeholder)
        .text_style(DirectionCTheme::mono_tabular(11.5, 400.0))
        .height(28.0)
        .width(None)
        .on_edit(|s: &mut ShellState| &mut s.video_gen_seed_edit)
        .build(kit)
        .key("video-gen-seed-input")
        .w_full()
        .min_w(0.0);

    let ref_image_field = TextInput::new(&s.video_gen_ref_image_edit)
        .label(ref_image_label.clone())
        .placeholder(ref_image_placeholder)
        .text_style(DirectionCTheme::mono_tabular(11.5, 400.0))
        .height(28.0)
        .width(None)
        .on_edit(|s: &mut ShellState| &mut s.video_gen_ref_image_edit)
        .build(kit)
        .key("video-gen-ref-image-input")
        .w_full()
        .min_w(0.0);

    let end_frame_field = TextInput::new(&s.video_gen_end_frame_edit)
        .label(end_frame_label.clone())
        .placeholder(end_frame_placeholder)
        .text_style(DirectionCTheme::mono_tabular(11.5, 400.0))
        .height(28.0)
        .width(None)
        .on_edit(|s: &mut ShellState| &mut s.video_gen_end_frame_edit)
        .build(kit)
        .key("video-gen-end-frame-input")
        .w_full()
        .min_w(0.0);

    let track_field = TextInput::new(&s.video_gen_track_edit)
        .label(track_id_label.clone())
        .placeholder(track_id_placeholder)
        .text_style(DirectionCTheme::mono_tabular(11.5, 400.0))
        .height(28.0)
        .width(None)
        .on_edit(|s: &mut ShellState| &mut s.video_gen_track_edit)
        .build(kit)
        .key("video-gen-track-input")
        .w_full()
        .min_w(0.0);

    let place_enabled = s.video_gen_drawer.place_on_timeline();
    let place_label_text = place_label.clone();
    let place_ink = if place_enabled {
        t.accent_amber
    } else {
        t.text_secondary
    };
    let place_toggle_btn = if place_enabled {
        zonda_button_secondary(place_label, kit)
    } else {
        zonda_button_quiet(place_label, kit)
    }
    .label_with(move |font, _ink| {
        text(place_label_text)
            .min_w(0.0)
            .truncate()
            .font(font)
            .color(place_ink)
    })
    .pressed(place_enabled)
    .control_size(ControlSize::Small)
    .on_press(|s: &mut ShellState, tx: &mut Tx| {
        tx.instant();
        let next = !s.video_gen_drawer.place_on_timeline();
        if next && s.video_gen_drawer.deliverable_id().is_none() {
            let msg = s.catalog.lookup("video-gen-err-no-timed-deliverable");
            s.video_gen_drawer.set_error_message(Some(msg));
            return;
        }
        s.video_gen_drawer.set_error_message(None);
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
                .font(DirectionCTheme::sans(11.0, 500.0))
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
                                .font(DirectionCTheme::sans(11.0, 500.0))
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
                                .font(DirectionCTheme::sans(11.0, 500.0))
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
                                .font(DirectionCTheme::sans(11.0, 500.0))
                                .color(t.text_muted),
                        )
                        .child(seed_field),
                ),
        )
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
                            text(ref_image_label)
                                .font(DirectionCTheme::sans(11.0, 500.0))
                                .color(t.text_muted),
                        )
                        .child(ref_image_field),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            text(end_frame_label)
                                .font(DirectionCTheme::sans(11.0, 500.0))
                                .color(t.text_muted),
                        )
                        .child(end_frame_field),
                ),
        )
        .child(place_toggle_btn);

    let form_col = if s.video_gen_drawer.place_on_timeline() {
        let mut ticks_args = FluentArgs::new();
        ticks_args.set("ticks", s.video_gen_drawer.timeline_start_ticks().as_i64());
        let start_label = catalog.lookup_args("video-gen-timeline-start-label", &ticks_args);
        form_col
            .child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .child(
                        text(track_id_label)
                            .font(DirectionCTheme::sans(11.0, 500.0))
                            .color(t.text_muted),
                    )
                    .child(track_field),
            )
            .child(
                text(start_label)
                    .key("video-gen-timeline-start-ticks")
                    .font(DirectionCTheme::mono_tabular(11.0, 500.0))
                    .color(t.text_secondary),
            )
    } else {
        form_col
    }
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
            jobs_col = jobs_col.child(view_media_job_card(
                job,
                "video-gen-job",
                &cancel_label,
                catalog,
                &t,
                kit,
            ));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawer_state_prevents_stale_placement_and_reports_specific_field_errors() {
        let mut drawer = VideoGenDrawerState::new();
        drawer.set_prompt("A cinematic coastal sunrise".to_string());
        drawer.set_place_on_timeline(true);
        assert_eq!(
            drawer.build_request(),
            Err("video-gen-err-no-timed-deliverable")
        );

        drawer.set_deliverable_id(Some("deliv-video".to_string()));
        drawer.set_track_id(Some("invalid/track".to_string()));
        assert_eq!(drawer.build_request(), Err("video-gen-err-invalid-field"));

        drawer.set_track_id(Some("track-v1".to_string()));
        drawer.set_tool_id(Some("custom.video".to_string()));
        drawer.set_prompt(format!("{}   \n", "a".repeat(MAX_VIDEO_GEN_PROMPT_BYTES)));
        let req = drawer
            .build_request()
            .expect("4096-byte trimmed prompt with trailing whitespace must succeed");
        assert_eq!(req.prompt.len(), MAX_VIDEO_GEN_PROMPT_BYTES);

        drawer.clear_for_project_switch();
        assert!(!drawer.place_on_timeline());
        assert_eq!(drawer.tool_id(), None);
        assert_eq!(drawer.deliverable_id(), None);
        assert_eq!(drawer.track_id(), None);
    }
}
