#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::OnceLock;

use caladrius_popnca::{
    CohortInput, ObsPoint, Peak, PeakPolicy, PopNcaOutput, ResidualPolicy, Route, Settings,
    SubjectInput,
};
use caladrius_testkit::Tolerance;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct InputOracle {
    pub is_iv: bool,
    pub dose: f64,
    pub lloq: f64,
    pub t_mat: Vec<Vec<f64>>,
    pub y_obs_blq: Vec<Vec<f64>>,
    pub is_blq: Vec<Vec<bool>>,
    pub is_rich: Vec<bool>,
    pub t_eval: Vec<f64>,
}

#[derive(Debug, Deserialize)]
pub struct CiIndOracle {
    pub auc_inf_lo: Vec<f64>,
    pub auc_inf_hi: Vec<f64>,
    pub c_max_lo: Vec<f64>,
    pub c_max_hi: Vec<f64>,
    pub t_half_lo: Vec<f64>,
    pub t_half_hi: Vec<f64>,
}

#[derive(Debug, Deserialize)]
pub struct V3Oracle {
    pub y_scale: f64,
    pub t_scale: f64,
    pub r_min_u: f64,
    pub r_max_u: f64,
    pub rates: Vec<f64>,
    pub auc_inf: Vec<f64>,
    pub auc_0_last: Vec<f64>,
    pub c_max: Vec<f64>,
    pub t_max: Vec<f64>,
    pub c_0_plus: Vec<f64>,
    pub t_half: Vec<f64>,
    pub part_info: Vec<f64>,
    pub d_mahal2: Vec<f64>,
    pub pwres_max: Vec<f64>,
    pub d_eff: f64,
    pub preds_eval: Vec<Vec<f64>>,
    pub ci_ind: CiIndOracle,
    pub ci_pop_auc_inf: [f64; 3],
    pub ci_pop_auc_0_last: [f64; 3],
    pub eps: Option<Vec<Vec<Vec<f64>>>>,
    pub deltas: Option<Vec<Vec<Vec<f64>>>>,
}

#[derive(Debug, Deserialize)]
pub struct C3Oracle {
    pub c_max_fine: Vec<f64>,
    pub t_max_fine: Vec<f64>,
    pub c_max_81: Vec<f64>,
    pub t_max_81: Vec<f64>,
    pub c_max_ci_lo: Vec<f64>,
    pub c_max_ci_hi: Vec<f64>,
    pub geom_compat_ok: Vec<bool>,
    pub compatibility_gap: Vec<f64>,
    pub bonferroni_width_mult: f64,
    pub preds_eval_c3: Option<Vec<Vec<f64>>>,
    pub eps: Option<Vec<Vec<Vec<f64>>>>,
    pub deltas: Option<Vec<Vec<Vec<f64>>>>,
}

#[derive(Debug, Deserialize)]
pub struct NoiseOracle {
    pub sigma_used: f64,
    pub reason: String,
    pub b_min: Option<f64>,
    pub b_min_infinite: bool,
    pub b_max: Option<f64>,
    pub b_max_infinite: bool,
    pub b_opt: Option<f64>,
    pub b_opt_infinite: bool,
    pub best_r2: Option<f64>,
    pub threshold_r2: Option<f64>,
    pub ref_r2: Option<f64>,
    pub v_star: Option<f64>,
    pub n_moments_rows: usize,
    pub n_groups_used: usize,
}

#[derive(Debug, Deserialize)]
pub struct NewSigmaOracle {
    pub auc_inf: Vec<f64>,
    pub auc_0_last: Vec<f64>,
    pub c_max: Vec<f64>,
    pub t_half: Vec<f64>,
    pub part_info: Vec<f64>,
    pub d_mahal2: Vec<f64>,
    pub pwres_max: Vec<f64>,
    pub preds_eval: Vec<Vec<f64>>,
}

#[derive(Debug, Deserialize)]
pub struct CohortBundle {
    pub name: String,
    pub ci_seed: u64,
    pub input: InputOracle,
    pub v3: V3Oracle,
    pub noise: NoiseOracle,
    pub c3: Option<C3Oracle>,
    pub new_sigmas: Option<BTreeMap<String, NewSigmaOracle>>,
}

