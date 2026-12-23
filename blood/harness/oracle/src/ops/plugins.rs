//! `zonda-plugin`: unified `PluginRegistry` discovery, precedence, queries, disable state, and apply
//! transactions (Phase 2 G3).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zonda_doc::{Project, save_project_dir};
use zonda_plugin::{
    ApplyCaptionStyleOptions, ApplyClipTransitionOptions, ApplyShaderFilterOptions,
    DEFAULT_MAX_PLUGIN_FILES, DEFAULT_MAX_PLUGIN_MANIFEST_BYTES, DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH,
    DEFAULT_MAX_SKILL_BYTES, GlobalSkillsState, HttpEndpointPolicy, LoadedPlugin, MediaToolKind,
    PluginError, PluginParseLimits, PluginRegistry, PluginWarning, ProjectSkillsExt,
    ResolvedCaptionStyle, ResolvedMediaTool, ResolvedPlatformPreset, ResolvedSkill,
    SKILLS_EXT_NAMESPACE, SkillSource, read_project_skills_ext,
};

use super::{Table, answer, bad, domain, missing, ok, text};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[
    ("plugins.discover", plugins_discover),
    ("plugins.apply", plugins_apply),
];

const TIMESTAMP: &str = "2026-12-22T10:00:00Z";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitsArg {
    #[serde(default = "default_max_bytes")]
    max_bytes: u64,
    #[serde(default = "default_max_depth")]
    max_depth: u64,
    #[serde(default = "default_max_files")]
    max_files: u64,
    #[serde(default = "default_max_skill_bytes")]
    max_skill_bytes: u64,
}

fn default_max_bytes() -> u64 {
    DEFAULT_MAX_PLUGIN_MANIFEST_BYTES as u64
}
fn default_max_depth() -> u64 {
    DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH as u64
}
fn default_max_files() -> u64 {
    DEFAULT_MAX_PLUGIN_FILES as u64
}
fn default_max_skill_bytes() -> u64 {
    DEFAULT_MAX_SKILL_BYTES as u64
}

