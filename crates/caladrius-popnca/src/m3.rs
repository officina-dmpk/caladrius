//! M3 left-censoring likelihood statistics: `log Phi(z)`, inverse Mills ratio
//! `phi(z) / Phi(z)`, and negative second derivative `-(log Phi)''(z)` over all of `R`.
//!
//! Matches `piste14_popnca_core.py::m3_norm_stats_scalar` branch by branch using `caladrius_math`.

use core::f64::consts::{PI, SQRT_2};

/// `0.5 * ln(2 * pi)`, matching `LOG_SQRT_2PI` in `piste14_popnca_core.py`.
fn log_sqrt_2pi() -> f64 {
    0.5 * caladrius_math::log(2.0 * PI)
}

/// Laplace continued fraction `r(x)` such that `phi(-x)/Phi(-x) = x + r(x)` for `x > 0`.
fn mills_r_cf(x: f64) -> f64 {
    let mut r = 0.0;
    for k in (1..=50).rev() {
        r = (k as f64) / (x + r);
    }
    r
}

/// Evaluates `(log Phi(z), phi(z)/Phi(z), -(log Phi)''(z))` stably across `(-inf, +inf)`.
/// Returns `None` if `z` is non-finite.
pub(crate) fn norm_stats(z: f64) -> Option<(f64, f64, f64)> {
    if !z.is_finite() {
        return None;
    }
    let lsq2pi = log_sqrt_2pi();
    if z > 37.0 {
        let phi_c = 0.5 * caladrius_math::erfc(z / SQRT_2);
        return Some((-phi_c, 0.0, 0.0));
    }
    if z >= 0.0 {
        let phi_c = 0.5 * caladrius_math::erfc(z / SQRT_2);
        let log_p = caladrius_math::log1p(-phi_c);
        let p = 1.0 - phi_c;
        let imr = caladrius_math::exp(-0.5 * z * z - lsq2pi) / p;
        return Some((log_p, imr, imr * (imr + z)));
    }
    if z >= -8.0 {
        let p = 0.5 * caladrius_math::erfc(-z / SQRT_2);
        let log_p = caladrius_math::log(p);
        let imr = caladrius_math::exp(-0.5 * z * z - lsq2pi) / p;
        return Some((log_p, imr, imr * (imr + z)));
    }
    let x = -z;
    let r = mills_r_cf(x);
    let denom = x + r;
    let log_p = -0.5 * x * x - lsq2pi - caladrius_math::log(denom);
    Some((log_p, denom, denom * r))
}

#[cfg(test)]
mod tests {
    use super::*;
    use caladrius_testkit::Tolerance;

    #[test]
    fn m3_branches_and_finite_difference_derivative() {
        // Exact analytical values at z = 0
        let (lp0, m0, j0) = norm_stats(0.0).unwrap();
        let ln2 = caladrius_math::log(2.0);
        let sqrt_2_pi = caladrius_math::sqrt(2.0 / PI);
        let two_pi = 2.0 / PI;
        assert!(Tolerance::POPNCA_EXACT.accepts(lp0, -ln2));
        assert!(Tolerance::POPNCA_EXACT.accepts(m0, sqrt_2_pi));
        assert!(Tolerance::POPNCA_EXACT.accepts(j0, two_pi));

        // Branches z = -12, -8, 0, 37, 40: all finite, positive curvature in (-inf, 37], 0 above 37
        for z in [-12.0, -8.0, -1.5, 0.0, 5.0, 37.0, 40.0] {
            let (lp, m, j) = norm_stats(z).unwrap();
            assert!(lp.is_finite() && lp <= 0.0, "z={z}, lp={lp}");
            assert!(m.is_finite() && m >= 0.0, "z={z}, m={m}");
            assert!(
                j.is_finite() && (0.0..=1.0 + 1e-12).contains(&j),
                "z={z}, j={j}"
            );
            if z <= 37.0 {
                assert!(m > 0.0 && j > 0.0, "z={z}, m={m}, j={j}");
            } else {
                assert_eq!(m, 0.0);
                assert_eq!(j, 0.0);
            }
        }

        // Continuity across -8 boundary and finite-difference check of d/dz (-log Phi(z)) = -M(z),
        // d^2/dz^2 (-log Phi(z)) = J(z).
        let h = 1e-5;
        for z in [-12.0, -8.0, -3.5, 0.0, 2.5, 10.0] {
            let (lp_p, m_p, _) = norm_stats(z + h).unwrap();
            let (lp_m, m_m, _) = norm_stats(z - h).unwrap();
            let (_, m_c, j_c) = norm_stats(z).unwrap();
            let fd_m = (lp_p - lp_m) / (2.0 * h);
            let fd_j = -(m_p - m_m) / (2.0 * h);
            assert!(
                (fd_m - m_c).abs() < 1e-7 * (1.0 + m_c.abs()),
                "z={z}: fd_m={fd_m}, m_c={m_c}"
            );
            assert!(
                (fd_j - j_c).abs() < 1e-6 * (1.0 + j_c.abs()),
                "z={z}: fd_j={fd_j}, j_c={j_c}"
            );
        }

        assert!(norm_stats(f64::NAN).is_none());
        assert!(norm_stats(f64::INFINITY).is_none());
    }
}
