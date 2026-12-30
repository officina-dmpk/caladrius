//! The outer optimiser (POP-EST-03): BFGS on φ with the active set of FIT-BND-01, backtracking as
//! in FIT-ML-07 without Levenberg damping, a central-difference gradient of the OFV, and the stop
//! by the Newton decrement of a confirmation Hessian.
//!
//! Every evaluation re-solves the inner problems to the polish floor, warm-started from the η̂ of
//! the last accepted iterate (POP-INN-02, POP-COV-02 requirement 1). The OFV that is differenced is
//! the `no_2pi` sum: the constant N·ln 2π only adds rounding (POP-OBJ-05).
//!
//! **The constants of OP-11** below are working values chosen from measurements of this card; each
//! waits for Q-026, which sets them from the engine's own measurements.

use crate::linalg::{Mat, jacobi, least_eigenpair, symmetric_eigenvalues};

use super::covariance::OMEGA_COLLAPSE_RATIO;
use super::curvature::H_COVARIANCE_XI;
use super::dense;
use super::evaluation::{Evaluation, Failure, Settings};
use super::phi::{Coord, Layout, Params, Part, at, put};
use super::{OfvConvention, Setup};

/// ε_out, the outer stop on the predicted decrease and on the confirmation decrement ½·gᵀR⁻¹g, in
/// OFV units, absolute (POP-EST-03). OP-11, waits for Q-026. Measured (T-154, the ignored test
/// `pop::measure::measure_the_exact_fits`): with 1e-8 the twelve exact fits (six cases, two starts)
/// end within 0.25 of their tolerance on every labelled value and within 1.9e-8 of the exact OFV
/// (the tolerance is 1e-7). The binding cases are those whose variance is 0 at the maximum: the fit
/// stops at ω̂² = 1.0e-9 (`fit_q1_boundary`, tolerance 5.4e-9) and 6.5e-11 (`fit_q2_diag_boundary`,
/// tolerance 1.0e-9), where the gradient of the OFV in the variance is 18.6 and 99.3 and the OFV
/// excess is that gradient times ω̂² (1.9e-8 and 6.5e-9, as measured). A larger value was not
/// tried. The lower limit is the noise of the OFV: before the polish fix of `inner::H_ROUNDING`
/// that noise was 4.9e-8 on the first replicate of the sealed design `accurate` (one subject of
/// 40), five times this value; after it the noise is the rounding of the OFV, 1.8e-13.
pub(crate) const EPS_OUT: f64 = 1e-8;
/// Units of rounding a second difference of the OFV can hold in one entry of R: its stencil adds four
/// evaluations, each known to about one ε·Σ(|OFV_i| + n_i) (POP-EST-03, "flat direction").
const HESSIAN_NOISE_UNITS: f64 = 4.0;
/// The curvature of the OFV in λ_k = ln L_kk under which a variance far below its start is at 0
/// (POP-COV-03). At a variance of 0 it vanishes like L_kk²; at an estimable one it is of the order
/// of the number of subjects. Measured on the exact cases from starts 0.1 to 1e8 times the
/// generating value: at most 7.5e-5 on 416 variances at 0, at least 19.7 on 436 estimable ones.
pub(crate) const COLLAPSE_CURVATURE: f64 = 1e-3;
/// How far under its start, in λ_k, a collapsed variance is raised from: e⁻³⁰ of the start is 0.
const COLLAPSE_DEPTH: f64 = 30.0;
/// The move of [`Problem::valley`], in units of 1/√R_jj: 0.35 conditional standard error.
const VALLEY_MOVE: f64 = 0.5;
/// The eigenvalue of the scaled R (diagonal 1) under which a direction is tested as a valley.
const VALLEY_SCREEN: f64 = 1e-2;
/// The curvature in λ_k = ln L_kk under which a variance is near 0 for [`Problem::valley`]: that
/// of an estimable one is of the order of the number of subjects (see [`COLLAPSE_CURVATURE`]).
const VARIANCE_CURVATURE: f64 = 1.0;
/// The decrease of the OFV above which [`Problem::valley`] has left the candidate for a better point
/// (in a valley, the end of a move is up to 2.4e-7 lower: what the stop at ε_out had left).
const VALLEY_GAIN: f64 = 1e-6;
/// Newton steps, at most, to optimise the other directions again.
const VALLEY_STEPS: usize = 40;
/// The change of the OFV at the scale of one effect in [`Problem::larger_omega`]: far above the
/// rounding of the OFV, and small enough for e⁻⁶ of it to be linear.
const DIRECTION_CHANGE: f64 = 1e-2;
/// Steps of a factor e, down from the start to find that scale and up along the direction found.
const DIRECTION_STEPS: usize = 40;

/// K_max, the limit of accepted outer iterations. OP-11, waits for Q-026. Measured (T-154): the
/// 12 exact fit cases take 5 to 40 iterations (40 on `fit_q2_block_boundary` from the far start,
/// 39 on `fit_q1_boundary`: a variance that collapses loses about 0.35 of ln ω per iteration);
/// the 200 replicates of the sealed design `accurate` take at most 19 and those of `limits` at
/// most 35 (replicate 191, where ω_cl collapses). 200 leaves a factor 5 over the largest.
pub(crate) const K_MAX: usize = 200;

/// The step of the central differences of the gradient (POP-EST-03, POP-COV-02 requirement 3): a
/// fraction of max(|φ_j|, 1) for θ and Ω, and of |ξ| for an error parameter (see
/// [`XI_STEP_FLOOR`]). OP-11, waits for Q-026. Measured (T-154, the ignored test
/// `pop::measure::measure_the_difference_steps`, at the end of the fit of the exact case
/// `fit_q1_boundary` and of the first replicate of the sealed design `accurate`): the noise of one
/// OFV is its rounding, 9.8e-15 and 1.8e-13 (a warm and a cold inner start give the same OFV once
/// the polish runs to its floor, see `inner::H_ROUNDING`); the fraction that balances truncation
/// h²·|∂³OFV|/6 and noise/h is 5.6e-4 to 7.7e-3 on `fit_q1_boundary` and 3.1e-6 to 8.4e-5 on the
/// sealed replicate for θ and Ω, 5.1e-6 (relative to ξ = 1.11) and 9.7e-6 to 2.0e-4 (relative to
/// ξ = 1.05e-2 and 8.5e-5) for ξ. What matters for the stop is the error e_j of a component (its
/// truncation plus its noise) weighed by the curvature, ½·e_j²/R_jj: at 1e-5 it is at most 6e-14
/// over the coordinates of the two cases (ln ω of `fit_q1_boundary`: e = 9.5e-11, R = 7.7e-8; ξ =
/// 8.5e-5 of the sealed replicate: e = 2.7e-4, R = 1.8e7), far below [`EPS_OUT`].
pub(crate) const H_GRADIENT: f64 = 1e-5;

/// The step of the second differences of the confirmation Hessian R and of the covariance, as a
/// fraction of max(|φ_j|, 1), for θ and Ω. OP-11, waits for Q-026. Measured (T-154, same test and
/// cases): the fraction that balances truncation k²·|∂⁴OFV|/12 and noise 4·noise/k² is 3.1e-3 to
/// 4.6e-3 on `fit_q1_boundary` and 9.6e-5 to 2.0e-3 on the sealed replicate. At 1e-3 the relative
/// error of the diagonal of R stays below 1e-6 on every θ and Ω coordinate of the sealed replicate
/// (the largest, ln ω₂: truncation 5.7e-5 on R = 94), and on `fit_q1_boundary` the noise on the curvature
/// in ln ω (R = 7.7e-8) is 3.7e-10 at 1e-3 but 3.7e-6, larger than R itself, at 1e-5.
pub(crate) const H_HESSIAN: f64 = 1e-3;

