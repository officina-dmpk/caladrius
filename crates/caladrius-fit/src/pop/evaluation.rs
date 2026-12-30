//! The objective at an arbitrary point (POP-OBJ-02, -03, -06): every subject's inner problem, then
//! the linearised OFV_i, with a warm start per subject. This is the one function the evaluation, the
//! outer iteration and the finite differences of the covariance all call.
//!
//! The per-subject [`Linearisation`] (E_i, the Cholesky factor of C_i, G, σ̂, PRED and IPRED) is
//! kept on request: the diagnostics of this card use it, and the CWRES of T-155 are built from it.

use std::collections::BTreeMap;

use crate::linalg::Mat;

use super::dense;
use super::inner::{self, InnerProblem};
use super::phi::{Layout, Params};
use super::structure::{Structure, SubjectModel};
use super::{Method, PopError, Setup, covariance_failed, fo_derivatives_failed, inner_failed};

/// The linearisation of one subject at its conditional mode (at η = 0 for FO), POP-OBJ-02 and
/// POP-DIA-02: y_i ~ N(E_i, C_i) with E_i = ŷ(η̂) − G·η̂ and C_i = G·Ω·Gᵀ + diag(σ²).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Linearisation {
    /// E_i.
    pub e: Vec<f64>,
    /// The lower Cholesky factor of C_i.
    pub c_factor: Mat,
    /// G = ∂ŷ/∂η at η̂, one column per random effect.
    pub g: Vec<Vec<f64>>,
    /// σ̂_j at the individual prediction (σ⁰_j at the population prediction for `foce`).
    pub sigma: Vec<f64>,
    /// PRED = ŷ(0).
    pub pred: Vec<f64>,
    /// IPRED = ŷ(η̂) (PRED after FO).
    pub ipred: Vec<f64>,
    /// ln|C_i| + (y − E)ᵀC_i⁻¹(y − E): OFV_i in the convention `no_2pi`.
    pub core: f64,
}

/// One subject at one point.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SubjectValue {
    /// OFV_i in the convention `no_2pi` (0 for a subject with no observation used).
    pub core: f64,
    /// η̂_i; `None` after FO and for a subject with no observation.
    pub eta: Option<Vec<f64>>,
    /// The Newton decrement of η̂_i.
    pub decrement: Option<f64>,
    /// Posterior covariance P_i = (F_i + Ω⁻¹)⁻¹ at η̂_i for Bubble implicit warm-starts.
    pub posterior_cov: Option<Mat>,
    /// Cached lower Cholesky factor L_H of the full observed Hessian H = ∇²h_i (not ½H) for
    /// Chord-Newton polish across finite-difference and line-search evaluations.
    pub obs_hess_chol: Option<Mat>,
    /// True when `obs_hess_chol` is fresh for this outer evaluation (factored during its inner
    /// solve or by [`Setup::refresh_obs_hess`]).
    pub obs_hess_fresh: bool,
    /// Kept when asked for.
    pub linearisation: Option<Linearisation>,
}

/// The objective at one point.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Evaluation {
    /// Every subject of the run, in dataset order.
    pub subjects: Vec<SubjectValue>,
    /// Σ_i OFV_i in the convention `no_2pi`, summed in subject order (POP-DET-01).
    pub core: f64,
}

impl Evaluation {
    /// The modes, as warm starts for the next evaluation (zeros where there is none).
    pub fn warm(&self, q: usize) -> Vec<Vec<f64>> {
        self.subjects
            .iter()
            .map(|s| s.eta.clone().unwrap_or_else(|| vec![0.0; q]))
            .collect()
    }

    /// Cached lower Cholesky factors `L_H` of the full observed Hessians `∇²h_i` for Chord-Newton.
    pub(crate) fn obs_hess_chols(&self) -> Vec<Option<Mat>> {
        self.subjects
            .iter()
            .map(|s| s.obs_hess_chol.clone())
            .collect()
    }

