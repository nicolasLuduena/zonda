use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::{
    TRANSCRIPTS_DIR_NAME, TrackKind, init_project_in_dir, load_transcript_asset,
    save_transcript_asset,
};
use zonda_plugin::{
    BUILTIN_WHISPER_TOOL_ID, CaptionLayoutOptions, DEFAULT_MAX_PLUGIN_MANIFEST_BYTES,
    DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH, DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
    DEFAULT_MEDIA_TOOL_TIMEOUT_MS, MAX_MEDIA_TOOL_OUTPUT_BYTES, MAX_MEDIA_TOOL_TIMEOUT_MS,
    MEDIA_TOOL_MANIFEST_FILE_NAME, MediaToolKind, MediaToolManifest, MediaToolOutputFormat,
    PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, PluginError, PluginParseLimits,
    PluginRegistry, PluginSource, PluginWarningCode, build_transcript_caption_commands,
    build_transcript_caption_transaction, parse_whisper_output_bytes,
};
use zonda_proto::Command;
use zonda_time::{Rational, Ticks};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-plugin sits two levels below repo root")
        .to_path_buf()
}

fn sample_tool_manifest(id: &str, binary: &str) -> MediaToolManifest {
    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: id.to_string(),
        name: "Custom Whisper Tool".to_string(),
        version: "1.0.0".to_string(),
        description: Some("External Whisper CLI transcription tool".to_string()),
        kind: MediaToolKind::Transcribe,
        binary: binary.to_string(),
        args_template: vec![
            "--audio".to_string(),
            "{audio_path}".to_string(),
            "--language".to_string(),
            "{language}".to_string(),
        ],
        timeout_ms: 15_000,
        max_output_bytes: 512 * 1024,
        output_format: MediaToolOutputFormat::WhisperJson,
        default_model_path: None,
        backend: None,
    }
}

fn write_tool_manifest(path: &Path, manifest: &MediaToolManifest) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create manifest parent dir");
    }
    let json = serde_json::to_string_pretty(manifest).expect("serialize media tool manifest");
    fs::write(path, json).expect("write tool manifest");
}

#[test]
fn discovers_builtin_whisper_tool_manifest_with_safe_defaults_and_tier_overrides() {
    let registry = PluginRegistry::discover(None, None).expect("discover builtins");
    assert!(
        registry.warnings().is_empty(),
        "builtin discovery should emit zero warnings: {:?}",
        registry.warnings()
    );

    let builtin = registry
        .media_tool(BUILTIN_WHISPER_TOOL_ID)
        .expect("built-in Whisper media tool must be registered");
    assert_eq!(builtin.source, PluginSource::BuiltIn);
    assert_eq!(builtin.tool.kind, MediaToolKind::Transcribe);
    assert_eq!(builtin.tool.binary, "whisper-cli");
    assert_eq!(builtin.tool.timeout_ms, DEFAULT_MEDIA_TOOL_TIMEOUT_MS);
    assert!(builtin.tool.timeout_ms > 0 && builtin.tool.timeout_ms <= MAX_MEDIA_TOOL_TIMEOUT_MS);
    assert!(
        builtin.tool.max_output_bytes > 0
            && builtin.tool.max_output_bytes <= MAX_MEDIA_TOOL_OUTPUT_BYTES
    );
    assert!(
        builtin
            .tool
            .args_template
            .iter()
            .any(|arg| arg.contains("{audio_path}")),
        "built-in whisper-cli manifest must reference {{audio_path}}"
    );
    assert!(
        builtin
            .tool
            .args_template
            .iter()
            .any(|arg| arg.contains("{language}") || arg.contains("{language_primary}")),
        "built-in whisper-cli manifest must reference {{language}} or {{language_primary}}"
    );

    // Tier precedence: ProjectLocal > Global > BuiltIn across `tool.json` and `<name>.json`.
    let tmp = TempDir::new().expect("tempdir");
    let global_cfg = tmp.path().join("global-cfg");
    let project_dir = tmp.path().join("project");

    let mut global_whisper = sample_tool_manifest(BUILTIN_WHISPER_TOOL_ID, "whisper-global");
    global_whisper.timeout_ms = 60_000;
    write_tool_manifest(
        &global_cfg
            .join(PLUGINS_DIR_NAME)
            .join("whisper-pack")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &global_whisper,
    );

    let custom_global = sample_tool_manifest("user.tool.extra-stt", "extra-stt-cli");
    write_tool_manifest(
        &global_cfg.join(PLUGINS_DIR_NAME).join("extra-stt.json"),
        &custom_global,
    );

    let mut project_whisper = sample_tool_manifest(BUILTIN_WHISPER_TOOL_ID, "whisper-project");
    project_whisper.timeout_ms = 30_000;
    write_tool_manifest(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join("local-whisper")
            .join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        &project_whisper,
    );

    let merged = PluginRegistry::discover(Some(&global_cfg), Some(&project_dir))
        .expect("discover tiered tools");
    assert!(
        merged.warnings().is_empty(),
        "valid manifests should emit zero warnings: {:?}",
        merged.warnings()
    );

    let resolved_whisper = merged
        .media_tool(BUILTIN_WHISPER_TOOL_ID)
        .expect("overridden whisper tool");
    assert_eq!(resolved_whisper.source, PluginSource::ProjectLocal);
    assert_eq!(resolved_whisper.tool.binary, "whisper-project");
    assert_eq!(resolved_whisper.tool.timeout_ms, 30_000);

    let resolved_extra = merged
        .media_tool("user.tool.extra-stt")
        .expect("custom global media tool");
    assert_eq!(resolved_extra.source, PluginSource::Global);
    assert_eq!(resolved_extra.tool.binary, "extra-stt-cli");
}