#[derive(Debug, Deserialize)]
pub struct NoiseEdgeCase {
    pub t_mat: Vec<Vec<f64>>,
    pub y_obs_blq: Vec<Vec<f64>>,
    pub is_blq: Vec<Vec<bool>>,
    pub lloq: f64,
    pub is_iv: bool,
    pub dose: f64,
    pub noise: NoiseOracle,
}

#[derive(Debug, Deserialize)]
pub struct OracleBundle {
    pub annexe_a_iv: CohortBundle,
    pub annexe_a_oral: CohortBundle,
    pub cell30_l1: CohortBundle,
    pub cell30_l2: CohortBundle,
    pub cell28_l2: CohortBundle,
    pub cell18_l2: CohortBundle,
    pub cell34_l2: CohortBundle,
    pub cell05_l2: CohortBundle,
    pub all_blq_subject: CohortBundle,
    pub noise_edge_cases: BTreeMap<String, NoiseEdgeCase>,
}

pub fn oracles() -> &'static OracleBundle {
    static CACHE: OnceLock<OracleBundle> = OnceLock::new();
    CACHE.get_or_init(|| {
        serde_json::from_str(include_str!("../fixtures/python_oracles.json"))
            .expect("valid python_oracles.json fixture")
    })
}

pub fn build_cohort_input(
    inp: &InputOracle,
    route_override: Option<Route>,
    residual: ResidualPolicy,
    peak: PeakPolicy,
    noise_diagnostic: bool,
    ci_seed: u64,
) -> CohortInput {
    let route = route_override.unwrap_or(if inp.is_iv {
        Route::IvBolus
    } else {
        Route::Oral
    });
    let subjects = inp
        .t_mat
        .iter()
        .zip(inp.y_obs_blq.iter())
        .zip(inp.is_blq.iter())
        .zip(inp.is_rich.iter())
        .enumerate()
        .map(|(i, (((t_row, y_row), b_row), &is_rich))| {
            let observations = t_row
                .iter()
                .zip(y_row.iter())
                .zip(b_row.iter())
                .map(|((&time, &conc), &is_blq)| ObsPoint {
                    time,
                    conc,
                    is_blq,
                    lloq: None,
                })
                .collect();
            SubjectInput {
                id: format!("S{i}"),
                observations,
                is_rich,
                dose: None,
            }
        })
        .collect();

    CohortInput {
        subjects,
        route,
        dose: inp.dose,
        lloq: inp.lloq,
        settings: Settings {
            residual,
            peak,
            noise_diagnostic,
            ci_seed,
        },
        t_eval: inp.t_eval.clone(),
    }
}

pub fn build_noise_edge_cohort(case: &NoiseEdgeCase, residual: ResidualPolicy) -> CohortInput {
    let subjects = case
        .t_mat
        .iter()
        .zip(case.y_obs_blq.iter())
        .zip(case.is_blq.iter())
        .enumerate()
        .map(|(i, ((t_row, y_row), b_row))| SubjectInput {
            id: format!("S{i}"),
            observations: t_row
                .iter()
                .zip(y_row.iter())
                .zip(b_row.iter())
                .map(|((&time, &conc), &is_blq)| ObsPoint {
                    time,
                    conc,
                    is_blq,
                    lloq: None,
                })
                .collect(),
            is_rich: false,
            dose: None,
        })
        .collect();
    CohortInput {
        subjects,
        route: if case.is_iv {
            Route::IvBolus
        } else {
            Route::Oral
        },
        dose: case.dose,
        lloq: case.lloq,
        settings: Settings {
            residual,
            peak: PeakPolicy::V3Only,
            noise_diagnostic: true,
            ci_seed: 12345,
        },
        t_eval: Vec::new(),
    }
}

pub fn assert_close(actual: f64, expected: f64, tol: Tolerance, label: &str) {
    assert!(
        tol.accepts(actual, expected),
        "{label}: actual={actual} vs expected={expected} (err={:e}, tol={tol})",
        tol.error(actual, expected)
    );
}

