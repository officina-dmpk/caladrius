//! Post-SAEM Empirical Bayes Estimate (EBE) centering and Importance Sampling (IS) marginal
//! log-likelihood estimation (`OFV`, `ESS`, `MC-SE`, quality flags).
//!
//! For each active subject `i`, Importance Sampling centers a proposal distribution (multivariate
//! Student-t with `df` degrees of freedom or multivariate Gaussian) at the conditional posterior
//! mode `(eta_hat_i, Gamma_i)` obtained via [`crate::pop::inner::InnerProblem::solve`] and
//! zero-lag observed Hessian inversion (with graceful fallback to expected-information posterior
//! covariance, then to empirical `K2` MCMC moments, then to the prior `(0, Omega)`).
//!
//! Drawn particles and strictly positive self-normalized weights are retained in flat row-major
//! layout for zero-copy reuse by [`super::fisher::louis_covariance`].

use crate::linalg::Mat;
use crate::pop::dense;
use crate::pop::evaluation::{Evaluation, Linearisation, SubjectValue, inner_step, linearise};
use crate::pop::inner::{self, InnerProblem};
use crate::pop::phi::Params;
use crate::pop::rng::Rng;
use crate::pop::saem::mcmc::{
    log_prior_const, log_prior_with_const, lower_mul, prior_mean, subject_log_obs,
};
use crate::pop::saem::options::{
    ImportanceSamplingSummary, IsProposal, ResolvedSaemOptions, SubjectIsSummary,
};
use crate::pop::structure::SubjectModel;
use crate::pop::{OfvConvention, PopError, PopErrorCode, Setup, invalid, subject_theta};

/// Absolute ESS threshold for raising `"low_is_ess"` (paired with [`LOW_IS_ESS_RATIO`]).
const LOW_IS_ESS_ABS: f64 = 200.0;
/// Relative ESS threshold (`0.05 * is_draws`) for raising `"low_is_ess"`.
const LOW_IS_ESS_RATIO: f64 = 0.05;
/// Monte Carlo standard error threshold (on OFV) for raising `"high_is_mc_se"`.
const HIGH_IS_MC_SE_OFV: f64 = 1.0;

/// Empirical `K2` posterior moments for one subject in `eta = phi - mu` coordinates, used as
/// Tier 2 EBE fallback whenever [`InnerProblem::solve`] or Laplace covariance fails.
#[derive(Debug, Clone)]
pub(crate) struct SubjectEmpirical {
    pub count: u64,
    pub eta_mean: Vec<f64>,
    pub cov: Mat,
}

#[derive(Debug, Clone)]
struct SubjectWelford {
    count: u64,
    mean_phi: Vec<f64>,
    m2_phi: Mat,
}

impl SubjectWelford {
    fn new(q: usize) -> Self {
        Self {
            count: 0,
            mean_phi: vec![0.0; q],
            m2_phi: Mat::zeros(q, q),
        }
    }

    /// Symmetric multivariate Welford update in centered `phi` coordinates:
    /// `m2 += ((n - 1) / n) * delta * delta^T` is algebraically exact, symmetric PSD at every step,
    /// and immune to catastrophic cancellation under large location shifts.
    fn push(&mut self, phi: &[f64]) {
        let q = self.mean_phi.len();
        if phi.len() != q || !phi.iter().all(|x| x.is_finite()) {
            return;
        }
        self.count = self.count.saturating_add(1);
        let n_f = self.count as f64;
        let inv_n = 1.0 / n_f;
        let w_cov = ((self.count - 1) as f64) * inv_n;

        let mut delta = Vec::with_capacity(q);
        for (m, &x) in self.mean_phi.iter_mut().zip(phi) {
            let d = x - *m;
            *m += d * inv_n;
            delta.push(d);
        }
        for (r, &dr) in delta.iter().enumerate() {
            for (c, &dc) in delta.iter().enumerate().take(r + 1) {
                let next = self.m2_phi.at(r, c) + w_cov * dr * dc;
                self.m2_phi.set(r, c, next);
                if c != r {
                    self.m2_phi.set(c, r, next);
                }
            }
        }
    }
}

/// Online per-subject `K2` empirical posterior accumulator in centered `phi` coordinates.
#[derive(Debug, Clone)]
pub(crate) struct K2EmpiricalAccumulator {
    subjects: Vec<SubjectWelford>,
    q: usize,
}

impl K2EmpiricalAccumulator {
    pub(crate) fn new(n_subjects: usize, q: usize) -> Self {
        Self {
            subjects: (0..n_subjects).map(|_| SubjectWelford::new(q)).collect(),
            q,
        }
    }

    /// Records all chains' particles from one `K2` iteration in canonical `(chain, subject)` order.
    pub(crate) fn push_iteration(&mut self, setup: &Setup, particles: &[Vec<Vec<f64>>]) {
        for chain in particles {
            for ((acc, s), phi) in self.subjects.iter_mut().zip(&setup.subjects).zip(chain) {
                if s.y.is_empty() {
                    continue;
                }
                acc.push(phi);
            }
        }
    }

    /// Shifts accumulated `K2` means into `eta = phi - mu_final` coordinates and computes sample
    /// covariances (shift-invariant across all `CenteredSlot` types).
    pub(crate) fn finalize(
        &self,
        setup: &Setup,
        final_params: &Params,
    ) -> Result<Vec<SubjectEmpirical>, PopError> {
        let mu_final = prior_mean(setup, final_params)
            .ok_or_else(|| invalid("initial", "non-positive or non-finite final typical values"))?;
        let q = self.q;
        let mut out = Vec::with_capacity(self.subjects.len());
        for acc in &self.subjects {
            if acc.count == 0 {
                out.push(SubjectEmpirical {
                    count: 0,
                    eta_mean: vec![0.0; q],
                    cov: Mat::zeros(q, q),
                });
                continue;
            }
            let eta_mean: Vec<f64> = acc
                .mean_phi
                .iter()
                .zip(&mu_final)
                .map(|(&mp, &mf)| mp - mf)
                .collect();
            let mut cov = Mat::zeros(q, q);
            if acc.count >= 2 {
                let denom = (acc.count - 1) as f64;
                for r in 0..q {
                    for c in 0..=r {
                        let v = 0.5 * (acc.m2_phi.at(r, c) + acc.m2_phi.at(c, r)) / denom;
                        cov.set(r, c, v);
                        if c != r {
                            cov.set(c, r, v);
                        }
                    }
                }
            }
            out.push(SubjectEmpirical {
                count: acc.count,
                eta_mean,
                cov,
            });
        }
        Ok(out)
    }
}

