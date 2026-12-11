//! Re-exports double-double arithmetic from `caladrius-math` (moved in T-177 / caladrius-math).

pub(crate) use caladrius_math::Dd;
#[cfg(test)]
use caladrius_math::{two_prod, two_sum};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_sum_and_two_prod_are_exact() {
        let (s, e) = two_sum(1.0, 1e-20);
        assert_eq!((s, e), (1.0, 1e-20));
        // (1 + 2^-30)^2 = 1 + 2^-29 + 2^-60: the last term is the error of the product
        let x = 1.0 + caladrius_math::pow(2.0, -30.0);
        let (p, e) = two_prod(x, x);
        assert_eq!(p, 1.0 + caladrius_math::pow(2.0, -29.0));
        assert_eq!(e, caladrius_math::pow(2.0, -60.0));
    }

    /// n1² − 4·n0 for two nearly equal roots keeps its digits where plain doubles lose them.
    #[test]
    fn a_discriminant_of_nearly_equal_roots_keeps_its_digits() {
        let (k21, k31) = (1.0 + caladrius_math::pow(2.0, -20.0), 1.0);
        let n1 = Dd::sum(k21, k31);
        let n0 = Dd::product(k21, k31);
        let delta = n1.mul(n1).sub(n0.mul_f(4.0));
        // (k21 − k31)² = 2^-40 exactly
        assert_eq!(delta.value(), caladrius_math::pow(2.0, -40.0));
    }

    #[test]
    fn the_sum_of_three_terms_is_exact() {
        let t = Dd::sum(1e16, 1.0).add_f(1.0);
        assert_eq!(t.hi, 1e16 + 2.0);
        assert_eq!(t.value(), 1e16 + 2.0);
        let big = Dd::sum(1e300, 1e-300);
        assert_eq!(big.lo, 1e-300);
    }
}
