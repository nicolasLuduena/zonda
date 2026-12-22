use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use image::GenericImageView;
use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Page, Project,
    init_project_in_dir, save_project_dir,
};
use zonda_ui::chat::ActiveSkillBadge;
use zonda_ui::daemon::{
    BridgeActionErrorKind, BridgeCommand, BridgeEvent, CommandDescriptor, CommandRegistryResponse,
    DaemonBridge, DaemonConnection, DaemonPaths, DiscoveryRecord,
};
use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::palette::{
    PaletteAction, PaletteState, build_palette_items, filter_palette_items,
};
use zonda_ui::skills::{
    MAX_CATALOG_SKILLS, MAX_SKILL_ID_LEN, PALETTE_CMD_RELOAD_PLUGINS_ID, SkillItem,
    SkillLocalizedMeta, SkillProvenance, SkillToggleScope, SkillsCatalog, SkillsPanelState,
    allocate_unique_skill_key_segments, sanitize_skill_key_segment, skill_item_element_key,
    skill_source_badge_element_key, skill_toggle_element_key, validate_skill_id,
};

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

fn create_static_skills_project(project_dir: &Path) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Skills Studio", "2026-12-15T00:00:00Z")
            .expect("init skills studio project");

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

    let _ = save_project_dir(&canonical_dir, &project).expect("save skills studio project");
    (canonical_dir, project)
}

fn write_skill_md(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create skill parent dir");
    }
    fs::write(path, content).expect("write skill file");
}

fn find_element<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    tree.get("elements")
        .and_then(Value::as_array)?
        .iter()
        .find(|el| el.get("key").and_then(Value::as_str) == Some(key))
}

fn element_rect(tree: &Value, key: &str) -> [f64; 4] {
    let el = find_element(tree, key)
        .unwrap_or_else(|| panic!("expected element with key `{key}` in tree JSON"));
    let arr = el
        .get("rect")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("element `{key}` missing rect array"));
    assert_eq!(arr.len(), 4);
    [
        arr[0].as_f64().expect("rect x"),
        arr[1].as_f64().expect("rect y"),
        arr[2].as_f64().expect("rect w"),
        arr[3].as_f64().expect("rect h"),
    ]
}

fn element_all_texts(tree: &Value, key: &str) -> Vec<String> {
    let el = find_element(tree, key)
        .unwrap_or_else(|| panic!("expected element with key `{key}` in tree JSON"));
    let mut texts = Vec::new();
    for field in ["text", "label", "help", "value"] {
        if let Some(s) = el.get(field).and_then(Value::as_str)
            && !s.is_empty()
        {
            texts.push(s.to_string());
        }
    }

    let outer = element_rect(tree, key);
    if let Some(elements) = tree.get("elements").and_then(Value::as_array) {
        for child in elements {
            let Some(t) = child.get("text").and_then(Value::as_str) else {
                continue;
            };
            if t.is_empty() {
                continue;
            }
            let Some(arr) = child.get("rect").and_then(Value::as_array) else {
                continue;
            };
            if arr.len() != 4 {
                continue;
            }
            let (Some(x), Some(y), Some(w), Some(h)) = (
                arr[0].as_f64(),
                arr[1].as_f64(),
                arr[2].as_f64(),
                arr[3].as_f64(),
            ) else {
                continue;
            };
            let cx = x + w * 0.5;
            let cy = y + h * 0.5;
            if cx >= outer[0] - 0.5
                && cx <= outer[0] + outer[2] + 0.5
                && cy >= outer[1] - 0.5
                && cy <= outer[1] + outer[3] + 0.5
            {
                texts.push(t.to_string());
            }
        }
    }
    texts
}

fn assert_element_contains_text(tree: &Value, key: &str, expected: &str, context: &str) {
    let texts = element_all_texts(tree, key);
    assert!(
        texts.iter().any(|t| t == expected || t.contains(expected)),
        "{context}: element `{key}` must contain `{expected}`, got texts: {texts:?}"
    );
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

fn should_update_goldens() -> bool {
    std::env::var("ZONDA_UPDATE_GOLDENS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn sample_registry_with_plugins_reload(active_project: Option<&str>) -> CommandRegistryResponse {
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
                id: PALETTE_CMD_RELOAD_PLUGINS_ID.to_string(),
                title_key: "cmd-plugins-reload-title".to_string(),
                category_key: "cmd-category-plugins".to_string(),
                keywords: vec![
                    "reload".to_string(),
                    "plugins".to_string(),
                    "skills".to_string(),
                    "recargar".to_string(),
                    "habilidades".to_string(),
                ],
                shortcut: None,
                enabled: true,
                requires_project: false,
                args: vec![],
            },
        ],
        projects: vec![],
    }
}

fn make_sample_skill(
    id: &str,
    name: &str,
    source: SkillProvenance,
    enabled: bool,
) -> SkillItem {
    SkillItem {
        id: id.to_string(),
        name: name.to_string(),
        description: Some(format!("Description for {name}")),
        source,
        enabled,
        disabled_by_global: !enabled,
        disabled_by_project: None,
        localized: BTreeMap::new(),
    }
}

