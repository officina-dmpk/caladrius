# Caladrius: notes for Claude Code

`AGENTS.md`, imported at the end of this file, is this repository's contract (scope, golden rules,
tolerances, layers, roles, board). It wins over any task that conflicts with it. The import puts it in
the context of the main session and of every subagent, so nobody needs to read it again.

**Motto: we should be more ambitious.** Ambitious in what we build and test, never in what we claim.
One session is one iteration (`AGENTS.md` section 9): its card holds the brief, the outcome, the bolder
next step (proposed to Abdou, never started on its own) and the learning page line (a link, or `none`).

- **One agent.** In a cloud session you are the only agent: the roles of `AGENTS.md` section 8 and
  `.claude/agents/*.md` say how work is split, they are not subagents to start. Keep the separations
  that matter: whoever writes an oracle test does not write the code under test, and a change in
  `caladrius-math`, `caladrius-nca`, `caladrius-models` or `caladrius-fit` gets an independent review before it is done.
- **Board.** `board/RESUME.md`, `board/INDEX.md`, `board/tasks/T-xxx.md`, `board/LOG.md`,
  `board/QUESTIONS.md`. One card per task; the commit message starts with the task id. Q-013 covers
  pushes of this repository (`AGENTS.md` section 11).
- **Paths.** The board and `RESUME.md` use the PC layout: `..\agent` is the apothicaire repository,
  `..\optchat` is optchat, `..\` is the officina umbrella. In a cloud session the repositories sit
  side by side under their own names.
- **Vendor exports and screenshots** are git-ignored and rejected by `cargo xtask lint`
  (`vendor-export`). Nothing from them goes into a versioned file or a commit message.
- **Toolchain** pinned by `rust-toolchain.toml` (1.99.1, clippy, rustfmt, wasm32); `rustup toolchain
  install` installs it.

Before finishing, run what CI runs (`.github/workflows/ci.yml`) for what you touched:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace          # or -p <crate>
cargo xtask layers && cargo xtask lint && cargo xtask review && cargo xtask wasm
cargo xtask conformance && git diff --exit-code docs/conformance.md   # generated, never edited by hand
```

The binary Apothicaire starts: `cargo build --release -p caladrius-mcp --target-dir target/agent-apothicaire`.

@AGENTS.md
