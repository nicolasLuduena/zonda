# Phase 2 Report: The Whole App in Blood, Judged

**Baseline oracle:** Rust at `3b04b1d` (`crates/` and `tests/` unchanged: `git diff --stat 3b04b1d -- crates tests` is empty)  
**Measured against:** `blood-main` at `97460c66` (Phase 2 up to X1), plus the fixes of this ticket (section 1)  
**Machine:** AMD Ryzen 7 5700G, 16 threads, Linux; private headless compositors and sound servers only  
**Tools:** [`blood/tools/x2/README.md`](../tools/x2/README.md) (tours, soak), `blood/tools/measure/` (gate, bench, sync)

## Verdict Summary

| # | Goal | Measured result | Verdict |
|---|---|---|---|
| 1 | The app, the daemon and the command line run without any Rust | Blood `zonda_ui` + `zondad` + `zonda`; no Rust program is started or looked for ([ADR-0007](adr/0007-blood-daemon-proxy.md)) | **PASS** |
| 2 | Same behaviour as Rust, apart from what was left out | 752,259 comparisons with Rust, 0 failures; replay of Rust's own tests: 212 daemon and 45 CLI tests pass (22 daemon tests skipped for left-out features; from X1, not run again, see section 3) | **PASS** |
| 3 | Same files as Rust | The same edits leave `zonda.json` and `undo_history.json` byte for byte equal in two projects; 10 frames with 0 different pixels in each | **PASS** |
| 4 | Six tours, English and Spanish, two window sizes | 24 of 24 cases pass in both apps; all 24 pairs of pictures looked at | **PASS, after fixing 4 faults that only the pictures showed** |
| 5 | One hour of random use without a crash, a leak or a damaged file | 3,600 s, 8,113 actions, 673 edits: 0 crashes, open files the same at the end, 18 of 18 projects sound and readable by Rust. Memory stays within the limits, but still creeps up at the end of the hour | **PASS**, on the fourth start (section 5) |
| 6 | Phase 1's numbers at full size | 3-layer 1080p60: median 1.36–1.40 ms, p99 4.7–5.2 ms, 0 of 3 × 1,200 refreshes missed; sound within 0.52 ms of the picture, 0.12 ms on average | **PASS** |
| 7 | Export as good as Rust's | 10 minutes of 1080p30: the same file byte for byte, in 235.5 s instead of 498.7 s | **PASS, 2.12× as fast** |
| 8 | Data of the six left-out features survives | Shaders, brand kits and PDF deliverables come back byte for byte after edits, undo, redo, snapshots and reopening | **PASS** |
| 9 | Quick rebuilds at full size | One-line edit: 8.8–19.0 s dev, 2.9–5.6 s release | **MEASURED** (1.3–3× as fast as Rust in dev, 12–27× in release) |
| 10 | Code size | 184,496 lines against 149,581 in Rust: 1.23×, about 1.39× against the part of Rust that was ported | **MEASURED: larger than Rust** |

Not everything is proven. No real screen, speaker, agent or provider took part, and the replay of Rust's tests was not repeated. Section 9 has the list.

---

## 1. What This Ticket Changed

The tours passed their automatic checks early on. Looking at the pictures side by side then showed faults that no check had caught:

| Fault in the Blood app | Fix |
|---|---|
| No tooltip was ever drawn. The texts were only in the element tree, where the tests found them | `apps/zonda_ui/tip.blood`: same delay, place and look as Rust, with tests |
| Backdrops behind drawers and dialogs dimmed too little, because `ui` blends in linear light and Rust in sRGB (167 instead of 109 of 255 for one red) | `kit.dimmer` converts the opacity |
| At 960 pt in Spanish the canvas header cut the deliverable's name to "…" and broke its kind over two lines | Name and kind are cut on one line; the composition's name gives way first |
| The transcript's summary was cut through the middle of a letter | Ends in "…" |

The tools had faults too, and one of them hid a missing check:

