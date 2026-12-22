use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use image::GenericImageView;
use serde_json::Value;
use tempfile::TempDir;
use tokio::time::timeout;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable, ExportFormat,
    MAX_COPY_DOC_BYTES, Page, Project, init_project_in_dir, read_copy_docs, save_project_dir,
    write_copy_doc_atomic,
};
use zonda_proto::{Command as ProtoCommand, DiffOp, Transaction};
use zonda_ui::brand_presets::PluginPackSource;
use zonda_ui::copy_doc_editor::{
    CANONICAL_COPY_GUIDE_ORDER, COPY_DOC_CHAR_COUNTER_KEY, COPY_DOC_CTA_BADGE_KEY,
    COPY_DOC_DIRTY_BADGE_KEY, COPY_DOC_EDITOR_INPUT_KEY, COPY_DOC_EDITOR_PANEL_KEY,
    COPY_DOC_GUIDE_SELECTOR_KEY, COPY_DOC_HASHTAG_BADGE_KEY, COPY_DOC_HOOK_BADGE_KEY,
    COPY_DOC_LIMIT_BAR_FILL_KEY, COPY_DOC_LIMIT_DETAIL_KEY, COPY_DOC_LIMIT_STATUS_KEY,
    COPY_DOC_NEW_BTN_KEY, COPY_DOC_REDO_BTN_KEY, COPY_DOC_RELOAD_EXTERNAL_BTN_KEY,
    COPY_DOC_REVERT_BTN_KEY, COPY_DOC_SAVE_BTN_KEY, COPY_DOC_SYNC_NOTICE_KEY,
    COPY_DOC_TEMPLATES_SECTION_KEY, COPY_DOC_UNDO_BTN_KEY, CopyDocEditorState, CopyGuideItem,
    CopyLimitStatusUi, CopyTemplateItem, CopyTemplateKindUi, DEFAULT_COPY_WARN_PERCENT,
    LiveCopyGuideMetrics, SocialCopyCatalog, copy_doc_guide_chip_key, copy_doc_template_btn_key,
    count_graphemes, count_hashtags, detect_cta, evaluate_copy_guide_live, localized_guide_name,
    localized_template_name, measure_hook_graphemes, resolve_active_deliverable_id,
};
use zonda_ui::daemon::{
    BridgeActionErrorKind, BridgeCommand, BridgeEvent, DaemonBridge, DaemonConnection, DaemonPaths,
    MirrorSyncOutcome, ReadOnlyMirror,
};
use zonda_ui::i18n::I18nCatalog;

const INITIAL_CAPTION_EN: &str = "Launch cut ready for review.";
const TYPED_SUFFIX_EN: &str = " #zonda";
const INITIAL_SCRIPT_EN: &str = "# Voiceover Script\n\nKeep the pacing tight.\n";
const SPANISH_INITIAL_COPY: &str = "¡Campaña áéíóúñ¿¡ lista!";
const BUILTIN_TEMPLATE_TIKTOK_ID: &str = "tiktok-hook-caption";

struct DaemonShutdownGuard {
    runtime_dir: PathBuf,
}

impl Drop for DaemonShutdownGuard {
    fn drop(&mut self) {
        shutdown_test_daemon(&self.runtime_dir);
    }
}

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn ensure_zondad_binary() -> PathBuf {
    if let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && !explicit.is_empty()
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return p;
        }
    }

    static BUILT_ZONDAD: OnceLock<PathBuf> = OnceLock::new();
    BUILT_ZONDAD
        .get_or_init(|| {
            let current = std::env::current_exe().expect("current_exe");
            let target_profile = current
                .parent()
                .and_then(|p| {
                    if p.file_name().and_then(|n| n.to_str()) == Some("deps") {
                        p.parent()
                    } else {
                        Some(p)
                    }
                })
                .expect("target profile dir");
            let candidate = target_profile.join(if cfg!(windows) {
                "zondad.exe"
            } else {
                "zondad"
            });

            let is_ci_prebuilt = std::env::var("ZONDA_UI_HEADLESS_TIER")
                .map(|v| v.eq_ignore_ascii_case("ci"))
                .unwrap_or(false)
                && candidate.is_file();
            if is_ci_prebuilt || candidate.is_file() {
                return candidate;
            }

            let root = repo_root();
            let mut cmd = Command::new("cargo");
            cmd.args(["build", "-p", "zondad", "--bin", "zondad"])
                .current_dir(&root);
            if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
                cmd.arg("--release");
            }
            let out = cmd.output().expect("build zondad binary");
            assert!(
                out.status.success(),
                "building zondad failed:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(
                candidate.is_file(),
                "expected built zondad binary at {}",
                candidate.display()
            );
            candidate
        })
        .clone()
}

fn shutdown_test_daemon(runtime_dir: &Path) {
    let dir = runtime_dir.to_path_buf();
    let run = move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt for cleanup");
        rt.block_on(async {
            if let Ok(conn) = DaemonConnection::connect_existing(&dir).await {
                let _ = conn.shutdown().await;
            }
        });
    };
    if tokio::runtime::Handle::try_current().is_ok() {
        let _ = std::thread::spawn(run).join();
    } else {
        run();
    }
}

fn create_copy_doc_project(
    project_dir: &Path,
    title: &str,
    docs: &[(&str, &str, &str, Option<&str>, &str)],
) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, title, "2026-12-16T00:00:00Z")
            .expect("init copy doc project");

    project.compositions.insert(
        "comp-social".to_string(),
        Composition {
            id: "comp-social".to_string(),
            name: "Social Cut".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 1080,
                    height: 1350,
                    background: ColorRgba::from_u8(20, 24, 34, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );

    let mut copy_docs = Vec::with_capacity(docs.len());
    for &(id, doc_title, path, lang, content) in docs {
        write_copy_doc_atomic(&canonical_dir, path, content).expect("write seeded copy doc");
        copy_docs.push(CopyDoc {
            id: id.to_string(),
            title: doc_title.to_string(),
            path: path.to_string(),
            language: lang.map(str::to_string),
        });
    }

    project.deliverables.insert(
        "deliv-social".to_string(),
        Deliverable {
            id: "deliv-social".to_string(),
            name: "Campaign Post".to_string(),
            composition_id: "comp-social".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1350,
            copy_docs,
        },
    );

    let _ = save_project_dir(&canonical_dir, &project).expect("save seeded copy doc project");
    (canonical_dir, project)
}

fn make_overflow_copy() -> String {
    let prefix = "Campaña áéíóúñ¿¡ 🚀🔥 ";
    let prefix_graphemes = count_graphemes(prefix);
    let pad = "a".repeat(295usize.saturating_sub(prefix_graphemes));
    format!("{prefix}{pad}")
}

fn find_element<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    tree.get("elements")
        .and_then(Value::as_array)?
        .iter()
        .find(|el| el.get("key").and_then(Value::as_str) == Some(key))
}

fn element_text(tree: &Value, key: &str) -> String {
    find_element(tree, key)
        .and_then(|e| e.get("text"))
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("expected text on element `{key}` in tree JSON"))
        .to_string()
}

fn collect_tree_strings(node: &Value, texts: &mut Vec<String>) {
    match node {
        Value::String(s) => texts.push(s.clone()),
        Value::Array(arr) => {
            for item in arr {
                collect_tree_strings(item, texts);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if matches!(k.as_str(), "text" | "label" | "help" | "value" | "name")
                    && let Some(s) = v.as_str()
                {
                    texts.push(s.to_string());
                } else {
                    collect_tree_strings(v, texts);
                }
            }
        }
        _ => {}
    }
}

fn read_tree(path: &Path) -> Value {
    let raw = fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let tree: Value = serde_json::from_str(&raw).expect("parse Rune tree JSON");
    assert_eq!(
        tree["warnings"],
        Value::Array(vec![]),
        "Rune tree `{}` must have zero layout/overflow warnings, got: {}",
        path.display(),
        tree["warnings"]
    );
    tree
}

fn compute_psnr_and_max_delta(a: &image::DynamicImage, b: &image::DynamicImage) -> (f64, u8) {
    assert_eq!(
        a.dimensions(),
        b.dimensions(),
        "snapshot dimensions must match golden"
    );
    let a_rgba = a.to_rgba8();
    let b_rgba = b.to_rgba8();
    let mut max_delta: u8 = 0;
    let mut sum_sq: f64 = 0.0;
    let total_channels = (a_rgba.width() as f64) * (a_rgba.height() as f64) * 4.0;

    for (pa, pb) in a_rgba.pixels().zip(b_rgba.pixels()) {
        for c in 0..4 {
            let d = pa[c].abs_diff(pb[c]);
            if d > max_delta {
                max_delta = d;
            }
            sum_sq += f64::from(d) * f64::from(d);
        }
    }

    if sum_sq == 0.0 {
        return (f64::INFINITY, 0);
    }
    let mse = sum_sq / total_channels;
    let psnr = 10.0 * ((255.0_f64 * 255.0_f64) / mse).log10();
    (psnr, max_delta)
}

