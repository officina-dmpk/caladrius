//! Every function `caladrius-math` exports returns the same bits as `libm` 0.2.16, the crate it was
//! adapted from (golden rule 10): the port changes no number of the engine.
//!
//! Three kinds of arguments, all compared with `to_bits()`. Two NaNs agree whatever their sign and
//! payload. No answer of the engine carries a NaN (a NaN goes out as JSON `null`).
//! - raw bit patterns: 2^20 per function, every exponent, sign and NaN payload equally likely;
//! - a domain sweep: 2^18 per function, drawn where the function does its work (a raw pattern gives
//!   `exp` an argument that neither overflows nor underflows about 2 % of the time);
//! - edges: special values, each with its neighbours 3 ulps either side, the thresholds of the
//!   argument reductions, the multiples of π/2, the powers of two; the cross product for the
//!   functions of two arguments, and every exponent from -2200 to 2200 for `ldexp`.
//!
//! The arguments come from SplitMix64 with a fixed seed, written here, so the run is the same each
//! time. One test per function, so that `cargo test` runs them in parallel.

/// SplitMix64 (Steele, Lea and Flood, 2014): a fixed, seeded stream of 64-bit words.
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Any double, NaNs and infinities included.
    fn raw(&mut self) -> f64 {
        f64::from_bits(self.next_u64())
    }

    /// A double with a random mantissa, an unbiased exponent uniform in `lo..=hi` (clamped to the
    /// normal range, -1023 giving a subnormal) and a random sign, or a positive one when `positive`.
    fn scaled(&mut self, lo: i32, hi: i32, positive: bool) -> f64 {
        let w = self.next_u64();
        let span = u64::try_from(hi - lo + 1).unwrap_or(1);
        let exponent = lo + i32::try_from(w % span).unwrap_or(0);
        let biased = u64::try_from((exponent + 1023).clamp(0, 2046)).unwrap_or(0);
        let mantissa = self.next_u64() & ((1u64 << 52) - 1);
        let sign = if positive { 0 } else { w & (1u64 << 63) };
        f64::from_bits(sign | (biased << 52) | mantissa)
    }

    /// An integer uniform in `lo..=hi`.
    fn int(&mut self, lo: i32, hi: i32) -> i32 {
        let span = u64::try_from(i64::from(hi) - i64::from(lo) + 1).unwrap_or(1);
        lo + i32::try_from(self.next_u64() % span).unwrap_or(0)
    }
}

const RAW: usize = 1 << 20;
const DOMAIN: usize = 1 << 18;

fn same(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
}

/// Counts the arguments tried and keeps the first disagreements for the failure message.
#[derive(Default)]
struct Tally {
    tried: usize,
    failures: Vec<String>,
    failed: usize,
}

impl Tally {
    /// `args` only goes into the message of a disagreement.
    fn check(&mut self, args: &[f64], ours: f64, theirs: f64) {
        self.tried += 1;
        if !same(ours, theirs) {
            self.failed += 1;
            if self.failures.len() < 10 {
                let args: Vec<String> = args
                    .iter()
                    .map(|a| format!("{a:e} ({:#018x})", a.to_bits()))
                    .collect();
                self.failures.push(format!(
                    "({}): caladrius_math {ours:e} ({:#018x}), libm {theirs:e} ({:#018x})",
                    args.join(", "),
                    ours.to_bits(),
                    theirs.to_bits()
                ));
            }
        }
    }

    fn finish(self, name: &str, at_least: usize) {
        assert_eq!(
            self.failed,
            0,
            "{name}: {} of {} arguments differ from libm 0.2.16, first ones:\n{}",
            self.failed,
            self.tried,
            self.failures.join("\n")
        );
        assert!(
            self.tried >= at_least,
            "{name}: {} arguments tried",
            self.tried
        );
    }
}

/// The value `steps` ulps away from `x` along the bit patterns of its sign (none past ±0 or ±inf).
fn ulps(x: f64, steps: i64) -> f64 {
    let bits = x.to_bits();
    let magnitude = bits & !(1u64 << 63);
    let sign = bits & (1u64 << 63);
    let moved = i64::try_from(magnitude).unwrap_or(0) + steps;
    let clamped = moved.clamp(0, 0x7ff0_0000_0000_0000);
    f64::from_bits(sign | u64::try_from(clamped).unwrap_or(0))
}

