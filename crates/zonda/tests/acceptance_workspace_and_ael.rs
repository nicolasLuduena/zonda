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
        !cargo_toml.contains("[patch.crates-io]"),
        "root Cargo.toml must not declare [patch.crates-io] in A1"
    );
    assert!(
        cargo_toml.contains("crates/zonda-doc"),
        "root Cargo.toml must register crates/zonda-doc"
    );
    assert!(
        cargo_toml.contains("crates/zonda"),
        "root Cargo.toml must register crates/zonda"
    );

    for unintroduced_crate in [
        "zonda-time",
        "zonda-engine",
        "zonda-render",
        "zonda-media",
        "zonda-proto",
        "zonda-plugin",
        "zonda-acp",
        "zondad",
        "zonda-ui",
    ] {
        assert!(
            !cargo_toml.contains(unintroduced_crate),
            "root Cargo.toml must not scaffold unintroduced crate {unintroduced_crate}"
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
        vec!["zonda".to_string(), "zonda-doc".to_string()],
        "crates/ must contain only zonda and zonda-doc in A1"
    );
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
