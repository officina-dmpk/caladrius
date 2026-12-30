//! Whether SAEM stopped at the maximum, and which variances are at 0 (`POP-SAEM-10`).
//!
//! SAEM runs a fixed number of iterations, so reaching the last one says nothing about the
//! optimum. Louis's identity gives the marginal score `g` and Hessian `R` of the OFV at the
//! estimate ([`super::fisher`]); from them a second-order expansion predicts how much lower the
//! OFV still gets, `½·gᵀ·R⁻¹·g`. The fit converged when that is small.

use crate::linalg::{Mat, jacobi, symmetric_eigenvalues};
use crate::pop::outer::principal;
use crate::pop::phi::{Coord, Layout, at};

/// The predicted decrease of the OFV above which a fit has not converged. The OFV rises by δ² when
/// one parameter moves δ standard errors away from the optimum, so 0.25 is half a standard error.
/// Measured on the 15 public cases of the oracle whose variances are clearly positive at the
/// maximum, 4 seeds: at most 0.11 with the default options; at least 1.2, or no minimum
/// predicted, after 1 + 1 iterations.
pub(crate) const MAX_PREDICTED_DECREASE: f64 = 0.25;

/// The change of the OFV between a variance and 0 below which the data do not tell the two apart: the
/// estimate is within 0.1 of its standard errors of 0. The sign of a score this small is simulation noise,
/// so the direction in which it points cannot decide. Measured with the default options: at most 0.006 in
/// 13 of the 14 fits of `indometh_proportional` (35 seeds) whose score was too noisy to point at 0, the
/// variance being 0 at the exact maximum; at least 1.9 for the variances that are positive there.
const NO_EFFECT: f64 = 0.01;

/// A score this many of its own standard deviations below 0 says that the variance has to grow.
const GROWS: f64 = 2.0;

/// Eigenvalues of `R`, scaled to a unit diagonal, below which a direction is flat: the data do not
/// determine it, and the covariance refuses it as `singular`.
const FLAT: f64 = 1e-8;

/// What the marginal score and Hessian say about the estimate.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Assessment {
    /// The predicted decrease of the OFV; `None` when the expansion has no minimum.
    pub predicted_decrease: Option<f64>,
    /// The coordinates `ln L_kk` whose variance is 0 at the maximum.
    pub held: Vec<usize>,
    /// The error parameters whose maximum is at their bound 0, the estimate being just above it.
    pub xi_at_zero: Vec<usize>,
}

impl Assessment {
    pub fn converged(&self) -> bool {
        self.predicted_decrease
            .is_some_and(|d| d <= MAX_PREDICTED_DECREASE)
    }
}

/// Assesses an estimate from `r` (over `unbound`) and the per-subject scores (over all of φ).
pub(crate) fn assess(
    layout: &Layout,
    phi: &[f64],
    unbound: &[usize],
    r: &Mat,
    per_subject_g: &[Vec<f64>],
) -> Assessment {
    let score = |j: usize| -> f64 { per_subject_g.iter().map(|g| at(g, j)).sum() };
    let spread = |j: usize| -> f64 {
        caladrius_math::sqrt(per_subject_g.iter().map(|g| at(g, j) * at(g, j)).sum())
    };
    let mut held = Vec::new();
    let mut held_columns = Vec::new();
    let mut xi_at_zero = Vec::new();
    let mut to_zero = 0.0;
    let mut unfinished = false;
    for (a, &j) in unbound.iter().enumerate() {
        let (g, h) = (score(j), r.at(a, a));
        match layout.coords.get(j) {
            Some(Coord::OmegaLog(k)) => {
                // With u = ω², OFV'(u) = g/(2u) and OFV''(u) = (h − 2g)/(4u²), so to second order
                // OFV(0) − OFV(u) = h/8 − 3g/4. The sizes are added: two large terms that cancel
                // are a minimum between 0 and u, not a flat OFV.
                let negligible =
                    h.abs() / 8.0 + 0.75 * g.abs() < NO_EFFECT && g > -GROWS * spread(j);
                // The Newton step on the variance itself lands on 0 or below exactly when g > 0
                // and h ≤ 4g. (On ln ω the minimum is at −∞ and the step is always about −1/2.)
                let heads_to_zero = g > 0.0 && h <= 4.0 * g;
                if negligible {
                    held.push(j);
                    held_columns.push(*k);
                } else if heads_to_zero {
                    // The linear part of the OFV left between u and 0.
                    if 0.5 * g <= MAX_PREDICTED_DECREASE {
                        held.push(j);
                        held_columns.push(*k);
                        to_zero += 0.5 * g;
                    } else {
                        unfinished = true;
                    }
                }
            }
            // The Newton step crosses the bound 0: what is left is the way to the bound.
            Some(Coord::Xi(k)) if g > 0.0 && h > 0.0 && at(phi, j) <= g / h => {
                xi_at_zero.push(*k);
                to_zero += g * at(phi, j);
            }
            _ => {}
        }
    }
    // What is at 0 stays there; as in the covariance, a held variance takes the entries of L under it along.
    let keep: Vec<(usize, usize)> = unbound
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, j)| match layout.coords.get(*j) {
            Some(Coord::OmegaLog(k) | Coord::OmegaOff(_, k)) => !held_columns.contains(k),
            Some(Coord::Xi(k)) => !xi_at_zero.contains(k),
            _ => true,
        })
        .collect();
    let g: Vec<f64> = keep.iter().map(|&(_, j)| score(j)).collect();
    let predicted_decrease = if unfinished {
        None
    } else {
        newton_decrease(r, &keep, &g).map(|d| d + to_zero)
    };
    Assessment {
        predicted_decrease,
        held,
        xi_at_zero,
    }
}

