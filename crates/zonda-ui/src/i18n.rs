use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use fluent_bundle::FluentResource;
use fluent_bundle::concurrent::FluentBundle;
use thiserror::Error;
use unic_langid::LanguageIdentifier;
use zonda_doc::{
    DocError, ParseLimits, read_bounded_file, validate_no_traversal,
    verify_existing_child_within_root,
};

pub use fluent_bundle::FluentArgs;

/// Default fallback BCP-47 locale tag required in every catalog.
pub const DEFAULT_LOCALE: &str = "en";

const MAX_FTL_FILE_BYTES: usize = 512 * 1024;
const MAX_FTL_FILES_PER_LOCALE: usize = 64;

const BUNDLED_EN_FTL: &str = include_str!("../locales/en/shell.ftl");
const BUNDLED_ES_FTL: &str = include_str!("../locales/es/shell.ftl");

#[derive(Debug, Error)]
pub enum I18nError {
    #[error("invalid BCP-47 locale tag `{tag}`: {reason}")]
    InvalidLocale { tag: String, reason: String },

    #[error("failed to parse Fluent catalog for `{locale}`: {details}")]
    ParseFtl { locale: String, details: String },

    #[error("duplicate or conflicting Fluent message in `{locale}`: {details}")]
    BundleCollision { locale: String, details: String },

    #[error("missing required fallback locale `{DEFAULT_LOCALE}`")]
    MissingDefaultLocale,

    #[error("locale catalog `{path}` exceeds limit of {max} .ftl files")]
    TooManyFiles { path: PathBuf, max: usize },

    #[error("document/path validation error: {0}")]
    Doc(#[from] DocError),

    #[error("I/O error at `{path}`: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid UTF-8 in Fluent catalog `{path}`: {source}")]
    InvalidUtf8 {
        path: PathBuf,
        #[source]
        source: std::str::Utf8Error,
    },
}

struct CatalogBundle {
    bundle: FluentBundle<FluentResource>,
}

/// Generic BCP-47 Fluent (`.ftl`) localization catalog supporting arbitrary language identifiers
/// with regional/script fallback and guaranteed fallback to `en` (`DEFAULT_LOCALE`).
pub struct I18nCatalog {
    bundles: BTreeMap<String, CatalogBundle>,
    requested_locale: LanguageIdentifier,
    resolved_locale: String,
    fallback_locale: String,
}

impl std::fmt::Debug for I18nCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("I18nCatalog")
            .field("requested_locale", &self.requested_locale.to_string())
            .field("resolved_locale", &self.resolved_locale)
            .field("available_locales", &self.available_locales())
            .finish()
    }
}

impl I18nCatalog {
    /// Loads the starter bundled `.ftl` catalogs (`en`, `es`) via the generic BCP-47 loader.
    pub fn bundled() -> Result<Self, I18nError> {
        Self::from_sources([("en", BUNDLED_EN_FTL), ("es", BUNDLED_ES_FTL)])
    }

    /// Builds a generic catalog from arbitrary `(bcp47_tag, ftl_source)` entries.
    ///
    /// Multiple `.ftl` sources sharing the same canonical BCP-47 tag are merged into that locale's
    /// Fluent bundle. The fallback `en` catalog must be present.
    pub fn from_sources<'a>(
        sources: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Self, I18nError> {
        let mut grouped: BTreeMap<String, (LanguageIdentifier, Vec<String>)> = BTreeMap::new();
        for (raw_tag, ftl_text) in sources {
            let langid = parse_bcp47(raw_tag)?;
            let canonical = langid.to_string();
            grouped
                .entry(canonical)
                .or_insert_with(|| (langid, Vec::new()))
                .1
                .push(ftl_text.to_string());
        }

        let mut bundles = BTreeMap::new();
        for (canonical, (langid, texts)) in grouped {
            let mut bundle = FluentBundle::new_concurrent(vec![langid]);
            // Keep UI labels free of invisible Unicode bidi isolate characters (U+2068/U+2069).
            bundle.set_use_isolating(false);
            for src in texts {
                let resource = FluentResource::try_new(src).map_err(|(_, errs)| {
                    let details = errs
                        .iter()
                        .map(|e| format!("{e:?}"))
                        .collect::<Vec<_>>()
                        .join("; ");
                    I18nError::ParseFtl {
                        locale: canonical.clone(),
                        details,
                    }
                })?;
                bundle.add_resource(resource).map_err(|errs| {
                    let details = errs
                        .iter()
                        .map(|e| format!("{e:?}"))
                        .collect::<Vec<_>>()
                        .join("; ");
                    I18nError::BundleCollision {
                        locale: canonical.clone(),
                        details,
                    }
                })?;
            }
            bundles.insert(canonical, CatalogBundle { bundle });
        }

        if !bundles.contains_key(DEFAULT_LOCALE) {
            return Err(I18nError::MissingDefaultLocale);
        }

        let default_id = parse_bcp47(DEFAULT_LOCALE)?;
        Ok(Self {
            bundles,
            requested_locale: default_id,
            resolved_locale: DEFAULT_LOCALE.to_string(),
            fallback_locale: DEFAULT_LOCALE.to_string(),
        })
    }

