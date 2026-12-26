---
bump: patch
---

Fixed Time Travel Snapshots failing with "database is locked" when two are made at the same time on a busy computer or a slow disk. The second one now waits up to 30 seconds for its turn, and only the time it really spends waiting counts. The app and the command line wait along with it, instead of reporting an error after 10 seconds for a snapshot that is still made.
