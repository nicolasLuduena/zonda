use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{
    CAPTION_STYLE_EXT_NAMESPACE, CaptionAnimationMode, CaptionPillScope, Clip, ColorRgba,
    Composition, CompositionKind, Timeline, Track, TrackKind, TranscriptDocument, TranscriptWord,
    Transform2D, init_project_in_dir, save_project_dir, save_transcript_asset,
};
use zonda_plugin::{
    ApplyCaptionStyleOptions, BUILTIN_CAPTION_STYLES_PLUGIN_ID, CAPTION_STYLE_KARAOKE_ID,
    CAPTION_STYLE_MANIFEST_FILE_NAME, CAPTION_STYLE_POP_ID, CAPTION_STYLE_WORD_HIGHLIGHT_ID,
    CaptionStylePackManifest, PLUGINS_DIR_NAME, PluginError, PluginParseLimits, PluginRegistry,
    PluginSource, PluginWarningCode, read_applied_caption_styles,
};
use zonda_proto::Command;
use zonda_time::{FrameRate, Rational, Ticks};

fn ms(millis: i64) -> Ticks {
    Ticks::from_millis(millis).expect("valid ms ticks")
}

fn seed_caption_project(dir: &Path) -> (std::path::PathBuf, zonda_doc::Project) {
    let (canonical, mut project) =
        init_project_in_dir(dir, "Caption Pack Project", "2026-12-15T12:00:00Z")
            .expect("init project");

    let doc = TranscriptDocument {
        schema_version: 1,
        id: "tx-en".to_string(),
        source_media_id: None,
        language: "en".to_string(),
        words: vec![
            TranscriptWord {
                index: 0,
                text: "Hello".to_string(),
                start: ms(0),
                end: ms(400),
                confidence_bps: Some(9_900),
            },
            TranscriptWord {
                index: 1,
                text: "Zonda!".to_string(),
                start: ms(400),
                end: ms(900),
                confidence_bps: Some(9_900),
            },
        ],
    };
    let asset = save_transcript_asset(&canonical, &doc, None).expect("save transcript");
    project.transcripts.insert(asset.id.clone(), asset.clone());

    let clips: Vec<Clip> = doc
        .words
        .iter()
        .map(|w| Clip {
            id: format!("cap-{}", w.index),
            name: w.text.clone(),
            media_id: asset.id.clone(),
            timeline_in: w.start,
            duration: w.end.checked_sub(w.start).expect("dur"),
            source_in: w.start,
            playback_rate: Rational::ONE,
            opacity: 1.0,
            transform: Transform2D {
                x: 540.0,
                y: 1600.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
        })
        .collect();

    project.compositions.insert(
        "comp-reel".to_string(),
        Composition {
            id: "comp-reel".to_string(),
            name: "Reel".to_string(),
            body: CompositionKind::Timed {
                timeline: Timeline {
                    width: 1080,
                    height: 1920,
                    background: ColorRgba::from_u8(12, 16, 24, 255),
                    frame_rate: FrameRate::FPS_30,
                    duration: ms(2_000),
                    tracks: vec![Track {
                        id: "track-captions".to_string(),
                        name: "Captions".to_string(),
                        kind: TrackKind::Caption,
                        visible: true,
                        clips,
                    }],
                },
            },
        },
    );

    save_project_dir(&canonical, &project).expect("save project");
    (canonical, project)
}

fn override_manifest_json(plugin_id: &str, preset_id: &str, name: &str, active_hex: &str) -> String {
    serde_json::json!({
        "schema_version": 1,
        "id": plugin_id,
        "name": "Custom Caption Styles",
        "version": "1.0.0",
        "description": "User override caption style pack",
        "caption_styles": [
            {
                "id": preset_id,
                "name": name,
                "style": {
                    "mode": "karaoke",
                    "font_family": "Liberation Sans",
                    "font_size": 36.0,
                    "font_weight": 700,
                    "active_font_weight": 700,
                    "alignment": "center",
                    "max_words_per_line": 4,
                    "base_color": "#FFFFFF",
                    "active_color": active_hex,
                    "spoken_color": active_hex,
                    "scale_curve": {
                        "base_scale": 1.0,
                        "peak_scale": 1.15,
                        "settle_scale": 1.05,
                        "peak_at": 0.3,
                        "easing": "ease_out_cubic"
                    },
                    "background_pill": {
                        "scope": "phrase",
                        "color": "#0F172AD8",
                        "padding_x": 12.0,
                        "padding_y": 6.0,
                        "corner_radius": 8.0
                    },
                    "outline": {
                        "color": "#000000",
                        "width_px": 2.0
                    },
                    "shadow": {
                        "color": "#000000B0",
                        "offset_x": 0.0,
                        "offset_y": 2.0,
                        "blur_px": 2.0
                    }
                }
            }
        ]
    })
    .to_string()
}

#[test]
fn builtin_pack_loads_karaoke_word_highlight_and_pop_and_emits_proto_commands() {
    let tmp = TempDir::new().expect("tempdir");
    let (_, project) = seed_caption_project(&tmp.path().join("proj"));

    let registry = PluginRegistry::discover(None, None).expect("discover builtins");
    assert!(registry.warnings().is_empty());

    let karaoke = registry
        .caption_style(CAPTION_STYLE_KARAOKE_ID)
        .expect("builtin karaoke");
    assert_eq!(karaoke.plugin_id, BUILTIN_CAPTION_STYLES_PLUGIN_ID);
    assert_eq!(karaoke.source, PluginSource::BuiltIn);
    assert_eq!(karaoke.preset.style.mode, CaptionAnimationMode::Karaoke);
    assert_eq!(
        karaoke.preset.style.background_pill.map(|p| p.scope),
        Some(CaptionPillScope::Phrase)
    );

    let highlight = registry
        .caption_style(CAPTION_STYLE_WORD_HIGHLIGHT_ID)
        .expect("builtin word-highlight");
    assert_eq!(highlight.source, PluginSource::BuiltIn);
    assert_eq!(
        highlight.preset.style.mode,
        CaptionAnimationMode::WordHighlight
    );
    assert_eq!(
        highlight.preset.style.background_pill.map(|p| p.scope),
        Some(CaptionPillScope::ActiveWord)
    );

    let pop = registry
        .caption_style(CAPTION_STYLE_POP_ID)
        .expect("builtin pop");
    assert_eq!(pop.source, PluginSource::BuiltIn);
    assert_eq!(pop.preset.style.mode, CaptionAnimationMode::Pop);
    assert!(pop.preset.style.scale_curve.peak_scale > 1.2);
    assert!(pop.preset.style.outline.is_some());
    assert!(pop.preset.style.shadow.is_some());

    // Emits Command::SetProjectExt targeting the caption track without mutating `project`.
    let before = project.clone();
    let opts = ApplyCaptionStyleOptions {
        composition_id: "comp-reel".to_string(),
        track_id: "track-captions".to_string(),
        clip_ids: None,
    };
    let cmds = registry
        .apply_caption_style_commands(CAPTION_STYLE_POP_ID, &project, &opts)
        .expect("build commands");
    assert_eq!(project, before, "plugin must never mutate zonda-doc directly");
    assert_eq!(cmds.len(), 1);
    match &cmds[0] {
        Command::SetProjectExt {
            namespace,
            value: Some(val),
        } => {
            assert_eq!(namespace, CAPTION_STYLE_EXT_NAMESPACE);
            let mut preview = project.clone();
            preview.ext.insert(namespace.clone(), val.clone());
            let ext = read_applied_caption_styles(&preview)
                .expect("valid ext")
                .expect("some ext");
            let track_style = ext
                .track_style("comp-reel", "track-captions")
                .expect("track style");
            assert_eq!(
                track_style
                    .track_style
                    .as_ref()
                    .and_then(|s| s.preset_id.as_deref()),
                Some(CAPTION_STYLE_POP_ID)
            );
        }
        other => panic!("expected Command::SetProjectExt, got {other:?}"),
    }

    // Clip-scoped override targeting specific clip IDs.
    let clip_tx = registry
        .build_apply_caption_style_transaction(
            CAPTION_STYLE_WORD_HIGHLIGHT_ID,
            &project,
            &ApplyCaptionStyleOptions {
                composition_id: "comp-reel".to_string(),
                track_id: "track-captions".to_string(),
                clip_ids: Some(vec!["cap-1".to_string()]),
            },
        )
        .expect("clip-scoped tx");
    assert_eq!(clip_tx.commands.len(), 1);

    // Rejects unknown preset, unknown clip, empty clip_ids, duplicate clip_ids.
    assert!(matches!(
        registry.build_apply_caption_style_transaction("nonexistent", &project, &opts),
        Err(PluginError::CaptionStyleNotFound { .. })
    ));
    assert!(
        registry
            .apply_caption_style_commands(
                CAPTION_STYLE_KARAOKE_ID,
                &project,
                &ApplyCaptionStyleOptions {
                    composition_id: "comp-reel".to_string(),
                    track_id: "track-captions".to_string(),
                    clip_ids: Some(vec!["cap-missing".to_string()]),
                },
            )
            .is_err()
    );
    assert!(
        registry
            .apply_caption_style_commands(
                CAPTION_STYLE_KARAOKE_ID,
                &project,
                &ApplyCaptionStyleOptions {
                    composition_id: "comp-reel".to_string(),
                    track_id: "track-captions".to_string(),
                    clip_ids: Some(vec![]),
                },
            )
            .is_err()
    );
}

#[test]
fn global_and_project_local_overrides_follow_strict_precedence_and_preserve_other_builtins() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("config");
    let project_dir = tmp.path().join("project");
    let global_pack = config_dir.join(PLUGINS_DIR_NAME).join("global-captions");
    let project_pack = project_dir.join(PLUGINS_DIR_NAME).join("project-captions");
    fs::create_dir_all(&global_pack).expect("mkdir global pack");
    fs::create_dir_all(&project_pack).expect("mkdir project pack");

    // Global overrides `karaoke` with neon orange (`#FF6600`) and also adds a custom preset in top-level config file.
    fs::write(
        global_pack.join(CAPTION_STYLE_MANIFEST_FILE_NAME),
        override_manifest_json(
            "user.global.captions",
            CAPTION_STYLE_KARAOKE_ID,
            "Global Karaoke",
            "#FF6600",
        ),
    )
    .expect("write global override");
    fs::write(
        config_dir.join(CAPTION_STYLE_MANIFEST_FILE_NAME),
        override_manifest_json(
            "user.global.extra",
            "neon-mint",
            "Neon Mint",
            "#10B981",
        ),
    )
    .expect("write global top-level pack");

    let reg_global =
        PluginRegistry::discover(Some(&config_dir), Some(&project_dir)).expect("discover global");
    assert!(reg_global.warnings().is_empty());
    let g_karaoke = reg_global
        .caption_style(CAPTION_STYLE_KARAOKE_ID)
        .expect("global karaoke");
    assert_eq!(g_karaoke.source, PluginSource::Global);
    assert_eq!(g_karaoke.preset.name, "Global Karaoke");
    assert_eq!(
        g_karaoke.preset.style.active_color,
        ColorRgba::from_u8(255, 102, 0, 255)
    );
    assert_eq!(
        reg_global
            .caption_style("neon-mint")
            .expect("custom top-level global preset")
            .source,
        PluginSource::Global
    );
    // Built-in `word-highlight` and `pop` remain intact!
    assert_eq!(
        reg_global
            .caption_style(CAPTION_STYLE_WORD_HIGHLIGHT_ID)
            .expect("builtin word-highlight")
            .source,
        PluginSource::BuiltIn
    );
    assert_eq!(
        reg_global
            .caption_style(CAPTION_STYLE_POP_ID)
            .expect("builtin pop")
            .source,
        PluginSource::BuiltIn
    );

    // Project-local overrides `karaoke` with electric magenta (`#EC4899`) -> beats Global!
    fs::write(
        project_pack.join(CAPTION_STYLE_MANIFEST_FILE_NAME),
        override_manifest_json(
            "project.local.captions",
            CAPTION_STYLE_KARAOKE_ID,
            "Project Karaoke",
            "#EC4899",
        ),
    )
    .expect("write project override");

    let reg_proj =
        PluginRegistry::discover(Some(&config_dir), Some(&project_dir)).expect("discover project");
    assert!(reg_proj.warnings().is_empty());
    let p_karaoke = reg_proj
        .caption_style(CAPTION_STYLE_KARAOKE_ID)
        .expect("project karaoke");
    assert_eq!(p_karaoke.source, PluginSource::ProjectLocal);
    assert_eq!(p_karaoke.preset.name, "Project Karaoke");
    assert_eq!(
        p_karaoke.preset.style.active_color,
        ColorRgba::from_u8(236, 72, 153, 255)
    );
}

