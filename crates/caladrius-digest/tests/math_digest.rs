#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Cross-platform bit-exact fingerprint suite for `caladrius-math`.
//!
//! Feeds a deterministic `Philox4x32` stimulus stream plus IEEE-754 boundary values into every
//! elementary function, `Dd`, `Philox4x32`, and `Bubble`, hashing raw little-endian IEEE-754 bit
//! patterns (canonicalizing NaN payloads) with SHA-256.

use caladrius_digest::sha256_hex;
use caladrius_math::{
    Bubble, CovariateBubble, Dd, HeteroBubble, Philox4x32, ShrinkageRule, acos, canon_zero, cbrt,
    clamp, cos, exp, expm1, floor, fma, hypot, ldexp, log, log1p, log10, max, min, pow, powi,
    scalbn, sin, sq, sqrt,
};

fn encode_f64(buf: &mut Vec<u8>, value: f64) {
    let bits = if value.is_nan() {
        0x7ff8_0000_0000_0000_u64
    } else {
        value.to_bits()
    };
    buf.extend_from_slice(&bits.to_le_bytes());
}

fn unary_digest(inputs: &[f64], f: fn(f64) -> f64) -> String {
    let mut buf = Vec::with_capacity(inputs.len() * 8);
    for &x in inputs {
        encode_f64(&mut buf, f(x));
    }
    sha256_hex(&buf)
}

fn binary_digest(pairs: &[(f64, f64)], f: fn(f64, f64) -> f64) -> String {
    let mut buf = Vec::with_capacity(pairs.len() * 8);
    for &(x, y) in pairs {
        encode_f64(&mut buf, f(x, y));
    }
    sha256_hex(&buf)
}

fn stimulus_scalars() -> Vec<f64> {
    let mut out = vec![
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        -0.5,
        2.0,
        core::f64::consts::PI,
        core::f64::consts::E,
        f64::MIN_POSITIVE,
        -f64::MIN_POSITIVE,
        f64::from_bits(1),
        f64::from_bits(0x8000_0000_0000_0001),
        f64::MAX,
        f64::MIN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ];
    let mut rng = Philox4x32::new(0xC41A_D410, 1);
    for _ in 0..96 {
        let (z0, z1) = rng.normal_pair();
        out.push(z0);
        out.push(z1);
        out.push(exp(z0 * 4.0));
        out.push((rng.uniform_open01() - 0.5) * 2.0);
    }
    out
}

fn stimulus_pairs(xs: &[f64]) -> Vec<(f64, f64)> {
    xs.iter().copied().zip(xs.iter().copied().rev()).collect()
}

