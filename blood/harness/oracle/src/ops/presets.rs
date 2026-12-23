//! `zonda-plugin`: Platform Presets and built-in WGSL shader effects (Phase 2 G2).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zonda_doc::{Project, SHADER_EFFECTS_EXT_NAMESPACE};
use zonda_plugin::{
    ApplyClipTransitionOptions, ApplyShaderFilterOptions, AppliedPlatformPresetMetadata,
    DEFAULT_MAX_PLUGIN_FILES, DEFAULT_MAX_PLUGIN_MANIFEST_BYTES, DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH,
    PLUGINS_DIR_NAME, PluginError, PluginManifest, PluginParseLimits, PluginRegistry, PluginSource,
    PluginWarningCode, composition_preset_ext_key, read_applied_platform_preset,
};
use zonda_proto::{Command, Transaction};

use super::{Table, answer, bad, bytes, domain, ok, text};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[
    ("presets.manifest", presets_manifest),
    ("presets.apply_preset", presets_apply_preset),
    ("presets.apply_filter", presets_apply_filter),
    ("presets.apply_transition", presets_apply_transition),
];

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn presets_manifest(a: &Args) -> Answer {
    let raw = bytes(a)?;
    let mut limits = PluginParseLimits::default();
    if let Some(v) = a.get("max_bytes") {
        limits.max_bytes = v
            .as_u64()
            .ok_or_else(|| Fail::BadRequest("bad max_bytes".to_string()))?
            as usize;
    }
    if let Some(v) = a.get("max_depth") {
        limits.max_depth = v
            .as_u64()
            .ok_or_else(|| Fail::BadRequest("bad max_depth".to_string()))?
            as usize;
    }
    answer(PluginManifest::from_json_bytes_with_limits(&raw, limits))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtraManifestArg {
    tier: String,
    rel_path: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyPresetArgs {
    preset_id: String,
    composition_id: String,
    #[serde(default)]
    extra_manifests: Vec<ExtraManifestArg>,
    #[serde(default)]
    max_files: Option<u64>,
    #[serde(default)]
    bad_dir: Option<String>,
    #[serde(default)]
    read_ext_raw: Option<String>,
}

#[derive(Serialize)]
struct WarningSummary {
    source: PluginSource,
    code: PluginWarningCode,
}

#[derive(Serialize)]
struct ApplyPresetReply {
    tx: Transaction,
    applied: Option<AppliedPlatformPresetMetadata>,
    preset_ids: Vec<String>,
    warnings: Vec<WarningSummary>,
}

struct TempScratch(PathBuf);

impl TempScratch {
    fn new() -> Result<Self, Fail> {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!("zonda-presets-oracle-{pid}-{n}"));
        fs::create_dir_all(&dir).map_err(|e| Fail::BadRequest(format!("tempdir: {e}")))?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempScratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn presets_apply_preset(a: &Args) -> Answer {
    let args: ApplyPresetArgs = serde_json::from_value(Value::Object(a.clone()))
        .map_err(|e| Fail::BadRequest(format!("presets.apply_preset arguments: {e}")))?;

    if let Some(ref ext_raw) = args.read_ext_raw {
        let mut project = Project::new("Ext Check", "2026-12-15T00:00:00Z")
            .map_err(|e| Fail::BadRequest(format!("project init: {e}")))?;
        let key = domain(composition_preset_ext_key(&args.composition_id))?;
        let val: Value = domain(
            serde_json::from_str(ext_raw).map_err(|source| PluginError::MalformedJson { source }),
        )?;
        project.ext.insert(key, val);
        return answer(read_applied_platform_preset(&project, &args.composition_id));
    }

    let limits = PluginParseLimits {
        max_bytes: DEFAULT_MAX_PLUGIN_MANIFEST_BYTES,
        max_depth: DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH,
        max_files: args.max_files.unwrap_or(DEFAULT_MAX_PLUGIN_FILES as u64) as usize,
        ..PluginParseLimits::default()
    };

    let registry = if let Some(ref bad_dir) = args.bad_dir {
        domain(PluginRegistry::discover_with_limits(
            None,
            Some(Path::new(bad_dir)),
            limits,
        ))?
    } else if args.extra_manifests.is_empty() {
        domain(PluginRegistry::discover_with_limits(None, None, limits))?
    } else {
        let scratch = TempScratch::new()?;
        let global_dir = scratch.path().join("global");
        let project_dir = scratch.path().join("project");
        for item in &args.extra_manifests {
            let root = match item.tier.as_str() {
                "global" => global_dir.join(PLUGINS_DIR_NAME),
                "project" => project_dir.join(PLUGINS_DIR_NAME),
                other => return bad(format!("unknown tier `{other}`")),
            };
            let target = root.join(&item.rel_path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| Fail::BadRequest(format!("mkdir: {e}")))?;
            }
            fs::write(&target, item.text.as_bytes())
                .map_err(|e| Fail::BadRequest(format!("write: {e}")))?;
        }
        domain(PluginRegistry::discover_with_limits(
            Some(&global_dir),
            Some(&project_dir),
            limits,
        ))?
    };

    let tx = domain(
        registry.build_apply_platform_preset_transaction(&args.preset_id, &args.composition_id),
    )?;

    let mut project = Project::new("Preset Roundtrip", "2026-12-15T00:00:00Z")
        .map_err(|e| Fail::BadRequest(format!("project init: {e}")))?;
    if let Some(Command::SetProjectExt {
        namespace,
        value: Some(val),
    }) = tx.commands.get(1)
    {
        project.ext.insert(namespace.clone(), val.clone());
    }
    let applied = domain(read_applied_platform_preset(&project, &args.composition_id))?;

    let preset_ids: Vec<String> = registry
        .platform_presets()
        .into_iter()
        .map(|p| p.preset.id.clone())
        .collect();
    let warnings: Vec<WarningSummary> = registry
        .warnings()
        .iter()
        .map(|w| WarningSummary {
            source: w.source,
            code: w.code,
        })
        .collect();

    ok(ApplyPresetReply {
        tx,
        applied,
        preset_ids,
        warnings,
    })
}

fn load_project_with_optional_ext(a: &Args) -> Result<Project, Fail> {
    let project_str = text(a, "project")?;
    let mut project = Project::from_json_str(project_str)
        .map_err(|e| Fail::BadRequest(format!("bad project fixture: {e}")))?;
    if let Some(ext_val) = a.get("ext_raw") {
        let ext_str = ext_val
            .as_str()
            .ok_or_else(|| Fail::BadRequest("bad ext_raw".to_string()))?;
        let parsed: Value = serde_json::from_str(ext_str)
            .map_err(|e| Fail::BadRequest(format!("bad ext_raw json: {e}")))?;
        project
            .ext
            .insert(SHADER_EFFECTS_EXT_NAMESPACE.to_string(), parsed);
    }
    Ok(project)
}

fn presets_apply_filter(a: &Args) -> Answer {
    let shader_id = text(a, "shader_id")?;
    let project = load_project_with_optional_ext(a)?;
    let options_str = text(a, "options")?;
    let options: ApplyShaderFilterOptions = domain(
        serde_json::from_str(options_str).map_err(|source| PluginError::MalformedJson { source }),
    )?;
    let registry = domain(PluginRegistry::discover(None, None))?;
    answer(registry.build_apply_shader_filter_transaction(shader_id, &project, &options))
}

fn presets_apply_transition(a: &Args) -> Answer {
    let shader_id = text(a, "shader_id")?;
    let project = load_project_with_optional_ext(a)?;
    let options_str = text(a, "options")?;
    let options: ApplyClipTransitionOptions = domain(
        serde_json::from_str(options_str).map_err(|source| PluginError::MalformedJson { source }),
    )?;
    let registry = domain(PluginRegistry::discover(None, None))?;
    answer(registry.build_apply_clip_transition_transaction(shader_id, &project, &options))
}
