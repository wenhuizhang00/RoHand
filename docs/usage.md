# Usage

## Commands

```bash
rohand login              # save an API key: openai, anthropic, or a preset (openrouter, gemini, deepseek, kimi,
                          # qwen, zai, minimax, xai, groq, mistral); it is asked for, typed unseen, never an argument
rohand login --key-env NAME   # save a key under any variable name (a gateway's, a local server's)
rohand status             # which credentials are there, the defaults of new sessions, the Studio connection
cd your/project
rohand                    # interactive session in this directory
rohand -c                 # continue the last session here (--resume to pick one, --resume ID for another)
rohand -p "fix the failing test"   # headless: activity on stderr, the final summary on stdout
rohand -p "..." --json    # headless with one JSON event per line on stdout
rohand -c -p "and now the tests"   # headless: the next message of the last session here (--resume ID for another)
git diff | rohand -p -    # headless: the task is read from standard input
rohand check              # a few small live requests that confirm a provider works end to end
rohand --provider anthropic        # Claude through the Anthropic API (ANTHROPIC_API_KEY)
rohand --provider openai-chat --api-base https://openrouter.ai/api/v1 --model <id> --api-key-env OPENROUTER_API_KEY
rohand models             # the models you can use (a service preset as argument for another provider's)
rohand skills             # the skills a session here is told about
rohand mcp                # MCP servers: list, add, remove, tools, call (see below)
rohand sessions           # list (--all), `sessions export <id> [-o page.html]`, `sessions rm <id>`
rohand trace [ID]         # what each model call sent and got back (--request N, --verify)
rohand stats              # token use over the last 7 days, next to Codex and Claude Code from their local logs
rohand doctor             # offline environment and security self-check (no API calls)
rohand gc                 # reclaim disk space under ~/.rohand (--days 30, --dry-run)
rohand update             # upgrade with cargo, from the source RoHand was installed from
rohand trust [--revoke]   # trust (or stop trusting) this folder without starting a session
rohand studio ...         # Roblox Studio: run, status, install, uninstall, serve, stop (docs/roblox.md)
rohand rbx ...            # place and model files: tree, props, scripts, cat, set-source, extract, find
rohand luau check [PATHS] # Luau syntax errors
```

Without credentials, an interactive session asks for an API key once (typed unseen, kept in `~/.rohand/auth.json`
only) and sends nothing until one is there; a headless run says what is missing and exits with status 2.

## Providers

| Provider | Flag | Credentials |
|---|---|---|
| OpenAI Responses (default) | none | `rohand login openai` or `OPENAI_API_KEY` |
| Anthropic Messages | `--provider anthropic` | `rohand login anthropic` or `ANTHROPIC_API_KEY` |
| OpenAI-compatible Chat Completions | `--provider openai-chat --api-base <url> --api-key-env <VAR>` | the variable you name, or `rohand login --key-env <VAR>` |
| A preset (OpenRouter, Gemini, DeepSeek, Kimi, Qwen, Z.ai, MiniMax, xAI, Groq, Mistral) | `rohand login <service> --default` | `rohand login <service>` |
| A gateway (one key for several model families) | none, once set | [gateway.md](gateway.md) |

Choose a frontier model, such as GPT-6-astra, Claude Opus 5.5 or Gemini 4 Carbon. RoHand leaves the decisions to the
model, so a lower-tier model can do better in a harness that decides more for it.

### Known models

RoHand knows these models by name, and `/model` lists them. Most names are a base model at one reasoning effort:
`gpt-5.6-sol-low` is GPT-5.6 Sol at low effort. RoHand sends the name as it is and asks for the level the name says,
whatever `--effort`, `/effort` or `reasoning_effort` say (`extra-high` is sent as `xhigh`). The meter uses the base
model's price and context window; Composer 2.5 Fast is priced on its own.

