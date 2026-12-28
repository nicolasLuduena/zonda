# Publishing the Library

The Library's content lives in its own repository, `zonda-library`. `tools/library`, in this repository, checks a checkout of it and publishes it:

```sh
tools/library check ../zonda-library
tools/library publish ../zonda-library --dry-run
tools/library publish ../zonda-library
```

## Add an item

Make a folder with any name in the top folder of `zonda-library`. Put in it one file and an `item.json`. `kind` says what the file is:

| `kind` | File | At most | Preview |
|---|---|---|---|
| `template` | `template.json` + `assets/` | 1 MiB (`template.json`), 25 MiB per asset | optional (`preview.mp4`); thumbnail rendered automatically |
| `photo` | JPEG, PNG or WebP, saved upright | 25 MiB | |
| `clip` | MP4 | 50 MiB | always |
| `sound` (music too) | MP3, M4A, WAV, OGG or FLAC | 25 MiB | only when the sound is over 4 MiB |
| `sticker` | PNG or WebP with a clear background | 25 MiB | |

A preview is a second file, named `preview` with its own ending, in the same folder. It plays while somebody points at the item, so nobody downloads the whole file to look or listen. It is at most 4 MiB. You make it yourself, for example with:

```sh
ffmpeg -i street.mp4 -vf scale=-2:360 -crf 30 -c:a aac -b:a 64k preview.mp4
ffmpeg -i long-song.wav -c:a libmp3lame -b:a 96k preview.mp3
```

The `item.json`:

```json
{
  "id": "sunset-beach",
  "kind": "photo",
  "title": "Sunset Beach",
  "keywords": { "en": ["sunset", "beach"], "es": ["atardecer", "playa"] },
  "author": "María López",
  "source_page": "https://example.org/photos/sunset",
  "licence": "CC0-1.0",
  "licence_page": "https://creativecommons.org/publicdomain/zero/1.0/",
  "date_checked": "2026-12-20",
  "approved_by": "Nico",
  "approved_on": "2026-12-21"
}
```

- `id` is the item's name for good. Projects remember it, so don't change it or use it again for something else.
- `licence` is `CC0-1.0` or `Public domain`. Nothing else is accepted, since nobody has to credit an item in their video.
- `date_checked` is the day somebody read the licence on `licence_page`.
- The size, hash, length and thumbnail are worked out for you. The thumbnail of a clip is its first frame.

Files in the top folder, and names that start with a dot, are ignored. Every other folder there has to be an item. Links are refused.

## Approve it

The person who approves an item looks at or listens to the file, checks its source and its licence, and then fills in `approved_by` and `approved_on`. An item without them is refused.

`check` says everything that is wrong, one line for each problem, and exits with 1. It needs neither the network nor a key, so it can run on every pull request of `zonda-library`.

## Publish

Set these in the environment. The key is a Cloudflare R2 API token that may read and write objects in this one bucket. It is never written to disk or printed.

| Variable | Value |
|---|---|
| `ZONDA_LIBRARY_STORE_URL` | `https://<account>.r2.cloudflarestorage.com/<bucket>` |
| `ZONDA_LIBRARY_ACCESS_KEY_ID` | The token's access key id |
| `ZONDA_LIBRARY_SECRET_ACCESS_KEY` | The token's secret access key |

`publish --dry-run` lists what would be added, changed and removed. `publish` lists the same and does it.

- Files are stored under their SHA-256 and never overwritten. The list, `index.json`, goes last. If something fails on the way, the app still sees the old list: run `publish` again and it carries on.
- When someone else published in the meantime, it stops instead of undoing their work. Run it again.
- The app looks for a new list at most once a day, so new items can take a day to appear.

## Remove an item

Delete its folder and publish. The item leaves the list, but its files stay in the bucket, so apps with an older list keep working. Projects that use it have their own copy.

If a file has to go for good, for example for a legal reason, publish without the item first and then delete its files in Cloudflare's dashboard. Their names are the `sha256` values in the last `index.json` that had the item.

## The set that comes with the app

The sounds and stickers that work without internet are in this repository, in [`packaging/library`](../packaging/library). The folder has the list and the files just as the bucket has them, and the bundles put it beside the programs. The daemon finds it from where it is itself, so a daemon that was only built has none.

To add or change items, make their folders as above in any folder outside this repository, and run this from the top folder of this one:

```sh
tools/library bundle ~/new-items
python3 packaging/starter_library.py notices
```

- The first command checks the items and adds them to the set. An item with an `id` that the set has already takes its place. `approved_by` and `approved_on` aren't needed: the pull request is where the set gets approved.
- The second prints the table for [`THIRD-PARTY-NOTICES.md`](../THIRD-PARTY-NOTICES.md). Replace the old one with it.
- `python3 packaging/starter_library.py check packaging/library --notices THIRD-PARTY-NOTICES.md` says what is wrong with the set. The whole folder has to stay under 10 MB (10,000,000 bytes).
- To remove an item, delete its entry from `packaging/library/index.json` and the files that only it had, and update the notices.

Publish these items to the bucket too, if you like, with the same `id`. An item that is in both, by its `id` or by its file, shows once, and it is always the one that came with the app, since that one also works without internet. So a newer file for such an item reaches people only with a new version of the app.
