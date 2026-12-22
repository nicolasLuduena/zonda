use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use image::GenericImageView;
use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    Clip, ColorRgba, Composition, CompositionKind, Deliverable, EXPORTS_DIR_NAME, ExportFormat,
    Layer, LayerKind, Page, Project, Timeline, Track, TrackKind, Transform2D, import_image_copy,
    init_project_in_dir, save_project_dir,
};
use zonda_media::{ExportJobProgress, ExportJobState, ImportOptions, smart_media_import};
use zonda_time::{FrameRate, Rational, Ticks};
use zonda_ui::daemon::{
    BridgeActionErrorKind, BridgeCommand, BridgeEvent, DaemonBridge, DaemonConnection, DaemonPaths,
    ExportJobRecord,
};
use zonda_ui::export::{
    ExportDrawerState, ExportProfile, ExportTargetKind, MAX_TRACKED_EXPORT_JOBS,
    deliverable_check_key, deliverable_item_key, display_export_path, export_job_state_key,
    profiles_for_composition, progress_percent, validate_reveal_export_path,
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

fn fixture_quad_png() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn fixture_bt709_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_bt709_quads.mp4")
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

fn create_mixed_export_project(project_dir: &Path) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "Export Studio", "2026-12-16T00:00:00Z")
            .expect("init export studio project");

    let img_media = import_image_copy(&canonical_dir, &fixture_quad_png(), "media-quad", None)
        .expect("import quad image");
    project.media.insert(img_media.id.clone(), img_media);

    let vid_media = smart_media_import(
        &canonical_dir,
        &fixture_bt709_mp4(),
        "media-video",
        ImportOptions::default(),
    )
    .expect("import bt709 video");
    let vid_dur = vid_media
        .duration
        .unwrap_or_else(|| Ticks::from_millis(500).expect("500ms"));
    project.media.insert(vid_media.id.clone(), vid_media);

    // 1. Static composition + Deliverable (`deliv-hero`)
    project.compositions.insert(
        "comp-hero".to_string(),
        Composition {
            id: "comp-hero".to_string(),
            name: "Hero Graphic".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(20, 30, 64, 255),
                    layers: vec![Layer {
                        id: "layer-quad".to_string(),
                        name: "Quad Layer".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 64.0,
                            y: 48.0,
                            scale_x: 2.0,
                            scale_y: 2.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Image {
                            media_id: "media-quad".to_string(),
                        },
                    }],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-hero".to_string(),
        Deliverable {
            id: "deliv-hero".to_string(),
            name: "Hero Still".to_string(),
            composition_id: "comp-hero".to_string(),
            format: ExportFormat::Png,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );

    // 2. Timed composition + Deliverable (`deliv-reel`)
    let short_dur = Ticks::from_millis(500)
        .expect("500ms")
        .min(vid_dur);
    project.compositions.insert(
        "comp-reel".to_string(),
        Composition {
            id: "comp-reel".to_string(),
            name: "Launch Reel".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 128,
                    height: 96,
                    background: ColorRgba::from_u8(12, 16, 24, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: short_dur,
                    tracks: vec![Track {
                        id: "track-v1".to_string(),
                        name: "Video 1".to_string(),
                        kind: TrackKind::Video,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-v1".to_string(),
                            name: "Quads Clip".to_string(),
                            media_id: "media-video".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: short_dur,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 64.0,
                                y: 48.0,
                                scale_x: 1.0,
                                scale_y: 1.0,
                                rotation_deg: 0.0,
                            },
                        }],
                    }],
                },
            },
        },
    );
    project.deliverables.insert(
        "deliv-reel".to_string(),
        Deliverable {
            id: "deliv-reel".to_string(),
            name: "Launch Reel".to_string(),
            composition_id: "comp-reel".to_string(),
            format: ExportFormat::Mp4,
            width: 128,
            height: 96,
            copy_docs: Vec::new(),
        },
    );

    let _ = save_project_dir(&canonical_dir, &project).expect("save export studio project");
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

fn sample_job(
    job_id: &str,
    project_dir: &str,
    deliverable_id: &str,
    format: ExportFormat,
    progress: ExportJobProgress,
    output_paths: Vec<String>,
) -> ExportJobRecord {
    ExportJobRecord {
        job_id: job_id.to_string(),
        project_dir: project_dir.to_string(),
        deliverable_id: deliverable_id.to_string(),
        deliverable_name: format!("Name {deliverable_id}"),
        composition_id: "comp-1".to_string(),
        format,
        progress,
        output_paths,
        created_at: "2026-12-16T00:00:00Z".to_string(),
        updated_at: "2026-12-16T00:00:01Z".to_string(),
    }
}

