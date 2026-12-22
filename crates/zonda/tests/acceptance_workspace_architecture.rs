use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use serde_json::Value;

const RUNE_REV: &str = "547d36fb660b41e4d3e3dddfcc7e88f242d079e7";

const WORKSPACE_CRATES: [&str; 11] = [
    "zonda",
    "zonda-acp",
    "zonda-doc",
    "zonda-engine",
    "zonda-media",
    "zonda-plugin",
    "zonda-proto",
    "zonda-render",
    "zonda-time",
    "zonda-ui",
    "zondad",
];

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda sits two levels below repo root")
        .to_path_buf()
}

struct Metadata {
    json: Value,
}

impl Metadata {
    fn workspace() -> &'static Metadata {
        static METADATA: OnceLock<Metadata> = OnceLock::new();
        METADATA.get_or_init(|| {
            let root = repo_root();
            let out = Command::new("cargo")
                .args(["metadata", "--format-version", "1"])
                .current_dir(&root)
                .output()
                .expect("run cargo metadata");
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                out.status.success(),
                "cargo metadata must succeed:\n{stderr}"
            );
            assert!(
                !stderr.contains("was not used in the crate graph"),
                "cargo must emit zero unused-patch warnings:\n{stderr}"
            );
            let json: Value =
                serde_json::from_slice(&out.stdout).expect("parse cargo metadata json");
            Metadata { json }
        })
    }

    fn workspace_names(&self) -> BTreeSet<String> {
        let id_names = self.id_to_name();
        self.json["workspace_members"]
            .as_array()
            .expect("cargo metadata workspace_members array")
            .iter()
            .map(|id| {
                let id = id.as_str().expect("workspace member id");
                id_names
                    .get(id)
                    .unwrap_or_else(|| panic!("workspace member id missing from packages: {id}"))
                    .clone()
            })
            .collect()
    }

    fn id_to_name(&self) -> BTreeMap<String, String> {
        self.json["packages"]
            .as_array()
            .expect("cargo metadata packages array")
            .iter()
            .map(|pkg| {
                (
                    pkg["id"].as_str().expect("package id").to_string(),
                    pkg["name"].as_str().expect("package name").to_string(),
                )
            })
            .collect()
    }

    fn package(&self, name: &str) -> &Value {
        self.json["packages"]
            .as_array()
            .expect("cargo metadata packages array")
            .iter()
            .find(|pkg| pkg["name"].as_str() == Some(name))
            .unwrap_or_else(|| panic!("package {name} in cargo metadata"))
    }

    fn direct_deps(&self, name: &str, normal_only: bool) -> BTreeSet<String> {
        self.package(name)["dependencies"]
            .as_array()
            .expect("package dependencies array")
            .iter()
            .filter(|dep| !normal_only || dep["kind"].is_null())
            .filter_map(|dep| dep["name"].as_str().map(str::to_string))
            .collect()
    }

    fn transitive_deps(&self, name: &str, normal_only: bool) -> BTreeSet<String> {
        let id_names = self.id_to_name();
        let nodes = self.json["resolve"]["nodes"]
            .as_array()
            .expect("cargo metadata resolve nodes array");
        let start_id = self.package(name)["id"]
            .as_str()
            .expect("package id")
            .to_string();
        let mut visited = BTreeSet::new();
        let mut stack = vec![start_id.clone()];
        let mut reached = BTreeSet::new();
        while let Some(curr) = stack.pop() {
            if !visited.insert(curr.clone()) {
                continue;
            }
            if curr != start_id {
                let dep_name = id_names
                    .get(&curr)
                    .unwrap_or_else(|| panic!("resolve id missing from packages: {curr}"));
                reached.insert(dep_name.clone());
            }
            let Some(node) = nodes
                .iter()
                .find(|node| node["id"].as_str() == Some(curr.as_str()))
            else {
                continue;
            };
            for dep in node["deps"].as_array().expect("resolve node deps array") {
                let is_normal = dep["dep_kinds"]
                    .as_array()
                    .is_some_and(|kinds| kinds.iter().any(|kind| kind["kind"].is_null()));
                if normal_only && !is_normal {
                    continue;
                }
                if let Some(dep_id) = dep["pkg"].as_str() {
                    stack.push(dep_id.to_string());
                }
            }
        }
        reached
    }
}

