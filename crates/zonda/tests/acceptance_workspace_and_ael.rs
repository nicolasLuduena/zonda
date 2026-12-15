use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda sits two levels below repo root")
        .to_path_buf()
}

fn find_ael_binary() -> PathBuf {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("ael");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let candidate = PathBuf::from(home).join(".local").join("bin").join("ael");
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("ael binary not found in PATH or ~/.local/bin/ael");
}

fn copy_dir_filtered(src: &Path, dst: &Path, skip_dir_names: &[&str]) {
    fs::create_dir_all(dst).expect("create target dir");
    for entry in fs::read_dir(src).expect("read dir") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if skip_dir_names.iter().any(|skip| *skip == name_str) {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let file_type = entry.file_type().expect("file type");
        if file_type.is_dir() {
            copy_dir_filtered(&src_path, &dst_path, skip_dir_names);
        } else if file_type.is_file() {
            fs::copy(&src_path, &dst_path).expect("copy file");
        }
    }
}

#[test]
fn workspace_pins_rustc_1_99_1_and_registers_only_active_crates() {
    let root = repo_root();

    let toolchain =
        fs::read_to_string(root.join("rust-toolchain.toml")).expect("read rust-toolchain.toml");
    assert!(
        toolchain.contains("channel = \"1.99.1\""),
        "rust-toolchain.toml must pin channel = \"1.99.1\", got:\n{toolchain}"
    );

    let cargo_toml = fs::read_to_string(root.join("Cargo.toml")).expect("read root Cargo.toml");
    assert!(
        cargo_toml.contains("[patch.crates-io]"),
        "root Cargo.toml must declare [patch.crates-io] for A2 GPU crates"
    );

    let patch_section = cargo_toml
        .split("[patch.crates-io]")
        .nth(1)
        .expect("patch.crates-io section")
        .split("\n[")
        .next()
        .unwrap_or("");
    let patch_keys: Vec<String> = patch_section
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let (key, value) = line
                .split_once('=')
                .expect("patch entry must be key = value");
            assert!(
                value.contains("https://github.com/anomalyco/rune")
                    && value.contains("547d36fb660b41e4d3e3dddfcc7e88f242d079e7"),
                "patch `{key}` must pin Rune rev 547d36fb660b41e4d3e3dddfcc7e88f242d079e7, got: {line}"
            );
            key.trim().to_string()
        })
        .collect();
    let mut sorted_patch_keys = patch_keys.clone();
    sorted_patch_keys.sort();
    assert_eq!(
        sorted_patch_keys,
        vec![
            "naga".to_string(),
            "parley_engine".to_string(),
            "wgpu".to_string(),
            "wgpu-hal".to_string(),
            "winit".to_string(),
        ],
        "root Cargo.toml [patch.crates-io] must contain all 5 Rune lockstep overrides (wgpu, wgpu-hal, naga, winit, parley_engine) in U1"
    );

    assert!(
        cargo_toml.contains("crates/zonda-time"),
        "root Cargo.toml must register crates/zonda-time"
    );
    assert!(
        cargo_toml.contains("crates/zonda-doc"),
        "root Cargo.toml must register crates/zonda-doc"
    );
    assert!(
        cargo_toml.contains("crates/zonda-proto"),
        "root Cargo.toml must register crates/zonda-proto"
    );
    assert!(
        cargo_toml.contains("crates/zonda-engine"),
        "root Cargo.toml must register crates/zonda-engine"
    );
    assert!(
        cargo_toml.contains("crates/zonda-render"),
        "root Cargo.toml must register crates/zonda-render"
    );
    assert!(
        cargo_toml.contains("crates/zonda-media"),
        "root Cargo.toml must register crates/zonda-media"
    );
    assert!(
        cargo_toml.contains("crates/zonda-plugin"),
        "root Cargo.toml must register crates/zonda-plugin"
    );
    assert!(
        cargo_toml.contains("crates/zonda"),
        "root Cargo.toml must register crates/zonda"
    );
    assert!(
        cargo_toml.contains("crates/zondad"),
        "root Cargo.toml must register crates/zondad"
    );
    assert!(
        cargo_toml.contains("crates/zonda-acp"),
        "root Cargo.toml must register crates/zonda-acp"
    );
    assert!(
        cargo_toml.contains("crates/zonda-ui"),
        "root Cargo.toml must register crates/zonda-ui"
    );

    let mut crate_dirs: Vec<String> = fs::read_dir(root.join("crates"))
        .expect("read crates/")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    crate_dirs.sort();
    assert_eq!(
        crate_dirs,
        vec![
            "zonda".to_string(),
            "zonda-acp".to_string(),
            "zonda-doc".to_string(),
            "zonda-engine".to_string(),
            "zonda-media".to_string(),
            "zonda-plugin".to_string(),
            "zonda-proto".to_string(),
            "zonda-render".to_string(),
            "zonda-time".to_string(),
            "zonda-ui".to_string(),
            "zondad".to_string(),
        ],
        "crates/ must contain all 11 workspace crates (zonda, zonda-acp, zonda-doc, zonda-engine, zonda-media, zonda-plugin, zonda-proto, zonda-render, zonda-time, zonda-ui, zondad) in U1"
    );
}

