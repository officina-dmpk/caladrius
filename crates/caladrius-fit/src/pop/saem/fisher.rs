//! Stochastic Louis Fisher Information Matrix (Louis 1982) and covariance assembly for SAEM.
//!
//! Computes exact complete-data first and second derivatives on self-normalized Importance Sampling
//! draws from [`super::importance::IsOutput`]:
//! - Marginal subject scores `s_i = E_w[grad ell_i^c]` and `g_i = -2 * s_i` (OFV scale).
//! - Observed Louis information `I_i^Louis = E_w[-grad^2 ell_i^c] - Cov_w(grad ell_i^c)` via an
//!   overflow-safe two-pass centered accumulation (`v = sqrt(w) * (d - s_i)`), mapped to OFV
//!   Hessian scale `R = 2 * sum_i I_i^Louis`.
//! - Exact adaptive partial whitening (`C = {k : rho_k^post > 0.5}`, `K = {0..q} \ C`): keeps
//!   well-identified random effects centered (`C = empty` fast path with zero extra PK evaluations
//!   on interior fits) and whitens collapsed / high-shrinkage random effects (`z_k = (L^-1 eta)_k`
//!   held fixed) via an exact lower-triangular forward pass, eliminating `1 / L_kk^2` poles at
//!   boundary and rank-deficient `Omega` optima with zero approximation.
//! - Reuses [`crate::pop::covariance::assemble_covariance`] (`#34`–`#37` collapse conditioning,
//!   delta-method SE/RSE, near-boundary correlation SE suppression, strict `dense::cholesky`
//!   singularity refusal with zero hidden ridge, and `slow_convergence = false`).

use std::collections::BTreeMap;

use caladrius_models::ModelId;

use crate::ErrorModel;
use crate::arith::powi;
use crate::linalg::Mat;
use crate::model::FitModel;
use crate::pop::covariance::{self, Counts, Errors, MatrixCovarianceInput};
use crate::pop::dense;
use crate::pop::outer::Status;
use crate::pop::phi::{Coord, Layout, Params, at, put};
use crate::pop::saem::importance::IsOutput;
use crate::pop::saem::mcmc::{CenteredSlot, centered_slots};
use crate::pop::structure::{Structure, SubjectModel};
use crate::pop::{Setup, subject_theta};

/// Posterior variance ratio threshold above which a random effect is whitened (`k in C`).
/// In 1D Gaussian models, `Var(z | y) = 1 / (1 + gamma) > 0.5` iff `gamma = L_kk^2 * d < 1`.
const WHITEN_POSTERIOR_RATIO: f64 = 0.5;

/// Relative finite-difference step on analytic `ModelId::analytic_derivatives` for second
/// derivatives `d^2 f / (dv_a dv_b)` of `Structure::Catalogue` models.
const CAT_JAC_FD_STEP: f64 = 1e-5;

/// Classification of one unbound `Layout` coordinate (`!layout.on_bound(&phi, j)`).
#[derive(Debug, Clone, Copy)]
enum UnboundCoord {
    /// Centered typical value carrying random effect `re_idx`: log-scale typical value in
    /// `Catalogue`, or centered `theta1`/`theta2` (`CenteredSlot::LinearTheta`) in
    /// `IdentityLinear`.
    Mu(usize),
    /// Uncentered natural-scale structural parameter (non-IIV in `Catalogue`, or uncentered
    /// `theta1`/`theta2` in `IdentityLinear`), mapped to direct observation variable `var_idx`.
    NoIiv { var_idx: usize },
    /// `lambda_k = ln(L_kk)`.
    OmegaLog(usize),
    /// Raw `L_{row, col}` (`row > col`, block `Omega` only).
    OmegaOff(usize, usize),
    /// Raw moved error variable `xi_k`.
    Xi,
}

/// Direct observation variable differentiated in `f(v)` (`v = [no-IIV params, whitened REs]`).
#[derive(Debug, Clone)]
struct ObsVar {
    name: String,
    is_log: bool,
    lower: f64,
    upper: f64,
    /// For `IdentityLinear` whitened REs: time power `z_r`; `None` for `theta1`/`theta2`/`Catalogue`.
    z_power: Option<i32>,
}

/// Inputs for [`louis_covariance`].
pub(crate) struct LouisCovarianceInput<'a> {
    pub setup: &'a Setup,
    pub layout: &'a Layout,
    pub params: &'a Params,
    pub phi_hat: &'a [f64],
    pub is_out: &'a IsOutput,
    pub counts: &'a Counts,
    pub printed: &'a str,
    pub status: Status,
}

/// Computes SAEM covariance (`sandwich`, `r`, `s`), standard errors, RSE, correlation, eigenvalues,
/// condition number, and `#34`–`#37` flags from Importance Sampling draws using Louis's identity.
pub(crate) fn louis_covariance(input: LouisCovarianceInput<'_>) -> Errors {
    let p_all = input.layout.len();
    let unbound: Vec<usize> = (0..p_all)
        .filter(|&j| !input.layout.on_bound(input.phi_hat, j))
        .collect();
    let computed = if matches!(input.status, Status::Converged | Status::AtBound) {
        compute_louis_r_and_g(
            input.setup,
            input.layout,
            input.params,
            &unbound,
            input.is_out,
        )
    } else {
        None
    };
    let (r_unbound, per_subject_g) = match computed {
        Some((r, g)) => (Some(r), Some(g)),
        None => (None, None),
    };
    covariance::assemble_covariance(MatrixCovarianceInput {
        setup: input.setup,
        layout: input.layout,
        phi: input.phi_hat,
        status: input.status,
        slow_convergence: false,
        printed: input.printed,
        counts: input.counts,
        r_unbound,
        per_subject_g: per_subject_g.as_deref(),
        refine_r: None,
    })
}

/// Computes `(R_unbound, per_subject_g)` on OFV scale (`R = 2 * I_louis`, `g_i = -2 * s_i`)
/// using automatic adaptive partial whitening.
pub(crate) fn compute_louis_r_and_g(
    setup: &Setup,
    layout: &Layout,
    params: &Params,
    unbound: &[usize],
    is_out: &IsOutput,
) -> Option<(Mat, Vec<Vec<f64>>)> {
    let q = setup.random_effects.len();
    if is_out.subjects.len() != setup.subjects.len() {
        return None;
    }
    if unbound.is_empty() {
        return Some((
            Mat::zeros(0, 0),
            vec![vec![0.0; layout.len()]; setup.subjects.len()],
        ));
    }
    let l = &params.l;
    if !valid_lower_chol(l, q) {
        return None;
    }
    let whitened = choose_whitened(l, is_out, q)?;
    compute_louis_r_and_g_with_partition(setup, layout, params, unbound, is_out, &whitened)
}

/// Checks `l` is `q × q`, lower-triangular finite, with strictly positive finite diagonal.
fn valid_lower_chol(l: &Mat, q: usize) -> bool {
    if l.rows() != q || l.cols() != q {
        return false;
    }
    for r in 0..q {
        let d = l.at(r, r);
        if !(d.is_finite() && d > 0.0) {
            return false;
        }
        for c in 0..r {
            if !l.at(r, c).is_finite() {
                return false;
            }
        }
    }
    true
}

/// Computes `rho_k^post = (1 / m_active) * sum_i Var_w(z_{i,k})` and returns `rho_k^post > 0.5`.
fn choose_whitened(l: &Mat, is_out: &IsOutput, q: usize) -> Option<Vec<bool>> {
    let mut sum_var = vec![0.0; q];
    let mut n_active: usize = 0;

    for subj in &is_out.subjects {
        if !subj.active {
            continue;
        }
        let n_p = subj.n_particles();
        if n_p == 0 || subj.eta_flat.len() != n_p.checked_mul(q)? {
            return None;
        }
        let w_sum: f64 = subj.weights.iter().copied().sum();
        if !(w_sum.is_finite() && w_sum > 0.0) {
            return None;
        }
        let mut z_flat = Vec::with_capacity(n_p.checked_mul(q)?);
        let mut mean_z = vec![0.0; q];
        for (r, &w_raw) in subj.weights.iter().enumerate() {
            if !(w_raw.is_finite() && w_raw >= 0.0) {
                return None;
            }
            let w = w_raw / w_sum;
            let eta = subj.eta_particle(r)?;
            let z = dense::forward(l, eta);
            if !z.iter().all(|x| x.is_finite()) {
                return None;
            }
            for (m, &zk) in mean_z.iter_mut().zip(&z) {
                *m += w * zk;
            }
            z_flat.extend_from_slice(&z);
        }
        let mut var_z = vec![0.0; q];
        for (r, &w_raw) in subj.weights.iter().enumerate() {
            let w = w_raw / w_sum;
            let start = r.checked_mul(q)?;
            let end = start.checked_add(q)?;
            let z = z_flat.get(start..end)?;
            for ((v, &zk), &mk) in var_z.iter_mut().zip(z).zip(&mean_z) {
                let d = zk - mk;
                *v += w * d * d;
            }
        }
        for (sv, &vz) in sum_var.iter_mut().zip(&var_z) {
            if !vz.is_finite() {
                return None;
            }
            *sv += vz;
        }
        n_active += 1;
    }

    if n_active == 0 {
        return None;
    }
    let inv_m = 1.0 / (n_active as f64);
    Some(
        sum_var
            .into_iter()
            .map(|sv| sv * inv_m > WHITEN_POSTERIOR_RATIO)
            .collect(),
    )
}

