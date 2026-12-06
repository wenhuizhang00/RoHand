<p align="center"><b>RoHand. Give the model a free hand in Roblox.</b></p>

<p align="center">
  <a href="https://github.com/wenhuizhang00/RoHand/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/wenhuizhang00/RoHand/actions/workflows/ci.yml/badge.svg"></a>
  <a href="Cargo.toml"><img alt="Rust 1.89+" src="https://img.shields.io/badge/rust-1.89+-D34516?logo=rust&logoColor=white"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-3A78FF"></a>
  <a href="https://github.com/microsoft/FreeHand"><img alt="Built on Freehand" src="https://img.shields.io/badge/built_on-Freehand-FF8A2A"></a>
</p>

# RoHand

**An agent harness for Roblox development that leaves the decisions to the model.**

RoHand gives a frontier model a runtime description of about 250 words, one `bash` tool, and control over its own
context. It is [Freehand](https://github.com/microsoft/FreeHand)'s design, rewritten in Rust as a single binary and
pointed at Roblox: Roblox Studio, place files and Luau are reached from that one tool, as commands of the same binary,
never as extra tools.

**Use it with a frontier model.** RoHand leaves the decisions to the model, so it pays off when the model can make
them well: with weaker models, traditional harnesses still do better ([Results](#results)).

[Quick start](#quick-start) · [Usage](docs/usage.md) · [Roblox](docs/roblox.md) · [Gateways](docs/gateway.md) ·
[Configuration](docs/config.md) · [Security](docs/security.md) · [Changelog](CHANGELOG.md)

> Alpha. **RoHand has no sandbox:** the model's commands run with your permissions and nothing asks first. Use a
> container or VM for code you do not trust ([how](docs/container.md)), and read the
> [security model](docs/security.md).

## News

- **[2026.12]** RoHand 0.3.0: gateways (one key for GPT, Claude and Gemini models, the model's name picking the API),
  `rohand update` and `install.sh`, Freehand's retry schedule, and the documentation aligned with Freehand's.
- **[2026.12]** RoHand 0.2.0: per-turn undo, hooks, MCP servers, optional compaction, progress updates, message
  commands, session export, fork and trace.
- **[2026.12]** RoHand 0.1.0: Freehand's harness in Rust, with Roblox Studio, place files and Luau reached from bash.

## Install

Supported platforms: **macOS and Linux**. The Studio bridge works wherever Roblox Studio (macOS or Windows) and RoHand
share `localhost`.

```bash
curl -LsSf https://raw.githubusercontent.com/wenhuizhang00/RoHand/main/install.sh | sh
```

The script installs Rust with [rustup](https://rustup.rs) if `cargo` is missing, then builds RoHand from its source on
GitHub. If you already have Rust 1.89 or later, the same thing is
`cargo install --locked --git https://github.com/wenhuizhang00/RoHand`. `rohand update` upgrades it. To work on
RoHand itself, see [Development](#development).

## Quick start

### Terminal

```bash
rohand login              # an API key: openai | anthropic | openrouter | gemini | deepseek | ... (typed unseen)
cd your/project
rohand                    # interactive session in this directory
rohand -c                 # continue the last session here
rohand -p "fix the failing spawner test"   # headless: activity on stderr, the final summary on stdout
```

Every command, key, slash command and setting is in [docs/usage.md](docs/usage.md) and
[docs/config.md](docs/config.md).

### Roblox Studio

```bash
rohand studio install     # the companion plugin, built by RoHand into Studio's Plugins folder
```

Restart Studio, and allow the RoHand plugin to send HTTP requests to `localhost` when Studio asks. From then on the
model can run Luau in your open place (`rohand studio run`), and each run is one undo step in Studio. A **RoHand**
button under the Plugins tab turns the connection off and on. More in [docs/roblox.md](docs/roblox.md).

## The idea

The Bitter Lesson holds that knowledge built into AI systems helps at first and is eventually outgrown by general
methods. Mainstream harnesses build in a great deal: prompts prescribe how to approach a task, tool suites and
timeouts fix how to act, and threshold compaction decides what to remember, all before the model has seen the task.
For weaker models these presets are a crutch; for frontier models they become a cage. Freehand follows one rule, and
RoHand keeps it: **give the model a shell, its own memory, and a meter, and let it decide everything else.**

| Decision | Typical harness | RoHand |
|---|---|---|
| How to approach the task (strategy) | rules, workflows and reminders in a long system prompt | a purely descriptive runtime prompt, with no rules |
| What tools to use (execution) | dozens of pre-designed tools, Roblox ones among them | one `bash` tool; Roblox Studio, place files, Luau and MCP servers are commands |
| How long a command runs (execution) | fixed timeouts and poll intervals | the model sets each command's timeout and can run jobs detached |
| What stays in context (memory) | automatic compaction at a fixed threshold | the model manages its own context at runtime |

Automatic compaction is still available as an option and is off by default; see
[docs/config.md](docs/config.md#optional-context-compaction). Its implementation is adapted, through Freehand, from
[pi](https://github.com/badlogic/pi-mono).

Before the task begins the model sees about 0.7K tokens and one tool. After every turn it also sees its own meter:
context size, tokens (with the cached share), cost and elapsed time.

```
[harness] turn 7 | context 48,210 / 1,000,000 tokens | total in 310,442 (cached 251,904) out 9,315 | $0.42 | 6.3 min elapsed
```

The model-facing side stays this small on purpose. The human-facing side is complete: a terminal interface with
streaming replies, interrupt, sessions and resume, per-turn undo, model switching, cost and context display, export,
and the Roblox Studio plugin.

## Roblox, from one bash tool

The prompt names three commands in one sentence; `--help` on each says the rest:

```bash
rohand studio run 'return #workspace:GetDescendants()'   # Luau inside a live Roblox Studio
rohand rbx tree game.rbxl --depth 3                       # place and model files, without Studio
rohand luau check src                                     # Luau syntax errors
```

- **Live Studio.** `rohand studio run` prints what the code printed, then `=> ` and what it returned. The code runs
  with plugin permissions; in edit mode each run is one undo step in Studio. `--context server|client` runs it in a
  running playtest.

  ```
  model ──bash──▶ rohand studio run ──HTTP──▶ bridge (127.0.0.1) ◀──long poll── RoHand plugin in Studio
  ```

  Studio only runs Luau, so the companion plugin ([`src/roblox/plugin.luau`](src/roblox/plugin.luau)) is the one part
  of RoHand that is not Rust; the binary embeds it and builds the `.rbxm` itself.
- **Place and model files.** `rohand rbx` reads and edits `.rbxl`, `.rbxlx`, `.rbxm` and `.rbxmx` through the
  [rbx-dom](https://github.com/rojo-rbx/rbx-dom) crates: `tree`, `props`, `scripts`, `cat`, `set-source`, `extract`,
  `find`.
- **Luau.** `rohand luau check` reports syntax errors with [full-moon](https://github.com/Kampfkarren/full-moon)'s
  Luau parser.
- **What a session is told.** The first message carries what RoHand finds of Roblox in the folder: the Rojo project
  tree (`ReplicatedStorage.Shared <- src/shared`), project files such as `wally.toml`, Roblox tools on PATH, and
  whether Studio is connected. Nothing is added for what is not there.

## Results

RoHand has not been benchmarked yet. Its design is Freehand's: across 11 settings (five benchmarks with GPT-6-astra,
Claude Opus 5.5 and Gemini 4 Carbon), Freehand had the highest score and the lowest cost in every one, and against
the first-party harnesses it scored 5.1 points higher at 49% lower cost. With lower-tier models the order reversed,
and each model's first-party harness did better. The numbers, baselines and ablations are in the
[Freehand paper](https://arxiv.org/abs/2612.02442).

## Models and providers

| Provider | How to sign in |
|---|---|
| OpenAI (default) | `rohand login openai` with an API key, or `OPENAI_API_KEY` |
| Anthropic | `rohand login anthropic`, then `rohand --provider anthropic` |
| OpenRouter, Google Gemini, DeepSeek, Moonshot Kimi, Alibaba Qwen, Z.ai GLM, MiniMax, xAI, Groq, Mistral | `rohand login <service>` |
| Any OpenAI-compatible Chat Completions API | `rohand --provider openai-chat --api-base <url> --api-key-env <VAR>` |
| A gateway such as LiteLLM, for GPT, Claude and Gemini behind one key | [docs/gateway.md](docs/gateway.md) |

`/model` switches the model, and the provider with it, in a running session. `rohand check` confirms a provider works
end to end with a tiny live run.

## Security

RoHand is a local tool that acts with your permissions. It has no sandbox and no approval prompt: you draw the
boundary around RoHand, and inside it every decision is the model's.

- Commands run as you, with your files, network, credentials and environment variables.
- Code sent to Roblox Studio runs with plugin permissions in your open places.
- For code you do not trust, use a container or VM: [docs/container.md](docs/container.md).
- Repository content is untrusted input. `AGENTS.md`, project skills and project commands load only in folders you
  have trusted.
- No telemetry. RoHand talks only to the model service and MCP servers you configure, and to Studio on localhost.

The full model, including undo, local files and the Studio bridge, is in [docs/security.md](docs/security.md). To
report a vulnerability, see [SECURITY.md](SECURITY.md).

## Development

```bash
git clone https://github.com/wenhuizhang00/RoHand.git && cd RoHand
cargo build
cargo test                                  # offline: scripted fake model APIs, never a real one
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The code layout and the rules for a change are in [CONTRIBUTING.md](CONTRIBUTING.md) and [AGENTS.md](AGENTS.md).

## Contributing

This project welcomes contributions and suggestions. See [CONTRIBUTING.md](CONTRIBUTING.md).

## Citation

RoHand is built on Freehand. If you use it in research, please cite the Freehand paper:

```bibtex
@article{zeng2026freehand,
  title  = {Freehand: The Bitter Lesson Comes to Agent Harnesses},
  author = {Zeng, Zezi and Zhao, Yuke and Tian, Muzhao and Yang, Yifan and Dai, Qi and Liu, Bei and Qiu, Kai
            and Zhuang, Bohan and Zhu, Jihua and Luo, Chong},
  journal = {arXiv preprint arXiv:2612.02442},
  year   = {2026}
}
```

## Trademarks

RoHand is an independent port of Freehand (MIT License, Copyright (c) Microsoft Corporation) and is not affiliated
with or endorsed by Microsoft; see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Roblox and Roblox Studio are
trademarks of Roblox Corporation. OpenAI, Anthropic, Google, ChatGPT, Claude and Gemini are trademarks of their owners
and are named here only to describe compatibility.

## License

MIT. See [LICENSE](LICENSE).
