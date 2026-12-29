#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unreachable,
    clippy::indexing_slicing
)]
//! Layer L0: Pop-NCA V3 Laplace-EM, decoupled extravascular peak estimator C3
//! (`C3_Decoupled_V3_NormBatErl`), configurable proportional residual noise, and optional
//! diagonal noise compatibility diagnostic.
//!
//! All transcendentals delegate to `caladrius_math` and all array accesses are bounds-checked,
//! ensuring identical bits across native targets and `wasm32-unknown-unknown`.

mod basis;
mod input;
mod linalg;
mod m3;
mod noise_diagnostic;
mod peak_c3;
mod rng;
mod solver;
mod v3;

use serde::{Deserialize, Serialize};

pub use input::{
    CohortInput, ObsPoint, PeakPolicy, PopNcaError, ResidualPolicy, Route, Settings, SubjectInput,
};
pub use noise_diagnostic::{NoiseDiagnostic, NoiseStatus};

use input::{PreparedCohort, prepare_cohort};
use rng::RNG_SPEC;
use solver::{POPNCA_N_EM, SIGMA_PROP_HIST};
use v3::{CiDrawSource, fit_v3};

/// Closed 95% confidence interval `[lo, hi]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Interval {
    /// Lower bound.
    pub lo: f64,
    /// Upper bound.
    pub hi: f64,
}

/// Peak concentration summary with explicit grid provenance.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Peak {
    /// Reported peak concentration (`81`-pt grid for V3, `1601`-pt fine grid for C3).
    pub cmax: f64,
    /// Peak concentration on the `81`-pt uniform `[0, T]` grid (CI center).
    pub cmax_81: f64,
    /// Time of `cmax` on its grid (`first argmax`).
    pub tmax: Option<f64>,
    /// Time of `cmax_81` on the `81`-pt grid.
    pub tmax_81: Option<f64>,
    /// Marginal 95% confidence interval centered at `cmax_81`.
    pub ci95: Option<Interval>,
    /// Number of uniform grid points on `[0, horizon]`.
    pub grid_len: usize,
    /// Horizon `T = max_{i,j} t_{ij}`.
    pub horizon: f64,
    /// Analytical right-hand limit `C(0+)` (`>= 0` for V3, `0.0` for C3).
    pub c_0_plus: f64,
    /// Absolute discretization delta `|cmax_3201 - cmax_1601|` (for C3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discretization_abs_err: Option<f64>,
    /// Relative discretization delta `%` vs `3201`-pt grid (for C3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discretization_rel_err_pct: Option<f64>,
}

/// Status of the decoupled C3 extravascular peak branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeakStatus {
    /// `PeakPolicy::V3Only` requested; C3 not executed.
    NotRequested,
    /// `Route::IvBolus`; C3 not applicable, V3 peak applies.
    NotApplicable,
    /// `C3_Decoupled_V3_NormBatErl` computed on extravascular cohort.
    Computed,
    /// Cohort failed (e.g. 100% BLQ); C3 unavailable.
    Unavailable,
    /// C3 solver failed while V3 may have succeeded or failed.
    Failed,
}

/// Single point on a predicted concentration-time curve.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CurvePoint {
    /// Physical time since dose.
    pub time: f64,
    /// Predicted concentration (`>= 0`).
    pub conc: f64,
}

/// Per-subject Pop-NCA estimates, diagnostics, and curves.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubjectOutput {
    /// Subject identifier matching input cohort order.
    pub id: String,
    /// Last retained observation time `t_last[i]` (including BLQ rows).
    pub t_last: f64,
    /// V3 analytical `AUC_0_inf`.
    pub auc_inf: Option<f64>,
    /// V3 marginal 95% CI on `AUC_0_inf`.
    pub auc_inf_ci95: Option<Interval>,
    /// V3 analytical partial `AUC_0_t_last[i]`.
    pub auc_last: Option<f64>,
    /// V3 apparent terminal half-life `t_1/2`.
    pub t_half: Option<f64>,
    /// V3 marginal 95% CI on `t_1/2`.
    pub t_half_ci95: Option<Interval>,
    /// True when terminal slope fell back to `max(r_- / T, 1e-6)`.
    pub t_half_fallback: bool,
    /// Information reduction `Part_info(i) = 1 - Var_post(AUC_i) / Var_prior(AUC_i)`.
    pub part_info: Option<f64>,
    /// Mahalanobis atypicity `D_i^2`.
    pub d_mahal2: Option<f64>,
    /// Maximum absolute population weighted residual `PWRES_max` (`0.0` if no quantified rows).
    pub pwres_max: Option<f64>,
    /// True if subject had zero quantified observations (all BLQ).
    pub no_quantified_obs: bool,
    /// V3 81-point peak summary.
    pub peak_v3: Option<Peak>,
    /// Decoupled C3 1601-point peak summary (extravascular with `C3Extravascular` only).
    pub peak_c3: Option<Peak>,
    /// Explicit status of C3 peak estimation.
    pub peak_status: PeakStatus,
    /// `AUC_last_V3 - t_last[i] * cmax_C3` (`<= 1e-12` means geometrically compatible).
    pub compatibility_gap: Option<f64>,
    /// True when `compatibility_gap <= 1e-12` (or `true` for IV bolus).
    pub geom_compat_ok: Option<bool>,
    /// Simultaneous Bonferroni multiplier `t_{0.9875, df} / t_{0.975, df}` on log half-width.
    pub bonferroni_width_mult: Option<f64>,
    /// V3 predicted curve at `t_eval`.
    pub curve_v3: Vec<CurvePoint>,
    /// Auxiliary C3 predicted curve at `t_eval` (`Some` only when C3 is computed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curve_c3: Option<Vec<CurvePoint>>,
    /// True if this subject failed estimation.
    pub failed: bool,
}