fn parse_over_budget_frames(stderr: &str) -> Option<(usize, usize)> {
    for line in stderr.lines() {
        if let Some(rest) = line.split("over budget ").nth(1) {
            let mut parts = rest.split_whitespace();
            let over: usize = parts.next()?.parse().ok()?;
            let _of = parts.next()?;
            let total: usize = parts.next()?.parse().ok()?;
            return Some((over, total));
        }
    }
    None
}

fn should_enforce_120hz_frame_budget() -> bool {
    let skip_gate = std::env::var("ZONDA_SKIP_FRAME_BUDGET_GATE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let is_ci_tier = std::env::var("ZONDA_UI_HEADLESS_TIER")
        .map(|v| v.eq_ignore_ascii_case("ci"))
        .unwrap_or(false);
    !skip_gate && !is_ci_tier && !cfg!(debug_assertions)
}

fn should_update_goldens() -> bool {
    std::env::var("ZONDA_UPDATE_GOLDENS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn assert_snapshot_golden(root: &Path, golden_name: &str, actual_path: &Path) {
    let actual_img = image::open(actual_path)
        .unwrap_or_else(|e| panic!("open snapshot {}: {e}", actual_path.display()));
    let golden_path = root.join("tests").join("snapshots").join(golden_name);
    if should_update_goldens() {
        fs::copy(actual_path, &golden_path).expect("write U5b snapshot golden");
    }
    assert!(
        golden_path.is_file(),
        "missing snapshot golden at {}",
        golden_path.display()
    );
    let golden_img = image::open(&golden_path).expect("open golden png");
    let (psnr, max_delta) = compute_psnr_and_max_delta(&actual_img, &golden_img);
    assert!(
        max_delta <= 2 || psnr >= 45.0,
        "snapshot `{golden_name}` drifted from golden: max_delta={max_delta}, psnr={psnr:.2} dB"
    );
}

#[test]
fn copy_doc_editor_constants_catalog_parsing_and_adversarial_resilience() {
    // 1. Frozen element keys and ordering constants
    assert_eq!(COPY_DOC_EDITOR_PANEL_KEY, "copy-doc-editor-panel");
    assert_eq!(COPY_DOC_EDITOR_INPUT_KEY, "copy-doc-editor-input");
    assert_eq!(COPY_DOC_SAVE_BTN_KEY, "copy-doc-save-btn");
    assert_eq!(COPY_DOC_REVERT_BTN_KEY, "copy-doc-revert-btn");
    assert_eq!(COPY_DOC_UNDO_BTN_KEY, "copy-doc-undo-btn");
    assert_eq!(COPY_DOC_REDO_BTN_KEY, "copy-doc-redo-btn");
    assert_eq!(COPY_DOC_NEW_BTN_KEY, "copy-doc-new-btn");
    assert_eq!(COPY_DOC_CHAR_COUNTER_KEY, "copy-doc-char-counter");
    assert_eq!(COPY_DOC_LIMIT_STATUS_KEY, "copy-doc-limit-status");
    assert_eq!(COPY_DOC_LIMIT_DETAIL_KEY, "copy-doc-limit-detail");
    assert_eq!(COPY_DOC_LIMIT_BAR_FILL_KEY, "copy-doc-limit-bar-fill");
    assert_eq!(COPY_DOC_HOOK_BADGE_KEY, "copy-doc-hook-badge");
    assert_eq!(COPY_DOC_HASHTAG_BADGE_KEY, "copy-doc-hashtag-badge");
    assert_eq!(COPY_DOC_CTA_BADGE_KEY, "copy-doc-cta-badge");
    assert_eq!(COPY_DOC_DIRTY_BADGE_KEY, "copy-doc-dirty-badge");
    assert_eq!(COPY_DOC_SYNC_NOTICE_KEY, "copy-doc-sync-notice");
    assert_eq!(
        COPY_DOC_RELOAD_EXTERNAL_BTN_KEY,
        "copy-doc-reload-external-btn"
    );
    assert_eq!(COPY_DOC_GUIDE_SELECTOR_KEY, "copy-doc-guide-selector");
    assert_eq!(COPY_DOC_TEMPLATES_SECTION_KEY, "copy-doc-templates-section");
    assert_eq!(
        CANONICAL_COPY_GUIDE_ORDER,
        [
            "tiktok",
            "instagram-reels",
            "youtube-shorts",
            "linkedin",
            "instagram-carousel",
            "x-post",
        ]
    );
    assert_eq!(DEFAULT_COPY_WARN_PERCENT, 85);

    // 2. Deterministic guide chip and template button keys
    assert_eq!(
        copy_doc_guide_chip_key("tiktok"),
        "copy-doc-guide-chip-tiktok"
    );
    assert_eq!(
        copy_doc_guide_chip_key("x-post"),
        "copy-doc-guide-chip-x-post"
    );
    assert_eq!(
        copy_doc_guide_chip_key("instagram-reels"),
        "copy-doc-guide-chip-instagram-reels"
    );
    assert_eq!(
        copy_doc_template_btn_key(BUILTIN_TEMPLATE_TIKTOK_ID),
        "copy-doc-template-btn-tiktok-hook-caption"
    );
    assert_eq!(
        copy_doc_template_btn_key("carousel-slides"),
        "copy-doc-template-btn-carousel-slides"
    );

    // 3. CopyTemplateKindUi snake_case serialization contract
    for (kind, expected_json) in [
        (CopyTemplateKindUi::Hook, "\"hook\""),
        (CopyTemplateKindUi::Caption, "\"caption\""),
        (CopyTemplateKindUi::Carousel, "\"carousel\""),
        (CopyTemplateKindUi::Post, "\"post\""),
        (CopyTemplateKindUi::Script, "\"script\""),
    ] {
        let encoded = serde_json::to_string(&kind).expect("serialize CopyTemplateKindUi");
        assert_eq!(encoded, expected_json);
        let decoded: CopyTemplateKindUi =
            serde_json::from_str(&encoded).expect("deserialize CopyTemplateKindUi");
        assert_eq!(decoded, kind);
    }

    // 4. Parse /v1/plugins JSON with out-of-order guides, omitted warn_at_graphemes, and hostile siblings
    let mixed_plugins_json = serde_json::json!({
        "plugins": [],
        "copy_guides": [
            {
                "guide": {
                    "platform_id": "x-post",
                    "name": "X Short Post",
                    "max_graphemes": 280,
                    "warn_at_graphemes": 240,
                    "hook_max_graphemes": 120,
                    "max_hashtags": 2,
                    "recommend_cta": false,
                    "notes": "Strict 280 limit"
                },
                "plugin_id": "zonda.builtin.social-copy",
                "source": "built_in"
            },
            {
                "guide": {
                    "platform_id": "custom-newsletter",
                    "name": "Newsletter Intro",
                    "max_graphemes": 1000,
                    "recommend_cta": true
                },
                "plugin_id": "local.copy.pack",
                "source": "project_local"
            },
            {
                "guide": {
                    "platform_id": "tiktok",
                    "name": "TikTok Caption",
                    "max_graphemes": 2200,
                    "warn_at_graphemes": 1870,
                    "hook_max_graphemes": 100,
                    "max_hashtags": 5,
                    "recommend_cta": true
                },
                "plugin_id": "zonda.builtin.social-copy",
                "source": "built_in"
            },
            // Hostile entries that must be dropped safely without panicking:
            {
                "guide": {
                    "platform_id": "../escape",
                    "name": "Traversal Guide",
                    "max_graphemes": 200
                },
                "plugin_id": "evil.pack",
                "source": "project_local"
            },
            {
                "guide": {
                    "platform_id": "zero-limit",
                    "name": "Zero Limit",
                    "max_graphemes": 0
                },
                "plugin_id": "evil.pack",
                "source": "project_local"
            }
        ],
        "copy_templates": [
            {
                "template": {
                    "id": BUILTIN_TEMPLATE_TIKTOK_ID,
                    "name": "TikTok Hook & Caption",
                    "platform_id": "tiktok",
                    "kind": "hook",
                    "default_path": "docs/tiktok-caption.md",
                    "default_body": "# Default EN\n\nStop scrolling.\n",
                    "localized_bodies": {
                        "en": "# EN\n\nStop scrolling.\n",
                        "es": "# ES\n\n¡Deja de hacer scroll!\n"
                    },
                    "description": "Starter TikTok template"
                },
                "plugin_id": "zonda.builtin.social-copy",
                "source": "built_in"
            },
            // Hostile templates with traversal default_path or bad IDs must be dropped safely:
            {
                "template": {
                    "id": "traversal-template",
                    "name": "Bad Path",
                    "platform_id": "tiktok",
                    "kind": "caption",
                    "default_path": "../zonda.json",
                    "default_body": "pwned"
                },
                "plugin_id": "evil.pack",
                "source": "project_local"
            },
            {
                "template": {
                    "id": "../bad-id",
                    "name": "Bad ID",
                    "platform_id": "tiktok",
                    "kind": "post",
                    "default_path": "docs/bad.md",
                    "default_body": "nope"
                },
                "plugin_id": "evil.pack",
                "source": "project_local"
            }
        ],
        "warnings": []
    });

    let catalog = SocialCopyCatalog::from_plugins_json(&mixed_plugins_json)
        .expect("parse valid plugins JSON while skipping hostile entries");

    let guide_ids: Vec<&str> = catalog
        .copy_guides
        .iter()
        .map(|g| g.platform_id.as_str())
        .collect();
    assert_eq!(
        guide_ids,
        vec!["tiktok", "x-post", "custom-newsletter"],
        "canonical guides must sort in canonical order before custom guides, with hostile entries filtered"
    );

    let custom_guide = catalog
        .find_guide("custom-newsletter")
        .expect("custom-newsletter guide");
    assert_eq!(custom_guide.source, PluginPackSource::ProjectLocal);
    assert_eq!(
        custom_guide.warn_at_graphemes, 850,
        "omitted warn_at_graphemes must default to DEFAULT_COPY_WARN_PERCENT (85%)"
    );
    assert!(catalog.find_guide("../escape").is_none());
    assert!(catalog.find_guide("zero-limit").is_none());

    assert_eq!(catalog.copy_templates.len(), 1);
    let tpl: &CopyTemplateItem = catalog
        .find_template(BUILTIN_TEMPLATE_TIKTOK_ID)
        .expect("tiktok template");
    assert_eq!(tpl.kind, CopyTemplateKindUi::Hook);
    assert_eq!(tpl.source, PluginPackSource::BuiltIn);
    assert_eq!(tpl.resolve_body(None), "# Default EN\n\nStop scrolling.\n");
    assert_eq!(
        tpl.resolve_body(Some("es")),
        "# ES\n\n¡Deja de hacer scroll!\n"
    );
    assert_eq!(
        tpl.resolve_body(Some("es-419")),
        "# ES\n\n¡Deja de hacer scroll!\n",
        "regional BCP-47 tag must fall back to primary language subtag"
    );
    assert_eq!(
        tpl.resolve_body(Some("ja-JP")),
        "# Default EN\n\nStop scrolling.\n",
        "unknown locale must fall back to default_body"
    );
    assert!(catalog.find_template("traversal-template").is_none());
    assert!(catalog.find_template("../bad-id").is_none());

    // 5. Adversarial malformed top-level JSON rejected cleanly
    assert!(SocialCopyCatalog::from_plugins_json(&serde_json::json!("not-an-object")).is_err());
    assert!(SocialCopyCatalog::from_plugins_json(&serde_json::json!(42)).is_err());
    assert!(
        SocialCopyCatalog::from_plugins_json(&serde_json::json!({
            "copy_guides": "not-an-array"
        }))
        .is_err()
    );
    assert!(
        SocialCopyCatalog::from_plugins_json(&serde_json::json!({
            "copy_templates": { "bad": true }
        }))
        .is_err()
    );
}

#[test]
fn live_copy_guide_metrics_utf8_graphemes_spanish_hooks_hashtags_cta_and_overflow() {
    // 1. Exact Unicode extended grapheme counting across Spanish accents, combining marks, and emojis
    let spanish_sample = "¡Diseño áéíóúñ¿¡!";
    assert_eq!(count_graphemes(spanish_sample), 17);
    assert!(
        spanish_sample.len() > 17,
        "UTF-8 byte length must exceed grapheme count for accented Spanish copy"
    );
    assert_eq!(count_graphemes("e\u{0301}"), 1);
    assert_eq!(count_graphemes("👨‍👩‍👧‍👦"), 1);
    assert_eq!(count_graphemes("🇦🇷"), 1);
    assert_eq!(count_graphemes(SPANISH_INITIAL_COPY), 24);
    assert_eq!(SPANISH_INITIAL_COPY.len(), 34);

    // 2. Hashtag detection excludes Markdown headings and URL fragments
    let hashtag_doc = concat!(
        "# Título principal\n",
        "## Subtítulo con enlace https://zonda.local/docs#seccion\n\n",
        "Texto con #diseño, #edición y (#campaña) para pruebas.\n"
    );
    assert_eq!(count_hashtags(hashtag_doc), 3);

    // 3. Hook measurement skips blank lines, ATX headings, and horizontal rules
    let hook_doc = "\n# Heading\n---\n¡Deja de hacer scroll! 🚀\nSecond line.\n";
    assert_eq!(
        measure_hook_graphemes(hook_doc),
        count_graphemes("¡Deja de hacer scroll! 🚀")
    );
    assert_eq!(
        measure_hook_graphemes("# Solo Título áéíóú\n"),
        count_graphemes("Solo Título áéíóú")
    );

    // 4. English & Spanish CTA detection
    assert!(detect_cta("## CTA\nSave this post."));
    assert!(detect_cta("## Llamada a la acción\nGuarda este video."));
    assert!(detect_cta("Comenta tu flujo favorito abajo."));
    assert!(detect_cta("Read more at [Zonda](https://example.com)."));
    assert!(!detect_cta(
        "# Notes\n\nPurely descriptive product specs without prompt.\n"
    ));

    // 5. Live guide evaluation across Ok / Warning / Overflow & exact 280-grapheme UTF-8 boundary
    let x_guide = CopyGuideItem {
        platform_id: "x-post".to_string(),
        name: "X Short Post".to_string(),
        plugin_id: "zonda.builtin.social-copy".to_string(),
        max_graphemes: 280,
        warn_at_graphemes: 240,
        hook_max_graphemes: Some(120),
        max_hashtags: Some(2),
        recommend_cta: false,
        notes: None,
        source: PluginPackSource::BuiltIn,
    };

    let ok_text = "Short launch note #zonda";
    let ok_metrics: LiveCopyGuideMetrics = evaluate_copy_guide_live(&x_guide, ok_text);
    assert_eq!(ok_metrics.platform_id, "x-post");
    assert_eq!(ok_metrics.guide_name, "X Short Post");
    assert_eq!(ok_metrics.grapheme_count, 24);
    assert_eq!(ok_metrics.utf8_byte_count, ok_text.len());
    assert_eq!(ok_metrics.limit, 280);
    assert_eq!(ok_metrics.warn_at, 240);
    assert_eq!(ok_metrics.remaining_count, 256);
    assert_eq!(ok_metrics.overflow_count, 0);
    assert_eq!(ok_metrics.status, CopyLimitStatusUi::Ok);
    assert_eq!(ok_metrics.hook_grapheme_count, 24);
    assert_eq!(ok_metrics.hook_limit, Some(120));
    assert!(!ok_metrics.hook_overflow);
    assert_eq!(ok_metrics.hashtag_count, 1);
    assert_eq!(ok_metrics.max_hashtags, Some(2));
    assert!(!ok_metrics.hashtag_overflow);
    assert!(!ok_metrics.has_cta);
    assert!(!ok_metrics.missing_cta);

    // 280 Spanish 'ñ' chars = 560 UTF-8 bytes, 280 graphemes -> Warning (at limit, NOT overflow!)
    let exact_280 = "ñ".repeat(280);
    assert_eq!(exact_280.len(), 560);
    let warn_metrics = evaluate_copy_guide_live(&x_guide, &exact_280);
    assert_eq!(warn_metrics.grapheme_count, 280);
    assert_eq!(warn_metrics.utf8_byte_count, 560);
    assert_eq!(warn_metrics.remaining_count, 0);
    assert_eq!(warn_metrics.overflow_count, 0);
    assert_eq!(warn_metrics.status, CopyLimitStatusUi::Warning);
    assert!(warn_metrics.hook_overflow);

    // 281 Spanish 'ñ' chars = 562 UTF-8 bytes, 281 graphemes -> Overflow by 1!
    let over_281 = "ñ".repeat(281);
    let over_metrics = evaluate_copy_guide_live(&x_guide, &over_281);
    assert_eq!(over_metrics.grapheme_count, 281);
    assert_eq!(over_metrics.remaining_count, 0);
    assert_eq!(over_metrics.overflow_count, 1);
    assert_eq!(over_metrics.status, CopyLimitStatusUi::Overflow);
    assert!(over_metrics.fill_ratio >= 1.0);

    // TikTok guide checks recommend_cta and hashtag overflow
    let tiktok_guide = CopyGuideItem {
        platform_id: "tiktok".to_string(),
        name: "TikTok Caption".to_string(),
        plugin_id: "zonda.builtin.social-copy".to_string(),
        max_graphemes: 2200,
        warn_at_graphemes: 1870,
        hook_max_graphemes: Some(100),
        max_hashtags: Some(3),
        recommend_cta: true,
        notes: None,
        source: PluginPackSource::BuiltIn,
    };
    let too_many_tags = "Plain caption #one #two #three #four";
    let tag_metrics = evaluate_copy_guide_live(&tiktok_guide, too_many_tags);
    assert_eq!(tag_metrics.hashtag_count, 4);
    assert_eq!(tag_metrics.max_hashtags, Some(3));
    assert!(tag_metrics.hashtag_overflow);
    assert!(!tag_metrics.has_cta);
    assert!(tag_metrics.missing_cta);
}

#[test]
fn copy_doc_editor_state_transactions_draft_sync_external_updates_and_adversarial_guards() {
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, project) = create_copy_doc_project(
        &tmp.path().join("state-studio"),
        "State Studio",
        &[
            (
                "copy-caption",
                "Hero Caption",
                "docs/caption.md",
                Some("en"),
                INITIAL_CAPTION_EN,
            ),
            (
                "copy-script",
                "Voiceover Script",
                "docs/script.md",
                Some("en"),
                INITIAL_SCRIPT_EN,
            ),
        ],
    );

    // 1. Active deliverable resolution
    assert_eq!(
        resolve_active_deliverable_id(&project, Some("deliv-social")),
        Some("deliv-social")
    );
    assert_eq!(
        resolve_active_deliverable_id(&project, Some("nonexistent")),
        Some("deliv-social")
    );
    assert_eq!(
        resolve_active_deliverable_id(&project, None),
        Some("deliv-social")
    );
    let (_, empty_proj) =
        init_project_in_dir(&tmp.path().join("empty"), "Empty", "2026-12-16T00:00:00Z")
            .expect("init empty");
    assert_eq!(resolve_active_deliverable_id(&empty_proj, None), None);

    // 2. Build ReadOnlyMirror with copy docs and sync editor state
    let mut initial_docs = BTreeMap::new();
    initial_docs.insert(
        "docs/caption.md".to_string(),
        INITIAL_CAPTION_EN.to_string(),
    );
    initial_docs.insert("docs/script.md".to_string(), INITIAL_SCRIPT_EN.to_string());
    let mut mirror = ReadOnlyMirror::from_parts_with_copy_docs(
        canonical_dir.clone(),
        1,
        project.clone(),
        initial_docs.clone(),
    );

    let mut editor = CopyDocEditorState::new();
    assert_eq!(editor.active_copy_doc_id(), None);
    assert!(!editor.is_dirty());
    assert!(
        editor.build_save_transaction("Save".to_string()).is_err(),
        "building save transaction with no active Copy Doc must fail cleanly"
    );

    let synced_text = editor.sync_with_mirror(&mirror, Some("deliv-social"), false);
    assert_eq!(synced_text.as_deref(), Some(INITIAL_CAPTION_EN));
    assert_eq!(editor.active_deliverable_id(), Some("deliv-social"));
    assert_eq!(editor.active_copy_doc_id(), Some("copy-caption"));
    assert_eq!(editor.active_copy_doc_path(), Some("docs/caption.md"));
    assert_eq!(editor.committed_content(), INITIAL_CAPTION_EN);
    assert_eq!(editor.draft_content(), INITIAL_CAPTION_EN);
    assert!(!editor.is_dirty());
    assert!(!editor.has_external_update());

    // Idempotent sync returns None
    assert_eq!(
        editor.sync_with_mirror(&mirror, Some("deliv-social"), false),
        None
    );

    // 3. Editing draft marks dirty, build_save_transaction emits UpdateCopyDoc, revert restores committed
    let edited = format!("{INITIAL_CAPTION_EN}{TYPED_SUFFIX_EN}");
    editor.set_draft_content(edited.clone());
    assert!(editor.is_dirty());
    assert_eq!(editor.draft_content(), edited);

    let save_tx = editor
        .build_save_transaction("Save caption".to_string())
        .expect("build valid save transaction");
    save_tx.validate().expect("save tx validates");
    assert_eq!(
        save_tx.commands,
        vec![ProtoCommand::UpdateCopyDoc {
            deliverable_id: "deliv-social".to_string(),
            copy_doc_id: "copy-caption".to_string(),
            content: edited.clone(),
        }]
    );

    // 4. Adversarial draft validation: oversized (> MAX_COPY_DOC_BYTES) and NUL bytes rejected before dispatch
    editor.set_draft_content("x".repeat(MAX_COPY_DOC_BYTES + 1));
    assert!(
        editor
            .build_save_transaction("Oversized save".to_string())
            .is_err(),
        "draft exceeding MAX_COPY_DOC_BYTES must be rejected before dispatch"
    );
    editor.set_draft_content("Hostile\0NUL copy".to_string());
    assert!(
        editor
            .build_save_transaction("NUL save".to_string())
            .is_err(),
        "draft containing NUL bytes must be rejected before dispatch"
    );

    // Revert restores committed content and clears dirty state
    let reverted = editor.revert_draft();
    assert_eq!(reverted, INITIAL_CAPTION_EN);
    assert!(!editor.is_dirty());

    // 5. External update while clean updates draft immediately; while dirty sets has_external_update()
    let ext_v1 = "Updated by external ACP agent V1.\n";
    let ext_tx1 = zonda_ui::daemon::TxResult {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        base_revision: 1,
        revision: 2,
        diff: zonda_proto::DocumentDiff {
            base_revision: 1,
            revision: 2,
            label: "Agent edit 1".to_string(),
            kind: zonda_proto::DiffKind::Commit,
            ops: vec![DiffOp::CopyDocUpdated {
                path: "docs/caption.md".to_string(),
                old_content: Some(INITIAL_CAPTION_EN.to_string()),
                new_content: Some(ext_v1.to_string()),
            }],
        },
    };
    assert!(mirror.apply_tx_result(&ext_tx1));
    assert_eq!(
        editor
            .sync_with_mirror(&mirror, Some("deliv-social"), false)
            .as_deref(),
        Some(ext_v1)
    );
    assert_eq!(editor.draft_content(), ext_v1);
    assert!(!editor.is_dirty());
    assert!(!editor.has_external_update());

    // Now dirty the local draft and apply a second external update
    editor.set_draft_content("Local unsaved edit".to_string());
    assert!(editor.is_dirty());
    let ext_v2 = "Updated by external ACP agent V2.\n";
    let ext_tx2 = zonda_ui::daemon::TxResult {
        project_dir: canonical_dir.to_string_lossy().into_owned(),
        base_revision: 2,
        revision: 3,
        diff: zonda_proto::DocumentDiff {
            base_revision: 2,
            revision: 3,
            label: "Agent edit 2".to_string(),
            kind: zonda_proto::DiffKind::Commit,
            ops: vec![DiffOp::CopyDocUpdated {
                path: "docs/caption.md".to_string(),
                old_content: Some(ext_v1.to_string()),
                new_content: Some(ext_v2.to_string()),
            }],
        },
    };
    assert!(mirror.apply_tx_result(&ext_tx2));
    assert_eq!(
        editor.sync_with_mirror(&mirror, Some("deliv-social"), false),
        None,
        "unsaved local draft must not be silently overwritten on external update"
    );
    assert_eq!(editor.draft_content(), "Local unsaved edit");
    assert_eq!(editor.committed_content(), ext_v2);
    assert!(editor.has_external_update());

    // Accepting external update replaces draft and clears flags
    let accepted = editor.accept_external_update();
    assert_eq!(accepted, ext_v2);
    assert_eq!(editor.draft_content(), ext_v2);
    assert!(!editor.is_dirty());
    assert!(!editor.has_external_update());

    // 6. Tab selection, platform guide selection, notices/errors, and project switch cleanup
    assert_eq!(
        editor
            .select_copy_doc(&mirror, Some("deliv-social"), "copy-script")
            .as_deref(),
        Some(INITIAL_SCRIPT_EN)
    );
    assert_eq!(editor.active_copy_doc_id(), Some("copy-script"));
    assert_eq!(editor.active_copy_doc_path(), Some("docs/script.md"));
    assert_eq!(
        editor.select_copy_doc(&mirror, Some("deliv-social"), "unknown-doc"),
        None
    );

    editor.select_platform("x-post");
    assert_eq!(editor.selected_platform_id(), "x-post");
    editor.set_status_notice(Some("Saved".to_string()));
    assert_eq!(editor.status_notice(), Some("Saved"));
    editor.set_error_message(Some("Error".to_string()));
    assert_eq!(editor.error_message(), Some("Error"));

    editor.clear_for_project_switch();
    assert_eq!(editor.active_deliverable_id(), None);
    assert_eq!(editor.active_copy_doc_id(), None);
    assert_eq!(editor.draft_content(), "");
    assert!(!editor.is_dirty());
    assert_eq!(editor.status_notice(), None);
    assert_eq!(editor.error_message(), None);

    // 7. Create Copy Doc transaction avoids path/ID collisions and rejects invalid deliverables
    let (created_doc, create_tx) = CopyDocEditorState::build_create_copy_doc_transaction(
        &project,
        &initial_docs,
        "deliv-social",
        "New Copy Doc",
        Some("es".to_string()),
        "Create Copy Doc".to_string(),
    )
    .expect("build create copy doc tx");
    create_tx.validate().expect("create tx validates");
    assert!(created_doc.path.starts_with("docs/"));
    assert!(created_doc.path.ends_with(".md"));
    assert!(!initial_docs.contains_key(&created_doc.path));
    assert_eq!(created_doc.language.as_deref(), Some("es"));
    assert!(matches!(
        create_tx.commands.as_slice(),
        [ProtoCommand::CreateCopyDoc { deliverable_id, .. }] if deliverable_id == "deliv-social"
    ));

    assert!(
        CopyDocEditorState::build_create_copy_doc_transaction(
            &project,
            &initial_docs,
            "missing-deliverable",
            "New Copy Doc",
            None,
            "Create".to_string(),
        )
        .is_err()
    );
}

#[test]
fn fluent_i18n_catalog_covers_all_copy_doc_editor_keys_in_en_and_es() {
    let mut catalog = I18nCatalog::bundled().expect("bundled en/es catalog");

    let all_required_keys = [
        "copy-doc-editor-heading",
        "copy-doc-deliverable-label",
        "copy-doc-no-deliverable",
        "copy-doc-new-btn",
        "copy-doc-new-tooltip",
        "copy-doc-default-title",
        "copy-doc-save-btn",
        "copy-doc-save-tooltip",
        "copy-doc-revert-btn",
        "copy-doc-revert-tooltip",
        "copy-doc-undo-btn",
        "copy-doc-redo-btn",
        "copy-doc-dirty-badge",
        "copy-doc-saved-badge",
        "copy-doc-saved-notice",
        "copy-doc-template-inserted-notice",
        "copy-doc-external-update-notice",
        "copy-doc-reload-external-btn",
        "copy-doc-editor-placeholder",
        "copy-doc-editor-aria-label",
        "copy-doc-guides-heading",
        "copy-doc-char-counter",
        "copy-doc-status-ok",
        "copy-doc-status-warning",
        "copy-doc-status-overflow",
        "copy-doc-remaining-detail",
        "copy-doc-overflow-detail",
        "copy-doc-hook-badge",
        "copy-doc-hook-badge-no-limit",
        "copy-doc-hashtag-badge",
        "copy-doc-hashtag-badge-no-limit",
        "copy-doc-cta-present",
        "copy-doc-cta-missing",
        "copy-doc-templates-heading",
        "copy-doc-templates-empty",
        "copy-doc-template-insert-tooltip",
        "copy-doc-tx-update",
        "copy-doc-tx-create",
        "copy-doc-template-failed",
        "copy-doc-err-no-active-doc",
        "copy-doc-err-content-too-large",
        "copy-doc-err-content-nul",
        "copy-guide-name-tiktok",
        "copy-guide-name-instagram-reels",
        "copy-guide-name-youtube-shorts",
        "copy-guide-name-linkedin",
        "copy-guide-name-instagram-carousel",
        "copy-guide-name-x-post",
        "copy-template-name-tiktok-hook-caption",
        "copy-template-name-reels-caption",
        "copy-template-name-shorts-post",
        "copy-template-name-linkedin-post",
        "copy-template-name-carousel-slides",
    ];

    for key in all_required_keys {
        let en = catalog
            .lookup_exact_locale("en", key)
            .unwrap_or_else(|| panic!("en Fluent catalog missing required key `{key}`"));
        let es = catalog
            .lookup_exact_locale("es", key)
            .unwrap_or_else(|| panic!("es Fluent catalog missing required key `{key}`"));
        assert!(!en.trim().is_empty(), "en key `{key}` must not be empty");
        assert!(!es.trim().is_empty(), "es key `{key}` must not be empty");
        assert!(
            !en.contains('\u{2068}') && !en.contains('\u{2069}'),
            "en key `{key}` leaked bidi isolate marks: {en:?}"
        );
        assert!(
            !es.contains('\u{2068}') && !es.contains('\u{2069}'),
            "es key `{key}` leaked bidi isolate marks: {es:?}"
        );
    }

    // Verify core UI labels are genuinely translated (distinct between en and es)
    for distinct_key in [
        "copy-doc-editor-heading",
        "copy-doc-new-btn",
        "copy-doc-save-btn",
        "copy-doc-revert-btn",
        "copy-doc-undo-btn",
        "copy-doc-redo-btn",
        "copy-doc-dirty-badge",
        "copy-doc-saved-badge",
        "copy-doc-guides-heading",
        "copy-doc-templates-heading",
        "copy-doc-status-overflow",
        "copy-doc-cta-present",
        "copy-doc-cta-missing",
        "copy-doc-external-update-notice",
        "copy-doc-reload-external-btn",
    ] {
        let en = catalog.lookup_for("en", distinct_key, None);
        let es = catalog.lookup_for("es", distinct_key, None);
        assert_ne!(
            en, es,
            "Fluent key `{distinct_key}` must have distinct translations in en (`{en}`) and es (`{es}`)"
        );
    }

    // Verify localized_guide_name and localized_template_name use Fluent for built-ins and fallback for custom items
    let builtin_guide = CopyGuideItem {
        platform_id: "x-post".to_string(),
        name: "X Short Post".to_string(),
        plugin_id: "zonda.builtin.social-copy".to_string(),
        max_graphemes: 280,
        warn_at_graphemes: 240,
        hook_max_graphemes: Some(120),
        max_hashtags: Some(2),
        recommend_cta: false,
        notes: None,
        source: PluginPackSource::BuiltIn,
    };
    let custom_guide = CopyGuideItem {
        platform_id: "custom-blog".to_string(),
        name: "Custom Blog Intro".to_string(),
        plugin_id: "local.pack".to_string(),
        max_graphemes: 600,
        warn_at_graphemes: 510,
        hook_max_graphemes: None,
        max_hashtags: None,
        recommend_cta: false,
        notes: None,
        source: PluginPackSource::ProjectLocal,
    };
    let builtin_tpl = CopyTemplateItem {
        id: BUILTIN_TEMPLATE_TIKTOK_ID.to_string(),
        name: "TikTok Hook & Caption".to_string(),
        platform_id: "tiktok".to_string(),
        kind: CopyTemplateKindUi::Hook,
        default_path: "docs/tiktok-caption.md".to_string(),
        default_body: "# Default\n".to_string(),
        localized_bodies: BTreeMap::new(),
        description: None,
        plugin_id: "zonda.builtin.social-copy".to_string(),
        source: PluginPackSource::BuiltIn,
    };
    let custom_tpl = CopyTemplateItem {
        id: "custom-promo".to_string(),
        name: "Custom Promo".to_string(),
        platform_id: "custom-blog".to_string(),
        kind: CopyTemplateKindUi::Post,
        default_path: "docs/promo.md".to_string(),
        default_body: "# Promo\n".to_string(),
        localized_bodies: BTreeMap::new(),
        description: None,
        plugin_id: "local.pack".to_string(),
        source: PluginPackSource::ProjectLocal,
    };

    let en_guide = localized_guide_name(&catalog, &builtin_guide);
    let en_tpl = localized_template_name(&catalog, &builtin_tpl);
    assert_eq!(
        localized_guide_name(&catalog, &custom_guide),
        "Custom Blog Intro"
    );
    assert_eq!(
        localized_template_name(&catalog, &custom_tpl),
        "Custom Promo"
    );

    catalog.set_locale("es").expect("switch to es");
    let es_guide = localized_guide_name(&catalog, &builtin_guide);
    let es_tpl = localized_template_name(&catalog, &builtin_tpl);
    assert_ne!(en_guide, es_guide);
    assert_ne!(en_tpl, es_tpl);
    assert_eq!(
        localized_guide_name(&catalog, &custom_guide),
        "Custom Blog Intro"
    );
    assert_eq!(
        localized_template_name(&catalog, &custom_tpl),
        "Custom Promo"
    );
}

#[tokio::test]
async fn daemon_live_ws_sync_copy_doc_edits_templates_time_travel_restore_and_adversarial_guards() {
    let zondad_bin = ensure_zondad_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let _guard = DaemonShutdownGuard {
        runtime_dir: runtime_dir.clone(),
    };

    let (proj_dir, _) = create_copy_doc_project(
        &projects_dir.join("copy-live"),
        "Copy Live Studio",
        &[(
            "copy-caption",
            "Hero Caption",
            "docs/caption.md",
            Some("en"),
            INITIAL_CAPTION_EN,
        )],
    );

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };

    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn zondad");

    // 1. Discover built-in Social Copy Helper guides & starter templates
    let social_catalog = conn
        .list_social_copy_catalog(Some(&proj_dir), Some(&config_dir))
        .await
        .expect("list_social_copy_catalog");
    let guide_ids: Vec<&str> = social_catalog
        .copy_guides
        .iter()
        .map(|g| g.platform_id.as_str())
        .collect();
    assert_eq!(
        guide_ids,
        CANONICAL_COPY_GUIDE_ORDER.to_vec(),
        "built-in copy guides must be returned in canonical display order"
    );
    assert_eq!(social_catalog.copy_templates.len(), 5);
    assert!(
        social_catalog
            .find_template(BUILTIN_TEMPLATE_TIKTOK_ID)
            .is_some()
    );

    // Capture Time Travel checkpoint before edits
    let checkpoint = conn
        .create_time_travel_snapshot(&proj_dir, "Before Copy Edits")
        .await
        .expect("create checkpoint");

    // 2. Connect WS + baseline ReadOnlyMirror + CopyDocEditorState
    let mut ws = conn.connect_ws(Some(&proj_dir)).await.expect("connect ws");
    let _hello = timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws hello timeout")
        .expect("ws open")
        .expect("ws hello");

    let mut mirror = ReadOnlyMirror::baseline(&conn, &proj_dir)
        .await
        .expect("baseline mirror");
    let mut editor = CopyDocEditorState::new();
    assert_eq!(
        editor
            .sync_with_mirror(&mirror, Some("deliv-social"), false)
            .as_deref(),
        Some(INITIAL_CAPTION_EN)
    );

    // 3. Instantiate Spanish TikTok template onto active copy_doc_id via DaemonConnection
    let tpl_resp = conn
        .instantiate_copy_template(
            &proj_dir,
            "deliv-social",
            BUILTIN_TEMPLATE_TIKTOK_ID,
            Some("copy-caption"),
            Some("es"),
            Some(&config_dir),
        )
        .await
        .expect("instantiate Spanish template onto copy-caption");
    assert_eq!(tpl_resp.revision, 1);

    let ws_tpl = timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws tpl timeout")
        .expect("ws open")
        .expect("ws tpl diff");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_tpl)
            .await
            .expect("reconcile tpl diff"),
        Some(MirrorSyncOutcome::Applied { revision: 1 })
    );
    let synced_es = editor
        .sync_with_mirror(&mirror, Some("deliv-social"), false)
        .expect("clean editor must receive Spanish template update live");
    assert!(synced_es.contains("¡Deja de hacer scroll!"));
    let disk_after_tpl =
        fs::read_to_string(proj_dir.join("docs/caption.md")).expect("read docs/caption.md");
    assert_eq!(disk_after_tpl, synced_es);

    // 4. Simulate external ACP agent UpdateCopyDoc while user has unsaved local edits
    editor.set_draft_content("Unsaved local human draft".to_string());
    assert!(editor.is_dirty());

    let agent_copy = "# Agent Rewrite\n\nUpdated live by ACP agent with ñ & 🚀.\n";
    let agent_tx = Transaction::single(
        "ACP Agent Copy Update",
        ProtoCommand::UpdateCopyDoc {
            deliverable_id: "deliv-social".to_string(),
            copy_doc_id: "copy-caption".to_string(),
            content: agent_copy.to_string(),
        },
    )
    .expect("agent tx");
    let agent_resp = conn
        .dispatch_tx(&proj_dir, &agent_tx)
        .await
        .expect("dispatch agent tx");
    assert_eq!(agent_resp.revision, 2);

    let ws_agent = timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws agent timeout")
        .expect("ws open")
        .expect("ws agent diff");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_agent)
            .await
            .expect("reconcile agent diff"),
        Some(MirrorSyncOutcome::Applied { revision: 2 })
    );
    assert_eq!(
        editor.sync_with_mirror(&mirror, Some("deliv-social"), false),
        None,
        "dirty human draft must stay intact on external ACP update"
    );
    assert!(editor.has_external_update());
    assert_eq!(editor.committed_content(), agent_copy);
    assert_eq!(editor.draft_content(), "Unsaved local human draft");

    // 5. Time Travel Snapshot restore reverts docs/caption.md live over WS DocumentReplaced diff
    let restore_resp = conn
        .restore_time_travel_snapshot(&proj_dir, &checkpoint.snapshot.snapshot_id)
        .await
        .expect("restore checkpoint");
    assert_eq!(restore_resp.revision, 3);

    let ws_restore = timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws restore timeout")
        .expect("ws open")
        .expect("ws restore diff");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_restore)
            .await
            .expect("reconcile restore diff"),
        Some(MirrorSyncOutcome::Applied { revision: 3 })
    );
    let restored_text = editor
        .sync_with_mirror(&mirror, Some("deliv-social"), true)
        .expect("forced restore sync must replace draft");
    assert_eq!(restored_text, INITIAL_CAPTION_EN);
    assert!(!editor.is_dirty());
    assert!(!editor.has_external_update());
    assert_eq!(
        fs::read_to_string(proj_dir.join("docs/caption.md")).expect("disk after restore"),
        INITIAL_CAPTION_EN
    );

    // 6. Adversarial client guards on list_social_copy_catalog and instantiate_copy_template
    assert!(
        conn.list_social_copy_catalog(Some(Path::new("../escape")), Some(&config_dir))
            .await
            .is_err()
    );
    assert!(
        conn.instantiate_copy_template(
            Path::new("../escape"),
            "deliv-social",
            BUILTIN_TEMPLATE_TIKTOK_ID,
            None,
            Some("en"),
            Some(&config_dir),
        )
        .await
        .is_err()
    );
    assert!(
        conn.instantiate_copy_template(
            &proj_dir,
            "../bad-deliv",
            BUILTIN_TEMPLATE_TIKTOK_ID,
            None,
            Some("en"),
            Some(&config_dir),
        )
        .await
        .is_err()
    );
    assert!(
        conn.instantiate_copy_template(
            &proj_dir,
            "deliv-social",
            "../bad-tpl",
            None,
            Some("en"),
            Some(&config_dir),
        )
        .await
        .is_err()
    );
    assert!(
        conn.instantiate_copy_template(
            &proj_dir,
            "deliv-social",
            BUILTIN_TEMPLATE_TIKTOK_ID,
            Some("../bad-doc"),
            Some("en"),
            Some(&config_dir),
        )
        .await
        .is_err()
    );

    let _ = ws.close().await;

    // 7. DaemonBridge::InstantiateCopyTemplate dispatches template creation & surfaces typed error on unknown template
    let (bridge, initial_ev) =
        DaemonBridge::start(paths, Some(proj_dir.clone()), Duration::from_secs(5));
    assert!(
        matches!(initial_ev, Some(BridgeEvent::Connected { .. })),
        "DaemonBridge must connect cleanly, got {initial_ev:?}"
    );

    let tpl_ev = bridge.send_blocking(
        BridgeCommand::InstantiateCopyTemplate {
            project_dir: proj_dir.clone(),
            deliverable_id: "deliv-social".to_string(),
            template_id: "reels-caption".to_string(),
            copy_doc_id: None,
            language: Some("en".to_string()),
        },
        Duration::from_secs(3),
    );
    match tpl_ev {
        Some(BridgeEvent::MirrorSynced { mirror, .. }) => {
            assert!(
                mirror
                    .copy_docs()
                    .values()
                    .any(|body| body.contains("Instagram Reels Caption")),
                "InstantiateCopyTemplate via DaemonBridge must create/update Copy Doc in mirror"
            );
        }
        other => panic!("expected MirrorSynced from InstantiateCopyTemplate, got {other:?}"),
    }

    let bad_tpl_ev = bridge.send_blocking(
        BridgeCommand::InstantiateCopyTemplate {
            project_dir: proj_dir.clone(),
            deliverable_id: "deliv-social".to_string(),
            template_id: "nonexistent-template-id".to_string(),
            copy_doc_id: None,
            language: Some("en".to_string()),
        },
        Duration::from_secs(3),
    );
    assert!(
        matches!(
            bad_tpl_ev,
            Some(BridgeEvent::ActionError {
                kind: BridgeActionErrorKind::InstantiateCopyTemplate,
                ..
            })
        ),
        "unknown template must yield BridgeActionErrorKind::InstantiateCopyTemplate, got {bad_tpl_ev:?}"
    );
}

