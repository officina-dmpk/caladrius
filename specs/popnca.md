# Pop-NCA V3 + C3 and Noise Diagnostic: Behaviour Specification

Empirical Bayes population non-compartmental analysis (Pop-NCA) for single-dose pharmacokinetic cohorts (`caladrius-popnca`, `popnca.run`). Written in our own words and formulas from the verified reference specification and the parity-tested Rust engine (`crates/caladrius-popnca`, `crates/caladrius-project`, `crates/caladrius-engine`).

## 0. How to read this file

**Status tags** (`specs/README.md`):
- `confirmed by oracle`: reproduced by versioned parity and invariant tests in `crates/caladrius-popnca/tests/` (`parity_v3.rs`, `parity_c3.rs`, `parity_noise.rs`, `unit_math_invariants.rs`, `edge_cases.rs`, and crate unit tests) against the frozen Python reference implementations (`moteur.py`, `v3_reference.py`, `candidates.py`, `intervalle.py`, `piste14_popnca_core.py`, `piste15_sse_robustness.py`).
- `documented, untested`: specified from the reference design or engine contract, without a dedicated external oracle test.
- `assumed`: an engineering, integration, or UI-facing design convention.

**Rule ids.** `PNCA-<AREA>-<nn>`. Areas: `SCP` (scope and contract), `DAT` (validation and normalization), `BAS` (V3 rate bounds and basis), `M3` (left-censoring and residual variance), `SOL` (cone projection, Newton–ADMM, Laplace-EM), `OUT` (V3 outputs and uncertainty), `C3` (decoupled extravascular peak), `NOI` (diagonal proportional noise diagnostic), `CMD` (engine command and table exports), `DET` (determinism and sealing).

**No vendor names.** No commercial software or vendor name listed in `AGENTS.md` appears anywhere in this specification or in the implementation.

## 1. Notation

| symbol | meaning |
|---|---|
| $N$ | number of retained subjects in the cohort ($i = 0, \dots, N-1$) |
| $t_{ij}, Y_{ij}$ | time since dose and measured concentration for subject $i$, observation $j$ |
| $L$ | common cohort lower limit of quantification (`lloq`, $L \ge 0$; $L > 0$ when any BLQ row exists) |
| $T, S$ | normalization scales: $T = \max_{ij} t_{ij}$, $S = P_{90}$ of positive finite quantified concentrations |
| $u, y, \ell$ | normalized time $t/T$, normalized concentration $Y/S$, normalized LLOQ $L/S$ |
| $t_{L,i}$ | last retained observation time of subject $i$, $\max_j t_{ij}$ (including BLQ rows) |
| $O_i, B_i$ | quantified observation indices and BLQ observation indices of subject $i$ |
| $r_0, \dots, r_7$ | eight geometric rates in normalized time spanning $[r_-, r_+]$ |
| $v_i \in K$ | V3 coefficient vector ($p = 23$ for IV bolus, $p = 39$ for oral/SC) |
| $w_i \in \mathbb{R}_+^{28}$ | C3 auxiliary `NormBatErl` coefficient vector (extravascular only) |
| $a, b$ | normalized additive ($a = 0.004$) and proportional ($b$, default $0.08$) residual error terms |
| $P_*$ | historical reference precision $1 / \max(0.08^2 + 0.004^2, 10^{-6})$, always anchored at $0.08$ |
| $q$ | variance-fraction parameter $b^2 / (1 + b^2) \in [0, 1]$ in the noise diagnostic |

## 2. Scope and Contract (`PNCA-SCP-*`)

### PNCA-SCP-01 Exploratory single-dose population NCA without ODEs
Pop-NCA is an exploratory pre-PopPK cohort estimator of individual and population exposure (`AUC_inf`, `AUC_last`), apparent terminal half-life (`t_half`), and peak exposure (`cmax`, `tmax`) from sparse or dense single-dose concentration-time data. It requires no ODE solver and does not identify compartmental parameters, bioavailability $F$ vs clearance $CL$, or optimal dosing regimens.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/lib.rs`, `PopNCA_V3_C3_Caladrius_Rust.md` § 1.

### PNCA-SCP-02 Supported routes and infusion refusal
Pop-NCA supports single-dose homogeneous cohorts on three routes (`Route`): `iv_bolus`, `oral`, and `subcutaneous` (SC follows the extravascular branch). `iv_infusion` is explicitly refused (`unsupported_route`) and is never treated silently as a bolus. Multi-dose subjects (`doses.len() > 1`) and infusion dose rows (`DoseKind::Infusion`) are refused with explicit errors.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/input.rs`, `crates/caladrius-engine/src/run.rs` (`run_popnca`), `edge_cases.rs`.

