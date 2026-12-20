//! Frozen acceptance and adversarial contract tests for GitHub Issue #135
//! (`A1: External MCP Server Registry & ACP session/new Passthrough` — `zonda-acp` layer).
//!
//! Verifies:
//! - User-scoped `ExternalMcpRegistry` CRUD and atomic persistence under `<config_dir>/external-mcp.json`
//!   with `0600` permissions on Unix (`0700` newly created parent dir), never touching Project directories.
//! - Validation and adversarial hardening: reserved `"zonda"` (case-insensitive), shell interpreters
//!   (`sh`, `bash`, `cmd.exe`, `pwsh`, `powershell.exe`, etc.), path traversal, NUL bytes, HTTPS-only
//!   remote URLs, `allow_insecure_loopback` gating for loopback `http://`, CRLF header injection,
//!   bounded `max_bytes` / `max_depth` / `max_servers`, duplicate names, schema version, unknown fields,
//!   and symlink escapes.
//! - In-memory `${env:VAR_NAME}` and `${secret:KEY_NAME}` resolution, typed missing-secret errors
//!   without leaking secret material, and redaction in redacted views and `Debug` output.
//! - `validate_mcp_server_config` accepts valid remote `https://` MCP servers and rejects shell
//!   interpreters in `Stdio` while continuing to reject non-loopback `http://` URLs.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_acp::{
    AcpError, DEFAULT_MAX_EXTERNAL_MCP_SERVERS, EXTERNAL_MCP_FILE_NAME,
    EXTERNAL_MCP_SCHEMA_VERSION, ExternalMcpLimits, ExternalMcpRegistry, ExternalMcpServer,
    McpServerConfig, McpTransport, REDACTED_VALUE, SecretRefKind, validate_mcp_server_config,
};

fn sample_https_server(name: &str) -> ExternalMcpServer {
    let mut headers = BTreeMap::new();
    headers.insert(
        "Authorization".to_string(),
        "Bearer ${env:ZONDA_REMOTE_TOKEN}".to_string(),
    );
    ExternalMcpServer {
        name: name.to_string(),
        enabled: true,
        transport: McpTransport::Http {
            url: "https://mcp.assets.example/v1".to_string(),
            headers,
        },
        allow_insecure_loopback: false,
    }
}

fn sample_stdio_server(name: &str) -> ExternalMcpServer {
    let mut env = BTreeMap::new();
    env.insert("API_KEY".to_string(), "${secret:PROVIDER_KEY}".to_string());
    ExternalMcpServer {
        name: name.to_string(),
        enabled: true,
        transport: McpTransport::Stdio {
            command: "npx".to_string(),
            args: vec!["-y".to_string(), "@example/mcp-server".to_string()],
            env,
        },
        allow_insecure_loopback: false,
    }
}