- **The tours never compared the element trees.** The comparison was called without a required option, so each `tree-diff.txt` was a usage error that the report ignored. It now runs, and a case fails when its trees can't be compared.
- **The soak hardly touched a real project.** Within a minute the random clicks hit "New Project", and the rest of the hour went by in empty ones. It now returns to its project with a carousel and a film, also plays, changes deliverable, layout and language, and fails when that project was open for less than 80 % of the time or never edited. At the end, frozen Rust must open every project left behind and walk its history back and forward.
- The soak also called a new, empty project damaged because it has no `compositions`. Rust writes the same file.
- The frozen mock agent refuses to work without all 44 of Rust's tools, and four are left out (#213, #214). `tools/x2/mock_tools/mock_acp_left_out.py` adds the four left-out names to the tool list that agent sees, and passes everything else on unchanged.
- `probe` has Rust's `--realtime`, so both apps now play a tour at the same pace.
- The gate's self-test compared a time from the player's second round with one from its first. It looks at the right round now.
- Two tests of `apps/timeline` still expected what the Phase 1 engine did with a transition and with an unknown operation. They expect what Rust and the current engine do.

## 2. Code Size and Rebuild Speed

`blood/tools/count-lines --all`: lines that are neither blank nor comments. Tests are counted apart, and Rust's proofs with the tests. Vendored packages (`ui`, `tls`, `http` and others) are not counted.

| | Code | Tests |
|---|---:|---:|
| Rust `crates/` | 149,581 | 177,874 |
| Blood, shipped | 173,371 + 11,125 of C | 87,199 (with those of the row below) |
| Blood, only checks the port (`compare`, `subject`, `*_check`, `timeline`, …) | 41,426 | |

**(Blood + C) / Rust = 1.23×.** About 17,243 of the Rust lines were not ported on purpose, 9,976 of them for the six left-out features. Against the other 132,338 the ratio is about **1.39×**. Phase 1 measured 1.51× for its part.

| Area | Rust | Blood (+ C) |
|---|---:|---:|
| Window | `zonda-ui` 49,937 | `zonda_ui` 40,140, `kit` 2,683, `probe` 1,131, `canvas_math` 1,329, `layout` 403, `client` 2,957 |
| Daemon | `zondad` 28,295 | `zondad` 20,100, `tools` 3,962, `secrets` 1,039, `redact` 918, `run_tool` 818, `chats` 1,058, `diagnostics` 1,862 |
| Document | `zonda-doc` 9,378 | `doc` 14,109 |
| Commands and JSON | `zonda-proto` 9,840 | `proto` 12,376 |
| Editing | `zonda-engine` 11,001 | `engine` 9,219, `snapshots` 2,841 |
| Agents | `zonda-acp` 11,187 | `acp` 8,642 |
| Plugins and media jobs | `zonda-plugin` 11,527 | `plugins` 2,152, `presets` 2,664, `caption_styles` 2,105, `skills` 1,234, `transcribe` 1,325, `mask` 3,470, `https_client` 1,640 + 1,221, `data` 182 |
| Pictures | `zonda-render` 9,729 | `render` 9,407 + 6, `text` 4,874 + 32, `picture` 1,912 |
| Video and sound | `zonda-media` 6,412 | `media_import` 2,387 + 2,582, `encode` 685 + 1,934, `export` 1,621 + 94, `frames` 1,337 + 2,678, `mix` 1,240 + 1,338, `player` 946 + 1,240 |
| Command line | `zonda` 1,546 | `zonda_cli` 3,122 |
| Time | `zonda-time` 729 | `time` 831 |
| Languages | in `zonda-ui` | `i18n` 4,650 |

The areas are a rough match: a few parts moved between them. The extra lines are mostly what Rust gets from macros or crates: reading and writing JSON, command-line arguments, Fluent texts, text layout, image files.

**Seconds to rebuild after a one-line edit** (real binaries, a fresh edit each time):

