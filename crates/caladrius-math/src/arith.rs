//! Deterministic basic arithmetic and canonicalization helpers.

/// Converts `-0.0` into `+0.0` while leaving every other floating-point value (including `NaN`
/// and `+-inf`) unchanged.
#[inline]
pub fn canon_zero(x: f64) -> f64 {
    if x == 0.0 { 0.0 } else { x }
}

/// Square `x * x`.
#[inline]
pub fn sq(x: f64) -> f64 {
    x * x
}

/// Integer power `x^n` by binary exponentiation (deterministic across platforms).
#[inline]
pub fn powi(mut x: f64, n: i32) -> f64 {
    let neg = n < 0;
    let mut exp = n.unsigned_abs();
    let mut acc = 1.0;
    while exp > 0 {
        if (exp & 1) == 1 {
            acc *= x;
        }
        exp >>= 1;
        if exp > 0 {
            x *= x;
        }
    }
    if neg { 1.0 / acc } else { acc }
}

/// Deterministic minimum propagating `NaN` and canonicalizing signed zero to `+0.0`.
#[inline]
pub fn min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        a + b
    } else if a < b {
        canon_zero(a)
    } else {
        canon_zero(b)
    }
}

/// Deterministic maximum propagating `NaN` and canonicalizing signed zero to `+0.0`.
#[inline]
pub fn max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        a + b
    } else if a > b {
        canon_zero(a)
    } else {
        canon_zero(b)
    }
}

/// Deterministic clamp into `[lo, hi]`, propagating `NaN` and canonicalizing zero.
#[inline]
pub fn clamp(x: f64, lo: f64, hi: f64) -> f64 {
    max(lo, min(x, hi))
}