/// Cohort-level population summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PopulationSummary {
    /// Mean `AUC_0_inf` across subjects.
    pub auc_inf_mean: Option<f64>,
    /// Arithmetic-scale 95% Student-t CI for mean `AUC_0_inf`.
    pub auc_inf_ci95: Option<Interval>,
    /// Mean `AUC_0_t_last` across subjects.
    pub auc_last_mean: Option<f64>,
    /// Arithmetic-scale 95% Student-t CI for mean `AUC_0_t_last`.
    pub auc_last_ci95: Option<Interval>,
    /// Effective degrees of freedom `d_eff`.
    pub d_eff: Option<f64>,
    /// Simultaneous Bonferroni multiplier `t_{0.9875, max(1, N-1)} / t_{0.975, max(1, N-1)}`.
    pub bonferroni_width_mult: Option<f64>,
    /// Student-t 97.5% quantile `t_{0.975, max(1, N-1)}`.
    pub t_quantile_975: Option<f64>,
}

/// Deterministic algorithmic provenance trace (zero version, commit, clock, or timing fields).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalysisTrace {
    /// V3 reference algorithm tag.
    pub v3_algorithm: String,
    /// C3 algorithm tag when executed (`None` otherwise).
    pub c3_algorithm: Option<String>,
    /// Noise diagnostic algorithm tag when executed (`None` otherwise).
    pub noise_algorithm: Option<String>,
    /// Cohort route.
    pub route: Route,
    /// Cohort dose.
    pub dose: f64,
    /// Cohort LLOQ.
    pub lloq: f64,
    /// Time normalization horizon `T`.
    pub t_scale: f64,
    /// Concentration normalization `S = P90` (`None` on 100% BLQ cohort failure).
    pub y_scale: Option<f64>,
    /// Lower normalized rate bound `r_-`.
    pub r_lo: Option<f64>,
    /// Upper normalized rate bound `r_+`.
    pub r_hi: Option<f64>,
    /// Eight V3 geometric rates in normalized time.
    pub rates: Vec<f64>,
    /// Configured residual policy.
    pub residual_policy: ResidualPolicy,
    /// Configured peak policy.
    pub peak_policy: PeakPolicy,
    /// Seed used for CI draws.
    pub ci_seed: u64,
    /// Deterministic RNG specification tag.
    pub rng_spec: String,
    /// Number of Laplace-EM passes (`4`).
    pub em_passes: usize,
    /// Fixed Newton-ADMM and CI draw budgets.
    pub budgets: String,
    /// Number of subjects in the rich subset `R` (all subjects if none marked rich).
    pub n_rich: usize,
    /// Grid length for V3 peak evaluation (`81`).
    pub t_grid_v3_len: usize,
    /// Grid length for C3 fine peak evaluation (`1601`).
    pub t_grid_c3_len: usize,
    /// Whether the cohort contains any BLQ observation.
    pub has_blq: bool,
    /// Historical reference `sigma` used for `P_*` (`0.08`).
    pub p_star_sigma: f64,
}

/// Complete output of `caladrius_popnca::run`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PopNcaOutput {
    /// Subject outputs in exact input order.
    pub subjects: Vec<SubjectOutput>,
    /// Cohort population summary.
    pub population: PopulationSummary,
    /// Optional diagonal proportional noise diagnostic (when `settings.noise_diagnostic == true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise_diagnostic: Option<NoiseDiagnostic>,
    /// True if cohort estimation failed (e.g. zero positive quantified observations).
    pub cohort_fail: bool,
    /// Failure reason tag when `cohort_fail == true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_reason: Option<String>,
    /// Non-fatal warnings (e.g. duplicate timestamps, 100%-BLQ individual subject).
    pub warnings: Vec<String>,
    /// Deterministic algorithmic trace.
    pub trace: AnalysisTrace,
}

fn build_failed_output(prepared: &PreparedCohort, reason: &str) -> PopNcaOutput {
    let n_subj = prepared.subjects.len();
    let has_blq = prepared
        .subjects
        .iter()
        .any(|s| s.obs.iter().any(|o| o.is_blq));
    let n_rich = {
        let count = prepared.subjects.iter().filter(|s| s.is_rich).count();
        if count == 0 { n_subj } else { count }
    };
    let peak_status = match (prepared.route, prepared.settings.peak) {
        (Route::IvBolus, _) => PeakStatus::NotApplicable,
        (_, PeakPolicy::V3Only) => PeakStatus::NotRequested,
        (_, PeakPolicy::C3Extravascular) => PeakStatus::Unavailable,
    };

    let subjects = prepared
        .subjects
        .iter()
        .map(|s| SubjectOutput {
            id: s.id.clone(),
            t_last: s.t_last,
            auc_inf: None,
            auc_inf_ci95: None,
            auc_last: None,
            t_half: None,
            t_half_ci95: None,
            t_half_fallback: false,
            part_info: None,
            d_mahal2: None,
            pwres_max: None,
            no_quantified_obs: !s.has_quantified,
            peak_v3: None,
            peak_c3: None,
            peak_status,
            compatibility_gap: None,
            geom_compat_ok: None,
            bonferroni_width_mult: None,
            curve_v3: Vec::new(),
            curve_c3: None,
            failed: true,
        })
        .collect();

    let noise_diagnostic = if prepared.settings.noise_diagnostic {
        Some(noise_diagnostic::run_noise_diagnostic(
            prepared, None, None, None,
        ))
    } else {
        None
    };

    PopNcaOutput {
        subjects,
        population: PopulationSummary {
            auc_inf_mean: None,
            auc_inf_ci95: None,
            auc_last_mean: None,
            auc_last_ci95: None,
            d_eff: None,
            bonferroni_width_mult: None,
            t_quantile_975: None,
        },
        noise_diagnostic,
        cohort_fail: true,
        failure_reason: Some(reason.to_owned()),
        warnings: prepared.warnings.clone(),
        trace: AnalysisTrace {
            v3_algorithm: "v3_ref".to_owned(),
            c3_algorithm: None,
            noise_algorithm: prepared
                .settings
                .noise_diagnostic
                .then(|| "noise_diag_v1".to_owned()),
            route: prepared.route,
            dose: prepared.dose,
            lloq: prepared.lloq,
            t_scale: prepared.t_scale,
            y_scale: None,
            r_lo: None,
            r_hi: None,
            rates: Vec::new(),
            residual_policy: prepared.settings.residual,
            peak_policy: prepared.settings.peak,
            ci_seed: prepared.settings.ci_seed,
            rng_spec: RNG_SPEC.to_owned(),
            em_passes: POPNCA_N_EM,
            budgets: "init=32|4x14;estep=24|4x14;mstep=36;ci=48".to_owned(),
            n_rich,
            t_grid_v3_len: 81,
            t_grid_c3_len: 1601,
            has_blq,
            p_star_sigma: SIGMA_PROP_HIST,
        },
    }
}

