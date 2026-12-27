#!/usr/bin/env python3
"""Unit and adversarial tests for scripts/sign-update-manifest.py."""
from __future__ import annotations

import base64
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve().parent / "sign-update-manifest.py"
SPEC = importlib.util.spec_from_file_location("sign_update_manifest", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)


class SignUpdateManifestTests(unittest.TestCase):
    def test_rfc8032_vector_1_matches_both_backends(self) -> None:
        # RFC 8032 section 7.1 TEST 1 (empty message).
        seed = bytes.fromhex(
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60"
        )
        expected_pub = bytes.fromhex(
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        )
        expected_sig = bytes.fromhex(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155"
            "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        )
        for backend in ("cryptography", "openssl"):
            self.assertEqual(MOD.pubkey_from_seed(seed, backend=backend), expected_pub)
            sig = MOD.sign_ed25519(seed, b"", backend=backend)
            self.assertEqual(sig, expected_sig)
            self.assertTrue(MOD.verify_ed25519(expected_pub, b"", sig, backend=backend))
            bad = bytes([sig[0] ^ 1]) + sig[1:]
            self.assertFalse(MOD.verify_ed25519(expected_pub, b"", bad, backend=backend))

    def test_canonical_signing_tuple_exact_bytes(self) -> None:
        msg = MOD.target_signing_message(
            app="zonda",
            artifact="desktop",
            channel="stable",
            sequence=50848725382,
            version="0.3.0",
            target_key="linux-x64-zst",
            size=111892262,
            sha256_hex="209775024BEE9BCCE4E8C648A39170784C51C5A76176B09D0FC276FA2AF2855A",
        )
        expected = (
            b"rune-update-v1\x00target\x00zonda\x00desktop\x00stable\x00"
            b"50848725382\x000.3.0\x00linux-x64-zst\x00111892262\x00"
            b"sha256:209775024bee9bcce4e8c648a39170784c51c5a76176b09d0fc276fa2af2855a\x00"
        )
        self.assertEqual(msg, expected)

        with self.assertRaises(ValueError):
            MOD.target_signing_message(
                app="zonda\n",
                artifact="desktop",
                channel="stable",
                sequence=1,
                version="0.4.0",
                target_key="linux-x64-zst",
                size=10,
                sha256_hex="00" * 32,
            )

    def test_build_sign_and_verify_roundtrip_and_tamper_rejection(self) -> None:
        seed = bytes(range(32))
        pub_hex = MOD.pubkey_from_seed(seed).hex()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            zst = root / "zonda-0.4.0-linux-x64.tar.zst"
            appimg = root / "Zonda-0.4.0-x86_64.AppImage"
            zst.write_bytes(b"fake-zst-payload")
            appimg.write_bytes(b"fake-appimage-payload")

            manifest = MOD.build_manifest_json(
                version="0.4.0",
                channel="stable",
                sequence=42,
                targets=[
                    ("linux-x64-zst", zst, zst.name),
                    ("linux-x64-appimage", appimg, appimg.name),
                ],
                signing_seed=seed,
                notes="### Changes\n\n- Signed Linux releases",
            )
            doc = json.loads(manifest)
            self.assertEqual(doc["schema"], 1)
            self.assertEqual(doc["app"], "zonda")
            self.assertEqual(doc["artifact"], "desktop")
            self.assertEqual(doc["channel"], "stable")
            self.assertEqual(doc["sequence"], 42)
            self.assertEqual(doc["release"]["version"], "0.4.0")
            self.assertEqual(doc["release"]["rollout_percent"], 100)
            self.assertNotIn("required", doc["release"])
            # Targets are sorted deterministically by target_key.
            self.assertEqual(list(doc["release"]["targets"].keys()), ["linux-x64-appimage", "linux-x64-zst"])

            # Verify with cryptography AND openssl backends.
            pks = MOD.parse_public_keys(pub_hex)
            for backend in ("cryptography", "openssl"):
                MOD.verify_manifest(manifest, pks, assets_dir=root, backend=backend)

            # Cross-check: building with openssl backend produces byte-identical JSON.
            manifest_ossl = MOD.build_manifest_json(
                version="0.4.0",
                channel="stable",
                sequence=42,
                targets=[
                    ("linux-x64-zst", zst, zst.name),
                    ("linux-x64-appimage", appimg, appimg.name),
                ],
                signing_seed=seed,
                notes="### Changes\n\n- Signed Linux releases",
                backend="openssl",
            )
            self.assertEqual(manifest, manifest_ossl)

            # Tampering with version, sequence, size, or signature fails verification.
            tampered_ver = json.loads(manifest)
            tampered_ver["release"]["version"] = "0.4.1"
            with self.assertRaises(ValueError):
                MOD.verify_manifest(json.dumps(tampered_ver), pks)

            tampered_seq = json.loads(manifest)
            tampered_seq["sequence"] = 43
            with self.assertRaises(ValueError):
                MOD.verify_manifest(json.dumps(tampered_seq), pks)

            missing_sig = json.loads(manifest)
            del missing_sig["release"]["targets"]["linux-x64-zst"]["signature"]
            with self.assertRaises(ValueError):
                MOD.verify_manifest(json.dumps(missing_sig), pks)

            # Wrong public key fails verification.
            wrong_pub = MOD.pubkey_from_seed(bytes([7] * 32))
            with self.assertRaises(ValueError):
                MOD.verify_manifest(manifest, [wrong_pub])

            # Symlinked artifact is refused.
            link = root / "link.tar.zst"
            link.symlink_to(zst)
            with self.assertRaises(ValueError):
                MOD.build_manifest_json(
                    version="0.4.0",
                    channel="stable",
                    sequence=42,
                    targets=[("linux-x64-zst", link, "link.tar.zst")],
                    signing_seed=seed,
                )

    def test_cli_build_verify_and_key_env(self) -> None:
        seed = bytes([0xAB] * 32)
        seed_b64 = base64.b64encode(seed).decode("ascii")
        pub_b64 = base64.b64encode(MOD.pubkey_from_seed(seed)).decode("ascii")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            zst = root / "zonda-0.4.0-linux-x64.tar.zst"
            zst.write_bytes(b"cli-test-bundle")
            notes = root / "notes.md"
            notes.write_text("Release 0.4.0\n", encoding="utf-8")
            out = root / "latest.json"

            env = dict(os.environ)
            env["TEST_SIGN_SEED"] = seed_b64
            build = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT_PATH),
                    "build",
                    "--version",
                    "0.4.0",
                    "--channel",
                    "stable",
                    "--sequence",
                    "100",
                    "--target",
                    f"linux-x64-zst={zst}",
                    "--notes-file",
                    str(notes),
                    "--key-env",
                    "TEST_SIGN_SEED",
                    "--require-signature",
                    "-o",
                    str(out),
                ],
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(build.returncode, 0, build.stderr)

            verify = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT_PATH),
                    "verify",
                    "--public-key",
                    pub_b64,
                    "--assets-dir",
                    str(root),
                    str(out),
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(verify.returncode, 0, verify.stderr)
            self.assertIn("verified latest.json v0.4.0", verify.stdout)

            # Missing key env fails closed when --require-signature is set.
            env.pop("TEST_SIGN_SEED")
            fail_build = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT_PATH),
                    "build",
                    "--version",
                    "0.4.0",
                    "--channel",
                    "stable",
                    "--sequence",
                    "100",
                    "--target",
                    f"linux-x64-zst={zst}",
                    "--key-env",
                    "TEST_SIGN_SEED",
                    "--require-signature",
                    "-o",
                    str(out),
                ],
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(fail_build.returncode, 0)


if __name__ == "__main__":
    unittest.main()