| Model | Names |
|---|---|
| Claude Fable 5.2 | `claude-fable-5-2-low`, `-medium`, `-high`, `-xhigh`, `-max` |
| Claude Opus 5.5 | `claude-opus-5-5-low`, `-medium`, `-high`, `-xhigh`, `-max` |
| Claude Sonnet 5.5 | `claude-sonnet-5-5-low`, `-medium`, `-high`, `-xhigh`, `-max` |
| Composer 2.5 | `composer-2.5`, `composer-2.5-fast` |
| Gemini 4 Neon | `gemini-4-neon-low`, `-medium`, `-high`, `-xhigh` |
| GPT-5.5 | `gpt-5.5-none`, `-low`, `-medium`, `-high`, `-extra-high` |
| GPT-5.6 Luna | `gpt-5.6-luna-none`, `-low`, `-medium`, `-high`, `-xhigh`, `-max` |
| GPT-5.6 Sol | `gpt-5.6-sol-none`, `-low`, `-medium`, `-high`, `-xhigh`, `-max` |
| GPT-5.6 Terra | `gpt-5.6-terra-none`, `-low`, `-medium`, `-high`, `-xhigh`, `-max` |
| GPT-6.2 Astra | `gpt-6.2-astra-low`, `-medium`, `-high`, `-xhigh`, `-max` |
| GPT-6.2 Sol | `gpt-6.2-sol-low`, `-medium`, `-high`, `-xhigh`, `-max` |
| Kimi K3 | `kimi-k3-low`, `-high`, `-max` |
| Muse Wonder 1.0 | `muse-wonder-1.0-minimal`, `-low`, `-medium`, `-high`, `-xhigh`, `-max` |

A name with an effort level is not the vendor's own model ID: it works through a [gateway](gateway.md) or another
service that offers the model under that name. Through a gateway, Claude names take the Messages API, Gemini names
Chat Completions, and the rest the Responses API. With a vendor's own API, use the base name (`gpt-5.6-sol`) and
`--effort`. Any other model name works too: RoHand sends it unchanged, and the meter shows no cost for a model it has
no price for.

`"provider": "anthropic"` in `~/.rohand/config.json` makes a provider the default, and so does
`rohand login anthropic --default`. The first key you save decides it by itself. A saved key is kept in
`~/.rohand/auth.json`, which only your account can read; a key in the environment is passed on to commands. Every
setting is in [config.md](config.md).

## In a session

The conversation scrolls up: your messages, the model's replies as they stream, each command the model runs as one
line with its description, the command, and how it ended (a failed command with the end of its output), and a line
whenever the model edits its own context. After each turn a footer shows the model, context use, tokens and cost.

