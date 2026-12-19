//! Capability-gated chat attachment encoding into ACP `PromptContentBlock`s.
//!
//! Source media is opened read-only and never mutated. Inline base64 payloads are only formed
//! when the agent advertised the matching prompt capability and the attachment fits its bound;
//! otherwise the block degrades to a `resource_link` reference. Persisted chat records contain
//! only metadata (never base64).

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::bounds::{
    MAX_AUDIO_ATTACHMENT_BYTES, MAX_CONFIG_ID_BYTES, MAX_IMAGE_ATTACHMENT_BYTES,
    MAX_TEXT_ATTACHMENT_BYTES, validate_no_traversal,
};
use crate::error::AcpError;
use crate::protocol::PromptCapabilities;
use crate::session_config::{bounded_text, is_unsafe_format_char};

const MAX_ATTACHMENT_NAME_BYTES: usize = 255;
const MAX_URI_BYTES: usize = 4096;

/// Where a chat attachment originated inside Zonda.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentSourceKind {
    LocalFile,
    ProjectSmartMedia,
    ProjectCopyDoc,
}

/// Which ACP prompt content block was produced for an attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentBlockKind {
    Image,
    Audio,
    Resource,
    ResourceLink,
}

/// Persisted metadata for one attachment sent with a chat turn. Never contains base64 data.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatAttachmentRecord {
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub source_kind: AttachmentSourceKind,
    pub block_kind: AttachmentBlockKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_path: Option<String>,
}

/// Outbound ACP prompt content block with exact wire serialization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptContentBlock {
    Text {
        text: String,
    },
    Image {
        data_base64: String,
        mime_type: String,
        uri: Option<String>,
    },
    Audio {
        data_base64: String,
        mime_type: String,
    },
    Resource {
        uri: String,
        mime_type: Option<String>,
        text: String,
    },
    ResourceLink {
        uri: String,
        name: String,
        mime_type: Option<String>,
        size: Option<u64>,
        description: Option<String>,
    },
}

impl PromptContentBlock {
    /// Converts this block into its ACP wire JSON representation.
    pub fn to_acp_json(&self) -> Value {
        match self {
            Self::Text { text } => json!({ "type": "text", "text": text }),
            Self::Image {
                data_base64,
                mime_type,
                uri,
            } => {
                let mut obj = Map::new();
                obj.insert("type".to_string(), json!("image"));
                obj.insert("data".to_string(), json!(data_base64));
                obj.insert("mimeType".to_string(), json!(mime_type));
                if let Some(uri) = uri {
                    obj.insert("uri".to_string(), json!(uri));
                }
                Value::Object(obj)
            }
            Self::Audio {
                data_base64,
                mime_type,
            } => json!({
                "type": "audio",
                "data": data_base64,
                "mimeType": mime_type,
            }),
            Self::Resource {
                uri,
                mime_type,
                text,
            } => {
                let mut resource = Map::new();
                resource.insert("uri".to_string(), json!(uri));
                if let Some(mime_type) = mime_type {
                    resource.insert("mimeType".to_string(), json!(mime_type));
                }
                resource.insert("text".to_string(), json!(text));
                json!({
                    "type": "resource",
                    "resource": Value::Object(resource),
                })
            }
            Self::ResourceLink {
                uri,
                name,
                mime_type,
                size,
                description,
            } => {
                let mut obj = Map::new();
                obj.insert("type".to_string(), json!("resource_link"));
                obj.insert("uri".to_string(), json!(uri));
                obj.insert("name".to_string(), json!(name));
                if let Some(mime_type) = mime_type {
                    obj.insert("mimeType".to_string(), json!(mime_type));
                }
                if let Some(size) = size {
                    obj.insert("size".to_string(), json!(size));
                }
                if let Some(description) = description {
                    obj.insert("description".to_string(), json!(description));
                }
                Value::Object(obj)
            }
        }
    }
}

/// Best-effort MIME type from a path's extension, defaulting to `application/octet-stream`.
pub fn detect_mime_type(path: &Path) -> &'static str {
    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return "application/octet-stream";
    };
    let ext = ext.to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" | "oga" => "audio/ogg",
        "flac" => "audio/flac",
        "aac" => "audio/aac",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "md" | "markdown" => "text/markdown",
        "txt" | "rs" | "toml" | "yaml" | "yml" => "text/plain",
        "json" => "application/json",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "xml" => "application/xml",
        _ => "application/octet-stream",
    }
}

