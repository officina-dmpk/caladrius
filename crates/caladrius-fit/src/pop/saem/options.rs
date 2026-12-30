//! SAEM hyperparameters, strict validation, and structured diagnostic output types.
//!
//! All bounded integer hyperparameters use `u32` (never `usize`) and the PRNG seed uses `u64`
//! (default `123_456`, well below `2^53 - 1` for exact JSON/JS round-tripping) so option parsing
//! and validation behave identically across 64-bit native targets and `wasm32-unknown-unknown`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::pop::{PopError, invalid};

/// Default deterministic PRNG seed for SAEM (well below `2^53 - 1` for exact JSON/JS numbers).
pub const DEFAULT_SAEM_SEED: u64 = 123_456;

/// Default exploratory phase iterations (`gamma_k = 1`).
pub const DEFAULT_K1: u32 = 300;
/// Minimum allowed `k1`.
pub const MIN_K1: u32 = 1;
/// Maximum allowed `k1`.
pub const MAX_K1: u32 = 10_000;

/// Default smoothing phase iterations (`gamma_k = (k - K1 + 1)^(-alpha)`).
pub const DEFAULT_K2: u32 = 150;
/// Minimum allowed `k2`.
pub const MIN_K2: u32 = 1;
/// Maximum allowed `k2`.
pub const MAX_K2: u32 = 10_000;

/// Default Robbins–Monro exponent `alpha` in `(0.5, 1.0]`.
pub const DEFAULT_ALPHA: f64 = 1.0;

/// Minimum allowed parallel MCMC chains per subject.
pub const MIN_N_CHAINS: u32 = 1;
/// Maximum allowed parallel MCMC chains per subject.
pub const MAX_N_CHAINS: u32 = 32;
const AUTO_CHAINS_TARGET: u32 = 50;
const AUTO_CHAINS_MIN: u32 = 1;
const AUTO_CHAINS_MAX: u32 = 10;

/// Default initial MCMC burn-in passes at frozen starting parameters.
pub const DEFAULT_BURN_IN: u32 = 5;
/// Maximum allowed `burn_in` (`0` is accepted).
pub const MAX_BURN_IN: u32 = 100;

/// Default Metropolis–Hastings kernel sweep counts `[prior, mv_rw, 1d_rw]`.
pub const DEFAULT_MCMC_STEPS: [u32; 3] = [2, 2, 2];
/// Maximum sweeps per kernel in a single SAEM iteration.
pub const MAX_MCMC_STEP: u32 = 20;

/// Default Importance Sampling draws per subject.
pub const DEFAULT_IS_DRAWS: u32 = 5_000;
/// Minimum allowed `is_draws`.
pub const MIN_IS_DRAWS: u32 = 100;
/// Maximum allowed `is_draws`.
pub const MAX_IS_DRAWS: u32 = 100_000;

/// Default Student-t degrees of freedom for Importance Sampling.
pub const DEFAULT_IS_DF: u32 = 5;
/// Minimum allowed `is_df`.
pub const MIN_IS_DF: u32 = 3;
/// Maximum allowed `is_df`.
pub const MAX_IS_DF: u32 = 100;

/// Default simulated annealing flag (active during `k <= k1 / 2` only).
pub const DEFAULT_SIMULATED_ANNEALING: bool = true;

/// Default trace recording stride (`1` records every iteration).
pub const DEFAULT_TRACE_STRIDE: u32 = 1;
/// Minimum allowed `trace_stride`.
pub const MIN_TRACE_STRIDE: u32 = 1;
/// Maximum allowed `trace_stride`.
pub const MAX_TRACE_STRIDE: u32 = 100;

/// Optional SAEM hyperparameters accepted inside `PopOptions::saem`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaemOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub k1: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub k2: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpha: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n_chains: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burn_in: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcmc_steps: Option<[u32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_draws: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_proposal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_df: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simulated_annealing: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_stride: Option<u32>,
}

/// Validated Importance Sampling proposal family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IsProposal {
    StudentT { df: u32 },
    Gaussian,
}

impl IsProposal {
    pub(crate) fn id(self) -> &'static str {
        match self {
            IsProposal::StudentT { .. } => "student_t",
            IsProposal::Gaussian => "gaussian",
        }
    }

    pub(crate) fn df(self) -> Option<u32> {
        match self {
            IsProposal::StudentT { df } => Some(df),
            IsProposal::Gaussian => None,
        }
    }
}

