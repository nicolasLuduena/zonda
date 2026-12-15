use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use tempfile::TempDir;
use zonda_ui::daemon::{
    CommandDescriptor, CommandRegistryResponse, DaemonConnection, DaemonPaths, SearchableProject,
};
use zonda_ui::i18n::I18nCatalog;
use zonda_ui::palette::{
    PaletteAction, PaletteState, build_palette_items, filter_palette_items, fuzzy_match_score,
};

fn ensure_zondad_binary() -> PathBuf {
    if let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && !explicit.is_empty()
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return p;
        }
    }

    static BUILT_ZONDAD: OnceLock<PathBuf> = OnceLock::new();
    BUILT_ZONDAD
        .get_or_init(|| {
            let current = std::env::current_exe().expect("current_exe");
            let target_profile = current
                .parent()
                .and_then(|p| {
                    if p.file_name().and_then(|n| n.to_str()) == Some("deps") {
                        p.parent()
                    } else {
                        Some(p)
                    }
                })
                .expect("target profile dir");
            let candidate = target_profile.join(if cfg!(windows) {
                "zondad.exe"
            } else {
                "zondad"
            });

            let is_ci_prebuilt = std::env::var("ZONDA_UI_HEADLESS_TIER")
                .map(|v| v.eq_ignore_ascii_case("ci"))
                .unwrap_or(false)
                && candidate.is_file();
            if is_ci_prebuilt {
                return candidate;
            }

            let root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .and_then(Path::parent)
                .expect("repo root");
            let mut cmd = std::process::Command::new("cargo");
            cmd.args(["build", "-p", "zondad", "--bin", "zondad"])
                .current_dir(root);
            if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
                cmd.arg("--release");
            }
            let out = cmd.output().expect("build zondad binary");
            assert!(
                out.status.success(),
                "building zondad failed:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(
                candidate.is_file(),
                "expected built zondad binary at {}",
                candidate.display()
            );
            candidate
        })
        .clone()
}

fn sample_daemon_registry() -> CommandRegistryResponse {
    CommandRegistryResponse {
        schema_version: 1,
        active_project: Some("/tmp/projects/alpha".to_string()),
        commands: vec![
            CommandDescriptor {
                id: "project.create".to_string(),
                title_key: "cmd-project-create-title".to_string(),
                category_key: "cmd-category-project".to_string(),
                keywords: vec!["new".to_string(), "create".to_string()],
                shortcut: None,
                enabled: true,
                requires_project: false,
                args: vec![],
            },
            CommandDescriptor {
                id: "project.switch".to_string(),
                title_key: "cmd-project-switch-title".to_string(),
                category_key: "cmd-category-project".to_string(),
                keywords: vec!["switch".to_string(), "open".to_string()],
                shortcut: None,
                enabled: true,
                requires_project: false,
                args: vec![],
            },
            CommandDescriptor {
                id: "edit.undo".to_string(),
                title_key: "cmd-edit-undo-title".to_string(),
                category_key: "cmd-category-edit".to_string(),
                keywords: vec!["undo".to_string(), "revert".to_string()],
                shortcut: Some("Mod+Z".to_string()),
                enabled: true,
                requires_project: true,
                args: vec![],
            },
            CommandDescriptor {
                id: "edit.redo".to_string(),
                title_key: "cmd-edit-redo-title".to_string(),
                category_key: "cmd-category-edit".to_string(),
                keywords: vec!["redo".to_string(), "reapply".to_string()],
                shortcut: Some("Mod+Shift+Z".to_string()),
                enabled: false,
                requires_project: true,
                args: vec![],
            },
        ],
        projects: vec![
            SearchableProject {
                path: "/tmp/projects/alpha".to_string(),
                title: "Alpha Campaign".to_string(),
                last_opened: "2026-12-15T00:00:00Z".to_string(),
                is_active: true,
            },
            SearchableProject {
                path: "/tmp/projects/beta".to_string(),
                title: "Beta Launch".to_string(),
                last_opened: "2026-12-14T00:00:00Z".to_string(),
                is_active: false,
            },
        ],
    }
}