#[test]
fn skills_module_catalog_parsing_localization_validation_and_state_machine() {
    assert_eq!(PALETTE_CMD_RELOAD_PLUGINS_ID, "plugins.reload");
    assert_eq!(MAX_CATALOG_SKILLS, 256);
    assert_eq!(MAX_SKILL_ID_LEN, 128);

    // 1. Provenance & scope Fluent key mappings
    assert_eq!(SkillProvenance::Builtin.badge_key(), "skills-source-builtin");
    assert_eq!(SkillProvenance::Global.badge_key(), "skills-source-global");
    assert_eq!(SkillProvenance::Project.badge_key(), "skills-source-project");

    assert_eq!(SkillToggleScope::default(), SkillToggleScope::Global);
    assert_eq!(SkillToggleScope::Global.label_key(), "skills-scope-global");
    assert_eq!(SkillToggleScope::Project.label_key(), "skills-scope-project");

    // 2. Deterministic element keys, collision-free segments, and skill ID validation
    assert_eq!(sanitize_skill_key_segment("hook-writer"), "hook-writer");
    assert_eq!(skill_item_element_key("hook-writer"), "skill-item-hook-writer");
    assert_eq!(
        skill_toggle_element_key("hook-writer"),
        "skill-toggle-hook-writer"
    );
    assert_eq!(
        skill_source_badge_element_key("hook-writer"),
        "skill-source-hook-writer"
    );
    let sanitized_unsafe = sanitize_skill_key_segment("pack:my/skill name");
    assert!(!sanitized_unsafe.is_empty());
    assert!(!sanitized_unsafe.contains(':'));
    assert!(!sanitized_unsafe.contains('/'));
    assert!(!sanitized_unsafe.contains(' '));

    let clean_segments = allocate_unique_skill_key_segments(&["hook-writer", "repurposer"]);
    assert_eq!(clean_segments, vec!["hook-writer", "repurposer"]);

    let colliding_segments =
        allocate_unique_skill_key_segments(&["team:qa", "team/qa", "team qa"]);
    assert_eq!(colliding_segments.len(), 3);
    let unique_set: HashSet<&str> = colliding_segments.iter().map(String::as_str).collect();
    assert_eq!(
        unique_set.len(),
        3,
        "colliding skill IDs must allocate unique key segments, got: {colliding_segments:?}"
    );

    let max_len_id = "a".repeat(MAX_SKILL_ID_LEN);
    let over_len_id = "a".repeat(MAX_SKILL_ID_LEN + 1);
    for valid in [
        "hook-writer",
        "repurposer",
        "ad-variant-matrix",
        "visual-brand-qa",
        "launch-checklist",
        max_len_id.as_str(),
    ] {
        assert!(
            validate_skill_id(valid).is_ok(),
            "valid skill id `{valid}` must pass validation"
        );
    }
    for invalid in [
        "",
        "   ",
        "../escape",
        "a/b",
        "a\\b",
        "bad..id",
        ".hidden",
        "trailing.",
        "bad id",
        "bad\0id",
        "bad\nid",
        over_len_id.as_str(),
    ] {
        assert!(
            validate_skill_id(invalid).is_err(),
            "malformed/traversal skill id `{invalid:?}` must be rejected"
        );
    }

    // 3. BCP-47 localization resolution on SkillItem (exact -> primary subtag -> fallback)
    let mut localized = BTreeMap::new();
    localized.insert(
        "en".to_string(),
        SkillLocalizedMeta {
            name: "Hook Writer".to_string(),
            description: Some("Crafts scroll-stopping hooks.".to_string()),
        },
    );
    localized.insert(
        "es".to_string(),
        SkillLocalizedMeta {
            name: "Redactor de Ganchos".to_string(),
            description: Some("Crea ganchos de apertura.".to_string()),
        },
    );
    let bilingual_item = SkillItem {
        id: "hook-writer".to_string(),
        name: "Hook Writer".to_string(),
        description: Some("Crafts scroll-stopping hooks.".to_string()),
        source: SkillProvenance::Builtin,
        enabled: true,
        disabled_by_global: false,
        disabled_by_project: None,
        localized,
    };
    assert_eq!(bilingual_item.localized_name("en"), "Hook Writer");
    assert_eq!(bilingual_item.localized_name("es"), "Redactor de Ganchos");
    assert_eq!(
        bilingual_item.localized_name("es-AR"),
        "Redactor de Ganchos"
    );
    assert_eq!(bilingual_item.localized_name("fr"), "Hook Writer");
    assert_eq!(
        bilingual_item.localized_description("es"),
        Some("Crea ganchos de apertura.")
    );
    assert_eq!(
        bilingual_item.localized_description("es-MX"),
        Some("Crea ganchos de apertura.")
    );
    assert_eq!(
        bilingual_item.localized_description("en"),
        Some("Crafts scroll-stopping hooks.")
    );

    let single_file_override = make_sample_skill(
        "repurposer",
        "Global Repurposer Studio",
        SkillProvenance::Global,
        true,
    );
    assert_eq!(
        single_file_override.localized_name("es"),
        "Global Repurposer Studio"
    );

    // 4. SkillsCatalog::from_skills_json parsing, active_badges, and adversarial resilience
    let sample_json = serde_json::json!({
        "skills": [
            {
                "skill": {
                    "id": "visual-brand-qa",
                    "name": "Project Visual QA Override",
                    "description": "Project checklist",
                    "body": "Audit frames.",
                    "raw_markdown": "# Audit"
                },
                "source": "project",
                "enabled": true,
                "disabled_by_global": false,
                "disabled_by_project": null
            },
            {
                "skill": {
                    "id": "hook-writer",
                    "name": "Hook Writer",
                    "description": "English desc",
                    "body": "Write hooks.",
                    "raw_markdown": "# Hook",
                    "localized": {
                        "en": {
                            "name": "Hook Writer",
                            "description": "English desc",
                            "body": "Write hooks.",
                            "raw_markdown": "# Hook"
                        },
                        "es": {
                            "name": "Redactor de Ganchos",
                            "description": "Descripcion en espanol",
                            "body": "Escribe ganchos.",
                            "raw_markdown": "# Ganchos"
                        }
                    }
                },
                "source": "builtin",
                "enabled": true,
                "disabled_by_global": false,
                "disabled_by_project": null
            },
            {
                "skill": {
                    "id": "repurposer",
                    "name": "Global Repurposer",
                    "description": "Global workflow",
                    "body": "Repurpose clips.",
                    "raw_markdown": "# Repurposer"
                },
                "source": "global",
                "enabled": false,
                "disabled_by_global": true,
                "disabled_by_project": null
            },
            {
                "skill": {
                    "id": "../escape",
                    "name": "Malicious",
                    "body": "No",
                    "raw_markdown": "No"
                },
                "source": "project",
                "enabled": true,
                "disabled_by_global": false,
                "disabled_by_project": null
            }
        ],
        "warnings": [
            { "source": "project_local", "path": "bad.md", "code": "invalid_skill", "message": "rejected" }
        ]
    });

    let catalog = SkillsCatalog::from_skills_json(&sample_json).expect("parse valid skills json");
    assert_eq!(catalog.warning_count, 1);
    assert_eq!(
        catalog.skills.len(),
        3,
        "malformed traversal skill entry must be skipped while keeping all 3 valid skills"
    );
    let hw = catalog
        .skills
        .iter()
        .find(|s| s.id == "hook-writer")
        .expect("hook-writer");
    assert_eq!(hw.source, SkillProvenance::Builtin);
    assert!(hw.enabled);
    assert_eq!(hw.localized_name("es"), "Redactor de Ganchos");

    let rep = catalog
        .skills
        .iter()
        .find(|s| s.id == "repurposer")
        .expect("repurposer");
    assert_eq!(rep.source, SkillProvenance::Global);
    assert!(!rep.enabled);
    assert!(rep.disabled_by_global);

    let qa = catalog
        .skills
        .iter()
        .find(|s| s.id == "visual-brand-qa")
        .expect("visual-brand-qa");
    assert_eq!(qa.source, SkillProvenance::Project);
    assert!(qa.enabled);

    // Active badges exclude disabled `repurposer` and localize built-in names
    let es_badges: Vec<ActiveSkillBadge> = catalog.active_badges("es");
    assert_eq!(es_badges.len(), 2);
    assert!(
        es_badges
            .iter()
            .any(|b| b.id == "hook-writer" && b.name == "Redactor de Ganchos")
    );
    assert!(
        es_badges
            .iter()
            .any(|b| b.id == "visual-brand-qa" && b.name == "Project Visual QA Override")
    );
    assert!(!es_badges.iter().any(|b| b.id == "repurposer"));

    // Adversarial non-object root / non-array skills rejected without panic
    assert!(SkillsCatalog::from_skills_json(&serde_json::json!("not-an-object")).is_err());
    assert!(SkillsCatalog::from_skills_json(&serde_json::json!(null)).is_err());
    assert!(SkillsCatalog::from_skills_json(&serde_json::json!({ "skills": "bad" })).is_err());

    // Oversized catalog bounded to MAX_CATALOG_SKILLS
    let many_entries: Vec<Value> = (0..(MAX_CATALOG_SKILLS + 24))
        .map(|i| {
            serde_json::json!({
                "skill": {
                    "id": format!("skill-{i:04}"),
                    "name": format!("Skill {i}"),
                    "body": "Body",
                    "raw_markdown": "# Body"
                },
                "source": "project",
                "enabled": true,
                "disabled_by_global": false,
                "disabled_by_project": null
            })
        })
        .collect();
    let bounded_catalog = SkillsCatalog::from_skills_json(&serde_json::json!({
        "skills": many_entries,
        "warnings": []
    }))
    .expect("oversized catalog must truncate cleanly within bounds");
    assert!(
        bounded_catalog.skills.len() <= MAX_CATALOG_SKILLS,
        "catalog must cap entries at MAX_CATALOG_SKILLS ({MAX_CATALOG_SKILLS}), got {}",
        bounded_catalog.skills.len()
    );

    // 5. SkillsPanelState generation guards, scope fallback, and project-switch isolation
    let mut state = SkillsPanelState::new();
    assert!(state.skills().is_empty());
    assert_eq!(state.warning_count(), 0);
    assert_eq!(state.toggle_scope(), SkillToggleScope::Global);
    assert!(!state.is_reload_in_flight());
    assert!(!state.is_toggle_pending("hook-writer"));
    assert_eq!(state.generation(), 0);
    assert!(state.active_project_dir().is_none());
    assert!(state.status_notice().is_none());
    assert!(state.error_message().is_none());

    // Project scope cannot be selected without an active project
    state.set_toggle_scope(SkillToggleScope::Project, false);
    assert_eq!(state.toggle_scope(), SkillToggleScope::Global);
    assert_eq!(
        state.effective_toggle_scope("hook-writer", false),
        SkillToggleScope::Global
    );

    let proj_a = Path::new("/tmp/zonda/project-a");
    let proj_b = Path::new("/tmp/zonda/project-b");
    state.reset_for_project_switch(Some(proj_a.to_path_buf()));
    assert_eq!(state.active_project_dir(), Some(proj_a));

    state.set_toggle_scope(SkillToggleScope::Project, true);
    assert_eq!(state.toggle_scope(), SkillToggleScope::Project);
    assert_eq!(
        state.effective_toggle_scope("hook-writer", true),
        SkillToggleScope::Project
    );
    assert_eq!(
        state.effective_toggle_scope("hook-writer", false),
        SkillToggleScope::Global
    );
    state.set_toggle_scope(SkillToggleScope::Global, true);
    assert_eq!(state.toggle_scope(), SkillToggleScope::Global);

    // Reload deduplication and generation matching
    let gen1 = state.begin_reload().expect("first reload starts");
    assert!(state.is_reload_in_flight());
    assert!(
        state.begin_reload().is_none(),
        "duplicate reload while in flight must be rejected"
    );

    // Wrong project response rejected
    assert!(
        !state.apply_catalog(Some(proj_b), Some(gen1), catalog.clone()),
        "catalog for non-active project must be rejected"
    );
    assert!(state.is_reload_in_flight());

    // Matching project & generation applied
    assert!(state.apply_catalog(Some(proj_a), Some(gen1), catalog.clone()));
    assert!(!state.is_reload_in_flight());
    assert_eq!(state.skills().len(), 3);
    assert_eq!(state.warning_count(), 1);

    // Stale generation rejected after newer reload starts
    let gen2 = state.begin_reload().expect("second reload starts");
    assert!(gen2 > gen1);
    let empty_cat = SkillsCatalog {
        skills: vec![],
        warning_count: 0,
    };
    assert!(
        !state.apply_catalog(Some(proj_a), Some(gen1), empty_cat.clone()),
        "stale request_gen must not overwrite newer state"
    );
    assert!(state.apply_catalog(Some(proj_a), Some(gen2), catalog.clone()));

    // Toggle deduplication and stale-result rejection
    let t_gen1 = state
        .begin_toggle("hook-writer")
        .expect("start hook-writer toggle");
    assert!(state.is_toggle_pending("hook-writer"));
    assert!(
        state.begin_toggle("hook-writer").is_none(),
        "duplicate in-flight toggle for same skill must be rejected"
    );
    assert!(
        !state.apply_toggle_result(Some(proj_b), t_gen1, "hook-writer", empty_cat.clone()),
        "toggle result for wrong project must be rejected"
    );
    let toggled_cat = SkillsCatalog {
        skills: vec![make_sample_skill(
            "hook-writer",
            "Hook Writer",
            SkillProvenance::Builtin,
            false,
        )],
        warning_count: 0,
    };
    assert!(state.apply_toggle_result(Some(proj_a), t_gen1, "hook-writer", toggled_cat));
    assert!(!state.is_toggle_pending("hook-writer"));
    assert_eq!(state.skills().len(), 1);
    assert!(!state.skills()[0].enabled);

    // Project switch invalidates prior project's state and pending operations
    let t_gen_old = state
        .begin_toggle("hook-writer")
        .expect("start toggle before project switch");
    state.reset_for_project_switch(Some(proj_b.to_path_buf()));
    assert_eq!(state.active_project_dir(), Some(proj_b));
    assert!(state.skills().is_empty());
    assert!(!state.is_toggle_pending("hook-writer"));
    assert!(!state.apply_toggle_result(Some(proj_a), t_gen_old, "hook-writer", catalog.clone()));

    // Unsolicited push (`request_gen: None`) applies when project matches
    assert!(state.apply_catalog(Some(proj_b), None, catalog));
    assert_eq!(state.skills().len(), 3);

    // Disconnect clears transient state
    let _ = state.begin_reload();
    state.reset_for_disconnect();
    assert!(!state.is_reload_in_flight());
    assert!(!state.is_toggle_pending("hook-writer"));
}

