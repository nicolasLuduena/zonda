//! `zonda.i18n`: the behaviour of `crates/zonda-ui/src/i18n.rs`, driven by `fluent-bundle` with
//! the same settings because that crate is only reachable through `zonda-ui`:
//! - `FluentBundle::new_concurrent(vec![langid])`
//! - `bundle.set_use_isolating(false)` (so no U+2068/U+2069 around arguments)
//! - no `set_transform`, no `set_formatter`, no `add_function`/`add_builtins`
//! - the same BCP-47 fallback chain and per-message fallback to `en`, then the key itself.
//!
//! The parse error text is the Blood catalog's `file:line: reason` form, naming the source file
//! and line as the port's error contract requires.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use fluent_bundle::concurrent::FluentBundle;
use fluent_bundle::{FluentArgs, FluentResource};
use serde_json::{Value, json};
use unic_langid::LanguageIdentifier;

use super::{Table, bad, ok, part, text};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[
    ("i18n.format", format_op),
    ("i18n.custom", custom_op),
];

const DEFAULT_LOCALE: &str = "en";

struct CatalogBundle {
    bundle: FluentBundle<FluentResource>,
}

struct Catalog {
    bundles: BTreeMap<String, CatalogBundle>,
    requested: LanguageIdentifier,
    resolved: String,
}

#[derive(Debug)]
enum I18nFailure {
    InvalidLocale { tag: String, reason: String },
    ParseFtl { locale: String, file: String, line: u64, reason: String },
    BundleCollision { locale: String, details: String },
    MissingDefaultLocale,
}

impl I18nFailure {
    fn kind(&self) -> &'static str {
        match self {
            Self::InvalidLocale { .. } => "InvalidLocale",
            Self::ParseFtl { .. } => "ParseFtl",
            Self::BundleCollision { .. } => "BundleCollision",
            Self::MissingDefaultLocale => "MissingDefaultLocale",
        }
    }

    fn message(&self) -> String {
        match self {
            Self::InvalidLocale { tag, reason } => {
                format!("invalid BCP-47 locale tag `{tag}`: {reason}")
            }
            Self::ParseFtl {
                locale,
                file,
                line,
                reason,
            } => format!(
                "failed to parse Fluent catalog for `{locale}`: {file}:{line}: {reason}"
            ),
            Self::BundleCollision { locale, details } => {
                format!("duplicate or conflicting Fluent message in `{locale}`: {details}")
            }
            Self::MissingDefaultLocale => {
                format!("missing required fallback locale `{DEFAULT_LOCALE}`")
            }
        }
    }
}

fn fail(failure: I18nFailure) -> Fail {
    Fail::Domain(format!(
        "{{\"kind\":{},\"message\":{}}}",
        json!(failure.kind()),
        json!(failure.message())
    ))
}

fn parse_bcp47(raw: &str) -> Result<LanguageIdentifier, I18nFailure> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(I18nFailure::InvalidLocale {
            tag: raw.to_string(),
            reason: "locale tag cannot be empty".to_string(),
        });
    }
    trimmed.parse().map_err(|err| I18nFailure::InvalidLocale {
        tag: raw.to_string(),
        reason: format!("{err}"),
    })
}

struct Source {
    locale: String,
    file: String,
    text: String,
}

