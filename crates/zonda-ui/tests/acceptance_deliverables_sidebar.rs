use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use image::GenericImageView;
use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Page, Project,
    Timeline, Track, TrackKind, Transform2D, init_project_in_dir, load_project_dir,
    save_project_dir,
};
use zonda_media::{ImportOptions, smart_media_import};
use zonda_proto::{Command as ProtoCommand, DiffOp, Transaction};
use zonda_time::{FrameRate, Rational, Ticks};
use zonda_ui::daemon::{
    BridgeEvent, DaemonBridge, DaemonConnection, DaemonPaths, MirrorSyncOutcome, ReadOnlyMirror,
    WsEvent,
};
use zonda_ui::deliverables::{
    CreatedDeliverableTx, DEFAULT_STATIC_HEIGHT, DEFAULT_STATIC_WIDTH, DEFAULT_TIMED_DURATION_SECS,
    DEFAULT_TIMED_HEIGHT, DEFAULT_TIMED_WIDTH, DeliverableActionError, DeliverableCompositionKind,
    DeliverableListItem, build_create_deliverable_transaction,
    build_rename_deliverable_transaction, list_project_deliverables,
    resolve_active_deliverable_id,
};
use zonda_ui::i18n::{FluentArgs, I18nCatalog};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn fixture_bt709_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_bt709_quads.mp4")
}

fn ensure_bin(package: &str, bin_name: &str) -> PathBuf {
    if bin_name == "zondad"
        && let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && !explicit.is_empty()
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return p;
        }
    }

    let exe_name = if cfg!(windows) {
        format!("{bin_name}.exe")
    } else {
        bin_name.to_string()
    };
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
    let candidate = target_profile.join(&exe_name);
    if candidate.is_file() {
        return candidate;
    }

    let root = repo_root();
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "-p", package, "--bin", bin_name])
        .current_dir(&root);
    if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
        cmd.arg("--release");
    }
    let out = cmd.output().expect("build workspace binary");
    assert!(
        out.status.success(),
        "building {bin_name} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        candidate.is_file(),
        "expected built binary at {}",
        candidate.display()
    );
    candidate
}

fn create_deliverables_workspace_project(project_dir: &Path) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Deliverables Studio", "2026-12-16T00:00:00Z")
            .expect("init deliverables studio project");

    let video_media = smart_media_import(
        &canonical_dir,
        &fixture_bt709_mp4(),
        "media-video",
        ImportOptions {
            asset_file_name: Some("reel.mp4".to_string()),
            is_ai_generated: false,
        },
    )
    .expect("import video fixture");
    let duration = video_media
        .duration
        .filter(|t| *t > Ticks::ZERO)
        .unwrap_or_else(|| Ticks::from_seconds(1).expect("1s"));
    let video_w = video_media.width;
    let video_h = video_media.height;
    project.media.insert(video_media.id.clone(), video_media);

    let static_comp = Composition {
        id: "comp-static".to_string(),
        name: "Carousel Deck".to_string(),
        body: CompositionKind::Static {
            pages: vec![
                Page {
                    id: "page-1".to_string(),
                    name: "Cover Slide".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(28, 42, 62, 255),
                    layers: Vec::new(),
                },
                Page {
                    id: "page-2".to_string(),
                    name: "Detail Slide".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(24, 58, 48, 255),
                    layers: Vec::new(),
                },
            ],
        },
    };
    project
        .compositions
        .insert(static_comp.id.clone(), static_comp);

    let timed_comp = Composition {
        id: "comp-timed".to_string(),
        name: "Reel Master".to_string(),
        body: CompositionKind::Timed {
            timeline: Timeline {
                width: video_w,
                height: video_h,
                frame_rate: FrameRate::FPS_30,
                duration,
                background: ColorRgba::from_u8(16, 18, 22, 255),
                tracks: vec![Track {
                    id: "track-v1".to_string(),
                    name: "Video 1".to_string(),
                    kind: TrackKind::Video,
                    visible: true,
                    clips: vec![Clip {
                        id: "clip-v1".to_string(),
                        name: "Hero Cut".to_string(),
                        media_id: "media-video".to_string(),
                        timeline_in: Ticks::ZERO,
                        duration,
                        source_in: Ticks::ZERO,
                        playback_rate: Rational::ONE,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: (video_w as f32) * 0.5,
                            y: (video_h as f32) * 0.5,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                    }],
                }],
            },
        },
    };
    project
        .compositions
        .insert(timed_comp.id.clone(), timed_comp);

    project.deliverables.insert(
        "deliv-static".to_string(),
        Deliverable {
            id: "deliv-static".to_string(),
            name: "Carousel Deck".to_string(),
            composition_id: "comp-static".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 240,
            copy_docs: Vec::new(),
        },
    );
    project.deliverables.insert(
        "deliv-timed".to_string(),
        Deliverable {
            id: "deliv-timed".to_string(),
            name: "Reel Master".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Mp4,
            width: video_w,
            height: video_h,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save deliverables studio project");
    (canonical_dir, project)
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

fn rect_contains(outer: [f64; 4], inner: [f64; 4]) -> bool {
    inner[2] > 0.0
        && inner[3] > 0.0
        && inner[0] >= outer[0] - 1.0
        && inner[1] >= outer[1] - 1.0
        && (inner[0] + inner[2]) <= (outer[0] + outer[2]) + 1.0
        && (inner[1] + inner[3]) <= (outer[1] + outer[3]) + 1.0
}

fn element_visible_text(tree: &Value, key: &str) -> String {
    let el = find_element(tree, key)
        .unwrap_or_else(|| panic!("expected element with key `{key}` in tree JSON"));
    if let Some(t) = el.get("text").and_then(Value::as_str)
        && !t.is_empty()
    {
        return t.to_string();
    }
    if let Some(label) = el.get("label").and_then(Value::as_str)
        && !label.is_empty()
    {
        return label.to_string();
    }
    let outer = element_rect(tree, key);
    let mut parts = Vec::new();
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
                parts.push(t);
            }
        }
    }
    parts.join(" ")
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

fn shutdown_test_daemon(runtime_dir: &Path) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt for cleanup");
    rt.block_on(async {
        if let Ok(conn) = DaemonConnection::connect_existing(runtime_dir).await {
            let _ = conn.shutdown().await;
        }
    });
}

fn read_verified_tree(path: &Path) -> Value {
    let v: Value = serde_json::from_str(
        &fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())),
    )
    .expect("parse tree json");
    assert_eq!(
        v["warnings"],
        Value::Array(vec![]),
        "tree {} must have zero warnings, got: {}",
        path.display(),
        v["warnings"]
    );
    v
}

