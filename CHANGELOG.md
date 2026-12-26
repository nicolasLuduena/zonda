# Changelog

All notable user-facing changes to Zonda are recorded in this file via [`.changesets/`](.changesets/README.md).

## [0.4.0] - 2026-12-26

### Features

- Layers and clips can have a blend mode (multiply, screen, overlay, add, difference, soft light, darken, lighten) and a track matte, which cuts them out with the alpha or the luma of another layer or track, also inverted. A hidden layer or track can be the matte. Agents set both with the commands that update a layer or a clip; existing projects look as before.
- Emojis in texts and captions are drawn in colour on the canvas and in exports, sharp at any size and the same on every computer.
- Chats now go on where they left off after Zonda restarts, the agent stops or a turn fails, when the agent can reopen them. When it cannot, or you switch agents, Zonda says so above the message box and sends a short summary of the chat with your next message. An agent that is slow to start no longer holds up the rest of the window, and you can cancel your message meanwhile. Chats saved by 0.3.0 still open; 0.3.0 and older cannot open chats that this version has used.
- Fixed step rows drawing over each other in long agent turns, showed the agent's messages between the tool calls they came between, and kept the newest step in view while a turn runs. Chats saved by 0.3.0 still open; 0.3.0 cannot open chats saved by this version.
- Two new color filters for layers and clips: `cube-lut` applies a 3D `.cube` color table (2 to 65 steps a side) from the project's `assets/`, and `agx-tone-map` gives pictures the AgX film look, with exposure, contrast and highlight sliders. `apply_shader_filter` applies both; `cube-lut` needs the file's path as `lut`. Existing projects look and save as before.
- Images, videos, sounds and fonts of an open project now update by themselves when another program changes, removes or puts back their files. New, changed and removed plugins and skills appear in their lists without a manual reload.
- The Linux archive and AppImage hold the new version of Zonda, which does not update itself: get new versions from the releases page. They need Ubuntu 26.04, or another desktop with glibc 2.43 or newer, and a processor with AVX2. `install-linux.sh --uninstall` removes the app and leaves your projects and settings.
- The window has one set of corners, gaps and letter sizes. Every button, tab, row, field and menu now looks the same when it is pointed at, pressed, chosen, used with the keyboard or off, and what is chosen has the accent colour behind it everywhere, tabs included.
- Photos can go on a video track, between, before or after videos. They can be trimmed to any length, split, moved and joined with crossfades and wipes, and they show in playback, `render_frame` and MP4 export. Drag one from Media onto the video lane: it goes before or behind the clip there, and later videos make room with their sound. Pressing a photo in Media puts it on the video track where that is free at the playhead, and over the video elsewhere. The Inspector shows no speed and no place in the file for a photo. Projects without photos on a video track stay as they are. Zonda 0.3.0 and older cannot open a project that has one. They say "video track clip must reference video SmartMedia" and leave its files as they are.
- Pulling a corner of what is picked on the canvas keeps its proportions; Shift lets them go. Handles at the sides change only the width or the height, and at the sides of a text they wrap its words at another width.
- What is picked on the canvas can be rotated there: drag the round button beside its frame, or use the arrow keys on it. Shift keeps to steps of 15°.
- Text that can't be edited can now be selected and copied with Ctrl+C: chat messages, tool calls, error messages, copy doc previews and transcripts. Drag, double-click a word or triple-click a line. Text fields can be selected with the pointer too, and their caret stands exactly between the letters.
- Text now renders in the font family it asks for: bundled `Liberation Serif` and `Liberation Mono` faces join `Liberation Sans`, `.ttf` and `.otf` files imported into a Project can be used by family name, and text whose family is unavailable is reported with a `font_fallback` layout diagnostic instead of silently changing face.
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
