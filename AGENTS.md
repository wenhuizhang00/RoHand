# Rules for coding agents in this repository

RoHand loads this file into the first message of a session started here (in a trusted folder). Other agents that read
`AGENTS.md` do the same.

## Commands

```bash
cargo build
cargo test                                   # everything; offline, about 30 seconds
cargo test --test agent <name>               # one integration test file, filtered (fast while iterating)
cargo test --lib <module>::                  # one module's unit tests
cargo clippy --all-targets -- -D warnings    # must print nothing
cargo fmt                                    # rustfmt.toml: 120 columns
```

While iterating, run the affected test file; run the whole suite, clippy and fmt before committing.

## Layout

- `src/agent.rs`: the loop. Transcript adoption and revert, the bash tool, the meter, retries, compaction.
- `src/providers/`: OpenAI Responses, Anthropic Messages, Chat Completions; each keeps the transcript in its own API's
  format. `sse.rs` is the shared HTTP and event-stream reading; `convert.rs` moves a transcript between formats.
- `src/prompt.md`: the system prompt (`{transcript_path}`, `{image_part}` and `{rohand}` are filled in at startup).
- `src/session.rs`: sessions on disk, your settings, trust, skills, and the first message's context block.
- `src/roblox/`: `studio.rs` (bridge server, client and plugin installer), `plugin.luau` (the Studio plugin, the one
  file that is not Rust), `rbx.rs` (place and model files), `luau.rs` (syntax checks), `mod.rs` (the `<roblox>`
  section).
- `src/cli.rs` parses the command line; `src/commands.rs` holds the subcommands beside sessions; `src/ui.rs` is the
  terminal display and the interactive session.
- `src/snapshots.rs` (/undo), `hooks.rs`, `mcp.rs`, `compaction.rs` (opt-in), `progress.rs`, `usercommands.rs`,
  `inputs.rs` (images in a message), `export.rs`, `stats.rs`, `trace.rs` (the call trace), `pricing.rs`.
- `tests/`: integration tests against scripted fake model APIs (`tests/common`), a scripted plugin for the bridge, and
  real git for snapshots. `tests/fixtures/fake_mcp.py` is a stdio MCP server for the MCP tests.

## Rules

- What the model sees (`src/prompt.md`, the bash tool's description in `providers::bash_tool`, the status line, the
  harness notes, the first message's context block) is not changed as part of another task. Ask first.
- Do not add a feature that decides something for the model: no plan mode, todo tool, sub-agent tool, approval
  prompt, or compaction that is on by default. Roblox capabilities are commands the model runs from bash, never tools.
- A change in behaviour comes with a test. Never call a real model API from a test.
- The plugin (`src/roblox/plugin.luau`) must parse: `cargo test` checks the built plugin; `rohand luau check` checks
  a copy (`rohand rbx cat` on the built `.rbxm`).
- The version lives in `Cargo.toml` only; `VERSION` and the plugin's version come from it.
- Lines are at most 120 characters. Comments say why, not what.
- Never write credentials, tokens or the contents of `~/.rohand/auth.json` or `~/.rohand/studio/token` to a log,
  transcript or test fixture.
- Do not commit temporary debugging or reproduction artifacts.
- Commit only your own changes; do not push or tag unless asked.
