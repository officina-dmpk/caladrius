#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use caladrius_popnca::{PeakPolicy, ResidualPolicy, Route, run};
use caladrius_testkit::Tolerance;
use common::{assert_close, build_cohort_input, oracles};

const GEOM_COMPAT_EPS: f64 = 1e-12;
const ORIGIN_PROBE_TIME: f64 = 1e-5;

fn linspace(start: f64, end: f64, n: usize) -> Vec<f64> {
    if n <= 1 {
        return vec![start];
    }
    let denom = (n - 1) as f64;
    (0..n)
        .map(|i| start + (end - start) * ((i as f64) / denom))
        .collect()
}

fn simpson(times: &[f64], concs: &[f64]) -> f64 {
    let n = times.len();
    assert!(n >= 3 && n % 2 == 1 && n == concs.len());
    let h = times[1] - times[0];
    let mut sum = concs[0] + concs[n - 1];
    for (i, &c) in concs.iter().enumerate().take(n - 1).skip(1) {
        let coeff = if i % 2 == 1 { 4.0 } else { 2.0 };
        sum += coeff * c;
    }
    sum * h / 3.0
}

#[test]
fn curve_origin_positivity_and_c0_plus_invariants() {
    let db = oracles();
    for (bundle, peak) in [
        (&db.annexe_a_iv, PeakPolicy::V3Only),
        (&db.annexe_a_oral, PeakPolicy::C3Extravascular),
        (&db.cell30_l1, PeakPolicy::C3Extravascular),
    ] {
        let mut input = build_cohort_input(
            &bundle.input,
            None,
            ResidualPolicy::Historical,
            peak,
            false,
            bundle.ci_seed,
        );
        let t_scale = bundle.v3.t_scale;
        let mut eval = vec![0.0, ORIGIN_PROBE_TIME];
        eval.extend(linspace(0.01 * t_scale, 2.0 * t_scale, 200));
        input.t_eval = eval;

        let out = run(&input).unwrap();
        assert!(!out.cohort_fail);

        for (i, s) in out.subjects.iter().enumerate() {
            // P14 convention: u == 0 evaluates strictly to 0.0 even for IV bolus
            assert_eq!(s.curve_v3[0].time, 0.0);
            assert_eq!(s.curve_v3[0].conc, 0.0, "subj {i} V3 at t=0 must be 0");
            for pt in &s.curve_v3 {
                assert!(pt.conc.is_finite() && pt.conc >= 0.0, "subj {i} V3 non-neg");
            }

            let pk_v3 = s.peak_v3.unwrap();
            assert!(pk_v3.c_0_plus.is_finite() && pk_v3.c_0_plus >= 0.0);
            if input.route == Route::IvBolus {
                assert!(pk_v3.c_0_plus > 0.0, "IV C(0+) should be positive");
            }

            if let Some(c3_curve) = &s.curve_c3 {
                assert_eq!(c3_curve[0].time, 0.0);
                assert_eq!(c3_curve[0].conc, 0.0, "subj {i} C3 at t=0 must be 0");
                let pk_c3 = s.peak_c3.unwrap();
                assert_eq!(pk_c3.c_0_plus, 0.0, "C3 C(0+) must be identically 0.0");
                // Right-limit continuity at t -> 0+
                assert!(
                    c3_curve[1].conc < 0.05 * pk_c3.cmax,
                    "subj {i} C3 should approach 0 smoothly as t -> 0+: {}",
                    c3_curve[1].conc
                );
                for pt in c3_curve {
                    assert!(pt.conc.is_finite() && pt.conc >= 0.0, "subj {i} C3 non-neg");
                }
            }
        }
    }
}

