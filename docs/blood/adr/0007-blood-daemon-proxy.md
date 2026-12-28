# Blood ADR-0007: Blood's zondad stands alone

- **Status:** Accepted. The proxy bridge to the Rust daemon that this ADR was first about is retired.
- **Date:** 2026-12-23

## Context

The Rust daemon has about 70 routes and 44 tools for agents. They were ported in many tickets, and the app, the CLI and agents had to keep working after each of them. So Blood's `zondad` replaced the Rust one from the first day and passed on what it could not answer yet to a Rust `zondad` that it started itself. ADR-0002 at the repository root sets what any Zonda daemon must refuse.

## Decision

**Blood's `zondad` is 100% standalone.** It starts no other daemon, forwards nothing and looks for no Rust program. The child process, the forwarding of requests and events, and the turns that the two daemons took with each other are deleted. It takes the same arguments as the Rust one and writes the same `daemon.json`.

- **One line per group of routes.** `apps/zondad/routes.blood` gives each group an owner: `.Blood` or `.Left_out`. A left-out group answers 501 with `{"error":"… is not supported in this version"}`; nothing reads or writes its files, `external-mcp.json` included.
- **Every tool has a home.** `tool_home` says who carries out each tool of the agents' list: a worker in the project's turn, a media job, the loop itself, or nobody. A test goes through the whole list. The tools for brand kits and social copy are left out.
- **What is left out stays in the files.** Custom shaders that no installed pack has (#209), brand kits (#214) and PDF deliverables (#212) of a project come back byte for byte after edits, undo, redo, snapshots and a restart (`tests/preserve_tests.blood`).
- **Security.** `Host`, `Origin` and the bearer token are checked on the raw request head, before routing and before the body is read, in the order and words of the Rust version. Tokens are compared as SHA-256 digests in constant time. Heads are limited to 64 KiB and 100 headers, bodies to 1 MiB.
- **Chats and their agents** (`apps/zondad/chats/`). One task looks after each chat with an agent: it starts the agent, passes on what the agent streams, saves it, and carries out what clients ask in the meantime. All tasks share one record of the chats behind one lock, and whoever writes a chat file holds that file, so a reader never sees a turn that is neither running nor ended.
- **An agent may use only its own project,** and only media inside it. The tools check that when they read the call. The daemon keeps what the project was like before a turn first changes it.
- **No agent outlives us.** An agent is started by way of our own program, which asks the kernel for `SIGKILL` when the daemon dies and then becomes the agent. Processes the agent starts are not covered.
- **No secret reaches a file or a client.** Everything an agent says is scrubbed with every secret this daemon has known since it started, before it is sent and before it is saved. Text that could be the beginning of a secret is held back until more arrives.
- **One loop, no thread per connection.** One thread owns every socket. Workers do what may wait for the disk. A connection carries one request, which is how our clients already use the daemon.
- **One feed per followed project.** Clients that follow the same project share one ring of 1,024 events or 16 MiB. A client that falls behind the ring gets `resync_required` and continues from the oldest event left, as in Rust. Its place in the ring is a number, so a slow client costs no more memory than a fast one.
- **One queue per project** (`apps/zondad/edit/ledger.blood`). Its open session goes to one worker at a time, so everything that a project's memory and files must agree on happens in turn, while other projects go on beside it. Before each use the session is compared with the files. If another program changed them, they are read again and followers get `resync_required`.
- **Media jobs change projects through our own front door** (`apps/zondad/jobs/door.blood`). A worker sends its change over HTTP like any client, so it takes its turn and is announced like every other. It has a token of its own that is in no file. For an agent's job it also names the agent, so that the change counts as part of the agent's turn.

## Rejected

- **The vendored `http` reactor.** It keeps its poller to itself, so the feeds couldn't share its loop. We use its sans-IO parser and WebSocket codec.
- **A thread per connection.** Blood allows 255 threads; the lab's 290th listener hung.
- **Keeping the bridge as a fallback.** Two processes that write the same files need turns, notices and checks for each other, about 2,500 lines that no user needs any more.

## Consequences

- Agents of a daemon bound to `[::1]` still can't reach their tools: they are told `127.0.0.1` whatever the address, as in Rust.
- **Provenance.** A project's record of generated media can only be replaced as a whole, and someone may edit or undo it at any moment. The answer to `/v1/projects/tx` shows the record that was replaced, so a job puts back whatever it had not seen, in changes of their own ("Keep the record of generated media", each one step of undo).
- **Waiting.** An agent that waits for a picture holds no turn, so the project can be edited meanwhile. For a cutout it waits as long as the tool takes, as in Rust. `apps/zondad/tests/live_jobs.py ZONDAD` checks jobs in a real daemon.
- **Deleting a project** (`apps/zondad/mcp/projects.blood`). A project stays when a chat with an agent, an export, a media job, an agent's token or a connected client uses it. All of that is looked up when the call's turn has come. From then until the folder is in the trash, no chat starts in the project and no edit runs. Afterwards the open project, its plugins and its finished exports and jobs are forgotten, because a new project may get the same folder.
- **Frames for agents** (`apps/zondad/mcp/frame.blood`): the project's queue waits for the picture. `pkg/picture` writes the same PNG bytes as Rust for the same pixels. Small text differs at its edges, as ADR-0008 allows.
- **A transcription takes two turns in its project's queue** (`apps/zondad/transcripts/`): one to look at the request, and one to add the captions to the project as it is by then. The program listens between the two, outside the queue and outside the edit workers, so other edits go on, as in Rust. At most four programs listen at once, in all projects together; further transcriptions wait for one of them. When the daemon stops, it ends the programs and refuses their requests.
- **Exports** (`apps/zondad/exports/`): one worker renders one export at a time, and the loop keeps the records and sends the events. An export reads the project once when it starts, so it takes no turn. The routes and the agents' tools know the same exports.
- **Plugins** (`apps/zondad/plugins/`, `skills/`, `styles/`): up to 64 views stay in memory, one per settings folder and project.
- **Files that change while a project is open** (`apps/zondad/live/`): two tasks beside the loop listen to the folders of the open projects' media, plugins and skills, and to the plugins and skills in the settings folder. What they hear only makes them look; what counts is the file once it has rested for 300 ms.
  - A changed media file updates its record (hash, size, dimensions) as a new revision that is no step to undo. One that goes away or comes back sends `media_files_changed`, and changed plugins send `plugins_changed`.
  - A clip that needs more than a new, shorter file has keeps the old length on record. Changes from before the project was opened are not taken in.
  - When the system refuses more watches, `file_watch_limited` says so. Media files are then looked at every second instead, and plugins are reloaded by hand. `apps/zondad/tests/live_files.py ZONDAD` checks all this in a real daemon.
- **Jobs that ask a provider over HTTPS** go through `zonda.https_client` for every request: the name is looked up once, each address is checked, and the checked address is the one dialled. Timeout, cancel and shutdown also end a lookup that hangs.
  - Like the Rust daemon, `SSL_CERT_FILE` and `SSL_CERT_DIR` replace the system's certificates. If they are set and nothing loads, every request is refused.
  - `apps/zondad/tests/live_https_jobs.py ZONDAD` checks certificates, addresses and secrets, on a network and DNS server of its own.
- A daemon that restarts no longer knows the secrets that were deleted before. Chats are saved without them, so only chats that the Rust version saved can still show one.
- When the daemon is killed, up to half a second of what an agent said last is not in the file yet, and more in a very large chat. Rust has the same limit. The next read ends the turn and keeps what is there.
- Agents hear of a changed skill with the next prompt. Rust waits for `/v1/plugins/reload`, whose `config_dir` chats don't follow either: they read the daemon's own configuration folder.
- `/v1/external-mcp` answers 501 even for a folder that Rust would refuse with a 4xx. The replay harness adapts two frozen tests for that.
- Deviations from Rust: unknown paths and most wrong methods get a JSON body, where Rust's is empty; a body over the limit is refused before its path is looked at; a WebSocket client may send at most 64 KiB per message; paths and settings must be UTF-8.