/// Converts a path into a percent-encoded `file://` URI, rejecting empty, NUL, oversized, and
/// traversal paths. Windows drive paths are formatted as RFC 8089 `file:///C:/...` URIs with
/// forward slashes even when running on non-Windows hosts.
pub fn path_to_file_uri(path: &Path) -> Result<String, AcpError> {
    validate_no_traversal(path)?;
    let Some(text) = path.to_str() else {
        return Err(AcpError::AttachmentRejected {
            reason: "path is not valid UTF-8".to_string(),
        });
    };
    if text.len().saturating_add(7) > MAX_URI_BYTES {
        return Err(AcpError::AttachmentRejected {
            reason: format!("attachment path exceeds maximum URI length ({MAX_URI_BYTES} bytes)"),
        });
    }
    if let Some((drive, rest_after_sep)) = windows_drive_path(text) {
        if rest_after_sep
            .split(['/', '\\'])
            .any(|segment| segment == "..")
        {
            return Err(AcpError::PathTraversal {
                path: path.to_path_buf(),
            });
        }
        let mut uri = String::with_capacity(text.len() + 10);
        uri.push_str("file:///");
        uri.push(drive);
        uri.push_str(":/");
        for byte in rest_after_sep
            .bytes()
            .map(|byte| if byte == b'\\' { b'/' } else { byte })
        {
            push_percent_encoded_byte(&mut uri, byte);
        }
        if uri.len() > MAX_URI_BYTES {
            return Err(AcpError::AttachmentRejected {
                reason: format!(
                    "attachment URI exceeds maximum length ({MAX_URI_BYTES} bytes)"
                ),
            });
        }
        return Ok(uri);
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|source| AcpError::Io {
                path: path.to_path_buf(),
                source,
            })?
            .join(path)
    };
    let Some(text) = absolute.to_str() else {
        return Err(AcpError::AttachmentRejected {
            reason: "path is not valid UTF-8".to_string(),
        });
    };
    if text.len().saturating_add(7) > MAX_URI_BYTES {
        return Err(AcpError::AttachmentRejected {
            reason: format!("attachment path exceeds maximum URI length ({MAX_URI_BYTES} bytes)"),
        });
    }
    let mut uri = String::with_capacity(text.len() + 8);
    uri.push_str("file://");
    for byte in text.bytes() {
        push_percent_encoded_byte(&mut uri, byte);
    }
    if uri.len() > MAX_URI_BYTES {
        return Err(AcpError::AttachmentRejected {
            reason: format!("attachment URI exceeds maximum length ({MAX_URI_BYTES} bytes)"),
        });
    }
    Ok(uri)
}

fn push_percent_encoded_byte(uri: &mut String, byte: u8) {
    if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
        uri.push(char::from(byte));
    } else {
        uri.push('%');
        uri.push(hex_digit(byte >> 4));
        uri.push(hex_digit(byte & 0x0f));
    }
}

fn windows_drive_path(text: &str) -> Option<(char, &str)> {
    let mut chars = text.chars();
    let drive = chars.next()?;
    if !drive.is_ascii_alphabetic() {
        return None;
    }
    let rest = chars.as_str();
    let mut rest_chars = rest.chars();
    if rest_chars.next()? != ':' {
        return None;
    }
    let separator = rest_chars.next()?;
    if separator != '\\' && separator != '/' {
        return None;
    }
    Some((drive, rest_chars.as_str()))
}

fn hex_digit(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        _ => char::from(b'A' + (nibble - 10)),
    }
}

/// Estimated JSON envelope overhead for one ACP prompt content block.
const ATTACHMENT_BLOCK_JSON_OVERHEAD_BYTES: usize = 96;

/// Returns the base64 encoded byte length for `size_bytes` raw bytes.
fn encoded_base64_len(size_bytes: u64) -> usize {
    let encoded = size_bytes
        .saturating_add(2)
        .div_euclid(3)
        .saturating_mul(4);
    usize::try_from(encoded).unwrap_or(usize::MAX)
}

