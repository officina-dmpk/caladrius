---
sources:
  - board/QUESTIONS.md@cda8257
  - board/RESUME.md@cda8257
ticket: 192
commit: cda8257
---

# Open questions

Every question of `board/QUESTIONS.md` that is not marked answered or closed. Each entry: id, the question, the decision taken meanwhile.

Left out: Q-001, Q-003, Q-013, Q-014, Q-016 to Q-020, Q-022, Q-028, Q-032 (answered); Q-002, Q-005 to Q-012 and Q-011b (closed by T-129). Q-015 has an answer too: delete the user-level `/onizuka` command. It is not done, because it lies outside every repository; Abdou deletes it by hand.

`board/RESUME.md` (2026-11-16) lists Q-002 and Q-005 to Q-012 as waiting. `board/QUESTIONS.md` closes them, so this page follows the questions file.

Q-031 (golden rule 1) is not in the file on `main`. The card T-189 lives on the unmerged branch `claude/objective-bardeen-af9f71`.

- **Q-004** (2026-10-08, oracle): licence of the public datasets and of PKNCA output. The datasets are CSV files derived from R files under GPL; the expected values are computed with PKNCA (AGPL-3). Caladrius is MIT OR Apache-2.0. Decision meanwhile: keep the data and values in `oracle/`, list them in `ATTRIBUTION.md`, copy no code or text, keep `oracle/` out of any published crate. To confirm before the first public release. Answer: pending.
- **Q-021** (2026-11-07, orchestrator): install Rtools 4.5 for the nlmixr2 oracle. Options: install Rtools; run nlmixr2 in a cloud session; no nlmixr2. Decision meanwhile: option 1 is recommended. Until the answer, the oracle card installs saemix with `install.packages` and writes the nlmixr2 scripts without running them. "Not answered in words"; needed only from wave 6 of T-139.
- **Q-023** (2026-11-07, orchestrator): tolerances of the maximum-likelihood fit in `AGENTS.md` section 5 (−2LL, AIC, BIC and IWRES absolute; a structural zero). Decision meanwhile: the constants stand in `caladrius-testkit` for the new tests. Nothing is written in `AGENTS.md` without a yes. The measured worst errors are in the question.
- **Q-024** (2026-11-07, orchestrator): a condition-scaled tolerance for the ill-conditioned scalars of the three-compartment models. Option (a): keep 47 tests ignored. Option (b): add one line to section 5 and turn them into real tests. The orchestrator recommends (b). No decision taken meanwhile; nothing is applied without a yes.
- **Q-025** (2026-11-07, orchestrator): the open choices of the population fit, OP-01 to OP-14 of `specs/population.md`. Decision meanwhile (2026-11-08, Abdou delegated the choices in chat): the spec's proposal for OP-01, OP-03, OP-05, OP-07, OP-08, OP-09, OP-10; the review's for OP-04, OP-06, OP-14. Reversible by Abdou. OP-02 waits on Q-021. OP-11 to OP-13 are numbers for the oracle to measure. OP-13 design B is recorded only. T-166 wrote the decisions into the spec.
- **Q-026** (2026-11-08, orchestrator): the tolerances of the population fit, with constants for the objective, η, diagnostics, derived values, simulation and standard errors, all in `caladrius-testkit`. The method tolerance of the estimates (POP-EST-06, OP-12) has no number yet. Decision meanwhile: the constants stand for the new tests. For `POP_ETA`, option (a), keep the value, stands. Nothing is written in `AGENTS.md` without a yes. The values are in the question, with their measurements.
- **Q-027** (2026-11-08, orchestrator): the AS 241 constants (Wichura 1988) in a published crate. They were read from a table in an R source under GPL. Options: (a) keep; (b) check against the printed paper and cite only the paper; (c) replace the algorithm. Decision meanwhile: keep, reversible; `ATTRIBUTION.md` cites Wichura. To confirm before the first release. Answer: pending.
- **Q-029** (2026-11-14, orchestrator): what the review of T-154 leaves open. Four points:
  1. POP-COV-04, no SE for the correlations of Ω. Decision meanwhile: cut from T-154, done in the engine fix round by the delta method.
  2. The `s` covariance kind under `omega_collapse`. Options: leave the collapsed parameter out of the inverted set and print NC (recommended), or mark `s` NC. Decision meanwhile: none asserted; a `reader` writes the rule.
  3. The two-stage start with a combined error leaves out 30 to 38 of 40 subjects on `accurate`. Options: keep subjects that end `at_bound` (recommended), or use a proportional error for the individual stage. Decision meanwhile: unchanged.
  4. Eleven "decisions taken meanwhile" live only in code comments, and three contradict the spec (`inner.rs:42`, `outer.rs:63`, `mod.rs:758`). Decision meanwhile: the spec wins until a `reader` round amends it; the engine round aligns the code.
- **Q-030** (2026-11-14, orchestrator): the sealed bias check of `accurate` fails for an exact minimiser of POP-OBJ-02. The engine is not the cause (T-174). Option (a): fit the 200 replicates with the other FOCEI forms and a fresh seed, then decide which form the engine follows. Option (b): record a documented difference and check against the R FOCEI reference. Decision meanwhile: nothing changes, the check stays red. Recommendation: (a) first, then (b).
