#!/usr/bin/env python3
"""Build, Ed25519-sign, and verify `rune-update` schema 1 `latest.json` release manifests.

Produces the exact JSON layout and 10-field NUL-delimited `rune-update-v1` Ed25519 signatures
verified by Zonda v0.3.0 (`rune-update` `TrustPolicy::verify_target`).

Subcommands:
  build   Hash release target artifacts and emit a deterministic `latest.json` (optionally signed).
  verify  Verify every target signature (and optionally artifact files) in a `latest.json`.
  pubkey  Derive and print the Ed25519 public verifying key from a 32-byte signing seed.
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import re
import secrets
import stat
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Iterable
from urllib.parse import urlsplit

SIGNING_DOMAIN = "rune-update-v1"
APP_SLUG = "zonda"
APP_ARTIFACT = "desktop"
STREAM_CHUNK_BYTES = 64 * 1024

# RFC 8410 ASN.1 DER prefixes for Ed25519 private (PKCS#8 v1) and public (SPKI) keys.
_PKCS8_ED25519_PREFIX = bytes.fromhex("302e020100300506032b657004220420")
_SPKI_ED25519_PREFIX = bytes.fromhex("302a300506032b6570032100")

# Ed25519 field prime p = 2^255 - 19 and subgroup order L = 2^252 + 27742317777372353535851937790883648493.
_ED25519_P = (1 << 255) - 19
_ED25519_L = (1 << 252) + 27742317777372353535851937790883648493

# All 8 canonical small-order (torsion / identity) compressed Ed25519 points, plus the 2 non-canonical
# sign-bit encodings of x = 0 ((0, 1) and (0, -1)), matching `ed25519-dalek` strict verification.
_ED25519_FORBIDDEN_POINTS: frozenset[bytes] = frozenset(
    bytes.fromhex(h)
    for h in (
        "0100000000000000000000000000000000000000000000000000000000000000",  # (0, 1), order 1
        "0100000000000000000000000000000000000000000000000000000000000080",  # non-canonical (0, 1)
        "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",  # (0, -1), order 2
        "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",  # non-canonical (0, -1)
        "0000000000000000000000000000000000000000000000000000000000000000",  # order 4
        "0000000000000000000000000000000000000000000000000000000000000080",  # order 4
        "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a",  # order 8
        "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac03fa",  # order 8
        "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05",  # order 8
        "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc85",  # order 8
    )
)

_HEX64_RE = re.compile(r"^[0-9a-fA-F]{64}$")
_SAFE_FILENAME_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,254}$")


def is_valid_ed25519_point(pt: bytes) -> bool:
    """Return True iff `pt` is a 32-byte canonical non-small-order compressed Ed25519 point."""
    if len(pt) != 32:
        return False
    y = int.from_bytes(pt, "little") & ((1 << 255) - 1)
    if y >= _ED25519_P:
        return False
    if pt in _ED25519_FORBIDDEN_POINTS:
        return False
    return True


def is_valid_ed25519_signature_encoding(sig: bytes) -> bool:
    """Strict RFC 8032 / ed25519-dalek encoding check on (R, S): canonical non-small-order R, S < L."""
    if len(sig) != 64:
        return False
    if not is_valid_ed25519_point(sig[:32]):
        return False
    s_int = int.from_bytes(sig[32:], "little")
    return s_int < _ED25519_L


def decode_key_32(raw: str, label: str = "key") -> bytes:
    """Decode a 32-byte Ed25519 key/seed from 64-char hex or standard/URL-safe base64."""
    token = raw.strip()
    if not token:
        raise ValueError(f"{label} is empty")
    if _HEX64_RE.fullmatch(token):
        return bytes.fromhex(token)
    if len(token) > 64:
        raise ValueError(f"{label} has unexpected length")
    if "=" in token and not token.rstrip("=").count("=") == 0:
        raise ValueError(f"{label} contains non-trailing base64 padding")
    padded = token + ("=" * ((4 - len(token) % 4) % 4))
    # Accept both standard (+/) and URL-safe (-_) base64 alphabets like updater_identity.rs.
    normalized = padded.replace("-", "+").replace("_", "/")
    try:
        decoded = base64.b64decode(normalized, validate=True)
    except Exception as exc:
        raise ValueError(f"invalid base64 {label}: {exc}") from exc
    if len(decoded) != 32:
        raise ValueError(f"{label} must decode to exactly 32 bytes, got {len(decoded)}")
    return decoded


def parse_public_keys(raw: str) -> list[bytes]:
    """Decode comma-, semicolon-, or whitespace-separated 32-byte Ed25519 public keys."""
    keys: list[bytes] = []
    for token in re.split(r"[,;\s]+", raw.strip()):
        if not token:
            continue
        key = decode_key_32(token, "Ed25519 public key")
        if not is_valid_ed25519_point(key):
            raise ValueError("Ed25519 public key is a small-order or non-canonical point")
        if key not in keys:
            keys.append(key)
    if not keys:
        raise ValueError("no Ed25519 public keys provided")
    return keys


def target_signing_message(
    *,
    app: str,
    artifact: str,
    channel: str,
    sequence: int,
    version: str,
    target_key: str,
    size: int,
    sha256_hex: str,
) -> bytes:
    """Canonical 10-field NUL-delimited `rune-update-v1` target signing payload."""
    if not _HEX64_RE.fullmatch(sha256_hex):
        raise ValueError(f"invalid sha256 hex digest: {sha256_hex!r}")
    if sequence < 0 or size <= 0:
        raise ValueError("sequence must be >= 0 and size must be > 0")
    fields = (
        ("domain", SIGNING_DOMAIN),
        ("kind", "target"),
        ("app", app),
        ("artifact", artifact),
        ("channel", channel),
        ("sequence", str(sequence)),
        ("version", version),
        ("target_key", target_key),
        ("size", str(size)),
        ("digest", f"sha256:{sha256_hex.lower()}"),
    )
    out = bytearray()
    for label, value in fields:
        encoded = value.encode("utf-8")
        if any(b < 0x20 or b == 0x7F for b in encoded):
            raise ValueError(f"signing tuple field '{label}' contains NUL or control character")
        out.extend(encoded)
        out.append(0)
    return bytes(out)


def _has_cryptography() -> bool:
    try:
        from cryptography.hazmat.primitives.asymmetric import ed25519  # noqa: F401
        return True
    except ImportError:
        return False


def _sign_ed25519_cryptography(seed: bytes, message: bytes) -> bytes:
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

    return Ed25519PrivateKey.from_private_bytes(seed).sign(message)


def _pubkey_ed25519_cryptography(seed: bytes) -> bytes:
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

    return Ed25519PrivateKey.from_private_bytes(seed).public_key().public_bytes(
        Encoding.Raw, PublicFormat.Raw
    )


def _verify_ed25519_cryptography(pubkey: bytes, message: bytes, signature: bytes) -> bool:
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey

    try:
        Ed25519PublicKey.from_public_bytes(pubkey).verify(signature, message)
        return True
    except Exception:
        return False


def _write_pkcs8_key(path: Path, seed: bytes) -> None:
    """Write a PKCS#8 DER-encoded Ed25519 private seed exclusively with mode 0600."""
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
    if hasattr(os, "O_NOFOLLOW"):
        flags |= os.O_NOFOLLOW
    fd = os.open(path, flags, 0o600)
    with os.fdopen(fd, "wb") as f:
        f.write(_PKCS8_ED25519_PREFIX + seed)


