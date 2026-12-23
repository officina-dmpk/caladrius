//! PRED, IPRED and IWRES per observation (POP-DIA-01), the CWRES of POP-DIA-02, shrinkage and information criteria
//! (POP-DIA-03, POP-DIA-04), computed from an [`Evaluation`] that kept its linearisations. Every
//! answer carries them, an evaluation's as a fit's.
//!
//! The standard deviations are two-pass (the mean first, then the sum of squared deviations), with
//! the sums in subject order and observation order (POP-DET-01).

use crate::ErrorModel;
use crate::linalg::Mat;

use super::Method;
use super::data::Subject;
use super::dense;
use super::evaluation::{Evaluation, Linearisation, SubjectValue};

/// η-shrinkage and ε-shrinkage.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Shrinkage {
    /// 1 − SD(η̂_k)/ω̂_k per random effect (divisor m₁ − 1); `None` where NC.
    pub eta: Vec<Option<f64>>,
    /// 1 − SD(IWRES) over all observations used (divisor N − 1); `None` where NC.
    pub eps: Option<f64>,
}

/// IWRES = (y − IPRED)/g(IPRED; ξ) (POP-DIA-01), for `foce` as for `foce_i`.
fn iwres(error_model: ErrorModel, xi: &[f64], y: f64, ipred: f64) -> f64 {
    (y - ipred) / error_model.sigma(xi, ipred)
}

/// The diagnostics of one subject, one element per observation used; the arrays have one length.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SubjectDiagnostics {
    pub time: Vec<f64>,
    pub y: Vec<f64>,
    pub pred: Vec<f64>,
    /// Null after FO, which has no η̂ (POP-OBJ-03).
    pub ipred: Option<Vec<f64>>,
    /// Null after FO; an element is null where the value is not finite.
    pub iwres: Option<Vec<Option<f64>>>,
    /// w_i = L_i⁻¹·(y_i − E_i), C_i = L_i·L_iᵀ (POP-DIA-02, the default form). Null after FO, for a
    /// subject with no η̂ and for one with no linearisation; an element is null where not finite.
    pub cwres_cholesky: Option<Vec<Option<f64>>>,
    /// (y_ij − E_ij)/√(C_i,jj) (POP-DIA-02, the second column). Null where `cwres_cholesky` is.
    pub cwres_diagonal: Option<Vec<Option<f64>>>,
}

/// One column of residuals, one element per observation; an element is null where not finite.
pub(crate) type Column = Vec<Option<f64>>;

/// The two CWRES of POP-DIA-02 from the linearisation at η̂: the Cholesky form
/// w = L⁻¹·(y − E), by the forward substitution that gives the distance term of OFV_i (so
/// Σ_j w_j² is that term), and the diagonal form (y_j − E_j)/√(C_jj), with C_jj = Σ_{k≤j} L_jk²
/// read from row j of the factor. `None` when `y`, E and the factor do not have one length.
pub(crate) fn cwres(y: &[f64], lin: &Linearisation) -> Option<(Column, Column)> {
    let n = y.len();
    let factor = &lin.c_factor;
    if lin.e.len() != n || factor.rows() != n || factor.cols() != n {
        return None;
    }
    let resid: Vec<f64> = y.iter().zip(&lin.e).map(|(&yj, &ej)| yj - ej).collect();
    let finite = |x: f64| x.is_finite().then_some(x);
    let cholesky = dense::forward(factor, &resid)
        .into_iter()
        .map(finite)
        .collect();
    let diagonal = resid
        .iter()
        .enumerate()
        .map(|(j, &r)| {
            let c_jj: f64 = (0..=j).map(|k| factor.at(j, k) * factor.at(j, k)).sum();
            finite(r / c_jj.sqrt())
        })
        .collect();
    Some((cholesky, diagonal))
}

