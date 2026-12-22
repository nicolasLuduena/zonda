//! Bundled faces and Project fonts available to the text engine.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use parley::fontique::Blob;
use skrifa::raw::FontRef;
use skrifa::raw::types::Tag;
use zonda_doc::{
    DocError, LOADED_FONT_TABLES, MediaKind, Project, SmartMedia, font_family_name, read_font_file,
    resolve_smart_media_path, sha256_bytes,
};

/// Bundled faces. Each family's licence sits next to the files in `fonts/`.
pub(crate) const BUNDLED_SANS: [&[u8]; 2] = [
    include_bytes!("../fonts/LiberationSans-Regular.ttf"),
    include_bytes!("../fonts/LiberationSans-Bold.ttf"),
];
pub(crate) const BUNDLED_SERIF: [&[u8]; 2] = [
    include_bytes!("../fonts/LiberationSerif-Regular.ttf"),
    include_bytes!("../fonts/LiberationSerif-Bold.ttf"),
];
pub(crate) const BUNDLED_MONO: [&[u8]; 2] = [
    include_bytes!("../fonts/LiberationMono-Regular.ttf"),
    include_bytes!("../fonts/LiberationMono-Bold.ttf"),
];

/// Maximum number of font files loaded for one Project. Unusable files count too.
pub const MAX_PROJECT_FONTS: usize = 64;

/// Maximum combined size of the font files loaded for one Project.
const MAX_PROJECT_FONT_BYTES: u64 = 128 * 1024 * 1024;

/// Bounds of the process-wide cache of validated font files.
const MAX_CACHED_FONTS: usize = 256;
const MAX_CACHED_FONT_BYTES: u64 = 256 * 1024 * 1024;

/// Projects whose usable fonts are remembered for [`ProjectFonts::already_loaded`].
const MAX_REMEMBERED_PROJECTS: usize = 32;

/// A validated font file. Cloning shares the bytes.
#[derive(Clone)]
pub(crate) struct ProjectFont {
    pub(crate) family_name: String,
    pub(crate) data: Blob<u8>,
    pub(crate) sha256: String,
}

/// The fonts a Project can use by family name, in addition to the bundled faces.
///
/// Cloning is cheap, and two values are equal when they hold the same font files, so callers can
/// keep one next to a renderer and only rebuild when it changes.
#[derive(Clone, Default)]
pub struct ProjectFonts {
    fonts: Arc<[ProjectFont]>,
}

impl ProjectFonts {
    /// Loads every usable [`MediaKind::Font`] asset of `project` from disk.
    ///
    /// A font that is missing, altered since import, malformed, or over the Project limits is left
    /// out: text that names it renders in the fallback face and measures with a
    /// [`FontFallback`](zonda_doc::FontFallback).
    pub fn load(project_dir: &Path, project: &Project) -> Self {
        let fonts = Self::collect(project, |media| load_cached(project_dir, media));
        remember_loaded(project, &fonts);
        fonts
    }

    /// Returns what the last [`load`](Self::load) of `project` found, without touching the disk.
    ///
    /// For callers that measure text but do not know the Project folder. Projects are told apart by
    /// their font records, so another Project's copy of a font never stands in for one that is
    /// missing here. Copies of one Project have the same records, and get the fonts of the copy
    /// loaded last.
    pub fn already_loaded(project: &Project) -> Self {
        let usable = lock(&LOADED_PROJECTS)
            .iter()
            .find(|loaded| loaded.records.iter().eq(font_records(project)))
            .map(|loaded| loaded.usable.clone())
            .unwrap_or_default();
        Self::collect(project, |media| {
            if !usable.contains(&media.sha256) {
                return None;
            }
            lock(&FONT_CACHE)
                .iter()
                .find(|entry| entry.sha256 == media.sha256 && entry.font.is_some())
                .and_then(|entry| entry.font.clone())
        })
    }

    /// Content hashes of the loaded fonts, in registration order.
    pub fn content_hashes(&self) -> impl Iterator<Item = &str> {
        self.fonts.iter().map(|font| font.sha256.as_str())
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &ProjectFont> {
        self.fonts.iter()
    }

    fn collect(
        project: &Project,
        mut load: impl FnMut(&SmartMedia) -> Option<ProjectFont>,
    ) -> Self {
        let mut fonts: Vec<ProjectFont> = Vec::new();
        // Charged before each load, so records for files that turn out unusable are bounded too.
        let mut attempts = 0;
        let mut remaining_bytes = MAX_PROJECT_FONT_BYTES;
        // `Project.media` iterates by id, so the fonts kept at the limits are always the same.
        for media in font_records(project) {
            if attempts >= MAX_PROJECT_FONTS {
                break;
            }
            if media.size_bytes > remaining_bytes
                || fonts.iter().any(|font| font.sha256 == media.sha256)
            {
                continue;
            }
            attempts += 1;
            remaining_bytes = remaining_bytes.saturating_sub(media.size_bytes);
            fonts.extend(load(media));
        }
        Self {
            fonts: fonts.into(),
        }
    }
}

impl PartialEq for ProjectFonts {
    fn eq(&self, other: &Self) -> bool {
        self.content_hashes().eq(other.content_hashes())
    }
}

impl Eq for ProjectFonts {}

impl std::fmt::Debug for ProjectFonts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.fonts.iter().map(|font| &font.family_name))
            .finish()
    }
}

