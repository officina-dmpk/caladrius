//! PRED, IPRED and IWRES per observation (POP-DIA-01), the CWRES of POP-DIA-02, shrinkage and information criteria
//! (POP-DIA-03, POP-DIA-04), computed from an [`Evaluation`] that kept its linearisations. Every
//! answer carries them, an evaluation's as a fit's.
//!
//! The standard deviations are two-pass (the mean first, then the sum of squared deviations), with
//! the sums in subject order and observation order (POP-DET-01).

use crate::ErrorModel;
use crate::linalg::Mat;

use super::data::Subject;
use super::dense;
use super::evaluation::{Evaluation, Linearisation, SubjectValue};
use super::phi::{Coord, Layout};
use super::structure::Structure;
use super::{Method, Setup};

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

/// Partition of the free coordinates of `layout` into `(d_r, d_f)` for Delattre–Lavielle–Poursat
/// (2014) `BIC_LME`:
/// - `d_r`: free typical values carrying a random effect plus free elements of `Omega`
///   (effective sample size `m`, number of active subjects);
/// - `d_f`: free typical values without a random effect plus free residual error parameters `xi`
///   (effective sample size `N`, number of observations).
///
/// Always satisfies `d_r + d_f == layout.len()` (fixed parameters excluded; bounded parameters
/// included, matching `POP-DIA-04`).
pub(crate) fn bic_lme_counts(setup: &Setup, layout: &Layout) -> (usize, usize) {
    let mut d_r = 0_usize;
    let mut d_f = 0_usize;
    for coord in &layout.coords {
        match coord {
            Coord::OmegaLog(_) | Coord::OmegaOff(_, _) => d_r += 1,
            Coord::Xi(_) => d_f += 1,
            Coord::Theta { name, .. } => {
                let has_re = match &setup.structure {
                    Structure::Catalogue(_) => setup.random_effects.contains(name),
                    Structure::IdentityLinear { z_powers } => {
                        (name == "theta1" && z_powers.contains(&0))
                            || (name == "theta2" && z_powers.contains(&1))
                    }
                };
                if has_re {
                    d_r += 1;
                } else {
                    d_f += 1;
                }
            }
        }
    }
    (d_r, d_f)
}