/// Core Louis FIM evaluation for an explicit partial-whitening partition `whitened` (`len == q`).
fn compute_louis_r_and_g_with_partition(
    setup: &Setup,
    layout: &Layout,
    params: &Params,
    unbound: &[usize],
    is_out: &IsOutput,
    whitened: &[bool],
) -> Option<(Mat, Vec<Vec<f64>>)> {
    let q = setup.random_effects.len();
    let p_all = layout.len();
    let p_u = unbound.len();
    if whitened.len() != q || is_out.subjects.len() != setup.subjects.len() {
        return None;
    }
    if p_u == 0 {
        return Some((
            Mat::zeros(0, 0),
            vec![vec![0.0; p_all]; setup.subjects.len()],
        ));
    }
    let l = &params.l;
    if !valid_lower_chol(l, q) {
        return None;
    }

    // Build coordinate map and direct observation variable list.
    // Both `Catalogue` RE typical values (`log: true`) and `IdentityLinear` `theta1`/`theta2`
    // carrying a random effect (`CenteredSlot::LinearTheta`) are mapped to `UnboundCoord::Mu(re)`:
    // centered in `psi_r = mu_r + eta_r` when `r in K` (zero Louis cancellation on large Omega!),
    // and automatically whitened into `ell^obs` via `dpsi_r = 1` when `r in C` (zero `1/L_rr^2` pole!).
    let slots = centered_slots(setup);
    let mut coords = Vec::with_capacity(p_u);
    let mut obs_vars: Vec<ObsVar> = Vec::new();
    let mut xi_coords: Vec<(usize, usize)> = Vec::new(); // (unbound_idx, xi_idx)
    let mut prior_unbound: Vec<usize> = Vec::new();

    for (u_idx, &j) in unbound.iter().enumerate() {
        let coord = layout.coords.get(j)?;
        match coord {
            Coord::Theta { name, log: true } => {
                let re_idx = setup.random_effects.iter().position(|re| re == name)?;
                coords.push(UnboundCoord::Mu(re_idx));
                prior_unbound.push(u_idx);
            }
            Coord::Theta { name, log: false } => {
                let linear_re = slots.iter().position(
                    |slot| matches!(slot, CenteredSlot::LinearTheta(sn) if *sn == name.as_str()),
                );
                if let Some(re_idx) = linear_re {
                    coords.push(UnboundCoord::Mu(re_idx));
                    prior_unbound.push(u_idx);
                } else {
                    let var_idx = obs_vars.len();
                    obs_vars.push(ObsVar {
                        name: name.clone(),
                        is_log: false,
                        lower: at(&layout.lower, j),
                        upper: at(&layout.upper, j),
                        z_power: None,
                    });
                    coords.push(UnboundCoord::NoIiv { var_idx });
                }
            }
            Coord::OmegaLog(k) => {
                coords.push(UnboundCoord::OmegaLog(*k));
                prior_unbound.push(u_idx);
            }
            Coord::OmegaOff(r, c) => {
                coords.push(UnboundCoord::OmegaOff(*r, *c));
                prior_unbound.push(u_idx);
            }
            Coord::Xi(k) => {
                xi_coords.push((u_idx, *k));
                coords.push(UnboundCoord::Xi);
            }
        }
    }

    let n_no_iiv = obs_vars.len();
    let mut whitened_res: Vec<usize> = Vec::new();
    if !prior_unbound.is_empty() {
        for (k, &is_w) in whitened.iter().enumerate() {
            if is_w {
                let re_name = setup.random_effects.get(k)?.clone();
                let z_power = match &setup.structure {
                    Structure::Catalogue(_) => None,
                    Structure::IdentityLinear { z_powers } => Some(*z_powers.get(k)?),
                };
                obs_vars.push(ObsVar {
                    name: re_name,
                    is_log: matches!(setup.structure, Structure::Catalogue(_)),
                    lower: f64::NEG_INFINITY,
                    upper: f64::INFINITY,
                    z_power,
                });
                whitened_res.push(k);
            }
        }
    }
    let any_whitened = !whitened_res.is_empty();

    // Precompute K = L^-1 and P = K^T K for the fast centered path (C = empty).
    let fast_kp = if !any_whitened && !prior_unbound.is_empty() {
        let k_inv = dense::lower_inverse(l);
        if !mat_all_finite(&k_inv) {
            return None;
        }
        let mut p_mat = Mat::zeros(q, q);
        for r in 0..q {
            for c in 0..=r {
                let mut s = 0.0;
                for m in r..q {
                    s += k_inv.at(m, r) * k_inv.at(m, c);
                }
                if !s.is_finite() {
                    return None;
                }
                p_mat.set(r, c, s);
                if c != r {
                    p_mat.set(c, r, s);
                }
            }
        }
        Some((k_inv, p_mat))
    } else {
        None
    };

    let mut r_total = Mat::zeros(p_u, p_u);
    let mut per_subject_g: Vec<Vec<f64>> = Vec::with_capacity(setup.subjects.len());

    // Reusable per-subject score buffer (flat `n_kept * p_u`).
    let mut d_buf: Vec<f64> = Vec::new();
    let mut w_buf: Vec<f64> = Vec::new();

    let plan = DerivPlan {
        setup,
        params,
        l,
        coords: &coords,
        prior_unbound: &prior_unbound,
        xi_coords: &xi_coords,
        obs_vars: &obs_vars,
        n_no_iiv,
        whitened,
        whitened_res: &whitened_res,
        fast_kp: fast_kp.as_ref(),
    };

    for (s, subj_is) in setup.subjects.iter().zip(&is_out.subjects) {
        if !subj_is.active || s.y.is_empty() {
            per_subject_g.push(vec![0.0; p_all]);
            continue;
        }
        let n_p = subj_is.n_particles();
        if n_p == 0 || subj_is.eta_flat.len() != n_p.checked_mul(q)? {
            return None;
        }
        let w_sum: f64 = subj_is.weights.iter().copied().sum();
        if !(w_sum.is_finite() && w_sum > 0.0) {
            return None;
        }

        let theta_i = subject_theta(&params.theta, s).ok()?;
        let model = SubjectModel {
            structure: &setup.structure,
            theta: &theta_i,
            random_effects: &setup.random_effects,
            dose: s.dose,
            times: &s.times,
        };
        let subj_ctx = SubjectEvalCtx {
            model: &model,
            theta_i: &theta_i,
            y: &s.y,
            dose: s.dose,
            times: &s.times,
        };

        d_buf.clear();
        w_buf.clear();
        let mut s_i = vec![0.0; p_u];
        let mut b_i = Mat::zeros(p_u, p_u);

        // Pass 1: accumulate E_w[d_{i,r}] and E_w[H_{i,r}] while storing (w, d_{i,r}).
        for (r, &w_raw) in subj_is.weights.iter().enumerate() {
            if w_raw == 0.0 {
                continue;
            }
            if !(w_raw.is_finite() && w_raw > 0.0) {
                return None;
            }
            let w = w_raw / w_sum;
            let eta = subj_is.eta_particle(r)?;
            let (d_r, h_r) = complete_data_derivatives(&plan, &subj_ctx, eta)?;
            for (sa, &da) in s_i.iter_mut().zip(&d_r) {
                *sa += w * da;
            }
            for a in 0..p_u {
                for b in 0..=a {
                    b_i.set(a, b, b_i.at(a, b) + w * h_r.at(a, b));
                }
            }
            w_buf.push(w);
            d_buf.extend_from_slice(&d_r);
        }

        if w_buf.is_empty() || !s_i.iter().all(|x| x.is_finite()) {
            return None;
        }

        // Pass 2: overflow-safe centered score covariance M_i = sum_r v_r v_r^T, v_r = sqrt(w_r) * (d_r - s_i).
        let mut m_i = Mat::zeros(p_u, p_u);
        let mut v_r = vec![0.0; p_u];
        for (idx, &w) in w_buf.iter().enumerate() {
            let sw = caladrius_math::sqrt(w);
            let start = idx.checked_mul(p_u)?;
            let end = start.checked_add(p_u)?;
            let d_r = d_buf.get(start..end)?;
            for ((vj, &dj), &sj) in v_r.iter_mut().zip(d_r).zip(&s_i) {
                let val = sw * (dj - sj);
                if !val.is_finite() {
                    return None;
                }
                *vj = val;
            }
            for a in 0..p_u {
                let va = at(&v_r, a);
                for b in 0..=a {
                    m_i.set(a, b, m_i.at(a, b) + va * at(&v_r, b));
                }
            }
        }

        // Symmetrize I_i^Louis = B_i - M_i and accumulate R = 2 * sum_i I_i^Louis.
        for a in 0..p_u {
            for b in 0..=a {
                let val = b_i.at(a, b) - m_i.at(a, b);
                if !val.is_finite() {
                    return None;
                }
                let next = r_total.at(a, b) + 2.0 * val;
                if !next.is_finite() {
                    return None;
                }
                r_total.set(a, b, next);
                if b != a {
                    r_total.set(b, a, next);
                }
            }
        }

        let mut g_i = vec![0.0; p_all];
        for (&j, &sa) in unbound.iter().zip(&s_i) {
            let g_val = -2.0 * sa;
            if !g_val.is_finite() {
                return None;
            }
            put(&mut g_i, j, g_val);
        }
        per_subject_g.push(g_i);
    }

    if !mat_all_finite(&r_total) {
        return None;
    }
    Some((r_total, per_subject_g))
}

fn mat_all_finite(m: &Mat) -> bool {
    for r in 0..m.rows() {
        for c in 0..m.cols() {
            if !m.at(r, c).is_finite() {
                return false;
            }
        }
    }
    true
}

fn add_at(v: &mut [f64], i: usize, delta: f64) {
    if let Some(slot) = v.get_mut(i) {
        *slot += delta;
    }
}

/// Shared derivative evaluation plan across all subjects and particles.
struct DerivPlan<'a> {
    setup: &'a Setup,
    params: &'a Params,
    l: &'a Mat,
    coords: &'a [UnboundCoord],
    prior_unbound: &'a [usize],
    xi_coords: &'a [(usize, usize)],
    obs_vars: &'a [ObsVar],
    n_no_iiv: usize,
    whitened: &'a [bool],
    whitened_res: &'a [usize],
    fast_kp: Option<&'a (Mat, Mat)>,
}

/// Per-subject data borrowed during particle derivative evaluation.
struct SubjectEvalCtx<'a> {
    model: &'a SubjectModel<'a>,
    theta_i: &'a BTreeMap<String, f64>,
    y: &'a [f64],
    dose: f64,
    times: &'a [f64],
}

