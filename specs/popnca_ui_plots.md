# Pop-NCA UI Plots and Page Drafts (`caladrius-ui`)

Implementation-ready visual drafts, layout architecture, JSON field bindings, theme token mappings, and interaction specifications for Pop-NCA (`popnca.run`) in `crates/caladrius-ui`. Built to align directly with `specs/ux.md`, `specs/popnca.md`, and the existing `egui` / `egui_plot` helpers in `crates/caladrius-ui/src/` (`theme.rs`, `theme.json`, `plot.rs`, `plotdata.rs`, `rawplot.rs`, `popplots.rs`, `poppage.rs`, `widgets.rs`).

## 0. How to read this file

- **Status tags** (`specs/README.md`): rules here carry `assumed` or `documented, untested` (UI layout and visual design specifications for the `caladrius-ui` crate; numeric engine contracts live in `specs/popnca.md`).
- **Rule ids.** `PNCA-UI-<nn>`.
- **Zero hard-coded styling (`AGENTS.md` golden rule 7, `UX-FR-13`)**: every colour, stroke width, marker radius, font size, corner radius, and spacing must be read from `Tokens` (`crates/caladrius-ui/src/theme.json`, light and dark).
- **Zero calculation in UI (`popplots.rs` pattern)**: `caladrius-ui` never evaluates exponential/Bateman/Erlang bases, never runs ADMM, and never adjusts `ci95` except for the explicit, toggleable log-space Bonferroni multiplier display using `bonferroni_width_mult` returned by the engine.

---

## 1. JSON Contract & Dense `eval_times` Rule

### PNCA-UI-01 Pass a dense `eval_times` grid in `popnca.run` for smooth curve overlays
`popnca.run` evaluates `subjects[i].curve_v3` and `subjects[i].curve_c3` strictly at the `eval_times` parameter passed by the caller (`CohortInput.t_eval`). If `eval_times` is omitted or empty, `curve_v3` and `curve_c3` are empty (`[]`), and only observed/BLQ points can be plotted.
- **UI builder requirement**: When `caladrius-ui` invokes `popnca.run`, it must compute the cohort horizon $T = \max \text{time}$ from the retained worksheet observations (or a user-configured horizon) and pass a dense uniform grid in `eval_times` — recommended **161 or 201 uniform points** on $[0, T]$ (e.g., `linspace(0.0, T, 201)`), optionally unioned with distinct observation timestamps so curves pass smoothly through every sample and capture sharp early peaks.
- **Fallback if `curve_v3` is empty** (e.g., opening an analysis created via CLI/MCP without `eval_times`): display a non-modal muted caption *"No predicted curve grid stored (`eval_times` was empty). Click 'Run again with dense grid' to generate 201-point curves."*
- Status: `assumed`
- Sources: `crates/caladrius-engine/src/commands/popnca.rs`, `crates/caladrius-popnca/src/lib.rs` (`SubjectOutput::curve_v3`, `curve_c3`).

### PNCA-UI-02 Exact `AnalysisResult::PopNca` JSON bindings
All plots bind to `result` of `AnalysisView` when `result.kind == "popnca"` (`PopNcaRun` flattened over `PopNcaOutput`):

