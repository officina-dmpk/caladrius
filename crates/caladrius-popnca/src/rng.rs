//! Deterministic pure-Rust PRNG (`SplitMix64` + Box–Muller) for CI perturbation sampling.
//!
//! Produces identical streams across native targets and `wasm32-unknown-unknown` using
//! `caladrius_math` elementary functions (`log`, `sqrt`, `cos`, `sin`).

use core::f64::consts::PI;

/// Algorithm tag recorded in [`crate::AnalysisTrace::rng_spec`].
pub const RNG_SPEC: &str = "splitmix64-box-muller-v1";

/// Deterministic SplitMix64 generator coupled with a spare-buffered Box–Muller normal sampler.
#[derive(Debug, Clone)]
pub struct Rng {
    state: u64,
    spare: Option<f64>,
}

impl Rng {
    /// Creates a new generator seeded by `seed`.
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed,
            spare: None,
        }
    }

    /// Advances the SplitMix64 state and returns the next 64-bit word.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform double strictly inside `(0.0, 1.0)` (never zero so `log(u1)` is always finite).
    fn next_open01(&mut self) -> f64 {
        let hi = self.next_u64() >> 11;
        ((hi as f64) + 0.5) * (1.0 / 9_007_199_254_740_992.0)
    }

    /// Standard normal `N(0, 1)` variate via Box–Muller using `caladrius_math`.
    pub fn next_normal(&mut self) -> f64 {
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

    /// Generates an `(n_subj, n_draws, dim)` tensor of i.i.d. `N(0, 1)` variates in
    /// `(subject, draw, coefficient)` order.
    pub fn normal_draws(
        &mut self,
        n_subj: usize,
        n_draws: usize,
        dim: usize,
    ) -> Vec<Vec<Vec<f64>>> {
        let mut out = Vec::with_capacity(n_subj);
        for _ in 0..n_subj {
            let mut subj_draws = Vec::with_capacity(n_draws);
            for _ in 0..n_draws {
                let mut vec = Vec::with_capacity(dim);
                for _ in 0..dim {
                    vec.push(self.next_normal());
                }
                subj_draws.push(vec);
            }
            out.push(subj_draws);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitmix_box_muller_is_deterministic_and_zero_mean_unit_var() {
        let mut rng_a = Rng::new(12345);
        let mut rng_b = Rng::new(12345);
        let mut sum = 0.0;
        let mut sum_sq = 0.0;
        let n = 4000usize;
        for _ in 0..n {
            let xa = rng_a.next_normal();
            let xb = rng_b.next_normal();
            assert_eq!(xa.to_bits(), xb.to_bits());
            assert!(xa.is_finite());
            sum += xa;
            sum_sq += xa * xa;
        }
        let mean = sum / (n as f64);
        let var = sum_sq / (n as f64) - mean * mean;
        assert!(mean.abs() < 0.06, "mean={mean}");
        assert!((var - 1.0).abs() < 0.08, "var={var}");
    }
}