/// The same for an error parameter, as a fraction of |ξ| (decision taken meanwhile, 2026-11-08,
/// reversible: POP-COV-02 asks for a fraction of max(|φ_j|, 1), but ξ lives on the
/// variance scale and is fitted near 0, where no fraction of max(|ξ|, 1) satisfies both conditions
/// of POP-EST-03 for θ and ξ at once). OP-11, waits for Q-026. Measured (T-154, same test): the
/// balancing fraction is 1.4e-4 relative to ξ = 1.11 on `fit_q1_boundary`, 2.4e-4 and 3.2e-3
/// relative to ξ = 1.05e-2 and 8.5e-5 on the sealed replicate; at 1e-4 the relative error of R_ξξ
/// is at most 7e-4 (ξ = 8.5e-5: noise 1.2e4 on R = 1.8e7). With steps of 1e-5 of max(|ξ|, 1) on
/// the gradient and the Hessian, the gradient in ξ = 8.5e-5 came out as −0.68 where smaller steps
/// gave +1.42 to +1.45, and the fit of that replicate ended in `no_decrease` after 14 iterations;
/// with the relative steps it converges in 15. This step serves the stop only: the covariance
/// recomputes the entries of ξ with a larger step and an extrapolation
/// (`curvature::H_COVARIANCE_XI`, Q-033), because there the noise of 7e-4 reaches the standard
/// errors.
pub(crate) const H_HESSIAN_XI: f64 = 1e-4;

/// The smallest scale of a step on ξ, for an error parameter at or very near its bound 0, where a
/// step relative to |ξ| would vanish. OP-11, waits for Q-026. Decision taken meanwhile
/// (2026-11-08), reversible: 1e-6, the floor of the generated bounds of FIT-BND-03. Where
/// it acts (T-154): the additive ξ_a held at 0 on 88 of the 200 replicates of `accurate` and 145
/// of `limits`; there the one-sided gradient step is 1e-5 · 1e-6 = 1e-11, the gradient is of
/// order 1e3 (+1023 on replicate 3 of `accurate`, with R_AA ≈ 3.9e6), the noise term 1.8e-13/1e-11
/// is about 0.02 and the truncation term R·h about 4e-5, both far below the gradient. A value
/// near the floor that is not on it (ξ < 1e-6) was not met.
const XI_STEP_FLOOR: f64 = 1e-6;

/// Halvings of the backtracking (ν = 1 down to 2⁻¹⁰, FIT-ML-07).
const MAX_HALVINGS: i32 = 10;

/// Maximum per-coordinate scaled outer step for reusing cached `L_H` factors in Chord-Newton.
const CHORD_MAX_OUTER_SHIFT: f64 = 0.05;

/// How a fit ended (POP-EST-03).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Converged,
    MaxIterations,
    NoDecrease,
    Singular,
    NonFinite,
    AtBound,
    InnerFailed,
}

impl Status {
    pub fn id(self) -> &'static str {
        match self {
            Status::Converged => "converged",
            Status::MaxIterations => "max_iterations",
            Status::NoDecrease => "no_decrease",
            Status::Singular => "singular",
            Status::NonFinite => "non_finite",
            Status::AtBound => "at_bound",
            Status::InnerFailed => "inner_failed",
        }
    }

    fn of_failure(f: &Failure) -> Self {
        if f.is_inner() {
            Status::InnerFailed
        } else {
            Status::NonFinite
        }
    }
}

/// One row of the trace: one per accepted iteration, iteration 0 included (POP-EST-03).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TraceRow {
    pub iteration: usize,
    /// OFV in the convention of the answer.
    pub ofv: f64,
    /// φ in the user's units ([`Layout::user_values`]).
    pub values: Vec<f64>,
    /// The step length ν of the accepted step (none at iteration 0, nor when a variance that
    /// overshot to 0 is taken back up, nor when the test of a valley finds a lower point).
    pub nu: Option<f64>,
    pub halvings: usize,
    /// The predicted decrease of the step taken, or the confirmation decrement when R was computed.
    pub decrement: Option<f64>,
    /// On the last row.
    pub status: Option<Status>,
}

/// The gradient of the OFV and of each OFV_i.
#[derive(Debug, Clone)]
pub(crate) struct Gradient {
    pub total: Vec<f64>,
    /// g_i, one row per subject in dataset order.
    pub per_subject: Vec<Vec<f64>>,
}

/// The end of a fit.
#[derive(Debug, Clone)]
pub(crate) struct Outcome {
    pub status: Status,
    pub phi: Vec<f64>,
    pub evaluation: Evaluation,
    /// The gradient at `phi`, when it could be computed.
    pub gradient: Option<Gradient>,
    /// R at `phi` on the coordinates listed, when the confirmation computed it there.
    pub hessian: Option<(Vec<usize>, Mat)>,
    pub trace: Vec<TraceRow>,
    pub iterations: usize,
}

/// The outer problem: the objective of `setup` as a function of φ of `layout`.
pub(crate) struct Problem<'a> {
    pub setup: &'a Setup,
    pub layout: &'a Layout,
}

/// −H·g restricted to `set` (zero elsewhere), and ½·gᵀH·g over `set`.
fn direction(h: &Mat, g: &[f64], set: &[usize]) -> (Vec<f64>, f64) {
    let mut d = vec![0.0; g.len()];
    let mut pred = 0.0;
    for &a in set {
        let hg: f64 = set.iter().map(|&b| h.at(a, b) * at(g, b)).sum();
        put(&mut d, a, -hg);
        pred += at(g, a) * hg;
    }
    (d, 0.5 * pred)
}

/// The inverse of a symmetric positive-definite matrix from its Cholesky factor; `None` when it is
/// not positive definite.
pub(crate) fn spd_inverse(a: &Mat) -> Option<Mat> {
    let n = a.rows();
    let l = dense::cholesky(a)?;
    let mut inv = Mat::zeros(n, n);
    for j in 0..n {
        let mut e = vec![0.0; n];
        put(&mut e, j, 1.0);
        let x = dense::solve(&l, &e);
        for (i, v) in x.into_iter().enumerate() {
            if !v.is_finite() {
                return None;
            }
            inv.set(i, j, v);
        }
    }
    Some(inv)
}

/// The rows and columns `keep` of a square matrix.
pub(crate) fn principal(a: &Mat, keep: &[usize]) -> Mat {
    let mut out = Mat::zeros(keep.len(), keep.len());
    for (x, &i) in keep.iter().enumerate() {
        for (y, &j) in keep.iter().enumerate() {
            out.set(x, y, a.at(i, j));
        }
    }
    out
}

/// The Cholesky factor of L·Lᵀ + x·xᵀ, by plane rotations: exact when L is singular, where
/// factoring the sum would fail.
fn add_square(l: &Mat, x: &[f64]) -> Mat {
    let mut l = l.clone();
    let mut x = x.to_vec();
    for k in 0..l.rows() {
        let (a, b) = (l.at(k, k), at(&x, k));
        let m = a.abs().max(b.abs());
        if b == 0.0 || !m.is_finite() {
            continue;
        }
        let r = m * ((a / m) * (a / m) + (b / m) * (b / m)).sqrt();
        let (c, s) = (a / r, b / r);
        l.set(k, k, r);
        for i in k + 1..l.rows() {
            let (lik, xi) = (l.at(i, k), at(&x, i));
            l.set(i, k, c * lik + s * xi);
            put(&mut x, i, c * xi - s * lik);
        }
    }
    l
}

/// The least eigenvalue of k_i·R_ij·k_j over the coordinates `kept`; −∞ when it is not finite.
fn least_change(r: &Mat, steps: &[f64], kept: &[usize]) -> f64 {
    let n = kept.len();
    let mut m = Mat::zeros(n, n);
    for (a, &i) in kept.iter().enumerate() {
        for (b, &j) in kept.iter().enumerate() {
            m.set(a, b, at(steps, i) * r.at(i, j) * at(steps, j));
        }
    }
    symmetric_eigenvalues(&m)
        .into_iter()
        .map(|e| if e.is_finite() { e } else { f64::NEG_INFINITY })
        .fold(f64::INFINITY, |least, e| if e < least { e } else { least })
}

/// What [`Problem::valley`] finds around a candidate.
enum Valley {
    /// The OFV rises in every direction tried: one point.
    None,
    /// Another point has the same OFV.
    Flat,
    /// A point lower by more than [`VALLEY_GAIN`]: the candidate was no optimum.
    Lower(Vec<f64>, Evaluation),
}

