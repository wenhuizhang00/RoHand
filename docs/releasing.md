# Releasing RoHand

## Required checks

A release is cut from a commit whose [CI](ci.md) is green on Linux, macOS and the minimum Rust version; never from
an unrelated green revision of `main`. The checks use scripted fake model providers and need no credentials.

## Steps

1. Set the version in `Cargo.toml`: it is the only place. `rohand --version`, the version the Studio plugin reports
   and the one `rohand doctor` compares the installed plugin against all come from it.
2. In `CHANGELOG.md`, move the entries under `[Unreleased]` to a section for the new version and date.
3. Write the release notes in `docs/releases/<version>.md`: the highlights, and how to upgrade.
4. Commit, wait for CI on that commit, then tag it and push the tag:

   ```sh
   git tag v0.3.0 && git push origin v0.3.0
   ```

5. Create the GitHub release from the tag with the release notes.

## What users do

- An installation made with `install.sh` or `cargo install --git` upgrades with `rohand update` (or by running
  `install.sh` again). A specific release: `cargo install --locked --force --git https://github.com/wenhuizhang00/RoHand --tag v0.3.0`.
- A source checkout: `git pull && cargo build --release`.
- After an upgrade, `rohand studio install` refreshes the Studio plugin (`rohand doctor` says when it is from another
  version), and Studio is restarted.

## Platform targets

The CLI runs on macOS and Linux, including Linux under WSL2. Roblox Studio runs on macOS and Windows; the Studio
bridge works wherever Studio and RoHand share `localhost`.
