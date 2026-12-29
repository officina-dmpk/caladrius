//! Input types, strict validation, stable time sorting, and normalization (`T`, `P90`).

use core::fmt;

use serde::{Deserialize, Serialize};

/// Administration route for the single-dose cohort.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    /// Intravenous bolus.
    IvBolus,
    /// Oral extravascular administration.
    Oral,
    /// Subcutaneous extravascular administration.
    Subcutaneous,
    /// Intravenous infusion (explicitly refused; never treated implicitly as a bolus).
    IvInfusion,
}

impl Route {
    /// True for extravascular routes (`Oral` or `Subcutaneous`).
    pub fn is_extravascular(self) -> bool {
        matches!(self, Route::Oral | Route::Subcutaneous)
    }

    /// Canonical identifier (`iv_bolus`, `oral`, `subcutaneous`, `iv_infusion`).
    pub fn id(self) -> &'static str {
        match self {
            Route::IvBolus => "iv_bolus",
            Route::Oral => "oral",
            Route::Subcutaneous => "subcutaneous",
            Route::IvInfusion => "iv_infusion",
        }
    }
}

/// Residual proportional error configuration (`moteur.py::v3` vs `moteur.py::new`).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResidualPolicy {
    /// Historical V3 reference: `a = 0.004`, `b = 0.08`, historical `P_*`.
    #[default]
    Historical,
    /// Configured proportional noise fraction `b = fraction`, keeping `P_*` at historical `0.08`.
    FixedProportional {
        /// Proportional standard deviation fraction (e.g. `0.08` for 8%, `0.15` for 15%).
        fraction: f64,
    },
}

impl ResidualPolicy {
    /// Effective proportional fraction `b` used in `V(x)`, `s_B`, and `PWRES`.
    pub fn effective_fraction(self) -> f64 {
        match self {
            ResidualPolicy::Historical => 0.08,
            ResidualPolicy::FixedProportional { fraction } => fraction,
        }
    }
}

/// Peak estimation policy (`V3Only` vs decoupled `C3Extravascular`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeakPolicy {
    /// Report V3 81-point peak only for all routes.
    V3Only,
    /// Keep V3 identical for IV; use decoupled `C3_Decoupled_V3_NormBatErl` for Oral/SC.
    #[default]
    C3Extravascular,
}

/// Analysis settings controlling residual noise, peak estimation, diagnostic, and CI RNG seed.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// Residual variance model (`Historical` or `FixedProportional`).
    pub residual: ResidualPolicy,
    /// Peak policy (`V3Only` or `C3Extravascular`).
    pub peak: PeakPolicy,
    /// Whether to run the optional diagonal noise compatibility diagnostic without adapting sigma.
    pub noise_diagnostic: bool,
    /// Deterministic seed for CI draws (`SplitMix64` + Box–Muller).
    pub ci_seed: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            residual: ResidualPolicy::Historical,
            peak: PeakPolicy::C3Extravascular,
            noise_diagnostic: false,
            ci_seed: 42,
        }
    }
}

/// One concentration-time observation for a subject.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObsPoint {
    /// Sampling time since dose (`>= 0`, finite).
    pub time: f64,
    /// Physical concentration (`>= 0` and finite when `!is_blq`; ignored when `is_blq == true`).
    pub conc: f64,
    /// Explicit censoring flag; BLQ status is never inferred by numeric equality with LLOQ.
    pub is_blq: bool,
    /// Optional row-level LLOQ (if provided, must be finite, `> 0`, and match cohort `lloq`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lloq: Option<f64>,
}

/// One subject's profile and sampling metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectInput {
    /// Subject identifier in cohort order.
    pub id: String,
    /// Retained observations (variable / ragged length across subjects supported).
    pub observations: Vec<ObsPoint>,
    /// Rich-sampling indicator (`is_rich`). If none in cohort is `true`, all subjects form `R`.
    #[serde(default)]
    pub is_rich: bool,
    /// Optional subject-level dose; if provided, must be finite, `> 0`, and match cohort `dose`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dose: Option<f64>,
}

/// Full cohort input for `caladrius_popnca::run`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CohortInput {
    /// Cohort subjects (`N >= 1`) in fixed output order.
    pub subjects: Vec<SubjectInput>,
    /// Single administration route shared by the cohort.
    pub route: Route,
    /// Common reference dose (`> 0`, finite).
    pub dose: f64,
    /// Common LLOQ (`>= 0`, finite; strictly `> 0` if any row has `is_blq == true`).
    pub lloq: f64,
    /// Analysis settings.
    #[serde(default)]
    pub settings: Settings,
    /// Optional evaluation times for predicted curves (`preds_eval`).
    #[serde(default)]
    pub t_eval: Vec<f64>,
}

