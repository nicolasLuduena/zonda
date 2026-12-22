//! Bundled faces and Project fonts available to the text engine.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use parley::fontique::Blob;
use skrifa::raw::FontRef;
use skrifa::raw::types::Tag;
use zonda_doc::{
    DocError, MediaKind, Project, SmartMedia, font_family_name, read_font_file,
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

/// The tables shaping and rasterizing need. Everything else is left out of a loaded font: hinting
/// programs, bitmaps, colour glyphs, SVG, and Apple's layout tables (`morx`, `kerx`, `trak`).
///
/// This does not make shaping safe: `GSUB` and `GPOS` can still describe unbounded work (#193).
const LOADED_TABLES: [&[u8; 4]; 23] = [
    b"BASE", b"CFF ", b"CFF2", b"GDEF", b"GPOS", b"GSUB", b"HVAR", b"MVAR", b"OS/2", b"STAT",
    b"avar", b"cmap", b"fvar", b"glyf", b"gvar", b"head", b"hhea", b"hmtx", b"kern", b"loca",
    b"maxp", b"name", b"post",
];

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
        Self::collect(project, |media| load_cached(project_dir, media))
    }

    /// Returns the fonts of `project` that this process already loaded, without touching the disk.
    ///
    /// For callers that measure text but do not know the Project folder. Fonts match by content
    /// hash, so another Project's font is never returned under the same family name.
    pub fn already_loaded(project: &Project) -> Self {
        Self::collect(project, |media| {
            lock_cache()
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
        for media in project
            .media
            .values()
            .filter(|media| media.kind == MediaKind::Font)
        {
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
        self.font.as_ref().map_or(0, |_| self.stamp.len)
    }
}

/// Least recently used entry first.
static FONT_CACHE: Mutex<Vec<CachedFont>> = Mutex::new(Vec::new());

fn lock_cache() -> MutexGuard<'static, Vec<CachedFont>> {
    // Entries are inserted whole, so a panic elsewhere cannot leave one half-written.
    FONT_CACHE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn load_cached(project_dir: &Path, media: &SmartMedia) -> Option<ProjectFont> {
    let located = resolve_smart_media_path(project_dir, media)
        .ok()
        .and_then(|path| FileStamp::read(&path).map(|stamp| (path, stamp)));
    let Some((path, stamp)) = located else {
        // Keeps `already_loaded` from measuring with a font that rendering can no longer use.
        if let Ok(root) = std::fs::canonicalize(project_dir) {
            let path = root.join(&media.asset_path);
            lock_cache().retain(|entry| entry.path != path);
        }
        return None;
    };

    {
        let mut cache = lock_cache();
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
    let mut cache = lock_cache();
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

/// Rebuilds a validated font with only its [`LOADED_TABLES`].
fn loaded_tables(bytes: &[u8]) -> Result<Vec<u8>, DocError> {
    const HEADER_LEN: usize = 12;
    const RECORD_LEN: usize = 16;

    let font = FontRef::new(bytes).map_err(|_| DocError::InvalidFont {
        reason: "table directory is malformed",
    })?;
    let mut tables: Vec<(&[u8; 4], &[u8])> = LOADED_TABLES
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
