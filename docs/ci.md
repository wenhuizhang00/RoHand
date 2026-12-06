# CI: fast feedback, complete checks

The entry point is [CI](../.github/workflows/ci.yml). It runs for every pull request and every push to `main`, and a
release is cut only from a commit whose CI is green ([releasing.md](releasing.md)).

```text
fmt ─► clippy (-D warnings) ─► tests      on Linux and macOS, latest stable Rust
build --locked                            on the minimum Rust version (1.89)
```

## What runs

| Check | Coverage |
| --- | --- |
| Formatting | `cargo fmt --check` against `rustfmt.toml` (120 columns) |
| Lints | `cargo clippy --all-targets --locked -- -D warnings`, on the latest stable Rust: a new lint fails the check |
| Tests | `cargo test --locked` on `ubuntu-latest` and `macos-latest`: unit tests, the loop against scripted fake model APIs, the CLI as a binary, snapshots against real git, the Studio bridge with a scripted plugin, MCP over stdio and HTTP |
| Minimum Rust | `cargo build --locked` on Rust 1.89 (`rust-version` in `Cargo.toml`), so the declared minimum stays true |

No test calls a real model API or needs credentials. The MCP stdio test uses `python3` for its fake server and is
skipped where Python is missing. CI does not retry failed tests or turn errors into warnings.

## Reproduce locally

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo test --test cli <name>          # one integration test, by name
```

## Reading a red check

Open the failed job's log and look for the first `error`.

- **Clippy, after a new Rust release.** CI uses the latest stable toolchain, so a release with new lints can fail a
  check that passed before, with no change to the code. Fix what the lint says (each message names its fix); keep
  the change to the minimum Rust version in mind, which the separate job checks.
- **A test.** Run the same test locally (`cargo test --test <file> <name>`). Tests use temporary homes
  (`ROHAND_HOME`) and ephemeral ports, so they do not depend on the machine's own RoHand setup.
- **Minimum Rust.** An API newer than 1.89 was used, or a dependency raised its own minimum; either use an older API
  or raise `rust-version` (and the README's install note) deliberately.

## Required checks

Configure branch protection to require the `test (ubuntu-latest)`, `test (macos-latest)` and
`build on the minimum Rust version` checks. Workflow files cannot change the repository's ruleset for you.
