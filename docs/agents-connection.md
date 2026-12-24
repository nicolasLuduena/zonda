# Signing in to the agents

How Zonda finds out whether an agent is signed in, and how it signs in. Facts are from the published packages named below and from read-only checks in December 2026. Look again when Zonda moves to newer ones.

Zonda never reads, keeps, logs or returns a credential, and sends no prompt to find anything out. The agent, or its own login command, asks for the credential and keeps it.

## What ACP offers

- `initialize` answers `authMethods`. A method without a `type` is done by the agent after `authenticate {methodId}`. One of type `terminal` means: run the agent's own program again with these extra arguments, in a terminal. Agents offer those only to a client that sends `clientCapabilities.auth.terminal`, which Zonda does.
- An agent with `agentCapabilities.auth.status` answers `auth/status`. Zonda uses the state and drops the account details unread.
- Error `-32000` means that somebody has to sign in first.

## The four agents

| | Claude Code | Codex | Gemini CLI | OpenCode |
|---|---|---|---|---|
| Package looked at | `@agentclientprotocol/claude-agent-acp` 0.119.2 | `codex-acp` 2.17.0 | 0.74.1 | 2.6.7 |
| `auth/status` | yes | yes | no | no |
| `session/new` signed out | works; the first prompt fails | `-32000` | `-32000` | works, with free models |
| Can Zonda tell? | yes | yes | yes | **no, always `ready`** |
| Methods shown (`kind`) | `claude-ai-login`, `console-login` (`browser`) | `chat-gpt` (`browser`), `api-key` (`api_key`) | `oauth-personal` (`browser`), `gemini-api-key` (`api_key`) | `opencode-login` (`terminal`) |
| Who opens the browser | its login command, run by Zonda | the agent, on `authenticate` | the agent, on `authenticate` | nobody |

Where it can't be done as one would like:

- **Claude Code** has no `authenticate`. ACP means its login command for a terminal. Zonda runs it without one: it opens the browser and waits for it to report back. The code it would also take from the terminal can't be passed on. We saw it open the browser and wait; finishing that way was not tried, because it needs a real account. The same command is in the method's `terminal`, as the fallback. Over SSH, or where it may not open a browser, it offers only a `terminal` method.
- **Codex** reads an API key from its environment or its own settings. Zonda has no way to hand it one, so `api-key` is only named.
- **Gemini CLI** without a browser prints an address and asks for a code, on the output meant for messages. Zonda ends it and answers one `terminal` method: plain `gemini`. An agent that was once signed in with Google opens the browser as soon as it starts, so checks and chats start it with `NO_BROWSER=true`.
- **OpenCode** answers `authenticate` with success and does nothing. Its login needs a terminal: `opencode acp --login`. Because it works without an account, it never counts as signed out, and `auth_methods` comes with `ready`.
- Left out: Gemini's `vertex-ai` and every `gateway` method. They need an address or a cloud account set up elsewhere.

No agent takes an API key or a pasted code through ACP in a way that Zonda could use without holding the credential. A field for one in Zonda would have nowhere to send it.

## Routes

All `POST`, all answer `ChatAgentStatusResponse`. `project_dir` may be left out or `null`. The agent then runs in an empty folder of ours, `agents/.no-project` in the config folder.

| Route | Body |
|---|---|
| `/v1/chats/agent-status` | `profile`, `project_dir?`, `program?`, `args?` |
| `/v1/chats/agent-install` | `profile`, `project_dir?` |
| `/v1/chats/agent-sign-in` | `profile`, `method_id?`, `project_dir?` |

`state` is `ready`, `signed_out`, `not_installed`, `failed`, `npm_missing` or `install_failed`. `auth_methods` is always there with `signed_out`, and otherwise whenever the agent offered some:

```json
{"profile":"codex","state":"signed_out","program":"/…/codex-acp","auth_methods":[
  {"id":"chat-gpt","name":"ChatGPT","description":"…","kind":"browser"},
  {"id":"api-key","name":"API Key","description":"…","kind":"api_key"}]}
```

| `kind` | What to do |
|---|---|
| `browser` | Call the sign-in route. The browser opens by itself. |
| `terminal` | Have the person run `terminal` (`program`, `args`, `env`), then ask for the status. |
| `api_key` | Have the person set the key up in the agent itself, then ask for the status. |

Signing in:

- The answer comes when it is over, with the state found by a fresh check. Without `method_id`, the agent's first `browser` method is used. If the chosen or only method is not `browser`, nothing is started and the answer is `signed_out`.
- It ends after five minutes. If it did not work, the answer is `signed_out` and `detail` says why.
- Asking again for the same agent replaces the running sign-in, whose request gets 409. Hanging up ends the sign-in and its processes. Other agents, checks and installs go on.
- An unknown `method_id` gets 400.
- It always signs in anew, even when somebody is signed in already.

In a chat, a prompt that the agent refuses because nobody is signed in fails its turn with the error `The agent is signed out`. The turn keeps the text and its attachments. After signing in, the next prompt starts the agent anew.
