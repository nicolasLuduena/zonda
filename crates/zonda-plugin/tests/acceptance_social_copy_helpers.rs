use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, CopyDoc, Deliverable, ExportFormat, Page, Project,
};
use zonda_plugin::{
    BUILTIN_SOCIAL_COPY_PLUGIN_ID, COPY_GUIDE_CAROUSEL_ID, COPY_GUIDE_LINKEDIN_ID,
    COPY_GUIDE_REELS_ID, COPY_GUIDE_SHORTS_ID, COPY_GUIDE_TIKTOK_ID, COPY_GUIDE_X_POST_ID,
    COPY_TEMPLATE_CAROUSEL_SLIDES_ID, COPY_TEMPLATE_LINKEDIN_POST_ID,
    COPY_TEMPLATE_REELS_CAPTION_ID, COPY_TEMPLATE_SHORTS_POST_ID, COPY_TEMPLATE_TIKTOK_HOOK_ID,
    CopyLimitStatus, CopyLintCode, CopyLintSeverity, CopyTemplateInstantiateOptions,
    DEFAULT_MAX_PLUGIN_MANIFEST_BYTES, DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH,
    PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, PlatformCopyGuide, PluginError,
    PluginRegistry, PluginSource, PluginWarningCode, SOCIAL_COPY_MANIFEST_FILE_NAME,
    SocialCopyManifest, count_graphemes, count_hashtags, detect_cta, measure_hook_graphemes,
};
use zonda_proto::Command;

fn write_json(path: &Path, json: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(path, json).expect("write json");
}

