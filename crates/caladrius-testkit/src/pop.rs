//! Loaders and helpers for the population-fit oracle (task T-152, `specs/population.md`, POP-ORA-*):
//! `oracle/expected/pop/` and `oracle/data/pop/`.
//!
//! Files (produced by the scripts in `oracle/scripts/pop_*.R`):
//!
//! - `exact/<case>.json` (`pop_exact`, `pop_exact.R`, POP-ORA-01): the exact identification suite. One case is one
//!   model, one set of parameters, one dataset, one frozen-sigma setting; the expected values are decimal strings
//!   computed with 256-bit arithmetic (50 significant digits) for the five objective forms, per subject and in
//!   total, with the conditional modes. [`PopExactCase`].
//! - `ofv/<case>.json` (`pop_ofv`, `pop_ofv.R`): the objective at fixed parameters, in double precision
//!   (the nearest double to the 256-bit value), with the diagnostics (PRED, IPRED, IWRES, CWRES in three forms,
//!   shrinkage with both divisors, AIC and BIC). [`PopOfvCase`].
//! - `errors.json` (`pop_errors.R`): the requests the population fit must refuse (POP-INN-03 rules 1 to 6), each
//!   with the code and words of its message and, where one exists, a control that must not be refused.
//!   [`load_pop_errors`].
//! - `sealed/<design>.json` plus `oracle/data/pop/sealed/<design>/rep_NNN.csv` (`pop_sealed.R`, POP-ORA-04): the
//!   sealed simulate-then-fit data. The test recomputes the SHA-256 of every file ([`verify_pop_sealed`]).
//! - `second_look/*.json`: nlme and saemix (informational) and the nlmixr2 script's output once it is run; never
//!   a pass or fail reference, and not loaded here.
//!
//! The absolute tolerances of the population tests are in `impl AbsoluteTolerance` below, next to their reasons.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;
use serde_json::Value;

use crate::ml::AbsoluteTolerance;
use crate::oracle::{OracleError, oracle_dir};
use crate::step3::{json, read};

/// `oracle/expected/pop/`.
pub fn pop_dir() -> PathBuf {
    oracle_dir().join("expected").join("pop")
}

/// `oracle/data/pop/`.
pub fn pop_data_dir() -> PathBuf {
    oracle_dir().join("data").join("pop")
}

/// The five objective forms, in the order of the files (POP-OBJ-*): the linearised form at the conditional
/// modes, FO, and the three Laplace forms.
pub const POP_FORMS: [&str; 5] = [
    "linearised",
    "fo",
    "laplace_full",
    "laplace_expected",
    "laplace_no_variance",
];

/// The sealed designs (POP-ORA-04, OP-13).
pub const POP_SEALED_DESIGNS: [&str; 2] = ["accurate", "limits"];

// ---------------------------------------------------------------- tolerances

impl crate::tolerance::Tolerance {
    /// A standard error of the population fit (any of the three kinds of POP-COV-01, on theta, Omega or xi, in the
    /// user's units) against the exact value of `oracle/expected/pop/fit_exact/*.json` (`standard_errors`):
    /// relative error at most 1e-4. PROPOSED by card T-188 for Q-026 (no SE tolerance existed; POP-EST-06 asks for
    /// one). Measured on the three interior cases (`fit_q1_h38`, `fit_q2_diag`, `fit_q2_block`), two starts each,
    /// with the engine at aedeaca: the worst relative error is 1.3e-5 (sandwich), 2.0e-5 (r) and 2.8e-5 (s), the
    /// largest being `s` on `fit_q2_diag` from the far start; the review of T-154 measured 2.8e-5 too. 1e-4 is
    /// the parameter tolerance of `AGENTS.md` section 5, a margin of 3.6 over the worst error. The SE depends on the
    /// estimate and on the finite differences, so it follows the stopping point of the optimiser (POP-EST-06).
    pub const POP_SE: crate::tolerance::Tolerance = crate::tolerance::Tolerance::Relative {
        rel: 1e-4,
        abs: 0.0,
    };
}

impl AbsoluteTolerance {
    /// Population objective at fixed parameters, one value (a total over subjects, one subject, or AIC and BIC,
    /// which are the total plus a constant), the conditional modes being found by the code under test. Absolute,
    /// because the objective crosses zero. Same value as `FIT_M2LL` (1e-7). Measured in T-152: the independent
    /// double-precision code (`naive_pop`) is within 2.9e-12 of the 256-bit totals on the exact cases, and the
    /// double rounding of a stored value is far below 1e-12, so 1e-7 leaves five orders of margin for the code under
    /// test and does not loosen any existing constant.
    pub const POP_OFV: AbsoluteTolerance = AbsoluteTolerance { abs: 1e-7 };
    /// The conditional mode itself (an eta, a dimensionless log-scale deviation), and every quantity the tests
    /// compare per subject that is a function of it. The linearised objective of a subject is NOT stationary in its
    /// own eta (POP-INN-02, POP-COV-02): an error `d` in eta costs about `slope * d` in that subject objective,
    /// and the total adds the subjects. The measured `checks.eta_perturbation_ofv_slope_max` over the 20 `ofv`
    /// cases is 1.7 to 37.4 (the largest: `theoph_proportional`, 12 subjects). To hold `POP_OFV` on the largest
    /// case, `d <= POP_OFV / (37.4 * 12) = 2.2e-10`; the constant is 1e-10, the power of ten below. The naive code
    /// is within 8.5e-15 of the 256-bit modes (exact and ofv cases), and the Newton polish of FIT-ML-08 took the
    /// individual fits to 6.04e-14 in -2LL (specs/fit.md), so this is a requirement on the inner solve (POP-INN-02:
    /// polish to the floor), not on the outer one.
    ///
    /// The slope is per component of eta. With q random effects the first-order worst case adds up to q times the
    /// slope per subject: with the largest slope for every subject, every component off by exactly the constant in
    /// the worst direction, and q = 3 (`theoph_proportional`), the sum is 3 x 37.4 x 12 x 1e-10 = 1.3e-7. That is
    /// 1.3 times `POP_OFV`, so the margin in that pessimistic q = 3 case is below 1 (`POP_OFV` divided by 1.3e-7 is
    /// 0.77): the error in the total could exceed `POP_OFV` by a factor 1.3.
    /// That case does not occur in practice (the slope is a maximum over subjects and components, the components
    /// err with different signs, and a polished inner solve is at about 1e-13), so the constant keeps a power of
    /// ten of margin for q = 1 and q = 2.
    /// The cost is that a flat objective in eta needs the inner solver polished to the floor (POP-INN-02).
    pub const POP_ETA: AbsoluteTolerance = AbsoluteTolerance { abs: 1e-10 };
    /// IPRED, IWRES and the three CWRES forms (PRED does not depend on eta): concentration-scale or standardised
    /// values derived from the modes. Same value as `FIT_IWRES` (1e-5), which the engine meets with a margin of
    /// two orders (9e-8, FIT-ML-08). The modes are accurate to `POP_ETA`, and an error `d` in an eta changes a
    /// standardised residual by about `|d yhat / d eta| / sigma * d`. Measured at the conditional modes of the 20
    /// `ofv` cases and of the 23 exact cases given to the engine: the maximum of `|d yhat / d eta| / sigma` is
    /// 3.24e2 (`lin_q3_block`, subject S3, observation 5, third random effect), and the exact derivative of IWRES
    /// (interaction term included) has the same maximum (test
    /// `the_amplification_of_an_error_in_eta_is_below_the_documented_factor`). An error of 1e-10 in eta therefore
    /// becomes at most 3.2e-8 in a residual. The naive code is within 5.0e-14 of the stored values.
    pub const POP_DIAGNOSTIC: AbsoluteTolerance = AbsoluteTolerance { abs: 1e-5 };
    /// Shrinkage (both divisors), derived from the modes and the variances: an error `d` in the modes moves the
    /// standard deviation of the modes by at most `d`, divided by the square root of the smallest omega in the
    /// cases (0.04, so 0.2), which gives at most 5 times `POP_ETA`; 1e-7 is the same order as `POP_OFV`.
    pub const POP_DERIVED: AbsoluteTolerance = AbsoluteTolerance { abs: 1e-7 };
    /// The independent double-precision code (`naive_pop`) against the stored values at the same parameters:
    /// the floor of the naive code, measured by `tests/pop_consistency.rs` (objectives within 2.9e-12, modes
    /// within 8.5e-15, diagnostics within 5.0e-14, so 1e-9 is a bound with a margin of two to three orders).
    pub const NAIVE_POP_OFV: AbsoluteTolerance = AbsoluteTolerance { abs: 1e-9 };
}

