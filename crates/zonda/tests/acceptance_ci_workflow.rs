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
                let content =
                    fs::read_to_string(&action_file).expect("read local composite action");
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
        "node .github/pdd-kit/trust-gate.mjs verus",
    ] {
        assert!(
            combined.contains(required_cmd),
            "CI workflow must execute required verification command `{required_cmd}`"
        );
    }
    assert!(
        ci_yaml.contains("architecture-check"),
        "CI workflow must keep the architecture-check suite (covered by `cargo test --workspace`)"
    );
}

#[test]
fn ci_workflow_provisions_and_caches_pinned_ffmpeg_9_libclang_and_lavapipe() {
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
}

#[test]
fn ci_workflow_includes_verus_and_lavapipe_smoke_checks() {
    let (_ci_yaml, combined) = read_workflow_and_local_actions();

    assert!(
        combined.contains("verus --version"),
        "CI workflow must include a `verus --version` smoke check"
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
fn ci_workflow_runs_pinned_verus_trust_gate_and_removes_ael() {
    let root = repo_root();
    let ci_yaml = fs::read_to_string(root.join(".github").join("workflows").join("ci.yml"))
        .expect("read .github/workflows/ci.yml");
    let action_yaml = fs::read_to_string(
        root.join(".github")
            .join("actions")
            .join("setup-zonda-ci")
            .join("action.yml"),
    )
    .expect("read .github/actions/setup-zonda-ci/action.yml");

    for (name, content) in [
        ("ci.yml", &ci_yaml),
        ("setup-zonda-ci/action.yml", &action_yaml),
    ] {
        assert!(
            !content.to_lowercase().contains("ael"),
            "{name} must not contain any `ael` references"
        );
    }

    assert!(
        ci_yaml.contains("architecture-check"),
        "ci.yml must keep the architecture-check suite"
    );
    assert!(
        ci_yaml.contains("cargo test --workspace"),
        "architecture-check must be executed via `cargo test --workspace` without duplicating test runs"
    );
    assert!(
        ci_yaml.contains("~/.pdd-kit/verus/targets"),
        "verus-trust-gate must cache ~/.pdd-kit/verus/targets so Verus dependencies are reused across runs"
    );

    assert!(
        ci_yaml.contains("verus-trust-gate"),
        "ci.yml must include a dedicated `verus-trust-gate` job"
    );
    assert!(
        ci_yaml.contains("ubuntu-24.04"),
        "verus-trust-gate must run on ubuntu-24.04"
    );
    assert!(
        ci_yaml.contains("0.2026.11.29.f823b28"),
        "verus-trust-gate must pin Verus 0.2026.11.29.f823b28"
    );
    assert!(
        ci_yaml.contains("verus-0.2026.11.29.f823b28-x86-linux.zip"),
        "verus-trust-gate must download the pinned Verus x86-linux release archive"
    );
    assert!(
        ci_yaml.contains("1cb9ec46bb68674a46697f1abb50b2471eda7bd91604cc5fca616821678acb16"),
        "verus-trust-gate must pin the Verus archive SHA-256"
    );
    assert!(
        ci_yaml.contains("sha256sum -c -"),
        "verus-trust-gate must verify the Verus archive with sha256sum before unzipping"
    );
    assert!(
        ci_yaml.contains("actions/cache"),
        "verus-trust-gate must cache the extracted Verus release with actions/cache"
    );
    assert!(
        ci_yaml.contains("VERUS_Z3_PATH"),
        "verus-trust-gate must expose the bundled z3 via VERUS_Z3_PATH"
    );
    assert!(
        ci_yaml.contains("1.100.0"),
        "verus-trust-gate must install Rust 1.100.0 for Verus"
    );
    assert!(
        ci_yaml.contains("rust-src"),
        "verus-trust-gate must install rust-src for Verus's toolchain"
    );
    assert!(
        ci_yaml.contains("verus --version"),
        "verus-trust-gate must smoke-check `verus --version`"
    );
    assert!(
        ci_yaml.contains("node .github/pdd-kit/trust-gate.mjs verus"),
        "verus-trust-gate must run the committed trust gate for every verified crate"
    );
    assert!(
        ci_yaml.contains("[package.metadata.verus]"),
        "verus-trust-gate must discover crates declaring [package.metadata.verus]"
    );
    assert!(
        ci_yaml.contains(concat!("verus", "!|", "vstd", "::")),
        "verus-trust-gate must reject Verus code outside a [package.metadata.verus] crate"
    );
    assert!(
        ci_yaml.contains("[ -n \"$crates\" ]"),
        "verus-trust-gate must fail if no [package.metadata.verus] crates are discovered"
    );
}

#[test]
fn ci_workflow_supports_ui_headless_ci_and_release_and_e2e_without_120hz_gate() {
    let (ci_yaml, combined) = read_workflow_and_local_actions();

    assert!(
        ci_yaml.contains("ui-headless-ci"),
        "ci.yml must include a `ui-headless-ci` step/suite matching docs/agents/verification.md"
    );
    assert!(
        !non_comment_lines(&ci_yaml)
            .iter()
            .any(|l| l.contains("cargo test -p zonda-ui")),
        "ci.yml must not duplicate `cargo test -p zonda-ui` outside `cargo test --workspace`"
    );
    assert!(
        ci_yaml.contains("release-and-e2e"),
        "ci.yml must include a `release-and-e2e` job/suite matching docs/agents/verification.md"
    );
    assert!(
        ci_yaml.contains("github.event_name == 'schedule' || github.event_name == 'workflow_dispatch'"),
        "release-and-e2e must be gated to nightly schedule and manual workflow_dispatch (not per-push main CI)"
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
        "CI workflow must verify downloaded FFmpeg SDK and Verus archives with sha256sum"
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

#[test]
fn release_changeset_workflow_automates_rolling_release_pr_with_pinned_actions() {
    let root = repo_root();
    let rel_path = root
        .join(".github")
        .join("workflows")
        .join("release-changeset.yml");
    let rel_yaml =
        fs::read_to_string(&rel_path).expect("read .github/workflows/release-changeset.yml");
    let rel_lines = non_comment_lines(&rel_yaml);

    assert!(
        rel_lines.iter().any(|l| l.starts_with("push:")),
        "release-changeset.yml must trigger automatically on push to main"
    );
    assert!(
        rel_lines.iter().any(|l| l.starts_with("workflow_dispatch:")),
        "release-changeset.yml must keep workflow_dispatch for manual triggers and version overrides"
    );
    assert!(
        rel_yaml.contains("has_changesets"),
        "release-changeset.yml must check for pending changesets before installing Rust"
    );
    assert!(
        rel_yaml.contains("BRANCH=\"chore/release\""),
        "release-changeset.yml must maintain a single rolling chore/release branch"
    );
    assert!(
        rel_yaml.contains("secrets.RELEASE_PR_TOKEN || github.token"),
        "release-changeset.yml must support optional RELEASE_PR_TOKEN with github.token fallback"
    );

    let mut external_uses_count = 0usize;
    for line in &rel_lines {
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
            panic!("external action `{target}` in release-changeset.yml must pin a commit SHA");
        };
        assert!(
            is_40_hex(git_ref),
            "external action `{target}` in release-changeset.yml must be pinned to a 40-char SHA, got `{git_ref}`"
        );
    }
    assert!(
        external_uses_count >= 2,
        "expected at least 2 external pinned actions in release-changeset.yml"
    );
}

#[test]
fn ci_workflow_shards_ui_tests_with_pinned_nextest_and_optimized_dev_deps() {
    let root = repo_root();
    let (ci_yaml, combined) = read_workflow_and_local_actions();
    let cargo_toml = fs::read_to_string(root.join("Cargo.toml")).expect("read Cargo.toml");
    let nextest_toml = fs::read_to_string(root.join(".config").join("nextest.toml"))
        .expect("read .config/nextest.toml");

    // External dev/test dependencies are optimized while workspace crates remain fast-rebuild dev.
    assert!(
        cargo_toml.contains("[profile.dev.package.\"*\"]")
            && cargo_toml.contains("opt-level = 2"),
        "Cargo.toml must optimize external dev/test dependencies via [profile.dev.package.\"*\"] opt-level = 2"
    );

    // .config/nextest.toml defines default/ci profiles and bundles workspace helper binaries.
    for required in [
        "[profile.default]",
        "[profile.ci]",
        "fail-fast = false",
        "debug/zondad",
        "debug/zonda",
        "debug/zonda-mock-acp",
        "debug/zonda-mock-whisper",
    ] {
        assert!(
            nextest_toml.contains(required),
            ".config/nextest.toml must contain `{required}`"
        );
    }

    // Pinned cargo-nextest binary with SHA-256 verification and Mesa shader cache.
    assert!(
        combined.contains("0.9.154")
            && combined.contains("4168dffaa1d41dd9490c7027e4f59fe654d0a139cebcc96bf418d42c7c4b0e31"),
        "setup-zonda-ci must pin cargo-nextest 0.9.154 with its SHA-256 digest"
    );
    assert!(
        combined.contains("MESA_SHADER_CACHE_DIR"),
        "setup-zonda-ci must export and cache MESA_SHADER_CACHE_DIR"
    );
    assert!(
        combined.contains("install-rust"),
        "setup-zonda-ci must support install-rust toggle for runtime-only shards"
    );

    // Parallel CI job topology: lint-and-core, ui-build, and 4-shard runtime-only ui-tests.
    for required in [
        "lint-and-core:",
        "cargo nextest run --profile ci --workspace --exclude zonda-ui",
        "ui-build:",
        "cargo nextest archive --profile ci -p zonda-ui",
        "ui-tests:",
        "install-rust: \"false\"",
        "cargo-nextest nextest run",
        "--archive-file",
        "--partition",
        "LP_NUM_THREADS: \"2\"",
    ] {
        assert!(
            ci_yaml.contains(required),
            "ci.yml must contain `{required}` for parallel sharded CI"
        );
    }
}
