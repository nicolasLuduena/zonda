---
bump: patch
---

Hardened project persistence, snapshot storage, and MP4 export against mid-operation crashes (`SIGKILL`) and full-disk (`ENOSPC`) failures by adding a crash-safe redo commit journal for multi-file project commits, atomic `history.db` genesis with read-side hot-journal settlement, and explicit AVIO flush + `fsync` checks before publishing exported MP4 files.
