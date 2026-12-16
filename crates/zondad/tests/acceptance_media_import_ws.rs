use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;
use zonda_doc::{
    ASSETS_DIR_NAME, MediaKind, MediaStorage, SmartMedia, init_project_in_dir, load_project_dir,
    resolve_smart_media_path, sha256_file,
};
use zonda_proto::{Command, DiffOp};
use zondad::{
    DaemonClient, DaemonConfig, DocumentMirror, ImportMediaRequest, ImportMediaResponse,
    MirrorSyncOutcome, WsServerMessage, start_daemon,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below repo root")
        .to_path_buf()
}

fn fixture_quad_png() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("a2_sample_quad.png")
}

fn fixture_bt709_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_bt709_quads.mp4")
}

fn fixture_av_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("p5_av_sample.mp4")
}

fn send_raw_http(port: u16, raw_request: &str) -> u16 {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("set timeout");
    stream
        .write_all(raw_request.as_bytes())
        .expect("write request");
    stream.flush().expect("flush");

    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    response
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("expected HTTP status line, got:\n{response}"))
}

#[test]
fn proto_add_smart_media_and_diff_ops_roundtrip_and_adversarial_validation() {
    let valid_media = SmartMedia {
        id: "media-hero-quad".to_string(),
        kind: MediaKind::Image,
        storage: MediaStorage::CopiedAsset,
        asset_path: format!("{ASSETS_DIR_NAME}/hero_quad.png"),
        sha256: "a".repeat(64),
        size_bytes: 120,
        width: 4,
        height: 4,
        duration: None,
    };

    let cmd = Command::AddSmartMedia {
        media: valid_media.clone(),
    };
    cmd.validate().expect("valid AddSmartMedia command");
    let cmd_json = cmd.to_json_pretty().expect("serialize AddSmartMedia");
    let cmd_back = Command::from_json_str(&cmd_json).expect("roundtrip AddSmartMedia");
    assert_eq!(cmd_back, cmd);

    let added_op = DiffOp::SmartMediaAdded {
        media: valid_media.clone(),
    };
    added_op.validate().expect("valid SmartMediaAdded diff op");
    let added_json = serde_json::to_string(&added_op).expect("serialize SmartMediaAdded");
    let added_back: DiffOp =
        serde_json::from_str(&added_json).expect("deserialize SmartMediaAdded");
    assert_eq!(added_back, added_op);

    let removed_op = DiffOp::SmartMediaRemoved {
        media_id: valid_media.id.clone(),
    };
    removed_op
        .validate()
        .expect("valid SmartMediaRemoved diff op");
    let removed_json = serde_json::to_string(&removed_op).expect("serialize SmartMediaRemoved");
    let removed_back: DiffOp =
        serde_json::from_str(&removed_json).expect("deserialize SmartMediaRemoved");
    assert_eq!(removed_back, removed_op);

    // Adversarial invalid media identifiers and traversal paths must fail static validation.
    let mut bad_id_media = valid_media.clone();
    bad_id_media.id = "../escape".to_string();
    assert!(
        Command::AddSmartMedia {
            media: bad_id_media.clone(),
        }
        .validate()
        .is_err(),
        "AddSmartMedia with traversal media_id must fail validation"
    );
    assert!(
        DiffOp::SmartMediaAdded {
            media: bad_id_media,
        }
        .validate()
        .is_err(),
        "SmartMediaAdded with traversal media_id must fail validation"
    );

    let mut bad_path_media = valid_media;
    bad_path_media.asset_path = "assets/../escape.png".to_string();
    assert!(
        Command::AddSmartMedia {
            media: bad_path_media.clone(),
        }
        .validate()
        .is_err(),
        "AddSmartMedia with traversal asset_path must fail validation"
    );
    assert!(
        DiffOp::SmartMediaAdded {
            media: bad_path_media,
        }
        .validate()
        .is_err(),
        "SmartMediaAdded with traversal asset_path must fail validation"
    );

    for bad_removed_id in ["", "   ", "../escape"] {
        assert!(
            DiffOp::SmartMediaRemoved {
                media_id: bad_removed_id.to_string(),
            }
            .validate()
            .is_err(),
            "SmartMediaRemoved with invalid media_id `{bad_removed_id:?}` must fail validation"
        );
    }
}

