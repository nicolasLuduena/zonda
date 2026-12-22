//! Frozen acceptance tests for Issue #139 (`zonda-ui` Voiceover & TTS capability:
//! Command Palette `audio_synth.generate` / `PaletteAction::GenerateVoiceover`, Fluent BCP-47
//! `en`/`es` localization, Copy Doc editor `COPY_DOC_GENERATE_VOICEOVER_BTN_KEY` conditional
//! rendering when an `AudioSynth` Media Tool is discovered, pure `build_copy_doc_audio_synth_request`
//! helper, `DaemonConnection::audio_synth` & `DaemonBridge` roundtrip, and headless `--tree`
//! verification preserving existing no-TTS goldens pixel-identically).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable, ExportFormat, Page, Project,
    Timeline, init_project_in_dir, save_project_dir, write_copy_doc_atomic,
};
use zonda_proto::AudioSynthRequest;
use zonda_time::{FrameRate, Ticks};
use zonda_ui::copy_doc_editor::{
    COPY_DOC_EDITOR_PANEL_KEY, COPY_DOC_GENERATE_VOICEOVER_BTN_KEY, CopyDocEditorState,
    SocialCopyCatalog, build_copy_doc_audio_synth_request,
};
use zonda_ui::daemon::{
    AudioSynthResponse, BridgeActionErrorKind, BridgeCommand, BridgeEvent, CommandDescriptor,
    CommandRegistryResponse, DaemonBridge, DaemonConnection, DaemonPaths, ReadOnlyMirror,
};
use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::palette::{
    PALETTE_CMD_GENERATE_VOICEOVER_ID, PaletteAction, PaletteState, build_palette_items,
    filter_palette_items,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

fn ensure_workspace_bin(package: &str, bin_name: &str) -> PathBuf {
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

    let mut cmd = Command::new("cargo");
    cmd.args(["build", "-p", package, "--bin", bin_name])
        .current_dir(repo_root());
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

fn ensure_zondad_bin() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| ensure_workspace_bin("zondad", "zondad"))
        .clone()
}

fn ensure_mock_media_tool_bin() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| ensure_workspace_bin("zonda-plugin", "zonda-mock-media-tool"))
        .clone()
}

fn ensure_zonda_ui_bin() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| ensure_workspace_bin("zonda-ui", "zonda-ui"))
        .clone()
}

struct DaemonShutdownGuard {
    runtime_dir: PathBuf,
}

impl Drop for DaemonShutdownGuard {
    fn drop(&mut self) {
        let dir = self.runtime_dir.clone();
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
}

fn sample_registry(active_project: Option<&str>) -> CommandRegistryResponse {
    CommandRegistryResponse {
        schema_version: 1,
        active_project: active_project.map(str::to_string),
        commands: vec![CommandDescriptor {
            id: "edit.undo".to_string(),
            title_key: "cmd-edit-undo-title".to_string(),
            category_key: "cmd-category-edit".to_string(),
            keywords: vec!["undo".to_string()],
            shortcut: Some("Mod+Z".to_string()),
            enabled: active_project.is_some(),
            requires_project: true,
            args: vec![],
        }],
        projects: vec![],
    }
}

fn seed_ui_tts_project(project_dir: &Path, title: &str) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, title, "2026-12-21T00:00:00Z").expect("init ui project");

    project.compositions.insert(
        "comp-timed".to_string(),
        Composition {
            id: "comp-timed".to_string(),
            name: "Timed Cut".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 1080,
                    height: 1920,
                    background: ColorRgba::from_u8(12, 16, 24, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: Ticks::from_seconds(10).expect("10s"),
                    tracks: Vec::new(),
                },
            },
        },
    );
    project.compositions.insert(
        "comp-static".to_string(),
        Composition {
            id: "comp-static".to_string(),
            name: "Static Post".to_string(),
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

    write_copy_doc_atomic(
        &canonical_dir,
        "docs/script.md",
        "# Voiceover\n\nWelcome to Zonda Studio.\n",
    )
    .expect("write script.md");
    write_copy_doc_atomic(
        &canonical_dir,
        "docs/caption.md",
        "Static post caption copy.\n",
    )
    .expect("write caption.md");

    project.deliverables.insert(
        "deliv-timed".to_string(),
        Deliverable {
            id: "deliv-timed".to_string(),
            name: "Reel Cut".to_string(),
            composition_id: "comp-timed".to_string(),
            format: ExportFormat::Mp4,
            width: 1080,
            height: 1920,
            copy_docs: vec![CopyDoc {
                id: "copy-script".to_string(),
                title: "Voiceover Script".to_string(),
                path: "docs/script.md".to_string(),
                language: Some("es-419".to_string()),
            }],
        },
    );
    project.deliverables.insert(
        "deliv-static".to_string(),
        Deliverable {
            id: "deliv-static".to_string(),
            name: "Poster".to_string(),
            composition_id: "comp-static".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1350,
            copy_docs: vec![CopyDoc {
                id: "copy-caption".to_string(),
                title: "Caption".to_string(),
                path: "docs/caption.md".to_string(),
                language: None,
            }],
        },
    );

    let _ = save_project_dir(&canonical_dir, &project).expect("save ui project");
    (canonical_dir, project)
}

fn write_project_mock_tts_plugin(project_dir: &Path, mock_bin: &Path) {
    let manifest_path = project_dir
        .join("plugins")
        .join("mock-tts")
        .join("tool.json");
    fs::create_dir_all(manifest_path.parent().expect("parent")).expect("mkdir plugin");
    let manifest = json!({
        "schema_version": 1,
        "id": "ui.mock.tts",
        "name": "UI Mock TTS",
        "version": "1.0.0",
        "description": "Offline mock TTS for UI tests",
        "kind": "audio_synth",
        "output_format": "binary_artifact",
        "backend": {
            "type": "subprocess",
            "binary": mock_bin.to_string_lossy(),
            "args_template": [
                "--text-file", "{text_file_path}",
                "--language", "{language}",
                "--generate-wav-ms", "400",
                "--out", "{output_path}"
            ],
            "env": {},
            "timeout_ms": 10000,
            "max_output_bytes": 2097152,
            "output_extension": "wav"
        }
    });
    fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest).expect("serialize mock tts tool.json"),
    )
    .expect("write tool.json");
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