fn run_internal(
    input: &CohortInput,
    v3_source: CiDrawSource<'_>,
    c3_source: CiDrawSource<'_>,
) -> Result<PopNcaOutput, PopNcaError> {
    let prepared = prepare_cohort(input)?;
    let Some(y_scale) = prepared.y_scale else {
        return Ok(build_failed_output(
            &prepared,
            "no_positive_quantified_observations",
        ));
    };

    let v3_res = fit_v3(&prepared, y_scale, v3_source)?;

    let (c3_out, c3_status, c3_algo, mut warnings) = match (prepared.route, prepared.settings.peak)
    {
        (Route::IvBolus, _) => (
            None,
            PeakStatus::NotApplicable,
            None,
            prepared.warnings.clone(),
        ),
        (_, PeakPolicy::V3Only) => (
            None,
            PeakStatus::NotRequested,
            None,
            prepared.warnings.clone(),
        ),
        (Route::Oral | Route::Subcutaneous, PeakPolicy::C3Extravascular) => {
            match peak_c3::fit_c3_extravascular(&prepared, &v3_res, c3_source) {
                Ok(c3) => (
                    Some(c3),
                    PeakStatus::Computed,
                    Some("c3_norm_bat_erl".to_owned()),
                    prepared.warnings.clone(),
                ),
                Err(err) => {
                    let mut w = prepared.warnings.clone();
                    w.push(format!("C3 peak estimation failed: {err}"));
                    (
                        None,
                        PeakStatus::Failed,
                        Some("c3_norm_bat_erl".to_owned()),
                        w,
                    )
                }
            }
        }
        (Route::IvInfusion, _) => {
            return Err(PopNcaError::UnsupportedRoute {
                route: prepared.route,
                message: "intravenous infusion is not supported".to_owned(),
            });
        }
    };

    let noise_diagnostic = if prepared.settings.noise_diagnostic {
        Some(noise_diagnostic::run_noise_diagnostic(
            &prepared,
            Some(v3_res.y_scale),
            Some(v3_res.r_lo_base),
            Some(v3_res.r_hi_base),
        ))
    } else {
        None
    };

    let n_subj = prepared.subjects.len();
    let mut subjects = Vec::with_capacity(n_subj);
    for i in 0..n_subj {
        let Some(subj) = prepared.subjects.get(i) else {
            continue;
        };
        let auc_inf_i = v3_res.auc_inf.get(i).copied();
        let failed_i = auc_inf_i.is_none_or(|v| !v.is_finite() || v <= 0.0);
        let peak_c3_i = c3_out.as_ref().and_then(|c| c.peaks.get(i).copied());
        let curve_c3_i = c3_out.as_ref().and_then(|c| c.curves_eval.get(i).cloned());
        let compatibility_gap = c3_out
            .as_ref()
            .and_then(|c| c.compatibility_gap.get(i).copied());
        let geom_compat_ok = match prepared.route {
            Route::IvBolus if prepared.settings.peak == PeakPolicy::C3Extravascular => Some(true),
            _ => c3_out
                .as_ref()
                .and_then(|c| c.geom_compat_ok.get(i).copied()),
        };

        subjects.push(SubjectOutput {
            id: subj.id.clone(),
            t_last: subj.t_last,
            auc_inf: auc_inf_i,
            auc_inf_ci95: v3_res.auc_inf_ci95.get(i).copied(),
            auc_last: v3_res.auc_last.get(i).copied(),
            t_half: v3_res.t_half.get(i).copied(),
            t_half_ci95: v3_res.t_half_ci95.get(i).copied(),
            t_half_fallback: v3_res.t_half_fallback.get(i).copied().unwrap_or(false),
            part_info: v3_res.part_info.get(i).copied(),
            d_mahal2: v3_res.d_mahal2.get(i).copied(),
            pwres_max: v3_res.pwres_max.get(i).copied(),
            no_quantified_obs: !subj.has_quantified,
            peak_v3: v3_res.peak_v3.get(i).copied(),
            peak_c3: peak_c3_i,
            peak_status: c3_status,
            compatibility_gap,
            geom_compat_ok,
            bonferroni_width_mult: Some(v3_res.bonferroni_width_mult),
            curve_v3: v3_res.preds_eval.get(i).cloned().unwrap_or_default(),
            curve_c3: curve_c3_i,
            failed: failed_i,
        });
    }

    let cohort_fail = subjects.iter().any(|s| s.failed);
    if c3_status == PeakStatus::Failed {
        warnings.push("C3 peak estimation failed; V3 outputs remain valid".to_owned());
    }

    Ok(PopNcaOutput {
        subjects,
        population: PopulationSummary {
            auc_inf_mean: Some(v3_res.auc_inf_mean),
            auc_inf_ci95: Some(v3_res.ci_pop_auc_inf),
            auc_last_mean: Some(v3_res.auc_last_mean),
            auc_last_ci95: Some(v3_res.ci_pop_auc_last),
            d_eff: Some(v3_res.d_eff),
            bonferroni_width_mult: Some(v3_res.bonferroni_width_mult),
            t_quantile_975: Some(v3_res.q_mult_975),
        },
        noise_diagnostic,
        cohort_fail,
        failure_reason: cohort_fail.then(|| "subject_estimation_failed".to_owned()),
        warnings,
        trace: AnalysisTrace {
            v3_algorithm: "v3_ref".to_owned(),
            c3_algorithm: c3_algo,
            noise_algorithm: prepared
                .settings
                .noise_diagnostic
                .then(|| "noise_diag_v1".to_owned()),
            route: prepared.route,
            dose: prepared.dose,
            lloq: prepared.lloq,
            t_scale: v3_res.t_scale,
            y_scale: Some(v3_res.y_scale),
            r_lo: Some(v3_res.spec.r_min_u),
            r_hi: Some(v3_res.spec.r_max_u),
            rates: v3_res.spec.rates,
            residual_policy: prepared.settings.residual,
            peak_policy: prepared.settings.peak,
            ci_seed: prepared.settings.ci_seed,
            rng_spec: RNG_SPEC.to_owned(),
            em_passes: POPNCA_N_EM,
            budgets: "init=32|4x14;estep=24|4x14;mstep=36;ci=48".to_owned(),
            n_rich: v3_res.rich_idx.len(),
            t_grid_v3_len: 81,
            t_grid_c3_len: 1601,
            has_blq: v3_res.has_blq_any,
            p_star_sigma: SIGMA_PROP_HIST,
        },
    })
}