/// Every value with its neighbours, 3 ulps either side, and its negative.
fn spread(values: &[f64]) -> Vec<f64> {
    let mut out = Vec::new();
    for &v in values {
        for x in [v, -v] {
            if x.is_nan() {
                out.push(x);
                continue;
            }
            for s in -3..=3 {
                out.push(ulps(x, s));
            }
        }
    }
    out
}

/// The special values every function meets.
fn common_edges() -> Vec<f64> {
    let mut v = vec![
        0.0,
        f64::INFINITY,
        f64::NAN,
        f64::from_bits(0x7ff0_0000_0000_0001), // signalling NaN
        f64::from_bits(0x7ff8_0000_0000_0123), // quiet NaN with a payload
        f64::from_bits(0xfff8_0000_0000_0000), // negative NaN
        f64::from_bits(1),                     // smallest subnormal
        f64::from_bits(0x000f_ffff_ffff_ffff), // largest subnormal
        f64::from_bits(0x0008_0000_0000_0000),
        f64::MIN_POSITIVE,
        f64::MAX,
        f64::EPSILON,
        1.0,
        0.5,
        2.0,
        3.0,
        10.0,
        core::f64::consts::PI,
        core::f64::consts::FRAC_PI_2,
        core::f64::consts::FRAC_PI_4,
        core::f64::consts::E,
        core::f64::consts::LN_2,
        1e-300,
        1e300,
        1e-10,
        1e10,
    ];
    for k in (-1074..=1023).step_by(7) {
        v.push(libm::ldexp(1.0, k));
    }
    v.push(libm::ldexp(1.0, 1023));
    v
}

/// The doubles where the copied argument reductions switch branch: a high word with a zero low word.
fn high_words(words: &[u32]) -> Vec<f64> {
    words
        .iter()
        .map(|w| f64::from_bits(u64::from(*w) << 32))
        .collect()
}

fn trig_edges() -> Vec<f64> {
    let mut v = high_words(&[
        0x3e46_a09e,
        0x3e50_0000,
        0x3fe9_21fb,
        0x4002_d97c,
        0x400f_6a7a,
        0x4012_d97c,
        0x4015_fdbc,
        0x4019_21fb,
        0x401c_463b,
        0x4139_21fb,
        0x4170_0000,
        0x4770_0000,
        0x7fef_ffff,
        0x0010_0000,
    ]);
    // The doubles nearest to k·π/2 (the reduction is hardest next to its zeros), and far ones.
    for k in -2000..=2000 {
        v.push(f64::from(k) * core::f64::consts::FRAC_PI_2);
    }
    for k in [1u32 << 19, 1 << 20, 1 << 21, 1 << 30] {
        v.push(f64::from(k) * core::f64::consts::FRAC_PI_2);
    }
    v.extend([
        f64::from_bits(0x4009_21fb_000f_d5dd),
        6381956970095103.0 * libm::ldexp(1.0, 797), // a classic hard case of the reduction
        5.319372648326541e255,
        1e22,
        1e100,
        1e300,
    ]);
    v
}

fn exp_edges() -> Vec<f64> {
    let mut v = high_words(&[
        0x4086_232b,
        0x3fd6_2e42,
        0x3ff0_a2b2,
        0x3e30_0000,
        0x3c90_0000,
    ]);
    v.extend([
        f64::from_bits(0x4086_2e42_fefa_39ef), // ln(MAX): exp overflows above it
        f64::from_bits(0xc087_4910_d52d_3051), // exp underflows to zero below about this
        f64::from_bits(0xc086_232b_dd7a_bcd2), // exp becomes subnormal below it
        38.816242111356935,                    // expm1: the result rounds to -1 below -this
        -38.816242111356935,
        56.0,
        -56.0,
        0.34657359027997264,
        1.0397207708399179,
    ]);
    v
}

