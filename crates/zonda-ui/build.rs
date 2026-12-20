//! Build script for `zonda-ui` / `zonda-setup`:
//! - Tracks compile-time updater metadata environment variables (`ZONDA_UPDATE_*`).
//! - Enables `cfg(zonda_embedded_setup_payload)` when `ZONDA_SETUP_PAYLOAD` points at a `.tar.zst`
//!   bundle archive so `zonda-setup` embeds it as a single self-contained installer executable.

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo::rustc-check-cfg=cfg(zonda_embedded_setup_payload)");
    for var in [
        "ZONDA_UPDATE_VERSION",
        "ZONDA_UPDATE_CHANNEL",
        "ZONDA_UPDATE_PUBLIC_KEYS",
        "ZONDA_UPDATE_GITHUB_OWNER",
        "ZONDA_UPDATE_GITHUB_REPO",
        "ZONDA_SETUP_PAYLOAD",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }

    // Embed the Windows application manifest (Common Controls v6 for TaskDialogIndirect and
    // requestedExecutionLevel=asInvoker so `Zonda-Setup-*.exe` does not trigger UAC Installer
    // Detection) into both Windows GUI binaries (`zonda-ui` and `zonda-setup`).
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os == "windows"
        && target_env == "msvc"
        && let Ok(manifest_dir) = std::env::var("CARGO_MANIFEST_DIR")
    {
        let manifest = PathBuf::from(manifest_dir).join("windows.manifest");
        if !manifest.is_file() {
            println!(
                "cargo:warning=missing Windows application manifest: {}",
                manifest.display()
            );
            std::process::exit(1);
        }
        println!("cargo:rerun-if-changed={}", manifest.display());
        for bin in ["zonda-ui", "zonda-setup", "zonda-pack"] {
            println!("cargo::rustc-link-arg-bin={bin}=/MANIFEST:EMBED");
            println!("cargo::rustc-link-arg-bin={bin}=/MANIFESTUAC:NO");
            println!(
                "cargo::rustc-link-arg-bin={bin}=/MANIFESTINPUT:{}",
                manifest.display()
            );
        }
    }

    if let Ok(raw) = std::env::var("ZONDA_SETUP_PAYLOAD") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let path = Path::new(trimmed);
            if !path.is_file() {
                println!(
                    "cargo:warning=ZONDA_SETUP_PAYLOAD does not point to an existing file: {}",
                    path.display()
                );
                std::process::exit(1);
            }
            println!("cargo:rerun-if-changed={}", path.display());
            println!("cargo:rustc-cfg=zonda_embedded_setup_payload");
        }
    }
}
