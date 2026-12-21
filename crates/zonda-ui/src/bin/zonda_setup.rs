//! Pure-Rust per-user installer powered by `rune-update` (`win_install` + streaming `tar_zst`).
//!
//! Replaces Inno Setup on Windows with a single self-contained executable that:
//! 1. Resolves and validates a safe per-user install root (`%LOCALAPPDATA%\Programs\Zonda` by default).
//! 2. Safely unpacks the Zstandard-compressed `.tar.zst` bundle (`Zonda.exe`, `zondad.exe`,
//!    `zonda-cli.exe`, FFmpeg DLLs) into a sibling staging folder.
//! 3. Stops `zondad` and closes running Zonda processes under the install root.
//! 4. Atomically swaps the staged bundle into place (rolling back on error).
//! 5. Writes `install.json` and registers Start Menu/Desktop shortcuts, Apps & features uninstall
//!    entry (`Zonda.exe --uninstall`), `zonda://` URL scheme, and notification identity via
//!    `rune_update::win_install`.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[path = "../updater_identity.rs"]
mod updater_identity;

use rune_update::tar_zst::{Policy, unpack_file, unpack_slice};
use updater_identity::{build_channel, build_version};

#[cfg(zonda_embedded_setup_payload)]
const EMBEDDED_PAYLOAD: Option<&[u8]> = Some(include_bytes!(env!("ZONDA_SETUP_PAYLOAD")));
#[cfg(not(zonda_embedded_setup_payload))]
const EMBEDDED_PAYLOAD: Option<&[u8]> = None;

const HELP: &str = "\
Usage: zonda-setup [options]

Options:
  --dir <path>          Install into a custom per-user directory
  --payload <file>      Use an external .tar.zst bundle instead of embedded payload
  --desktop-shortcut    Also create a Desktop shortcut (Windows)
  --no-launch           Do not launch Zonda after installing
  --quiet, --silent     Suppress interactive error dialogs
  -V, --version         Print installer version and exit
  -h, --help            Print this help message
";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SetupArgs {
    dir: Option<PathBuf>,
    payload: Option<PathBuf>,
    desktop_shortcut: bool,
    no_launch: bool,
    quiet: bool,
    show_help: bool,
    show_version: bool,
}

fn parse_args(args: &[String]) -> Result<SetupArgs, String> {
    let mut out = SetupArgs::default();
    let mut i = 0usize;
    while let Some(raw) = args.get(i) {
        let (flag, inline) = match raw.split_once('=') {
            Some((f, v)) => (f, Some(v)),
            None => (raw.as_str(), None),
        };
        match flag {
            "-h" | "--help" => {
                out.show_help = true;
            }
            "-V" | "--version" => {
                out.show_version = true;
            }
            "--dir" => {
                let val = next_value(args, &mut i, inline, flag)?;
                out.dir = Some(PathBuf::from(val));
            }
            "--payload" => {
                let val = next_value(args, &mut i, inline, flag)?;
                out.payload = Some(PathBuf::from(val));
            }
            "--desktop-shortcut" => out.desktop_shortcut = true,
            "--no-launch" => out.no_launch = true,
            "--quiet" | "--silent" | "/S" | "/VERYSILENT" | "/SILENT" => out.quiet = true,
            other => return Err(format!("unknown option `{other}`")),
        }
        i += 1;
    }
    Ok(out)
}

fn next_value<'a>(
    args: &'a [String],
    index: &mut usize,
    inline: Option<&'a str>,
    flag: &str,
) -> Result<&'a str, String> {
    if let Some(v) = inline {
        if v.trim().is_empty() {
            return Err(format!("option `{flag}` requires a non-empty value"));
        }
        return Ok(v);
    }
    *index += 1;
    let Some(val) = args.get(*index) else {
        return Err(format!("option `{flag}` requires a value"));
    };
    if val.trim().is_empty() {
        return Err(format!("option `{flag}` requires a non-empty value"));
    }
    Ok(val.as_str())
}

fn unpack_payload_into(payload_path: Option<&Path>, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest)
        .map_err(|e| format!("could not create staging dir `{}`: {e}", dest.display()))?;
    if let Some(path) = payload_path {
        unpack_file(path, dest, Policy::default())
            .map(|_| ())
            .map_err(|e| format!("could not unpack `{}`: {e}", path.display()))
    } else if let Some(bytes) = EMBEDDED_PAYLOAD {
        unpack_slice(bytes, dest, Policy::default())
            .map(|_| ())
            .map_err(|e| format!("could not unpack embedded Zonda bundle: {e}"))
    } else {
        Err(
            "no embedded bundle payload; pass `--payload <zonda.tar.zst>` or build with ZONDA_SETUP_PAYLOAD"
                .to_owned(),
        )
    }
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&raw_args) {
        Ok(a) => a,
        Err(err) => {
            report_error(false, &err);
            return ExitCode::from(2);
        }
    };

    if args.show_help {
        let mut out = std::io::stdout().lock();
        let _ = write!(out, "{HELP}");
        return ExitCode::SUCCESS;
    }

    if args.show_version {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(
            out,
            "zonda-setup {} ({})",
            build_version(),
            build_channel().as_str()
        );
        return ExitCode::SUCCESS;
    }

    match run_install(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            report_error(args.quiet, &err);
            ExitCode::FAILURE
        }
    }
}

