# Security model

RoHand is a local tool that acts with your permissions. It has no sandbox and no approval prompt: you draw the boundary
around RoHand, and inside it every decision is the model's.

- **Commands run as you.** Every command the model runs can read and write any file your account can, use the network,
  and use your credentials (SSH keys, git, cloud CLIs). Nothing asks first, interactive or headless. A `pre_bash` hook
  in `~/.rohand/config.json` sees each command first and can refuse it ([config.md](config.md#commands-trust-and-hooks)).
- **For code you do not trust, use a container or a VM.** [container.md](container.md) has a Dockerfile and the
  commands to run RoHand in it on your project, without the rest of your home directory.
- **Repository content is untrusted input.** `AGENTS.md` (or `CLAUDE.md`), project skills and project commands are
  loaded into a session **only** in a folder you have trusted (`rohand trust`, or the question an interactive session
  asks). The model still reads whatever files and command output it asks for, and a hostile file can try to steer it
  (prompt injection); without a sandbox, a steered model can do anything a command can.
- **Opening a folder runs nothing from it.** RoHand reads a folder (the Rojo project file, the snapshots `/undo`
  uses, through git with `core.fsmonitor` off and its own private repository) without running hooks or commands a
  repository's own `.git/config` names. Settings, hooks, MCP servers and gateways come only from your own
  `~/.rohand/config.json`; a repository has no configuration of its own.
- **Roblox Studio is yours too.** Code sent with `rohand studio run` runs with plugin permissions in your open places:
  it can change or delete anything in them, and use HTTP where the place allows it. Each edit-mode run is one undo
  step in Studio. Publishing is not done by the plugin; a run could still call any API a plugin may call.
- **The Studio bridge is local.** It listens on 127.0.0.1 only and answers only requests whose Host header names it
  (against DNS rebinding). Running code needs the token in `~/.rohand/studio/token` (owner-only); the plugin's
  endpoints need a custom header that a web page cannot send to another origin without a preflight the bridge never
  grants. Any program running as you can read the token, as it can everything else of yours.
- **Your environment is passed on.** Commands inherit your environment variables, API keys among them, unless
  `shell_environment_policy` leaves them out ([config.md](config.md#commands-trust-and-hooks)).
- **Undo is a convenience, not a backup.** `/undo` restores files in the working directory from per-turn snapshots.
  Ignored files, files over 1 MB, dependency folders, anything outside the working directory, anything sent over the
  network and anything changed in Studio are not covered.
- **Local files.** API keys are stored in `~/.rohand/auth.json` (mode 0600); commands run as you, so they can read it.
  Sessions in `~/.rohand/sessions/` are plain text and contain everything the model saw, including any secret a
  command printed. The call trace in `~/.rohand/trace/` keeps every request as sent.
- **MCP servers, hooks and gateways are yours.** They come from your own `~/.rohand/config.json`, never from a
  repository, and run (or are reached) with your permissions and your keys.
- **No telemetry.** RoHand sends nothing about you anywhere. Its only network requests are to the model service you
  configure, the MCP servers you add, the model list (`rohand models`, `rohand check`) and Studio on localhost.
- **Safety refusals stop the turn.** When a provider's safety classifier stops a response, nothing from it is kept or
  run, and the request is not retried on another model.

To report a vulnerability, see [SECURITY.md](../SECURITY.md).