def _sign_ed25519_openssl(seed: bytes, message: bytes) -> bytes:
    with tempfile.TemporaryDirectory(prefix="zonda-ed25519-") as tmp:
        os.chmod(tmp, 0o700)
        key_path = Path(tmp) / "key.der"
        msg_path = Path(tmp) / "msg.bin"
        sig_path = Path(tmp) / "sig.bin"
        _write_pkcs8_key(key_path, seed)
        msg_path.write_bytes(message)
        res = subprocess.run(
            [
                "openssl",
                "pkeyutl",
                "-sign",
                "-inkey",
                str(key_path),
                "-keyform",
                "DER",
                "-rawin",
                "-in",
                str(msg_path),
                "-out",
                str(sig_path),
            ],
            capture_output=True,
            check=False,
        )
        if res.returncode != 0:
            raise RuntimeError(f"openssl ed25519 sign failed: {res.stderr.decode('utf-8', 'replace').strip()}")
        sig = sig_path.read_bytes()
        if len(sig) != 64:
            raise RuntimeError(f"openssl returned {len(sig)}-byte Ed25519 signature, expected 64")
        return sig


def _pubkey_ed25519_openssl(seed: bytes) -> bytes:
    with tempfile.TemporaryDirectory(prefix="zonda-ed25519-") as tmp:
        os.chmod(tmp, 0o700)
        key_path = Path(tmp) / "key.der"
        _write_pkcs8_key(key_path, seed)
        res = subprocess.run(
            [
                "openssl",
                "pkey",
                "-in",
                str(key_path),
                "-inform",
                "DER",
                "-pubout",
                "-outform",
                "DER",
            ],
            capture_output=True,
            check=False,
        )
        if res.returncode != 0:
            raise RuntimeError(f"openssl pubkey failed: {res.stderr.decode('utf-8', 'replace').strip()}")
        der = res.stdout
        if not der.startswith(_SPKI_ED25519_PREFIX) or len(der) != len(_SPKI_ED25519_PREFIX) + 32:
            raise RuntimeError("unexpected SPKI DER length from openssl")
        return der[len(_SPKI_ED25519_PREFIX) :]


