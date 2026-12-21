use std::fmt;

use rune::{El, ScrollSpec, Spring, Tx, col, el, row, text};
use rune_kit_core::{CalloutVariant, ControlSize, Kit, ListRow, Progress, ScrollBar, TextInput};

use crate::brand_presets::sanitize_key_segment;
use crate::daemon::{MediaJobRecord, MediaJobState, SecretInput, SecretMetadata};
use crate::i18n::{FluentArgs, I18nCatalog};
use crate::kit::{
    zonda_button_danger, zonda_button_primary, zonda_button_quiet, zonda_callout_banner,
    zonda_scroll_bar_style,
};
use crate::shell::ShellState;
use crate::theme::DirectionCTheme;

/// Canonical masked display string shown whenever a secret is present or being entered.
pub const MASKED_SECRET_DISPLAY: &str = "••••••••";

/// Maximum tracked Media Jobs retained in the UI state per open project.
pub const MAX_TRACKED_MEDIA_JOBS: usize = 64;

const MAX_SECRET_KEY_BYTES: usize = 64;
const DRAWER_WIDTH: f32 = 440.0;
const PROGRESS_TRACK_W: f32 = 360.0;

/// Returns an empty string when `char_len == 0` or [`MASKED_SECRET_DISPLAY`] otherwise,
/// never reflecting secret length or characters in visible UI text.
pub const fn mask_secret_display(char_len: usize) -> &'static str {
    if char_len == 0 {
        ""
    } else {
        MASKED_SECRET_DISPLAY
    }
}

/// Returns the Fluent `.ftl` key for a [`MediaJobState`] status badge.
pub const fn media_job_state_key(state: &MediaJobState) -> &'static str {
    match state {
        MediaJobState::Queued => "media-job-state-queued",
        MediaJobState::Running { .. } => "media-job-state-running",
        MediaJobState::Succeeded { .. } => "media-job-state-succeeded",
        MediaJobState::Failed { .. } => "media-job-state-failed",
        MediaJobState::Cancelled => "media-job-state-cancelled",
    }
}

/// Computes a clamped integer percentage (`0..=100`) for a [`MediaJobState`].
pub fn media_job_progress_percent(state: &MediaJobState) -> u8 {
    match state {
        MediaJobState::Queued | MediaJobState::Failed { .. } | MediaJobState::Cancelled => 0,
        MediaJobState::Succeeded { .. } => 100,
        MediaJobState::Running { progress } => {
            if !progress.is_finite() || *progress <= 0.0 {
                return 0;
            }
            let clamped = progress.clamp(0.0, 1.0);
            let pct = (clamped * 100.0).round() as u32;
            u8::try_from(pct.min(100)).unwrap_or(100)
        }
    }
}

fn is_valid_secret_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_SECRET_KEY_BYTES
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// UI state for the masked **Providers / Keys** settings drawer.
///
/// Closed by default so existing desktop snapshots remain untouched. Raw secret input is redacted
/// from [`fmt::Debug`], never rendered unmasked, and cleared immediately on submit or close.
#[derive(Clone, Default)]
pub struct ProvidersDrawerState {
    open: bool,
    secrets: Vec<SecretMetadata>,
    key_input: String,
    value_input: String,
    status_message: Option<String>,
    error_message: Option<String>,
}

impl fmt::Debug for ProvidersDrawerState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProvidersDrawerState")
            .field("open", &self.open)
            .field("secrets", &self.secrets)
            .field("key_input", &self.key_input)
            .field(
                "value_input",
                if self.value_input.is_empty() {
                    &""
                } else {
                    &"[REDACTED]"
                },
            )
            .field("status_message", &self.status_message)
            .field("error_message", &self.error_message)
            .finish()
    }
}

impl ProvidersDrawerState {
    pub fn new() -> Self {
        Self::default()
    }