/// POP-DIA-01 for one subject at the point of `value`, with the error parameters `xi` (moved).
/// `value` must have kept its linearisation: an evaluation that did not gives empty arrays.
pub(crate) fn subject_diagnostics(
    method: Method,
    error_model: ErrorModel,
    xi: &[f64],
    subject: &Subject,
    value: &SubjectValue,
) -> SubjectDiagnostics {
    let individual = method != Method::Fo;
    let mut d = SubjectDiagnostics {
        time: Vec::new(),
        y: Vec::new(),
        pred: Vec::new(),
        ipred: individual.then(Vec::new),
        iwres: individual.then(Vec::new),
        cwres_cholesky: None,
        cwres_diagonal: None,
    };
    let Some(lin) = &value.linearisation else {
        return d;
    };
    if individual && value.eta.is_some() {
        if let Some((cholesky, diagonal)) = cwres(&subject.y, lin) {
            d.cwres_cholesky = Some(cholesky);
            d.cwres_diagonal = Some(diagonal);
        }
    }
    for ((&time, &y), (&pred, &ipred)) in subject
        .times
        .iter()
        .zip(&subject.y)
        .zip(lin.pred.iter().zip(&lin.ipred))
    {
        d.time.push(time);
        d.y.push(y);
        d.pred.push(pred);
        if let Some(column) = d.ipred.as_mut() {
            column.push(ipred);
        }
        if let Some(column) = d.iwres.as_mut() {
            let w = iwres(error_model, xi, y, ipred);
            column.push(w.is_finite().then_some(w));
        }
    }
    d
}

/// Mean and two-pass standard deviation with divisor n − 1; `None` below 2 values.
fn sd(values: &[f64]) -> Option<f64> {
    if values.len() < 2 {
        return None;
    }
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let ss: f64 = values.iter().map(|x| (x - mean) * (x - mean)).sum();
    let s = (ss / (n - 1.0)).sqrt();
    s.is_finite().then_some(s)
}

/// POP-DIA-03 at the point of `evaluation` (which must have kept its linearisations), with the
/// error parameters `xi` (moved) and Ω. NC after FO, when m₁ < 2, or when ω̂_k = 0.
pub(crate) fn shrinkage(
    method: Method,
    error_model: ErrorModel,
    xi: &[f64],
    omega: &Mat,
    subjects: &[Subject],
    evaluation: &Evaluation,
) -> Shrinkage {
    let q = omega.rows();
    if method == Method::Fo {
        return Shrinkage {
            eta: vec![None; q],
            eps: None,
        };
    }
    let etas: Vec<&Vec<f64>> = evaluation
        .subjects
        .iter()
        .filter_map(|s| s.eta.as_ref())
        .collect();
    let eta = (0..q)
        .map(|k| {
            let column: Vec<f64> = etas.iter().filter_map(|e| e.get(k).copied()).collect();
            let omega_k = omega.at(k, k).sqrt();
            if !(omega_k.is_finite() && omega_k > 0.0) {
                return None;
            }
            sd(&column).map(|s| 1.0 - s / omega_k)
        })
        .collect();
    let mut residuals = Vec::new();
    for (s, value) in subjects.iter().zip(&evaluation.subjects) {
        let Some(lin) = &value.linearisation else {
            continue;
        };
        for (&y, &f) in s.y.iter().zip(&lin.ipred) {
            residuals.push(iwres(error_model, xi, y, f));
        }
    }
    let eps = sd(&residuals).map(|s| 1.0 - s);
    Shrinkage { eta, eps }
}

/// AIC = OFV + 2k and BIC = OFV + k·ln N (POP-DIA-04); `None` when the OFV is not finite.
pub(crate) fn criteria(ofv: f64, k: usize, n: usize) -> (Option<f64>, Option<f64>) {
    if !ofv.is_finite() || n == 0 {
        return (None, None);
    }
    let k = k as f64;
    let aic = ofv + 2.0 * k;
    let bic = ofv + k * caladrius_math::log(n as f64);
    (Some(aic), Some(bic))
}
