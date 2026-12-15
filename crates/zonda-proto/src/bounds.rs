use serde::de::DeserializeOwned;
use zonda_doc::{DocError, validate_json_depth};

use crate::error::ProtoError;

/// Default maximum byte size allowed when decoding untrusted protocol JSON payloads (1 MiB).
pub const DEFAULT_MAX_PROTO_JSON_BYTES: usize = 1024 * 1024;

/// Default maximum JSON container (`{` / `[`) nesting depth allowed before decoding protocol payloads.
pub const DEFAULT_MAX_PROTO_JSON_DEPTH: usize = 64;

/// Default maximum number of [`crate::Command`]s allowed inside a single [`crate::Transaction`].
pub const DEFAULT_MAX_COMMANDS_PER_TX: usize = 256;

/// Pre-decode resource bounds enforced before parsing untrusted `zonda-proto` JSON payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtoParseLimits {
    pub max_bytes: usize,
    pub max_depth: usize,
    pub max_commands: usize,
}

impl Default for ProtoParseLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_PROTO_JSON_BYTES,
            max_depth: DEFAULT_MAX_PROTO_JSON_DEPTH,
            max_commands: DEFAULT_MAX_COMMANDS_PER_TX,
        }
    }
}

pub(crate) fn decode_bounded_json<T: DeserializeOwned>(
    bytes: &[u8],
    limits: ProtoParseLimits,
) -> Result<T, ProtoError> {
    let ProtoParseLimits {
        max_bytes,
        max_depth,
        max_commands: _,
    } = limits;

    if bytes.len() > max_bytes {
        return Err(ProtoError::PayloadTooLarge {
            actual: bytes.len(),
            max: max_bytes,
        });
    }

    validate_json_depth(bytes, max_depth).map_err(|err| match err {
        DocError::NestingTooDeep { max_depth } => ProtoError::NestingTooDeep { max_depth },
        other => ProtoError::Doc(other),
    })?;

    let text = std::str::from_utf8(bytes).map_err(|source| ProtoError::InvalidUtf8 { source })?;
    serde_json::from_str(text).map_err(|source| ProtoError::MalformedJson { source })
}
