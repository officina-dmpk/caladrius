/// IEEE-754 correctly rounded square root (binary64).
///
/// IEEE-754 mandates exact rounding (<= 0.5 ULP) across x86-64, aarch64, and wasm32, so the
/// hardware/language primitive returns the same bits on finite non-negative inputs and runs ~4x
/// faster than software Goldschmidt.
#[inline]
pub fn sqrt(x: f64) -> f64 {
    x.sqrt()
}