/// Validated, concrete SAEM configuration with all defaults resolved.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ResolvedSaemOptions {
    pub seed: u64,
    pub k1: u32,
    pub k2: u32,
    pub alpha: f64,
    pub n_chains: u32,
    pub burn_in: u32,
    pub mcmc_steps: [u32; 3],
    pub is_draws: u32,
    pub is_proposal: IsProposal,
    pub simulated_annealing: bool,
    pub trace_stride: u32,
}

/// Default number of parallel chains: `ceil(50 / m).clamp(1, 10)` without `usize -> u32` overflow.
pub(crate) fn auto_n_chains(n_subjects_with_obs: usize) -> u32 {
    if n_subjects_with_obs == 0 {
        return AUTO_CHAINS_MAX;
    }
    if n_subjects_with_obs >= AUTO_CHAINS_TARGET as usize {
        return AUTO_CHAINS_MIN;
    }
    let m = n_subjects_with_obs as u32;
    AUTO_CHAINS_TARGET
        .div_ceil(m)
        .clamp(AUTO_CHAINS_MIN, AUTO_CHAINS_MAX)
}

impl ResolvedSaemOptions {
    /// Resolves defaults and validates every SAEM hyperparameter.
    pub(crate) fn resolve(
        seed: Option<u64>,
        raw: Option<&SaemOptions>,
        n_subjects_with_obs: usize,
    ) -> Result<Self, PopError> {
        let seed = seed.unwrap_or(DEFAULT_SAEM_SEED);

        let k1 = raw.and_then(|o| o.k1).unwrap_or(DEFAULT_K1);
        if !(MIN_K1..=MAX_K1).contains(&k1) {
            return Err(invalid(
                "saem.k1",
                format!("must be in {MIN_K1}..={MAX_K1}, got {k1}"),
            ));
        }

        let k2 = raw.and_then(|o| o.k2).unwrap_or(DEFAULT_K2);
        if !(MIN_K2..=MAX_K2).contains(&k2) {
            return Err(invalid(
                "saem.k2",
                format!("must be in {MIN_K2}..={MAX_K2}, got {k2}"),
            ));
        }

        let alpha = raw.and_then(|o| o.alpha).unwrap_or(DEFAULT_ALPHA);
        if !(alpha.is_finite() && alpha > 0.5 && alpha <= 1.0) {
            return Err(invalid(
                "saem.alpha",
                format!("must be finite and in (0.5, 1.0], got {alpha}"),
            ));
        }

        let n_chains = raw
            .and_then(|o| o.n_chains)
            .unwrap_or_else(|| auto_n_chains(n_subjects_with_obs));
        if !(MIN_N_CHAINS..=MAX_N_CHAINS).contains(&n_chains) {
            return Err(invalid(
                "saem.n_chains",
                format!("must be in {MIN_N_CHAINS}..={MAX_N_CHAINS}, got {n_chains}"),
            ));
        }

        let burn_in = raw.and_then(|o| o.burn_in).unwrap_or(DEFAULT_BURN_IN);
        if burn_in > MAX_BURN_IN {
            return Err(invalid(
                "saem.burn_in",
                format!("must be in 0..={MAX_BURN_IN}, got {burn_in}"),
            ));
        }

        let mcmc_steps = raw.and_then(|o| o.mcmc_steps).unwrap_or(DEFAULT_MCMC_STEPS);
        let [s0, s1, s2] = mcmc_steps;
        if s0 > MAX_MCMC_STEP || s1 > MAX_MCMC_STEP || s2 > MAX_MCMC_STEP {
            return Err(invalid(
                "saem.mcmc_steps",
                format!("each entry must be <= {MAX_MCMC_STEP}, got [{s0}, {s1}, {s2}]"),
            ));
        }
        if s0 + s1 + s2 == 0 {
            return Err(invalid(
                "saem.mcmc_steps",
                "sum of kernel steps must be at least 1",
            ));
        }

        let is_draws = raw.and_then(|o| o.is_draws).unwrap_or(DEFAULT_IS_DRAWS);
        if !(MIN_IS_DRAWS..=MAX_IS_DRAWS).contains(&is_draws) {
            return Err(invalid(
                "saem.is_draws",
                format!("must be in {MIN_IS_DRAWS}..={MAX_IS_DRAWS}, got {is_draws}"),
            ));
        }

        let is_proposal = match raw.and_then(|o| o.is_proposal.as_deref()) {
            None | Some("student_t") => {
                let df = raw.and_then(|o| o.is_df).unwrap_or(DEFAULT_IS_DF);
                if !(MIN_IS_DF..=MAX_IS_DF).contains(&df) {
                    return Err(invalid(
                        "saem.is_df",
                        format!("must be in {MIN_IS_DF}..={MAX_IS_DF}, got {df}"),
                    ));
                }
                IsProposal::StudentT { df }
            }
            Some("gaussian") => {
                if raw.and_then(|o| o.is_df).is_some() {
                    return Err(invalid(
                        "saem.is_df",
                        "not allowed when `saem.is_proposal` is \"gaussian\"",
                    ));
                }
                IsProposal::Gaussian
            }
            Some(other) => {
                return Err(invalid(
                    "saem.is_proposal",
                    format!("unknown proposal \"{other}\"; expected \"student_t\" or \"gaussian\""),
                ));
            }
        };

        let simulated_annealing = raw
            .and_then(|o| o.simulated_annealing)
            .unwrap_or(DEFAULT_SIMULATED_ANNEALING);

        let trace_stride = raw
            .and_then(|o| o.trace_stride)
            .unwrap_or(DEFAULT_TRACE_STRIDE);
        if !(MIN_TRACE_STRIDE..=MAX_TRACE_STRIDE).contains(&trace_stride) {
            return Err(invalid(
                "saem.trace_stride",
                format!("must be in {MIN_TRACE_STRIDE}..={MAX_TRACE_STRIDE}, got {trace_stride}"),
            ));
        }

        Ok(Self {
            seed,
            k1,
            k2,
            alpha,
            n_chains,
            burn_in,
            mcmc_steps,
            is_draws,
            is_proposal,
            simulated_annealing,
            trace_stride,
        })
    }

