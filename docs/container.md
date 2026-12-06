# Running RoHand in a container

RoHand has no sandbox: the model's commands run with your permissions (see the [security model](security.md)). When
you work on a repository you do not trust, or want a task to run unattended, put the boundary around RoHand itself. A
container that sees only your project and a home of its own is the simplest way.

What this gives you: commands can change the project folder you mount and nothing else on your machine. They cannot
read your home directory, SSH keys, cloud credentials or other repositories. What it does not: the container still
reaches the network (it has to, to reach the model), and whatever the model writes into the folder is there when you
open it on your machine (review it, including `.git/hooks` and `.git/config`, before running it outside).

Roblox Studio does not run in a Linux container, so `rohand studio` is not available there; `rohand rbx`, `rohand luau`
and the tools you install (Rojo, Lune, Selene, StyLua) are.

## The image

Save this as `Dockerfile` in an empty folder:

```dockerfile
FROM rust:1-slim AS build
RUN apt-get update && apt-get install -y --no-install-recommends git cmake clang pkg-config \
 && rm -rf /var/lib/apt/lists/*
# --build-arg ROHAND_GIT=<URL> builds another copy
ARG ROHAND_GIT=https://github.com/wenhuizhang00/RoHand
RUN cargo install --locked --git "$ROHAND_GIT" --root /opt/rohand

FROM debian:stable-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends bash git curl ca-certificates python3 \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /opt/rohand/bin/rohand /usr/local/bin/rohand
# RoHand's own home (keys, sessions, settings) lives in a volume, not in your home directory.
ENV ROHAND_HOME=/rohand-home
RUN mkdir -p /rohand-home /work && chmod 777 /rohand-home /work
WORKDIR /work
ENTRYPOINT ["rohand"]
```

Add what your projects need to build and test to the second `apt-get install` line (or install Rojo, Selene and
StyLua there), so the model does not have to install them on every run.

```bash
docker build -t rohand .
```

## Using it

Pass the API key from your environment; everything after the image name goes to `rohand`:

```bash
docker run --rm -it -v "$PWD":/work -v rohand-home:/rohand-home -e OPENAI_API_KEY rohand            # a session
docker run --rm -it -v "$PWD":/work -v rohand-home:/rohand-home -e OPENAI_API_KEY rohand -c         # continue it
docker run --rm -v "$PWD":/work -v rohand-home:/rohand-home -e OPENAI_API_KEY rohand -p "fix the failing test"
```

Use `-e ANTHROPIC_API_KEY` and `--provider anthropic` for Claude, or the variable your gateway uses. Sessions, the
folder's trust answer and `/undo` snapshots stay in the `rohand-home` volume between runs.

- **File ownership (Linux).** The container runs as root, so files it creates in the project belong to root. Add
  `--user "$(id -u):$(id -g)"` to run as you, and use it on every run with that volume.
- **Committing and pushing.** The container has no SSH keys or git credentials, so the model can commit but not push.
  Push from your machine after reading what it did.
- **Do not mount** your home directory, `~/.ssh`, `/var/run/docker.sock` or an SSH agent socket into the container:
  each of them hands back what the container takes away.
