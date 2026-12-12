//! The result of a fit (`specs/fit.md` section 7): status, estimates and their statistics by name,
//! diagnostics, predicted values, smooth curve and trace. A value that cannot be computed is
//! absent (`get` gives `None`), never NaN or infinite.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::arith::sq;
use crate::engine::{EXACT_FIT, Problem};
use crate::flags::{self, FitFlag};
use crate::linalg::{Mat, inverse_gram_from_r, least_squares, symmetric_eigenvalues};
use crate::model::FitModel;
use crate::stats::{f_quantile, student_t_quantile};
use crate::{Derivatives, FitStatus};

/// One row of the minimisation trace (FIT-OUT-11).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceRow {
    /// Iteration number, 0 for the initial estimates.
    pub iteration: usize,
    /// Weighted residual sum of squares at the estimates, with the weights of these estimates.
    #[serde(
        serialize_with = "crate::float::ser",
        deserialize_with = "crate::float::de"
    )]
    pub wrss: f64,
    /// Estimates, in the parameter order of the result.
    pub estimates: Vec<f64>,
    /// Step factor ν used (None for iteration 0).
    pub step: Option<f64>,
    /// Damping λ used (0: pure Gauss-Newton).
    #[serde(
        serialize_with = "crate::float::ser",
        deserialize_with = "crate::float::de"
    )]
    pub lambda: f64,
    /// Number of step halvings.
    pub halvings: usize,
    /// Relative decrease of the weighted sum of squares in this iteration (None when not finite,
    /// e.g. an exact fit).
    pub relative_decrease: Option<f64>,
    /// −2LL at the estimates (`objective = ml` only, FIT-ML-20); `wrss` then holds the
    /// uniform residual sum of squares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub m2ll: Option<f64>,
    /// Newton decrement Δ at the estimates (`objective = ml` only, FIT-ML-08); `None` when the
    /// system is singular there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decrement: Option<f64>,
    /// The row is a Newton step of the endgame (`objective = ml`, FIT-ML-08): the iteration
    /// number goes on, and the estimates of the last row are the result. Absent for scoring
    /// iterations and for least squares.
    #[serde(default, skip_serializing_if = "is_false")]
    pub polish: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// One observation with its prediction (FIT-OUT-09).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ObservationRow {
    /// Time.
    pub time: f64,
    /// Observed concentration.
    pub observed: f64,
    /// Predicted concentration.
    pub predicted: f64,
    /// Observed − predicted.
    pub residual: f64,
    /// √w · residual.
    pub weighted_residual: f64,
    /// Weight at the solution (`1/σ²` for `objective = ml`).
    pub weight: f64,
    /// Standard deviation of the observation at the estimates (`objective = ml`, FIT-ML-18).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sigma: Option<f64>,
    /// Individual weighted residual (y − ŷ)/σ (`objective = ml`, FIT-ML-18).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iwres: Option<f64>,
}

/// One point of the smooth predicted curve (FIT-OUT-10).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CurvePoint {
    /// Time.
    pub time: f64,
    /// Predicted concentration.
    pub conc: f64,
}

/// Result of [`crate::run`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FitResult {
    pub(crate) status: FitStatus,
    pub(crate) parameters: Vec<String>,
    pub(crate) values: BTreeMap<String, f64>,
    pub(crate) observations: Vec<ObservationRow>,
    pub(crate) curve: Vec<CurvePoint>,
    pub(crate) trace: Vec<TraceRow>,
    pub(crate) partials: Vec<Vec<f64>>,
    #[serde(default)]
    pub(crate) flags: Vec<FitFlag>,
    /// The objective, written for `ml` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) objective: Option<crate::Objective>,
    /// The error model of an `ml` fit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) error_model: Option<crate::ErrorModel>,
    /// How the partial derivatives were formed (`auto` resolved; FIT-JAC-01, JAC-02).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) derivatives: Option<Derivatives>,
}

impl FitResult {
    /// How the fit ended.
    pub fn status(&self) -> FitStatus {
        self.status
    }

    /// A result by name (see `tests/oracle_fit.rs` and FIT-VOC-01): `n`, `p`, `df`;
    /// `estimate.<par>`, `se.<par>`, `cv_percent.<par>`, `ci_lo.<par>`, `ci_hi.<par>`,
    /// `planar_lo.<par>`, `planar_hi.<par>`; `covariance.<a>.<b>`, `correlation.<a>.<b>`,
    /// `eigenvalue.<i>`, `condition_number`, `kappa_jacobian`; `wrss`, `s`, `ss_weighted`,
    /// `ss_corrected`, `corr_obs_pred`, `aic`, `sbc`; secondary `cl`, `half_life`, `auc_inf`
    /// with `estimate.`, `se.`, `cv_percent.`, `ci_lo.`, `ci_hi.`. `None`: not calculated.
    pub fn get(&self, name: &str) -> Option<f64> {
        self.values.get(name).copied()
    }

