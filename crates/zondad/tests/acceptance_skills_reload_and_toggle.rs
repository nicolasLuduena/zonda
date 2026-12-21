use std::fs;
use std::path::{Path, PathBuf};

use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST, ORIGIN};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use tempfile::TempDir;
use tokio::net::TcpStream;
use zonda_doc::init_project_in_dir;
use zonda_plugin::{
    BUILTIN_STARTER_SKILL_IDS, DEFAULT_MAX_SKILL_BYTES, PLUGINS_DIR_NAME, PluginWarningCode,
    SKILL_ID_AD_VARIANT_MATRIX, SKILL_ID_DESIGN_CHEAT_SHEET, SKILL_ID_HOOK_WRITER,
    SKILL_ID_REPURPOSER, SKILL_ID_VISUAL_BRAND_QA, SKILLS_DIR_NAME, SkillSource, SkillStateScope,
    read_project_skills_ext,
};
use zondad::{DaemonClient, DaemonConfig, RunningDaemon, start_daemon};

async fn spawn_test_daemon(
    runtime_dir: PathBuf,
    config_dir: PathBuf,
    projects_dir: PathBuf,
) -> RunningDaemon {
    fs::create_dir_all(&config_dir).expect("create config dir");
    fs::create_dir_all(&projects_dir).expect("create projects dir");

    start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad")
}

fn write_skill_md(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create skill parent dir");
    }
    fs::write(path, content).expect("write skill file");
}

