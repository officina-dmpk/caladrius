//! The two-stage start of POP-EST-05: one maximum-likelihood fit per subject (brick 2), then the
//! geometric means of the typical values, the sample covariance of their logarithms, and the mean of
//! the error parameters on the variance scale.
//!
//! It runs only for a fit (not for `evaluate_only`), only for the catalogue models (the test model
//! has no individual fit), and only when the request leaves a typical value, Ω or an error parameter
//! out. A value the request gives is used as given (POP-EST-05: "the user's initial values, where
//! given, are used").

use std::collections::BTreeMap;

use caladrius_models::ModelId;

use crate::linalg::Mat;
use crate::{Bounds, ErrorModel, FitFlag, FitInput, FitOptions, FitStatus, Weighting};

use super::data::Subject;
use super::phi::at;
use super::{PopError, invalid};

/// What the two-stage start gives.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TwoStage {
    /// θ⁰ for every name asked for.
    pub theta: BTreeMap<String, f64>,
    /// Ω⁰, q × q, in the order of the random effects (diagonal for `diagonal`).
    pub omega: Mat,
    /// ξ⁰ on the moved scale (FIT-ML-05), the mean over the surviving subjects.
    pub xi: Vec<f64>,
    /// The subjects left out of the means, in dataset order.
    pub left_out: Vec<String>,
    /// m₂.
    pub survivors: usize,
    /// Set when a block Ω⁰ was not positive definite and its diagonal is used.
    pub note: Option<String>,
}

/// What the request leaves out besides the error parameters. Only a part that is needed can refuse
/// the start (POP-EST-05 item 3).
pub(crate) struct Needs<'a> {
    pub theta: &'a [String],
    pub omega: bool,
}

/// One parameter of an individual result, converting between the rate constant and the clearance
/// of a one-compartment model (cl = k·v) when the individual fit used the other one (FIT-INI-01
/// gives v and k). `None` when the result has neither.
fn individual_value(values: &BTreeMap<String, f64>, name: &str) -> Option<f64> {
    let get = |n: &str| values.get(&format!("estimate.{n}")).copied();
    if let Some(x) = get(name) {
        return Some(x);
    }
    match name {
        "cl" => Some(get("k")? * get("v")?),
        "k" => Some(get("cl")? / get("v")?),
        _ => None,
    }
}

/// The largest share of a subject's first positive sampling time a computed lag may take, the rule
/// FIT-INI-03 applies to one subject.
const LAG_SHARE: f64 = 0.9;

/// `x` brought inside the bounds the request gives for `name`.
fn inside(bounds: &BTreeMap<String, Bounds>, name: &str, x: f64) -> f64 {
    let b = bounds.get(name).copied().unwrap_or_default();
    x.max(b.lower.unwrap_or(f64::NEG_INFINITY))
        .min(b.upper.unwrap_or(f64::INFINITY))
}

/// The initial estimates of one individual fit in the parameters `names`, when the values FIT-INI-01
/// generates cannot be used as they are: a parameter is held, bounded, or is a duration the request
/// gives. The generated values are converted to the parameters of the population fit, the user's
/// values replace them, and the bounds hold them. `None` when the data give no estimate.
fn individual_start(
    model: ModelId,
    names: &[String],
    held: &BTreeMap<String, f64>,
    initial: &BTreeMap<String, f64>,
    bounds: &BTreeMap<String, Bounds>,
    s: &Subject,
) -> Option<BTreeMap<String, f64>> {
    let mut input = held.clone();
    if let Some(d) = initial.get("dur") {
        input.entry("dur".to_string()).or_insert(*d);
    }
    let generated = crate::initial_estimates(model, s.dose, &s.times, &s.y, &input).ok()?;
    names
        .iter()
        .map(|n| {
            let x = initial
                .get(n)
                .or_else(|| generated.get(n))
                .copied()
                .or_else(|| match n.as_str() {
                    "cl" => {
                        Some(generated.get("k")? * held.get("v").or_else(|| generated.get("v"))?)
                    }
                    _ => None,
                })?;
            Some((n.clone(), inside(bounds, n, x)))
        })
        .collect()
}