    /// First-order implicit Bubble warm start shifting each mode from `from` to `to`:
    /// η̂_i(to) ≈ η̂_i(from) − Δμ + P_i·(Ω_from⁻¹·Δμ + Ω_from⁻¹·ΔΩ·Ω_from⁻¹·η̂_i).
    /// Applies to FOCE and FOCEI on catalogue log-normal random effects; falls back cleanly to
    /// `self.warm(q)` on FO, linear models, non-positive-definite Ω, or a subject whose predicted
    /// shift is larger than [`MAX_SHIFT_INF`].
    pub fn warm_for(&self, setup: &Setup, from: &Params, to: &Params) -> Vec<Vec<f64>> {
        let q = setup.random_effects.len();
        let fallback = self.warm(q);
        if q == 0
            || !matches!(setup.method, Method::FoceI | Method::Foce)
            || !matches!(setup.structure, Structure::Catalogue(_))
        {
            return fallback;
        }
        let mut d_mu = Vec::with_capacity(q);
        for name in &setup.random_effects {
            let Some(&t_from) = from.theta.get(name) else {
                return fallback;
            };
            let Some(&t_to) = to.theta.get(name) else {
                return fallback;
            };
            if !(t_from.is_finite() && t_from > 0.0 && t_to.is_finite() && t_to > 0.0) {
                return fallback;
            }
            d_mu.push(caladrius_math::log(t_to / t_from));
        }
        let omega_from = from.omega();
        let omega_to = to.omega();
        let Some(omega_factor) = dense::cholesky(&omega_from) else {
            return fallback;
        };
        let omega_inv_dmu = dense::solve(&omega_factor, &d_mu);
        if omega_inv_dmu.iter().any(|x| !x.is_finite()) {
            return fallback;
        }
        let omega_changed =
            (0..q).any(|r| (0..q).any(|c| omega_to.at(r, c) != omega_from.at(r, c)));

        self.subjects
            .iter()
            .zip(fallback)
            .map(|(sv, fb)| {
                let (Some(eta), Some(p_i)) = (&sv.eta, &sv.posterior_cov) else {
                    return fb;
                };
                if eta.len() != q || p_i.rows() != q || p_i.cols() != q {
                    return fb;
                }
                let rhs = if omega_changed {
                    let omega_inv_eta = dense::solve(&omega_factor, eta);
                    let mut dw_eta = vec![0.0; q];
                    for (r, slot) in dw_eta.iter_mut().enumerate() {
                        let mut sum = 0.0;
                        for (c, &w_eta_c) in omega_inv_eta.iter().enumerate() {
                            sum += (omega_to.at(r, c) - omega_from.at(r, c)) * w_eta_c;
                        }
                        *slot = sum;
                    }
                    let omega_inv_dw_eta = dense::solve(&omega_factor, &dw_eta);
                    omega_inv_dmu
                        .iter()
                        .zip(&omega_inv_dw_eta)
                        .map(|(a, b)| a + b)
                        .collect::<Vec<_>>()
                } else {
                    omega_inv_dmu.clone()
                };
                let mut candidate = Vec::with_capacity(q);
                let mut max_shift = 0.0_f64;
                for (k, &eta_k) in eta.iter().enumerate() {
                    let p_rhs_k: f64 = (0..q)
                        .map(|c| p_i.at(k, c) * rhs.get(c).copied().unwrap_or(0.0))
                        .sum();
                    let shift_k = -d_mu.get(k).copied().unwrap_or(0.0) + p_rhs_k;
                    if !shift_k.is_finite() {
                        return fb;
                    }
                    max_shift = max_shift.max(shift_k.abs());
                    candidate.push(eta_k + shift_k);
                }
                if max_shift > MAX_SHIFT_INF || candidate.iter().any(|x| !x.is_finite()) {
                    fb
                } else {
                    candidate
                }
            })
            .collect()
    }
}

/// The largest predicted shift of one subject's mode that [`Evaluation::warm_for`] uses: the
/// ∞-norm of η̂_i(to) − η̂_i(from), the first-order prediction of how far the mode moves. Beyond
/// it the subject starts from its unshifted mode instead. η is on the log scale of the parameter
/// (P = θ·exp(η), POP-MOD-01 in `specs/population.md`), so a shift of 3 multiplies an individual
/// parameter by e³ ≈ 20; that far from where P_i was computed the first-order prediction is not
/// trusted. Status: `assumed` (no source and no measurement fixes the value). It only chooses a
/// start: the inner problem is then solved to the same ε.
const MAX_SHIFT_INF: f64 = 3.0;