#[test]
fn external_mcp_registry_crud_persistence_0600_and_isolation_from_project_dir() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("user-config").join("zonda");
    let project_dir = tmp.path().join("my-project");
    fs::create_dir_all(&project_dir).expect("mkdir project");

    // Loading from a non-existent config_dir returns an empty registry cleanly.
    let mut registry = ExternalMcpRegistry::load(&config_dir).expect("load missing config_dir");
    assert_eq!(registry.schema_version, EXTERNAL_MCP_SCHEMA_VERSION);
    assert!(registry.servers.is_empty());

    // Upsert HTTPS and Stdio servers.
    let https_srv = sample_https_server("remote-assets");
    let stdio_srv = sample_stdio_server("local-tools");
    registry
        .upsert(https_srv.clone())
        .expect("upsert https server");
    registry
        .upsert(stdio_srv.clone())
        .expect("upsert stdio server");
    assert_eq!(registry.servers.len(), 2);

    // Save atomically into <config_dir>/external-mcp.json.
    let saved_path = registry.save(&config_dir).expect("save registry");
    assert_eq!(
        saved_path.file_name().and_then(|n| n.to_str()),
        Some(EXTERNAL_MCP_FILE_NAME)
    );
    assert!(saved_path.is_file());

    // Unix permissions: 0700 newly created parent dir and 0600 file.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file_mode = fs::metadata(&saved_path)
            .expect("stat external-mcp.json")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            file_mode, 0o600,
            "external-mcp.json must have 0600 permissions, got {file_mode:04o}"
        );
        let dir_mode = fs::metadata(&config_dir)
            .expect("stat config_dir")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            dir_mode, 0o700,
            "newly created config_dir must have 0700 permissions, got {dir_mode:04o}"
        );
    }

    // Project directory remains completely untouched.
    assert!(
        fs::read_dir(&project_dir)
            .expect("read project dir")
            .next()
            .is_none(),
        "ExternalMcpRegistry must never write files into a Project directory"
    );

    // Reload round-trips identically.
    let mut reloaded = ExternalMcpRegistry::load(&config_dir).expect("reload registry");
    assert_eq!(reloaded, registry);
    assert_eq!(reloaded.get("remote-assets"), Some(&https_srv));
    assert_eq!(reloaded.get("local-tools"), Some(&stdio_srv));

    // Upserting with same name (case-insensitively) updates in place without creating duplicates.
    let mut updated = https_srv.clone();
    updated.name = "REMOTE-ASSETS".to_string();
    updated.enabled = false;
    reloaded
        .upsert(updated.clone())
        .expect("upsert case-insensitive update");
    assert_eq!(reloaded.servers.len(), 2);

    // Toggle enabled/disabled and reject unknown server names.
    let toggled = reloaded
        .set_enabled("REMOTE-ASSETS", true)
        .expect("re-enable server");
    assert!(toggled.enabled);
    assert!(matches!(
        reloaded.set_enabled("does-not-exist", false),
        Err(AcpError::ExternalMcpNotFound { .. })
    ));

    // Remove server and reject removing again.
    let removed = reloaded.remove("local-tools").expect("remove local-tools");
    assert_eq!(removed.name, "local-tools");
    assert_eq!(reloaded.servers.len(), 1);
    assert!(matches!(
        reloaded.remove("local-tools"),
        Err(AcpError::ExternalMcpNotFound { .. })
    ));

    reloaded.save(&config_dir).expect("save after mutations");
    let final_loaded = ExternalMcpRegistry::load(&config_dir).expect("reload after mutations");
    assert_eq!(final_loaded.servers.len(), 1);
    assert!(final_loaded.get("local-tools").is_none());
}

