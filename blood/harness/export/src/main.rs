//! Writes the Rust tables that F3 turns into data: the command JSON Schema, the MCP tool
//! descriptors, the built-in plugin manifests, starter skills (edited by `edits/skills.json`),
//! the daemon's built-in commands, and the built-in effect WGSL texts and digests.
//!
//! Run it through `blood/harness/export/run` (writes `blood/pkg/data/*.json` and regenerates the
//! embedded `.blood` text), or with `--check` to compare the committed JSON with what Rust says.

mod error {
    #[allow(dead_code)]
    #[derive(Debug)]
    pub enum DaemonError {
        InvalidCommandDescriptor {
            field: &'static str,
            reason: &'static str,
        },
    }
}

#[allow(dead_code)]
#[path = "../../../../crates/zondad/src/commands.rs"]
mod commands;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use zonda_plugin::{
    LocalizedSkillVariant, MarkdownSkill, builtin_caption_styles_manifest,
    builtin_image_gen_starter_templates, builtin_platform_presets_manifest,
    builtin_shader_pack_manifest, builtin_starter_skills, builtin_video_gen_starter_manifest,
    builtin_whisper_media_tool_manifest, starter_image_gen_byok_manifest,
    starter_image_gen_local_manifest,
};

const DROPPED_TOOLS: [&str; 4] = [
    "apply_brand_kit",
    "create_brand_kit",
    "instantiate_copy_template",
    "evaluate_copy_guide",
];

const COMMAND_CATEGORIES: [&str; 12] = [
    "project",
    "deliverable",
    "composition",
    "page",
    "layer",
    "timeline",
    "audio",
    "variable",
    "copy_doc",
    "media",
    "transcript",
    "restore",
];

const CURRENT_VERSION: &str = "current";
const LEGACY_VERSION: &str = "0.2.0-0.3.0";

/// The six digests from section 3, "Built-in effects", of the Phase 2 plan.
const EXPECTED_EFFECT_DIGESTS: [(&str, &str, &str); 6] = [
    (
        "color-grade",
        CURRENT_VERSION,
        "79d7636d8184d2f2f934a2ed9aff75b90642d1bb9adf982ee495848d05559268",
    ),
    (
        "vignette",
        CURRENT_VERSION,
        "1adb23626d4ceb9335a12af4e64ae32aa9feb77eccb3525d3546e7e6a7fe77d9",
    ),
    (
        "crossfade",
        CURRENT_VERSION,
        "3c352ee1d738cb7fb810656ecbac3a083b39440f74aaf681b43ff5ea4332f7db",
    ),
    (
        "wipe-horizontal",
        CURRENT_VERSION,
        "8babb1375d47b6289e9db2b6a3b1749908474cf4c48d30cadadf0de3a4adce11",
    ),
    (
        "crossfade",
        LEGACY_VERSION,
        "bd4d7b389cf12883ade85621050eedd6afa813d3a876889fd7abd71854049e5a",
    ),
    (
        "wipe-horizontal",
        LEGACY_VERSION,
        "43d441f6c23e3dc843eaca977cf783029e0b807d7d9bdcbbbab2431bc9973535",
    ),
];

#[derive(Serialize)]
struct CommandVariantMeta {
    category: String,
    tag: String,
    title: String,
}

#[derive(Serialize)]
struct CommandIndex {
    categories: Vec<String>,
    variants: Vec<CommandVariantMeta>,
}

#[derive(Serialize)]
struct DigestEntry {
    filter: String,
    sha256: String,
}

#[derive(Serialize)]
struct SchemaDigests {
    no_filter: String,
    categories: Vec<DigestEntry>,
    commands: Vec<DigestEntry>,
    titles: Vec<DigestEntry>,
    unknown: Vec<DigestEntry>,
}

#[derive(Serialize)]
struct EffectRecord {
    id: String,
    kind: String,
    version: String,
    sha256: String,
    wgsl: String,
}

#[derive(Deserialize)]
struct SkillEdit {
    skill: String,
    locale: String,
    old: String,
    new: String,
}

#[derive(Deserialize)]
struct ToolEdit {
    tool: String,
    old: String,
    new: String,
}

struct FileEntry {
    name: &'static str,
    content: String,
}