fn project_with_deliverable() -> Project {
    let mut project = Project::new("Social Copy Test", "2026-12-15T12:00:00Z").expect("project");
    project.compositions.insert(
        "comp-1".to_string(),
        Composition {
            id: "comp-1".to_string(),
            name: "Main".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 1080,
                    height: 1920,
                    background: ColorRgba::from_u8(16, 18, 22, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-1".to_string(),
        Deliverable {
            id: "deliv-1".to_string(),
            name: "Vertical Cut".to_string(),
            composition_id: "comp-1".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1920,
            copy_docs: Vec::new(),
        },
    );
    project
}

#[test]
fn discovers_builtin_social_copy_helpers_and_honors_global_and_project_local_precedence() {
    let builtin_only = PluginRegistry::discover(None, None).expect("discover builtins");
    assert!(
        builtin_only.warnings().is_empty(),
        "builtin discovery should emit zero warnings: {:?}",
        builtin_only.warnings()
    );

    for guide_id in [
        COPY_GUIDE_TIKTOK_ID,
        COPY_GUIDE_REELS_ID,
        COPY_GUIDE_SHORTS_ID,
        COPY_GUIDE_LINKEDIN_ID,
        COPY_GUIDE_CAROUSEL_ID,
        COPY_GUIDE_X_POST_ID,
    ] {
        let resolved = builtin_only
            .copy_guide(guide_id)
            .unwrap_or_else(|| panic!("expected built-in copy guide `{guide_id}`"));
        assert_eq!(resolved.source, PluginSource::BuiltIn);
        assert_eq!(resolved.plugin_id, BUILTIN_SOCIAL_COPY_PLUGIN_ID);
    }

    for template_id in [
        COPY_TEMPLATE_TIKTOK_HOOK_ID,
        COPY_TEMPLATE_REELS_CAPTION_ID,
        COPY_TEMPLATE_SHORTS_POST_ID,
        COPY_TEMPLATE_LINKEDIN_POST_ID,
        COPY_TEMPLATE_CAROUSEL_SLIDES_ID,
    ] {
        let resolved = builtin_only
            .copy_template(template_id)
            .unwrap_or_else(|| panic!("expected built-in copy template `{template_id}`"));
        assert_eq!(resolved.source, PluginSource::BuiltIn);
        assert_eq!(resolved.plugin_id, BUILTIN_SOCIAL_COPY_PLUGIN_ID);
        assert!(resolved.template.localized_bodies.contains_key("en"));
        assert!(resolved.template.localized_bodies.contains_key("es"));
    }

    let tmp = TempDir::new().expect("tempdir");
    let global_cfg = tmp.path().join("global-cfg");
    let project_dir = tmp.path().join("project");

    // Global tier overrides TikTok guide + template and adds a custom `threads` guide.
    write_json(
        &global_cfg
            .join(PLUGINS_DIR_NAME)
            .join("global-social-copy.json"),
        &format!(
            r##"{{
                "schema_version": {PLUGIN_MANIFEST_SCHEMA_VERSION},
                "id": "studio.global.social-copy",
                "name": "Global Social Copy Pack",
                "version": "1.1.0",
                "copy_guides": [
                    {{
                        "platform_id": "{COPY_GUIDE_TIKTOK_ID}",
                        "name": "Global TikTok Strict",
                        "max_graphemes": 500,
                        "warn_at_graphemes": 400,
                        "hook_max_graphemes": 80,
                        "max_hashtags": 4,
                        "recommend_cta": true
                    }},
                    {{
                        "platform_id": "threads",
                        "name": "Threads Post",
                        "max_graphemes": 500,
                        "warn_at_graphemes": 425,
                        "recommend_cta": false
                    }}
                ],
                "copy_templates": [
                    {{
                        "id": "{COPY_TEMPLATE_TIKTOK_HOOK_ID}",
                        "name": "Global TikTok Starter",
                        "platform_id": "{COPY_GUIDE_TIKTOK_ID}",
                        "kind": "hook",
                        "default_path": "docs/tiktok-global.md",
                        "default_body": "# Global Hook\n\nWatch until the end.\n"
                    }}
                ]
            }}"##
        ),
    );

    // Project-local tier overrides TikTok guide via `<project>/plugins/<pack>/social-copy.json`.
    write_json(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join("campaign-copy")
            .join(SOCIAL_COPY_MANIFEST_FILE_NAME),
        &format!(
            r##"{{
                "schema_version": {PLUGIN_MANIFEST_SCHEMA_VERSION},
                "id": "campaign.local.social-copy",
                "name": "Campaign Local Social Copy",
                "version": "2.0.0",
                "copy_guides": [
                    {{
                        "platform_id": "{COPY_GUIDE_TIKTOK_ID}",
                        "name": "Campaign TikTok Ultra-Short",
                        "max_graphemes": 150,
                        "warn_at_graphemes": 120,
                        "hook_max_graphemes": 60,
                        "max_hashtags": 3,
                        "recommend_cta": true
                    }}
                ],
                "copy_templates": [
                    {{
                        "id": "campaign-launch-es",
                        "name": "Lanzamiento de Campaña",
                        "platform_id": "{COPY_GUIDE_TIKTOK_ID}",
                        "kind": "caption",
                        "default_path": "docs/es/lanzamiento.md",
                        "default_body": "# Lanzamiento\n\n¡Ya llegó la nueva colección! 🚀\n\n## Llamada a la acción\nComenta tu favorito.\n",
                        "localized_bodies": {{
                            "es-AR": "# Lanzamiento AR\n\n¡Llegó la nueva colección a Córdoba! 🚀\n\n## Llamada a la acción\nContanos qué te pareció.\n"
                        }}
                    }}
                ]
            }}"##
        ),
    );

    let global_view =
        PluginRegistry::discover(Some(&global_cfg), None).expect("discover global view");
    assert!(global_view.warnings().is_empty());
    let g_tiktok = global_view
        .copy_guide(COPY_GUIDE_TIKTOK_ID)
        .expect("global tiktok");
    assert_eq!(g_tiktok.source, PluginSource::Global);
    assert_eq!(g_tiktok.guide.max_graphemes, 500);

    let merged = PluginRegistry::discover(Some(&global_cfg), Some(&project_dir))
        .expect("discover merged");
    assert!(
        merged.warnings().is_empty(),
        "valid manifests should emit zero warnings: {:?}",
        merged.warnings()
    );

    let p_tiktok = merged
        .copy_guide(COPY_GUIDE_TIKTOK_ID)
        .expect("project-local tiktok");
    assert_eq!(p_tiktok.source, PluginSource::ProjectLocal);
    assert_eq!(p_tiktok.guide.name, "Campaign TikTok Ultra-Short");
    assert_eq!(p_tiktok.guide.max_graphemes, 150);

    // Global sibling (`threads`) and global template override remain active, and built-in siblings stay intact.
    assert_eq!(
        merged.copy_guide("threads").expect("global threads").source,
        PluginSource::Global
    );
    assert_eq!(
        merged
            .copy_guide(COPY_GUIDE_LINKEDIN_ID)
            .expect("builtin linkedin")
            .source,
        PluginSource::BuiltIn
    );
    assert_eq!(
        merged
            .copy_template(COPY_TEMPLATE_TIKTOK_HOOK_ID)
            .expect("global tiktok template")
            .source,
        PluginSource::Global
    );
    assert_eq!(
        merged
            .copy_template("campaign-launch-es")
            .expect("project-local template")
            .source,
        PluginSource::ProjectLocal
    );
}

