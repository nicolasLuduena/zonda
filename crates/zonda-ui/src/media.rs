use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use thiserror::Error;
use zonda_doc::{FontUsage, MediaKind, MediaStorage, MissingMedia, MissingMediaReason, Project};

/// Localized storage badge classification for a [`zonda_doc::SmartMedia`] asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaStorageBadge {
    Copied,
    Reflinked,
    Linked,
}

impl MediaStorageBadge {
    /// Maps a [`MediaStorage`] mode into its corresponding sidebar badge.
    pub const fn from_storage(storage: MediaStorage) -> Self {
        match storage {
            MediaStorage::CopiedAsset => Self::Copied,
            MediaStorage::ReflinkedAsset => Self::Reflinked,
            MediaStorage::PathReference => Self::Linked,
        }
    }

    /// Returns the Fluent `.ftl` key for this storage badge's localized label.
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Copied => "media-storage-copied",
            Self::Reflinked => "media-storage-reflinked",
            Self::Linked => "media-storage-linked",
        }
    }
}

/// Returns the Fluent `.ftl` key for a [`MediaKind`] label (`Image` / `Video` / `Audio` / `Font`).
pub const fn media_kind_label_key(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Image => "media-kind-image",
        MediaKind::Video => "media-kind-video",
        MediaKind::Audio => "media-kind-audio",
        MediaKind::Font => "media-kind-font",
    }
}

/// Returns the Fluent `.ftl` key describing a [`MissingMediaReason`].
pub const fn missing_media_reason_key(reason: MissingMediaReason) -> &'static str {
    match reason {
        MissingMediaReason::NotFound => "media-missing-reason-not-found",
        MissingMediaReason::UnsafePath => "media-missing-reason-unsafe-path",
        MissingMediaReason::NotAFile => "media-missing-reason-not-a-file",
        MissingMediaReason::Unreadable => "media-missing-reason-unreadable",
    }
}

/// Returns the Fluent `.ftl` keys of the badge and tooltip for an imported font that text does not
/// use first, if it does not.
pub(crate) const fn font_problem_keys(usage: FontUsage) -> Option<(&'static str, &'static str)> {
    match usage {
        FontUsage::Used => None,
        FontUsage::Shadowed => {
            Some(("media-font-shadowed-badge", "media-font-shadowed-tooltip"))
        }
        FontUsage::NotLoaded => {
            Some(("media-font-not-loaded-badge", "media-font-not-loaded-tooltip"))
        }
    }
}

/// Read-only view model for a single Project Smart Media entry in the Left Sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmartMediaListItem {
    pub id: String,
    pub display_name: String,
    pub kind: MediaKind,
    pub storage: MediaStorage,
    pub storage_badge: MediaStorageBadge,
    pub asset_path: String,
    pub size_bytes: u64,
    pub width: u32,
    pub height: u32,
    pub missing_reason: Option<MissingMediaReason>,
}

/// Projects all Smart Media records in `project` into deterministic `BTreeMap`-ordered
/// [`SmartMediaListItem`] entries joined with any active [`MissingMedia`] diagnostics.
pub fn list_project_smart_media(
    project: &Project,
    missing_media: &[MissingMedia],
) -> Vec<SmartMediaListItem> {
    let missing_by_id: HashMap<&str, MissingMediaReason> = missing_media
        .iter()
        .map(|m| (m.media_id.as_str(), m.reason))
        .collect();

    let mut items = Vec::with_capacity(project.media.len());
    for (id, media) in &project.media {
        let display_name = Path::new(&media.asset_path)
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .unwrap_or(id.as_str())
            .to_string();
        items.push(SmartMediaListItem {
            id: id.clone(),
            display_name,
            kind: media.kind,
            storage: media.storage,
            storage_badge: MediaStorageBadge::from_storage(media.storage),
            asset_path: media.asset_path.clone(),
            size_bytes: media.size_bytes,
            width: media.width,
            height: media.height,
            missing_reason: missing_by_id.get(id.as_str()).copied(),
        });
    }
    items
}

/// Counts external path-referenced (`MediaStorage::PathReference`) Smart Media records in `project`.
pub fn count_linked_media(project: &Project) -> usize {
    project
        .media
        .values()
        .filter(|m| m.storage == MediaStorage::PathReference)
        .count()
}

