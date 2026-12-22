use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use image::GenericImageView;
use serde_json::Value;
use tempfile::TempDir;
use tokio::time::timeout;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable, ExportFormat, Layer, LayerKind,
    Page, Project, Transform2D, import_image_copy, init_project_in_dir, load_project_dir,
    save_project_dir, write_copy_doc_atomic,
};
use zonda_proto::{Command as ProtoCommand, DiffKind, DiffOp, Transaction};
use zonda_render::{RgbaImageBuffer, encode_png_bytes};
use zonda_ui::daemon::{
    CommandArgKind, CommandArgSpec, CommandDescriptor, CommandRegistryResponse, DaemonConnection,
    DaemonPaths, MirrorSyncOutcome, ReadOnlyMirror, SearchableProject, SnapshotCreateResponse,
    SnapshotListResponse, TimeTravelSnapshot, TimeTravelSnapshotKind, WsEvent,
};
use zonda_ui::i18n::I18nCatalog;
use zonda_ui::palette::{
    PaletteAction, build_palette_items_with_snapshots, filter_palette_items,
};
use zonda_ui::time_travel::{
    MAX_CHECKPOINT_LABEL_BYTES, SnapshotFilter, SnapshotRowView, TIME_TRAVEL_LABEL_INPUT_KEY,
    TimeTravelSnapshot as ReexportedTimeTravelSnapshot,
    TimeTravelSnapshotKind as ReexportedTimeTravelSnapshotKind, TimeTravelState,
    build_snapshot_summary, display_snapshot_timestamp, format_snapshot_size,
    format_snapshot_timestamp, validate_checkpoint_label, validate_snapshot_id,
};

const INITIAL_COPY_DOC: &str = "# Launch Copy\n\nOriginal hero tagline for V1.\n";
const MUTATED_COPY_DOC: &str = "# Launch Copy\n\nMutated V2 draft copy before restore.\n";
const AUTO_SEED_LABEL: &str = "AI Turn 1 · Layout pass";
const NAMED_CHECKPOINT_LABEL: &str = "Hero Cut Checkpoint";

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

    let is_ci_prebuilt = std::env::var("ZONDA_UI_HEADLESS_TIER")
        .map(|v| v.eq_ignore_ascii_case("ci"))
        .unwrap_or(false)
        && candidate.is_file();
    if is_ci_prebuilt || candidate.is_file() {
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

fn make_hero_png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let color: [u8; 4] = match (x < width / 2, y < height / 2) {
                (true, true) => [245, 158, 11, 255],
                (false, true) => [16, 185, 129, 255],
                (true, false) => [56, 189, 248, 255],
                (false, false) => [232, 93, 74, 255],
            };
            let idx = ((y * width + x) * 4) as usize;
            pixels[idx..idx + 4].copy_from_slice(&color);
        }
    }
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("hero buffer");
    encode_png_bytes(&buf).expect("encode hero png")
}

/// Seeds a deterministic 2-page static Project with an imported PNG layer and attached Copy Doc.
fn create_time_travel_project(project_dir: &Path, scratch_dir: &Path) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Time Travel Studio", "2026-12-15T00:00:00Z")
            .expect("init time travel project");

    let src_hero = scratch_dir.join("hero_quadrants.png");
    fs::write(&src_hero, make_hero_png_bytes(160, 120)).expect("write hero png");
    let media =
        import_image_copy(&canonical_dir, &src_hero, "media-hero", None).expect("import hero");
    project.media.insert(media.id.clone(), media);

    let comp = Composition {
        id: "comp-carousel".to_string(),
        name: "Launch Deck".to_string(),
        body: CompositionKind::Static {
            pages: vec![
                Page {
                    id: "page-1".to_string(),
                    name: "Hero Slide".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(24, 36, 54, 255),
                    layers: vec![Layer {
                        id: "layer-hero".to_string(),
                        name: "Hero Graphic".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 160.0,
                            y: 120.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "media-hero".to_string(),
                        },
                    }],
                },
                Page {
                    id: "page-2".to_string(),
                    name: "Feature Slide".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(18, 54, 44, 255),
                    layers: Vec::new(),
                },
            ],
        },
    };
    project.compositions.insert(comp.id.clone(), comp);

    let copy_doc = CopyDoc {
        id: "copy-caption".to_string(),
        title: "Hero Caption".to_string(),
        path: "docs/caption.md".to_string(),
        language: Some("en".to_string()),
    };
    write_copy_doc_atomic(&canonical_dir, &copy_doc.path, INITIAL_COPY_DOC)
        .expect("write initial copy doc");

    project.deliverables.insert(
        "deliv-carousel".to_string(),
        Deliverable {
            id: "deliv-carousel".to_string(),
            name: "Carousel Pack".to_string(),
            composition_id: "comp-carousel".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 240,
            copy_docs: vec![copy_doc],
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    (canonical_dir, project)
}

/// Seeds an automatic (AI-turn-style) `.zonda/history.db` snapshot via the `zonda` CLI so
/// `zonda-ui` tests never import `zonda-engine` (ADR-0001).
fn seed_auto_snapshot_via_cli(
    zonda_cli_bin: &Path,
    project_dir: &Path,
    config_dir: &Path,
    projects_dir: &Path,
    label: &str,
) -> TimeTravelSnapshot {
    let out = Command::new(zonda_cli_bin)
        .env("ZONDA_CONFIG_DIR", config_dir)
        .env("ZONDA_PROJECTS_DIR", projects_dir)
        .args([
            "snapshot",
            "create",
            label,
            "--auto",
            "--project",
            project_dir.to_str().expect("project_dir str"),
            "--json",
        ])
        .output()
        .expect("run zonda snapshot create --auto");
    assert!(
        out.status.success(),
        "zonda snapshot create --auto failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("parse seeded TimeTravelSnapshot JSON")
}

fn sample_snapshots() -> Vec<TimeTravelSnapshot> {
    vec![
        TimeTravelSnapshot {
            snapshot_id: "snap-000003".to_string(),
            label: "Hero Cut Checkpoint".to_string(),
            kind: TimeTravelSnapshotKind::Named,
            created_at: "2026-12-15T14:30:45Z".to_string(),
            revision: 3,
            uncompressed_bytes: 18_432,
            compressed_bytes: 4_096,
            payload_sha256: "a".repeat(64),
        },
        TimeTravelSnapshot {
            snapshot_id: "snap-000002".to_string(),
            label: "AI Turn 2 · Caption pass".to_string(),
            kind: TimeTravelSnapshotKind::Auto,
            created_at: "2026-12-15T14:25:10Z".to_string(),
            revision: 2,
            uncompressed_bytes: 2_097_152,
            compressed_bytes: 262_144,
            payload_sha256: "b".repeat(64),
        },
        TimeTravelSnapshot {
            snapshot_id: "snap-000001".to_string(),
            label: "Initial Draft".to_string(),
            kind: TimeTravelSnapshotKind::Named,
            created_at: "2026-12-15T14:00:00Z".to_string(),
            revision: 0,
            uncompressed_bytes: 512,
            compressed_bytes: 256,
            payload_sha256: "c".repeat(64),
        },
    ]
}

fn sample_registry_with_snapshots(active_project: Option<&str>) -> CommandRegistryResponse {
    let has_active = active_project.is_some();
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
                id: "edit.undo".to_string(),
                title_key: "cmd-edit-undo-title".to_string(),
                category_key: "cmd-category-edit".to_string(),
                keywords: vec!["undo".to_string(), "deshacer".to_string()],
                shortcut: Some("Mod+Z".to_string()),
                enabled: has_active,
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
                id: "snapshot.open".to_string(),
                title_key: "cmd-snapshot-open-title".to_string(),
                category_key: "cmd-category-history".to_string(),
                keywords: vec![
                    "snapshot".to_string(),
                    "history".to_string(),
                    "time".to_string(),
                    "checkpoint".to_string(),
                    "instantanea".to_string(),
                    "historial".to_string(),
                ],
                shortcut: Some("Mod+Shift+H".to_string()),
                enabled: has_active,
                requires_project: true,
                args: vec![],
            },
            CommandDescriptor {
                id: "snapshot.create".to_string(),
                title_key: "cmd-snapshot-create-title".to_string(),
                category_key: "cmd-category-history".to_string(),
                keywords: vec![
                    "snapshot".to_string(),
                    "checkpoint".to_string(),
                    "save".to_string(),
                    "instantanea".to_string(),
                    "crear".to_string(),
                ],
                shortcut: None,
                enabled: has_active,
                requires_project: true,
                args: vec![CommandArgSpec {
                    name: "label".to_string(),
                    label_key: "cmd-arg-snapshot-label".to_string(),
                    kind: CommandArgKind::String,
                    required: false,
                    default_value: None,
                }],
            },
            CommandDescriptor {
                id: "snapshot.restore".to_string(),
                title_key: "cmd-snapshot-restore-title".to_string(),
                category_key: "cmd-category-history".to_string(),
                keywords: vec![
                    "snapshot".to_string(),
                    "restore".to_string(),
                    "revert".to_string(),
                    "restaurar".to_string(),
                    "instantanea".to_string(),
                ],
                shortcut: None,
                enabled: has_active,
                requires_project: true,
                args: vec![CommandArgSpec {
                    name: "snapshot_id".to_string(),
                    label_key: "cmd-arg-snapshot-id".to_string(),
                    kind: CommandArgKind::String,
                    required: true,
                    default_value: None,
                }],
            },
        ],
        projects: vec![SearchableProject {
            path: "/tmp/zonda/studio".to_string(),
            title: "Time Travel Studio".to_string(),
            last_opened: "2026-12-15T14:00:00Z".to_string(),
            is_active: has_active,
        }],
    }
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
        "expected warnings == [] in {}, got: {}",
        path.display(),
        tree["warnings"]
    );
    tree
}

