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

- **Claude Code** has no `authenticate`. ACP means its login command for a terminal. Zonda runs it without one: it opens the browser and waits for it to report back. The code it would also take from the terminal can't be passed on. We saw it open the browser and wait; finishing that way was not tried, because it needs a real account. The same command is in the method's `terminal`, as the fallback. The agent process that offered the method is ended first. Zonda runs only the two commands it knows, with exactly their arguments: `--cli auth login --claudeai` and `--cli auth login --console`. Anything else, or a method that asks for environment variables, is a `terminal` method that Zonda doesn't start.
- **Claude Code over SSH** needs a terminal, because it asks for a pasted code there. `terminalAuthMethods()` in the adapter's `dist/auth-methods.js` decides this with `isRemote`: one of `NO_BROWSER`, `SSH_CONNECTION`, `SSH_CLIENT`, `SSH_TTY` or `CLAUDE_CODE_REMOTE` is set. It then offers `claude-login` (`--cli`) in place of `claude-ai-login`, but **`console-login` keeps its id and arguments**. So Zonda looks at the same five variables and answers `terminal` for both.
- **Codex** takes an API key from `_meta["api-key"].apiKey` on `authenticate`, or from its environment. Zonda uses neither, because it would have to hold the key. So `api-key` is only named.
- **Gemini CLI** without a browser prints an address and asks for a code, on the output meant for messages. It does so while it starts or, on a fresh install, during `authenticate`. Zonda ends it and answers `oauth-personal` as a `terminal` method: plain `gemini`. An agent that was once signed in with Google opens the browser as soon as it starts, so checks and chats start it with `NO_BROWSER=true`. A sign-in starts it that way first too, to see what it offers, and only then starts it again with the browser. That takes one more start of the agent (about 3 seconds). An unknown method or `gemini-api-key` is answered after that first look and opens nothing. If the agent signs in while it starts, it gets no `authenticate`, which would open a second page. It also takes a key in `_meta["api-key"]`, which Zonda doesn't use for the same reason as with Codex.
- **OpenCode** answers `authenticate` with success and does nothing. Its login needs a terminal: `opencode acp --login`. Because it works without an account, it never counts as signed out, and `auth_methods` comes with `ready`.
- Left out: Gemini's `vertex-ai` and every `gateway` method. They need an address or a cloud account set up elsewhere.

Codex and Gemini CLI would take an API key through ACP, but only from a client that holds it. No agent takes a pasted code that way. So Zonda has no field for either.

## Routes

All `POST`, all answer `ChatAgentStatusResponse`. `project_dir` may be left out or `null`. The agent then runs in a folder of ours, `agents/.no-project-<agent>` in the config folder. It is emptied first, unless another check or sign-in of that agent is using it.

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
| `terminal` | Have the person run `terminal` (`program`, `args`), then ask for the status. |
| `api_key` | Have the person set the key up in the agent itself, then ask for the status. |

`terminal` also has an `env`, which is always `{}`. None of the four agents asks for a variable, and Zonda passes on none.

Signing in:

- The answer comes when it is over, with the state found by a fresh check. Without `method_id`, the agent's first `browser` method is used. If the chosen or only method is not `browser`, nothing is started and the answer is `signed_out`.
- It ends after five minutes, or when the agent leaves more than 256 KiB of Zonda's answers unread. If it did not work, the answer is `signed_out` and `detail` says why. `timed_out` is there, and `true`, when the five minutes were over.
- Asking again for the same agent replaces the running sign-in, whose request gets 409. Hanging up ends the sign-in and its processes. Other agents, checks and installs go on.
- An unknown `method_id` gets 400.
- It always signs in anew, even when somebody is signed in already.

In a chat, a prompt that the agent refuses because nobody is signed in fails its turn with the error `The agent is signed out`. The turn keeps the text and its attachments. After signing in, the next prompt starts the agent anew.
