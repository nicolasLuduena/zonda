//! Frozen acceptance and adversarial tests for GitHub Issue #135
//! (`A1: External MCP Server Registry & ACP session/new Passthrough` — `zonda-ui` layer).
//!
//! Verifies:
//! - Fluent `.ftl` i18n coverage (`en`, `es`, generic BCP-47 fallback e.g. `fr`), zero bidi
//!   isolate marks, and zero hardcoded language enums or UI display strings.
//! - Secret-bearing field masking on UI view models, `Debug` output, and secret input display.
//! - Command Palette integration (`PaletteAction::OpenExternalMcpSettings`) in `en` and `es`.
//! - Strict layer-firewall invariant (`zonda-ui` never imports `zonda-acp`, `zondad`, or `zonda-engine`).
//! - `DaemonConnection` CRUD against live `zondad` with client-side traversal rejection.
//! - Headless `zonda-ui` end-to-end (`--tree`, `--script`, `warnings == []`): open External MCP
//!   Servers drawer via Command Palette (`Mod+Shift+P`) and `--open-external-mcp`, verify EN & ES
//!   localized copy, add a server with a secret header, verify secret masking in the element tree,
//!   toggle it disabled, remove it, and verify user-scoped `<config_dir>/external-mcp.json` (`0600`)
//!   without touching `<project_dir>/zonda.json`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, PROJECT_FILE_NAME, Page,
    Project, init_project_in_dir, save_project_dir,
};
use zonda_ui::daemon::{DaemonConnection, DaemonPaths};
use zonda_ui::external_mcp::{
    EXTERNAL_MCP_ADD_BTN_KEY, EXTERNAL_MCP_ARGS_INPUT_KEY, EXTERNAL_MCP_CLOSE_BTN_KEY,
    EXTERNAL_MCP_DRAWER_KEY, EXTERNAL_MCP_ENDPOINT_INPUT_KEY, EXTERNAL_MCP_LIST_KEY,
    EXTERNAL_MCP_NAME_INPUT_KEY, EXTERNAL_MCP_SECRET_KEY_INPUT_KEY, EXTERNAL_MCP_SECRET_MASK,
    EXTERNAL_MCP_SECRET_VALUE_INPUT_KEY, EXTERNAL_MCP_TRANSPORT_HTTP_BTN_KEY,
    EXTERNAL_MCP_TRANSPORT_STDIO_BTN_KEY, ExternalMcpDrawerState, ExternalMcpServerEntry,
    ExternalMcpTransport, PALETTE_CMD_EXTERNAL_MCP_ID, build_external_mcp_row_view,
    external_mcp_remove_key, external_mcp_row_key, external_mcp_toggle_key,
};
use zonda_ui::i18n::I18nCatalog;
use zonda_ui::palette::{PaletteAction, build_palette_items, filter_palette_items};

const EXTERNAL_MCP_FILE_NAME: &str = "external-mcp.json";

struct DaemonShutdownGuard {
    runtime_dir: PathBuf,
}

impl Drop for DaemonShutdownGuard {
    fn drop(&mut self) {
        shutdown_test_daemon(&self.runtime_dir);
    }
}

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
        .to_path_buf()
}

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
            if is_ci_prebuilt || candidate.is_file() {
                return candidate;
            }

            let root = repo_root();
            let mut cmd = Command::new("cargo");
            cmd.args(["build", "-p", "zondad", "--bin", "zondad"])
                .current_dir(&root);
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

fn shutdown_test_daemon(runtime_dir: &Path) {
    let dir = runtime_dir.to_path_buf();
    let run = move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt for cleanup");
        rt.block_on(async {
            if let Ok(conn) = DaemonConnection::connect_existing(&dir).await {
                let _ = conn.shutdown().await;
            }
        });
    };
    if tokio::runtime::Handle::try_current().is_ok() {
        let _ = std::thread::spawn(run).join();
    } else {
        run();
    }
}

