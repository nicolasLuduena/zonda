use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;

use tempfile::TempDir;
use zonda_proto::{Command, Transaction};
use zondad::{
    COMMAND_REGISTRY_SCHEMA_VERSION, CommandArgKind, CommandDescriptor, CommandRegistry,
    DaemonClient, DaemonConfig, start_daemon,
};

fn send_raw_http(port: u16, raw_request: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("set read timeout");
    stream
        .write_all(raw_request.as_bytes())
        .expect("write raw request");
    stream.flush().expect("flush");

    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let status_line = response.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("expected HTTP status line, got raw response:\n{response}"));
    (status_code, response)
}

fn find_cmd<'a>(commands: &'a [CommandDescriptor], id: &str) -> &'a CommandDescriptor {
    commands
        .iter()
        .find(|c| c.id == id)
        .unwrap_or_else(|| panic!("expected built-in command `{id}` in command registry"))
}

fn assert_time_travel_command_metadata(commands: &[CommandDescriptor], expected_enabled: bool) {
    let open = find_cmd(commands, "snapshot.open");
    assert_eq!(open.title_key, "cmd-snapshot-open-title");
    assert_eq!(open.category_key, "cmd-category-history");
    assert_eq!(open.shortcut.as_deref(), Some("Mod+Shift+H"));
    assert!(open.requires_project);
    assert_eq!(
        open.enabled, expected_enabled,
        "snapshot.open enabled must match active project state"
    );
    assert!(
        !open.keywords.is_empty(),
        "snapshot.open must expose searchable keywords"
    );

    let create = find_cmd(commands, "snapshot.create");
    assert_eq!(create.title_key, "cmd-snapshot-create-title");
    assert_eq!(create.category_key, "cmd-category-history");
    assert!(create.requires_project);
    assert_eq!(
        create.enabled, expected_enabled,
        "snapshot.create enabled must match active project state"
    );
    assert!(
        create
            .args
            .iter()
            .any(|a| a.name == "label" && a.kind == CommandArgKind::String && !a.required),
        "snapshot.create must advertise optional `label` string arg, got: {:?}",
        create.args
    );
    assert!(
        !create.keywords.is_empty(),
        "snapshot.create must expose searchable keywords"
    );

    let restore = find_cmd(commands, "snapshot.restore");
    assert_eq!(restore.title_key, "cmd-snapshot-restore-title");
    assert_eq!(restore.category_key, "cmd-category-history");
    assert!(restore.requires_project);
    assert_eq!(
        restore.enabled, expected_enabled,
        "snapshot.restore enabled must match active project state"
    );
    assert!(
        restore
            .args
            .iter()
            .any(|a| a.name == "snapshot_id" && a.kind == CommandArgKind::String && a.required),
        "snapshot.restore must advertise required `snapshot_id` string arg, got: {:?}",
        restore.args
    );
    assert!(
        !restore.keywords.is_empty(),
        "snapshot.restore must expose searchable keywords"
    );
}

#[test]
fn command_registry_registers_time_travel_snapshot_commands_with_dynamic_project_gating() {
    let registry = CommandRegistry::with_builtin_commands();

    let without_project = registry.snapshot(None, false, false, Vec::new());
    assert_eq!(
        without_project.schema_version,
        COMMAND_REGISTRY_SCHEMA_VERSION
    );
    assert_time_travel_command_metadata(&without_project.commands, false);

    let with_project = registry.snapshot(
        Some("/tmp/zonda/studio-project".to_string()),
        false,
        false,
        Vec::new(),
    );
    assert_time_travel_command_metadata(&with_project.commands, true);
}

#[tokio::test]
async fn daemon_commands_endpoint_exposes_time_travel_commands_and_tracks_snapshot_restore_state() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await
    .expect("start zondad");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // 1. No active project -> snapshot.open / snapshot.create / snapshot.restore are present & disabled
    let no_proj_reg = client
        .list_commands(None, Some(&config_dir))
        .await
        .expect("GET /v1/commands without project");
    assert_eq!(no_proj_reg.schema_version, COMMAND_REGISTRY_SCHEMA_VERSION);
    assert!(no_proj_reg.active_project.is_none());
    assert_time_travel_command_metadata(&no_proj_reg.commands, false);

    // 2. Create a Project -> all three Time Travel commands become enabled dynamically
    let created = client
        .new_project(
            "Time Travel Registry Studio",
            None,
            Some(&config_dir),
            Some(&projects_dir),
        )
        .await
        .expect("create project");
    let proj_path = PathBuf::from(&created.project_dir);

    let with_proj_reg = client
        .list_commands(Some(&proj_path), Some(&config_dir))
        .await
        .expect("GET /v1/commands with active project");
    assert_eq!(
        with_proj_reg.active_project.as_deref(),
        Some(created.project_dir.as_str())
    );
    assert_time_travel_command_metadata(&with_proj_reg.commands, true);

    // 3. Create checkpoint, edit, restore, and confirm command registry reflects undo availability
    let checkpoint = client
        .create_time_travel_snapshot(&proj_path, "Baseline Checkpoint")
        .await
        .expect("create named snapshot");
    assert_eq!(checkpoint.snapshot.label, "Baseline Checkpoint");

    let tx = Transaction::new(
        "ext-mutation",
        vec![Command::SetProjectExt {
            namespace: "studio.u5d".to_string(),
            value: Some(serde_json::json!({ "stage": "edited" })),
        }],
    )
    .expect("valid tx");
    client
        .dispatch_tx(&proj_path, tx)
        .await
        .expect("dispatch edit tx");

    let restore_resp = client
        .restore_time_travel_snapshot(&proj_path, &checkpoint.snapshot.snapshot_id)
        .await
        .expect("restore baseline checkpoint");
    assert_eq!(restore_resp.revision, 2);

    let after_restore = client
        .list_commands(Some(&proj_path), Some(&config_dir))
        .await
        .expect("GET /v1/commands after restore");
    assert_time_travel_command_metadata(&after_restore.commands, true);
    assert!(
        find_cmd(&after_restore.commands, "edit.undo").enabled,
        "edit.undo must be enabled after restoring a Time Travel Snapshot"
    );

    daemon.shutdown().await.expect("shutdown zondad");
}