/// Why a point has no objective.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Failure {
    /// The inner problem of this subject failed (POP-INN-03 item 4).
    Inner(String),
    /// FO: G is not finite at η = 0 for this subject.
    FoDerivatives(String),
    /// C_i is not positive definite, or OFV_i is not finite, for this subject.
    Covariance(String),
    /// The parameters are not usable (a subject's own value collides with a typical value).
    Invalid(PopError),
}

impl Failure {
    /// The refusal of an evaluation at the starting values.
    pub fn error(self, method: Method) -> PopError {
        match self {
            Failure::Inner(id) => inner_failed(&id),
            Failure::FoDerivatives(id) => fo_derivatives_failed(&id),
            Failure::Covariance(id) => covariance_failed(&id, method),
            Failure::Invalid(e) => e,
        }
    }

    /// The inner problem failed (the status `inner_failed` of POP-EST-03), as opposed to a value
    /// that is not finite.
    pub fn is_inner(&self) -> bool {
        matches!(self, Failure::Inner(_))
    }
}

/// How an evaluation is run.
#[derive(Clone, Copy)]
pub(crate) struct Settings<'a> {
    /// The scoring tolerance of the inner problems ([`inner::EPS_IN`] for an evaluation).
    pub eps: f64,
    /// Keep the [`Linearisation`] of every subject.
    pub keep: bool,
    /// The test hook of POP-INN-03 item 4.
    pub fail_inner: &'a dyn Fn(&str) -> bool,
}

/// The step of the central differences of the polish for a random effect of prior variance ω²:
/// [`inner::POLISH_H`] times its prior standard deviation.
pub(crate) fn inner_step(variance: f64) -> f64 {
    let sd = variance.sqrt();
    let scale = if sd.is_finite() && sd > 0.0 { sd } else { 1.0 };
    inner::POLISH_H * scale
}

impl Setup {
    /// The objective at `p`, each inner problem started at `warm[i]` (zeros when `warm` is
    /// shorter), POP-INN-02 requirement 3.
    pub(crate) fn evaluate_params(
        &self,
        p: &Params,
        warm: &[Vec<f64>],
        settings: Settings<'_>,
    ) -> Result<Evaluation, Failure> {
        self.evaluate_params_with_fallback(p, warm, None, settings)
    }

    /// Evaluates at `p` using primary `warm` starts and an optional `fallback` (typically the
    /// unshifted previous modes) before falling back to zero and the start ladder.
    pub(crate) fn evaluate_params_with_fallback(
        &self,
        p: &Params,
        warm: &[Vec<f64>],
        fallback: Option<&[Vec<f64>]>,
        settings: Settings<'_>,
    ) -> Result<Evaluation, Failure> {
        self.evaluate_params_with_hints(p, warm, fallback, None, settings)
    }

