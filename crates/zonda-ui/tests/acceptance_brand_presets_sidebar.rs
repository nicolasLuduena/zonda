use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use image::GenericImageView;
use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Page, Project, VariableId,
    VariableValue, init_project_in_dir, load_project_dir, save_project_dir,
};
use zonda_ui::brand_presets::{
    BRAND_KIT_EXT_NAMESPACE, BrandPresetsCatalog, CANONICAL_PRESET_ORDER,
    PLATFORM_PRESET_EXT_PREFIX, PluginPackSource, active_brand_kit_id, active_platform_preset_id,
    brand_kit_element_key, platform_preset_element_key, sanitize_key_segment, validate_pack_id,
};
use zonda_ui::daemon::{
    BridgeCommand, BridgeEvent, CommandArgKind, CommandArgSpec, CommandDescriptor,
    CommandRegistryResponse, DaemonBridge, DaemonConnection, DaemonPaths, MirrorSyncOutcome,
    ReadOnlyMirror,
};
use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::palette::{
    PaletteAction, PaletteState, build_palette_items, filter_palette_items,
};

const BUILTIN_BRAND_KIT_STUDIO_ID: &str = "zonda.brand.studio-ember";
const BUILTIN_BRAND_KIT_COBALT_ID: &str = "zonda.brand.cobalt-signal";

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
            if is_ci_prebuilt {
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

fn create_static_brand_project(project_dir: &Path) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Brand Studio", "2026-12-15T00:00:00Z")
            .expect("init brand studio project");

    project.compositions.insert(
        "comp-hero".to_string(),
        Composition {
            id: "comp-hero".to_string(),
            name: "Campaign Hero".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 800,
                    height: 600,
                    background: ColorRgba::from_u8(20, 24, 32, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-hero".to_string(),
        Deliverable {
            id: "deliv-hero".to_string(),
            name: "Hero Graphic".to_string(),
            composition_id: "comp-hero".to_string(),
            format: ExportFormat::Png,
            width: 800,
            height: 600,
            copy_docs: Vec::new(),
        },
    );

    let _ = save_project_dir(&canonical_dir, &project).expect("save brand studio project");
    (canonical_dir, project)
}

fn find_element<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    tree.get("elements")
        .and_then(Value::as_array)?
        .iter()
        .find(|el| el.get("key").and_then(Value::as_str) == Some(key))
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
    serde_json::from_str(&fs::read_to_string(path).expect("read tree json"))
        .expect("parse tree json")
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

/// A capture's `--settle` wait counts as frame time, so a run that checks the frame budget goes
/// without it.
fn settle_flag() -> Option<&'static str> {
    (!should_enforce_120hz_frame_budget()).then_some("--settle")
}

fn should_update_goldens() -> bool {
    std::env::var("ZONDA_UPDATE_GOLDENS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn shutdown_test_daemon(runtime_dir: &Path) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt");
    rt.block_on(async {
        if let Ok(conn) = DaemonConnection::connect_existing(runtime_dir).await {
            let _ = conn.shutdown().await;
        }
    });
}

fn sample_registry_with_brand_presets(
    active_project: Option<&str>,
    presets_enabled: bool,
) -> CommandRegistryResponse {
    let has_project = active_project.is_some();
    CommandRegistryResponse {
        schema_version: 1,
        active_project: active_project.map(str::to_string),
        commands: vec![
            CommandDescriptor {
                id: "project.create".to_string(),
                title_key: "cmd-project-create-title".to_string(),
                category_key: "cmd-category-project".to_string(),
                keywords: vec!["new".to_string(), "project".to_string()],
                shortcut: None,
                enabled: true,
                requires_project: false,
                args: vec![],
            },
            CommandDescriptor {
                id: "project.switch".to_string(),
                title_key: "cmd-project-switch-title".to_string(),
                category_key: "cmd-category-project".to_string(),
                keywords: vec!["switch".to_string(), "project".to_string()],
                shortcut: None,
                enabled: false,
                requires_project: false,
                args: vec![],
            },
            CommandDescriptor {
                id: "edit.undo".to_string(),
                title_key: "cmd-edit-undo-title".to_string(),
                category_key: "cmd-category-edit".to_string(),
                keywords: vec!["undo".to_string(), "deshacer".to_string()],
                shortcut: Some("Mod+Z".to_string()),
                enabled: false,
                requires_project: true,
                args: vec![],
            },
            CommandDescriptor {
                id: "edit.redo".to_string(),
                title_key: "cmd-edit-redo-title".to_string(),
                category_key: "cmd-category-edit".to_string(),
                keywords: vec!["redo".to_string(), "rehacer".to_string()],
                shortcut: Some("Mod+Shift+Z".to_string()),
                enabled: false,
                requires_project: true,
                args: vec![],
            },
            CommandDescriptor {
                id: "brand_kit.apply".to_string(),
                title_key: "cmd-brand-kit-apply-title".to_string(),
                category_key: "cmd-category-brand-kit".to_string(),
                keywords: vec!["brand".to_string(), "kit".to_string(), "marca".to_string()],
                shortcut: None,
                enabled: has_project,
                requires_project: true,
                args: vec![CommandArgSpec {
                    name: "brand_kit_id".to_string(),
                    label_key: "cmd-arg-brand-kit-id".to_string(),
                    kind: CommandArgKind::String,
                    required: true,
                    default_value: None,
                }],
            },
            CommandDescriptor {
                id: "brand_kit.apply.zonda.brand.studio-ember".to_string(),
                title_key: "cmd-brand-kit-apply-item".to_string(),
                category_key: "cmd-category-brand-kit".to_string(),
                keywords: vec![
                    "brand".to_string(),
                    "kit".to_string(),
                    "marca".to_string(),
                    "Zonda Studio Ember".to_string(),
                    BUILTIN_BRAND_KIT_STUDIO_ID.to_string(),
                ],
                shortcut: None,
                enabled: has_project,
                requires_project: true,
                args: vec![
                    CommandArgSpec {
                        name: "brand_kit_id".to_string(),
                        label_key: "cmd-arg-brand-kit-id".to_string(),
                        kind: CommandArgKind::String,
                        required: true,
                        default_value: Some(BUILTIN_BRAND_KIT_STUDIO_ID.to_string()),
                    },
                    CommandArgSpec {
                        name: "brand_kit_name".to_string(),
                        label_key: "cmd-arg-brand-kit-name".to_string(),
                        kind: CommandArgKind::String,
                        required: false,
                        default_value: Some("Zonda Studio Ember".to_string()),
                    },
                ],
            },
            CommandDescriptor {
                id: "brand_kit.apply.zonda.brand.cobalt-signal".to_string(),
                title_key: "cmd-brand-kit-apply-item".to_string(),
                category_key: "cmd-category-brand-kit".to_string(),
                keywords: vec![
                    "brand".to_string(),
                    "kit".to_string(),
                    "marca".to_string(),
                    "Cobalt Signal".to_string(),
                    BUILTIN_BRAND_KIT_COBALT_ID.to_string(),
                ],
                shortcut: None,
                enabled: has_project,
                requires_project: true,
                args: vec![
                    CommandArgSpec {
                        name: "brand_kit_id".to_string(),
                        label_key: "cmd-arg-brand-kit-id".to_string(),
                        kind: CommandArgKind::String,
                        required: true,
                        default_value: Some(BUILTIN_BRAND_KIT_COBALT_ID.to_string()),
                    },
                    CommandArgSpec {
                        name: "brand_kit_name".to_string(),
                        label_key: "cmd-arg-brand-kit-name".to_string(),
                        kind: CommandArgKind::String,
                        required: false,
                        default_value: Some("Cobalt Signal".to_string()),
                    },
                ],
            },
            CommandDescriptor {
                id: "platform_preset.apply".to_string(),
                title_key: "cmd-platform-preset-apply-title".to_string(),
                category_key: "cmd-category-platform-preset".to_string(),
                keywords: vec![
                    "platform".to_string(),
                    "preset".to_string(),
                    "preajuste".to_string(),
                ],
                shortcut: None,
                enabled: has_project && presets_enabled,
                requires_project: true,
                args: vec![CommandArgSpec {
                    name: "preset_id".to_string(),
                    label_key: "cmd-arg-preset-id".to_string(),
                    kind: CommandArgKind::String,
                    required: true,
                    default_value: None,
                }],
            },
            CommandDescriptor {
                id: "platform_preset.apply.9-16".to_string(),
                title_key: "cmd-platform-preset-apply-item".to_string(),
                category_key: "cmd-category-platform-preset".to_string(),
                keywords: vec![
                    "preset".to_string(),
                    "preajuste".to_string(),
                    "9:16".to_string(),
                    "Vertical Video (9:16)".to_string(),
                ],
                shortcut: None,
                enabled: has_project && presets_enabled,
                requires_project: true,
                args: vec![
                    CommandArgSpec {
                        name: "preset_id".to_string(),
                        label_key: "cmd-arg-preset-id".to_string(),
                        kind: CommandArgKind::String,
                        required: true,
                        default_value: Some("9:16".to_string()),
                    },
                    CommandArgSpec {
                        name: "preset_name".to_string(),
                        label_key: "cmd-arg-preset-name".to_string(),
                        kind: CommandArgKind::String,
                        required: false,
                        default_value: Some("Vertical Video (9:16)".to_string()),
                    },
                    CommandArgSpec {
                        name: "dimensions".to_string(),
                        label_key: "cmd-arg-preset-dimensions".to_string(),
                        kind: CommandArgKind::String,
                        required: false,
                        default_value: Some("1080x1920".to_string()),
                    },
                ],
            },
            CommandDescriptor {
                id: "platform_preset.apply.4-5".to_string(),
                title_key: "cmd-platform-preset-apply-item".to_string(),
                category_key: "cmd-category-platform-preset".to_string(),
                keywords: vec![
                    "preset".to_string(),
                    "preajuste".to_string(),
                    "4:5".to_string(),
                    "Feed Portrait (4:5)".to_string(),
                ],
                shortcut: None,
                enabled: has_project && presets_enabled,
                requires_project: true,
                args: vec![
                    CommandArgSpec {
                        name: "preset_id".to_string(),
                        label_key: "cmd-arg-preset-id".to_string(),
                        kind: CommandArgKind::String,
                        required: true,
                        default_value: Some("4:5".to_string()),
                    },
                    CommandArgSpec {
                        name: "preset_name".to_string(),
                        label_key: "cmd-arg-preset-name".to_string(),
                        kind: CommandArgKind::String,
                        required: false,
                        default_value: Some("Feed Portrait (4:5)".to_string()),
                    },
                    CommandArgSpec {
                        name: "dimensions".to_string(),
                        label_key: "cmd-arg-preset-dimensions".to_string(),
                        kind: CommandArgKind::String,
                        required: false,
                        default_value: Some("1080x1350".to_string()),
                    },
                ],
            },
            CommandDescriptor {
                id: "platform_preset.apply.1-1".to_string(),
                title_key: "cmd-platform-preset-apply-item".to_string(),
                category_key: "cmd-category-platform-preset".to_string(),
                keywords: vec![
                    "preset".to_string(),
                    "preajuste".to_string(),
                    "1:1".to_string(),
                    "Square Feed (1:1)".to_string(),
                ],
                shortcut: None,
                enabled: has_project && presets_enabled,
                requires_project: true,
                args: vec![
                    CommandArgSpec {
                        name: "preset_id".to_string(),
                        label_key: "cmd-arg-preset-id".to_string(),
                        kind: CommandArgKind::String,
                        required: true,
                        default_value: Some("1:1".to_string()),
                    },
                    CommandArgSpec {
                        name: "preset_name".to_string(),
                        label_key: "cmd-arg-preset-name".to_string(),
                        kind: CommandArgKind::String,
                        required: false,
                        default_value: Some("Square Feed (1:1)".to_string()),
                    },
                    CommandArgSpec {
                        name: "dimensions".to_string(),
                        label_key: "cmd-arg-preset-dimensions".to_string(),
                        kind: CommandArgKind::String,
                        required: false,
                        default_value: Some("1080x1080".to_string()),
                    },
                ],
            },
            CommandDescriptor {
                id: "platform_preset.apply.16-9".to_string(),
                title_key: "cmd-platform-preset-apply-item".to_string(),
                category_key: "cmd-category-platform-preset".to_string(),
                keywords: vec![
                    "preset".to_string(),
                    "preajuste".to_string(),
                    "16:9".to_string(),
                    "Widescreen (16:9)".to_string(),
                ],
                shortcut: None,
                enabled: has_project && presets_enabled,
                requires_project: true,
                args: vec![
                    CommandArgSpec {
                        name: "preset_id".to_string(),
                        label_key: "cmd-arg-preset-id".to_string(),
                        kind: CommandArgKind::String,
                        required: true,
                        default_value: Some("16:9".to_string()),
                    },
                    CommandArgSpec {
                        name: "preset_name".to_string(),
                        label_key: "cmd-arg-preset-name".to_string(),
                        kind: CommandArgKind::String,
                        required: false,
                        default_value: Some("Widescreen (16:9)".to_string()),
                    },
                    CommandArgSpec {
                        name: "dimensions".to_string(),
                        label_key: "cmd-arg-preset-dimensions".to_string(),
                        kind: CommandArgKind::String,
                        required: false,
                        default_value: Some("1920x1080".to_string()),
                    },
                ],
            },
        ],
        projects: vec![],
    }
}

#[test]
fn brand_presets_module_catalog_parsing_active_detection_and_adversarial_validation() {
    assert_eq!(BRAND_KIT_EXT_NAMESPACE, "zonda.brand_kit");
    assert_eq!(PLATFORM_PRESET_EXT_PREFIX, "zonda.platform_preset");
    assert_eq!(CANONICAL_PRESET_ORDER, ["9:16", "4:5", "1:1", "16:9"]);

    // Deterministic element key sanitization
    assert_eq!(sanitize_key_segment("9:16"), "9-16");
    assert_eq!(
        brand_kit_element_key(BUILTIN_BRAND_KIT_STUDIO_ID),
        "brand-kit-item-zonda.brand.studio-ember"
    );
    assert_eq!(
        platform_preset_element_key("9:16"),
        "platform-preset-item-9-16"
    );
    assert_eq!(
        platform_preset_element_key("4:5"),
        "platform-preset-item-4-5"
    );
    assert_eq!(
        platform_preset_element_key("1:1"),
        "platform-preset-item-1-1"
    );
    assert_eq!(
        platform_preset_element_key("16:9"),
        "platform-preset-item-16-9"
    );

    // Pack ID validation accepts canonical IDs and rejects traversal/malformed IDs
    for valid in [BUILTIN_BRAND_KIT_STUDIO_ID, "9:16", "4:5", "1:1", "16:9"] {
        assert!(
            validate_pack_id(valid).is_ok(),
            "valid pack id `{valid}` must pass validation"
        );
    }
    for invalid in [
        "",
        "   ",
        "../escape",
        "a/b",
        "a\\b",
        "bad\0id",
        "bad\nid",
        "kit..name",
    ] {
        assert!(
            validate_pack_id(invalid).is_err(),
            "malformed/traversal pack id `{invalid:?}` must be rejected"
        );
    }

    // Parse `/v1/plugins`-shaped JSON with out-of-order presets and verify canonical ordering
    let sample_json = serde_json::json!({
        "plugins": [],
        "platform_presets": [
            {
                "preset": {
                    "id": "16:9",
                    "name": "Widescreen (16:9)",
                    "aspect_ratio": "16:9",
                    "width": 1920,
                    "height": 1080,
                    "platforms": ["YouTube"]
                },
                "plugin_id": "zonda.builtin.platform-presets",
                "source": "built_in"
            },
            {
                "preset": {
                    "id": "custom-banner",
                    "name": "Custom Banner",
                    "aspect_ratio": "3:1",
                    "width": 1500,
                    "height": 500,
                    "platforms": ["Web"]
                },
                "plugin_id": "local.custom",
                "source": "project_local"
            },
            {
                "preset": {
                    "id": "9:16",
                    "name": "Vertical Video (9:16)",
                    "aspect_ratio": "9:16",
                    "width": 1080,
                    "height": 1920,
                    "platforms": ["TikTok"]
                },
                "plugin_id": "zonda.builtin.platform-presets",
                "source": "built_in"
            },
            {
                "preset": {
                    "id": "1:1",
                    "name": "Square Feed (1:1)",
                    "aspect_ratio": "1:1",
                    "width": 1080,
                    "height": 1080,
                    "platforms": ["Instagram Feed"]
                },
                "plugin_id": "zonda.builtin.platform-presets",
                "source": "built_in"
            },
            {
                "preset": {
                    "id": "4:5",
                    "name": "Feed Portrait (4:5)",
                    "aspect_ratio": "4:5",
                    "width": 1080,
                    "height": 1350,
                    "platforms": ["Instagram Feed"]
                },
                "plugin_id": "zonda.builtin.platform-presets",
                "source": "built_in"
            }
        ],
        "brand_kits": [
            {
                "brand_kit": {
                    "schema_version": 1,
                    "id": BUILTIN_BRAND_KIT_STUDIO_ID,
                    "name": "Zonda Studio Ember",
                    "version": "0.1.0",
                    "palette": {
                        "z_custom": { "r": 0.5, "g": 0.5, "b": 0.5, "a": 1.0 },
                        "accent": { "r": 0.96, "g": 0.64, "b": 0.38, "a": 1.0 },
                        "primary": { "r": 0.90, "g": 0.18, "b": 0.23, "a": 1.0 },
                        "secondary": { "r": 0.11, "g": 0.21, "b": 0.34, "a": 1.0 }
                    },
                    "typography": { "heading": "Inter", "body": "Source Sans 3" }
                },
                "plugin_id": "zonda.builtin.brand-kits",
                "source": "built_in"
            }
        ],
        "warnings": [
            { "source": "project_local", "path": "bad.json", "code": "malformed_manifest", "message": "oops" }
        ]
    });

    let catalog = BrandPresetsCatalog::from_plugins_json(&sample_json)
        .expect("parse valid plugins JSON");
    assert_eq!(catalog.warning_count, 1);
    let preset_ids: Vec<&str> = catalog
        .platform_presets
        .iter()
        .map(|p| p.id.as_str())
        .collect();
    assert_eq!(
        preset_ids,
        vec!["9:16", "4:5", "1:1", "16:9", "custom-banner"],
        "canonical 4 platform presets must sort first in 9:16, 4:5, 1:1, 16:9 order"
    );
    assert_eq!(
        catalog.platform_presets[4].source,
        PluginPackSource::ProjectLocal
    );

    // Ordered swatches prioritize primary, secondary, accent before custom tokens
    assert_eq!(catalog.brand_kits.len(), 1);
    let swatches = catalog.brand_kits[0].ordered_swatches();
    let swatch_keys: Vec<&str> = swatches.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(swatch_keys, vec!["primary", "secondary", "accent", "z_custom"]);

    // Adversarial malformed root JSON rejected cleanly without panicking
    assert!(BrandPresetsCatalog::from_plugins_json(&serde_json::json!("not-an-object")).is_err());

    // Active Brand Kit / Platform Preset detection from Project.ext (including malformed ext resilience)
    let tmp = TempDir::new().expect("tempdir");
    let (_, mut project) = create_static_brand_project(&tmp.path().join("proj"));
    assert_eq!(active_brand_kit_id(&project), None);
    assert_eq!(active_platform_preset_id(&project, "comp-hero"), None);

    // Malformed ext entries must return None without panicking
    project.ext.insert(
        BRAND_KIT_EXT_NAMESPACE.to_string(),
        serde_json::json!({ "brand_kit_id": 12345 }),
    );
    project.ext.insert(
        format!("{PLATFORM_PRESET_EXT_PREFIX}.comp-hero"),
        serde_json::json!("corrupt"),
    );
    assert_eq!(active_brand_kit_id(&project), None);
    assert_eq!(active_platform_preset_id(&project, "comp-hero"), None);

    // Valid ext entries resolve cleanly
    project.ext.insert(
        BRAND_KIT_EXT_NAMESPACE.to_string(),
        serde_json::json!({ "brand_kit_id": BUILTIN_BRAND_KIT_STUDIO_ID }),
    );
    project.ext.insert(
        format!("{PLATFORM_PRESET_EXT_PREFIX}.comp-hero"),
        serde_json::json!({ "preset_id": "9:16" }),
    );
    assert_eq!(
        active_brand_kit_id(&project).as_deref(),
        Some(BUILTIN_BRAND_KIT_STUDIO_ID)
    );
    assert_eq!(
        active_platform_preset_id(&project, "comp-hero").as_deref(),
        Some("9:16")
    );
}

#[test]
fn palette_and_fluent_i18n_localize_brand_kits_and_platform_presets_in_en_and_es() {
    let mut catalog = I18nCatalog::bundled().expect("bundled en/es catalog");

    // 1. All new U3d Fluent keys exist in both `en` and `es`, with zero bidi isolates and distinct translations
    let required_plain_keys = [
        "cmd-category-brand-kit",
        "cmd-category-platform-preset",
        "cmd-brand-kit-apply-title",
        "cmd-platform-preset-apply-title",
        "cmd-arg-brand-kit-id",
        "cmd-arg-brand-kit-name",
        "cmd-arg-preset-id",
        "cmd-arg-preset-name",
        "cmd-arg-preset-dimensions",
        "cmd-arg-composition-id",
        "brand-presets-brand-kits-heading",
        "brand-presets-platform-presets-heading",
        "brand-presets-active-badge",
        "brand-presets-reload",
        "brand-presets-reload-tooltip",
        "brand-presets-no-project",
        "brand-presets-no-composition",
        "brand-presets-empty-kits",
        "brand-presets-empty-presets",
    ];
    for key in required_plain_keys {
        let en = catalog.lookup_for("en", key, None);
        let es = catalog.lookup_for("es", key, None);
        assert_ne!(en, key, "en catalog missing Fluent key `{key}`");
        assert_ne!(es, key, "es catalog missing Fluent key `{key}`");
        assert!(
            !en.contains('\u{2068}') && !en.contains('\u{2069}'),
            "en key `{key}` leaked bidi isolates: {en:?}"
        );
        assert!(
            !es.contains('\u{2068}') && !es.contains('\u{2069}'),
            "es key `{key}` leaked bidi isolates: {es:?}"
        );
        assert_ne!(
            en, es,
            "Fluent key `{key}` should be localized differently in en (`{en}`) and es (`{es}`)"
        );
    }

    let mut name_args = FluentArgs::new();
    name_args.set("name", "Zonda Studio Ember");
    let en_kit_item = catalog.lookup_for("en", "cmd-brand-kit-apply-item", Some(&name_args));
    let es_kit_item = catalog.lookup_for("es", "cmd-brand-kit-apply-item", Some(&name_args));
    assert!(en_kit_item.contains("Zonda Studio Ember"));
    assert!(es_kit_item.contains("Zonda Studio Ember"));
    assert_ne!(en_kit_item, es_kit_item);

    let mut preset_args = FluentArgs::new();
    preset_args.set("name", "Vertical Video (9:16)");
    let en_preset_item =
        catalog.lookup_for("en", "cmd-platform-preset-apply-item", Some(&preset_args));
    let es_preset_item =
        catalog.lookup_for("es", "cmd-platform-preset-apply-item", Some(&preset_args));
    assert!(en_preset_item.contains("Vertical Video (9:16)"));
    assert!(es_preset_item.contains("Vertical Video (9:16)"));
    assert_ne!(en_preset_item, es_preset_item);

    // 2. When NO project is open, Command Palette keeps empty-workspace items clean (preserving U2b 5-row contract)
    let reg_no_proj = sample_registry_with_brand_presets(None, false);
    let no_proj_items = build_palette_items(&catalog, Some(&reg_no_proj), &[], None);
    assert!(
        !no_proj_items.iter().any(|i| matches!(
            i.action,
            PaletteAction::ApplyBrandKit { .. } | PaletteAction::ApplyPlatformPreset { .. }
        )),
        "without an active project, per-pack Brand Kit / Platform Preset rows must not bloat empty-workspace palette"
    );
    assert_eq!(
        no_proj_items.len(),
        5,
        "empty-workspace palette must keep exact 5 baseline items, got: {no_proj_items:?}"
    );

    // 3. When an active project WITH a composition IS open:
    //    Brand Kits & all 4 Platform Presets map to typed PaletteAction variants (no bare template duplicates)
    let reg_active = sample_registry_with_brand_presets(Some("/tmp/projects/brand-studio"), true);
    let en_items = build_palette_items(
        &catalog,
        Some(&reg_active),
        &[],
        Some(Path::new("/tmp/projects/brand-studio")),
    );
    assert!(
        !en_items
            .iter()
            .any(|i| i.id == "brand_kit.apply" || i.id == "platform_preset.apply"),
        "bare template command IDs must not produce duplicate rows alongside concrete per-pack items"
    );
    for expected_kit in [BUILTIN_BRAND_KIT_STUDIO_ID, BUILTIN_BRAND_KIT_COBALT_ID] {
        assert!(
            en_items.iter().any(|i| {
                i.enabled
                    && i.action
                        == PaletteAction::ApplyBrandKit {
                            brand_kit_id: expected_kit.to_string(),
                        }
            }),
            "expected enabled PaletteAction::ApplyBrandKit(`{expected_kit}`), got {en_items:?}"
        );
    }
    for expected_preset in CANONICAL_PRESET_ORDER {
        assert!(
            en_items.iter().any(|i| {
                i.enabled
                    && i.action
                        == PaletteAction::ApplyPlatformPreset {
                            preset_id: expected_preset.to_string(),
                        }
            }),
            "expected enabled PaletteAction::ApplyPlatformPreset(`{expected_preset}`), got {en_items:?}"
        );
    }
    for item in &en_items {
        assert!(!item.title.starts_with("cmd-"), "unresolved title: {}", item.title);
        assert!(
            !item.category.starts_with("cmd-"),
            "unresolved category: {}",
            item.category
        );
    }

    // Fuzzy search finds Brand Kits and Platform Presets deterministically
    let ember_matches = filter_palette_items(&en_items, "studio ember");
    assert_eq!(
        ember_matches.first().map(|m| &m.item.action),
        Some(&PaletteAction::ApplyBrandKit {
            brand_kit_id: BUILTIN_BRAND_KIT_STUDIO_ID.to_string(),
        })
    );
    let preset_matches = filter_palette_items(&en_items, "9:16");
    assert_eq!(
        preset_matches.first().map(|m| &m.item.action),
        Some(&PaletteAction::ApplyPlatformPreset {
            preset_id: "9:16".to_string(),
        })
    );

    // Spanish localization & fuzzy search
    catalog.set_locale("es").expect("switch to es");
    let es_items = build_palette_items(
        &catalog,
        Some(&reg_active),
        &[],
        Some(Path::new("/tmp/projects/brand-studio")),
    );
    let es_marca = filter_palette_items(&es_items, "marca cobalt");
    assert_eq!(
        es_marca.first().map(|m| &m.item.action),
        Some(&PaletteAction::ApplyBrandKit {
            brand_kit_id: BUILTIN_BRAND_KIT_COBALT_ID.to_string(),
        })
    );
    let es_preajuste = filter_palette_items(&es_items, "preajuste 16:9");
    assert_eq!(
        es_preajuste.first().map(|m| &m.item.action),
        Some(&PaletteAction::ApplyPlatformPreset {
            preset_id: "16:9".to_string(),
        })
    );

    // PaletteState rejects confirming a disabled Platform Preset when project has no compositions
    let reg_no_comp = sample_registry_with_brand_presets(Some("/tmp/projects/empty"), false);
    let no_comp_items = build_palette_items(
        &catalog,
        Some(&reg_no_comp),
        &[],
        Some(Path::new("/tmp/projects/empty")),
    );
    let mut state = PaletteState::new();
    state.open(no_comp_items);
    state.set_query("9:16");
    assert!(
        state.selected_item().is_some_and(|i| !i.enabled),
        "9:16 must be disabled when project has no compositions"
    );
    assert!(
        state.confirm_selected().is_none(),
        "disabled Platform Preset must not execute on confirm"
    );
}

#[tokio::test]
async fn daemon_connection_and_bridge_apply_brand_kit_and_platform_preset_with_ws_diffs_and_undo() {
    let zondad_bin = ensure_zondad_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let (proj_dir, _) = create_static_brand_project(&projects_dir.join("brand-live"));

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };

    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn zondad");

    // 1. Discover built-in Brand Kits and Platform Presets via GET /v1/plugins
    let plugins = conn
        .list_plugins(Some(&proj_dir), Some(&config_dir))
        .await
        .expect("list_plugins");
    assert!(
        plugins
            .brand_kits
            .iter()
            .any(|k| k.id == BUILTIN_BRAND_KIT_STUDIO_ID && k.palette.contains_key("primary")),
        "expected built-in Studio Ember Brand Kit with palette colors"
    );
    assert!(
        plugins
            .brand_kits
            .iter()
            .any(|k| k.id == BUILTIN_BRAND_KIT_COBALT_ID),
        "expected built-in Cobalt Signal Brand Kit"
    );
    let preset_ids: Vec<&str> = plugins
        .platform_presets
        .iter()
        .map(|p| p.id.as_str())
        .collect();
    assert_eq!(preset_ids, vec!["9:16", "4:5", "1:1", "16:9"]);

    // 2. Write a project-local Brand Kit and verify explicit reload_plugins picks it up
    let custom_dir = proj_dir.join("plugins").join("aurora");
    fs::create_dir_all(&custom_dir).expect("mkdir custom plugin");
    fs::write(
        custom_dir.join("brand-kit.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "schema_version": 1,
            "id": "project.brand.aurora",
            "name": "Aurora Studio",
            "version": "1.0.0",
            "palette": {
                "primary": "#22D3EE",
                "secondary": "#818CF8"
            },
            "typography": {
                "heading": "Inter"
            }
        }))
        .expect("serialize custom kit"),
    )
    .expect("write custom brand kit");

    let reloaded = conn
        .reload_plugins(Some(&proj_dir), Some(&config_dir))
        .await
        .expect("reload_plugins");
    let aurora = reloaded
        .brand_kits
        .iter()
        .find(|k| k.id == "project.brand.aurora")
        .expect("custom project-local Brand Kit discovered on reload");
    assert_eq!(aurora.source, PluginPackSource::ProjectLocal);

    // 3. Adversarial client-side path traversal and malformed pack-ID rejection
    assert!(
        conn.list_plugins(Some(Path::new("../escape")), Some(&config_dir))
            .await
            .is_err()
    );
    assert!(
        conn.reload_plugins(Some(Path::new("../escape")), Some(&config_dir))
            .await
            .is_err()
    );
    assert!(
        conn.apply_brand_kit(
            Path::new("../escape"),
            BUILTIN_BRAND_KIT_STUDIO_ID,
            Some(&config_dir)
        )
        .await
        .is_err()
    );
    assert!(
        conn.apply_brand_kit(&proj_dir, "../bad-kit", Some(&config_dir))
            .await
            .is_err()
    );
    assert!(
        conn.apply_platform_preset(&proj_dir, "comp-hero", "../bad-preset", Some(&config_dir))
            .await
            .is_err()
    );
    assert!(
        conn.apply_platform_preset(&proj_dir, "../bad-comp", "9:16", Some(&config_dir))
            .await
            .is_err()
    );

    // 4. Live WebSocket diff sync on ReadOnlyMirror for apply_brand_kit -> apply_platform_preset -> undo
    let mut ws = conn
        .connect_ws(Some(&proj_dir))
        .await
        .expect("connect ws");
    let _hello = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws hello timeout")
        .expect("ws open")
        .expect("hello event");

    let mut mirror = ReadOnlyMirror::baseline(&conn, &proj_dir)
        .await
        .expect("baseline mirror");
    assert_eq!(mirror.revision(), 0);

    // Apply Brand Kit -> Rev 1
    let bk_tx = conn
        .apply_brand_kit(&proj_dir, BUILTIN_BRAND_KIT_STUDIO_ID, Some(&config_dir))
        .await
        .expect("apply Studio Ember brand kit");
    assert_eq!(bk_tx.revision, 1);

    let ws_ev1 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws diff 1 timeout")
        .expect("ws open")
        .expect("ws diff 1");
    let outcome1 = mirror
        .reconcile_ws_event_detailed(&conn, &ws_ev1)
        .await
        .expect("reconcile diff 1");
    assert_eq!(outcome1, Some(MirrorSyncOutcome::Applied { revision: 1 }));
    assert_eq!(
        active_brand_kit_id(mirror.project()).as_deref(),
        Some(BUILTIN_BRAND_KIT_STUDIO_ID)
    );
    let primary_var = mirror
        .project()
        .variables
        .get(&VariableId::new("color.primary").expect("var id"))
        .expect("color.primary bound by Studio Ember");
    assert_eq!(
        primary_var.value,
        VariableValue::Color(ColorRgba::from_u8(230, 45, 58, 255))
    );

    // Apply Platform Preset 9:16 -> Rev 2
    let preset_tx = conn
        .apply_platform_preset(&proj_dir, "comp-hero", "9:16", Some(&config_dir))
        .await
        .expect("apply 9:16 preset");
    assert_eq!(preset_tx.revision, 2);

    let ws_ev2 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws diff 2 timeout")
        .expect("ws open")
        .expect("ws diff 2");
    let outcome2 = mirror
        .reconcile_ws_event_detailed(&conn, &ws_ev2)
        .await
        .expect("reconcile diff 2");
    assert_eq!(outcome2, Some(MirrorSyncOutcome::Applied { revision: 2 }));
    assert_eq!(
        active_platform_preset_id(mirror.project(), "comp-hero").as_deref(),
        Some("9:16")
    );
    let page = mirror
        .project()
        .compositions
        .get("comp-hero")
        .expect("comp-hero")
        .page("page-1")
        .expect("page-1");
    assert_eq!((page.width, page.height), (1080, 1920));

    // Undo Platform Preset -> Rev 3 (reverts to 800x600 while Brand Kit stays active)
    conn.undo(&proj_dir).await.expect("undo 9:16 preset");
    let ws_ev3 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws diff 3 timeout")
        .expect("ws open")
        .expect("ws diff 3");
    let outcome3 = mirror
        .reconcile_ws_event_detailed(&conn, &ws_ev3)
        .await
        .expect("reconcile diff 3");
    assert_eq!(outcome3, Some(MirrorSyncOutcome::Applied { revision: 3 }));
    assert_eq!(active_platform_preset_id(mirror.project(), "comp-hero"), None);
    let page_reverted = mirror
        .project()
        .compositions
        .get("comp-hero")
        .expect("comp-hero")
        .page("page-1")
        .expect("page-1");
    assert_eq!((page_reverted.width, page_reverted.height), (800, 600));
    assert_eq!(
        active_brand_kit_id(mirror.project()).as_deref(),
        Some(BUILTIN_BRAND_KIT_STUDIO_ID)
    );

    // Undo Brand Kit -> Rev 4 (removes Brand Kit ext and bound variables)
    conn.undo(&proj_dir).await.expect("undo brand kit");
    let ws_ev4 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws diff 4 timeout")
        .expect("ws open")
        .expect("ws diff 4");
    let outcome4 = mirror
        .reconcile_ws_event_detailed(&conn, &ws_ev4)
        .await
        .expect("reconcile diff 4");
    assert_eq!(outcome4, Some(MirrorSyncOutcome::Applied { revision: 4 }));
    assert_eq!(active_brand_kit_id(mirror.project()), None);
    assert!(
        !mirror
            .project()
            .variables
            .contains_key(&VariableId::new("color.primary").expect("var id"))
    );

    let _ = ws.close().await;

    // 5. DaemonBridge loads plugins_catalog on startup and dispatches ApplyBrandKit / ApplyPlatformPreset / ReloadPlugins
    let (bridge, initial) = DaemonBridge::start(
        paths,
        Some(proj_dir.clone()),
        Duration::from_secs(5),
    );
    match initial {
        Some(BridgeEvent::Connected {
            plugins_catalog: Some(cat),
            ..
        }) => {
            assert!(cat.brand_kits.iter().any(|k| k.id == BUILTIN_BRAND_KIT_STUDIO_ID));
            assert!(cat.brand_kits.iter().any(|k| k.id == "project.brand.aurora"));
            assert_eq!(cat.platform_presets.len(), 4);
        }
        other => panic!("expected Connected with populated plugins_catalog, got {other:?}"),
    }

    let reload_ev = bridge.send_blocking(BridgeCommand::ReloadPlugins, Duration::from_secs(10));
    assert!(
        matches!(reload_ev, Some(BridgeEvent::PluginsLoaded { .. })),
        "ReloadPlugins must return BridgeEvent::PluginsLoaded, got {reload_ev:?}"
    );

    let bk_ev = bridge.send_blocking(
        BridgeCommand::ApplyBrandKit {
            brand_kit_id: BUILTIN_BRAND_KIT_COBALT_ID.to_string(),
        },
        Duration::from_secs(10),
    );
    match bk_ev {
        Some(BridgeEvent::MirrorSynced { mirror, .. }) => {
            assert_eq!(
                active_brand_kit_id(mirror.project()).as_deref(),
                Some(BUILTIN_BRAND_KIT_COBALT_ID)
            );
        }
        other => panic!("ApplyBrandKit must return MirrorSynced, got {other:?}"),
    }

    let preset_ev = bridge.send_blocking(
        BridgeCommand::ApplyPlatformPreset {
            composition_id: "comp-hero".to_string(),
            preset_id: "16:9".to_string(),
        },
        Duration::from_secs(10),
    );
    match preset_ev {
        Some(BridgeEvent::MirrorSynced { mirror, .. }) => {
            assert_eq!(
                active_platform_preset_id(mirror.project(), "comp-hero").as_deref(),
                Some("16:9")
            );
            let p = mirror
                .project()
                .compositions
                .get("comp-hero")
                .expect("comp")
                .page("page-1")
                .expect("page");
            assert_eq!((p.width, p.height), (1920, 1080));
        }
        other => panic!("ApplyPlatformPreset must return MirrorSynced, got {other:?}"),
    }

    conn.shutdown().await.expect("shutdown daemon");
}

