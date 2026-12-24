---
bump: patch
---

Fixed a security problem: a playlist renamed to look like a video or audio file could make Zonda read and show other local files. Such files are now refused on import, playback, export and audio extraction.
