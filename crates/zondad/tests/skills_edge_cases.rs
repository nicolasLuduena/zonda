use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use zonda_doc::init_project_in_dir;
use zonda_plugin::{
    PLUGINS_DIR_NAME, SKILL_ID_HOOK_WRITER, SKILL_ID_REPURPOSER, SKILLS_DIR_NAME,
    SKILLS_EXT_NAMESPACE, SkillSource, SkillStateScope,
};
use zonda_proto::{Command, Transaction};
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

#[tokio::test]
async fn project_skill_overrides_stay_fresh_across_undo_redo_snapshot_restore_and_direct_tx() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("projects");
    let (project_dir, _) = init_project_in_dir(
        &projects_dir.join("undo-skills"),
        "Undo Skills",
        "2026-12-15T00:00:00Z",
    )
    .expect("init project");

    let daemon = spawn_test_daemon(runtime_dir, config_dir.clone(), projects_dir).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    // Capture baseline Time Travel Snapshot while all 4 starter skills are active.
    let baseline_snap = client
        .create_time_travel_snapshot(&project_dir, "all-skills-enabled")
        .await
        .expect("create baseline snapshot");

    // 1. Toggle `hook-writer` off at Project scope -> excluded from active queries.
    let toggled_off = client
        .set_skill_enabled(
            SKILL_ID_HOOK_WRITER,
            false,
            SkillStateScope::Project,
            Some(&project_dir),
            Some(&config_dir),
        )
        .await
        .expect("disable hook-writer in project");
    assert!(!toggled_off.skill.enabled);

    let active_after_toggle = client
        .list_skills(Some(&project_dir), Some(&config_dir), true, None)
        .await
        .expect("list active after toggle");
    assert!(
        !active_after_toggle
            .skills
            .iter()
            .any(|s| s.skill.id == SKILL_ID_HOOK_WRITER)
    );

    // Plant an un-reloaded `.md` override on disk to confirm `.md` rescans remain gated on Reload.
    write_file(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join(SKILLS_DIR_NAME)
            .join("hook-writer.md"),
        "---\nid: hook-writer\nname: Pending Reload Override\n---\n\nShould not load without Reload.\n",
    );

    // 2. Undo the project toggle -> `GET /v1/skills?active_only=true` and `GET /v1/plugins`
    //    immediately reflect `hook-writer` as active again without calling Reload.
    let _ = client.undo(&project_dir).await.expect("undo project toggle");

    let active_after_undo = client
        .list_skills(Some(&project_dir), Some(&config_dir), true, None)
        .await
        .expect("list active after undo");
    let hw_after_undo = active_after_undo
        .skills
        .iter()
        .find(|s| s.skill.id == SKILL_ID_HOOK_WRITER)
        .expect("hook-writer restored as active immediately after undo");
    assert!(hw_after_undo.enabled);
    assert_eq!(hw_after_undo.disabled_by_project, None);
    assert_eq!(
        hw_after_undo.source,
        SkillSource::Builtin,
        "undo refresh must not rescan un-reloaded .md files"
    );

    let plugins_after_undo = client
        .list_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("list plugins after undo");
    assert!(
        plugins_after_undo
            .skills
            .iter()
            .find(|s| s.skill.id == SKILL_ID_HOOK_WRITER)
            .expect("hw in plugins response")
            .enabled
    );

    // 3. Redo re-disables `hook-writer` immediately without Reload.
    let _ = client.redo(&project_dir).await.expect("redo project toggle");
    let active_after_redo = client
        .list_skills(Some(&project_dir), Some(&config_dir), true, None)
        .await
        .expect("list active after redo");
    assert!(
        !active_after_redo
            .skills
            .iter()
            .any(|s| s.skill.id == SKILL_ID_HOOK_WRITER),
        "hook-writer must be disabled again immediately after redo"
    );

    // 4. Direct `SetProjectExt` transaction disabling `repurposer` is reflected immediately.
    let direct_tx = Transaction::new(
        "Disable repurposer directly",
        vec![Command::SetProjectExt {
            namespace: SKILLS_EXT_NAMESPACE.to_string(),
            value: Some(serde_json::json!({
                "disabled": [SKILL_ID_REPURPOSER]
            })),
        }],
    )
    .expect("build direct tx");
    let _ = client
        .dispatch_tx(&project_dir, direct_tx)
        .await
        .expect("dispatch direct tx");

    let active_after_tx = client
        .list_skills(Some(&project_dir), Some(&config_dir), true, None)
        .await
        .expect("list active after direct tx");
    assert!(
        active_after_tx
            .skills
            .iter()
            .any(|s| s.skill.id == SKILL_ID_HOOK_WRITER)
    );
    assert!(
        !active_after_tx
            .skills
            .iter()
            .any(|s| s.skill.id == SKILL_ID_REPURPOSER)
    );

    // 5. Restoring the baseline Time Travel Snapshot immediately restores all 4 active skills.
    let _ = client
        .restore_time_travel_snapshot(&project_dir, &baseline_snap.snapshot.snapshot_id)
        .await
        .expect("restore baseline snapshot");
    let active_after_restore = client
        .list_skills(Some(&project_dir), Some(&config_dir), true, None)
        .await
        .expect("list active after snapshot restore");
    assert_eq!(active_after_restore.skills.len(), 4);
    assert_eq!(
        active_after_restore
            .skills
            .iter()
            .find(|s| s.skill.id == SKILL_ID_HOOK_WRITER)
            .expect("hw")
            .source,
        SkillSource::Builtin
    );

    daemon.shutdown().await.expect("shutdown");
}