/// Structured error returned by `caladrius_popnca::run` (never panics).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum PopNcaError {
    /// Cohort has no subjects.
    EmptyCohort { message: String },
    /// Subject has no observation rows.
    EmptyObservations { subject: String, message: String },
    /// Infusion or otherwise unsupported route.
    UnsupportedRoute { route: Route, message: String },
    /// Non-finite or non-positive dose.
    InvalidDose { dose: f64, message: String },
    /// Subject dose differs from cohort dose.
    HeterogeneousDose { subject: String, message: String },
    /// Non-finite or negative LLOQ.
    InvalidLloq { lloq: f64, message: String },
    /// BLQ row present when LLOQ <= 0.
    CensoringWithoutLloq { subject: String, message: String },
    /// Row-level LLOQ differs from cohort LLOQ.
    HeterogeneousLloq { subject: String, message: String },
    /// Non-finite or non-positive residual fraction.
    InvalidResidual { fraction: f64, message: String },
    /// Non-finite or negative observation time.
    InvalidTime {
        subject: String,
        time: f64,
        message: String,
    },
    /// Non-finite or negative evaluation time.
    InvalidEvalTime { time: f64, message: String },
    /// Non-finite or negative quantified concentration.
    InvalidConcentration {
        subject: String,
        conc: f64,
        message: String,
    },
    /// Maximum observation time across the cohort is <= 0.
    ZeroTimeScale { message: String },
    /// Linear algebra failure (singular or non-SPD matrix, non-finite factorization).
    SingularMatrix { context: String, message: String },
    /// Test-only normal-draw injection shape mismatch.
    InvalidDrawShape { message: String },
}

impl PopNcaError {
    /// Stable machine-readable error code.
    pub fn code(&self) -> &'static str {
        match self {
            PopNcaError::EmptyCohort { .. } => "empty_cohort",
            PopNcaError::EmptyObservations { .. } => "empty_observations",
            PopNcaError::UnsupportedRoute { .. } => "unsupported_route",
            PopNcaError::InvalidDose { .. } => "invalid_dose",
            PopNcaError::HeterogeneousDose { .. } => "heterogeneous_dose",
            PopNcaError::InvalidLloq { .. } => "invalid_lloq",
            PopNcaError::CensoringWithoutLloq { .. } => "censoring_without_lloq",
            PopNcaError::HeterogeneousLloq { .. } => "heterogeneous_lloq",
            PopNcaError::InvalidResidual { .. } => "invalid_residual",
            PopNcaError::InvalidTime { .. } => "invalid_time",
            PopNcaError::InvalidEvalTime { .. } => "invalid_eval_time",
            PopNcaError::InvalidConcentration { .. } => "invalid_concentration",
            PopNcaError::ZeroTimeScale { .. } => "zero_time_scale",
            PopNcaError::SingularMatrix { .. } => "singular_matrix",
            PopNcaError::InvalidDrawShape { .. } => "invalid_draw_shape",
        }
    }
}

impl fmt::Display for PopNcaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            PopNcaError::EmptyCohort { message }
            | PopNcaError::EmptyObservations { message, .. }
            | PopNcaError::UnsupportedRoute { message, .. }
            | PopNcaError::InvalidDose { message, .. }
            | PopNcaError::HeterogeneousDose { message, .. }
            | PopNcaError::InvalidLloq { message, .. }
            | PopNcaError::CensoringWithoutLloq { message, .. }
            | PopNcaError::HeterogeneousLloq { message, .. }
            | PopNcaError::InvalidResidual { message, .. }
            | PopNcaError::InvalidTime { message, .. }
            | PopNcaError::InvalidEvalTime { message, .. }
            | PopNcaError::InvalidConcentration { message, .. }
            | PopNcaError::ZeroTimeScale { message }
            | PopNcaError::SingularMatrix { message, .. }
            | PopNcaError::InvalidDrawShape { message } => message.as_str(),
        };
        f.write_str(msg)
    }
}

impl std::error::Error for PopNcaError {}

