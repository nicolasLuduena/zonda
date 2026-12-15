use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/zonda sits two levels below repo root")
        .to_path_buf()
}

fn read_workflow_and_local_actions() -> (String, String) {
    let root = repo_root();
    let ci_path = root.join(".github").join("workflows").join("ci.yml");
    assert!(
        ci_path.is_file(),
        "expected CI workflow at {}",
        ci_path.display()
    );
    let ci_yaml = fs::read_to_string(&ci_path).expect("read .github/workflows/ci.yml");

    let mut combined = ci_yaml.clone();
    let mut visited = BTreeSet::new();

    for line in ci_yaml.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed
            .strip_prefix("uses:")
            .or_else(|| trimmed.strip_prefix("- uses:"))
        else {
            continue;
        };
        let target = rest
            .split('#')
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"')
            .trim_matches('\'');
        if let Some(rel) = target.strip_prefix("./") {
            let action_file = root.join(rel).join("action.yml");
            if action_file.is_file() && visited.insert(action_file.clone()) {
                let content = fs::read_to_string(&action_file).expect("read local composite action");
                combined.push('\n');
                combined.push_str(&content);
            }
        }
    }

    (ci_yaml, combined)
}

fn non_comment_lines(yaml: &str) -> Vec<&str> {
    yaml.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect()
}

