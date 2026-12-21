//! Lightweight product identity, key decoding, and CLI daemon-stop helpers shared by
//! `zonda-ui`, `zonda-setup`, and `zonda-pack` without pulling `libzonda_ui` (and transitively
//! `zonda-media` / FFmpeg DLLs) into the standalone installer or packaging CLI on Windows.
#![allow(dead_code)]

use std::path::Path;
use std::process::{Command, Stdio};

use rune_update::model::BuildChannel;
use rune_update::win_install::ProductSpec;

pub const APP_NAME: &str = "Zonda";
pub const APP_SLUG: &str = "zonda";
pub const BUNDLE_ID: &str = "com.zonda.studio";
pub const APP_ARTIFACT: &str = "desktop";
pub const APP_SCHEME: &str = "zonda";
pub const APP_PUBLISHER: &str = "Zonda";
pub const APP_HOMEPAGE: &str = "https://github.com/nicolasLuduena/zonda";
pub const DEFAULT_GITHUB_OWNER: &str = "nicolasLuduena";
pub const DEFAULT_GITHUB_REPO: &str = "zonda";
pub const WINDOWS_EXE_NAME: &str = "Zonda.exe";
pub const UNIX_EXE_NAME: &str = "zonda-ui";
pub const HELPER_PREFIX: &str = "zonda-update-helper-";
pub const UPDATER_STORE_FILENAME: &str = "updater-state.json";

/// Build version embedded at compile time (`ZONDA_UPDATE_VERSION` or workspace Cargo version).
pub fn build_version() -> &'static str {
    option_env!("ZONDA_UPDATE_VERSION")
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// Parses a release channel string (`stable`, `beta`, `dev`, `local`) into a [`BuildChannel`].
pub fn parse_build_channel(raw: &str) -> Option<BuildChannel> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "stable" => Some(BuildChannel::Stable),
        "beta" => Some(BuildChannel::Beta),
        "dev" | "nightly" => Some(BuildChannel::Dev),
        "local" => Some(BuildChannel::Local),
        _ => None,
    }
}

/// Build release channel embedded at compile time (`ZONDA_UPDATE_CHANNEL`).
/// Defaults to `BuildChannel::Local` in debug builds and `BuildChannel::Stable` in release builds.
pub fn build_channel() -> BuildChannel {
    if let Some(raw) = option_env!("ZONDA_UPDATE_CHANNEL")
        && let Some(parsed) = parse_build_channel(raw)
    {
        return parsed;
    }
    if cfg!(debug_assertions) {
        BuildChannel::Local
    } else {
        BuildChannel::Stable
    }
}

/// Single-line version banner expected by `rune-update`'s post-stage verification (`--version`).
pub fn version_banner() -> String {
    format_version_banner(build_version(), build_channel())
}

/// Formats a canonical `rune-update` version banner: `zonda <version> (<channel>)`.
pub fn format_version_banner(version: &str, channel: BuildChannel) -> String {
    format!("{APP_SLUG} {} ({})", version.trim(), channel.as_str())
}

/// GitHub `(owner, repo)` pair hosting Zonda releases and signed `latest.json` manifests.
pub fn github_release_repo() -> (&'static str, &'static str) {
    let owner = option_env!("ZONDA_UPDATE_GITHUB_OWNER")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_GITHUB_OWNER);
    let repo = option_env!("ZONDA_UPDATE_GITHUB_REPO")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_GITHUB_REPO);
    (owner, repo)
}

/// Canonical Windows/cross-platform [`ProductSpec`] shared by `zonda-ui`, `zonda-setup`, and
/// `rune-update`'s Windows supervisor.
pub fn zonda_product_spec(version: &str, channel: BuildChannel) -> ProductSpec {
    let exe_name = if cfg!(windows) {
        WINDOWS_EXE_NAME
    } else {
        UNIX_EXE_NAME
    };
    zonda_product_spec_for_exe(version, channel, exe_name)
}

/// Constructs Zonda's [`ProductSpec`] with an explicit executable filename (useful for cross-OS
/// packaging and unit tests).
pub fn zonda_product_spec_for_exe(
    version: &str,
    channel: BuildChannel,
    exe_name: &str,
) -> ProductSpec {
    let feed_ch = channel.default_feed_channel();
    ProductSpec::new(APP_NAME, BUNDLE_ID, exe_name, version)
        .with_folder(APP_NAME)
        .with_family(BUNDLE_ID, Vec::new())
        .with_scheme(APP_SCHEME)
        .with_app_artifact(APP_SLUG, APP_ARTIFACT)
        .with_channels(channel.as_str(), feed_ch)
        .with_publisher(APP_PUBLISHER)
        .with_homepage(APP_HOMEPAGE)
        .with_allowed_existing_exes(vec!["zondad.exe".to_owned(), "zonda-cli.exe".to_owned()])
}

/// Decodes comma- or whitespace-separated Ed25519 verifying keys (64-char hex or standard base64).
pub fn parse_ed25519_public_keys(raw: &str) -> Result<Vec<[u8; 32]>, String> {
    let mut keys = Vec::new();
    for token in raw
        .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let key = decode_single_public_key(token)?;
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    Ok(keys)
}

fn decode_single_public_key(token: &str) -> Result<[u8; 32], String> {
    if token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = [0u8; 32];
        let bytes = token.as_bytes();
        for (i, slot) in out.iter_mut().enumerate() {
            let hi = bytes.get(i * 2).copied().and_then(hex_nibble);
            let lo = bytes.get(i * 2 + 1).copied().and_then(hex_nibble);
            match (hi, lo) {
                (Some(h), Some(l)) => *slot = (h << 4) | l,
                _ => return Err(format!("invalid hex Ed25519 public key `{token}`")),
            }
        }
        return Ok(out);
    }

    let decoded = decode_base64_32(token)
        .map_err(|reason| format!("invalid Ed25519 public key `{token}`: {reason}"))?;
    Ok(decoded)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_base64_32(input: &str) -> Result<[u8; 32], &'static str> {
    let bytes = input.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return Err("unexpected base64 length");
    }
    let mut out = Vec::with_capacity(36);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    let mut saw_padding = false;
    for &b in bytes {
        if b == b'=' {
            saw_padding = true;
            continue;
        }
        if saw_padding {
            return Err("non-trailing base64 padding");
        }
        let val: u32 = match b {
            b'A'..=b'Z' => u32::from(b - b'A'),
            b'a'..=b'z' => u32::from(b - b'a' + 26),
            b'0'..=b'9' => u32::from(b - b'0' + 52),
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return Err("non-base64 character"),
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    if out.len() != 32 {
        return Err("decoded key must be exactly 32 bytes");
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&out);
    Ok(key)
}

/// Invokes a sibling `zonda-cli.exe` / `zonda` `daemon stop` if present beside the install root.
pub fn stop_daemon_via_cli(runtime_dir: Option<&Path>, exe_dir: Option<&Path>) {
    if let Some(dir) = exe_dir {
        let cli_name = if cfg!(windows) {
            "zonda-cli.exe"
        } else {
            "zonda"
        };
        let cli = dir.join(cli_name);
        if cli.is_file() {
            let mut cmd = Command::new(&cli);
            cmd.args(["daemon", "stop"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Some(rt_dir) = runtime_dir {
                cmd.arg("--runtime-dir").arg(rt_dir);
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            let _ = cmd.status();
        }
    }
}