/// Formats a byte size into a concise human-readable unit string (`B`, `KB`, `MB`, `GB`).
pub fn format_media_size(size_bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * 1024 * 1024;
    if size_bytes < KIB {
        format!("{size_bytes} B")
    } else if size_bytes < MIB {
        let kb = size_bytes as f64 / KIB as f64;
        format!("{kb:.1} KB")
    } else if size_bytes < GIB {
        let mb = size_bytes as f64 / MIB as f64;
        format!("{mb:.1} MB")
    } else {
        let gb = size_bytes as f64 / GIB as f64;
        format!("{gb:.1} GB")
    }
}

/// Formats a Smart Media asset path for sidebar display.
///
/// Project-relative `assets/...` paths render verbatim. External `PathReference` paths strip
/// ephemeral machine/temp directory prefixes in headless mode so snapshot goldens remain
/// pixel-deterministic across runs.
pub fn display_media_path(raw: &str, storage: MediaStorage, headless: bool) -> String {
    match storage {
        MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset => raw.to_string(),
        MediaStorage::PathReference => {
            if headless {
                let file_name = Path::new(raw)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|n| !n.is_empty())
                    .unwrap_or(raw);
                format!("…/{file_name}")
            } else {
                raw.to_string()
            }
        }
    }
}

/// Sanitizes a media identifier segment for stable UI element keys.
fn sanitize_media_key_segment(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect()
}

/// Returns the stable UI element key for a Smart Media list row.
pub fn media_item_element_key(media_id: &str) -> String {
    format!("media-item-{}", sanitize_media_key_segment(media_id))
}

/// Returns the stable UI element key for a Smart Media row's storage badge.
pub fn media_storage_badge_key(media_id: &str) -> String {
    format!("media-storage-badge-{}", sanitize_media_key_segment(media_id))
}

/// Returns the stable UI element key for a Smart Media row's missing indicator badge.
pub fn media_missing_badge_key(media_id: &str) -> String {
    format!("media-missing-badge-{}", sanitize_media_key_segment(media_id))
}

/// Deduplicated, sanitized UI element keys allocated for a single Smart Media row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MediaRowKeys {
    pub(crate) item: String,
    pub(crate) row_top: String,
    pub(crate) row_meta: String,
    pub(crate) name: String,
    pub(crate) storage_badge: String,
    pub(crate) missing_badge: String,
    pub(crate) font_badge: String,
    pub(crate) path: String,
}

/// Allocates deterministic, collision-free UI element keys across all rendered Smart Media items.
///
/// Distinct `SmartMedia.id` values that sanitize to the same base segment (for example `"cam-1"`
/// and `"cam:1"`) receive a unique `-{n}` suffix applied consistently across the card, badges,
/// and inner rows.
pub(crate) fn allocate_media_row_keys(items: &[SmartMediaListItem]) -> Vec<MediaRowKeys> {
    let mut used = HashSet::with_capacity(items.len());
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let base = sanitize_media_key_segment(&item.id);
        let seg = if used.insert(base.clone()) {
            base
        } else {
            let mut suffix: u32 = 2;
            loop {
                let candidate = format!("{base}-{suffix}");
                if used.insert(candidate.clone()) {
                    break candidate;
                }
                suffix = suffix.saturating_add(1);
            }
        };
        out.push(MediaRowKeys {
            item: format!("media-item-{seg}"),
            row_top: format!("media-row-top-{seg}"),
            row_meta: format!("media-row-meta-{seg}"),
            name: format!("media-name-{seg}"),
            storage_badge: format!("media-storage-badge-{seg}"),
            missing_badge: format!("media-missing-badge-{seg}"),
            font_badge: format!("media-font-badge-{seg}"),
            path: format!("media-path-{seg}"),
        });
    }
    out
}

/// Client-side validation error for Smart Media import and relink path inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum MediaInputError {
    #[error("media path cannot be empty")]
    EmptyPath,
    #[error("media path cannot contain NUL bytes")]
    ContainsNul,
    #[error("media path must be an absolute path")]
    NotAbsolute,
    #[error("media path cannot contain parent traversal segments")]
    PathTraversal,
}

impl MediaInputError {
    /// Returns the Fluent `.ftl` key for this validation error.
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::EmptyPath => "media-err-empty-path",
            Self::ContainsNul => "media-err-nul-byte",
            Self::NotAbsolute => "media-err-not-absolute",
            Self::PathTraversal => "media-err-path-traversal",
        }
    }
}

/// Validates a user-entered absolute path for Smart Media Import or Relink without panicking.
pub fn validate_media_input_path(raw: &str) -> Result<PathBuf, MediaInputError> {
    if raw.contains('\0') {
        return Err(MediaInputError::ContainsNul);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(MediaInputError::EmptyPath);
    }
    let path = Path::new(trimmed);
    if !path.is_absolute() {
        return Err(MediaInputError::NotAbsolute);
    }
    for comp in path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(MediaInputError::PathTraversal);
        }
    }
    Ok(path.to_path_buf())
}

