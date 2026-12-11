/* SPDX-License-Identifier: MIT
 * origin: musl src/math/fma.c via rust-lang/libm 0.2.16 */

use super::scalbn;

const BITS: i32 = 64;
const SIG_BITS: u32 = 52;
const EXP_BITS: u32 = 11;
const EXP_SAT: i32 = 0x7ff;
const EXP_BIAS: u32 = 1023;
const SIG_MASK: u64 = (1u64 << SIG_BITS) - 1;
const IMPLICIT_BIT: u64 = 1u64 << SIG_BITS;
const MIN_POSITIVE_NORMAL: f64 = f64::from_bits(1u64 << SIG_BITS);
const EXP_UNBIAS: i32 = (EXP_BIAS + SIG_BITS + 1) as i32;
const ZERO_INF_NAN: i32 = EXP_SAT - EXP_UNBIAS;

#[derive(Clone, Copy)]
struct Norm {
    m: u64,
    e: i32,
    neg: bool,
}

impl Norm {
    fn from_float(x: f64) -> Self {
        let mut ix = x.to_bits();
        let mut e = ((ix >> SIG_BITS) as i32) & EXP_SAT;
        let neg = x.is_sign_negative();
        if e == 0 {
            let scale_i = 63u32;
            let scale_f = f64::from_bits(u64::from(scale_i + EXP_BIAS) << SIG_BITS);
            let scaled = x * scale_f;
            ix = scaled.to_bits();
            let scaled_e = ((ix >> SIG_BITS) as i32) & EXP_SAT;
            e = if scaled_e == 0 {
                1 << EXP_BITS
            } else {
                scaled_e - scale_i as i32
            };
        }

        e -= EXP_UNBIAS;
        ix &= SIG_MASK;
        ix |= IMPLICIT_BIT;
        ix <<= 1;

        Self { m: ix, e, neg }
    }

    fn is_zero_nan_inf(self) -> bool {
        self.e >= ZERO_INF_NAN
    }

    fn is_zero(self) -> bool {
        self.e > ZERO_INF_NAN
    }
}

/// Pure-Rust IEEE-754 fused multiply-add `(x * y) + z` with a single rounding (binary64).
#[inline]
pub fn fma(x: f64, y: f64, z: f64) -> f64 {
    let nx = Norm::from_float(x);
    let ny = Norm::from_float(y);
    let nz = Norm::from_float(z);

    if nx.is_zero_nan_inf() || ny.is_zero_nan_inf() {
        return x * y + z;
    }

    if nz.is_zero_nan_inf() {
        if nz.is_zero() {
            return x * y;
        }
        return z;
    }

    let prod = u128::from(nx.m).wrapping_mul(u128::from(ny.m));
    let mut rlo = prod as u64;
    let mut rhi = (prod >> 64) as u64;

    let mut e = nx.e + ny.e;
    let mut d = nz.e - e;
    let zhi: u64;
    let zlo: u64;

    if d > 0 {
        if d < BITS {
            zlo = nz.m << (d as u32);
            zhi = nz.m >> ((BITS - d) as u32);
        } else {
            zlo = 0;
            zhi = nz.m;
            d -= BITS;
            e = nz.e - BITS;

            if d == 0 {
                // Exactly 64-bit shift.
            } else if d < BITS {
                let du = d as u32;
                let cu = (BITS - d) as u32;
                rlo = (rhi << cu) | (rlo >> du);
                rlo |= u64::from((rlo << cu) != 0);
                rhi >>= du;
            } else {
                rlo = 1;
                rhi = 0;
            }
        }
    } else {
        zhi = 0;
        d = -d;
        if d == 0 {
            zlo = nz.m;
        } else if d < BITS {
            let du = d as u32;
            let sticky = u64::from((nz.m << ((BITS - d) as u32)) != 0);
            zlo = (nz.m >> du) | sticky;
        } else {
            zlo = 1;
        }
    }

    let mut neg = nx.neg ^ ny.neg;
    let samesign = !neg ^ nz.neg;
    let mut rhi_nonzero = true;

    if samesign {
        rlo = rlo.wrapping_add(zlo);
        rhi = rhi.wrapping_add(zhi).wrapping_add(u64::from(rlo < zlo));
    } else {
        let (res, borrow) = rlo.overflowing_sub(zlo);
        rlo = res;
        rhi = rhi.wrapping_sub(zhi.wrapping_add(u64::from(borrow)));
        if (rhi >> 63) != 0 {
            rlo = (rlo as i64).wrapping_neg() as u64;
            rhi = ((rhi as i64).wrapping_neg() as u64).wrapping_sub(u64::from(rlo != 0));
            neg = !neg;
        }
        rhi_nonzero = rhi != 0;
    }

    if rhi_nonzero {
        e += BITS;
        d = rhi.leading_zeros() as i32 - 1;
        if d > 0 {
            let du = d as u32;
            let cu = (BITS - d) as u32;
            rhi = (rhi << du) | (rlo >> cu);
            rhi |= u64::from((rlo << du) != 0);
        } else if d == 0 {
            rhi |= u64::from(rlo != 0);
        } else {
            rhi = (rhi >> 1) | (rhi & 1) | u64::from(rlo != 0);
        }
    } else if rlo != 0 {
        d = rlo.leading_zeros() as i32 - 1;
        if d < 0 {
            rhi = (rlo >> 1) | (rlo & 1);
        } else {
            rhi = rlo << (d as u32);
        }
    } else {
        return x * y + z;
    }

    e -= d;

    let mut i = rhi as i64;
    if neg {
        i = -i;
    }
    let mut r = i as f64;

    let max_pow = (63 + EXP_BIAS) as i32;
    if e < -(max_pow - 2) {
        if e == -(max_pow - 1) {
            let mut c = f64::from_bits(u64::from(max_pow as u32) << SIG_BITS);
            if neg {
                c = -c;
            }
            if r == c {
                return MIN_POSITIVE_NORMAL.copysign(r);
            }
            if (rhi << (SIG_BITS + 1)) != 0 {
                let iu = (rhi >> 1) | (rhi & 1) | (1u64 << 62);
                i = iu as i64;
                if neg {
                    i = -i;
                }
                r = i as f64;
                r = 2.0 * r - c;
            }
        } else {
            let shift = EXP_BITS - 1;
            let sticky = u64::from((rhi << (64 - shift)) != 0);
            let iu = ((rhi >> shift) | sticky) << shift;
            i = iu as i64;
            if neg {
                i = -i;
            }
            r = i as f64;
        }
    }

    scalbn(r, e)
}
