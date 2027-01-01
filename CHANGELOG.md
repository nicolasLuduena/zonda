# Changelog

All notable user-facing changes to Zonda are recorded in this file via [`.changesets/`](.changesets/README.md).

## [0.15.0] - 2027-01-01

### Features

- Long chats are compacted automatically between turns once they use 120k tokens, so they go on in a fresh session with a summary instead of running into the context limit. Settings → AI Assistant turns this off or changes the threshold, and the chat shows where it happened.
- Added chat context window usage visibility near the composer, manual chat compaction (`/v1/chats/compact`, chat header button, usage chip, and command palette), inline compaction markers in the thread timeline, condensed older-turn recaps on session rollover, and graceful overflow recovery with one-click Compact & retry.
- Pasted images in the chat are now called `Image 1`, `Image 2` and so on, and a highlighted `[Image 1]` appears in your message where you paste, so you can say "use the layout of [Image 1] with the colors of [Image 2]". Numbers are never reused within a message, and the AI is told which image is which.
- Redesigned Zonda UI with Midnight Plum (Dark) and Warm Cream (Light) Matte Editorial design tokens, Hanken Grotesk + Piazzolla bundled typography, full 3-wave Zonda Wave brand mark, draggable left/right outer activity rails with persisted layout, cleaner top bar / two-line project switcher / icon-enriched command palette, and compact 26 pt layer rows.
- Bloodshot animations now live in the project. An AI writes them to `animations/<name>.blood`, can check them and look at stills before rendering, and rendering a changed one updates its clip in place. Edit shows which file a clip was made from and can render it again. Versions bring back the animation files too. Building them needs a Bloodshot source checkout.
- Write to the AI while it works: Enter queues a message for when it is done, Ctrl+Enter (Cmd+Enter on macOS) or Steer interrupts it and sends the message right away. Queued messages can be edited, removed or sent ahead, and Stop stays in reach and pauses them.

### Fixes & Improvements

- Each chat now keeps its own unsent message. Switching chats or starting a new one no longer carries over what you were writing, its skill or its attachments, and the text of every chat's draft is still there after a restart.

## [0.14.0] - 2026-12-30

### Features

- Elevated the Zonda UI visual craft to Apple HIG-inspired sculpted surfaces across Dark (Studio Graphite) and Light (Alabaster) looks: neutral palettes with tonal blue accent continuity, directional top-lit glass panes, recessed segmented tab bars and chat composer wells with lifted controls, Spotlight-style command bar, framed thumbnails, calmer canvas/timeline chrome, and full WCAG AA contrast.

### Fixes & Improvements

- Fixed Windows x64 offscreen wgpu rendering and export (`zonda export --mp4` / `--png`, live canvas, and previews) by moving WebGPU async callbacks to C ABI shims for by-value `WGPUStringView` parameters and adding backend-agnostic adapter fallback on Windows 11 hardware and WARP/headless systems.
- Fixed TLS certificate verification on fresh Windows 11 installations before Windows Automatic Root Certificates Update populates the local `ROOT` certificate store by staging the pinned Mozilla CA bundle (`bin/curl-ca-bundle.crt`) alongside `libcurl-x64.dll` and combining it with `CURLSSLOPT_NATIVE_CA` (preserving custom enterprise/system Windows roots and strict `custom_ca_pem` isolation).

## [0.13.2] - 2026-12-30

### Fixes & Improvements

- Fixed Windows and dual-stack HTTPS downloads by falling back across SSRF-validated IPv6/IPv4 addresses on pre-response TCP connect failures within a single wall-clock timeout budget and enabling the Windows native CA store (`CURLSSLOPT_NATIVE_CA`) for bundled `libcurl-x64.dll` system-CA requests.

## [0.13.1] - 2026-12-29

### Fixes & Improvements