def _verify_ed25519_openssl(pubkey: bytes, message: bytes, signature: bytes) -> bool:
    with tempfile.TemporaryDirectory(prefix="zonda-ed25519-") as tmp:
        os.chmod(tmp, 0o700)
        pub_path = Path(tmp) / "pub.der"
        msg_path = Path(tmp) / "msg.bin"
        sig_path = Path(tmp) / "sig.bin"
        pub_path.write_bytes(_SPKI_ED25519_PREFIX + pubkey)
        msg_path.write_bytes(message)
        sig_path.write_bytes(signature)
        res = subprocess.run(
            [
                "openssl",
                "pkeyutl",
                "-verify",
                "-pubin",
                "-inkey",
                str(pub_path),
                "-keyform",
                "DER",
                "-rawin",
                "-in",
                str(msg_path),
                "-sigfile",
                str(sig_path),
            ],
            capture_output=True,
            check=False,
        )
        return res.returncode == 0


def sign_ed25519(seed: bytes, message: bytes, *, backend: str = "auto") -> bytes:
    if len(seed) != 32:
        raise ValueError("Ed25519 seed must be exactly 32 bytes")
    if backend == "cryptography" or (backend == "auto" and _has_cryptography()):
        return _sign_ed25519_cryptography(seed, message)
    if backend in ("auto", "openssl"):
        return _sign_ed25519_openssl(seed, message)
    raise ValueError(f"unknown backend: {backend}")


def pubkey_from_seed(seed: bytes, *, backend: str = "auto") -> bytes:
    if len(seed) != 32:
        raise ValueError("Ed25519 seed must be exactly 32 bytes")
    if backend == "cryptography" or (backend == "auto" and _has_cryptography()):
        return _pubkey_ed25519_cryptography(seed)
    if backend in ("auto", "openssl"):
        return _pubkey_ed25519_openssl(seed)
    raise ValueError(f"unknown backend: {backend}")


def verify_ed25519(pubkey: bytes, message: bytes, signature: bytes, *, backend: str = "auto") -> bool:
    if not is_valid_ed25519_point(pubkey) or not is_valid_ed25519_signature_encoding(signature):
        return False
    if backend == "cryptography" or (backend == "auto" and _has_cryptography()):
        return _verify_ed25519_cryptography(pubkey, message, signature)
    if backend in ("auto", "openssl"):
        return _verify_ed25519_openssl(pubkey, message, signature)
    raise ValueError(f"unknown backend: {backend}")


