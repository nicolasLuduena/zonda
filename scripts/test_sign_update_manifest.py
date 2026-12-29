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

REPO_ROOT = Path(__file__).resolve().parent.parent
SCRIPT_PATH = Path(__file__).resolve().parent / "sign-update-manifest.py"
SPEC = importlib.util.spec_from_file_location("sign_update_manifest", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)


class SignUpdateManifestTests(unittest.TestCase):
    def test_rfc8032_vectors_match_backends(self) -> None:
        # RFC 8032 section 7.1 TEST 1 (empty message).
        # OpenSSL 3.5+ rejects 0-byte input in `openssl pkeyutl -sign/-verify -rawin`
        # ("Could not allocate 0 bytes for oneshot sign/verify buffer"), so assert
        # TEST 1 on the `cryptography` backend and verify both backends on TEST 2 below.
        seed1 = bytes.fromhex(
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60"
        )
        expected_pub1 = bytes.fromhex(
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        )
        expected_sig1 = bytes.fromhex(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155"
            "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        )
        self.assertEqual(MOD.pubkey_from_seed(seed1, backend="cryptography"), expected_pub1)
        sig1 = MOD.sign_ed25519(seed1, b"", backend="cryptography")
        self.assertEqual(sig1, expected_sig1)
        self.assertTrue(MOD.verify_ed25519(expected_pub1, b"", sig1, backend="cryptography"))
        bad1 = bytes([sig1[0] ^ 1]) + sig1[1:]
        self.assertFalse(MOD.verify_ed25519(expected_pub1, b"", bad1, backend="cryptography"))

        # RFC 8032 section 7.1 TEST 2 (1-byte message 0x72) verified on both backends.
        seed2 = bytes.fromhex(
            "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb"
        )
        expected_pub2 = bytes.fromhex(
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
        )
        expected_sig2 = bytes.fromhex(
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da"
            "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00"
        )
        msg2 = b"\x72"
        for backend in ("cryptography", "openssl"):
            self.assertEqual(MOD.pubkey_from_seed(seed2, backend=backend), expected_pub2)
            sig2 = MOD.sign_ed25519(seed2, msg2, backend=backend)
            self.assertEqual(sig2, expected_sig2)
            self.assertTrue(MOD.verify_ed25519(expected_pub2, msg2, sig2, backend=backend))
            bad2 = bytes([sig2[0] ^ 1]) + sig2[1:]
            self.assertFalse(MOD.verify_ed25519(expected_pub2, msg2, bad2, backend=backend))

    def test_small_order_and_non_canonical_ed25519_rejected_on_both_backends(self) -> None:
        seed = bytes([0x42] * 32)
        good_pub = MOD.pubkey_from_seed(seed)
        msg = b"rune-update-v1\x00target\x00zonda\x00"
        good_sig = MOD.sign_ed25519(seed, msg)

        small_order_hexes = [
            "0100000000000000000000000000000000000000000000000000000000000000",
            "0100000000000000000000000000000000000000000000000000000000000080",
            "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
            "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000080",
            "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a",
            "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac03fa",
            "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05",
            "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc85",
            # Non-canonical y = p (2^255 - 19).
            "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
        ]
        for h in small_order_hexes:
            pt = bytes.fromhex(h)
            with self.assertRaises(ValueError):
                MOD.parse_public_keys(h)
            forged_trivial = pt + (b"\x00" * 32)
            for backend in ("cryptography", "openssl"):
                self.assertFalse(MOD.verify_ed25519(pt, msg, forged_trivial, backend=backend))
                self.assertFalse(MOD.verify_ed25519(pt, msg, good_sig, backend=backend))
                self.assertFalse(MOD.verify_ed25519(good_pub, msg, pt + good_sig[32:], backend=backend))

        # Non-canonical S >= L is rejected even with valid R and valid pubkey.
        s_noncanon = (MOD._ED25519_L).to_bytes(32, "little")
        for backend in ("cryptography", "openssl"):
            self.assertFalse(MOD.verify_ed25519(good_pub, msg, good_sig[:32] + s_noncanon, backend=backend))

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
            self.assertEqual(list(doc["release"]["targets"].keys()), ["linux-x64-appimage", "linux-x64-zst"])

            pks = MOD.parse_public_keys(pub_hex)
            for backend in ("cryptography", "openssl"):
                MOD.verify_manifest(manifest, pks, assets_dir=root, backend=backend)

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

            # Tampering with version, sequence, or missing signature fails verification.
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

            wrong_pub = MOD.pubkey_from_seed(bytes([7] * 32))
            with self.assertRaises(ValueError):
                MOD.verify_manifest(manifest, [wrong_pub])

            # Symlinked artifact is refused (via O_NOFOLLOW).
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

    def test_verify_manifest_rejects_smuggling_type_confusion_bad_urls_and_non_canonical_b64(self) -> None:
        seed = bytes([0x55] * 32)
        pks = [MOD.pubkey_from_seed(seed)]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            zst = root / "zonda-0.4.0-linux-x64.tar.zst"
            zst.write_bytes(b"payload")
            valid_str = MOD.build_manifest_json(
                version="0.4.0",
                channel="stable",
                sequence=10,
                targets=[("linux-x64-zst", zst, zst.name)],
                signing_seed=seed,
            )
            base_doc = json.loads(valid_str)

            # Duplicate JSON keys rejected.
            dup_json = valid_str.replace('"schema": 1,', '"schema": 2, "schema": 1,', 1)
            with self.assertRaises(ValueError):
                MOD.verify_manifest(dup_json, pks)

            # Boolean / float schema rejected.
            for bad_schema in (True, 1.0, "1"):
                d = json.loads(valid_str)
                d["schema"] = bad_schema
                with self.assertRaises(ValueError):
                    MOD.verify_manifest(json.dumps(d), pks)

            # Invalid rollout_percent / required types rejected.
            for bad_rp in (True, False, -1, 101, 50.5, "100"):
                d = json.loads(valid_str)
                d["release"]["rollout_percent"] = bad_rp
                with self.assertRaises(ValueError):
                    MOD.verify_manifest(json.dumps(d), pks)
            d_req = json.loads(valid_str)
            d_req["release"]["required"] = "true"
            with self.assertRaises(ValueError):
                MOD.verify_manifest(json.dumps(d_req), pks)

            # Unsafe URLs rejected even when assets_dir is omitted.
            for bad_url in (
                "../evil.tar.zst",
                "/etc/passwd",
                "foo/bar.tar.zst",
                "http://example.com/a.tar.zst",
                "https://user:pass@example.com/a.tar.zst",
                "https://example.com/../a.tar.zst",
                "a.tar.zst\r\nX-Injected: 1",
                " a.tar.zst",
            ):
                d = json.loads(valid_str)
                d["release"]["targets"]["linux-x64-zst"]["url"] = bad_url
                with self.assertRaises(ValueError):
                    MOD.verify_manifest(json.dumps(d), pks)

            # Safe https:// URL passes when assets_dir is None (signature binds size+sha256, not url).
            d_https = json.loads(valid_str)
            d_https["release"]["targets"]["linux-x64-zst"]["url"] = (
                "https://github.com/nicolasLuduena/zonda/releases/download/v0.4.0/zonda-0.4.0-linux-x64.tar.zst"
            )
            MOD.verify_manifest(json.dumps(d_https), pks)

            # Non-canonical base64 signature (whitespace or malleated padding bits before '==') rejected.
            good_sig_b64 = base_doc["release"]["targets"]["linux-x64-zst"]["signature"]
            self.assertEqual(len(good_sig_b64), 88)
            self.assertTrue(good_sig_b64.endswith("=="))
            d_ws = json.loads(valid_str)
            d_ws["release"]["targets"]["linux-x64-zst"]["signature"] = f" {good_sig_b64} "
            with self.assertRaises(ValueError):
                MOD.verify_manifest(json.dumps(d_ws), pks)

            # Flip a non-canonical trailing pad bit in the 86th base64 char (index 85).
            alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
            idx = alphabet.index(good_sig_b64[85])
            malleated_char = alphabet[idx ^ 1]
            malleated_sig = good_sig_b64[:85] + malleated_char + "=="
            self.assertEqual(base64.b64decode(malleated_sig), base64.b64decode(good_sig_b64))
            self.assertNotEqual(malleated_sig, good_sig_b64)
            d_mal = json.loads(valid_str)
            d_mal["release"]["targets"]["linux-x64-zst"]["signature"] = malleated_sig
            with self.assertRaises(ValueError):
                MOD.verify_manifest(json.dumps(d_mal), pks)

    def test_parse_target_spec_handles_at_sign_in_directory_path(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            at_dir = Path(tmp) / "build@1"
            at_dir.mkdir()
            bundle = at_dir / "zonda-0.4.0-linux-x64.tar.zst"
            bundle.write_bytes(b"at-dir-bundle")

            key, path, url = MOD.parse_target_spec(f"linux-x64-zst={bundle}")
            self.assertEqual(key, "linux-x64-zst")
            self.assertEqual(path, bundle)
            self.assertEqual(url, "zonda-0.4.0-linux-x64.tar.zst")

            key2, path2, url2 = MOD.parse_target_spec(f"linux-x64-zst={bundle}@custom-name.tar.zst")
            self.assertEqual(key2, "linux-x64-zst")
            self.assertEqual(path2, bundle)
            self.assertEqual(url2, "custom-name.tar.zst")

    def test_cli_build_verify_key_env_and_refuses_symlink_out(self) -> None:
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

            # Symlink destination on -o is refused and leaves victim untouched.
            victim = root / "victim.txt"
            victim.write_text("DO-NOT-OVERWRITE", encoding="utf-8")
            sym_out = root / "sym-latest.json"
            sym_out.symlink_to(victim)
            sym_build = subprocess.run(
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
                    str(sym_out),
                ],
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(sym_build.returncode, 0)
            self.assertEqual(victim.read_text(encoding="utf-8"), "DO-NOT-OVERWRITE")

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

    def test_release_workflows_enforce_signed_latest_json_and_pinned_public_key(self) -> None:
        promote_wf = (REPO_ROOT / ".github" / "workflows" / "promote-release.yml").read_text(encoding="utf-8")
        bundle_wf = (REPO_ROOT / ".github" / "workflows" / "release-bundle.yml").read_text(encoding="utf-8")
        changeset_wf = (REPO_ROOT / ".github" / "workflows" / "release-changeset.yml").read_text(encoding="utf-8")

        for required in (
            "ZONDA_UPDATE_SIGNING_KEY",
            "ZONDA_UPDATE_PUBLIC_KEYS",
            "scripts/sign-update-manifest.py build",
            "--require-signature",
            "-o release/latest.json",
            "scripts/sign-update-manifest.py verify",
            '--public-key "$ZONDA_UPDATE_PUBLIC_KEYS"',
            'if [ -z "${ZONDA_UPDATE_PUBLIC_KEYS:-}" ]; then',
            '"latest.json"',
            '"${RELEASE_PATHS[@]}"',
        ):
            self.assertIn(required, promote_wf, f"promote-release.yml missing `{required}`")

        # Must NEVER publish with an unvalidated `release/*` wildcard or self-verify pubkey.
        for name, wf in (
            ("promote-release.yml", promote_wf),
            ("release-bundle.yml", bundle_wf),
        ):
            self.assertNotIn("release/*", wf, f"{name} must not use release/* wildcard")
            self.assertNotIn("sign-update-manifest.py pubkey", wf, f"{name} must not self-verify pubkey")

        # Stage 1 workflows must NEVER touch the update manifest signing key or publish latest.json.
        self.assertNotIn("ZONDA_UPDATE_SIGNING_KEY", changeset_wf)
        self.assertNotIn("ZONDA_UPDATE_SIGNING_KEY", bundle_wf)
        self.assertNotIn("sign-update-manifest.py", changeset_wf)
        self.assertNotIn("sign-update-manifest.py", bundle_wf)
        self.assertNotIn("release/latest.json", bundle_wf)


if __name__ == "__main__":
    unittest.main()
