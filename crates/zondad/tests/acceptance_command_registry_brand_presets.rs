use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Page, init_project_in_dir, save_project_dir,
};
use zonda_plugin::{
    BRAND_KIT_MANIFEST_FILE_NAME, BUILTIN_BRAND_KIT_COBALT_ID, BUILTIN_BRAND_KIT_STUDIO_ID,
    PLUGINS_DIR_NAME, PRESET_ID_1_1, PRESET_ID_4_5, PRESET_ID_9_16, PRESET_ID_16_9,
};
use zondad::{
    COMMAND_REGISTRY_SCHEMA_VERSION, CommandArgKind, DaemonClient, DaemonConfig, start_daemon,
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

fn seed_project_with_static_comp(dir: &Path, comp_id: &str) -> PathBuf {
    let (canonical_dir, mut project) =
        init_project_in_dir(dir, "Brand Preset Workspace", "2026-12-15T00:00:00Z")
            .expect("init project");
    project.compositions.insert(
        comp_id.to_string(),
        Composition {
            id: comp_id.to_string(),
            name: "Main Canvas".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 800,
                    height: 600,
                    background: ColorRgba::from_u8(16, 20, 28, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    let _ = save_project_dir(&canonical_dir, &project).expect("save seeded project");
    canonical_dir
}

fn write_custom_brand_kit(project_dir: &Path, pack_dir_name: &str, kit_id: &str, kit_name: &str) {
    let manifest_dir = project_dir.join(PLUGINS_DIR_NAME).join(pack_dir_name);
    fs::create_dir_all(&manifest_dir).expect("create custom brand kit dir");
    let manifest = serde_json::json!({
        "schema_version": 1,
        "id": kit_id,
        "name": kit_name,
        "version": "1.0.0",
        "description": "Custom project-local brand kit for U3d command registry verification",
        "palette": {
            "primary": "#FF5A36",
            "secondary": "#1D3557",
            "accent": "#F4A261",
            "background": "#10141C",
            "surface": "#1B2230",
            "text": "#F8FAFC"
        },
        "typography": {
            "heading": "Inter",
            "body": "Source Sans 3"
        }
    });
    fs::write(
        manifest_dir.join(BRAND_KIT_MANIFEST_FILE_NAME),
        serde_json::to_string_pretty(&manifest).expect("serialize brand kit"),
    )
    .expect("write custom brand kit manifest");
}

#[tokio::test]
async fn command_registry_exposes_brand_kits_and_platform_presets_with_dynamic_enabled_state() {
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

    // 1. Without an active project: canonical + per-pack descriptors are registered, validated,
    //    and disabled because both Brand Kits and Platform Presets require an active project.
    let no_proj = client
        .list_commands(None, Some(&config_dir))
        .await
        .expect("GET /v1/commands without active project");
    assert_eq!(no_proj.schema_version, COMMAND_REGISTRY_SCHEMA_VERSION);
    assert!(no_proj.active_project.is_none());

    for desc in &no_proj.commands {
        desc.validate()
            .unwrap_or_else(|e| panic!("command `{}` failed validation: {e}", desc.id));
    }

    let brand_base = no_proj
        .commands
        .iter()
        .find(|c| c.id == "brand_kit.apply")
        .expect("GET /v1/commands must register canonical `brand_kit.apply`");
    assert!(brand_base.requires_project);
    assert!(!brand_base.enabled, "brand_kit.apply disabled without active project");
    assert!(!brand_base.title_key.is_empty());
    assert!(!brand_base.category_key.is_empty());
    assert!(!brand_base.keywords.is_empty());
    assert!(
        brand_base
            .args
            .iter()
            .any(|a| a.name == "brand_kit_id" && a.kind == CommandArgKind::String && a.required),
        "brand_kit.apply must advertise required `brand_kit_id` arg"
    );

    let preset_base = no_proj
        .commands
        .iter()
        .find(|c| c.id == "platform_preset.apply")
        .expect("GET /v1/commands must register canonical `platform_preset.apply`");
    assert!(preset_base.requires_project);
    assert!(
        !preset_base.enabled,
        "platform_preset.apply disabled without active project"
    );
    assert!(!preset_base.title_key.is_empty());
    assert!(!preset_base.category_key.is_empty());
    assert!(!preset_base.keywords.is_empty());
    assert!(
        preset_base
            .args
            .iter()
            .any(|a| a.name == "preset_id" && a.kind == CommandArgKind::String && a.required),
        "platform_preset.apply must advertise required `preset_id` arg"
    );

    // Built-in Brand Kit per-pack descriptors
    for (cmd_id, expected_kit_id, expected_name) in [
        (
            "brand_kit.apply.zonda.brand.studio-ember",
            BUILTIN_BRAND_KIT_STUDIO_ID,
            "Zonda Studio Ember",
        ),
        (
            "brand_kit.apply.zonda.brand.cobalt-signal",
            BUILTIN_BRAND_KIT_COBALT_ID,
            "Cobalt Signal",
        ),
    ] {
        let desc = no_proj
            .commands
            .iter()
            .find(|c| c.id == cmd_id)
            .unwrap_or_else(|| panic!("expected per-pack Brand Kit command `{cmd_id}`"));
        assert!(desc.requires_project);
        assert!(!desc.enabled, "`{cmd_id}` disabled without active project");
        assert!(!desc.title_key.is_empty());
        assert!(!desc.category_key.is_empty());
        assert!(
            desc.args.iter().any(|a| {
                a.name == "brand_kit_id" && a.default_value.as_deref() == Some(expected_kit_id)
            }),
            "`{cmd_id}` must advertise brand_kit_id default_value `{expected_kit_id}`, got {:?}",
            desc.args
        );
        assert!(
            desc.args.iter().any(|a| {
                a.name == "brand_kit_name" && a.default_value.as_deref() == Some(expected_name)
            }),
            "`{cmd_id}` must advertise brand_kit_name default_value `{expected_name}`, got {:?}",
            desc.args
        );
        assert!(
            desc.keywords
                .iter()
                .any(|k| k.to_lowercase().contains(&expected_name.to_lowercase())),
            "`{cmd_id}` keywords must include kit display name `{expected_name}`, got {:?}",
            desc.keywords
        );
    }

    // All four built-in Platform Preset per-pack descriptors (9:16, 4:5, 1:1, 16:9)
    for (cmd_id, expected_preset_id, expected_dims) in [
        ("platform_preset.apply.9-16", PRESET_ID_9_16, "1080x1920"),
        ("platform_preset.apply.4-5", PRESET_ID_4_5, "1080x1350"),
        ("platform_preset.apply.1-1", PRESET_ID_1_1, "1080x1080"),
        ("platform_preset.apply.16-9", PRESET_ID_16_9, "1920x1080"),
    ] {
        let desc = no_proj
            .commands
            .iter()
            .find(|c| c.id == cmd_id)
            .unwrap_or_else(|| panic!("expected per-pack Platform Preset command `{cmd_id}`"));
        assert!(desc.requires_project);
        assert!(!desc.enabled, "`{cmd_id}` disabled without active project");
        assert!(!desc.title_key.is_empty());
        assert!(!desc.category_key.is_empty());
        assert!(
            desc.args.iter().any(|a| {
                a.name == "preset_id" && a.default_value.as_deref() == Some(expected_preset_id)
            }),
            "`{cmd_id}` must advertise preset_id default_value `{expected_preset_id}`, got {:?}",
            desc.args
        );
        assert!(
            desc.args.iter().any(|a| {
                a.name == "dimensions" && a.default_value.as_deref() == Some(expected_dims)
            }),
            "`{cmd_id}` must advertise dimensions default_value `{expected_dims}`, got {:?}",
            desc.args
        );
        assert!(
            desc.keywords.iter().any(|k| k == expected_preset_id),
            "`{cmd_id}` keywords must include aspect ratio `{expected_preset_id}`, got {:?}",
            desc.keywords
        );
    }

    // 2. With an active project that has NO compositions yet:
    //    Brand Kit actions are ENABLED, while Platform Preset actions stay DISABLED.
    let empty_proj = client
        .new_project("No Comps Yet", None, Some(&config_dir), Some(&projects_dir))
        .await
        .expect("create project without compositions");
    let empty_proj_path = PathBuf::from(&empty_proj.project_dir);

    let reg_no_comp = client
        .list_commands(Some(&empty_proj_path), Some(&config_dir))
        .await
        .expect("GET /v1/commands for project without compositions");
    assert!(
        reg_no_comp
            .commands
            .iter()
            .find(|c| c.id == "brand_kit.apply")
            .expect("brand_kit.apply")
            .enabled,
        "brand_kit.apply must be enabled whenever an active project is open"
    );
    assert!(
        reg_no_comp
            .commands
            .iter()
            .find(|c| c.id == "brand_kit.apply.zonda.brand.studio-ember")
            .expect("studio-ember")
            .enabled,
        "concrete Brand Kit commands must be enabled when an active project is open"
    );
    assert!(
        !reg_no_comp
            .commands
            .iter()
            .find(|c| c.id == "platform_preset.apply")
            .expect("platform_preset.apply")
            .enabled,
        "platform_preset.apply must stay disabled when active project has zero compositions"
    );
    for cmd_id in [
        "platform_preset.apply.9-16",
        "platform_preset.apply.4-5",
        "platform_preset.apply.1-1",
        "platform_preset.apply.16-9",
    ] {
        assert!(
            !reg_no_comp
                .commands
                .iter()
                .find(|c| c.id == cmd_id)
                .unwrap_or_else(|| panic!("missing `{cmd_id}`"))
                .enabled,
            "`{cmd_id}` must stay disabled when active project has zero compositions"
        );
    }

    // 3. With an active project that HAS a composition:
    //    Both Brand Kit AND all four Platform Preset actions become ENABLED.
    let comp_proj_path = seed_project_with_static_comp(&projects_dir.join("with-comp"), "comp-1");
    client
        .open_project(&comp_proj_path, Some(&config_dir))
        .await
        .expect("open project with composition");

    let reg_with_comp = client
        .list_commands(Some(&comp_proj_path), Some(&config_dir))
        .await
        .expect("GET /v1/commands for project with composition");
    for cmd_id in [
        "brand_kit.apply",
        "brand_kit.apply.zonda.brand.studio-ember",
        "brand_kit.apply.zonda.brand.cobalt-signal",
        "platform_preset.apply",
        "platform_preset.apply.9-16",
        "platform_preset.apply.4-5",
        "platform_preset.apply.1-1",
        "platform_preset.apply.16-9",
    ] {
        let desc = reg_with_comp
            .commands
            .iter()
            .find(|c| c.id == cmd_id)
            .unwrap_or_else(|| panic!("missing `{cmd_id}`"));
        assert!(
            desc.enabled,
            "`{cmd_id}` must be enabled when active project has a composition"
        );
    }

    // 4. Custom project-local Brand Kit appears in GET /v1/commands after explicit plugin reload.
    write_custom_brand_kit(
        &comp_proj_path,
        "acme-sunset",
        "acme.brand.sunset",
        "Acme Sunset",
    );
    client
        .reload_plugins(Some(&comp_proj_path), Some(&config_dir))
        .await
        .expect("reload plugins for custom project-local brand kit");

    let reg_reloaded = client
        .list_commands(Some(&comp_proj_path), Some(&config_dir))
        .await
        .expect("GET /v1/commands after reload");
    for desc in &reg_reloaded.commands {
        desc.validate()
            .unwrap_or_else(|e| panic!("reloaded command `{}` invalid: {e}", desc.id));
    }
    let custom_cmd = reg_reloaded
        .commands
        .iter()
        .find(|c| c.id == "brand_kit.apply.acme.brand.sunset")
        .expect("custom project-local Brand Kit must appear in /v1/commands after reload");
    assert!(custom_cmd.enabled);
    assert!(custom_cmd.requires_project);
    assert!(custom_cmd.args.iter().any(|a| {
        a.name == "brand_kit_id" && a.default_value.as_deref() == Some("acme.brand.sunset")
    }));
    assert!(custom_cmd.args.iter().any(|a| {
        a.name == "brand_kit_name" && a.default_value.as_deref() == Some("Acme Sunset")
    }));

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn adversarial_command_registry_with_project_local_plugins_enforces_adr0002_and_bounds() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("sec-rt");
    let config_dir = tmp.path().join("sec-cfg");
    let projects_dir = tmp.path().join("sec-projects");
    fs::create_dir_all(&config_dir).expect("mkdir cfg");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let proj_dir = seed_project_with_static_comp(&projects_dir.join("untrusted-plug"), "comp-1");
    // Valid project-local Brand Kit
    write_custom_brand_kit(&proj_dir, "valid-pack", "local.brand.clean", "Local Clean");
    // Untrusted malformed + oversized (> 256 KiB) plugin manifests in project plugins/
    let bad_dir = proj_dir.join(PLUGINS_DIR_NAME).join("bad-pack");
    fs::create_dir_all(&bad_dir).expect("mkdir bad-pack");
    fs::write(
        bad_dir.join(BRAND_KIT_MANIFEST_FILE_NAME),
        "{ not valid json at all",
    )
    .expect("write malformed brand kit");
    let huge_dir = proj_dir.join(PLUGINS_DIR_NAME).join("huge-pack");
    fs::create_dir_all(&huge_dir).expect("mkdir huge-pack");
    fs::write(
        huge_dir.join(BRAND_KIT_MANIFEST_FILE_NAME),
        "x".repeat(300 * 1024),
    )
    .expect("write oversized brand kit");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    // Authenticated /v1/commands degrades gracefully on untrusted manifests and still returns valid packs
    let reg = client
        .list_commands(Some(&proj_dir), Some(&config_dir))
        .await
        .expect("GET /v1/commands must tolerate malformed/oversized manifests cleanly");
    assert!(
        reg.commands
            .iter()
            .any(|c| c.id == "brand_kit.apply.local.brand.clean"),
        "valid project-local Brand Kit must still register alongside rejected malformed packs"
    );
    assert!(
        reg.commands
            .iter()
            .any(|c| c.id == "platform_preset.apply.9-16"),
        "built-in Platform Presets must remain intact"
    );

    let port = daemon.discovery().port;
    let token = daemon.discovery().token.clone();
    let encoded_proj = proj_dir
        .to_string_lossy()
        .replace('/', "%2F")
        .replace(' ', "%20");

    // Missing auth -> 401
    let (missing_auth, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/commands?project={encoded_proj} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(missing_auth, 401);

    // Wrong token -> 401
    let (wrong_auth, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/commands?project={encoded_proj} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer deadbeef\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(wrong_auth, 401);

    // Foreign Origin -> 403 and never echoes bearer token
    let (bad_origin, bad_origin_resp) = send_raw_http(
        port,
        &format!(
            "GET /v1/commands?project={encoded_proj} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(bad_origin, 403);
    assert!(!bad_origin_resp.contains(&token));

    // Spoofed Host -> 400/403
    let (bad_host, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/commands?project={encoded_proj} HTTP/1.1\r\nHost: evil.example:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(
        matches!(bad_host, 400 | 403),
        "spoofed Host must return 400/403, got {bad_host}"
    );

    // Traversal in ?project= -> 400
    let (trav_status, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/commands?project=%2Ftmp%2F..%2Fetc HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(trav_status, 400);

    daemon.shutdown().await.expect("shutdown daemon");
}