    /// Loads `<locales_dir>/<bcp47_tag>/*.ftl` dynamically with path-traversal, symlink, and
    /// bounded file-size guards.
    pub fn load_from_dir(locales_dir: &Path) -> Result<Self, I18nError> {
        validate_no_traversal(locales_dir)?;
        let canonical_root = fs::canonicalize(locales_dir).map_err(|source| I18nError::Io {
            path: locales_dir.to_path_buf(),
            source,
        })?;
        if !canonical_root.is_dir() {
            return Err(I18nError::Doc(DocError::NotADirectory {
                path: canonical_root,
            }));
        }

        let limits = ParseLimits {
            max_bytes: MAX_FTL_FILE_BYTES,
            max_depth: 1,
        };
        let mut loaded: Vec<(String, String)> = Vec::new();

        let entries = fs::read_dir(&canonical_root).map_err(|source| I18nError::Io {
            path: canonical_root.clone(),
            source,
        })?;

        for entry_res in entries {
            let entry = entry_res.map_err(|source| I18nError::Io {
                path: canonical_root.clone(),
                source,
            })?;
            let dir_name = entry.file_name();
            let Some(tag_str) = dir_name.to_str() else {
                continue;
            };
            let Some(locale_dir) = verify_existing_child_within_root(&canonical_root, tag_str)?
            else {
                continue;
            };
            if !locale_dir.is_dir() {
                continue;
            }
            let langid = parse_bcp47(tag_str)?;
            let canonical_tag = langid.to_string();

            let mut ftl_names = Vec::new();
            let files = fs::read_dir(&locale_dir).map_err(|source| I18nError::Io {
                path: locale_dir.clone(),
                source,
            })?;
            for file_res in files {
                let file_entry = file_res.map_err(|source| I18nError::Io {
                    path: locale_dir.clone(),
                    source,
                })?;
                let file_name = file_entry.file_name();
                let Some(name_str) = file_name.to_str() else {
                    continue;
                };
                if Path::new(name_str)
                    .extension()
                    .and_then(|e| e.to_str())
                    == Some("ftl")
                {
                    ftl_names.push(name_str.to_string());
                }
            }
            ftl_names.sort();
            if ftl_names.len() > MAX_FTL_FILES_PER_LOCALE {
                return Err(I18nError::TooManyFiles {
                    path: locale_dir,
                    max: MAX_FTL_FILES_PER_LOCALE,
                });
            }

            for name_str in ftl_names {
                let Some(ftl_path) = verify_existing_child_within_root(&locale_dir, &name_str)?
                else {
                    continue;
                };
                if !ftl_path.is_file() {
                    continue;
                }
                let bytes = read_bounded_file(&ftl_path, limits)?;
                let text = std::str::from_utf8(&bytes)
                    .map_err(|source| I18nError::InvalidUtf8 {
                        path: ftl_path.clone(),
                        source,
                    })?
                    .to_string();
                loaded.push((canonical_tag.clone(), text));
            }
        }

        Self::from_sources(loaded.iter().map(|(k, v)| (k.as_str(), v.as_str())))
    }

    /// Returns all loaded canonical BCP-47 locale tags in deterministic sorted order.
    pub fn available_locales(&self) -> Vec<String> {
        self.bundles.keys().cloned().collect()
    }

    /// Returns the active requested BCP-47 `LanguageIdentifier`.
    pub fn active_locale(&self) -> &LanguageIdentifier {
        &self.requested_locale
    }