#[test]
fn palette_and_fluent_i18n_expose_localized_generate_voiceover_preserving_empty_workspace() {
    assert_eq!(PALETTE_CMD_GENERATE_VOICEOVER_ID, "audio_synth.generate");
    assert_eq!(
        COPY_DOC_GENERATE_VOICEOVER_BTN_KEY,
        "copy-doc-generate-voiceover-btn"
    );

    let mut catalog = I18nCatalog::bundled().expect("bundled en/es catalog");

    // 1. Fluent keys in both `en` and `es` without raw keys or bidi isolate leakage.
    let en_btn = catalog
        .lookup_exact_locale("en", "copy-doc-generate-voiceover-btn")
        .expect("en copy-doc-generate-voiceover-btn");
    let es_btn = catalog
        .lookup_exact_locale("es", "copy-doc-generate-voiceover-btn")
        .expect("es copy-doc-generate-voiceover-btn");
    assert_eq!(en_btn, "Generate Voiceover");
    assert_eq!(es_btn, "Generar locución");

    for key in [
        "cmd-audio-synth-generate-title",
        "copy-doc-generate-voiceover-btn",
        "copy-doc-generate-voiceover-tooltip",
    ] {
        let en = catalog
            .lookup_exact_locale("en", key)
            .unwrap_or_else(|| panic!("en missing Fluent key `{key}`"));
        let es = catalog
            .lookup_exact_locale("es", key)
            .unwrap_or_else(|| panic!("es missing Fluent key `{key}`"));
        assert!(!en.trim().is_empty() && en != key);
        assert!(!es.trim().is_empty() && es != key);
        assert!(!en.contains('\u{2068}') && !en.contains('\u{2069}'));
        assert!(!es.contains('\u{2068}') && !es.contains('\u{2069}'));
        assert_ne!(en, es, "Fluent key `{key}` must differ between en and es");
    }

    let mut done_args = FluentArgs::new();
    done_args.set("path", "assets/vo.wav");
    let en_done = catalog.lookup_for("en", "audio-synth-completed-notice", Some(&done_args));
    let es_done = catalog.lookup_for("es", "audio-synth-completed-notice", Some(&done_args));
    assert!(en_done.contains("assets/vo.wav") && es_done.contains("assets/vo.wav"));
    assert_ne!(en_done, es_done);

    let mut err_args = FluentArgs::new();
    err_args.set("reason", "no tool");
    let en_err = catalog.lookup_for("en", "audio-synth-failed-notice", Some(&err_args));
    let es_err = catalog.lookup_for("es", "audio-synth-failed-notice", Some(&err_args));
    assert!(en_err.contains("no tool") && es_err.contains("no tool"));
    assert_ne!(en_err, es_err);

    // 2. Empty connected workspace (registry present, no active project): OMITTED so empty-workspace
    //    Command Palette goldens stay pixel-identical!
    let empty_reg = sample_registry(None);
    let empty_items = build_palette_items(&catalog, Some(&empty_reg), &[], None);
    assert!(
        !empty_items
            .iter()
            .any(|i| i.id == PALETTE_CMD_GENERATE_VOICEOVER_ID
                || i.action == PaletteAction::GenerateVoiceover),
        "empty connected workspace must omit audio_synth.generate to preserve empty-workspace palette golden"
    );

    // 3. Offline workspace (registry: None): INCLUDED and disabled cleanly.
    let offline_items = build_palette_items(&catalog, None, &[], None);
    let offline_vo = offline_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_GENERATE_VOICEOVER_ID)
        .expect("offline palette must include audio_synth.generate");
    assert_eq!(offline_vo.action, PaletteAction::GenerateVoiceover);
    assert!(!offline_vo.enabled);

    // 4. Connected with open project: INCLUDED, enabled, localized in EN & ES, fuzzy searchable, confirmable.
    let active_reg = sample_registry(Some("/tmp/projects/voiceover"));
    let en_items = build_palette_items(
        &catalog,
        Some(&active_reg),
        &[],
        Some(Path::new("/tmp/projects/voiceover")),
    );
    let en_vo = en_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_GENERATE_VOICEOVER_ID)
        .expect("active project palette must include audio_synth.generate");
    assert_eq!(en_vo.action, PaletteAction::GenerateVoiceover);
    assert!(en_vo.enabled);
    let en_vo_title = en_vo.title.clone();

    let en_hits = filter_palette_items(&en_items, "voiceover");
    assert!(
        en_hits
            .iter()
            .any(|m| m.item.action == PaletteAction::GenerateVoiceover),
        "EN fuzzy search `voiceover` must match GenerateVoiceover"
    );
    let tts_hits = filter_palette_items(&en_items, "tts");
    assert!(
        tts_hits
            .iter()
            .any(|m| m.item.action == PaletteAction::GenerateVoiceover),
        "fuzzy search `tts` must match GenerateVoiceover"
    );

    let mut state = PaletteState::new();
    state.open(en_items);
    state.set_query("voiceover");
    assert_eq!(
        state.confirm_selected(),
        Some(PaletteAction::GenerateVoiceover)
    );

    catalog.set_locale("es").expect("switch to es");
    let es_items = build_palette_items(
        &catalog,
        Some(&active_reg),
        &[],
        Some(Path::new("/tmp/projects/voiceover")),
    );
    let es_vo = es_items
        .iter()
        .find(|i| i.id == PALETTE_CMD_GENERATE_VOICEOVER_ID)
        .expect("ES palette must include audio_synth.generate");
    assert_ne!(en_vo_title, es_vo.title);
    let es_hits = filter_palette_items(&es_items, "locución");
    assert!(
        es_hits
            .iter()
            .any(|m| m.item.action == PaletteAction::GenerateVoiceover),
        "ES fuzzy search `locución` must match GenerateVoiceover"
    );
}

