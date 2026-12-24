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

## Cutting a release

Merging any PR with `.changesets/*.md` into `main` automatically runs the **Prepare Release** workflow (`.github/workflows/release-changeset.yml`) to open or update the rolling `chore/release` PR. You can also trigger it manually via `workflow_dispatch` (with an optional explicit SemVer override) or run locally:

```bash
python3 scripts/release-changeset.py prepare
```

This bumps `VERSION` in `pkg/proto/version.blood`, which the programs report, updates `CHANGELOG.md`, and consumes the applied `.changesets/*.md` files. Merging the release PR into `main` runs `.github/workflows/release-bundle.yml`, which builds and tests the Linux archive and AppImage and then publishes them, with the changelog notes, as GitHub Release `vX.Y.Z`. The tag is made with the release, so a failed build leaves neither. To try again, run **Prepare Release** by hand: without changesets it publishes a version that has notes and no release yet.

The workflow doesn't touch `chore/release` while it has commits of someone else.

Nothing is published until an ADR settles FFmpeg's licence: see [`docs/blood/adr/0009`](../docs/blood/adr/0009-linux-bundles.md).