fn contains_real_timestamp(s: &str) -> bool {
    let bytes = s.as_bytes();
    let has_date = bytes.windows(10).any(|w| {
        w[0].is_ascii_digit()
            && w[1].is_ascii_digit()
            && w[2].is_ascii_digit()
            && w[3].is_ascii_digit()
            && w[4] == b'-'
            && w[5].is_ascii_digit()
            && w[6].is_ascii_digit()
            && w[7] == b'-'
            && w[8].is_ascii_digit()
            && w[9].is_ascii_digit()
    });
    let has_time = bytes.windows(5).any(|w| {
        w[0].is_ascii_digit()
            && w[1].is_ascii_digit()
            && w[2] == b':'
            && w[3].is_ascii_digit()
            && w[4].is_ascii_digit()
    });
    has_date && has_time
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

fn page_count(project: &Project, comp_id: &str) -> usize {
    match &project
        .compositions
        .get(comp_id)
        .expect("composition exists")
        .body
    {
        CompositionKind::Static { pages } => pages.len(),
        CompositionKind::Timed { .. } => panic!("expected static composition"),
    }
}

#[test]
fn adversarial_layer_firewall_time_travel_module_and_zonda_ui_isolation() {
    let root = repo_root();

    let src = fs::read_to_string(root.join("crates/zonda-ui/src/time_travel.rs"))
        .expect("read crates/zonda-ui/src/time_travel.rs");
    for forbidden in ["use rune", "rune::", "zonda_engine", "zondad"] {
        assert!(
            !src.contains(forbidden),
            "crates/zonda-ui/src/time_travel.rs must never reference `{forbidden}` (ADR-0001)"
        );
    }
    for name in ["Language", "Locale", "Lang"] {
        let forbidden = format!("enum {name}");
        assert!(
            !src.contains(&forbidden),
            "crates/zonda-ui/src/time_travel.rs must not contain `{forbidden}`"
        );
    }

    let ui_cargo = fs::read_to_string(root.join("crates/zonda-ui/Cargo.toml"))
        .expect("read zonda-ui/Cargo.toml");
    let dep_lines: Vec<&str> = ui_cargo
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("[dependencies]"))
        .collect();
    for forbidden in ["zonda-engine", "zondad"] {
        assert!(
            !dep_lines
                .iter()
                .any(|line| line.trim_start().starts_with(forbidden)),
            "zonda-ui must never depend on `{forbidden}` (ADR-0001)"
        );
    }
}

