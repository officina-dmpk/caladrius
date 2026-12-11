use super::*;

fn eq_bits(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits()
}

#[test]
fn canonical_zero_and_min_max_clamp() {
    assert!(eq_bits(canon_zero(-0.0), 0.0));
    assert!(eq_bits(canon_zero(0.0), 0.0));
    assert!(eq_bits(min(-0.0, 0.0), 0.0));
    assert!(eq_bits(min(0.0, -0.0), 0.0));
    assert!(eq_bits(max(-0.0, 0.0), 0.0));
    assert!(eq_bits(max(0.0, -0.0), 0.0));
    assert!(eq_bits(clamp(-0.0, -1.0, 1.0), 0.0));
    assert!(min(1.0, f64::NAN).is_nan());
    assert!(max(f64::NAN, 1.0).is_nan());
    assert!(clamp(f64::NAN, 0.0, 1.0).is_nan());
}

#[test]
fn transcendental_specials_and_hard_rounding_cases() {
    assert!(eq_bits(exp(0.0), 1.0));
    assert!(eq_bits(expm1(-0.0), -0.0));
    assert!((expm1(1e-12) - 1e-12).abs() < 1e-23);
    assert!(eq_bits(log(1.0), 0.0));
    assert!(eq_bits(log10(1000.0), 3.0));
    assert!(eq_bits(log1p(-0.0), -0.0));
    assert!(eq_bits(pow(-0.0, 3.0), -0.0));
    assert!(eq_bits(pow(2.0, 20.0), f64::from(1u32 << 20)));
    assert!(eq_bits(sin(-0.0), -0.0));
    assert!(eq_bits(cos(0.0), 1.0));
    assert!(eq_bits(acos(1.0), 0.0));
    assert!(eq_bits(hypot(3.0, 4.0), 5.0));
    assert!(eq_bits(hypot(3e300, 4e300), 5e300));
    assert!(eq_bits(ldexp(1.5, 4), 24.0));
    assert!(eq_bits(sqrt(0.0), 0.0));
    assert!(eq_bits(sqrt(-0.0), -0.0));
    assert!(eq_bits(sqrt(2.25), 1.5));
    assert!(sqrt(-1.0).is_nan());
    assert!(eq_bits(floor(-1.25), -2.0));

    // Exact CORE-MATH cbrt regression from rust-lang/libm test suite.
    assert!(eq_bits(
        cbrt(f64::from_bits(0xf7f7_92b2_8f60_0000)),
        f64::from_bits(0xd29c_e686_55d9_62f3)
    ));
    // Hard-to-round cbrt case resolved by software FMA refinement.
    assert!(eq_bits(
        cbrt(f64::from_bits(0x4009_b782_23aa_307c)),
        f64::from_bits(0x3ff7_9d15_d0e8_d59c)
    ));
    // Exact FMA cancellation recovery (x*y + z when x*y ~ -z).
    let a = 1.0 + f64::from_bits(0x3cb0_0000_0000_0000); // 1 + 2^-52
    let fma_res = fma(a, a, -1.0);
    assert!(eq_bits(fma_res, f64::from_bits(0x3cc0_0000_0000_0000)));
}

#[test]
fn philox4x32_determinism_and_distributions() {
    // Verified standard Philox4x32-10 output for all-zero key/counter (Salmon et al. 2011).
    let zero_block = Philox4x32::block([0, 0, 0, 0], [0, 0]);
    assert_eq!(
        zero_block,
        [0x6627_e8d5, 0xe169_c58d, 0xbc57_ac4c, 0x9b00_dbd8]
    );

    let mut rng_a = Philox4x32::new(42, 7);
    let mut rng_b = Philox4x32::new(42, 7);
    for _ in 0..32 {
        let u = rng_a.uniform_open01();
        assert!(u > 0.0 && u < 1.0);
        assert!(eq_bits(u, rng_b.uniform_open01()));
        let (z0, z1) = rng_a.normal_pair();
        let (w0, w1) = rng_b.normal_pair();
        assert!(z0.is_finite() && z1.is_finite());
        assert!(eq_bits(z0, w0));
        assert!(eq_bits(z1, w1));
    }
}