/// `½·gᵀ·R⁻¹·g` over `keep` (rows of `r`), leaving out the flat directions; `None` when `R` has a
/// negative direction, a flat one with a slope, or a value that is not finite.
fn newton_decrease(r: &Mat, keep: &[(usize, usize)], g: &[f64]) -> Option<f64> {
    let n = keep.len();
    let rows: Vec<usize> = keep.iter().map(|&(a, _)| a).collect();
    let (unit, scale) = unit_diagonal(&principal(r, &rows))?;
    let (values, vectors) = jacobi(&unit);
    let mut total = 0.0;
    for k in 0..n {
        let c: f64 = (0..n)
            .map(|x| vectors.at(x, k) * at(&scale, x) * at(g, x))
            .sum();
        let value = values.at(k, k);
        if value > FLAT {
            total += 0.5 * c * c / value;
        } else if value < -FLAT || c * c > FLAT {
            return None;
        }
    }
    total.is_finite().then_some(total)
}

/// `a` symmetrised and scaled to a unit diagonal, with the scales; `None` when a diagonal entry is
/// not positive or an entry is not finite.
fn unit_diagonal(a: &Mat) -> Option<(Mat, Vec<f64>)> {
    let n = a.rows();
    let mut scale = Vec::with_capacity(n);
    for i in 0..n {
        let d = a.at(i, i);
        if !(d.is_finite() && d > 0.0) {
            return None;
        }
        scale.push(1.0 / caladrius_math::sqrt(d));
    }
    let mut unit = Mat::zeros(n, n);
    for i in 0..n {
        for j in 0..n {
            let v = 0.5 * (a.at(i, j) + a.at(j, i)) * at(&scale, i) * at(&scale, j);
            if !v.is_finite() {
                return None;
            }
            unit.set(i, j, v);
        }
    }
    Some((unit, scale))
}

