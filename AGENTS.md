# Rules for coding agents in this repository

RoHand itself loads this file into the first message of a session started here (in a trusted folder). Other agents
that read `AGENTS.md` do the same.

## Commands

```bash
cargo build                                          # set up (the first build fetches and compiles dependencies)
cargo clippy --all-targets --locked -- -D warnings   # lint; must print nothing
cargo test --test agent <name>                       # targeted test (fast: run this while iterating)
cargo test --lib <module>::                          # one module's unit tests
cargo test --locked                                  # everything; offline, about 30 seconds
cargo fmt                                            # rustfmt.toml: 120 columns
```

While iterating, run clippy and only the directly affected test file; run the whole suite and `cargo fmt --check`
before committing. CI runs them on Linux and macOS and builds with the minimum Rust version (1.89), so do not use a
newer standard library API without raising `rust-version` deliberately.

When changing `src/roblox/plugin.luau`, the unit test `the_built_plugin_is_valid_luau` parses the built plugin, and
`rohand luau check` checks a copy; behaviour in Studio needs a manual check in Studio itself.

## Layout

- `src/agent.rs`: the loop. Transcript adoption and revert, the bash tool, the meter, retries, compaction.
- `src/providers/`: OpenAI Responses, Anthropic Messages, Chat Completions; each keeps the transcript in its own API's
  format. `sse.rs` is the shared HTTP and event-stream reading; `convert.rs` moves a transcript between formats;
  `deployment` pins gateway accounts.
- `src/prompt.md`: the system prompt (`{transcript_path}`, `{image_part}` and `{rohand}` are filled in at startup).
- `src/session.rs`: sessions on disk, your settings (never written over when they are not valid JSON), gateway
  routing, trust, skills, and the first message's context block.
- `src/roblox/`: `studio.rs` (bridge server, client and plugin installer), `plugin.luau` (the Studio plugin, the one
  file that is not Rust), `rbx.rs` (place and model files), `luau.rs` (syntax checks), `mod.rs` (the `<roblox>`
  section).
- `src/cli.rs` parses the command line; `src/commands.rs` holds the subcommands beside sessions; `src/ui.rs` is the
  terminal display and the interactive session.
- `src/mcp.rs`: the MCP client behind `rohand mcp`. Servers are reached from bash; they are never turned into tools of
  the model.
- `src/snapshots.rs` (/undo), `hooks.rs`, `compaction.rs` (opt-in), `progress.rs`, `usercommands.rs`, `inputs.rs`
  (images in a message), `export.rs`, `stats.rs`, `trace.rs` (the call trace), `pricing.rs`, `models.rs` (the models
  known by name, and the effort a name asks for).
- `tests/`: offline tests. `tests/common` scripts the model APIs; `studio_bridge.rs` scripts the plugin;
  `snapshots.rs` uses real git; `tests/fixtures/fake_mcp.py` is a stdio MCP server.
- `install.sh`: the installer (rustup when needed, then `cargo install`). `docs/`: the user documentation.

## Rules

- What the model sees (`src/prompt.md`, the bash tool's description in `providers::bash_tool`, the status line, the
  harness notes, the first message's context block in `session::context_block`) is not changed as part of another
  task. Ask first.
- Do not add a feature that decides something for the model: no plan mode, todo tool, sub-agent tool, approval
  prompt, or compaction that is on by default. Roblox capabilities are commands the model runs from bash, never tools.
- A change in behaviour comes with a test. Never call a real model API from a test.
- The version lives in `Cargo.toml` only; `rohand --version`, `VERSION` and the plugin's version come from it.
- Do not edit `CHANGELOG.md` in ordinary pull requests; maintainers update it at release time to avoid merge conflicts.
- Lines are at most 120 characters. Comments say why, not what.
- Never write credentials, tokens or the contents of `~/.rohand/auth.json` or `~/.rohand/studio/token` to a log,
  transcript or test fixture.
- Do not commit temporary debugging or reproduction artifacts (such as local reproduction scripts or screenshots).
- After implementing a feature and verifying that its tests pass, commit your changes for that feature.
- Commit only your own changes; leave unrelated or pre-existing changes untouched unless explicitly asked to include
  them.
- Do not push or tag unless asked.
