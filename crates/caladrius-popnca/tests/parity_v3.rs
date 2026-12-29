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

fn verify_v3_bundle(bundle: &CohortBundle, route_override: Option<Route>) {
    let input = build_cohort_input(
        &bundle.input,
        route_override,
        ResidualPolicy::Historical,
        PeakPolicy::V3Only,
        false,
        bundle.ci_seed,
    );
    let out = run(&input).unwrap();
    assert!(!out.cohort_fail, "{} should not fail", bundle.name);

    let tol = Tolerance::POPNCA_PARITY_V3;
    let v3 = &bundle.v3;
    let n = out.subjects.len();

    assert_close(
        out.trace.y_scale.unwrap(),
        v3.y_scale,
        tol,
        &format!("{} y_scale", bundle.name),
    );
    assert_close(
        out.trace.t_scale,
        v3.t_scale,
        tol,
        &format!("{} t_scale", bundle.name),
    );
    assert_close(
        out.trace.r_lo.unwrap(),
        v3.r_min_u,
        tol,
        &format!("{} r_lo", bundle.name),
    );
    assert_close(
        out.trace.r_hi.unwrap(),
        v3.r_max_u,
        tol,
        &format!("{} r_hi", bundle.name),
    );
    for (j, (&actual, &expected)) in out.trace.rates.iter().zip(v3.rates.iter()).enumerate() {
        assert_close(actual, expected, tol, &format!("{} rate[{j}]", bundle.name));
    }

    assert_close(
        out.population.d_eff.unwrap(),
        v3.d_eff,
        tol,
        &format!("{} d_eff", bundle.name),
    );
    let pop_inf = out.population.auc_inf_ci95.unwrap();
    assert_close(
        out.population.auc_inf_mean.unwrap(),
        v3.ci_pop_auc_inf[0],
        tol,
        &format!("{} pop auc_inf mean", bundle.name),
    );
    assert_close(
        pop_inf.lo,
        v3.ci_pop_auc_inf[1],
        tol,
        &format!("{} pop auc_inf lo", bundle.name),
    );
    assert_close(
        pop_inf.hi,
        v3.ci_pop_auc_inf[2],
        tol,
        &format!("{} pop auc_inf hi", bundle.name),
    );

    let pop_last = out.population.auc_last_ci95.unwrap();
    assert_close(
        out.population.auc_last_mean.unwrap(),
        v3.ci_pop_auc_0_last[0],
        tol,
        &format!("{} pop auc_last mean", bundle.name),
    );
    assert_close(
        pop_last.lo,
        v3.ci_pop_auc_0_last[1],
        tol,
        &format!("{} pop auc_last lo", bundle.name),
    );
    assert_close(
        pop_last.hi,
        v3.ci_pop_auc_0_last[2],
        tol,
        &format!("{} pop auc_last hi", bundle.name),
    );

    for i in 0..n {
        let s = &out.subjects[i];
        assert!(!s.failed);
        assert_close(
            s.auc_inf.unwrap(),
            v3.auc_inf[i],
            tol,
            &format!("{} subj {i} auc_inf", bundle.name),
        );
        assert_close(
            s.auc_last.unwrap(),
            v3.auc_0_last[i],
            tol,
            &format!("{} subj {i} auc_last", bundle.name),
        );
        let pk = s.peak_v3.unwrap();
        assert_close(
            pk.cmax,
            v3.c_max[i],
            tol,
            &format!("{} subj {i} cmax_v3", bundle.name),
        );
        assert_close(
            pk.tmax.unwrap(),
            v3.t_max[i],
            tol,
            &format!("{} subj {i} tmax_v3", bundle.name),
        );
        assert_close(
            pk.c_0_plus,
            v3.c_0_plus[i],
            tol,
            &format!("{} subj {i} c_0_plus", bundle.name),
        );
        assert_close(
            s.t_half.unwrap(),
            v3.t_half[i],
            tol,
            &format!("{} subj {i} t_half", bundle.name),
        );
        assert_close(
            s.part_info.unwrap(),
            v3.part_info[i],
            tol,
            &format!("{} subj {i} part_info", bundle.name),
        );
        assert_close(
            s.d_mahal2.unwrap(),
            v3.d_mahal2[i],
            tol,
            &format!("{} subj {i} d_mahal2", bundle.name),
        );
        assert_close(
            s.pwres_max.unwrap(),
            v3.pwres_max[i],
            tol,
            &format!("{} subj {i} pwres_max", bundle.name),
        );

        for (t_idx, (pt, &exp_c)) in s.curve_v3.iter().zip(v3.preds_eval[i].iter()).enumerate() {
            assert_close(
                pt.conc,
                exp_c,
                tol,
                &format!("{} subj {i} preds_eval[{t_idx}]", bundle.name),
            );
        }

        // Native Rust RNG produces finite, well-ordered 95% CIs
        let auc_ci = s.auc_inf_ci95.unwrap();
        let cm_ci = pk.ci95.unwrap();
        let th_ci = s.t_half_ci95.unwrap();
        for (ci, est, cname) in [
            (auc_ci, s.auc_inf.unwrap(), "auc_inf"),
            (cm_ci, pk.cmax, "cmax"),
            (th_ci, s.t_half.unwrap(), "t_half"),
        ] {
            assert!(
                ci.lo.is_finite() && ci.hi.is_finite() && ci.lo > 0.0 && ci.lo < est && est < ci.hi,
                "{} subj {i} native {cname} CI invalid: {:?} vs {est}",
                bundle.name,
                ci
            );
        }
    }

    // Verify exact CI parity when Python-exported posterior perturbations R_i * eps_{ir} are injected
    if let Some(deltas) = &v3.deltas {
        let out_p = run_with_perturbations(&input, deltas, None).unwrap();
        for i in 0..n {
            let s = &out_p.subjects[i];
            let auc_ci = s.auc_inf_ci95.unwrap();
            let cm_ci = s.peak_v3.unwrap().ci95.unwrap();
            let th_ci = s.t_half_ci95.unwrap();
            assert_close(
                auc_ci.lo,
                v3.ci_ind.auc_inf_lo[i],
                tol,
                &format!("{} subj {i} ci_pert auc_lo", bundle.name),
            );
            assert_close(
                auc_ci.hi,
                v3.ci_ind.auc_inf_hi[i],
                tol,
                &format!("{} subj {i} ci_pert auc_hi", bundle.name),
            );
            assert_close(
                cm_ci.lo,
                v3.ci_ind.c_max_lo[i],
                tol,
                &format!("{} subj {i} ci_pert cmax_lo", bundle.name),
            );
            assert_close(
                cm_ci.hi,
                v3.ci_ind.c_max_hi[i],
                tol,
                &format!("{} subj {i} ci_pert cmax_hi", bundle.name),
            );
            assert_close(
                th_ci.lo,
                v3.ci_ind.t_half_lo[i],
                tol,
                &format!("{} subj {i} ci_pert thalf_lo", bundle.name),
            );
            assert_close(
                th_ci.hi,
                v3.ci_ind.t_half_hi[i],
                tol,
                &format!("{} subj {i} ci_pert thalf_hi", bundle.name),
            );
        }
    }

    // Verify normal-draw seam `run_with_normal_draws` produces finite well-formed CIs
    // (and identical point estimates) when standard normal draws are injected
    if let Some(eps) = &v3.eps {
        let out_eps = run_with_normal_draws(&input, eps, None).unwrap();
        for i in 0..n {
            let s = &out_eps.subjects[i];
            assert_eq!(
                s.auc_inf.unwrap().to_bits(),
                out.subjects[i].auc_inf.unwrap().to_bits()
            );
            let auc_ci = s.auc_inf_ci95.unwrap();
            let cm_ci = s.peak_v3.unwrap().ci95.unwrap();
            let th_ci = s.t_half_ci95.unwrap();
            assert!(
                auc_ci.lo > 0.0 && auc_ci.lo < s.auc_inf.unwrap() && s.auc_inf.unwrap() < auc_ci.hi
            );
            assert!(
                cm_ci.lo > 0.0
                    && cm_ci.lo < s.peak_v3.unwrap().cmax
                    && s.peak_v3.unwrap().cmax < cm_ci.hi
            );
            assert!(th_ci.lo > 0.0 && th_ci.lo < s.t_half.unwrap() && s.t_half.unwrap() < th_ci.hi);
        }
    }
}