/// Evaluates `(grad ell_i^c, -grad^2 ell_i^c)` at one particle `eta` on the unbound coordinates.
fn complete_data_derivatives(
    plan: &DerivPlan<'_>,
    subj: &SubjectEvalCtx<'_>,
    eta: &[f64],
) -> Option<(Vec<f64>, Mat)> {
    let setup = plan.setup;
    let params = plan.params;
    let l = plan.l;
    let coords = plan.coords;
    let prior_unbound = plan.prior_unbound;
    let xi_coords = plan.xi_coords;
    let obs_vars = plan.obs_vars;
    let n_no_iiv = plan.n_no_iiv;
    let whitened = plan.whitened;
    let whitened_res = plan.whitened_res;
    let fast_kp = plan.fast_kp;
    let y = subj.y;
    let q = setup.random_effects.len();
    let p_u = coords.len();
    let d_obs = obs_vars.len();
    let any_whitened = !whitened_res.is_empty();

    let mut d = vec![0.0; p_u];
    let mut h = Mat::zeros(p_u, p_u);

    // ---------------------------------------------------------------- 1. Prior derivatives
    // Also computes `dpsi` (n_pr x q) and `d2psi` (lower triangle over n_pr, each length q)
    // when `any_whitened` is true.
    let n_pr = prior_unbound.len();
    let mut dpsi: Vec<Vec<f64>> = Vec::new();
    let mut dz: Vec<Vec<f64>> = Vec::new();
    let mut z_vec: Vec<f64> = Vec::new();

    if n_pr > 0 {
        z_vec = dense::forward(l, eta);
        if !z_vec.iter().all(|x| x.is_finite()) {
            return None;
        }
        if !any_whitened {
            let (k_inv, p_mat) = fast_kp?;
            let w_vec = dense::backward_transposed(l, &z_vec);
            if !w_vec.iter().all(|x| x.is_finite()) {
                return None;
            }
            for &a in prior_unbound {
                let ca = coords.get(a)?;
                let grad_a = match *ca {
                    UnboundCoord::Mu(r) => at(&w_vec, r),
                    UnboundCoord::OmegaLog(k) => -1.0 + l.at(k, k) * at(&z_vec, k) * at(&w_vec, k),
                    UnboundCoord::OmegaOff(r, c) => at(&z_vec, c) * at(&w_vec, r),
                    UnboundCoord::NoIiv { .. } | UnboundCoord::Xi => 0.0,
                };
                add_at(&mut d, a, grad_a);
            }
            for (pa, &a) in prior_unbound.iter().enumerate() {
                let ca = coords.get(a)?;
                for &b in prior_unbound.iter().take(pa + 1) {
                    let cb = coords.get(b)?;
                    let hab = prior_hess_fast(ca, cb, l, k_inv, p_mat, &z_vec, &w_vec);
                    h.set(a, b, h.at(a, b) + hab);
                    if a != b {
                        h.set(b, a, h.at(b, a) + hab);
                    }
                }
            }
        } else {
            // General exact lower-triangular forward pass (no division by any collapsed L_kk).
            dpsi = vec![vec![0.0; q]; n_pr];
            dz = vec![vec![0.0; q]; n_pr];
            for (pa, &a) in prior_unbound.iter().enumerate() {
                let ca = coords.get(a)?;
                let dz_a = dz.get_mut(pa)?;
                let dpsi_a = dpsi.get_mut(pa)?;
                for r in 0..q {
                    let mut sum_k = 0.0;
                    for c in 0..r {
                        if !whitened.get(c).copied().unwrap_or(false) {
                            sum_k += l.at(r, c) * at(dz_a, c);
                        }
                    }
                    let rhs = d_mu_entry(ca, r) + dl_mul_entry(ca, l, &z_vec, r) + sum_k;
                    if !whitened.get(r).copied().unwrap_or(false) {
                        put(dz_a, r, -rhs / l.at(r, r));
                    } else {
                        put(dpsi_a, r, rhs);
                    }
                }
                let mut dp = 0.0;
                if let UnboundCoord::OmegaLog(k) = *ca
                    && !whitened.get(k).copied().unwrap_or(false)
                {
                    dp -= 1.0;
                }
                for r in 0..q {
                    if !whitened.get(r).copied().unwrap_or(false) {
                        dp -= at(&z_vec, r) * at(dz_a, r);
                    }
                }
                add_at(&mut d, a, dp);
            }
        }
    }

    // ---------------------------------------------------------------- 2. Observation derivatives
    let needs_obs = !xi_coords.is_empty() || d_obs > 0;
    let mut obs_g = vec![0.0; d_obs];
    let mut obs_h = Mat::zeros(d_obs, d_obs);
    let mut obs_h_xi = Mat::zeros(d_obs, xi_coords.len());

    if needs_obs {
        let (f_vec, jac, hess_f) = eval_obs_derivatives(plan, subj, eta)?;
        if f_vec.len() != y.len() {
            return None;
        }
        let em = setup.error_model;
        let xi_factor_scale = em.is_variance_scale();

        for (j, (&yj, &fj)) in y.iter().zip(&f_vec).enumerate() {
            let sigma = em.sigma(&params.xi, fj);
            if !(sigma.is_finite() && sigma > 0.0) {
                return None;
            }
            let v = sigma * sigma;
            if !(v.is_finite() && v > 0.0) {
                return None;
            }
            let resid = yj - fj;
            let z_obs = resid / sigma;
            let z2 = z_obs * z_obs;
            if !z2.is_finite() {
                return None;
            }

            // Derivatives w.r.t. unbound xi coordinates.
            let mut psi_xi_vals = Vec::with_capacity(xi_coords.len());
            for &(u_idx, xi_k) in xi_coords {
                let px = em.dln_sigma_dxi(&params.xi, fj, sigma, xi_k);
                if !px.is_finite() {
                    return None;
                }
                psi_xi_vals.push((u_idx, xi_k, px));
                add_at(&mut d, u_idx, (z2 - 1.0) * px);
            }
            let xi_mult = if xi_factor_scale {
                4.0 * z2 - 2.0
            } else {
                3.0 * z2 - 1.0
            };
            for (s1, &(u1, _, px1)) in psi_xi_vals.iter().enumerate() {
                for &(u2, _, px2) in psi_xi_vals.iter().take(s1 + 1) {
                    let hv = xi_mult * px1 * px2;
                    h.set(u1, u2, h.at(u1, u2) + hv);
                    if u1 != u2 {
                        h.set(u2, u1, h.at(u2, u1) + hv);
                    }
                }
            }

            if d_obs > 0 {
                let psi_f = em.dln_sigma_dyhat(&params.xi, fj, sigma);
                let (psi_ff, psi_f_xi0, psi_f_xi1) =
                    d2ln_sigma(em, &params.xi, fj, sigma, v, psi_f);
                let g_f = resid / v + (z2 - 1.0) * psi_f;
                let h_ff = 1.0 / v + (4.0 * resid / v) * psi_f + 2.0 * z2 * psi_f * psi_f
                    - (z2 - 1.0) * psi_ff;
                if !(g_f.is_finite() && h_ff.is_finite()) {
                    return None;
                }

                for a in 0..d_obs {
                    let ja = jac.get(a).and_then(|col| col.get(j)).copied()?;
                    add_at(&mut obs_g, a, g_f * ja);
                    for b in 0..=a {
                        let jb = jac.get(b).and_then(|col| col.get(j)).copied()?;
                        let hfab = hess_f
                            .as_ref()
                            .and_then(|hf| hf.get(a))
                            .and_then(|row| row.get(b))
                            .and_then(|col| col.get(j))
                            .copied()
                            .unwrap_or(0.0);
                        let delta_h = h_ff * ja * jb - g_f * hfab;
                        let next = obs_h.at(a, b) + delta_h;
                        obs_h.set(a, b, next);
                        if a != b {
                            obs_h.set(b, a, next);
                        }
                    }
                    for (slot, &(_, xi_k, px)) in psi_xi_vals.iter().enumerate() {
                        let psi_fk = if xi_k == 0 { psi_f_xi0 } else { psi_f_xi1 };
                        let h_f_xi =
                            (2.0 * resid / v) * px + 2.0 * z2 * psi_f * px - (z2 - 1.0) * psi_fk;
                        if !h_f_xi.is_finite() {
                            return None;
                        }
                        obs_h_xi.set(a, slot, obs_h_xi.at(a, slot) + h_f_xi * ja);
                    }
                }
            }
        }
    }

    // ---------------------------------------------------------------- 3. Chain-rule projection
    if d_obs > 0 {
        // Build `c_mat` (`p_u × d_obs`) mapping unbound coords to direct observation variables.
        let mut c_mat = Mat::zeros(p_u, d_obs);
        let mut has_obs_dep = vec![false; p_u];

        for (u_idx, coord) in coords.iter().enumerate() {
            if let UnboundCoord::NoIiv { var_idx } = *coord {
                c_mat.set(u_idx, var_idx, 1.0);
                if let Some(flag) = has_obs_dep.get_mut(u_idx) {
                    *flag = true;
                }
            }
        }
        if any_whitened {
            for (pa, &u_idx) in prior_unbound.iter().enumerate() {
                let dpsi_a = dpsi.get(pa)?;
                let mut nz = false;
                for (w_pos, &re_k) in whitened_res.iter().enumerate() {
                    let v = at(dpsi_a, re_k);
                    if v != 0.0 {
                        c_mat.set(u_idx, n_no_iiv + w_pos, v);
                        nz = true;
                    }
                }
                if nz && let Some(flag) = has_obs_dep.get_mut(u_idx) {
                    *flag = true;
                }
            }
        }

        // First-order & cross-xi & first-order Gauss-Newton/Hessian projection.
        for a in 0..p_u {
            if !has_obs_dep.get(a).copied().unwrap_or(false) {
                continue;
            }
            let mut ga = 0.0;
            for v in 0..d_obs {
                ga += at(&obs_g, v) * c_mat.at(a, v);
            }
            add_at(&mut d, a, ga);

            for (slot, &(xi_u, _)) in xi_coords.iter().enumerate() {
                let mut hx = 0.0;
                for v in 0..d_obs {
                    hx += obs_h_xi.at(v, slot) * c_mat.at(a, v);
                }
                h.set(a, xi_u, h.at(a, xi_u) + hx);
                h.set(xi_u, a, h.at(xi_u, a) + hx);
            }

            for b in 0..=a {
                if !has_obs_dep.get(b).copied().unwrap_or(false) {
                    continue;
                }
                let mut hab = 0.0;
                for v1 in 0..d_obs {
                    let ca = c_mat.at(a, v1);
                    if ca == 0.0 {
                        continue;
                    }
                    for v2 in 0..d_obs {
                        let cb = c_mat.at(b, v2);
                        if cb != 0.0 {
                            hab += ca * obs_h.at(v1, v2) * cb;
                        }
                    }
                }
                h.set(a, b, h.at(a, b) + hab);
                if a != b {
                    h.set(b, a, h.at(b, a) + hab);
                }
            }
        }
    }

    // Second-order forward pass for general partial whitening (`C != empty`):
    // adds both prior `H_prior` and observation `-sum_{r in C} obs_g_r * d^2_{ab} psi_r`.
    if any_whitened && n_pr > 0 {
        let mut d2z = vec![0.0; q];
        let mut d2psi = vec![0.0; q];
        for (pa, &a) in prior_unbound.iter().enumerate() {
            let ca = coords.get(a)?;
            let dz_a = dz.get(pa)?;
            for (pb, &b) in prior_unbound.iter().enumerate().take(pa + 1) {
                let cb = coords.get(b)?;
                let dz_b = dz.get(pb)?;
                d2z.fill(0.0);
                d2psi.fill(0.0);
                for r in 0..q {
                    let r_ab = dl_mul_entry(cb, l, dz_a, r)
                        + dl_mul_entry(ca, l, dz_b, r)
                        + d2l_mul_z_entry(ca, cb, l, &z_vec, r);
                    let mut sum_k = 0.0;
                    for c in 0..r {
                        if !whitened.get(c).copied().unwrap_or(false) {
                            sum_k += l.at(r, c) * at(&d2z, c);
                        }
                    }
                    let rhs2 = r_ab + sum_k;
                    if !whitened.get(r).copied().unwrap_or(false) {
                        put(&mut d2z, r, -rhs2 / l.at(r, r));
                    } else {
                        put(&mut d2psi, r, rhs2);
                    }
                }
                let mut h_add = 0.0;
                for r in 0..q {
                    if !whitened.get(r).copied().unwrap_or(false) {
                        h_add += at(dz_a, r) * at(dz_b, r) + at(&z_vec, r) * at(&d2z, r);
                    }
                }
                for (w_pos, &re_k) in whitened_res.iter().enumerate() {
                    h_add -= at(&obs_g, n_no_iiv + w_pos) * at(&d2psi, re_k);
                }
                h.set(a, b, h.at(a, b) + h_add);
                if a != b {
                    h.set(b, a, h.at(b, a) + h_add);
                }
            }
        }
    }

    if !d.iter().all(|x| x.is_finite()) || !mat_all_finite(&h) {
        return None;
    }
    Some((d, h))
}

fn d_mu_entry(coord: &UnboundCoord, r: usize) -> f64 {
    match *coord {
        UnboundCoord::Mu(k) if k == r => 1.0,
        _ => 0.0,
    }
}

fn dl_mul_entry(coord: &UnboundCoord, l: &Mat, v: &[f64], r: usize) -> f64 {
    match *coord {
        UnboundCoord::OmegaLog(k) if k == r => l.at(k, k) * at(v, k),
        UnboundCoord::OmegaOff(row, col) if row == r => at(v, col),
        _ => 0.0,
    }
}

fn d2l_mul_z_entry(ca: &UnboundCoord, cb: &UnboundCoord, l: &Mat, z: &[f64], r: usize) -> f64 {
    match (*ca, *cb) {
        (UnboundCoord::OmegaLog(k1), UnboundCoord::OmegaLog(k2)) if k1 == k2 && k1 == r => {
            l.at(k1, k1) * at(z, k1)
        }
        _ => 0.0,
    }
}

/// Exact closed-form negative second derivative `-d^2 ell^prior / (d alpha d beta)` when `C = empty`.
fn prior_hess_fast(
    ca: &UnboundCoord,
    cb: &UnboundCoord,
    l: &Mat,
    k_inv: &Mat,
    p_mat: &Mat,
    z: &[f64],
    w: &[f64],
) -> f64 {
    match (*ca, *cb) {
        (UnboundCoord::Mu(r), UnboundCoord::Mu(s)) => p_mat.at(r, s),
        (UnboundCoord::Mu(r), UnboundCoord::OmegaLog(a))
        | (UnboundCoord::OmegaLog(a), UnboundCoord::Mu(r)) => {
            l.at(a, a) * (at(z, a) * p_mat.at(r, a) + at(w, a) * k_inv.at(a, r))
        }
        (UnboundCoord::Mu(r), UnboundCoord::OmegaOff(a, b))
        | (UnboundCoord::OmegaOff(a, b), UnboundCoord::Mu(r)) => {
            at(z, b) * p_mat.at(r, a) + at(w, a) * k_inv.at(b, r)
        }
        (UnboundCoord::OmegaLog(a), UnboundCoord::OmegaLog(b)) => {
            if a == b {
                let laa = l.at(a, a);
                let za = at(z, a);
                laa * laa * za * za * p_mat.at(a, a) + laa * at(w, a) * za
            } else {
                l.at(a, a)
                    * l.at(b, b)
                    * (at(z, a) * at(z, b) * p_mat.at(a, b)
                        + at(w, a) * at(z, b) * k_inv.at(a, b)
                        + at(w, b) * at(z, a) * k_inv.at(b, a))
            }
        }
        (UnboundCoord::OmegaLog(c), UnboundCoord::OmegaOff(a, b))
        | (UnboundCoord::OmegaOff(a, b), UnboundCoord::OmegaLog(c)) => {
            l.at(c, c)
                * (at(z, c) * at(z, b) * p_mat.at(c, a)
                    + at(w, a) * at(z, c) * k_inv.at(b, c)
                    + at(w, c) * at(z, b) * k_inv.at(c, a))
        }
        (UnboundCoord::OmegaOff(a, b), UnboundCoord::OmegaOff(c, d)) => {
            at(z, b) * at(z, d) * p_mat.at(a, c)
                + at(w, c) * at(z, b) * k_inv.at(d, a)
                + at(w, a) * at(z, d) * k_inv.at(b, c)
        }
        _ => 0.0,
    }
}

/// Exact second partial derivatives `(d^2 ln sigma / df^2, d^2 ln sigma / (df d xi_0), d^2 ln sigma / (df d xi_1))`.
fn d2ln_sigma(
    em: ErrorModel,
    xi: &[f64],
    f: f64,
    sigma: f64,
    v: f64,
    psi_f: f64,
) -> (f64, f64, f64) {
    match em {
        ErrorModel::Additive => (0.0, 0.0, 0.0),
        ErrorModel::Proportional => (-psi_f * psi_f, 0.0, 0.0),
        ErrorModel::Combined => {
            let a = at(xi, 0);
            let b = at(xi, 1);
            let psi_ff = (b / v) * ((a - b * f * f) / v);
            let psi_f_a = -(b * f / v) / v;
            let psi_f_b = (a / v) * (f / v);
            (psi_ff, psi_f_a, psi_f_b)
        }
        ErrorModel::CombinedSd => {
            let a = at(xi, 0);
            let sign = if f > 0.0 {
                1.0
            } else if f < 0.0 {
                -1.0
            } else {
                0.0
            };
            let psi_ff = -psi_f * psi_f;
            let psi_f_a = -psi_f / sigma;
            let psi_f_b = (a * sign) / (sigma * sigma);
            (psi_ff, psi_f_a, psi_f_b)
        }
    }
}

type ObsDerivs = (Vec<f64>, Vec<Vec<f64>>, Option<Vec<Vec<Vec<f64>>>>);