/// Exact grouped recurrence for `ln Gamma((nu + q) / 2) - ln Gamma(nu / 2)` for integers
/// `nu >= 1`, `q >= 0`, using only `caladrius_math::log` and `PI` (zero `lgamma` dependency,
/// zero catastrophic cancellation across all four `(nu, q)` parities).
pub(crate) fn ln_gamma_diff(nu: u32, q: u32) -> Option<f64> {
    if nu == 0 {
        return None;
    }
    if q == 0 {
        return Some(0.0);
    }
    let nu_u = u64::from(nu);
    let q_u = u64::from(q);
    let half_ln_pi = 0.5 * caladrius_math::log(std::f64::consts::PI);

    let val = if q_u % 2 == 0 {
        // q = 2k even: Gamma(nu/2 + k) / Gamma(nu/2) = prod_{j=0}^{k-1} (nu/2 + j).
        let k = q_u / 2;
        let base = 0.5 * (nu_u as f64);
        let mut sum = 0.0;
        for j in 0..k {
            sum += caladrius_math::log(base + (j as f64));
        }
        sum
    } else if nu_u % 2 == 0 {
        // q = 2k + 1 odd, nu = 2a even (a >= 1, k >= 0):
        // Gamma(a + k + 1/2) / Gamma(a)
        //   = sqrt(pi) * (1/2) * prod_{j=1}^{a-1} ((j + 1/2) / j) * prod_{j=a}^{a+k-1} (j + 1/2).
        let a = nu_u / 2;
        let k = q_u / 2;
        let mut sum = half_ln_pi + caladrius_math::log(0.5);
        for j in 1..a {
            let jf = j as f64;
            sum += caladrius_math::log((jf + 0.5) / jf);
        }
        for j in a..(a + k) {
            sum += caladrius_math::log((j as f64) + 0.5);
        }
        sum
    } else {
        // q = 2k + 1 odd, nu = 2a + 1 odd (a >= 0, k >= 0):
        // Gamma(a + k + 1) / Gamma(a + 1/2)
        //   = (1 / sqrt(pi)) * prod_{j=0}^{a-1} ((j + 1) / (j + 1/2)) * prod_{j=a+1}^{a+k} j.
        let a = nu_u / 2;
        let k = q_u / 2;
        let mut sum = -half_ln_pi;
        for j in 0..a {
            let jf = j as f64;
            sum += caladrius_math::log((jf + 1.0) / (jf + 0.5));
        }
        for j in (a + 1)..=(a + k) {
            sum += caladrius_math::log(j as f64);
        }
        sum
    };
    val.is_finite().then_some(val)
}

/// Precomputed per-subject proposal log-density evaluator.
enum ProposalLogDensity<'a> {
    StudentT {
        center: &'a [f64],
        scale_chol: &'a Mat,
        df: u32,
        log_const: f64,
    },
    Gaussian {
        center: &'a [f64],
        scale_chol: &'a Mat,
        log_const: f64,
    },
}

impl<'a> ProposalLogDensity<'a> {
    fn new(proposal: IsProposal, center: &'a [f64], scale_chol: &'a Mat) -> Option<Self> {
        let q = center.len();
        if scale_chol.rows() != q || scale_chol.cols() != q {
            return None;
        }
        match proposal {
            IsProposal::StudentT { df } => {
                let q_u32 = u32::try_from(q).ok()?;
                let delta = ln_gamma_diff(df, q_u32)?;
                let mut log_det_half = 0.0;
                for r in 0..q {
                    let d = scale_chol.at(r, r);
                    if !(d.is_finite() && d > 0.0) {
                        return None;
                    }
                    log_det_half += caladrius_math::log(d);
                }
                let nu_f = f64::from(df);
                let q_f = q as f64;
                let log_const = delta
                    - 0.5 * q_f * caladrius_math::log(nu_f * std::f64::consts::PI)
                    - log_det_half;
                log_const.is_finite().then_some(Self::StudentT {
                    center,
                    scale_chol,
                    df,
                    log_const,
                })
            }
            IsProposal::Gaussian => {
                let log_const = log_prior_const(scale_chol)?;
                Some(Self::Gaussian {
                    center,
                    scale_chol,
                    log_const,
                })
            }
        }
    }

    fn log_density(&self, eta: &[f64]) -> Option<f64> {
        match *self {
            Self::StudentT {
                center,
                scale_chol,
                df,
                log_const,
            } => {
                let q = center.len();
                if eta.len() != q || !eta.iter().all(|x| x.is_finite()) {
                    return None;
                }
                let diff: Vec<f64> = eta.iter().zip(center).map(|(&e, &c)| e - c).collect();
                let u = dense::forward(scale_chol, &diff);
                let quad: f64 = u.iter().map(|&x| x * x).sum();
                if !(quad.is_finite() && quad >= 0.0) {
                    return None;
                }
                let nu_f = f64::from(df);
                let q_f = q as f64;
                let val = log_const - 0.5 * (nu_f + q_f) * caladrius_math::log1p(quad / nu_f);
                val.is_finite().then_some(val)
            }
            Self::Gaussian {
                center,
                scale_chol,
                log_const,
            } => {
                if eta.len() != center.len() || !eta.iter().all(|x| x.is_finite()) {
                    return None;
                }
                let diff: Vec<f64> = eta.iter().zip(center).map(|(&e, &c)| e - c).collect();
                log_prior_with_const(&diff, scale_chol, log_const)
            }
        }
    }
}

/// Checks that every entry of `m` is finite and its diagonal is strictly positive.
fn valid_lower_chol(m: &Mat, q: usize) -> bool {
    if m.rows() != q || m.cols() != q {
        return false;
    }
    for r in 0..q {
        let d = m.at(r, r);
        if !(d.is_finite() && d > 0.0) {
            return false;
        }
        for c in 0..r {
            if !m.at(r, c).is_finite() {
                return false;
            }
        }
    }
    true
}

/// Minimal SPD regularization of empirical `K2` posterior covariance for Tier 2 EBE fallback.
/// Returns `emp_cov` unmodified when genuinely SPD; if rank-deficient, lifts only degenerate
/// whitened eigenvalues (`< 1e-6` in `L_omega^-1 C L_omega^-T` coordinates) to `0.25` via Jacobi
/// spectral decomposition so unexplored directions retain a well-spread proposal without distorting
/// explored directions; falls back to `l_omega` if `count < 2` or completely degenerate.
fn regularize_empirical_cov(emp_cov: &Mat, count: u64, omega: &Mat, l_omega: &Mat) -> Mat {
    let q = omega.rows();
    if count < 2 || emp_cov.rows() != q || emp_cov.cols() != q {
        return l_omega.clone();
    }
    let mut c_sym = Mat::zeros(q, q);
    let mut tr_c = 0.0;
    let mut tr_om = 0.0;
    let mut all_diag_well_scaled = true;
    for r in 0..q {
        let om_rr = omega.at(r, r);
        tr_om += om_rr;
        for c in 0..=r {
            let v = 0.5 * (emp_cov.at(r, c) + emp_cov.at(c, r));
            if !v.is_finite() {
                return l_omega.clone();
            }
            c_sym.set(r, c, v);
            if c != r {
                c_sym.set(c, r, v);
            }
        }
        let d = c_sym.at(r, r);
        if d < 0.0 {
            return l_omega.clone();
        }
        tr_c += d;
        if d < 1e-12 * om_rr.max(1e-24) {
            all_diag_well_scaled = false;
        }
    }

    if all_diag_well_scaled
        && let Some(l_c) = dense::cholesky(&c_sym)
        && valid_lower_chol(&l_c, q)
        && (0..q).all(|r| {
            let lr = l_c.at(r, r);
            let lo = l_omega.at(r, r);
            lr * lr >= 1e-8 * (lo * lo).max(1e-24)
        })
    {
        return l_c;
    }

    if tr_c > 1e-12 * tr_om.max(1e-24) {
        // Transform to whitened prior coordinates W = L_omega^-1 C_sym L_omega^-T,
        // floor degenerate eigenvalues (< 1e-6) up to 0.25, and map back.
        let l_inv = dense::lower_inverse(l_omega);
        let mut tmp = Mat::zeros(q, q);
        for r in 0..q {
            for c in 0..q {
                let mut s = 0.0;
                for k in 0..=r {
                    s += l_inv.at(r, k) * c_sym.at(k, c);
                }
                tmp.set(r, c, s);
            }
        }
        let mut w = Mat::zeros(q, q);
        for r in 0..q {
            for c in 0..=r {
                let mut s = 0.0;
                for k in 0..=c {
                    s += tmp.at(r, k) * l_inv.at(c, k);
                }
                if !s.is_finite() {
                    return l_omega.clone();
                }
                w.set(r, c, s);
                if c != r {
                    w.set(c, r, s);
                }
            }
        }
        let (eig_vals, eig_vecs) = crate::linalg::jacobi(&w);
        let mut w_reg = Mat::zeros(q, q);
        for k in 0..q {
            let lam = eig_vals.at(k, k);
            if !lam.is_finite() {
                return l_omega.clone();
            }
            let lam_reg = if lam < 1e-6 { 0.25 } else { lam };
            for r in 0..q {
                let vr = eig_vecs.at(r, k);
                for c in 0..=r {
                    let next = w_reg.at(r, c) + lam_reg * vr * eig_vecs.at(c, k);
                    w_reg.set(r, c, next);
                    if c != r {
                        w_reg.set(c, r, next);
                    }
                }
            }
        }
        // C_reg = L_omega * W_reg * L_omega^T.
        let mut lw = Mat::zeros(q, q);
        for r in 0..q {
            for c in 0..q {
                let mut s = 0.0;
                for k in 0..=r {
                    s += l_omega.at(r, k) * w_reg.at(k, c);
                }
                lw.set(r, c, s);
            }
        }
        let mut c_reg = Mat::zeros(q, q);
        for r in 0..q {
            for c in 0..=r {
                let mut s = 0.0;
                for k in 0..=c {
                    s += lw.at(r, k) * l_omega.at(c, k);
                }
                c_reg.set(r, c, s);
                if c != r {
                    c_reg.set(c, r, s);
                }
            }
        }
        if let Some(l_reg) = dense::cholesky(&c_reg)
            && valid_lower_chol(&l_reg, q)
        {
            return l_reg;
        }
    }

    l_omega.clone()
}

