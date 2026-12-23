//! `zonda-plugin`: Markdown Skills, their enabled/disabled state, and their discovery on disk.

use std::collections::BTreeMap;
use std::error::Error;
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Deserialize;
use serde_json::{Value, json};
use zonda_doc::{Project, save_project_dir};
use zonda_plugin::{
    DEFAULT_MAX_SKILL_BYTES, GlobalSkillsState, LocalizedSkillVariant, MarkdownSkill, PluginError,
    PluginParseLimits, PluginRegistry, ProjectSkillsExt, ResolvedSkill, SKILLS_EXT_NAMESPACE,
    SkillSource, build_set_project_skill_enabled_transaction, read_project_skills_ext,
};

use super::{Table, answer, bytes, foreign_class, missing, text, variants};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[
    ("skill.parse", parse),
    ("skill.locale", locale),
    ("skill.toggle", toggle),
    ("skill.disk", disk),
];

const TIMESTAMP: &str = "2026-12-22T10:00:00Z";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn parse(a: &Args) -> Answer {
    let input = bytes(a)?;
    let fallback = match a.get("fallback") {
        None => None,
        Some(value) => Some(value.as_str().ok_or_else(|| missing("fallback"))?),
    };
    let max = match a.get("max_bytes") {
        None => DEFAULT_MAX_SKILL_BYTES,
        Some(value) => value.as_u64().ok_or_else(|| missing("max_bytes"))? as usize,
    };
    answer(MarkdownSkill::parse_bytes(&input, fallback, max))
}

/// Builds a skill in several languages the way `builtin_starter_skills` does, and resolves it.
fn locale(a: &Args) -> Answer {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct LocaleArgs {
        /// `[locale tag, markdown]`, in the order they are read.
        variants: Vec<(String, String)>,
        /// The locales to ask for.
        wanted: Vec<String>,
    }
    let args: LocaleArgs = serde_json::from_value(Value::Object(a.clone()))
        .map_err(|e| Fail::BadRequest(format!("skill.locale arguments: {e}")))?;
    let built = (|| -> Result<Value, PluginError> {
        let mut base: Option<MarkdownSkill> = None;
        let mut localized = BTreeMap::new();
        for (tag, raw) in &args.variants {
            let parsed = MarkdownSkill::parse_str(raw, Some("fallback-id"))?;
            localized.insert(
                tag.clone(),
                LocalizedSkillVariant {
                    name: parsed.name.clone(),
                    description: parsed.description.clone(),
                    body: parsed.body.clone(),
                    raw_markdown: parsed.raw_markdown.clone(),
                },
            );
            if tag == "en" || base.is_none() {
                base = Some(parsed);
            }
        }
        let mut skill = base.unwrap_or_else(|| MarkdownSkill {
            id: String::new(),
            name: String::new(),
            description: None,
            version: None,
            locale: None,
            tags: Vec::new(),
            body: String::new(),
            raw_markdown: String::new(),
            localized: BTreeMap::new(),
        });
        skill.localized = localized;
        skill.validate()?;
        let views: Vec<Value> = args
            .wanted
            .iter()
            .map(|tag| {
                let copy = skill.with_locale(tag);
                json!([copy.locale, copy.name, copy.description, copy.body, copy.raw_markdown])
            })
            .collect();
        Ok(json!({ "text": raw_json(&skill), "views": views }))
    })();
    answer(built)
}

fn toggle(a: &Args) -> Answer {
    let project = project_with_ext(a.get("ext"))?;
    let id = text(a, "id")?;
    let flag = |key: &str| a.get(key).and_then(Value::as_bool).ok_or_else(|| missing(key));
    let (enabled, global_disabled) = (flag("enabled")?, flag("global_disabled")?);
    let result = (|| -> Result<Value, PluginError> {
        let tx = build_set_project_skill_enabled_transaction(&project, id, enabled, global_disabled)?;
        let before = read_project_skills_ext(&project)?;
        Ok(json!({
            "before": before.as_ref().map(raw_json),
            "override": before.and_then(|ext| ext.disabled_override(id)),
            "transaction": raw_json(&tx),
        }))
    })();
    answer(result)
}

/// The exact text, so that the order of keys is compared too.
fn raw_json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|e| format!("not JSON: {e}"))
}

/// `ext` is JSON text, so that both sides decode it themselves.
fn project_with_ext(ext: Option<&Value>) -> Result<Project, Fail> {
    let mut project = Project::new("Skills", TIMESTAMP)
        .map_err(|e| Fail::BadRequest(format!("project: {e}")))?;
    if let Some(value) = ext {
        let raw = value.as_str().ok_or_else(|| missing("ext"))?;
        project
            .ext
            .insert(SKILLS_EXT_NAMESPACE.to_string(), ext_value(raw)?);
    }
    Ok(project)
}

