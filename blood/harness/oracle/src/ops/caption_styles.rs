//! `zonda-plugin` animated caption styles: hex colors, manifest parsing, discovery, and apply transactions.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zonda_doc::Project;
use zonda_plugin::{
    ApplyCaptionStyleOptions, CaptionStylePackManifest, DEFAULT_MAX_PLUGIN_FILES,
    DEFAULT_MAX_PLUGIN_MANIFEST_BYTES, DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH, PluginParseLimits,
    PluginRegistry, PluginWarning, PluginWarningCode, ResolvedCaptionStyle, parse_hex_color,
};

use super::{Table, answer, bad, bytes, domain, missing, ok, text};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[
    ("caption_styles.hex", hex_color),
    ("caption_styles.parse", parse_manifest),
    ("caption_styles.apply", apply_caption_style),
    ("caption_styles.discover", discover_caption_styles),
];

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn hex_color(a: &Args) -> Answer {
    answer(parse_hex_color(text(a, "text")?))
}

fn parse_manifest(a: &Args) -> Answer {
    let limits = parse_limits(a)?;
    let raw = bytes(a)?;
    answer(CaptionStylePackManifest::from_json_bytes_with_limits(
        &raw, limits,
    ))
}

fn apply_caption_style(a: &Args) -> Answer {
    let project_json = text(a, "project")?;
    let mut project = Project::from_json_str(project_json)
        .map_err(|e| Fail::BadRequest(format!("invalid project fixture: {e}")))?;

    if let Some(raw_ext_val) = a.get("raw_ext") {
        let raw_ext_str = raw_ext_val
            .as_str()
            .ok_or_else(|| missing("raw_ext"))?;
        let parsed: Value = serde_json::from_str(raw_ext_str)
            .map_err(|e| Fail::BadRequest(format!("invalid raw_ext: {e}")))?;
        project
            .ext
            .insert(zonda_doc::CAPTION_STYLE_EXT_NAMESPACE.to_string(), parsed);
    }

    let options_val = a.get("options").ok_or_else(|| missing("options"))?;
    let options: ApplyCaptionStyleOptions = serde_json::from_value(options_val.clone())
        .map_err(|e| Fail::BadRequest(format!("invalid options: {e}")))?;

    let mode = a.get("mode").and_then(Value::as_str).unwrap_or("transaction");

    if let Some(custom_val) = a.get("custom_manifest") {
        let custom_str = custom_val
            .as_str()
            .ok_or_else(|| missing("custom_manifest"))?;
        let manifest = CaptionStylePackManifest::from_json_str(custom_str)
            .map_err(|e| Fail::BadRequest(format!("invalid custom_manifest: {e}")))?;
        let preset = manifest
            .caption_styles
            .first()
            .ok_or_else(|| Fail::BadRequest("custom_manifest has no presets".to_string()))?;
        let plugin_id = a
            .get("plugin_id")
            .and_then(Value::as_str)
            .unwrap_or(&manifest.id);
        return match mode {
            "commands" => answer(preset.apply_commands(plugin_id, &project, &options)),
            "transaction" => {
                let tx = domain(preset.build_apply_transaction(plugin_id, &project, &options))?;
                let pretty = tx
                    .to_json_pretty()
                    .map_err(|e| Fail::BadRequest(format!("tx pretty: {e}")))?;
                ok(pretty)
            }
            other => bad(format!("unknown mode `{other}`")),
        };
    }

    let preset_id = text(a, "preset_id")?;
    let registry = PluginRegistry::discover(None, None)
        .map_err(|e| Fail::BadRequest(format!("builtin registry failed: {e}")))?;

    match mode {
        "commands" => answer(registry.apply_caption_style_commands(preset_id, &project, &options)),
        "transaction" => {
            let tx = domain(
                registry.build_apply_caption_style_transaction(preset_id, &project, &options),
            )?;
            let pretty = tx
                .to_json_pretty()
                .map_err(|e| Fail::BadRequest(format!("tx pretty: {e}")))?;
            ok(pretty)
        }
        other => bad(format!("unknown mode `{other}`")),
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiscoverLimitsArg {
    #[serde(default = "default_max_bytes")]
    max_bytes: u64,
    #[serde(default = "default_max_depth")]
    max_depth: u64,
    #[serde(default = "default_max_files")]
    max_files: u64,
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

impl Default for DiscoverLimitsArg {
    fn default() -> Self {
        Self {
            max_bytes: default_max_bytes(),
            max_depth: default_max_depth(),
            max_files: default_max_files(),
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
    limits: Option<DiscoverLimitsArg>,
    #[serde(default)]
    files: Vec<SetupFile>,
}

fn default_true() -> bool {
    true
}

#[derive(Serialize)]
struct DiscoverReply {
    caption_styles: Vec<ResolvedCaptionStyle>,
    warnings: Vec<PluginWarning>,
}

fn discover_caption_styles(a: &Args) -> Answer {
    let args: DiscoverArgs = serde_json::from_value(Value::Object(a.clone()))
        .map_err(|e| Fail::BadRequest(format!("caption_styles.discover arguments: {e}")))?;

    let lim_arg = args.limits.unwrap_or_default();
    let limits = PluginParseLimits {
        max_bytes: lim_arg.max_bytes as usize,
        max_depth: lim_arg.max_depth as usize,
        max_files: lim_arg.max_files as usize,
        ..PluginParseLimits::default()
    };

    let root = temp_root();
    if let Err(e) = fs::create_dir_all(&root) {
        return bad(format!("caption_styles temp dir: {e}"));
    }
    let result = run_discover(&root, &args, limits);
    let _ = fs::remove_dir_all(&root);
    result
}

fn run_discover(root: &Path, args: &DiscoverArgs, limits: PluginParseLimits) -> Answer {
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

    let reg = domain(PluginRegistry::discover_with_limits(
        global_path.as_deref(),
        project_path.as_deref(),
        limits,
    ))?;

    let root_canon = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let root_str = root_canon.to_string_lossy().into_owned();
    let raw_root_str = root.to_string_lossy().into_owned();

    let styles: Vec<ResolvedCaptionStyle> = reg
        .caption_styles()
        .into_iter()
        .cloned()
        .map(|mut s| {
            s.manifest_path = s
                .manifest_path
                .map(|p| normalize_root(&p, &root_str, &raw_root_str));
            s
        })
        .collect();

    let warnings: Vec<PluginWarning> = reg
        .warnings()
        .iter()
        .cloned()
        .map(|mut w| {
            w.path = normalize_root(&w.path, &root_str, &raw_root_str);
            w.message = normalize_warning_message(
                w.code,
                &normalize_root(&w.message, &root_str, &raw_root_str),
            );
            w
        })
        .collect();

    ok(DiscoverReply {
        caption_styles: styles,
        warnings,
    })
}

fn normalize_root(text: &str, canon_root: &str, raw_root: &str) -> String {
    let s = text.replace(canon_root, "<root>");
    s.replace(raw_root, "<root>")
}

fn normalize_warning_message(code: PluginWarningCode, message: &str) -> String {
    if code == PluginWarningCode::MalformedManifest {
        if message.starts_with("malformed plugin manifest JSON: ") {
            return "malformed plugin manifest JSON: <foreign>".to_string();
        }
        if message.starts_with("invalid UTF-8 in plugin manifest: ") {
            return "invalid UTF-8 in plugin manifest: <foreign>".to_string();
        }
    }
    if code == PluginWarningCode::IoError && message.starts_with("I/O error at ") {
        if let Some(colon) = message.find(": ") {
            return format!("{}: <foreign>", &message[..colon]);
        }
    }
    message.to_string()
}

fn temp_root() -> PathBuf {
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    PathBuf::from(format!(
        "/tmp/zonda-caption-styles-oracle-{}-{n}",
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

fn parse_limits(a: &Args) -> Result<PluginParseLimits, Fail> {
    let max_bytes = opt_u64(a, "max_bytes")?.unwrap_or(DEFAULT_MAX_PLUGIN_MANIFEST_BYTES as u64);
    let max_depth = opt_u64(a, "max_depth")?.unwrap_or(DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH as u64);
    let max_bytes = usize::try_from(max_bytes)
        .map_err(|_| Fail::BadRequest("max_bytes is too large".to_string()))?;
    let max_depth = usize::try_from(max_depth)
        .map_err(|_| Fail::BadRequest("max_depth is too large".to_string()))?;
    Ok(PluginParseLimits {
        max_bytes,
        max_depth,
        ..PluginParseLimits::default()
    })
}

fn opt_u64(a: &Args, key: &str) -> Result<Option<u64>, Fail> {
    match a.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| Fail::BadRequest(format!("missing or wrong argument `{key}`"))),
    }
}
