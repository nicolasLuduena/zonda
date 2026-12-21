use crate::i18n::{FluentArgs, I18nCatalog};

pub use crate::daemon::{TimeTravelSnapshot, TimeTravelSnapshotKind};

/// Maximum UTF-8 byte length accepted for a user-named Time Travel Snapshot label.
pub const MAX_CHECKPOINT_LABEL_BYTES: usize = 256;

/// Initial number of snapshot rows rendered in the Time Travel drawer before progressive expansion.
pub const INITIAL_DRAWER_VISIBLE_SNAPSHOTS: usize = 50;

/// Stable UI element key for the named checkpoint input field inside the Time Travel drawer.
pub const TIME_TRAVEL_LABEL_INPUT_KEY: &str = "time-travel-label-input";

const MAX_SNAPSHOT_ID_BYTES: usize = 128;
const HEADLESS_DETERMINISTIC_TIMESTAMP: &str = "2026-12-15 00:00 UTC";

/// Filter mode for the Time Travel Snapshot drawer list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SnapshotFilter {
    #[default]
    All,
    Named,
    Auto,
}

impl SnapshotFilter {
    /// Returns whether `kind` passes this filter.
    pub const fn matches(self, kind: TimeTravelSnapshotKind) -> bool {
        match self {
            Self::All => true,
            Self::Named => matches!(kind, TimeTravelSnapshotKind::Named),
            Self::Auto => matches!(kind, TimeTravelSnapshotKind::Auto),
        }
    }
}

/// Pre-formatted, localized view model for one Time Travel Snapshot row in the drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotRowView {
    pub snapshot_id: String,
    pub label: String,
    pub kind: TimeTravelSnapshotKind,
    pub kind_badge: String,
    pub revision_badge: String,
    pub timestamp_display: String,
    pub timestamp_exact: String,
    pub size_summary: String,
}

/// Pure, deterministic state machine for the Studio Time Travel Snapshot drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeTravelState {
    open: bool,
    snapshots: Vec<TimeTravelSnapshot>,
    filter: SnapshotFilter,
    visible_limit: usize,
    selected_snapshot_id: Option<String>,
    notice: Option<String>,
    error: Option<String>,
}

impl Default for TimeTravelState {
    fn default() -> Self {
        Self {
            open: false,
            snapshots: Vec::new(),
            filter: SnapshotFilter::default(),
            visible_limit: INITIAL_DRAWER_VISIBLE_SNAPSHOTS,
            selected_snapshot_id: None,
            notice: None,
            error: None,
        }
    }
}

