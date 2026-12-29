#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use caladrius_popnca::{
    CohortInput, NoiseDiagnostic, NoiseStatus, ObsPoint, PeakPolicy, ResidualPolicy, Route,
    Settings, SubjectInput, run,
};
use caladrius_testkit::Tolerance;
use common::{
    NoiseOracle, assert_all_v3_and_c3_bit_identical, assert_close, build_cohort_input,
    build_noise_edge_cohort, oracles,
};

const ANALYTICAL_ZERO_R2: f64 = 1e-24;

fn expected_status(reason: &str) -> NoiseStatus {
    match reason {
        "donnees" => NoiseStatus::UnavailableInsufficientData,
        "degenerescence" => NoiseStatus::UnavailableDegenerate,
        "solveur" => NoiseStatus::SolverFailed,
        "inadequation" => NoiseStatus::ModelInadequate,
        "compatible_8" => NoiseStatus::CompatibleAtReference,
        "large" => NoiseStatus::TooWide,
        "hors_plage" => NoiseStatus::OutOfRange,
        "adaptation" => NoiseStatus::WithinOperationalRange,
        other => panic!("unknown Python noise status: {other}"),
    }
}

fn assert_noise_matches_oracle(diag: &NoiseDiagnostic, exp: &NoiseOracle, label: &str) {
    let tol = Tolerance::POPNCA_PARITY_NOISE;
    assert_eq!(
        diag.status,
        expected_status(&exp.reason),
        "{label} status mismatch (python={})",
        exp.reason
    );
    assert_eq!(diag.n_moments_rows, exp.n_moments_rows, "{label} m");
    assert_eq!(diag.n_groups_used, exp.n_groups_used, "{label} ng");
    assert_eq!(diag.b_min_infinite, exp.b_min_infinite, "{label} b_min_inf");
    assert_eq!(diag.b_max_infinite, exp.b_max_infinite, "{label} b_max_inf");
    assert_eq!(diag.b_opt_infinite, exp.b_opt_infinite, "{label} b_opt_inf");

    if let (Some(a), Some(e)) = (diag.b_min, exp.b_min) {
        assert_close(a, e, tol, &format!("{label} b_min"));
    } else {
        assert_eq!(
            diag.b_min.is_some(),
            exp.b_min.is_some(),
            "{label} b_min some"
        );
    }
    if let (Some(a), Some(e)) = (diag.b_max, exp.b_max) {
        assert_close(a, e, tol, &format!("{label} b_max"));
    } else {
        assert_eq!(
            diag.b_max.is_some(),
            exp.b_max.is_some(),
            "{label} b_max some"
        );
    }
    if let (Some(a), Some(e)) = (diag.b_opt, exp.b_opt) {
        assert_close(a, e, tol, &format!("{label} b_opt"));
    } else {
        assert_eq!(
            diag.b_opt.is_some(),
            exp.b_opt.is_some(),
            "{label} b_opt some"
        );
    }
    if let (Some(a), Some(e)) = (diag.best_r2, exp.best_r2) {
        let target = if e <= ANALYTICAL_ZERO_R2 { 0.0 } else { e };
        assert_close(a, target, tol, &format!("{label} best_r2"));
    }
    if let (Some(a), Some(e)) = (diag.threshold_r2, exp.threshold_r2) {
        assert_close(a, e, tol, &format!("{label} threshold_r2"));
    }
    if let (Some(a), Some(e)) = (diag.ref_r2, exp.ref_r2) {
        assert_close(a, e, tol, &format!("{label} ref_r2"));
    }
    if let (Some(a), Some(e)) = (diag.v_star, exp.v_star) {
        assert_close(a, e, tol, &format!("{label} v_star"));
    }
}

#[test]
fn parity_noise_diagnostic_across_cohorts_and_bit_identical_invariance() {
    let db = oracles();
    for bundle in [
        &db.annexe_a_iv,
        &db.annexe_a_oral,
        &db.cell30_l1,
        &db.cell30_l2,
        &db.cell28_l2,
        &db.cell18_l2,
        &db.cell34_l2,
        &db.cell05_l2,
    ] {
        let base_in = build_cohort_input(
            &bundle.input,
            None,
            ResidualPolicy::Historical,
            PeakPolicy::C3Extravascular,
            false,
            bundle.ci_seed,
        );
        let mut diag_in = base_in.clone();
        diag_in.settings.noise_diagnostic = true;

        let out_base = run(&base_in).unwrap();
        let out_diag = run(&diag_in).unwrap();

        assert!(out_base.noise_diagnostic.is_none());
        let diag = out_diag.noise_diagnostic.as_ref().unwrap();
        assert_noise_matches_oracle(diag, &bundle.noise, &bundle.name);

        // Strict bit-for-bit invariance of all V3 & C3 outputs when diagnostic is enabled
        assert_all_v3_and_c3_bit_identical(&out_base, &out_diag);
        assert_eq!(out_base.trace.v3_algorithm, out_diag.trace.v3_algorithm);
        assert_eq!(out_base.trace.c3_algorithm, out_diag.trace.c3_algorithm);
        assert_eq!(
            out_diag.trace.noise_algorithm.as_deref(),
            Some("noise_diag_v1")
        );
    }
}

