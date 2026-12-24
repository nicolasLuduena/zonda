# Phase 2 Ticket X2 Tooling (`blood/tools/x2/`)

End-to-end verification suite for **Phase 2 Ticket X2: The whole app, judged**.

## Contents

| Path | Purpose |
|---|---|
| `tours/tour1_video_cut_export.json` | Tour 1: New project, import media, cut on timeline, export video |
| `tours/tour2_carousel_text_shapes.json` | Tour 2: Carousel with text and shapes, export pictures |
| `tours/tour3_captions_word_cut.json` | Tour 3: Captions from speech (fixture transcript), cut by words |
| `tours/tour4_chat_edit_compare_undo.json` | Tour 4: Chat that edits (mock ACP), compare before/after, undo the turn |
| `tours/tour5_time_travel.json` | Tour 5: Time Travel (create snapshot, edit, restore snapshot) |
| `tours/tour6_image_gen_mask_edit.json` | Tour 6: Generate an image (mock provider), edit in a mask |
| `tours/specs.json` | Tour matrix metadata, tree checkpoints, and on-disk assertions |
| `fixtures/make_fixtures.py` | Ephemeral per-run temp project & media generator (never mutates tracked files) |
| `mock_tools/mock_media_tool.py` | Pure-stdlib local subprocess mock provider (`image_gen` & `inpaint_edit`) |
| `mock_tools/mock_acp_left_out.py` | Wraps the frozen mock agent for a daemon without brand kits: names the four left-out tools in the list the agent insists on, passes everything else on |
| `run-tours` | Runs tours across `en`/`es` and `1280x800`/`960x640`; produces `report.md`, `report.html`, and `summary.json` |
| `run-soak` | Continuous seeded random-use soak in isolated `tools/desk`; checks crashes, RSS, `/proc/<pid>/fd`, project integrity, that frozen Rust can open every project left behind and walk its history, and that the rich project was open for 80 % of the time and edited |
| `run-gate` | Wrapper around `blood/tools/measure/gate` producing `gate.json` and `gate-summary.md` for `phase2-report.md` |

## Usage

### Pre-validation against frozen Rust (`3b04b1d`)

```sh
# Run all 6 tours in EN & ES at both 1280x800 and 960x640 on frozen Rust:
blood/tools/x2/run-tours --rust-only --no-build

# Fast 60-second random-use soak smoke-test on frozen Rust:
blood/tools/x2/run-soak --rust-only --no-build --duration 60 --seed 2026
```

### Final X2 side-by-side run (after X1 merges)

```sh
# 1. Full 6 tours x EN/ES x 1280x800 & 960x640, Rust vs Blood side-by-side:
blood/tools/x2/run-tours --blood-ui /path/to/zonda_ui --blood-daemon /path/to/blood-zondad

# 2. Full 1-hour random-use soak on Blood (in parallel with tours):
blood/tools/x2/run-soak --duration 3600 --seed 2026 \
  --blood-ui /path/to/zonda_ui --blood-daemon /path/to/blood-zondad

# 3. Full Phase 1 gate measurements (frame diff, 120Hz speed, A/V sync, line count, harness):
blood/tools/x2/run-gate
```

A case passes when both apps finish the script, the elements the tour needs are there at each
checkpoint, the project on disk is what the tour should leave, and the two trees could be compared.
The number of tree differences (`--place`, `--size-tol`) and of changed pixels is reported and does
not fail a case: read `tree-diff.txt` and look at the two pictures.

With `--blood-daemon` the Blood side gets `mock_acp_left_out.py` as its mock agent, because the
frozen one refuses to work when one of Rust's 44 tools is missing, and four are left out (#213, #214).

The memory slope counts from second 15. Playing the film fills buffers and caches for the first
minutes, so runs of less than about 20 minutes can fail on the slope alone.

`blood/tools/count-lines --all` counts both whole code bases for the report.
