#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: helpers panic on purpose
//! Opaque-box end-to-end tests for `pop.fit` with `options.method = "saem"` across Tiers 1–4:
//! - Tier 1: core workflows (`pk1.iv_bolus`, `pk1.oral_1`, `pk1.oral_1_lag`, `pk2.iv_bolus`,
//!   `diagonal`/`block`, all 4 error models, `evaluate_only`, `ofv_convention`, `covariance`,
//!   `exclude_subjects`, `fixed`, `bounds`, `is_proposal`, `simulated_annealing`, `trace_stride`,
//!   `analysis.get`, `project.save` / `project.open` / `project.replay`).
//! - Tier 2: boundary & negative cases (unknown fields in `options.saem`, invalid SAEM bounds,
//!   `seed`/`saem` refused on non-SAEM methods, `pop.influence` refused on direct and stored SAEM).
//! - Tier 3 & 4: `describe()` schema exposure, bit-exact determinism & seal SHA-256 identity,
//!   `foce_i` seal preservation (no `bic_lme`/`saem` keys), and `Theoph` end-to-end replay.

use std::path::PathBuf;

use caladrius_engine::{CommandError, Engine, describe};
use caladrius_math::log as math_log;
use caladrius_testkit::SAEM_IDENTITY_ABS;
use serde_json::{Value, json};

const LN_2PI_ARG: f64 = std::f64::consts::TAU;

fn ok(engine: &mut Engine, id: &str, params: Value) -> Value {
    match engine.execute(id, params) {
        Ok(v) => v,
        Err(e) => panic!("{id} failed: {e}"),
    }
}

fn err(engine: &mut Engine, id: &str, params: Value) -> CommandError {
    match engine.execute(id, params) {
        Ok(v) => panic!("{id} should have failed, returned {v}"),
        Err(e) => e,
    }
}

fn theoph_csv() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../oracle/data/population/event_theoph.csv");
    std::fs::read_to_string(&path).unwrap()
}

fn synth_iv_csv() -> &'static str {
    "Subject,Time,Conc,Dose\n\
S1,0.5,1.90,100\nS1,1,1.72,100\nS1,2,1.45,100\nS1,4,1.02,100\nS1,8,0.52,100\n\
S2,0.5,2.15,100\nS2,1,1.96,100\nS2,2,1.62,100\nS2,4,1.14,100\nS2,8,0.56,100\n\
S3,0.5,1.65,100\nS3,1,1.50,100\nS3,2,1.24,100\nS3,4,0.88,100\nS3,8,0.44,100\n\
S4,0.5,2.30,100\nS4,1,2.05,100\nS4,2,1.68,100\nS4,4,1.10,100\nS4,8,0.50,100\n"
}

fn synth_oral_csv() -> &'static str {
    "Subject,Time,Conc,Dose\n\
S1,0.5,1.0,100\nS1,1,1.5,100\nS1,2,1.7,100\nS1,4,1.3,100\nS1,8,0.8,100\nS1,12,0.5,100\n\
S2,0.5,1.2,100\nS2,1,1.7,100\nS2,2,1.9,100\nS2,4,1.4,100\nS2,8,0.9,100\nS2,12,0.6,100\n\
S3,0.5,0.8,100\nS3,1,1.2,100\nS3,2,1.4,100\nS3,4,1.1,100\nS3,8,0.7,100\nS3,12,0.4,100\n\
S4,0.5,1.1,100\nS4,1,1.6,100\nS4,2,1.8,100\nS4,4,1.2,100\nS4,8,0.75,100\nS4,12,0.45,100\n"
}

fn engine_with(csv: &str) -> Engine {
    let mut e = Engine::new();
    ok(&mut e, "data.import", json!({ "name": "d", "csv": csv }));
    e
}

fn fast_saem(extra: Value) -> Value {
    let mut base = json!({
        "k1": 12,
        "k2": 8,
        "n_chains": 2,
        "burn_in": 2,
        "mcmc_steps": [1, 1, 1],
        "is_draws": 200,
    });
    if let (Some(m), Value::Object(e)) = (base.as_object_mut(), extra) {
        m.extend(e);
    }
    base
}

