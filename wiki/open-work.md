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
  - crates/caladrius-ui/src/pop.rs@ba9592a
  - crates/caladrius-engine/src/run.rs@ba9592a
  - crates/caladrius-fit/src/pop/tests.rs@ba9592a
  - crates/caladrius-fit/src/pop/mod.rs@ba9592a
ticket: 198
commit: ba9592a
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
- T-191, The open findings of the ultrareview of `demo/egui-pop`, orchestrator, interface, engine, `todo` on the board. Its findings are closed by tickets 193 to 196 (below).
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

## Findings of the ultrareview of `demo/egui-pop` (card T-191): closed

Source: card T-191, written 2026-11-16 (review at f0540dd against 3568c18, 2026-11-15). Kit tickets 193 to 196 closed its five open findings; the commits are those the ticket 198 text names.

- Findings 2 and 6, closed by ticket 193, `fe03a90`: an infusion can be fitted from the Population page, which has a duration field (`PopPage::duration_value` in `crates/caladrius-ui/src/pop.rs`), and a held duration wins over the dose rows.
- Finding 4, closed by ticket 194, `6e39c45`: "Second look in R" shows only when the fingerprint of the data is that of the reference case (`second_look` takes `data`, `crates/caladrius-ui/src/pop.rs`).
- Finding 7, closed by ticket 195, `b5fa6dd`: the diagnostics come per subject as arrays (POP-API-01): `SubjectAnswer` holds `time`, `y`, `pred`, `ipred`, `iwres`, and `#[serde(from = "SubjectAnswerFile")]` reads the rows written before T-195 (`crates/caladrius-fit/src/pop/mod.rs`: `SubjectAnswer`, `SubjectAnswerFile` and its `From` impl).
- Finding 8, closed by ticket 196, `ba9592a`: a fit whose final re-evaluation fails keeps its diagnostics and says why, in `diagnostics_note` (`final_note`, set in `pop/mod.rs`; tests in `crates/caladrius-fit/src/pop/tests.rs`).

The card T-191 itself stays `todo` on the board, since the board is no longer written.

Checked in the code at this checkout: the duration field and the `data` argument of `second_look`; the per-subject arrays and the reader of older rows; `diagnostics_note` and `final_note`; and that a held `dur` wins over the dose row (`crates/caladrius-engine/src/run.rs`, around line 648, a comment in the population command).

Not verified: the tickets 193 to 196 are not in the checkout the librarian had (`tickets/` is empty), so their texts and the commit ids rest on ticket 198's text.

## Open item: a population fit cannot use the dose rows' durations

Found while writing ticket 193, stated in its "Out of scope" as ticket 198 reports it. `check_theta` (`crates/caladrius-fit/src/pop/mod.rs`) predicts with the typical values alone, which hold no `dur`, so the Population page asks for the duration of every infusion. A duration read from the dose rows is not used yet.
