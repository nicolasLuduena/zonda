use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;
use zonda_plugin::{
    DEFAULT_MAX_SKILL_BYTES, PLUGINS_DIR_NAME, SKILL_ID_HOOK_WRITER, SKILL_ID_REPURPOSER,
    SKILLS_DIR_NAME, SkillSource, SkillStateScope,
};
use zondad::{
    COMMAND_REGISTRY_SCHEMA_VERSION, CommandDescriptor, CommandRegistry, DaemonClient,
    DaemonConfig, start_daemon,
};

const CMD_PLUGINS_RELOAD_ID: &str = "plugins.reload";
const CMD_PLUGINS_RELOAD_TITLE_KEY: &str = "cmd-plugins-reload-title";
const CMD_PLUGINS_CATEGORY_KEY: &str = "cmd-category-plugins";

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

fn write_skill_md(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create skill parent dir");
    }
    fs::write(path, content).expect("write skill file");
}

fn assert_reload_plugins_command_metadata(commands: &[CommandDescriptor]) {
    for desc in commands {
        desc.validate()
            .unwrap_or_else(|e| panic!("command `{}` failed validation: {e}", desc.id));
    }

    let reload = find_cmd(commands, CMD_PLUGINS_RELOAD_ID);
    assert_eq!(reload.title_key, CMD_PLUGINS_RELOAD_TITLE_KEY);
    assert_eq!(reload.category_key, CMD_PLUGINS_CATEGORY_KEY);
    assert!(
        !reload.requires_project,
        "plugins.reload must not require an active project"
    );
    assert!(
        reload.enabled,
        "plugins.reload must always be enabled with or without an active project"
    );

    for required_keyword in ["reload", "plugins", "skills", "recargar", "habilidades"] {
        assert!(
            reload
                .keywords
                .iter()
                .any(|kw| kw.eq_ignore_ascii_case(required_keyword)),
            "plugins.reload keywords must include bilingual search term `{required_keyword}`, got: {:?}",
            reload.keywords
        );
    }
}

#[test]
fn command_registry_registers_plugins_reload_enabled_with_and_without_project() {
    let registry = CommandRegistry::with_builtin_commands();

    let without_project = registry.snapshot(None, false, false, Vec::new());
    assert_eq!(
        without_project.schema_version,
        COMMAND_REGISTRY_SCHEMA_VERSION
    );
    assert_reload_plugins_command_metadata(&without_project.commands);

    let with_project = registry.snapshot(
        Some("/tmp/zonda/skills-studio".to_string()),
        false,
        false,
        Vec::new(),
    );
    assert_eq!(with_project.schema_version, COMMAND_REGISTRY_SCHEMA_VERSION);
    assert_reload_plugins_command_metadata(&with_project.commands);
}

