# SAEM UI Plots and Convergence Diagnostics (`caladrius-ui`)

Implementation-ready visual drafts, layout architecture, JSON field bindings, theme token mappings, and interaction specifications for SAEM (`pop.fit` with `options.method = "saem"`) in `crates/caladrius-ui`. This file specifies the plots, which are not built yet; the population page already offers SAEM as a method and shows its status and notes. Aligned with `specs/ux.md`, `specs/population.md` (`POP-SAEM-01`..`09`), and `specs/popnca_ui_plots.md`.

## 0. How to read this file

- **Status tags** (`specs/README.md`): all rules here carry `assumed` or `documented, untested` (UI layout and visual design for future `caladrius-ui` integration; engine contracts live in `specs/population.md`).
- **Rule ids.** `SAEM-UI-<nn>`.
- **Zero hard-coded styling (`AGENTS.md` golden rule 7, `UX-FR-13`)**: every colour, stroke width, marker radius, corner radius, font size, and spacing reads from `Tokens` (`crates/caladrius-ui/src/theme.json`, light and dark).
- **Zero numerical work in UI**: `caladrius-ui` renders only precomputed fields from `AnalysisResult::PopFit` (`bic_lme`, `saem.*`). It never runs MCMC, Importance Sampling, or Fisher matrix arithmetic.

---

## 1. JSON Contract & Bindings

### SAEM-UI-01 Exact `AnalysisResult::PopFit` JSON bindings
All SAEM panels activate when `result.kind == "pop_fit"` and `result.method == "saem"` (and `result.saem` is present):

| UI Element | JSON Path (`result.*`) | Notes |
|---|---|---|
| Fit status & criteria | `status`, `ofv`, `ofv_convention`, `k`, `aic`, `bic`, `bic_lme` | `bic_lme` is SAEM-only (`null` if `m == 0`, `N == 0`, or non-finite) |
| Provenance header | `saem.{seed, rng_spec, k1, k2, alpha, n_chains, burn_in, mcmc_steps, simulated_annealing, ebe_fallbacks, predicted_ofv_decrease}` | Read-only run badge and reproducibility drawer |
| Convergence traces | `saem.trace[j].{iteration, phase, gamma, annealing_active, parameters, acceptance}` | Omitted when `evaluate_only = true` |
| MCMC summary | `saem.mcmc.{acceptance_k1, acceptance_k2, tau_mv, tau_1d}` | Omitted when `evaluate_only = true`; 3 kernels `[prior, mv_rw, 1d_rw]` |
| IS summary | `saem.importance_sampling.{proposal, df, draws, log_likelihood, ofv, mc_se_log_likelihood, mc_se_ofv, ess_min, ess_median, ess_ratio_min, rejected_draws, flags}` | Present for both full fits and `evaluate_only = true` |
| Per-subject IS | `saem.importance_sampling.per_subject[i].{id, ess, mc_se_ofv, ebe_fallback}` | Exact dataset order matching `result.subjects[i]` |
| Covariance & collapse flags | `covariance.{printed, flags, collapsed, condition_number, rse}` | Reuse existing population covariance badges |

- Status: `documented, untested`
- Sources: `crates/caladrius-engine/src/schema.rs` (`SaemDiagnostics`, `SaemIsSummary`, `SaemMcmcSummary`, `SaemTraceRow`, `SaemSubjectIs`), `specs/population.md` `POP-SAEM-01`..`09`.

---

## 2. Plot 1 — Parameter Convergence Trace Plots (`K1` / `K2`)

### SAEM-UI-02 Faceted trajectory grid with `K1`/`K2` boundary and annealing band
Display one compact panel per parameter key in `saem.trace[0].parameters` (grouped by selector tabs: `[All] [Typical (theta)] [Omega] [Error (xi)]`), plotting `parameters[key]` versus `iteration` (`1..=k1+k2`).

