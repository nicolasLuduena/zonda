---
bump: minor
---

Text now renders in the font family it asks for: bundled `Liberation Serif` and `Liberation Mono` faces join `Liberation Sans`, `.ttf` and `.otf` files imported into a Project can be used by family name, and text whose family is unavailable is reported with a `font_fallback` layout diagnostic instead of silently changing face.