#[test]
fn adversarial_layer_firewall_deliverables_module_and_ui_isolation() {
    let root = repo_root();

    let deliverables_rs = fs::read_to_string(root.join("crates/zonda-ui/src/deliverables.rs"))
        .expect("read crates/zonda-ui/src/deliverables.rs");
    for forbidden in ["use rune", "rune::", "zonda_engine", "zondad"] {
        assert!(
            !deliverables_rs.contains(forbidden),
            "deliverables.rs must never reference `{forbidden}` (ADR-0001)"
        );
    }
    for name in ["Language", "Locale", "Lang"] {
        let forbidden = format!("enum {name}");
        assert!(
            !deliverables_rs.contains(&forbidden),
            "deliverables.rs must not hardcode `{forbidden}`"
        );
    }

    let ui_cargo = fs::read_to_string(root.join("crates/zonda-ui/Cargo.toml"))
        .expect("read crates/zonda-ui/Cargo.toml");
    let dep_lines: Vec<&str> = ui_cargo
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("[dependencies]"))
        .take_while(|line| !line.trim_start().starts_with("[dev-dependencies]"))
        .collect();
    for forbidden in ["zonda-engine", "zondad"] {
        assert!(
            !dep_lines
                .iter()
                .any(|line| line.trim_start().starts_with(forbidden)),
            "zonda-ui must never depend on `{forbidden}` (ADR-0001)"
        );
    }

    for crate_name in ["zonda-doc", "zonda-proto"] {
        let cargo_toml =
            fs::read_to_string(root.join("crates").join(crate_name).join("Cargo.toml"))
                .expect("read Cargo.toml");
        assert!(
            !cargo_toml.contains("rune"),
            "{crate_name}/Cargo.toml must have zero rune dependencies"
        );
    }
}

#[test]
fn deliverables_model_list_resolution_create_and_rename_contracts() {
    // 1. Empty project: 0 compositions, 0 deliverables
    let mut project = Project::new("Empty Workspace", "2026-12-16T00:00:00Z").expect("new project");
    assert_eq!(resolve_active_deliverable_id(&project, None), None);
    assert_eq!(
        resolve_active_deliverable_id(&project, Some("deliv-1")),
        None
    );
    assert!(list_project_deliverables(&project, None).is_empty());

    // 2. Build atomic static Deliverable creation transaction on empty Project
    assert_eq!(
        DeliverableCompositionKind::Static.default_export_format(),
        ExportFormat::Png
    );
    assert_eq!(
        DeliverableCompositionKind::Timed.default_export_format(),
        ExportFormat::Mp4
    );

    let created_static: CreatedDeliverableTx = build_create_deliverable_transaction(
        &project,
        DeliverableCompositionKind::Static,
        "  Launch Poster  ",
        "Page 1",
        "Create static deliverable".to_string(),
    )
    .expect("create static deliverable tx on empty project");
    assert_eq!(created_static.deliverable_id, "deliv-1");
    assert_eq!(created_static.composition_id, "comp-1");
    assert_eq!(created_static.transaction.commands.len(), 2);
    assert!(created_static.transaction.validate().is_ok());

    let (static_comp, static_deliv) = match (
        &created_static.transaction.commands[0],
        &created_static.transaction.commands[1],
    ) {
        (
            ProtoCommand::CreateComposition { composition },
            ProtoCommand::CreateDeliverable { deliverable },
        ) => (composition.clone(), deliverable.clone()),
        other => panic!("expected [CreateComposition, CreateDeliverable], got: {other:?}"),
    };
    assert_eq!(static_comp.id, "comp-1");
    assert_eq!(static_comp.name, "Launch Poster");
    match &static_comp.body {
        CompositionKind::Static { pages } => {
            assert_eq!(pages.len(), 1);
            assert_eq!(pages[0].name, "Page 1");
            assert_eq!(pages[0].width, DEFAULT_STATIC_WIDTH);
            assert_eq!(pages[0].height, DEFAULT_STATIC_HEIGHT);
        }
        CompositionKind::Timed { .. } => panic!("expected static CompositionKind"),
    }
    assert_eq!(static_deliv.id, "deliv-1");
    assert_eq!(static_deliv.name, "Launch Poster");
    assert_eq!(static_deliv.composition_id, "comp-1");
    assert_eq!(static_deliv.format, ExportFormat::Png);
    assert_eq!(static_deliv.width, DEFAULT_STATIC_WIDTH);
    assert_eq!(static_deliv.height, DEFAULT_STATIC_HEIGHT);

    // Insert static comp + deliverable into local model to test collision-free sequential IDs
    project
        .compositions
        .insert(static_comp.id.clone(), static_comp);
    project
        .deliverables
        .insert(static_deliv.id.clone(), static_deliv);

    // 3. Build atomic timed Deliverable creation transaction -> skips deliv-1/comp-1 cleanly
    let created_timed = build_create_deliverable_transaction(
        &project,
        DeliverableCompositionKind::Timed,
        "Teaser Cut",
        "Page 1",
        "Create timed deliverable".to_string(),
    )
    .expect("create timed deliverable tx");
    assert_eq!(created_timed.deliverable_id, "deliv-2");
    assert_eq!(created_timed.composition_id, "comp-2");
    assert_eq!(created_timed.transaction.commands.len(), 2);
    assert!(created_timed.transaction.validate().is_ok());

    let (timed_comp, timed_deliv) = match (
        &created_timed.transaction.commands[0],
        &created_timed.transaction.commands[1],
    ) {
        (
            ProtoCommand::CreateComposition { composition },
            ProtoCommand::CreateDeliverable { deliverable },
        ) => (composition.clone(), deliverable.clone()),
        other => panic!("expected [CreateComposition, CreateDeliverable], got: {other:?}"),
    };
    assert_eq!(timed_comp.id, "comp-2");
    assert_eq!(timed_comp.name, "Teaser Cut");
    match &timed_comp.body {
        CompositionKind::Timed { timeline } => {
            assert_eq!(timeline.width, DEFAULT_TIMED_WIDTH);
            assert_eq!(timeline.height, DEFAULT_TIMED_HEIGHT);
            assert_eq!(
                timeline.duration,
                Ticks::from_seconds(DEFAULT_TIMED_DURATION_SECS).expect("default timed duration")
            );
            assert!(timeline.frame_rate.validate().is_ok());
        }
        CompositionKind::Static { .. } => panic!("expected timed CompositionKind"),
    }
    assert_eq!(timed_deliv.id, "deliv-2");
    assert_eq!(timed_deliv.name, "Teaser Cut");
    assert_eq!(timed_deliv.composition_id, "comp-2");
    assert_eq!(timed_deliv.format, ExportFormat::Mp4);
    assert_eq!(timed_deliv.width, DEFAULT_TIMED_WIDTH);
    assert_eq!(timed_deliv.height, DEFAULT_TIMED_HEIGHT);

    project
        .compositions
        .insert(timed_comp.id.clone(), timed_comp);
    project
        .deliverables
        .insert(timed_deliv.id.clone(), timed_deliv);

    // 4. Listing & active Deliverable resolution
    assert_eq!(
        resolve_active_deliverable_id(&project, None),
        Some("deliv-1".to_string())
    );
    assert_eq!(
        resolve_active_deliverable_id(&project, Some("deliv-missing")),
        Some("deliv-1".to_string())
    );
    assert_eq!(
        resolve_active_deliverable_id(&project, Some("deliv-2")),
        Some("deliv-2".to_string())
    );

    let items: Vec<DeliverableListItem> = list_project_deliverables(&project, Some("deliv-2"));
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].id, "deliv-1");
    assert_eq!(items[0].name, "Launch Poster");
    assert_eq!(items[0].kind, DeliverableCompositionKind::Static);
    assert_eq!(items[0].kind.badge_key(), "deliverable-kind-static");
    assert!(!items[0].is_active);

    assert_eq!(items[1].id, "deliv-2");
    assert_eq!(items[1].name, "Teaser Cut");
    assert_eq!(items[1].kind, DeliverableCompositionKind::Timed);
    assert_eq!(items[1].kind.badge_key(), "deliverable-kind-timed");
    assert!(items[1].is_active);

    // 5. Rename Transaction builder contract & adversarial rejections
    let rename_tx = build_rename_deliverable_transaction(
        &project,
        "deliv-1",
        "  Hero Poster Final  ",
        "Rename deliverable".to_string(),
    )
    .expect("valid rename tx");
    assert_eq!(rename_tx.commands.len(), 1);
    assert_eq!(
        rename_tx.commands[0],
        ProtoCommand::RenameDeliverable {
            deliverable_id: "deliv-1".to_string(),
            name: "Hero Poster Final".to_string(),
        }
    );

    for bad_name in ["", "   ", "\t\n", "Bad\0Name"] {
        assert_eq!(
            build_create_deliverable_transaction(
                &project,
                DeliverableCompositionKind::Static,
                bad_name,
                "Page 1",
                "Create".to_string(),
            ),
            Err(DeliverableActionError::InvalidName),
            "create must reject invalid name `{bad_name:?}`"
        );
        assert_eq!(
            build_rename_deliverable_transaction(
                &project,
                "deliv-1",
                bad_name,
                "Rename".to_string(),
            ),
            Err(DeliverableActionError::InvalidName),
            "rename must reject invalid name `{bad_name:?}`"
        );
    }

    assert_eq!(
        build_rename_deliverable_transaction(
            &project,
            "deliv-does-not-exist",
            "Valid Name",
            "Rename".to_string(),
        ),
        Err(DeliverableActionError::DeliverableNotFound {
            id: "deliv-does-not-exist".to_string(),
        })
    );

    assert_eq!(
        build_rename_deliverable_transaction(
            &project,
            "deliv-1",
            "  Launch Poster  ",
            "Rename".to_string(),
        ),
        Err(DeliverableActionError::UnchangedName {
            id: "deliv-1".to_string(),
        })
    );
}