#[test]
fn external_mcp_validation_rejects_reserved_name_shells_traversal_and_unsafe_urls() {
    // 1. Reserved "zonda" (case-insensitive / padded) and malformed names rejected.
    for bad_name in [
        "zonda",
        "ZONDA",
        "Zonda",
        " zonda ",
        "",
        "   ",
        "bad\nname",
        "bad\0name",
        "bad/name",
        "bad\\name",
        "../escape",
    ] {
        let srv = sample_https_server(bad_name);
        assert!(
            matches!(srv.validate(), Err(AcpError::InvalidExternalMcp { .. })),
            "expected InvalidExternalMcp for server name `{bad_name:?}`"
        );
    }

    // 2. Shell interpreters rejected across POSIX and Windows path styles.
    for shell_cmd in [
        "sh",
        "/bin/sh",
        "bash",
        "/usr/bin/bash",
        "dash",
        "zsh",
        "/usr/local/bin/zsh",
        "fish",
        "cmd",
        "cmd.exe",
        "CMD.EXE",
        r"C:\Windows\System32\cmd.exe",
        "powershell",
        "powershell.exe",
        "pwsh",
        "pwsh.exe",
        "/usr/local/bin/pwsh",
    ] {
        let srv = ExternalMcpServer {
            name: "shell-test".to_string(),
            enabled: true,
            transport: McpTransport::Stdio {
                command: shell_cmd.to_string(),
                args: vec!["-c".to_string(), "echo hi".to_string()],
                env: BTreeMap::new(),
            },
            allow_insecure_loopback: false,
        };
        assert!(
            matches!(srv.validate(), Err(AcpError::InvalidExternalMcp { .. })),
            "shell interpreter `{shell_cmd}` must be rejected"
        );
    }

    // 3. Stdio path traversal, empty command, NUL bytes, and malformed env keys rejected.
    for bad_cmd in ["", "   ", "../bin/tool", "dir/../tool", "tool\0arg"] {
        let srv = ExternalMcpServer {
            name: "bad-stdio".to_string(),
            enabled: true,
            transport: McpTransport::Stdio {
                command: bad_cmd.to_string(),
                args: Vec::new(),
                env: BTreeMap::new(),
            },
            allow_insecure_loopback: false,
        };
        assert!(
            matches!(
                srv.validate(),
                Err(AcpError::InvalidExternalMcp { .. } | AcpError::PathTraversal { .. })
            ),
            "bad stdio command `{bad_cmd:?}` must be rejected"
        );
    }

    let nul_arg = ExternalMcpServer {
        name: "nul-arg".to_string(),
        enabled: true,
        transport: McpTransport::Stdio {
            command: "mcp-tool".to_string(),
            args: vec!["ok".to_string(), "bad\0arg".to_string()],
            env: BTreeMap::new(),
        },
        allow_insecure_loopback: false,
    };
    assert!(matches!(
        nul_arg.validate(),
        Err(AcpError::InvalidExternalMcp { .. })
    ));

    let mut bad_env = BTreeMap::new();
    bad_env.insert("BAD=KEY".to_string(), "value".to_string());
    let bad_env_srv = ExternalMcpServer {
        name: "bad-env".to_string(),
        enabled: true,
        transport: McpTransport::Stdio {
            command: "mcp-tool".to_string(),
            args: Vec::new(),
            env: bad_env,
        },
        allow_insecure_loopback: false,
    };
    assert!(matches!(
        bad_env_srv.validate(),
        Err(AcpError::InvalidExternalMcp { .. })
    ));

    // 4. HTTP URL validation & allow_insecure_loopback policy.
    for valid_https in [
        "https://mcp.example.com/v1",
        "https://api.design.example:8443/mcp",
        "https://127.0.0.1:8443/mcp",
    ] {
        let srv = ExternalMcpServer {
            name: "valid-https".to_string(),
            enabled: true,
            transport: McpTransport::Http {
                url: valid_https.to_string(),
                headers: BTreeMap::new(),
            },
            allow_insecure_loopback: false,
        };
        assert!(
            srv.validate().is_ok(),
            "valid HTTPS URL `{valid_https}` should pass validation"
        );
    }

    // Remote non-HTTPS URLs must be rejected BOTH when allow_insecure_loopback is false AND true.
    for remote_http in [
        "http://mcp.example.com/v1",
        "http://192.168.1.25:8080/mcp",
        "http://127.0.0.1.evil.example:8080/mcp",
        "http://0.0.0.0:8080/mcp",
    ] {
        for allow_loopback in [false, true] {
            let srv = ExternalMcpServer {
                name: "remote-http".to_string(),
                enabled: true,
                transport: McpTransport::Http {
                    url: remote_http.to_string(),
                    headers: BTreeMap::new(),
                },
                allow_insecure_loopback: allow_loopback,
            };
            assert!(
                matches!(srv.validate(), Err(AcpError::InvalidExternalMcp { .. })),
                "non-loopback HTTP URL `{remote_http}` must be rejected even with allow_insecure_loopback={allow_loopback}"
            );
        }
    }

    // Loopback HTTP URLs require explicit opt-in (`allow_insecure_loopback == true`).
    for loopback_http in [
        "http://127.0.0.1:9000/mcp",
        "http://localhost:9000/mcp",
        "http://[::1]:9000/mcp",
    ] {
        let denied = ExternalMcpServer {
            name: "loopback-http".to_string(),
            enabled: true,
            transport: McpTransport::Http {
                url: loopback_http.to_string(),
                headers: BTreeMap::new(),
            },
            allow_insecure_loopback: false,
        };
        assert!(
            matches!(denied.validate(), Err(AcpError::InvalidExternalMcp { .. })),
            "loopback HTTP `{loopback_http}` must be rejected when allow_insecure_loopback=false"
        );

        let allowed = ExternalMcpServer {
            allow_insecure_loopback: true,
            ..denied
        };
        assert!(
            allowed.validate().is_ok(),
            "loopback HTTP `{loopback_http}` should succeed when allow_insecure_loopback=true"
        );
    }

    // Userinfo, bad schemes, whitespace, and CRLF header injection rejected.
    for bad_url in [
        "",
        "ftp://mcp.example.com/v1",
        "javascript:alert(1)",
        "https://user:pass@mcp.example.com/v1",
        "https://mcp.example.com/v1\r\nX-Injected: 1",
        "https://mcp.example.com/with space",
    ] {
        let srv = ExternalMcpServer {
            name: "bad-url".to_string(),
            enabled: true,
            transport: McpTransport::Http {
                url: bad_url.to_string(),
                headers: BTreeMap::new(),
            },
            allow_insecure_loopback: true,
        };
        assert!(
            matches!(srv.validate(), Err(AcpError::InvalidExternalMcp { .. })),
            "malformed URL `{bad_url:?}` must be rejected"
        );
    }

    let mut crlf_headers = BTreeMap::new();
    crlf_headers.insert("X-Test".to_string(), "ok\r\nX-Evil: 1".to_string());
    let crlf_srv = ExternalMcpServer {
        name: "crlf-header".to_string(),
        enabled: true,
        transport: McpTransport::Http {
            url: "https://mcp.example.com/v1".to_string(),
            headers: crlf_headers,
        },
        allow_insecure_loopback: false,
    };
    assert!(matches!(
        crlf_srv.validate(),
        Err(AcpError::InvalidExternalMcp { .. })
    ));
}