#[tokio::test]
async fn daemon_import_media_streams_diffs_to_mirror_supports_undo_redo_and_preserves_sources() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());

    let (project_dir, _project) = init_project_in_dir(
        &tmp.path().join("import-studio"),
        "Smart Media Import Studio",
        "2026-12-16T06:00:00Z",
    )
    .expect("init project");

    let opened = client
        .open_project(&project_dir, Some(&config_dir))
        .await
        .expect("open project");
    assert_eq!(opened.revision, 0);
    assert!(opened.project.media.is_empty());

    let mut ws = client
        .connect_ws(Some(&project_dir))
        .await
        .expect("connect ws");
    let hello = ws.next_message().await.expect("ws msg").expect("hello");
    assert!(matches!(hello, WsServerMessage::Hello { .. }));

    let mut mirror = DocumentMirror::baseline(&client, &project_dir)
        .await
        .expect("baseline mirror");
    assert_eq!(mirror.revision(), 0);

    // Prepare isolated copies of fixtures in tempdir so we can assert source immutability.
    let incoming_dir = tmp.path().join("incoming");
    fs::create_dir_all(&incoming_dir).expect("mkdir incoming");

    let src_img = incoming_dir.join("quad_source.png");
    fs::copy(fixture_quad_png(), &src_img).expect("copy quad fixture");
    let img_sha_before = sha256_file(&src_img).expect("img sha before");
    let img_mtime_before = fs::metadata(&src_img)
        .expect("img meta before")
        .modified()
        .expect("img mtime before");

    let src_video = incoming_dir.join("clip_bt709.mp4");
    fs::copy(fixture_bt709_mp4(), &src_video).expect("copy video fixture");
    let video_sha_before = sha256_file(&src_video).expect("video sha before");
    let video_mtime_before = fs::metadata(&src_video)
        .expect("video meta before")
        .modified()
        .expect("video mtime before");

    let src_av = incoming_dir.join("clip_av_sample.mp4");
    fs::copy(fixture_av_mp4(), &src_av).expect("copy av fixture");
    let av_sha_before = sha256_file(&src_av).expect("av sha before");
    let av_mtime_before = fs::metadata(&src_av)
        .expect("av meta before")
        .modified()
        .expect("av mtime before");

    // 1. Import image via POST /v1/projects/media/import -> CopiedAsset + DiffOp::SmartMediaAdded
    let img_resp: ImportMediaResponse = client
        .import_media(&ImportMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            source_path: src_img.to_string_lossy().into_owned(),
            media_id: Some("media-quad".to_string()),
            asset_file_name: Some("quad.png".to_string()),
            is_ai_generated: false,
        })
        .await
        .expect("import image media");
    assert_eq!(img_resp.base_revision, 0);
    assert_eq!(img_resp.revision, 1);
    assert!(img_resp.missing_media.is_empty());
    assert_eq!(img_resp.media.id, "media-quad");
    assert_eq!(img_resp.media.kind, MediaKind::Image);
    assert_eq!(img_resp.media.storage, MediaStorage::CopiedAsset);
    assert!(
        img_resp
            .media
            .asset_path
            .starts_with(&format!("{ASSETS_DIR_NAME}/"))
    );
    assert_eq!(img_resp.media.sha256, img_sha_before);
    assert!(matches!(
        img_resp.diff.ops.as_slice(),
        [DiffOp::SmartMediaAdded { media }] if media.id == "media-quad"
    ));

    let ws_import = ws
        .next_message()
        .await
        .expect("ws import diff")
        .expect("ok ws import");
    let import_outcome = mirror
        .apply_ws_message(&client, &ws_import)
        .await
        .expect("apply import diff");
    assert_eq!(
        import_outcome,
        Some(MirrorSyncOutcome::Applied { revision: 1 })
    );
    assert_eq!(
        mirror.project().media.get("media-quad"),
        Some(&img_resp.media)
    );

    // Copied asset resolves inside project assets/ and source file is untouched.
    let resolved_img =
        resolve_smart_media_path(&project_dir, &img_resp.media).expect("resolve copied image");
    assert_eq!(
        sha256_file(&resolved_img).expect("copied sha"),
        img_sha_before
    );
    assert_eq!(
        sha256_file(&src_img).expect("src img sha after"),
        img_sha_before
    );
    assert_eq!(
        fs::metadata(&src_img)
            .expect("src img meta after")
            .modified()
            .expect("src img mtime after"),
        img_mtime_before
    );

    // 2. Undo import -> DiffOp::SmartMediaRemoved, applied incrementally to mirror
    let undo_resp = client.undo(&project_dir).await.expect("undo import");
    assert_eq!(undo_resp.revision, 2);
    assert!(matches!(
        undo_resp.diff.ops.as_slice(),
        [DiffOp::SmartMediaRemoved { media_id }] if media_id == "media-quad"
    ));
    let ws_undo = ws.next_message().await.expect("ws undo").expect("ok undo");
    assert_eq!(
        mirror
            .apply_ws_message(&client, &ws_undo)
            .await
            .expect("apply undo"),
        Some(MirrorSyncOutcome::Applied { revision: 2 })
    );
    assert!(!mirror.project().media.contains_key("media-quad"));

    // 3. Redo import -> DiffOp::SmartMediaAdded, applied incrementally to mirror
    let redo_resp = client.redo(&project_dir).await.expect("redo import");
    assert_eq!(redo_resp.revision, 3);
    assert!(matches!(
        redo_resp.diff.ops.as_slice(),
        [DiffOp::SmartMediaAdded { media }] if media.id == "media-quad"
    ));
    let ws_redo = ws.next_message().await.expect("ws redo").expect("ok redo");
    assert_eq!(
        mirror
            .apply_ws_message(&client, &ws_redo)
            .await
            .expect("apply redo"),
        Some(MirrorSyncOutcome::Applied { revision: 3 })
    );
    assert_eq!(
        mirror.project().media.get("media-quad"),
        Some(&img_resp.media)
    );

    // 4. Import video with auto-derived unique media_id (media_id: None)
    let vid_resp = client
        .import_media(&ImportMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            source_path: src_video.to_string_lossy().into_owned(),
            media_id: None,
            asset_file_name: None,
            is_ai_generated: false,
        })
        .await
        .expect("import video media");
    assert_eq!(vid_resp.base_revision, 3);
    assert_eq!(vid_resp.revision, 4);
    assert!(vid_resp.missing_media.is_empty());
    assert!(!vid_resp.media.id.is_empty());
    assert_ne!(vid_resp.media.id, "media-quad");
    assert_eq!(vid_resp.media.kind, MediaKind::Video);
    assert_eq!(vid_resp.media.sha256, video_sha_before);
    assert!(matches!(
        vid_resp.media.storage,
        MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset
    ));

    let ws_vid = ws.next_message().await.expect("ws vid").expect("ok vid");
    assert_eq!(
        mirror
            .apply_ws_message(&client, &ws_vid)
            .await
            .expect("apply vid diff"),
        Some(MirrorSyncOutcome::Applied { revision: 4 })
    );
    assert_eq!(
        mirror.project().media.get(&vid_resp.media.id),
        Some(&vid_resp.media)
    );
    assert_eq!(
        sha256_file(&src_video).expect("src video sha after"),
        video_sha_before
    );
    assert_eq!(
        fs::metadata(&src_video)
            .expect("src video meta after")
            .modified()
            .expect("src video mtime after"),
        video_mtime_before
    );

    // 5. Import audio-bearing video with auto-derived unique media_id (media_id: None)
    let av_resp = client
        .import_media(&ImportMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            source_path: src_av.to_string_lossy().into_owned(),
            media_id: None,
            asset_file_name: None,
            is_ai_generated: false,
        })
        .await
        .expect("import av media");
    assert_eq!(av_resp.base_revision, 4);
    assert_eq!(av_resp.revision, 5);
    assert!(av_resp.missing_media.is_empty());
    assert!(!av_resp.media.id.is_empty());
    assert_ne!(av_resp.media.id, "media-quad");
    assert_ne!(av_resp.media.id, vid_resp.media.id);
    assert_eq!(av_resp.media.kind, MediaKind::Video);
    assert_eq!(av_resp.media.sha256, av_sha_before);

    let ws_av = ws.next_message().await.expect("ws av").expect("ok av");
    assert_eq!(
        mirror
            .apply_ws_message(&client, &ws_av)
            .await
            .expect("apply av diff"),
        Some(MirrorSyncOutcome::Applied { revision: 5 })
    );
    assert_eq!(
        mirror.project().media.get(&av_resp.media.id),
        Some(&av_resp.media)
    );
    assert_eq!(
        sha256_file(&src_av).expect("src av sha after"),
        av_sha_before
    );
    assert_eq!(
        fs::metadata(&src_av)
            .expect("src av meta after")
            .modified()
            .expect("src av mtime after"),
        av_mtime_before
    );

    // Verify all 3 imported Smart Media records persisted cleanly to zonda.json.
    let (_, persisted) = load_project_dir(&project_dir).expect("reload persisted zonda.json");
    assert_eq!(persisted.media.len(), 3);
    assert!(persisted.media.contains_key("media-quad"));
    assert!(persisted.media.contains_key(&vid_resp.media.id));
    assert!(persisted.media.contains_key(&av_resp.media.id));

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}