fn is_40_hex(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

#[test]
fn ci_workflow_triggers_on_pr_and_main_and_runs_core_verification_suites() {
    let root = repo_root();
    let toolchain =
        fs::read_to_string(root.join("rust-toolchain.toml")).expect("read rust-toolchain.toml");
    assert!(
        toolchain.contains("channel = \"1.99.1\""),
        "rust-toolchain.toml must pin 1.99.1"
    );

    let (ci_yaml, combined) = read_workflow_and_local_actions();
    let ci_lines = non_comment_lines(&ci_yaml);

    assert!(
        ci_lines.iter().any(|l| l.starts_with("pull_request:")),
        "ci.yml must trigger on pull_request"
    );
    assert!(
        ci_lines.iter().any(|l| l.starts_with("push:")),
        "ci.yml must trigger on push"
    );
    assert!(
        ci_yaml.contains("main"),
        "ci.yml push trigger must target main branch"
    );

    assert!(
        combined.contains("1.99.1"),
        "CI workflow must pin Rust toolchain 1.99.1 matching rust-toolchain.toml"
    );
    assert!(
        combined.contains("Swatinem/rust-cache") || combined.contains("actions/cache"),
        "CI workflow must configure Cargo caching"
    );

    for required_cmd in [
        "cargo test --workspace",
        "cargo clippy --workspace --all-targets -- -D warnings",
        "ael check",
    ] {
        assert!(
            combined.contains(required_cmd),
            "CI workflow must execute required verification command `{required_cmd}`"
        );
    }
}

#[test]
fn ci_workflow_provisions_and_caches_pinned_ffmpeg_9_libclang_lavapipe_and_ael() {
    let (_ci_yaml, combined) = read_workflow_and_local_actions();
    let lines = non_comment_lines(&combined);

    // Must not install Ubuntu LTS default apt FFmpeg dev packages (ADR-0004).
    for forbidden_apt_pkg in ["libavcodec-dev", "libavformat-dev", "libswscale-dev"] {
        assert!(
            !lines.iter().any(|l| l.contains(forbidden_apt_pkg)),
            "CI workflow must not rely on Ubuntu apt package `{forbidden_apt_pkg}` (ADR-0004)"
        );
    }

    // Pinned FFmpeg 9.x SDK + cache + PKG_CONFIG_PATH + version check >= 63.
    assert!(
        combined.contains("actions/cache"),
        "CI workflow must cache provisioned SDK/tools via actions/cache"
    );
    assert!(
        combined.contains("PKG_CONFIG_PATH"),
        "CI workflow must configure PKG_CONFIG_PATH for pinned FFmpeg 9.x SDK"
    );
    assert!(
        combined.contains("pkg-config --modversion libavcodec"),
        "CI workflow must verify FFmpeg via `pkg-config --modversion libavcodec`"
    );
    assert!(
        combined.contains("63"),
        "CI workflow must assert libavcodec major version >= 63"
    );
    assert!(
        combined.contains("libavformat") && combined.contains("libswscale"),
        "CI workflow must verify libavformat and libswscale from pinned FFmpeg 9.x SDK"
    );

    // libclang + pkg-config + Mesa lavapipe Vulkan ICD.
    assert!(
        combined.contains("libclang-dev"),
        "CI workflow must install libclang-dev for bindgen/ffmpeg-next"
    );
    assert!(
        combined.contains("pkg-config"),
        "CI workflow must install pkg-config"
    );
    assert!(
        combined.contains("mesa-vulkan-drivers"),
        "CI workflow must install mesa-vulkan-drivers for lavapipe"
    );
    assert!(
        combined.contains("VK_ICD_FILENAMES") && combined.contains("lvp_icd"),
        "CI workflow must configure VK_ICD_FILENAMES for Mesa lavapipe ICD"
    );

    // Pinned ael provisioning + caching.
    assert!(
        combined.contains("0xff-ai/ael"),
        "CI workflow must provision pinned ael release"
    );
}

#[test]
fn ci_workflow_includes_ael_and_lavapipe_smoke_checks() {
    let (_ci_yaml, combined) = read_workflow_and_local_actions();

    assert!(
        combined.contains("ael --version"),
        "CI workflow must include an `ael --version` smoke check"
    );
    assert!(
        combined.contains("vulkaninfo"),
        "CI workflow must include a Vulkan smoke check (`vulkaninfo`) under lavapipe"
    );
    assert!(
        combined.contains("llvmpipe") || combined.contains("lavapipe"),
        "CI Vulkan smoke check must assert a software lavapipe/llvmpipe adapter"
    );
    assert!(
        combined.contains("PHYSICAL_DEVICE_TYPE_CPU"),
        "CI Vulkan smoke check must assert a CPU software Vulkan device"
    );
}

#[test]
fn ci_workflow_supports_ui_headless_ci_and_release_and_e2e_without_120hz_gate() {
    let (ci_yaml, combined) = read_workflow_and_local_actions();

    assert!(
        ci_yaml.contains("ui-headless-ci"),
        "ci.yml must include a `ui-headless-ci` job/suite matching docs/agents/verification.md"
    );
    assert!(
        ci_yaml.contains("release-and-e2e"),
        "ci.yml must include a `release-and-e2e` job/suite matching docs/agents/verification.md"
    );
    assert!(
        combined.contains("cargo test --workspace --release"),
        "release-and-e2e suite must execute `cargo test --workspace --release`"
    );

    // Ensure no hardware 120Hz frame-budget assertion is enforced in CI commands.
    let active_lines = non_comment_lines(&combined);
    assert!(
        !active_lines.iter().any(|l| l.contains("--bench-frames")),
        "CI workflow must not gate on hardware 120Hz --bench-frames frame budgets"
    );
}

#[test]
fn ci_workflow_enforces_supply_chain_and_security_hygiene() {
    let (ci_yaml, combined) = read_workflow_and_local_actions();
    let ci_lines = non_comment_lines(&ci_yaml);

    // Least-privilege workflow permissions.
    assert!(
        ci_lines.contains(&"permissions:"),
        "ci.yml must explicitly declare least-privilege `permissions:`"
    );
    assert!(
        ci_lines.contains(&"contents: read"),
        "ci.yml must restrict permissions to `contents: read`"
    );
    for forbidden_perm in [
        "write-all",
        "contents: write",
        "packages: write",
        "id-token: write",
    ] {
        assert!(
            !ci_lines.iter().any(|l| l.contains(forbidden_perm)),
            "ci.yml must not request elevated permission `{forbidden_perm}`"
        );
    }

    // All external GitHub Actions must be pinned to 40-char commit SHAs.
    let mut external_uses_count = 0usize;
    for line in non_comment_lines(&combined) {
        let Some(rest) = line
            .strip_prefix("uses:")
            .or_else(|| line.strip_prefix("- uses:"))
        else {
            continue;
        };
        let target = rest
            .split('#')
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"')
            .trim_matches('\'');
        if target.starts_with("./") {
            continue;
        }
        external_uses_count += 1;
        let Some((_action, git_ref)) = target.split_once('@') else {
            panic!("external action `{target}` must pin a commit SHA with `@<sha>`");
        };
        assert!(
            is_40_hex(git_ref),
            "external action `{target}` must be pinned to a full 40-char commit SHA, got `{git_ref}`"
        );
    }
    assert!(
        external_uses_count >= 3,
        "expected at least 3 external pinned actions (checkout, cache/rust-cache, rust-toolchain)"
    );

    // Downloaded artifacts must be checksum-verified before use.
    assert!(
        combined.contains("sha256sum"),
        "CI workflow must verify downloaded FFmpeg SDK and ael binaries with sha256sum"
    );

    // No untrusted PR metadata shell interpolation.
    for dangerous_expr in [
        "github.event.pull_request.title",
        "github.event.pull_request.body",
        "github.head_ref",
        "github.event.comment.body",
    ] {
        assert!(
            !combined.contains(dangerous_expr),
            "CI workflow must not interpolate untrusted expression `{dangerous_expr}`"
        );
    }
}
