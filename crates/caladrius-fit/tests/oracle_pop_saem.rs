#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: helpers panic on purpose
//! Six-level oracle, cross-parity, edge-case, and determinism suite for SAEM (`method = "saem"`).
//!
//! Levels:
//! 1. Refusals and option boundaries (`oracle/expected/pop/errors.json` + SAEM option rules).
//! 2. Autonomous Importance Sampling (`evaluate_only = true`) against 256-bit exact marginals
//!    (`lin_*` closed-form cases and `q = 1` `exact_marginal` quadrature cases in `exact/`).
//! 3. Analytical exact `identity_linear` (`POP-MOD-05`, all 6 cases in `fit_exact/`): 3 interior
//!    cases (theta, Omega, xi.a, OFV, BIC_LME, Louis SE) and 3 boundary cases (collapse flags).
//! 4. Nonlinear exact likelihood D-06 (`sealed_fit/accurate.json`, `pk1.oral_1` + `combined`):
//!    replicates 1..=10 vs `quadrature` (exact MLE) vs `linearised` (FOCE-I).
//! 5. Cross-parity against informational `second_look/saemix.json` (10 cases) and Caladrius
//!    `foce_i` (all 4 error models), feature & boundary stress cases (non-IIV `tlag == 0.0`,
//!    inward-rounding active bound, `prior_unbound.is_empty()`, `pk2.iv_bolus` q=3 block,
//!    `simulated_annealing = false`, `is_proposal = "gaussian"`, singularity refusal, `m <= p_f`,
//!    all-fixed `k = 0`), and 5-seed stability.
//! 6. Bit-exact determinism (`to_bits()`) across repeated runs with the same seed.
//!
//! Run with `--release -- --nocapture` to inspect measured errors backing `caladrius-testkit`.

use caladrius_fit::pop::{self, PopRequest, influence};
use caladrius_math::log as math_log;
use caladrius_testkit::{
    PopModel, PopSubject, SAEM_D06_QUADRATURE_OFV_ABS, SAEM_D06_QUADRATURE_THETA_REL,
    SAEM_EXACT_ESTIMATE_SE, SAEM_EXACT_OFV_ABS, SAEM_EXACT_SE_REL, SAEM_FIT_EXACT_BOUNDARY_OFV_ABS,
    SAEM_FIT_EXACT_BOUNDARY_THETA_REL, SAEM_FIT_EXACT_BOUNDARY_XI_REL, SAEM_FIT_EXACT_OFV_ABS,
    SAEM_FIT_EXACT_OMEGA_REL, SAEM_FIT_EXACT_SE_REL, SAEM_FIT_EXACT_THETA_REL,
    SAEM_FIT_EXACT_XI_REL, SAEM_IDENTITY_ABS, SAEM_IS_EXACT_OFV_ABS, SAEM_IS_EXACT_Z,
    SAEM_MULTISEED_THETA_SPREAD_REL, SAEM_VS_FOCEI_OFV_ABS, SAEM_VS_FOCEI_THETA_REL,
    SAEM_VS_SAEMIX_OFV_ABS, SAEM_VS_SAEMIX_THETA_REL, load_pop_errors, load_pop_exact_case,
    load_pop_fit_case, load_pop_ofv_case, load_pop_saem_exact, load_pop_saemix, load_pop_sealed,
    load_pop_sealed_fits, load_pop_sealed_replicate,
};
use serde_json::{Value, json};

const LN_2PI: f64 = std::f64::consts::TAU; // helper replaced via math_log(TAU)

fn f(text: &str) -> f64 {
    text.trim()
        .parse::<f64>()
        .unwrap_or_else(|e| panic!("`{text}` is not a number: {e}"))
}

fn run_json(request: &Value) -> Result<Value, (String, String)> {
    let mut input: PopRequest = serde_json::from_value(request.clone())
        .map_err(|e| ("invalid_request".to_owned(), e.to_string()))?;
    if let Some(path) = &input.dataset_file {
        let full = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../oracle")
            .join(path);
        let text = std::fs::read_to_string(&full).map_err(|e| {
            (
                "invalid_option".to_owned(),
                format!("option `dataset_file`: cannot read `{path}` ({e})"),
            )
        })?;
        input.dataset_text = Some(text);
    }
    match pop::run(&input) {
        Ok(answer) => {
            serde_json::to_value(&answer).map_err(|e| ("invalid_answer".to_owned(), e.to_string()))
        }
        Err(e) => Err((e.code.id().to_owned(), e.message)),
    }
}