| UI Element | JSON Path (`result.*`) | Notes |
|---|---|---|
| Cohort status | `cohort_fail`, `failure_reason`, `warnings[]`, `notes[]`, `refused_subjects[]` | `cohort_fail == true` disables parameter plots and shows error/warning banner |
| Derived units | `units.auc`, `units.half_life`, `units.cmax` + worksheet `time` unit | Appended to axis labels and table headers via `with_unit` (`popplots.rs`) |
| Population summary | `population.{auc_inf_mean, auc_inf_ci95, auc_last_mean, auc_last_ci95, d_eff, bonferroni_width_mult, t_quantile_975}` | `ci95` is `{ lo, hi }` |
| Subject list | `subjects[i]` (`id`, `t_last`, `failed`, `no_quantified_obs`, `t_half_fallback`) | Preserves exact worksheet cohort order |
| V3 exposure & peak | `subjects[i].{auc_inf, auc_inf_ci95, auc_last, t_half, t_half_ci95, peak_v3, curve_v3}` | `peak_v3` has `{ cmax, cmax_81, tmax, tmax_81, ci95, grid_len, horizon, c_0_plus }` |
| Decoupled C3 peak | `subjects[i].{peak_status, peak_c3, curve_c3, compatibility_gap, geom_compat_ok, bonferroni_width_mult}` | `peak_c3` is non-null only when `peak_status == "computed"`; includes `discretization_abs_err`, `discretization_rel_err_pct` |
| Atypicity & info | `subjects[i].{part_info, d_mahal2, pwres_max}` | Per-subject diagnostic strips |
| Noise diagnostic | `noise_diagnostic.{status, configured_sigma, compatible_with_configured, b_min, b_min_infinite, b_max, b_max_infinite, b_opt, b_opt_infinite, best_r2, threshold_r2, ref_r2, v_star, n_moments_rows, n_groups_used, note}` | Present only when `noise_diagnostic == true` |
| Algorithmic trace | `trace.{v3_algorithm, c3_algorithm, noise_algorithm, route, dose, lloq, t_scale, y_scale, r_lo, r_hi, rates, residual_policy, peak_policy, ci_seed, rng_spec, em_passes, budgets, n_rich, t_grid_v3_len, t_grid_c3_len, has_blq, p_star_sigma}` | Read-only provenance drawer |

- Status: `documented, untested`
- Sources: `crates/caladrius-engine/src/schema.rs` (`AnalysisResult`, `PopNcaSubject`, `PopNcaPeak`), `crates/caladrius-popnca/src/lib.rs`.

---

## 2. Plot 1 — Primary Exposure Profile Plot (`PNCA-UI-03` to `PNCA-UI-07`)

### PNCA-UI-03 Layout modes: Overlaid cohort vs Per-subject Facet Grid (`UX-PLOT-01`)
The exposure plot provides a toolbar header using `scale_switch` (`fitplots.rs`) plus layout and overlay toggles:
- **Layout toggle**: `Overlaid` (all selected subjects on one canvas, subject colours/shapes via `rawplot::style(tokens, i, count)` cycling `colors.series_subjects` + `SHAPES`) vs `One panel per subject` (faceted grid using `tokens.size.subject_plot_min_width` and `tokens.size.small_plot_height` on shared axes, matching `popplots::individual`).
- **Series toggles**: `[x] Observed`, `[x] BLQ`, `[x] V3 exposure curve`, `[x] C3 peak curve (auxiliary)` (shown when any subject has `peak_status == "computed"`), `[x] Peak markers & C(0+)`.
- **Subject filter**: clickable legend chips in `Overlaid` mode (click hides/shows subject; `"Show all"` button when any hidden, matching `rawplot::legend`).

```text
+-----------------------------------------------------------------------------------+
| Exposure Profiles       [Overlaid | Facets]  [Linear | Semi-log]  [x] V3  [x] C3  |
+-----------------------------------------------------------------------------------+
| Legend:  (*) Obs   (v) BLQ (< LLOQ)   ─── V3 curve   - - C3 auxiliary peak curve  |
|          [*] Peak V3 (81-pt)   [+] Peak C3 (1601-pt)   (o) C(0+) right limit      |
+-----------------------------------------------------------------------------------+
| Conc (mg/L)                                                                       |
|  10 |       + (C3 peak: 7.23 @ 4.47 h)                                            |
|     |     .-:-.                                                                   |
|   5 |   .' /   * (V3 peak: 6.12 @ 5.50 h)                                         |
|     |  /  /  *---.._                                                              |
|   1 | o  /          `--.._           <-- LLOQ = 1.0 (dotted muted line)           |
|     | | /                 `--.._  (v) BLQ                                         |
|   0 +-+----+----+----+----+----+----+----> Time (h)                               |
|     0     4     8    12    16    20    24                                         |
+-----------------------------------------------------------------------------------+
| Note (semi-log): 3 of 16 points not shown on a log axis (zero/negative/BLQ...)    |
+-----------------------------------------------------------------------------------+
```
- Status: `assumed`
- Sources: `specs/ux.md` `UX-PLOT-01`, `crates/caladrius-ui/src/popplots.rs`, `crates/caladrius-ui/src/rawplot.rs`.

