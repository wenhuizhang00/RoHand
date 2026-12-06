# Configuration

RoHand keeps everything under `~/.rohand/` (or `$ROHAND_HOME`).

| Path | Contents |
|---|---|
| `config.json` | your settings: the defaults of new sessions, trusted folders, hooks, MCP servers, a gateway |
| `auth.json` | credentials (mode 0600): API keys saved with `rohand login` |
| `AGENTS.md` | your own instructions, given to the model at the start of every session |
| `skills/`, `commands/` | your skills and your own commands (see [Skills](usage.md#skills)) |
| `sessions/` | one directory per session |
| `trace/` | each session's call trace |
| `snapshots/` | one repository per folder worked in, for `/undo` |
| `studio/` | the Studio bridge's token and log |
| `history` | what you typed, for the up arrow |

## `config.json`

One JSON object. Every key is optional. `rohand login`, `rohand trust` and `rohand mcp add` write some of them. A
file that is not valid JSON is not written over.

### Model and provider

| Key | Values | Default | Meaning |
|---|---|---|---|
| `provider` | `openai-responses`, `anthropic`, `openai-chat` | the first API whose key is there | the API of new sessions; `--provider` overrides it for one |
| `model` | a model name | `gpt-6.1-sol`, or `claude-opus-5-5` with `anthropic` | `--model` overrides it |
| `reasoning_effort` | `none`, `low`, `medium`, `high`, `xhigh`, `max` | `high` | `--effort` overrides it; `/effort` changes a session's |
| `service_tier` | a tier name or `null` | none | `openai-responses` only: explicit processing tier; unset omits it |
| `api_base` | a URL | the provider's own | where requests go; the OpenAI ones include `/v1` |
| `api_key_env` | a variable name | `OPENAI_API_KEY` or `ANTHROPIC_API_KEY` | which key signs requests (see Credentials) |
| `auth` | `auto`, `api_key`, `none` | `auto` | `none` sends no key (a local server or a gateway without keys) |
| `request_extra` | an object | none | extra fields merged into every request |
| `bash_timeout_s` | seconds | `120` | how long a command runs when the model does not say |
| `request_max_retries` | 0–100 | `4` | retries for HTTP 5xx and failed request connections |
| `stream_max_retries` | 0–100 | `5` | retries for interrupted responses |
| `unbounded_connection_retries` | boolean | `true` | keep waiting for a lost network until stopped |
| `stream_idle_timeout_ms` | milliseconds | `300000` | timeout waiting for response data |
| `retry_budget_s` | seconds or `null` | `null` | optional cap on accumulated retry waits, excluding request time |
| `gateway` | an object | none | one service for several model families: see [gateway.md](gateway.md) |
| `mcp_servers` | `{"<name>": {...}}` | none | MCP servers, written by `rohand mcp add`: see [MCP servers](usage.md#mcp-servers) |

`model`, `api_base` and `api_key_env` belong to the `provider` in the same file; a session started with another
`--provider` does not take them. With a `gateway`, the model's name picks the API instead.

These keys are also copied into new sessions when set: `context_window`, `max_output_tokens`,
`shell_environment_policy`, `tool_output_max_chars`, `progress_updates`, `compaction`, `image_max_bytes`,
`studio_port`.

### Retries and recovery

Requests use exponential backoff starting at 200 ms with ±10% jitter. Server `Retry-After` seconds or HTTP dates are
respected. HTTP 408, 409, 429 and 5xx answers use the request retry count; interrupted streams and stream failures
the stream retry count; quota, authentication and invalid-request errors stop at once.

When a remote connection cannot be established, the default is to keep the turn alive: after the request retries,
wait 5, 10, 20, 40, then 60 seconds between new attempts. Ctrl-C interrupts the wait immediately. Set
`unbounded_connection_retries` to `false` for bounded unattended runs. A refused local endpoint stops after three
attempts so the missing server can be fixed. A configured `retry_budget_s` is an additional cap on waits; it is not a
wall-clock deadline. Retries are shown in the terminal, and as `retry` events with `--json`.

### Reasoning effort

For providers with an effort field, RoHand sends the selected `reasoning_effort` unchanged. It does not upgrade or
downgrade levels to fit a model; an unsupported level can return a provider error, so choose a supported one.
Provider-specific field names still differ (Claude: adaptive thinking with an effort; Chat Completions:
`reasoning_effort`, or the service's own field). `null` omits it, for models without reasoning.

A [known model](usage.md#known-models) whose name ends in a level (`gpt-5.6-sol-low`, `claude-opus-5-5-max`) is
always asked for that level, whatever `reasoning_effort` says; `gpt-5.5-extra-high` is asked for `xhigh`.

### Progress updates

Interactive sessions give brief progress updates by default: one short sentence before the first command, then
updates at findings, changes of direction or blockers, without narrating internal deliberation. Headless runs leave it
off unless their config sets it. `"progress_updates": false` in `~/.rohand/config.json` turns it off for new
sessions, or in a session's `config.json` before resuming it.

When enabled, the runtime also adds a reminder to an existing request after five consecutive responses without
assistant text, or after at least one such response and 60 seconds without an update. A reminder re-arms both
thresholds; at most three are sent until the next update. Reminders do not start extra model calls, interrupt running
commands or make the model go on after a final reply.

The bash tool's schema always has a required `description` string, whether or not progress updates are on: a brief
title for the person, shown in place of the command.

### Optional context compaction

Context remains model-managed by default: RoHand does not summarize or remove history automatically. To opt into
rolling automatic summaries, add this object to `~/.rohand/config.json` for new sessions (or to a session's own
`config.json`):

```json
{
  "compaction": {
    "enabled": true,
    "threshold_tokens": 100000,
    "reserve_tokens": 16384,
    "keep_recent_tokens": 20000
  }
}
```

| Key inside `compaction` | Default | Meaning |
|---|---|---|
| `enabled` | `false` | opt into automatic summaries; `false` keeps model-managed context |
| `threshold_tokens` | `null` | fixed absolute token threshold; `null` uses the model window minus reserve |
| `reserve_tokens` | `16384` | headroom below the model's context window, not the summary's output length |
| `keep_recent_tokens` | `20000` | recent tokens kept verbatim, rounded to safe message boundaries |
| `model_overrides` | `{}` | token-budget overrides keyed by exact `provider/model` |

When a context window is known, the effective threshold is the smaller of `threshold_tokens` and
`context_window - reserve_tokens`. The check runs before ordinary model requests and triggers when the context
**exceeds** the threshold. The last request's real token usage plus estimates for later messages is preferred; after
edits or a model switch, RoHand falls back to a character-based estimate.

The current model generates a structured summary of older messages in a separate request without tools, updating any
previous summary. Recent messages keep their native API representation, including reasoning signatures, and tool
calls stay with their results; if a long task must be split, its early messages get a separate summary. Summaries are
**lossy** and use additional model calls, counted in the normal totals. Unsuccessful, refused, incomplete or
non-shrinking summaries do not replace the original context. A context-overflow error can trigger one compaction and
retry. Before replacement, the original transcript is archived under `<session>/log/outputs/compaction-*.json`; the
model can still edit the new `transcript.json`. Setting `enabled` back to `false` stops future summaries.

```json
{"compaction": {"enabled": true, "threshold_tokens": 100000,
                "model_overrides": {"anthropic/claude-opus-5-5": {"threshold_tokens": 150000, "keep_recent_tokens": 30000}}}}
```

This is adapted from pi-mono (see [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)).

### Credentials

A key is looked up by the name in `api_key_env`: first in the environment, then among the keys saved with
`rohand login <service>` or `rohand login --key-env NAME`. A saved key sits in `auth.json`, which only your account
can read; a key in the environment is passed on to every command the model runs (unless `shell_environment_policy`
leaves it out). `rohand status` shows which credentials are there without showing them.

### Commands, trust and hooks

RoHand has no sandbox: commands run with your account's permissions. See the [security model](security.md).

| Key | Values | Default | Meaning |
|---|---|---|---|
| `shell_environment_policy` | object | inherit all | subprocess env policy: `inherit` (`all`/`core`/`none`), `ignore_default_excludes` (`false` scrubs `*KEY*`/`*SECRET*`/`*TOKEN*`), `exclude`, `include_only`, `set` |
| `hooks` | `{"<event>": [...]}` | none | your lifecycle hooks (`on_session_start`, `pre_bash`, `post_bash`, `post_turn`); a non-zero `pre_bash` refuses the command |
| `projects` | `{"<path>": "trusted" \| "untrusted"}` | none | your answers to "Do you trust the files in this folder?": whether its `AGENTS.md`, project skills and project commands are used |

RoHand waits for a hook's own command; processes the hook starts in the background keep running after it exits.
`ROHAND_SESSION` (the session directory) is set for every command, and the directory of the `rohand` binary is first
on PATH so the commands named in the prompt are the ones that run.

See [Trust and permissions](usage.md#trust-and-permissions).

### Roblox Studio

| Key | Values | Default | Meaning |
|---|---|---|---|
| `studio_port` | a port | `44877` | the Studio bridge's port on 127.0.0.1; the plugin is built for it, so reinstall the plugin after changing it |

See [roblox.md](roblox.md).

## A session's own `config.json`

Each session directory has a `config.json` with the settings it runs with, copied from the above when it is created;
each key is explained in the file itself, under `_doc`. Among them, beyond the keys above:

| Key | Default | Meaning |
|---|---|---|
| `workdir` | where the session started | cwd of commands |
| `max_turns` | `1000` headless, `null` interactive | loop iterations per run or user message, not across the session |
| `max_cost_usd` | `null` | the loop stops when the accumulated cost passes this |
| `pricing_per_token` | `null` | `{"input", "cached_input", "output", "cache_write"}` USD per token, instead of the built-in price |
| `context_window` | from the built-in table | shown to the model in the status line |
| `tool_output_max_chars` | `40000` | a longer result is cut in the middle in the transcript; the full output stays in `log/outputs/` |
| `status_line` | `true` | the meter line after every turn |
| `parallel_tool_calls` | `true` | whether the model may emit several commands in one turn (they run in order) |
| `keep_reasoning_items` | `true` | keep encrypted reasoning and thinking blocks in the transcript |
| `reasoning_summary` | `auto` interactive, `null` headless | ask for reasoning summaries to show you |
| `send_reasoning` | `auto` | `openai-chat`: send earlier reasoning back where the model expects it |
| `accounts` | `null` | gateway prefix → account (see [gateway.md](gateway.md#pinning-an-account)) |
| `image_max_bytes` | `4000000` | the largest image file attached from your message |

Edit it between runs to change one session only. Session turn numbers and usage totals stay cumulative;
`max_turns` gives each run or message a fresh budget, while `max_cost_usd` limits the whole session. A session's
`config.json` that cannot be read is not used: the previous settings stay in effect and the model is told.

## Environment variables

| Variable | Meaning |
|---|---|
| `ROHAND_HOME` | where all of the above lives, instead of `~/.rohand` |
| `OPENAI_API_KEY`, `ANTHROPIC_API_KEY` | API keys; any other name can be set with `api_key_env` |
| `ROHAND_STUDIO_PORT` | the Studio bridge's port, over `studio_port` |
| `VISUAL`, `EDITOR` | the editor `/context` opens |
| `ROHAND_INSTALL_SPEC` | for `install.sh` and `rohand update`: what to build instead of the GitHub source, such as a local checkout |
| `NO_COLOR` | plain output without colours |

An entry of `mcp_servers` is `{"command": "...", "args": [...], "env": {...}}` for a server started as a process, or
`{"url": "...", "headers": {...}}` for one over HTTP. `${NAME}` in `env` and `headers` values is read from the
environment at each call.

## There is no project configuration

A repository cannot change RoHand's settings: a file in it could point requests (and your key) at another server, add
a hook, or add an MCP server. What a repository can give the model is instructions (`AGENTS.md`), skills and
commands, and only in a folder you trust.
