//! Shared Newton-ADMM conic / non-negative solvers and linear factor caching.

use crate::input::PopNcaError;
use crate::linalg::{Mat, cholesky, cholesky_solve, invert_sym, norm2};

pub(crate) const SIGMA_ADD_NORM: f64 = 0.004;
pub(crate) const SIGMA_PROP_HIST: f64 = 0.08;
pub(crate) const LAM_FIXED: f64 = 0.003;
pub(crate) const POPNCA_N_EM: usize = 4;
pub(crate) const POPNCA_TOL: f64 = 1e-5;
pub(crate) const N_CI_DRAWS: usize = 48;
pub(crate) const ALPHA_OR: f64 = 1.6;

/// Cached factorization of symmetric positive definite `(G + rho * I)`.
pub(crate) enum SpdFactor {
    Cholesky(Mat),
    Inverse(Mat),
}

impl SpdFactor {
    pub(crate) fn factor_with_rho(g: &Mat, rho: f64, context: &str) -> Result<Self, PopNcaError> {
        let dim = g.rows();
        let mut sys = g.symmetrized();
        for i in 0..dim {
            sys.add_at(i, i, rho);
        }
        if let Some(l) = cholesky(&sys) {
            return Ok(SpdFactor::Cholesky(l));
        }
        if let Some(inv) = invert_sym(&sys) {
            return Ok(SpdFactor::Inverse(inv));
        }
        Err(PopNcaError::SingularMatrix {
            context: context.to_owned(),
            message: format!("ADMM system ({context}) is singular or non-finite"),
        })
    }

    pub(crate) fn solve(&self, rhs: &[f64], context: &str) -> Result<Vec<f64>, PopNcaError> {
        match self {
            SpdFactor::Cholesky(l) => {
                cholesky_solve(l, rhs).ok_or_else(|| PopNcaError::SingularMatrix {
                    context: context.to_owned(),
                    message: format!("Cholesky back-substitution failed in {context}"),
                })
            }
            SpdFactor::Inverse(inv) => {
                let out = inv.mul_vec(rhs);
                if out.iter().all(|v| v.is_finite()) {
                    Ok(out)
                } else {
                    Err(PopNcaError::SingularMatrix {
                        context: context.to_owned(),
                        message: format!("non-finite linear solve in {context}"),
                    })
                }
            }
        }
    }
}

/// Computes `rho` from diagonal of symmetrized Hessian `G`.
pub(crate) fn admm_rho(g: &Mat) -> f64 {
    let dim = g.rows();
    if dim == 0 {
        return 1e-3;
    }
    let mut min_d = f64::INFINITY;
    let mut sum_d = 0.0;
    for i in 0..dim {
        let d = g.get(i, i);
        if d < min_d {
            min_d = d;
        }
        sum_d += d;
    }
    (0.5 * caladrius_math::sqrt(min_d.max(1e-6) * (0.5 * sum_d).max(1.0))).max(1e-3)
}

/// Direct quadratic ADMM (`min_{z in C} 0.5 z^T G z - b^T z`) with fixed iteration budget
/// and optional early stopping at `k = 4, 8, 12, ...`.
pub(crate) fn admm_quadratic<P>(
    g: &Mat,
    b: &[f64],
    init: &[f64],
    n_iter: usize,
    early_stop: bool,
    project: P,
    context: &str,
) -> Result<Vec<f64>, PopNcaError>
where
    P: Fn(&[f64]) -> Result<Vec<f64>, PopNcaError>,
{
    let dim = b.len();
    let g_sym = g.symmetrized();
    let rho = admm_rho(&g_sym);
    let factor = SpdFactor::factor_with_rho(&g_sym, rho, context)?;
    let mut z = project(init)?;
    let mut u = vec![0.0; dim];

    for k in 0..n_iter {
        let rhs: Vec<f64> = b
            .iter()
            .zip(z.iter().zip(u.iter()))
            .map(|(&bi, (&zi, &ui))| bi + rho * (zi - ui))
            .collect();
        let v = factor.solve(&rhs, context)?;
        let vh: Vec<f64> = v
            .iter()
            .zip(z.iter())
            .map(|(&vi, &zi)| ALPHA_OR * vi + (1.0 - ALPHA_OR) * zi)
            .collect();
        let vh_plus_u: Vec<f64> = vh.iter().zip(u.iter()).map(|(&a, &b)| a + b).collect();
        let zn = project(&vh_plus_u)?;
        for (ui, (&vhi, &zni)) in u.iter_mut().zip(vh.iter().zip(zn.iter())) {
            *ui += vhi - zni;
        }
        if early_stop && k >= 4 && (k % 4 == 0) {
            let ref_n = 1.0 + norm2(&zn);
            let dz: Vec<f64> = zn.iter().zip(z.iter()).map(|(&a, &b)| a - b).collect();
            let dv: Vec<f64> = v.iter().zip(zn.iter()).map(|(&a, &b)| a - b).collect();
            if norm2(&dz) < POPNCA_TOL * ref_n && norm2(&dv) < POPNCA_TOL * ref_n {
                return Ok(zn);
            }
        }
        z = zn;
    }
    Ok(z)
}