    pub const fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        self.open = true;
    }

    /// Closes the drawer and clears any unsent raw secret input buffer immediately.
    pub fn close(&mut self) {
        self.open = false;
        self.value_input.clear();
    }

    /// Toggles drawer visibility and returns the new `is_open` state.
    pub fn toggle(&mut self) -> bool {
        if self.open {
            self.close();
        } else {
            self.open();
        }
        self.open
    }

    pub fn secrets(&self) -> &[SecretMetadata] {
        &self.secrets
    }

    pub fn set_secrets(&mut self, secrets: Vec<SecretMetadata>) {
        self.secrets = secrets;
    }

    pub fn has_secret(&self, key: &str) -> bool {
        self.secrets.iter().any(|s| s.key == key && s.present)
    }

    pub fn key_input(&self) -> &str {
        &self.key_input
    }

    pub fn set_key_input(&mut self, key: String) {
        self.key_input = key;
    }

    pub fn set_value_input(&mut self, value: String) {
        self.value_input = value;
    }

    /// Returns a strictly masked display representation of the current value input buffer.
    pub fn masked_value_display(&self) -> &'static str {
        mask_secret_display(self.value_input.len())
    }

    /// Validates the pending secret name and value, returning `(key, SecretInput)` and clearing
    /// internal input buffers on success (and always clearing the secret value buffer on error),
    /// or returning a Fluent `.ftl` error key on failure.
    pub fn take_pending_secret(&mut self) -> Result<(String, SecretInput), &'static str> {
        let key = self.key_input.trim().to_string();
        if !is_valid_secret_key(&key) {
            self.value_input.clear();
            return Err("providers-key-invalid-name");
        }
        if self.value_input.trim().is_empty() || self.value_input.contains('\0') {
            self.value_input.clear();
            return Err("providers-key-empty-value");
        }
        let raw_value = std::mem::take(&mut self.value_input);
        self.key_input.clear();
        Ok((key, SecretInput::new(raw_value)))
    }

    pub fn status_message(&self) -> Option<&str> {
        self.status_message.as_deref()
    }

    pub fn set_status_message(&mut self, message: Option<String>) {
        self.status_message = message;
    }

    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    pub fn set_error_message(&mut self, message: Option<String>) {
        self.error_message = message;
    }
}

/// Bounded, monotonic per-project tracked Media Jobs UI state.
#[derive(Debug, Clone, Default)]
pub struct MediaJobsState {
    jobs: Vec<MediaJobRecord>,
}

impl MediaJobsState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn jobs(&self) -> &[MediaJobRecord] {
        &self.jobs
    }

    pub fn active_jobs(&self) -> Vec<&MediaJobRecord> {
        self.jobs
            .iter()
            .filter(|j| !j.state.is_terminal())
            .collect()
    }

    pub fn has_active_jobs(&self) -> bool {
        self.jobs.iter().any(|j| !j.state.is_terminal())
    }

    /// Inserts or updates a tracked Media Job while preserving monotonic progress and absorbing
    /// terminal states (`Succeeded` / `Failed` / `Cancelled`) within [`MAX_TRACKED_MEDIA_JOBS`].
    pub fn upsert_job(&mut self, incoming: MediaJobRecord) {
        if let Some(existing) = self.jobs.iter_mut().find(|j| j.job_id == incoming.job_id) {
            if existing.state.is_terminal() {
                return;
            }
            if let MediaJobState::Running { progress: prev } = existing.state {
                match incoming.state {
                    MediaJobState::Queued => return,
                    MediaJobState::Running { progress: next } if next < prev => return,
                    _ => {}
                }
            }
            *existing = incoming;
            return;
        }

        if self.jobs.len() >= MAX_TRACKED_MEDIA_JOBS {
            if let Some(evict_idx) = self.jobs.iter().rposition(|j| j.state.is_terminal()) {
                let _ = self.jobs.remove(evict_idx);
            } else {
                let _ = self.jobs.pop();
            }
        }
        self.jobs.insert(0, incoming);
    }

    pub fn replace_jobs(&mut self, mut jobs: Vec<MediaJobRecord>) {
        jobs.truncate(MAX_TRACKED_MEDIA_JOBS);
        self.jobs = jobs;
    }

    pub fn clear_for_project_switch(&mut self) {
        self.jobs.clear();
    }
}

/// Renders a compact live Media Jobs progress indicator in the top bar ONLY when at least one
/// active (`Queued` or `Running`) Media Job exists, leaving idle chrome pixels untouched.
pub(crate) fn view_media_jobs_top_indicator(s: &ShellState) -> Option<El> {
    let active = s.media_jobs.active_jobs();
    if active.is_empty() {
        return None;
    }
    let t = s.theme;
    let mut args = FluentArgs::new();
    args.set("count", active.len() as i64);
    let label = s.catalog.lookup_args("media-job-active-indicator", &args);

    Some(
        el().key("media-job-status-chip")
            .role("button")
            .label(label.clone())
            .focusable(true)
            .h(26.0)
            .px(8.0)
            .fill(t.bg_surface_raised)
            .hover_fill(t.bg_surface_hover)
            .center()
            .on_press(|s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.toggle_providers_drawer();
            })
            .child(
                text(label)
                    .font(DirectionCTheme::sans(11.5, 500.0))
                    .color(t.accent_amber),
            ),
    )
}

