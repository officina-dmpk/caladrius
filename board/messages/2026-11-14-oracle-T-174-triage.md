# T-174 triage of the cl bias of design A: oracle note (early verdict, 2026-11-14)

From the oracle agent (Sonnet, high). Worktree `iter3/pop-triage`, scripts `oracle/scripts/pop_sealed_triage.R` and
`pop_sealed_triage_lib.R` (the draft of the previous agent, read against POP-OBJ-02 and POP-EST-01: kept as it was in its
formulas; run for the first time on 2026-11-14). The engine's numbers are the CSV `t154_engine_accurate_aedeaca.csv`
(iter3/pop at aedeaca, 200 rows), read as data.

## Step 1: the R objective against `oracle/expected/pop/ofv/`

POP-OBJ-02 in double precision (complex-step G, inner mode by Fisher scoring to a gradient of 1e-12), all 20 cases of
`oracle/expected/pop/ofv/`, `total_full.linearised`: **max relative error 4.46e-9 (indometh_proportional, whose inner
gradient stalls at 1.7e-4 in my scoring loop; its worst single subject is 4.3e-8 relative), median 2.96e-16**, the other 19
cases at or below 2.1e-15 relative (syn_oral_combined 1.2e-16, theoph_combined 1.6e-16, syn_pk2_combined 5.3e-16,
syn_iv_combined 2.1e-15). No total above 1e-8. On the first 20 sealed replicates the inner gradient of my solve at the engine's point is 1e-12 or less (the 200: see step 3).

## Step 2: early verdict on replicates 1 to 20 (all start at the truth, the request of the sealed test)

Run time: 143 s wall for 20 FOCEI fits on 10 PSOCK workers (median 60 s, maximum 106 s per fit, about 1000 to 1400 OFV
evaluations each, because the R fit is slow, not because it is hard); 200 replicates will take about 25 minutes per
sweep. Statuses of the engine on these 20: 9 `converged`, 11 `at_bound`.

Evidence that the R fit reaches the minimum: nlminb convergence code 0 on 20 of 20; Newton decrement (finite-difference
Hessian, Richardson gradient) at most 9.0e-10; smallest Hessian eigenvalue of the free block 0.92 (positive on all 20);
11 fits on the bound A = 0 with every multiplier positive (smallest 0.089, so KKT holds); two starts on 4 replicates (5,
10, 15, 20, the "other" start of the script: typical values 25% above, 20% below, 30% above, standard deviations 1.5, 0.6,
1.4 times the truth, error variances 10 and 3 times the truth): OFV differs by at most 8.5e-10, θ by at most 1.0e-6 relative,
no start lower or higher by more than 1e-6.