fn cargo_dependency_lines(cargo_toml: &str) -> Vec<&str> {
    let mut in_deps = false;
    let mut lines = Vec::new();
    for raw_line in cargo_toml.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let section = trimmed.trim_matches(|c| c == '[' || c == ']').trim();
            in_deps = section == "dependencies"
                || section == "dev-dependencies"
                || section == "build-dependencies"
                || section.ends_with(".dependencies")
                || section.ends_with(".dev-dependencies")
                || section.ends_with(".build-dependencies")
                || section.starts_with("dependencies.")
                || section.starts_with("dev-dependencies.")
                || section.starts_with("build-dependencies.");
            if in_deps {
                lines.push(trimmed);
            }
            continue;
        }
        if in_deps {
            let without_comment = trimmed.split('#').next().unwrap_or("").trim();
            if !without_comment.is_empty() {
                lines.push(without_comment);
            }
        }
    }
    lines
}

#[test]
fn layer_firewall_and_crate_boundaries_for_copy_doc_editor() {
    let root = repo_root();

    // zonda-ui must never depend on zonda-engine or zondad
    let ui_cargo = fs::read_to_string(root.join("crates/zonda-ui/Cargo.toml"))
        .expect("read crates/zonda-ui/Cargo.toml");
    let ui_deps = cargo_dependency_lines(&ui_cargo);
    assert!(
        !ui_deps.iter().any(|line| line.contains("zonda-engine")),
        "zonda-ui must never depend on zonda-engine: {ui_deps:?}"
    );
    assert!(
        !ui_deps.iter().any(|line| line.contains("zondad")),
        "zonda-ui must never depend on zondad: {ui_deps:?}"
    );

    // Core/protocol/plugin crates must never depend on or import rune
    for crate_dir in [
        "crates/zonda-doc",
        "crates/zonda-proto",
        "crates/zonda-plugin",
    ] {
        let cargo_toml = fs::read_to_string(root.join(crate_dir).join("Cargo.toml"))
            .unwrap_or_else(|e| panic!("read {crate_dir}/Cargo.toml: {e}"));
        let crate_deps = cargo_dependency_lines(&cargo_toml);
        assert!(
            !crate_deps.iter().any(|line| line.contains("rune")),
            "{crate_dir}/Cargo.toml must never depend on rune: {crate_deps:?}"
        );
        let src_dir = root.join(crate_dir).join("src");
        for entry in fs::read_dir(&src_dir).expect("read src dir") {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                let src = fs::read_to_string(&path).expect("read rs source");
                assert!(
                    !src.contains("use rune") && !src.contains("rune::"),
                    "{} must never import rune",
                    path.display()
                );
            }
        }
    }
}

