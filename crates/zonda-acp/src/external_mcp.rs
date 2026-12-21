use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::Ipv6Addr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bounds::{random_hex, read_bounded_file, validate_json_depth, validate_no_traversal};
use crate::error::AcpError;
use crate::host::{ZONDA_MCP_SERVER_NAME, validate_mcp_server_config};
use crate::profile::{McpServerConfig, McpTransport};

/// User-scoped External MCP Server registry filename under `~/.config/zonda/`.
pub const EXTERNAL_MCP_FILE_NAME: &str = "external-mcp.json";
/// Current JSON schema version for [`ExternalMcpRegistry`].
pub const EXTERNAL_MCP_SCHEMA_VERSION: u32 = 1;
/// Default maximum byte size permitted when reading `external-mcp.json` (256 KiB).
pub const DEFAULT_MAX_EXTERNAL_MCP_FILE_BYTES: usize = 256 * 1024;
/// Default maximum JSON nesting depth permitted when reading `external-mcp.json`.
pub const DEFAULT_MAX_EXTERNAL_MCP_JSON_DEPTH: usize = 16;
/// Default maximum number of External MCP Servers permitted in a user registry.
pub const DEFAULT_MAX_EXTERNAL_MCP_SERVERS: usize = 64;
/// Canonical redaction placeholder used in redacted API views and `Debug` output.
pub const REDACTED_VALUE: &str = "[REDACTED]";

const MAX_EXTERNAL_MCP_NAME_BYTES: usize = 128;
const MAX_EXTERNAL_MCP_HEADERS: usize = 64;
const MAX_EXTERNAL_MCP_ARGS: usize = 128;
const MAX_EXTERNAL_MCP_ENV_VARS: usize = 128;
const MAX_SECRET_REF_KEY_BYTES: usize = 128;
const MAX_SECRET_REFS_PER_VALUE: usize = 8;
const MAX_SECRET_REFS_PER_SERVER: usize = 64;
const MAX_RESOLVED_VALUE_BYTES: usize = 16 * 1024;
const MAX_USER_SECRET_STORE_BYTES: usize = 256 * 1024;
const USER_SECRET_STORE_FILE_NAME: &str = "secrets.json";
const MIN_SCRUBBED_SECRET_BYTES: usize = 4;

fn default_enabled_true() -> bool {
    true
}

/// Kind of symbolic secret reference accepted inside External MCP Server header and env values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretRefKind {
    /// OS environment variable (`${env:VAR_NAME}`).
    Env,
    /// User-scoped local secret store entry (`${secret:KEY_NAME}`).
    Secret,
}

impl fmt::Display for SecretRefKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Env => f.write_str("env"),
            Self::Secret => f.write_str("secret"),
        }
    }
}

/// Bounded parsing and capacity limits for [`ExternalMcpRegistry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExternalMcpLimits {
    pub max_bytes: usize,
    pub max_depth: usize,
    pub max_servers: usize,
}

impl Default for ExternalMcpLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_EXTERNAL_MCP_FILE_BYTES,
            max_depth: DEFAULT_MAX_EXTERNAL_MCP_JSON_DEPTH,
            max_servers: DEFAULT_MAX_EXTERNAL_MCP_SERVERS,
        }
    }
}

/// User-scoped third-party MCP server entry persisted under `~/.config/zonda/external-mcp.json`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalMcpServer {
    pub name: String,
    #[serde(default = "default_enabled_true")]
    pub enabled: bool,
    pub transport: McpTransport,
    /// Explicit opt-in allowing `http://` loopback endpoints (`127.0.0.1`, `localhost`, `[::1]`)
    /// for local development or hermetic CI tests. Defaults to `false` (`https://` required).
    #[serde(default)]
    pub allow_insecure_loopback: bool,
}

impl fmt::Debug for ExternalMcpServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted = self.redacted();
        f.debug_struct("ExternalMcpServer")
            .field("name", &redacted.name)
            .field("enabled", &redacted.enabled)
            .field("transport", &redacted.transport)
            .field("allow_insecure_loopback", &redacted.allow_insecure_loopback)
            .finish()
    }
}

/// Redacted view of an [`ExternalMcpServer`] safe to return from daemon APIs and UI state.
///
/// Every `Http.headers` value and `Stdio.env` value is replaced with [`REDACTED_VALUE`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedactedExternalMcpServer {
    pub name: String,
    pub enabled: bool,
    pub transport: McpTransport,
    #[serde(default)]
    pub allow_insecure_loopback: bool,
}

impl ExternalMcpServer {
    /// Validates server name, transport security rules (HTTPS default, no shell interpreters or
    /// command wrappers, no traversal/NUL/CRLF injection), and symbolic secret reference syntax
    /// and expansion count bounds.
    pub fn validate(&self) -> Result<(), AcpError> {
        let Self {
            name,
            enabled: _,
            transport,
            allow_insecure_loopback,
        } = self;

        validate_external_mcp_name(name)?;

        let mut total_secret_refs: usize = 0;

        match transport {
            McpTransport::Http { url, headers } => {
                validate_external_http_url(url, *allow_insecure_loopback)?;
                if headers.len() > MAX_EXTERNAL_MCP_HEADERS {
                    return Err(AcpError::InvalidExternalMcp {
                        field: "headers",
                        reason: format!(
                            "too many HTTP headers ({} > max {MAX_EXTERNAL_MCP_HEADERS})",
                            headers.len()
                        ),
                    });
                }
                let mut seen_headers = BTreeSet::new();
                for (k, v) in headers {
                    if k.trim().is_empty()
                        || k.chars()
                            .any(|c| c.is_control() || c.is_ascii_whitespace() || c == ':')
                    {
                        return Err(AcpError::InvalidExternalMcp {
                            field: "headers",
                            reason: "HTTP header name is invalid".to_string(),
                        });
                    }
                    if !seen_headers.insert(k.to_ascii_lowercase()) {
                        return Err(AcpError::InvalidExternalMcp {
                            field: "headers",
                            reason: format!("duplicate HTTP header `{k}`"),
                        });
                    }
                    if v.chars().any(char::is_control) {
                        return Err(AcpError::InvalidExternalMcp {
                            field: "headers",
                            reason: "HTTP header value cannot contain control characters"
                                .to_string(),
                        });
                    }
                    let count = validate_secret_references(v, "headers")?;
                    total_secret_refs = total_secret_refs.saturating_add(count);
                    if total_secret_refs > MAX_SECRET_REFS_PER_SERVER {
                        return Err(AcpError::InvalidExternalMcp {
                            field: "headers",
                            reason: format!(
                                "too many secret references in server config (max {MAX_SECRET_REFS_PER_SERVER})"
                            ),
                        });
                    }
                }
            }
            McpTransport::Stdio { command, args, env } => {
                if command.trim().is_empty()
                    || command.contains('\0')
                    || command.chars().any(char::is_control)
                {
                    return Err(AcpError::InvalidExternalMcp {
                        field: "command",
                        reason: "stdio command cannot be empty or contain control/NUL characters"
                            .to_string(),
                    });
                }
                validate_stdio_command_no_traversal(command)?;
                if is_shell_interpreter(command) {
                    return Err(AcpError::InvalidExternalMcp {
                        field: "command",
                        reason: "shell interpreters and command wrappers are forbidden for External MCP stdio commands"
                            .to_string(),
                    });
                }
                if args.len() > MAX_EXTERNAL_MCP_ARGS {
                    return Err(AcpError::InvalidExternalMcp {
                        field: "args",
                        reason: format!(
                            "too many stdio args ({} > max {MAX_EXTERNAL_MCP_ARGS})",
                            args.len()
                        ),
                    });
                }
                for arg in args {
                    if arg.contains('\0') {
                        return Err(AcpError::InvalidExternalMcp {
                            field: "args",
                            reason: "stdio args cannot contain NUL bytes".to_string(),
                        });
                    }
                }
                if env.len() > MAX_EXTERNAL_MCP_ENV_VARS {
                    return Err(AcpError::InvalidExternalMcp {
                        field: "env",
                        reason: format!(
                            "too many stdio env entries ({} > max {MAX_EXTERNAL_MCP_ENV_VARS})",
                            env.len()
                        ),
                    });
                }
                for (k, v) in env {
                    if k.is_empty()
                        || k.contains('=')
                        || k.contains('\0')
                        || k.chars().any(char::is_control)
                    {
                        return Err(AcpError::InvalidExternalMcp {
                            field: "env",
                            reason: "stdio env key is invalid".to_string(),
                        });
                    }
                    if v.contains('\0') {
                        return Err(AcpError::InvalidExternalMcp {
                            field: "env",
                            reason: "stdio env value cannot contain NUL bytes".to_string(),
                        });
                    }
                    let count = validate_secret_references(v, "env")?;
                    total_secret_refs = total_secret_refs.saturating_add(count);
                    if total_secret_refs > MAX_SECRET_REFS_PER_SERVER {
                        return Err(AcpError::InvalidExternalMcp {
                            field: "env",
                            reason: format!(
                                "too many secret references in server config (max {MAX_SECRET_REFS_PER_SERVER})"
                            ),
                        });
                    }
                }
            }
        }

        Ok(())
    }

    /// Returns a redacted copy with every header and environment variable value replaced by
    /// [`REDACTED_VALUE`].
    pub fn redacted(&self) -> RedactedExternalMcpServer {
        let transport = match &self.transport {
            McpTransport::Http { url, headers } => McpTransport::Http {
                url: url.clone(),
                headers: headers
                    .keys()
                    .map(|k| (k.clone(), REDACTED_VALUE.to_string()))
                    .collect(),
            },
            McpTransport::Stdio { command, args, env } => McpTransport::Stdio {
                command: command.clone(),
                args: args.clone(),
                env: env
                    .keys()
                    .map(|k| (k.clone(), REDACTED_VALUE.to_string()))
                    .collect(),
            },
        };
        RedactedExternalMcpServer {
            name: self.name.clone(),
            enabled: self.enabled,
            transport,
            allow_insecure_loopback: self.allow_insecure_loopback,
        }
    }

