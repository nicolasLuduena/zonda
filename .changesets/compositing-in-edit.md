---
bump: minor
---

Edit has controls for how a layer or a clip joins what is under it: a Blend list with all nine modes, the AgX film look with exposure, contrast, shoulder and strength, and "LUT & track matte", where you choose a `.cube` file, set how strongly it works, and pick the layer or track that cuts the selection out. Pointing at a choice shows it on the canvas first. Zonda checks a `.cube` file before it copies it into the project's `assets/luts/`, and says why when it can't use one.