#[test]
fn time_travel_state_filters_validation_formatting_and_i18n_contract() {
    assert_eq!(MAX_CHECKPOINT_LABEL_BYTES, 256);
    assert_eq!(TIME_TRAVEL_LABEL_INPUT_KEY, "time-travel-label-input");

    // Re-export parity & serde snake_case round-trip for TimeTravelSnapshot / TimeTravelSnapshotKind
    let _reexport_kind: ReexportedTimeTravelSnapshotKind = TimeTravelSnapshotKind::Named;
    let _reexport_snap_check: fn(&TimeTravelSnapshot) -> &ReexportedTimeTravelSnapshot = |s| s;
    let named_json = serde_json::to_string(&TimeTravelSnapshotKind::Named).expect("ser named");
    let auto_json = serde_json::to_string(&TimeTravelSnapshotKind::Auto).expect("ser auto");
    assert_eq!(named_json, "\"named\"");
    assert_eq!(auto_json, "\"auto\"");
    assert_eq!(
        serde_json::from_str::<TimeTravelSnapshotKind>("\"named\"").expect("de named"),
        TimeTravelSnapshotKind::Named
    );
    assert_eq!(
        serde_json::from_str::<TimeTravelSnapshotKind>("\"auto\"").expect("de auto"),
        TimeTravelSnapshotKind::Auto
    );

    // 1. State machine: open/close/toggle, filters, counts, selection, notices, project switch reset
    let mut state = TimeTravelState::new();
    assert!(!state.is_open());
    assert_eq!(state.filter(), SnapshotFilter::All);
    assert!(state.snapshots().is_empty());
    assert_eq!(state.counts(), (0, 0, 0));
    assert!(state.selected_snapshot_id().is_none());
    assert!(state.notice().is_none());

    state.open();
    assert!(state.is_open());
    assert!(!state.toggle());
    assert!(!state.is_open());
    assert!(state.toggle());
    assert!(state.is_open());
    state.close();
    assert!(!state.is_open());

    let snaps = sample_snapshots();
    state.set_snapshots(snaps.clone());
    assert_eq!(state.snapshots().len(), 3);
    assert_eq!(state.counts(), (3, 2, 1));
    assert_eq!(state.visible_snapshots().len(), 3);

    state.set_filter(SnapshotFilter::Named);
    assert_eq!(state.filter(), SnapshotFilter::Named);
    let named_vis = state.visible_snapshots();
    assert_eq!(named_vis.len(), 2);
    assert!(
        named_vis
            .iter()
            .all(|s| s.kind == TimeTravelSnapshotKind::Named)
    );

    state.set_filter(SnapshotFilter::Auto);
    let auto_vis = state.visible_snapshots();
    assert_eq!(auto_vis.len(), 1);
    assert_eq!(auto_vis[0].snapshot_id, "snap-000002");

    state.set_filter(SnapshotFilter::All);
    state.select_snapshot("snap-000002");
    assert_eq!(state.selected_snapshot_id(), Some("snap-000002"));

    state.set_notice(Some("Checkpoint saved".to_string()));
    assert_eq!(state.notice(), Some("Checkpoint saved"));
    state.set_notice(None);
    assert!(state.notice().is_none());

    state.set_notice(Some("Active notice".to_string()));
    state.clear_for_project_switch();
    assert!(state.snapshots().is_empty());
    assert_eq!(state.counts(), (0, 0, 0));
    assert!(state.selected_snapshot_id().is_none());
    assert!(state.notice().is_none());

    // 2. Adversarial checkpoint label & snapshot_id validation
    assert_eq!(
        validate_checkpoint_label("  Hero Cut Checkpoint  "),
        Ok("Hero Cut Checkpoint".to_string())
    );
    let exact_max = "a".repeat(MAX_CHECKPOINT_LABEL_BYTES);
    assert_eq!(validate_checkpoint_label(&exact_max), Ok(exact_max));

    for bad_label in [
        "",
        "   ",
        "\t\n",
        "line1\nline2",
        "null\0byte",
        "escape\x1b[31m",
        "tab\tchar",
        &"x".repeat(MAX_CHECKPOINT_LABEL_BYTES + 1),
        &"é".repeat(129), // 258 UTF-8 bytes > 256
    ] {
        assert!(
            validate_checkpoint_label(bad_label).is_err(),
            "adversarial label `{bad_label:?}` must be rejected"
        );
    }

    assert_eq!(validate_snapshot_id("snap-000001"), Ok("snap-000001"));
    for bad_id in [
        "",
        "   ",
        "../escape",
        "snap/../other",
        "dir/snap-1",
        "dir\\snap-1",
        "snap 1",
        "snap-1\n",
        "snap-1\0",
    ] {
        assert!(
            validate_snapshot_id(bad_id).is_err(),
            "adversarial snapshot_id `{bad_id:?}` must be rejected"
        );
    }

    // 3. Timestamp & size formatting (including headless determinism)
    let ts_a = format_snapshot_timestamp("2026-12-15T14:30:45Z");
    assert!(
        contains_real_timestamp(&ts_a),
        "format_snapshot_timestamp must produce readable date/time, got `{ts_a}`"
    );
    assert_eq!(
        display_snapshot_timestamp("2026-12-15T14:30:45Z", false),
        ts_a
    );
    let headless_a = display_snapshot_timestamp("2026-12-15T14:30:45Z", true);
    let headless_b = display_snapshot_timestamp("2027-01-09T03:11:22Z", true);
    assert!(!headless_a.is_empty());
    assert_eq!(
        headless_a, headless_b,
        "headless display timestamp must be deterministic across different wall-clock timestamps"
    );
    // Malformed / empty timestamps never panic
    let _ = format_snapshot_timestamp("");
    let _ = format_snapshot_timestamp("not-a-timestamp");

    let s_zero = format_snapshot_size(0);
    let s_bytes = format_snapshot_size(512);
    let s_kb = format_snapshot_size(18_432);
    let s_mb = format_snapshot_size(2_097_152);
    assert!(!s_zero.is_empty());
    assert!(s_bytes.contains('B'), "expected bytes unit, got `{s_bytes}`");
    assert!(s_kb.contains('K'), "expected kilobyte unit, got `{s_kb}`");
    assert!(s_mb.contains('M'), "expected megabyte unit, got `{s_mb}`");

    // 4. SnapshotRowView localization across EN, ES, and generic 3rd BCP-47 locale (FR fallback)
    let mut catalog = I18nCatalog::bundled().expect("bundled catalog");
    let en_named: SnapshotRowView = build_snapshot_summary(&catalog, &snaps[0], true);
    let en_auto: SnapshotRowView = build_snapshot_summary(&catalog, &snaps[1], false);

    assert_eq!(en_named.snapshot_id, "snap-000003");
    assert_eq!(en_named.label, "Hero Cut Checkpoint");
    assert_eq!(en_named.kind, TimeTravelSnapshotKind::Named);
    assert!(!en_named.kind_badge.is_empty());
    assert_ne!(en_named.kind_badge, en_auto.kind_badge);
    assert!(en_named.revision_badge.contains('3'));
    assert_eq!(en_named.timestamp_display, headless_a);
    assert!(
        contains_real_timestamp(&en_named.timestamp_exact),
        "timestamp_exact must preserve real timestamp even in headless mode, got `{}`",
        en_named.timestamp_exact
    );
    assert_eq!(en_named.size_summary, s_kb);
    assert_eq!(
        en_auto.timestamp_display,
        format_snapshot_timestamp(&snaps[1].created_at)
    );
    for text in [
        &en_named.kind_badge,
        &en_named.revision_badge,
        &en_auto.kind_badge,
    ] {
        assert!(!text.contains('\u{2068}') && !text.contains('\u{2069}'));
    }

    catalog.set_locale("es").expect("switch to es");
    let es_named = build_snapshot_summary(&catalog, &snaps[0], false);
    let es_auto = build_snapshot_summary(&catalog, &snaps[1], false);
    assert_ne!(
        en_named.kind_badge, es_named.kind_badge,
        "Named snapshot badge must localize between en and es"
    );
    assert_ne!(
        en_auto.kind_badge, es_auto.kind_badge,
        "Auto snapshot badge must localize between en and es"
    );
    assert!(
        es_named.kind_badge.contains("Nombrada"),
        "expected Spanish `Nombrada` badge, got `{}`",
        es_named.kind_badge
    );
    assert!(
        es_auto.kind_badge.contains("Auto IA"),
        "expected Spanish `Auto IA` badge, got `{}`",
        es_auto.kind_badge
    );

    // Generic 3rd BCP-47 locale (fr) without time-travel translations falls back cleanly to en
    let mut fr_catalog = I18nCatalog::from_sources([
        ("en", include_str!("../locales/en/shell.ftl")),
        ("es", include_str!("../locales/es/shell.ftl")),
        ("fr", "locale-display-name = Français\n"),
    ])
    .expect("build 3-locale catalog");
    fr_catalog.set_locale("fr").expect("set fr");
    let fr_row = build_snapshot_summary(&fr_catalog, &snaps[0], false);
    assert_eq!(fr_row.kind_badge, en_named.kind_badge);
}