| Key | What it does |
|---|---|
| Enter | send |
| a line ending in `\` | go on with the message on the next line |
| ↑, ↓ | go through what you sent |
| Ctrl-C | stop the turn (the model call and the running command); the model keeps what it had |
| Ctrl-D | quit |

Start a line with `!` to run a command yourself and share its output with the model; `!!` runs it without sharing.
An image file named in a message (dragged into the terminal, quoted, or typed: `shot.png`, `'my map.png'`,
`my\ map.png`) is sent to the model with it.

| Command | What it does |
|---|---|
| `/model [NAME] [PROVIDER]` | show the model and the [known models](#known-models), or switch; through a gateway the name picks the API |
| `/effort [LEVEL]` | show or set the reasoning effort (`none`, `low`, `medium`, `high`, `xhigh`, `max`, `default`); a known model's name keeps its own |
| `/thinking` | show or hide the model's reasoning summaries |
| `/init`, `/review` | ask the model to write an `AGENTS.md` for this repository, or to review the uncommitted changes |
| `/context` | open the model's editable transcript in `$VISUAL` or `$EDITOR` |
| `/skills`, `/mcp [NAME]` | the skills this folder's sessions are told about; your MCP servers, or a server's tools |
| `/diff [all\|PATH]` | what the files changed since your last message (`all`: the whole session; `PATH` for one) |
| `/undo` | restore the files to before one of your messages, one turn at a time |
| `/copy` | copy the model's last reply |
| `/resume` | pick a session of this folder to go on with |
| `/fork` (or `/branch`) | go on in a copy of this session; it stays as it was (`--resume ID --fork` from the shell) |
| `/export [PATH]` | save the session as a self-contained web page (Markdown for a `.md` path) |
| `/status`, `/usage` | model, meter, session and Studio; token use over the last 7 days |
| `/studio` | the Roblox Studio bridge's status |
| `/new` (or `/clear`), `/rename NAME`, `/sessions` | start a fresh session, name this one, list this folder's |
| `/help`, `/quit` (or `/exit`) | the commands; leave |

A word after `/` that is no command is not sent to the model: RoHand says so. A path such as `/usr/local/bin …` is
sent.

## What the model is given

The first message of a session carries the environment (cwd, OS, shell, date, git root), your own
`~/.rohand/AGENTS.md` if you keep one, every `AGENTS.md` from the repository root down to the current directory
(`CLAUDE.md` where a directory has no `AGENTS.md`) in a folder you trust, one line per skill, your MCP servers, and
what RoHand found of Roblox in the folder (the Rojo project tree, project files, place files, Roblox tools on PATH,
the Studio connection). The system prompt is [`src/prompt.md`](../src/prompt.md): seven lines.

Interactive sessions also tell the model a person is there, ask it for brief progress updates (and remind it, at most
three times, after a long silence), and have no turn limit. Headless runs use the prompt as it is.

## Skills

A skill is a directory with a `SKILL.md` that opens with its name and description (the
[Agent Skills](https://agentskills.io) format):

```markdown
---
name: playtest
description: Start a server playtest in Studio and check the output for errors.
---
1. ...
```

RoHand looks in `~/.rohand/skills/`, and in a folder you trust also in `.agents/skills/` and `.rohand/skills/` of
the repository and of the current directory. The model is told each skill's name, description and path, and reads the
file itself when a task matches; nothing of a skill is in the context until then. `rohand skills` (or `/skills`)
lists what a session is told about. `/NAME` (a skill's name) asks the model to use that skill.

### Your own commands

A Markdown file in `~/.rohand/commands/` (and, in a folder you trust, in `.rohand/commands/` of the repository) is a
command named after it: `/fix-issue 42` sends the text of `fix-issue.md`, with `42` put in at `$ARGUMENTS` (or after
the text). A `description:` between `---` lines at the top describes it. It sends a message as you would type it;
RoHand's own commands keep their names. Message commands work in headless runs too (`rohand -p "/review"`).

## MCP servers

RoHand gives the model one tool, bash, and MCP does not change that: a server is reached with a command.

```bash
rohand mcp add files -- npx -y @modelcontextprotocol/server-filesystem ~/notes   # a server started as a process
rohand mcp add docs --url https://example.com/mcp --header 'Authorization=Bearer ${DOCS_TOKEN}'   # one over HTTP
rohand mcp list                   # list them; `rohand mcp remove NAME` removes one
rohand mcp tools files            # a server's tools, one line each
rohand mcp tools files read_file  # one tool with its description and input schema
rohand mcp call files read_file '{"path": "todo.md"}'
```

Servers are kept under `mcp_servers` in `~/.rohand/config.json`. `${NAME}` in `--env` and `--header` values is read
from the environment at each call, so a token does not have to be in the file.

A session whose first message is sent while servers are set up is told their names and the `tools` and `call`
commands, nothing more. The model lists a server's tools when it wants them, so no tool description is in the context
before that, and a session without servers starts as it always did. A server is started (or connected to) for each
call, with your permissions, like any other command. Tools are all this client asks a server for; a server's own
requests (sampling, roots, elicitation) are declined. A repository cannot add servers.

## Headless runs

`rohand -p TASK` works on one task and prints the model's summary on stdout; what it does on the way goes to stderr.
The exit status is 0 when the run ended normally, 1 on an error or a stop condition, 2 when it could not start (no
credentials, no task) and 130 when interrupted. On an error the summary goes to stderr: `x=$(rohand -p ...)` never
takes an error for an answer.

- `-p -` reads the task from standard input. Standard input is read only when asked for like this.
- `-c -p TASK` sends TASK as the next message of the most recent session in this directory, and `--resume ID -p TASK`
  of a given one. The session keeps its provider.
- Nobody is asked whether to trust the folder, so a folder you have not trusted runs without its `AGENTS.md` and
  project skills, and stderr says so when it has them.
- A task that is a message command (your own, a trusted project's, a skill, `/init`, `/review`) is sent as the text
  it stands for. RoHand's own commands (`/model`, `/undo`, ...) are interactive only.

With `--json`, stdout carries one JSON object per line instead:

| `type` | Fields | When |
|---|---|---|
| `session` | `schema`, `id`, `path`, `version`, `resumed` | first |
| `model_call` | `turn` | before each request to the model |
| `text`, `reasoning` | `delta` | as the reply or a reasoning summary streams |
| `tool_start` | `name`, `args` | before a tool runs |
| `tool_end` | `name`, `result` | after it |
| `context_edit` | counts before and after, `when` | the model (or you) edited the transcript |
| `compaction`, `compaction_failed` | token estimates or error | optional auto-compaction |
| `retry` | `reason`, `wait_s`, `attempt` | a failed model call is tried again |
| `result` | `status`, `summary`, `session`, `model`, `usage` | last |

`schema` is 1. It goes up when an event changes its meaning or loses a field; new events and new fields do not change
it, so ignore what you do not know.

## Trust and permissions

RoHand has no sandbox and does not ask before a command runs. Every command the model runs, every MCP server it calls,
and all the Luau it sends to Studio does whatever your account and the Studio plugin can do: read and write any of your
files, use the network, push with your git credentials, change your open places. That is by design: you draw the
boundary around RoHand, not inside it. For a repository or a task you do not trust, run RoHand in a container or a VM
([container.md](container.md) has a ready setup).

The first interactive start in a folder asks whether you trust it; the answer is kept per repository under `projects`
in `~/.rohand/config.json` (`rohand trust` gives it without starting a session). Trust decides one thing: whether the
folder's `AGENTS.md` (or `CLAUDE.md`), its project skills and its project commands go into a session. A folder you have
not trusted cannot add instructions to the model that way. It does not limit what commands can do.

What still keeps a mistake small:

- **Undo.** `/undo` restores the working directory's files from per-turn snapshots (below), and each Studio run is an
  undo step in Studio. Neither undoes anything outside, anything a command sent over the network, or a `git push`.
- **Environment.** `shell_environment_policy` in `config.json` keeps variables out of commands, for example
  `{"ignore_default_excludes": false}` to leave out every `*KEY*`, `*SECRET*` and `*TOKEN*` variable
  ([config.md](config.md)).
- **Hooks.** A `pre_bash` hook in `~/.rohand/config.json` sees every command first and can refuse it, which is where a
  policy of your own goes (for example, no `git push`):

  ```json
  {"hooks": {"pre_bash": [{"command": "~/.rohand/hooks/policy.sh", "timeout_s": 10}],
             "post_bash": ["~/.rohand/hooks/audit.sh"], "post_turn": ["~/.rohand/hooks/notify.sh"]}}
  ```

  Each hook gets a JSON event on stdin; a non-zero exit from `pre_bash` refuses the command, and its stderr (or
  stdout) is what the model is told.

See the [security model](security.md).

## Undo

Before each of your messages the files are snapshotted into a private repository for the folder, shared by its
sessions, in `~/.rohand/snapshots/` (in a git repository it reads the project's own objects instead of copying them,
and never writes to your repository, index or branches); `/undo` shows what it will restore, asks, and restores them,
one turn at a time, and the model is told with your next message. Files your `.gitignore` excludes are not
snapshotted, nor are files over 1 MB (data, media, built places) or folders that can be made again (`node_modules`,
`target`, Wally's `Packages`); a file left out once stays out. The snapshot is taken while the model is first called,
so it does not hold the model up; the model's first command waits for it. Undo is off when the working directory is
your home directory.

## Files

| Path | Contents |
|---|---|
| `~/.rohand/auth.json` | credentials (mode 0600): the API keys saved with `rohand login` |
| `~/.rohand/config.json` | your settings: every key is in [config.md](config.md) |
| `~/.rohand/AGENTS.md` | your own instructions for every session |
| `~/.rohand/skills/`, `~/.rohand/commands/` | your skills and your own commands |
| `~/.rohand/sessions/` | one directory per session: transcript, journal, tool outputs, its list of snapshots |
| `~/.rohand/trace/` | each session's call trace, kept out of the model's reach |
| `~/.rohand/snapshots/` | one repository per folder worked in, holding the snapshots of all its sessions |
| `~/.rohand/studio/` | the Studio bridge's token and log |
| `~/.rohand/history` | what you typed, for ↑ |

## Prices

The cost shown to you and to the model comes from a built-in table of list prices
([`src/pricing.rs`](../src/pricing.rs)). Providers change prices; when the table is out of date, set
`pricing_per_token` in a session's `config.json`. A model the table does not know shows no cost rather than a wrong
one, unless the service reports a cost itself.

### Optional fixed-threshold context compaction

By default, the model decides what to keep by editing its own transcript. To have older context summarized
automatically instead, set `compaction` in `~/.rohand/config.json`; see
[configuration](config.md#optional-context-compaction) for the settings, archives and what summaries may lose.