#[test]
fn analytical_auc_matches_dense_quadrature_without_double_dose_scaling() {
    let db = oracles();
    for (bundle, peak) in [
        (&db.annexe_a_iv, PeakPolicy::V3Only),
        (&db.annexe_a_oral, PeakPolicy::C3Extravascular),
        (&db.cell30_l1, PeakPolicy::C3Extravascular),
    ] {
        let mut input = build_cohort_input(
            &bundle.input,
            None,
            ResidualPolicy::Historical,
            peak,
            false,
            bundle.ci_seed,
        );
        let t_scale = bundle.v3.t_scale;
        // Piecewise uniform grid resolving fast boundary-layer rates (r_+ up to 250) and long tails
        let g_early = linspace(0.0, 0.05 * t_scale, 2001);
        let g_mid = linspace(0.05 * t_scale, t_scale, 2001);
        let g_tail = linspace(t_scale, 30.0 * t_scale, 4001);
        let n1 = g_early.len();
        let n2 = g_mid.len();
        let n3 = g_tail.len();
        let mut eval = Vec::with_capacity(n1 + n2 + n3);
        eval.extend_from_slice(&g_early);
        eval.extend_from_slice(&g_mid);
        eval.extend_from_slice(&g_tail);
        input.t_eval = eval;

        let out = run(&input).unwrap();
        for (i, s) in out.subjects.iter().enumerate() {
            let auc_inf = s.auc_inf.unwrap();
            let auc_last = s.auc_last.unwrap();
            assert!(auc_inf >= auc_last, "subj {i}: auc_inf >= auc_last");

            // All subjects here have t_last == t_scale; check trapezoidal integral matches auc_last
            assert_close(s.t_last, t_scale, Tolerance::POPNCA_EXACT, "t_last");
            let pk_v3 = s.peak_v3.unwrap();
            let mut c_early: Vec<f64> = s.curve_v3[..n1].iter().map(|p| p.conc).collect();
            c_early[0] = pk_v3.c_0_plus;
            let c_mid: Vec<f64> = s.curve_v3[n1..n1 + n2].iter().map(|p| p.conc).collect();
            let c_tail: Vec<f64> = s.curve_v3[n1 + n2..].iter().map(|p| p.conc).collect();

            let quad_early = simpson(&g_early, &c_early);
            let quad_mid = simpson(&g_mid, &c_mid);
            let quad_tail = simpson(&g_tail, &c_tail);

            let quad_last = quad_early + quad_mid;
            assert_close(
                quad_last,
                auc_last,
                Tolerance::POPNCA_PARITY_V3,
                &format!("{} subj {i} quad auc_last", bundle.name),
            );

            let quad_inf = quad_last + quad_tail;
            assert_close(
                quad_inf,
                auc_inf,
                Tolerance::POPNCA_PARITY_V3,
                &format!("{} subj {i} quad auc_inf", bundle.name),
            );
        }
    }
}

#[test]
fn peak_grids_81_1601_and_3201_discretization_match_curve_evaluations() {
    let db = oracles();
    let bundle = &db.annexe_a_oral;
    let t_scale = bundle.v3.t_scale;

    let g81 = linspace(0.0, t_scale, 81);
    let g1601 = linspace(0.0, t_scale, 1601);
    let g3201 = linspace(0.0, t_scale, 3201);

    let mut input = build_cohort_input(
        &bundle.input,
        None,
        ResidualPolicy::Historical,
        PeakPolicy::C3Extravascular,
        false,
        bundle.ci_seed,
    );
    input.t_eval = [g81.as_slice(), g1601.as_slice(), g3201.as_slice()].concat();

    let out = run(&input).unwrap();
    let n81 = g81.len();
    let n1601 = g1601.len();

    for (i, s) in out.subjects.iter().enumerate() {
        let pk3 = s.peak_v3.unwrap();
        assert_eq!(pk3.grid_len, 81);
        assert_close(pk3.horizon, t_scale, Tolerance::POPNCA_EXACT, "v3 horizon");

        let v3_81 = &s.curve_v3[..n81];
        let mut best_idx = 0;
        let mut best_val = -1.0_f64;
        for (idx, pt) in v3_81.iter().enumerate() {
            if pt.conc > best_val {
                best_val = pt.conc;
                best_idx = idx;
            }
        }
        assert_close(
            pk3.cmax,
            best_val,
            Tolerance::POPNCA_EXACT,
            &format!("subj {i} v3 peak_81"),
        );
        assert_close(
            pk3.tmax.unwrap(),
            g81[best_idx],
            Tolerance::POPNCA_EXACT,
            &format!("subj {i} v3 tmax_81"),
        );

        let c3_curve = s.curve_c3.as_ref().unwrap();
        let pk_c3 = s.peak_c3.unwrap();
        assert_eq!(pk_c3.grid_len, 1601);
        assert_close(
            pk_c3.horizon,
            t_scale,
            Tolerance::POPNCA_EXACT,
            "c3 horizon",
        );

        let c3_1601 = &c3_curve[n81..n81 + n1601];
        let mut best_c3_idx = 0;
        let mut best_c3_val = -1.0_f64;
        for (idx, pt) in c3_1601.iter().enumerate() {
            if pt.conc > best_c3_val {
                best_c3_val = pt.conc;
                best_c3_idx = idx;
            }
        }
        assert_close(
            pk_c3.cmax,
            best_c3_val,
            Tolerance::POPNCA_EXACT,
            &format!("subj {i} c3 peak_1601"),
        );
        assert_close(
            pk_c3.tmax.unwrap(),
            g1601[best_c3_idx],
            Tolerance::POPNCA_EXACT,
            &format!("subj {i} c3 tmax_1601"),
        );

        let c3_3201 = &c3_curve[n81 + n1601..];
        let max_3201 = c3_3201.iter().map(|p| p.conc).fold(0.0_f64, f64::max);
        let expected_disc_abs = (max_3201 - pk_c3.cmax).abs();
        assert_close(
            pk_c3.discretization_abs_err.unwrap(),
            expected_disc_abs,
            Tolerance::POPNCA_EXACT,
            &format!("subj {i} c3 disc_abs"),
        );
        assert!(pk_c3.cmax >= pk_c3.cmax_81);

        let gap = s.auc_last.unwrap() - s.t_last * pk_c3.cmax;
        assert_close(
            s.compatibility_gap.unwrap(),
            gap,
            Tolerance::POPNCA_EXACT,
            &format!("subj {i} compat_gap"),
        );
        let expected_ok = gap <= GEOM_COMPAT_EPS;
        assert_eq!(s.geom_compat_ok, Some(expected_ok));
    }
}