    /// Evaluates at `p` using primary `warm` starts, optional unshifted `fallback` starts, and
    /// optional cached observed-Hessian Cholesky factors `L_H` for Chord-Newton polish.
    pub(crate) fn evaluate_params_with_hints(
        &self,
        p: &Params,
        warm: &[Vec<f64>],
        fallback: Option<&[Vec<f64>]>,
        cached_chols: Option<&[Option<Mat>]>,
        settings: Settings<'_>,
    ) -> Result<Evaluation, Failure> {
        let q = self.random_effects.len();
        let omega = p.omega();
        let l_inv = p.l_inv();
        let steps: Vec<f64> = (0..q).map(|k| inner_step(omega.at(k, k))).collect();
        let zero = vec![0.0; q];
        let mut subjects = Vec::with_capacity(self.subjects.len());
        let mut total = 0.0;
        for (i, s) in self.subjects.iter().enumerate() {
            if s.y.is_empty() {
                subjects.push(SubjectValue {
                    core: 0.0,
                    eta: None,
                    decrement: None,
                    posterior_cov: None,
                    obs_hess_chol: None,
                    obs_hess_fresh: false,
                    linearisation: None,
                });
                continue;
            }
            let theta_i = super::subject_theta(&p.theta, s).map_err(Failure::Invalid)?;
            let model = SubjectModel {
                structure: &self.structure,
                theta: &theta_i,
                random_effects: &self.random_effects,
                dose: s.dose,
                times: &s.times,
            };
            let needs_pred = settings.keep || self.method == Method::Foce;
            let pred = if needs_pred {
                Some(
                    model
                        .predict(&zero)
                        .ok_or_else(|| Failure::Covariance(s.id.clone()))?,
                )
            } else {
                None
            };
            let value = match self.method {
                Method::Fo => {
                    let ev = model
                        .evaluate(&zero)
                        .ok_or_else(|| Failure::FoDerivatives(s.id.clone()))?;
                    let sigma0: Vec<f64> = ev
                        .pred
                        .iter()
                        .map(|&f| self.error_model.sigma(&p.xi, f))
                        .collect();
                    let lin = linearise(&s.y, &ev.pred, &ev.g, &zero, &sigma0, &omega)
                        .ok_or_else(|| Failure::Covariance(s.id.clone()))?;
                    SubjectValue {
                        core: lin.core,
                        eta: None,
                        decrement: None,
                        posterior_cov: None,
                        obs_hess_chol: None,
                        obs_hess_fresh: false,
                        linearisation: settings.keep.then(|| Linearisation {
                            pred: ev.pred.clone(),
                            ipred: ev.pred.clone(),
                            ..lin
                        }),
                    }
                }
                Method::FoceI | Method::Foce | Method::Saem => {
                    let sigma0: Option<Vec<f64>> = (self.method == Method::Foce).then(|| {
                        pred.iter()
                            .flatten()
                            .map(|&f| self.error_model.sigma(&p.xi, f))
                            .collect()
                    });
                    let problem = InnerProblem {
                        model: &model,
                        y: &s.y,
                        error_model: self.error_model,
                        xi: &p.xi,
                        frozen: sigma0.as_deref(),
                        l_inv: &l_inv,
                        steps: &steps,
                        eps: settings.eps,
                    };
                    let start = warm
                        .get(i)
                        .filter(|w| w.len() == q)
                        .map_or(zero.as_slice(), Vec::as_slice);
                    let fb = fallback
                        .and_then(|all| all.get(i))
                        .filter(|w| w.len() == q)
                        .map(Vec::as_slice);
                    let cached_chol = cached_chols
                        .and_then(|all| all.get(i))
                        .and_then(Option::as_ref);
                    let mode = if (settings.fail_inner)(&s.id) {
                        None
                    } else {
                        problem.solve(start, fb, cached_chol)
                    };
                    let point = mode.ok_or_else(|| Failure::Inner(s.id.clone()))?;
                    let posterior_cov = point.posterior_covariance();
                    let obs_hess_chol = point.obs_hess_chol().cloned();
                    let obs_hess_fresh = point.obs_hess_fresh();
                    // POP-OBJ-02: σ̂ at the individual prediction; POP-OBJ-06: σ⁰.
                    let sigma = sigma0.as_ref().unwrap_or(&point.sigma);
                    let lin =
                        linearise(&s.y, &point.ev.pred, &point.ev.g, &point.eta, sigma, &omega)
                            .ok_or_else(|| Failure::Covariance(s.id.clone()))?;
                    SubjectValue {
                        core: lin.core,
                        decrement: Some(point.decrement),
                        posterior_cov,
                        obs_hess_chol,
                        obs_hess_fresh,
                        linearisation: settings.keep.then(|| Linearisation {
                            pred: pred.clone().unwrap_or_default(),
                            ipred: point.ev.pred.clone(),
                            ..lin
                        }),
                        eta: Some(point.eta),
                    }
                }
            };
            total += value.core;
            subjects.push(value);
        }
        if !total.is_finite() {
            let id = self
                .subjects
                .first()
                .map(|s| s.id.clone())
                .unwrap_or_default();
            return Err(Failure::Covariance(id));
        }
        Ok(Evaluation {
            subjects,
            core: total,
        })
    }