#[test]
fn adversarial_untrusted_caption_manifests_emit_warnings_without_panicking_or_breaking_builtins() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("cfg");
    let plugins_dir = config_dir.join(PLUGINS_DIR_NAME);
    let bad_dir = plugins_dir.join("bad-pack");
    fs::create_dir_all(&bad_dir).expect("mkdir bad pack");

    // 1. Direct parser rejects oversized and deeply nested manifests before serde decode.
    let small_limits = PluginParseLimits {
        max_bytes: 128,
        max_depth: 6,
        ..PluginParseLimits::default()
    };
    let oversized = vec![b' '; 256];
    assert!(matches!(
        CaptionStylePackManifest::from_json_bytes_with_limits(&oversized, small_limits),
        Err(PluginError::ManifestTooLarge { .. })
    ));
    let deep = format!("{}{}", "[".repeat(16), "]".repeat(16));
    assert!(matches!(
        CaptionStylePackManifest::from_json_bytes_with_limits(deep.as_bytes(), small_limits),
        Err(PluginError::NestingTooDeep { .. })
    ));

    // 2. Malformed / invalid hex color / unknown field manifest inside plugins/ emits warning cleanly.
    fs::write(
        bad_dir.join(CAPTION_STYLE_MANIFEST_FILE_NAME),
        override_manifest_json("bad.pack", "bad-color", "Bad", "#ZZZZZZ"),
    )
    .expect("write bad color manifest");

    // 3. Symlink escape outside plugins root emits PathTraversal warning cleanly.
    #[cfg(unix)]
    {
        let outside = tmp.path().join("outside-caption-styles.json");
        fs::write(
            &outside,
            override_manifest_json("escape.pack", "escaped", "Escaped", "#00FF00"),
        )
        .expect("write outside");
        let escape_dir = plugins_dir.join("escape-pack");
        fs::create_dir_all(&escape_dir).expect("mkdir escape dir");
        std::os::unix::fs::symlink(&outside, escape_dir.join(CAPTION_STYLE_MANIFEST_FILE_NAME))
            .expect("create escape symlink");
    }

    let reg = PluginRegistry::discover(Some(&config_dir), None).expect("discover resiliently");
    assert!(reg.caption_style("bad-color").is_none());
    assert!(reg.caption_style("escaped").is_none());
    assert!(reg.caption_style(CAPTION_STYLE_KARAOKE_ID).is_some());
    assert!(reg.caption_style(CAPTION_STYLE_WORD_HIGHLIGHT_ID).is_some());
    assert!(reg.caption_style(CAPTION_STYLE_POP_ID).is_some());
    assert!(
        reg.warnings().iter().any(|w| matches!(
            w.code,
            PluginWarningCode::MalformedManifest | PluginWarningCode::InvalidManifest
        )),
        "expected malformed/invalid manifest warning, got {:?}",
        reg.warnings()
    );
    #[cfg(unix)]
    assert!(
        reg.warnings()
            .iter()
            .any(|w| w.code == PluginWarningCode::PathTraversal),
        "expected PathTraversal warning for symlink escape, got {:?}",
        reg.warnings()
    );
}
