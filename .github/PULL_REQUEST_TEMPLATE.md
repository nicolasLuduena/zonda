## What & Why

<!-- Describe the problem or goal, the design choice, and link the tracking issue (e.g., Part of #123 or Closes #123). -->

## Verification

<!-- List the exact commands run and their outcomes (tests, check/lint, desk flows, soak, or benchmark runs). -->

```sh
```

## Checklist

- [ ] Layer DAG and canonical owner boundaries respected (`docs/adr/0001-crate-dag-and-boundaries.md`, `docs/invariants.md`); `apps/zonda_ui` does not import `zonda.engine`
- [ ] Security invariants preserved (`docs/agents/verification.md`: loopback/auth/`Origin`/`Host`, path-traversal guards, bounded parsing, `media_open`, WGSL allowlist)
- [ ] Zero hardcoded UI display strings; Fluent `.ftl` catalogs updated and bundled (`pkg/i18n/gen_bundled.py`) where UI copy changed
- [ ] `blood check`, `blood lint`, and targeted tests (with built mocks where required) pass
