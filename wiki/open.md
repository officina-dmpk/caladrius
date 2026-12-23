# Open points

What was still open when the board was removed (December 2026), carried over from its cards and questions without being checked again one by one. Delete a line once it is settled. The full text of an identifier is in git: `git show 816a109:board/QUESTIONS.md` and `git show 816a109:board/tasks/T-xxx.md`.

## Questions to settle

- **Licence of the public data (Q-004).** `oracle/` holds CSV files derived from R datasets (GPL) and values computed with PKNCA (AGPL-3); Caladrius is MIT OR Apache-2.0. Kept meanwhile, listed in `ATTRIBUTION.md`, outside every published crate. It was to be confirmed before the first public release.
- **Origin of the AS 241 constants (Q-027).** On the branch `iter3/sim`, the 48 coefficients were read from a GPL source of R. Keep them, check them against the 1988 paper, or use another inverse. To settle before that branch is merged.
- **Tolerances set but not confirmed.** Maximum likelihood (Q-023), population fit (Q-026), influence diagnostics and refits (Q-034). The constants are in `caladrius-testkit` with their measurements.
- **Ill-conditioned scalars of the three-compartment models (Q-024).** 47 tests are ignored. The proposal: accept a relative error within κ·2⁻⁵² when κ exceeds 1e3, and turn them into real tests.
- **`sealed_recovery::accurate` is red (Q-030).** An independent R fit of the same FOCEI objective gives the same bias on `cl`, so the objective is the cause, not the engine. Next: compare the other FOCEI forms in R, then document the difference and test against the R fit.
- **Choices of the population fit (Q-025).** Made by delegation, written in `specs/population.md`, reversible. OP-02 (which objective nlmixr2 computes) waits for the script `oracle/scripts/pop_nlmixr2.R`, written but not run: it needs a compiler, so Rtools on Windows or a Linux session (Q-021).

## Population fit

- A model that cannot be identified is not always reported `singular`: the test on R has no threshold relative to rounding, so the sign of the noise decides. With one observation per subject at a common time, 10 of 60 perturbed datasets ended `converged` with meaningless standard errors on `main` (816a109), 1 of 60 with pull request #29.
- `oracle_pop_review` has six failing tests, on spec rules the engine does not meet yet (T-188, count from pull request #28). CI stops at `oracle_pop` before reaching them.
- From the review of the estimation (Q-029, T-154, T-188): no standard error for the correlations of Ω; no rule for the `s` covariance when a variance collapses; the two-stage start drops most subjects with a combined error; some code comments contradict the spec.
- A population fit does not use the durations of the dose rows: the Population page asks for them.

## Engine, documentation and CI

- `fit.run`: the published schema lacks the maximum-likelihood options (T-176).
- `analysis.compare`: a full output schema (T-077).
- NCA: show the `area_past_tlast` flag in the answers and decide O-18 (T-079).
- Show the fit tolerance in the output when `reference_conventions` is active (T-088).
- `docs/validation.md`: the real rule for interval bounds (T-081); what is internal, tighter cross-checks, `nls` convergence required (T-085); the validated grid and its gaps (T-086).
- CI: test on the demo platform and before a release (T-080).
- Trademark check for the name; label in-sample figures as such (T-091).

## Not merged

Branches on GitHub, not compared with `main` one by one: `iter3/sim` (population simulation), `iter3/pop` and `iter3/pop-triage` (population fit, partly in `main` already), `front/int` and `iter2/*` (dropped front ends), `proposal/caladrius-math`.

## In other repositories

Cards about Apothicaire, OptChat and the site, to move there if they still matter: T-063 to T-065, T-067 to T-069, T-073 to T-076, T-082, T-084, T-090, T-092, T-093, T-123.
