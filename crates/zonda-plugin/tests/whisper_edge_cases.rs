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
        backend: None,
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

#[test]
fn builtin_whisper_manifest_uses_output_prefix_and_renders_output_placeholders() {
    let builtin = zonda_plugin::builtin_whisper_media_tool_manifest();
    assert!(
        builtin.uses_output_file(),
        "built-in whisper-cli manifest must write JSON via an output file placeholder"
    );
    assert!(builtin.args_template.iter().any(|a| a == "-of"));
    assert!(builtin.args_template.iter().any(|a| a == "{output_prefix}"));
    assert!(
        builtin
            .args_template
            .iter()
            .any(|a| a == "{language_primary}"),
        "built-in whisper-cli manifest must pass primary subtag via {{language_primary}}"
    );

    assert!(
        matches!(
            builtin.render_argv(
                Path::new("/tmp/a.wav"),
                "en",
                Some(Path::new("/models/ggml-base.bin")),
            ),
            Err(PluginError::InvalidField {
                field: "output_prefix",
                ..
            })
        ),
        "calling render_argv without output_prefix on an output-file tool must fail"
    );

    let argv = builtin
        .render_argv_with_output(
            Path::new("/tmp/a.wav"),
            "es-419",
            Some(Path::new("/models/ggml-base.bin")),
            Some(Path::new("/tmp/cache/out-123")),
        )
        .expect("render builtin whisper argv with output_prefix and region BCP-47 tag");
    assert_eq!(
        argv,
        vec![
            OsString::from("-m"),
            OsString::from("/models/ggml-base.bin"),
            OsString::from("-l"),
            OsString::from("es"),
            OsString::from("-f"),
            OsString::from("/tmp/a.wav"),
            OsString::from("-of"),
            OsString::from("/tmp/cache/out-123"),
            OsString::from("--output-json-full"),
            OsString::from("--split-on-word"),
        ]
    );

    // Inline `{language_primary}` vs `{language}` across multi-subtag BCP-47 codes.
    let lang_tool = manifest_with_args(
        vec![
            "-f",
            "{audio_path}",
            "--primary={language_primary}",
            "--full={language}",
        ],
        None,
    );
    for (full, primary) in [
        ("es-419", "es"),
        ("fr-CA", "fr"),
        ("en-US", "en"),
        ("zh-Hant-TW", "zh"),
    ] {
        assert_eq!(
            lang_tool
                .render_argv(Path::new("/tmp/a.wav"), full, None)
                .expect("render primary and full language"),
            vec![
                OsString::from("-f"),
                OsString::from("/tmp/a.wav"),
                OsString::from(format!("--primary={primary}")),
                OsString::from(format!("--full={full}")),
            ]
        );
    }

    // Direct `{output_path}` and inline placeholders.
    let out_path_tool = manifest_with_args(
        vec!["-f", "{audio_path}", "--out={output_path}", "{output_path}"],
        None,
    );
    assert!(out_path_tool.uses_output_file());
    let out_argv = out_path_tool
        .render_argv_with_output(
            Path::new("/tmp/a.wav"),
            "en",
            None,
            Some(Path::new("/tmp/cache/out-99")),
        )
        .expect("render {output_path}");
    assert_eq!(
        out_argv,
        vec![
            OsString::from("-f"),
            OsString::from("/tmp/a.wav"),
            OsString::from("--out=/tmp/cache/out-99.json"),
            OsString::from("/tmp/cache/out-99.json"),
        ]
    );
    assert!(out_path_tool.render_argv(Path::new("/tmp/a.wav"), "en", None).is_err());

    // Inline `{output_prefix}` and traversal rejection on output_prefix.
    let inline_prefix = manifest_with_args(
        vec!["-f", "{audio_path}", "--prefix={output_prefix}"],
        None,
    );
    assert_eq!(
        inline_prefix
            .render_argv_with_output(
                Path::new("/tmp/a.wav"),
                "en",
                None,
                Some(Path::new("/tmp/cache/stem")),
            )
            .expect("render inline {output_prefix}"),
        vec![
            OsString::from("-f"),
            OsString::from("/tmp/a.wav"),
            OsString::from("--prefix=/tmp/cache/stem"),
        ]
    );
    assert!(matches!(
        inline_prefix.render_argv_with_output(
            Path::new("/tmp/a.wav"),
            "en",
            None,
            Some(Path::new("../escape")),
        ),
        Err(PluginError::PathTraversal { .. })
    ));

    // Combining both `{output_prefix}` and `{output_path}` is invalid.
    let both = manifest_with_args(
        vec![
            "-f",
            "{audio_path}",
            "-of",
            "{output_prefix}",
            "--out",
            "{output_path}",
        ],
        None,
    );
    assert!(both.validate().is_err());
}