fn font_records(project: &Project) -> impl Iterator<Item = &SmartMedia> {
    project
        .media
        .values()
        .filter(|media| media.kind == MediaKind::Font)
}

/// The outcome of loading the fonts of one Project.
struct LoadedProject {
    records: Vec<SmartMedia>,
    /// Content hashes of the fonts that could be loaded.
    usable: Vec<String>,
}

/// Most recently loaded last.
static LOADED_PROJECTS: Mutex<Vec<LoadedProject>> = Mutex::new(Vec::new());

fn remember_loaded(project: &Project, fonts: &ProjectFonts) {
    if font_records(project).next().is_none() {
        return;
    }
    let mut projects = lock(&LOADED_PROJECTS);
    let known = projects
        .iter()
        .position(|loaded| loaded.records.iter().eq(font_records(project)));
    let mut loaded = match known {
        Some(index) => projects.remove(index),
        None => LoadedProject {
            records: font_records(project).cloned().collect(),
            usable: Vec::new(),
        },
    };
    if !fonts.content_hashes().eq(&loaded.usable) {
        loaded.usable = fonts.content_hashes().map(str::to_string).collect();
    }
    projects.push(loaded);
    let excess = projects.len().saturating_sub(MAX_REMEMBERED_PROJECTS);
    projects.drain(..excess);
}

/// Identifies one state of a file on disk, so an edited or replaced font is read again.
#[derive(Clone, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    /// `(device, inode, ctime seconds, ctime nanoseconds)`: unlike the modification time, a program
    /// cannot set the change time back after swapping the bytes.
    #[cfg(unix)]
    change: (u64, u64, i64, i64),
}

impl FileStamp {
    fn read(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            change: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
        })
    }
}

/// Outcome of reading one font file. `font` is `None` when the file is unusable, so a broken asset
/// is not read and hashed again for every frame.
struct CachedFont {
    path: PathBuf,
    stamp: FileStamp,
    /// The import record the file was checked against.
    sha256: String,
    size_bytes: u64,
    font: Option<ProjectFont>,
}

impl CachedFont {
    fn cached_bytes(&self) -> u64 {
        self.font
            .as_ref()
            .map_or(0, |font| font.data.data().len() as u64)
    }
}

/// Least recently used entry first.
static FONT_CACHE: Mutex<Vec<CachedFont>> = Mutex::new(Vec::new());

fn lock<T>(list: &Mutex<Vec<T>>) -> MutexGuard<'_, Vec<T>> {
    // Entries are inserted whole, so a panic elsewhere cannot leave one half-written.
    list.lock().unwrap_or_else(PoisonError::into_inner)
}

fn load_cached(project_dir: &Path, media: &SmartMedia) -> Option<ProjectFont> {
    let path = resolve_smart_media_path(project_dir, media).ok()?;
    let stamp = FileStamp::read(&path)?;

    {
        let mut cache = lock(&FONT_CACHE);
        if let Some(index) = cache.iter().position(|entry| {
            entry.path == path
                && entry.sha256 == media.sha256
                && entry.size_bytes == media.size_bytes
        }) {
            let entry = cache.remove(index);
            if entry.stamp == stamp {
                let font = entry.font.clone();
                cache.push(entry);
                return font;
            }
        }
    }

    // Read without holding the lock: a 25 MiB font must not stall other Projects.
    let font = match read_verified(&path, media) {
        Ok(font) => Some(font),
        // A failed read may work next time. Any other failure stays until the file or its record
        // changes.
        Err(DocError::Io { .. }) => return None,
        Err(_) => None,
    };
    let mut cache = lock(&FONT_CACHE);
    // The same file content keeps one `Blob`, and so one entry in the shaping and raster caches.
    let font = font.map(|font| {
        cache
            .iter()
            .filter_map(|entry| entry.font.as_ref())
            .find(|known| known.sha256 == font.sha256)
            .cloned()
            .unwrap_or(font)
    });
    cache.push(CachedFont {
        path,
        stamp,
        sha256: media.sha256.clone(),
        size_bytes: media.size_bytes,
        font: font.clone(),
    });
    evict_oldest(&mut cache);
    font
}