    /// Every computed value, by name.
    pub fn values(&self) -> &BTreeMap<String, f64> {
        &self.values
    }

    /// Fitted parameters, in the order of the trace estimates.
    pub fn parameters(&self) -> &[String] {
        &self.parameters
    }

    /// One row per iteration including iteration 0 (FIT-OUT-11).
    pub fn trace(&self) -> &[TraceRow] {
        &self.trace
    }

    /// Observed, predicted, residuals and weights (FIT-OUT-09).
    pub fn observations(&self) -> &[ObservationRow] {
        &self.observations
    }

    /// The smooth predicted curve (FIT-OUT-10).
    pub fn curve(&self) -> &[CurvePoint] {
        &self.curve
    }

    /// ∂f(t_i)/∂θ_j at the solution, unweighted (FIT-OUT-08): `partials()[j][i]` for parameter j
    /// of [`Self::parameters`] and observation i (empty if the model failed there).
    pub fn partials(&self) -> &[Vec<f64>] {
        &self.partials
    }

    /// The same, weighted: √w_i·∂f(t_i)/∂θ_j.
    /// Empty when the final weights are undefined.
    pub fn weighted_partials(&self) -> Vec<Vec<f64>> {
        if self.observations.iter().any(|o| !o.weight.is_finite()) {
            return Vec::new();
        }
        self.partials
            .iter()
            .map(|column| {
                column
                    .iter()
                    .zip(&self.observations)
                    .map(|(d, o)| o.weight.sqrt() * d)
                    .collect()
            })
            .collect()
    }

    /// Quality flags (FIT-FLG-01): what to check; they never change a number.
    pub fn flags(&self) -> &[FitFlag] {
        &self.flags
    }

    /// How the partial derivatives were formed: `Analytic` or `ForwardDifference`, never `Auto`
    /// (FIT-JAC-01, JAC-02); the standard errors follow that Jacobian (FIT-JAC-03). `None` for a
    /// result saved before this was recorded.
    pub fn derivatives(&self) -> Option<Derivatives> {
        self.derivatives
    }
}

/// Collects named values, keeping finite ones only.
pub(crate) struct Values(pub(crate) BTreeMap<String, f64>);

impl Values {
    pub(crate) fn put(&mut self, name: impl Into<String>, value: f64) {
        if value.is_finite() {
            self.0.insert(name.into(), value);
        }
    }
}