fn same_bits(a: &Value, b: &Value, path: &str) {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            assert_eq!(
                x.as_f64().unwrap().to_bits(),
                y.as_f64().unwrap().to_bits(),
                "{path}: {x} vs {y}"
            );
        }
        (Value::Array(x), Value::Array(y)) => {
            assert_eq!(x.len(), y.len(), "{path}: len");
            for (i, (u, v)) in x.iter().zip(y).enumerate() {
                same_bits(u, v, &format!("{path}[{i}]"));
            }
        }
        (Value::Object(x), Value::Object(y)) => {
            assert_eq!(
                x.keys().collect::<Vec<_>>(),
                y.keys().collect::<Vec<_>>(),
                "{path}: keys"
            );
            for (k, u) in x {
                same_bits(u, &y[k], &format!("{path}.{k}"));
            }
        }
        _ => assert_eq!(a, b, "{path}"),
    }
}

fn assert_common_saem(ans: &Value, expected_status: &str) {
    assert_eq!(ans["method"], "saem");
    assert_eq!(ans["status"], expected_status);
    assert!(ans["ofv"].as_f64().is_some_and(f64::is_finite));
    assert!(ans["bic_lme"].as_f64().is_some_and(f64::is_finite));
    assert_eq!(ans["saem"]["rng_spec"], "splitmix64-box-muller-v1");
    assert!(
        ans["saem"]["importance_sampling"]["ess_min"]
            .as_f64()
            .is_some()
    );
}

// ---------------------------------------------------------------- Tier 1: core workflows

#[test]
fn tier1_models_error_models_shapes_and_options() {
    // pk1.iv_bolus with all 4 error models + diagonal/block + covariance kinds + trace_stride.
    let mut e_iv = engine_with(synth_iv_csv());
    for (err_model, init) in [
        ("additive", json!([0.1])),
        ("proportional", json!([0.1])),
        ("combined", json!([0.05, 0.08])),
        ("combined_sd", json!([0.05, 0.08])),
    ] {
        let cov = match err_model {
            "additive" => "sandwich",
            "proportional" => "r",
            _ => "s",
        };
        let shape = if err_model == "proportional" || err_model == "combined" {
            "block"
        } else {
            "diagonal"
        };
        let omega = if shape == "block" {
            json!([[0.09, 0.01], [0.01, 0.04]])
        } else {
            json!([[0.09, 0.0], [0.0, 0.04]])
        };
        let ans = ok(
            &mut e_iv,
            "pop.fit",
            json!({
                "worksheet": 1,
                "model": "pk1.iv_bolus",
                "initial": { "v": 50.0, "cl": 5.0 },
                "random_effects": ["cl", "v"],
                "omega": omega,
                "omega_shape": shape,
                "error_model": err_model,
                "error_init": init,
                "options": {
                    "method": "saem",
                    "seed": 11,
                    "covariance": cov,
                    "saem": fast_saem(json!({ "trace_stride": 3 })),
                },
            }),
        );
        assert_common_saem(&ans, ans["status"].as_str().unwrap());
        assert_eq!(ans["covariance"]["printed"], cov);
        assert!(ans["saem"]["mcmc"].is_object());
        assert!(
            ans["saem"]["trace"]
                .as_array()
                .is_some_and(|t| t.len() >= 4 && t.len() < 20)
        );
    }

    // pk1.oral_1_lag with bounds + fixed + excluded subject + gaussian IS + simulated_annealing=false.
    let mut e_oral = engine_with(synth_oral_csv());
    let ans_lag = ok(
        &mut e_oral,
        "pop.fit",
        json!({
            "worksheet": 1,
            "model": "pk1.oral_1_lag",
            "initial": { "cl": 4.0, "ka": 1.2, "tlag": 0.1 },
            "random_effects": ["cl", "v"],
            "omega": [[0.09, 0.0], [0.0, 0.04]],
            "error_model": "additive",
            "error_init": [0.1],
            "fixed": { "v": 40.0 },
            "bounds": { "tlag": { "lower": 0.0, "upper": 0.4 } },
            "options": {
                "method": "saem",
                "seed": 23,
                "exclude_subjects": ["S4"],
                "saem": fast_saem(json!({
                    "is_proposal": "gaussian",
                    "simulated_annealing": false,
                })),
            },
        }),
    );
    assert_common_saem(&ans_lag, ans_lag["status"].as_str().unwrap());
    assert_eq!(ans_lag["n_subjects"], 3);
    assert_eq!(ans_lag["estimate"]["v"], 40.0);
    assert_eq!(
        ans_lag["saem"]["importance_sampling"]["proposal"],
        "gaussian"
    );
    assert!(ans_lag["saem"]["importance_sampling"].get("df").is_none());

    // pk2.iv_bolus + evaluate_only + full vs no_2pi convention identity.
    let eval_full = ok(
        &mut e_iv,
        "pop.fit",
        json!({
            "worksheet": 1,
            "model": "pk2.iv_bolus",
            "initial": { "cl": 5.0, "vc": 25.0, "q": 2.0, "vp": 25.0 },
            "random_effects": ["cl", "vc"],
            "omega": [[0.09, 0.0], [0.0, 0.04]],
            "error_model": "additive",
            "error_init": [0.1],
            "options": {
                "method": "saem",
                "ofv_convention": "full",
                "evaluate_only": true,
                "seed": 77,
                "saem": { "is_draws": 300 },
            },
        }),
    );
    let eval_no2pi = ok(
        &mut e_iv,
        "pop.fit",
        json!({
            "worksheet": 1,
            "model": "pk2.iv_bolus",
            "initial": { "cl": 5.0, "vc": 25.0, "q": 2.0, "vp": 25.0 },
            "random_effects": ["cl", "vc"],
            "omega": [[0.09, 0.0], [0.0, 0.04]],
            "error_model": "additive",
            "error_init": [0.1],
            "options": {
                "method": "saem",
                "ofv_convention": "no_2pi",
                "evaluate_only": true,
                "seed": 77,
                "saem": { "is_draws": 300 },
            },
        }),
    );
    assert_common_saem(&eval_full, "evaluated");
    assert_common_saem(&eval_no2pi, "evaluated");
    assert!(eval_full["saem"].get("mcmc").is_none());
    assert!(eval_full["saem"].get("trace").is_none());
    assert!(eval_full.get("estimate").is_none());
    let n_obs = eval_full["n_observations"].as_u64().unwrap() as f64;
    let shift = eval_full["ofv"].as_f64().unwrap() - eval_no2pi["ofv"].as_f64().unwrap();
    let expected_shift = n_obs * math_log(LN_2PI_ARG);
    assert!(
        (shift - expected_shift).abs() <= SAEM_IDENTITY_ABS,
        "shift={shift}, expected={expected_shift}"
    );
}