impl TimeTravelState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        self.open = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.visible_limit = INITIAL_DRAWER_VISIBLE_SNAPSHOTS;
        self.error = None;
    }

    pub fn toggle(&mut self) -> bool {
        self.open = !self.open;
        if !self.open {
            self.visible_limit = INITIAL_DRAWER_VISIBLE_SNAPSHOTS;
            self.error = None;
        }
        self.open
    }

    pub fn set_snapshots(&mut self, snapshots: Vec<TimeTravelSnapshot>) {
        self.snapshots = snapshots;
        if let Some(selected) = self.selected_snapshot_id.as_deref()
            && !self.snapshots.iter().any(|s| s.snapshot_id == selected)
        {
            self.selected_snapshot_id = None;
        }
    }

    pub fn insert_newest_snapshot(&mut self, snapshot: TimeTravelSnapshot) {
        self.snapshots
            .retain(|existing| existing.snapshot_id != snapshot.snapshot_id);
        self.snapshots.insert(0, snapshot);
    }

    pub fn snapshots(&self) -> &[TimeTravelSnapshot] {
        &self.snapshots
    }

    pub fn visible_snapshots(&self) -> Vec<&TimeTravelSnapshot> {
        self.snapshots
            .iter()
            .filter(|s| self.filter.matches(s.kind))
            .collect()
    }

    /// Maximum number of matching snapshot cards rendered before the "Show more" control.
    pub fn visible_limit(&self) -> usize {
        self.visible_limit
    }

    /// Expands the rendered drawer window by [`INITIAL_DRAWER_VISIBLE_SNAPSHOTS`] rows.
    pub fn show_more(&mut self) {
        self.visible_limit = self
            .visible_limit
            .saturating_add(INITIAL_DRAWER_VISIBLE_SNAPSHOTS);
    }

    /// Returns how many snapshots match the current filter beyond [`Self::visible_limit`].
    pub fn remaining_hidden_count(&self) -> usize {
        let matching = self
            .snapshots
            .iter()
            .filter(|s| self.filter.matches(s.kind))
            .count();
        matching.saturating_sub(self.visible_limit)
    }

    /// Returns `(total, named, auto)` snapshot counts across all loaded entries.
    pub fn counts(&self) -> (usize, usize, usize) {
        let mut named = 0usize;
        let mut auto = 0usize;
        for snap in &self.snapshots {
            match snap.kind {
                TimeTravelSnapshotKind::Named => named = named.saturating_add(1),
                TimeTravelSnapshotKind::Auto => auto = auto.saturating_add(1),
            }
        }
        (self.snapshots.len(), named, auto)
    }

    pub fn filter(&self) -> SnapshotFilter {
        self.filter
    }

    pub fn set_filter(&mut self, filter: SnapshotFilter) {
        self.filter = filter;
        self.visible_limit = INITIAL_DRAWER_VISIBLE_SNAPSHOTS;
    }

    pub fn selected_snapshot_id(&self) -> Option<&str> {
        self.selected_snapshot_id.as_deref()
    }

    pub fn select_snapshot(&mut self, snapshot_id: impl Into<String>) {
        self.selected_snapshot_id = Some(snapshot_id.into());
    }

    pub fn set_notice(&mut self, notice: Option<String>) {
        if notice.is_some() {
            self.error = None;
        }
        self.notice = notice;
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn set_error(&mut self, error: Option<String>) {
        if error.is_some() {
            self.notice = None;
        }
        self.error = error;
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn clear_for_project_switch(&mut self) {
        self.snapshots.clear();
        self.visible_limit = INITIAL_DRAWER_VISIBLE_SNAPSHOTS;
        self.selected_snapshot_id = None;
        self.notice = None;
        self.error = None;
    }
}

/// Returns the Fluent `.ftl` error key when `raw` is not a valid checkpoint label, or `None`
/// when valid.
pub fn checkpoint_label_error_key(raw: &str) -> Option<&'static str> {
    if raw.chars().any(char::is_control) {
        return Some("time-travel-err-label-control");
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some("time-travel-err-label-empty");
    }
    if trimmed.len() > MAX_CHECKPOINT_LABEL_BYTES {
        return Some("time-travel-err-label-too-long");
    }
    None
}

/// Validates and trims a user-supplied named checkpoint label before sending it to the daemon.
pub fn validate_checkpoint_label(raw: &str) -> Result<String, &'static str> {
    if let Some(key) = checkpoint_label_error_key(raw) {
        return Err(match key {
            "time-travel-err-label-control" => "checkpoint label cannot contain control characters",
            "time-travel-err-label-empty" => "checkpoint label cannot be empty",
            _ => "checkpoint label exceeds 256 UTF-8 bytes",
        });
    }
    Ok(raw.trim().to_string())
}

/// Returns the Fluent `.ftl` error key when `raw` is not a valid snapshot identifier, or `None`
/// when valid.
pub fn snapshot_id_error_key(raw: &str) -> Option<&'static str> {
    if raw.is_empty() || raw.len() > MAX_SNAPSHOT_ID_BYTES {
        return Some("time-travel-err-id-bounds");
    }
    if raw.contains("..") || raw.starts_with('.') {
        return Some("time-travel-err-id-traversal");
    }
    if raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        None
    } else {
        Some("time-travel-err-id-charset")
    }
}

/// Validates a snapshot identifier before sending a restore request to the daemon.
pub fn validate_snapshot_id(raw: &str) -> Result<&str, &'static str> {
    if let Some(key) = snapshot_id_error_key(raw) {
        return Err(match key {
            "time-travel-err-id-bounds" => "snapshot_id must be non-empty and within length bounds",
            "time-travel-err-id-traversal" => "snapshot_id cannot contain path traversal segments",
            _ => "snapshot_id must contain only ASCII letters, digits, '-', '_', or '.'",
        });
    }
    Ok(raw)
}