/// Pure transient state for the Left Sidebar Smart Media panel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SmartMediaPanelState {
    notice: Option<String>,
    error: Option<String>,
    busy: bool,
}

impl SmartMediaPanelState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn set_notice(&mut self, notice: Option<String>) {
        self.notice = notice;
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn set_error(&mut self, error: Option<String>) {
        self.error = error;
    }

    pub fn busy(&self) -> bool {
        self.busy
    }

    pub fn set_busy(&mut self, busy: bool) {
        self.busy = busy;
    }

    pub fn reset(&mut self) {
        self.notice = None;
        self.error = None;
        self.busy = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_media_size_covers_bytes_kb_mb_and_gb() {
        assert_eq!(format_media_size(0), "0 B");
        assert_eq!(format_media_size(1023), "1023 B");
        assert_eq!(format_media_size(1024), "1.0 KB");
        assert_eq!(format_media_size(1024 * 1024), "1.0 MB");
        assert_eq!(format_media_size(2 * 1024 * 1024 * 1024), "2.0 GB");
    }

    #[test]
    fn validate_media_input_path_rejects_traversal_nul_relative_and_empty() {
        assert_eq!(validate_media_input_path(""), Err(MediaInputError::EmptyPath));
        assert_eq!(
            validate_media_input_path("/a/b\0/c"),
            Err(MediaInputError::ContainsNul)
        );
        assert_eq!(
            validate_media_input_path("assets/img.png"),
            Err(MediaInputError::NotAbsolute)
        );
        assert_eq!(
            validate_media_input_path("/var/../etc/passwd"),
            Err(MediaInputError::PathTraversal)
        );
        assert_eq!(
            validate_media_input_path("/var/studio/clip.mp4"),
            Ok(PathBuf::from("/var/studio/clip.mp4"))
        );
    }

    #[test]
    fn allocate_media_row_keys_deduplicates_colliding_sanitized_ids() {
        let make_item = |id: &str| SmartMediaListItem {
            id: id.to_string(),
            display_name: format!("{id}.mp4"),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            storage_badge: MediaStorageBadge::Linked,
            asset_path: format!("/tmp/{id}.mp4"),
            size_bytes: 1024,
            width: 128,
            height: 96,
            missing_reason: Some(MissingMediaReason::NotFound),
        };

        let items = vec![
            make_item("cam-1"),
            make_item("cam:1"),
            make_item("cam/1"),
        ];
        let keys = allocate_media_row_keys(&items);
        assert_eq!(keys.len(), 3);

        assert_eq!(keys[0].item, "media-item-cam-1");
        assert_eq!(keys[0].storage_badge, "media-storage-badge-cam-1");
        assert_eq!(keys[0].missing_badge, "media-missing-badge-cam-1");
        assert_eq!(keys[0].row_top, "media-row-top-cam-1");
        assert_eq!(keys[0].row_meta, "media-row-meta-cam-1");
        assert_eq!(keys[0].name, "media-name-cam-1");
        assert_eq!(keys[0].path, "media-path-cam-1");

        assert_eq!(keys[1].item, "media-item-cam-1-2");
        assert_eq!(keys[1].storage_badge, "media-storage-badge-cam-1-2");
        assert_eq!(keys[1].missing_badge, "media-missing-badge-cam-1-2");
        assert_eq!(keys[1].row_top, "media-row-top-cam-1-2");
        assert_eq!(keys[1].row_meta, "media-row-meta-cam-1-2");
        assert_eq!(keys[1].name, "media-name-cam-1-2");
        assert_eq!(keys[1].path, "media-path-cam-1-2");

        assert_eq!(keys[2].item, "media-item-cam-1-3");
        assert_eq!(keys[2].storage_badge, "media-storage-badge-cam-1-3");
        assert_eq!(keys[2].missing_badge, "media-missing-badge-cam-1-3");

        let all_keys: HashSet<&str> = keys
            .iter()
            .flat_map(|k| {
                [
                    k.item.as_str(),
                    k.row_top.as_str(),
                    k.row_meta.as_str(),
                    k.name.as_str(),
                    k.storage_badge.as_str(),
                    k.missing_badge.as_str(),
                    k.path.as_str(),
                ]
            })
            .collect();
        assert_eq!(all_keys.len(), 21);
    }
}
