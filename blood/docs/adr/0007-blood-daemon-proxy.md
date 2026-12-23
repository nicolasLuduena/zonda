# Blood ADR-0007: Blood's zondad stands in front of the Rust one

- **Status:** Accepted
- **Date:** 2026-12-23

## Context

The Rust daemon has about 70 routes. They are ported in many tickets, and the app, the CLI and agents must keep working after each of them. ADR-0002 at the repository root sets what any Zonda daemon must refuse.

## Decision

Blood's `zondad` replaces the Rust one from the first day. It takes the same arguments, writes the same `daemon.json` and is the only daemon a client can find. What it can't answer yet it passes to a Rust `zondad` that it starts itself.

- **One line per group of routes.** `apps/zondad/routes.blood` gives each group an owner: `.Blood`, `.Rust` or `.Left_out`. A ported group changes one word there, adds an arm to `answer`, and keeps its code in the folder of the group. A left-out group answers 501 with `{"error":"… is not supported in this version"}`; nothing reads or writes its files, `external-mcp.json` included.
- **Security is Blood's.** `Host`, `Origin` and the bearer token are checked on the raw request head, before routing and before the body is read, in the order and words of the Rust version. Tokens are compared as SHA-256 digests in constant time. Heads are limited to 64 KiB and 100 headers, bodies to 1 MiB.
- **The Rust daemon is hidden.** Its runtime folder is `rust/` inside ours, open only to this user. Its token stays in that folder and in our process: a forwarded request loses its `Authorization` header and gets the inner token, and a client that presents the inner token is refused.
- **Agents are the exception.** The Rust daemon still issues session tokens, so only it can check them. On `/v1/mcp`, and nowhere else, a well-formed token that isn't ours is shown to the Rust daemon *unchanged*, which says whether it is good and which project it opens. It never becomes the inner token, which would give an agent the whole API.
- **The MCP server is Blood's, its tools move one by one** (`apps/zondad/mcp/`). Blood reads every call, lists the tools, and carries out those that look at a project, edit it, go through its history, or make pictures and videos. `tool_home` names who has each tool; a call for one of Rust's is passed on as it came. While an agent's turn runs, Blood leaves that project's edits to Rust, which keeps what the project was like before the turn. The tools for brand kits and social copy are left out.
- **The Rust daemon can't outlive us.** The process we start first asks the kernel for `SIGTERM` when its parent dies, checks that the parent is still there, and only then becomes the Rust daemon. That holds when we are killed with `SIGKILL`. At a normal stop we send `SIGTERM`, wait up to 10 seconds, then kill it. Locks are `flock`s, so a dead daemon never holds one; a new daemon waits for the old Rust one's lock before it starts another.
- **We don't outlive it either.** If it ends by itself, its undo history and running chats are gone. We stop with exit code 1 and clients start a new daemon, as they do when the Rust version crashes. Starting it again behind their backs would hide the loss.
- **One loop, no thread per connection.** One thread owns every socket. Eight workers do what may wait for the disk. A connection carries one request, which is how our clients already use the daemon.
- **One feed per followed project.** Clients that follow the same project share one WebSocket to the Rust daemon and one ring of 1,024 events or 16 MiB. A client that falls behind the ring gets `resync_required` and continues from the oldest event left, as in Rust. Its place in the ring is a number, so a slow client costs no more memory than a fast one.
- **Writes to one project take turns between daemons.** A write waits for every earlier write to that project that belongs to the *other* daemon. Writes for the same daemon overlap, because each daemon orders its own, and a chat prompt that waits for a permission answer would otherwise block the answer. If the client of a write leaves, its turn lasts until the Rust daemon has closed its side.
- **Projects are open in both daemons, and the files are what they share** (`apps/zondad/edit/`). Opening, reading, transactions, undo, redo, Time Travel, and importing, relinking and consolidating media are Blood's. Both daemons compare their copy with the files before each use, as Rust always did, so neither can write on top of an old state.
- **What the engine lacks goes to Rust whole.** Blood tries a transaction in memory. If `zonda.engine` answers `Unsupported` for any command, nothing has been written, and the same request takes a turn as Rust's. Going back to a snapshot and undoing a chat turn take this way until the engine has `RestoreDocument`.
- **Rust hears of Blood's changes before its next request.** Blood asks it for a transcript nobody has, which makes it read the files again and tell its followers to start over. They have Blood's event already, so the feeds leave out exactly that one notice. A change that neither daemon made is still announced. The one notice may be about such a change too, when it came between Blood's look at the files and Rust's. So Blood looks again afterwards, and if anything is different, or Rust did not answer, the notice counts again and Blood sends `resync_required` itself for what it found. Followers may hear it twice, which costs them a read; they never miss it.
- **Blood hears of Rust's by looking.** After a turn of Rust's it first asks whether an agent or a media job is at work in the project. While one is, every edit goes to Rust; after that Blood reads the files again.
- **Every request that names a project takes turns, reads too.** A tool call that goes to Rust may touch more than the project it names: it waits for the edits of all projects, and until Rust has heard of all of Blood's changes. The project that Blood is making is nobody's yet: only a tool that changes the list of projects waits for that.
- **Rust listens on our port at `127.0.0.2`.** It tells its agents to call `127.0.0.1` at its port, and that is us, so their calls take turns like everyone's.
- **An event of Blood's waits up to 250 ms for an earlier one of Rust's** that a feed has not delivered yet, so followers see revisions in order.

