use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::bounds::{AcpLimits, validate_no_traversal};
use crate::error::AcpError;

/// Supported external ACP agent harness profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentProfileKind {
    ClaudeCode,
    GeminiCli,
    Codex,
    Mock,
}

impl AgentProfileKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::GeminiCli => "gemini-cli",
            Self::Codex => "codex",
            Self::Mock => "mock",
        }
    }
}

impl fmt::Display for AgentProfileKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AgentProfileKind {
    type Err = AcpError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "claude-code" => Ok(Self::ClaudeCode),
            "gemini-cli" => Ok(Self::GeminiCli),
            "codex" => Ok(Self::Codex),
            "mock" => Ok(Self::Mock),
            _ => Err(AcpError::InvalidProfile {
                field: "kind",
                reason: "expected one of claude-code, gemini-cli, codex, or mock",
            }),
        }
    }
}

/// Configurable subprocess specification for launching an external ACP agent directly via OS argv.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProfile {
    pub kind: AgentProfileKind,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub limits: AcpLimits,
}

impl AgentProfile {
    /// Returns the default OS argv profile for a supported ACP agent harness.
    pub fn for_kind(kind: AgentProfileKind) -> Result<Self, AcpError> {
        let (program, args) = match kind {
            AgentProfileKind::ClaudeCode => {
                (PathBuf::from("claude"), vec!["--acp".to_string()])
            }
            AgentProfileKind::GeminiCli => {
                (PathBuf::from("gemini"), vec!["--experimental-acp".to_string()])
            }
            AgentProfileKind::Codex => {
                (PathBuf::from("codex"), vec!["acp".to_string()])
            }
            AgentProfileKind::Mock => (find_mock_acp_binary()?, Vec::new()),
        };

        Ok(Self {
            kind,
            program,
            args,
            env: BTreeMap::new(),
            limits: AcpLimits::default(),
        })
    }

    /// Constructs a custom profile launching `program` with explicit OS `args` (no shell).
    pub fn custom(kind: AgentProfileKind, program: PathBuf, args: Vec<String>) -> Self {
        Self {
            kind,
            program,
            args,
            env: BTreeMap::new(),
            limits: AcpLimits::default(),
        }
    }

    /// Validates program path, OS argv entries, environment variables, and resource limits.
    pub fn validate(&self) -> Result<(), AcpError> {
        if self.program.as_os_str().is_empty() {
            return Err(AcpError::InvalidProfile {
                field: "program",
                reason: "program path cannot be empty",
            });
        }
        if self.program.as_os_str().as_encoded_bytes().contains(&0) {
            return Err(AcpError::InvalidProfile {
                field: "program",
                reason: "program path cannot contain NUL bytes",
            });
        }
        validate_no_traversal(&self.program)?;

        for arg in &self.args {
            if arg.as_bytes().contains(&0) {
                return Err(AcpError::InvalidProfile {
                    field: "args",
                    reason: "argv entries cannot contain NUL bytes",
                });
            }
        }

        for (key, value) in &self.env {
            if key.is_empty() || key.contains('=') || key.as_bytes().contains(&0) {
                return Err(AcpError::InvalidProfile {
                    field: "env",
                    reason: "environment variable keys must be non-empty without '=' or NUL",
                });
            }
            if value.as_bytes().contains(&0) {
                return Err(AcpError::InvalidProfile {
                    field: "env",
                    reason: "environment variable values cannot contain NUL bytes",
                });
            }
        }

        if self.limits.max_message_bytes == 0 {
            return Err(AcpError::InvalidProfile {
                field: "limits.max_message_bytes",
                reason: "max_message_bytes must be greater than zero",
            });
        }
        if self.limits.max_json_depth == 0 {
            return Err(AcpError::InvalidProfile {
                field: "limits.max_json_depth",
                reason: "max_json_depth must be greater than zero",
            });
        }

        Ok(())
    }
}

/// Standard MCP server entry passed inside ACP `session/new` (`mcpServers`), keeping the seam
/// clean for AI2's token-gated Zonda MCP server (ADR-0001 §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpServerConfig {
    pub name: String,
    #[serde(flatten)]
    pub transport: McpTransport,
}

/// MCP transport variants accepted in ACP `session/new`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum McpTransport {
    Http {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
}

/// Locates the deterministic `zonda-mock-acp` binary via `ZONDA_MOCK_ACP_BIN`, sibling to
/// the current executable (including `target/<profile>/` from `deps/`), or `PATH`.
pub fn find_mock_acp_binary() -> Result<PathBuf, AcpError> {
    let exe_name = if cfg!(windows) {
        "zonda-mock-acp.exe"
    } else {
        "zonda-mock-acp"
    };

    if let Some(explicit) = env::var_os("ZONDA_MOCK_ACP_BIN")
        && !explicit.is_empty()
    {
        let path = PathBuf::from(explicit);
        validate_no_traversal(&path)?;
        if path.is_file() {
            return Ok(path);
        }
    }

    if let Ok(current) = env::current_exe()
        && let Some(parent) = current.parent()
    {
        let sibling = parent.join(exe_name);
        if sibling.is_file() {
            return Ok(sibling);
        }
        if parent.file_name().and_then(|n| n.to_str()) == Some("deps")
            && let Some(profile_dir) = parent.parent()
        {
            let target_sibling = profile_dir.join(exe_name);
            if target_sibling.is_file() {
                return Ok(target_sibling);
            }
        }
    }

    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    Err(AcpError::MockBinaryNotFound)
}
