# Security

**Please do not report security vulnerabilities through public GitHub issues.**

Report them privately through GitHub's
[private vulnerability reporting](https://github.com/wenhuizhang00/RoHand/security/advisories/new) for this
repository: what you found, how to reproduce it, and what it lets someone do. You will get an answer there, and a fix
is released before the details are made public.

## What counts as a vulnerability in RoHand

RoHand has no sandbox: the model's commands run with the permissions of the person who started it, its Luau runs in
their open Studio places with plugin permissions, and nothing asks before either runs (see the
[security model](docs/security.md)). The following are by design and out of scope:

- anything a command the model runs does, including reading, changing or sending any file the account can reach;
- anything Luau sent with `rohand studio run` does in the open places;
- the model being steered by hostile content (prompt injection) into running such a command;
- what an MCP server, hook or gateway the person configured does.

In scope, for example:

- RoHand itself running code from a folder before the model runs a command there, such as a command named in a
  repository's `.git/config`, or a hook, setting, gateway or MCP server taken from a repository;
- `AGENTS.md`, `CLAUDE.md`, project skills or project commands from a folder the person has not trusted reaching the
  model;
- a request to the Studio bridge that runs code without the token, or that is answered for another Host or origin;
- credentials or tokens written to a log, transcript, trace or export by RoHand itself;
- `~/.rohand/auth.json` or `~/.rohand/studio/token` created readable by other users.