/// Evaluates prediction `f`, exact 1st derivative Jacobian `J = df / dv`, and (for `Catalogue`)
/// second derivatives `H^f = d^2 f / (dv_a dv_b)` via bound-respecting central FD of analytic `J`.
fn eval_obs_derivatives(
    plan: &DerivPlan<'_>,
    subj: &SubjectEvalCtx<'_>,
    eta: &[f64],
) -> Option<ObsDerivs> {
    let setup = plan.setup;
    let obs_vars = plan.obs_vars;
    let d_obs = obs_vars.len();
    let times = subj.times;
    match &setup.structure {
        Structure::IdentityLinear { .. } => {
            let f = subj.model.predict(eta)?;
            let mut jac = Vec::with_capacity(d_obs);
            for var in obs_vars {
                let col: Vec<f64> = if let Some(zp) = var.z_power {
                    times.iter().map(|&t| powi(t, zp)).collect()
                } else if var.name == "theta1" {
                    vec![1.0; times.len()]
                } else if var.name == "theta2" {
                    times.to_vec()
                } else {
                    return None;
                };
                jac.push(col);
            }
            Some((f, jac, None))
        }
        Structure::Catalogue(model_id) => {
            let mut p_ind = subj.theta_i.clone();
            for (name, &e) in setup.random_effects.iter().zip(eta) {
                let slot = p_ind.get_mut(name)?;
                let ind = *slot * caladrius_math::exp(e);
                if !(ind.is_finite() && ind > 0.0) {
                    return None;
                }
                *slot = ind;
            }
            let f = model_id.predict(subj.dose, &p_ind, times).ok()?;
            if !f.iter().all(|x| x.is_finite()) {
                return None;
            }
            if d_obs == 0 {
                return Some((f, Vec::new(), None));
            }
            let jac = catalogue_jac(*model_id, subj.dose, times, &p_ind, obs_vars)?;
            let hess_f = catalogue_hess_f(*model_id, subj.dose, times, &p_ind, obs_vars, &jac)?;
            Some((f, jac, Some(hess_f)))
        }
    }
}

/// Exact closed-form 1st derivatives `df / dv_a` for `Structure::Catalogue`, applying the
/// 1-compartment `(v, cl) -> (v, k)` chain rule whenever `cl` is present.
fn catalogue_jac(
    model_id: ModelId,
    dose: f64,
    times: &[f64],
    p_ind: &BTreeMap<String, f64>,
    obs_vars: &[ObsVar],
) -> Option<Vec<Vec<f64>>> {
    if obs_vars.is_empty() {
        return Some(Vec::new());
    }
    let one_cpt_cl = model_id.compartments() == 1 && p_ind.contains_key("cl");
    if one_cpt_cl {
        let v = p_ind.get("v").copied()?;
        let cl = p_ind.get("cl").copied()?;
        if !(v.is_finite() && v > 0.0 && cl.is_finite() && cl > 0.0) {
            return None;
        }
        let k = cl / v;
        let mut pk = p_ind.clone();
        pk.remove("cl");
        pk.insert("k".to_string(), k);

        let needs_vk = obs_vars.iter().any(|ov| ov.name == "v" || ov.name == "cl");
        let mut wanted: Vec<String> = Vec::new();
        if needs_vk {
            wanted.push("v".to_string());
            wanted.push("k".to_string());
        }
        for ov in obs_vars {
            if ov.name != "v" && ov.name != "cl" && !wanted.contains(&ov.name) {
                wanted.push(ov.name.clone());
            }
        }
        let cols = model_id.analytic_derivatives(dose, &pk, times, &wanted)?;
        let find_col = |name: &str| -> Option<&Vec<f64>> {
            let pos = wanted.iter().position(|w| w == name)?;
            cols.get(pos)
        };
        let mut out = Vec::with_capacity(obs_vars.len());
        for ov in obs_vars {
            let col: Vec<f64> = match ov.name.as_str() {
                "cl" => {
                    let dk = find_col("k")?;
                    if ov.is_log {
                        dk.iter().map(|&d| k * d).collect()
                    } else {
                        dk.iter().map(|&d| d / v).collect()
                    }
                }
                "v" => {
                    let dv = find_col("v")?;
                    let dk = find_col("k")?;
                    if ov.is_log {
                        dv.iter().zip(dk).map(|(&a, &b)| v * a - k * b).collect()
                    } else {
                        dv.iter().zip(dk).map(|(&a, &b)| a - (k / v) * b).collect()
                    }
                }
                other => {
                    let d_other = find_col(other)?;
                    if ov.is_log {
                        let scale = pk.get(other).copied()?;
                        d_other.iter().map(|&d| scale * d).collect()
                    } else {
                        d_other.clone()
                    }
                }
            };
            if !col.iter().all(|x| x.is_finite()) {
                return None;
            }
            out.push(col);
        }
        Some(out)
    } else {
        let mut wanted: Vec<String> = Vec::new();
        for ov in obs_vars {
            if !wanted.contains(&ov.name) {
                wanted.push(ov.name.clone());
            }
        }
        let cols = model_id.analytic_derivatives(dose, p_ind, times, &wanted)?;
        let mut out = Vec::with_capacity(obs_vars.len());
        for ov in obs_vars {
            let pos = wanted.iter().position(|w| w == &ov.name)?;
            let d_col = cols.get(pos)?;
            let col: Vec<f64> = if ov.is_log {
                let scale = p_ind.get(&ov.name).copied()?;
                d_col.iter().map(|&d| scale * d).collect()
            } else {
                d_col.clone()
            };
            if !col.iter().all(|x| x.is_finite()) {
                return None;
            }
            out.push(col);
        }
        Some(out)
    }
}

/// Evaluates `d^2 f / (dv_a dv_b)` via bound-respecting central (or 3-pt/2-pt one-sided) FD
/// of exact analytic `catalogue_jac`, symmetrized `0.5 * (D_a J_b + D_b J_a)`.
fn catalogue_hess_f(
    model_id: ModelId,
    dose: f64,
    times: &[f64],
    p_ind: &BTreeMap<String, f64>,
    obs_vars: &[ObsVar],
    jac0: &[Vec<f64>],
) -> Option<Vec<Vec<Vec<f64>>>> {
    let d_obs = obs_vars.len();
    let n = times.len();
    let mut raw_d: Vec<Vec<Vec<f64>>> = Vec::with_capacity(d_obs);

    for var in obs_vars {
        let x0 = p_ind.get(&var.name).copied()?;
        let allow_zero = !var.is_log && var.name == "tlag";
        if !(x0.is_finite() && (x0 > 0.0 || (allow_zero && x0 == 0.0))) {
            return None;
        }
        let deriv = if var.is_log {
            // Unconstrained log-scale perturbation: P_pert = x0 * exp(+-h).
            let h = CAT_JAC_FD_STEP;
            let mut p_plus = p_ind.clone();
            *p_plus.get_mut(&var.name)? = x0 * caladrius_math::exp(h);
            let mut p_minus = p_ind.clone();
            *p_minus.get_mut(&var.name)? = x0 * caladrius_math::exp(-h);
            let jp = catalogue_jac(model_id, dose, times, &p_plus, obs_vars)?;
            let jm = catalogue_jac(model_id, dose, times, &p_minus, obs_vars)?;
            diff_jac_central(&jp, &jm, 2.0 * h)?
        } else {
            // Raw positive parameter (or non-negative `tlag`) with effective domain [eff_lo, hi].
            let eff_lo = if var.lower > 0.0 { var.lower } else { 0.0 };
            let hi = var.upper;
            let scale = if allow_zero && x0 == 0.0 {
                1.0
            } else {
                x0.abs().max(1e-12)
            };
            let mut h = CAT_JAC_FD_STEP * scale;
            if hi.is_finite() {
                h = h.min(0.25 * (hi - eff_lo));
            }
            let min_h = 1e-9 * scale;
            let margin_lo = x0 - eff_lo;
            let margin_hi = if hi.is_finite() {
                hi - x0
            } else {
                f64::INFINITY
            };
            let sym_max = margin_lo.min(margin_hi);

            let eval_at = |x: f64| -> Option<Vec<Vec<f64>>> {
                if !(x.is_finite() && x > eff_lo && x < hi) {
                    return None;
                }
                let mut p = p_ind.clone();
                *p.get_mut(&var.name)? = x;
                catalogue_jac(model_id, dose, times, &p, obs_vars)
            };

            let central = if sym_max > min_h {
                let hc = h.min(0.5 * sym_max);
                eval_at(x0 + hc)
                    .zip(eval_at(x0 - hc))
                    .and_then(|(jp, jm)| diff_jac_central(&jp, &jm, 2.0 * hc))
            } else {
                None
            };

            if let Some(c) = central {
                c
            } else {
                // Fall back to 3-point one-sided, then 2-point one-sided, strictly inside bounds.
                let forward_step = h.min(0.25 * margin_hi);
                let backward_step = h.min(0.25 * margin_lo);
                if forward_step >= backward_step && forward_step > 0.0 {
                    if let (Some(j1), Some(j2)) =
                        (eval_at(x0 + forward_step), eval_at(x0 + 2.0 * forward_step))
                    {
                        diff_jac_three_point(jac0, &j1, &j2, forward_step)?
                    } else {
                        let j1 = eval_at(x0 + forward_step)?;
                        diff_jac_two_point(jac0, &j1, forward_step)?
                    }
                } else if backward_step > 0.0 {
                    if let (Some(j1), Some(j2)) = (
                        eval_at(x0 - backward_step),
                        eval_at(x0 - 2.0 * backward_step),
                    ) {
                        diff_jac_three_point(jac0, &j1, &j2, -backward_step)?
                    } else {
                        let j1 = eval_at(x0 - backward_step)?;
                        diff_jac_two_point(jac0, &j1, -backward_step)?
                    }
                } else {
                    return None;
                }
            }
        };
        raw_d.push(deriv);
    }

    // Symmetrize H^f[a][b][j] = 0.5 * (raw_d[a][b][j] + raw_d[b][a][j]).
    let mut out = vec![vec![vec![0.0; n]; d_obs]; d_obs];
    for a in 0..d_obs {
        for b in 0..=a {
            let mut col = Vec::with_capacity(n);
            for j in 0..n {
                let dab = raw_d
                    .get(a)
                    .and_then(|r| r.get(b))
                    .and_then(|c| c.get(j))
                    .copied()?;
                let dba = raw_d
                    .get(b)
                    .and_then(|r| r.get(a))
                    .and_then(|c| c.get(j))
                    .copied()?;
                let avg = 0.5 * (dab + dba);
                if !avg.is_finite() {
                    return None;
                }
                col.push(avg);
            }
            if let Some(slot) = out.get_mut(a).and_then(|r| r.get_mut(b)) {
                *slot = col.clone();
            }
            if a != b
                && let Some(slot) = out.get_mut(b).and_then(|r| r.get_mut(a))
            {
                *slot = col;
            }
        }
    }
    Some(out)
}

fn diff_jac_central(jp: &[Vec<f64>], jm: &[Vec<f64>], denom: f64) -> Option<Vec<Vec<f64>>> {
    let mut out = Vec::with_capacity(jp.len());
    for (cp, cm) in jp.iter().zip(jm) {
        let mut col = Vec::with_capacity(cp.len());
        for (&p, &m) in cp.iter().zip(cm) {
            let v = (p - m) / denom;
            if !v.is_finite() {
                return None;
            }
            col.push(v);
        }
        out.push(col);
    }
    Some(out)
}

fn diff_jac_three_point(
    j0: &[Vec<f64>],
    j1: &[Vec<f64>],
    j2: &[Vec<f64>],
    step: f64,
) -> Option<Vec<Vec<f64>>> {
    let denom = 2.0 * step;
    let mut out = Vec::with_capacity(j0.len());
    for ((c0, c1), c2) in j0.iter().zip(j1).zip(j2) {
        let mut col = Vec::with_capacity(c0.len());
        for ((&v0, &v1), &v2) in c0.iter().zip(c1).zip(c2) {
            let v = (-3.0 * v0 + 4.0 * v1 - v2) / denom;
            if !v.is_finite() {
                return None;
            }
            col.push(v);
        }
        out.push(col);
    }
    Some(out)
}