fn main() -> ExitCode {
    let mut check = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--check" => check = true,
            other => {
                eprintln!("export: unknown argument {other:?}");
                eprintln!("usage: zonda-export [--check]");
                return ExitCode::from(2);
            }
        }
    }

    let data_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../pkg/data");
    let files = match generate() {
        Ok(files) => files,
        Err(err) => {
            eprintln!("export: {err}");
            return ExitCode::from(1);
        }
    };

    if check {
        check_files(&data_dir, &files)
    } else {
        write_files(&data_dir, &files)
    }
}

fn generate() -> Result<Vec<FileEntry>, String> {
    let mut files = Vec::new();

    let (schema_text, index_text, digests_text) = command_schema_files()?;
    files.push(FileEntry {
        name: "command_schema.json",
        content: schema_text,
    });
    files.push(FileEntry {
        name: "command_index.json",
        content: index_text,
    });
    files.push(FileEntry {
        name: "command_schema_digests.json",
        content: digests_text,
    });

    let tools_text = tool_descriptors_file()?;
    files.push(FileEntry {
        name: "tool_descriptors.json",
        content: tools_text,
    });

    let platform_presets = to_json(&builtin_platform_presets_manifest())?;
    let whisper = to_json(&builtin_whisper_media_tool_manifest())?;
    let video_gen = to_json(&builtin_video_gen_starter_manifest())?;
    let image_gen_byok = to_json(&starter_image_gen_byok_manifest())?;
    let image_gen_local = to_json(&starter_image_gen_local_manifest())?;
    let image_gen_templates = to_json(&builtin_image_gen_starter_templates())?;
    let caption_styles = to_json(&builtin_caption_styles_manifest())?;
    let shader_pack = to_json(&builtin_shader_pack_manifest())?;

    let skills_text = starter_skills_file()?;

    let commands = builtin_commands_file()?;
    let effects = effects_file()?;

    files.extend([
        FileEntry {
            name: "builtin_commands.json",
            content: commands,
        },
        FileEntry {
            name: "builtin_effects.json",
            content: effects,
        },
        FileEntry {
            name: "builtin_platform_presets.json",
            content: platform_presets,
        },
        FileEntry {
            name: "builtin_whisper.json",
            content: whisper,
        },
        FileEntry {
            name: "builtin_video_gen.json",
            content: video_gen,
        },
        FileEntry {
            name: "builtin_image_gen_byok.json",
            content: image_gen_byok,
        },
        FileEntry {
            name: "builtin_image_gen_local.json",
            content: image_gen_local,
        },
        FileEntry {
            name: "builtin_image_gen_templates.json",
            content: image_gen_templates,
        },
        FileEntry {
            name: "builtin_starter_skills.json",
            content: skills_text,
        },
        FileEntry {
            name: "builtin_caption_styles.json",
            content: caption_styles,
        },
        FileEntry {
            name: "builtin_shader_pack.json",
            content: shader_pack,
        },
    ]);

    Ok(files)
}

fn command_schema_files() -> Result<(String, String, String), String> {
    let schema = zonda_proto::command_json_schema(None);
    let schema_text = to_json(&schema)?;
    let one_of = schema
        .get("oneOf")
        .and_then(Value::as_array)
        .ok_or_else(|| "command schema has no oneOf array".to_string())?;

    let mut tag_category = BTreeMap::new();
    for category in COMMAND_CATEGORIES {
        let filtered = zonda_proto::command_json_schema(Some(category));
        let variants = filtered
            .get("oneOf")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("command schema category {category:?} has no oneOf"))?;
        if variants.is_empty() {
            return Err(format!("command schema category {category:?} is empty"));
        }
        for variant in variants {
            let tag = variant
                .get("properties")
                .and_then(|v| v.get("type"))
                .and_then(|v| v.get("const"))
                .and_then(Value::as_str)
                .ok_or_else(|| "command schema variant has no tag".to_string())?;
            if let Some(previous) = tag_category.insert(tag.to_string(), category.to_string()) {
                return Err(format!(
                    "command {tag:?} is in two categories: {previous} and {category}"
                ));
            }
        }
    }

    let mut variants = Vec::with_capacity(one_of.len());
    for variant in one_of {
        let tag = variant
            .get("properties")
            .and_then(|v| v.get("type"))
            .and_then(|v| v.get("const"))
            .and_then(Value::as_str)
            .ok_or_else(|| "command schema variant has no tag".to_string())?;
        let title = variant
            .get("title")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("command schema variant {tag:?} has no title"))?;
        let category = tag_category
            .get(tag)
            .ok_or_else(|| format!("command {tag:?} has no category in the probe"))?;
        variants.push(CommandVariantMeta {
            category: category.clone(),
            tag: tag.to_string(),
            title: title.to_string(),
        });
    }
    if variants.len() != tag_category.len() {
        return Err(format!(
            "command schema has {} oneOf entries but the category probe found {}",
            variants.len(),
            tag_category.len()
        ));
    }

    let index = CommandIndex {
        categories: COMMAND_CATEGORIES.iter().map(|s| s.to_string()).collect(),
        variants,
    };
    let index_text = to_json(&index)?;

    let mut category_digests = Vec::with_capacity(COMMAND_CATEGORIES.len());
    for category in COMMAND_CATEGORIES {
        category_digests.push(DigestEntry {
            filter: category.to_string(),
            sha256: filtered_digest(category)?,
        });
    }
    let mut command_digests = Vec::with_capacity(index.variants.len());
    let mut title_digests = Vec::with_capacity(index.variants.len());
    for variant in &index.variants {
        command_digests.push(DigestEntry {
            filter: variant.tag.clone(),
            sha256: filtered_digest(&variant.tag)?,
        });
        title_digests.push(DigestEntry {
            filter: variant.title.clone(),
            sha256: filtered_digest(&variant.title)?,
        });
    }
    let unknown = vec![DigestEntry {
        filter: "not_a_command".to_string(),
        sha256: filtered_digest("not_a_command")?,
    }];
    let digests = SchemaDigests {
        no_filter: sha256_hex(schema_text.as_bytes()),
        categories: category_digests,
        commands: command_digests,
        titles: title_digests,
        unknown,
    };
    Ok((schema_text, index_text, to_json(&digests)?))
}