fn visit_rs_files(dir: &Path, found: &mut Vec<PathBuf>) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if entry.file_name() != "target" {
                    visit_rs_files(&path, found);
                }
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                found.push(path);
            }
        }
    }
}

fn allowed_direct_workspace_deps() -> BTreeMap<&'static str, BTreeSet<&'static str>> {
    let entries: [(&str, &[&str]); 11] = [
        ("zonda-time", &[]),
        ("zonda-doc", &["zonda-time"]),
        ("zonda-engine", &["zonda-doc", "zonda-time", "zonda-proto"]),
        ("zonda-render", &["zonda-doc", "zonda-time"]),
        ("zonda-media", &["zonda-doc", "zonda-time"]),
        ("zonda-proto", &["zonda-doc", "zonda-time"]),
        ("zonda-plugin", &["zonda-proto", "zonda-doc", "zonda-time"]),
        ("zonda-acp", &["zonda-proto", "zonda-plugin"]),
        (
            "zondad",
            &[
                "zonda-engine",
                "zonda-render",
                "zonda-media",
                "zonda-proto",
                "zonda-plugin",
                "zonda-acp",
                "zonda-doc",
                "zonda-time",
            ],
        ),
        (
            "zonda",
            &[
                "zonda-doc",
                "zonda-time",
                "zonda-proto",
                "zonda-plugin",
                "zonda-engine",
                "zonda-render",
                "zonda-media",
                "zonda-acp",
                "zondad",
            ],
        ),
        (
            "zonda-ui",
            &[
                "zonda-doc",
                "zonda-media",
                "zonda-proto",
                "zonda-render",
                "zonda-time",
            ],
        ),
    ];
    entries
        .into_iter()
        .map(|(name, deps)| (name, deps.iter().copied().collect()))
        .collect()
}

fn theoretical_closure(
    name: &str,
    allowed: &BTreeMap<&'static str, BTreeSet<&'static str>>,
    out: &mut BTreeSet<String>,
) {
    let Some(deps) = allowed.get(name) else {
        return;
    };
    for dep in deps {
        if out.insert((*dep).to_string()) {
            theoretical_closure(dep, allowed, out);
        }
    }
}

fn normalized_package_name(name: &str) -> String {
    name.replace('-', "_")
}

fn matches_banned_package(name: &str, banned: &[&str]) -> bool {
    let normalized = normalized_package_name(name);
    banned
        .iter()
        .any(|candidate| normalized_package_name(candidate) == normalized)
}

