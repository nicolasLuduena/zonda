use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use image::GenericImageView;
use serde_json::Value;
use tempfile::TempDir;
use zonda_doc::{
    ASSETS_DIR_NAME, ColorRgba, Composition, CompositionKind, Deliverable, ExportFormat,
    MAX_COPY_IMPORT_BYTES, MediaKind, MediaStorage, MissingMedia, MissingMediaReason, Page,
    Project, SmartMedia, init_project_in_dir, load_project_dir, save_project_dir, sha256_file,
};
use zonda_media::{ImportOptions, RelinkMatchKind, smart_media_import};
use zonda_time::Ticks;
use zonda_ui::daemon::{
    BridgeCommand, BridgeEvent, DaemonBridge, DaemonConnection, DaemonPaths, MirrorSyncOutcome,
    ReadOnlyMirror, WsEvent,
};
use zonda_ui::i18n::{FluentArgs, I18nCatalog};
use zonda_ui::media::{
    MediaInputError, MediaStorageBadge, SmartMediaListItem, SmartMediaPanelState,
    count_linked_media, display_media_path, format_media_size, list_project_smart_media,
    media_item_element_key, media_kind_label_key, media_missing_badge_key,
    media_storage_badge_key, missing_media_reason_key, validate_media_input_path,
};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda-ui sits two levels below repo root")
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

fn ensure_bin(package: &str, bin_name: &str) -> PathBuf {
    if bin_name == "zondad"
        && let Ok(explicit) = std::env::var("ZONDA_DAEMON_BIN")
        && !explicit.is_empty()
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return p;
        }
    }

    let exe_name = if cfg!(windows) {
        format!("{bin_name}.exe")
    } else {
        bin_name.to_string()
    };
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
    let candidate = target_profile.join(&exe_name);
    if candidate.is_file() {
        return candidate;
    }

    let root = repo_root();
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "-p", package, "--bin", bin_name])
        .current_dir(&root);
    if target_profile.file_name().and_then(|n| n.to_str()) == Some("release") {
        cmd.arg("--release");
    }
    let out = cmd.output().expect("build workspace binary");
    assert!(
        out.status.success(),
        "building {bin_name} failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        candidate.is_file(),
        "expected built binary at {}",
        candidate.display()
    );
    candidate
}

struct PreparedSmartMediaFixture {
    project_dir: PathBuf,
    relocated_dir: PathBuf,
    relocated_video: PathBuf,
    relocated_sha: String,
    relocated_mtime: std::time::SystemTime,
    import_image: PathBuf,
    import_sha: String,
    import_mtime: std::time::SystemTime,
}

fn prepare_smart_media_project(
    root_tmp: &Path,
    project_dir: &Path,
    tag: &str,
) -> PreparedSmartMediaFixture {
    let (canonical_proj, mut project) =
        init_project_in_dir(project_dir, "Smart Media Studio", "2026-12-16T06:00:00Z")
            .expect("init smart media studio project");

    // Static composition & deliverable so the workspace canvas renders deterministically.
    project.compositions.insert(
        "comp-hero".to_string(),
        Composition {
            id: "comp-hero".to_string(),
            name: "Campaign Hero".to_string(),
            body: CompositionKind::Static {
                pages: vec![Page {
                    id: "page-1".to_string(),
                    name: "Slide 1".to_string(),
                    width: 640,
                    height: 480,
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
            name: "Campaign Hero".to_string(),
            composition_id: "comp-hero".to_string(),
            format: ExportFormat::Png,
            width: 640,
            height: 480,
            copy_docs: Vec::new(),
        },
    );

    // 1. CopiedAsset image imported into assets/
    let copied_media = smart_media_import(
        &canonical_proj,
        &fixture_quad_png(),
        "media-copied",
        ImportOptions {
            asset_file_name: Some("quad.png".to_string()),
            is_ai_generated: false,
        },
    )
    .expect("import copied image");
    assert_eq!(copied_media.storage, MediaStorage::CopiedAsset);
    project
        .media
        .insert(copied_media.id.clone(), copied_media);

    // 2. ReflinkedAsset video inside assets/ so all three storage mode badges render deterministically.
    let assets_dir = canonical_proj.join(ASSETS_DIR_NAME);
    fs::create_dir_all(&assets_dir).expect("mkdir assets");
    let reflinked_path = assets_dir.join("clip_cow.mp4");
    fs::copy(fixture_bt709_mp4(), &reflinked_path).expect("copy reflinked clip");
    let reflinked_sha = sha256_file(&reflinked_path).expect("reflinked sha");
    let reflinked_size = fs::metadata(&reflinked_path).expect("reflinked meta").len();
    project.media.insert(
        "media-reflinked".to_string(),
        SmartMedia {
            id: "media-reflinked".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::ReflinkedAsset,
            asset_path: format!("{ASSETS_DIR_NAME}/clip_cow.mp4"),
            sha256: reflinked_sha,
            size_bytes: reflinked_size,
            width: 128,
            height: 96,
            duration: Some(Ticks::from_seconds(1).expect("1s")),
        },
    );

    // 3. PathReference > 25 MiB video initially in external-a, then relocated to external-b before launch.
    let original_dir = root_tmp.join(format!("external-a-{tag}"));
    let relocated_dir = root_tmp.join(format!("external-b-{tag}"));
    fs::create_dir_all(&original_dir).expect("mkdir external-a");
    fs::create_dir_all(&relocated_dir).expect("mkdir external-b");

    let orig_video = original_dir.join("camera_a.mp4");
    write_large_valid_mp4(&orig_video, MAX_COPY_IMPORT_BYTES + 4096);
    let canonical_orig = fs::canonicalize(&orig_video).expect("canon orig video");
    let relocated_sha = sha256_file(&canonical_orig).expect("orig video sha");
    let orig_size = fs::metadata(&canonical_orig).expect("orig meta").len();

    project.media.insert(
        "media-linked-cam".to_string(),
        SmartMedia {
            id: "media-linked-cam".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: canonical_orig.to_string_lossy().into_owned(),
            sha256: relocated_sha.clone(),
            size_bytes: orig_size,
            width: 128,
            height: 96,
            duration: Some(Ticks::from_seconds(1).expect("1s")),
        },
    );

    save_project_dir(&canonical_proj, &project).expect("save smart media studio project");

    // Move and rename external file so media-linked-cam is MISSING at launch.
    let relocated_video = relocated_dir.join("camera_a_relocated.mp4");
    fs::rename(&canonical_orig, &relocated_video).expect("relocate external video");
    let relocated_mtime = fs::metadata(&relocated_video)
        .expect("relocated meta")
        .modified()
        .expect("relocated mtime");

    // Prepare fresh local image for Smart Media import trigger.
    let incoming_dir = root_tmp.join(format!("incoming-{tag}"));
    fs::create_dir_all(&incoming_dir).expect("mkdir incoming");
    let import_image = incoming_dir.join("import_me.png");
    fs::copy(fixture_quad_png(), &import_image).expect("copy import_me.png");
    let import_sha = sha256_file(&import_image).expect("import sha");
    let import_mtime = fs::metadata(&import_image)
        .expect("import meta")
        .modified()
        .expect("import mtime");

    PreparedSmartMediaFixture {
        project_dir: canonical_proj,
        relocated_dir,
        relocated_video,
        relocated_sha,
        relocated_mtime,
        import_image,
        import_sha,
        import_mtime,
    }
}

fn find_element<'a>(tree: &'a Value, key: &str) -> Option<&'a Value> {
    tree.get("elements")
        .and_then(Value::as_array)?
        .iter()
        .find(|el| el.get("key").and_then(Value::as_str) == Some(key))
}

fn element_keys_with_prefix(tree: &Value, prefix: &str) -> Vec<String> {
    tree.get("elements")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|el| el.get("key").and_then(Value::as_str))
                .filter(|k| k.starts_with(prefix))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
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

fn rect_contains(outer: [f64; 4], inner: [f64; 4]) -> bool {
    inner[2] > 0.0
        && inner[3] > 0.0
        && inner[0] >= outer[0] - 1.0
        && inner[1] >= outer[1] - 1.0
        && (inner[0] + inner[2]) <= (outer[0] + outer[2]) + 1.0
        && (inner[1] + inner[3]) <= (outer[1] + outer[3]) + 1.0
}

fn element_visible_text(tree: &Value, key: &str) -> String {
    let el = find_element(tree, key)
        .unwrap_or_else(|| panic!("expected element with key `{key}` in tree JSON"));
    if let Some(t) = el.get("text").and_then(Value::as_str)
        && !t.is_empty()
    {
        return t.to_string();
    }
    if let Some(label) = el.get("label").and_then(Value::as_str)
        && !label.is_empty()
    {
        return label.to_string();
    }
    let outer = element_rect(tree, key);
    let mut parts = Vec::new();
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
                parts.push(t);
            }
        }
    }
    parts.join(" ")
}