#[test]
fn headless_brand_presets_sidebar_apply_undo_palette_es_and_goldens() {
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

    let (project_dir, _) = create_static_brand_project(&projects_dir.join("brand-studio"));

    // --- Run 1: Open Brand & Presets section in Left Sidebar (en) ---
    let open_panel_script = tmp.path().join("open_brand_presets.json");
    fs::write(
        &open_panel_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "projects-switcher-trigger", "hold": 0.02},
            {"t": 0.10, "type": "tap", "key": "resource-slot-brand-presets", "hold": 0.02}
        ]"#,
    )
    .expect("write open_brand_presets script");

    let en_snap = tmp.path().join("u3d_brand_presets_en.png");
    let en_tree_path = tmp.path().join("u3d_brand_presets_en.json");
    let en_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            open_panel_script.to_str().expect("script str"),
            "--snap",
            en_snap.to_str().expect("en snap str"),
            "--tree",
            en_tree_path.to_str().expect("en tree str"),
            "--fps",
            "120",
            "--at",
            "0.22",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt str"),
            "--config-dir",
            config_dir.to_str().expect("cfg str"),
            "--projects-dir",
            projects_dir.to_str().expect("proj str"),
            "--project",
            project_dir.to_str().expect("project dir str"),
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui brand presets en");
    let en_stderr = String::from_utf8_lossy(&en_out.stderr);
    assert!(
        en_out.status.success(),
        "zonda-ui brand presets en failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&en_out.stdout),
        en_stderr
    );

    let en_tree = read_tree(&en_tree_path);
    assert_eq!(
        en_tree["warnings"],
        Value::Array(vec![]),
        "Brand & Presets (en) tree must have zero warnings, got: {}",
        en_tree["warnings"]
    );
    for expected_key in [
        "brand-presets-panel",
        "btn-reload-plugins",
        "brand-kits-section",
        "brand-kit-item-zonda.brand.studio-ember",
        "brand-kit-swatch-zonda.brand.studio-ember-0",
        "brand-kit-swatch-zonda.brand.studio-ember-1",
        "brand-kit-swatch-zonda.brand.studio-ember-2",
        "brand-kit-item-zonda.brand.cobalt-signal",
        "brand-kit-swatch-zonda.brand.cobalt-signal-0",
        "platform-presets-section",
        "platform-preset-item-9-16",
        "platform-preset-item-4-5",
        "platform-preset-item-1-1",
        "platform-preset-item-16-9",
    ] {
        assert!(
            find_element(&en_tree, expected_key).is_some(),
            "expected element key `{expected_key}` in Brand & Presets (en) tree"
        );
    }
    assert!(
        find_element(&en_tree, "brand-kit-active-badge-zonda.brand.studio-ember").is_none(),
        "no Brand Kit should have an active badge before applying one"
    );
    assert!(
        find_element(&en_tree, "platform-preset-active-badge-9-16").is_none(),
        "no Platform Preset should have an active badge before applying one"
    );
    let en_img = image::open(&en_snap).expect("open en snap");

    // --- Run 2: Open Brand & Presets section in Spanish (--locale es) ---
    let es_snap = tmp.path().join("u3d_brand_presets_es.png");
    let es_tree_path = tmp.path().join("u3d_brand_presets_es.json");
    let es_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            open_panel_script.to_str().expect("script str"),
            "--snap",
            es_snap.to_str().expect("es snap str"),
            "--tree",
            es_tree_path.to_str().expect("es tree str"),
            "--fps",
            "120",
            "--at",
            "0.22",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt str"),
            "--config-dir",
            config_dir.to_str().expect("cfg str"),
            "--projects-dir",
            projects_dir.to_str().expect("proj str"),
            "--project",
            project_dir.to_str().expect("project dir str"),
            "--locale",
            "es",
        ])
        .output()
        .expect("run zonda-ui brand presets es");
    let es_stderr = String::from_utf8_lossy(&es_out.stderr);
    assert!(
        es_out.status.success(),
        "zonda-ui brand presets es failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&es_out.stdout),
        es_stderr
    );

    let es_tree = read_tree(&es_tree_path);
    assert_eq!(
        es_tree["warnings"],
        Value::Array(vec![]),
        "Brand & Presets (es) tree must have zero warnings, got: {}",
        es_tree["warnings"]
    );
    let mut es_texts = Vec::new();
    collect_tree_strings(&es_tree, &mut es_texts);
    let es_catalog = {
        let mut c = I18nCatalog::bundled().expect("bundled catalog");
        c.set_locale("es").expect("es locale");
        c
    };
    for key in [
        "resource-section-brand-presets",
        "brand-presets-brand-kits-heading",
        "brand-presets-platform-presets-heading",
    ] {
        let expected_str = es_catalog.lookup(key);
        assert!(
            es_texts.iter().any(|t| t == &expected_str),
            "Spanish Brand & Presets tree must contain localized `{key}` (`{expected_str}`), got: {es_texts:?}"
        );
    }
    let es_img = image::open(&es_snap).expect("open es snap");

    // --- Run 3: Scripted Apply Brand Kit -> Apply 9:16 -> Apply 16:9 -> Undo (Mod+Z) -> Apply Cobalt via Command Palette ---
    let interact_script = tmp.path().join("apply_brand_and_presets.json");
    fs::write(
        &interact_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "projects-switcher-trigger", "hold": 0.02},
            {"t": 0.09, "type": "tap", "key": "resource-slot-brand-presets", "hold": 0.02},
            {"t": 0.16, "type": "tap", "key": "brand-kit-item-zonda.brand.studio-ember", "hold": 0.02},
            {"t": 0.28, "type": "tap", "key": "platform-preset-item-9-16", "hold": 0.02},
            {"t": 0.40, "type": "tap", "key": "platform-preset-item-16-9", "hold": 0.02},
            {"t": 0.52, "type": "key", "name": "z", "cmd": true},
            {"t": 0.64, "type": "key", "name": "p", "cmd": true, "shift": true},
            {"t": 0.70, "type": "type", "text": "cobalt", "every": 0.012},
            {"t": 0.80, "type": "key", "name": "Enter"}
        ]"#,
    )
    .expect("write apply_brand_and_presets script");

    let applied_snap = tmp.path().join("u3d_brand_presets_applied_en.png");
    let applied_tree_base = tmp.path().join("u3d_brand_presets_applied.json");
    let interact_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args(settle_flag())
        .args([
            "--script",
            interact_script.to_str().expect("interact script str"),
            "--snap",
            applied_snap.to_str().expect("applied snap str"),
            "--tree",
            applied_tree_base.to_str().expect("applied tree str"),
            "--tree-at",
            "0.23,0.35,0.47,0.59",
            "--fps",
            "120",
            "--at",
            "0.92",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt str"),
            "--config-dir",
            config_dir.to_str().expect("cfg str"),
            "--projects-dir",
            projects_dir.to_str().expect("proj str"),
            "--project",
            project_dir.to_str().expect("project dir str"),
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui apply brand & presets script");
    let interact_stderr = String::from_utf8_lossy(&interact_out.stderr);
    assert!(
        interact_out.status.success(),
        "zonda-ui apply brand & presets script failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&interact_out.stdout),
        interact_stderr
    );

    let t0_ember = read_tree(&tmp.path().join("u3d_brand_presets_applied.0.json"));
    let t1_916 = read_tree(&tmp.path().join("u3d_brand_presets_applied.1.json"));
    let t2_169 = read_tree(&tmp.path().join("u3d_brand_presets_applied.2.json"));
    let t3_undone = read_tree(&tmp.path().join("u3d_brand_presets_applied.3.json"));
    let t4_final = read_tree(&applied_tree_base);

    for (label, tree) in [
        ("after Studio Ember", &t0_ember),
        ("after 9:16", &t1_916),
        ("after 16:9", &t2_169),
        ("after Mod+Z undo", &t3_undone),
        ("after Command Palette Cobalt Signal", &t4_final),
    ] {
        assert_eq!(
            tree["warnings"],
            Value::Array(vec![]),
            "tree `{label}` must have zero warnings, got: {}",
            tree["warnings"]
        );
    }

    // t0: Studio Ember active badge appears
    assert!(
        find_element(&t0_ember, "brand-kit-active-badge-zonda.brand.studio-ember").is_some(),
        "clicking Studio Ember must show its active badge"
    );

    // t1: 9:16 active badge appears and canvas dimensions update to 1080 × 1920
    assert!(
        find_element(&t1_916, "platform-preset-active-badge-9-16").is_some(),
        "clicking 9:16 must show its active badge"
    );
    let mut t1_texts = Vec::new();
    collect_tree_strings(&t1_916, &mut t1_texts);
    assert!(
        t1_texts.iter().any(|t| t == "1080 × 1920"),
        "applying 9:16 must update canvas dimensions pill to `1080 × 1920`, got: {t1_texts:?}"
    );

    // t2: 16:9 active badge replaces 9:16 and canvas dimensions update to 1920 × 1080
    assert!(
        find_element(&t2_169, "platform-preset-active-badge-16-9").is_some(),
        "clicking 16:9 must show its active badge"
    );
    assert!(
        find_element(&t2_169, "platform-preset-active-badge-9-16").is_none(),
        "switching to 16:9 must clear 9:16 active badge"
    );
    let mut t2_texts = Vec::new();
    collect_tree_strings(&t2_169, &mut t2_texts);
    assert!(
        t2_texts.iter().any(|t| t == "1920 × 1080"),
        "applying 16:9 must update canvas dimensions pill to `1920 × 1080`, got: {t2_texts:?}"
    );

    // t3: Mod+Z Undo reverts 16:9 back to 9:16 (1080 × 1920)
    assert!(
        find_element(&t3_undone, "platform-preset-active-badge-9-16").is_some(),
        "Mod+Z Undo must restore 9:16 active badge"
    );
    assert!(
        find_element(&t3_undone, "platform-preset-active-badge-16-9").is_none(),
        "Mod+Z Undo must clear 16:9 active badge"
    );
    let mut t3_texts = Vec::new();
    collect_tree_strings(&t3_undone, &mut t3_texts);
    assert!(
        t3_texts.iter().any(|t| t == "1080 × 1920"),
        "Mod+Z Undo must restore canvas dimensions pill to `1080 × 1920`, got: {t3_texts:?}"
    );

    // t4: Command Palette applied Cobalt Signal live over WebSocket diffs and closed cleanly
    assert!(
        find_element(&t4_final, "command-palette-dialog").is_none(),
        "Command Palette must close after executing Cobalt Signal Brand Kit"
    );
    assert!(
        find_element(&t4_final, "brand-kit-active-badge-zonda.brand.cobalt-signal").is_some(),
        "executing Cobalt Signal via Command Palette must move active badge to Cobalt Signal"
    );
    assert!(
        find_element(&t4_final, "brand-kit-active-badge-zonda.brand.studio-ember").is_none(),
        "Studio Ember active badge must clear after switching to Cobalt Signal"
    );
    assert!(
        find_element(&t4_final, "platform-preset-active-badge-9-16").is_some(),
        "9:16 Platform Preset active badge must remain active after Brand Kit switch"
    );

    // Verify zonda.json on disk persisted the exact Brand Kit Variables + Platform Preset dimensions
    let (_, persisted) = load_project_dir(&project_dir).expect("load persisted zonda.json");
    assert_eq!(
        active_brand_kit_id(&persisted).as_deref(),
        Some(BUILTIN_BRAND_KIT_COBALT_ID)
    );
    let primary_var = persisted
        .variables
        .get(&VariableId::new("color.primary").expect("color.primary id"))
        .expect("color.primary persisted in zonda.json");
    assert_eq!(
        primary_var.value,
        VariableValue::Color(ColorRgba::from_u8(30, 88, 245, 255)),
        "color.primary must hold Cobalt Signal primary color"
    );
    assert_eq!(
        active_platform_preset_id(&persisted, "comp-hero").as_deref(),
        Some("9:16")
    );
    let persisted_page = persisted
        .compositions
        .get("comp-hero")
        .expect("comp-hero")
        .page("page-1")
        .expect("page-1");
    assert_eq!((persisted_page.width, persisted_page.height), (1080, 1920));

    let applied_img = image::open(&applied_snap).expect("open applied snap");

    // --- Verify (or generate when ZONDA_UPDATE_GOLDENS=1) all three U3d snapshot goldens ---
    let golden_checks = [
        ("u3d_brand_presets_en_golden.png", &en_snap, &en_img),
        ("u3d_brand_presets_es_golden.png", &es_snap, &es_img),
        (
            "u3d_brand_presets_applied_en_golden.png",
            &applied_snap,
            &applied_img,
        ),
    ];
    for (golden_name, actual_path, actual_img) in golden_checks {
        let golden_path = root.join("tests").join("snapshots").join(golden_name);
        if should_update_goldens() {
            fs::copy(actual_path, &golden_path).expect("write U3d snapshot golden");
        }
        assert!(
            golden_path.is_file(),
            "missing snapshot golden at {}",
            golden_path.display()
        );
        let golden_img = image::open(&golden_path).expect("open golden png");
        let (psnr, max_delta) = compute_psnr_and_max_delta(actual_img, &golden_img);
        assert!(
            max_delta <= 2 || psnr >= 45.0,
            "snapshot `{golden_name}` drifted from golden: max_delta={max_delta}, psnr={psnr:.2} dB"
        );
    }

    if should_enforce_120hz_frame_budget() {
        for (label, stderr) in [
            ("EN Brand & Presets", &en_stderr),
            ("ES Brand & Presets", &es_stderr),
            ("Apply Brand Kit & Platform Presets", &interact_stderr),
        ] {
            let (over, total) = parse_over_budget_frames(stderr)
                .unwrap_or_else(|| panic!("expected Rune frame-budget summary in {label} stderr"));
            assert!(total > 0);
            assert_eq!(over, 0, "{label} had frames > 8.33 ms:\n{stderr}");
        }
    }

    shutdown_test_daemon(&runtime_dir);
}