#[test]
fn bubble_scale_cancellation_remove_merge_and_loo() {
    let shift = 1.0e9;
    let offsets = [1.0, 2.0, 3.0, 4.0, 5.0];
    let mut full = Bubble::new();
    for &dx in &offsets {
        assert!(full.insert(shift + dx));
    }

    assert_eq!(full.count(), 5);
    assert!((full.mean().unwrap_or(0.0) - (shift + 3.0)).abs() < 1e-12);
    // Population variance of {1,2,3,4,5} is 2.0, sample unbiased variance is 2.5.
    assert!((full.variance_mle().unwrap_or(0.0) - 2.0).abs() < 1e-6);
    assert!((full.variance_unbiased().unwrap_or(0.0) - 2.5).abs() < 1e-6);

    // Order-independent federated split and merge.
    let mut left = Bubble::new();
    let mut right = Bubble::new();
    for &dx in [offsets.first(), offsets.get(1), offsets.get(2)]
        .into_iter()
        .flatten()
    {
        assert!(left.insert(shift + dx));
    }
    for &dx in [offsets.get(3), offsets.get(4)].into_iter().flatten() {
        assert!(right.insert(shift + dx));
    }
    let merged = left.merge(&right);
    assert!((merged.variance_mle().unwrap_or(0.0) - 2.0).abs() < 1e-6);
    assert_eq!(merged.unmerge(&left).map(|r| r.count()), Some(2));

    // Exact O(1) LOO equals fresh accumulator without element i.
    let target = shift + 2.0;
    let loo_fast = full
        .loo_estimate(target, 0.5, ShrinkageRule::Buhlmann)
        .unwrap_or(f64::NAN);
    let mut manual = Bubble::new();
    for &dx in &offsets {
        if (dx - 2.0).abs() > 0.0 {
            assert!(manual.insert(shift + dx));
        }
    }
    let loo_manual = manual
        .estimate(target, 0.5, ShrinkageRule::Buhlmann)
        .unwrap_or(f64::NAN);
    assert!((loo_fast - loo_manual).abs() < 1e-12);

    // Remove back to empty clears accumulators.
    for &dx in &offsets {
        assert!(full.remove(shift + dx));
    }
    assert_eq!(full, Bubble::new());
    assert!(!full.remove(1.0));
}

#[test]
fn hetero_bubble_dersimonian_laird() {
    let studies = [(1.2, 0.04), (1.8, 0.05), (2.4, 0.08), (1.5, 0.03)];
    let mut hb = HeteroBubble::new();
    for &(y, r) in &studies {
        assert!(hb.insert(y, r));
    }
    let (mu_fe, _se) = hb.fixed_effects_mean().unwrap_or((0.0, 0.0));
    let w_sum: f64 = studies.iter().map(|&(_, r)| 1.0 / r).sum();
    let w2_sum: f64 = studies.iter().map(|&(_, r)| 1.0 / (r * r)).sum();
    let expected_mu: f64 = studies.iter().map(|&(y, r)| y / r).sum::<f64>() / w_sum;
    let expected_q: f64 = studies
        .iter()
        .map(|&(y, r)| (y - expected_mu) * (y - expected_mu) / r)
        .sum();
    let expected_tau2 = max(0.0, (expected_q - 3.0) / (w_sum - w2_sum / w_sum));

    assert!((mu_fe - expected_mu).abs() < 1e-14);
    assert!((hb.q_stat().unwrap_or(-1.0) - expected_q).abs() < 1e-12);
    assert!((hb.tau2().unwrap_or(-1.0) - expected_tau2).abs() < 1e-12);
    let k0 = hb.shrinkage_for(0.04).unwrap_or(-1.0);
    assert!((k0 - expected_tau2 / (expected_tau2 + 0.04)).abs() < 1e-12);
}

#[test]
fn covariate_bubble_woodbury_matches_refit() {
    let rows = [
        ([1.0, 0.0, 1.0], 2.1),
        ([1.0, 1.0, 0.0], 3.4),
        ([1.0, 2.0, 1.0], 5.2),
        ([1.0, 3.0, 2.0], 7.9),
        ([1.0, 4.0, 1.0], 9.0),
        ([1.0, 5.0, 3.0], 12.1),
    ];
    let mut cov = CovariateBubble::new(3, 1e-6);
    for &(ref x, y) in &rows {
        assert!(cov.insert(x, y));
    }
    let leverage_sum: f64 = rows.iter().filter_map(|(x, _)| cov.leverage(x)).sum();
    // Trace of ridge hat matrix approaches p = 3 for tiny ridge.
    assert!((leverage_sum - 3.0).abs() < 1e-5);

    for (drop_idx, &(ref x_i, y_i)) in rows.iter().enumerate() {
        let fast_pred = cov.loo_predict(x_i, y_i).unwrap_or(f64::NAN);
        let mut refit = CovariateBubble::new(3, 1e-6);
        for (j, &(ref x_j, y_j)) in rows.iter().enumerate() {
            if j != drop_idx {
                assert!(refit.insert(x_j, y_j));
            }
        }
        let slow_pred = refit.predict(x_i).unwrap_or(f64::NAN);
        assert!(
            (fast_pred - slow_pred).abs() < 1e-11,
            "drop {drop_idx}: {fast_pred} vs {slow_pred}"
        );
    }
}
