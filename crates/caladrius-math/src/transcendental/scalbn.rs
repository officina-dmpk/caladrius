/* SPDX-License-Identifier: MIT
 * origin: musl src/math/scalbn.c via rust-lang/libm 0.2.16 (generic scalbn, f64 only) */

//! Binary exponent scaling (`scalbn` / `ldexp`), ported from `rust-lang/libm` 0.2.16 for `f64`.

const SIG_TOTAL_BITS: i32 = 53;
const EXP_BIAS: i32 = 1023;
const EXP_MAX: i32 = 1023;
const EXP_MIN: i32 = -1022;

/// Scales `x` by `2^n` with a single rounding.
#[inline]
pub fn scalbn(mut x: f64, mut n: i32) -> f64 {
    let f_exp_max = f64::from_bits(u64::from((EXP_BIAS << 1) as u32) << 52);
    let f_exp_min = f64::from_bits(1u64 << 52);
    let f_pow_subnorm = f64::from_bits(u64::from((SIG_TOTAL_BITS + EXP_BIAS) as u32) << 52);

    if n > EXP_MAX {
        x *= f_exp_max;
        n -= EXP_MAX;
        if n > EXP_MAX {
            x *= f_exp_max;
            n -= EXP_MAX;
            if n > EXP_MAX {
                n = EXP_MAX;
            }
        }
    } else if n < EXP_MIN {
        let mul = f_exp_min * f_pow_subnorm;
        let add = -EXP_MIN - SIG_TOTAL_BITS;
        x *= mul;
        n += add;
        if n < EXP_MIN {
            x *= mul;
            n += add;
            if n < EXP_MIN {
                n = EXP_MIN;
            }
        }
    }

    let scale = f64::from_bits(u64::from((EXP_BIAS + n) as u32) << 52);
    x * scale
}

/// Scales `x` by `2^n` (C `ldexp` alias of [`scalbn`]).
#[inline]
pub fn ldexp(x: f64, n: i32) -> f64 {
    scalbn(x, n)
}