fn filtered_digest(filter: &str) -> Result<String, String> {
    let value = zonda_proto::command_json_schema(Some(filter));
    Ok(sha256_hex(to_json(&value)?.as_bytes()))
}

fn tool_descriptors_file() -> Result<String, String> {
    let mut tools = zonda_acp::zonda_mcp_tool_descriptors();
    let before = tools.len();
    for dropped in DROPPED_TOOLS {
        if !tools.iter().any(|tool| tool.name == dropped) {
            return Err(format!(
                "tool {dropped:?} is no longer in the Rust descriptors"
            ));
        }
    }
    tools.retain(|tool| !DROPPED_TOOLS.contains(&tool.name.as_str()));
    if tools.len() + DROPPED_TOOLS.len() != before {
        return Err(format!(
            "filtering dropped tools changed {before} to {}, expected {}",
            tools.len(),
            before - DROPPED_TOOLS.len()
        ));
    }

    let list_plugins = tools
        .iter_mut()
        .find(|tool| tool.name == zonda_acp::MCP_TOOL_LIST_PLUGINS)
        .ok_or_else(|| "list_plugins descriptor is missing".to_string())?;
    let old_description = "List loaded declarative packs (Brand Kits, Platform Presets, caption styles, shaders, social copy templates, media tools, and active/disabled skills).";
    let new_description = "List loaded declarative packs (Platform Presets, caption styles, shaders, media tools, and active/disabled skills).";
    if list_plugins.description != old_description {
        return Err(format!(
            "list_plugins description changed: {:?}",
            list_plugins.description
        ));
    }
    list_plugins.description = new_description.to_string();

    let kinds = list_plugins
        .input_schema
        .pointer_mut("/properties/kind/enum")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| "list_plugins kind enum is missing".to_string())?;
    let kinds_before = kinds.len();
    for dropped_kind in ["brand_kits", "social_copy"] {
        if !kinds.iter().any(|kind| kind.as_str() == Some(dropped_kind)) {
            return Err(format!(
                "list_plugins kind {dropped_kind:?} is no longer in the Rust descriptor"
            ));
        }
    }
    kinds.retain(|kind| !matches!(kind.as_str(), Some("brand_kits" | "social_copy")));
    if kinds.len() + 2 != kinds_before {
        return Err(format!(
            "filtering list_plugins kinds changed {kinds_before} to {}",
            kinds.len()
        ));
    }

    let edits_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("edits/tools.json");
    let edits_text = fs::read_to_string(&edits_path)
        .map_err(|err| format!("cannot read {}: {err}", edits_path.display()))?;
    let edits: Vec<ToolEdit> = serde_json::from_str(&edits_text)
        .map_err(|err| format!("cannot parse {}: {err}", edits_path.display()))?;
    let mut applied = vec![false; edits.len()];
    for edit in &edits {
        let tool = tools
            .iter_mut()
            .find(|tool| tool.name == edit.tool)
            .ok_or_else(|| format!("tool edit names missing tool {:?}", edit.tool))?;
        if tool.description != edit.old {
            return Err(format!(
                "tool edit no longer matches in {}: {:?}",
                edit.tool, edit.old
            ));
        }
        tool.description = edit.new.clone();
        let index = edits
            .iter()
            .position(|candidate| {
                candidate.tool == edit.tool
                    && candidate.old == edit.old
                    && candidate.new == edit.new
            })
            .ok_or_else(|| "internal error: tool edit not found".to_string())?;
        applied[index] = true;
    }
    for (edit, was_applied) in edits.iter().zip(applied) {
        if !was_applied {
            return Err(format!(
                "tool edit for {} was never applied: {:?}",
                edit.tool, edit.old
            ));
        }
    }

    let text = to_json(&tools)?;
    forbidden_check("tools", &text)?;
    Ok(text)
}

