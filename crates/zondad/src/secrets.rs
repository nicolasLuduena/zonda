use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zonda_doc::{
    DocError, ParseLimits, read_bounded_file, validate_json_depth, validate_no_traversal,
    verify_existing_child_within_root,
};
use zonda_plugin::{validate_env_var_name, validate_secret_key_name};

use crate::discovery::{encode_hex_lower, ensure_dir_preserving_mode};
use crate::error::DaemonError;
use crate::time::now_rfc3339;

/// Canonical filename for the user-scoped `0600` BYOK secret store under `~/.config/zonda/`.
pub const SECRETS_FILE_NAME: &str = "secrets.json";

/// Masked placeholder shown in metadata responses (never reveals raw secret characters).
pub const MASKED_SECRET_PREVIEW: &str = "••••••••";

const SECRETS_SCHEMA_VERSION: u32 = 1;
const MAX_SECRETS_FILE_BYTES: usize = 256 * 1024;
const MAX_SECRETS_JSON_DEPTH: usize = 16;
const MAX_STORED_SECRETS: usize = 256;
const MAX_SECRET_VALUE_BYTES: usize = 16 * 1024;
const MAX_TEMPLATE_SECRET_REFS: usize = 8;
const MAX_RESOLVED_TEMPLATE_BYTES: usize = 32 * 1024;

/// Masked metadata describing a stored user secret (NEVER includes raw secret value).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretMetadata {
    pub key: String,
    pub present: bool,
    pub masked_preview: String,
    pub updated_at: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredSecretEntry {
    value: String,
    updated_at: String,
}

impl fmt::Debug for StoredSecretEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredSecretEntry")
            .field("value", &"[REDACTED]")
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretsFilePayload {
    schema_version: u32,
    #[serde(default)]
    secrets: BTreeMap<String, StoredSecretEntry>,
}

/// User-scoped local BYOK secret store persisted atomically as `0600` under `<config_dir>/secrets.json`.
///
/// Raw secret values are NEVER written into Project folders, NEVER returned unmasked by daemon APIs,
/// and ALWAYS redacted from [`fmt::Debug`].
#[derive(Clone, Default)]
pub struct UserSecretStore {
    entries: BTreeMap<String, StoredSecretEntry>,
}

impl fmt::Debug for UserSecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let keys: Vec<&str> = self.entries.keys().map(String::as_str).collect();
        f.debug_struct("UserSecretStore")
            .field("keys", &keys)
            .field("values", &"[REDACTED]")
            .finish()
    }
}

