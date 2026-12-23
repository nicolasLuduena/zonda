//! `zonda-doc`: Markdown Copy Doc path/content validation and disk synchronization.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use zonda_doc::{
    CopyDoc, DocError, read_copy_doc, read_copy_docs, remove_copy_doc_file,
    resolve_copy_doc_path, sync_copy_docs_to_disk, validate_copy_doc_content,
    validate_copy_doc_path, write_copy_doc_atomic,
};

use super::{Table, answer, domain, missing, text};
use crate::{Answer, Args, Fail};

pub const OPS: Table = &[
    ("doc.copy_doc_path", path_answer),
    ("doc.copy_doc_io", copy_doc_io),
];

fn path_answer(a: &Args) -> Answer {
    let doc = match doc_arg(a) {
        Ok(doc) => doc,
        Err(fail) => return Err(fail),
    };
    let content = match content_arg(a) {
        Ok(content) => content,
        Err(fail) => return Err(fail),
    };
    let result = doc.validate().and_then(|()| {
        let path = validate_copy_doc_path(&doc.path)?;
        if let Some(content) = &content {
            validate_copy_doc_content(content)?;
        }
        Ok(path)
    });
    answer(result)
}

fn doc_arg(a: &Args) -> Result<CopyDoc, Fail> {
    Ok(CopyDoc {
        id: text(a, "id")?.to_string(),
        title: text(a, "title")?.to_string(),
        path: text(a, "path")?.to_string(),
        language: opt_text(a, "language")?.map(str::to_string),
    })
}

fn opt_text<'a>(a: &'a Args, key: &str) -> Result<Option<&'a str>, Fail> {
    match a.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(missing(key)),
    }
}

fn content_arg(a: &Args) -> Result<Option<String>, Fail> {
    if a.get("content").is_some() && a.get("content_bytes").is_some() {
        return Err(Fail::BadRequest(
            "pass content or content_bytes, not both".to_string(),
        ));
    }
    if a.get("content").is_some() {
        return Ok(Some(text(a, "content")?.to_string()));
    }
    if let Some(value) = a.get("content_bytes") {
        let n = value.as_u64().ok_or_else(|| missing("content_bytes"))?;
        let len = usize::try_from(n).map_err(|_| missing("content_bytes"))?;
        return Ok(Some("a".repeat(len)));
    }
    Ok(None)
}

static NEXT_ROOT: AtomicU64 = AtomicU64::new(0);

struct TempRoot {
    path: PathBuf,
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn make_root() -> Result<TempRoot, Fail> {
    let id = NEXT_ROOT.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!(
        "zonda-copy-io-{}-{}",
        std::process::id(),
        id
    ));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).map_err(|e| Fail::BadRequest(e.to_string()))?;
    let path = fs::canonicalize(&base).map_err(|e| Fail::BadRequest(e.to_string()))?;
    Ok(TempRoot { path })
}

fn copy_doc_io(a: &Args) -> Answer {
    let root = make_root()?;
    let project = root.path.join("proj");
    fs::create_dir_all(&project).map_err(|e| Fail::BadRequest(e.to_string()))?;
    let steps = a
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| missing("steps"))?;
    let mut out = Vec::with_capacity(steps.len());
    for step in steps {
        out.push(run_step(step, &project, &root.path)?);
    }
    Ok(format!("{{\"steps\":[{}]}}", out.join(",")))
}

fn normalize(root: &Path, text: &str) -> String {
    text.replace(&*root.to_string_lossy(), "<root>")
}

fn normalize_path(root: &Path, path: &Path) -> String {
    normalize(root, &path.to_string_lossy())
}

fn ok_step(value: Value) -> String {
    format!("{{\"ok\":{value}}}")
}

fn ok_raw(raw: &str) -> String {
    format!("{{\"ok\":{raw}}}")
}

fn err_step(err: DocError, root: &Path) -> String {
    match domain::<(), DocError>(Err(err)) {
        Err(Fail::Domain(raw)) => format!("{{\"err\":{}}}", normalize(root, &raw)),
        _ => unreachable!(),
    }
}

fn field_str<'a>(step: &'a Value, key: &str) -> Result<&'a str, Fail> {
    step.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| missing(key))
}

fn field_u64(step: &Value, key: &str) -> Result<u64, Fail> {
    step.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| missing(key))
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

fn step_bytes(step: &Value) -> Result<Vec<u8>, Fail> {
    match (step.get("content"), step.get("hex")) {
        (Some(content), None) => {
            let text = content.as_str().ok_or_else(|| missing("content"))?;
            Ok(text.as_bytes().to_vec())
        }
        (None, Some(hex)) => decode_hex(hex.as_str().ok_or_else(|| missing("hex"))?),
        (Some(_), Some(_)) => Err(Fail::BadRequest(
            "pass content or hex, not both".to_string(),
        )),
        (None, None) => Err(Fail::BadRequest("pass content or hex".to_string())),
    }
}

