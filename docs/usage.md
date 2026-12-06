# Usage

## Commands

```bash
rohand login [SERVICE]    # save an API key (asked for, typed unseen, never an argument): openai, anthropic, openrouter,
                          # gemini, deepseek, kimi, qwen, zai, minimax, xai, groq, mistral, or chat --api-base URL
rohand logout [NAME]      # remove a saved key, e.g. OPENAI_API_KEY
rohand status             # which keys are there, the defaults of new sessions, and the Studio connection
rohand doctor             # offline checks: credentials, file permissions, tools, the Studio plugin and bridge
cd your/project
rohand                    # interactive session in this directory
rohand -c                 # continue the last session here (--resume ID for another; --fork to go on in a copy)
rohand -p "fix the failing test"   # headless: activity on stderr, the final summary on stdout
rohand -p "..." --json    # headless with one JSON event per line on stdout
git diff | rohand -p -    # headless: the task is read from standard input
rohand -c -p "and now the tests"   # headless: the next message of the last session here
rohand --provider anthropic        # Claude through the Anthropic API (ANTHROPIC_API_KEY)
rohand --provider openai-chat --api-base https://openrouter.ai/api/v1 --api-key-env OPENROUTER_API_KEY -m MODEL
rohand models [SERVICE]   # the models the service lists
rohand check [SERVICE]    # a live check: the model list, then a tiny agent run (a few small requests)
rohand sessions           # this folder's sessions (--all for every one); `export ID [-o page.html]`, `rm ID`
rohand trace [ID]         # what each model call sent and got back; --request N prints one, --verify checks all
rohand skills             # the skills a session here is told about
rohand mcp ...            # MCP servers: list, add, remove, tools, call (see below)
rohand stats              # token use over the last 7 days (--days, --by-model), next to Codex and Claude Code
rohand gc                 # reclaim disk space under ~/.rohand (--days 30, --dry-run)
rohand trust [--revoke]   # trust this folder: its AGENTS.md, skills and commands go into the first message
rohand studio ...         # Roblox Studio: run, status, install, uninstall, serve, stop (see docs/roblox.md)
rohand rbx ...            # place and model files: tree, props, scripts, cat, set-source, extract, find
rohand luau check [PATHS] # Luau syntax errors
```

`--model`, `--provider`, `--api-base`, `--api-key-env` and `--effort` apply to the session being started, and to
`models` and `check`. `-C DIR` works in another directory.

Without credentials, an interactive session asks for a key once (typed unseen, saved in `~/.rohand/auth.json` with
owner-only permissions); a headless run says what is missing and exits with status 2.

## In a session

The conversation scrolls up: your messages, the model's replies as they stream, each command the model runs as one
line with its description, the command, and how it ended (a failed one with the end of its output), and a line
whenever the model edits its own context. After each turn a footer shows the model, context size, tokens and cost.