/// Normalized observation row (preserving native physical time as well as `u = t / T`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct CleanObs {
    pub(crate) time: f64,
    pub(crate) conc: f64,
    pub(crate) is_blq: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct CleanSubject {
    pub(crate) id: String,
    pub(crate) obs: Vec<CleanObs>,
    pub(crate) is_rich: bool,
    pub(crate) t_last: f64,
    pub(crate) has_quantified: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct PreparedCohort {
    pub(crate) subjects: Vec<CleanSubject>,
    pub(crate) route: Route,
    pub(crate) dose: f64,
    pub(crate) lloq: f64,
    pub(crate) settings: Settings,
    pub(crate) t_eval: Vec<f64>,
    pub(crate) t_scale: f64,
    pub(crate) y_scale: Option<f64>,
    pub(crate) warnings: Vec<String>,
}

/// Exact NumPy linear percentile `np.percentile(vals, q * 100.0)` for `q in [0, 1]`.
pub(crate) fn numpy_percentile(values: &[f64], q: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    let pos = q * ((n - 1) as f64);
    let lo = (pos.floor() as usize).min(n - 1);
    let hi = (lo + 1).min(n - 1);
    let frac = pos - (lo as f64);
    let v_lo = sorted.get(lo).copied()?;
    let v_hi = sorted.get(hi).copied()?;
    Some(v_lo + frac * (v_hi - v_lo))
}

fn normalize_zero(x: f64) -> f64 {
    if x == 0.0 { 0.0 } else { x }
}

/// Validates and prepares `CohortInput` for V3/C3/noise diagnostic.
pub(crate) fn prepare_cohort(input: &CohortInput) -> Result<PreparedCohort, PopNcaError> {
    if input.subjects.is_empty() {
        return Err(PopNcaError::EmptyCohort {
            message: "cohort must contain at least one subject".to_owned(),
        });
    }
    if matches!(input.route, Route::IvInfusion) {
        return Err(PopNcaError::UnsupportedRoute {
            route: input.route,
            message: "intravenous infusion is not supported by Pop-NCA V3/C3 and cannot be treated as a bolus".to_owned(),
        });
    }
    if !input.dose.is_finite() || input.dose <= 0.0 {
        return Err(PopNcaError::InvalidDose {
            dose: input.dose,
            message: format!("cohort dose must be finite and > 0, got {}", input.dose),
        });
    }
    if !input.lloq.is_finite() || input.lloq < 0.0 {
        return Err(PopNcaError::InvalidLloq {
            lloq: input.lloq,
            message: format!("cohort LLOQ must be finite and >= 0, got {}", input.lloq),
        });
    }
    if let ResidualPolicy::FixedProportional { fraction } = input.settings.residual {
        if !fraction.is_finite() || fraction <= 0.0 {
            return Err(PopNcaError::InvalidResidual {
                fraction,
                message: format!(
                    "proportional residual fraction must be finite and > 0, got {fraction}"
                ),
            });
        }
    }
    for &t in &input.t_eval {
        if !t.is_finite() || t < 0.0 {
            return Err(PopNcaError::InvalidEvalTime {
                time: t,
                message: format!("evaluation time must be finite and >= 0, got {t}"),
            });
        }
    }

    let mut warnings = Vec::new();
    let mut subjects = Vec::with_capacity(input.subjects.len());
    let mut pos_vals = Vec::new();
    let mut t_max_global = 0.0_f64;

    for subj in &input.subjects {
        if subj.observations.is_empty() {
            return Err(PopNcaError::EmptyObservations {
                subject: subj.id.clone(),
                message: format!("subject `{}` has no observations", subj.id),
            });
        }
        if let Some(d) = subj.dose {
            if !d.is_finite() || d <= 0.0 {
                return Err(PopNcaError::InvalidDose {
                    dose: d,
                    message: format!("subject `{}` has invalid dose {d}", subj.id),
                });
            }
            if (d - input.dose).abs() > 1e-12 * input.dose.max(1.0) {
                return Err(PopNcaError::HeterogeneousDose {
                    subject: subj.id.clone(),
                    message: format!(
                        "subject `{}` dose ({d}) differs from cohort dose ({})",
                        subj.id, input.dose
                    ),
                });
            }
        }

        let mut clean_obs = Vec::with_capacity(subj.observations.len());
        let mut has_quantified = false;

        for obs in &subj.observations {
            if !obs.time.is_finite() || obs.time < 0.0 {
                return Err(PopNcaError::InvalidTime {
                    subject: subj.id.clone(),
                    time: obs.time,
                    message: format!(
                        "subject `{}` has invalid observation time {}",
                        subj.id, obs.time
                    ),
                });
            }
            let norm_t = normalize_zero(obs.time);
            if obs.is_blq {
                if input.lloq <= 0.0 {
                    return Err(PopNcaError::CensoringWithoutLloq {
                        subject: subj.id.clone(),
                        message: format!(
                            "subject `{}` has a BLQ observation but cohort LLOQ is <= 0",
                            subj.id
                        ),
                    });
                }
                if let Some(row_lloq) = obs.lloq {
                    if !row_lloq.is_finite() || row_lloq <= 0.0 {
                        return Err(PopNcaError::InvalidLloq {
                            lloq: row_lloq,
                            message: format!(
                                "subject `{}` has invalid row LLOQ {row_lloq}",
                                subj.id
                            ),
                        });
                    }
                    if (row_lloq - input.lloq).abs() > 1e-12 * input.lloq.max(1.0) {
                        return Err(PopNcaError::HeterogeneousLloq {
                            subject: subj.id.clone(),
                            message: format!(
                                "subject `{}` row LLOQ ({row_lloq}) differs from cohort LLOQ ({})",
                                subj.id, input.lloq
                            ),
                        });
                    }
                }
                clean_obs.push(CleanObs {
                    time: norm_t,
                    conc: input.lloq,
                    is_blq: true,
                });
            } else {
                if !obs.conc.is_finite() || obs.conc < 0.0 {
                    return Err(PopNcaError::InvalidConcentration {
                        subject: subj.id.clone(),
                        conc: obs.conc,
                        message: format!(
                            "subject `{}` has invalid quantified concentration {}",
                            subj.id, obs.conc
                        ),
                    });
                }
                has_quantified = true;
                if obs.conc > 0.0 {
                    pos_vals.push(obs.conc);
                }
                clean_obs.push(CleanObs {
                    time: norm_t,
                    conc: obs.conc,
                    is_blq: false,
                });
            }
        }

        // Stable sort by observation time
        clean_obs.sort_by(|a, b| a.time.total_cmp(&b.time));

        // Warn on duplicate timestamps
        let has_dup = clean_obs
            .windows(2)
            .any(|pair| match (pair.first(), pair.get(1)) {
                (Some(a), Some(b)) => a.time == b.time,
                _ => false,
            });
        if has_dup {
            warnings.push(format!(
                "subject `{}` contains duplicate observation timestamps",
                subj.id
            ));
        }

        let t_last = clean_obs.last().map_or(0.0, |o| o.time);
        if t_last > t_max_global {
            t_max_global = t_last;
        }
        if !has_quantified {
            warnings.push(format!(
                "subject `{}` has no quantified observations (100% BLQ); estimates rely on population prior",
                subj.id
            ));
        }

        subjects.push(CleanSubject {
            id: subj.id.clone(),
            obs: clean_obs,
            is_rich: subj.is_rich,
            t_last,
            has_quantified,
        });
    }

    if !t_max_global.is_finite() || t_max_global <= 0.0 {
        return Err(PopNcaError::ZeroTimeScale {
            message: format!("maximum cohort observation time must be > 0, got {t_max_global}"),
        });
    }

    let y_scale = numpy_percentile(&pos_vals, 0.9);
    if y_scale.is_none() {
        warnings.push("cohort has no positive quantified observations".to_owned());
    }

    Ok(PreparedCohort {
        subjects,
        route: input.route,
        dose: input.dose,
        lloq: input.lloq,
        settings: input.settings,
        t_eval: input.t_eval.iter().map(|&t| normalize_zero(t)).collect(),
        t_scale: t_max_global,
        y_scale,
        warnings,
    })
}

#[cfg(test)]
#[allow(clippy::indexing_slicing)]
mod tests {
    use super::*;
    use caladrius_testkit::Tolerance;

    fn sample_obs(time: f64, conc: f64, is_blq: bool) -> ObsPoint {
        ObsPoint {
            time,
            conc,
            is_blq,
            lloq: None,
        }
    }

    #[test]
    fn percentile_matches_annexe_a_scales() {
        let iv_vals = [
            11.0, 6.0, 2.0, 0.5, 9.0, 5.0, 1.5, 0.4, 10.0, 6.5, 2.1, 0.55, 14.0, 7.0, 2.8, 0.8,
        ];
        let s_iv = numpy_percentile(&iv_vals, 0.9).unwrap();
        assert!(Tolerance::POPNCA_EXACT.accepts(s_iv, 10.5));

        let oral_vals = [4.0, 7.0, 3.0, 3.0, 5.0, 3.2, 6.0, 5.0, 4.0, 1.5, 4.0, 2.0];
        let s_oral = numpy_percentile(&oral_vals, 0.9).unwrap();
        assert!(Tolerance::POPNCA_EXACT.accepts(s_oral, 5.9));
    }

    #[test]
    fn validation_refuses_infusion_and_invalid_inputs() {
        let base = CohortInput {
            subjects: vec![SubjectInput {
                id: "S1".to_owned(),
                observations: vec![sample_obs(1.0, 5.0, false), sample_obs(4.0, 1.0, false)],
                is_rich: false,
                dose: None,
            }],
            route: Route::IvInfusion,
            dose: 100.0,
            lloq: 0.0,
            settings: Settings::default(),
            t_eval: Vec::new(),
        };
        let err = prepare_cohort(&base).unwrap_err();
        assert_eq!(err.code(), "unsupported_route");

        let mut blq_no_lloq = base.clone();
        blq_no_lloq.route = Route::Oral;
        blq_no_lloq.subjects[0].observations[1].is_blq = true;
        assert_eq!(
            prepare_cohort(&blq_no_lloq).unwrap_err().code(),
            "censoring_without_lloq"
        );
    }
}
