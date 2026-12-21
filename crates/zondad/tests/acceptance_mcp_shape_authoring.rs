use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;
use zonda_acp::{
    MCP_TOOL_DESCRIBE_COMMANDS, MCP_TOOL_DISPATCH_TRANSACTION, MCP_TOOL_REDO,
    MCP_TOOL_RENDER_FRAME, MCP_TOOL_UNDO,
};
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, INTERNALS_DIR_NAME,
    PROJECT_FILE_NAME, Page, eval_deliverable_pages, init_project_in_dir, load_project_dir,
    save_project_dir, sha256_bytes,
};
use zonda_render::{
    OffscreenGpu, RgbaImageBuffer, SceneRenderer, compare_rgba_images, decode_png_bytes,
};
use zondad::{DaemonConfig, start_daemon};

static NEXT_MCP_ID: AtomicU64 = AtomicU64::new(1);

fn send_raw_http(port: u16, raw_request: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("read timeout");
    stream
        .write_all(raw_request.as_bytes())
        .expect("write raw request");
    stream.flush().expect("flush");

    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let (head, body) = response
        .split_once("\r\n\r\n")
        .unwrap_or((response.as_str(), ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("expected HTTP status line, got:\n{response}"));
    (status, head.to_string(), body.to_string())
}

fn post_mcp_json(port: u16, token: &str, payload: &Value) -> (u16, Value) {
    let body = serde_json::to_string(payload).expect("serialize MCP payload");
    let raw = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (status, _head, response_body) = send_raw_http(port, &raw);
    let parsed: Value = serde_json::from_str(&response_body).unwrap_or_else(|err| {
        panic!("expected JSON MCP response (status {status}): {err}\nbody: {response_body}")
    });
    (status, parsed)
}

fn mcp_call(port: u16, token: &str, name: &str, arguments: Value) -> Value {
    let id = NEXT_MCP_ID.fetch_add(1, Ordering::Relaxed);
    let (status, response) = post_mcp_json(
        port,
        token,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }),
    );
    assert_eq!(status, 200, "MCP call `{name}` HTTP status must be 200");
    response
}

fn mcp_ok(port: u16, token: &str, name: &str, arguments: Value) -> Value {
    let response = mcp_call(port, token, name, arguments);
    assert!(
        response.get("error").is_none(),
        "MCP call `{name}` returned JSON-RPC error: {response}"
    );
    let result = response
        .get("result")
        .unwrap_or_else(|| panic!("MCP call `{name}` missing result: {response}"));
    assert_eq!(
        result.get("isError").and_then(Value::as_bool),
        Some(false),
        "MCP call `{name}` returned tool error: {result}"
    );
    result
        .get("structuredContent")
        .cloned()
        .unwrap_or_else(|| panic!("MCP call `{name}` missing structuredContent: {result}"))
}

fn assert_mcp_rejected(port: u16, token: &str, name: &str, arguments: Value, what: &str) {
    let response = mcp_call(port, token, name, arguments);
    let rejected = response.get("error").is_some()
        || response
            .get("result")
            .and_then(|r| r.get("isError"))
            .and_then(Value::as_bool)
            == Some(true);
    assert!(
        rejected,
        "{what} must be rejected by MCP tool `{name}`, got: {response}"
    );
}

fn assert_non_blank_image(img: &RgbaImageBuffer, label: &str) {
    assert!(img.width > 0 && img.height > 0, "{label}: empty dimensions");
    let mut first_px = None;
    let mut has_variation = false;
    for &px in img.pixels.as_chunks::<4>().0 {
        match first_px {
            None => first_px = Some(px),
            Some(first) if first != px => {
                has_variation = true;
                break;
            }
            _ => {}
        }
    }
    assert!(
        has_variation,
        "{label}: rendered PNG must not be a single uniform solid/blank color"
    );
}

