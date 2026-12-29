#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use caladrius_popnca::{
    CohortInput, NoiseStatus, ObsPoint, PeakPolicy, PeakStatus, ResidualPolicy, Route, Settings,
    SubjectInput, run,
};
use caladrius_testkit::Tolerance;
use common::{assert_all_v3_and_c3_bit_identical, assert_close, build_cohort_input, oracles};

fn base_valid_cohort() -> CohortInput {
    CohortInput {
        subjects: vec![
            SubjectInput {
                id: "S0".to_owned(),
                observations: vec![
                    ObsPoint {
                        time: 0.5,
                        conc: 3.0,
                        is_blq: false,
                        lloq: None,
                    },
                    ObsPoint {
                        time: 2.0,
                        conc: 7.0,
                        is_blq: false,
                        lloq: None,
                    },
                    ObsPoint {
                        time: 8.0,
                        conc: 2.0,
                        is_blq: false,
                        lloq: None,
                    },
                    ObsPoint {
                        time: 16.0,
                        conc: 0.5,
                        is_blq: true,
                        lloq: None,
                    },
                ],
                is_rich: false,
                dose: None,
            },
            SubjectInput {
                id: "S1".to_owned(),
                observations: vec![
                    ObsPoint {
                        time: 0.5,
                        conc: 4.0,
                        is_blq: false,
                        lloq: None,
                    },
                    ObsPoint {
                        time: 2.0,
                        conc: 8.5,
                        is_blq: false,
                        lloq: None,
                    },
                    ObsPoint {
                        time: 8.0,
                        conc: 2.5,
                        is_blq: false,
                        lloq: None,
                    },
                    ObsPoint {
                        time: 16.0,
                        conc: 0.8,
                        is_blq: false,
                        lloq: None,
                    },
                ],
                is_rich: true,
                dose: None,
            },
        ],
        route: Route::Oral,
        dose: 100.0,
        lloq: 0.5,
        settings: Settings::default(),
        t_eval: vec![0.5, 2.0, 8.0, 16.0],
    }
}

#[test]
fn all_blq_subject_inside_valid_cohort_matches_python_with_warning() {
    let db = oracles();
    let bundle = &db.all_blq_subject;
    let input = build_cohort_input(
        &bundle.input,
        None,
        ResidualPolicy::Historical,
        PeakPolicy::C3Extravascular,
        false,
        bundle.ci_seed,
    );
    let out = run(&input).unwrap();
    assert!(!out.cohort_fail);
    assert!(
        out.warnings.iter().any(|w| w.contains("100% BLQ")),
        "expected warning for all-BLQ subject: {:?}",
        out.warnings
    );

    let tol_v3 = Tolerance::POPNCA_PARITY_V3;
    let tol_c3 = Tolerance::POPNCA_PARITY_C3;
    let c3_o = bundle.c3.as_ref().unwrap();

    for (i, s) in out.subjects.iter().enumerate() {
        assert!(!s.failed);
        assert_eq!(s.no_quantified_obs, i == 3);
        assert_close(
            s.auc_inf.unwrap(),
            bundle.v3.auc_inf[i],
            tol_v3,
            &format!("all_blq subj {i} auc_inf"),
        );
        assert_close(
            s.auc_last.unwrap(),
            bundle.v3.auc_0_last[i],
            tol_v3,
            &format!("all_blq subj {i} auc_last"),
        );
        assert_close(
            s.pwres_max.unwrap(),
            bundle.v3.pwres_max[i],
            tol_v3,
            &format!("all_blq subj {i} pwres_max"),
        );
        assert_close(
            s.peak_c3.unwrap().cmax,
            c3_o.c_max_fine[i],
            tol_c3,
            &format!("all_blq subj {i} c3 cmax"),
        );
    }
    assert_eq!(out.subjects[3].pwres_max, Some(0.0));
}

