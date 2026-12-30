//! Deterministic pure-Rust PRNG (`splitmix64-box-muller-v1`) for SAEM MCMC and Importance
//! Sampling.
//!
//! Matches `crates/caladrius-popnca/src/rng.rs` bit-for-bit on `SplitMix64`, open-interval uniform
//! draws, and spare-buffered Box–Muller standard normal draws, using `caladrius_math` elementary
//! functions (`sqrt`, `log`, `cos`, `sin`) so streams are identical on Linux, Windows, macOS, and
//! `wasm32-unknown-unknown`.

use core::f64::consts::PI;

use crate::linalg::Mat;

/// Algorithm identifier recorded in `SaemDiagnostics::rng_spec`.
pub(crate) const RNG_SPEC: &str = "splitmix64-box-muller-v1";

/// Deterministic SplitMix64 generator coupled with a spare-buffered Box–Muller normal sampler.
#[derive(Debug, Clone)]
pub(crate) struct Rng {
    state: u64,
    spare: Option<f64>,
}

impl Rng {
    /// Creates a new generator seeded by `seed`.
    pub(crate) fn new(seed: u64) -> Self {
        Self {
            state: seed,
            spare: None,
        }
    }

    /// Advances the SplitMix64 state and returns the next 64-bit word.
    pub(crate) fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform double in `(0.0, 1.0]` (strictly positive so `caladrius_math::log` is always
    /// finite). Does not consume or clear the buffered Box–Muller spare.
    pub(crate) fn next_open01(&mut self) -> f64 {
        let hi = self.next_u64() >> 11;
        ((hi as f64) + 0.5) * (1.0 / 9_007_199_254_740_992.0)
    }

    /// Standard normal `N(0, 1)` variate via spare-buffered Box–Muller using `caladrius_math`.
    pub(crate) fn next_normal(&mut self) -> f64 {
        if let Some(z1) = self.spare.take() {
            return z1;
        }
        let u1 = self.next_open01();
        let u2 = self.next_open01();
        let r = caladrius_math::sqrt(-2.0 * caladrius_math::log(u1));
        let theta = 2.0 * PI * u2;
        let z0 = r * caladrius_math::cos(theta);
        let z1 = r * caladrius_math::sin(theta);
        self.spare = Some(z1);
        z0
    }

    /// Chi-square variate `chi^2(df)` for integer degrees of freedom `df`, computed as the
    /// left-to-right sum of `df` squared independent standard normals.
    pub(crate) fn next_chi2_int(&mut self, df: u32) -> f64 {
        let mut sum = 0.0;
        for _ in 0..df {
            let z = self.next_normal();
            sum += z * z;
        }
        sum
    }

    /// Multivariate Student-t variate `t_df(mean, scale_chol * scale_chol^T)`.
    ///
    /// Canonical draw order:
    /// 1. `q = mean.len()` independent standard normals `z` via [`Self::next_normal`].
    /// 2. `v = self.next_chi2_int(df)`.
    ///
    /// Only the lower triangle (`j <= i`) of `scale_chol` is read. Returns `mean` unchanged if
    /// `df == 0` or `v` is not finite and strictly positive.
    pub(crate) fn next_student_t_mv(
        &mut self,
        mean: &[f64],
        scale_chol: &Mat,
        df: u32,
    ) -> Vec<f64> {
        let q = mean.len();
        let mut z = Vec::with_capacity(q);
        for _ in 0..q {
            z.push(self.next_normal());
        }
        let v = self.next_chi2_int(df);
        if df == 0 || !(v > 0.0 && v.is_finite()) {
            return mean.to_vec();
        }
        let scale = caladrius_math::sqrt(f64::from(df) / v);
        let mut out = Vec::with_capacity(q);
        for (i, &mu_i) in mean.iter().enumerate() {
            let mut acc = 0.0;
            for (j, &z_j) in z.iter().enumerate().take(i + 1) {
                acc += scale_chol.at(i, j) * z_j;
            }
            out.push(mu_i + scale * acc);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pop::dense;

    #[test]
    fn splitmix64_and_open01_match_exact_reference_vectors() {
        let cases: [(u64, [u64; 4], [u64; 4]); 3] = [
            (
                0,
                [
                    0xe220_a839_7b1d_cdaf,
                    0x6e78_9e6a_a1b9_65f4,
                    0x06c4_5d18_8009_454f,
                    0xf88b_b8a8_724c_81ec,
                ],
                [
                    0x3fec_4415_072f_63ba,
                    0x3fdb_9e27_9aa8_6e59,
                    0x3f9b_1174_6200_2510,
                    0x3fef_1177_150e_4990,
                ],
            ),
            (
                12_345,
                [
                    0x2211_8258_a9d1_11a0,
                    0x346e_dce5_f713_f8ed,
                    0x1e9a_57bc_80e6_721d,
                    0x2d16_0e7e_5c3f_42ca,
                ],
                [
                    0x3fc1_08c1_2c54_e88a,
                    0x3fca_376e_72fb_89fe,
                    0x3fbe_9a57_bc80_e674,
                    0x3fc6_8b07_3f2e_1fa2,
                ],
            ),
            (
                123_456,
                [
                    0x39e6_5b81_7d65_92e9,
                    0x41f6_14e2_8788_bc09,
                    0x96ec_4ed4_9636_c4e5,
                    0xb921_2f34_3b30_5e3a,
                ],
                [
                    0x3fcc_f32d_c0be_b2ca,
                    0x3fd0_7d85_38a1_e22f,
                    0x3fe2_dd89_da92_c6d8,
                    0x3fe7_2425_e687_660c,
                ],
            ),
        ];
        assert_eq!(RNG_SPEC, "splitmix64-box-muller-v1");
        for (seed, want_u64, want_open_bits) in cases {
            let mut r_u64 = Rng::new(seed);
            for (k, &expected) in want_u64.iter().enumerate() {
                assert_eq!(r_u64.next_u64(), expected, "seed={seed} u64 draw {k}");
            }
            let mut r_open = Rng::new(seed);
            for (k, &expected_bits) in want_open_bits.iter().enumerate() {
                let u = r_open.next_open01();
                assert_eq!(u.to_bits(), expected_bits, "seed={seed} open01 draw {k}");
                assert!(u > 0.0 && u <= 1.0);
                assert!(caladrius_math::log(u).is_finite());
            }
        }
    }

    #[test]
    fn box_muller_matches_explicit_formula_and_preserves_spare_across_open01() {
        let mut r_ref = Rng::new(123_456);
        let u1 = r_ref.next_open01();
        let u2 = r_ref.next_open01();
        let u_interleaved = r_ref.next_open01();
        let radius = caladrius_math::sqrt(-2.0 * caladrius_math::log(u1));
        let theta = 2.0 * PI * u2;
        let expected_z0 = radius * caladrius_math::cos(theta);
        let expected_z1 = radius * caladrius_math::sin(theta);

        let mut r = Rng::new(123_456);
        let z0 = r.next_normal();
        let u_mid = r.next_open01();
        let z1 = r.next_normal();

        assert_eq!(z0.to_bits(), expected_z0.to_bits());
        assert_eq!(u_mid.to_bits(), u_interleaved.to_bits());
        assert_eq!(z1.to_bits(), expected_z1.to_bits());
    }

    #[test]
    fn open01_stays_positive_with_finite_log_over_many_draws() {
        let mut rng = Rng::new(42);
        for _ in 0..10_000 {
            let u = rng.next_open01();
            assert!(u > 0.0 && u <= 1.0, "u={u}");
            assert!(caladrius_math::log(u).is_finite());
        }
        // Extreme 53-bit mantissa boundaries of the conversion formula.
        let min_u = (0.0_f64 + 0.5) * (1.0 / 9_007_199_254_740_992.0);
        let max_u = ((((1_u64 << 53) - 1) as f64) + 0.5) * (1.0 / 9_007_199_254_740_992.0);
        assert!(min_u > 0.0 && caladrius_math::log(min_u).is_finite());
        assert!(max_u <= 1.0 && caladrius_math::log(max_u).is_finite());
    }

    #[test]
    fn normal_chi2_and_student_t_moments_and_determinism() {
        // Normal N(0, 1) moments and determinism.
        let mut ra = Rng::new(12_345);
        let mut rb = Rng::new(12_345);
        let n = 10_000_usize;
        let mut sum = 0.0;
        let mut sum_sq = 0.0;
        for _ in 0..n {
            let xa = ra.next_normal();
            let xb = rb.next_normal();
            assert_eq!(xa.to_bits(), xb.to_bits());
            assert!(xa.is_finite());
            sum += xa;
            sum_sq += xa * xa;
        }
        let mean = sum / (n as f64);
        let var = sum_sq / (n as f64) - mean * mean;
        assert!(mean.abs() < 0.04, "normal mean={mean}");
        assert!((var - 1.0).abs() < 0.05, "normal var={var}");

        // Chi-square moments: E[X] = df, Var[X] = 2 * df; df == 0 returns 0.0.
        let mut r_chi = Rng::new(777);
        assert_eq!(r_chi.next_chi2_int(0), 0.0);
        for df in [5_u32, 10_u32] {
            let m = 12_000_usize;
            let mut s1 = 0.0;
            let mut s2 = 0.0;
            for _ in 0..m {
                let x = r_chi.next_chi2_int(df);
                assert!(x > 0.0 && x.is_finite());
                s1 += x;
                s2 += x * x;
            }
            let emp_mean = s1 / (m as f64);
            let emp_var = s2 / (m as f64) - emp_mean * emp_mean;
            let want_mean = f64::from(df);
            let want_var = 2.0 * f64::from(df);
            assert!(
                (emp_mean - want_mean).abs() < 0.15,
                "chi2({df}) mean={emp_mean} want={want_mean}"
            );
            assert!(
                (emp_var - want_var).abs() / want_var < 0.08,
                "chi2({df}) var={emp_var} want={want_var}"
            );
        }

        // Multivariate Student-t (df = 5) on correlated 2x2 scale Sigma = L * L^T.
        let mean_t = [1.5, -0.75];
        let mut sigma = Mat::zeros(2, 2);
        sigma.set(0, 0, 0.8);
        sigma.set(0, 1, 0.3);
        sigma.set(1, 0, 0.3);
        sigma.set(1, 1, 0.5);
        let chol = dense::cholesky(&sigma).unwrap();

        // Degenerate df = 0 returns mean without panicking.
        let mut r_zero = Rng::new(99);
        assert_eq!(r_zero.next_student_t_mv(&mean_t, &chol, 0), mean_t.to_vec());

        let df = 5_u32;
        let cov_factor = f64::from(df) / f64::from(df - 2);
        let mut rt_a = Rng::new(2026);
        let mut rt_b = Rng::new(2026);
        let n_draws = 30_000_usize;
        let mut sm = [0.0; 2];
        let mut sc = [[0.0; 2]; 2];
        for _ in 0..n_draws {
            let xa = rt_a.next_student_t_mv(&mean_t, &chol, df);
            let xb = rt_b.next_student_t_mv(&mean_t, &chol, df);
            assert_eq!(xa.len(), 2);
            assert_eq!(xa[0].to_bits(), xb[0].to_bits());
            assert_eq!(xa[1].to_bits(), xb[1].to_bits());
            for i in 0..2 {
                sm[i] += xa[i];
                for j in 0..2 {
                    sc[i][j] += xa[i] * xa[j];
                }
            }
        }
        let emp_m = [sm[0] / (n_draws as f64), sm[1] / (n_draws as f64)];
        for i in 0..2 {
            assert!(
                (emp_m[i] - mean_t[i]).abs() < 0.03,
                "t mean[{i}]={} want={}",
                emp_m[i],
                mean_t[i]
            );
            for j in 0..2 {
                let emp_cov = sc[i][j] / (n_draws as f64) - emp_m[i] * emp_m[j];
                let want_cov = cov_factor * sigma.at(i, j);
                assert!(
                    (emp_cov - want_cov).abs() < 0.08,
                    "t cov[{i},{j}]={emp_cov} want={want_cov}"
                );
            }
        }
    }
}