### PNCA-SCP-03 Route-dependent estimator matrix (V3 and decoupled C3)
For `iv_bolus`, every output comes from V3 and `peak_status` is `not_applicable`. For extravascular routes (`oral`, `subcutaneous`), when `peak = c3_extravascular` (the default), V3 still computes and freezes all exposure metrics (`auc_inf`, `auc_inf_ci95`, `auc_last`, `t_half`, `t_half_ci95`, `part_info`, `d_mahal2`, `pwres_max`, `curve_v3`, population means and CIs, `d_eff`), while a separate decoupled `C3_Decoupled_V3_NormBatErl` fit produces `peak_c3` and the auxiliary curve `curve_c3`. Enabling `c3_extravascular` or `noise_diagnostic` never mutates any V3 output or RNG draw (`to_bits()` identical).
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/tests/parity_c3.rs` (`assert_v3_outputs_bit_identical`), `crates/caladrius-popnca/tests/parity_noise.rs` (`assert_all_v3_and_c3_bit_identical`).

## 3. Data Validation, Ragged Cohorts, and Normalization (`PNCA-DAT-*`)

### PNCA-DAT-01 Input validation and refusal rules
`prepare_cohort` validates before fitting and refuses with structured `PopNcaError` codes (never panics): empty cohort (`empty_cohort`), subject with zero retained observations (`empty_observations`), non-finite or negative observation or evaluation times (`invalid_time`, `invalid_eval_time`), maximum cohort time $T \le 0$ (`zero_time_scale`), non-finite or non-positive dose (`invalid_dose`), heterogeneous subject doses (`heterogeneous_dose`), negative or non-finite LLOQ (`invalid_lloq`), BLQ row when cohort `lloq <= 0` (`censoring_without_lloq`), heterogeneous row-level LLOQ (`heterogeneous_lloq`), non-finite or negative quantified concentrations (`invalid_concentration`), and non-finite or non-positive `FixedProportional { fraction }` (`invalid_residual`).
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/input.rs`, `crates/caladrius-popnca/tests/edge_cases.rs`.

### PNCA-DAT-02 Ragged cohorts, BLQ preservation, and time sorting
Variable (ragged) sampling schedules per subject are supported natively. Observations within each subject are stably sorted by time (`f64::total_cmp`), with `-0.0` normalized to `+0.0`. Duplicate timestamps emit a non-fatal warning and are retained. Missing concentrations (`ObservationStatus::Missing`) are dropped before fitting; BLQ rows (`is_blq == true`) are never substituted with `LLOQ / 2` and are never inferred from numeric equality with `lloq`. Each subject's `t_last` equals $\max_j t_{ij}$ over all retained rows including BLQ rows.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/input.rs`, `crates/caladrius-engine/src/run.rs`, `crates/caladrius-popnca/tests/edge_cases.rs`.

### PNCA-DAT-03 All-BLQ single subjects vs 100% BLQ cohort failure
A single 100%-BLQ subject inside a cohort that has positive quantified measurements in other subjects remains in the cohort with `no_quantified_obs = true`, `pwres_max = Some(0.0)`, a warning, and population-shrunk estimates. If the entire cohort has zero positive quantified observations (`y_scale` absent), `cohort_fail` is `true`, `failure_reason` is `Some("no_positive_quantified_observations")`, all subject estimates are `None` (`failed = true`, `peak_status = unavailable` for EV when C3 was requested), and the optional noise diagnostic reports `unavailable_insufficient_data`.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/lib.rs` (`build_failed_output`), `crates/caladrius-popnca/tests/edge_cases.rs`.

### PNCA-DAT-04 Scale normalization and no double dose multiplication
Physical inputs are normalized using $T = \max_{ij} t_{ij}$ and $S = P_{90}\{Y_{ij} \text{ finite, } > 0, \text{ not BLQ}\}$, computed by exact linear percentile interpolation at zero-based index $0.9(n - 1)$ on sorted values. Normalized coordinates are $u = t / T$, $y = Y / S$, and $\ell = L / S$. Physical concentration predictions equal $S \cdot \hat{c}(u)$ and physical AUCs equal $S \cdot T$ times the normalized integral. Because the cohort shares one reference dose (`dose / d_ref == 1.0`), AUCs are never multiplied by `dose` a second time.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/input.rs` (`numpy_percentile`), `crates/caladrius-popnca/tests/unit_math_invariants.rs` (`analytical_auc_matches_dense_quadrature_without_double_dose_scaling`).

## 4. V3 Rate Bounds and Positive Exponential Basis (`PNCA-BAS-*`)

