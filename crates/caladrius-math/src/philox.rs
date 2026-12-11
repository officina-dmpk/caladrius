//! Counter-based `Philox4x32-10` PRNG (Salmon et al., SC'11), bit-exact across platforms and
//! coupled with deterministic [`log`](super::log), [`sqrt`](super::sqrt), [`sin`](super::sin), and
//! [`cos`](super::cos) for Gaussian variates.

use super::{cos, log, sin, sqrt};

const PHILOX_M4X32_0: u32 = 0xD251_1F53;
const PHILOX_M4X32_1: u32 = 0xCD9E_8D57;
const PHILOX_W32_0: u32 = 0x9E37_79B9;
const PHILOX_W32_1: u32 = 0xBB67_AE85;

/// Deterministic 10-round `Philox4x32` stream state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Philox4x32 {
    key: [u32; 2],
    counter: [u32; 4],
    cached: [u32; 4],
    index: u8,
}

impl Philox4x32 {
    /// Creates a stream from a 64-bit `seed` and 64-bit `stream` sub-key.
    pub fn new(seed: u64, stream: u64) -> Self {
        let key = [seed as u32, (seed >> 32) as u32];
        let counter = [stream as u32, (stream >> 32) as u32, 0, 0];
        let cached = Self::block(counter, key);
        Self {
            key,
            counter,
            cached,
            index: 0,
        }
    }

    /// Creates a stream positioned at an explicit 128-bit `counter`.
    pub fn with_counter(seed: u64, counter: [u32; 4]) -> Self {
        let key = [seed as u32, (seed >> 32) as u32];
        let cached = Self::block(counter, key);
        Self {
            key,
            counter,
            cached,
            index: 0,
        }
    }

    /// Evaluates one stateless 10-round Philox4x32 block permutation on `counter` under `key`.
    pub fn block(counter: [u32; 4], key: [u32; 2]) -> [u32; 4] {
        let [mut c0, mut c1, mut c2, mut c3] = counter;
        let [mut k0, mut k1] = key;

        for _ in 0..10 {
            let p0 = u64::from(PHILOX_M4X32_0) * u64::from(c0);
            let p1 = u64::from(PHILOX_M4X32_1) * u64::from(c2);
            let hi0 = (p0 >> 32) as u32;
            let lo0 = p0 as u32;
            let hi1 = (p1 >> 32) as u32;
            let lo1 = p1 as u32;

            let n0 = hi1 ^ c1 ^ k0;
            let n1 = lo1;
            let n2 = hi0 ^ c3 ^ k1;
            let n3 = lo0;

            c0 = n0;
            c1 = n1;
            c2 = n2;
            c3 = n3;

            k0 = k0.wrapping_add(PHILOX_W32_0);
            k1 = k1.wrapping_add(PHILOX_W32_1);
        }

        [c0, c1, c2, c3]
    }

    fn advance_counter(&mut self) {
        let [c0, c1, c2, c3] = self.counter;
        let (c0, carry) = c0.overflowing_add(1);
        let (c1, carry) = if carry {
            c1.overflowing_add(1)
        } else {
            (c1, false)
        };
        let (c2, carry) = if carry {
            c2.overflowing_add(1)
        } else {
            (c2, false)
        };
        let c3 = if carry { c3.wrapping_add(1) } else { c3 };
        self.counter = [c0, c1, c2, c3];
        self.cached = Self::block(self.counter, self.key);
        self.index = 0;
    }

    /// Next uniformly distributed 32-bit word.
    pub fn next_u32(&mut self) -> u32 {
        if self.index >= 4 {
            self.advance_counter();
        }
        let word = self
            .cached
            .get(usize::from(self.index))
            .copied()
            .unwrap_or(0);
        self.index += 1;
        word
    }

    /// Next uniformly distributed 64-bit word.
    pub fn next_u64(&mut self) -> u64 {
        let lo = u64::from(self.next_u32());
        let hi = u64::from(self.next_u32());
        (hi << 32) | lo
    }

    /// Strict open-interval uniform draw in `(0, 1)` on the 53-bit midpoint lattice.
    pub fn uniform_open01(&mut self) -> f64 {
        const SCALE: f64 = 1.0 / 9_007_199_254_740_992.0; // 2^-53
        let mant = (self.next_u64() >> 11) as f64 + 0.5;
        mant * SCALE
    }

    /// Independent standard normal pair `N(0, 1)^2` via Box-Muller with deterministic math.
    pub fn normal_pair(&mut self) -> (f64, f64) {
        let u1 = self.uniform_open01();
        let u2 = self.uniform_open01();
        let radius = sqrt(-2.0 * log(u1));
        let angle = core::f64::consts::TAU * u2;
        (radius * cos(angle), radius * sin(angle))
    }
}