fn remove_any(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.is_dir() {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn setup_target(project: &Path, rel: &str) -> PathBuf {
    project.join(rel)
}

fn make_parent(path: &Path) -> Result<(), Fail> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| Fail::BadRequest(e.to_string()))?;
    }
    Ok(())
}

fn run_step(step: &Value, project: &Path, root: &Path) -> Result<String, Fail> {
    let action = step
        .get("do")
        .and_then(Value::as_str)
        .ok_or_else(|| missing("do"))?;
    match action {
        "write" => {
            let path = field_str(step, "path")?;
            let content = field_str(step, "content")?;
            Ok(match write_copy_doc_atomic(project, path, content) {
                Ok(written) => ok_step(json!(normalize_path(root, &written))),
                Err(err) => err_step(err, root),
            })
        }
        "read" => {
            let path = field_str(step, "path")?;
            Ok(match read_copy_doc(project, path) {
                Ok(content) => ok_step(json!(content)),
                Err(err) => err_step(err, root),
            })
        }
        "read_all" => Ok(match read_copy_docs(project) {
            Ok(docs) => {
                let raw = serde_json::to_string(&docs)
                    .map_err(|e| Fail::BadRequest(e.to_string()))?;
                ok_raw(&normalize(root, &raw))
            }
            Err(err) => err_step(err, root),
        }),
        "sync" => {
            let desired_value = step
                .get("desired")
                .and_then(Value::as_object)
                .ok_or_else(|| missing("desired"))?;
            let mut desired = BTreeMap::new();
            for (key, value) in desired_value {
                let text = value.as_str().ok_or_else(|| missing("desired"))?;
                desired.insert(key.clone(), text.to_string());
            }
            Ok(match sync_copy_docs_to_disk(project, &desired) {
                Ok(()) => ok_step(json!(true)),
                Err(err) => err_step(err, root),
            })
        }
        "remove" => {
            let path = field_str(step, "path")?;
            Ok(match remove_copy_doc_file(project, path) {
                Ok(()) => ok_step(json!(true)),
                Err(err) => err_step(err, root),
            })
        }
        "resolve" => {
            let path = field_str(step, "path")?;
            Ok(match resolve_copy_doc_path(project, path) {
                Ok(resolved) => ok_step(json!(normalize_path(root, &resolved))),
                Err(err) => err_step(err, root),
            })
        }
        "exists" => {
            let path = field_str(step, "path")?;
            let target = setup_target(project, path);
            let exists = fs::symlink_metadata(target).is_ok();
            Ok(ok_step(json!(exists)))
        }
        "put_file" => {
            let path = field_str(step, "path")?;
            let bytes = step_bytes(step)?;
            let target = setup_target(project, path);
            make_parent(&target)?;
            fs::write(&target, bytes).map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(ok_step(json!(true)))
        }
        "put_dir" => {
            let path = field_str(step, "path")?;
            let target = setup_target(project, path);
            fs::create_dir_all(&target).map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(ok_step(json!(true)))
        }
        "put_oversized" => {
            let path = field_str(step, "path")?;
            let size = field_u64(step, "size")?;
            let target = setup_target(project, path);
            make_parent(&target)?;
            let bytes = vec![b'x'; usize::try_from(size).map_err(|e| Fail::BadRequest(e.to_string()))?];
            fs::write(&target, bytes).map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(ok_step(json!(true)))
        }
        "make_project_file" => {
            remove_any(project).map_err(|e| Fail::BadRequest(e.to_string()))?;
            fs::write(project, b"not a directory").map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(ok_step(json!(true)))
        }
        "remove_project" => {
            remove_any(project).map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(ok_step(json!(true)))
        }
        "symlink_file" => {
            let link_rel = field_str(step, "link")?;
            let outside = root.join("outside.md");
            fs::write(&outside, b"secret").map_err(|e| Fail::BadRequest(e.to_string()))?;
            let link = setup_target(project, link_rel);
            make_parent(&link)?;
            remove_any(&link).map_err(|e| Fail::BadRequest(e.to_string()))?;
            std::os::unix::fs::symlink(&outside, &link)
                .map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(ok_step(json!(true)))
        }
        "symlink_docs" => {
            let outside = root.join("outside-docs");
            fs::create_dir_all(&outside).map_err(|e| Fail::BadRequest(e.to_string()))?;
            fs::write(outside.join("leak.md"), b"LEAKED")
                .map_err(|e| Fail::BadRequest(e.to_string()))?;
            let docs = project.join("docs");
            remove_any(&docs).map_err(|e| Fail::BadRequest(e.to_string()))?;
            fs::create_dir_all(project).map_err(|e| Fail::BadRequest(e.to_string()))?;
            std::os::unix::fs::symlink(&outside, &docs)
                .map_err(|e| Fail::BadRequest(e.to_string()))?;
            Ok(ok_step(json!(true)))
        }
        other => Err(Fail::BadRequest(format!("unknown copy doc step `{other}`"))),
    }
}
