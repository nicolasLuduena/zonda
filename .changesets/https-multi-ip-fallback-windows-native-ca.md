---
bump: patch
---

Fixed Windows and dual-stack HTTPS downloads by falling back across SSRF-validated IPv6/IPv4 addresses on pre-response TCP connect failures within a single wall-clock timeout budget and enabling the Windows native CA store (`CURLSSLOPT_NATIVE_CA`) for bundled `libcurl-x64.dll` system-CA requests.
