use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use zonda_acp::{
    ActiveWorkspaceContext, BrandTokenEntry, ContextSkillSource, InjectedBrandKitInput,
    InjectedSkillInput, RenderedSessionContext, SessionContextInput, SessionContextLimits,
};
use zonda_doc::{
    ColorRgba, CompositionKind, LayerKind, Project, VariableValue, validate_bcp47_language_tag,
};
use zonda_plugin::{
    BRAND_KIT_EXT_NAMESPACE, BRAND_KIT_LOGO_VARIABLE_ID, BRAND_KIT_VOICE_NOTES_VARIABLE_ID,
    PluginRegistry, SkillSource, read_applied_brand_kit,
};

use crate::error::DaemonError;

/// Canonical `Project.ext` namespace storing a Project's explicit BCP-47 locale tag
/// (either a JSON string like `"es"` / `"es-419"` or an object `{ "locale": "es" }`).
pub const PROJECT_LOCALE_EXT_NAMESPACE: &str = "zonda.locale";

/// Default fallback BCP-47 locale when a Project carries no explicit or document-level language tag.
pub const DEFAULT_PROJECT_LOCALE: &str = "en";

/// Resolves a Project's effective BCP-47 language tag generically (zero hardcoded language enums):
///
/// 1. Explicit `Project.ext["zonda.locale"]` (string or `{ "locale" | "language": "..." }`).
/// 2. First valid BCP-47 `language` on an attached Deliverable Copy Doc.
/// 3. First valid BCP-47 `language` on a static Composition text Layer.
/// 4. First valid BCP-47 `language` on a registered Project TranscriptAsset.
/// 5. Fallback `"en"`.
pub fn resolve_project_locale(project: &Project) -> String {
    if let Some(ext_val) = project.ext.get(PROJECT_LOCALE_EXT_NAMESPACE)
        && let Some(tag) = extract_valid_locale_from_ext(ext_val)
    {
        return tag;
    }

    for deliverable in project.deliverables.values() {
        for doc in &deliverable.copy_docs {
            if let Some(lang) = doc.language.as_deref()
                && let Some(valid) = normalize_valid_bcp47(lang)
            {
                return valid;
            }
        }
    }

    for composition in project.compositions.values() {
        if let CompositionKind::Static { pages } = &composition.body {
            for page in pages {
                for layer in &page.layers {
                    if let LayerKind::Text { language, .. } = &layer.content
                        && let Some(valid) = normalize_valid_bcp47(language)
                    {
                        return valid;
                    }
                }
            }
        }
    }

    for transcript in project.transcripts.values() {
        if let Some(valid) = normalize_valid_bcp47(&transcript.language) {
            return valid;
        }
    }

    DEFAULT_PROJECT_LOCALE.to_string()
}

/// Assembles a bounded, deterministic ACP [`RenderedSessionContext`] for `project` using the
/// active (non-disabled) Markdown Skills from `registry`, the active Brand Kit's voice notes and
/// bound Core Variable tokens, and the Project's generic BCP-47 locale tag.
pub fn assemble_project_session_context(
    project: &Project,
    registry: &PluginRegistry,
    limits: SessionContextLimits,
) -> Result<RenderedSessionContext, DaemonError> {
    assemble_project_session_context_with_workspace(project, registry, limits, None)
}

/// Assembles a bounded, deterministic ACP [`RenderedSessionContext`] for `project`, including
/// optional live `workspace_context` selection/playhead metadata. Invalid workspace context
/// (negative ticks, partial or inverted ranges) surfaces [`zonda_acp::AcpError::InvalidContext`]
/// through [`DaemonError::Acp`].
pub fn assemble_project_session_context_with_workspace(
    project: &Project,
    registry: &PluginRegistry,
    limits: SessionContextLimits,
    workspace_context: Option<&ActiveWorkspaceContext>,
) -> Result<RenderedSessionContext, DaemonError> {
    let locale = resolve_project_locale(project);
    let brand_kit = resolve_active_brand_kit_input(project, registry);

    let mut skills = Vec::new();
    for resolved in registry.active_skills() {
        let localized = resolved.with_locale(&locale);
        let source = match localized.source {
            SkillSource::Builtin => ContextSkillSource::Builtin,
            SkillSource::Global => ContextSkillSource::Global,
            SkillSource::Project => ContextSkillSource::Project,
        };
        let skill_locale = localized
            .skill
            .locale
            .as_deref()
            .and_then(normalize_valid_bcp47)
            .unwrap_or_else(|| locale.clone());

        skills.push(InjectedSkillInput {
            id: localized.skill.id,
            name: localized.skill.name,
            source,
            locale: skill_locale,
            description: localized.skill.description,
            body: localized.skill.body,
        });
    }

    let input = SessionContextInput {
        project_title: project.title.clone(),
        locale,
        brand_kit,
        skills,
        workspace_context: workspace_context.cloned(),
    };
    let rendered = RenderedSessionContext::assemble(input, limits)?;
    Ok(rendered)
}