#[test]
fn merges_whisper_cpp_bpe_subwords_folds_zero_duration_tokens_and_preserves_bcp47_tag() {
    // Realistic whisper.cpp `-ojf` output with:
    // - Primary-only echoed `"es"` when caller requested `"es-419"`
    // - BPE subword splits (`" Z"` + `"onda"`, `" acc"` + `"ión"`)
    // - Zero-duration punctuation tokens (`","` at 300..300, `"!"` at 650..650, `" ?"` at 900..900)
    // - Leading and mid-segment zero-duration standalone tokens (`" Oh"` 0..0, `" y"` 300..300)
    // - Special control tokens (`[_BEG_]`, `[_TT_45]`)
    let ojf_json = r#"{
        "result": { "language": "es" },
        "transcription": [
            {
                "offsets": { "from": 0, "to": 900 },
                "text": " Oh Zonda, y acción!",
                "tokens": [
                    { "text": "[_BEG_]", "offsets": { "from": 0, "to": 0 }, "p": 1.0 },
                    { "text": " Oh", "offsets": { "from": 0, "to": 0 }, "p": 0.90 },
                    { "text": " Z", "offsets": { "from": 0, "to": 120 }, "p": 0.98 },
                    { "text": "onda", "offsets": { "from": 120, "to": 300 }, "p": 0.97 },
                    { "text": ",", "offsets": { "from": 300, "to": 300 }, "p": 0.95 },
                    { "text": " y", "offsets": { "from": 300, "to": 300 }, "p": 0.88 },
                    { "text": " acc", "offsets": { "from": 300, "to": 500 }, "p": 0.96 },
                    { "text": "ión", "offsets": { "from": 500, "to": 650 }, "p": 0.99 },
                    { "text": "!", "offsets": { "from": 650, "to": 650 }, "p": 0.94 },
                    { "text": " ?", "offsets": { "from": 900, "to": 900 }, "p": 0.91 },
                    { "text": "[_TT_45]", "offsets": { "from": 900, "to": 900 }, "p": 1.0 }
                ]
            },
            {
                "offsets": { "from": 900, "to": 1200 },
                "text": " fin",
                "tokens": [
                    { "text": " fin", "offsets": { "from": 900, "to": 900 }, "p": 0.92 }
                ]
            }
        ]
    }"#;

    let doc = parse_whisper_output_bytes(
        ojf_json.as_bytes(),
        DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
        "es-419",
        "tr-es-419",
        Some("media-1"),
    )
    .expect("parse whisper.cpp BPE + zero-duration JSON");

    // Preserves full requested BCP-47 tag when tool echoes only primary subtag.
    assert_eq!(doc.language, "es-419");
    assert_eq!(doc.words.len(), 3);

    assert_eq!(doc.words[0].text, "Oh Zonda, y");
    assert_eq!(doc.words[0].start, Ticks::ZERO);
    assert_eq!(doc.words[0].end, Ticks::from_millis(300).expect("300ms"));

    assert_eq!(doc.words[1].text, "acción!?");
    assert_eq!(doc.words[1].start, Ticks::from_millis(300).expect("300ms"));
    assert_eq!(doc.words[1].end, Ticks::from_millis(650).expect("650ms"));

    // All-zero-duration second segment recovers span from valid segment offsets (900..1200ms).
    assert_eq!(doc.words[2].text, "fin");
    assert_eq!(doc.words[2].start, Ticks::from_millis(900).expect("900ms"));
    assert_eq!(doc.words[2].end, Ticks::from_millis(1200).expect("1200ms"));
    doc.validate().expect("assembled document must validate");

    // Different detected primary language overrides fallback as expected.
    let auto_detected = r#"{
        "result": { "language": "fr" },
        "transcription": [
            {
                "offsets": { "from": 0, "to": 500 },
                "text": " Bonjour",
                "tokens": [
                    { "text": " Bon", "offsets": { "from": 0, "to": 250 }, "p": 0.99 },
                    { "text": "jour", "offsets": { "from": 250, "to": 500 }, "p": 0.98 }
                ]
            }
        ]
    }"#;
    let fr_ca = parse_whisper_output_bytes(
        auto_detected.as_bytes(),
        DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
        "fr-CA",
        "tr-fr-ca",
        None,
    )
    .expect("fr-CA preserved");
    assert_eq!(fr_ca.language, "fr-CA");
    assert_eq!(fr_ca.words.len(), 1);
    assert_eq!(fr_ca.words[0].text, "Bonjour");

    let diff_lang = parse_whisper_output_bytes(
        auto_detected.as_bytes(),
        DEFAULT_MEDIA_TOOL_MAX_OUTPUT_BYTES,
        "en-US",
        "tr-auto-fr",
        None,
    )
    .expect("detected fr overrides en-US");
    assert_eq!(diff_lang.language, "fr");
}