fn starter_skills_file() -> Result<String, String> {
    let edits_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("edits/skills.json");
    let edits_text = fs::read_to_string(&edits_path)
        .map_err(|err| format!("cannot read {}: {err}", edits_path.display()))?;
    let edits: Vec<SkillEdit> = serde_json::from_str(&edits_text)
        .map_err(|err| format!("cannot parse {}: {err}", edits_path.display()))?;
    let mut grouped: BTreeMap<(String, String), Vec<&SkillEdit>> = BTreeMap::new();
    for edit in &edits {
        grouped
            .entry((edit.skill.clone(), edit.locale.clone()))
            .or_default()
            .push(edit);
    }

    let skills = builtin_starter_skills().map_err(|err| format!("starter skills: {err}"))?;
    let mut applied = vec![false; edits.len()];
    let mut result = Vec::with_capacity(skills.len());
    for mut skill in skills {
        let id = skill.id.clone();
        let variants = std::mem::take(&mut skill.localized);
        if variants.is_empty() {
            return Err(format!("starter skill {id:?} has no localized texts"));
        }
        let mut localized = BTreeMap::new();
        let mut default_skill: Option<MarkdownSkill> = None;
        for (locale, variant) in variants {
            let key = (id.clone(), locale.clone());
            let entries = grouped.get(&key).ok_or_else(|| {
                format!("starter skill {id:?} locale {locale:?} has no edits in edits/skills.json")
            })?;
            let mut raw = variant.raw_markdown.clone();
            for edit in entries {
                if !raw.contains(&edit.old) {
                    return Err(format!(
                        "skill edit no longer matches in {id} / {locale}: {:?}",
                        edit.old
                    ));
                }
                raw = raw.replace(&edit.old, &edit.new);
                let index = edits
                    .iter()
                    .position(|candidate| {
                        candidate.skill == edit.skill
                            && candidate.locale == edit.locale
                            && candidate.old == edit.old
                            && candidate.new == edit.new
                    })
                    .ok_or_else(|| "internal error: edit not found".to_string())?;
                applied[index] = true;
            }
            let parsed = MarkdownSkill::parse_str(&raw, Some(&id))
                .map_err(|err| format!("edited skill {id}/{locale} is invalid: {err}"))?;
            if parsed.id != id {
                return Err(format!(
                    "edited skill {id}/{locale} changed its id to {:?}",
                    parsed.id
                ));
            }
            localized.insert(
                locale.clone(),
                LocalizedSkillVariant {
                    name: parsed.name.clone(),
                    description: parsed.description.clone(),
                    body: parsed.body.clone(),
                    raw_markdown: parsed.raw_markdown.clone(),
                },
            );
            if locale == "en" {
                default_skill = Some(parsed);
            }
        }
        let Some(mut base) = default_skill else {
            return Err(format!("starter skill {id:?} has no en locale"));
        };
        base.localized = localized;
        base.validate()
            .map_err(|err| format!("edited skill {id:?} is invalid: {err}"))?;
        result.push(base);
    }
    for (edit, was_applied) in edits.iter().zip(applied) {
        if !was_applied {
            return Err(format!(
                "skill edit for {} / {} was never applied: {:?}",
                edit.skill, edit.locale, edit.old
            ));
        }
    }

    let text = to_json(&result)?;
    forbidden_check("skills", &text)?;
    Ok(text)
}