fn create_static_studio_project(project_dir: &Path) -> (PathBuf, Project) {
    let (canonical_dir, mut project) =
        init_project_in_dir(project_dir, "External MCP Studio", "2026-12-20T00:00:00Z")
            .expect("init external mcp studio project");

    project.compositions.insert(
        "comp-hero".to_string(),
        Composition {
            id: "comp-hero".to_string(),
            name: "Hero Canvas".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 800,
                    height: 600,
                    background: ColorRgba::from_u8(20, 24, 32, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-hero".to_string(),
        Deliverable {
            id: "deliv-hero".to_string(),
            name: "Hero Graphic".to_string(),
            composition_id: "comp-hero".to_string(),
            format: ExportFormat::Png,
            width: 800,
            height: 600,
            copy_docs: Vec::new(),
        },
    );

    let _ = save_project_dir(&canonical_dir, &project).expect("save project");
    (canonical_dir, project)
}

fn read_tree(path: &Path) -> Value {
    let raw = fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("failed to read tree JSON {}: {err}", path.display()));
    serde_json::from_str(&raw)
        .unwrap_or_else(|err| panic!("failed to parse tree JSON {}: {err}", path.display()))
}

fn find_element<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    tree.get("elements")
        .and_then(Value::as_array)?
        .iter()
        .find(|el| el.get("key").and_then(Value::as_str) == Some(key))
}

fn element_rect(tree: &Value, key: &str) -> [f64; 4] {
    let el = find_element(tree, key)
        .unwrap_or_else(|| panic!("expected element with key `{key}` in tree JSON"));
    let arr = el
        .get("rect")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("element `{key}` missing rect array"));
    assert_eq!(arr.len(), 4);
    [
        arr[0].as_f64().expect("rect x"),
        arr[1].as_f64().expect("rect y"),
        arr[2].as_f64().expect("rect w"),
        arr[3].as_f64().expect("rect h"),
    ]
}

fn element_all_texts(tree: &Value, key: &str) -> Vec<String> {
    let el = find_element(tree, key)
        .unwrap_or_else(|| panic!("expected element with key `{key}` in tree JSON"));
    let mut texts = Vec::new();
    for field in ["text", "label", "help", "value"] {
        if let Some(s) = el.get(field).and_then(Value::as_str)
            && !s.is_empty()
        {
            texts.push(s.to_string());
        }
    }

    let outer = element_rect(tree, key);
    if let Some(elements) = tree.get("elements").and_then(Value::as_array) {
        for child in elements {
            let Some(t) = child.get("text").and_then(Value::as_str) else {
                continue;
            };
            if t.is_empty() {
                continue;
            }
            let Some(arr) = child.get("rect").and_then(Value::as_array) else {
                continue;
            };
            if arr.len() != 4 {
                continue;
            }
            let (Some(x), Some(y), Some(w), Some(h)) = (
                arr[0].as_f64(),
                arr[1].as_f64(),
                arr[2].as_f64(),
                arr[3].as_f64(),
            ) else {
                continue;
            };
            let cx = x + w * 0.5;
            let cy = y + h * 0.5;
            if cx >= outer[0] - 0.5
                && cx <= outer[0] + outer[2] + 0.5
                && cy >= outer[1] - 0.5
                && cy <= outer[1] + outer[3] + 0.5
            {
                texts.push(t.to_string());
            }
        }
    }
    texts
}

fn assert_element_contains_text(tree: &Value, key: &str, expected: &str, context: &str) {
    let texts = element_all_texts(tree, key);
    assert!(
        texts.iter().any(|t| t.contains(expected)),
        "{context}: expected element `{key}` to contain `{expected}`, got texts: {texts:?}"
    );
}

fn collect_tree_strings(node: &Value, out: &mut Vec<String>) {
    match node {
        Value::String(s) => out.push(s.clone()),
        Value::Array(arr) => {
            for item in arr {
                collect_tree_strings(item, out);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_tree_strings(v, out);
            }
        }
        _ => {}
    }
}

