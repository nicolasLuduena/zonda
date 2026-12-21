use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::bounds::{AcpLimits, validate_no_traversal};
use crate::error::AcpError;
use crate::managed::{managed_agent_package, managed_agent_program};

/// Supported external ACP agent harness profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentProfileKind {
    ClaudeCode,
    GeminiCli,
    Codex,
    #[serde(rename = "opencode")]
    OpenCode,
    Mock,
}

impl AgentProfileKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::GeminiCli => "gemini-cli",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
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
            "opencode" => Ok(Self::OpenCode),
            "mock" => Ok(Self::Mock),
            _ => Err(AcpError::InvalidProfile {
                field: "kind",
                reason: "expected one of claude-code, gemini-cli, codex, opencode, or mock",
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
    /// Returns the default OS argv profile for a supported ACP agent harness, looking only at
    /// `PATH`. See [`Self::for_kind_in`].
    pub fn for_kind(kind: AgentProfileKind) -> Result<Self, AcpError> {
        Self::for_kind_in(kind, None)
    }

    /// Returns the default OS argv profile for a supported ACP agent harness.
    ///
    /// Claude Code and Codex do not speak ACP themselves: each is driven through its adapter
    /// (`claude-agent-acp`, `codex-acp`). Gemini CLI speaks it natively under `--acp`, and
    /// OpenCode speaks it natively under `acp`.
    ///
    /// The release Zonda installed under `agents_dir` wins, since it is the one Zonda pins.
    /// Otherwise the first launch candidate found on `PATH` is used, and when none is installed
    /// the first candidate is returned so the caller can name what is missing.
    pub fn for_kind_in(
        kind: AgentProfileKind,
        agents_dir: Option<&Path>,
    ) -> Result<Self, AcpError> {
        let (program, args) = match kind {
            AgentProfileKind::Mock => (find_mock_acp_binary()?, Vec::new()),
            AgentProfileKind::ClaudeCode
            | AgentProfileKind::GeminiCli
            | AgentProfileKind::Codex
            | AgentProfileKind::OpenCode => {
                let managed = agents_dir.and_then(|dir| {
                    let program = managed_agent_program(dir, kind)?;
                    let package = managed_agent_package(kind)?;
                    Some((program, package.args))
                });
                match managed {
                    Some((program, args)) => {
                        (program, args.iter().map(|arg| (*arg).to_string()).collect())
                    }
                    None => {
                        let candidates = launch_candidates(kind);
                        let chosen = candidates
                            .iter()
                            .find(|candidate| find_program_on_path(candidate.program).is_some())
                            .or_else(|| candidates.first());
                        let Some(candidate) = chosen else {
                            return Err(AcpError::InvalidProfile {
                                field: "kind",
                                reason: "no launch command is known for this agent",
                            });
                        };
                        (
                            PathBuf::from(candidate.program),
                            candidate
                                .args
                                .iter()
                                .map(|arg| (*arg).to_string())
                                .collect(),
                        )
                    }
                }
            }
        };

        Ok(Self {
            kind,
            program,
            args,
            env: BTreeMap::new(),
            limits: AcpLimits::default(),
        })
    }

    /// Resolves [`Self::program`] to the executable that would be launched: a path is checked
    /// as given, a bare name is looked up on `PATH`. `None` means the agent is not installed.
    pub fn locate_program(&self) -> Option<PathBuf> {
        if self.program.components().count() > 1 || self.program.is_absolute() {
            return self.program.is_file().then(|| self.program.clone());
        }
        find_program_on_path(self.program.to_str()?)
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
        if self.limits.max_outbound_prompt_bytes == 0 {
            return Err(AcpError::InvalidProfile {
                field: "limits.max_outbound_prompt_bytes",
                reason: "max_outbound_prompt_bytes must be greater than zero",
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

/// One way to launch an agent: a program name looked up on `PATH`, and its argv.
struct LaunchCandidate {
    program: &'static str,
    args: &'static [&'static str],
}

/// Launch candidates for a real agent, most current first. `claude-code-acp` is the name the
/// Claude adapter shipped under before it was renamed `claude-agent-acp`.
fn launch_candidates(kind: AgentProfileKind) -> &'static [LaunchCandidate] {
    match kind {
        AgentProfileKind::ClaudeCode => &[
            LaunchCandidate {
                program: "claude-agent-acp",
                args: &[],
            },
            LaunchCandidate {
                program: "claude-code-acp",
                args: &[],
            },
        ],
        AgentProfileKind::GeminiCli => &[LaunchCandidate {
            program: "gemini",
            args: &["--acp"],
        }],
        AgentProfileKind::Codex => &[LaunchCandidate {
            program: "codex-acp",
            args: &[],
        }],
        AgentProfileKind::OpenCode => &[LaunchCandidate {
            program: "opencode",
            args: &["acp"],
        }],
        AgentProfileKind::Mock => &[],
    }
}

/// Looks up a bare program name on `PATH`, the way the OS would when spawning it.
pub fn find_program_on_path(name: &str) -> Option<PathBuf> {
    let extensions: &[&str] = if cfg!(windows) {
        &["", ".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    let path_var = env::var_os("PATH")?;
    env::split_paths(&path_var)
        .filter(|dir| !dir.as_os_str().is_empty())
        .flat_map(|dir| {
            extensions
                .iter()
                .map(move |ext| dir.join(format!("{name}{ext}")))
        })
        .find(|candidate| candidate.is_file())
}

/// Standard MCP server entry passed inside ACP `session/new` (`mcpServers`), keeping the seam
/// clean for AI2's token-gated Zonda MCP server (ADR-0001 §3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfig {
    pub name: String,
    #[serde(flatten)]
    pub transport: McpTransport,
}

/// MCP transport variants accepted in ACP `session/new`.
///
/// Its `Debug` implementation redacts HTTP header values and stdio environment values so resolved
/// credentials never leak into diagnostic logs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum McpTransport {
    Http {
        url: String,
        #[serde(default, with = "acp_http_headers")]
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

impl fmt::Debug for McpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http { url, headers } => {
                let redacted: BTreeMap<&str, &str> = headers
                    .keys()
                    .map(|k| (k.as_str(), crate::external_mcp::REDACTED_VALUE))
                    .collect();
                f.debug_struct("Http")
                    .field("url", url)
                    .field("headers", &redacted)
                    .finish()
            }
            Self::Stdio { command, args, env } => {
                let redacted: BTreeMap<&str, &str> = env
                    .keys()
                    .map(|k| (k.as_str(), crate::external_mcp::REDACTED_VALUE))
                    .collect();
                f.debug_struct("Stdio")
                    .field("command", command)
                    .field("args", args)
                    .field("env", &redacted)
                    .finish()
            }
        }
    }
}

/// Wire-level ACP `HttpHeader` object (`{"name", "value"}`) used inside `McpServer::Http.headers`.
mod acp_http_headers {
    use std::collections::BTreeMap;

    use serde::de::Error as DeError;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize)]
    struct HeaderRef<'a> {
        name: &'a str,
        value: &'a str,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct HeaderOwned {
        name: String,
        value: String,
    }

    pub fn serialize<S>(
        headers: &BTreeMap<String, String>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let list: Vec<HeaderRef<'_>> = headers
            .iter()
            .map(|(name, value)| HeaderRef {
                name: name.as_str(),
                value: value.as_str(),
            })
            .collect();
        list.serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<BTreeMap<String, String>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let list = Vec::<HeaderOwned>::deserialize(deserializer)?;
        let mut map = BTreeMap::new();
        let mut seen_lower = std::collections::BTreeSet::new();
        for header in list {
            if !seen_lower.insert(header.name.to_ascii_lowercase()) {
                return Err(D::Error::custom(format!(
                    "duplicate HTTP header `{}` in MCP server config",
                    header.name
                )));
            }
            map.insert(header.name, header.value);
        }
        Ok(map)
    }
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
