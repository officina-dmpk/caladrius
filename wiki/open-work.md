---
sources:
  - board/INDEX.md@cda8257
  - board/tasks/T-082.md@cda8257
  - board/tasks/T-130.md@cda8257
  - board/tasks/T-139.md@cda8257
  - board/tasks/T-154.md@cda8257
  - board/tasks/T-188.md@cda8257
  - board/tasks/T-191.md@cda8257
  - board/RESUME.md@cda8257
  - crates/caladrius-ui/src/pop.rs@cda8257
  - crates/caladrius-engine/src/run.rs@cda8257
ticket: 192
commit: cda8257
---

# Open work

Every card of `board/INDEX.md` whose state is not `done`. Format: id, title, role, state. Blocked and to-review cards add their reason. The ids T-177 to T-185 of `front/int` collide with cards of `main`; these lines use `main`'s numbers only.

## Blocked

- T-082, Freeze the scorer and labels by tag before the frozen run (RT-B1), apothicaire, `blocked`. Reason: the case freeze and the tag need `bench/frozen/demo/wordings.json`, which Abdou and dsh write by hand (card thread, 2026-11-08).
- T-130, Iteration 2: the interface stack, chosen on measures, orchestrator, `blocked`. Reason: paused for population PK, then egui was kept (2026-11-16, 2026-11-21). What remains is the closing of the card.
- T-139, Iteration 3: the missing PK bricks of the engine, orchestrator, `blocked`. Reason: paused after the demo until Abdou decides what comes next (`board/RESUME.md`).

## To review

- T-154, The population estimation (BFGS on φ, two-stage start), the covariance, shrinkage and criteria, engine, `to review`. Reason: verified, but the review of 2026-11-14 asks for changes. Blocker 1 is the missing tests (T-188). Blocker 2 is POP-COV-04, no SE for the correlations of Ω. No wrong estimate. See Q-029.
- T-188, Oracle tests for the T-154 review, blocker 1, oracle, `to review`. Reason: 44 oracle tests, of which 6 fail on spec rules the engine does not meet yet (`board/RESUME.md`, written before the merge; the file `crates/caladrius-fit/tests/oracle_pop_review.rs` is now in the tree).

## Split umbrellas

- T-004, caladrius-nca (umbrella, split into T-004a/b/c), engine, `split`. T-004a, T-004b and T-004c are `done`.
- T-011, caladrius-fit (umbrella, split into T-011a/b), engine, `split`. T-011a and T-011b are `done`.

## Todo: engine, interface, oracle, reader, orchestrator

- T-176, The published `fit.run` schema says what the ML fit takes and returns (objective, error_model, error_init, information, exact_fit), engine, `todo`.
- T-191, The open findings of the ultrareview of `demo/egui-pop`, orchestrator, interface, engine, `todo`. Findings below.
- T-077, Engine: a full output schema for analysis.compare (RT-A8), interface, `todo`.
- T-079, NCA: show the area_past_tlast flag in answers and decide O-18 (RT-D7), reader and apothicaire, `todo`.
- T-080, CI: test on the demo platform, test before release, pin the Rust toolchain (RT-E9), interface, `todo`.
- T-081, docs/validation.md: write the real rule for interval bounds (RT-D6), oracle, `todo`.
- T-085, validation.md: say what is internal, tighten the independent cross-checks, require nls convergence (RT-D2), oracle, `todo`.
- T-086, Show the validated grid and its gaps under the conformance figure (RT-D3), orchestrator, `todo`.
- T-088, Show the fit tolerance in the output when the reference_conventions preset is active (RT-D5), interface, `todo`.
- T-084, Say 'never computes' in its narrow sense, and check tool-call arguments (RT-D1), orchestrator and apothicaire, `todo`.
- T-090, Demo slide: the assistant's scope (RT-E3), orchestrator, `todo`.
- T-091, Trademark check for 'Caladrius'; label in-sample figures as such (RT-E7), orchestrator, `todo`.
- T-123, Website redesign from Abdou's workbench mockup, orchestrator (officina umbrella), `todo`. Depends on iteration 1.