// ---------------------------------------------------------------- SAEM tolerances (measured on converged engine)

/// Maximum standardized Monte Carlo error `|OFV_IS - OFV_exact| / mc_se_ofv` for autonomous IS
/// evaluation (`oracle_pop_saem::level2_autonomous_is_matches_exact_256bit_marginals`).
/// (1) Measured on 13 `exact/` cases (`is_draws = 5_000`, Student-t df = 5, seed `123_456`): worst
/// `z = 2.134` (`lin_q2_diag` / `lin_q2_block`), all nonlinear `q = 1` quadrature cases `<= 0.70`.
/// (2) Reference is 256-bit exact closed-form/trapezoidal quadrature (`error_bound <= 2e-9`); Monte
/// Carlo precision is the per-case reported `mc_se_ofv` (`0.006`–`0.017`). (3) Standard 3.5-sigma
/// coverage gate for importance-sampling estimators in open NLME literature (`saemix`, `nlmixr2`).
pub const SAEM_IS_EXACT_Z: f64 = 3.5;

/// Maximum absolute gap `|OFV_IS - OFV_exact|` for autonomous IS evaluation at `is_draws = 5_000`.
/// (1) Measured worst gap: `0.035547` (`lin_q2_diag` / `lin_q2_block`); nonlinear `q = 1` worst:
/// `0.008571`. (2) 256-bit exact reference; reported `mc_se_ofv` up to `0.017`. (3) Bound of `0.08`
/// gives ~2.25× margin over the worst measured gap and ~4.7× `mc_se_ofv`, matching typical
/// `saemix` IS precision on 5,000 draws.
pub const SAEM_IS_EXACT_OFV_ABS: f64 = 0.08;

/// Maximum relative error on typical values `theta` for exact `identity_linear` interior MLEs
/// (`fit_q1_h38`, `fit_q2_diag`, `fit_q2_block`; `k1 = 300, k2 = 200, is_draws = 5_000`).
/// (1) Measured worst: `0.00387` (`fit_q1_h38`, `theta2`); `0.00055` (`fit_q2_diag`), `0.00222`
/// (`fit_q2_block`). (2) 256-bit exact closed-form MLE. (3) `0.01` (1%) gives ~2.6× margin and
/// reflects standard stochastic-approximation EM MLE accuracy vs deterministic `1e-4` fitting.
pub const SAEM_FIT_EXACT_THETA_REL: f64 = 0.01;

/// Maximum relative error on `Omega` entries for exact `identity_linear` interior MLEs.
/// (1) Measured worst: `0.01066` (`fit_q1_h38`), `0.00701` (`fit_q2_diag`), `0.01021`
/// (`fit_q2_block`). (2) 256-bit exact MLE. (3) `0.025` (2.5%) gives ~2.3× margin; variance
/// components converge more slowly than fixed effects under SAEM (`saemix` / `nlmixr2` benchmarks).
pub const SAEM_FIT_EXACT_OMEGA_REL: f64 = 0.025;

/// Maximum relative error on `xi.a` for exact `identity_linear` interior MLEs.
/// (1) Measured worst: `0.00223` (`fit_q2_diag`); `0.00006` (`fit_q1_h38`), `0.00101`
/// (`fit_q2_block`). (2) 256-bit exact MLE. (3) `0.005` (0.5%) gives ~2.2× margin, reflecting
/// closed-form residual variance averaging in SAEM.
pub const SAEM_FIT_EXACT_XI_REL: f64 = 0.005;

/// Maximum absolute gap on `OFV` for exact `identity_linear` interior MLEs.
/// (1) Measured worst: `0.00721` (`fit_q2_diag`); `0.00175` (`fit_q1_h38`), `0.00561`
/// (`fit_q2_block`). (2) 256-bit exact MLE; IS `mc_se_ofv ~ 0.01` at `5_000` draws. (3) `0.02`
/// gives ~2.8× margin over measured error and ~2× IS Monte Carlo SE.
pub const SAEM_FIT_EXACT_OFV_ABS: f64 = 0.02;

/// Maximum relative error on stochastic Louis standard errors (`r`, `s`, `sandwich`) against exact
/// `fit_exact/` `standard_errors`.
/// (1) Measured worst: `0.04913` (`fit_q2_block`), `0.02269` (`fit_q2_diag`), `0.01844`
/// (`fit_q1_h38`). (2) Exact 256-bit Hessian/score SEs; Louis `Cov_w` amplifies finite-draw IS noise.
/// (3) `0.10` (10%) gives ~2.0× margin, aligned with published stochastic Louis FIM variability.
pub const SAEM_FIT_EXACT_SE_REL: f64 = 0.10;

/// Maximum relative error on `theta` for exact `identity_linear` boundary MLEs
/// (`fit_q1_boundary`, `fit_q2_diag_boundary`, `fit_q2_block_boundary`; `k1 = 300, k2 = 200`).
/// (1) Measured worst: `0.01753` (`fit_q2_diag_boundary`, `theta2`); `0.01685` (`fit_q1_boundary`),
/// `0.00063` (`fit_q2_block_boundary`). (2) 256-bit exact boundary MLE. (3) `0.04` (4%) gives ~2.3×
/// margin for finite-budget sublinear EM decay toward a zero-variance boundary.
pub const SAEM_FIT_EXACT_BOUNDARY_THETA_REL: f64 = 0.04;

/// Maximum relative error on `xi.a` for exact `identity_linear` boundary MLEs.
/// (1) Measured worst: `0.00235` (`fit_q2_diag_boundary`); `0.00169` (`fit_q1_boundary`),
/// `0.00177` (`fit_q2_block_boundary`). (2) 256-bit exact boundary MLE. (3) `0.01` (1%) gives
/// ~4.2× margin while staying distinct from interior `SAEM_FIT_EXACT_XI_REL`.
pub const SAEM_FIT_EXACT_BOUNDARY_XI_REL: f64 = 0.01;

/// Maximum absolute gap on `OFV` for exact `identity_linear` boundary MLEs.
/// (1) Measured worst: `0.15609` (`fit_q2_diag_boundary`); `0.12849` (`fit_q1_boundary`),
/// `0.08448` (`fit_q2_block_boundary`). (2) 256-bit exact boundary MLE. (3) `0.35` gives ~2.2×
/// margin over the sublinear `O(1/k)` boundary approach after `500` SAEM iterations.
pub const SAEM_FIT_EXACT_BOUNDARY_OFV_ABS: f64 = 0.35;