#[test]
fn export_profiles_and_fluent_i18n_localize_all_export_drawer_copy_in_en_and_es() {
    // 1. Format profiles per CompositionKind
    let static_kind = CompositionKind::Static { pages: vec![] };
    let timed_kind = CompositionKind::Timed {
        timeline: Timeline {
            width: 128,
            height: 96,
            background: ColorRgba::from_u8(0, 0, 0, 255),
            frame_rate: FrameRate::FPS_30,
            duration: Ticks::from_seconds(1).expect("1s"),
            tracks: vec![],
        },
    };

    assert_eq!(
        ExportTargetKind::from_composition_kind(&static_kind),
        ExportTargetKind::Static
    );
    assert_eq!(
        ExportTargetKind::from_composition_kind(&timed_kind),
        ExportTargetKind::Timed
    );
    assert_eq!(
        profiles_for_composition(&timed_kind),
        &[ExportProfile::Mp4H264Aac]
    );
    assert_eq!(
        profiles_for_composition(&static_kind),
        &[
            ExportProfile::Png,
            ExportProfile::Jpg,
            ExportProfile::Webp,
            ExportProfile::Pdf,
        ]
    );

    assert_eq!(ExportProfile::Mp4H264Aac.format(), ExportFormat::Mp4);
    assert_eq!(ExportProfile::Png.format(), ExportFormat::Png);
    assert_eq!(ExportProfile::Jpg.format(), ExportFormat::Jpg);
    assert_eq!(ExportProfile::Webp.format(), ExportFormat::Webp);
    assert_eq!(ExportProfile::Pdf.format(), ExportFormat::Pdf);

    assert!(ExportProfile::Mp4H264Aac.is_compatible_with(ExportTargetKind::Timed));
    assert!(!ExportProfile::Mp4H264Aac.is_compatible_with(ExportTargetKind::Static));
    for static_prof in [
        ExportProfile::Png,
        ExportProfile::Jpg,
        ExportProfile::Webp,
        ExportProfile::Pdf,
    ] {
        assert!(static_prof.is_compatible_with(ExportTargetKind::Static));
        assert!(!static_prof.is_compatible_with(ExportTargetKind::Timed));
    }

    assert_eq!(ExportProfile::Mp4H264Aac.element_key(), "export-profile-mp4");
    assert_eq!(ExportProfile::Png.element_key(), "export-profile-png");
    assert_eq!(ExportProfile::Jpg.element_key(), "export-profile-jpg");
    assert_eq!(ExportProfile::Webp.element_key(), "export-profile-webp");
    assert_eq!(ExportProfile::Pdf.element_key(), "export-profile-pdf");
    assert_eq!(
        deliverable_item_key("deliv-hero"),
        "export-deliverable-item-deliv-hero"
    );
    assert_eq!(
        deliverable_check_key("deliv-hero"),
        "export-deliverable-check-deliv-hero"
    );

    // 2. Fluent `.ftl` catalog coverage in both `en` and `es` (generic BCP-47, zero bidi isolates)
    let catalog = I18nCatalog::bundled().expect("bundled en/es catalog");

    let required_translated_keys = [
        "export-open-button",
        "export-open-tooltip",
        "export-drawer-title",
        "export-drawer-close",
        "export-deliverables-heading",
        "export-select-all",
        "export-no-deliverables",
        "export-no-project",
        "export-profile-heading",
        "export-profile-mp4-desc",
        "export-profile-png-desc",
        "export-profile-jpg-desc",
        "export-profile-webp-desc",
        "export-profile-pdf-desc",
        "export-start-button",
        "export-jobs-heading",
        "export-jobs-empty",
        export_job_state_key(ExportJobState::Queued),
        export_job_state_key(ExportJobState::Running),
        export_job_state_key(ExportJobState::Completed),
        export_job_state_key(ExportJobState::Failed),
        export_job_state_key(ExportJobState::Cancelled),
        "export-cancel-button",
        "export-reveal-button",
    ];
    for key in required_translated_keys {
        let en = catalog
            .lookup_exact_locale("en", key)
            .unwrap_or_else(|| panic!("en catalog missing Fluent key `{key}`"));
        let es = catalog
            .lookup_exact_locale("es", key)
            .unwrap_or_else(|| panic!("es catalog missing Fluent key `{key}`"));
        assert!(!en.trim().is_empty() && en != key);
        assert!(!es.trim().is_empty() && es != key);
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
            "Fluent key `{key}` must be localized differently in en (`{en}`) and es (`{es}`)"
        );
    }

    // Profile short labels exist in both en and es (may share technical format acronyms like PNG/PDF)
    for prof in [
        ExportProfile::Mp4H264Aac,
        ExportProfile::Png,
        ExportProfile::Jpg,
        ExportProfile::Webp,
        ExportProfile::Pdf,
    ] {
        let key = prof.label_key();
        let en = catalog
            .lookup_exact_locale("en", key)
            .unwrap_or_else(|| panic!("en catalog missing profile label `{key}`"));
        let es = catalog
            .lookup_exact_locale("es", key)
            .unwrap_or_else(|| panic!("es catalog missing profile label `{key}`"));
        assert!(!en.trim().is_empty() && en != key);
        assert!(!es.trim().is_empty() && es != key);
        assert!(!en.contains('\u{2068}') && !es.contains('\u{2068}'));
    }

    // Parameterized keys interpolate cleanly in both `en` and `es`
    let mut count_args = FluentArgs::new();
    count_args.set("count", 2i64);
    let en_start_n = catalog.lookup_for("en", "export-start-selected-button", Some(&count_args));
    let es_start_n = catalog.lookup_for("es", "export-start-selected-button", Some(&count_args));
    assert!(en_start_n.contains('2') && es_start_n.contains('2'));
    assert_ne!(en_start_n, es_start_n);

    let mut prog_args = FluentArgs::new();
    prog_args.set("current", 12i64);
    prog_args.set("total", 30i64);
    prog_args.set("percent", 40i64);
    let en_prog = catalog.lookup_for("en", "export-job-progress-frames", Some(&prog_args));
    let es_prog = catalog.lookup_for("es", "export-job-progress-frames", Some(&prog_args));
    assert!(en_prog.contains("12") && en_prog.contains("30") && en_prog.contains("40"));
    assert!(es_prog.contains("12") && es_prog.contains("30") && es_prog.contains("40"));
    assert_ne!(en_prog, es_prog);

    let mut path_args = FluentArgs::new();
    path_args.set("path", "exports/deliv-hero.png");
    let en_reveal = catalog.lookup_for("en", "export-reveal-ready", Some(&path_args));
    let es_reveal = catalog.lookup_for("es", "export-reveal-ready", Some(&path_args));
    assert!(en_reveal.contains("exports/deliv-hero.png"));
    assert!(es_reveal.contains("exports/deliv-hero.png"));
    assert_ne!(en_reveal, es_reveal);

    let mut reason_args = FluentArgs::new();
    reason_args.set("reason", "disk full");
    let en_rev_err = catalog.lookup_for("en", "export-reveal-failed", Some(&reason_args));
    let es_rev_err = catalog.lookup_for("es", "export-reveal-failed", Some(&reason_args));
    assert!(en_rev_err.contains("disk full") && es_rev_err.contains("disk full"));
    assert_ne!(en_rev_err, es_rev_err);

    let en_act_err = catalog.lookup_for("en", "export-action-failed", Some(&reason_args));
    let es_act_err = catalog.lookup_for("es", "export-action-failed", Some(&reason_args));
    assert!(en_act_err.contains("disk full") && es_act_err.contains("disk full"));
    assert_ne!(en_act_err, es_act_err);
}

