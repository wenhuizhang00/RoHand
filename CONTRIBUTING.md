# Contributing

Contributions and suggestions are welcome. Open an issue first for anything larger than a small fix, and say what you
intend to change.

## The design rule

RoHand follows Freehand's one rule: **minimal for the model, complete for the human.**

- Changes that serve the person at the keyboard (display, sessions, undo, export, providers, installation, the Studio
  plugin's reliability) are welcome.
- Changes that decide something for the model are out of scope: plan mode, todo tools, built-in sub-agents, compaction
  on by default, per-command approval prompts, fixed poll intervals.
- Roblox capabilities are commands of the `rohand` binary that the model runs from bash. A new one is a subcommand
  with good `--help` text, not a new tool.
- Changes to what the model sees (`src/prompt.md`, the bash tool's description, the status line, harness notes, the
  first message's context) change how every model behaves; such a change needs evidence that it helps.

## Pull requests

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

All three must pass. In addition:

- Add or update a test for any change in behaviour. Tests run offline against the scripted fake model APIs in
  `tests/common`; none may call a real model API.
- Keep a pull request to one change.
- For visible changes (the terminal display, the Studio plugin), describe what you saw before and after.

AI-assisted pull requests are welcome. Test the change yourself, describe in plain language what changed and how you
verified it, and run your agent from the repository root so it loads [AGENTS.md](AGENTS.md).

The layout is described in [AGENTS.md](AGENTS.md#layout).