#[tokio::test]
async fn daemon_import_media_adversarial_security_and_mirror_diff_validation() {
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("rt");
    let config_dir = tmp.path().join("cfg");
    let projects_dir = tmp.path().join("projects");

    let daemon = start_daemon(DaemonConfig {
        bind_addr: "127.0.0.1:0".parse().expect("loopback"),
        runtime_dir,
        config_dir: Some(config_dir.clone()),
        projects_dir: Some(projects_dir),
    })
    .await
    .expect("start daemon");

    let client = DaemonClient::from_discovery(daemon.discovery().clone());
    let (project_dir, _) = init_project_in_dir(
        &tmp.path().join("sec-import-studio"),
        "Security Import Studio",
        "2026-12-16T06:00:00Z",
    )
    .expect("init project");
    let _ = client
        .open_project(&project_dir, Some(&config_dir))
        .await
        .expect("open project");

    let src_img = tmp.path().join("valid_quad.png");
    fs::copy(fixture_quad_png(), &src_img).expect("copy fixture");

    let initial = client
        .import_media(&ImportMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            source_path: src_img.to_string_lossy().into_owned(),
            media_id: Some("media-existing".to_string()),
            asset_file_name: Some("existing.png".to_string()),
            is_ai_generated: false,
        })
        .await
        .expect("initial import");
    assert_eq!(initial.revision, 1);

    // 1. Localhost HTTP auth, Origin, and Host guardrails on POST /v1/projects/media/import
    let port = daemon.discovery().port;
    let token = daemon.discovery().token.clone();
    let body = serde_json::json!({
        "project_dir": project_dir.to_string_lossy(),
        "source_path": src_img.to_string_lossy(),
        "is_ai_generated": false,
    })
    .to_string();

    // Missing bearer token -> 401
    let status_no_auth = send_raw_http(
        port,
        &format!(
            "POST /v1/projects/media/import HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert_eq!(status_no_auth, 401);

    // Foreign Origin header -> 403
    let status_foreign_origin = send_raw_http(
        port,
        &format!(
            "POST /v1/projects/media/import HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert_eq!(status_foreign_origin, 403);

    // Invalid Host header (DNS rebinding) -> 403
    let status_bad_host = send_raw_http(
        port,
        &format!(
            "POST /v1/projects/media/import HTTP/1.1\r\nHost: evil.attacker.test:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert_eq!(status_bad_host, 403);

    // 2. Path traversal in source_path -> 400
    let traversal_err = client
        .import_media(&ImportMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            source_path: "/tmp/../etc/passwd".to_string(),
            media_id: None,
            asset_file_name: None,
            is_ai_generated: false,
        })
        .await
        .expect_err("traversal source_path must be rejected");
    assert!(matches!(
        traversal_err,
        zondad::DaemonError::HttpStatus { status: 400, .. }
    ));

    // 3. Relative source_path -> 400
    let relative_err = client
        .import_media(&ImportMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            source_path: "relative/quad.png".to_string(),
            media_id: None,
            asset_file_name: None,
            is_ai_generated: false,
        })
        .await
        .expect_err("relative source_path must be rejected");
    assert!(matches!(
        relative_err,
        zondad::DaemonError::HttpStatus { status: 400, .. }
    ));

    // 4. Symlink source_path -> 400 (rejected without copying or referencing symlink)
    #[cfg(unix)]
    {
        let symlink_path = tmp.path().join("symlink_quad.png");
        std::os::unix::fs::symlink(&src_img, &symlink_path).expect("create symlink");
        let symlink_err = client
            .import_media(&ImportMediaRequest {
                project_dir: project_dir.to_string_lossy().into_owned(),
                source_path: symlink_path.to_string_lossy().into_owned(),
                media_id: Some("media-symlink".to_string()),
                asset_file_name: None,
                is_ai_generated: false,
            })
            .await
            .expect_err("symlink source_path must be rejected");
        assert!(matches!(
            symlink_err,
            zondad::DaemonError::HttpStatus { status: 400, .. }
        ));
    }

    // 5. Duplicate media_id -> rejected cleanly with zero mutation
    let dup_err = client
        .import_media(&ImportMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            source_path: src_img.to_string_lossy().into_owned(),
            media_id: Some("media-existing".to_string()),
            asset_file_name: Some("dup.png".to_string()),
            is_ai_generated: false,
        })
        .await
        .expect_err("duplicate media_id must be rejected");
    assert!(matches!(dup_err, zondad::DaemonError::HttpStatus { .. }));

    let snap = client.snapshot(&project_dir).await.expect("snapshot");
    assert_eq!(snap.revision, 1);
    assert_eq!(snap.project.media.len(), 1);
    assert_eq!(snap.project.media.get("media-existing"), Some(&initial.media));

    // 6. Public apply_diff_ops rejects invalid SmartMediaAdded (duplicate ID) and SmartMediaRemoved (missing ID)
    let mut mirror_proj = snap.project.clone();
    assert!(
        zondad::apply_diff_ops(
            &mut mirror_proj,
            &[DiffOp::SmartMediaAdded {
                media: initial.media.clone(),
            }],
        )
        .is_err(),
        "apply_diff_ops must reject SmartMediaAdded for an existing media ID"
    );
    assert!(
        zondad::apply_diff_ops(
            &mut mirror_proj,
            &[DiffOp::SmartMediaRemoved {
                media_id: "media-does-not-exist".to_string(),
            }],
        )
        .is_err(),
        "apply_diff_ops must reject SmartMediaRemoved for a missing media ID"
    );

    daemon.shutdown().await.expect("shutdown daemon");
}