- Hardened `zondad` and secret redaction against encoded-secret leaks (URL-encoded, Base64/Base64URL, and JSON-escaped variants across HTTP, WebSocket, MCP, saved chats, and daemon logs), inherited host credential env leaks into subprocess media tools, orphan media-tool subprocesses on `SIGKILL`, and hostile FIFO runtime paths.
- Hardened project persistence, snapshot storage, and MP4 export against mid-operation crashes (`SIGKILL`) and full-disk (`ENOSPC`) failures by adding a crash-safe redo commit journal for multi-file project commits, atomic `history.db` genesis with read-side hot-journal settlement, and explicit AVIO flush + `fsync` checks before publishing exported MP4 files.
- Hardened first-run experience, Spanish (`es`) narrow-viewport label fitting across panels and popovers, keyboard shortcut-while-typing isolation (`Ctrl+Shift+B` and chat attach search), and actionable EN/ES guidance for unavailable commands and library items.

## [0.13.0] - 2026-12-29

### Features

- Added per-message hover timestamps in Chat using the user's local timezone and active locale, with zero layout shift and full coexistence with text selection and Turn Receipt previews.
- Added a permanent Chats sidebar above the left-pane resource sections with bundled single-color agent logos, live background chat status, date groups, collapsible archive/restore, off-UI-thread search, summary index caching, and an interrupted-reply Continue banner.
- Added a non-destructive Archive/Unarchive overflow menu (`⋯`) on project cards in the top-bar Project switcher and All projects palette, with collapsible Archived sections and persistent archive state in `projects.json`.
- Added temporary scratch projects ("Start without a project") with dashed project bubbles, automatic first-chat naming without undo steps, silent cleanup when untouched, safe Keep promotion (including cross-filesystem copy-and-verify), and hardened Discard that stops running agents immediately.
- Offered ready-made templates directly on the "What are you making?" first screen (showing only locally available templates offline), creating a safely named project and opening "Add your clips" right away, and added single-step undoable clip replacement on template clips in the timeline via a hover/keyboard "Replace" control or dragging a photo or video onto the clip.

## [0.12.0] - 2026-12-29

### Features

- Added 1-click Bloodshot install and update in Settings -> Connected Services (with cryptographic Ed25519 / notarized codesign verification, atomic swap/rollback, and en/es localization), live managed tool resolution, MCP `list_plugins` Bloodshot availability reporting, and ask-before-substituting agent guidance when Bloodshot is not installed.
- Added rich clipboard paste in the Chat composer: paste screenshots (`PNG`, `JPEG`, `WebP`, `GIF`), copied files (`text/uri-list`), and multi-line text directly into a prompt, with automatic resizing to stay within 4 MiB, content-addressed staging in `.zonda/chat-attachments/`, rich-text paste protection, and compact thumbnail previews on attachment chips.
- Added instant next-frame optimistic chat message rendering with seamless daemon reconciliation, clean failed-send rollback with preserved drafts/attachments and inline Retry, and a polished icon-first chat composer with localized labels, tooltips, and shortcut hint.
- Persist left and right sidebar collapsed state across restarts, ignore `Ctrl+B` while typing in text inputs, and auto-expand the left sidebar from Command Palette section commands.
- Extended blend modes, track mattes, and explicit z-order interleaving to timed shapes and timed text layers across document evaluation, GPU rendering, live playback, MP4 export, `inspect_project`, and the Inspector, and added Timeline track z-order reorder controls wired to `ReorderTrack`.
- Added `search_library`, `add_library_item`, and `apply_library_template` MCP tools so AI assistants can search Zonda's ready-made Library, add items by Library ID with full licence provenance, and build filled reels from templates in one undoable turn (returning the song to add and where it starts).
- Added the circular top-bar Project bubble and switcher menu (hover, click, and keyboard accessible) listing the 5 most recent Projects, an All projects palette search view with bubbles, folder paths, last-opened dates, and cross-project `Needs approval` attention indicators.
- Added "Save as template" from the Command Bar and `zonda template save` in the CLI: choose which main-track clips and timed texts are replaceable, confirm author-owned files for any kept non-Library media, validate required title, bilingual search words, and song details, and export a clean publishable template folder (`item.json`, `template.json`, `assets/`) with no guide audio, replaceable footage, personal paths, or edits to the open project.
- Added media-place Templates to the Library: pick a template, choose your videos and photos in "Add your clips", open the song page with "Listen", and create an editable beat-cut reel with the song card ready in a single undoable step.
- Added editable text places and movement to Library templates: "Add your clips" now shows localized text fields (`en` and `es`) with instant live canvas preview, automatic shrink-to-fit and overflow warnings, Brand Kit color and font application where the template allows it, full movement parity with template previews, and "Example text" markers with a one-time non-blocking warning in the Export panel when skipped text remains.