fn collect_tree_strings(node: &Value, texts: &mut Vec<String>) {
    match node {
        Value::String(s) => texts.push(s.clone()),
        Value::Array(arr) => {
            for item in arr {
                collect_tree_strings(item, texts);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if matches!(k.as_str(), "text" | "label" | "help" | "value" | "name")
                    && let Some(s) = v.as_str()
                {
                    texts.push(s.to_string());
                } else {
                    collect_tree_strings(v, texts);
                }
            }
        }
        _ => {}
    }
}

fn compute_psnr_and_max_delta(a: &image::DynamicImage, b: &image::DynamicImage) -> (f64, u8) {
    assert_eq!(
        a.dimensions(),
        b.dimensions(),
        "snapshot dimensions must match golden"
    );
    let a_rgba = a.to_rgba8();
    let b_rgba = b.to_rgba8();
    let mut max_delta: u8 = 0;
    let mut sum_sq: f64 = 0.0;
    let total_channels = (a_rgba.width() as f64) * (a_rgba.height() as f64) * 4.0;

    for (pa, pb) in a_rgba.pixels().zip(b_rgba.pixels()) {
        for c in 0..4 {
            let d = pa[c].abs_diff(pb[c]);
            if d > max_delta {
                max_delta = d;
            }
            sum_sq += f64::from(d) * f64::from(d);
        }
    }

    if sum_sq == 0.0 {
        return (f64::INFINITY, 0);
    }
    let mse = sum_sq / total_channels;
    let psnr = 10.0 * ((255.0_f64 * 255.0_f64) / mse).log10();
    (psnr, max_delta)
}

fn parse_over_budget_frames(stderr: &str) -> Option<(usize, usize)> {
    for line in stderr.lines() {
        if let Some(rest) = line.split("over budget ").nth(1) {
            let mut parts = rest.split_whitespace();
            let over: usize = parts.next()?.parse().ok()?;
            let _of = parts.next()?;
            let total: usize = parts.next()?.parse().ok()?;
            return Some((over, total));
        }
    }
    None
}

fn should_enforce_120hz_frame_budget() -> bool {
    let skip_gate = std::env::var("ZONDA_SKIP_FRAME_BUDGET_GATE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let is_ci_tier = std::env::var("ZONDA_UI_HEADLESS_TIER")
        .map(|v| v.eq_ignore_ascii_case("ci"))
        .unwrap_or(false);
    !skip_gate && !is_ci_tier && !cfg!(debug_assertions)
}

fn should_update_goldens() -> bool {
    std::env::var("ZONDA_UPDATE_GOLDENS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn shutdown_test_daemon(runtime_dir: &Path) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt for cleanup");
    rt.block_on(async {
        if let Ok(conn) = DaemonConnection::connect_existing(runtime_dir).await {
            let _ = conn.shutdown().await;
        }
    });
}

fn read_verified_tree(path: &Path) -> Value {
    let v: Value = serde_json::from_str(
        &fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())),
    )
    .expect("parse tree json");
    assert_eq!(
        v["warnings"],
        Value::Array(vec![]),
        "tree {} must have zero warnings, got: {}",
        path.display(),
        v["warnings"]
    );
    v
}

#[test]
fn adversarial_layer_firewall_smart_media_module_and_ui_isolation() {
    let root = repo_root();

    let media_rs = fs::read_to_string(root.join("crates/zonda-ui/src/media.rs"))
        .expect("read crates/zonda-ui/src/media.rs");
    for forbidden in ["use rune", "rune::", "zonda_engine", "zondad"] {
        assert!(
            !media_rs.contains(forbidden),
            "media.rs must remain pure and never reference `{forbidden}`"
        );
    }
    for name in ["Language", "Locale", "Lang"] {
        let forbidden = format!("enum {name}");
        assert!(
            !media_rs.contains(&forbidden),
            "media.rs must not hardcode `{forbidden}`"
        );
    }

    let ui_cargo = fs::read_to_string(root.join("crates/zonda-ui/Cargo.toml"))
        .expect("read crates/zonda-ui/Cargo.toml");
    let dep_lines: Vec<&str> = ui_cargo
        .lines()
        .skip_while(|line| !line.trim_start().starts_with("[dependencies]"))
        .take_while(|line| !line.trim_start().starts_with("[dev-dependencies]"))
        .collect();
    for forbidden in ["zonda-engine", "zondad"] {
        assert!(
            !dep_lines
                .iter()
                .any(|line| line.trim_start().starts_with(forbidden)),
            "zonda-ui [dependencies] must never depend on `{forbidden}`"
        );
    }

    for crate_name in ["zonda-doc", "zonda-proto"] {
        let cargo_toml =
            fs::read_to_string(root.join("crates").join(crate_name).join("Cargo.toml"))
                .expect("read Cargo.toml");
        assert!(
            !cargo_toml.contains("rune"),
            "{crate_name}/Cargo.toml must have zero rune dependencies"
        );
    }
}

