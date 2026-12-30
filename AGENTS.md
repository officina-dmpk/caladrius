# AGENTS.md: rules for every agent

Project name: **Caladrius** (crates are prefixed `caladrius-`; the bare name is reserved for the desktop application). The name, the code, the docs and the UI never contain "Phoenix", "WinNonlin" or "Certara", except the trademark notice in the README and the vendor-export guard (`.gitignore`, `cargo xtask lint`).

Caladrius is an open-source pharmacokinetic analysis application written in **Rust only**: non-compartmental analysis (NCA), compartmental models, individual and population fitting, plots. The UI is native egui (eframe on wgpu), and the same code compiles to WebAssembly. **egui is the only UI: no Leptos, Tauri, Electron or webview, and no work on the old branches that used them.** License: MIT OR Apache-2.0. It is also the calculation layer of **Apothicaire**, a local DMPK agent in its own repository: every command is callable by a machine (CLI, MCP server) with the same semantics as from the UI.

This file is for any coding agent, whatever the tool. It holds lasting rules only: no project state, no figure, no plan. Open points are in `wiki/open.md`, behaviour is in `specs/`, and what is verified is in `docs/validation.md`. Read those when the task needs them, not by default.

## 1. Scope

In scope: data worksheet (CSV import), NCA, XY plots, one-, two- and three-compartment models, individual fitting (weighted least squares, maximum likelihood), population fitting (FO, FOCE, FOCE with interaction, SAEM) and its diagnostics, export, the CLI and the MCP server. Planned: population simulation, then user-written models (ODEs).

Out of scope: bioequivalence, IVIVC, any other population estimator. Do not start an out-of-scope or planned item unless it is explicitly requested, not even "to prepare".

## 2. What needs an explicit agreement first

- Merging into `main`, releases, and anything published outside this repository.
- A change of a default that changes results, a change of scope.
- A looser tolerance (section 5 says what it must bring).
- Any paid service or billed API, and any dependency under a commercial license.
- Deleting files outside the repository, or installing software outside package managers (cargo, rustup, R).

For the rest, decide, and say what you decided in the pull request.

## 3. Golden rules

1. **Clean room.** We specify behaviour from public sources, never from a commercial product's code or screens. Allowed sources: textbooks (Gabrielsson & Weiner, Gibaldi & Perrier), papers, the `PKNCA` documentation, and other open tools. Forbidden: a commercial product's documentation, exports or screenshots, its install folder, decompiling, and copying code, icons, help text or wording. Every third-party asset has its license and a row in `ATTRIBUTION.md` in the same commit.
2. **Tests are the gate.** No change without a test. A number outside tolerance fails the test. Conformance floors only go up.
3. **Engine first.** Everything is drivable without a window, from tests and the CLI. The UI is one client.
4. **Everything is a command.** Each user-visible action has a stable id (`nca.run`, `fit.run`, `plot.xy`, `data.import`…) and serializable parameters (serde). Menus, shortcuts, CLI, the MCP server and agents call the same command.
5. **Nothing baked into the core.** Units, route of administration, number of compartments, weighting, number of subjects, AUC rule: these are data, not assumptions, even if v1 exposes only part of them.
6. **Never crash.** Outside tests: no `unwrap()`, `expect()`, `panic!`, `todo!`, `unreachable!`, no `[i]` indexing on input-derived data (denied by `cargo xtask lint` through `clippy::indexing_slicing` in the numerical crates (math, nca, models, fit, project), library targets; checked in review elsewhere), no `unsafe`. Every crate starts with `#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::todo, clippy::unreachable)]`. NaN, zero or negative concentrations, values below the limit of quantification, duplicated or unsorted times, non-estimable λz, singular matrix, non-convergence: each gives a readable error and a regression test.
7. **Thin, data-driven UI.** UI state is serializable. Colours, radii and spacing come from a theme token file (light and dark), never hard-coded.
8. **Look at what you draw.** Every UI change is rendered offscreen to PNG (`cargo run -p caladrius-ui --example snapshot`) and looked at before delivery.
9. **Never break wasm.** Layers L0 to L3 compile for `wasm32-unknown-unknown`. Platform-only code (files, threads, processes) is gated behind `cfg` and lives in `apps/`. `cargo xtask wasm` is a gate.
10. **Same numbers on every machine.** The desktop application, the command line, the MCP server and the page in the browser are one engine, and what `Engine::execute` returns must not depend on where it runs. The standard library's `exp`, `ln`, `powf`, `powi`, `sin`... call the platform's maths library and are not rounded alike on Windows, Linux, macOS and WebAssembly. In the numerical crates, the engine and `xtask`, `clippy.toml` bans them (`disallowed-methods`) and the code calls `caladrius-math` (`caladrius_math::exp(x)`), pure Rust adapted from `libm` 0.2.16 and tested to return the same bits; `abs`, sums, products and quotients are rounded the same everywhere and stay (`sqrt` and `floor` are too, and go through `caladrius-math` only so that one crate holds the elementary functions). `caladrius-ui` and `caladrius-testkit` opt out in their crate root, with the reason. `cargo xtask digest` runs a fixed workload through the engine and prints one SHA-256 of the answers; CI runs it on Linux, Windows, macOS and in WebAssembly under Node, and fails on any difference. A change in `caladrius-math` that changes a result changes the digest: make it on purpose, with `docs/conformance.md` regenerated. Known gaps, listed rather than fixed: `min`, `max` and `clamp` may return either zero when they meet +0 and -0 (only the sign of a zero can differ, and the digest tells them apart), and `usize` is 32 bits on wasm32 (an option above 4 294 967 295 is refused with another message there). The answer of every command is sealed (`caladrius-engine`, `seal`: the SHA-256 of the command, its parameters and its answer) and `project.replay` runs a saved history again against its seals (`docs/reproducibility.md`), so an answer is a function of the parameters and of the project alone: no clock, no random number except a stream drawn from a seed that is one of the parameters, by a generator written in the engine and specified in `specs/`, no path and no fact about the machine in it (a time or a version goes beside the seal, never in it). Changing what is hashed changes every seal: bump `seal::FORMAT` (a seal of another format is not recomputed) and say so in the pull request.