fn ext_value(raw: &str) -> Result<Value, Fail> {
    serde_json::from_str(raw).map_err(|_| missing("ext"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DiskArgs {
    #[serde(default)]
    max_bytes: Option<usize>,
    #[serde(default)]
    max_depth: Option<usize>,
    #[serde(default)]
    max_files: Option<usize>,
    #[serde(default)]
    max_skill_bytes: Option<usize>,
    steps: Vec<Step>,
}

/// Paths are relative to a new folder.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "do", rename_all = "snake_case")]
enum Step {
    Mkdir { path: String },
    /// `hex` replaces `text`, and `hex_name` is a file name of raw bytes below `path`.
    Write {
        path: String,
        #[serde(default)]
        text: String,
        #[serde(default)]
        hex: Option<String>,
        #[serde(default)]
        hex_name: Option<String>,
        #[serde(default)]
        mode: Option<u32>,
    },
    Symlink { path: String, target: String },
    /// Saves a `zonda.json` with this `ext["zonda.skills"]`.
    Project { path: String, #[serde(default)] ext: Option<String> },
    SetEnabled { id: String, enabled: bool },
    Save { path: String },
    Load { path: String },
    Discover { #[serde(default)] global: Option<String>, #[serde(default)] project: Option<String> },
    /// Applies the state in memory (`user`), this `ext["zonda.skills"]` (`project`), or `both` to the
    /// last discovery.
    Apply { what: String, #[serde(default)] ext: Option<String> },
    Look { id: String },
}

fn disk(a: &Args) -> Answer {
    let args: DiskArgs = serde_json::from_value(Value::Object(a.clone()))
        .map_err(|e| Fail::BadRequest(format!("skill.disk arguments: {e}")))?;
    let default = PluginParseLimits::default();
    let limits = PluginParseLimits {
        max_bytes: args.max_bytes.unwrap_or(default.max_bytes),
        max_depth: args.max_depth.unwrap_or(default.max_depth),
        max_files: args.max_files.unwrap_or(default.max_files),
        max_skill_bytes: args.max_skill_bytes.unwrap_or(default.max_skill_bytes),
    };
    let nonce = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("zonda-skills-{}-{nonce}", std::process::id()));
    fs::create_dir_all(&root).map_err(|e| Fail::BadRequest(format!("skill.disk folder: {e}")))?;
    let root = fs::canonicalize(&root)
        .map_err(|e| Fail::BadRequest(format!("skill.disk folder: {e}")))?;
    let done = disk_steps(&root, limits, &args.steps);
    let _ = fs::remove_dir_all(&root);
    let steps = done?;
    let text = format!("{{\"steps\":[{}]}}", steps.join(","));
    Ok(text.replace(&*root.to_string_lossy(), "<ROOT>"))
}

fn disk_steps(root: &Path, limits: PluginParseLimits, steps: &[Step]) -> Result<Vec<String>, Fail> {
    let setup = |e: std::io::Error| Fail::BadRequest(format!("skill.disk set-up: {e}"));
    let at = |path: &str| if path.is_empty() { PathBuf::new() } else { root.join(path) };
    let mut state = GlobalSkillsState::empty();
    let mut registry: Option<PluginRegistry> = None;
    let mut out = Vec::new();
    for step in steps {
        let answer: Result<Value, PluginError> = match step {
            Step::Mkdir { path } => {
                fs::create_dir_all(at(path)).map_err(setup)?;
                continue;
            }
            Step::Write { path, text, hex, hex_name, mode } => {
                let mut target = at(path);
                if let Some(name) = hex_name {
                    target.push(OsStr::from_bytes(&unhex(name)?));
                }
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(setup)?;
                }
                let content = match hex {
                    Some(hex) => unhex(hex)?,
                    None => text.as_bytes().to_vec(),
                };
                let mut open = OpenOptions::new();
                open.write(true).create(true).truncate(true).mode(mode.unwrap_or(0o666));
                let mut file = open.open(&target).map_err(setup)?;
                file.write_all(&content).map_err(setup)?;
                continue;
            }
            Step::Symlink { path, target } => {
                let link = at(path);
                if let Some(parent) = link.parent() {
                    fs::create_dir_all(parent).map_err(setup)?;
                }
                symlink(target, link).map_err(setup)?;
                continue;
            }
            Step::Project { path, ext } => {
                let mut project = project_with_ext(None)?;
                if let Some(raw) = ext {
                    project.ext.insert(SKILLS_EXT_NAMESPACE.to_string(), ext_value(raw)?);
                }
                fs::create_dir_all(at(path)).map_err(setup)?;
                save_project_dir(&at(path), &project)
                    .map_err(|e| Fail::BadRequest(format!("skill.disk project: {e}")))?;
                continue;
            }
            Step::SetEnabled { id, enabled } => state
                .set_enabled(id, *enabled)
                .map(|()| json!([raw_json(&state), state.is_disabled(id)])),
            Step::Save { path } => state.save(&at(path)).map(|saved| saved_file(&at(path), &saved)),
            Step::Load { path } => GlobalSkillsState::load_with_limits(&at(path), limits).map(|loaded| {
                state = loaded;
                json!(raw_json(&state))
            }),
            Step::Discover { global, project } => {
                let global = global.as_deref().map(at);
                let project = project.as_deref().map(at);
                PluginRegistry::discover_with_limits(global.as_deref(), project.as_deref(), limits)
                    .map(|found| {
                        let answer = registry_answer(&found);
                        registry = Some(found);
                        answer
                    })
            }
            Step::Apply { what, ext } => {
                let found = registry
                    .as_mut()
                    .ok_or_else(|| Fail::BadRequest("skill.disk: nothing discovered".into()))?;
                let ext: Option<ProjectSkillsExt> = match ext {
                    None => None,
                    Some(raw) => {
                        let with_ext = project_with_ext(Some(&json!(raw)))?;
                        read_project_skills_ext(&with_ext)
                            .map_err(|e| Fail::BadRequest(format!("skill.disk ext: {e}")))?
                    }
                };
                match what.as_str() {
                    "both" => found.apply_disable_state(&state, ext.as_ref()),
                    "user" => found.apply_global_disable_state(&state),
                    "project" => found.apply_project_disable_state(ext.as_ref()),
                    _ => return Err(missing("what")),
                }
                Ok(registry_answer(found))
            }
            Step::Look { id } => {
                let found = registry
                    .as_ref()
                    .ok_or_else(|| Fail::BadRequest("skill.disk: nothing discovered".into()))?;
                Ok(json!([found.skill(id).is_some(), found.active_skill(id).is_some()]))
            }
        };
        out.push(match answer {
            Ok(value) => format!("{{\"ok\":{value}}}"),
            Err(e) => error_step(&e),
        });
    }
    Ok(out)
}

/// What `save` left behind: its answer, the bytes, the permissions, and every name beside it.
fn saved_file(dir: &Path, saved: &Path) -> Value {
    let mode = fs::metadata(saved).map(|m| m.permissions().mode() & 0o777).unwrap_or(0);
    let mut names: Vec<String> = fs::read_dir(dir)
        .map(|all| all.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    names.sort();
    json!([saved.to_string_lossy(), fs::read_to_string(saved).unwrap_or_default(), mode, names])
}

fn registry_answer(registry: &PluginRegistry) -> Value {
    let skills: Vec<Value> = registry.skills().into_iter().map(skill_answer).collect();
    let active: Vec<&str> = registry.active_skills().iter().map(|s| s.skill.id.as_str()).collect();
    let warnings: Vec<Value> = registry
        .warnings()
        .iter()
        .filter(|w| !of_a_plugin(&w.message))
        .map(|w| {
            let mut w = w.clone();
            w.message = without_foreign_text(&w.message);
            json!(raw_json(&w))
        })
        .collect();
    json!({ "skills": skills, "active": active, "warnings": warnings })
}

/// The built-in texts differ on purpose (`blood/harness/export/edits/skills.json`), so of a built-in
/// skill only the state is compared.
fn skill_answer(resolved: &ResolvedSkill) -> Value {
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
    json!([raw_json(resolved), raw_json(&resolved.with_locale("es"))])
}

/// Warnings of `scan_parent_plugins_dir`, which looks for other plugins in the same folders.
fn of_a_plugin(message: &str) -> bool {
    [
        "failed to canonicalize plugin parent directory",
        "plugin parent path is not",
        "plugins directory",
        "plugins path exists",
        "failed to read plugin",
        "dangling symlink or unreadable plugin entry",
        "failed to resolve plugin entry",
        "plugin entry escapes",
    ]
    .iter()
    .any(|start| message.starts_with(start))
}

/// Cuts off the words of serde_json and of the system, which Blood says differently.
fn without_foreign_text(message: &str) -> String {
    for start in [
        "malformed plugin manifest JSON: ",
        "failed to read project skill overrides from zonda.json: malformed zonda.json: ",
        "failed to read project skill overrides from zonda.json: invalid UTF-8 in project document: ",
        "failed to canonicalize global config directory: ",
        "failed to canonicalize project directory: ",
        "failed to read skills directory: ",
    ] {
        if message.starts_with(start) {
            return format!("{start}<foreign>");
        }
    }
    for start in [
        "I/O error at ",
        "failed to read project skill overrides from zonda.json: I/O error at ",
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

fn error_step(e: &PluginError) -> String {
    let mut out = format!(
        "{{\"err\":{{\"kind\":{},\"message\":{}",
        json!(variants(e)),
        json!(e.to_string())
    );
    if let Some(source) = e.source()
        && let Some(class) = foreign_class(source)
    {
        out += &format!(
            ",\"foreign\":{{\"class\":{},\"text\":{}}}",
            json!(class),
            json!(source.to_string())
        );
    }
    out + "}}"
}

fn unhex(hex: &str) -> Result<Vec<u8>, Fail> {
    let mut args = Args::new();
    args.insert("hex".to_string(), json!(hex));
    bytes(&args)
}