// ---------------------------------------------------------------- Tier 2: boundaries & negatives

#[test]
fn tier2_invalid_saem_options_and_cross_method_refusals() {
    let mut e = engine_with(synth_iv_csv());
    let run_opt = |opts: Value| {
        json!({
            "worksheet": 1,
            "model": "pk1.iv_bolus",
            "initial": { "v": 50.0, "cl": 5.0 },
            "random_effects": ["cl", "v"],
            "omega": [[0.09, 0.0], [0.0, 0.04]],
            "error_model": "additive",
            "error_init": [0.1],
            "options": opts,
        })
    };

    let bad_saem_objects = vec![
        json!({ "unknown_field": 1 }),
        json!({ "k1": 0 }),
        json!({ "k2": 0 }),
        json!({ "alpha": 0.5 }),
        json!({ "alpha": 1.1 }),
        json!({ "n_chains": 0 }),
        json!({ "n_chains": 33 }),
        json!({ "burn_in": 101 }),
        json!({ "mcmc_steps": [0, 0, 0] }),
        json!({ "mcmc_steps": [21, 0, 0] }),
        json!({ "is_draws": 99 }),
        json!({ "is_proposal": "cauchy" }),
        json!({ "is_df": 2 }),
        json!({ "is_proposal": "gaussian", "is_df": 5 }),
        json!({ "trace_stride": 0 }),
    ];
    for saem in bad_saem_objects {
        let ce = err(
            &mut e,
            "pop.fit",
            run_opt(json!({ "method": "saem", "saem": saem })),
        );
        assert!(
            ce.code == "invalid_option" || ce.code == "invalid_parameters",
            "saem={saem}: got {ce}"
        );
    }

    for method in ["foce_i", "foce", "fo"] {
        assert_eq!(
            err(
                &mut e,
                "pop.fit",
                run_opt(json!({ "method": method, "seed": 1, "evaluate_only": true }))
            )
            .code,
            "invalid_option"
        );
        assert_eq!(
            err(
                &mut e,
                "pop.fit",
                run_opt(json!({ "method": method, "saem": { "k1": 5 }, "evaluate_only": true }))
            )
            .code,
            "invalid_option"
        );
    }

    let saem_params = run_opt(json!({ "method": "saem", "seed": 5, "saem": fast_saem(json!({})) }));
    assert_eq!(
        err(&mut e, "pop.influence", saem_params.clone()).code,
        "invalid_option"
    );
    let stored = ok(&mut e, "pop.fit", saem_params);
    assert_eq!(
        err(
            &mut e,
            "pop.influence",
            json!({ "analysis": stored["analysis"] })
        )
        .code,
        "invalid_option"
    );
}

