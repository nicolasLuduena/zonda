use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{Project, init_project_in_dir, save_project_dir};
use zonda_plugin::{
    BUILTIN_STARTER_SKILL_IDS, DEFAULT_MAX_SKILL_BYTES, GlobalSkillsState, MarkdownSkill,
    PLUGINS_DIR_NAME, PluginError, PluginParseLimits, PluginRegistry, PluginWarningCode,
    ProjectSkillsExt, SKILL_ID_AD_VARIANT_MATRIX, SKILL_ID_DESIGN_CHEAT_SHEET,
    SKILL_ID_HOOK_WRITER, SKILL_ID_REPURPOSER, SKILL_ID_VISUAL_BRAND_QA, SKILLS_DIR_NAME,
    SKILLS_EXT_NAMESPACE, SKILLS_STATE_FILE_NAME,
    SkillSource, build_set_project_skill_enabled_transaction, read_project_skills_ext,
};

fn write_skill_md(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create skill parent dir");
    }
    fs::write(path, content).expect("write skill markdown");
}

#[test]
fn discovers_four_builtin_starter_skills_in_en_and_es_with_provenance() {
    let registry = PluginRegistry::discover(None, None).expect("discover builtins");
    assert!(
        registry.warnings().is_empty(),
        "builtin skill discovery should emit zero warnings: {:?}",
        registry.warnings()
    );

    let all_skills = registry.skills();
    assert_eq!(all_skills.len(), 5);
    assert_eq!(registry.active_skills().len(), 5);

    for expected_id in BUILTIN_STARTER_SKILL_IDS {
        let resolved = registry
            .skill(expected_id)
            .unwrap_or_else(|| panic!("missing builtin starter skill `{expected_id}`"));
        assert_eq!(resolved.source, SkillSource::Builtin);
        assert!(resolved.enabled, "starter skill `{expected_id}` starts enabled");
        assert_eq!(resolved.path, None);
        assert!(!resolved.disabled_by_global);
        assert_eq!(resolved.disabled_by_project, None);
        assert!(!resolved.skill.name.trim().is_empty());
        assert!(!resolved.skill.body.trim().is_empty());

        // Serialized provenance must use canonical `builtin` tag.
        let json_val = serde_json::to_value(resolved).expect("serialize resolved skill");
        assert_eq!(json_val["source"], "builtin");
        assert_eq!(json_val["enabled"], true);

        // Generic BCP-47 locale resolution returns bundled `en` and `es` content, falling back to `en`.
        let en = resolved.skill.for_locale("en");
        let es = resolved.skill.for_locale("es");
        let es_ar = resolved.skill.for_locale("es-AR");
        let fr_fallback = resolved.skill.for_locale("fr-FR");

        assert_eq!(en.locale, "en");
        assert_eq!(es.locale, "es");
        assert_eq!(es_ar.locale, "es");
        assert_eq!(fr_fallback.locale, "en");
        assert!(!en.body.trim().is_empty());
        assert!(!es.body.trim().is_empty());
        assert_ne!(
            en.body, es.body,
            "bundled `es` starter skill `{expected_id}` must provide localized Spanish guidance"
        );
        assert_eq!(es.body, es_ar.body);
        assert_eq!(en.body, fr_fallback.body);
    }

    assert!(registry.skill(SKILL_ID_HOOK_WRITER).is_some());
    assert!(registry.skill(SKILL_ID_REPURPOSER).is_some());
    assert!(registry.skill(SKILL_ID_AD_VARIANT_MATRIX).is_some());
    assert!(registry.skill(SKILL_ID_VISUAL_BRAND_QA).is_some());
    assert!(registry.skill(SKILL_ID_DESIGN_CHEAT_SHEET).is_some());
}

