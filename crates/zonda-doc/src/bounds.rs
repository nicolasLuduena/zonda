use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::error::DocError;

/// Default maximum byte size allowed when loading untrusted JSON documents (4 MiB).
pub const DEFAULT_MAX_JSON_BYTES: usize = 4 * 1024 * 1024;

/// Default maximum JSON container (`{` / `[`) nesting depth allowed before decoding.
pub const DEFAULT_MAX_JSON_DEPTH: usize = 64;

/// Pre-decode resource bounds enforced before parsing untrusted JSON files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseLimits {
    pub max_bytes: usize,
    pub max_depth: usize,
}

impl Default for ParseLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_JSON_BYTES,
            max_depth: DEFAULT_MAX_JSON_DEPTH,
        }
    }
}

/// Validates JSON container (`{` / `[`) nesting depth in a single non-recursive linear pass
/// before deserializing with `serde_json`, ignoring braces inside string literals.
pub fn validate_json_depth(bytes: &[u8], max_depth: usize) -> Result<(), DocError> {
    let mut in_string = false;
    let mut escaped = false;
    let mut depth: usize = 0;

    for &byte in bytes {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }

        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth = depth.saturating_add(1);
                if depth > max_depth {
                    return Err(DocError::NestingTooDeep { max_depth });
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }

    Ok(())
}

/// Validates JSON container nesting depth of an already-parsed [`serde_json::Value`] using an
/// iterative stack walk (no recursion) against `max_depth`.
pub fn validate_json_value_depth(
    value: &serde_json::Value,
    max_depth: usize,
) -> Result<(), DocError> {
    let mut stack: Vec<(&serde_json::Value, usize)> = vec![(value, 0)];
    while let Some((current, depth)) = stack.pop() {
        match current {
            serde_json::Value::Array(items) => {
                let next_depth = depth.saturating_add(1);
                if next_depth > max_depth {
                    return Err(DocError::NestingTooDeep { max_depth });
                }
                for item in items {
                    stack.push((item, next_depth));
                }
            }
            serde_json::Value::Object(map) => {
                let next_depth = depth.saturating_add(1);
                if next_depth > max_depth {
                    return Err(DocError::NestingTooDeep { max_depth });
                }
                for item in map.values() {
                    stack.push((item, next_depth));
                }
            }
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::String(_) => {}
        }
    }
    Ok(())
}

/// Reads a file from disk while enforcing `limits.max_bytes` prior to full allocation
/// via both metadata inspection and bounded `Read::take`.
pub fn read_bounded_file(path: &Path, limits: ParseLimits) -> Result<Vec<u8>, DocError> {
    let file = File::open(path).map_err(|source| DocError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    let metadata = file.metadata().map_err(|source| DocError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let max_u64 = limits.max_bytes as u64;
    if metadata.len() > max_u64 {
        return Err(DocError::FileTooLarge {
            actual: metadata.len(),
            max: limits.max_bytes,
        });
    }

    let initial_cap = usize::try_from(metadata.len())
        .unwrap_or(limits.max_bytes)
        .min(limits.max_bytes);
    let mut buf = Vec::with_capacity(initial_cap);
    let read_cap = max_u64.saturating_add(1);
    file.take(read_cap)
        .read_to_end(&mut buf)
        .map_err(|source| DocError::Io {
            path: path.to_path_buf(),
            source,
        })?;

    if buf.len() > limits.max_bytes {
        return Err(DocError::FileTooLarge {
            actual: buf.len() as u64,
            max: limits.max_bytes,
        });
    }

    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_max_depth_is_accepted_and_one_over_rejected() {
        let ok = b"{\"a\":{\"b\":1}}";
        assert!(validate_json_depth(ok, 2).is_ok());
        assert!(matches!(
            validate_json_depth(ok, 1),
            Err(DocError::NestingTooDeep { max_depth: 1 })
        ));
    }

    #[test]
    fn escaped_backslash_before_closing_quote_exits_string_properly() {
        // String value is a single literal backslash: "\\", followed by nested object.
        let payload = br#"{"k":"\\","v":{"a":{"b":1}}}"#;
        assert!(matches!(
            validate_json_depth(payload, 2),
            Err(DocError::NestingTooDeep { max_depth: 2 })
        ));
    }
}
