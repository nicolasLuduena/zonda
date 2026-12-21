use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::i18n::I18nCatalog;

/// Masked placeholder rendered in UI rows for External MCP Server header and env values.
pub const EXTERNAL_MCP_SECRET_MASK: &str = "••••••••";

/// Canonical Command Palette identifier for opening the External MCP Servers settings drawer.
pub const PALETTE_CMD_EXTERNAL_MCP_ID: &str = "settings.external_mcp";

/// Stable Rune element keys for the External MCP Servers settings drawer and form controls.
pub const EXTERNAL_MCP_DRAWER_KEY: &str = "external-mcp-drawer";
pub const EXTERNAL_MCP_CLOSE_BTN_KEY: &str = "external-mcp-close-btn";
pub const EXTERNAL_MCP_NAME_INPUT_KEY: &str = "external-mcp-name-input";
pub const EXTERNAL_MCP_TRANSPORT_HTTP_BTN_KEY: &str = "external-mcp-transport-http-btn";
pub const EXTERNAL_MCP_TRANSPORT_STDIO_BTN_KEY: &str = "external-mcp-transport-stdio-btn";
pub const EXTERNAL_MCP_ENDPOINT_INPUT_KEY: &str = "external-mcp-endpoint-input";
pub const EXTERNAL_MCP_ARGS_INPUT_KEY: &str = "external-mcp-args-input";
pub const EXTERNAL_MCP_SECRET_KEY_INPUT_KEY: &str = "external-mcp-secret-key-input";
pub const EXTERNAL_MCP_SECRET_VALUE_INPUT_KEY: &str = "external-mcp-secret-value-input";
pub const EXTERNAL_MCP_LOOPBACK_BTN_KEY: &str = "external-mcp-loopback-btn";
pub const EXTERNAL_MCP_ADD_BTN_KEY: &str = "external-mcp-add-btn";
pub const EXTERNAL_MCP_LIST_KEY: &str = "external-mcp-list";

fn default_enabled_true() -> bool {
    true
}

/// Wire transport mirror for `zondad`'s `/v1/external-mcp*` API (strictly zero `zonda-acp` dependency).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExternalMcpTransport {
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

impl fmt::Debug for ExternalMcpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http { url, headers } => {
                let masked: BTreeMap<&str, &str> = headers
                    .keys()
                    .map(|k| (k.as_str(), EXTERNAL_MCP_SECRET_MASK))
                    .collect();
                f.debug_struct("Http")
                    .field("url", url)
                    .field("headers", &masked)
                    .finish()
            }
            Self::Stdio { command, args, env } => {
                let masked: BTreeMap<&str, &str> = env
                    .keys()
                    .map(|k| (k.as_str(), EXTERNAL_MCP_SECRET_MASK))
                    .collect();
                f.debug_struct("Stdio")
                    .field("command", command)
                    .field("args", args)
                    .field("env", &masked)
                    .finish()
            }
        }
    }
}

/// Wire mirror for one External MCP Server returned by or sent to `zondad`.
///
/// Its `Debug` implementation masks all header and env values so secret material can never leak
/// into diagnostic logs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalMcpServerEntry {
    pub name: String,
    #[serde(default = "default_enabled_true")]
    pub enabled: bool,
    pub transport: ExternalMcpTransport,
    #[serde(default)]
    pub allow_insecure_loopback: bool,
}

impl fmt::Debug for ExternalMcpServerEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExternalMcpServerEntry")
            .field("name", &self.name)
            .field("enabled", &self.enabled)
            .field("transport", &self.transport)
            .field("allow_insecure_loopback", &self.allow_insecure_loopback)
            .finish()
    }
}

/// Transport kind selector for the External MCP Servers "Add server" form.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ExternalMcpTransportKind {
    #[default]
    Http,
    Stdio,
}

/// Localized, secret-masked display view model for one External MCP Server row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalMcpRowView {
    pub name: String,
    pub enabled: bool,
    pub transport_badge: String,
    pub endpoint_summary: String,
    pub masked_secret_entries: Vec<(String, String)>,
    pub toggle_label: String,
    pub remove_label: String,
}

/// Builds a localized, masked [`ExternalMcpRowView`] from an [`ExternalMcpServerEntry`].
pub fn build_external_mcp_row_view(
    catalog: &I18nCatalog,
    entry: &ExternalMcpServerEntry,
) -> ExternalMcpRowView {
    let (transport_badge, endpoint_summary, masked_secret_entries) = match &entry.transport {
        ExternalMcpTransport::Http { url, headers } => (
            catalog.lookup("external-mcp-transport-http"),
            url.clone(),
            headers
                .keys()
                .map(|k| (k.clone(), EXTERNAL_MCP_SECRET_MASK.to_string()))
                .collect(),
        ),
        ExternalMcpTransport::Stdio { command, args, env } => {
            let summary = if args.is_empty() {
                command.clone()
            } else {
                format!("{command} {}", args.join(" "))
            };
            (
                catalog.lookup("external-mcp-transport-stdio"),
                summary,
                env.keys()
                    .map(|k| (k.clone(), EXTERNAL_MCP_SECRET_MASK.to_string()))
                    .collect(),
            )
        }
    };

    let toggle_label = if entry.enabled {
        catalog.lookup("external-mcp-toggle-enabled")
    } else {
        catalog.lookup("external-mcp-toggle-disabled")
    };
    let remove_label = catalog.lookup("external-mcp-remove-btn");

    ExternalMcpRowView {
        name: entry.name.clone(),
        enabled: entry.enabled,
        transport_badge,
        endpoint_summary,
        masked_secret_entries,
        toggle_label,
        remove_label,
    }
}