#[test]
fn external_mcp_i18n_catalog_covers_en_es_generic_bcp47_and_masks_secrets() {
    let en_catalog = I18nCatalog::bundled().expect("bundled en catalog");
    let mut es_catalog = I18nCatalog::bundled().expect("bundled es catalog");
    es_catalog.set_locale("es").expect("switch to es");

    let required_keys = [
        "cmd-category-settings",
        "cmd-settings-external-mcp-title",
        "external-mcp-drawer-title",
        "external-mcp-empty",
        "external-mcp-add-heading",
        "external-mcp-name-label",
        "external-mcp-transport-http",
        "external-mcp-transport-stdio",
        "external-mcp-url-label",
        "external-mcp-command-label",
        "external-mcp-args-label",
        "external-mcp-secret-key-label",
        "external-mcp-secret-value-label",
        "external-mcp-add-btn",
        "external-mcp-toggle-enabled",
        "external-mcp-toggle-disabled",
        "external-mcp-remove-btn",
        "external-mcp-close-btn",
    ];

    for key in required_keys {
        let en_val = en_catalog.lookup(key);
        let es_val = es_catalog.lookup(key);
        assert!(
            !en_val.trim().is_empty() && en_val != key,
            "missing English Fluent translation for `{key}`"
        );
        assert!(
            !es_val.trim().is_empty() && es_val != key,
            "missing Spanish Fluent translation for `{key}`"
        );
        assert!(
            !en_val.contains('\u{2068}') && !en_val.contains('\u{2069}'),
            "English `{key}` must not contain bidi isolate marks"
        );
        assert!(
            !es_val.contains('\u{2068}') && !es_val.contains('\u{2069}'),
            "Spanish `{key}` must not contain bidi isolate marks"
        );
    }

    for distinct_key in [
        "cmd-category-settings",
        "cmd-settings-external-mcp-title",
        "external-mcp-drawer-title",
        "external-mcp-empty",
        "external-mcp-add-heading",
        "external-mcp-add-btn",
        "external-mcp-toggle-enabled",
        "external-mcp-toggle-disabled",
        "external-mcp-remove-btn",
        "external-mcp-close-btn",
    ] {
        assert_ne!(
            en_catalog.lookup(distinct_key),
            es_catalog.lookup(distinct_key),
            "key `{distinct_key}` must have distinct en and es copy"
        );
    }

    // Generic 3rd BCP-47 locale (fr) without External MCP overrides falls back cleanly to en.
    let mut fr_catalog = I18nCatalog::from_sources([
        ("en", include_str!("../locales/en/shell.ftl")),
        ("es", include_str!("../locales/es/shell.ftl")),
        ("fr", "locale-display-name = Français\n"),
    ])
    .expect("3-locale generic BCP-47 catalog");
    fr_catalog.set_locale("fr").expect("set fr");
    assert_eq!(
        fr_catalog.lookup("external-mcp-drawer-title"),
        en_catalog.lookup("external-mcp-drawer-title")
    );

    // View-model secret masking & Debug redaction checks.
    let raw_secret = "Bearer sk-ui-never-display-secret-33333";
    let mut headers = BTreeMap::new();
    headers.insert("Authorization".to_string(), raw_secret.to_string());
    let entry = ExternalMcpServerEntry {
        name: "remote-assets".to_string(),
        enabled: true,
        transport: ExternalMcpTransport::Http {
            url: "https://mcp.assets.example/v1".to_string(),
            headers,
        },
        allow_insecure_loopback: false,
    };

    let debug_entry = format!("{entry:?}");
    assert!(
        !debug_entry.contains(raw_secret),
        "ExternalMcpServerEntry Debug must redact secret header values: {debug_entry}"
    );

    let en_row = build_external_mcp_row_view(&en_catalog, &entry);
    assert_eq!(en_row.name, "remote-assets");
    assert!(en_row.enabled);
    assert_eq!(
        en_row.masked_secret_entries,
        vec![(
            "Authorization".to_string(),
            EXTERNAL_MCP_SECRET_MASK.to_string()
        )]
    );
    assert_eq!(
        en_row.toggle_label,
        en_catalog.lookup("external-mcp-toggle-enabled")
    );
    let es_row = build_external_mcp_row_view(&es_catalog, &entry);
    assert_eq!(
        es_row.toggle_label,
        es_catalog.lookup("external-mcp-toggle-enabled")
    );
    assert_ne!(en_row.toggle_label, es_row.toggle_label);

    let masked_input = ExternalMcpDrawerState::mask_secret_input_display(raw_secret);
    assert!(!masked_input.is_empty());
    assert!(!masked_input.contains(raw_secret));
    assert!(!masked_input.contains("sk-ui"));
    assert_eq!(ExternalMcpDrawerState::mask_secret_input_display(""), "");

    // Command Palette exposes OpenExternalMcpSettings in EN and ES.
    let en_palette = build_palette_items(&en_catalog, None, &[], None);
    let en_item = en_palette
        .iter()
        .find(|item| item.action == PaletteAction::OpenExternalMcpSettings)
        .expect("palette must include PaletteAction::OpenExternalMcpSettings");
    assert_eq!(en_item.id, PALETTE_CMD_EXTERNAL_MCP_ID);
    assert!(en_item.enabled);
    let en_matches = filter_palette_items(&en_palette, "mcp");
    assert!(
        en_matches
            .iter()
            .any(|m| m.item.action == PaletteAction::OpenExternalMcpSettings),
        "EN query `mcp` must match OpenExternalMcpSettings"
    );

    let es_palette = build_palette_items(&es_catalog, None, &[], None);
    let es_matches = filter_palette_items(&es_palette, "servidores");
    assert!(
        es_matches
            .iter()
            .any(|m| m.item.action == PaletteAction::OpenExternalMcpSettings),
        "ES query `servidores` must match OpenExternalMcpSettings"
    );

    // Layer-firewall invariant: zonda-ui must never depend on or import zonda-acp, zondad, or zonda-engine.
    let ui_root = repo_root().join("crates").join("zonda-ui");
    let cargo_toml =
        fs::read_to_string(ui_root.join("Cargo.toml")).expect("read zonda-ui Cargo.toml");
    for forbidden in ["zonda-acp", "zondad", "zonda-engine"] {
        assert!(
            !cargo_toml.contains(forbidden),
            "layer-firewall violation: zonda-ui/Cargo.toml must not depend on `{forbidden}`"
        );
    }
}