#[test]
fn caladrius_math_outputs_match_pinned_cross_platform_digests() {
    let xs = stimulus_scalars();
    let pairs = stimulus_pairs(&xs);

    let expected = [
        (
            "acos",
            unary_digest(&xs, acos),
            "d15654cd7fc0dbf2ca006eaeedd036f7d8fca00ae3963afb58d8026df278de4f",
        ),
        (
            "cbrt",
            unary_digest(&xs, cbrt),
            "45833a37454bf72045745b4965892eca67b14c22c8f3da8fb7dfb7b3fa49cde2",
        ),
        (
            "cos",
            unary_digest(&xs, cos),
            "d5af565dd01bf06876840b49019a04063946cab362965ce6effd295b189211fa",
        ),
        (
            "exp",
            unary_digest(&xs, exp),
            "82af9f65fb187eee31dcbc2edc77c780d5388665bc8175edd06bb79fd050a69c",
        ),
        (
            "expm1",
            unary_digest(&xs, expm1),
            "b46b5d8b763108626febc4d10e1603d355011d692d5797f223cedb233dcf5805",
        ),
        (
            "floor",
            unary_digest(&xs, floor),
            "3563236932c01aac0a216dc49d4d341b1a7fd3e5fa5dc2abbb4b24d2fd454333",
        ),
        (
            "log",
            unary_digest(&xs, log),
            "a80c375553eeee488ac52cdb3173d20fdaa8d76d93602c89e8d2d164e5733d02",
        ),
        (
            "log10",
            unary_digest(&xs, log10),
            "553fc42478bdb4e6ca68760b9f39003974ff3d0be7b2ff5f1dc2ea3e8a2e5a1b",
        ),
        (
            "log1p",
            unary_digest(&xs, log1p),
            "5e185ff8bfd15678c26c5fc94a2d977360bcddb6849078f2ca2edc689e25f3d3",
        ),
        (
            "sin",
            unary_digest(&xs, sin),
            "6ff9e760284786e4fed5d9a6fab8760c71593f25b377caf54f583197ab7b898f",
        ),
        (
            "sqrt",
            unary_digest(&xs, sqrt),
            "85d64edc310504eb754bd1c3728969e13c1b09197ce572779bde5e807b7c1e01",
        ),
        (
            "canon_zero",
            unary_digest(&xs, canon_zero),
            "0dece9a0eca6898bffd06c68af242e1b403a41d2d9bee727864be92d4f35cdcc",
        ),
        (
            "sq",
            unary_digest(&xs, sq),
            "ac4d53a13e22d3038a5e74a3a50c8273010260742d30e08a9785e74ef4efe73c",
        ),
        (
            "hypot",
            binary_digest(&pairs, hypot),
            "7f162d0e278368f60c3994d5e821c38692ac56a29085bf692b9e2479779224f9",
        ),
        (
            "pow",
            binary_digest(&pairs, pow),
            "fb927e6c854a439af56f400578ca582f75392e39c0174d08508ccb78f824fd9d",
        ),
        (
            "min",
            binary_digest(&pairs, min),
            "4019fa96ff1dcb0f94252c41558eaf8130aed2179540042a05105619f4fe44b0",
        ),
        (
            "max",
            binary_digest(&pairs, max),
            "9c99a397049fc69c83b705c9b47d0bd0c0bc558fe4e5fe5cc427f7326f7a4d43",
        ),
    ];

    for (name, actual, pinned) in &expected {
        assert_eq!(actual, pinned, "digest mismatch for {name}");
    }
    assert_eq!(
        unary_digest(&xs, |v| ldexp(v, -3)),
        unary_digest(&xs, |v| scalbn(v, -3))
    );

    // Cover fma, ldexp, scalbn, clamp, powi, Dd, Bubble, HeteroBubble, CovariateBubble.
    let mut extra_buf = Vec::new();
    for (idx, &(a, b)) in pairs.iter().enumerate() {
        let c = xs[(idx * 7) % xs.len()];
        encode_f64(&mut extra_buf, fma(a, b, c));
        encode_f64(&mut extra_buf, ldexp(a, (idx as i32) - 50));
        encode_f64(&mut extra_buf, scalbn(b, 50 - (idx as i32)));
        encode_f64(&mut extra_buf, clamp(c, -1.5, 1.5));
        encode_f64(&mut extra_buf, powi(b, ((idx % 15) as i32) - 7));
        let da = Dd::new(a).add(Dd::new(b)).mul_f(1.25).sub(Dd::new(c));
        encode_f64(&mut extra_buf, da.value());
    }
    let mut bub = Bubble::new();
    let mut hb = HeteroBubble::new();
    let mut cb = CovariateBubble::new(2, 0.01);
    let mut rng = Philox4x32::new(7, 9);
    for _ in 0..24 {
        let (y, noise) = rng.normal_pair();
        let x1 = rng.uniform_open01();
        bub.insert(y);
        hb.insert(y, 0.1 + noise * noise);
        cb.insert(&[1.0, x1], y);
    }
    encode_f64(&mut extra_buf, bub.mean().unwrap());
    encode_f64(&mut extra_buf, bub.variance_mle().unwrap());
    encode_f64(
        &mut extra_buf,
        bub.estimate(0.5, 0.25, ShrinkageRule::Buhlmann).unwrap(),
    );
    encode_f64(&mut extra_buf, hb.tau2().unwrap());
    encode_f64(&mut extra_buf, cb.loo_residual(&[1.0, 0.5], 0.2).unwrap());

    let extra_digest = sha256_hex(&extra_buf);
    assert_eq!(
        extra_digest,
        "8d44c51964743b755eb75b028780e8e5267a5fb272e9885717a63be4cc11037f"
    );
}