#[test]
fn external_mcp_registry_enforces_size_depth_count_duplicate_schema_and_symlink_bounds() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. Oversized file (> max_bytes) -> FileTooLarge.
    let big_dir = tmp.path().join("oversized");
    fs::create_dir_all(&big_dir).expect("mkdir big");
    let big_payload = format!(
        "{{\"schema_version\":1,\"servers\":[{{\"name\":\"pad\",\"enabled\":true,\"transport\":{{\"type\":\"https\"}},\"pad\":\"{}\"}}]}}",
        "x".repeat(4096)
    );
    fs::write(big_dir.join(EXTERNAL_MCP_FILE_NAME), big_payload).expect("write big");
    let tight_limits = ExternalMcpLimits {
        max_bytes: 512,
        max_depth: 16,
        max_servers: 8,
    };
    assert!(matches!(
        ExternalMcpRegistry::load_with_limits(&big_dir, tight_limits),
        Err(AcpError::FileTooLarge { .. })
    ));

    // 2. Deeply nested JSON (> max_depth) -> NestingTooDeep.
    let deep_dir = tmp.path().join("deep");
    fs::create_dir_all(&deep_dir).expect("mkdir deep");
    let mut deep_json = String::new();
    for _ in 0..40 {
        deep_json.push('[');
    }
    deep_json.push('0');
    for _ in 0..40 {
        deep_json.push(']');
    }
    fs::write(deep_dir.join(EXTERNAL_MCP_FILE_NAME), deep_json).expect("write deep");
    assert!(matches!(
        ExternalMcpRegistry::load_with_limits(&deep_dir, ExternalMcpLimits::default()),
        Err(AcpError::NestingTooDeep { .. })
    ));

    // 3. Exceeding max_servers -> TooManyExternalMcpServers.
    let mut many_registry = ExternalMcpRegistry::empty();
    for i in 0..DEFAULT_MAX_EXTERNAL_MCP_SERVERS {
        many_registry
            .upsert(sample_https_server(&format!("server-{i}")))
            .expect("upsert within limit");
    }
    assert!(matches!(
        many_registry.upsert(sample_https_server("server-overflow")),
        Err(AcpError::TooManyExternalMcpServers { .. })
    ));
    let many_dir = tmp.path().join("many");
    many_registry.save(&many_dir).expect("save max servers");
    assert!(matches!(
        ExternalMcpRegistry::load_with_limits(
            &many_dir,
            ExternalMcpLimits {
                max_servers: 4,
                ..ExternalMcpLimits::default()
            }
        ),
        Err(AcpError::TooManyExternalMcpServers { .. })
    ));

    // 4. Case-insensitive duplicate server names in hand-edited JSON -> InvalidExternalMcp.
    let dup_dir = tmp.path().join("dup");
    fs::create_dir_all(&dup_dir).expect("mkdir dup");
    let dup_registry = ExternalMcpRegistry {
        schema_version: EXTERNAL_MCP_SCHEMA_VERSION,
        servers: vec![
            sample_https_server("Figma"),
            sample_https_server("figma"),
        ],
    };
    fs::write(
        dup_dir.join(EXTERNAL_MCP_FILE_NAME),
        serde_json::to_string_pretty(&dup_registry).expect("serialize dup"),
    )
    .expect("write dup");
    assert!(matches!(
        ExternalMcpRegistry::load(&dup_dir),
        Err(AcpError::InvalidExternalMcp { .. })
    ));

    // 5. Unsupported schema_version -> UnsupportedSchemaVersion.
    let ver_dir = tmp.path().join("bad-ver");
    fs::create_dir_all(&ver_dir).expect("mkdir ver");
    fs::write(
        ver_dir.join(EXTERNAL_MCP_FILE_NAME),
        r#"{"schema_version": 99, "servers": []}"#,
    )
    .expect("write ver");
    assert!(matches!(
        ExternalMcpRegistry::load(&ver_dir),
        Err(AcpError::UnsupportedSchemaVersion {
            found: 99,
            expected: EXTERNAL_MCP_SCHEMA_VERSION
        })
    ));

    // 6. Unknown fields rejected (deny_unknown_fields).
    let unk_dir = tmp.path().join("unk");
    fs::create_dir_all(&unk_dir).expect("mkdir unk");
    fs::write(
        unk_dir.join(EXTERNAL_MCP_FILE_NAME),
        r#"{"schema_version": 1, "servers": [], "injected": true}"#,
    )
    .expect("write unk");
    assert!(matches!(
        ExternalMcpRegistry::load(&unk_dir),
        Err(AcpError::MalformedJson { .. })
    ));

    // 7. Traversal config_dir rejected.
    assert!(matches!(
        ExternalMcpRegistry::load(Path::new("../escape")),
        Err(AcpError::PathTraversal { .. })
    ));
    assert!(matches!(
        ExternalMcpRegistry::empty().save(Path::new("../escape")),
        Err(AcpError::PathTraversal { .. })
    ));

    // 8. Symlink escape on external-mcp.json rejected on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = tmp.path().join("outside.json");
        fs::write(&outside, r#"{"schema_version":1,"servers":[]}"#).expect("write outside");
        let sym_dir = tmp.path().join("sym-cfg");
        fs::create_dir_all(&sym_dir).expect("mkdir sym-cfg");
        symlink(&outside, sym_dir.join(EXTERNAL_MCP_FILE_NAME)).expect("create symlink");
        assert!(matches!(
            ExternalMcpRegistry::load(&sym_dir),
            Err(AcpError::PathTraversal { .. })
        ));
    }
}