#[tokio::test]
async fn daemon_connection_external_mcp_crud_and_adversarial_validation() {
    let zondad_bin = ensure_zondad_binary();
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("conn-rt");
    let config_dir = tmp.path().join("conn-cfg");
    let projects_dir = tmp.path().join("conn-projects");
    fs::create_dir_all(&runtime_dir).expect("mkdir rt");
    let _guard = DaemonShutdownGuard {
        runtime_dir: runtime_dir.clone(),
    };

    let (project_dir, _) = create_static_studio_project(&projects_dir.join("conn-studio"));
    let zonda_json_before = fs::read(project_dir.join(PROJECT_FILE_NAME)).expect("read zonda.json");

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };
    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect or spawn zondad");

    // 1. Initially empty.
    let list0 = conn
        .list_external_mcp_servers(Some(&config_dir))
        .await
        .expect("list empty");
    assert!(list0.servers.is_empty());

    // 2. Upsert HTTPS server with secret header; response redacts header value.
    let raw_secret = "Bearer sk-ui-conn-secret-12345";
    let mut headers = BTreeMap::new();
    headers.insert("Authorization".to_string(), raw_secret.to_string());
    let entry = ExternalMcpServerEntry {
        name: "figma-mcp".to_string(),
        enabled: true,
        transport: ExternalMcpTransport::Http {
            url: "https://mcp.figma.example/v1".to_string(),
            headers,
        },
        allow_insecure_loopback: false,
    };

    let upserted = conn
        .upsert_external_mcp_server(&entry, Some(&config_dir))
        .await
        .expect("upsert figma-mcp");
    assert_eq!(upserted.server.name, "figma-mcp");
    assert!(upserted.server.enabled);
    let upserted_json = serde_json::to_string(&upserted).expect("serialize upserted");
    assert!(!upserted_json.contains(raw_secret));

    let persisted_file = config_dir.join(EXTERNAL_MCP_FILE_NAME);
    assert!(persisted_file.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&persisted_file)
            .expect("stat external-mcp.json")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    // 3. Toggle disabled & delete.
    let toggled = conn
        .toggle_external_mcp_server("figma-mcp", false, Some(&config_dir))
        .await
        .expect("toggle off");
    assert!(!toggled.server.enabled);

    let deleted = conn
        .delete_external_mcp_server("figma-mcp", Some(&config_dir))
        .await
        .expect("delete figma-mcp");
    assert_eq!(deleted.deleted, "figma-mcp");
    assert!(deleted.servers.is_empty());

    // 4. Adversarial traversal rejected client-side.
    assert!(
        conn.list_external_mcp_servers(Some(Path::new("../escape")))
            .await
            .is_err()
    );
    assert!(
        conn.toggle_external_mcp_server("figma-mcp", true, Some(Path::new("../escape")))
            .await
            .is_err()
    );
    assert!(
        conn.delete_external_mcp_server("figma-mcp", Some(Path::new("../escape")))
            .await
            .is_err()
    );

    // 5. Project zonda.json was never touched.
    assert_eq!(
        fs::read(project_dir.join(PROJECT_FILE_NAME)).expect("re-read zonda.json"),
        zonda_json_before
    );
}