    /// Refreshes stale or missing cached `L_H` factors (and `posterior_cov` from `½H` when SPD)
    /// once at an accepted outer iterate or Hessian centre (POP-DET-02: never from FD neighbours).
    pub(crate) fn refresh_obs_hess(&self, p: &Params, eval: &mut Evaluation) {
        let q = self.random_effects.len();
        if self.method == Method::Fo || q == 0 {
            return;
        }
        let omega = p.omega();
        let l_inv = p.l_inv();
        let steps: Vec<f64> = (0..q).map(|k| inner_step(omega.at(k, k))).collect();
        let zero = vec![0.0; q];
        for (s, sv) in self.subjects.iter().zip(eval.subjects.iter_mut()) {
            if s.y.is_empty() {
                continue;
            }
            let Some(eta) = sv.eta.as_deref() else {
                continue;
            };
            if eta.len() != q || (sv.obs_hess_fresh && sv.obs_hess_chol.is_some()) {
                continue;
            }
            let Ok(theta_i) = super::subject_theta(&p.theta, s) else {
                sv.obs_hess_chol = None;
                sv.obs_hess_fresh = false;
                continue;
            };
            let model = SubjectModel {
                structure: &self.structure,
                theta: &theta_i,
                random_effects: &self.random_effects,
                dose: s.dose,
                times: &s.times,
            };
            let sigma0: Option<Vec<f64>> = if self.method == Method::Foce {
                let Some(pred) = model.predict(&zero) else {
                    sv.obs_hess_chol = None;
                    sv.obs_hess_fresh = false;
                    continue;
                };
                let v: Vec<f64> = pred
                    .into_iter()
                    .map(|f| self.error_model.sigma(&p.xi, f))
                    .collect();
                if v.len() != s.y.len() || v.iter().any(|x| !(x.is_finite() && *x > 0.0)) {
                    sv.obs_hess_chol = None;
                    sv.obs_hess_fresh = false;
                    continue;
                }
                Some(v)
            } else {
                None
            };
            let problem = InnerProblem {
                model: &model,
                y: &s.y,
                error_model: self.error_model,
                xi: &p.xi,
                frozen: sigma0.as_deref(),
                l_inv: &l_inv,
                steps: &steps,
                eps: inner::EPS_IN,
            };
            match problem.observed_hessian_factor(eta) {
                Some((factor, obs)) => {
                    if let Some(cov) = inner::invert_spd(&obs) {
                        sv.posterior_cov = Some(cov);
                    }
                    sv.obs_hess_chol = Some(factor);
                    sv.obs_hess_fresh = true;
                }
                None => {
                    sv.obs_hess_chol = None;
                    sv.obs_hess_fresh = false;
                }
            }
        }
    }

    /// `evaluation`, which kept no linearisation, with the linearisation of each subject recomputed
    /// at `p` and at the subject's own mode in `evaluation` (η = 0 for `fo`), without solving its
    /// inner problem again. Also the ids, in dataset order, of the subjects with observations for
    /// which that failed; their `linearisation` stays `None`.
    pub(crate) fn linearise_at_modes(
        &self,
        p: &Params,
        evaluation: &Evaluation,
    ) -> (Evaluation, Vec<String>) {
        let omega = p.omega();
        let zero = vec![0.0; self.random_effects.len()];
        let mut again = evaluation.clone();
        let mut missing = Vec::new();
        for (s, value) in self.subjects.iter().zip(again.subjects.iter_mut()) {
            if s.y.is_empty() {
                continue;
            }
            value.linearisation = self.linearise_subject(p, s, value, &zero, &omega);
            if value.linearisation.is_none() {
                missing.push(s.id.clone());
            }
        }
        (again, missing)
    }