#[test]
fn copy_doc_audio_synth_catalog_discovery_and_request_builder_enforce_all_invariants() {
    // 1. SocialCopyCatalog parses media_tools to detect AudioSynth availability safely.
    let no_tts_json = json!({
        "plugins": [],
        "copy_guides": [],
        "copy_templates": [],
        "media_tools": [
            {
                "tool": { "id": "zonda.tool.whisper", "kind": "transcribe" },
                "plugin_id": "zonda.builtin.whisper",
                "source": "built_in"
            }
        ],
        "warnings": []
    });
    let no_tts_cat = SocialCopyCatalog::from_plugins_json(&no_tts_json).expect("parse no-tts");
    assert!(!no_tts_cat.has_audio_synth_tool());
    assert!(no_tts_cat.audio_synth_tool_ids().is_empty());

    let with_tts_json = json!({
        "plugins": [],
        "copy_guides": [],
        "copy_templates": [],
        "media_tools": [
            {
                "tool": { "id": "zonda.tool.whisper", "kind": "transcribe" },
                "plugin_id": "zonda.builtin.whisper",
                "source": "built_in"
            },
            {
                "tool": { "id": "user.tts.piper", "kind": "audio_synth" },
                "plugin_id": "user.tts",
                "source": "project_local"
            },
            {
                "tool": { "id": "../evil-tts", "kind": "audio_synth" },
                "plugin_id": "evil.pack",
                "source": "project_local"
            }
        ],
        "warnings": []
    });
    let with_tts_cat =
        SocialCopyCatalog::from_plugins_json(&with_tts_json).expect("parse with-tts");
    assert!(with_tts_cat.has_audio_synth_tool());
    assert_eq!(with_tts_cat.audio_synth_tool_ids(), &["user.tts.piper"]);

    // 2. Pure helper `build_copy_doc_audio_synth_request` across timed, static, dirty, and error cases.
    let tmp = TempDir::new().expect("tempdir");
    let (canonical_dir, project) = seed_ui_tts_project(&tmp.path().join("builder-proj"), "Builder");
    let mut docs_map = BTreeMap::new();
    docs_map.insert(
        "docs/script.md".to_string(),
        "# Voiceover\n\nWelcome to Zonda Studio.\n".to_string(),
    );
    docs_map.insert(
        "docs/caption.md".to_string(),
        "Static post caption copy.\n".to_string(),
    );
    let mirror = ReadOnlyMirror::from_parts_with_copy_docs(
        canonical_dir,
        1,
        project.clone(),
        docs_map,
    );

    let mut editor = CopyDocEditorState::new();
    // No active doc -> Err.
    assert!(
        build_copy_doc_audio_synth_request(&project, &editor, "en", None, None, None).is_err()
    );

    // Clean saved Copy Doc on TIMED Deliverable uses `copy_doc_path`, honors CopyDoc.language ("es-419"),
    // and populates timed placement fields.
    let _ = editor.sync_with_mirror(&mirror, Some("deliv-timed"), false);
    let timed_req = build_copy_doc_audio_synth_request(
        &project,
        &editor,
        "en",
        Some("user.tts.piper"),
        Some("narrator-es"),
        Some(1.1),
    )
    .expect("build timed Copy Doc request");
    timed_req.validate().expect("built request validates");
    assert_eq!(timed_req.text, None);
    assert_eq!(timed_req.copy_doc_path.as_deref(), Some("docs/script.md"));
    assert_eq!(timed_req.language, "es-419");
    assert_eq!(timed_req.tool_id.as_deref(), Some("user.tts.piper"));
    assert_eq!(timed_req.voice_id.as_deref(), Some("narrator-es"));
    assert_eq!(timed_req.speed, Some(1.1));
    assert_eq!(timed_req.deliverable_id.as_deref(), Some("deliv-timed"));
    assert_eq!(timed_req.timeline_start_ticks, Some(Ticks::ZERO));

    // Dirty unsaved Copy Doc draft switches cleanly to inline `text` (never silently reads stale disk).
    editor.set_draft_content("Unsaved revised voiceover draft.".to_string());
    let dirty_req = build_copy_doc_audio_synth_request(&project, &editor, "en", None, None, None)
        .expect("build dirty Copy Doc request");
    dirty_req.validate().expect("dirty request validates");
    assert_eq!(
        dirty_req.text.as_deref(),
        Some("Unsaved revised voiceover draft.")
    );
    assert_eq!(dirty_req.copy_doc_path, None);
    assert_eq!(dirty_req.deliverable_id.as_deref(), Some("deliv-timed"));

    // Clean saved Copy Doc on STATIC Deliverable uses fallback generic BCP-47 ("fr-CA") and omits placement.
    let _ = editor.revert_draft();
    let _ = editor.sync_with_mirror(&mirror, Some("deliv-static"), false);
    let static_req = build_copy_doc_audio_synth_request(&project, &editor, "fr-CA", None, None, None)
        .expect("build static Copy Doc request");
    static_req.validate().expect("static request validates");
    assert_eq!(static_req.text, None);
    assert_eq!(static_req.copy_doc_path.as_deref(), Some("docs/caption.md"));
    assert_eq!(static_req.language, "fr-CA");
    assert_eq!(static_req.deliverable_id, None);
    assert_eq!(static_req.track_id, None);
    assert_eq!(static_req.timeline_start_ticks, None);

    // Invalid fallback BCP-47, out-of-range speed, and traversal voice_id rejected cleanly.
    assert!(
        build_copy_doc_audio_synth_request(&project, &editor, "bad_lang!", None, None, None)
            .is_err()
    );
    assert!(
        build_copy_doc_audio_synth_request(&project, &editor, "en", None, None, Some(0.1)).is_err()
    );
    assert!(
        build_copy_doc_audio_synth_request(&project, &editor, "en", None, None, Some(f32::NAN))
            .is_err()
    );
    assert!(
        build_copy_doc_audio_synth_request(&project, &editor, "en", None, Some("../bad"), None)
            .is_err()
    );
}

