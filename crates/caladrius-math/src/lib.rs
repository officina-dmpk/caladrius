#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unreachable,
    clippy::indexing_slicing
)]
//! Layer L0: pure-Rust deterministic mathematical primitives with zero external dependencies and zero
//! `unsafe` code, guaranteeing bit-identical outputs across x86_64, aarch64, and `wasm32`.

pub mod arith;
pub mod bubble;
pub mod dd;
pub mod philox;
pub mod transcendental;

#[cfg(test)]
mod tests;

pub use arith::{canon_zero, clamp, max, min, powi, sq};
pub use bubble::{Bubble, CovariateBubble, HeteroBubble, ShrinkageRule};
pub use dd::{Dd, fast_two_sum, two_prod, two_sum};
pub use philox::Philox4x32;
pub use transcendental::{
    acos, cbrt, cos, exp, expm1, floor, fma, hypot, ldexp, log, log1p, log10, pow, scalbn, sin,
    sqrt,
};
