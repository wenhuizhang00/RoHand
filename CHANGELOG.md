# Changelog

## 0.2.0

More of Freehand, in Rust:

- **Undo**: per-turn snapshots of the working directory in a private repository per folder (borrowing a git project's
  objects, never writing to its repository); `/undo` restores one turn at a time after asking, `/diff [all|PATH]`
  shows what changed, and the model is told what was undone.
- **Hooks** in `~/.rohand/config.json`: `pre_bash` (can refuse a command), `post_bash`, `post_turn`,
  `on_session_start`.
- **MCP client**: `rohand mcp list|add|remove|tools|call`, over stdio or streamable HTTP; sessions are told the
  servers' names and how bash reaches them.
- **Optional compaction** (off by default): rolling summaries at a threshold, and once after a context-overflow error.
- **Progress updates**: on by default in interactive sessions, with at most three reminders after a long silence.
- **Message commands**: `/init`, `/review`, skills by name, and `~/.rohand/commands/NAME.md`, in interactive and
  headless sessions.
- **Images**: image files named in a message are sent with it.
- **Sessions**: `--fork` and `/fork`, `/rename`, `rohand sessions export|rm`, `/export` (Markdown or a web page),
  `rohand trace` (any request rebuilt exactly as sent, `--verify`), `rohand stats`, `rohand gc`.
- **Providers**: `rohand models`, `rohand check` (a live agent run), and login presets for OpenRouter, Gemini, DeepSeek,
  Kimi, Qwen, Z.ai, MiniMax, xAI, Groq and Mistral.
- More slash commands: `/thinking`, `/usage`, `/skills`, `/mcp`, `/copy`.
- Interactive sessions have no turn limit and ask for reasoning summaries, as in Freehand.
- README, docs, license notices, CI.

## 0.1.0

- The harness: a descriptive prompt, one `bash` tool with model-set timeouts and process-group kill, an editable
  `transcript.json` (adopted when it changes, reverted when the API rejects it), a meter after every turn, and a call
  trace kept out of the model's reach.
- OpenAI Responses, Anthropic Messages and Chat Completions, streaming, with retries and transcript conversion.
- Interactive and headless sessions, `--json` events, continue and resume, trust, skills, `AGENTS.md`.
- Roblox: `rohand studio` (a localhost bridge and a companion Studio plugin built into an `.rbxm`), `rohand rbx` and
  `rohand luau check`, and a `<roblox>` section in the first message.