#[test]
fn proto_create_composition_and_diff_ops_roundtrip_and_adversarial_validation() {
    let static_comp = Composition {
        id: "comp-proto-1".to_string(),
        name: "Static Poster".to_string(),
        body: CompositionKind::Static {
            pages: vec![Page {
                id: "page-1".to_string(),
                name: "Page 1".to_string(),
                width: 1080,
                height: 1350,
                background: ColorRgba::from_u8(20, 24, 30, 255),
                layers: Vec::new(),
            }],
        },
    };
    let timed_comp = Composition {
        id: "comp-proto-2".to_string(),
        name: "Timed Cut".to_string(),
        body: CompositionKind::Timed {
            timeline: Timeline {
                width: 1080,
                height: 1920,
                background: ColorRgba::from_u8(16, 18, 22, 255),
                frame_rate: FrameRate::FPS_30,
                duration: Ticks::from_seconds(5).expect("5s"),
                tracks: Vec::new(),
            },
        },
    };

    for comp in [&static_comp, &timed_comp] {
        let cmd = ProtoCommand::CreateComposition {
            composition: comp.clone(),
        };
        cmd.validate().expect("valid CreateComposition command");
        let json = cmd.to_json_pretty().expect("serialize CreateComposition");
        let parsed = ProtoCommand::from_json_str(&json).expect("roundtrip CreateComposition");
        assert_eq!(parsed, cmd);

        let created_diff = DiffOp::CompositionCreated {
            composition: comp.clone(),
        };
        created_diff.validate().expect("valid CompositionCreated");
        let created_json = serde_json::to_string(&created_diff).expect("serialize diff");
        let created_back: DiffOp =
            serde_json::from_str(&created_json).expect("deserialize CompositionCreated");
        assert_eq!(created_back, created_diff);

        let removed_diff = DiffOp::CompositionRemoved {
            composition_id: comp.id.clone(),
        };
        removed_diff.validate().expect("valid CompositionRemoved");
        let removed_json = serde_json::to_string(&removed_diff).expect("serialize removed diff");
        let removed_back: DiffOp =
            serde_json::from_str(&removed_json).expect("deserialize CompositionRemoved");
        assert_eq!(removed_back, removed_diff);
    }

    // Adversarial invalid compositions & diff ops must be rejected statically
    let empty_pages_comp = Composition {
        id: "comp-empty".to_string(),
        name: "Zero Pages".to_string(),
        body: CompositionKind::Static { pages: Vec::new() },
    };
    assert!(
        ProtoCommand::CreateComposition {
            composition: empty_pages_comp,
        }
        .validate()
        .is_err(),
        "static composition with 0 pages must fail validation"
    );

    let traversal_id_comp = Composition {
        id: "../escape".to_string(),
        name: "Escape".to_string(),
        body: static_comp.body.clone(),
    };
    assert!(
        ProtoCommand::CreateComposition {
            composition: traversal_id_comp,
        }
        .validate()
        .is_err(),
        "composition with path-traversal id must fail validation"
    );

    let zero_duration_timed = Composition {
        id: "comp-zero-dur".to_string(),
        name: "Zero Duration".to_string(),
        body: CompositionKind::Timed {
            timeline: Timeline {
                width: 1080,
                height: 1920,
                background: ColorRgba::from_u8(0, 0, 0, 255),
                frame_rate: FrameRate::FPS_30,
                duration: Ticks::ZERO,
                tracks: Vec::new(),
            },
        },
    };
    assert!(
        ProtoCommand::CreateComposition {
            composition: zero_duration_timed,
        }
        .validate()
        .is_err(),
        "timed composition with zero duration must fail validation"
    );

    assert!(
        DiffOp::CompositionRemoved {
            composition_id: "../escape".to_string(),
        }
        .validate()
        .is_err(),
        "CompositionRemoved with traversal id must fail validation"
    );
}