    /// Total SAEM iterations `k1 + k2` (bounded by `20_000`, never overflows `u32`).
    pub(crate) fn total_iterations(&self) -> u32 {
        self.k1 + self.k2
    }

    /// Phase of 1-indexed iteration `k`.
    pub(crate) fn phase(&self, iteration: u32) -> SaemPhase {
        if iteration <= self.k1 {
            SaemPhase::K1
        } else {
            SaemPhase::K2
        }
    }

    /// Stochastic approximation step size `gamma_k` for 1-indexed iteration `k`:
    /// `1.0` for `k <= k1`, and `(k - k1 + 1)^(-alpha)` for `k > k1`.
    pub(crate) fn step_size(&self, iteration: u32) -> f64 {
        if iteration <= self.k1 {
            1.0
        } else {
            let t = f64::from(iteration - self.k1 + 1);
            if self.alpha == 1.0 {
                1.0 / t
            } else {
                caladrius_math::pow(t, -self.alpha)
            }
        }
    }

    /// Whether variance simulated annealing is active at 1-indexed iteration `k`
    /// (`simulated_annealing && 1 <= k <= k1 / 2`, strictly disabled for `k > k1 / 2`).
    pub(crate) fn annealing_active(&self, iteration: u32) -> bool {
        self.simulated_annealing && iteration >= 1 && iteration <= self.k1 / 2
    }

    /// Whether 1-indexed iteration `k` is recorded in `SaemDiagnostics::trace`.
    /// Always retains the first and last iterations of both `K1` and `K2`.
    pub(crate) fn should_record_trace(&self, iteration: u32) -> bool {
        let total = self.total_iterations();
        if iteration == 0 || iteration > total {
            return false;
        }
        iteration == 1
            || iteration == self.k1
            || iteration == self.k1 + 1
            || iteration == total
            || (iteration - 1) % self.trace_stride == 0
    }
}

/// Phase tag for an SAEM trace row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaemPhase {
    K1,
    K2,
}

/// One recorded iteration of the SAEM trajectory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaemTraceRow {
    pub iteration: u32,
    pub phase: SaemPhase,
    pub gamma: f64,
    pub annealing_active: bool,
    pub parameters: BTreeMap<String, f64>,
    /// Per-kernel acceptance rates for this iteration (`0.0` for any kernel with 0 steps).
    pub acceptance: [f64; 3],
}

