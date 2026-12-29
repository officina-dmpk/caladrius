#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unreachable,
    clippy::indexing_slicing
)]
//! Layer L0: the elementary functions the numerical crates call (`exp`, `log`, `pow`...), the same
//! bits on every platform (golden rule 10), and the double-double arithmetic of `caladrius-models`.
//!
//! The functions are adapted from the pure Rust `libm` 0.2.16 (itself from FreeBSD `msun`, `musl` and
//! CORE-MATH), with their licence notices (except `sqrt`, which delegates directly to IEEE-754
//! `f64::sqrt`, identically rounded across targets): indexing goes through `.get()`, a few helpers
//! are rewritten, and `tests/bits_against_libm.rs` checks that every one of them returns the same
//! bits as `libm` 0.2.16. Only what the workspace calls is exported. A change here that changes a
//! result changes the digest of `cargo xtask digest`: it is made on purpose, with
//! `docs/conformance.md` regenerated. No dependency, no `unsafe`.

mod dd;
mod transcendental;

pub use dd::Dd;
pub use transcendental::{
    acos, cbrt, cos, erf, erfc, exp, expm1, hypot, ldexp, log, log1p, log10, pow, sin, sqrt,
};