fn json_string_len(raw: &str) -> usize {
    serde_json::to_string(raw)
        .map(|encoded| encoded.len())
        .unwrap_or_else(|_| raw.len().saturating_add(2))
}

/// Estimates the ACP JSON wire size in bytes of a filesystem attachment without reading it.
///
/// Embeddable image/audio payloads include base64 expansion (`(size + 2) / 3 * 4`) and embeddable
/// text includes its text bytes; URI, label, and JSON field overhead are added too. Used to reject
/// oversized prompts before allocating large transient encodings.
pub fn estimate_file_attachment_wire_bytes(
    path: &Path,
    size_bytes: u64,
    caps: &PromptCapabilities,
) -> Result<usize, AcpError> {
    let mime_type = detect_mime_type(path);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(|raw| bounded_text(raw, MAX_ATTACHMENT_NAME_BYTES))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "attachment".to_string());
    let uri = path_to_file_uri(path)?;
    let overhead = ATTACHMENT_BLOCK_JSON_OVERHEAD_BYTES;
    let estimate = if mime_type.starts_with("image/")
        && caps.image
        && size_bytes <= MAX_IMAGE_ATTACHMENT_BYTES as u64
    {
        encoded_base64_len(size_bytes)
            .saturating_add(json_string_len(mime_type))
            .saturating_add(json_string_len(&uri))
            .saturating_add(overhead)
    } else if mime_type.starts_with("audio/")
        && caps.audio
        && size_bytes <= MAX_AUDIO_ATTACHMENT_BYTES as u64
    {
        encoded_base64_len(size_bytes)
            .saturating_add(json_string_len(mime_type))
            .saturating_add(overhead)
    } else if is_textual_mime(mime_type)
        && caps.embedded_context
        && size_bytes <= MAX_TEXT_ATTACHMENT_BYTES as u64
    {
        usize::try_from(size_bytes)
            .unwrap_or(usize::MAX)
            .saturating_add(json_string_len(mime_type))
            .saturating_add(json_string_len(&uri))
            .saturating_add(overhead)
    } else {
        json_string_len(&uri)
            .saturating_add(json_string_len(&name))
            .saturating_add(json_string_len(mime_type))
            .saturating_add(24)
            .saturating_add(overhead)
    };
    Ok(estimate)
}

/// Estimates the ACP JSON wire size in bytes of an in-memory text attachment.
pub fn estimate_text_attachment_wire_bytes(
    name: &str,
    uri: &str,
    mime_type: &str,
    text_bytes: usize,
    caps: &PromptCapabilities,
) -> Result<usize, AcpError> {
    validate_uri(uri)?;
    let name = bounded_text(name, MAX_ATTACHMENT_NAME_BYTES);
    let name = if name.is_empty() {
        "attachment".to_string()
    } else {
        name
    };
    let mime_type = bounded_text(mime_type, MAX_CONFIG_ID_BYTES);
    let mime_type = if mime_type.is_empty() {
        detect_mime_type(Path::new(&name)).to_string()
    } else {
        mime_type
    };
    let overhead = ATTACHMENT_BLOCK_JSON_OVERHEAD_BYTES;
    let estimate = if caps.embedded_context && text_bytes <= MAX_TEXT_ATTACHMENT_BYTES {
        json_string_len(uri)
            .saturating_add(json_string_len(&mime_type))
            .saturating_add(text_bytes)
            .saturating_add(overhead)
    } else {
        json_string_len(uri)
            .saturating_add(json_string_len(&name))
            .saturating_add(json_string_len(&mime_type))
            .saturating_add(24)
            .saturating_add(overhead)
    };
    Ok(estimate)
}

