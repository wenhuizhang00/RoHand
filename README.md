# RoHand

**Freehand for Roblox, in Rust: an agent harness that leaves the decisions to the model.**

RoHand ports the design of [microsoft/FreeHand](https://github.com/microsoft/FreeHand) to a single Rust binary and
points it at Roblox development. The model gets a runtime description of about 250 words, one `bash` tool, control
over its own context, and a meter after every turn. Roblox Studio, place files and Luau are reached from that one
tool, as commands of the same binary, never as extra tools:

```bash
rohand studio run 'return #workspace:GetDescendants()'   # Luau inside a live Roblox Studio
rohand rbx tree game.rbxl --depth 3                       # place and model files, without Studio
rohand luau check src                                     # Luau syntax errors
```

> **Alpha. RoHand has no sandbox:** the model's commands run with your permissions and nothing asks first. Use a
> container or VM for code you do not trust ([how](docs/container.md)), and read the [security model](docs/security.md).
> Use it with a frontier model: RoHand leaves the decisions to the model, so it pays off when the model can make them.

[Usage](docs/usage.md) · [Roblox](docs/roblox.md) · [Configuration](docs/config.md) · [Security](docs/security.md) ·
[Containers](docs/container.md) · [Changelog](CHANGELOG.md)

## Install

RoHand needs a Rust toolchain (1.89 or later) and runs on macOS and Linux. Roblox Studio runs on macOS and Windows;
the Studio bridge works wherever Studio and RoHand share `localhost`.

```bash
cargo install --git https://github.com/wenhuizhang00/RoHand
# or from a checkout:
git clone https://github.com/wenhuizhang00/RoHand && cd RoHand && cargo install --path .
```

## Quick start

```bash
rohand login                 # save an API key: openai, anthropic, or a preset (openrouter, gemini, deepseek, ...)
rohand studio install        # optional: the companion plugin for Roblox Studio; restart Studio afterwards
cd your/rojo/project
rohand                       # interactive session in this directory
rohand -c                    # continue the last session here
rohand -p "fix the failing spawner test"   # headless: activity on stderr, the final summary on stdout
```

In Studio, allow the RoHand plugin to send HTTP requests to `localhost` when it asks. A **RoHand** button under the
Plugins tab turns the connection off and on.

## The idea

Freehand's argument, which RoHand keeps: harnesses build in a great deal (long prompts that prescribe how to work,
dozens of preset tools, fixed timeouts, automatic compaction), and for frontier models those presets become a cage.
The rule is: **give the model a shell, its own memory, and a meter, and let it decide everything else.**

| Decision | Typical harness | RoHand |
|---|---|---|
| How to approach the task | rules, workflows and reminders in a long system prompt | a purely descriptive runtime prompt, no rules |
| What tools to use | dozens of pre-designed tools | one `bash` tool; Roblox, MCP servers and everything else are commands |
| How long a command runs | fixed timeouts and poll intervals | the model sets each command's timeout and can run jobs detached |
| What stays in context | automatic compaction at a fixed threshold | the model edits its own transcript (compaction is optional, off) |

## What the model sees

- **The prompt** ([`src/prompt.md`](src/prompt.md)): what the runtime is, the one tool, where its editable context is,
  and what the status line says. Nothing about how to work.
- **One tool, `bash`**: `command`, `timeout_s` and a short `description` for the person. The process group is killed
  at the timeout; a job that should keep running is started detached.
- **Its own context**: the transcript is a file, `transcript.json`, which the model may edit with any command. If the
  file changed, the model's version is what is sent next; if the API rejects an edit, the last accepted transcript is
  restored and the model is told why.
- **A meter** after every turn:
  `[harness] turn 7 | context 48,210 / 1,000,000 tokens | total in 310,442 (cached 251,904) out 9,315 | $0.42 | 6.3 min elapsed`
- **The first message** carries the environment (cwd, OS, date, git root), your `~/.rohand/AGENTS.md`, the project's
  `AGENTS.md` in a folder you trust, your skills, your MCP servers, and what RoHand found of Roblox here: the Rojo
  project tree (`ReplicatedStorage.Shared <- src/shared`), project files, Roblox tools on PATH, and whether Studio is
  connected. Nothing is added for what is not there.

## Roblox, from one bash tool

**Live Studio.** `rohand studio run` sends Luau to Roblox Studio and prints what the code printed, then `=> ` and what
it returned. The code runs with plugin permissions, so it can read and change the whole place. In edit mode each run
is one undo step in Studio (Ctrl+Z takes it back). During a playtest, `--context server` or `--context client` runs it
in the running game instead. Exit status 0 means it ran, 1 that the Luau raised an error, 2 that it did not run.