## Todo: apothicaire

- T-063, Gate v2: a threshold cannot be rendered where a result is expected (RT-A3), `todo`.
- T-064, Gate v2: user numbers keep their role, unit and sign (RT-A4), `todo`.
- T-065, Gate v2: drop the v1 exemptions outside a recognised PK label (RT-A5), `todo`.
- T-067, Apothicaire: flag or refuse a reference to a superseded analysis (RT-C3), `todo`.
- T-068, Apothicaire: invalidate stored references when the engine restarts (RT-C9), `todo`.
- T-069, Apothicaire: fixed seed and an exportable trace per answer (RT-E5), `todo`.
- T-073, Benchmark generator: include profiles where the half-life cannot be computed (RT-B7), `todo`.
- T-092, Gate v2: remove the false positives (unit after the reference, words, Markdown) (RT-A7), `todo`.
- T-093, Gate v1: membership is not provenance for summarised values (RT-C6), `todo`.

## Todo: optchat

- T-074, OptChat: a recall bench on long NCA results with confusable values (RT-C1), `todo`.
- T-075, OptChat: make long messages fully readable through the memory tools (RT-C2), `todo`.
- T-076, OptChat: the summary cleanup must not cut a leading number (RT-C10), `todo`.

## Open findings of the ultrareview of `demo/egui-pop`

Source: card T-191, written 2026-11-16. The review was made at f0540dd against 3568c18 on 2026-11-15. The card's line numbers are those of that commit; files have moved since (for example `second_look` is now at `crates/caladrius-ui/src/pop.rs:876`). Four findings (1, 3, 5, 9) are marked fixed in b5635d8 by the card. Not checked here against the code.

Five are open, as four tickets' worth:

- **Finding 2 (normal) with finding 6 (nit).** Files: `crates/caladrius-ui/src/pop.rs` (the card cites line 76) and `crates/caladrius-engine/src/run.rs` (`pop_request`, line 612 today).
  - The Population page cannot fit an IV infusion. It leaves `dur` out, assuming the dose rows give it. An ordinary CSV does not, so every fit fails, the message does not name the duration, and the page has no field for one.
  - `pop_request` always attaches the dose-row duration, even when `fixed` or `initial` holds `dur`. The request is then refused, while `fit.run` handles this case. This blocks the fix of finding 2.
  - Both are fixed together, each with a regression test that fails at b5635d8.
- **Finding 4 (normal).** File: `crates/caladrius-ui/src/pop.rs`, function `second_look`. "Second look in R" matches the reference case on model, error model, random effects and counts, never on the data. Any sheet of 12 subjects and 120 observations shows the theophylline R results as a cross-check. The card's recommendation: also match on a hash of the worksheet. Abdou decides first.
- **Finding 7 (nit).** File: `crates/caladrius-fit/src/pop/mod.rs` (the card cites line 291). The diagnostics come out per observation. `specs/population.md` POP-API-01 and the oracle expect per-subject arrays (`subjects[i].pred`). The per-observation shape is already in the schema and in saved projects. The card's recommendation: follow the spec now. Abdou decides first. Touches `caladrius-fit`, so it needs an independent review.
- **Finding 8 (nit).** Files: `crates/caladrius-fit/src/pop/` (the card gives no line). If the final re-evaluation fails, the fallback evaluation has no linearisation. Every subject's diagnostics go missing and the answer does not say why. Touches `caladrius-fit`, so it needs an independent review.

Completion criterion of T-191: each open finding has a test that fails at b5635d8 and passes after its fix; `cargo test -p caladrius-ui -p caladrius-engine -p caladrius-fit` is green; the `caladrius-fit` part is approved by the reviewer. The nine demo commits also need cards before any merge; they are on `main` now (see `wiki/state.md`).
