# Changesets

Each user-facing PR adds a small Markdown file in `.changesets/<slug>.md` with a SemVer bump level (`patch`, `minor`, or `major`) and a concise release-note entry:

```markdown
---
bump: minor
---

Added native `rune-update` installer and Ed25519-signed auto-updates for Windows.
```

## Creating a changeset

Create a file manually or run:

```bash
python3 scripts/release-changeset.py add --bump minor --slug my-feature --summary "Short user-facing summary."
```

## Previewing the next release

```bash
python3 scripts/release-changeset.py status
```

## Cutting a release (two-stage RC → Promote flow)

Releases are split into two stages so signed installers are always verified on real hardware or local VMs before becoming `latest` or being served via `latest.json`:

### 1. Prepare release PR

Merging any PR with `.changesets/*.md` into `main` automatically runs the **Prepare Release** workflow (`.github/workflows/release-changeset.yml`) to open or update the rolling `chore/release` PR. You can also trigger it manually via `workflow_dispatch` (with an optional explicit SemVer override) or run locally:

```bash
python3 scripts/release-changeset.py prepare
```

This bumps `VERSION` in `pkg/proto/version.blood` (which the programs report), updates `CHANGELOG.md`, and consumes the applied `.changesets/*.md` files.

The workflow doesn't touch `chore/release` while it has commits of someone else.

### 2. Stage 1 — Automatic Pre-release RC

Merging the `chore/release` PR into `main` runs `.github/workflows/release-bundle.yml` with `publish_rc: true`, which:

- Builds, signs/notarizes (macOS & Windows), and verifies the Linux, macOS, and Windows bundles using separated trust boundaries.
- Publishes a **GitHub Pre-release** tagged `vX.Y.Z-rc.1` (`--prerelease --latest=false`) with all 9 platform installers/archives and `SHA256SUMS.txt` attached.
- **Never** marks the release as `latest`, **never** accesses `ZONDA_UPDATE_SIGNING_KEY`, and **never** publishes or overwrites `latest.json`.

If manual testing finds a bug, merge the fix to `main` (without adding a new changeset for the same version) and trigger **Prepare Release** (when `.changesets/` is empty) or dispatch **Release Bundles** (`publish_rc: true`) directly to cut the next RC (`vX.Y.Z-rc.2`, etc.). Subsequent non-changeset pushes to `main` while an RC already exists do not automatically trigger redundant RC builds.

### 3. Stage 2 — Manual Promote to Stable

Once the exact RC binaries have been verified on Linux, macOS, and Windows, trigger the manual **Promote Release** workflow (`.github/workflows/promote-release.yml` via `workflow_dispatch` on `main`) with both required inputs (copied from the Stage 1 `publish-rc` workflow summary):

- `rc_tag` *(required)*: the verified RC tag (e.g. `v0.13.1-rc.1`)
- `expected_sums_sha256` *(required)*: the 64-hex SHA-256 of the RC's `SHA256SUMS.txt` emitted by Stage 1 `publish-rc` (pins provenance so tampered pre-release assets cannot be promoted)

**Promote Release** does **not** rebuild any binaries:

1. `verify-rc` (unprivileged, zero secrets) validates the RC tag and pinned `expected_sums_sha256`, confirms `vX.Y.Z` does not already exist as a Release or Git tag and is strictly newer in SemVer than current `latest`, confirms the RC commit is on `main` and matches `pkg/proto/version.blood`, downloads only the allowlisted RC assets, and re-verifies every asset's SHA-256 against `SHA256SUMS.txt` (and `install-linux.sh` against git).
2. `sign-manifest` (isolated signing boundary checking out only `/scripts/`) verifies upstream digests before touching `ZONDA_UPDATE_SIGNING_KEY` and signs `latest.json` for `channel: stable`.
3. `publish-stable` (unprivileged, zero signing secrets) re-verifies every RC asset, re-checks tag absence and SemVer monotonicity, verifies `latest.json` against pinned `ZONDA_UPDATE_PUBLIC_KEYS`, writes the unified `SHA256SUMS.txt`, and publishes stable GitHub Release `vX.Y.Z` (`--latest`) pointing at the exact RC commit.

> **Security hardening note:** `promote-release.yml` gates execution to `github.ref == 'refs/heads/main'` while `ZONDA_UPDATE_SIGNING_KEY` remains a repository secret (matching `main`'s existing secret layout). For stronger defense in depth against non-`main` workflow dispatches, migrate `ZONDA_UPDATE_SIGNING_KEY` into a `main`-only GitHub Deployment Environment with required reviewers and attach that `environment:` to `sign-manifest`.

FFmpeg release licensing and Linux bundle constraints are governed by [`docs/adr/0006-ffmpeg-release-licensing.md`](../docs/adr/0006-ffmpeg-release-licensing.md) and [`docs/blood/adr/0009-linux-bundles.md`](../docs/blood/adr/0009-linux-bundles.md).