def sha256_file(path: Path) -> tuple[int, str]:
    """Open a regular non-symlink file with O_NOFOLLOW, verify fstat, and return (size, sha256_hex)."""
    flags = os.O_RDONLY
    if hasattr(os, "O_NOFOLLOW"):
        flags |= os.O_NOFOLLOW
    try:
        fd = os.open(path, flags)
    except OSError as exc:
        raise ValueError(f"target artifact must be a regular non-symlink file: {path} ({exc})") from exc
    h = hashlib.sha256()
    total = 0
    with os.fdopen(fd, "rb") as f:
        st = os.fstat(f.fileno())
        if not stat.S_ISREG(st.st_mode):
            raise ValueError(f"target artifact must be a regular non-symlink file: {path}")
        while True:
            chunk = f.read(STREAM_CHUNK_BYTES)
            if not chunk:
                break
            h.update(chunk)
            total += len(chunk)
    if total == 0:
        raise ValueError(f"target artifact must not be empty: {path}")
    return total, h.hexdigest()


def _validate_target_url(url: str, target_key: str) -> None:
    if not isinstance(url, str) or not url:
        raise ValueError(f"target {target_key!r} missing 'url'")
    if any(ord(ch) < 0x20 or ord(ch) == 0x7F or ch.isspace() for ch in url):
        raise ValueError(f"target {target_key!r} url contains control characters or whitespace")
    if _SAFE_FILENAME_RE.fullmatch(url) and url not in (".", ".."):
        return
    if url.startswith("https://"):
        parts = urlsplit(url)
        if not parts.hostname or parts.username or parts.password:
            raise ValueError(f"target {target_key!r} https url has invalid authority")
        if any(seg in ("", "..") for seg in parts.path.split("/")[1:]):
            raise ValueError(f"target {target_key!r} https url contains empty or traversal path segment")
        return
    raise ValueError(f"target {target_key!r} url must be a plain filename or safe https:// URL: {url!r}")


def parse_target_spec(spec: str) -> tuple[str, Path, str]:
    """Parse `<target_key>=<file>[@<url>]` matching `zonda-pack manifest`, allowing `@` in file paths."""
    if "=" not in spec:
        raise ValueError(f"invalid --target {spec!r}: expected <key>=<file>[@<url>]")
    key, rhs = spec.split("=", 1)
    key = key.strip()
    if not key:
        raise ValueError(f"empty target key in {spec!r}")
    rhs_clean = rhs.strip()
    if not rhs_clean:
        raise ValueError(f"empty file path for target {key!r}")
    # Prefer an exact existing file path when a directory component contains `@` (e.g. build@1/file).
    rhs_path = Path(rhs_clean)
    if rhs_path.exists() or "@" not in rhs_clean:
        file_str = rhs_clean
        url = rhs_path.name
    else:
        file_str, url = rhs_clean.rsplit("@", 1)
        file_str = file_str.strip()
        url = url.strip()
    if not file_str:
        raise ValueError(f"empty file path for target {key!r}")
    _validate_target_url(url, key)
    return key, Path(file_str), url