/// Unary sweep: raw bit patterns, a domain sweep, the common edges and the function's own edges.
fn unary(
    name: &str,
    ours: fn(f64) -> f64,
    theirs: fn(f64) -> f64,
    domain: &[(i32, i32, bool)],
    edges: &[f64],
    seed: u64,
) {
    let mut rng = SplitMix64::new(seed);
    let mut tally = Tally::default();
    for _ in 0..RAW {
        let x = rng.raw();
        tally.check(&[x], ours(x), theirs(x));
    }
    let per_range = DOMAIN / domain.len().max(1);
    for &(lo, hi, positive) in domain {
        for _ in 0..per_range {
            let x = rng.scaled(lo, hi, positive);
            tally.check(&[x], ours(x), theirs(x));
        }
    }
    let mut all = common_edges();
    all.extend_from_slice(edges);
    for x in spread(&all) {
        tally.check(&[x], ours(x), theirs(x));
    }
    tally.finish(name, RAW + DOMAIN);
}

/// Binary sweep: raw pairs, a domain sweep, and the cross product of the edges.
fn binary(
    name: &str,
    ours: fn(f64, f64) -> f64,
    theirs: fn(f64, f64) -> f64,
    domain: &mut dyn FnMut(&mut SplitMix64) -> (f64, f64),
    edges: &[f64],
    seed: u64,
) {
    let mut rng = SplitMix64::new(seed);
    let mut tally = Tally::default();
    for _ in 0..RAW {
        let (x, y) = (rng.raw(), rng.raw());
        tally.check(&[x, y], ours(x, y), theirs(x, y));
    }
    for _ in 0..DOMAIN {
        let (x, y) = domain(&mut rng);
        tally.check(&[x, y], ours(x, y), theirs(x, y));
    }
    for &x in edges {
        for &y in edges {
            tally.check(&[x, y], ours(x, y), theirs(x, y));
        }
    }
    tally.finish(name, RAW + DOMAIN);
}

#[test]
fn exp_matches_libm() {
    unary(
        "exp",
        caladrius_math::exp,
        libm::exp,
        &[(-60, 9, false), (-1074, -1, false)],
        &exp_edges(),
        1,
    );
}

#[test]
fn expm1_matches_libm() {
    unary(
        "expm1",
        caladrius_math::expm1,
        libm::expm1,
        &[(-60, 9, false), (-1074, -1, false)],
        &exp_edges(),
        2,
    );
}

fn erf_edges() -> Vec<f64> {
    let mut v = high_words(&[
        0x3c70_0000, // 2^-56 (erfc tiny threshold)
        0x3e30_0000, // 2^-28 (erf tiny threshold)
        0x3fd0_0000, // 0.25 (erfc split threshold)
        0x3feb_0000, // 0.84375
        0x3ff4_0000, // 1.25
        0x4006_db6d, // 1/0.35 (~2.85714)
        0x4018_0000, // 6.0 (erf saturation threshold)
        0x403c_0000, // 28.0 (erfc underflow threshold)
        0x7ff0_0000, // inf
    ]);
    v.extend([
        0.25,
        0.84375,
        1.0,
        1.25,
        1.0 / 0.35,
        6.0,
        8.0,
        27.0,
        28.0,
        28.5,
        37.0,
        40.0,
    ]);
    v
}

#[test]
fn erf_matches_libm() {
    unary(
        "erf",
        caladrius_math::erf,
        libm::erf,
        &[(-1074, -60, false), (-60, -1, false), (-1, 5, false)],
        &erf_edges(),
        15,
    );
}

#[test]
fn erfc_matches_libm() {
    unary(
        "erfc",
        caladrius_math::erfc,
        libm::erfc,
        &[(-1074, -60, false), (-60, -1, false), (-1, 5, false)],
        &erf_edges(),
        16,
    );
}

#[test]
fn log_matches_libm() {
    unary(
        "log",
        caladrius_math::log,
        libm::log,
        &[(-1074, 1023, true), (-3, 2, true)],
        &high_words(&[0x3fe6_a09e, 0x3ff6_a09e, 0x3ff0_0000]),
        3,
    );
}