#[test]
fn rune_is_strictly_isolated_to_zonda_ui_and_ui_never_imports_engine() {
    let root = repo_root();
    let ui_crate_dir = root.join("crates").join("zonda-ui");
    fn visit_rs_files(dir: &Path, found: &mut Vec<PathBuf>) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    let name = entry.file_name();
                    if name != "target" {
                        visit_rs_files(&path, found);
                    }
                } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                    found.push(path);
                }
            }
        }
    }

    let mut rs_files = Vec::new();
    visit_rs_files(&root.join("crates"), &mut rs_files);
    assert!(!rs_files.is_empty());

    let mut ui_imports_rune = false;
    for path in rs_files {
        // Skip this acceptance test file itself (which contains simulated probe strings).
        if path.ends_with("acceptance_workspace_and_ael.rs") {
            continue;
        }
        let content = fs::read_to_string(&path).expect("read rs file");
        let in_ui_crate = path.starts_with(&ui_crate_dir);
        for line in content.lines() {
            let trimmed = line.trim();
            if in_ui_crate {
                if trimmed.starts_with("use rune") || trimmed.contains("rune::") {
                    ui_imports_rune = true;
                }
                if path.starts_with(ui_crate_dir.join("src")) {
                    assert!(
                        !trimmed.starts_with("use zonda_engine")
                            && !trimmed.contains("zonda_engine::"),
                        "forbidden zonda_engine reference in {}: {trimmed}",
                        path.display()
                    );
                }
            } else {
                assert!(
                    !trimmed.starts_with("use rune")
                        && !trimmed.starts_with("extern crate rune")
                        && !trimmed.contains("rune::"),
                    "forbidden rune reference outside zonda-ui in {}: {trimmed}",
                    path.display()
                );
            }
        }
    }

    assert!(
        ui_imports_rune,
        "zonda-ui must actively import anomalyco/rune in U1"
    );

    let ui_manifest =
        fs::read_to_string(ui_crate_dir.join("Cargo.toml")).expect("read zonda-ui Cargo.toml");
    assert!(
        ui_manifest.contains("rune"),
        "zonda-ui Cargo.toml must depend on rune"
    );
    assert!(
        !ui_manifest.contains("zonda-engine"),
        "zonda-ui Cargo.toml must never depend on zonda-engine (ADR-0001)"
    );

    // Ensure no other workspace crate manifest depends on `rune`.
    for entry in fs::read_dir(root.join("crates")).expect("read crates/") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name();
        if name == "zonda-ui" {
            continue;
        }
        let manifest_path = entry.path().join("Cargo.toml");
        if manifest_path.is_file() {
            let manifest = fs::read_to_string(&manifest_path).expect("read crate Cargo.toml");
            for line in manifest.lines() {
                let trimmed = line.trim();
                assert!(
                    !trimmed.starts_with("rune ") && !trimmed.starts_with("rune.") && !trimmed.starts_with("rune="),
                    "forbidden rune dependency in {}: {trimmed}",
                    manifest_path.display()
                );
            }
        }
    }

    // Verify `cargo metadata` resolves cleanly with zero unused-patch warnings and
    // confirms `zonda-ui` has zero dependency on `zonda-engine` or `zondad`.
    let meta_out = Command::new("cargo")
        .args(["metadata", "--format-version", "1"])
        .current_dir(&root)
        .output()
        .expect("run cargo metadata");
    let stderr = String::from_utf8_lossy(&meta_out.stderr);
    assert!(
        meta_out.status.success(),
        "cargo metadata must succeed:\n{stderr}"
    );
    assert!(
        !stderr.contains("was not used in the crate graph"),
        "cargo must emit zero unused-patch warnings:\n{stderr}"
    );
    let stdout = String::from_utf8_lossy(&meta_out.stdout);
    let meta_json: serde_json::Value =
        serde_json::from_str(&stdout).expect("parse cargo metadata json");
    let packages = meta_json["packages"]
        .as_array()
        .expect("cargo metadata packages array");
    let ui_pkg = packages
        .iter()
        .find(|p| p["name"].as_str() == Some("zonda-ui"))
        .expect("zonda-ui package in cargo metadata");
    let normal_deps: Vec<&str> = ui_pkg["dependencies"]
        .as_array()
        .expect("zonda-ui dependencies")
        .iter()
        .filter(|d| d["kind"].is_null())
        .filter_map(|d| d["name"].as_str())
        .collect();
    assert!(
        normal_deps.contains(&"rune"),
        "zonda-ui must depend on rune in normal dependencies, got {normal_deps:?}"
    );
    assert!(
        !normal_deps.contains(&"zonda-engine"),
        "zonda-ui must never depend on zonda-engine (ADR-0001), got {normal_deps:?}"
    );
    assert!(
        !normal_deps.contains(&"zondad"),
        "zonda-ui must never link zondad directly (ADR-0001), got {normal_deps:?}"
    );
    let resolve_nodes = meta_json["resolve"]["nodes"]
        .as_array()
        .expect("cargo metadata resolve nodes");
    let ui_id = ui_pkg["id"].as_str().expect("zonda-ui package id");
    let mut visited = std::collections::BTreeSet::new();
    let mut stack = vec![ui_id.to_string()];
    while let Some(curr) = stack.pop() {
        if !visited.insert(curr.clone()) {
            continue;
        }
        if let Some(node) = resolve_nodes
            .iter()
            .find(|n| n["id"].as_str() == Some(curr.as_str()))
        {
            if let Some(deps) = node["deps"].as_array() {
                for dep in deps {
                    let is_normal = dep["dep_kinds"]
                        .as_array()
                        .map(|kinds| kinds.iter().any(|k| k["kind"].is_null()))
                        .unwrap_or(true);
                    if is_normal && let Some(dep_pkg) = dep["pkg"].as_str() {
                        assert!(
                            !dep_pkg.contains("zonda-engine"),
                            "zonda-ui normal dependency graph must never pull zonda-engine transitively: {dep_pkg}"
                        );
                        stack.push(dep_pkg.to_string());
                    }
                }
            }
        }
    }
}

