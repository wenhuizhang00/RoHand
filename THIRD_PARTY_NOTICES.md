# Third-Party Notices

RoHand incorporates or derives from the following open-source works, whose licenses and notices are reproduced below.
The Rust crates it depends on are built from crates.io and governed by their own licenses (see `Cargo.lock` and each
crate's license).

---

## 1. Freehand (`microsoft/FreeHand`)

- **Used in:** the whole harness. `src/prompt.md` (the runtime prompt, adapted for Roblox), the bash tool's
  description (`src/providers/mod.rs`), and the runtime's behaviour as rewritten in Rust: the agent loop, transcript
  adoption and revert, the status line, providers and transcript conversion (`src/agent.rs`, `src/providers/`), the
  call trace (`src/trace.rs`), sessions, trust, skills and the first message's context (`src/session.rs`), snapshots
  for undo (`src/snapshots.rs`), hooks (`src/hooks.rs`), the MCP client (`src/mcp.rs`), message commands
  (`src/usercommands.rs`), progress updates (`src/progress.rs`), image inputs (`src/inputs.rs`), export, stats, the
  price table, and documentation adapted in `docs/`.
- **Source:** https://github.com/microsoft/FreeHand
- **Changes:** Rewritten in Rust; Roblox Studio, place-file and Luau commands added; the web and desktop interfaces,
  the ChatGPT sign-in and several provider presets are not included.
- **License:** MIT License

```text
MIT License

Copyright (c) Microsoft Corporation.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

---

## 2. pi-mono (`@earendil-works/pi-coding-agent`, `@earendil-works/pi-ai`), through Freehand

- **Used in:** `src/compaction.rs` (optional automatic context compaction, off by default)
- **Source:** https://github.com/badlogic/pi-mono — `packages/coding-agent/src/core/compaction/compaction.ts`,
  `packages/coding-agent/src/core/compaction/utils.ts`, `packages/coding-agent/src/core/messages.ts` and
  `packages/ai/src/utils/overflow.ts`, as adapted in Freehand's `runtime/compaction.py`
- **Changes:** Rewritten in Rust for RoHand's provider-neutral transcript items. Derived parts include the summary
  prefix and suffix, the default reserve and keep-recent token budgets, the cut-point selection, the character-based
  token estimate, the conversation serialization and summarization prompts, and the context-overflow error patterns.
- **License:** MIT License

```text
MIT License

Copyright (c) 2026 Earendil Inc.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
