//! Multi-kernel Metropolis–Hastings sampler for SAEM (Kuhn & Lavielle 2005).
//!
//! For each iteration, chains and subjects with observations are visited in canonical deterministic
//! order `(chain, subject, kernel, component)` using three transition kernels targeting the exact
//! conditional posterior `p(phi_i | y_i; Psi)`:
//!
//! 1. Kernel 1: prior independence proposal `phi* ~ N(mu, Omega)` (prior cancels in MH ratio).
//! 2. Kernel 2: adaptive multivariate random walk `phi* = phi + tau_mv * L * z`.
//! 3. Kernel 3: adaptive 1D component-wise random walk `phi*_r = phi_r + tau_1d[r] * sqrt(Omega_rr) * z`.
//!
//! Scale adaptation runs strictly during exploratory phase `K1` and is frozen bit-identically
//! during smoothing phase `K2` (and during initial burn-in) to guarantee ergodicity.

use std::collections::BTreeMap;

use crate::ErrorModel;
use crate::linalg::Mat;
use crate::pop::dense;
use crate::pop::phi::{self, Params};
use crate::pop::rng::Rng;
use crate::pop::saem::clamp_box;
use crate::pop::saem::options::McmcSummary;
use crate::pop::structure::{Structure, SubjectModel};
use crate::pop::{PopError, Setup, invalid};

const ADAPT_RATE: f64 = 0.3;
const TAU_MIN: f64 = 1e-3;
const TAU_MAX: f64 = 10.0;
const TARGET_MV_MULTI: f64 = 0.25;
const TARGET_MV_SINGLE: f64 = 0.35;
const TARGET_1D: f64 = 0.40;

/// Identifies how each random-effect coordinate `r` is centered in the latent particle `phi_r`:
/// - `LogTheta(name)`: `Catalogue` model (`mu_r = ln(theta[name])`, `phi_r = mu_r + eta_r`).
/// - `LinearTheta(name)`: `IdentityLinear` intercept (`z_r == 0`, first) or slope (`z_r == 1`, first)
///   centered on linear scale (`mu_r = theta[name]`, `phi_r = mu_r + eta_r`).
/// - `ZeroMean`: non-centered `IdentityLinear` random effect (`mu_r = 0`, `phi_r = eta_r`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CenteredSlot {
    LogTheta(String),
    LinearTheta(&'static str),
    ZeroMean,
}

/// Maps each random-effect index `0..q` to its centered parameterization slot.
pub(crate) fn centered_slots(setup: &Setup) -> Vec<CenteredSlot> {
    match &setup.structure {
        Structure::Catalogue(_) => setup
            .random_effects
            .iter()
            .map(|name| CenteredSlot::LogTheta(name.clone()))
            .collect(),
        Structure::IdentityLinear { z_powers } => {
            let mut has_t1 = false;
            let mut has_t2 = false;
            z_powers
                .iter()
                .map(|&zp| {
                    if zp == 0 && !has_t1 {
                        has_t1 = true;
                        CenteredSlot::LinearTheta("theta1")
                    } else if zp == 1 && !has_t2 {
                        has_t2 = true;
                        CenteredSlot::LinearTheta("theta2")
                    } else {
                        CenteredSlot::ZeroMean
                    }
                })
                .collect()
        }
    }
}

/// Prior mean `mu` of the centered latent particle vector `phi = mu + eta`.
pub(crate) fn prior_mean(setup: &Setup, params: &Params) -> Option<Vec<f64>> {
    let slots = centered_slots(setup);
    let mut mu = Vec::with_capacity(slots.len());
    for slot in slots {
        match slot {
            CenteredSlot::LogTheta(name) => {
                let t = params.theta.get(&name).copied()?;
                if !(t.is_finite() && t > 0.0) {
                    return None;
                }
                mu.push(caladrius_math::log(t));
            }
            CenteredSlot::LinearTheta(name) => {
                let t = params.theta.get(name).copied()?;
                if !t.is_finite() {
                    return None;
                }
                mu.push(t);
            }
            CenteredSlot::ZeroMean => mu.push(0.0),
        }
    }
    Some(mu)
}

/// Observation log-likelihood for one subject:
/// `ell_i^obs(eta; theta, xi) = -0.5 * sum_j [ln(2*pi) + ln(sigma_j^2) + ((y_j - yhat_j)/sigma_j)^2]`.
///
/// Returns `None` if `eta` has the wrong length or is non-finite, `predict(eta)` fails or is
/// non-finite, any `sigma_j` or `sigma_j^2` is not finite and strictly positive, or the sum is
/// non-finite.
pub(crate) fn subject_log_obs(
    model: &SubjectModel<'_>,
    y: &[f64],
    error_model: ErrorModel,
    xi: &[f64],
    eta: &[f64],
) -> Option<f64> {
    if eta.len() != model.random_effects.len() || !eta.iter().all(|x| x.is_finite()) {
        return None;
    }
    if y.is_empty() {
        return Some(0.0);
    }
    let pred = model.predict(eta)?;
    if pred.len() != y.len() {
        return None;
    }
    let mut sum = 0.0;
    for (&yi, &fi) in y.iter().zip(&pred) {
        let sigma = error_model.sigma(xi, fi);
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
    }
    if !sum.is_finite() {
        return None;
    }
    let n_obs = y.len() as f64;
    let ll = -0.5 * (n_obs * caladrius_math::log(std::f64::consts::TAU) + sum);
    ll.is_finite().then_some(ll)
}

