# AGENTS.md

Project name: **Caladrius** (crates prefixed `caladrius-`; bare name is the desktop app). Versioned files never contain "Phoenix", "WinNonlin" or "Certara", except the trademark notice in `README.md` and the vendor-export guard (`.gitignore`, `cargo xtask lint`).

Open-source pharmacokinetic analysis in **Rust only** (MIT OR Apache-2.0). Native **egui** UI (eframe/wgpu) compiling to desktop and WebAssembly; also the calculation engine for agents (including **Apothicaire**) via `caladrius-mcp`.

Open issues live in `wiki/open.md`, specs in `specs/`, verification details in `docs/validation.md` — read on demand, not by default.

## 1. Engineering principles

- **Do the hard, right thing.** Reject workarounds, embrace the pain, and fix root causes. Caching, timeouts, limits, caps are a crutch until the code is fast.
- **Push to the limits of physics.** On hot paths and scale, never accept the first working result. Compute hardware limits in bandwidth, cycles, cores, or frame time, iterate hard until near them, and keep only measured gains (`--release`, bit-deterministic, `unsafe`-free). Leave cold bugfixes simple.
- **Build what is asked.** No unrequested features, drive-by refactors, or speculative abstractions "to prepare".

## 2. Explicit agreement required first

- Merging to `main`, releases, or publishing outside this repo.
- Changing a default that alters numerical results, or loosening a tolerance (section 4).
- Paid services, billed APIs, or commercial-license dependencies.

For everything else, decide autonomously and record the decision in the PR.

## 3. Architecture & invariants

1. **Layers & wasm32.** `L0` (numerical) → `L1` (project data) → `L2` (engine/commands) → `L3` (egui UI) → `app`, plus `test`/`tool`. Depend only on same or lower layer; nothing below `L3` uses `egui`/`eframe`/`winit`/`wgpu`. `L0`–`L3` compile for `wasm32-unknown-unknown` (platform I/O/threads live behind `cfg` in `apps/`). Truth: `Cargo.toml` + `xtask/src/layers.rs`.
2. **Engine first, command-driven.** Every user-visible action is a serde command with a stable id executed via `Engine::execute`. UI, CLI, MCP and tests share the same engine. Keep units, routes, models, weightings and rules data-driven.
3. **Never crash, no `unsafe`.** Outside tests: no `unwrap`, `expect`, `panic!`, `todo!`, `unreachable!`, no `unsafe`, no `[i]` indexing on input-derived data (`clippy::indexing_slicing` enforced on numerical lib crates by `xtask lint`). Every crate starts with `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo, clippy::unreachable)]`. Degenerate inputs (NaN, non-positive/BLQ, unsorted/duplicate times, singular matrices, non-convergence) return readable errors with regression tests.
4. **Bit-identical across platforms.** `Engine::execute` must return the same bits on Linux, Windows, macOS and `wasm32`:
   - Use `caladrius-math`, never platform `libm` (`clippy.toml` enforces).
   - No clocks, paths, machine facts, or unseeded RNG in results; stochastic algorithms take an explicit seed parameter and use deterministic PRNG and deterministic iteration/reduction order (never `HashMap` iteration order on floats).
   - Command answers are sealed (`caladrius-engine`) and replayable (`docs/reproducibility.md`). Intentional arithmetic changes require verifying `xtask digest` and regenerating `docs/conformance.md`; seal-format changes bump `seal::FORMAT` and are noted in the PR.
5. **UI invariants.** Thin, serializable `egui` layer calling engine commands only; colours, radii and spacing from theme tokens (light/dark). Render every UI change offscreen (`cargo run -p caladrius-ui --example snapshot`) and visually inspect the PNGs before delivery.
6. **IP hygiene.** Public docs of other tools (open or commercial) may inform domain conventions and design, but specs and code are written in our own words and formulas from scientific literature. Never copy code, icons, wording or screenshots, never decompile, and never commit vendor exports/workbooks (`private/` is linted). Third-party assets require license + `ATTRIBUTION.md` entry in the same commit.

Apothicaire MCP build: `cargo build --release -p caladrius-mcp --target-dir target/agent-apothicaire`.

## 4. Verification, oracles & specs

- **Tests are the gate.** Every behaviour change or bugfix ships with a test; conformance floors only go up. Never claim checks pass without running them.
- **Independent oracles only.** Expected numbers come from public scripts/datasets in `oracle/` (`PKNCA`, `nls`, `nlme`, textbooks) or an independent naive implementation in `caladrius-testkit` — never from the engine under test or commercial exports.
- **Tolerances live once in `caladrius-testkit`**, justified by converged error, reference precision, and published open-tool comparisons (`docs/validation.md` §2.3). Never widen a tolerance to pass a test: a gap is a bug or a documented difference in `specs/differences.md`. Generate `docs/conformance.md` via `cargo xtask conformance`; never edit it by hand.
- **Specs stay in sync.** Numerical conventions live in `specs/` with sources and status (`confirmed by oracle`, `documented, untested`, `assumed`). Default individual fit is the exact minimum (`specs/differences.md` D-04); other optimizers/presets are opt-in only.

## 5. Workflow & cross-agent review

Multiple agents run in parallel across sessions; GitHub is the only shared state.

- **Session start:** `git fetch --prune origin && git status` (never discard or mix foreign uncommitted changes — report them), check open PRs to avoid duplication, branch from `origin/main` as `<agent>/<topic>` (`claude/...`, `gemini/...`, `gpt/...`). Use `git worktree` for parallel local tasks.
- **Session end (even unfinished):** commit, push, and open/update a **draft PR** — leave no unpushed commits, stashes, or dirty files. Never push to `main`. If push fails, report it first with directory and branch.
- **PR contract:** state what changed, why, design decisions, before/after benchmarks (if perf), exact commands run with pass/fail results, and anything skipped or failing (figures with denominators). No status/plan files in the repo; unresolved items that outlive the PR go in `wiki/open.md` (delete once settled).
- **Cross-agent review (mandatory for `L0` numerical crates):** a different agent/session reviews before merge — explicitly audit panic/indexing paths, tolerance changes, self-validating/vacuous tests, non-deterministic math/RNG/reduction order, workarounds/caps masking root causes, and unverified claims.
- **Stuck rule:** after three failed attempts at the same failure without new signal, stop and report the diagnosis.

## 6. Checks before finishing

Run the CI checks (`.github/workflows/ci.yml`) covering your changes:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p <touched crates>                # or --workspace for cross-crate changes
cargo xtask layers && cargo xtask lint && cargo xtask review
cargo xtask wasm                              # if L0–L3 changed
cargo clippy --target wasm32-unknown-unknown -p caladrius-web -- -D warnings && cargo xtask web  # if UI/web changed
cargo xtask conformance                       # if any number changed; commit docs/conformance.md
cargo run --release -p xtask -- digest        # if result arithmetic changed (add --wasm for browser parity)
```