#[test]
fn trace_rates_student_t_and_population_summary_identities() {
    let db = oracles();
    for (bundle, expected_t975) in [
        (&db.annexe_a_iv, 3.182_446_305_283_704_6),
        (&db.annexe_a_oral, 3.182_446_305_283_704_6),
        (&db.cell30_l1, 2.093_024_054_408_33),
    ] {
        let input = build_cohort_input(
            &bundle.input,
            None,
            ResidualPolicy::Historical,
            PeakPolicy::C3Extravascular,
            false,
            bundle.ci_seed,
        );
        let out = run(&input).unwrap();
        let n = out.subjects.len();

        // 8 geometric rates from r_lo to r_hi
        let r_lo = out.trace.r_lo.unwrap();
        let r_hi = out.trace.r_hi.unwrap();
        assert_eq!(out.trace.rates.len(), 8);
        for (j, &rj) in out.trace.rates.iter().enumerate() {
            let expected = r_lo * caladrius_math::pow(r_hi / r_lo, (j as f64) / 7.0);
            assert_close(rj, expected, Tolerance::POPNCA_EXACT, &format!("rate[{j}]"));
        }

        // Student-t quantile from Annexe A table
        assert_close(
            out.population.t_quantile_975.unwrap(),
            expected_t975,
            Tolerance::POPNCA_EXACT,
            "t_quantile_975",
        );

        // Population arithmetic mean & CI = mean +/- t * sd / sqrt(N)
        let auc_infs: Vec<f64> = out.subjects.iter().map(|s| s.auc_inf.unwrap()).collect();
        let auc_lasts: Vec<f64> = out.subjects.iter().map(|s| s.auc_last.unwrap()).collect();
        let mean_inf = auc_infs.iter().sum::<f64>() / (n as f64);
        let mean_last = auc_lasts.iter().sum::<f64>() / (n as f64);
        let sd_inf = caladrius_math::sqrt(
            auc_infs
                .iter()
                .map(|&v| (v - mean_inf) * (v - mean_inf))
                .sum::<f64>()
                / ((n - 1) as f64),
        );
        let se_inf = sd_inf / caladrius_math::sqrt(n as f64);

        assert_close(
            out.population.auc_inf_mean.unwrap(),
            mean_inf,
            Tolerance::POPNCA_EXACT,
            "auc_inf_mean",
        );
        assert_close(
            out.population.auc_last_mean.unwrap(),
            mean_last,
            Tolerance::POPNCA_EXACT,
            "auc_last_mean",
        );
        let pop_ci = out.population.auc_inf_ci95.unwrap();
        assert_close(
            pop_ci.lo,
            mean_inf - expected_t975 * se_inf,
            Tolerance::POPNCA_EXACT,
            "pop_ci.lo",
        );
        assert_close(
            pop_ci.hi,
            mean_inf + expected_t975 * se_inf,
            Tolerance::POPNCA_EXACT,
            "pop_ci.hi",
        );

        // Diagnostic bounds
        assert!(out.population.d_eff.unwrap() > 0.0);
        for s in &out.subjects {
            let pi = s.part_info.unwrap();
            assert!(pi.is_finite() && pi <= 1.0);
            assert!(s.d_mahal2.unwrap() >= 0.0);
            assert!(s.pwres_max.unwrap() >= 0.0);
        }
    }
}
