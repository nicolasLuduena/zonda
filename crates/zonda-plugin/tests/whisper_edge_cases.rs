use std::ffi::OsString;
use std::path::Path;

use zonda_plugin::{
    DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES, MediaToolKind, MediaToolManifest, MediaToolOutputFormat,
    PLUGIN_MANIFEST_SCHEMA_VERSION, PluginError, parse_whisper_output_bytes,
};
use zonda_time::Ticks;

fn manifest_with_args(args: Vec<&str>, default_model: Option<&str>) -> MediaToolManifest {
    MediaToolManifest {
        schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
        id: "test.whisper.edge".to_string(),
        name: "Edge Whisper".to_string(),
        version: "0.1.0".to_string(),
        description: None,
        kind: MediaToolKind::Transcribe,
        binary: "whisper-cli".to_string(),
        args_template: args.into_iter().map(str::to_string).collect(),
        timeout_ms: 5_000,
        max_output_bytes: 65_536,
        output_format: MediaToolOutputFormat::WhisperJson,
        default_model_path: default_model.map(str::to_string),
    }
}

#[test]
fn inline_placeholders_and_default_or_override_model_paths_render_deterministically() {
    let tool = manifest_with_args(
        vec![
            "--model={model_path}",
            "--lang={language}",
            "--file={audio_path}",
        ],
        Some("/models/ggml-base.bin"),
    );

    let argv_default = tool
        .render_argv(Path::new("/tmp/a b.wav"), "es-AR", None)
        .expect("render with default model");
    assert_eq!(
        argv_default,
        vec![
            OsString::from("--model=/models/ggml-base.bin"),
            OsString::from("--lang=es-AR"),
            OsString::from("--file=/tmp/a b.wav"),
        ]
    );

    let argv_override = tool
        .render_argv(
            Path::new("/tmp/a.wav"),
            "ja-JP",
            Some(Path::new("/models/large.bin")),
        )
        .expect("render with override model");
    assert_eq!(
        argv_override,
        vec![
            OsString::from("--model=/models/large.bin"),
            OsString::from("--lang=ja-JP"),
            OsString::from("--file=/tmp/a.wav"),
        ]
    );

    let no_default = manifest_with_args(vec!["-m", "{model_path}", "-f", "{audio_path}"], None);
    assert!(
        no_default
            .render_argv(Path::new("/tmp/a.wav"), "en", None)
            .is_err(),
        "missing required model_path must return structured error"
    );
}

#[test]
fn rejects_unmatched_braces_in_args_template() {
    let unclosed = manifest_with_args(vec!["--audio", "{audio_path", "--x"], None);
    assert!(unclosed.validate().is_err());

    let stray_close = manifest_with_args(vec!["--audio", "{audio_path}", "bad}arg"], None);
    assert!(stray_close.validate().is_err());
}

#[test]
fn parses_direct_ticks_and_whisper_cpp_segment_fallback_and_rejects_bad_word_fields() {
    let direct_ticks = r#"{
        "language": "pt-BR",
        "words": [
            { "text": "Olá", "start_ticks": 0, "end_ticks": 352800000, "confidence_bps": 10000 }
        ]
    }"#;
    let doc = parse_whisper_output_bytes(
        direct_ticks.as_bytes(),
        DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
        "en",
        "tr-pt",
        None,
    )
    .expect("parse direct ticks");
    assert_eq!(doc.language, "pt-BR");
    assert_eq!(doc.words.len(), 1);
    assert_eq!(doc.words[0].end, Ticks::new(352_800_000));

    // whisper.cpp segment fallback when `tokens` is omitted.
    let seg_only = r#"{
        "result": { "language": "de" },
        "transcription": [
            { "offsets": { "from": 100, "to": 500 }, "text": " Hallo " },
            { "offsets": { "from": 500, "to": 600 }, "text": "[BLANK_AUDIO]" },
            { "offsets": { "from": 600, "to": 1000 }, "text": " Welt " }
        ]
    }"#;
    let seg_doc = parse_whisper_output_bytes(
        seg_only.as_bytes(),
        DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
        "en",
        "tr-de",
        None,
    )
    .expect("parse segment fallback");
    assert_eq!(seg_doc.language, "de");
    assert_eq!(seg_doc.words.len(), 2);
    assert_eq!(seg_doc.words[0].text, "Hallo");
    assert_eq!(seg_doc.words[1].text, "Welt");

    // Rejects specifying both start_ms and start_ticks.
    let ambiguous = r#"{
        "language": "en",
        "words": [
            { "text": "Hi", "start_ms": 0, "start_ticks": 0, "end_ms": 100 }
        ]
    }"#;
    assert!(matches!(
        parse_whisper_output_bytes(ambiguous.as_bytes(), 4096, "en", "tr-amb", None),
        Err(PluginError::InvalidField { .. })
    ));

    // Rejects confidence_bps > 10_000.
    let bad_conf = r#"{
        "language": "en",
        "words": [
            { "text": "Hi", "start_ms": 0, "end_ms": 100, "confidence_bps": 10001 }
        ]
    }"#;
    assert!(parse_whisper_output_bytes(bad_conf.as_bytes(), 4096, "en", "tr-conf", None).is_err());
}

#[test]
fn rejects_env_wrapper_binary_and_does_not_misclassify_plugin_manifest_mentioning_binary() {
    let mut env_tool = manifest_with_args(vec!["sh", "-c", "echo {audio_path}"], None);
    env_tool.binary = "/usr/bin/env".to_string();
    assert!(env_tool.validate().is_err());

    let tmp = tempfile::TempDir::new().expect("tempdir");
    let plugins_dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    let manifest_json = r#"{
        "schema_version": 1,
        "id": "user.notes.preset",
        "name": "Notes Pack",
        "version": "1.0.0",
        "description": "Mentions \"binary\" and \"args_template\" only in prose",
        "platform_presets": []
    }"#;
    std::fs::write(plugins_dir.join("notes.json"), manifest_json).expect("write notes.json");

    let registry =
        zonda_plugin::PluginRegistry::discover(None, Some(tmp.path())).expect("discover");
    assert!(
        registry.warnings().is_empty(),
        "plugin manifest mentioning binary/args_template in prose must not fail: {:?}",
        registry.warnings()
    );
    assert!(registry.plugin("user.notes.preset").is_some());
}