### PNCA-BAS-01 Collective terminal rate estimation and curvature factor
Once per cohort, `estimate_rate_bounds` determines $u_{\min+}$, the smallest strictly positive quantified time in normalized units (fallback $0.05$). For each subject with at least one positive quantified observation, let $p_i$ be the normalized time of the first maximum among positive quantified observations and $l_i = t_{L,i}/T$. Terminal candidate rows use $u \ge p_i + 0.25\max(l_i - p_i, 0)$ (requiring $\ge 2$ positive quantified rows, or $\ge 1$ positive quantified and $\ge 1$ BLQ), falling back to $u \ge p_i$ under the same count rule, or skipping the subject from this step.
With $z = \ln\max(y, 10^{-8})$, $z_L = \ln\max(\ell, 10^{-6})$, and fixed log dispersion $s = 0.35$: if fewer than 3 quantified terminal rows exist across retained subjects, $k_z = 3.0$; otherwise the cohort negative log-likelihood $F(k, a)$ (initialized at $a_i = \operatorname{mean}_{O_i}(z + ku)$ with 3 Newton updates in $a_i$ when $B_i \ne \varnothing$) is evaluated on 14 geometric rates in $[0.4, 18.0]$, bracketed at the first minimum, and refined by 8 golden-section steps ($\varrho = (\sqrt{5}-1)/2$) to $k_z = 0.5(a + b)$.
Independently, for each subject with $\ge 4$ positive quantified points at $u \ge p_i$, the opposite log-slopes $s_e, s_l$ on the first and last $\max(2, \lfloor n/2 \rfloor)$ points (zero if $\sum(u-\bar u)^2 < 10^{-9}$) yield $\operatorname{clip}(s_l/s_e, 0.2, 1.5)$ when $s_e > 0.2$ and $s_l > 0.1$. With $R$ the list of such ratios, $c_{\text{curv}} = 0.50$ if $R = \varnothing$, else $\operatorname{clip}(0.35 + 0.30\,\operatorname{median}(R), 0.40, 0.65)$. Then:
$$r_- = \max(\operatorname{clip}(c_{\text{curv}} k_z, 0.35, 5.0), 0.05), \quad r_+ = \max\!\left(2.5 r_-,\ \operatorname{clip}\!\left(\max\!\left(25.0, \frac{2.5}{\max(u_{\min+}, 0.01)}\right), 25.0, 250.0\right)\right).$$
The 8 geometric rates are $r_j = r_- (r_+ / r_-)^{j/7}$ for $j = 0, \dots, 7$.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/basis.rs` (`estimate_rate_bounds`), `parity_v3.rs`.

### PNCA-BAS-02 V3 design matrix, cone $K$, and strict $u > 0$ convention
For $u > 0$, the normalized V3 curve is:
$$c_i(u) = d_{i0} e^{-r_0 u} + d_{i1} e^{-r_1 u} + z(u)^\top W_i z(u) + \sum_{q=0}^{15} b_{iq} \max\!\big(e^{-\beta_q u} - e^{-(\beta_q + \alpha_q) u}, 0\big),$$
where $z_j(u) = e^{-r_{j+2} u / 2}$ ($0 \le j < 6$), $d_i \in \mathbb{R}_+^2$, $W_i = W_i^\top \succeq 0$ ($6 \times 6$ positive semidefinite), and $b_i \in \mathbb{R}_+^{16}$ (empty sum for `iv_bolus`). For extravascular routes, the 16 Bateman atoms use outer $\beta \in \operatorname{geomspace}(r_-, \min(0.5 r_+, \max(8 r_-, 2 r_-)), 4)$ and inner $\alpha \in r_- \{0.5, 1.5, 4.0, 12.0\}$.
Coefficients are packed in zero-based order $v_i = (d_0, d_1, W_{00..55}, \sqrt{2}\,W_{jk\ (j<k)}, b_0..b_{15})$ with row-major strict upper triangle $(0,1), \dots, (4,5)$, giving dimension $p = 23$ (`iv_bolus`) or $p = 39$ (extravascular). At $u \le 0$, $X(t) = 0$ strictly (so `curve_v3` evaluates to $0.0$ at $t = 0$ even for IV bolus), while the analytical right-hand limit $C(0^+)$ (`peak_v3.c_0_plus`) is reported separately.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/basis.rs` (`build_real_basis`, `design_row_real`, `eval_c_0_plus_real`), `unit_math_invariants.rs`.

### PNCA-BAS-03 Analytical V3 integrals and penalty vectors
Using the packing operator $\mathcal{P}(f)$ matching `PNCA-BAS-02`, $h_0 = \mathcal{P}(1/r)$, $h_{\text{tail}}(a) = \mathcal{P}(e^{-ra}/r)$, and $h_{\text{part}}(a) = h_0 - h_{\text{tail}}(a)$ give exact analytical exposures without numerical quadrature:
$$E_i = \max(S T h_0^\top v_i, 10^{-12}), \qquad E_{i,L} = \max\!\big(S T h_{\text{part}}(\max(t_{L,i}/T, 10^{-6}))^\top v_i,\ 0.0\big).$$
The linear penalty vector uses $\tau = [1_8, 0_{15}, 0.5_{16}]$ and $h_{\text{tail}}(1.0)$.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/basis.rs` (`moment_vectors_real`), `unit_math_invariants.rs`.

## 5. M3 Left-Censoring and Residual Variance (`PNCA-M3-*`)

### PNCA-M3-01 Four-branch M3 normal log-CDF, inverse Mills ratio, and curvature
For $z = (\ell - c) / s_B$, `m3::norm_stats(z)` returns $(\log \Phi(z),\ M(z) = \varphi(z)/\Phi(z),\ J(z) = M(z)(M(z)+z))$ stably over all finite $z \in \mathbb{R}$ using `caladrius_math::{erfc, exp, log, log1p}`:
- $z > 37$: $p_c = \tfrac{1}{2}\operatorname{erfc}(z/\sqrt{2})$, returns $(-p_c, 0, 0)$.
- $0 \le z \le 37$: $p_c = \tfrac{1}{2}\operatorname{erfc}(z/\sqrt{2})$, $p = 1 - p_c$, $\log\Phi = \operatorname{log1p}(-p_c)$, $M = \exp(-z^2/2 - \tfrac{1}{2}\ln(2\pi)) / p$, $J = M(M+z)$.
- $-8 \le z < 0$: $p = \tfrac{1}{2}\operatorname{erfc}(-z/\sqrt{2})$, $\log\Phi = \ln p$, $M = \exp(-z^2/2 - \tfrac{1}{2}\ln(2\pi)) / p$, $J = M(M+z)$.
- $z < -8$: $x = -z$, 50-step Laplace continued fraction $r \gets k / (x + r)$ for $k = 50, \dots, 1$, $\text{denom} = x + r$, returns $(-x^2/2 - \tfrac{1}{2}\ln(2\pi) - \ln(\text{denom}),\ \text{denom},\ \text{denom}\cdot r)$.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/m3.rs` (`m3_branches_and_finite_difference_derivative`).