#[test]
fn fluent_i18n_and_command_palette_localize_skills_and_plugins_reload_in_en_and_es() {
    let mut catalog = I18nCatalog::bundled().expect("bundled en/es catalog");

    // 1. Exact provenance badge translations required in en & es
    assert_eq!(
        catalog.lookup_for("en", "skills-source-builtin", None),
        "Built-in"
    );
    assert_eq!(
        catalog.lookup_for("en", "skills-source-global", None),
        "Global"
    );
    assert_eq!(
        catalog.lookup_for("en", "skills-source-project", None),
        "Project override"
    );
    assert_eq!(
        catalog.lookup_for("es", "skills-source-builtin", None),
        "Integrada"
    );
    assert_eq!(
        catalog.lookup_for("es", "skills-source-global", None),
        "Global"
    );
    assert_eq!(
        catalog.lookup_for("es", "skills-source-project", None),
        "Override de proyecto"
    );

    // 2. Lockstep parity across all 28 U3e Fluent keys in en & es (no missing keys, no bidi isolates)
    let plain_distinct_keys = [
        "cmd-category-plugins",
        "cmd-plugins-reload-title",
        "skills-panel-heading",
        "skills-reload-btn",
        "skills-reloading-btn",
        "skills-reload-tooltip",
        "skills-scope-project",
        "skills-scope-global-tooltip",
        "skills-scope-project-tooltip",
        "skills-source-builtin",
        "skills-source-project",
        "skills-toggle-enabled",
        "skills-toggle-disabled",
        "skills-toggle-pending",
        "skills-empty",
        "skills-err-id-bounds",
        "skills-err-id-traversal",
        "skills-err-id-charset",
        "skills-err-no-active-project",
        "skills-err-disconnected",
    ];
    for key in plain_distinct_keys {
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

    // Cognate keys ("Global") must exist in both catalogs without bidi isolates
    for cognate_key in ["skills-scope-global", "skills-source-global"] {
        let en = catalog.lookup_for("en", cognate_key, None);
        let es = catalog.lookup_for("es", cognate_key, None);
        assert_ne!(en, cognate_key, "en missing `{cognate_key}`");
        assert_ne!(es, cognate_key, "es missing `{cognate_key}`");
        assert!(!en.contains('\u{2068}') && !en.contains('\u{2069}'));
        assert!(!es.contains('\u{2068}') && !es.contains('\u{2069}'));
    }

    // Parameterized keys (tooltips, notices, counts, error messages)
    let mut name_args = FluentArgs::new();
    name_args.set("name", "Hook Writer");
    for key in ["skills-toggle-disable-tooltip", "skills-toggle-enable-tooltip"] {
        let en = catalog.lookup_for("en", key, Some(&name_args));
        let es = catalog.lookup_for("es", key, Some(&name_args));
        assert_ne!(en, key, "en missing `{key}`");
        assert_ne!(es, key, "es missing `{key}`");
        assert!(!en.contains('\u{2068}') && !en.contains('\u{2069}'));
        assert!(!es.contains('\u{2068}') && !es.contains('\u{2069}'));
        assert_ne!(en, es, "`{key}` must differ between en and es");
    }

    let mut count_args = FluentArgs::new();
    count_args.set("count", 3);
    for key in ["skills-reloaded-notice", "skills-warnings-count"] {
        let en = catalog.lookup_for("en", key, Some(&count_args));
        let es = catalog.lookup_for("es", key, Some(&count_args));
        assert_ne!(en, key, "en missing `{key}`");
        assert_ne!(es, key, "es missing `{key}`");
        assert!(!en.contains('\u{2068}') && !en.contains('\u{2069}'));
        assert!(!es.contains('\u{2068}') && !es.contains('\u{2069}'));
        assert_ne!(en, es, "`{key}` must differ between en and es");
    }
    assert!(
        catalog
            .lookup_for("en", "skills-warnings-count", Some(&count_args))
            .contains('3')
    );
    assert!(
        catalog
            .lookup_for("es", "skills-warnings-count", Some(&count_args))
            .contains('3')
    );

    let mut reason_args = FluentArgs::new();
    reason_args.set("reason", "loopback offline");
    for key in ["skills-fetch-failed", "skills-toggle-failed"] {
        let en = catalog.lookup_for("en", key, Some(&reason_args));
        let es = catalog.lookup_for("es", key, Some(&reason_args));
        assert_ne!(en, key, "en missing `{key}`");
        assert_ne!(es, key, "es missing `{key}`");
        assert!(en.contains("loopback offline"));
        assert!(es.contains("loopback offline"));
        assert!(!en.contains('\u{2068}') && !en.contains('\u{2069}'));
        assert!(!es.contains('\u{2068}') && !es.contains('\u{2069}'));
        assert_ne!(en, es, "`{key}` must differ between en and es");
    }

    // 3. Command Palette maps `plugins.reload` -> `PaletteAction::ReloadPlugins` in en & es
    let reg_no_proj = sample_registry_with_plugins_reload(None);
    let en_items = build_palette_items(&catalog, Some(&reg_no_proj), &[], None);
    let reload_en = en_items
        .iter()
        .find(|item| item.id == PALETTE_CMD_RELOAD_PLUGINS_ID)
        .expect("Command Palette must include `plugins.reload` even without an active project");
    assert_eq!(reload_en.action, PaletteAction::ReloadPlugins);
    assert!(reload_en.enabled);
    assert_eq!(reload_en.title, catalog.lookup("cmd-plugins-reload-title"));
    assert_eq!(reload_en.category, catalog.lookup("cmd-category-plugins"));
    assert!(!reload_en.title.starts_with("cmd-"));
    assert!(!reload_en.category.starts_with("cmd-"));

    let en_matches = filter_palette_items(&en_items, "reload");
    assert_eq!(
        en_matches.first().map(|m| &m.item.action),
        Some(&PaletteAction::ReloadPlugins),
        "typing `reload` in English palette must rank PaletteAction::ReloadPlugins first"
    );

    let mut state = PaletteState::new();
    state.open(en_items);
    state.set_query("reload");
    assert_eq!(
        state.confirm_selected(),
        Some(PaletteAction::ReloadPlugins),
        "confirming `reload` in Command Palette must yield PaletteAction::ReloadPlugins"
    );

    // Spanish palette search finds `PaletteAction::ReloadPlugins` via Spanish title/keywords
    catalog.set_locale("es").expect("switch to es");
    let reg_active = sample_registry_with_plugins_reload(Some("/tmp/projects/skills-studio"));
    let es_items = build_palette_items(
        &catalog,
        Some(&reg_active),
        &[],
        Some(Path::new("/tmp/projects/skills-studio")),
    );
    let es_matches = filter_palette_items(&es_items, "recargar");
    assert_eq!(
        es_matches.first().map(|m| &m.item.action),
        Some(&PaletteAction::ReloadPlugins),
        "typing `recargar` in Spanish palette must rank PaletteAction::ReloadPlugins first"
    );
}

#[tokio::test]
async fn daemon_connection_and_bridge_list_toggle_and_reload_skills_live() {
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

    let (proj_dir, _) = create_static_skills_project(&projects_dir.join("skills-live"));

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };

    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn zondad");

    // 1. Initial list_skills discovers all 4 built-in starter skills (en & es)
    let en_cat = conn
        .list_skills(Some(&proj_dir), Some(&config_dir), None)
        .await
        .expect("list_skills default");
    assert_eq!(en_cat.warning_count, 0);
    assert_eq!(en_cat.skills.len(), 5);
    for id in [
        "hook-writer",
        "repurposer",
        "ad-variant-matrix",
        "visual-brand-qa",
        "design-cheat-sheet",
    ] {
        let item = en_cat
            .skills
            .iter()
            .find(|s| s.id == id)
            .unwrap_or_else(|| panic!("missing starter skill `{id}`"));
        assert_eq!(item.source, SkillProvenance::Builtin);
        assert!(item.enabled);
    }

    let es_cat = conn
        .list_skills(Some(&proj_dir), Some(&config_dir), Some("es"))
        .await
        .expect("list_skills es");
    let es_hw = es_cat
        .skills
        .iter()
        .find(|s| s.id == "hook-writer")
        .expect("es hook-writer");
    assert_eq!(es_hw.localized_name("es"), "Redactor de Ganchos");

    // 2. Write global & project overrides + new project skill, then call reload_skills live
    write_skill_md(
        &config_dir.join("skills").join("repurposer.md"),
        "---\nid: repurposer\nname: Global Repurposer Studio\ndescription: Global repurposer override.\n---\n\nGlobal body.\n",
    );
    write_skill_md(
        &proj_dir
            .join("plugins")
            .join("skills")
            .join("visual-brand-qa.md"),
        "---\nid: visual-brand-qa\nname: Project Visual QA Override\ndescription: Project QA checklist.\n---\n\nProject QA body.\n",
    );
    write_skill_md(
        &proj_dir
            .join("plugins")
            .join("skills")
            .join("launch-checklist.md"),
        "---\nid: launch-checklist\nname: Launch Checklist\ndescription: Pre-launch checks.\n---\n\nCheck everything.\n",
    );

    let reloaded = conn
        .reload_skills(Some(&proj_dir), Some(&config_dir))
        .await
        .expect("reload_skills");
    assert_eq!(reloaded.warning_count, 0);
    assert_eq!(reloaded.skills.len(), 6);
    assert_eq!(
        reloaded
            .skills
            .iter()
            .find(|s| s.id == "hook-writer")
            .expect("hw")
            .source,
        SkillProvenance::Builtin
    );
    assert_eq!(
        reloaded
            .skills
            .iter()
            .find(|s| s.id == "repurposer")
            .expect("rep")
            .source,
        SkillProvenance::Global
    );
    assert_eq!(
        reloaded
            .skills
            .iter()
            .find(|s| s.id == "visual-brand-qa")
            .expect("qa")
            .source,
        SkillProvenance::Project
    );
    assert_eq!(
        reloaded
            .skills
            .iter()
            .find(|s| s.id == "launch-checklist")
            .expect("launch")
            .source,
        SkillProvenance::Project
    );

    // 3. Toggle skills disabled in Global and Project scopes and verify disk persistence
    let after_global_off = conn
        .set_skill_enabled(
            "hook-writer",
            false,
            SkillToggleScope::Global,
            Some(&proj_dir),
            Some(&config_dir),
        )
        .await
        .expect("disable hook-writer globally");
    let hw_off = after_global_off
        .skills
        .iter()
        .find(|s| s.id == "hook-writer")
        .expect("hw");
    assert!(!hw_off.enabled);
    assert!(hw_off.disabled_by_global);

    let state_json: Value = serde_json::from_str(
        &fs::read_to_string(config_dir.join("skills-state.json")).expect("read skills-state.json"),
    )
    .expect("parse skills-state.json");
    assert!(
        state_json["disabled"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("hook-writer"))),
        "global disable must persist hook-writer in skills-state.json, got: {state_json}"
    );

    let after_proj_off = conn
        .set_skill_enabled(
            "visual-brand-qa",
            false,
            SkillToggleScope::Project,
            Some(&proj_dir),
            Some(&config_dir),
        )
        .await
        .expect("disable visual-brand-qa per-project");
    let qa_off = after_proj_off
        .skills
        .iter()
        .find(|s| s.id == "visual-brand-qa")
        .expect("qa");
    assert!(!qa_off.enabled);
    assert_eq!(qa_off.disabled_by_project, Some(true));

    // Re-enable both
    let after_reenable = conn
        .set_skill_enabled(
            "hook-writer",
            true,
            SkillToggleScope::Global,
            Some(&proj_dir),
            Some(&config_dir),
        )
        .await
        .expect("re-enable hook-writer");
    assert!(
        after_reenable
            .skills
            .iter()
            .find(|s| s.id == "hook-writer")
            .expect("hw")
            .enabled
    );
    let after_qa_reenable = conn
        .set_skill_enabled(
            "visual-brand-qa",
            true,
            SkillToggleScope::Project,
            Some(&proj_dir),
            Some(&config_dir),
        )
        .await
        .expect("re-enable visual-brand-qa");
    assert!(
        after_qa_reenable
            .skills
            .iter()
            .find(|s| s.id == "visual-brand-qa")
            .expect("qa")
            .enabled
    );

    // 4. Adversarial client-side validation on DaemonConnection skills methods
    assert!(
        conn.list_skills(Some(Path::new("../escape")), Some(&config_dir), None)
            .await
            .is_err()
    );
    assert!(
        conn.list_skills(Some(&proj_dir), Some(Path::new("../escape")), None)
            .await
            .is_err()
    );
    assert!(
        conn.reload_skills(Some(Path::new("../escape")), Some(&config_dir))
            .await
            .is_err()
    );
    assert!(
        conn.set_skill_enabled(
            "../escape",
            false,
            SkillToggleScope::Global,
            Some(&proj_dir),
            Some(&config_dir),
        )
        .await
        .is_err()
    );
    assert!(
        conn.set_skill_enabled(
            "hook-writer",
            false,
            SkillToggleScope::Project,
            None,
            Some(&config_dir),
        )
        .await
        .is_err()
    );

    // 5. DaemonBridge populates skills_catalog on Connect & handles FetchSkills / ToggleSkill / ReloadPlugins
    let (bridge, initial) =
        DaemonBridge::start(paths, Some(proj_dir.clone()), Duration::from_secs(5));
    match initial {
        Some(BridgeEvent::Connected {
            skills_catalog: Some(cat),
            ..
        }) => {
            assert_eq!(cat.skills.len(), 6);
            assert!(cat.skills.iter().any(|s| s.id == "launch-checklist"));
        }
        other => panic!("expected Connected with populated skills_catalog, got {other:?}"),
    }

    let fetch_ev = bridge.send_blocking(
        BridgeCommand::FetchSkills { request_gen: 7 },
        Duration::from_secs(3),
    );
    match fetch_ev {
        Some(BridgeEvent::SkillsLoaded {
            project_dir,
            catalog,
            request_gen,
        }) => {
            assert_eq!(request_gen, 7);
            assert_eq!(project_dir.as_deref(), Some(proj_dir.as_path()));
            assert_eq!(catalog.skills.len(), 6);
        }
        other => panic!("FetchSkills must return BridgeEvent::SkillsLoaded, got {other:?}"),
    }

    let toggle_ev = bridge.send_blocking(
        BridgeCommand::ToggleSkill {
            project_dir: Some(proj_dir.clone()),
            skill_id: "hook-writer".to_string(),
            enabled: false,
            scope: SkillToggleScope::Global,
            request_gen: 8,
        },
        Duration::from_secs(3),
    );
    match toggle_ev {
        Some(BridgeEvent::SkillToggled {
            project_dir,
            skill_id,
            catalog,
            request_gen,
        }) => {
            assert_eq!(request_gen, 8);
            assert_eq!(skill_id, "hook-writer");
            assert_eq!(project_dir.as_deref(), Some(proj_dir.as_path()));
            assert!(
                !catalog
                    .skills
                    .iter()
                    .find(|s| s.id == "hook-writer")
                    .expect("hw")
                    .enabled
            );
        }
        other => panic!("ToggleSkill must return BridgeEvent::SkillToggled, got {other:?}"),
    }

    // Write another new project skill and reload via BridgeCommand::ReloadPlugins without restarting zondad
    write_skill_md(
        &proj_dir
            .join("plugins")
            .join("skills")
            .join("bridge-live-skill.md"),
        "---\nid: bridge-live-skill\nname: Bridge Live Skill\n---\n\nLive bridge skill.\n",
    );
    let reload_ev = bridge.send_blocking(BridgeCommand::ReloadPlugins, Duration::from_secs(3));
    match reload_ev {
        Some(BridgeEvent::PluginsLoaded {
            project_dir,
            skills_catalog: Some(cat),
            ..
        }) => {
            assert_eq!(project_dir.as_deref(), Some(proj_dir.as_path()));
            assert!(
                cat.skills.iter().any(|s| s.id == "bridge-live-skill"),
                "ReloadPlugins must refresh skills_catalog live"
            );
            assert!(
                !cat.skills
                    .iter()
                    .find(|s| s.id == "hook-writer")
                    .expect("hw")
                    .enabled,
                "ReloadPlugins must preserve disabled skill state"
            );
        }
        other => {
            panic!("ReloadPlugins must return BridgeEvent::PluginsLoaded with skills_catalog, got {other:?}")
        }
    }

    // Adversarial ToggleSkill returns BridgeEvent::ActionError with BridgeActionErrorKind::ToggleSkill
    let bad_toggle_ev = bridge.send_blocking(
        BridgeCommand::ToggleSkill {
            project_dir: Some(proj_dir.clone()),
            skill_id: "../escape".to_string(),
            enabled: false,
            scope: SkillToggleScope::Global,
            request_gen: 9,
        },
        Duration::from_secs(3),
    );
    assert!(
        matches!(
            bad_toggle_ev,
            Some(BridgeEvent::ActionError {
                kind: BridgeActionErrorKind::ToggleSkill,
                ..
            })
        ),
        "invalid ToggleSkill must emit BridgeActionErrorKind::ToggleSkill, got {bad_toggle_ev:?}"
    );
    assert_ne!(
        BridgeActionErrorKind::FetchSkills,
        BridgeActionErrorKind::ToggleSkill
    );

    conn.shutdown().await.expect("shutdown zondad");
}

