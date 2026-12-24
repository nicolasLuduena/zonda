# Library: ready-made content and templates

Status: draft, waiting for the maintainer's approval.

**Goal:** someone opens Zonda, picks a template or searches a word, and has something worth posting. No account, no keys, no setup, no licence reading.

**Decided with the maintainer**

- We host a small, hand-checked library as plain files. No accounts and no search server.
- Launch with about 300 items and 20 templates. The maintainer approves 3–5 new templates a week.
- Zonda never hosts, ships or downloads viral songs. The person adds the song inside Instagram or TikTok.
- No YouTube downloader, record-label deals or personal stock-site keys.

## What the person sees

### Search

- The search box at the top of the **Media** tab (left) finds the person's own media and the Library together: "Yours" first, then "Library". There is no separate place to learn.
- With nothing typed, Library shows rows: Templates, Photos, Clips, Sounds, Stickers.
- Pointing at an item previews it; pointing at a sound plays it. Pressing or dragging adds it, as with any media. Adding is one undoable step.
- The command bar finds Library items too, and the AI can search and add them.
- Offline, items already used and those shipped with the app still work. Others say "Needs internet".

### Templates

- Templates appear in the Library and on the first-run "What are you making?" screen.
- Pressing one opens "Add your clips" with one button. The person picks any number of videos and photos.
- Zonda fills the places in order and cuts to the beat. With too few files it repeats them; with too many, the rest go to Media. The result is a normal, fully editable output.
- Any place can be replaced later by dropping something else on it.

### Songs

- A song template shows the song's name and artist, and a "Listen" link that opens the song's page on its platform.
- The timeline shows beat marks. Moving or trimming a clip snaps to them.
- After export, one card says: **"Add this song when you post: *Song*, *Artist*. Start it at 0:42."** It has a Copy button for the song name.
- **Your own song (backup path):** "Use a song" on any reel imports a file as a **guide track**: heard while editing, left out of every export. The person taps a key along with it to set the beats.
- An ordinary sound or music item is exported as usual. The guide track is always labelled "Not in the export".

## What is in the Library

| Kind | Launch amount | Accepted licences |
|---|---|---|
| Templates | 20 | Made by us |
| Photos and clips | 150 | Public domain or CC0 |
| Sounds and music | 100 | Public domain or CC0 |
| Stickers | 50 | Public domain, CC0, or permissive with its notice shipped |

- Everything may be used commercially with no credit in the person's video. An item that needs credit there is not accepted.
- Each item records its author, source page, licence, licence page and the date it was checked. "About this item" shows them.
- No recognisable brands or logos. No recognisable people unless the source documents their permission.
- A template stores a song's title, artist, start time and beat times. It never stores its audio, lyrics or cover.
- An offline set of 3 templates, 20 sounds and 20 stickers ships with the app.

## How it works

### Hosting

- Plain files on Cloudflare R2, behind a domain we control. `index.json` lists every item; other files are named by their SHA-256, so a published file never changes.
- The daemon checks for a new index at most once a day, when the Library is opened, and keeps the last good one.
- Search runs on the person's computer. Search words, project content and identifiers are never sent. The host necessarily sees the network address and which files are fetched.
- Removing an item takes it out of the index. Projects already using it keep their copy.

### In the daemon

- The UI and the AI reach the Library only through `zondad`: search, preview, add, and apply a template.
- Adding downloads the file, checks its size and SHA-256, then uses the ordinary import, so it is copied into the project's `assets/`. The licence record is stored with it in `ext["zonda.library"]`.
- The index and templates are untrusted input: HTTPS only, one fixed host, the existing private-address guard, and size, count and depth limits before decoding. They hold data, never code or shaders.
- Previews live in a bounded cache under the user's cache folder, never in the project.

### In the document

Following how captions and effects are stored, the types live in `pkg/doc` and the data in namespaced `ext` keys. Both are checked on load.

- `ext["zonda.template_slots"]`: for each composition, its named places (media or text) and the clip or layer each one fills. This is the glossary's **Template Slot**.
- `ext["zonda.sound"]`: for each timed composition, the song's title, artist, page and start time, the beats as exact ticks, and the guide track's id if there is one.
- A template is a folder with `template.json` (one composition plus these records) and its assets. Applying one creates a new output in a single transaction.

### Publishing

- The content lives in its own repository, `zonda-library`: one folder per item with its file and an `item.json`.
- One command checks every item (licence fields, sizes, duplicates, that templates open and render), builds the index and uploads it. It refuses to publish an item nobody has approved.

## What Zonda lacks today

Checked in the code on `redesign/workbench`. Templates wait for the first three.

- **Text in videos**, apart from captions, which need a transcript: #231.
- **Photos on the main video track:** #251.
- **Movement** (zoom, slide, pop) for clips and shapes: #252.
- **SVG on import:** #146. Until then, stickers ship as PNG or WebP.

## Tasks

Each is usable by itself. Order matters only where noted.

1. **Find and add:** hosted index with photos, search in Media, one-press add, licence record, "About this item".
2. **Sounds, clips and stickers:** the other kinds, with previews, and the offline set. After 1.
3. **Text, photos and movement in videos:** #231, #251 and #252.
4. **Beats and guide track:** import a song, tap beats, snap to them, leave it out of the export, and show the "Add this song" card.
5. **Templates:** places, "Add your clips", applying as one step. After 1, 3 and 4.
6. **Publishing command and `zonda-library`:** the smallest form comes with 1; approval and template checks come with 5.
7. **Library for the AI:** search, add and apply as agent tools. After 5.

Later, each needing its own decision: "more from the web" (needs our own search service, a change to ADR-0005, and Openverse's agreement on limits), finding beats automatically, and packs from other people.

## Done when

- A new user with no account goes from opening Zonda to an exported reel by picking a template and their clips, and nothing else.
- An export of a project with a guide track contains none of its sound. A test compares it with the same project without the track.
- Every beat cut lands on the frame nearest its beat.
- A wrong hash, an oversized file, a malformed index, a redirect to another host or a lost connection leaves the project unchanged and says what happened in one plain sentence.
- With the network off, the editor, the offline set and every existing project work as before.
- All text is in Fluent, `en` and `es`. The Media tab stays under 8.33 ms per frame while scrolling.

## Before launch

- The maintainer opens the Cloudflare account and chooses the domain (planned for 2026-12-25).
- A lawyer looks at naming songs, storing beat times and the licence rules above.
