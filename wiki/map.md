---
sources:
  - xtask/src/layers.rs@cda8257
  - xtask/src/main.rs@cda8257
  - crates/caladrius-nca/Cargo.toml@cda8257
  - crates/caladrius-nca/src/lib.rs@cda8257
  - crates/caladrius-models/Cargo.toml@cda8257
  - crates/caladrius-models/src/lib.rs@cda8257
  - crates/caladrius-fit/Cargo.toml@cda8257
  - crates/caladrius-fit/src/lib.rs@cda8257
  - crates/caladrius-project/Cargo.toml@cda8257
  - crates/caladrius-project/src/lib.rs@cda8257
  - crates/caladrius-engine/Cargo.toml@cda8257
  - crates/caladrius-engine/src/lib.rs@cda8257
  - crates/caladrius-ui/Cargo.toml@cda8257
  - crates/caladrius-ui/src/lib.rs@cda8257
  - crates/caladrius-testkit/Cargo.toml@cda8257
  - crates/caladrius-testkit/src/lib.rs@cda8257
  - crates/caladrius-digest/Cargo.toml@cda8257
  - crates/caladrius-digest/src/lib.rs@cda8257
  - apps/caladrius/Cargo.toml@cda8257
  - apps/caladrius/src/main.rs@cda8257
  - apps/caladrius-cli/Cargo.toml@cda8257
  - apps/caladrius-cli/src/lib.rs@cda8257
  - apps/caladrius-mcp/Cargo.toml@cda8257
  - apps/caladrius-mcp/src/lib.rs@cda8257
  - apps/caladrius-web/Cargo.toml@cda8257
  - apps/caladrius-web/src/main.rs@cda8257
  - xtask/Cargo.toml@cda8257
ticket: 192
commit: cda8257
---

# Map of the code

Layers come from `LAYER_TABLE` in `xtask/src/layers.rs`. A crate may depend on its own layer or a lower one. The order is L0 < L1 < L2 < L3 < test < app. A test crate may be a dev-dependency only. Only L3 and the apps may use egui, eframe, winit or wgpu. L0 to L3 compile for wasm32.

## Crates (`crates/`)

- `caladrius-nca`, L0. Non-compartmental analysis: AUC rules, λz, extrapolation, AUMC, MRT, CL/F, Vz/F, Vss. Behaviour: `specs/nca.md`. Parameters are read by their PKNCA names.
- `caladrius-models`, L0. Closed-form model solutions: bolus, infusion, first- and zero-order absorption, lag time. The manifest says so. The `lib.rs` comment names `pk1.*` and `pk2.*`; the code also holds `pk3.*` (see `wiki/state.md`) and dosing regimens. Behaviour: `specs/models.md`.
- `caladrius-fit`, L0. Weighted least-squares fitting with diagnostics. Behaviour: `specs/fit.md`. The manifest and `lib.rs` comment name only this. The source tree also holds the maximum-likelihood fit (`ml.rs`), progress and cancel (`stepper.rs`), and the population fit (`pop/`, `specs/population.md`).
- `caladrius-project`, L1. The project model: worksheets, workflow objects, results, as serializable data. No file access, no clock, no numerical code.
- `caladrius-engine`, L2. The command registry, history and export. Every action is a command with a stable id and JSON parameters. UI, CLI and MCP all go through `Engine::execute`. Each history entry carries a seal, so a saved project can be replayed (`project.replay`). No file access, no clock.
- `caladrius-ui`, L3. The egui interface. It talks to the engine through commands only, holds no numerical code and reads no file. It includes theme tokens, plots, the population page.
- `caladrius-testkit`, test. Oracles, tolerances and table comparison; never shipped. The tolerances of `AGENTS.md` section 5 are defined once in its `tolerance` module. It also holds loaders for each oracle family and naive second implementations.
- `caladrius-digest`, test. A fixed workload through the engine and a SHA-256 of the canonical results, natively and in WebAssembly. No file access, no clock.

## Apps (`apps/`)

All four are layer app.

- `caladrius`: the desktop application, a window around `caladrius-ui`. It reads files (dialog, command-line path, drop) and hands the bytes to the interface.
- `caladrius-cli`: the command line. It reads arguments and files, calls `Engine::execute` and prints the answer. Failures are one line on stderr and exit code 1.
- `caladrius-mcp`: an MCP server over stdin and stdout. One tool per command; `nca.run` becomes `nca_run`. Results carry the seal in `_meta`. Apothicaire calls it.
- `caladrius-web`: the browser application, `caladrius-ui` compiled to WebAssembly and drawn by eframe on a WebGL canvas. `cargo xtask web` builds the page.

## Tool (`xtask/`)

`xtask`, layer tool. Developer tasks, run as `cargo xtask <task>`. Tasks, from `xtask/src/main.rs`:

- `layers`: print the layer table and check the dependency rules.
- `lint`: check the mechanical rules of `AGENTS.md` (names, the private folder, deny lints, tolerances, board, indexing denied in the numerical crates). One finding per line, exit 1 on any. Exceptions are in `xtask/lint_allow.toml`.
- `wasm`: `cargo check` the L0 to L3 crates for wasm32-unknown-unknown.
- `web`: build the browser application into `target/web-page` (`--out DIR` elsewhere). Needs wasm-bindgen-cli at the version of `Cargo.lock`.
- `conformance`: run the engine on every oracle case and write `docs/conformance.md`.
- `review`: check the figures of `docs/validation.md` and the specs against the files that own them, and that the README states no figure. `--strict` also fails on a note. It writes nothing.
- `digest`: run a fixed workload through the engine and print one SHA-256. `--wasm` runs it in the browser build under Node; `--dump FILE` keeps the text; `--diff LEFT RIGHT` compares two dumps.
- `help`: show the usage.

The layer table has the same 13 members as the workspace: 8 crates, 4 apps and `xtask`.