impl Default for LimitsArg {
    fn default() -> Self {
        Self {
            max_bytes: default_max_bytes(),
            max_depth: default_max_depth(),
            max_files: default_max_files(),
            max_skill_bytes: default_max_skill_bytes(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupFile {
    kind: String,
    path: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    hex: Option<String>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    ext: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyDisableStep {
    mode: String,
    #[serde(default)]
    global_disabled: Vec<String>,
    #[serde(default)]
    project_ext: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoverArgs {
    #[serde(default = "default_true")]
    use_global: bool,
    #[serde(default = "default_true")]
    use_project: bool,
    #[serde(default)]
    global_dir_override: Option<String>,
    #[serde(default)]
    project_dir_override: Option<String>,
    #[serde(default)]
    allow_loopback_http: bool,
    #[serde(default)]
    limits: Option<LimitsArg>,
    #[serde(default)]
    files: Vec<SetupFile>,
    #[serde(default)]
    apply_steps: Vec<ApplyDisableStep>,
    #[serde(default)]
    query_tool_kind: Option<MediaToolKind>,
    #[serde(default)]
    lookup_plugin: Option<String>,
    #[serde(default)]
    lookup_preset: Option<String>,
    #[serde(default)]
    lookup_tool: Option<String>,
    #[serde(default)]
    lookup_style: Option<String>,
    #[serde(default)]
    lookup_skill: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Serialize)]
struct SkillsSnapshot {
    skills: Vec<Value>,
    active_skills: Vec<String>,
}

#[derive(Serialize)]
struct DiscoverReply {
    plugins: Vec<LoadedPlugin>,
    platform_presets: Vec<ResolvedPlatformPreset>,
    media_tools: Vec<ResolvedMediaTool>,
    media_tools_of_kind: Vec<String>,
    caption_styles: Vec<ResolvedCaptionStyle>,
    skills: Vec<Value>,
    active_skills: Vec<String>,
    lookups: Vec<bool>,
    warnings: Vec<PluginWarning>,
    after_apply: Vec<SkillsSnapshot>,
}

fn plugins_discover(a: &Args) -> Answer {
    let args: DiscoverArgs = serde_json::from_value(Value::Object(a.clone()))
        .map_err(|e| Fail::BadRequest(format!("plugins.discover arguments: {e}")))?;

    let lim = args.limits.unwrap_or_default();
    let limits = PluginParseLimits {
        max_bytes: lim.max_bytes as usize,
        max_depth: lim.max_depth as usize,
        max_files: lim.max_files as usize,
        max_skill_bytes: lim.max_skill_bytes as usize,
    };
    let policy = if args.allow_loopback_http {
        HttpEndpointPolicy::allow_loopback_for_tests()
    } else {
        HttpEndpointPolicy::strict()
    };

    let root = temp_root();
    if let Err(e) = fs::create_dir_all(&root) {
        return bad(format!("plugins.discover temp dir: {e}"));
    }
    let result = run_discover(&root, &args, limits, policy);
    let _ = fs::remove_dir_all(&root);
    result
}

fn run_discover(
    root: &Path,
    args: &DiscoverArgs,
    limits: PluginParseLimits,
    policy: HttpEndpointPolicy,
) -> Answer {
    for f in &args.files {
        let full = root.join(&f.path);
        match f.kind.as_str() {
            "mkdir" => {
                fs::create_dir_all(&full).map_err(|e| Fail::BadRequest(format!("mkdir: {e}")))?;
            }
            "write_text" => {
                if let Some(parent) = full.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| Fail::BadRequest(format!("parent mkdir: {e}")))?;
                }
                let content = f.text.as_deref().unwrap_or("");
                fs::write(&full, content.as_bytes())
                    .map_err(|e| Fail::BadRequest(format!("write_text: {e}")))?;
            }
            "write_hex" => {
                if let Some(parent) = full.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| Fail::BadRequest(format!("parent mkdir: {e}")))?;
                }
                let raw = decode_hex(f.hex.as_deref().unwrap_or(""))?;
                fs::write(&full, &raw).map_err(|e| Fail::BadRequest(format!("write_hex: {e}")))?;
            }
            "symlink" => {
                if let Some(parent) = full.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| Fail::BadRequest(format!("parent mkdir: {e}")))?;
                }
                let target_rel = f.target.as_deref().ok_or_else(|| missing("target"))?;
                let target = root.join(target_rel);
                #[cfg(unix)]
                std::os::unix::fs::symlink(&target, &full)
                    .map_err(|e| Fail::BadRequest(format!("symlink: {e}")))?;
            }
            "project" => {
                let mut proj = Project::new("Plugins", TIMESTAMP)
                    .map_err(|e| Fail::BadRequest(format!("project init: {e}")))?;
                if let Some(raw_ext) = &f.ext {
                    let parsed: Value = serde_json::from_str(raw_ext)
                        .map_err(|e| Fail::BadRequest(format!("project ext json: {e}")))?;
                    proj.ext.insert(SKILLS_EXT_NAMESPACE.to_string(), parsed);
                }
                fs::create_dir_all(&full)
                    .map_err(|e| Fail::BadRequest(format!("project mkdir: {e}")))?;
                save_project_dir(&full, &proj)
                    .map_err(|e| Fail::BadRequest(format!("save project: {e}")))?;
            }
            other => return bad(format!("unknown setup file kind `{other}`")),
        }
    }

    let global_path: Option<PathBuf> = if let Some(ov) = &args.global_dir_override {
        Some(PathBuf::from(ov))
    } else if args.use_global {
        Some(root.join("config"))
    } else {
        None
    };

    let project_path: Option<PathBuf> = if let Some(ov) = &args.project_dir_override {
        Some(PathBuf::from(ov))
    } else if args.use_project {
        Some(root.join("project"))
    } else {
        None
    };

    let mut reg = domain(PluginRegistry::discover_with_policy(
        global_path.as_deref(),
        project_path.as_deref(),
        limits,
        policy,
    ))?;

    let root_canon = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let canon_str = root_canon.to_string_lossy().into_owned();
    let raw_str = root.to_string_lossy().into_owned();

    let plugins: Vec<LoadedPlugin> = reg
        .plugins()
        .into_iter()
        .cloned()
        .map(|mut p| {
            p.manifest_path = p
                .manifest_path
                .map(|m| normalize_root(&m, &canon_str, &raw_str));
            p
        })
        .collect();

    let platform_presets: Vec<ResolvedPlatformPreset> =
        reg.platform_presets().into_iter().cloned().collect();

    let media_tools: Vec<ResolvedMediaTool> = reg.media_tools().into_iter().cloned().collect();

    let media_tools_of_kind: Vec<String> = match args.query_tool_kind {
        Some(kind) => reg
            .media_tools_by_kind(kind)
            .into_iter()
            .map(|t| t.tool.id.clone())
            .collect(),
        None => Vec::new(),
    };

    let caption_styles: Vec<ResolvedCaptionStyle> = reg
        .caption_styles()
        .into_iter()
        .cloned()
        .map(|mut cs| {
            cs.manifest_path = cs
                .manifest_path
                .map(|m| normalize_root(&m, &canon_str, &raw_str));
            cs
        })
        .collect();

    let skills: Vec<Value> = reg
        .skills()
        .into_iter()
        .map(|s| skill_value(s, &canon_str, &raw_str))
        .collect();

    let active_skills: Vec<String> = reg
        .active_skills()
        .into_iter()
        .map(|s| s.skill.id.clone())
        .collect();

    let lookups = vec![
        args.lookup_plugin
            .as_deref()
            .is_some_and(|id| reg.plugin(id).is_some()),
        args.lookup_preset
            .as_deref()
            .is_some_and(|id| reg.platform_preset(id).is_some()),
        args.lookup_tool
            .as_deref()
            .is_some_and(|id| reg.media_tool(id).is_some()),
        args.lookup_style
            .as_deref()
            .is_some_and(|id| reg.caption_style(id).is_some()),
        args.lookup_skill
            .as_deref()
            .is_some_and(|id| reg.skill(id).is_some()),
        args.lookup_skill
            .as_deref()
            .is_some_and(|id| reg.active_skill(id).is_some()),
    ];

    let warnings: Vec<PluginWarning> = reg
        .warnings()
        .iter()
        .cloned()
        .map(|mut w| {
            w.path = normalize_root(&w.path, &canon_str, &raw_str);
            let norm_msg = normalize_root(&w.message, &canon_str, &raw_str);
            w.message = normalize_warning_message(&norm_msg);
            w
        })
        .collect();

    let mut after_apply = Vec::new();
    for step in &args.apply_steps {
        let mut g_state = GlobalSkillsState::empty();
        for id in &step.global_disabled {
            g_state
                .set_enabled(id, false)
                .map_err(|e| Fail::BadRequest(format!("global_disabled `{id}`: {e}")))?;
        }
        let proj_ext: Option<ProjectSkillsExt> = match &step.project_ext {
            None => None,
            Some(raw_ext) => {
                let mut proj = Project::new("Plugins", TIMESTAMP)
                    .map_err(|e| Fail::BadRequest(format!("project init: {e}")))?;
                let parsed: Value = serde_json::from_str(raw_ext)
                    .map_err(|e| Fail::BadRequest(format!("project_ext json: {e}")))?;
                proj.ext.insert(SKILLS_EXT_NAMESPACE.to_string(), parsed);
                read_project_skills_ext(&proj)
                    .map_err(|e| Fail::BadRequest(format!("read_project_skills_ext: {e}")))?
            }
        };
        match step.mode.as_str() {
            "both" => reg.apply_disable_state(&g_state, proj_ext.as_ref()),
            "global" => reg.apply_global_disable_state(&g_state),
            "project" => reg.apply_project_disable_state(proj_ext.as_ref()),
            other => return bad(format!("unknown apply mode `{other}`")),
        }
        after_apply.push(SkillsSnapshot {
            skills: reg
                .skills()
                .into_iter()
                .map(|s| skill_value(s, &canon_str, &raw_str))
                .collect(),
            active_skills: reg
                .active_skills()
                .into_iter()
                .map(|s| s.skill.id.clone())
                .collect(),
        });
    }

    ok(DiscoverReply {
        plugins,
        platform_presets,
        media_tools,
        media_tools_of_kind,
        caption_styles,
        skills,
        active_skills,
        lookups,
        warnings,
        after_apply,
    })
}

