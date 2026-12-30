//! Stochastic Approximation (SA) sufficient statistics and Maximization (M-step) for SAEM
//! (Delyon, Lavielle & Moulines 1999; Kuhn & Lavielle 2005).
//!
//! Handles:
//! - Exact exponential-family sufficient statistics (`s1`, `S2`, `s3`) for catalogue models with
//!   log-normal IIV (`mu`, `Omega` diagonal or block) and 1-parameter variance-scale error models
//!   (`additive`, `proportional`).
//! - Exact box-constrained / fixed `mu` QP via primal active-set Cholesky solver in residual
//!   coordinates under block `Omega`.
//! - Exact Gaussian exponential-family sufficient statistics via per-chain orthogonal Pythagorean
//!   decomposition and analytical closed-form 2×2 box QP for `Structure::IdentityLinear`
//!   (`POP-MOD-05`) with `additive` error.
//! - Dedicated non-IIV structural parameter M-step: box-projected BFGS in `K1` and zero-Jensen-bias
//!   box-constrained QP Fisher-scoring Robbins–Monro in `K2`.
//! - Dedicated `combined` (variance-scale `[A, B]`) and `combined_sd` (SD-scale `[a, b]`) M-step
//!   using exact unified log-likelihood score and expected Fisher information via
//!   `ErrorModel::dln_sigma_dxi`, supporting exact `0.0` on one boundary component whenever
//!   `min sigma_ij > 0`.
//! - Optional `K1 / 2` simulated annealing (`TAU_SA = 0.95`) on variances and strict
//!   `dense::cholesky` SPD protection for `Omega`.

use std::collections::BTreeMap;

use crate::ErrorModel;
use crate::arith::{powi, sq};
use crate::linalg::{self, Mat};
use crate::model::FitModel;
use crate::pop::data::Subject;
use crate::pop::dense;
use crate::pop::phi::{self, Params};
use crate::pop::saem::clamp_box;
use crate::pop::saem::mcmc::{CenteredSlot, centered_slots};
use crate::pop::saem::options::SaemPhase;
use crate::pop::structure::Structure;
use crate::pop::{PopError, Setup, invalid};

/// Simulated annealing retention factor applied during `1 <= k <= K1 / 2` only.
pub(crate) const TAU_SA: f64 = 0.95;

/// Minimal variance floor for variance-scale error parameters (`additive`, `proportional`,
/// or degenerate `combined` when both components would vanish).
const XI_VAR_FLOOR: f64 = 1e-24;

/// Minimal SD floor for degenerate `combined_sd` when both components would vanish.
const XI_SD_FLOOR: f64 = 1e-12;

/// Maximum BFGS iterations per `K1` M-step for non-IIV structural parameters.
const NO_IIV_K1_MAX_ITERS: usize = 5;

/// Maximum active-set Fisher-scoring iterations per `K1` M-step for `combined` / `combined_sd`.
const XI_K1_MAX_ITERS: usize = 80;

/// Step-level schedule context passed into [`sa_and_m_step`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct SaStepConfig {
    pub gamma: f64,
    pub phase: SaemPhase,
    pub annealing_active: bool,
}

/// Persistent Stochastic Approximation sufficient statistics and Fisher-information accumulators.
#[derive(Debug, Clone)]
pub(crate) struct SaState {
    has_stats: bool,
    /// SA mean of centered particles `phi` (length `q`).
    pub s1: Vec<f64>,
    /// SA second moment of centered particles `phi`, `q × q`.
    pub s2: Mat,
    /// SA residual variance statistic for `Additive` / `Proportional` (variance scale).
    pub s3: f64,
    /// Centered parameterization mapping for each random effect `0..q`.
    slots: Vec<CenteredSlot>,
    /// Whether `IdentityLinear`'s `theta1` is centered into a random effect (`z_r == 0`).
    centered_t1: bool,
    /// Whether `IdentityLinear`'s `theta2` is centered into a random effect (`z_r == 1`).
    centered_t2: bool,
    /// Active observation count for `IdentityLinear` (constant across iterations).
    n_obs_lin: f64,
    /// Centered time mean `t_bar` for `IdentityLinear` (constant across iterations).
    t_bar: f64,
    /// Centered time sum of squares `sum_{i,j} (t_{ij} - t_bar)^2` for `IdentityLinear`.
    s_tt: f64,
    /// Whether the centered time design for `IdentityLinear` is numerically non-singular.
    lin_non_singular: bool,
    /// `K1`-anchored reference intercept mean `a_ref` (strictly frozen throughout `K2`).
    a_ref: f64,
    /// `K1`-anchored reference slope `b_ref` (strictly frozen throughout `K2`).
    b_ref: f64,
    /// SA-blended orthogonal residual sum of squares `SA(mean_c ssr_{perp,c}) >= 0`.
    s_perp: f64,
    /// SA-blended first moment of shifted chain means `SA(mean_c (alpha_c - a_ref))`.
    s_a1: f64,
    /// SA-blended second moment of shifted chain means `SA(mean_c (alpha_c - a_ref)^2)`.
    s_a2: f64,
    /// SA-blended first moment of shifted chain slopes `SA(mean_c (beta_c - b_ref))`.
    s_b1: f64,
    /// SA-blended second moment of shifted chain slopes `SA(mean_c (beta_c - b_ref)^2)`.
    s_b2: f64,
    /// Initial diagonal variances of `Omega`, used to set minimal SPD floor `eps_omega`.
    omega0_diag: Vec<f64>,
    /// Free non-IIV structural parameter names in deterministic `BTreeMap` order.
    no_iiv_names: Vec<String>,
    /// SA-smoothed expected Fisher matrix for free non-IIV parameters (`d × d`).
    pub h_no_iiv: Mat,
    has_h_no_iiv: bool,
    /// SA-smoothed expected Fisher matrix for `Combined` / `CombinedSd` (`2 × 2`).
    pub h_xi: Mat,
    has_h_xi: bool,
}

impl SaState {
    /// Initializes empty sufficient statistics and precomputes constant design terms from `setup`.
    pub(crate) fn new(setup: &Setup) -> Self {
        let q = setup.random_effects.len();
        let omega0 = setup.start.omega();
        let omega0_diag: Vec<f64> = (0..q).map(|r| omega0.at(r, r)).collect();
        let slots = centered_slots(setup);
        let centered_t1 = slots
            .iter()
            .any(|s| matches!(s, CenteredSlot::LinearTheta("theta1")));
        let centered_t2 = slots
            .iter()
            .any(|s| matches!(s, CenteredSlot::LinearTheta("theta2")));

        let mut n_obs_lin = 0.0;
        let mut t_bar = 0.0;
        let mut s_tt = 0.0;
        let mut lin_non_singular = false;
        if matches!(setup.structure, Structure::IdentityLinear { .. }) {
            let mut n_obs_u = 0_usize;
            let mut t0: Option<f64> = None;
            let mut sum_dt0 = 0.0;
            for s in &setup.subjects {
                if s.y.is_empty() {
                    continue;
                }
                for (&t, _) in s.times.iter().zip(&s.y) {
                    let tb = *t0.get_or_insert(t);
                    sum_dt0 += t - tb;
                    n_obs_u += 1;
                }
            }
            n_obs_lin = n_obs_u as f64;
            if n_obs_u > 0 {
                if let Some(tb) = t0 {
                    t_bar = tb + sum_dt0 / n_obs_lin;
                }
                for s in &setup.subjects {
                    if s.y.is_empty() {
                        continue;
                    }
                    for (&t, _) in s.times.iter().zip(&s.y) {
                        s_tt += sq(t - t_bar);
                    }
                }
                let t_bar_sq = t_bar * t_bar;
                lin_non_singular = n_obs_lin > 0.0
                    && s_tt.is_finite()
                    && t_bar.is_finite()
                    && t_bar_sq.is_finite()
                    && s_tt > (1e-24 * n_obs_lin * t_bar_sq).max(f64::MIN_POSITIVE);
            }
        }

        let no_iiv_names: Vec<String> = match setup.structure {
            Structure::Catalogue(_) => setup
                .start
                .theta
                .keys()
                .filter(|name| {
                    !setup.fixed_theta.contains(name) && !setup.random_effects.contains(name)
                })
                .cloned()
                .collect(),
            Structure::IdentityLinear { .. } => {
                if setup.error_model == ErrorModel::Additive {
                    Vec::new()
                } else {
                    setup
                        .start
                        .theta
                        .keys()
                        .filter(|name| {
                            !setup.fixed_theta.contains(name)
                                && !(centered_t1 && name.as_str() == "theta1")
                                && !(centered_t2 && name.as_str() == "theta2")
                        })
                        .cloned()
                        .collect()
                }
            }
        };

        let d = no_iiv_names.len();
        Self {
            has_stats: false,
            s1: vec![0.0; q],
            s2: Mat::zeros(q, q),
            s3: 0.0,
            slots,
            centered_t1,
            centered_t2,
            n_obs_lin,
            t_bar,
            s_tt,
            lin_non_singular,
            a_ref: 0.0,
            b_ref: 0.0,
            s_perp: 0.0,
            s_a1: 0.0,
            s_a2: 0.0,
            s_b1: 0.0,
            s_b2: 0.0,
            omega0_diag,
            no_iiv_names,
            h_no_iiv: Mat::zeros(d, d),
            has_h_no_iiv: false,
            h_xi: Mat::zeros(2, 2),
            has_h_xi: false,
        }
    }
}

/// Evaluates `y_hat` for subject `s` at a fixed centered MCMC particle `phi` without depending on
/// updated `mu`:
/// - `Structure::Catalogue`: `P_re = exp(phi)` while non-IIV parameters come from `theta` and any
///   per-subject `s.duration` is merged as `"dur"`.
/// - `Structure::IdentityLinear`: centered `theta1`/`theta2` are absorbed into `phi`, while any
///   uncentered `theta1`/`theta2` are read from `theta`.
pub(super) fn predict_particle(
    setup: &Setup,
    theta: &BTreeMap<String, f64>,
    s: &Subject,
    particle: &[f64],
) -> Option<Vec<f64>> {
    if particle.len() != setup.random_effects.len() || !particle.iter().all(|x| x.is_finite()) {
        return None;
    }
    match &setup.structure {
        Structure::Catalogue(model) => {
            let mut p = if s.duration.is_some() {
                crate::pop::subject_theta(theta, s).ok()?
            } else {
                theta.clone()
            };
            for (name, &phi_r) in setup.random_effects.iter().zip(particle) {
                let ind = caladrius_math::exp(phi_r);
                if !(ind.is_finite() && ind > 0.0) {
                    return None;
                }
                let slot = p.get_mut(name)?;
                *slot = ind;
            }
            let pred = model.predict(s.dose, &p, &s.times).ok()?;
            pred.iter().all(|x| x.is_finite()).then_some(pred)
        }
        Structure::IdentityLinear { z_powers } => {
            let slots = centered_slots(setup);
            let centered_t1 = slots
                .iter()
                .any(|sl| matches!(sl, CenteredSlot::LinearTheta("theta1")));
            let centered_t2 = slots
                .iter()
                .any(|sl| matches!(sl, CenteredSlot::LinearTheta("theta2")));
            let t1 = if centered_t1 {
                0.0
            } else {
                theta.get("theta1").copied()?
            };
            let t2 = if centered_t2 {
                0.0
            } else {
                theta.get("theta2").copied()?
            };
            let pred: Vec<f64> = s
                .times
                .iter()
                .map(|&t| {
                    t1 + t2 * t
                        + z_powers
                            .iter()
                            .zip(particle)
                            .map(|(&zp, &p_r)| powi(t, zp) * p_r)
                            .sum::<f64>()
                })
                .collect();
            pred.iter().all(|x| x.is_finite()).then_some(pred)
        }
    }
}

/// Performs one combined Stochastic Approximation (SA) update and Maximization (M-step), mutating
/// `params` and `sa` in place while enforcing `fixed`, `bounds`, `omega_shape`, optional `K1 / 2`
/// simulated annealing, and strict `dense::cholesky` SPD on `Omega`.
pub(crate) fn sa_and_m_step(
    setup: &Setup,
    particles: &[Vec<Vec<f64>>],
    params: &mut Params,
    sa: &mut SaState,
    step: SaStepConfig,
) -> Result<(), PopError> {
    if !(step.gamma.is_finite() && step.gamma > 0.0 && step.gamma <= 1.0) {
        return Err(invalid("saem.gamma", "step size must be in (0, 1]"));
    }
    let n_chains = particles.len();
    if n_chains == 0 {
        return Err(invalid("saem.n_chains", "at least one chain is required"));
    }
    let q = setup.random_effects.len();
    let m_used = setup.subjects.iter().filter(|s| !s.y.is_empty()).count();
    let n_obs = setup.n_observations();
    if m_used == 0 || n_obs == 0 {
        return Err(invalid(
            "subjects",
            "no active observations for SAEM M-step",
        ));
    }
    validate_particles(setup, particles, q)?;

    let initialized = sa.has_stats;

    // Step 1: Exponential-family sufficient statistics s1 and S2.
    update_phi_sufficient_stats(setup, particles, sa, step.gamma, initialized, m_used);

    // Save previous Omega and Cholesky factor L before updating Omega.
    let prev_omega = params.omega();
    let prev_l = params.l.clone();

    // Step 2: Unified M-step for centered prior mean `mu` (Catalogue LogTheta & IdentityLinear LinearTheta).
    let mu = update_mu(setup, params, sa, &prev_l)?;

    // Step 3: M-step for Omega (diagonal or block, with fixed_omega, K1/2 annealing, SPD guard).
    update_omega(setup, params, sa, &mu, &prev_omega, step)?;

    // Step 4: Fast exact Gaussian exponential-family branch for IdentityLinear + Additive.
    if let Structure::IdentityLinear { z_powers } = &setup.structure {
        if setup.error_model == ErrorModel::Additive {
            update_identity_linear_additive(setup, z_powers, particles, params, sa, step)?;
            sa.has_stats = true;
            return Ok(());
        }
    }

    // Step 5: Dedicated M-step for free non-IIV structural parameters (fixed centered particles).
    if !sa.no_iiv_names.is_empty() {
        update_no_iiv(setup, particles, params, sa, step)?;
    }

    // Step 6: Residual error M-step (Additive, Proportional, Combined, CombinedSd).
    update_error_params(setup, particles, params, sa, step, initialized)?;

    sa.has_stats = true;
    Ok(())
}

fn sa_blend(prev: f64, curr: f64, gamma: f64, initialized: bool) -> f64 {
    if !initialized || gamma >= 1.0 {
        curr
    } else {
        (1.0 - gamma) * prev + gamma * curr
    }
}

fn validate_particles(
    setup: &Setup,
    particles: &[Vec<Vec<f64>>],
    q: usize,
) -> Result<(), PopError> {
    let n_subj = setup.subjects.len();
    for chain in particles {
        if chain.len() != n_subj {
            return Err(invalid("saem", "MCMC chain subject count mismatch"));
        }
        for (p, s) in chain.iter().zip(&setup.subjects) {
            if s.y.is_empty() {
                continue;
            }
            if p.len() != q || !p.iter().all(|x| x.is_finite()) {
                return Err(invalid("saem", "non-finite or mis-sized MCMC particle"));
            }
        }
    }
    Ok(())
}

