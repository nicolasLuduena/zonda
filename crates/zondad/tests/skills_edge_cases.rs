use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::init_project_in_dir;
use zonda_plugin::{
    PLUGINS_DIR_NAME, SKILL_ID_HOOK_WRITER, SKILL_ID_REPURPOSER, SKILLS_DIR_NAME, SkillSource,
    SkillStateScope,
};
use zondad::{DaemonClient, DaemonConfig, DaemonError, RunningDaemon, start_daemon};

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

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, content).expect("write file");
}

#[tokio::test]
async fn toggle_preserves_explicit_reload_contract_and_handles_project_reenable_of_global_disable() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    let (project_dir, _) = init_project_in_dir(
        &projects_dir.join("override-test"),
        "Override Test",
        "2026-12-15T00:00:00Z",
    )
    .expect("init project");

    let daemon = spawn_test_daemon(runtime_dir, config_dir.clone(), projects_dir).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // Prime cached registry view for project_dir.
    let initial = client
        .list_skills(Some(&project_dir), Some(&config_dir), false, None)
        .await
        .expect("initial list");
    assert_eq!(
        initial
            .skills
            .iter()
            .find(|s| s.skill.id == SKILL_ID_HOOK_WRITER)
            .expect("hw")
            .source,
        SkillSource::Builtin
    );

    // Drop a project-local override `.md` on disk WITHOUT calling Reload.
    write_file(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join(SKILLS_DIR_NAME)
            .join("hook-writer.md"),
        "---\nid: hook-writer\nname: Unreloaded Project Override\n---\n\nPending reload.\n",
    );

    // Toggling `repurposer` globally must NOT accidentally reload the un-reloaded `.md` file.
    let toggled = client
        .set_skill_enabled(
            SKILL_ID_REPURPOSER,
            false,
            SkillStateScope::Global,
            Some(&project_dir),
            Some(&config_dir),
        )
        .await
        .expect("toggle repurposer globally");
    assert!(!toggled.skill.enabled);
    assert_eq!(
        toggled
            .skills
            .iter()
            .find(|s| s.skill.id == SKILL_ID_HOOK_WRITER)
            .expect("hw still builtin before Reload")
            .source,
        SkillSource::Builtin
    );

    // Re-enabling `repurposer` specifically at Project scope overrides global disable for this project.
    let project_override = client
        .set_skill_enabled(
            SKILL_ID_REPURPOSER,
            true,
            SkillStateScope::Project,
            Some(&project_dir),
            Some(&config_dir),
        )
        .await
        .expect("re-enable repurposer in project");
    assert!(project_override.skill.enabled);
    assert!(project_override.skill.disabled_by_global);
    assert_eq!(project_override.skill.disabled_by_project, Some(false));

    // Global-only query still sees `repurposer` disabled, while project query sees it enabled.
    let global_active = client
        .list_skills(None, Some(&config_dir), true, None)
        .await
        .expect("global active");
    assert!(
        !global_active
            .skills
            .iter()
            .any(|s| s.skill.id == SKILL_ID_REPURPOSER)
    );
    let project_active = client
        .list_skills(Some(&project_dir), Some(&config_dir), true, None)
        .await
        .expect("project active");
    assert!(
        project_active
            .skills
            .iter()
            .any(|s| s.skill.id == SKILL_ID_REPURPOSER)
    );

    // Explicit `POST /v1/plugins/reload` reloads the project `.md` override AND preserves both flags.
    let unified_reload = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload plugins");
    let reloaded_hw = unified_reload
        .skills
        .iter()
        .find(|s| s.skill.id == SKILL_ID_HOOK_WRITER)
        .expect("hw after unified reload");
    assert_eq!(reloaded_hw.source, SkillSource::Project);
    assert_eq!(reloaded_hw.skill.name, "Unreloaded Project Override");
    let reloaded_rep = unified_reload
        .skills
        .iter()
        .find(|s| s.skill.id == SKILL_ID_REPURPOSER)
        .expect("rep after unified reload");
    assert!(reloaded_rep.enabled);
    assert!(reloaded_rep.disabled_by_global);
    assert_eq!(reloaded_rep.disabled_by_project, Some(false));

    daemon.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn toggle_returns_404_for_unknown_skill_and_400_for_project_scope_without_project_dir() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");

    let daemon = spawn_test_daemon(runtime_dir, config_dir.clone(), projects_dir).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let not_found = client
        .set_skill_enabled(
            "does-not-exist",
            false,
            SkillStateScope::Global,
            None,
            Some(&config_dir),
        )
        .await;
    assert!(
        matches!(not_found, Err(DaemonError::HttpStatus { status: 404, .. })),
        "expected 404 Not Found for unknown skill, got {not_found:?}"
    );

    let missing_project = client
        .set_skill_enabled(
            SKILL_ID_HOOK_WRITER,
            false,
            SkillStateScope::Project,
            None,
            Some(&config_dir),
        )
        .await;
    assert!(
        matches!(
            missing_project,
            Err(DaemonError::HttpStatus { status: 400, .. })
        ),
        "expected 400 Bad Request for project scope without project_dir, got {missing_project:?}"
    );

    daemon.shutdown().await.expect("shutdown");
}
