use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use http::header::{AUTHORIZATION, CONTENT_TYPE, HOST, ORIGIN};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use tempfile::TempDir;
use tokio::net::TcpStream;
use zonda_doc::{
    ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat, Page, init_project_in_dir,
    read_copy_doc, save_project_dir,
};
use zonda_plugin::{
    COPY_GUIDE_LINKEDIN_ID, COPY_GUIDE_TIKTOK_ID, COPY_GUIDE_X_POST_ID,
    COPY_TEMPLATE_CAROUSEL_SLIDES_ID, COPY_TEMPLATE_TIKTOK_HOOK_ID, CopyLimitStatus, CopyLintCode,
    DEFAULT_MAX_PLUGIN_MANIFEST_BYTES, DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH,
    PLUGIN_MANIFEST_SCHEMA_VERSION, PLUGINS_DIR_NAME, PluginSource, PluginWarningCode,
    SOCIAL_COPY_MANIFEST_FILE_NAME, count_graphemes,
};
use zonda_proto::{Command, Transaction};
use zondad::{
    DaemonClient, DaemonConfig, DaemonError, DocumentMirror, EvaluateCopyGuideRequest,
    InstantiateCopyTemplateRequest, MirrorSyncOutcome, RunningDaemon, start_daemon,
};

async fn spawn_test_daemon(tmp: &Path) -> (RunningDaemon, PathBuf, PathBuf) {
    let runtime_dir = tmp.join("runtime");
    let config_dir = tmp.join("config");
    let projects_dir = tmp.join("projects");
    fs::create_dir_all(&config_dir).expect("create config dir");
    fs::create_dir_all(&projects_dir).expect("create projects dir");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir.clone()),
    })
    .await
    .expect("start zondad");

    (daemon, config_dir, projects_dir)
}

fn seed_project_with_deliverable(dir: &Path) -> PathBuf {
    let (canonical_dir, mut project) =
        init_project_in_dir(dir, "Social Copy Campaign", "2026-12-15T12:00:00Z")
            .expect("init project");

    project.compositions.insert(
        "comp-reel".to_string(),
        Composition {
            id: "comp-reel".to_string(),
            name: "Reel".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Cover".to_string(),
                    width: 1080,
                    height: 1920,
                    background: ColorRgba::from_u8(15, 20, 25, 255),
                    layers: Vec::new(),
                }],
            },
        },
    );

    project.deliverables.insert(
        "deliv-reel".to_string(),
        Deliverable {
            id: "deliv-reel".to_string(),
            name: "Reel Deliverable".to_string(),
            composition_id: "comp-reel".to_string(),
            format: ExportFormat::Png,
            width: 1080,
            height: 1920,
            copy_docs: Vec::new(),
        },
    );

    let _ = save_project_dir(&canonical_dir, &project).expect("save seeded project");
    canonical_dir
}