/// Maps known internal client-side error sentinels into localized Fluent messages so English
/// client validation/precondition text never leaks into non-English UI banners.
pub fn localize_client_error_reason(catalog: &I18nCatalog, reason: &str) -> String {
    let trimmed = reason.trim();
    let stripped = trimmed
        .strip_prefix("mirror diff application error:")
        .or_else(|| trimmed.strip_prefix("mirror diff apply failed:"))
        .map(str::trim)
        .unwrap_or(trimmed);
    let key = match stripped {
        "no active project" | "no active project mirror" | "time-travel-err-no-active-project" => {
            Some("time-travel-err-no-active-project")
        }
        "skills-err-disconnected" => Some("skills-err-disconnected"),
        "transcript-err-stale-project" => Some("transcript-err-stale-project"),
        "transcript cut resolved to zero removable timeline ranges"
        | "transcript-err-no-removable-ranges" => Some("transcript-err-no-removable-ranges"),
        "checkpoint label cannot contain control characters" | "time-travel-err-label-control" => {
            Some("time-travel-err-label-control")
        }
        "checkpoint label cannot be empty" | "time-travel-err-label-empty" => {
            Some("time-travel-err-label-empty")
        }
        "checkpoint label exceeds 256 UTF-8 bytes" | "time-travel-err-label-too-long" => {
            Some("time-travel-err-label-too-long")
        }
        "snapshot_id must be non-empty and within length bounds" | "time-travel-err-id-bounds" => {
            Some("time-travel-err-id-bounds")
        }
        "snapshot_id cannot contain path traversal segments"
        | "time-travel-err-id-traversal" => Some("time-travel-err-id-traversal"),
        "snapshot_id must contain only ASCII letters, digits, '-', '_', or '.'"
        | "time-travel-err-id-charset" => Some("time-travel-err-id-charset"),
        _ => None,
    };
    match key {
        Some(ftl_key) => catalog.lookup(ftl_key),
        None => reason.to_string(),
    }
}

/// Formats an RFC 3339 timestamp (e.g. `"2026-12-15T14:30:45Z"` or `"2026-12-15T14:30:45-03:00"`)
/// into a clean display string, preserving non-UTC timezone offsets verbatim.
pub fn format_snapshot_timestamp(raw_rfc3339: &str) -> String {
    let trimmed = raw_rfc3339.trim();
    if trimmed.is_empty() {
        return "--".to_string();
    }
    let Some((date_part, rest)) = trimmed.split_once('T').or_else(|| trimmed.split_once('t'))
    else {
        return trimmed.to_string();
    };
    if !is_ascii_date(date_part) {
        return trimmed.to_string();
    }
    let Some(time_core) = rest.get(..8) else {
        return trimmed.to_string();
    };
    if !is_ascii_hms(time_core) {
        return trimmed.to_string();
    }
    let after_hms = rest.get(8..).unwrap_or("");
    let tz_part = if let Some(after_dot) = after_hms.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if frac_len == 0 {
            return trimmed.to_string();
        }
        after_dot.get(frac_len..).unwrap_or("")
    } else {
        after_hms
    };

    if matches!(tz_part, "Z" | "z" | "+00:00" | "-00:00") {
        format!("{date_part} {time_core} UTC")
    } else if is_ascii_tz_offset(tz_part) {
        format!("{date_part} {time_core} {tz_part}")
    } else {
        trimmed.to_string()
    }
}

/// Formats a snapshot timestamp for UI display, substituting a fixed token in headless mode so
/// pixel goldens remain deterministic across runs while exact timestamps stay in metadata.
pub fn display_snapshot_timestamp(raw_rfc3339: &str, headless: bool) -> String {
    if headless {
        HEADLESS_DETERMINISTIC_TIMESTAMP.to_string()
    } else {
        format_snapshot_timestamp(raw_rfc3339)
    }
}

/// Formats uncompressed snapshot payload size using concise binary units (`B`, `KB`, `MB`).
pub fn format_snapshot_size(uncompressed_bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    if uncompressed_bytes < KIB {
        format!("{uncompressed_bytes} B")
    } else if uncompressed_bytes < MIB {
        let kb = uncompressed_bytes as f64 / KIB as f64;
        format!("{kb:.1} KB")
    } else {
        let mb = uncompressed_bytes as f64 / MIB as f64;
        format!("{mb:.1} MB")
    }
}