    /// Resolves `${env:VAR}` and `${secret:KEY}` references strictly in memory and returns an
    /// ACP wire [`McpServerConfig`] validated for `session/new`.
    pub fn resolve_to_mcp_config<F>(&self, lookup: F) -> Result<McpServerConfig, AcpError>
    where
        F: FnMut(SecretRefKind, &str) -> Option<String>,
    {
        let (cfg, _secrets) = self.resolve_to_mcp_config_with_secrets(lookup)?;
        Ok(cfg)
    }

    /// Resolves `${env:VAR}` and `${secret:KEY}` references strictly in memory, returning both
    /// the validated [`McpServerConfig`] and the deduplicated set of secret/credential values
    /// that must be scrubbed from persisted chat logs and diagnostics (without over-scrubbing
    /// benign non-secret flags such as `NO_COLOR=1` or `CI=true`).
    pub fn resolve_to_mcp_config_with_secrets<F>(
        &self,
        mut lookup: F,
    ) -> Result<(McpServerConfig, Vec<String>), AcpError>
    where
        F: FnMut(SecretRefKind, &str) -> Option<String>,
    {
        self.validate()?;

        let mut sensitive_values = BTreeSet::new();
        let resolved_transport = match &self.transport {
            McpTransport::Http { url, headers } => {
                let mut resolved_headers = BTreeMap::new();
                for (k, raw_v) in headers {
                    let (resolved, _had_refs) = resolve_secret_references(
                        &self.name,
                        raw_v,
                        "headers",
                        &mut lookup,
                        &mut sensitive_values,
                    )?;
                    if resolved.chars().any(char::is_control) {
                        return Err(AcpError::InvalidExternalMcp {
                            field: "headers",
                            reason: "resolved HTTP header value cannot contain control characters"
                                .to_string(),
                        });
                    }
                    // Consistent with `ExternalMcpServer::redacted()`, every HTTP header value of
                    // length >= MIN_SCRUBBED_SECRET_BYTES is treated as secret material.
                    collect_http_header_secrets(&resolved, &mut sensitive_values);
                    resolved_headers.insert(k.clone(), resolved);
                }
                McpTransport::Http {
                    url: url.clone(),
                    headers: resolved_headers,
                }
            }
            McpTransport::Stdio { command, args, env } => {
                let mut resolved_env = BTreeMap::new();
                for (k, raw_v) in env {
                    let (resolved, had_refs) = resolve_secret_references(
                        &self.name,
                        raw_v,
                        "env",
                        &mut lookup,
                        &mut sensitive_values,
                    )?;
                    if resolved.contains('\0') {
                        return Err(AcpError::InvalidExternalMcp {
                            field: "env",
                            reason: "resolved stdio env value cannot contain NUL bytes".to_string(),
                        });
                    }
                    let had_uri_creds =
                        collect_uri_userinfo_credentials(&resolved, &mut sensitive_values);
                    if had_uri_creds || should_collect_resolved_value(k, &resolved, had_refs) {
                        if resolved.len() >= MIN_SCRUBBED_SECRET_BYTES {
                            sensitive_values.insert(resolved.clone());
                        }
                        collect_auth_scheme_tail(&resolved, &mut sensitive_values);
                    }
                    resolved_env.insert(k.clone(), resolved);
                }
                McpTransport::Stdio {
                    command: command.clone(),
                    args: args.clone(),
                    env: resolved_env,
                }
            }
        };

        let cfg = McpServerConfig {
            name: self.name.clone(),
            transport: resolved_transport,
        };
        validate_mcp_server_config(&cfg)?;
        Ok((cfg, sensitive_values.into_iter().collect()))
    }
}

fn collect_http_header_secrets(resolved: &str, sensitive_values: &mut BTreeSet<String>) {
    if resolved.len() >= MIN_SCRUBBED_SECRET_BYTES {
        sensitive_values.insert(resolved.to_string());
    }
    collect_auth_scheme_tail(resolved, sensitive_values);
    let _ = collect_uri_userinfo_credentials(resolved, sensitive_values);
}

fn collect_auth_scheme_tail(resolved: &str, sensitive_values: &mut BTreeSet<String>) {
    let trimmed = resolved.trim();
    let Some((scheme, rest)) = trimmed.split_once(char::is_whitespace) else {
        return;
    };
    if matches!(
        scheme.to_ascii_lowercase().as_str(),
        "bearer" | "basic" | "token"
    ) {
        let token = rest.trim();
        if token.len() >= MIN_SCRUBBED_SECRET_BYTES {
            sensitive_values.insert(token.to_string());
        }
    }
}

fn collect_uri_userinfo_credentials(
    value: &str,
    sensitive_values: &mut BTreeSet<String>,
) -> bool {
    let mut found = false;
    let mut search_from = 0usize;
    while let Some(rel) = value.get(search_from..).and_then(|s| s.find("://")) {
        let sep = search_from.saturating_add(rel);
        let scheme_start = value
            .get(..sep)
            .and_then(|prefix| {
                prefix
                    .char_indices()
                    .rev()
                    .find(|(_, c)| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
            })
            .map_or(0, |(idx, c)| idx.saturating_add(c.len_utf8()));
        let scheme = value.get(scheme_start..sep).unwrap_or("");
        let valid_scheme = scheme
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic);
        let after_scheme = sep.saturating_add(3);
        search_from = after_scheme;
        if !valid_scheme {
            continue;
        }
        let rest = value.get(after_scheme..).unwrap_or("");
        let authority_end = rest
            .find(|c: char| matches!(c, '/' | '?' | '#') || c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let authority = rest.get(..authority_end).unwrap_or("");
        let Some(at_pos) = authority.rfind('@') else {
            continue;
        };
        let userinfo = authority.get(..at_pos).unwrap_or("");
        let host = authority.get(at_pos.saturating_add(1)..).unwrap_or("");
        if userinfo.is_empty() || host.is_empty() {
            continue;
        }
        if let Some((_user, pass)) = userinfo.split_once(':') {
            if !pass.is_empty() {
                found = true;
                if userinfo.len() >= MIN_SCRUBBED_SECRET_BYTES {
                    sensitive_values.insert(userinfo.to_string());
                }
                if pass.len() >= MIN_SCRUBBED_SECRET_BYTES {
                    sensitive_values.insert(pass.to_string());
                }
            }
        } else if looks_like_credential_literal(userinfo) {
            found = true;
            if userinfo.len() >= MIN_SCRUBBED_SECRET_BYTES {
                sensitive_values.insert(userinfo.to_string());
            }
        }
    }
    found
}

fn should_collect_resolved_value(field_key: &str, resolved: &str, had_refs: bool) -> bool {
    if resolved.len() < MIN_SCRUBBED_SECRET_BYTES {
        return false;
    }
    if had_refs {
        return true;
    }
    is_sensitive_field_name(field_key) || looks_like_credential_literal(resolved)
}

fn is_sensitive_field_name(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let substring_match = [
        "auth",
        "token",
        "secret",
        "key",
        "pass",
        "pwd",
        "cred",
        "cookie",
        "session",
        "dsn",
        "conn",
        "database_url",
        "private",
        "bearer",
        "jwt",
        "oauth",
        "signature",
        "sig",
    ]
    .iter()
    .any(|needle| lower.contains(needle));
    if substring_match {
        return true;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|segment| segment == "pat")
}

fn looks_like_credential_literal(value: &str) -> bool {
    let trimmed = value.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("bearer ")
        || lower.starts_with("basic ")
        || lower.starts_with("token ")
        || [
            "sk-",
            "sk_",
            "pk_",
            "rk_",
            "figd_",
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "github_pat_",
            "glpat-",
            "xoxb-",
            "xoxp-",
            "xox",
            "npm_",
            "hf_",
            "r8_",
        ]
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

/// User-scoped registry of External MCP Servers persisted atomically with `0600` permissions
/// under `~/.config/zonda/external-mcp.json`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalMcpRegistry {
    pub schema_version: u32,
    pub servers: Vec<ExternalMcpServer>,
}

impl fmt::Debug for ExternalMcpRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExternalMcpRegistry")
            .field("schema_version", &self.schema_version)
            .field("servers", &self.redacted_servers())
            .finish()
    }
}

impl ExternalMcpRegistry {
    /// Creates an empty External MCP Server registry at [`EXTERNAL_MCP_SCHEMA_VERSION`].
    pub fn empty() -> Self {
        Self {
            schema_version: EXTERNAL_MCP_SCHEMA_VERSION,
            servers: Vec::new(),
        }
    }

    /// Validates schema version, default capacity bounds, case-insensitive name uniqueness, and
    /// every registered server.
    pub fn validate(&self) -> Result<(), AcpError> {
        self.validate_with_limits(ExternalMcpLimits::default())
    }

    /// Validates schema version, explicit `limits`, case-insensitive name uniqueness, and every
    /// registered server.
    pub fn validate_with_limits(&self, limits: ExternalMcpLimits) -> Result<(), AcpError> {
        let Self {
            schema_version,
            servers,
        } = self;

        if *schema_version != EXTERNAL_MCP_SCHEMA_VERSION {
            return Err(AcpError::UnsupportedSchemaVersion {
                found: *schema_version,
                expected: EXTERNAL_MCP_SCHEMA_VERSION,
            });
        }
        if servers.len() > limits.max_servers {
            return Err(AcpError::TooManyExternalMcpServers {
                actual: servers.len(),
                max: limits.max_servers,
            });
        }

        let mut seen_names = BTreeSet::new();
        for server in servers {
            server.validate()?;
            let lower = server.name.to_ascii_lowercase();
            if !seen_names.insert(lower) {
                return Err(AcpError::InvalidExternalMcp {
                    field: "servers",
                    reason: format!("duplicate External MCP Server name `{}`", server.name),
                });
            }
        }

        Ok(())
    }