#[test]
fn evaluates_grapheme_limits_accurately_for_en_and_es_accents_combining_marks_and_emojis() {
    let guide = PlatformCopyGuide {
        platform_id: "test-short".to_string(),
        name: "Short Test Guide".to_string(),
        max_graphemes: 20,
        warn_at_graphemes: Some(16),
        hook_max_graphemes: Some(20),
        max_hashtags: Some(3),
        recommend_cta: false,
        notes: None,
    };

    // 1. English ASCII fixture strictly under warn threshold (12 graphemes, 12 bytes).
    let en_ok = "Launch day!!";
    assert_eq!(count_graphemes(en_ok), 12);
    let eval_en_ok = guide
        .evaluate("test.plugin", PluginSource::BuiltIn, en_ok)
        .expect("eval en ok");
    assert_eq!(eval_en_ok.grapheme_count, 12);
    assert_eq!(eval_en_ok.utf8_byte_count, 12);
    assert_eq!(eval_en_ok.limit, 20);
    assert_eq!(eval_en_ok.warn_at, 16);
    assert_eq!(eval_en_ok.remaining_count, 8);
    assert_eq!(eval_en_ok.overflow_count, 0);
    assert_eq!(eval_en_ok.status, CopyLimitStatus::Ok);
    assert!(eval_en_ok.diagnostics.is_empty());

    // 2. Spanish accents + inverted punctuation (`áéíóúñ¿¡`) + single & complex ZWJ/flag emojis:
    //    `¡áéíóúñ¿` (8 graphemes, 16 bytes)
    //  + ` `        (1 grapheme, 1 byte)
    //  + `e\u{0301}` (NFD combining acute: 1 grapheme, 3 bytes, 2 chars!)
    //  + `🚀`       (1 grapheme, 4 bytes)
    //  + `👨‍👩‍👧‍👦`   (ZWJ family emoji: 1 grapheme, 25 bytes, 7 chars!)
    //  + `🇦🇷`      (regional indicator flag: 1 grapheme, 8 bytes, 2 chars!)
    //  + `❤️`       (heart + VS16: 1 grapheme, 6 bytes, 2 chars!)
    //  + `!!`       (2 graphemes, 2 bytes)
    //  Total = 16 graphemes (exact `warn_at`), while UTF-8 byte length is 65!
    let es_warn = "¡áéíóúñ¿ e\u{0301}🚀👨\u{200d}👩\u{200d}👧\u{200d}👦🇦🇷❤️!!";
    assert_eq!(count_graphemes(es_warn), 16);
    assert!(es_warn.len() > 60, "multi-byte UTF-8 length should be > 60");
    let eval_es_warn = guide
        .evaluate("test.plugin", PluginSource::BuiltIn, es_warn)
        .expect("eval es warn");
    assert_eq!(eval_es_warn.grapheme_count, 16);
    assert_eq!(eval_es_warn.utf8_byte_count, es_warn.len());
    assert_eq!(eval_es_warn.limit, 20);
    assert_eq!(eval_es_warn.remaining_count, 4);
    assert_eq!(eval_es_warn.overflow_count, 0);
    assert_eq!(eval_es_warn.status, CopyLimitStatus::Warning);
    assert!(eval_es_warn.diagnostics.iter().any(|d| {
        d.code == CopyLintCode::CharacterLimitWarning && d.severity == CopyLintSeverity::Warning
    }));

    // 3. Exact limit boundary (`grapheme_count == 20`): 0 remaining, 0 overflow, Warning status.
    let es_exact = format!("{es_warn}ñáéí");
    assert_eq!(count_graphemes(&es_exact), 20);
    let eval_exact = guide
        .evaluate("test.plugin", PluginSource::BuiltIn, &es_exact)
        .expect("eval es exact");
    assert_eq!(eval_exact.grapheme_count, 20);
    assert_eq!(eval_exact.remaining_count, 0);
    assert_eq!(eval_exact.overflow_count, 0);
    assert_eq!(eval_exact.status, CopyLimitStatus::Warning);

    // 4. Overflow by 3 graphemes (Spanish + emoji): `remaining_count == 0`, `overflow_count == 3`, Overflow status.
    let es_overflow = format!("{es_exact}🔥¡¿");
    assert_eq!(count_graphemes(&es_overflow), 23);
    let eval_overflow = guide
        .evaluate("test.plugin", PluginSource::BuiltIn, &es_overflow)
        .expect("eval es overflow");
    assert_eq!(eval_overflow.grapheme_count, 23);
    assert_eq!(eval_overflow.remaining_count, 0);
    assert_eq!(eval_overflow.overflow_count, 3);
    assert_eq!(eval_overflow.status, CopyLimitStatus::Overflow);
    assert!(eval_overflow.diagnostics.iter().any(|d| {
        d.code == CopyLintCode::CharacterLimitOverflow && d.severity == CopyLintSeverity::Error
    }));
}