/// Maximum relative error on 10-replicate mean `cl`/`v`/`ka` vs `sealed_fit/accurate.json`
/// `quadrature` column (D-06 exact nonlinear likelihood, `pk1.oral_1` + `combined`).
/// (1) Measured: `cl = 0.00138` (vs FOCE-I bias `+0.0145`), `v = 0.00169`, `ka = 0.00277`.
/// (2) Reference is adaptive quadrature MLE in `sealed_fit/accurate.json` (`gradient <= 4.3e-5`).
/// (3) `0.01` (1%) gives ~3.6× margin and cleanly distinguishes unbiased SAEM from FOCE-I on `cl`.
pub const SAEM_D06_QUADRATURE_THETA_REL: f64 = 0.01;

/// Maximum absolute per-replicate OFV gap vs `sealed_fit/accurate.json` `quadrature` column (D-06).
/// (1) Measured worst across replicates `1..=10`: `0.28417` (`rep 3`). (2) Quadrature MLE OFV at
/// `is_draws = 2_000`. (3) `0.6` gives ~2.1× margin for stochastic optimization plus IS noise.
pub const SAEM_D06_QUADRATURE_OFV_ABS: f64 = 0.6;

/// Maximum relative difference on typical values vs informational `second_look/saemix.json` (10 cases).
/// (1) Measured worst: `0.0391` (`indometh_additive`); 8 of 10 cases `<= 0.012`. (2) Reference is
/// `saemix` 3.5 default SAEM run (its own RNG seed and finite iteration count). (3) `0.08` (8%)
/// gives ~2.0× margin for cross-implementation Monte Carlo variance.
pub const SAEM_VS_SAEMIX_THETA_REL: f64 = 0.08;

/// Maximum absolute OFV difference vs informational `second_look/saemix.json` (`minus2ll_is`).
/// (1) Measured worst: `0.1685` (`theoph_proportional`); 9 of 10 cases `<= 0.092`. (2) Both sides
/// use Importance Sampling (`saemix` 3.5 vs Caladrius `is_draws = 2_000`). (3) `0.5` gives ~3.0×
/// margin over the measured cross-tool IS difference.
pub const SAEM_VS_SAEMIX_OFV_ABS: f64 = 0.5;

/// Distance of a SAEM estimate (typical value, variance, error parameter) from the exact maximum of the
/// marginal likelihood in `saem_exact.json`, in standard errors of the reference.
/// (1) Measured with the default options, 10 cases and 4 seeds: median `0.02`, worst `0.39`
/// (`indometh_proportional`, 6 subjects). (2) The reference maximises a quadrature whose own error on the OFV
/// is given by `ofv_finer`, at most `0.0008`. (3) `0.5` is the rule by which the fit is declared converged (`POP-SAEM-10`: a
/// predicted decrease of `0.25`, half a standard error), so an estimate beyond it contradicts its status.
pub const SAEM_EXACT_ESTIMATE_SE: f64 = 0.5;

/// Gap on the OFV vs `saem_exact.json`. (1) Measured as above: median `0.02`, worst `0.18` (`theoph_proportional`). (2) As above.
/// (3) `0.25`, the predicted decrease up to which a fit is declared converged (`POP-SAEM-10`).
pub const SAEM_EXACT_OFV_ABS: f64 = 0.25;

/// Relative error of the standard errors of kind `r` vs `saem_exact.json` (inverse Hessian of the quadrature).
/// (1) Measured as above: median `0.01`, worst `0.12` (`theoph_proportional`, variance of `v`). (2) As above;
/// a standard error follows the estimate it is computed at, and the estimate moves by up to `0.39` of one.
/// (3) `0.20`, 1.7 times the worst; `fit_exact/` holds the same matrices to `SAEM_FIT_EXACT_SE_REL` where the
/// estimate is closer.
pub const SAEM_EXACT_SE_REL: f64 = 0.20;

/// Maximum relative difference on typical values vs Caladrius `foce_i` across the 4 error models.
/// (1) Measured worst: `0.0411` (`indometh_additive`); `theoph_combined = 0.0105`,
/// `theoph_combined_sd = 0.0195`. (2) Deterministic FOCE-I linearisation vs exact marginal SAEM
/// (known method difference D-06). (3) `0.08` (8%) gives ~1.95× margin.
pub const SAEM_VS_FOCEI_THETA_REL: f64 = 0.08;

/// Maximum absolute OFV difference vs Caladrius `foce_i` across the 4 error models.
/// (1) Measured worst: `6.3875` (`theoph_proportional`), `2.2201` (`theoph_combined_sd`),
/// `2.1827` (`theoph_combined`), `1.2803` (`theoph_additive`). (2) Known method gap between
/// linearised FOCE-I and exact marginal likelihood (`saemix.json` itself differs from linearisation
/// by `7.96` on `theoph_proportional`). (3) `8.5` covers that documented method gap without hiding
/// order-of-magnitude divergence.
pub const SAEM_VS_FOCEI_OFV_ABS: f64 = 8.5;

/// Maximum relative spread `(max - min) / median` across 5 distinct seeds on `syn_oral_additive`.
/// (1) Measured: `cl = 0.03292`, `v = 0.01674`. (2) Finite-iteration SAEM stochastic spread at
/// `k1 = 250, k2 = 150`. (3) `0.06` (6%) gives ~1.8× margin confirming multi-seed stability.
pub const SAEM_MULTISEED_THETA_SPREAD_REL: f64 = 0.06;

/// Arithmetic identity bound for SAEM derived quantities (`OFV_full - OFV_no_2pi`, `AIC`, `BIC`,
/// `BIC_LME`).
/// (1) Floating-point rounding of `N * ln(2*pi)` and log penalties is `< 1e-13`. (2) Exact IEEE-754
/// arithmetic identity. (3) `1e-9` matches `common/mod.rs` AIC/SBC identity checks.
pub const SAEM_IDENTITY_ABS: f64 = 1e-9;

// ---------------------------------------------------------------- one-step leave-one-out accuracy

/// The total-core outer Hessian of a population fit (differenced from the total objective) against the sum of
/// its per-subject Hessians `H_i` (differenced from each subject's core), entry by entry: the largest
/// `|H_ab - sum_i H_i,ab| / sqrt(H_aa * H_bb)` at most this. The two are equal in exact arithmetic; the total
/// core is the rounded sum of the subject cores and its second difference divides that rounding by k^2, so
/// the gap is about 1e-8 where k is small. Measured on the 8-subject cohort of
/// `pop::tests::mubble_influence_partitions_ofv_leverage_and_tracks_leave_one_out_refits`: 5.1e-9 under FOCEI,
/// 5.5e-9 under FO (the reviewer measured 5.1e-9 to 1.5e-8); the bound is about 7 times the reviewer's worst.
pub const POP_HESSIAN_PARTITION_SCALED: f64 = 1e-7;

/// A refit has collapsed when a free coordinate of phi moved by more than this (log scale: a factor of about
/// 150): a variance of Omega, or a diagonal of its Cholesky factor, sent to the boundary 0. Measured on the
/// refits of PR #26 (two cohorts of 8 subjects, one of 7, subject and group refits): the collapsed ones moved a
/// coordinate by 8.8, 10.1, 10.4, 11.0 and 12.0; every other refit by at most 1.35.
pub const POP_REFIT_COLLAPSE_PHI_SHIFT: f64 = 5.0;

/// In a collapsed refit, a parameter whose value is below this fraction of its full-data value is a variance
/// that went to 0. Two minimisers that stop at such a flat boundary agree on the objective (to `FIT_WEIGHTED_SS`,
/// measured 1.4e-12) and not on the digits of a value near 1e-10: the relative gap of the value is 1e-2 at
/// worst (2.0e-10 against 2.0e-10, 1.4e-11 against 1.4e-11), its gap on the scale of the full-data value
/// 6.3e-11 at worst. Both fits must have collapsed, and the gap is at most `POP_REFIT_COLLAPSED_GAP`
/// of the full-data value. The refit tests (POP-INF-12) compare every other parameter of every refit with `FIT_PARAMETERS` on its own scale
/// (worst measured 5.3e-9, S4, omega[ka,ka]).
pub const POP_REFIT_COLLAPSED_VARIANCE: f64 = 1e-6;

