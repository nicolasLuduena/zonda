//! Frozen acceptance tests for Ticket #144 (`zonda-ui`):
//! - ADR-0001 layer firewall on `zonda_ui::turn_diff`
//! - Pure `TurnCompareState` state machine, `CompareViewMode` transitions, split-wipe clamping,
//!   and zoom/pan-aligned `compute_compare_overlay_layout`
//! - `TurnReceiptView`, `should_show_turn_receipt`, `TurnUndoGuard`, and Fluent `.ftl` i18n (`en`,
//!   `es`, and generic BCP-47 fallback)
//! - Live headless `zonda-ui` (`--tree` / `--script` / `--snap`) E2E verification of Turn Receipt
//!   rendering (and omission on non-mutating turns), Before/After viewport comparison (split-wipe,
//!   Before/After toggle, Exit dismiss), localized Undo turn guards (dirty Copy Doc drafts in `en`
//!   & `es`, plus active-turn guard), and 1-click Undo turn restoration with `warnings == []`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable, ExportFormat, Layer, LayerKind,
    Page, Project, Transform2D, import_image_copy, init_project_in_dir, save_project_dir,
    write_copy_doc_atomic,
};
use zonda_proto::{EntityDiffIds, TurnDiffSummary, TurnSnapshotLink};
use zonda_render::{RgbaImageBuffer, encode_png_bytes};
use zonda_ui::canvas_transform::CanvasViewportTransform;
use zonda_ui::chat::{ChatStopReason, ChatTurn, ChatTurnStatus};
use zonda_ui::copy_doc_editor::COPY_DOC_EDITOR_INPUT_KEY;
use zonda_ui::daemon::DaemonConnection;
use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::turn_diff::{
    CompareOverlayLayout, CompareViewMode, DEFAULT_SPLIT_POSITION, MAX_SPLIT_POSITION,
    MIN_SPLIT_POSITION, TurnCompareState, TurnReceiptView, TurnUndoGuard,
    VIEWPORT_COMPARE_BAR_KEY, VIEWPORT_COMPARE_DIVIDER_KEY, VIEWPORT_COMPARE_EXIT_BTN_KEY,
    VIEWPORT_COMPARE_MODE_LABEL_KEY, VIEWPORT_COMPARE_OVERLAY_KEY,
    VIEWPORT_COMPARE_TOGGLE_BTN_KEY, build_turn_receipt_view, check_turn_undo_guard,
    compute_compare_overlay_layout, localize_turn_undo_guard, should_show_turn_receipt,
};

const INITIAL_CAPTION_MD: &str = "# Launch Caption\n\nOriginal launch copy before AI turn.\n";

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
    if bin_name == "zonda-mock-acp"
        && let Ok(explicit) = std::env::var("ZONDA_MOCK_ACP_BIN")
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

fn make_colorful_png_bytes(width: u32, height: u32) -> Vec<u8> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let color: [u8; 4] = if (x / 16 + y / 16) % 2 == 0 {
                [245, 158, 11, 255]
            } else {
                [56, 189, 248, 255]
            };
            let idx = ((y * width + x) * 4) as usize;
            pixels[idx..idx + 4].copy_from_slice(&color);
        }
    }
    let buf = RgbaImageBuffer::new(width, height, pixels).expect("colorful rgba buffer");
    encode_png_bytes(&buf).expect("encode colorful png")
}