    /// Loads `<config_dir>/external-mcp.json` using default bounds. Returns an empty registry when
    /// `config_dir` or `external-mcp.json` does not yet exist.
    pub fn load(config_dir: &Path) -> Result<Self, AcpError> {
        Self::load_with_limits(config_dir, ExternalMcpLimits::default())
    }

    /// Loads `<config_dir>/external-mcp.json` enforcing `limits`, traversal checks, and symlink
    /// escape rejection.
    pub fn load_with_limits(
        config_dir: &Path,
        limits: ExternalMcpLimits,
    ) -> Result<Self, AcpError> {
        validate_no_traversal(config_dir)?;
        let normalized_cfg = normalize_symlink_check_path(config_dir)?;
        if let Ok(meta) = fs::symlink_metadata(&normalized_cfg)
            && meta.file_type().is_symlink()
        {
            return Err(AcpError::PathTraversal {
                path: normalized_cfg,
            });
        }

        if !normalized_cfg.exists() {
            return Ok(Self::empty());
        }

        let canonical_cfg = fs::canonicalize(&normalized_cfg).map_err(|source| AcpError::Io {
            path: normalized_cfg.clone(),
            source,
        })?;
        if !canonical_cfg.is_dir() {
            return Err(AcpError::NotADirectory {
                path: canonical_cfg,
            });
        }

        let candidate = canonical_cfg.join(EXTERNAL_MCP_FILE_NAME);
        let meta = match fs::symlink_metadata(&candidate) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::empty()),
            Err(source) => {
                return Err(AcpError::Io {
                    path: candidate,
                    source,
                });
            }
        };
        if meta.file_type().is_symlink() {
            return Err(AcpError::PathTraversal { path: candidate });
        }
        let canonical_file = fs::canonicalize(&candidate).map_err(|source| AcpError::Io {
            path: candidate.clone(),
            source,
        })?;
        if !canonical_file.starts_with(&canonical_cfg) {
            return Err(AcpError::PathTraversal { path: candidate });
        }
        if !canonical_file.is_file() {
            return Err(AcpError::NotAFile {
                path: canonical_file,
            });
        }

        let bytes = read_bounded_file(&canonical_file, limits.max_bytes)?;
        validate_json_depth(&bytes, limits.max_depth)?;
        let text =
            std::str::from_utf8(&bytes).map_err(|source| AcpError::InvalidUtf8 { source })?;
        let registry: Self =
            serde_json::from_str(text).map_err(|source| AcpError::MalformedJson { source })?;
        registry.validate_with_limits(limits)?;
        Ok(registry)
    }

    /// Atomically persists the registry to `<config_dir>/external-mcp.json` with `0600`
    /// permissions on Unix and enforces `0700` permissions on `config_dir` on Unix.
    pub fn save(&self, config_dir: &Path) -> Result<PathBuf, AcpError> {
        validate_no_traversal(config_dir)?;
        self.validate()?;

        let normalized_cfg = normalize_symlink_check_path(config_dir)?;
        if let Ok(meta) = fs::symlink_metadata(&normalized_cfg)
            && meta.file_type().is_symlink()
        {
            return Err(AcpError::PathTraversal {
                path: normalized_cfg,
            });
        }

        if !normalized_cfg.exists() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = fs::DirBuilder::new();
                builder.recursive(true).mode(0o700);
                builder
                    .create(&normalized_cfg)
                    .map_err(|source| AcpError::Io {
                        path: normalized_cfg.clone(),
                        source,
                    })?;
            }
            #[cfg(not(unix))]
            {
                fs::create_dir_all(&normalized_cfg).map_err(|source| AcpError::Io {
                    path: normalized_cfg.clone(),
                    source,
                })?;
            }
        }

        let canonical_cfg = fs::canonicalize(&normalized_cfg).map_err(|source| AcpError::Io {
            path: normalized_cfg.clone(),
            source,
        })?;
        if !canonical_cfg.is_dir() {
            return Err(AcpError::NotADirectory {
                path: canonical_cfg,
            });
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&canonical_cfg, fs::Permissions::from_mode(0o700)).map_err(
                |source| AcpError::Io {
                    path: canonical_cfg.clone(),
                    source,
                },
            )?;
        }

        let final_path = canonical_cfg.join(EXTERNAL_MCP_FILE_NAME);
        if let Ok(meta) = fs::symlink_metadata(&final_path) {
            if meta.file_type().is_symlink() {
                return Err(AcpError::PathTraversal { path: final_path });
            }
            if !meta.file_type().is_file() {
                return Err(AcpError::NotAFile { path: final_path });
            }
        }

        let mut rendered = serde_json::to_string_pretty(self)
            .map_err(|source| AcpError::MalformedJson { source })?;
        rendered.push('\n');
        if rendered.len() > DEFAULT_MAX_EXTERNAL_MCP_FILE_BYTES {
            return Err(AcpError::FileTooLarge {
                actual: rendered.len() as u64,
                max: DEFAULT_MAX_EXTERNAL_MCP_FILE_BYTES,
            });
        }

        let nonce = random_hex(8)?;
        let tmp_name = format!(
            ".{EXTERNAL_MCP_FILE_NAME}.{}.{nonce}.tmp",
            std::process::id(),
        );
        let tmp_path = canonical_cfg.join(tmp_name);

        let mut opts = OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        let mut tmp_file = opts.open(&tmp_path).map_err(|source| AcpError::Io {
            path: tmp_path.clone(),
            source,
        })?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tmp_file
                .set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|source| AcpError::Io {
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
            return Err(AcpError::Io {
                path: tmp_path,
                source,
            });
        }

        if let Err(source) = fs::rename(&tmp_path, &final_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(AcpError::Io {
                path: final_path,
                source,
            });
        }

        Ok(final_path)
    }

    /// Looks up a configured External MCP Server by name (case-insensitive).
    pub fn get(&self, name: &str) -> Option<&ExternalMcpServer> {
        self.servers
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(name))
    }

    /// Validates and inserts or updates an External MCP Server (matching existing entries
    /// case-insensitively on `name`).
    pub fn upsert(&mut self, server: ExternalMcpServer) -> Result<(), AcpError> {
        server.validate()?;
        if let Some(existing) = self
            .servers
            .iter_mut()
            .find(|s| s.name.eq_ignore_ascii_case(&server.name))
        {
            *existing = server;
            return Ok(());
        }
        if self.servers.len() >= DEFAULT_MAX_EXTERNAL_MCP_SERVERS {
            return Err(AcpError::TooManyExternalMcpServers {
                actual: self.servers.len().saturating_add(1),
                max: DEFAULT_MAX_EXTERNAL_MCP_SERVERS,
            });
        }
        self.servers.push(server);
        Ok(())
    }

    /// Validates and inserts or updates an External MCP Server while preserving existing
    /// headers or environment variables when editing a server with the same transport kind.
    ///
    /// Incoming entries overwrite matching keys unless the incoming value is empty and the key
    /// already exists, in which case the existing value is retained. Keys not mentioned in the
    /// incoming transport are kept intact.
    pub fn upsert_preserving_secrets(
        &mut self,
        mut server: ExternalMcpServer,
    ) -> Result<&ExternalMcpServer, AcpError> {
        server.validate()?;
        let idx = if let Some(pos) = self
            .servers
            .iter()
            .position(|s| s.name.eq_ignore_ascii_case(&server.name))
        {
            if let Some(existing) = self.servers.get_mut(pos) {
                match (&existing.transport, &mut server.transport) {
                    (
                        McpTransport::Http {
                            headers: existing_headers,
                            ..
                        },
                        McpTransport::Http { headers, .. },
                    ) => {
                        let mut merged = existing_headers.clone();
                        for (k, v) in std::mem::take(headers) {
                            let has_existing = merged
                                .keys()
                                .any(|existing_k| existing_k.eq_ignore_ascii_case(&k));
                            if v.is_empty() && has_existing {
                                continue;
                            }
                            merged.retain(|existing_k, _| !existing_k.eq_ignore_ascii_case(&k));
                            merged.insert(k, v);
                        }
                        *headers = merged;
                    }
                    (
                        McpTransport::Stdio {
                            env: existing_env, ..
                        },
                        McpTransport::Stdio { env, .. },
                    ) => {
                        let mut merged = existing_env.clone();
                        for (k, v) in std::mem::take(env) {
                            if v.is_empty() && merged.contains_key(&k) {
                                continue;
                            }
                            merged.insert(k, v);
                        }
                        *env = merged;
                    }
                    _ => {}
                }
                server.validate()?;
                *existing = server;
            }
            pos
        } else {
            if self.servers.len() >= DEFAULT_MAX_EXTERNAL_MCP_SERVERS {
                return Err(AcpError::TooManyExternalMcpServers {
                    actual: self.servers.len().saturating_add(1),
                    max: DEFAULT_MAX_EXTERNAL_MCP_SERVERS,
                });
            }
            self.servers.push(server);
            self.servers.len().saturating_sub(1)
        };
        match self.servers.get(idx) {
            Some(stored) => Ok(stored),
            None => Err(AcpError::InvalidExternalMcp {
                field: "server",
                reason: "failed to store External MCP server".to_string(),
            }),
        }
    }

    /// Toggles `enabled` on an existing External MCP Server (case-insensitive name match).
    pub fn set_enabled(
        &mut self,
        name: &str,
        enabled: bool,
    ) -> Result<&ExternalMcpServer, AcpError> {
        let Some(existing) = self
            .servers
            .iter_mut()
            .find(|s| s.name.eq_ignore_ascii_case(name))
        else {
            return Err(AcpError::ExternalMcpNotFound {
                name: name.to_string(),
            });
        };
        existing.enabled = enabled;
        Ok(existing)
    }

    /// Removes an existing External MCP Server by name (case-insensitive match).
    pub fn remove(&mut self, name: &str) -> Result<ExternalMcpServer, AcpError> {
        let Some(pos) = self
            .servers
            .iter()
            .position(|s| s.name.eq_ignore_ascii_case(name))
        else {
            return Err(AcpError::ExternalMcpNotFound {
                name: name.to_string(),
            });
        };
        Ok(self.servers.remove(pos))
    }

    /// Returns redacted copies of all configured servers safe for daemon APIs and UI display.
    pub fn redacted_servers(&self) -> Vec<RedactedExternalMcpServer> {
        self.servers
            .iter()
            .map(ExternalMcpServer::redacted)
            .collect()
    }

    /// Resolves all enabled servers into validated wire [`McpServerConfig`] entries for ACP
    /// `session/new`, skipping disabled servers.
    pub fn resolve_enabled_servers<F>(&self, lookup: F) -> Result<Vec<McpServerConfig>, AcpError>
    where
        F: FnMut(SecretRefKind, &str) -> Option<String>,
    {
        let (configs, _secrets) = self.resolve_enabled_servers_with_secrets(lookup)?;
        Ok(configs)
    }

    /// Resolves all enabled servers into validated wire [`McpServerConfig`] entries alongside
    /// every deduplicated sensitive/resolved string value that must be scrubbed from persisted
    /// chat logs.
    pub fn resolve_enabled_servers_with_secrets<F>(
        &self,
        mut lookup: F,
    ) -> Result<(Vec<McpServerConfig>, Vec<String>), AcpError>
    where
        F: FnMut(SecretRefKind, &str) -> Option<String>,
    {
        self.validate()?;
        let mut configs = Vec::new();
        let mut sensitive_values = BTreeSet::new();
        for server in self.servers.iter().filter(|s| s.enabled) {
            let (cfg, secrets) = server.resolve_to_mcp_config_with_secrets(&mut lookup)?;
            configs.push(cfg);
            sensitive_values.extend(secrets);
        }
        Ok((configs, sensitive_values.into_iter().collect()))
    }
}