fn update_phi_sufficient_stats(
    setup: &Setup,
    particles: &[Vec<Vec<f64>>],
    sa: &mut SaState,
    gamma: f64,
    initialized: bool,
    m_used: usize,
) {
    let q = setup.random_effects.len();
    let denom = (m_used as f64) * (particles.len() as f64);

    let mut s1_curr = vec![0.0; q];
    let mut s2_curr = Mat::zeros(q, q);
    for chain in particles {
        for (phi_i, s) in chain.iter().zip(&setup.subjects) {
            if s.y.is_empty() {
                continue;
            }
            for r in 0..q {
                let pr = phi::at(phi_i, r);
                if let Some(slot) = s1_curr.get_mut(r) {
                    *slot += pr;
                }
                for c in 0..=r {
                    let pc = phi::at(phi_i, c);
                    s2_curr.set(r, c, s2_curr.at(r, c) + pr * pc);
                }
            }
        }
    }

    for r in 0..q {
        let next_s1 = sa_blend(
            phi::at(&sa.s1, r),
            phi::at(&s1_curr, r) / denom,
            gamma,
            initialized,
        );
        phi::put(&mut sa.s1, r, next_s1);
        for c in 0..=r {
            let next_s2 = sa_blend(sa.s2.at(r, c), s2_curr.at(r, c) / denom, gamma, initialized);
            sa.s2.set(r, c, next_s2);
            sa.s2.set(c, r, next_s2);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BoundState {
    Fixed,
    Lower,
    Upper,
    Free,
}

/// Primal active-set Cholesky solver for the strictly convex box-constrained QP:
/// `min_{delta} 0.5 * delta^T P delta`, with `P = L^{-T} L^{-1}`, subject to fixed coordinates
/// pinned at `delta_fixed[r]` and non-fixed coordinates in `[d_lo[r], d_hi[r]]`.
fn solve_box_qp_active_set(
    prev_l: &Mat,
    prec: &Mat,
    d_lo: &[f64],
    d_hi: &[f64],
    is_fixed: &[bool],
    delta_fixed: &[f64],
) -> (Vec<f64>, Vec<BoundState>) {
    let q = prec.rows();
    let mut delta = vec![0.0; q];
    let mut states = vec![BoundState::Free; q];

    for r in 0..q {
        let fixed = is_fixed.get(r).copied().unwrap_or(false);
        let lo = phi::at(d_lo, r);
        let hi = phi::at(d_hi, r);
        if fixed {
            phi::put(&mut delta, r, phi::at(delta_fixed, r));
            if let Some(st) = states.get_mut(r) {
                *st = BoundState::Fixed;
            }
        } else if lo.is_finite() && hi.is_finite() && lo >= hi {
            phi::put(&mut delta, r, lo);
            if let Some(st) = states.get_mut(r) {
                *st = BoundState::Fixed;
            }
        } else {
            let d0 = clamp_box(0.0, lo, hi);
            phi::put(&mut delta, r, d0);
            let st = if lo.is_finite() && d0 <= lo {
                BoundState::Lower
            } else if hi.is_finite() && d0 >= hi {
                BoundState::Upper
            } else {
                BoundState::Free
            };
            if let Some(slot) = states.get_mut(r) {
                *slot = st;
            }
        }
    }

    let max_iters = 8 * q + 32;
    let mut last_dropped: Option<usize> = None;

    for _iter in 0..max_iters {
        let free_idx: Vec<usize> = (0..q)
            .filter(|&r| states.get(r).copied() == Some(BoundState::Free))
            .collect();

        if !free_idx.is_empty() {
            let nf = free_idx.len();
            let mut p_ff = Mat::zeros(nf, nf);
            let mut rhs = Vec::with_capacity(nf);
            for (ia, &r) in free_idx.iter().enumerate() {
                for (ib, &c) in free_idx.iter().enumerate() {
                    p_ff.set(ia, ib, prec.at(r, c));
                }
                let mut b_r = 0.0;
                for s in 0..q {
                    if states.get(s).copied() != Some(BoundState::Free) {
                        b_r -= prec.at(r, s) * phi::at(&delta, s);
                    }
                }
                rhs.push(b_r);
            }

            let (l_ff_opt, mut x_f) = if let Some(l_ff) = dense::cholesky(&p_ff) {
                let sol = dense::solve(&l_ff, &rhs);
                if sol.iter().all(|v| v.is_finite()) {
                    (Some(l_ff), sol)
                } else if let Some(sol_d) = solve_damped_spd(&p_ff, &rhs) {
                    (None, sol_d)
                } else {
                    break;
                }
            } else if let Some(sol_d) = solve_damped_spd(&p_ff, &rhs) {
                (None, sol_d)
            } else {
                break;
            };

            // Iterative refinement using the un-squared triangular gradient `g = L^{-T} L^{-1} delta`
            // and exact cancellation-free objective `||L^{-1} delta||_2^2`.
            if let Some(ref l_ff) = l_ff_opt {
                for _ in 0..2 {
                    let mut trial = delta.clone();
                    for (loc, &r) in free_idx.iter().enumerate() {
                        phi::put(&mut trial, r, phi::at(&x_f, loc));
                    }
                    let g_trial = dense::solve(prev_l, &trial);
                    if !g_trial.iter().all(|v| v.is_finite()) {
                        break;
                    }
                    let res_f: Vec<f64> = free_idx.iter().map(|&r| -phi::at(&g_trial, r)).collect();
                    let corr = dense::solve(l_ff, &res_f);
                    if !corr.iter().all(|v| v.is_finite()) {
                        break;
                    }
                    let mut next_x = x_f.clone();
                    let mut max_c = 0.0_f64;
                    let mut max_x = 0.0_f64;
                    for loc in 0..nf {
                        let c = phi::at(&corr, loc);
                        let xv = phi::at(&x_f, loc) + c;
                        phi::put(&mut next_x, loc, xv);
                        max_c = max_c.max(c.abs());
                        max_x = max_x.max(xv.abs());
                    }
                    let mut next_trial = delta.clone();
                    for (loc, &r) in free_idx.iter().enumerate() {
                        phi::put(&mut next_trial, r, phi::at(&next_x, loc));
                    }
                    let obj_old: f64 = dense::forward(prev_l, &trial).iter().map(|&w| w * w).sum();
                    let obj_new: f64 = dense::forward(prev_l, &next_trial)
                        .iter()
                        .map(|&w| w * w)
                        .sum();
                    if obj_new.is_finite() && obj_new <= obj_old {
                        x_f = next_x;
                        if max_c <= 1e-15 * max_x {
                            break;
                        }
                    } else {
                        break;
                    }
                }
            }

            // Feasibility check along `d = x_f - delta_f` with Bland's rule (smallest index on tie).
            let mut blocking: Option<(f64, usize, BoundState)> = None;
            for (loc, &r) in free_idx.iter().enumerate() {
                let xr = phi::at(&x_f, loc);
                let cur = phi::at(&delta, r);
                let dr = xr - cur;
                let lo = phi::at(d_lo, r);
                let hi = phi::at(d_hi, r);
                let cand = if lo.is_finite() && xr < lo {
                    let a = if dr < 0.0 {
                        clamp_box((lo - cur) / dr, 0.0, 1.0)
                    } else {
                        0.0
                    };
                    Some((a, r, BoundState::Lower))
                } else if hi.is_finite() && xr > hi {
                    let a = if dr > 0.0 {
                        clamp_box((hi - cur) / dr, 0.0, 1.0)
                    } else {
                        0.0
                    };
                    Some((a, r, BoundState::Upper))
                } else {
                    None
                };
                if let Some((a, idx, st)) = cand {
                    let replace = match blocking {
                        None => true,
                        Some((best_a, _, _)) => a < best_a,
                    };
                    if replace {
                        blocking = Some((a, idx, st));
                    }
                }
            }

            if let Some((alpha, block_r, block_st)) = blocking {
                if alpha == 0.0 && last_dropped == Some(block_r) {
                    if let Some(slot) = states.get_mut(block_r) {
                        *slot = block_st;
                    }
                    break;
                }
                for (loc, &r) in free_idx.iter().enumerate() {
                    if r == block_r {
                        let bound_val = match block_st {
                            BoundState::Lower => phi::at(d_lo, r),
                            BoundState::Upper => phi::at(d_hi, r),
                            BoundState::Fixed | BoundState::Free => phi::at(&delta, r),
                        };
                        phi::put(&mut delta, r, bound_val);
                        if let Some(slot) = states.get_mut(r) {
                            *slot = block_st;
                        }
                    } else {
                        let cur = phi::at(&delta, r);
                        let next = clamp_box(
                            cur + alpha * (phi::at(&x_f, loc) - cur),
                            phi::at(d_lo, r),
                            phi::at(d_hi, r),
                        );
                        phi::put(&mut delta, r, next);
                    }
                }
                last_dropped = None;
                continue;
            }

            // Subproblem minimizer is feasible on all free coordinates.
            for (loc, &r) in free_idx.iter().enumerate() {
                phi::put(
                    &mut delta,
                    r,
                    clamp_box(phi::at(&x_f, loc), phi::at(d_lo, r), phi::at(d_hi, r)),
                );
            }
        }

        // KKT multiplier check on active non-fixed bounds using exact triangular `g = L^{-T} L^{-1} delta`.
        let g_tri = dense::solve(prev_l, &delta);
        let g: Vec<f64> = if g_tri.iter().all(|v| v.is_finite()) {
            g_tri
        } else {
            (0..q)
                .map(|r| (0..q).map(|s| prec.at(r, s) * phi::at(&delta, s)).sum())
                .collect()
        };

        let mut drop_cand: Option<(f64, usize)> = None;
        for r in 0..q {
            let st = states.get(r).copied().unwrap_or(BoundState::Fixed);
            let violation = match st {
                BoundState::Lower => -phi::at(&g, r),
                BoundState::Upper => phi::at(&g, r),
                BoundState::Fixed | BoundState::Free => continue,
            };
            let mut row_scale = 0.0_f64;
            for s in 0..q {
                row_scale += prec.at(r, s).abs() * phi::at(&delta, s).abs();
            }
            let tol = 1e-12 * row_scale;
            if violation.is_finite() && violation > tol {
                let p_rr = prec.at(r, r);
                let norm_viol = if p_rr.is_finite() && p_rr > 0.0 {
                    violation / caladrius_math::sqrt(p_rr)
                } else {
                    violation
                };
                let replace = match drop_cand {
                    None => true,
                    Some((best_v, _)) => norm_viol > best_v,
                };
                if replace {
                    drop_cand = Some((norm_viol, r));
                }
            }
        }

        if let Some((_, drop_r)) = drop_cand {
            if let Some(slot) = states.get_mut(drop_r) {
                *slot = BoundState::Free;
            }
            last_dropped = Some(drop_r);
        } else {
            break;
        }
    }

    (delta, states)
}

/// Exact M-step for centered prior means `mu` across both `Catalogue` (`LogTheta`) and
/// `IdentityLinear` (`LinearTheta` / `ZeroMean`):
/// - Diagonal `Omega`: exact per-coordinate box clamp.
/// - Block `Omega`: exact unconstrained `s1` when feasible and no slot is fixed, otherwise
///   exact primal active-set Cholesky QP solver on `0.5 * delta^T P delta` (`delta = mu - s1`,
///   `P = L^{-T} L^{-1}`).
fn update_mu(
    setup: &Setup,
    params: &mut Params,
    sa: &SaState,
    prev_l: &Mat,
) -> Result<Vec<f64>, PopError> {
    let q = sa.slots.len();
    let mut is_fixed = Vec::with_capacity(q);
    let mut mu_cur = Vec::with_capacity(q);
    let mut lo_nat = Vec::with_capacity(q);
    let mut hi_nat = Vec::with_capacity(q);
    let mut lo_mu = Vec::with_capacity(q);
    let mut hi_mu = Vec::with_capacity(q);

    for slot in &sa.slots {
        match slot {
            CenteredSlot::LogTheta(name) => {
                let fixed = setup.fixed_theta.contains(name);
                let t_cur =
                    params.theta.get(name).copied().ok_or_else(|| {
                        invalid("initial", format!("missing typical value `{name}`"))
                    })?;
                if !(t_cur.is_finite() && t_cur > 0.0) {
                    return Err(invalid(
                        "initial",
                        format!("typical value `{name}` must be finite and positive"),
                    ));
                }
                let (lnat, hnat) = setup
                    .bounds
                    .get(name)
                    .copied()
                    .unwrap_or((f64::NEG_INFINITY, f64::INFINITY));
                let llog = if lnat > 0.0 {
                    caladrius_math::log(lnat)
                } else {
                    f64::NEG_INFINITY
                };
                let hlog = if hnat.is_finite() && hnat > 0.0 {
                    caladrius_math::log(hnat)
                } else if hnat <= 0.0 {
                    f64::NEG_INFINITY
                } else {
                    f64::INFINITY
                };
                is_fixed.push(fixed);
                mu_cur.push(caladrius_math::log(t_cur));
                lo_nat.push(lnat);
                hi_nat.push(hnat);
                lo_mu.push(llog);
                hi_mu.push(hlog);
            }
            CenteredSlot::LinearTheta(name) => {
                let fixed = setup.fixed_theta.iter().any(|k| k == name);
                let t_cur =
                    params.theta.get(*name).copied().ok_or_else(|| {
                        invalid("initial", format!("missing typical value `{name}`"))
                    })?;
                if !t_cur.is_finite() {
                    return Err(invalid(
                        "initial",
                        format!("typical value `{name}` must be finite"),
                    ));
                }
                let (lnat, hnat) = setup
                    .bounds
                    .get(*name)
                    .copied()
                    .unwrap_or((f64::NEG_INFINITY, f64::INFINITY));
                is_fixed.push(fixed);
                mu_cur.push(t_cur);
                lo_nat.push(lnat);
                hi_nat.push(hnat);
                lo_mu.push(lnat);
                hi_mu.push(hnat);
            }
            CenteredSlot::ZeroMean => {
                is_fixed.push(true);
                mu_cur.push(0.0);
                lo_nat.push(0.0);
                hi_nat.push(0.0);
                lo_mu.push(0.0);
                hi_mu.push(0.0);
            }
        }
    }

    let any_fixed = is_fixed.iter().any(|&f| f);
    let all_s1_feasible = (0..q).all(|r| {
        let v = phi::at(&sa.s1, r);
        v >= phi::at(&lo_mu, r) && v <= phi::at(&hi_mu, r)
    });

    let mut mu_new: Vec<f64> = if !setup.block {
        (0..q)
            .map(|r| {
                if is_fixed.get(r).copied().unwrap_or(false) {
                    phi::at(&mu_cur, r)
                } else {
                    clamp_box(phi::at(&sa.s1, r), phi::at(&lo_mu, r), phi::at(&hi_mu, r))
                }
            })
            .collect()
    } else if !any_fixed && all_s1_feasible {
        sa.s1.clone()
    } else {
        // Precision matrix P = L^{-T} L^{-1}.
        let prev_l_inv = dense::lower_inverse(prev_l);
        let mut prec = Mat::zeros(q, q);
        for i in 0..q {
            for j in 0..=i {
                let mut sum = 0.0;
                for t in i..q {
                    sum += prev_l_inv.at(t, i) * prev_l_inv.at(t, j);
                }
                prec.set(i, j, sum);
                prec.set(j, i, sum);
            }
        }
        let d_lo: Vec<f64> = (0..q)
            .map(|r| phi::at(&lo_mu, r) - phi::at(&sa.s1, r))
            .collect();
        let d_hi: Vec<f64> = (0..q)
            .map(|r| phi::at(&hi_mu, r) - phi::at(&sa.s1, r))
            .collect();
        let delta_fixed: Vec<f64> = (0..q)
            .map(|r| phi::at(&mu_cur, r) - phi::at(&sa.s1, r))
            .collect();

        let (delta, states) =
            solve_box_qp_active_set(prev_l, &prec, &d_lo, &d_hi, &is_fixed, &delta_fixed);

        (0..q)
            .map(|r| {
                let lmu = phi::at(&lo_mu, r);
                let hmu = phi::at(&hi_mu, r);
                if is_fixed.get(r).copied().unwrap_or(false) {
                    phi::at(&mu_cur, r)
                } else if lmu.is_finite()
                    && ((hmu.is_finite() && lmu >= hmu)
                        || states.get(r).copied() == Some(BoundState::Lower)
                        || phi::at(&delta, r) <= phi::at(&d_lo, r))
                {
                    lmu
                } else if hmu.is_finite()
                    && (states.get(r).copied() == Some(BoundState::Upper)
                        || phi::at(&delta, r) >= phi::at(&d_hi, r))
                {
                    hmu
                } else {
                    clamp_box(phi::at(&sa.s1, r) + phi::at(&delta, r), lmu, hmu)
                }
            })
            .collect()
    };

    // Write back free typical values (fixed values are never touched so they stay bit-identical).
    // For log-scale typical values hitting a finite positive bound, snap directly to the exact
    // natural bound so `exp(log(bound))` 1-ULP inward rounding never causes `layout.on_bound` to
    // miss an active bound; keep `mu_new[r]` strictly synchronized for `update_omega`.
    for (r, slot) in sa.slots.iter().enumerate() {
        if is_fixed.get(r).copied().unwrap_or(false) {
            continue;
        }
        match slot {
            CenteredSlot::LogTheta(name) => {
                let mu_r = phi::at(&mu_new, r);
                let lnat = phi::at(&lo_nat, r);
                let hnat = phi::at(&hi_nat, r);
                let lmu = phi::at(&lo_mu, r);
                let hmu = phi::at(&hi_mu, r);
                let applied = if lnat.is_finite() && lnat > 0.0 && mu_r <= lmu {
                    Some((lnat, lmu))
                } else if hnat.is_finite() && hnat > 0.0 && mu_r >= hmu {
                    Some((hnat, hmu))
                } else {
                    let val = caladrius_math::exp(mu_r);
                    if val.is_finite() && val > 0.0 {
                        let clamped = clamp_box(val, lnat, hnat);
                        if clamped.is_finite() && clamped > 0.0 {
                            let mu_eff = if clamped.to_bits() == val.to_bits() {
                                mu_r
                            } else {
                                caladrius_math::log(clamped)
                            };
                            Some((clamped, mu_eff))
                        } else {
                            Some((val, mu_r))
                        }
                    } else {
                        None
                    }
                };
                if let Some((theta_val, mu_applied)) = applied {
                    if let Some(target) = params.theta.get_mut(name) {
                        *target = theta_val;
                    }
                    phi::put(&mut mu_new, r, mu_applied);
                } else {
                    phi::put(&mut mu_new, r, phi::at(&mu_cur, r));
                }
            }
            CenteredSlot::LinearTheta(name) => {
                let val = phi::at(&mu_new, r);
                if val.is_finite() {
                    if let Some(target) = params.theta.get_mut(*name) {
                        *target = val;
                    }
                } else {
                    phi::put(&mut mu_new, r, phi::at(&mu_cur, r));
                }
            }
            CenteredSlot::ZeroMean => {}
        }
    }

    Ok(mu_new)
}

/// Exact M-step for `Omega` (`diagonal` or `block`), respecting `fixed_omega` and `omega_held`,
/// applying optional `K1 / 2` simulated annealing (`TAU_SA = 0.95`), and enforcing strict
/// `dense::cholesky` positive definiteness.
fn update_omega(
    setup: &Setup,
    params: &mut Params,
    sa: &SaState,
    mu: &[f64],
    prev_omega: &Mat,
    step: SaStepConfig,
) -> Result<(), PopError> {
    let q = setup.random_effects.len();

    // Fixed block Omega: leave `params.l` and `params.omega_held` completely untouched.
    if setup.block && setup.fixed_omega.iter().any(|&f| f) {
        return Ok(());
    }

    let min_init_var = sa.omega0_diag.iter().copied().fold(1.0_f64, |acc, v| {
        if v.is_finite() && v > 0.0 {
            acc.min(v)
        } else {
            acc
        }
    });
    let eps_omega = (1e-12 * min_init_var).max(1e-24);

    // Build guaranteed-PSD raw symmetric estimate: S2 - s1 * mu^T - mu * s1^T + mu * mu^T.
    let mut omega_raw = Mat::zeros(q, q);
    for i in 0..q {
        for j in 0..=i {
            let s2_ij = 0.5 * (sa.s2.at(i, j) + sa.s2.at(j, i));
            let s1_i = phi::at(&sa.s1, i);
            let s1_j = phi::at(&sa.s1, j);
            let mu_i = phi::at(mu, i);
            let mu_j = phi::at(mu, j);
            let val = s2_ij - s1_i * mu_j - mu_i * s1_j + mu_i * mu_j;
            omega_raw.set(i, j, val);
            omega_raw.set(j, i, val);
        }
    }

    if !setup.block {
        // Diagonal Omega: preserve fixed diagonal entries bit-identically.
        for r in 0..q {
            if setup.fixed_omega.get(r).copied().unwrap_or(false) {
                continue;
            }
            let mut var = omega_raw.at(r, r);
            if !var.is_finite() || var < 0.0 {
                var = 0.0;
            }
            if step.annealing_active {
                let prev_var = prev_omega.at(r, r);
                if prev_var.is_finite() && prev_var > 0.0 {
                    var = var.max(TAU_SA * prev_var);
                }
            }
            var = var.max(eps_omega);
            params.l.set(r, r, caladrius_math::sqrt(var));
        }
        return Ok(());
    }

    // Block Omega (all entries free): optional K1/2 spectral annealing floor.
    let mut cand = omega_raw;
    if step.annealing_active {
        let prev_eigs = linalg::symmetric_eigenvalues(prev_omega);
        let lambda_min_prev = prev_eigs.last().copied().unwrap_or(0.0);
        let sa_floor = TAU_SA * lambda_min_prev;
        if sa_floor.is_finite() && sa_floor > 0.0 {
            cand = spectral_floor(&cand, sa_floor);
        }
    }

    // Strict SPD guard via `dense::cholesky`, lifting eigenvalues via `linalg::jacobi` if needed.
    let diag_ok = (0..q).all(|r| {
        let d = cand.at(r, r);
        d.is_finite() && d >= eps_omega
    });
    if diag_ok {
        if let Some(l_chol) = dense::cholesky(&cand) {
            params.l = l_chol;
            return Ok(());
        }
    }

    let lifted = spectral_floor(&cand, eps_omega);
    if let Some(l_chol) = dense::cholesky(&lifted) {
        params.l = l_chol;
        return Ok(());
    }

    let mut jitter = eps_omega;
    for _ in 0..10 {
        let mut reg = lifted.clone();
        for r in 0..q {
            reg.set(r, r, reg.at(r, r) + jitter);
        }
        if let Some(l_chol) = dense::cholesky(&reg) {
            params.l = l_chol;
            return Ok(());
        }
        jitter *= 10.0;
    }

    Err(invalid(
        "omega",
        "failed to obtain positive definite omega in SAEM M-step",
    ))
}

/// Spectral floor on a symmetric matrix: returns `a` unchanged if all eigenvalues are finite and
/// `>= floor`, otherwise reconstructs `V * diag(max(lambda_r, floor)) * V^T` via `linalg::jacobi`.
fn spectral_floor(a: &Mat, floor: f64) -> Mat {
    let q = a.rows();
    let (d, v) = linalg::jacobi(a);
    let needs_lift = (0..q).any(|r| {
        let lam = d.at(r, r);
        !lam.is_finite() || lam < floor
    });
    if !needs_lift {
        return a.clone();
    }
    let mut out = Mat::zeros(q, q);
    for i in 0..q {
        for j in 0..=i {
            let mut sum = 0.0;
            for r in 0..q {
                let lam = d.at(r, r);
                let lifted = if lam.is_finite() && lam > floor {
                    lam
                } else {
                    floor
                };
                sum += lifted * v.at(i, r) * v.at(j, r);
            }
            out.set(i, j, sum);
            out.set(j, i, sum);
        }
    }
    out
}

/// Centered-time diagonal formulation of the 2×2 box-constrained `IdentityLinear + Additive` QP,
/// parameterized directly by the `K1`-anchored orthogonal SA sufficient statistics
/// `(a_ref, s_a1, b_ref, s_b1)`.
///
/// With `dt = t - t_bar`, `s_tt = sum (t - t_bar)^2`, SA chain mean `alpha_bar = a_ref + s_a1`,
/// and SA slope `beta_bar = b_ref + s_b1`, the centered normal matrix is diagonal `diag(n_obs, s_tt)`,
/// eliminating `a00 * a11 - a01^2` cancellation, `O(1e14) - O(1e14)` variance wipeout, and
/// `mean(r) * sum(dt)` slope corruption across all 4 centering modes (`z=[0,1], [0], [1], [2]`).
#[derive(Debug, Clone, Copy)]
struct CenteredLinearQp {
    n_obs: f64,
    t_bar: f64,
    s_tt: f64,
    non_singular: bool,
    a_ref: f64,
    s_a1: f64,
    b_ref: f64,
    s_b1: f64,
}

impl CenteredLinearQp {
    fn from_sa(sa: &SaState) -> Self {
        let non_singular = sa.lin_non_singular && sa.b_ref.is_finite() && sa.s_b1.is_finite();
        Self {
            n_obs: sa.n_obs_lin,
            t_bar: sa.t_bar,
            s_tt: sa.s_tt,
            non_singular,
            a_ref: sa.a_ref,
            s_a1: sa.s_a1,
            b_ref: if non_singular { sa.b_ref } else { 0.0 },
            s_b1: if non_singular { sa.s_b1 } else { 0.0 },
        }
    }

    /// Mean residual `(c1 + c2 * t_bar) - (a_ref + s_a1)` grouped to cancel large shifts first
    /// while preserving low bits of `s_a1` and `(c2 - b_ref) * t_bar`.
    fn mean_residual(&self, c1: f64, c2: f64) -> f64 {
        if self.non_singular {
            let dc2 = c2 - self.b_ref;
            if dc2.abs() <= 0.5 * self.b_ref.abs() {
                let base = self.a_ref - self.b_ref * self.t_bar;
                let shift_term = dc2 * self.t_bar;
                if base.is_finite() && shift_term.is_finite() {
                    return ((c1 - base) + shift_term) - self.s_a1;
                }
            }
        }
        (c1 + (c2 * self.t_bar - self.a_ref)) - self.s_a1
    }

    /// Slope residual `c2 - (b_ref + s_b1)` written in shifted coordinates `(c2 - b_ref) - s_b1`.
    fn slope_residual(&self, c2: f64) -> f64 {
        (c2 - self.b_ref) - self.s_b1
    }

    /// Exact non-negative excess objective `Q(c1, c2) - SSR_uncon >= 0` (zero cancellation).
    fn excess(&self, c1: f64, c2: f64) -> f64 {
        let mr = self.mean_residual(c1, c2);
        let mean_term = self.n_obs * sq(mr);
        if self.non_singular {
            let sr = self.slope_residual(c2);
            mean_term + self.s_tt * sq(sr)
        } else {
            mean_term
        }
    }

    /// Exact O(1) analytical closed-form solver over the box `[lo1, hi1] × [lo2, hi2]`.
    fn solve_box(&self, bounds: [(f64, f64); 2], fallback: (f64, f64)) -> (f64, f64) {
        let [(lo1, hi1), (lo2, hi2)] = bounds;
        let f1 = clamp_box(fallback.0, lo1, hi1);
        let f2 = clamp_box(fallback.1, lo2, hi2);

        if self.non_singular {
            let u2 = self.b_ref + self.s_b1;
            let u1 = (self.a_ref - self.b_ref * self.t_bar) + (self.s_a1 - self.s_b1 * self.t_bar);
            if u1.is_finite() && u2.is_finite() && u1 >= lo1 && u1 <= hi1 && u2 >= lo2 && u2 <= hi2
            {
                return (u1, u2);
            }
        }

        let mut candidates: Vec<(f64, f64)> = Vec::with_capacity(14);
        let push_feasible = |list: &mut Vec<(f64, f64)>, c1: f64, c2: f64| {
            if c1.is_finite() && c2.is_finite() && c1 >= lo1 && c1 <= hi1 && c2 >= lo2 && c2 <= hi2
            {
                list.push((c1, c2));
            }
        };

        // Singular / rank-1 interior candidates are ALWAYS included when `!non_singular`
        // (never gated on `candidates.is_empty()`), so interior optima on lines parallel
        // to finite box edges (e.g. `t = 0.0` with bounded `theta1`) are never skipped.
        if !self.non_singular && f1.is_finite() && f2.is_finite() {
            let norm2 = 1.0 + self.t_bar * self.t_bar;
            if norm2.is_finite() && norm2 > 0.0 {
                let res = -self.mean_residual(f1, f2);
                let p1 = f1 + res / norm2;
                let p2 = f2 + (res * self.t_bar) / norm2;
                push_feasible(&mut candidates, p1, p2);
            }
            let c1_opt = clamp_box((self.a_ref - f2 * self.t_bar) + self.s_a1, lo1, hi1);
            push_feasible(&mut candidates, c1_opt, f2);
            if self.t_bar.abs() > 0.0 {
                let c2_opt = clamp_box(((self.a_ref - f1) + self.s_a1) / self.t_bar, lo2, hi2);
                push_feasible(&mut candidates, f1, c2_opt);
            }
            push_feasible(&mut candidates, f1, f2);
        }

        // Up to 2 edges fixing c1 at finite endpoints lo1 / hi1.
        for e1 in [lo1, hi1] {
            if !e1.is_finite() {
                continue;
            }
            let c2 = if self.non_singular {
                let denom = self.n_obs * self.t_bar * self.t_bar + self.s_tt;
                if denom.is_finite() && denom > 0.0 {
                    let delta_c2 = (self.n_obs
                        * self.t_bar
                        * (((self.a_ref - self.b_ref * self.t_bar) - e1) + self.s_a1)
                        + self.s_tt * self.s_b1)
                        / denom;
                    clamp_box(self.b_ref + delta_c2, lo2, hi2)
                } else {
                    f2
                }
            } else if self.t_bar.abs() > 0.0 {
                clamp_box(((self.a_ref - e1) + self.s_a1) / self.t_bar, lo2, hi2)
            } else {
                f2
            };
            push_feasible(&mut candidates, e1, c2);
        }

        // Up to 2 edges fixing c2 at finite endpoints lo2 / hi2.
        for e2 in [lo2, hi2] {
            if !e2.is_finite() {
                continue;
            }
            let c1 = clamp_box((self.a_ref - e2 * self.t_bar) + self.s_a1, lo1, hi1);
            push_feasible(&mut candidates, c1, e2);
        }

        // Up to 4 finite corners.
        for e1 in [lo1, hi1] {
            if !e1.is_finite() {
                continue;
            }
            for e2 in [lo2, hi2] {
                if e2.is_finite() {
                    push_feasible(&mut candidates, e1, e2);
                }
            }
        }

        let mut scored: Vec<(f64, f64, f64, f64)> = Vec::with_capacity(candidates.len());
        let mut min_val = f64::INFINITY;
        for (c1, c2) in candidates {
            let val = self.excess(c1, c2);
            if !val.is_finite() {
                continue;
            }
            let dist = if f1.is_finite() && f2.is_finite() {
                sq(c1 - f1) + sq(c2 - f2)
            } else {
                0.0
            };
            if val < min_val {
                min_val = val;
            }
            scored.push((val, dist, c1, c2));
        }

        if scored.is_empty() {
            return (f1, f2);
        }

        let r_abs = self.a_ref.abs() + self.s_a1.abs();
        let mut best: Option<(f64, f64, f64, f64)> = None;
        for (val, dist, c1, c2) in scored {
            if self.non_singular {
                let take = match best {
                    None => true,
                    Some((best_val, best_dist, _, _)) => {
                        val < best_val || (val == best_val && dist < best_dist)
                    }
                };
                if take {
                    best = Some((val, dist, c1, c2));
                }
            } else {
                let ref_scale = self.n_obs * sq(c1.abs() + (c2 * self.t_bar).abs() + r_abs);
                let tie_tol = if ref_scale.is_finite() {
                    1e-28 * min_val.max(ref_scale)
                } else {
                    0.0
                };
                if val <= min_val + tie_tol {
                    let take = match best {
                        None => true,
                        Some((best_val, best_dist, _, _)) => {
                            dist < best_dist || (dist == best_dist && val < best_val)
                        }
                    };
                    if take {
                        best = Some((val, dist, c1, c2));
                    }
                }
            }
        }

        match best {
            Some((_, _, c1, c2)) => (c1, c2),
            None => (f1, f2),
        }
    }
}

/// Exact Gaussian exponential-family M-step for `Structure::IdentityLinear` + `ErrorModel::Additive`,
/// using per-chain orthogonal Pythagorean decomposition onto `span(1, dt)` and its complement so
/// both `(theta1, theta2)` and the residual variance `a^2` are free of catastrophic cancellation
/// across all centering modes, time shifts, large intercepts/slopes, and `K1`/`K2` multi-chain blends.
fn update_identity_linear_additive(
    setup: &Setup,
    z_powers: &[i32],
    particles: &[Vec<Vec<f64>>],
    params: &mut Params,
    sa: &mut SaState,
    step: SaStepConfig,
) -> Result<(), PopError> {
    let initialized = sa.has_stats;
    let n_obs = sa.n_obs_lin;
    if !(n_obs.is_finite() && n_obs > 0.0) {
        return Err(invalid(
            "subjects",
            "no active observations for SAEM M-step",
        ));
    }

    let n_obs_usize = setup.n_observations();
    let mut dt_buf: Vec<f64> = Vec::with_capacity(n_obs_usize);
    for s in &setup.subjects {
        if s.y.is_empty() {
            continue;
        }
        for (&t, _) in s.times.iter().zip(&s.y) {
            dt_buf.push(t - sa.t_bar);
        }
    }
    if dt_buf.is_empty() {
        return Err(invalid(
            "subjects",
            "no active observations for SAEM M-step",
        ));
    }

    let m_chains = particles.len();
    let m_f = m_chains as f64;
    let mut r_buf: Vec<f64> = Vec::with_capacity(dt_buf.len());
    let mut alphas: Vec<f64> = Vec::with_capacity(m_chains);
    let mut betas: Vec<f64> = Vec::with_capacity(m_chains);
    let mut cur_s_perp = 0.0;

    for chain in particles {
        r_buf.clear();
        for (eta_i, s) in chain.iter().zip(&setup.subjects) {
            if s.y.is_empty() {
                continue;
            }
            for (&t, &y) in s.times.iter().zip(&s.y) {
                let z_eta: f64 = z_powers
                    .iter()
                    .zip(eta_i)
                    .map(|(&zp, &e)| powi(t, zp) * e)
                    .sum();
                r_buf.push(y - z_eta);
            }
        }
        let r0 = r_buf.first().copied().unwrap_or(0.0);
        let alpha_c = r0 + r_buf.iter().map(|&r| r - r0).sum::<f64>() / n_obs;
        let b_dt_c: f64 = dt_buf
            .iter()
            .zip(&r_buf)
            .map(|(&dt, &r)| dt * (r - alpha_c))
            .sum();
        let beta_c = if sa.lin_non_singular {
            let b = b_dt_c / sa.s_tt;
            if b.is_finite() { b } else { 0.0 }
        } else {
            0.0
        };
        let ssr_perp_c: f64 = dt_buf
            .iter()
            .zip(&r_buf)
            .map(|(&dt, &r)| sq((r - alpha_c) - beta_c * dt))
            .sum();
        alphas.push(alpha_c);
        betas.push(beta_c);
        cur_s_perp += ssr_perp_c;
    }
    cur_s_perp /= m_f;

    // Anchor constant references on initialization / every `K1` step, then freeze strictly in `K2`.
    if !initialized || step.gamma >= 1.0 {
        let a0 = alphas.first().copied().unwrap_or(0.0);
        sa.a_ref = a0 + alphas.iter().map(|&a| a - a0).sum::<f64>() / m_f;
        sa.b_ref = if sa.lin_non_singular {
            let b0 = betas.first().copied().unwrap_or(0.0);
            b0 + betas.iter().map(|&b| b - b0).sum::<f64>() / m_f
        } else {
            0.0
        };
    }

    let cur_a1 = alphas.iter().map(|&a| a - sa.a_ref).sum::<f64>() / m_f;
    let cur_a2 = alphas.iter().map(|&a| sq(a - sa.a_ref)).sum::<f64>() / m_f;
    let (cur_b1, cur_b2) = if sa.lin_non_singular {
        (
            betas.iter().map(|&b| b - sa.b_ref).sum::<f64>() / m_f,
            betas.iter().map(|&b| sq(b - sa.b_ref)).sum::<f64>() / m_f,
        )
    } else {
        (0.0, 0.0)
    };

    sa.s_perp = sa_blend(sa.s_perp, cur_s_perp, step.gamma, initialized);
    sa.s_a1 = sa_blend(sa.s_a1, cur_a1, step.gamma, initialized);
    sa.s_a2 = sa_blend(sa.s_a2, cur_a2, step.gamma, initialized);
    sa.s_b1 = sa_blend(sa.s_b1, cur_b1, step.gamma, initialized);
    sa.s_b2 = sa_blend(sa.s_b2, cur_b2, step.gamma, initialized);

    let fixed1 = setup.fixed_theta.iter().any(|k| k == "theta1");
    let fixed2 = setup.fixed_theta.iter().any(|k| k == "theta2");
    let treat_fixed1 = fixed1 || sa.centered_t1;
    let treat_fixed2 = fixed2 || sa.centered_t2;
    let (lo1, hi1) = setup
        .bounds
        .get("theta1")
        .copied()
        .unwrap_or((f64::NEG_INFINITY, f64::INFINITY));
    let (lo2, hi2) = setup
        .bounds
        .get("theta2")
        .copied()
        .unwrap_or((f64::NEG_INFINITY, f64::INFINITY));

    let mut t1 = if sa.centered_t1 {
        0.0
    } else {
        params
            .theta
            .get("theta1")
            .copied()
            .ok_or_else(|| invalid("initial", "missing `theta1`"))?
    };
    let mut t2 = if sa.centered_t2 {
        0.0
    } else {
        params
            .theta
            .get("theta2")
            .copied()
            .ok_or_else(|| invalid("initial", "missing `theta2`"))?
    };

    let qp = CenteredLinearQp::from_sa(sa);
    if !(treat_fixed1 && treat_fixed2) {
        let eff_b1 = if treat_fixed1 { (t1, t1) } else { (lo1, hi1) };
        let eff_b2 = if treat_fixed2 { (t2, t2) } else { (lo2, hi2) };
        let (opt1, opt2) = qp.solve_box([eff_b1, eff_b2], (t1, t2));
        if !treat_fixed1 {
            t1 = opt1;
        }
        if !treat_fixed2 {
            t2 = opt2;
        }
    }

    if !treat_fixed1 {
        if let Some(slot) = params.theta.get_mut("theta1") {
            *slot = t1;
        }
    }
    if !treat_fixed2 {
        if let Some(slot) = params.theta.get_mut("theta2") {
            *slot = t2;
        }
    }

    // Exact cancellation-free Pythagorean SA residual sum of squares for additive variance A = a^2.
    let var_a = (sa.s_a2 - sq(sa.s_a1)).max(0.0);
    let var_b = if qp.non_singular {
        (sa.s_b2 - sq(sa.s_b1)).max(0.0)
    } else {
        0.0
    };
    let ssr_uncon = sa.s_perp.max(0.0) + n_obs * var_a + sa.s_tt * var_b;
    let ssr_raw = ssr_uncon + qp.excess(t1, t2);
    let ssr = if ssr_raw.is_finite() && ssr_raw > 0.0 {
        ssr_raw
    } else {
        0.0
    };
    let mut var = ssr / n_obs;
    sa.s3 = var;

    if !setup.fixed_xi.first().copied().unwrap_or(false) {
        if step.annealing_active {
            let prev_var = phi::at(&params.xi, 0);
            if prev_var.is_finite() && prev_var > 0.0 {
                var = var.max(TAU_SA * prev_var);
            }
        }
        var = var.max(XI_VAR_FLOOR);
        phi::put(&mut params.xi, 0, var);
    }

    Ok(())
}

// ------------------------------------------------ non-IIV structural M-step

struct NoIivContext<'a> {
    setup: &'a Setup,
    particles: &'a [Vec<Vec<f64>>],
    base_theta: &'a BTreeMap<String, f64>,
    xi: &'a [f64],
    names: &'a [String],
    lower: Vec<f64>,
    upper: Vec<f64>,
    strict_pos: Vec<bool>,
}

impl<'a> NoIivContext<'a> {
    fn new(
        setup: &'a Setup,
        particles: &'a [Vec<Vec<f64>>],
        params: &'a Params,
        names: &'a [String],
    ) -> Self {
        let is_catalogue = matches!(setup.structure, Structure::Catalogue(_));
        let mut lower = Vec::with_capacity(names.len());
        let mut upper = Vec::with_capacity(names.len());
        let mut strict_pos = Vec::with_capacity(names.len());
        for name in names {
            let (mut lo, hi) = setup
                .bounds
                .get(name)
                .copied()
                .unwrap_or((f64::NEG_INFINITY, f64::INFINITY));
            let pos = is_catalogue && name != "tlag";
            if is_catalogue && name == "tlag" && lo < 0.0 {
                lo = 0.0;
            }
            lower.push(lo);
            upper.push(hi);
            strict_pos.push(pos);
        }
        Self {
            setup,
            particles,
            base_theta: &params.theta,
            xi: &params.xi,
            names,
            lower,
            upper,
            strict_pos,
        }
    }

    fn valid_coord(&self, a: usize, val: f64) -> bool {
        if !val.is_finite() {
            return false;
        }
        let lo = phi::at(&self.lower, a);
        let hi = phi::at(&self.upper, a);
        if val < lo || val > hi {
            return false;
        }
        if self.strict_pos.get(a).copied().unwrap_or(false) && val <= 0.0 {
            return false;
        }
        true
    }

    fn build_theta(&self, x: &[f64]) -> Option<BTreeMap<String, f64>> {
        let mut theta = self.base_theta.clone();
        for (a, name) in self.names.iter().enumerate() {
            let v = phi::at(x, a);
            if !self.valid_coord(a, v) {
                return None;
            }
            let slot = theta.get_mut(name)?;
            *slot = v;
        }
        Some(theta)
    }

    fn predict_all(&self, theta: &BTreeMap<String, f64>) -> Option<Vec<Vec<f64>>> {
        let mut out = Vec::new();
        for chain in self.particles {
            for (particle, s) in chain.iter().zip(&self.setup.subjects) {
                if s.y.is_empty() {
                    continue;
                }
                let pred = predict_particle(self.setup, theta, s, particle)?;
                if pred.len() != s.y.len() {
                    return None;
                }
                out.push(pred);
            }
        }
        Some(out)
    }

    /// Evaluates average observation log-likelihood `ell_bar_k(x)` across chains.
    fn eval_ll(&self, x: &[f64]) -> Option<f64> {
        let theta = self.build_theta(x)?;
        let preds = self.predict_all(&theta)?;
        self.ll_from_preds(&preds)
    }

    fn ll_from_preds(&self, preds: &[Vec<f64>]) -> Option<f64> {
        let em = self.setup.error_model;
        let mut sum = 0.0;
        let mut n_obs_total: usize = 0;
        let mut idx = 0_usize;
        for _chain in self.particles {
            for s in &self.setup.subjects {
                if s.y.is_empty() {
                    continue;
                }
                let pred = preds.get(idx)?;
                idx += 1;
                for (&yi, &fi) in s.y.iter().zip(pred) {
                    let sigma = em.sigma(self.xi, fi);
                    if !(sigma.is_finite() && sigma > 0.0) {
                        return None;
                    }
                    let var = sigma * sigma;
                    if !(var.is_finite() && var > 0.0) {
                        return None;
                    }
                    let z = (yi - fi) / sigma;
                    if !z.is_finite() {
                        return None;
                    }
                    sum += caladrius_math::log(var) + z * z;
                    n_obs_total += 1;
                }
            }
        }
        if !sum.is_finite() {
            return None;
        }
        let m = self.particles.len() as f64;
        let ll =
            -0.5 * ((n_obs_total as f64) * caladrius_math::log(std::f64::consts::TAU) + sum) / m;
        ll.is_finite().then_some(ll)
    }

    /// Evaluates `(ell_bar_k(x), score = grad ell_bar_k(x), expected_fisher I_k(x))`.
    fn eval_ll_score_info(&self, x: &[f64]) -> Option<(f64, Vec<f64>, Mat)> {
        let d = self.names.len();
        let theta0 = self.build_theta(x)?;
        let preds0 = self.predict_all(&theta0)?;
        let ll0 = self.ll_from_preds(&preds0)?;

        // Compute per-coordinate prediction derivatives `d yhat / d x_a` for every `(c, active_i)`.
        let mut jac_cols: Vec<Vec<Vec<f64>>> = Vec::with_capacity(d);
        for (a, name) in self.names.iter().enumerate() {
            let col = match &self.setup.structure {
                Structure::IdentityLinear { .. } => {
                    let mut col_preds = Vec::with_capacity(preds0.len());
                    for _chain in self.particles {
                        for s in &self.setup.subjects {
                            if s.y.is_empty() {
                                continue;
                            }
                            let derivs: Vec<f64> = if name == "theta1" {
                                vec![1.0; s.times.len()]
                            } else {
                                s.times.clone()
                            };
                            col_preds.push(derivs);
                        }
                    }
                    col_preds
                }
                Structure::Catalogue(_) => self.fd_column(x, a, &preds0)?,
            };
            jac_cols.push(col);
        }

        let em = self.setup.error_model;
        let mut score = vec![0.0; d];
        let mut info = Mat::zeros(d, d);
        let mut idx = 0_usize;

        for _chain in self.particles {
            for s in &self.setup.subjects {
                if s.y.is_empty() {
                    continue;
                }
                let pred = preds0.get(idx)?;
                for (j, (&yi, &fi)) in s.y.iter().zip(pred).enumerate() {
                    let sigma = em.sigma(self.xi, fi);
                    if !(sigma.is_finite() && sigma > 0.0) {
                        return None;
                    }
                    let var = sigma * sigma;
                    if !(var.is_finite() && var > 0.0) {
                        return None;
                    }
                    let r = yi - fi;
                    let z = r / sigma;
                    let dy = em.dln_sigma_dyhat(self.xi, fi, sigma);
                    if !(z.is_finite() && dy.is_finite()) {
                        return None;
                    }
                    let w_score = r / var + (z * z - 1.0) * dy;
                    let w_info = 1.0 / var + 2.0 * dy * dy;
                    if !(w_score.is_finite() && w_info.is_finite()) {
                        return None;
                    }
                    for a in 0..d {
                        let ja = jac_cols
                            .get(a)
                            .and_then(|c| c.get(idx))
                            .and_then(|v| v.get(j))
                            .copied()?;
                        if !ja.is_finite() {
                            return None;
                        }
                        if let Some(slot) = score.get_mut(a) {
                            *slot += w_score * ja;
                        }
                        for b in 0..=a {
                            let jb = jac_cols
                                .get(b)
                                .and_then(|c| c.get(idx))
                                .and_then(|v| v.get(j))
                                .copied()?;
                            info.set(a, b, info.at(a, b) + w_info * ja * jb);
                        }
                    }
                }
                idx += 1;
            }
        }

        let m = self.particles.len() as f64;
        for a in 0..d {
            let sa_val = phi::at(&score, a) / m;
            if !sa_val.is_finite() {
                return None;
            }
            phi::put(&mut score, a, sa_val);
            for b in 0..=a {
                let v = info.at(a, b) / m;
                if !v.is_finite() {
                    return None;
                }
                info.set(a, b, v);
                info.set(b, a, v);
            }
        }

        Some((ll0, score, info))
    }

    /// Bound-respecting finite-difference derivative column `d yhat / d x_a` for Catalogue models.
    fn fd_column(&self, x: &[f64], a: usize, preds0: &[Vec<f64>]) -> Option<Vec<Vec<f64>>> {
        let xa = phi::at(x, a);
        let lo = phi::at(&self.lower, a);
        let hi = phi::at(&self.upper, a);
        let mut h = 1e-5 * xa.abs().max(1e-4);
        if lo.is_finite() && hi.is_finite() && hi > lo {
            let span = hi - lo;
            if h > 0.25 * span {
                h = 0.25 * span;
            }
        }
        if !(h.is_finite() && h > 0.0) {
            return None;
        }

        let eval_shifted = |delta: f64| -> Option<Vec<Vec<f64>>> {
            let mut xt = x.to_vec();
            let v = xa + delta;
            if !self.valid_coord(a, v) {
                return None;
            }
            phi::put(&mut xt, a, v);
            let th = self.build_theta(&xt)?;
            self.predict_all(&th)
        };

        let p_plus = eval_shifted(h);
        let p_minus = eval_shifted(-h);

        match (p_plus, p_minus) {
            (Some(pp), Some(pm)) => Some(
                pp.iter()
                    .zip(&pm)
                    .map(|(vp, vm)| {
                        vp.iter()
                            .zip(vm)
                            .map(|(&a_v, &b_v)| (a_v - b_v) / (2.0 * h))
                            .collect()
                    })
                    .collect(),
            ),
            (Some(p1), None) => {
                if let Some(p2) = eval_shifted(2.0 * h) {
                    Some(
                        preds0
                            .iter()
                            .zip(&p1)
                            .zip(&p2)
                            .map(|((v0, v1), v2)| {
                                v0.iter()
                                    .zip(v1)
                                    .zip(v2)
                                    .map(|((&a0, &a1), &a2)| {
                                        (-3.0 * a0 + 4.0 * a1 - a2) / (2.0 * h)
                                    })
                                    .collect()
                            })
                            .collect(),
                    )
                } else {
                    Some(
                        preds0
                            .iter()
                            .zip(&p1)
                            .map(|(v0, v1)| {
                                v0.iter().zip(v1).map(|(&a0, &a1)| (a1 - a0) / h).collect()
                            })
                            .collect(),
                    )
                }
            }
            (None, Some(p1)) => {
                if let Some(p2) = eval_shifted(-2.0 * h) {
                    Some(
                        preds0
                            .iter()
                            .zip(&p1)
                            .zip(&p2)
                            .map(|((v0, v1), v2)| {
                                v0.iter()
                                    .zip(v1)
                                    .zip(v2)
                                    .map(|((&a0, &a1), &a2)| (3.0 * a0 - 4.0 * a1 + a2) / (2.0 * h))
                                    .collect()
                            })
                            .collect(),
                    )
                } else {
                    Some(
                        preds0
                            .iter()
                            .zip(&p1)
                            .map(|(v0, v1)| {
                                v0.iter().zip(v1).map(|(&a0, &a1)| (a0 - a1) / h).collect()
                            })
                            .collect(),
                    )
                }
            }
            (None, None) => None,
        }
    }
}

fn update_no_iiv(
    setup: &Setup,
    particles: &[Vec<Vec<f64>>],
    params: &mut Params,
    sa: &mut SaState,
    step: SaStepConfig,
) -> Result<(), PopError> {
    let names = sa.no_iiv_names.clone();
    let d = names.len();
    let mut x = Vec::with_capacity(d);
    for name in &names {
        let v = params
            .theta
            .get(name)
            .copied()
            .ok_or_else(|| invalid("initial", format!("missing non-IIV parameter `{name}`")))?;
        x.push(v);
    }

    let ctx = NoIivContext::new(setup, particles, params, &names);
    match step.phase {
        SaemPhase::K1 => {
            if let Some((mut ll_cur, mut score_cur, mut info_cur)) = ctx.eval_ll_score_info(&x) {
                let mut h_inv = init_inverse_hessian(&info_cur);
                for _iter in 0..NO_IIV_K1_MAX_ITERS {
                    // Minimize f = -ell_bar_k, so grad f = -score_cur.
                    let g: Vec<f64> = score_cur.iter().map(|&s| -s).collect();
                    let free: Vec<usize> = (0..d)
                        .filter(|&a| {
                            let xa = phi::at(&x, a);
                            let ga = phi::at(&g, a);
                            let at_lo = xa <= phi::at(&ctx.lower, a) && ga >= 0.0;
                            let at_hi = xa >= phi::at(&ctx.upper, a) && ga <= 0.0;
                            !(at_lo || at_hi)
                        })
                        .collect();
                    if free.is_empty() {
                        break;
                    }
                    let g_inf = free
                        .iter()
                        .fold(0.0_f64, |acc, &a| acc.max(phi::at(&g, a).abs()));
                    if g_inf <= 1e-9 * (1.0 + ll_cur.abs()) {
                        break;
                    }

                    let mut dir = vec![0.0; d];
                    for &a in &free {
                        let mut s = 0.0;
                        for &b in &free {
                            s -= h_inv.at(a, b) * phi::at(&g, b);
                        }
                        phi::put(&mut dir, a, s);
                    }
                    let make_sd = || -> Vec<f64> {
                        let mut sd = vec![0.0; d];
                        for &a in &free {
                            let raw_diag = info_cur.at(a, a).abs();
                            let diag = if raw_diag.is_finite() && raw_diag > 0.0 {
                                raw_diag
                            } else {
                                1.0
                            };
                            phi::put(&mut sd, a, -phi::at(&g, a) / diag);
                        }
                        sd
                    };
                    // Per-coordinate cap so strictly positive parameters with `lower <= 0` stay
                    // strictly positive (`>= 0.5 * x[a]`) on trial 0 without throttling or freezing
                    // other free non-IIV coordinates, and cap extreme upward jumps (`<= 10 * x[a]`)
                    // so poorly identified parameters cannot explode before downstream IS/Fisher.
                    let cap_strict_pos = |d_in: &[f64]| -> Vec<f64> {
                        let mut out = Vec::with_capacity(d);
                        for a in 0..d {
                            let sp = ctx.strict_pos.get(a).copied().unwrap_or(false);
                            let lo = phi::at(&ctx.lower, a);
                            let xa = phi::at(&x, a);
                            let da = phi::at(d_in, a);
                            if sp && lo <= 0.0 && xa > 0.0 && da < -0.5 * xa {
                                out.push(-0.5 * xa);
                            } else if sp && xa > 0.0 && da > 10.0 * xa {
                                out.push(10.0 * xa);
                            } else {
                                out.push(da);
                            }
                        }
                        out
                    };

                    let slope: f64 = free
                        .iter()
                        .map(|&a| phi::at(&g, a) * phi::at(&dir, a))
                        .sum();
                    let mut used_sd = !(slope < 0.0 && slope.is_finite());
                    let eff_dir = if used_sd {
                        cap_strict_pos(&make_sd())
                    } else {
                        let capped = cap_strict_pos(&dir);
                        let eff_dot: f64 = free
                            .iter()
                            .map(|&a| phi::at(&g, a) * phi::at(&capped, a))
                            .sum();
                        if eff_dot.is_finite() && eff_dot < 0.0 {
                            capped
                        } else {
                            used_sd = true;
                            cap_strict_pos(&make_sd())
                        }
                    };

                    let backtrack = |step_dir: &[f64]| -> Option<(Vec<f64>, f64)> {
                        for halvings in 0..=15_i32 {
                            let nu = caladrius_math::ldexp(1.0, -halvings);
                            let mut trial = Vec::with_capacity(d);
                            let mut pos_ok = true;
                            for a in 0..d {
                                let raw = phi::at(&x, a) + nu * phi::at(step_dir, a);
                                let clamped =
                                    clamp_box(raw, phi::at(&ctx.lower, a), phi::at(&ctx.upper, a));
                                if !ctx.valid_coord(a, clamped) {
                                    pos_ok = false;
                                    break;
                                }
                                trial.push(clamped);
                            }
                            if !pos_ok {
                                continue;
                            }
                            if trial
                                .iter()
                                .zip(&x)
                                .all(|(a, b)| a.to_bits() == b.to_bits())
                            {
                                break;
                            }
                            if let Some(ll_trial) = ctx.eval_ll(&trial) {
                                if ll_trial > ll_cur {
                                    return Some((trial, ll_trial));
                                }
                            }
                        }
                        None
                    };

                    let mut accepted = backtrack(&eff_dir);
                    if accepted.is_none() && !used_sd {
                        let sd_dir = cap_strict_pos(&make_sd());
                        accepted = backtrack(&sd_dir);
                    }

                    let Some((x_next, _ll_next)) = accepted else {
                        break;
                    };
                    if let Some((ll_n, score_n, info_n)) = ctx.eval_ll_score_info(&x_next) {
                        let s_vec: Vec<f64> = x_next.iter().zip(&x).map(|(&a, &b)| a - b).collect();
                        let y_vec: Vec<f64> = (0..d)
                            .map(|a| {
                                if free.contains(&a) {
                                    -phi::at(&score_n, a) - phi::at(&g, a)
                                } else {
                                    0.0
                                }
                            })
                            .collect();
                        bfgs_inv_update(&mut h_inv, &s_vec, &y_vec);
                        x = x_next;
                        ll_cur = ll_n;
                        score_cur = score_n;
                        info_cur = info_n;
                    } else {
                        x = x_next;
                        break;
                    }
                }
                sa.h_no_iiv = info_cur;
                sa.has_h_no_iiv = true;
            }
        }
        SaemPhase::K2 => {
            if let Some((_ll, score_cur, info_k)) = ctx.eval_ll_score_info(&x) {
                for a in 0..d {
                    for b in 0..=a {
                        let v = sa_blend(
                            sa.h_no_iiv.at(a, b),
                            info_k.at(a, b),
                            step.gamma,
                            sa.has_h_no_iiv,
                        );
                        sa.h_no_iiv.set(a, b, v);
                        sa.h_no_iiv.set(b, a, v);
                    }
                }
                sa.has_h_no_iiv = true;

                if let Some(h_reg) = regularize_spd_fisher(&sa.h_no_iiv) {
                    let mut l_step = Vec::with_capacity(d);
                    let mut u_step = Vec::with_capacity(d);
                    let mut lo_is_box = Vec::with_capacity(d);
                    let mut hi_is_box = Vec::with_capacity(d);
                    let mut c_vec = Vec::with_capacity(d);
                    for a in 0..d {
                        let xa = phi::at(&x, a);
                        let lo = phi::at(&ctx.lower, a);
                        let hi = phi::at(&ctx.upper, a);
                        let sp = ctx.strict_pos.get(a).copied().unwrap_or(false);
                        let cap_a = if sp {
                            0.5 * xa.abs()
                        } else {
                            xa.abs().max(1.0)
                        };
                        let (l_a, l_box) = if lo.is_finite() {
                            let d_lo = lo - xa;
                            if d_lo >= -cap_a && d_lo <= 0.0 {
                                (d_lo, true)
                            } else {
                                (d_lo.max(-cap_a).min(0.0), false)
                            }
                        } else {
                            (-cap_a, false)
                        };
                        let (u_a, u_box) = if hi.is_finite() {
                            let d_hi = hi - xa;
                            if d_hi <= cap_a && d_hi >= 0.0 {
                                (d_hi, true)
                            } else {
                                (d_hi.min(cap_a).max(0.0), false)
                            }
                        } else {
                            (cap_a, false)
                        };
                        l_step.push(l_a);
                        u_step.push(u_a);
                        lo_is_box.push(l_box);
                        hi_is_box.push(u_box);
                        c_vec.push(step.gamma * phi::at(&score_cur, a));
                    }

                    let full_step = solve_box_qp_linear(&h_reg, &c_vec, &l_step, &u_step);
                    if full_step.iter().all(|v| v.is_finite()) {
                        for halvings in 0..=10_i32 {
                            let nu = caladrius_math::ldexp(1.0, -halvings);
                            let mut trial = Vec::with_capacity(d);
                            let mut ok = true;
                            for a in 0..d {
                                let step_a = phi::at(&full_step, a);
                                let lo = phi::at(&ctx.lower, a);
                                let hi = phi::at(&ctx.upper, a);
                                let clamped = if halvings == 0
                                    && lo_is_box.get(a).copied().unwrap_or(false)
                                    && step_a <= phi::at(&l_step, a)
                                {
                                    lo
                                } else if halvings == 0
                                    && hi_is_box.get(a).copied().unwrap_or(false)
                                    && step_a >= phi::at(&u_step, a)
                                {
                                    hi
                                } else {
                                    let raw = phi::at(&x, a) + nu * step_a;
                                    clamp_box(raw, lo, hi)
                                };
                                if !ctx.valid_coord(a, clamped) {
                                    ok = false;
                                    break;
                                }
                                trial.push(clamped);
                            }
                            if ok && ctx.eval_ll(&trial).is_some() {
                                x = trial;
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    for (a, name) in names.iter().enumerate() {
        let v = phi::at(&x, a);
        if v.is_finite() {
            if let Some(slot) = params.theta.get_mut(name) {
                *slot = v;
            }
        }
    }
    Ok(())
}

// ------------------------------------------------ residual error M-step

fn update_error_params(
    setup: &Setup,
    particles: &[Vec<Vec<f64>>],
    params: &mut Params,
    sa: &mut SaState,
    step: SaStepConfig,
    initialized: bool,
) -> Result<(), PopError> {
    let em = setup.error_model;
    let n_chains = particles.len();

    // Collect `(y, yhat)` pairs once across all chains and active subjects.
    let mut pairs: Vec<(f64, f64)> = Vec::with_capacity(setup.n_observations() * n_chains);
    for chain in particles {
        for (particle, s) in chain.iter().zip(&setup.subjects) {
            if s.y.is_empty() {
                continue;
            }
            let pred = predict_particle(setup, &params.theta, s, particle).ok_or_else(|| {
                invalid("saem", "failed to evaluate predictions during error M-step")
            })?;
            for (&y, &yhat) in s.y.iter().zip(&pred) {
                pairs.push((y, yhat));
            }
        }
    }
    if pairs.is_empty() {
        return Err(invalid("subjects", "no observations for error M-step"));
    }

    match em {
        ErrorModel::Additive => {
            let batch_s3 =
                pairs.iter().map(|&(y, yhat)| sq(y - yhat)).sum::<f64>() / (pairs.len() as f64);
            sa.s3 = sa_blend(sa.s3, batch_s3, step.gamma, initialized);
            if !setup.fixed_xi.first().copied().unwrap_or(false) {
                let mut var = sa.s3;
                if step.annealing_active {
                    let prev = phi::at(&params.xi, 0);
                    if prev.is_finite() && prev > 0.0 {
                        var = var.max(TAU_SA * prev);
                    }
                }
                var = var.max(XI_VAR_FLOOR);
                phi::put(&mut params.xi, 0, var);
            }
            Ok(())
        }
        ErrorModel::Proportional => {
            let mut sum = 0.0;
            for &(y, yhat) in &pairs {
                if !(yhat.is_finite() && yhat.abs() > 0.0) {
                    return Err(invalid(
                        "error_model",
                        "zero prediction under proportional error in SAEM M-step",
                    ));
                }
                sum += sq((y - yhat) / yhat);
            }
            let batch_s3 = sum / (pairs.len() as f64);
            sa.s3 = sa_blend(sa.s3, batch_s3, step.gamma, initialized);
            if !setup.fixed_xi.first().copied().unwrap_or(false) {
                let mut var = sa.s3;
                if step.annealing_active {
                    let prev = phi::at(&params.xi, 0);
                    if prev.is_finite() && prev > 0.0 {
                        var = var.max(TAU_SA * prev);
                    }
                }
                var = var.max(XI_VAR_FLOOR);
                phi::put(&mut params.xi, 0, var);
            }
            Ok(())
        }
        ErrorModel::Combined | ErrorModel::CombinedSd => {
            update_combined_xi(setup, &pairs, n_chains, params, sa, step)
        }
    }
}

/// Evaluates `f_k(xi) = (1/M) * sum [ln(sigma^2) + (y - yhat)^2 / sigma^2]` (`-2 * ell_bar_k + const`).
/// Returns `None` if any `(y, yhat)` produces non-positive or non-finite `sigma` or `sigma^2`.
fn eval_xi_obj(em: ErrorModel, xi: &[f64], pairs: &[(f64, f64)], n_chains: usize) -> Option<f64> {
    if xi.iter().any(|&v| !v.is_finite() || v < 0.0) {
        return None;
    }
    let mut sum = 0.0;
    for &(y, yhat) in pairs {
        let sigma = em.sigma(xi, yhat);
        if !(sigma.is_finite() && sigma > 0.0) {
            return None;
        }
        let var = sigma * sigma;
        if !(var.is_finite() && var > 0.0) {
            return None;
        }
        let z = (y - yhat) / sigma;
        if !z.is_finite() {
            return None;
        }
        sum += caladrius_math::log(var) + z * z;
    }
    let f = sum / (n_chains as f64);
    f.is_finite().then_some(f)
}

/// Evaluates the exact log-likelihood score `grad ell_bar_k(xi)` and expected Fisher information
/// `I_ell(xi)` unified for `Combined` and `CombinedSd` via `ErrorModel::dln_sigma_dxi`:
/// - `g_a = (1/M) * sum (z^2 - 1) * d_a`
/// - `I_{ab} = (2/M) * sum d_a * d_b`
pub(crate) fn eval_xi_score_info(
    em: ErrorModel,
    xi: &[f64],
    pairs: &[(f64, f64)],
    n_chains: usize,
) -> Option<([f64; 2], Mat)> {
    if xi.iter().any(|&v| !v.is_finite() || v < 0.0) {
        return None;
    }
    let mut g0 = 0.0;
    let mut g1 = 0.0;
    let mut i00 = 0.0;
    let mut i01 = 0.0;
    let mut i11 = 0.0;

    for &(y, yhat) in pairs {
        let sigma = em.sigma(xi, yhat);
        if !(sigma.is_finite() && sigma > 0.0) {
            return None;
        }
        let var = sigma * sigma;
        if !(var.is_finite() && var > 0.0) {
            return None;
        }
        let z = (y - yhat) / sigma;
        let d0 = em.dln_sigma_dxi(xi, yhat, sigma, 0);
        let d1 = em.dln_sigma_dxi(xi, yhat, sigma, 1);
        if !(z.is_finite() && d0.is_finite() && d1.is_finite()) {
            return None;
        }
        let zm1 = z * z - 1.0;
        g0 += zm1 * d0;
        g1 += zm1 * d1;
        i00 += 2.0 * d0 * d0;
        i01 += 2.0 * d0 * d1;
        i11 += 2.0 * d1 * d1;
    }

    let m = n_chains as f64;
    let g = [g0 / m, g1 / m];
    let mut info = Mat::zeros(2, 2);
    info.set(0, 0, i00 / m);
    info.set(0, 1, i01 / m);
    info.set(1, 0, i01 / m);
    info.set(1, 1, i11 / m);

    let ok = g.iter().all(|v| v.is_finite())
        && (0..2).all(|a| (0..2).all(|b| info.at(a, b).is_finite()));
    ok.then_some((g, info))
}

/// Scale-invariant diagonal shift for Levenberg–Marquardt / Fisher damping.
///
/// Uses multiplicative per-coordinate scaling `damping * h_aa` whenever `h_aa > 0`, lifts zero
/// diagonals proportionally to `damping * trace` when `trace > 0`, and falls back to `damping`
/// only when the entire matrix is identically zero (never flooring positive traces at `1.0`).
fn damped_diag_shift(h_aa: f64, trace: f64, damping: f64) -> f64 {
    if !(damping.is_finite() && damping > 0.0) {
        return 0.0;
    }
    let base = if h_aa.is_finite() && h_aa > 0.0 {
        h_aa
    } else if trace.is_finite() && trace > 0.0 {
        trace
    } else {
        1.0
    };
    let raw = damping * base;
    if raw.is_finite() && raw > 0.0 {
        raw
    } else if base > 0.0 {
        f64::MIN_POSITIVE
    } else {
        0.0
    }
}

/// Computes the exact undamped or scale-invariantly damped Fisher-scoring step
/// `delta = (I_af + D)^{-1} g_af`.
fn fisher_step_on_set(info: &Mat, g: &[f64; 2], af: &[usize], damping: f64) -> Option<Vec<f64>> {
    let nf = af.len();
    if nf == 0 {
        return Some(Vec::new());
    }
    let mut sub_h = Mat::zeros(nf, nf);
    let mut sub_g = Vec::with_capacity(nf);
    let mut trace = 0.0;
    for (ia, &a) in af.iter().enumerate() {
        sub_g.push(phi::at(g, a));
        trace += info.at(a, a).abs();
        for (ib, &b) in af.iter().enumerate() {
            sub_h.set(ia, ib, info.at(a, b));
        }
    }
    if damping > 0.0 {
        for ia in 0..nf {
            let h_aa = sub_h.at(ia, ia).abs();
            let shift = damped_diag_shift(h_aa, trace, damping);
            sub_h.set(ia, ia, sub_h.at(ia, ia) + shift);
        }
    }
    let l = dense::cholesky(&sub_h)?;
    let delta = dense::solve(&l, &sub_g);
    delta.iter().all(|v| v.is_finite()).then_some(delta)
}

/// Scale-invariant, sample-size-invariant dimensionless KKT residual for `Combined` / `CombinedSd`.
///
/// For each active-free coordinate `a` (not pinned at `0.0` with `g[a] <= 0.0`), combines:
/// - `|g_a * xi_a| / n_eff` (exact log-parameter score, invariant under rescaling `y, yhat, r`);
/// - `|g_a| / sqrt(n_eff * I_aa)` (dimensionless Rao score, nonzero even when `xi_a == 0` with `g_a > 0`).
fn xi_kkt_rel(xi: &[f64], g: &[f64; 2], info: &Mat, free_idx: &[usize], n_eff: f64) -> f64 {
    let mut kkt = 0.0_f64;
    for &a in free_idx {
        let xa = phi::at(xi, a);
        let ga = phi::at(g, a);
        if xa == 0.0 && ga <= 0.0 {
            continue;
        }
        let rel_log = (ga * xa).abs() / n_eff;
        let i_aa = info.at(a, a);
        let rel_rao = if ga == 0.0 {
            0.0
        } else if i_aa.is_finite() && i_aa > 0.0 {
            let denom = caladrius_math::sqrt(n_eff * i_aa);
            if denom.is_finite() && denom > 0.0 {
                ga.abs() / denom
            } else if xa == 0.0 {
                f64::INFINITY
            } else {
                0.0
            }
        } else if xa == 0.0 {
            f64::INFINITY
        } else {
            0.0
        };
        kkt = kkt.max(rel_log).max(rel_rao);
    }
    kkt
}

fn update_combined_xi(
    setup: &Setup,
    pairs: &[(f64, f64)],
    n_chains: usize,
    params: &mut Params,
    sa: &mut SaState,
    step: SaStepConfig,
) -> Result<(), PopError> {
    let em = setup.error_model;
    let floor = if em.is_variance_scale() {
        XI_VAR_FLOOR
    } else {
        XI_SD_FLOOR
    };
    let free_idx: Vec<usize> = (0..2)
        .filter(|&k| !setup.fixed_xi.get(k).copied().unwrap_or(false))
        .collect();
    if free_idx.is_empty() {
        return Ok(());
    }
    let n_eff = ((pairs.len() as f64) / (n_chains as f64)).max(1.0);

    match step.phase {
        SaemPhase::K1 => {
            let prev_xi = params.xi.clone();
            let mut xi = params.xi.clone();
            let mut f_cur = match eval_xi_obj(em, &xi, pairs, n_chains) {
                Some(f) => f,
                None => {
                    for &a in &free_idx {
                        let v = phi::at(&xi, a).max(floor);
                        phi::put(&mut xi, a, v);
                    }
                    eval_xi_obj(em, &xi, pairs, n_chains).ok_or_else(|| {
                        invalid("error_init", "non-positive residual SD in SAEM M-step")
                    })?
                }
            };

            let mut last_info = Mat::zeros(2, 2);
            let mut have_info = false;

            for _iter in 0..XI_K1_MAX_ITERS {
                let Some((g_arr, info)) = eval_xi_score_info(em, &xi, pairs, n_chains) else {
                    break;
                };
                last_info = info.clone();
                have_info = true;

                let af: Vec<usize> = free_idx
                    .iter()
                    .copied()
                    .filter(|&a| !(phi::at(&xi, a) == 0.0 && phi::at(&g_arr, a) <= 0.0))
                    .collect();
                if af.is_empty() {
                    break;
                }

                let kkt_cur = xi_kkt_rel(&xi, &g_arr, &info, &free_idx, n_eff);
                let leaves_zero = af.iter().any(|&a| phi::at(&xi, a) == 0.0);

                let mut accepted: Option<(Vec<f64>, f64)> = None;
                let mut converged_step = false;

                for &damping in &[0.0_f64, 1e-8, 1e-4, 1e-2, 1.0, 100.0] {
                    let Some(delta_af) = fisher_step_on_set(&info, &g_arr, &af, damping) else {
                        continue;
                    };

                    if damping == 0.0 {
                        let crosses_zero = af.iter().enumerate().any(|(loc, &a)| {
                            let xa = phi::at(&xi, a);
                            xa > 0.0 && xa + phi::at(&delta_af, loc) <= 0.0
                        });
                        // Dimensionless Fisher-metric step norm sqrt(g_af^T delta_af / n_eff).
                        let g_dot_d: f64 = af
                            .iter()
                            .enumerate()
                            .map(|(loc, &a)| phi::at(&g_arr, a) * phi::at(&delta_af, loc))
                            .sum();
                        let fisher_step_norm = if g_dot_d.is_finite() && g_dot_d > 0.0 {
                            caladrius_math::sqrt(g_dot_d / n_eff)
                        } else {
                            0.0
                        };
                        if !crosses_zero
                            && !leaves_zero
                            && kkt_cur <= 1e-12
                            && fisher_step_norm <= 1e-12
                        {
                            converged_step = true;
                            break;
                        }
                    }

                    // Candidate step lengths: full step 1.0, exact boundary hit (if any coord crosses 0),
                    // then dyadic halving down to 2^-20.
                    let mut candidates: Vec<f64> = Vec::with_capacity(24);
                    candidates.push(1.0);
                    for (loc, &a) in af.iter().enumerate() {
                        let xa = phi::at(&xi, a);
                        let da = phi::at(&delta_af, loc);
                        if xa > 0.0 && da < 0.0 {
                            let nu_hit = -xa / da;
                            if nu_hit.is_finite() && nu_hit > 0.0 && nu_hit < 1.0 {
                                candidates.push(nu_hit);
                            }
                        }
                    }
                    for halvings in 1..=20_i32 {
                        candidates.push(caladrius_math::ldexp(1.0, -halvings));
                    }

                    let flat_tol = 4.0 * f64::EPSILON * (1.0 + f_cur.abs());
                    for nu in candidates {
                        let mut trial = xi.clone();
                        for (loc, &a) in af.iter().enumerate() {
                            let raw = phi::at(&xi, a) + nu * phi::at(&delta_af, loc);
                            let clamped = if raw > 0.0 { raw } else { 0.0 };
                            phi::put(&mut trial, a, clamped);
                        }
                        if trial
                            .iter()
                            .zip(&xi)
                            .all(|(a, b)| a.to_bits() == b.to_bits())
                        {
                            continue;
                        }
                        if let Some(f_trial) = eval_xi_obj(em, &trial, pairs, n_chains) {
                            let improve = if f_trial < f_cur {
                                true
                            } else if damping == 0.0 && f_trial <= f_cur + flat_tol {
                                // Near the optimum, f_k is flat to machine precision while the
                                // score remains accurate; accept if scale-invariant KKT shrinks.
                                eval_xi_score_info(em, &trial, pairs, n_chains).is_some_and(
                                    |(g_t, info_t)| {
                                        xi_kkt_rel(&trial, &g_t, &info_t, &free_idx, n_eff)
                                            < kkt_cur
                                    },
                                )
                            } else {
                                false
                            };
                            if improve {
                                accepted = Some((trial, f_trial));
                                break;
                            }
                        }
                    }

                    if accepted.is_some() {
                        break;
                    }
                }

                if converged_step {
                    break;
                }
                if let Some((next_xi, next_f)) = accepted {
                    let boundary_changed = af.iter().any(|&a| {
                        let old_v = phi::at(&xi, a);
                        let new_v = phi::at(&next_xi, a);
                        (old_v == 0.0) != (new_v == 0.0)
                    });
                    let bit_same = next_xi
                        .iter()
                        .zip(&xi)
                        .all(|(a, b)| a.to_bits() == b.to_bits());
                    let small_rel_step = af.iter().all(|&a| {
                        let old_v = phi::at(&xi, a);
                        let new_v = phi::at(&next_xi, a);
                        let scale = new_v.abs().max(old_v.abs()).max(f64::MIN_POSITIVE);
                        (new_v - old_v).abs() <= 1e-13 * scale
                    });
                    xi = next_xi;
                    f_cur = next_f;
                    if bit_same || (!boundary_changed && small_rel_step) {
                        // Refresh info and verify scale-invariant KKT before exiting.
                        if let Some((g_fin, info_fin)) =
                            eval_xi_score_info(em, &xi, pairs, n_chains)
                        {
                            last_info = info_fin.clone();
                            have_info = true;
                            let kkt_fin = xi_kkt_rel(&xi, &g_fin, &info_fin, &free_idx, n_eff);
                            if bit_same || kkt_fin <= 1e-9 {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                } else {
                    break;
                }
            }

            if step.annealing_active {
                let factor = if em.is_variance_scale() {
                    TAU_SA
                } else {
                    caladrius_math::sqrt(TAU_SA)
                };
                for &a in &free_idx {
                    let prev_a = phi::at(&prev_xi, a);
                    let cur_a = phi::at(&xi, a);
                    if prev_a.is_finite() && prev_a > 0.0 {
                        phi::put(&mut xi, a, cur_a.max(factor * prev_a));
                    }
                }
            }

            // Defensive positivity guard if both components collapsed or sigma <= 0.
            if eval_xi_obj(em, &xi, pairs, n_chains).is_none() {
                for &a in &free_idx {
                    let v = phi::at(&xi, a);
                    phi::put(&mut xi, a, v.max(floor));
                }
            }

            if let Some((_, info_fin)) = eval_xi_score_info(em, &xi, pairs, n_chains) {
                sa.h_xi = info_fin;
                sa.has_h_xi = true;
            } else if have_info {
                sa.h_xi = last_info;
                sa.has_h_xi = true;
            }
            params.xi = xi;
            Ok(())
        }
        SaemPhase::K2 => {
            let Some((g_arr, info_k)) = eval_xi_score_info(em, &params.xi, pairs, n_chains) else {
                return Ok(());
            };
            for a in 0..2 {
                for b in 0..=a {
                    let v = sa_blend(sa.h_xi.at(a, b), info_k.at(a, b), step.gamma, sa.has_h_xi);
                    sa.h_xi.set(a, b, v);
                    sa.h_xi.set(b, a, v);
                }
            }
            sa.has_h_xi = true;

            let nf = free_idx.len();
            let mut sub_h = Mat::zeros(nf, nf);
            let mut c_vec = Vec::with_capacity(nf);
            let mut l_step = Vec::with_capacity(nf);
            let mut u_step = Vec::with_capacity(nf);
            for (ia, &a) in free_idx.iter().enumerate() {
                let xa = phi::at(&params.xi, a);
                let l_a = if xa > 0.0 { -xa } else { 0.0 };
                c_vec.push(step.gamma * phi::at(&g_arr, a));
                l_step.push(l_a);
                u_step.push(f64::INFINITY);
                for (ib, &b) in free_idx.iter().enumerate() {
                    sub_h.set(ia, ib, sa.h_xi.at(a, b));
                }
            }

            if let Some(h_reg) = regularize_spd_fisher(&sub_h) {
                let full_step = solve_box_qp_linear(&h_reg, &c_vec, &l_step, &u_step);
                if full_step.iter().all(|v| v.is_finite()) {
                    for halvings in 0..=15_i32 {
                        let nu = caladrius_math::ldexp(1.0, -halvings);
                        let mut trial = params.xi.clone();
                        for (loc, &a) in free_idx.iter().enumerate() {
                            let raw = phi::at(&params.xi, a) + nu * phi::at(&full_step, loc);
                            let next = if raw > 0.0 { raw } else { 0.0 };
                            phi::put(&mut trial, a, next);
                        }
                        if eval_xi_obj(em, &trial, pairs, n_chains).is_some() {
                            params.xi = trial;
                            break;
                        }
                    }
                }
            }
            Ok(())
        }
    }
}

// ------------------------------------------------ small dense linear algebra helpers

fn init_inverse_hessian(info: &Mat) -> Mat {
    let d = info.rows();
    let trace: f64 = (0..d).map(|a| info.at(a, a).abs()).sum();
    let mut reg = info.clone();
    for a in 0..d {
        let shift = damped_diag_shift(info.at(a, a).abs(), trace, 1e-6);
        reg.set(a, a, reg.at(a, a) + shift);
    }
    if let Some(l) = dense::cholesky(&reg) {
        let l_inv = dense::lower_inverse(&l);
        let mut h_inv = Mat::zeros(d, d);
        for i in 0..d {
            for j in 0..=i {
                let mut sum = 0.0;
                for k in i..d {
                    sum += l_inv.at(k, i) * l_inv.at(k, j);
                }
                h_inv.set(i, j, sum);
                h_inv.set(j, i, sum);
            }
        }
        if (0..d).all(|i| (0..d).all(|j| h_inv.at(i, j).is_finite())) {
            return h_inv;
        }
    }
    let mut diag = Mat::zeros(d, d);
    for a in 0..d {
        let v = info.at(a, a).abs();
        diag.set(
            a,
            a,
            if v.is_finite() && v > 0.0 {
                1.0 / v
            } else {
                1.0
            },
        );
    }
    diag
}

fn bfgs_inv_update(h: &mut Mat, s: &[f64], y: &[f64]) {
    let p = s.len();
    let ys: f64 = s.iter().zip(y).map(|(&a, &b)| a * b).sum();
    let s_norm = caladrius_math::sqrt(s.iter().map(|&a| a * a).sum());
    let y_norm = caladrius_math::sqrt(y.iter().map(|&a| a * a).sum());
    if !(ys.is_finite() && ys > 1e-12 * s_norm * y_norm && ys > 0.0) {
        return;
    }
    let rho = 1.0 / ys;
    let hy: Vec<f64> = (0..p)
        .map(|i| (0..p).map(|k| h.at(i, k) * phi::at(y, k)).sum())
        .collect();
    let yhy: f64 = y.iter().zip(&hy).map(|(&a, &b)| a * b).sum();
    let mut next = Mat::zeros(p, p);
    for i in 0..p {
        for j in 0..p {
            let v = h.at(i, j)
                - rho * (phi::at(s, i) * phi::at(&hy, j) + phi::at(&hy, i) * phi::at(s, j))
                + (rho * rho * yhy + rho) * phi::at(s, i) * phi::at(s, j);
            if !v.is_finite() {
                return;
            }
            next.set(i, j, v);
        }
    }
    *h = next;
}

/// Solves `(H + D) * delta = g` trying undamped `factor = 0` first and escalating scale-invariant
/// diagonal damping only if `H` is singular, non-SPD, or produces a non-ascent/non-finite step.
fn solve_damped_spd(h: &Mat, g: &[f64]) -> Option<Vec<f64>> {
    let n = h.rows();
    if n == 0 {
        return Some(Vec::new());
    }
    let trace: f64 = (0..n).map(|a| h.at(a, a).abs()).sum();
    for &factor in &[0.0_f64, 1e-8, 1e-6, 1e-4, 1e-2, 1.0, 100.0] {
        let mut reg = h.clone();
        if factor > 0.0 {
            for a in 0..n {
                let shift = damped_diag_shift(h.at(a, a).abs(), trace, factor);
                reg.set(a, a, reg.at(a, a) + shift);
            }
        }
        if let Some(l) = dense::cholesky(&reg) {
            let delta = dense::solve(&l, g);
            if delta.iter().all(|v| v.is_finite()) {
                let dot: f64 = g.iter().zip(&delta).map(|(&a, &b)| a * b).sum();
                if dot.is_finite() && dot >= 0.0 {
                    return Some(delta);
                }
            }
        }
    }
    None
}

/// Returns a strictly SPD regularized copy of the symmetric PSD Fisher matrix `h`, choosing the
/// smallest multiplicative diagonal damping factor in `[0, 1e-12, 1e-8, 1e-4, 1e-2, 1, 100]`
/// for which `dense::cholesky` succeeds (zero damping whenever `h` is already strictly SPD).
fn regularize_spd_fisher(h: &Mat) -> Option<Mat> {
    let p = h.rows();
    if p == 0 {
        return Some(Mat::zeros(0, 0));
    }
    let mut sym = Mat::zeros(p, p);
    let mut trace = 0.0;
    for a in 0..p {
        for b in 0..=a {
            let v = 0.5 * (h.at(a, b) + h.at(b, a));
            if !v.is_finite() {
                return None;
            }
            sym.set(a, b, v);
            sym.set(b, a, v);
        }
        trace += sym.at(a, a).abs();
    }
    if !trace.is_finite() {
        return None;
    }

    for &damping in &[0.0_f64, 1e-12, 1e-8, 1e-4, 1e-2, 1.0, 100.0] {
        let mut reg = sym.clone();
        if damping > 0.0 {
            for a in 0..p {
                let shift = damped_diag_shift(sym.at(a, a).abs(), trace, damping);
                reg.set(a, a, reg.at(a, a) + shift);
            }
        }
        if dense::cholesky(&reg).is_some() {
            return Some(reg);
        }
    }
    None
}

/// Direct primal active-set Cholesky solver for the strictly convex box-constrained QP:
/// `min_{delta in [l_step, u_step]} 0.5 * delta^T H_reg delta - c^T delta`,
/// solved directly in `delta` coordinates (no shift by `H_reg^{-1} c`) so tiny `strict_pos`
/// step boxes retain full IEEE-754 precision and active coordinates properly Schur-complement
/// out of the remaining free coordinates.
///
/// Assumes `l_step[a] <= 0.0 <= u_step[a]` (so `delta = 0` is feasible) and `h_reg` strictly SPD.
fn solve_box_qp_linear(h_reg: &Mat, c: &[f64], l_step: &[f64], u_step: &[f64]) -> Vec<f64> {
    let p = h_reg.rows();
    let mut delta = vec![0.0; p];
    let mut states = Vec::with_capacity(p);
    for a in 0..p {
        let lo = phi::at(l_step, a);
        let hi = phi::at(u_step, a);
        if lo.is_nan() || hi.is_nan() || lo >= hi {
            states.push(BoundState::Fixed);
        } else {
            states.push(BoundState::Free);
        }
    }

    let max_iters = 4 * p + 24;
    let mut last_dropped: Option<usize> = None;

    for _iter in 0..max_iters {
        let free_idx: Vec<usize> = (0..p)
            .filter(|&a| states.get(a).copied() == Some(BoundState::Free))
            .collect();

        if !free_idx.is_empty() {
            let nf = free_idx.len();
            let mut h_ff = Mat::zeros(nf, nf);
            let mut rhs = Vec::with_capacity(nf);
            for (ia, &a) in free_idx.iter().enumerate() {
                for (ib, &b) in free_idx.iter().enumerate() {
                    h_ff.set(ia, ib, h_reg.at(a, b));
                }
                let mut r_a = phi::at(c, a);
                for b in 0..p {
                    if states.get(b).copied() != Some(BoundState::Free) {
                        r_a -= h_reg.at(a, b) * phi::at(&delta, b);
                    }
                }
                rhs.push(r_a);
            }

            let x_f = if let Some(l_ff) = dense::cholesky(&h_ff) {
                let sol = dense::solve(&l_ff, &rhs);
                if sol.iter().all(|v| v.is_finite()) {
                    sol
                } else if let Some(sol_d) = solve_damped_spd(&h_ff, &rhs) {
                    sol_d
                } else {
                    break;
                }
            } else if let Some(sol_d) = solve_damped_spd(&h_ff, &rhs) {
                sol_d
            } else {
                break;
            };

            // Feasibility check along `d = x_f - delta_f` with Bland's rule (smallest index on tie).
            let mut blocking: Option<(f64, usize, BoundState)> = None;
            for (loc, &a) in free_idx.iter().enumerate() {
                let xa_sol = phi::at(&x_f, loc);
                let cur = phi::at(&delta, a);
                let da = xa_sol - cur;
                let lo = phi::at(l_step, a);
                let hi = phi::at(u_step, a);
                let cand = if lo.is_finite() && xa_sol < lo {
                    let alpha = if da < 0.0 {
                        clamp_box((lo - cur) / da, 0.0, 1.0)
                    } else {
                        0.0
                    };
                    Some((alpha, a, BoundState::Lower))
                } else if hi.is_finite() && xa_sol > hi {
                    let alpha = if da > 0.0 {
                        clamp_box((hi - cur) / da, 0.0, 1.0)
                    } else {
                        0.0
                    };
                    Some((alpha, a, BoundState::Upper))
                } else {
                    None
                };
                if let Some((alpha, idx, st)) = cand {
                    let replace = match blocking {
                        None => true,
                        Some((best_a, _, _)) => alpha < best_a,
                    };
                    if replace {
                        blocking = Some((alpha, idx, st));
                    }
                }
            }

            if let Some((alpha, block_a, block_st)) = blocking {
                if alpha == 0.0 && last_dropped == Some(block_a) {
                    let bound_val = match block_st {
                        BoundState::Lower => phi::at(l_step, block_a),
                        BoundState::Upper => phi::at(u_step, block_a),
                        BoundState::Fixed | BoundState::Free => phi::at(&delta, block_a),
                    };
                    phi::put(&mut delta, block_a, bound_val);
                    if let Some(slot) = states.get_mut(block_a) {
                        *slot = block_st;
                    }
                    break;
                }
                for (loc, &a) in free_idx.iter().enumerate() {
                    if a == block_a {
                        let bound_val = match block_st {
                            BoundState::Lower => phi::at(l_step, a),
                            BoundState::Upper => phi::at(u_step, a),
                            BoundState::Fixed | BoundState::Free => phi::at(&delta, a),
                        };
                        phi::put(&mut delta, a, bound_val);
                        if let Some(slot) = states.get_mut(a) {
                            *slot = block_st;
                        }
                    } else {
                        let cur = phi::at(&delta, a);
                        let next = clamp_box(
                            cur + alpha * (phi::at(&x_f, loc) - cur),
                            phi::at(l_step, a),
                            phi::at(u_step, a),
                        );
                        phi::put(&mut delta, a, next);
                    }
                }
                if alpha > 0.0 {
                    last_dropped = None;
                }
                continue;
            }

            // Subproblem minimizer is feasible on all free coordinates.
            for (loc, &a) in free_idx.iter().enumerate() {
                phi::put(
                    &mut delta,
                    a,
                    clamp_box(phi::at(&x_f, loc), phi::at(l_step, a), phi::at(u_step, a)),
                );
            }
        }

        // Exact KKT multiplier check on active non-Fixed bounds: g_qp = H_reg * delta - c.
        let mut drop_cand: Option<(f64, usize)> = None;
        for a in 0..p {
            let st = states.get(a).copied().unwrap_or(BoundState::Fixed);
            if matches!(st, BoundState::Fixed | BoundState::Free) {
                continue;
            }
            let mut h_delta_a = 0.0;
            let mut row_scale = phi::at(c, a).abs();
            for b in 0..p {
                let h_ab = h_reg.at(a, b);
                let d_b = phi::at(&delta, b);
                h_delta_a += h_ab * d_b;
                row_scale += h_ab.abs() * d_b.abs();
            }
            let g_a = h_delta_a - phi::at(c, a);
            let violation = match st {
                BoundState::Lower => -g_a,
                BoundState::Upper => g_a,
                BoundState::Fixed | BoundState::Free => 0.0,
            };
            let tol = 1e-12 * row_scale;
            if violation.is_finite() && violation > tol {
                let h_aa = h_reg.at(a, a);
                let norm_viol = if h_aa.is_finite() && h_aa > 0.0 {
                    violation / caladrius_math::sqrt(h_aa)
                } else {
                    violation
                };
                let replace = match drop_cand {
                    None => true,
                    Some((best_v, _)) => norm_viol > best_v,
                };
                if replace {
                    drop_cand = Some((norm_viol, a));
                }
            }
        }

        if let Some((_, drop_a)) = drop_cand {
            if let Some(slot) = states.get_mut(drop_a) {
                *slot = BoundState::Free;
            }
            last_dropped = Some(drop_a);
        } else {
            break;
        }
    }

    delta
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Bounds;
    use crate::pop::{ModelOptions, PopOptions, PopRequest, SubjectInput};

    fn subj(
        id: &str,
        dose: f64,
        time: &[f64],
        y: &[Option<f64>],
        duration: Option<f64>,
    ) -> SubjectInput {
        SubjectInput {
            id: id.to_string(),
            dose,
            time: time.to_vec(),
            y: y.to_vec(),
            duration,
        }
    }

    fn pk1_iv_setup(
        block: bool,
        error_model: &str,
        error_init: Vec<f64>,
        fixed: BTreeMap<String, f64>,
        bounds: BTreeMap<String, Bounds>,
    ) -> Setup {
        let omega = if block {
            vec![vec![0.16, 0.08], vec![0.08, 0.25]]
        } else {
            vec![vec![0.16, 0.0], vec![0.0, 0.25]]
        };
        let mut initial: BTreeMap<String, f64> = [("cl".to_string(), 1.0), ("v".to_string(), 10.0)]
            .into_iter()
            .collect();
        for key in fixed.keys() {
            initial.remove(key);
        }
        let req = PopRequest {
            model: Some("pk1.iv_bolus".to_string()),
            initial,
            random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
            omega: Some(omega),
            omega_shape: Some(if block { "block" } else { "diagonal" }.to_string()),
            error_model: Some(error_model.to_string()),
            error_init: Some(error_init),
            fixed,
            bounds,
            options: PopOptions::default(),
            subjects: Some(vec![
                subj(
                    "S1",
                    100.0,
                    &[1.0, 2.0, 4.0],
                    &[Some(9.2), Some(8.1), Some(6.4)],
                    None,
                ),
                subj(
                    "S2",
                    100.0,
                    &[1.0, 2.0, 4.0],
                    &[Some(10.4), Some(9.0), Some(7.0)],
                    None,
                ),
                subj(
                    "S3",
                    100.0,
                    &[1.0, 2.0, 4.0],
                    &[Some(7.8), Some(6.5), Some(4.9)],
                    None,
                ),
            ]),
            ..PopRequest::default()
        };
        Setup::new(&req).unwrap()
    }

    #[test]
    fn exponential_family_catalogue_unconstrained_k1_and_k2() {
        for (block, em, init) in [
            (false, "additive", vec![0.5]),
            (true, "proportional", vec![0.1]),
        ] {
            let setup = pk1_iv_setup(block, em, init, BTreeMap::new(), BTreeMap::new());
            let mut params = setup.start.clone();
            let mut sa = SaState::new(&setup);

            // Known particles: 1 chain, 3 subjects, q = 2.
            let p1 = vec![vec![vec![0.1, 2.2], vec![0.3, 2.4], vec![-0.1, 2.0]]];
            sa_and_m_step(
                &setup,
                &p1,
                &mut params,
                &mut sa,
                SaStepConfig {
                    gamma: 1.0,
                    phase: SaemPhase::K1,
                    annealing_active: false,
                },
            )
            .unwrap();

            let want_mu0 = (0.1 + 0.3 - 0.1) / 3.0;
            let want_mu1 = (2.2 + 2.4 + 2.0) / 3.0;
            assert!((sa.s1[0] - want_mu0).abs() < 1e-14);
            assert!((sa.s1[1] - want_mu1).abs() < 1e-14);
            assert!((params.theta["cl"] - caladrius_math::exp(want_mu0)).abs() < 1e-13);
            assert!((params.theta["v"] - caladrius_math::exp(want_mu1)).abs() < 1e-13);

            // Exact empirical covariance of particles.
            let mut want_om = [[0.0; 2]; 2];
            let m = [want_mu0, want_mu1];
            for phi_i in &p1[0] {
                for a in 0..2 {
                    for b in 0..2 {
                        want_om[a][b] += (phi_i[a] - m[a]) * (phi_i[b] - m[b]) / 3.0;
                    }
                }
            }
            let om = params.omega();
            assert!((om.at(0, 0) - want_om[0][0]).abs() < 1e-13);
            assert!((om.at(1, 1) - want_om[1][1]).abs() < 1e-13);
            if block {
                assert!((om.at(0, 1) - want_om[0][1]).abs() < 1e-13);
            } else {
                assert_eq!(om.at(0, 1), 0.0);
            }

            // Direct variance-scale xi[0] == s3 (NO sqrt).
            assert!((params.xi[0] - sa.s3).abs() < 1e-14);

            // K2 step with gamma = 0.5 blends s1 = 0.5 * prev + 0.5 * curr.
            let prev_s1 = sa.s1.clone();
            let p2 = vec![vec![vec![0.4, 2.5], vec![0.5, 2.6], vec![0.0, 2.1]]];
            sa_and_m_step(
                &setup,
                &p2,
                &mut params,
                &mut sa,
                SaStepConfig {
                    gamma: 0.5,
                    phase: SaemPhase::K2,
                    annealing_active: false,
                },
            )
            .unwrap();
            let curr_m0 = (0.4 + 0.5 + 0.0) / 3.0;
            let curr_m1 = (2.5 + 2.6 + 2.1) / 3.0;
            assert!((sa.s1[0] - (0.5 * prev_s1[0] + 0.5 * curr_m0)).abs() < 1e-14);
            assert!((sa.s1[1] - (0.5 * prev_s1[1] + 0.5 * curr_m1)).abs() < 1e-14);
        }
    }

    #[test]
    fn block_mu_qp_with_fixed_and_bounded_component_satisfies_exact_kkt() {
        // Correlated 2x2 block Omega: Omega = [[0.16, 0.08], [0.08, 0.25]].
        // Fix `cl` at 1.0 (mu_0 = 0.0), while particle mean s1 = [0.5, 2.0].
        // Exact conditional minimizer of (mu - s1)^T Omega^{-1} (mu - s1) at fixed mu_0:
        // mu_1* = s1_1 + (Omega_10 / Omega_00) * (mu_0 - s1_0) = 2.0 + (0.08/0.16)*(0.0 - 0.5) = 1.75.
        let mut fixed = BTreeMap::new();
        fixed.insert("cl".to_string(), 1.0);
        let setup = pk1_iv_setup(true, "additive", vec![0.4], fixed, BTreeMap::new());
        let mut params = setup.start.clone();
        let fixed_cl_bits = params.theta["cl"].to_bits();
        let mut sa = SaState::new(&setup);

        let particles = vec![vec![vec![0.4, 1.9], vec![0.5, 2.0], vec![0.6, 2.1]]];
        sa_and_m_step(
            &setup,
            &particles,
            &mut params,
            &mut sa,
            SaStepConfig {
                gamma: 1.0,
                phase: SaemPhase::K1,
                annealing_active: false,
            },
        )
        .unwrap();

        // Fixed cl stays bit-identical; v moves to exact conditional optimum exp(1.75).
        assert_eq!(params.theta["cl"].to_bits(), fixed_cl_bits);
        let mu1 = caladrius_math::log(params.theta["v"]);
        assert!((mu1 - 1.75).abs() < 1e-12, "mu1={mu1} want=1.75");
        assert!(dense::cholesky(&params.omega()).is_some());

        // Same test with an active upper bound on cl: cl <= 1.0 (mu_0 <= 0.0) and s1 = [0.5, 2.0].
        let mut bounds = BTreeMap::new();
        bounds.insert(
            "cl".to_string(),
            Bounds {
                lower: Some(0.1),
                upper: Some(1.0),
            },
        );
        let setup_b = pk1_iv_setup(true, "additive", vec![0.4], BTreeMap::new(), bounds);
        let mut params_b = setup_b.start.clone();
        let mut sa_b = SaState::new(&setup_b);
        sa_and_m_step(
            &setup_b,
            &particles,
            &mut params_b,
            &mut sa_b,
            SaStepConfig {
                gamma: 1.0,
                phase: SaemPhase::K1,
                annealing_active: false,
            },
        )
        .unwrap();
        assert!((params_b.theta["cl"] - 1.0).abs() < 1e-13);
        let mu1_b = caladrius_math::log(params_b.theta["v"]);
        assert!((mu1_b - 1.75).abs() < 1e-12, "mu1_b={mu1_b} want=1.75");
    }

    #[test]
    fn fixed_omega_partial_diagonal_and_full_block_are_preserved() {
        // Partial diagonal fix: fix omega.cl = 0.16, leave omega.v free.
        let mut fixed_diag = BTreeMap::new();
        fixed_diag.insert("omega.cl".to_string(), 0.16);
        let setup_d = pk1_iv_setup(false, "additive", vec![0.4], fixed_diag, BTreeMap::new());
        let mut params_d = setup_d.start.clone();
        let held_before = params_d.omega_held.clone();
        let l00_before = params_d.l.at(0, 0).to_bits();
        let mut sa_d = SaState::new(&setup_d);
        let particles = vec![vec![vec![0.0, 2.0], vec![0.2, 2.5], vec![-0.2, 1.5]]];
        sa_and_m_step(
            &setup_d,
            &particles,
            &mut params_d,
            &mut sa_d,
            SaStepConfig {
                gamma: 1.0,
                phase: SaemPhase::K1,
                annealing_active: false,
            },
        )
        .unwrap();
        assert_eq!(params_d.l.at(0, 0).to_bits(), l00_before);
        let h_after = params_d.omega_held.as_ref().unwrap();
        let h_before = held_before.as_ref().unwrap();
        for i in 0..2 {
            for j in 0..2 {
                assert_eq!(h_after.at(i, j).to_bits(), h_before.at(i, j).to_bits());
            }
        }
        assert!((params_d.omega().at(0, 0) - 0.16).abs() < 1e-15);
        // Free omega.v updated to variance of [2.0, 2.5, 1.5] = 0.5 / 3.
        assert!((params_d.omega().at(1, 1) - (0.5 / 3.0)).abs() < 1e-12);

        // Full block fix: fix both variances (fixes entire block in Caladrius).
        let mut fixed_blk = BTreeMap::new();
        fixed_blk.insert("omega.cl".to_string(), 0.16);
        fixed_blk.insert("omega.v".to_string(), 0.25);
        let setup_b = pk1_iv_setup(true, "additive", vec![0.4], fixed_blk, BTreeMap::new());
        let mut params_b = setup_b.start.clone();
        let l_before = params_b.l.clone();
        let om_before = params_b.omega();
        let mut sa_b = SaState::new(&setup_b);
        sa_and_m_step(
            &setup_b,
            &particles,
            &mut params_b,
            &mut sa_b,
            SaStepConfig {
                gamma: 1.0,
                phase: SaemPhase::K1,
                annealing_active: true,
            },
        )
        .unwrap();
        assert_eq!(params_b.l, l_before);
        assert_eq!(params_b.omega(), om_before);
    }

    #[test]
    fn simulated_annealing_k1_half_and_rank_deficient_spd_guard() {
        // Diagonal & Block annealing on vs off + rank-deficient identical particles.
        for block in [false, true] {
            let setup = pk1_iv_setup(
                block,
                "additive",
                vec![0.4],
                BTreeMap::new(),
                BTreeMap::new(),
            );
            let mut params = setup.start.clone();
            let prev_om = params.omega();
            let prev_lmin = linalg::symmetric_eigenvalues(&prev_om)
                .last()
                .copied()
                .unwrap();
            let mut sa = SaState::new(&setup);

            // Identical particles -> raw Omega is identically zero (rank 0).
            let collapsed = vec![vec![vec![0.1, 2.3], vec![0.1, 2.3], vec![0.1, 2.3]]];

            // With annealing active (k <= K1/2): variances floored at TAU_SA * prev.
            sa_and_m_step(
                &setup,
                &collapsed,
                &mut params,
                &mut sa,
                SaStepConfig {
                    gamma: 1.0,
                    phase: SaemPhase::K1,
                    annealing_active: true,
                },
            )
            .unwrap();
            let om_sa = params.omega();
            if !block {
                assert!((om_sa.at(0, 0) - TAU_SA * prev_om.at(0, 0)).abs() < 1e-13);
                assert!((om_sa.at(1, 1) - TAU_SA * prev_om.at(1, 1)).abs() < 1e-13);
            } else {
                let eigs = linalg::symmetric_eigenvalues(&om_sa);
                assert!((eigs[1] - TAU_SA * prev_lmin).abs() < 1e-12);
            }

            // At k = K1/2 + 1 (annealing off): collapses cleanly to eps_omega while remaining SPD.
            sa_and_m_step(
                &setup,
                &collapsed,
                &mut params,
                &mut sa,
                SaStepConfig {
                    gamma: 1.0,
                    phase: SaemPhase::K1,
                    annealing_active: false,
                },
            )
            .unwrap();
            let om_off = params.omega();
            assert!(dense::cholesky(&om_off).is_some());
            let l_inv = params.l_inv();
            assert!((0..2).all(|i| (0..2).all(|j| l_inv.at(i, j).is_finite())));
            assert!(om_off.at(0, 0) < 1e-10 && om_off.at(0, 0) > 0.0);
        }
    }

    #[test]
    fn identity_linear_additive_exact_and_constrained_qp_and_non_additive() {
        let make_lin = |em: &str,
                        err_init: Vec<f64>,
                        z_powers: Vec<u32>,
                        fixed: BTreeMap<String, f64>,
                        bounds: BTreeMap<String, Bounds>| {
            let mut initial: BTreeMap<String, f64> =
                [("theta1".to_string(), 0.0), ("theta2".to_string(), 1.0)]
                    .into_iter()
                    .collect();
            for key in fixed.keys() {
                initial.remove(key);
            }
            let req = PopRequest {
                model: Some("identity_linear".to_string()),
                initial,
                random_effects: Some(vec!["e1".to_string()]),
                omega: Some(vec![vec![0.25]]),
                omega_shape: Some("diagonal".to_string()),
                error_model: Some(em.to_string()),
                error_init: Some(err_init),
                model_options: ModelOptions {
                    z_powers: Some(z_powers),
                },
                fixed,
                bounds,
                options: PopOptions::default(),
                subjects: Some(vec![
                    // True: y = 2.0 + 3.0 * t + eta_i * t^z + eps_ij
                    // With z=0: S1 phi0=2.5 (eta=0.5), eps=[0.1, -0.1, 0.0]
                    subj(
                        "S1",
                        1.0,
                        &[1.0, 2.0, 3.0],
                        &[Some(5.6), Some(8.4), Some(11.5)],
                        None,
                    ),
                    // With z=0: S2 phi0=1.5 (eta=-0.5), eps=[-0.1, 0.1, 0.0]
                    subj(
                        "S2",
                        1.0,
                        &[1.0, 2.0, 3.0],
                        &[Some(4.4), Some(7.6), Some(10.5)],
                        None,
                    ),
                ]),
                ..PopRequest::default()
            };
            Setup::new(&req).unwrap()
        };

        // 1. Centered z_powers = [0]: phi_0 = theta1 + eta_0 = [2.5, 1.5], exact recovery of (theta1, theta2, Omega, a^2).
        let setup = make_lin(
            "additive",
            vec![0.5],
            vec![0],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        let mut params = setup.start.clone();
        let mut sa = SaState::new(&setup);
        let centered_particles = vec![vec![vec![2.5], vec![1.5]]];
        sa_and_m_step(
            &setup,
            &centered_particles,
            &mut params,
            &mut sa,
            SaStepConfig {
                gamma: 1.0,
                phase: SaemPhase::K1,
                annealing_active: false,
            },
        )
        .unwrap();
        assert!((params.theta["theta1"] - 2.0).abs() < 1e-12);
        assert!((params.theta["theta2"] - 3.0).abs() < 1e-12);
        assert!((params.omega().at(0, 0) - 0.25).abs() < 1e-12);
        // SSR = 0.01 + 0.01 + 0 + 0.01 + 0.01 + 0 = 0.04, N = 6 -> var = 0.04 / 6.
        assert!((params.xi[0] - (0.04 / 6.0)).abs() < 1e-12);

        // 2. Uncentered z_powers = [2] (neither theta1 nor theta2 centered):
        //    S1 y = 2 + 3*t + 0.0*t^2 + eps (use zero particles -> exact y = 2 + 3t + eps).
        //    Fixed theta1 = 0.0 -> exact constrained QP sets theta2 = b1 / a11 = 108 / 28 != 3.0!
        let zero_particles = vec![vec![vec![0.0], vec![0.0]]];
        let mut fixed = BTreeMap::new();
        fixed.insert("theta1".to_string(), 0.0);
        let setup_f = make_lin("additive", vec![0.5], vec![2], fixed, BTreeMap::new());
        let mut params_f = setup_f.start.clone();
        let mut sa_f = SaState::new(&setup_f);
        sa_and_m_step(
            &setup_f,
            &zero_particles,
            &mut params_f,
            &mut sa_f,
            SaStepConfig {
                gamma: 1.0,
                phase: SaemPhase::K1,
                annealing_active: false,
            },
        )
        .unwrap();
        assert_eq!(params_f.theta["theta1"], 0.0);
        assert!((params_f.theta["theta2"] - (108.0 / 28.0)).abs() < 1e-12);

        // 3. Bounded theta1 <= 0.0 on uncentered z_powers = [2]: exact 2x2 constrained CCD QP
        //    gives theta1 = 0.0, theta2 = 108/28 (proving QP differs from naive clamping!).
        let mut bounds = BTreeMap::new();
        bounds.insert(
            "theta1".to_string(),
            Bounds {
                lower: Some(-5.0),
                upper: Some(0.0),
            },
        );
        let setup_b = make_lin("additive", vec![0.5], vec![2], BTreeMap::new(), bounds);
        let mut params_b = setup_b.start.clone();
        let mut sa_b = SaState::new(&setup_b);
        sa_and_m_step(
            &setup_b,
            &zero_particles,
            &mut params_b,
            &mut sa_b,
            SaStepConfig {
                gamma: 1.0,
                phase: SaemPhase::K1,
                annealing_active: false,
            },
        )
        .unwrap();
        assert_eq!(params_b.theta["theta1"], 0.0);
        assert!((params_b.theta["theta2"] - (108.0 / 28.0)).abs() < 1e-12);

        // 4. IdentityLinear + Proportional routes uncentered theta2 through non-IIV solver cleanly.
        let setup_p = make_lin(
            "proportional",
            vec![0.1],
            vec![0],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        let mut params_p = setup_p.start.clone();
        params_p.theta.insert("theta1".to_string(), 1.5);
        params_p.theta.insert("theta2".to_string(), 2.5);
        let mut sa_p = SaState::new(&setup_p);
        sa_and_m_step(
            &setup_p,
            &centered_particles,
            &mut params_p,
            &mut sa_p,
            SaStepConfig {
                gamma: 1.0,
                phase: SaemPhase::K1,
                annealing_active: false,
            },
        )
        .unwrap();
        assert!((params_p.theta["theta1"] - 2.0).abs() < 1e-12);
        assert!((params_p.theta["theta2"] - 3.0).abs() < 0.05);
    }

    #[test]
    fn non_iiv_oral_ka_tlag_and_infusion_duration_k1_bfgs_and_k2_fisher_rm() {
        use caladrius_models::ModelId;

        // 1. pk1.oral_1 with non-IIV `ka` (true ka = 1.8, starting ka = 0.7).
        let true_p: BTreeMap<String, f64> = [
            ("cl".to_string(), 1.5),
            ("v".to_string(), 12.0),
            ("ka".to_string(), 1.8),
        ]
        .into_iter()
        .collect();
        let times = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0];
        let y_s1 = ModelId::Oral1.predict(100.0, &true_p, &times).unwrap();
        let mut p_s2 = true_p.clone();
        p_s2.insert("cl".to_string(), 1.5 * caladrius_math::exp(0.2));
        p_s2.insert("v".to_string(), 12.0 * caladrius_math::exp(-0.15));
        let y_s2 = ModelId::Oral1.predict(100.0, &p_s2, &times).unwrap();

        let req = PopRequest {
            model: Some("pk1.oral_1".to_string()),
            initial: [
                ("cl".to_string(), 1.5),
                ("v".to_string(), 12.0),
                ("ka".to_string(), 0.7),
            ]
            .into_iter()
            .collect(),
            random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
            omega: Some(vec![vec![0.1, 0.0], vec![0.0, 0.1]]),
            error_model: Some("additive".to_string()),
            error_init: Some(vec![0.2]),
            options: PopOptions::default(),
            subjects: Some(vec![
                subj(
                    "S1",
                    100.0,
                    &times,
                    &y_s1.iter().map(|&v| Some(v)).collect::<Vec<_>>(),
                    None,
                ),
                subj(
                    "S2",
                    100.0,
                    &times,
                    &y_s2.iter().map(|&v| Some(v)).collect::<Vec<_>>(),
                    None,
                ),
            ]),
            ..PopRequest::default()
        };
        let setup = Setup::new(&req).unwrap();
        let mut params = setup.start.clone();
        let mut sa = SaState::new(&setup);
        let particles = vec![vec![
            vec![caladrius_math::log(1.5), caladrius_math::log(12.0)],
            vec![
                caladrius_math::log(1.5) + 0.2,
                caladrius_math::log(12.0) - 0.15,
            ],
        ]];

        // Run a few K1 steps -> ka converges to 1.8 monotonically.
        let mut prev_ka = params.theta["ka"];
        for _ in 0..4 {
            sa_and_m_step(
                &setup,
                &particles,
                &mut params,
                &mut sa,
                SaStepConfig {
                    gamma: 1.0,
                    phase: SaemPhase::K1,
                    annealing_active: false,
                },
            )
            .unwrap();
            let cur_ka = params.theta["ka"];
            assert!((cur_ka - 1.8).abs() <= (prev_ka - 1.8).abs() + 1e-10);
            prev_ka = cur_ka;
        }
        assert!(
            (params.theta["ka"] - 1.8).abs() < 1e-4,
            "ka={}",
            params.theta["ka"]
        );

        // K2 Fisher-RM from perturbed ka = 1.4 (with fresh SaState matching xi = 0.04)
        // moves smoothly toward 1.8.
        let mut sa_k2 = SaState::new(&setup);
        params.theta.insert("ka".to_string(), 1.4);
        params.xi[0] = 0.04;
        for k in 1..=20_u32 {
            let gamma = 1.0 / f64::from(k + 1);
            sa_and_m_step(
                &setup,
                &particles,
                &mut params,
                &mut sa_k2,
                SaStepConfig {
                    gamma,
                    phase: SaemPhase::K2,
                    annealing_active: false,
                },
            )
            .unwrap();
        }
        assert!(
            (params.theta["ka"] - 1.8).abs() < 0.05,
            "K2 ka={}",
            params.theta["ka"]
        );

        // 2. pk1.oral_1_lag with `tlag` hitting lower bound 0.0 cleanly (true tlag = 0.0, start = 0.1).
        let req_lag = PopRequest {
            model: Some("pk1.oral_1_lag".to_string()),
            initial: [
                ("cl".to_string(), 1.5),
                ("v".to_string(), 12.0),
                ("tlag".to_string(), 0.1),
            ]
            .into_iter()
            .collect(),
            fixed: [("ka".to_string(), 1.8)].into_iter().collect(),
            random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
            omega: Some(vec![vec![0.1, 0.0], vec![0.0, 0.1]]),
            error_model: Some("additive".to_string()),
            error_init: Some(vec![0.2]),
            options: PopOptions::default(),
            subjects: Some(vec![
                subj(
                    "S1",
                    100.0,
                    &times,
                    &y_s1.iter().map(|&v| Some(v)).collect::<Vec<_>>(),
                    None,
                ),
                subj(
                    "S2",
                    100.0,
                    &times,
                    &y_s2.iter().map(|&v| Some(v)).collect::<Vec<_>>(),
                    None,
                ),
            ]),
            ..PopRequest::default()
        };
        let setup_lag = Setup::new(&req_lag).unwrap();
        let mut params_lag = setup_lag.start.clone();
        let fixed_ka_bits = params_lag.theta["ka"].to_bits();
        let mut sa_lag = SaState::new(&setup_lag);
        for _ in 0..5 {
            sa_and_m_step(
                &setup_lag,
                &particles,
                &mut params_lag,
                &mut sa_lag,
                SaStepConfig {
                    gamma: 1.0,
                    phase: SaemPhase::K1,
                    annealing_active: false,
                },
            )
            .unwrap();
        }
        assert_eq!(params_lag.theta["ka"].to_bits(), fixed_ka_bits);
        assert!(
            params_lag.theta["tlag"] >= 0.0 && params_lag.theta["tlag"] < 1e-3,
            "tlag={}",
            params_lag.theta["tlag"]
        );

        // 3. pk1.iv_infusion with per-subject duration & non-IIV `v` (only `cl` has IIV).
        let mut p_inf1: BTreeMap<String, f64> = [
            ("cl".to_string(), 1.2),
            ("v".to_string(), 10.0),
            ("dur".to_string(), 1.0),
        ]
        .into_iter()
        .collect();
        let t_inf = [0.5, 1.0, 2.0, 6.0];
        let y_inf1 = ModelId::IvInfusion.predict(100.0, &p_inf1, &t_inf).unwrap();
        p_inf1.insert("dur".to_string(), 2.0);
        let y_inf2 = ModelId::IvInfusion.predict(100.0, &p_inf1, &t_inf).unwrap();
        let req_inf = PopRequest {
            model: Some("pk1.iv_infusion".to_string()),
            initial: [("cl".to_string(), 1.2), ("v".to_string(), 7.0)]
                .into_iter()
                .collect(),
            random_effects: Some(vec!["cl".to_string()]),
            omega: Some(vec![vec![0.1]]),
            error_model: Some("additive".to_string()),
            error_init: Some(vec![0.2]),
            options: PopOptions::default(),
            subjects: Some(vec![
                subj(
                    "S1",
                    100.0,
                    &t_inf,
                    &y_inf1.iter().map(|&v| Some(v)).collect::<Vec<_>>(),
                    Some(1.0),
                ),
                subj(
                    "S2",
                    100.0,
                    &t_inf,
                    &y_inf2.iter().map(|&v| Some(v)).collect::<Vec<_>>(),
                    Some(2.0),
                ),
            ]),
            ..PopRequest::default()
        };
        let setup_inf = Setup::new(&req_inf).unwrap();
        let mut params_inf = setup_inf.start.clone();
        let mut sa_inf = SaState::new(&setup_inf);
        let p_inf = vec![vec![
            vec![caladrius_math::log(1.2)],
            vec![caladrius_math::log(1.2)],
        ]];
        for _ in 0..4 {
            sa_and_m_step(
                &setup_inf,
                &p_inf,
                &mut params_inf,
                &mut sa_inf,
                SaStepConfig {
                    gamma: 1.0,
                    phase: SaemPhase::K1,
                    annealing_active: false,
                },
            )
            .unwrap();
        }
        assert!(
            (params_inf.theta["v"] - 10.0).abs() < 1e-4,
            "infusion non-IIV v={}",
            params_inf.theta["v"]
        );
    }

    #[test]
    fn combined_and_combined_sd_score_fd_parity_one_step_heron_kkt_and_boundaries() {
        let pairs: Vec<(f64, f64)> = vec![
            (1.3, 1.0),
            (0.6, 1.0),
            (2.8, 2.5),
            (2.1, 2.5),
            (11.4, 10.0),
            (8.7, 10.0),
            (23.2, 20.0),
            (17.1, 20.0),
        ];

        // 1. Score matches central FD of ell_bar_k = -0.5 * f_k to < 1e-7.
        for (em, xi) in [
            (ErrorModel::Combined, [0.25, 0.04]),
            (ErrorModel::CombinedSd, [0.5, 0.2]),
        ] {
            let (g, _info) = eval_xi_score_info(em, &xi, &pairs, 1).unwrap();
            let h = 1e-6;
            for k in 0..2 {
                let mut xp = xi;
                let mut xm = xi;
                xp[k] += h;
                xm[k] -= h;
                let lp = -0.5 * eval_xi_obj(em, &xp, &pairs, 1).unwrap();
                let lm = -0.5 * eval_xi_obj(em, &xm, &pairs, 1).unwrap();
                let fd = (lp - lm) / (2.0 * h);
                assert!(
                    (g[k] - fd).abs() < 1e-7,
                    "{em:?} k={k} analytic={} fd={fd}",
                    g[k]
                );
            }
        }

        // 2. Regression test against factor-of-2 bug: 1D pure-additive (`b = 0` fixed).
        // Combined: 1 exact step lands on A_new = s^2.
        // CombinedSd: 1 exact step lands on Heron step a_new = 0.5 * (a + s^2 / a).
        let s2 = pairs.iter().map(|&(y, yh)| sq(y - yh)).sum::<f64>() / (pairs.len() as f64);
        let a_init = 0.8_f64;
        let xi_c = [a_init * a_init, 0.0];
        let (gc, ic) = eval_xi_score_info(ErrorModel::Combined, &xi_c, &pairs, 1).unwrap();
        let dc = fisher_step_on_set(&ic, &gc, &[0], 0.0).unwrap();
        let a2_next = xi_c[0] + dc[0];
        assert!(
            (a2_next - s2).abs() < 1e-12,
            "Combined 1-step={a2_next} want={s2}"
        );

        let xi_sd = [a_init, 0.0];
        let (gsd, isd) = eval_xi_score_info(ErrorModel::CombinedSd, &xi_sd, &pairs, 1).unwrap();
        let dsd = fisher_step_on_set(&isd, &gsd, &[0], 0.0).unwrap();
        let a_next = xi_sd[0] + dsd[0];
        let want_heron = 0.5 * (a_init + s2 / a_init);
        assert!(
            (a_next - want_heron).abs() < 1e-12,
            "CombinedSd 1-step={a_next} want_heron={want_heron}"
        );

        // 3. 2D interior optimum KKT < 1e-9 for both Combined and CombinedSd.
        for em in [ErrorModel::Combined, ErrorModel::CombinedSd] {
            let setup = pk1_iv_setup(
                false,
                em.id(),
                vec![0.3, 0.15],
                BTreeMap::new(),
                BTreeMap::new(),
            );
            let mut params = setup.start.clone();
            let mut sa = SaState::new(&setup);
            let step = SaStepConfig {
                gamma: 1.0,
                phase: SaemPhase::K1,
                annealing_active: false,
            };
            update_combined_xi(&setup, &pairs, 1, &mut params, &mut sa, step).unwrap();
            let (g_fin, _) = eval_xi_score_info(em, &params.xi, &pairs, 1).unwrap();
            assert!(
                params.xi[0] > 0.0 && params.xi[1] > 0.0,
                "{em:?} xi={:?}",
                params.xi
            );
            assert!(
                g_fin[0].abs().max(g_fin[1].abs()) < 1e-9,
                "{em:?} g_fin={g_fin:?}"
            );
        }

        // 4a. Strictly active pure-proportional boundary (g[0] < 0 at xi[0] == 0):
        //     must land on exact xi[0] == 0.0, xi[1] > 0.0, g[0] < 0.0, |g[1]| < 1e-9.
        let active_prop_pairs: Vec<(f64, f64)> = vec![
            (1.05, 1.0),
            (0.95, 1.0),
            (5.5, 5.0),
            (4.5, 5.0),
            (23.0, 20.0),
            (17.0, 20.0),
        ];
        for em in [ErrorModel::Combined, ErrorModel::CombinedSd] {
            let setup = pk1_iv_setup(
                false,
                em.id(),
                vec![0.2, 0.2],
                BTreeMap::new(),
                BTreeMap::new(),
            );
            let mut params = setup.start.clone();
            let mut sa = SaState::new(&setup);
            update_combined_xi(
                &setup,
                &active_prop_pairs,
                1,
                &mut params,
                &mut sa,
                SaStepConfig {
                    gamma: 1.0,
                    phase: SaemPhase::K1,
                    annealing_active: false,
                },
            )
            .unwrap();
            let (g_fin, _) = eval_xi_score_info(em, &params.xi, &active_prop_pairs, 1).unwrap();
            assert_eq!(
                params.xi[0], 0.0,
                "{em:?} expected xi[0]==0, got {:?}",
                params.xi
            );
            assert!(params.xi[1] > 0.0);
            assert!(g_fin[0] < 0.0, "{em:?} g[0]={}", g_fin[0]);
            assert!(g_fin[1].abs() < 1e-9, "{em:?} g[1]={}", g_fin[1]);
        }

        // 4b. Tangent constant-CV proportional data (|r|/yhat == 0.1 everywhere):
        //     converges to xi[0] == 0.0 (to machine precision), xi[1] == 0.01 / 0.1, KKT < 1e-9.
        let tangent_prop_pairs: Vec<(f64, f64)> = vec![
            (1.1, 1.0),
            (0.9, 1.0),
            (5.5, 5.0),
            (4.5, 5.0),
            (22.0, 20.0),
            (18.0, 20.0),
        ];
        for em in [ErrorModel::Combined, ErrorModel::CombinedSd] {
            let setup = pk1_iv_setup(
                false,
                em.id(),
                vec![0.2, 0.2],
                BTreeMap::new(),
                BTreeMap::new(),
            );
            let mut params = setup.start.clone();
            let mut sa = SaState::new(&setup);
            update_combined_xi(
                &setup,
                &tangent_prop_pairs,
                1,
                &mut params,
                &mut sa,
                SaStepConfig {
                    gamma: 1.0,
                    phase: SaemPhase::K1,
                    annealing_active: false,
                },
            )
            .unwrap();
            let (g_fin, _) = eval_xi_score_info(em, &params.xi, &tangent_prop_pairs, 1).unwrap();
            assert!(params.xi[0] <= 1e-12, "{em:?} xi={:?}", params.xi);
            assert!(params.xi[1] > 0.0);
            assert!(
                g_fin[0].abs().max(g_fin[1].abs()) < 1e-9,
                "{em:?} g_fin={g_fin:?}"
            );
        }

        // 5. Data containing yhat == 0, y > 0 must keep xi[0] > 0 so sigma > 0 everywhere.
        let zero_yhat_pairs: Vec<(f64, f64)> = vec![
            (0.05, 0.0),
            (1.1, 1.0),
            (0.9, 1.0),
            (11.0, 10.0),
            (9.0, 10.0),
        ];
        for em in [ErrorModel::Combined, ErrorModel::CombinedSd] {
            let setup = pk1_iv_setup(
                false,
                em.id(),
                vec![0.2, 0.2],
                BTreeMap::new(),
                BTreeMap::new(),
            );
            let mut params = setup.start.clone();
            let mut sa = SaState::new(&setup);
            update_combined_xi(
                &setup,
                &zero_yhat_pairs,
                1,
                &mut params,
                &mut sa,
                SaStepConfig {
                    gamma: 1.0,
                    phase: SaemPhase::K1,
                    annealing_active: false,
                },
            )
            .unwrap();
            assert!(params.xi[0] > 0.0);
            assert!(eval_xi_obj(em, &params.xi, &zero_yhat_pairs, 1).is_some());
        }

        // 6. fixed_xi combinations [true, false], [false, true], [true, true] stay bit-identical.
        let fix_cases: [BTreeMap<String, f64>; 3] = [
            [("a".to_string(), 0.25)].into_iter().collect(),
            [("b".to_string(), 0.12)].into_iter().collect(),
            [("a".to_string(), 0.25), ("b".to_string(), 0.12)]
                .into_iter()
                .collect(),
        ];
        for fixed in fix_cases {
            let fix_a = fixed.contains_key("a");
            let fix_b = fixed.contains_key("b");
            let setup = pk1_iv_setup(false, "combined", vec![0.25, 0.12], fixed, BTreeMap::new());
            let mut params = setup.start.clone();
            let init_bits = [params.xi[0].to_bits(), params.xi[1].to_bits()];
            let mut sa = SaState::new(&setup);
            update_combined_xi(
                &setup,
                &pairs,
                1,
                &mut params,
                &mut sa,
                SaStepConfig {
                    gamma: 1.0,
                    phase: SaemPhase::K1,
                    annealing_active: false,
                },
            )
            .unwrap();
            if fix_a {
                assert_eq!(params.xi[0].to_bits(), init_bits[0]);
            }
            if fix_b {
                assert_eq!(params.xi[1].to_bits(), init_bits[1]);
            }
        }
    }

    #[test]
    fn zero_observation_subject_produces_identical_mstep_updates() {
        let base_req = PopRequest {
            model: Some("pk1.iv_bolus".to_string()),
            initial: [("cl".to_string(), 1.0), ("v".to_string(), 10.0)]
                .into_iter()
                .collect(),
            random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
            omega: Some(vec![vec![0.1, 0.0], vec![0.0, 0.1]]),
            error_model: Some("additive".to_string()),
            error_init: Some(vec![0.3]),
            options: PopOptions::default(),
            subjects: Some(vec![
                subj(
                    "S1",
                    100.0,
                    &[1.0, 2.0, 4.0],
                    &[Some(9.2), Some(8.1), Some(6.4)],
                    None,
                ),
                subj(
                    "S2",
                    100.0,
                    &[1.0, 2.0, 4.0],
                    &[Some(10.1), Some(8.8), Some(6.8)],
                    None,
                ),
            ]),
            ..PopRequest::default()
        };
        let mut with_empty_req = base_req.clone();
        with_empty_req.subjects.as_mut().unwrap().push(subj(
            "S_EMPTY",
            100.0,
            &[1.0, 2.0],
            &[None, None],
            None,
        ));

        let setup_a = Setup::new(&base_req).unwrap();
        let setup_b = Setup::new(&with_empty_req).unwrap();
        let mut params_a = setup_a.start.clone();
        let mut params_b = setup_b.start.clone();
        let mut sa_a = SaState::new(&setup_a);
        let mut sa_b = SaState::new(&setup_b);

        let p_a = vec![vec![vec![0.1, 2.2], vec![-0.1, 2.4]]];
        // Give the empty subject a wild finite particle to prove it is completely ignored.
        let p_b = vec![vec![vec![0.1, 2.2], vec![-0.1, 2.4], vec![99.0, -99.0]]];

        let cfg = SaStepConfig {
            gamma: 1.0,
            phase: SaemPhase::K1,
            annealing_active: false,
        };
        sa_and_m_step(&setup_a, &p_a, &mut params_a, &mut sa_a, cfg).unwrap();
        sa_and_m_step(&setup_b, &p_b, &mut params_b, &mut sa_b, cfg).unwrap();

        assert_eq!(
            params_a.theta["cl"].to_bits(),
            params_b.theta["cl"].to_bits()
        );
        assert_eq!(params_a.theta["v"].to_bits(), params_b.theta["v"].to_bits());
        assert_eq!(params_a.xi[0].to_bits(), params_b.xi[0].to_bits());
        for i in 0..2 {
            for j in 0..2 {
                assert_eq!(
                    params_a.omega().at(i, j).to_bits(),
                    params_b.omega().at(i, j).to_bits()
                );
            }
        }
        // Mis-sized particle is cleanly rejected by `predict_particle`.
        assert!(
            predict_particle(&setup_a, &params_a.theta, &setup_a.subjects[0], &[0.1]).is_none()
        );
        assert!(
            predict_particle(
                &setup_a,
                &params_a.theta,
                &setup_a.subjects[0],
                &[0.1, 2.2, 0.0]
            )
            .is_none()
        );
    }

    #[test]
    fn f1_block_mu_active_set_qp_ill_conditioned_3x3_cases_a_and_b() {
        let make_omega = |eps: f64| -> (Vec<Vec<f64>>, Mat) {
            let mut l = Mat::zeros(3, 3);
            l.set(0, 0, 1.0);
            l.set(1, 0, 0.5);
            l.set(1, 1, 0.866);
            l.set(2, 0, 0.5);
            l.set(2, 1, 0.866);
            l.set(2, 2, eps);
            let mut om = vec![vec![0.0; 3]; 3];
            for (i, row) in om.iter_mut().enumerate() {
                for (j, cell) in row.iter_mut().enumerate() {
                    let mut s = 0.0;
                    for k in 0..=i.min(j) {
                        s += l.at(i, k) * l.at(j, k);
                    }
                    *cell = s;
                }
            }
            (om, l)
        };

        let make_oral_setup = |omega: Vec<Vec<f64>>,
                               fixed: BTreeMap<String, f64>,
                               bounds: BTreeMap<String, Bounds>| {
            let mut initial: BTreeMap<String, f64> = [
                ("cl".to_string(), 1.0),
                ("v".to_string(), 20.0),
                ("ka".to_string(), 2.0),
            ]
            .into_iter()
            .collect();
            for key in fixed.keys() {
                initial.remove(key);
            }
            let req = PopRequest {
                model: Some("pk1.oral_1".to_string()),
                initial,
                random_effects: Some(vec!["cl".to_string(), "v".to_string(), "ka".to_string()]),
                omega: Some(omega),
                omega_shape: Some("block".to_string()),
                error_model: Some("additive".to_string()),
                error_init: Some(vec![0.3]),
                fixed,
                bounds,
                options: PopOptions::default(),
                subjects: Some(vec![
                    subj(
                        "S1",
                        100.0,
                        &[1.0, 2.0, 4.0],
                        &[Some(3.5), Some(4.0), Some(3.2)],
                        None,
                    ),
                    subj(
                        "S2",
                        100.0,
                        &[1.0, 2.0, 4.0],
                        &[Some(3.1), Some(3.7), Some(2.9)],
                        None,
                    ),
                ]),
                ..PopRequest::default()
            };
            Setup::new(&req).unwrap()
        };

        // Particles with exact mean s1 = [1.0, 3.0, 1.0].
        let particles = vec![vec![vec![0.9, 2.9, 0.9], vec![1.1, 3.1, 1.1]]];
        let cfg = SaStepConfig {
            gamma: 1.0,
            phase: SaemPhase::K1,
            annealing_active: false,
        };

        for eps in [0.1, 0.03, 0.01, 0.005] {
            let (omega, l_true) = make_omega(eps);

            // Case A: fixed cl = 1.0 (mu0 = 0.0), v and ka free -> exact (mu1, mu2) = (2.5, 0.5).
            let fixed_a: BTreeMap<String, f64> = [("cl".to_string(), 1.0)].into_iter().collect();
            let setup_a = make_oral_setup(omega.clone(), fixed_a, BTreeMap::new());
            let mut params_a = setup_a.start.clone();
            let fixed_cl_bits = params_a.theta["cl"].to_bits();
            let mut sa_a = SaState::new(&setup_a);
            sa_and_m_step(&setup_a, &particles, &mut params_a, &mut sa_a, cfg).unwrap();

            assert_eq!(params_a.theta["cl"].to_bits(), fixed_cl_bits);
            let mu1_a = caladrius_math::log(params_a.theta["v"]);
            let mu2_a = caladrius_math::log(params_a.theta["ka"]);
            assert!(
                (mu1_a - 2.5).abs() < 1e-11 && (mu2_a - 0.5).abs() < 1e-11,
                "Case A eps={eps}: got ({mu1_a}, {mu2_a}) want (2.5, 0.5)"
            );
            let g_a = dense::solve(&l_true, &[0.0 - 1.0, mu1_a - 3.0, mu2_a - 1.0]);
            assert!(
                g_a[1].abs() < 1e-9 && g_a[2].abs() < 1e-9,
                "Case A eps={eps}: KKT g={g_a:?}"
            );

            // Case B: fixed cl = 1.0, bounds v in [exp(2.7), 100.0] -> exact (mu1, mu2) = (2.7, 0.7).
            let fixed_b: BTreeMap<String, f64> = [("cl".to_string(), 1.0)].into_iter().collect();
            let bounds_b: BTreeMap<String, Bounds> = [(
                "v".to_string(),
                Bounds {
                    lower: Some(caladrius_math::exp(2.7)),
                    upper: Some(100.0),
                },
            )]
            .into_iter()
            .collect();
            let setup_b = make_oral_setup(omega.clone(), fixed_b, bounds_b);
            let mut params_b = setup_b.start.clone();
            let mut sa_b = SaState::new(&setup_b);
            sa_and_m_step(&setup_b, &particles, &mut params_b, &mut sa_b, cfg).unwrap();

            let mu1_b = caladrius_math::log(params_b.theta["v"]);
            let mu2_b = caladrius_math::log(params_b.theta["ka"]);
            assert!(
                (mu1_b - 2.7).abs() < 1e-11 && (mu2_b - 0.7).abs() < 1e-11,
                "Case B eps={eps}: got ({mu1_b}, {mu2_b}) want (2.7, 0.7)"
            );
            let g_b = dense::solve(&l_true, &[0.0 - 1.0, mu1_b - 3.0, mu2_b - 1.0]);
            assert!(
                g_b[1] > 0.0 && g_b[2].abs() < 1e-9,
                "Case B eps={eps}: KKT g={g_b:?}"
            );

            // Case C (bound drop): s1 = [1.0, 2.5, 1.0], v >= exp(2.6) starts clamped at Lower,
            // fixed cl = exp(1.5) pulls v strictly off bound to (2.75, 1.25).
            let fixed_c: BTreeMap<String, f64> = [("cl".to_string(), caladrius_math::exp(1.5))]
                .into_iter()
                .collect();
            let bounds_c: BTreeMap<String, Bounds> = [(
                "v".to_string(),
                Bounds {
                    lower: Some(caladrius_math::exp(2.6)),
                    upper: Some(100.0),
                },
            )]
            .into_iter()
            .collect();
            let setup_c = make_oral_setup(omega, fixed_c, bounds_c);
            let mut params_c = setup_c.start.clone();
            let mut sa_c = SaState::new(&setup_c);
            let particles_c = vec![vec![vec![0.9, 2.4, 0.9], vec![1.1, 2.6, 1.1]]];
            sa_and_m_step(&setup_c, &particles_c, &mut params_c, &mut sa_c, cfg).unwrap();

            let mu1_c = caladrius_math::log(params_c.theta["v"]);
            let mu2_c = caladrius_math::log(params_c.theta["ka"]);
            assert!(
                (mu1_c - 2.75).abs() < 1e-11 && (mu2_c - 1.25).abs() < 1e-11,
                "Case C eps={eps}: got ({mu1_c}, {mu2_c}) want (2.75, 1.25)"
            );
        }
    }

    #[test]
    fn f2_identity_linear_2x2_box_qp_clustered_positive_times() {
        let times = [100.0, 100.1, 100.2];
        let y_vals: Vec<Option<f64>> = times.iter().map(|&t| Some(5.0 + 1.0 * t)).collect();
        let bounds: BTreeMap<String, Bounds> = [(
            "theta1".to_string(),
            Bounds {
                lower: Some(-20.0),
                upper: Some(0.0),
            },
        )]
        .into_iter()
        .collect();
        let req = PopRequest {
            model: Some("identity_linear".to_string()),
            initial: [("theta1".to_string(), -10.0), ("theta2".to_string(), 1.15)]
                .into_iter()
                .collect(),
            random_effects: Some(vec!["e1".to_string()]),
            omega: Some(vec![vec![0.25]]),
            omega_shape: Some("diagonal".to_string()),
            error_model: Some("additive".to_string()),
            error_init: Some(vec![0.5]),
            model_options: ModelOptions {
                z_powers: Some(vec![2]),
            },
            bounds,
            options: PopOptions::default(),
            subjects: Some(vec![
                subj("S1", 1.0, &times, &y_vals, None),
                subj("S2", 1.0, &times, &y_vals, None),
            ]),
            ..PopRequest::default()
        };
        let setup = Setup::new(&req).unwrap();
        let mut params = setup.start.clone();
        let mut sa = SaState::new(&setup);
        let zero_particles = vec![vec![vec![0.0], vec![0.0]]];
        sa_and_m_step(
            &setup,
            &zero_particles,
            &mut params,
            &mut sa,
            SaStepConfig {
                gamma: 1.0,
                phase: SaemPhase::K1,
                annealing_active: false,
            },
        )
        .unwrap();

        let sum_ty: f64 = times.iter().map(|&t| t * (5.0 + t)).sum();
        let sum_t2: f64 = times.iter().map(|&t| t * t).sum();
        let want_t2 = sum_ty / sum_t2;

        assert!(
            params.theta["theta1"].abs() < 1e-13,
            "theta1={} want 0.0",
            params.theta["theta1"]
        );
        assert!(
            (params.theta["theta2"] - want_t2).abs() < 1e-11,
            "theta2={} want={want_t2}",
            params.theta["theta2"]
        );

        // Also test an active bound on theta2 forcing theta1 to compensate on clustered times.
        let mut req_t2 = req;
        req_t2.initial.insert("theta1".to_string(), 0.0);
        req_t2.initial.insert("theta2".to_string(), 0.8);
        req_t2.bounds = [(
            "theta2".to_string(),
            Bounds {
                lower: Some(-5.0),
                upper: Some(0.9),
            },
        )]
        .into_iter()
        .collect();
        let setup_t2 = Setup::new(&req_t2).unwrap();
        let mut params_t2 = setup_t2.start.clone();
        let mut sa_t2 = SaState::new(&setup_t2);
        sa_and_m_step(
            &setup_t2,
            &zero_particles,
            &mut params_t2,
            &mut sa_t2,
            SaStepConfig {
                gamma: 1.0,
                phase: SaemPhase::K1,
                annealing_active: false,
            },
        )
        .unwrap();
        let mean_y: f64 = times.iter().map(|&t| 5.0 + t).sum::<f64>() / 3.0;
        let mean_t: f64 = times.iter().sum::<f64>() / 3.0;
        let want_t1 = mean_y - 0.9 * mean_t;
        assert!((params_t2.theta["theta2"] - 0.9).abs() < 1e-13);
        assert!(
            (params_t2.theta["theta1"] - want_t1).abs() < 1e-11,
            "theta1={} want={want_t1}",
            params_t2.theta["theta1"]
        );
    }

    #[test]
    fn f3_combined_scale_invariance_small_residuals_and_large_singular_yhat_zero() {
        // (a) Small residuals (r ~ 1e-8) on Combined and CombinedSd.
        let small_pairs: Vec<(f64, f64)> = vec![
            (1.0 + 1e-8, 1.0),
            (1.0 - 1e-8, 1.0),
            (10.0 + 5e-8, 10.0),
            (10.0 - 5e-8, 10.0),
            (100.0 + 1e-6, 100.0),
            (100.0 - 1e-6, 100.0),
        ];
        // Reference problem scaling the exact IEEE-754 residuals `r = y - yhat` up by `1e8`
        // (avoiding the ~1e-8 IEEE-754 quantization delta of `1.0 + 1e-8 - 1.0`).
        let unit_pairs: Vec<(f64, f64)> = small_pairs
            .iter()
            .map(|&(y, yh)| (yh + 1e8 * (y - yh), yh))
            .collect();
        let k1_cfg = SaStepConfig {
            gamma: 1.0,
            phase: SaemPhase::K1,
            annealing_active: false,
        };

        let setup_unit_c = pk1_iv_setup(
            false,
            "combined",
            vec![1.0, 1.0],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        let mut p_unit_c = setup_unit_c.start.clone();
        let mut sa_unit_c = SaState::new(&setup_unit_c);
        update_combined_xi(
            &setup_unit_c,
            &unit_pairs,
            1,
            &mut p_unit_c,
            &mut sa_unit_c,
            k1_cfg,
        )
        .unwrap();
        let want_a = p_unit_c.xi[0] * 1e-16;
        let want_b = p_unit_c.xi[1] * 1e-16;
        assert!((want_a - 3.635058e-17).abs() / want_a < 1e-5);
        assert!((want_b - 6.271945e-17).abs() / want_b < 1e-5);

        // Test starting directly at xi = [2e-8, 1e-9] (triggers false zero boundary under old code)
        // as well as [5e-8, 5e-8] and [1e-9, 1e-9] (both variance-scale and SD-scale starts).
        for xi_start in [
            [2e-8, 1e-9],
            [5e-8, 5e-8],
            [1e-9, 1e-9],
            [4e-16, 1e-18],
            [2.5e-15, 2.5e-15],
        ] {
            let setup = pk1_iv_setup(
                false,
                "combined",
                vec![1e-8, 1e-8],
                BTreeMap::new(),
                BTreeMap::new(),
            );
            let mut params = setup.start.clone();
            params.xi = xi_start.to_vec();
            let mut sa = SaState::new(&setup);
            update_combined_xi(&setup, &small_pairs, 1, &mut params, &mut sa, k1_cfg).unwrap();
            assert!(
                params.xi[0] > 0.0 && params.xi[1] > 0.0,
                "start={xi_start:?}: hit false zero xi={:?}",
                params.xi
            );
            assert!(
                (params.xi[0] - want_a).abs() / want_a < 1e-11,
                "start={xi_start:?}: A={} want={want_a}",
                params.xi[0]
            );
            assert!(
                (params.xi[1] - want_b).abs() / want_b < 1e-11,
                "start={xi_start:?}: B={} want={want_b}",
                params.xi[1]
            );
            let (g, info) =
                eval_xi_score_info(ErrorModel::Combined, &params.xi, &small_pairs, 1).unwrap();
            let rel_kkt = (g[0] * params.xi[0]).abs().max((g[1] * params.xi[1]).abs());
            assert!(rel_kkt < 1e-11, "start={xi_start:?}: rel_kkt={rel_kkt}");
            assert!(xi_kkt_rel(&params.xi, &g, &info, &[0, 1], 6.0) < 1e-11);
        }

        // CombinedSd small residuals scale-invariance.
        let setup_sd = pk1_iv_setup(
            false,
            "combined_sd",
            vec![2e-8, 1e-9],
            BTreeMap::new(),
            BTreeMap::new(),
        );
        let mut p_sd = setup_sd.start.clone();
        let mut sa_sd = SaState::new(&setup_sd);
        update_combined_xi(&setup_sd, &small_pairs, 1, &mut p_sd, &mut sa_sd, k1_cfg).unwrap();
        let (g_sd, info_sd) =
            eval_xi_score_info(ErrorModel::CombinedSd, &p_sd.xi, &small_pairs, 1).unwrap();
        assert!(p_sd.xi[0] > 0.0 && p_sd.xi[1] > 0.0);
        assert!(xi_kkt_rel(&p_sd.xi, &g_sd, &info_sd, &[0, 1], 6.0) < 1e-9);

        // (b) Large residuals (r ~ 2.5e3) with all yhat == 0 (singular Fisher: I_11 == 0).
        let zero_yhat_large: Vec<(f64, f64)> = vec![
            (2.0e3, 0.0),
            (-2.0e3, 0.0),
            (3.0e3, 0.0),
            (-3.0e3, 0.0),
            (2.5e3, 0.0),
            (-2.5e3, 0.0),
        ];
        let want_var = (2.0 * sq(2.0e3) + 2.0 * sq(3.0e3) + 2.0 * sq(2.5e3)) / 6.0;

        for em in [ErrorModel::Combined, ErrorModel::CombinedSd] {
            let setup = pk1_iv_setup(
                false,
                em.id(),
                vec![5.0e4, 0.1],
                BTreeMap::new(),
                BTreeMap::new(),
            );
            let mut params = setup.start.clone();
            let mut sa = SaState::new(&setup);
            update_combined_xi(&setup, &zero_yhat_large, 1, &mut params, &mut sa, k1_cfg).unwrap();
            let got_var = if em.is_variance_scale() {
                params.xi[0]
            } else {
                sq(params.xi[0])
            };
            assert!(
                (got_var - want_var).abs() / want_var < 1e-6,
                "{em:?}: got_var={got_var} want_var={want_var}"
            );

            // Also verify K2 Fisher-RM with singular tiny I_00 moves cleanly toward want_var.
            let mut params_k2 = setup.start.clone();
            let mut sa_k2 = SaState::new(&setup);
            let start_var = if em.is_variance_scale() {
                params_k2.xi[0]
            } else {
                sq(params_k2.xi[0])
            };
            update_combined_xi(
                &setup,
                &zero_yhat_large,
                1,
                &mut params_k2,
                &mut sa_k2,
                SaStepConfig {
                    gamma: 0.5,
                    phase: SaemPhase::K2,
                    annealing_active: false,
                },
            )
            .unwrap();
            let after_k2_var = if em.is_variance_scale() {
                params_k2.xi[0]
            } else {
                sq(params_k2.xi[0])
            };
            assert!(
                (after_k2_var - want_var).abs() < (start_var - want_var).abs(),
                "{em:?} K2 stalled: start_var={start_var} after_k2_var={after_k2_var} want={want_var}"
            );
        }
    }

    #[test]
    fn f4_no_iiv_strict_pos_tiny_pk2_q_no_stall_k1_and_k2() {
        use caladrius_models::ModelId;

        let times = [0.5, 1.0, 2.0, 4.0, 8.0, 16.0];
        let truth: BTreeMap<String, f64> = [
            ("cl".to_string(), 1.0),
            ("vc".to_string(), 10.0),
            ("q".to_string(), 1e-14),
            ("vp".to_string(), 20.0),
        ]
        .into_iter()
        .collect();
        let mut y_raw = ModelId::Pk2IvBolus.predict(100.0, &truth, &times).unwrap();
        // Perturb first observation upward so the score w.r.t. q is strictly negative at q = 1e-10.
        y_raw[0] += 0.5;
        let y_opt: Vec<Option<f64>> = y_raw.iter().map(|&v| Some(v)).collect();

        let req = PopRequest {
            model: Some("pk2.iv_bolus".to_string()),
            initial: [("cl".to_string(), 1.0), ("q".to_string(), 1e-10)]
                .into_iter()
                .collect(),
            fixed: [("vc".to_string(), 10.0), ("vp".to_string(), 20.0)]
                .into_iter()
                .collect(),
            random_effects: Some(vec!["cl".to_string()]),
            omega: Some(vec![vec![0.09]]),
            omega_shape: Some("diagonal".to_string()),
            error_model: Some("additive".to_string()),
            error_init: Some(vec![0.1]),
            options: PopOptions::default(),
            subjects: Some(vec![
                subj("S1", 100.0, &times, &y_opt, None),
                subj("S2", 100.0, &times, &y_opt, None),
            ]),
            ..PopRequest::default()
        };
        let setup = Setup::new(&req).unwrap();
        let particles = vec![vec![vec![0.0], vec![0.0]]];

        // K1 must move q strictly downward toward 1e-14 while keeping q > 0.
        let mut params_k1 = setup.start.clone();
        let mut sa_k1 = SaState::new(&setup);
        sa_and_m_step(
            &setup,
            &particles,
            &mut params_k1,
            &mut sa_k1,
            SaStepConfig {
                gamma: 1.0,
                phase: SaemPhase::K1,
                annealing_active: false,
            },
        )
        .unwrap();
        let q_k1 = params_k1.theta["q"];
        assert!(
            q_k1 > 0.0 && q_k1 < 1e-10,
            "K1 stalled or violated positivity: q_k1={q_k1:e}"
        );

        // K2 must also move q strictly downward toward 1e-14 while keeping q > 0.
        let mut params_k2 = setup.start.clone();
        let mut sa_k2 = SaState::new(&setup);
        sa_and_m_step(
            &setup,
            &particles,
            &mut params_k2,
            &mut sa_k2,
            SaStepConfig {
                gamma: 0.5,
                phase: SaemPhase::K2,
                annealing_active: false,
            },
        )
        .unwrap();
        let q_k2 = params_k2.theta["q"];
        assert!(
            q_k2 > 0.0 && q_k2 < 1e-10,
            "K2 stalled or violated positivity: q_k2={q_k2:e}"
        );
    }

    #[test]
    fn n1_identity_linear_singular_constant_time_and_shifted_100k() {
        let cfg = SaStepConfig {
            gamma: 1.0,
            phase: SaemPhase::K1,
            annealing_active: false,
        };

        // (a) Completely unbounded 5-subject singular dataset at constant t = 2.63.
        let y_vals = [1.3, 2.7, 1.9, 2.4, 1.7];
        let req_const = PopRequest {
            model: Some("identity_linear".to_string()),
            initial: [("theta1".to_string(), 0.0), ("theta2".to_string(), 0.5)]
                .into_iter()
                .collect(),
            random_effects: Some(vec!["e1".to_string()]),
            omega: Some(vec![vec![0.25]]),
            omega_shape: Some("diagonal".to_string()),
            error_model: Some("additive".to_string()),
            error_init: Some(vec![0.5]),
            model_options: ModelOptions {
                z_powers: Some(vec![2]),
            },
            options: PopOptions::default(),
            subjects: Some(
                y_vals
                    .iter()
                    .enumerate()
                    .map(|(idx, &yv)| {
                        subj(&format!("S{}", idx + 1), 1.0, &[2.63], &[Some(yv)], None)
                    })
                    .collect(),
            ),
            ..PopRequest::default()
        };
        let setup_const = Setup::new(&req_const).unwrap();
        let mut params_const = setup_const.start.clone();
        let mut sa_const = SaState::new(&setup_const);
        let zero_5 = vec![vec![vec![0.0]; 5]];
        sa_and_m_step(&setup_const, &zero_5, &mut params_const, &mut sa_const, cfg).unwrap();

        let pred_const = params_const.theta["theta1"] + params_const.theta["theta2"] * 2.63;
        assert!(
            (pred_const - 2.0).abs() < 1e-12,
            "pred={pred_const} want 2.0 (theta1={}, theta2={})",
            params_const.theta["theta1"],
            params_const.theta["theta2"]
        );
        assert!(
            (params_const.xi[0] - 0.248).abs() < 1e-12,
            "xi[0]={} want 0.248",
            params_const.xi[0]
        );

        // Also check bounded singular constant times across multiple non-dyadic values.
        for t_const in [2.63, 2.93, 3.33, 3.83, 5.43, 5.93] {
            let mut req_b = req_const.clone();
            req_b.bounds = [
                (
                    "theta1".to_string(),
                    Bounds {
                        lower: Some(-5.0),
                        upper: None,
                    },
                ),
                (
                    "theta2".to_string(),
                    Bounds {
                        lower: None,
                        upper: Some(1.0),
                    },
                ),
            ]
            .into_iter()
            .collect();
            req_b.subjects = Some(
                y_vals
                    .iter()
                    .enumerate()
                    .map(|(idx, &yv)| {
                        subj(&format!("S{}", idx + 1), 1.0, &[t_const], &[Some(yv)], None)
                    })
                    .collect(),
            );
            let setup_b = Setup::new(&req_b).unwrap();
            let mut params_b = setup_b.start.clone();
            let mut sa_b = SaState::new(&setup_b);
            sa_and_m_step(&setup_b, &zero_5, &mut params_b, &mut sa_b, cfg).unwrap();
            let pred_b = params_b.theta["theta1"] + params_b.theta["theta2"] * t_const;
            assert!(
                (pred_b - 2.0).abs() < 1e-12,
                "t={t_const}: pred={pred_b} want 2.0"
            );
            assert!(
                (params_b.xi[0] - 0.248).abs() < 1e-12,
                "t={t_const}: xi[0]={} want 0.248",
                params_b.xi[0]
            );
        }

        // (b) Bounded shifted clustered times at shift = 100_000 and 1_000_000.
        for shift in [100_000.0_f64, 1_000_000.0_f64] {
            let times = [shift, shift + 0.1, shift + 0.2];
            let y_opt: Vec<Option<f64>> = times.iter().map(|&t| Some(5.0 + t)).collect();
            let req_shift = PopRequest {
                model: Some("identity_linear".to_string()),
                initial: [("theta1".to_string(), -10.0), ("theta2".to_string(), 1.15)]
                    .into_iter()
                    .collect(),
                random_effects: Some(vec!["e1".to_string()]),
                omega: Some(vec![vec![0.25]]),
                omega_shape: Some("diagonal".to_string()),
                error_model: Some("additive".to_string()),
                error_init: Some(vec![0.5]),
                model_options: ModelOptions {
                    z_powers: Some(vec![2]),
                },
                bounds: [(
                    "theta1".to_string(),
                    Bounds {
                        lower: Some(-20.0),
                        upper: Some(0.0),
                    },
                )]
                .into_iter()
                .collect(),
                options: PopOptions::default(),
                subjects: Some(vec![
                    subj("S1", 1.0, &times, &y_opt, None),
                    subj("S2", 1.0, &times, &y_opt, None),
                ]),
                ..PopRequest::default()
            };
            let setup_s = Setup::new(&req_shift).unwrap();
            let mut params_s = setup_s.start.clone();
            let mut sa_s = SaState::new(&setup_s);
            let zero_2 = vec![vec![vec![0.0], vec![0.0]]];
            sa_and_m_step(&setup_s, &zero_2, &mut params_s, &mut sa_s, cfg).unwrap();

            let t_bar = shift + 0.1;
            let s_tt_one: f64 = times.iter().map(|&t| sq(t - t_bar)).sum();
            let denom = 3.0 * t_bar * t_bar + s_tt_one;
            let want_t2 = 1.0 + (3.0 * t_bar * 5.0) / denom;
            let want_var: f64 = times
                .iter()
                .map(|&t| sq(5.0 + (1.0 - want_t2) * t))
                .sum::<f64>()
                / 3.0;

            assert!(
                params_s.theta["theta1"].abs() < 1e-13,
                "shift={shift}: theta1={} want 0.0",
                params_s.theta["theta1"]
            );
            assert!(
                (params_s.theta["theta2"] - want_t2).abs() < 1e-11,
                "shift={shift}: theta2={} want={want_t2}",
                params_s.theta["theta2"]
            );
            assert!(
                (params_s.xi[0] - want_var).abs() / want_var < 1e-5,
                "shift={shift}: xi[0]={:e} want={want_var:e}",
                params_s.xi[0]
            );
        }

        // (c) Challenger 1 polish: predict_particle rejects non-finite particles even on empty IdentityLinear subjects.
        let mut req_empty = req_const;
        req_empty
            .subjects
            .as_mut()
            .unwrap()
            .push(subj("S_EMPTY", 1.0, &[1.0], &[None], None));
        let setup_e = Setup::new(&req_empty).unwrap();
        let empty_subj = setup_e.subjects.iter().find(|s| s.y.is_empty()).unwrap();
        assert!(
            predict_particle(&setup_e, &setup_e.start.theta, empty_subj, &[f64::NAN]).is_none()
        );
        assert!(
            predict_particle(&setup_e, &setup_e.start.theta, empty_subj, &[f64::INFINITY])
                .is_none()
        );
    }

    #[test]
    fn n2_identity_linear_singular_t_zero_bounded_theta1_finds_interior() {
        let cfg = SaStepConfig {
            gamma: 1.0,
            phase: SaemPhase::K1,
            annealing_active: false,
        };
        let zero_4 = vec![vec![vec![0.0]; 4]];

        let run_case = |bounds: Bounds| {
            let req = PopRequest {
                model: Some("identity_linear".to_string()),
                initial: [("theta1".to_string(), 0.0), ("theta2".to_string(), 0.0)]
                    .into_iter()
                    .collect(),
                random_effects: Some(vec!["e1".to_string()]),
                omega: Some(vec![vec![0.25]]),
                omega_shape: Some("diagonal".to_string()),
                error_model: Some("additive".to_string()),
                error_init: Some(vec![0.5]),
                model_options: ModelOptions {
                    z_powers: Some(vec![2]),
                },
                bounds: [("theta1".to_string(), bounds)].into_iter().collect(),
                options: PopOptions::default(),
                subjects: Some(vec![
                    subj("S1", 1.0, &[0.0], &[Some(2.0)], None),
                    subj("S2", 1.0, &[0.0], &[Some(2.0)], None),
                    subj("S3", 1.0, &[0.0], &[Some(2.0)], None),
                    subj("S4", 1.0, &[0.0], &[Some(2.0)], None),
                ]),
                ..PopRequest::default()
            };
            let setup = Setup::new(&req).unwrap();
            let mut params = setup.start.clone();
            let mut sa = SaState::new(&setup);
            sa_and_m_step(&setup, &zero_4, &mut params, &mut sa, cfg).unwrap();
            params
        };

        // Two-sided bound containing interior optimum theta1 = 2.0.
        let p_two = run_case(Bounds {
            lower: Some(-5.0),
            upper: Some(5.0),
        });
        assert!(
            (p_two.theta["theta1"] - 2.0).abs() < 1e-12,
            "two-sided theta1={} want 2.0",
            p_two.theta["theta1"]
        );
        assert!(
            p_two.xi[0] <= 1e-20,
            "two-sided xi[0]={:e} want <= 1e-20",
            p_two.xi[0]
        );

        // One-sided upper bound containing interior optimum theta1 = 2.0.
        let p_one = run_case(Bounds {
            lower: None,
            upper: Some(5.0),
        });
        assert!(
            (p_one.theta["theta1"] - 2.0).abs() < 1e-12,
            "one-sided theta1={} want 2.0",
            p_one.theta["theta1"]
        );
        assert!(
            p_one.xi[0] <= 1e-20,
            "one-sided xi[0]={:e} want <= 1e-20",
            p_one.xi[0]
        );

        // Active upper bound excluding 2.0 -> exact constrained boundary theta1 = 1.0, var = 1.0.
        let p_act = run_case(Bounds {
            lower: Some(-5.0),
            upper: Some(1.0),
        });
        assert!(
            (p_act.theta["theta1"] - 1.0).abs() < 1e-12,
            "active theta1={} want 1.0",
            p_act.theta["theta1"]
        );
        assert!(
            (p_act.xi[0] - 1.0).abs() < 1e-12,
            "active xi[0]={} want 1.0",
            p_act.xi[0]
        );
    }

    #[test]
    fn n3_no_iiv_multi_param_tiny_q_does_not_freeze_vc() {
        use caladrius_models::ModelId;

        let times = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0];
        let truth: BTreeMap<String, f64> = [
            ("cl".to_string(), 1.0),
            ("vc".to_string(), 10.0),
            ("q".to_string(), 1e-14),
            ("vp".to_string(), 20.0),
        ]
        .into_iter()
        .collect();
        let pert = [-2.5, -1.0, 0.0, 1.5, 1.5, 0.0, -1.0];
        let y_raw = ModelId::Pk2IvBolus.predict(100.0, &truth, &times).unwrap();
        let y_opt: Vec<Option<f64>> = y_raw
            .iter()
            .zip(&pert)
            .map(|(&v, &dp)| Some(v + dp))
            .collect();

        let make_req = |q0: f64, fix_q: bool| {
            let mut initial: BTreeMap<String, f64> =
                [("cl".to_string(), 1.0), ("vc".to_string(), 6.0)]
                    .into_iter()
                    .collect();
            let mut fixed: BTreeMap<String, f64> = [("vp".to_string(), 20.0)].into_iter().collect();
            if fix_q {
                fixed.insert("q".to_string(), q0);
            } else {
                initial.insert("q".to_string(), q0);
            }
            PopRequest {
                model: Some("pk2.iv_bolus".to_string()),
                initial,
                fixed,
                random_effects: Some(vec!["cl".to_string()]),
                omega: Some(vec![vec![0.09]]),
                omega_shape: Some("diagonal".to_string()),
                error_model: Some("additive".to_string()),
                error_init: Some(vec![0.5]),
                options: PopOptions::default(),
                subjects: Some(vec![
                    subj("S1", 100.0, &times, &y_opt, None),
                    subj("S2", 100.0, &times, &y_opt, None),
                ]),
                ..PopRequest::default()
            }
        };

        let particles = vec![vec![vec![0.0], vec![0.0]]];
        let cfg = SaStepConfig {
            gamma: 1.0,
            phase: SaemPhase::K1,
            annealing_active: false,
        };

        // Control: q fixed at 1e-18, only vc free.
        let setup_ctrl = Setup::new(&make_req(1e-18, true)).unwrap();
        let mut params_ctrl = setup_ctrl.start.clone();
        let mut sa_ctrl = SaState::new(&setup_ctrl);
        for _ in 0..20 {
            sa_and_m_step(&setup_ctrl, &particles, &mut params_ctrl, &mut sa_ctrl, cfg).unwrap();
        }
        let vc_ctrl = params_ctrl.theta["vc"];
        assert!(
            (vc_ctrl - 10.53).abs() < 0.05,
            "unexpected control vc={vc_ctrl}"
        );

        // Multi-parameter free (vc, q) starting at tiny q = 1e-14, 1e-18, and 1e-20.
        for q0 in [1e-14_f64, 1e-18_f64, 1e-20_f64] {
            let setup = Setup::new(&make_req(q0, false)).unwrap();
            let mut params = setup.start.clone();
            let mut sa = SaState::new(&setup);
            let mut vc_step1 = 0.0;
            for step_idx in 0..20 {
                sa_and_m_step(&setup, &particles, &mut params, &mut sa, cfg).unwrap();
                if step_idx == 0 {
                    vc_step1 = params.theta["vc"];
                }
                let q_cur = params.theta["q"];
                assert!(
                    q_cur.is_finite() && q_cur > 0.0,
                    "q0={q0:e} step={step_idx}: non-positive q={q_cur:e}"
                );
            }
            assert!(
                vc_step1 > 6.5 && vc_step1 < 15.0,
                "q0={q0:e}: step-1 vc={vc_step1} (frozen or wild overshoot!)"
            );
            let vc_final = params.theta["vc"];
            assert!(
                (vc_final - vc_ctrl).abs() < 1e-3,
                "q0={q0:e}: vc_final={vc_final} vs vc_ctrl={vc_ctrl}"
            );
        }
    }

    #[test]
    fn r3_1_no_iiv_k2_box_qp_eliminates_off_diagonal_clipping_bias() {
        use caladrius_models::ModelId;

        // 1. Direct unit tests of `solve_box_qp_linear` & `regularize_spd_fisher`:
        //    (a) Tiny `[-0.5e-60, 0.5e-60]` step box coupled via off-diagonal H[0, 1] = 3.529.
        let mut h_tiny = Mat::zeros(2, 2);
        h_tiny.set(0, 0, 35.81);
        h_tiny.set(0, 1, 3.529);
        h_tiny.set(1, 0, 3.529);
        h_tiny.set(1, 1, 2.920);
        let c_tiny = [-2.013, 0.0];
        let l_tiny = [-0.5e-60, -5.0];
        let u_tiny = [0.5e-60, 5.0];
        let d_tiny = solve_box_qp_linear(&h_tiny, &c_tiny, &l_tiny, &u_tiny);
        assert_eq!(d_tiny[0].to_bits(), (-0.5e-60_f64).to_bits());
        let want_d1 = (c_tiny[1] - h_tiny.at(1, 0) * (-0.5e-60)) / h_tiny.at(1, 1);
        assert!(
            (d_tiny[1] - want_d1).abs() <= 1e-72,
            "d1={:e} want={:e}",
            d_tiny[1],
            want_d1
        );

        //    (b) 3x3 correlated SPD QP with active lower bound at 0.0 (like tlag == 0), upper
        //        bound hit, and exact KKT satisfaction across all coordinates.
        let mut h3 = Mat::zeros(3, 3);
        h3.set(0, 0, 10.0);
        h3.set(0, 1, 4.0);
        h3.set(0, 2, -2.0);
        h3.set(1, 0, 4.0);
        h3.set(1, 1, 8.0);
        h3.set(1, 2, 3.0);
        h3.set(2, 0, -2.0);
        h3.set(2, 1, 3.0);
        h3.set(2, 2, 6.0);
        let c3 = [-5.0, 20.0, 2.0];
        let l3 = [0.0, -1.0, -1.0];
        let u3 = [1.0, 1.0, 1.0];
        let d3 = solve_box_qp_linear(&h3, &c3, &l3, &u3);
        for a in 0..3 {
            assert!(d3[a] >= l3[a] - 1e-15 && d3[a] <= u3[a] + 1e-15);
            let g_a: f64 = (0..3).map(|b| h3.at(a, b) * d3[b]).sum::<f64>() - c3[a];
            if (d3[a] - l3[a]).abs() <= 1e-14 {
                assert!(g_a >= -1e-11, "coord {a} at lower bound: g={g_a:e}");
            } else if (d3[a] - u3[a]).abs() <= 1e-14 {
                assert!(g_a <= 1e-11, "coord {a} at upper bound: g={g_a:e}");
            } else {
                assert!(g_a.abs() <= 1e-11, "coord {a} interior: g={g_a:e}");
            }
        }
        //    (c) Bound-drop case: coord 0 initially pins at Lower (0.0), coord 1 then pins at
        //        Upper (0.2), which flips coord 0's KKT multiplier negative and drops it back to
        //        Free, landing on the exact constrained optimum [0.1, 0.2].
        let mut h_drop = Mat::zeros(2, 2);
        h_drop.set(0, 0, 4.0);
        h_drop.set(0, 1, 3.0);
        h_drop.set(1, 0, 3.0);
        h_drop.set(1, 1, 4.0);
        let d_drop = solve_box_qp_linear(&h_drop, &[1.0, 10.0], &[0.0, -1.0], &[10.0, 0.2]);
        assert!(
            (d_drop[0] - 0.1).abs() < 1e-13 && (d_drop[1] - 0.2).abs() < 1e-13,
            "bound-drop got {d_drop:?} want [0.1, 0.2]"
        );

        //    (d) Rank-deficient singular Fisher matrix regularizes cleanly without zeroing active coord.
        let mut h_sing = Mat::zeros(2, 2);
        h_sing.set(0, 0, 4.0);
        let h_reg = regularize_spd_fisher(&h_sing).unwrap();
        assert!(dense::cholesky(&h_reg).is_some());

        // 2. End-to-end pk2.iv_bolus reproducer from Challenger 2:
        //    (a) baseline pert (pert_scale = 1.0), vp fixed = 20.0, free (q, vc), normal q0 = 0.5;
        //    (b) stronger pert (pert_scale = 3.0), vp fixed = 20.0, free (q, vc), normal q0 = 0.5;
        //    (c) baseline pert (pert_scale = 1.0), ALL 3 (q, vc, vp) free, normal q0 = 0.5.
        let times = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0];
        let truth: BTreeMap<String, f64> = [
            ("cl".to_string(), 1.0),
            ("vc".to_string(), 10.0),
            ("q".to_string(), 1e-14),
            ("vp".to_string(), 20.0),
        ]
        .into_iter()
        .collect();
        let base_pert = [-2.5, -1.0, 0.0, 1.5, 1.5, 0.0, -1.0];
        let y_clean = ModelId::Pk2IvBolus.predict(100.0, &truth, &times).unwrap();
        let particles = vec![vec![vec![0.0], vec![0.0]]];

        let run_case = |pert_scale: f64, fix_vp: bool| {
            let y_opt: Vec<Option<f64>> = y_clean
                .iter()
                .zip(&base_pert)
                .map(|(&v, &dp)| Some(v + pert_scale * dp))
                .collect();

            // Exact constrained MLE control: q = 1e-18 fixed, vp = 20 fixed, only vc free.
            let ctrl_req = PopRequest {
                model: Some("pk2.iv_bolus".to_string()),
                initial: [("cl".to_string(), 1.0), ("vc".to_string(), 6.0)]
                    .into_iter()
                    .collect(),
                fixed: [("q".to_string(), 1e-18), ("vp".to_string(), 20.0)]
                    .into_iter()
                    .collect(),
                random_effects: Some(vec!["cl".to_string()]),
                omega: Some(vec![vec![0.09]]),
                omega_shape: Some("diagonal".to_string()),
                error_model: Some("additive".to_string()),
                error_init: Some(vec![0.5]),
                options: PopOptions::default(),
                subjects: Some(vec![
                    subj("S1", 100.0, &times, &y_opt, None),
                    subj("S2", 100.0, &times, &y_opt, None),
                ]),
                ..PopRequest::default()
            };
            let setup_ctrl = Setup::new(&ctrl_req).unwrap();
            let mut params_ctrl = setup_ctrl.start.clone();
            let mut sa_ctrl = SaState::new(&setup_ctrl);
            for _ in 0..50 {
                sa_and_m_step(
                    &setup_ctrl,
                    &particles,
                    &mut params_ctrl,
                    &mut sa_ctrl,
                    SaStepConfig {
                        gamma: 1.0,
                        phase: SaemPhase::K1,
                        annealing_active: false,
                    },
                )
                .unwrap();
            }
            let vc_mle = params_ctrl.theta["vc"];

            // Multi-parameter free case starting from normal q0 = 0.5, vc0 = 6.0.
            let mut initial: BTreeMap<String, f64> = [
                ("cl".to_string(), 1.0),
                ("vc".to_string(), 6.0),
                ("q".to_string(), 0.5),
            ]
            .into_iter()
            .collect();
            let mut fixed = BTreeMap::new();
            if fix_vp {
                fixed.insert("vp".to_string(), 20.0);
            } else {
                initial.insert("vp".to_string(), 20.0);
            }
            let req = PopRequest {
                model: Some("pk2.iv_bolus".to_string()),
                initial,
                fixed,
                random_effects: Some(vec!["cl".to_string()]),
                omega: Some(vec![vec![0.09]]),
                omega_shape: Some("diagonal".to_string()),
                error_model: Some("additive".to_string()),
                error_init: Some(vec![0.5]),
                options: PopOptions::default(),
                subjects: Some(vec![
                    subj("S1", 100.0, &times, &y_opt, None),
                    subj("S2", 100.0, &times, &y_opt, None),
                ]),
                ..PopRequest::default()
            };
            let setup = Setup::new(&req).unwrap();
            let mut params = setup.start.clone();
            let mut sa = SaState::new(&setup);

            // 50 K1 steps.
            let mut vp_step1 = 0.0;
            for step_idx in 0..50 {
                sa_and_m_step(
                    &setup,
                    &particles,
                    &mut params,
                    &mut sa,
                    SaStepConfig {
                        gamma: 1.0,
                        phase: SaemPhase::K1,
                        annealing_active: false,
                    },
                )
                .unwrap();
                if step_idx == 0 {
                    vp_step1 = params.theta["vp"];
                }
            }
            let vc_k1 = params.theta["vc"];
            let q_k1 = params.theta["q"];
            let vp_k1 = params.theta["vp"];
            assert!(
                (vc_k1 - vc_mle).abs() < 1e-6,
                "scale={pert_scale} fix_vp={fix_vp}: K1 vc={vc_k1} vs mle={vc_mle}"
            );
            assert!(q_k1.is_finite() && q_k1 > 0.0);
            if !fix_vp {
                // Advisory upward cap (`<= 10*x` per sub-iter => `<= 11^5 * 20 = 3.22e6` on step 1)
                // stops unidentifiable vp from exploding to 1e15..1e18 in one step.
                assert!(
                    vp_step1.is_finite() && vp_step1 > 0.0 && vp_step1 <= 3.5e6,
                    "scale={pert_scale}: K1 step-1 vp exploded to {vp_step1:e}"
                );
                assert!(
                    vp_k1.is_finite() && vp_k1 > 0.0 && vp_k1 < 1e10,
                    "scale={pert_scale}: K1 50-step vp exploded to {vp_k1:e}"
                );
            }

            let no_iiv_names = sa.no_iiv_names.clone();
            let eval_vc_score = |p: &Params| -> f64 {
                let x_cur: Vec<f64> = no_iiv_names.iter().map(|n| p.theta[n]).collect();
                let vc_idx = no_iiv_names.iter().position(|n| n == "vc").unwrap();
                let ctx = NoIivContext::new(&setup, &particles, p, &no_iiv_names);
                let (_, score, _) = ctx.eval_ll_score_info(&x_cur).unwrap();
                score[vc_idx]
            };

            let score_vc_k1 = eval_vc_score(&params);
            assert!(
                score_vc_k1.abs() < 1e-7,
                "scale={pert_scale} fix_vp={fix_vp}: K1 score[vc]={score_vc_k1:e}"
            );

            // 150 K2 steps with gamma = 1 / (k + 1): vc must stay locked on exact MLE (zero drift!).
            for k in 1..=150_u32 {
                let gamma = 1.0 / f64::from(k + 1);
                sa_and_m_step(
                    &setup,
                    &particles,
                    &mut params,
                    &mut sa,
                    SaStepConfig {
                        gamma,
                        phase: SaemPhase::K2,
                        annealing_active: false,
                    },
                )
                .unwrap();
                let q_cur = params.theta["q"];
                assert!(
                    q_cur.is_finite() && q_cur > 0.0,
                    "scale={pert_scale} fix_vp={fix_vp} k={k}: q={q_cur:e}"
                );
            }

            let vc_k2 = params.theta["vc"];
            let score_vc_k2 = eval_vc_score(&params);
            assert!(
                (vc_k2 - vc_mle).abs() < 1e-6,
                "scale={pert_scale} fix_vp={fix_vp}: K2 drift vc={vc_k2} vs mle={vc_mle} (diff={:e})",
                vc_k2 - vc_mle
            );
            assert!(
                score_vc_k2.abs() < 1e-5,
                "scale={pert_scale} fix_vp={fix_vp}: K2 biased score[vc]={score_vc_k2:e}"
            );
        };

        run_case(1.0, true);
        run_case(3.0, true);
        run_case(1.0, false);
    }

    #[test]
    fn r3_2_identity_linear_orthogonal_decomp_eliminates_cancellation_all_modes() {
        let k1_cfg = SaStepConfig {
            gamma: 1.0,
            phase: SaemPhase::K1,
            annealing_active: false,
        };
        let make_lin_req = |z_powers: Vec<u32>,
                            times: &[f64],
                            y_vals: &[f64],
                            bounds: BTreeMap<String, Bounds>| {
            let y_opt: Vec<Option<f64>> = y_vals.iter().map(|&v| Some(v)).collect();
            PopRequest {
                model: Some("identity_linear".to_string()),
                initial: [("theta1".to_string(), 0.0), ("theta2".to_string(), 0.5)]
                    .into_iter()
                    .collect(),
                random_effects: Some(vec!["e1".to_string()]),
                omega: Some(vec![vec![0.25]]),
                omega_shape: Some("diagonal".to_string()),
                error_model: Some("additive".to_string()),
                error_init: Some(vec![0.5]),
                model_options: ModelOptions {
                    z_powers: Some(z_powers),
                },
                bounds,
                options: PopOptions::default(),
                subjects: Some(vec![
                    subj("S1", 1.0, times, &y_opt, None),
                    subj("S2", 1.0, times, &y_opt, None),
                ]),
                ..PopRequest::default()
            }
        };

        let noise = [-0.01_f64, 0.02, -0.01];
        let exact_var = 2.0e-4_f64;

        // (A) z = [0] on shifted asymmetric times [shift, shift+0.1, shift+0.35] for shift = 1e6 & 1e7:
        //     both noisy (var = 2e-4 in K1 and K2) and noiseless (var = 0 -> <= 1e-20).
        for shift in [1.0e6_f64, 1.0e7_f64] {
            let times = [shift, shift + 0.1, shift + 0.35];
            let y_noisy: Vec<f64> = times
                .iter()
                .zip(&noise)
                .map(|(&t, &e)| 5.0 + t + e)
                .collect();
            let setup_n =
                Setup::new(&make_lin_req(vec![0], &times, &y_noisy, BTreeMap::new())).unwrap();
            let mut params_n = setup_n.start.clone();
            let mut sa_n = SaState::new(&setup_n);
            let phi_5 = vec![vec![vec![5.0], vec![5.0]]];
            sa_and_m_step(&setup_n, &phi_5, &mut params_n, &mut sa_n, k1_cfg).unwrap();
            assert!(
                (params_n.theta["theta2"] - 1.0).abs() < 1e-6,
                "A noisy K1 shift={shift}: theta2={}",
                params_n.theta["theta2"]
            );
            assert!(
                (params_n.xi[0] - exact_var).abs() / exact_var < 1e-4,
                "A noisy K1 shift={shift}: xi[0]={:e} want={exact_var:e}",
                params_n.xi[0]
            );
            // Persist cleanly through K2 smoothing steps as well.
            for k in 1..=10_u32 {
                sa_and_m_step(
                    &setup_n,
                    &phi_5,
                    &mut params_n,
                    &mut sa_n,
                    SaStepConfig {
                        gamma: 1.0 / f64::from(k + 1),
                        phase: SaemPhase::K2,
                        annealing_active: false,
                    },
                )
                .unwrap();
            }
            assert!(
                (params_n.xi[0] - exact_var).abs() / exact_var < 1e-4,
                "A noisy K2 shift={shift}: xi[0]={:e} want={exact_var:e}",
                params_n.xi[0]
            );

            // Noiseless exact y = 5 + t at shifted asymmetric times.
            let y_zero: Vec<f64> = times.iter().map(|&t| 5.0 + t).collect();
            let setup_z =
                Setup::new(&make_lin_req(vec![0], &times, &y_zero, BTreeMap::new())).unwrap();
            let mut params_z = setup_z.start.clone();
            let mut sa_z = SaState::new(&setup_z);
            sa_and_m_step(&setup_z, &phi_5, &mut params_z, &mut sa_z, k1_cfg).unwrap();
            assert!(
                params_z.xi[0] <= 1e-20,
                "A noiseless shift={shift}: xi[0]={:e} want <= 1e-20",
                params_z.xi[0]
            );
        }

        // (B1) z = [2] on shifted asymmetric 1e6 with non-zero particle eta = 1e-6:
        //      y = 5 + t + 1e-6 * t^2 crosses binade 2^20 (exact rational OLS of stored f64 inputs
        //      is theta1 = 5.000447751305007, theta2 = 0.999999999552249); verify zero algorithmic
        //      mean*sum(dt) corruption (previously returned theta1 = -1786.006!).
        {
            let times = [1.0e6_f64, 1.0e6 + 0.1, 1.0e6 + 0.35];
            let eta = 1.0e-6_f64;
            let y_vals: Vec<f64> = times.iter().map(|&t| 5.0 + t + eta * powi(t, 2)).collect();
            let setup =
                Setup::new(&make_lin_req(vec![2], &times, &y_vals, BTreeMap::new())).unwrap();
            let mut params = setup.start.clone();
            let mut sa = SaState::new(&setup);
            let particles = vec![vec![vec![eta], vec![eta]]];
            sa_and_m_step(&setup, &particles, &mut params, &mut sa, k1_cfg).unwrap();
            // Exact rational OLS of the IEEE-754 quantized `(t, y - eta*t^2)` vector.
            let exact_f64_ols_t1 = 5.000_447_751_305_007_f64;
            assert!(
                (params.theta["theta1"] - exact_f64_ols_t1).abs() < 1e-9,
                "B1 z=[2] eta=1e-6: theta1={} want rational OLS {exact_f64_ols_t1}",
                params.theta["theta1"]
            );
            assert!(
                (params.theta["theta1"] - 5.0).abs() < 1e-3,
                "B1 z=[2] eta=1e-6: theta1={} far from 5.0",
                params.theta["theta1"]
            );
            assert!(
                (params.theta["theta2"] - 1.0).abs() < 1e-9,
                "B1 z=[2] eta=1e-6: theta2={} want 1.0",
                params.theta["theta2"]
            );
        }

        // (B2) Same shifted asymmetric 1e6 with non-zero particle eta = 2e-8 (z_eta = 20_000,
        //      same binade < 2^20 so y - z_eta is bit-exact): exact theta1 == 5.0 (< 1e-6)
        //      and theta2 == 1.0 (< 1e-9)!
        {
            let times = [1.0e6_f64, 1.0e6 + 0.1, 1.0e6 + 0.35];
            let eta = 2.0e-8_f64;
            let y_vals: Vec<f64> = times.iter().map(|&t| 5.0 + t + eta * powi(t, 2)).collect();
            let setup =
                Setup::new(&make_lin_req(vec![2], &times, &y_vals, BTreeMap::new())).unwrap();
            let mut params = setup.start.clone();
            let mut sa = SaState::new(&setup);
            let particles = vec![vec![vec![eta], vec![eta]]];
            sa_and_m_step(&setup, &particles, &mut params, &mut sa, k1_cfg).unwrap();
            assert!(
                (params.theta["theta1"] - 5.0).abs() < 1e-6,
                "B2 z=[2] eta=2e-8: theta1={} want 5.0",
                params.theta["theta1"]
            );
            assert!(
                (params.theta["theta2"] - 1.0).abs() < 1e-9,
                "B2 z=[2] eta=2e-8: theta2={} want 1.0",
                params.theta["theta2"]
            );
        }

        // (C) z = [1] on NORMAL times [0.0, 0.1, 0.2] with huge intercept theta1 = 1e7:
        //     exact xi[0] == 2e-4 (zero variance wipeout).
        {
            let times = [0.0_f64, 0.1, 0.2];
            let y_vals: Vec<f64> = times
                .iter()
                .zip(&noise)
                .map(|(&t, &e)| 1.0e7 + t + e)
                .collect();
            let setup =
                Setup::new(&make_lin_req(vec![1], &times, &y_vals, BTreeMap::new())).unwrap();
            let mut params = setup.start.clone();
            let mut sa = SaState::new(&setup);
            let phi_1 = vec![vec![vec![1.0], vec![1.0]]];
            sa_and_m_step(&setup, &phi_1, &mut params, &mut sa, k1_cfg).unwrap();
            assert!(
                (params.theta["theta1"] - 1.0e7).abs() < 1e-6,
                "C z=[1] huge theta1: got {}",
                params.theta["theta1"]
            );
            assert!(
                (params.xi[0] - exact_var).abs() / exact_var < 1e-4,
                "C z=[1] huge theta1: xi[0]={:e} want={exact_var:e}",
                params.xi[0]
            );
        }

        // (D) z = [2] on NORMAL times [0.0, 1.0, 2.0] with steep slope theta2 = 1e7:
        //     exact xi[0] == 2e-4 (zero variance wipeout).
        {
            let times = [0.0_f64, 1.0, 2.0];
            let y_vals: Vec<f64> = times
                .iter()
                .zip(&noise)
                .map(|(&t, &e)| 5.0 + 1.0e7 * t + e)
                .collect();
            let setup =
                Setup::new(&make_lin_req(vec![2], &times, &y_vals, BTreeMap::new())).unwrap();
            let mut params = setup.start.clone();
            let mut sa = SaState::new(&setup);
            let zero_p = vec![vec![vec![0.0], vec![0.0]]];
            sa_and_m_step(&setup, &zero_p, &mut params, &mut sa, k1_cfg).unwrap();
            assert!(
                (params.theta["theta1"] - 5.0).abs() < 1e-6,
                "D z=[2] steep slope: theta1={}",
                params.theta["theta1"]
            );
            assert!(
                (params.theta["theta2"] - 1.0e7).abs() < 1e-6,
                "D z=[2] steep slope: theta2={}",
                params.theta["theta2"]
            );
            assert!(
                (params.xi[0] - exact_var).abs() / exact_var < 1e-4,
                "D z=[2] steep slope: xi[0]={:e} want={exact_var:e}",
                params.xi[0]
            );
        }

        // (E) Multi-chain (M = 3) K1 -> K2 convex blending with varying particles across ALL 4
        //     centering modes (unbounded z=[2], bounded z=[2] shifted, centered z=[0], centered
        //     z=[1], and dual-centered z=[0, 1]): verify ssr_sa matches direct SA-blended sum of
        //     squares to < 1e-11!
        type BlendCase = (Vec<u32>, [f64; 3], BTreeMap<String, Bounds>);
        let cases_e: [BlendCase; 5] = [
            (vec![2], [0.0, 1.0, 2.0], BTreeMap::new()),
            (
                vec![2],
                [1.0e5, 1.0e5 + 0.1, 1.0e5 + 0.35],
                [(
                    "theta1".to_string(),
                    Bounds {
                        lower: Some(-10.0),
                        upper: Some(2.0),
                    },
                )]
                .into_iter()
                .collect(),
            ),
            (vec![0], [1.0e5, 1.0e5 + 0.1, 1.0e5 + 0.35], BTreeMap::new()),
            (vec![1], [0.0, 0.1, 0.2], BTreeMap::new()),
            (
                vec![0, 1],
                [1.0e5, 1.0e5 + 0.1, 1.0e5 + 0.35],
                BTreeMap::new(),
            ),
        ];

        for (z_powers, times, bounds) in cases_e {
            let q_e = z_powers.len();
            let y_vals: Vec<f64> = times
                .iter()
                .zip(&noise)
                .map(|(&t, &e)| 5.0 + 1.0 * t + e)
                .collect();
            let y_opt: Vec<Option<f64>> = y_vals.iter().map(|&v| Some(v)).collect();
            let re_names: Vec<String> = (0..q_e).map(|r| format!("e{}", r + 1)).collect();
            let omega_init: Vec<Vec<f64>> = (0..q_e)
                .map(|r| (0..q_e).map(|c| if r == c { 0.25 } else { 0.0 }).collect())
                .collect();
            let req_e = PopRequest {
                model: Some("identity_linear".to_string()),
                initial: [("theta1".to_string(), 0.0), ("theta2".to_string(), 0.5)]
                    .into_iter()
                    .collect(),
                random_effects: Some(re_names),
                omega: Some(omega_init),
                omega_shape: Some("diagonal".to_string()),
                error_model: Some("additive".to_string()),
                error_init: Some(vec![0.5]),
                model_options: ModelOptions {
                    z_powers: Some(z_powers.clone()),
                },
                bounds,
                options: PopOptions::default(),
                subjects: Some(vec![
                    subj("S1", 1.0, &times, &y_opt, None),
                    subj("S2", 1.0, &times, &y_opt, None),
                ]),
                ..PopRequest::default()
            };
            let setup = Setup::new(&req_e).unwrap();
            let mut params = setup.start.clone();
            let mut sa = SaState::new(&setup);

            let make_p = |s_a: f64, s_b: f64| -> Vec<f64> {
                z_powers
                    .iter()
                    .enumerate()
                    .map(|(r, &zp)| {
                        let s = if r == 0 { s_a } else { s_b };
                        match zp {
                            0 => 5.0 + 0.2 * s,
                            1 => {
                                let sc = if times[0] > 100.0 { 1.0e-6 } else { 0.2 };
                                1.0 + sc * s
                            }
                            _ => {
                                let sc = if times[0] > 100.0 { 1.0e-11 } else { 0.2 };
                                sc * s
                            }
                        }
                    })
                    .collect()
            };

            let step_particles: [Vec<Vec<Vec<f64>>>; 4] = [
                vec![
                    vec![make_p(0.5, -0.2), make_p(-0.3, 0.4)],
                    vec![make_p(-0.2, 0.6), make_p(0.7, -0.5)],
                    vec![make_p(0.1, 0.1), make_p(0.2, -0.3)],
                ],
                vec![
                    vec![make_p(-0.4, 0.3), make_p(0.6, -0.1)],
                    vec![make_p(0.8, -0.4), make_p(-0.5, 0.2)],
                    vec![make_p(-0.1, 0.5), make_p(0.3, -0.6)],
                ],
                vec![
                    vec![make_p(0.3, 0.2), make_p(0.4, 0.1)],
                    vec![make_p(-0.6, -0.3), make_p(-0.2, 0.5)],
                    vec![make_p(0.9, -0.2), make_p(-0.1, 0.3)],
                ],
                vec![
                    vec![make_p(-0.7, 0.4), make_p(0.1, -0.2)],
                    vec![make_p(0.2, -0.5), make_p(0.8, 0.6)],
                    vec![make_p(0.4, 0.1), make_p(-0.6, -0.4)],
                ],
            ];
            let schedule: [(f64, SaemPhase); 4] = [
                (1.0, SaemPhase::K1),
                (0.5, SaemPhase::K2),
                (1.0 / 3.0, SaemPhase::K2),
                (0.25, SaemPhase::K2),
            ];

            // Compute exact convex weights over steps 0..4 induced by `sa_blend`.
            let mut weights = [0.0_f64; 4];
            for (idx, &(gamma, phase)) in schedule.iter().enumerate() {
                sa_and_m_step(
                    &setup,
                    &step_particles[idx],
                    &mut params,
                    &mut sa,
                    SaStepConfig {
                        gamma,
                        phase,
                        annealing_active: false,
                    },
                )
                .unwrap();
                if idx == 0 || gamma >= 1.0 {
                    weights = [0.0; 4];
                    weights[idx] = 1.0;
                } else {
                    for w in &mut weights {
                        *w *= 1.0 - gamma;
                    }
                    weights[idx] = gamma;
                }
            }

            // Direct exact SA-blended sum of squares at the final `(t1_eval, t2_eval)`.
            let t1_eval = if sa.centered_t1 {
                0.0
            } else {
                params.theta["theta1"]
            };
            let t2_eval = if sa.centered_t2 {
                0.0
            } else {
                params.theta["theta2"]
            };
            let mut direct_ssr = 0.0;
            for (idx, &w) in weights.iter().enumerate() {
                let mut step_ssr = 0.0;
                let chains = &step_particles[idx];
                for chain in chains {
                    for (eta_i, s) in chain.iter().zip(&setup.subjects) {
                        for (&t, &y) in s.times.iter().zip(&s.y) {
                            let z_term: f64 = z_powers
                                .iter()
                                .zip(eta_i)
                                .map(|(&zp, &e)| powi(t, zp as i32) * e)
                                .sum();
                            let pred = t1_eval + t2_eval * t + z_term;
                            step_ssr += sq(y - pred);
                        }
                    }
                }
                direct_ssr += w * (step_ssr / (chains.len() as f64));
            }
            let direct_var = direct_ssr / (setup.n_observations() as f64);
            let got_var = params.xi[0];
            assert!(
                (got_var - direct_var).abs() < 1e-11 * (1.0 + direct_var),
                "E z={z_powers:?} t0={}: got_var={got_var:.15e} direct_var={direct_var:.15e} diff={:.3e}",
                times[0],
                (got_var - direct_var).abs()
            );
        }
    }

    #[test]
    fn r4_1_combined_xi_k2_box_qp_eliminates_boundary_bias() {
        let pos_zero_bits = 0.0_f64.to_bits();

        // 1a. Single-step boundary arrival at a* = 0 from [1e-3, b_mle]:
        //     must match exact Schur-compensated step (no +11.9% / +7.3% uncompensated kick).
        let prop_single: Vec<(f64, f64)> = vec![
            (1.05, 1.0),
            (0.95, 1.0),
            (10.8, 10.0),
            (9.2, 10.0),
            (55.0, 50.0),
            (45.0, 50.0),
            (112.0, 100.0),
            (88.0, 100.0),
        ];
        let b_var_single: f64 = prop_single
            .iter()
            .map(|&(y, yh)| sq((y - yh) / yh))
            .sum::<f64>()
            / (prop_single.len() as f64);

        for (em, b_mle, max_kick_rel) in [
            (ErrorModel::Combined, b_var_single, 0.035_f64),
            (
                ErrorModel::CombinedSd,
                caladrius_math::sqrt(b_var_single),
                0.005_f64,
            ),
        ] {
            let setup = pk1_iv_setup(
                false,
                em.id(),
                vec![0.1, 0.1],
                BTreeMap::new(),
                BTreeMap::new(),
            );
            let mut params = setup.start.clone();
            params.xi = vec![1e-3, b_mle];
            let (g0, info0) = eval_xi_score_info(em, &params.xi, &prop_single, 1).unwrap();
            let mut sa = SaState::new(&setup);
            sa.h_xi = info0.clone();
            sa.has_h_xi = true;

            let gamma = 0.5_f64;
            update_combined_xi(
                &setup,
                &prop_single,
                1,
                &mut params,
                &mut sa,
                SaStepConfig {
                    gamma,
                    phase: SaemPhase::K2,
                    annealing_active: false,
                },
            )
            .unwrap();

            // Coordinate 0 lands on exact +0.0 (never -0.0); coordinate 1 matches Schur complement.
            assert_eq!(
                params.xi[0].to_bits(),
                pos_zero_bits,
                "{em:?} a*=0 single-step expected +0.0, got {:e}",
                params.xi[0]
            );
            let want_delta_b = (gamma * g0[1] - info0.at(1, 0) * (-1e-3)) / info0.at(1, 1);
            let want_b = b_mle + want_delta_b;
            assert!(
                (params.xi[1] - want_b).abs() < 1e-12,
                "{em:?} a*=0 single-step xi[1]={} want_schur={want_b}",
                params.xi[1]
            );
            let rel_kick = (params.xi[1] - b_mle).abs() / b_mle;
            assert!(
                rel_kick < max_kick_rel,
                "{em:?} a*=0 single-step rel_kick={rel_kick:.4} >= {max_kick_rel}"
            );
        }

        // 1b. Symmetric single-step boundary arrival at b* = 0 from [a_mle, 1e-3].
        let add_single: Vec<(f64, f64)> = vec![
            (1.6, 1.0),
            (0.4, 1.0),
            (10.5, 10.0),
            (9.5, 10.0),
            (50.4, 50.0),
            (49.6, 50.0),
            (100.2, 100.0),
            (99.8, 100.0),
        ];
        let a_var_single: f64 =
            add_single.iter().map(|&(y, yh)| sq(y - yh)).sum::<f64>() / (add_single.len() as f64);

        for (em, a_mle, b_start) in [
            (ErrorModel::Combined, a_var_single, 1e-5_f64),
            (
                ErrorModel::CombinedSd,
                caladrius_math::sqrt(a_var_single),
                1e-3_f64,
            ),
        ] {
            let setup = pk1_iv_setup(
                false,
                em.id(),
                vec![0.5, 0.1],
                BTreeMap::new(),
                BTreeMap::new(),
            );
            let mut params = setup.start.clone();
            params.xi = vec![a_mle, b_start];
            let (g0, info0) = eval_xi_score_info(em, &params.xi, &add_single, 1).unwrap();
            let mut sa = SaState::new(&setup);
            sa.h_xi = info0.clone();
            sa.has_h_xi = true;

            let gamma = 0.5_f64;
            update_combined_xi(
                &setup,
                &add_single,
                1,
                &mut params,
                &mut sa,
                SaStepConfig {
                    gamma,
                    phase: SaemPhase::K2,
                    annealing_active: false,
                },
            )
            .unwrap();

            assert_eq!(
                params.xi[1].to_bits(),
                pos_zero_bits,
                "{em:?} b*=0 single-step expected +0.0, got {:e}",
                params.xi[1]
            );
            let want_delta_a = (gamma * g0[0] - info0.at(0, 1) * (-b_start)) / info0.at(0, 0);
            let want_a = a_mle + want_delta_a;
            assert!(
                (params.xi[0] - want_a).abs() < 1e-12,
                "{em:?} b*=0 single-step xi[0]={} want_schur={want_a}",
                params.xi[0]
            );
        }

        // 2. Stochastic cyclic K2 trajectories (alpha = 0.6, 1:9 cyclic hi/lo starting at exact
        //    pooled MLE, N = 10_000) across both ErrorModel::Combined and ErrorModel::CombinedSd
        //    and both boundary regimes (a* = 0 and b* = 0): verify boundary oscillations occur,
        //    bias decays from N = 2_000 to N = 10_000, and final relative bias is < 0.3%.
        let prop_hi: Vec<(f64, f64)> = vec![
            (1.25, 1.0),
            (0.75, 1.0),
            (10.8, 10.0),
            (9.2, 10.0),
            (55.0, 50.0),
            (45.0, 50.0),
            (110.0, 100.0),
            (90.0, 100.0),
        ];
        let prop_lo: Vec<(f64, f64)> = vec![
            (1.005, 1.0),
            (0.995, 1.0),
            (10.5, 10.0),
            (9.5, 10.0),
            (55.0, 50.0),
            (45.0, 50.0),
            (110.0, 100.0),
            (90.0, 100.0),
        ];
        let b_var_hi: f64 = prop_hi
            .iter()
            .map(|&(y, yh)| sq((y - yh) / yh))
            .sum::<f64>()
            / (prop_hi.len() as f64);
        let b_var_lo: f64 = prop_lo
            .iter()
            .map(|&(y, yh)| sq((y - yh) / yh))
            .sum::<f64>()
            / (prop_lo.len() as f64);
        let b_var_star = 0.1 * b_var_hi + 0.9 * b_var_lo;

        let add_hi: Vec<(f64, f64)> = vec![
            (1.5, 1.0),
            (0.5, 1.0),
            (10.5, 10.0),
            (9.5, 10.0),
            (50.5, 50.0),
            (49.5, 50.0),
            (101.2, 100.0),
            (98.8, 100.0),
        ];
        let add_lo: Vec<(f64, f64)> = vec![
            (1.6, 1.0),
            (0.4, 1.0),
            (10.5, 10.0),
            (9.5, 10.0),
            (50.4, 50.0),
            (49.6, 50.0),
            (100.2, 100.0),
            (99.8, 100.0),
        ];
        let a_var_hi: f64 =
            add_hi.iter().map(|&(y, yh)| sq(y - yh)).sum::<f64>() / (add_hi.len() as f64);
        let a_var_lo: f64 =
            add_lo.iter().map(|&(y, yh)| sq(y - yh)).sum::<f64>() / (add_lo.len() as f64);
        let a_var_star = 0.1 * a_var_hi + 0.9 * a_var_lo;

        let run_cyclic = |label: &str,
                          em: ErrorModel,
                          xi_star: [f64; 2],
                          boundary_idx: usize,
                          pairs_hi: &[(f64, f64)],
                          pairs_lo: &[(f64, f64)]| {
            let free_coord = 1 - boundary_idx;

            // Verify xi_star is the exact pooled KKT boundary MLE.
            let (g_hi, _) = eval_xi_score_info(em, &xi_star, pairs_hi, 1).unwrap();
            let (g_lo, _) = eval_xi_score_info(em, &xi_star, pairs_lo, 1).unwrap();
            let g_pool_b = 0.1 * g_hi[boundary_idx] + 0.9 * g_lo[boundary_idx];
            let g_pool_f = 0.1 * g_hi[free_coord] + 0.9 * g_lo[free_coord];
            assert!(
                g_pool_b < 0.0,
                "{label}: expected active boundary g_pool_b={g_pool_b}"
            );
            assert!(
                g_pool_f.abs() < 1e-11,
                "{label}: expected exact pooled MLE g_pool_f={g_pool_f}"
            );

            let setup = pk1_iv_setup(
                false,
                em.id(),
                vec![0.2, 0.2],
                BTreeMap::new(),
                BTreeMap::new(),
            );
            let mut params = setup.start.clone();
            params.xi = xi_star.to_vec();
            let mut sa = SaState::new(&setup);

            let neg_zero_bits = (-0.0_f64).to_bits();
            let mut clip_count = 0_u32;
            let mut bias_2k = 0.0_f64;

            for k in 1..=10_000_u32 {
                let gamma = caladrius_math::pow(f64::from(k + 1), -0.6);
                let batch = if k % 10 == 1 { pairs_hi } else { pairs_lo };
                let prev_b = params.xi[boundary_idx];
                update_combined_xi(
                    &setup,
                    batch,
                    1,
                    &mut params,
                    &mut sa,
                    SaStepConfig {
                        gamma,
                        phase: SaemPhase::K2,
                        annealing_active: false,
                    },
                )
                .unwrap();
                assert_ne!(
                    params.xi[0].to_bits(),
                    neg_zero_bits,
                    "{label} k={k}: xi[0] is -0.0"
                );
                assert_ne!(
                    params.xi[1].to_bits(),
                    neg_zero_bits,
                    "{label} k={k}: xi[1] is -0.0"
                );
                if prev_b > 0.0 && params.xi[boundary_idx] == 0.0 {
                    clip_count += 1;
                }
                if k == 2_000 {
                    bias_2k =
                        (params.xi[free_coord] - xi_star[free_coord]).abs() / xi_star[free_coord];
                }
            }

            let bias_10k =
                (params.xi[free_coord] - xi_star[free_coord]).abs() / xi_star[free_coord];
            assert!(
                clip_count >= 500,
                "{label}: expected frequent boundary clips, got {clip_count}"
            );
            assert!(
                bias_10k < 0.003,
                "{label}: permanent K2 boundary bias at N=10_000: rel_bias={:.4}% (xi={:?}, star={:?})",
                100.0 * bias_10k,
                params.xi,
                xi_star
            );
            assert!(
                bias_10k < bias_2k,
                "{label}: bias failed to decay from N=2_000 ({:.4}%) to N=10_000 ({:.4}%)",
                100.0 * bias_2k,
                100.0 * bias_10k
            );
        };

        run_cyclic(
            "Combined a*=0",
            ErrorModel::Combined,
            [0.0, b_var_star],
            0,
            &prop_hi,
            &prop_lo,
        );
        run_cyclic(
            "CombinedSd a*=0",
            ErrorModel::CombinedSd,
            [0.0, caladrius_math::sqrt(b_var_star)],
            0,
            &prop_hi,
            &prop_lo,
        );
        run_cyclic(
            "Combined b*=0",
            ErrorModel::Combined,
            [a_var_star, 0.0],
            1,
            &add_hi,
            &add_lo,
        );
        run_cyclic(
            "CombinedSd b*=0",
            ErrorModel::CombinedSd,
            [caladrius_math::sqrt(a_var_star), 0.0],
            1,
            &add_hi,
            &add_lo,
        );

        // 3. Verify fixed_xi preservation in K2 (both [true, false] and [false, true]).
        for (fixed_key, fixed_idx, free_coord) in [("a", 0_usize, 1_usize), ("b", 1_usize, 0_usize)]
        {
            let mut fixed = BTreeMap::new();
            fixed.insert(fixed_key.to_string(), 0.25);
            let setup = pk1_iv_setup(false, "combined", vec![0.25, 0.25], fixed, BTreeMap::new());
            let mut params = setup.start.clone();
            let fixed_bits = params.xi[fixed_idx].to_bits();
            let mut sa = SaState::new(&setup);
            update_combined_xi(
                &setup,
                &prop_single,
                1,
                &mut params,
                &mut sa,
                SaStepConfig {
                    gamma: 0.5,
                    phase: SaemPhase::K2,
                    annealing_active: false,
                },
            )
            .unwrap();
            assert_eq!(
                params.xi[fixed_idx].to_bits(),
                fixed_bits,
                "K2 mutated fixed_xi[{fixed_idx}]"
            );
            assert!(params.xi[free_coord].is_finite() && params.xi[free_coord] >= 0.0);
        }

        // 4. Verify K2 dyadic halving preserves strict positivity when a `yhat == 0` point
        //    makes `xi[0] == 0` infeasible (eval_xi_obj == None at nu = 1.0, valid at nu = 0.5).
        let mut with_zero_yhat = prop_single;
        with_zero_yhat.push((0.0, 0.0));
        for (em, b_mle) in [
            (ErrorModel::Combined, b_var_single),
            (ErrorModel::CombinedSd, caladrius_math::sqrt(b_var_single)),
        ] {
            let setup = pk1_iv_setup(
                false,
                em.id(),
                vec![0.1, 0.1],
                BTreeMap::new(),
                BTreeMap::new(),
            );
            let mut params = setup.start.clone();
            params.xi = vec![1e-3, b_mle];
            let mut sa = SaState::new(&setup);
            update_combined_xi(
                &setup,
                &with_zero_yhat,
                1,
                &mut params,
                &mut sa,
                SaStepConfig {
                    gamma: 0.5,
                    phase: SaemPhase::K2,
                    annealing_active: false,
                },
            )
            .unwrap();
            assert!(
                params.xi[0] > 0.0 && params.xi[0] < 1e-3,
                "{em:?} yhat==0 K2 halving expected 0 < xi[0] < 1e-3, got {:e}",
                params.xi[0]
            );
            assert!(eval_xi_obj(em, &params.xi, &with_zero_yhat, 1).is_some());
        }
    }

    #[test]
    fn log_theta_bound_writeback_snaps_exact_natural_bounds_across_inward_ulp_cases() {
        // Verify that `exp(log(0.3)) < 0.3` and `exp(log(2.6)) > 2.6` genuinely round inward by
        // 1 ULP under `caladrius-math`, proving this test guards against Defect C1-1.
        assert!(caladrius_math::exp(caladrius_math::log(0.3)) < 0.3);
        assert!(caladrius_math::exp(caladrius_math::log(2.6)) > 2.6);

        let cases = [
            // (label, block, start_cl, bounds_cl, s1_cl, expected_cl)
            (
                "diag_hi_0.3",
                false,
                0.25,
                Bounds {
                    lower: None,
                    upper: Some(0.3),
                },
                caladrius_math::log(1.5),
                0.3_f64,
            ),
            (
                "block_hi_0.3",
                true,
                0.25,
                Bounds {
                    lower: None,
                    upper: Some(0.3),
                },
                caladrius_math::log(1.5),
                0.3_f64,
            ),
            (
                "diag_lo_2.6",
                false,
                3.0,
                Bounds {
                    lower: Some(2.6),
                    upper: None,
                },
                caladrius_math::log(1.5),
                2.6_f64,
            ),
            (
                "block_lo_2.6",
                true,
                3.0,
                Bounds {
                    lower: Some(2.6),
                    upper: None,
                },
                caladrius_math::log(1.5),
                2.6_f64,
            ),
            // Large |s1| vs small |hi_mu| tests block-QP `s1 + (hi_mu - s1)` cancellation guard.
            (
                "block_hi_1.05_large_s1",
                true,
                0.9,
                Bounds {
                    lower: None,
                    upper: Some(1.05),
                },
                3.5,
                1.05_f64,
            ),
        ];

        for (label, block, start_cl, cl_bounds, s1_cl, expected_cl) in cases {
            let omega = if block {
                vec![vec![0.16, 0.08], vec![0.08, 0.25]]
            } else {
                vec![vec![0.16, 0.0], vec![0.0, 0.25]]
            };
            let req = PopRequest {
                model: Some("pk1.iv_bolus".to_string()),
                initial: [("cl".to_string(), start_cl), ("v".to_string(), 10.0)]
                    .into_iter()
                    .collect(),
                random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
                omega: Some(omega),
                omega_shape: Some(if block { "block" } else { "diagonal" }.to_string()),
                error_model: Some("additive".to_string()),
                error_init: Some(vec![0.2]),
                bounds: BTreeMap::from([("cl".to_string(), cl_bounds)]),
                subjects: Some(vec![
                    subj(
                        "S1",
                        100.0,
                        &[1.0, 2.0, 4.0],
                        &[Some(9.2), Some(8.1), Some(6.4)],
                        None,
                    ),
                    subj(
                        "S2",
                        100.0,
                        &[1.0, 2.0, 4.0],
                        &[Some(10.4), Some(9.0), Some(7.0)],
                        None,
                    ),
                ]),
                ..PopRequest::default()
            };
            let setup = Setup::new(&req).unwrap();
            let layout = setup.layout();
            let cl_idx = layout
                .coords
                .iter()
                .position(|c| matches!(c, phi::Coord::Theta { name, log: true } if name == "cl"))
                .expect("cl must be a log-scale free coordinate");

            let mut params = setup.start.clone();
            let mut sa = SaState::new(&setup);
            sa.has_stats = true;
            sa.s1 = vec![s1_cl, caladrius_math::log(10.0)];
            let prev_l = params.l.clone();

            let mu_applied = update_mu(&setup, &mut params, &sa, &prev_l).unwrap();
            assert_eq!(
                params.theta["cl"].to_bits(),
                expected_cl.to_bits(),
                "{label}: theta[cl] must equal exact natural bound {expected_cl}"
            );
            assert_eq!(
                mu_applied[0].to_bits(),
                caladrius_math::log(expected_cl).to_bits(),
                "{label}: returned mu_applied must stay bit-exact with log(bound)"
            );

            let phi_hat = layout.phi(&params);
            assert!(
                layout.on_bound(&phi_hat, cl_idx),
                "{label}: layout.on_bound must detect exact active bound"
            );
        }
    }
}