fn assert_peak_bits_eq(a: &Option<Peak>, b: &Option<Peak>, label: &str) {
    match (a, b) {
        (Some(pa), Some(pb)) => {
            assert_eq!(pa.cmax.to_bits(), pb.cmax.to_bits(), "{label}.cmax");
            assert_eq!(
                pa.cmax_81.to_bits(),
                pb.cmax_81.to_bits(),
                "{label}.cmax_81"
            );
            assert_eq!(
                pa.tmax.map(f64::to_bits),
                pb.tmax.map(f64::to_bits),
                "{label}.tmax"
            );
            assert_eq!(
                pa.tmax_81.map(f64::to_bits),
                pb.tmax_81.map(f64::to_bits),
                "{label}.tmax_81"
            );
            match (pa.ci95, pb.ci95) {
                (Some(ia), Some(ib)) => {
                    assert_eq!(ia.lo.to_bits(), ib.lo.to_bits(), "{label}.ci95.lo");
                    assert_eq!(ia.hi.to_bits(), ib.hi.to_bits(), "{label}.ci95.hi");
                }
                (None, None) => {}
                _ => panic!("{label}.ci95 presence mismatch"),
            }
            assert_eq!(pa.grid_len, pb.grid_len, "{label}.grid_len");
            assert_eq!(
                pa.horizon.to_bits(),
                pb.horizon.to_bits(),
                "{label}.horizon"
            );
            assert_eq!(
                pa.c_0_plus.to_bits(),
                pb.c_0_plus.to_bits(),
                "{label}.c_0_plus"
            );
            assert_eq!(
                pa.discretization_abs_err.map(f64::to_bits),
                pb.discretization_abs_err.map(f64::to_bits),
                "{label}.disc_abs"
            );
            assert_eq!(
                pa.discretization_rel_err_pct.map(f64::to_bits),
                pb.discretization_rel_err_pct.map(f64::to_bits),
                "{label}.disc_rel"
            );
        }
        (None, None) => {}
        _ => panic!("{label} presence mismatch"),
    }
}

pub fn assert_v3_outputs_bit_identical(a: &PopNcaOutput, b: &PopNcaOutput) {
    assert_eq!(a.cohort_fail, b.cohort_fail);
    assert_eq!(a.failure_reason, b.failure_reason);
    assert_eq!(a.subjects.len(), b.subjects.len());

    assert_eq!(
        a.population.auc_inf_mean.map(f64::to_bits),
        b.population.auc_inf_mean.map(f64::to_bits)
    );
    assert_eq!(
        a.population
            .auc_inf_ci95
            .map(|i| (i.lo.to_bits(), i.hi.to_bits())),
        b.population
            .auc_inf_ci95
            .map(|i| (i.lo.to_bits(), i.hi.to_bits()))
    );
    assert_eq!(
        a.population.auc_last_mean.map(f64::to_bits),
        b.population.auc_last_mean.map(f64::to_bits)
    );
    assert_eq!(
        a.population
            .auc_last_ci95
            .map(|i| (i.lo.to_bits(), i.hi.to_bits())),
        b.population
            .auc_last_ci95
            .map(|i| (i.lo.to_bits(), i.hi.to_bits()))
    );
    assert_eq!(
        a.population.d_eff.map(f64::to_bits),
        b.population.d_eff.map(f64::to_bits)
    );
    assert_eq!(
        a.population.bonferroni_width_mult.map(f64::to_bits),
        b.population.bonferroni_width_mult.map(f64::to_bits)
    );
    assert_eq!(
        a.population.t_quantile_975.map(f64::to_bits),
        b.population.t_quantile_975.map(f64::to_bits)
    );

    assert_eq!(a.trace.t_scale.to_bits(), b.trace.t_scale.to_bits());
    assert_eq!(
        a.trace.y_scale.map(f64::to_bits),
        b.trace.y_scale.map(f64::to_bits)
    );
    assert_eq!(
        a.trace.r_lo.map(f64::to_bits),
        b.trace.r_lo.map(f64::to_bits)
    );
    assert_eq!(
        a.trace.r_hi.map(f64::to_bits),
        b.trace.r_hi.map(f64::to_bits)
    );
    assert_eq!(
        a.trace
            .rates
            .iter()
            .map(|x| x.to_bits())
            .collect::<Vec<_>>(),
        b.trace
            .rates
            .iter()
            .map(|x| x.to_bits())
            .collect::<Vec<_>>()
    );

    for (i, (sa, sb)) in a.subjects.iter().zip(b.subjects.iter()).enumerate() {
        assert_eq!(sa.id, sb.id, "subj {i} id");
        assert_eq!(sa.t_last.to_bits(), sb.t_last.to_bits(), "subj {i} t_last");
        assert_eq!(
            sa.auc_inf.map(f64::to_bits),
            sb.auc_inf.map(f64::to_bits),
            "subj {i} auc_inf"
        );
        assert_eq!(
            sa.auc_inf_ci95.map(|v| (v.lo.to_bits(), v.hi.to_bits())),
            sb.auc_inf_ci95.map(|v| (v.lo.to_bits(), v.hi.to_bits())),
            "subj {i} auc_inf_ci95"
        );
        assert_eq!(
            sa.auc_last.map(f64::to_bits),
            sb.auc_last.map(f64::to_bits),
            "subj {i} auc_last"
        );
        assert_eq!(
            sa.t_half.map(f64::to_bits),
            sb.t_half.map(f64::to_bits),
            "subj {i} t_half"
        );
        assert_eq!(
            sa.t_half_ci95.map(|v| (v.lo.to_bits(), v.hi.to_bits())),
            sb.t_half_ci95.map(|v| (v.lo.to_bits(), v.hi.to_bits())),
            "subj {i} t_half_ci95"
        );
        assert_eq!(
            sa.t_half_fallback, sb.t_half_fallback,
            "subj {i} t_half_fallback"
        );
        assert_eq!(
            sa.part_info.map(f64::to_bits),
            sb.part_info.map(f64::to_bits),
            "subj {i} part_info"
        );
        assert_eq!(
            sa.d_mahal2.map(f64::to_bits),
            sb.d_mahal2.map(f64::to_bits),
            "subj {i} d_mahal2"
        );
        assert_eq!(
            sa.pwres_max.map(f64::to_bits),
            sb.pwres_max.map(f64::to_bits),
            "subj {i} pwres_max"
        );
        assert_eq!(
            sa.no_quantified_obs, sb.no_quantified_obs,
            "subj {i} no_quantified_obs"
        );
        assert_peak_bits_eq(&sa.peak_v3, &sb.peak_v3, &format!("subj {i} peak_v3"));
        assert_eq!(
            sa.curve_v3.len(),
            sb.curve_v3.len(),
            "subj {i} curve_v3 len"
        );
        for (j, (pa, pb)) in sa.curve_v3.iter().zip(sb.curve_v3.iter()).enumerate() {
            assert_eq!(pa.time.to_bits(), pb.time.to_bits(), "subj {i} pt {j} t");
            assert_eq!(pa.conc.to_bits(), pb.conc.to_bits(), "subj {i} pt {j} c");
        }
        assert_eq!(sa.failed, sb.failed, "subj {i} failed");
    }
}

