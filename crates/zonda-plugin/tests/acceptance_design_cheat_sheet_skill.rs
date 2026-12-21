//! Frozen acceptance tests for Issue #143 (`zonda-plugin` Design Cheat-Sheet Starter Skill):
//! - Bundled `design-cheat-sheet` Starter Skill loads by default (`SkillSource::Builtin`, enabled).
//! - Provides concrete composition recipes (grid/margin ratios, font-size-to-padding math, color
//!   contrast & hierarchy, card/slide structures) and explicit `inspect_layout_diagnostics` /
//!   `render_frame` self-fix workflow instructions.
//! - Generic BCP-47 localization (`en`, `es`, `es-AR` -> `es`, `fr-FR` -> `en`).
//! - Individually editable/overridable (global/project `.md`) and disableable (global/project state).

use std::fs;
use std::path::Path;

use tempfile::TempDir;
use zonda_doc::{Project, init_project_in_dir, save_project_dir};
use zonda_plugin::{
    BUILTIN_STARTER_SKILL_IDS, DEFAULT_MAX_SKILL_BYTES, GlobalSkillsState, PLUGINS_DIR_NAME,
    PluginRegistry, PluginWarningCode, SKILL_ID_DESIGN_CHEAT_SHEET, SKILLS_DIR_NAME, SkillSource,
    build_set_project_skill_enabled_transaction,
};

fn write_skill_md(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create skill parent dir");
    }
    fs::write(path, content).expect("write skill markdown");
}

fn apply_ext_tx(project: &mut Project, tx: &zonda_proto::Transaction) {
    for cmd in &tx.commands {
        if let zonda_proto::Command::SetProjectExt { namespace, value } = cmd {
            match value {
                Some(v) => {
                    project.ext.insert(namespace.clone(), v.clone());
                }
                None => {
                    project.ext.remove(namespace);
                }
            }
        }
    }
}

#[test]
fn design_cheat_sheet_starter_skill_loads_by_default_with_en_and_es_composition_recipes() {
    assert_eq!(SKILL_ID_DESIGN_CHEAT_SHEET, "design-cheat-sheet");
    assert!(
        BUILTIN_STARTER_SKILL_IDS.contains(&SKILL_ID_DESIGN_CHEAT_SHEET),
        "BUILTIN_STARTER_SKILL_IDS must include `{SKILL_ID_DESIGN_CHEAT_SHEET}`"
    );

    let registry = PluginRegistry::discover(None, None).expect("discover builtin plugins & skills");
    assert!(
        registry.warnings().is_empty(),
        "builtin discovery should emit zero warnings: {:?}",
        registry.warnings()
    );

    let resolved = registry
        .skill(SKILL_ID_DESIGN_CHEAT_SHEET)
        .expect("design-cheat-sheet starter skill must be discovered by default");
    assert_eq!(resolved.source, SkillSource::Builtin);
    assert!(resolved.enabled, "design-cheat-sheet must start enabled");
    assert!(registry.active_skill(SKILL_ID_DESIGN_CHEAT_SHEET).is_some());
    assert_eq!(resolved.path, None);
    assert!(!resolved.disabled_by_global);
    assert_eq!(resolved.disabled_by_project, None);
    assert!(
        resolved.skill.description.as_deref().is_some_and(|d| !d.trim().is_empty()),
        "design-cheat-sheet must carry a non-empty description"
    );

    let en = resolved.skill.for_locale("en");
    let es = resolved.skill.for_locale("es");
    let es_ar = resolved.skill.for_locale("es-AR");
    let fr_fallback = resolved.skill.for_locale("fr-FR");

    assert_eq!(en.locale, "en");
    assert_eq!(es.locale, "es");
    assert_eq!(es_ar.locale, "es");
    assert_eq!(fr_fallback.locale, "en");
    assert_eq!(es.body, es_ar.body);
    assert_eq!(en.body, fr_fallback.body);
    assert_ne!(
        en.body, es.body,
        "Spanish design-cheat-sheet must contain localized Spanish guidance"
    );
    assert_ne!(en.name, es.name, "Spanish skill title must be localized");

    // Verify EN concrete composition recipes & explicit diagnostic self-fix workflow.
    let en_lower = en.body.to_ascii_lowercase();
    assert!(
        en_lower.contains("grid") && en_lower.contains("margin"),
        "EN design-cheat-sheet must document grid and margin ratios:\n{}",
        en.body
    );
    assert!(
        en_lower.contains("padding") && (en_lower.contains("font") || en_lower.contains("type")),
        "EN design-cheat-sheet must document font-size-to-padding math:\n{}",
        en.body
    );
    assert!(
        en_lower.contains("contrast") && en_lower.contains("hierarchy"),
        "EN design-cheat-sheet must cover color contrast and visual hierarchy:\n{}",
        en.body
    );
    assert!(
        en_lower.contains("card") || en_lower.contains("slide"),
        "EN design-cheat-sheet must include card/slide layout structures:\n{}",
        en.body
    );
    assert!(
        en.body.contains("inspect_layout_diagnostics"),
        "EN design-cheat-sheet must instruct agents to run `inspect_layout_diagnostics`:\n{}",
        en.body
    );
    assert!(
        en.body.contains("render_frame"),
        "EN design-cheat-sheet must instruct agents to run `render_frame`:\n{}",
        en.body
    );
    assert!(
        en_lower.contains("overflow") && (en_lower.contains("safe") || en_lower.contains("title_safe")),
        "EN design-cheat-sheet must instruct agents to fix overflow and safe-zone defects before finishing:\n{}",
        en.body
    );

    // Verify ES variant also includes concrete workflow tool names and localized recipes.
    let es_lower = es.body.to_ascii_lowercase();
    assert!(
        es.body.contains("inspect_layout_diagnostics") && es.body.contains("render_frame"),
        "ES design-cheat-sheet must preserve canonical MCP tool names `inspect_layout_diagnostics` and `render_frame`:\n{}",
        es.body
    );
    assert!(
        es_lower.contains("contraste") && es_lower.contains("jerarquía"),
        "ES design-cheat-sheet must provide Spanish contrast & hierarchy guidance:\n{}",
        es.body
    );
    assert!(
        es_lower.contains("margen") || es_lower.contains("márgenes"),
        "ES design-cheat-sheet must provide Spanish margin guidance:\n{}",
        es.body
    );
}