#[test]
fn export_path_helpers_and_drawer_state_enforce_security_selection_and_monotonic_jobs() {
    let tmp = TempDir::new().expect("tempdir");
    let (proj_dir, project) = create_mixed_export_project(&tmp.path().join("drawer-state-proj"));
    let exports_dir = proj_dir.join(EXPORTS_DIR_NAME);
    fs::create_dir_all(&exports_dir).expect("mkdir exports");
    let good_file = exports_dir.join("deliv-hero.png");
    fs::write(&good_file, b"fake-png-bytes").expect("write good export file");

    let outside_file = tmp.path().join("secret.txt");
    fs::write(&outside_file, b"top-secret").expect("write outside file");

    // 1. Deterministic path display helper (no ephemeral tempdir prefix!)
    assert_eq!(
        display_export_path(&proj_dir, &good_file).as_deref(),
        Some("exports/deliv-hero.png")
    );
    assert_eq!(
        display_export_path(&proj_dir, &exports_dir.join("nested").join("slide-01.webp")).as_deref(),
        Some("exports/nested/slide-01.webp")
    );
    assert_eq!(display_export_path(&proj_dir, &outside_file), None);
    assert_eq!(
        display_export_path(&proj_dir, Path::new("../escape.png")),
        None
    );
    assert_eq!(
        display_export_path(&proj_dir, &proj_dir.join("zonda.json")),
        None
    );

    // 2. Strict reveal path validator rejects outside, missing, traversal, and symlink-escaped paths
    let validated = validate_reveal_export_path(&proj_dir, &good_file)
        .expect("regular file strictly inside <project>/exports/ must validate");
    assert_eq!(
        validated,
        fs::canonicalize(&good_file).expect("canonical good file")
    );
    assert!(validate_reveal_export_path(&proj_dir, &outside_file).is_err());
    assert!(validate_reveal_export_path(&proj_dir, &exports_dir.join("missing.png")).is_err());
    assert!(validate_reveal_export_path(&proj_dir, Path::new("../escape.png")).is_err());
    assert!(validate_reveal_export_path(&proj_dir, &proj_dir.join("zonda.json")).is_err());

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let sym_escape = exports_dir.join("symlink-secret.png");
        symlink(&outside_file, &sym_escape).expect("create symlink escape");
        assert!(
            validate_reveal_export_path(&proj_dir, &sym_escape).is_err(),
            "symlink escaping <project>/exports/ must be rejected by validate_reveal_export_path"
        );
    }

    // 3. ExportDrawerState open/close, multi-deliverable selection, focus, and profile compatibility
    let mut state = ExportDrawerState::new();
    assert!(!state.is_open());

    state.open(Some(&project), Some("deliv-hero"));
    assert!(state.is_open());
    assert_eq!(state.focused_deliverable_id(), Some("deliv-hero"));
    assert!(state.is_deliverable_selected("deliv-hero"));
    assert!(!state.is_deliverable_selected("deliv-reel"));
    assert_eq!(
        state.profile_for_deliverable("deliv-hero", &project),
        Some(ExportProfile::Png)
    );
    assert_eq!(
        state.profile_for_deliverable("deliv-reel", &project),
        Some(ExportProfile::Mp4H264Aac)
    );

    // Profile switching respects CompositionKind strictly
    state
        .set_profile_for_deliverable("deliv-hero", ExportProfile::Pdf, &project)
        .expect("static deliverable accepts PDF");
    assert_eq!(
        state.profile_for_deliverable("deliv-hero", &project),
        Some(ExportProfile::Pdf)
    );
    assert!(
        state
            .set_profile_for_deliverable("deliv-hero", ExportProfile::Mp4H264Aac, &project)
            .is_err(),
        "static deliverable must reject MP4 profile"
    );
    assert_eq!(
        state.profile_for_deliverable("deliv-hero", &project),
        Some(ExportProfile::Pdf),
        "failed profile change must not mutate existing profile"
    );
    assert!(
        state
            .set_profile_for_deliverable("deliv-reel", ExportProfile::Png, &project)
            .is_err(),
        "timed deliverable must reject PNG profile"
    );
    assert!(
        state
            .set_profile_for_deliverable("unknown-deliv", ExportProfile::Png, &project)
            .is_err()
    );

    // Multi-deliverable selection + planned_exports
    state.toggle_deliverable_selection("deliv-reel", &project);
    assert_eq!(
        state.selected_deliverable_ids(),
        vec!["deliv-hero".to_string(), "deliv-reel".to_string()]
    );
    assert_eq!(
        state.planned_exports(&project),
        vec![
            ("deliv-hero".to_string(), ExportProfile::Pdf),
            ("deliv-reel".to_string(), ExportProfile::Mp4H264Aac),
        ]
    );
    state.toggle_deliverable_selection("deliv-hero", &project);
    assert_eq!(state.selected_deliverable_ids(), vec!["deliv-reel".to_string()]);
    state.select_all_deliverables(&project);
    assert_eq!(
        state.selected_deliverable_ids(),
        vec!["deliv-hero".to_string(), "deliv-reel".to_string()]
    );
    state.focus_deliverable("deliv-reel", &project);
    assert_eq!(state.focused_deliverable_id(), Some("deliv-reel"));

    // 4. Progress percentage & live ExportJobRecord updates (non-regressing terminal state & bounded list)
    assert_eq!(progress_percent(&ExportJobProgress::queued(30)), 0);
    assert_eq!(progress_percent(&ExportJobProgress::running(15, 30)), 50);
    assert_eq!(progress_percent(&ExportJobProgress::running(99, 30)), 100);
    assert_eq!(progress_percent(&ExportJobProgress::running(0, 0)), 0);
    assert_eq!(progress_percent(&ExportJobProgress::completed(30)), 100);

    let pdir_str = proj_dir.to_string_lossy().to_string();
    state.upsert_job(sample_job(
        "job-1",
        &pdir_str,
        "deliv-reel",
        ExportFormat::Mp4,
        ExportJobProgress::queued(30),
        vec![],
    ));
    assert!(state.has_active_jobs());

    state.upsert_job(sample_job(
        "job-1",
        &pdir_str,
        "deliv-reel",
        ExportFormat::Mp4,
        ExportJobProgress::running(12, 30),
        vec![],
    ));
    assert!(state.has_active_jobs());
    assert_eq!(state.jobs()[0].progress.current_frame, 12);

    state.upsert_job(sample_job(
        "job-1",
        &pdir_str,
        "deliv-reel",
        ExportFormat::Mp4,
        ExportJobProgress::completed(30),
        vec![exports_dir.join("deliv-reel.mp4").to_string_lossy().to_string()],
    ));
    assert!(!state.has_active_jobs());
    assert_eq!(state.jobs()[0].progress.state, ExportJobState::Completed);

    // Stale Running event must NEVER regress a terminal Completed job back to Running
    state.upsert_job(sample_job(
        "job-1",
        &pdir_str,
        "deliv-reel",
        ExportFormat::Mp4,
        ExportJobProgress::running(20, 30),
        vec![],
    ));
    assert_eq!(
        state.jobs()[0].progress.state,
        ExportJobState::Completed,
        "stale non-terminal event must not overwrite terminal Completed state"
    );

    // Bounded tracked jobs list capped at MAX_TRACKED_EXPORT_JOBS
    for i in 0..(MAX_TRACKED_EXPORT_JOBS + 20) {
        state.upsert_job(sample_job(
            &format!("bulk-job-{i}"),
            &pdir_str,
            "deliv-hero",
            ExportFormat::Png,
            ExportJobProgress::completed(1),
            vec![],
        ));
    }
    assert!(
        state.jobs().len() <= MAX_TRACKED_EXPORT_JOBS,
        "tracked jobs must remain bounded at <= {MAX_TRACKED_EXPORT_JOBS}, got {}",
        state.jobs().len()
    );

    state.set_reveal_status(Some("Output ready at exports/deliv-hero.png".to_string()));
    assert_eq!(
        state.reveal_status(),
        Some("Output ready at exports/deliv-hero.png")
    );
    state.close();
    assert!(!state.is_open());
}

