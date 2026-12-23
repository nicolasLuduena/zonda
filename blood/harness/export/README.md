# Exporting Rust's long tables

F3 turns the frozen Rust tables into `blood/pkg/data/*.json`, then `blood/tools/embed-text`
wraps each JSON file in a generated `.blood` string constant with a test that it still matches the
file on disk.

- `run` writes the JSON files and refreshes the `.blood` files.
- `run --check` fails when a committed JSON file differs from what Rust produces now (it does not
  rewrite anything).
- `edits/skills.json` holds the exact skill text replacements applied while exporting the starter
  skills. Every `old` must still match, or the export stops.
- `legacy/*.wgsl` are the 0.2.0 and 0.3.0 crossfade and wipe texts, extracted unchanged from
  `git show ad0a9e1:crates/zonda-plugin/src/builtin.rs`.
- `src/main.rs` includes `crates/zondad/src/commands.rs` by path so the built-in command list comes
  from the same Rust code without building zondad's daemon, GPU and media dependencies.