/// Renders the masked **Providers / Keys** and **Media Jobs** right-side overlay drawer when open.
pub(crate) fn view_providers_drawer_with_overlays(
    s: &ShellState,
    kit: &Kit,
    overlays: &mut Vec<El>,
) {
    if !s.providers_drawer.is_open() {
        return;
    }

    let t = s.theme;
    let catalog: &I18nCatalog = &s.catalog;
    let title = catalog.lookup("providers-drawer-title");
    let close_label = catalog.lookup("providers-drawer-close");
    let keys_heading = catalog.lookup("providers-keys-heading");
    let keys_empty = catalog.lookup("providers-keys-empty");
    let key_name_label = catalog.lookup("providers-key-name-label");
    let key_value_label = catalog.lookup("providers-key-value-label");
    let save_label = catalog.lookup("providers-key-save-button");
    let delete_label = catalog.lookup("providers-key-delete-button");
    let present_badge = catalog.lookup("providers-key-present-badge");
    let jobs_heading = catalog.lookup("media-jobs-heading");
    let jobs_empty = catalog.lookup("media-jobs-empty");
    let cancel_label = catalog.lookup("media-job-cancel-button");

    let header = row()
        .key("providers-drawer-header")
        .w_full()
        .items_center()
        .justify_between()
        .child(
            text(title.clone())
                .font(DirectionCTheme::sans(15.0, 600.0))
                .color(t.text_primary),
        )
        .child(
            zonda_button_quiet(close_label, kit)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.close_providers_drawer();
                })
                .build(kit)
                .key("btn-providers-drawer-close"),
        );

    let key_input = TextInput::new(&s.providers_key_edit)
        .label(key_name_label.clone())
        .placeholder(key_name_label.clone())
        .text_style(DirectionCTheme::mono_tabular(11.5, 400.0))
        .height(28.0)
        .width(None)
        .on_edit(|s: &mut ShellState| &mut s.providers_key_edit)
        .build(kit)
        .key("providers-secret-name-input");

    let value_input = TextInput::new(&s.providers_value_edit)
        .label(key_value_label.clone())
        .placeholder(key_value_label.clone())
        .secure()
        .text_style(DirectionCTheme::mono_tabular(11.5, 400.0))
        .height(28.0)
        .width(None)
        .on_edit(|s: &mut ShellState| &mut s.providers_value_edit)
        .on_submit(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.trigger_save_provider_secret();
        })
        .build(kit)
        .key("providers-secret-value-input");

    let save_btn = zonda_button_primary(save_label, kit)
        .control_size(ControlSize::Regular)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.trigger_save_provider_secret();
        })
        .build(kit)
        .key("btn-providers-secret-save");

    let mut body = col()
        .key("providers-drawer-body")
        .w_full()
        .gap(12.0)
        .child(
            text(keys_heading)
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.text_muted),
        )
        .child(key_input)
        .child(value_input)
        .child(save_btn);

    if let Some(status) = s.providers_drawer.status_message() {
        body = body.child(zonda_callout_banner(
            "providers-status-banner",
            CalloutVariant::Info,
            status.to_string(),
            kit,
        ));
    }
    if let Some(err) = s.providers_drawer.error_message() {
        body = body.child(zonda_callout_banner(
            "providers-error-banner",
            CalloutVariant::Danger,
            err.to_string(),
            kit,
        ));
    }

    if s.providers_drawer.secrets().is_empty() {
        body = body.child(
            text(keys_empty)
                .w_full()
                .wrap()
                .font(DirectionCTheme::sans(12.0, 400.0))
                .color(t.text_muted),
        );
    } else {
        let mut secrets_col = col().key("providers-secrets-list").w_full().gap(6.0);
        for meta in s.providers_drawer.secrets() {
            let key_for_delete = meta.key.clone();
            let row_key = format!("providers-secret-row-{}", sanitize_key_segment(&meta.key));
            let del_key = format!("btn-providers-secret-del-{}", sanitize_key_segment(&meta.key));
            let del_btn = zonda_button_danger(delete_label.clone(), kit)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut ShellState, tx: &mut Tx| {
                    tx.instant();
                    s.trigger_delete_provider_secret(key_for_delete.clone());
                })
                .build(kit)
                .key(del_key);
            let row_el = ListRow::new(format!(
                "{} · {present_badge} · {MASKED_SECRET_DISPLAY}",
                meta.key
            ))
            .control_size(ControlSize::Small)
            .trailing(del_btn)
            .build(kit)
            .key(row_key);
            secrets_col = secrets_col.child(row_el);
        }
        body = body.child(secrets_col);
    }

    let mut jobs_section = col()
        .key("providers-media-jobs-section")
        .w_full()
        .min_w(0.0)
        .pt(12.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_subtle)
        .gap(8.0)
        .child(
            text(jobs_heading)
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.text_muted),
        );

    if s.media_jobs.jobs().is_empty() {
        jobs_section = jobs_section.child(
            text(jobs_empty)
                .w_full()
                .wrap()
                .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                .color(t.text_muted),
        );
    } else {
        let mut jobs_col = col()
            .key("providers-media-jobs-list")
            .w_full()
            .min_w(0.0)
            .gap(12.0);
        for job in s.media_jobs.jobs() {
            let state_text = catalog.lookup(media_job_state_key(&job.state));
            let pct = media_job_progress_percent(&job.state);
            let mut pct_args = FluentArgs::new();
            pct_args.set("percent", i64::from(pct));
            let pct_label = catalog.lookup_args("media-job-progress-percent", &pct_args);
            let job_id_for_cancel = job.job_id.clone();
            let row_key = format!("media-job-row-{}", sanitize_key_segment(&job.job_id));
            let bar_key = format!("media-job-bar-{}", sanitize_key_segment(&job.job_id));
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
                    "btn-media-job-cancel-{}",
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
        .key("providers-drawer-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(body)
        .scroll_bar_styled(zonda_scroll_bar_style(kit, &t));

    let drawer_panel = col()
        .key("providers-drawer")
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
        .key("providers-drawer-backdrop")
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
            s.close_providers_drawer();
        })
        .child(drawer_panel);

    overlays.push(backdrop);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{PALETTE_CMD_OPEN_PROVIDERS_ID, PaletteAction, build_palette_items};

    #[test]
    fn take_pending_secret_clears_value_input_even_on_validation_error() {
        let mut drawer = ProvidersDrawerState::new();
        drawer.set_key_input("bad key!".to_string());
        drawer.set_value_input("raw-secret-must-not-linger".to_string());
        assert_eq!(
            drawer.take_pending_secret(),
            Err("providers-key-invalid-name")
        );
        assert!(
            drawer.masked_value_display().is_empty(),
            "value_input must be cleared immediately when validation fails"
        );
    }

    #[test]
    fn command_palette_exposes_open_providers_in_en_and_es() {
        let mut catalog = I18nCatalog::bundled().expect("bundled locales");
        let en_items = build_palette_items(&catalog, None, &[], None);
        let en_open = en_items
            .iter()
            .find(|i| i.id == PALETTE_CMD_OPEN_PROVIDERS_ID)
            .expect("OpenProviders item in English palette");
        assert_eq!(en_open.action, PaletteAction::OpenProviders);
        assert_eq!(en_open.title, catalog.lookup("providers-open-button"));
        assert!(!en_open.enabled, "offline palette disables daemon-backed Providers drawer");

        let connected_reg = crate::daemon::CommandRegistryResponse {
            schema_version: 1,
            active_project: Some("/tmp/demo".to_string()),
            commands: Vec::new(),
            projects: Vec::new(),
        };
        let connected_en = build_palette_items(&catalog, Some(&connected_reg), &[], None);
        let connected_open = connected_en
            .iter()
            .find(|i| i.id == PALETTE_CMD_OPEN_PROVIDERS_ID)
            .expect("OpenProviders item when connected");
        assert!(connected_open.enabled);

        catalog.set_locale("es").expect("set es locale");
        let es_items = build_palette_items(&catalog, Some(&connected_reg), &[], None);
        let es_open = es_items
            .iter()
            .find(|i| i.id == PALETTE_CMD_OPEN_PROVIDERS_ID)
            .expect("OpenProviders item in Spanish palette");
        assert_eq!(es_open.action, PaletteAction::OpenProviders);
        assert_eq!(es_open.title, catalog.lookup("providers-open-button"));
        assert!(es_open.enabled);
        assert_ne!(es_open.title, en_open.title);
    }
}
