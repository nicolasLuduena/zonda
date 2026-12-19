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

This bumps `[workspace.package].version` in `Cargo.toml`, updates `CHANGELOG.md`, and consumes the applied `.changesets/*.md` files. Merging the release PR into `main` automatically creates and pushes tag `vX.Y.Z` and invokes `.github/workflows/windows-bundle.yml` to build and publish the GitHub Release and signed `latest.json` manifest with the changelog notes.
