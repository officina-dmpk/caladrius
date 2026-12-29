//! Pure-Rust IEEE-754 binary64 elementary functions with zero target-specific branches and zero
//! `unsafe`. Adapted from `rust-lang/libm` 0.2.16 (FreeBSD/Sun `msun`, `musl`, and CORE-MATH
//! `cbrt`), except `sqrt` which delegates directly to IEEE-754 `f64::sqrt`; see `ATTRIBUTION.md`.

// Upstream C-ported algorithms rely on hex-equivalent multi-digit float literals and IEEE
// trick expressions (e.g. `x - x` to produce quiet NaN). Preserving them verbatim keeps exact
// bit-for-bit parity across architectures.
#![allow(
    clippy::approx_constant,
    clippy::assign_op_pattern,
    clippy::eq_op,
    clippy::excessive_precision,
    clippy::explicit_counter_loop,
    clippy::needless_borrow,
    clippy::needless_late_init
)]

mod acos;
mod cbrt;
mod cos;
mod erf;
mod exp;
mod expm1;
mod floor;
mod fma;
mod hypot;
mod k_cos;
mod k_sin;
mod log;
mod log10;
mod log1p;
mod pow;
mod rem_pio2;
mod rem_pio2_large;
mod scalbn;
mod sin;
mod sqrt;

pub use acos::acos;
pub use cbrt::cbrt;
pub use cos::cos;
pub use erf::{erf, erfc};
pub use exp::exp;
pub use expm1::expm1;
pub use hypot::hypot;
pub use log::log;
pub use log1p::log1p;
pub use log10::log10;
pub use pow::pow;
pub use scalbn::ldexp;
pub use sin::sin;
pub use sqrt::sqrt;

// Internal helpers of the functions above, not exported: nothing outside this crate calls them.
use floor::floor;
use fma::fma;
use k_cos::k_cos;
use k_sin::k_sin;
use rem_pio2::rem_pio2;
use rem_pio2_large::rem_pio2_large;
use scalbn::scalbn;

#[inline]
pub(crate) fn fabs(x: f64) -> f64 {
    f64::from_bits(x.to_bits() & (u64::MAX >> 1))
}

#[inline]
pub(crate) fn get_high_word(x: f64) -> u32 {
    (x.to_bits() >> 32) as u32
}

#[inline]
pub(crate) fn with_set_high_word(f: f64, hi: u32) -> f64 {
    let mut tmp = f.to_bits();
    tmp &= 0x0000_0000_ffff_ffff;
    tmp |= u64::from(hi) << 32;
    f64::from_bits(tmp)
}

#[inline]
pub(crate) fn with_set_low_word(f: f64, lo: u32) -> f64 {
    let mut tmp = f.to_bits();
    tmp &= 0xffff_ffff_0000_0000;
    tmp |= u64::from(lo);
    f64::from_bits(tmp)
}