impl UserSecretStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads `<config_dir>/secrets.json` with traversal, symlink, size, and depth guards.
    /// Returns an empty store if `config_dir` or `secrets.json` does not yet exist.
    pub fn load_from_config_dir(config_dir: &Path) -> Result<Self, DaemonError> {
        validate_no_traversal(config_dir)?;
        if let Ok(meta) = fs::symlink_metadata(config_dir)
            && meta.file_type().is_symlink()
        {
            return Err(DaemonError::Doc(DocError::PathTraversal {
                path: config_dir.to_path_buf(),
            }));
        }
        if !config_dir.exists() {
            return Ok(Self::new());
        }

        let canonical_cfg = fs::canonicalize(config_dir).map_err(|source| DaemonError::Io {
            path: config_dir.to_path_buf(),
            source,
        })?;
        if !canonical_cfg.is_dir() {
            return Err(DaemonError::Doc(DocError::NotADirectory {
                path: canonical_cfg,
            }));
        }

        let Some(secrets_path) =
            verify_existing_child_within_root(&canonical_cfg, SECRETS_FILE_NAME)?
        else {
            return Ok(Self::new());
        };
        if !secrets_path.is_file() {
            return Err(DaemonError::NotAFile { path: secrets_path });
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&secrets_path)
                .map_err(|source| DaemonError::Io {
                    path: secrets_path.clone(),
                    source,
                })?
                .permissions()
                .mode()
                & 0o777;
            if mode & 0o077 != 0 {
                return Err(DaemonError::InvalidSecretRequest {
                    reason: "secrets.json has insecure permissions (must be owner-only 0600)",
                });
            }
        }

        let limits = ParseLimits {
            max_bytes: MAX_SECRETS_FILE_BYTES,
            max_depth: MAX_SECRETS_JSON_DEPTH,
        };
        let bytes = read_bounded_file(&secrets_path, limits)?;
        validate_json_depth(&bytes, limits.max_depth)?;
        let text =
            std::str::from_utf8(&bytes).map_err(|source| DaemonError::InvalidUtf8 { source })?;
        let payload: SecretsFilePayload =
            serde_json::from_str(text).map_err(|source| DaemonError::MalformedJson { source })?;
        if payload.schema_version != SECRETS_SCHEMA_VERSION {
            return Err(DaemonError::InvalidSecretRequest {
                reason: "unsupported secrets.json schema_version",
            });
        }
        if payload.secrets.len() > MAX_STORED_SECRETS {
            return Err(DaemonError::InvalidSecretRequest {
                reason: "secrets.json exceeds maximum stored secret count",
            });
        }
        for (key, entry) in &payload.secrets {
            validate_secret_key_name(key)?;
            validate_secret_value(&entry.value)?;
        }

        Ok(Self {
            entries: payload.secrets,
        })
    }

    /// Sets or updates a named secret in memory and returns its masked [`SecretMetadata`].
    pub fn set_secret(&mut self, key: &str, value: &str) -> Result<SecretMetadata, DaemonError> {
        validate_secret_key_name(key)?;
        validate_secret_value(value)?;
        if !self.entries.contains_key(key) && self.entries.len() >= MAX_STORED_SECRETS {
            return Err(DaemonError::InvalidSecretRequest {
                reason: "secret store reached maximum stored secret capacity",
            });
        }
        let updated_at = now_rfc3339();
        self.entries.insert(
            key.to_string(),
            StoredSecretEntry {
                value: value.to_string(),
                updated_at: updated_at.clone(),
            },
        );
        Ok(SecretMetadata {
            key: key.to_string(),
            present: true,
            masked_preview: MASKED_SECRET_PREVIEW.to_string(),
            updated_at,
        })
    }

    /// Removes a named secret if present, returning `true` if a secret was deleted.
    pub fn delete_secret(&mut self, key: &str) -> Result<bool, DaemonError> {
        validate_secret_key_name(key)?;
        Ok(self.entries.remove(key).is_some())
    }

    /// Returns `true` if `key` is stored in this secret store.
    pub fn has_secret(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    /// Returns deterministically sorted masked metadata for all stored secrets.
    pub fn list_metadata(&self) -> Vec<SecretMetadata> {
        self.entries
            .iter()
            .map(|(key, entry)| SecretMetadata {
                key: key.clone(),
                present: true,
                masked_preview: MASKED_SECRET_PREVIEW.to_string(),
                updated_at: entry.updated_at.clone(),
            })
            .collect()
    }

    /// Atomically persists `<config_dir>/secrets.json` with `0600` file permissions on Unix (temp
    /// file created `0600` + `sync_all` + atomic rename). A missing `config_dir` is created `0700`;
    /// an existing one keeps its mode.
    pub fn save_atomic(&self, config_dir: &Path) -> Result<PathBuf, DaemonError> {
        let canonical_cfg = ensure_dir_preserving_mode(config_dir)?;
        if let Some(existing) =
            verify_existing_child_within_root(&canonical_cfg, SECRETS_FILE_NAME)?
            && !existing.is_file()
        {
            return Err(DaemonError::NotAFile { path: existing });
        }

        let payload = SecretsFilePayload {
            schema_version: SECRETS_SCHEMA_VERSION,
            secrets: self.entries.clone(),
        };
        let mut rendered = serde_json::to_string_pretty(&payload)
            .map_err(|source| DaemonError::MalformedJson { source })?;
        rendered.push('\n');
        if rendered.len() > MAX_SECRETS_FILE_BYTES {
            return Err(DaemonError::InvalidSecretRequest {
                reason: "serialized secrets store exceeds maximum allowed size (256 KiB)",
            });
        }

        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(|err| DaemonError::RandomFailure {
            reason: err.to_string(),
        })?;
        let tmp_name = format!(
            ".{SECRETS_FILE_NAME}.{}.{}.tmp",
            std::process::id(),
            encode_hex_lower(&nonce)
        );
        let tmp_path = canonical_cfg.join(tmp_name);
        let final_canonical = canonical_cfg.join(SECRETS_FILE_NAME);

        let mut opts = OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        let mut tmp_file = opts.open(&tmp_path).map_err(|source| DaemonError::Io {
            path: tmp_path.clone(),
            source,
        })?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tmp_file
                .set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|source| DaemonError::Io {
                    path: tmp_path.clone(),
                    source,
                })?;
        }

        let write_res = tmp_file
            .write_all(rendered.as_bytes())
            .and_then(|()| tmp_file.sync_all());
        drop(tmp_file);
        if let Err(source) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(DaemonError::Io {
                path: tmp_path,
                source,
            });
        }

        if let Err(source) = fs::rename(&tmp_path, &final_canonical) {
            let _ = fs::remove_file(&tmp_path);
            return Err(DaemonError::Io {
                path: final_canonical,
                source,
            });
        }

        Ok(config_dir.join(SECRETS_FILE_NAME))
    }

    /// Resolves `${secret:KEY}` and `${env:VAR}` references in-memory using a custom env lookup
    /// closure (enabling deterministic unit tests without mutating process env).
    pub fn resolve_template_with_env<F>(
        &self,
        template: &str,
        mut env_lookup: F,
    ) -> Result<String, DaemonError>
    where
        F: FnMut(&str) -> Option<String>,
    {
        let (resolved, _) = self.resolve_template_tracking(template, &mut env_lookup)?;
        Ok(resolved)
    }

    /// Resolves `${secret:KEY}` and `${env:VAR}` references and also returns the deduplicated list
    /// of resolved secret strings so callers can redact them from error diagnostics and provenance.
    pub(crate) fn resolve_template_tracking<F>(
        &self,
        template: &str,
        env_lookup: &mut F,
    ) -> Result<(String, Vec<String>), DaemonError>
    where
        F: FnMut(&str) -> Option<String>,
    {
        let mut out = String::with_capacity(template.len().min(MAX_RESOLVED_TEMPLATE_BYTES));
        let mut resolved_secrets: BTreeSet<String> = BTreeSet::new();
        let mut ref_count: usize = 0;
        let mut rest = template;

        let push_bounded = |buf: &mut String, chunk: &str| -> Result<(), DaemonError> {
            if buf.len().saturating_add(chunk.len()) > MAX_RESOLVED_TEMPLATE_BYTES {
                return Err(DaemonError::InvalidSecretRequest {
                    reason: "resolved secret/env template exceeds maximum allowed byte length (32 KiB)",
                });
            }
            buf.push_str(chunk);
            Ok(())
        };

        while let Some(start) = rest.find("${") {
            if let Some(prefix) = rest.get(..start) {
                push_bounded(&mut out, prefix)?;
            }
            let after = rest.get(start + 2..).unwrap_or("");
            let Some(end) = after.find('}') else {
                return Err(DaemonError::InvalidSecretRequest {
                    reason: "unclosed `${...}` secret/env reference",
                });
            };
            ref_count = ref_count.saturating_add(1);
            if ref_count > MAX_TEMPLATE_SECRET_REFS {
                return Err(DaemonError::InvalidSecretRequest {
                    reason: "template exceeds maximum allowed secret/env references (8)",
                });
            }
            let inner = after.get(..end).unwrap_or("");
            if let Some(secret_key) = inner.strip_prefix("secret:") {
                validate_secret_key_name(secret_key)?;
                let Some(entry) = self.entries.get(secret_key) else {
                    return Err(DaemonError::MissingSecretReference {
                        reference: format!("secret:{secret_key}"),
                    });
                };
                push_bounded(&mut out, &entry.value)?;
                if !resolved_secrets.contains(&entry.value) {
                    resolved_secrets.insert(entry.value.clone());
                }
            } else if let Some(env_name) = inner.strip_prefix("env:") {
                validate_env_ref_name(env_name)?;
                let Some(env_val) = env_lookup(env_name) else {
                    return Err(DaemonError::MissingSecretReference {
                        reference: format!("env:{env_name}"),
                    });
                };
                if env_val.is_empty() {
                    return Err(DaemonError::MissingSecretReference {
                        reference: format!("env:{env_name}"),
                    });
                }
                push_bounded(&mut out, &env_val)?;
                resolved_secrets.insert(env_val);
            } else {
                return Err(DaemonError::InvalidSecretRequest {
                    reason: "unsupported `${...}` reference scheme (expected `${secret:...}` or `${env:...}`)",
                });
            }
            rest = after.get(end + 1..).unwrap_or("");
        }
        push_bounded(&mut out, rest)?;
        Ok((out, resolved_secrets.into_iter().collect()))
    }

    /// Returns all raw secret values currently stored, solely for redacting diagnostics/logs.
    pub(crate) fn all_secret_values_for_redaction(&self) -> Vec<String> {
        self.entries
            .values()
            .map(|e| e.value.clone())
            .collect()
    }
}