impl Catalog {
    /// Mirrors `I18nCatalog::from_sources` for the in-memory path.
    fn from_sources(sources: Vec<Source>) -> Result<Self, I18nFailure> {
        let mut grouped: BTreeMap<String, (LanguageIdentifier, Vec<(String, String)>)> =
            BTreeMap::new();
        for source in sources {
            let langid = parse_bcp47(&source.locale)?;
            let canonical = langid.to_string();
            grouped
                .entry(canonical)
                .or_insert_with(|| (langid, Vec::new()))
                .1
                .push((source.file, source.text));
        }

        let mut bundles = BTreeMap::new();
        for (canonical, (langid, texts)) in grouped {
            let mut bundle = FluentBundle::new_concurrent(vec![langid]);
            // Same setting as zonda_ui::i18n::I18nCatalog::from_sources.
            bundle.set_use_isolating(false);
            for (file, src) in texts {
                let resource = match FluentResource::try_new(src.clone()) {
                    Ok(resource) => resource,
                    Err((_, errs)) => {
                        let first = &errs[0];
                        let at = first.pos.start.min(src.len());
                        let line = 1 + src.as_bytes()[..at]
                            .iter()
                            .filter(|&&b| b == b'\n')
                            .count() as u64;
                        return Err(I18nFailure::ParseFtl {
                            locale: canonical,
                            file,
                            line,
                            reason: first.kind.to_string(),
                        });
                    }
                };
                if let Err(errs) = bundle.add_resource(resource) {
                    let details = errs
                        .iter()
                        .map(|e| format!("{e:?}"))
                        .collect::<Vec<_>>()
                        .join("; ");
                    return Err(I18nFailure::BundleCollision {
                        locale: canonical,
                        details,
                    });
                }
            }
            bundles.insert(canonical, CatalogBundle { bundle });
        }

        if !bundles.contains_key(DEFAULT_LOCALE) {
            return Err(I18nFailure::MissingDefaultLocale);
        }
        Ok(Catalog {
            bundles,
            requested: parse_bcp47(DEFAULT_LOCALE)?,
            resolved: DEFAULT_LOCALE.to_string(),
        })
    }

    fn set_locale(&mut self, tag: &str) -> Result<String, I18nFailure> {
        let langid = parse_bcp47(tag)?;
        let resolved = self.resolve_best_tag(&langid);
        self.requested = langid;
        self.resolved = resolved.clone();
        Ok(resolved)
    }

    fn resolve_best_tag(&self, langid: &LanguageIdentifier) -> String {
        for candidate in fallback_chain(langid) {
            if self.bundles.contains_key(&candidate) {
                return candidate;
            }
        }
        DEFAULT_LOCALE.to_string()
    }

    fn lookup_with(&self, key: &str, args: Option<&FluentArgs>) -> String {
        format_in_chain(&self.bundles, &fallback_chain(&self.requested), key, args)
    }
}

fn push_unique(chain: &mut Vec<String>, candidate: String) {
    if !chain.iter().any(|existing| existing == &candidate) {
        chain.push(candidate);
    }
}

fn fallback_chain(langid: &LanguageIdentifier) -> Vec<String> {
    let mut chain = Vec::with_capacity(5);
    push_unique(&mut chain, langid.to_string());
    if let Some(script) = langid.script {
        push_unique(
            &mut chain,
            LanguageIdentifier::from_parts(langid.language, Some(script), None, &[]).to_string(),
        );
    }
    if let Some(region) = langid.region {
        push_unique(
            &mut chain,
            LanguageIdentifier::from_parts(langid.language, None, Some(region), &[]).to_string(),
        );
    }
    push_unique(
        &mut chain,
        LanguageIdentifier::from_parts(langid.language, None, None, &[]).to_string(),
    );
    push_unique(&mut chain, DEFAULT_LOCALE.to_string());
    chain
}

fn format_in_chain(
    bundles: &BTreeMap<String, CatalogBundle>,
    chain: &[String],
    key: &str,
    args: Option<&FluentArgs>,
) -> String {
    for candidate in chain {
        if let Some(entry) = bundles.get(candidate)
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

fn bundled() -> &'static BTreeMap<String, CatalogBundle> {
    static BUNDLES: OnceLock<BTreeMap<String, CatalogBundle>> = OnceLock::new();
    BUNDLES.get_or_init(|| {
        let sources = vec![
            Source {
                locale: "en".to_string(),
                file: "en/shell.ftl".to_string(),
                text: include_str!("../../../../../crates/zonda-ui/locales/en/shell.ftl").to_string(),
            },
            Source {
                locale: "es".to_string(),
                file: "es/shell.ftl".to_string(),
                text: include_str!("../../../../../crates/zonda-ui/locales/es/shell.ftl").to_string(),
            },
        ];
        Catalog::from_sources(sources)
            .expect("bundled catalogs must load")
            .bundles
    })
}

fn fluent_args(value: Option<&Value>) -> Result<FluentArgs<'static>, Fail> {
    let mut out = FluentArgs::new();
    let Some(value) = value else {
        return Ok(out);
    };
    let Some(object) = value.as_object() else {
        return bad("args must be an object".to_string());
    };
    for (name, item) in object {
        if let Some(s) = item.as_str() {
            out.set(name.clone(), s.to_string());
        } else if let Some(n) = item.as_i64() {
            out.set(name.clone(), n);
        } else if let Some(x) = item.as_f64() {
            out.set(name.clone(), x);
        } else {
            return bad(format!("argument `{name}` must be a string or number"));
        }
    }
    Ok(out)
}