Per replicate, engine minus R (θ in natural units; "gap" = R OFV evaluated at the engine's estimate minus R OFV at the R
estimate; inner gradient of the R solve at the engine's point at most 1.0e-12 on every row):

| rep | engine status | Δcl | Δv | Δka | ΔA = a² | gap (OFV) |
|---|---|---|---|---|---|---|
| 1 | converged | +2.9e-7 | -2.6e-5 | -5.4e-7 | -2.3e-10 | -3.8e-10 |
| 2 | converged | +9.3e-7 | +7.4e-6 | -3.3e-7 | +1.3e-8 | +6.5e-10 |
| 3 | at_bound | +7.5e-8 | +3.6e-6 | -5.8e-7 | 0 | +5.5e-10 |
| 4 | at_bound | -2.1e-6 | +9.0e-6 | -3.9e-7 | 0 | -2.9e-10 |
| 5 | at_bound | -5.5e-6 | +6.8e-5 | -8.6e-8 | 0 | +4.2e-9 |
| 6 | at_bound | -3.8e-11 | +2.4e-9 | +2.6e-11 | 0 | -1.4e-13 |
| 7 | converged | -7.0e-6 | +1.2e-4 | +1.3e-6 | +1.7e-9 | +5.4e-9 |
| 8 | converged | -2.9e-6 | +7.3e-5 | +1.9e-7 | -1.7e-8 | +3.4e-9 |
| 9 | at_bound | +2.7e-7 | -1.7e-6 | +1.6e-7 | 0 | +2.8e-11 |
| 10 | converged | +2.4e-6 | -3.9e-5 | -2.0e-6 | -2.7e-8 | +1.4e-9 |
| 11 | at_bound | +3.7e-6 | -1.1e-5 | +5.0e-7 | 0 | -8.6e-10 |
| 12 | converged | +4.1e-6 | -3.8e-5 | -3.1e-6 | -5.1e-8 | +7.1e-9 |
| 13 | converged | +1.3e-7 | -1.7e-6 | -2.5e-7 | +6.0e-9 | -1.2e-10 |
| 14 | at_bound | -6.2e-7 | -6.0e-6 | +3.8e-8 | 0 | +1.2e-10 |
| 15 | at_bound | +3.5e-6 | +1.4e-5 | +1.1e-7 | 0 | +8.7e-10 |
| 16 | converged | +5.2e-7 | -4.2e-5 | +9.2e-7 | +2.4e-8 | +1.9e-9 |
| 17 | at_bound | -1.1e-6 | -2.1e-5 | +1.1e-6 | 0 | +3.9e-10 |
| 18 | at_bound | -2.4e-8 | +1.4e-5 | -8.9e-7 | 0 | +9.3e-10 |
| 19 | at_bound | +4.4e-6 | +1.0e-5 | -7.8e-7 | 0 | +5.6e-10 |
| 20 | converged | +6.9e-6 | +1.2e-5 | -1.6e-6 | -1.4e-8 | +1.6e-9 |

Summary over the 20:
- max relative |Δθ|: cl 1.4e-6, v 2.4e-6, ka 2.1e-6 (none above 1e-4; the R fit's own two-start disagreement is 1.0e-6);
  relative |ΔΩ| at most 1.1e-5; |ΔA| at most 5.1e-8; every `at_bound` replicate has A = 0 in the engine and in R (the 11 R fits are on the
  bound with a positive multiplier).
- OFV gap: from -8.6e-10 to +7.1e-9, none above 1e-8, none negative beyond the R fit's own noise. The engine's reported
  OFV equals the R OFV at the same point to 2.8e-13 (max). Sign: positive means the engine stopped on the near-flat floor
  of its own stopping rule (a Newton decrement below 1e-8), by a few 1e-9 of OFV, which moves θ by 1e-6 relative.
- Mean cl of the 20: R FOCEI 5.0963, engine 5.0963 (identical to 6 digits; the 20 replicates alone are inside the limit
  0.19); saemix 5.0231.

**Early verdict (provisional, on 20 of 200): not an engine defect.** Replicate by replicate the engine and an independent R
FOCEI fit of POP-OBJ-02 agree to about 1e-6 relative in θ, Ω and ξ, the R OFV at the engine's estimate is not lower than at R's
own estimate beyond 7e-9, and the engine's OFV matches the R objective to 3e-13. The cl bias, if it is confirmed on the 200,
belongs to the FOCEI objective of POP-OBJ-02 on this design, which is verdict (a). What is not shown: that the FOCEI
variants of other tools (OP-02) share it. The aggregates of the 200 and saemix follow in the next section.

Note on saemix: the installed saemix 3.5 computes the sd of its error model by `saemix:::error.typ`, sqrt(a² + b²·f²) (read
from the function body), the same data model as POP-ERR-01, so its a and b are comparable with ours.

## Step 3: the 200 replicates and saemix (final)

Command: `TRIAGE_WORKERS=11 TRIAGE_CACHE=<dir> Rscript oracle/scripts/pop_sealed_triage.R <engine_csv>`. Run times (11 PSOCK
workers): R FOCEI from the truth on 200 replicates 1415 s wall (median 53 s per fit, maximum 497 s, sum 13 450 s of CPU);
second start on 40 replicates (every 5th) 902 s; saemix 3.5 on 200 replicates 146 s (7 s per run); about 41 minutes in all.
Outputs (one row per replicate, 200 each): `oracle/expected/pop/second_look/sealed_accurate_focei_r.csv` (the R fit, the
engine's status, estimates and OFV beside it, the R OFV at the engine's point), `sealed_accurate_saemix.csv`, and
`sealed_accurate_triage.json` (evidence, comparison, aggregates, the verdict rule). The engine's aggregate figures are
reproduced from its CSV: cl 5.07955 (limit 0.05382), ka 1.48849, v 50.2201, 88 `at_bound` and 112 `converged`.

**Evidence that the R fit reaches the minimum (200 fits from the truth).** 88 of 200 end on A = 0 (the same number as the
engine, and the same replicates, status by status: every engine `at_bound` row has a = 0), every one with a positive
multiplier (smallest 0.079). Newton decrement at most 2.0e-8 (a single fit, 111; the other 199 at most 9e-10), smallest Hessian
eigenvalue of the free block 0.64 (positive on all 200). nlminb code 0 on 198 and 1 (relative function convergence not
met in the evaluation budget, then polished) on 2 (85 and 122, both polished to a decrement of 4e-11 and 8e-10). Seven fits
are weaker than the others by one of these criteria (10, 48, 85, 110, 111, 122, 190: a finite-difference free gradient
above 1e-3, or a decrement above 1e-9, or, for 110 only, an inner gradient of 1.3e-7 at the R estimate); the mean cl over
the other 193 is 5.0767, so they do not drive the aggregate. Two starts on 40 replicates (every 5th, 5 to 200): OFV differs
by at most 9.1e-10, θ by at most 1.1e-6 relative, Ω by at most 6.2e-6, A by at most 1.4e-8, B by at most 2.2e-8; no start
reached a lower or higher OFV by more than 1e-6 on any of the 40.

**The comparison replicate by replicate (200).**

| quantity (engine minus R) | maximum | median |
|---|---|---|
| Δcl, absolute (relative max) | 1.7e-5 (3.8e-6) | 5.8e-9 |
| Δv, absolute (relative max) | 1.2e-4 (2.4e-6) | 1.3e-6 |
| Δka, absolute (relative max) | 7.3e-6 (4.8e-6) | 6.1e-8 |
| relative ΔΩ_cl, ΔΩ_v, ΔΩ_ka | 2.2e-5, 2.1e-5, 1.3e-5 | below 4.5e-7 |
| ΔA = a² (engine minus R) | 7.9e-8 | 0 |
| OFV gap (R OFV at the engine's estimate minus at R's) | +9.8e-9 | +1.2e-9 |

- The OFV gap lies between -8.6e-10 and +9.8e-9: none above 1e-8, none negative beyond 8.6e-10 (the R fit's own noise floor), so
  the engine never stopped short of the optimum by more than 1e-8 of OFV and never found a better one than R. The engine's
  reported OFV minus R's at the engine's own point: below 1e-12 on 199 of 200 rows (median 5.7e-14); the one exception, 7.8e-9, is
  replicate 110, where my own inner solve stops at a gradient of 1.3e-7 (the weak R solve, not the engine). Inner gradient of my solve at the engine's point: at most
  1.3e-7 (replicate 110), 1e-12 on the others.
- No replicate differs by 1e-4 relative in any θ; the largest is 4.8e-6 relative in ka. The replicate-wise differences are of the size
  of the two-start disagreement of the R fit (1e-6), which is the resolution of both optimisers.

**Aggregates over the 200** (bias = mean − truth; limit = 3·sd/√K of the card; z = bias/(sd/√K)):

| fit | cl mean | cl bias | cl limit | cl z | v mean | v limit | ka mean | ka limit |
|---|---|---|---|---|---|---|---|---|
| engine (all 200) | 5.07955 | +0.07955 | 0.05382 | 4.43 | 50.2201 (bias +0.220) | 0.330 | 1.48849 (−0.0115) | 0.0222 |
| R FOCEI (all 200) | 5.07955 | +0.07955 | 0.05382 | 4.43 | 50.2201 (+0.220) | 0.330 | 1.48849 (−0.0115) | 0.0222 |
| R FOCEI, the 112 engine `converged` | 5.07713 | +0.07713 | 0.07009 | 3.30 | 50.119 | 0.451 | 1.4799 | 0.0311 |
| R FOCEI, the 88 engine `at_bound` | 5.0826 | +0.0826 | 0.0842 | 2.95 | 50.348 | 0.483 | 1.4995 | 0.0311 |
| R FOCEI, other start (40 reps) | 5.107 | +0.107 | 0.135 | 2.38 | 50.033 | 0.851 | 1.472 | 0.0464 |
| saemix 3.5 (all 200) | 5.00711 | +0.00711 | 0.05412 | 0.39 | 50.0556 (+0.056) | 0.329 | 1.49950 (−0.0005) | 0.0225 |

Medians of cl: engine 5.07896, R FOCEI 5.07896, saemix 5.00786 (truth 5). The mean cl of the engine and of R FOCEI agree to
more than six digits (5.07955 against 5.07955); ka and v agree as well and both pass their limits, as for the engine.
Mean Ω of R FOCEI (0.0849, 0.0398, 0.1555, truth 0.09, 0.04, 0.16) and of saemix (0.0870, 0.0397, 0.1572); mean a and b: R FOCEI
0.0132 and 0.0996, saemix 0.0157 and 0.0983 (truth 0.02 and 0.1; saemix's `combined` is the same √(a² + b²f²) as POP-ERR-01). saemix against R FOCEI,
replicate by replicate: correlation of cl 0.998, a systematic shift R FOCEI minus saemix of +0.072 on cl (sd 0.016 of the difference),
so the gap is not noise.

## Verdict: (a), FOCEI itself is biased on this design

- The engine's fit and an independent R FOCEI fit of POP-OBJ-02 (written from the spec, no engine code read, objective checked
  against 20 oracle cases to 4.5e-9 and, for 19 of them, to 2e-15) agree replicate by replicate to at most 4.8e-6 relative in θ and
  9.8e-9 in OFV, on all 200 replicates, with the same 88 replicates on the bound A = 0 (R on the bound exactly where the engine says `at_bound`: 88 of 88, 0 of 112). R reaches the minimum (decrement,
  positive curvature, KKT multipliers, two starts), and the engine's OFV is at most 1e-8 above R's. The engine is therefore not the
  cause: it minimises POP-OBJ-02 as specified.
- R FOCEI has the same cl bias as the engine (+0.07955, z = 4.4), to six digits. The bias belongs to the FOCEI objective of
  POP-OBJ-02 on this design (40 subjects, 8 observations, three random effects, combined error, a² = 0 reached in 44% of the fits), not to the optimiser.
- saemix (exact likelihood by stochastic approximation, a different estimator, POP-ORA-03) gives +0.007 (z = 0.4) on cl: the FOCEI
  estimate is above the estimator of the exact likelihood by about +1.4% on cl (+0.072, replicate by replicate), and saemix shows no detectable bias.
- What this does not show: that the FOCEI of another tool (OP-02: the other forms of the objective, POP-OBJ-04) has this bias too,
  nor which term of the approximation causes it; one replicate set is one draw (the sealed one). It says the sealed check on
  the bias of cl asks of FOCEI what the estimator does not do on this design, which is a decision for the orchestrator and Abdou (never a retune of the constants or of the sealed data, POP-ORA-04).
- What is open: (1) the sealed bias check of `accurate` fails on the sealed set for an exact minimiser of POP-OBJ-02 (one 200-replicate draw, z = 4.4; other forms of FOCEI, OP-02, were not tried); (2) 7 R fits are weaker than the rest
  (listed above), which changes no figure (193 others: cl 5.0767).

## Review and provenance (orchestrator, 2026-11-14)

- Reviewed by `reviewer` (Sonnet): approve with notes. The R objective is POP-OBJ-02 `full` (complex-step G, no engine code); saemix 3.5's error model is sqrt(a² + b²f²), the same as POP-ERR-01; a rerun of saemix on 6 replicates from starts 40% off, other seeds and 600 + 300 iterations moves cl by at most 0.019. Notes, not fixed here: the inner solver of `pop_sealed_triage_lib.R:78-128` can stall without a flag (`indometh_proportional` ends at an inner gradient of 1.7e-4, a 2× margin under 1e-8; the sealed fits are not affected); the weak fits 10, 48, 110 and 111 are disclosed above and change no figure.
- The engine CSV is not versioned (it is data outside the repository): `t154_engine_accurate_aedeaca.csv`, written by `pop::measure::measure_the_sealed_design` on `iter3/pop` at aedeaca (`T154_REPLICATES=200`, release, Windows), SHA-256 `7c381a4cc287a76aaec32defdcd20084cb6dc382a59184db03e23cb011810ca4`.
