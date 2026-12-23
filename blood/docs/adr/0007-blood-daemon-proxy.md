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
- **Chats and their agents are Blood's** (`apps/zondad/chats/`). One task looks after each chat with an agent: it starts the agent, passes on what the agent streams, saves it, and carries out what clients ask in the meantime. All tasks share one record of the chats behind one lock, and whoever writes a chat file holds that file, so a reader never sees a turn that is neither running nor ended.
- **Agents get tokens from Blood, and Rust never sees them.** `/v1/mcp` itself stays Rust's until the `mcp` group moves. Rust would let the inner token do anything in any project, so Blood checks first what an agent may do: only its own project, and only media inside it. It then writes the call anew from what it checked, because two JSON readers can understand one text differently. A person's own call to delete a project is held up the same way, to see whether a chat is at work there.
- **No agent outlives us.** An agent is started by way of our own program, which asks the kernel for `SIGKILL` when the daemon dies and then becomes the agent. Processes the agent starts are not covered.
- **No secret reaches a file or a client.** Everything an agent says is scrubbed with every secret this daemon has known since it started, before it is sent and before it is saved. Text that could be the beginning of a secret is held back until more arrives.
- **The Rust daemon can't outlive us.** The process we start first asks the kernel for `SIGTERM` when its parent dies, checks that the parent is still there, and only then becomes the Rust daemon. That holds when we are killed with `SIGKILL`. At a normal stop we send `SIGTERM`, wait up to 10 seconds, then kill it. Locks are `flock`s, so a dead daemon never holds one; a new daemon waits for the old Rust one's lock before it starts another.
- **We don't outlive it either.** If it ends by itself, its undo history and running chats are gone. We stop with exit code 1 and clients start a new daemon, as they do when the Rust version crashes. Starting it again behind their backs would hide the loss.
- **One loop, no thread per connection.** One thread owns every socket. Eight workers do what may wait for the disk. A connection carries one request, which is how our clients already use the daemon.
- **One feed per followed project.** Clients that follow the same project share one WebSocket to the Rust daemon and one ring of 1,024 events or 16 MiB. A client that falls behind the ring gets `resync_required` and continues from the oldest event left, as in Rust. Its place in the ring is a number, so a slow client costs no more memory than a fast one.
- **Writes to one project take turns between daemons.** A write waits for every earlier write to that project that belongs to the *other* daemon. Writes for the same daemon overlap, because each daemon orders its own, and a chat prompt that waits for a permission answer would otherwise block the answer. If the client of a write leaves, its turn lasts until the Rust daemon has closed its side.
- **Projects are open in both daemons, and the files are what they share** (`apps/zondad/edit/`). Opening, reading, transactions, undo, redo and Time Travel are Blood's. Both daemons compare their copy with the files before each use, as Rust always did, so neither can write on top of an old state.
- **What the engine lacks goes to Rust whole.** Blood tries a transaction in memory. If `zonda.engine` answers `Unsupported` for any command, nothing has been written, and the same request takes a turn as Rust's. Going back to a snapshot and undoing a chat turn take this way until the engine has `RestoreDocument`.
- **Rust hears of Blood's changes before its next request.** Blood asks it for a transcript nobody has, which makes it read the files again and tell its followers to start over. They have Blood's event already, so the feeds leave out exactly that one notice. A change that neither daemon made is still announced.
- **Blood hears of Rust's by looking.** After a turn of Rust's it first asks whether an agent or a media job is at work in the project. While one is, every edit goes to Rust; after that Blood reads the files again.
- **Every request that names a project takes turns, reads too.** So do agents' tool calls, which name theirs inside the session token: one of those waits for the edits of all projects.
- **Rust listens on our port at `127.0.0.2`.** It would tell agents of its own to call `127.0.0.1` at its port, and that is us. It starts none any more.
- **An event of Blood's waits up to 250 ms for an earlier one of Rust's** that a feed has not delivered yet, so followers see revisions in order.

## Rejected

- **The vendored `http` reactor.** It keeps its poller to itself, so the upstream sockets and the feeds couldn't share its loop, and it frames answers again instead of passing bytes on. We use its sans-IO parser and WebSocket codec.
- **A thread per connection.** Blood allows 255 threads; the lab's 290th listener hung.
- **Clients talk to both daemons.** Every client would have to know which routes moved, and there would be two tokens to protect.
- **A strict queue for all writes.** See above: it can deadlock a chat with its own permission question.
- **Handing the inner token over by pipe or environment.** The Rust daemon is frozen and only writes `daemon.json`.

## Consequences

- Agents of a daemon bound to `[::1]` still can't reach their tools: they are told `127.0.0.1` whatever the address, as in Rust.
- A daemon that restarts no longer knows the secrets that were deleted before. Chats are saved without them, so only chats that the Rust version saved can still show one.
- When the daemon is killed, up to half a second of what an agent said last is not in the file yet, and more in a very large chat. Rust has the same limit. The next read ends the turn and keeps what is there.
- Agents hear of a changed skill with the next prompt. Rust waits for `/v1/plugins/reload`, whose `config_dir` chats don't follow either: they read the daemon's own configuration folder.
- **`.Left_out` closes routes, not features.** The frozen Rust daemon still offers brand kits and social copy as MCP tools and commands, which ends when the `mcp` and `commands` groups move. Its agents got the servers in an existing `external-mcp.json`; Blood's don't.
- `/v1/external-mcp` answers 501 even for a folder that Rust would refuse with a 4xx. Two frozen tests in `acceptance_secrets_config_dir_guard` check that 4xx, and need adapting for a daemon without the feature.
- Two processes run: Blood's needs 5 to 8 MB with 320 clients, the Rust one what it always did.
- `zondad-rust` must be installed beside `zondad`, or named by `ZONDA_RUST_DAEMON_BIN`.
- Deviations from Rust: unknown paths and wrong methods get a JSON body, where Rust's is empty; a body over the limit is refused before its path is looked at; a WebSocket client may send at most 64 KiB per message; paths and settings must be UTF-8.
- When every group is `.Blood`, `child.blood`, `turns.blood`, the forwarding in `front.blood` and the feeds in `hub.blood` are deleted.