#[test]
fn copy_lint_checks_measure_hook_hashtags_and_cta_accurately_across_markdown_docs() {
    let registry = PluginRegistry::discover(None, None).expect("discover builtins");

    // Markdown headings (`# Title`, `## Hook`) and URL fragments (`#section`) must NOT count as hashtags,
    // while Unicode Spanish hashtags (`#diseño`, `#campaña`, `#acción2026`, `#edición`) DO count.
    let doc_with_lint_findings = concat!(
        "# TikTok Copy\n\n",
        "## Gancho\n",
        "¡Este gancho en español supera a propósito los cien grafemas permitidos antes del corte para disparar la advertencia del pliegue 🚀🔥!\n\n",
        "## Cuerpo\n",
        "Mira la referencia en https://example.com/guia#seccion y revisa los detalles.\n\n",
        "#diseño #campaña #acción2026 #edición #video #creación\n"
    );

    assert_eq!(count_hashtags(doc_with_lint_findings), 6);
    assert!(measure_hook_graphemes(doc_with_lint_findings) > 100);
    assert!(!detect_cta(doc_with_lint_findings));

    let eval = registry
        .evaluate_copy_guide(COPY_GUIDE_TIKTOK_ID, doc_with_lint_findings)
        .expect("evaluate tiktok guide");
    assert_eq!(eval.status, CopyLimitStatus::Ok);
    assert_eq!(eval.hashtag_count, 6);
    assert_eq!(eval.max_hashtags, Some(5));
    assert!(!eval.has_cta);
    assert!(eval
        .diagnostics
        .iter()
        .any(|d| d.code == CopyLintCode::HookExceedsFoldLimit));
    assert!(eval
        .diagnostics
        .iter()
        .any(|d| d.code == CopyLintCode::HashtagCountExceeded));
    assert!(eval
        .diagnostics
        .iter()
        .any(|d| d.code == CopyLintCode::MissingCta && d.severity == CopyLintSeverity::Info));

    // Built-in Spanish TikTok starter template passes all lint checks cleanly!
    let es_template = registry
        .copy_template(COPY_TEMPLATE_TIKTOK_HOOK_ID)
        .expect("builtin tiktok template");
    let es_body = es_template.template.resolve_body(Some("es"));
    let clean_eval = registry
        .evaluate_copy_guide(COPY_GUIDE_TIKTOK_ID, es_body)
        .expect("eval clean es template");
    assert_eq!(clean_eval.status, CopyLimitStatus::Ok);
    assert!(clean_eval.has_cta);
    assert_eq!(clean_eval.hashtag_count, 3);
    assert!(
        clean_eval.diagnostics.is_empty(),
        "built-in es starter template should have zero lint warnings: {:?}",
        clean_eval.diagnostics
    );
}