#[test]
fn parity_v3_annexe_a_and_multi_cell_validation_bench() {
    let db = oracles();
    verify_v3_bundle(&db.annexe_a_iv, None);
    verify_v3_bundle(&db.annexe_a_oral, None);
    verify_v3_bundle(&db.cell30_l1, None);
    verify_v3_bundle(&db.cell30_l2, None);
    verify_v3_bundle(&db.cell28_l2, None);
    verify_v3_bundle(&db.cell18_l2, None);
    verify_v3_bundle(&db.cell18_l2, Some(Route::Subcutaneous));
    verify_v3_bundle(&db.cell34_l2, None);
    verify_v3_bundle(&db.cell05_l2, None);
}

#[test]
fn parity_v3_configurable_proportional_noise_moteur_new() {
    let db = oracles();
    let bundle = &db.cell30_l1;

    // 1. FixedProportional(0.08) == Historical bit-for-bit across all outputs
    let hist_in = build_cohort_input(
        &bundle.input,
        None,
        ResidualPolicy::Historical,
        PeakPolicy::C3Extravascular,
        false,
        bundle.ci_seed,
    );
    let fp08_in = build_cohort_input(
        &bundle.input,
        None,
        ResidualPolicy::FixedProportional { fraction: 0.08 },
        PeakPolicy::C3Extravascular,
        false,
        bundle.ci_seed,
    );
    let out_hist = run(&hist_in).unwrap();
    let out_fp08 = run(&fp08_in).unwrap();
    assert_v3_outputs_bit_identical(&out_hist, &out_fp08);

    // 2. FixedProportional(0.03) and FixedProportional(0.15) match moteur.new(..., sigma=...)
    let new_map = bundle.new_sigmas.as_ref().unwrap();
    let tol = Tolerance::POPNCA_PARITY_V3;

    for (sig_str, frac) in [("0.03", 0.03), ("0.15", 0.15)] {
        let exp = &new_map[sig_str];
        let cfg_in = build_cohort_input(
            &bundle.input,
            None,
            ResidualPolicy::FixedProportional { fraction: frac },
            PeakPolicy::V3Only,
            false,
            bundle.ci_seed,
        );
        let out = run(&cfg_in).unwrap();
        assert_eq!(out.trace.p_star_sigma, 0.08);
        assert_eq!(
            out.trace.residual_policy,
            ResidualPolicy::FixedProportional { fraction: frac }
        );

        for (i, s) in out.subjects.iter().enumerate() {
            assert_close(
                s.auc_inf.unwrap(),
                exp.auc_inf[i],
                tol,
                &format!("sigma={sig_str} subj {i} auc_inf"),
            );
            assert_close(
                s.auc_last.unwrap(),
                exp.auc_0_last[i],
                tol,
                &format!("sigma={sig_str} subj {i} auc_last"),
            );
            assert_close(
                s.peak_v3.unwrap().cmax,
                exp.c_max[i],
                tol,
                &format!("sigma={sig_str} subj {i} c_max"),
            );
            assert_close(
                s.t_half.unwrap(),
                exp.t_half[i],
                tol,
                &format!("sigma={sig_str} subj {i} t_half"),
            );
            assert_close(
                s.part_info.unwrap(),
                exp.part_info[i],
                tol,
                &format!("sigma={sig_str} subj {i} part_info"),
            );
            assert_close(
                s.d_mahal2.unwrap(),
                exp.d_mahal2[i],
                tol,
                &format!("sigma={sig_str} subj {i} d_mahal2"),
            );
            assert_close(
                s.pwres_max.unwrap(),
                exp.pwres_max[i],
                tol,
                &format!("sigma={sig_str} subj {i} pwres_max"),
            );
            for (j, (pt, &ec)) in s.curve_v3.iter().zip(exp.preds_eval[i].iter()).enumerate() {
                assert_close(
                    pt.conc,
                    ec,
                    tol,
                    &format!("sigma={sig_str} subj {i} preds_eval[{j}]"),
                );
            }
        }
    }
}