#[test]
fn smart_media_model_badges_listing_paths_keys_input_validation_and_state_contracts() {
    // 1. Storage mode badges & Fluent label keys
    assert_eq!(
        MediaStorageBadge::from_storage(MediaStorage::CopiedAsset),
        MediaStorageBadge::Copied
    );
    assert_eq!(MediaStorageBadge::Copied.label_key(), "media-storage-copied");
    assert_eq!(
        MediaStorageBadge::from_storage(MediaStorage::ReflinkedAsset),
        MediaStorageBadge::Reflinked
    );
    assert_eq!(
        MediaStorageBadge::Reflinked.label_key(),
        "media-storage-reflinked"
    );
    assert_eq!(
        MediaStorageBadge::from_storage(MediaStorage::PathReference),
        MediaStorageBadge::Linked
    );
    assert_eq!(MediaStorageBadge::Linked.label_key(), "media-storage-linked");

    // 2. Media kind & MissingMediaReason Fluent keys
    assert_eq!(media_kind_label_key(MediaKind::Image), "media-kind-image");
    assert_eq!(media_kind_label_key(MediaKind::Video), "media-kind-video");
    assert_eq!(media_kind_label_key(MediaKind::Audio), "media-kind-audio");

    assert_eq!(
        missing_media_reason_key(MissingMediaReason::NotFound),
        "media-missing-reason-not-found"
    );
    assert_eq!(
        missing_media_reason_key(MissingMediaReason::UnsafePath),
        "media-missing-reason-unsafe-path"
    );
    assert_eq!(
        missing_media_reason_key(MissingMediaReason::NotAFile),
        "media-missing-reason-not-a-file"
    );
    assert_eq!(
        missing_media_reason_key(MissingMediaReason::Unreadable),
        "media-missing-reason-unreadable"
    );

    // 3. Deterministic Smart Media listing, missing reason join, and linked counter
    let mut project = Project::new("Media Model Test", "2026-12-16T06:00:00Z").expect("project");
    assert!(list_project_smart_media(&project, &[]).is_empty());
    assert_eq!(count_linked_media(&project), 0);

    project.media.insert(
        "media-z-linked".to_string(),
        SmartMedia {
            id: "media-z-linked".to_string(),
            kind: MediaKind::Video,
            storage: MediaStorage::PathReference,
            asset_path: "/Volumes/Studio/camera_z.mp4".to_string(),
            sha256: "b".repeat(64),
            size_bytes: 30 * 1024 * 1024,
            width: 1920,
            height: 1080,
            duration: Some(Ticks::from_seconds(10).expect("10s")),
        },
    );
    project.media.insert(
        "media-a-copied".to_string(),
        SmartMedia {
            id: "media-a-copied".to_string(),
            kind: MediaKind::Image,
            storage: MediaStorage::CopiedAsset,
            asset_path: "assets/poster.png".to_string(),
            sha256: "a".repeat(64),
            size_bytes: 2048,
            width: 800,
            height: 600,
            duration: None,
        },
    );
    project.media.insert(
        "media-m-reflinked".to_string(),
        SmartMedia {
            id: "media-m-reflinked".to_string(),
            kind: MediaKind::Audio,
            storage: MediaStorage::ReflinkedAsset,
            asset_path: "assets/voiceover.wav".to_string(),
            sha256: "c".repeat(64),
            size_bytes: 512,
            width: 0,
            height: 0,
            duration: Some(Ticks::from_seconds(4).expect("4s")),
        },
    );

    let missing = vec![MissingMedia {
        media_id: "media-z-linked".to_string(),
        kind: MediaKind::Video,
        storage: MediaStorage::PathReference,
        expected_path: "/Volumes/Studio/camera_z.mp4".to_string(),
        last_known_sha256: "b".repeat(64),
        last_known_size_bytes: 30 * 1024 * 1024,
        reason: MissingMediaReason::NotFound,
    }];

    assert_eq!(count_linked_media(&project), 1);

    let items: Vec<SmartMediaListItem> = list_project_smart_media(&project, &missing);
    assert_eq!(items.len(), 3);
    let ids: Vec<&str> = items.iter().map(|it| it.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["media-a-copied", "media-m-reflinked", "media-z-linked"],
        "Smart Media list must be deterministically sorted by id"
    );

    assert_eq!(items[0].display_name, "poster.png");
    assert_eq!(items[0].kind, MediaKind::Image);
    assert_eq!(items[0].storage, MediaStorage::CopiedAsset);
    assert_eq!(items[0].storage_badge, MediaStorageBadge::Copied);
    assert_eq!(items[0].asset_path, "assets/poster.png");
    assert_eq!(items[0].size_bytes, 2048);
    assert_eq!((items[0].width, items[0].height), (800, 600));
    assert_eq!(items[0].missing_reason, None);

    assert_eq!(items[1].display_name, "voiceover.wav");
    assert_eq!(items[1].kind, MediaKind::Audio);
    assert_eq!(items[1].storage, MediaStorage::ReflinkedAsset);
    assert_eq!(items[1].storage_badge, MediaStorageBadge::Reflinked);
    assert_eq!(items[1].missing_reason, None);

    assert_eq!(items[2].display_name, "camera_z.mp4");
    assert_eq!(items[2].kind, MediaKind::Video);
    assert_eq!(items[2].storage, MediaStorage::PathReference);
    assert_eq!(items[2].storage_badge, MediaStorageBadge::Linked);
    assert_eq!(items[2].missing_reason, Some(MissingMediaReason::NotFound));

    // 4. Size & deterministic headless path formatting
    assert_eq!(format_media_size(512), "512 B");
    assert_eq!(format_media_size(1536), "1.5 KB");
    assert_eq!(format_media_size(26 * 1024 * 1024), "26.0 MB");

    assert_eq!(
        display_media_path("assets/poster.png", MediaStorage::CopiedAsset, true),
        "assets/poster.png"
    );
    assert_eq!(
        display_media_path("assets/clip.mp4", MediaStorage::ReflinkedAsset, true),
        "assets/clip.mp4"
    );
    let ext_a = "/tmp/.tmpEphemeralA/external-a/camera_a.mp4";
    let ext_b = "/var/tmp/.tmpEphemeralB/external-a/camera_a.mp4";
    assert_eq!(
        display_media_path(ext_a, MediaStorage::PathReference, false),
        ext_a
    );
    let shown_a = display_media_path(ext_a, MediaStorage::PathReference, true);
    let shown_b = display_media_path(ext_b, MediaStorage::PathReference, true);
    assert!(
        !shown_a.contains(".tmpEphemeralA"),
        "headless path display must strip ephemeral temp prefix, got `{shown_a}`"
    );
    assert!(
        shown_a.ends_with("camera_a.mp4"),
        "headless path display must retain media filename, got `{shown_a}`"
    );
    assert_eq!(
        shown_a, shown_b,
        "headless path display must be deterministic across ephemeral temp directories"
    );

    // 5. Element keys & sanitization
    assert_eq!(
        media_item_element_key("media-linked-cam"),
        "media-item-media-linked-cam"
    );
    assert_eq!(
        media_storage_badge_key("media-linked-cam"),
        "media-storage-badge-media-linked-cam"
    );
    assert_eq!(
        media_missing_badge_key("media-linked-cam"),
        "media-missing-badge-media-linked-cam"
    );
    assert_eq!(
        media_item_element_key("cam:01/take 2"),
        "media-item-cam-01-take-2"
    );

    // 6. Client-side input path validation & MediaInputError keys
    assert_eq!(MediaInputError::EmptyPath.label_key(), "media-err-empty-path");
    assert_eq!(
        MediaInputError::ContainsNul.label_key(),
        "media-err-nul-byte"
    );
    assert_eq!(
        MediaInputError::NotAbsolute.label_key(),
        "media-err-not-absolute"
    );
    assert_eq!(
        MediaInputError::PathTraversal.label_key(),
        "media-err-path-traversal"
    );

    assert_eq!(validate_media_input_path(""), Err(MediaInputError::EmptyPath));
    assert_eq!(
        validate_media_input_path("   \t\n "),
        Err(MediaInputError::EmptyPath)
    );
    assert_eq!(
        validate_media_input_path("/tmp/bad\0file.png"),
        Err(MediaInputError::ContainsNul)
    );
    assert_eq!(
        validate_media_input_path("relative/media.png"),
        Err(MediaInputError::NotAbsolute)
    );
    assert_eq!(
        validate_media_input_path("/tmp/../etc/passwd"),
        Err(MediaInputError::PathTraversal)
    );
    assert_eq!(
        validate_media_input_path("  /tmp/studio/quad.png  "),
        Ok(PathBuf::from("/tmp/studio/quad.png"))
    );

    // 7. SmartMediaPanelState lifecycle
    let mut state = SmartMediaPanelState::new();
    assert_eq!(state.notice(), None);
    assert_eq!(state.error(), None);
    assert!(!state.busy());

    state.set_busy(true);
    state.set_notice(Some("Imported quad.png".to_string()));
    state.set_error(Some("Relink failed".to_string()));
    assert!(state.busy());
    assert_eq!(state.notice(), Some("Imported quad.png"));
    assert_eq!(state.error(), Some("Relink failed"));

    state.reset();
    assert_eq!(state.notice(), None);
    assert_eq!(state.error(), None);
    assert!(!state.busy());
}