#[test]
fn headless_external_mcp_settings_drawer_add_toggle_remove_and_locale_parity() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_zondad_binary();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    fs::create_dir_all(&runtime_dir).expect("mkdir rt");
    let _daemon_guard = DaemonShutdownGuard {
        runtime_dir: runtime_dir.clone(),
    };

    let (project_dir, _) = create_static_studio_project(&projects_dir.join("mcp-ui-studio"));
    let zonda_json_path = project_dir.join(PROJECT_FILE_NAME);
    let zonda_json_before = fs::read(&zonda_json_path).expect("read initial zonda.json");

    let en_catalog = I18nCatalog::bundled().expect("en catalog");
    let mut es_catalog = I18nCatalog::bundled().expect("es catalog");
    es_catalog.set_locale("es").expect("es locale");

    let secret_value = "Bearer ui-super-secret-token-777";
    let row_key = external_mcp_row_key("remote-assets");
    let toggle_key = external_mcp_toggle_key("remote-assets");
    let remove_key = external_mcp_remove_key("remote-assets");

    // --- Run 1 (EN): Open External MCP drawer via Command Palette, add server with secret header ---
    let add_script_path = tmp.path().join("external_mcp_add_en.json");
    fs::write(
        &add_script_path,
        format!(
            r#"[
                {{"t": 0.05, "type": "key", "name": "p", "cmd": true, "shift": true}},
                {{"t": 0.14, "type": "type", "text": "mcp", "every": 0.01}},
                {{"t": 0.24, "type": "key", "name": "Enter"}},
                {{"t": 0.34, "type": "tap", "key": "{EXTERNAL_MCP_NAME_INPUT_KEY}", "hold": 0.02}},
                {{"t": 0.40, "type": "type", "text": "remote-assets", "every": 0.008}},
                {{"t": 0.58, "type": "tap", "key": "{EXTERNAL_MCP_ENDPOINT_INPUT_KEY}", "hold": 0.02}},
                {{"t": 0.64, "type": "type", "text": "https://mcp.assets.example/v1", "every": 0.008}},
                {{"t": 0.96, "type": "tap", "key": "{EXTERNAL_MCP_SECRET_KEY_INPUT_KEY}", "hold": 0.02}},
                {{"t": 1.02, "type": "type", "text": "Authorization", "every": 0.008}},
                {{"t": 1.20, "type": "tap", "key": "{EXTERNAL_MCP_SECRET_VALUE_INPUT_KEY}", "hold": 0.02}},
                {{"t": 1.26, "type": "type", "text": "{secret_value}", "every": 0.008}},
                {{"t": 1.60, "type": "tap", "key": "{EXTERNAL_MCP_ADD_BTN_KEY}", "hold": 0.02}}
            ]"#
        ),
    )
    .expect("write add script");

    let run1_tree_path = tmp.path().join("external_mcp_run1_en.json");
    let run1_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            add_script_path.to_str().expect("add script"),
            "--tree",
            run1_tree_path.to_str().expect("run1 tree"),
            "--fps",
            "60",
            "--at",
            "1.95",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            project_dir.to_str().expect("project"),
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui external mcp add (en)");
    assert!(
        run1_out.status.success(),
        "zonda-ui Run 1 (EN add) failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run1_out.stdout),
        String::from_utf8_lossy(&run1_out.stderr)
    );

    let run1_tree = read_tree(&run1_tree_path);
    assert_eq!(
        run1_tree["warnings"],
        Value::Array(vec![]),
        "External MCP drawer (EN) must have zero warnings, got: {}",
        run1_tree["warnings"]
    );

    for expected_key in [
        EXTERNAL_MCP_DRAWER_KEY,
        EXTERNAL_MCP_CLOSE_BTN_KEY,
        EXTERNAL_MCP_NAME_INPUT_KEY,
        EXTERNAL_MCP_TRANSPORT_HTTP_BTN_KEY,
        EXTERNAL_MCP_TRANSPORT_STDIO_BTN_KEY,
        EXTERNAL_MCP_ENDPOINT_INPUT_KEY,
        EXTERNAL_MCP_SECRET_KEY_INPUT_KEY,
        EXTERNAL_MCP_SECRET_VALUE_INPUT_KEY,
        EXTERNAL_MCP_ADD_BTN_KEY,
        EXTERNAL_MCP_LIST_KEY,
        row_key.as_str(),
        toggle_key.as_str(),
        remove_key.as_str(),
    ] {
        assert!(
            find_element(&run1_tree, expected_key).is_some(),
            "expected element key `{expected_key}` in Run 1 EN tree"
        );
    }
    // Unused stdio args key constant sanity check (visible when Stdio transport is selected).
    assert!(!EXTERNAL_MCP_ARGS_INPUT_KEY.is_empty());

    assert_element_contains_text(
        &run1_tree,
        EXTERNAL_MCP_DRAWER_KEY,
        &en_catalog.lookup("external-mcp-drawer-title"),
        "EN drawer title",
    );
    assert_element_contains_text(
        &run1_tree,
        &row_key,
        "remote-assets",
        "added server name in row",
    );
    assert_element_contains_text(
        &run1_tree,
        &toggle_key,
        &en_catalog.lookup("external-mcp-toggle-enabled"),
        "EN toggle enabled label",
    );
    assert_element_contains_text(
        &run1_tree,
        &remove_key,
        &en_catalog.lookup("external-mcp-remove-btn"),
        "EN remove button label",
    );

    // Raw secret value must NEVER appear anywhere in the headless element tree!
    let mut run1_strings = Vec::new();
    collect_tree_strings(&run1_tree, &mut run1_strings);
    assert!(
        !run1_strings
            .iter()
            .any(|s| s.contains("ui-super-secret-token-777")),
        "raw secret value must NEVER appear in Run 1 element tree JSON"
    );

    // Persisted strictly under <config_dir>/external-mcp.json with 0600 permissions.
    let persisted_path = config_dir.join(EXTERNAL_MCP_FILE_NAME);
    assert!(
        persisted_path.is_file(),
        "UI add must persist {}",
        persisted_path.display()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&persisted_path)
            .expect("stat persisted external-mcp.json")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
    let persisted_after_add: Value = serde_json::from_str(
        &fs::read_to_string(&persisted_path).expect("read persisted external-mcp.json"),
    )
    .expect("parse persisted external-mcp.json");
    assert_eq!(persisted_after_add["servers"].as_array().map(Vec::len), Some(1));
    assert_eq!(persisted_after_add["servers"][0]["name"], "remote-assets");
    assert_eq!(persisted_after_add["servers"][0]["enabled"], true);
    assert_eq!(
        fs::read(&zonda_json_path).expect("re-read zonda.json"),
        zonda_json_before,
        "adding External MCP server in UI must never touch project zonda.json"
    );
    assert!(!project_dir.join(EXTERNAL_MCP_FILE_NAME).exists());

    // --- Run 2 (ES): Open drawer via --open-external-mcp in Spanish & verify ES copy + masking ---
    let run2_tree_path = tmp.path().join("external_mcp_run2_es.json");
    let run2_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--tree",
            run2_tree_path.to_str().expect("run2 tree"),
            "--fps",
            "60",
            "--at",
            "0.30",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            project_dir.to_str().expect("project"),
            "--locale",
            "es",
            "--open-external-mcp",
        ])
        .output()
        .expect("run zonda-ui external mcp (es)");
    assert!(
        run2_out.status.success(),
        "zonda-ui Run 2 (ES) failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run2_out.stdout),
        String::from_utf8_lossy(&run2_out.stderr)
    );

    let run2_tree = read_tree(&run2_tree_path);
    assert_eq!(
        run2_tree["warnings"],
        Value::Array(vec![]),
        "External MCP drawer (ES) must have zero warnings, got: {}",
        run2_tree["warnings"]
    );
    assert_element_contains_text(
        &run2_tree,
        EXTERNAL_MCP_DRAWER_KEY,
        &es_catalog.lookup("external-mcp-drawer-title"),
        "ES drawer title",
    );
    assert_element_contains_text(
        &run2_tree,
        &toggle_key,
        &es_catalog.lookup("external-mcp-toggle-enabled"),
        "ES toggle enabled label",
    );
    assert_element_contains_text(
        &run2_tree,
        &remove_key,
        &es_catalog.lookup("external-mcp-remove-btn"),
        "ES remove button label",
    );
    let mut run2_strings = Vec::new();
    collect_tree_strings(&run2_tree, &mut run2_strings);
    assert!(
        !run2_strings
            .iter()
            .any(|s| s.contains("ui-super-secret-token-777")),
        "raw secret value must NEVER appear in Run 2 (ES) element tree JSON"
    );

    // --- Run 3 (EN): Toggle server disabled, then remove it, verifying live UI + disk persistence ---
    let toggle_remove_script = tmp.path().join("external_mcp_toggle_remove.json");
    fs::write(
        &toggle_remove_script,
        format!(
            r#"[
                {{"t": 0.12, "type": "tap", "key": "{toggle_key}", "hold": 0.02}},
                {{"t": 0.44, "type": "tap", "key": "{remove_key}", "hold": 0.02}}
            ]"#
        ),
    )
    .expect("write toggle/remove script");

    let run3_tree_base = tmp.path().join("external_mcp_run3.json");
    let run3_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            toggle_remove_script.to_str().expect("toggle/remove script"),
            "--tree",
            run3_tree_base.to_str().expect("run3 tree"),
            "--tree-at",
            "0.34",
            "--fps",
            "60",
            "--at",
            "0.72",
            "--scale",
            "2",
            "--",
            "--runtime-dir",
            runtime_dir.to_str().expect("rt"),
            "--config-dir",
            config_dir.to_str().expect("cfg"),
            "--projects-dir",
            projects_dir.to_str().expect("proj"),
            "--project",
            project_dir.to_str().expect("project"),
            "--locale",
            "en",
            "--open-external-mcp",
        ])
        .output()
        .expect("run zonda-ui external mcp toggle & remove");
    assert!(
        run3_out.status.success(),
        "zonda-ui Run 3 (toggle & remove) failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&run3_out.stdout),
        String::from_utf8_lossy(&run3_out.stderr)
    );

    let after_toggle_tree = read_tree(&tmp.path().join("external_mcp_run3.0.json"));
    let after_remove_tree = read_tree(&run3_tree_base);
    assert_eq!(after_toggle_tree["warnings"], Value::Array(vec![]));
    assert_eq!(after_remove_tree["warnings"], Value::Array(vec![]));

    assert_element_contains_text(
        &after_toggle_tree,
        &toggle_key,
        &en_catalog.lookup("external-mcp-toggle-disabled"),
        "after tapping toggle button, row must show disabled label",
    );
    assert!(
        find_element(&after_remove_tree, &row_key).is_none(),
        "after tapping remove button, `{row_key}` must no longer appear in the drawer"
    );

    let persisted_final: Value = serde_json::from_str(
        &fs::read_to_string(&persisted_path).expect("read final external-mcp.json"),
    )
    .expect("parse final external-mcp.json");
    assert_eq!(
        persisted_final["servers"].as_array().map(Vec::len),
        Some(0),
        "removing server in UI must persist empty servers list in external-mcp.json"
    );
    assert_eq!(
        fs::read(&zonda_json_path).expect("re-read zonda.json final"),
        zonda_json_before,
        "project zonda.json must remain byte-for-byte untouched after all External MCP UI operations"
    );
}