fn builtin_commands_file() -> Result<String, String> {
    let registry = commands::CommandRegistry::with_builtin_commands();
    let mut commands = registry.descriptors();
    let before = commands.len();
    commands.retain(|command| command.id != "brand_kit.apply");
    if commands.len() + 1 != before {
        return Err(format!(
            "brand_kit.apply was not in the built-in commands (had {before})"
        ));
    }
    to_json(&commands)
}

fn effects_file() -> Result<String, String> {
    let mut records = Vec::new();
    let manifest = builtin_shader_pack_manifest();
    for entry in &manifest.shaders {
        let wgsl = entry
            .wgsl_inline
            .clone()
            .ok_or_else(|| format!("built-in shader {:?} has no inline WGSL", entry.id))?;
        let kind = match serde_json::to_value(entry.kind) {
            Ok(Value::String(kind)) => kind,
            _ => return Err(format!("built-in shader {:?} has no kind", entry.id)),
        };
        records.push(EffectRecord {
            sha256: sha256_hex(wgsl.as_bytes()),
            id: entry.id.clone(),
            kind,
            version: CURRENT_VERSION.to_string(),
            wgsl,
        });
    }
    if records.len() != 4 {
        return Err(format!(
            "built-in shader pack has {} shaders, expected 4",
            records.len()
        ));
    }

    let legacy = [
        (
            "crossfade",
            "crossfade.wgsl",
            include_str!("../legacy/crossfade.wgsl"),
        ),
        (
            "wipe-horizontal",
            "wipe-horizontal.wgsl",
            include_str!("../legacy/wipe-horizontal.wgsl"),
        ),
    ];
    for (id, file, wgsl) in legacy {
        if wgsl.is_empty() {
            return Err(format!("legacy effect {file} is empty"));
        }
        records.push(EffectRecord {
            id: id.to_string(),
            kind: "transition".to_string(),
            version: LEGACY_VERSION.to_string(),
            sha256: sha256_hex(wgsl.as_bytes()),
            wgsl: wgsl.to_string(),
        });
    }

    for (id, version, expected) in EXPECTED_EFFECT_DIGESTS {
        let record = records
            .iter()
            .find(|record| record.id == id && record.version == version)
            .ok_or_else(|| format!("effect {id} {version} is missing"))?;
        if record.sha256 != expected {
            return Err(format!(
                "effect {id} {version} digest is {}, expected {expected}",
                record.sha256
            ));
        }
    }
    to_json(&records)
}

fn forbidden_check(label: &str, text: &str) -> Result<(), String> {
    let lower = text.to_ascii_lowercase();
    for needle in [
        "brand kit",
        "kit de marca",
        "apply_brand_kit",
        "create_brand_kit",
        "instantiate_copy_template",
        "evaluate_copy_guide",
        "pdf",
    ] {
        if lower.contains(needle) {
            return Err(format!("{label} contains forbidden text {needle:?}"));
        }
    }
    Ok(())
}

fn to_json<T: Serialize>(value: &T) -> Result<String, String> {
    serde_json::to_string(value).map_err(|err| format!("JSON serialization failed: {err}"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn check_files(data_dir: &Path, files: &[FileEntry]) -> ExitCode {
    let mut stale = 0;
    for file in files {
        let path = data_dir.join(file.name);
        match fs::read_to_string(&path) {
            Ok(actual) if actual == file.content => {}
            Ok(_) => {
                eprintln!("export: {} is out of date", file.name);
                stale += 1;
            }
            Err(err) => {
                eprintln!("export: cannot read {}: {err}", path.display());
                stale += 1;
            }
        }
    }
    if stale == 0 {
        println!("export: {} files match Rust", files.len());
        ExitCode::SUCCESS
    } else {
        eprintln!("export: {stale} file(s) differ; run blood/harness/export/run");
        ExitCode::from(1)
    }
}

fn write_files(data_dir: &Path, files: &[FileEntry]) -> ExitCode {
    if let Err(err) = fs::create_dir_all(data_dir) {
        eprintln!("export: cannot create {}: {err}", data_dir.display());
        return ExitCode::from(1);
    }
    for file in files {
        let path: PathBuf = data_dir.join(file.name);
        if let Err(err) = fs::write(&path, &file.content) {
            eprintln!("export: cannot write {}: {err}", path.display());
            return ExitCode::from(1);
        }
    }
    println!(
        "export: wrote {} files to {}",
        files.len(),
        data_dir.display()
    );
    ExitCode::SUCCESS
}
