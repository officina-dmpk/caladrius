//! Powers by multiplication, the same on every machine (re-exported from `caladrius-math`).

pub(crate) use caladrius_math::{powi, sq};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_powers_are_the_plain_products() {
        let x = 1.1_f64;
        assert_eq!(powi(x, 0), 1.0);
        assert_eq!(powi(x, 1), x);
        assert_eq!(powi(x, 2), x * x);
        assert_eq!(sq(x), x * x);
        assert_eq!(powi(x, 3), x * (x * x));
        assert_eq!(powi(x, 7), x * (x * x) * ((x * x) * (x * x)));
    }

    #[test]
    fn a_negative_power_is_the_reciprocal() {
        assert_eq!(powi(2.0, -2), 0.25);
        assert_eq!(powi(10.0, -3), 1e-3);
        assert_eq!(powi(0.0, 0), 1.0);
        assert!(powi(0.0, -1).is_infinite());
        assert_eq!(powi(-2.0, 3), -8.0);
    }

    #[test]
    fn the_most_negative_exponent_is_handled() {
        assert_eq!(powi(1.0, i32::MIN), 1.0);
        assert_eq!(powi(1.0, i32::MAX), 1.0);
    }
}