### PNCA-M3-02 Configurable proportional residual noise with historical $P_*$
Normalized additive noise is fixed at $a = 0.004$. Proportional noise is $b = 0.08$ for `ResidualPolicy::Historical` or `b = fraction` for `ResidualPolicy::FixedProportional { fraction }` ($> 0$). Crucially, the regularization reference precision $P_*$ always stays anchored to the historical $0.08$ (`p_star_sigma = 0.08`):
$$P_* = \frac{1}{\max(0.08^2 + 0.004^2, 10^{-6})}, \qquad w_{\text{cap}} = 50 P_*, \qquad c_f = \max(\ell \text{ if cohort has BLQ else } 0, 0.05),$$
$$V(x) = \max\!\big(a^2 + b^2 \max(x, c_f)^2,\ 10^{-8}\big), \quad w_{ij} = \min(1/V(y_{ij}), w_{\text{cap}}), \quad s_B = \max\!\left(\sqrt{a^2 + (b\max(\ell, 10^{-6}))^2},\ 10^{-6}\right).$$
Therefore `FixedProportional { fraction: 0.08 }` reproduces `Historical` bit-for-bit, while other values of `fraction` update $V(x)$, $s_B$, IRLS weights, and `pwres_max` while preserving $P_*$.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/v3.rs`, `crates/caladrius-popnca/src/solver.rs`, `crates/caladrius-popnca/tests/parity_v3.rs`, `crates/caladrius-popnca/src/lib.rs` (`cell30_matches_v3_c3_intervalle_and_sigma15`).

## 6. Conic Projection, Newton–ADMM, and 4-Pass Laplace-EM (`PNCA-SOL-*`)

### PNCA-SOL-01 Regularization and conditional individual subproblem
With $\lambda = 0.003$, $d = \lambda P_*$, $p_{\text{lin}} = d\,[0.25\,\tau + 0.50\,h_{\text{tail}}(1)]$, and prior precision $P = \operatorname{diag}(\mu_j + d)$ where $\mu_j = \operatorname{clip}(1/\omega_j, 0.25 P_*, 40 P_*)$, each subject solves:
$$\min_{v \in K}\ \tfrac{1}{2}\sum_{O_i} w_{ij}(y_{ij} - x_{ij}^\top v)^2 - \sum_{B_i} \log\Phi\!\left(\frac{\ell - x_{ij}^\top v}{s_B}\right) + \tfrac{1}{2}(v - \bar{v})^\top P(v - \bar{v}) + p_{\text{lin}}^\top v.$$
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/v3.rs`, `parity_v3.rs`.

### PNCA-SOL-02 Euclidean cone projection $\Pi_K$
$\Pi_K$ clamps $d_0, d_1$ and $b_0, \dots, b_{15}$ to $\ge 0$, decodes the $6 \times 6$ symmetric fast matrix $W$ (dividing `8..23` by $\sqrt{2}$), computes cyclic Jacobi eigendecomposition $W = Q\operatorname{diag}(\eta)Q^\top$, clamps $\eta_k \gets \max(\eta_k, 0)$, reconstructs $Q\operatorname{diag}(\eta)Q^\top$, and re-encodes the diagonal and $\sqrt{2}$ upper-triangular entries.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/basis.rs` (`proj_real_cone`), `unit_math_invariants.rs`.

### PNCA-SOL-03 Newton–ADMM linear caching and exact iteration budgets
For quadratic subproblems $\min_{v \in K} \tfrac{1}{2}v^\top G v - b^\top v$, `G` is symmetrized, $\rho = \max(10^{-3}, 0.5\sqrt{\max(\min_j G_{jj}, 10^{-6})\max(0.5\operatorname{tr}G, 1)})$, and `(G + rho * I)` is factored once (Cholesky $LL^\top$, with symmetric `invert_sym` fallback) and reused across ADMM steps with over-relaxation $\alpha = 1.6$. Singular or non-finite linear solves return `PopNcaError::SingularMatrix` (never panic or inject silent jitter). Early stopping checks at step indices $k = 4, 8, 12, \dots$ whether $\|z^+ - z\|_2 < 10^{-5}(1 + \|z^+\|_2)$ and $\|v - z^+\|_2 < 10^{-5}(1 + \|z^+\|_2)$.
When BLQ rows exist, each outer Newton step recomputes quadratic BLQ terms $G \gets G_{\text{base}} + \sum p_b x x^\top$, $b \gets b_{\text{base}} + \sum x(p_b c - M(\xi)/s_B)$ at the current $z$, scales dual $u \gets u \cdot (\rho_{\text{old}}/\rho_{\text{new}})$, and preserves exact budgets:
- Pooled initialization: 32 ADMM steps with early stop (no BLQ), or 4 Newton $\times$ 14 ADMM with early stop (BLQ).
- Individual E-step: 24 ADMM steps with early stop (no BLQ), or 4 Newton $\times$ 14 ADMM with **no early stop** (`early_stop_inner = false`, even for subjects with 0 BLQ rows when the cohort has BLQ).
- Population M-step: 36 ADMM steps with early stop.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/solver.rs`, `parity_v3.rs`.

