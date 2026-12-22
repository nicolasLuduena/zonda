---
bump: patch
---

Hardened BYOK secret handling: the secret store refuses Project folders and no longer changes the permissions of existing directories, and Media Tool manifests with raw credentials or `${secret:...}` / `${env:...}` references in their URLs are rejected. Pass secrets through headers or the body template instead.