## Rejected

- **The vendored `http` reactor.** It keeps its poller to itself, so the upstream sockets and the feeds couldn't share its loop, and it frames answers again instead of passing bytes on. We use its sans-IO parser and WebSocket codec.
- **A thread per connection.** Blood allows 255 threads; the lab's 290th listener hung.
- **Clients talk to both daemons.** Every client would have to know which routes moved, and there would be two tokens to protect.
- **A strict queue for all writes.** See above: it can deadlock a chat with its own permission question.
- **Handing the inner token over by pipe or environment.** The Rust daemon is frozen and only writes `daemon.json`.

## Consequences

- Agents of a daemon bound to `[::1]` still can't reach their tools: Rust tells them `127.0.0.1` whatever the address, and did so before.
- **Media jobs run in Blood, and the Rust daemon does not know of them** (`apps/zondad/jobs/`, `apps/zondad/generate/` for pictures and videos, `apps/zondad/mask_jobs/` for cutouts and edits inside a mask, and `apps/zondad/voice/` for voiceovers). Two kinds still run in the Rust daemon: jobs whose tool is behind HTTP, unless `/v1/media-jobs/start` starts them, and jobs in a project whose record of generated media is too large for a request. These things follow, until every media job and tool is Blood's:
  - *Commits.* A finished job sends its change to our own front door with our own token, like any client, so it takes its turn with the edits of both daemons.
  - *Agents' turns.* The Rust daemon takes a snapshot before an agent's turn first changes the project. So the commit of a job that an agent started goes through `/v1/mcp` with the agent's token, and as the user's only when that token is no longer good.
  - *Provenance.* A project's record of provenance can only be replaced as a whole, and the Rust daemon's own jobs add to it at any moment. The answer to `/v1/projects/tx` shows the record that was replaced, so Blood puts back whatever it had not seen, in changes of their own ("Keep the record of generated media", each one step of undo), until nothing was missed.
  - *MCP.* `media_job_status`, `media_job_cancel` and `delete_project` take our jobs into account, for the agents of a chat too. The Rust daemon still carries these tools out; we add to its answers. Whether a project may be deleted is settled when the call's turn has come, at the last moment before Rust gets it. While a job is active Blood also follows its project's events, because the Rust daemon does not delete a project that somebody follows.
  - *Waiting.* An agent that waits for a picture holds no turn, so the project can be edited meanwhile. For a cutout it waits as long as the tool takes, as in Rust.
  `apps/zondad/tests/live_jobs.py ZONDAD ZONDAD_RUST` checks all of this with both daemons.
- **Jobs that ask a provider over HTTPS** go through `zonda.https_client` for every request: the name is looked up once, each address is checked, and the checked address is the one dialled. Timeout, cancel and shutdown also end a lookup that hangs.
  - Like the Rust daemon, `SSL_CERT_FILE` and `SSL_CERT_DIR` replace the system's certificates. If they are set and nothing loads, every request is refused.
  - `apps/zondad/tests/live_https_jobs.py ZONDAD ZONDAD_RUST` checks certificates, addresses and secrets with both daemons, on a network and DNS server of its own.
- **Explicit S5 disk-scrubbing gate (chat persistence):** while `chats` stays `.Rust`, the frozen Rust daemon still persists `.zonda/chats/<id>.json` on disk (and under `--left-out`, where external MCP is dropped, it does not scrub user-stored secrets in `secrets.json`). Blood's proxy scrubs live WebSocket chat events and HTTP responses (both 2xx JSON and error bodies) for `/v1/chats/get`, `/v1/chats/list`, `/v1/chats/config`, `/v1/chats/prompt`, `/v1/chats/permission`, and `/v1/chats/cancel` in transit so the UI never displays raw user secrets. Retired (deleted or rotated) secrets are retained in memory inside `SecretCache` for the daemon's lifetime so older chats and post-turn `/v1/chats/get` responses stay redacted even after turns finish; a daemon restart loses those retired in-memory secrets until S5 moves chat disk writes into Blood. **S5 owns wiring `zonda.redact.scrub_turn_secrets` and `zonda.redact.scrub_unfinished_turn_secrets` before writing `.zonda/chats/<id>.json` on disk** when chat persistence moves into Blood.
- **`.Left_out` closes routes, not features.** The frozen Rust daemon still offers brand kits and social copy as commands, and gives its agents the servers in an existing `external-mcp.json`. That ends when the `commands` and `chats` groups move.
- `/v1/external-mcp` answers 501 even for a folder that Rust would refuse with a 4xx. Two frozen tests in `acceptance_secrets_config_dir_guard` check that 4xx, and need adapting for a daemon without the feature.
- Two processes run: Blood's needs 5 to 8 MB with 320 clients, the Rust one what it always did.
- `zondad-rust` must be installed beside `zondad`, or named by `ZONDA_RUST_DAEMON_BIN`.
- Deviations from Rust: unknown paths and wrong methods get a JSON body, where Rust's is empty; a body over the limit is refused before its path is looked at; a WebSocket client may send at most 64 KiB per message; paths and settings must be UTF-8.
- When every group is `.Blood`, `child.blood`, `turns.blood`, the forwarding in `front.blood` and the feeds in `hub.blood` are deleted.
