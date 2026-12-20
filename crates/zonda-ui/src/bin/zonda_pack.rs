//! Release packaging & signing CLI for Zonda built on `rune-update`'s deterministic `.tar.zst`
//! packer, `rnpatch-v1` binary delta generator, and Ed25519 `schema: 1` manifest signer.

#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rune_update::delta::{DiffOptions, create_patch};
use rune_update::model::PatchFormat;
use rune_update::packaging::manifest::{
    DeltaArtifactInput, ManifestBuildInput, TargetArtifactInput, build_and_sign_manifest,
    generate_keypair, sha256_reader,
};
use rune_update::tar_zst::{MAX_WINDOW_LOG, PackOptions, pack_dir};
#[path = "../updater_identity.rs"]
mod updater_identity;

use updater_identity::{APP_ARTIFACT, APP_SLUG, parse_ed25519_public_keys};

const HELP: &str = "\
Usage: zonda-pack <command> [options]

Commands:
  pack-dir <src-dir> <out.tar.zst> [--level <1..22>]
      Deterministically pack a staged bundle directory into a rune-update .tar.zst archive.
  delta <old-dir> <new-dir> <out.rnpatch> [--from-sha256 <hex>] [--to-sha256 <hex>] [--level <1..22>]
      Generate a verified rnpatch-v1 binary delta patch between two bundle directories.
  keygen [--out <seed-file>]
      Generate an Ed25519 signing seed and print its public verifying key.
  manifest --version <ver> --channel <ch> --sequence <u64>
           --target <key>=<file>[@<url>] [--patch <target>:<from_sha256>=<file>[@<url>]]
           [--key-env <VAR> | --key-file <path>] [--notes <text>] [-o <latest.json>]
      Hash release artifacts and emit an Ed25519-signed schema: 1 latest.json manifest.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            let _ = writeln!(std::io::stderr(), "zonda-pack error: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let Some((cmd, rest)) = args.split_first() else {
        return Err("missing subcommand (run `zonda-pack --help`)".to_owned());
    };
    match cmd.as_str() {
        "-h" | "--help" | "help" => {
            let _ = write!(std::io::stdout(), "{HELP}");
            Ok(())
        }
        "pack-dir" => cmd_pack_dir(rest),
        "delta" => cmd_delta(rest),
        "keygen" => cmd_keygen(rest),
        "manifest" => cmd_manifest(rest),
        other => Err(format!("unknown subcommand `{other}`")),
    }
}

fn cmd_pack_dir(args: &[String]) -> Result<(), String> {
    let Some(src) = args.first() else {
        return Err("pack-dir requires <src-dir> <out.tar.zst>".to_owned());
    };
    let Some(out) = args.get(1) else {
        return Err("pack-dir requires <src-dir> <out.tar.zst>".to_owned());
    };
    let mut level = 19i32;
    let mut i = 2usize;
    while let Some(flag) = args.get(i) {
        if flag == "--level" {
            i += 1;
            let raw = args
                .get(i)
                .ok_or_else(|| "--level requires an integer value".to_owned())?;
            level = raw
                .parse::<i32>()
                .map_err(|_| format!("invalid --level `{raw}`"))?;
            if !(1..=22).contains(&level) {
                return Err(format!("--level must be in 1..=22, got {level}"));
            }
        } else {
            return Err(format!("unexpected argument `{flag}`"));
        }
        i += 1;
    }

    let opts = PackOptions {
        root_prefix: None,
        zstd_level: level,
        window_log: MAX_WINDOW_LOG,
        symlinks: false,
        portable_names: true,
    };
    let out_path = Path::new(out);
    let stats = pack_dir(Path::new(src), out_path, &opts)
        .map_err(|e| format!("pack-dir failed: {e}"))?;
    let mut file = File::open(out_path)
        .map_err(|e| format!("open packed archive `{}`: {e}", out_path.display()))?;
    let (size, checksum) =
        sha256_reader(&mut file).map_err(|e| format!("hash packed archive: {e}"))?;
    let _ = writeln!(
        std::io::stdout(),
        "packed {} files ({} bytes uncompressed -> {} bytes compressed) sha256={}",
        stats.files,
        stats.uncompressed_bytes,
        size,
        checksum.to_hex()
    );
    Ok(())
}