#[test]
fn log10_matches_libm() {
    let mut powers: Vec<f64> = (-323..=308)
        .map(|k| format!("1e{k}").parse().unwrap_or(1.0))
        .collect();
    powers.extend(high_words(&[0x3fe6_a09e, 0x3ff6_a09e]));
    unary(
        "log10",
        caladrius_math::log10,
        libm::log10,
        &[(-1074, 1023, true), (-3, 2, true)],
        &powers,
        4,
    );
}

#[test]
fn log1p_matches_libm() {
    unary(
        "log1p",
        caladrius_math::log1p,
        libm::log1p,
        &[(-60, -1, false), (-1074, 1023, true), (-3, 3, true)],
        &high_words(&[
            0x3fda_827a,
            0xbfd2_bec4,
            0x3ca0_0000,
            0x4340_0000,
            0xbff0_0000,
        ]),
        5,
    );
}

#[test]
fn sqrt_matches_libm() {
    unary(
        "sqrt",
        caladrius_math::sqrt,
        libm::sqrt,
        &[(-1074, 1023, true)],
        &sqrt_edges(),
        6,
    );
}

#[test]
fn cbrt_matches_libm() {
    let mut cubes: Vec<f64> = (1..=1000).map(|k| f64::from(k * k * k)).collect();
    // The two hard cases of the final rounding (CORE-MATH), scaled by 8^k so that every exponent
    // reaches them.
    for hard in [0x4009_b782_23aa_307c_u64, 0x401a_202b_fc89_ddff_u64] {
        let x = f64::from_bits(hard);
        for k in -358..=340 {
            let y = libm::ldexp(x, 3 * k);
            if y.is_finite() && y != 0.0 {
                cubes.push(y);
                cubes.push(-y);
            }
        }
    }
    unary(
        "cbrt",
        caladrius_math::cbrt,
        libm::cbrt,
        &[(-1074, 1023, false), (-3, 3, false)],
        &cubes,
        7,
    );
}

/// Special values of `sqrt`: zeros, the smallest subnormal, the subnormal boundary, exact squares,
/// the largest finite number, infinities and negatives.
fn sqrt_edges() -> Vec<f64> {
    let mut v = vec![
        0.0,
        -0.0,
        f64::from_bits(1),
        f64::MIN_POSITIVE,
        f64::MAX,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -1.0,
        -f64::MIN_POSITIVE,
    ];
    v.extend((1..=1000).map(|k| f64::from(k * k)));
    v.extend((-1074..=1023).map(|e| libm::ldexp(1.0, e)));
    v
}

#[test]
fn sin_matches_libm() {
    unary(
        "sin",
        caladrius_math::sin,
        libm::sin,
        &[(-30, 3, false), (3, 30, false), (30, 1023, false)],
        &trig_edges(),
        8,
    );
}

#[test]
fn cos_matches_libm() {
    unary(
        "cos",
        caladrius_math::cos,
        libm::cos,
        &[(-30, 3, false), (3, 30, false), (30, 1023, false)],
        &trig_edges(),
        9,
    );
}

#[test]
fn acos_matches_libm() {
    unary(
        "acos",
        caladrius_math::acos,
        libm::acos,
        &[(-60, -1, false), (-1074, -60, false)],
        &high_words(&[0x3c60_0000, 0x3fe0_0000, 0x3ff0_0000]),
        10,
    );
}