### Fixes & Improvements

- Added an on-demand, SHA-256-verified LGPL-only Linux x86_64 FFmpeg 8 sidecar runtime for Zonda-managed Bloodshot installs (scoped strictly to managed Bloodshot invocations via `LD_LIBRARY_PATH`, with a reproducible build script and CI workflow) and surfaced sanitized missing shared-library basenames in EN/ES Bloodshot status and install error messages.
- Fixed Windows HTTPS downloads failing with `unexpected secondary DNS lookup blocked by SSRF pinning` under libcurl builds compiled with `USE_HTTPSRR=ON` by disabling TLS ALPN on HTTP/1.1-only requests, pinning `CURLOPT_IPRESOLVE` and permanent `CURLOPT_RESOLVE` entries, and verifying socket-level IP pinning in `classify_curl_result`.

## [0.11.0] - 2026-12-28

### Features

- Your own filters and transitions are drawn again: put a shader pack (`shaders.json` and its `.wgsl` files) in the `plugins` folder of a project or of Zonda's settings. Every shader is checked before it is used, and one that can't be drawn is named while the rest of the picture stays.
- The Library now comes with 20 sounds and 20 stickers that work without internet. They are public domain or CC0, so you can use them anywhere and don't have to credit anybody.
- After you export a reel made to a song, a card in the Export panel says which song to add when you post and where to start it. Title and artist come from the audio file and can be changed.

### Fixes & Improvements

- Ctrl+Shift+V now pastes in text fields instead of opening the video drawer. A key that isn't saved yet is still there after switching to another drawer and back. Error messages in the right pane stay in sight while you scroll.

## [0.10.0] - 2026-12-28

### Features

- Import SVG logos and icons, which stay sharp at any size in the preview and in exports. Zonda names the parts of an SVG that it doesn't draw, and refuses one that holds scripts or refers to other files.
- Several chats can edit one Project at the same time: an agent's edit to something that you or another agent changed since it last looked is refused with the current content, instead of overwriting it, and going back to before a turn asks first when others worked meanwhile.
- Tap along with the song to mark its beats, snap clips and the playhead to them, and cut the picked clips to the beat.

### Fixes & Improvements

- Flipped layers stay flipped in Edit, brand-bound values say so, locked and hidden layers can be picked in Layers, and brush masks are drawn as painted and kept when an edit fails.

## [0.9.0] - 2026-12-28

### Features

- The Media Library now has video clips, sounds, music and stickers beside its photos. Point at one to see or hear it, and click or drag it to add it to your project.
- Agents now see which AI image, video, voiceover, sound, cutout and caption tools are ready, in their session context and in `media_status`, and calls without a connected service name the ones to connect in Settings.

### Fixes & Improvements

- The mouse wheel scrolls 72 pt per notch on Linux, two to three times as far as before, and high-resolution wheels scroll in proportion. The timeline and the slides move in steady steps per notch.
- Playback of four stacked 1080p60 videos keeps up with a 120 Hz display, also at cuts.

## [0.8.0] - 2026-12-28

### Features

- Added `tools/library`, one command that checks the Library's content and publishes new photos to the app.

### Fixes & Improvements

- Slides of a carousel open at once: the canvas draws them itself, keeps their photos ready, and shows the last slide until the next one is there.
- Cutting a clip or undoing the cut while the film plays no longer interrupts the sound or the picture.
- Media generation jobs now say why they failed, the Generate Image and Generate Video drawers follow their job to its end and can't start it twice, and Generate Image says when there is no page to place the image on.
- Bundle Microsoft's x64 Visual C++ Redistributable in the Windows installer and install it automatically when missing.

## [0.7.0] - 2026-12-27

### Features

