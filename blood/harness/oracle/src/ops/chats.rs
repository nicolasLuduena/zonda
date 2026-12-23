//! `zonda-acp`: persisted `.zonda/chats/` chat threads.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zonda_acp::{
    AcpError, ChatParseLimits, ChatStore, ChatThread, ChatThreadSummary,
    DEFAULT_MAX_CHAT_FILE_BYTES, DEFAULT_MAX_CHAT_JSON_DEPTH, DEFAULT_MAX_TURNS_PER_THREAD,
    UnreadableChat,
};

use super::{Table, missing};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[
    ("chats.store", chats_store),
    ("chats.roundtrip", chats_roundtrip),
];

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitsArg {
    #[serde(default = "default_max_bytes")]
    max_bytes: u64,
    #[serde(default = "default_max_depth")]
    max_depth: u64,
    #[serde(default = "default_max_turns")]
    max_turns: u64,
}

fn default_max_bytes() -> u64 {
    DEFAULT_MAX_CHAT_FILE_BYTES as u64
}
fn default_max_depth() -> u64 {
    DEFAULT_MAX_CHAT_JSON_DEPTH as u64
}
fn default_max_turns() -> u64 {
    DEFAULT_MAX_TURNS_PER_THREAD as u64
}

impl LimitsArg {
    fn limits(&self) -> ChatParseLimits {
        ChatParseLimits {
            max_bytes: self.max_bytes as usize,
            max_depth: self.max_depth as usize,
            max_turns: self.max_turns as usize,
        }
    }
}