#[test]
fn pow_matches_libm() {
    let edges = spread(&[
        0.0,
        0.5,
        1.0,
        1.5,
        2.0,
        3.0,
        10.0,
        f64::INFINITY,
        f64::NAN,
        f64::from_bits(0x7ff0_0000_0000_0001),
        f64::from_bits(1),
        f64::MIN_POSITIVE,
        f64::MAX,
        1023.0,
        1024.0,
        1074.0,
        1075.0,
        libm::ldexp(1.0, 31),
        libm::ldexp(1.0, 52) + 1.0,
        libm::ldexp(1.0, 53),
        libm::ldexp(1.0, 63),
        libm::ldexp(1.0, 64),
        1e300,
    ]);
    let mut domain = |rng: &mut SplitMix64| match rng.int(0, 4) {
        // x and y of moderate size, either sign
        0 => (rng.scaled(-8, 8, true), rng.scaled(-8, 8, false)),
        // a negative x with an integer y, odd or even
        1 => (-rng.scaled(-8, 8, true), f64::from(rng.int(-1100, 1100))),
        // x near 1 with a huge y: the overflow and underflow edges of the result
        2 => {
            let x = ulps(1.0, i64::from(rng.int(-4096, 4096)));
            (x, rng.scaled(40, 64, false))
        }
        // a result near overflow or in the subnormal range
        3 => (rng.scaled(-1, 1, true) + 1.0, rng.scaled(9, 11, false)),
        // y = ±0.5 and small integers against any positive x
        _ => {
            let y = [0.5, -0.5, 2.0, -2.0, 3.0, -1.0][usize::try_from(rng.int(0, 5)).unwrap_or(0)];
            (rng.scaled(-1074, 1023, true), y)
        }
    };
    binary(
        "pow",
        caladrius_math::pow,
        libm::pow,
        &mut domain,
        &edges,
        11,
    );
}

#[test]
fn hypot_matches_libm() {
    let mut edges = common_edges();
    edges.extend([libm::ldexp(1.0, 500), libm::ldexp(1.0, -500), 3.0, 4.0, 5.0]);
    let edges = spread(&edges);
    let mut domain = |rng: &mut SplitMix64| {
        let e = rng.int(-1074, 1023);
        let d = rng.int(-60, 60);
        (
            rng.scaled(e, e, false),
            rng.scaled(
                (e + d).clamp(-1074, 1023),
                (e + d).clamp(-1074, 1023),
                false,
            ),
        )
    };
    binary(
        "hypot",
        caladrius_math::hypot,
        libm::hypot,
        &mut domain,
        &edges,
        12,
    );
}

#[test]
fn ldexp_matches_libm() {
    let mut rng = SplitMix64::new(13);
    let mut tally = Tally::default();
    let check = |tally: &mut Tally, x: f64, n: i32| {
        tally.check(
            &[x, f64::from(n)],
            caladrius_math::ldexp(x, n),
            libm::ldexp(x, n),
        );
    };
    for _ in 0..RAW {
        let x = rng.raw();
        let n = match rng.int(0, 3) {
            0 => i32::from_ne_bytes(
                rng.next_u64().to_ne_bytes()[..4]
                    .try_into()
                    .unwrap_or([0; 4]),
            ),
            _ => rng.int(-2200, 2200),
        };
        check(&mut tally, x, n);
    }
    for _ in 0..DOMAIN {
        let x = rng.scaled(-1074, 1023, false);
        check(&mut tally, x, rng.int(-2200, 2200));
    }
    let edges = spread(&common_edges());
    for (i, &x) in edges.iter().enumerate() {
        // every exponent for the first values, a stride for the rest, and the i32 extremes for all
        let step = if i < 400 { 1 } else { 37 };
        for n in (-2200..=2200).step_by(step) {
            check(&mut tally, x, n);
        }
        for n in [
            i32::MIN,
            i32::MIN + 1,
            i32::MAX,
            i32::MAX - 1,
            -1075,
            -1074,
            1023,
            1024,
        ] {
            check(&mut tally, x, n);
        }
    }
    tally.finish("ldexp", RAW + DOMAIN);
}

/// The comparison itself: one ulp, the sign of a zero and a NaN against a number all count as a
/// disagreement; two NaNs of different payloads do not.
#[test]
fn the_comparison_catches_one_ulp_and_the_sign_of_a_zero() {
    assert!(same(f64::NAN, f64::from_bits(0xfff8_0000_0000_0123)));
    assert!(!same(0.0, -0.0));
    assert!(!same(f64::NAN, 1.0));
    assert!(!same(1.0, ulps(1.0, 1)));
    let mut tally = Tally::default();
    let mut rng = SplitMix64::new(14);
    for _ in 0..1000 {
        let x = rng.scaled(-10, 5, false);
        tally.check(&[x], ulps(libm::exp(x), 1), libm::exp(x));
    }
    assert_eq!(
        (tally.tried, tally.failed, tally.failures.len()),
        (1000, 1000, 10)
    );
}