#[tokio::test]
async fn daemon_commands_endpoint_advertises_plugins_reload_and_live_skill_reload_persists_toggles()
{
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await
    .expect("start zondad");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // 1. Without an active project, GET /v1/commands advertises `plugins.reload` enabled.
    let no_proj_reg = client
        .list_commands(None, Some(&config_dir))
        .await
        .expect("GET /v1/commands without active project");
    assert_eq!(no_proj_reg.schema_version, COMMAND_REGISTRY_SCHEMA_VERSION);
    assert!(no_proj_reg.active_project.is_none());
    assert_reload_plugins_command_metadata(&no_proj_reg.commands);

    // 2. With an active project, `plugins.reload` remains enabled and valid.
    let created = client
        .new_project(
            "Skills Registry Studio",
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
    assert_reload_plugins_command_metadata(&with_proj_reg.commands);

    // 3. Seed baseline skills list, disable `hook-writer` globally, then add global & project
    //    skills on disk without restarting zondad.
    let initial_skills = client
        .list_skills(Some(&proj_path), Some(&config_dir), false, None)
        .await
        .expect("list initial skills");
    assert_eq!(initial_skills.skills.len(), 5);

    let toggled = client
        .set_skill_enabled(
            SKILL_ID_HOOK_WRITER,
            false,
            SkillStateScope::Global,
            Some(&proj_path),
            Some(&config_dir),
        )
        .await
        .expect("disable hook-writer globally");
    assert!(!toggled.skill.enabled);
    assert!(toggled.skill.disabled_by_global);

    write_skill_md(
        &config_dir.join(SKILLS_DIR_NAME).join("repurposer.md"),
        "---\nid: repurposer\nname: Global Repurposer\n---\n\nGlobal override workflow.\n",
    );
    write_skill_md(
        &proj_path
            .join(PLUGINS_DIR_NAME)
            .join(SKILLS_DIR_NAME)
            .join("launch-checklist.md"),
        "---\nid: launch-checklist\nname: Launch Checklist\n---\n\nProject launch QA steps.\n",
    );

    // Cached list does not mutate until explicit Reload is invoked.
    let cached = client
        .list_skills(Some(&proj_path), Some(&config_dir), false, None)
        .await
        .expect("list cached skills before reload");
    assert!(
        !cached
            .skills
            .iter()
            .any(|s| s.skill.id == "launch-checklist"),
        "new skill on disk must not appear before explicit Reload"
    );

    // Explicit plugin reload refreshes both plugins and skills live while preserving toggle state.
    let reloaded_plugins = client
        .reload_plugins(Some(&proj_path), Some(&config_dir))
        .await
        .expect("POST /v1/plugins/reload");
    assert!(reloaded_plugins.warnings.is_empty());

    let after_reload = client
        .list_skills(Some(&proj_path), Some(&config_dir), false, None)
        .await
        .expect("list skills after reload");
    assert!(after_reload.warnings.is_empty());
    let launch = after_reload
        .skills
        .iter()
        .find(|s| s.skill.id == "launch-checklist")
        .expect("launch-checklist must appear live after reload");
    assert_eq!(launch.source, SkillSource::Project);
    assert!(launch.enabled);

    let rep = after_reload
        .skills
        .iter()
        .find(|s| s.skill.id == SKILL_ID_REPURPOSER)
        .expect("repurposer after reload");
    assert_eq!(rep.source, SkillSource::Global);
    assert_eq!(rep.skill.name, "Global Repurposer");

    let hw = after_reload
        .skills
        .iter()
        .find(|s| s.skill.id == SKILL_ID_HOOK_WRITER)
        .expect("hook-writer after reload");
    assert!(
        !hw.enabled && hw.disabled_by_global,
        "manual Reload must preserve persisted disabled state"
    );

    // Command registry still advertises valid, enabled `plugins.reload` after reload & toggle.
    let post_reload_reg = client
        .list_commands(Some(&proj_path), Some(&config_dir))
        .await
        .expect("GET /v1/commands after reload");
    assert_reload_plugins_command_metadata(&post_reload_reg.commands);

    daemon.shutdown().await.expect("shutdown zondad");
}

#[tokio::test]
async fn adversarial_commands_and_skills_endpoints_enforce_loopback_security_and_bounds() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("sec-rt");
    let config_dir = tmp.path().join("sec-cfg");
    let projects_dir = tmp.path().join("sec-projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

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
        .new_project("Sec Skills", None, Some(&config_dir), Some(&projects_dir))
        .await
        .expect("create project");
    let proj_path = PathBuf::from(&created.project_dir);

    // Hostile/oversized skill files on disk must not break GET /v1/commands or crash zondad.
    let skills_dir = proj_path.join(PLUGINS_DIR_NAME).join(SKILLS_DIR_NAME);
    write_skill_md(
        &skills_dir.join("oversized.md"),
        &format!("# Oversized\n\n{}", "x".repeat(DEFAULT_MAX_SKILL_BYTES + 2048)),
    );
    write_skill_md(
        &skills_dir.join("traversal-id.md"),
        "---\nid: ../escape\nname: Bad\n---\n\nEscape attempt.\n",
    );

    let reloaded = client
        .reload_skills(Some(&proj_path), Some(&config_dir))
        .await
        .expect("reload_skills must degrade gracefully with structured warnings");
    assert!(
        !reloaded.warnings.is_empty(),
        "hostile skill files must emit structured warnings"
    );

    let reg = client
        .list_commands(Some(&proj_path), Some(&config_dir))
        .await
        .expect("GET /v1/commands must remain healthy after hostile skill reload");
    assert_reload_plugins_command_metadata(&reg.commands);

    let port = daemon.discovery().port;
    let token = daemon.discovery().token.clone();

    // 1. Auth, Origin, and Host enforcement on GET /v1/commands and GET /v1/skills
    for get_path in ["/v1/commands", "/v1/skills"] {
        let (no_auth, _) = send_raw_http(
            port,
            &format!(
                "GET {get_path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(no_auth, 401, "{get_path} must reject missing token");

        let (wrong_auth, _) = send_raw_http(
            port,
            &format!(
                "GET {get_path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer deadbeef\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(wrong_auth, 401, "{get_path} must reject invalid token");

        let (bad_origin, bad_origin_body) = send_raw_http(
            port,
            &format!(
                "GET {get_path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(bad_origin, 403, "{get_path} must reject foreign Origin");
        assert!(
            !bad_origin_body.contains(&token),
            "{get_path} rejection must never echo bearer token"
        );

        let (bad_host, _) = send_raw_http(
            port,
            &format!(
                "GET {get_path} HTTP/1.1\r\nHost: evil.example:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert!(
            matches!(bad_host, 400 | 403),
            "{get_path} must reject spoofed Host, got {bad_host}"
        );
    }

    // 2. Auth, Origin, and Host enforcement on POST /v1/skills/reload, /v1/plugins/reload, /v1/skills/toggle
    let toggle_body = serde_json::json!({
        "skill_id": SKILL_ID_HOOK_WRITER,
        "enabled": false
    })
    .to_string();
    for (endpoint, body) in [
        ("/v1/skills/reload", "{}".to_string()),
        ("/v1/plugins/reload", "{}".to_string()),
        ("/v1/skills/toggle", toggle_body),
    ] {
        let (no_auth, _) = send_raw_http(
            port,
            &format!(
                "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(no_auth, 401, "{endpoint} must reject missing token");

        let (bad_origin, bad_origin_body) = send_raw_http(
            port,
            &format!(
                "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(bad_origin, 403, "{endpoint} must reject foreign Origin");
        assert!(
            !bad_origin_body.contains(&token),
            "{endpoint} rejection must never echo bearer token"
        );

        let (bad_host, _) = send_raw_http(
            port,
            &format!(
                "POST {endpoint} HTTP/1.1\r\nHost: rebind.evil.example:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        assert!(
            matches!(bad_host, 400 | 403),
            "{endpoint} must reject spoofed Host, got {bad_host}"
        );
    }

    // 3. Traversal and unknown fields rejected cleanly with 400
    let (trav_cmd, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/commands?project=%2Ftmp%2F..%2Fetc HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(trav_cmd, 400, "traversal in /v1/commands?project= must return 400");

    let bad_posts = [
        (
            "/v1/skills/reload",
            serde_json::json!({ "project_dir": "../escape" }).to_string(),
        ),
        (
            "/v1/skills/reload",
            serde_json::json!({ "unexpected": true }).to_string(),
        ),
        (
            "/v1/skills/toggle",
            serde_json::json!({ "skill_id": "../escape", "enabled": false }).to_string(),
        ),
        (
            "/v1/skills/toggle",
            serde_json::json!({
                "skill_id": SKILL_ID_HOOK_WRITER,
                "enabled": false,
                "scope": "project"
            })
            .to_string(),
        ),
        (
            "/v1/skills/toggle",
            serde_json::json!({
                "skill_id": SKILL_ID_HOOK_WRITER,
                "enabled": false,
                "unexpected": 1
            })
            .to_string(),
        ),
    ];

    for (endpoint, body) in bad_posts {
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