/// Sanitizes a server name into a stable lowercase Rune element key segment.
///
/// Preserves `.`, `-`, and `_` so distinct valid server names such as `my.server` and `my-server`
/// never collide on the same Rune element key.
pub fn sanitize_external_mcp_key_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || matches!(lower, '-' | '_' | '.')
        {
            out.push(lower);
        } else {
            out.push('-');
        }
    }
    if out.is_empty() {
        "unnamed".to_string()
    } else {
        out
    }
}

/// Stable Rune element key for a configured External MCP Server row.
pub fn external_mcp_row_key(name: &str) -> String {
    format!("external-mcp-row-{}", sanitize_external_mcp_key_segment(name))
}

/// Stable Rune element key for a configured External MCP Server edit button.
pub fn external_mcp_edit_key(name: &str) -> String {
    format!(
        "external-mcp-edit-{}",
        sanitize_external_mcp_key_segment(name)
    )
}

/// Stable Rune element key for a configured External MCP Server enable/disable toggle button.
pub fn external_mcp_toggle_key(name: &str) -> String {
    format!(
        "external-mcp-toggle-{}",
        sanitize_external_mcp_key_segment(name)
    )
}

/// Stable Rune element key for a configured External MCP Server remove button.
pub fn external_mcp_remove_key(name: &str) -> String {
    format!(
        "external-mcp-remove-{}",
        sanitize_external_mcp_key_segment(name)
    )
}

/// UI state machine for the External MCP Servers settings drawer.
#[derive(Debug, Clone, Default)]
pub struct ExternalMcpDrawerState {
    open: bool,
    servers: Vec<ExternalMcpServerEntry>,
    transport_kind: ExternalMcpTransportKind,
    allow_insecure_loopback: bool,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
}

impl ExternalMcpDrawerState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        self.open = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.error = None;
        self.notice = None;
    }

    pub fn servers(&self) -> &[ExternalMcpServerEntry] {
        &self.servers
    }

    pub fn set_servers(&mut self, servers: Vec<ExternalMcpServerEntry>) {
        self.servers = servers;
        self.busy = false;
    }

    pub fn transport_kind(&self) -> ExternalMcpTransportKind {
        self.transport_kind
    }

    pub fn set_transport_kind(&mut self, kind: ExternalMcpTransportKind) {
        self.transport_kind = kind;
    }

    pub fn allow_insecure_loopback(&self) -> bool {
        self.allow_insecure_loopback
    }

    pub fn set_allow_insecure_loopback(&mut self, allow: bool) {
        self.allow_insecure_loopback = allow;
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    pub fn set_busy(&mut self, busy: bool) {
        self.busy = busy;
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn set_error(&mut self, err: Option<String>) {
        self.error = err;
        if self.error.is_some() {
            self.busy = false;
        }
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn set_notice(&mut self, notice: Option<String>) {
        self.notice = notice;
    }

    /// Returns a bullet-masked display representation for secret-bearing input text, never
    /// exposing raw characters or leaking exact secret lengths beyond a bounded cap.
    pub fn mask_secret_input_display(raw: &str) -> String {
        if raw.is_empty() {
            return String::new();
        }
        let dots = raw.chars().count().clamp(4, 24);
        "•".repeat(dots)
    }
}

/// Wire-level ACP `HttpHeader` array (`[{"name", "value"}]`) matching `zonda-acp::McpTransport::Http`.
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
                    "duplicate HTTP header `{}` in External MCP server config",
                    header.name
                )));
            }
            map.insert(header.name, header.value);
        }
        Ok(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_key_segment_preserves_dot_to_avoid_sibling_key_collisions() {
        assert_ne!(
            external_mcp_row_key("my.server"),
            external_mcp_row_key("my-server")
        );
        assert_ne!(
            external_mcp_toggle_key("my.server"),
            external_mcp_toggle_key("my-server")
        );
        assert_ne!(
            external_mcp_edit_key("my.server"),
            external_mcp_edit_key("my-server")
        );
        assert_ne!(
            external_mcp_remove_key("my.server"),
            external_mcp_remove_key("my-server")
        );
        assert_eq!(external_mcp_row_key("my.server"), "external-mcp-row-my.server");
        assert_eq!(external_mcp_row_key("my-server"), "external-mcp-row-my-server");
    }

    #[test]
    fn acp_http_headers_rejects_case_insensitive_duplicates() {
        let raw = r#"{
            "type": "http",
            "url": "https://mcp.example.com/v1",
            "headers": [
                {"name": "Authorization", "value": "Bearer A"},
                {"name": "authorization", "value": "Bearer B"}
            ]
        }"#;
        let err = serde_json::from_str::<ExternalMcpTransport>(raw)
            .expect_err("case-insensitive duplicate HTTP headers must be rejected");
        assert!(err.to_string().contains("duplicate HTTP header"));
    }
}