    /// Returns the active requested BCP-47 tag string (e.g., `"es-AR"`, `"en"`, `"ja-JP"`).
    pub fn active_locale_tag(&self) -> String {
        self.requested_locale.to_string()
    }

    /// Returns the effective loaded catalog tag that the active locale resolves to (e.g., `"es"` for `"es-AR"`, `"en"` for `"ja-JP"`).
    pub fn resolved_locale(&self) -> &str {
        &self.resolved_locale
    }

    /// Switches the active locale to any valid BCP-47 tag and returns the resolved catalog tag.
    pub fn set_locale(&mut self, tag: &str) -> Result<String, I18nError> {
        let langid = parse_bcp47(tag)?;
        let resolved = self.resolve_best_tag(&langid);
        self.requested_locale = langid;
        self.resolved_locale = resolved.clone();
        Ok(resolved)
    }

    /// Cycles to the next available loaded locale tag dynamically without hardcoded language enums.
    pub fn cycle_next_locale(&mut self) -> String {
        let locales = self.available_locales();
        if locales.is_empty() {
            return self.resolved_locale.clone();
        }
        let next_idx = locales
            .iter()
            .position(|tag| tag == &self.resolved_locale)
            .map(|idx| (idx + 1) % locales.len())
            .unwrap_or(0);
        if let Some(next_tag) = locales.get(next_idx)
            && let Ok(resolved) = self.set_locale(next_tag)
        {
            return resolved;
        }
        self.resolved_locale.clone()
    }

    /// Looks up a message key in the active locale with fallback to `en` and then the key itself.
    pub fn lookup(&self, key: &str) -> String {
        self.format_in_chain(&self.fallback_chain(&self.requested_locale), key, None)
    }

    /// Looks up a parameterized message key in the active locale with fallback to `en` and then the key itself.
    pub fn lookup_args(&self, key: &str, args: &FluentArgs<'_>) -> String {
        self.format_in_chain(&self.fallback_chain(&self.requested_locale), key, Some(args))
    }

    /// Stateless lookup for any arbitrary BCP-47 tag (falling back cleanly to `en` on unknown or invalid tags).
    pub fn lookup_for(&self, locale_tag: &str, key: &str, args: Option<&FluentArgs<'_>>) -> String {
        match parse_bcp47(locale_tag) {
            Ok(langid) => self.format_in_chain(&self.fallback_chain(&langid), key, args),
            Err(_) => self.format_in_chain(std::slice::from_ref(&self.fallback_locale), key, args),
        }
    }

    /// Looks up a message strictly within `locale_tag`'s own BCP-47 language chain without falling
    /// back to `DEFAULT_LOCALE` (`en`). Returns `None` if no matching bundle defines `key`.
    pub fn lookup_exact_locale(&self, locale_tag: &str, key: &str) -> Option<String> {
        let langid = parse_bcp47(locale_tag).ok()?;
        let chain = self.locale_only_chain(&langid);
        for candidate in &chain {
            if let Some(entry) = self.bundles.get(candidate)
                && let Some(msg) = entry.bundle.get_message(key)
                && let Some(pattern) = msg.value()
            {
                let mut errors = Vec::new();
                let formatted = entry.bundle.format_pattern(pattern, None, &mut errors);
                return Some(formatted.into_owned());
            }
        }
        None
    }

    fn locale_only_chain(&self, langid: &LanguageIdentifier) -> Vec<String> {
        let mut chain = Vec::with_capacity(4);
        let push_unique = |list: &mut Vec<String>, candidate: String| {
            if !list.iter().any(|existing| existing == &candidate) {
                list.push(candidate);
            }
        };

        push_unique(&mut chain, langid.to_string());

        if let Some(script) = langid.script {
            let lang_script =
                LanguageIdentifier::from_parts(langid.language, Some(script), None, &[]);
            push_unique(&mut chain, lang_script.to_string());
        }

        if let Some(region) = langid.region {
            let lang_region =
                LanguageIdentifier::from_parts(langid.language, None, Some(region), &[]);
            push_unique(&mut chain, lang_region.to_string());
        }

        let primary = LanguageIdentifier::from_parts(langid.language, None, None, &[]);
        push_unique(&mut chain, primary.to_string());
        chain
    }