/// Reads, capability-gates, and encodes a filesystem attachment.
///
/// Images/audio/text are embedded only when the agent advertised the matching capability and the
/// file is at or below that category's byte limit; otherwise they degrade to a `resource_link`.
/// Video and other binaries always degrade to a `resource_link`. Directories and symlinks are
/// rejected.
pub fn encode_attachment_from_path(
    path: &Path,
    source_kind: AttachmentSourceKind,
    caps: &PromptCapabilities,
    asset_id: Option<String>,
    display_path: Option<String>,
) -> Result<(PromptContentBlock, ChatAttachmentRecord), AcpError> {
    validate_no_traversal(path)?;

    let link_meta = fs::symlink_metadata(path).map_err(|source| AcpError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if link_meta.file_type().is_symlink() {
        return Err(AcpError::AttachmentRejected {
            reason: "attachment paths must not be symlinks".to_string(),
        });
    }
    if !link_meta.file_type().is_file() {
        return Err(AcpError::NotAFile {
            path: path.to_path_buf(),
        });
    }

    // Read-only handle: source media is never opened for writing or mutated.
    let mut file = File::open(path).map_err(|source| AcpError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let metadata = file.metadata().map_err(|source| AcpError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !metadata.is_file() {
        return Err(AcpError::NotAFile {
            path: path.to_path_buf(),
        });
    }
    if !same_file_identity(&link_meta, &metadata) {
        return Err(AcpError::AttachmentRejected {
            reason: "attachment path changed while opening".to_string(),
        });
    }

    let size = metadata.len();
    let mime_type = detect_mime_type(path);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(|raw| bounded_text(raw, MAX_ATTACHMENT_NAME_BYTES))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "attachment".to_string());
    let uri = path_to_file_uri(path)?;

    let (block, block_kind) = if mime_type.starts_with("image/")
        && caps.image
        && size <= MAX_IMAGE_ATTACHMENT_BYTES as u64
    {
        match read_bounded(&mut file, path, MAX_IMAGE_ATTACHMENT_BYTES)? {
            Some(bytes) => (
                PromptContentBlock::Image {
                    data_base64: base64_encode(&bytes),
                    mime_type: mime_type.to_string(),
                    uri: Some(uri.clone()),
                },
                AttachmentBlockKind::Image,
            ),
            None => (
                resource_link(uri.clone(), name.clone(), mime_type, size),
                AttachmentBlockKind::ResourceLink,
            ),
        }
    } else if mime_type.starts_with("audio/")
        && caps.audio
        && size <= MAX_AUDIO_ATTACHMENT_BYTES as u64
    {
        match read_bounded(&mut file, path, MAX_AUDIO_ATTACHMENT_BYTES)? {
            Some(bytes) => (
                PromptContentBlock::Audio {
                    data_base64: base64_encode(&bytes),
                    mime_type: mime_type.to_string(),
                },
                AttachmentBlockKind::Audio,
            ),
            None => (
                resource_link(uri.clone(), name.clone(), mime_type, size),
                AttachmentBlockKind::ResourceLink,
            ),
        }
    } else if is_textual_mime(mime_type)
        && caps.embedded_context
        && size <= MAX_TEXT_ATTACHMENT_BYTES as u64
    {
        match read_bounded(&mut file, path, MAX_TEXT_ATTACHMENT_BYTES)? {
            Some(bytes) => match String::from_utf8(bytes) {
                Ok(text) => (
                    PromptContentBlock::Resource {
                        uri: uri.clone(),
                        mime_type: Some(mime_type.to_string()),
                        text,
                    },
                    AttachmentBlockKind::Resource,
                ),
                Err(_) => (
                    resource_link(uri.clone(), name.clone(), mime_type, size),
                    AttachmentBlockKind::ResourceLink,
                ),
            },
            None => (
                resource_link(uri.clone(), name.clone(), mime_type, size),
                AttachmentBlockKind::ResourceLink,
            ),
        }
    } else {
        (
            resource_link(uri.clone(), name.clone(), mime_type, size),
            AttachmentBlockKind::ResourceLink,
        )
    };

    let record = ChatAttachmentRecord {
        name,
        mime_type: mime_type.to_string(),
        size_bytes: size,
        source_kind,
        block_kind,
        asset_id,
        doc_id: None,
        display_path,
    };
    Ok((block, record))
}

/// Capability-gates and encodes an in-memory text attachment (for example a Copy Doc).
#[allow(clippy::too_many_arguments)]
pub fn encode_text_attachment(
    name: &str,
    uri: &str,
    mime_type: &str,
    text: &str,
    source_kind: AttachmentSourceKind,
    caps: &PromptCapabilities,
    doc_id: Option<String>,
    display_path: Option<String>,
) -> Result<(PromptContentBlock, ChatAttachmentRecord), AcpError> {
    validate_uri(uri)?;
    let name = bounded_text(name, MAX_ATTACHMENT_NAME_BYTES);
    let name = if name.is_empty() {
        "attachment".to_string()
    } else {
        name
    };
    let mime_type = bounded_text(mime_type, MAX_CONFIG_ID_BYTES);
    let mime_type = if mime_type.is_empty() {
        detect_mime_type(Path::new(&name)).to_string()
    } else {
        mime_type
    };
    let size = text.len() as u64;

    let (block, block_kind) = if caps.embedded_context && text.len() <= MAX_TEXT_ATTACHMENT_BYTES {
        (
            PromptContentBlock::Resource {
                uri: uri.to_string(),
                mime_type: Some(mime_type.clone()),
                text: text.to_string(),
            },
            AttachmentBlockKind::Resource,
        )
    } else {
        (
            PromptContentBlock::ResourceLink {
                uri: uri.to_string(),
                name: name.clone(),
                mime_type: Some(mime_type.clone()),
                size: Some(size),
                description: None,
            },
            AttachmentBlockKind::ResourceLink,
        )
    };

    let record = ChatAttachmentRecord {
        name,
        mime_type,
        size_bytes: size,
        source_kind,
        block_kind,
        asset_id: None,
        doc_id,
        display_path,
    };
    Ok((block, record))
}

/// Verifies the opened handle is still the exact regular file inspected by `symlink_metadata`,
/// defeating a path component or leaf being swapped to a symlink between check and open.
#[cfg(unix)]
fn same_file_identity(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    before.dev() == after.dev() && before.ino() == after.ino()
}

#[cfg(not(unix))]
fn same_file_identity(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    before.len() == after.len() && before.modified().ok() == after.modified().ok()
}

fn validate_uri(uri: &str) -> Result<(), AcpError> {
    let reject = || AcpError::AttachmentRejected {
        reason: "attachment URI must be a bounded, traversal-free file:// URI".to_string(),
    };
    if uri.is_empty()
        || uri.len() > MAX_URI_BYTES
        || uri.chars().any(|ch| {
            ch.is_control() || ch.is_whitespace() || is_unsafe_format_char(ch)
        })
    {
        return Err(reject());
    }
    let Some(rest) = uri.strip_prefix("file://") else {
        return Err(reject());
    };
    if !rest.starts_with('/') {
        return Err(reject());
    }
    let Some(decoded_path) = percent_decode_path(rest) else {
        return Err(reject());
    };
    if decoded_path.split('/').any(|segment| segment == "..") {
        return Err(reject());
    }
    Ok(())
}

fn percent_decode_path(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while let Some(&byte) = bytes.get(index) {
        if byte == b'%' {
            let hi = bytes
                .get(index.saturating_add(1))
                .copied()
                .and_then(hex_value)?;
            let lo = bytes
                .get(index.saturating_add(2))
                .copied()
                .and_then(hex_value)?;
            let value = (hi << 4) | lo;
            if value == 0 || value == b'/' || value == b'\\' {
                return None;
            }
            decoded.push(value);
            index = index.saturating_add(3);
        } else {
            decoded.push(byte);
            index = index.saturating_add(1);
        }
    }
    let text = String::from_utf8(decoded).ok()?;
    if text.contains('\\') {
        return None;
    }
    Some(text)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte.wrapping_sub(b'0')),
        b'a'..=b'f' => Some(byte.wrapping_sub(b'a').wrapping_add(10)),
        b'A'..=b'F' => Some(byte.wrapping_sub(b'A').wrapping_add(10)),
        _ => None,
    }
}

