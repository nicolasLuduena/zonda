---
bump: patch
---

Fixed dark rings around translucent layers under filters and transitions, and a white image turning gray in the built-in crossfade and wipe. An image file replaced on disk now shows up on the canvas, and one that cannot be read keeps its last picture; an export shows one version of each image throughout. A filtered Shape too large for the GPU is reported instead of cut off. Layout checks now count Shape strokes and the background, outline and shadow of Captions.