pub fn assert_all_v3_and_c3_bit_identical(a: &PopNcaOutput, b: &PopNcaOutput) {
    assert_v3_outputs_bit_identical(a, b);
    for (i, (sa, sb)) in a.subjects.iter().zip(b.subjects.iter()).enumerate() {
        assert_eq!(sa.peak_status, sb.peak_status, "subj {i} peak_status");
        assert_peak_bits_eq(&sa.peak_c3, &sb.peak_c3, &format!("subj {i} peak_c3"));
        assert_eq!(
            sa.compatibility_gap.map(f64::to_bits),
            sb.compatibility_gap.map(f64::to_bits),
            "subj {i} compatibility_gap"
        );
        assert_eq!(
            sa.geom_compat_ok, sb.geom_compat_ok,
            "subj {i} geom_compat_ok"
        );
        assert_eq!(
            sa.bonferroni_width_mult.map(f64::to_bits),
            sb.bonferroni_width_mult.map(f64::to_bits),
            "subj {i} bonf"
        );
        match (&sa.curve_c3, &sb.curve_c3) {
            (Some(ca), Some(cb)) => {
                assert_eq!(ca.len(), cb.len(), "subj {i} curve_c3 len");
                for (j, (pa, pb)) in ca.iter().zip(cb.iter()).enumerate() {
                    assert_eq!(pa.time.to_bits(), pb.time.to_bits(), "subj {i} c3 pt {j} t");
                    assert_eq!(pa.conc.to_bits(), pb.conc.to_bits(), "subj {i} c3 pt {j} c");
                }
            }
            (None, None) => {}
            _ => panic!("subj {i} curve_c3 presence mismatch"),
        }
    }
}