fn plugins_apply(a: &Args) -> Answer {
    let action = text(a, "action")?;
    let registry = domain(PluginRegistry::discover(None, None))?;
    match action {
        "preset" => {
            let preset_id = text(a, "preset_id")?;
            let composition_id = text(a, "composition_id")?;
            answer(registry.build_apply_platform_preset_transaction(preset_id, composition_id))
        }
        "caption_style" => {
            let preset_id = text(a, "preset_id")?;
            let project_str = text(a, "project")?;
            let project = Project::from_json_str(project_str)
                .map_err(|e| Fail::BadRequest(format!("bad project: {e}")))?;
            let options_val = a.get("options").ok_or_else(|| missing("options"))?;
            let options: ApplyCaptionStyleOptions = serde_json::from_value(options_val.clone())
                .map_err(|e| Fail::BadRequest(format!("bad caption options: {e}")))?;
            answer(registry.build_apply_caption_style_transaction(preset_id, &project, &options))
        }
        "shader_filter" => {
            let shader_id = text(a, "shader_id")?;
            let project_str = text(a, "project")?;
            let project = Project::from_json_str(project_str)
                .map_err(|e| Fail::BadRequest(format!("bad project: {e}")))?;
            let options_str = text(a, "options")?;
            let options: ApplyShaderFilterOptions = domain(
                serde_json::from_str(options_str)
                    .map_err(|source| PluginError::MalformedJson { source }),
            )?;
            answer(registry.build_apply_shader_filter_transaction(shader_id, &project, &options))
        }
        "clip_transition" => {
            let shader_id = text(a, "shader_id")?;
            let project_str = text(a, "project")?;
            let project = Project::from_json_str(project_str)
                .map_err(|e| Fail::BadRequest(format!("bad project: {e}")))?;
            let options_str = text(a, "options")?;
            let options: ApplyClipTransitionOptions = domain(
                serde_json::from_str(options_str)
                    .map_err(|source| PluginError::MalformedJson { source }),
            )?;
            answer(
                registry.build_apply_clip_transition_transaction(shader_id, &project, &options),
            )
        }
        other => bad(format!("unknown plugins.apply action `{other}`")),
    }
}