/// The largest gap between the two collapsed values of a variance, as a fraction of its full-data value.
/// Measured 6.3e-11 (S3, omega[ka,ka]), 1.6e-11 (group of S1 to S3, omega[v,v]) and 2e-17 under FO; the
/// bound is about 16 times the worst.
pub const POP_REFIT_COLLAPSED_GAP: f64 = 1e-9;

/// Cook's distance of a collapsed refit (`POP_REFIT_COLLAPSE_PHI_SHIFT`) against the same formula on the
/// independent fit's shift: relative gap at most this. The shift of phi of a variance that went to 0 is a
/// logarithm of a number near 1e-10, so a relative gap of 1e-3 in that number is a gap of 1e-3 in phi, which
/// the curvature turns into a gap of Cook's distance. Measured worst 9.8e-4 (a group of three subjects), 3.2e-4
/// (S3), 1.6e-4 (B7); about twice the worst, rounded up. A refit that has not collapsed uses `FIT_PARAMETERS`
/// (worst measured 5.3e-9, S4).
pub const POP_REFIT_COLLAPSED_COOK_REL: f64 = 2e-3;

/// One bound per family of user parameters.
#[derive(Debug, Clone, Copy)]
pub struct PopInfluenceFamilies {
    /// On the typical values.
    pub theta: f64,
    /// On the elements of Omega.
    pub omega: f64,
    /// On the error parameters.
    pub xi: f64,
}

/// Bounds on how far the one-step leave-one-out shift of `pop.influence` (POP-INF-04 to -07) is from a real
/// refit without the subject, started at the full-data estimates (POP-INF-11). The error of parameter `k` of a
/// subject is `|one-step - real| / max(|real shift|, SE_k)`, on the user scale, with the standard error of the
/// full-data fit (covariance kind `r`). Each bound of each case below is the measured value times about 1.5
/// (never above 2), rounded up, and its comment carries the measurement. They were measured on PR #26 (branch
/// `feat/pop-mubble-influence`), 2026-12-12, by `pop::tests_influence::print_the_measurements` in
/// `caladrius-fit`; every refit ended `converged`. They are proposed with that test, not settled
/// (`wiki/open.md`). These bounds are a snapshot of the engine's own error against the engine's own refits, not
/// an accuracy tolerance, and the "worst" bounds (Omega 13 500, Cook factor 810) assert little; the median, bulk
/// and ranking asserts carry the test.
///
/// The bounds are wide where the one-step formula is wrong, and that is the finding, not a tolerance chosen to
/// pass: the approximation is a few percent of an SE for an ordinary subject and off by a large factor for the
/// influential one (an outlier, or a subject that alone carries a variance), the only one a user looks at.
#[derive(Debug, Clone, Copy)]
pub struct PopInfluenceBounds {
    /// Worst error over every subject.
    pub worst: PopInfluenceFamilies,
    /// Worst error over every subject but the one with the largest one-step Cook's distance: the ordinary regime.
    pub bulk: PopInfluenceFamilies,
    /// Median error over the subjects and parameters of one family.
    pub median: PopInfluenceFamilies,
    /// Largest factor, up or down, between the one-step and the real Cook's distance of a subject (the real one
    /// is the same formula, δᵀHδ/(2d), on the refit's shift of phi).
    pub cook_ratio: f64,
    /// Median of the same factor over the subjects.
    pub cook_ratio_median: f64,
    /// Largest factor, up or down, between the predicted and the real change of the remaining cohort's OFV.
    pub delta_ofv_ratio: f64,
    /// Median of the same factor over the subjects.
    pub delta_ofv_ratio_median: f64,
}

/// The 8-subject oral cohort of `mubble_cohort`, FOCEI, diagonal Omega on (cl, v, ka), combined error.
///
/// Measured. Worst: theta 6.497 (S8, cl: one-step -2.366 against real -0.303, SE 0.318), Omega 0.2837, xi 0.2959.
/// Bulk (without S8): theta 0.9735 (S3, v), Omega 0.2837, xi 0.1890. Median: theta 0.02530, Omega 0.05976, xi
/// 0.01177. Cook factor: worst 86.5 (S8: 227.0 against 2.62; S3 the other way: 2.35 against 27.1, its refit
/// sending omega[ka,ka] to 0), median 1.260. Predicted-OFV factor: worst 7.64 (S8: -65.1 against -8.52),
/// median 1.064.
pub const POP_INFLUENCE_FOCEI_DIAGONAL: PopInfluenceBounds = PopInfluenceBounds {
    worst: PopInfluenceFamilies {
        theta: 10.0,
        omega: 0.45,
        xi: 0.45,
    },
    bulk: PopInfluenceFamilies {
        theta: 1.5,
        omega: 0.45,
        xi: 0.3,
    },
    median: PopInfluenceFamilies {
        theta: 0.04,
        omega: 0.09,
        xi: 0.02,
    },
    cook_ratio: 130.0,
    cook_ratio_median: 1.9,
    delta_ofv_ratio: 12.0,
    delta_ofv_ratio_median: 1.6,
};

/// A 7-subject oral cohort, FOCEI, 2 x 2 block Omega on (cl, v), proportional error, sparse unequal sampling,
/// B7 with a high volume.
///
/// Measured. Worst: theta 15.74 (B7, cl: -2.23 against -0.0085), Omega 8986 (B7, omega[v,v]: +275.0 against
/// -0.0306, SE 0.0279; the sign of omega[cl,cl] is wrong too, -0.023 against +0.0046), xi 6.762 (B7). Bulk
/// (without B7): theta 1.700, Omega 2.7995 (B5, omega[v,v]), xi 0.3498. Median: theta 0.05663, Omega 0.03126, xi
/// 0.07433. Cook factor: worst 542 (B7: 67 915 against 125.3), median 1.403. Predicted-OFV factor: worst
/// 103.5 (B7: -1018 against -9.84), median 1.108.
pub const POP_INFLUENCE_FOCEI_BLOCK: PopInfluenceBounds = PopInfluenceBounds {
    worst: PopInfluenceFamilies {
        theta: 24.0,
        omega: 13_500.0,
        xi: 10.5,
    },
    bulk: PopInfluenceFamilies {
        theta: 2.6,
        omega: 4.2,
        xi: 0.55,
    },
    median: PopInfluenceFamilies {
        theta: 0.09,
        omega: 0.05,
        xi: 0.12,
    },
    cook_ratio: 810.0,
    cook_ratio_median: 2.1,
    delta_ofv_ratio: 155.0,
    delta_ofv_ratio_median: 1.7,
};

/// The cohort of `POP_INFLUENCE_FOCEI_DIAGONAL` under FO.
///
/// Measured. Worst: theta 1.455 (S3), Omega 0.5164, xi 0.4270. Bulk (without S3): theta 0.2270, Omega 0.5164,
/// xi 0.4270. Median: theta 0.04674, Omega 0.06942, xi 0.02221. Cook factor: worst 3.26 (S8: 0.620 against
/// 2.02), median 1.209. Predicted-OFV factor: worst 1.57, median 1.025.
pub const POP_INFLUENCE_FO_DIAGONAL: PopInfluenceBounds = PopInfluenceBounds {
    worst: PopInfluenceFamilies {
        theta: 2.2,
        omega: 0.78,
        xi: 0.65,
    },
    bulk: PopInfluenceFamilies {
        theta: 0.35,
        omega: 0.78,
        xi: 0.65,
    },
    median: PopInfluenceFamilies {
        theta: 0.07,
        omega: 0.11,
        xi: 0.04,
    },
    cook_ratio: 5.0,
    cook_ratio_median: 1.9,
    delta_ofv_ratio: 2.4,
    delta_ofv_ratio_median: 1.6,
};