#[test]
fn validates_media_tool_manifests_with_bounds_shell_guards_and_path_traversal_rejection() {
    // 1. Oversized manifest bytes rejected before deserialization.
    let huge = vec![b' '; DEFAULT_MAX_PLUGIN_MANIFEST_BYTES + 1];
    assert!(matches!(
        MediaToolManifest::from_json_bytes(&huge),
        Err(PluginError::ManifestTooLarge { .. })
    ));

    // 2. Deeply nested JSON rejected before deserialization.
    let deep = format!(
        "{}{}",
        "[".repeat(DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH + 4),
        "]".repeat(DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH + 4)
    );
    assert!(matches!(
        MediaToolManifest::from_json_str(&deep),
        Err(PluginError::NestingTooDeep { .. })
    ));

    // 3. Traversal in binary or default_model_path rejected.
    let traversal_bin = sample_tool_manifest("bad.traversal", "../../bin/whisper-cli");
    assert!(traversal_bin.validate().is_err());

    let mut traversal_model = sample_tool_manifest("bad.model", "whisper-cli");
    traversal_model.default_model_path = Some("../models/ggml-base.bin".to_string());
    assert!(traversal_model.validate().is_err());

    // 4. Shell interpreters and shell metacharacters in binary name rejected (ADR-0003).
    for forbidden_bin in [
        "sh",
        "/bin/sh",
        "bash",
        "/usr/bin/bash",
        "zsh",
        "cmd",
        "cmd.exe",
        "powershell",
        "pwsh",
        "whisper-cli; rm -rf /",
        "whisper-cli && echo pwned",
        "$(echo whisper-cli)",
        "",
        "   ",
    ] {
        let bad = sample_tool_manifest("bad.shell", forbidden_bin);
        assert!(
            bad.validate().is_err(),
            "binary `{forbidden_bin}` must be rejected"
        );
    }

    // 5. Bounds on timeout_ms and max_output_bytes.
    let mut zero_timeout = sample_tool_manifest("bad.timeout0", "whisper-cli");
    zero_timeout.timeout_ms = 0;
    assert!(zero_timeout.validate().is_err());

    let mut huge_timeout = sample_tool_manifest("bad.timeout_big", "whisper-cli");
    huge_timeout.timeout_ms = MAX_MEDIA_TOOL_TIMEOUT_MS + 1;
    assert!(huge_timeout.validate().is_err());

    let mut zero_out = sample_tool_manifest("bad.out0", "whisper-cli");
    zero_out.max_output_bytes = 0;
    assert!(zero_out.validate().is_err());

    let mut huge_out = sample_tool_manifest("bad.out_big", "whisper-cli");
    huge_out.max_output_bytes = MAX_MEDIA_TOOL_OUTPUT_BYTES + 1;
    assert!(huge_out.validate().is_err());

    // 6. Missing `{audio_path}` or unknown placeholder rejected.
    let mut no_audio = sample_tool_manifest("bad.no_audio", "whisper-cli");
    no_audio.args_template = vec!["--language".to_string(), "{language}".to_string()];
    assert!(no_audio.validate().is_err());

    let mut unknown_placeholder = sample_tool_manifest("bad.placeholder", "whisper-cli");
    unknown_placeholder.args_template = vec![
        "--audio".to_string(),
        "{audio_path}".to_string(),
        "--extra".to_string(),
        "{shell_cmd}".to_string(),
    ];
    assert!(unknown_placeholder.validate().is_err());

    // 7. Directory discovery rejects symlink-escaping tool.json with PathTraversal warning.
    #[cfg(unix)]
    {
        let tmp = TempDir::new().expect("tempdir");
        let outside = tmp.path().join("outside");
        let project_dir = tmp.path().join("project");
        let pack_dir = project_dir.join(PLUGINS_DIR_NAME).join("escaped-tool");
        fs::create_dir_all(&outside).expect("create outside");
        fs::create_dir_all(&pack_dir).expect("create pack dir");

        let outside_manifest = outside.join("tool.json");
        write_tool_manifest(
            &outside_manifest,
            &sample_tool_manifest("escaped.tool", "whisper-cli"),
        );
        std::os::unix::fs::symlink(
            &outside_manifest,
            pack_dir.join(MEDIA_TOOL_MANIFEST_FILE_NAME),
        )
        .expect("create escaping symlink");

        let registry = PluginRegistry::discover_with_limits(
            None,
            Some(&project_dir),
            PluginParseLimits::default(),
        )
        .expect("discover must skip escaping symlink with warning");
        assert!(registry.media_tool("escaped.tool").is_none());
        assert!(
            registry
                .warnings()
                .iter()
                .any(|w| w.code == PluginWarningCode::PathTraversal),
            "expected PathTraversal warning, got: {:?}",
            registry.warnings()
        );
    }
}

