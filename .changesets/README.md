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

Run the **Prepare Release** GitHub Actions workflow (`.github/workflows/release-changeset.yml`), or run locally:

```bash
python3 scripts/release-changeset.py prepare
```

This bumps `[workspace.package].version` in `Cargo.toml`, updates `CHANGELOG.md`, and consumes the applied `.changesets/*.md` files. Once the release commit is merged to `main`, push the matching tag (`git tag vX.Y.Z && git push origin vX.Y.Z`) to build and publish the GitHub Release and signed `latest.json` manifest with the changelog notes.