/// Seeds a static Project matching `[mcp-edit]` targets (`comp-main` / `page-1` + `docs/caption.md`
/// attached to `deliv-main`) so live ACP turns mutate both the Composition and Copy Docs cleanly.
fn create_turn_diff_ui_project(project_dir: &Path, scratch_dir: &Path) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Turn Diff UI Studio", "2026-12-20T00:00:00Z")
            .expect("init project");

    let src_img = scratch_dir.join("hero_quad.png");
    fs::write(&src_img, make_colorful_png_bytes(128, 96)).expect("write hero png");
    let media = import_image_copy(&canonical_dir, &src_img, "media-hero", None)
        .expect("import hero image");
    project.media.insert(media.id.clone(), media);

    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Original Slide 1".to_string(),
                    width: 320,
                    height: 240,
                    background: ColorRgba::from_u8(20, 34, 58, 255),
                    layers: vec![Layer {
                        id: "layer-hero".to_string(),
                        name: "Hero Graphic".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 160.0,
                            y: 120.0,
                            scale_x: 1.5,
                            scale_y: 1.5,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "media-hero".to_string(),
                        },
                    }],
                }],
            },
        },
    );

    let caption_doc = CopyDoc {
        id: "copy-caption".to_string(),
        title: "Launch Caption".to_string(),
        path: "docs/caption.md".to_string(),
        language: Some("en".to_string()),
    };
    write_copy_doc_atomic(&canonical_dir, &caption_doc.path, INITIAL_CAPTION_MD)
        .expect("write initial caption.md");

    project.deliverables.insert(
        "deliv-main".to_string(),
        Deliverable {
            id: "deliv-main".to_string(),
            name: "Launch Poster".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 320,
            height: 240,
            copy_docs: vec![caption_doc],
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    (canonical_dir, project)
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

fn collect_tree_keys(tree: &Value) -> Vec<String> {
    tree.get("elements")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|el| el.get("key").and_then(Value::as_str).map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default()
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

fn sample_link() -> TurnSnapshotLink {
    TurnSnapshotLink {
        pre_snapshot_id: "snap-000001".to_string(),
        post_snapshot_id: "snap-000002".to_string(),
        pre_revision: 0,
        post_revision: 2,
    }
}

fn sample_summary() -> TurnDiffSummary {
    TurnDiffSummary {
        deliverables: EntityDiffIds {
            added: vec!["deliv-new".to_string()],
            modified: Vec::new(),
            removed: Vec::new(),
        },
        layers: EntityDiffIds {
            added: vec!["layer-cta".to_string()],
            modified: vec!["layer-title".to_string()],
            removed: Vec::new(),
        },
        clips: EntityDiffIds::default(),
        variables: EntityDiffIds {
            added: Vec::new(),
            modified: vec!["color.accent".to_string()],
            removed: Vec::new(),
        },
        copy_docs: EntityDiffIds {
            added: vec!["docs/notes.md".to_string()],
            modified: vec!["docs/caption.md".to_string()],
            removed: Vec::new(),
        },
    }
}

#[test]
fn adversarial_layer_firewall_turn_diff_module_isolation() {
    let root = repo_root();
    let src = fs::read_to_string(root.join("crates/zonda-ui/src/turn_diff.rs"))
        .expect("read crates/zonda-ui/src/turn_diff.rs");

    for forbidden in ["use rune", "rune::", "zonda_engine", "zondad", "zonda_acp"] {
        assert!(
            !src.contains(forbidden),
            "crates/zonda-ui/src/turn_diff.rs must never reference `{forbidden}` (ADR-0001)"
        );
    }
    for name in ["Language", "Locale", "Lang"] {
        let forbidden = format!("enum {name}");
        assert!(
            !src.contains(&forbidden),
            "crates/zonda-ui/src/turn_diff.rs must not hardcode `{forbidden}`"
        );
    }
}

#[test]
fn turn_compare_state_split_wipe_zoom_pan_alignment_and_dismiss() {
    assert_eq!(VIEWPORT_COMPARE_OVERLAY_KEY, "viewport-compare-overlay");
    assert_eq!(VIEWPORT_COMPARE_BAR_KEY, "viewport-compare-bar");
    assert_eq!(VIEWPORT_COMPARE_DIVIDER_KEY, "viewport-compare-divider");
    assert_eq!(
        VIEWPORT_COMPARE_TOGGLE_BTN_KEY,
        "viewport-compare-toggle-btn"
    );
    assert_eq!(VIEWPORT_COMPARE_EXIT_BTN_KEY, "viewport-compare-exit-btn");
    assert_eq!(
        VIEWPORT_COMPARE_MODE_LABEL_KEY,
        "viewport-compare-mode-label"
    );
    assert!((DEFAULT_SPLIT_POSITION - 0.5).abs() < 1e-6);
    assert!(MIN_SPLIT_POSITION > 0.0 && MIN_SPLIT_POSITION < DEFAULT_SPLIT_POSITION);
    assert!(MAX_SPLIT_POSITION < 1.0 && MAX_SPLIT_POSITION > DEFAULT_SPLIT_POSITION);

    let mut state = TurnCompareState::new();
    assert!(!state.is_active());
    assert!(state.active().is_none());
    assert!(state.active_turn_id().is_none());
    assert!(!state.is_comparing_turn("thread-1", "turn-1"));

    // Toggle on enters SplitWipe at DEFAULT_SPLIT_POSITION.
    assert!(state.toggle_turn("thread-1".to_string(), "turn-1".to_string(), sample_link()));
    assert!(state.is_active());
    assert_eq!(state.active_turn_id(), Some("turn-1"));
    assert!(state.is_comparing_turn("thread-1", "turn-1"));
    assert!(!state.is_comparing_turn("thread-1", "turn-2"));
    let active = state.active().expect("active compare session");
    assert_eq!(active.mode, CompareViewMode::SplitWipe);
    assert!((active.split_position - DEFAULT_SPLIT_POSITION).abs() < 1e-6);

    // Split-wipe position clamping & non-finite resilience.
    state.set_split_position(-2.0);
    assert!((state.active().expect("active").split_position - MIN_SPLIT_POSITION).abs() < 1e-6);
    state.set_split_position(4.0);
    assert!((state.active().expect("active").split_position - MAX_SPLIT_POSITION).abs() < 1e-6);
    state.set_split_position(0.35);
    assert!((state.active().expect("active").split_position - 0.35).abs() < 1e-6);
    state.set_split_position(f32::NAN);
    assert!(
        (state.active().expect("active").split_position - 0.35).abs() < 1e-6,
        "NaN split position must be ignored"
    );
    state.set_split_position(f32::INFINITY);
    assert!(
        (state.active().expect("active").split_position - 0.35).abs() < 1e-6,
        "Infinity split position must be ignored"
    );

    // Quick Before / After toggle cycles SplitWipe -> Before -> After -> SplitWipe.
    assert_eq!(state.toggle_before_after(), Some(CompareViewMode::Before));
    assert_eq!(state.active().expect("active").mode, CompareViewMode::Before);
    assert_eq!(state.toggle_before_after(), Some(CompareViewMode::After));
    assert_eq!(state.active().expect("active").mode, CompareViewMode::After);
    assert_eq!(
        state.toggle_before_after(),
        Some(CompareViewMode::SplitWipe)
    );
    assert_eq!(
        state.active().expect("active").mode,
        CompareViewMode::SplitWipe
    );

    // Overlay layout aligns strictly with CanvasViewportTransform under zoom & pan.
    let zoomed_tx = CanvasViewportTransform::new(
        [100.0, 50.0, 600.0, 400.0],
        320,
        240,
        2.0,
        [24.0, -16.0],
        [0.0, 0.0],
        2.0,
    )
    .expect("zoomed viewport transform");

    let split_layout: CompareOverlayLayout =
        compute_compare_overlay_layout(&zoomed_tx, CompareViewMode::SplitWipe, 0.25);
    assert_eq!(split_layout.canvas_rect, zoomed_tx.fitted_rect);
    let [cx, cy, cw, ch] = split_layout.canvas_rect;
    assert!((split_layout.divider_x - (cx + cw * 0.25)).abs() < 1e-3);
    assert!((split_layout.before_clip_rect[0] - cx).abs() < 1e-3);
    assert!((split_layout.before_clip_rect[1] - cy).abs() < 1e-3);
    assert!((split_layout.before_clip_rect[2] - cw * 0.25).abs() < 1e-3);
    assert!((split_layout.before_clip_rect[3] - ch).abs() < 1e-3);
    assert!((split_layout.after_clip_rect[0] - (cx + cw * 0.25)).abs() < 1e-3);
    assert!((split_layout.after_clip_rect[2] - cw * 0.75).abs() < 1e-3);

    let before_layout = compute_compare_overlay_layout(&zoomed_tx, CompareViewMode::Before, 0.25);
    assert_eq!(before_layout.before_clip_rect, zoomed_tx.fitted_rect);
    assert!((before_layout.after_clip_rect[2]).abs() < 1e-3);

    let after_layout = compute_compare_overlay_layout(&zoomed_tx, CompareViewMode::After, 0.25);
    assert!((after_layout.before_clip_rect[2]).abs() < 1e-3);
    assert_eq!(after_layout.after_clip_rect, zoomed_tx.fitted_rect);

    // Dragging divider pointer X within zoomed canvas_rect updates split position and switches back to SplitWipe.
    state.set_mode(CompareViewMode::Before);
    state.set_split_from_pointer_x(cx + cw * 0.7, split_layout.canvas_rect);
    let dragged = state.active().expect("active after drag");
    assert_eq!(dragged.mode, CompareViewMode::SplitWipe);
    assert!((dragged.split_position - 0.7).abs() < 1e-3);

    // Toggling the same turn off dismisses cleanly; explicit dismiss also clears cleanly.
    assert!(!state.toggle_turn("thread-1".to_string(), "turn-1".to_string(), sample_link()));
    assert!(!state.is_active());

    state.enter("thread-1".to_string(), "turn-2".to_string(), sample_link());
    assert!(state.is_active());
    state.dismiss();
    assert!(!state.is_active());
    assert!(state.active().is_none());
}

#[test]
fn turn_receipt_view_undo_guards_and_fluent_i18n_en_es() {
    // 1. `should_show_turn_receipt` shows only on mutating turns (`pre_revision != post_revision`).
    let base_turn = ChatTurn {
        turn_id: "turn-1".to_string(),
        turn_index: 1,
        prompt: "Inspect".to_string(),
        assistant_text: "Done".to_string(),
        thought_text: None,
        steps: Vec::new(),
        attachments: Vec::new(),
        status: ChatTurnStatus::Completed,
        stop_reason: Some(ChatStopReason::EndTurn),
        error: None,
        started_at: "2026-12-20T00:00:00Z".to_string(),
        completed_at: Some("2026-12-20T00:00:01Z".to_string()),
        snapshot_link: None,
        diff_summary: None,
    };
    assert!(!should_show_turn_receipt(&base_turn));

    let mut non_mutating_link_turn = base_turn.clone();
    non_mutating_link_turn.snapshot_link = Some(TurnSnapshotLink {
        pre_snapshot_id: "snap-1".to_string(),
        post_snapshot_id: "snap-2".to_string(),
        pre_revision: 4,
        post_revision: 4,
    });
    assert!(!should_show_turn_receipt(&non_mutating_link_turn));

    let mut mutating_turn = base_turn.clone();
    mutating_turn.snapshot_link = Some(sample_link());
    mutating_turn.diff_summary = Some(sample_summary());
    assert!(should_show_turn_receipt(&mutating_turn));

    // 2. Fluent localization across EN, ES, and generic BCP-47 fallback (FR).
    let mut catalog = I18nCatalog::bundled().expect("bundled catalog");
    let link = sample_link();
    let summary = sample_summary();

    let en_view: TurnReceiptView = build_turn_receipt_view(&catalog, &link, Some(&summary), false);
    let en_view_comparing = build_turn_receipt_view(&catalog, &link, Some(&summary), true);
    assert!(en_view.revision_label.contains('0') && en_view.revision_label.contains('2'));
    assert!(!en_view.summary_text.is_empty());
    assert_eq!(en_view.total_changes, summary.total_changes());
    assert_ne!(en_view.compare_label, en_view_comparing.compare_label);
    assert!(!en_view.undo_label.is_empty());

    for s in [
        &en_view.revision_label,
        &en_view.summary_text,
        &en_view.compare_label,
        &en_view_comparing.compare_label,
        &en_view.undo_label,
    ] {
        assert!(!s.contains('\u{2068}') && !s.contains('\u{2069}'));
    }

    // Verify Undo guard state machine & EN messages.
    assert_eq!(check_turn_undo_guard(false, false, true), TurnUndoGuard::Allowed);
    assert_eq!(
        check_turn_undo_guard(true, false, true),
        TurnUndoGuard::AgentTurnRunning
    );
    assert_eq!(
        check_turn_undo_guard(false, true, true),
        TurnUndoGuard::UnsavedCopyDocDrafts
    );
    assert_eq!(
        check_turn_undo_guard(false, false, false),
        TurnUndoGuard::MissingSnapshotLink
    );
    assert_eq!(localize_turn_undo_guard(&catalog, TurnUndoGuard::Allowed), None);
    let en_guard_running =
        localize_turn_undo_guard(&catalog, TurnUndoGuard::AgentTurnRunning).expect("en running");
    let en_guard_dirty =
        localize_turn_undo_guard(&catalog, TurnUndoGuard::UnsavedCopyDocDrafts).expect("en dirty");
    let en_guard_missing =
        localize_turn_undo_guard(&catalog, TurnUndoGuard::MissingSnapshotLink).expect("en missing");

    // Verify all new Fluent keys exist in EN and ES and localize distinctly.
    let simple_keys = [
        "turn-receipt-compare",
        "turn-receipt-compare-active",
        "turn-receipt-compare-tooltip",
        "turn-receipt-undo",
        "turn-receipt-undo-tooltip",
        "turn-receipt-summary-generic",
        "turn-receipt-err-no-snapshot",
        "viewport-compare-before",
        "viewport-compare-after",
        "viewport-compare-split",
        "viewport-compare-toggle-btn",
        "viewport-compare-toggle-tooltip",
        "viewport-compare-exit-btn",
        "viewport-compare-loading",
    ];
    let mut en_simple = Vec::new();
    for key in simple_keys {
        let val = catalog.lookup(key);
        assert!(!val.is_empty() && val != key, "missing en key `{key}`");
        assert!(!val.contains('\u{2068}') && !val.contains('\u{2069}'));
        en_simple.push((key, val));
    }

    let mut rev_args = FluentArgs::new();
    rev_args.set("from", 0);
    rev_args.set("to", 2);
    let en_rev = catalog.lookup_args("turn-receipt-rev", &rev_args);
    assert!(en_rev.contains('0') && en_rev.contains('2') && en_rev != "turn-receipt-rev");

    catalog.set_locale("es").expect("switch to es");
    let es_view = build_turn_receipt_view(&catalog, &link, Some(&summary), false);
    assert_ne!(en_view.summary_text, es_view.summary_text);
    assert_ne!(en_view.compare_label, es_view.compare_label);
    assert_ne!(en_view.undo_label, es_view.undo_label);

    let es_guard_running =
        localize_turn_undo_guard(&catalog, TurnUndoGuard::AgentTurnRunning).expect("es running");
    let es_guard_dirty =
        localize_turn_undo_guard(&catalog, TurnUndoGuard::UnsavedCopyDocDrafts).expect("es dirty");
    let es_guard_missing =
        localize_turn_undo_guard(&catalog, TurnUndoGuard::MissingSnapshotLink).expect("es missing");
    assert_ne!(en_guard_running, es_guard_running);
    assert_ne!(en_guard_dirty, es_guard_dirty);
    assert_ne!(en_guard_missing, es_guard_missing);

    for (key, en_val) in en_simple {
        let es_val = catalog.lookup(key);
        assert!(!es_val.is_empty() && es_val != key, "missing es key `{key}`");
        assert!(!es_val.contains('\u{2068}') && !es_val.contains('\u{2069}'));
        assert_ne!(
            en_val, es_val,
            "key `{key}` must localize between en and es (both were `{en_val}`)"
        );
    }

    // Generic 3rd BCP-47 locale (fr) falls back cleanly without panics.
    let mut fr_catalog = I18nCatalog::from_sources([
        ("en", include_str!("../locales/en/shell.ftl")),
        ("es", include_str!("../locales/es/shell.ftl")),
        ("fr", "locale-display-name = Français\n"),
    ])
    .expect("build 3-locale catalog");
    fr_catalog.set_locale("fr").expect("set fr");
    let fr_view = build_turn_receipt_view(&fr_catalog, &link, Some(&summary), false);
    assert_eq!(fr_view.undo_label, en_view.undo_label);
}

#[test]
fn headless_turn_receipt_compare_overlay_and_guarded_undo_turn_e2e() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let mock_acp_bin = ensure_bin("zonda-acp", "zonda-mock-acp");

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
        create_turn_diff_ui_project(&projects_dir.join("turn-diff-studio"), &scratch_dir);
    let caption_path = canonical_proj.join("docs").join("caption.md");
    let notes_path = canonical_proj.join("docs").join("notes.md");

    // --- Run 1 (EN): Mutating ACP turn -> Turn Receipt -> Compare (SplitWipe -> Toggle -> Exit) ---
    let run1_script = tmp.path().join("b3_run1_compare_en.json");
    fs::write(
        &run1_script,
        format!(
            r#"[
                {{"t": 0.04, "type": "tap", "key": "chat-send-btn", "hold": 0.02, "wait_s": 5.0}},
                {{"t": 0.10, "type": "move", "key": "chat-turn-receipt-0", "wait_s": 15.0}},
                {{"t": 0.16, "type": "tap", "key": "chat-turn-compare-btn-0", "hold": 0.02, "wait_s": 5.0}},
                {{"t": 0.22, "type": "move", "key": "{VIEWPORT_COMPARE_OVERLAY_KEY}", "wait_s": 10.0}},
                {{"t": 0.28, "type": "tap", "key": "{VIEWPORT_COMPARE_TOGGLE_BTN_KEY}", "hold": 0.02, "wait_s": 5.0}},
                {{"t": 0.36, "type": "tap", "key": "{VIEWPORT_COMPARE_EXIT_BTN_KEY}", "hold": 0.02, "wait_s": 5.0}}
            ]"#
        ),
    )
    .expect("write run1 script");

    let run1_snap = tmp.path().join("b3_run1_compare_en.png");
    let run1_tree_path = tmp.path().join("b3_run1_compare_en.json");
    let run1_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .env("ZONDA_MOCK_ACP_BIN", &mock_acp_bin)
        .args([
            "--script",
            run1_script.to_str().expect("run1 script"),
            "--snap",
            run1_snap.to_str().expect("run1 snap"),
            "--tree",
            run1_tree_path.to_str().expect("run1 tree"),
            "--tree-at",
            "0.12",
            "--tree-at",
            "0.24",
            "--tree-at",
            "0.32",
            "--fps",
            "120",
            "--at",
            "0.42",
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
            "--layout",
            "chat-first",
            "--locale",
            "en",
            "--chat-profile",
            "mock",
            "--chat-thread",
            "thread-diff",
            "--chat-prompt",
            "[mcp-edit] Update slide title and launch copy",
        ])
        .output()
        .expect("run zonda-ui b3 run1");
    assert!(
        run1_out.status.success(),
        "zonda-ui B3 run1 failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run1_out.stdout),
        String::from_utf8_lossy(&run1_out.stderr)
    );
    assert!(run1_snap.is_file(), "expected run1 snapshot PNG");

    let tree_receipt = read_tree(&tmp.path().join("b3_run1_compare_en.0.json"));
    let receipt_keys = collect_tree_keys(&tree_receipt);
    for required in [
        "chat-turn-receipt-0",
        "chat-turn-receipt-rev-0",
        "chat-turn-receipt-summary-0",
        "chat-turn-compare-btn-0",
        "chat-turn-undo-btn-0",
    ] {
        assert!(
            find_element(&tree_receipt, required).is_some(),
            "expected Turn Receipt key `{required}` after mutating turn; keys: {receipt_keys:?}"
        );
    }
    assert!(
        find_element(&tree_receipt, VIEWPORT_COMPARE_OVERLAY_KEY).is_none(),
        "Compare overlay must not be visible before clicking Compare"
    );

    let tree_compare_split = read_tree(&tmp.path().join("b3_run1_compare_en.1.json"));
    let compare_keys = collect_tree_keys(&tree_compare_split);
    for required in [
        VIEWPORT_COMPARE_OVERLAY_KEY,
        VIEWPORT_COMPARE_BAR_KEY,
        VIEWPORT_COMPARE_MODE_LABEL_KEY,
        VIEWPORT_COMPARE_DIVIDER_KEY,
        VIEWPORT_COMPARE_TOGGLE_BTN_KEY,
        VIEWPORT_COMPARE_EXIT_BTN_KEY,
    ] {
        assert!(
            find_element(&tree_compare_split, required).is_some(),
            "expected Compare overlay key `{required}` when Compare is active; keys: {compare_keys:?}"
        );
    }
    let split_mode_text = element_text(&tree_compare_split, VIEWPORT_COMPARE_MODE_LABEL_KEY);

    let tree_compare_toggled = read_tree(&tmp.path().join("b3_run1_compare_en.2.json"));
    assert!(
        find_element(&tree_compare_toggled, VIEWPORT_COMPARE_OVERLAY_KEY).is_some(),
        "Compare overlay must remain open after toggling Before/After"
    );
    let toggled_mode_text = element_text(&tree_compare_toggled, VIEWPORT_COMPARE_MODE_LABEL_KEY);
    assert_ne!(
        split_mode_text, toggled_mode_text,
        "clicking Before/After toggle must switch comparison mode label"
    );

    let tree_after_exit = read_tree(&run1_tree_path);
    assert!(
        find_element(&tree_after_exit, VIEWPORT_COMPARE_OVERLAY_KEY).is_none(),
        "clicking Exit Compare must cleanly dismiss the viewport comparison overlay"
    );
    assert!(
        notes_path.is_file(),
        "expected [mcp-edit] turn to have created docs/notes.md"
    );

    // --- Run 2 (EN): Non-mutating turn omits Turn Receipt strip cleanly ---
    let run2_script = tmp.path().join("b3_run2_readonly.json");
    fs::write(
        &run2_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "chat-send-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.12, "type": "move", "key": "chat-turn-status-completed-0", "wait_s": 15.0}
        ]"#,
    )
    .expect("write run2 script");
    let run2_tree_path = tmp.path().join("b3_run2_readonly.json");
    let run2_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .env("ZONDA_MOCK_ACP_BIN", &mock_acp_bin)
        .args([
            "--script",
            run2_script.to_str().expect("run2 script"),
            "--tree",
            run2_tree_path.to_str().expect("run2 tree"),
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
            "--layout",
            "chat-first",
            "--locale",
            "en",
            "--chat-profile",
            "mock",
            "--chat-thread",
            "thread-readonly",
            "--chat-prompt",
            "[mcp-inspect-only] Inspect only",
        ])
        .output()
        .expect("run zonda-ui b3 run2");
    assert!(
        run2_out.status.success(),
        "zonda-ui B3 run2 failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run2_out.stdout),
        String::from_utf8_lossy(&run2_out.stderr)
    );
    let tree_readonly = read_tree(&run2_tree_path);
    assert!(
        find_element(&tree_readonly, "chat-turn-status-completed-0").is_some(),
        "read-only turn must complete"
    );
    assert!(
        find_element(&tree_readonly, "chat-turn-receipt-0").is_none(),
        "non-mutating turn must NOT display a Turn Receipt strip"
    );

    // --- Run 3 (EN & ES): Unsaved Copy Doc drafts guard blocks Undo turn with localized message ---
    for locale in ["en", "es"] {
        let dirty_script = tmp.path().join(format!("b3_run3_dirty_{locale}.json"));
        fs::write(
            &dirty_script,
            format!(
                r#"[
                    {{"t": 0.04, "type": "tap", "key": "chat-tab-copy", "hold": 0.02, "wait_s": 5.0}},
                    {{"t": 0.12, "type": "tap", "key": "{COPY_DOC_EDITOR_INPUT_KEY}", "hold": 0.02, "wait_s": 5.0}},
                    {{"t": 0.18, "type": "type", "text": " UNSAVED DRAFT", "every": 0.01}},
                    {{"t": 0.36, "type": "tap", "key": "chat-tab-chat", "hold": 0.02, "wait_s": 5.0}},
                    {{"t": 0.44, "type": "tap", "key": "chat-turn-undo-btn-0", "hold": 0.02, "wait_s": 5.0}}
                ]"#
            ),
        )
        .expect("write dirty guard script");

        let dirty_tree_path = tmp.path().join(format!("b3_run3_dirty_{locale}.json"));
        let dirty_out = Command::new(&ui_bin)
            .env("ZONDA_DAEMON_BIN", &zondad_bin)
            .env("ZONDA_MOCK_ACP_BIN", &mock_acp_bin)
            .args([
                "--script",
                dirty_script.to_str().expect("dirty script"),
                "--tree",
                dirty_tree_path.to_str().expect("dirty tree"),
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
                canonical_proj.to_str().expect("project"),
                "--layout",
                "chat-first",
                "--locale",
                locale,
                "--chat-profile",
                "mock",
                "--chat-thread",
                "thread-diff",
            ])
            .output()
            .expect("run zonda-ui dirty guard");
        assert!(
            dirty_out.status.success(),
            "zonda-ui dirty guard ({locale}) failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&dirty_out.stdout),
            String::from_utf8_lossy(&dirty_out.stderr)
        );

        let dirty_tree = read_tree(&dirty_tree_path);
        let mut catalog = I18nCatalog::bundled().expect("bundled catalog");
        catalog.set_locale(locale).expect("set locale");
        let expected_guard =
            localize_turn_undo_guard(&catalog, TurnUndoGuard::UnsavedCopyDocDrafts)
                .expect("expected dirty draft guard string");
        let mut texts = Vec::new();
        collect_tree_strings(&dirty_tree, &mut texts);
        assert!(
            texts.iter().any(|s| s.contains(&expected_guard)),
            "expected localized dirty-draft guard `{expected_guard}` in {locale} tree; texts: {texts:?}"
        );
        assert!(
            notes_path.is_file(),
            "blocked dirty-draft Undo turn ({locale}) must NOT revert docs/notes.md"
        );
    }

    // --- Run 4 (EN): Active agent turn guard blocks Undo turn cleanly ---
    let active_guard_script = tmp.path().join("b3_run4_active_guard.json");
    fs::write(
        &active_guard_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "chat-send-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.10, "type": "move", "key": "chat-cancel-btn", "wait_s": 10.0},
            {"t": 0.14, "type": "tap", "key": "chat-turn-undo-btn-0", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.24, "type": "tap", "key": "chat-cancel-btn", "hold": 0.02, "wait_s": 5.0},
            {"t": 0.30, "type": "move", "key": "chat-send-btn", "wait_s": 10.0}
        ]"#,
    )
    .expect("write active guard script");
    let active_guard_tree_path = tmp.path().join("b3_run4_active_guard.json");
    let active_guard_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .env("ZONDA_MOCK_ACP_BIN", &mock_acp_bin)
        .args([
            "--script",
            active_guard_script.to_str().expect("active guard script"),
            "--tree",
            active_guard_tree_path.to_str().expect("active guard tree"),
            "--tree-at",
            "0.20",
            "--fps",
            "120",
            "--at",
            "0.36",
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
            "--layout",
            "chat-first",
            "--locale",
            "en",
            "--chat-profile",
            "mock",
            "--chat-thread",
            "thread-diff",
            "--chat-prompt",
            "[slow] active turn guard check",
        ])
        .output()
        .expect("run zonda-ui active guard");
    assert!(
        active_guard_out.status.success(),
        "zonda-ui active-turn guard failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&active_guard_out.stdout),
        String::from_utf8_lossy(&active_guard_out.stderr)
    );
    let active_guard_tree = read_tree(&tmp.path().join("b3_run4_active_guard.0.json"));
    let _final_active_tree = read_tree(&active_guard_tree_path);
    let en_catalog = I18nCatalog::bundled().expect("bundled catalog");
    let expected_running_guard =
        localize_turn_undo_guard(&en_catalog, TurnUndoGuard::AgentTurnRunning)
            .expect("expected active-turn guard string");
    let mut active_texts = Vec::new();
    collect_tree_strings(&active_guard_tree, &mut active_texts);
    assert!(
        active_texts
            .iter()
            .any(|s| s.contains(&expected_running_guard)),
        "expected localized active-turn guard `{expected_running_guard}` while turn is running; texts: {active_texts:?}"
    );
    assert!(
        notes_path.is_file(),
        "blocked active-turn Undo must NOT revert docs/notes.md"
    );

    // --- Run 5 (EN): Idle 1-click Undo turn atomically restores pre_snapshot_id ---
    let undo_script = tmp.path().join("b3_run5_undo_idle.json");
    fs::write(
        &undo_script,
        r#"[
            {"t": 0.06, "type": "tap", "key": "chat-turn-undo-btn-0", "hold": 0.02, "wait_s": 5.0}
        ]"#,
    )
    .expect("write idle undo script");
    let undo_tree_path = tmp.path().join("b3_run5_undo_idle.json");
    let undo_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .env("ZONDA_MOCK_ACP_BIN", &mock_acp_bin)
        .args([
            "--script",
            undo_script.to_str().expect("undo script"),
            "--tree",
            undo_tree_path.to_str().expect("undo tree"),
            "--fps",
            "120",
            "--at",
            "0.40",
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
            "--layout",
            "chat-first",
            "--locale",
            "en",
            "--chat-profile",
            "mock",
            "--chat-thread",
            "thread-diff",
        ])
        .output()
        .expect("run zonda-ui idle undo");
    assert!(
        undo_out.status.success(),
        "zonda-ui idle undo failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&undo_out.stdout),
        String::from_utf8_lossy(&undo_out.stderr)
    );
    let _undo_tree = read_tree(&undo_tree_path);

    assert_eq!(
        fs::read_to_string(&caption_path).expect("read restored caption.md"),
        INITIAL_CAPTION_MD,
        "1-click Undo turn must restore docs/caption.md to exact pre-turn content"
    );
    assert!(
        !notes_path.exists(),
        "1-click Undo turn must remove docs/notes.md created during the AI turn"
    );
}