#[test]
fn render_argv_supports_generic_bcp47_tags_and_preserves_literal_filenames_without_shell() {
    let manifest = sample_tool_manifest("zonda.test.whisper", "whisper-cli");

    for tag in ["en", "es", "es-AR", "es-419", "fr-CA", "ja-JP", "zh-Hant-TW"] {
        let audio = Path::new("/tmp/clip; touch pwned $(id) 'quoted'.wav");
        let argv = manifest
            .render_argv(audio, tag, None)
            .unwrap_or_else(|err| panic!("expected BCP-47 tag `{tag}` to render argv: {err}"));
        assert_eq!(
            argv,
            vec![
                OsString::from("--audio"),
                OsString::from("/tmp/clip; touch pwned $(id) 'quoted'.wav"),
                OsString::from("--language"),
                OsString::from(tag),
            ]
        );
    }

    // Shell metacharacters in language tags must be rejected at validation time.
    for bad_tag in [
        "en; touch /tmp/pwned",
        "$(touch /tmp/pwned)",
        "es`id`",
        "en|cat /etc/passwd",
        "",
    ] {
        assert!(
            manifest
                .render_argv(Path::new("/tmp/audio.wav"), bad_tag, None)
                .is_err(),
            "malicious or invalid language tag `{bad_tag}` must be rejected"
        );
    }

    // Traversal in audio_path or model_path must be rejected.
    assert!(
        manifest
            .render_argv(Path::new("../escape.wav"), "en", None)
            .is_err()
    );
    assert!(
        manifest
            .render_argv(
                Path::new("/tmp/audio.wav"),
                "en",
                Some(Path::new("../model.bin"))
            )
            .is_err()
    );
}

