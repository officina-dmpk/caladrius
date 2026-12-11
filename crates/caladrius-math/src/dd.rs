//! Double-double arithmetic (~106-bit significand) using pure-Rust IEEE-754 error-free
//! transformations (Knuth `two_sum`, Dekker/Veltkamp `two_prod`).

use super::arith::canon_zero;

/// Exact sum `s + e = a + b` with non-overlapping floating-point parts (`|e| <= 0.5 ulp(s)`).
#[inline]
pub fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let bb = s - a;
    let e = (a - (s - bb)) + (b - bb);
    (s, e)
}

/// Exact sum `s + e = a + b` assuming `|a| >= |b|`.
#[inline]
pub fn fast_two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let e = b - (s - a);
    (s, e)
}

/// Veltkamp split of `a` at bit 27.
#[inline]
fn split(a: f64) -> (f64, f64) {
    const FACTOR: f64 = 134_217_729.0; // 2^27 + 1
    let c = FACTOR * a;
    let hi = c - (c - a);
    let lo = a - hi;
    (hi, lo)
}

/// Exact product `p + e = a * b` via Veltkamp/Dekker splitting (free of hardware FMA differences).
#[inline]
pub fn two_prod(a: f64, b: f64) -> (f64, f64) {
    let p = a * b;
    let (ah, al) = split(a);
    let (bh, bl) = split(b);
    let e = ((ah * bh - p) + ah * bl + al * bh) + al * bl;
    (p, e)
}

/// Unevaluated sum `hi + lo` giving ~106 bits of significand precision.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dd {
    pub hi: f64,
    pub lo: f64,
}

#[allow(clippy::should_implement_trait)]
impl Dd {
    /// Additive identity `0.0 + 0.0`.
    pub const ZERO: Self = Self { hi: 0.0, lo: 0.0 };

    /// Promotes a single `f64` to a double-double with zero low word.
    #[inline]
    pub const fn new(x: f64) -> Self {
        Self { hi: x, lo: 0.0 }
    }

    /// Alias of [`Self::new`].
    #[inline]
    pub const fn from_f64(hi: f64) -> Self {
        Self { hi, lo: 0.0 }
    }

    /// Exact error-free sum of two scalars as a double-double.
    #[inline]
    pub fn sum(a: f64, b: f64) -> Self {
        let (hi, lo) = two_sum(a, b);
        Self { hi, lo }
    }

    /// Exact error-free product of two scalars as a double-double.
    #[inline]
    pub fn product(a: f64, b: f64) -> Self {
        let (hi, lo) = two_prod(a, b);
        Self { hi, lo }
    }

    /// Re-normalizes an arbitrary pair `(hi, lo)` so `hi` carries the leading bits.
    #[inline]
    fn norm(hi: f64, lo: f64) -> Self {
        let (h, l) = fast_two_sum(hi, lo);
        Self { hi: h, lo: l }
    }

    /// Double-double + scalar `f64`.
    #[inline]
    pub fn add_f(self, x: f64) -> Self {
        let (hi, e) = two_sum(self.hi, x);
        let (hi, lo) = fast_two_sum(hi, self.lo + e);
        Self { hi, lo }
    }

    /// Alias of [`Self::add_f`].
    #[inline]
    pub fn add_f64(self, b: f64) -> Self {
        self.add_f(b)
    }

    /// Double-double * 4.0 (exact exponent shift when normal).
    #[inline]
    pub fn times_four(self) -> Self {
        Self {
            hi: 4.0 * self.hi,
            lo: 4.0 * self.lo,
        }
    }

    /// Double-double * scalar `f64`.
    #[inline]
    pub fn mul_f(self, x: f64) -> Self {
        let (p, e) = two_prod(self.hi, x);
        let (hi, lo) = fast_two_sum(p, self.lo * x + e);
        Self { hi, lo }
    }

    /// Alias of [`Self::mul_f`].
    #[inline]
    pub fn mul_f64(self, b: f64) -> Self {
        self.mul_f(b)
    }

    /// Double-double + double-double.
    #[inline]
    pub fn add(self, o: Self) -> Self {
        let (s, e) = two_sum(self.hi, o.hi);
        let (t, f) = two_sum(self.lo, o.lo);
        let (s, e2) = fast_two_sum(s, e + t);
        let (hi, lo) = fast_two_sum(s, e2 + f);
        Self { hi, lo }
    }

    /// Negation.
    #[inline]
    pub fn neg(self) -> Self {
        Self {
            hi: -self.hi,
            lo: -self.lo,
        }
    }

    /// Double-double subtraction.
    #[inline]
    pub fn sub(self, b: Self) -> Self {
        self.add(b.neg())
    }

    /// Double-double product.
    #[inline]
    pub fn mul(self, o: Self) -> Self {
        let (p, e) = two_prod(self.hi, o.hi);
        let (hi, lo) = fast_two_sum(p, e + self.hi * o.lo + self.lo * o.hi);
        Self { hi, lo }
    }

    /// Double-double quotient.
    #[inline]
    pub fn div(self, b: Self) -> Self {
        let q1 = self.hi / b.hi;
        let r = self.sub(b.mul_f64(q1));
        let q2 = r.hi / b.hi;
        let r2 = r.sub(b.mul_f64(q2));
        let q3 = r2.hi / b.hi;
        let (s, e) = fast_two_sum(q1, q2);
        Self::norm(s, e + q3)
    }

    /// Rounds back to `f64`.
    #[inline]
    pub fn value(self) -> f64 {
        self.hi + self.lo
    }

    /// Alias of [`Self::value`].
    #[inline]
    pub fn to_f64(self) -> f64 {
        self.value()
    }

    /// True if both limbs are finite.
    #[inline]
    pub fn is_finite(self) -> bool {
        self.hi.is_finite() && self.lo.is_finite()
    }

    /// Rounds back to `f64` with signed zero canonicalized to `+0.0`.
    #[inline]
    pub fn to_canonical_f64(self) -> f64 {
        canon_zero(self.value())
    }
}