// ---------------------------------------------------------------- data of the cases

/// A model as written in the case files (every number a decimal string, so that 256-bit inputs are exact).
#[derive(Debug, Clone, Deserialize)]
pub struct PopModel {
    /// `pk1.iv_bolus`, `pk1.oral_1`, `pk2.iv_bolus` or the test-only `identity_linear` (POP-MOD-05).
    pub name: String,
    /// The parameters that carry a random effect, in the order of the rows of Omega.
    pub random_effects: Vec<String>,
    /// The typical values by parameter name.
    pub theta: BTreeMap<String, String>,
    /// Omega, rows of decimal strings.
    pub omega: Vec<Vec<String>>,
    /// `additive`, `proportional`, `combined` or `combined_sd`.
    pub error_model: String,
    /// The error parameters: `a` and/or `b`.
    #[serde(default)]
    pub xi: BTreeMap<String, String>,
    /// `identity_linear` only: the power of the time in the column of Z of each random effect.
    #[serde(default)]
    pub z_powers: Option<Vec<u32>>,
}

/// One subject: dose, times and observations as decimal strings.
#[derive(Debug, Clone, Deserialize)]
pub struct PopSubject {
    pub id: String,
    pub dose: String,
    pub time: Vec<String>,
    pub y: Vec<String>,
}

fn num(path: &str, what: &str, text: &str) -> Result<f64, OracleError> {
    text.trim()
        .parse::<f64>()
        .map_err(|e| OracleError::Inconsistent {
            path: path.to_owned(),
            message: format!("{what}: `{text}` is not a number ({e})"),
        })
}

impl PopSubject {
    /// The dose as a double.
    pub fn dose_f64(&self) -> Result<f64, OracleError> {
        num(&self.id, "dose", &self.dose)
    }
    /// The times as doubles.
    pub fn times_f64(&self) -> Result<Vec<f64>, OracleError> {
        self.time.iter().map(|t| num(&self.id, "time", t)).collect()
    }
    /// The observations as doubles.
    pub fn y_f64(&self) -> Result<Vec<f64>, OracleError> {
        self.y.iter().map(|t| num(&self.id, "y", t)).collect()
    }
}

impl PopModel {
    /// A parameter value as a double.
    pub fn theta_f64(&self, name: &str) -> Result<f64, OracleError> {
        match self.theta.get(name) {
            Some(t) => num(name, "theta", t),
            None => Err(OracleError::Inconsistent {
                path: self.name.clone(),
                message: format!("no typical value named {name}"),
            }),
        }
    }
    /// Omega as doubles.
    pub fn omega_f64(&self) -> Result<Vec<Vec<f64>>, OracleError> {
        self.omega
            .iter()
            .map(|r| r.iter().map(|t| num(&self.name, "omega", t)).collect())
            .collect()
    }
    /// An error parameter (`a` or `b`) as a double, 0 when absent.
    pub fn xi_f64(&self, name: &str) -> Result<f64, OracleError> {
        match self.xi.get(name) {
            Some(t) => num(name, "xi", t),
            None => Ok(0.0),
        }
    }
    /// True when Omega has a non-zero off-diagonal element (a block).
    pub fn omega_is_block(&self) -> bool {
        self.omega.iter().enumerate().any(|(i, row)| {
            row.iter()
                .enumerate()
                .any(|(j, t)| i != j && t.trim().parse::<f64>().map(|v| v != 0.0).unwrap_or(true))
        })
    }
}

/// The five objective forms by name (decimal strings in the exact cases).
pub type FormsText = BTreeMap<String, String>;
/// The five objective forms by name (doubles in the `ofv` cases).
pub type FormsNumber = BTreeMap<String, f64>;

/// One subject of an exact case.
#[derive(Debug, Clone, Deserialize)]
pub struct PopExactSubject {
    pub id: String,
    /// The conditional mode (the mode of the frozen-sigma problem for the frozen cases), 50 digits.
    pub eta_hat: Vec<String>,
    /// The five forms, full convention, 50 digits; `exact_marginal` too where q = 1 allows it.
    pub ofv_full: FormsText,
}

/// The expected values of an exact case.
#[derive(Debug, Clone, Deserialize)]
pub struct PopExactExpected {
    pub n_obs: usize,
    pub n_ln_2pi: String,
    pub per_subject: Vec<PopExactSubject>,
    pub total_full: FormsText,
    pub total_no_2pi: FormsText,
}

/// A case of the exact identification suite (`oracle/expected/pop/exact/`).
#[derive(Debug, Clone, Deserialize)]
pub struct PopExactCase {
    pub id: String,
    /// `a_linear`, `b_nonlinear`, `c_frozen` or `d_interaction`.
    pub family: String,
    pub description: String,
    pub precision_bits: u32,
    pub digits: u32,
    /// `none`, `mode` or `pred0` (OP-14): where the variance is held for the frozen cases.
    pub frozen_sigma: String,
    pub model: PopModel,
    pub subjects: Vec<PopSubject>,
    pub expected: PopExactExpected,
    /// The checks the script made at 256 bits (identities, the bound of the exact marginal).
    pub checks: Value,
}

/// The diagnostics of one subject at the conditional mode (linearised form, interaction), doubles.
#[derive(Debug, Clone, Deserialize)]
pub struct PopSubjectDiagnostics {
    pub pred: Vec<f64>,
    pub ipred: Vec<f64>,
    pub iwres: Vec<f64>,
    pub sigma_hat: Vec<f64>,
    pub e: Vec<f64>,
    pub c_diag: Vec<f64>,
    pub cwres_diagonal: Vec<f64>,
    pub cwres_cholesky: Vec<f64>,
    pub cwres_symmetric: Vec<f64>,
    pub sum_w2: f64,
    pub logdet_c: f64,
}

/// One subject of an `ofv` case.
#[derive(Debug, Clone, Deserialize)]
pub struct PopOfvSubject {
    pub id: String,
    pub n_obs: usize,
    pub eta_hat: Vec<f64>,
    pub ofv_full: FormsNumber,
    pub ofv_no_2pi: FormsNumber,
    pub diagnostics: PopSubjectDiagnostics,
}

/// The expected values of an `ofv` case.
#[derive(Debug, Clone, Deserialize)]
pub struct PopOfvExpected {
    pub n_subjects: usize,
    pub n_obs: usize,
    pub n_ln_2pi: f64,
    pub per_subject: Vec<PopOfvSubject>,
    pub total_full: FormsNumber,
    pub total_no_2pi: FormsNumber,
}

/// The number of parameters of the information criteria (OP-05).
#[derive(Debug, Clone, Deserialize)]
pub struct PopParameterCount {
    pub theta: usize,
    pub omega: usize,
    pub xi: usize,
    pub total: usize,
}

/// AIC and BIC of one form, both counts of the BIC (OP-05).
#[derive(Debug, Clone, Deserialize)]
pub struct PopCriteria {
    pub aic: f64,
    pub bic_n_observations: f64,
    pub bic_n_subjects: f64,
}

