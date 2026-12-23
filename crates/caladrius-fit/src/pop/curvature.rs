//! R for the covariance step (POP-COV-02), apart from the confirmation Hessian of the stop.
//!
//! The confirmation Hessian of [`Problem::hessian`] decides when the fit stops (POP-EST-03) and is
//! left as it is. On an error parameter its step, a fraction [`super::outer::H_HESSIAN_XI`] of
//! |ξ|, is small when ξ is small, and the rounding of the OFV divided by k² then reaches the
//! curvature: on replicate 1 of the sealed design `limits` (ξ_A = 3.6e-4), R_AA moves by 1.3e-3
//! relative when only the starts of the inner problems change, and the standard errors with it
//! (Q-033). The covariance therefore recomputes every entry of R in the row or the column of an
//! error parameter with a step [`H_COVARIANCE_XI`] a hundred times larger on ξ, and extrapolates
//! (Richardson): each entry is differenced with the steps k and 2k, and (4·D(k) − D(2k))/3 cancels
//! the k² term of the truncation. The entries between typical values and elements of Ω are those
//! of the confirmation Hessian, bit for bit.

use crate::linalg::Mat;

use super::outer::{H_HESSIAN, Problem};
use super::phi::{Part, at};

/// The step of the covariance R on an error parameter, as a fraction of |ξ| with no floor (unlike
/// `outer::XI_STEP_FLOOR`, which would make the stencil a large part of a ξ below 1e-6 and the
/// covariance depend on the units of the data), at the first level of the extrapolation (the second is twice it); a
/// typical value or an element of Ω in the same entry keeps the step of [`H_HESSIAN`]. OP-11, waits
/// for Q-026. Measured (the ignored test `pop::measure::measure_the_covariance_steps`, at the end of
/// the fits of replicates 1 and 2 of the sealed designs `limits` and `accurate`): on `limits` 1
/// (ξ_A = 3.6e-4, ξ_B = 3.0e-2) the plain second difference in ξ_A is 83003.81, 83002.98, 83002.90
/// and 83002.87 at fractions 1e-1, 3e-2, 1e-2 and 3e-3 of ξ_A, and 82892.65 at the 1e-4 of the
/// confirmation: its truncation is about 92·fraction² and its noise 84·(1e-4/fraction)², so at
/// 1e-2 the noise is near 1e-7 relative; in ξ_B the truncation is about 6.2e4·fraction² (1.2e-4
/// relative at 1e-2) with a fourth-order term near 5e4·fraction⁴, which the extrapolation leaves at
/// about 4e-8. With 1e-2 the standard errors over φ of `r` and of the sandwich move by at most
/// 2.0e-7 and 4.0e-7 (`limits` 1), 2.1e-8 and 4.2e-8 (`accurate` 1) and 3.8e-9 and 7.5e-9
/// (`accurate` 2) between warm, cold and shifted inner starts, where the confirmation Hessian gave
/// 1.4e-3 and 2.9e-3, 1.7e-4 and 3.4e-4, 3.6e-5 and 7.2e-5. Against a reference extrapolated twice
/// from three levels, the ξ entries are within 6.7e-8 on the exact cases `fit_q1_h38`,
/// `fit_q2_diag` and `fit_q2_block` (the confirmation: 1.5e-7 to 3.9e-7). 3e-3 and 5e-3 give two
/// to five times the noise; 3e-2 leaves a fourth-order error of 5e-6 to 8e-6 on the ξ entries.
/// End to end, on the 24 fits of replicates 1 to 12 of both sealed designs, against an engine whose
/// only change is the start of the inner problems at the points of the gradient and of the line
/// search (a predicted mode, Q-033; same statuses and iterations, estimates within 8.8e-7): the
/// standard errors differed by up to 1.15e-3 (`r`) and 2.3e-3 (sandwich) with the confirmation
/// Hessian, and by at most 7.4e-7 and 8.5e-7 with this R, the size of the change of the estimates.
/// The step has no floor: a step floored at 1e-2·1e-6, like the steps of the stop, spanned 40 % to
/// 100 % of ξ_A ≈ 2.5e-8 and 4.8e-9 (Theoph with doses and concentrations multiplied by 3e-4 and
/// 1e-4) and moved its RSE by up to 36 %. With the relative step, the RSE of Theoph (additive and
/// combined error) at those scales and at 1e-3 are within 3.4e-7 of the unscaled fit (7.1e-6 at
/// 1e-4, where the fit itself is 6.3e-4 off with the confirmation Hessian), and the unit test
/// `the_covariance_r_does_not_depend_on_the_units_of_a_small_error_parameter` holds the SE of
/// `limits` 1 at ξ_A = 3.6e-8 and 3.3e-7 within 2.4e-7 of those at 3.6e-4. Measured range of ξ:
/// 4.8e-9 to 1.1 on the variance scale.
pub(crate) const H_COVARIANCE_XI: f64 = 1e-2;