/// Modified BIC for mixed-effects models (Delattre, Lavielle & Poursat 2014):
/// `BIC_LME = OFV + d_r * ln(m) + d_f * ln(N)`.
/// Returns `None` when `ofv` is not finite, `n_subjects == 0`, or `n_obs == 0`.
pub(crate) fn bic_lme(
    ofv: f64,
    d_r: usize,
    d_f: usize,
    n_subjects: usize,
    n_obs: usize,
) -> Option<f64> {
    if !ofv.is_finite() || n_subjects == 0 || n_obs == 0 {
        return None;
    }
    let val = ofv
        + (d_r as f64) * caladrius_math::log(n_subjects as f64)
        + (d_f as f64) * caladrius_math::log(n_obs as f64);
    val.is_finite().then_some(val)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::Bounds;
    use crate::pop::{ModelOptions, PopOptions, PopRequest, Setup, SubjectInput};

    use super::{bic_lme, bic_lme_counts};

    #[test]
    fn bic_lme_formula_and_none_guards() {
        assert_eq!(bic_lme(f64::NAN, 3, 2, 10, 50), None);
        assert_eq!(bic_lme(f64::INFINITY, 3, 2, 10, 50), None);
        assert_eq!(bic_lme(f64::NEG_INFINITY, 3, 2, 10, 50), None);
        assert_eq!(bic_lme(100.0, 3, 2, 0, 50), None);
        assert_eq!(bic_lme(100.0, 3, 2, 10, 0), None);

        let ofv = -42.5;
        let got = bic_lme(ofv, 4, 3, 12, 72).unwrap();
        let want = ofv + 4.0 * caladrius_math::log(12.0) + 3.0 * caladrius_math::log(72.0);
        assert_eq!(got.to_bits(), want.to_bits());

        // Zero free parameters -> BIC_LME == OFV.
        let got_zero = bic_lme(ofv, 0, 0, 12, 72).unwrap();
        assert_eq!(got_zero.to_bits(), ofv.to_bits());
    }

    fn oral_subjects() -> Vec<SubjectInput> {
        let times = vec![0.5, 1.0, 2.0, 4.0, 8.0];
        let ys = [
            vec![Some(2.2), Some(3.8), Some(4.1), Some(2.7), Some(1.1)],
            vec![Some(1.8), Some(3.2), Some(3.6), Some(2.4), Some(0.9)],
            vec![Some(2.5), Some(4.2), Some(4.4), Some(2.9), Some(1.3)],
            vec![Some(2.0), Some(3.5), Some(3.9), Some(2.5), Some(1.0)],
        ];
        ys.into_iter()
            .enumerate()
            .map(|(i, y)| SubjectInput {
                id: format!("S{}", i + 1),
                dose: 100.0,
                time: times.clone(),
                y,
                duration: None,
            })
            .collect()
    }

    #[test]
    fn bic_lme_counts_catalogue_variants_and_all_error_models() {
        for (em, xi_init, xi_len) in [
            ("additive", vec![0.2], 1_usize),
            ("proportional", vec![0.1], 1_usize),
            ("combined", vec![0.2, 0.1], 2_usize),
            ("combined_sd", vec![0.2, 0.1], 2_usize),
        ] {
            // Diagonal Omega on (cl, v), non-IIV ka.
            let mut req = PopRequest {
                model: Some("pk1.oral_1".to_string()),
                initial: [
                    ("cl".to_string(), 1.5),
                    ("v".to_string(), 15.0),
                    ("ka".to_string(), 1.2),
                ]
                .into_iter()
                .collect(),
                random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
                omega: Some(vec![vec![0.1, 0.0], vec![0.0, 0.1]]),
                omega_shape: Some("diagonal".to_string()),
                error_model: Some(em.to_string()),
                error_init: Some(xi_init.clone()),
                options: PopOptions::default(),
                subjects: Some(oral_subjects()),
                ..PopRequest::default()
            };
            let setup = Setup::new(&req).unwrap();
            let layout = setup.layout();
            let (d_r, d_f) = bic_lme_counts(&setup, &layout);
            // d_r = 2 (cl, v) + 2 (omega diag) = 4; d_f = 1 (ka) + xi_len.
            assert_eq!((d_r, d_f), (4, 1 + xi_len), "diag {em}");
            assert_eq!(d_r + d_f, layout.len());

            // Bounds do not remove parameters from d_r / d_f.
            req.bounds.insert(
                "ka".to_string(),
                Bounds {
                    lower: Some(0.1),
                    upper: Some(5.0),
                },
            );
            req.bounds.insert(
                "cl".to_string(),
                Bounds {
                    lower: Some(0.1),
                    upper: Some(10.0),
                },
            );
            let setup_b = Setup::new(&req).unwrap();
            let layout_b = setup_b.layout();
            assert_eq!(bic_lme_counts(&setup_b, &layout_b), (4, 1 + xi_len));
            assert_eq!(d_r + d_f, layout_b.len());

            // Block Omega (q = 2 -> 3 free Omega coords).
            req.omega_shape = Some("block".to_string());
            let setup_blk = Setup::new(&req).unwrap();
            let layout_blk = setup_blk.layout();
            let (dr_blk, df_blk) = bic_lme_counts(&setup_blk, &layout_blk);
            assert_eq!((dr_blk, df_blk), (5, 1 + xi_len), "block {em}");
            assert_eq!(dr_blk + df_blk, layout_blk.len());
        }

        // Fixed ka, fixed omega.v, fixed error `a` on combined diagonal.
        let req_fixed = PopRequest {
            model: Some("pk1.oral_1".to_string()),
            initial: [("cl".to_string(), 1.5), ("v".to_string(), 15.0)]
                .into_iter()
                .collect(),
            random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
            omega: Some(vec![vec![0.1, 0.0], vec![0.0, 0.04]]),
            omega_shape: Some("diagonal".to_string()),
            error_model: Some("combined".to_string()),
            error_init: Some(vec![0.1, 0.1]),
            fixed: BTreeMap::from([
                ("ka".to_string(), 1.2),
                ("omega.v".to_string(), 0.04),
                ("a".to_string(), 0.1),
            ]),
            options: PopOptions::default(),
            subjects: Some(oral_subjects()),
            ..PopRequest::default()
        };
        let setup_f = Setup::new(&req_fixed).unwrap();
        let layout_f = setup_f.layout();
        let (dr_f, df_f) = bic_lme_counts(&setup_f, &layout_f);
        // Free: cl, v (2 RE theta), omega.cl (1), xi.b (1) => d_r = 3, d_f = 1.
        assert_eq!((dr_f, df_f), (3, 1));
        assert_eq!(dr_f + df_f, layout_f.len());
    }

    #[test]
    fn bic_lme_counts_identity_linear_z_powers() {
        let subjects: Vec<SubjectInput> = (0..6)
            .map(|i| SubjectInput {
                id: format!("L{}", i + 1),
                dose: 1.0,
                time: vec![0.0, 1.0, 2.0, 3.0],
                y: vec![Some(10.0), Some(9.2), Some(8.5), Some(7.8)],
                duration: None,
            })
            .collect();

        let make_setup = |z_powers: Vec<u32>, shape: &str, omega: Vec<Vec<f64>>| {
            let re: Vec<String> = (0..z_powers.len()).map(|k| format!("e{}", k + 1)).collect();
            let req = PopRequest {
                model: Some("identity_linear".to_string()),
                initial: [("theta1".to_string(), 10.0), ("theta2".to_string(), -0.8)]
                    .into_iter()
                    .collect(),
                random_effects: Some(re),
                omega: Some(omega),
                omega_shape: Some(shape.to_string()),
                error_model: Some("additive".to_string()),
                error_init: Some(vec![0.5]),
                model_options: ModelOptions {
                    z_powers: Some(z_powers),
                },
                options: PopOptions::default(),
                subjects: Some(subjects.clone()),
                ..PopRequest::default()
            };
            Setup::new(&req).unwrap()
        };

        // z_powers = [0]: theta1 has RE, theta2 does not, 1 omega, 1 xi -> d_r = 2, d_f = 2.
        let s0 = make_setup(vec![0], "diagonal", vec![vec![1.0]]);
        let l0 = s0.layout();
        assert_eq!(bic_lme_counts(&s0, &l0), (2, 2));
        assert_eq!(2 + 2, l0.len());

        // z_powers = [0, 1], block: theta1 & theta2 have RE, 3 block omega, 1 xi -> d_r = 5, d_f = 1.
        let s01 = make_setup(vec![0, 1], "block", vec![vec![1.0, 0.1], vec![0.1, 0.25]]);
        let l01 = s01.layout();
        assert_eq!(bic_lme_counts(&s01, &l01), (5, 1));
        assert_eq!(5 + 1, l01.len());

        // z_powers = [2], diagonal: neither theta1 nor theta2 has RE, 1 omega, 1 xi -> d_r = 1, d_f = 3.
        let s2 = make_setup(vec![2], "diagonal", vec![vec![0.5]]);
        let l2 = s2.layout();
        assert_eq!(bic_lme_counts(&s2, &l2), (1, 3));
        assert_eq!(1 + 3, l2.len());
    }
}