impl Default for LimitsArg {
    fn default() -> Self {
        Self {
            max_bytes: default_max_bytes(),
            max_depth: default_max_depth(),
            max_turns: default_max_turns(),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ActionArg {
    kind: String,
    path: Option<String>,
    text: Option<String>,
    hex: Option<String>,
    symlink: Option<String>,
    id: Option<String>,
    thread: Option<Value>,
    at_project: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoreArgs {
    #[serde(default)]
    dir: Option<String>,
    #[serde(default)]
    limits: Option<LimitsArg>,
    #[serde(default)]
    actions: Vec<ActionArg>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RoundtripArgs {
    thread: Value,
    #[serde(default)]
    limits: Option<LimitsArg>,
}

#[derive(Serialize)]
struct ScanReply {
    threads: Vec<ChatThreadSummary>,
    unreadable: Vec<UnreadableChat>,
    more_unreadable: usize,
}

fn chats_store(a: &Args) -> Answer {
    let args: StoreArgs = serde_json::from_value(Value::Object(a.clone()))
        .map_err(|e| Fail::BadRequest(format!("chats.store arguments: {e}")))?;
    let limits = args.limits.unwrap_or_default().limits();
    run_script(args.dir, limits, args.actions)
}

fn chats_roundtrip(a: &Args) -> Answer {
    let args: RoundtripArgs = serde_json::from_value(Value::Object(a.clone()))
        .map_err(|e| Fail::BadRequest(format!("chats.roundtrip arguments: {e}")))?;
    let limits = args.limits.unwrap_or_default().limits();
    let id = args
        .thread
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("missing-id")
        .to_string();
    let actions = vec![
        ActionArg {
            kind: "mkdir".to_string(),
            ..Default::default()
        },
        ActionArg {
            kind: "open".to_string(),
            ..Default::default()
        },
        ActionArg {
            kind: "save".to_string(),
            thread: Some(args.thread),
            ..Default::default()
        },
        ActionArg {
            kind: "load".to_string(),
            id: Some(id.clone()),
            ..Default::default()
        },
        ActionArg {
            kind: "scan".to_string(),
            ..Default::default()
        },
        ActionArg {
            kind: "list".to_string(),
            ..Default::default()
        },
        ActionArg {
            kind: "delete".to_string(),
            id: Some(id.clone()),
            ..Default::default()
        },
        ActionArg {
            kind: "load".to_string(),
            id: Some(id),
            ..Default::default()
        },
    ];
    run_script(None, limits, actions)
}

fn run_script(
    dir: Option<String>,
    limits: ChatParseLimits,
    actions: Vec<ActionArg>,
) -> Answer {
    let (project_path, norm_root, cleanup) = match dir {
        Some(dir) => (dir, None, None),
        None => {
            let root = temp_root();
            if let Err(e) = fs::create_dir_all(&root) {
                return Err(Fail::BadRequest(format!("chats temp dir: {e}")));
            }
            let project = join_path(&root, "project");
            (project, Some(root.clone()), Some(root))
        }
    };
    let mut steps: Vec<String> = Vec::new();
    let mut store: Option<ChatStore> = None;

    for action in actions {
        let step = match action.kind.as_str() {
            "mkdir" => {
                let target = if action.at_project {
                    project_path.clone()
                } else if let Some(path) = &action.path {
                    join_path(&project_path, path)
                } else {
                    project_path.clone()
                };
                match fs::create_dir_all(&target) {
                    Ok(()) => ok_bool(true),
                    Err(e) => error_step(&acp_io(&target, e)),
                }
            }
            "write" => write_action(&action, &project_path)?,
            "open" => {
                let store_path = match action.path.as_deref() {
                    Some(path) if !path.is_empty() && path != "." => {
                        join_path(&project_path, path)
                    }
                    _ => project_path.clone(),
                };
                match ChatStore::with_limits(Path::new(&store_path), limits) {
                    Ok(opened) => {
                        store = Some(opened);
                        ok_bool(true)
                    }
                    Err(e) => error_step(&e),
                }
            }
            "save" => {
                let thread_value = action
                    .thread
                    .as_ref()
                    .ok_or_else(|| missing("thread"))?;
                let thread: ChatThread =
                    serde_json::from_value(thread_value.clone()).map_err(|e| {
                        Fail::BadRequest(format!("chats.store thread: {e}"))
                    })?;
                let open = store
                    .as_ref()
                    .ok_or_else(|| Fail::BadRequest("chats.store: no open store".to_string()))?;
                match open.save_thread(&thread) {
                    Ok(path) => format!("{{\"ok\":{}}}", json!(path.to_string_lossy())),
                    Err(e) => error_step(&e),
                }
            }
            "load" => {
                let id = action.id.as_deref().ok_or_else(|| missing("id"))?;
                let open = store
                    .as_ref()
                    .ok_or_else(|| Fail::BadRequest("chats.store: no open store".to_string()))?;
                match open.load_thread(id) {
                    Ok(thread) => {
                        let text = serde_json::to_string(&thread)
                            .map_err(|e| Fail::BadRequest(format!("chats.store thread json: {e}")))?;
                        format!("{{\"ok\":{text}}}")
                    }
                    Err(e) => error_step(&e),
                }
            }
            "list" => {
                let open = store
                    .as_ref()
                    .ok_or_else(|| Fail::BadRequest("chats.store: no open store".to_string()))?;
                match open.list_threads() {
                    Ok(threads) => {
                        let text = serde_json::to_string(&threads)
                            .map_err(|e| Fail::BadRequest(format!("chats.store list json: {e}")))?;
                        format!("{{\"ok\":{text}}}")
                    }
                    Err(e) => error_step(&e),
                }
            }
            "scan" => {
                let open = store
                    .as_ref()
                    .ok_or_else(|| Fail::BadRequest("chats.store: no open store".to_string()))?;
                match open.scan_threads() {
                    Ok(scan) => {
                        let unreadable = scan
                            .unreadable
                            .into_iter()
                            .map(|mut item| {
                                item.reason = normalize_unreadable_reason(item.reason);
                                item
                            })
                            .collect();
                        let reply = ScanReply {
                            threads: scan.threads,
                            unreadable,
                            more_unreadable: scan.more_unreadable,
                        };
                        let text = serde_json::to_string(&reply)
                            .map_err(|e| Fail::BadRequest(format!("chats.store scan json: {e}")))?;
                        format!("{{\"ok\":{text}}}")
                    }
                    Err(e) => error_step(&e),
                }
            }
            "delete" => {
                let id = action.id.as_deref().ok_or_else(|| missing("id"))?;
                let open = store
                    .as_ref()
                    .ok_or_else(|| Fail::BadRequest("chats.store: no open store".to_string()))?;
                match open.delete_thread(id) {
                    Ok(deleted) => ok_bool(deleted),
                    Err(e) => error_step(&e),
                }
            }
            "thread_path" => {
                let id = action.id.as_deref().ok_or_else(|| missing("id"))?;
                let open = store
                    .as_ref()
                    .ok_or_else(|| Fail::BadRequest("chats.store: no open store".to_string()))?;
                match open.thread_path(id) {
                    Ok(path) => {
                        format!("{{\"ok\":{}}}", json!(path.to_string_lossy()))
                    }
                    Err(e) => error_step(&e),
                }
            }
            other => {
                return Err(Fail::BadRequest(format!(
                    "chats.store: unknown action `{other}`"
                )));
            }
        };
        steps.push(step);
    }

    if let Some(root) = cleanup {
        let _ = fs::remove_dir_all(root);
    }
    let mut answer = format!("{{\"steps\":[{}]}}", steps.join(","));
    if let Some(root) = norm_root {
        answer = answer.replace(&root, "<ROOT>");
    }
    Ok(answer)
}

fn write_action(action: &ActionArg, project_path: &str) -> Result<String, Fail> {
    let target: PathBuf = if action.at_project {
        PathBuf::from(project_path)
    } else {
        let path = action.path.as_deref().ok_or_else(|| missing("path"))?;
        PathBuf::from(join_path(project_path, path))
    };
    if let Some(parent) = parent_path(&target.to_string_lossy()) {
        if let Err(e) = fs::create_dir_all(&parent) {
            return Ok(error_step(&acp_io(&parent, e)));
        }
    }
    if let Some(link_target) = &action.symlink {
        #[cfg(unix)]
        {
            if let Err(e) = std::os::unix::fs::symlink(link_target, &target) {
                return Ok(error_step(&acp_io(&target.to_string_lossy(), e)));
            }
            return Ok(ok_bool(true));
        }
        #[cfg(not(unix))]
        {
            let _ = link_target;
            return Err(Fail::BadRequest(
                "chats.store symlink is Unix only".to_string(),
            ));
        }
    }
    let bytes = if let Some(hex) = &action.hex {
        decode_hex(hex)?
    } else if let Some(text) = &action.text {
        text.as_bytes().to_vec()
    } else {
        Vec::new()
    };
    match fs::write(&target, &bytes) {
        Ok(()) => Ok(ok_bool(true)),
        Err(e) => Ok(error_step(&acp_io(&target.to_string_lossy(), e))),
    }
}

fn decode_hex(hex: &str) -> Result<Vec<u8>, Fail> {
    let raw = hex.as_bytes();
    if !raw.len().is_multiple_of(2) {
        return Err(missing("hex"));
    }
    raw.chunks(2)
        .map(|pair| {
            let digits = std::str::from_utf8(pair).map_err(|_| missing("hex"))?;
            u8::from_str_radix(digits, 16).map_err(|_| missing("hex"))
        })
        .collect()
}

fn normalize_unreadable_reason(reason: String) -> String {
    if reason.chars().count() > 300 {
        return reason;
    }
    if let Some(rest) = reason.strip_prefix("malformed JSON payload: ")
        && !rest.is_empty()
    {
        return "malformed JSON payload: <foreign>".to_string();
    }
    if let Some(rest) = reason.strip_prefix("I/O error at ")
        && let Some((path, tail)) = rest.split_once(": ")
        && !tail.is_empty()
    {
        return format!("I/O error at {path}: <foreign>");
    }
    reason
}

fn temp_root() -> String {
    let base = std::env::temp_dir().to_string_lossy().into_owned();
    let nonce = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    join_path(
        base.trim_end_matches('/'),
        &format!("zonda-chats-{}-{nonce}", std::process::id()),
    )
}

fn join_path(base: &str, child: &str) -> String {
    if child.is_empty() {
        return base.to_string();
    }
    if base.is_empty() || child.starts_with('/') {
        return child.to_string();
    }
    if base.ends_with('/') {
        format!("{base}{child}")
    } else {
        format!("{base}/{child}")
    }
}

fn parent_path(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == b'/' {
        end -= 1;
    }
    let mut i = end;
    while i > 0 {
        if bytes[i - 1] == b'/' {
            let mut p = &path[..i - 1];
            while p.len() > 1 && p.ends_with('/') {
                p = &p[..p.len() - 1];
            }
            if p.is_empty() {
                return Some("/".to_string());
            }
            return Some(p.to_string());
        }
        i -= 1;
    }
    None
}

fn ok_bool(value: bool) -> String {
    format!("{{\"ok\":{value}}}")
}

fn acp_io(path: &str, source: std::io::Error) -> AcpError {
    AcpError::Io {
        path: PathBuf::from(path),
        source,
    }
}

fn error_step(e: &AcpError) -> String {
    let kind = super::variants(e);
    let message = e.to_string();
    let mut out = format!(
        "{{\"err\":{{\"kind\":{},\"message\":{}",
        json!(kind),
        json!(message)
    );
    if let Some(source) = e.source()
        && let Some(class) = super::foreign_class(source)
    {
        out.push_str(&format!(
            ",\"foreign\":{{\"class\":{},\"text\":{}}}",
            json!(class),
            json!(source.to_string())
        ));
    }
    out + "}}"
}