/// The only `[patch.crates-io]` entry allowed besides the Rune lockstep pins: harfrust with a
/// shaping budget, because upstream has only fixed limits, which callers cannot lower for untrusted
/// Project fonts (#169).
const VENDORED_HARFRUST_PATCH: &str = r#"harfrust = { path = "vendor/harfrust" }"#;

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
        .filter(|line| *line != VENDORED_HARFRUST_PATCH)
        .map(|line| {
            let (key, value) = line
                .split_once('=')
                .expect("patch entry must be key = value");
            assert!(
                value.contains("https://github.com/anomalyco/rune") && value.contains(RUNE_REV),
                "patch `{key}` must pin Rune rev {RUNE_REV}, got: {line}"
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

    if patch_section
        .lines()
        .any(|line| line.trim() == VENDORED_HARFRUST_PATCH)
    {
        let license = fs::read_to_string(root.join("vendor/harfrust/LICENSE"))
            .expect("vendored harfrust must keep its upstream LICENSE");
        assert!(
            license.contains("Permission is hereby granted, free of charge")
                && license.contains("HarfBuzz developers"),
            "vendor/harfrust/LICENSE must be the upstream MIT license, got:\n{license}"
        );
        let changes = fs::read_to_string(root.join("vendor/harfrust.patch"))
            .expect("vendor/harfrust.patch must record the changes made to upstream harfrust");
        assert!(
            changes.lines().any(|line| line.starts_with("+++ ")),
            "vendor/harfrust.patch must be a unified diff against upstream harfrust"
        );
    }

    for crate_name in WORKSPACE_CRATES {
        let member = format!("crates/{crate_name}");
        assert!(
            cargo_toml.contains(&format!("\"{member}\"")),
            "root Cargo.toml must register {member}"
        );
    }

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

    let metadata = Metadata::workspace();
    let expected: BTreeSet<String> = WORKSPACE_CRATES.into_iter().map(str::to_string).collect();
    assert_eq!(
        metadata.workspace_names(),
        expected,
        "cargo metadata workspace_members must match all 11 active crates"
    );
}

#[test]
fn legacy_ael_directory_is_removed() {
    let root = repo_root();
    assert!(
        !root.join(".ael").exists(),
        ".ael/ must be removed; boundaries are enforced by acceptance_workspace_architecture"
    );
}

#[test]
fn workspace_crate_dag_enforces_downward_layers_and_transitive_bounds() {
    let metadata = Metadata::workspace();
    let workspace = metadata.workspace_names();
    let allowed = allowed_direct_workspace_deps();

    for (crate_name, allowed_direct) in &allowed {
        assert!(
            workspace.contains(*crate_name),
            "matrix crate {crate_name} must be in the workspace"
        );

        let direct: BTreeSet<&'static str> = metadata
            .direct_deps(crate_name, false)
            .into_iter()
            .filter(|dep| workspace.contains(dep))
            .map(|dep| {
                WORKSPACE_CRATES
                    .into_iter()
                    .find(|candidate| *candidate == dep)
                    .unwrap_or_else(|| panic!("workspace crate {dep} missing from constant list"))
            })
            .collect();
        let forbidden_direct: Vec<&str> = direct
            .iter()
            .filter(|dep| !allowed_direct.contains(*dep))
            .copied()
            .collect();
        assert!(
            forbidden_direct.is_empty(),
            "{crate_name} has forbidden direct workspace dependencies {forbidden_direct:?} \
             (allowed: {allowed_direct:?})"
        );

        let mut allowed_transitive = BTreeSet::new();
        theoretical_closure(crate_name, &allowed, &mut allowed_transitive);

        let actual_transitive: BTreeSet<String> = metadata
            .transitive_deps(crate_name, false)
            .into_iter()
            .filter(|dep| workspace.contains(dep))
            .collect();
        let forbidden_transitive: Vec<&String> = actual_transitive
            .iter()
            .filter(|dep| !allowed_transitive.contains(*dep))
            .collect();
        assert!(
            forbidden_transitive.is_empty(),
            "{crate_name} transitively pulls forbidden workspace dependencies \
             {forbidden_transitive:?} (allowed transitive set: {allowed_transitive:?})"
        );
    }
}

#[test]
fn rune_is_strictly_isolated_to_zonda_ui_and_ui_never_imports_engine() {
    let root = repo_root();
    let ui_crate_dir = root.join("crates").join("zonda-ui");

    let mut rs_files = Vec::new();
    visit_rs_files(&root.join("crates"), &mut rs_files);
    rs_files.sort();
    assert!(!rs_files.is_empty());

    let mut ui_imports_rune = false;
    for path in rs_files {
        // Skip this acceptance test file itself (it contains scan patterns like `rune::`).
        if path.ends_with("acceptance_workspace_architecture.rs") {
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

    let metadata = Metadata::workspace();
    let ui_direct = metadata.direct_deps("zonda-ui", true);
    assert!(
        ui_direct.contains("rune"),
        "zonda-ui must depend on rune in normal dependencies, got {ui_direct:?}"
    );

    for crate_name in WORKSPACE_CRATES {
        if crate_name == "zonda-ui" {
            continue;
        }
        assert!(
            !metadata.direct_deps(crate_name, false).contains("rune"),
            "{crate_name} must not declare a rune dependency"
        );
        assert!(
            !metadata.transitive_deps(crate_name, false).contains("rune"),
            "{crate_name} must not depend on rune transitively"
        );
    }
}

#[test]
fn forbidden_external_crates_and_substrate_bans_are_enforced() {
    let metadata = Metadata::workspace();
    let git_and_whisper_bans = [
        "git2",
        "gix",
        "gix_odb",
        "libgit2_sys",
        "whisper_rs",
        "whisper_rs_sys",
        "ggml_sys",
    ];

    for crate_name in WORKSPACE_CRATES {
        for dep in metadata.direct_deps(crate_name, false) {
            assert!(
                !matches_banned_package(&dep, &git_and_whisper_bans),
                "{crate_name} declares forbidden Git or in-process Whisper dependency {dep}"
            );
        }
        for dep in metadata.transitive_deps(crate_name, false) {
            assert!(
                !matches_banned_package(&dep, &git_and_whisper_bans),
                "{crate_name} pulls forbidden Git or in-process Whisper dependency {dep} transitively"
            );
        }
    }

    let substrate_bans: [(&str, &[&str]); 9] = [
        ("zonda-render", &["rusqlite", "ffmpeg-next"]),
        ("zonda-media", &["rusqlite", "wgpu"]),
        ("zonda-doc", &["rusqlite", "wgpu", "ffmpeg-next"]),
        ("zonda-time", &["rusqlite", "wgpu", "ffmpeg-next"]),
        ("zonda-proto", &["rusqlite", "wgpu", "ffmpeg-next"]),
        ("zonda-plugin", &["rusqlite", "wgpu", "ffmpeg-next"]),
        ("zonda-acp", &["rusqlite", "wgpu", "ffmpeg-next"]),
        ("zonda-engine", &["wgpu", "ffmpeg-next"]),
        ("zonda-ui", &["rusqlite"]),
    ];

    for (crate_name, banned) in substrate_bans {
        let direct = metadata.direct_deps(crate_name, false);
        let transitive = metadata.transitive_deps(crate_name, false);
        for forbidden in banned {
            assert!(
                !direct
                    .iter()
                    .any(|dep| matches_banned_package(dep, &[*forbidden])),
                "{crate_name} must not depend directly on {forbidden}"
            );
            assert!(
                !transitive
                    .iter()
                    .any(|dep| matches_banned_package(dep, &[*forbidden])),
                "{crate_name} must not depend transitively on {forbidden}"
            );
        }
    }

    // Positive controls: the metadata graph checks are looking at real dependencies.
    assert!(metadata.direct_deps("zonda-ui", true).contains("rune"));
    assert!(
        metadata
            .direct_deps("zonda-engine", true)
            .contains("rusqlite")
    );
    assert!(
        metadata
            .direct_deps("zonda-media", true)
            .contains("ffmpeg-next")
    );
    assert!(metadata.direct_deps("zonda-render", true).contains("wgpu"));
}

#[test]
fn zonda_doc_sources_never_reference_marketing_or_brand_kit_concepts() {
    let doc_src = repo_root().join("crates").join("zonda-doc").join("src");
    let mut files = Vec::new();
    visit_rs_files(&doc_src, &mut files);
    files.sort();
    assert!(!files.is_empty(), "zonda-doc/src must contain Rust sources");

    let forbidden_patterns = [
        "brand_kit",
        "brandkit",
        "brand-kit",
        "brand kit",
        "campaign_pack",
        "campaignpack",
        "campaign-pack",
        "zonda_marketing",
    ];
    for path in files {
        let content = fs::read_to_string(&path).expect("read zonda-doc source");
        for (index, line) in content.lines().enumerate() {
            let lower = line.to_ascii_lowercase();
            for pattern in forbidden_patterns {
                assert!(
                    !lower.contains(pattern),
                    "forbidden marketing/Brand Kit reference `{pattern}` in {}:{}: {line}",
                    path.display(),
                    index + 1
                );
            }
        }
    }
}