async fn send_raw_http(
    port: u16,
    method: Method,
    path: &str,
    host: &str,
    auth: Option<&str>,
    origin: Option<&str>,
    body: &str,
) -> (StatusCode, String) {
    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect loopback");
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .expect("http handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(HOST, host)
        .header(CONTENT_TYPE, "application/json");
    if let Some(token) = auth {
        builder = builder.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(orig) = origin {
        builder = builder.header(ORIGIN, orig);
    }
    let req = builder
        .body(Full::new(Bytes::from(body.to_string())))
        .expect("build request");
    let resp = sender.send_request(req).await.expect("send request");
    let status = resp.status();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn startup_lists_four_starter_skills_and_reload_applies_global_and_project_overrides() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    let (project_dir, _) = init_project_in_dir(
        &projects_dir.join("campaign"),
        "Campaign",
        "2026-12-15T00:00:00Z",
    )
    .expect("init project");

    let daemon = spawn_test_daemon(runtime_dir, config_dir.clone(), projects_dir).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // 1. All four built-in starter skills load at startup with provenance `builtin` and enabled = true.
    let initial = client
        .list_skills(Some(&project_dir), Some(&config_dir), false, None)
        .await
        .expect("list skills at startup");
    assert!(initial.warnings.is_empty());
    assert_eq!(initial.skills.len(), 5);
    for id in BUILTIN_STARTER_SKILL_IDS {
        let item = initial
            .skills
            .iter()
            .find(|s| s.skill.id == id)
            .unwrap_or_else(|| panic!("missing starter skill `{id}`"));
        assert_eq!(item.source, SkillSource::Builtin);
        assert!(item.enabled);
    }

    // Also listed via GET /v1/plugins for unified plugin/skill clients.
    let plugins_resp = client
        .list_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("list plugins");
    assert_eq!(plugins_resp.skills.len(), 5);

    // Localized query for `es` returns bundled Spanish starter skill content.
    let es_list = client
        .list_skills(Some(&project_dir), Some(&config_dir), false, Some("es"))
        .await
        .expect("list es skills");
    let en_hw = initial
        .skills
        .iter()
        .find(|s| s.skill.id == SKILL_ID_HOOK_WRITER)
        .expect("en hook-writer");
    let es_hw = es_list
        .skills
        .iter()
        .find(|s| s.skill.id == SKILL_ID_HOOK_WRITER)
        .expect("es hook-writer");
    assert_eq!(es_hw.skill.locale.as_deref(), Some("es"));
    assert_ne!(en_hw.skill.body, es_hw.skill.body);

    // 2. Write global override on disk -> cached list stays builtin until explicit Reload.
    write_skill_md(
        &config_dir.join(SKILLS_DIR_NAME).join("hook-writer.md"),
        "---\nid: hook-writer\nname: Global Hook Override\n---\n\nUse global hook formula.\n",
    );
    let before_reload = client
        .list_skills(Some(&project_dir), Some(&config_dir), false, None)
        .await
        .expect("list before reload");
    assert_eq!(
        before_reload
            .skills
            .iter()
            .find(|s| s.skill.id == SKILL_ID_HOOK_WRITER)
            .expect("hw")
            .source,
        SkillSource::Builtin,
        "cached registry must not auto-watch disk before explicit Reload"
    );

    let after_global_reload = client
        .reload_skills(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload after global override");
    let global_hw = after_global_reload
        .skills
        .iter()
        .find(|s| s.skill.id == SKILL_ID_HOOK_WRITER)
        .expect("hw after global reload");
    assert_eq!(global_hw.source, SkillSource::Global);
    assert_eq!(global_hw.skill.name, "Global Hook Override");
    assert!(global_hw.skill.body.contains("global hook formula"));

    // 3. Write project-local override on disk -> explicit Reload upgrades provenance to `project`.
    write_skill_md(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join(SKILLS_DIR_NAME)
            .join("hook-writer.md"),
        "---\nid: hook-writer\nname: Project Hook Override\n---\n\nUse project Q4 launch hook formula.\n",
    );
    let after_project_reload = client
        .reload_skills(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload after project override");
    let proj_hw = after_project_reload
        .skills
        .iter()
        .find(|s| s.skill.id == SKILL_ID_HOOK_WRITER)
        .expect("hw after project reload");
    assert_eq!(proj_hw.source, SkillSource::Project);
    assert_eq!(proj_hw.skill.name, "Project Hook Override");
    assert!(proj_hw.skill.body.contains("project Q4 launch hook formula"));

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn toggling_skill_disabled_persists_across_reload_and_daemon_restarts_and_reenable_restores() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    let (project_dir, _) = init_project_in_dir(
        &projects_dir.join("brand-launch"),
        "Brand Launch",
        "2026-12-15T00:00:00Z",
    )
    .expect("init project");

    // --- Daemon instance #1 ---
    let daemon1 =
        spawn_test_daemon(runtime_dir.clone(), config_dir.clone(), projects_dir.clone()).await;
    let client1 = DaemonClient::from_discovery(daemon1.discovery().clone());

    // Disable `hook-writer` globally and `visual-brand-qa` per-project.
    let global_off = client1
        .set_skill_enabled(
            SKILL_ID_HOOK_WRITER,
            false,
            SkillStateScope::Global,
            Some(&project_dir),
            Some(&config_dir),
        )
        .await
        .expect("disable hook-writer globally");
    assert!(!global_off.skill.enabled);
    assert!(global_off.skill.disabled_by_global);

    let proj_off = client1
        .set_skill_enabled(
            SKILL_ID_VISUAL_BRAND_QA,
            false,
            SkillStateScope::Project,
            Some(&project_dir),
            Some(&config_dir),
        )
        .await
        .expect("disable visual-brand-qa in project");
    assert!(!proj_off.skill.enabled);
    assert_eq!(proj_off.skill.disabled_by_project, Some(true));

    // Verify zonda.json persisted `ext["zonda.skills"].disabled`.
    let snap = client1.snapshot(&project_dir).await.expect("snapshot");
    let proj_ext = read_project_skills_ext(&snap.project)
        .expect("read ext")
        .expect("ext present");
    assert!(proj_ext.disabled.contains(SKILL_ID_VISUAL_BRAND_QA));

    // Active-skill query excludes both disabled skills; full list still shows all 4 with status.
    let active1 = client1
        .list_skills(Some(&project_dir), Some(&config_dir), true, None)
        .await
        .expect("active skills query");
    let active_ids_1: Vec<&str> = active1
        .skills
        .iter()
        .map(|s| s.skill.id.as_str())
        .collect();
    assert_eq!(
        active_ids_1,
        vec![
            SKILL_ID_AD_VARIANT_MATRIX,
            SKILL_ID_DESIGN_CHEAT_SHEET,
            SKILL_ID_REPURPOSER
        ]
    );

    // Manual Reload preserves persisted disable flags.
    let reloaded1 = client1
        .reload_skills(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload skills");
    assert!(
        !reloaded1
            .skills
            .iter()
            .find(|s| s.skill.id == SKILL_ID_HOOK_WRITER)
            .expect("hw")
            .enabled
    );
    assert!(
        !reloaded1
            .skills
            .iter()
            .find(|s| s.skill.id == SKILL_ID_VISUAL_BRAND_QA)
            .expect("qa")
            .enabled
    );

    daemon1.shutdown().await.expect("shutdown daemon #1");

    // --- Daemon instance #2 (full restart) ---
    let daemon2 =
        spawn_test_daemon(runtime_dir.clone(), config_dir.clone(), projects_dir.clone()).await;
    let client2 = DaemonClient::from_discovery(daemon2.discovery().clone());

    let active_after_restart = client2
        .list_skills(Some(&project_dir), Some(&config_dir), true, None)
        .await
        .expect("active skills after restart");
    let active_ids_after_restart: Vec<&str> = active_after_restart
        .skills
        .iter()
        .map(|s| s.skill.id.as_str())
        .collect();
    assert_eq!(
        active_ids_after_restart,
        vec![
            SKILL_ID_AD_VARIANT_MATRIX,
            SKILL_ID_DESIGN_CHEAT_SHEET,
            SKILL_ID_REPURPOSER
        ],
        "disabled skills must remain excluded across daemon restart"
    );

    // Re-enabling both restores all 4 active skills and persists across reload.
    let _ = client2
        .set_skill_enabled(
            SKILL_ID_HOOK_WRITER,
            true,
            SkillStateScope::Global,
            Some(&project_dir),
            Some(&config_dir),
        )
        .await
        .expect("re-enable hook-writer");
    let _ = client2
        .set_skill_enabled(
            SKILL_ID_VISUAL_BRAND_QA,
            true,
            SkillStateScope::Project,
            Some(&project_dir),
            Some(&config_dir),
        )
        .await
        .expect("re-enable visual-brand-qa");

    let active_restored = client2
        .list_skills(Some(&project_dir), Some(&config_dir), true, None)
        .await
        .expect("active skills after re-enable");
    assert_eq!(active_restored.skills.len(), 5);

    daemon2.shutdown().await.expect("shutdown daemon #2");
}

#[tokio::test]
async fn adversarial_oversized_and_traversing_skills_emit_warnings_and_security_enforced() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    let (project_dir, _) = init_project_in_dir(
        &projects_dir.join("hostile-skills"),
        "Hostile Skills",
        "2026-12-15T00:00:00Z",
    )
    .expect("init project");

    let skills_dir = project_dir.join(PLUGINS_DIR_NAME).join(SKILLS_DIR_NAME);
    fs::create_dir_all(&skills_dir).expect("create skills dir");

    write_skill_md(
        &skills_dir.join("huge.md"),
        &format!("# Huge\n\n{}", "x".repeat(DEFAULT_MAX_SKILL_BYTES + 1024)),
    );
    write_skill_md(
        &skills_dir.join("bad-id.md"),
        "---\nid: ../escape\nname: Escape\n---\n\nNope.\n",
    );
    #[cfg(unix)]
    {
        let outside = tmp.path().join("outside-skill.md");
        write_skill_md(&outside, "---\nid: outside\nname: Outside\n---\n\nSecret.\n");
        std::os::unix::fs::symlink(&outside, skills_dir.join("escape-link.md"))
            .expect("create symlink escape");
    }

    let daemon = spawn_test_daemon(runtime_dir, config_dir.clone(), projects_dir).await;
    let info = daemon.discovery().clone();
    let client = DaemonClient::from_discovery(info.clone());

    let reloaded = client
        .reload_skills(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload must succeed with structured warnings");
    let codes: Vec<PluginWarningCode> = reloaded.warnings.iter().map(|w| w.code).collect();
    assert!(codes.contains(&PluginWarningCode::SkillTooLarge));
    assert!(codes.contains(&PluginWarningCode::InvalidSkill));
    #[cfg(unix)]
    assert!(codes.contains(&PluginWarningCode::PathTraversal));
    assert_eq!(
        reloaded.skills.len(),
        5,
        "only the 5 valid builtin starter skills should be present"
    );

    // Daemon stays healthy after hostile reload.
    assert_eq!(client.health().await.expect("health").status, "ok");

    // Security middleware enforces auth, Host, Origin, and traversal rejection on /v1/skills/*.
    let host = format!("127.0.0.1:{}", info.port);
    let (unauth_status, _) = send_raw_http(
        info.port,
        Method::GET,
        "/v1/skills",
        &host,
        None,
        None,
        "",
    )
    .await;
    assert_eq!(unauth_status, StatusCode::UNAUTHORIZED);

    let (origin_status, _) = send_raw_http(
        info.port,
        Method::POST,
        "/v1/skills/toggle",
        &host,
        Some(&info.token),
        Some("https://evil.example"),
        r#"{"skill_id":"hook-writer","enabled":false}"#,
    )
    .await;
    assert_eq!(origin_status, StatusCode::FORBIDDEN);

    let (host_status, _) = send_raw_http(
        info.port,
        Method::POST,
        "/v1/skills/reload",
        &format!("rebind.evil.example:{}", info.port),
        Some(&info.token),
        None,
        "{}",
    )
    .await;
    assert_eq!(host_status, StatusCode::FORBIDDEN);

    let (trav_status, _) = send_raw_http(
        info.port,
        Method::POST,
        "/v1/skills/toggle",
        &host,
        Some(&info.token),
        None,
        r#"{"skill_id":"../escape","enabled":false}"#,
    )
    .await;
    assert_eq!(trav_status, StatusCode::BAD_REQUEST);

    daemon.shutdown().await.expect("shutdown daemon");
}