```
model ──bash──▶ rohand studio run ──HTTP──▶ bridge (127.0.0.1) ◀──long poll── RoHand plugin in Studio
```

Studio only runs Luau, so the companion plugin ([`src/roblox/plugin.luau`](src/roblox/plugin.luau)) is the one part
that is not Rust. The binary embeds it and builds the `.rbxm` itself (`rohand studio install`). The bridge starts on
demand in the background and exits after half an hour of disuse. See [docs/roblox.md](docs/roblox.md).

**Place and model files.** `rohand rbx` reads and edits `.rbxl`, `.rbxlx`, `.rbxm` and `.rbxmx` through the
[rbx-dom](https://github.com/rojo-rbx/rbx-dom) crates: `tree`, `props` (enum values by name), `scripts`, `cat`,
`set-source`, `extract` (every script to `.server.luau` / `.client.luau` / `.luau` files laid out like the tree) and
`find`.

**Luau.** `rohand luau check` reports syntax errors as `path:line:column: message`, using
[full-moon](https://github.com/Kampfkarren/full-moon)'s Luau parser.

**Anything else** the model installs or already has: Rojo, Lune, Selene, StyLua, Wally. And MCP servers (Roblox's own
Studio MCP server among them) are reached the same way: `rohand mcp tools <server>`, `rohand mcp call <server> <tool>`.

## The human side

The model-facing side stays small on purpose; the side for you is complete:

- **Interactive sessions** with streaming replies, one line per command (with the end of a failed command's output),
  Ctrl-C to stop a turn, `!command` to share a command's output, and image files named in a message sent with it.
- **Undo**: before each of your messages the files are snapshotted into a private repository; `/undo` restores them
  one turn at a time and `/diff` shows what changed. Your project's own repository is never written to.
- **Sessions**: continue (`-c`, `--resume ID`), fork (`--fork`, `/fork`), rename, export as Markdown or a web page,
  delete. `rohand trace` rebuilds any model call exactly as it was sent.
- **Headless runs**: `rohand -p TASK` (or `-p -` for stdin), with `--json` for one event per line.
- **Your own commands** (`~/.rohand/commands/NAME.md` → `/NAME`), `/init` and `/review`, and skills.
- **Hooks**: `pre_bash` can refuse a command, `post_bash`, `post_turn` and `on_session_start` observe.
- **Token use**: `rohand stats` (next to Codex and Claude Code from their local logs), `/usage`.

Every command, key and slash command is in [docs/usage.md](docs/usage.md).

## Models and providers

| Provider | How to sign in |
|---|---|
| OpenAI Responses (default) | `rohand login openai`, or `OPENAI_API_KEY` |
| Anthropic Messages | `rohand login anthropic`, or `ANTHROPIC_API_KEY`; then `--provider anthropic` |
| OpenRouter, Gemini, DeepSeek, Kimi, Qwen, Z.ai, MiniMax, xAI, Groq, Mistral | `rohand login <service>` |
| Any OpenAI-compatible Chat Completions API (a gateway, vLLM, Ollama) | `rohand login chat --api-base URL`, or `--provider openai-chat --api-base URL --api-key-env VAR` |

`/model NAME [PROVIDER]` switches the model in a running session; the transcript is converted when another API serves
it. `rohand check` runs a tiny live agent run against a provider to confirm it works end to end.

## Security

RoHand is a local tool that acts with your permissions. It has no sandbox and no approval prompt: you draw the
boundary around it, and inside it every decision is the model's.

- Commands run as you, with your files, network and credentials. For untrusted code, use a container
  ([docs/container.md](docs/container.md)).
- Repository content is untrusted input: `AGENTS.md`, project skills and project commands load only in folders you
  have trusted.
- The Studio bridge listens on 127.0.0.1 only, checks the Host header, and running code needs a token from an
  owner-only file, so a web page cannot drive your Studio.
- No telemetry: RoHand talks only to the model service, the MCP servers you configure, and Studio on localhost.

The full model is in [docs/security.md](docs/security.md).

## Development

```bash
cargo build
cargo test                                   # offline: scripted fake model APIs, never a real one
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The layout and the rules for a change are in [AGENTS.md](AGENTS.md) and [CONTRIBUTING.md](CONTRIBUTING.md).

## Credits and license

RoHand is an independent port of [Freehand](https://github.com/microsoft/FreeHand) (MIT License, Copyright (c)
Microsoft Corporation): its design, runtime prompt, tool description and runtime behavior. The optional compaction
is adapted, through Freehand, from [pi-mono](https://github.com/badlogic/pi-mono) (MIT License). See
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). RoHand is not affiliated with or endorsed by Microsoft. Roblox and
Roblox Studio are trademarks of Roblox Corporation.

MIT. See [LICENSE](LICENSE).