#[test]
fn test_seams_reject_mismatched_draw_shapes() {
    let db = oracles();
    let input = build_cohort_input(
        &db.annexe_a_oral.input,
        None,
        ResidualPolicy::Historical,
        PeakPolicy::C3Extravascular,
        false,
        12345,
    );
    let bad = vec![vec![vec![0.0; 1]; 48]; 4];
    let err1 = run_with_normal_draws(&input, &bad, None).unwrap_err();
    assert_eq!(err1.code(), "invalid_draw_shape");

    let err2 = run_with_perturbations(&input, &bad, None).unwrap_err();
    assert_eq!(err2.code(), "invalid_draw_shape");

    // Valid V3 perturbations but wrong C3 perturbations shape -> V3 stays valid, C3 marks Failed
    let valid_v3 = db.annexe_a_oral.v3.deltas.as_ref().unwrap();
    let out_c3_bad = run_with_perturbations(&input, valid_v3, Some(&bad)).unwrap();
    assert!(!out_c3_bad.cohort_fail);
    assert!(
        out_c3_bad
            .warnings
            .iter()
            .any(|w| w.contains("expected C3 perturbations shape"))
    );
    for s in &out_c3_bad.subjects {
        assert_eq!(s.peak_status, PeakStatus::Failed);
        assert!(s.peak_c3.is_none());
        assert!(s.auc_inf.is_some());
    }
}