fn cmd_delta(args: &[String]) -> Result<(), String> {
    let Some(old_dir) = args.first() else {
        return Err("delta requires <old-dir> <new-dir> <out.rnpatch>".to_owned());
    };
    let Some(new_dir) = args.get(1) else {
        return Err("delta requires <old-dir> <new-dir> <out.rnpatch>".to_owned());
    };
    let Some(out_path) = args.get(2) else {
        return Err("delta requires <old-dir> <new-dir> <out.rnpatch>".to_owned());
    };
    let mut opts = DiffOptions::default();
    let mut i = 3usize;
    while let Some(flag) = args.get(i) {
        match flag.as_str() {
            "--from-sha256" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--from-sha256 requires a value".to_owned())?;
                opts.from_sha256 = Some(v.clone());
            }
            "--to-sha256" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| "--to-sha256 requires a value".to_owned())?;
                opts.to_sha256 = Some(v.clone());
            }
            "--level" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| "--level requires a value".to_owned())?;
                let parsed = raw
                    .parse::<i32>()
                    .map_err(|_| format!("invalid --level `{raw}`"))?;
                if !(1..=22).contains(&parsed) {
                    return Err(format!("--level must be in 1..=22, got {parsed}"));
                }
                opts.zstd_level = parsed;
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
        i += 1;
    }

    let stats = create_patch(
        Path::new(old_dir),
        Path::new(new_dir),
        Path::new(out_path),
        &opts,
    )?;
    let _ = writeln!(
        std::io::stdout(),
        "delta {} copied, {} patched, {} replaced ({} bytes) sha256={}",
        stats.copied_files,
        stats.patched_files,
        stats.replaced_files,
        stats.patch_file_bytes,
        stats.patch_sha256
    );
    Ok(())
}

fn cmd_keygen(args: &[String]) -> Result<(), String> {
    let mut out_path: Option<PathBuf> = None;
    let mut i = 0usize;
    while let Some(flag) = args.get(i) {
        match flag.as_str() {
            "-o" | "--out" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| "--out requires a path".to_owned())?;
                out_path = Some(PathBuf::from(val));
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
        i += 1;
    }

    let keypair = generate_keypair().map_err(|e| format!("keygen failed: {e}"))?;
    let secret_b64 = keypair.secret_key_base64();
    let pub_hex = keypair.public_key_hex();
    let pub_b64 = keypair.public_key_base64();

    if let Some(ref seed_path) = out_path {
        if let Some(parent) = seed_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create parent `{}`: {e}", parent.display()))?;
        }
        let mut content = String::with_capacity(secret_b64.len() + 1);
        content.push_str(secret_b64.as_str());
        content.push('\n');
        fs::write(seed_path, content.as_bytes())
            .map_err(|e| format!("write seed file `{}`: {e}", seed_path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(seed_path, fs::Permissions::from_mode(0o600));
        }
        let _ = writeln!(std::io::stdout(), "seed_file: {}", seed_path.display());
    } else {
        let _ = writeln!(
            std::io::stdout(),
            "secret_key_base64: {}",
            secret_b64.as_str()
        );
    }
    let _ = writeln!(std::io::stdout(), "public_key_hex: {pub_hex}");
    let _ = writeln!(std::io::stdout(), "public_key_base64: {pub_b64}");
    Ok(())
}

struct RawTarget {
    key: String,
    file: PathBuf,
    url: String,
}

struct RawPatch {
    target_key: String,
    from_sha256: String,
    file: PathBuf,
    url: String,
}