fn model_request(model: &PopModel, subjects: &[PopSubject], options: Value) -> Value {
    let initial: serde_json::Map<String, Value> = model
        .theta
        .iter()
        .map(|(k, v)| (k.clone(), json!(f(v))))
        .collect();
    let omega: Vec<Vec<f64>> = model
        .omega
        .iter()
        .map(|r| r.iter().map(|t| f(t)).collect())
        .collect();
    let error_init: Vec<f64> = match model.error_model.as_str() {
        "additive" => vec![f(&model.xi["a"])],
        "proportional" => vec![f(&model.xi["b"])],
        _ => vec![f(&model.xi["a"]), f(&model.xi["b"])],
    };
    let mut req = json!({
        "model": model.name,
        "initial": initial,
        "random_effects": model.random_effects,
        "omega": omega,
        "omega_shape": if model.omega_is_block() { "block" } else { "diagonal" },
        "error_model": model.error_model,
        "error_init": error_init,
        "options": options,
        "subjects": subjects.iter().map(|s| json!({
            "id": s.id,
            "dose": f(&s.dose),
            "time": s.time.iter().map(|t| f(t)).collect::<Vec<_>>(),
            "y": s.y.iter().map(|t| f(t)).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    });
    if let Some(z) = &model.z_powers {
        req["model_options"] = json!({ "z_powers": z });
    }
    req
}

fn same_bits(a: &Value, b: &Value, path: &str) {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (xf, yf) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            assert_eq!(xf.to_bits(), yf.to_bits(), "{path}: {xf:e} vs {yf:e}");
        }
        (Value::Array(x), Value::Array(y)) => {
            assert_eq!(x.len(), y.len(), "{path}: array len mismatch");
            for (i, (u, v)) in x.iter().zip(y).enumerate() {
                same_bits(u, v, &format!("{path}[{i}]"));
            }
        }
        (Value::Object(x), Value::Object(y)) => {
            let kx: Vec<_> = x.keys().collect();
            let ky: Vec<_> = y.keys().collect();
            assert_eq!(kx, ky, "{path}: object keys mismatch");
            for (k, u) in x {
                same_bits(u, &y[k], &format!("{path}.{k}"));
            }
        }
        _ => assert_eq!(a, b, "{path}"),
    }
}

fn rel_err(got: f64, want: f64) -> f64 {
    let denom = want.abs().max(1.0);
    (got - want).abs() / denom
}

// ---------------------------------------------------------------- Level 1: refusals & boundaries

#[test]
fn level1_refusals_and_option_boundaries_under_saem() {
    let cases = load_pop_errors().unwrap();
    let mut checked_refusals = 0usize;
    for c in &cases {
        if !c.constructible || c.expect != "refused" {
            continue;
        }
        let Some(mut req) = c.request.clone() else {
            continue;
        };
        // Skip rows explicitly testing invalid `options.method`.
        let method_set = req
            .get("options")
            .and_then(|o| o.get("method"))
            .and_then(Value::as_str);
        if method_set.is_some() {
            continue;
        }
        if !req.get("options").is_some_and(Value::is_object) {
            req["options"] = json!({});
        }
        req["options"]["method"] = json!("saem");
        req["options"]["seed"] = json!(101);
        req["options"]["saem"] = json!({ "k1": 5, "k2": 5, "n_chains": 1, "is_draws": 100 });
        let err =
            run_json(&req).expect_err(&format!("case {} should be refused under saem", c.case));
        if let Some(expected) = &c.error {
            if let Some(code) = &expected.code {
                assert_eq!(&err.0, code, "case {}: got err {:?}", c.case, err);
            }
        }
        checked_refusals += 1;
    }
    eprintln!("Level 1: {checked_refusals} errors.json refusal rows refused under saem");
    assert!(checked_refusals >= 20, "expected >= 20 refusal rows");

    // SAEM-specific option refusals.
    let base_subjects = json!([
        { "id": "S1", "dose": 100.0, "time": [0.5, 1.0, 2.0, 4.0], "y": [1.8, 1.6, 1.3, 0.9] },
        { "id": "S2", "dose": 100.0, "time": [0.5, 1.0, 2.0, 4.0], "y": [2.1, 1.9, 1.5, 1.0] }
    ]);
    let make = |opts: Value| {
        json!({
            "model": "pk1.iv_bolus",
            "initial": { "v": 50.0, "cl": 5.0 },
            "random_effects": ["cl", "v"],
            "omega": [[0.09, 0.0], [0.0, 0.04]],
            "error_model": "additive",
            "error_init": [0.1],
            "options": opts,
            "subjects": base_subjects,
        })
    };
    for method in ["foce_i", "foce", "fo"] {
        assert_eq!(
            run_json(&make(
                json!({ "method": method, "seed": 7, "evaluate_only": true })
            ))
            .unwrap_err()
            .0,
            "invalid_option"
        );
        assert_eq!(
            run_json(&make(
                json!({ "method": method, "saem": { "k1": 5 }, "evaluate_only": true })
            ))
            .unwrap_err()
            .0,
            "invalid_option"
        );
    }
    assert_eq!(
        run_json(&make(
            json!({ "method": "saem", "saem": { "is_proposal": "gaussian", "is_df": 5 } })
        ))
        .unwrap_err()
        .0,
        "invalid_option"
    );

    // `pop.influence` refuses SAEM.
    let req: PopRequest = serde_json::from_value(make(json!({
        "method": "saem",
        "saem": { "k1": 5, "k2": 5, "n_chains": 1, "is_draws": 100 }
    })))
    .unwrap();
    let inf_err = influence(&pop::InfluenceRequest {
        request: req,
        groups: Default::default(),
    })
    .unwrap_err();
    assert_eq!(inf_err.code.id(), "invalid_option");
}

// ---------------------------------------------------------------- Level 2: autonomous IS

#[test]
fn level2_autonomous_is_matches_exact_256bit_marginals() {
    let ln2pi = math_log(LN_2PI);
    let linear_cases = [
        "lin_q1_unbalanced",
        "lin_q2_diag",
        "lin_q2_block",
        "lin_q3_block",
    ];
    let nonlinear_cases = [
        "int_iv_prop_q1",
        "int_iv_comb_q1_large",
        "int_oral_comb_q1",
        "int_pk2_combsd_q1",
        "nl_iv_q1",
        "nl_oral_q1",
        "nl_oral_q1_large_omega",
        "nl_pk2_q1",
        "nl_px5",
    ];

    let mut max_z = 0.0_f64;
    let mut max_abs = 0.0_f64;

    for id in linear_cases.iter().chain(nonlinear_cases.iter()) {
        let c = load_pop_exact_case(id).unwrap();
        let exact_full = if let Some(s) = c.expected.total_full.get("exact_marginal") {
            f(s)
        } else {
            f(&c.expected.total_full["laplace_full"])
        };

        let opts = json!({
            "method": "saem",
            "ofv_convention": "full",
            "evaluate_only": true,
            "seed": 123_456,
            "saem": { "is_draws": 5_000, "is_proposal": "student_t", "is_df": 5 },
        });
        let req = model_request(&c.model, &c.subjects, opts);
        let ans = run_json(&req).unwrap_or_else(|e| panic!("{id}: {e:?}"));

        assert_eq!(ans["status"], "evaluated");
        assert_eq!(ans["method"], "saem");
        assert!(ans.get("estimate").is_none());
        assert!(ans["saem"].get("mcmc").is_none());
        assert!(ans["saem"].get("trace").is_none());

        let ofv_is = ans["ofv"].as_f64().unwrap();
        let mc_se = ans["saem"]["importance_sampling"]["mc_se_ofv"]
            .as_f64()
            .unwrap();
        let gap = (ofv_is - exact_full).abs();
        let z = if mc_se > 0.0 { gap / mc_se } else { 0.0 };
        max_z = max_z.max(z);
        max_abs = max_abs.max(gap);
        eprintln!(
            "Level 2 [{id}]: ofv_is={ofv_is:.6}, exact={exact_full:.6}, gap={gap:.6}, mc_se={mc_se:.6}, z={z:.2}"
        );
        assert!(
            z <= SAEM_IS_EXACT_Z,
            "{id}: z={z:.3} > {SAEM_IS_EXACT_Z} (gap={gap}, mc_se={mc_se})"
        );
        assert!(
            gap <= SAEM_IS_EXACT_OFV_ABS,
            "{id}: gap={gap} > {SAEM_IS_EXACT_OFV_ABS}"
        );

        // `no_2pi` shift identity.
        let opts_no2pi = json!({
            "method": "saem",
            "ofv_convention": "no_2pi",
            "evaluate_only": true,
            "seed": 123_456,
            "saem": { "is_draws": 5_000, "is_proposal": "student_t", "is_df": 5 },
        });
        let ans_no2pi = run_json(&model_request(&c.model, &c.subjects, opts_no2pi)).unwrap();
        let n_obs = c.expected.n_obs as f64;
        let diff = (ofv_is - ans_no2pi["ofv"].as_f64().unwrap()) - n_obs * ln2pi;
        assert!(
            diff.abs() <= SAEM_IDENTITY_ABS,
            "{id}: no_2pi shift diff={diff}"
        );
    }
    eprintln!("Level 2 summary: max_z={max_z:.3}, max_abs={max_abs:.6}");
}

// ---------------------------------------------------------------- Level 3: fit_exact (6 cases)

#[test]
fn level3a_fit_exact_interior() {
    let interior = ["fit_q1_h38", "fit_q2_diag", "fit_q2_block"];

    let mut max_theta_rel = 0.0_f64;
    let mut max_omega_rel = 0.0_f64;
    let mut max_xi_rel = 0.0_f64;
    let mut max_ofv_abs = 0.0_f64;
    let mut max_se_rel = 0.0_f64;

    for id in interior {
        let c = load_pop_fit_case(id).unwrap();
        let opts = json!({
            "method": "saem",
            "seed": 123_456,
            "covariance": "sandwich",
            "saem": {
                "k1": 300,
                "k2": 200,
                "is_draws": 5_000,
                "simulated_annealing": true,
            },
        });
        let mut req = model_request(&c.starts[0].model, &c.subjects, opts);
        req["omega_shape"] = json!(c.design.omega_shape);
        let ans = run_json(&req).unwrap_or_else(|e| panic!("{id}: {e:?}"));
        assert_eq!(ans["status"], "converged", "{id}: {}", ans["status"]);

        let est = &ans["estimate"];
        let want_t1 = f(&c.expected.theta1);
        let want_t2 = f(&c.expected.theta2);
        let want_xi = f(&c.expected.sigma);
        let want_ofv = f(&c.expected.ofv_full);
        let err_t1 = rel_err(est["theta1"].as_f64().unwrap(), want_t1);
        let err_t2 = rel_err(est["theta2"].as_f64().unwrap(), want_t2);
        let err_xi = rel_err(est["xi"]["a"].as_f64().unwrap(), want_xi);
        let err_ofv = (ans["ofv"].as_f64().unwrap() - want_ofv).abs();
        max_theta_rel = max_theta_rel.max(err_t1).max(err_t2);
        max_xi_rel = max_xi_rel.max(err_xi);
        max_ofv_abs = max_ofv_abs.max(err_ofv);

        let is_block = c.design.omega_shape == "block";
        let q = c.model.random_effects.len();
        let mut case_omega_rel = 0.0_f64;
        for r in 0..q {
            for col in 0..=r {
                if !is_block && r != col {
                    continue;
                }
                let got = est["omega_full"][r][col].as_f64().unwrap();
                let want = f(&c.expected.omega[r][col]);
                let e = rel_err(got, want);
                case_omega_rel = case_omega_rel.max(e);
            }
        }
        max_omega_rel = max_omega_rel.max(case_omega_rel);

        // Compare Louis SE (`r`, `s`, `sandwich`) against exact SEs recorded in `standard_errors`.
        let se_params = c.standard_errors["parameters"].as_array().unwrap();
        let mut case_se_rel = 0.0_f64;
        for kind in ["r", "s", "sandwich"] {
            let want_arr = c.standard_errors[kind].as_array().unwrap();
            for (idx, p) in se_params.iter().enumerate() {
                let pname = p.as_str().unwrap();
                let want_se = want_arr[idx].as_f64().unwrap();
                let got_se = match pname {
                    "theta1" => ans["se_by_kind"][kind]["theta1"].as_f64().unwrap(),
                    "theta2" => ans["se_by_kind"][kind]["theta2"].as_f64().unwrap(),
                    "xi.a" => ans["se_by_kind"][kind]["xi"]["a"].as_f64().unwrap(),
                    "omega_full[0][0]" => ans["se_by_kind"][kind]["omega_full"][0][0]
                        .as_f64()
                        .unwrap(),
                    "omega_full[1][0]" => ans["se_by_kind"][kind]["omega_full"][1][0]
                        .as_f64()
                        .unwrap(),
                    "omega_full[1][1]" => ans["se_by_kind"][kind]["omega_full"][1][1]
                        .as_f64()
                        .unwrap(),
                    other => panic!("unexpected SE label {other}"),
                };
                let e = (got_se - want_se).abs() / want_se.abs();
                case_se_rel = case_se_rel.max(e);
            }
        }
        max_se_rel = max_se_rel.max(case_se_rel);

        // BIC_LME identity check.
        let m = c.design.m as f64;
        let n = c.design.n_observations as f64;
        let d_r = c.model.random_effects.len() + if is_block { q * (q + 1) / 2 } else { q };
        let d_f = (2 - c.model.random_effects.len()) + 1;
        let want_bic_lme =
            ans["ofv"].as_f64().unwrap() + (d_r as f64) * math_log(m) + (d_f as f64) * math_log(n);
        let bic_lme_gap = (ans["bic_lme"].as_f64().unwrap() - want_bic_lme).abs();
        assert!(
            bic_lme_gap <= SAEM_IDENTITY_ABS,
            "{id}: bic_lme_gap={bic_lme_gap}"
        );

        eprintln!(
            "Level 3a [{id}]: t1_rel={err_t1:.5}, t2_rel={err_t2:.5}, omega_rel={case_omega_rel:.5}, xi_rel={err_xi:.5}, ofv_abs={err_ofv:.5}, se_rel={case_se_rel:.5}"
        );
        assert!(err_t1 <= SAEM_FIT_EXACT_THETA_REL && err_t2 <= SAEM_FIT_EXACT_THETA_REL);
        assert!(case_omega_rel <= SAEM_FIT_EXACT_OMEGA_REL);
        assert!(err_xi <= SAEM_FIT_EXACT_XI_REL);
        assert!(err_ofv <= SAEM_FIT_EXACT_OFV_ABS);
        assert!(case_se_rel <= SAEM_FIT_EXACT_SE_REL);
    }

    eprintln!(
        "Level 3a summary: max_theta_rel={max_theta_rel:.5}, max_omega_rel={max_omega_rel:.5}, max_xi_rel={max_xi_rel:.5}, max_ofv_abs={max_ofv_abs:.5}, max_se_rel={max_se_rel:.5}"
    );
}

#[test]
fn level3b_fit_exact_boundary() {
    let boundary = [
        "fit_q1_boundary",
        "fit_q2_diag_boundary",
        "fit_q2_block_boundary",
    ];
    let mut max_theta_rel = 0.0_f64;
    let mut max_xi_rel = 0.0_f64;
    let mut max_ofv_abs = 0.0_f64;

    for id in boundary {
        let c = load_pop_fit_case(id).unwrap();
        let opts = json!({
            "method": "saem",
            "seed": 123_456,
            "covariance": "sandwich",
            "saem": {
                "k1": 300,
                "k2": 200,
                "is_draws": 5_000,
                "simulated_annealing": true,
            },
        });
        let mut req = model_request(&c.starts[0].model, &c.subjects, opts);
        req["omega_shape"] = json!(c.design.omega_shape);
        let ans = run_json(&req).unwrap_or_else(|e| panic!("{id}: {e:?}"));
        let flags: Vec<String> = ans["covariance"]["flags"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let collapsed: Vec<String> = ans["covariance"]["collapsed"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let want_ofv = f(&c.expected.ofv_full);
        let ofv_gap = (ans["ofv"].as_f64().unwrap() - want_ofv).abs();
        let t1_rel = rel_err(
            ans["estimate"]["theta1"].as_f64().unwrap(),
            f(&c.expected.theta1),
        );
        let t2_rel = rel_err(
            ans["estimate"]["theta2"].as_f64().unwrap(),
            f(&c.expected.theta2),
        );
        let xi_rel = rel_err(
            ans["estimate"]["xi"]["a"].as_f64().unwrap(),
            f(&c.expected.sigma),
        );
        max_theta_rel = max_theta_rel.max(t1_rel).max(t2_rel);
        max_xi_rel = max_xi_rel.max(xi_rel);
        max_ofv_abs = max_ofv_abs.max(ofv_gap);
        eprintln!(
            "Level 3b boundary [{id}]: status={}, flags={flags:?}, collapsed={collapsed:?}, omega={}, t1_rel={t1_rel:.5}, t2_rel={t2_rel:.5}, xi_rel={xi_rel:.5}, ofv_gap={ofv_gap:.5}",
            ans["status"], ans["estimate"]["omega_full"]
        );
        assert!(
            matches!(ans["status"].as_str(), Some("converged" | "at_bound")),
            "{id}: {}",
            ans["status"]
        );
        // The variance that is 0 at the maximum is named, and has no standard error.
        let (flag, re) = match id {
            "fit_q1_boundary" => ("omega_collapse", "intercept"),
            "fit_q2_diag_boundary" => ("omega_collapse", "slope"),
            _ => ("omega_singular", "slope"),
        };
        assert!(flags.iter().any(|fl| fl == flag), "{id}: flags={flags:?}");
        assert_eq!(collapsed, [re], "{id}");
        if flag == "omega_collapse" {
            let se = &ans["se"]["omega_diagonal"][re];
            assert!(se.is_null(), "{id}: SE {se}");
        }
        assert!(
            t1_rel <= SAEM_FIT_EXACT_BOUNDARY_THETA_REL
                && t2_rel <= SAEM_FIT_EXACT_BOUNDARY_THETA_REL
        );
        assert!(xi_rel <= SAEM_FIT_EXACT_BOUNDARY_XI_REL);
        assert!(ofv_gap <= SAEM_FIT_EXACT_BOUNDARY_OFV_ABS);
    }

    eprintln!(
        "Level 3b summary: max_theta_rel={max_theta_rel:.5}, max_xi_rel={max_xi_rel:.5}, max_ofv_abs={max_ofv_abs:.5}"
    );
}

// ---------------------------------------------------------------- Level 4: D-06 accurate.json

#[test]
fn level4_d06_nonlinear_combined_matches_quadrature() {
    let sealed = load_pop_sealed("accurate").unwrap();
    let fits = load_pop_sealed_fits("accurate").unwrap();
    let quad_rows = fits.form("quadrature", sealed.design.replicates).unwrap();
    let lin_rows = fits.form("linearised", sealed.design.replicates).unwrap();

    let n_reps = 10usize;
    let mut sum_saem = [0.0_f64; 3];
    let mut sum_quad = [0.0_f64; 3];
    let mut sum_lin = [0.0_f64; 3];
    let mut max_ofv_gap = 0.0_f64;

    for k in 1..=n_reps {
        let subjects = load_pop_sealed_replicate(&sealed, k).unwrap();
        let q_row = quad_rows[k - 1];
        let l_row = lin_rows[k - 1];
        let opts = json!({
            "method": "saem",
            "seed": 500 + (k as u64),
            "saem": {
                "k1": 200,
                "k2": 100,
                "n_chains": 2,
                "is_draws": 2_000,
            },
        });
        let req = model_request(&sealed.model, &subjects, opts);
        let ans = run_json(&req).unwrap_or_else(|e| panic!("rep {k}: {e:?}"));
        assert!(matches!(
            ans["status"].as_str(),
            Some("converged" | "at_bound")
        ));

        let est = &ans["estimate"];
        let saem_vals = [
            est["cl"].as_f64().unwrap(),
            est["v"].as_f64().unwrap(),
            est["ka"].as_f64().unwrap(),
        ];
        let quad_vals = [q_row.cl, q_row.v, q_row.ka];
        let lin_vals = [l_row.cl, l_row.v, l_row.ka];
        for i in 0..3 {
            sum_saem[i] += saem_vals[i];
            sum_quad[i] += quad_vals[i];
            sum_lin[i] += lin_vals[i];
        }
        let ofv_gap = (ans["ofv"].as_f64().unwrap() - q_row.ofv).abs();
        max_ofv_gap = max_ofv_gap.max(ofv_gap);
        eprintln!(
            "Level 4 [rep {k}]: cl saem={:.4} quad={:.4} focei={:.4} | ofv_gap_vs_quad={ofv_gap:.4}",
            saem_vals[0], quad_vals[0], lin_vals[0]
        );
        assert!(
            ofv_gap <= SAEM_D06_QUADRATURE_OFV_ABS,
            "rep {k}: ofv_gap={ofv_gap} > {SAEM_D06_QUADRATURE_OFV_ABS}"
        );
    }

    let inv_n = 1.0 / (n_reps as f64);
    for (idx, name) in ["cl", "v", "ka"].iter().enumerate() {
        let m_saem = sum_saem[idx] * inv_n;
        let m_quad = sum_quad[idx] * inv_n;
        let m_lin = sum_lin[idx] * inv_n;
        let r = (m_saem - m_quad).abs() / m_quad.abs();
        eprintln!(
            "Level 4 mean [{name}]: saem={m_saem:.5}, quad={m_quad:.5}, focei={m_lin:.5}, rel_vs_quad={r:.5}"
        );
        assert!(
            r <= SAEM_D06_QUADRATURE_THETA_REL,
            "{name}: rel_vs_quad={r} > {SAEM_D06_QUADRATURE_THETA_REL}"
        );
    }
    eprintln!("Level 4 summary: max_ofv_gap_vs_quad={max_ofv_gap:.5}");
}

// ---------------------------------------------------------------- Level 5: saemix, foce_i, edge cases, multi-seed

#[test]
fn level5a_cross_parity_saemix_10_cases() {
    let saemix = load_pop_saemix().unwrap();
    let mut max_saemix_theta_rel = 0.0_f64;
    let mut max_saemix_ofv_abs = 0.0_f64;
    let mut max_focei_theta_rel = 0.0_f64;
    let mut max_focei_ofv_abs = 0.0_f64;

    for sc in &saemix.cases {
        let ofv_case = load_pop_ofv_case(&sc.id).unwrap();
        let saem_opts = json!({
            "method": "saem",
            "seed": 123_456,
            "saem": { "k1": 250, "k2": 120, "is_draws": 2_000 },
        });
        let saem_ans = run_json(&model_request(
            &ofv_case.model,
            &ofv_case.subjects,
            saem_opts,
        ))
        .unwrap_or_else(|e| panic!("saem {}: {e:?}", sc.id));
        let focei_opts = json!({ "method": "foce_i" });
        let focei_ans = run_json(&model_request(
            &ofv_case.model,
            &ofv_case.subjects,
            focei_opts,
        ))
        .unwrap_or_else(|e| panic!("foce_i {}: {e:?}", sc.id));

        let mut case_sx_rel = 0.0_f64;
        let mut case_fi_rel = 0.0_f64;
        for (name, &sx_val) in &sc.theta_hat {
            let s_val = saem_ans["estimate"][name].as_f64().unwrap();
            let f_val = focei_ans["estimate"][name].as_f64().unwrap();
            case_sx_rel = case_sx_rel.max((s_val - sx_val).abs() / sx_val.abs());
            case_fi_rel = case_fi_rel.max((s_val - f_val).abs() / f_val.abs());
        }
        let s_ofv = saem_ans["ofv"].as_f64().unwrap();
        let f_ofv = focei_ans["ofv"].as_f64().unwrap();
        let sx_ofv_gap = (s_ofv - sc.minus2ll_is).abs();
        let fi_ofv_gap = (s_ofv - f_ofv).abs();
        max_saemix_theta_rel = max_saemix_theta_rel.max(case_sx_rel);
        max_saemix_ofv_abs = max_saemix_ofv_abs.max(sx_ofv_gap);
        max_focei_theta_rel = max_focei_theta_rel.max(case_fi_rel);
        max_focei_ofv_abs = max_focei_ofv_abs.max(fi_ofv_gap);

        eprintln!(
            "Level 5a [{}]: vs_saemix(theta_rel={case_sx_rel:.4}, ofv_gap={sx_ofv_gap:.4}) | vs_focei(theta_rel={case_fi_rel:.4}, ofv_gap={fi_ofv_gap:.4})",
            sc.id
        );
        assert!(case_sx_rel <= SAEM_VS_SAEMIX_THETA_REL, "{}", sc.id);
        assert!(sx_ofv_gap <= SAEM_VS_SAEMIX_OFV_ABS, "{}", sc.id);
        assert!(case_fi_rel <= SAEM_VS_FOCEI_THETA_REL, "{}", sc.id);
        assert!(fi_ofv_gap <= SAEM_VS_FOCEI_OFV_ABS, "{}", sc.id);
    }
    eprintln!(
        "Level 5a summary: max_saemix(theta_rel={max_saemix_theta_rel:.4}, ofv_abs={max_saemix_ofv_abs:.4}), max_focei(theta_rel={max_focei_theta_rel:.4}, ofv_abs={max_focei_ofv_abs:.4})"
    );
}

#[test]
fn level5b_cross_parity_focei_combined_error_models() {
    let mut max_focei_theta_rel = 0.0_f64;
    let mut max_focei_ofv_abs = 0.0_f64;
    for id in ["theoph_combined", "theoph_combined_sd"] {
        let ofv_case = load_pop_ofv_case(id).unwrap();
        let saem_ans = run_json(&model_request(
            &ofv_case.model,
            &ofv_case.subjects,
            json!({ "method": "saem", "seed": 123_456, "saem": { "k1": 250, "k2": 120, "is_draws": 2_000 } }),
        ))
        .unwrap();
        let focei_ans = run_json(&model_request(
            &ofv_case.model,
            &ofv_case.subjects,
            json!({ "method": "foce_i" }),
        ))
        .unwrap();
        let mut r = 0.0_f64;
        for name in ofv_case.model.theta.keys() {
            let s_val = saem_ans["estimate"][name].as_f64().unwrap();
            let f_val = focei_ans["estimate"][name].as_f64().unwrap();
            r = r.max((s_val - f_val).abs() / f_val.abs());
        }
        let ofv_gap =
            (saem_ans["ofv"].as_f64().unwrap() - focei_ans["ofv"].as_f64().unwrap()).abs();
        max_focei_theta_rel = max_focei_theta_rel.max(r);
        max_focei_ofv_abs = max_focei_ofv_abs.max(ofv_gap);
        eprintln!("Level 5b [{id}]: vs_focei(theta_rel={r:.4}, ofv_gap={ofv_gap:.4})");
        assert!(r <= SAEM_VS_FOCEI_THETA_REL, "{id}");
        assert!(ofv_gap <= SAEM_VS_FOCEI_OFV_ABS, "{id}");
    }
    eprintln!(
        "Level 5b summary: max_focei(theta_rel={max_focei_theta_rel:.4}, ofv_abs={max_focei_ofv_abs:.4})"
    );
}

#[test]
fn level5c_multiseed_stability() {
    let syn = load_pop_ofv_case("syn_oral_additive").unwrap();
    let seeds = [11u64, 22, 33, 44, 55];
    let mut cl_vals = Vec::new();
    let mut v_vals = Vec::new();
    for seed in seeds {
        let ans = run_json(&model_request(
            &syn.model,
            &syn.subjects,
            json!({ "method": "saem", "seed": seed, "saem": { "k1": 250, "k2": 150, "is_draws": 2_000 } }),
        ))
        .unwrap();
        cl_vals.push(ans["estimate"]["cl"].as_f64().unwrap());
        v_vals.push(ans["estimate"]["v"].as_f64().unwrap());
    }
    for (name, mut vals) in [("cl", cl_vals), ("v", v_vals)] {
        vals.sort_by(f64::total_cmp);
        let spread = (vals[vals.len() - 1] - vals[0]) / vals[vals.len() / 2];
        eprintln!("Level 5c multi-seed [{name}]: spread_rel={spread:.5}, vals={vals:?}");
        assert!(
            spread <= SAEM_MULTISEED_THETA_SPREAD_REL,
            "{name}: spread={spread} > {SAEM_MULTISEED_THETA_SPREAD_REL}"
        );
    }
}

#[test]
fn level5d_edge_cases_bounds_tlag_block_singularity() {
    let oral_subjects = json!([
        { "id": "S1", "dose": 100.0, "time": [0.5, 1.0, 2.0, 4.0, 8.0, 12.0], "y": [1.0, 1.5, 1.7, 1.3, 0.8, 0.5] },
        { "id": "S2", "dose": 100.0, "time": [0.5, 1.0, 2.0, 4.0, 8.0, 12.0], "y": [1.2, 1.7, 1.9, 1.4, 0.9, 0.6] },
        { "id": "S3", "dose": 100.0, "time": [0.5, 1.0, 2.0, 4.0, 8.0, 12.0], "y": [0.8, 1.2, 1.4, 1.1, 0.7, 0.4] },
        { "id": "S4", "dose": 100.0, "time": [0.5, 1.0, 2.0, 4.0, 8.0, 12.0], "y": [1.1, 1.6, 1.8, 1.2, 0.75, 0.45] }
    ]);

    // 1. tlag == 0.0 with negative lower bound and normal lower bound.
    for lo in [-0.1, 0.0] {
        let req = json!({
            "model": "pk1.oral_1_lag",
            "initial": { "v": 40.0, "cl": 4.0, "ka": 1.2, "tlag": 0.0 },
            "random_effects": ["cl", "v"],
            "omega": [[0.09, 0.0], [0.0, 0.04]],
            "error_model": "additive",
            "error_init": [0.1],
            "bounds": { "tlag": { "lower": lo, "upper": 0.4 } },
            "options": { "method": "saem", "seed": 7, "saem": { "k1": 20, "k2": 10, "is_draws": 200 } },
            "subjects": oral_subjects,
        });
        let ans = run_json(&req).unwrap_or_else(|e| panic!("tlag lo={lo}: {e:?}"));
        assert!(ans["estimate"]["tlag"].as_f64().unwrap() >= 0.0);
        assert!(ans["ofv"].as_f64().is_some_and(f64::is_finite));
    }

    // 2. Active inward-rounding upper bound (`cl <= 0.3`) -> `at_bound`.
    let bound_ans = run_json(&json!({
        "model": "pk1.oral_1",
        "initial": { "v": 40.0, "cl": 0.3, "ka": 1.2 },
        "random_effects": ["cl", "v"],
        "omega": [[0.09, 0.0], [0.0, 0.04]],
        "error_model": "combined_sd",
        "error_init": [0.05, 0.05],
        "bounds": { "cl": { "upper": 0.3 } },
        "options": { "method": "saem", "seed": 7, "saem": { "k1": 300, "k2": 150, "is_draws": 200 } },
        "subjects": oral_subjects,
    }))
    .unwrap();
    assert_eq!(bound_ans["status"], "at_bound");
    assert!(bound_ans["estimate"]["cl"].as_f64().unwrap() <= 0.3);

    // 3. `prior_unbound.is_empty()` (all mu and Omega fixed, free non-IIV ka + combined).
    let fixed_prior_ans = run_json(&json!({
        "model": "pk1.oral_1",
        "initial": { "ka": 1.2 },
        "random_effects": ["cl", "v"],
        "omega": [[0.04, 0.0], [0.0, 0.04]],
        "fixed": { "cl": 4.0, "v": 40.0, "omega.cl": 0.04, "omega.v": 0.04 },
        "error_model": "combined",
        "error_init": [0.05, 0.05],
        "options": { "method": "saem", "seed": 7, "saem": { "k1": 20, "k2": 10, "is_draws": 200 } },
        "subjects": oral_subjects,
    }))
    .unwrap();
    assert!(fixed_prior_ans["ofv"].as_f64().is_some_and(f64::is_finite));

    // 4. `pk2.iv_bolus` q=3 block + combined + `simulated_annealing = false` + `gaussian` IS.
    let pk2_case = load_pop_ofv_case("syn_pk2_combined").unwrap();
    let pk2_block = run_json(&json!({
        "model": "pk2.iv_bolus",
        "initial": {
            "cl": f(&pk2_case.model.theta["cl"]),
            "vc": f(&pk2_case.model.theta["vc"]),
            "q": f(&pk2_case.model.theta["q"]),
            "vp": f(&pk2_case.model.theta["vp"]),
        },
        "random_effects": ["vp", "cl", "vc"],
        "omega": [[0.04, 0.0, 0.0], [0.0, 0.04, 0.0], [0.0, 0.0, 0.04]],
        "omega_shape": "block",
        "error_model": "combined",
        "error_init": [f(&pk2_case.model.xi["a"]), f(&pk2_case.model.xi["b"])],
        "options": {
            "method": "saem",
            "seed": 19,
            "saem": {
                "k1": 25,
                "k2": 15,
                "is_draws": 300,
                "simulated_annealing": false,
                "is_proposal": "gaussian",
            },
        },
        "subjects": pk2_case.subjects.iter().map(|s| json!({
            "id": s.id,
            "dose": f(&s.dose),
            "time": s.time.iter().map(|t| f(t)).collect::<Vec<_>>(),
            "y": s.y.iter().map(|t| f(t)).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    }))
    .unwrap();
    assert_eq!(
        pk2_block["saem"]["importance_sampling"]["proposal"],
        "gaussian"
    );
    assert!(pk2_block["saem"]["importance_sampling"].get("df").is_none());

    // 5. Strict singularity refusal (single timepoint t=1.0 across all subjects -> collinear theta1/theta2).
    let sing = run_json(&json!({
        "model": "identity_linear",
        "model_options": { "z_powers": [0] },
        "initial": { "theta1": 10.0, "theta2": 0.0 },
        "random_effects": ["intercept"],
        "omega": [[1.0]],
        "error_model": "additive",
        "error_init": [0.5],
        "options": { "method": "saem", "seed": 7, "saem": { "k1": 300, "k2": 150, "is_draws": 300 } },
        "subjects": [
            { "id": "S1", "dose": 1.0, "time": [1.0], "y": [9.5] },
            { "id": "S2", "dose": 1.0, "time": [1.0], "y": [10.4] },
            { "id": "S3", "dose": 1.0, "time": [1.0], "y": [11.0] },
            { "id": "S4", "dose": 1.0, "time": [1.0], "y": [9.0] },
            { "id": "S5", "dose": 1.0, "time": [1.0], "y": [10.1] },
            { "id": "S6", "dose": 1.0, "time": [1.0], "y": [9.7] }
        ],
    }))
    .unwrap();
    assert!(
        sing["se"]["theta2"].is_null(),
        "expected null SE for singular theta2, got {}",
        sing["se"]
    );
    assert!(
        sing["covariance"]["r"]["nc"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "singular"))
            || sing["covariance"]["sandwich"]["nc"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == "singular")),
        "expected singular nc: {}",
        sing["covariance"]
    );

    // 6. Few subjects (`m <= p_f`) and all-fixed (`k == 0`).
    let all_fixed = run_json(&json!({
        "model": "pk1.iv_bolus",
        "initial": {},
        "random_effects": ["cl"],
        "omega": [[0.09]],
        "fixed": { "v": 50.0, "cl": 5.0, "omega.cl": 0.09, "a": 0.1 },
        "error_model": "additive",
        "error_init": [0.1],
        "options": { "method": "saem", "seed": 7, "saem": { "k1": 5, "k2": 5, "is_draws": 100 } },
        "subjects": [
            { "id": "S1", "dose": 100.0, "time": [0.5, 1.0, 2.0], "y": [1.8, 1.6, 1.3] },
            { "id": "S2", "dose": 100.0, "time": [0.5, 1.0, 2.0], "y": [2.1, 1.9, 1.5] }
        ],
    }))
    .unwrap();
    assert_eq!(all_fixed["k"], 0);

    let few_subj = run_json(&json!({
        "model": "pk1.oral_1",
        "initial": { "v": 40.0, "cl": 4.0, "ka": 1.2 },
        "random_effects": ["cl", "v", "ka"],
        "omega": [[0.09, 0.0, 0.0], [0.0, 0.04, 0.0], [0.0, 0.0, 0.16]],
        "error_model": "combined",
        "error_init": [0.05, 0.05],
        "options": { "method": "saem", "seed": 7, "saem": { "k1": 10, "k2": 5, "is_draws": 150 } },
        "subjects": oral_subjects.as_array().unwrap()[..2].to_vec(),
    }))
    .unwrap();
    assert!(
        few_subj["covariance"]["flags"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "few_subjects")),
        "expected few_subjects flag: {}",
        few_subj["covariance"]
    );
}

// ---------------------------------------------------------------- Convergence (`POP-SAEM-10`)

#[test]
fn a_fit_stopped_far_from_the_optimum_is_not_converged() {
    let case = load_pop_ofv_case("indometh_additive").unwrap();
    let fit = |saem: Value| {
        run_json(&model_request(
            &case.model,
            &case.subjects,
            json!({ "method": "saem", "saem": saem }),
        ))
        .unwrap()
    };
    let done = fit(json!({}));
    assert_eq!(done["status"], "converged");
    assert!(done["saem"]["predicted_ofv_decrease"].as_f64().unwrap() < 0.25);
    let stopped = fit(json!({ "k1": 1, "k2": 1, "burn_in": 0 }));
    assert!(stopped["ofv"].as_f64().unwrap() - done["ofv"].as_f64().unwrap() > 1.0);
    assert_eq!(stopped["status"], "max_iterations");
    assert_eq!(stopped["covariance"]["r"]["nc"], json!(["not_converged"]));
    assert!(stopped["se"]["cl"].is_null());

    // The default iterations are not enough from a variance that starts far too small.
    let case = load_pop_ofv_case("syn_oral_additive").unwrap();
    let mut request = model_request(&case.model, &case.subjects, json!({ "method": "saem" }));
    request["omega"] = json!([[0.001, 0.0], [0.0, 0.001]]);
    let slow = run_json(&request).unwrap();
    assert_eq!(slow["status"], "max_iterations");
    assert!(slow["saem"]["predicted_ofv_decrease"].as_f64().unwrap() > 0.25);
}

#[test]
fn an_error_parameter_whose_maximum_is_0_is_put_there() {
    // Replicate 6 of `accurate`: the exact likelihood has its maximum at a = 0.
    let sealed = load_pop_sealed("accurate").unwrap();
    let fits = load_pop_sealed_fits("accurate").unwrap();
    let quadrature = fits.form("quadrature", sealed.design.replicates).unwrap();
    let subjects = load_pop_sealed_replicate(&sealed, 6).unwrap();
    let ans = run_json(&model_request(
        &sealed.model,
        &subjects,
        json!({ "method": "saem", "seed": 506, "saem": { "k1": 200, "k2": 100, "n_chains": 2 } }),
    ))
    .unwrap();
    assert_eq!(ans["status"], "at_bound");
    assert_eq!(ans["estimate"]["xi"]["a"], 0.0);
    assert!(ans["se"]["xi"]["a"].is_null());
    let gap = ans["ofv"].as_f64().unwrap() - quadrature[5].ofv;
    assert!(gap.abs() <= SAEM_D06_QUADRATURE_OFV_ABS, "{gap}");
}

// ---------------------------------------------------------------- Exact likelihood (`saem_exact.json`)

/// Default options against the exact maximum computed in R by quadrature: status, collapsed variances, every
/// estimate, every standard error of kind `r`, OFV.
#[test]
fn default_options_reach_the_exact_maximum_on_10_cases() {
    let file = load_pop_saem_exact().unwrap();
    assert_eq!(file.cases.len(), 10);
    for c in &file.cases {
        // The reference is precise enough for the tolerance on the OFV.
        assert!(
            (c.ofv_finer - c.ofv).abs() < 0.01 * SAEM_EXACT_OFV_ABS,
            "{}",
            c.id
        );
        let case = load_pop_ofv_case(&c.id).unwrap();
        let options = json!({ "method": "saem", "seed": 123_456 });
        let a = run_json(&model_request(&case.model, &case.subjects, options)).unwrap();
        assert_eq!(a["status"], "converged", "{}", c.id);
        let (e, se) = (&a["estimate"], &a["se_by_kind"]["r"]);
        // (name, estimate, its SE, exact value, its SE)
        let mut rows: Vec<(String, Value, Value, f64, f64)> = Vec::new();
        for (name, want) in &c.theta {
            rows.push((
                name.clone(),
                e[name].clone(),
                se[name].clone(),
                *want,
                c.se_theta[name],
            ));
        }
        let mut at_zero = Vec::new();
        for (i, name) in c.random_effects.iter().enumerate() {
            let (got, got_se) = (&e["omega_full"][i][i], &se["omega_full"][i][i]);
            match c.se_omega[i] {
                Some(want_se) => rows.push((
                    format!("omega2.{name}"),
                    got.clone(),
                    got_se.clone(),
                    c.omega[i],
                    want_se,
                )),
                None => {
                    assert!(got_se.is_null(), "{} {name}: {got_se}", c.id);
                    at_zero.push(name.clone());
                }
            }
        }
        let (xi, got) = e["xi"].as_object().unwrap().iter().next().unwrap();
        rows.push((xi.clone(), got.clone(), se["xi"][xi].clone(), c.xi, c.se_xi));

        let collapsed = &a["covariance"]["collapsed"];
        if at_zero.is_empty() {
            assert!(collapsed.is_null(), "{}: {collapsed}", c.id);
        } else {
            assert_eq!(collapsed, &json!(at_zero), "{}", c.id);
        }
        let (mut worst, mut worst_se) = (0.0_f64, 0.0_f64);
        for (name, got, got_se, want, want_se) in rows {
            let z = (got.as_f64().unwrap() - want).abs() / want_se;
            let d = rel_err(got_se.as_f64().unwrap(), want_se);
            assert!(z <= SAEM_EXACT_ESTIMATE_SE, "{} {name}: {z} SE", c.id);
            assert!(d <= SAEM_EXACT_SE_REL, "{} SE of {name}: {d}", c.id);
            (worst, worst_se) = (worst.max(z), worst_se.max(d));
        }
        let gap = (a["ofv"].as_f64().unwrap() - c.ofv).abs();
        eprintln!(
            "{}: estimates {worst:.3} SE, SE {worst_se:.4}, OFV {gap:.4}",
            c.id
        );
        assert!(gap <= SAEM_EXACT_OFV_ABS, "{}: OFV {gap}", c.id);
    }
}

// ---------------------------------------------------------------- Level 6: bit-exact determinism

#[test]
fn level6_bit_exact_determinism_same_seed() {
    let pk2_case = load_pop_ofv_case("syn_pk2_combined").unwrap();
    let req = json!({
        "model": "pk2.iv_bolus",
        "initial": {
            "cl": f(&pk2_case.model.theta["cl"]),
            "vc": f(&pk2_case.model.theta["vc"]),
            "q": f(&pk2_case.model.theta["q"]),
            "vp": f(&pk2_case.model.theta["vp"]),
        },
        "random_effects": ["cl", "vc"],
        "omega": [[0.09, 0.02], [0.02, 0.04]],
        "omega_shape": "block",
        "error_model": "combined",
        "error_init": [f(&pk2_case.model.xi["a"]), f(&pk2_case.model.xi["b"])],
        "options": {
            "method": "saem",
            "seed": 987_654_321,
            "saem": { "k1": 25, "k2": 15, "n_chains": 2, "is_draws": 300 },
        },
        "subjects": pk2_case.subjects.iter().map(|s| json!({
            "id": s.id,
            "dose": f(&s.dose),
            "time": s.time.iter().map(|t| f(t)).collect::<Vec<_>>(),
            "y": s.y.iter().map(|t| f(t)).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    });
    let a = run_json(&req).unwrap();
    let b = run_json(&req).unwrap();
    same_bits(&a, &b, "saem_same_seed");

    let mut req_diff = req;
    req_diff["options"]["seed"] = json!(987_654_322);
    let c = run_json(&req_diff).unwrap();
    assert_ne!(
        a["ofv"].as_f64().unwrap().to_bits(),
        c["ofv"].as_f64().unwrap().to_bits(),
        "different seeds should produce different IS trajectories"
    );
}