/// Statistics at the solution (FIT-OUT-01 to 07, 09, 10).
pub(crate) fn build<M: FitModel>(
    problem: &Problem<M>,
    theta: Vec<f64>,
    pred: Vec<f64>,
    trace: Vec<TraceRow>,
    mut status: FitStatus,
) -> FitResult {
    let names = &problem.names;
    // FIT-BND-02: parameters on a bound are reported with their value only; the statistics of the
    // others are conditional on them.
    let on_bound = problem.on_bound(&theta);
    let free: Vec<usize> = (0..names.len())
        .filter(|&j| !on_bound.get(j).copied().unwrap_or(false))
        .collect();
    let at_bound: Vec<(String, f64)> = names
        .iter()
        .enumerate()
        .filter(|(j, _)| on_bound.get(*j).copied().unwrap_or(false))
        .map(|(j, name)| {
            let x = theta.get(j).copied().unwrap_or(f64::NAN);
            let lo = problem.lower.get(j).copied().unwrap_or(f64::NEG_INFINITY);
            let hi = problem.upper.get(j).copied().unwrap_or(f64::INFINITY);
            (name.clone(), if x <= lo { lo } else { hi })
        })
        .collect();
    if status == FitStatus::Converged && !at_bound.is_empty() {
        status = FitStatus::AtBound;
    }
    let free_names: Vec<String> = free.iter().filter_map(|&j| names.get(j).cloned()).collect();
    let free_theta: Vec<f64> = free.iter().filter_map(|&j| theta.get(j).copied()).collect();
    let n = problem.y.len();
    let p = free.len();
    let df = n.saturating_sub(p);
    let mut v = Values(BTreeMap::new());
    v.put("n", n as f64);
    v.put("p", p as f64);
    v.put("df", df as f64);
    for (name, x) in names.iter().zip(&theta) {
        v.put(format!("estimate.{name}"), *x);
    }
    let weights = problem.weights(&pred).unwrap_or_else(|| vec![f64::NAN; n]);
    let wrss = problem.wrss(&pred, &weights);
    v.put("wrss", wrss);

    // FIT-OUT-07 diagnostics.
    let sum_w: f64 = weights.iter().sum();
    let mean_y = problem
        .y
        .iter()
        .zip(&weights)
        .map(|(y, w)| w * y)
        .sum::<f64>()
        / sum_w;
    let mean_f = pred.iter().zip(&weights).map(|(f, w)| w * f).sum::<f64>() / sum_w;
    let ss_weighted: f64 = problem.y.iter().zip(&weights).map(|(y, w)| w * y * y).sum();
    v.put("ss_weighted", ss_weighted);
    v.put(
        "ss_corrected",
        problem
            .y
            .iter()
            .zip(&weights)
            .map(|(y, w)| w * sq(y - mean_y))
            .sum(),
    );
    let (mut syy, mut sff, mut syf) = (0.0, 0.0, 0.0);
    for ((y, f), w) in problem.y.iter().zip(&pred).zip(&weights) {
        syy += w * sq(y - mean_y);
        sff += w * sq(f - mean_f);
        syf += w * (y - mean_y) * (f - mean_f);
    }
    if syy > 0.0 && sff > 0.0 {
        v.put("corr_obs_pred", syf / (syy * sff).sqrt());
    }
    let s2 = (df > 0).then(|| wrss / df as f64);
    if let Some(s2) = s2 {
        v.put("s", s2.sqrt());
        // Not for an exact fit: ln(WRSS) of rounding noise means nothing.
        if wrss > EXACT_FIT * ss_weighted {
            let nf = n as f64;
            v.put("aic", nf * caladrius_math::log(wrss) + 2.0 * p as f64);
            v.put(
                "sbc",
                nf * caladrius_math::log(wrss) + p as f64 * caladrius_math::log(nf),
            );
        }
    }

    // Jacobian at the solution, with the method of the fit (FIT-JAC-03); also the partial
    // derivative table of FIT-OUT-08.
    let partials = problem.jacobian(&theta, &pred).unwrap_or_default();
    let free_columns: Vec<Vec<f64>> = free
        .iter()
        .filter_map(|&j| partials.get(j).cloned())
        .collect();
    let system = if free_columns.is_empty() {
        None
    } else {
        problem.scaled_system(&free_columns, &pred, &weights)
    };
    let factor = system.and_then(|(a, norms, _)| {
        let zero = vec![0.0; a.rows()];
        least_squares(&a, &zero).map(|(_, r)| (r, norms))
    });
    match factor {
        None => {
            if status == FitStatus::Converged {
                status = FitStatus::Singular;
            }
        }
        Some((r, norms)) => {
            // FIT-OUT-05: κ of the Jacobian with unit-length columns.
            let scaled_gram = r_transpose_r(&r);
            let e = symmetric_eigenvalues(&scaled_gram);
            if let (Some(max), Some(min)) = (e.first(), e.last()) {
                if *min > 0.0 {
                    v.put("kappa_jacobian", (max / min).sqrt());
                }
            }
            if let (Some(s2), Some(inv)) = (s2, inverse_gram_from_r(&r)) {
                statistics(
                    problem,
                    &free_names,
                    &free_theta,
                    &theta,
                    &Scaled {
                        s2,
                        df,
                        inv: &inv,
                        norms: &norms,
                    },
                    &mut v,
                );
            }
        }
    }

    let observations = problem
        .time
        .iter()
        .zip(&problem.y)
        .zip(pred.iter().zip(&weights))
        .map(
            |((&time, &observed), (&predicted, &weight))| ObservationRow {
                time,
                observed,
                predicted,
                residual: observed - predicted,
                weighted_residual: weight.sqrt() * (observed - predicted),
                weight,
                sigma: None,
                iwres: None,
            },
        )
        .collect();
    let flags = flags::flags(
        &problem.options.flags,
        &flags::Inputs {
            status,
            last_step: trace
                .last()
                .and_then(|row| row.step.map(|step| (row.lambda, step))),
            at_bound,
            free: &free_names,
            df,
            get: &|name: &str| v.0.get(name).copied(),
        },
    );
    FitResult {
        status,
        parameters: names.clone(),
        values: v.0,
        observations,
        curve: curve(problem, &theta),
        trace,
        partials,
        flags,
        objective: None,
        error_model: None,
        derivatives: Some(problem.options.derivatives),
    }
}

pub(crate) fn r_transpose_r(r: &Mat) -> Mat {
    let n = r.cols();
    let mut g = Mat::zeros(n, n);
    for a in 0..n {
        for b in 0..n {
            g.set(a, b, (0..n).map(|k| r.at(k, a) * r.at(k, b)).sum());
        }
    }
    g
}

/// FIT-OUT-02 to 06 from (JᵀJ)⁻¹ of the scaled Jacobian.
/// (JᵀJ)⁻¹ of the column-scaled Jacobian, its column norms, S² and the degrees of freedom.
struct Scaled<'a> {
    s2: f64,
    df: usize,
    inv: &'a Mat,
    norms: &'a [f64],
}