    /// The steps of `evaluate_params` after the inner solve, for one subject at its mode in
    /// `value`; `None` at the first one that fails.
    fn linearise_subject(
        &self,
        p: &Params,
        s: &super::data::Subject,
        value: &SubjectValue,
        zero: &[f64],
        omega: &Mat,
    ) -> Option<Linearisation> {
        let theta_i = super::subject_theta(&p.theta, s).ok()?;
        let model = SubjectModel {
            structure: &self.structure,
            theta: &theta_i,
            random_effects: &self.random_effects,
            dose: s.dose,
            times: &s.times,
        };
        let pred = model.predict(zero)?;
        let eta: &[f64] = match self.method {
            Method::Fo => zero,
            Method::FoceI | Method::Foce | Method::Saem => value.eta.as_deref()?,
        };
        let ev = model.evaluate(eta)?;
        // POP-OBJ-02: σ̂ at IPRED (FOCE-I and SAEM); POP-OBJ-06 and POP-OBJ-03: σ⁰ at PRED.
        let at = if matches!(self.method, Method::FoceI | Method::Saem) {
            &ev.pred
        } else {
            &pred
        };
        let sigma: Vec<f64> = at
            .iter()
            .map(|&f| self.error_model.sigma(&p.xi, f))
            .collect();
        let lin = linearise(&s.y, &ev.pred, &ev.g, eta, &sigma, omega)?;
        Some(Linearisation {
            pred,
            ipred: ev.pred,
            ..lin
        })
    }

    /// The objective at an arbitrary φ of `layout`, with a warm start per subject by label (the API
    /// the review of T-153 asked for; a label that is not a subject of the run is ignored).
    #[allow(dead_code)] // the entry point of T-155 and of the hosts; the fit itself calls `evaluate_params`
    pub(crate) fn evaluate_phi(
        &self,
        layout: &Layout,
        phi: &[f64],
        warm: &BTreeMap<String, Vec<f64>>,
        settings: Settings<'_>,
    ) -> Result<Evaluation, Failure> {
        let starts: Vec<Vec<f64>> = self
            .subjects
            .iter()
            .map(|s| warm.get(&s.id).cloned().unwrap_or_default())
            .collect();
        self.evaluate_params(&layout.params(phi), &starts, settings)
    }
}

/// The linearisation of POP-OBJ-02 from ŷ, G, η and σ: E = ŷ − G·η, C = G·Ω·Gᵀ + diag(σ²), its
/// Cholesky factor, and ln|C| + (y − E)ᵀC⁻¹(y − E); `None` when C is not positive definite or the
/// value is not finite. PRED and IPRED are left empty for the caller.
pub(crate) fn linearise(
    y: &[f64],
    pred: &[f64],
    g: &[Vec<f64>],
    eta: &[f64],
    sigma: &[f64],
    omega: &Mat,
) -> Option<Linearisation> {
    let n = y.len();
    let q = eta.len();
    let at = |j: usize, k: usize| g.get(k).and_then(|c| c.get(j)).copied().unwrap_or(f64::NAN);
    let mut e = Vec::with_capacity(n);
    let mut resid = Vec::with_capacity(n);
    for (j, (&yj, &fj)) in y.iter().zip(pred).enumerate() {
        let shift: f64 = eta.iter().enumerate().map(|(k, x)| at(j, k) * x).sum();
        let ej = fj - shift;
        e.push(ej);
        resid.push(yj - ej);
    }
    // G·Ω, n × q.
    let mut g_omega = Mat::zeros(n, q);
    for j in 0..n {
        for l in 0..q {
            let s: f64 = (0..q).map(|k| at(j, k) * omega.at(k, l)).sum();
            g_omega.set(j, l, s);
        }
    }
    let mut c = Mat::zeros(n, n);
    for i in 0..n {
        for j in 0..=i {
            let mut s: f64 = (0..q).map(|l| g_omega.at(i, l) * at(j, l)).sum();
            if i == j {
                let sd = sigma.get(i).copied()?;
                s += sd * sd;
            }
            c.set(i, j, s);
            c.set(j, i, s);
        }
    }
    let factor = dense::cholesky(&c)?;
    let log_det: f64 = (0..n)
        .map(|i| 2.0 * caladrius_math::log(factor.at(i, i)))
        .sum();
    let w = dense::forward(&factor, &resid);
    let distance: f64 = w.iter().map(|x| x * x).sum();
    let core = log_det + distance;
    core.is_finite().then(|| Linearisation {
        e,
        c_factor: factor,
        g: g.to_vec(),
        sigma: sigma.to_vec(),
        pred: Vec::new(),
        ipred: Vec::new(),
        core,
    })
}