/// Built-in starter skill markdown differs on purpose (`blood/harness/export/edits/skills.json`),
/// so built-in skills compare state only; discovered disk skills compare full serialized JSON.
fn skill_value(resolved: &ResolvedSkill, canon_root: &str, raw_root: &str) -> Value {
    if resolved.source == SkillSource::Builtin {
        return json!([
            resolved.skill.id,
            resolved.source,
            resolved.enabled,
            resolved.path,
            resolved.disabled_by_global,
            resolved.disabled_by_project
        ]);
    }
    let mut norm = resolved.clone();
    norm.path = norm.path.map(|p| normalize_root(&p, canon_root, raw_root));
    let raw_full = serde_json::to_string(&norm).unwrap_or_default();
    let raw_es = serde_json::to_string(&norm.with_locale("es")).unwrap_or_default();
    json!([raw_full, raw_es])
}

fn normalize_root(text: &str, canon_root: &str, raw_root: &str) -> String {
    text.replace(canon_root, "<root>")
        .replace(raw_root, "<root>")
}

fn normalize_warning_message(message: &str) -> String {
    for start in [
        "malformed plugin manifest JSON: ",
        "invalid UTF-8 in plugin manifest: ",
        "failed to canonicalize plugin parent directory: ",
        "failed to read plugins directory: ",
        "failed to canonicalize global config directory: ",
        "failed to canonicalize project directory: ",
        "failed to read skills directory: ",
        "failed to read project skill overrides from zonda.json: malformed zonda.json: ",
        "failed to read project skill overrides from zonda.json: invalid UTF-8 in project document: ",
    ] {
        if message.starts_with(start) {
            return format!("{start}<foreign>");
        }
    }
    for start in [
        "I/O error at ",
        "failed to read project skill overrides from zonda.json: I/O error at ",
        "failed to resolve plugin entry `",
        "failed to resolve skill entry `",
    ] {
        if message.starts_with(start)
            && let Some(end) = message.rfind(": ")
        {
            return format!("{}: <foreign>", &message[..end]);
        }
    }
    message.to_string()
}

fn temp_root() -> PathBuf {
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    PathBuf::from(format!(
        "/tmp/zonda-plugins-oracle-{}-{n}",
        std::process::id()
    ))
}

fn decode_hex(hex: &str) -> Result<Vec<u8>, Fail> {
    let bytes = hex.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err(missing("hex"));
    }
    bytes
        .chunks(2)
        .map(|pair| {
            let digits = std::str::from_utf8(pair).map_err(|_| missing("hex"))?;
            u8::from_str_radix(digits, 16).map_err(|_| missing("hex"))
        })
        .collect()
}