#[tokio::test]
async fn daemon_connection_bridge_and_headless_tree_wire_audio_synth_without_breaking_no_tts_panel() {
    let zondad_bin = ensure_zondad_bin();
    let mock_tts_bin = ensure_mock_media_tool_bin();
    let ui_bin = ensure_zonda_ui_bin();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");
    let _guard = DaemonShutdownGuard {
        runtime_dir: runtime_dir.clone(),
    };

    let (no_tts_proj, _) =
        seed_ui_tts_project(&projects_dir.join("no-tts-proj"), "No TTS Project");
    let (with_tts_proj, _) =
        seed_ui_tts_project(&projects_dir.join("with-tts-proj"), "With TTS Project");
    write_project_mock_tts_plugin(&with_tts_proj, &mock_tts_bin);

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin.clone()),
    };

    // 1. DaemonConnection::audio_synth client-side traversal check + live roundtrip.
    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn zondad");
    let valid_req = AudioSynthRequest {
        text: None,
        copy_doc_path: Some("docs/script.md".to_string()),
        language: "es-419".to_string(),
        tool_id: Some("ui.mock.tts".to_string()),
        voice_id: None,
        speed: None,
        deliverable_id: Some("deliv-timed".to_string()),
        track_id: Some("track-ui-conn".to_string()),
        timeline_start_ticks: Some(Ticks::ZERO),
    };
    assert!(
        conn.audio_synth(Path::new("../escape"), &valid_req, Some(&config_dir))
            .await
            .is_err(),
        "DaemonConnection::audio_synth must reject traversal project path client-side"
    );

    let conn_resp: AudioSynthResponse = conn
        .audio_synth(&with_tts_proj, &valid_req, Some(&config_dir))
        .await
        .expect("DaemonConnection::audio_synth must succeed with mock TTS plugin");
    assert_eq!(
        conn_resp.result.duration_ticks,
        Ticks::from_millis(400).expect("400ms")
    );
    assert_eq!(
        conn_resp.result.track_id.as_deref(),
        Some("track-ui-conn")
    );

    // 2. DaemonBridge::AudioSynth roundtrip syncs mirror and maps errors to ActionError(MediaJob).
    let (bridge, initial) =
        DaemonBridge::start(paths, Some(with_tts_proj.clone()), Duration::from_secs(5));
    assert!(
        matches!(initial, Some(BridgeEvent::Connected { ws_live: true, .. })),
        "expected Connected bridge, got {initial:?}"
    );

    let bridge_req = AudioSynthRequest {
        text: Some("Bridge generated voiceover".to_string()),
        copy_doc_path: None,
        language: "en".to_string(),
        tool_id: Some("ui.mock.tts".to_string()),
        voice_id: None,
        speed: None,
        deliverable_id: Some("deliv-timed".to_string()),
        track_id: Some("track-ui-bridge".to_string()),
        timeline_start_ticks: Some(Ticks::from_millis(500).expect("500ms")),
    };
    let ev = bridge.send_blocking(
        BridgeCommand::AudioSynth {
            project_dir: with_tts_proj.clone(),
            request: bridge_req,
        },
        Duration::from_secs(10),
    );
    match ev {
        Some(BridgeEvent::AudioSynthCompleted { mirror, result, .. }) => {
            assert_eq!(result.duration_ticks, Ticks::from_millis(400).expect("400ms"));
            assert!(mirror.project().media.contains_key(&result.asset_id));
            assert!(
                mirror
                    .project()
                    .audio_tracks("comp-timed")
                    .iter()
                    .any(|t| t.id == "track-ui-bridge")
            );
        }
        other => panic!("expected BridgeEvent::AudioSynthCompleted, got {other:?}"),
    }

    let bad_ev = bridge.send_blocking(
        BridgeCommand::AudioSynth {
            project_dir: with_tts_proj.clone(),
            request: AudioSynthRequest {
                text: Some("Missing tool".to_string()),
                copy_doc_path: None,
                language: "en".to_string(),
                tool_id: Some("nonexistent.tts.tool".to_string()),
                voice_id: None,
                speed: None,
                deliverable_id: None,
                track_id: None,
                timeline_start_ticks: None,
            },
        },
        Duration::from_secs(5),
    );
    assert!(
        matches!(
            bad_ev,
            Some(BridgeEvent::ActionError {
                kind: BridgeActionErrorKind::MediaJob,
                ..
            })
        ),
        "missing AudioSynth tool via DaemonBridge must emit ActionError(MediaJob), got {bad_ev:?}"
    );

    // 3. Headless `zonda-ui --tree`:
    //    - Project WITHOUT AudioSynth tool omits `COPY_DOC_GENERATE_VOICEOVER_BTN_KEY`.
    //    - Project WITH AudioSynth tool renders `COPY_DOC_GENERATE_VOICEOVER_BTN_KEY` localized in EN & ES.
    let open_copy_script = tmp.path().join("open_copy_tab.json");
    fs::write(
        &open_copy_script,
        r#"[{"t": 0.05, "type": "tap", "key": "chat-tab-copy", "hold": 0.02}]"#,
    )
    .expect("write script");

    let run_tree = |proj: &Path, locale: &str, name: &str| -> Value {
        let tree_path = tmp.path().join(format!("{name}.json"));
        let out = Command::new(&ui_bin)
            .env("ZONDA_DAEMON_BIN", &zondad_bin)
            .args([
                "--script",
                open_copy_script.to_str().expect("script"),
                "--tree",
                tree_path.to_str().expect("tree"),
                "--fps",
                "120",
                "--at",
                "0.30",
                "--",
                "--runtime-dir",
                runtime_dir.to_str().expect("rt"),
                "--config-dir",
                config_dir.to_str().expect("cfg"),
                "--projects-dir",
                projects_dir.to_str().expect("proj"),
                "--project",
                proj.to_str().expect("project"),
                "--locale",
                locale,
            ])
            .output()
            .expect("run headless zonda-ui --tree");
        assert!(
            out.status.success(),
            "headless zonda-ui --tree ({name}) failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let raw = fs::read_to_string(&tree_path).expect("read tree");
        let parsed: Value = serde_json::from_str(&raw).expect("parse tree");
        assert_eq!(
            parsed["warnings"],
            Value::Array(vec![]),
            "headless tree `{name}` must have zero layout warnings: {}",
            parsed["warnings"]
        );
        parsed
    };

    let no_tts_tree = run_tree(&no_tts_proj, "en", "no_tts_en");
    assert!(
        find_element(&no_tts_tree, COPY_DOC_EDITOR_PANEL_KEY).is_some(),
        "Copy Doc panel must be open"
    );
    assert!(
        find_element(&no_tts_tree, COPY_DOC_GENERATE_VOICEOVER_BTN_KEY).is_none(),
        "no-TTS project must omit COPY_DOC_GENERATE_VOICEOVER_BTN_KEY so existing Copy Doc goldens stay pixel-identical"
    );

    let with_tts_en_tree = run_tree(&with_tts_proj, "en", "with_tts_en");
    let en_btn_el = find_element(&with_tts_en_tree, COPY_DOC_GENERATE_VOICEOVER_BTN_KEY)
        .expect("project with AudioSynth plugin must render COPY_DOC_GENERATE_VOICEOVER_BTN_KEY");
    let mut en_texts = Vec::new();
    collect_tree_strings(en_btn_el, &mut en_texts);
    assert!(
        en_texts.iter().any(|t| t == "Generate Voiceover"),
        "EN Generate Voiceover button must display Fluent copy, got: {en_texts:?}"
    );

    let with_tts_es_tree = run_tree(&with_tts_proj, "es", "with_tts_es");
    let es_btn_el = find_element(&with_tts_es_tree, COPY_DOC_GENERATE_VOICEOVER_BTN_KEY)
        .expect("ES project with AudioSynth plugin must render COPY_DOC_GENERATE_VOICEOVER_BTN_KEY");
    let mut es_texts = Vec::new();
    collect_tree_strings(es_btn_el, &mut es_texts);
    assert!(
        es_texts.iter().any(|t| t == "Generar locución"),
        "ES Generate Voiceover button must display Fluent copy, got: {es_texts:?}"
    );
}