- Upgraded both realtime playback and MP4 export audio mixing to bandlimited Blackman-sinc resampling, added BS.1770-4 loudness mastering, true-peak limiting, sidechain ducking, and declick processing, and upgraded keyframes, motion presets, and handheld camera drift with closed-form spring/Bezier easing and seeded multi-octave noise (#462).
- Added static-frame deduplication in timed MP4 exports to skip redundant GPU renders and readbacks on unchanged frames while preserving bit-for-bit identical output and sample-accurate A/V sync (#461).
- Connecting Claude, ChatGPT (Codex), Gemini, or OpenCode now works out of the box on clean machines without installing Node.js or npm separately. Zonda automatically downloads and verifies a private, pinned Node.js LTS runtime (`v26.15.1`) and native agent binaries with SHA-256 verification and hardened archive extraction (#456).

### Fixes & Improvements

- Separated build, signing, verification, and publishing trust boundaries in the release workflow and hardened Windows FFmpeg and libcurl dynamic linking with `/DELAYLOAD` import libraries and isolated `System32`-only verification (#472).
- Resolved 16 correctness, C memory-safety, and GPU resource-leak bugs across video decoding, offscreen rendering, encoding, and text/timeline components, backed by C sanitizer suites and 60-minute studio soak hardening (#437, #406).
- Hardened media tool output reading against symlink TOCTOU swaps, tightened ACP/Windows path traversal and plugin manifest validation, serialized managed agent upgrades with install locks, and fixed parser and bounds edge cases across core packages (#434, #433).
- Fixed Remove Background command routing, localized ACP session guidance, popover viewport clamping, external edit conflict handling in Copy Docs, media panel reconnect cleanup, and daemon HTTP error mapping (#435).

## [0.6.0] - 2026-12-27

### Features

- A video, or one clip in it, can be filmed by a camera. Open **Camera** in Edit and choose a slow zoom or a pan, a handheld sway, or set keyframes of your own for where it looks, how close it is and how it is turned. Pointing at a choice shows it on the canvas first, playback and the exported MP4 look the same, and nothing in your media changes. Captions stay where they are. Agents can set a camera too.
- Agents can animate the shapes over a video with keyframes: place, size, rotation, opacity, fill color, stroke width and corner radius, each at exact moments and with its own easing. Every change can be undone, and so can a whole turn.
- Shapes over a film can be animated by hand. Each keyframe is a diamond on the shape's bar in the timeline: press it to go there, drag it to another moment, or press Delete. Edit adds and removes keyframes at the playhead and eases them, up to a curve of one's own, and moving a shape with keyframes on the picture changes the moment that is shown. A shape with keyframes that is split looks as it did in both halves.
- Four new animated effects for layers and clips: wind streaks (`motion-streaks`), a light leak with a sun flare (`light-leak`), film grain (`film-grain`) and floating dust (`dust-particles`). Edit has sliders for each, and `apply_shader_filter` applies them. Each keeps a seed in the project, so playback, single frames and exports show the same picture at the same moment.
- Add `zonda doctor` health diagnostics with redacted bug-report export, complete third-party license manifests, reproducible Linux bundles, and clean-container smoke tests.

### Fixes & Improvements

- Add Windows `.exe` installer (Inno Setup 6), multi-resolution Windows and macOS application icons, release install instructions, and live Windows daemon/auto-spawn smoke checks (#397).

## [0.5.0] - 2026-12-27

### Features

- Clips, shapes and texts in a video can move with one press: pick one, open **Movement** in Edit, and choose how it comes in, what it does while it shows, and how it goes out. Pointing at a choice shows it on the canvas first. Movement keeps fitting when you trim, split or move the item, and agents can set it too. Shapes over a video now have their own lane in the timeline.
- Replaced the left-pane toggle chevron with procedural rounded-frame sidebar toggle icons (`PanelLeft`/`PanelRight`) and made the right pane collapsible via the top bar, `Ctrl+Shift+B`, and the Command Palette.
- You can now put titles and other text over a video. Add one from the timeline or the command bar, drag, trim and split its bar, change its words, font and color in Edit, and pull it into place on the canvas. Your AI can do the same, so it no longer has to bake text into a video file.

### Fixes & Improvements

- Going back in a chat asks first when later requests or your own changes would be undone too, and marks what was undone. While a Copy Doc has text that isn't saved, no version is restored, from the chat, the versions or the command bar. While Zonda isn't connected, Send waits with your text and files in place, and Reconnect brings the app back. An answer to the AI's question, or a cancel, that doesn't arrive brings the question back. Opening a chat of another AI no longer offers the models of the last one.
- Without captions, a press on a word of the transcript goes to where its clip really plays it, also when the clip starts later, is trimmed, plays at another speed, or had words cut before. Words that a cut would take from the wrong place can't be cut. While Zonda goes back to a version, whether from the list, the command bar or the chat, all of them say so, and Undo, Redo and other versions wait. Reload in the skills waits for a switch that is still on its way, and an old answer no longer replaces a newer list.

## [0.4.0] - 2026-12-27

### Features

- Layers and clips can have a blend mode (multiply, screen, overlay, add, difference, soft light, darken, lighten) and a track matte, which cuts them out with the alpha or the luma of another layer or track, also inverted. A hidden layer or track can be the matte. Agents set both with the commands that update a layer or a clip; existing projects look as before.
- Your AI can render Bloodshot motion graphics, such as titles and lower thirds, straight into your project. Install `bloodshot` yourself, then ask for a film by name, the part you want and its settings. The video arrives in your media with a note of the film and settings that made it. A new starter Skill, Bloodshot Motion Graphics, shows your AI how.
- Emojis in texts and captions are drawn in colour on the canvas and in exports, sharp at any size and the same on every computer.
- Chats now go on where they left off after Zonda restarts, the agent stops or a turn fails, when the agent can reopen them. When it cannot, or you switch agents, Zonda says so above the message box and sends a short summary of the chat with your next message. An agent that is slow to start no longer holds up the rest of the window, and you can cancel your message meanwhile. Chats saved by 0.3.0 still open; 0.3.0 and older cannot open chats that this version has used.
- Fixed step rows drawing over each other in long agent turns, showed the agent's messages between the tool calls they came between, and kept the newest step in view while a turn runs. Chats saved by 0.3.0 still open; 0.3.0 cannot open chats saved by this version.
- Two new color filters for layers and clips: `cube-lut` applies a 3D `.cube` color table (2 to 65 steps a side) from the project's `assets/`, and `agx-tone-map` gives pictures the AgX film look, with exposure, contrast and highlight sliders. `apply_shader_filter` applies both; `cube-lut` needs the file's path as `lut`. Existing projects look and save as before.
- Edit has controls for how a layer or a clip joins what is under it: a Blend list with all nine modes, the AgX film look with exposure, contrast, shoulder and strength, and "LUT & track matte", where you choose a `.cube` file, set how strongly it works, and pick the layer or track that cuts the selection out. Pointing at a choice shows it on the canvas first. Zonda checks a `.cube` file before it copies it into the project's `assets/luts/`, and says why when it can't use one.
- Settings open on Connected Services: connect ElevenLabs (voiceover), OpenAI (images and voiceover) or Whisper on this computer (captions) without writing a tool. Paste a key and press Test & Connect. The key is tried first and is kept only when the service accepts it, in your user folder and never in a project. What is connected can be used at once in Generate, Copy Docs and Transcript, and is gone from there when you disconnect it. Tools of your own can also take an answer that is the file itself, with `"response_mode": "raw_binary"`.
- Images, videos, sounds and fonts of an open project now update by themselves when another program changes, removes or puts back their files. New, changed and removed plugins and skills appear in their lists without a manual reload.
- The Linux archive and AppImage hold the new version of Zonda, which does not update itself: get new versions from the releases page. They need Ubuntu 26.04, or another desktop with glibc 2.43 or newer, and a processor with AVX2. `install-linux.sh --uninstall` removes the app and leaves your projects and settings.
- Agents can check a film without exporting it: `render_contact_sheet` puts frames from all over a timed Deliverable, or from the times they name, into one picture with a time over each, and `inspect_audio_mix` measures its sound: loudness in LUFS, true peak, clipping, silence, and the level of each track.
- Settings have a new section, Media & Storage. Choose where new projects go, when videos, sounds and pictures are copied into a project or only linked, and whether Zonda follows files that other programs change. It also shows how much room Zonda takes on the disk, and Clear Cache frees what can be made again without touching projects, media, saved versions, chats or AI models. Videos and sounds up to 100 MB are now copied into the project; it was 25 MB.
- The window has one set of corners, gaps and letter sizes. Every button, tab, row, field and menu now looks the same when it is pointed at, pressed, chosen, used with the keyboard or off, and what is chosen has the accent colour behind it everywhere, tabs included.
- Photos can go on a video track, between, before or after videos. They can be trimmed to any length, split, moved and joined with crossfades and wipes, and they show in playback, `render_frame` and MP4 export. Drag one from Media onto the video lane: it goes before or behind the clip there, and later videos make room with their sound. Pressing a photo in Media puts it on the video track where that is free at the playhead, and over the video elsewhere. The Inspector shows no speed and no place in the file for a photo. Projects without photos on a video track stay as they are. Zonda 0.3.0 and older cannot open a project that has one. They say "video track clip must reference video SmartMedia" and leave its files as they are.
- Pulling a corner of what is picked on the canvas keeps its proportions; Shift lets them go. Handles at the sides change only the width or the height, and at the sides of a text they wrap its words at another width.
- What is picked on the canvas can be rotated there: drag the round button beside its frame, or use the arrow keys on it. Shift keeps to steps of 15°.
- Text that can't be edited can now be selected and copied with Ctrl+C: chat messages, tool calls, error messages, copy doc previews and transcripts. Drag, double-click a word or triple-click a line. Text fields can be selected with the pointer too, and their caret stands exactly between the letters.
- Settings has two new sections. Canvas & Playback says how long an added photo stays, by how many degrees things rotate with Shift and whether they settle at right angles, and shows which graphics card draws the window and where the sound goes, with a warning when there is no graphics card. Export & Versions sets the folder and the quality of exports, whether a version is saved before the AI changes a project, and how many automatic versions are kept; versions that you saved yourself are never removed for that. The Export panel can also use another folder or quality for one export.
- There are settings now, behind the gear in the top bar and Ctrl+, with a project open and without one: theme and language, which Zonda remembers from now on, less motion, the AI that answers, a list of all keyboard shortcuts, and what was in the "AI services" drawer. They can be searched in English and in Spanish. "Copy Diagnostics" copies the version, the system and the settings to send along with a problem, without keys, paths or project names.
- ElevenLabs makes sound effects too, with the key you already connected. Your AI can create one from a description, 0.5 to 22 seconds long, and it comes into your project like any other sound. It asks before each paid job, and allowing voiceovers doesn’t allow sound effects.
- Text now renders in the font family it asks for: bundled `Liberation Serif` and `Liberation Mono` faces join `Liberation Sans`, `.ttf` and `.otf` files imported into a Project can be used by family name, and text whose family is unavailable is reported with a `font_fallback` layout diagnostic instead of silently changing face.
- Connect fal.ai to make pictures with Flux and videos with Kling, and to remove the background of a picture. Or remove backgrounds for free on your own computer with Local Cutout, which uses the program rembg. Videos cost far more than pictures, so the card and the question before each paid job say so. The new Plugins & Skills section in Settings turns skills on and off for every project, opens the folders for your own skills and plugins, and tells you in plain words which files Zonda couldn't use. Keys that somebody wrote in such a file are never shown.
- Your AI now learns when things are said in a voiceover it makes: where the speech starts and ends, where the pauses are, and, with ElevenLabs, when each word is spoken. It can fit words to pictures without measuring the audio with another program.
- Choose how your connected services work. In Settings, under Connected Services, pick a default voice for ElevenLabs or OpenAI, listen to a sample of ElevenLabs voices before you choose, pick the model, and choose which Whisper size writes your captions. When two services do the same work, say which one is the default. Generate, Copy Docs and your AI all use what you chose. Your AI now asks you before it starts a job with a cloud service that may charge you. Switch that off under Settings, AI Assistant.
- A new look and layout for the whole window. The command bar is always at the top: search, run a command, open a project or ask your AI from one place, and point at a result to see it on the canvas before you keep it. Outputs, pages and media are shown as pictures; media and layers are dragged straight onto the picture, and clips are moved and resized on a film too. Brand, Edit, Versions and Export are simpler, sound waves stay sharp at every zoom, the chat shows emojis, and connecting Claude, ChatGPT, Gemini or OpenCode takes one button.

### Fixes & Improvements

- A crafted font in a Project can no longer hang Zonda, fill its memory or crash it: text that takes too much work to shape or draw is refused with an error that says so.
- Fixed Markdown in chat replies and copy doc previews: bold, code and link text stays on its line, wrapped lines start below the first, and long chats break lines at the right width.
- Fixed chats losing part of an agent's answer after switching chats, reconnecting or a crash. A turn that Zonda did not live to finish now ends and keeps its text, instead of blocking the chat. One damaged chat file no longer hides the other chats: the chat pane names it and leaves its file as it is.
- Unsaved Copy Doc text now survives switching Deliverables or Projects, reconnecting, and a Copy Doc being removed. Text that no longer has a Copy Doc to open is listed in the Copy tab, where it can be copied or discarded, and no longer locks Time Travel Restore or turn undo.
- Fixed dark rings around translucent layers under filters and transitions, and a white image turning gray in the built-in crossfade and wipe. An image file replaced on disk now shows up on the canvas, and one that cannot be read keeps its last picture; an export shows one version of each image throughout. A filtered Shape too large for the GPU is reported instead of cut off. Layout checks now count Shape strokes and the background, outline and shadow of Captions.
- With FFmpeg 9.1, Zonda also opens the formats that are new in it: ASTC and KTX textures, MVR recordings and Panasonic RW2 photos.
- Phone videos and clips with non-square pixels now show upright and in the right proportions everywhere, audio files with cover art import as audio, incomplete images and files that are not regular files are refused on import, and a failed video decoder is reported at once and replaced instead of hanging the preview.
- Fixed a security problem: a playlist renamed to look like a video or audio file could make Zonda read and show other local files. Such files are now refused on import, relink, playback, export and audio extraction. A named pipe in place of a clip no longer hangs playback, and the preview now says which clip's file can't be read.

  Some pictures can't be imported any more, because FFmpeg knows them only by their names, and reads them with the same code that opens numbered series of files:

  - some SVGs: compressed ones, those in UTF-16, those that begin with a byte-order mark or `<!DOCTYPE`, and those with an XML header or a comment first and then no line that begins with `<svg`;
  - TGA, PAM, WBMP, PTX, X-Face and MNG;
  - PGM, PPM, PBM, PFM and PHM, unless the size or a comment starts the second line;
  - XPM and XBM that don't start in the usual way.

  Magic Lantern video (`.mlv`) can't be imported any more either, because FFmpeg also opens the numbered files beside it.
- Agents, media tools and every other program that Zonda starts no longer get the files that Zonda itself was started with, only their own input, output and error streams.
- Every panel now has the same corners, gaps, letters and control heights, and the words in a heading, a field and a row start on one line.
- Zonda now looks for agents, media tools and the file browser only in the absolute entries of `PATH`. An entry such as `.` or `bin` means a place in the working folder, so a downloaded project could bring a program of its own and have it run under an agent's name.
- Saving, undoing or making any other edit right after clicking another Project can no longer change the wrong Project. The edit is refused with a message that names its Project, unsaved Copy Doc text stays there as a draft, and the text of a refused chat prompt goes back to an empty composer.
- Hardened BYOK secret handling: the secret store refuses Project folders and no longer changes the permissions of existing directories, and Media Tool manifests with raw credentials or `${secret:...}` / `${env:...}` references in their URLs are rejected. Pass secrets through headers or the body template instead.
- Fixed Time Travel Snapshots failing with "database is locked" when two are made at the same time on a busy computer or a slow disk. The second one now waits up to 30 seconds for its turn, and only the time it really spends waiting counts. The app and the command line wait along with it, instead of reporting an error after 10 seconds for a snapshot that is still made.

## [0.3.0] - 2026-12-21

### Features

- Added Linux x64 release bundles (unpacked .tar.zst with install-linux.sh + Type-2 AppImage), Direction C app icons, FreeDesktop desktop entry integration, and unified multi-platform signed latest.json releases.

## [0.2.0] - 2026-12-19

### Features

- Replaced Inno Setup with `rune-update`'s native Windows installer (`Zonda-Setup-<version>-x64.exe`) and added Ed25519-signed in-app auto-updates with `rnpatch-v1` delta support, graceful `zondad` shutdown before swap, and Fluent-localized top-bar update controls.
