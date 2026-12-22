---
bump: patch
---

Kept edits that several programs make at the same time: `zonda import` and `zonda snapshot` now go through a running Zonda, count as an undoable edit, and never overwrite newer work, with or without Zonda running. Creating or deleting a Project that fails part-way no longer leaves a half-made folder behind or a deleted Project in the list. Audio and caption clips can no longer read past the end of their source; a Project that has such a clip is refused with a message that names it. Media tools of a Project are now always preferred over global and built-in ones.