/// Per-subject Importance Sampling output, retaining strictly positive normalized weights and
/// flat `eta` particles for direct zero-copy reuse by [`super::fisher::louis_covariance`].
#[derive(Debug, Clone)]
pub(crate) struct SubjectIsOutput {
    pub active: bool,
    pub eta_hat: Option<Vec<f64>>,
    pub newton_decrement: Option<f64>,
    pub linearisation: Option<Linearisation>,
    pub ofv: f64,
    /// Self-normalized IS weights `w_tilde_{i,r} > 0`, summing to `1.0` (length `n_kept`).
    pub weights: Vec<f64>,
    /// Positive-weight particles in `eta` coordinates, row-major flat (length `n_kept * q`).
    pub eta_flat: Vec<f64>,
    pub q: usize,
}

impl SubjectIsOutput {
    fn inactive(q: usize) -> Self {
        Self {
            active: false,
            eta_hat: None,
            newton_decrement: None,
            linearisation: None,
            ofv: 0.0,
            weights: Vec::new(),
            eta_flat: Vec::new(),
            q,
        }
    }

    pub(crate) fn n_particles(&self) -> usize {
        self.weights.len()
    }

    pub(crate) fn eta_particle(&self, r: usize) -> Option<&[f64]> {
        let start = r.checked_mul(self.q)?;
        let end = start.checked_add(self.q)?;
        self.eta_flat.get(start..end)
    }
}

/// Complete Importance Sampling output for all subjects in dataset order.
#[derive(Debug, Clone)]
pub(crate) struct IsOutput {
    /// 1-to-1 aligned with `setup.subjects` (empty subjects have `active == false`).
    pub subjects: Vec<SubjectIsOutput>,
    /// Count of active subjects where EBE fell back (`SaemDiagnostics::ebe_fallbacks`).
    pub ebe_fallbacks: u32,
    /// Aggregate summary (`SaemDiagnostics::importance_sampling`).
    pub summary: ImportanceSamplingSummary,
}

impl IsOutput {
    /// Converts into [`Evaluation`] for [`crate::pop::diagnostics::subject_diagnostics`] and
    /// [`crate::pop::diagnostics::shrinkage`].
    pub(crate) fn to_evaluation(&self) -> Evaluation {
        let subjects = self
            .subjects
            .iter()
            .map(|s| {
                if !s.active {
                    SubjectValue {
                        core: 0.0,
                        eta: None,
                        decrement: None,
                        posterior_cov: None,
                        obs_hess_chol: None,
                        obs_hess_fresh: false,
                        linearisation: None,
                    }
                } else {
                    SubjectValue {
                        core: 0.0,
                        eta: s.eta_hat.clone(),
                        decrement: s.newton_decrement,
                        posterior_cov: None,
                        obs_hess_chol: None,
                        obs_hess_fresh: false,
                        linearisation: s.linearisation.clone(),
                    }
                }
            })
            .collect();
        Evaluation {
            subjects,
            core: 0.0,
        }
    }
}

fn is_inner_failed(draws: u32, id: &str, detail: &str) -> PopError {
    PopError {
        code: PopErrorCode::InnerFailed,
        message: format!(
            "importance sampling failed for subject {id} ({draws} draws): {detail}; check the model, omega and error parameters"
        ),
    }
}

/// Evaluates post-SAEM EBEs and Importance Sampling marginal log-likelihood / OFV.
#[cfg(test)]
pub(crate) fn evaluate_is(
    setup: &Setup,
    params: &Params,
    opts: &ResolvedSaemOptions,
    k2_empirical: Option<&[SubjectEmpirical]>,
    rng: &mut Rng,
) -> Result<IsOutput, PopError> {
    evaluate_is_with_hook(setup, params, opts, k2_empirical, rng, &|_| false)
}

