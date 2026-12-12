/* SPDX-License-Identifier: MIT */
/* origin: core-math/src/binary64/cbrt/cbrt.c
 * Copyright (c) 2021-2022 Alexei Sibidanov.
 * Ported to Rust in 2025 by Trevor Gross (rust-lang/libm 0.2.16).
 */

use super::fma;

/// Compute the cube root of `x` (binary64), correctly rounded to nearest-even.
pub fn cbrt(x: f64) -> f64 {
    const SIG_BITS: u32 = 52;
    const EXP_SAT: u32 = 0x7ff;
    const SIGN_MASK: u64 = 1u64 << 63;
    const SIG_MASK: u64 = (1u64 << SIG_BITS) - 1;

    const ESCALE0: f64 = 1.0;
    const ESCALE1: f64 = f64::from_bits(0x3ff428a2f98d728b_u64); // 2^(1/3)
    const ESCALE2: f64 = f64::from_bits(0x3ff965fea53d6e3d_u64); // 2^(2/3)

    // c0 + c1*x + c2*x^2 + c3*x^3 approximates x^(1/3) on [1, 2] with error < 9.2e-5.
    const C0: f64 = f64::from_bits(0x3fe1b0babccfef9c_u64);
    const C1: f64 = f64::from_bits(0x3fe2c9a3e94d1da5_u64);
    const C2: f64 = f64::from_bits(0xbfc4dc30b1a1ddba_u64);
    const C3: f64 = f64::from_bits(0x3f97a8d3e4ec9b07_u64);

    let u0: f64 = f64::from_bits(0x3fd5555555555555_u64);
    let u1: f64 = f64::from_bits(0x3fcc71c71c71c71c_u64);
    let off: f64 = f64::from_bits(0x3ca0000000000000_u64); // 0x1p-53 for round-to-nearest

    let hx: u64 = x.to_bits();
    let mut mant: u64 = hx & SIG_MASK;
    let sign: u64 = hx >> 63;

    let mut e: u32 = ((hx >> SIG_BITS) as u32) & EXP_SAT;

    if ((e + 1) & EXP_SAT) < 2 {
        let ix: u64 = hx & !SIGN_MASK;
        if e == EXP_SAT || ix == 0 {
            return x + x;
        }
        let nz = ix.leading_zeros() - 11; // subnormal
        mant <<= nz;
        mant &= SIG_MASK;
        e = e.wrapping_sub(nz - 1);
    }

    e = e.wrapping_add(3072);
    let cvt1: u64 = mant | (0x3ffu64 << 52);
    let mut cvt5: u64 = cvt1;

    let et: u32 = e / 3;
    let it: u32 = e % 3;

    cvt5 += u64::from(it) << SIG_BITS;
    cvt5 |= sign << 63;
    let zz: f64 = f64::from_bits(cvt5);

    let escale = match it {
        0 => ESCALE0,
        1 => ESCALE1,
        _ => ESCALE2,
    };
    let isc: u64 = escale.to_bits() | (sign << 63);
    let cvt2: u64 = isc;
    let z: f64 = f64::from_bits(cvt1);

    let r: f64 = 1.0 / z;
    let rsc_factor = match (it, sign) {
        (0, 0) => 1.0,
        (0, _) => -1.0,
        (1, 0) => 0.5,
        (1, _) => -0.5,
        (_, 0) => 0.25,
        (_, _) => -0.25,
    };
    let rr: f64 = r * rsc_factor;
    let z2: f64 = z * z;
    let c0: f64 = C0 + z * C1;
    let c2: f64 = C2 + z * C3;
    let mut y: f64 = c0 + z2 * c2;
    let mut y2: f64 = y * y;

    let mut h: f64 = y2 * (y * r) - 1.0;
    y -= (h * y) * (u0 - u1 * h);
    y *= f64::from_bits(cvt2);

    y2 = y * y;
    let mut y2l: f64 = fma(y, y, -y2);

    let mut y3: f64 = y2 * y;
    let mut y3l: f64 = fma(y, y2, -y3) + y * y2l;

    h = ((y3 - zz) + y3l) * rr;
    let mut dy: f64 = h * (y * u0);

    let mut y1: f64 = y - dy;
    dy = (y - y1) - dy;

    let mut ady: f64 = dy.abs();
    let mut ady0: f64 = (ady - off).abs();
    let mut ady1: f64 = (ady - (f64::from_bits(0x3cb0000000000000_u64) + off)).abs();

    if ady0 < f64::from_bits(0x3b40000000000000_u64)
        || ady1 < f64::from_bits(0x3b40000000000000_u64)
    {
        y2 = y1 * y1;
        y2l = fma(y1, y1, -y2);
        y3 = y2 * y1;
        y3l = fma(y1, y2, -y3) + y1 * y2l;
        h = ((y3 - zz) + y3l) * rr;
        dy = h * (y1 * u0);
        y = y1 - dy;
        dy = (y1 - y) - dy;
        y1 = y;
        ady = dy.abs();
        ady0 = (ady - off).abs();
        ady1 = (ady - (f64::from_bits(0x3cb0000000000000_u64) + off)).abs();

        if ady0 < f64::from_bits(0x39d0000000000000_u64)
            || ady1 < f64::from_bits(0x39d0000000000000_u64)
        {
            let azz: f64 = zz.abs();
            if azz == f64::from_bits(0x4009b78223aa307c_u64) {
                y1 = f64::from_bits(0x3ff79d15d0e8d59c_u64).copysign(zz);
            }
            if azz == f64::from_bits(0x401a202bfc89ddff_u64) {
                y1 = f64::from_bits(0x3ffde87aa837820f_u64).copysign(zz);
            }
        }
    }

    let mut cvt3: u64 = y1.to_bits();
    cvt3 = cvt3.wrapping_add(((et.wrapping_sub(342).wrapping_sub(1023)) as u64) << 52);
    let m0: u64 = cvt3 << 30;
    let m1 = m0 >> 63;

    if (m0 ^ m1) <= (1u64 << 30) {
        let mut cvt4: u64 = y1.to_bits();
        cvt4 = (cvt4 + (164 << 15)) & 0xffffffffffff0000u64;

        if ((f64::from_bits(cvt4) - y1) - dy).abs() < f64::from_bits(0x3c30000000000000_u64)
            || zz.abs() == 1.0
        {
            cvt3 = (cvt3 + (1u64 << 15)) & 0xffffffffffff0000u64;
        }
    }

    f64::from_bits(cvt3)
}