impl Problem<'_> {
    /// R over `set` at `phi` for the covariance. `plain` is the confirmation Hessian over the same
    /// `set` at the same `phi` from the same `warm` modes ([`Problem::hessian`]): its entries
    /// between typical values and elements of Ω are kept, and an entry of an error parameter keeps
    /// its value in `plain` where the stencil of 2k leaves the bounds or an evaluation of the
    /// stencil fails, so that the covariance never has fewer entries than `plain`.
    pub fn covariance_hessian(
        &self,
        phi: &[f64],
        set: &[usize],
        warm: &[Vec<f64>],
        plain: &Mat,
    ) -> Mat {
        self.extrapolated_hessian(phi, set, warm, plain, H_COVARIANCE_XI)
    }

    /// [`Problem::covariance_hessian`] with the fraction on ξ as an argument (for the
    /// measurements).
    pub(crate) fn extrapolated_hessian(
        &self,
        phi: &[f64],
        set: &[usize],
        warm: &[Vec<f64>],
        plain: &Mat,
        xi_fraction: f64,
    ) -> Mat {
        let n = set.len();
        let mut r = plain.clone();
        if plain.rows() != n || plain.cols() != n {
            return r;
        }
        let centre = self.hessian_centre(phi, set);
        // The first step of each coordinate, and whether it is an error parameter.
        let levels: Vec<(f64, bool)> = set
            .iter()
            .map(|&j| match self.layout.coords.get(j).map(|c| c.part()) {
                // Purely relative to the point the differences are taken around (the centre,
                // which `hessian_centre` moves up to 1e-10 for a ξ just above 0), with no floor:
                // the stencil of 2k is then 2·xi_fraction of it whatever the units (golden rule
                // 5). A ξ at 0 gives k = 0 and keeps `plain`.
                Some(Part::Xi) if at(phi, j) == 0.0 => (0.0, true),
                Some(Part::Xi) => (xi_fraction * at(&centre, j).abs(), true),
                _ => (self.step_of(phi, j, H_HESSIAN), false),
            })
            .collect();
        if !levels.iter().any(|&(_, xi)| xi) {
            return r;
        }
        // Whether the stencil of 2k fits inside the bounds around the centre.
        let fits: Vec<bool> = set
            .iter()
            .zip(&levels)
            .map(|(&j, &(k, _))| {
                let x = at(&centre, j);
                k > 0.0
                    && x - 2.0 * k >= at(&self.layout.lower, j)
                    && x + 2.0 * k <= at(&self.layout.upper, j)
            })
            .collect();
        if !levels.iter().zip(&fits).any(|(&(_, xi), &fit)| xi && fit) {
            return r;
        }
        let mut e0 = {
            #[cfg(test)]
            if tests::refused(&centre) {
                return r;
            }
            let Ok(e) = self.eval(&centre, warm) else {
                return r;
            };
            e
        };
        let f0 = e0.core;
        if !f0.is_finite() {
            return r;
        }
        self.setup
            .refresh_obs_hess(&self.layout.params(&centre), &mut e0);
        let chols = e0.obs_hess_chols();
        let f = |x: &[f64]| -> Option<f64> {
            #[cfg(test)]
            if tests::refused(x) {
                return None;
            }
            self.eval_with_chols(x, warm, &chols)
                .ok()
                .map(|e| e.core)
                .filter(|v| v.is_finite())
        };
        let second = |j: usize, k: f64| -> Option<f64> {
            let fp = f(&Self::moved(&centre, j, k))?;
            let fm = f(&Self::moved(&centre, j, -k))?;
            Some((fp - 2.0 * f0 + fm) / (k * k))
        };
        let cross = |ja: usize, ka: f64, jb: usize, kb: f64| -> Option<f64> {
            let corner = |sa: f64, sb: f64| {
                f(&Self::moved(
                    &Self::moved(&centre, ja, sa * ka),
                    jb,
                    sb * kb,
                ))
            };
            let fpp = corner(1.0, 1.0)?;
            let fpm = corner(1.0, -1.0)?;
            let fmp = corner(-1.0, 1.0)?;
            let fmm = corner(-1.0, -1.0)?;
            Some((fpp - fpm - fmp + fmm) / (4.0 * ka * kb))
        };
        let coords: Vec<(usize, f64, bool, bool)> = set
            .iter()
            .zip(levels.iter().zip(&fits))
            .map(|(&j, (&(k, xi), &fits))| (j, k, xi, fits))
            .collect();
        for (a, &(ja, ka, xi_a, fits_a)) in coords.iter().enumerate() {
            for (b, &(jb, kb, xi_b, fits_b)) in coords.iter().enumerate().take(a + 1) {
                if !(xi_a || xi_b) || !(fits_a && fits_b) {
                    continue;
                }
                let (near, far) = if a == b {
                    (second(ja, ka), second(ja, 2.0 * ka))
                } else {
                    (cross(ja, ka, jb, kb), cross(ja, 2.0 * ka, jb, 2.0 * kb))
                };
                if let (Some(near), Some(far)) = (near, far) {
                    let value = (4.0 * near - far) / 3.0;
                    if value.is_finite() {
                        r.set(a, b, value);
                        r.set(b, a, value);
                    }
                }
            }
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use caladrius_testkit::{Tolerance, load_pop_sealed};

    use super::super::evaluation::Settings;
    use super::super::outer::{Problem, spd_inverse};
    use super::super::phi::Part;
    use super::super::{Setup, inner};
    use super::H_COVARIANCE_XI;
    use crate::linalg::Mat;

    thread_local! {
        /// Test only: (j, t), every point with φ_j > t is refused by the stencil of
        /// [`Problem::extrapolated_hessian`], as if its evaluation had failed.
        static REFUSE_ABOVE: Cell<Option<(usize, f64)>> = const { Cell::new(None) };
    }

    pub(super) fn refused(x: &[f64]) -> bool {
        REFUSE_ABOVE
            .with(Cell::get)
            .is_some_and(|(j, t)| x.get(j).is_some_and(|v| *v > t))
    }

    /// φ̂ of the fit of replicate 1 of the sealed design `limits` (`measure_the_covariance_steps`):
    /// ln cl, ka, ln v, ln L₁₁, ln L₂₂, ξ_A = a², ξ_B = b².
    const LIMITS_1: [f64; 7] = [
        1.9132445720477613,
        1.2576109024368585,
        3.889206722883482,
        -1.53622740259133,
        -1.138556128325454,
        0.00036459859064301854,
        0.029744288744219822,
    ];

    fn limits_1() -> Setup {
        let sealed = load_pop_sealed("limits").unwrap();
        Setup::new(&super::super::measure::sealed_request(&sealed, 1)).unwrap()
    }

    fn settings() -> Settings<'static> {
        Settings {
            eps: inner::EPS_IN,
            keep: false,
            fail_inner: &|_| false,
        }
    }

    #[test]
    fn the_covariance_r_of_a_small_error_parameter_does_not_depend_on_the_inner_starts() {
        let setup = limits_1();
        let layout = setup.layout();
        let problem = Problem {
            setup: &setup,
            layout: &layout,
        };
        let q = setup.random_effects.len();
        assert_eq!(layout.coords[5].part(), Part::Xi);
        let phi = LIMITS_1.to_vec();
        let warm = setup
            .evaluate_params(&layout.params(&phi), &[], settings())
            .unwrap()
            .warm(q);
        let shifted: Vec<Vec<f64>> = warm
            .iter()
            .map(|e| e.iter().map(|x| x + 1e-3).collect())
            .collect();
        // ln cl, ξ_A and ξ_B: the entries of the covariance R that involve an error parameter.
        let set = [0, 5, 6];
        let plain_warm = problem.hessian(&phi, &set, &warm).unwrap();
        let plain_shifted = problem.hessian(&phi, &set, &shifted).unwrap();
        let warm_r = problem.covariance_hessian(&phi, &set, &warm, &plain_warm);
        let shifted_r = problem.covariance_hessian(&phi, &set, &shifted, &plain_shifted);
        // An entry without an error parameter is the confirmation Hessian's, bit for bit.
        assert_eq!(warm_r.at(0, 0).to_bits(), plain_warm.at(0, 0).to_bits());
        // A reference for R_AA, written apart: second differences at 2e-2, 4e-2 and 8e-2 of ξ_A,
        // extrapolated twice (the plain truncation of R_AA is 92·fraction², the noise 84 at 1e-4,
        // so the noise falls to 2e-3 and the truncation left is of order fraction⁶).
        let f = |x: &[f64]| problem.eval(x, &warm).unwrap().core;
        let f0 = f(&phi);
        let d = |k: f64| {
            let mut x = phi.clone();
            x[5] += k;
            let fp = f(&x);
            x[5] = phi[5] - k;
            (fp - 2.0 * f0 + f(&x)) / (k * k)
        };
        let k = 2e-2 * phi[5];
        let (d1, d2, d4) = (d(k), d(2.0 * k), d(4.0 * k));
        let reference = (16.0 * (4.0 * d1 - d2) / 3.0 - (4.0 * d2 - d4) / 3.0) / 15.0;
        let se = |r: &Mat| -> Vec<f64> {
            let inv = spd_inverse(r).unwrap();
            (0..3).map(|i| (2.0 * inv.at(i, i)).sqrt()).collect()
        };
        let tol = Tolerance::POP_SE;
        for (i, (a, b)) in se(&warm_r).into_iter().zip(se(&shifted_r)).enumerate() {
            assert!(
                tol.accepts(b, a),
                "SE {i} moves with the inner starts: {a:e} and {b:e}, {tol}"
            );
        }
        for r in [&warm_r, &shifted_r] {
            assert!(
                tol.accepts(r.at(1, 1), reference),
                "R_AA {:e} against the reference {reference:e}, {tol}",
                r.at(1, 1)
            );
        }
        // Two entries off the diagonal, ξ_A with ln cl and ξ_A with ξ_B, against references
        // extrapolated twice from the four-point formula at 1, 2 and 4 times (2e-3 of
        // max(|φ|, 1), 5e-3 of |ξ|), on the scale of the curvature √(R_aa·R_bb).
        let step = |j: usize| {
            if layout.coords[j].part() == Part::Xi {
                5e-3 * phi[j].abs()
            } else {
                2e-3 * phi[j].abs().max(1.0)
            }
        };
        let cross = |ja: usize, jb: usize, m: f64| {
            let (ka, kb) = (m * step(ja), m * step(jb));
            let corner = |sa: f64, sb: f64| {
                let mut x = phi.clone();
                x[ja] += sa * ka;
                x[jb] += sb * kb;
                f(&x)
            };
            (corner(1.0, 1.0) - corner(1.0, -1.0) - corner(-1.0, 1.0) + corner(-1.0, -1.0))
                / (4.0 * ka * kb)
        };
        for (a, b) in [(1, 0), (2, 1)] {
            let (ja, jb) = (set[a], set[b]);
            let (d1, d2, d4) = (cross(ja, jb, 1.0), cross(ja, jb, 2.0), cross(ja, jb, 4.0));
            let expected = (16.0 * (4.0 * d1 - d2) / 3.0 - (4.0 * d2 - d4) / 3.0) / 15.0;
            let scale = (warm_r.at(a, a) * warm_r.at(b, b)).sqrt();
            for r in [&warm_r, &shifted_r] {
                let error = (r.at(a, b) - expected).abs() / scale;
                println!(
                    "R[{a}][{b}] {:e} against {expected:e}: {error:.2e}",
                    r.at(a, b)
                );
                assert!(
                    tol.accepts(r.at(a, b), expected),
                    "R[{a}][{b}] {:e} against the reference {expected:e}, {tol}",
                    r.at(a, b)
                );
            }
        }
        println!(
            "R_AA: reference {reference}, covariance {} and {}, confirmation {} and {}",
            warm_r.at(1, 1),
            shifted_r.at(1, 1),
            plain_warm.at(1, 1),
            plain_shifted.at(1, 1)
        );
    }

    /// Replicate 1 of `limits` with every dose and concentration multiplied by `c`: the model is
    /// linear in the dose, so φ̂ is the same with ξ_A (the additive variance) multiplied by c².
    fn limits_1_scaled(c: f64) -> (Setup, Vec<f64>) {
        let sealed = load_pop_sealed("limits").unwrap();
        let mut request = super::super::measure::sealed_request(&sealed, 1);
        for s in request.subjects.iter_mut().flatten() {
            s.dose *= c;
            for y in s.y.iter_mut().flatten() {
                *y *= c;
            }
        }
        let mut phi = LIMITS_1.to_vec();
        phi[5] *= c * c;
        (Setup::new(&request).unwrap(), phi)
    }

    /// SE of `r` over ln cl, ξ_A and ξ_B, the one of ξ_A relative to ξ_A (free of the units).
    fn scaled_errors(c: f64) -> Vec<f64> {
        let (setup, phi) = limits_1_scaled(c);
        let layout = setup.layout();
        let problem = Problem {
            setup: &setup,
            layout: &layout,
        };
        let q = setup.random_effects.len();
        let warm = setup
            .evaluate_params(&layout.params(&phi), &[], settings())
            .unwrap()
            .warm(q);
        let set = [0, 5, 6];
        let plain = problem.hessian(&phi, &set, &warm).unwrap();
        let r = problem.covariance_hessian(&phi, &set, &warm, &plain);
        let inv = spd_inverse(&r).unwrap();
        let mut se: Vec<f64> = (0..3).map(|i| (2.0 * inv.at(i, i)).sqrt()).collect();
        se[1] /= phi[5];
        se
    }

    #[test]
    fn the_covariance_r_does_not_depend_on_the_units_of_a_small_error_parameter() {
        // ξ_A = 3.6e-4 at c = 1 becomes 3.6e-8 and 3.3e-7, below the floor 1e-6 of the steps of
        // the stop: a step floored there would span 55 % and 6 % of ξ_A.
        let reference = scaled_errors(1.0);
        let tol = Tolerance::POP_SE;
        for c in [1e-2, 3e-2] {
            for (i, (a, b)) in reference.iter().zip(scaled_errors(c)).enumerate() {
                println!("c = {c:e}, SE {i}: {a:e} and {b:e}");
                assert!(
                    tol.accepts(b, *a),
                    "c = {c:e}, SE {i}: {b:e} against {a:e}, {tol}"
                );
            }
        }
    }

    /// The linear model of `pop::tests` (additive error), its start, and a matrix of sentinels in
    /// place of the confirmation Hessian.
    fn linear_with_sentinels() -> (Setup, Vec<f64>, Mat) {
        let setup = Setup::new(&super::super::tests::linear_request()).unwrap();
        let phi = setup.layout().phi(&setup.start);
        let n = phi.len();
        let mut sentinels = Mat::zeros(n, n);
        for a in 0..n {
            for b in 0..n {
                sentinels.set(a, b, (10 * a + b) as f64 + 0.5);
            }
        }
        (setup, phi, sentinels)
    }

    #[test]
    fn only_the_entries_of_an_error_parameter_are_recomputed() {
        let (setup, phi, sentinels) = linear_with_sentinels();
        let layout = setup.layout();
        let problem = Problem {
            setup: &setup,
            layout: &layout,
        };
        let set: Vec<usize> = (0..phi.len()).collect();
        let xi = layout
            .coords
            .iter()
            .position(|c| c.part() == Part::Xi)
            .unwrap();
        let r = problem.covariance_hessian(&phi, &set, &[], &sentinels);
        for a in 0..phi.len() {
            for b in 0..phi.len() {
                let kept = r.at(a, b).to_bits() == sentinels.at(a, b).to_bits();
                assert_eq!(kept, a != xi && b != xi, "entry ({a}, {b}): {}", r.at(a, b));
            }
        }
    }

    #[test]
    fn an_error_parameter_at_zero_keeps_the_confirmation_entries() {
        // ξ = 0 gives a step of 0: the row and the column of ξ stay those given.
        let (setup, mut phi, sentinels) = linear_with_sentinels();
        let layout = setup.layout();
        let problem = Problem {
            setup: &setup,
            layout: &layout,
        };
        let xi = layout
            .coords
            .iter()
            .position(|c| c.part() == Part::Xi)
            .unwrap();
        phi[xi] = 0.0;
        let set: Vec<usize> = (0..phi.len()).collect();
        let r = problem.covariance_hessian(&phi, &set, &[], &sentinels);
        for a in 0..phi.len() {
            for b in 0..phi.len() {
                assert_eq!(r.at(a, b).to_bits(), sentinels.at(a, b).to_bits());
            }
        }
    }

    #[test]
    fn an_error_parameter_just_above_zero_is_differenced_around_the_centre() {
        // ξ = 1e-12: the centre of the confirmation Hessian is moved up to 1e-10 (its step), so
        // the step of the extrapolation is 1e-2 of 1e-10, not of 1e-12.
        let (setup, mut phi, sentinels) = linear_with_sentinels();
        let layout = setup.layout();
        let problem = Problem {
            setup: &setup,
            layout: &layout,
        };
        let xi = layout
            .coords
            .iter()
            .position(|c| c.part() == Part::Xi)
            .unwrap();
        phi[xi] = 1e-12;
        let set: Vec<usize> = (0..phi.len()).collect();
        let r = problem.covariance_hessian(&phi, &set, &[], &sentinels);
        let centre = problem.hessian_centre(&phi, &set);
        assert_eq!(centre[xi], 1e-10);
        // The extrapolation at the centre with k = 1e-2 of it, written apart: bit-identical with
        // the same Chord-Newton factors from `centre`, and within 1e-10 relative of the plain
        // non-Chord evaluation (an OFV of order 1e9, far from any fitted ξ, amplifies 1-ulp mode
        // rounding by 1/k² = 1e24). A step taken from ξ itself (1e-14) would difference far below
        // the noise of this point: there the plain second difference is 1.822e29 at 1e-2 of the
        // centre, 1.835e29 at 5e-3, 1.728e29 at 2e-3 and 2.264e29 at 1e-3.
        let mut e0 = problem.eval(&centre, &[]).unwrap();
        let f0 = e0.core;
        setup.refresh_obs_hess(&layout.params(&centre), &mut e0);
        let chols = e0.obs_hess_chols();
        let richardson = |eval_fn: &dyn Fn(&[f64]) -> f64| {
            let d = |k: f64| {
                let mut x = centre.clone();
                x[xi] += k;
                let fp = eval_fn(&x);
                x[xi] = centre[xi] - k;
                (fp - 2.0 * f0 + eval_fn(&x)) / (k * k)
            };
            let k = H_COVARIANCE_XI * centre[xi];
            (4.0 * d(k) - d(2.0 * k)) / 3.0
        };
        let expected_chord = richardson(&|x| problem.eval_with_chols(x, &[], &chols).unwrap().core);
        let expected_plain = richardson(&|x| problem.eval(x, &[]).unwrap().core);
        assert!(r.at(xi, xi) > 0.0, "R_ξξ {:e}", r.at(xi, xi));
        assert_eq!(r.at(xi, xi).to_bits(), expected_chord.to_bits());
        assert!(
            (r.at(xi, xi) - expected_plain).abs() <= 1e-10 * expected_plain.abs(),
            "R_ξξ {:e} vs plain {:e}",
            r.at(xi, xi),
            expected_plain
        );
    }

    #[test]
    fn an_entry_whose_far_stencil_fails_keeps_the_confirmation_value() {
        let (setup, phi, sentinels) = linear_with_sentinels();
        let layout = setup.layout();
        let problem = Problem {
            setup: &setup,
            layout: &layout,
        };
        let xi = layout
            .coords
            .iter()
            .position(|c| c.part() == Part::Xi)
            .unwrap();
        let set: Vec<usize> = (0..phi.len()).collect();
        // Every point beyond ξ·(1 + 1.5e-2) fails: the points at +k are kept, those at +2k are
        // refused, so no entry of ξ can be extrapolated.
        REFUSE_ABOVE.with(|c| c.set(Some((xi, phi[xi] * (1.0 + 1.5e-2)))));
        let r = problem.covariance_hessian(&phi, &set, &[], &sentinels);
        REFUSE_ABOVE.with(|c| c.set(None));
        for a in 0..phi.len() {
            for b in 0..phi.len() {
                assert_eq!(r.at(a, b).to_bits(), sentinels.at(a, b).to_bits());
            }
        }
        // Beyond +2k nothing is refused and the entries of ξ are recomputed.
        REFUSE_ABOVE.with(|c| c.set(Some((xi, phi[xi] * (1.0 + 2.5e-2)))));
        let r = problem.covariance_hessian(&phi, &set, &[], &sentinels);
        REFUSE_ABOVE.with(|c| c.set(None));
        assert_ne!(r.at(xi, xi).to_bits(), sentinels.at(xi, xi).to_bits());
    }

    #[test]
    fn a_confirmation_hessian_of_another_size_is_returned_as_it_is() {
        let (setup, phi, sentinels) = linear_with_sentinels();
        let layout = setup.layout();
        let problem = Problem {
            setup: &setup,
            layout: &layout,
        };
        let r = problem.covariance_hessian(&phi, &[0, 1], &[], &sentinels);
        assert_eq!(r.rows(), sentinels.rows());
        assert_eq!(r.at(1, 1).to_bits(), sentinels.at(1, 1).to_bits());
    }
}