#[test]
fn fluent_smart_media_sidebar_keys_localized_in_en_es_and_bcp47_fallback() {
    let mut catalog = I18nCatalog::bundled().expect("load bundled Fluent catalogs");

    // Plain keys that must localize distinctly between `en` and `es`
    let distinct_plain_keys = [
        "media-storage-copied",
        "media-storage-linked",
        "media-kind-image",
        "media-missing-reason-not-found",
        "media-missing-reason-unsafe-path",
        "media-missing-reason-not-a-file",
        "media-missing-reason-unreadable",
        "media-import-path-placeholder",
        "media-import-button",
        "media-import-tooltip",
        "media-empty-hint",
        "media-missing-banner-title",
        "media-missing-banner-subtitle",
        "media-missing-item-badge",
        "media-relink-path-placeholder",
        "media-relink-button",
        "media-relink-tooltip",
        "media-consolidate-button",
        "media-consolidate-tooltip",
        "media-relink-none-notice",
        "media-consolidate-already-local-notice",
        "media-err-empty-path",
        "media-err-nul-byte",
        "media-err-not-absolute",
        "media-err-path-traversal",
    ];
    // Keys that may legitimately share cognates in `en` and `es` (e.g., "Audio", "Video", "Reflink")
    let cognate_allowed_plain_keys = [
        "media-storage-reflinked",
        "media-kind-video",
        "media-kind-audio",
    ];

    let mut en_distinct = Vec::new();
    for key in distinct_plain_keys
        .iter()
        .chain(cognate_allowed_plain_keys.iter())
    {
        let en = catalog.lookup_for("en", key, None);
        let es = catalog.lookup_for("es", key, None);
        assert!(
            !en.is_empty() && en != *key,
            "missing en translation for Fluent key `{key}`"
        );
        assert!(
            !es.is_empty() && es != *key,
            "missing es translation for Fluent key `{key}`"
        );
        assert!(
            !en.contains('\u{2068}') && !en.contains('\u{2069}'),
            "en key `{key}` leaked bidi isolates: {en:?}"
        );
        assert!(
            !es.contains('\u{2068}') && !es.contains('\u{2069}'),
            "es key `{key}` leaked bidi isolates: {es:?}"
        );
        if distinct_plain_keys.contains(key) {
            assert_ne!(
                en, es,
                "Fluent key `{key}` must localize distinctly between en (`{en}`) and es (`{es}`)"
            );
            en_distinct.push((*key, en));
        }
    }

    // Parameterized keys with `count`, `name`, or `reason`
    let mut count_args = FluentArgs::new();
    count_args.set("count", 2_i64);
    for key in [
        "media-missing-banner-count",
        "media-missing-pill-badge",
        "media-relink-success-notice",
        "media-consolidate-success-notice",
    ] {
        let en = catalog.lookup_for("en", key, Some(&count_args));
        let es = catalog.lookup_for("es", key, Some(&count_args));
        assert!(
            en != key && en.contains('2') && !en.contains('\u{2068}') && !en.contains('\u{2069}'),
            "invalid en parameterized key `{key}`: {en:?}"
        );
        assert!(
            es != key && es.contains('2') && !es.contains('\u{2068}') && !es.contains('\u{2069}'),
            "invalid es parameterized key `{key}`: {es:?}"
        );
        assert_ne!(
            en, es,
            "parameterized key `{key}` must localize distinctly between en and es"
        );
    }

    let mut name_args = FluentArgs::new();
    name_args.set("name", "quad.png");
    let en_imp = catalog.lookup_for("en", "media-import-success-notice", Some(&name_args));
    let es_imp = catalog.lookup_for("es", "media-import-success-notice", Some(&name_args));
    assert!(en_imp != "media-import-success-notice" && en_imp.contains("quad.png"));
    assert!(es_imp != "media-import-success-notice" && es_imp.contains("quad.png"));
    assert!(!en_imp.contains('\u{2068}') && !en_imp.contains('\u{2069}'));
    assert!(!es_imp.contains('\u{2068}') && !es_imp.contains('\u{2069}'));
    assert_ne!(en_imp, es_imp);

    let mut reason_args = FluentArgs::new();
    reason_args.set("reason", "file not found");
    for key in [
        "media-import-failed",
        "media-relink-failed",
        "media-consolidate-failed",
        "media-status-failed",
    ] {
        let en = catalog.lookup_for("en", key, Some(&reason_args));
        let es = catalog.lookup_for("es", key, Some(&reason_args));
        assert!(
            en != key
                && en.contains("file not found")
                && !en.contains('\u{2068}')
                && !en.contains('\u{2069}'),
            "invalid en failure key `{key}`: {en:?}"
        );
        assert!(
            es != key
                && es.contains("file not found")
                && !es.contains('\u{2068}')
                && !es.contains('\u{2069}'),
            "invalid es failure key `{key}`: {es:?}"
        );
        assert_ne!(
            en, es,
            "failure key `{key}` must localize distinctly between en and es"
        );
    }

    // Generic BCP-47 fallback: es-AR -> es, fr-FR -> en
    assert_eq!(catalog.set_locale("es-AR").expect("set es-AR"), "es");
    assert_eq!(
        catalog.lookup("media-relink-button"),
        catalog.lookup_for("es", "media-relink-button", None)
    );
    assert_eq!(catalog.set_locale("fr-FR").expect("set fr-FR"), "en");
    assert_eq!(
        catalog.lookup("media-relink-button"),
        en_distinct
            .iter()
            .find(|(k, _)| *k == "media-relink-button")
            .expect("en media-relink-button")
            .1
    );
}