/// Constant part of the multivariate normal log-prior `-q/2 ln(2*pi) - sum_r ln L_rr`.
pub(crate) fn log_prior_const(l: &Mat) -> Option<f64> {
    let q = l.rows();
    if l.cols() != q {
        return None;
    }
    let mut log_det_half = 0.0;
    for r in 0..q {
        let d = l.at(r, r);
        if !(d.is_finite() && d > 0.0) {
            return None;
        }
        log_det_half += caladrius_math::log(d);
    }
    let c = -0.5 * (q as f64) * caladrius_math::log(std::f64::consts::TAU) - log_det_half;
    c.is_finite().then_some(c)
}

/// Multivariate normal log-prior density evaluated at `eta = phi - mu` given lower Cholesky factor `l`
/// and precomputed [`log_prior_const`].
pub(crate) fn log_prior_with_const(eta: &[f64], l: &Mat, prior_const: f64) -> Option<f64> {
    if eta.len() != l.rows() || !eta.iter().all(|x| x.is_finite()) {
        return None;
    }
    let w = dense::forward(l, eta);
    let quad: f64 = w.iter().map(|&x| x * x).sum();
    let lp = prior_const - 0.5 * quad;
    lp.is_finite().then_some(lp)
}

/// Lower-triangular matrix-vector product `L * z` without slice indexing.
pub(crate) fn lower_mul(l: &Mat, z: &[f64]) -> Vec<f64> {
    let q = l.rows();
    let mut out = Vec::with_capacity(q);
    for r in 0..q {
        let mut s = 0.0;
        for (c, &zc) in z.iter().enumerate().take(r + 1) {
            s += l.at(r, c) * zc;
        }
        out.push(s);
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SweepMode {
    BurnIn,
    K1Adapt,
    K2Frozen,
}

/// Persistent state of the multi-kernel SAEM MCMC sampler.
#[derive(Debug, Clone)]
pub(crate) struct McmcState {
    /// Latent particles indexed `[chain][subject][r]` (`n_chains` × `setup.subjects.len()` × `q`).
    /// Each coordinate `r` follows [`centered_slots`]: centered `phi_r = ln(theta_r) + eta_r`
    /// (`LogTheta`) for `Catalogue`, linear-centered `phi_r = theta_k + eta_r` (`LinearTheta`) for
    /// the first `z_r == 0` (`theta1`) and first `z_r == 1` (`theta2`) in `IdentityLinear`, and
    /// non-centered `phi_r = eta_r` (`ZeroMean`, `mu_r = 0`) for any other `IdentityLinear` powers.
    pub particles: Vec<Vec<Vec<f64>>>,
    /// Adaptive multivariate random-walk scale (initialized to `1.0`, adapted in `K1`, frozen in `K2`).
    pub tau_mv: f64,
    /// Adaptive component-wise 1D scales (initialized to `vec![1.0; q]`, adapted in `K1`, frozen in `K2`).
    pub tau_1d: Vec<f64>,
    k1_accepted: [u64; 3],
    k1_proposed: [u64; 3],
    k2_accepted: [u64; 3],
    k2_proposed: [u64; 3],
}

impl McmcState {
    /// Initializes all chains and subjects at `phi = mu` (`eta = 0`), where `Setup::new` already
    /// guaranteed finite predictions and strictly positive residual SDs.
    pub(crate) fn new(setup: &Setup, params: &Params, n_chains: u32) -> Result<Self, PopError> {
        if n_chains == 0 {
            return Err(invalid("saem.n_chains", "must be at least 1"));
        }
        let q = setup.random_effects.len();
        let mu0 = prior_mean(setup, params).ok_or_else(|| {
            invalid(
                "initial",
                "non-positive or non-finite starting typical values",
            )
        })?;
        if dense::cholesky(&params.omega()).is_none() {
            return Err(invalid("omega", "omega is not positive definite"));
        }
        let n_subj = setup.subjects.len();
        let chains = usize::try_from(n_chains)
            .map_err(|_| invalid("saem.n_chains", "chain count does not fit platform usize"))?;
        let mut particles = Vec::with_capacity(chains);
        for _ in 0..chains {
            let mut chain = Vec::with_capacity(n_subj);
            for _ in 0..n_subj {
                chain.push(mu0.clone());
            }
            particles.push(chain);
        }
        Ok(Self {
            particles,
            tau_mv: 1.0,
            tau_1d: vec![1.0; q],
            k1_accepted: [0; 3],
            k1_proposed: [0; 3],
            k2_accepted: [0; 3],
            k2_proposed: [0; 3],
        })
    }

    /// Runs `burn_in` passes at frozen `params` without adapting scales or modifying `K1`/`K2`
    /// acceptance statistics. Consumes zero PRNG draws when `burn_in == 0`.
    pub(crate) fn run_burn_in(
        &mut self,
        setup: &Setup,
        params: &Params,
        burn_in: u32,
        steps: [u32; 3],
        rng: &mut Rng,
    ) -> Result<(), PopError> {
        if burn_in == 0 {
            return Ok(());
        }
        for _ in 0..burn_in {
            let _ = self.sweep(setup, params, steps, SweepMode::BurnIn, rng)?;
        }
        Ok(())
    }

    /// Executes one SAEM iteration's multi-kernel MCMC sweep and returns `[rate_k1, rate_k2, rate_k3]`.
    ///
    /// When `adapt` is `true`, updates `K1` cumulative acceptance stats and adapts `tau_mv` / `tau_1d`.
    /// When `adapt` is `false`, updates `K2` cumulative stats and leaves `tau_mv` / `tau_1d` bit-identical.
    pub(crate) fn step_iteration(
        &mut self,
        setup: &Setup,
        params: &Params,
        steps: [u32; 3],
        adapt: bool,
        rng: &mut Rng,
    ) -> Result<[f64; 3], PopError> {
        let mode = if adapt {
            SweepMode::K1Adapt
        } else {
            SweepMode::K2Frozen
        };
        self.sweep(setup, params, steps, mode, rng)
    }

    /// Summarizes cumulative `K1` and `K2` acceptance rates and final frozen proposal scales.
    pub(crate) fn summary(&self) -> McmcSummary {
        let [k1_a1, k1_a2, k1_a3] = self.k1_accepted;
        let [k1_p1, k1_p2, k1_p3] = self.k1_proposed;
        let [k2_a1, k2_a2, k2_a3] = self.k2_accepted;
        let [k2_p1, k2_p2, k2_p3] = self.k2_proposed;
        McmcSummary {
            acceptance_k1: [
                safe_rate(k1_a1, k1_p1),
                safe_rate(k1_a2, k1_p2),
                safe_rate(k1_a3, k1_p3),
            ],
            acceptance_k2: [
                safe_rate(k2_a1, k2_p1),
                safe_rate(k2_a2, k2_p2),
                safe_rate(k2_a3, k2_p3),
            ],
            tau_mv: self.tau_mv,
            tau_1d: self.tau_1d.clone(),
        }
    }

    fn sweep(
        &mut self,
        setup: &Setup,
        params: &Params,
        steps: [u32; 3],
        mode: SweepMode,
        rng: &mut Rng,
    ) -> Result<[f64; 3], PopError> {
        let [steps_k1, steps_k2, steps_k3] = steps;
        let q = setup.random_effects.len();
        let mu = prior_mean(setup, params)
            .ok_or_else(|| invalid("initial", "non-positive or non-finite typical values"))?;
        let omega = params.omega();
        let l = dense::cholesky(&omega)
            .ok_or_else(|| invalid("omega", "omega is not positive definite"))?;
        let prior_const = log_prior_const(&l)
            .ok_or_else(|| invalid("omega", "omega Cholesky factor has non-positive diagonal"))?;
        let mut omega_sd = Vec::with_capacity(q);
        for r in 0..q {
            let v = omega.at(r, r);
            if !(v.is_finite() && v > 0.0) {
                return Err(invalid("omega", "omega diagonal variance is not positive"));
            }
            omega_sd.push(caladrius_math::sqrt(v));
        }

        // Cache per-subject `theta` with `s.duration` merged once per iteration.
        let mut subject_thetas: Vec<Option<BTreeMap<String, f64>>> =
            Vec::with_capacity(setup.subjects.len());
        for s in &setup.subjects {
            if s.y.is_empty() || s.duration.is_none() {
                subject_thetas.push(None);
            } else {
                subject_thetas.push(Some(crate::pop::subject_theta(&params.theta, s)?));
            }
        }

        let mut acc_k1: u64 = 0;
        let mut prop_k1: u64 = 0;
        let mut acc_k2: u64 = 0;
        let mut prop_k2: u64 = 0;
        let mut acc_k3: u64 = 0;
        let mut prop_k3: u64 = 0;
        let mut acc_1d = vec![0_u64; q];
        let mut prop_1d = vec![0_u64; q];

        for chain in &mut self.particles {
            for (i, (phi_cur, s)) in chain.iter_mut().zip(&setup.subjects).enumerate() {
                if s.y.is_empty() {
                    continue;
                }
                let theta_i = subject_thetas
                    .get(i)
                    .and_then(Option::as_ref)
                    .unwrap_or(&params.theta);
                let model = SubjectModel {
                    structure: &setup.structure,
                    theta: theta_i,
                    random_effects: &setup.random_effects,
                    dose: s.dose,
                    times: &s.times,
                };

                let eta_cur: Vec<f64> = phi_cur.iter().zip(&mu).map(|(&p, &m)| p - m).collect();
                let mut cur_obs =
                    subject_log_obs(&model, &s.y, setup.error_model, &params.xi, &eta_cur);
                let mut cur_prior = log_prior_with_const(&eta_cur, &l, prior_const);

                // Kernel 1: prior independence proposal.
                for _ in 0..steps_k1 {
                    let z: Vec<f64> = (0..q).map(|_| rng.next_normal()).collect();
                    let delta = lower_mul(&l, &z);
                    let phi_prop: Vec<f64> = mu.iter().zip(&delta).map(|(&m, &d)| m + d).collect();
                    let eta_prop: Vec<f64> =
                        phi_prop.iter().zip(&mu).map(|(&p, &m)| p - m).collect();
                    prop_k1 += 1;
                    if let Some(pp) = log_prior_with_const(&eta_prop, &l, prior_const) {
                        if let Some(po) =
                            subject_log_obs(&model, &s.y, setup.error_model, &params.xi, &eta_prop)
                        {
                            if mh_accept(cur_obs, po, rng) {
                                *phi_cur = phi_prop;
                                cur_obs = Some(po);
                                cur_prior = Some(pp);
                                acc_k1 += 1;
                            }
                        }
                    }
                }

                // Kernel 2: multivariate random walk scaled by `tau_mv * L`.
                for _ in 0..steps_k2 {
                    let z: Vec<f64> = (0..q).map(|_| rng.next_normal()).collect();
                    let step = lower_mul(&l, &z);
                    let phi_prop: Vec<f64> = phi_cur
                        .iter()
                        .zip(&step)
                        .map(|(&p, &d)| p + self.tau_mv * d)
                        .collect();
                    let eta_prop: Vec<f64> =
                        phi_prop.iter().zip(&mu).map(|(&p, &m)| p - m).collect();
                    prop_k2 += 1;
                    if let Some(pp) = log_prior_with_const(&eta_prop, &l, prior_const) {
                        if let Some(po) =
                            subject_log_obs(&model, &s.y, setup.error_model, &params.xi, &eta_prop)
                        {
                            let prop_tot = po + pp;
                            if prop_tot.is_finite() {
                                let cur_tot = cur_obs
                                    .zip(cur_prior)
                                    .map(|(o, p)| o + p)
                                    .filter(|t| t.is_finite());
                                if mh_accept(cur_tot, prop_tot, rng) {
                                    *phi_cur = phi_prop;
                                    cur_obs = Some(po);
                                    cur_prior = Some(pp);
                                    acc_k2 += 1;
                                }
                            }
                        }
                    }
                }

                // Kernel 3: 1D component-wise random walk in `random_effects` order.
                for _ in 0..steps_k3 {
                    for r in 0..q {
                        let z = rng.next_normal();
                        let scale = phi::at(&self.tau_1d, r) * phi::at(&omega_sd, r);
                        let mut phi_prop = phi_cur.clone();
                        if let Some(slot) = phi_prop.get_mut(r) {
                            *slot += scale * z;
                        }
                        let eta_prop: Vec<f64> =
                            phi_prop.iter().zip(&mu).map(|(&p, &m)| p - m).collect();
                        prop_k3 += 1;
                        if let Some(slot) = prop_1d.get_mut(r) {
                            *slot += 1;
                        }
                        if let Some(pp) = log_prior_with_const(&eta_prop, &l, prior_const) {
                            if let Some(po) = subject_log_obs(
                                &model,
                                &s.y,
                                setup.error_model,
                                &params.xi,
                                &eta_prop,
                            ) {
                                let prop_tot = po + pp;
                                if prop_tot.is_finite() {
                                    let cur_tot = cur_obs
                                        .zip(cur_prior)
                                        .map(|(o, p)| o + p)
                                        .filter(|t| t.is_finite());
                                    if mh_accept(cur_tot, prop_tot, rng) {
                                        *phi_cur = phi_prop;
                                        cur_obs = Some(po);
                                        cur_prior = Some(pp);
                                        acc_k3 += 1;
                                        if let Some(slot) = acc_1d.get_mut(r) {
                                            *slot += 1;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let rate_k1 = safe_rate(acc_k1, prop_k1);
        let rate_k2 = safe_rate(acc_k2, prop_k2);
        let rate_k3 = safe_rate(acc_k3, prop_k3);

        match mode {
            SweepMode::BurnIn => {}
            SweepMode::K1Adapt => {
                let [a1, a2, a3] = self.k1_accepted;
                self.k1_accepted = [a1 + acc_k1, a2 + acc_k2, a3 + acc_k3];
                let [p1, p2, p3] = self.k1_proposed;
                self.k1_proposed = [p1 + prop_k1, p2 + prop_k2, p3 + prop_k3];

                if prop_k2 > 0 {
                    let target_mv = if q == 1 {
                        TARGET_MV_SINGLE
                    } else {
                        TARGET_MV_MULTI
                    };
                    let next =
                        self.tau_mv * caladrius_math::exp(ADAPT_RATE * (rate_k2 - target_mv));
                    if next.is_finite() {
                        self.tau_mv = clamp_box(next, TAU_MIN, TAU_MAX);
                    }
                }
                for r in 0..q {
                    let pr = prop_1d.get(r).copied().unwrap_or(0);
                    if pr > 0 {
                        let ar = acc_1d.get(r).copied().unwrap_or(0);
                        let rate_r = safe_rate(ar, pr);
                        if let Some(tau_r) = self.tau_1d.get_mut(r) {
                            let next =
                                *tau_r * caladrius_math::exp(ADAPT_RATE * (rate_r - TARGET_1D));
                            if next.is_finite() {
                                *tau_r = clamp_box(next, TAU_MIN, TAU_MAX);
                            }
                        }
                    }
                }
            }
            SweepMode::K2Frozen => {
                let [a1, a2, a3] = self.k2_accepted;
                self.k2_accepted = [a1 + acc_k1, a2 + acc_k2, a3 + acc_k3];
                let [p1, p2, p3] = self.k2_proposed;
                self.k2_proposed = [p1 + prop_k1, p2 + prop_k2, p3 + prop_k3];
            }
        }

        Ok([rate_k1, rate_k2, rate_k3])
    }
}

fn safe_rate(accepted: u64, proposed: u64) -> f64 {
    if proposed == 0 {
        0.0
    } else {
        (accepted as f64) / (proposed as f64)
    }
}

fn mh_accept(cur: Option<f64>, prop: f64, rng: &mut Rng) -> bool {
    match cur {
        None => true,
        Some(c) => {
            let log_alpha = prop - c;
            log_alpha >= 0.0 || caladrius_math::log(rng.next_open01()) < log_alpha
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pop::{ModelOptions, PopErrorCode, PopOptions, PopRequest, SubjectInput};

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

    fn linear_setup(omega: Vec<Vec<f64>>, block: bool, z_powers: Vec<u32>) -> Setup {
        let re: Vec<String> = (1..=z_powers.len()).map(|k| format!("e{k}")).collect();
        let req = PopRequest {
            model: Some("identity_linear".to_string()),
            initial: [("theta1".to_string(), 1.0), ("theta2".to_string(), 0.5)]
                .into_iter()
                .collect(),
            random_effects: Some(re),
            omega: Some(omega),
            omega_shape: Some(if block { "block" } else { "diagonal" }.to_string()),
            error_model: Some("additive".to_string()),
            error_init: Some(vec![0.4]),
            model_options: ModelOptions {
                z_powers: Some(z_powers),
            },
            options: PopOptions {
                evaluate_only: true,
                ..PopOptions::default()
            },
            subjects: Some(vec![
                subj(
                    "S1",
                    1.0,
                    &[0.5, 1.0, 2.0, 3.0],
                    &[Some(1.8), Some(2.1), Some(3.0), Some(3.8)],
                    None,
                ),
                subj(
                    "S2",
                    1.0,
                    &[0.5, 1.5, 2.5, 4.0],
                    &[Some(0.7), Some(1.2), Some(1.5), Some(2.3)],
                    None,
                ),
            ]),
            ..PopRequest::default()
        };
        Setup::new(&req).unwrap()
    }

    /// Exact conditional Gaussian posterior N(m, Sigma) for `IdentityLinear` + `Additive`.
    fn exact_linear_posterior(setup: &Setup, subj_idx: usize) -> (Vec<f64>, Mat) {
        let s = &setup.subjects[subj_idx];
        let z_powers = match &setup.structure {
            Structure::IdentityLinear { z_powers } => z_powers,
            Structure::Catalogue(_) => panic!("expected IdentityLinear"),
        };
        let q = z_powers.len();
        let omega = setup.start.omega();
        let l_om = dense::cholesky(&omega).unwrap();
        let l_om_inv = dense::lower_inverse(&l_om);
        let a2 = setup.start.xi[0];
        let t1 = setup.start.theta["theta1"];
        let t2 = setup.start.theta["theta2"];

        // Precision P = Omega^{-1} + Z^T Z / a^2.
        let mut prec = Mat::zeros(q, q);
        for i in 0..q {
            for j in 0..q {
                let mut om_inv_ij = 0.0;
                for k in i.max(j)..q {
                    om_inv_ij += l_om_inv.at(k, i) * l_om_inv.at(k, j);
                }
                let mut ztz = 0.0;
                for &t in &s.times {
                    ztz += crate::arith::powi(t, z_powers[i]) * crate::arith::powi(t, z_powers[j]);
                }
                prec.set(i, j, om_inv_ij + ztz / a2);
            }
        }
        let l_p = dense::cholesky(&prec).unwrap();
        let l_p_inv = dense::lower_inverse(&l_p);
        let mut cov = Mat::zeros(q, q);
        for i in 0..q {
            for j in 0..q {
                let mut val = 0.0;
                for k in i.max(j)..q {
                    val += l_p_inv.at(k, i) * l_p_inv.at(k, j);
                }
                cov.set(i, j, val);
            }
        }
        let mut rhs = vec![0.0; q];
        for (&t, &y) in s.times.iter().zip(&s.y) {
            let resid = y - (t1 + t2 * t);
            for r in 0..q {
                rhs[r] += crate::arith::powi(t, z_powers[r]) * resid / a2;
            }
        }
        let mean = dense::solve(&l_p, &rhs);
        (mean, cov)
    }

    #[test]
    fn exact_gaussian_posterior_invariance_q1_diagonal_and_q2_block() {
        // q = 1 diagonal
        let setup_q1 = linear_setup(vec![vec![0.4]], false, vec![0]);
        let (want_m1, want_c1) = exact_linear_posterior(&setup_q1, 0);
        let mu1 = prior_mean(&setup_q1, &setup_q1.start).unwrap();
        let mut state1 = McmcState::new(&setup_q1, &setup_q1.start, 4).unwrap();
        let mut rng1 = Rng::new(1001);
        state1
            .run_burn_in(&setup_q1, &setup_q1.start, 20, [2, 2, 2], &mut rng1)
            .unwrap();
        let mut sum = 0.0;
        let mut sum_sq = 0.0;
        let iters = 1_500_usize;
        for _ in 0..iters {
            state1
                .step_iteration(&setup_q1, &setup_q1.start, [2, 2, 2], false, &mut rng1)
                .unwrap();
            for chain in &state1.particles {
                let x = chain[0][0] - mu1[0];
                sum += x;
                sum_sq += x * x;
            }
        }
        let n = (iters * 4) as f64;
        let emp_m = sum / n;
        let emp_v = sum_sq / n - emp_m * emp_m;
        assert!(
            (emp_m - want_m1[0]).abs() < 0.02,
            "q=1 mean={emp_m} want={}",
            want_m1[0]
        );
        assert!(
            (emp_v - want_c1.at(0, 0)).abs() < 0.02,
            "q=1 var={emp_v} want={}",
            want_c1.at(0, 0)
        );

        // q = 2 correlated block
        let setup_q2 = linear_setup(vec![vec![0.35, 0.12], vec![0.12, 0.20]], true, vec![0, 1]);
        let (want_m2, want_c2) = exact_linear_posterior(&setup_q2, 0);
        let mu2 = prior_mean(&setup_q2, &setup_q2.start).unwrap();
        let mut state2 = McmcState::new(&setup_q2, &setup_q2.start, 4).unwrap();
        let mut rng2 = Rng::new(2002);
        state2
            .run_burn_in(&setup_q2, &setup_q2.start, 25, [2, 2, 2], &mut rng2)
            .unwrap();
        let mut sm = [0.0; 2];
        let mut sc = [[0.0; 2]; 2];
        for _ in 0..iters {
            state2
                .step_iteration(&setup_q2, &setup_q2.start, [2, 2, 2], false, &mut rng2)
                .unwrap();
            for chain in &state2.particles {
                let p = &chain[0];
                let eta = [p[0] - mu2[0], p[1] - mu2[1]];
                for a in 0..2 {
                    sm[a] += eta[a];
                    for b in 0..2 {
                        sc[a][b] += eta[a] * eta[b];
                    }
                }
            }
        }
        let emp_m2 = [sm[0] / n, sm[1] / n];
        for a in 0..2 {
            assert!(
                (emp_m2[a] - want_m2[a]).abs() < 0.025,
                "q=2 mean[{a}]={} want={}",
                emp_m2[a],
                want_m2[a]
            );
            for b in 0..2 {
                let emp_cov = sc[a][b] / n - emp_m2[a] * emp_m2[b];
                assert!(
                    (emp_cov - want_c2.at(a, b)).abs() < 0.025,
                    "q=2 cov[{a},{b}]={emp_cov} want={}",
                    want_c2.at(a, b)
                );
            }
        }
    }

    #[test]
    fn catalogue_all_four_error_models_infusion_duration_and_empty_subject() {
        let error_configs = [
            ("additive", vec![0.3]),
            ("proportional", vec![0.15]),
            ("combined", vec![0.2, 0.1]),
            ("combined_sd", vec![0.2, 0.1]),
        ];
        for (em, init) in error_configs {
            let req = PopRequest {
                model: Some("pk1.iv_infusion".to_string()),
                initial: [("cl".to_string(), 1.2), ("v".to_string(), 10.0)]
                    .into_iter()
                    .collect(),
                random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
                omega: Some(vec![vec![0.09, 0.0], vec![0.0, 0.09]]),
                omega_shape: Some("diagonal".to_string()),
                error_model: Some(em.to_string()),
                error_init: Some(init),
                options: PopOptions {
                    evaluate_only: true,
                    ..PopOptions::default()
                },
                subjects: Some(vec![
                    subj(
                        "S1",
                        100.0,
                        &[0.5, 1.0, 2.0, 6.0],
                        &[Some(4.5), Some(8.8), Some(7.6), Some(4.8)],
                        Some(1.0),
                    ),
                    subj(
                        "S2",
                        100.0,
                        &[1.0, 2.0, 4.0, 8.0],
                        &[Some(4.9), Some(9.0), Some(7.1), Some(4.1)],
                        Some(2.0),
                    ),
                    // Empty subject (all observations None) must be skipped cleanly.
                    subj("S_EMPTY", 100.0, &[1.0, 2.0], &[None, None], Some(1.0)),
                ]),
                ..PopRequest::default()
            };
            let setup = Setup::new(&req).unwrap();
            assert!(setup.subjects[2].y.is_empty());
            let mut state = McmcState::new(&setup, &setup.start, 3).unwrap();
            let init_empty_phi = state.particles[0][2].clone();
            let mut rng = Rng::new(77);
            state
                .run_burn_in(&setup, &setup.start, 2, [2, 2, 2], &mut rng)
                .unwrap();
            let rates = state
                .step_iteration(&setup, &setup.start, [2, 2, 2], true, &mut rng)
                .unwrap();
            for r in rates {
                assert!(r.is_finite() && (0.0..=1.0).contains(&r), "{em}: rate={r}");
            }
            // Empty subject's particle was never mutated.
            for chain in &state.particles {
                assert_eq!(chain[2], init_empty_phi);
            }
        }
    }

    #[test]
    fn k1_adapts_scales_and_k2_freezes_bit_identically() {
        let setup = linear_setup(vec![vec![0.4, 0.1], vec![0.1, 0.3]], true, vec![0, 1]);
        let mut state = McmcState::new(&setup, &setup.start, 4).unwrap();
        let mut rng = Rng::new(31415);

        // Burn-in must keep tau == 1.0 and leave K1/K2 counters at zero.
        state
            .run_burn_in(&setup, &setup.start, 5, [2, 2, 2], &mut rng)
            .unwrap();
        assert_eq!(state.tau_mv.to_bits(), 1.0_f64.to_bits());
        assert_eq!(state.tau_1d, vec![1.0, 1.0]);
        let s0 = state.summary();
        assert_eq!(s0.acceptance_k1, [0.0, 0.0, 0.0]);
        assert_eq!(s0.acceptance_k2, [0.0, 0.0, 0.0]);

        // K1 adaptation moves scales within [TAU_MIN, TAU_MAX].
        for _ in 0..40 {
            state
                .step_iteration(&setup, &setup.start, [2, 2, 2], true, &mut rng)
                .unwrap();
            assert!((TAU_MIN..=TAU_MAX).contains(&state.tau_mv));
            for &t in &state.tau_1d {
                assert!((TAU_MIN..=TAU_MAX).contains(&t));
            }
        }
        assert_ne!(state.tau_mv.to_bits(), 1.0_f64.to_bits());
        let frozen_mv = state.tau_mv.to_bits();
        let frozen_1d: Vec<u64> = state.tau_1d.iter().map(|x| x.to_bits()).collect();

        // K2 must freeze scales bit-identically across iterations.
        for _ in 0..30 {
            state
                .step_iteration(&setup, &setup.start, [2, 2, 2], false, &mut rng)
                .unwrap();
            assert_eq!(state.tau_mv.to_bits(), frozen_mv);
            let cur_1d: Vec<u64> = state.tau_1d.iter().map(|x| x.to_bits()).collect();
            assert_eq!(cur_1d, frozen_1d);
        }
        let summary = state.summary();
        assert!(summary.acceptance_k1.iter().all(|&r| r > 0.0 && r <= 1.0));
        assert!(summary.acceptance_k2.iter().all(|&r| r > 0.0 && r <= 1.0));
    }

    #[test]
    fn zero_step_kernels_and_zero_burn_in_behave_cleanly() {
        let setup = linear_setup(vec![vec![0.3, 0.0], vec![0.0, 0.2]], false, vec![0, 1]);
        let mut state = McmcState::new(&setup, &setup.start, 2).unwrap();
        let mut rng_a = Rng::new(555);
        let mut rng_b = Rng::new(555);

        // burn_in == 0 consumes zero PRNG draws.
        state
            .run_burn_in(&setup, &setup.start, 0, [2, 2, 2], &mut rng_a)
            .unwrap();
        assert_eq!(rng_a.next_u64(), rng_b.next_u64());

        // [0, 2, 0] produces 0.0 (not NaN) for kernels 1 & 3 and never shrinks tau_1d.
        let rates = state
            .step_iteration(&setup, &setup.start, [0, 2, 0], true, &mut rng_a)
            .unwrap();
        assert_eq!(rates[0], 0.0);
        assert!(rates[1].is_finite() && (0.0..=1.0).contains(&rates[1]));
        assert_eq!(rates[2], 0.0);
        assert_eq!(state.tau_1d, vec![1.0, 1.0]);
    }

    #[test]
    fn invalid_proposals_and_non_spd_omega_are_rejected_without_panic() {
        let setup = linear_setup(vec![vec![0.3]], false, vec![0]);
        let s = &setup.subjects[0];
        let model = SubjectModel {
            structure: &setup.structure,
            theta: &setup.start.theta,
            random_effects: &setup.random_effects,
            dose: s.dose,
            times: &s.times,
        };
        // Non-finite or mis-sized eta rejected.
        assert!(
            subject_log_obs(&model, &s.y, ErrorModel::Additive, &[0.16], &[f64::NAN]).is_none()
        );
        assert!(subject_log_obs(&model, &s.y, ErrorModel::Additive, &[0.16], &[]).is_none());
        assert!(
            subject_log_obs(&model, &s.y, ErrorModel::Additive, &[0.16], &[0.0, 0.0]).is_none()
        );
        // Zero prediction under Proportional rejected (sigma == 0).
        let zero_theta: BTreeMap<String, f64> =
            [("theta1".to_string(), 0.0), ("theta2".to_string(), 0.0)]
                .into_iter()
                .collect();
        let zero_model = SubjectModel {
            structure: &setup.structure,
            theta: &zero_theta,
            random_effects: &setup.random_effects,
            dose: s.dose,
            times: &s.times,
        };
        assert!(
            subject_log_obs(&zero_model, &s.y, ErrorModel::Proportional, &[0.04], &[0.0]).is_none()
        );
        // Zero/negative sigma rejected.
        assert!(subject_log_obs(&model, &s.y, ErrorModel::Additive, &[0.0], &[0.0]).is_none());

        // Overflowed eta on Catalogue rejected cleanly.
        let req_cat = PopRequest {
            model: Some("pk1.iv_bolus".to_string()),
            initial: [("cl".to_string(), 1.0), ("v".to_string(), 10.0)]
                .into_iter()
                .collect(),
            random_effects: Some(vec!["cl".to_string()]),
            omega: Some(vec![vec![0.1]]),
            error_model: Some("additive".to_string()),
            error_init: Some(vec![0.2]),
            options: PopOptions {
                evaluate_only: true,
                ..PopOptions::default()
            },
            subjects: Some(vec![
                subj("S1", 100.0, &[1.0, 2.0], &[Some(9.0), Some(8.0)], None),
                subj("S2", 100.0, &[1.0, 2.0], &[Some(8.5), Some(7.5)], None),
            ]),
            ..PopRequest::default()
        };
        let setup_cat = Setup::new(&req_cat).unwrap();
        let cat_model = SubjectModel {
            structure: &setup_cat.structure,
            theta: &setup_cat.start.theta,
            random_effects: &setup_cat.random_effects,
            dose: setup_cat.subjects[0].dose,
            times: &setup_cat.subjects[0].times,
        };
        assert!(
            subject_log_obs(
                &cat_model,
                &setup_cat.subjects[0].y,
                ErrorModel::Additive,
                &setup_cat.start.xi,
                &[1e4],
            )
            .is_none()
        );

        // Non-SPD Omega refused cleanly.
        let mut bad_params = setup.start.clone();
        bad_params.l.set(0, 0, 0.0);
        let err = McmcState::new(&setup, &bad_params, 2).unwrap_err();
        assert_eq!(err.code, PopErrorCode::InvalidOption);

        let mut state = McmcState::new(&setup, &setup.start, 2).unwrap();
        let mut rng = Rng::new(1);
        let err_step = state
            .step_iteration(&setup, &bad_params, [2, 2, 2], true, &mut rng)
            .unwrap_err();
        assert_eq!(err_step.code, PopErrorCode::InvalidOption);
    }

    #[test]
    fn bit_exact_determinism_across_identical_seeds() {
        let setup = linear_setup(vec![vec![0.3, 0.08], vec![0.08, 0.25]], true, vec![0, 1]);
        let run_once = || {
            let mut state = McmcState::new(&setup, &setup.start, 3).unwrap();
            let mut rng = Rng::new(123_456);
            state
                .run_burn_in(&setup, &setup.start, 3, [2, 2, 2], &mut rng)
                .unwrap();
            let mut all_rates = Vec::new();
            for k in 0..15 {
                let r = state
                    .step_iteration(&setup, &setup.start, [2, 2, 2], k < 10, &mut rng)
                    .unwrap();
                all_rates.push(r);
            }
            (state, all_rates)
        };
        let (sa, ra) = run_once();
        let (sb, rb) = run_once();
        assert_eq!(sa.tau_mv.to_bits(), sb.tau_mv.to_bits());
        assert_eq!(
            sa.tau_1d.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            sb.tau_1d.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
        );
        for (ca, cb) in sa.particles.iter().zip(&sb.particles) {
            for (pa, pb) in ca.iter().zip(cb) {
                let ba: Vec<u64> = pa.iter().map(|x| x.to_bits()).collect();
                let bb: Vec<u64> = pb.iter().map(|x| x.to_bits()).collect();
                assert_eq!(ba, bb);
            }
        }
        for (a, b) in ra.iter().zip(&rb) {
            for k in 0..3 {
                assert_eq!(a[k].to_bits(), b[k].to_bits());
            }
        }
    }
}