/// The population-level diagnostics of an `ofv` case.
#[derive(Debug, Clone, Deserialize)]
pub struct PopPopulationDiagnostics {
    pub eta_shrinkage_divisor_m_minus_1: Vec<f64>,
    pub eta_shrinkage_divisor_m: Vec<f64>,
    pub sd_eta_hat_divisor_m_minus_1: Vec<f64>,
    pub sd_eta_hat_divisor_m: Vec<f64>,
    pub omega_sd: Vec<f64>,
    pub sd_iwres_divisor_n_minus_1: f64,
    pub sd_iwres_divisor_n: f64,
    pub eps_shrinkage_divisor_n_minus_1: f64,
    pub eps_shrinkage_divisor_n: f64,
    pub k: PopParameterCount,
    pub information_criteria_full: BTreeMap<String, PopCriteria>,
}

/// A case of the objective at fixed parameters (`oracle/expected/pop/ofv/`).
#[derive(Debug, Clone, Deserialize)]
pub struct PopOfvCase {
    pub id: String,
    pub description: String,
    pub source: Value,
    pub model: PopModel,
    pub subjects: Vec<PopSubject>,
    pub mode_route: Value,
    pub expected: PopOfvExpected,
    pub diagnostics_population: PopPopulationDiagnostics,
    pub checks: Value,
}

/// The design of a fit case (`oracle/expected/pop/fit_exact/`).
#[derive(Debug, Clone, Deserialize)]
pub struct PopFitDesign {
    /// `q1`, `diag` or `block`.
    pub shape: String,
    /// `diagonal` or `block`: the value of the request key `omega_shape` (the start matrices of a block case
    /// may have zero off-diagonal elements, so the shape cannot be read from them).
    pub omega_shape: String,
    pub m: usize,
    pub n_per_subject: usize,
    pub n_observations: usize,
    pub times: Vec<String>,
    pub z_powers: Vec<u32>,
    /// The seed, the rule and the generating values, as written by the script.
    pub generator: Value,
}

/// One start of a fit: a name and the model block (typical values, Omega and xi) given to the engine.
#[derive(Debug, Clone, Deserialize)]
pub struct PopFitStart {
    pub name: String,
    pub model: PopModel,
}

/// The exact estimates of a fit case (256 bits, 50 digits).
#[derive(Debug, Clone, Deserialize)]
pub struct PopFitExpected {
    /// `interior` or `boundary`.
    pub kind: String,
    /// `closed_form`, `newton` or `newton_rank_one`.
    pub method: String,
    pub theta1: String,
    pub theta2: String,
    /// Omega, q by q (a diagonal Omega has "0" off the diagonal).
    pub omega: Vec<Vec<String>>,
    /// The error standard deviation (`xi.a`, user units) and its square.
    pub sigma: String,
    pub sigma2: String,
    /// The OFV at the maximum, convention `full` and `no_2pi`; `n_ln_2pi` is their difference.
    pub ofv_full: String,
    pub ofv_no_2pi: String,
    pub n_ln_2pi: String,
    /// What is held on its bound (empty for an interior maximum).
    pub at_bound: Vec<String>,
    /// The sign conditions of a constrained maximum (gradient of the OFV with respect to a parameter on its bound,
    /// or `G l = 0` and the trace of `G` for the rank-one boundary of a block).
    #[serde(default)]
    pub sign_conditions: Vec<Value>,
}

/// The curvature basis of the tolerances: the diagonal of the inverse of R, the Hessian of the OFV, per parameter.
#[derive(Debug, Clone, Deserialize)]
pub struct PopFitBasis {
    /// `all_parameters` or `free_block`.
    pub basis: String,
    /// The labels of the answer (`theta1`, `omega_full[1][0]`, `xi.a`, ...), in the order of `rinv_diag`.
    pub parameters: Vec<String>,
    pub rinv_diag: Vec<f64>,
}

/// A case of the exact fit-level oracle (`oracle/expected/pop/fit_exact/`, card T-168).
#[derive(Debug, Clone, Deserialize)]
pub struct PopFitCase {
    pub id: String,
    pub family: String,
    pub description: String,
    pub precision_bits: u32,
    pub digits: u32,
    pub design: PopFitDesign,
    /// The model block at the generating values (the first start).
    pub model: PopModel,
    pub starts: Vec<PopFitStart>,
    pub subjects: Vec<PopSubject>,
    pub expected: PopFitExpected,
    /// How the point was obtained and checked (stationarity, polish).
    pub exact_reference: Value,
    pub tolerance_basis: PopFitBasis,
    /// Recorded, not asserted: the three covariance kinds of POP-COV-01 as standard errors.
    pub standard_errors: Value,
    /// The three references and their disagreements.
    pub references: Value,
    pub versions: Value,
}

impl PopFitCase {
    /// The labels of the answer in the order of the parameter vector (`theta1`, `theta2`, the elements of Omega that
    /// are parameters, `xi.a`).
    pub fn labels(&self) -> Vec<String> {
        let mut v = vec!["theta1".to_owned(), "theta2".to_owned()];
        match self.design.shape.as_str() {
            "q1" => v.push("omega_full[0][0]".to_owned()),
            "diag" => {
                v.push("omega_full[0][0]".to_owned());
                v.push("omega_full[1][1]".to_owned());
            }
            _ => {
                v.push("omega_full[0][0]".to_owned());
                v.push("omega_full[1][0]".to_owned());
                v.push("omega_full[1][1]".to_owned());
            }
        }
        v.push("xi.a".to_owned());
        v
    }

    /// The exact value of a labelled parameter as a double.
    pub fn expected_value(&self, label: &str) -> Result<f64, OracleError> {
        let e = &self.expected;
        let text = match label {
            "theta1" => &e.theta1,
            "theta2" => &e.theta2,
            "xi.a" => &e.sigma,
            "omega_full[0][0]" => &e.omega[0][0],
            "omega_full[1][0]" | "omega_full[0][1]" => &e.omega[1][0],
            "omega_full[1][1]" => &e.omega[1][1],
            other => {
                return Err(OracleError::Inconsistent {
                    path: self.id.clone(),
                    message: format!("unknown parameter label `{other}`"),
                });
            }
        };
        num(&self.id, label, text)
    }

    /// The bound on the error of a labelled parameter that an OFV excess of at most `ofv_tolerance` implies: the
    /// OFV excess of an error `d` is `d^T R d / 2`, so `|d_j| <= sqrt(2 * eps * (R^-1)_jj)` (`R` the Hessian of the
    /// OFV, `tolerance_basis`). A variance on its bound has its own bound, see [`Self::bound_gradient`].
    pub fn curvature_bound(
        &self,
        label: &str,
        ofv_tolerance: AbsoluteTolerance,
    ) -> Result<f64, OracleError> {
        let b = &self.tolerance_basis;
        match b.parameters.iter().position(|p| p == label) {
            Some(i) => Ok((2.0 * ofv_tolerance.abs * b.rinv_diag[i]).sqrt()),
            None => Err(OracleError::Inconsistent {
                path: self.id.clone(),
                message: format!("no curvature for `{label}`"),
            }),
        }
    }

    /// For a variance held on its bound at 0 (`q1`, `diag`): the gradient of the OFV with respect to the variance
    /// `label`, positive. An OFV excess of at most `eps` allows the variance at most `eps / gradient`: the OFV is
    /// concave in the variance (`m ln(lambda)`), so the excess is at most `gradient * variance`, not at least; the
    /// bound is therefore sufficient for an excess within `eps`, and slightly stricter than the OFV tolerance; it stays the
    /// test (an engine requirement, not a widened tolerance).
    pub fn bound_gradient(&self, label: &str) -> Option<f64> {
        self.expected
            .sign_conditions
            .iter()
            .find(|c| c.get("parameter").and_then(Value::as_str) == Some(label))
            .and_then(|c| c.get("gradient"))
            .and_then(Value::as_f64)
    }
}

