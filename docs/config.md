# Configuration

RoHand keeps everything under `~/.rohand/` (or `$ROHAND_HOME`). There are two kinds of settings:

- **Your settings**, `~/.rohand/config.json`: the defaults of new sessions, trusted folders, hooks and MCP servers.
  `rohand login`, `rohand trust` and `rohand mcp add` write to it.
- **A session's settings**, `~/.rohand/sessions/<id>/config.json`: written when the session starts, from the defaults
  and your settings and the command line, and read once when the session (re)starts. Each key is documented in the
  file itself (`_doc`), for you and for the model, which may read it. `/model` and `/effort` update it.

## Your settings

```json
{
  "provider": "openai-chat",
  "api_base": "https://openrouter.ai/api/v1",
  "api_key_env": "OPENROUTER_API_KEY",
  "model": "anthropic/claude-opus-5.5",
  "reasoning_effort": "high",
  "studio_port": 44877,
  "projects": {"/Users/me/obby": "trusted"},
  "hooks": {"pre_bash": ["~/.rohand/hooks/policy.sh"]},
  "mcp_servers": {"files": {"command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]}}
}
```

`model`, `api_base` and `api_key_env` belong to the `provider` beside them; a session started with another
`--provider` does not take them. These keys are copied into new sessions when set: `reasoning_effort`, `auth`,
`bash_timeout_s`, `request_extra`, `shell_environment_policy`, `context_window`, `max_output_tokens`, `service_tier`,
`studio_port`, `request_max_retries`, `stream_max_retries`, `stream_idle_timeout_ms`, `tool_output_max_chars`,
`progress_updates`, `compaction`, `image_max_bytes`.

Without a `provider`, new sessions use the first API whose key is there (OpenAI, then Anthropic). The first key you
save with `rohand login` sets it; `rohand login SERVICE --default` changes it later.

## A session's settings

| Key | Default | Meaning |
|---|---|---|
| `model` | `gpt-6.1-sol`, or `claude-opus-5-5` with `anthropic` | the model name sent to the API |
| `provider` | `openai-responses` | `openai-responses`, `anthropic` or `openai-chat`: the API, and the format of transcript.json |
| `api_base` | the provider's own | where requests go (the OpenAI ones include `/v1`); Chat Completions needs one |
| `api_key_env` | `OPENAI_API_KEY` or `ANTHROPIC_API_KEY` | the variable holding the key (else the key saved under that name) |
| `auth` | `auto` | `none` sends no key (a local server or a gateway that needs none) |
| `reasoning_effort` | `high` | `none`, `low`, `medium`, `high`, `xhigh`, `max` as the model supports; `null` omits it |
| `reasoning_summary` | `auto` interactive, `null` headless | ask for reasoning summaries to show you |
| `service_tier` | `null` | `openai-responses`: a processing tier, sent unchanged |
| `max_output_tokens` | `null` | a cap on output tokens per call; `null` = the model's maximum |
| `parallel_tool_calls` | `true` | whether the model may emit several commands in one turn (they run in order) |
| `keep_reasoning_items` | `true` | keep encrypted reasoning and thinking blocks in the transcript |
| `workdir` | the directory the session started in | cwd of commands |
| `bash_timeout_s` | `120` | how long a command runs when the model does not say |
| `tool_output_max_chars` | `40000` | a longer result is cut in the middle in the transcript; the whole output stays in `log/outputs/` |
| `status_line` | `true` | the meter line after every turn |
| `max_turns` | `null` interactive, `1000` headless | loop iterations per message or run |
| `max_cost_usd` | `null` | stop when the accumulated cost passes this |
| `pricing_per_token` | `null` | `{"input", "cached_input", "output", "cache_write"}` in USD per token, instead of the built-in table |
| `context_window` | from the built-in table | shown in the meter; also bounds optional compaction |
| `shell_environment_policy` | `null` | which environment variables commands get (below) |
| `send_reasoning` | `auto` | `openai-chat`: send earlier reasoning back where the model expects it |
| `request_extra` | `null` | extra request fields merged into every request |
| `request_max_retries`, `stream_max_retries` | `4`, `5` | retries for failed requests and interrupted responses |
| `stream_idle_timeout_ms` | `300000` | how long to wait for response data before retrying |
| `studio_port` | `44877` | the Studio bridge's port on 127.0.0.1 (`ROHAND_STUDIO_PORT` overrides it) |
| `progress_updates` | `true` interactive, `false` headless | progress instructions in the prompt, and bounded reminders |
| `image_max_bytes` | `4000000` | the largest image file attached from your message |
| `compaction` | `null` (off) | optional automatic summaries (below) |

A session's `config.json` that is not valid is not used; the previous settings stay in effect and the model is told.

## Prices

The cost in the meter comes from a built-in table of list prices ([`src/pricing.rs`](../src/pricing.rs)), keyed by
model name with any gateway prefix removed (`gw-gpt-6-astra` is priced as `gpt-6-astra`). A model the table does not
know shows no cost rather than a wrong one, unless the service reports a cost itself. Set `pricing_per_token` when the
table is out of date.

## Commands' environment

Commands inherit your environment, API keys included, unless `shell_environment_policy` says otherwise:

```json
{"shell_environment_policy": {"inherit": "all", "ignore_default_excludes": false, "exclude": ["AWS_*"],
                              "include_only": [], "set": {"CI": "1"}}}
```

`inherit` is `all`, `core` (PATH, HOME, USER, SHELL, TERM, locale, TMPDIR) or `none`; `ignore_default_excludes: false`
drops every `*KEY*`, `*SECRET*` and `*TOKEN*` variable. This keeps keys out of command output; it is not a security
boundary. `ROHAND_SESSION` (the session directory) is always set, and the directory of the `rohand` binary is put
first on PATH so the commands in the prompt are the ones that run.

## Optional context compaction

By default the model decides what to keep by editing its own transcript. To have older context summarized
automatically instead:

```json
{"compaction": {"enabled": true, "threshold_tokens": 400000, "reserve_tokens": 16384, "keep_recent_tokens": 20000,
                "model_overrides": {"anthropic/claude-opus-5-5": {"threshold_tokens": 600000}}}}
```

When the context passes `threshold_tokens` (or the context window less `reserve_tokens`, whichever comes first), the
older part is summarized by the same model in a separate request without tools, and replaced by the summary; the most
recent items (at least `keep_recent_tokens`) stay as they were, and a tool call is never separated from its result.
The original is archived in `log/outputs/compaction-*.json`. When a request is rejected because the context is too
long, RoHand summarizes once and retries. A summary that fails or would not make the context smaller leaves it as it
was. This is adapted from pi-mono through Freehand (see [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md)).
