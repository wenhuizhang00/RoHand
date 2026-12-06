# Roblox

RoHand reaches Roblox through commands of its own binary, which the model runs from its one `bash` tool like any other
command. The prompt names them in one sentence; `--help` on each says the rest.

| Command | What it reaches |
|---|---|
| `rohand studio run` | Luau inside a live Roblox Studio, through a companion plugin |
| `rohand rbx` | `.rbxl`, `.rbxlx`, `.rbxm` and `.rbxmx` files, without Studio |
| `rohand luau check` | Luau syntax errors in source files |

## Roblox Studio

### Setting it up

```bash
rohand studio install      # writes RoHand.rbxm into Studio's Plugins folder
```

Restart Studio (or reload plugins). The first time the plugin connects, Studio asks whether RoHand may send HTTP
requests to `localhost`: allow it (Plugins > Manage Plugins changes the answer later). A **RoHand** button under the
Plugins tab turns the connection off and on; it is on by default. `rohand studio status` lists the connected Studios.

The plugin folder is `~/Documents/Roblox/Plugins` on macOS and `%LOCALAPPDATA%\Roblox\Plugins` on Windows; elsewhere
pass `--dir` (for example the Windows folder seen from WSL: `--dir /mnt/c/Users/<you>/AppData/Local/Roblox/Plugins`).
`rohand doctor` says whether the installed plugin matches this version and port; reinstall after an upgrade.

### Running code

```bash
rohand studio run 'return #workspace:GetDescendants()'
rohand studio run -f scripts/build_obby.luau --timeout 120
echo 'print(game.Players.MaxPlayers)' | rohand studio run -
```

The output is what the code printed (`warn` lines start with `[warn] `), then `=> ` and its return values described
(an Instance by its full name and class, a table by its contents, a string quoted). An error prints `error: ` and the
message with a traceback. The exit status is 0 when the code ran, 1 when it raised an error, and 2 when it did not run
(Studio not connected, a timeout).

- The code runs with plugin permissions: it can read and change the whole place, and use `plugin` and
  `ChangeHistoryService`. It is your Studio; there is no sandbox.
- In edit mode each run is **one undo step**: Ctrl+Z in Studio takes back everything a run changed.
- What the code prints also shows in Studio's Output window, prefixed `[RoHand]`, so you can watch.
- `--timeout` (default 30 seconds) stops code that yields for too long; code that never yields is stopped by Studio's
  own script timeout.
- `--wait` (default 10 seconds) is how long to wait for a Studio to connect and take the code.

### Playtests

During a playtest the plugin runs in each data model: the edit one, the server and the client. `--context` picks one:

```bash
rohand studio run --context server 'return #game.Players:GetPlayers()'
rohand studio run --context client 'return workspace.CurrentCamera.CFrame'
```

Asking for `server` when no playtest is running says so, and how to start one (F5, or F8 for the server only).

### Several Studios

With more than one place open, `--place NAME` sends the code to the Studio whose place name contains `NAME`;
otherwise the first one to ask takes it.

### The bridge

`rohand studio run` talks to a small bridge on `127.0.0.1:44877`, which the plugin long-polls for code. The bridge
starts by itself in the background when a session or a command needs it, detached from the command that started it,
and exits after 30 minutes in which nothing used it. `rohand studio stop` stops it; `rohand studio serve` runs it in
the foreground. Its log is `~/.rohand/studio/bridge.log`.

- The port is `studio_port` in your settings, or `ROHAND_STUDIO_PORT`. The plugin is built for one port: reinstall it
  after changing the port.
- Running code needs the token in `~/.rohand/studio/token` (created once, owner-only). The plugin's own requests carry
  a header a web page cannot send to another origin, and every request must name the bridge in its Host header, so a
  web page you visit cannot reach your Studio through it.

### When it does not connect

- `rohand studio status` says what the bridge sees. "No Studio is connected": is Studio open, the RoHand button on,
  and HTTP to localhost allowed for the plugin?
- `rohand doctor` checks the plugin's version and port.
- If another program uses port 44877, set another `studio_port` and reinstall the plugin.

## Place and model files

```bash
rohand rbx tree game.rbxl --depth 3            # the instance tree, script line counts included
rohand rbx tree game.rbxl --root Workspace.Map
rohand rbx props game.rbxl Workspace.Baseplate # properties (enum values by name) and children
rohand rbx scripts game.rbxl                   # every Script, LocalScript and ModuleScript
rohand rbx cat game.rbxl ServerScriptService.Main
rohand rbx find game.rbxl --class RemoteEvent --name 'Spawn*'
rohand rbx extract game.rbxl src               # every script as a file, laid out like the tree
rohand rbx set-source game.rbxl ServerScriptService/Main --from main.server.luau [--out edited.rbxl]
```

A path is a list of names separated by `.`, or by `/` when a name has a dot in it; a leading `game` is optional. The
format is read from the file's first bytes, and a file is written back in the format it was read in (or the one
`--out`'s extension names). Writing goes through rbx-dom, which carries every property it knows; keep place files in
version control before editing them this way.

`extract` names files the way Rojo does: `.server.luau` for a Script, `.client.luau` for a LocalScript, `.luau` for a
ModuleScript.

## Luau

```bash
rohand luau check src tests                  # directories are searched for .lua and .luau files
```

Errors are printed as `path:line:column: message`, then a count; the exit status is 1 when there is any. Folders of
other people's code (`Packages`, `DevPackages`, `node_modules`) and hidden ones are skipped. This is a syntax check;
for linting and types, the model can run Selene or luau-lsp where they are installed.

## What a session is told

When the working directory has anything Roblox in it, the first message carries a section like this:

```
<roblox>
Rojo project /Users/me/obby/default.project.json (name "Obby"):
  ReplicatedStorage.Shared <- src/shared
  ServerScriptService.Server <- src/server
  StarterPlayer.StarterPlayerScripts.Client <- src/client
Project files: wally.toml (Wally packages), selene.toml (Selene lint settings), stylua.toml (StyLua settings)
Roblox tools on PATH: rojo, selene, stylua, wally
Roblox Studio is connected: Obby (edit). `rohand studio status` lists it again.
</roblox>
```

## Other Roblox tools

The model uses whatever is installed (Rojo, Lune, Selene, StyLua, Wally) and can install what is missing. MCP servers
are reached the same way as everything else: for example a Studio MCP server added with
`rohand mcp add studio -- /path/to/server --stdio` is listed with `rohand mcp tools studio` and called with
`rohand mcp call studio <tool> '<JSON>'`.

An `AGENTS.md` at the root of a Roblox repository (`/init` writes one) is where to say how the project is built,
served and tested: the Rojo project to serve, how tests run in Studio, which lints must pass.