#[test]
fn palette_merges_daemon_and_local_bcp47_actions_with_fluent_i18n() {
    let mut catalog = I18nCatalog::bundled().expect("bundled en/es catalog");
    let reg = sample_daemon_registry();

    // English catalog
    let en_items = build_palette_items(
        &catalog,
        Some(&reg),
        &[],
        Some(Path::new("/tmp/projects/alpha")),
    );
    assert!(en_items.iter().any(|i| i.action == PaletteAction::Undo && i.enabled));
    assert!(en_items.iter().any(|i| i.action == PaletteAction::Redo && !i.enabled));
    assert!(en_items.iter().any(|i| matches!(i.action, PaletteAction::CreateProject { .. })));
    assert!(en_items.iter().any(|i| matches!(
        &i.action,
        PaletteAction::SwitchProject { title, .. } if title == "Beta Launch"
    )));
    assert!(en_items.iter().any(|i| matches!(
        &i.action,
        PaletteAction::SwitchLocale { tag } if tag == "en"
    )));
    assert!(en_items.iter().any(|i| matches!(
        &i.action,
        PaletteAction::SwitchLocale { tag } if tag == "es"
    )));

    // Verify all palette titles/categories resolved through Fluent (no raw unresolved keys)
    for item in &en_items {
        assert!(
            !item.title.starts_with("cmd-"),
            "unresolved Fluent key in en title: {}",
            item.title
        );
        assert!(
            !item.category.starts_with("cmd-"),
            "unresolved Fluent key in en category: {}",
            item.category
        );
    }

    // Spanish catalog must localize Undo/Redo/Create/Locale/Palette chrome
    catalog.set_locale("es").expect("switch to es");
    let es_items = build_palette_items(
        &catalog,
        Some(&reg),
        &[],
        Some(Path::new("/tmp/projects/alpha")),
    );
    let en_undo = en_items
        .iter()
        .find(|i| i.action == PaletteAction::Undo)
        .expect("en undo");
    let es_undo = es_items
        .iter()
        .find(|i| i.action == PaletteAction::Undo)
        .expect("es undo");
    assert_ne!(
        en_undo.title, es_undo.title,
        "Undo title must differ between en and es Fluent catalogs"
    );
    for key in [
        "palette-search-placeholder",
        "palette-no-results",
        "palette-footer-hints",
        "palette-hint-esc",
        "palette-disabled-badge",
    ] {
        let val = catalog.lookup(key);
        assert_ne!(val, key, "Spanish Fluent catalog missing key `{key}`");
    }

    // Generic BCP-47: adding a 3rd locale dynamically creates a 3rd SwitchLocale action
    let third_locale_catalog = I18nCatalog::from_sources([
        ("en", include_str!("../locales/en/shell.ftl")),
        ("es", include_str!("../locales/es/shell.ftl")),
        ("fr", "locale-display-name = Français\n"),
    ])
    .expect("build 3-locale catalog");
    let multi_items = build_palette_items(&third_locale_catalog, Some(&reg), &[], None);
    assert!(
        multi_items
            .iter()
            .any(|i| matches!(&i.action, PaletteAction::SwitchLocale { tag } if tag == "fr")),
        "palette must dynamically expose any loaded BCP-47 locale without hardcoded two-language enums"
    );
}

