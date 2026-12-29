---
bump: patch
---

Hardened `zondad` and secret redaction against encoded-secret leaks (URL-encoded, Base64/Base64URL, and JSON-escaped variants across HTTP, WebSocket, MCP, saved chats, and daemon logs), inherited host credential env leaks into subprocess media tools, orphan media-tool subprocesses on `SIGKILL`, and hostile FIFO runtime paths.
