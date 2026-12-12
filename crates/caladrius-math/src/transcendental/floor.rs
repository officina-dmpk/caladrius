/* SPDX-License-Identifier: MIT
 * origin: musl src/math/floor.c via rust-lang/libm 0.2.16 */

/// Largest integer less than or equal to `x` (binary64).
#[inline]
pub fn floor(x: f64) -> f64 {
    const SIG_BITS: i32 = 52;
    const SIG_MASK: u64 = (1u64 << SIG_BITS) - 1;

    let mut ix = x.to_bits();
    let e = (((ix >> SIG_BITS) as i32) & 0x7ff) - 1023;

    if e >= SIG_BITS {
        return x;
    }

    if e >= 0 {
        let m = SIG_MASK >> (e as u32);
        if ix & m == 0 {
            return x;
        }
        if x.is_sign_negative() {
            ix = ix.wrapping_add(m);
        }
        ix &= !m;
        f64::from_bits(ix)
    } else if x.is_sign_positive() {
        0.0
    } else if (ix << 1) != 0 {
        -1.0
    } else {
        x
    }
}