#[test]
fn ael_check_passes_and_lock_is_left_off() {
    let root = repo_root();
    assert!(root.join(".ael").join("kcl.mod").is_file());
    assert!(
        !root.join(".ael").join("ael.lock").exists(),
        ".ael/ael.lock must remain off until v0.1 interfaces stabilize"
    );

    let ael = find_ael_binary();
    let out = Command::new(&ael)
        .args(["check", "--no-daemon", "--root"])
        .arg(&root)
        .output()
        .expect("run ael check");

    assert!(
        out.status.success(),
        "ael check must pass on workspace:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn ael_check_rejects_simulated_forbidden_imports() {
    let root = repo_root();
    let ael = find_ael_binary();
    let tmp = TempDir::new().expect("tempdir");
    let sim_root = tmp.path();

    fs::copy(root.join("Cargo.toml"), sim_root.join("Cargo.toml")).expect("copy Cargo.toml");
    copy_dir_filtered(&root.join(".ael"), &sim_root.join(".ael"), &[".gen"]);
    copy_dir_filtered(&root.join("crates"), &sim_root.join("crates"), &["target"]);

    // Baseline clean copy must pass before injecting forbidden imports.
    let baseline = Command::new(&ael)
        .args(["check", "--no-daemon", "--root"])
        .arg(sim_root)
        .output()
        .expect("run baseline ael check");
    assert!(
        baseline.status.success(),
        "baseline simulated copy should pass ael check:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&baseline.stdout),
        String::from_utf8_lossy(&baseline.stderr)
    );

    let cases = [
        (
            "crates/zonda-doc/src/forbidden_rune_probe.rs",
            "use rune::App;\n",
            "rune import inside zonda-doc",
        ),
        (
            "crates/zonda-doc/src/forbidden_upward_probe.rs",
            "use zonda_engine::Engine;\n",
            "upward zonda_engine import inside zonda-doc",
        ),
        (
            "crates/zonda-doc/src/forbidden_marketing_probe.rs",
            "use brand_kit::BrandKit;\n",
            "marketing/brand_kit import inside zonda-doc",
        ),
        (
            "crates/zonda/src/forbidden_rune_probe.rs",
            "use rune::App;\n",
            "rune import inside zonda CLI",
        ),
        (
            "crates/zonda-render/src/forbidden_rune_probe.rs",
            "use rune::App;\n",
            "rune import inside zonda-render",
        ),
        (
            "crates/zonda-render/src/forbidden_engine_probe.rs",
            "use zonda_engine::Engine;\n",
            "zonda_engine import inside zonda-render",
        ),
        (
            "crates/zonda-render/src/forbidden_sqlite_probe.rs",
            "use rusqlite::Connection;\n",
            "rusqlite import inside zonda-render",
        ),
        (
            "crates/zonda-render/src/forbidden_ffmpeg_probe.rs",
            "use ffmpeg_next::format;\n",
            "ffmpeg_next import inside zonda-render",
        ),
        (
            "crates/zonda-doc/src/forbidden_render_probe.rs",
            "use zonda_render::SceneRenderer;\n",
            "upward zonda_render import inside zonda-doc",
        ),
        (
            "crates/zonda-doc/src/forbidden_media_probe.rs",
            "use zonda_media::AsyncVideoDecoder;\n",
            "upward zonda_media import inside zonda-doc",
        ),
        (
            "crates/zonda-doc/src/forbidden_proto_probe.rs",
            "use zonda_proto::Command;\n",
            "upward zonda_proto import inside zonda-doc",
        ),
        (
            "crates/zonda-time/src/forbidden_rune_probe.rs",
            "use rune::App;\n",
            "rune import inside zonda-time",
        ),
        (
            "crates/zonda-time/src/forbidden_doc_probe.rs",
            "use zonda_doc::Project;\n",
            "upward zonda_doc import inside zonda-time",
        ),
        (
            "crates/zonda-media/src/forbidden_rune_probe.rs",
            "use rune::App;\n",
            "rune import inside zonda-media",
        ),
        (
            "crates/zonda-media/src/forbidden_engine_probe.rs",
            "use zonda_engine::CommandBus;\n",
            "zonda_engine import inside zonda-media",
        ),
        (
            "crates/zonda-media/src/forbidden_render_probe.rs",
            "use zonda_render::SceneRenderer;\n",
            "zonda_render import inside zonda-media",
        ),
        (
            "crates/zonda-media/src/forbidden_acp_probe.rs",
            "use zonda_acp::AgentHost;\n",
            "zonda_acp import inside zonda-media",
        ),
        (
            "crates/zonda-proto/src/forbidden_rune_probe.rs",
            "use rune::App;\n",
            "rune import inside zonda-proto",
        ),
        (
            "crates/zonda-proto/src/forbidden_engine_probe.rs",
            "use zonda_engine::CommandBus;\n",
            "zonda_engine import inside zonda-proto",
        ),
        (
            "crates/zonda-proto/src/forbidden_render_probe.rs",
            "use zonda_render::SceneRenderer;\n",
            "zonda_render import inside zonda-proto",
        ),
        (
            "crates/zonda-engine/src/forbidden_rune_probe.rs",
            "use rune::App;\n",
            "rune import inside zonda-engine",
        ),
        (
            "crates/zonda-engine/src/forbidden_render_probe.rs",
            "use zonda_render::SceneRenderer;\n",
            "zonda_render import inside zonda-engine",
        ),
        (
            "crates/zonda-engine/src/forbidden_wgpu_probe.rs",
            "use wgpu::Device;\n",
            "wgpu import inside zonda-engine",
        ),
        (
            "crates/zonda-engine/src/forbidden_ffmpeg_probe.rs",
            "use ffmpeg_next::format;\n",
            "ffmpeg_next import inside zonda-engine",
        ),
        (
            "crates/zonda-engine/src/forbidden_acp_probe.rs",
            "use zonda_acp::Client;\n",
            "zonda_acp import inside zonda-engine",
        ),
        (
            "crates/zondad/src/forbidden_rune_probe.rs",
            "use rune::App;\n",
            "rune import inside zondad",
        ),
        (
            "crates/zonda-doc/src/forbidden_zondad_probe.rs",
            "use zondad::DaemonConfig;\n",
            "zondad import inside zonda-doc",
        ),
        (
            "crates/zonda-proto/src/forbidden_zondad_probe.rs",
            "use zondad::DaemonConfig;\n",
            "zondad import inside zonda-proto",
        ),
        (
            "crates/zonda-engine/src/forbidden_zondad_probe.rs",
            "use zondad::DaemonConfig;\n",
            "zondad import inside zonda-engine",
        ),
        (
            "crates/zonda-render/src/forbidden_zondad_probe.rs",
            "use zondad::DaemonConfig;\n",
            "zondad import inside zonda-render",
        ),
        (
            "crates/zonda-plugin/src/forbidden_rune_probe.rs",
            "use rune::App;\n",
            "rune import inside zonda-plugin",
        ),
        (
            "crates/zonda-plugin/src/forbidden_engine_probe.rs",
            "use zonda_engine::CommandBus;\n",
            "zonda_engine import inside zonda-plugin",
        ),
        (
            "crates/zonda-plugin/src/forbidden_render_probe.rs",
            "use zonda_render::SceneRenderer;\n",
            "zonda_render import inside zonda-plugin",
        ),
        (
            "crates/zonda-plugin/src/forbidden_media_probe.rs",
            "use zonda_media::AsyncVideoDecoder;\n",
            "zonda_media import inside zonda-plugin",
        ),
        (
            "crates/zonda-plugin/src/forbidden_zondad_probe.rs",
            "use zondad::DaemonConfig;\n",
            "zondad import inside zonda-plugin",
        ),
        (
            "crates/zonda-plugin/src/forbidden_acp_probe.rs",
            "use zonda_acp::AgentHost;\n",
            "zonda_acp import inside zonda-plugin",
        ),
        (
            "crates/zonda-doc/src/forbidden_plugin_probe.rs",
            "use zonda_plugin::PluginRegistry;\n",
            "zonda_plugin import inside zonda-doc",
        ),
        (
            "crates/zonda-proto/src/forbidden_plugin_probe.rs",
            "use zonda_plugin::PluginRegistry;\n",
            "zonda_plugin import inside zonda-proto",
        ),
        (
            "crates/zonda-engine/src/forbidden_plugin_probe.rs",
            "use zonda_plugin::PluginRegistry;\n",
            "zonda_plugin import inside zonda-engine",
        ),
        (
            "crates/zonda-render/src/forbidden_plugin_probe.rs",
            "use zonda_plugin::PluginRegistry;\n",
            "zonda_plugin import inside zonda-render",
        ),
        (
            "crates/zonda-media/src/forbidden_plugin_probe.rs",
            "use zonda_plugin::PluginRegistry;\n",
            "zonda_plugin import inside zonda-media",
        ),
        (
            "crates/zonda-acp/src/forbidden_rune_probe.rs",
            "use rune::App;\n",
            "rune import inside zonda-acp",
        ),
        (
            "crates/zonda-acp/src/forbidden_zondad_probe.rs",
            "use zondad::DaemonConfig;\n",
            "zondad import inside zonda-acp",
        ),
        (
            "crates/zonda-acp/src/forbidden_engine_probe.rs",
            "use zonda_engine::CommandBus;\n",
            "zonda_engine import inside zonda-acp",
        ),
        (
            "crates/zonda-acp/src/forbidden_render_probe.rs",
            "use zonda_render::SceneRenderer;\n",
            "zonda_render import inside zonda-acp",
        ),
        (
            "crates/zonda-acp/src/forbidden_media_probe.rs",
            "use zonda_media::AsyncVideoDecoder;\n",
            "zonda_media import inside zonda-acp",
        ),
        (
            "crates/zonda-acp/src/forbidden_doc_probe.rs",
            "use zonda_doc::Project;\n",
            "zonda_doc import inside zonda-acp",
        ),
        (
            "crates/zonda-acp/src/forbidden_wgpu_probe.rs",
            "use wgpu::Device;\n",
            "wgpu import inside zonda-acp",
        ),
        (
            "crates/zonda-acp/src/forbidden_sqlite_probe.rs",
            "use rusqlite::Connection;\n",
            "rusqlite import inside zonda-acp",
        ),
        (
            "crates/zonda-ui/src/forbidden_engine_probe.rs",
            "use zonda_engine::CommandBus;\n",
            "zonda_engine import inside zonda-ui",
        ),
        (
            "crates/zonda-ui/src/forbidden_zondad_probe.rs",
            "use zondad::DaemonConfig;\n",
            "zondad import inside zonda-ui",
        ),
        (
            "crates/zondad/src/forbidden_ui_probe.rs",
            "use zonda_ui::i18n::I18nCatalog;\n",
            "zonda_ui import inside zondad",
        ),
    ];

    for (rel_path, code, label) in cases {
        let probe_path = sim_root.join(rel_path);
        fs::write(&probe_path, code).expect("write probe file");

        let out = Command::new(&ael)
            .args(["check", "--no-daemon", "--root"])
            .arg(sim_root)
            .output()
            .expect("run ael check on forbidden import");

        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            !out.status.success(),
            "ael check must reject {label}, output:\n{combined}"
        );
        assert!(
            combined.contains("arch/forbidden-dep"),
            "expected arch/forbidden-dep for {label}, output:\n{combined}"
        );

        fs::remove_file(&probe_path).expect("remove probe file");
    }
}