#[test]
fn parity_noise_diagnostic_synthetic_statuses_and_strict_json_infinity() {
    let db = oracles();
    for (name, case) in &db.noise_edge_cases {
        let input = build_noise_edge_cohort(case, ResidualPolicy::Historical);
        let out = run(&input).unwrap();
        let diag = out.noise_diagnostic.as_ref().unwrap();
        assert_noise_matches_oracle(diag, &case.noise, name);
        assert_eq!(diag.configured_sigma, 0.08);

        // Strict JSON serialization must never contain NaN or Infinity even when b_max is infinite
        let json_str = serde_json::to_string(&out).unwrap();
        assert!(!json_str.contains("NaN"), "{name} JSON had NaN");
        assert!(!json_str.contains("Infinity"), "{name} JSON had Infinity");
        let reparsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert!(reparsed.is_object());
    }

    // Verify b_max_infinite case specifically had b_max_infinite == true
    let inf_case = &db.noise_edge_cases["b_max_infinite"];
    let out_inf = run(&build_noise_edge_cohort(
        inf_case,
        ResidualPolicy::Historical,
    ))
    .unwrap();
    let d_inf = out_inf.noise_diagnostic.unwrap();
    assert!(d_inf.b_max_infinite);
    assert!(d_inf.b_max.is_none());
}

#[test]
fn noise_diagnostic_blq_40_pct_and_min_4_quantified_boundaries_and_configured_compat() {
    let db = oracles();

    // 1. 40% BLQ boundary: flip subject 4's t=4.0 observation in blq_40_pct to BLQ (5/10 = 50% > 40%)
    //    That drops column 1, leaving only column 0 (< 2 columns) -> UnavailableInsufficientData
    let mut blq_50 = build_noise_edge_cohort(
        &db.noise_edge_cases["blq_40_pct"],
        ResidualPolicy::Historical,
    );
    blq_50.subjects[4].observations[1].is_blq = true;
    blq_50.subjects[4].observations[1].conc = 0.5;
    let out_50 = run(&blq_50).unwrap();
    assert_eq!(
        out_50.noise_diagnostic.unwrap().status,
        NoiseStatus::UnavailableInsufficientData
    );

    // 2. < 4 quantified rows boundary:
    //    5 subjects: t=1 (0 BLQ, 5 quant -> kept), t=4 (2 BLQ = 40% BLQ, 3 quant < 4 -> dropped!)
    //    Only 1 column retained -> UnavailableInsufficientData
    let mk_quant_boundary = |n_subj: usize| -> CohortInput {
        let subjects = (0..n_subj)
            .map(|i| {
                let b4 = i < 2; // 2 BLQ => 3 quant for n=5 (dropped!), 4 quant for n=6 (kept!)
                SubjectInput {
                    id: format!("Q{i}"),
                    observations: vec![
                        ObsPoint {
                            time: 1.0,
                            conc: 8.0 + 0.5 * (i as f64),
                            is_blq: false,
                            lloq: None,
                        },
                        ObsPoint {
                            time: 4.0,
                            conc: if b4 { 0.5 } else { 3.0 + 0.3 * (i as f64) },
                            is_blq: b4,
                            lloq: None,
                        },
                    ],
                    is_rich: false,
                    dose: None,
                }
            })
            .collect();
        CohortInput {
            subjects,
            route: Route::Oral,
            dose: 100.0,
            lloq: 0.5,
            settings: Settings {
                residual: ResidualPolicy::Historical,
                peak: PeakPolicy::V3Only,
                noise_diagnostic: true,
                ci_seed: 42,
            },
            t_eval: Vec::new(),
        }
    };

    let out_n5 = run(&mk_quant_boundary(5)).unwrap();
    assert_eq!(
        out_n5.noise_diagnostic.unwrap().status,
        NoiseStatus::UnavailableInsufficientData
    );
    let out_n6 = run(&mk_quant_boundary(6)).unwrap();
    let d_n6 = out_n6.noise_diagnostic.unwrap();
    assert_ne!(d_n6.status, NoiseStatus::UnavailableInsufficientData);
    assert_eq!(d_n6.n_groups_used, 1);
    assert_eq!(d_n6.n_moments_rows, 3);

    // 3. compatible_with_configured respects configured sigma on Cell 30 (b_max = 0.2323...)
    let mut in_15 = build_cohort_input(
        &db.cell30_l1.input,
        None,
        ResidualPolicy::FixedProportional { fraction: 0.15 },
        PeakPolicy::V3Only,
        true,
        db.cell30_l1.ci_seed,
    );
    let out_15 = run(&in_15).unwrap();
    let d_15 = out_15.noise_diagnostic.unwrap();
    assert_eq!(d_15.configured_sigma, 0.15);
    assert!(d_15.compatible_with_configured);
    assert_eq!(d_15.status, NoiseStatus::CompatibleAtReference);

    in_15.settings.residual = ResidualPolicy::FixedProportional { fraction: 0.30 };
    let out_30 = run(&in_15).unwrap();
    let d_30 = out_30.noise_diagnostic.unwrap();
    assert_eq!(d_30.configured_sigma, 0.30);
    assert!(!d_30.compatible_with_configured);
    // Reference 0.08 is still compatible, and diagnostic never auto-adapts sigma
    assert_eq!(d_30.status, NoiseStatus::CompatibleAtReference);
}