#[tokio::test]
async fn daemon_bridge_and_connection_drive_live_export_jobs_ws_updates_and_cancellation() {
    let zondad_bin = ensure_zondad_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let (proj_dir, mut project) = create_mixed_export_project(&projects_dir.join("bridge-export"));

    // Add a longer timed deliverable for reliable BridgeCommand::CancelExportJob verification
    let long_dur = Ticks::from_seconds(6).expect("6s");
    project.compositions.insert(
        "comp-long".to_string(),
        Composition {
            id: "comp-long".to_string(),
            name: "Long Cut".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 640,
                    height: 360,
                    background: ColorRgba::from_u8(16, 20, 28, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: long_dur,
                    tracks: vec![Track {
                        id: "track-long-ov".to_string(),
                        name: "Overlay".to_string(),
                        kind: TrackKind::Overlay,
                        visible: true,
                        clips: vec![Clip {
                            id: "clip-long-ov".to_string(),
                            name: "Quad".to_string(),
                            media_id: "media-quad".to_string(),
                            timeline_in: Ticks::ZERO,
                            duration: long_dur,
                            source_in: Ticks::ZERO,
                            playback_rate: Rational::ONE,
                            opacity: 1.0,
                            transform: Transform2D {
                                x: 320.0,
                                y: 180.0,
                                scale_x: 4.0,
                                scale_y: 4.0,
                                rotation_deg: 0.0,
                            },
                        }],
                    }],
                },
            },
        },
    );
    project.deliverables.insert(
        "deliv-long".to_string(),
        Deliverable {
            id: "deliv-long".to_string(),
            name: "Long Reel".to_string(),
            composition_id: "comp-long".to_string(),
            format: ExportFormat::Mp4,
            width: 640,
            height: 360,
            copy_docs: Vec::new(),
        },
    );
    let _ = save_project_dir(&proj_dir, &project).expect("save project with deliv-long");

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };

    // 1. Direct DaemonConnection adversarial traversal rejection before hitting network
    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn zondad");
    assert!(
        conn.start_export(Path::new("../escape"), "deliv-hero", Some(ExportFormat::Png), None)
            .await
            .is_err()
    );
    assert!(
        conn.start_export(&proj_dir, "deliv-hero", Some(ExportFormat::Png), Some("../escape.png"))
            .await
            .is_err()
    );
    assert!(conn.list_exports(Path::new("../escape")).await.is_err());
    assert!(conn.get_export(Path::new("../escape"), "job-1").await.is_err());
    assert!(conn.cancel_export(Path::new("../escape"), "job-1").await.is_err());

    // 2. DaemonBridge end-to-end: ListExportJobs -> StartExportJob -> live WS ExportJobUpdated -> Completed
    let (bridge, initial) = DaemonBridge::start(paths, Some(proj_dir.clone()), Duration::from_secs(5));
    assert!(
        matches!(initial, Some(BridgeEvent::Connected { ws_live: true, .. })),
        "expected Connected bridge with live WS, got {initial:?}"
    );

    let listed0 = bridge.send_blocking(BridgeCommand::ListExportJobs, Duration::from_secs(3));
    match listed0 {
        Some(BridgeEvent::ExportJobsLoaded { jobs }) => assert!(jobs.is_empty()),
        other => panic!("expected empty ExportJobsLoaded, got {other:?}"),
    }

    // Mismatched format returns structured BridgeEvent::ActionError { kind: ExportJob, .. }
    let bad_ev = bridge.send_blocking(
        BridgeCommand::StartExportJob {
            deliverable_id: "deliv-hero".to_string(),
            format: ExportFormat::Mp4,
            output_name: None,
        },
        Duration::from_secs(3),
    );
    assert!(
        matches!(
            bad_ev,
            Some(BridgeEvent::ActionError {
                kind: BridgeActionErrorKind::ExportJob,
                ref reason,
            }) if !reason.trim().is_empty()
        ),
        "mismatched format must return BridgeEvent::ActionError(ExportJob), got {bad_ev:?}"
    );

    // Start valid PNG export and observe completion streamed via WebSocket ExportJobUpdated
    let start_ev = bridge.send_blocking(
        BridgeCommand::StartExportJob {
            deliverable_id: "deliv-hero".to_string(),
            format: ExportFormat::Png,
            output_name: None,
        },
        Duration::from_secs(5),
    );
    let mut hero_job = match start_ev {
        Some(BridgeEvent::ExportJobUpdated { job }) => job,
        other => panic!("StartExportJob must return ExportJobUpdated, got {other:?}"),
    };
    let hero_job_id = hero_job.job_id.clone();

    let deadline = Instant::now() + Duration::from_secs(20);
    while !hero_job.progress.is_terminal() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for WS ExportJobUpdated Completed for `{hero_job_id}` (last state: {:?})",
            hero_job.progress
        );
        for ev in bridge.drain_events() {
            if let BridgeEvent::ExportJobUpdated { job } = ev
                && job.job_id == hero_job_id
            {
                hero_job = job;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    assert_eq!(hero_job.progress.state, ExportJobState::Completed);
    assert_eq!(hero_job.output_paths.len(), 1);
    let out_path = PathBuf::from(&hero_job.output_paths[0]);
    assert_eq!(
        display_export_path(&proj_dir, &out_path).as_deref(),
        Some("exports/deliv-hero.png")
    );
    let decoded = image::open(&out_path).expect("decode exported PNG via image crate");
    assert_eq!(decoded.dimensions(), (128, 96));

    // ListExportJobs now returns the completed job
    let listed1 = bridge.send_blocking(BridgeCommand::ListExportJobs, Duration::from_secs(3));
    match listed1 {
        Some(BridgeEvent::ExportJobsLoaded { jobs }) => {
            assert!(
                jobs.iter()
                    .any(|j| j.job_id == hero_job_id && j.progress.state == ExportJobState::Completed),
                "ListExportJobs must contain completed `{hero_job_id}`, got {jobs:?}"
            );
        }
        other => panic!("expected ExportJobsLoaded, got {other:?}"),
    }

    // Cancel an active long MP4 job via BridgeCommand::CancelExportJob
    let long_ev = bridge.send_blocking(
        BridgeCommand::StartExportJob {
            deliverable_id: "deliv-long".to_string(),
            format: ExportFormat::Mp4,
            output_name: Some("bridge-cancel.mp4".to_string()),
        },
        Duration::from_secs(5),
    );
    let mut long_job = match long_ev {
        Some(BridgeEvent::ExportJobUpdated { job }) => job,
        other => panic!("StartExportJob(deliv-long) must return ExportJobUpdated, got {other:?}"),
    };
    let long_job_id = long_job.job_id.clone();

    let cancel_ev = bridge.send_blocking(
        BridgeCommand::CancelExportJob {
            job_id: long_job_id.clone(),
        },
        Duration::from_secs(5),
    );
    if let Some(BridgeEvent::ExportJobUpdated { job }) = cancel_ev {
        long_job = job;
    } else {
        panic!("CancelExportJob must return ExportJobUpdated, got {cancel_ev:?}");
    }

    let cancel_deadline = Instant::now() + Duration::from_secs(15);
    while !long_job.progress.is_terminal() {
        assert!(
            Instant::now() < cancel_deadline,
            "timed out waiting for Cancelled state on `{long_job_id}` (last: {:?})",
            long_job.progress
        );
        for ev in bridge.drain_events() {
            if let BridgeEvent::ExportJobUpdated { job } = ev
                && job.job_id == long_job_id
            {
                long_job = job;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(long_job.progress.state, ExportJobState::Cancelled);
    assert!(
        !proj_dir
            .join(EXPORTS_DIR_NAME)
            .join("bridge-cancel.mp4")
            .exists(),
        "cancelled bridge export must not leave partial MP4 behind"
    );

    conn.shutdown().await.expect("shutdown zondad");
}

#[test]
fn headless_export_drawer_profiles_es_i18n_live_export_reveal_and_goldens() {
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

    let (project_dir, _) = create_mixed_export_project(&projects_dir.join("export-studio"));

    // --- Run 1 (en): Open Export drawer, verify static profiles, switch to timed deliverable & verify MP4-only, switch back & capture EN golden ---
    let profiles_script = tmp.path().join("export_drawer_profiles_en.json");
    fs::write(
        &profiles_script,
        r#"[
            {"t": 0.06, "type": "tap", "key": "btn-open-export-drawer", "hold": 0.02},
            {"t": 0.18, "type": "tap", "key": "export-deliverable-item-deliv-reel", "hold": 0.02},
            {"t": 0.30, "type": "tap", "key": "export-deliverable-item-deliv-hero", "hold": 0.02}
        ]"#,
    )
    .expect("write export_drawer_profiles_en script");

    let en_snap = tmp.path().join("u5e_export_drawer_en.png");
    let en_tree_base = tmp.path().join("u5e_export_drawer_en.json");
    let en_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            profiles_script.to_str().expect("script str"),
            "--snap",
            en_snap.to_str().expect("en snap str"),
            "--tree",
            en_tree_base.to_str().expect("en tree str"),
            "--tree-at",
            "0.14,0.26",
            "--fps",
            "120",
            "--at",
            "0.40",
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
            "--deliverable",
            "deliv-hero",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui export drawer en");
    let en_stderr = String::from_utf8_lossy(&en_out.stderr);
    assert!(
        en_out.status.success(),
        "zonda-ui export drawer en failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&en_out.stdout),
        en_stderr
    );

    let en_t0_static = read_tree(&tmp.path().join("u5e_export_drawer_en.0.json"));
    let en_t1_timed = read_tree(&tmp.path().join("u5e_export_drawer_en.1.json"));
    let en_t2_final = read_tree(&en_tree_base);

    for (label, tree) in [
        ("EN static profiles", &en_t0_static),
        ("EN timed profiles", &en_t1_timed),
        ("EN final drawer", &en_t2_final),
    ] {
        assert_eq!(
            tree["warnings"],
            Value::Array(vec![]),
            "tree `{label}` must have zero warnings, got: {}",
            tree["warnings"]
        );
    }

    // Verify core Export drawer keys and static deliverable profiles (PNG/JPG/WebP/PDF, NO MP4)
    for key in [
        "btn-open-export-drawer",
        "export-drawer-backdrop",
        "export-drawer-panel",
        "btn-close-export-drawer",
        "export-deliverables-section",
        "export-deliverable-item-deliv-hero",
        "export-deliverable-check-deliv-hero",
        "export-deliverable-item-deliv-reel",
        "export-deliverable-check-deliv-reel",
        "btn-export-select-all",
        "export-profile-section",
        "export-profile-png",
        "export-profile-jpg",
        "export-profile-webp",
        "export-profile-pdf",
        "btn-start-export",
        "export-jobs-section",
    ] {
        assert!(
            find_element(&en_t0_static, key).is_some(),
            "expected element key `{key}` in EN static Export drawer tree"
        );
    }
    assert!(
        find_element(&en_t0_static, "export-profile-mp4").is_none(),
        "static Deliverable must NOT display MP4 H.264/AAC profile"
    );

    // Verify timed deliverable (`deliv-reel`) shows ONLY MP4 H.264/AAC profile (NO PNG/JPG/WebP/PDF)
    assert!(
        find_element(&en_t1_timed, "export-profile-mp4").is_some(),
        "timed Deliverable must display `export-profile-mp4`"
    );
    for forbidden_static in [
        "export-profile-png",
        "export-profile-jpg",
        "export-profile-webp",
        "export-profile-pdf",
    ] {
        assert!(
            find_element(&en_t1_timed, forbidden_static).is_none(),
            "timed Deliverable must NOT display static profile `{forbidden_static}`"
        );
    }
    let en_img = image::open(&en_snap).expect("open en export drawer snap");

    // --- Run 2 (es): Open Export drawer in Spanish (--locale es) ---
    let open_es_script = tmp.path().join("export_drawer_es.json");
    fs::write(
        &open_es_script,
        r#"[
            {"t": 0.06, "type": "tap", "key": "btn-open-export-drawer", "hold": 0.02}
        ]"#,
    )
    .expect("write export_drawer_es script");

    let es_snap = tmp.path().join("u5e_export_drawer_es.png");
    let es_tree_path = tmp.path().join("u5e_export_drawer_es.json");
    let es_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            open_es_script.to_str().expect("es script str"),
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
            "--deliverable",
            "deliv-hero",
            "--locale",
            "es",
        ])
        .output()
        .expect("run zonda-ui export drawer es");
    let es_stderr = String::from_utf8_lossy(&es_out.stderr);
    assert!(
        es_out.status.success(),
        "zonda-ui export drawer es failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&es_out.stdout),
        es_stderr
    );

    let es_tree = read_tree(&es_tree_path);
    assert_eq!(
        es_tree["warnings"],
        Value::Array(vec![]),
        "Export drawer (es) tree must have zero warnings, got: {}",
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
        "export-open-button",
        "export-drawer-title",
        "export-deliverables-heading",
        "export-profile-heading",
        "export-start-button",
        "export-jobs-heading",
    ] {
        let expected_str = es_catalog.lookup(key);
        assert!(
            es_texts.iter().any(|t| t == &expected_str),
            "Spanish Export drawer tree must contain localized `{key}` (`{expected_str}`), got: {es_texts:?}"
        );
    }
    let es_img = image::open(&es_snap).expect("open es export drawer snap");

    // --- Run 3 (en): Trigger static PNG export, observe tracked job completion + output path + reveal status ---
    let export_script = tmp.path().join("export_drawer_trigger_en.json");
    fs::write(
        &export_script,
        r#"[
            {"t": 0.06, "type": "tap", "key": "btn-open-export-drawer", "hold": 0.02},
            {"t": 0.14, "type": "tap", "key": "export-profile-png", "hold": 0.02},
            {"t": 0.22, "type": "tap", "key": "btn-start-export", "hold": 0.02},
            {"t": 0.90, "type": "move", "key": "btn-reveal-export-output-0", "wait_s": 20},
            {"t": 1.10, "type": "tap", "key": "btn-reveal-export-output-0", "hold": 0.02}
        ]"#,
    )
    .expect("write export_drawer_trigger_en script");

    let completed_snap = tmp.path().join("u5e_export_drawer_completed_en.png");
    let completed_tree_base = tmp.path().join("u5e_export_drawer_completed.json");
    let export_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args(settle_flag())
        .args([
            "--script",
            export_script.to_str().expect("export script str"),
            "--snap",
            completed_snap.to_str().expect("completed snap str"),
            "--tree",
            completed_tree_base.to_str().expect("completed tree str"),
            "--tree-at",
            "0.34,0.95",
            "--fps",
            "120",
            "--at",
            "1.30",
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
            "--deliverable",
            "deliv-hero",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui export drawer trigger");
    let export_stderr = String::from_utf8_lossy(&export_out.stderr);
    assert!(
        export_out.status.success(),
        "zonda-ui export drawer trigger failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&export_out.stdout),
        export_stderr
    );

    let t0_started = read_tree(&tmp.path().join("u5e_export_drawer_completed.0.json"));
    let t1_completed = read_tree(&tmp.path().join("u5e_export_drawer_completed.1.json"));
    let t2_revealed = read_tree(&completed_tree_base);

    for (label, tree) in [
        ("after Start Export", &t0_started),
        ("after Export Completed", &t1_completed),
        ("after Reveal Path", &t2_revealed),
    ] {
        assert_eq!(
            tree["warnings"],
            Value::Array(vec![]),
            "tree `{label}` must have zero warnings, got: {}",
            tree["warnings"]
        );
    }

    assert!(
        find_element(&t0_started, "export-job-card-0").is_some(),
        "tracked export job card must appear in `export-jobs-section` after clicking Start Export"
    );

    for expected_key in [
        "export-jobs-section",
        "export-job-card-0",
        "export-job-state-0",
        "export-job-progress-0",
        "export-job-output-path-0",
        "btn-reveal-export-output-0",
        "export-reveal-status",
    ] {
        assert!(
            find_element(&t2_revealed, expected_key).is_some(),
            "expected element key `{expected_key}` in completed+revealed Export drawer tree"
        );
    }

    let en_catalog = I18nCatalog::bundled().expect("en catalog");
    let completed_badge = en_catalog.lookup(export_job_state_key(ExportJobState::Completed));
    let mut final_texts = Vec::new();
    collect_tree_strings(&t2_revealed, &mut final_texts);
    assert!(
        final_texts.iter().any(|t| t == &completed_badge),
        "completed job row must display localized Completed badge (`{completed_badge}`), got: {final_texts:?}"
    );
    assert!(
        final_texts.iter().any(|t| t.contains("exports/deliv-hero.png")),
        "completed job row & reveal status must display deterministic path `exports/deliv-hero.png`, got: {final_texts:?}"
    );
    // Ensure ephemeral tempdir prefix never leaks into rendered Export drawer UI text
    let tmp_prefix = tmp.path().to_string_lossy().to_string();
    assert!(
        !final_texts.iter().any(|t| t.contains(&tmp_prefix)),
        "ephemeral TempDir path `{tmp_prefix}` must never leak into rendered Export drawer text"
    );

    // Verify actual exported PNG file exists on disk under `<project>/exports/deliv-hero.png` and decodes cleanly
    let exported_png = project_dir.join(EXPORTS_DIR_NAME).join("deliv-hero.png");
    assert!(
        exported_png.is_file(),
        "expected exported PNG file at {}",
        exported_png.display()
    );
    let exported_img = image::open(&exported_png).expect("decode exported PNG on disk");
    assert_eq!(exported_img.dimensions(), (128, 96));

    let completed_img = image::open(&completed_snap).expect("open completed export drawer snap");

    // --- Verify (or update when ZONDA_UPDATE_GOLDENS=1) all three U5e snapshot goldens ---
    let golden_checks = [
        ("u5e_export_drawer_en_golden.png", &en_snap, &en_img),
        ("u5e_export_drawer_es_golden.png", &es_snap, &es_img),
        (
            "u5e_export_drawer_completed_en_golden.png",
            &completed_snap,
            &completed_img,
        ),
    ];
    for (golden_name, actual_path, actual_img) in golden_checks {
        let golden_path = root.join("tests").join("snapshots").join(golden_name);
        if should_update_goldens() {
            fs::copy(actual_path, &golden_path).expect("write U5e snapshot golden");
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
            ("EN Export Drawer", &en_stderr),
            ("ES Export Drawer", &es_stderr),
            ("Export Trigger & Completion", &export_stderr),
        ] {
            let (over, total) = parse_over_budget_frames(stderr)
                .unwrap_or_else(|| panic!("expected Rune frame-budget summary in {label} stderr"));
            assert!(total > 0);
            assert_eq!(over, 0, "{label} had frames > 8.33 ms:\n{stderr}");
        }
    }

    shutdown_test_daemon(&runtime_dir);
}