#[test]
fn design_cheat_sheet_supports_global_and_project_overrides_and_disable_toggles() {
    let tmp = TempDir::new().expect("tempdir");
    let global_cfg = tmp.path().join("config");
    let (project_dir, mut project) =
        init_project_in_dir(&tmp.path().join("studio-proj"), "Studio", "2026-12-20T00:00:00Z")
            .expect("init project");

    // 1. Global disable removes `design-cheat-sheet` from active_skills().
    let mut global_state = GlobalSkillsState::empty();
    global_state
        .set_enabled(SKILL_ID_DESIGN_CHEAT_SHEET, false)
        .expect("disable globally");
    global_state.save(&global_cfg).expect("save global state");

    let reg_disabled = PluginRegistry::discover(Some(&global_cfg), Some(&project_dir))
        .expect("discover with global disable");
    assert!(
        !reg_disabled
            .skill(SKILL_ID_DESIGN_CHEAT_SHEET)
            .expect("skill listed")
            .enabled
    );
    assert!(reg_disabled.active_skill(SKILL_ID_DESIGN_CHEAT_SHEET).is_none());

    // 2. Per-project re-enable overrides global disable.
    let tx_enable = build_set_project_skill_enabled_transaction(
        &project,
        SKILL_ID_DESIGN_CHEAT_SHEET,
        true,
        true,
    )
    .expect("build re-enable tx");
    apply_ext_tx(&mut project, &tx_enable);
    save_project_dir(&project_dir, &project).expect("save project");

    let reg_reenabled = PluginRegistry::discover(Some(&global_cfg), Some(&project_dir))
        .expect("discover with project re-enable");
    assert!(
        reg_reenabled
            .active_skill(SKILL_ID_DESIGN_CHEAT_SHEET)
            .is_some(),
        "project override must re-enable globally disabled design-cheat-sheet"
    );

    // 3. Global `.md` override beats builtin, and project `.md` override beats global.
    write_skill_md(
        &global_cfg.join(SKILLS_DIR_NAME).join("design-cheat-sheet.md"),
        "---\nid: design-cheat-sheet\nname: Global Design Rules\n---\n\nGLOBAL-CHEAT-SHEET-CUSTOM: Always leave 12% margin.\n",
    );
    let reg_global_ov = PluginRegistry::discover(Some(&global_cfg), Some(&project_dir))
        .expect("discover global override");
    let global_ov = reg_global_ov
        .skill(SKILL_ID_DESIGN_CHEAT_SHEET)
        .expect("global override present");
    assert_eq!(global_ov.source, SkillSource::Global);
    assert!(global_ov.skill.body.contains("GLOBAL-CHEAT-SHEET-CUSTOM"));

    write_skill_md(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join(SKILLS_DIR_NAME)
            .join("design-cheat-sheet.md"),
        "---\nid: design-cheat-sheet\nname: Project Design Rules\n---\n\nPROJECT-CHEAT-SHEET-CUSTOM: 64px headline minimum.\n",
    );
    let reg_proj_ov = PluginRegistry::discover(Some(&global_cfg), Some(&project_dir))
        .expect("discover project override");
    let proj_ov = reg_proj_ov
        .skill(SKILL_ID_DESIGN_CHEAT_SHEET)
        .expect("project override present");
    assert_eq!(proj_ov.source, SkillSource::Project);
    assert!(proj_ov.skill.body.contains("PROJECT-CHEAT-SHEET-CUSTOM"));

    // 4. Adversarial: oversized project override emits SkillTooLarge warning and falls back safely.
    write_skill_md(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join(SKILLS_DIR_NAME)
            .join("design-cheat-sheet.md"),
        &format!(
            "---\nid: design-cheat-sheet\nname: Oversized\n---\n\n{}",
            "x".repeat(DEFAULT_MAX_SKILL_BYTES + 2048)
        ),
    );
    let reg_hostile = PluginRegistry::discover(Some(&global_cfg), Some(&project_dir))
        .expect("discover with hostile override");
    assert!(
        reg_hostile
            .warnings()
            .iter()
            .any(|w| w.code == PluginWarningCode::SkillTooLarge),
        "oversized design-cheat-sheet override must emit SkillTooLarge warning"
    );
    let fallback = reg_hostile
        .skill(SKILL_ID_DESIGN_CHEAT_SHEET)
        .expect("fallback skill must remain intact");
    assert_eq!(fallback.source, SkillSource::Global);
}