fn is_textual_mime(mime_type: &str) -> bool {
    mime_type.starts_with("text/")
        || matches!(
            mime_type,
            "application/json" | "application/xml" | "application/javascript"
        )
}

fn resource_link(uri: String, name: String, mime_type: &str, size: u64) -> PromptContentBlock {
    PromptContentBlock::ResourceLink {
        uri,
        name,
        mime_type: Some(mime_type.to_string()),
        size: Some(size),
        description: None,
    }
}

fn read_bounded(
    file: &mut File,
    path: &Path,
    limit: usize,
) -> Result<Option<Vec<u8>>, AcpError> {
    let cap = u64::try_from(limit)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut bytes = Vec::new();
    file.take(cap)
        .read_to_end(&mut bytes)
        .map_err(|source| AcpError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if bytes.len() > limit {
        Ok(None)
    } else {
        Ok(Some(bytes))
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3).saturating_mul(4));
    for chunk in bytes.chunks(3) {
        match chunk {
            [b0] => {
                out.push(b64_char(b0 >> 2));
                out.push(b64_char((b0 & 0x03) << 4));
                out.push('=');
                out.push('=');
            }
            [b0, b1] => {
                out.push(b64_char(b0 >> 2));
                out.push(b64_char(((b0 & 0x03) << 4) | (b1 >> 4)));
                out.push(b64_char((b1 & 0x0f) << 2));
                out.push('=');
            }
            [b0, b1, b2] => {
                out.push(b64_char(b0 >> 2));
                out.push(b64_char(((b0 & 0x03) << 4) | (b1 >> 4)));
                out.push(b64_char(((b1 & 0x0f) << 2) | (b2 >> 6)));
                out.push(b64_char(b2 & 0x3f));
            }
            _ => {}
        }
    }
    out
}