## 4. Repository map and layers

```text
crates/
  caladrius-math     L0  elementary functions (exp, log, pow...) adapted from libm 0.2.16, same bits as tested against it; double-double
  caladrius-nca      L0  AUC (linear, log-linear, mixed), λz, t½, extrapolation, AUMC, MRT, CL/F, Vz/F, Vss
  caladrius-models   L0  closed-form solutions: 1, 2 and 3 compartments, bolus, infusion, zero- and first-order absorption, tlag
  caladrius-fit      L0  weighted least squares (1, 1/y, 1/y², 1/ŷ, 1/ŷ²): estimates with SE, CV% and intervals, secondary
                         parameters, diagnostics (sums of squares, S, DF, AIC, SBC), matrices, eigenvalues, condition numbers,
                         partial derivatives, predicted data, minimization trace; population fitting (FOCE with
                         interaction, SAEM), its diagnostics, population simulation
  caladrius-project  L1  project model: worksheets, workflow objects, results (pure data, serde)
  caladrius-engine   L2  command registry, history, seals, replay, export
  caladrius-ui       L3  egui interface
  caladrius-testkit      oracles, tolerances, table comparison
  caladrius-digest       a fixed workload through the engine, canonical text and SHA-256 of the answers (cargo xtask digest)
apps/
  caladrius          desktop application
  caladrius-cli      the same without a window
  caladrius-mcp      MCP server exposing the command registry to agents (Apothicaire)
  caladrius-web      the same interface in a browser page (WebAssembly)
xtask/               layers | lint | review | wasm | web | conformance | digest
specs/               behaviour and UX specifications, written by us
oracle/              public data and expected results (versioned)
private/             unused; vendor exports and screenshots are ignored and rejected by lint
docs/                user documentation, validation report, generated conformance table
wiki/                map of the code and of the specs, open points (wiki/open.md)
```

A crate depends only on lower layers. Nothing below `caladrius-ui` knows egui, eframe or winit. `cargo xtask layers` checks this; every new crate is registered there.

Build the binary Apothicaire starts with `cargo build --release -p caladrius-mcp --target-dir target/agent-apothicaire`.

## 5. Oracle and tolerances

Expected values never come from the engine under test. Two sources, in this order:

1. **Public, in `oracle/`**: free datasets with results from versioned R scripts (`PKNCA`, `nls`, `nlme` and other open tools), and textbook examples with the page reference. Never a commercial program.
2. **Independent computation**: a second, naive implementation in `caladrius-testkit`, never the same function tested against itself.

Tolerances are defined once, in `caladrius-testkit`, each with its reason, and never loosened inside a test:

- NCA against PKNCA: relative error ≤ 1e-6.
- Fitting: parameters within 1e-4 relative, weighted sum of squares within 1e-6 relative.
- Models, maximum likelihood and population fitting: the constants of `tolerance.rs`, `ml.rs` and `pop.rs` in the testkit.

A tolerance is a technical statement, not a preference. It is set from three things, written next to the constant: the error measured on a converged engine, the precision of the reference itself, and what open tools and published comparisons use for the same quantity (`docs/validation.md`, section 2.3). It is never set, or loosened, because a test fails. Loosening one takes its own pull request with these three items.