/// Normalizes `path` before `fs::symlink_metadata` (`lstat`) by collapsing redundant separators
/// and stripping trailing `.` segments so POSIX `lstat` cannot silently follow a symlink via
/// trailing `/` or `/.`.
fn normalize_symlink_check_path(path: &Path) -> Result<PathBuf, AcpError> {
    let normalized: PathBuf = path.components().collect();
    if normalized.as_os_str().is_empty() {
        return Err(AcpError::PathTraversal {
            path: path.to_path_buf(),
        });
    }
    Ok(normalized)
}

/// Reads an optional user-scoped secret store map (`<config_dir>/secrets.json`) when present,
/// enforcing traversal, symlink (both `config_dir` and `secrets.json`), size, and depth bounds
/// (and `0600` mode check on Unix).
///
/// Missing or insecure files return an empty map so `${env:...}` works without a secret store file.
pub fn load_optional_user_secret_store(config_dir: &Path) -> BTreeMap<String, String> {
    if validate_no_traversal(config_dir).is_err() {
        return BTreeMap::new();
    }
    let Ok(normalized_cfg) = normalize_symlink_check_path(config_dir) else {
        return BTreeMap::new();
    };
    if let Ok(cfg_meta) = fs::symlink_metadata(&normalized_cfg)
        && cfg_meta.file_type().is_symlink()
    {
        return BTreeMap::new();
    }
    let Ok(canonical_cfg) = fs::canonicalize(&normalized_cfg) else {
        return BTreeMap::new();
    };
    if !canonical_cfg.is_dir() {
        return BTreeMap::new();
    }
    let path = canonical_cfg.join(USER_SECRET_STORE_FILE_NAME);
    let Ok(meta) = fs::symlink_metadata(&path) else {
        return BTreeMap::new();
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return BTreeMap::new();
    }
    let Ok(canonical_file) = fs::canonicalize(&path) else {
        return BTreeMap::new();
    };
    if !canonical_file.starts_with(&canonical_cfg) {
        return BTreeMap::new();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return BTreeMap::new();
        }
    }
    let Ok(bytes) = read_bounded_file(&canonical_file, MAX_USER_SECRET_STORE_BYTES) else {
        return BTreeMap::new();
    };
    if validate_json_depth(&bytes, 8).is_err() {
        return BTreeMap::new();
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return BTreeMap::new();
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(text) else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    let map_obj = val
        .get("secrets")
        .and_then(serde_json::Value::as_object)
        .or_else(|| val.as_object());
    if let Some(obj) = map_obj {
        for (k, v) in obj {
            // Support both flat string fixtures and `UserSecretStore`'s
            // `{"value": "...", "updated_at": "..."}` entries.
            if let Some(s) = v
                .as_str()
                .or_else(|| v.get("value").and_then(serde_json::Value::as_str))
            {
                out.insert(k.clone(), s.to_string());
            }
        }
    }
    out
}

/// Returns `true` when `command` refers to a known shell interpreter (including versioned forms
/// like `bash5`, `zsh-5.9`, `ksh93`, `pwsh-7`) or a command-trampoline wrapper binary (`env`,
/// `busybox`, `toybox`, `xargs`, `nohup`, `timeout`, `sudo`, etc.) that must never be launched as
/// an MCP stdio server.
pub(crate) fn is_shell_interpreter(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return false;
    }
    let basename = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();

    if basename == "command.com" {
        return true;
    }

    let stem = basename
        .strip_suffix(".exe")
        .or_else(|| basename.strip_suffix(".cmd"))
        .or_else(|| basename.strip_suffix(".bat"))
        .or_else(|| basename.strip_suffix(".com"))
        .unwrap_or(basename.as_str());

    const SHELL_STEMS: &[&str] = &[
        "sh",
        "bash",
        "dash",
        "ash",
        "zsh",
        "fish",
        "ksh",
        "csh",
        "tcsh",
        "mksh",
        "rbash",
        "cmd",
        "powershell",
        "pwsh",
        "wsl",
        "nu",
        "nushell",
        "elvish",
        "xonsh",
        "ion",
    ];
    if SHELL_STEMS
        .iter()
        .any(|shell| matches_exact_or_versioned(stem, shell))
    {
        return true;
    }

    const WRAPPER_STEMS: &[&str] = &[
        "env",
        "busybox",
        "toybox",
        "xargs",
        "nohup",
        "timeout",
        "stdbuf",
        "setsid",
        "chroot",
        "nice",
        "ionice",
        "sudo",
        "su",
        "doas",
        "runuser",
        "script",
        "expect",
        "osascript",
        "wscript",
        "cscript",
        "mshta",
        "rundll32",
        "regsvr32",
    ];
    WRAPPER_STEMS
        .iter()
        .any(|wrapper| matches_exact_or_versioned(stem, wrapper))
}

fn matches_exact_or_versioned(stem: &str, base: &str) -> bool {
    if stem == base {
        return true;
    }
    let Some(suffix) = stem.strip_prefix(base) else {
        return false;
    };
    if suffix.is_empty() {
        return true;
    }
    let version_part = suffix
        .strip_prefix('-')
        .or_else(|| suffix.strip_prefix('.'))
        .unwrap_or(suffix);
    !version_part.is_empty()
        && version_part
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_digit())
        && version_part
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'.' || b == b'-')
}

/// Validates an HTTPS URL (non-empty host, optional valid port `1..=65535`, no userinfo/control).
pub(crate) fn validate_https_url(url: &str) -> Result<(), &'static str> {
    if url.is_empty() || url.chars().any(|c| c.is_control() || c.is_ascii_whitespace()) {
        return Err("MCP HTTP URL cannot be empty or contain whitespace/control characters");
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return Err("MCP HTTP URL must use `https://` scheme");
    };
    let (authority, path) = split_authority_and_path(rest)?;
    if authority.is_empty() || authority.contains('@') || path.is_empty() {
        return Err("MCP HTTPS URL authority is malformed or contains userinfo");
    }

    validate_host_port(authority)
}

/// Validates a loopback `http://` URL (`127.0.0.1:<port>`, `localhost:<port>`, `[::1]:<port>`).
pub(crate) fn validate_loopback_http_url_str(url: &str) -> Result<(), &'static str> {
    if url.is_empty() || url.chars().any(|c| c.is_control() || c.is_ascii_whitespace()) {
        return Err("MCP HTTP URL cannot be empty or contain whitespace/control characters");
    }
    let Some(rest) = url.strip_prefix("http://") else {
        return Err("MCP HTTP URL must use loopback `http://` scheme (ADR-0002)");
    };

    let (authority, path) = split_authority_and_path(rest)?;
    if authority.contains('@') || path.is_empty() {
        return Err("MCP HTTP URL authority must not contain userinfo");
    }

    let is_loopback = if let Some(after_v6) = authority.strip_prefix("[::1]:") {
        parse_nonzero_port(after_v6)
    } else if let Some(after_v4) = authority.strip_prefix("127.0.0.1:") {
        parse_nonzero_port(after_v4)
    } else if let Some((host, port_str)) = authority.split_once(':') {
        host.eq_ignore_ascii_case("localhost") && parse_nonzero_port(port_str)
    } else {
        false
    };

    if !is_loopback {
        return Err(
            "MCP HTTP URL must target loopback (127.0.0.1, localhost, or [::1]) with explicit port",
        );
    }
    Ok(())
}