/// Summary of the multi-kernel MCMC sampler across `K1` and `K2`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McmcSummary {
    /// Mean acceptance rates for kernels 1, 2, 3 across `K1` (`0.0` when 0 proposals).
    pub acceptance_k1: [f64; 3],
    /// Mean acceptance rates for kernels 1, 2, 3 across `K2` (`0.0` when 0 proposals).
    pub acceptance_k2: [f64; 3],
    /// Final frozen multivariate random-walk scale `tau_mv` after `K1`.
    pub tau_mv: f64,
    /// Final frozen 1D component-wise scales `tau_1d` in `random_effects` order.
    pub tau_1d: Vec<f64>,
}

/// Per-subject Importance Sampling summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubjectIsSummary {
    pub id: String,
    pub ess: f64,
    pub mc_se_ofv: f64,
    pub ebe_fallback: bool,
}

/// Aggregate Importance Sampling log-likelihood and Monte Carlo precision summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportanceSamplingSummary {
    /// `"student_t"` or `"gaussian"`.
    pub proposal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub df: Option<u32>,
    pub draws: u32,
    pub log_likelihood: f64,
    pub ofv: f64,
    pub mc_se_log_likelihood: f64,
    pub mc_se_ofv: f64,
    pub ess_min: f64,
    pub ess_median: f64,
    pub ess_ratio_min: f64,
    pub rejected_draws: u64,
    pub per_subject: Vec<SubjectIsSummary>,
    /// Quality flags such as `"low_is_ess"` and `"high_is_mc_se"`.
    pub flags: Vec<String>,
}