/// A step of the backtracking: the accepted trial, or why none was.
enum Search {
    Accepted {
        phi: Vec<f64>,
        evaluation: Evaluation,
        nu: f64,
        halvings: usize,
    },
    Failed {
        all_inner: bool,
        all_non_finite: bool,
    },
}

#[cfg(test)]
thread_local! {
    /// Test only: when set, [`Problem::eval_from`] starts from the unshifted modes, as before the
    /// Bubble start, so that a test can run the same fit both ways on one thread.
    pub(crate) static PLAIN_WARM_START: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Problem<'_> {
    fn q(&self) -> usize {
        self.setup.random_effects.len()
    }

    fn settings(&self) -> Settings<'static> {
        Settings {
            eps: super::inner::EPS_IN,
            keep: false,
            fail_inner: &|_| false,
        }
    }

    /// The objective at φ, warm-started.
    pub fn eval(&self, phi: &[f64], warm: &[Vec<f64>]) -> Result<Evaluation, Failure> {
        self.setup
            .evaluate_params(&self.layout.params(phi), warm, self.settings())
    }

    /// The objective at φ, warm-started from `warm` with Chord-Newton factors `chols` from the
    /// stencil centre. Independent of `PLAIN_WARM_START` so Hessian stencils stay reproducible.
    pub(super) fn eval_with_chols(
        &self,
        phi: &[f64],
        warm: &[Vec<f64>],
        chols: &[Option<Mat>],
    ) -> Result<Evaluation, Failure> {
        self.setup.evaluate_params_with_hints(
            &self.layout.params(phi),
            warm,
            None,
            Some(chols),
            self.settings(),
        )
    }

    fn within_chord_radius(&self, phi: &[f64], from_phi: &[f64]) -> bool {
        phi.len() == from_phi.len()
            && phi
                .iter()
                .zip(from_phi)
                .enumerate()
                .all(|(j, (&to, &from))| {
                    let scale = self.step_of(from_phi, j, 1.0);
                    (to - from).abs() <= CHORD_MAX_OUTER_SHIFT * scale
                })
    }

    /// The objective at `phi`, started from the implicit first-order Bubble shift of `base`
    /// (evaluated at `from_phi`) with unshifted `base` modes as fallback and cached observed
    /// Hessian factors for Chord-Newton polish when `phi` is within [`CHORD_MAX_OUTER_SHIFT`].
    pub fn eval_from(
        &self,
        phi: &[f64],
        from_phi: &[f64],
        base: &Evaluation,
    ) -> Result<Evaluation, Failure> {
        #[cfg(test)]
        if PLAIN_WARM_START.with(std::cell::Cell::get) {
            return self.eval(phi, &base.warm(self.q()));
        }
        let from = self.layout.params(from_phi);
        let to = self.layout.params(phi);
        let primary = base.warm_for(self.setup, &from, &to);
        let fallback = base.warm(self.q());
        let chols = self
            .within_chord_radius(phi, from_phi)
            .then(|| base.obs_hess_chols());
        self.setup.evaluate_params_with_hints(
            &to,
            &primary,
            Some(&fallback),
            chols.as_deref(),
            self.settings(),
        )
    }

    /// OFV in the convention of the answer, from the `no_2pi` sum.
    pub fn ofv(&self, core: f64) -> f64 {
        match self.setup.convention {
            OfvConvention::Full => {
                core + self.setup.n_observations() as f64
                    * caladrius_math::log(std::f64::consts::TAU)
            }
            OfvConvention::No2Pi => core,
        }
    }

    /// The difference step on coordinate j: `fraction · max(|φ_j|, 1)` for θ and Ω, and
    /// `fraction · max(|ξ|, XI_STEP_FLOOR)` for an error parameter (see [`H_GRADIENT`]).
    pub(super) fn step_of(&self, phi: &[f64], j: usize, fraction: f64) -> f64 {
        let x = at(phi, j).abs();
        match self.layout.coords.get(j).map(|c| c.part()) {
            Some(Part::Xi) => fraction * x.max(XI_STEP_FLOOR),
            _ => fraction * x.max(1.0),
        }
    }

    fn hessian_fraction(&self, j: usize) -> f64 {
        match self.layout.coords.get(j).map(|c| c.part()) {
            Some(Part::Xi) => H_HESSIAN_XI,
            _ => H_HESSIAN,
        }
    }

    /// The steps of [`Problem::hessian`] over `set`.
    fn hessian_steps(&self, phi: &[f64], set: &[usize]) -> Vec<f64> {
        set.iter()
            .map(|&j| self.step_of(phi, j, self.hessian_fraction(j)))
            .collect()
    }

    /// The point at which [`Problem::hessian`] differences: `phi`, moved inside by the step on a
    /// coordinate whose bound is closer than the step.
    pub(super) fn hessian_centre(&self, phi: &[f64], set: &[usize]) -> Vec<f64> {
        let mut centre = phi.to_vec();
        for (&j, &k) in set.iter().zip(&self.hessian_steps(phi, set)) {
            let lo = at(&self.layout.lower, j);
            let hi = at(&self.layout.upper, j);
            let x = at(phi, j);
            if hi - lo > 2.0 * k {
                put(&mut centre, j, x.max(lo + k).min(hi - k));
            }
        }
        centre
    }

    pub(super) fn moved(phi: &[f64], j: usize, by: f64) -> Vec<f64> {
        let mut x = phi.to_vec();
        put(&mut x, j, at(phi, j) + by);
        x
    }

    /// The gradient by central differences of the OFV and of each OFV_i (POP-COV-02), with a
    /// one-sided three-point stencil (−3f₀ + 4f₁ − f₂)/(2h) where a bound leaves no room on one side
    /// or where the evaluation on one side fails.
    pub fn gradient(&self, phi: &[f64], base: &Evaluation) -> Result<Gradient, Failure> {
        let p = phi.len();
        let m = base.subjects.len();
        let mut total = vec![0.0; p];
        let mut per_subject = vec![vec![0.0; p]; m];
        for j in 0..p {
            let h = self.step_of(phi, j, H_GRADIENT);
            let x = at(phi, j);
            let lo = at(&self.layout.lower, j);
            let hi = at(&self.layout.upper, j);
            let room_down = x - h >= lo;
            let room_up = x + h <= hi;
            let up = if room_up {
                Some(self.eval_from(&Self::moved(phi, j, h), phi, base))
            } else {
                None
            };
            let down = if room_down {
                Some(self.eval_from(&Self::moved(phi, j, -h), phi, base))
            } else {
                None
            };
            let quotient: Vec<f64> = match (up, down) {
                (Some(Ok(u)), Some(Ok(d))) => u
                    .subjects
                    .iter()
                    .zip(&d.subjects)
                    .map(|(a, b)| (a.core - b.core) / (2.0 * h))
                    .collect(),
                (Some(Ok(u)), other) => {
                    let failure = match other {
                        Some(Err(e)) => Some(e),
                        _ => None,
                    };
                    let far = if x + 2.0 * h <= hi {
                        self.eval_from(&Self::moved(phi, j, 2.0 * h), phi, base)
                    } else {
                        Err(failure.unwrap_or(Failure::Covariance(String::new())))
                    }?;
                    one_sided(base, &u, &far, h)
                }
                (other, Some(Ok(d))) => {
                    let failure = match other {
                        Some(Err(e)) => Some(e),
                        _ => None,
                    };
                    let far = if x - 2.0 * h >= lo {
                        self.eval_from(&Self::moved(phi, j, -2.0 * h), phi, base)
                    } else {
                        Err(failure.unwrap_or(Failure::Covariance(String::new())))
                    }?;
                    one_sided(base, &d, &far, -h)
                }
                (Some(Err(e)), _) | (_, Some(Err(e))) => return Err(e),
                (None, None) => return Err(Failure::Covariance(String::new())),
            };
            let mut sum = 0.0;
            for (i, d) in quotient.iter().enumerate() {
                if let Some(row) = per_subject.get_mut(i) {
                    put(row, j, *d);
                }
                sum += d;
            }
            if !sum.is_finite() {
                return Err(Failure::Covariance(String::new()));
            }
            put(&mut total, j, sum);
        }
        Ok(Gradient { total, per_subject })
    }

    /// R, the Hessian of the OFV over the coordinates `set`, by second differences of the OFV
    /// (POP-COV-02): (f₊ − 2f₀ + f₋)/k² on the diagonal and the four-point formula off it, with the
    /// steps of [`H_HESSIAN`] and [`H_HESSIAN_XI`]. Where a bound is closer than the step, the
    /// centre is moved inside by the step on that coordinate (decision taken meanwhile, 2026-11-08,
    /// reversible).
    ///
    /// Every point of the stencil starts its inner problems from the plain `warm` modes, not from
    /// the Bubble shift of [`Problem::eval_from`]. A second difference divides by k², so it
    /// amplifies where the inner modes stop inside their tolerance. With the Bubble start here too,
    /// the printed standard errors of 24 sealed FOCEI fits moved by up to 0.43 % relative, while the
    /// estimates moved by at most 3.1e-7. With this stencil kept plain, the printed SEs still move
    /// by up to 0.23 % and the estimates by up to 8.8e-7, and the drift is in R itself (`r` up to
    /// 0.115 %, `s` at most 6.4e-7): R is the same function of φ and `warm`, but it is evaluated at
    /// a slightly different estimate and modes, and its second differences amplify that. That drift
    /// was the rounding of the ξ second difference, fixed in the covariance R by
    /// [`Problem::covariance_hessian`] (Q-033, option (b)); after it the same 24 fits give
    /// SEs within 8.5e-7 of the plain start. This stencil keeps the plain `warm` starts (never
    /// Bubble) and reuses observed-Hessian Cholesky factors `L_H` computed once at the stencil
    /// `centre` for Chord-Newton polish, independent of `PLAIN_WARM_START`.
    pub fn hessian(&self, phi: &[f64], set: &[usize], warm: &[Vec<f64>]) -> Result<Mat, Failure> {
        self.hessian_with_subjects(phi, set, warm).map(|(r, _)| r)
    }

    /// Total outer Hessian `R` together with its exact additive decomposition across subjects,
    /// `R = Σ_i R_i`, computed from the per-subject core contributions in one stencil pass.
    pub fn hessian_with_subjects(
        &self,
        phi: &[f64],
        set: &[usize],
        warm: &[Vec<f64>],
    ) -> Result<(Mat, Vec<Mat>), Failure> {
        let n = set.len();
        let steps = self.hessian_steps(phi, set);
        let centre = self.hessian_centre(phi, set);
        let mut e0 = self.eval(&centre, warm)?;
        let f0 = e0.core;
        let subj = |e: &Evaluation, s: usize| -> f64 { e.subjects.get(s).map_or(0.0, |v| v.core) };
        let mut r = Mat::zeros(n, n);
        let mut per_subject: Vec<Mat> = (0..self.setup.subjects.len())
            .map(|_| Mat::zeros(n, n))
            .collect();
        if n == 0 {
            return Ok((r, per_subject));
        }
        self.setup
            .refresh_obs_hess(&self.layout.params(&centre), &mut e0);
        let chols = e0.obs_hess_chols();
        for (a, (&j, &k)) in set.iter().zip(&steps).enumerate() {
            let ep = self.eval_with_chols(&Self::moved(&centre, j, k), warm, &chols)?;
            let em = self.eval_with_chols(&Self::moved(&centre, j, -k), warm, &chols)?;
            r.set(a, a, (ep.core - 2.0 * f0 + em.core) / (k * k));
            for (s, mat) in per_subject.iter_mut().enumerate() {
                let ds = (subj(&ep, s) - 2.0 * subj(&e0, s) + subj(&em, s)) / (k * k);
                mat.set(a, a, ds);
            }
        }
        for (a, (&ja, &ka)) in set.iter().zip(&steps).enumerate() {
            for (b, (&jb, &kb)) in set.iter().zip(&steps).enumerate().take(a) {
                let corner = |sa: f64, sb: f64| -> Result<Evaluation, Failure> {
                    let x = Self::moved(&Self::moved(&centre, ja, sa * ka), jb, sb * kb);
                    self.eval_with_chols(&x, warm, &chols)
                };
                let epp = corner(1.0, 1.0)?;
                let epm = corner(1.0, -1.0)?;
                let emp = corner(-1.0, 1.0)?;
                let emm = corner(-1.0, -1.0)?;
                let d = (epp.core - epm.core - emp.core + emm.core) / (4.0 * ka * kb);
                r.set(a, b, d);
                r.set(b, a, d);
                for (s, mat) in per_subject.iter_mut().enumerate() {
                    let ds = (subj(&epp, s) - subj(&epm, s) - subj(&emp, s) + subj(&emm, s))
                        / (4.0 * ka * kb);
                    mat.set(a, b, ds);
                    mat.set(b, a, ds);
                }
            }
        }
        for a in 0..n {
            for b in 0..n {
                if !r.at(a, b).is_finite() || per_subject.iter().any(|m| !m.at(a, b).is_finite()) {
                    return Err(Failure::Covariance(String::new()));
                }
            }
        }
        Ok((r, per_subject))
    }

    /// The backtracking of FIT-ML-07 along `d` from `phi`: ν = 1 halved down to 2⁻¹⁰ while the
    /// trial does not lower the OFV. A trial outside the bounds is projected onto them; a trial
    /// whose inner problem fails or whose OFV is not finite is rejected.
    fn search(&self, phi: &[f64], current: &Evaluation, d: &[f64]) -> Search {
        let mut all_inner = true;
        let mut all_non_finite = true;
        let mut tried = false;
        for halvings in 0..=MAX_HALVINGS {
            let nu = caladrius_math::ldexp(1.0, -halvings);
            let mut trial: Vec<f64> = phi.iter().zip(d).map(|(x, s)| x + nu * s).collect();
            self.layout.project(&mut trial);
            if trial.iter().zip(phi).all(|(a, b)| a == b) {
                break;
            }
            tried = true;
            match self.eval_from(&trial, phi, current) {
                Ok(e) if e.core < current.core => {
                    return Search::Accepted {
                        phi: trial,
                        evaluation: e,
                        nu,
                        halvings: usize::try_from(halvings).unwrap_or(0),
                    };
                }
                Ok(_) => {
                    all_inner = false;
                    all_non_finite = false;
                }
                Err(f) => {
                    if f.is_inner() {
                        all_non_finite = false;
                    } else {
                        all_inner = false;
                    }
                }
            }
        }
        Search::Failed {
            all_inner: tried && all_inner,
            all_non_finite: tried && all_non_finite,
        }
    }

    /// The coordinates held by the active set at `phi`: on a bound with the gradient pointing out.
    fn free_set(&self, phi: &[f64], g: &[f64]) -> Vec<usize> {
        (0..phi.len())
            .filter(|&j| {
                let x = at(phi, j);
                let gj = at(g, j);
                let held_low = x == at(&self.layout.lower, j) && gj > 0.0;
                let held_high = x == at(&self.layout.upper, j) && gj < 0.0;
                !(held_low || held_high)
            })
            .collect()
    }

    /// The coordinates λ_k = ln L_kk with L_kk under [`OMEGA_COLLAPSE_RATIO`] times its start: the
    /// variances that may have collapsed. For a diagonal Ω, L_kk = ω_k; for a block, it is what the
    /// random effect k adds to the ones before it, and Ω is singular at 0. A start far too large
    /// passes this ratio at an ordinary optimum too: [`Self::held_variances`] settles it.
    pub fn collapsed(&self, phi: &[f64]) -> Vec<usize> {
        collapsed_coords(self.layout, &self.setup.start, phi)
    }

    /// The coordinates of [`Self::collapsed`] whose curvature has vanished (`r` over `set`, under
    /// [`COLLAPSE_CURVATURE`]): the variances that are at 0, and held (POP-COV-03).
    pub fn held_variances(&self, phi: &[f64], set: &[usize], r: &Mat) -> Vec<usize> {
        held_variances_for(self.layout, &self.setup.start, phi, set, r)
    }

    /// The best point with one variance of [`Self::collapsed`] larger, when it beats `current` by
    /// more than ε_out. Far under the optimum the OFV is flat in λ_k (its derivative is that in
    /// L_kk² times 2·L_kk²), so a step that overshot to a variance of 1e-200 looks like an optimum.
    /// Each is raised by steps of 1 up to its start, from no lower than [`COLLAPSE_DEPTH`] under
    /// it. In a block, the sign of the column L_ik (i > k) means nothing while L_kk is 0, and is
    /// that of the covariances once L_kk is raised: both signs are tried.
    fn larger_variance(&self, phi: &[f64], current: &Evaluation) -> Option<(Vec<f64>, Evaluation)> {
        let start = self.layout.phi(&self.setup.start);
        let mut best: Option<(Vec<f64>, Evaluation)> = None;
        for j in self.collapsed(phi) {
            let top = at(&start, j);
            let from = at(phi, j).max(top - COLLAPSE_DEPTH);
            let mut bases = vec![phi.to_vec()];
            bases.extend(self.other_sign(phi, j));
            for base in bases {
                let heights = (1..=COLLAPSE_DEPTH as usize).map(|n| from + n as f64);
                for x in heights.take_while(|x| *x <= top) {
                    let mut trial = base.clone();
                    put(&mut trial, j, x);
                    if let Ok(e) = self.eval_from(&trial, phi, current) {
                        let limit = best
                            .as_ref()
                            .map_or(current.core - EPS_OUT, |(_, b)| b.core);
                        if e.core < limit {
                            best = Some((trial, e));
                        }
                    }
                }
            }
        }
        best
    }

    /// The best point along the direction in which adding to a block Ω lowers the OFV most, when a
    /// variance is under its start as in [`Self::collapsed`] and the point beats `current` by more
    /// than ε_out (POP-EST-03). A maximum of the likelihood with a singular Ω needs G = ∂OFV/∂Ω to
    /// have no negative eigenvalue; the coordinates of L do not show it, since the derivative along
    /// a column of L vanishes with the column. G is taken here by adding s·x·xᵀ to Ω itself.
    fn larger_omega(&self, phi: &[f64], current: &Evaluation) -> Option<(Vec<f64>, Evaluation)> {
        if !self.layout.block || self.collapsed(phi).is_empty() {
            return None;
        }
        let l = self.layout.params(phi).l;
        let start = self.setup.start.omega();
        let q = l.rows();
        let add = |x: &[f64]| -> Option<(Vec<f64>, Evaluation)> {
            let l = add_square(&l, x);
            let mut trial = phi.to_vec();
            for (c, coord) in self.layout.coords.iter().enumerate() {
                match coord {
                    Coord::OmegaLog(k) => put(&mut trial, c, caladrius_math::log(l.at(*k, *k))),
                    Coord::OmegaOff(i, j) => put(&mut trial, c, l.at(*i, *j)),
                    _ => {}
                }
            }
            let e = self.eval_from(&trial, phi, current).ok()?;
            Some((trial, e))
        };
        let change = |x: &[f64]| add(x).map(|(_, e)| e.core - current.core);
        let unit = |i: usize, by: f64| -> Vec<f64> {
            (0..q).map(|k| if k == i { by } else { 0.0 }).collect()
        };
        // The scale of each effect: the largest standard deviation, from its start down, whose
        // square on the diagonal changes the OFV little; then e⁻³ of it, where it is linear.
        let mut scale = Vec::with_capacity(q);
        for i in 0..q {
            let top = start.at(i, i).sqrt();
            let d = (0..DIRECTION_STEPS)
                .map(|n| top * caladrius_math::exp(-(n as f64)))
                .find(|&d| change(&unit(i, d)).is_some_and(|c| c.abs() <= DIRECTION_CHANGE))?;
            scale.push(d * caladrius_math::exp(-3.0));
        }
        let mut g = Mat::zeros(q, q);
        for i in 0..q {
            g.set(i, i, change(&unit(i, at(&scale, i)))?);
            for j in 0..i {
                let pair = |sign: f64| {
                    let mut x = unit(i, at(&scale, i));
                    put(&mut x, j, sign * at(&scale, j));
                    change(&x)
                };
                let gij = 0.25 * (pair(1.0)? - pair(-1.0)?);
                g.set(i, j, gij);
                g.set(j, i, gij);
            }
        }
        let (value, vector) = least_eigenpair(&g)?;
        if value >= 0.0 {
            return None;
        }
        let mut best: Option<(Vec<f64>, Evaluation)> = None;
        for n in 0..DIRECTION_STEPS {
            let by = caladrius_math::exp(n as f64);
            let x: Vec<f64> = vector.iter().zip(&scale).map(|(v, d)| by * v * d).collect();
            let limit = best
                .as_ref()
                .map_or(current.core - EPS_OUT, |(_, b)| b.core);
            match add(&x) {
                Some((trial, e)) if e.core < limit => best = Some((trial, e)),
                _ if best.is_some() => break,
                _ => {}
            }
        }
        best
    }

    /// `phi` with the entries of L under the diagonal entry `j` negated; `None` when all are 0.
    fn other_sign(&self, phi: &[f64], j: usize) -> Option<Vec<f64>> {
        let Some(&Coord::OmegaLog(k)) = self.layout.coords.get(j) else {
            return None;
        };
        let mut out = phi.to_vec();
        for (c, coord) in self.layout.coords.iter().enumerate() {
            if matches!(coord, Coord::OmegaOff(_, column) if *column == k) {
                put(&mut out, c, -at(phi, c));
            }
        }
        (out != phi).then_some(out)
    }

    /// The stop test of a candidate with variances at 0 whose R is not positive definite
    /// (POP-EST-03): their curvature is rounding noise, so they are held and the Newton decrement
    /// is that of the others. What going on to a variance of 0 can still gain is added: near 0 the
    /// OFV is linear in L_kk², so it is half the derivative in λ_k. `None` when no variance is held
    /// or the rest is not positive definite.
    fn decrement_without_collapsed(
        &self,
        phi: &[f64],
        set: &[usize],
        r: &Mat,
        g: &[f64],
    ) -> Option<f64> {
        let gone = self.held_variances(phi, set, r);
        let (held, kept): (Vec<usize>, Vec<usize>) =
            (0..set.len()).partition(|&a| set.get(a).is_some_and(|j| gone.contains(j)));
        if held.is_empty() {
            return None;
        }
        let gradient = |a: &usize| set.get(*a).map_or(0.0, |&j| at(g, j));
        let left: f64 = held.iter().map(|a| 0.5 * gradient(a).abs()).sum();
        let inverse = spd_inverse(&principal(r, &kept))?;
        let g_kept: Vec<f64> = kept.iter().map(gradient).collect();
        let (_, delta) = direction(&inverse, &g_kept, &set_local(&kept));
        Some(delta + left)
    }

    fn row(
        &self,
        iteration: usize,
        evaluation: &Evaluation,
        phi: &[f64],
        nu: Option<f64>,
        halvings: usize,
        decrement: Option<f64>,
    ) -> TraceRow {
        TraceRow {
            iteration,
            ofv: self.ofv(evaluation.core),
            values: self.layout.user_values(&self.layout.params(phi)),
            nu,
            halvings,
            decrement,
            status: None,
        }
    }

    /// Whether the curvature of the OFV at a candidate stands above the rounding of the second
    /// differences in every direction of `set` (POP-EST-03). The sign of a pivot alone does not say
    /// it: along a flat direction the curvature is rounding noise, positive or negative by chance.
    ///
    /// M_ij = k_i·R_ij·k_j is the change of the OFV over the steps k of the stencil, and every entry
    /// holds at most about [`HESSIAN_NOISE_UNITS`]·ε·Σ(|OFV_i| + n_i) of rounding, so an eigenvalue of M is
    /// resolved above n times that. A ξ near 0 has so short a step in `r` that its curvature can be
    /// under the noise although the data determine it: before calling the direction flat, the ξ
    /// entries are taken again with the longer steps of the covariance.
    ///
    /// The λ_k = ln L_kk of a random effect whose variance has collapsed is left out: the
    /// information in it tends to 0 on the way to ω_k = 0, which the log scale cannot reach, and
    /// that result is `converged` with the flag `omega_collapse` (POP-EST-04), not a flat model.
    fn curvature_is_resolved(
        &self,
        phi: &[f64],
        set: &[usize],
        r: &Mat,
        current: &Evaluation,
    ) -> bool {
        // One per observation on top of |OFV_i|: the terms of an OFV_i can cancel for some unit of
        // the data, their rounding does not.
        let size: f64 = current
            .subjects
            .iter()
            .zip(&self.setup.subjects)
            .map(|(value, subject)| value.core.abs() + subject.y.len() as f64)
            .sum();
        let floor = HESSIAN_NOISE_UNITS * set.len() as f64 * f64::EPSILON * size;
        let gone = self.collapsed(phi);
        let kept: Vec<usize> = (0..set.len())
            .filter(|&a| set.get(a).is_some_and(|j| !gone.contains(j)))
            .collect();
        let steps: Vec<f64> = set
            .iter()
            .map(|&j| self.step_of(phi, j, self.hessian_fraction(j)))
            .collect();
        if least_change(r, &steps, &kept) > floor {
            return true;
        }
        // A coordinate whose curvature was not taken again (not a ξ, or a longer stencil that leaves
        // the bounds) keeps its short step: the long one would enlarge the noise of its entry.
        let again = self.covariance_hessian(phi, set, &current.warm(self.q()), r);
        let long: Vec<f64> = set
            .iter()
            .zip(&steps)
            .enumerate()
            .map(|(a, (&j, &k))| {
                if again.at(a, a) == r.at(a, a) {
                    k
                } else {
                    k.max(H_COVARIANCE_XI * at(phi, j).abs())
                }
            })
            .collect();
        if long == steps {
            return false;
        }
        least_change(&again, &long, &kept) > floor
    }

    /// Whether the optimum is one point of a flat valley (POP-EST-03): another point, at
    /// [`VALLEY_MOVE`] from it, has the same OFV within ε_out once the other directions are optimised
    /// again. The curvature at one point cannot say it, because a valley is curved in φ and what is
    /// left of the gradient at a candidate adds to its curvature: that measures 1e-6 to 1e-2 of the
    /// others, as a poorly determined parameter does.
    ///
    /// `r` is R over `set`. The unit of coordinate j is 1/√R_jj, which is its conditional standard
    /// error over √2, so the test has no unit; it is at most 1 for the logarithm of a typical value.
    /// A variance near 0 hardly changes the OFV in its logarithm, whether the data determine it or
    /// not: it is only tested upwards, and stays where it is in the other moves.
    fn valley(&self, phi: &[f64], set: &[usize], r: &Mat, current: &Evaluation) -> Valley {
        let gone = self.collapsed(phi);
        let near_zero = |a: usize, j: usize| {
            matches!(self.layout.coords.get(j), Some(Coord::OmegaLog(_)))
                && (gone.contains(&j) || r.at(a, a) < VARIANCE_CURVATURE)
        };
        let (ends, others): (Vec<_>, Vec<_>) = set
            .iter()
            .copied()
            .enumerate()
            .partition(|&(a, j)| near_zero(a, j));
        let (local, kept): (Vec<usize>, Vec<usize>) = others.into_iter().unzip();
        let r = principal(r, &local);
        let n = kept.len();
        let unit: Vec<f64> = kept
            .iter()
            .enumerate()
            .map(|(a, &j)| {
                let unit = 1.0 / r.at(a, a).sqrt();
                match self.layout.coords.get(j) {
                    Some(Coord::Theta { log: true, .. }) => unit.min(1.0),
                    _ => unit,
                }
            })
            .collect();
        let mut scaled = Mat::zeros(n, n);
        for a in 0..n {
            for b in 0..n {
                scaled.set(a, b, at(&unit, a) * r.at(a, b) * at(&unit, b));
            }
        }
        let (values, vectors) = jacobi(&scaled);
        // φ moved by Σ_k c_k·v_k in the scaled coordinates; `None` past a bound.
        let moved = |from: &[f64], c: &[f64]| -> Option<Vec<f64>> {
            let mut to = from.to_vec();
            for (a, &j) in kept.iter().enumerate() {
                let by: f64 = (0..n).map(|k| at(c, k) * vectors.at(a, k)).sum();
                put(&mut to, j, at(from, j) + at(&unit, a) * by);
            }
            let mut inside = to.clone();
            self.layout.project(&mut inside);
            (inside == to).then_some(to)
        };
        // Newton steps from a point, with the direction `held` left out. They are not cut short when
        // the gain is small: in a curved valley the gain of a step can grow again.
        let settle = |from: Vec<f64>, held: Option<usize>| {
            let mut x = from;
            let mut e = self.eval_from(&x, phi, current).ok()?;
            for _ in 0..VALLEY_STEPS {
                let g = self.gradient(&x, &e).ok()?;
                let c: Vec<f64> = (0..n)
                    .map(|k| {
                        if held == Some(k) {
                            return 0.0;
                        }
                        let slope: f64 = kept
                            .iter()
                            .enumerate()
                            .map(|(a, &j)| vectors.at(a, k) * at(&unit, a) * at(&g.total, j))
                            .sum();
                        -slope / values.at(k, k).max(VALLEY_SCREEN)
                    })
                    .collect();
                let next = [1.0, 0.25].iter().find_map(|by| {
                    let c: Vec<f64> = c.iter().map(|x| by * x).collect();
                    let to = moved(&x, &c)?;
                    let new = self.eval_from(&to, &x, &e).ok()?;
                    (new.core < e.core).then_some((to, new))
                });
                let Some((to, new)) = next else { break };
                let gain = e.core - new.core;
                x = to;
                e = new;
                if gain < 1e-4 * EPS_OUT {
                    break;
                }
            }
            Some((x, e))
        };
        // What the end of a move says, against the OFV `bottom` and the rise allowed.
        let verdict = |end: Option<(Vec<f64>, Evaluation)>, bottom: f64, rise: f64| match end {
            Some((x, e)) if e.core < current.core - VALLEY_GAIN => Valley::Lower(x, e),
            Some((_, e)) if e.core - bottom <= rise => Valley::Flat,
            _ => Valley::None,
        };
        for k in (0..n).filter(|&k| values.at(k, k) < VALLEY_SCREEN) {
            // The point itself first, so that both ends are optimised alike.
            let Some((base, bottom)) = settle(phi.to_vec(), Some(k)) else {
                continue;
            };
            let bottom = bottom.core;
            // Far under the rise of a quadratic with this eigenvalue, which can itself be under ε_out.
            let predicted = 0.5 * VALLEY_MOVE * VALLEY_MOVE * values.at(k, k);
            let rise = EPS_OUT.min(0.1 * predicted);
            for by in [VALLEY_MOVE, -VALLEY_MOVE] {
                let c: Vec<f64> = (0..n).map(|a| if a == k { by } else { 0.0 }).collect();
                let end = moved(&base, &c).and_then(|to| settle(to, Some(k)));
                match verdict(end, bottom, rise) {
                    Valley::None => {}
                    found => return found,
                }
            }
        }
        // A variance near 0 raised alone until the OFV has changed by 1e-2, far above ε_out, then
        // the others optimised again.
        let start = self.layout.phi(&self.setup.start);
        for &(_, j) in &ends {
            let mut to = phi.to_vec();
            put(&mut to, j, at(phi, j).max(at(&start, j) - COLLAPSE_DEPTH));
            for _ in 0..2 * DIRECTION_STEPS {
                let by = at(&to, j) + 0.5;
                put(&mut to, j, by);
                match self.eval_from(&to, phi, current) {
                    Ok(e) if (e.core - current.core).abs() < DIRECTION_CHANGE => {}
                    Ok(_) => {
                        let end = settle(to, None);
                        match verdict(end, current.core, EPS_OUT) {
                            Valley::None => {}
                            found => return found,
                        }
                        break;
                    }
                    Err(_) => break,
                }
            }
        }
        Valley::None
    }

    /// The status of a candidate that stopped at one point: `at_bound` or `converged`.
    fn status_at_optimum(&self, phi: &[f64]) -> Status {
        if (0..phi.len()).any(|j| self.layout.on_bound(phi, j)) {
            Status::AtBound
        } else {
            Status::Converged
        }
    }

    /// The fit from `phi0`, whose evaluation `start` succeeded.
    pub fn minimise(&self, phi0: Vec<f64>, start: Evaluation) -> Outcome {
        let p = phi0.len();
        let mut phi = phi0;
        let mut current = start;
        self.setup
            .refresh_obs_hess(&self.layout.params(&phi), &mut current);
        let mut trace = vec![self.row(0, &current, &phi, None, 0, None)];
        let finish = |status: Status,
                      phi: Vec<f64>,
                      evaluation: Evaluation,
                      gradient: Option<Gradient>,
                      hessian: Option<(Vec<usize>, Mat)>,
                      mut trace: Vec<TraceRow>,
                      iterations: usize| {
            if let Some(last) = trace.last_mut() {
                last.status = Some(status);
            }
            Outcome {
                status,
                phi,
                evaluation,
                gradient,
                hessian,
                trace,
                iterations,
            }
        };
        let mut grad = match self.gradient(&phi, &current) {
            Ok(g) => g,
            Err(f) => {
                return finish(Status::of_failure(&f), phi, current, None, None, trace, 0);
            }
        };
        // H₀ = R₀⁻¹ when R₀ is positive definite, else the inverse of |diag R₀|.
        let mut h = Mat::zeros(p, p);
        for j in 0..p {
            h.set(j, j, 1.0);
        }
        let set0 = self.free_set(&phi, &grad.total);
        if let Ok(r0) = self.hessian(&phi, &set0, &current.warm(self.q())) {
            install(&mut h, &set0, &r0);
        }
        let mut fresh = true;
        // Whether the search from this point already fell back to the scaled steepest descent.
        let mut scaled = false;
        let mut last_singular: Option<Vec<f64>> = None;
        // A lower point than the last candidate, found by the test of a valley.
        let mut better: Option<(Vec<f64>, Evaluation)> = None;
        let mut iterations = 0;
        loop {
            if iterations >= K_MAX {
                return finish(
                    Status::MaxIterations,
                    phi,
                    current,
                    Some(grad),
                    None,
                    trace,
                    iterations,
                );
            }
            let set = self.free_set(&phi, &grad.total);
            let (mut d, mut decrement) = direction(&h, &grad.total, &set);
            let mut confirmed: Option<(Vec<usize>, Mat)> = None;
            let mut steepest = false;
            if decrement <= EPS_OUT || decrement.is_nan() {
                // The candidate. A better point found by the test of a valley, or a variance that
                // overshot to 0 taken back up, comes first: the iteration starts again from there
                // with a new matrix.
                if let Some((up, mut evaluation)) = better
                    .take()
                    .or_else(|| self.larger_variance(&phi, &current))
                    .or_else(|| self.larger_omega(&phi, &current))
                {
                    self.setup
                        .refresh_obs_hess(&self.layout.params(&up), &mut evaluation);
                    phi = up;
                    current = evaluation;
                    iterations += 1;
                    trace.push(self.row(iterations, &current, &phi, None, 0, None));
                    grad = match self.gradient(&phi, &current) {
                        Ok(g) => g,
                        Err(f) => {
                            let status = Status::of_failure(&f);
                            return finish(status, phi, current, None, None, trace, iterations);
                        }
                    };
                    let set = self.free_set(&phi, &grad.total);
                    if let Ok(r) = self.hessian(&phi, &set, &current.warm(self.q())) {
                        install(&mut h, &set, &r);
                    }
                    fresh = true;
                    scaled = false;
                    last_singular = None;
                    continue;
                }
                // Confirm by the Hessian.
                let r = match self.hessian(&phi, &set, &current.warm(self.q())) {
                    Ok(r) => r,
                    Err(f) => {
                        return finish(
                            Status::of_failure(&f),
                            phi,
                            current,
                            Some(grad),
                            None,
                            trace,
                            iterations,
                        );
                    }
                };
                let resolved = self.curvature_is_resolved(&phi, &set, &r, &current);
                match spd_inverse(&r).filter(|_| resolved) {
                    Some(r_inv) => {
                        let g_local: Vec<f64> = set.iter().map(|&j| at(&grad.total, j)).collect();
                        let (dn, delta) = direction(&r_inv, &g_local, &set_local(&set));
                        let dn = scatter(&dn, &set, p);
                        if delta <= EPS_OUT {
                            if let Some(last) = trace.last_mut() {
                                last.decrement = Some(delta);
                            }
                            let (status, hessian) = match self.valley(&phi, &set, &r, &current) {
                                Valley::Lower(x, e) => {
                                    better = Some((x, e));
                                    continue;
                                }
                                Valley::Flat => (Status::Singular, None),
                                Valley::None => (self.status_at_optimum(&phi), Some((set, r))),
                            };
                            return finish(
                                status,
                                phi,
                                current,
                                Some(grad),
                                hessian,
                                trace,
                                iterations,
                            );
                        }
                        install_inverse(&mut h, &set, &r_inv);
                        d = dn;
                        decrement = delta;
                    }
                    None => {
                        let delta = self
                            .decrement_without_collapsed(&phi, &set, &r, &grad.total)
                            .filter(|delta| resolved && *delta <= EPS_OUT);
                        if delta.is_some() {
                            if let Some(last) = trace.last_mut() {
                                last.decrement = delta;
                            }
                            let (status, hessian) = match self.valley(&phi, &set, &r, &current) {
                                Valley::Lower(x, e) => {
                                    better = Some((x, e));
                                    continue;
                                }
                                Valley::Flat => (Status::Singular, None),
                                Valley::None => (self.status_at_optimum(&phi), Some((set, r))),
                            };
                            return finish(
                                status,
                                phi,
                                current,
                                Some(grad),
                                hessian,
                                trace,
                                iterations,
                            );
                        }
                        let close = last_singular.as_ref().is_some_and(|prev| {
                            set.iter().all(|&j| {
                                let k = self.step_of(&phi, j, self.hessian_fraction(j));
                                (at(prev, j) - at(&phi, j)).abs() <= k
                            })
                        });
                        if close {
                            return finish(
                                Status::Singular,
                                phi,
                                current,
                                Some(grad),
                                None,
                                trace,
                                iterations,
                            );
                        }
                        last_singular = Some(phi.clone());
                        d = vec![0.0; p];
                        for (a, &j) in set.iter().enumerate() {
                            let rjj = r.at(a, a).abs();
                            let scale = if rjj.is_finite() && rjj > 0.0 {
                                1.0 / rjj
                            } else {
                                1.0
                            };
                            put(&mut d, j, -scale * at(&grad.total, j));
                        }
                        steepest = true;
                    }
                }
                confirmed = Some((set.clone(), r));
                fresh = true;
            }
            let (new_phi, mut new_eval, nu, halvings) = match self.search(&phi, &current, &d) {
                Search::Accepted {
                    phi,
                    evaluation,
                    nu,
                    halvings,
                } => (phi, evaluation, nu, halvings),
                Search::Failed {
                    all_inner,
                    all_non_finite,
                } => {
                    if !fresh {
                        // A stale BFGS matrix: rebuild it from R at this point and try again.
                        if let Ok(r) = self.hessian(&phi, &set, &current.warm(self.q())) {
                            match spd_inverse(&r) {
                                Some(r_inv) => install_inverse(&mut h, &set, &r_inv),
                                None => install_diagonal(&mut h, &set, &r),
                            }
                        }
                        fresh = true;
                        continue;
                    }
                    if !steepest && !scaled {
                        // A fresh matrix R⁻¹ whose step does not lower the OFV within the halvings:
                        // the steepest descent scaled by 1/|diag R|, the fallback POP-EST-03 gives
                        // for an R that is not positive definite (decision taken meanwhile,
                        // 2026-11-08, reversible). Measured (T-154): at the two-stage start
                        // of replicates 46 and 97 of the sealed design `accurate`, R is positive
                        // definite but its Newton step moves ln ω by up to 13 and ξ_A by 2.0 from
                        // 6.25e-4, and at ν = 2⁻¹⁰ the OFV is still 1.8 above the start.
                        if let Ok(r) = self.hessian(&phi, &set, &current.warm(self.q())) {
                            install_diagonal(&mut h, &set, &r);
                            scaled = true;
                            continue;
                        }
                    }
                    let status = if steepest {
                        Status::Singular
                    } else if all_inner {
                        Status::InnerFailed
                    } else if all_non_finite {
                        Status::NonFinite
                    } else {
                        Status::NoDecrease
                    };
                    return finish(
                        status,
                        phi,
                        current,
                        Some(grad),
                        confirmed,
                        trace,
                        iterations,
                    );
                }
            };
            self.setup
                .refresh_obs_hess(&self.layout.params(&new_phi), &mut new_eval);
            let new_grad = match self.gradient(&new_phi, &new_eval) {
                Ok(g) => g,
                Err(f) => {
                    iterations += 1;
                    trace.push(self.row(
                        iterations,
                        &new_eval,
                        &new_phi,
                        Some(nu),
                        halvings,
                        Some(decrement),
                    ));
                    return finish(
                        Status::of_failure(&f),
                        new_phi,
                        new_eval,
                        None,
                        None,
                        trace,
                        iterations,
                    );
                }
            };
            // The pair (s, y) on the free set of the step only: a coordinate held on its bound does
            // not move, and the change of its gradient (1e3 on the additive ξ held at 0 of replicate
            // 3 of the sealed design `accurate`) would otherwise enter yᵀHy and inflate H along s.
            let s: Vec<f64> = new_phi.iter().zip(&phi).map(|(a, b)| a - b).collect();
            let y: Vec<f64> = (0..p)
                .map(|j| {
                    if set.contains(&j) {
                        at(&new_grad.total, j) - at(&grad.total, j)
                    } else {
                        0.0
                    }
                })
                .collect();
            bfgs_update(&mut h, &s, &y);
            iterations += 1;
            trace.push(self.row(
                iterations,
                &new_eval,
                &new_phi,
                Some(nu),
                halvings,
                Some(decrement),
            ));
            phi = new_phi;
            current = new_eval;
            grad = new_grad;
            fresh = false;
            scaled = false;
        }
    }
}