### PNCA-UI-04 Strict visual separation of `curve_v3` vs `curve_c3`
- `curve_v3` (`subjects[i].curve_v3`) is drawn as a **solid** polyline (`Weight::Thick` = `tokens.stroke.thick` in facet mode, `Weight::Medium` in overlaid mode; `Tone::Fit` in facet mode, subject palette colour in overlaid mode).
- `curve_c3` (`subjects[i].curve_c3`, present **only** when `peak_status == "computed"`) is drawn as a **dashed** auxiliary polyline (`LineStyle::dashed_loose()`, `Weight::Medium` = `tokens.stroke.medium`; `Tone::Start` in facet mode or matching subject colour with dashed pattern in overlaid mode).
- **Hard invariant**: `curve_v3` and `curve_c3` are **never** merged into a single curve, `curve_c3` is never rescaled to match `auc_inf`, and `peak_c3` markers are never snapped onto `curve_v3`.
- Status: `assumed`
- Sources: `specs/popnca.md` `PNCA-SCP-03`, `PNCA-C3-04`, `PopNCA_V3_C3_Caladrius_Rust.md` § 6.4.

### PNCA-UI-05 Peak markers (`peak_v3`, `peak_c3`) and `C(0+)` indicator
- **`peak_v3`** (`[peak_v3.tmax, peak_v3.cmax]`): plotted as a filled diamond (`MarkerShape::Diamond`, `Dot::Large`, `Tone::Fit` / subject colour) with tooltip:
  `"V3 Peak (81-pt grid)\nCmax = {cmax} {unit}\nTmax = {tmax} {t_unit}\n95% CI: [{lo}, {hi}]"`.
- **`peak_c3`** (`[peak_c3.tmax, peak_c3.cmax]` when `peak_status == "computed"`): plotted as a distinct star/cross (`MarkerShape::Plus` or `MarkerShape::Asterisk`, `Dot::Large`, `Tone::Start` / subject colour) with tooltip:
  `"C3 Peak (1601-pt fine grid, NormBatErl)\nCmax = {cmax} {unit} (81-pt CI center = {cmax_81})\nTmax = {tmax} {t_unit}\n95% CI (centered at 81-pt): [{lo}, {hi}]\nDiscretization Δ vs 3201-pt: {discretization_abs_err} ({discretization_rel_err_pct}%)"`.