#[test]
fn instantiating_copy_template_emits_create_and_update_commands_without_mutating_project() {
    let registry = PluginRegistry::discover(None, None).expect("discover builtins");
    let mut project = project_with_deliverable();
    let before_json = project.to_json_pretty().expect("serialize before");

    // 1. New Copy Doc with regional BCP-47 tag (`es-419` falls back to `es` body).
    let mut opts_es = CopyTemplateInstantiateOptions::for_deliverable("deliv-1");
    opts_es.language = Some("es-419".to_string());
    opts_es.path = Some("docs/es/tiktok.md".to_string());

    let create_cmds = registry
        .instantiate_copy_template_commands(COPY_TEMPLATE_TIKTOK_HOOK_ID, &project, &opts_es)
        .expect("create commands");
    let create_tx = registry
        .build_instantiate_copy_template_transaction(
            COPY_TEMPLATE_TIKTOK_HOOK_ID,
            &project,
            &opts_es,
        )
        .expect("create transaction");
    create_tx.validate().expect("valid transaction");
    assert_eq!(create_tx.commands, create_cmds);

    // `zonda-plugin` must NEVER mutate `project` directly (ADR-0001).
    assert_eq!(project.to_json_pretty().expect("after"), before_json);

    match create_cmds.as_slice() {
        [Command::CreateCopyDoc {
            deliverable_id,
            copy_doc,
            content,
        }] => {
            assert_eq!(deliverable_id, "deliv-1");
            assert_eq!(copy_doc.id, COPY_TEMPLATE_TIKTOK_HOOK_ID);
            assert_eq!(copy_doc.path, "docs/es/tiktok.md");
            assert_eq!(copy_doc.language.as_deref(), Some("es-419"));
            assert!(content.contains("¡Deja de hacer scroll!"));
        }
        other => panic!("expected single CreateCopyDoc command, got {other:?}"),
    }

    // 2. Unknown BCP-47 locale (`fr-CA`) falls back deterministically to `default_body`.
    let mut opts_fr = CopyTemplateInstantiateOptions::for_deliverable("deliv-1");
    opts_fr.language = Some("fr-CA".to_string());
    let fr_cmds = registry
        .instantiate_copy_template_commands(COPY_TEMPLATE_TIKTOK_HOOK_ID, &project, &opts_fr)
        .expect("fr fallback");
    match fr_cmds.as_slice() {
        [Command::CreateCopyDoc { copy_doc, content, .. }] => {
            assert_eq!(copy_doc.language.as_deref(), Some("fr-CA"));
            assert!(content.contains("Stop scrolling"));
        }
        other => panic!("expected CreateCopyDoc, got {other:?}"),
    }

    // 3. When Copy Doc already exists on Deliverable:
    //    - `overwrite_existing = true` emits `Command::UpdateCopyDoc`.
    //    - `overwrite_existing = false` returns structured `PluginError::InvalidField`.
    project
        .deliverables
        .get_mut("deliv-1")
        .expect("deliverable")
        .copy_docs
        .push(CopyDoc {
            id: COPY_TEMPLATE_TIKTOK_HOOK_ID.to_string(),
            title: "Existing TikTok Copy".to_string(),
            path: "docs/es/tiktok.md".to_string(),
            language: Some("es".to_string()),
        });

    let update_cmds = registry
        .instantiate_copy_template_commands(COPY_TEMPLATE_TIKTOK_HOOK_ID, &project, &opts_es)
        .expect("update commands");
    match update_cmds.as_slice() {
        [Command::UpdateCopyDoc {
            deliverable_id,
            copy_doc_id,
            content,
        }] => {
            assert_eq!(deliverable_id, "deliv-1");
            assert_eq!(copy_doc_id, COPY_TEMPLATE_TIKTOK_HOOK_ID);
            assert!(content.contains("¡Deja de hacer scroll!"));
        }
        other => panic!("expected single UpdateCopyDoc command, got {other:?}"),
    }

    opts_es.overwrite_existing = false;
    let err = registry
        .instantiate_copy_template_commands(COPY_TEMPLATE_TIKTOK_HOOK_ID, &project, &opts_es)
        .expect_err("overwrite_existing=false should fail on existing Copy Doc");
    assert!(matches!(err, PluginError::InvalidField { .. }));
}