#[test]
fn hundred_percent_blq_cohort_fails_gracefully() {
    let db = oracles();
    let mut input = build_cohort_input(
        &db.annexe_a_oral.input,
        None,
        ResidualPolicy::Historical,
        PeakPolicy::C3Extravascular,
        true,
        12345,
    );
    for s in &mut input.subjects {
        for o in &mut s.observations {
            o.is_blq = true;
            o.conc = 1.0;
        }
    }
    let out = run(&input).unwrap();
    assert!(out.cohort_fail);
    assert_eq!(
        out.failure_reason.as_deref(),
        Some("no_positive_quantified_observations")
    );
    assert!(out.trace.y_scale.is_none());
    assert!(out.population.auc_inf_mean.is_none());
    assert_eq!(
        out.noise_diagnostic.unwrap().status,
        NoiseStatus::UnavailableInsufficientData
    );
    for s in &out.subjects {
        assert!(s.failed);
        assert!(s.no_quantified_obs);
        assert!(s.auc_inf.is_none());
        assert!(s.auc_last.is_none());
        assert!(s.t_half.is_none());
        assert!(s.peak_v3.is_none());
        assert!(s.peak_c3.is_none());
        assert_eq!(s.peak_status, PeakStatus::Unavailable);
    }
}

#[test]
fn tied_cmax_times_pick_first_argmax_and_zero_blq_works() {
    // Cohort with 0 BLQ and flat concentrations around t=0..10 so peak grid points tie or near-tie;
    // more directly, verify first argmax rule on flat/constant-plateau curve if grid ties.
    let subjects: Vec<SubjectInput> = (0..3)
        .map(|i| SubjectInput {
            id: format!("Z{i}"),
            observations: vec![
                ObsPoint {
                    time: 0.25,
                    conc: 5.0 + 0.1 * (i as f64),
                    is_blq: false,
                    lloq: None,
                },
                ObsPoint {
                    time: 2.0,
                    conc: 5.0 + 0.1 * (i as f64),
                    is_blq: false,
                    lloq: None,
                },
                ObsPoint {
                    time: 6.0,
                    conc: 5.0 + 0.1 * (i as f64),
                    is_blq: false,
                    lloq: None,
                },
                ObsPoint {
                    time: 12.0,
                    conc: 5.0 + 0.1 * (i as f64),
                    is_blq: false,
                    lloq: None,
                },
            ],
            is_rich: false,
            dose: None,
        })
        .collect();

    let n_grid = 81;
    let t_scale = 12.0;
    let g81: Vec<f64> = (0..n_grid)
        .map(|k| t_scale * (k as f64) / ((n_grid - 1) as f64))
        .collect();

    let input = CohortInput {
        subjects,
        route: Route::IvBolus,
        dose: 100.0,
        lloq: 0.0,
        settings: Settings {
            residual: ResidualPolicy::Historical,
            peak: PeakPolicy::V3Only,
            noise_diagnostic: false,
            ci_seed: 7,
        },
        t_eval: g81.clone(),
    };
    let out = run(&input).unwrap();
    assert!(!out.cohort_fail);
    assert!(!out.trace.has_blq);
    for s in &out.subjects {
        let pk = s.peak_v3.unwrap();
        let max_val = s.curve_v3.iter().map(|p| p.conc).fold(0.0_f64, f64::max);
        // First index achieving max_val (in exact f64 comparison, matching argmax_first)
        let first_idx = s.curve_v3.iter().position(|p| p.conc == max_val).unwrap();
        assert_eq!(pk.tmax, Some(g81[first_idx]));
    }
}