/// Newton-ADMM solver for M3-censored quadratic subproblems (`4` outer Newton x `14` inner ADMM).
#[allow(clippy::too_many_arguments)]
pub(crate) fn newton_admm_m3<P>(
    g_base: &Mat,
    b_base: &[f64],
    x_blq: &[&[f64]],
    l_n: f64,
    inv_sb: f64,
    init: &[f64],
    n_newton: usize,
    n_inner: usize,
    early_stop_inner: bool,
    project: P,
    context: &str,
) -> Result<Vec<f64>, PopNcaError>
where
    P: Fn(&[f64]) -> Result<Vec<f64>, PopNcaError>,
{
    let dim = b_base.len();
    let mut z = project(init)?;
    let mut u = vec![0.0; dim];
    let mut prev_rho: Option<f64> = None;

    for _nt in 0..n_newton {
        let mut g_n = g_base.clone();
        let mut b_n = b_base.to_vec();
        for &xb in x_blq {
            let cb: f64 = xb.iter().zip(z.iter()).map(|(&xj, &zj)| xj * zj).sum();
            let zb = (l_n - cb) * inv_sb;
            let (_, imr, nd2) =
                crate::m3::norm_stats(zb).ok_or_else(|| PopNcaError::SingularMatrix {
                    context: context.to_owned(),
                    message: format!("non-finite M3 argument in {context}"),
                })?;
            let pb = nd2 * inv_sb * inv_sb;
            let rhs_scale = pb * cb - imr * inv_sb;
            for (r, &xr) in xb.iter().enumerate() {
                if xr == 0.0 {
                    continue;
                }
                if let Some(slot) = b_n.get_mut(r) {
                    *slot += xr * rhs_scale;
                }
                if pb != 0.0 {
                    for (c, &xc) in xb.iter().enumerate() {
                        g_n.add_at(r, c, pb * xr * xc);
                    }
                }
            }
        }
        g_n.symmetrize();
        let rho = admm_rho(&g_n);
        if let Some(pr) = prev_rho {
            let scale = pr / rho;
            for ui in &mut u {
                *ui *= scale;
            }
        }
        prev_rho = Some(rho);
        let factor = SpdFactor::factor_with_rho(&g_n, rho, context)?;

        for k in 0..n_inner {
            let rhs: Vec<f64> = b_n
                .iter()
                .zip(z.iter().zip(u.iter()))
                .map(|(&bi, (&zi, &ui))| bi + rho * (zi - ui))
                .collect();
            let v = factor.solve(&rhs, context)?;
            let vh: Vec<f64> = v
                .iter()
                .zip(z.iter())
                .map(|(&vi, &zi)| ALPHA_OR * vi + (1.0 - ALPHA_OR) * zi)
                .collect();
            let vh_plus_u: Vec<f64> = vh.iter().zip(u.iter()).map(|(&a, &b)| a + b).collect();
            let zn = project(&vh_plus_u)?;
            for (ui, (&vhi, &zni)) in u.iter_mut().zip(vh.iter().zip(zn.iter())) {
                *ui += vhi - zni;
            }
            if early_stop_inner && k >= 4 && (k % 4 == 0) {
                let ref_n = 1.0 + norm2(&zn);
                let dz: Vec<f64> = zn.iter().zip(z.iter()).map(|(&a, &b)| a - b).collect();
                let dv: Vec<f64> = v.iter().zip(zn.iter()).map(|(&a, &b)| a - b).collect();
                if norm2(&dz) < POPNCA_TOL * ref_n && norm2(&dv) < POPNCA_TOL * ref_n {
                    z = zn;
                    break;
                }
            }
            z = zn;
        }
    }
    Ok(z)
}