#[test]
fn parses_whisper_word_timings_to_exact_ticks_and_emits_proto_commands_without_mutating_doc() {
    // 1. Canonical JSON with Spanish diacritics & inverted punctuation (`áéíóúñ¿¡`).
    let es_json = r#"{
        "language": "es",
        "words": [
            { "text": "¡Hola", "start_ms": 0, "end_ms": 200, "confidence_bps": 9800 },
            { "text": "niño,", "start_ms": 200, "end_ms": 400, "confidence_bps": 9750 },
            { "text": "acción", "start_ms": 400, "end_ms": 600, "confidence_bps": 9600 },
            { "text": "rápida,", "start_ms": 600, "end_ms": 750 },
            { "text": "días", "start_ms": 750, "end_ms": 850 },
            { "text": "música", "start_ms": 850, "end_ms": 920 },
            { "text": "¿qué?", "start_ms": 920, "end_ms": 1000 }
        ]
    }"#;

    let es_doc = parse_whisper_output_bytes(
        es_json.as_bytes(),
        DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
        "es",
        "tr-es",
        Some("media-v1"),
    )
    .expect("parse Spanish canonical whisper JSON");

    assert_eq!(es_doc.language, "es");
    assert_eq!(es_doc.words.len(), 7);
    assert_eq!(es_doc.words[0].text, "¡Hola");
    assert_eq!(es_doc.words[0].start, Ticks::ZERO);
    assert_eq!(
        es_doc.words[0].end,
        Ticks::from_millis(200).expect("200ms")
    );
    assert_eq!(es_doc.words[6].text, "¿qué?");
    assert_eq!(
        es_doc.words[6].end,
        Ticks::from_millis(1000).expect("1000ms")
    );
    let combined: String = es_doc.words.iter().map(|w| w.text.as_str()).collect();
    for ch in ['á', 'é', 'í', 'ó', 'ú', 'ñ', '¿', '¡'] {
        assert!(
            combined.contains(ch),
            "Spanish transcript must preserve character `{ch}`"
        );
    }

    // 2. Real `whisper-cli -ojf` JSON output format with control tokens skipped.
    let whisper_cpp_json = r#"{
        "result": { "language": "en" },
        "transcription": [
            {
                "offsets": { "from": 0, "to": 900 },
                "text": " Hello world",
                "tokens": [
                    { "text": "[_BEG_]", "offsets": { "from": 0, "to": 0 }, "p": 1.0 },
                    { "text": " Hello", "offsets": { "from": 0, "to": 450 }, "p": 0.99 },
                    { "text": " world", "offsets": { "from": 450, "to": 900 }, "p": 0.95 }
                ]
            }
        ]
    }"#;
    let en_doc = parse_whisper_output_bytes(
        whisper_cpp_json.as_bytes(),
        DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
        "en",
        "tr-en",
        None,
    )
    .expect("parse whisper.cpp -ojf JSON");
    assert_eq!(en_doc.language, "en");
    assert_eq!(en_doc.words.len(), 2);
    assert_eq!(en_doc.words[0].text, "Hello");
    assert_eq!(en_doc.words[0].start, Ticks::ZERO);
    assert_eq!(
        en_doc.words[0].end,
        Ticks::from_millis(450).expect("450ms")
    );
    assert_eq!(en_doc.words[1].text, "world");
    assert_eq!(
        en_doc.words[1].start,
        Ticks::from_millis(450).expect("450ms")
    );
    assert_eq!(
        en_doc.words[1].end,
        Ticks::from_millis(900).expect("900ms")
    );

    // 3. Rejects oversized, malformed, and overlapping outputs.
    assert!(matches!(
        parse_whisper_output_bytes(es_json.as_bytes(), 32, "es", "tr-big", None),
        Err(PluginError::OutputTooLarge { .. })
    ));
    assert!(
        parse_whisper_output_bytes(b"{not valid json", 4096, "en", "tr-bad", None).is_err()
    );
    let overlapping = r#"{
        "language": "en",
        "words": [
            { "text": "A", "start_ms": 0, "end_ms": 500 },
            { "text": "B", "start_ms": 400, "end_ms": 800 }
        ]
    }"#;
    assert!(
        parse_whisper_output_bytes(overlapping.as_bytes(), 4096, "en", "tr-overlap", None).is_err()
    );

    // 4. Atomic transcript asset save under `assets/transcripts/` + pure proto::Command emission.
    let tmp = TempDir::new().expect("tempdir");
    let (project_dir, _project) =
        init_project_in_dir(&tmp.path().join("proj"), "Transcript Test", "2026-12-15T12:00:00Z")
            .expect("init project");
    let asset = save_transcript_asset(&project_dir, &es_doc, None).expect("save transcript asset");
    assert!(
        asset
            .asset_path
            .starts_with(&format!("assets/{TRANSCRIPTS_DIR_NAME}/")),
        "transcript must be saved under assets/transcripts/, got {}",
        asset.asset_path
    );
    let reloaded = load_transcript_asset(&project_dir, &asset.asset_path)
        .expect("reload saved transcript asset");
    assert_eq!(reloaded, es_doc);

    let layout = CaptionLayoutOptions {
        track_id: "track-captions-es".to_string(),
        track_name: "Captions (es)".to_string(),
        clip_id_prefix: "cap-es".to_string(),
        canvas_width: 1080,
        canvas_height: 1920,
        timeline_offset: Ticks::ZERO,
    };
    let commands = build_transcript_caption_commands("comp-main", &asset, &es_doc, &layout)
        .expect("build caption commands");
    assert_eq!(commands.len(), 2);
    assert!(matches!(
        &commands[0],
        Command::RegisterTranscript { transcript } if transcript == &asset
    ));
    match &commands[1] {
        Command::AddTrack {
            composition_id,
            track,
            index,
        } => {
            assert_eq!(composition_id, "comp-main");
            assert_eq!(*index, None);
            assert_eq!(track.kind, TrackKind::Caption);
            assert_eq!(track.clips.len(), 7);
            assert_eq!(track.clips[0].name, "¡Hola");
            assert_eq!(track.clips[0].media_id, asset.id);
            assert_eq!(track.clips[0].timeline_in, Ticks::ZERO);
            assert_eq!(
                track.clips[0].duration,
                Ticks::from_millis(200).expect("200ms")
            );
            assert_eq!(track.clips[0].playback_rate, Rational::ONE);
        }
        other => panic!("expected Command::AddTrack, got {other:?}"),
    }

    let tx = build_transcript_caption_transaction("comp-main", &asset, &es_doc, &layout)
        .expect("build caption transaction");
    tx.validate().expect("emitted transaction must validate");
}

#[test]
fn workspace_contains_zero_whisper_rs_or_cpp_ggml_dependencies() {
    let root = repo_root();
    let root_cargo = fs::read_to_string(root.join("Cargo.toml")).expect("read root Cargo.toml");
    let plugin_cargo = fs::read_to_string(root.join("crates/zonda-plugin/Cargo.toml"))
        .expect("read zonda-plugin Cargo.toml");
    let cargo_lock = fs::read_to_string(root.join("Cargo.lock")).expect("read Cargo.lock");

    for (name, content) in [
        ("Cargo.toml", root_cargo.as_str()),
        ("crates/zonda-plugin/Cargo.toml", plugin_cargo.as_str()),
        ("Cargo.lock", cargo_lock.as_str()),
    ] {
        let lower = content.to_ascii_lowercase();
        for forbidden in ["whisper-rs", "whisper_rs", "whisper-cpp", "ggml-sys"] {
            assert!(
                !lower.contains(forbidden),
                "ADR-0003 violation: `{forbidden}` found in {name}"
            );
        }
    }
}