fn evict_oldest(cache: &mut Vec<CachedFont>) {
    let mut total: u64 = cache.iter().map(CachedFont::cached_bytes).sum();
    let mut evicted = 0;
    for entry in cache.iter() {
        if cache.len().saturating_sub(evicted) <= MAX_CACHED_FONTS && total <= MAX_CACHED_FONT_BYTES
        {
            break;
        }
        total = total.saturating_sub(entry.cached_bytes());
        evicted = evicted.saturating_add(1);
    }
    cache.drain(..evicted);
}

/// Reads a font file and checks it is still the file that was imported.
fn read_verified(path: &Path, media: &SmartMedia) -> Result<ProjectFont, DocError> {
    let bytes = read_font_file(path, Some(media.size_bytes))?;
    if sha256_bytes(&bytes) != media.sha256 {
        return Err(DocError::InvalidFont {
            reason: "font file differs from its Smart Media record",
        });
    }
    Ok(ProjectFont {
        family_name: font_family_name(&bytes)?,
        data: Blob::new(Arc::new(loaded_tables(&bytes)?)),
        sha256: media.sha256.clone(),
    })
}

/// Rebuilds a validated font with only its [`LOADED_FONT_TABLES`].
///
/// [`font_family_name`] has checked that they add up to at most the size of the file.
fn loaded_tables(bytes: &[u8]) -> Result<Vec<u8>, DocError> {
    const HEADER_LEN: usize = 12;
    const RECORD_LEN: usize = 16;

    let font = FontRef::new(bytes).map_err(|_| DocError::InvalidFont {
        reason: "table directory is malformed",
    })?;
    let mut tables: Vec<(&[u8; 4], &[u8])> = LOADED_FONT_TABLES
        .into_iter()
        .filter_map(|tag| Some((tag, font.table_data(Tag::new(tag))?.as_bytes())))
        .collect();
    // Parley replaces HarfRust with its own table for plain ASCII text, after a check of the
    // font's layout tables whose time has no limit. It leaves fonts with a `mort` table alone, and
    // nothing reads that table. Shaping the text has no limit either (#193).
    tables.push((b"mort", &[]));
    tables.sort_unstable_by_key(|(tag, _)| **tag);

    let mut font = Vec::with_capacity(bytes.len());
    font.extend(bytes.iter().take(4));
    font.extend((tables.len() as u16).to_be_bytes());
    font.resize(HEADER_LEN, 0);
    let mut offset = HEADER_LEN + RECORD_LEN * tables.len();
    for (tag, table) in &tables {
        font.extend_from_slice(*tag);
        for value in [0, offset, table.len()] {
            font.extend((value as u32).to_be_bytes());
        }
        offset += table.len().next_multiple_of(4);
    }
    for (_, table) in &tables {
        font.extend_from_slice(table);
        font.resize(font.len().next_multiple_of(4), 0);
    }
    Ok(font)
}

#[cfg(test)]
mod tests {
    use zonda_doc::init_project_in_dir;

    use super::*;

    #[test]
    fn a_loaded_font_keeps_only_the_tables_that_drawing_text_needs() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let (dir, _) = init_project_in_dir(&tmp.path().join("p"), "Fonts", "2026-12-22T10:00:00Z")
            .expect("init project");
        let [file, _] = BUNDLED_SANS;
        std::fs::create_dir_all(dir.join("assets")).expect("assets dir");
        std::fs::write(dir.join("assets/sans.ttf"), file).expect("write font");
        let media = SmartMedia {
            id: "sans".to_string(),
            kind: MediaKind::Font,
            storage: zonda_doc::MediaStorage::CopiedAsset,
            asset_path: "assets/sans.ttf".to_string(),
            sha256: sha256_bytes(file),
            size_bytes: file.len() as u64,
            width: 0,
            height: 0,
            duration: None,
        };
        let loaded = load_cached(&dir, &media).expect("load font");

        let file = FontRef::new(file).expect("font file");
        let font = FontRef::new(loaded.data.data()).expect("loaded font");
        let tags = |font: &FontRef<'_>| -> Vec<Tag> {
            font.table_directory()
                .table_records()
                .iter()
                .map(|record| record.tag())
                .collect()
        };
        assert!(
            tags(&file).contains(&Tag::new(b"fpgm")),
            "the file has hinting"
        );
        // The empty table that keeps Parley from checking the layout tables.
        let marker = Tag::new(b"mort");
        assert!(font.table_data(marker).is_some_and(|data| data.is_empty()));
        for tag in tags(&font).into_iter().filter(|tag| *tag != marker) {
            assert!(LOADED_FONT_TABLES.contains(&&tag.to_be_bytes()), "{tag}");
        }
        for tag in LOADED_FONT_TABLES.map(Tag::new) {
            let bytes =
                |font: &FontRef<'_>| font.table_data(tag).map(|data| data.as_bytes().to_vec());
            assert!(bytes(&font) == bytes(&file), "{tag}");
        }
    }
}