fn seed_blank_shape_project(tmp: &TempDir, name: &str) -> PathBuf {
    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "MCP Shape Authoring", "2026-12-20T13:00:00Z")
            .expect("init project");

    project.compositions.insert(
        "comp-shapes".to_string(),
        Composition {
            id: "comp-shapes".to_string(),
            name: "Shapes Canvas".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Page 1".to_string(),
                    width: 240,
                    height: 180,
                    background: ColorRgba::from_u8(19, 17, 18, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-shapes".to_string(),
        Deliverable {
            id: "deliv-shapes".to_string(),
            name: "Shapes PNG".to_string(),
            composition_id: "comp-shapes".to_string(),
            format: ExportFormat::Png,
            width: 240,
            height: 180,
            copy_docs: Vec::new(),
        },
    );

    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    canonical_dir
}

#[tokio::test]
async fn mcp_agent_discovers_authors_inspects_and_undoes_shape_layers_e2e() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let canonical_project = seed_blank_shape_project(&tmp, "mcp-shape-e2e");
    let project_str = canonical_project.to_string_lossy().into_owned();
    let qa_cache_root = canonical_project
        .join(INTERNALS_DIR_NAME)
        .join("cache")
        .join("qa");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();

    // 1. Discover Shape commands via `describe_commands`.
    let schema_sc = mcp_ok(port, &token, MCP_TOOL_DESCRIBE_COMMANDS, json!({}));
    let schema_text = serde_json::to_string(&schema_sc).expect("serialize describe_commands");
    for required_tag in [
        "add_shape_layer",
        "update_shape_layer",
        "add_timed_shape",
        "update_timed_shape",
        "remove_timed_shape",
        "shape_fill_color",
        "shape_stroke_color",
    ] {
        assert!(
            schema_text.contains(required_tag),
            "describe_commands schema must expose `{required_tag}`"
        );
    }

    // 2. Author Shape layers + Variable color binding via `dispatch_transaction`.
    let create_sc = mcp_ok(
        port,
        &token,
        MCP_TOOL_DISPATCH_TRANSACTION,
        json!({
            "project_dir": project_str,
            "transaction": {
                "label": "Create rounded card, ellipse, line, and color token",
                "commands": [
                    {
                        "type": "define_variable",
                        "variable": {
                            "id": "color.card_accent",
                            "name": "Card Accent",
                            "value": {
                                "type": "color",
                                "value": { "r": 0.905, "g": 0.643, "b": 0.231, "a": 1.0 }
                            }
                        }
                    },
                    {
                        "type": "add_shape_layer",
                        "composition_id": "comp-shapes",
                        "page_id": "page-1",
                        "layer_id": "shape-card",
                        "name": "Hero Card",
                        "visible": true,
                        "locked": false,
                        "opacity": 1.0,
                        "transform": { "x": 120.0, "y": 90.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0 },
                        "shape": {
                            "geometry": { "primitive": "rect", "width": 160.0, "height": 90.0, "corner_radius": 14.0 },
                            "fill": { "kind": "solid", "r": 0.1, "g": 0.1, "b": 0.1, "a": 1.0 },
                            "stroke": { "color": { "r": 1.0, "g": 1.0, "b": 1.0, "a": 1.0 }, "width": 3.0 }
                        }
                    },
                    {
                        "type": "bind_layer_variable",
                        "composition_id": "comp-shapes",
                        "page_id": "page-1",
                        "layer_id": "shape-card",
                        "property": "shape_fill_color",
                        "variable_id": "color.card_accent"
                    },
                    {
                        "type": "add_shape_layer",
                        "composition_id": "comp-shapes",
                        "page_id": "page-1",
                        "layer_id": "shape-dot",
                        "name": "Corner Dot",
                        "visible": true,
                        "locked": false,
                        "opacity": 0.95,
                        "transform": { "x": 185.0, "y": 50.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0 },
                        "shape": {
                            "geometry": { "primitive": "ellipse", "width": 32.0, "height": 32.0 },
                            "fill": { "kind": "solid", "r": 0.55, "g": 0.72, "b": 0.77, "a": 1.0 }
                        }
                    },
                    {
                        "type": "add_shape_layer",
                        "composition_id": "comp-shapes",
                        "page_id": "page-1",
                        "layer_id": "shape-rule",
                        "name": "Divider",
                        "visible": true,
                        "locked": false,
                        "opacity": 1.0,
                        "transform": { "x": 120.0, "y": 152.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0 },
                        "shape": {
                            "geometry": { "primitive": "line", "x2": 140.0, "y2": 0.0 },
                            "fill": { "kind": "none" },
                            "stroke": { "color": { "r": 0.95, "g": 0.95, "b": 0.98, "a": 1.0 }, "width": 3.0 }
                        }
                    }
                ]
            }
        }),
    );
    assert_eq!(create_sc["revision"], 1);

    let (_, project_v1) = load_project_dir(&canonical_project).expect("load project v1");

    // 3. Inspect via `render_frame` and assert exact parity with `zonda-render`.
    let rf_v1 = mcp_ok(
        port,
        &token,
        MCP_TOOL_RENDER_FRAME,
        json!({
            "project_dir": project_str,
            "deliverable_id": "deliv-shapes",
            "page_index": 0,
            "show_safe_zones": false
        }),
    );
    let v1_png_path = PathBuf::from(rf_v1["output_path"].as_str().expect("v1 output_path"));
    assert!(v1_png_path.starts_with(&qa_cache_root) && v1_png_path.is_file());
    let v1_png_bytes = fs::read(&v1_png_path).expect("read v1 png");
    assert_eq!(
        rf_v1["sha256"].as_str().expect("sha256"),
        sha256_bytes(&v1_png_bytes)
    );
    let v1_rgba = decode_png_bytes(&v1_png_bytes).expect("decode v1 png");
    assert_non_blank_image(&v1_rgba, "MCP render_frame shapes v1");

    let scenes_v1 = eval_deliverable_pages(&project_v1, "deliv-shapes").expect("eval v1");
    let gpu = OffscreenGpu::new().expect("init offscreen gpu");
    let mut renderer = SceneRenderer::new();
    let export_v1 = gpu
        .export_scenes(
            &mut renderer,
            &canonical_project,
            &scenes_v1,
            ExportFormat::Png,
            "mcp_parity_v1",
        )
        .expect("export v1");
    assert_eq!(
        compare_rgba_images(&v1_rgba, &export_v1.rendered_pages[0])
            .expect("compare v1")
            .max_channel_delta,
        0,
        "MCP render_frame Shape PNG must match zonda-render export pixel-for-pixel"
    );

    // 4. Restyle shape via `UpdateShapeLayer` (unbind fill variable, set LinearGradient + new stroke + radius).
    let update_sc = mcp_ok(
        port,
        &token,
        MCP_TOOL_DISPATCH_TRANSACTION,
        json!({
            "project_dir": project_str,
            "transaction": {
                "label": "Restyle card with gradient and larger radius",
                "commands": [
                    {
                        "type": "bind_layer_variable",
                        "composition_id": "comp-shapes",
                        "page_id": "page-1",
                        "layer_id": "shape-card",
                        "property": "shape_fill_color"
                    },
                    {
                        "type": "update_shape_layer",
                        "composition_id": "comp-shapes",
                        "page_id": "page-1",
                        "layer_id": "shape-card",
                        "fill": {
                            "kind": "linear_gradient",
                            "angle_deg": 45.0,
                            "stops": [
                                { "offset": 0.0, "color": { "r": 0.12, "g": 0.45, "b": 0.92, "a": 1.0 } },
                                { "offset": 1.0, "color": { "r": 0.85, "g": 0.25, "b": 0.65, "a": 1.0 } }
                            ]
                        },
                        "stroke": {
                            "action": "set",
                            "stroke": { "color": { "r": 0.95, "g": 0.82, "b": 0.25, "a": 1.0 }, "width": 5.0 }
                        },
                        "corner_radius": 28.0
                    }
                ]
            }
        }),
    );
    assert_eq!(update_sc["revision"], 2);
    let (_, project_v2) = load_project_dir(&canonical_project).expect("load project v2");
    assert_ne!(project_v1, project_v2);

    let rf_v2 = mcp_ok(
        port,
        &token,
        MCP_TOOL_RENDER_FRAME,
        json!({
            "project_dir": project_str,
            "deliverable_id": "deliv-shapes",
            "page_index": 0,
            "show_safe_zones": false
        }),
    );
    let v2_png_bytes = fs::read(rf_v2["output_path"].as_str().expect("v2 path")).expect("read v2");
    assert_ne!(
        v1_png_bytes, v2_png_bytes,
        "updating Shape fill/stroke/corner_radius must visually change render_frame output"
    );

    // 5. Atomic `undo` restores exact v1 document & render_frame PNG; `redo` restores v2.
    let undo_sc = mcp_ok(
        port,
        &token,
        MCP_TOOL_UNDO,
        json!({ "project_dir": project_str }),
    );
    assert_eq!(undo_sc["revision"], 3);
    let (_, project_after_undo) = load_project_dir(&canonical_project).expect("load after undo");
    assert_eq!(project_after_undo.compositions, project_v1.compositions);
    assert_eq!(
        project_after_undo.variable_bindings,
        project_v1.variable_bindings
    );

    let rf_after_undo = mcp_ok(
        port,
        &token,
        MCP_TOOL_RENDER_FRAME,
        json!({
            "project_dir": project_str,
            "deliverable_id": "deliv-shapes",
            "page_index": 0,
            "show_safe_zones": false
        }),
    );
    let undo_png_bytes =
        fs::read(rf_after_undo["output_path"].as_str().expect("undo path")).expect("read undo png");
    assert_eq!(
        undo_png_bytes, v1_png_bytes,
        "undo must restore exact pre-update Shape render byte-for-byte"
    );

    let redo_sc = mcp_ok(
        port,
        &token,
        MCP_TOOL_REDO,
        json!({ "project_dir": project_str }),
    );
    assert_eq!(redo_sc["revision"], 4);
    let (_, project_after_redo) = load_project_dir(&canonical_project).expect("load after redo");
    assert_eq!(project_after_redo.compositions, project_v2.compositions);

    let rf_after_redo = mcp_ok(
        port,
        &token,
        MCP_TOOL_RENDER_FRAME,
        json!({
            "project_dir": project_str,
            "deliverable_id": "deliv-shapes",
            "page_index": 0,
            "show_safe_zones": false
        }),
    );
    let redo_png_bytes =
        fs::read(rf_after_redo["output_path"].as_str().expect("redo path")).expect("read redo png");
    assert_eq!(
        redo_png_bytes, v2_png_bytes,
        "redo must restore exact post-update Shape render byte-for-byte"
    );

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn adversarial_mcp_shape_security_and_atomic_rejection() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");
    let canonical_project = seed_blank_shape_project(&tmp, "mcp-shape-adv");
    let project_str = canonical_project.to_string_lossy().into_owned();

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start zondad");
    let port = daemon.addr().port();
    let token = daemon.discovery().token.clone();

    let payload = json!({
        "jsonrpc": "2.0",
        "id": 99,
        "method": "tools/call",
        "params": { "name": MCP_TOOL_DESCRIBE_COMMANDS, "arguments": {} }
    });
    let body = serde_json::to_string(&payload).expect("serialize");

    // 1. Foreign Origin header is rejected with HTTP 403.
    let foreign_origin_req = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (status_origin, _, _) = send_raw_http(port, &foreign_origin_req);
    assert_eq!(
        status_origin, 403,
        "foreign Origin on /v1/mcp must be rejected with 403"
    );

    // 2. Invalid bearer token is rejected with HTTP 401.
    let bad_token_req = format!(
        "POST /v1/mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer invalid-token\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let (status_auth, _, _) = send_raw_http(port, &bad_token_req);
    assert_eq!(
        status_auth, 401,
        "invalid bearer token on /v1/mcp must be rejected with 401"
    );

    // 3. Invalid Shape command rolls back entire MCP transaction atomically with zero zonda.json mutation.
    let doc_path = canonical_project.join(PROJECT_FILE_NAME);
    let before_bytes = fs::read(&doc_path).expect("read zonda.json before");

    assert_mcp_rejected(
        port,
        &token,
        MCP_TOOL_DISPATCH_TRANSACTION,
        json!({
            "project_dir": project_str,
            "transaction": {
                "label": "Invalid negative width shape",
                "commands": [
                    {
                        "type": "set_project_title",
                        "title": "Should Not Persist"
                    },
                    {
                        "type": "add_shape_layer",
                        "composition_id": "comp-shapes",
                        "page_id": "page-1",
                        "layer_id": "shape-bad",
                        "name": "Bad Rect",
                        "visible": true,
                        "locked": false,
                        "opacity": 1.0,
                        "transform": { "x": 100.0, "y": 100.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0 },
                        "shape": {
                            "geometry": { "primitive": "rect", "width": -50.0, "height": 40.0, "corner_radius": 0.0 },
                            "fill": { "kind": "none" }
                        }
                    }
                ]
            }
        }),
        "negative-width AddShapeLayer",
    );

    assert_eq!(
        fs::read(&doc_path).expect("read zonda.json after"),
        before_bytes,
        "rejected MCP Shape transaction must leave zonda.json byte-identical"
    );

    daemon.shutdown().await.expect("shutdown daemon");
}