/// POP-EST-05 for the parameters `names` (the typical values of the population fit that are not
/// fixed), given `fixed` (held typical values, passed to every individual fit) and `initial` (the
/// user's values, used as the initial estimates of each individual fit when they name every
/// parameter; otherwise FIT-INI-01 generates them per subject).
#[allow(clippy::too_many_arguments)]
pub(crate) fn two_stage(
    model: ModelId,
    names: &[String],
    random_effects: &[String],
    block: bool,
    error_model: ErrorModel,
    fixed: &BTreeMap<String, f64>,
    initial: &BTreeMap<String, f64>,
    bounds: &BTreeMap<String, Bounds>,
    needs: &Needs<'_>,
    subjects: &[Subject],
) -> Result<TwoStage, PopError> {
    let complete = names.iter().all(|n| initial.contains_key(n));
    // FIT-INI-01 generates every parameter, as `v` and `k`, except a held `dur` or `tlag`.
    let generated = !complete
        && fixed.keys().all(|n| n == "dur" || n == "tlag")
        && bounds.is_empty()
        && !initial.contains_key("dur");
    let mut rows: Vec<Vec<f64>> = Vec::new();
    let mut xis: Vec<Vec<f64>> = Vec::new();
    let mut left_out = Vec::new();
    for s in subjects {
        if s.y.is_empty() {
            continue;
        }
        let mut options = FitOptions::maximum_likelihood(error_model);
        options.fixed = fixed.clone();
        if let Some(d) = s.duration {
            options.fixed.insert("dur".to_string(), d);
        }
        options.bounds = bounds.clone();
        let start = if generated {
            Some(BTreeMap::new())
        } else if complete {
            Some(
                names
                    .iter()
                    .filter_map(|n| initial.get(n).map(|x| (n.clone(), inside(bounds, n, *x))))
                    .collect(),
            )
        } else {
            individual_start(model, names, &options.fixed, initial, bounds, s)
        };
        let Some(start) = start else {
            left_out.push(s.id.clone());
            continue;
        };
        let input = FitInput {
            model,
            dose: s.dose,
            time: s.times.clone(),
            conc: s.y.clone(),
            weighting: Weighting::Uniform,
            initial: start,
            options,
        };
        let row = crate::run(&input).ok().and_then(|r| {
            // On a bound the request gives, the value is the one the fit may use; on any other the
            // subject is left out.
            let usable = match r.status() {
                FitStatus::Converged => true,
                FitStatus::AtBound => r.flags().iter().all(|f| match f {
                    FitFlag::AtBound { parameter, bound } => bounds
                        .get(parameter)
                        .is_some_and(|b| b.lower == Some(*bound) || b.upper == Some(*bound)),
                    _ => true,
                }),
                _ => false,
            };
            if !usable {
                return None;
            }
            let values = r.values();
            let theta: Option<Vec<f64>> = names
                .iter()
                .map(|n| individual_value(values, n).filter(|x| x.is_finite()))
                .collect();
            let user: Option<Vec<f64>> = error_model
                .names()
                .iter()
                .map(|n| values.get(&format!("estimate.{n}")).copied())
                .collect();
            Some((theta?, error_model.moved_from_user(&user?)))
        });
        match row {
            Some((theta, xi)) => {
                rows.push(theta);
                xis.push(xi);
            }
            None => left_out.push(s.id.clone()),
        }
    }
    let m2 = rows.len();
    if m2 < 2 {
        let (option, give) = if needs.theta.is_empty() {
            ("omega", "give the matrix `omega`")
        } else {
            (
                "initial",
                "give the typical values in `initial` and the matrix `omega`",
            )
        };
        return Err(invalid(
            option,
            format!(
                "the two-stage start needs at least 2 subjects whose individual fit converges and {m2} did; {give}"
            ),
        ));
    }
    let n2 = m2 as f64;
    let mut theta = BTreeMap::new();
    for (j, name) in names.iter().enumerate() {
        let column: Vec<f64> = rows.iter().map(|r| at(r, j)).collect();
        let value = if random_effects.contains(name) {
            if needs.theta.contains(name) && column.iter().any(|x| x.is_nan() || *x <= 0.0) {
                return Err(invalid(
                    "initial",
                    format!(
                        "the two-stage start needs positive individual values of `{name}`; give its typical value in `initial`"
                    ),
                ));
            }
            caladrius_math::exp(column.iter().map(|x| caladrius_math::log(*x)).sum::<f64>() / n2)
        } else {
            column.iter().sum::<f64>() / n2
        };
        // The mean of the lags can pass the first samples of a subject, where the population
        // prediction would then be 0.
        let value = if name == "tlag" {
            let first = subjects
                .iter()
                .flat_map(|s| s.times.iter().zip(&s.y))
                .filter(|(t, y)| **t > 0.0 && **y > 0.0)
                .map(|(t, _)| *t)
                .fold(f64::INFINITY, f64::min);
            value.min(LAG_SHARE * first)
        } else {
            value
        };
        theta.insert(name.clone(), inside(bounds, name, value));
    }
    // Ω⁰: the sample covariance of the logarithms, divisor m₂ − 1.
    let q = random_effects.len();
    let logs: Vec<Vec<f64>> = rows
        .iter()
        .map(|r| {
            random_effects
                .iter()
                .map(|re| {
                    names
                        .iter()
                        .position(|n| n == re)
                        .map_or(f64::NAN, |j| caladrius_math::log(at(r, j)))
                })
                .collect()
        })
        .collect();
    let means: Vec<f64> = (0..q)
        .map(|k| logs.iter().map(|r| at(r, k)).sum::<f64>() / n2)
        .collect();
    let mut omega = Mat::zeros(q, q);
    for a in 0..q {
        for b in 0..=a {
            if !block && a != b {
                continue;
            }
            let s: f64 = logs
                .iter()
                .map(|r| (at(r, a) - at(&means, a)) * (at(r, b) - at(&means, b)))
                .sum::<f64>()
                / (n2 - 1.0);
            omega.set(a, b, s);
            omega.set(b, a, s);
        }
    }
    for (k, re) in random_effects.iter().enumerate() {
        let d = omega.at(k, k);
        if needs.omega && !(d.is_finite() && d > 0.0) {
            return Err(invalid(
                "omega",
                format!(
                    "the two-stage start gives a variance of {d} for the random effect of `{re}` (the individual values do not vary); give the matrix `omega`"
                ),
            ));
        }
    }
    let mut note = None;
    if needs.omega && block && super::dense::cholesky(&omega).is_none() {
        for a in 0..q {
            for b in 0..q {
                if a != b {
                    omega.set(a, b, 0.0);
                }
            }
        }
        note = Some(
            "the two-stage covariance of the random effects is not positive definite; its diagonal is used for the start".to_string(),
        );
    }
    let nx = error_model.q();
    // Summed in subject order.
    let xi: Vec<f64> = (0..nx)
        .map(|k| xis.iter().map(|row| at(row, k)).sum::<f64>() / n2)
        .collect();
    Ok(TwoStage {
        theta,
        omega,
        xi,
        left_out,
        survivors: m2,
        note,
    })
}