/// The indices 0..n of a set of n coordinates (a matrix restricted to the set is indexed locally).
fn set_local(set: &[usize]) -> Vec<usize> {
    (0..set.len()).collect()
}

/// A vector over the set, carried to the full length (zero elsewhere); the caller gathers the
/// gradient on the set first and calls [`direction`] on the local indices.
fn scatter(local: &[f64], set: &[usize], p: usize) -> Vec<f64> {
    let mut out = vec![0.0; p];
    for (a, &j) in set.iter().enumerate() {
        put(&mut out, j, at(local, a));
    }
    out
}

/// H₀ from R₀ on the set: R₀⁻¹ when positive definite, else the inverse of |diag R₀|.
fn install(h: &mut Mat, set: &[usize], r: &Mat) {
    match spd_inverse(r) {
        Some(inv) => install_inverse(h, set, &inv),
        None => install_diagonal(h, set, r),
    }
}

/// H_FF = R⁻¹ on the set, the cross terms with the other coordinates set to 0.
fn install_inverse(h: &mut Mat, set: &[usize], r_inv: &Mat) {
    let p = h.rows();
    for &a in set {
        for b in 0..p {
            h.set(a, b, 0.0);
            h.set(b, a, 0.0);
        }
    }
    for (x, &a) in set.iter().enumerate() {
        for (y, &b) in set.iter().enumerate() {
            h.set(a, b, r_inv.at(x, y));
        }
    }
}