#[test]
fn palette_with_snapshots_registers_actions_and_fuzzy_matches_multilingual_queries() {
    let mut catalog = I18nCatalog::bundled().expect("bundled catalog");
    let reg = sample_registry_with_snapshots(Some("/tmp/zonda/studio"));
    let snaps = sample_snapshots();

    // English palette items
    let en_items = build_palette_items_with_snapshots(
        &catalog,
        Some(&reg),
        &[],
        Some(Path::new("/tmp/zonda/studio")),
        &snaps,
    );
    assert!(
        en_items
            .iter()
            .any(|i| i.action == PaletteAction::OpenTimeTravel && i.enabled),
        "palette must expose enabled OpenTimeTravel action"
    );
    assert!(
        en_items
            .iter()
            .any(|i| i.action == PaletteAction::CreateTimeTravelSnapshot && i.enabled),
        "palette must expose enabled CreateTimeTravelSnapshot action"
    );
    assert!(
        en_items.iter().any(|i| matches!(
            &i.action,
            PaletteAction::RestoreTimeTravelSnapshot { snapshot_id, label }
                if snapshot_id == "snap-000003" && label == "Hero Cut Checkpoint"
        ) && i.enabled),
        "palette must expose RestoreTimeTravelSnapshot items for loaded snapshots"
    );

    for item in &en_items {
        assert!(
            !item.title.starts_with("cmd-") && !item.title.starts_with("time-travel-"),
            "unresolved Fluent key in en palette title: {}",
            item.title
        );
        assert!(
            !item.category.starts_with("cmd-"),
            "unresolved Fluent key in en palette category: {}",
            item.category
        );
    }

    // Fuzzy matching EN queries: "snapshot", "checkpoint", "restore"
    let snap_matches = filter_palette_items(&en_items, "snapshot");
    assert!(
        snap_matches
            .iter()
            .any(|m| m.item.action == PaletteAction::OpenTimeTravel)
            && snap_matches
                .iter()
                .any(|m| m.item.action == PaletteAction::CreateTimeTravelSnapshot),
        "query `snapshot` must match open & create time travel commands"
    );

    let checkpoint_matches = filter_palette_items(&en_items, "checkpoint");
    assert!(
        checkpoint_matches.iter().any(|m| matches!(
            &m.item.action,
            PaletteAction::CreateTimeTravelSnapshot
                | PaletteAction::RestoreTimeTravelSnapshot { .. }
        )),
        "query `checkpoint` must match snapshot checkpoint items"
    );

    let restore_matches = filter_palette_items(&en_items, "restore hero");
    assert!(
        restore_matches.iter().any(|m| matches!(
            &m.item.action,
            PaletteAction::RestoreTimeTravelSnapshot { snapshot_id, .. }
                if snapshot_id == "snap-000003"
        )),
        "query `restore hero` must match RestoreTimeTravelSnapshot for Hero Cut Checkpoint"
    );

    // Spanish palette items & "instantanea" query
    catalog.set_locale("es").expect("switch to es");
    let es_items = build_palette_items_with_snapshots(
        &catalog,
        Some(&reg),
        &[],
        Some(Path::new("/tmp/zonda/studio")),
        &snaps,
    );
    let en_open = en_items
        .iter()
        .find(|i| i.action == PaletteAction::OpenTimeTravel)
        .expect("en open");
    let es_open = es_items
        .iter()
        .find(|i| i.action == PaletteAction::OpenTimeTravel)
        .expect("es open");
    assert_ne!(
        en_open.title, es_open.title,
        "OpenTimeTravel title must localize between en and es"
    );
    let es_matches = filter_palette_items(&es_items, "instantanea");
    assert!(
        es_matches.iter().any(|m| matches!(
            m.item.action,
            PaletteAction::OpenTimeTravel | PaletteAction::CreateTimeTravelSnapshot
        )),
        "Spanish ASCII query `instantanea` must match Time Travel commands, got: {es_matches:?}"
    );

    // Disabled when no active project
    let inactive_reg = sample_registry_with_snapshots(None);
    let inactive_items =
        build_palette_items_with_snapshots(&catalog, Some(&inactive_reg), &[], None, &[]);
    assert!(
        inactive_items
            .iter()
            .any(|i| i.action == PaletteAction::OpenTimeTravel && !i.enabled),
        "OpenTimeTravel must be disabled without an active project"
    );
    assert!(
        inactive_items
            .iter()
            .any(|i| i.action == PaletteAction::CreateTimeTravelSnapshot && !i.enabled),
        "CreateTimeTravelSnapshot must be disabled without an active project"
    );
}