fn diff_jac_two_point(j0: &[Vec<f64>], j1: &[Vec<f64>], step: f64) -> Option<Vec<Vec<f64>>> {
    let mut out = Vec::with_capacity(j0.len());
    for (c0, c1) in j0.iter().zip(j1) {
        let mut col = Vec::with_capacity(c0.len());
        for (&v0, &v1) in c0.iter().zip(c1) {
            let v = (v1 - v0) / step;
            if !v.is_finite() {
                return None;
            }
            col.push(v);
        }
        out.push(col);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use caladrius_testkit::{PopFitCase, load_pop_fit_case};

    use crate::linalg::Mat;
    use crate::pop::covariance::Counts;
    use crate::pop::dense;
    use crate::pop::outer::Status;
    use crate::pop::phi::{Layout, Params, Part, at, put};
    use crate::pop::rng::Rng;
    use crate::pop::saem::importance::{IsOutput, SubjectIsOutput, evaluate_is};
    use crate::pop::saem::mcmc::{log_prior_const, log_prior_with_const, subject_log_obs};
    use crate::pop::saem::options::{ResolvedSaemOptions, SaemOptions};
    use crate::pop::structure::SubjectModel;
    use crate::pop::{ModelOptions, PopOptions, PopRequest, Setup, SubjectInput, subject_theta};

    use super::{LouisCovarianceInput, compute_louis_r_and_g_with_partition, louis_covariance};

    /// Evaluates exact complete-data log-likelihood `ell^c(phi; zeta)` holding `zeta` fixed:
    /// - `r in K` (`!whitened[r]`): holds `phi_r = mu_r + eta_r` (`Catalogue`) or `eta_r` (`IdentityLinear`).
    /// - `r in C` (`whitened[r]`): holds `z_r = (L^-1 eta)_r`.
    fn eval_ell_complete(
        setup: &Setup,
        layout: &Layout,
        phi_trial: &[f64],
        subj_idx: usize,
        zeta: &[f64],
        whitened: &[bool],
    ) -> f64 {
        let p = layout.params(phi_trial);
        let q = setup.random_effects.len();
        let s = &setup.subjects[subj_idx];
        let theta_i = subject_theta(&p.theta, s).unwrap();
        let l = &p.l;

        // Reconstruct (z, eta) from zeta under the exact lower-triangular bijection.
        let mu = crate::pop::saem::mcmc::prior_mean(setup, &p).unwrap();
        let mut z = vec![0.0; q];
        let mut eta = vec![0.0; q];
        for r in 0..q {
            let mut sum_l = 0.0;
            for (c, &zc) in z.iter().enumerate().take(r) {
                sum_l += l.at(r, c) * zc;
            }
            if !whitened[r] {
                eta[r] = zeta[r] - mu[r];
                z[r] = (eta[r] - sum_l) / l.at(r, r);
            } else {
                z[r] = zeta[r];
                eta[r] = sum_l + l.at(r, r) * z[r];
            }
        }

        let model = SubjectModel {
            structure: &setup.structure,
            theta: &theta_i,
            random_effects: &setup.random_effects,
            dose: s.dose,
            times: &s.times,
        };
        let lp_obs = subject_log_obs(&model, &s.y, setup.error_model, &p.xi, &eta).unwrap();
        let prior_const = log_prior_const(l).unwrap();
        let mut lp_prior = log_prior_with_const(&eta, l, prior_const).unwrap();
        // Add log|det(d eta / d zeta)| = sum_{r in C} ln L_rr.
        for (r, &w) in whitened.iter().enumerate() {
            if w {
                lp_prior += caladrius_math::log(l.at(r, r));
            }
        }
        lp_obs + lp_prior
    }

    /// Computes zeta from `(eta, params)` for a given `whitened` mask.
    fn make_zeta(setup: &Setup, params: &Params, eta: &[f64], whitened: &[bool]) -> Vec<f64> {
        let q = setup.random_effects.len();
        let z = dense::forward(&params.l, eta);
        let mu = crate::pop::saem::mcmc::prior_mean(setup, params).unwrap();
        (0..q)
            .map(|r| if whitened[r] { z[r] } else { mu[r] + eta[r] })
            .collect()
    }

    /// Checks analytic single-particle `(d, H)` against 5-point central FD of `ell^c(phi; zeta)`.
    fn verify_single_particle_against_fd(
        setup: &Setup,
        params: &Params,
        eta: &[f64],
        whitened: &[bool],
        label: &str,
    ) {
        let layout = setup.layout();
        let mut phi0 = layout.phi(params);
        layout.project(&mut phi0);
        let p_u_idx: Vec<usize> = (0..layout.len())
            .filter(|&j| !layout.on_bound(&phi0, j))
            .collect();

        // Build a synthetic single-particle IsOutput for subject 0 (and inactive for others).
        let q = setup.random_effects.len();
        let mut subjects = Vec::with_capacity(setup.subjects.len());
        for i in 0..setup.subjects.len() {
            if i == 0 {
                subjects.push(SubjectIsOutput {
                    active: true,
                    eta_hat: Some(eta.to_vec()),
                    newton_decrement: Some(0.0),
                    linearisation: None,
                    ofv: 0.0,
                    weights: vec![1.0],
                    eta_flat: eta.to_vec(),
                    q,
                });
            } else {
                subjects.push(SubjectIsOutput {
                    active: false,
                    eta_hat: None,
                    newton_decrement: None,
                    linearisation: None,
                    ofv: 0.0,
                    weights: Vec::new(),
                    eta_flat: Vec::new(),
                    q,
                });
            }
        }
        let dummy_summary = crate::pop::ImportanceSamplingSummary {
            proposal: "student_t".to_string(),
            df: Some(5),
            draws: 1,
            log_likelihood: 0.0,
            ofv: 0.0,
            mc_se_log_likelihood: 0.0,
            mc_se_ofv: 0.0,
            ess_min: 1.0,
            ess_median: 1.0,
            ess_ratio_min: 1.0,
            rejected_draws: 0,
            per_subject: Vec::new(),
            flags: Vec::new(),
        };
        let is_out = IsOutput {
            subjects,
            ebe_fallbacks: 0,
            summary: dummy_summary,
        };

        // For 1 particle with weight 1.0: M_i == 0, so R = 2 * H_i and g_i = -2 * d_i!
        let (r_mat, g_all) = compute_louis_r_and_g_with_partition(
            setup, &layout, params, &p_u_idx, &is_out, whitened,
        )
        .unwrap();
        let zeta = make_zeta(setup, params, eta, whitened);

        let step_grad = |j: usize| -> f64 {
            let x = at(&phi0, j);
            let h = 1e-4 * x.abs().max(1e-2);
            let lo = at(&layout.lower, j);
            let hi = at(&layout.upper, j);
            let max_lo = if lo.is_finite() { 0.2 * (x - lo) } else { h };
            let max_hi = if hi.is_finite() { 0.2 * (hi - x) } else { h };
            h.min(max_lo).min(max_hi)
        };
        let step_hess = |j: usize| -> f64 {
            let x = at(&phi0, j);
            // Optimal 2nd-derivative step balances truncation vs O(eps / h^2) rounding across all scales.
            let h = 1e-3 * x.abs().max(1e-3);
            let lo = at(&layout.lower, j);
            let hi = at(&layout.upper, j);
            let max_lo = if lo.is_finite() { 0.1 * (x - lo) } else { h };
            let max_hi = if hi.is_finite() { 0.1 * (hi - x) } else { h };
            h.min(max_lo).min(max_hi)
        };

        // Verify 1st derivatives via 5-point stencil: (-f(+2h) + 8f(+h) - 8f(-h) + f(-2h)) / (12h).
        for (a, &ja) in p_u_idx.iter().enumerate() {
            let h = step_grad(ja);
            let eval_shift = |delta: f64| {
                let mut phi = phi0.clone();
                put(&mut phi, ja, at(&phi0, ja) + delta);
                eval_ell_complete(setup, &layout, &phi, 0, &zeta, whitened)
            };
            let d_fd = (-eval_shift(2.0 * h) + 8.0 * eval_shift(h) - 8.0 * eval_shift(-h)
                + eval_shift(-2.0 * h))
                / (12.0 * h);
            let d_ana = -0.5 * at(&g_all[0], ja);
            let tol = 1e-6 * d_fd.abs().max(1.0);
            assert!(
                (d_ana - d_fd).abs() <= tol,
                "{label} grad coord[{a}]={:?}: ana={d_ana}, fd={d_fd}, err={}",
                layout.coords[ja],
                (d_ana - d_fd).abs()
            );
        }

        // Verify negative 2nd derivatives via 5-point diagonal & 4-point off-diagonal central FD.
        for (a, &ja) in p_u_idx.iter().enumerate() {
            let ha = step_hess(ja);
            for (b, &jb) in p_u_idx.iter().enumerate().take(a + 1) {
                let h_ana = 0.5 * r_mat.at(a, b);
                let h_fd = if a == b {
                    let f0 = eval_ell_complete(setup, &layout, &phi0, 0, &zeta, whitened);
                    let eval_s = |delta: f64| {
                        let mut phi = phi0.clone();
                        put(&mut phi, ja, at(&phi0, ja) + delta);
                        eval_ell_complete(setup, &layout, &phi, 0, &zeta, whitened)
                    };
                    // 5-point 2nd derivative: (-f(+2h)+16f(+h)-30f(0)+16f(-h)-f(-2h))/(12h^2)
                    -(-eval_s(2.0 * ha) + 16.0 * eval_s(ha) - 30.0 * f0 + 16.0 * eval_s(-ha)
                        - eval_s(-2.0 * ha))
                        / (12.0 * ha * ha)
                } else {
                    let hb = step_hess(jb);
                    let eval_2 = |da: f64, db: f64| {
                        let mut phi = phi0.clone();
                        put(&mut phi, ja, at(&phi0, ja) + da);
                        put(&mut phi, jb, at(&phi0, jb) + db);
                        eval_ell_complete(setup, &layout, &phi, 0, &zeta, whitened)
                    };
                    let mix = |sa: f64, sb: f64| {
                        -(eval_2(sa, sb) - eval_2(sa, -sb) - eval_2(-sa, sb) + eval_2(-sa, -sb))
                            / (4.0 * sa * sb)
                    };
                    // Richardson-extrapolated O(h^4) mixed 2nd derivative.
                    (4.0 * mix(0.5 * ha, 0.5 * hb) - mix(ha, hb)) / 3.0
                };
                let tol = 1e-4 * h_fd.abs().max(1.0);
                assert!(
                    (h_ana - h_fd).abs() <= tol,
                    "{label} hess[{a},{b}]=({:?},{:?}): ana={h_ana}, fd={h_fd}, err={}",
                    layout.coords[ja],
                    layout.coords[jb],
                    (h_ana - h_fd).abs()
                );
            }
        }
    }

    #[test]
    fn complete_data_derivatives_match_five_point_fd_across_models_and_error_models() {
        let oral_subs = vec![
            SubjectInput {
                id: "S1".to_string(),
                dose: 100.0,
                time: vec![0.5, 1.0, 2.0, 4.0, 8.0],
                y: vec![Some(2.4), Some(3.9), Some(4.2), Some(2.6), Some(1.1)],
                duration: None,
            },
            SubjectInput {
                id: "S2".to_string(),
                dose: 100.0,
                time: vec![0.5, 1.0, 2.0, 4.0, 8.0],
                y: vec![Some(1.9), Some(3.1), Some(3.5), Some(2.2), Some(0.9)],
                duration: None,
            },
        ];

        // 1. Catalogue pk1.oral_1 (non-IIV ka, block q=2) across all 4 ErrorModels + a=0 boundary.
        for (em, xi_init) in [
            ("additive", vec![0.25]),
            ("proportional", vec![0.12]),
            ("combined", vec![0.2, 0.1]),
            ("combined_sd", vec![0.2, 0.1]),
        ] {
            let req = PopRequest {
                model: Some("pk1.oral_1".to_string()),
                initial: [
                    ("cl".to_string(), 1.5),
                    ("v".to_string(), 15.0),
                    ("ka".to_string(), 1.3),
                ]
                .into_iter()
                .collect(),
                random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
                omega: Some(vec![vec![0.16, 0.04], vec![0.04, 0.09]]),
                omega_shape: Some("block".to_string()),
                error_model: Some(em.to_string()),
                error_init: Some(xi_init),
                options: PopOptions::default(),
                subjects: Some(oral_subs.clone()),
                ..PopRequest::default()
            };
            let setup = Setup::new(&req).unwrap();
            let eta = [0.22, -0.17];
            verify_single_particle_against_fd(
                &setup,
                &setup.start,
                &eta,
                &[false, false],
                &format!("pk1.oral_1 block {em} C=empty"),
            );
            verify_single_particle_against_fd(
                &setup,
                &setup.start,
                &eta,
                &[true, false],
                &format!("pk1.oral_1 block {em} C={{0}}"),
            );
            verify_single_particle_against_fd(
                &setup,
                &setup.start,
                &eta,
                &[false, true],
                &format!("pk1.oral_1 block {em} C={{1}}"),
            );
            verify_single_particle_against_fd(
                &setup,
                &setup.start,
                &eta,
                &[true, true],
                &format!("pk1.oral_1 block {em} C={{0,1}}"),
            );

            // Boundary a = 0 for Combined and CombinedSd.
            if em == "combined" || em == "combined_sd" {
                let mut p_bound = setup.start.clone();
                p_bound.xi[0] = 0.0;
                verify_single_particle_against_fd(
                    &setup,
                    &p_bound,
                    &eta,
                    &[false, false],
                    &format!("pk1.oral_1 block {em} a=0"),
                );
            }
        }

        // 2. Catalogue pk1.oral_1_lag (tlag > 0 non-IIV) and pk2.iv_bolus (q=3 block to test w_a z_d K_bc!).
        let req_lag = PopRequest {
            model: Some("pk1.oral_1_lag".to_string()),
            initial: [
                ("cl".to_string(), 1.5),
                ("v".to_string(), 15.0),
                ("ka".to_string(), 1.3),
                ("tlag".to_string(), 0.25),
            ]
            .into_iter()
            .collect(),
            random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
            omega: Some(vec![vec![0.12, 0.0], vec![0.0, 0.09]]),
            omega_shape: Some("diagonal".to_string()),
            error_model: Some("combined".to_string()),
            error_init: Some(vec![0.15, 0.08]),
            options: PopOptions::default(),
            subjects: Some(oral_subs.clone()),
            ..PopRequest::default()
        };
        let setup_lag = Setup::new(&req_lag).unwrap();
        verify_single_particle_against_fd(
            &setup_lag,
            &setup_lag.start,
            &[0.15, -0.1],
            &[false, false],
            "pk1.oral_1_lag diag combined",
        );

        let req_pk2 = PopRequest {
            model: Some("pk2.iv_bolus".to_string()),
            initial: [
                ("cl".to_string(), 2.0),
                ("vc".to_string(), 10.0),
                ("q".to_string(), 3.0),
                ("vp".to_string(), 25.0),
            ]
            .into_iter()
            .collect(),
            random_effects: Some(vec!["cl".to_string(), "vc".to_string(), "vp".to_string()]),
            omega: Some(vec![
                vec![0.16, 0.04, -0.02],
                vec![0.04, 0.09, 0.03],
                vec![-0.02, 0.03, 0.12],
            ]),
            omega_shape: Some("block".to_string()),
            error_model: Some("combined_sd".to_string()),
            error_init: Some(vec![0.1, 0.06]),
            options: PopOptions::default(),
            subjects: Some(vec![
                SubjectInput {
                    id: "P1".to_string(),
                    dose: 100.0,
                    time: vec![0.25, 1.0, 3.0, 8.0, 24.0],
                    y: vec![Some(8.5), Some(5.2), Some(2.6), Some(1.3), Some(0.4)],
                    duration: None,
                },
                SubjectInput {
                    id: "P2".to_string(),
                    dose: 100.0,
                    time: vec![0.25, 1.0, 3.0, 8.0, 24.0],
                    y: vec![Some(7.9), Some(4.8), Some(2.3), Some(1.1), Some(0.35)],
                    duration: None,
                },
            ]),
            ..PopRequest::default()
        };
        let setup_pk2 = Setup::new(&req_pk2).unwrap();
        let eta3 = [0.18, -0.25, 0.31];
        verify_single_particle_against_fd(
            &setup_pk2,
            &setup_pk2.start,
            &eta3,
            &[false, false, false],
            "pk2.iv_bolus q=3 block C=empty",
        );
        verify_single_particle_against_fd(
            &setup_pk2,
            &setup_pk2.start,
            &eta3,
            &[false, true, false],
            "pk2.iv_bolus q=3 block C={1}",
        );

        // 3. IdentityLinear (q=2 block & diag) across all 4 ErrorModels and partial whitening.
        let lin_subs = vec![
            SubjectInput {
                id: "L1".to_string(),
                dose: 1.0,
                time: vec![0.0, 1.0, 2.0, 3.0],
                y: vec![Some(10.5), Some(9.7), Some(8.6), Some(7.9)],
                duration: None,
            },
            SubjectInput {
                id: "L2".to_string(),
                dose: 1.0,
                time: vec![0.0, 1.0, 2.0, 3.0],
                y: vec![Some(9.2), Some(8.4), Some(7.7), Some(6.8)],
                duration: None,
            },
        ];
        for (em, xi_init) in [
            ("additive", vec![0.4]),
            ("proportional", vec![0.1]),
            ("combined", vec![0.2, 0.08]),
            ("combined_sd", vec![0.2, 0.08]),
        ] {
            let req_lin = PopRequest {
                model: Some("identity_linear".to_string()),
                initial: [("theta1".to_string(), 10.0), ("theta2".to_string(), -0.8)]
                    .into_iter()
                    .collect(),
                random_effects: Some(vec!["e1".to_string(), "e2".to_string()]),
                omega: Some(vec![vec![1.2, -0.15], vec![-0.15, 0.09]]),
                omega_shape: Some("block".to_string()),
                error_model: Some(em.to_string()),
                error_init: Some(xi_init),
                model_options: ModelOptions {
                    z_powers: Some(vec![0, 1]),
                },
                options: PopOptions::default(),
                subjects: Some(lin_subs.clone()),
                ..PopRequest::default()
            };
            let setup_lin = Setup::new(&req_lin).unwrap();
            let eta_l = [0.6, -0.12];
            verify_single_particle_against_fd(
                &setup_lin,
                &setup_lin.start,
                &eta_l,
                &[false, false],
                &format!("identity_linear block {em} C=empty"),
            );
            verify_single_particle_against_fd(
                &setup_lin,
                &setup_lin.start,
                &eta_l,
                &[false, true],
                &format!("identity_linear block {em} C={{1}}"),
            );
        }
    }

    #[test]
    fn partial_whitening_invariance_on_catalogue_and_identity_linear() {
        // Moderate-shrinkage Catalogue q=2 block (`rho_post ~ 0.35..0.55` for both `cl` and `v`):
        // C = empty vs C = {0}, {1}, {0, 1} must agree on marginal scores and Louis FIM within MC error.
        let req_cat = PopRequest {
            model: Some("pk1.oral_1".to_string()),
            initial: [
                ("cl".to_string(), 1.5),
                ("v".to_string(), 15.0),
                ("ka".to_string(), 1.2),
            ]
            .into_iter()
            .collect(),
            random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
            omega: Some(vec![vec![0.25, 0.05], vec![0.05, 0.16]]),
            omega_shape: Some("block".to_string()),
            error_model: Some("additive".to_string()),
            error_init: Some(vec![1.0]),
            options: PopOptions {
                evaluate_only: true,
                ..PopOptions::default()
            },
            subjects: Some(vec![SubjectInput {
                id: "C1".to_string(),
                dose: 100.0,
                time: vec![0.5, 1.0, 2.0, 4.0, 8.0, 16.0],
                y: vec![
                    Some(2.2),
                    Some(3.7),
                    Some(4.1),
                    Some(2.6),
                    Some(1.0),
                    Some(0.4),
                ],
                duration: None,
            }]),
            ..PopRequest::default()
        };
        let setup_cat = Setup::new(&req_cat).unwrap();
        let layout_cat = setup_cat.layout();
        let opts = ResolvedSaemOptions::resolve(
            Some(55_555),
            Some(&SaemOptions {
                is_draws: Some(30_000),
                is_proposal: Some("student_t".to_string()),
                is_df: Some(5),
                ..Default::default()
            }),
            1,
        )
        .unwrap();
        let mut rng = Rng::new(opts.seed);
        let is_cat = evaluate_is(&setup_cat, &setup_cat.start, &opts, None, &mut rng).unwrap();
        let unbound_cat: Vec<usize> = (0..layout_cat.len()).collect();
        let (r_ref, g_ref) = compute_louis_r_and_g_with_partition(
            &setup_cat,
            &layout_cat,
            &setup_cat.start,
            &unbound_cat,
            &is_cat,
            &[false, false],
        )
        .unwrap();
        for mask in [[true, false], [false, true], [true, true]] {
            let (r_alt, g_alt) = compute_louis_r_and_g_with_partition(
                &setup_cat,
                &layout_cat,
                &setup_cat.start,
                &unbound_cat,
                &is_cat,
                &mask,
            )
            .unwrap();
            for i in 0..g_ref.len() {
                for j in 0..layout_cat.len() {
                    let scale = g_ref[i][j].abs().max(1.0);
                    assert!(
                        (g_alt[i][j] - g_ref[i][j]).abs() < 0.05 * scale,
                        "cat score mismatch mask={mask:?} i={i} j={j}: alt={} ref={}",
                        g_alt[i][j],
                        g_ref[i][j]
                    );
                }
            }
            for a in 0..unbound_cat.len() {
                let scale = r_ref.at(a, a).abs().max(1.0);
                assert!(
                    (r_alt.at(a, a) - r_ref.at(a, a)).abs() < 0.08 * scale,
                    "cat diag R mismatch mask={mask:?} a={a}: alt={} ref={}",
                    r_alt.at(a, a),
                    r_ref.at(a, a)
                );
            }
        }

        // Balanced IdentityLinear q=2 block (`rho_post ~ 0.25..0.35` so both centered and whitened
        // have small MC variance): verify all 4 masks against exact closed-form marginal OFV
        // gradient and Hessian as well as against each other.
        let lin_subs: Vec<SubjectInput> = (0..2)
            .map(|i| SubjectInput {
                id: format!("M{}", i + 1),
                dose: 1.0,
                time: vec![0.0, 0.5, 1.0, 1.5],
                y: vec![
                    Some(10.0 + 0.5 * (i as f64)),
                    Some(9.6 + 0.4 * (i as f64)),
                    Some(9.2 + 0.3 * (i as f64)),
                    Some(8.8 + 0.2 * (i as f64)),
                ],
                duration: None,
            })
            .collect();
        let req_lin = PopRequest {
            model: Some("identity_linear".to_string()),
            initial: [("theta1".to_string(), 10.0), ("theta2".to_string(), -0.8)]
                .into_iter()
                .collect(),
            random_effects: Some(vec!["e1".to_string(), "e2".to_string()]),
            omega: Some(vec![vec![0.25, 0.05], vec![0.05, 0.29]]),
            omega_shape: Some("block".to_string()),
            error_model: Some("additive".to_string()),
            error_init: Some(vec![1.0]),
            model_options: ModelOptions {
                z_powers: Some(vec![0, 1]),
            },
            options: PopOptions {
                evaluate_only: true,
                ..PopOptions::default()
            },
            subjects: Some(lin_subs),
            ..PopRequest::default()
        };
        let setup_lin = Setup::new(&req_lin).unwrap();
        let layout_lin = setup_lin.layout();
        let phi_lin = layout_lin.phi(&setup_lin.start);
        // Exact closed-form marginal OFV for IdentityLinear via `evaluation::linearise`.
        let exact_lin_ofv = |phi_vec: &[f64]| -> f64 {
            let p = layout_lin.params(phi_vec);
            let om = p.omega();
            let zero = vec![0.0; 2];
            setup_lin
                .subjects
                .iter()
                .map(|s| {
                    let model = SubjectModel {
                        structure: &setup_lin.structure,
                        theta: &p.theta,
                        random_effects: &setup_lin.random_effects,
                        dose: s.dose,
                        times: &s.times,
                    };
                    let ev = model.evaluate(&zero).unwrap();
                    let sig: Vec<f64> = ev
                        .pred
                        .iter()
                        .map(|&f| setup_lin.error_model.sigma(&p.xi, f))
                        .collect();
                    let lin =
                        crate::pop::evaluation::linearise(&s.y, &ev.pred, &ev.g, &zero, &sig, &om)
                            .unwrap();
                    setup_lin.ofv_of(s.y.len(), lin.core)
                })
                .sum()
        };
        let mut exact_r_diag = Vec::with_capacity(layout_lin.len());
        let f_center = exact_lin_ofv(&phi_lin);
        for j in 0..layout_lin.len() {
            let h = 1e-3 * at(&phi_lin, j).abs().max(0.1);
            let eval_s = |delta: f64| {
                let mut phi = phi_lin.clone();
                put(&mut phi, j, at(&phi_lin, j) + delta);
                exact_lin_ofv(&phi)
            };
            let d2 = (-eval_s(2.0 * h) + 16.0 * eval_s(h) - 30.0 * f_center + 16.0 * eval_s(-h)
                - eval_s(-2.0 * h))
                / (12.0 * h * h);
            exact_r_diag.push(d2);
        }

        let opts_lin = ResolvedSaemOptions::resolve(
            Some(66_666),
            Some(&SaemOptions {
                is_draws: Some(25_000),
                is_proposal: Some("gaussian".to_string()),
                ..Default::default()
            }),
            setup_lin.subjects.len(),
        )
        .unwrap();
        let mut rng_l = Rng::new(opts_lin.seed);
        let is_lin =
            evaluate_is(&setup_lin, &setup_lin.start, &opts_lin, None, &mut rng_l).unwrap();
        let unbound_lin: Vec<usize> = (0..layout_lin.len()).collect();
        let (r0, g0) = compute_louis_r_and_g_with_partition(
            &setup_lin,
            &layout_lin,
            &setup_lin.start,
            &unbound_lin,
            &is_lin,
            &[false, false],
        )
        .unwrap();
        for mask in [[false, false], [true, false], [false, true], [true, true]] {
            let (ra, ga) = compute_louis_r_and_g_with_partition(
                &setup_lin,
                &layout_lin,
                &setup_lin.start,
                &unbound_lin,
                &is_lin,
                &mask,
            )
            .unwrap();
            for i in 0..g0.len() {
                for j in 0..layout_lin.len() {
                    let scale = g0[i][j].abs().max(1.0);
                    assert!(
                        (ga[i][j] - g0[i][j]).abs() < 0.05 * scale,
                        "lin score mismatch mask={mask:?} i={i} j={j}: alt={} ref={}",
                        ga[i][j],
                        g0[i][j]
                    );
                }
            }
            for (a, &exact_d2) in exact_r_diag.iter().enumerate() {
                let scale = exact_d2.abs().max(1.0);
                assert!(
                    (ra.at(a, a) - exact_d2).abs() < 0.08 * scale,
                    "lin diag R vs exact mask={mask:?} a={a}: got={} exact={exact_d2} r0={}",
                    ra.at(a, a),
                    r0.at(a, a)
                );
            }
        }
    }

    fn fit_case_setup_and_mle(case: &PopFitCase, boundary_eps_sd: f64) -> (Setup, Params) {
        let m0 = &case.starts[0].model;
        let initial: BTreeMap<String, f64> = m0
            .theta
            .keys()
            .map(|k| (k.clone(), m0.theta_f64(k).unwrap()))
            .collect();
        let omega = m0.omega_f64().unwrap();
        let error_init = vec![m0.xi_f64("a").unwrap()];
        let subjects: Vec<SubjectInput> = case
            .subjects
            .iter()
            .map(|s| SubjectInput {
                id: s.id.clone(),
                dose: s.dose_f64().unwrap(),
                time: s.times_f64().unwrap(),
                y: s.y_f64().unwrap().into_iter().map(Some).collect(),
                duration: None,
            })
            .collect();
        let req = PopRequest {
            model: Some(m0.name.clone()),
            initial,
            random_effects: Some(m0.random_effects.clone()),
            omega: Some(omega),
            omega_shape: Some(case.design.omega_shape.clone()),
            error_model: Some(m0.error_model.clone()),
            error_init: Some(error_init),
            model_options: ModelOptions {
                z_powers: m0.z_powers.clone(),
            },
            options: PopOptions::default(),
            subjects: Some(subjects),
            ..PopRequest::default()
        };
        let setup = Setup::new(&req).unwrap();
        let q = setup.random_effects.len();

        let mut theta = BTreeMap::new();
        theta.insert("theta1".to_string(), case.expected_value("theta1").unwrap());
        theta.insert("theta2".to_string(), case.expected_value("theta2").unwrap());
        let sigma = case.expected_value("xi.a").unwrap();

        let mut om = Mat::zeros(q, q);
        for i in 0..q {
            for j in 0..q {
                let v: f64 = case.expected.omega[i][j].parse().unwrap();
                om.set(i, j, v);
            }
        }
        // Build SPD Cholesky at the exact MLE (for boundary cases, place the collapsed Cholesky
        // pivot at `boundary_eps_sd` << OMEGA_COLLAPSE_RATIO * start_sd).
        let l = if let Some(chol) = dense::cholesky(&om) {
            chol
        } else {
            let mut chol = Mat::zeros(q, q);
            if q == 1 {
                chol.set(0, 0, boundary_eps_sd);
            } else if !setup.block {
                let l00 = caladrius_math::sqrt(om.at(0, 0).max(boundary_eps_sd * boundary_eps_sd));
                let l11 = caladrius_math::sqrt(om.at(1, 1).max(boundary_eps_sd * boundary_eps_sd));
                chol.set(0, 0, l00);
                chol.set(1, 1, l11);
            } else {
                // Rank-1 block: Omega = [[w00, w10], [w10, w10^2 / w00]] -> L00 = sqrt(w00), L10 = w10/L00, L11 = eps.
                let l00 = caladrius_math::sqrt(om.at(0, 0));
                let l10 = om.at(1, 0) / l00;
                chol.set(0, 0, l00);
                chol.set(1, 0, l10);
                chol.set(1, 1, boundary_eps_sd);
            }
            chol
        };

        let mle = Params {
            theta,
            l,
            xi: vec![sigma * sigma],
            omega_held: None,
        };
        (setup, mle)
    }

    fn make_counts(setup: &Setup, layout: &Layout, params: &Params) -> Counts {
        let q = setup.random_effects.len();
        let omega = params.omega();
        let start_omega = setup.start.omega();
        Counts {
            m: setup.subjects.iter().filter(|s| !s.y.is_empty()).count(),
            n: setup.n_observations(),
            theta_free: layout
                .coords
                .iter()
                .filter(|c| c.part() == Part::Theta)
                .count(),
            omega_free: layout
                .coords
                .iter()
                .filter(|c| c.part() == Part::Omega)
                .count(),
            xi_free: layout
                .coords
                .iter()
                .filter(|c| c.part() == Part::Xi)
                .count(),
            omega_start_sd: (0..q)
                .map(|k| caladrius_math::sqrt(start_omega.at(k, k)))
                .collect(),
            omega_sd: (0..q)
                .map(|k| caladrius_math::sqrt(omega.at(k, k)))
                .collect(),
            eta_shrinkage: vec![Some(0.1); q],
        }
    }

    #[test]
    fn exact_analytical_fim_on_interior_identity_linear_cases() {
        for case_id in ["fit_q1_h38", "fit_q2_diag", "fit_q2_block"] {
            let case = load_pop_fit_case(case_id).unwrap();
            let (setup, mle) = fit_case_setup_and_mle(&case, 1e-5);
            let layout = setup.layout();
            let phi_hat = layout.phi(&mle);
            let counts = make_counts(&setup, &layout, &mle);
            let opts = ResolvedSaemOptions::resolve(
                Some(12_345),
                Some(&SaemOptions {
                    is_draws: Some(12_000),
                    is_proposal: Some("gaussian".to_string()),
                    ..Default::default()
                }),
                counts.m,
            )
            .unwrap();
            let mut rng = Rng::new(opts.seed);
            let is_out = evaluate_is(&setup, &mle, &opts, None, &mut rng).unwrap();
            let errs = louis_covariance(LouisCovarianceInput {
                setup: &setup,
                layout: &layout,
                params: &mle,
                phi_hat: &phi_hat,
                is_out: &is_out,
                counts: &counts,
                printed: "sandwich",
                status: Status::Converged,
            });
            assert!(
                !errs.block.flags.contains(&"slow_convergence".to_string()),
                "{case_id} must never emit slow_convergence"
            );
            assert!(errs.block.collapsed.is_empty(), "{case_id}");
            assert!(
                errs.block.r.matrix.is_some(),
                "{case_id} r nc={:?}",
                errs.block.r.nc
            );
            assert!(
                errs.block.s.matrix.is_some(),
                "{case_id} s nc={:?}",
                errs.block.s.nc
            );
            assert!(
                errs.block.sandwich.matrix.is_some(),
                "{case_id} sandwich nc={:?}",
                errs.block.sandwich.nc
            );

            // Compare SEs of all 3 kinds (`r`, `s`, `sandwich`) against 256-bit oracle `standard_errors`.
            let labels = case.labels();
            let oracle_params: Vec<&str> = case.standard_errors["parameters"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect();
            for kind in ["r", "s", "sandwich"] {
                let se_vec = errs.by_kind.get(kind).unwrap();
                let oracle_vals = case.standard_errors[kind].as_array().unwrap();
                for (o_idx, &lbl) in oracle_params.iter().enumerate() {
                    let u_idx = labels.iter().position(|l| l == lbl).unwrap();
                    let want = oracle_vals[o_idx].as_f64().unwrap();
                    let got = se_vec[u_idx].unwrap();
                    let rel = (got - want).abs() / want;
                    assert!(
                        rel < 0.05,
                        "{case_id} {kind} {lbl}: got={got} want={want} rel={rel}"
                    );
                }
            }
        }
    }

    #[test]
    fn boundary_and_rank_one_collapse_detection_and_conditional_ses() {
        for (case_id, expect_flag, expect_collapsed_idx) in [
            ("fit_q1_boundary", "omega_collapse", 0_usize),
            ("fit_q2_diag_boundary", "omega_collapse", 1_usize),
            ("fit_q2_block_boundary", "omega_singular", 1_usize),
        ] {
            let case = load_pop_fit_case(case_id).unwrap();
            let expect_collapsed = vec![case.model.random_effects[expect_collapsed_idx].clone()];
            let (setup, mle) = fit_case_setup_and_mle(&case, 1e-5);
            let layout = setup.layout();
            let phi_hat = layout.phi(&mle);
            let counts = make_counts(&setup, &layout, &mle);
            let opts = ResolvedSaemOptions::resolve(
                Some(77_777),
                Some(&SaemOptions {
                    is_draws: Some(10_000),
                    is_proposal: Some("gaussian".to_string()),
                    ..Default::default()
                }),
                counts.m,
            )
            .unwrap();
            let mut rng = Rng::new(opts.seed);
            let is_out = evaluate_is(&setup, &mle, &opts, None, &mut rng).unwrap();
            let errs = louis_covariance(LouisCovarianceInput {
                setup: &setup,
                layout: &layout,
                params: &mle,
                phi_hat: &phi_hat,
                is_out: &is_out,
                counts: &counts,
                printed: "r",
                status: Status::Converged,
            });

            assert_eq!(
                errs.block.collapsed, expect_collapsed,
                "{case_id} collapsed={:?} flags={:?}",
                errs.block.collapsed, errs.block.flags
            );
            assert!(
                errs.block.flags.contains(&expect_flag.to_string()),
                "{case_id} flags={:?}",
                errs.block.flags
            );
            if case_id == "fit_q2_block_boundary" {
                assert!(
                    !errs.block.flags.contains(&"omega_collapse".to_string()),
                    "rank-1 block with positive diagonal must raise omega_singular, not omega_collapse"
                );
                // Near-boundary correlation (1 - rho^2 < 1e-4) must have SE = None.
                let rho_se = errs.correlations_by_kind.get("r").unwrap();
                assert_eq!(rho_se, &vec![None]);
            }
            assert!(
                errs.block.r.matrix.is_some(),
                "{case_id} r={:?}",
                errs.block.r
            );

            // Check conditional SEs for remaining free parameters against exact 256-bit oracle!
            // Note: on `fit_q2_block_boundary`, `standard_errors` in the oracle conditions out all
            // of `omega_full`, whereas Caladrius holds `L_11` while keeping `L_00` and `L_10` free;
            // `theta1`, `theta2` decouple identically and `xi.a` is compared against the same
            // Caladrius free block (which stays close to the oracle).
            let se_r = errs.by_kind.get("r").unwrap();
            let oracle_params: Vec<&str> = case.standard_errors["parameters"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect();
            let oracle_r = case.standard_errors["r"].as_array().unwrap();
            let labels = case.labels();
            for (o_idx, &lbl) in oracle_params.iter().enumerate() {
                let u_idx = labels.iter().position(|l| l == lbl).unwrap();
                let want = oracle_r[o_idx].as_f64().unwrap();
                let got = se_r[u_idx].unwrap_or_else(|| {
                    panic!("{case_id}: expected conditional SE for {lbl}, got None")
                });
                let rel = (got - want).abs() / want;
                let tol = if case_id == "fit_q2_block_boundary" && lbl == "xi.a" {
                    0.15
                } else {
                    0.05
                };
                assert!(
                    rel < tol,
                    "{case_id} {lbl}: got={got} want={want} rel={rel}"
                );
            }
        }
    }

    #[test]
    fn edge_cases_zero_free_non_spd_refusal_few_subjects_and_covariance_switching() {
        // 1. layout.len() == 0 (all parameters fixed) -> zero panics, empty matrices, SEs all None.
        let case = load_pop_fit_case("fit_q1_h38").unwrap();
        let (setup_base, mle_base) = fit_case_setup_and_mle(&case, 1e-5);
        let mut setup_fixed = setup_base.clone();
        setup_fixed.fixed_theta = vec!["theta1".to_string(), "theta2".to_string()];
        setup_fixed.fixed_omega = vec![true];
        setup_fixed.fixed_xi = vec![true];
        let layout_zero = setup_fixed.layout();
        assert_eq!(layout_zero.len(), 0);
        let opts_z = ResolvedSaemOptions::resolve(
            Some(1),
            Some(&SaemOptions {
                is_draws: Some(200),
                is_proposal: Some("gaussian".to_string()),
                ..Default::default()
            }),
            setup_fixed.subjects.len(),
        )
        .unwrap();
        let mut rng_z = Rng::new(1);
        let is_z = evaluate_is(&setup_fixed, &mle_base, &opts_z, None, &mut rng_z).unwrap();
        let counts_z = make_counts(&setup_fixed, &layout_zero, &mle_base);
        let errs_z = louis_covariance(LouisCovarianceInput {
            setup: &setup_fixed,
            layout: &layout_zero,
            params: &mle_base,
            phi_hat: &[],
            is_out: &is_z,
            counts: &counts_z,
            printed: "sandwich",
            status: Status::Converged,
        });
        assert!(errs_z.block.labels.is_empty());
        assert_eq!(errs_z.block.r.matrix, Some(Vec::new()));
        assert!(errs_z.block.r.nc.is_empty());
        assert!(errs_z.by_kind["sandwich"].iter().all(Option::is_none));

        // 2. Strict non-SPD refusal (`nc: ["singular"]`, SE None, zero hidden ridge):
        //    Construct an active subject with 2 identical-weight particles whose variance
        //    causes Louis `B - M` to have a strictly negative eigenvalue.
        let layout = setup_base.layout();
        let phi_hat = layout.phi(&mle_base);
        let counts = make_counts(&setup_base, &layout, &mle_base);
        // Far away from MLE with massive variance in particles -> M >> B -> indefinite R!
        let mut far_params = mle_base.clone();
        far_params.theta.insert("theta1".to_string(), 100.0);
        far_params.l.set(0, 0, 5.0);
        far_params.xi = vec![0.01];
        let far_phi = layout.phi(&far_params);
        let far_counts = make_counts(&setup_base, &layout, &far_params);
        let synth_subjects: Vec<SubjectIsOutput> = setup_base
            .subjects
            .iter()
            .map(|_| SubjectIsOutput {
                active: true,
                eta_hat: Some(vec![0.0]),
                newton_decrement: Some(0.0),
                linearisation: None,
                ofv: 0.0,
                weights: vec![0.5, 0.5],
                eta_flat: vec![-8.0, 8.0],
                q: 1,
            })
            .collect();
        let is_indef = IsOutput {
            subjects: synth_subjects,
            ebe_fallbacks: 0,
            summary: is_z.summary.clone(),
        };
        let errs_sing = louis_covariance(LouisCovarianceInput {
            setup: &setup_base,
            layout: &layout,
            params: &far_params,
            phi_hat: &far_phi,
            is_out: &is_indef,
            counts: &far_counts,
            printed: "sandwich",
            status: Status::Converged,
        });
        assert!(errs_sing.block.r.matrix.is_none());
        assert_eq!(errs_sing.block.r.nc, vec!["singular".to_string()]);
        assert!(errs_sing.block.sandwich.matrix.is_none());
        assert_eq!(errs_sing.block.sandwich.nc, vec!["singular".to_string()]);
        assert!(errs_sing.by_kind["r"].iter().all(Option::is_none));
        assert!(errs_sing.by_kind["sandwich"].iter().all(Option::is_none));

        // 3. m <= pf -> `s.nc == ["few_subjects"]`, `"few_subjects"` in flags, while `r` & `sandwich` stay valid.
        let mut setup_few = setup_base.clone();
        setup_few.subjects.truncate(4); // m = 4 == pf = 4 -> m <= pf!
        let layout_few = setup_few.layout();
        let counts_few = make_counts(&setup_few, &layout_few, &mle_base);
        let opts_few = ResolvedSaemOptions::resolve(
            Some(9_999),
            Some(&SaemOptions {
                is_draws: Some(2_000),
                is_proposal: Some("gaussian".to_string()),
                ..Default::default()
            }),
            4,
        )
        .unwrap();
        let mut rng_few = Rng::new(opts_few.seed);
        let is_few = evaluate_is(&setup_few, &mle_base, &opts_few, None, &mut rng_few).unwrap();
        let errs_few = louis_covariance(LouisCovarianceInput {
            setup: &setup_few,
            layout: &layout_few,
            params: &mle_base,
            phi_hat: &phi_hat,
            is_out: &is_few,
            counts: &counts_few,
            printed: "r",
            status: Status::Converged,
        });
        assert_eq!(errs_few.block.s.nc, vec!["few_subjects".to_string()]);
        assert!(errs_few.block.s.matrix.is_none());
        assert!(errs_few.block.flags.contains(&"few_subjects".to_string()));
        assert!(errs_few.block.r.matrix.is_some());
        assert!(errs_few.block.sandwich.matrix.is_some());

        // 4. `options.covariance` switching (`sandwich`, `r`, `s`): printed & rse switch cleanly
        //    while `by_kind` always contains all three.
        let opts_sw = ResolvedSaemOptions::resolve(
            Some(42),
            Some(&SaemOptions {
                is_draws: Some(2_000),
                is_proposal: Some("gaussian".to_string()),
                ..Default::default()
            }),
            counts.m,
        )
        .unwrap();
        let mut rng_sw = Rng::new(opts_sw.seed);
        let is_sw = evaluate_is(&setup_base, &mle_base, &opts_sw, None, &mut rng_sw).unwrap();
        let e_sand = louis_covariance(LouisCovarianceInput {
            setup: &setup_base,
            layout: &layout,
            params: &mle_base,
            phi_hat: &phi_hat,
            is_out: &is_sw,
            counts: &counts,
            printed: "sandwich",
            status: Status::Converged,
        });
        let e_r = louis_covariance(LouisCovarianceInput {
            setup: &setup_base,
            layout: &layout,
            params: &mle_base,
            phi_hat: &phi_hat,
            is_out: &is_sw,
            counts: &counts,
            printed: "r",
            status: Status::Converged,
        });
        let e_s = louis_covariance(LouisCovarianceInput {
            setup: &setup_base,
            layout: &layout,
            params: &mle_base,
            phi_hat: &phi_hat,
            is_out: &is_sw,
            counts: &counts,
            printed: "s",
            status: Status::Converged,
        });
        assert_eq!(e_sand.block.printed, "sandwich");
        assert_eq!(e_r.block.printed, "r");
        assert_eq!(e_s.block.printed, "s");
        assert_eq!(e_sand.by_kind, e_r.by_kind);
        assert_eq!(e_r.by_kind, e_s.by_kind);
        assert_ne!(e_r.block.rse, e_s.block.rse);
    }

    #[test]
    fn tlag_at_zero_with_negative_lower_bound_produces_finite_louis_covariance() {
        use caladrius_models::ModelId;

        use crate::Bounds;
        use crate::model::FitModel;

        let times = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0];
        let mut sim_rng = Rng::new(77_123);
        let mut subjects = Vec::new();
        for i in 0..10 {
            let eta_cl = 0.18 * sim_rng.next_normal();
            let eta_v = 0.14 * sim_rng.next_normal();
            let p_ind: BTreeMap<String, f64> = [
                ("cl".to_string(), 1.5 * caladrius_math::exp(eta_cl)),
                ("v".to_string(), 12.0 * caladrius_math::exp(eta_v)),
                ("ka".to_string(), 1.4),
                ("tlag".to_string(), 0.0),
            ]
            .into_iter()
            .collect();
            let pred = ModelId::Oral1Lag.predict(100.0, &p_ind, &times).unwrap();
            let y: Vec<Option<f64>> = pred
                .iter()
                .map(|&f| Some((f + 0.15 * sim_rng.next_normal()).max(0.05)))
                .collect();
            subjects.push(SubjectInput {
                id: format!("L{:02}", i + 1),
                dose: 100.0,
                time: times.to_vec(),
                y,
                duration: None,
            });
        }

        // Caller supplies an unphysical negative lower bound on `tlag` while SAEM clamps `tlag`
        // to `0.0`: `layout.on_bound` treats `tlag` as unbound, so `catalogue_hess_f` must use
        // forward FD from `0.0` into `(0, hi)` instead of returning `None` (`nc: ["non_finite"]`).
        let req = PopRequest {
            model: Some("pk1.oral_1_lag".to_string()),
            initial: [
                ("cl".to_string(), 1.5),
                ("v".to_string(), 12.0),
                ("ka".to_string(), 1.4),
                ("tlag".to_string(), 0.0),
            ]
            .into_iter()
            .collect(),
            random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
            omega: Some(vec![vec![0.04, 0.0], vec![0.0, 0.025]]),
            omega_shape: Some("diagonal".to_string()),
            error_model: Some("additive".to_string()),
            error_init: Some(vec![0.15]),
            bounds: BTreeMap::from([(
                "tlag".to_string(),
                Bounds {
                    lower: Some(-0.1),
                    upper: Some(0.5),
                },
            )]),
            subjects: Some(subjects.clone()),
            ..PopRequest::default()
        };
        let setup = Setup::new(&req).unwrap();
        let layout = setup.layout();
        let params = setup.start.clone();
        let phi_hat = layout.phi(&params);
        let tlag_idx = layout
            .coords
            .iter()
            .position(|c| matches!(c, crate::pop::phi::Coord::Theta { name, log: false } if name == "tlag"))
            .unwrap();
        assert!(
            !layout.on_bound(&phi_hat, tlag_idx),
            "negative lower bound leaves tlag == 0.0 unbound"
        );

        let opts = ResolvedSaemOptions::resolve(
            Some(901),
            Some(&SaemOptions {
                is_draws: Some(1_000),
                ..Default::default()
            }),
            setup.subjects.len(),
        )
        .unwrap();
        let mut rng = Rng::new(opts.seed);
        let is_out = evaluate_is(&setup, &params, &opts, None, &mut rng).unwrap();
        let counts = make_counts(&setup, &layout, &params);
        let errs = louis_covariance(LouisCovarianceInput {
            setup: &setup,
            layout: &layout,
            params: &params,
            phi_hat: &phi_hat,
            is_out: &is_out,
            counts: &counts,
            printed: "sandwich",
            status: Status::Converged,
        });
        assert!(
            errs.block.r.matrix.is_some(),
            "tlag == 0.0 with negative lower bound must produce finite Louis R, nc={:?}",
            errs.block.r.nc
        );
        assert!(errs.block.r.nc.is_empty(), "nc={:?}", errs.block.r.nc);
        let se_r = &errs.by_kind["r"];
        assert!(
            se_r.iter()
                .all(|v| v.is_some_and(|x| x.is_finite() && x > 0.0)),
            "all free parameters including tlag == 0.0 must have finite positive SEs: {se_r:?}"
        );

        // Also verify `prior_unbound.is_empty()` with explicit `whitened = [true, true]` skips
        // unused whitened REs cleanly and produces identical (R, g) to `whitened = [false, false]`.
        let mut req_no_prior = req;
        req_no_prior.initial.remove("cl");
        req_no_prior.initial.remove("v");
        req_no_prior.fixed = [
            ("cl".to_string(), 1.5),
            ("v".to_string(), 12.0),
            ("omega.cl".to_string(), 0.04),
            ("omega.v".to_string(), 0.025),
        ]
        .into_iter()
        .collect();
        let setup_np = Setup::new(&req_no_prior).unwrap();
        let layout_np = setup_np.layout();
        let unbound_np: Vec<usize> = (0..layout_np.len()).collect();
        let (r_f, g_f) = compute_louis_r_and_g_with_partition(
            &setup_np,
            &layout_np,
            &setup_np.start,
            &unbound_np,
            &is_out,
            &[false, false],
        )
        .unwrap();
        let (r_w, g_w) = compute_louis_r_and_g_with_partition(
            &setup_np,
            &layout_np,
            &setup_np.start,
            &unbound_np,
            &is_out,
            &[true, true],
        )
        .unwrap();
        for a in 0..r_f.rows() {
            for b in 0..r_f.cols() {
                assert_eq!(r_f.at(a, b).to_bits(), r_w.at(a, b).to_bits());
            }
        }
        assert_eq!(g_f, g_w);
    }
}