| Edited | Blood binary | Blood dev | Blood release | Rust dev | Rust release |
|---|---|---:|---:|---:|---:|
| `time` | `zonda_ui` | **9.67** | **2.85** | 29.37 | 75.69 |
| `time` | `zondad` | 12.18 | 3.37 | – | – |
| `engine` | `zondad` | **18.98** | **3.35** | 24.30 | 42.02 |
| `engine` | `zonda_ui` | 8.77 | 5.60 | – | – |
| window | `zonda_ui` | **10.04** | **2.87** | 13.01 | 35.10 |
| daemon | `zondad` | 14.76 | 4.08 | – | – |

Rust's times are Phase 1's and were not measured again. This answers Phase 1's open question of how builds scale: release rebuilds stay under 6 s at full size, but dev rebuilds got slower, and for the daemon they are close to Rust's. Release is the faster of the two in every row.

## 3. Verification Matrix

| Check | Result |
|---|---|
| `blood check` | `ok: check` in `blood/` and in `blood/pkg/` |
| `blood lint` | Nothing for the apps this ticket changed, nor for any shipped app. Older remarks elsewhere: 2 warnings and 17 pieces of advice in `gpu_route`, `dialog_check` and `input_check`, which only check things, so linting all apps at once exits with 1; and 67 pieces of advice in `pkg/`, 9 of them in `acp` and the rest in `compare` |
| Unit tests, `pkg/` | **813 pass, 0 fail** |
| Unit tests, `apps/` | **1,151 pass, 0 fail**; `zonda_ui`'s live tests ran against Blood's own daemon, none skipped |
| Comparison with Rust (`harness/run`'s programs, seed 1) | **752,259 comparisons, 0 failures**, 90.9 s |
| Rust's daemon tests on Blood's `zondad` (`harness/replay/run daemon --left-out`) | 68 of 68 files, **212 tests pass**, 22 skipped *(X1's run)* |
| Rust's CLI tests on Blood's `zonda` (`harness/replay/run cli --left-out`) | 26 of 26 files, **45 tests pass** *(X1's run)* |
| Left-out data | Kept byte for byte (section 8) |
| `git diff --stat 3b04b1d -- crates tests` | Empty |

The two replays need Cargo, which this ticket was told not to use. The results are X1's. They still hold for this branch: nothing in `pkg/`, `apps/zondad` or `apps/zonda_cli` changed.

**Tests per package:** acp 116, canvas_math 11, caption_styles 8, chats 21, client 21, compare 19, data 19, diagnostics 25, doc 148, engine 103, https_client 14, i18n 17, layout 13, mask 14, picture 19, plugins 14, presets 12, proto 22, redact 28, run_tool 11, secrets 17, skills 25, snapshots 26, subject 1, time 36, tools 48, transcribe 5.

**Tests per app:** dialog_check 5, encode 4, encode_check 8, export 8, frames 23, gpu_route 4, input_check 1, kit 13, kit_gallery 4, media_import 53, mix 15, player 37, player_check 2, probe 38, probe_demo 3, render 64, render_check 24, text 51, timeline 61, zonda_cli 9, zonda_ui 477, zondad 247.

**The same edits in both apps** (`tools/measure/gate`, check `edit`):

| Project | Self-test | `zonda.json` | `undo_history.json` | Steps equal to Rust | 10 frames |
|---|---:|---:|---:|---:|---|
| Made for the test | 54 of 54 | 4,384 bytes, equal | 4,979 bytes, equal | 23 (7 commits, 8 undo, 8 redo) | 0/255, 0 pixels |
| Trial footage, two clips | 53 of 53 | 4,539 bytes, equal | 8,089 bytes, equal | 23 (7 commits, 8 undo, 8 redo) | 0/255, 0 pixels |

Each app also opened the folder the other one had edited.

## 4. The Six Tours

Each tour is one script that plays in both apps: Rust `zonda-ui` with Rust `zondad`, and Blood `zonda_ui` with Blood `zondad`. A case passes when the script finishes, the elements it needs are there at each checkpoint, the project on disk is what the tour should leave, and the trees could be compared.

| Tour | Checks on disk, besides undamaged projects | en 1280×800 | en 960×640 | es 1280×800 | es 960×640 |
|---|---|---|---|---|---|
| 1. New project, import, cut, export video | project made, media imported, clip in two, MP4 written | PASS 21.1 % / 88 | PASS 12.9 % / 99 | PASS 21.5 % / 94 | PASS 13.6 % / 110 |
| 2. Carousel with text and shapes, export pictures | slides added, PNGs written | PASS 10.4 % / 102 | PASS 10.2 % / 104 | PASS 10.8 % / 104 | PASS 10.7 % / 106 |
| 3. Captions from speech, cut by words | words cut from the transcript | PASS 8.5 % / 49 | PASS 9.5 % / 59 | PASS 8.2 % / 31 | PASS 8.9 % / 43 |
| 4. Chat that edits, compare, undo the turn | the turn left nothing behind | PASS 6.1 % / 49 | PASS 9.8 % / 82 | PASS 6.9 % / 53 | PASS 11.3 % / 115 |
| 5. Time Travel | snapshot restored | PASS 9.6 % / 76 | PASS 10.1 % / 76 | PASS 10.0 % / 88 | PASS 10.6 % / 88 |
| 6. Generate an image, edit in a mask | image made and repainted | PASS 13.3 % / 29 | PASS 11.0 % / 32 | PASS 13.8 % / 37 | PASS 11.7 % / 40 |

**24 of 24 pass, in Rust and in Blood.** The numbers are the share of pixels that differ at all and the number of differences between the trees (13 pt in place and 17 pt in size are allowed). Neither decides whether a case passes.

**The trees are not equal, and the tours don't show that they are.** What the differences are:

- Most are inner parts of Rust's widgets, such as scroll bars and the pieces of a text field, that `ui` doesn't have as elements, and what follows from them: other parents, labels on the field instead of on its part, another report of what can take the focus.
- Texts that are cut end in "…" in Blood's tree, while Rust's has the whole text. Ids made at random differ.
- One named control is missing: `export-profile-pdf`, left out with #212.
- "Undo turn" and "Compare" have a description for screen readers in Rust that Blood doesn't report.

**What the pictures show.** I looked at all 24 pairs. Layout, colours and texts are the same in both languages, and nothing overlaps at 960×640. Differences that remain:

- Text in Blood is a little smaller and lighter, and numbers and paths are in a monospaced font. That is most of the pixel difference.
- The arrows ← and → are smaller, the export list is tighter, and "Expand" sits at the right.
- At 960×640 the canvas header drops the composition's name when there is no room, and the chat of tour 4 stands at another scroll position.
- In tour 6 the generated images differ, because the mock provider draws them at random.
- In tour 3, with the playhead at 2.000, Blood shows the frame for 2.000 and Rust one for 2.967. Blood's second clip also has its film strip.

## 5. One Hour of Random Use

`tools/x2/run-soak --duration 3600 --seed 2026`, English at the start, 1280×800, Blood `zonda_ui` and `zondad`, the same binaries as in the tours:

| | Result |
|---|---|
| Duration | 3,600.4 s |
| Actions | 8,113 of 19 kinds: clicks, drags, scrolling, keys, undo and redo, all drawers, playing, changing deliverable, layout, language and project |
| Crashes or restarts | **0** |
| Edits of the project | 673 revisions; it was open in 94.6 % of the samples |
| Projects at the end | 18 of 18 undamaged, no leftover temporary files |
| Read by Rust | 18 of 18: frozen Rust opens each one, rewrites nothing, and undoes and redoes its whole history to the same project |

| | After 15 s | End | Peak | Slope (limit 6) | Open files: start / peak / end |
|---|---:|---:|---:|---:|---:|
| `zonda_ui` | 144.4 MB | 218.7 MB | 233.5 MB | 0.29 MB/min | 25 / 51 / 25 |
| `zondad` | 115.5 MB | 178.2 MB | 178.3 MB | 0.79 MB/min | 10 / 16 / 10 |

Mean memory in each ten minutes:

| Minutes | 0–10 | 10–20 | 20–30 | 30–40 | 40–50 | 50–60 |
|---|---:|---:|---:|---:|---:|---:|
| `zonda_ui` | 208.9 | 211.4 | 212.0 | 213.5 | 215.3 | 228.0 |
| `zondad` | 126.9 | 148.2 | 159.4 | 160.6 | 168.5 | 169.5 |

Most of the growth comes in the first minutes. Playing the film alone for four minutes levels off at 203 MB after one. **But neither line is flat at the end of the hour**, and I did not look for the cause. A slow leak is not ruled out; a run of several hours would tell.

**The earlier starts, none of which crashed:**

| Start | Length | Result |
|---|---|---|
| 1 | 1,325 s | Stopped on purpose, because the fixes of section 1 changed the app |
| 2 | 3,600 s, 8,152 actions | Reported FAIL: it called empty projects damaged. Rust writes the same files, and read all 47. It also spent all but the first minute in empty projects, so it proved little |
| 3 | 3,600 s, 7,524 actions, 343 revisions | Reported FAIL: the project was open in only 50.1 % of the samples, because the tool often didn't find its way back. All 27 projects were sound and readable by Rust |
| 4 | 3,600 s | The one above, PASS |

Between starts 2 and 4 only the tool changed, not the app. The only check that got looser is the one for empty projects; that the project was open and edited, and that Rust reads the result, are new checks.

## 6. Speed and Sound at Full Size, on a Quiet Machine

Measured before anything else ran, at a load of 0.2 to 3.9, on a private 120 Hz screen (8.33 ms per refresh). The player, the timeline and the engine did not change afterwards.

| 1080p60, 1,200 refreshes per run | Median | p99 | Max | Missed | Late | Sound gaps |
|---|---:|---:|---:|---:|---:|---:|
| **3 layers** (`bench --window --film 3`), 3 runs | **1.36 / 1.40 / 1.37 ms** | **4.72 / 5.24 / 5.07 ms** | 10.36 / 6.89 / 7.31 ms | **0** | 0 | 0 |
| 1 layer, cuts (`bench --window`), 3 runs | 0.69 / 0.68 / 0.70 ms | 2.34 / 2.30 / 2.21 ms | 3.47 / 2.92 / 3.24 ms | 0 | 0 | 0 |
| 1 layer, `player_check`, 3 runs | 0.68 / 0.70 / 0.68 ms | 2.34 / 2.23 / 2.34 ms | 3.81 / 3.72 / 4.65 ms | 0 | 0 | 0 |
| `timeline` window, playing, all in view | 0.70 ms | 2.04 ms | 4.85 ms | – | 0 | – |
| `timeline` window, playing, zoomed in | 0.69 ms | 2.01 ms | – | – | 0 | – |
| `timeline` window, zooming while playing | 0.67 ms | 2.10 ms | 4.30 ms | – | 0 | – |
| Cutting while playing (10 edits, 600 refreshes) | 0.69 ms | 2.04 ms | 2.43 ms | 0 | 0 | 0 |

One refresh of the 3-layer film took 10.36 ms, more than a refresh has, but none was missed. From the key to the saved edit it takes 16.7 ms (median).

Phase 1 had a p99 of 4.2 to 5.3 ms and up to 5 missed refreshes for one layer, but under a load of 6. The better numbers come from the quiet machine as much as from the code.

**Nothing is rebuilt while a film plays.** A test in `zonda_ui` (`panels/player/panel_tests.blood`) plays at 120 Hz and requires more than 40 paints of the player and 0 rebuilds of the view.

**Sound and picture** (limit 4.0 ms):

| Scenario, 5 runs each | Worst | Mean | Wrong pictures | Gaps |
|---|---:|---:|---:|---:|
| From the start | 0.52 ms | 0.11 ms | 0 | 0 |
| Across a trimmed cut | 0.52 ms | 0.10 ms | 0 | 0 |
| After a cut while playing | 0.50 ms | 0.09 ms | 0 | 0 |
| After an undo while playing | 0.52 ms | 0.09 ms | 0 | 0 |
| After a seek | 0.51 ms | 0.17 ms | 0 | 0 |
| **All 225 flashes** | **0.52 ms** | **0.12 ms** | **0** | **0** |

The mean is over the larger error of each flash (its start or its end). With the 3-layer film (`sync --film 3`, 2 runs per scenario) the worst is 0.10 ms for start, loop, seek, new spans and pause. When the sound server itself stops answering, sound is up to 16 ms off until it is back, and within 0.51 ms from a second later.

**Export of 10 minutes, 1080p30** (18,000 frames):

| | Time | Frames per second | Peak memory |
|---|---:|---:|---:|
| Rust | 498.70 s | 36.1 | 1,091 MB |
| Blood | **235.51 s** | **76.4** | 1,185 MB |

Both files have 694,710,548 bytes and are identical. Blood needs 9 % more memory. One run each.

## 7. The Six Left-Out Features

The user left these out. All six issues are open:

| Issue | Left out | What Blood does with it |
|---|---|---|
| #209 | Custom shader packs | The six built-in effects are drawn. Others stay in the project and are named in a notice, but not drawn |
| #210 | External MCP servers | The daemon answers 501. `external-mcp.json` is neither read nor written |
| #211 | Updates and installer | Not there. The Blood app can't be installed as a package yet (#217) |
| #212 | PDF export | Refused with a clear error; the export list has no PDF. The setting stays in the project |
| #213 | Social copy templates and limits | Not in the copy panel, nor among the agent's tools |
| #214 | Brand kits | Not in the app, nor among the agent's tools. What a kit once set in a project stays |

An agent has 40 of Rust's 44 tools. The four missing ones belong to #213 and #214. A project that relies on custom shaders therefore opens and keeps them, but **looks different** in Blood.

## 8. Left-Out Data Stays Byte for Byte

`apps/zondad/tests/preserve_tests.blood` works on a project with a shader from a file, an inline shader, a brand kit and a PDF deliverable. It edits, undoes, redoes, takes and restores a snapshot, and reopens the project. After each step the records on disk must be the same bytes as before. It passes. It also takes them away with an edit and checks that undo and a restored snapshot bring them back.

The comparison harness generates projects with these records too and compares the files with Rust's. #210, #211 and #213 keep nothing in a project, except that copy already made from a template is ordinary text.

## 9. What Is Not Covered

**Not run here:**
- The replay of Rust's daemon and CLI tests (X1's numbers are cited), Rust's rebuild times (Phase 1's), and the harness's `mutants` mode.
- Trying the app by hand. The list of ten things to try is at the end of the tour tool's report.

**What no test covers:**
- **Real hardware:** screens with fractional scaling or variable refresh, several monitors, speakers, Bluetooth.
- **X11:** every window ran on headless Wayland. macOS and Windows have no port, and the program needs a CPU with AVX2.
- **Real agents and providers.** Agents, image services and Whisper are stand-ins in all tests.
- **Typing with an input method** and use with a real screen reader.
- **Large projects:** the longest film was 10 minutes, and no tour or soak had hundreds of clips. The soak is one seed at one size, with a short 360p film, and never writes to an agent.

**Known small faults (low):**
- Memory still grows slowly after an hour of use (section 5).
- The Inspector shows the bare keys `deliverables-kind-static`, `deliverables-kind-timed` and `layers-action-hide`, `-show`, `-lock`, `-unlock` instead of words. Rust asks for the same keys, which its language files don't have either; the port copied that on purpose.
- Tooltips don't show on disabled controls nor with keyboard focus, as Rust's do. They don't fade, and stay in place when the element below scrolls away.
- "Undo turn" and "Compare" have no spoken description.
- Dev builds of the daemon take 12 to 19 s after an edit.
- The lint remarks of section 3.

**Open follow-ups:** #215 (use upstream's packages, remove unused vendored ones), #216 (web version), #217 (hardening and packaging before a release), and #209 to #214.