#[tokio::test]
async fn daemon_connection_and_mirror_reconcile_time_travel_snapshots_and_copy_docs_live() {
    let zondad_bin = ensure_bin("zondad", "zondad");
    let zonda_cli_bin = ensure_bin("zonda", "zonda");

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&runtime_dir).expect("mkdir rt");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let (canonical_proj, seeded_project) =
        create_time_travel_project(&projects_dir.join("live-sync-studio"), &scratch_dir);

    // Seed an Auto snapshot in `.zonda/history.db` via `zonda` CLI (respects ADR-0001)
    let seeded_auto = seed_auto_snapshot_via_cli(
        &zonda_cli_bin,
        &canonical_proj,
        &config_dir,
        &projects_dir,
        AUTO_SEED_LABEL,
    );
    assert_eq!(seeded_auto.kind, TimeTravelSnapshotKind::Auto);
    assert_eq!(seeded_auto.label, AUTO_SEED_LABEL);

    // Verify ReadOnlyMirror::from_parts_with_copy_docs unit contract directly
    let mut initial_docs = BTreeMap::new();
    initial_docs.insert("docs/caption.md".to_string(), INITIAL_COPY_DOC.to_string());
    let constructed_mirror = ReadOnlyMirror::from_parts_with_copy_docs(
        canonical_proj.clone(),
        0,
        seeded_project,
        initial_docs,
    );
    assert_eq!(
        constructed_mirror
            .copy_docs()
            .get("docs/caption.md")
            .map(String::as_str),
        Some(INITIAL_COPY_DOC)
    );

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };
    let _daemon_guard = DaemonShutdownGuard {
        runtime_dir: runtime_dir.clone(),
    };
    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn zondad");

    let opened = conn
        .open_project(&canonical_proj, Some(&config_dir))
        .await
        .expect("open project");
    assert_eq!(opened.revision, 0);

    let mut ws = conn
        .connect_ws(Some(&canonical_proj))
        .await
        .expect("connect ws");
    let hello = timeout(Duration::from_secs(5), ws.next_event())
        .await
        .expect("hello timeout")
        .expect("ws open")
        .expect("parse hello");
    assert!(matches!(hello, WsEvent::Hello { .. }));

    let mut mirror = ReadOnlyMirror::baseline(&conn, &canonical_proj)
        .await
        .expect("baseline mirror");
    assert_eq!(mirror.revision(), 0);
    assert_eq!(page_count(mirror.project(), "comp-carousel"), 2);
    assert_eq!(
        mirror.copy_docs().get("docs/caption.md").map(String::as_str),
        Some(INITIAL_COPY_DOC)
    );

    // 1. List snapshots -> sees seeded Auto snapshot
    let initial_list: SnapshotListResponse = conn
        .list_time_travel_snapshots(&canonical_proj)
        .await
        .expect("list snapshots");
    assert_eq!(initial_list.snapshots.len(), 1);
    assert_eq!(initial_list.snapshots[0].kind, TimeTravelSnapshotKind::Auto);
    assert_eq!(initial_list.snapshots[0].label, AUTO_SEED_LABEL);

    // 2. Create a named checkpoint via DaemonConnection
    let created_snap: SnapshotCreateResponse = conn
        .create_time_travel_snapshot(&canonical_proj, "Before Campaign Edits")
        .await
        .expect("create named snapshot");
    assert_eq!(created_snap.snapshot.kind, TimeTravelSnapshotKind::Named);
    assert_eq!(created_snap.snapshot.label, "Before Campaign Edits");
    assert_eq!(created_snap.snapshot.revision, 0);
    assert!(created_snap.snapshot.uncompressed_bytes > 0);
    assert!(created_snap.snapshot.compressed_bytes > 0);
    assert!(!created_snap.snapshot.payload_sha256.is_empty());

    let after_create = conn
        .list_time_travel_snapshots(&canonical_proj)
        .await
        .expect("list after create");
    assert_eq!(after_create.snapshots.len(), 2);
    assert_eq!(
        after_create.snapshots[0].snapshot_id,
        created_snap.snapshot.snapshot_id
    );
    assert_eq!(after_create.snapshots[1].snapshot_id, seeded_auto.snapshot_id);

    // 3. Edit BOTH zonda.json (AddPage + RenameDeliverable) AND Copy Doc (UpdateCopyDoc)
    let edit_tx = Transaction::new(
        "Campaign V2 edit",
        vec![
            ProtoCommand::AddPage {
                composition_id: "comp-carousel".to_string(),
                page: Page {
                    id: "page-3".to_string(),
                    name: "Promo Slide".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(60, 20, 40, 255),
                    layers: Vec::new(),
                },
                index: None,
            },
            ProtoCommand::RenameDeliverable {
                deliverable_id: "deliv-carousel".to_string(),
                name: "Carousel Pack V2".to_string(),
            },
            ProtoCommand::UpdateCopyDoc {
                deliverable_id: "deliv-carousel".to_string(),
                copy_doc_id: "copy-caption".to_string(),
                content: MUTATED_COPY_DOC.to_string(),
            },
        ],
    )
    .expect("construct edit tx");
    let tx_resp = conn
        .dispatch_tx(&canonical_proj, &edit_tx)
        .await
        .expect("dispatch edit tx");
    assert_eq!(tx_resp.revision, 1);

    let ws_edit = timeout(Duration::from_secs(5), ws.next_event())
        .await
        .expect("ws edit timeout")
        .expect("ws open")
        .expect("parse ws edit");
    let edit_outcome = mirror
        .reconcile_ws_event_detailed(&conn, &ws_edit)
        .await
        .expect("reconcile edit ws diff");
    assert_eq!(
        edit_outcome,
        Some(MirrorSyncOutcome::Applied { revision: 1 })
    );
    assert_eq!(page_count(mirror.project(), "comp-carousel"), 3);
    assert_eq!(
        mirror.project().deliverables["deliv-carousel"].name,
        "Carousel Pack V2"
    );
    assert_eq!(
        mirror.copy_docs().get("docs/caption.md").map(String::as_str),
        Some(MUTATED_COPY_DOC)
    );

    // 4. Verify CopyDocCreated and CopyDocRemoved update ReadOnlyMirror::copy_docs() via WS diffs
    let notes_content = "# Notes\n\nTemporary production notes.\n";
    let create_notes_tx = Transaction::single(
        "Add notes copy doc",
        ProtoCommand::CreateCopyDoc {
            deliverable_id: "deliv-carousel".to_string(),
            copy_doc: CopyDoc {
                id: "copy-notes".to_string(),
                title: "Production Notes".to_string(),
                path: "docs/notes.md".to_string(),
                language: Some("en".to_string()),
            },
            content: notes_content.to_string(),
        },
    )
    .expect("create notes tx");
    let notes_resp = conn
        .dispatch_tx(&canonical_proj, &create_notes_tx)
        .await
        .expect("dispatch create notes");
    assert_eq!(notes_resp.revision, 2);

    let ws_create_doc = timeout(Duration::from_secs(5), ws.next_event())
        .await
        .expect("ws create doc timeout")
        .expect("ws open")
        .expect("parse ws create doc");
    let create_doc_outcome = mirror
        .reconcile_ws_event_detailed(&conn, &ws_create_doc)
        .await
        .expect("reconcile CopyDocCreated");
    assert_eq!(
        create_doc_outcome,
        Some(MirrorSyncOutcome::Applied { revision: 2 })
    );
    assert_eq!(
        mirror.copy_docs().get("docs/notes.md").map(String::as_str),
        Some(notes_content)
    );

    let rm_resp = conn
        .undo(&canonical_proj)
        .await
        .expect("undo create notes copy doc");
    assert_eq!(rm_resp.revision, 3);
    assert!(
        rm_resp
            .diff
            .ops
            .iter()
            .any(|op| matches!(op, DiffOp::CopyDocRemoved { .. })),
        "undoing CreateCopyDoc must emit CopyDocRemoved diff op"
    );

    let ws_remove_doc = timeout(Duration::from_secs(5), ws.next_event())
        .await
        .expect("ws remove doc timeout")
        .expect("ws open")
        .expect("parse ws remove doc");
    let rm_doc_outcome = mirror
        .reconcile_ws_event_detailed(&conn, &ws_remove_doc)
        .await
        .expect("reconcile CopyDocRemoved");
    assert_eq!(
        rm_doc_outcome,
        Some(MirrorSyncOutcome::Applied { revision: 3 })
    );
    assert!(
        !mirror.copy_docs().contains_key("docs/notes.md"),
        "CopyDocRemoved must remove entry from ReadOnlyMirror::copy_docs()"
    );

    // 5. Restore named snapshot -> DocumentReplaced WS diff reverts BOTH project & copy_docs live!
    let mut apply_mirror = mirror.clone();
    let restore_tx = conn
        .restore_time_travel_snapshot(&canonical_proj, &created_snap.snapshot.snapshot_id)
        .await
        .expect("restore named snapshot");
    assert_eq!(restore_tx.revision, 4);
    assert!(
        restore_tx
            .diff
            .ops
            .iter()
            .any(|op| matches!(op, DiffOp::DocumentReplaced { .. })),
        "snapshot restore must emit DocumentReplaced diff op"
    );

    // Verify apply_tx_result also updates BOTH project & copy_docs cleanly
    assert!(
        apply_mirror.apply_tx_result(&restore_tx),
        "ReadOnlyMirror::apply_tx_result must apply DocumentReplaced cleanly"
    );
    assert_eq!(page_count(apply_mirror.project(), "comp-carousel"), 2);
    assert_eq!(
        apply_mirror
            .copy_docs()
            .get("docs/caption.md")
            .map(String::as_str),
        Some(INITIAL_COPY_DOC)
    );

    let ws_restore = timeout(Duration::from_secs(5), ws.next_event())
        .await
        .expect("ws restore timeout")
        .expect("ws open")
        .expect("parse ws restore");
    let restore_outcome = mirror
        .reconcile_ws_event_detailed(&conn, &ws_restore)
        .await
        .expect("reconcile restore ws diff");
    assert_eq!(
        restore_outcome,
        Some(MirrorSyncOutcome::Applied { revision: 4 }),
        "restore WS diff must apply incrementally without requiring HTTP resync"
    );
    assert_eq!(page_count(mirror.project(), "comp-carousel"), 2);
    assert_eq!(
        mirror.project().deliverables["deliv-carousel"].name,
        "Carousel Pack"
    );
    assert_eq!(
        mirror.copy_docs().get("docs/caption.md").map(String::as_str),
        Some(INITIAL_COPY_DOC)
    );
    assert_eq!(
        fs::read_to_string(canonical_proj.join("docs/caption.md")).expect("disk copy doc"),
        INITIAL_COPY_DOC
    );

    // 6. Undo / Redo round-trip over live WS diffs
    let undo_res = conn.undo(&canonical_proj).await.expect("undo restore");
    assert_eq!(undo_res.diff.kind, DiffKind::Undo);
    let ws_undo = timeout(Duration::from_secs(5), ws.next_event())
        .await
        .expect("ws undo timeout")
        .expect("ws open")
        .expect("parse ws undo");
    let undo_outcome = mirror
        .reconcile_ws_event_detailed(&conn, &ws_undo)
        .await
        .expect("reconcile undo");
    assert_eq!(
        undo_outcome,
        Some(MirrorSyncOutcome::Applied { revision: 5 })
    );
    assert_eq!(page_count(mirror.project(), "comp-carousel"), 3);
    assert_eq!(
        mirror.copy_docs().get("docs/caption.md").map(String::as_str),
        Some(MUTATED_COPY_DOC)
    );

    let redo_res = conn.redo(&canonical_proj).await.expect("redo restore");
    assert_eq!(redo_res.diff.kind, DiffKind::Redo);
    let ws_redo = timeout(Duration::from_secs(5), ws.next_event())
        .await
        .expect("ws redo timeout")
        .expect("ws open")
        .expect("parse ws redo");
    let redo_outcome = mirror
        .reconcile_ws_event_detailed(&conn, &ws_redo)
        .await
        .expect("reconcile redo");
    assert_eq!(
        redo_outcome,
        Some(MirrorSyncOutcome::Applied { revision: 6 })
    );
    assert_eq!(page_count(mirror.project(), "comp-carousel"), 2);
    assert_eq!(
        mirror.copy_docs().get("docs/caption.md").map(String::as_str),
        Some(INITIAL_COPY_DOC)
    );

    // 7. Adversarial client & daemon guards (traversal, oversized/empty/control label, unknown ID)
    let doc_before_adv = fs::read(canonical_proj.join("zonda.json")).expect("read zonda.json");
    let copy_before_adv =
        fs::read_to_string(canonical_proj.join("docs/caption.md")).expect("read caption.md");

    assert!(
        conn.list_time_travel_snapshots(Path::new("../escape"))
            .await
            .is_err()
    );
    assert!(
        conn.create_time_travel_snapshot(Path::new("../escape"), "Valid")
            .await
            .is_err()
    );
    assert!(
        conn.restore_time_travel_snapshot(Path::new("../escape"), "snap-000001")
            .await
            .is_err()
    );
    assert!(
        conn.create_time_travel_snapshot(&canonical_proj, "   ")
            .await
            .is_err()
    );
    assert!(
        conn.create_time_travel_snapshot(
            &canonical_proj,
            &"z".repeat(MAX_CHECKPOINT_LABEL_BYTES + 1)
        )
        .await
        .is_err()
    );
    assert!(
        conn.create_time_travel_snapshot(&canonical_proj, "bad\nlabel")
            .await
            .is_err()
    );
    assert!(
        conn.restore_time_travel_snapshot(&canonical_proj, "../escape")
            .await
            .is_err()
    );
    assert!(
        conn.restore_time_travel_snapshot(&canonical_proj, "snap-999999")
            .await
            .is_err()
    );

    assert_eq!(
        fs::read(canonical_proj.join("zonda.json")).expect("zonda.json intact"),
        doc_before_adv
    );
    assert_eq!(
        fs::read_to_string(canonical_proj.join("docs/caption.md")).expect("caption.md intact"),
        copy_before_adv
    );

    ws.close().await.expect("close ws");
    conn.shutdown().await.expect("shutdown test daemon");
}