### PNCA-SOL-04 Initialization and exact 4-pass Laplace-EM sequence
Pooled initialization solves on all cohort rows with $m = 0$, $P = \max(d, 0.05 P_*)I$, and zero start to yield $\bar{v}^{(0)}$, setting $v_i^{(0)} = \bar{v}^{(0)}$ and $\omega_j^{(0)} = \max([0.35\max(|\bar{v}_j^{(0)}|, 0.05)]^2, 10^{-3})$. Let $\mathcal{R}$ be the `is_rich` subject subset (or all subjects if none is marked rich). Then exactly four passes $k = 0, 1, 2, 3$ execute in order (no 5th E-step):
- **A (E-step)**: solve each subject $i$ with $P^{(k)} = \operatorname{diag}(\mu^{(k)} + d)$ centered at $\bar{v}^{(k)}$, starting from $v_i^{(k)}$, yielding $v_i^{(k+1)}$.
- **B (IRLS weights, $k < 3$ only)**: update quantified variances by averaging $v_{\text{obs}} \gets \tfrac{1}{2}v_{\text{obs}} + \tfrac{1}{2}V(\max(x^\top v_i^{(k+1)}, 0))$ and $w \gets \min(1/v_{\text{obs}}, w_{\text{cap}})$.
- **C (Laplace Hessian)**: form $H_i = G_{i,O}^{(k)} + P^{(k)} + \sum_{B_i} p_b x x^\top$ and $A_i = \operatorname{sym}(H_i)^{-1}$.
- **D (Variance update over $\mathcal{R}$)**: $e_j = |\mathcal{R}|^{-1}\sum_{i\in\mathcal{R}}[(v_{ij}^{(k+1)} - \bar{v}_j^{(k)})^2 + \max((A_i)_{jj}, 0)]$ and $\omega_j^{(k+1)} = \operatorname{clip}(\max(e_j, [0.10\max(|\bar{v}_j^{(k)}|, 0.01)]^2), 10^{-5}, 4)$.
- **E (GLS M-step)**: stack quantified rows (variance $1/\max(w^{\text{new}}, 10^{-12})$) and active BLQ pseudo-observations ($J(\xi) > 10^{-8}$, $y_b^* = c - s_B M(\xi)/J(\xi)$, variance $1/\max(p_b, 10^{-12})$); skip subjects with 0 active rows; form $V_i^* = \operatorname{diag}(D_i^*) + X_i^* \Omega^{(k+1)} X_i^{*\top}$, $G_{\text{pop}} = dI + \sum_i X_i^{*\top}(V_i^*)^{-1} X_i^*$, $h_{\text{pop}} = -p_{\text{lin}} + \sum_i X_i^{*\top}(V_i^*)^{-1} y_i^*$; solve over $K$ from $\bar{v}^{(k)}$ to get $\bar{v}^{(k+1)}$ and update $\mu^{(k+1)}$.
Final retained state: $v_i^{(4)}$, $H_i, A_i$, $P^{(3)}$, $\bar{v}^{(4)}, \Omega^{(4)}$, and $A_{\text{pop}} = \operatorname{sym}(G_{\text{pop}}^{-1})$.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/v3.rs` (`fit_v3`), `parity_v3.rs`.

## 7. V3 Outputs, Diagnostics, and Uncertainty (`PNCA-OUT-*`)

### PNCA-OUT-01 V3 peak, half-life, and fallback flag
`peak_v3` evaluates $\max(0, S X(t) v_i^{(4)})$ on 81 uniform points on $[0, T]$, taking the first argmax (`cmax >= 1e-12`, `tmax`) and storing `c_0_plus = C(0+)`.
With $l = t_{L,i}$ and $t_m = \text{peak\_v3.tmax}$, the terminal window $[s, e]$ is $e = \max(l, t_m + 0.25 T)$ if $t_m \ge 0.90 l$ else $l$, and $s = \max(t_m + 0.5\max(e - t_m, 0), 0.65 e)$ (if $e \le s + 10^{-6}$, $s = \max(t_m, 0.5 e)$). Points of the 81-point grid in $[s, e]$ (or the last 10 points if $< 3$) with $C > \max(10^{-6} C_{\max,81}, 10^{-12})$ are regressed log-linearly when $\ge 3$ points and $\sum(t-\bar t)^2 > 10^{-12}$. If unavailable, non-finite, or $\hat k \le 10^{-9}$, `t_half_fallback = true` and $\hat k = \max(r_- / T, 10^{-6})$; then $t_{1/2} = \ln 2 / \max(\hat k, 10^{-9})$. Because this slope comes from a reconstructed cohort curve, it must be labeled an apparent half-life rather than a mechanistic elimination rate.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/v3.rs` (`eval_peak_on_grid`, `compute_thalf_from_grid`), `parity_v3.rs`.

