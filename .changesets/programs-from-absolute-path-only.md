---
bump: patch
---

Zonda now looks for agents, media tools and the file browser only in the absolute entries of `PATH`. An entry such as `.` or `bin` means a place in the working folder, so a downloaded project could bring a program of its own and have it run under an agent's name.
