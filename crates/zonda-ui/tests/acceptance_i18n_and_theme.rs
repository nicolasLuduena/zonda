use std::fs;
use std::path::{Path, PathBuf};

use fluent_bundle::FluentArgs;
use tempfile::TempDir;
use zonda_ui::i18n::{DEFAULT_LOCALE, I18nCatalog, I18nError};
use zonda_ui::theme::{
    DirectionCTheme, HEX_ACCENT_AMBER, HEX_BG_CANVAS, HEX_BG_SURFACE, HEX_STATUS_EMERALD,
};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

#[test]
fn fluent_en_and_es_lookups_cover_shell_chrome_and_projects_switcher() {
    let mut catalog = I18nCatalog::bundled().expect("load bundled Fluent catalogs");

    assert_eq!(DEFAULT_LOCALE, "en");
    let locales = catalog.available_locales();
    assert!(
        locales.iter().any(|tag| tag == "en"),
        "bundled catalogs must include en, got {locales:?}"
    );
    assert!(
        locales.iter().any(|tag| tag == "es"),
        "bundled catalogs must include es, got {locales:?}"
    );

    assert_eq!(catalog.resolved_locale(), "en");
    let en_new = catalog.lookup("switcher-new-project");
    let en_open = catalog.lookup("switcher-open-folder");
    let en_connected = catalog.lookup("status-connected");
    let en_recent = catalog.lookup("switcher-recent-heading");
    let en_projects = catalog.lookup("switcher-projects-heading");

    assert!(!en_new.is_empty() && en_new != "switcher-new-project");
    assert!(!en_open.is_empty() && en_open != "switcher-open-folder");
    assert!(!en_connected.is_empty() && en_connected != "status-connected");
    assert!(!en_recent.is_empty() && en_recent != "switcher-recent-heading");
    assert!(!en_projects.is_empty() && en_projects != "switcher-projects-heading");

    let resolved_es = catalog.set_locale("es").expect("switch to es");
    assert_eq!(resolved_es, "es");
    assert_eq!(catalog.resolved_locale(), "es");

    let es_new = catalog.lookup("switcher-new-project");
    let es_open = catalog.lookup("switcher-open-folder");
    let es_connected = catalog.lookup("status-connected");
    let es_recent = catalog.lookup("switcher-recent-heading");
    let es_projects = catalog.lookup("switcher-projects-heading");

    assert!(!es_new.is_empty() && es_new != "switcher-new-project");
    assert!(!es_open.is_empty() && es_open != "switcher-open-folder");
    assert!(!es_connected.is_empty() && es_connected != "status-connected");
    assert!(!es_recent.is_empty() && es_recent != "switcher-recent-heading");
    assert!(!es_projects.is_empty() && es_projects != "switcher-projects-heading");

    assert_ne!(en_new, es_new, "en and es labels must differ");
    assert_ne!(en_open, es_open, "en and es labels must differ");
    assert_ne!(en_connected, es_connected, "en and es labels must differ");
    assert_ne!(en_recent, es_recent, "en and es labels must differ");
    assert_ne!(en_projects, es_projects, "en and es labels must differ");
}

#[test]
fn fluent_parameterized_arguments_render_cleanly_in_en_and_es() {
    let mut catalog = I18nCatalog::bundled().expect("load bundled catalogs");

    let mut rev_args = FluentArgs::new();
    rev_args.set("rev", 42i64);
    let en_rev = catalog.lookup_args("shell-revision-badge", &rev_args);
    assert!(
        en_rev.contains("42"),
        "expected interpolated rev 42 in en: {en_rev}"
    );
    assert!(
        !en_rev.contains('\u{2068}') && !en_rev.contains('\u{2069}'),
        "Fluent output must not leak bidi isolate marks: {en_rev:?}"
    );

    let mut count_args = FluentArgs::new();
    count_args.set("count", 3i64);
    let en_count = catalog.lookup_args("switcher-projects-count", &count_args);
    assert!(en_count.contains('3'), "expected count 3 in en: {en_count}");

    catalog.set_locale("es").expect("switch to es");
    let es_count = catalog.lookup_args("switcher-projects-count", &count_args);
    assert!(es_count.contains('3'), "expected count 3 in es: {es_count}");
    assert_ne!(
        en_count, es_count,
        "parameterized projects count must localize between en and es"
    );
}