fn format_op(a: &Args) -> Answer {
    let locale = text(a, "locale")?;
    let key = text(a, "key")?;
    let args = fluent_args(a.get("args"))?;
    let langid = parse_bcp47(locale).map_err(fail)?;
    let text_out = format_in_chain(bundled(), &fallback_chain(&langid), key, Some(&args));
    ok(text_out)
}

fn custom_op(a: &Args) -> Answer {
    let Some(sources_json) = part(a, "sources")?.as_array() else {
        return bad("sources must be an array".to_string());
    };
    let mut sources = Vec::new();
    for item in sources_json {
        let Some(locale) = item.get("locale").and_then(Value::as_str) else {
            return bad("source needs locale".to_string());
        };
        let Some(file) = item.get("file").and_then(Value::as_str) else {
            return bad("source needs file".to_string());
        };
        let Some(text) = item.get("text").and_then(Value::as_str) else {
            return bad("source needs text".to_string());
        };
        sources.push(Source {
            locale: locale.to_string(),
            file: file.to_string(),
            text: text.to_string(),
        });
    }
    let locale = match a.get("locale") {
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return bad("locale must be a string".to_string()),
        None => DEFAULT_LOCALE,
    };
    let key = text(a, "key")?;
    let args = fluent_args(a.get("args"))?;
    let mut catalog = Catalog::from_sources(sources).map_err(fail)?;
    catalog.set_locale(locale).map_err(fail)?;
    let output = catalog.lookup_with(key, Some(&args));
    ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The frozen Rust catalog configures `fluent-bundle` exactly as this oracle does. Read the
    /// source as the frozen artifact it is, and check the configured bundle's output directly.
    #[test]
    fn bundle_settings_match_the_frozen_i18n_catalog() {
        let frozen = include_str!("../../../../../crates/zonda-ui/src/i18n.rs");
        assert!(frozen.contains("FluentBundle::new_concurrent(vec![langid])"));
        assert!(frozen.contains("bundle.set_use_isolating(false);"));
        assert!(!frozen.contains(".set_transform("));
        assert!(!frozen.contains(".set_formatter("));
        assert!(!frozen.contains(".add_function("));
        assert!(!frozen.contains(".add_builtins("));

        let mut catalog = Catalog::from_sources(vec![Source {
            locale: "en".to_string(),
            file: "en.ftl".to_string(),
            text: "greeting = Hello { $name }\ncount = { $n ->\n    [one] 1 item\n   *[other] { $n } items\n}\n"
                .to_string(),
        }])
        .expect("catalog");
        catalog.set_locale("en").expect("en");
        let mut args = FluentArgs::new();
        args.set("name", "Zonda");
        let text = catalog.lookup_with("greeting", Some(&args));
        assert_eq!(text, "Hello Zonda");
        assert!(!text.contains('\u{2068}') && !text.contains('\u{2069}'));
        let mut one = FluentArgs::new();
        one.set("n", 1i64);
        assert_eq!(catalog.lookup_with("count", Some(&one)), "1 item");
        let mut few = FluentArgs::new();
        few.set("n", 4i64);
        assert_eq!(catalog.lookup_with("count", Some(&few)), "4 items");
    }
}