### PNCA-OUT-02 Information reduction (`part_info`), atypicity ($D_i^2$, $d_{\text{eff}}$), and `pwres_max`
$$\operatorname{Part}_{\text{info},i} = 1 - \frac{\max(0, h_0^\top A_i h_0)}{\max(\sum_j h_{0j}^2 / P_{jj}^{(3)}, 10^{-18})}, \quad D_i^2 = \sum_j \frac{(v_{ij}^{(4)} - \bar{v}_j^{(4)})^2}{\max(\omega_j^{(4)}, 10^{-8})}, \quad d_{\text{eff}} = \sum_j \frac{\omega_j^{(4)}}{\omega_j^{(4)} + \operatorname{med}_{i\in\mathcal{R}}\max((A_i)_{jj}, 0)}.$$
High `part_info` measures quadratic-model AUC variance reduction and must never be interpreted as "% AUC observed". For `pwres_max`, on quantified rows $O_i$ with normalized population prediction $\bar c = X_O \bar v^{(4)}$, form lower Cholesky $L L^\top = \operatorname{diag}(V(\bar c)) + X_O \Omega^{(4)} X_O^\top + 10^{-12}I$ and compute $\|L^{-1}(y_O - \bar c)\|_\infty$, or `0.0` with `no_quantified_obs = true` when $O_i = \varnothing$. Diagnostics never exclude subjects automatically.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/v3.rs`, `parity_v3.rs`.

### PNCA-OUT-03 Marginal 48-draw CIs, 41-pt grids, and Student-$t$ table
Using $\Sigma_i = \operatorname{sym}(A_i + A_{\text{pop}}) = Q\operatorname{diag}(\eta)Q^\top$ and $R_i = Q\operatorname{diag}(\sqrt{\max(\eta, 10^{-10})})$, 48 standard normal draws $\epsilon_{ir} \in \mathbb{R}^p$ per subject in `(subject, draw, coefficient)` order yield $v_{ir}^* = \Pi_K(v_i^{(4)} + R_i \epsilon_{ir})$. Sample standard deviations ($\text{ddof}=1$) are clamped via $B(s) = \operatorname{clip}(s, 10^{-4}, 2.0)$:
- `auc_inf_ci95`: $E_{ir}^* = \max(ST h_0^\top v_{ir}^*, 10^{-12})$, $s_E = B(\max\{\operatorname{sd}_r(\ln E_{ir}^*), \sqrt{\max(h_0^\top \Sigma_i h_0, 0)} / (2\max(h_0^\top v_i^{(4)}, 10^{-12}))\})$.
- `peak_v3.ci95`: draws evaluated on a **41-point** uniform grid on $[0, T]$ (floored at $10^{-12}$), $s_M = B(\operatorname{sd}_r(\ln \max_t C_{ir}^*(t)))$, centered at 81-pt `peak_v3.cmax`.
- `t_half_ci95`: on the 41-point grid, points with $t \ge \max(0.60 T, t_m)$ (or last 10 points if $< 4$) yield $\hat k_{ir}$ (denominator floored at $10^{-12}$), $t_{ir}^* = \ln 2 / \max(\hat k_{ir}, 0.25 r_- / T)$, $s_H = B(\operatorname{sd}_r(\ln t_{ir}^*))$.
Marginal bounds are $\hat\theta \exp(\pm q s)$ where $q = t_{0.975, \max(1, N-1)}$ uses the 23-knot Annexe A table (`df` in $\{1..10, 12, 15, 19, 20, 25, 30, 40, 50, 70, 100, 150, 250, 500\}$) with linear interpolation in $1/\text{df}$ and `1.959963984540054` for $\text{df} > 500$. Population mean CIs for `auc_inf` and `auc_last` use $\bar E \pm q \operatorname{sd}(E_i)/\sqrt{N}$ on the arithmetic scale (zero half-width if $N = 1$).
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/v3.rs`, `crates/caladrius-popnca/src/linalg.rs` (`T975_KNOTS`), `parity_v3.rs` (`run_with_perturbations`).

## 8. Decoupled Extravascular Peak C3 (`PNCA-C3-*`)

### PNCA-C3-01 `NormBatErl` 28-atom unit-area basis ($C(0^+) = 0$)
For extravascular cohorts (`oral`, `subcutaneous`) with `PeakPolicy::C3Extravascular`, `C3_Decoupled_V3_NormBatErl` builds a 28-column basis on V3's $(T, S, r_-, r_+)$:
- `0..16` (16 unit-area Bateman atoms): outer $\beta \in \operatorname{geomspace}(r_-, \min(0.5 r_+, \max(8 r_-, 2 r_-)), 4)$, inner $\alpha \in r_- \{0.5, 1.5, 4.0, 12.0\}$; for $u > 0$, $\frac{\beta(\beta+\alpha)}{\alpha}\max(e^{-\beta u} - e^{-(\beta+\alpha)u}, 0)$, and $0$ for $u \le 0$.
- `16..28` (12 unit-area Erlang atoms): outer $n \in (3, 6, 12)$, inner $u^* \in \operatorname{geomspace}(0.10, 0.85, 4)$, $\lambda = (n - 1)/u^*$; for $u > 0$, $\exp(n\ln\lambda - \ln((n-1)!) + (n-1)\ln u - \lambda u)$ if exponent $> -700$ else $0$, and $0$ for $u \le 0$.
Every atom satisfies $\psi_j(0^+) = 0$, $\int_0^\infty \psi_j(u)\,du = 1$, and $w_i \in \mathbb{R}_+^{28}$.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/basis.rs` (`build_norm_bat_erl_spec`), `unit_math_invariants.rs`, `parity_c3.rs`.

### PNCA-C3-02 Exact analytical $H^1$ Gram matrix `R_hyb` and 4-pass Laplace-EM
Using $\int_0^\infty u^m e^{-\rho u}\,du = m! / \rho^{m+1}$ in log-space, the exact $28 \times 28$ $H^1$ Gram matrix $G_{H^1}$ is symmetrized, projected onto $S_+^{28}$ via Jacobi `eigh` ($\eta \gets \max(\eta, 0)$) to $G_+$, trace-normalized to $G_{\text{norm}} = \frac{28}{\max(\operatorname{tr}(G_+), 10^{-12})} G_+$, and blended into $R_{\text{hyb}} = \operatorname{sym}(0.5 I_{28} + 0.5 G_{\text{norm}})$.
With `Q_L2 = 0.003 * P_* * R_hyb` (centered at `0`), $\tau = 0.5 \cdot \mathbf{1}_{28}$, exact $h_{\text{tail}}(1)$, and `Q_init = Q_L2 + 0.05 * P_* * I_28`, C3 runs the same 4-pass Laplace-EM Newton–ADMM over $\mathbb{R}_+^{28}$ (E-step prior $P_{\text{prior}} = \operatorname{diag}(\mu^{(k)}) + Q_{L2}$ with $\mu^{(k)}$ centered at $\bar{v}^{(k)}$ and $Q_{L2}$ centered at `0`; M-step GLS initialized at $H_{\text{marg}} = Q_{L2}$ and $b_{\text{marg}} = -p_{\text{lin}}$ skipping subjects with 0 active rows).
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/basis.rs` (`compute_exact_h1_gram`), `crates/caladrius-popnca/src/peak_c3.rs`, `parity_c3.rs`.

