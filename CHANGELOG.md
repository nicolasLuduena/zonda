# Changelog

All notable user-facing changes to Zonda are recorded in this file via [`.changesets/`](.changesets/README.md).

## [0.3.0] - 2026-12-21

### Features

- Added Linux x64 release bundles (unpacked .tar.zst with install-linux.sh + Type-2 AppImage), Direction C app icons, FreeDesktop desktop entry integration, and unified multi-platform signed latest.json releases.

## [0.2.0] - 2026-12-19

### Features

- Replaced Inno Setup with `rune-update`'s native Windows installer (`Zonda-Setup-<version>-x64.exe`) and added Ed25519-signed in-app auto-updates with `rnpatch-v1` delta support, graceful `zondad` shutdown before swap, and Fluent-localized top-bar update controls.