#[tokio::test]
async fn daemon_connection_mirror_and_bridge_media_import_relink_consolidate_live_ws_sync() {
    let zondad_bin = ensure_bin("zondad", "zondad");
    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");

    let paths = DaemonPaths {
        runtime_dir: runtime_dir.clone(),
        config_dir: config_dir.clone(),
        projects_dir: projects_dir.clone(),
        daemon_bin_override: Some(zondad_bin),
    };

    // Part A: Direct DaemonConnection + ReadOnlyMirror live WebSocket reconciliation
    let fix_a = prepare_smart_media_project(tmp.path(), &projects_dir.join("MediaConnProj"), "a");
    let conn = DaemonConnection::connect_or_spawn(&paths)
        .await
        .expect("connect_or_spawn zondad");

    let opened = conn
        .open_project(&fix_a.project_dir, Some(&config_dir))
        .await
        .expect("open project");
    assert_eq!(opened.missing_media.len(), 1);
    assert_eq!(opened.missing_media[0].media_id, "media-linked-cam");

    let status_before = conn
        .media_status(&fix_a.project_dir)
        .await
        .expect("media status");
    assert_eq!(status_before.total_media, 3);
    assert_eq!(status_before.missing_media.len(), 1);

    let mut mirror = ReadOnlyMirror::baseline(&conn, &fix_a.project_dir)
        .await
        .expect("baseline mirror");
    assert_eq!(mirror.revision(), 0);
    assert_eq!(mirror.missing_media().len(), 1);
    assert_eq!(mirror.missing_media()[0].media_id, "media-linked-cam");

    let mut ws = conn
        .connect_ws(Some(&fix_a.project_dir))
        .await
        .expect("connect ws");
    let hello = ws.next_event().await.expect("ws open").expect("hello");
    assert!(matches!(hello, WsEvent::Hello { .. }));

    // Client-side adversarial path traversal rejection before hitting zondad
    assert!(
        conn.import_media(
            &fix_a.project_dir,
            Path::new("/tmp/../etc/passwd"),
            None,
            None,
            false,
        )
        .await
        .is_err(),
        "DaemonConnection::import_media must reject path traversal"
    );
    assert!(
        conn.import_media(
            &fix_a.project_dir,
            Path::new("relative/quad.png"),
            None,
            None,
            false,
        )
        .await
        .is_err(),
        "DaemonConnection::import_media must reject relative source_path"
    );
    assert!(
        conn.relink_media(
            &fix_a.project_dir,
            None,
            None,
            Some(Path::new("/tmp/../etc")),
            true,
        )
        .await
        .is_err(),
        "DaemonConnection::relink_media must reject path traversal in search_dir"
    );

    // 1. import_media via DaemonConnection -> live WS diff applied incrementally
    let imp_resp = conn
        .import_media(&fix_a.project_dir, &fix_a.import_image, None, None, false)
        .await
        .expect("import_media");
    assert_eq!(imp_resp.base_revision, 0);
    assert_eq!(imp_resp.revision, 1);
    assert_eq!(imp_resp.media.storage, MediaStorage::CopiedAsset);
    assert_eq!(imp_resp.missing_media.len(), 1);

    let ws_imp = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws imp timeout")
        .expect("ws active")
        .expect("ws imp decode");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_imp)
            .await
            .expect("reconcile import diff"),
        Some(MirrorSyncOutcome::Applied { revision: 1 })
    );
    assert!(mirror.project().media.contains_key(&imp_resp.media.id));
    assert_eq!(
        sha256_file(&fix_a.import_image).expect("import sha after"),
        fix_a.import_sha
    );
    assert_eq!(
        fs::metadata(&fix_a.import_image)
            .expect("import meta after")
            .modified()
            .expect("import mtime after"),
        fix_a.import_mtime
    );

    // 2. relink_media via DaemonConnection -> live WS diff applied incrementally
    let relink_resp = conn
        .relink_media(
            &fix_a.project_dir,
            None,
            None,
            Some(&fix_a.relocated_dir),
            true,
        )
        .await
        .expect("relink_media");
    assert_eq!(relink_resp.revision, 2);
    assert!(relink_resp.missing_media.is_empty());
    assert_eq!(relink_resp.relinked.len(), 1);
    assert_eq!(relink_resp.relinked[0].match_kind, RelinkMatchKind::SearchSha256);

    let ws_relink = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws relink timeout")
        .expect("ws active")
        .expect("ws relink decode");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_relink)
            .await
            .expect("reconcile relink diff"),
        Some(MirrorSyncOutcome::Applied { revision: 2 })
    );
    assert!(
        conn.media_status(&fix_a.project_dir)
            .await
            .expect("media status after relink")
            .missing_media
            .is_empty()
    );

    // 3. consolidate_media via DaemonConnection -> live WS diff applied incrementally
    let cons_resp = conn
        .consolidate_media(&fix_a.project_dir, &[])
        .await
        .expect("consolidate_media");
    assert_eq!(cons_resp.revision, 3);
    assert_eq!(cons_resp.consolidated.len(), 1);
    assert!(matches!(
        cons_resp.consolidated[0].storage,
        MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset
    ));
    let ws_cons = tokio::time::timeout(Duration::from_secs(3), ws.next_event())
        .await
        .expect("ws cons timeout")
        .expect("ws active")
        .expect("ws cons decode");
    assert_eq!(
        mirror
            .reconcile_ws_event_detailed(&conn, &ws_cons)
            .await
            .expect("reconcile consolidate diff"),
        Some(MirrorSyncOutcome::Applied { revision: 3 })
    );
    assert!(matches!(
        mirror.project().media["media-linked-cam"].storage,
        MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset
    ));
    assert_eq!(
        sha256_file(&fix_a.relocated_video).expect("relocated sha after"),
        fix_a.relocated_sha
    );
    assert_eq!(
        fs::metadata(&fix_a.relocated_video)
            .expect("relocated meta after")
            .modified()
            .expect("relocated mtime after"),
        fix_a.relocated_mtime
    );
    let _ = ws.close().await;

    // Part B: DaemonBridge ImportMedia -> RelinkMissingMedia -> ConsolidateMedia
    let fix_b =
        prepare_smart_media_project(tmp.path(), &projects_dir.join("MediaBridgeProj"), "b");
    let (bridge, initial_ev) = DaemonBridge::start(
        paths.clone(),
        Some(fix_b.project_dir.clone()),
        Duration::from_secs(5),
    );
    match initial_ev {
        Some(BridgeEvent::Connected {
            active_mirror: Some(m),
            ws_live: true,
            ..
        }) => {
            assert_eq!(m.missing_media().len(), 1);
            assert_eq!(m.missing_media()[0].media_id, "media-linked-cam");
        }
        other => panic!("expected BridgeEvent::Connected with missing_media, got: {other:?}"),
    }

    let imp_ev = bridge
        .send_blocking(
            BridgeCommand::ImportMedia {
                project_dir: fix_b.project_dir.clone(),
                source_path: fix_b.import_image.clone(),
            },
            Duration::from_secs(5),
        )
        .expect("ImportMedia bridge reply");
    match imp_ev {
        BridgeEvent::MediaImported { mirror, media, .. } => {
            assert_eq!(media.storage, MediaStorage::CopiedAsset);
            assert!(mirror.project().media.contains_key(&media.id));
            assert_eq!(mirror.missing_media().len(), 1);
        }
        other => panic!("expected BridgeEvent::MediaImported, got: {other:?}"),
    }

    let relink_ev = bridge
        .send_blocking(
            BridgeCommand::RelinkMissingMedia {
                project_dir: fix_b.project_dir.clone(),
                search_dir: fix_b.relocated_dir.clone(),
                require_checksum_match: true,
            },
            Duration::from_secs(5),
        )
        .expect("RelinkMissingMedia bridge reply");
    match relink_ev {
        BridgeEvent::MediaRelinked {
            mirror,
            relinked_count,
            remaining_missing_count,
            ..
        } => {
            assert_eq!(relinked_count, 1);
            assert_eq!(remaining_missing_count, 0);
            assert!(mirror.missing_media().is_empty());
        }
        other => panic!("expected BridgeEvent::MediaRelinked, got: {other:?}"),
    }

    let cons_ev = bridge
        .send_blocking(
            BridgeCommand::ConsolidateMedia {
                project_dir: fix_b.project_dir.clone(),
                media_ids: Vec::new(),
            },
            Duration::from_secs(5),
        )
        .expect("ConsolidateMedia bridge reply");
    match cons_ev {
        BridgeEvent::MediaConsolidated {
            mirror,
            consolidated_count,
            ..
        } => {
            assert_eq!(consolidated_count, 1);
            assert!(matches!(
                mirror.project().media["media-linked-cam"].storage,
                MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset
            ));
        }
        other => panic!("expected BridgeEvent::MediaConsolidated, got: {other:?}"),
    }

    conn.shutdown().await.expect("shutdown test daemon");
}