fn b64_char(index: u8) -> char {
    match index & 0x3f {
        0..=25 => char::from(b'A' + (index & 0x3f)),
        26..=51 => char::from(b'a' + ((index & 0x3f) - 26)),
        52..=61 => char::from(b'0' + ((index & 0x3f) - 52)),
        62 => '+',
        _ => '/',
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn text_attachment_uri_rejects_traversal_and_bad_schemes() {
        let caps = PromptCapabilities {
            embedded_context: true,
            ..PromptCapabilities::default()
        };
        assert!(
            encode_text_attachment(
                "brief.md",
                "file:///project/../outside.md",
                "text/markdown",
                "x",
                AttachmentSourceKind::ProjectCopyDoc,
                &caps,
                None,
                None,
            )
            .is_err()
        );
        assert!(
            encode_text_attachment(
                "brief.md",
                "https://example.com/brief.md",
                "text/markdown",
                "x",
                AttachmentSourceKind::ProjectCopyDoc,
                &caps,
                None,
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn mime_detection_and_uri_percent_encoding() {
        assert_eq!(detect_mime_type(Path::new("A.PNG")), "image/png");
        assert_eq!(detect_mime_type(Path::new("archive.bin")), "application/octet-stream");
        let uri = path_to_file_uri(Path::new("/tmp/hero shot.png")).expect("uri");
        assert!(uri.contains("hero%20shot.png"), "got {uri}");
        assert!(path_to_file_uri(Path::new("/tmp/../escape")).is_err());
    }

    #[test]
    fn windows_drive_paths_format_as_rfc8089_file_uris() {
        assert_eq!(
            path_to_file_uri(Path::new("C:\\foo\\bar.md")).expect("backslash uri"),
            "file:///C:/foo/bar.md"
        );
        assert_eq!(
            path_to_file_uri(Path::new("C:/foo/bar.md")).expect("forward slash uri"),
            "file:///C:/foo/bar.md"
        );
        let spaced =
            path_to_file_uri(Path::new("C:\\foo\\hero shot.png")).expect("spaced windows uri");
        assert_eq!(spaced, "file:///C:/foo/hero%20shot.png");
        assert!(validate_uri(&spaced).is_ok());
        assert!(path_to_file_uri(Path::new("C:\\foo\\..\\escape.md")).is_err());
    }

    #[test]
    fn path_to_file_uri_enforces_max_uri_bytes() {
        let long = format!("/tmp/{}", "a".repeat(MAX_URI_BYTES));
        assert!(matches!(
            path_to_file_uri(Path::new(&long)),
            Err(AcpError::AttachmentRejected { .. })
        ));
        let long_windows = format!("C:\\{}", "a".repeat(MAX_URI_BYTES));
        assert!(matches!(
            path_to_file_uri(Path::new(&long_windows)),
            Err(AcpError::AttachmentRejected { .. })
        ));
    }
}