A gap beyond tolerance is a bug or a method difference to document in `specs/differences.md`, never a tolerance to widen. If a test looks wrong, say so; do not bend the test or the engine to make it pass. `docs/conformance.md` is generated by `cargo xtask conformance`: never edit it by hand. The README states no measured figure; it links to the file that owns it.

## 6. Sources of a specification

The conventions that change a number (λz point selection, the trapezoid rule, values below the limit of quantification, zero times, extrapolation, weights, the fit's stopping rule) come from textbooks, papers, PKNCA and other open tools. `specs/` states them in our own words and formulas and cites each source. A change of behaviour changes the spec in the same pull request.

Every rule carries a status: `confirmed by oracle`, `documented, untested` or `assumed`. An `assumed` rule is never presented as settled.

The default fit is the exact minimum (closed-form derivatives, relative decrease 1e-10), D-04 in `specs/differences.md`. The preset `reference_conventions` keeps another set of iteration settings; it is not a claim about any other program. Another optimizer may exist as an option, never as a silent replacement.

## 7. UI

One project, a worksheet, an analysis read from top to bottom, and plots: few clicks, sensible defaults, live preview, readable errors. Standard domain vocabulary (NCA, AUC, λz, Cmax…) is free to use. The interface follows `specs/ux.md` and the theme tokens.

- Click points on the curve to choose the λz range. The predicted curve updates live while initial estimates change. One screen from data to results for NCA. Every error says what to fix.
- One "New analysis" button and a command palette. One page, top to bottom (data, model, dose, initial estimates, options), with the plot always visible.
- A summary first (parameters with precision, fit plot, residuals, goodness of fit), details on demand. Flag a poor fit (a large CV%, an interval crossing zero) and say what to check.
- Check dose, concentration and time units together and warn before running. Pick a model by route and number of compartments, with the diagram and equation shown.
- Name objects from their content and show stale results after an input change. Later: readable equations with named parameters and immediate error messages.

## 8. How to work

- **One branch, one pull request per change**, opened as a draft. Never push to `main`. The pull request says what changed, why, what was run with its result, and what was skipped or fails.
- **No board, no roles, no task cards.** The git history and the pull requests are the record. Do not add plan, log or status files. An open point that outlives the pull request goes in `wiki/open.md`, and its line is deleted once settled.
- **Review of numbers.** A change in `caladrius-math`, `caladrius-nca`, `caladrius-models` or `caladrius-fit` is reviewed before merging by a person, a session or a tool that did not write it. Look first for panic paths, loosened tolerances, tests that cannot fail, machine-dependent numbers, copied material, and claims beyond the evidence.
- **Small and focused.** No rewrite "while we're at it". After three failed attempts at the same problem, stop and report the diagnosis.
- **Report faithfully.** A skipped or failing test is named, with its reason. A figure comes with its denominator.
- **Old identifiers.** `T-xxx` and `Q-xxx` in code, specs and docs point to a board removed in December 2026. Read them with `git show 816a109:board/tasks/T-xxx.md` or `git show 816a109:board/QUESTIONS.md`. Do not create new ones.

### Start and end of a session

Several agents, from several vendors and on several machines, work on this repository. GitHub is the only reference: work that is not pushed does not exist for the others.

At the start:

- `git fetch --prune origin`, then `git status`. Changes or commits you did not make belong to someone else: do not discard them, do not mix them with yours, and report them.
- Read the open pull requests. If one already covers the task, continue on its branch when asked to, or say so; do not start a second version.
- Otherwise start a new branch from an up-to-date `origin/main`, never from another agent's branch or an old local one.
- Name it `<agent>/<topic>`: `claude/...`, `gemini/...`, `gpt/...`. If your tool imposes a name, keep that one.
- One clone per machine. For two tasks at once, use `git worktree`, not a second clone.

At the end, even if the work is unfinished:

- Commit and push the branch, and open its draft pull request, or update it with what is left to do. Leave nothing only on the machine: no unpushed commit, no stash, no uncommitted file.
- If you cannot push, say so first in your last message, with the folder and the branch.
- Once the pull request is merged, delete your local branch and worktree (GitHub deletes the remote branch). Delete a branch that is not merged, or not yours, only when the owner asks.

## 9. Before you finish

Run what CI runs (`.github/workflows/ci.yml`) for what you touched:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p <crates you touched>
cargo xtask layers && cargo xtask lint && cargo xtask review
cargo xtask wasm          # if L0 to L3 changed
cargo xtask conformance   # if a number changed; commit docs/conformance.md
cargo xtask digest        # if the arithmetic of a result changed; CI compares it across platforms
```
