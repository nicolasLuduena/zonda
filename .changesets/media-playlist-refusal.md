---
bump: patch
---

Fixed a security problem: a playlist renamed to look like a video or audio file could make Zonda read and show other local files. Such files are now refused on import, relink, playback, export and audio extraction. A named pipe in place of a clip no longer hangs playback, and the preview now says which clip's file can't be read.

Some pictures can't be imported any more, because FFmpeg knows them only by their names, and reads them with the same code that opens numbered series of files:

- some SVGs: compressed ones, those in UTF-16, those that begin with a byte-order mark or `<!DOCTYPE`, and those with an XML header or a comment first and then no line that begins with `<svg`;
- TGA, PAM, WBMP, PTX, X-Face and MNG;
- PGM, PPM, PBM and PFM with the whole header on one line, and XPM and XBM that begin with some other comment.