def build_manifest_json(
    *,
    version: str,
    channel: str,
    sequence: int,
    targets: Iterable[tuple[str, Path, str]],
    signing_seed: bytes | None = None,
    notes: str | None = None,
    app: str = APP_SLUG,
    artifact: str = APP_ARTIFACT,
    rollout_percent: int = 100,
    required: bool = False,
    backend: str = "auto",
) -> str:
    """Build and optionally Ed25519-sign a canonical schema 1 `latest.json` string."""
    for name, val in (("app", app), ("artifact", artifact), ("channel", channel), ("version", version)):
        if not val.strip():
            raise ValueError(f"manifest field '{name}' must not be empty")
    if not isinstance(rollout_percent, int) or isinstance(rollout_percent, bool) or not (0 <= rollout_percent <= 100):
        raise ValueError(f"rollout_percent must be an integer in 0..=100, got {rollout_percent!r}")
    if not isinstance(sequence, int) or isinstance(sequence, bool) or sequence < 0:
        raise ValueError(f"sequence must be a non-negative integer, got {sequence!r}")

    parsed_targets: dict[str, dict[str, object]] = {}
    for target_key, file_path, url in targets:
        if target_key in parsed_targets:
            raise ValueError(f"duplicate target key {target_key!r}")
        _validate_target_url(url, target_key)
        size, digest = sha256_file(file_path)
        entry: dict[str, object] = {
            "url": url,
            "size": size,
            "sha256": digest,
        }
        if signing_seed is not None:
            msg = target_signing_message(
                app=app,
                artifact=artifact,
                channel=channel,
                sequence=sequence,
                version=version,
                target_key=target_key,
                size=size,
                sha256_hex=digest,
            )
            sig_bytes = sign_ed25519(signing_seed, msg, backend=backend)
            entry["signature"] = base64.b64encode(sig_bytes).decode("ascii")
        parsed_targets[target_key] = entry

    if not parsed_targets:
        raise ValueError("manifest must contain at least one target")

    release_doc: dict[str, object] = {
        "version": version,
        "rollout_percent": rollout_percent,
    }
    if required:
        release_doc["required"] = True
    if notes is not None and notes != "":
        release_doc["notes"] = notes
    release_doc["targets"] = {k: parsed_targets[k] for k in sorted(parsed_targets)}

    doc = {
        "schema": 1,
        "app": app,
        "artifact": artifact,
        "channel": channel,
        "sequence": sequence,
        "release": release_doc,
    }
    return json.dumps(doc, indent=2, ensure_ascii=False) + "\n"


def _no_duplicate_keys_hook(pairs: list[tuple[str, object]]) -> dict[str, object]:
    out: dict[str, object] = {}
    for k, v in pairs:
        if k in out:
            raise ValueError(f"manifest JSON contains duplicate key {k!r}")
        out[k] = v
    return out


def _decode_canonical_signature_b64(sig_b64: object, target_key: str) -> bytes:
    if not isinstance(sig_b64, str) or len(sig_b64) != 88:
        raise ValueError(f"target {target_key!r} signature must be canonical 88-char standard base64")
    if any(ch.isspace() for ch in sig_b64):
        raise ValueError(f"target {target_key!r} signature must not contain whitespace")
    try:
        sig_bytes = base64.b64decode(sig_b64, validate=True)
    except Exception as exc:
        raise ValueError(f"target {target_key!r} signature is not valid base64: {exc}") from exc
    if len(sig_bytes) != 64 or base64.b64encode(sig_bytes).decode("ascii") != sig_b64:
        raise ValueError(f"target {target_key!r} signature is not canonical standard base64")
    if not is_valid_ed25519_signature_encoding(sig_bytes):
        raise ValueError(f"target {target_key!r} signature has invalid or small-order R/S encoding")
    return sig_bytes


