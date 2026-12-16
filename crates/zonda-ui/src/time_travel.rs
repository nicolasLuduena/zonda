use crate::i18n::{FluentArgs, I18nCatalog};

pub use crate::daemon::{TimeTravelSnapshot, TimeTravelSnapshotKind};

/// Maximum UTF-8 byte length accepted for a user-named Time Travel Snapshot label.
pub const MAX_CHECKPOINT_LABEL_BYTES: usize = 256;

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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TimeTravelState {
    open: bool,
    snapshots: Vec<TimeTravelSnapshot>,
    filter: SnapshotFilter,
    selected_snapshot_id: Option<String>,
    notice: Option<String>,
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
    }

    pub fn toggle(&mut self) -> bool {
        self.open = !self.open;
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

    pub fn snapshots(&self) -> &[TimeTravelSnapshot] {
        &self.snapshots
    }

    pub fn visible_snapshots(&self) -> Vec<&TimeTravelSnapshot> {
        self.snapshots
            .iter()
            .filter(|s| self.filter.matches(s.kind))
            .collect()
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
    }

    pub fn selected_snapshot_id(&self) -> Option<&str> {
        self.selected_snapshot_id.as_deref()
    }

    pub fn select_snapshot(&mut self, snapshot_id: impl Into<String>) {
        self.selected_snapshot_id = Some(snapshot_id.into());
    }

    pub fn set_notice(&mut self, notice: Option<String>) {
        self.notice = notice;
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn clear_for_project_switch(&mut self) {
        self.snapshots.clear();
        self.selected_snapshot_id = None;
        self.notice = None;
    }
}

/// Validates and trims a user-supplied named checkpoint label before sending it to the daemon.
pub fn validate_checkpoint_label(raw: &str) -> Result<String, &'static str> {
    if raw.chars().any(char::is_control) {
        return Err("checkpoint label cannot contain control characters");
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("checkpoint label cannot be empty");
    }
    if trimmed.len() > MAX_CHECKPOINT_LABEL_BYTES {
        return Err("checkpoint label exceeds 256 UTF-8 bytes");
    }
    Ok(trimmed.to_string())
}

/// Validates a snapshot identifier before sending a restore request to the daemon.
pub fn validate_snapshot_id(raw: &str) -> Result<&str, &'static str> {
    if raw.is_empty() || raw.len() > MAX_SNAPSHOT_ID_BYTES {
        return Err("snapshot_id must be non-empty and within length bounds");
    }
    if raw.contains("..") || raw.starts_with('.') {
        return Err("snapshot_id cannot contain path traversal segments");
    }
    if raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        Ok(raw)
    } else {
        Err("snapshot_id must contain only ASCII letters, digits, '-', '_', or '.'")
    }
}

/// Formats an RFC 3339 UTC timestamp (e.g. `"2026-12-15T14:30:45Z"`) into a clean display string.
pub fn format_snapshot_timestamp(raw_rfc3339: &str) -> String {
    let trimmed = raw_rfc3339.trim();
    if trimmed.is_empty() {
        return "--".to_string();
    }
    if let Some((date_part, rest)) = trimmed.split_once('T') {
        let time_core = rest
            .trim_end_matches('Z')
            .split(['.', '+', '-'])
            .next()
            .unwrap_or("");
        if is_ascii_date(date_part) && is_ascii_hms(time_core) {
            return format!("{date_part} {time_core} UTC");
        }
    }
    trimmed.to_string()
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
    rev_args.set("rev", snapshot.revision as i64);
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
        assert_eq!(format_snapshot_timestamp(""), "--");
        assert_eq!(format_snapshot_timestamp("raw-label"), "raw-label");
    }
}