```text
+-----------------------------------------------------------------------------------+
| SAEM Convergence Traces         [All | Theta | Omega | Xi]   Seed: 123456         |
| RNG: splitmix64-box-muller-v1   K1=300  K2=150  alpha=1.0  chains=5  SA: on       |
+-----------------------------------------------------------------------------------+
| cl (L/h)                        | v (L)                                           |
|  6 |░░░   /\      :             | 55 |░░░      /\   :                             |
|  5 |░░░--/  \__---:---------    | 50 |░░░---__/  \--:--------                     |
|  4 |░░░           :             | 45 |░░░           :                             |
|    +--------+-----+----+--> k   |    +--------+-----+----+--> k                   |
|    1      K1/2    K1  K1+K2     |    1      K1/2    K1  K1+K2                     |
|  ░░░ Simulated annealing (k <= K1/2)   ┆  Phase boundary (gamma_k: 1 -> decay)   |
+-----------------------------------------------------------------------------------+
```

- **Simulated annealing band**: when `saem.simulated_annealing == true`, shade `x in [1, k1 / 2]` with a low-alpha muted band using `tokens.colors.surface_muted` / `border`, labelled `"Annealing (k <= K1/2)"` in the legend.
- **Phase divider**: draw a vertical dashed rule at `x = saem.k1` (`tokens.stroke.thin`, `LineStyle::dashed_loose()`, `tokens.colors.border_strong`) separating exploratory phase `K1` (`gamma = 1`) from smoothing phase `K2` (`gamma_k = (k - k1 + 1)^(-alpha)`).
- **Trace line**: solid polyline (`tokens.stroke.medium`, `Tone::Fit`); highlight final `k = k1 + k2` estimate with a filled dot (`Dot::Medium`, `Tone::Fit`).
- **Tooltip**: `"Iteration {iteration} ({phase})\n{param} = {value}\ngamma_k = {gamma}\nAnnealing: {annealing_active}"`.
- **Trace stride caption**: if `saem.trace.len() < k1 + k2`, show a muted note indicating sampled stride points (first/last iterations of `K1` and `K2` are always present).
- Status: `assumed`
- Sources: `specs/population.md` `POP-SAEM-04`, `specs/ux.md`.

---

## 3. Plot 2 — Multi-Kernel MCMC Diagnostics

### SAEM-UI-03 Per-kernel acceptance rates and target band
Two side-by-side views bound to `saem.trace[j].acceptance` and `saem.mcmc`:
1. **Acceptance trajectory over iterations**: three curves for Kernel 1 (`prior independence`), Kernel 2 (`multivariate RW`), and Kernel 3 (`1D component RW`), toggled independently via legend chips. Any kernel with `mcmc_steps[idx] == 0` is disabled and labelled `"skipped (0 sweeps)"`.
2. **Summary bars (`K1` vs `K2` mean acceptance)**: grouped bars for `acceptance_k1[0..3]` and `acceptance_k2[0..3]`.

- **Target band**: horizontal shaded region `[0.23, 0.40]` for adaptive random-walk kernels (Kernels 2 & 3) using theme muted band tokens; dashed reference markers at `0.25` (multivariate target, `q >= 2`; `0.35` when `q == 1`) and `0.40` (1D target).
- **Adaptation freeze marker**: vertical dashed line at `x = k1` annotated `"Scales frozen in K2"`.
- **Scale readout strip**: compact table listing frozen `saem.mcmc.tau_mv` and `saem.mcmc.tau_1d[r]` aligned with `random_effects[r]`.
- Status: `assumed`
- Sources: `specs/population.md` `POP-SAEM-03`.

---

## 4. Plot 3 — Importance Sampling Precision & Information Criteria

