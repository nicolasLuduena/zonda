use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;
use zonda_doc::{
    ASSETS_DIR_NAME, MAX_COPY_IMPORT_BYTES, MediaKind, MediaStorage, MissingMediaReason,
    SmartMedia, init_project_in_dir, resolve_smart_media_path, save_project_dir, sha256_file,
};
use zonda_media::{RelinkMatchKind, decode_frame_at};
use zonda_proto::DiffOp;
use zonda_time::Ticks;
use zondad::{
    ConsolidateMediaRequest, DaemonClient, DaemonConfig, DocumentMirror, MirrorSyncOutcome,
    RelinkMediaRequest, WsServerMessage, start_daemon,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/zondad sits two levels below repo root")
        .to_path_buf()
}

fn fixture_bt709_mp4() -> PathBuf {
    repo_root()
        .join("tests")
        .join("fixtures")
        .join("v1_bt709_quads.mp4")
}

fn write_large_valid_mp4(dst: &Path, target_min_bytes: u64) {
    let base = fs::read(fixture_bt709_mp4()).expect("read fixture mp4");
    let extra_needed = target_min_bytes.saturating_sub(base.len() as u64).max(16);
    let box_size = u32::try_from(extra_needed).expect("box size fits u32");

    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(dst)
        .expect("create large mp4");
    file.write_all(&base).expect("write base mp4");
    file.write_all(&box_size.to_be_bytes())
        .expect("write free box size");
    file.write_all(b"free").expect("write free box tag");
    let final_len = base.len() as u64 + u64::from(box_size);
    file.set_len(final_len).expect("extend valid free box");
    file.sync_all().expect("sync large mp4");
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

#[tokio::test]
async fn daemon_relink_and_consolidate_stream_diffs_to_mirror_and_support_undo_redo() {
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

    // Create project with an external PathReference > 25 MiB video.
    let (project_dir, mut project) = init_project_in_dir(
        &tmp.path().join("studio-proj"),
        "Daemon V5 Studio",
        "2026-12-15T10:00:00Z",
    )
    .expect("init project");

    let original_dir = tmp.path().join("external-a");
    let relocated_dir = tmp.path().join("external-b");
    fs::create_dir_all(&original_dir).expect("mkdir a");
    fs::create_dir_all(&relocated_dir).expect("mkdir b");

    let orig_video = original_dir.join("camera_a.mp4");
    write_large_valid_mp4(&orig_video, MAX_COPY_IMPORT_BYTES + 4096);
    let canonical_orig = fs::canonicalize(&orig_video).expect("canon orig");
    let sha_before = sha256_file(&canonical_orig).expect("sha before");
    let mtime_before = fs::metadata(&canonical_orig)
        .expect("meta before")
        .modified()
        .expect("mtime before");
    let size_before = fs::metadata(&canonical_orig).expect("meta").len();

    project.media.insert(
        "media-cam-a".to_string(),
        SmartMedia {
            id: "media-cam-a".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: canonical_orig.to_string_lossy().into_owned(),
            sha256: sha_before.clone(),
            size_bytes: size_before,
            width: 128,
            height: 96,
            duration: None,
        },
    );
    save_project_dir(&project_dir, &project).expect("save project");

    // Relocate and rename the external source file before opening via daemon.
    let moved_video = relocated_dir.join("camera_a_moved.mp4");
    fs::rename(&canonical_orig, &moved_video).expect("move video");

    // 1. Open project via zondad -> succeeds with zero panics and reports structured MissingMedia.
    let opened = client
        .open_project(&project_dir, Some(&config_dir))
        .await
        .expect("open project with missing media");
    assert_eq!(opened.missing_media.len(), 1);
    assert_eq!(opened.missing_media[0].media_id, "media-cam-a");
    assert_eq!(opened.missing_media[0].reason, MissingMediaReason::NotFound);
    assert_eq!(opened.missing_media[0].last_known_sha256, sha_before);
    assert_eq!(opened.missing_media[0].last_known_size_bytes, size_before);

    // Snapshot and media/status agree.
    let snap = client.snapshot(&project_dir).await.expect("snapshot");
    assert_eq!(snap.missing_media, opened.missing_media);
    let status = client
        .media_status(&project_dir)
        .await
        .expect("media status");
    assert_eq!(status.total_media, 1);
    assert_eq!(status.missing_media, opened.missing_media);

    // Connect a live WebSocket mirror to verify incremental DiffOp::SmartMediaUpdated delivery.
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

    // 2. Relink via search_dir (locates renamed file by SHA-256) and verify typed DiffOp.
    let relink_resp = client
        .relink_media(&RelinkMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            media_id: None,
            candidate_path: None,
            search_dir: Some(relocated_dir.to_string_lossy().into_owned()),
            require_checksum_match: true,
        })
        .await
        .expect("relink media");
    assert_eq!(relink_resp.revision, 1);
    assert!(relink_resp.missing_media.is_empty());
    assert_eq!(relink_resp.relinked.len(), 1);
    assert_eq!(relink_resp.relinked[0].match_kind, RelinkMatchKind::SearchSha256);
    assert!(relink_resp.relinked[0].checksum_matched);
    let relink_diff = relink_resp.diff.expect("relink diff");
    assert!(matches!(
        relink_diff.ops.as_slice(),
        [DiffOp::SmartMediaUpdated { .. }]
    ));

    // Mirror receives and applies the diff incrementally with zero resync!
    let ws_relink = ws.next_message().await.expect("ws diff").expect("ok diff");
    let outcome = mirror
        .apply_ws_message(&client, &ws_relink)
        .await
        .expect("apply relink diff");
    assert_eq!(outcome, Some(MirrorSyncOutcome::Applied { revision: 1 }));
    assert_eq!(
        mirror.project().media.get("media-cam-a"),
        Some(&relink_resp.relinked[0].media)
    );

    // 3. Undo and Redo relink cleanly through zondad + mirror.
    let undo_resp = client.undo(&project_dir).await.expect("undo relink");
    assert_eq!(undo_resp.revision, 2);
    let ws_undo = ws.next_message().await.expect("ws undo").expect("ok");
    let undo_outcome = mirror
        .apply_ws_message(&client, &ws_undo)
        .await
        .expect("apply undo");
    assert_eq!(
        undo_outcome,
        Some(MirrorSyncOutcome::Applied { revision: 2 })
    );
    assert_eq!(
        client
            .media_status(&project_dir)
            .await
            .expect("status after undo")
            .missing_media
            .len(),
        1
    );

    let redo_resp = client.redo(&project_dir).await.expect("redo relink");
    assert_eq!(redo_resp.revision, 3);
    let ws_redo = ws.next_message().await.expect("ws redo").expect("ok");
    let redo_outcome = mirror
        .apply_ws_message(&client, &ws_redo)
        .await
        .expect("apply redo");
    assert_eq!(
        redo_outcome,
        Some(MirrorSyncOutcome::Applied { revision: 3 })
    );
    assert!(
        client
            .media_status(&project_dir)
            .await
            .expect("status after redo")
            .missing_media
            .is_empty()
    );

    // 4. Consolidate Media Into Project via zondad -> updates to project-relative `assets/`.
    let consolidate_resp = client
        .consolidate_media(&ConsolidateMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            media_ids: Vec::new(),
        })
        .await
        .expect("consolidate media");
    assert_eq!(consolidate_resp.revision, 4);
    assert_eq!(consolidate_resp.consolidated.len(), 1);
    assert!(
        consolidate_resp.consolidated[0]
            .new_path
            .starts_with(&format!("{ASSETS_DIR_NAME}/"))
    );
    assert!(matches!(
        consolidate_resp.consolidated[0].storage,
        MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset
    ));
    let ws_cons = ws.next_message().await.expect("ws cons").expect("ok");
    let cons_outcome = mirror
        .apply_ws_message(&client, &ws_cons)
        .await
        .expect("apply cons");
    assert_eq!(
        cons_outcome,
        Some(MirrorSyncOutcome::Applied { revision: 4 })
    );
    assert_eq!(
        mirror.project().media.get("media-cam-a"),
        Some(&consolidate_resp.consolidated[0].media)
    );

    // Source file SHA-256 and mtime untouched throughout!
    assert_eq!(sha256_file(&moved_video).expect("sha after"), sha_before);
    assert_eq!(
        fs::metadata(&moved_video)
            .expect("meta after")
            .modified()
            .expect("mtime after"),
        mtime_before
    );

    // Delete original external file -> consolidated asset still resolves & decodes!
    fs::remove_file(&moved_video).expect("delete original");
    assert!(
        client
            .media_status(&project_dir)
            .await
            .expect("status after delete")
            .missing_media
            .is_empty()
    );
    let resolved = resolve_smart_media_path(&project_dir, &consolidate_resp.consolidated[0].media)
        .expect("resolve consolidated");
    let frame = decode_frame_at(&resolved, Ticks::ZERO).expect("decode consolidated");
    assert_eq!((frame.width, frame.height), (128, 96));

    // 5. Adversarial localhost security checks on `/v1/projects/media/*`:
    let port = daemon.discovery().port;
    let token = daemon.discovery().token.clone();
    let body = serde_json::json!({
        "project_dir": project_dir.to_string_lossy(),
    })
    .to_string();

    // Missing bearer token -> 401.
    let status_no_auth = send_raw_http(
        port,
        &format!(
            "POST /v1/projects/media/status HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert_eq!(status_no_auth, 401);

    // Foreign Origin header -> 403.
    let status_foreign_origin = send_raw_http(
        port,
        &format!(
            "POST /v1/projects/media/consolidate HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert_eq!(status_foreign_origin, 403);

    // Invalid Host header (DNS rebinding) -> 403.
    let status_bad_host = send_raw_http(
        port,
        &format!(
            "POST /v1/projects/media/relink HTTP/1.1\r\nHost: evil.attacker.test:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert_eq!(status_bad_host, 403);

    // Path traversal in candidate_path -> 400.
    let traversal_err = client
        .relink_media(&RelinkMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            media_id: Some("media-cam-a".to_string()),
            candidate_path: Some("/tmp/../etc/passwd".to_string()),
            search_dir: None,
            require_checksum_match: false,
        })
        .await
        .expect_err("traversal candidate_path must be rejected");
    assert!(matches!(
        traversal_err,
        zondad::DaemonError::HttpStatus { status: 400, .. }
    ));

    // Relative candidate_path and search_dir -> 400.
    let rel_candidate_err = client
        .relink_media(&RelinkMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            media_id: Some("media-cam-a".to_string()),
            candidate_path: Some("relative/clip.mp4".to_string()),
            search_dir: None,
            require_checksum_match: false,
        })
        .await
        .expect_err("relative candidate_path must be rejected");
    assert!(matches!(
        rel_candidate_err,
        zondad::DaemonError::HttpStatus { status: 400, .. }
    ));

    let rel_search_err = client
        .relink_media(&RelinkMediaRequest {
            project_dir: project_dir.to_string_lossy().into_owned(),
            media_id: None,
            candidate_path: None,
            search_dir: Some("relative/search".to_string()),
            require_checksum_match: false,
        })
        .await
        .expect_err("relative search_dir must be rejected");
    assert!(matches!(
        rel_search_err,
        zondad::DaemonError::HttpStatus { status: 400, .. }
    ));

    // Public apply_diff_ops rejects invalid SmartMediaUpdated (mismatched id or kind).
    let mut mirror_proj = mirror.project().clone();
    let current_media = mirror_proj
        .media
        .get("media-cam-a")
        .expect("current media")
        .clone();
    let mut bad_id_media = current_media.clone();
    bad_id_media.id = "media-other".to_string();
    assert!(
        zondad::apply_diff_ops(
            &mut mirror_proj,
            &[DiffOp::SmartMediaUpdated {
                old_media: current_media,
                new_media: bad_id_media,
            }],
        )
        .is_err(),
        "apply_diff_ops must reject SmartMediaUpdated with mismatched media IDs"
    );

    ws.close().await.expect("close ws");
    daemon.shutdown().await.expect("shutdown daemon");
}