#[tokio::test]
async fn adversarial_time_travel_command_registry_and_snapshot_endpoints_enforce_adr0002_security() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("sec-rt");
    let config_dir = tmp.path().join("sec-cfg");
    let projects_dir = tmp.path().join("sec-projects");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await
    .expect("start zondad");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let created = client
        .new_project("Sec Studio", None, Some(&config_dir), Some(&projects_dir))
        .await
        .expect("create project");
    let port = daemon.discovery().port;
    let token = daemon.discovery().token.clone();

    let list_body = serde_json::json!({ "project_dir": created.project_dir }).to_string();

    // 1. GET /v1/commands with foreign Origin, spoofed Host, missing/wrong token rejected (ADR-0002)
    let (unauth_cmd, _) = send_raw_http(
        port,
        &format!("GET /v1/commands HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(unauth_cmd, 401);

    let (bad_origin_cmd, bad_origin_cmd_body) = send_raw_http(
        port,
        &format!(
            "GET /v1/commands HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(bad_origin_cmd, 403);
    assert!(!bad_origin_cmd_body.contains(&token));

    let (bad_host_cmd, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/commands HTTP/1.1\r\nHost: evil.example:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(matches!(bad_host_cmd, 400 | 403));

    // 2. Snapshot HTTP endpoints enforce token, Origin, Host, traversal, and deny_unknown_fields
    for endpoint in [
        "/v1/projects/snapshots/list",
        "/v1/projects/snapshots/create",
        "/v1/projects/snapshots/restore",
    ] {
        let (no_auth, _) = send_raw_http(
            port,
            &format!(
                "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{list_body}",
                list_body.len()
            ),
        );
        assert_eq!(no_auth, 401, "{endpoint} must reject missing token");

        let (wrong_auth, _) = send_raw_http(
            port,
            &format!(
                "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer deadbeef\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{list_body}",
                list_body.len()
            ),
        );
        assert_eq!(wrong_auth, 401, "{endpoint} must reject invalid token");

        let (foreign_origin, foreign_resp) = send_raw_http(
            port,
            &format!(
                "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{list_body}",
                list_body.len()
            ),
        );
        assert_eq!(foreign_origin, 403, "{endpoint} must reject foreign Origin");
        assert!(!foreign_resp.contains(&token));

        let (spoofed_host, _) = send_raw_http(
            port,
            &format!(
                "POST {endpoint} HTTP/1.1\r\nHost: evil.example:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{list_body}",
                list_body.len()
            ),
        );
        assert!(
            matches!(spoofed_host, 400 | 403),
            "{endpoint} must reject spoofed Host, got {spoofed_host}"
        );
    }

    // 3. Path traversal & malformed payloads rejected cleanly with 400
    let bad_requests = [
        (
            "/v1/projects/snapshots/list",
            serde_json::json!({ "project_dir": "../escape" }).to_string(),
        ),
        (
            "/v1/projects/snapshots/create",
            serde_json::json!({ "project_dir": "../escape", "label": "Valid" }).to_string(),
        ),
        (
            "/v1/projects/snapshots/create",
            serde_json::json!({ "project_dir": created.project_dir, "label": "   " }).to_string(),
        ),
        (
            "/v1/projects/snapshots/restore",
            serde_json::json!({ "project_dir": created.project_dir, "snapshot_id": "../escape" })
                .to_string(),
        ),
        (
            "/v1/projects/snapshots/list",
            serde_json::json!({ "project_dir": created.project_dir, "unexpected": true })
                .to_string(),
        ),
    ];

    for (endpoint, body) in bad_requests {
        let (status, _) = send_raw_http(
            port,
            &format!(
                "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(
            status, 400,
            "malformed/traversal request to {endpoint} with body {body} must return 400"
        );
    }

    daemon.shutdown().await.expect("shutdown zondad");
}