fn validate_external_http_url(url: &str, allow_insecure_loopback: bool) -> Result<(), AcpError> {
    if url.starts_with("https://") {
        validate_https_url(url).map_err(|reason| AcpError::InvalidExternalMcp {
            field: "url",
            reason: reason.to_string(),
        })
    } else if url.starts_with("http://") {
        if !allow_insecure_loopback {
            return Err(AcpError::InvalidExternalMcp {
                field: "url",
                reason: "External MCP HTTP endpoints require `https://` unless `allow_insecure_loopback` is enabled for a loopback address".to_string(),
            });
        }
        validate_loopback_http_url_str(url).map_err(|reason| AcpError::InvalidExternalMcp {
            field: "url",
            reason: reason.to_string(),
        })
    } else {
        Err(AcpError::InvalidExternalMcp {
            field: "url",
            reason: "External MCP HTTP URL must use `https://` scheme".to_string(),
        })
    }
}

fn split_authority_and_path(rest: &str) -> Result<(&str, &str), &'static str> {
    match rest.find(['/', '?', '#']) {
        Some(idx) => {
            let auth = rest.get(..idx).ok_or("malformed MCP URL authority")?;
            let tail = rest.get(idx..).ok_or("malformed MCP URL path")?;
            Ok((auth, tail))
        }
        None => Ok((rest, "/")),
    }
}

fn validate_host_port(authority: &str) -> Result<(), &'static str> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close_idx) = after_open.find(']') else {
            return Err("unclosed IPv6 literal in MCP URL");
        };
        let host = after_open
            .get(..close_idx)
            .ok_or("malformed IPv6 host in MCP URL")?;
        if host.parse::<Ipv6Addr>().is_err() {
            return Err("invalid IPv6 host in MCP URL");
        }
        let remainder = after_open
            .get(close_idx + 1..)
            .ok_or("malformed IPv6 port suffix in MCP URL")?;
        if remainder.is_empty() {
            return Ok(());
        }
        let Some(port_str) = remainder.strip_prefix(':') else {
            return Err("invalid port delimiter after IPv6 host in MCP URL");
        };
        if !parse_nonzero_port(port_str) {
            return Err("invalid port in MCP URL");
        }
        return Ok(());
    }

    let (host, port_opt) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return Err("invalid host in MCP HTTPS URL");
    }
    if let Some(port_str) = port_opt
        && !parse_nonzero_port(port_str)
    {
        return Err("invalid port in MCP HTTPS URL");
    }
    Ok(())
}

fn parse_nonzero_port(raw: &str) -> bool {
    !raw.is_empty()
        && raw.bytes().all(|b| b.is_ascii_digit())
        && raw.parse::<u16>().is_ok_and(|port| port > 0)
}

