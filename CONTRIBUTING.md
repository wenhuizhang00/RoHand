# Contributing

This project welcomes contributions and suggestions. By contributing, you agree that your contribution is licensed
under the project's [MIT License](LICENSE).

This project has adopted the [Contributor Covenant](CODE_OF_CONDUCT.md) as its code of conduct.

## Before you write code

Open an issue first for anything larger than a small fix, and say what you intend to change. It saves you from
writing something that will not be merged.

RoHand has one design rule: **minimal for the model, complete for the human.**

- Changes that serve the person at the keyboard (display, sessions, undo, export, providers, installation, the Studio
  plugin's reliability) are welcome.
- Changes that decide something for the model are out of scope: plan mode, todo tools, built-in sub-agents,
  compaction on by default, per-command approval prompts, fixed poll intervals.
- Roblox capabilities are commands of the `rohand` binary that the model runs from bash. A new one is a subcommand
  with good `--help` text, not a new tool.
- Changes to what the model sees (the system prompt in `src/prompt.md`, the bash tool's description, the status line,
  harness notes, the first message's context) change how every model behaves. Such a pull request needs evidence that
  it helps.

## Pull requests

```bash
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

All three must pass, and CI runs them on Linux and macOS (see [CI checks and troubleshooting](docs/ci.md)). For faster
local feedback, run one test file: `cargo test --test agent <name>`. In addition:

- Add or update a test for any change in behaviour. Tests run offline against the scripted fake model APIs in
  `tests/common`; none may call a real model API.
- The minimum Rust version is 1.89 (`rust-version` in `Cargo.toml`); CI builds with it.
- Do not edit [CHANGELOG.md](CHANGELOG.md) in ordinary pull requests; maintainers update it at release time.
- Keep a pull request to one change, and keep open pull requests to 2-3 at a time so reviews stay thorough.
- For visible changes (the terminal display, the Studio plugin, exports), attach a before/after terminal snippet,
  screenshot or short recording in the pull request description.

AI-assisted pull requests are welcome. Please test the change yourself, describe in plain language what changed and
how you verified it, and be ready to follow up on review questions. Run your agent from the repository root so it
loads [AGENTS.md](AGENTS.md), and disclose AI assistance in the pull request template.

## Layout

```
src/agent.rs           the loop: transcript adoption and revert, the bash tool, the meter, retries, compaction
src/providers/         OpenAI Responses, Anthropic Messages, Chat Completions; sse.rs streaming, convert.rs formats
src/prompt.md          system prompt ({transcript_path}, {image_part} and {rohand} are filled in at startup)
src/cli.rs             command line; commands.rs subcommands beside sessions; ui.rs the interactive session
src/session.rs         sessions on disk, settings, gateways, trust, skills and the first message's context
src/roblox/            studio.rs (bridge, client, plugin installer), plugin.luau (the Studio plugin), rbx.rs (place
                       and model files), luau.rs (syntax checks), mod.rs (the <roblox> section)
src/snapshots.rs       /undo; hooks.rs, mcp.rs, compaction.rs, progress.rs, usercommands.rs, inputs.rs, export.rs,
                       stats.rs, trace.rs, pricing.rs, models.rs (the models known by name)
tests/                 offline tests against scripted fake model APIs, a scripted Studio plugin, and real git
install.sh             the installer: rustup when needed, then cargo install
```

RoHand is one Rust binary: the harness, the Roblox commands the model runs, and the Studio bridge are the same program,
and the Studio plugin is built into it.

## Reporting bugs

Use the bug template. Include the RoHand version (`rohand --version`), the operating system, the provider and model,
and the steps to reproduce; for Studio problems, the Studio version and `rohand studio status`. `rohand sessions
export <id>` produces a web page of a session; check it for secrets before you attach it.

Security problems are not reported in issues: see [SECURITY.md](SECURITY.md).

## Releases

See [the release checklist](docs/releasing.md) for the required checks, the version and the release notes.
