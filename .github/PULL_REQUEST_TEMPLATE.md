## Linked issue

<!-- Fixes #<number>, or note briefly why this small fix does not need a prior issue. -->

## What changed (Before / After)

<!-- Describe in a few short sentences of your own words:
- Before: what happens today?
- After: what changes for the user? -->

## Visual proof (terminal display / Studio plugin / export changes)

<!-- Attach a before/after terminal snippet, screenshot, or short recording. Write "N/A" for changes nobody sees. -->

## How you verified it

<!-- Tests you added or ran, plus any manual verification you performed (for the plugin: in which Studio). -->

## AI disclosure & checklist

- [ ] AI disclosure: <!-- write "No AI used" or "AI-assisted (personally tested and verified)" -->
- [ ] `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` print nothing, and relevant tests pass
- [ ] A change in behaviour comes with a test; no test calls a real model API
- [ ] Left `CHANGELOG.md` untouched (maintainers update it at release time)
- [ ] No change to what the model sees (prompt, tool description, status line, notes, first-message context), or evidence attached
