#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use caladrius_popnca::{
    PeakPolicy, PeakStatus, ResidualPolicy, Route, run, run_with_normal_draws,
    run_with_perturbations,
};
use caladrius_testkit::Tolerance;
use common::{
    CohortBundle, assert_close, assert_v3_outputs_bit_identical, build_cohort_input, oracles,
};

fn verify_c3_bundle(bundle: &CohortBundle, route_override: Option<Route>) {
    let v3_in = build_cohort_input(
        &bundle.input,
        route_override,
        ResidualPolicy::Historical,
        PeakPolicy::V3Only,
        false,
        bundle.ci_seed,
    );
    let c3_in = build_cohort_input(
        &bundle.input,
        route_override,
        ResidualPolicy::Historical,
        PeakPolicy::C3Extravascular,
        false,
        bundle.ci_seed,
    );

    let out_v3 = run(&v3_in).unwrap();
    let out_c3 = run(&c3_in).unwrap();
    assert!(!out_v3.cohort_fail);
    assert!(!out_c3.cohort_fail);

    // Strict bit-for-bit invariance of all V3 outputs when enabling C3Extravascular
    assert_v3_outputs_bit_identical(&out_v3, &out_c3);

    let c3_oracle = bundle.c3.as_ref().expect("c3 oracle present");
    let tol = Tolerance::POPNCA_PARITY_C3;
    let n = out_c3.subjects.len();

    assert_close(
        out_c3.population.bonferroni_width_mult.unwrap(),
        c3_oracle.bonferroni_width_mult,
        tol,
        &format!("{} bonferroni_width_mult", bundle.name),
    );

    if c3_in.route == Route::IvBolus {
        assert_eq!(out_c3.trace.c3_algorithm, None);
        for (i, s) in out_c3.subjects.iter().enumerate() {
            assert_eq!(s.peak_status, PeakStatus::NotApplicable, "subj {i}");
            assert!(s.peak_c3.is_none());
            assert!(s.curve_c3.is_none());
            assert!(s.compatibility_gap.is_none());
            assert_eq!(s.geom_compat_ok, Some(true));
        }
        return;
    }

    assert_eq!(
        out_c3.trace.c3_algorithm.as_deref(),
        Some("c3_norm_bat_erl")
    );
    let preds_c3_oracle = c3_oracle.preds_eval_c3.as_ref().unwrap();

    for (i, (s, exp_curve)) in out_c3
        .subjects
        .iter()
        .zip(preds_c3_oracle.iter())
        .enumerate()
        .take(n)
    {
        assert_eq!(s.peak_status, PeakStatus::Computed);
        let pk3 = s.peak_c3.unwrap();
        assert_eq!(pk3.grid_len, 1601);
        assert_eq!(pk3.c_0_plus, 0.0);

        assert_close(
            pk3.cmax,
            c3_oracle.c_max_fine[i],
            tol,
            &format!("{} subj {i} c_max_fine", bundle.name),
        );
        assert_close(
            pk3.tmax.unwrap(),
            c3_oracle.t_max_fine[i],
            tol,
            &format!("{} subj {i} t_max_fine", bundle.name),
        );
        assert_close(
            pk3.cmax_81,
            c3_oracle.c_max_81[i],
            tol,
            &format!("{} subj {i} c_max_81", bundle.name),
        );
        assert_close(
            pk3.tmax_81.unwrap(),
            c3_oracle.t_max_81[i],
            tol,
            &format!("{} subj {i} t_max_81", bundle.name),
        );
        assert_close(
            s.compatibility_gap.unwrap(),
            c3_oracle.compatibility_gap[i],
            tol,
            &format!("{} subj {i} compat_gap", bundle.name),
        );
        assert_eq!(
            s.geom_compat_ok,
            Some(c3_oracle.geom_compat_ok[i]),
            "{} subj {i} geom_compat_ok",
            bundle.name
        );
        assert_close(
            s.bonferroni_width_mult.unwrap(),
            c3_oracle.bonferroni_width_mult,
            tol,
            &format!("{} subj {i} bonf", bundle.name),
        );

        let curve_c3 = s.curve_c3.as_ref().unwrap();
        for (j, (pt, &exp_c)) in curve_c3.iter().zip(exp_curve.iter()).enumerate() {
            assert_close(
                pt.conc,
                exp_c,
                tol,
                &format!("{} subj {i} preds_c3[{j}]", bundle.name),
            );
        }

        // Native Rust RNG produces finite, well-formed C3 CIs around cmax_81
        let ci = pk3.ci95.unwrap();
        assert!(
            ci.lo.is_finite()
                && ci.hi.is_finite()
                && ci.lo > 0.0
                && ci.lo < pk3.cmax_81
                && pk3.cmax_81 < ci.hi,
            "{} subj {i} native C3 CI invalid: {:?} vs {}",
            bundle.name,
            ci,
            pk3.cmax_81
        );
    }

    // Inject Python-exported perturbations (v3_deltas, c3_deltas) -> exact CI parity
    if let (Some(v3_d), Some(c3_d)) = (&bundle.v3.deltas, &c3_oracle.deltas) {
        let out_p = run_with_perturbations(&c3_in, v3_d, Some(c3_d)).unwrap();
        for i in 0..n {
            let ci = out_p.subjects[i].peak_c3.unwrap().ci95.unwrap();
            assert_close(
                ci.lo,
                c3_oracle.c_max_ci_lo[i],
                tol,
                &format!("{} subj {i} c3 ci_pert lo", bundle.name),
            );
            assert_close(
                ci.hi,
                c3_oracle.c_max_ci_hi[i],
                tol,
                &format!("{} subj {i} c3 ci_pert hi", bundle.name),
            );
        }
    }

    // Inject Python-exported standard normal draws -> finite CIs & bit-identical point estimates
    if let (Some(v3_e), Some(c3_e)) = (&bundle.v3.eps, &c3_oracle.eps) {
        let out_e = run_with_normal_draws(&c3_in, v3_e, Some(c3_e)).unwrap();
        for i in 0..n {
            let pk = out_e.subjects[i].peak_c3.unwrap();
            assert_eq!(
                pk.cmax.to_bits(),
                out_c3.subjects[i].peak_c3.unwrap().cmax.to_bits()
            );
            let ci = pk.ci95.unwrap();
            assert!(ci.lo > 0.0 && ci.lo < pk.cmax_81 && pk.cmax_81 < ci.hi);
        }
    }
}

#[test]
fn parity_c3_extravascular_and_iv_across_annexe_a_and_level2_cells() {
    let db = oracles();
    verify_c3_bundle(&db.annexe_a_iv, None);
    verify_c3_bundle(&db.annexe_a_oral, None);
    verify_c3_bundle(&db.cell30_l1, None);
    verify_c3_bundle(&db.cell30_l2, None);
    verify_c3_bundle(&db.cell28_l2, None);
    verify_c3_bundle(&db.cell18_l2, None);
    verify_c3_bundle(&db.cell18_l2, Some(Route::Subcutaneous));
    verify_c3_bundle(&db.cell34_l2, None);
    verify_c3_bundle(&db.cell05_l2, None);
}