#[test]
fn headless_rune_smart_media_sidebar_missing_relink_consolidate_en_es_and_goldens_e2e() {
    let ui_bin = PathBuf::from(env!("CARGO_BIN_EXE_zonda-ui"));
    let zondad_bin = ensure_bin("zondad", "zondad");
    let root = repo_root();

    let tmp = TempDir::new().expect("tempdir");
    let runtime_dir = tmp.path().join("runtime");
    let config_dir = tmp.path().join("config");
    let projects_dir = tmp.path().join("ZondaProjects");
    fs::create_dir_all(&runtime_dir).expect("mkdir runtime");
    fs::create_dir_all(&config_dir).expect("mkdir config");
    fs::create_dir_all(&projects_dir).expect("mkdir projects");

    let fix = prepare_smart_media_project(
        tmp.path(),
        &projects_dir.join("SmartMediaStudio"),
        "headless",
    );

    let open_media_script = tmp.path().join("u3c_open_media.json");
    fs::write(
        &open_media_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "projects-switcher-trigger", "hold": 0.02},
            {"t": 0.10, "type": "tap", "key": "resource-slot-media", "hold": 0.02}
        ]"#,
    )
    .expect("write open media script");

    let catalog_en = I18nCatalog::bundled().expect("bundled en catalog");
    let mut catalog_es = I18nCatalog::bundled().expect("bundled es catalog");
    catalog_es.set_locale("es").expect("set es");

    // --- Run 1: Missing Media banner state in English (`en`) ---
    let en_snap = tmp.path().join("u3c_smart_media_missing_en.png");
    let en_tree_path = tmp.path().join("u3c_smart_media_missing_en.json");
    let en_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            open_media_script.to_str().expect("open script"),
            "--snap",
            en_snap.to_str().expect("en snap"),
            "--tree",
            en_tree_path.to_str().expect("en tree"),
            "--fps",
            "120",
            "--at",
            "0.22",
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
            fix.project_dir.to_str().expect("project"),
            "--deliverable",
            "deliv-hero",
            "--layout",
            "chat-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui smart media missing en");
    let en_stderr = String::from_utf8_lossy(&en_out.stderr);
    assert!(
        en_out.status.success(),
        "zonda-ui smart media missing en failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&en_out.stdout),
        en_stderr
    );

    let en_tree = read_verified_tree(&en_tree_path);
    for expected_key in [
        "pane-slot-resources",
        "resource-slot-media",
        "smart-media-sidebar-panel",
        "smart-media-list",
        "media-import-path-input",
        "btn-media-import",
        "missing-media-banner",
        "media-relink-path-input",
        "btn-media-relink",
        "btn-media-consolidate",
        "media-item-media-copied",
        "media-storage-badge-media-copied",
        "media-item-media-reflinked",
        "media-storage-badge-media-reflinked",
        "media-item-media-linked-cam",
        "media-storage-badge-media-linked-cam",
        "media-missing-badge-media-linked-cam",
    ] {
        assert!(
            find_element(&en_tree, expected_key).is_some(),
            "expected key `{expected_key}` in EN Smart Media sidebar tree"
        );
    }

    // All three storage badges localized in English (`Copied`, `Reflinked`, `Linked`)
    assert_eq!(
        element_visible_text(&en_tree, "media-storage-badge-media-copied"),
        catalog_en.lookup("media-storage-copied")
    );
    assert_eq!(
        element_visible_text(&en_tree, "media-storage-badge-media-reflinked"),
        catalog_en.lookup("media-storage-reflinked")
    );
    assert_eq!(
        element_visible_text(&en_tree, "media-storage-badge-media-linked-cam"),
        catalog_en.lookup("media-storage-linked")
    );

    // Geometric containment inside Left Resources sidebar
    let resources_rect = element_rect(&en_tree, "pane-slot-resources");
    for contained_key in [
        "smart-media-sidebar-panel",
        "missing-media-banner",
        "btn-media-relink",
        "btn-media-consolidate",
        "btn-media-import",
    ] {
        assert!(
            rect_contains(resources_rect, element_rect(&en_tree, contained_key)),
            "element `{contained_key}` must fit within `pane-slot-resources`"
        );
    }
    let en_img = image::open(&en_snap).expect("open en missing snap");

    // --- Run 2: Missing Media banner state in Spanish (`--locale es`) ---
    let es_snap = tmp.path().join("u3c_smart_media_missing_es.png");
    let es_tree_path = tmp.path().join("u3c_smart_media_missing_es.json");
    let es_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            open_media_script.to_str().expect("open script"),
            "--snap",
            es_snap.to_str().expect("es snap"),
            "--tree",
            es_tree_path.to_str().expect("es tree"),
            "--fps",
            "120",
            "--at",
            "0.22",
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
            fix.project_dir.to_str().expect("project"),
            "--deliverable",
            "deliv-hero",
            "--layout",
            "chat-first",
            "--locale",
            "es",
        ])
        .output()
        .expect("run zonda-ui smart media missing es");
    let es_stderr = String::from_utf8_lossy(&es_out.stderr);
    assert!(
        es_out.status.success(),
        "zonda-ui smart media missing es failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&es_out.stdout),
        es_stderr
    );

    let es_tree = read_verified_tree(&es_tree_path);
    assert_eq!(
        element_visible_text(&es_tree, "media-storage-badge-media-copied"),
        catalog_es.lookup("media-storage-copied")
    );
    assert_eq!(
        element_visible_text(&es_tree, "media-storage-badge-media-reflinked"),
        catalog_es.lookup("media-storage-reflinked")
    );
    assert_eq!(
        element_visible_text(&es_tree, "media-storage-badge-media-linked-cam"),
        catalog_es.lookup("media-storage-linked")
    );
    let mut es_texts = Vec::new();
    collect_tree_strings(&es_tree, &mut es_texts);
    for key in [
        "media-storage-copied",
        "media-storage-reflinked",
        "media-storage-linked",
        "media-missing-banner-title",
        "media-relink-button",
        "media-consolidate-button",
        "media-import-button",
    ] {
        let localized = catalog_es.lookup(key);
        assert!(
            es_texts.iter().any(|t| t.contains(&localized)),
            "ES Smart Media sidebar tree must localize `{key}` (`{localized}`), got: {es_texts:?}"
        );
    }
    let es_img = image::open(&es_snap).expect("open es missing snap");

    // --- Run 3: Scripted Import -> Relink (post-relink cleared state golden; FS-independent) ---
    let import_relink_script = tmp.path().join("u3c_import_relink.json");
    fs::write(
        &import_relink_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "projects-switcher-trigger", "hold": 0.02},
            {"t": 0.10, "type": "tap", "key": "resource-slot-media", "hold": 0.02},
            {"t": 0.18, "type": "tap", "key": "btn-media-import", "hold": 0.02},
            {"t": 0.40, "type": "tap", "key": "btn-media-relink", "hold": 0.02}
        ]"#,
    )
    .expect("write import + relink script");

    let relinked_snap = tmp.path().join("u3c_smart_media_relinked_en.png");
    let relinked_tree_base = tmp.path().join("u3c_smart_media_relinked.json");
    let relinked_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            import_relink_script.to_str().expect("import relink script"),
            "--snap",
            relinked_snap.to_str().expect("relinked snap"),
            "--tree",
            relinked_tree_base.to_str().expect("relinked tree"),
            "--tree-at",
            "0.32",
            "--fps",
            "120",
            "--at",
            "0.62",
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
            fix.project_dir.to_str().expect("project"),
            "--deliverable",
            "deliv-hero",
            "--layout",
            "chat-first",
            "--locale",
            "en",
            "--media-import-path",
            fix.import_image.to_str().expect("import path"),
            "--media-relink-path",
            fix.relocated_dir.to_str().expect("relink dir"),
        ])
        .output()
        .expect("run zonda-ui import + relink script");
    let relinked_stderr = String::from_utf8_lossy(&relinked_out.stderr);
    assert!(
        relinked_out.status.success(),
        "zonda-ui import + relink script failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&relinked_out.stdout),
        relinked_stderr
    );

    let after_import_tree = read_verified_tree(&tmp.path().join("u3c_smart_media_relinked.0.json"));
    let after_relink_tree = read_verified_tree(&relinked_tree_base);

    // Intermediate tree after Import: 4th Smart Media asset live in list & Missing Media banner still visible
    let imported_item_keys = element_keys_with_prefix(&after_import_tree, "media-item-");
    assert_eq!(
        imported_item_keys.len(),
        4,
        "triggering import must update smart-media-list live to 4 assets, got: {imported_item_keys:?}"
    );
    assert!(
        find_element(&after_import_tree, "missing-media-banner").is_some(),
        "missing-media-banner must remain visible until missing media is relinked"
    );
    assert!(
        find_element(&after_import_tree, "media-missing-badge-media-linked-cam").is_some(),
        "missing item badge must remain visible before relink"
    );

    // Final tree after Relink: Missing Media banner & missing badge CLEARED, consolidate button visible, storage still Linked
    assert_eq!(
        element_keys_with_prefix(&after_relink_tree, "media-item-").len(),
        4
    );
    assert!(
        find_element(&after_relink_tree, "missing-media-banner").is_none(),
        "missing-media-banner must clear after Relink Missing Media succeeds"
    );
    assert!(
        find_element(&after_relink_tree, "media-missing-badge-media-linked-cam").is_none(),
        "media-missing-badge-media-linked-cam must clear after relink succeeds"
    );
    assert!(
        find_element(&after_relink_tree, "btn-media-consolidate-project").is_some(),
        "btn-media-consolidate-project must be visible while PathReference linked media exists"
    );
    assert_eq!(
        element_visible_text(&after_relink_tree, "media-storage-badge-media-linked-cam"),
        catalog_en.lookup("media-storage-linked"),
        "post-relink storage badge must remain Linked until Consolidate Into Project runs"
    );
    let relinked_img = image::open(&relinked_snap).expect("open relinked snap");

    // --- Run 4: Scripted Consolidate Into Project (updates Linked -> Copied/Reflinked without mutating sources) ---
    let consolidate_script = tmp.path().join("u3c_consolidate.json");
    fs::write(
        &consolidate_script,
        r#"[
            {"t": 0.04, "type": "tap", "key": "projects-switcher-trigger", "hold": 0.02},
            {"t": 0.10, "type": "tap", "key": "resource-slot-media", "hold": 0.02},
            {"t": 0.18, "type": "tap", "key": "btn-media-consolidate-project", "hold": 0.02}
        ]"#,
    )
    .expect("write consolidate script");

    let cons_tree_path = tmp.path().join("u3c_smart_media_consolidated.json");
    let cons_out = Command::new(&ui_bin)
        .env("ZONDA_DAEMON_BIN", &zondad_bin)
        .args([
            "--script",
            consolidate_script.to_str().expect("consolidate script"),
            "--tree",
            cons_tree_path.to_str().expect("consolidate tree"),
            "--fps",
            "120",
            "--at",
            "0.50",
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
            fix.project_dir.to_str().expect("project"),
            "--deliverable",
            "deliv-hero",
            "--layout",
            "chat-first",
            "--locale",
            "en",
        ])
        .output()
        .expect("run zonda-ui consolidate script");
    let cons_stderr = String::from_utf8_lossy(&cons_out.stderr);
    assert!(
        cons_out.status.success(),
        "zonda-ui consolidate script failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&cons_out.stdout),
        cons_stderr
    );

    let after_cons_tree = read_verified_tree(&cons_tree_path);
    assert!(
        find_element(&after_cons_tree, "missing-media-banner").is_none(),
        "missing-media-banner must remain absent after consolidate"
    );
    let badge_after_cons =
        element_visible_text(&after_cons_tree, "media-storage-badge-media-linked-cam");
    let en_copied = catalog_en.lookup("media-storage-copied");
    let en_reflinked = catalog_en.lookup("media-storage-reflinked");
    assert!(
        badge_after_cons == en_copied || badge_after_cons == en_reflinked,
        "consolidating media-linked-cam must update storage badge from Linked to `{en_copied}` or `{en_reflinked}`, got `{badge_after_cons}`"
    );

    // Verify source files on disk were NEVER mutated and zonda.json persisted both import + consolidation
    assert_eq!(
        sha256_file(&fix.import_image).expect("import sha after"),
        fix.import_sha,
        "import source file SHA-256 must remain untouched"
    );
    assert_eq!(
        fs::metadata(&fix.import_image)
            .expect("import meta after")
            .modified()
            .expect("import mtime after"),
        fix.import_mtime,
        "import source file mtime must remain untouched"
    );
    assert_eq!(
        sha256_file(&fix.relocated_video).expect("relocated video sha after"),
        fix.relocated_sha,
        "external video source SHA-256 must remain untouched"
    );
    assert_eq!(
        fs::metadata(&fix.relocated_video)
            .expect("relocated video meta after")
            .modified()
            .expect("relocated video mtime after"),
        fix.relocated_mtime,
        "external video source mtime must remain untouched"
    );

    let (_, persisted) = load_project_dir(&fix.project_dir).expect("reload persisted zonda.json");
    assert_eq!(persisted.media.len(), 4);
    assert!(
        persisted.media.values().any(|m| {
            m.id != "media-copied"
                && m.sha256 == fix.import_sha
                && m.storage == MediaStorage::CopiedAsset
                && m.asset_path.starts_with(&format!("{ASSETS_DIR_NAME}/"))
        }),
        "zonda.json must persist imported image asset under assets/"
    );
    let consolidated_cam = persisted
        .media
        .get("media-linked-cam")
        .expect("media-linked-cam persisted");
    assert!(matches!(
        consolidated_cam.storage,
        MediaStorage::CopiedAsset | MediaStorage::ReflinkedAsset
    ));
    assert!(
        consolidated_cam
            .asset_path
            .starts_with(&format!("{ASSETS_DIR_NAME}/")),
        "consolidated media-linked-cam must reside under assets/, got `{}`",
        consolidated_cam.asset_path
    );

    // --- Verify (or generate when ZONDA_UPDATE_GOLDENS=1) all 3 U3c snapshot goldens ---
    let golden_checks = [
        ("u3c_smart_media_missing_en_golden.png", &en_snap, &en_img),
        ("u3c_smart_media_missing_es_golden.png", &es_snap, &es_img),
        (
            "u3c_smart_media_relinked_en_golden.png",
            &relinked_snap,
            &relinked_img,
        ),
    ];
    for (golden_name, actual_path, actual_img) in golden_checks {
        let golden_path = root.join("tests").join("snapshots").join(golden_name);
        if should_update_goldens() {
            fs::copy(actual_path, &golden_path).expect("write U3c snapshot golden");
        }
        assert!(
            golden_path.is_file(),
            "missing U3c snapshot golden at {}",
            golden_path.display()
        );
        let golden_img = image::open(&golden_path).expect("open golden png");
        let (psnr, max_delta) = compute_psnr_and_max_delta(actual_img, &golden_img);
        assert!(
            max_delta <= 2 || psnr >= 45.0,
            "snapshot `{golden_name}` drifted from golden: max_delta={max_delta}, psnr={psnr:.2} dB"
        );
    }

    // --- Enforce 120Hz hardware frame-budget gate on `local` reference hardware ---
    if should_enforce_120hz_frame_budget() {
        for (label, stderr) in [
            ("U3c EN missing media", &en_stderr),
            ("U3c ES missing media", &es_stderr),
            ("U3c scripted import + relink", &relinked_stderr),
            ("U3c scripted consolidate", &cons_stderr),
        ] {
            let (over, total) = parse_over_budget_frames(stderr)
                .unwrap_or_else(|| panic!("expected Rune frame-budget summary in {label} stderr"));
            assert!(total > 0);
            assert_eq!(over, 0, "{label} had frames > 8.33 ms:\n{stderr}");
        }
    }

    shutdown_test_daemon(&runtime_dir);
}