fn validate_external_mcp_name(name: &str) -> Result<(), AcpError> {
    if name.trim().is_empty() {
        return Err(AcpError::InvalidExternalMcp {
            field: "name",
            reason: "server name cannot be empty".to_string(),
        });
    }
    if name != name.trim() {
        return Err(AcpError::InvalidExternalMcp {
            field: "name",
            reason: "server name cannot have leading or trailing whitespace".to_string(),
        });
    }
    if name.len() > MAX_EXTERNAL_MCP_NAME_BYTES {
        return Err(AcpError::InvalidExternalMcp {
            field: "name",
            reason: format!("server name exceeds maximum length ({MAX_EXTERNAL_MCP_NAME_BYTES})"),
        });
    }
    if name.eq_ignore_ascii_case(ZONDA_MCP_SERVER_NAME) {
        return Err(AcpError::InvalidExternalMcp {
            field: "name",
            reason: format!("server name `{ZONDA_MCP_SERVER_NAME}` is reserved"),
        });
    }
    if name.contains("..")
        || name.contains('/')
        || name.contains('\\')
        || name
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\0')
    {
        return Err(AcpError::InvalidExternalMcp {
            field: "name",
            reason: "server name contains forbidden whitespace, control, or path characters"
                .to_string(),
        });
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        || name.starts_with('.')
        || name.ends_with('.')
    {
        return Err(AcpError::InvalidExternalMcp {
            field: "name",
            reason: "server name must use ASCII letters, digits, '-', '_', or '.'".to_string(),
        });
    }
    Ok(())
}

pub(crate) fn validate_stdio_command_no_traversal(command: &str) -> Result<(), AcpError> {
    validate_no_traversal(Path::new(command))?;
    if command
        .split(['/', '\\'])
        .any(|segment| segment == "..")
    {
        return Err(AcpError::PathTraversal {
            path: PathBuf::from(command),
        });
    }
    Ok(())
}

enum SecretRefSegment<'a> {
    Literal(&'a str),
    Reference(SecretRefKind, &'a str),
}

fn visit_secret_references<'a, F>(
    input: &'a str,
    field: &'static str,
    mut on_segment: F,
) -> Result<usize, AcpError>
where
    F: FnMut(SecretRefSegment<'a>) -> Result<(), AcpError>,
{
    let mut cursor = 0usize;
    let mut ref_count = 0usize;
    while let Some(rel_start) = input.get(cursor..).and_then(|s| s.find("${")) {
        let start = cursor.saturating_add(rel_start);
        if let Some(prefix) = input.get(cursor..start)
            && !prefix.is_empty()
        {
            on_segment(SecretRefSegment::Literal(prefix))?;
        }
        let body_start = start.saturating_add(2);
        let Some(after_open) = input.get(body_start..) else {
            return Err(AcpError::InvalidExternalMcp {
                field,
                reason: "unclosed secret reference".to_string(),
            });
        };
        let Some(rel_end) = after_open.find('}') else {
            return Err(AcpError::InvalidExternalMcp {
                field,
                reason: "unclosed secret reference".to_string(),
            });
        };
        let Some(body) = after_open.get(..rel_end) else {
            return Err(AcpError::InvalidExternalMcp {
                field,
                reason: "malformed secret reference".to_string(),
            });
        };
        ref_count = ref_count.saturating_add(1);
        if ref_count > MAX_SECRET_REFS_PER_VALUE {
            return Err(AcpError::InvalidExternalMcp {
                field,
                reason: format!(
                    "too many secret references in a single value (max {MAX_SECRET_REFS_PER_VALUE})"
                ),
            });
        }
        let (kind, key) = parse_secret_ref_body(body, field)?;
        on_segment(SecretRefSegment::Reference(kind, key))?;
        cursor = body_start.saturating_add(rel_end).saturating_add(1);
    }
    if let Some(tail) = input.get(cursor..)
        && !tail.is_empty()
    {
        on_segment(SecretRefSegment::Literal(tail))?;
    }
    Ok(ref_count)
}

fn validate_secret_references(input: &str, field: &'static str) -> Result<usize, AcpError> {
    visit_secret_references(input, field, |_| Ok(()))
}

fn resolve_secret_references<F>(
    server_name: &str,
    input: &str,
    field: &'static str,
    lookup: &mut F,
    sensitive_values: &mut BTreeSet<String>,
) -> Result<(String, bool), AcpError>
where
    F: FnMut(SecretRefKind, &str) -> Option<String>,
{
    let mut out = String::with_capacity(input.len().min(MAX_RESOLVED_VALUE_BYTES));
    let ref_count = visit_secret_references(input, field, |segment| match segment {
        SecretRefSegment::Literal(lit) => {
            if out.len().saturating_add(lit.len()) > MAX_RESOLVED_VALUE_BYTES {
                return Err(AcpError::InvalidExternalMcp {
                    field,
                    reason: format!(
                        "resolved value exceeds maximum length ({MAX_RESOLVED_VALUE_BYTES} bytes)"
                    ),
                });
            }
            out.push_str(lit);
            Ok(())
        }
        SecretRefSegment::Reference(kind, key) => {
            let Some(resolved) = lookup(kind, key) else {
                return Err(AcpError::MissingExternalMcpSecret {
                    server_name: server_name.to_string(),
                    kind,
                    key: key.to_string(),
                });
            };
            if resolved.is_empty() {
                return Err(AcpError::MissingExternalMcpSecret {
                    server_name: server_name.to_string(),
                    kind,
                    key: key.to_string(),
                });
            }
            if out.len().saturating_add(resolved.len()) > MAX_RESOLVED_VALUE_BYTES {
                return Err(AcpError::InvalidExternalMcp {
                    field,
                    reason: format!(
                        "resolved value exceeds maximum length ({MAX_RESOLVED_VALUE_BYTES} bytes)"
                    ),
                });
            }
            if resolved.len() >= MIN_SCRUBBED_SECRET_BYTES {
                sensitive_values.insert(resolved.clone());
            }
            out.push_str(&resolved);
            Ok(())
        }
    })?;
    Ok((out, ref_count > 0))
}

fn parse_secret_ref_body<'a>(
    body: &'a str,
    field: &'static str,
) -> Result<(SecretRefKind, &'a str), AcpError> {
    if body.contains("${") || body.contains('{') || body.contains('}') {
        return Err(AcpError::InvalidExternalMcp {
            field,
            reason: "nested secret references are not allowed".to_string(),
        });
    }
    let Some((scheme, key)) = body.split_once(':') else {
        return Err(AcpError::InvalidExternalMcp {
            field,
            reason: "secret reference must use `${env:NAME}` or `${secret:KEY}` syntax".to_string(),
        });
    };
    if key.is_empty() || key.len() > MAX_SECRET_REF_KEY_BYTES {
        return Err(AcpError::InvalidExternalMcp {
            field,
            reason: "secret reference key must be non-empty and within length limits".to_string(),
        });
    }

    match scheme {
        "env" => {
            let mut bytes = key.bytes();
            let valid_first = bytes
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_');
            let valid_rest = bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_');
            if !valid_first || !valid_rest {
                return Err(AcpError::InvalidExternalMcp {
                    field,
                    reason: "env secret reference must be a valid environment variable identifier"
                        .to_string(),
                });
            }
            Ok((SecretRefKind::Env, key))
        }
        "secret" => {
            if key.contains("..")
                || key.contains('/')
                || key.contains('\\')
                || key.starts_with('.')
                || key.ends_with('.')
                || !key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            {
                return Err(AcpError::InvalidExternalMcp {
                    field,
                    reason: "secret store key contains invalid characters or traversal".to_string(),
                });
            }
            Ok((SecretRefKind::Secret, key))
        }
        _ => Err(AcpError::InvalidExternalMcp {
            field,
            reason: "unsupported secret reference scheme; expected `env` or `secret`".to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn shell_and_wrapper_denylist_blocks_versioned_shells_and_trampolines() {
        for blocked in [
            "env",
            "/usr/bin/env",
            "busybox",
            "toybox",
            "xargs",
            "nohup",
            "timeout",
            "sudo",
            "bash5",
            "bash-5.2",
            "zsh-5.9",
            "ksh93",
            "pwsh-7.4",
            "powershell7.exe",
            "command.com",
            "osascript",
        ] {
            assert!(
                is_shell_interpreter(blocked),
                "expected `{blocked}` to be blocked as shell or command wrapper"
            );
        }

        for allowed in [
            "npx",
            "uvx",
            "node",
            "python3",
            "zonda-helper",
            "shader-mcp",
            "envy-server",
            "bashful-mcp",
        ] {
            assert!(
                !is_shell_interpreter(allowed),
                "expected `{allowed}` to be permitted as a regular executable"
            );
        }
    }

    #[test]
    fn https_ipv6_validation_uses_strict_ipv6_parsing() {
        assert!(validate_https_url("https://[::1]:8443/mcp").is_ok());
        assert!(validate_https_url("https://[2001:db8::1]/mcp").is_ok());
        assert!(validate_https_url("https://[::1::2]/mcp").is_err());
        assert!(validate_https_url("https://[zzzz]/mcp").is_err());
        assert!(validate_https_url("https://[:::]/mcp").is_err());
    }

    #[test]
    fn secret_expansion_enforces_ref_count_and_output_size_limits() {
        // Exceeding MAX_SECRET_REFS_PER_VALUE fails validation.
        let mut too_many_refs = String::new();
        for _ in 0..=MAX_SECRET_REFS_PER_VALUE {
            too_many_refs.push_str("${env:TOK}");
        }
        let mut headers = BTreeMap::new();
        headers.insert("Authorization".to_string(), too_many_refs);
        let srv = ExternalMcpServer {
            name: "dos-refs".to_string(),
            enabled: true,
            transport: McpTransport::Http {
                url: "https://mcp.example.com/v1".to_string(),
                headers,
            },
            allow_insecure_loopback: false,
        };
        assert!(matches!(
            srv.validate(),
            Err(AcpError::InvalidExternalMcp { .. })
        ));

        // Exceeding MAX_RESOLVED_VALUE_BYTES fails during resolution before OOM.
        let mut big_headers = BTreeMap::new();
        big_headers.insert(
            "Authorization".to_string(),
            "${env:BIG}${env:BIG}${env:BIG}".to_string(),
        );
        let big_srv = ExternalMcpServer {
            name: "dos-bytes".to_string(),
            enabled: true,
            transport: McpTransport::Http {
                url: "https://mcp.example.com/v1".to_string(),
                headers: big_headers,
            },
            allow_insecure_loopback: false,
        };
        let huge = "A".repeat(MAX_RESOLVED_VALUE_BYTES / 2);
        let err = big_srv
            .resolve_to_mcp_config(|_, _| Some(huge.clone()))
            .expect_err("expansion past MAX_RESOLVED_VALUE_BYTES must fail");
        assert!(matches!(err, AcpError::InvalidExternalMcp { .. }));
    }

    #[test]
    fn benign_literal_env_flags_are_not_collected_as_secrets_and_mcp_debug_is_redacted() {
        let mut env = BTreeMap::new();
        env.insert("NO_COLOR".to_string(), "1".to_string());
        env.insert("CI".to_string(), "true".to_string());
        env.insert("LOG_LEVEL".to_string(), "info".to_string());
        env.insert("API_TOKEN".to_string(), "tok-sensitive-999".to_string());
        env.insert("DYNAMIC".to_string(), "${env:DYN_SECRET}".to_string());

        let srv = ExternalMcpServer {
            name: "benign-check".to_string(),
            enabled: true,
            transport: McpTransport::Stdio {
                command: "zonda-helper".to_string(),
                args: Vec::new(),
                env,
            },
            allow_insecure_loopback: false,
        };

        let (cfg, secrets) = srv
            .resolve_to_mcp_config_with_secrets(|_, _| Some("resolved-dyn-888".to_string()))
            .expect("resolve");
        assert!(!secrets.iter().any(|s| s == "1" || s == "true" || s == "info"));
        assert!(secrets.iter().any(|s| s == "tok-sensitive-999"));
        assert!(secrets.iter().any(|s| s == "resolved-dyn-888"));

        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("tok-sensitive-999"));
        assert!(!dbg.contains("resolved-dyn-888"));
        assert!(dbg.contains(REDACTED_VALUE));
    }

    #[test]
    fn load_optional_user_secret_store_handles_formats_permissions_symlinks_and_bounds() {
        let tmp = TempDir::new().expect("tempdir");

        // 1. Flat JSON with 0600 loads cleanly.
        let flat_dir = tmp.path().join("flat");
        fs::create_dir_all(&flat_dir).expect("mkdir flat");
        let flat_file = flat_dir.join(USER_SECRET_STORE_FILE_NAME);
        fs::write(&flat_file, r#"{"alpha_key": "secret-alpha"}"#).expect("write flat");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&flat_file, fs::Permissions::from_mode(0o600)).expect("chmod 0600");
        }
        let loaded_flat = load_optional_user_secret_store(&flat_dir);
        assert_eq!(
            loaded_flat.get("alpha_key").map(String::as_str),
            Some("secret-alpha")
        );

        // 2. Nested `{"secrets": {...}}` with 0600 loads cleanly.
        let nested_dir = tmp.path().join("nested");
        fs::create_dir_all(&nested_dir).expect("mkdir nested");
        let nested_file = nested_dir.join(USER_SECRET_STORE_FILE_NAME);
        fs::write(&nested_file, r#"{"secrets": {"beta_key": "secret-beta"}}"#)
            .expect("write nested");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&nested_file, fs::Permissions::from_mode(0o600))
                .expect("chmod 0600");
        }
        let loaded_nested = load_optional_user_secret_store(&nested_dir);
        assert_eq!(
            loaded_nested.get("beta_key").map(String::as_str),
            Some("secret-beta")
        );

        // 3. Insecure 0644 permissions rejected on Unix.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&flat_file, fs::Permissions::from_mode(0o644)).expect("chmod 0644");
            assert!(load_optional_user_secret_store(&flat_dir).is_empty());

            // 4. Symlinked config_dir and symlinked secrets.json rejected on Unix.
            use std::os::unix::fs::symlink;
            let sym_cfg = tmp.path().join("sym-cfg");
            symlink(&nested_dir, &sym_cfg).expect("symlink config_dir");
            assert!(load_optional_user_secret_store(&sym_cfg).is_empty());

            let sym_file_dir = tmp.path().join("sym-file-dir");
            fs::create_dir_all(&sym_file_dir).expect("mkdir sym-file-dir");
            symlink(&nested_file, sym_file_dir.join(USER_SECRET_STORE_FILE_NAME))
                .expect("symlink secrets.json");
            assert!(load_optional_user_secret_store(&sym_file_dir).is_empty());
        }

        // 5. Oversized and deeply nested secrets.json rejected cleanly.
        let deep_dir = tmp.path().join("deep-secrets");
        fs::create_dir_all(&deep_dir).expect("mkdir deep-secrets");
        let deep_file = deep_dir.join(USER_SECRET_STORE_FILE_NAME);
        fs::write(&deep_file, format!("{}0{}", "[".repeat(20), "]".repeat(20)))
            .expect("write deep");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&deep_file, fs::Permissions::from_mode(0o600)).expect("chmod 0600");
        }
        assert!(load_optional_user_secret_store(&deep_dir).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn save_hardens_preexisting_config_dir_to_0700() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().expect("tempdir");
        let existing_cfg = tmp.path().join("preexisting-cfg");
        fs::create_dir_all(&existing_cfg).expect("mkdir");
        fs::set_permissions(&existing_cfg, fs::Permissions::from_mode(0o755)).expect("chmod 0755");

        ExternalMcpRegistry::empty()
            .save(&existing_cfg)
            .expect("save into preexisting dir");
        let mode = fs::metadata(&existing_cfg)
            .expect("stat")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700, "pre-existing config_dir must be tightened to 0700");
    }

    #[test]
    fn short_resolved_secret_refs_below_four_bytes_are_not_collected_for_scrubbing() {
        let mut env = BTreeMap::new();
        env.insert("REGION".to_string(), "${env:SHORT_2}".to_string());
        env.insert("STAGE".to_string(), "${secret:SHORT_3}".to_string());
        env.insert("TOKEN".to_string(), "${env:VALID_4}".to_string());
        env.insert("HEADER".to_string(), "Bearer ${env:SHORT_2}".to_string());

        let srv = ExternalMcpServer {
            name: "short-refs".to_string(),
            enabled: true,
            transport: McpTransport::Stdio {
                command: "zonda-helper".to_string(),
                args: Vec::new(),
                env,
            },
            allow_insecure_loopback: false,
        };

        let (_cfg, secrets) = srv
            .resolve_to_mcp_config_with_secrets(|kind, key| match (kind, key) {
                (SecretRefKind::Env, "SHORT_2") => Some("us".to_string()),
                (SecretRefKind::Secret, "SHORT_3") => Some("dev".to_string()),
                (SecretRefKind::Env, "VALID_4") => Some("abcd".to_string()),
                _ => None,
            })
            .expect("resolve");

        assert!(
            !secrets.iter().any(|s| s == "us" || s == "dev"),
            "2- and 3-char resolved values must not be collected: {secrets:?}"
        );
        assert!(
            secrets.iter().any(|s| s == "abcd"),
            "4-char resolved value must be collected: {secrets:?}"
        );
        assert!(
            secrets.iter().any(|s| s == "Bearer us"),
            "composite resolved value >= 4 chars must still be collected: {secrets:?}"
        );
    }

    #[test]
    fn upsert_preserving_secrets_retains_existing_and_extra_entries_across_edits() {
        let mut reg = ExternalMcpRegistry::empty();
        let mut initial_headers = BTreeMap::new();
        initial_headers.insert(
            "Authorization".to_string(),
            "Bearer initial-secret-1".to_string(),
        );
        initial_headers.insert("X-Team-Secret".to_string(), "team-secret-2".to_string());

        reg.upsert(ExternalMcpServer {
            name: "Figma".to_string(),
            enabled: false,
            transport: McpTransport::Http {
                url: "https://mcp.figma.example/v1".to_string(),
                headers: initial_headers,
            },
            allow_insecure_loopback: false,
        })
        .expect("initial upsert");

        // 1. Editing URL + loopback with empty headers (or blank existing key) preserves ALL headers
        //    even when matching name case-insensitively.
        let mut blank_existing = BTreeMap::new();
        blank_existing.insert("Authorization".to_string(), String::new());
        let updated = reg
            .upsert_preserving_secrets(ExternalMcpServer {
                name: "figma".to_string(),
                enabled: false,
                transport: McpTransport::Http {
                    url: "http://127.0.0.1:9001/mcp".to_string(),
                    headers: blank_existing,
                },
                allow_insecure_loopback: true,
            })
            .expect("preserve edit");
        assert!(!updated.enabled);
        assert!(updated.allow_insecure_loopback);
        match &updated.transport {
            McpTransport::Http { url, headers } => {
                assert_eq!(url, "http://127.0.0.1:9001/mcp");
                assert_eq!(
                    headers.get("Authorization").map(String::as_str),
                    Some("Bearer initial-secret-1")
                );
                assert_eq!(
                    headers.get("X-Team-Secret").map(String::as_str),
                    Some("team-secret-2")
                );
            }
            other => panic!("expected Http transport, got {other:?}"),
        }

        // 2. Rotating one header updates only that key while keeping extra headers intact.
        let mut rotated = BTreeMap::new();
        rotated.insert("Authorization".to_string(), "Bearer rotated-2".to_string());
        let rotated_srv = reg
            .upsert_preserving_secrets(ExternalMcpServer {
                name: "figma".to_string(),
                enabled: false,
                transport: McpTransport::Http {
                    url: "http://127.0.0.1:9001/mcp".to_string(),
                    headers: rotated,
                },
                allow_insecure_loopback: true,
            })
            .expect("rotate edit");
        match &rotated_srv.transport {
            McpTransport::Http { headers, .. } => {
                assert_eq!(
                    headers.get("Authorization").map(String::as_str),
                    Some("Bearer rotated-2")
                );
                assert_eq!(
                    headers.get("X-Team-Secret").map(String::as_str),
                    Some("team-secret-2")
                );
            }
            other => panic!("expected Http transport, got {other:?}"),
        }

        // 3. Stdio env preservation works identically for multi-var servers.
        let mut initial_env = BTreeMap::new();
        initial_env.insert("API_KEY".to_string(), "stdio-secret-a".to_string());
        initial_env.insert("ORG_TOKEN".to_string(), "stdio-secret-b".to_string());
        reg.upsert(ExternalMcpServer {
            name: "Helper".to_string(),
            enabled: true,
            transport: McpTransport::Stdio {
                command: "zonda-helper".to_string(),
                args: vec!["--v1".to_string()],
                env: initial_env,
            },
            allow_insecure_loopback: false,
        })
        .expect("initial stdio upsert");

        let updated_stdio = reg
            .upsert_preserving_secrets(ExternalMcpServer {
                name: "helper".to_string(),
                enabled: true,
                transport: McpTransport::Stdio {
                    command: "zonda-helper".to_string(),
                    args: vec!["--v2".to_string()],
                    env: BTreeMap::new(),
                },
                allow_insecure_loopback: false,
            })
            .expect("preserve stdio edit");
        match &updated_stdio.transport {
            McpTransport::Stdio { args, env, .. } => {
                assert_eq!(args, &vec!["--v2".to_string()]);
                assert_eq!(
                    env.get("API_KEY").map(String::as_str),
                    Some("stdio-secret-a")
                );
                assert_eq!(
                    env.get("ORG_TOKEN").map(String::as_str),
                    Some("stdio-secret-b")
                );
            }
            other => panic!("expected Stdio transport, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlink_config_dir_with_trailing_slash_or_dot_is_rejected() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let tmp = TempDir::new().expect("tempdir");
        let real_cfg = tmp.path().join("real-cfg");
        fs::create_dir_all(&real_cfg).expect("mkdir real-cfg");
        ExternalMcpRegistry::empty()
            .save(&real_cfg)
            .expect("seed real external-mcp.json");
        let secret_file = real_cfg.join(USER_SECRET_STORE_FILE_NAME);
        fs::write(&secret_file, r#"{"api_key": "secret-val"}"#).expect("write secrets.json");
        fs::set_permissions(&secret_file, fs::Permissions::from_mode(0o600)).expect("chmod 0600");

        let sym_cfg = tmp.path().join("sym-cfg");
        symlink(&real_cfg, &sym_cfg).expect("symlink sym-cfg");

        let with_trailing_slash = PathBuf::from(format!("{}/", sym_cfg.display()));
        let with_trailing_dot = PathBuf::from(format!("{}/.", sym_cfg.display()));
        let with_nested_dots = PathBuf::from(format!("{}/./.", sym_cfg.display()));

        for candidate in [&with_trailing_slash, &with_trailing_dot, &with_nested_dots] {
            let load_err = ExternalMcpRegistry::load_with_limits(
                candidate,
                ExternalMcpLimits::default(),
            )
            .expect_err("load_with_limits must reject symlinked config_dir");
            assert!(
                matches!(load_err, AcpError::PathTraversal { .. }),
                "expected PathTraversal from load_with_limits for {}, got {load_err:?}",
                candidate.display()
            );

            let save_err = ExternalMcpRegistry::empty()
                .save(candidate)
                .expect_err("save must reject symlinked config_dir");
            assert!(
                matches!(save_err, AcpError::PathTraversal { .. }),
                "expected PathTraversal from save for {}, got {save_err:?}",
                candidate.display()
            );

            assert!(
                load_optional_user_secret_store(candidate).is_empty(),
                "load_optional_user_secret_store must reject symlinked config_dir {}",
                candidate.display()
            );
        }
    }

    #[test]
    fn upsert_preserving_secrets_rotates_and_preserves_http_headers_case_insensitively() {
        let mut reg = ExternalMcpRegistry::empty();
        let mut initial_headers = BTreeMap::new();
        initial_headers.insert(
            "Authorization".to_string(),
            "Bearer old-secret-111".to_string(),
        );
        initial_headers.insert("X-Team-Secret".to_string(), "team-secret-222".to_string());

        reg.upsert(ExternalMcpServer {
            name: "case-headers".to_string(),
            enabled: true,
            transport: McpTransport::Http {
                url: "https://mcp.example.com/v1".to_string(),
                headers: initial_headers,
            },
            allow_insecure_loopback: false,
        })
        .expect("initial upsert");

        // Blank lowercase header retains existing mixed-case secret without adding a duplicate key.
        let mut blank_lower = BTreeMap::new();
        blank_lower.insert("authorization".to_string(), String::new());
        let preserved = reg
            .upsert_preserving_secrets(ExternalMcpServer {
                name: "case-headers".to_string(),
                enabled: true,
                transport: McpTransport::Http {
                    url: "https://mcp.example.com/v1".to_string(),
                    headers: blank_lower,
                },
                allow_insecure_loopback: false,
            })
            .expect("preserve blank lowercase header");
        match &preserved.transport {
            McpTransport::Http { headers, .. } => {
                assert_eq!(headers.len(), 2);
                assert_eq!(
                    headers.get("Authorization").map(String::as_str),
                    Some("Bearer old-secret-111")
                );
                assert!(!headers.contains_key("authorization"));
            }
            other => panic!("expected Http transport, got {other:?}"),
        }

        // Rotating via lowercase key evicts the old mixed-case secret instead of keeping both.
        let mut rotated_lower = BTreeMap::new();
        rotated_lower.insert(
            "authorization".to_string(),
            "Bearer new-secret-333".to_string(),
        );
        let rotated = reg
            .upsert_preserving_secrets(ExternalMcpServer {
                name: "case-headers".to_string(),
                enabled: true,
                transport: McpTransport::Http {
                    url: "https://mcp.example.com/v1".to_string(),
                    headers: rotated_lower,
                },
                allow_insecure_loopback: false,
            })
            .expect("rotate lowercase header");
        match &rotated.transport {
            McpTransport::Http { headers, .. } => {
                assert_eq!(headers.len(), 2);
                assert!(!headers.contains_key("Authorization"));
                assert_eq!(
                    headers.get("authorization").map(String::as_str),
                    Some("Bearer new-secret-333")
                );
                assert_eq!(
                    headers.get("X-Team-Secret").map(String::as_str),
                    Some("team-secret-222")
                );
                assert!(
                    !headers.values().any(|v| v.contains("old-secret-111")),
                    "old rotated secret must be evicted"
                );
            }
            other => panic!("expected Http transport, got {other:?}"),
        }
    }

    #[test]
    fn case_insensitive_duplicate_http_headers_are_rejected_across_parse_validate_and_upsert() {
        // 1. JSON deserialization via acp_http_headers rejects case-insensitive duplicates.
        let dup_json = r#"{
            "name": "figma",
            "enabled": true,
            "transport": {
                "type": "http",
                "url": "https://mcp.figma.example/v1",
                "headers": [
                    {"name": "Authorization", "value": "Bearer A"},
                    {"name": "authorization", "value": "Bearer B"}
                ]
            },
            "allow_insecure_loopback": false
        }"#;
        let parse_err = serde_json::from_str::<ExternalMcpServer>(dup_json)
            .expect_err("case-insensitive duplicate headers must fail deserialization");
        assert!(parse_err.to_string().contains("duplicate HTTP header"));

        // 2. Direct Rust-constructed BTreeMap with case-insensitive duplicates fails validate,
        //    validate_mcp_server_config, upsert, and upsert_preserving_secrets.
        let mut dup_headers = BTreeMap::new();
        dup_headers.insert("Authorization".to_string(), "Bearer A".to_string());
        dup_headers.insert("authorization".to_string(), "Bearer B".to_string());
        let dup_server = ExternalMcpServer {
            name: "figma".to_string(),
            enabled: true,
            transport: McpTransport::Http {
                url: "https://mcp.figma.example/v1".to_string(),
                headers: dup_headers.clone(),
            },
            allow_insecure_loopback: false,
        };
        assert!(matches!(
            dup_server.validate(),
            Err(AcpError::InvalidExternalMcp {
                field: "headers",
                ..
            })
        ));

        let dup_cfg = McpServerConfig {
            name: "figma".to_string(),
            transport: McpTransport::Http {
                url: "https://mcp.figma.example/v1".to_string(),
                headers: dup_headers,
            },
        };
        assert!(matches!(
            validate_mcp_server_config(&dup_cfg),
            Err(AcpError::InvalidProfile {
                field: "mcp_server.headers",
                ..
            })
        ));

        let mut reg = ExternalMcpRegistry::empty();
        assert!(matches!(
            reg.upsert(dup_server.clone()),
            Err(AcpError::InvalidExternalMcp {
                field: "headers",
                ..
            })
        ));

        // Seed a valid server, then ensure upsert_preserving_secrets rejects case-insensitive
        // duplicate incoming headers without corrupting existing state.
        let mut clean_headers = BTreeMap::new();
        clean_headers.insert("Authorization".to_string(), "Bearer original".to_string());
        reg.upsert(ExternalMcpServer {
            name: "figma".to_string(),
            enabled: true,
            transport: McpTransport::Http {
                url: "https://mcp.figma.example/v1".to_string(),
                headers: clean_headers,
            },
            allow_insecure_loopback: false,
        })
        .expect("seed valid server");

        assert!(matches!(
            reg.upsert_preserving_secrets(dup_server),
            Err(AcpError::InvalidExternalMcp {
                field: "headers",
                ..
            })
        ));
        let preserved = reg.get("figma").expect("original server intact");
        match &preserved.transport {
            McpTransport::Http { headers, .. } => {
                assert_eq!(headers.len(), 1);
                assert_eq!(
                    headers.get("Authorization").map(String::as_str),
                    Some("Bearer original")
                );
            }
            other => panic!("expected Http transport, got {other:?}"),
        }
    }

    #[test]
    fn literal_http_headers_and_stdio_uri_or_pat_credentials_are_collected_for_scrubbing() {
        // 1. Literal HTTP headers (including custom names like X-Figma-Pat and opaque names) are collected.
        let mut http_headers = BTreeMap::new();
        http_headers.insert("X-Figma-Pat".to_string(), "figd_secret_987654".to_string());
        http_headers.insert(
            "X-Custom-Opaque".to_string(),
            "opaque-header-cred-4321".to_string(),
        );
        http_headers.insert(
            "Authorization".to_string(),
            "Bearer bare-token-5555".to_string(),
        );
        let http_srv = ExternalMcpServer {
            name: "figma".to_string(),
            enabled: true,
            transport: McpTransport::Http {
                url: "https://mcp.figma.example/v1".to_string(),
                headers: http_headers,
            },
            allow_insecure_loopback: false,
        };
        let (_cfg, http_secrets) = http_srv
            .resolve_to_mcp_config_with_secrets(|_, _| None)
            .expect("resolve http");
        assert!(http_secrets.iter().any(|s| s == "figd_secret_987654"));
        assert!(http_secrets.iter().any(|s| s == "opaque-header-cred-4321"));
        assert!(http_secrets.iter().any(|s| s == "Bearer bare-token-5555"));
        assert!(http_secrets.iter().any(|s| s == "bare-token-5555"));

        // 2. Literal Stdio env vars with URI credentials, broadened sensitive names, and PAT
        //    prefixes are collected while benign env vars (including PATH) are NOT.
        let mut stdio_env = BTreeMap::new();
        stdio_env.insert(
            "DATABASE_URL".to_string(),
            "postgres://user:supersecret@host/db".to_string(),
        );
        stdio_env.insert(
            "ENDPOINT_URI".to_string(),
            "redis://:redispass99@127.0.0.1:6379/0".to_string(),
        );
        stdio_env.insert("FIGMA_PAT".to_string(), "plain-pat-value-123".to_string());
        stdio_env.insert("MISC_VAL".to_string(), "figd_secret_987654".to_string());
        stdio_env.insert("SLACK_BOT".to_string(), "xoxb-slack-token-123".to_string());
        stdio_env.insert("HF_VAL".to_string(), "hf_tokenvalue1234".to_string());
        stdio_env.insert("PATH".to_string(), "/usr/local/bin:/usr/bin".to_string());
        stdio_env.insert("SSH_REPO".to_string(), "ssh://git@github.com/org/repo".to_string());

        let stdio_srv = ExternalMcpServer {
            name: "db-tool".to_string(),
            enabled: true,
            transport: McpTransport::Stdio {
                command: "zonda-helper".to_string(),
                args: Vec::new(),
                env: stdio_env,
            },
            allow_insecure_loopback: false,
        };
        let (_cfg, stdio_secrets) = stdio_srv
            .resolve_to_mcp_config_with_secrets(|_, _| None)
            .expect("resolve stdio");

        for expected in [
            "postgres://user:supersecret@host/db",
            "user:supersecret",
            "supersecret",
            "redis://:redispass99@127.0.0.1:6379/0",
            ":redispass99",
            "redispass99",
            "plain-pat-value-123",
            "figd_secret_987654",
            "xoxb-slack-token-123",
            "hf_tokenvalue1234",
        ] {
            assert!(
                stdio_secrets.iter().any(|s| s == expected),
                "expected `{expected}` to be collected in {stdio_secrets:?}"
            );
        }
        assert!(
            !stdio_secrets.iter().any(|s| s == "/usr/local/bin:/usr/bin"),
            "PATH must not be falsely matched by `pat`: {stdio_secrets:?}"
        );
        assert!(
            !stdio_secrets
                .iter()
                .any(|s| s == "ssh://git@github.com/org/repo" || s == "git"),
            "passwordless ssh://git@host URI must not be falsely scrubbed: {stdio_secrets:?}"
        );
    }

    #[test]
    fn uri_userinfo_credentials_preceded_by_multibyte_utf8_are_collected() {
        let mut stdio_env = BTreeMap::new();
        // 2-byte ('é'), 3-byte ('—'), and 4-byte ('🔑') UTF-8 characters immediately before scheme://
        stdio_env.insert(
            "NOTE_TWO_BYTE".to_string(),
            "conexiónépostgres://alice:utf8pass2@db.example/app".to_string(),
        );
        stdio_env.insert(
            "NOTE_THREE_BYTE".to_string(),
            "primary—redis://:utf8pass3@127.0.0.1:6379/0".to_string(),
        );
        stdio_env.insert(
            "NOTE_FOUR_BYTE".to_string(),
            "🔑https://bob:utf8pass4@api.example/v1".to_string(),
        );

        let srv = ExternalMcpServer {
            name: "utf8-uri-tool".to_string(),
            enabled: true,
            transport: McpTransport::Stdio {
                command: "zonda-helper".to_string(),
                args: Vec::new(),
                env: stdio_env,
            },
            allow_insecure_loopback: false,
        };

        let (_cfg, secrets) = srv
            .resolve_to_mcp_config_with_secrets(|_, _| None)
            .expect("resolve stdio with multibyte UTF-8 URI prefixes");

        for expected in [
            "conexiónépostgres://alice:utf8pass2@db.example/app",
            "alice:utf8pass2",
            "utf8pass2",
            "primary—redis://:utf8pass3@127.0.0.1:6379/0",
            ":utf8pass3",
            "utf8pass3",
            "🔑https://bob:utf8pass4@api.example/v1",
            "bob:utf8pass4",
            "utf8pass4",
        ] {
            assert!(
                secrets.iter().any(|s| s == expected),
                "expected `{expected}` to be collected after multibyte UTF-8 prefix: {secrets:?}"
            );
        }
    }

    #[test]
    fn load_optional_user_secret_store_reads_daemon_entry_objects() {
        let dir = tempfile::tempdir().expect("tempdir");
        let secret_file = dir.path().join(USER_SECRET_STORE_FILE_NAME);
        fs::write(
            &secret_file,
            r#"{"schema_version":1,"secrets":{"FIGMA_TOKEN":{"value":"fig-live-token","updated_at":"2026-12-21T00:00:00Z"},"LEGACY":"plain-val"}}"#,
        )
        .expect("write secrets.json");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&secret_file, fs::Permissions::from_mode(0o600))
                .expect("chmod 0600");
        }
        let loaded = load_optional_user_secret_store(dir.path());
        assert_eq!(
            loaded.get("FIGMA_TOKEN").map(String::as_str),
            Some("fig-live-token")
        );
        assert_eq!(loaded.get("LEGACY").map(String::as_str), Some("plain-val"));
    }
}
