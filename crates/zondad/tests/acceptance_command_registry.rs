use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use tempfile::TempDir;
use zonda_proto::{Command, Transaction};
use zondad::{
    COMMAND_REGISTRY_SCHEMA_VERSION, CommandArgKind, CommandArgSpec, CommandDescriptor,
    CommandRegistry, DaemonClient, DaemonConfig, start_daemon,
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

#[tokio::test]
async fn command_registry_endpoint_returns_first_use_commands_dynamic_state_and_projects() {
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

    // 1. With no active project and no recent projects:
    let empty_reg = client
        .list_commands(None, Some(&config_dir))
        .await
        .expect("GET /v1/commands without project");
    assert_eq!(empty_reg.schema_version, COMMAND_REGISTRY_SCHEMA_VERSION);
    assert!(empty_reg.active_project.is_none());
    assert!(empty_reg.projects.is_empty());

    let ids: Vec<&str> = empty_reg.commands.iter().map(|c| c.id.as_str()).collect();
    for required_id in ["project.create", "project.switch", "edit.undo", "edit.redo"] {
        assert!(
            ids.contains(&required_id),
            "command registry must include first-use command `{required_id}`, got {ids:?}"
        );
    }
    // No unbuilt stubs from later slices (U2a, U3d, U3e, U4e, U5d)
    for forbidden_stub in [
        "export.mp4",
        "export.campaign",
        "timeline.trim",
        "caption.whisper",
        "brand_kit.apply",
    ] {
        assert!(
            !ids.contains(&forbidden_stub),
            "command registry must not stub unbuilt feature `{forbidden_stub}`"
        );
    }

    // Structured metadata checks: non-empty keyed titles/categories and argument metadata
    let create_cmd = empty_reg
        .commands
        .iter()
        .find(|c| c.id == "project.create")
        .expect("project.create");
    assert!(!create_cmd.title_key.is_empty());
    assert!(!create_cmd.category_key.is_empty());
    assert!(create_cmd.enabled);
    assert!(!create_cmd.requires_project);
    assert!(
        create_cmd
            .args
            .iter()
            .any(|a| a.name == "name" && a.kind == CommandArgKind::String),
        "project.create must advertise `name` string argument metadata"
    );

    let switch_cmd = empty_reg
        .commands
        .iter()
        .find(|c| c.id == "project.switch")
        .expect("project.switch");
    assert!(!switch_cmd.enabled, "project.switch disabled when no projects exist");
    assert!(
        switch_cmd
            .args
            .iter()
            .any(|a| a.name == "path" && a.kind == CommandArgKind::Path && a.required),
        "project.switch must advertise required `path` argument metadata"
    );

    let undo_cmd = empty_reg
        .commands
        .iter()
        .find(|c| c.id == "edit.undo")
        .expect("edit.undo");
    assert!(!undo_cmd.enabled, "edit.undo disabled without active project");
    assert!(undo_cmd.requires_project);

    let redo_cmd = empty_reg
        .commands
        .iter()
        .find(|c| c.id == "edit.redo")
        .expect("edit.redo");
    assert!(!redo_cmd.enabled, "edit.redo disabled without active project");
    assert!(redo_cmd.requires_project);

    // 2. Create two projects and commit a Transaction on the first to verify dynamic Undo/Redo + searchable projects
    let proj_a = client
        .new_project("Launch Cut", None, Some(&config_dir), Some(&projects_dir))
        .await
        .expect("new project A");
    let proj_b = client
        .new_project("Carousel Deck", None, Some(&config_dir), Some(&projects_dir))
        .await
        .expect("new project B");
    let proj_a_path = std::path::PathBuf::from(&proj_a.project_dir);

    let fresh_a = client
        .list_commands(Some(&proj_a_path), Some(&config_dir))
        .await
        .expect("GET /v1/commands for fresh project A");
    assert_eq!(fresh_a.active_project.as_deref(), Some(proj_a.project_dir.as_str()));
    assert_eq!(fresh_a.projects.len(), 2);
    assert!(
        fresh_a
            .projects
            .iter()
            .any(|p| p.path == proj_a.project_dir && p.title == "Launch Cut" && p.is_active),
        "active project A must be marked is_active=true"
    );
    assert!(
        fresh_a
            .projects
            .iter()
            .any(|p| p.path == proj_b.project_dir && p.title == "Carousel Deck" && !p.is_active),
        "inactive project B must be listed with is_active=false"
    );
    assert!(
        fresh_a
            .commands
            .iter()
            .find(|c| c.id == "project.switch")
            .expect("project.switch")
            .enabled,
        "project.switch must be enabled once projects exist"
    );
    assert!(
        !fresh_a
            .commands
            .iter()
            .find(|c| c.id == "edit.undo")
            .expect("edit.undo")
            .enabled,
        "edit.undo must be disabled when project has no undo history"
    );

    // Commit a SetProjectExt transaction so Undo becomes available
    let tx = Transaction::new(
        "ext-update-1",
        vec![Command::SetProjectExt {
            namespace: "studio.u2b".to_string(),
            value: Some(serde_json::json!({ "marker": "edited" })),
        }],
    )
    .expect("construct valid tx");
    client
        .dispatch_tx(&proj_a_path, tx)
        .await
        .expect("dispatch ext tx");

    let after_tx = client
        .list_commands(Some(&proj_a_path), Some(&config_dir))
        .await
        .expect("GET /v1/commands after tx");
    assert!(
        after_tx
            .commands
            .iter()
            .find(|c| c.id == "edit.undo")
            .expect("edit.undo")
            .enabled,
        "edit.undo must become enabled after a committed transaction"
    );
    assert!(
        !after_tx
            .commands
            .iter()
            .find(|c| c.id == "edit.redo")
            .expect("edit.redo")
            .enabled,
        "edit.redo must remain disabled before any undo"
    );

    // Perform Undo so Redo becomes available
    client.undo(&proj_a_path).await.expect("undo rename tx");

    let after_undo = client
        .list_commands(Some(&proj_a_path), Some(&config_dir))
        .await
        .expect("GET /v1/commands after undo");
    assert!(
        !after_undo
            .commands
            .iter()
            .find(|c| c.id == "edit.undo")
            .expect("edit.undo")
            .enabled,
        "edit.undo must be disabled once history is back at initial revision"
    );
    assert!(
        after_undo
            .commands
            .iter()
            .find(|c| c.id == "edit.redo")
            .expect("edit.redo")
            .enabled,
        "edit.redo must become enabled after undo"
    );

    daemon.shutdown().await.expect("shutdown daemon");
}

#[test]
fn command_registry_is_extensible_and_validates_descriptors() {
    let mut registry = CommandRegistry::with_builtin_commands();
    let initial_len = registry.descriptors().len();

    let custom = CommandDescriptor {
        id: "canvas.zoom_fit".to_string(),
        title_key: "cmd-canvas-zoom-fit".to_string(),
        category_key: "cmd-category-view".to_string(),
        keywords: vec!["zoom".to_string(), "fit".to_string()],
        shortcut: Some("Mod+0".to_string()),
        enabled: true,
        requires_project: true,
        args: vec![CommandArgSpec {
            name: "padding_px".to_string(),
            label_key: "cmd-arg-padding".to_string(),
            kind: CommandArgKind::String,
            required: false,
            default_value: Some("24".to_string()),
        }],
    };
    registry
        .register(custom.clone())
        .expect("later slices must be able to register new command descriptors");
    assert_eq!(registry.descriptors().len(), initial_len + 1);

    // Duplicate ID rejected
    assert!(
        registry.register(custom).is_err(),
        "duplicate command ID registration must be rejected"
    );

    // Invalid empty/unsafe IDs or empty title/category keys rejected
    for bad_id in ["", "   ", "bad id", "../escape", "UPPER"] {
        let bad = CommandDescriptor {
            id: bad_id.to_string(),
            title_key: "cmd-valid".to_string(),
            category_key: "cmd-cat".to_string(),
            keywords: vec![],
            shortcut: None,
            enabled: true,
            requires_project: false,
            args: vec![],
        };
        assert!(
            registry.register(bad).is_err(),
            "invalid command id `{bad_id}` must be rejected"
        );
    }

    let empty_title = CommandDescriptor {
        id: "view.grid".to_string(),
        title_key: "  ".to_string(),
        category_key: "cmd-cat".to_string(),
        keywords: vec![],
        shortcut: None,
        enabled: true,
        requires_project: false,
        args: vec![],
    };
    assert!(
        registry.register(empty_title).is_err(),
        "empty title_key must be rejected"
    );
}

#[tokio::test]
async fn adversarial_command_registry_enforces_adr0002_security_and_path_guards() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("sec-rt");
    let config_dir = tmp.path().join("sec-cfg");
    let projects_dir = tmp.path().join("sec-projects");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");

    let port = daemon.discovery().port;
    let token = daemon.discovery().token.clone();

    // Baseline valid authenticated request returns 200
    let (ok_status, ok_resp) = send_raw_http(
        port,
        &format!(
            "GET /v1/commands HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(ok_status, 200, "authenticated /v1/commands must return 200");
    assert!(!ok_resp.contains(&token), "response must never echo bearer token");

    // Missing auth -> 401
    let (missing_auth, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/commands HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(missing_auth, 401, "missing bearer token on /v1/commands must return 401");

    // Invalid auth -> 401
    let (wrong_auth, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/commands HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer wrongtoken\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(wrong_auth, 401, "wrong bearer token on /v1/commands must return 401");

    // Foreign Origin -> 403 even with valid token
    let (bad_origin, bad_origin_resp) = send_raw_http(
        port,
        &format!(
            "GET /v1/commands HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(bad_origin, 403, "foreign Origin on /v1/commands must return 403");
    assert!(
        !bad_origin_resp.contains(&token),
        "403 response must never echo bearer token"
    );

    // Spoofed Host (DNS rebinding) -> 400/403 even with valid token
    let (bad_host, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/commands HTTP/1.1\r\nHost: evil.example:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(
        matches!(bad_host, 400 | 403),
        "spoofed Host on /v1/commands must return 400/403, got {bad_host}"
    );

    // Path traversal in ?project= or ?config_dir= -> 400
    for query in [
        "project=%2Ftmp%2Fa%2F..%2Fb",
        "config_dir=%2Ftmp%2Fa%2F..%2Fb",
    ] {
        let (trav_status, _) = send_raw_http(
            port,
            &format!(
                "GET /v1/commands?{query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(
            trav_status, 400,
            "traversal query `{query}` on /v1/commands must return 400"
        );
    }

    // Unknown query parameter rejected cleanly (400)
    let (unknown_q, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/commands?unexpected=1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(
        unknown_q, 400,
        "unknown query param on /v1/commands must return 400"
    );

    daemon.shutdown().await.expect("shutdown daemon");
}