#[test]
fn palette_fuzzy_filtering_is_deterministic_and_keyboard_navigation_works() {
    let catalog = I18nCatalog::bundled().expect("bundled catalog");
    let mut reg = sample_daemon_registry();
    // Add an extensible future-slice daemon command to verify pass-through without panicking
    reg.commands.push(CommandDescriptor {
        id: "view.zoom_fit".to_string(),
        title_key: "Zoom to Fit".to_string(),
        category_key: "View".to_string(),
        keywords: vec!["zoom".to_string()],
        shortcut: None,
        enabled: true,
        requires_project: false,
        args: vec![],
    });

    let items = build_palette_items(&catalog, Some(&reg), &[], None);

    // Fuzzy subsequence scoring works and ranks exact/prefix higher than loose subsequence
    let exact = fuzzy_match_score("undo", "Undo").expect("exact score");
    let loose = fuzzy_match_score("undo", "Under Construction Doc").expect("loose score");
    assert!(exact > loose, "exact match must outrank loose subsequence");
    assert!(fuzzy_match_score("zzz", "Undo").is_none());

    // Deterministic ordering across repeated runs
    let run1 = filter_palette_items(&items, "un");
    let run2 = filter_palette_items(&items, "un");
    assert_eq!(run1, run2, "fuzzy filtering must be deterministic");
    assert!(
        run1.first()
            .is_some_and(|m| m.item.action == PaletteAction::Undo),
        "query `un` must rank Undo first, got: {run1:?}"
    );

    // Subsequence matching across words ("bela" -> "Beta Launch")
    let beta_matches = filter_palette_items(&items, "bela");
    assert!(
        beta_matches.iter().any(|m| matches!(
            &m.item.action,
            PaletteAction::SwitchProject { title, .. } if title == "Beta Launch"
        )),
        "fuzzy subsequence `bela` must match Beta Launch project"
    );

    // Future-slice daemon command is preserved
    let zoom_matches = filter_palette_items(&items, "zoom");
    assert!(
        zoom_matches.iter().any(|m| matches!(
            &m.item.action,
            PaletteAction::DaemonCommand { id } if id == "view.zoom_fit"
        )),
        "extensible daemon command descriptors must appear in palette search"
    );

    // Keyboard state machine: open, Up/Down wrap, query reset, disabled no-op, Escape close, Enter confirm
    let mut state = PaletteState::new();
    assert!(!state.is_open());

    state.open(items);
    assert!(state.is_open());
    assert_eq!(state.selected_index(), 0);
    let total = state.filtered().len();
    assert!(total >= 5);

    state.move_down();
    assert_eq!(state.selected_index(), 1);
    state.move_up();
    assert_eq!(state.selected_index(), 0);
    state.move_up();
    assert_eq!(state.selected_index(), total - 1, "Up at 0 wraps to last item");
    state.move_down();
    assert_eq!(state.selected_index(), 0, "Down at last wraps to 0");

    // Disabled item (Redo) does not execute or close palette on confirm
    state.set_query("redo");
    assert_eq!(state.selected_index(), 0);
    assert!(
        state
            .selected_item()
            .is_some_and(|i| i.action == PaletteAction::Redo && !i.enabled)
    );
    assert!(
        state.confirm_selected().is_none(),
        "confirming a disabled command must not execute"
    );
    assert!(state.is_open(), "palette stays open when disabled item is rejected");

    // Non-matching query empties results safely without panicking on Up/Down/Confirm
    state.set_query("qwertyuiop_nonexistent");
    assert!(state.filtered().is_empty());
    state.move_down();
    state.move_up();
    assert!(state.confirm_selected().is_none());

    // Escape closes without executing
    state.close();
    assert!(!state.is_open());
    assert!(state.query().is_empty());

    // Reopen, filter to Undo (enabled), confirm executes and closes
    state.open(build_palette_items(&catalog, Some(&reg), &[], None));
    state.set_query("undo");
    let executed = state.confirm_selected();
    assert_eq!(executed, Some(PaletteAction::Undo));
    assert!(!state.is_open(), "confirming enabled command must close palette");
}

#[tokio::test]
async fn daemon_connection_fetches_command_registry_and_executes_undo_redo() {
    let zondad_bin = ensure_zondad_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");

    let paths = DaemonPaths {
        runtime_dir,
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };

    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn");

    let created = conn
        .new_project("Palette Demo", None, Some(&config_dir), Some(&projects_dir))
        .await
        .expect("new_project");
    let proj_dir = PathBuf::from(&created.project_dir);

    let reg = conn
        .list_commands(Some(&proj_dir), Some(&config_dir))
        .await
        .expect("list_commands from live zondad");
    assert_eq!(reg.schema_version, 1);
    assert!(reg.commands.iter().any(|c| c.id == "edit.undo"));
    assert!(reg.commands.iter().any(|c| c.id == "edit.redo"));
    assert!(reg.projects.iter().any(|p| p.title == "Palette Demo" && p.is_active));

    // Adversarial: traversal rejected client-side before sending
    assert!(
        conn.list_commands(Some(Path::new("../escape")), Some(&config_dir))
            .await
            .is_err(),
        "list_commands must reject traversal project path"
    );

    // Undo on empty history returns structured HTTP error (not panic)
    assert!(conn.undo(&proj_dir).await.is_err());

    conn.shutdown().await.expect("shutdown test daemon");
}