// ---------------------------------------------------------------- Tiers 3 & 4: schema, seals, replay

#[test]
fn tier3_and_tier4_theoph_workflow_determinism_seals_and_replay() {
    // Describe exposes SAEM in pop.fit schema and excludes it from pop.influence.
    let cmds = describe();
    let pop_fit = cmds.iter().find(|c| c.id == "pop.fit").unwrap();
    let pop_inf = cmds.iter().find(|c| c.id == "pop.influence").unwrap();
    let fit_methods = pop_fit.params_schema["$defs"]["PopOptions"]["properties"]["method"]["anyOf"]
        [0]["enum"]
        .as_array()
        .unwrap();
    assert!(fit_methods.iter().any(|v| v == "saem"));
    assert!(pop_fit.params_schema["$defs"].get("SaemOptions").is_some());
    assert!(pop_fit.result_schema["properties"].get("bic_lme").is_some());
    assert!(pop_fit.result_schema["properties"].get("saem").is_some());
    let inf_methods = pop_inf.result_schema["properties"]["method"]["enum"]
        .as_array()
        .unwrap();
    assert!(!inf_methods.iter().any(|v| v == "saem"));

    let csv = theoph_csv();
    let run_theoph = |method: &str, extra_opts: Value| {
        let mut e = engine_with(&csv);
        let mut opts = json!({ "method": method });
        if let (Some(m), Value::Object(ex)) = (opts.as_object_mut(), extra_opts) {
            m.extend(ex);
        }
        let ans = ok(
            &mut e,
            "pop.fit",
            json!({
                "worksheet": 1,
                "model": "pk1.oral_1",
                "initial": { "v": 32.0, "cl": 2.8, "ka": 1.5 },
                "random_effects": ["cl", "v", "ka"],
                "omega": [[0.09, 0.0, 0.0], [0.0, 0.04, 0.0], [0.0, 0.0, 0.25]],
                "omega_shape": "diagonal",
                "error_model": "additive",
                "error_init": [0.7],
                "options": opts,
            }),
        );
        let saved = ok(&mut e, "project.save", json!({}));
        let seal = e.history().entries()[1]
            .seal
            .as_ref()
            .unwrap()
            .sha256
            .clone();
        (e, ans, saved["project"].clone(), seal)
    };

    // foce_i omits bic_lme and saem keys.
    let (_ef, focei, _pf, _sf) = run_theoph("foce_i", json!({ "evaluate_only": true }));
    assert!(focei.get("bic_lme").is_none());
    assert!(focei.get("saem").is_none());

    // Two identical SAEM runs match bit-for-bit, share the exact seal SHA-256, and replay cleanly.
    let saem_opts = json!({ "seed": 4242, "saem": fast_saem(json!({})) });
    let (mut e1, a1, doc1, s1) = run_theoph("saem", saem_opts.clone());
    let (_e2, a2, _doc2, s2) = run_theoph("saem", saem_opts);
    same_bits(&a1, &a2, "theoph_saem_e2e");
    assert_eq!(s1, s2, "identical seed must yield identical seal SHA-256");

    let view = ok(
        &mut e1,
        "analysis.get",
        json!({ "analysis": a1["analysis"] }),
    );
    assert_eq!(view["result"]["kind"], "pop_fit");
    assert_eq!(view["result"]["method"], "saem");

    let mut reopened = Engine::new();
    ok(
        &mut reopened,
        "project.load",
        json!({ "text": doc1.to_string() }),
    );
    let replay = ok(
        &mut reopened,
        "project.replay",
        json!({ "text": doc1.to_string() }),
    );
    assert_eq!(replay["verdict"], "verified", "{replay}");
}