fn install_diagonal(h: &mut Mat, set: &[usize], r: &Mat) {
    let p = h.rows();
    for &a in set {
        for b in 0..p {
            h.set(a, b, 0.0);
            h.set(b, a, 0.0);
        }
    }
    for (x, &a) in set.iter().enumerate() {
        let d = r.at(x, x).abs();
        h.set(
            a,
            a,
            if d.is_finite() && d > 0.0 {
                1.0 / d
            } else {
                1.0
            },
        );
    }
}

/// The BFGS update of the inverse Hessian, H ← (I − ρ·s·yᵀ)·H·(I − ρ·y·sᵀ) + ρ·s·sᵀ with
/// ρ = 1/(yᵀs), made only when yᵀs > 0 (which keeps H positive definite).
fn bfgs_update(h: &mut Mat, s: &[f64], y: &[f64]) {
    let p = s.len();
    let ys: f64 = s.iter().zip(y).map(|(a, b)| a * b).sum();
    if !(ys > 0.0 && ys.is_finite()) {
        return;
    }
    let rho = 1.0 / ys;
    let hy: Vec<f64> = (0..p)
        .map(|i| (0..p).map(|k| h.at(i, k) * at(y, k)).sum())
        .collect();
    let yhy: f64 = y.iter().zip(&hy).map(|(a, b)| a * b).sum();
    let mut next = h.clone();
    for i in 0..p {
        for j in 0..p {
            let v = h.at(i, j) - rho * (at(s, i) * at(&hy, j) + at(&hy, i) * at(s, j))
                + (rho * rho * yhy + rho) * at(s, i) * at(s, j);
            next.set(i, j, v);
        }
    }
    if (0..p).all(|i| (0..p).all(|j| next.at(i, j).is_finite())) {
        *h = next;
    }
}