#[test]
fn external_mcp_secret_refs_resolve_in_memory_report_missing_cleanly_and_redact_outputs() {
    // 1. Malformed secret references fail validation.
    for bad_ref in [
        "${env:}",
        "${secret:}",
        "${bad:FOO}",
        "${env:BAD NAME}",
        "${env:UNCLOSED",
        "${env:1STARTS_WITH_DIGIT}",
        "${secret:../escape}",
        "${env:${env:NESTED}}",
    ] {
        let mut headers = BTreeMap::new();
        headers.insert("Authorization".to_string(), bad_ref.to_string());
        let srv = ExternalMcpServer {
            name: "bad-ref".to_string(),
            enabled: true,
            transport: McpTransport::Http {
                url: "https://mcp.example.com/v1".to_string(),
                headers,
            },
            allow_insecure_loopback: false,
        };
        assert!(
            matches!(srv.validate(), Err(AcpError::InvalidExternalMcp { .. })),
            "malformed secret reference `{bad_ref}` must fail validation"
        );
    }

    // 2. Valid `${env:...}` and `${secret:...}` resolve strictly in memory.
    let mut registry = ExternalMcpRegistry::empty();
    let literal_secret = "sk-literal-never-echo-99999";
    let env_secret = "env-resolved-super-secret-11111";
    let store_secret = "store-resolved-super-secret-22222";

    let mut http_headers = BTreeMap::new();
    http_headers.insert(
        "Authorization".to_string(),
        "Bearer ${env:DESIGN_API_TOKEN}".to_string(),
    );
    http_headers.insert("X-Literal-Secret".to_string(), literal_secret.to_string());
    let http_srv = ExternalMcpServer {
        name: "remote-assets".to_string(),
        enabled: true,
        transport: McpTransport::Http {
            url: "https://mcp.assets.example/v1".to_string(),
            headers: http_headers,
        },
        allow_insecure_loopback: false,
    };

    let mut stdio_env = BTreeMap::new();
    stdio_env.insert("PROVIDER_KEY".to_string(), "${secret:MEDIA_KEY}".to_string());
    stdio_env.insert("STATIC_KEY".to_string(), literal_secret.to_string());
    let stdio_srv = ExternalMcpServer {
        name: "local-tools".to_string(),
        enabled: true,
        transport: McpTransport::Stdio {
            command: "npx".to_string(),
            args: vec!["-y".to_string(), "@example/tool".to_string()],
            env: stdio_env,
        },
        allow_insecure_loopback: false,
    };

    // Disabled server with missing secret must be skipped when resolving enabled servers.
    let mut disabled_headers = BTreeMap::new();
    disabled_headers.insert(
        "Authorization".to_string(),
        "Bearer ${env:MISSING_DISABLED_TOKEN}".to_string(),
    );
    let disabled_srv = ExternalMcpServer {
        name: "disabled-broken".to_string(),
        enabled: false,
        transport: McpTransport::Http {
            url: "https://disabled.example/mcp".to_string(),
            headers: disabled_headers,
        },
        allow_insecure_loopback: false,
    };

    registry.upsert(http_srv.clone()).expect("upsert http");
    registry.upsert(stdio_srv.clone()).expect("upsert stdio");
    registry
        .upsert(disabled_srv)
        .expect("upsert disabled broken");

    let resolved = registry
        .resolve_enabled_servers(|kind, key| match (kind, key) {
            (SecretRefKind::Env, "DESIGN_API_TOKEN") => Some(env_secret.to_string()),
            (SecretRefKind::Secret, "MEDIA_KEY") => Some(store_secret.to_string()),
            _ => None,
        })
        .expect("resolve enabled servers");
    assert_eq!(resolved.len(), 2, "disabled server must be excluded");

    match &resolved[0].transport {
        McpTransport::Http { url, headers } => {
            assert_eq!(url, "https://mcp.assets.example/v1");
            assert_eq!(
                headers.get("Authorization").map(String::as_str),
                Some("Bearer env-resolved-super-secret-11111")
            );
            assert_eq!(
                headers.get("X-Literal-Secret").map(String::as_str),
                Some(literal_secret)
            );
        }
        McpTransport::Stdio { .. } => panic!("expected Http transport"),
    }
    match &resolved[1].transport {
        McpTransport::Stdio { command, env, .. } => {
            assert_eq!(command, "npx");
            assert_eq!(
                env.get("PROVIDER_KEY").map(String::as_str),
                Some(store_secret)
            );
        }
        McpTransport::Http { .. } => panic!("expected Stdio transport"),
    }

    // 3. Enabled server with missing secret returns typed MissingExternalMcpSecret without leaking secrets.
    let missing_err = registry
        .resolve_enabled_servers(|kind, key| match (kind, key) {
            (SecretRefKind::Env, "DESIGN_API_TOKEN") => Some(env_secret.to_string()),
            _ => None,
        })
        .expect_err("missing secret in enabled server must fail");
    match &missing_err {
        AcpError::MissingExternalMcpSecret {
            server_name,
            kind,
            key,
        } => {
            assert_eq!(server_name, "local-tools");
            assert_eq!(*kind, SecretRefKind::Secret);
            assert_eq!(key, "MEDIA_KEY");
        }
        other => panic!("expected MissingExternalMcpSecret, got {other:?}"),
    }
    let err_display = format!("{missing_err} {missing_err:?}");
    assert!(!err_display.contains(env_secret));
    assert!(!err_display.contains(literal_secret));

    // 4. Redaction in redacted views and Debug formatting.
    let redacted_list = registry.redacted_servers();
    assert_eq!(redacted_list.len(), 3);
    match &redacted_list[0].transport {
        McpTransport::Http { headers, .. } => {
            assert_eq!(
                headers.get("Authorization").map(String::as_str),
                Some(REDACTED_VALUE)
            );
            assert_eq!(
                headers.get("X-Literal-Secret").map(String::as_str),
                Some(REDACTED_VALUE)
            );
        }
        McpTransport::Stdio { .. } => panic!("expected Http transport"),
    }
    match &redacted_list[1].transport {
        McpTransport::Stdio { env, .. } => {
            assert_eq!(
                env.get("PROVIDER_KEY").map(String::as_str),
                Some(REDACTED_VALUE)
            );
            assert_eq!(
                env.get("STATIC_KEY").map(String::as_str),
                Some(REDACTED_VALUE)
            );
        }
        McpTransport::Http { .. } => panic!("expected Stdio transport"),
    }
    let redacted_json = serde_json::to_string(&redacted_list).expect("serialize redacted list");
    assert!(!redacted_json.contains(literal_secret));
    assert!(!redacted_json.contains(env_secret));
    assert!(!redacted_json.contains(store_secret));

    let debug_server = format!("{http_srv:?}");
    let debug_registry = format!("{registry:?}");
    assert!(
        !debug_server.contains(literal_secret),
        "ExternalMcpServer Debug must never leak literal secret values: {debug_server}"
    );
    assert!(
        !debug_registry.contains(literal_secret),
        "ExternalMcpRegistry Debug must never leak literal secret values: {debug_registry}"
    );
}

