---
bump: patch
---

Fixed Windows HTTPS downloads failing with `unexpected secondary DNS lookup blocked by SSRF pinning` under libcurl builds compiled with `USE_HTTPSRR=ON` by disabling TLS ALPN on HTTP/1.1-only requests, pinning `CURLOPT_IPRESOLVE` and permanent `CURLOPT_RESOLVE` entries, and verifying socket-level IP pinning in `classify_curl_result`.