#[test]
fn ragged_unsorted_duplicate_timestamps_and_zero_t_last_behave_deterministically() {
    let mut sorted = base_valid_cohort();
    // Make schedules ragged: S0 has 5 pts up to t=20 (last is BLQ), S1 has 2 pts, S2 has t_last=0.0
    sorted.subjects[0].observations.push(ObsPoint {
        time: 20.0,
        conc: 0.5,
        is_blq: true,
        lloq: None,
    });
    sorted.subjects[1].observations.truncate(2);
    sorted.subjects.push(SubjectInput {
        id: "S2_zero_t".to_owned(),
        observations: vec![ObsPoint {
            time: 0.0,
            conc: 1.0,
            is_blq: false,
            lloq: None,
        }],
        is_rich: false,
        dose: None,
    });

    let mut shuffled = sorted.clone();
    shuffled.subjects[0].observations.reverse();
    // Also inject -0.0 in S2
    shuffled.subjects[2].observations[0].time = -0.0;

    let out_sorted = run(&sorted).unwrap();
    let out_shuffled = run(&shuffled).unwrap();
    assert_all_v3_and_c3_bit_identical(&out_sorted, &out_shuffled);

    assert_eq!(out_sorted.subjects[0].t_last, 20.0);
    assert_eq!(out_sorted.subjects[1].t_last, 2.0);
    assert_eq!(out_sorted.subjects[2].t_last, 0.0);
    assert!(out_sorted.subjects[2].auc_last.unwrap().is_finite());

    // Duplicate timestamps emit a warning
    let mut dup = base_valid_cohort();
    dup.subjects[0].observations.push(ObsPoint {
        time: 2.0,
        conc: 7.2,
        is_blq: false,
        lloq: None,
    });
    let out_dup = run(&dup).unwrap();
    assert!(
        out_dup.warnings.iter().any(|w| w.contains("duplicate")),
        "expected duplicate timestamp warning: {:?}",
        out_dup.warnings
    );
}

#[test]
fn n_equals_1_cohort_and_subcutaneous_route_parity() {
    // 1. N = 1 (both IV and Oral, with BLQ)
    for (route, is_blq_last) in [(Route::IvBolus, false), (Route::Oral, true)] {
        let input = CohortInput {
            subjects: vec![SubjectInput {
                id: "SOLO".to_owned(),
                observations: vec![
                    ObsPoint {
                        time: 0.5,
                        conc: 4.0,
                        is_blq: false,
                        lloq: None,
                    },
                    ObsPoint {
                        time: 2.0,
                        conc: 9.0,
                        is_blq: false,
                        lloq: None,
                    },
                    ObsPoint {
                        time: 8.0,
                        conc: 3.0,
                        is_blq: false,
                        lloq: None,
                    },
                    ObsPoint {
                        time: 16.0,
                        conc: if is_blq_last { 0.5 } else { 0.8 },
                        is_blq: is_blq_last,
                        lloq: None,
                    },
                ],
                is_rich: false,
                dose: None,
            }],
            route,
            dose: 100.0,
            lloq: if is_blq_last { 0.5 } else { 0.0 },
            settings: Settings {
                residual: ResidualPolicy::Historical,
                peak: PeakPolicy::C3Extravascular,
                noise_diagnostic: true,
                ci_seed: 99,
            },
            t_eval: vec![0.5, 2.0, 16.0],
        };
        let out = run(&input).unwrap();
        assert!(!out.cohort_fail);
        assert_eq!(out.subjects.len(), 1);
        let s = &out.subjects[0];
        assert!(s.auc_inf.unwrap() > 0.0);
        let ci = s.auc_inf_ci95.unwrap();
        assert!(ci.lo.is_finite() && ci.hi.is_finite() && ci.lo < ci.hi);
        // Population CI for N=1 has zero SE => lo == hi == mean
        let pop_ci = out.population.auc_inf_ci95.unwrap();
        assert_eq!(pop_ci.lo, pop_ci.hi);
        assert_eq!(pop_ci.lo, out.population.auc_inf_mean.unwrap());
        assert_eq!(
            out.noise_diagnostic.unwrap().status,
            NoiseStatus::UnavailableInsufficientData
        );
    }

    // 2. Subcutaneous follows exact extravascular V3 + C3 path bit-for-bit with Oral
    let db = oracles();
    let oral_in = build_cohort_input(
        &db.annexe_a_oral.input,
        Some(Route::Oral),
        ResidualPolicy::Historical,
        PeakPolicy::C3Extravascular,
        false,
        db.annexe_a_oral.ci_seed,
    );
    let sc_in = build_cohort_input(
        &db.annexe_a_oral.input,
        Some(Route::Subcutaneous),
        ResidualPolicy::Historical,
        PeakPolicy::C3Extravascular,
        false,
        db.annexe_a_oral.ci_seed,
    );
    let out_oral = run(&oral_in).unwrap();
    let out_sc = run(&sc_in).unwrap();
    assert_all_v3_and_c3_bit_identical(&out_oral, &out_sc);
    assert_eq!(out_sc.trace.route, Route::Subcutaneous);
}