#[test]
fn fluent_deliverables_sidebar_keys_localized_in_en_es_and_bcp47_fallback() {
    let mut catalog = I18nCatalog::bundled().expect("load bundled Fluent catalogs");

    let plain_keys = [
        "resource-section-deliverables",
        "deliverable-kind-static",
        "deliverable-kind-timed",
        "deliverables-create-name-placeholder",
        "deliverables-create-static",
        "deliverables-create-static-tooltip",
        "deliverables-create-timed",
        "deliverables-create-timed-tooltip",
        "deliverables-rename-button",
        "deliverables-rename-placeholder",
        "deliverables-rename-confirm",
        "deliverables-rename-cancel",
        "deliverables-empty-hint",
        "deliverables-default-page-name",
        "deliverables-tx-create-static",
        "deliverables-tx-create-timed",
        "deliverables-tx-rename",
        "deliverables-active-none",
    ];

    let mut en_vals = Vec::new();
    for key in plain_keys {
        let val = catalog.lookup(key);
        assert!(
            !val.is_empty() && val != key,
            "missing English translation for Fluent key `{key}`"
        );
        assert!(
            !val.contains('\u{2068}') && !val.contains('\u{2069}'),
            "Fluent key `{key}` must not contain bidi isolate characters"
        );
        en_vals.push((key, val));
    }

    let mut idx_args = FluentArgs::new();
    idx_args.set("index", 3_i64);
    let en_default_static = catalog.lookup_args("deliverables-default-static-name", &idx_args);
    let en_default_timed = catalog.lookup_args("deliverables-default-timed-name", &idx_args);
    assert!(en_default_static.contains('3') && en_default_static != "deliverables-default-static-name");
    assert!(en_default_timed.contains('3') && en_default_timed != "deliverables-default-timed-name");

    let mut name_args = FluentArgs::new();
    name_args.set("name", "Carousel Deck");
    let en_rename_tip = catalog.lookup_args("deliverables-rename-tooltip", &name_args);
    assert!(en_rename_tip.contains("Carousel Deck") && en_rename_tip != "deliverables-rename-tooltip");

    let mut active_args = FluentArgs::new();
    active_args.set("name", "Carousel Deck");
    active_args.set("kind", catalog.lookup("deliverable-kind-static"));
    let en_active = catalog.lookup_args("deliverables-active-indicator", &active_args);
    assert!(en_active.contains("Carousel Deck") && en_active.contains("Static"));

    // Switch to Spanish (`es`) and verify distinct localized strings for every key
    catalog.set_locale("es").expect("switch to es");
    for (key, en_val) in &en_vals {
        let es_val = catalog.lookup(key);
        assert!(
            !es_val.is_empty() && es_val != *key,
            "missing Spanish translation for Fluent key `{key}`"
        );
        assert!(!es_val.contains('\u{2068}') && !es_val.contains('\u{2069}'));
        assert_ne!(
            en_val, &es_val,
            "Fluent key `{key}` must localize between en and es (both were `{en_val}`)"
        );
    }

    let es_default_static = catalog.lookup_args("deliverables-default-static-name", &idx_args);
    let es_default_timed = catalog.lookup_args("deliverables-default-timed-name", &idx_args);
    assert!(es_default_static.contains('3') && es_default_static != en_default_static);
    assert!(es_default_timed.contains('3') && es_default_timed != en_default_timed);

    let es_rename_tip = catalog.lookup_args("deliverables-rename-tooltip", &name_args);
    assert!(es_rename_tip.contains("Carousel Deck") && es_rename_tip != en_rename_tip);

    let mut es_active_args = FluentArgs::new();
    es_active_args.set("name", "Carousel Deck");
    es_active_args.set("kind", catalog.lookup("deliverable-kind-static"));
    let es_active = catalog.lookup_args("deliverables-active-indicator", &es_active_args);
    assert!(es_active.contains("Carousel Deck") && es_active != en_active);

    // Generic BCP-47 fallback: regional Spanish -> es; unsupported locale -> en
    assert_eq!(catalog.set_locale("es-AR").expect("set es-AR"), "es");
    assert_eq!(catalog.lookup("deliverables-create-static"), catalog.lookup_for("es", "deliverables-create-static", None));
    assert_eq!(catalog.set_locale("ja-JP").expect("set ja-JP"), "en");
    assert_eq!(catalog.lookup("deliverables-create-static"), en_vals.iter().find(|(k, _)| *k == "deliverables-create-static").expect("en val").1);
}