    fn resolve_best_tag(&self, langid: &LanguageIdentifier) -> String {
        for candidate in self.fallback_chain(langid) {
            if self.bundles.contains_key(&candidate) {
                return candidate;
            }
        }
        self.fallback_locale.clone()
    }

    /// Produces an ordered BCP-47 fallback candidate list:
    /// 1. Full canonical tag (`zh-Hant-TW`, `es-AR`)
    /// 2. Language + script (`zh-Hant`) if present
    /// 3. Language + region (`es-AR`) if variants existed
    /// 4. Primary language subtag (`es`, `zh`)
    /// 5. Default fallback (`en`)
    fn fallback_chain(&self, langid: &LanguageIdentifier) -> Vec<String> {
        let mut chain = Vec::with_capacity(5);
        let push_unique = |list: &mut Vec<String>, candidate: String| {
            if !list.iter().any(|existing| existing == &candidate) {
                list.push(candidate);
            }
        };

        push_unique(&mut chain, langid.to_string());

        if let Some(script) = langid.script {
            let lang_script =
                LanguageIdentifier::from_parts(langid.language, Some(script), None, &[]);
            push_unique(&mut chain, lang_script.to_string());
        }

        if let Some(region) = langid.region {
            let lang_region =
                LanguageIdentifier::from_parts(langid.language, None, Some(region), &[]);
            push_unique(&mut chain, lang_region.to_string());
        }

        let primary = LanguageIdentifier::from_parts(langid.language, None, None, &[]);
        push_unique(&mut chain, primary.to_string());

        push_unique(&mut chain, self.fallback_locale.clone());
        chain
    }

    fn format_in_chain(
        &self,
        chain: &[String],
        key: &str,
        args: Option<&FluentArgs<'_>>,
    ) -> String {
        for candidate in chain {
            if let Some(entry) = self.bundles.get(candidate)
                && let Some(msg) = entry.bundle.get_message(key)
                && let Some(pattern) = msg.value()
            {
                let mut errors = Vec::new();
                let formatted = entry.bundle.format_pattern(pattern, args, &mut errors);
                return formatted.into_owned();
            }
        }
        key.to_string()
    }
}

fn parse_bcp47(raw: &str) -> Result<LanguageIdentifier, I18nError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(I18nError::InvalidLocale {
            tag: raw.to_string(),
            reason: "locale tag cannot be empty".to_string(),
        });
    }
    let langid: LanguageIdentifier =
        trimmed.parse().map_err(|err| I18nError::InvalidLocale {
            tag: raw.to_string(),
            reason: format!("{err}"),
        })?;
    Ok(langid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycle_next_locale_rotates_available_tags_dynamically() {
        let mut catalog = I18nCatalog::from_sources([
            ("en", "k = English\n"),
            ("es", "k = Español\n"),
            ("fr", "k = Français\n"),
        ])
        .expect("build 3-locale catalog");
        assert_eq!(catalog.resolved_locale(), "en");
        assert_eq!(catalog.cycle_next_locale(), "es");
        assert_eq!(catalog.cycle_next_locale(), "fr");
        assert_eq!(catalog.cycle_next_locale(), "en");
    }

    #[test]
    fn script_subtag_fallback_works_before_primary_and_default() {
        let mut catalog = I18nCatalog::from_sources([
            ("en", "title = Studio\n"),
            ("zh-Hant", "title = 工作室\n"),
        ])
        .expect("build catalog");
        let resolved = catalog.set_locale("zh-Hant-TW").expect("set zh-Hant-TW");
        assert_eq!(resolved, "zh-Hant");
        assert_eq!(catalog.lookup("title"), "工作室");
    }

    #[test]
    fn load_from_dir_loads_arbitrary_bcp47_directories() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        fs::create_dir_all(tmp.path().join("en")).expect("mkdir en");
        fs::create_dir_all(tmp.path().join("de-AT")).expect("mkdir de-AT");
        fs::write(tmp.path().join("en").join("ui.ftl"), "hello = Hello\n").expect("write en");
        fs::write(tmp.path().join("de-AT").join("ui.ftl"), "hello = Servus\n").expect("write de-AT");

        let mut catalog = I18nCatalog::load_from_dir(tmp.path()).expect("load dir");
        assert_eq!(catalog.set_locale("de-AT").expect("set de-AT"), "de-AT");
        assert_eq!(catalog.lookup("hello"), "Servus");
    }
}