/// SAEM-specific diagnostics block returned on `PopAnswer::saem` when `method == "saem"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaemDiagnostics {
    pub seed: u64,
    pub rng_spec: String,
    pub k1: u32,
    pub k2: u32,
    pub alpha: f64,
    pub n_chains: u32,
    pub burn_in: u32,
    pub mcmc_steps: [u32; 3],
    pub simulated_annealing: bool,
    /// Number of subjects whose EBE solve fell back to empirical `K2` moments.
    pub ebe_fallbacks: u32,
    /// How much lower the OFV is predicted to get from the estimate, by its marginal score and
    /// Hessian (`POP-SAEM-10`); absent for `evaluate_only = true`, or when they predict no minimum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicted_ofv_decrease: Option<f64>,
    /// Present for a full SAEM fit; `None` for `evaluate_only = true` (IS only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcmc: Option<McmcSummary>,
    pub importance_sampling: ImportanceSamplingSummary,
    /// Recorded iteration trajectory (empty for `evaluate_only = true`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trace: Vec<SaemTraceRow>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pop::PopErrorCode;

    fn assert_invalid(err: PopError, key: &str) {
        assert_eq!(err.code, PopErrorCode::InvalidOption, "err={err:?}");
        assert!(
            err.message.contains(key),
            "expected option `{key}` in message: {}",
            err.message
        );
    }

    #[test]
    fn defaults_and_auto_n_chains_table() {
        let res = ResolvedSaemOptions::resolve(None, None, 12).unwrap();
        assert_eq!(res.seed, DEFAULT_SAEM_SEED);
        assert_eq!(res.k1, 300);
        assert_eq!(res.k2, 150);
        assert_eq!(res.alpha, 1.0);
        assert_eq!(res.n_chains, 5);
        assert_eq!(res.burn_in, 5);
        assert_eq!(res.mcmc_steps, [2, 2, 2]);
        assert_eq!(res.is_draws, 5_000);
        assert_eq!(res.is_proposal, IsProposal::StudentT { df: 5 });
        assert_eq!(res.is_proposal.id(), "student_t");
        assert_eq!(res.is_proposal.df(), Some(5));
        assert!(res.simulated_annealing);
        assert_eq!(res.trace_stride, 1);
        assert_eq!(res.total_iterations(), 450);

        // Auto n_chains table including extreme usize boundaries.
        let cases = [
            (0usize, 10u32),
            (1, 10),
            (2, 10),
            (5, 10),
            (6, 9),
            (10, 5),
            (12, 5),
            (25, 2),
            (49, 2),
            (50, 1),
            (100, 1),
            (usize::MAX, 1),
        ];
        for (m, want) in cases {
            assert_eq!(auto_n_chains(m), want, "m={m}");
        }
    }

    #[test]
    fn valid_boundary_options_are_accepted() {
        let opt = SaemOptions {
            k1: Some(MIN_K1),
            k2: Some(MAX_K2),
            alpha: Some(0.500_001),
            n_chains: Some(MAX_N_CHAINS),
            burn_in: Some(0),
            mcmc_steps: Some([0, 2, 0]),
            is_draws: Some(MIN_IS_DRAWS),
            is_proposal: Some("gaussian".to_string()),
            is_df: None,
            simulated_annealing: Some(false),
            trace_stride: Some(MAX_TRACE_STRIDE),
        };
        let res = ResolvedSaemOptions::resolve(Some(0), Some(&opt), 12).unwrap();
        assert_eq!(res.seed, 0);
        assert_eq!(res.k1, 1);
        assert_eq!(res.k2, 10_000);
        assert_eq!(res.burn_in, 0);
        assert_eq!(res.mcmc_steps, [0, 2, 0]);
        assert_eq!(res.is_proposal, IsProposal::Gaussian);
        assert_eq!(res.is_proposal.id(), "gaussian");
        assert_eq!(res.is_proposal.df(), None);
        assert!(!res.simulated_annealing);

        let opt_t = SaemOptions {
            k1: Some(MAX_K1),
            k2: Some(MIN_K2),
            n_chains: Some(MIN_N_CHAINS),
            burn_in: Some(MAX_BURN_IN),
            mcmc_steps: Some([MAX_MCMC_STEP, 0, MAX_MCMC_STEP]),
            is_draws: Some(MAX_IS_DRAWS),
            is_proposal: Some("student_t".to_string()),
            is_df: Some(MAX_IS_DF),
            ..SaemOptions::default()
        };
        let res_t = ResolvedSaemOptions::resolve(Some(u64::MAX), Some(&opt_t), 12).unwrap();
        assert_eq!(res_t.seed, u64::MAX);
        assert_eq!(res_t.is_proposal, IsProposal::StudentT { df: MAX_IS_DF });
    }

    #[test]
    fn every_invalid_option_boundary_is_refused() {
        // k1
        assert_invalid(
            ResolvedSaemOptions::resolve(
                None,
                Some(&SaemOptions {
                    k1: Some(0),
                    ..Default::default()
                }),
                10,
            )
            .unwrap_err(),
            "saem.k1",
        );
        assert_invalid(
            ResolvedSaemOptions::resolve(
                None,
                Some(&SaemOptions {
                    k1: Some(MAX_K1 + 1),
                    ..Default::default()
                }),
                10,
            )
            .unwrap_err(),
            "saem.k1",
        );

        // k2
        assert_invalid(
            ResolvedSaemOptions::resolve(
                None,
                Some(&SaemOptions {
                    k2: Some(0),
                    ..Default::default()
                }),
                10,
            )
            .unwrap_err(),
            "saem.k2",
        );
        assert_invalid(
            ResolvedSaemOptions::resolve(
                None,
                Some(&SaemOptions {
                    k2: Some(MAX_K2 + 1),
                    ..Default::default()
                }),
                10,
            )
            .unwrap_err(),
            "saem.k2",
        );

        // alpha: NaN, +inf, -inf, <= 0.5, > 1.0
        for bad_alpha in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, 0.5, 1.0001] {
            assert_invalid(
                ResolvedSaemOptions::resolve(
                    None,
                    Some(&SaemOptions {
                        alpha: Some(bad_alpha),
                        ..Default::default()
                    }),
                    10,
                )
                .unwrap_err(),
                "saem.alpha",
            );
        }

        // n_chains
        for bad in [0, MAX_N_CHAINS + 1] {
            assert_invalid(
                ResolvedSaemOptions::resolve(
                    None,
                    Some(&SaemOptions {
                        n_chains: Some(bad),
                        ..Default::default()
                    }),
                    10,
                )
                .unwrap_err(),
                "saem.n_chains",
            );
        }

        // burn_in
        assert_invalid(
            ResolvedSaemOptions::resolve(
                None,
                Some(&SaemOptions {
                    burn_in: Some(MAX_BURN_IN + 1),
                    ..Default::default()
                }),
                10,
            )
            .unwrap_err(),
            "saem.burn_in",
        );

        // mcmc_steps: all zero or > 20 in any slot
        for bad in [[0, 0, 0], [21, 0, 0], [0, 21, 0], [0, 0, 21]] {
            assert_invalid(
                ResolvedSaemOptions::resolve(
                    None,
                    Some(&SaemOptions {
                        mcmc_steps: Some(bad),
                        ..Default::default()
                    }),
                    10,
                )
                .unwrap_err(),
                "saem.mcmc_steps",
            );
        }

        // is_draws
        for bad in [0, MIN_IS_DRAWS - 1, MAX_IS_DRAWS + 1] {
            assert_invalid(
                ResolvedSaemOptions::resolve(
                    None,
                    Some(&SaemOptions {
                        is_draws: Some(bad),
                        ..Default::default()
                    }),
                    10,
                )
                .unwrap_err(),
                "saem.is_draws",
            );
        }

        // is_proposal & is_df
        assert_invalid(
            ResolvedSaemOptions::resolve(
                None,
                Some(&SaemOptions {
                    is_proposal: Some("cauchy".to_string()),
                    ..Default::default()
                }),
                10,
            )
            .unwrap_err(),
            "saem.is_proposal",
        );
        assert_invalid(
            ResolvedSaemOptions::resolve(
                None,
                Some(&SaemOptions {
                    is_proposal: Some("gaussian".to_string()),
                    is_df: Some(5),
                    ..Default::default()
                }),
                10,
            )
            .unwrap_err(),
            "saem.is_df",
        );
        for bad_df in [0, MIN_IS_DF - 1, MAX_IS_DF + 1] {
            assert_invalid(
                ResolvedSaemOptions::resolve(
                    None,
                    Some(&SaemOptions {
                        is_df: Some(bad_df),
                        ..Default::default()
                    }),
                    10,
                )
                .unwrap_err(),
                "saem.is_df",
            );
        }

        // trace_stride
        for bad in [0, MAX_TRACE_STRIDE + 1] {
            assert_invalid(
                ResolvedSaemOptions::resolve(
                    None,
                    Some(&SaemOptions {
                        trace_stride: Some(bad),
                        ..Default::default()
                    }),
                    10,
                )
                .unwrap_err(),
                "saem.trace_stride",
            );
        }
    }

    #[test]
    fn serde_denies_unknown_fields_and_skips_none() {
        let empty = SaemOptions::default();
        let json = serde_json::to_string(&empty).unwrap();
        assert_eq!(json, "{}");
        let parsed: SaemOptions = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, empty);

        let unknown = r#"{"k1": 100, "bogus_field": 1}"#;
        assert!(serde_json::from_str::<SaemOptions>(unknown).is_err());
    }

    #[test]
    fn schedule_helpers_step_size_annealing_and_trace_stride() {
        let opt = ResolvedSaemOptions::resolve(
            None,
            Some(&SaemOptions {
                k1: Some(10),
                k2: Some(10),
                alpha: Some(0.7),
                trace_stride: Some(4),
                ..Default::default()
            }),
            10,
        )
        .unwrap();
        assert_eq!(opt.phase(1), SaemPhase::K1);
        assert_eq!(opt.phase(10), SaemPhase::K1);
        assert_eq!(opt.phase(11), SaemPhase::K2);
        assert_eq!(opt.step_size(1), 1.0);
        assert_eq!(opt.step_size(10), 1.0);
        assert_eq!(
            opt.step_size(11).to_bits(),
            caladrius_math::pow(2.0, -0.7).to_bits()
        );
        assert_eq!(
            opt.step_size(20).to_bits(),
            caladrius_math::pow(11.0, -0.7).to_bits()
        );

        // Annealing active for 1..=5, strictly off at 0 and 6..=20.
        assert!(!opt.annealing_active(0));
        assert!(opt.annealing_active(1));
        assert!(opt.annealing_active(5));
        assert!(!opt.annealing_active(6));
        assert!(!opt.annealing_active(11));

        // k1 = 1 has k1 / 2 == 0 so annealing is never active.
        let opt_k1_1 = ResolvedSaemOptions::resolve(
            None,
            Some(&SaemOptions {
                k1: Some(1),
                k2: Some(3),
                ..Default::default()
            }),
            10,
        )
        .unwrap();
        assert!(!opt_k1_1.annealing_active(1));
        assert_eq!(opt_k1_1.step_size(2), 0.5);

        // Trace stride = 4 keeps 1, 5, 9, 10 (k1), 11 (k1+1), 13, 17, 20 (total).
        let kept: Vec<u32> = (0..=21).filter(|&k| opt.should_record_trace(k)).collect();
        assert_eq!(kept, vec![1, 5, 9, 10, 11, 13, 17, 20]);
    }
}