fn validate_secret_value(value: &str) -> Result<(), DaemonError> {
    if value.trim().is_empty() {
        return Err(DaemonError::InvalidSecretRequest {
            reason: "secret value cannot be empty or whitespace",
        });
    }
    if value.len() > MAX_SECRET_VALUE_BYTES {
        return Err(DaemonError::InvalidSecretRequest {
            reason: "secret value exceeds maximum allowed byte length (16 KiB)",
        });
    }
    if value.contains('\0') {
        return Err(DaemonError::InvalidSecretRequest {
            reason: "secret value cannot contain NUL bytes",
        });
    }
    Ok(())
}

fn validate_env_ref_name(name: &str) -> Result<(), DaemonError> {
    validate_env_var_name(name, "secret.env_ref").map_err(|_| DaemonError::InvalidSecretRequest {
        reason: "env reference name must be 1..=64 ASCII characters matching [A-Za-z_][A-Za-z0-9_]*",
    })
}

/// Redacts any occurrence of `secrets` from `text` in a single left-to-right pass (longest secrets
/// matched first) so prefix secrets cannot leave suffixes exposed and `[REDACTED]` is never
/// re-scanned.
pub(crate) fn redact_secrets_in_text(text: &str, secrets: &[String]) -> String {
    let mut needles: Vec<&str> = secrets
        .iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .collect();
    if needles.is_empty() || text.is_empty() {
        return text.to_string();
    }
    needles.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    needles.dedup();

    let mut out = String::with_capacity(text.len());
    let mut idx = 0usize;
    while idx < text.len() {
        let rest = text.get(idx..).unwrap_or("");
        if let Some(matched) = needles.iter().find(|&&needle| rest.starts_with(needle)) {
            out.push_str("[REDACTED]");
            idx = idx.saturating_add(matched.len());
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            idx = idx.saturating_add(ch.len_utf8());
        } else {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn save_atomic_rejects_oversized_store_without_bricking_existing_file() {
        let tmp = TempDir::new().expect("tempdir");
        let mut store = UserSecretStore::new();
        store
            .set_secret("KEEP_KEY", "keep-value-123")
            .expect("set keep");
        store.save_atomic(tmp.path()).expect("initial save");

        // Fill past MAX_SECRETS_FILE_BYTES (256 KiB) with valid 16 KiB entries.
        let chunk = "A".repeat(15 * 1024);
        for i in 0..20 {
            store
                .set_secret(&format!("BIG_KEY_{i}"), &chunk)
                .expect("set big");
        }
        let err = store
            .save_atomic(tmp.path())
            .expect_err("oversized store must fail before writing");
        assert!(matches!(err, DaemonError::InvalidSecretRequest { .. }));

        // Previous secrets.json on disk must remain readable and intact.
        let reloaded = UserSecretStore::load_from_config_dir(tmp.path()).expect("reload intact");
        assert_eq!(
            reloaded.entries.get("KEEP_KEY").map(|e| e.value.as_str()),
            Some("keep-value-123")
        );
        assert!(!reloaded.has_secret("BIG_KEY_0"));
    }

    #[test]
    fn redact_secrets_matches_longest_first_without_rescanning_redacted_marker() {
        let secrets = vec![
            "sk-abc".to_string(),
            "sk-abcdef-9999".to_string(),
            "REDACT".to_string(),
        ];
        let text = "error auth=sk-abcdef-9999 and short=sk-abc";
        let redacted = redact_secrets_in_text(text, &secrets);
        assert_eq!(redacted, "error auth=[REDACTED] and short=[REDACTED]");
        assert!(!redacted.contains("def-9999"));
        assert!(!redacted.contains("sk-abc"));
    }

    #[test]
    fn resolve_template_tracking_rejects_amplification_and_deduplicates_redactions() {
        let mut store = UserSecretStore::new();
        let max_secret = "S".repeat(MAX_SECRET_VALUE_BYTES);
        store
            .set_secret("BIG_KEY", &max_secret)
            .expect("set 16 KiB secret");
        store
            .set_secret("SMALL_KEY", "sk-short-token")
            .expect("set small secret");

        let mut no_env = |_: &str| None;

        // Single 16 KiB secret plus surrounding header text fits cleanly within 32 KiB cap.
        let (single, single_secrets) = store
            .resolve_template_tracking("Bearer ${secret:BIG_KEY}", &mut no_env)
            .expect("single 16 KiB secret must resolve");
        assert_eq!(single.len(), "Bearer ".len() + MAX_SECRET_VALUE_BYTES);
        assert_eq!(single_secrets.len(), 1);

        // Repeating a 16 KiB secret 3 times exceeds 32 KiB resolved output cap before allocating.
        let byte_amp = "${secret:BIG_KEY}".repeat(3);
        let err_bytes = store
            .resolve_template_tracking(&byte_amp, &mut no_env)
            .expect_err("byte-amplified secret template must be rejected");
        assert!(matches!(err_bytes, DaemonError::InvalidSecretRequest { .. }));

        // Repeating even a short secret past MAX_TEMPLATE_SECRET_REFS (8) is rejected.
        let ref_amp = "${secret:SMALL_KEY}".repeat(MAX_TEMPLATE_SECRET_REFS + 1);
        let err_refs = store
            .resolve_template_tracking(&ref_amp, &mut no_env)
            .expect_err("template with >8 secret refs must be rejected");
        assert!(matches!(err_refs, DaemonError::InvalidSecretRequest { .. }));

        // Repeating within limits deduplicates `resolved_secrets` so it is never cloned N times.
        let repeated_ok = "${secret:SMALL_KEY}-${secret:SMALL_KEY}-${secret:SMALL_KEY}";
        let (resolved_ok, dedup_secrets) = store
            .resolve_template_tracking(repeated_ok, &mut no_env)
            .expect("3 small secret refs must resolve");
        assert_eq!(resolved_ok, "sk-short-token-sk-short-token-sk-short-token");
        assert_eq!(dedup_secrets, vec!["sk-short-token".to_string()]);

        // Repeated `${env:...}` amplification exceeding 32 KiB is also rejected.
        let big_env_val = "E".repeat(MAX_SECRET_VALUE_BYTES);
        let mut big_env = |name: &str| {
            if name == "HUGE_ENV" {
                Some(big_env_val.clone())
            } else {
                None
            }
        };
        let env_amp = "${env:HUGE_ENV}".repeat(3);
        let err_env = store
            .resolve_template_tracking(&env_amp, &mut big_env)
            .expect_err("amplified env template must be rejected");
        assert!(matches!(err_env, DaemonError::InvalidSecretRequest { .. }));
    }
}