/// Builds a localized [`SnapshotRowView`] for one `.zonda/history.db` snapshot entry.
pub fn build_snapshot_summary(
    catalog: &I18nCatalog,
    snapshot: &TimeTravelSnapshot,
    headless: bool,
) -> SnapshotRowView {
    let kind_key = match snapshot.kind {
        TimeTravelSnapshotKind::Named => "time-travel-kind-named",
        TimeTravelSnapshotKind::Auto => "time-travel-kind-auto",
    };
    let kind_badge = catalog.lookup(kind_key);

    let mut rev_args = FluentArgs::new();
    rev_args.set("rev", snapshot.revision.to_string());
    let revision_badge = catalog.lookup_args("shell-revision-badge", &rev_args);

    let timestamp_exact = format_snapshot_timestamp(&snapshot.created_at);
    let timestamp_display = display_snapshot_timestamp(&snapshot.created_at, headless);
    let size_summary = format_snapshot_size(snapshot.uncompressed_bytes);

    SnapshotRowView {
        snapshot_id: snapshot.snapshot_id.clone(),
        label: snapshot.label.clone(),
        kind: snapshot.kind,
        kind_badge,
        revision_badge,
        timestamp_display,
        timestamp_exact,
        size_summary,
    }
}

fn is_ascii_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b.first().is_some_and(u8::is_ascii_digit)
        && b.get(1).is_some_and(u8::is_ascii_digit)
        && b.get(2).is_some_and(u8::is_ascii_digit)
        && b.get(3).is_some_and(u8::is_ascii_digit)
        && b.get(4) == Some(&b'-')
        && b.get(5).is_some_and(u8::is_ascii_digit)
        && b.get(6).is_some_and(u8::is_ascii_digit)
        && b.get(7) == Some(&b'-')
        && b.get(8).is_some_and(u8::is_ascii_digit)
        && b.get(9).is_some_and(u8::is_ascii_digit)
}

fn is_ascii_hms(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 8
        && b.first().is_some_and(u8::is_ascii_digit)
        && b.get(1).is_some_and(u8::is_ascii_digit)
        && b.get(2) == Some(&b':')
        && b.get(3).is_some_and(u8::is_ascii_digit)
        && b.get(4).is_some_and(u8::is_ascii_digit)
        && b.get(5) == Some(&b':')
        && b.get(6).is_some_and(u8::is_ascii_digit)
        && b.get(7).is_some_and(u8::is_ascii_digit)
}