| Key | What it does |
|---|---|
| Enter | send |
| a line ending in `\` | continue the message on the next line |
| ↑, ↓ | go through what you sent |
| Ctrl-C | stop the turn (the model call and the running command); the model keeps what it had |
| Ctrl-D | quit |

Start a line with `!` to run a command yourself and share its output with the model with your next message; `!!` runs
it without sharing. An image file named in a message (dragged into the terminal, quoted, or typed: `shot.png`,
`'my map.png'`, `my\ map.png`) is sent to the model with it; `image_max_bytes` caps its size.

| Command | What it does |
|---|---|
| `/model [NAME] [PROVIDER]` | show or switch the model; switching to another API converts the transcript |
| `/effort [LEVEL]` | show or set the reasoning effort (`none`, `low`, `medium`, `high`, `xhigh`, `max`, `default`) |
| `/thinking` | show or hide the model's reasoning summaries |
| `/context` | open the model's editable transcript in `$VISUAL` or `$EDITOR`; your edits are what it sees next |
| `/undo` | restore the files to before your last message, one turn at a time (asks first) |
| `/diff [all\|PATH]` | what the files changed since your last message (`all`: since the session's first) |
| `/status`, `/usage` | model, meter, session and Studio; token use over the last 7 days |
| `/studio` | the Studio bridge's status |
| `/skills`, `/mcp [NAME]` | the skills and MCP servers this session is told about; a server's tools |
| `/copy` | copy the model's last reply (pbcopy, wl-copy, xclip or xsel) |
| `/export [PATH]` | save the session as a self-contained web page, or Markdown for a `.md` path |
| `/new`, `/fork`, `/rename NAME` | start a fresh session, go on in a copy of this one, or give it a title |
| `/sessions` | the sessions in this folder |
| `/init`, `/review`, `/NAME` | message commands (below) |
| `/help`, `/quit` | the commands; leave |

A word after `/` that is no command is not sent to the model; RoHand says so. A path such as `/usr/local/...` is a
message.

## What the model is given

The first message of a session carries the environment (cwd, OS, shell, date, git root), your own
`~/.rohand/AGENTS.md` if you keep one, every `AGENTS.md` from the repository root down to the current directory
(`CLAUDE.md` where a directory has none) in a folder you trust, one line per skill, your MCP servers, and a `<roblox>`
section when there is anything Roblox here (the Rojo project tree, project files such as `wally.toml`, place files,
Roblox tools on PATH, the Studio connection). The system prompt is [`src/prompt.md`](../src/prompt.md).

Interactive sessions also tell the model that a person is there, ask for brief progress updates (and remind it, at
most three times, after a long silence), and have no turn limit. Headless runs use the prompt as it is, with a limit
of 1000 turns.

## Skills

A skill is a directory with a `SKILL.md` that opens with its name and description:

```markdown
---
name: playtest
description: Run a server playtest in Studio and check the output for errors.
---
1. ...
```

RoHand looks in `~/.rohand/skills/`, and in a folder you trust also in `.agents/skills/` and `.rohand/skills/` of the
repository and the current directory. The model is told each skill's name, description and path, and reads the file
itself when a task matches. `/NAME` asks the model to use that skill.

## Message commands

A Markdown file in `~/.rohand/commands/` (and, in a folder you trust, in `.rohand/commands/` of the repository) is a
command named after it: `/fix-issue 42` sends the text of `fix-issue.md`, with `42` put in at `$ARGUMENTS` (or after
the text). A `description:` between `---` lines at the top describes it. `/init` asks the model to write an
`AGENTS.md` for the repository, and `/review` to review your uncommitted changes. They work in headless runs too
(`rohand -p "/review"`); RoHand's own commands (`/model`, `/undo`, ...) are interactive only.

## MCP servers

RoHand gives the model one tool, bash, and MCP does not change that: a server is reached with a command.

```bash
rohand mcp add files -- npx -y @modelcontextprotocol/server-filesystem ~/notes    # a server started as a process
rohand mcp add docs --url https://example.com/mcp --header 'Authorization=Bearer ${DOCS_TOKEN}'   # one over HTTP
rohand mcp list                     # list them; `rohand mcp remove NAME` removes one
rohand mcp tools files              # a server's tools, one line each
rohand mcp tools files read_file    # one tool with its description and input schema
rohand mcp call files read_file '{"path": "todo.md"}'
```

Servers are kept under `mcp_servers` in `~/.rohand/config.json`. `${NAME}` in `--env` and `--header` values is read
from the environment at each call. A session is told the servers' names and the `tools` and `call` commands, nothing
more; no tool schema is in the context until the model asks for one. A server's own requests (sampling, roots,
elicitation) are declined. A repository cannot add servers.

## Headless runs

`rohand -p TASK` works on one task and prints the model's summary on stdout; what it does on the way goes to stderr.
The exit status is 0 when the run ended normally, 1 on an error or a stop condition, 2 when it could not start (no
credentials, no task) and 130 when interrupted. A folder you have not trusted runs without its `AGENTS.md`, and stderr
says so.

With `--json`, stdout carries one JSON object per line:

| `type` | Fields | When |
|---|---|---|
| `session` | `schema`, `id`, `path`, `version`, `resumed` | first |
| `model_call` | `turn` | before each request to the model |
| `text`, `reasoning` | `delta` | as the reply or a reasoning summary streams |
| `tool_start` | `name`, `args` | before a command runs |
| `tool_end` | `name`, `result` | after it |
| `context_edit` | `when`, `items_before`, `items_after`, token estimates | the model (or you) edited the transcript |
| `compaction`, `compaction_failed` | token estimates or `error` | optional automatic compaction |
| `retry` | `reason`, `wait_s`, `attempt` | a failed model call is tried again |
| `result` | `status`, `summary`, `session`, `model`, `usage` | last |

`schema` is 1. New events and fields do not change it, so ignore what you do not know.

## Undo

Before each of your messages the files are snapshotted into a private git repository for the folder, shared by its
sessions, under `~/.rohand/snapshots/` (in a git repository it borrows the project's objects instead of copying them,
and never writes to your repository, index or branches). `/undo` shows what it will restore and asks first. Files your
`.gitignore` excludes are not snapshotted, nor files over 1 MB, nor folders that can be made again (`node_modules`,
`target`, Wally's `Packages`); a file left out once stays out. The snapshot is taken while the model is first called;
the model's first command waits for it. Undo is off when the working directory is your home directory.

Studio edits made with `rohand studio run` are separate: each run is an undo step in Studio itself.

## Hooks

Hooks in `~/.rohand/config.json` see what happens, and a `pre_bash` hook can refuse a command:

```json
{"hooks": {
  "pre_bash":  [{"command": "~/.rohand/hooks/policy.sh", "timeout_s": 10}],
  "post_bash": ["~/.rohand/hooks/audit.sh"],
  "post_turn": ["~/.rohand/hooks/notify.sh"],
  "on_session_start": ["~/.rohand/hooks/hello.sh"]
}}
```

Each hook gets a JSON event on stdin (`event`, `session`, `cwd`, and `command`, `exit_code`, `duration_s`, `status`,
`summary` as they apply). A `pre_bash` hook that exits non-zero refuses the command; its stderr (or stdout) is what
the model is told. Hooks come only from your own settings, never from a repository.

## Files

| Path | Contents |
|---|---|
| `~/.rohand/auth.json` | saved API keys (mode 0600) |
| `~/.rohand/config.json` | your settings ([config.md](config.md)) |
| `~/.rohand/AGENTS.md` | your own instructions for every session |
| `~/.rohand/skills/`, `~/.rohand/commands/` | your skills and message commands |
| `~/.rohand/sessions/<id>/` | one directory per session: prompt, config, transcript, journal, tool outputs |
| `~/.rohand/trace/<id>/` | each session's call trace, kept out of the model's reach |
| `~/.rohand/snapshots/` | one repository per folder worked in, for `/undo` |
| `~/.rohand/studio/` | the Studio bridge's token and log |
| `~/.rohand/history` | what you typed, for ↑ |

`$ROHAND_HOME` moves all of it.