#[test]
fn skill_precedence_project_overrides_global_overrides_builtin() {
    let tmp = TempDir::new().expect("tempdir");
    let global_cfg = tmp.path().join("global-config");
    let project_dir = tmp.path().join("my-project");

    // Global overrides `hook-writer` and adds a custom global skill under `<config>/skills/*.md`.
    write_skill_md(
        &global_cfg.join(SKILLS_DIR_NAME).join("hook-writer.md"),
        "---\nid: hook-writer\nname: Global Hook Writer\ndescription: Global user hook templates\nversion: 1.0.0\ntags: [hooks, global]\n---\n\n# Global Hook Writer\n\nAlways open with a 5-word curiosity gap.\n",
    );
    write_skill_md(
        &global_cfg.join(SKILLS_DIR_NAME).join("global-cta.md"),
        "# Global CTA Helper\n\nWrite crisp calls to action.\n",
    );

    let global_only = PluginRegistry::discover(Some(&global_cfg), Some(&project_dir))
        .expect("discover global skills");
    assert!(global_only.warnings().is_empty());

    let global_hw = global_only
        .skill(SKILL_ID_HOOK_WRITER)
        .expect("hook-writer present");
    assert_eq!(global_hw.source, SkillSource::Global);
    assert_eq!(global_hw.skill.name, "Global Hook Writer");
    assert!(global_hw.skill.body.contains("5-word curiosity gap"));
    // Single-file override applies across any requested locale rather than reverting to builtin `es`.
    assert!(
        global_hw
            .skill
            .for_locale("es")
            .body
            .contains("5-word curiosity gap")
    );
    assert_eq!(
        serde_json::to_value(global_hw).expect("serialize")["source"],
        "global"
    );

    let global_cta = global_only.skill("global-cta").expect("global-cta present");
    assert_eq!(global_cta.source, SkillSource::Global);
    assert_eq!(global_cta.skill.name, "Global CTA Helper");

    assert_eq!(
        global_only
            .skill(SKILL_ID_REPURPOSER)
            .expect("repurposer stays builtin")
            .source,
        SkillSource::Builtin
    );

    // Project overrides `hook-writer` under `<project>/plugins/skills/*.md` and adds a project skill.
    write_skill_md(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join(SKILLS_DIR_NAME)
            .join("hook-writer.md"),
        "---\nid: hook-writer\nname: Project Hook Writer\ndescription: Campaign-specific hooks\nversion: 2.0.0\n---\n\n# Project Hook Writer\n\nLead with customer proof from our Q4 launch.\n",
    );
    write_skill_md(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join(SKILLS_DIR_NAME)
            .join("launch-qa.md"),
        "---\nid: launch-qa\nname: Launch QA\n---\n\nCheck Q4 pricing table.\n",
    );

    let merged = PluginRegistry::discover(Some(&global_cfg), Some(&project_dir))
        .expect("discover merged skills");
    assert!(merged.warnings().is_empty());

    let proj_hw = merged
        .skill(SKILL_ID_HOOK_WRITER)
        .expect("hook-writer overridden by project");
    assert_eq!(proj_hw.source, SkillSource::Project);
    assert_eq!(proj_hw.skill.name, "Project Hook Writer");
    assert!(proj_hw.skill.body.contains("Q4 launch"));
    assert_eq!(
        serde_json::to_value(proj_hw).expect("serialize")["source"],
        "project"
    );

    assert_eq!(
        merged.skill("global-cta").expect("global-cta kept").source,
        SkillSource::Global
    );
    assert_eq!(
        merged
            .skill("launch-qa")
            .expect("launch-qa present")
            .source,
        SkillSource::Project
    );
    assert_eq!(
        merged
            .skill(SKILL_ID_VISUAL_BRAND_QA)
            .expect("visual-brand-qa stays builtin")
            .source,
        SkillSource::Builtin
    );
}

