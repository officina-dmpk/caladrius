/* SPDX-License-Identifier: MIT
 * origin: musl src/math/sqrt.c via rust-lang/libm 0.2.16 */

const SIG_BITS: u32 = 52;
const EXP_BITS: u32 = 11;
const EXP_SAT: u32 = 0x7ff;
const EXP_BIAS: u32 = 1023;
const SIGN_MASK: u64 = 1u64 << 63;
const SIG_MASK: u64 = (1u64 << SIG_BITS) - 1;
const EXP_MASK: u64 = !(SIGN_MASK | SIG_MASK);
const IMPLICIT_BIT: u64 = 1u64 << SIG_BITS;

#[rustfmt::skip]
static RSQRT_TAB: [u16; 128] = [
    0xb451, 0xb2f0, 0xb196, 0xb044, 0xaef9, 0xadb6, 0xac79, 0xab43,
    0xaa14, 0xa8eb, 0xa7c8, 0xa6aa, 0xa592, 0xa480, 0xa373, 0xa26b,
    0xa168, 0xa06a, 0x9f70, 0x9e7b, 0x9d8a, 0x9c9d, 0x9bb5, 0x9ad1,
    0x99f0, 0x9913, 0x983a, 0x9765, 0x9693, 0x95c4, 0x94f8, 0x9430,
    0x936b, 0x92a9, 0x91ea, 0x912e, 0x9075, 0x8fbe, 0x8f0a, 0x8e59,
    0x8daa, 0x8cfe, 0x8c54, 0x8bac, 0x8b07, 0x8a64, 0x89c4, 0x8925,
    0x8889, 0x87ee, 0x8756, 0x86c0, 0x862b, 0x8599, 0x8508, 0x8479,
    0x83ec, 0x8361, 0x82d8, 0x8250, 0x81c9, 0x8145, 0x80c2, 0x8040,
    0xff02, 0xfd0e, 0xfb25, 0xf947, 0xf773, 0xf5aa, 0xf3ea, 0xf234,
    0xf087, 0xeee3, 0xed47, 0xebb3, 0xea27, 0xe8a3, 0xe727, 0xe5b2,
    0xe443, 0xe2dc, 0xe17a, 0xe020, 0xdecb, 0xdd7d, 0xdc34, 0xdaf1,
    0xd9b3, 0xd87b, 0xd748, 0xd61a, 0xd4f1, 0xd3cd, 0xd2ad, 0xd192,
    0xd07b, 0xcf69, 0xce5b, 0xcd51, 0xcc4a, 0xcb48, 0xca4a, 0xc94f,
    0xc858, 0xc764, 0xc674, 0xc587, 0xc49d, 0xc3b7, 0xc2d4, 0xc1f4,
    0xc116, 0xc03c, 0xbf65, 0xbe90, 0xbdbe, 0xbcef, 0xbc23, 0xbb59,
    0xba91, 0xb9cc, 0xb90a, 0xb84a, 0xb78c, 0xb6d0, 0xb617, 0xb560,
];

#[inline]
fn wmulh_u32(a: u32, b: u32) -> u32 {
    (u64::from(a).wrapping_mul(u64::from(b)) >> 32) as u32
}

#[inline]
fn wmulh_u64(a: u64, b: u64) -> u64 {
    (u128::from(a).wrapping_mul(u128::from(b)) >> 64) as u64
}

#[inline]
fn goldschmidt_u32(mut r_u0: u32, mut s_u2: u32, count: u32) -> u32 {
    let three_u2 = 0b11u32 << 30;
    let mut u_u0 = r_u0;
    for i in 0..count {
        s_u2 = wmulh_u32(s_u2, u_u0);
        if i > 0 {
            s_u2 <<= 1;
        }
        let d_u2 = wmulh_u32(s_u2, r_u0);
        u_u0 = three_u2.wrapping_sub(d_u2);
        r_u0 = wmulh_u32(r_u0, u_u0) << 1;
    }
    r_u0
}

#[inline]
fn goldschmidt_u64(mut r_u0: u64, mut s_u2: u64, count: u32) -> u64 {
    let three_u2 = 0b11u64 << 62;
    let mut u_u0 = r_u0;
    for i in 0..count {
        s_u2 = wmulh_u64(s_u2, u_u0);
        if i > 0 && i + 1 < count {
            s_u2 <<= 1;
        }
        let d_u2 = wmulh_u64(s_u2, r_u0);
        u_u0 = three_u2.wrapping_sub(d_u2);
        r_u0 = wmulh_u64(r_u0, u_u0) << 1;
    }
    s_u2
}

/// Pure-Rust IEEE-754 square root with exact Goldschmidt rounding (binary64).
#[inline]
pub fn sqrt(x: f64) -> f64 {
    let mut ix = x.to_bits();
    let mut top = (ix >> SIG_BITS) as u32;

    if top.wrapping_sub(1) >= EXP_SAT - 1 {
        if (ix << 1) == 0 {
            return x;
        }
        if ix == EXP_MASK {
            return x;
        }
        if ix > EXP_MASK {
            return f64::NAN;
        }
        let scaled = x * f64::from_bits(u64::from(SIG_BITS + EXP_BIAS) << SIG_BITS);
        ix = scaled.to_bits();
        top = ((ix >> SIG_BITS) as u32).wrapping_sub(SIG_BITS);
    }

    let mut m_u2 = (ix | IMPLICIT_BIT) << EXP_BITS;
    if (top & 1) != 0 {
        m_u2 >>= 1;
    }
    let e = (top.wrapping_add(EXP_SAT >> 1)) >> 1;

    let i = ((ix >> (SIG_BITS - 6)) as usize) & 0b111_1111;
    let tab = RSQRT_TAB.get(i).copied().unwrap_or(0);
    let r2_u0 = u32::from(tab) << 16;
    let s2_u2 = (m_u2 >> 32) as u32;
    let r2_u0 = goldschmidt_u32(r2_u0, s2_u2, 2);

    let r_u0 = u64::from(r2_u0) << 32;
    let s_u2 = goldschmidt_u64(r_u0, m_u2, 2);

    let mut m = s_u2 >> (EXP_BITS - 2);
    let shift = 2 * SIG_BITS - 62;
    let d0 = (m_u2 << shift).wrapping_sub(m.wrapping_mul(m));
    let d1 = m.wrapping_sub(d0);
    m = m.wrapping_add(d1 >> 63);
    m &= SIG_MASK;
    m |= u64::from(e) << SIG_BITS;

    let y = f64::from_bits(m);
    let d2 = d1.wrapping_add(m).wrapping_add(1);
    let mut tiny = if d2 == 0 { 0 } else { IMPLICIT_BIT };
    tiny |= (d1 ^ d2) & SIGN_MASK;
    y + f64::from_bits(tiny)
}