#[tokio::test]
async fn daemon_create_rename_undo_redo_and_live_ws_mirror_sync() {
    let zondad_bin = ensure_bin("zondad", "zondad");
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };

    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn zondad");
    let created_proj = conn
        .new_project("Fresh Empty Project", None, Some(&config_dir), Some(&projects_dir))
        .await
        .expect("create fresh empty project via zondad");
    let canonical_proj = PathBuf::from(&created_proj.project_dir);
    assert_eq!(created_proj.revision, 0);
    assert!(created_proj.project.compositions.is_empty());
    assert!(created_proj.project.deliverables.is_empty());

    let mut mirror = ReadOnlyMirror::baseline(&conn, &canonical_proj)
        .await
        .expect("baseline read-only mirror");
    assert_eq!(mirror.revision(), 0);

    let mut ws = conn
        .connect_ws(Some(&canonical_proj))
        .await
        .expect("connect authenticated ws");
    let hello = ws
        .next_event()
        .await
        .expect("ws open")
        .expect("hello frame");
    assert!(matches!(hello, WsEvent::Hello { .. }));

    let (bridge, initial_ev) = DaemonBridge::start(
        paths.clone(),
        Some(canonical_proj.clone()),
        Duration::from_secs(5),
    );
    assert!(matches!(
        initial_ev,
        Some(BridgeEvent::Connected { ws_live: true, .. })
    ));
    let wake_count = Arc::new(AtomicUsize::new(0));
    let wake_counter = Arc::clone(&wake_count);
    bridge.set_waker(Arc::new(move || {
        wake_counter.fetch_add(1, Ordering::SeqCst);
    }));

    // 1. Atomic Create Static Deliverable on an empty Project (rev 0 -> 1)
    let create_static = build_create_deliverable_transaction(
        mirror.project(),
        DeliverableCompositionKind::Static,
        "Hero Poster",
        "Page 1",
        "Create static deliverable".to_string(),
    )
    .expect("build create static tx");
    let resp1 = conn
        .dispatch_tx(&canonical_proj, &create_static.transaction)
        .await
        .expect("dispatch create static deliverable tx");
    assert_eq!(resp1.base_revision, 0);
    assert_eq!(resp1.revision, 1);
    assert!(
        resp1
            .diff
            .ops
            .iter()
            .any(|op| matches!(op, DiffOp::CompositionCreated { .. })),
        "create deliverable diff must emit CompositionCreated"
    );
    assert!(
        resp1
            .diff
            .ops
            .iter()
            .any(|op| matches!(op, DiffOp::DeliverableCreated { .. })),
        "create deliverable diff must emit DeliverableCreated"
    );

    let ws_ev1 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws diff 1 timeout")
        .expect("ws active")
        .expect("decode ws diff 1");
    let outcome1 = mirror
        .reconcile_ws_event_detailed(&conn, &ws_ev1)
        .await
        .expect("reconcile create static diff");
    assert_eq!(
        outcome1,
        Some(MirrorSyncOutcome::Applied { revision: 1 }),
        "CreateComposition + CreateDeliverable must apply incrementally without HTTP resync"
    );
    assert_eq!(mirror.project().compositions.len(), 1);
    assert_eq!(mirror.project().deliverables.len(), 1);
    assert_eq!(
        mirror.project().deliverables[&create_static.deliverable_id].name,
        "Hero Poster"
    );

    // Wait for DaemonBridge live WS sync + waker notification
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut bridge_synced = false;
    while Instant::now() < deadline {
        for ev in bridge.drain_events() {
            if let BridgeEvent::MirrorSynced { mirror: m, .. } = ev
                && m.revision() >= 1
            {
                bridge_synced = true;
            }
        }
        if bridge_synced && wake_count.load(Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        bridge_synced && wake_count.load(Ordering::SeqCst) > 0,
        "live WS diff must wake DaemonBridge UI immediately"
    );

    // 2. Atomic Create Timed Deliverable (rev 1 -> 2)
    let create_timed = build_create_deliverable_transaction(
        mirror.project(),
        DeliverableCompositionKind::Timed,
        "Promo Reel",
        "Page 1",
        "Create timed deliverable".to_string(),
    )
    .expect("build create timed tx");
    let resp2 = conn
        .dispatch_tx(&canonical_proj, &create_timed.transaction)
        .await
        .expect("dispatch create timed deliverable tx");
    assert_eq!(resp2.revision, 2);

    let ws_ev2 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws diff 2 timeout")
        .expect("ws active")
        .expect("decode ws diff 2");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_ev2)
            .await
            .expect("reconcile create timed diff"),
        Some(MirrorSyncOutcome::Applied { revision: 2 })
    );
    let list_after_create = list_project_deliverables(mirror.project(), None);
    assert_eq!(list_after_create.len(), 2);
    assert_eq!(list_after_create[0].kind, DeliverableCompositionKind::Static);
    assert_eq!(list_after_create[1].kind, DeliverableCompositionKind::Timed);

    // 3. Rename Deliverable (rev 2 -> 3)
    let rename_tx = build_rename_deliverable_transaction(
        mirror.project(),
        &create_static.deliverable_id,
        "Launch Poster v2",
        "Rename deliverable".to_string(),
    )
    .expect("build rename tx");
    let resp3 = conn
        .dispatch_tx(&canonical_proj, &rename_tx)
        .await
        .expect("dispatch rename deliverable tx");
    assert_eq!(resp3.revision, 3);
    let ws_ev3 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws diff 3 timeout")
        .expect("ws active")
        .expect("decode ws diff 3");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_ev3)
            .await
            .expect("reconcile rename diff"),
        Some(MirrorSyncOutcome::Applied { revision: 3 })
    );
    assert_eq!(
        mirror.project().deliverables[&create_static.deliverable_id].name,
        "Launch Poster v2"
    );

    // 4. Undo Rename (rev 3 -> 4)
    let undo1 = conn.undo(&canonical_proj).await.expect("undo rename");
    assert_eq!(undo1.revision, 4);
    let ws_ev4 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws undo 1 timeout")
        .expect("ws active")
        .expect("decode ws undo 1");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_ev4)
            .await
            .expect("reconcile undo rename"),
        Some(MirrorSyncOutcome::Applied { revision: 4 })
    );
    assert_eq!(
        mirror.project().deliverables[&create_static.deliverable_id].name,
        "Hero Poster"
    );

    // 5. Undo Create Timed Deliverable -> atomically removes Deliverable THEN Composition (rev 4 -> 5)
    let undo2 = conn
        .undo(&canonical_proj)
        .await
        .expect("undo create timed deliverable");
    assert_eq!(undo2.revision, 5);
    assert!(
        undo2
            .diff
            .ops
            .iter()
            .any(|op| matches!(op, DiffOp::DeliverableRemoved { .. })),
        "undo create deliverable must emit DeliverableRemoved"
    );
    assert!(
        undo2
            .diff
            .ops
            .iter()
            .any(|op| matches!(op, DiffOp::CompositionRemoved { .. })),
        "undo create deliverable must emit CompositionRemoved"
    );
    let ws_ev5 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws undo 2 timeout")
        .expect("ws active")
        .expect("decode ws undo 2");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_ev5)
            .await
            .expect("reconcile undo create timed"),
        Some(MirrorSyncOutcome::Applied { revision: 5 })
    );
    assert!(!mirror.project().deliverables.contains_key(&create_timed.deliverable_id));
    assert!(!mirror.project().compositions.contains_key(&create_timed.composition_id));

    // 6. Redo Create Timed Deliverable -> atomically recreates Composition THEN Deliverable (rev 5 -> 6)
    let redo1 = conn
        .redo(&canonical_proj)
        .await
        .expect("redo create timed deliverable");
    assert_eq!(redo1.revision, 6);
    let ws_ev6 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws redo timeout")
        .expect("ws active")
        .expect("decode ws redo");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_ev6)
            .await
            .expect("reconcile redo create timed"),
        Some(MirrorSyncOutcome::Applied { revision: 6 })
    );
    assert!(mirror.project().deliverables.contains_key(&create_timed.deliverable_id));
    assert!(mirror.project().compositions.contains_key(&create_timed.composition_id));

    // 7. Adversarial: duplicate composition ID rejected with zero mutation
    let dup_comp = mirror.project().compositions[&create_static.composition_id].clone();
    let dup_tx = Transaction::single(
        "Duplicate composition",
        ProtoCommand::CreateComposition {
            composition: dup_comp,
        },
    )
    .expect("syntactically valid dup tx");
    assert!(
        conn.dispatch_tx(&canonical_proj, &dup_tx).await.is_err(),
        "duplicate composition ID must be rejected by zondad"
    );

    // 8. Adversarial: multi-command Transaction rollback on second command failure leaves ZERO partial composition
    let orphan_comp = Composition {
        id: "comp-should-rollback".to_string(),
        name: "Rollback Comp".to_string(),
        body: CompositionKind::Static {
            pages: vec![Page {
                id: "page-1".to_string(),
                name: "Page 1".to_string(),
                width: 320,
                height: 240,
                background: ColorRgba::from_u8(10, 10, 10, 255),
                layers: Vec::new(),
            }],
        },
    };
    let broken_deliv = Deliverable {
        id: "deliv-broken".to_string(),
        name: "Broken".to_string(),
        composition_id: "comp-does-not-exist".to_string(),
        format: ExportFormat::Png,
        width: 320,
        height: 240,
        copy_docs: Vec::new(),
    };
    let partial_tx = Transaction::new(
        "Should atomically roll back",
        vec![
            ProtoCommand::CreateComposition {
                composition: orphan_comp,
            },
            ProtoCommand::CreateDeliverable {
                deliverable: broken_deliv,
            },
        ],
    )
    .expect("syntactically valid partial tx");
    assert!(
        conn.dispatch_tx(&canonical_proj, &partial_tx).await.is_err(),
        "transaction referencing missing composition must be rejected atomically"
    );
    let snap_after_reject = conn
        .snapshot(&canonical_proj)
        .await
        .expect("snapshot after rejected tx");
    assert_eq!(snap_after_reject.revision, 6);
    assert!(
        !snap_after_reject
            .project
            .compositions
            .contains_key("comp-should-rollback"),
        "failed CreateDeliverable must roll back CreateComposition with zero partial mutation"
    );

    // 9. External client edit over a separate connection propagates via live WS diff (rev 6 -> 7)
    let external_conn = DaemonConnection::connect_existing(&runtime_dir)
        .await
        .expect("connect second client");
    let ext_rename = build_rename_deliverable_transaction(
        mirror.project(),
        &create_timed.deliverable_id,
        "Director Cut",
        "External rename".to_string(),
    )
    .expect("build external rename tx");
    let ext_resp = external_conn
        .dispatch_tx(&canonical_proj, &ext_rename)
        .await
        .expect("dispatch external rename");
    assert_eq!(ext_resp.revision, 7);

    let ws_ev7 = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws external rename timeout")
        .expect("ws active")
        .expect("decode ws external rename");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_ev7)
            .await
            .expect("reconcile external rename"),
        Some(MirrorSyncOutcome::Applied { revision: 7 })
    );
    assert_eq!(
        mirror.project().deliverables[&create_timed.deliverable_id].name,
        "Director Cut"
    );

    // Verify zonda.json on disk matches live mirror (ignoring wall-clock `updated_at`, which
    // advances on disk during daemon commits across a 1-second boundary and is not in DocumentDiff)
    let (_, mut persisted) =
        load_project_dir(&canonical_proj).expect("reload persisted zonda.json");
    assert!(
        persisted.updated_at >= mirror.project().updated_at,
        "persisted updated_at must not regress"
    );
    persisted.updated_at = mirror.project().updated_at.clone();
    assert_eq!(persisted, *mirror.project());

    let _ = ws.close().await;
    conn.shutdown().await.expect("shutdown test daemon");
}