#[test]
fn persisted_global_and_project_disable_flags_control_active_skills() {
    let tmp = TempDir::new().expect("tempdir");
    let global_cfg = tmp.path().join("config");
    let (project_dir, mut project) =
        init_project_in_dir(&tmp.path().join("campaign"), "Campaign", "2026-12-15T00:00:00Z")
            .expect("init project");

    // 1. Disable `hook-writer` and `repurposer` globally in `<config>/skills-state.json`.
    let mut global_state = GlobalSkillsState::empty();
    global_state
        .set_enabled(SKILL_ID_HOOK_WRITER, false)
        .expect("disable hook-writer");
    global_state
        .set_enabled(SKILL_ID_REPURPOSER, false)
        .expect("disable repurposer");
    let saved_path = global_state
        .save(&global_cfg)
        .expect("save skills-state.json");
    assert_eq!(
        saved_path.file_name().and_then(|n| n.to_str()),
        Some(SKILLS_STATE_FILE_NAME)
    );

    let reloaded_state = GlobalSkillsState::load(&global_cfg).expect("reload skills-state.json");
    assert_eq!(reloaded_state, global_state);

    let reg_global = PluginRegistry::discover(Some(&global_cfg), Some(&project_dir))
        .expect("discover with global disable state");
    assert!(!reg_global.skill(SKILL_ID_HOOK_WRITER).expect("hw").enabled);
    assert!(reg_global.active_skill(SKILL_ID_HOOK_WRITER).is_none());
    assert!(!reg_global.skill(SKILL_ID_REPURPOSER).expect("rep").enabled);
    assert!(reg_global.active_skill(SKILL_ID_REPURPOSER).is_none());
    assert!(
        reg_global
            .active_skill(SKILL_ID_AD_VARIANT_MATRIX)
            .is_some()
    );
    assert!(reg_global.active_skill(SKILL_ID_VISUAL_BRAND_QA).is_some());
    assert!(reg_global.active_skill(SKILL_ID_DESIGN_CHEAT_SHEET).is_some());
    assert_eq!(reg_global.active_skills().len(), 3);

    // 2. Per-project override in `zonda.json` `ext["zonda.skills"].disabled` disables `visual-brand-qa`
    //    and explicitly re-enables `repurposer` without mutating global state.
    let tx_disable = build_set_project_skill_enabled_transaction(
        &project,
        SKILL_ID_VISUAL_BRAND_QA,
        false,
        false,
    )
    .expect("build project disable tx");
    tx_disable.validate().expect("validate tx");
    apply_ext_tx_to_project(&mut project, &tx_disable);

    let tx_enable =
        build_set_project_skill_enabled_transaction(&project, SKILL_ID_REPURPOSER, true, true)
            .expect("build project re-enable tx");
    tx_enable.validate().expect("validate tx");
    apply_ext_tx_to_project(&mut project, &tx_enable);

    let ext: ProjectSkillsExt = read_project_skills_ext(&project)
        .expect("read project skills ext")
        .expect("ext present");
    assert!(ext.disabled.contains(SKILL_ID_VISUAL_BRAND_QA));
    assert!(ext.enabled.contains(SKILL_ID_REPURPOSER));
    assert!(project.ext.contains_key(SKILLS_EXT_NAMESPACE));

    let _ = save_project_dir(&project_dir, &project).expect("save zonda.json");

    let reg_proj = PluginRegistry::discover(Some(&global_cfg), Some(&project_dir))
        .expect("discover with global + project state");
    assert!(
        !reg_proj
            .skill(SKILL_ID_HOOK_WRITER)
            .expect("hw still disabled globally")
            .enabled
    );
    assert!(
        reg_proj
            .skill(SKILL_ID_REPURPOSER)
            .expect("repurposer re-enabled in project")
            .enabled
    );
    assert!(
        !reg_proj
            .skill(SKILL_ID_VISUAL_BRAND_QA)
            .expect("visual-brand-qa disabled in project")
            .enabled
    );
    assert!(
        reg_proj
            .skill(SKILL_ID_AD_VARIANT_MATRIX)
            .expect("ad-variant-matrix enabled")
            .enabled
    );

    let active_ids: Vec<&str> = reg_proj
        .active_skills()
        .iter()
        .map(|s| s.skill.id.as_str())
        .collect();
    assert_eq!(
        active_ids,
        vec![
            SKILL_ID_AD_VARIANT_MATRIX,
            SKILL_ID_DESIGN_CHEAT_SHEET,
            SKILL_ID_REPURPOSER
        ]
    );
}