fn exact_dir() -> PathBuf {
    pop_dir().join("exact")
}
fn ofv_dir() -> PathBuf {
    pop_dir().join("ofv")
}

fn case_names(dir: &std::path::Path) -> Result<Vec<String>, OracleError> {
    let entries = std::fs::read_dir(dir).map_err(|e| OracleError::Io {
        path: dir.display().to_string(),
        message: e.to_string(),
    })?;
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .filter_map(|n| n.strip_suffix(".json").map(str::to_owned))
        .collect();
    names.sort();
    Ok(names)
}

/// Names of the exact cases, sorted.
pub fn list_pop_exact_cases() -> Result<Vec<String>, OracleError> {
    Ok(case_names(&exact_dir())?
        .into_iter()
        .filter(|n| n != "options")
        .collect())
}

/// One exact case.
pub fn load_pop_exact_case(id: &str) -> Result<PopExactCase, OracleError> {
    json(&exact_dir().join(format!("{id}.json")))
}

fn fit_exact_dir() -> PathBuf {
    pop_dir().join("fit_exact")
}

/// Names of the exact fit cases (`oracle/expected/pop/fit_exact/`), sorted.
pub fn list_pop_fit_cases() -> Result<Vec<String>, OracleError> {
    case_names(&fit_exact_dir())
}

/// One exact fit case.
pub fn load_pop_fit_case(id: &str) -> Result<PopFitCase, OracleError> {
    json(&fit_exact_dir().join(format!("{id}.json")))
}

/// Names of the `ofv` cases, sorted.
pub fn list_pop_ofv_cases() -> Result<Vec<String>, OracleError> {
    Ok(case_names(&ofv_dir())?
        .into_iter()
        .filter(|n| n != "options")
        .collect())
}

/// One `ofv` case.
pub fn load_pop_ofv_case(id: &str) -> Result<PopOfvCase, OracleError> {
    json(&ofv_dir().join(format!("{id}.json")))
}

// ---------------------------------------------------------------- refusals

/// What the message of a refusal must contain (words, not the exact sentence: the engine writes its own).
#[derive(Debug, Clone, Deserialize)]
pub struct PopExpectedError {
    /// The serialised code of the error (every refused row has one; for a refusal of the dataset layer it is
    /// the dataset's own code of the first affected subject, POP-INN-03.6).
    #[serde(default)]
    pub code: Option<String>,
    /// Words that must all appear in the message.
    #[serde(default)]
    pub words: Vec<String>,
    /// `spec_sentence`, `reused_sentence` or `inferred`: where the words come from.
    #[serde(default)]
    pub words_basis: String,
    /// Words that must not appear (for example the other subjects of the dataset).
    #[serde(default)]
    pub must_not_contain: Vec<String>,
}

/// A request that must not be refused, next to a refused one.
#[derive(Debug, Clone, Deserialize)]
pub struct PopControl {
    pub change: String,
    pub request: Value,
}

/// One row of `errors.json`.
#[derive(Debug, Clone, Deserialize)]
pub struct PopErrorCase {
    pub case: String,
    /// The rule id(s), for example `POP-INN-03.1; PX4`.
    pub rule: String,
    pub description: String,
    /// `refused` or `accepted`.
    pub expect: String,
    /// False for the row that is a sentence only (no request can be built that is sure to fail).
    #[serde(default = "yes")]
    pub constructible: bool,
    /// The request, as data; `None` where `constructible` is false.
    #[serde(default)]
    pub request: Option<Value>,
    #[serde(default)]
    pub error: Option<PopExpectedError>,
    #[serde(default)]
    pub reuses: Option<String>,
    #[serde(default)]
    pub control: Option<PopControl>,
    #[serde(default)]
    pub note: Option<String>,
    /// For an accepted row: the flags the covariance block of the answer must hold (POP-COV-03, POP-API-01 item 4);
    /// the request is then run as a full fit, not as an evaluation.
    #[serde(default)]
    pub expect_flags: Vec<String>,
}

fn yes() -> bool {
    true
}

/// The refusal rows of `oracle/expected/pop/errors.json`, in file order.
pub fn load_pop_errors() -> Result<Vec<PopErrorCase>, OracleError> {
    #[derive(Deserialize)]
    struct File {
        cases: Vec<PopErrorCase>,
    }
    let f: File = json(&pop_dir().join("errors.json"))?;
    Ok(f.cases)
}

// ---------------------------------------------------------------- sealed data

/// One file of a sealed design.
#[derive(Debug, Clone, Deserialize)]
pub struct PopSealedFile {
    pub replicate: usize,
    pub seed: u64,
    /// Relative to `oracle/`.
    pub path: String,
    pub rows: usize,
    pub sha256: String,
}

/// The constants of the aggregate checks (POP-ORA-04), written in the file.
#[derive(Debug, Clone, Deserialize)]
pub struct PopAggregateConstants {
    pub c_bias: f64,
    pub c_interval: f64,
    pub c_coverage: f64,
    pub nominal_coverage: f64,
}

/// The aggregate checks of a sealed design.
#[derive(Debug, Clone, Deserialize)]
pub struct PopAggregateChecks {
    /// True: the typical-value checks are asserted; false: recorded only.
    pub asserted: bool,
    pub note: String,
    pub constants: PopAggregateConstants,
}

/// The shape of a sealed design.
#[derive(Debug, Clone, Deserialize)]
pub struct PopSealedDesign {
    pub subjects: usize,
    pub times: Vec<String>,
    pub observations_per_subject: usize,
    pub observations_per_replicate: usize,
    pub replicates: usize,
}

/// The true values the data were drawn from.
#[derive(Debug, Clone, Deserialize)]
pub struct PopTruth {
    pub typical_values: BTreeMap<String, String>,
    pub omega_diagonal: BTreeMap<String, String>,
    pub omega_full: Vec<Vec<String>>,
    pub xi: BTreeMap<String, String>,
}

/// A sealed design (`oracle/expected/pop/sealed/<design>.json`).
#[derive(Debug, Clone, Deserialize)]
pub struct PopSealed {
    pub name: String,
    pub description: String,
    pub sealed: bool,
    pub model: PopModel,
    pub design: PopSealedDesign,
    pub truth: PopTruth,
    pub aggregate_checks: PopAggregateChecks,
    pub files: Vec<PopSealedFile>,
    pub manifest_sha256: String,
}

/// One sealed design.
pub fn load_pop_sealed(design: &str) -> Result<PopSealed, OracleError> {
    json(&pop_dir().join("sealed").join(format!("{design}.json")))
}

/// One independent fit of one sealed replicate (`oracle/scripts/pop_sealed_fit.R`).
#[derive(Debug, Clone, Deserialize)]
pub struct PopSealedFitRow {
    pub replicate: usize,
    /// The form of the objective (POP-OBJ-02, POP-OBJ-04), or `quadrature`.
    pub form: String,
    pub ofv: f64,
    pub cl: f64,
    pub v: f64,
    pub ka: f64,
    /// The largest projected gradient at the end of the reference fit.
    pub gradient: f64,
}

impl PopSealedFitRow {
    /// The typical value `name`, if the reference has it.
    pub fn typical_value(&self, name: &str) -> Option<f64> {
        match name {
            "cl" => Some(self.cl),
            "v" => Some(self.v),
            "ka" => Some(self.ka),
            _ => None,
        }
    }
}

/// The independent fits of a sealed design (`oracle/expected/pop/sealed_fit/<design>.json`, POP-ORA-04, D-06).
#[derive(Debug, Clone, Deserialize)]
pub struct PopSealedFits {
    pub design: String,
    /// The form a pass/fail test reads; the others are informational.
    pub reference_form: String,
    pub fits: Vec<PopSealedFitRow>,
}