#[test]
fn headless_rune_deliverables_sidebar_list_create_rename_switch_en_es_and_goldens_e2e() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let root = repo_root();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let project_dir = projects_dir.join("DeliverablesStudio");

    let (canonical_proj, _) = create_deliverables_workspace_project(&project_dir);

    // --- Run 1: Left Sidebar Deliverables list in English (`en`) ---
    let en_snap = tmp.path().join("u3a_deliverables_en.png");
    let en_tree_path = tmp.path().join("u3a_deliverables_en.json");
    let en_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--snap",
            en_snap.to_str().expect("en snap"),
            "--tree",
            en_tree_path.to_str().expect("en tree"),
            "--fps",
            "120",
            "--at",
            "0.20",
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
            canonical_proj.to_str().expect("project"),
            "--deliverable",
            "deliv-static",
            "--layout",
            "chat-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui deliverables en");
    let en_stderr = String::from_utf8_lossy(&en_out.stderr);
    assert!(
        en_out.status.success(),
        "zonda-ui deliverables en failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&en_out.stdout),
        en_stderr
    );

    let en_tree = read_verified_tree(&en_tree_path);
    for expected_key in [
        "pane-slot-resources",
        "pane-slot-chat",
        "pane-slot-canvas",
        "resource-slot-deliverables",
        "deliverables-list",
        "deliverables-create-form",
        "deliverables-create-name-input",
        "btn-deliverable-create-static",
        "btn-deliverable-create-timed",
        "deliverable-item-deliv-static",
        "deliverable-name-deliv-static",
        "deliverable-kind-badge-deliv-static",
        "btn-deliverable-rename-deliv-static",
        "deliverable-item-deliv-timed",
        "deliverable-name-deliv-timed",
        "deliverable-kind-badge-deliv-timed",
        "btn-deliverable-rename-deliv-timed",
        "chat-active-deliverable-badge",
        "canvas-active-deliverable-badge",
        "slot-slide-strip",
    ] {
        assert!(
            find_element(&en_tree, expected_key).is_some(),
            "expected key `{expected_key}` in EN Deliverables sidebar tree"
        );
    }
    assert!(
        find_element(&en_tree, "deliverables-empty-state").is_none(),
        "empty state must not render when project has deliverables"
    );
    assert!(
        find_element(&en_tree, "slot-video-transport").is_none(),
        "static active deliverable must render Slide Strip, not video transport"
    );

    // Verify pane geometric containment across Resources, Chat, and Canvas
    let resources_rect = element_rect(&en_tree, "pane-slot-resources");
    let chat_rect = element_rect(&en_tree, "pane-slot-chat");
    let canvas_rect = element_rect(&en_tree, "pane-slot-canvas");
    assert!(rect_contains(
        resources_rect,
        element_rect(&en_tree, "deliverables-list")
    ));
    assert!(rect_contains(
        resources_rect,
        element_rect(&en_tree, "deliverables-create-form")
    ));
    assert!(rect_contains(
        chat_rect,
        element_rect(&en_tree, "chat-active-deliverable-badge")
    ));
    assert!(rect_contains(
        canvas_rect,
        element_rect(&en_tree, "canvas-active-deliverable-badge")
    ));

    // Verify static vs timed indicators and initial active selection across all 3 panes
    assert_eq!(
        element_visible_text(&en_tree, "deliverable-name-deliv-static"),
        "Carousel Deck"
    );
    assert_eq!(
        element_visible_text(&en_tree, "deliverable-kind-badge-deliv-static"),
        "Static"
    );
    assert_eq!(
        element_visible_text(&en_tree, "deliverable-name-deliv-timed"),
        "Reel Master"
    );
    assert_eq!(
        element_visible_text(&en_tree, "deliverable-kind-badge-deliv-timed"),
        "Timed"
    );
    assert_eq!(
        find_element(&en_tree, "deliverable-item-deliv-static")
            .and_then(|e| e.get("itemSelected"))
            .and_then(Value::as_bool),
        Some(true)
    );
    // Rune emits `itemSelected: true` only when selected and omits the field when false (tree.rs:109-111).
    assert_ne!(
        find_element(&en_tree, "deliverable-item-deliv-timed")
            .and_then(|e| e.get("itemSelected"))
            .and_then(Value::as_bool),
        Some(true)
    );
    assert!(
        element_visible_text(&en_tree, "chat-active-deliverable-badge").contains("Carousel Deck"),
        "Chat pane badge must reflect active Deliverable"
    );
    assert!(
        element_visible_text(&en_tree, "canvas-active-deliverable-badge").contains("Carousel Deck"),
        "Canvas pane badge must reflect active Deliverable"
    );
    let en_img = image::open(&en_snap).expect("open en snap");

    // --- Run 2: Left Sidebar Deliverables list in Spanish (`es`) ---
    let es_snap = tmp.path().join("u3a_deliverables_es.png");
    let es_tree_path = tmp.path().join("u3a_deliverables_es.json");
    let es_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--snap",
            es_snap.to_str().expect("es snap"),
            "--tree",
            es_tree_path.to_str().expect("es tree"),
            "--fps",
            "120",
            "--at",
            "0.20",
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
            canonical_proj.to_str().expect("project"),
            "--deliverable",
            "deliv-static",
            "--layout",
            "chat-first",
            "--locale",
            "es",
        ])
        .output()
        .expect("run zonda-ui deliverables es");
    let es_stderr = String::from_utf8_lossy(&es_out.stderr);
    assert!(
        es_out.status.success(),
        "zonda-ui deliverables es failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&es_out.stdout),
        es_stderr
    );

    let es_tree = read_verified_tree(&es_tree_path);
    assert_eq!(
        element_visible_text(&es_tree, "deliverable-kind-badge-deliv-static"),
        "Estática"
    );
    assert_eq!(
        element_visible_text(&es_tree, "deliverable-kind-badge-deliv-timed"),
        "Temporal"
    );
    let mut es_texts = Vec::new();
    collect_tree_strings(&es_tree, &mut es_texts);
    let mut catalog_es = I18nCatalog::bundled().expect("bundled catalog");
    catalog_es.set_locale("es").expect("set es");
    for key in [
        "resource-section-deliverables",
        "deliverable-kind-static",
        "deliverable-kind-timed",
        "deliverables-create-static",
        "deliverables-create-timed",
        "deliverables-rename-button",
    ] {
        let localized = catalog_es.lookup(key);
        assert!(
            es_texts.iter().any(|t| t.contains(&localized)),
            "ES Deliverables sidebar tree must localize `{key}` (`{localized}`), got: {es_texts:?}"
        );
    }
    let es_img = image::open(&es_snap).expect("open es snap");

    // --- Run 3: Scripted Switch -> Create Static -> Create Timed -> Cancel Rename -> Confirm Rename -> Select Renamed ---
    let ops_script = tmp.path().join("u3a_deliverables_ops_script.json");
    fs::write(
        &ops_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "deliverable-item-deliv-timed", "hold": 0.02},
            {"t": 0.18, "type": "tap", "key": "deliverables-create-name-input", "hold": 0.02},
            {"t": 0.22, "type": "type", "text": "Hero Poster", "every": 0.012},
            {"t": 0.40, "type": "tap", "key": "btn-deliverable-create-static", "hold": 0.02},
            {"t": 0.60, "type": "tap", "key": "deliverables-create-name-input", "hold": 0.02},
            {"t": 0.64, "type": "type", "text": "Teaser Cut", "every": 0.012},
            {"t": 0.82, "type": "tap", "key": "btn-deliverable-create-timed", "hold": 0.02},
            {"t": 1.02, "type": "tap", "key": "btn-deliverable-rename-deliv-1", "hold": 0.02},
            {"t": 1.12, "type": "tap", "key": "btn-deliverable-rename-cancel-deliv-1", "hold": 0.02},
            {"t": 1.22, "type": "tap", "key": "btn-deliverable-rename-deliv-1", "hold": 0.02},
            {"t": 1.28, "type": "tap", "key": "deliverable-rename-input-deliv-1", "hold": 0.02},
            {"t": 1.32, "type": "type", "text": "Launch Poster", "every": 0.012},
            {"t": 1.54, "type": "tap", "key": "btn-deliverable-rename-confirm-deliv-1", "hold": 0.02},
            {"t": 1.70, "type": "tap", "key": "deliverable-item-deliv-1", "hold": 0.02}
        ]"#,
    )
    .expect("write u3a ops script");

    let ops_snap = tmp.path().join("u3a_deliverables_after_ops_en.png");
    let ops_tree_base = tmp.path().join("u3a_deliverables_ops_tree.json");
    let ops_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            ops_script.to_str().expect("ops script"),
            "--snap",
            ops_snap.to_str().expect("ops snap"),
            "--tree",
            ops_tree_base.to_str().expect("ops tree"),
            "--tree-at",
            "0.14,0.56,0.98,1.08,1.18",
            "--fps",
            "120",
            "--at",
            "1.86",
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
            canonical_proj.to_str().expect("project"),
            "--deliverable",
            "deliv-static",
            "--layout",
            "chat-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui deliverables ops script");
    let ops_stderr = String::from_utf8_lossy(&ops_out.stderr);
    assert!(
        ops_out.status.success(),
        "zonda-ui deliverables ops script failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&ops_out.stdout),
        ops_stderr
    );

    let step0_switched_timed =
        read_verified_tree(&tmp.path().join("u3a_deliverables_ops_tree.0.json"));
    let step1_created_static =
        read_verified_tree(&tmp.path().join("u3a_deliverables_ops_tree.1.json"));
    let step2_created_timed =
        read_verified_tree(&tmp.path().join("u3a_deliverables_ops_tree.2.json"));
    let step3_rename_open =
        read_verified_tree(&tmp.path().join("u3a_deliverables_ops_tree.3.json"));
    let step4_rename_cancelled =
        read_verified_tree(&tmp.path().join("u3a_deliverables_ops_tree.4.json"));
    let step5_final = read_verified_tree(&ops_tree_base);

    // Step 0: Clicking deliv-timed switched active Deliverable across Resources, Chat, and Canvas
    assert_eq!(
        find_element(&step0_switched_timed, "deliverable-item-deliv-timed")
            .and_then(|e| e.get("itemSelected"))
            .and_then(Value::as_bool),
        Some(true)
    );
    // Rune emits `itemSelected: true` only when selected and omits the field when false (tree.rs:109-111).
    assert_ne!(
        find_element(&step0_switched_timed, "deliverable-item-deliv-static")
            .and_then(|e| e.get("itemSelected"))
            .and_then(Value::as_bool),
        Some(true)
    );
    assert!(
        element_visible_text(&step0_switched_timed, "chat-active-deliverable-badge")
            .contains("Reel Master")
    );
    assert!(
        element_visible_text(&step0_switched_timed, "canvas-active-deliverable-badge")
            .contains("Reel Master")
    );
    assert!(find_element(&step0_switched_timed, "slot-video-transport").is_some());
    assert!(find_element(&step0_switched_timed, "slot-slide-strip").is_none());

    // Step 1: Creating static Deliverable updated sidebar from WS diff and activated it across panes
    assert!(find_element(&step1_created_static, "deliverable-item-deliv-1").is_some());
    assert_eq!(
        element_visible_text(&step1_created_static, "deliverable-name-deliv-1"),
        "Hero Poster"
    );
    assert_eq!(
        element_visible_text(&step1_created_static, "deliverable-kind-badge-deliv-1"),
        "Static"
    );
    assert_eq!(
        find_element(&step1_created_static, "deliverable-item-deliv-1")
            .and_then(|e| e.get("itemSelected"))
            .and_then(Value::as_bool),
        Some(true)
    );
    assert!(
        element_visible_text(&step1_created_static, "chat-active-deliverable-badge")
            .contains("Hero Poster")
    );
    assert!(find_element(&step1_created_static, "slot-slide-strip").is_some());

    // Step 2: Creating timed Deliverable updated sidebar from WS diff and swapped Canvas to timed transport
    assert!(find_element(&step2_created_timed, "deliverable-item-deliv-2").is_some());
    assert_eq!(
        element_visible_text(&step2_created_timed, "deliverable-name-deliv-2"),
        "Teaser Cut"
    );
    assert_eq!(
        element_visible_text(&step2_created_timed, "deliverable-kind-badge-deliv-2"),
        "Timed"
    );
    assert_eq!(
        find_element(&step2_created_timed, "deliverable-item-deliv-2")
            .and_then(|e| e.get("itemSelected"))
            .and_then(Value::as_bool),
        Some(true)
    );
    assert!(
        element_visible_text(&step2_created_timed, "chat-active-deliverable-badge")
            .contains("Teaser Cut")
    );
    assert!(find_element(&step2_created_timed, "slot-video-transport").is_some());

    // Step 3: Clicking inline Rename opened rename input + confirm/cancel buttons
    assert!(find_element(&step3_rename_open, "deliverable-rename-input-deliv-1").is_some());
    assert!(find_element(&step3_rename_open, "btn-deliverable-rename-confirm-deliv-1").is_some());
    assert!(find_element(&step3_rename_open, "btn-deliverable-rename-cancel-deliv-1").is_some());

    // Step 4: Cancelling rename closed inline controls without mutating deliverable name
    assert!(find_element(&step4_rename_cancelled, "deliverable-rename-input-deliv-1").is_none());
    assert_eq!(
        element_visible_text(&step4_rename_cancelled, "deliverable-name-deliv-1"),
        "Hero Poster"
    );

    // Step 5: Confirmed rename updated sidebar & cross-pane badges, and closed inline rename input
    assert!(find_element(&step5_final, "deliverable-rename-input-deliv-1").is_none());
    assert_eq!(
        element_visible_text(&step5_final, "deliverable-name-deliv-1"),
        "Launch Poster"
    );
    assert_eq!(
        find_element(&step5_final, "deliverable-item-deliv-1")
            .and_then(|e| e.get("itemSelected"))
            .and_then(Value::as_bool),
        Some(true)
    );
    assert!(
        element_visible_text(&step5_final, "chat-active-deliverable-badge")
            .contains("Launch Poster")
    );
    assert!(
        element_visible_text(&step5_final, "canvas-active-deliverable-badge")
            .contains("Launch Poster")
    );
    assert!(find_element(&step5_final, "slot-slide-strip").is_some());

    let ops_img = image::open(&ops_snap).expect("open ops snap");

    // Verify all 3 UI mutations persisted to zonda.json and are cleanly undoable via zondad
    let (_, persisted) = load_project_dir(&canonical_proj).expect("reload persisted zonda.json");
    assert_eq!(persisted.deliverables.len(), 4);
    assert_eq!(persisted.compositions.len(), 4);
    assert_eq!(persisted.deliverables["deliv-1"].name, "Launch Poster");
    assert_eq!(persisted.deliverables["deliv-2"].name, "Teaser Cut");
    assert!(matches!(
        persisted.compositions["comp-1"].body,
        CompositionKind::Static { .. }
    ));
    assert!(matches!(
        persisted.compositions["comp-2"].body,
        CompositionKind::Timed { .. }
    ));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt for undo verification");
    rt.block_on(async {
        let conn = DaemonConnection::connect_existing(&runtime_dir)
            .await
            .expect("connect to live zondad");
        let snap = conn.snapshot(&canonical_proj).await.expect("snapshot");
        assert_eq!(snap.revision, 3);
        assert!(snap.can_undo);

        // Undo rename -> "Hero Poster"
        let _ = conn.undo(&canonical_proj).await.expect("undo rename");
        let s1 = conn.snapshot(&canonical_proj).await.expect("snap after undo 1");
        assert_eq!(s1.project.deliverables["deliv-1"].name, "Hero Poster");

        // Undo create timed -> removes deliv-2 and comp-2
        let _ = conn.undo(&canonical_proj).await.expect("undo create timed");
        let s2 = conn.snapshot(&canonical_proj).await.expect("snap after undo 2");
        assert!(!s2.project.deliverables.contains_key("deliv-2"));
        assert!(!s2.project.compositions.contains_key("comp-2"));

        // Undo create static -> removes deliv-1 and comp-1
        let _ = conn.undo(&canonical_proj).await.expect("undo create static");
        let s3 = conn.snapshot(&canonical_proj).await.expect("snap after undo 3");
        assert_eq!(s3.project.deliverables.len(), 2);
        assert_eq!(s3.project.compositions.len(), 2);
    });

    // --- Run 4: Empty Project shows empty state and creates first Static Deliverable ---
    let empty_proj_dir = projects_dir.join("EmptyDeliverablesProject");
    let (canonical_empty, _) =
        init_project_in_dir(&empty_proj_dir, "Empty Project", "2026-12-16T00:00:00Z")
            .expect("init empty project");
    let empty_script = tmp.path().join("u3a_empty_create_script.json");
    fs::write(
        &empty_script,
        r#"[
            {"t": 0.16, "type": "tap", "key": "deliverables-create-name-input", "hold": 0.02},
            {"t": 0.20, "type": "type", "text": "First Graphic", "every": 0.012},
            {"t": 0.40, "type": "tap", "key": "btn-deliverable-create-static", "hold": 0.02}
        ]"#,
    )
    .expect("write empty create script");
    let empty_tree_base = tmp.path().join("u3a_empty_create_tree.json");
    let empty_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            empty_script.to_str().expect("empty script"),
            "--tree",
            empty_tree_base.to_str().expect("empty tree"),
            "--tree-at",
            "0.10",
            "--fps",
            "120",
            "--at",
            "0.58",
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
            canonical_empty.to_str().expect("empty project"),
            "--layout",
            "chat-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui empty project create");
    let empty_stderr = String::from_utf8_lossy(&empty_out.stderr);
    assert!(
        empty_out.status.success(),
        "zonda-ui empty project create failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&empty_out.stdout),
        empty_stderr
    );
    let empty_before = read_verified_tree(&tmp.path().join("u3a_empty_create_tree.0.json"));
    let empty_after = read_verified_tree(&empty_tree_base);
    assert!(
        find_element(&empty_before, "deliverables-empty-state").is_some(),
        "empty project must render deliverables-empty-state before creation"
    );
    assert!(
        find_element(&empty_after, "deliverables-empty-state").is_none(),
        "empty state must disappear immediately after creating first deliverable"
    );
    assert_eq!(
        element_visible_text(&empty_after, "deliverable-name-deliv-1"),
        "First Graphic"
    );
    assert!(find_element(&empty_after, "slot-slide-strip").is_some());
    let (_, empty_persisted) = load_project_dir(&canonical_empty).expect("reload empty project");
    assert_eq!(empty_persisted.deliverables.len(), 1);
    assert_eq!(empty_persisted.compositions.len(), 1);

    // --- Verify (or generate when ZONDA_UPDATE_GOLDENS=1) all 3 U3a snapshot goldens ---
    let golden_checks = [
        ("u3a_deliverables_sidebar_en_golden.png", &en_snap, &en_img),
        ("u3a_deliverables_sidebar_es_golden.png", &es_snap, &es_img),
        (
            "u3a_deliverables_after_ops_en_golden.png",
            &ops_snap,
            &ops_img,
        ),
    ];
    for (golden_name, actual_path, actual_img) in golden_checks {
        let golden_path = root.join("tests").join("snapshots").join(golden_name);
        if should_update_goldens() {
            fs::copy(actual_path, &golden_path).expect("write U3a snapshot golden");
        }
        assert!(
            golden_path.is_file(),
            "missing U3a snapshot golden at {}",
            golden_path.display()
        );
        let golden_img = image::open(&golden_path).expect("open golden png");
        let (psnr, max_delta) = compute_psnr_and_max_delta(actual_img, &golden_img);
        assert!(
            max_delta <= 2 || psnr >= 45.0,
            "snapshot `{golden_name}` drifted from golden: max_delta={max_delta}, psnr={psnr:.2} dB"
        );
    }

    // --- Enforce 120Hz hardware frame-budget gate on `local` reference hardware ---
    if should_enforce_120hz_frame_budget() {
        for (label, stderr) in [
            ("U3a EN sidebar", &en_stderr),
            ("U3a ES sidebar", &es_stderr),
            ("U3a scripted ops", &ops_stderr),
            ("U3a empty project create", &empty_stderr),
        ] {
            let (over, total) = parse_over_budget_frames(stderr)
                .unwrap_or_else(|| panic!("expected Rune frame-budget summary in {label} stderr"));
            assert!(total > 0);
            assert_eq!(over, 0, "{label} had frames > 8.33 ms:\n{stderr}");
        }
    }

    shutdown_test_daemon(&runtime_dir);
}