### PNCA-C3-03 Fine 1601-point peak, 81-point CI center, and `use_delta_floor = false`
`peak_c3.cmax` and `peak_c3.tmax` are evaluated on **1601 uniform points** on $[0, T]$ (first argmax, $\ge 10^{-12}$); `discretization_abs_err` and `discretization_rel_err_pct` compare against a 3201-point grid; `c_0_plus = 0.0`. The 48 posterior draws from $\operatorname{sym}(H_{\text{inv}, i} + \text{cov}_{\text{pop}})$ are projected onto $\mathbb{R}_+^{28}$ and evaluated on **41 uniform points** on $[0, T]$ (`use_delta_floor = false`: no second-order delta floor is added to `se_log_cmax`). The marginal 95% CI `peak_c3.ci95` is centered at `cmax_81` ($\text{cmax}_{81}\exp(\pm q_{0.975} s_M)$), while both `cmax` (1601-pt) and `cmax_81` are returned explicitly.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/peak_c3.rs`, `parity_c3.rs`.

### PNCA-C3-04 Geometric compatibility check and Bonferroni simultaneous multiplier
Every non-negative curve bounded by $M$ on $[0, t_{L,i}]$ satisfies $\int_0^{t_{L,i}} C(t)\,dt \le t_{L,i} M$. Because V3 exposure and C3 peak are decoupled, Caladrius reports:
$$\text{compatibility\_gap}_i = \widehat{E}_{i,L}^{\text{V3}} - t_{L,i}\,\widehat{M}_i^{\text{C3}}, \qquad \text{geom\_compat\_ok}_i = (\text{compatibility\_gap}_i \le 10^{-12}).$$
This finite-horizon bound is never applied to `auc_inf`, and an exceedance is never silently corrected by renormalizing either curve.
For joint 95% simultaneous coverage across two marginal intervals (`auc_inf` and `cmax`), the engine computes the dynamic Student-$t$ Bonferroni multiplier (16-pt Gauss-Legendre CDF + bisection + Newton):
$$m_{\text{Bonf}} = \frac{t_{0.9875,\ \max(1, N-1)}}{t_{0.975,\ \max(1, N-1)}}$$
(`bonferroni_width_mult`), leaving marginal 95% intervals unmodified in `ci95` so callers can apply $m_{\text{Bonf}}$ on log half-widths without double-inflating.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/peak_c3.rs`, `crates/caladrius-popnca/src/linalg.rs` (`student_t_quantile`), `parity_c3.rs`.

## 9. Optional Diagonal Proportional Noise Diagnostic (`PNCA-NOI-*`)

### PNCA-NOI-01 Schedule grouping, censored `_moments`, and non-adaptation
When `noise_diagnostic = true`, `run_noise_diagnostic` executes independently after V3/C3 using V3's $S$, $a_{\text{phys}} = 0.004 S$, $T$, and $(r_-, r_+)$ (clamping $r_- \ge 0.05$) without mutating V3/C3 outputs or RNG state:
1. Group subjects by exact sampling-time vector (with `-0.0` normalized to `+0.0`). Retain groups with $n \ge 5$ subjects and time columns with $\text{BLQ fraction} \le 0.40$ and $\ge 4$ quantified observations; require $k \ge 2$ retained time columns.
2. Within each group, compute `_moments`: if BLQ rows exist, build subject proxy from completely quantified columns (or 0 if none) and run 12 Tobit EM steps with `m3::norm_stats` to estimate conditional expectations $w_{ij}$ and conditional variances $v_{ij}$; reject the group if any column mean $\bar w_j \le a_{\text{phys}}$ or $d_j = 1 + \frac{n-1}{n} K_{jj} - (a_{\text{phys}}/\bar w_j)^2 \le 0$.
3. Stack standardized upper-triangular pairs ($j \le l$) weighted by $\sqrt{(2 - \delta_{jl})(n - 1)}$ into $(B, v, z)$ and accumulate $V_* = \sum_{\text{groups}}[(\operatorname{tr}\tilde S)^2 + \|\tilde S\|_F^2]$. Drop zero-norm columns of $B$ and normalize remaining columns to unit $L_2$ norm.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/noise_diagnostic.rs`, `parity_noise.rs`.

### PNCA-NOI-02 Lawson–Hanson NNLS profile, infinite bounds, and statuses
Using pure-Rust Lawson–Hanson NNLS (`maxiter = 3000`) on $R(q) = \min_{\gamma \ge 0} \|B\gamma + qv - z\|_2^2$ ($0 \le q \le 1$), solve jointly with $[B, v/\|v\|]$ to get $q_{\text{opt}} = \min(\hat c_{\text{last}}/\|v\|, 1)$ and $R_{\min} = R(q_{\text{opt}})$, threshold $\tau = R_{\min} + 1.96^2 V_* / m$, and find $[q_l, q_h]$ via endpoint check ($0.0, 1.0$) and 26 bisection steps per side. Convert $b = \sqrt{q / (1 - q)}$ using nullable `Option<f64>` plus explicit `b_min_infinite`, `b_max_infinite`, and `b_opt_infinite` flags whenever $q \ge 1$ (never serializing `f64::INFINITY` in JSON).
Status precedence (`NoiseStatus`):
1. `unavailable_insufficient_data` (no valid groups / $m = 0$ / $y_{\text{scale}}$ absent),
2. `unavailable_degenerate` ($V_* \le 10^{-20}$ or $\|v\|_2 \le 0$),
3. `solver_failed` (NNLS non-convergence or non-finite),
4. `model_inadequate` ($R_{\min} > 4 V_*$),
5. `compatible_at_reference` ($R(q_{0.08}) \le \tau$),
6. `too_wide` ($b_{\min} = 0$, any infinite bound, or $b_{\max} > 2 b_{\min}$),
7. `out_of_range` ($b_{\min} < 0.02$ or $b_{\max} > 0.60$),
8. `within_operational_range` (bounded inside $[0.02, 0.60]$).
`compatible_with_configured` tests $R(q_{\text{configured\_sigma}}) \le \tau$ independently. The diagnostic never adapts `configured_sigma` automatically.
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/noise_diagnostic.rs`, `parity_noise.rs`.