fn statistics<M: FitModel>(
    problem: &Problem<M>,
    names: &[String],
    theta: &[f64],
    theta_full: &[f64],
    scaled: &Scaled<'_>,
    v: &mut Values,
) {
    let (s2, df, inv_scaled, norms) = (scaled.s2, scaled.df, scaled.inv, scaled.norms);
    let p = names.len();
    let norm = |j: usize| norms.get(j).copied().unwrap_or(f64::NAN);
    let mut cov = Mat::zeros(p, p);
    for a in 0..p {
        for b in 0..p {
            cov.set(a, b, s2 * inv_scaled.at(a, b) / (norm(a) * norm(b)));
        }
    }
    let level = problem.options.confidence_level;
    let t = student_t_quantile((1.0 + level) / 2.0, df as f64);
    let planar = (p as f64 * f_quantile(level, p as f64, df as f64)).sqrt();
    let se: Vec<f64> = (0..p).map(|j| cov.at(j, j).sqrt()).collect();
    for (j, name) in names.iter().enumerate() {
        let (x, s) = (
            theta.get(j).copied().unwrap_or(f64::NAN),
            se.get(j).copied().unwrap_or(f64::NAN),
        );
        v.put(format!("se.{name}"), s);
        if x != 0.0 {
            v.put(format!("cv_percent.{name}"), 100.0 * s / x.abs());
        }
        v.put(format!("ci_lo.{name}"), x - t * s);
        v.put(format!("ci_hi.{name}"), x + t * s);
        v.put(format!("planar_lo.{name}"), x - planar * s);
        v.put(format!("planar_hi.{name}"), x + planar * s);
    }
    let mut corr = Mat::zeros(p, p);
    for (a, na) in names.iter().enumerate() {
        for (b, nb) in names.iter().enumerate() {
            if a <= b {
                v.put(format!("covariance.{na}.{nb}"), cov.at(a, b));
            }
            let c = cov.at(a, b)
                / (se.get(a).copied().unwrap_or(f64::NAN) * se.get(b).copied().unwrap_or(f64::NAN));
            corr.set(a, b, c);
            if a < b {
                v.put(format!("correlation.{na}.{nb}"), c);
            }
        }
    }
    let e = symmetric_eigenvalues(&corr);
    for (i, x) in e.iter().enumerate() {
        v.put(format!("eigenvalue.{}", i + 1), *x);
    }
    if let (Some(max), Some(min)) = (e.first(), e.last()) {
        if *min > 0.0 {
            v.put("condition_number", max / min);
        }
    }
    secondary(problem, names, theta_full, &cov, Some(t), v);
}

/// FIT-OUT-06: the secondary parameters the model defines ([`crate::FitModel::secondary`]), with
/// standard errors by the delta method.
pub(crate) fn secondary<M: FitModel>(
    problem: &Problem<M>,
    names: &[String],
    theta: &[f64],
    cov: &Mat,
    t: Option<f64>,
    v: &mut Values,
) {
    for quantity in problem
        .model
        .secondary(problem.dose, &problem.params(theta))
    {
        let (name, value) = (quantity.name, quantity.value);
        let grad: Vec<f64> = names
            .iter()
            .map(|n| quantity.gradient.get(n).copied().unwrap_or(0.0))
            .collect();
        let mut var = 0.0;
        for (a, ga) in grad.iter().enumerate() {
            for (b, gb) in grad.iter().enumerate() {
                var += ga * cov.at(a, b) * gb;
            }
        }
        let se = var.sqrt();
        v.put(format!("estimate.{name}"), value);
        v.put(format!("se.{name}"), se);
        if value != 0.0 {
            v.put(format!("cv_percent.{name}"), 100.0 * se / value.abs());
        }
        if let Some(t) = t {
            v.put(format!("ci_lo.{name}"), value - t * se);
            v.put(format!("ci_hi.{name}"), value + t * se);
        }
    }
}

/// FIT-OUT-10: `n_curve` equally spaced times from the first to the last observation time.
pub(crate) fn curve<M: FitModel>(problem: &Problem<M>, theta: &[f64]) -> Vec<CurvePoint> {
    let n = problem.options.n_curve;
    let lo = problem.time.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = problem
        .time
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    if n == 0 || !(lo.is_finite() && hi.is_finite()) {
        return Vec::new();
    }
    let times: Vec<f64> = (0..n)
        .map(|i| {
            if n == 1 {
                lo
            } else {
                lo + (hi - lo) * i as f64 / (n - 1) as f64
            }
        })
        .collect();
    problem
        .predict_at(theta, &times)
        .map(|conc| {
            times
                .iter()
                .zip(conc)
                .map(|(&time, conc)| CurvePoint { time, conc })
                .collect()
        })
        .unwrap_or_default()
}