/// Runs Pop-NCA V3, optional decoupled C3 peak estimation, and optional diagonal noise diagnostic.
pub fn run(input: &CohortInput) -> Result<PopNcaOutput, PopNcaError> {
    let seed = input.settings.ci_seed;
    run_internal(input, CiDrawSource::Seed(seed), CiDrawSource::Seed(seed))
}

/// Test-only seam injecting Python-exported standard normal draws `(v3_eps, c3_eps)` of shape
/// `(N, 48, dim)` so CI formulas can be verified without RNG differences.
#[doc(hidden)]
pub fn run_with_normal_draws(
    input: &CohortInput,
    v3_draws: &[Vec<Vec<f64>>],
    c3_draws: Option<&[Vec<Vec<f64>>]>,
) -> Result<PopNcaOutput, PopNcaError> {
    let c3_src = match c3_draws {
        Some(d) => CiDrawSource::NormalEps(d),
        None => CiDrawSource::Seed(input.settings.ci_seed),
    };
    run_internal(input, CiDrawSource::NormalEps(v3_draws), c3_src)
}

/// Test-only seam injecting Python-exported pre-multiplied posterior perturbations `R_i * eps_{ir}`
/// of shape `(N, 48, dim)` so CI bounds match Annexe A / Cell 30 to `< 1e-8` independently of
/// eigenvector sign/degenerate subspace rotation.
#[doc(hidden)]
pub fn run_with_perturbations(
    input: &CohortInput,
    v3_deltas: &[Vec<Vec<f64>>],
    c3_deltas: Option<&[Vec<Vec<f64>>]>,
) -> Result<PopNcaOutput, PopNcaError> {
    let c3_src = match c3_deltas {
        Some(d) => CiDrawSource::Perturbations(d),
        None => CiDrawSource::Seed(input.settings.ci_seed),
    };
    run_internal(input, CiDrawSource::Perturbations(v3_deltas), c3_src)
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;
    use caladrius_testkit::Tolerance;

    fn annexe_a_iv_cohort(peak: PeakPolicy) -> CohortInput {
        let times = [0.25, 2.0, 8.0, 18.0];
        let y = [
            [11.0, 6.0, 2.0, 0.5],
            [9.0, 5.0, 1.5, 0.4],
            [10.0, 6.5, 2.1, 0.55],
            [14.0, 7.0, 2.8, 0.8],
        ];
        let subjects = y
            .iter()
            .enumerate()
            .map(|(i, row)| SubjectInput {
                id: format!("S{}", i + 1),
                observations: times
                    .iter()
                    .zip(row.iter())
                    .map(|(&time, &conc)| ObsPoint {
                        time,
                        conc,
                        is_blq: false,
                        lloq: None,
                    })
                    .collect(),
                is_rich: false,
                dose: None,
            })
            .collect();
        CohortInput {
            subjects,
            route: Route::IvBolus,
            dose: 100.0,
            lloq: 0.0,
            settings: Settings {
                residual: ResidualPolicy::Historical,
                peak,
                noise_diagnostic: false,
                ci_seed: 12345,
            },
            t_eval: vec![0.25, 2.0, 8.0, 18.0],
        }
    }

    fn annexe_a_oral_cohort(peak: PeakPolicy) -> CohortInput {
        let times = [1.5, 5.5, 12.5, 22.0];
        let y = [
            [4.0, 7.0, 3.0, 1.0],
            [3.0, 5.0, 3.2, 1.0],
            [6.0, 5.0, 4.0, 1.5],
            [1.0, 4.0, 2.0, 1.0],
        ];
        let blq = [
            [false, false, false, true],
            [false, false, false, true],
            [false, false, false, false],
            [true, false, false, true],
        ];
        let subjects = y
            .iter()
            .zip(blq.iter())
            .enumerate()
            .map(|(i, (row, b_row))| SubjectInput {
                id: format!("S{}", i + 1),
                observations: times
                    .iter()
                    .zip(row.iter().zip(b_row.iter()))
                    .map(|(&time, (&conc, &is_blq))| ObsPoint {
                        time,
                        conc,
                        is_blq,
                        lloq: None,
                    })
                    .collect(),
                is_rich: false,
                dose: None,
            })
            .collect();
        CohortInput {
            subjects,
            route: Route::Oral,
            dose: 100.0,
            lloq: 1.0,
            settings: Settings {
                residual: ResidualPolicy::Historical,
                peak,
                noise_diagnostic: false,
                ci_seed: 12345,
            },
            t_eval: vec![1.5, 5.5, 12.5, 22.0],
        }
    }

    #[test]
    fn annexe_a_iv_matches_v3_reference() {
        let out = run(&annexe_a_iv_cohort(PeakPolicy::V3Only)).unwrap();
        assert!(!out.cohort_fail);
        assert!(Tolerance::POPNCA_PARITY_V3.accepts(out.trace.y_scale.unwrap(), 10.5));
        let exp_rates = [
            1.1230339490593404,
            2.3194001875445758,
            4.7902534331110935,
            9.893302620504171,
            20.43262180333262,
            42.19946056160848,
            87.15447722916781,
            180.0,
        ];
        for (a, e) in out.trace.rates.iter().zip(exp_rates.iter()) {
            assert!(Tolerance::POPNCA_PARITY_V3.accepts(*a, *e), "{a} vs {e}");
        }
        let exp_auc_inf = [
            53.48326164724922,
            42.67644862963373,
            55.25741589601518,
            69.2695074011117,
        ];
        let exp_auc_last = [
            48.5561961844467,
            39.04303811826703,
            49.932329134190375,
            61.93496837872951,
        ];
        let exp_cmax = [
            11.029624549441726,
            9.290433614491779,
            10.631829754259824,
            13.286153589933217,
        ];
        let exp_thalf = [
            5.481327943742926,
            5.365752104223103,
            5.530968006419942,
            5.724475110317477,
        ];
        let exp_part_info = [
            0.9163851344108115,
            0.9383768301930079,
            0.9123804986856174,
            0.883145181347344,
        ];
        for i in 0..4 {
            let s = &out.subjects[i];
            assert!(
                Tolerance::POPNCA_PARITY_V3.accepts(s.auc_inf.unwrap(), exp_auc_inf[i]),
                "subj {i} auc_inf: {:?} vs {}",
                s.auc_inf,
                exp_auc_inf[i]
            );
            assert!(
                Tolerance::POPNCA_PARITY_V3.accepts(s.auc_last.unwrap(), exp_auc_last[i]),
                "subj {i} auc_last: {:?} vs {}",
                s.auc_last,
                exp_auc_last[i]
            );
            assert!(
                Tolerance::POPNCA_PARITY_V3.accepts(s.peak_v3.unwrap().cmax, exp_cmax[i]),
                "subj {i} cmax: {:?} vs {}",
                s.peak_v3.unwrap().cmax,
                exp_cmax[i]
            );
            assert!(
                Tolerance::POPNCA_PARITY_V3.accepts(s.t_half.unwrap(), exp_thalf[i]),
                "subj {i} thalf: {:?} vs {}",
                s.t_half,
                exp_thalf[i]
            );
            assert!(
                Tolerance::POPNCA_PARITY_V3.accepts(s.part_info.unwrap(), exp_part_info[i]),
                "subj {i} part_info: {:?} vs {}",
                s.part_info,
                exp_part_info[i]
            );
        }
    }

    #[test]
    fn annexe_a_oral_matches_v3_reference_and_decoupled_c3_invariants() {
        let out_v3 = run(&annexe_a_oral_cohort(PeakPolicy::V3Only)).unwrap();
        assert!(!out_v3.cohort_fail);
        assert!(Tolerance::POPNCA_PARITY_V3.accepts(out_v3.trace.y_scale.unwrap(), 5.9));
        let exp_rates = [
            2.1014399743821115,
            3.1616259017866484,
            4.756680402345223,
            7.156447079102261,
            10.766906847628544,
            16.198859823058005,
            24.371257528328886,
            36.66666666666667,
        ];
        for (a, e) in out_v3.trace.rates.iter().zip(exp_rates.iter()) {
            assert!(Tolerance::POPNCA_PARITY_V3.accepts(*a, *e), "{a} vs {e}");
        }
        let exp_auc_inf = [
            85.16624614584717,
            75.57482846513028,
            103.08565609124939,
            43.899325543275914,
        ];
        let exp_auc_last = [
            75.35746061360007,
            65.97865414075736,
            89.73953059801443,
            37.59837496715222,
        ];
        let exp_cmax = [
            6.123362587479816,
            5.139868091592363,
            6.582446735976397,
            2.816832184992156,
        ];
        let exp_thalf = [
            6.066902075568084,
            6.318840257306311,
            6.6678342591291075,
            6.6021896031708565,
        ];
        let exp_part_info = [
            0.9389180465978078,
            0.9450732913343014,
            0.9206758393763295,
            0.9658253977299492,
        ];
        for i in 0..4 {
            let s = &out_v3.subjects[i];
            assert!(
                Tolerance::POPNCA_PARITY_V3.accepts(s.auc_inf.unwrap(), exp_auc_inf[i]),
                "oral subj {i} auc_inf: {:?} vs {}",
                s.auc_inf,
                exp_auc_inf[i]
            );
            assert!(
                Tolerance::POPNCA_PARITY_V3.accepts(s.auc_last.unwrap(), exp_auc_last[i]),
                "oral subj {i} auc_last: {:?} vs {}",
                s.auc_last,
                exp_auc_last[i]
            );
            assert!(
                Tolerance::POPNCA_PARITY_V3.accepts(s.peak_v3.unwrap().cmax, exp_cmax[i]),
                "oral subj {i} cmax: {:?} vs {}",
                s.peak_v3.unwrap().cmax,
                exp_cmax[i]
            );
            assert!(
                Tolerance::POPNCA_PARITY_V3.accepts(s.t_half.unwrap(), exp_thalf[i]),
                "oral subj {i} thalf: {:?} vs {}",
                s.t_half,
                exp_thalf[i]
            );
            assert!(
                Tolerance::POPNCA_PARITY_V3.accepts(s.part_info.unwrap(), exp_part_info[i]),
                "oral subj {i} part_info: {:?} vs {}",
                s.part_info,
                exp_part_info[i]
            );
        }

        // Invariant: Enabling C3Extravascular MUST preserve every V3 output bit-for-bit (`to_bits()`)
        let out_c3 = run(&annexe_a_oral_cohort(PeakPolicy::C3Extravascular)).unwrap();
        let exp_c3_fine = [
            7.225088388716179,
            5.106731718001923,
            6.845961058182439,
            4.115986997763239,
        ];
        let exp_c3_81 = [
            7.221654573308446,
            5.104563632761312,
            6.845961058182439,
            4.110648054436313,
        ];
        let exp_c3_tmax = [4.46875, 4.85375, 2.2, 4.84];
        assert_eq!(out_v3.population, out_c3.population);
        assert!(Tolerance::POPNCA_PARITY_C3.accepts(
            out_c3.population.bonferroni_width_mult.unwrap(),
            1.3123661628384264
        ));
        for (i, (sv3, sc3)) in out_v3
            .subjects
            .iter()
            .zip(out_c3.subjects.iter())
            .enumerate()
        {
            assert_eq!(
                sv3.auc_inf.unwrap().to_bits(),
                sc3.auc_inf.unwrap().to_bits()
            );
            assert_eq!(
                sv3.auc_last.unwrap().to_bits(),
                sc3.auc_last.unwrap().to_bits()
            );
            assert_eq!(sv3.t_half.unwrap().to_bits(), sc3.t_half.unwrap().to_bits());
            assert_eq!(
                sv3.part_info.unwrap().to_bits(),
                sc3.part_info.unwrap().to_bits()
            );
            assert_eq!(
                sv3.pwres_max.unwrap().to_bits(),
                sc3.pwres_max.unwrap().to_bits()
            );
            assert_eq!(
                sv3.d_mahal2.unwrap().to_bits(),
                sc3.d_mahal2.unwrap().to_bits()
            );
            assert_eq!(sv3.auc_inf_ci95, sc3.auc_inf_ci95);
            assert_eq!(sv3.t_half_ci95, sc3.t_half_ci95);
            assert_eq!(sv3.peak_v3, sc3.peak_v3);
            assert_eq!(sv3.curve_v3, sc3.curve_v3);
            assert_eq!(sc3.peak_status, PeakStatus::Computed);
            let pk3 = sc3.peak_c3.unwrap();
            assert_eq!(pk3.grid_len, 1601);
            assert_eq!(pk3.c_0_plus, 0.0);
            assert!(Tolerance::POPNCA_PARITY_C3.accepts(pk3.cmax, exp_c3_fine[i]));
            assert!(Tolerance::POPNCA_PARITY_C3.accepts(pk3.cmax_81, exp_c3_81[i]));
            assert!(Tolerance::POPNCA_PARITY_C3.accepts(pk3.tmax.unwrap(), exp_c3_tmax[i]));
            assert_eq!(sc3.geom_compat_ok, Some(true));
            assert!(sc3.curve_c3.is_some());
        }

        // Invariant: Enabling noise_diagnostic MUST preserve V3 and C3 bit-for-bit (`to_bits()`)
        let mut diag_in = annexe_a_oral_cohort(PeakPolicy::C3Extravascular);
        diag_in.settings.noise_diagnostic = true;
        let out_diag = run(&diag_in).unwrap();
        assert_eq!(out_c3.subjects, out_diag.subjects);
        assert_eq!(out_c3.population, out_diag.population);
        assert!(out_diag.noise_diagnostic.is_some());
        assert_eq!(
            out_diag.noise_diagnostic.unwrap().status,
            NoiseStatus::UnavailableInsufficientData
        );

        // Invariant: FixedProportional(0.08) matches Historical bit-for-bit
        let mut fp08 = annexe_a_oral_cohort(PeakPolicy::C3Extravascular);
        fp08.settings.residual = ResidualPolicy::FixedProportional { fraction: 0.08 };
        let out_fp08 = run(&fp08).unwrap();
        assert_eq!(out_c3.subjects, out_fp08.subjects);
        assert_eq!(out_c3.population, out_fp08.population);
    }

    #[test]
    fn edge_cases_n1_all_blq_subject_cohort_fail_and_ragged() {
        // 1. N = 1 cohort (like worksheet 1)
        let n1 = CohortInput {
            subjects: vec![SubjectInput {
                id: "1".to_owned(),
                observations: vec![
                    ObsPoint {
                        time: 0.5,
                        conc: 2.0,
                        is_blq: false,
                        lloq: None,
                    },
                    ObsPoint {
                        time: 2.0,
                        conc: 8.0,
                        is_blq: false,
                        lloq: None,
                    },
                    ObsPoint {
                        time: 6.0,
                        conc: 3.5,
                        is_blq: false,
                        lloq: None,
                    },
                    ObsPoint {
                        time: 12.0,
                        conc: 1.0,
                        is_blq: false,
                        lloq: None,
                    },
                ],
                is_rich: false,
                dose: None,
            }],
            route: Route::Oral,
            dose: 100.0,
            lloq: 0.0,
            settings: Settings::default(),
            t_eval: vec![0.0, 2.0, 12.0],
        };
        let out_n1 = run(&n1).unwrap();
        assert!(!out_n1.cohort_fail);
        assert_eq!(out_n1.subjects.len(), 1);
        assert!(out_n1.subjects[0].auc_inf.unwrap() > 0.0);
        assert_eq!(out_n1.subjects[0].curve_v3[0].conc, 0.0);

        // 2. 100% BLQ cohort -> cohort_fail = true, None outputs
        let mut all_blq = annexe_a_oral_cohort(PeakPolicy::C3Extravascular);
        for s in &mut all_blq.subjects {
            for o in &mut s.observations {
                o.is_blq = true;
            }
        }
        let out_fail = run(&all_blq).unwrap();
        assert!(out_fail.cohort_fail);
        assert_eq!(
            out_fail.failure_reason.as_deref(),
            Some("no_positive_quantified_observations")
        );
        for s in &out_fail.subjects {
            assert!(s.auc_inf.is_none());
            assert!(s.peak_c3.is_none());
            assert_eq!(s.peak_status, PeakStatus::Unavailable);
        }

        // 3. One 100% BLQ subject inside valid ragged cohort + SC route
        let mut mixed = annexe_a_oral_cohort(PeakPolicy::C3Extravascular);
        mixed.route = Route::Subcutaneous;
        mixed.subjects[3].observations = vec![
            ObsPoint {
                time: 1.0,
                conc: 1.0,
                is_blq: true,
                lloq: None,
            },
            ObsPoint {
                time: 10.0,
                conc: 1.0,
                is_blq: true,
                lloq: None,
            },
        ];
        mixed.subjects[0].observations.push(ObsPoint {
            time: 26.0,
            conc: 0.8,
            is_blq: false,
            lloq: None,
        });
        let out_mixed = run(&mixed).unwrap();
        assert!(!out_mixed.cohort_fail);
        assert!(out_mixed.subjects[3].no_quantified_obs);
        assert_eq!(out_mixed.subjects[3].pwres_max, Some(0.0));
        assert!(out_mixed.subjects[3].auc_inf.unwrap() > 0.0);
        assert_eq!(out_mixed.subjects[3].peak_status, PeakStatus::Computed);
    }

    #[test]
    fn cell30_matches_v3_c3_intervalle_and_sigma15() {
        let times = [1.5, 5.5, 12.5, 22.0];
        let lloq = 1.2583137480126987;
        let y_obs_blq = [
            [
                5.692068438415263,
                2.5192418402023624,
                1.7863322157548496,
                lloq,
            ],
            [
                4.919221920670502,
                2.9014964937872585,
                2.625183567582495,
                lloq,
            ],
            [
                5.521574603615145,
                2.3832713552509066,
                1.8833101936957004,
                lloq,
            ],
            [
                4.851700366812322,
                2.531054707257576,
                1.4873129926857127,
                lloq,
            ],
            [
                5.280171912052591,
                2.0347989922521803,
                1.8042516112569027,
                lloq,
            ],
            [
                4.135404681112801,
                2.4022717844191153,
                2.691696844375343,
                lloq,
            ],
            [3.796380605102114, 1.9536250957386878, lloq, lloq],
            [
                5.55417224615866,
                1.980398453801548,
                1.2821278493720778,
                lloq,
            ],
            [3.8814214410866517, 1.7630953857763685, lloq, lloq],
            [4.760916282129575, 2.178154518868632, 1.57557710695601, lloq],
            [
                4.519556230455953,
                3.0878577001999616,
                2.0171738512158544,
                lloq,
            ],
            [
                5.2070849120148,
                2.5355081200573917,
                1.4489672859306792,
                lloq,
            ],
            [3.8805593999079155, 1.7907007768936147, lloq, lloq],
            [
                5.663503924873695,
                2.6291656332289164,
                1.7009857523078311,
                lloq,
            ],
            [
                4.1859519075461336,
                2.199371023054616,
                1.3997702226075424,
                lloq,
            ],
            [
                5.1509274808496555,
                2.875461479003592,
                1.8019618226264362,
                lloq,
            ],
            [
                5.550359729772204,
                3.094280891110435,
                2.7945133299874634,
                lloq,
            ],
            [
                5.367260721350044,
                3.35709348406934,
                2.3507339396612514,
                lloq,
            ],
            [
                6.5140384159530775,
                3.8984674319595576,
                2.6431034344707998,
                lloq,
            ],
            [3.672354308390122, 1.4621497459916497, lloq, lloq],
        ];
        let is_blq = [
            [false, false, false, true],
            [false, false, false, true],
            [false, false, false, true],
            [false, false, false, true],
            [false, false, false, true],
            [false, false, false, true],
            [false, false, true, true],
            [false, false, false, true],
            [false, false, true, true],
            [false, false, false, true],
            [false, false, false, true],
            [false, false, false, true],
            [false, false, true, true],
            [false, false, false, true],
            [false, false, false, true],
            [false, false, false, true],
            [false, false, false, true],
            [false, false, false, true],
            [false, false, false, true],
            [false, false, true, true],
        ];
        let subjects: Vec<SubjectInput> = y_obs_blq
            .iter()
            .zip(is_blq.iter())
            .enumerate()
            .map(|(i, (row, brow))| SubjectInput {
                id: format!("S{i}"),
                observations: times
                    .iter()
                    .zip(row.iter().zip(brow.iter()))
                    .map(|(&time, (&conc, &b))| ObsPoint {
                        time,
                        conc,
                        is_blq: b,
                        lloq: None,
                    })
                    .collect(),
                is_rich: false,
                dose: None,
            })
            .collect();

        let cohort = CohortInput {
            subjects,
            route: Route::Oral,
            dose: 100.0,
            lloq,
            settings: Settings {
                residual: ResidualPolicy::Historical,
                peak: PeakPolicy::C3Extravascular,
                noise_diagnostic: true,
                ci_seed: 1949776202,
            },
            t_eval: vec![1.5, 5.5, 12.5, 22.0],
        };
        let out = run(&cohort).unwrap();
        assert!(!out.cohort_fail);

        let exp_auc_inf = [
            62.262473284307454,
            70.92265082448775,
            61.94687634989105,
            57.00364970291106,
            57.950719761509305,
            65.80969007532799,
            46.43297779437201,
            52.0372135984624,
            45.007763704328426,
            55.330014629881816,
            65.53429992241776,
            57.375018654431024,
            45.268222928667385,
            62.008930030505645,
            51.96724186083876,
            63.61137760160901,
            75.1675092003923,
            72.57709590476802,
            80.78343312044652,
            40.779631040210475,
        ];
        let exp_auc_last = [
            53.901106427687886,
            60.2643629648831,
            53.46534318528144,
            49.3947320718067,
            50.10089333226892,
            55.677661627831334,
            40.36248094797481,
            45.728886567953055,
            39.246015015251395,
            47.8649516698418,
            55.91857462002989,
            49.926156311801684,
            39.45748096194725,
            53.766640588902035,
            44.94975154348291,
            54.799476353151526,
            64.01033210447827,
            62.024676563367436,
            69.25112908999766,
            35.71943389379225,
        ];
        let exp_cmax_v3 = [
            12.282460813814058,
            10.972894119974768,
            12.067353110857663,
            11.406143359393143,
            11.843499231748263,
            9.836723803500421,
            10.043370361077745,
            12.447556917083261,
            10.223213338265692,
            11.283041147787477,
            10.610378395566306,
            11.876273722977299,
            10.216279096772308,
            12.27405019069025,
            10.529083967957892,
            11.591612403855155,
            11.69064146664476,
            11.589687849753053,
            12.712246846981813,
            9.957523713703814,
        ];
        let exp_thalf = [
            8.037350961001604,
            8.135364742397725,
            8.08422692126113,
            8.003065975559162,
            8.110307462197586,
            8.178091633663454,
            7.993612900683615,
            7.978443166081308,
            8.005560154041387,
            8.068946627377425,
            8.075573361784704,
            7.967246033471361,
            8.003794972141101,
            8.003679739346355,
            8.036187772040952,
            8.024326944976584,
            8.106830874678309,
            8.0537330270332,
            7.9982587283422975,
            8.015982643322232,
        ];
        let exp_part_info = [
            0.867792370087658,
            0.8324256806072986,
            0.8691346705082248,
            0.886088353709059,
            0.8849701464895716,
            0.8522161819663738,
            0.9102447816943522,
            0.9063696580647499,
            0.9066656914861899,
            0.8922534920331966,
            0.850710663807875,
            0.8856677467234852,
            0.9073417294609673,
            0.8684994065086031,
            0.9025844663133067,
            0.8604314320771613,
            0.8191083781976316,
            0.8246125746685286,
            0.7996699583057458,
            0.8931265834183957,
        ];
        let exp_cmax_c3_fine = [
            6.226711401357327,
            5.488868045357627,
            6.05047238022329,
            5.361014919532056,
            5.802285169508018,
            4.730752396793627,
            4.230618654711048,
            6.0453814815096845,
            4.3127791526999495,
            5.255914131643739,
            5.066804323616433,
            5.724041787483638,
            4.312771396191851,
            6.201060615760395,
            4.656804214399674,
            5.69563221786739,
            6.146923980839815,
            5.960578787672358,
            7.159215996690048,
            4.088860948749638,
        ];
        let exp_cmax_c3_81 = [
            6.205609646561424,
            5.45141757282505,
            6.0303858177616885,
            5.333506694675401,
            5.783918040475258,
            4.699565252290162,
            4.206089085660065,
            6.032227777501918,
            4.293240689488189,
            5.2347606386853585,
            5.0515343023515396,
            5.699689236443529,
            4.292659643875456,
            6.1780829522994996,
            4.630289796279148,
            5.662851820000379,
            6.110836608583735,
            5.931307513309613,
            7.118638050603398,
            4.07299584052845,
        ];
        let exp_tmax_c3_fine = [
            2.02125,
            2.0625,
            2.02125,
            2.04875,
            2.0075,
            2.07625,
            2.04875,
            1.99375,
            2.035,
            2.02125,
            2.1037500000000002,
            2.035,
            2.035,
            2.02125,
            2.04875,
            2.04875,
            2.04875,
            2.07625,
            2.0625,
            2.02125,
        ];

        for i in 0..20 {
            let s = &out.subjects[i];
            assert!(Tolerance::POPNCA_PARITY_V3.accepts(s.auc_inf.unwrap(), exp_auc_inf[i]));
            assert!(Tolerance::POPNCA_PARITY_V3.accepts(s.auc_last.unwrap(), exp_auc_last[i]));
            assert!(Tolerance::POPNCA_PARITY_V3.accepts(s.peak_v3.unwrap().cmax, exp_cmax_v3[i]));
            assert!(Tolerance::POPNCA_PARITY_V3.accepts(s.t_half.unwrap(), exp_thalf[i]));
            assert!(Tolerance::POPNCA_PARITY_V3.accepts(s.part_info.unwrap(), exp_part_info[i]));

            let pk3 = s.peak_c3.unwrap();
            assert!(Tolerance::POPNCA_PARITY_C3.accepts(pk3.cmax, exp_cmax_c3_fine[i]));
            assert!(Tolerance::POPNCA_PARITY_C3.accepts(pk3.cmax_81, exp_cmax_c3_81[i]));
            assert!(Tolerance::POPNCA_PARITY_C3.accepts(pk3.tmax.unwrap(), exp_tmax_c3_fine[i]));
            assert_eq!(s.geom_compat_ok, Some(true));
        }

        assert!(Tolerance::POPNCA_PARITY_C3.accepts(
            out.population.bonferroni_width_mult.unwrap(),
            1.1626432129385695
        ));

        let diag = out.noise_diagnostic.unwrap();
        assert_eq!(diag.status, NoiseStatus::CompatibleAtReference);
        assert!(diag.compatible_with_configured);
        assert!(!diag.b_min_infinite);
        assert!(!diag.b_max_infinite);
        assert!(Tolerance::POPNCA_PARITY_NOISE.accepts(diag.b_min.unwrap(), 0.0));
        assert!(Tolerance::POPNCA_PARITY_NOISE.accepts(diag.b_max.unwrap(), 0.23233416306623317));
        assert!(Tolerance::POPNCA_PARITY_NOISE.accepts(diag.b_opt.unwrap(), 0.09670148607722234));
        assert!(Tolerance::POPNCA_PARITY_NOISE.accepts(diag.best_r2.unwrap(), 0.02296240304327195));
        assert!(
            Tolerance::POPNCA_PARITY_NOISE.accepts(diag.threshold_r2.unwrap(), 0.07232464027683635)
        );
        assert!(Tolerance::POPNCA_PARITY_NOISE.accepts(diag.v_star.unwrap(), 0.07709637218903229));
        assert_eq!(diag.n_moments_rows, 6);
        assert_eq!(diag.n_groups_used, 1);

        // Configurable noise sigma = 0.15 matches moteur.new(..., sigma=0.15)
        let mut cohort15 = cohort;
        cohort15.settings.residual = ResidualPolicy::FixedProportional { fraction: 0.15 };
        let out15 = run(&cohort15).unwrap();
        let exp15 = [
            60.90487783942774,
            67.26312468994632,
            60.64632816926452,
            57.038727116256624,
        ];
        for (i, &exp) in exp15.iter().enumerate() {
            assert!(Tolerance::POPNCA_PARITY_V3.accepts(out15.subjects[i].auc_inf.unwrap(), exp));
        }
    }
}
