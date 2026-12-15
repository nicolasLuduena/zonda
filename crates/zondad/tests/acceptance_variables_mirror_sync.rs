use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use tempfile::TempDir;
use tokio::time::timeout;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, EvaluatedLayer, ExportFormat, Layer,
    LayerKind, LayerProperty, Page, Project, TextAlignment, TextStyle, Transform2D, Variable,
    VariableId, VariableValue, eval_deliverable, init_project_in_dir, save_project_dir,
};
use zonda_proto::{Command, Transaction};
use zondad::{DaemonClient, DaemonConfig, DocumentMirror, MirrorSyncOutcome, start_daemon};

fn seed_project(tmp: &TempDir, name: &str) -> (PathBuf, Project) {
    let project_dir = tmp.path().join(name);
    let (canonical_dir, mut project) =
        init_project_in_dir(&project_dir, "A6 Daemon Mirror Variables", "2026-12-15T15:00:00Z")
            .expect("init project");

    project.compositions.insert(
        "comp-main".to_string(),
        Composition {
            id: "comp-main".to_string(),
            name: "Main Comp".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 256,
                    height: 128,
                    background: ColorRgba::from_u8(12, 14, 20, 255),
                    layers: vec![Layer {
                        id: "layer-title".to_string(),
                        name: "Title".to_string(),
                        visible: true,
                        locked: false,
                        opacity: 1.0,
                        transform: Transform2D {
                            x: 128.0,
                            y: 64.0,
                            scale_x: 1.0,
                            scale_y: 1.0,
                            rotation_deg: 0.0,
                        },
                        content: LayerKind::Text {
                            text: "MIRROR".to_string(),
                            language: "en".to_string(),
                            style: TextStyle {
                                font_family: "sans-serif".to_string(),
                                font_size: 36.0,
                                font_weight: 700,
                                color: ColorRgba::from_u8(255, 255, 255, 255),
                                alignment: TextAlignment::Center,
                                max_width: None,
                            },
                        },
                    }],
                }],
            },
        },
    );
    project.deliverables.insert(
        "deliv-main".to_string(),
        Deliverable {
            id: "deliv-main".to_string(),
            name: "Mirror PNG".to_string(),
            composition_id: "comp-main".to_string(),
            format: ExportFormat::Png,
            width: 256,
            height: 128,
            copy_docs: Vec::new(),
        },
    );
    save_project_dir(&canonical_dir, &project).expect("save seeded project");
    (canonical_dir, project)
}