/// (−3f₀ + 4f₁ − f₂)/(2h) per subject, with f₁ at φ + h and f₂ at φ + 2h (h < 0 for a backward
/// stencil).
fn one_sided(base: &Evaluation, near: &Evaluation, far: &Evaluation, h: f64) -> Vec<f64> {
    base.subjects
        .iter()
        .zip(&near.subjects)
        .zip(&far.subjects)
        .map(|((f0, f1), f2)| (-3.0 * f0.core + 4.0 * f1.core - f2.core) / (2.0 * h))
        .collect()
}

/// The coordinates λ_k = ln L_kk with L_kk under [`OMEGA_COLLAPSE_RATIO`] times its start.
pub(crate) fn collapsed_coords(layout: &Layout, start: &Params, phi: &[f64]) -> Vec<usize> {
    let start_phi = layout.phi(start);
    let limit = caladrius_math::log(OMEGA_COLLAPSE_RATIO);
    (0..phi.len())
        .filter(|&j| {
            matches!(layout.coords.get(j), Some(Coord::OmegaLog(_)))
                && at(phi, j) - at(&start_phi, j) < limit
        })
        .collect()
}

/// The coordinates of [`collapsed_coords`] whose curvature in `r` (over `set`) has vanished below
/// [`COLLAPSE_CURVATURE`]: variances at 0, conditioned on in the covariance (POP-COV-03).
pub(crate) fn held_variances_for(
    layout: &Layout,
    start: &Params,
    phi: &[f64],
    set: &[usize],
    r: &Mat,
) -> Vec<usize> {
    let low = collapsed_coords(layout, start, phi);
    set.iter()
        .enumerate()
        .filter(|&(a, j)| low.contains(j) && r.at(a, a).abs() < COLLAPSE_CURVATURE)
        .map(|(_, &j)| j)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_square_is_added_to_a_singular_factor() {
        // The second diagonal entry is an overshoot: its square is 0.
        let mut l = Mat::zeros(3, 3);
        for (i, j, x) in [
            (0, 0, 2.0),
            (1, 0, -0.5),
            (1, 1, 1e-200),
            (2, 0, 0.3),
            (2, 1, 0.7),
            (2, 2, 0.1),
        ] {
            l.set(i, j, x);
        }
        for x in [[0.4, -1.5, 2.0], [0.0, 1e-3, 0.0], [0.0, 0.0, 0.0]] {
            let new = add_square(&l, &x);
            for i in 0..3 {
                assert!(new.at(i, i) > 0.0);
                for j in 0..=i {
                    let product = |m: &Mat| (0..=j).map(|k| m.at(i, k) * m.at(j, k)).sum::<f64>();
                    let expected = product(&l) + x[i] * x[j];
                    assert!((product(&new) - expected).abs() < 1e-14, "{i} {j}: {new:?}");
                }
            }
        }
    }
}