#[test]
fn fluent_bcp47_regional_unknown_custom_and_missing_key_fallbacks() {
    let mut catalog = I18nCatalog::bundled().expect("load bundled catalogs");

    let es_direct = catalog.lookup_for("es", "switcher-new-project", None);
    let en_direct = catalog.lookup_for("en", "switcher-new-project", None);

    // Regional BCP-47 fallback: es-AR -> es
    let resolved_ar = catalog.set_locale("es-AR").expect("accept es-AR");
    assert_eq!(resolved_ar, "es");
    assert_eq!(catalog.active_locale_tag(), "es-AR");
    assert_eq!(catalog.lookup("switcher-new-project"), es_direct);

    // Unknown locale fallback: ja-JP -> en
    let resolved_ja = catalog.set_locale("ja-JP").expect("accept ja-JP");
    assert_eq!(resolved_ja, "en");
    assert_eq!(catalog.active_locale_tag(), "ja-JP");
    assert_eq!(catalog.lookup("switcher-new-project"), en_direct);

    // Missing key fallback without panicking
    assert_eq!(
        catalog.lookup("missing-nonexistent-key"),
        "missing-nonexistent-key"
    );

    // Invalid BCP-47 tag returns structured error in set_locale, falls back safely in lookup_for
    let err = catalog
        .set_locale("not_a_valid!!!bcp47")
        .expect_err("invalid BCP-47 tag must return error");
    assert!(matches!(err, I18nError::InvalidLocale { .. }));
    assert_eq!(
        catalog.lookup_for("not_a_valid!!!bcp47", "switcher-new-project", None),
        en_direct
    );

    // Generic arbitrary BCP-47 catalog loading (proves zero hardcoded two-language enum)
    let mut custom = I18nCatalog::from_sources([
        ("en", "greeting = Hello { $name }\nonly-en = Fallback EN\n"),
        ("pt-BR", "greeting = Olá { $name }\n"),
    ])
    .expect("load custom pt-BR catalog");
    assert_eq!(custom.set_locale("pt-BR").expect("set pt-BR"), "pt-BR");
    let mut args = FluentArgs::new();
    args.set("name", "Zonda");
    assert_eq!(custom.lookup_args("greeting", &args), "Olá Zonda");
    // Missing key in pt-BR falls back to en before returning key name
    assert_eq!(custom.lookup("only-en"), "Fallback EN");
}

#[test]
fn adversarial_no_hardcoded_language_enum_in_zonda_ui_sources() {
    let src_dir = repo_root().join("crates").join("zonda-ui").join("src");
    fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    collect_rs(&p, out);
                } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
                    out.push(p);
                }
            }
        }
    }

    let mut files = Vec::new();
    collect_rs(&src_dir, &mut files);
    assert!(!files.is_empty(), "expected Rust sources under zonda-ui/src");

    for path in files {
        let content = fs::read_to_string(&path).expect("read source file");
        for name in ["Language", "Locale", "Lang"] {
            let forbidden = format!("enum {name}");
            assert!(
                !content.contains(&forbidden),
                "hardcoded language enum `{forbidden}` is forbidden in {}",
                path.display()
            );
        }
    }
}

#[test]
fn adversarial_i18n_dir_loader_rejects_traversal_and_oversized_ftl() {
    let traversal = I18nCatalog::load_from_dir(Path::new("../escape-locales"));
    assert!(
        traversal.is_err(),
        "load_from_dir must reject parent-directory traversal"
    );

    let tmp = TempDir::new().expect("tempdir");
    let en_dir = tmp.path().join("en");
    fs::create_dir_all(&en_dir).expect("mkdir en");
    let oversized = "k = ".to_string() + &"a".repeat(2 * 1024 * 1024);
    fs::write(en_dir.join("shell.ftl"), oversized).expect("write oversized ftl");
    let res = I18nCatalog::load_from_dir(tmp.path());
    assert!(
        res.is_err(),
        "load_from_dir must reject oversized untrusted .ftl files"
    );
}

#[test]
fn direction_c_theme_tokens_match_tactile_precision_studio_palette() {
    assert_eq!(HEX_BG_CANVAS, "#131315");
    assert_eq!(HEX_BG_SURFACE, "#1C1C20");
    assert_eq!(HEX_ACCENT_AMBER, "#F59E0B");
    assert_eq!(HEX_STATUS_EMERALD, "#10B981");

    let theme = DirectionCTheme::default();
    let expect_srgb = |hex: u32| rune::Color::srgb(hex);
    assert_eq!(theme.bg_canvas, expect_srgb(0x131315));
    assert_eq!(theme.bg_surface, expect_srgb(0x1C1C20));
    assert_eq!(theme.accent_amber, expect_srgb(0xF59E0B));
    assert_eq!(theme.status_emerald, expect_srgb(0x10B981));
}