#[tokio::test]
async fn zondad_streams_variable_diffs_and_mirror_stays_synchronized_across_rebind_undo_redo() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let (project_dir, _) = seed_project(&tmp, "mirror-variables");

    let handle = start_daemon(DaemonConfig {
        runtime_dir: runtime_dir.clone(),
        config_dir: Some(config_dir.clone()),
        projects_dir: None,
        bind_addr: "127.0.0.1:0".parse().expect("loopback addr"),
    })
    .await
    .expect("start zondad");

    let client = DaemonClient::from_discovery(handle.discovery().clone());
    let mut mirror = DocumentMirror::baseline(&client, &project_dir)
        .await
        .expect("baseline mirror");
    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let _hello = timeout(Duration::from_secs(5), ws.next_message())
        .await
        .expect("ws hello timeout")
        .expect("ws hello ok")
        .expect("ws hello some");

    let red = ColorRgba::from_u8(230, 30, 40, 255);
    let cyan = ColorRgba::from_u8(20, 220, 235, 255);
    let var_id = VariableId::new("color.accent").expect("id");

    // 1. Define + bind color.accent -> red.
    let tx1 = Transaction::new(
        "Define and bind accent color",
        vec![
            Command::DefineVariable {
                variable: Variable {
                    id: var_id.clone(),
                    name: Some("Accent".to_string()),
                    value: VariableValue::Color(red),
                    ext: BTreeMap::new(),
                },
            },
            Command::BindLayerVariable {
                composition_id: "comp-main".to_string(),
                page_id: "page-1".to_string(),
                layer_id: "layer-title".to_string(),
                property: LayerProperty::TextColor,
                variable_id: Some(var_id.clone()),
            },
        ],
    )
    .expect("tx1");
    let _ = client.dispatch_tx(&project_dir, tx1).await.expect("tx1");

    let msg1 = timeout(Duration::from_secs(5), ws.next_message())
        .await
        .expect("ws msg1 timeout")
        .expect("ws msg1 ok")
        .expect("ws msg1 some");
    let outcome1 = mirror
        .apply_ws_message(&client, &msg1)
        .await
        .expect("apply msg1");
    assert_eq!(outcome1, Some(MirrorSyncOutcome::Applied { revision: 1 }));

    // 2. Update color.accent -> cyan.
    let tx2 = Transaction::single(
        "Update accent color to cyan",
        Command::SetVariable {
            variable_id: var_id.clone(),
            value: VariableValue::Color(cyan),
            ext: None,
        },
    )
    .expect("tx2");
    let _ = client.dispatch_tx(&project_dir, tx2).await.expect("tx2");

    let msg2 = timeout(Duration::from_secs(5), ws.next_message())
        .await
        .expect("ws msg2 timeout")
        .expect("ws msg2 ok")
        .expect("ws msg2 some");
    let outcome2 = mirror
        .apply_ws_message(&client, &msg2)
        .await
        .expect("apply msg2");
    assert_eq!(outcome2, Some(MirrorSyncOutcome::Applied { revision: 2 }));

    let scene_after_update = eval_deliverable(mirror.project(), "deliv-main").expect("eval mirror");
    match scene_after_update.layers.first() {
        Some(EvaluatedLayer::Text(t)) => assert_eq!(t.style.color, cyan),
        other => panic!("expected Text layer, got {other:?}"),
    }

    // 3. Undo via daemon -> mirror reverts color back to red incrementally.
    let _ = client.undo(&project_dir).await.expect("undo");
    let msg3 = timeout(Duration::from_secs(5), ws.next_message())
        .await
        .expect("ws msg3 timeout")
        .expect("ws msg3 ok")
        .expect("ws msg3 some");
    let outcome3 = mirror
        .apply_ws_message(&client, &msg3)
        .await
        .expect("apply msg3");
    assert_eq!(outcome3, Some(MirrorSyncOutcome::Applied { revision: 3 }));

    let snap = client.snapshot(&project_dir).await.expect("daemon snapshot");
    assert_eq!(mirror.project().variables, snap.project.variables);
    assert_eq!(
        mirror.project().variable_bindings,
        snap.project.variable_bindings
    );

    let scene_after_undo = eval_deliverable(mirror.project(), "deliv-main").expect("eval mirror");
    match scene_after_undo.layers.first() {
        Some(EvaluatedLayer::Text(t)) => assert_eq!(t.style.color, red),
        other => panic!("expected Text layer, got {other:?}"),
    }

    // 4. Redo via daemon -> mirror advances color back to cyan incrementally.
    let _ = client.redo(&project_dir).await.expect("redo");
    let msg4 = timeout(Duration::from_secs(5), ws.next_message())
        .await
        .expect("ws msg4 timeout")
        .expect("ws msg4 ok")
        .expect("ws msg4 some");
    let outcome4 = mirror
        .apply_ws_message(&client, &msg4)
        .await
        .expect("apply msg4");
    assert_eq!(outcome4, Some(MirrorSyncOutcome::Applied { revision: 4 }));

    let scene_after_redo = eval_deliverable(mirror.project(), "deliv-main").expect("eval mirror");
    match scene_after_redo.layers.first() {
        Some(EvaluatedLayer::Text(t)) => assert_eq!(t.style.color, cyan),
        other => panic!("expected Text layer, got {other:?}"),
    }

    handle.shutdown().await.expect("shutdown daemon");
}
