# Zonda

Zonda is a local-first, non-destructive creative studio and media composition workspace built in Rust, featuring a strict layered architecture (`zonda-doc` core, exact rational/integer `zonda-time`, `zonda-ui` on `anomalyco/rune`, Fluent BCP-47 i18n, and agent-native Plugins, Skills, and ACP integration).

**Working under `blood/`** (the rebuild of Zonda in the Blood language): read `blood/AGENTS.md`; its commands and rules replace the Rust ones there.

Agent workflow and verification conventions live under `docs/agents/`:

- `docs/agents/issue-tracker.md` — GitHub Issues conventions and wayfinding operations
- `docs/agents/triage-labels.md` — Canonical triage label vocabulary
- `docs/agents/domain.md` — Glossary and ADR layout and consumer rules
- `docs/agents/verification.md` — Protected paths, threat-model invariants, and verification suites

## Agent skills

### Issue tracker

GitHub Issues on `nicolasLuduena/zonda` via the `gh` CLI (PRs as a request surface: off). See `docs/agents/issue-tracker.md`.

### Triage labels

Canonical five-label triage vocabulary (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.

### Domain docs

Single-context layout (`GLOSSARY.md` and `docs/adr/` at the repo root). See `docs/agents/domain.md`.

### Verification

Protected paths, Zonda threat-model guardrails, and `local`/`ci` verification tiers. See `docs/agents/verification.md` (and gitignored `.agents/verification.local.md` for local models and remote targets).