#[test]
fn headless_skills_sidebar_provenance_toggle_live_reload_palette_es_and_goldens() {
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

    let (project_dir, _) = create_static_skills_project(&projects_dir.join("skills-studio"));

    // Seed all three provenance tiers simultaneously:
    // - Built-in: `ad-variant-matrix`, `hook-writer`
    // - Global override: `<config_dir>/skills/repurposer.md`
    // - Project override: `<project_dir>/plugins/skills/visual-brand-qa.md`
    write_skill_md(
        &config_dir.join("skills").join("repurposer.md"),
        "---\nid: repurposer\nname: Global Repurposer Studio\ndescription: Global override for repurposing long-form shoots into campaign packs.\nversion: 1.0.0\n---\n\n# Global Repurposer Studio\n\nUse the studio global repurposing workflow.\n",
    );
    write_skill_md(
        &project_dir
            .join("plugins")
            .join("skills")
            .join("visual-brand-qa.md"),
        "---\nid: visual-brand-qa\nname: Project Visual QA Override\ndescription: Project-specific visual brand QA checklist for Q4 launch deliverables.\nversion: 1.0.0\n---\n\n# Project Visual QA Override\n\nVerify Q4 brand contrast and safe-zone compliance before export.\n",
    );

    let en_catalog = I18nCatalog::bundled().expect("bundled en catalog");
    let es_catalog = {
        let mut c = I18nCatalog::bundled().expect("bundled catalog");
        c.set_locale("es").expect("es locale");
        c
    };
    let en_enabled_label = en_catalog.lookup("skills-toggle-enabled");
    let en_disabled_label = en_catalog.lookup("skills-toggle-disabled");
    let es_enabled_label = es_catalog.lookup("skills-toggle-enabled");

    // --- Run 1: Open Skills panel in Left Sidebar (en) ---
    let open_skills_script = tmp.path().join("open_skills_panel.json");
    fs::write(
        &open_skills_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "projects-switcher-trigger", "hold": 0.02},
            {"t": 0.10, "type": "tap", "key": "resource-slot-skills", "hold": 0.02}
        ]"#,
    )
    .expect("write open_skills_panel script");

    let en_snap = tmp.path().join("u3e_skills_panel_en.png");
    let en_tree_path = tmp.path().join("u3e_skills_panel_en.json");
    let en_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            open_skills_script.to_str().expect("script str"),
            "--snap",
            en_snap.to_str().expect("en snap str"),
            "--tree",
            en_tree_path.to_str().expect("en tree str"),
            "--fps",
            "120",
            "--at",
            "0.24",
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
        .expect("run zonda-ui skills panel en");
    let en_stderr = String::from_utf8_lossy(&en_out.stderr);
    assert!(
        en_out.status.success(),
        "zonda-ui skills panel en failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&en_out.stdout),
        en_stderr
    );

    let en_tree = read_tree(&en_tree_path);
    assert_eq!(
        en_tree["warnings"],
        Value::Array(vec![]),
        "Skills panel (en) tree must have zero warnings, got: {}",
        en_tree["warnings"]
    );
    for expected_key in [
        "skills-panel",
        "btn-reload-skills",
        "skills-scope-bar",
        "btn-skills-scope-global",
        "btn-skills-scope-project",
        "skill-item-ad-variant-matrix",
        "skill-toggle-ad-variant-matrix",
        "skill-source-ad-variant-matrix",
        "skill-item-design-cheat-sheet",
        "skill-toggle-design-cheat-sheet",
        "skill-source-design-cheat-sheet",
        "skill-item-hook-writer",
        "skill-toggle-hook-writer",
        "skill-source-hook-writer",
        "skill-item-repurposer",
        "skill-toggle-repurposer",
        "skill-source-repurposer",
        "skill-item-visual-brand-qa",
        "skill-toggle-visual-brand-qa",
        "skill-source-visual-brand-qa",
    ] {
        assert!(
            find_element(&en_tree, expected_key).is_some(),
            "expected element key `{expected_key}` in Skills panel (en) tree"
        );
    }

    assert_element_contains_text(
        &en_tree,
        "skill-source-hook-writer",
        "Built-in",
        "EN Built-in provenance badge",
    );
    assert_element_contains_text(
        &en_tree,
        "skill-source-ad-variant-matrix",
        "Built-in",
        "EN Built-in provenance badge",
    );
    assert_element_contains_text(
        &en_tree,
        "skill-source-repurposer",
        "Global",
        "EN Global provenance badge",
    );
    assert_element_contains_text(
        &en_tree,
        "skill-source-visual-brand-qa",
        "Project override",
        "EN Project override provenance badge",
    );
    for toggle_key in [
        "skill-toggle-ad-variant-matrix",
        "skill-toggle-hook-writer",
        "skill-toggle-repurposer",
        "skill-toggle-visual-brand-qa",
    ] {
        assert_element_contains_text(
            &en_tree,
            toggle_key,
            &en_enabled_label,
            "EN initial skill toggle enabled label",
        );
    }
    let en_img = image::open(&en_snap).expect("open en snap");

    // --- Run 2: Open Skills panel in Spanish (--locale es) ---
    let es_snap = tmp.path().join("u3e_skills_panel_es.png");
    let es_tree_path = tmp.path().join("u3e_skills_panel_es.json");
    let es_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            open_skills_script.to_str().expect("script str"),
            "--snap",
            es_snap.to_str().expect("es snap str"),
            "--tree",
            es_tree_path.to_str().expect("es tree str"),
            "--fps",
            "120",
            "--at",
            "0.24",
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
        .expect("run zonda-ui skills panel es");
    let es_stderr = String::from_utf8_lossy(&es_out.stderr);
    assert!(
        es_out.status.success(),
        "zonda-ui skills panel es failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&es_out.stdout),
        es_stderr
    );

    let es_tree = read_tree(&es_tree_path);
    assert_eq!(
        es_tree["warnings"],
        Value::Array(vec![]),
        "Skills panel (es) tree must have zero warnings, got: {}",
        es_tree["warnings"]
    );
    assert_element_contains_text(
        &es_tree,
        "skill-source-hook-writer",
        "Integrada",
        "ES Built-in provenance badge",
    );
    assert_element_contains_text(
        &es_tree,
        "skill-source-ad-variant-matrix",
        "Integrada",
        "ES Built-in provenance badge",
    );
    assert_element_contains_text(
        &es_tree,
        "skill-source-repurposer",
        "Global",
        "ES Global provenance badge",
    );
    assert_element_contains_text(
        &es_tree,
        "skill-source-visual-brand-qa",
        "Override de proyecto",
        "ES Project override provenance badge",
    );
    for toggle_key in [
        "skill-toggle-ad-variant-matrix",
        "skill-toggle-hook-writer",
        "skill-toggle-repurposer",
        "skill-toggle-visual-brand-qa",
    ] {
        assert_element_contains_text(
            &es_tree,
            toggle_key,
            &es_enabled_label,
            "ES initial skill toggle enabled label",
        );
    }
    let mut es_texts = Vec::new();
    collect_tree_strings(&es_tree, &mut es_texts);
    for key in ["resource-section-skills", "skills-reload-btn"] {
        let expected_str = es_catalog.lookup(key);
        assert!(
            es_texts.iter().any(|t| t == &expected_str),
            "Spanish Skills panel tree must contain localized `{key}` (`{expected_str}`), got: {es_texts:?}"
        );
    }
    let es_img = image::open(&es_snap).expect("open es snap");

    // --- Run 3 Step A (en): Tap `skill-toggle-hook-writer` to disable and persist on disk ---
    let step_a_script = tmp.path().join("skills_step_a_toggle.json");
    fs::write(
        &step_a_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "projects-switcher-trigger", "hold": 0.02},
            {"t": 0.10, "type": "tap", "key": "resource-slot-skills", "hold": 0.02},
            {"t": 0.20, "type": "tap", "key": "skill-toggle-hook-writer", "hold": 0.02}
        ]"#,
    )
    .expect("write step_a script");

    let step_a_tree_base = tmp.path().join("u3e_step_a.json");
    let step_a_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            step_a_script.to_str().expect("step_a script str"),
            "--tree",
            step_a_tree_base.to_str().expect("step_a tree str"),
            "--tree-at",
            "0.16",
            "--fps",
            "120",
            "--at",
            "0.36",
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
        .expect("run zonda-ui step A toggle skill");
    let step_a_stderr = String::from_utf8_lossy(&step_a_out.stderr);
    assert!(
        step_a_out.status.success(),
        "zonda-ui step A toggle skill failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&step_a_out.stdout),
        step_a_stderr
    );

    let step_a_before = read_tree(&tmp.path().join("u3e_step_a.0.json"));
    let step_a_after = read_tree(&step_a_tree_base);
    assert_eq!(step_a_before["warnings"], Value::Array(vec![]));
    assert_eq!(step_a_after["warnings"], Value::Array(vec![]));

    assert_element_contains_text(
        &step_a_before,
        "skill-toggle-hook-writer",
        &en_enabled_label,
        "Step A before toggle",
    );
    assert_element_contains_text(
        &step_a_after,
        "skill-toggle-hook-writer",
        &en_disabled_label,
        "Step A after tapping skill-toggle-hook-writer",
    );
    assert_element_contains_text(
        &step_a_after,
        "skill-toggle-repurposer",
        &en_enabled_label,
        "Step A repurposer must remain enabled",
    );

    // Verify `<config_dir>/skills-state.json` persisted `hook-writer` disabled on disk
    let persisted_state_path = config_dir.join("skills-state.json");
    assert!(
        persisted_state_path.is_file(),
        "toggling hook-writer must persist {}",
        persisted_state_path.display()
    );
    let persisted_state: Value = serde_json::from_str(
        &fs::read_to_string(&persisted_state_path).expect("read persisted skills-state.json"),
    )
    .expect("parse persisted skills-state.json");
    assert!(
        persisted_state["disabled"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("hook-writer"))),
        "skills-state.json must contain `hook-writer` in `disabled`, got: {persisted_state}"
    );

    // --- Run 3 Step B (en): Write brand-new project skill on disk WITHOUT restarting zondad,
    //     launch second session against SAME live zondad, verify pre-reload state, tap Reload,
    //     and execute `Reload Plugins/Skills` via Ctrl+Shift+P Command Palette ---
    let live_daemon_pid_before = DiscoveryRecord::read_from_dir(&runtime_dir)
        .expect("live zondad discovery record before Step B")
        .pid;

    write_skill_md(
        &project_dir
            .join("plugins")
            .join("skills")
            .join("launch-checklist.md"),
        "---\nid: launch-checklist\nname: Launch Checklist\ndescription: Pre-launch checklist validating deliverables, captions, and brand compliance.\nversion: 1.0.0\n---\n\n# Launch Checklist\n\nVerify all deliverables and copy docs before publishing.\n",
    );

    let step_b_script = tmp.path().join("skills_step_b_reload_and_palette.json");
    fs::write(
        &step_b_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "projects-switcher-trigger", "hold": 0.02},
            {"t": 0.10, "type": "tap", "key": "resource-slot-skills", "hold": 0.02},
            {"t": 0.22, "type": "tap", "key": "btn-reload-skills", "hold": 0.02},
            {"t": 0.42, "type": "key", "name": "p", "cmd": true, "shift": true},
            {"t": 0.50, "type": "type", "text": "reload", "every": 0.012},
            {"t": 0.64, "type": "key", "name": "Enter"}
        ]"#,
    )
    .expect("write step_b script");

    let reloaded_snap = tmp
        .path()
        .join("u3e_skills_panel_toggled_reloaded_en.png");
    let step_b_tree_base = tmp.path().join("u3e_step_b.json");
    let step_b_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            step_b_script.to_str().expect("step_b script str"),
            "--snap",
            reloaded_snap.to_str().expect("reloaded snap str"),
            "--tree",
            step_b_tree_base.to_str().expect("step_b tree str"),
            "--tree-at",
            "0.17,0.36,0.60",
            "--fps",
            "120",
            "--at",
            "0.80",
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
        .expect("run zonda-ui step B live reload and command palette");
    let step_b_stderr = String::from_utf8_lossy(&step_b_out.stderr);
    assert!(
        step_b_out.status.success(),
        "zonda-ui step B live reload & palette failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&step_b_out.stdout),
        step_b_stderr
    );

    let live_daemon_pid_after = DiscoveryRecord::read_from_dir(&runtime_dir)
        .expect("live zondad discovery record after Step B")
        .pid;
    assert_eq!(
        live_daemon_pid_before, live_daemon_pid_after,
        "Step B must reuse the SAME live zondad daemon without restarting it"
    );

    let t0_before_reload = read_tree(&tmp.path().join("u3e_step_b.0.json"));
    let t1_after_btn_reload = read_tree(&tmp.path().join("u3e_step_b.1.json"));
    let t2_palette_open = read_tree(&tmp.path().join("u3e_step_b.2.json"));
    let t3_final = read_tree(&step_b_tree_base);

    for (label, tree) in [
        ("before reload", &t0_before_reload),
        ("after btn-reload-skills", &t1_after_btn_reload),
        ("palette open with reload query", &t2_palette_open),
        ("after palette reload execution", &t3_final),
    ] {
        assert_eq!(
            tree["warnings"],
            Value::Array(vec![]),
            "Step B tree `{label}` must have zero warnings, got: {}",
            tree["warnings"]
        );
    }

    // t0 (before reload): `hook-writer` stayed disabled, `launch-checklist` NOT yet discovered
    assert_element_contains_text(
        &t0_before_reload,
        "skill-toggle-hook-writer",
        &en_disabled_label,
        "Step B pre-reload must preserve disabled hook-writer",
    );
    assert!(
        find_element(&t0_before_reload, "skill-item-launch-checklist").is_none(),
        "launch-checklist must NOT appear before clicking Reload"
    );

    // t1 (after clicking `btn-reload-skills`): `launch-checklist` appears live with Project override badge
    assert!(
        find_element(&t1_after_btn_reload, "skill-item-launch-checklist").is_some(),
        "clicking btn-reload-skills must discover skill-item-launch-checklist live"
    );
    assert_element_contains_text(
        &t1_after_btn_reload,
        "skill-item-launch-checklist",
        "Launch Checklist",
        "Step B live-discovered skill title",
    );
    assert_element_contains_text(
        &t1_after_btn_reload,
        "skill-source-launch-checklist",
        "Project override",
        "Step B live-discovered skill provenance badge",
    );
    assert_element_contains_text(
        &t1_after_btn_reload,
        "skill-toggle-launch-checklist",
        &en_enabled_label,
        "Step B live-discovered skill toggle",
    );
    assert_element_contains_text(
        &t1_after_btn_reload,
        "skill-toggle-hook-writer",
        &en_disabled_label,
        "Step B reload must preserve disabled hook-writer",
    );

    // t2 (Command Palette open with `"reload"` typed): shows localized `Reload Plugins/Skills`
    assert!(
        find_element(&t2_palette_open, "command-palette-dialog").is_some(),
        "Ctrl+Shift+P must open Command Palette"
    );
    let mut palette_texts = Vec::new();
    collect_tree_strings(&t2_palette_open, &mut palette_texts);
    let reload_cmd_title = en_catalog.lookup("cmd-plugins-reload-title");
    assert!(
        palette_texts.iter().any(|t| t == &reload_cmd_title),
        "Command Palette filtered by `reload` must display `{reload_cmd_title}`, got: {palette_texts:?}"
    );

    // t3 (final after Enter): Command Palette closed cleanly, skills state intact
    assert!(
        find_element(&t3_final, "command-palette-dialog").is_none(),
        "Command Palette must close cleanly after executing Reload Plugins/Skills"
    );
    assert!(
        find_element(&t3_final, "skill-item-launch-checklist").is_some(),
        "skill-item-launch-checklist must remain visible after Command Palette Reload"
    );
    assert_element_contains_text(
        &t3_final,
        "skill-source-launch-checklist",
        "Project override",
        "Final tree launch-checklist provenance badge",
    );
    assert_element_contains_text(
        &t3_final,
        "skill-toggle-hook-writer",
        &en_disabled_label,
        "Final tree hook-writer remains disabled",
    );

    let reloaded_img = image::open(&reloaded_snap).expect("open toggled/reloaded snap");

    // --- Verify (or generate when ZONDA_UPDATE_GOLDENS=1) all three U3e snapshot goldens ---
    let golden_checks = [
        ("u3e_skills_panel_en_golden.png", &en_snap, &en_img),
        ("u3e_skills_panel_es_golden.png", &es_snap, &es_img),
        (
            "u3e_skills_panel_toggled_reloaded_en_golden.png",
            &reloaded_snap,
            &reloaded_img,
        ),
    ];
    for (golden_name, actual_path, actual_img) in golden_checks {
        let golden_path = root.join("tests").join("snapshots").join(golden_name);
        if should_update_goldens() {
            fs::copy(actual_path, &golden_path).expect("write U3e snapshot golden");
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
            ("EN Skills Panel", &en_stderr),
            ("ES Skills Panel", &es_stderr),
            ("Skills Toggle Step A", &step_a_stderr),
            ("Skills Live Reload & Palette Step B", &step_b_stderr),
        ] {
            let (over, total) = parse_over_budget_frames(stderr)
                .unwrap_or_else(|| panic!("expected Rune frame-budget summary in {label} stderr"));
            assert!(total > 0);
            assert_eq!(over, 0, "{label} had frames > 8.33 ms:\n{stderr}");
        }
    }

    shutdown_test_daemon(&runtime_dir);
}