fn report_error(quiet: bool, message: &str) {
    let _ = writeln!(std::io::stderr(), "zonda-setup error: {message}");
    #[cfg(windows)]
    if !quiet {
        rune_update::dialog::alert(
            rune_update::dialog::Kind::Error,
            "Zonda Setup Failed",
            message,
        );
    }
    #[cfg(not(windows))]
    let _ = quiet;
}

#[cfg(windows)]
fn run_install(args: &SetupArgs) -> Result<(), String> {
    use std::process::{Command, Stdio};
    use std::time::Duration;

    use rune_update::win_install::{self, InstallLocation};
    use updater_identity::{WINDOWS_EXE_NAME, stop_daemon_via_cli, zonda_product_spec};

    let spec = zonda_product_spec(build_version(), build_channel());
    let loc = InstallLocation::resolve(&spec, args.dir.as_deref())?;
    let root = loc.root().to_path_buf();
    let parent = root
        .parent()
        .ok_or_else(|| format!("install directory `{}` has no parent", root.display()))?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("could not create `{}`: {e}", parent.display()))?;

    let pid = std::process::id();
    let stage_dir = parent.join(format!(".zonda-setup-stage-{pid}"));
    let old_dir = parent.join(format!(".zonda-setup-old-{pid}"));
    let _ = win_install::remove_dir(&stage_dir);
    let _ = win_install::remove_dir(&old_dir);

    let unpack_result = unpack_payload_into(args.payload.as_deref(), &stage_dir);
    if let Err(err) = unpack_result {
        let _ = win_install::remove_dir(&stage_dir);
        return Err(err);
    }

    let staged_exe = stage_dir.join(WINDOWS_EXE_NAME);
    if !staged_exe.is_file() {
        let _ = win_install::remove_dir(&stage_dir);
        return Err(format!(
            "installer payload is missing required executable `{WINDOWS_EXE_NAME}`"
        ));
    }

    // Stop any running `zondad` and Zonda processes under `root` before swapping directories.
    if root.exists() {
        stop_daemon_via_cli(None, Some(&root));
        if loc.running() && !loc.close_running(Duration::from_secs(5), true) {
            let _ = win_install::remove_dir(&stage_dir);
            return Err(format!(
                "Zonda is still running in `{}`; close it and re-run Setup.",
                root.display()
            ));
        }
    }

    loc.revalidate(&spec).inspect_err(|_| {
        let _ = win_install::remove_dir(&stage_dir);
    })?;

    let had_existing = root.exists();
    if had_existing {
        rename_retrying(&root, &old_dir).inspect_err(|_| {
            let _ = win_install::remove_dir(&stage_dir);
        })?;
    }

    if let Err(err) = rename_retrying(&stage_dir, &root) {
        if had_existing {
            let _ = rename_retrying(&old_dir, &root);
        }
        let _ = win_install::remove_dir(&stage_dir);
        return Err(format!(
            "failed to install Zonda into `{}`: {err}",
            root.display()
        ));
    }

    if had_existing {
        let _ = win_install::remove_dir(&old_dir);
    }

    win_install::write_receipt(&spec, &root)?;
    win_install::register(&spec, &root, args.desktop_shortcut)?;

    if !args.no_launch {
        let installed_exe = root.join(WINDOWS_EXE_NAME);
        let _ = Command::new(&installed_exe)
            .current_dir(&root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }

    Ok(())
}

#[cfg(windows)]
fn rename_retrying(from: &Path, to: &Path) -> Result<(), String> {
    use std::time::Duration;

    let mut last_err = None;
    for attempt in 0u32..40 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => {
                last_err = Some(err);
                let delay = if attempt < 15 { 50 } else { 150 };
                std::thread::sleep(Duration::from_millis(delay));
            }
        }
    }
    Err(format!(
        "rename `{}` -> `{}` failed: {}",
        from.display(),
        to.display(),
        last_err
            .map(|e| e.to_string())
            .unwrap_or_else(|| "unknown error".to_owned())
    ))
}

#[cfg(not(windows))]
fn run_install(args: &SetupArgs) -> Result<(), String> {
    let Some(dest) = args.dir.as_deref() else {
        return Err(
            "on non-Windows hosts, pass `--dir <dest>` and `--payload <archive.tar.zst>` to unpack a bundle"
                .to_owned(),
        );
    };
    unpack_payload_into(args.payload.as_deref(), dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_supports_flags_and_inline_values() {
        let raw = vec![
            "--dir=/tmp/zonda".to_owned(),
            "--payload".to_owned(),
            "/tmp/bundle.tar.zst".to_owned(),
            "--desktop-shortcut".to_owned(),
            "--no-launch".to_owned(),
            "--quiet".to_owned(),
        ];
        let parsed = parse_args(&raw).expect("parse setup args");
        assert_eq!(parsed.dir, Some(PathBuf::from("/tmp/zonda")));
        assert_eq!(parsed.payload, Some(PathBuf::from("/tmp/bundle.tar.zst")));
        assert!(parsed.desktop_shortcut);
        assert!(parsed.no_launch);
        assert!(parsed.quiet);
    }

    #[test]
    fn parse_args_rejects_unknown_flag_and_missing_value() {
        assert!(parse_args(&["--bogus".to_owned()]).is_err());
        assert!(parse_args(&["--dir".to_owned()]).is_err());
        assert!(parse_args(&["--payload=".to_owned()]).is_err());
    }
}
