---
bump: patch
---

Fixed TLS certificate verification on fresh Windows 11 installations before Windows Automatic Root Certificates Update populates the local `ROOT` certificate store by staging the pinned Mozilla CA bundle (`bin/curl-ca-bundle.crt`) alongside `libcurl-x64.dll` and combining it with `CURLSSLOPT_NATIVE_CA` (preserving custom enterprise/system Windows roots and strict `custom_ca_pem` isolation).