- **`C(0+)` right-hand limit (`peak_v3.c_0_plus`)**: when `peak_v3.c_0_plus > 0.0`, draw a hollow circle (`MarkerShape::Circle`, `filled(false)`, `Dot::Medium`, `Tone::Fit`) at `(0.0, axes.y_of(c_0_plus))` (omitting `curve_v3`'s artificial `(0.0, 0.0)` jump segment if a dense grid starts at `0.0` for IV bolus, or explicitly marking `(0.0, 0.0)` with a tooltip):
  `"V3 analytical right-hand limit C(0+) = {c_0_plus} {unit}\n(P14 convention sets curve_v3(0) = 0 strictly; integrals are unaffected)"`.
  For C3, `peak_c3.c_0_plus` is always `0.0` and requires no separate jump indicator.
- Status: `assumed`
- Sources: `specs/popnca.md` `PNCA-BAS-02`, `PNCA-OUT-01`, `PNCA-C3-03`.

### PNCA-UI-06 Observed vs BLQ markers and reference LLOQ line
- **Observed quantified points** (`!obs.is_blq`): filled circles (`MarkerShape::Circle`, `Dot::Medium`, `Tone::Observed` in facet mode, `rawplot::style` in overlaid mode).
- **BLQ points** (`obs.is_blq`): hollow downward triangles (`MarkerShape::Down`, `filled(false)`, `Dot::Large`, `Tone::Replaced` or muted subject colour, matching `rawplot.rs`).
  - **Vertical placement**: on linear scale, place at `trace.lloq` (if `lloq > 0`) or `0.0` (if `lloq == 0`), with a thin horizontal dotted reference line at `y = trace.lloq` (`colors.border`, `stroke.thin`, `LineStyle::dotted_dense()`) labelled `LLOQ`. On semi-log scale, if `trace.lloq > 0`, draw the BLQ marker at `axes.y_of(trace.lloq)` with tooltip `"below the limit of quantification (BLQ; LLOQ = {lloq} {unit})\nHandled via M3 left-censoring (never substituted with LLOQ/2)"`; if `lloq <= 0`, place in the bottom margin `y_lo - 0.06` per `rawplot::raw_axes`.
- Status: `assumed`
- Sources: `crates/caladrius-ui/src/rawplot.rs`, `specs/popnca.md` `PNCA-DAT-02`, `PNCA-M3-01`.

### PNCA-UI-07 Semi-log scale rules (`UX-LOG-01` to `UX-LOG-05`)
- Toggling `Linear` / `Semi-log` never alters data or fails.
- All points and curve vertices with `conc <= 0.0` or `!conc.is_finite()` (including `curve_v3` / `curve_c3` at `t = 0.0` where `conc == 0.0`) are filtered from the logarithmic display via `plotdata::log_view`.
- Axis decade bounds use `plotdata::decade_range` from remaining positive values.
- Observed/quantified points hidden because `conc <= 0.0` trigger `plot::log_note` (`UX-LOG-02`: `"{hidden} of {total} points not shown on a log axis (zero or negative values)"`) with click-to-inspect list and `"Switch to the linear axis"` fallback. Curve-origin zeros (`t == 0`) are excluded from the observed-point hidden count so `curve_v3(0) == 0` does not spam a spurious data warning.
- Status: `documented, untested`
- Sources: `specs/ux.md` `UX-LOG-01..05`, `crates/caladrius-ui/src/plot.rs` (`log_note`), `crates/caladrius-ui/src/plotdata.rs`.

---

## 3. Plot 2 — Subject Parameter & Interval Forest Plot (`PNCA-UI-08` to `PNCA-UI-10`)

### PNCA-UI-08 Forest plot structure and metric selector
A horizontal interval/forest plot ordered by worksheet subject index (`subjects[0..N]`), with a metric selector bar:
- `[AUC_0-inf]` | `[AUC_0-last]` | `[Apparent t_1/2]` | `[Cmax (V3 vs C3)]`
- Toggle: `[ ] Show Bonferroni simultaneous 95% CI (AUC + Cmax)` (enabled when `population.bonferroni_width_mult` is present; applies to `AUC_0-inf` and `Cmax` views).

```text
+-----------------------------------------------------------------------------------+
| Parameter Forest Plot  [AUC_0-inf] [AUC_0-last] [t_1/2] [Cmax V3 vs C3]           |
| [x] Bonferroni simultaneous 95% CI (x1.163 on log half-width; joint AUC + Cmax)   |
+-----------------------------------------------------------------------------------+
| Pop. Mean (AUC_0-inf): 59.3  [54.1, 65.0]  |  d_eff = 14.2                        |
| ░░░░░░░░░░░░░░░|░░░░░░░░░░░░░░░  <-- Population 95% CI band (panel_alt / selected)|
+-----------------------------------------------------------------------------------+
| S1  [computed]         |--[===*===]--|                 62.3  [51.4, 75.5]         |
| S2  [computed]            |--[===*===]--|              70.9  [58.1, 86.6]         |
| ...                                                                               |
| S4  [100% BLQ][t1/2 fb]  |----[====*====]----|         43.9  [29.8, 64.7]         |
+-----------------------------------------------------------------------------------+
| Solid thick bar: marginal 95% CI   Thin outer whiskers: Bonferroni simultaneous   |
+-----------------------------------------------------------------------------------+
```
- **Visual encoding**:
  - **Marginal 95% CI**: solid thick horizontal segment (`tokens.stroke.thick`, `colors.series_selected`) from `ci95.lo` to `ci95.hi`, with filled circle marker (`Dot::Medium`, `colors.series_observed`) at the point estimate.
  - **Population summary band** (in `AUC_0-inf` and `AUC_0-last` tabs): vertical dashed line at `population.auc_inf_mean` (or `auc_last_mean`) with shaded vertical rectangle spanning `population.auc_*_ci95.{lo, hi}` (`colors.selected` at low alpha or `colors.panel_alt`) and `d_eff` chip.
  - **`Cmax (V3 vs C3)` tab**: for each subject, draw `peak_v3` (`cmax` + `ci95` in `Tone::Other`) and, when `peak_status == "computed"`, offset slightly vertically below it `peak_c3` (`cmax` fine 1601-pt marker in `Tone::Start` + `peak_c3.ci95` centered at `cmax_81` with a hollow tick at `cmax_81` so any gap between `cmax_81` and `cmax_fine` is transparent).
  - **`AUC_0-last` tab**: plots `auc_last` point estimates (no individual CI bars, because V3 does not emit individual `auc_last_ci95`) alongside the population mean band `population.auc_last_mean` + `population.auc_last_ci95`.
- Status: `assumed`
- Sources: `specs/popnca.md` `PNCA-OUT-03`, `PNCA-C3-03`, `PNCA-C3-04`.

### PNCA-UI-09 Bonferroni simultaneous 95% CI overlay formula (display-only)
When the user toggles on the Bonferroni simultaneous overlay (`m = subject.bonferroni_width_mult` or `population.bonferroni_width_mult`):
- For a marginal 95% log-scale interval $[L, U]$ (`ci95.lo`, `ci95.hi`) around center $C = \sqrt{L \cdot U}$ (which equals `auc_inf` for `auc_inf_ci95`, `t_half` for `t_half_ci95`, `peak_v3.cmax` for `peak_v3.ci95`, and `peak_c3.cmax_81` for `peak_c3.ci95`):
  $$h_{\text{marg}} = \frac{1}{2}\ln\!\left(\frac{U}{L}\right), \qquad L_{\text{sim}} = C \cdot \exp(-m \cdot h_{\text{marg}}), \qquad U_{\text{sim}} = C \cdot \exp(+m \cdot h_{\text{marg}}).$$
- Draw `[L_sim, U_sim]` as thin outer whiskers (`tokens.stroke.thin`, `colors.series_other`) extending beyond the marginal bar.
- **Mandatory explanatory banner**: *"Simultaneous Bonferroni intervals widen log half-widths by {m:.4}x ($t_{{0.9875,\nu}}/t_{{0.975,\nu}}$) for joint 95% coverage across two endpoints (`AUC_0-inf` and `Cmax`). Stored marginal 95% CIs are unchanged."*
- Status: `assumed`
- Sources: `specs/popnca.md` `PNCA-C3-04`, `PopNCA_V3_C3_Caladrius_Rust.md` § 6.4.

### PNCA-UI-10 Subject status badges on forest rows & tables
Render compact `tokens.tag_frame()` badges beside subject IDs whenever active:
- `t_half_fallback == true`: warning badge (`colors.warning`) `"t1/2 fallback"` — tooltip: *"Terminal slope unavailable or <= 1e-9; apparent t1/2 used fallback rate max(r_- / T, 1e-6)."*
- `no_quantified_obs == true`: warning badge (`colors.warning`) `"100% BLQ"` — tooltip: *"Subject has zero quantified observations; estimates shrink to population prior and PWRES_max = 0."*
- `failed == true`: error badge (`colors.error`) `"failed"`.
- `peak_status` badge (`not_requested`, `not_applicable`, `computed`, `unavailable`, `failed`) with semantic colouring (`ok` for `computed`, `text_muted` for `not_applicable` / `not_requested`, `warning` for `unavailable`, `error` for `failed`).
- Status: `assumed`
- Sources: `crates/caladrius-popnca/src/lib.rs` (`PeakStatus`, `SubjectOutput`).

---

## 4. Plot 3 — Geometric Compatibility Diagnostic Plot (`PNCA-UI-11`)

### PNCA-UI-11 `AUC_last` vs `t_last * Cmax_C3` scatter and infeasible region
Active whenever at least one subject has `peak_status == "computed"`. For `iv_bolus` (`not_applicable`) or `v3_only` (`not_requested`), show a concise muted info card explaining that geometric compatibility applies only when decoupled C3 extravascular peak estimation is active.
- **Axes**:
  - X-axis: `t_last * Cmax_C3` (`subjects[i].t_last * subjects[i].peak_c3.cmax`, unit = `units.auc`).
  - Y-axis: `AUC_0-last (V3)` (`subjects[i].auc_last`, unit = `units.auc`).
  - Shared range `(0.0, max_val * 1.08)` on both axes (matching `popplots::identity_plot` aspect), linear axes only.
- **Boundary and shading**:
  - Diagonal boundary line $y = x$ ($\Delta_i = 0$, `colors.series_other`, dashed `tokens.stroke.medium`).
  - Shade the upper-left infeasible half-plane ($y > x$, $\Delta_i > 0$) lightly using `colors.error` at low opacity (`alpha ~ 18`) or hatched/tinted polygon, labelled `"Infeasible region: AUC_last > t_last * Cmax_C3"`.
- **Points**:
  - `geom_compat_ok == true`: filled circles (`Tone::Observed` or `colors.ok`).
  - `geom_compat_ok == false` ($\Delta_i > 10^{-12}$): enlarged diamond (`MarkerShape::Diamond`, `Dot::Large`, `colors.error`).
- **Tooltip & caption**:
  - Hover text: `"Subject {id}\nAUC_0-last (V3) = {auc_last}\nt_last * Cmax_C3 = {bound}\ncompatibility_gap = {compatibility_gap} ({OK | EXCEEDS BOUND})"`.
  - Caption: *"Checks the finite-horizon bound $\widehat E_{{i,L}}^{{\rm V3}} \le t_{{L,i}} \widehat M_i^{{\rm C3}}$. Because V3 exposure and C3 peak are decoupled and evaluated on discrete grids, small exceedances can reflect grid discretization or decoupled shape differences. Never applied to AUC_0-inf."*

```text
+-----------------------------------------------------------------------------------+
| Geometric Compatibility (Decoupled V3 Exposure vs C3 Peak Bound)                  |
+-----------------------------------------------------------------------------------+
| AUC_0-last (V3)                                                                   |
|  100 |//// Infeasible (Delta > 0) ////// . '                                      |
|      |//////////////////////////////// . '                                        |
|   50 |/////////////////// <*> S4 /// . '    o S1, S2, S3                          |
|      |////////////////////////// . '     o                                        |
|    0 +-----------------------. '-------------------------> t_last * Cmax_C3       |
|      0                      50                          100                       |
+-----------------------------------------------------------------------------------+
| Caption: Checks finite-horizon bound AUC_0-last <= t_last * Cmax_C3 (not AUC_inf) |
+-----------------------------------------------------------------------------------+
```
- Status: `assumed`
- Sources: `specs/popnca.md` `PNCA-C3-04`, `crates/caladrius-ui/src/popplots.rs` (`identity_plot`).

---

## 5. Plot 4 — Optional Diagonal Proportional Noise Diagnostic (`PNCA-UI-12`)

### PNCA-UI-12 Horizontal `%` interval gauge and mandatory non-adaptation banner
Rendered when `noise_diagnostic` is `Some(...)` (i.e. `settings.noise_diagnostic == true`). If `noise_diagnostic` is `None`, display a single muted line: *"Diagonal noise compatibility diagnostic not run (enable 'Run noise diagnostic' in options)."*
- **Coordinate scale**: horizontal axis in percent proportional noise `100.0 * b` (`%`), domain `[0%, max(70%, 1.15 * 100 * b_max_finite)]`.
- **Visual layers**:
  1. **Operational band `[2%, 60%]`**: soft vertical band (`colors.panel_alt`) with subtle vertical ticks at `2%` and `60%`.
  2. **Compatible interval `[100 * b_min, 100 * b_max]`** (when finite/available): horizontal thick bar (`tokens.stroke.thick * 2.0`, `colors.ok` when `compatible_at_reference` or `within_operational_range`, `colors.warning` when `too_wide` or `out_of_range`).
     - If `b_max_infinite == true` (`b_max == None`): draw bar from `100 * b_min` to the right edge of the plot with an explicit right-pointing arrowhead (`-> ∞`) and label `"[lo%, +∞)"`.
     - If `b_min_infinite == true` (`b_min == None`): show `"+∞"` badge.
  3. **Optimal point `100 * b_opt`**: filled diamond (`MarkerShape::Diamond`, `Dot::Large`, `colors.accent`) on the interval bar, or `b_opt = +∞` pill when `b_opt_infinite == true`.
  4. **Configured `sigma` reference line**: solid vertical line (`tokens.stroke.thick`, `colors.series_selected`) at `100.0 * configured_sigma` with badge `"Configured: {pct}% ({Compatible | Outside})"`.
  5. **Historical 8% tick**: thin dotted vertical tick (`colors.series_other`) at `8%` (`"Hist. 8%"`).

```text
+-----------------------------------------------------------------------------------+
| Diagonal Proportional Noise Diagnostic     Status: [Compatible at reference (8%)] |
+-----------------------------------------------------------------------------------+
|   |   [==== Operational range: 2% to 60% ====]                                    |
|   0%   2%    8% (cfg)     9.7% (opt)     23.2%                  60%               |
|   |----:------|<============◆==============>|--------------------|------> b (%)   |
|               ^                                                                   |
|        Configured = 8.0% (compatible)                                             |
+-----------------------------------------------------------------------------------+
| R^2 min = 0.0230  |  Threshold = 0.0723  |  Ref (8%) = 0.0241  |  V* = 0.0771     |
| Groups used = 1   |  Moment rows m = 6   |  Range = [0.0%, 23.2%]                 |
+-----------------------------------------------------------------------------------+
| (i) Compatibility range under diagonal diagnostic assumptions; exposure           |
|     calculation keeps configured noise.                                           |
+-----------------------------------------------------------------------------------+
```
- **`NoiseStatus` badge mapping**:

| `noise_diagnostic.status` | Badge label | Theme colour token |
|---|---|---|
| `compatible_at_reference` | `Compatible at 8% reference` | `colors.ok` |
| `within_operational_range` | `Within operational range (2–60%)` | `colors.ok` |
| `too_wide` | `Range too wide / unbounded` | `colors.warning` |
| `out_of_range` | `Outside operational range (2–60%)` | `colors.warning` |
| `model_inadequate` | `Diagonal moment model inadequate` | `colors.error` |
| `unavailable_insufficient_data` | `Unavailable (insufficient schedule groups)` | `colors.text_muted` |
| `unavailable_degenerate` | `Unavailable (degenerate variance)` | `colors.text_muted` |
| `solver_failed` | `Diagnostic NNLS solver failed` | `colors.error` |

- **Mandatory clinical wording**: always render `noise_diagnostic.note` (or localized equivalent: *"Compatibility range under diagonal diagnostic assumptions; exposure calculation keeps configured noise."* / *"Plage de bruit compatible avec les hypothèses du diagnostic. Le calcul d'exposition conserve le bruit configuré."*). Never render an "Apply suggested noise" button or hint that `b_opt` is a 95% confidence interval.
- Status: `assumed`
- Sources: `specs/popnca.md` `PNCA-NOI-01`, `PNCA-NOI-02`, `crates/caladrius-popnca/src/noise_diagnostic.rs`, `PopNCA_V3_C3_Caladrius_Rust.md` § 7.4.

---

## 6. Plot 5 — Population Atypicity & Information Panel (`PNCA-UI-13`)

### PNCA-UI-13 Three synchronized diagnostic strips (`part_info`, `d_mahal2`, `pwres_max`)
Three stacked or 3-column horizontal/vertical subject-indexed strips (`tokens.size.residual_plot_height` each), with subject index/label on the X-axis and synchronized hover tooltips:
1. **`Part_info(i)`** (`[0, 1]` scale, Y-range `[0.0, 1.05]`):
   - Points/stems at `(i, subjects[i].part_info)` (`Tone::Selected`).
   - Mandatory info tooltip/caption: *"Quadratic-model AUC variance reduction (`1 - Var_post / Var_prior`). High `Part_info` does NOT equal '% AUC observed' and does not guarantee low estimation error."*
2. **Mahalanobis atypicity $D_i^2$** (`Y >= 0`):
   - Points/stems at `(i, subjects[i].d_mahal2)` (`Tone::Observed`), highlighting subjects with `is_rich == true` vs sparse if tracked in UI state.
   - Tooltip: *"Distance of subject V3 coefficients from population mean scaled by diagonal Omega: D_i^2 = {d_mahal2}."*
3. **Maximum absolute population weighted residual `PWRES_max`** (`Y >= 0`):
   - Horizontal dashed reference guides at `y = 2.0` and `y = 3.0` (`colors.border`, `stroke.thin`).
   - Quantified subjects (`!no_quantified_obs`): filled circles (`Tone::Observed`, `colors.warning` if `pwres_max > 3.0`).
   - Subjects with `no_quantified_obs == true`: distinct hollow triangle or cross at `y = 0.0` (`Tone::Replaced`) with tooltip: *"No quantified observations (100% BLQ): PWRES_max defaults to 0.0."*
- **Non-excluding footer**: *"Atypicity and residual diagnostics are purely informative; no subject is excluded automatically."*
- Status: `assumed`
- Sources: `specs/popnca.md` `PNCA-OUT-02`, `PopNCA_V3_C3_Caladrius_Rust.md` § 5.2.

---

## 7. Summary Page Layout, Stale State, Provenance & Export (`PNCA-UI-14`)

### PNCA-UI-14 Top-to-bottom Pop-NCA analysis page (`UX-FR-02` to `UX-FR-07`)
Mirror `poppage.rs` (`central` -> `stale_banner` -> `setup` -> `error_box` -> `results`):

```text
+===================================================================================+
| [Title: e.g. "Pop-NCA, oral 100 mg, 20 subjects"]              [in validation]    |
| [Stale Banner (when status != Fresh): "Data/options changed..."  [Run again]]     |
+===================================================================================+
| SETUP (collapsible once run; dense top-to-bottom grid)                            |
|   Worksheet: [v cohort_oral (20 subjects, 80 rows) ]                              |
|   Route:     (*) From worksheet  ( ) Oral  ( ) Subcutaneous  ( ) IV bolus         |
|   Dose:      [ auto (from worksheet) ]   LLOQ: [ auto (from BLQ limits) ]         |
|   Residual:  (*) Historical (8%)  ( ) Custom proportional: [ 0.08 ]               |
|   Peak:      (*) C3 Extravascular (NormBatErl 1601-pt)  ( ) V3 Only (81-pt)       |
|   > Advanced: Rich subjects [], Units override, CI seed [42],                     |
|               Dense eval grid [201 pts], [ ] Run diagonal noise diagnostic        |
|   [ Run Pop-NCA ]   (primary_button)                                              |
+-----------------------------------------------------------------------------------+
| WARNINGS / REFUSED SUBJECTS / NOTES (only when non-empty)                         |
|   ! Refused subject S99: missing dose row                                         |
|   i Subject S4: 1 observation row before dose left out (before_dose)              |
+-----------------------------------------------------------------------------------+
| SUMMARY KPI STRIP (4 cards)                                                       |
|  [Pop AUC_inf Mean]   [Pop AUC_last Mean]   [Effective DF]   [Peak / Noise]       |
|  59.3 mg*h/L          51.4 mg*h/L           d_eff = 14.2     C3 Computed          |
|  95% CI [54.1, 65.0]  95% CI [46.9, 55.9]   N = 20           Noise: Compat. 8%    |
+-----------------------------------------------------------------------------------+
| PLOTS WORKSPACE  [Exposure Profiles] [Forest] [Geom. Compat.] [Noise] [Atypicity] |
|   (Active plot panel rendered here; Exposure Profiles shown by default)            |
+-----------------------------------------------------------------------------------+
| SUBJECTS TABLE & EXPORTS                                                          |
|   [Export popnca.subjects CSV]  [Export popnca.curve CSV]  [Export SVG]           |
|   | Subject | AUC_inf [95% CI] | AUC_last | t1/2 [95% CI] | Cmax_V3 | Cmax_C3 ... |
|   > Trace & Algorithmic Provenance (collapsible: v3_ref, c3_norm_bat_erl, rates)  |
+===================================================================================+
```

- **Export integration**:
  - `"Export subjects CSV"` calls `export.table` with `{ "table": "popnca.subjects", "analysis": id }`.
  - `"Export curves CSV"` calls `export.table` with `{ "table": "popnca.curve", "analysis": id }`.
  - `"Export SVG"` saves the active `plot.xy` / panel vector drawing in light theme (`UX-PLOT-01`, `export.plot`), and table columns display the derived units from `PopNcaRun.units` (`auc`, `half_life`, `cmax`).
- **Stale & error handling**:
  - Worksheet or option edits trigger `AnalysisStatus::Stale` and `widgets::stale_banner` with one-click `"Run again"`.
  - Engine refusals (`unsupported_route`, `heterogeneous_dose`, `heterogeneous_lloq`, `censoring_without_lloq`, `incompatible_units`, `singular_matrix`) render in `widgets::error_box` (`UX-REQ-03`).
  - `cohort_fail == true` (`no_positive_quantified_observations`) renders a clear error banner in place of parameter plots while still displaying `noise_diagnostic` status (`unavailable_insufficient_data`) and `warnings`.
- Status: `assumed`
- Sources: `specs/ux.md` `UX-FR-02..07`, `UX-PLOT-01`, `UX-REQ-03`, `crates/caladrius-ui/src/poppage.rs`, `crates/caladrius-ui/src/widgets.rs`, `crates/caladrius-engine/src/export.rs`.