fn write_json(path: &Path, json: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, json).expect("write json");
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
async fn social_copy_startup_discovery_global_project_override_and_manual_reload_in_zondad() {
    let tmp = TempDir::new().expect("tempdir");
    let config_dir = tmp.path().join("config");
    let global_plugins = config_dir.join(PLUGINS_DIR_NAME);

    // Seed global Social Copy override BEFORE starting zondad to verify startup loading.
    write_json(
        &global_plugins.join("global-social-copy.json"),
        &format!(
            r#"{{
                "schema_version": {PLUGIN_MANIFEST_SCHEMA_VERSION},
                "id": "global.social-copy",
                "name": "Global Social Copy",
                "version": "1.0.0",
                "copy_guides": [
                    {{
                        "platform_id": "{COPY_GUIDE_TIKTOK_ID}",
                        "name": "Global TikTok 600",
                        "max_graphemes": 600,
                        "warn_at_graphemes": 500,
                        "hook_max_graphemes": 90,
                        "max_hashtags": 4,
                        "recommend_cta": true
                    }}
                ]
            }}"#
        ),
    );

    let (daemon, config_dir, projects_dir) = spawn_test_daemon(tmp.path()).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let project_dir = seed_project_with_deliverable(&projects_dir.join("social-reload"));

    // 1. Initial discovery sees built-ins + global override.
    let initial = client
        .list_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("list plugins");
    assert!(initial.warnings.is_empty());
    let g_tiktok = initial
        .copy_guides
        .iter()
        .find(|g| g.guide.platform_id == COPY_GUIDE_TIKTOK_ID)
        .expect("tiktok guide present");
    assert_eq!(g_tiktok.source, PluginSource::Global);
    assert_eq!(g_tiktok.guide.max_graphemes, 600);

    // 2. Write a project-local Social Copy override with a tight 20-grapheme limit.
    //    Cached view stays at Global until explicit Reload.
    write_json(
        &project_dir
            .join(PLUGINS_DIR_NAME)
            .join("local-social")
            .join(SOCIAL_COPY_MANIFEST_FILE_NAME),
        &format!(
            r#"{{
                "schema_version": {PLUGIN_MANIFEST_SCHEMA_VERSION},
                "id": "local.social-copy",
                "name": "Project Campaign Social Copy",
                "version": "2.0.0",
                "copy_guides": [
                    {{
                        "platform_id": "{COPY_GUIDE_TIKTOK_ID}",
                        "name": "Campaign TikTok Micro",
                        "max_graphemes": 20,
                        "warn_at_graphemes": 16,
                        "hook_max_graphemes": 15,
                        "max_hashtags": 2,
                        "recommend_cta": true
                    }}
                ]
            }}"#
        ),
    );

    let before_reload = client
        .list_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("list before reload");
    assert_eq!(
        before_reload
            .copy_guides
            .iter()
            .find(|g| g.guide.platform_id == COPY_GUIDE_TIKTOK_ID)
            .expect("tiktok before reload")
            .source,
        PluginSource::Global
    );

    // 3. Manual Reload refreshes Social Copy guides and gives project-local highest precedence.
    let reloaded = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("manual reload");
    assert!(reloaded.warnings.is_empty());
    let after_tiktok = reloaded
        .copy_guides
        .iter()
        .find(|g| g.guide.platform_id == COPY_GUIDE_TIKTOK_ID)
        .expect("tiktok after reload");
    assert_eq!(after_tiktok.source, PluginSource::ProjectLocal);
    assert_eq!(after_tiktok.guide.max_graphemes, 20);

    // Evaluating against the reloaded project-local guide enforces the new 20-grapheme cap!
    let es_text = "¡Hola España! áéíóúñ¿¡ 🚀🔥";
    let expected_graphemes = count_graphemes(es_text);
    assert_eq!(expected_graphemes, 25);

    let eval_resp = client
        .evaluate_copy_guide(&EvaluateCopyGuideRequest {
            project_dir: Some(project_dir.to_string_lossy().into_owned()),
            deliverable_id: None,
            copy_doc_id: None,
            copy_doc_path: None,
            content: Some(es_text.to_string()),
            platform_id: Some(COPY_GUIDE_TIKTOK_ID.to_string()),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("evaluate reloaded tiktok guide");
    assert_eq!(eval_resp.evaluations.len(), 1);
    let eval = &eval_resp.evaluations[0];
    assert_eq!(eval.source, PluginSource::ProjectLocal);
    assert_eq!(eval.grapheme_count, 25);
    assert_eq!(eval.limit, 20);
    assert_eq!(eval.remaining_count, 0);
    assert_eq!(eval.overflow_count, 5);
    assert_eq!(eval.status, CopyLimitStatus::Overflow);

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn instantiating_copy_templates_creates_and_updates_copy_docs_via_undoable_transactions_and_evaluates_en_es_fixtures()
{
    let tmp = TempDir::new().expect("tempdir");
    let (daemon, config_dir, projects_dir) = spawn_test_daemon(tmp.path()).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let project_dir = seed_project_with_deliverable(&projects_dir.join("social-tx-eval"));

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let _hello = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
        .await
        .expect("hello timeout")
        .expect("ws open")
        .expect("hello valid");

    let mut mirror = DocumentMirror::baseline(&client, &project_dir)
        .await
        .expect("baseline mirror");
    assert_eq!(mirror.revision(), 0);

    // 1. Instantiate Spanish TikTok template (`es-419` resolves `es` body) -> CreateCopyDoc Transaction.
    let create_resp = client
        .instantiate_copy_template(&InstantiateCopyTemplateRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            deliverable_id: "deliv-reel".to_string(),
            template_id: COPY_TEMPLATE_TIKTOK_HOOK_ID.to_string(),
            copy_doc_id: Some("caption-es".to_string()),
            title: Some("Descripción TikTok (ES)".to_string()),
            path: Some("docs/es/tiktok-caption.md".to_string()),
            language: Some("es-419".to_string()),
            overwrite_existing: true,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("instantiate es template");
    assert_eq!(create_resp.revision, 1);

    let ws_create = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
        .await
        .expect("ws diff create")
        .expect("ws open")
        .expect("diff create");
    let sync_create = mirror
        .apply_ws_message(&client, &ws_create)
        .await
        .expect("mirror sync create")
        .expect("matching project");
    assert_eq!(sync_create, MirrorSyncOutcome::Applied { revision: 1 });

    let on_disk_es = read_copy_doc(&project_dir, "docs/es/tiktok-caption.md")
        .expect("created copy doc persisted on disk");
    assert!(on_disk_es.contains("¡Deja de hacer scroll!"));

    // Evaluate the persisted Spanish Copy Doc by `(deliverable_id, copy_doc_id)`.
    let eval_es = client
        .evaluate_copy_guide(&EvaluateCopyGuideRequest {
            project_dir: Some(project_dir.to_string_lossy().into_owned()),
            deliverable_id: Some("deliv-reel".to_string()),
            copy_doc_id: Some("caption-es".to_string()),
            copy_doc_path: None,
            content: None,
            platform_id: Some(COPY_GUIDE_TIKTOK_ID.to_string()),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("evaluate persisted es copy doc");
    assert_eq!(
        eval_es.copy_doc_path.as_deref(),
        Some("docs/es/tiktok-caption.md")
    );
    assert_eq!(eval_es.evaluations.len(), 1);
    assert_eq!(
        eval_es.evaluations[0].grapheme_count,
        count_graphemes(&on_disk_es)
    );
    assert_eq!(eval_es.evaluations[0].status, CopyLimitStatus::Ok);
    assert!(eval_es.evaluations[0].has_cta);

    // 2. Re-instantiate with English Carousel template onto the SAME `copy_doc_id` -> UpdateCopyDoc Transaction!
    let update_resp = client
        .instantiate_copy_template(&InstantiateCopyTemplateRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            deliverable_id: "deliv-reel".to_string(),
            template_id: COPY_TEMPLATE_CAROUSEL_SLIDES_ID.to_string(),
            copy_doc_id: Some("caption-es".to_string()),
            title: None,
            path: None,
            language: Some("en".to_string()),
            overwrite_existing: true,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("update existing copy doc via template");
    assert_eq!(update_resp.revision, 2);
    let _ws_update = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
        .await
        .expect("ws diff update");

    let on_disk_updated =
        read_copy_doc(&project_dir, "docs/es/tiktok-caption.md").expect("updated copy doc on disk");
    assert!(on_disk_updated.contains("# Carousel Slide Copy"));

    // 3. Undo #1 reverts the UpdateCopyDoc back to the Spanish TikTok template!
    let undo_1 = client.undo(&project_dir).await.expect("undo update");
    assert_eq!(undo_1.revision, 3);
    let _ws_undo1 = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
        .await
        .expect("ws undo1");
    assert_eq!(
        read_copy_doc(&project_dir, "docs/es/tiktok-caption.md").expect("reverted to es"),
        on_disk_es
    );

    // 4. Undo #2 reverts the CreateCopyDoc completely (removes attachment and file on disk)!
    let undo_2 = client.undo(&project_dir).await.expect("undo create");
    assert_eq!(undo_2.revision, 4);
    let _ws_undo2 = tokio::time::timeout(Duration::from_secs(3), ws.next_message())
        .await
        .expect("ws undo2");
    assert!(!project_dir.join("docs/es/tiktok-caption.md").exists());
    let snap_after_undo2 = client.snapshot(&project_dir).await.expect("snapshot");
    assert!(
        snap_after_undo2
            .project
            .deliverables
            .get("deliv-reel")
            .expect("deliverable")
            .copy_docs
            .is_empty()
    );

    // 5. Redo restores the Spanish Copy Doc atomically!
    let redo_1 = client.redo(&project_dir).await.expect("redo create");
    assert_eq!(redo_1.revision, 5);
    assert_eq!(
        read_copy_doc(&project_dir, "docs/es/tiktok-caption.md").expect("redone es copy doc"),
        on_disk_es
    );

    // 6. Update Copy Doc with an overflowing Spanish + emoji fixture for X (`max_graphemes = 280`)
    //    and evaluate by `copy_doc_path` across ALL active guides (`platform_id: None`).
    let es_overflow_x = format!(
        "¡Nueva campaña creativa! áéíóúñ¿¡ 🚀👨\u{200d}👩\u{200d}👧\u{200d}👦🇦🇷 {}",
        "á".repeat(255)
    );
    let expected_count = count_graphemes(&es_overflow_x);
    assert!(expected_count > 280);
    let edit_tx = Transaction::new(
        "Edit ES Copy Doc",
        vec![Command::UpdateCopyDoc {
            deliverable_id: "deliv-reel".to_string(),
            copy_doc_id: "caption-es".to_string(),
            content: es_overflow_x.clone(),
        }],
    )
    .expect("edit tx");
    let _ = client
        .dispatch_tx(&project_dir, edit_tx)
        .await
        .expect("dispatch edit tx");

    let eval_all = client
        .evaluate_copy_guide(&EvaluateCopyGuideRequest {
            project_dir: Some(project_dir.to_string_lossy().into_owned()),
            deliverable_id: None,
            copy_doc_id: None,
            copy_doc_path: Some("docs/es/tiktok-caption.md".to_string()),
            content: None,
            platform_id: None,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("evaluate all guides by copy_doc_path");

    assert!(eval_all.evaluations.len() >= 6);
    let x_eval = eval_all
        .evaluations
        .iter()
        .find(|e| e.platform_id == COPY_GUIDE_X_POST_ID)
        .expect("x-post evaluation");
    assert_eq!(x_eval.grapheme_count, expected_count);
    assert_eq!(x_eval.limit, 280);
    assert_eq!(x_eval.remaining_count, 0);
    assert_eq!(x_eval.overflow_count, expected_count - 280);
    assert_eq!(x_eval.status, CopyLimitStatus::Overflow);
    assert!(x_eval
        .diagnostics
        .iter()
        .any(|d| d.code == CopyLintCode::CharacterLimitOverflow));

    let linkedin_eval = eval_all
        .evaluations
        .iter()
        .find(|e| e.platform_id == COPY_GUIDE_LINKEDIN_ID)
        .expect("linkedin evaluation");
    assert_eq!(linkedin_eval.grapheme_count, expected_count);
    assert_eq!(linkedin_eval.limit, 3000);
    assert_eq!(linkedin_eval.remaining_count, 3000 - expected_count);
    assert_eq!(linkedin_eval.overflow_count, 0);
    assert_eq!(linkedin_eval.status, CopyLimitStatus::Ok);

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn instantiating_same_template_onto_two_deliverables_without_explicit_path_succeeds_in_zondad()
{
    let tmp = TempDir::new().expect("tempdir");
    let (daemon, config_dir, projects_dir) = spawn_test_daemon(tmp.path()).await;
    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let project_dir = seed_project_with_deliverable(&projects_dir.join("multi-deliverable-copy"));

    // Add a second Deliverable (`deliv-reel-2`) via Transaction.
    let add_deliv_tx = Transaction::new(
        "Add second TikTok Deliverable",
        vec![Command::CreateDeliverable {
            deliverable: Deliverable {
                id: "deliv-reel-2".to_string(),
                name: "Second Reel Deliverable".to_string(),
                composition_id: "comp-reel".to_string(),
                format: ExportFormat::Png,
                width: 1080,
                height: 1920,
                copy_docs: Vec::new(),
            },
        }],
    )
    .expect("create deliverable tx");
    let _ = client
        .dispatch_tx(&project_dir, add_deliv_tx)
        .await
        .expect("dispatch second deliverable");

    // 1. Instantiate `tiktok-hook-caption` on Deliverable 1 with default options (`path: None`).
    let resp_1 = client
        .instantiate_copy_template(&InstantiateCopyTemplateRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            deliverable_id: "deliv-reel".to_string(),
            template_id: COPY_TEMPLATE_TIKTOK_HOOK_ID.to_string(),
            copy_doc_id: None,
            title: None,
            path: None,
            language: Some("en".to_string()),
            overwrite_existing: true,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("instantiate template on deliv-reel");
    assert_eq!(resp_1.revision, 2);

    // 2. Instantiate the SAME template on Deliverable 2 with default options (`path: None`).
    //    Must NOT collide with `docs/tiktok-caption.md` on Deliverable 1!
    let resp_2 = client
        .instantiate_copy_template(&InstantiateCopyTemplateRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            deliverable_id: "deliv-reel-2".to_string(),
            template_id: COPY_TEMPLATE_TIKTOK_HOOK_ID.to_string(),
            copy_doc_id: None,
            title: None,
            path: None,
            language: Some("es".to_string()),
            overwrite_existing: true,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("instantiate same template on deliv-reel-2");
    assert_eq!(resp_2.revision, 3);

    let snap = client.snapshot(&project_dir).await.expect("snapshot");
    let doc_1 = snap
        .project
        .deliverables
        .get("deliv-reel")
        .expect("deliv-reel")
        .copy_docs
        .first()
        .expect("doc 1 attached");
    let doc_2 = snap
        .project
        .deliverables
        .get("deliv-reel-2")
        .expect("deliv-reel-2")
        .copy_docs
        .first()
        .expect("doc 2 attached");
    assert_eq!(doc_1.path, "docs/tiktok-caption.md");
    assert_eq!(doc_2.path, "docs/deliv-reel-2/tiktok-caption.md");
    assert_ne!(doc_1.path, doc_2.path);
    assert!(
        read_copy_doc(&project_dir, &doc_1.path)
            .expect("read doc 1")
            .contains("Stop scrolling")
    );
    assert!(
        read_copy_doc(&project_dir, &doc_2.path)
            .expect("read doc 2")
            .contains("¡Deja de hacer scroll!")
    );

    // 3. Re-instantiating on `deliv-reel-2` updates `deliv-reel-2`'s Copy Doc without altering `deliv-reel`.
    let resp_2_update = client
        .instantiate_copy_template(&InstantiateCopyTemplateRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            deliverable_id: "deliv-reel-2".to_string(),
            template_id: COPY_TEMPLATE_TIKTOK_HOOK_ID.to_string(),
            copy_doc_id: None,
            title: None,
            path: None,
            language: Some("en".to_string()),
            overwrite_existing: true,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect("update deliv-reel-2 template");
    assert_eq!(resp_2_update.revision, 4);
    assert!(
        read_copy_doc(&project_dir, &doc_2.path)
            .expect("read updated doc 2")
            .contains("Stop scrolling")
    );

    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn adversarial_security_bounds_and_hostile_social_copy_manifests_in_zondad() {
    let tmp = TempDir::new().expect("tempdir");
    let (daemon, config_dir, projects_dir) = spawn_test_daemon(tmp.path()).await;
    let info = daemon.discovery().clone();
    let client = DaemonClient::from_discovery(info.clone());
    let project_dir = seed_project_with_deliverable(&projects_dir.join("hostile-social"));
    let plugins_dir = project_dir.join(PLUGINS_DIR_NAME);
    fs::create_dir_all(&plugins_dir).expect("create plugins dir");

    // 1. Seed hostile social-copy manifests and verify Reload records structured warnings without crashing.
    write_json(
        &plugins_dir
            .join("oversized")
            .join(SOCIAL_COPY_MANIFEST_FILE_NAME),
        &format!(
            r#"{{"schema_version":1,"id":"oversized.copy","name":"Big","version":"1.0.0","copy_guides":[{{"platform_id":"big","name":"Big","max_graphemes":100,"notes":"{}"}}]}}"#,
            "z".repeat(DEFAULT_MAX_PLUGIN_MANIFEST_BYTES + 1024)
        ),
    );
    let deep = DEFAULT_MAX_PLUGIN_MANIFEST_DEPTH + 10;
    write_json(
        &plugins_dir
            .join("deep")
            .join(SOCIAL_COPY_MANIFEST_FILE_NAME),
        &format!("{}{}", "{".repeat(deep), "}".repeat(deep)),
    );
    write_json(
        &plugins_dir
            .join("malformed")
            .join(SOCIAL_COPY_MANIFEST_FILE_NAME),
        "{broken",
    );
    write_json(
        &plugins_dir.join("traversal.json"),
        r#"{
            "schema_version": 1,
            "id": "evil.copy",
            "name": "Evil",
            "version": "1.0.0",
            "copy_templates": [
                {
                    "id": "evil-tpl",
                    "name": "Evil",
                    "platform_id": "tiktok",
                    "kind": "caption",
                    "default_path": "../zonda.json",
                    "default_body": "pwn"
                }
            ]
        }"#,
    );

    let reloaded = client
        .reload_plugins(Some(&project_dir), Some(&config_dir))
        .await
        .expect("reload survives hostile social-copy manifests");
    let codes: Vec<PluginWarningCode> = reloaded.warnings.iter().map(|w| w.code).collect();
    assert!(codes.contains(&PluginWarningCode::ManifestTooLarge));
    assert!(codes.contains(&PluginWarningCode::NestingTooDeep));
    assert!(codes.contains(&PluginWarningCode::MalformedManifest));
    assert!(codes.contains(&PluginWarningCode::PathTraversal));
    assert!(
        reloaded
            .copy_templates
            .iter()
            .all(|t| t.template.id != "evil-tpl")
    );

    // 2. HTTP localhost security checks on both new Social Copy endpoints.
    let host = format!("127.0.0.1:{}", info.port);
    let valid_eval_body = serde_json::json!({
        "content": "Hello",
        "platform_id": COPY_GUIDE_TIKTOK_ID,
    })
    .to_string();

    for endpoint in [
        "/v1/plugins/social-copy/evaluate",
        "/v1/plugins/social-copy/instantiate",
    ] {
        // Missing bearer token -> 401 Unauthorized.
        let (status, _) = send_raw_http(
            info.port,
            Method::POST,
            endpoint,
            &host,
            None,
            None,
            &valid_eval_body,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Foreign Origin header -> 403 Forbidden.
        let (status, _) = send_raw_http(
            info.port,
            Method::POST,
            endpoint,
            &host,
            Some(&info.token),
            Some("https://evil.example"),
            &valid_eval_body,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // DNS-rebinding foreign Host header -> 403 Forbidden.
        let (status, _) = send_raw_http(
            info.port,
            Method::POST,
            endpoint,
            "evil.example:80",
            Some(&info.token),
            None,
            &valid_eval_body,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    // 3. Traversal Copy Doc paths and ambiguous evaluation requests -> 400 Bad Request.
    let traversal_err = client
        .evaluate_copy_guide(&EvaluateCopyGuideRequest {
            project_dir: Some(project_dir.to_string_lossy().into_owned()),
            deliverable_id: None,
            copy_doc_id: None,
            copy_doc_path: Some("docs/../zonda.json".to_string()),
            content: None,
            platform_id: Some(COPY_GUIDE_TIKTOK_ID.to_string()),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect_err("traversal copy_doc_path must be rejected");
    assert!(matches!(
        traversal_err,
        DaemonError::HttpStatus { status: 400, .. }
    ));

    let ambiguous_err = client
        .evaluate_copy_guide(&EvaluateCopyGuideRequest {
            project_dir: Some(project_dir.to_string_lossy().into_owned()),
            deliverable_id: None,
            copy_doc_id: None,
            copy_doc_path: Some("docs/a.md".to_string()),
            content: Some("both provided".to_string()),
            platform_id: None,
            config_dir: None,
        })
        .await
        .expect_err("ambiguous source must be rejected");
    assert!(matches!(
        ambiguous_err,
        DaemonError::HttpStatus { status: 400, .. }
    ));

    // 4. Unknown guide, template, or Copy Doc -> 404 Not Found.
    let unknown_guide = client
        .evaluate_copy_guide(&EvaluateCopyGuideRequest {
            project_dir: None,
            deliverable_id: None,
            copy_doc_id: None,
            copy_doc_path: None,
            content: Some("Hello".to_string()),
            platform_id: Some("nonexistent-platform".to_string()),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect_err("unknown guide must return 404");
    assert!(matches!(
        unknown_guide,
        DaemonError::HttpStatus { status: 404, .. }
    ));

    let unknown_template = client
        .instantiate_copy_template(&InstantiateCopyTemplateRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            deliverable_id: "deliv-reel".to_string(),
            template_id: "nonexistent-template".to_string(),
            copy_doc_id: None,
            title: None,
            path: None,
            language: Some("en".to_string()),
            overwrite_existing: true,
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect_err("unknown template must return 404");
    assert!(matches!(
        unknown_template,
        DaemonError::HttpStatus { status: 404, .. }
    ));

    let missing_doc = client
        .evaluate_copy_guide(&EvaluateCopyGuideRequest {
            project_dir: Some(project_dir.to_string_lossy().into_owned()),
            deliverable_id: None,
            copy_doc_id: None,
            copy_doc_path: Some("docs/missing.md".to_string()),
            content: None,
            platform_id: Some(COPY_GUIDE_TIKTOK_ID.to_string()),
            config_dir: Some(config_dir.to_string_lossy().into_owned()),
        })
        .await
        .expect_err("missing copy doc must return 404");
    assert!(matches!(
        missing_doc,
        DaemonError::HttpStatus { status: 404, .. }
    ));

    daemon.shutdown().await.expect("shutdown daemon");
}