### SAEM-UI-04 Per-subject Effective Sample Size (`ESS`) bar chart
Horizontal or vertical bar chart over `saem.importance_sampling.per_subject[i]` in dataset order (`id` vs `ess`):
- **Threshold line**: horizontal dotted line at `min(200.0, 0.05 * draws)` (`POP-SAEM-07`), highlighting subjects strictly below threshold using `Tone::Warn` / warning token.
- **EBE fallback marker**: hollow triangle/badge on bars where `per_subject[i].ebe_fallback == true`, with tooltip `"Inner EBE solve fell back to empirical K2 moments (or prior in evaluate_only)."`.
- **Tooltip**: `"Subject {id}\nESS = {ess:.1} / {draws} ({ess/draws:.1%})\nMC-SE(OFV_i) = {mc_se_ofv:.4}\nEBE fallback: {ebe_fallback}"`.
- Status: `assumed`
- Sources: `specs/population.md` `POP-SAEM-06`, `POP-SAEM-07`.

### SAEM-UI-05 Marginal likelihood uncertainty & criteria strip
Compact header strip above/beside the IS chart:
- **OFV interval readout**: `{ofv:.4} +/- {1.96 * mc_se_ofv:.4}` (95% Monte Carlo interval, labelled with `ofv_convention` and proposal `student_t (df = {df})` or `gaussian`, `draws`, and `rejected_draws` when `> 0`).
- **Criteria cards**: `AIC`, `BIC (ln N)`, and `BIC_LME (d_R ln m + d_F ln N)` side by side with concise tooltips naming the penalty formulas (`POP-SAEM-08`).
- **Summary stats**: `ESS min`, `ESS median`, `ESS ratio min`, `MC-SE(ln L)`, `MC-SE(OFV)`.
- Status: `assumed`
- Sources: `specs/population.md` `POP-SAEM-07`, `POP-SAEM-08`.

---

## 5. Quality Badges, Empty States & Reuse

### SAEM-UI-06 Non-modal diagnostic badges
Render semantic badges (never suppressing valid outputs, mapped strictly to theme tokens):
- `low_is_ess` (in `saem.importance_sampling.flags`): warning badge suggesting higher `is_draws` or inspecting subject ESS bars.
- `high_is_mc_se` (in `saem.importance_sampling.flags`): warning badge noting `MC-SE(OFV) > 1.0` and suggesting higher `is_draws`.
- `ebe_fallbacks > 0`: info/warning badge showing `{ebe_fallbacks} subject(s) used fallback proposal centering`.
- `omega_collapse` / `omega_singular` (in `covariance.flags`): warning badge linking to `covariance.collapsed`.
- `singular` (in `covariance.flags` / `se == null`): clear alert naming the refusal (`covariance matrix not SPD; no standard errors reported`).
- Status: `assumed`
- Sources: `specs/population.md` `POP-SAEM-07`, `POP-SAEM-09`.

### SAEM-UI-07 Graceful `evaluate_only = true` state
When `result.status == "evaluated"` (`saem.mcmc` and `saem.trace` absent):
- Hide or collapse the convergence trace and MCMC panels with muted caption `"Evaluate-only run: MCMC and SAEM optimization were skipped; Importance Sampling ran at the supplied parameters."`.
- Keep the IS `ESS` bar chart, `OFV +/- 1.96 * MC-SE`, `AIC`/`BIC`/`BIC_LME`, and standard subject diagnostic plots (`PRED`, `IPRED`, `IWRES`, `CWRES`) fully active.
- Status: `assumed`
- Sources: `specs/population.md` `POP-SAEM-07`.

### SAEM-UI-08 Reuse of existing population plots & provenance
- Standard population diagnostic plots (`DV vs PRED`, `DV vs IPRED`, `IWRES`, `CWRES`, individual profiles, `eta`/`epsilon` shrinkage) reuse `popplots.rs` unchanged, reading the identical `result.subjects` and shrinkage fields.
- Clicking any parameter estimate in the summary table cross-highlights its convergence trace panel when `saem.trace` is present.
- Status: `assumed`
- Sources: `specs/ux.md`, `specs/population.md` `POP-SAEM-06`.