def verify_manifest(
    raw_json: str,
    public_keys: list[bytes],
    *,
    assets_dir: Path | None = None,
    backend: str = "auto",
) -> dict[str, object]:
    """Strictly verify schema 1 `latest.json` structure, Ed25519 signatures, and optional files."""
    if not public_keys:
        raise ValueError("at least one public key is required")
    for pk in public_keys:
        if not is_valid_ed25519_point(pk):
            raise ValueError("Ed25519 public key is a small-order or non-canonical point")
    doc = json.loads(raw_json, object_pairs_hook=_no_duplicate_keys_hook)
    if not isinstance(doc, dict):
        raise ValueError("manifest root must be a JSON object")
    schema = doc.get("schema")
    if not isinstance(schema, int) or isinstance(schema, bool) or schema != 1:
        raise ValueError(f"unsupported manifest schema: {schema!r}")
    for key in ("app", "artifact", "channel"):
        val = doc.get(key)
        if not isinstance(val, str) or not val.strip():
            raise ValueError(f"manifest missing non-empty string '{key}'")
    sequence = doc.get("sequence")
    if not isinstance(sequence, int) or isinstance(sequence, bool) or sequence < 0:
        raise ValueError("manifest 'sequence' must be a non-negative integer")
    release = doc.get("release")
    if not isinstance(release, dict):
        raise ValueError("manifest missing 'release' object")
    version = release.get("version")
    if not isinstance(version, str) or not version.strip():
        raise ValueError("manifest missing non-empty 'release.version'")
    if "rollout_percent" in release:
        rp = release["rollout_percent"]
        if not isinstance(rp, int) or isinstance(rp, bool) or not (0 <= rp <= 100):
            raise ValueError(f"manifest 'release.rollout_percent' must be an int in 0..=100, got {rp!r}")
    if "required" in release and not isinstance(release["required"], bool):
        raise ValueError("manifest 'release.required' must be a boolean")
    targets = release.get("targets")
    if not isinstance(targets, dict) or not targets:
        raise ValueError("manifest 'release.targets' must be a non-empty object")

    for target_key, target in targets.items():
        if not isinstance(target_key, str) or not target_key.strip() or not isinstance(target, dict):
            raise ValueError(f"invalid target entry {target_key!r}")
        url = target.get("url")
        size = target.get("size")
        sha256_hex = target.get("sha256")
        sig_b64 = target.get("signature")
        _validate_target_url(url, target_key)
        assert isinstance(url, str)
        if not isinstance(size, int) or isinstance(size, bool) or size <= 0:
            raise ValueError(f"target {target_key!r} has invalid 'size'")
        if not isinstance(sha256_hex, str) or not _HEX64_RE.fullmatch(sha256_hex):
            raise ValueError(f"target {target_key!r} has invalid 'sha256'")
        sig_bytes = _decode_canonical_signature_b64(sig_b64, target_key)

        msg = target_signing_message(
            app=doc["app"],
            artifact=doc["artifact"],
            channel=doc["channel"],
            sequence=sequence,
            version=version,
            target_key=target_key,
            size=size,
            sha256_hex=sha256_hex,
        )
        if not any(verify_ed25519(pk, msg, sig_bytes, backend=backend) for pk in public_keys):
            raise ValueError(f"Ed25519 signature verification failed for target {target_key!r}")

        if assets_dir is not None:
            if not _SAFE_FILENAME_RE.fullmatch(url) or url in (".", ".."):
                raise ValueError(f"refusing non-local target url {url!r} when checking assets_dir")
            actual_size, actual_sha = sha256_file(assets_dir / url)
            if actual_size != size or actual_sha != sha256_hex.lower():
                raise ValueError(f"artifact mismatch for target {target_key!r} ({url})")
    return doc


def write_text_atomic_nofollow(out_path: Path, text: str) -> None:
    """Atomically write `text` to `out_path` without following a symlink destination."""
    if out_path.is_symlink():
        raise ValueError(f"refusing to write manifest to symlink destination: {out_path}")
    if out_path.exists() and not out_path.is_file():
        raise ValueError(f"refusing to write manifest to non-regular destination: {out_path}")
    parent = out_path.parent if str(out_path.parent) else Path(".")
    if parent.is_symlink():
        raise ValueError(f"refusing symlink parent directory: {parent}")
    parent.mkdir(parents=True, exist_ok=True)
    tmp_path = parent / f".{out_path.name}.tmp.{os.getpid()}.{secrets.token_hex(6)}"
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
    if hasattr(os, "O_NOFOLLOW"):
        flags |= os.O_NOFOLLOW
    try:
        fd = os.open(tmp_path, flags, 0o644)
        with os.fdopen(fd, "wb") as f:
            f.write(text.encode("utf-8"))
            f.flush()
            os.fsync(f.fileno())
        if out_path.is_symlink():
            raise ValueError(f"refusing to overwrite symlink destination: {out_path}")
        os.replace(tmp_path, out_path)
    except Exception:
        try:
            tmp_path.unlink(missing_ok=True)
        except OSError:
            pass
        raise