## 10. Engine Command and Table Exports (`PNCA-CMD-*`)

### PNCA-CMD-01 `popnca.run` command and worksheet dataset extraction
`popnca.run` takes `worksheet` (required) and optional `analysis`, `name`, `route`, `dose`, `lloq`, `rich_subjects`, `units` (`PopNcaUnits { time, concentration, dose }`), `residual`, `peak`, `noise_diagnostic`, `ci_seed` (default `42`), and `eval_times`.
Unlike `fit.run` (which drops BLQ rows), `run_popnca` reads `ws.dataset()` directly so BLQ rows (`ObservationStatus::Blq`) and their limits are preserved. Subjects refused by `ws.refused_subjects(&ds)` are excluded and recorded in `refused_subjects`. In `Event` layout, dose time is subtracted and pre-dose rows (`t < dose.time`) are dropped with a note (`before_dose`). Units are checked before execution (`mass_mismatch`, `dose_per_body_size`, and molar concentration paired with mass dose return `incompatible_units`; missing units are allowed); valid units populate derived `auc`, `half_life`, and `cmax` units in `PopNcaRun.units`.
- Status: `documented, untested` (covered by engine unit tests in `crates/caladrius-engine/src/tests.rs`, `caladrius-cli`, and `caladrius-mcp`; no external R/PKNCA oracle covers command wrapping).
- Sources: `crates/caladrius-project/src/analysis.rs` (`PopNcaSpec`, `PopNcaRun`, `PopNcaUnits`), `crates/caladrius-engine/src/commands/popnca.rs`, `crates/caladrius-engine/src/run.rs` (`run_popnca`).

### PNCA-CMD-02 `export.table` (`popnca.subjects` and `popnca.curve`)
`export.table` exposes two Pop-NCA tables:
- `popnca.subjects`: columns `subject`, `auc_inf`, `auc_inf_lo95`, `auc_inf_hi95`, `auc_last`, `t_half`, `t_half_lo95`, `t_half_hi95`, `t_half_fallback`, `part_info`, `d_mahal2`, `pwres_max`, `cmax_v3`, `tmax_v3`, `cmax_v3_lo95`, `cmax_v3_hi95`, `cmax_c3`, `cmax_c3_81`, `tmax_c3`, `cmax_c3_lo95`, `cmax_c3_hi95`, `peak_status`, `compatibility_gap`, `geom_compat_ok`, `bonferroni_width_mult`, `c0_plus_v3`.
- `popnca.curve`: columns `subject`, `curve_kind` (`"v3"` or `"c3"`), `time`, `conc`.
- Status: `documented, untested`
- Sources: `crates/caladrius-engine/src/export.rs`, `crates/caladrius-engine/src/schema.rs`.

## 11. Cross-Platform Determinism and Sealing (`PNCA-DET-*`)

### PNCA-DET-01 `caladrius-math` transcendentals (`erf`, `erfc`) and `SplitMix64 + Box–Muller`
`caladrius-popnca` (L0), `caladrius-project` (L1), and `caladrius-engine` (L2) forbid `std` platform-dependent math via `clippy.toml` and delegate all elementary functions (`exp`, `expm1`, `log`, `log1p`, `sqrt`, `cos`, `sin`, `erf`, `erfc`) to `caladrius-math`, where `erf` and `erfc` match `libm 0.2.16` bit-for-bit. CI sampling uses pure-Rust `SplitMix64` (`0x9E37_79B9_7F4A_7C15` Weyl step, `0xBF58_476D_1CE4_E5B9` / `0x94D0_49BB_1331_11EB` mixer) with open-interval `(0, 1)` Box–Muller (`rng_spec = "splitmix64-box-muller-v1"`).
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-math/src/transcendental/erf.rs`, `crates/caladrius-math/tests/bits_against_libm.rs`, `crates/caladrius-popnca/src/rng.rs`, `AGENTS.md` rule 10.

### PNCA-DET-02 Sealed outputs free of clock/version provenance and WASM parity
`PopNcaOutput`, `PopNcaRun`, and `AnalysisTrace` contain only deterministic algorithmic provenance (`v3_algorithm`, `c3_algorithm`, `noise_algorithm`, normalization scales, rates, policies, `ci_seed`, `rng_spec`, `em_passes`, `budgets`, `n_rich`, grid lengths, `has_blq`, `p_star_sigma`) and never embed engine versions, git commits, wall-clock timestamps, or elapsed runtimes. `cargo xtask digest` produces identical SHA-256 hashes natively and on `wasm32-unknown-unknown` (`project.replay` verified).
- Status: `confirmed by oracle`
- Sources: `crates/caladrius-popnca/src/lib.rs` (`AnalysisTrace`), `xtask/src/digest/workload.rs`, `crates/caladrius-engine/src/tests.rs`.