fn is_ascii_tz_offset(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 6
        && matches!(b.first(), Some(b'+' | b'-'))
        && b.get(1).is_some_and(u8::is_ascii_digit)
        && b.get(2).is_some_and(u8::is_ascii_digit)
        && b.get(3) == Some(&b':')
        && b.get(4).is_some_and(u8::is_ascii_digit)
        && b.get(5).is_some_and(u8::is_ascii_digit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_snapshots_drops_stale_selection_and_keeps_valid_selection() {
        let mut state = TimeTravelState::new();
        let snaps = vec![
            TimeTravelSnapshot {
                snapshot_id: "snap-1".to_string(),
                label: "First".to_string(),
                kind: TimeTravelSnapshotKind::Named,
                created_at: "2026-12-15T10:00:00Z".to_string(),
                revision: 1,
                uncompressed_bytes: 1024,
                compressed_bytes: 512,
                payload_sha256: "a".repeat(64),
            },
            TimeTravelSnapshot {
                snapshot_id: "snap-2".to_string(),
                label: "Auto".to_string(),
                kind: TimeTravelSnapshotKind::Auto,
                created_at: "2026-12-15T10:05:00Z".to_string(),
                revision: 2,
                uncompressed_bytes: 2048,
                compressed_bytes: 768,
                payload_sha256: "b".repeat(64),
            },
        ];
        state.set_snapshots(snaps.clone());
        state.select_snapshot("snap-2");
        assert_eq!(state.selected_snapshot_id(), Some("snap-2"));

        state.set_snapshots(vec![snaps[0].clone()]);
        assert_eq!(state.selected_snapshot_id(), None);
    }

    #[test]
    fn format_snapshot_timestamp_handles_utc_and_offset_and_malformed() {
        assert_eq!(
            format_snapshot_timestamp("2026-12-15T14:30:45Z"),
            "2026-12-15 14:30:45 UTC"
        );
        assert_eq!(
            format_snapshot_timestamp("2026-12-15T14:30:45.123Z"),
            "2026-12-15 14:30:45 UTC"
        );
        assert_eq!(
            format_snapshot_timestamp("2026-12-15T14:30:45+00:00"),
            "2026-12-15 14:30:45 UTC"
        );
        assert_eq!(
            format_snapshot_timestamp("2026-12-15T14:30:45-00:00"),
            "2026-12-15 14:30:45 UTC"
        );
        assert_eq!(
            format_snapshot_timestamp("2026-12-15T14:30:45+02:00"),
            "2026-12-15 14:30:45 +02:00"
        );
        assert_eq!(
            format_snapshot_timestamp("2026-12-15T14:30:45.5-03:00"),
            "2026-12-15 14:30:45 -03:00"
        );
        assert_eq!(
            format_snapshot_timestamp("2026-12-15T14:30:45.bad"),
            "2026-12-15T14:30:45.bad"
        );
        assert_eq!(
            format_snapshot_timestamp("2026-12-15T14:30:45"),
            "2026-12-15T14:30:45"
        );
        assert_eq!(format_snapshot_timestamp(""), "--");
        assert_eq!(format_snapshot_timestamp("raw-label"), "raw-label");
    }

    #[test]
    fn large_u64_revision_formats_without_signed_wrap() {
        let catalog = I18nCatalog::bundled().expect("bundled");
        let snap = TimeTravelSnapshot {
            snapshot_id: "snap-max".to_string(),
            label: "Max Rev".to_string(),
            kind: TimeTravelSnapshotKind::Named,
            created_at: "2026-12-15T10:00:00Z".to_string(),
            revision: u64::MAX,
            uncompressed_bytes: 64,
            compressed_bytes: 32,
            payload_sha256: "a".repeat(64),
        };
        let row = build_snapshot_summary(&catalog, &snap, false);
        assert_eq!(row.revision_badge, format!("Rev {}", u64::MAX));
    }

    #[test]
    fn drawer_visible_limit_bounds_large_snapshot_lists_and_resets_on_filter_or_close() {
        let mut state = TimeTravelState::new();
        let snaps: Vec<TimeTravelSnapshot> = (0..120u64)
            .map(|i| TimeTravelSnapshot {
                snapshot_id: format!("snap-{i:04}"),
                label: format!("Checkpoint {i}"),
                kind: if i % 2 == 0 {
                    TimeTravelSnapshotKind::Named
                } else {
                    TimeTravelSnapshotKind::Auto
                },
                created_at: "2026-12-15T10:00:00Z".to_string(),
                revision: i,
                uncompressed_bytes: 256,
                compressed_bytes: 128,
                payload_sha256: "a".repeat(64),
            })
            .collect();
        state.open();
        state.set_snapshots(snaps);

        assert_eq!(state.visible_limit(), INITIAL_DRAWER_VISIBLE_SNAPSHOTS);
        assert_eq!(
            state.remaining_hidden_count(),
            120 - INITIAL_DRAWER_VISIBLE_SNAPSHOTS
        );

        state.show_more();
        assert_eq!(state.visible_limit(), INITIAL_DRAWER_VISIBLE_SNAPSHOTS * 2);
        assert_eq!(
            state.remaining_hidden_count(),
            120 - INITIAL_DRAWER_VISIBLE_SNAPSHOTS * 2
        );

        // Changing filter or closing resets the window back to the initial page size.
        state.set_filter(SnapshotFilter::Named);
        assert_eq!(state.visible_limit(), INITIAL_DRAWER_VISIBLE_SNAPSHOTS);
        assert_eq!(
            state.remaining_hidden_count(),
            60 - INITIAL_DRAWER_VISIBLE_SNAPSHOTS
        );

        state.show_more();
        assert_eq!(state.remaining_hidden_count(), 0);
        state.close();
        assert_eq!(state.visible_limit(), INITIAL_DRAWER_VISIBLE_SNAPSHOTS);
    }

    #[test]
    fn snapshot_id_and_client_error_reasons_localize_in_spanish() {
        let mut catalog = I18nCatalog::bundled().expect("bundled");
        catalog.set_locale("es").expect("set es");

        for bad_id in ["", "../escape", "bad/id", &"a".repeat(200)] {
            let key = snapshot_id_error_key(bad_id).expect("invalid snapshot_id must yield key");
            let localized = catalog.lookup(key);
            assert_ne!(localized, key, "Spanish catalog missing `{key}`");
            assert!(
                !localized.contains("snapshot_id"),
                "Spanish snapshot_id error must not leak English, got: `{localized}`"
            );
        }

        let no_proj = localize_client_error_reason(&catalog, "no active project");
        assert_eq!(no_proj, catalog.lookup("time-travel-err-no-active-project"));
        assert!(!no_proj.contains("no active project"));

        let wrapped = localize_client_error_reason(
            &catalog,
            "mirror diff apply failed: time-travel-err-id-traversal",
        );
        assert_eq!(wrapped, catalog.lookup("time-travel-err-id-traversal"));
    }
}