def _load_seed(key_env: str | None, key_file: str | None) -> bytes | None:
    if key_env and key_file:
        raise ValueError("--key-env and --key-file are mutually exclusive")
    if key_env:
        raw = os.environ.get(key_env, "")
        if not raw.strip():
            raise ValueError(f"signing key environment variable '{key_env}' is unset or empty")
        return decode_key_32(raw, f"signing seed ({key_env})")
    if key_file:
        raw = Path(key_file).read_text(encoding="utf-8")
        return decode_key_32(raw, f"signing seed ({key_file})")
    return None


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Build, sign, and verify rune-update latest.json manifests")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_build = sub.add_parser("build", help="Hash targets and emit schema 1 latest.json")
    p_build.add_argument("--version", required=True)
    p_build.add_argument("--channel", default="stable")
    p_build.add_argument("--sequence", required=True, type=int)
    p_build.add_argument("--target", action="append", required=True, help="<key>=<file>[@<url>]")
    p_build.add_argument("--notes", default=None)
    p_build.add_argument("--notes-file", default=None)
    p_build.add_argument("--key-env", default=None)
    p_build.add_argument("--key-file", default=None)
    p_build.add_argument("--require-signature", action="store_true")
    p_build.add_argument("-o", "--out", default=None)

    p_verify = sub.add_parser("verify", help="Verify Ed25519 signatures on a schema 1 latest.json")
    p_verify.add_argument("--public-key", required=True, help="Hex or base64 Ed25519 public key(s)")
    p_verify.add_argument("--assets-dir", default=None, help="Verify target files in this directory too")
    p_verify.add_argument("manifest", help="Path to latest.json")

    p_pub = sub.add_parser("pubkey", help="Print the public key for a signing seed")
    p_pub.add_argument("--key-env", default=None)
    p_pub.add_argument("--key-file", default=None)

    args = parser.parse_args(argv)
    try:
        if args.cmd == "build":
            if args.notes and args.notes_file:
                raise ValueError("--notes and --notes-file are mutually exclusive")
            notes = args.notes
            if args.notes_file:
                notes = Path(args.notes_file).read_text(encoding="utf-8").strip() or None
            seed = _load_seed(args.key_env, args.key_file)
            if args.require_signature and seed is None:
                raise ValueError("--require-signature set, but no signing key was provided")
            targets = [parse_target_spec(spec) for spec in args.target]
            text = build_manifest_json(
                version=args.version,
                channel=args.channel,
                sequence=args.sequence,
                targets=targets,
                signing_seed=seed,
                notes=notes,
            )
            if args.out:
                write_text_atomic_nofollow(Path(args.out), text)
            else:
                sys.stdout.write(text)
            return 0

        if args.cmd == "verify":
            pks = parse_public_keys(args.public_key)
            raw = Path(args.manifest).read_text(encoding="utf-8")
            assets = Path(args.assets_dir) if args.assets_dir else None
            doc = verify_manifest(raw, pks, assets_dir=assets)
            release = doc["release"]
            assert isinstance(release, dict)
            targets = release["targets"]
            assert isinstance(targets, dict)
            print(f"verified latest.json v{release['version']} ({len(targets)} targets)")
            return 0

        if args.cmd == "pubkey":
            seed = _load_seed(args.key_env, args.key_file)
            if seed is None:
                raise ValueError("pubkey requires --key-env or --key-file")
            pk = pubkey_from_seed(seed)
            print(f"public_key_hex: {pk.hex()}")
            print(f"public_key_base64: {base64.b64encode(pk).decode('ascii')}")
            return 0
    except Exception as exc:
        print(f"sign-update-manifest error: {exc}", file=sys.stderr)
        return 1
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
