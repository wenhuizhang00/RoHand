# Changelog

All notable changes to RoHand are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.0] - 2026-12-05

### Added
- Gateways: with `gateway` in `~/.rohand/config.json`, one service and one key reach GPT, Claude and Gemini models.
  The model's name picks the API (Anthropic Messages for `claude-*`, Chat Completions for `gemini-*`, Responses
  otherwise) for new sessions and for `/model`; `accounts` pins a gateway prefix to one account
  (`gw/model@account`), as Freehand does. See [Through a gateway](docs/gateway.md).
- `install.sh` installs Rust when it is missing and builds RoHand from source (`ROHAND_INSTALL_SPEC` builds a checkout
  or another URL); `rohand update` upgrades an installation, and says how to update a source checkout instead.
- `rohand login --key-env NAME` without a service saves a key for the provider already set, such as a gateway or a
  local server.
- `rohand --resume` without an ID, and `/resume`, list this folder's sessions to pick one to go on with.
- `rohand mcp` alone lists the MCP servers.
- Settings `unbounded_connection_retries` and `retry_budget_s`.
- SECURITY.md, SUPPORT.md, a code of conduct, issue and pull request templates, Dependabot, and docs for gateways,
  CI, releasing and the 0.3.0 release notes.

### Changed
- The product is called RoHand throughout: in its banner, help, doctor, update and errors, and in the README and docs.
  Roblox names only the platform.
- Retries follow Freehand's schedule: 200 ms exponential backoff with ±10% jitter (capped at 60 seconds), and a lost
  network waited out at 5, 10, 20, 40, then 60 seconds until you stop it, unless `unbounded_connection_retries` is off.
  `retry_budget_s` caps the time spent waiting.
- The first interactive start in any folder asks, in Freehand's words, whether you trust its files, and says that
  commands run with your permissions either way.
- A headless run in an untrusted folder that has `AGENTS.md` or project skills says that they were left out and how
  to load them. Its summary goes to stdout only when it succeeded; an error goes to stderr.
- `rohand doctor` prints Freehand's checklist (git, shell, credentials, file modes, proxy, tools, disk) before the
  Roblox checks; `rohand sessions` shows each session's calls and input tokens.
- The README and the usage and configuration guides follow Freehand's structure.

### Fixed
- A `~/.rohand/config.json` that is not valid JSON stops RoHand with the line and column of the mistake; it is never
  replaced by defaults or written over by `rohand login`, `rohand mcp add` or `/model`.

## [0.2.0] - 2026-12-05

### Added
- Undo: per-turn snapshots of the working directory in a private repository per folder (borrowing a git project's
  objects, never writing to its repository); `/undo` restores one turn at a time after asking, `/diff [all|PATH]`
  shows what changed, and the model is told what was undone.
- Hooks in `~/.rohand/config.json`: `pre_bash` (can refuse a command), `post_bash`, `post_turn`,
  `on_session_start`.
- An MCP client: `rohand mcp list|add|remove|tools|call`, over stdio or streamable HTTP; sessions are told the servers'
  names and how bash reaches them.
- Optional compaction (off by default): rolling summaries at a threshold, and once after a context-overflow error.
- Progress updates: on by default in interactive sessions, with at most three reminders after a long silence.
- Message commands: `/init`, `/review`, skills by name, and `~/.rohand/commands/NAME.md`, in interactive and headless
  sessions.
- Image files named in a message are sent with it.
- Sessions: `--fork` and `/fork`, `/rename`, `rohand sessions export|rm`, `/export` (Markdown or a web page),
  `rohand trace` (any request rebuilt exactly as sent, `--verify`), `rohand stats`, `rohand gc`.
- Providers: `rohand models`, `rohand check` (a live agent run), and login presets for OpenRouter, Gemini, DeepSeek,
  Kimi, Qwen, Z.ai, MiniMax, xAI, Groq and Mistral.
- Slash commands `/thinking`, `/usage`, `/skills`, `/mcp` and `/copy`.
- README, docs, license notices and CI.

### Changed
- Interactive sessions have no turn limit and ask for reasoning summaries, as in Freehand.

## [0.1.0] - 2026-12-05

### Added
- The harness: a descriptive prompt, one `bash` tool with model-set timeouts and process-group kill, an editable
  `transcript.json` (adopted when it changes, reverted when the API rejects it), a meter after every turn, and a call
  trace kept out of the model's reach.
- OpenAI Responses, Anthropic Messages and Chat Completions, streaming, with retries and transcript conversion.
- Interactive and headless sessions, `--json` events, continue and resume, trust, skills and `AGENTS.md`.
- Roblox: `rohand studio` (a localhost bridge and a companion Studio plugin built into an `.rbxm`), `rohand rbx` and
  `rohand luau check`, and a `<roblox>` section in the first message.

### Security
- RoHand has no sandbox and no approval prompt: commands run with your permissions, and Luau sent to Studio runs with
  plugin permissions. See the [security model](docs/security.md), and [docs/container.md](docs/container.md) to run it
  in a container. The Studio bridge listens only on 127.0.0.1 and needs a token kept in a file only you can read.