#[test]
fn headless_time_travel_drawer_create_edit_restore_undo_redo_and_goldens() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let zonda_cli_bin = ensure_bin("zonda", "zonda");
    let root = repo_root();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    let scratch_dir = tmp.path().join("scratch");
    fs::create_dir_all(&runtime_dir).expect("mkdir runtime");
    fs::create_dir_all(&scratch_dir).expect("mkdir scratch");

    let _daemon_guard = DaemonShutdownGuard {
        runtime_dir: runtime_dir.clone(),
    };

    let (canonical_proj, _) =
        create_time_travel_project(&projects_dir.join("time-travel-studio"), &scratch_dir);

    // Seed an Auto AI-turn snapshot via `zonda` CLI before opening the UI
    let _seeded_auto = seed_auto_snapshot_via_cli(
        &zonda_cli_bin,
        &canonical_proj,
        &config_dir,
        &projects_dir,
        AUTO_SEED_LABEL,
    );

    // --- Run 1 (EN): Open Time Travel drawer via Ctrl+Shift+H, create named snapshot, verify EN golden ---
    // The extra captures wait for the snapshot list the drawer asks for, then for the new snapshot,
    // so that its row has finished appearing in the golden.
    let create_script = tmp.path().join("u5d_create_en.json");
    fs::write(
        &create_script,
        format!(
            r#"[
                {{"t": 0.05, "type": "key", "name": "h", "cmd": true, "shift": true}},
                {{"t": 0.14, "type": "tap", "key": "{TIME_TRAVEL_LABEL_INPUT_KEY}", "hold": 0.02}},
                {{"t": 0.20, "type": "type", "text": "{NAMED_CHECKPOINT_LABEL}", "every": 0.01}},
                {{"t": 0.45, "type": "tap", "key": "time-travel-create-btn", "hold": 0.02}}
            ]"#
        ),
    )
    .expect("write create script");

    let en_snap = tmp.path().join("u5d_time_travel_drawer_en.png");
    let en_tree_path = tmp.path().join("u5d_time_travel_drawer_en.json");
    let en_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args(settle_flag())
        .args([
            "--script",
            create_script.to_str().expect("create script"),
            "--snap",
            en_snap.to_str().expect("en snap"),
            "--tree",
            en_tree_path.to_str().expect("en tree"),
            "--tree-at",
            "0.12,0.50",
            "--fps",
            "120",
            "--at",
            "0.60",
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
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui time travel EN");
    let en_stderr = String::from_utf8_lossy(&en_out.stderr);
    assert!(
        en_out.status.success(),
        "zonda-ui time travel EN failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&en_out.stdout),
        en_stderr
    );

    let en_tree = read_tree(&en_tree_path);
    for key in [
        "time-travel-backdrop",
        "time-travel-drawer",
        "time-travel-header",
        "time-travel-close-btn",
        "time-travel-undo-redo-bar",
        "time-travel-current-rev",
        "time-travel-undo-btn",
        "time-travel-redo-btn",
        "time-travel-create-section",
        "time-travel-label-input",
        "time-travel-create-btn",
        "time-travel-filter-bar",
        "time-travel-filter-all",
        "time-travel-filter-named",
        "time-travel-filter-auto",
        "time-travel-list",
        "time-travel-row-0",
        "time-travel-kind-0",
        "time-travel-label-0",
        "time-travel-meta-0",
        "time-travel-time-0",
        "time-travel-restore-0",
        "time-travel-row-1",
        "time-travel-kind-1",
        "time-travel-label-1",
        "time-travel-meta-1",
        "time-travel-time-1",
        "time-travel-restore-1",
    ] {
        assert!(
            find_element(&en_tree, key).is_some(),
            "expected key `{key}` in Time Travel drawer EN tree"
        );
    }

    assert_eq!(
        element_text(&en_tree, "time-travel-label-0"),
        NAMED_CHECKPOINT_LABEL,
        "newly created named checkpoint must appear first in snapshot list"
    );
    assert_eq!(
        element_text(&en_tree, "time-travel-label-1"),
        AUTO_SEED_LABEL,
        "seeded auto AI-turn snapshot must appear in snapshot list"
    );

    let time0_el = find_element(&en_tree, "time-travel-time-0").expect("time-travel-time-0");
    let time0_desc = time0_el
        .get("description")
        .or_else(|| time0_el.get("help"))
        .and_then(Value::as_str)
        .unwrap_or("");
    assert!(
        contains_real_timestamp(time0_desc),
        "time-travel-time-0 must expose real timestamp in description/help, got `{time0_desc}`"
    );

    let en_img = image::open(&en_snap).expect("open EN snap");

    // --- Run 2 (ES): Open Time Travel drawer in Spanish, verify ES copy & ES golden ---
    let open_es_script = tmp.path().join("u5d_open_es.json");
    fs::write(
        &open_es_script,
        r#"[{"t": 0.05, "type": "key", "name": "h", "cmd": true, "shift": true}]"#,
    )
    .expect("write ES open script");

    let es_snap = tmp.path().join("u5d_time_travel_drawer_es.png");
    let es_tree_path = tmp.path().join("u5d_time_travel_drawer_es.json");
    let es_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args(settle_flag())
        .args([
            "--script",
            open_es_script.to_str().expect("es script"),
            "--snap",
            es_snap.to_str().expect("es snap"),
            "--tree",
            es_tree_path.to_str().expect("es tree"),
            "--fps",
            "120",
            "--at",
            "0.22",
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
            "--locale",
            "es",
        ])
        .output()
        .expect("run zonda-ui time travel ES");
    let es_stderr = String::from_utf8_lossy(&es_out.stderr);
    assert!(
        es_out.status.success(),
        "zonda-ui time travel ES failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&es_out.stdout),
        es_stderr
    );

    let es_tree = read_tree(&es_tree_path);
    assert!(find_element(&es_tree, "time-travel-drawer").is_some());
    let mut es_texts = Vec::new();
    collect_tree_strings(&es_tree, &mut es_texts);
    for expected in [
        "Instantáneas",
        "Nombrada",
        "Auto IA",
        "Restaurar",
        "Deshacer",
        "Rehacer",
    ] {
        assert!(
            es_texts.iter().any(|s| s.contains(expected)),
            "ES Time Travel drawer must localize `{expected}`, got: {es_texts:?}"
        );
    }
    let es_img = image::open(&es_snap).expect("open ES snap");

    // Verify (or update when ZONDA_UPDATE_GOLDENS=1) EN and ES Time Travel drawer goldens
    for (golden_name, actual_path, actual_img) in [
        ("u5d_time_travel_drawer_en_golden.png", &en_snap, &en_img),
        ("u5d_time_travel_drawer_es_golden.png", &es_snap, &es_img),
    ] {
        let golden_path = root.join("tests").join("snapshots").join(golden_name);
        if should_update_goldens() {
            fs::copy(actual_path, &golden_path).expect("write U5d snapshot golden");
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

    // --- Run 3 (EN): Edit Copy Doc + Add Page in UI, Restore checkpoint, Ctrl+Shift+P open, Undo/Redo ---
    // Mutate Copy Doc via running zondad so both Copy Doc and Canvas have edits to revert
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt for copy doc tx");
    rt.block_on(async {
        let conn = DaemonConnection::connect_existing(&runtime_dir)
            .await
            .expect("connect running zondad");
        let copy_tx = Transaction::single(
            "Update caption copy to V2",
            ProtoCommand::UpdateCopyDoc {
                deliverable_id: "deliv-carousel".to_string(),
                copy_doc_id: "copy-caption".to_string(),
                content: MUTATED_COPY_DOC.to_string(),
            },
        )
        .expect("copy_tx");
        let resp = conn
            .dispatch_tx(&canonical_proj, &copy_tx)
            .await
            .expect("dispatch copy doc update");
        assert_eq!(resp.revision, 1);
    });

    let flow_script = tmp.path().join("u5d_edit_restore_undo_redo.json");
    fs::write(
        &flow_script,
        r#"[
            {"t": 0.05, "type": "tap", "key": "btn-slide-add-page", "hold": 0.02},
            {"t": 0.16, "type": "tap", "key": "chat-tab-copy", "hold": 0.02},
            {"t": 0.28, "type": "tap", "key": "active-revision-badge", "hold": 0.02},
            {"t": 0.36, "type": "tap", "key": "time-travel-filter-named", "hold": 0.02},
            {"t": 0.44, "type": "tap", "key": "time-travel-restore-0", "hold": 0.02},
            {"t": 0.56, "type": "tap", "key": "time-travel-close-btn", "hold": 0.02},
            {"t": 0.66, "type": "key", "name": "p", "cmd": true, "shift": true},
            {"t": 0.72, "type": "type", "text": "snapshot.open", "every": 0.01},
            {"t": 0.90, "type": "key", "name": "Enter"},
            {"t": 1.00, "type": "tap", "key": "time-travel-undo-btn", "hold": 0.02},
            {"t": 1.14, "type": "tap", "key": "time-travel-redo-btn", "hold": 0.02}
        ]"#,
    )
    .expect("write flow script");

    let flow_tree_base = tmp.path().join("u5d_flow.json");
    let flow_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args(settle_flag())
        .args([
            "--script",
            flow_script.to_str().expect("flow script"),
            "--tree",
            flow_tree_base.to_str().expect("flow tree"),
            "--tree-at",
            "0.24,0.40,0.62,0.96,1.10",
            "--fps",
            "120",
            "--at",
            "1.26",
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
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui edit/restore/undo/redo flow");
    let flow_stderr = String::from_utf8_lossy(&flow_out.stderr);
    assert!(
        flow_out.status.success(),
        "zonda-ui edit/restore/undo/redo flow failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&flow_out.stdout),
        flow_stderr
    );

    let t0_edited = read_tree(&tmp.path().join("u5d_flow.0.json"));
    let t1_filtered = read_tree(&tmp.path().join("u5d_flow.1.json"));
    let t2_restored = read_tree(&tmp.path().join("u5d_flow.2.json"));
    let t3_palette_opened = read_tree(&tmp.path().join("u5d_flow.3.json"));
    let t4_undone = read_tree(&tmp.path().join("u5d_flow.4.json"));
    let t5_redone = read_tree(&flow_tree_base);

    // Snapshot 0 (after btn-slide-add-page + chat-tab-copy): 3 pages & Copy Doc V2 visible live
    assert!(
        find_element(&t0_edited, "slide-card-page-3").is_some(),
        "btn-slide-add-page must add slide-card-page-3 before restore"
    );
    for copy_key in [
        "copy-doc-preview-list",
        "copy-doc-card-0",
        "copy-doc-title-0",
        "copy-doc-path-0",
        "copy-doc-body-0",
    ] {
        assert!(
            find_element(&t0_edited, copy_key).is_some(),
            "expected Copy Doc live view key `{copy_key}` when chat-tab-copy is active"
        );
    }
    assert!(
        element_text(&t0_edited, "copy-doc-body-0").contains("Mutated V2 draft copy"),
        "Copy Doc live view must show V2 mutated text before restore, got: `{}`",
        element_text(&t0_edited, "copy-doc-body-0")
    );

    // Snapshot 1 (after active-revision-badge + time-travel-filter-named): drawer open, only Named shown
    assert!(
        find_element(&t1_filtered, "time-travel-drawer").is_some(),
        "clicking active-revision-badge must open the Time Travel drawer"
    );
    assert_eq!(
        element_text(&t1_filtered, "time-travel-label-0"),
        NAMED_CHECKPOINT_LABEL,
        "Named filter must keep named checkpoint at row 0"
    );
    assert!(
        find_element(&t1_filtered, "time-travel-row-1").is_none(),
        "Named filter must hide Auto snapshot row 1"
    );

    // Snapshot 2 (after restore + close drawer): drawer closed, Canvas reverted to 2 pages, Copy Doc reverted to V1
    assert!(
        find_element(&t2_restored, "time-travel-drawer").is_none(),
        "time-travel-close-btn must close Time Travel drawer"
    );
    assert!(
        find_element(&t2_restored, "slide-card-page-1").is_some()
            && find_element(&t2_restored, "slide-card-page-2").is_some()
            && find_element(&t2_restored, "slide-card-page-3").is_none(),
        "1-click Restore must revert static slide strip back to 2 pages live"
    );
    assert!(
        element_text(&t2_restored, "copy-doc-body-0").contains("Original hero tagline for V1"),
        "1-click Restore must revert Copy Doc live view back to V1, got: `{}`",
        element_text(&t2_restored, "copy-doc-body-0")
    );

    // Snapshot 3 (after Ctrl+Shift+P -> snapshot.open -> Enter): drawer reopened via Command Palette
    assert!(
        find_element(&t3_palette_opened, "time-travel-drawer").is_some(),
        "Ctrl+Shift+P -> snapshot.open must open the Time Travel drawer"
    );

    // Snapshot 4 (after time-travel-undo-btn): reverted restore -> 3 pages & Copy Doc V2 return
    assert!(
        find_element(&t4_undone, "slide-card-page-3").is_some(),
        "time-travel-undo-btn must undo snapshot restore and bring back slide-card-page-3"
    );
    assert!(
        element_text(&t4_undone, "copy-doc-body-0").contains("Mutated V2 draft copy"),
        "time-travel-undo-btn must undo Copy Doc back to V2, got: `{}`",
        element_text(&t4_undone, "copy-doc-body-0")
    );

    // Snapshot 5 (after time-travel-redo-btn): re-applied restore -> 2 pages & Copy Doc V1
    assert!(
        find_element(&t5_redone, "slide-card-page-3").is_none(),
        "time-travel-redo-btn must re-apply snapshot restore and revert slide-card-page-3"
    );
    assert!(
        element_text(&t5_redone, "copy-doc-body-0").contains("Original hero tagline for V1"),
        "time-travel-redo-btn must redo Copy Doc back to V1, got: `{}`",
        element_text(&t5_redone, "copy-doc-body-0")
    );
    assert!(
        element_text(&t5_redone, "time-travel-current-rev").contains('5'),
        "time-travel-current-rev must reflect Rev 5 after redo, got: `{}`",
        element_text(&t5_redone, "time-travel-current-rev")
    );

    // Confirm persisted zonda.json & docs/caption.md on disk match the restored checkpoint
    let (_, persisted_project) =
        load_project_dir(&canonical_proj).expect("reload persisted zonda.json");
    assert_eq!(
        page_count(&persisted_project, "comp-carousel"),
        2,
        "persisted zonda.json must have 2 pages after restore/redo"
    );
    let persisted_copy =
        fs::read_to_string(canonical_proj.join("docs/caption.md")).expect("read persisted copy");
    assert_eq!(
        persisted_copy, INITIAL_COPY_DOC,
        "persisted docs/caption.md must match restored checkpoint V1"
    );

    if should_enforce_120hz_frame_budget() {
        for (label, stderr) in [
            ("EN Time Travel drawer", &en_stderr),
            ("ES Time Travel drawer", &es_stderr),
            ("Edit/Restore/Undo/Redo flow", &flow_stderr),
        ] {
            let (over, total) = parse_over_budget_frames(stderr)
                .unwrap_or_else(|| panic!("expected Rune frame-budget summary in {label} stderr"));
            assert!(total > 0);
            assert_eq!(over, 0, "{label} had frames > 8.33 ms:\n{stderr}");
        }
    }
}