#[test]
fn validate_mcp_server_config_allows_https_remote_and_rejects_shell_interpreters() {
    // Valid remote HTTPS MCP server passes validate_mcp_server_config.
    let remote_https = McpServerConfig {
        name: "remote-assets".to_string(),
        transport: McpTransport::Http {
            url: "https://mcp.assets.example/v1".to_string(),
            headers: BTreeMap::new(),
        },
    };
    assert!(
        validate_mcp_server_config(&remote_https).is_ok(),
        "valid remote HTTPS MCP server must pass validate_mcp_server_config"
    );

    // Non-loopback HTTP remains rejected.
    let remote_http = McpServerConfig {
        name: "evil".to_string(),
        transport: McpTransport::Http {
            url: "http://evil.example:8080/v1/mcp".to_string(),
            headers: BTreeMap::new(),
        },
    };
    assert!(matches!(
        validate_mcp_server_config(&remote_http),
        Err(AcpError::InvalidProfile { .. })
    ));

    // Shell interpreters in Stdio transport are rejected by validate_mcp_server_config.
    for shell in ["sh", "/bin/bash", "cmd.exe", "pwsh"] {
        let stdio_shell = McpServerConfig {
            name: "shell-mcp".to_string(),
            transport: McpTransport::Stdio {
                command: shell.to_string(),
                args: Vec::new(),
                env: BTreeMap::new(),
            },
        };
        assert!(
            matches!(
                validate_mcp_server_config(&stdio_shell),
                Err(AcpError::InvalidProfile { .. })
            ),
            "validate_mcp_server_config must reject shell interpreter `{shell}`"
        );
    }

    // Layer-firewall invariant: zonda-acp must not depend on zondad or rune and never touches Project/zondad internals.
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let cargo_toml = fs::read_to_string(manifest_dir.join("Cargo.toml")).expect("read Cargo.toml");
    assert!(!cargo_toml.contains("zondad"));
    assert!(!cargo_toml.contains("rune"));
}