/// [`evaluate_is`], with a test hook `fail_inner` to inject deterministic EBE solve failures.
pub(crate) fn evaluate_is_with_hook(
    setup: &Setup,
    params: &Params,
    opts: &ResolvedSaemOptions,
    k2_empirical: Option<&[SubjectEmpirical]>,
    rng: &mut Rng,
    fail_inner: &dyn Fn(&str) -> bool,
) -> Result<IsOutput, PopError> {
    let q = setup.random_effects.len();
    if q == 0 {
        return Err(invalid(
            "random_effects",
            "at least one random effect is required for importance sampling",
        ));
    }
    if opts.is_draws < 2 {
        return Err(invalid(
            "saem.is_draws",
            "must be at least 2 for importance sampling",
        ));
    }
    let omega = params.omega();
    let l_omega = dense::cholesky(&omega)
        .filter(|l| valid_lower_chol(l, q))
        .ok_or_else(|| invalid("omega", "omega is not positive definite"))?;
    let l_inv = dense::lower_inverse(&l_omega);
    let prior_const = log_prior_const(&l_omega)
        .ok_or_else(|| invalid("omega", "omega Cholesky factor has non-positive diagonal"))?;
    let steps: Vec<f64> = (0..q).map(|r| inner_step(omega.at(r, r))).collect();
    let zero = vec![0.0; q];
    let ln_2pi = caladrius_math::log(std::f64::consts::TAU);
    let m_draws = opts.is_draws;
    let m_f = f64::from(m_draws);

    let mut subjects_out = Vec::with_capacity(setup.subjects.len());
    let mut per_subject_summary = Vec::with_capacity(setup.subjects.len());
    let mut ess_values = Vec::with_capacity(setup.subjects.len());
    let mut total_ll = 0.0;
    let mut total_ofv = 0.0;
    let mut total_var_ll = 0.0;
    let mut total_rejected: u64 = 0;
    let mut ebe_fallbacks: u32 = 0;
    let mut active_count: usize = 0;

    for (i, s) in setup.subjects.iter().enumerate() {
        if s.y.is_empty() {
            subjects_out.push(SubjectIsOutput::inactive(q));
            continue;
        }
        active_count += 1;

        let theta_i = subject_theta(&params.theta, s)?;
        let model = SubjectModel {
            structure: &setup.structure,
            theta: &theta_i,
            random_effects: &setup.random_effects,
            dose: s.dose,
            times: &s.times,
        };
        let problem = InnerProblem {
            model: &model,
            y: &s.y,
            error_model: setup.error_model,
            xi: &params.xi,
            frozen: None,
            l_inv: &l_inv,
            steps: &steps,
            eps: inner::EPS_IN,
        };

        let emp_opt = k2_empirical.and_then(|all| all.get(i)).filter(|e| {
            e.count >= 1 && e.eta_mean.len() == q && e.eta_mean.iter().all(|x| x.is_finite())
        });
        let warm = emp_opt.map_or(zero.as_slice(), |e| e.eta_mean.as_slice());

        // Tier 1: Primary Laplace EBE (with zero-lag observed Hessian -> expected Fisher fallback).
        let solved = if fail_inner(&s.id) {
            None
        } else {
            problem.solve(warm, None, None)
        };
        let tier1 = solved.and_then(|pt| {
            let cov = problem
                .observed_hessian_factor(&pt.eta)
                .and_then(|(_, obs)| inner::invert_spd(&obs))
                .or_else(|| pt.posterior_covariance())?;
            let chol = dense::cholesky(&cov).filter(|l| valid_lower_chol(l, q))?;
            Some((pt, chol))
        });

        let (eta_center, scale_chol, newton_decrement, ebe_fallback, linearisation) =
            if let Some((pt, chol)) = tier1 {
                let lin = model.predict(&zero).and_then(|pred0| {
                    let l = linearise(&s.y, &pt.ev.pred, &pt.ev.g, &pt.eta, &pt.sigma, &omega)?;
                    Some(Linearisation {
                        pred: pred0,
                        ipred: pt.ev.pred.clone(),
                        ..l
                    })
                });
                (pt.eta, chol, Some(pt.decrement), false, lin)
            } else {
                ebe_fallbacks = ebe_fallbacks.saturating_add(1);
                // Tier 2 (K2 empirical) -> Tier 3 (prior (0, Omega)).
                let (center, chol) = if let Some(emp) = emp_opt {
                    let c_chol = regularize_empirical_cov(&emp.cov, emp.count, &omega, &l_omega);
                    (emp.eta_mean.clone(), c_chol)
                } else {
                    (zero.clone(), l_omega.clone())
                };
                let lin = model.predict(&zero).and_then(|pred0| {
                    let ev = model.evaluate(&center)?;
                    let sigma: Vec<f64> = ev
                        .pred
                        .iter()
                        .map(|&f| setup.error_model.sigma(&params.xi, f))
                        .collect();
                    let l = linearise(&s.y, &ev.pred, &ev.g, &center, &sigma, &omega)?;
                    Some(Linearisation {
                        pred: pred0,
                        ipred: ev.pred,
                        ..l
                    })
                });
                (center, chol, None, true, lin)
            };

        let prop_eval = ProposalLogDensity::new(opts.is_proposal, &eta_center, &scale_chol)
            .ok_or_else(|| is_inner_failed(m_draws, &s.id, "invalid proposal density scale"))?;

        let cap = usize::try_from(m_draws).unwrap_or(0);
        let mut valid_lw: Vec<f64> = Vec::with_capacity(cap);
        let mut valid_eta_flat: Vec<f64> = Vec::with_capacity(cap.saturating_mul(q));
        let mut max_lw: Option<f64> = None;
        let mut subj_rejected: u64 = 0;

        for _ in 0..m_draws {
            let eta = match opts.is_proposal {
                IsProposal::StudentT { df } => rng.next_student_t_mv(&eta_center, &scale_chol, df),
                IsProposal::Gaussian => {
                    let z: Vec<f64> = (0..q).map(|_| rng.next_normal()).collect();
                    let delta = lower_mul(&scale_chol, &z);
                    eta_center
                        .iter()
                        .zip(&delta)
                        .map(|(&c, &d)| c + d)
                        .collect()
                }
            };
            let lp_obs = subject_log_obs(&model, &s.y, setup.error_model, &params.xi, &eta);
            let lp_prior = log_prior_with_const(&eta, &l_omega, prior_const);
            let lq = prop_eval.log_density(&eta);
            match (lp_obs, lp_prior, lq) {
                (Some(lo), Some(lp), Some(ld)) => {
                    let lw = lo + lp - ld;
                    if lw.is_finite() {
                        if max_lw.is_none_or(|m| lw > m) {
                            max_lw = Some(lw);
                        }
                        valid_lw.push(lw);
                        valid_eta_flat.extend_from_slice(&eta);
                    } else {
                        subj_rejected += 1;
                    }
                }
                _ => {
                    subj_rejected += 1;
                }
            }
        }

        let Some(m_star) = max_lw else {
            return Err(is_inner_failed(m_draws, &s.id, "rejected all draws"));
        };

        // Pass 1: log-sum-exp stabilized unnormalized weights u_r in [0, 1].
        let mut u_vals: Vec<f64> = Vec::with_capacity(valid_lw.len());
        let mut sum_u = 0.0;
        let mut sum_u2 = 0.0;
        for &lw in &valid_lw {
            let u = caladrius_math::exp(lw - m_star);
            u_vals.push(u);
            sum_u += u;
            sum_u2 += u * u;
        }
        if !(sum_u.is_finite() && sum_u > 0.0 && sum_u2.is_finite() && sum_u2 > 0.0) {
            return Err(is_inner_failed(
                m_draws,
                &s.id,
                "non-finite importance weights",
            ));
        }

        // Unbiased marginal likelihood divides by total draws M (rejected draws have weight 0).
        let u_bar = sum_u / m_f;
        let ll_i = m_star + caladrius_math::log(u_bar);
        let ofv_i = match setup.convention {
            OfvConvention::Full => -2.0 * ll_i,
            OfvConvention::No2Pi => -2.0 * ll_i - (s.y.len() as f64) * ln_2pi,
        };
        let ess_i = (sum_u * sum_u) / sum_u2;

        // Pass 2: guaranteed non-negative two-pass variance across all M draws (valid + rejected).
        let mut ss_u = 0.0;
        for &u in &u_vals {
            let diff = u - u_bar;
            ss_u += diff * diff;
        }
        ss_u += (subj_rejected as f64) * u_bar * u_bar;
        let var_ll_i = ss_u / ((m_f - 1.0) * m_f * u_bar * u_bar);
        let mc_se_ofv_i = 2.0 * caladrius_math::sqrt(var_ll_i.max(0.0));

        if !(ll_i.is_finite()
            && ofv_i.is_finite()
            && ess_i.is_finite()
            && var_ll_i.is_finite()
            && mc_se_ofv_i.is_finite())
        {
            return Err(is_inner_failed(
                m_draws,
                &s.id,
                "non-finite importance sampling estimate",
            ));
        }

        // Retain strictly positive normalized weights and matching particles for `fisher.rs`.
        let mut weights: Vec<f64> = Vec::with_capacity(u_vals.len());
        let mut eta_flat: Vec<f64> = Vec::with_capacity(u_vals.len().saturating_mul(q));
        for (idx, &u) in u_vals.iter().enumerate() {
            if u > 0.0 {
                let w = u / sum_u;
                if w.is_finite() && w > 0.0 {
                    let start = idx.saturating_mul(q);
                    let end = start.saturating_add(q);
                    if let Some(slice) = valid_eta_flat.get(start..end) {
                        weights.push(w);
                        eta_flat.extend_from_slice(slice);
                    }
                }
            }
        }
        if weights.is_empty() {
            return Err(is_inner_failed(
                m_draws,
                &s.id,
                "all positive weights underflowed",
            ));
        }

        total_ll += ll_i;
        total_ofv += ofv_i;
        total_var_ll += var_ll_i;
        total_rejected = total_rejected.saturating_add(subj_rejected);
        ess_values.push(ess_i);
        per_subject_summary.push(SubjectIsSummary {
            id: s.id.clone(),
            ess: ess_i,
            mc_se_ofv: mc_se_ofv_i,
            ebe_fallback,
        });
        subjects_out.push(SubjectIsOutput {
            active: true,
            eta_hat: Some(eta_center),
            newton_decrement,
            linearisation,
            ofv: ofv_i,
            weights,
            eta_flat,
            q,
        });
    }

    if active_count == 0 {
        return Err(invalid(
            "subjects",
            "at least one subject with observations is required for importance sampling",
        ));
    }

    let mc_se_ll = caladrius_math::sqrt(total_var_ll.max(0.0));
    let mc_se_ofv = 2.0 * mc_se_ll;
    if !(total_ll.is_finite()
        && total_ofv.is_finite()
        && mc_se_ll.is_finite()
        && mc_se_ofv.is_finite())
    {
        return Err(PopError {
            code: PopErrorCode::InnerFailed,
            message: "importance sampling produced a non-finite total objective".to_string(),
        });
    }

    let mut sorted_ess = ess_values;
    sorted_ess.sort_by(f64::total_cmp);
    let ess_min = sorted_ess.first().copied().unwrap_or(0.0);
    let n_ess = sorted_ess.len();
    let ess_median = if n_ess % 2 == 1 {
        sorted_ess.get(n_ess / 2).copied().unwrap_or(0.0)
    } else {
        let lo = sorted_ess.get(n_ess / 2 - 1).copied().unwrap_or(0.0);
        let hi = sorted_ess.get(n_ess / 2).copied().unwrap_or(0.0);
        0.5 * (lo + hi)
    };
    let ess_ratio_min = ess_min / m_f;

    let mut flags = Vec::new();
    let ess_threshold = LOW_IS_ESS_ABS.min(LOW_IS_ESS_RATIO * m_f);
    if ess_min < ess_threshold {
        flags.push("low_is_ess".to_string());
    }
    if mc_se_ofv > HIGH_IS_MC_SE_OFV {
        flags.push("high_is_mc_se".to_string());
    }

    Ok(IsOutput {
        subjects: subjects_out,
        ebe_fallbacks,
        summary: ImportanceSamplingSummary {
            proposal: opts.is_proposal.id().to_string(),
            df: opts.is_proposal.df(),
            draws: m_draws,
            log_likelihood: total_ll,
            ofv: total_ofv,
            mc_se_log_likelihood: mc_se_ll,
            mc_se_ofv,
            ess_min,
            ess_median,
            ess_ratio_min,
            rejected_draws: total_rejected,
            per_subject: per_subject_summary,
            flags,
        },
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use caladrius_testkit::{PopExactCase, load_pop_exact_case};

    use crate::linalg::Mat;
    use crate::pop::rng::Rng;
    use crate::pop::saem::options::{ResolvedSaemOptions, SaemOptions};
    use crate::pop::{ModelOptions, PopErrorCode, PopOptions, PopRequest, Setup, SubjectInput};

    use super::{
        K2EmpiricalAccumulator, SubjectEmpirical, evaluate_is, evaluate_is_with_hook, ln_gamma_diff,
    };

    /// Naive reference for `ln Gamma(n / 2)` (integer `n >= 1`) using `caladrius_math::log`.
    fn ln_gamma_half(n: u32) -> f64 {
        let mut acc = if n % 2 == 0 {
            0.0
        } else {
            0.5 * caladrius_math::log(std::f64::consts::PI)
        };
        let mut k = n;
        while k > 2 {
            k -= 2;
            acc += caladrius_math::log(0.5 * f64::from(k));
        }
        acc
    }

    fn request_from_exact(case: &PopExactCase, ofv_convention: &str) -> PopRequest {
        let initial: BTreeMap<String, f64> = case
            .model
            .theta
            .keys()
            .map(|k| (k.clone(), case.model.theta_f64(k).unwrap()))
            .collect();
        let omega = case.model.omega_f64().unwrap();
        let omega_shape = if case.model.omega_is_block() {
            "block"
        } else {
            "diagonal"
        };
        let error_init = match case.model.error_model.as_str() {
            "additive" => vec![case.model.xi_f64("a").unwrap()],
            "proportional" => vec![case.model.xi_f64("b").unwrap()],
            "combined" | "combined_sd" => vec![
                case.model.xi_f64("a").unwrap(),
                case.model.xi_f64("b").unwrap(),
            ],
            other => panic!("unexpected error model {other}"),
        };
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
        PopRequest {
            model: Some(case.model.name.clone()),
            initial,
            random_effects: Some(case.model.random_effects.clone()),
            omega: Some(omega),
            omega_shape: Some(omega_shape.to_string()),
            error_model: Some(case.model.error_model.clone()),
            error_init: Some(error_init),
            model_options: ModelOptions {
                z_powers: case.model.z_powers.clone(),
            },
            options: PopOptions {
                ofv_convention: Some(ofv_convention.to_string()),
                evaluate_only: true,
                ..PopOptions::default()
            },
            subjects: Some(subjects),
            ..PopRequest::default()
        }
    }

    #[test]
    fn ln_gamma_diff_all_four_parities_and_edge_cases() {
        assert_eq!(ln_gamma_diff(0, 1), None);
        assert_eq!(ln_gamma_diff(0, 0), None);
        assert_eq!(ln_gamma_diff(5, 0), Some(0.0));
        assert_eq!(ln_gamma_diff(1, 0), Some(0.0));

        // Closed-form exact values across all four (nu parity, q parity) combinations.
        let pi = std::f64::consts::PI;
        let closed: [(u32, u32, f64); 8] = [
            (1, 1, -0.5 * caladrius_math::log(pi)),
            (2, 1, caladrius_math::log(0.5 * caladrius_math::sqrt(pi))),
            (3, 1, caladrius_math::log(2.0 / caladrius_math::sqrt(pi))),
            (3, 2, caladrius_math::log(1.5)),
            (4, 1, caladrius_math::log(0.75 * caladrius_math::sqrt(pi))),
            (4, 2, caladrius_math::log(2.0)),
            (5, 3, caladrius_math::log(8.0 / caladrius_math::sqrt(pi))),
            (
                6,
                3,
                caladrius_math::log((105.0 / 32.0) * caladrius_math::sqrt(pi)),
            ),
        ];
        for (nu, q, want) in closed {
            let got = ln_gamma_diff(nu, q).unwrap();
            assert!(
                (got - want).abs() < 1e-14,
                "nu={nu}, q={q}: got={got}, want={want}"
            );
        }

        // Large (nu, q) combinations across all four parities against independent half-integer sum.
        for (nu, q) in [
            (5, 1),
            (5, 2),
            (5, 4),
            (95, 9),
            (100, 1),
            (100, 5),
            (99, 8),
            (100, 8),
        ] {
            let got = ln_gamma_diff(nu, q).unwrap();
            let want = ln_gamma_half(nu + q) - ln_gamma_half(nu);
            assert!(
                (got - want).abs() < 1e-12,
                "nu={nu}, q={q}: got={got}, want={want}"
            );
        }
    }

    #[test]
    fn linear_gaussian_exact_identity_full_and_no_2pi_and_t_parities() {
        for case_id in ["lin_px1", "lin_q2_diag", "lin_q2_block", "lin_q3_block"] {
            let case = load_pop_exact_case(case_id).unwrap();
            let exact_full: f64 = case.expected.total_full["linearised"].parse().unwrap();
            let exact_no2pi: f64 = case.expected.total_no_2pi["linearised"].parse().unwrap();

            // Gaussian proposal on linear-Gaussian model: proposal == exact posterior => zero variance!
            for (conv, exact) in [("full", exact_full), ("no_2pi", exact_no2pi)] {
                let req = request_from_exact(&case, conv);
                let setup = Setup::new(&req).unwrap();
                let opts = ResolvedSaemOptions::resolve(
                    Some(12_345),
                    Some(&SaemOptions {
                        is_draws: Some(2_000),
                        is_proposal: Some("gaussian".to_string()),
                        ..Default::default()
                    }),
                    setup.subjects.len(),
                )
                .unwrap();
                let mut rng = Rng::new(opts.seed);
                let out = evaluate_is(&setup, &setup.start, &opts, None, &mut rng).unwrap();
                assert_eq!(out.ebe_fallbacks, 0, "{case_id} {conv}");
                assert!(
                    (out.summary.ofv - exact).abs() < 1e-10,
                    "{case_id} {conv}: got={} exact={exact}",
                    out.summary.ofv
                );
                assert!(
                    out.summary.ess_ratio_min > 0.9999,
                    "{case_id} {conv}: ess_ratio_min={}",
                    out.summary.ess_ratio_min
                );
                assert!(
                    out.summary.mc_se_ofv < 1e-10,
                    "{case_id} {conv}: mc_se_ofv={}",
                    out.summary.mc_se_ofv
                );
                assert!(out.summary.flags.is_empty());
                for subj in &out.subjects {
                    let sum_w: f64 = subj.weights.iter().sum();
                    assert!((sum_w - 1.0).abs() < 1e-13);
                    assert_eq!(subj.n_particles(), 2_000);
                }
            }

            // Student-t proposal across df = 3, 4, 5, 6 (covers all 4 parities across q = 1, 2, 3).
            let req = request_from_exact(&case, "full");
            let setup = Setup::new(&req).unwrap();
            for df in [3_u32, 4, 5, 6] {
                let opts = ResolvedSaemOptions::resolve(
                    Some(50_000 + u64::from(df)),
                    Some(&SaemOptions {
                        is_draws: Some(4_000),
                        is_proposal: Some("student_t".to_string()),
                        is_df: Some(df),
                        ..Default::default()
                    }),
                    setup.subjects.len(),
                )
                .unwrap();
                let mut rng = Rng::new(opts.seed);
                let out = evaluate_is(&setup, &setup.start, &opts, None, &mut rng).unwrap();
                let err = (out.summary.ofv - exact_full).abs();
                assert!(
                    err <= 4.0 * out.summary.mc_se_ofv.max(1e-6),
                    "{case_id} df={df}: ofv={} exact={exact_full} err={err} mc_se={}",
                    out.summary.ofv,
                    out.summary.mc_se_ofv
                );
                assert!(
                    out.summary.ess_ratio_min > 0.45,
                    "{case_id} df={df}: ess_ratio_min={}",
                    out.summary.ess_ratio_min
                );
            }
        }
    }

    #[test]
    fn nonlinear_exact_marginal_q1_and_px2_2d_quadrature() {
        for case_id in ["nl_oral_q1", "int_iv_comb_q1_large", "int_pk2_combsd_q1"] {
            let case = load_pop_exact_case(case_id).unwrap();
            let exact_full: f64 = case.expected.total_full["exact_marginal"].parse().unwrap();
            let exact_no2pi: f64 = case.expected.total_no_2pi["exact_marginal"]
                .parse()
                .unwrap();

            let req_full = request_from_exact(&case, "full");
            let setup_full = Setup::new(&req_full).unwrap();
            let opts = ResolvedSaemOptions::resolve(
                Some(123_456),
                Some(&SaemOptions {
                    is_draws: Some(10_000),
                    is_proposal: Some("student_t".to_string()),
                    is_df: Some(5),
                    ..Default::default()
                }),
                setup_full.subjects.len(),
            )
            .unwrap();
            let mut rng_full = Rng::new(opts.seed);
            let out_full =
                evaluate_is(&setup_full, &setup_full.start, &opts, None, &mut rng_full).unwrap();
            assert_eq!(out_full.ebe_fallbacks, 0);
            assert!(
                out_full.summary.flags.is_empty(),
                "{case_id}: {:?}",
                out_full.summary.flags
            );
            let diff_full = (out_full.summary.ofv - exact_full).abs();
            assert!(
                diff_full <= 3.5 * out_full.summary.mc_se_ofv && diff_full < 0.03,
                "{case_id}: got={} exact={exact_full} diff={diff_full} mc_se={}",
                out_full.summary.ofv,
                out_full.summary.mc_se_ofv
            );

            // Check No2Pi differs by exact N * ln(2*pi) with identical seed.
            let req_no2pi = request_from_exact(&case, "no_2pi");
            let setup_no2pi = Setup::new(&req_no2pi).unwrap();
            let mut rng_no2pi = Rng::new(opts.seed);
            let out_no2pi = evaluate_is(
                &setup_no2pi,
                &setup_no2pi.start,
                &opts,
                None,
                &mut rng_no2pi,
            )
            .unwrap();
            let shift =
                (setup_full.n_observations() as f64) * caladrius_math::log(std::f64::consts::TAU);
            assert!(
                ((out_full.summary.ofv - out_no2pi.summary.ofv) - shift).abs() < 1e-12,
                "{case_id}: shift mismatch"
            );
            assert!(
                (out_no2pi.summary.ofv - exact_no2pi).abs() <= 3.5 * out_no2pi.summary.mc_se_ofv,
                "{case_id} no_2pi: got={} exact={exact_no2pi}",
                out_no2pi.summary.ofv
            );
        }

        // 2D nonlinear quadrature reference `int_px2` (specs/population.md PX2: exact_full = -14.23581).
        let px2 = load_pop_exact_case("int_px2").unwrap();
        let req = request_from_exact(&px2, "full");
        let setup = Setup::new(&req).unwrap();
        let opts = ResolvedSaemOptions::resolve(
            Some(99_999),
            Some(&SaemOptions {
                is_draws: Some(10_000),
                is_proposal: Some("student_t".to_string()),
                is_df: Some(5),
                ..Default::default()
            }),
            setup.subjects.len(),
        )
        .unwrap();
        let mut rng = Rng::new(opts.seed);
        let out = evaluate_is(&setup, &setup.start, &opts, None, &mut rng).unwrap();
        let exact_px2_full = -14.23581;
        assert!(
            (out.summary.ofv - exact_px2_full).abs() <= 3.5 * out.summary.mc_se_ofv + 1e-4,
            "int_px2: got={} exact={exact_px2_full} mc_se={}",
            out.summary.ofv,
            out.summary.mc_se_ofv
        );
        assert!(out.summary.flags.is_empty());
    }

    #[test]
    fn ebe_fallback_hierarchy_k2_empirical_regularization_and_prior() {
        let case = load_pop_exact_case("lin_q2_block").unwrap();
        let exact_full: f64 = case.expected.total_full["linearised"].parse().unwrap();
        let req = request_from_exact(&case, "full");
        let setup = Setup::new(&req).unwrap();
        let opts = ResolvedSaemOptions::resolve(
            Some(7_777),
            Some(&SaemOptions {
                is_draws: Some(4_000),
                is_proposal: Some("student_t".to_string()),
                is_df: Some(5),
                ..Default::default()
            }),
            setup.subjects.len(),
        )
        .unwrap();

        // First get true modes for constructing realistic K2 empirical particles.
        let mut rng0 = Rng::new(1);
        let ref_out = evaluate_is(&setup, &setup.start, &opts, None, &mut rng0).unwrap();
        let mu = crate::pop::saem::mcmc::prior_mean(&setup, &setup.start).unwrap();
        let mut k2_acc = K2EmpiricalAccumulator::new(setup.subjects.len(), 2);
        let mut sim = Rng::new(42);
        for _ in 0..80 {
            let mut chain = Vec::with_capacity(setup.subjects.len());
            for s_out in &ref_out.subjects {
                let eta = s_out.eta_hat.as_ref().unwrap();
                chain.push(vec![
                    mu[0] + eta[0] + 0.15 * sim.next_normal(),
                    mu[1] + eta[1] + 0.15 * sim.next_normal(),
                ]);
            }
            k2_acc.push_iteration(&setup, &[chain]);
        }
        let k2_emp = k2_acc.finalize(&setup, &setup.start).unwrap();

        // Tier 2: force EBE solve failure on second subject (`S2`) with valid SPD K2 empirical.
        let fail_id = setup.subjects[1].id.clone();
        let mut rng2 = Rng::new(opts.seed);
        let out_t2 = evaluate_is_with_hook(
            &setup,
            &setup.start,
            &opts,
            Some(&k2_emp),
            &mut rng2,
            &|id| id == fail_id,
        )
        .unwrap();
        assert_eq!(out_t2.ebe_fallbacks, 1);
        assert!(!out_t2.summary.per_subject[0].ebe_fallback);
        assert!(out_t2.summary.per_subject[1].ebe_fallback);
        assert!(out_t2.subjects[1].newton_decrement.is_none());
        assert!(out_t2.subjects[0].newton_decrement.is_some());
        assert!(
            (out_t2.summary.ofv - exact_full).abs() <= 4.0 * out_t2.summary.mc_se_ofv + 1e-3,
            "Tier 2 fallback OFV={} exact={exact_full} mc_se={}",
            out_t2.summary.ofv,
            out_t2.summary.mc_se_ofv
        );

        // Tier 2 edge cases: rank-deficient empirical covariance & single-sample (count == 1).
        let mut rank1_cov = Mat::zeros(2, 2);
        rank1_cov.set(0, 0, 0.04);
        rank1_cov.set(0, 1, 0.02);
        rank1_cov.set(1, 0, 0.02);
        rank1_cov.set(1, 1, 0.01); // det == 0
        let mut k2_rank1 = k2_emp.clone();
        k2_rank1[1] = SubjectEmpirical {
            count: 20,
            eta_mean: k2_emp[1].eta_mean.clone(),
            cov: rank1_cov,
        };
        let mut rng_r1 = Rng::new(opts.seed);
        let out_r1 = evaluate_is_with_hook(
            &setup,
            &setup.start,
            &opts,
            Some(&k2_rank1),
            &mut rng_r1,
            &|id| id == fail_id,
        )
        .unwrap();
        assert_eq!(out_r1.ebe_fallbacks, 1);
        assert!(out_r1.summary.ofv.is_finite());
        assert!((out_r1.summary.ofv - exact_full).abs() < 0.25);

        let mut k2_single = k2_emp.clone();
        k2_single[1] = SubjectEmpirical {
            count: 1,
            eta_mean: k2_emp[1].eta_mean.clone(),
            cov: Mat::zeros(2, 2),
        };
        let mut rng_s1 = Rng::new(opts.seed);
        let out_s1 = evaluate_is_with_hook(
            &setup,
            &setup.start,
            &opts,
            Some(&k2_single),
            &mut rng_s1,
            &|id| id == fail_id,
        )
        .unwrap();
        assert_eq!(out_s1.ebe_fallbacks, 1);
        assert!(out_s1.summary.ofv.is_finite());

        // Tier 3 (`evaluate_only = true`, k2_empirical = None): falls back cleanly to prior (0, Omega).
        let mut rng3 = Rng::new(opts.seed);
        let out_t3 = evaluate_is_with_hook(&setup, &setup.start, &opts, None, &mut rng3, &|id| {
            id == fail_id
        })
        .unwrap();
        assert_eq!(out_t3.ebe_fallbacks, 1);
        assert!(out_t3.summary.per_subject[1].ebe_fallback);
        assert_eq!(out_t3.subjects[1].eta_hat.as_deref(), Some(&[0.0, 0.0][..]));
        assert!(out_t3.summary.ofv.is_finite());
    }

    #[test]
    fn rejected_draws_all_rejected_error_flags_median_and_empty_subjects() {
        // 1. Partial rejected draws: huge Omega on pk1.iv_bolus proportional causes exp(eta) overflow
        //    on extreme Student-t(df=3) tail draws -> rejected_draws > 0, zero panic/NaN.
        let req_rej = PopRequest {
            model: Some("pk1.iv_bolus".to_string()),
            initial: [("v".to_string(), 10.0), ("k".to_string(), 0.2)]
                .into_iter()
                .collect(),
            random_effects: Some(vec!["k".to_string()]),
            omega: Some(vec![vec![4.0]]),
            omega_shape: Some("diagonal".to_string()),
            error_model: Some("proportional".to_string()),
            error_init: Some(vec![0.1]),
            options: PopOptions {
                evaluate_only: true,
                ..PopOptions::default()
            },
            subjects: Some(vec![SubjectInput {
                id: "R1".to_string(),
                dose: 100.0,
                time: vec![1.0, 5.0, 10.0],
                y: vec![Some(8.0), Some(3.5), Some(1.2)],
                duration: None,
            }]),
            ..PopRequest::default()
        };
        let setup_rej = Setup::new(&req_rej).unwrap();
        let opts_rej = ResolvedSaemOptions::resolve(
            Some(321),
            Some(&SaemOptions {
                is_draws: Some(2_000),
                is_proposal: Some("student_t".to_string()),
                is_df: Some(3),
                ..Default::default()
            }),
            1,
        )
        .unwrap();
        // Force prior fallback so proposal has wide variance 4.0 and df = 3 generates extreme tails
        // where k = 0.2 * exp(eta) underflows exp(-k*t) to 0 => proportional sigma == 0 => rejected!
        let mut rng_rej = Rng::new(opts_rej.seed);
        let out_rej = evaluate_is_with_hook(
            &setup_rej,
            &setup_rej.start,
            &opts_rej,
            None,
            &mut rng_rej,
            &|_| true,
        )
        .unwrap();
        assert!(
            out_rej.summary.rejected_draws > 0,
            "expected rejected tail draws, got 0"
        );
        assert!(out_rej.summary.ofv.is_finite());
        let w_sum: f64 = out_rej.subjects[0].weights.iter().sum();
        assert!((w_sum - 1.0).abs() < 1e-12);
        assert_eq!(
            out_rej.subjects[0].eta_flat.len(),
            out_rej.subjects[0].weights.len()
        );

        // 2. All draws rejected (`xi = [0.0]` on Proportional -> sigma == 0 for every draw).
        let mut bad_params = setup_rej.start.clone();
        bad_params.xi = vec![0.0];
        let mut rng_bad = Rng::new(1);
        let err = evaluate_is(&setup_rej, &bad_params, &opts_rej, None, &mut rng_bad)
            .expect_err("all-rejected must fail");
        assert_eq!(err.code, PopErrorCode::InnerFailed);
        assert!(err.message.contains("R1"), "err={}", err.message);

        // 3. Quality flags `"low_is_ess"` and `"high_is_mc_se"` on deliberately wide prior fallback.
        let req_flag = PopRequest {
            model: Some("identity_linear".to_string()),
            initial: [("theta1".to_string(), 0.0), ("theta2".to_string(), 0.0)]
                .into_iter()
                .collect(),
            random_effects: Some(vec!["e1".to_string()]),
            omega: Some(vec![vec![100.0]]),
            omega_shape: Some("diagonal".to_string()),
            error_model: Some("additive".to_string()),
            error_init: Some(vec![0.05]),
            model_options: ModelOptions {
                z_powers: Some(vec![0]),
            },
            options: PopOptions {
                evaluate_only: true,
                ..PopOptions::default()
            },
            subjects: Some(vec![
                SubjectInput {
                    id: "F1".to_string(),
                    dose: 1.0,
                    time: vec![0.0, 1.0, 2.0],
                    y: vec![Some(35.0), Some(35.02), Some(34.98)],
                    duration: None,
                },
                SubjectInput {
                    id: "F2".to_string(),
                    dose: 1.0,
                    time: vec![0.0, 1.0, 2.0],
                    y: vec![Some(-30.0), Some(-29.97), Some(-30.03)],
                    duration: None,
                },
            ]),
            ..PopRequest::default()
        };
        let setup_flag = Setup::new(&req_flag).unwrap();
        let opts_flag = ResolvedSaemOptions::resolve(
            Some(42),
            Some(&SaemOptions {
                is_draws: Some(200),
                is_proposal: Some("gaussian".to_string()),
                ..Default::default()
            }),
            2,
        )
        .unwrap();
        let mut rng_flag = Rng::new(opts_flag.seed);
        let out_flag = evaluate_is_with_hook(
            &setup_flag,
            &setup_flag.start,
            &opts_flag,
            None,
            &mut rng_flag,
            &|_| true,
        )
        .unwrap();
        assert!(
            out_flag.summary.flags.contains(&"low_is_ess".to_string()),
            "flags={:?}, ess_min={}",
            out_flag.summary.flags,
            out_flag.summary.ess_min
        );
        assert!(
            out_flag
                .summary
                .flags
                .contains(&"high_is_mc_se".to_string()),
            "flags={:?}, mc_se_ofv={}",
            out_flag.summary.flags,
            out_flag.summary.mc_se_ofv
        );

        // 4. Even/odd `ess_median` & empty-subject skipping (consumes 0 PRNG draws!).
        let case = load_pop_exact_case("lin_px1").unwrap();
        let base_req = request_from_exact(&case, "full");
        let base_setup = Setup::new(&base_req).unwrap();
        let opts_m = ResolvedSaemOptions::resolve(
            Some(888),
            Some(&SaemOptions {
                is_draws: Some(300),
                is_proposal: Some("student_t".to_string()),
                is_df: Some(5),
                ..Default::default()
            }),
            base_setup.subjects.len(),
        )
        .unwrap();
        let mut rng_base = Rng::new(opts_m.seed);
        let out_base =
            evaluate_is(&base_setup, &base_setup.start, &opts_m, None, &mut rng_base).unwrap();

        // Insert an empty subject (all observations missing / null) at index 0.
        let mut req_empty = base_req.clone();
        let mut subs_with_empty = vec![SubjectInput {
            id: "EMPTY".to_string(),
            dose: 1.0,
            time: vec![0.0, 1.0],
            y: vec![None, None],
            duration: None,
        }];
        subs_with_empty.extend(req_empty.subjects.take().unwrap());
        req_empty.subjects = Some(subs_with_empty);
        let setup_empty = Setup::new(&req_empty).unwrap();
        let mut rng_empty = Rng::new(opts_m.seed);
        let out_empty = evaluate_is(
            &setup_empty,
            &setup_empty.start,
            &opts_m,
            None,
            &mut rng_empty,
        )
        .unwrap();
        assert!(!out_empty.subjects[0].active);
        assert_eq!(
            out_empty.summary.per_subject.len(),
            out_base.summary.per_subject.len()
        );
        assert_eq!(
            out_empty.summary.ofv.to_bits(),
            out_base.summary.ofv.to_bits(),
            "empty subject must consume 0 PRNG draws and leave OFV bit-identical"
        );
        assert_eq!(
            rng_empty.next_u64(),
            rng_base.next_u64(),
            "PRNG state after empty subject must match bit-identically"
        );

        // Verify exact even and odd `ess_median` calculation.
        let mut ess_sorted: Vec<f64> = out_base.summary.per_subject.iter().map(|s| s.ess).collect();
        ess_sorted.sort_by(f64::total_cmp);
        let n = ess_sorted.len();
        let want_med = if n % 2 == 1 {
            ess_sorted[n / 2]
        } else {
            0.5 * (ess_sorted[n / 2 - 1] + ess_sorted[n / 2])
        };
        assert_eq!(out_base.summary.ess_median.to_bits(), want_med.to_bits());
    }

    #[test]
    fn bit_exact_determinism_and_infusion_duration() {
        let req = PopRequest {
            model: Some("pk1.iv_infusion".to_string()),
            initial: [("cl".to_string(), 2.0), ("v".to_string(), 20.0)]
                .into_iter()
                .collect(),
            random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
            omega: Some(vec![vec![0.09, 0.0], vec![0.0, 0.04]]),
            omega_shape: Some("diagonal".to_string()),
            error_model: Some("combined".to_string()),
            error_init: Some(vec![0.1, 0.05]),
            options: PopOptions {
                evaluate_only: true,
                ..PopOptions::default()
            },
            subjects: Some(vec![
                SubjectInput {
                    id: "I1".to_string(),
                    dose: 100.0,
                    time: vec![0.5, 1.0, 2.0, 4.0, 8.0],
                    y: vec![Some(2.1), Some(4.3), Some(3.9), Some(3.1), Some(2.0)],
                    duration: Some(1.0),
                },
                SubjectInput {
                    id: "I2".to_string(),
                    dose: 100.0,
                    time: vec![0.5, 1.0, 2.0, 4.0, 8.0],
                    y: vec![Some(1.1), Some(2.2), Some(4.1), Some(3.3), Some(2.2)],
                    duration: Some(2.0),
                },
            ]),
            ..PopRequest::default()
        };
        let setup = Setup::new(&req).unwrap();
        let opts = ResolvedSaemOptions::resolve(
            Some(202_612),
            Some(&SaemOptions {
                is_draws: Some(1_000),
                is_proposal: Some("student_t".to_string()),
                is_df: Some(5),
                ..Default::default()
            }),
            2,
        )
        .unwrap();

        let mut rng_a = Rng::new(opts.seed);
        let a = evaluate_is(&setup, &setup.start, &opts, None, &mut rng_a).unwrap();
        let mut rng_b = Rng::new(opts.seed);
        let b = evaluate_is(&setup, &setup.start, &opts, None, &mut rng_b).unwrap();

        assert_eq!(
            a.summary.log_likelihood.to_bits(),
            b.summary.log_likelihood.to_bits()
        );
        assert_eq!(a.summary.ofv.to_bits(), b.summary.ofv.to_bits());
        assert_eq!(a.summary.mc_se_ofv.to_bits(), b.summary.mc_se_ofv.to_bits());
        assert_eq!(a.summary.ess_min.to_bits(), b.summary.ess_min.to_bits());
        assert_eq!(
            a.summary.ess_median.to_bits(),
            b.summary.ess_median.to_bits()
        );
        for (sa, sb) in a.subjects.iter().zip(&b.subjects) {
            assert_eq!(sa.weights.len(), sb.weights.len());
            for (wa, wb) in sa.weights.iter().zip(&sb.weights) {
                assert_eq!(wa.to_bits(), wb.to_bits());
            }
            for (ea, eb) in sa.eta_flat.iter().zip(&sb.eta_flat) {
                assert_eq!(ea.to_bits(), eb.to_bits());
            }
        }
    }
}