/// Whether a matrix summed over draws is positive in every direction beyond rounding: Cholesky
/// alone lets a singular one through when rounding leaves its last pivot just above 0.
pub(crate) fn is_determined(a: &Mat) -> bool {
    unit_diagonal(a).is_some_and(|(unit, _)| symmetric_eigenvalues(&unit).iter().all(|x| *x > FLAT))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mat(rows: &[&[f64]]) -> Mat {
        let mut m = Mat::zeros(rows.len(), rows.len());
        for (i, row) in rows.iter().enumerate() {
            for (j, x) in row.iter().enumerate() {
                m.set(i, j, *x);
            }
        }
        m
    }

    #[test]
    fn the_predicted_decrease_is_that_of_the_quadratic() {
        // f(x) = ½·xᵀ·R·x at x = (0.3, −0.2): g = R·x and the decrease is f(x).
        let r = mat(&[&[400.0, 3.0], &[3.0, 0.5]]);
        let g = [400.0 * 0.3 - 3.0 * 0.2, 3.0 * 0.3 - 0.5 * 0.2];
        let f = 0.5 * (0.3 * g[0] - 0.2 * g[1]);
        let d = newton_decrease(&r, &[(0, 0), (1, 1)], &g).unwrap();
        assert!((d - f).abs() < 1e-10 * f, "{d} {f}");
    }

    /// The assessment of one variance (with a well-determined typical value) whose score is the sum
    /// of `per_subject` and whose curvature is `h`.
    fn one_variance(per_subject: &[f64], h: f64) -> Assessment {
        let mut l = Mat::zeros(1, 1);
        l.set(0, 0, 0.0076);
        let base = crate::pop::phi::Params {
            theta: [("cl".to_owned(), 2.0)].into_iter().collect(),
            l,
            xi: vec![0.1],
            omega_held: None,
        };
        let layout = Layout::new(
            base.clone(),
            crate::pop::ErrorModel::Additive,
            false,
            &crate::pop::phi::Holds {
                fixed_theta: &[],
                with_random_effect: &["cl".to_owned()],
                bounds: &std::collections::BTreeMap::new(),
                fixed_omega: &[false],
                fixed_xi: &[true],
            },
        );
        let j = layout
            .coords
            .iter()
            .position(|c| matches!(c, Coord::OmegaLog(_)))
            .unwrap();
        let n = layout.coords.len();
        assert_eq!(n, 2);
        let mut r = Mat::zeros(n, n);
        r.set(1 - j, 1 - j, 40.0);
        r.set(j, j, h);
        let g: Vec<Vec<f64>> = per_subject
            .iter()
            .map(|x| (0..n).map(|k| if k == j { *x } else { 0.0 }).collect())
            .collect();
        assess(&layout, &[0.7, -4.9], &[0, 1], &r, &g)
    }

    #[test]
    fn a_variance_the_data_do_not_tell_from_0_is_at_0_whatever_the_sign_of_the_noise() {
        // The scores of `indometh_proportional` with the default options and seed 123456: the exact
        // maximum has this variance at 0, and the noise turned the sign of the score.
        let noisy = [
            0.0010672, -0.0003600, 0.0059804, -0.0060554, -0.0066387, 0.0044398,
        ];
        assert_eq!(one_variance(&noisy, 9.9384e-4).held.len(), 1);
        // The same with a negative curvature (another seed).
        assert_eq!(one_variance(&noisy, -0.0034).held.len(), 1);
        // A score that asks the variance to grow beyond its noise is not at 0.
        assert!(one_variance(&[-0.001; 6], 9.9384e-4).held.is_empty());
        // An estimable variance has a curvature of the order of the number of subjects.
        assert!(one_variance(&noisy, 12.0).held.is_empty());
        // h/8 = 3g/4: 0 is no worse than the estimate, but the minimum lies between them.
        let between = one_variance(&[0.5, 0.5], 6.0);
        assert!(between.held.is_empty() && between.predicted_decrease.is_some());
    }

    #[test]
    fn a_saddle_has_no_decrease_and_a_flat_direction_is_left_out() {
        let keep = [(0, 0), (1, 1)];
        let saddle = mat(&[&[1.0, 2.0], &[2.0, 1.0]]);
        assert_eq!(newton_decrease(&saddle, &keep, &[0.0, 0.0]), None);
        let flat = mat(&[&[2.0, 2.0], &[2.0, 2.0]]);
        let d = newton_decrease(&flat, &keep, &[0.2, 0.2]).unwrap();
        assert!((d - 0.01).abs() < 1e-12, "{d}");
        assert_eq!(newton_decrease(&flat, &keep, &[0.2, -0.2]), None);
        assert!(!is_determined(&flat) && !is_determined(&saddle));
        assert!(is_determined(&mat(&[&[400.0, 3.0], &[3.0, 0.5]])));
        let bad = mat(&[&[f64::NAN, 0.0], &[0.0, 1.0]]);
        assert_eq!(newton_decrease(&bad, &keep, &[0.0, 0.0]), None);
        assert_eq!(newton_decrease(&Mat::zeros(0, 0), &[], &[]), Some(0.0));
    }
}