#[test]
fn reusing_same_template_across_multiple_deliverables_derives_unique_default_paths() {
    let registry = PluginRegistry::discover(None, None).expect("discover builtins");
    let mut project = project_with_deliverable();
    project.deliverables.insert(
        "deliv-2".to_string(),
        Deliverable {
            id: "deliv-2".to_string(),
            name: "Second Vertical Cut".to_string(),
            composition_id: "comp-1".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1920,
            copy_docs: Vec::new(),
        },
    );

    // 1. First Deliverable gets the template's canonical default_path (`docs/tiktok-caption.md`).
    let opts_1 = CopyTemplateInstantiateOptions::for_deliverable("deliv-1");
    let cmds_1 = registry
        .instantiate_copy_template_commands(COPY_TEMPLATE_TIKTOK_HOOK_ID, &project, &opts_1)
        .expect("instantiate on deliv-1");
    let doc_1 = match cmds_1.as_slice() {
        [Command::CreateCopyDoc { copy_doc, .. }] => {
            assert_eq!(copy_doc.path, "docs/tiktok-caption.md");
            copy_doc.clone()
        }
        other => panic!("expected CreateCopyDoc, got {other:?}"),
    };
    project
        .deliverables
        .get_mut("deliv-1")
        .expect("deliv-1")
        .copy_docs
        .push(doc_1);

    // 2. Second Deliverable with default options (`path: None`) derives a collision-free scoped path.
    let opts_2 = CopyTemplateInstantiateOptions::for_deliverable("deliv-2");
    let cmds_2 = registry
        .instantiate_copy_template_commands(COPY_TEMPLATE_TIKTOK_HOOK_ID, &project, &opts_2)
        .expect("instantiate on deliv-2");
    let doc_2 = match cmds_2.as_slice() {
        [Command::CreateCopyDoc { copy_doc, .. }] => {
            assert_eq!(copy_doc.path, "docs/deliv-2/tiktok-caption.md");
            copy_doc.clone()
        }
        other => panic!("expected CreateCopyDoc, got {other:?}"),
    };
    project
        .deliverables
        .get_mut("deliv-2")
        .expect("deliv-2")
        .copy_docs
        .push(doc_2);

    // 3. Re-instantiating the same template on `deliv-2` updates `deliv-2`'s doc cleanly.
    let mut opts_2_es = CopyTemplateInstantiateOptions::for_deliverable("deliv-2");
    opts_2_es.language = Some("es".to_string());
    let cmds_2_update = registry
        .instantiate_copy_template_commands(COPY_TEMPLATE_TIKTOK_HOOK_ID, &project, &opts_2_es)
        .expect("update on deliv-2");
    assert!(matches!(
        cmds_2_update.as_slice(),
        [Command::UpdateCopyDoc {
            deliverable_id,
            copy_doc_id,
            ..
        }] if deliverable_id == "deliv-2" && copy_doc_id == COPY_TEMPLATE_TIKTOK_HOOK_ID
    ));

    // 4. Occupied untracked path in `occupied_paths` triggers numeric suffix fallback.
    project.deliverables.insert(
        "deliv-3".to_string(),
        Deliverable {
            id: "deliv-3".to_string(),
            name: "Third Cut".to_string(),
            composition_id: "comp-1".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1920,
            copy_docs: Vec::new(),
        },
    );
    let mut opts_3 = CopyTemplateInstantiateOptions::for_deliverable("deliv-3");
    opts_3
        .occupied_paths
        .insert("docs/deliv-3/tiktok-caption.md".to_string());
    let cmds_3 = registry
        .instantiate_copy_template_commands(COPY_TEMPLATE_TIKTOK_HOOK_ID, &project, &opts_3)
        .expect("instantiate on deliv-3 with occupied scoped path");
    match cmds_3.as_slice() {
        [Command::CreateCopyDoc { copy_doc, .. }] => {
            assert_eq!(copy_doc.path, "docs/deliv-3/tiktok-caption-2.md");
        }
        other => panic!("expected CreateCopyDoc, got {other:?}"),
    }
}

