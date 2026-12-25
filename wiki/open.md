# Open points

What was still open when the board was removed (December 2026), carried over from its cards and questions without being checked again one by one. Delete a line once it is settled. The full text of an identifier is in git: `git show 816a109:board/QUESTIONS.md` and `git show 816a109:board/tasks/T-xxx.md`.

## Questions to settle

- **Origin of the AS 241 constants (Q-027).** On the branch `iter3/sim`, the 48 coefficients were read from a GPL source of R. Keep them, check them against the 1988 paper, or use another inverse. To settle before that branch is merged.
- **Bounds of the influence diagnostics and refits (Q-034).** They describe the present error of an approximation, not an accuracy. The tolerances of maximum likelihood and of the population fit are compared with other tools in `docs/validation.md`, section 2.3.
- **Ill-conditioned scalars of the three-compartment models (Q-024).** 47 tests are ignored. The proposal: accept a relative error within κ·2⁻⁵² when κ exceeds 1e3, and turn them into real tests.
- **Choices of the population fit (Q-025).** Written in `specs/population.md`, reversible.

## Population fit

- An additive error whose variance is near or under 1e-6 in the unit of the data: the step of its differences has a floor of that size (`XI_STEP_FLOOR`), and the fit is `converged` 1.5e-5 to 6e-4 above the best OFV (measured on exact cases with the data in units 1e3 and 1e5 times larger). Another unit avoids it.
- A start of Ω far below the generating value can end `inner_failed` (block Ω of `fit_q2_block_boundary`, seen with a starting variance 3e-3 and 3e-2 times it; 58 of 240 variants of start and unit in all). None of the 32 block variants of the test does (0.3 to 1000 times it, data multiplied by 0.37 to 12.7).
- A block Ω whose variances are all 0 often ends `inner_failed` at the optimum (14 of 20 simulated fits), where the diagonal Ω converges.
- A start of Ω 100 times too large or more (as a standard deviation) can still end `no_decrease` or `inner_failed`: 486 of 2814 fits of the exact cases, over starts 1 to 1e5 times the generating value, all but 2 of them from such a start. None of the 2814 is called `converged` above the optimum.
- A block Ω started too large often does not converge (mostly `inner_failed`): on 5712 fits of a linear model on simulated data with correlated effects, none from the generating standard deviations, 83 of 1344 up to 10 times them, 250 of 1344 up to 100 times, 1551 of 2688 beyond (three effects worse than two). None of the 5712 is called `converged` above the best OFV found for its data.
- A model that the data cannot identify can still be `converged`, rarely: 4 of 1152 fits of a linear model with an effect entered twice, or with a block Ω and as many times as effects, all with three effects and three times. Others seen: `ka` without a random effect gone to 6e7, an error parameter on its bound, CL or V near a lower bound of 0.
- The reverse, for a parameter determined at the limit of the arithmetic (an eigenvalue of the scaled R under about 4e-7): the fit can be `singular` although the optimum is one point. Seen on a linear model whose times are far from 0: of 10 starts, none with the times moved by 2e4, 1 by 4.5e4, 4 by 1e5. Times counted from the dose avoid it.
- A local optimum of a PK model is `converged` like any other: two fits of `pk1.oral_1` with a block Ω started 10 times too large (as a standard deviation) ended 20.6 (FOCE-I) and 35.4 (FOCE) above the best OFV. Another start shows it. The two solutions of flip-flop kinetics (ka and k exchanged, V scaled) are such optima, with the same OFV.
- The `r` and `sandwich` errors of the elements of Ω hold a step error of R when an effect is on a small scale (a slope of t²: up to 0.7 % on a 3×3 block of rank one, depending on the order of the effects). `s` and the typical values do not.
- A block Ω whose first random effect has a variance almost exactly 0 while the second varies: the covariance between them can stop at a value that is not 0 and is held there. The `r` error of the other variance was 3 % too low in one simulated case; the order [other effect, this one] gives the right one.
- Influence (`pop.influence`) still keeps a collapsed variance in its one-step matrices; the covariance of the fit holds it (POP-COV-03).
- From the review of the estimation (Q-029, T-154, T-188): the two-stage start drops most subjects with a combined error; some code comments contradict the spec.
- The NCA page follows an infusion of the dose row, but not a route column: without an infusion it sends the route it shows.
- An individual fit stored with an estimated duration (`initial.dur`, from the CLI or the MCP server) is run with a held one when it is run again from its page.

## Engine, documentation and CI

- `fit.run`: the published schema lacks the maximum-likelihood options (T-176).
- `analysis.compare`: a full output schema (T-077).
- NCA: show the `area_past_tlast` flag in the answers and decide O-18 (T-079).
- Show the fit tolerance in the output when `reference_conventions` is active (T-088).
- `docs/validation.md`: the real rule for interval bounds (T-081); what is internal, tighter cross-checks, `nls` convergence required (T-085); the validated grid and its gaps (T-086).
- CI: test on the demo platform and before a release (T-080).
- Trademark check for the name; label in-sample figures as such (T-091).

## Not merged

Branches on GitHub kept on purpose: `iter3/sim` (population simulation, 19 commits not in `main`) and `iter3/pop-triage` (the R scripts and results of the triage of the `cl` bias of FOCEI; its conclusion is in `main` as D-06 in `specs/differences.md`).

## In other repositories

Cards about Apothicaire, OptChat and the site, to move there if they still matter: T-063 to T-065, T-067 to T-069, T-073 to T-076, T-082, T-084, T-090, T-092, T-093, T-123.