impl PopSealedFits {
    /// The fits of one form, in the order of the replicates; an error if a replicate is missing or repeated.
    pub fn form(
        &self,
        form: &str,
        replicates: usize,
    ) -> Result<Vec<&PopSealedFitRow>, OracleError> {
        let mut rows: Vec<&PopSealedFitRow> = self.fits.iter().filter(|r| r.form == form).collect();
        rows.sort_by_key(|r| r.replicate);
        if rows.iter().map(|r| r.replicate).eq(1..=replicates) {
            Ok(rows)
        } else {
            Err(OracleError::Inconsistent {
                path: self.design.clone(),
                message: format!(
                    "the form `{form}` does not have one fit per replicate 1 to {replicates}"
                ),
            })
        }
    }
}

/// The independent fits of a sealed design.
pub fn load_pop_sealed_fits(design: &str) -> Result<PopSealedFits, OracleError> {
    json(&pop_dir().join("sealed_fit").join(format!("{design}.json")))
}

/// The sealed replicates of a design: dataset of replicate `k` (1-based) as subjects, in the order of the file.
pub fn load_pop_sealed_replicate(
    sealed: &PopSealed,
    k: usize,
) -> Result<Vec<PopSubject>, OracleError> {
    let file = sealed
        .files
        .iter()
        .find(|f| f.replicate == k)
        .ok_or_else(|| OracleError::Inconsistent {
            path: sealed.name.clone(),
            message: format!("no replicate {k}"),
        })?;
    let path = oracle_dir().join(&file.path);
    let text = read(&path)?;
    parse_sealed_csv(&path.display().to_string(), &text)
}

fn parse_sealed_csv(path: &str, text: &str) -> Result<Vec<PopSubject>, OracleError> {
    let mut subjects: Vec<PopSubject> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if i == 0 {
            if line != "subject,time,conc,dose" {
                return Err(OracleError::Csv {
                    path: path.to_owned(),
                    line: 1,
                    message: format!("unexpected header `{line}`"),
                });
            }
            continue;
        }
        let f: Vec<&str> = line.split(',').collect();
        let [s, t, y, d] = f.as_slice() else {
            return Err(OracleError::Csv {
                path: path.to_owned(),
                line: i + 1,
                message: "expected 4 fields".to_owned(),
            });
        };
        if subjects.last().map(|x| x.id.as_str()) != Some(*s) {
            subjects.push(PopSubject {
                id: (*s).to_owned(),
                dose: (*d).to_owned(),
                time: Vec::new(),
                y: Vec::new(),
            });
        }
        if let Some(last) = subjects.last_mut() {
            last.time.push((*t).to_owned());
            last.y.push((*y).to_owned());
        }
    }
    Ok(subjects)
}

/// Recompute the SHA-256 of every file of a sealed design and of the manifest; the first difference is an error.
pub fn verify_pop_sealed(sealed: &PopSealed) -> Result<(), OracleError> {
    let mut manifest = String::new();
    for f in &sealed.files {
        let path = oracle_dir().join(&f.path);
        let bytes = std::fs::read(&path).map_err(|e| OracleError::Io {
            path: path.display().to_string(),
            message: e.to_string(),
        })?;
        let got = sha256_hex(&bytes);
        if got != f.sha256 {
            return Err(OracleError::Inconsistent {
                path: f.path.clone(),
                message: format!(
                    "sealed file changed: sha256 is {got}, the seal says {}",
                    f.sha256
                ),
            });
        }
        let rows = bytes
            .iter()
            .filter(|b| **b == b'\n')
            .count()
            .saturating_sub(1);
        if rows != f.rows {
            return Err(OracleError::Inconsistent {
                path: f.path.clone(),
                message: format!("{rows} data rows, the seal says {}", f.rows),
            });
        }
        manifest.push_str(&format!("{} {}\n", f.path, f.sha256));
    }
    let got = sha256_hex(manifest.as_bytes());
    if got != sealed.manifest_sha256 {
        return Err(OracleError::Inconsistent {
            path: sealed.name.clone(),
            message: format!(
                "manifest sha256 is {got}, the seal says {}",
                sealed.manifest_sha256
            ),
        });
    }
    if sealed.files.len() != sealed.design.replicates {
        return Err(OracleError::Inconsistent {
            path: sealed.name.clone(),
            message: format!(
                "{} files for {} replicates",
                sealed.files.len(),
                sealed.design.replicates
            ),
        });
    }
    Ok(())
}

// ---------------------------------------------------------------- informational saemix cross-check

/// One case in `oracle/expected/pop/second_look/saemix.json` (read-only informational reference).
#[derive(Debug, Clone, Deserialize)]
pub struct PopSaemixCase {
    pub id: String,
    pub model: String,
    pub error_model: String,
    pub random_effects: Vec<String>,
    pub n_obs: usize,
    pub seed: u64,
    pub converged: bool,
    pub theta_hat: BTreeMap<String, f64>,
    pub omega_hat: Vec<Vec<f64>>,
    pub respar: Vec<f64>,
    pub minus2ll_is: f64,
    pub minus2ll_lin: f64,
}

/// Top-level `oracle/expected/pop/second_look/saemix.json`.
#[derive(Debug, Clone, Deserialize)]
pub struct PopSaemixFile {
    pub schema: u32,
    pub kind: String,
    pub informational: bool,
    pub generated_by: String,
    pub cases: Vec<PopSaemixCase>,
}

/// Loads `oracle/expected/pop/second_look/saemix.json` (read-only; never mutated).
pub fn load_pop_saemix() -> Result<PopSaemixFile, OracleError> {
    json(&pop_dir().join("second_look").join("saemix.json"))
}

/// One case of `oracle/expected/pop/saem_exact.json`. A variance at 0 has the value 0 and no standard error.
#[derive(Debug, Clone, Deserialize)]
pub struct PopSaemExactCase {
    pub id: String,
    pub random_effects: Vec<String>,
    pub ofv: f64,
    /// The OFV at the same estimate with more quadrature nodes.
    pub ofv_finer: f64,
    pub theta: BTreeMap<String, f64>,
    pub omega: Vec<f64>,
    pub xi: f64,
    pub se_theta: BTreeMap<String, f64>,
    pub se_omega: Vec<Option<f64>>,
    pub se_xi: f64,
}

/// `oracle/expected/pop/saem_exact.json`: the exact maximum of the marginal likelihood by quadrature in R.
#[derive(Debug, Clone, Deserialize)]
pub struct PopSaemExactFile {
    pub cases: Vec<PopSaemExactCase>,
}

/// Loads `oracle/expected/pop/saem_exact.json`.
pub fn load_pop_saem_exact() -> Result<PopSaemExactFile, OracleError> {
    json(&pop_dir().join("saem_exact.json"))
}

// ---------------------------------------------------------------- SHA-256 (FIPS 180-4), for the seal

const K256: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// SHA-256 of `data` as 64 lowercase hex digits. Written here because the test layer depends on nothing but
/// serde; checked against the FIPS 180-4 vectors in `tests/pop_consistency.rs`.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.extend_from_slice(&bits.to_be_bytes());
    for block in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut v = h;
        for (k, wi) in K256.iter().zip(w.iter()) {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(*k)
                .wrapping_add(*wi);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [
                t1.wrapping_add(t2),
                v[0],
                v[1],
                v[2],
                v[3].wrapping_add(t1),
                v[4],
                v[5],
                v[6],
            ];
        }
        for (a, b) in h.iter_mut().zip(v) {
            *a = a.wrapping_add(b);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}