#[test]
fn strict_validation_refuses_infusion_and_all_malformed_inputs() {
    let base = base_valid_cohort();

    // Infusion refused
    let mut inf = base.clone();
    inf.route = Route::IvInfusion;
    assert_eq!(run(&inf).unwrap_err().code(), "unsupported_route");

    // Empty cohort
    let mut empty = base.clone();
    empty.subjects.clear();
    assert_eq!(run(&empty).unwrap_err().code(), "empty_cohort");

    // Empty observations
    let mut empty_obs = base.clone();
    empty_obs.subjects[0].observations.clear();
    assert_eq!(run(&empty_obs).unwrap_err().code(), "empty_observations");

    // Invalid doses
    for bad_dose in [0.0, -10.0, f64::NAN, f64::INFINITY] {
        let mut d = base.clone();
        d.dose = bad_dose;
        assert_eq!(run(&d).unwrap_err().code(), "invalid_dose");
    }
    let mut het_dose = base.clone();
    het_dose.subjects[0].dose = Some(200.0);
    assert_eq!(run(&het_dose).unwrap_err().code(), "heterogeneous_dose");

    let mut bad_subj_dose = base.clone();
    bad_subj_dose.subjects[0].dose = Some(-1.0);
    assert_eq!(run(&bad_subj_dose).unwrap_err().code(), "invalid_dose");

    // Invalid LLOQ & BLQ rules
    for bad_lloq in [-0.1, f64::NAN, f64::INFINITY] {
        let mut l = base.clone();
        l.lloq = bad_lloq;
        assert_eq!(run(&l).unwrap_err().code(), "invalid_lloq");
    }
    let mut blq_no_lloq = base.clone();
    blq_no_lloq.lloq = 0.0;
    assert_eq!(
        run(&blq_no_lloq).unwrap_err().code(),
        "censoring_without_lloq"
    );

    let mut het_row_lloq = base.clone();
    het_row_lloq.subjects[0].observations[3].lloq = Some(0.9);
    assert_eq!(run(&het_row_lloq).unwrap_err().code(), "heterogeneous_lloq");

    let mut bad_row_lloq = base.clone();
    bad_row_lloq.subjects[0].observations[3].lloq = Some(0.0);
    assert_eq!(run(&bad_row_lloq).unwrap_err().code(), "invalid_lloq");

    // Invalid residual fraction
    for bad_frac in [0.0, -0.05, f64::NAN, f64::INFINITY] {
        let mut r = base.clone();
        r.settings.residual = ResidualPolicy::FixedProportional { fraction: bad_frac };
        assert_eq!(run(&r).unwrap_err().code(), "invalid_residual");
    }

    // Invalid observation times
    for bad_t in [-0.01, f64::NAN, f64::INFINITY] {
        let mut t = base.clone();
        t.subjects[0].observations[0].time = bad_t;
        assert_eq!(run(&t).unwrap_err().code(), "invalid_time");
    }

    // Invalid eval times
    for bad_et in [-1.0, f64::NAN, f64::INFINITY] {
        let mut et = base.clone();
        et.t_eval = vec![bad_et];
        assert_eq!(run(&et).unwrap_err().code(), "invalid_eval_time");
    }

    // Invalid quantified concentration
    for bad_c in [-0.1, f64::NAN, f64::INFINITY] {
        let mut c = base.clone();
        c.subjects[0].observations[0].conc = bad_c;
        assert_eq!(run(&c).unwrap_err().code(), "invalid_concentration");
    }

    // Zero time scale (all observation times == 0.0)
    let mut zero_t = base;
    for s in &mut zero_t.subjects {
        for o in &mut s.observations {
            o.time = 0.0;
        }
    }
    assert_eq!(run(&zero_t).unwrap_err().code(), "zero_time_scale");
}
