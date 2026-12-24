---
bump: patch
---

Fixed a security problem: a playlist renamed to look like a video or audio file could make Zonda read and show other local files. Such files are now refused on import, relink, playback, export and audio extraction. TGA, PAM, WBMP, PTX and X-Face pictures, and pictures with a pattern such as `%03d` in their name, can't be imported any more, because FFmpeg reads those with the same code that opens numbered series of files. A named pipe in place of a clip no longer hangs playback, and the preview now says which clip's file can't be read.