#[test]
fn adversarial_oversized_malformed_and_path_traversing_skills_emit_warnings_never_panic() {
    let tmp = TempDir::new().expect("tempdir");
    let project_dir = tmp.path().join("hostile-project");
    let skills_dir = project_dir.join(PLUGINS_DIR_NAME).join(SKILLS_DIR_NAME);
    fs::create_dir_all(&skills_dir).expect("create skills dir");

    // 1. Oversized skill markdown (> DEFAULT_MAX_SKILL_BYTES)
    let oversized_body = format!("# Huge Skill\n\n{}", "a".repeat(DEFAULT_MAX_SKILL_BYTES + 2048));
    write_skill_md(&skills_dir.join("01-oversized.md"), &oversized_body);
    let direct_oversize = MarkdownSkill::parse_bytes(
        oversized_body.as_bytes(),
        Some("oversized"),
        DEFAULT_MAX_SKILL_BYTES,
    );
    assert!(
        matches!(direct_oversize, Err(PluginError::SkillTooLarge { .. })),
        "expected SkillTooLarge, got {direct_oversize:?}"
    );

    // 2. Unclosed frontmatter
    write_skill_md(
        &skills_dir.join("02-unclosed.md"),
        "---\nid: broken\nname: Broken\n# Never closed",
    );

    // 3. Invalid UTF-8 bytes
    fs::write(skills_dir.join("03-bad-utf8.md"), [0xff, 0xfe, 0x00, 0x80]).expect("write bad utf8");

    // 4. Path-traversing skill ID in frontmatter
    write_skill_md(
        &skills_dir.join("04-traversal-id.md"),
        "---\nid: ../escape-skill\nname: Bad Skill\n---\n\nBody.\n",
    );

    // 5. Symlink escaping skills/ directory (Unix)
    #[cfg(unix)]
    {
        let outside = tmp.path().join("outside-secret.md");
        write_skill_md(
            &outside,
            "---\nid: escaped-skill\nname: Escaped\n---\n\nShould never load.\n",
        );
        std::os::unix::fs::symlink(&outside, skills_dir.join("05-symlink-escape.md"))
            .expect("create symlink escape");
    }

    // 6. Valid sibling skill must STILL load cleanly alongside all hostile files.
    write_skill_md(
        &skills_dir.join("06-good-sibling.md"),
        "---\nid: good-sibling\nname: Good Sibling\n---\n\nKeep copy concise.\n",
    );

    let registry = PluginRegistry::discover_with_limits(
        None,
        Some(&project_dir),
        PluginParseLimits::default(),
    )
    .expect("discovery must succeed with structured warnings");

    assert!(registry.skill("good-sibling").is_some());
    assert!(registry.skill("escaped-skill").is_none());
    assert!(registry.skill("../escape-skill").is_none());
    assert!(
        registry.skill(SKILL_ID_HOOK_WRITER).is_some(),
        "builtins remain intact despite hostile project skills"
    );

    let codes: Vec<PluginWarningCode> = registry.warnings().iter().map(|w| w.code).collect();
    assert!(
        codes.contains(&PluginWarningCode::SkillTooLarge),
        "missing SkillTooLarge warning in {codes:?}"
    );
    assert!(
        codes.contains(&PluginWarningCode::MalformedSkill),
        "missing MalformedSkill warning in {codes:?}"
    );
    assert!(
        codes.contains(&PluginWarningCode::InvalidSkill),
        "missing InvalidSkill warning in {codes:?}"
    );
    #[cfg(unix)]
    assert!(
        codes.contains(&PluginWarningCode::PathTraversal),
        "missing PathTraversal warning in {codes:?}"
    );
}

fn apply_ext_tx_to_project(project: &mut Project, tx: &zonda_proto::Transaction) {
    for cmd in &tx.commands {
        match cmd {
            zonda_proto::Command::SetProjectExt { namespace, value } => match value {
                Some(v) => {
                    project.ext.insert(namespace.clone(), v.clone());
                }
                None => {
                    project.ext.remove(namespace);
                }
            },
            other => panic!("unexpected command in skills ext transaction: {other:?}"),
        }
    }
}