/// Host helper returning the deterministic `zonda_proto::Command` JSON Schema payload exposed by
/// the MCP `describe_commands` tool.
pub fn describe_commands_payload(filter: Option<&str>) -> Value {
    zonda_proto::command_json_schema(filter)
}

fn extract_valid_locale_from_ext(value: &Value) -> Option<String> {
    match value {
        Value::String(raw) => normalize_valid_bcp47(raw),
        Value::Object(map) => {
            if let Some(raw) = map.get("locale").and_then(Value::as_str)
                && let Some(valid) = normalize_valid_bcp47(raw)
            {
                return Some(valid);
            }
            if let Some(raw) = map.get("language").and_then(Value::as_str)
                && let Some(valid) = normalize_valid_bcp47(raw)
            {
                return Some(valid);
            }
            None
        }
        _ => None,
    }
}

fn normalize_valid_bcp47(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if validate_bcp47_language_tag(trimmed).is_ok() {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn resolve_active_brand_kit_input(
    project: &Project,
    registry: &PluginRegistry,
) -> Option<InjectedBrandKitInput> {
    let applied = match read_applied_brand_kit(project) {
        Ok(Some(meta)) => meta,
        Ok(None) | Err(_) => return None,
    };

    let reloaded = registry.brand_kit(&applied.brand_kit_id);
    let manifest_opt = reloaded.map(|r| &r.brand_kit);

    let name = manifest_opt
        .map(|m| m.name.clone())
        .unwrap_or_else(|| applied.name.clone());
    let version = manifest_opt
        .map(|m| m.version.clone())
        .unwrap_or_else(|| applied.version.clone());
    let plugin_id = reloaded
        .map(|r| r.plugin_id.clone())
        .unwrap_or_else(|| applied.plugin_id.clone());

    let mut tokens: BTreeMap<String, BrandTokenEntry> = BTreeMap::new();

    // Palette color tokens (`color.<key>`): prefer live Core Variable if customized away from
    // `applied`, otherwise reflect reloaded manifest values after `reload_plugins`.
    let palette_src = manifest_opt
        .map(|m| &m.palette)
        .unwrap_or(&applied.palette);
    for (key, manifest_color) in palette_src {
        let var_id = format!("color.{key}");
        let effective_color = match project.variable(&var_id).map(|v| &v.value) {
            Some(VariableValue::Color(live))
                if applied.palette.get(key).is_some_and(|orig| orig != live) =>
            {
                *live
            }
            _ => *manifest_color,
        };
        tokens.insert(
            var_id.clone(),
            BrandTokenEntry {
                variable_id: var_id,
                kind: "color".to_string(),
                value: format_color_hex(effective_color),
            },
        );
    }

    // Typography font-family tokens (`font.<key>`).
    let typography_src = manifest_opt
        .map(|m| &m.typography)
        .unwrap_or(&applied.typography);
    for (key, manifest_font) in typography_src {
        let var_id = format!("font.{key}");
        let effective_font = match project.variable(&var_id).map(|v| &v.value) {
            Some(VariableValue::Font(live))
                if applied
                    .typography
                    .get(key)
                    .is_some_and(|orig| orig != live) =>
            {
                live.clone()
            }
            _ => manifest_font.clone(),
        };
        tokens.insert(
            var_id.clone(),
            BrandTokenEntry {
                variable_id: var_id,
                kind: "font".to_string(),
                value: effective_font,
            },
        );
    }

    // Font-size scalar tokens (`font_size.<key>`).
    let font_sizes_src = manifest_opt
        .map(|m| &m.font_sizes)
        .unwrap_or(&applied.font_sizes);
    for (key, manifest_size) in font_sizes_src {
        let var_id = format!("font_size.{key}");
        let effective_size = match project.variable(&var_id).map(|v| &v.value) {
            Some(VariableValue::Scalar(live))
                if applied
                    .font_sizes
                    .get(key)
                    .is_some_and(|orig| (orig - live).abs() > f32::EPSILON) =>
            {
                *live
            }
            _ => *manifest_size,
        };
        tokens.insert(
            var_id.clone(),
            BrandTokenEntry {
                variable_id: var_id,
                kind: "font_size".to_string(),
                value: format_font_size(effective_size),
            },
        );
    }

    // Logo asset reference (`asset.logo`).
    let applied_logo = applied.logo_path.as_deref().unwrap_or("");
    let logo_path = match project
        .variable(BRAND_KIT_LOGO_VARIABLE_ID)
        .map(|v| &v.value)
    {
        Some(VariableValue::String(live)) if live.as_str() != applied_logo => {
            if live.trim().is_empty() {
                None
            } else {
                Some(live.clone())
            }
        }
        _ => manifest_opt
            .map(|m| m.logo_path.clone())
            .unwrap_or_else(|| applied.logo_path.clone()),
    };
    if let Some(ref logo) = logo_path
        && !logo.trim().is_empty()
    {
        tokens.insert(
            BRAND_KIT_LOGO_VARIABLE_ID.to_string(),
            BrandTokenEntry {
                variable_id: BRAND_KIT_LOGO_VARIABLE_ID.to_string(),
                kind: "asset".to_string(),
                value: logo.clone(),
            },
        );
    }

    // Brand voice notes (`voice.notes`).
    let applied_voice = applied.voice_notes.as_deref().unwrap_or("");
    let voice_notes = match project
        .variable(BRAND_KIT_VOICE_NOTES_VARIABLE_ID)
        .map(|v| &v.value)
    {
        Some(VariableValue::String(live)) if live.as_str() != applied_voice => {
            if live.trim().is_empty() {
                None
            } else {
                Some(live.clone())
            }
        }
        _ => manifest_opt
            .map(|m| m.voice_notes.clone())
            .unwrap_or_else(|| applied.voice_notes.clone()),
    };

    // Build the set of variable IDs previously declared by `applied`'s manifest so that if a
    // refreshed manifest (`manifest_opt`) removed a token on Reload, the fallback loop below does
    // not reinsert the stale binding while still preserving genuinely additional owned variables.
    let mut applied_manifest_var_ids: BTreeSet<String> = BTreeSet::new();
    if manifest_opt.is_some() {
        for key in applied.palette.keys() {
            applied_manifest_var_ids.insert(format!("color.{key}"));
        }
        for key in applied.typography.keys() {
            applied_manifest_var_ids.insert(format!("font.{key}"));
        }
        for key in applied.font_sizes.keys() {
            applied_manifest_var_ids.insert(format!("font_size.{key}"));
        }
        if applied.logo_path.is_some() {
            applied_manifest_var_ids.insert(BRAND_KIT_LOGO_VARIABLE_ID.to_string());
        }
        for bound_id in &applied.bound_variables {
            applied_manifest_var_ids.insert(bound_id.clone());
        }
    }

    // Include any additional Core Variables explicitly tagged with this Brand Kit's ownership ext.
    for (var_id, variable) in &project.variables {
        let id_str = var_id.as_str();
        if id_str == BRAND_KIT_VOICE_NOTES_VARIABLE_ID
            || tokens.contains_key(id_str)
            || applied_manifest_var_ids.contains(id_str)
        {
            continue;
        }
        let owned_by_kit = variable
            .ext
            .get(BRAND_KIT_EXT_NAMESPACE)
            .and_then(|v| v.get("brand_kit_id"))
            .and_then(Value::as_str)
            == Some(applied.brand_kit_id.as_str());
        if !owned_by_kit {
            continue;
        }
        let (kind, formatted) = format_variable_value(&variable.value);
        tokens.insert(
            id_str.to_string(),
            BrandTokenEntry {
                variable_id: id_str.to_string(),
                kind: kind.to_string(),
                value: formatted,
            },
        );
    }

    Some(InjectedBrandKitInput {
        brand_kit_id: applied.brand_kit_id,
        plugin_id,
        name,
        version,
        logo_path,
        voice_notes,
        tokens: tokens.into_values().collect(),
    })
}

fn format_color_hex(color: ColorRgba) -> String {
    let r = (color.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (color.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (color.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    let a = (color.a.clamp(0.0, 1.0) * 255.0).round() as u8;
    if a == 255 {
        format!("#{r:02X}{g:02X}{b:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    }
}

fn format_font_size(size: f32) -> String {
    if (size - size.round()).abs() < 1e-4 {
        format!("{}px", size.round() as i64)
    } else {
        let raw = format!("{size:.2}");
        let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
        format!("{trimmed}px")
    }
}

fn format_variable_value(value: &VariableValue) -> (&'static str, String) {
    match value {
        VariableValue::Color(c) => ("color", format_color_hex(*c)),
        VariableValue::Font(f) => ("font", f.clone()),
        VariableValue::Scalar(s) => ("scalar", format_scalar(*s)),
        VariableValue::String(s) => ("string", s.clone()),
    }
}

fn format_scalar(val: f32) -> String {
    if (val - val.round()).abs() < 1e-4 {
        format!("{}", val.round() as i64)
    } else {
        let raw = format!("{val:.3}");
        raw.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zonda_acp::AcpError;
    use zonda_doc::{
        CopyDoc, Deliverable, ExportFormat, Layer, Page, TextAlignment, TextStyle, Transform2D,
    };

    #[test]
    fn resolve_project_locale_uses_ext_then_document_signals_then_en_fallback() {
        let mut proj = Project::new("Locale Test", "2026-12-15T00:00:00Z").expect("new project");
        assert_eq!(resolve_project_locale(&proj), "en");

        // Text layer language picked up when ext is absent.
        proj.compositions.insert(
            "comp-1".to_string(),
            zonda_doc::Composition {
                id: "comp-1".to_string(),
                name: "Main".to_string(),
                body: CompositionKind::Static {
                    pages: vec![Page {
                        id: "p1".to_string(),
                        name: "Slide".to_string(),
                        width: 1080,
                        height: 1080,
                        background: ColorRgba::from_u8(0, 0, 0, 255),
                        layers: vec![Layer {
                            id: "l1".to_string(),
                            name: "Title".to_string(),
                            visible: true,
                            locked: false,
                            opacity: 1.0,
                            transform: Transform2D::identity(),
                            content: LayerKind::Text {
                                text: "Hola".to_string(),
                                language: "es-419".to_string(),
                                style: TextStyle {
                                    font_family: "sans-serif".to_string(),
                                    font_size: 48.0,
                                    font_weight: 700,
                                    color: ColorRgba::from_u8(255, 255, 255, 255),
                                    alignment: TextAlignment::Center,
                                    max_width: None,
                                },
                            },
                        }],
                    }],
                },
            },
        );
        assert_eq!(resolve_project_locale(&proj), "es-419");

        // Deliverable CopyDoc language takes priority over text layer.
        proj.deliverables.insert(
            "d1".to_string(),
            Deliverable {
                id: "d1".to_string(),
                name: "Post".to_string(),
                composition_id: "comp-1".to_string(),
                format: ExportFormat::Png,
                width: 1080,
                height: 1080,
                copy_docs: vec![CopyDoc {
                    id: "cd1".to_string(),
                    title: "Caption".to_string(),
                    path: "docs/caption.md".to_string(),
                    language: Some("fr-CA".to_string()),
                }],
            },
        );
        assert_eq!(resolve_project_locale(&proj), "fr-CA");

        // Explicit Project.ext["zonda.locale"] takes top priority.
        proj.ext.insert(
            PROJECT_LOCALE_EXT_NAMESPACE.to_string(),
            serde_json::json!("es"),
        );
        assert_eq!(resolve_project_locale(&proj), "es");

        // Object form `{ "locale": "pt-BR" }` also accepted.
        proj.ext.insert(
            PROJECT_LOCALE_EXT_NAMESPACE.to_string(),
            serde_json::json!({ "locale": "pt-BR" }),
        );
        assert_eq!(resolve_project_locale(&proj), "pt-BR");

        // Malformed ext tag falls back cleanly without panicking.
        proj.ext.insert(
            PROJECT_LOCALE_EXT_NAMESPACE.to_string(),
            serde_json::json!("invalid/../tag"),
        );
        assert_eq!(resolve_project_locale(&proj), "fr-CA");
    }

    #[test]
    fn workspace_context_renders_changes_fingerprint_and_rejects_invalid_ranges() {
        let project = Project::new("Workspace Context", "2026-12-15T00:00:00Z").expect("project");
        let registry = PluginRegistry::discover(None, None).expect("built-in registry");
        let limits = SessionContextLimits::default();

        let without_workspace =
            assemble_project_session_context(&project, &registry, limits).expect("assemble none");
        assert!(!without_workspace
            .rendered_markdown
            .contains("<zonda-workspace-selection>"));

        let workspace = ActiveWorkspaceContext {
            active_deliverable_id: Some("deliv-main".to_string()),
            active_composition_id: Some("comp-main".to_string()),
            active_page_id: Some("page-1".to_string()),
            active_page_index: Some(0),
            selected_layer_id: Some("layer-title".to_string()),
            selected_track_id: Some("track-1".to_string()),
            selected_clip_id: Some("clip-1".to_string()),
            playhead_ticks: Some(352_800_000),
            selected_range_start_ticks: Some(100_000),
            selected_range_end_ticks: Some(900_000),
        };
        let with_workspace = assemble_project_session_context_with_workspace(
            &project,
            &registry,
            limits,
            Some(&workspace),
        )
        .expect("assemble workspace");
        assert!(with_workspace
            .rendered_markdown
            .contains("<zonda-workspace-selection>"));
        for expected in [
            "deliv-main",
            "comp-main",
            "page-1",
            "layer-title",
            "track-1",
            "clip-1",
            "352800000",
        ] {
            assert!(
                with_workspace.rendered_markdown.contains(expected),
                "workspace context missing `{expected}`"
            );
        }
        assert_ne!(without_workspace.fingerprint, with_workspace.fingerprint);
        assert_eq!(with_workspace.workspace_context, Some(workspace.clone()));

        let invalid_cases = [
            ActiveWorkspaceContext {
                playhead_ticks: Some(-1),
                ..ActiveWorkspaceContext::default()
            },
            ActiveWorkspaceContext {
                selected_range_start_ticks: Some(10),
                ..ActiveWorkspaceContext::default()
            },
            ActiveWorkspaceContext {
                selected_range_end_ticks: Some(20),
                ..ActiveWorkspaceContext::default()
            },
            ActiveWorkspaceContext {
                selected_range_start_ticks: Some(500),
                selected_range_end_ticks: Some(100),
                ..ActiveWorkspaceContext::default()
            },
            ActiveWorkspaceContext {
                selected_range_start_ticks: Some(-5),
                selected_range_end_ticks: Some(100),
                ..ActiveWorkspaceContext::default()
            },
        ];
        for invalid in invalid_cases {
            let err = assemble_project_session_context_with_workspace(
                &project,
                &registry,
                limits,
                Some(&invalid),
            )
            .expect_err("invalid workspace context must be rejected");
            assert!(
                matches!(err, DaemonError::Acp(AcpError::InvalidContext { .. })),
                "expected InvalidContext, got {err:?}"
            );
        }
    }

    #[test]
    fn describe_commands_payload_backs_filtered_schema() {
        let all = describe_commands_payload(None);
        assert!(all["oneOf"]
            .as_array()
            .is_some_and(|variants| !variants.is_empty()));
        assert_eq!(all["x-zonda-meta"]["ticks_per_second"], 705_600_000i64);
        assert!(all["x-zonda-meta"]["filter"].is_null());

        let filtered = describe_commands_payload(Some("layer"));
        assert_ne!(all, filtered);
        assert_eq!(filtered["x-zonda-meta"]["filter"], "layer");
        assert!(filtered["oneOf"]
            .as_array()
            .is_some_and(|variants| !variants.is_empty()));
    }
}