#[test]
fn rejects_untrusted_oversized_deep_traversing_and_invalid_social_copy_manifests() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("project");
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);
    fs::create_dir_all(&plugins_dir).expect("create plugins dir");

    // 1. Oversized manifest (> 256 KiB).
    write_json(
        &plugins_dir
            .join("oversized")
            .join(SOCIAL_COPY_MANIFEST_FILE_NAME),
        &format!(
            r#"{{"schema_version":1,"id":"big.copy","name":"Big","version":"1.0.0","copy_guides":[{{"platform_id":"big","name":"Big","max_graphemes":100,"notes":"{}"}}]}}"#,
            "a".repeat(DEFAULT_MAX_PLUGIN_MANIFEST_BYTES + 1024)
        ),
    );

    // 2. Excessively nested JSON (> 32 depth).
    let deep = DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH + 10;
    write_json(
        &plugins_dir
            .join("deep")
            .join(SOCIAL_COPY_MANIFEST_FILE_NAME),
        &format!("{}{}", "{".repeat(deep), "}".repeat(deep)),
    );

    // 3. Malformed JSON.
    write_json(
        &plugins_dir
            .join("malformed")
            .join(SOCIAL_COPY_MANIFEST_FILE_NAME),
        "{not valid json",
    );

    // 4. Path traversal in template `default_path`.
    write_json(
        &plugins_dir.join("traversal-copy.json"),
        r#"{
            "schema_version": 1,
            "id": "evil.traversal",
            "name": "Evil Traversal",
            "version": "1.0.0",
            "copy_templates": [
                {
                    "id": "evil-tpl",
                    "name": "Evil Template",
                    "platform_id": "tiktok",
                    "kind": "caption",
                    "default_path": "docs/../../etc/passwd.md",
                    "default_body": "pwn"
                }
            ]
        }"#,
    );

    // 5. Invalid bounds (`warn_at_graphemes > max_graphemes`) and invalid BCP-47 locale tag.
    write_json(
        &plugins_dir.join("bad-bounds.json"),
        r#"{
            "schema_version": 1,
            "id": "bad.bounds",
            "name": "Bad Bounds",
            "version": "1.0.0",
            "copy_guides": [
                {
                    "platform_id": "broken-limit",
                    "name": "Broken",
                    "max_graphemes": 50,
                    "warn_at_graphemes": 100
                }
            ]
        }"#,
    );

    let err_empty = SocialCopyManifest::from_json_str(
        r#"{"schema_version":1,"id":"empty.pack","name":"Empty","version":"1.0.0"}"#,
    )
    .expect_err("empty social copy manifest must fail");
    assert!(matches!(err_empty, PluginError::InvalidField { .. }));

    let err_locale = SocialCopyManifest::from_json_str(
        r#"{
            "schema_version": 1,
            "id": "bad.locale",
            "name": "Bad Locale",
            "version": "1.0.0",
            "copy_templates": [
                {
                    "id": "bad-loc-tpl",
                    "name": "Bad Locale",
                    "platform_id": "tiktok",
                    "kind": "caption",
                    "default_path": "docs/ok.md",
                    "default_body": "Hello",
                    "localized_bodies": {
                        "not a valid tag!": "Bonjour"
                    }
                }
            ]
        }"#,
    )
    .expect_err("invalid BCP-47 locale tag must fail");
    assert!(matches!(err_locale, PluginError::InvalidField { .. }));

    // 6. Symlink escaping `<project>/plugins/` directory.
    #[cfg(unix)]
    {
        let outside = tmp.path().join("outside-social-copy.json");
        write_json(
            &outside,
            r#"{
                "schema_version": 1,
                "id": "escaped.pack",
                "name": "Escaped",
                "version": "1.0.0",
                "copy_guides": [
                    {
                        "platform_id": "escaped-platform",
                        "name": "Escaped",
                        "max_graphemes": 100
                    }
                ]
            }"#,
        );
        std::os::unix::fs::symlink(&outside, plugins_dir.join("symlink-escape.json"))
            .expect("create escaping symlink");
    }

    let registry = PluginRegistry::discover(None, Some(&project_dir))
        .expect("discovery must survive hostile manifests without panicking");
    let codes: Vec<PluginWarningCode> = registry.warnings().iter().map(|w| w.code).collect();
    assert!(codes.contains(&PluginWarningCode::ManifestTooLarge));
    assert!(codes.contains(&PluginWarningCode::NestingTooDeep));
    assert!(codes.contains(&PluginWarningCode::MalformedManifest));
    assert!(codes.contains(&PluginWarningCode::PathTraversal));
    assert!(codes.contains(&PluginWarningCode::InvalidManifest));

    // None of the hostile guides/templates leaked into active registry, while built-ins remain healthy.
    assert!(registry.copy_guide("big").is_none());
    assert!(registry.copy_guide("broken-limit").is_none());
    assert!(registry.copy_guide("escaped-platform").is_none());
    assert!(registry.copy_template("evil-tpl").is_none());
    assert!(registry.copy_guide(COPY_GUIDE_TIKTOK_ID).is_some());
}

#[test]
fn zonda_doc_core_remains_free_of_social_platform_copy_concepts() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let doc_src_dir = manifest_dir
        .parent()
        .expect("crates dir")
        .join("zonda-doc")
        .join("src");

    let forbidden = [
        "tiktok",
        "instagram",
        "youtube_shorts",
        "linkedin",
        "social_copy",
        "copy_guide",
        "hashtag",
        "character_limit",
    ];

    let mut stack = vec![doc_src_dir];
    let mut checked = BTreeMap::new();
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("read zonda-doc/src") {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                let source = fs::read_to_string(&path).expect("read rs").to_lowercase();
                for token in forbidden {
                    assert!(
                        !source.contains(token),
                        "zonda-doc Core file {} leaked forbidden social-platform concept `{token}`",
                        path.display()
                    );
                }
                checked.insert(path, true);
            }
        }
    }
    assert!(
        !checked.is_empty(),
        "expected to inspect zonda-doc/src Rust files"
    );
}