#[test]
fn headless_copy_doc_editor_en_overflow_es_templates_undo_redo_and_goldens() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_zondad_binary();
    let root = repo_root();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    fs::create_dir_all(&runtime_dir).expect("mkdir runtime");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let _daemon_guard = DaemonShutdownGuard {
        runtime_dir: runtime_dir.clone(),
    };

    let en_catalog = I18nCatalog::bundled().expect("bundled en catalog");
    let es_catalog = {
        let mut c = I18nCatalog::bundled().expect("bundled es catalog");
        c.set_locale("es").expect("switch to es");
        c
    };

    // --- Run 1a (EN): Open Copy tab, edit text, verify live counter & dirty badge, save & verify EN golden ---
    let (en_proj_dir, _) = create_copy_doc_project(
        &projects_dir.join("copy-editor-en"),
        "Copy Studio EN",
        &[
            (
                "copy-caption",
                "Launch Caption",
                "docs/caption.md",
                Some("en"),
                INITIAL_CAPTION_EN,
            ),
            (
                "copy-script",
                "Voiceover Script",
                "docs/script.md",
                Some("en"),
                INITIAL_SCRIPT_EN,
            ),
        ],
    );
    let initial_caption_graphemes = count_graphemes(INITIAL_CAPTION_EN);
    let edited_caption_graphemes = initial_caption_graphemes + count_graphemes(TYPED_SUFFIX_EN);
    let initial_script_graphemes = count_graphemes(INITIAL_SCRIPT_EN);

    let run1a_script = tmp.path().join("u5b_run1a_edit_save.json");
    fs::write(
        &run1a_script,
        format!(
            r#"[
                {{"t": 0.05, "type": "tap", "key": "chat-tab-copy", "hold": 0.02}},
                {{"t": 0.16, "type": "tap", "key": "{COPY_DOC_EDITOR_INPUT_KEY}", "hold": 0.02}},
                {{"t": 0.22, "type": "type", "text": "{TYPED_SUFFIX_EN}", "every": 0.01}},
                {{"t": 0.40, "type": "tap", "key": "{COPY_DOC_SAVE_BTN_KEY}", "hold": 0.02}}
            ]"#
        ),
    )
    .expect("write run1a script");

    let en_snap = tmp.path().join("u5b_copy_doc_editor_en.png");
    let run1a_tree_base = tmp.path().join("u5b_run1a.json");
    let run1a_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            run1a_script.to_str().expect("run1a script"),
            "--snap",
            en_snap.to_str().expect("en snap"),
            "--tree",
            run1a_tree_base.to_str().expect("run1a tree"),
            "--tree-at",
            "0.12,0.34",
            "--settle",
            "--fps",
            "120",
            "--at",
            "0.54",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            en_proj_dir.to_str().expect("en project"),
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui copy editor EN edit+save");
    let run1a_stderr = String::from_utf8_lossy(&run1a_out.stderr);
    assert!(
        run1a_out.status.success(),
        "zonda-ui copy editor EN edit+save failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run1a_out.stdout),
        run1a_stderr
    );

    let t0_open = read_tree(&tmp.path().join("u5b_run1a.0.json"));
    let t1_dirty = read_tree(&tmp.path().join("u5b_run1a.1.json"));
    let t2_saved = read_tree(&run1a_tree_base);

    for expected_key in [
        COPY_DOC_EDITOR_PANEL_KEY,
        "copy-doc-preview-list",
        "copy-doc-card-0",
        "copy-doc-card-1",
        COPY_DOC_EDITOR_INPUT_KEY,
        COPY_DOC_CHAR_COUNTER_KEY,
        COPY_DOC_LIMIT_STATUS_KEY,
        COPY_DOC_GUIDE_SELECTOR_KEY,
        COPY_DOC_TEMPLATES_SECTION_KEY,
        COPY_DOC_SAVE_BTN_KEY,
        COPY_DOC_REVERT_BTN_KEY,
        COPY_DOC_UNDO_BTN_KEY,
        COPY_DOC_REDO_BTN_KEY,
        COPY_DOC_NEW_BTN_KEY,
    ] {
        assert!(
            find_element(&t0_open, expected_key).is_some(),
            "expected element key `{expected_key}` in open Copy Doc editor tree"
        );
    }

    let initial_counter_text = element_text(&t0_open, COPY_DOC_CHAR_COUNTER_KEY);
    assert!(
        initial_counter_text.contains(&initial_caption_graphemes.to_string()),
        "initial counter must show `{initial_caption_graphemes}`, got `{initial_counter_text}`"
    );

    // Before clicking Save: live counter increments and dirty badge signals unsaved edits
    let dirty_counter_text = element_text(&t1_dirty, COPY_DOC_CHAR_COUNTER_KEY);
    assert!(
        dirty_counter_text.contains(&edited_caption_graphemes.to_string()),
        "live counter must update to `{edited_caption_graphemes}` BEFORE Save, got `{dirty_counter_text}`"
    );
    let dirty_badge_text = element_text(&t1_dirty, COPY_DOC_DIRTY_BADGE_KEY);
    assert_eq!(
        dirty_badge_text,
        en_catalog.lookup("copy-doc-dirty-badge"),
        "dirty badge must show unsaved status before Save"
    );

    // After clicking Save: counter remains updated, badge reflects saved status, and disk persisted text
    let saved_counter_text = element_text(&t2_saved, COPY_DOC_CHAR_COUNTER_KEY);
    assert!(
        saved_counter_text.contains(&edited_caption_graphemes.to_string()),
        "saved counter must show `{edited_caption_graphemes}`, got `{saved_counter_text}`"
    );
    let saved_badge_text = element_text(&t2_saved, COPY_DOC_DIRTY_BADGE_KEY);
    assert_eq!(
        saved_badge_text,
        en_catalog.lookup("copy-doc-saved-badge"),
        "status badge must transition to saved after clicking Save"
    );

    let persisted_caption =
        fs::read_to_string(en_proj_dir.join("docs/caption.md")).expect("read persisted caption.md");
    assert!(
        persisted_caption.contains("#zonda"),
        "persisted docs/caption.md must contain typed text `#zonda`, got: `{persisted_caption}`"
    );
    assert_eq!(
        count_graphemes(&persisted_caption),
        edited_caption_graphemes,
        "persisted docs/caption.md must have exact edited grapheme count"
    );

    assert_snapshot_golden(&root, "u5b_copy_doc_editor_en_golden.png", &en_snap);

    // --- Run 1b (EN): Tab switch -> Undo -> Redo -> 1-click starter template insertion ---
    let tpl_btn_key = copy_doc_template_btn_key(BUILTIN_TEMPLATE_TIKTOK_ID);
    let run1b_script = tmp.path().join("u5b_run1b_tabs_undo_redo_tpl.json");
    fs::write(
        &run1b_script,
        format!(
            r#"[
                {{"t": 0.05, "type": "tap", "key": "chat-tab-copy", "hold": 0.02}},
                {{"t": 0.14, "type": "tap", "key": "copy-doc-card-1", "hold": 0.02}},
                {{"t": 0.24, "type": "tap", "key": "copy-doc-card-0", "hold": 0.02}},
                {{"t": 0.34, "type": "tap", "key": "{COPY_DOC_UNDO_BTN_KEY}", "hold": 0.02}},
                {{"t": 0.48, "type": "tap", "key": "{COPY_DOC_REDO_BTN_KEY}", "hold": 0.02}},
                {{"t": 0.62, "type": "tap", "key": "{tpl_btn_key}", "hold": 0.02}}
            ]"#
        ),
    )
    .expect("write run1b script");

    let run1b_tree_base = tmp.path().join("u5b_run1b.json");
    let run1b_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            run1b_script.to_str().expect("run1b script"),
            "--tree",
            run1b_tree_base.to_str().expect("run1b tree"),
            "--tree-at",
            "0.20,0.42,0.56",
            "--settle",
            "--fps",
            "120",
            "--at",
            "0.78",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            en_proj_dir.to_str().expect("en project"),
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui copy editor EN tabs+undo+redo+template");
    let run1b_stderr = String::from_utf8_lossy(&run1b_out.stderr);
    assert!(
        run1b_out.status.success(),
        "zonda-ui copy editor EN tabs+undo+redo+template failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run1b_out.stdout),
        run1b_stderr
    );

    let b0_tab2 = read_tree(&tmp.path().join("u5b_run1b.0.json"));
    let b1_undone = read_tree(&tmp.path().join("u5b_run1b.1.json"));
    let b2_redone = read_tree(&tmp.path().join("u5b_run1b.2.json"));
    let _b3_tpl = read_tree(&run1b_tree_base);

    let tab2_counter = element_text(&b0_tab2, COPY_DOC_CHAR_COUNTER_KEY);
    assert!(
        tab2_counter.contains(&initial_script_graphemes.to_string()),
        "switching to copy-doc-card-1 must load docs/script.md ({initial_script_graphemes} graphemes), got `{tab2_counter}`"
    );

    let undo_counter = element_text(&b1_undone, COPY_DOC_CHAR_COUNTER_KEY);
    assert!(
        undo_counter.contains(&initial_caption_graphemes.to_string()),
        "Undo must revert docs/caption.md back to {initial_caption_graphemes} graphemes, got `{undo_counter}`"
    );

    let redo_counter = element_text(&b2_redone, COPY_DOC_CHAR_COUNTER_KEY);
    assert!(
        redo_counter.contains(&edited_caption_graphemes.to_string()),
        "Redo must re-apply docs/caption.md to {edited_caption_graphemes} graphemes, got `{redo_counter}`"
    );

    let docs_after_en_tpl = read_copy_docs(&en_proj_dir).expect("read docs after EN template");
    assert!(
        docs_after_en_tpl
            .values()
            .any(|body| body.contains("Stop scrolling") && body.contains("#zonda")),
        "1-click EN TikTok starter template must persist template body into docs/*.md, got: {docs_after_en_tpl:?}"
    );

    // --- Run 2 (EN): Overflow visual indicator (>280 graphemes on x-post 280 guide) ---
    let overflow_copy = make_overflow_copy();
    assert_eq!(count_graphemes(&overflow_copy), 295);
    assert!(overflow_copy.len() > 295);

    let (overflow_proj_dir, _) = create_copy_doc_project(
        &projects_dir.join("copy-editor-overflow"),
        "Overflow Studio",
        &[(
            "copy-overflow",
            "Long Social Post",
            "docs/caption.md",
            Some("en"),
            &overflow_copy,
        )],
    );

    let x_chip_key = copy_doc_guide_chip_key("x-post");
    let run2_script = tmp.path().join("u5b_run2_overflow.json");
    fs::write(
        &run2_script,
        format!(
            r#"[
                {{"t": 0.05, "type": "tap", "key": "chat-tab-copy", "hold": 0.02}},
                {{"t": 0.16, "type": "tap", "key": "{x_chip_key}", "hold": 0.02}}
            ]"#
        ),
    )
    .expect("write run2 script");

    let overflow_snap = tmp.path().join("u5b_copy_doc_overflow_en.png");
    let overflow_tree_path = tmp.path().join("u5b_copy_doc_overflow_en.json");
    let run2_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            run2_script.to_str().expect("run2 script"),
            "--snap",
            overflow_snap.to_str().expect("overflow snap"),
            "--tree",
            overflow_tree_path.to_str().expect("overflow tree"),
            "--fps",
            "120",
            "--at",
            "0.30",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            overflow_proj_dir.to_str().expect("overflow project"),
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui copy editor EN overflow");
    let run2_stderr = String::from_utf8_lossy(&run2_out.stderr);
    assert!(
        run2_out.status.success(),
        "zonda-ui copy editor EN overflow failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run2_out.stdout),
        run2_stderr
    );

    let overflow_tree = read_tree(&overflow_tree_path);
    let overflow_counter = element_text(&overflow_tree, COPY_DOC_CHAR_COUNTER_KEY);
    assert!(
        overflow_counter.contains("295") && overflow_counter.contains("280"),
        "overflow counter must display exact grapheme count 295 / 280, got `{overflow_counter}`"
    );
    assert_eq!(
        element_text(&overflow_tree, COPY_DOC_LIMIT_STATUS_KEY),
        en_catalog.lookup("copy-doc-status-overflow"),
        "limit status badge must indicate overflow on x-post 280 limit"
    );
    assert!(
        element_text(&overflow_tree, COPY_DOC_LIMIT_DETAIL_KEY).contains("15"),
        "limit detail must show 15 graphemes over limit, got `{}`",
        element_text(&overflow_tree, COPY_DOC_LIMIT_DETAIL_KEY)
    );
    assert!(
        find_element(&overflow_tree, COPY_DOC_LIMIT_BAR_FILL_KEY).is_some(),
        "overflow view must render progress bar fill indicator"
    );

    assert_snapshot_golden(&root, "u5b_copy_doc_overflow_en_golden.png", &overflow_snap);

    // --- Run 3 (ES): Spanish locale + UTF-8/grapheme `áéíóúñ¿¡` + 1-click Spanish starter template ---
    let (es_proj_dir, _) = create_copy_doc_project(
        &projects_dir.join("copy-editor-es"),
        "Estudio de Textos",
        &[(
            "copy-es",
            "Descripción Principal",
            "docs/caption.md",
            Some("es"),
            SPANISH_INITIAL_COPY,
        )],
    );

    let run3_script = tmp.path().join("u5b_run3_es.json");
    fs::write(
        &run3_script,
        format!(
            r#"[
                {{"t": 0.05, "type": "tap", "key": "chat-tab-copy", "hold": 0.02}},
                {{"t": 0.18, "type": "tap", "key": "{tpl_btn_key}", "hold": 0.02}}
            ]"#
        ),
    )
    .expect("write run3 script");

    let es_snap = tmp.path().join("u5b_copy_doc_editor_es.png");
    let es_tree_base = tmp.path().join("u5b_copy_doc_editor_es.json");
    let run3_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            run3_script.to_str().expect("run3 script"),
            "--snap",
            es_snap.to_str().expect("es snap"),
            "--tree",
            es_tree_base.to_str().expect("es tree"),
            "--tree-at",
            "0.12",
            "--settle",
            "--fps",
            "120",
            "--at",
            "0.34",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            es_proj_dir.to_str().expect("es project"),
            "--locale",
            "es",
        ])
        .output()
        .expect("run zonda-ui copy editor ES");
    let run3_stderr = String::from_utf8_lossy(&run3_out.stderr);
    assert!(
        run3_out.status.success(),
        "zonda-ui copy editor ES failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run3_out.stdout),
        run3_stderr
    );

    let es_t0_open = read_tree(&tmp.path().join("u5b_copy_doc_editor_es.0.json"));
    let es_t1_tpl = read_tree(&es_tree_base);

    // Initial ES tree must localize UI copy and report exact 24 graphemes (not 34 UTF-8 bytes!)
    let mut es_texts = Vec::new();
    collect_tree_strings(&es_t0_open, &mut es_texts);
    for key in [
        "copy-doc-editor-heading",
        "copy-doc-guides-heading",
        "copy-doc-templates-heading",
        "copy-doc-save-btn",
    ] {
        let expected_str = es_catalog.lookup(key);
        assert!(
            es_texts.iter().any(|t| t == &expected_str),
            "Spanish Copy Doc editor tree must localize `{key}` (`{expected_str}`), got: {es_texts:?}"
        );
    }

    let es_initial_counter = element_text(&es_t0_open, COPY_DOC_CHAR_COUNTER_KEY);
    assert!(
        es_initial_counter.contains("24") && !es_initial_counter.contains("34"),
        "Spanish counter must count 24 Unicode graphemes (NOT 34 UTF-8 bytes), got `{es_initial_counter}`"
    );

    // After 1-click Spanish starter template insertion: persisted docs/*.md contains Spanish template & counter matches graphemes
    let docs_after_es_tpl = read_copy_docs(&es_proj_dir).expect("read docs after ES template");
    let spanish_tpl_body = docs_after_es_tpl
        .values()
        .find(|body| {
            body.contains("¡Deja de hacer scroll!") && body.contains("#diseño #edición #campaña")
        })
        .unwrap_or_else(|| {
            panic!(
                "1-click ES starter template must persist Spanish body into docs/*.md, got: {docs_after_es_tpl:?}"
            )
        });
    let expected_es_tpl_graphemes = count_graphemes(spanish_tpl_body);
    assert!(
        spanish_tpl_body.len() > expected_es_tpl_graphemes,
        "Spanish template UTF-8 byte count must exceed grapheme count"
    );
    let es_tpl_counter = element_text(&es_t1_tpl, COPY_DOC_CHAR_COUNTER_KEY);
    assert!(
        es_tpl_counter.contains(&expected_es_tpl_graphemes.to_string()),
        "Spanish counter after template insert must show exact grapheme count `{expected_es_tpl_graphemes}`, got `{es_tpl_counter}`"
    );

    assert_snapshot_golden(&root, "u5b_copy_doc_editor_es_golden.png", &es_snap);

    // --- 120Hz frame-budget enforcement on local reference hardware tier ---
    if should_enforce_120hz_frame_budget() {
        for (label, stderr) in [
            ("EN Copy Doc editor edit+save", &run1a_stderr),
            ("EN Copy Doc tabs+undo+redo+template", &run1b_stderr),
            ("EN Copy Doc overflow indicator", &run2_stderr),
            ("ES Copy Doc editor & template", &run3_stderr),
        ] {
            let (over, total) = parse_over_budget_frames(stderr)
                .unwrap_or_else(|| panic!("expected Rune frame-budget summary in {label} stderr"));
            assert!(total > 0);
            assert_eq!(over, 0, "{label} had frames > 8.33 ms:\n{stderr}");
        }
    }
}