fn cmd_manifest(args: &[String]) -> Result<(), String> {
    let mut version: Option<String> = None;
    let mut channel = "stable".to_owned();
    let mut sequence: Option<u64> = None;
    let mut notes: Option<String> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut key_env: Option<String> = None;
    let mut key_file: Option<PathBuf> = None;
    let mut raw_targets: Vec<RawTarget> = Vec::new();
    let mut raw_patches: Vec<RawPatch> = Vec::new();

    let mut i = 0usize;
    while let Some(flag) = args.get(i) {
        let next = |idx: &mut usize, name: &str| -> Result<String, String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| format!("{name} requires a non-empty value"))
        };
        match flag.as_str() {
            "--version" => version = Some(next(&mut i, "--version")?),
            "--channel" => channel = next(&mut i, "--channel")?,
            "--sequence" => {
                let raw = next(&mut i, "--sequence")?;
                sequence = Some(
                    raw.parse::<u64>()
                        .map_err(|_| format!("invalid --sequence `{raw}`"))?,
                );
            }
            "--notes" => notes = Some(next(&mut i, "--notes")?),
            "-o" | "--out" => out_path = Some(PathBuf::from(next(&mut i, "--out")?)),
            "--key-env" => key_env = Some(next(&mut i, "--key-env")?),
            "--key-file" => key_file = Some(PathBuf::from(next(&mut i, "--key-file")?)),
            "--target" => {
                let spec = next(&mut i, "--target")?;
                raw_targets.push(parse_target_spec(&spec)?);
            }
            "--patch" => {
                let spec = next(&mut i, "--patch")?;
                raw_patches.push(parse_patch_spec(&spec)?);
            }
            other => return Err(format!("unexpected argument `{other}`")),
        }
        i += 1;
    }

    if key_env.is_some() && key_file.is_some() {
        return Err("--key-env and --key-file are mutually exclusive".to_owned());
    }
    let version = version.ok_or_else(|| "--version is required".to_owned())?;
    let sequence = sequence.ok_or_else(|| "--sequence is required".to_owned())?;
    if raw_targets.is_empty() {
        return Err("at least one --target is required".to_owned());
    }

    let signing_seed: Option<[u8; 32]> = if let Some(var) = key_env {
        let raw = std::env::var(&var)
            .map_err(|_| format!("signing key environment variable `{var}` is unset"))?;
        Some(decode_seed(&raw)?)
    } else if let Some(path) = key_file {
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("read signing key `{}`: {e}", path.display()))?;
        Some(decode_seed(&raw)?)
    } else {
        None
    };

    let mut patches_by_target: BTreeMap<String, Vec<DeltaArtifactInput>> = BTreeMap::new();
    for p in raw_patches {
        let mut f = File::open(&p.file)
            .map_err(|e| format!("open patch `{}`: {e}", p.file.display()))?;
        let (size, checksum) =
            sha256_reader(&mut f).map_err(|e| format!("hash patch `{}`: {e}", p.file.display()))?;
        patches_by_target
            .entry(p.target_key)
            .or_default()
            .push(DeltaArtifactInput {
                format: PatchFormat::RunePatchV1,
                url: p.url,
                size,
                checksum,
                from_sha256: p.from_sha256,
                to_sha256: None,
            });
    }

    let mut targets = Vec::with_capacity(raw_targets.len());
    for t in raw_targets {
        let mut f = File::open(&t.file)
            .map_err(|e| format!("open target `{}`: {e}", t.file.display()))?;
        let (size, checksum) = sha256_reader(&mut f)
            .map_err(|e| format!("hash target `{}`: {e}", t.file.display()))?;
        let patches = patches_by_target.remove(&t.key).unwrap_or_default();
        targets.push(TargetArtifactInput {
            target_key: t.key,
            url: t.url,
            size,
            checksum,
            patches,
        });
    }

    let input = ManifestBuildInput {
        app: APP_SLUG.to_owned(),
        artifact: APP_ARTIFACT.to_owned(),
        channel,
        sequence,
        version,
        rollout_percent: 100,
        required: false,
        notes,
        targets,
    };

    let json = build_and_sign_manifest(&input, signing_seed.as_ref())
        .map_err(|e| format!("build manifest failed: {e}"))?;

    if let Some(ref dest) = out_path {
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create parent `{}`: {e}", parent.display()))?;
        }
        fs::write(dest, json.as_bytes())
            .map_err(|e| format!("write manifest `{}`: {e}", dest.display()))?;
    } else {
        let _ = write!(std::io::stdout(), "{json}");
    }
    Ok(())
}

fn parse_target_spec(spec: &str) -> Result<RawTarget, String> {
    let (key, rhs) = spec
        .split_once('=')
        .ok_or_else(|| format!("invalid --target `{spec}`: expected <key>=<file>[@<url>]"))?;
    let (file_str, url) = match rhs.split_once('@') {
        Some((f, u)) => (f, u.to_owned()),
        None => {
            let name = Path::new(rhs)
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| format!("invalid target file `{rhs}`"))?;
            (rhs, name.to_owned())
        }
    };
    Ok(RawTarget {
        key: key.trim().to_owned(),
        file: PathBuf::from(file_str.trim()),
        url: url.trim().to_owned(),
    })
}

fn parse_patch_spec(spec: &str) -> Result<RawPatch, String> {
    let (lhs, rhs) = spec.split_once('=').ok_or_else(|| {
        format!("invalid --patch `{spec}`: expected <target>:<from_sha256>=<file>[@<url>]")
    })?;
    let (target_key, from_sha256) = lhs.split_once(':').ok_or_else(|| {
        format!("invalid --patch `{spec}`: expected <target>:<from_sha256>=<file>[@<url>]")
    })?;
    let (file_str, url) = match rhs.split_once('@') {
        Some((f, u)) => (f, u.to_owned()),
        None => {
            let name = Path::new(rhs)
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| format!("invalid patch file `{rhs}`"))?;
            (rhs, name.to_owned())
        }
    };
    Ok(RawPatch {
        target_key: target_key.trim().to_owned(),
        from_sha256: from_sha256.trim().to_owned(),
        file: PathBuf::from(file_str.trim()),
        url: url.trim().to_owned(),
    })
}

fn decode_seed(raw: &str) -> Result<[u8; 32], String> {
    let keys = parse_ed25519_public_keys(raw.trim())?;
    let Some(first) = keys.first().copied() else {
        return Err("signing seed was empty".to_owned());
    };
    if keys.len() != 1 {
        return Err("expected a single 32-byte Ed25519 signing seed".to_owned());
    }
    Ok(first)
}
