//! Unit tests of the population objective that the oracle cannot reach: the injected failure of the
//! inner problem (POP-INN-03 item 4), the chain rule of the one-compartment model in (v, cl), the
//! reading of a table in the event layout, and the closed form of a linear model.

use std::collections::BTreeMap;

use caladrius_models::ModelId;

use super::data;
use super::structure::{Structure, SubjectModel};
use super::*;

fn subject(id: &str, time: &[f64], y: &[f64]) -> SubjectInput {
    SubjectInput {
        id: id.to_string(),
        dose: 1.0,
        time: time.to_vec(),
        y: y.iter().map(|x| Some(*x)).collect(),
        duration: None,
    }
}

pub(super) fn linear_request() -> PopRequest {
    PopRequest {
        model: Some("identity_linear".to_string()),
        initial: [("theta1".to_string(), 1.0), ("theta2".to_string(), 0.5)]
            .into_iter()
            .collect(),
        random_effects: Some(vec!["e1".to_string(), "e2".to_string()]),
        omega: Some(vec![vec![0.3, 0.05], vec![0.05, 0.2]]),
        omega_shape: Some("block".to_string()),
        error_model: Some("additive".to_string()),
        error_init: Some(vec![0.4]),
        model_options: ModelOptions {
            z_powers: Some(vec![0, 1]),
        },
        options: PopOptions {
            evaluate_only: true,
            ..PopOptions::default()
        },
        subjects: Some(vec![
            subject("S1", &[0.5, 1.0, 2.0], &[1.3, 1.4, 2.3]),
            subject("S2", &[0.5, 1.5, 3.0], &[0.9, 1.6, 2.2]),
            subject("S3", &[1.0, 2.0, 4.0], &[1.8, 2.1, 3.4]),
        ]),
        ..PopRequest::default()
    }
}

#[test]
fn an_inner_problem_that_fails_is_refused_with_the_subject_named() {
    let request = linear_request();
    assert!(run(&request).is_ok());
    let error = run_with(&request, &|id| id == "S3").unwrap_err();
    assert_eq!(error.code, PopErrorCode::InnerFailed);
    assert_eq!(error.code.id(), "inner_failed");
    assert_eq!(
        error.message,
        "the inner problem of subject S3 did not converge at the starting values; check the starting values, the model and the data of that subject"
    );
}

#[test]
fn foce_i_on_a_linear_model_with_additive_error_is_the_marginal_likelihood() {
    // With ŷ linear in η and σ constant, the linearisation is exact: OFV_i = n ln 2π + ln|C| +
    // (y − Xθ)ᵀC⁻¹(y − Xθ), C = ZΩZᵀ + a²I, whatever η̂ is.
    let request = linear_request();
    let answer = run(&request).unwrap();
    let omega = [[0.3, 0.05], [0.05, 0.2]];
    let a2 = 0.16;
    let mut total = 0.0;
    for (s, out) in request
        .subjects
        .as_ref()
        .unwrap()
        .iter()
        .zip(&answer.subjects)
    {
        let n = s.time.len();
        let mut c = Mat::zeros(n, n);
        for i in 0..n {
            for j in 0..n {
                let zi = [1.0, s.time[i]];
                let zj = [1.0, s.time[j]];
                let mut x = 0.0;
                for k in 0..2 {
                    for l in 0..2 {
                        x += zi[k] * omega[k][l] * zj[l];
                    }
                }
                if i == j {
                    x += a2;
                }
                c.set(i, j, x);
            }
        }
        let e: Vec<f64> = (0..n)
            .map(|j| s.y[j].unwrap() - (1.0 + 0.5 * s.time[j]))
            .collect();
        let l = dense::cholesky(&c).unwrap();
        let w = dense::forward(&l, &e);
        let log_det: f64 = (0..n).map(|i| 2.0 * caladrius_math::log(l.at(i, i))).sum();
        let want = n as f64 * caladrius_math::log(std::f64::consts::TAU)
            + log_det
            + w.iter().map(|x| x * x).sum::<f64>();
        assert!((out.ofv - want).abs() < 1e-11, "{} {}", out.ofv, want);
        total += want;
        // The mode of a linear-Gaussian model: η̂ = ΩZᵀC⁻¹e.
        let ci_e = dense::solve(&l, &e);
        let eta = out.eta_hat.as_ref().unwrap();
        for k in 0..2 {
            let mut x = 0.0;
            for (t, ce) in s.time.iter().zip(&ci_e) {
                let zj = [1.0, *t];
                for l2 in 0..2 {
                    x += omega[k][l2] * zj[l2] * ce;
                }
            }
            assert!((eta[k] - x).abs() < 1e-12, "{} {}", eta[k], x);
        }
    }
    assert!((answer.ofv - total).abs() < 1e-10);
    let no_2pi = run(&PopRequest {
        options: PopOptions {
            evaluate_only: true,
            ofv_convention: Some("no_2pi".to_string()),
            ..PopOptions::default()
        },
        ..request
    })
    .unwrap();
    assert!(
        (answer.ofv - no_2pi.ofv - 9.0 * caladrius_math::log(std::f64::consts::TAU)).abs() < 1e-10
    );
}

#[test]
fn a_request_without_evaluate_only_fits() {
    let mut request = linear_request();
    request.options.evaluate_only = false;
    let answer = run(&request).unwrap();
    assert_ne!(answer.status, "evaluated");
    let estimate = answer.estimate.unwrap();
    assert!(estimate.theta.contains_key("theta1"));
    assert!(answer.covariance.is_some());
    assert!(!answer.trace.unwrap().is_empty());
}

#[test]
fn the_columns_in_clearance_follow_the_chain_rule() {
    for (id, extra) in [
        ("pk1.iv_bolus", vec![]),
        ("pk1.oral_1", vec![("ka", 1.3)]),
        ("pk1.iv_infusion", vec![("dur", 0.7)]),
    ] {
        let model = ModelId::from_id(id).unwrap();
        let structure = Structure::Catalogue(model);
        let mut theta: BTreeMap<String, f64> = [("cl".to_string(), 2.0), ("v".to_string(), 10.0)]
            .into_iter()
            .collect();
        for (k, x) in extra {
            theta.insert(k.to_string(), x);
        }
        let mut effects = vec!["cl".to_string(), "v".to_string()];
        if theta.contains_key("ka") {
            effects.push("ka".to_string());
        }
        let times = [0.25, 0.5, 1.0, 2.0, 6.0, 12.0];
        let m = SubjectModel {
            structure: &structure,
            theta: &theta,
            random_effects: &effects,
            dose: 100.0,
            times: &times,
        };
        let eta: Vec<f64> = (0..effects.len()).map(|k| 0.1 - 0.15 * k as f64).collect();
        let ev = m.evaluate(&eta).unwrap();
        let h = 1e-6;
        for k in 0..effects.len() {
            let mut up = eta.clone();
            let mut down = eta.clone();
            up[k] += h;
            down[k] -= h;
            let (pu, pd) = (m.predict(&up).unwrap(), m.predict(&down).unwrap());
            for j in 0..times.len() {
                let fd = (pu[j] - pd[j]) / (2.0 * h);
                let scale = fd.abs().max(1e-3);
                assert!(
                    (ev.g[k][j] - fd).abs() / scale < 1e-6,
                    "{id} {} t={}: {} vs {fd}",
                    effects[k],
                    times[j],
                    ev.g[k][j]
                );
            }
        }
    }
}

#[test]
fn a_table_in_the_event_layout_is_read_on_the_time_since_the_dose() {
    let text = "ID,TIME,DV,AMT,EVID,MDV\n\
                A,-1,0.5,.,0,0\n\
                A,2,.,100,1,1\n\
                A,3,4.0,.,0,0\n\
                A,4,9.9,.,0,1\n\
                A,6,2.0,.,0,0\n\
                B,0,.,50,1,1\n\
                B,1,3.0,.,0,0\n";
    let request = PopRequest {
        dataset_file: Some("table.csv".to_string()),
        dataset_text: Some(text.to_string()),
        ..PopRequest::default()
    };
    let subjects = data::subjects(&request).unwrap();
    assert_eq!(subjects.len(), 2);
    let a = &subjects[0];
    assert_eq!((a.id.as_str(), a.dose), ("A", 100.0));
    assert_eq!(a.times, vec![1.0, 4.0]);
    assert_eq!(a.y, vec![4.0, 2.0]);
    assert_eq!(subjects[1].times, vec![1.0]);

    let excluded = PopRequest {
        options: PopOptions {
            exclude_subjects: vec!["A".to_string()],
            ..PopOptions::default()
        },
        ..request.clone()
    };
    assert_eq!(data::subjects(&excluded).unwrap().len(), 1);

    let unknown = PopRequest {
        options: PopOptions {
            exclude_subjects: vec!["Z".to_string()],
            ..PopOptions::default()
        },
        ..request
    };
    let error = data::subjects(&unknown).unwrap_err();
    assert_eq!(error.code, PopErrorCode::InvalidOption);
    assert!(error.message.contains("`Z`"));
}

#[test]
fn an_error_parameter_is_fixed_under_the_keys_a_and_b() {
    // (error model, error_init, fixed): a fixed value takes the place of the one in error_init.
    type Case = (&'static str, Vec<f64>, Vec<(&'static str, f64)>);
    let cases: [Case; 6] = [
        ("additive", vec![0.4], vec![("a", 0.3)]),
        ("proportional", vec![0.2], vec![("b", 0.1)]),
        ("combined", vec![0.4, 0.2], vec![("a", 0.3)]),
        ("combined", vec![0.4, 0.2], vec![("b", 0.1)]),
        ("combined_sd", vec![0.4, 0.2], vec![("a", 0.3), ("b", 0.1)]),
        ("combined_sd", vec![0.4, 0.2], vec![("b", 0.1)]),
    ];
    for (em, init, fixed) in cases {
        let mut request = linear_request();
        request.error_model = Some(em.to_string());
        request.error_init = Some(init.clone());
        for (k, x) in &fixed {
            request.fixed.insert((*k).to_string(), *x);
        }
        let answer = run(&request).unwrap();
        let keys: Vec<&str> = if em == "additive" {
            vec!["a"]
        } else if em == "proportional" {
            vec!["b"]
        } else {
            vec!["a", "b"]
        };
        let mut same = init.clone();
        for (i, key) in keys.iter().enumerate() {
            let used = &answer.xi_used[*key];
            match fixed.iter().find(|(k, _)| k == key) {
                Some((_, x)) => {
                    assert_eq!((used.value, used.source.as_str()), (*x, "fixed"), "{em}");
                    same[i] = *x;
                }
                None => assert_eq!((used.value, used.source.as_str()), (init[i], "error_init")),
            }
        }
        // The same objective as the values given in error_init.
        let mut plain = linear_request();
        plain.error_model = Some(em.to_string());
        plain.error_init = Some(same);
        let want = run(&plain).unwrap().ofv;
        assert_eq!(answer.ofv, want, "{em} {fixed:?}");
    }
}

#[test]
fn a_fixed_error_parameter_the_model_does_not_have_is_refused() {
    for (em, key) in [("additive", "b"), ("proportional", "a")] {
        let mut request = linear_request();
        request.error_model = Some(em.to_string());
        request.error_init = Some(vec![0.4]);
        request.fixed.insert(key.to_string(), 0.3);
        let error = run(&request).unwrap_err();
        assert_eq!(error.code, PopErrorCode::InvalidOption);
        assert_eq!(
            error.message,
            format!("option `fixed`: the {em} error model has no parameter `{key}`; leave it out")
        );
    }
}

/// `pk1.iv_bolus` with a random effect on cl and an additive error, evaluation only.
fn bolus_request() -> PopRequest {
    PopRequest {
        model: Some("pk1.iv_bolus".to_string()),
        initial: [("cl".to_string(), 2.0), ("v".to_string(), 10.0)]
            .into_iter()
            .collect(),
        random_effects: Some(vec!["cl".to_string()]),
        omega: Some(vec![vec![0.09]]),
        error_model: Some("additive".to_string()),
        error_init: Some(vec![0.5]),
        options: PopOptions {
            evaluate_only: true,
            ..PopOptions::default()
        },
        subjects: Some(vec![
            subject("S1", &[1.0, 4.0], &[0.08, 0.04]),
            subject("S2", &[1.0, 4.0], &[0.09, 0.05]),
        ]),
        ..PopRequest::default()
    }
}

#[test]
fn an_error_parameter_under_another_key_does_not_reach_the_typical_values() {
    let mut request = bolus_request();
    assert!(run(&request).is_ok());
    request.fixed.insert("error_a".to_string(), 0.5);
    let error = run(&request).unwrap_err();
    assert_eq!(error.code, PopErrorCode::InvalidOption);
    assert!(
        error
            .message
            .starts_with("option `fixed`: `error_a` is not a parameter of `pk1.iv_bolus`")
    );
}

#[test]
fn a_fixed_error_parameter_is_not_counted_as_free() {
    // Two subjects, 3 observations, 2 typical values: with `a` free, N ≤ P + Q refuses.
    let mut request = linear_request();
    request.error_init = None;
    request.options.evaluate_only = false;
    request.subjects = Some(vec![
        subject("S1", &[0.5, 1.0], &[1.3, 1.4]),
        subject("S2", &[0.5], &[0.9]),
    ]);
    assert_eq!(
        run(&request).unwrap_err().code,
        PopErrorCode::TooFewObservations
    );
    request.fixed.insert("a".to_string(), 0.4);
    // The counts pass and the fit runs (its covariance flags the small data set).
    let answer = run(&request).unwrap();
    assert_eq!(answer.estimate.unwrap().xi.get("a"), Some(&0.4));
}

#[test]
fn a_missing_error_init_takes_the_moments_and_says_so() {
    let mut request = linear_request();
    request.error_init = None;
    let answer = run(&request).unwrap();
    let used = &answer.xi_used["a"];
    assert_eq!(used.source, "moments");
    assert!(used.value > 0.0);
}

#[test]
fn the_failures_that_are_not_the_inner_problem_have_their_own_sentences() {
    let item4 = inner_failed("S2").message;
    for error in [
        fo_derivatives_failed("S2"),
        covariance_failed("S2", Method::Fo),
        covariance_failed("S2", Method::FoceI),
    ] {
        assert_eq!(error.code, PopErrorCode::InnerFailed);
        assert!(error.message.contains("subject S2"), "{}", error.message);
        assert_ne!(error.message, item4);
        assert!(!error.message.contains("did not converge"));
    }
}

#[test]
fn every_subject_carries_its_diagnostics_as_arrays_at_the_point_of_the_answer() {
    // POP-DIA-01 on the linear model: PRED = θ1 + θ2·t, IPRED = PRED + η̂1 + η̂2·t (z_powers 0
    // and 1), IWRES = (y − IPRED)/a with the additive error. Concentrations and times are unitless.
    let request = linear_request();
    let answer = run(&request).unwrap();
    let a = 0.4;
    let mut iwres = Vec::new();
    for (s, out) in request
        .subjects
        .as_ref()
        .unwrap()
        .iter()
        .zip(&answer.subjects)
    {
        // Copies of the request, so exact.
        let ys: Vec<f64> = s.y.iter().map(|y| y.unwrap()).collect();
        assert_eq!(out.time, s.time);
        assert_eq!(out.y, ys);
        assert_eq!(out.pred.len(), 3);
        let ipreds = out.ipred.as_ref().unwrap();
        let iwress = out.iwres.as_ref().unwrap();
        assert_eq!(ipreds.len(), 3);
        assert_eq!(iwress.len(), 3);
        let eta = out.eta_hat.as_ref().unwrap();
        for (j, (&t, &y)) in s.time.iter().zip(&ys).enumerate() {
            let pred = 1.0 + 0.5 * t;
            let ipred = pred + eta[0] + eta[1] * t;
            assert!((out.pred[j] - pred).abs() < 1e-12, "{out:?}");
            let got = ipreds[j];
            assert!((got - ipred).abs() < 1e-9, "{out:?}");
            let w = iwress[j].unwrap();
            assert!((w - (y - got) / a).abs() < 1e-12, "{out:?}");
            iwres.push(w);
        }
    }
    // The ε-shrinkage is 1 − SD(IWRES) over the same rows (POP-DIA-03, divisor N − 1).
    let n = iwres.len() as f64;
    let mean = iwres.iter().sum::<f64>() / n;
    let ss: f64 = iwres.iter().map(|w| (w - mean) * (w - mean)).sum();
    let sd = (ss / (n - 1.0)).sqrt();
    assert_eq!(answer.eps_shrinkage, Some(1.0 - sd));
    // FO has no η̂: PRED only, IPRED and IWRES are null.
    let mut fo = linear_request();
    fo.options.method = Some("fo".to_string());
    let answer = run(&fo).unwrap();
    for out in &answer.subjects {
        assert!(out.ipred.is_none() && out.iwres.is_none(), "{out:?}");
        assert_eq!(out.time.len(), 3);
        assert_eq!(out.pred.len(), 3);
        assert!(out.time.iter().chain(&out.pred).all(|x| x.is_finite()));
    }
    // The arrays are serialized with the subject, the nulls included, and the rows are gone.
    let json = serde_json::to_value(&answer).unwrap();
    let s0 = json["subjects"][0].as_object().unwrap();
    assert_eq!(s0["time"], serde_json::json!([0.5, 1.0, 2.0]));
    assert_eq!(s0["y"], serde_json::json!([1.3, 1.4, 2.3]));
    assert!(s0.contains_key("ipred") && s0["ipred"].is_null());
    assert!(s0.contains_key("iwres") && s0["iwres"].is_null());
    assert!(!s0.contains_key("observations"));
    let pred = s0["pred"].as_array().unwrap();
    assert_eq!(pred.len(), 3);
    for (got, want) in pred.iter().zip([1.25, 1.5, 2.0]) {
        assert!((got.as_f64().unwrap() - want).abs() < 1e-12, "{got}");
    }
}

#[test]
fn a_subject_written_with_one_row_per_observation_reads_into_the_arrays() {
    // The shape written before T-195: one row per observation used.
    let text = r#"[
      { "id": "S1", "n_observations": 2, "ofv": 1.5, "eta_hat": [0.1, -0.2], "newton_decrement": 1e-14,
        "observations": [
          { "time": 0.5, "y": 1.3, "pred": 1.25, "ipred": 1.2, "iwres": 0.25 },
          { "time": 1.0, "y": 1.4, "pred": 1.5, "ipred": 1.6, "iwres": null } ] },
      { "id": "S2", "n_observations": 1, "ofv": 0.75, "eta_hat": null, "eta_hat_reason": "fo", "newton_decrement": null,
        "observations": [ { "time": 0.5, "y": 0.9, "pred": 1.25, "ipred": null, "iwres": null } ] },
      { "id": "S3", "n_observations": 0, "ofv": 0.0, "eta_hat": null, "eta_hat_reason": "no_observations",
        "newton_decrement": null, "observations": [] }
    ]"#;
    let subjects: Vec<SubjectAnswer> = serde_json::from_str(text).unwrap();
    // The values are copies of the text, so exact.
    let want = vec![
        SubjectAnswer {
            id: "S1".to_string(),
            n_observations: 2,
            ofv: 1.5,
            eta_hat: Some(vec![0.1, -0.2]),
            eta_hat_reason: None,
            newton_decrement: Some(1e-14),
            time: vec![0.5, 1.0],
            y: vec![1.3, 1.4],
            pred: vec![1.25, 1.5],
            ipred: Some(vec![1.2, 1.6]),
            iwres: Some(vec![Some(0.25), None]),
            cwres_cholesky: None,
            cwres_diagonal: None,
        },
        SubjectAnswer {
            id: "S2".to_string(),
            n_observations: 1,
            ofv: 0.75,
            eta_hat: None,
            eta_hat_reason: Some("fo".to_string()),
            newton_decrement: None,
            time: vec![0.5],
            y: vec![0.9],
            pred: vec![1.25],
            ipred: None,
            iwres: None,
            cwres_cholesky: None,
            cwres_diagonal: None,
        },
        SubjectAnswer {
            id: "S3".to_string(),
            n_observations: 0,
            ofv: 0.0,
            eta_hat: None,
            eta_hat_reason: Some("no_observations".to_string()),
            newton_decrement: None,
            time: vec![],
            y: vec![],
            pred: vec![],
            ipred: None,
            iwres: None,
            cwres_cholesky: None,
            cwres_diagonal: None,
        },
    ];
    assert_eq!(subjects, want);
    for s in &subjects {
        let json = serde_json::to_value(s).unwrap();
        assert!(!json.as_object().unwrap().contains_key("observations"));
        let back: SubjectAnswer = serde_json::from_value(json).unwrap();
        assert_eq!(&back, s);
    }
}

const FIXED_NOTE: &str = "; the OFV, eta_hat and newton_decrement are those the fit computed at the estimate, and PRED, IPRED, IWRES and CWRES are computed at those modes without solving the inner problems again";

#[test]
fn a_final_re_evaluation_that_fails_keeps_the_diagnostics_and_says_why() {
    // The linear model: PRED = θ1 + θ2·t, IPRED = PRED + η̂1 + η̂2·t (z_powers 0 and 1),
    // IWRES = (y − IPRED)/â with the additive error. Concentrations and times are unitless.
    let mut request = linear_request();
    request.options.evaluate_only = false;
    let normal = run(&request).unwrap();
    assert_eq!(normal.diagnostics_note, None);
    let json = serde_json::to_value(&normal).unwrap();
    assert!(!json.as_object().unwrap().contains_key("diagnostics_note"));

    let answer = fit_failing_final(&request, &|id| id == "S2").unwrap();
    assert_eq!(
        answer.diagnostics_note.as_deref(),
        Some(
            format!(
                "the final re-evaluation at the estimate failed: the inner problem of subject S2 did not converge from its own mode{FIXED_NOTE}"
            )
            .as_str()
        )
    );
    // The hook acts after the outer fit, which is the same run.
    assert_eq!(answer.status, normal.status);
    assert_eq!(answer.estimate, normal.estimate);
    let estimate = answer.estimate.as_ref().unwrap();
    let (theta1, theta2) = (estimate.theta["theta1"], estimate.theta["theta2"]);
    let a = estimate.xi["a"];
    let mut iwres = Vec::new();
    for (s, out) in request
        .subjects
        .as_ref()
        .unwrap()
        .iter()
        .zip(&answer.subjects)
    {
        // Copies of the request, so exact.
        let ys: Vec<f64> = s.y.iter().map(|y| y.unwrap()).collect();
        assert_eq!(out.time, s.time);
        assert_eq!(out.y, ys);
        assert_eq!(out.pred.len(), 3);
        let ipreds = out.ipred.as_ref().unwrap();
        let iwress = out.iwres.as_ref().unwrap();
        assert_eq!(ipreds.len(), 3);
        assert_eq!(iwress.len(), 3);
        let eta = out.eta_hat.as_ref().unwrap();
        for (j, (&t, &y)) in s.time.iter().zip(&ys).enumerate() {
            let pred = theta1 + theta2 * t;
            let ipred = pred + eta[0] + eta[1] * t;
            assert!((out.pred[j] - pred).abs() < 1e-12, "{out:?}");
            let got = ipreds[j];
            assert!((got - ipred).abs() < 1e-9, "{out:?}");
            let w = iwress[j].unwrap();
            assert!((w - (y - got) / a).abs() < 1e-12, "{out:?}");
            iwres.push(w);
        }
    }
    // The ε-shrinkage is 1 − SD(IWRES) over the same rows (POP-DIA-03, divisor N − 1).
    assert_eq!(iwres.len(), 9);
    let n = iwres.len() as f64;
    let mean = iwres.iter().sum::<f64>() / n;
    let ss: f64 = iwres.iter().map(|w| (w - mean) * (w - mean)).sum();
    let sd = (ss / (n - 1.0)).sqrt();
    assert_eq!(answer.eps_shrinkage, Some(1.0 - sd));
}

fn bare_and_kept(setup: &Setup) -> (Evaluation, Evaluation) {
    let at = |keep| {
        setup
            .evaluate_params(
                &setup.start,
                &[],
                Settings {
                    eps: inner::EPS_IN,
                    keep,
                    fail_inner: &|_| false,
                },
            )
            .unwrap()
    };
    (at(false), at(true))
}

#[test]
fn the_linearisations_at_the_modes_are_those_of_a_kept_evaluation() {
    for method in [None, Some("foce"), Some("fo")] {
        let mut request = linear_request();
        request.options.method = method.map(str::to_string);
        let setup = Setup::new(&request).unwrap();
        let (bare, kept) = bare_and_kept(&setup);
        assert!(bare.subjects.iter().all(|s| s.linearisation.is_none()));
        let (again, missing) = setup.linearise_at_modes(&setup.start, &bare);
        assert!(missing.is_empty(), "{method:?}: {missing:?}");
        // The same operations on the same modes, so exact.
        assert_eq!(again, kept, "{method:?}");
    }
}

#[test]
fn a_subject_whose_mode_gives_no_finite_prediction_is_listed() {
    // cl·exp(NaN) is NaN, so ŷ(η) is not finite; PRED = 0.1·e^(−0.2·t) stays finite.
    let setup = Setup::new(&bolus_request()).unwrap();
    let (mut bare, _) = bare_and_kept(&setup);
    bare.subjects[1].eta = Some(vec![f64::NAN]);
    let (again, missing) = setup.linearise_at_modes(&setup.start, &bare);
    assert_eq!(missing, vec!["S2".to_string()]);
    assert!(again.subjects[0].linearisation.is_some());
    assert!(again.subjects[1].linearisation.is_none());
    let answer = setup.answer("evaluated", &setup.start, &again, 0);
    let s1 = &answer.subjects[0];
    assert_eq!(s1.time.len(), 2);
    assert_eq!(s1.y.len(), 2);
    assert_eq!(s1.pred.len(), 2);
    assert_eq!(s1.ipred.as_ref().map(Vec::len), Some(2));
    assert_eq!(s1.iwres.as_ref().map(Vec::len), Some(2));
    let s2 = &answer.subjects[1];
    assert_eq!(s2.n_observations, 2);
    assert!(s2.time.is_empty() && s2.y.is_empty() && s2.pred.is_empty());
    assert_eq!(s2.ipred, Some(vec![]));
    assert_eq!(s2.iwres, Some(vec![]));
}

#[test]
fn the_note_of_a_failed_final_re_evaluation_names_its_cause() {
    let id = "S2".to_string();
    for (failure, cause) in [
        (
            Failure::Inner(id.clone()),
            "the inner problem of subject S2 did not converge from its own mode",
        ),
        (
            Failure::FoDerivatives(id.clone()),
            "the derivatives of the prediction of subject S2 with respect to its random effects are not finite at the typical values",
        ),
        (
            Failure::Covariance(id.clone()),
            "subject S2 has a prediction or an objective that is not finite, or a linearised covariance that is not positive definite",
        ),
        (
            Failure::Invalid(invalid("subjects", "x")),
            "option `subjects`: x",
        ),
    ] {
        assert_eq!(
            final_note(&failure, &[]),
            format!("the final re-evaluation at the estimate failed: {cause}{FIXED_NOTE}")
        );
    }
    let missing = ["S2".to_string(), "S4".to_string()];
    assert_eq!(
        final_note(&Failure::Covariance(id), &missing),
        "the final re-evaluation at the estimate failed: subject S2 has a prediction or an objective that is not finite, or a linearised covariance that is not positive definite; the OFV, eta_hat and newton_decrement are those the fit computed at the estimate, and PRED, IPRED, IWRES and CWRES are computed at those modes without solving the inner problems again; no PRED, IPRED, IWRES or CWRES for these subjects, whose prediction or linearisation is not finite at the estimate: S2, S4"
    );
}

fn oral_warm_request(method: &str, omega_shape: &str) -> PopRequest {
    oral_warm_request_with(method, omega_shape, &[])
}

/// [`oral_warm_request`] with more subjects (cl, v, ka), after the eight of the base case.
fn oral_warm_request_with(method: &str, omega_shape: &str, more: &[(f64, f64, f64)]) -> PopRequest {
    let times = vec![0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 12.0, 24.0];
    let subject_y = |idx: usize, id: &str, cl: f64, v: f64, ka: f64| -> SubjectInput {
        let dose = 320.0;
        let out = caladrius_models::run(&caladrius_models::ModelInput {
            model: ModelId::Oral1,
            dose,
            params: [
                ("cl".to_string(), cl),
                ("v".to_string(), v),
                ("ka".to_string(), ka),
            ]
            .into_iter()
            .collect(),
            times: times.clone(),
        })
        .unwrap();
        let y: Vec<Option<f64>> = out
            .conc()
            .iter()
            .enumerate()
            .map(|(i, &c)| {
                let phase = ((idx * 17 + i * 31) % 19) as f64 - 9.0;
                let rel = 1.0 + 0.008 * phase;
                Some((c * rel + 0.04 * phase).max(0.05))
            })
            .collect();
        SubjectInput {
            id: id.to_string(),
            dose,
            time: times.clone(),
            y,
            duration: None,
        }
    };
    let omega = if omega_shape == "block" {
        vec![
            vec![0.12, 0.03, -0.02],
            vec![0.03, 0.09, 0.02],
            vec![-0.02, 0.02, 0.16],
        ]
    } else {
        vec![
            vec![0.12, 0.0, 0.0],
            vec![0.0, 0.09, 0.0],
            vec![0.0, 0.0, 0.16],
        ]
    };
    PopRequest {
        model: Some("pk1.oral_1".to_string()),
        initial: [
            ("cl".to_string(), 2.5),
            ("v".to_string(), 32.0),
            ("ka".to_string(), 1.4),
        ]
        .into_iter()
        .collect(),
        random_effects: Some(vec!["cl".into(), "v".into(), "ka".into()]),
        omega: Some(omega),
        omega_shape: Some(omega_shape.to_string()),
        error_model: Some("combined_sd".to_string()),
        error_init: Some(vec![0.4, 0.08]),
        options: PopOptions {
            method: Some(method.to_string()),
            ..PopOptions::default()
        },
        subjects: Some(
            vec![
                subject_y(0, "S1", 1.8, 28.0, 1.9),
                subject_y(1, "S2", 3.4, 38.0, 1.0),
                subject_y(2, "S3", 2.1, 24.0, 2.3),
                subject_y(3, "S4", 3.1, 35.0, 0.8),
                subject_y(4, "S5", 2.4, 41.0, 1.6),
                subject_y(5, "S6", 1.6, 29.0, 1.2),
                subject_y(6, "S7", 2.9, 26.0, 1.5),
                subject_y(7, "S8", 2.2, 34.0, 2.1),
            ]
            .into_iter()
            .chain(
                more.iter()
                    .enumerate()
                    .map(|(k, &(cl, v, ka))| subject_y(8 + k, &format!("S{}", 9 + k), cl, v, ka)),
            )
            .collect(),
        ),
        ..PopRequest::default()
    }
}

/// The number of inner points evaluated on this thread by `f`, and its result.
fn inner_points<T>(f: impl FnOnce() -> T) -> (T, usize) {
    let before = inner::POINTS.with(std::cell::Cell::get);
    let out = f();
    (out, inner::POINTS.with(std::cell::Cell::get) - before)
}

#[test]
fn bubble_warm_start_reduces_inner_points_on_theta_and_omega_shifts() {
    for (method, shape) in [
        ("foce_i", "diagonal"),
        ("foce_i", "block"),
        ("foce", "diagonal"),
    ] {
        let request = oral_warm_request(method, shape);
        let setup = Setup::new(&request).unwrap();
        let layout = setup.layout();
        let problem = outer::Problem {
            setup: &setup,
            layout: &layout,
        };
        let phi0 = layout.phi(&setup.start);
        let base = problem.eval(&phi0, &[]).unwrap();
        assert!(base.subjects.iter().all(|s| s.posterior_cov.is_some()));

        let mut shifted_params = setup.start.clone();
        *shifted_params.theta.get_mut("cl").unwrap() *= 1.18;
        *shifted_params.theta.get_mut("v").unwrap() *= 0.88;
        *shifted_params.theta.get_mut("ka").unwrap() *= 1.22;
        let shifted_diag = shifted_params.l.at(0, 0) * 1.12;
        shifted_params.l.set(0, 0, shifted_diag);
        let phi_shifted = layout.phi(&shifted_params);

        let (naive, naive_points) = inner_points(|| {
            problem
                .eval(&phi_shifted, &base.warm(setup.random_effects.len()))
                .unwrap()
        });
        let (bubble, bubble_points) =
            inner_points(|| problem.eval_from(&phi_shifted, &phi0, &base).unwrap());

        assert!(
            (naive.core - bubble.core).abs() < 1e-11,
            "{method}/{shape}: core mismatch {} vs {}",
            naive.core,
            bubble.core
        );
        assert!(
            bubble_points < naive_points,
            "{method}/{shape}: expected fewer inner points with the Bubble warm start (got {bubble_points} vs naive {naive_points})"
        );

        let grad = problem.gradient(&phi0, &base).unwrap();
        let free: Vec<usize> = (0..layout.len())
            .filter(|&j| !layout.on_bound(&phi0, j))
            .collect();
        let hess = problem
            .hessian(&phi0, &free, &base.warm(setup.random_effects.len()))
            .unwrap();
        assert!(grad.total.iter().all(|v| v.is_finite()));
        assert_eq!(hess.rows(), free.len());

        // Large jump (> 3.0 log units) falls back cleanly without breaking convergence.
        let mut huge = setup.start.clone();
        *huge.theta.get_mut("cl").unwrap() *= 100.0;
        let q = setup.random_effects.len();
        assert_eq!(base.warm_for(&setup, &setup.start, &huge), base.warm(q));

        let fitted = run(&request).unwrap();
        assert_eq!(
            fitted.status, "converged",
            "{method}/{shape}: {}",
            fitted.status
        );
    }
}

/// Sets [`outer::PLAIN_WARM_START`] for the life of the guard, and clears it even on a panic.
struct PlainWarmStart;

impl PlainWarmStart {
    fn on() -> Self {
        outer::PLAIN_WARM_START.with(|f| f.set(true));
        PlainWarmStart
    }
}

impl Drop for PlainWarmStart {
    fn drop(&mut self) {
        outer::PLAIN_WARM_START.with(|f| f.set(false));
    }
}

/// Walks two answers of the same shape and returns the largest relative gap |a − b|/|b| over
/// their numbers; panics, naming the path, where the shapes differ (a null on one side only, a
/// missing key) or where `tol` refuses a pair.
fn largest_gap(
    a: &serde_json::Value,
    b: &serde_json::Value,
    tol: caladrius_testkit::Tolerance,
    path: &str,
) -> f64 {
    use serde_json::Value;
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            assert!(tol.accepts(x, y), "{path}: Bubble {x} vs plain {y}");
            if y == 0.0 {
                (x - y).abs()
            } else {
                ((x - y) / y).abs()
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            assert_eq!(x.len(), y.len(), "{path}: lengths differ");
            x.iter()
                .zip(y)
                .enumerate()
                .map(|(i, (x, y))| largest_gap(x, y, tol, &format!("{path}[{i}]")))
                .fold(0.0, f64::max)
        }
        (Value::Object(x), Value::Object(y)) => {
            assert_eq!(
                x.keys().collect::<Vec<_>>(),
                y.keys().collect::<Vec<_>>(),
                "{path}: keys differ"
            );
            x.iter()
                .map(|(k, v)| largest_gap(v, &y[k], tol, &format!("{path}.{k}")))
                .fold(0.0, f64::max)
        }
        _ => {
            assert_eq!(a, b, "{path}: values differ");
            0.0
        }
    }
}

/// Two subjects more than the eight of [`oral_warm_request`]: with eight subjects and eight free
/// parameters S, a sum of eight rank-one terms whose gradients nearly cancel at the estimate, is
/// singular and the `s` and `sandwich` standard errors are not computed.
const MORE_SUBJECTS: &[(f64, f64, f64)] = &[(2.7, 31.0, 1.7), (1.9, 37.0, 1.1)];

/// The complete fit of `request` with the Bubble start of the gradient and the line search, and
/// with the plain warm start of the modes at the base point (as before the Bubble start): same
/// status and iterations, estimates within `FIT_PARAMETERS`, OFV within `FIT_WEIGHTED_SS`, and
/// the three kinds of standard errors within `POP_SE`, now that R is evaluated from the plain
/// warm start in both. Returns the largest gaps (estimates, OFV, SE by kind).
fn bubble_and_plain_fits_agree(request: &PopRequest) -> (f64, f64, BTreeMap<String, f64>) {
    use caladrius_testkit::Tolerance;
    let (bubble, bubble_points) = inner_points(|| run(request).unwrap());
    let (plain, plain_points) = inner_points(|| {
        let _plain = PlainWarmStart::on();
        run(request).unwrap()
    });
    // The switch is wired: the two fits did not take the same inner path.
    assert_ne!(bubble_points, plain_points);
    eprintln!("inner points of the fit: Bubble {bubble_points}, plain {plain_points}");
    assert_eq!(bubble.status, "converged");
    assert_eq!(bubble.status, plain.status);
    assert_eq!(bubble.iterations, plain.iterations);
    let estimates = largest_gap(
        &json(&bubble.estimate),
        &json(&plain.estimate),
        Tolerance::FIT_PARAMETERS,
        "estimate",
    );
    let ofv = largest_gap(
        &json(&bubble.ofv),
        &json(&plain.ofv),
        Tolerance::FIT_WEIGHTED_SS,
        "ofv",
    );
    let by_kind_b = bubble.se_by_kind.as_ref().unwrap();
    let by_kind_p = plain.se_by_kind.as_ref().unwrap();
    assert_eq!(by_kind_b.keys().collect::<Vec<_>>(), ["r", "s", "sandwich"]);
    let mut se = BTreeMap::new();
    for (kind, b) in by_kind_b {
        let p = &by_kind_p[kind];
        // Not a vacuous comparison: every free parameter has a standard error.
        assert!(b.theta.values().all(Option::is_some), "{kind}: {b:?}");
        se.insert(
            kind.clone(),
            largest_gap(&json(b), &json(p), Tolerance::POP_SE, kind),
        );
    }
    largest_gap(&json(&bubble.se), &json(&plain.se), Tolerance::POP_SE, "se");
    (estimates, ofv, se)
}

/// Any part of an answer as a JSON value, for [`largest_gap`].
fn json<T: serde::Serialize>(x: &T) -> serde_json::Value {
    serde_json::to_value(x).unwrap()
}

#[test]
fn a_focei_fit_with_the_bubble_start_matches_the_plain_warm_start() {
    let request = oral_warm_request_with("foce_i", "diagonal", MORE_SUBJECTS);
    let (estimates, ofv, se) = bubble_and_plain_fits_agree(&request);
    eprintln!("foce_i: largest gaps, estimates {estimates:e}, ofv {ofv:e}, se {se:?}");
}

#[test]
fn a_foce_fit_with_the_bubble_start_matches_the_plain_warm_start() {
    let request = oral_warm_request_with("foce", "diagonal", MORE_SUBJECTS);
    let (estimates, ofv, se) = bubble_and_plain_fits_agree(&request);
    eprintln!("foce: largest gaps, estimates {estimates:e}, ofv {ofv:e}, se {se:?}");
}

#[test]
fn the_hessian_does_not_use_the_bubble_start() {
    // R keeps the plain warm start and Chord factors from its own stencil centre regardless of the
    // switch, so it is bit-identical with and without `PLAIN_WARM_START` for a given φ and warm
    // start. (S comes from the gradient, which keeps the Bubble start; the complete fits below
    // compare the three kinds.)
    let request = oral_warm_request("foce_i", "block");
    let setup = Setup::new(&request).unwrap();
    let layout = setup.layout();
    let problem = outer::Problem {
        setup: &setup,
        layout: &layout,
    };
    let phi0 = layout.phi(&setup.start);
    let base = problem.eval(&phi0, &[]).unwrap();
    let warm = base.warm(setup.random_effects.len());
    let free: Vec<usize> = (0..layout.len())
        .filter(|&j| !layout.on_bound(&phi0, j))
        .collect();
    let with_bubble = problem.hessian(&phi0, &free, &warm).unwrap();
    let plain = {
        let _plain = PlainWarmStart::on();
        problem.hessian(&phi0, &free, &warm).unwrap()
    };
    assert_eq!(with_bubble, plain);
}

pub(super) fn mubble_cohort() -> PopRequest {
    let times = vec![0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 12.0, 24.0];
    let subject_y = |idx: usize, id: &str, cl: f64, v: f64, ka: f64| -> SubjectInput {
        let dose = 320.0;
        let out = caladrius_models::run(&caladrius_models::ModelInput {
            model: ModelId::Oral1,
            dose,
            params: [
                ("cl".to_string(), cl),
                ("v".to_string(), v),
                ("ka".to_string(), ka),
            ]
            .into_iter()
            .collect(),
            times: times.clone(),
        })
        .unwrap();
        let y: Vec<Option<f64>> = out
            .conc()
            .iter()
            .enumerate()
            .map(|(i, &c)| {
                let phase = ((idx * 17 + i * 31) % 19) as f64 - 9.0;
                let rel = 1.0 + 0.008 * phase;
                Some((c * rel + 0.04 * phase).max(0.05))
            })
            .collect();
        SubjectInput {
            id: id.to_string(),
            dose,
            time: times.clone(),
            y,
            duration: None,
        }
    };
    PopRequest {
        model: Some("pk1.oral_1".to_string()),
        initial: [
            ("cl".to_string(), 2.5),
            ("v".to_string(), 32.0),
            ("ka".to_string(), 1.4),
        ]
        .into_iter()
        .collect(),
        random_effects: Some(vec!["cl".into(), "v".into(), "ka".into()]),
        omega: Some(vec![
            vec![0.12, 0.0, 0.0],
            vec![0.0, 0.09, 0.0],
            vec![0.0, 0.0, 0.16],
        ]),
        omega_shape: Some("diagonal".to_string()),
        error_model: Some("combined_sd".to_string()),
        error_init: Some(vec![0.4, 0.08]),
        subjects: Some(vec![
            subject_y(0, "S1", 2.1, 29.0, 1.5),
            subject_y(1, "S2", 2.4, 34.0, 1.2),
            subject_y(2, "S3", 2.2, 27.0, 1.8),
            subject_y(3, "S4", 2.6, 33.0, 1.1),
            subject_y(4, "S5", 2.3, 36.0, 1.6),
            subject_y(5, "S6", 1.9, 30.0, 1.3),
            subject_y(6, "S7", 2.5, 31.0, 1.4),
            // High-clearance outlier subject to test leave-one-out ranking.
            subject_y(7, "S8", 5.8, 32.0, 1.5),
        ]),
        ..PopRequest::default()
    }
}

/// The largest `|H_ab - sum_i H_i,ab| / sqrt(H_aa * H_bb)` of the outer Hessian at the estimate of
/// `request`: the total-core matrix of `Problem::hessian_with_subjects` against the sum of its
/// per-subject matrices, which is what ties the leverages of `pop.influence` to the fit.
fn hessian_partition_gap(request: &PopRequest) -> f64 {
    let setup = Setup::new(request).unwrap();
    let layout = setup.layout();
    let (_, phi, eval) = influence::resolve_point(&setup, &layout).unwrap();
    let free: Vec<usize> = (0..layout.len())
        .filter(|&j| !layout.on_bound(&phi, j))
        .collect();
    let (h, h_subjects) = outer::Problem {
        setup: &setup,
        layout: &layout,
    }
    .hessian_with_subjects(&phi, &free, &eval.warm(setup.random_effects.len()))
    .unwrap();
    let mut worst = 0.0_f64;
    for a in 0..free.len() {
        for b in 0..free.len() {
            let sum: f64 = h_subjects.iter().map(|m| m.at(a, b)).sum();
            let scale = (h.at(a, a) * h.at(b, b)).sqrt();
            worst = worst.max((h.at(a, b) - sum).abs() / scale);
        }
    }
    eprintln!("worst scaled gap between the total-core Hessian and the sum of the H_i: {worst:e}");
    worst
}

#[test]
fn mubble_influence_partitions_ofv_leverage_and_tracks_leave_one_out_refits() {
    let request = mubble_cohort();
    let groups = BTreeMap::from([
        (
            "site_a".to_string(),
            vec!["S1".into(), "S2".into(), "S3".into()],
        ),
        (
            "site_b".to_string(),
            vec![
                "S4".into(),
                "S5".into(),
                "S6".into(),
                "S7".into(),
                "S8".into(),
            ],
        ),
        (
            "everyone".to_string(),
            (1..=8).map(|k| format!("S{k}")).collect(),
        ),
    ]);
    let answer = influence(&InfluenceRequest {
        request: request.clone(),
        groups,
    })
    .unwrap();
    assert_eq!(answer.status, "converged");
    assert_eq!(answer.n_subjects, 8);
    assert_eq!(answer.subjects.len(), 8);

    // Exact additive OFV and trace identity for leverage.
    let ofv_sum: f64 = answer.subjects.iter().map(|s| s.ofv).sum();
    assert!((ofv_sum - answer.ofv).abs() < 1e-11);
    let total_lev = answer.total_leverage.unwrap();
    assert!((total_lev - answer.free_parameters as f64).abs() < 1e-8);

    // The total-core Hessian is the sum of the subject Hessians, entry by entry (the leverages
    // are traces against the inverse of that sum), under FOCEI and under FO.
    let bound = caladrius_testkit::pop::POP_HESSIAN_PARTITION_SCALED;
    let focei_gap = hessian_partition_gap(&request);
    assert!(focei_gap <= bound, "FOCEI: {focei_gap:e} against {bound:e}");
    let mut fo = request.clone();
    fo.options.method = Some("fo".to_string());
    let fo_gap = hessian_partition_gap(&fo);
    assert!(fo_gap <= bound, "FO: {fo_gap:e} against {bound:e}");

    // Disjoint group receipts partition both OFV and free parameter dimensions.
    let ga = answer.groups.get("site_a").unwrap();
    let gb = answer.groups.get("site_b").unwrap();
    assert!((ga.ofv + gb.ofv - answer.ofv).abs() < 1e-11);
    assert!((ga.ofv_share.unwrap() + gb.ofv_share.unwrap() - 1.0).abs() < 1e-11);
    assert!((ga.leverage.unwrap() + gb.leverage.unwrap() - total_lev).abs() < 1e-8);
    assert!((ga.dimension_share.unwrap() + gb.dimension_share.unwrap() - 1.0).abs() < 1e-8);
    assert!(ga.screen.dfbeta.is_some() && gb.screen.dfbeta.is_some());
    // A group of every fitted subject leaves nothing to downdate: its leverage is d, no shift.
    let all = answer.groups.get("everyone").unwrap();
    assert!((all.leverage.unwrap() - answer.free_parameters as f64).abs() < 1e-8);
    assert!(all.screen.dfbeta.is_none());
    assert!(all.screen.cook_distance.is_none());
    assert!(all.screen.delta_ofv.is_none());

    // Compare zero-refit Mubble DFBETA for `cl` against brute-force LOO refits.
    let full_cl = *answer.parameters.get("cl").unwrap();
    let mut mubble_cl = Vec::new();
    let mut exact_cl = Vec::new();
    for s in &answer.subjects {
        let mut loo_req = request.clone();
        loo_req.options.exclude_subjects = vec![s.id.clone()];
        let loo_fit = run(&loo_req).unwrap();
        let loo_cl = *loo_fit.estimate.unwrap().theta.get("cl").unwrap();
        exact_cl.push((s.id.clone(), loo_cl - full_cl));
        mubble_cl.push((
            s.id.clone(),
            *s.screen.dfbeta.as_ref().unwrap().get("cl").unwrap(),
        ));
    }
    let top_mubble = mubble_cl
        .iter()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .unwrap()
        .0
        .clone();
    let top_exact = exact_cl
        .iter()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .unwrap()
        .0
        .clone();
    assert_eq!(top_mubble, "S8");
    assert_eq!(top_exact, "S8");

    let mean_m = mubble_cl.iter().map(|(_, v)| *v).sum::<f64>() / 8.0;
    let mean_e = exact_cl.iter().map(|(_, v)| *v).sum::<f64>() / 8.0;
    let cov: f64 = mubble_cl
        .iter()
        .zip(&exact_cl)
        .map(|((_, m), (_, e))| (m - mean_m) * (e - mean_e))
        .sum();
    let var_m: f64 = mubble_cl
        .iter()
        .map(|(_, m)| (m - mean_m) * (m - mean_m))
        .sum();
    let var_e: f64 = exact_cl
        .iter()
        .map(|(_, e)| (e - mean_e) * (e - mean_e))
        .sum();
    let corr = cov / (var_m * var_e).sqrt();
    assert!(
        corr > 0.90,
        "expected high correlation with brute-force LOO refits, got {corr}"
    );
}

#[test]
fn mubble_influence_refuses_bad_groups_and_a_single_subject() {
    let mut request = bolus_request();
    request.options.evaluate_only = false;

    let unknown = influence(&InfluenceRequest {
        request: request.clone(),
        groups: BTreeMap::from([("bad".to_string(), vec!["NO_SUCH".to_string()])]),
    })
    .unwrap_err();
    assert_eq!(unknown.code, PopErrorCode::InvalidOption);
    assert!(
        unknown
            .message
            .starts_with("option `groups`: group `bad` names subject `NO_SUCH`")
    );

    let dup = influence(&InfluenceRequest {
        request: request.clone(),
        groups: BTreeMap::from([("dup".to_string(), vec!["S1".to_string(), "S1".to_string()])]),
    })
    .unwrap_err();
    assert_eq!(dup.code, PopErrorCode::InvalidOption);
    assert!(
        dup.message
            .starts_with("option `groups`: group `dup` lists subject `S1` more than once")
    );

    // One subject cannot be fitted, so it has no influence answer either.
    let mut single = request;
    single.subjects = Some(vec![single.subjects.unwrap().into_iter().next().unwrap()]);
    let alone = influence(&InfluenceRequest {
        request: single,
        groups: BTreeMap::new(),
    })
    .unwrap_err();
    assert_eq!(alone.code, PopErrorCode::TooFewSubjects);
}

#[test]
fn mubble_influence_refuses_an_evaluation_at_the_starting_values() {
    // `bolus_request` sets `evaluate_only`; the setup and the groups are valid, so only the flag
    // can refuse it.
    let request = bolus_request();
    assert!(request.options.evaluate_only);
    let error = influence(&InfluenceRequest {
        request,
        groups: BTreeMap::new(),
    })
    .unwrap_err();
    assert_eq!(error.code, PopErrorCode::InvalidOption);
    assert_eq!(error.code.id(), "invalid_option");
    assert_eq!(
        error.message,
        "option `evaluate_only`: the influence diagnostics need a converged fit, not an evaluation at the starting values; leave `evaluate_only` out"
    );
}

#[test]
fn mubble_influence_refuses_every_status_but_converged_and_at_bound() {
    // No request option caps the outer iterations (K_MAX is a constant), so no request reaches a
    // non-converged status on demand: the mapping applied after `minimise` is tested directly.
    use super::influence::require_converged;
    use super::outer::Status;
    assert!(require_converged(Status::Converged).is_ok());
    assert!(require_converged(Status::AtBound).is_ok());
    for (status, id) in [
        (Status::MaxIterations, "max_iterations"),
        (Status::NoDecrease, "no_decrease"),
        (Status::Singular, "singular"),
        (Status::NonFinite, "non_finite"),
        (Status::InnerFailed, "inner_failed"),
    ] {
        let error = require_converged(status).unwrap_err();
        assert_eq!(error.code, PopErrorCode::NotConverged);
        assert_eq!(error.code.id(), "not_converged");
        assert_eq!(
            error.message,
            format!(
                "the influence diagnostics need a converged fit; the fit ended with status `{id}`; check the starting values, the model and the data, then run the fit again"
            )
        );
        assert_eq!(
            error.to_string(),
            format!("not_converged: {}", error.message)
        );
    }
}

/// Solves `a·x = b` by Gaussian elimination with partial pivoting (test only, independent of the
/// Cholesky inverse the engine uses).
fn gauss_solve(a: &[Vec<f64>], b: &[f64]) -> Vec<f64> {
    let n = b.len();
    let mut m: Vec<Vec<f64>> = a
        .iter()
        .zip(b)
        .map(|(row, &bi)| row.iter().copied().chain([bi]).collect())
        .collect();
    for col in 0..n {
        let pivot = (col..n)
            .max_by(|&i, &j| m[i][col].abs().total_cmp(&m[j][col].abs()))
            .unwrap();
        m.swap(col, pivot);
        let pivot_row = m[col].clone();
        for row in m.iter_mut().skip(col + 1) {
            let f = row[col] / pivot_row[col];
            for (x, p) in row.iter_mut().zip(&pivot_row).skip(col) {
                *x -= f * p;
            }
        }
    }
    let mut x = vec![0.0; n];
    for r in (0..n).rev() {
        let tail: f64 = (r + 1..n).map(|c| m[r][c] * x[c]).sum();
        x[r] = (m[r][n] - tail) / m[r][r];
    }
    x
}

#[test]
fn mubble_influence_cook_distance_matches_an_independent_recomputation() {
    use super::influence::resolve_point;
    use super::outer::Problem;

    let request = mubble_cohort();
    let answer = influence(&InfluenceRequest {
        request: request.clone(),
        groups: BTreeMap::new(),
    })
    .unwrap();

    // The same fit again, then the pieces of the downdate rebuilt in the test.
    let setup = Setup::new(&request).unwrap();
    let layout = setup.layout();
    let (status, phi, eval) = resolve_point(&setup, &layout).unwrap();
    assert_eq!(status, answer.status);
    let names = layout.user_names(&setup.random_effects, error_keys(setup.error_model));
    let values = layout.user_values(&layout.params(&phi));
    for (name, value) in names.iter().zip(&values) {
        assert_eq!(answer.parameters.get(name), Some(value), "{name}");
    }
    let problem = Problem {
        setup: &setup,
        layout: &layout,
    };
    let free: Vec<usize> = (0..layout.len())
        .filter(|&j| !layout.on_bound(&phi, j))
        .collect();
    let d = free.len();
    assert_eq!(d, answer.free_parameters);
    let grad = problem.gradient(&phi, &eval).unwrap();
    let (h, h_subjects) = problem
        .hessian_with_subjects(&phi, &free, &eval.warm(setup.random_effects.len()))
        .unwrap();
    let dense = |m: &crate::linalg::Mat| -> Vec<Vec<f64>> {
        (0..d)
            .map(|i| (0..d).map(|j| m.at(i, j)).collect())
            .collect()
    };
    let h = dense(&h);

    // Subject S8 (index 7), the outlier: δ solves (H − H_8)·δ = −(g − g_8).
    let k = 7;
    let s8 = &answer.subjects[k];
    assert_eq!(s8.id, "S8");
    assert!(!s8.screen.regularized);
    let h8 = dense(&h_subjects[k]);
    let h_minus: Vec<Vec<f64>> = (0..d)
        .map(|i| (0..d).map(|j| h[i][j] - h8[i][j]).collect())
        .collect();
    let g_minus: Vec<f64> = free
        .iter()
        .map(|&j| -(grad.total[j] - grad.per_subject[k][j]))
        .collect();
    let delta = gauss_solve(&h_minus, &g_minus);

    // Cook's distance from its definition: δᵀ·Cov⁻¹·δ / d with Cov = 2·H⁻¹. Cov⁻¹ is obtained by
    // inverting Cov column by column, not by halving H.
    let h_inv_cols: Vec<Vec<f64>> = (0..d)
        .map(|c| {
            gauss_solve(
                &h,
                &(0..d)
                    .map(|r| f64::from(u8::from(r == c)))
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    let cov: Vec<Vec<f64>> = (0..d)
        .map(|i| (0..d).map(|j| 2.0 * h_inv_cols[j][i]).collect())
        .collect();
    let cov_inv_delta = gauss_solve(&cov, &delta);
    let cook: f64 = delta
        .iter()
        .zip(&cov_inv_delta)
        .map(|(a, b)| a * b)
        .sum::<f64>()
        / d as f64;
    let got = s8.screen.cook_distance.unwrap();
    assert!(cook > 0.0);
    assert!(
        (got - cook).abs() <= 1e-9 * cook,
        "cook_distance {got} against the recomputation {cook}"
    );
}

/// Independent non-Chord finite-difference Hessian over `set`, matching `Problem::hessian`'s
/// stencil without passing cached Cholesky factors.
fn plain_fd_hessian(
    problem: &outer::Problem<'_>,
    phi: &[f64],
    set: &[usize],
    warm: &[Vec<f64>],
) -> Mat {
    let n = set.len();
    let steps: Vec<f64> = set
        .iter()
        .map(|&j| {
            let frac = match problem.layout.coords.get(j).map(|c| c.part()) {
                Some(phi::Part::Xi) => outer::H_HESSIAN_XI,
                _ => outer::H_HESSIAN,
            };
            problem.step_of(phi, j, frac)
        })
        .collect();
    let centre = problem.hessian_centre(phi, set);
    let f0 = problem.eval(&centre, warm).unwrap().core;
    let mut r = Mat::zeros(n, n);
    for (a, (&j, &k)) in set.iter().zip(&steps).enumerate() {
        let fp = problem
            .eval(&outer::Problem::moved(&centre, j, k), warm)
            .unwrap()
            .core;
        let fm = problem
            .eval(&outer::Problem::moved(&centre, j, -k), warm)
            .unwrap()
            .core;
        r.set(a, a, (fp - 2.0 * f0 + fm) / (k * k));
    }
    for (a, (&ja, &ka)) in set.iter().zip(&steps).enumerate() {
        for (b, (&jb, &kb)) in set.iter().zip(&steps).enumerate().take(a) {
            let corner = |sa: f64, sb: f64| {
                let x = outer::Problem::moved(
                    &outer::Problem::moved(&centre, ja, sa * ka),
                    jb,
                    sb * kb,
                );
                problem.eval(&x, warm).unwrap().core
            };
            let d = (corner(1.0, 1.0) - corner(1.0, -1.0) - corner(-1.0, 1.0) + corner(-1.0, -1.0))
                / (4.0 * ka * kb);
            r.set(a, b, d);
            r.set(b, a, d);
        }
    }
    r
}

/// Independent non-Chord Richardson-extrapolated covariance Hessian on `xi` rows/columns.
fn plain_fd_cov_hessian(
    problem: &outer::Problem<'_>,
    phi: &[f64],
    set: &[usize],
    warm: &[Vec<f64>],
    plain: &Mat,
) -> Mat {
    let mut r = plain.clone();
    let centre = problem.hessian_centre(phi, set);
    let f0 = problem.eval(&centre, warm).unwrap().core;
    let levels: Vec<(f64, bool)> = set
        .iter()
        .map(|&j| match problem.layout.coords.get(j).map(|c| c.part()) {
            Some(phi::Part::Xi) if phi[j] == 0.0 => (0.0, true),
            Some(phi::Part::Xi) => (curvature::H_COVARIANCE_XI * centre[j].abs(), true),
            _ => (problem.step_of(phi, j, outer::H_HESSIAN), false),
        })
        .collect();
    let f = |x: &[f64]| problem.eval(x, warm).unwrap().core;
    for (a, (&ja, &(ka, xi_a))) in set.iter().zip(&levels).enumerate() {
        for (b, (&jb, &(kb, xi_b))) in set.iter().zip(&levels).enumerate().take(a + 1) {
            if !(xi_a || xi_b) {
                continue;
            }
            let val = if a == b {
                let d = |k: f64| {
                    let fp = f(&outer::Problem::moved(&centre, ja, k));
                    let fm = f(&outer::Problem::moved(&centre, ja, -k));
                    (fp - 2.0 * f0 + fm) / (k * k)
                };
                (4.0 * d(ka) - d(2.0 * ka)) / 3.0
            } else {
                let cross = |sa: f64, sb: f64| {
                    let c = |pa: f64, pb: f64| {
                        f(&outer::Problem::moved(
                            &outer::Problem::moved(&centre, ja, pa * sa),
                            jb,
                            pb * sb,
                        ))
                    };
                    (c(1.0, 1.0) - c(1.0, -1.0) - c(-1.0, 1.0) + c(-1.0, -1.0)) / (4.0 * sa * sb)
                };
                (4.0 * cross(ka, kb) - cross(2.0 * ka, 2.0 * kb)) / 3.0
            };
            r.set(a, b, val);
            r.set(b, a, val);
        }
    }
    r
}

fn max_scaled_matrix_gap(got: &Mat, reference: &Mat) -> f64 {
    let n = got.rows();
    let mut worst = 0.0_f64;
    for a in 0..n {
        for b in 0..n {
            let scale = (reference.at(a, a).abs() * reference.at(b, b).abs())
                .sqrt()
                .max(1.0);
            worst = worst.max((got.at(a, b) - reference.at(a, b)).abs() / scale);
        }
    }
    worst
}

#[test]
fn chord_polish_preserves_hessian_and_cuts_inner_points() {
    for shape in ["diagonal", "block"] {
        let request = oral_warm_request("foce_i", shape);
        let (chord_fit, chord_fit_points) = inner_points(|| run(&request).unwrap());
        let (plain_fit, plain_fit_points) = inner_points(|| {
            let _plain = PlainWarmStart::on();
            run(&request).unwrap()
        });
        assert_eq!(chord_fit.status, "converged");
        assert_eq!(plain_fit.status, "converged");
        // Verify end-to-end estimate and OFV agreement on both diagonal and block Ω shapes.
        largest_gap(
            &json(&chord_fit.estimate),
            &json(&plain_fit.estimate),
            caladrius_testkit::Tolerance::FIT_PARAMETERS,
            &format!("foce_i/{shape}.estimate"),
        );
        largest_gap(
            &json(&chord_fit.ofv),
            &json(&plain_fit.ofv),
            caladrius_testkit::Tolerance::FIT_WEIGHTED_SS,
            &format!("foce_i/{shape}.ofv"),
        );
        let setup = Setup::new(&request).unwrap();
        let layout = setup.layout();
        let problem = outer::Problem {
            setup: &setup,
            layout: &layout,
        };
        let phi0 = layout.phi(&setup.start);
        let base = problem.eval(&phi0, &[]).unwrap();
        let warm = base.warm(setup.random_effects.len());
        let free: Vec<usize> = (0..layout.len())
            .filter(|&j| !layout.on_bound(&phi0, j))
            .collect();

        let (h_chord, h_chord_points) =
            inner_points(|| problem.hessian(&phi0, &free, &warm).unwrap());
        let (h_ref, h_ref_points) =
            inner_points(|| plain_fd_hessian(&problem, &phi0, &free, &warm));
        let h_gap = max_scaled_matrix_gap(&h_chord, &h_ref);

        let (cov_chord, cov_chord_points) =
            inner_points(|| problem.covariance_hessian(&phi0, &free, &warm, &h_chord));
        let (cov_ref, cov_ref_points) =
            inner_points(|| plain_fd_cov_hessian(&problem, &phi0, &free, &warm, &h_ref));
        let cov_gap = max_scaled_matrix_gap(&cov_chord, &cov_ref);

        // `PlainWarmStart` disables `eval_from` Bubble+Chord while Hessian stencils keep Chord on;
        // the `hessian` and `cov` lines below isolate Chord directly against plain FD references.
        eprintln!(
            "foce_i/{shape} fit inner points (eval_from Bubble+Chord vs PlainWarmStart): {chord_fit_points} vs {plain_fit_points} ({:.1}%)",
            100.0 * chord_fit_points as f64 / plain_fit_points as f64
        );
        eprintln!(
            "foce_i/{shape} hessian: {h_chord_points} vs {h_ref_points} ({:.1}%), gap {h_gap:e}; cov: {cov_chord_points} vs {cov_ref_points} ({:.1}%), gap {cov_gap:e}",
            100.0 * h_chord_points as f64 / h_ref_points as f64,
            100.0 * cov_chord_points as f64 / cov_ref_points as f64,
        );
        assert!(
            chord_fit_points * 100 < plain_fit_points * 80,
            "foce_i/{shape}: expected fit inner points < 80% of plain (got {chord_fit_points} vs {plain_fit_points})"
        );
        assert!(
            h_chord_points * 2 < h_ref_points,
            "foce_i/{shape}: expected hessian inner points < 50% of plain (got {h_chord_points} vs {h_ref_points})"
        );
        assert!(
            cov_chord_points * 100 < cov_ref_points * 65,
            "foce_i/{shape}: expected covariance_hessian inner points < 65% of plain (got {cov_chord_points} vs {cov_ref_points})"
        );
        assert!(h_gap < 1e-6, "foce_i/{shape}: hessian gap {h_gap:e}");
        assert!(
            cov_gap < 1e-8,
            "foce_i/{shape}: covariance_hessian gap {cov_gap:e}"
        );
    }
}

// ---------------------------------------------------------------- CWRES (POP-DIA-02, T-193)

/// C = Z·Ω·Zᵀ + a²·I of the linear model of [`linear_request`] (z_powers 0 and 1, so the row of
/// observation j is (1, t_j)), written out from the request, not from the engine's linearisation.
fn linear_c(times: &[f64]) -> Vec<Vec<f64>> {
    let omega = [[0.3, 0.05], [0.05, 0.2]];
    let a = 0.4;
    times
        .iter()
        .enumerate()
        .map(|(i, &ti)| {
            times
                .iter()
                .enumerate()
                .map(|(j, &tj)| {
                    let zi = [1.0, ti];
                    let zj = [1.0, tj];
                    let mut s = 0.0;
                    for k in 0..2 {
                        for l in 0..2 {
                            s += zi[k] * omega[k][l] * zj[l];
                        }
                    }
                    if i == j { s + a * a } else { s }
                })
                .collect()
        })
        .collect()
}

#[test]
fn the_cwres_of_a_linear_model_are_its_marginal_residuals() {
    // On a linear model E_i = PRED (the slope of ŷ in η is G whatever η̂ is) and C_i = Z·Ω·Zᵀ +
    // a²·I: Σ_j w_ij² = (y − E)ᵀC⁻¹(y − E) by an independent Gaussian elimination, and the diagonal
    // form is (y_j − E_j)/√C_jj. Additive error, so `foce` and `foce_i` share C. Unitless.
    for method in [None, Some("foce")] {
        let mut request = linear_request();
        request.options.method = method.map(str::to_string);
        let answer = run(&request).unwrap();
        for (s, out) in request
            .subjects
            .as_ref()
            .unwrap()
            .iter()
            .zip(&answer.subjects)
        {
            let ys: Vec<f64> = s.y.iter().map(|y| y.unwrap()).collect();
            let r: Vec<f64> = s
                .time
                .iter()
                .zip(&ys)
                .map(|(&t, &y)| y - (1.0 + 0.5 * t))
                .collect();
            let c = linear_c(&s.time);
            let c_inv_r = gauss_solve(&c, &r);
            let distance: f64 = r.iter().zip(&c_inv_r).map(|(a, b)| a * b).sum();
            let chol: Vec<f64> = out
                .cwres_cholesky
                .as_ref()
                .unwrap()
                .iter()
                .map(|w| w.unwrap())
                .collect();
            let diag: Vec<f64> = out
                .cwres_diagonal
                .as_ref()
                .unwrap()
                .iter()
                .map(|w| w.unwrap())
                .collect();
            assert_eq!(chol.len(), 3);
            assert_eq!(diag.len(), 3);
            let sum_w2: f64 = chol.iter().map(|w| w * w).sum();
            assert!(
                (sum_w2 - distance).abs() < 1e-12 * distance.max(1.0),
                "{method:?} {}: {sum_w2} vs {distance}",
                s.id
            );
            // The first element of the Cholesky form is the first diagonal one (L_11 = √C_11).
            assert!((chol[0] - diag[0]).abs() < 1e-12, "{out:?}");
            for (j, (&w, &rj)) in diag.iter().zip(&r).enumerate() {
                let want = rj / c[j][j].sqrt();
                assert!(
                    (w - want).abs() < 1e-12,
                    "{method:?} {} {j}: {w} vs {want}",
                    s.id
                );
            }
        }
    }
    // FO has no η̂: no CWRES (POP-OBJ-03), and both fields are serialized as null.
    let mut fo = linear_request();
    fo.options.method = Some("fo".to_string());
    let answer = run(&fo).unwrap();
    for out in &answer.subjects {
        assert!(
            out.cwres_cholesky.is_none() && out.cwres_diagonal.is_none(),
            "{out:?}"
        );
    }
    let json = serde_json::to_value(&answer).unwrap();
    let s0 = json["subjects"][0].as_object().unwrap();
    assert!(s0.contains_key("cwres_cholesky") && s0["cwres_cholesky"].is_null());
    assert!(s0.contains_key("cwres_diagonal") && s0["cwres_diagonal"].is_null());
}

fn hand_linearisation(e: Vec<f64>, l: [[f64; 2]; 2]) -> evaluation::Linearisation {
    let mut c_factor = crate::linalg::Mat::zeros(2, 2);
    for (i, row) in l.iter().enumerate() {
        for (j, &x) in row.iter().enumerate() {
            c_factor.set(i, j, x);
        }
    }
    evaluation::Linearisation {
        e,
        c_factor,
        g: Vec::new(),
        sigma: Vec::new(),
        pred: Vec::new(),
        ipred: Vec::new(),
        core: 0.0,
    }
}

#[test]
fn the_cholesky_cwres_square_to_the_distance_term_on_a_hand_case() {
    // L = [[2, 0], [1, 2]], C = L·Lᵀ = [[4, 2], [2, 5]], y − E = (2, 3): w = L⁻¹(2, 3) = (1, 1), so
    // Σ w² = 2; and rᵀC⁻¹r with C⁻¹ = [[5, −2], [−2, 4]]/16 is (5·4 − 2·2·2·3 + 4·9)/16 = 2.
    let lin = hand_linearisation(vec![1.0, -1.0], [[2.0, 0.0], [1.0, 2.0]]);
    let y = [3.0, 2.0];
    let (chol, diag) = diagnostics::cwres(&y, &lin).unwrap();
    assert_eq!(chol, vec![Some(1.0), Some(1.0)]);
    let r = [2.0, 3.0];
    let quadratic = (5.0 * r[0] * r[0] - 2.0 * 2.0 * r[0] * r[1] + 4.0 * r[1] * r[1]) / 16.0;
    let sum_w2: f64 = chol.iter().map(|w| w.unwrap() * w.unwrap()).sum();
    assert_eq!(sum_w2, quadratic);
    // (y_j − E_j)/√C_jj: 2/√4 and 3/√5.
    assert_eq!(diag[0], Some(1.0));
    assert!((diag[1].unwrap() - 3.0 / 5.0_f64.sqrt()).abs() < 1e-15);
}

#[test]
fn a_cwres_that_is_not_finite_is_null_and_a_mismatch_gives_none() {
    // A NaN observation: its residual and every later element of the Cholesky form are NaN
    // (forward substitution carries it), the diagonal form only at its own row.
    let lin = hand_linearisation(vec![1.0, -1.0], [[2.0, 0.0], [1.0, 2.0]]);
    let (chol, diag) = diagnostics::cwres(&[f64::NAN, 2.0], &lin).unwrap();
    assert_eq!(chol, vec![None, None]);
    assert_eq!(diag, vec![None, Some(3.0 / 5.0_f64.sqrt())]);
    // A zero variance on the diagonal: division by zero, null, never a panic.
    let flat = hand_linearisation(vec![0.0, 0.0], [[0.0, 0.0], [0.0, 1.0]]);
    let (chol, diag) = diagnostics::cwres(&[1.0, 1.0], &flat).unwrap();
    assert_eq!(chol, vec![None, None]);
    assert_eq!(diag, vec![None, Some(1.0)]);
    // Lengths that disagree: no arrays rather than short ones.
    assert!(diagnostics::cwres(&[1.0], &lin).is_none());
    assert!(diagnostics::cwres(&[1.0, 2.0, 3.0], &lin).is_none());
    let short = evaluation::Linearisation {
        e: vec![1.0],
        ..lin.clone()
    };
    assert!(diagnostics::cwres(&[1.0, 2.0], &short).is_none());
}

#[test]
fn a_subject_without_a_linearisation_has_null_cwres() {
    // The subject of `a_subject_whose_mode_gives_no_finite_prediction_is_listed`: its arrays are
    // empty, its CWRES null; the other subject has both, one element per observation.
    let setup = Setup::new(&bolus_request()).unwrap();
    let (mut bare, _) = bare_and_kept(&setup);
    bare.subjects[1].eta = Some(vec![f64::NAN]);
    let (again, _) = setup.linearise_at_modes(&setup.start, &bare);
    let answer = setup.answer("evaluated", &setup.start, &again, 0);
    let s1 = &answer.subjects[0];
    assert_eq!(s1.cwres_cholesky.as_ref().map(Vec::len), Some(2));
    assert_eq!(s1.cwres_diagonal.as_ref().map(Vec::len), Some(2));
    let s2 = &answer.subjects[1];
    assert!(s2.cwres_cholesky.is_none() && s2.cwres_diagonal.is_none());
}

#[test]
fn a_subject_written_before_the_cwres_reads_with_null_cwres() {
    // This version's arrays without the two fields of T-193.
    let text = r#"{ "id": "S1", "n_observations": 2, "ofv": 1.5, "eta_hat": [0.1, -0.2],
        "newton_decrement": 1e-14, "time": [0.5, 1.0], "y": [1.3, 1.4], "pred": [1.25, 1.5],
        "ipred": [1.2, 1.6], "iwres": [0.25, null] }"#;
    let s: SubjectAnswer = serde_json::from_str(text).unwrap();
    assert_eq!(s.ipred, Some(vec![1.2, 1.6]));
    assert!(s.cwres_cholesky.is_none() && s.cwres_diagonal.is_none());
    // With them, a round trip keeps them, nulls included.
    let full = SubjectAnswer {
        cwres_cholesky: Some(vec![Some(0.5), None]),
        cwres_diagonal: Some(vec![Some(0.25), Some(-1.0)]),
        ..s
    };
    let back: SubjectAnswer = serde_json::from_value(serde_json::to_value(&full).unwrap()).unwrap();
    assert_eq!(back, full);
}

/// C = Z·Ω·Zᵀ + diag(v) of the linear model of [`linear_request`], with the error variances `v`
/// given by the caller.
fn linear_c_with(times: &[f64], v: &[f64]) -> Vec<Vec<f64>> {
    let mut c = linear_c(times);
    for (j, row) in c.iter_mut().enumerate() {
        row[j] += v[j] - 0.4 * 0.4;
    }
    c
}

#[test]
fn the_cwres_of_foce_use_sigma_at_pred_and_those_of_foce_i_sigma_at_ipred() {
    // POP-DIA-02 with POP-OBJ-06: proportional error, b = 0.2, on the linear model of
    // `linear_request` (E_i = PRED). Under `foce` C₀ = Z·Ω·Zᵀ + diag((b·PRED_j)²); under `foce_i`
    // C = Z·Ω·Zᵀ + diag((b·IPRED_j)²), IPRED_j = PRED_j + η̂1 + η̂2·t_j from the answer's η̂. Both are
    // written out here and solved by Gaussian elimination, not by the engine's factor. Unitless.
    let b = 0.2;
    let mut sums = Vec::new();
    for method in ["foce", "foce_i"] {
        let mut request = linear_request();
        request.error_model = Some("proportional".to_string());
        request.error_init = Some(vec![b]);
        request.options.method = Some(method.to_string());
        let answer = run(&request).unwrap();
        let mut per_method = Vec::new();
        for (s, out) in request
            .subjects
            .as_ref()
            .unwrap()
            .iter()
            .zip(&answer.subjects)
        {
            let ys: Vec<f64> = s.y.iter().map(|y| y.unwrap()).collect();
            let eta = out.eta_hat.as_ref().unwrap();
            let pred: Vec<f64> = s.time.iter().map(|&t| 1.0 + 0.5 * t).collect();
            let at: Vec<f64> = if method == "foce" {
                pred.clone()
            } else {
                s.time
                    .iter()
                    .zip(&pred)
                    .map(|(&t, &p)| p + eta[0] + eta[1] * t)
                    .collect()
            };
            let v: Vec<f64> = at.iter().map(|f| (b * f) * (b * f)).collect();
            let c = linear_c_with(&s.time, &v);
            let r: Vec<f64> = ys.iter().zip(&pred).map(|(y, p)| y - p).collect();
            let c_inv_r = gauss_solve(&c, &r);
            let distance: f64 = r.iter().zip(&c_inv_r).map(|(a, b)| a * b).sum();
            let chol = out.cwres_cholesky.as_ref().unwrap();
            let diag = out.cwres_diagonal.as_ref().unwrap();
            assert_eq!(chol.len(), 3);
            assert_eq!(diag.len(), 3);
            let sum_w2: f64 = chol.iter().map(|w| w.unwrap() * w.unwrap()).sum();
            assert!(
                (sum_w2 - distance).abs() < 1e-10 * distance.max(1.0),
                "{method} {}: {sum_w2} vs {distance}",
                s.id
            );
            for (j, (w, &rj)) in diag.iter().zip(&r).enumerate() {
                let want = rj / c[j][j].sqrt();
                let got = w.unwrap();
                assert!(
                    (got - want).abs() < 1e-10 * want.abs().max(1.0),
                    "{method} {} {j}: {got} vs {want}",
                    s.id
                );
            }
            per_method.push(sum_w2);
        }
        sums.push(per_method);
    }
    // The two methods give different CWRES here, so the test tells σ⁰ from σ̂ apart.
    let gap = sums[0]
        .iter()
        .zip(&sums[1])
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max);
    assert!(gap > 1e-3, "{sums:?}");
}

// ---------------------------------------------------------------- DAT-ORD-01 (T-196)

fn table_request(text: &str) -> PopRequest {
    PopRequest {
        dataset_file: Some("table.csv".to_string()),
        dataset_text: Some(text.to_string()),
        ..PopRequest::default()
    }
}

fn inline_request(subjects: Vec<SubjectInput>) -> PopRequest {
    PopRequest {
        subjects: Some(subjects),
        ..linear_request()
    }
}

#[test]
fn inline_times_that_go_back_or_repeat_are_refused_with_the_subject_named() {
    // The probe of the T-193 review: S1 at (2, 0.5, 1) ran, its Cholesky CWRES depending on the
    // order given. Now `time_not_increasing`, naming the subject, the position and both times.
    let unsorted = inline_request(vec![
        subject("S1", &[2.0, 0.5, 1.0], &[2.3, 1.3, 1.4]),
        subject("S2", &[0.5, 1.5, 3.0], &[0.9, 1.6, 2.2]),
        subject("S3", &[1.0, 2.0, 4.0], &[1.8, 2.1, 3.4]),
    ]);
    for error in [
        data::subjects(&unsorted).unwrap_err(),
        run(&unsorted).unwrap_err(),
    ] {
        assert_eq!(error.code, PopErrorCode::TimeNotIncreasing);
        assert_eq!(error.code.id(), "time_not_increasing");
        assert_eq!(
            error.message,
            "time goes back at position 2 of subject S1 (0.5 after 2); a profile is listed in time order: give the times of each subject in increasing order."
        );
    }
    // (0.5, 1, 1) ran with no error: `duplicate_times`, a missing observation included (it is
    // still an observation at that time).
    let repeated = inline_request(vec![
        SubjectInput {
            y: vec![Some(1.3), Some(1.4), None],
            ..subject("S1", &[0.5, 1.0, 1.0], &[0.0; 3])
        },
        subject("S2", &[0.5, 1.5, 3.0], &[0.9, 1.6, 2.2]),
        subject("S3", &[1.0, 2.0, 4.0], &[1.8, 2.1, 3.4]),
    ]);
    let error = run(&repeated).unwrap_err();
    assert_eq!(error.code, PopErrorCode::DuplicateTimes);
    assert_eq!(error.code.id(), "duplicate_times");
    assert_eq!(
        error.message,
        "time 1 appears twice at position 3 of subject S1; two observations of one subject at the same time are refused: keep one of them, or give them to different subjects."
    );
    // Excluding the subject lifts the refusal; the others run.
    let mut excluded = repeated.clone();
    excluded.options.exclude_subjects = vec!["S1".to_string()];
    assert_eq!(data::subjects(&excluded).unwrap().len(), 2);
}

#[test]
fn table_rows_that_go_back_or_repeat_are_refused_and_a_dose_may_share_a_time() {
    // Time going back over every row of a subject, a dose row included (DAT-ERR-01); the row is
    // the data row of the table, counted from 1 over all subjects.
    let back = "ID,TIME,DV,AMT,EVID\n\
                A,0,.,100,1\n\
                B,0,.,50,1\n\
                A,2,4.0,.,0\n\
                A,1,3.0,.,0\n\
                B,1,3.0,.,0\n";
    let error = data::subjects(&table_request(back)).unwrap_err();
    assert_eq!(error.code, PopErrorCode::TimeNotIncreasing);
    assert_eq!(
        error.message,
        "time goes back at row 4 of subject A (1 after 2); a profile is listed in time order: sort the rows by subject and time."
    );
    // A dose row after an observation at an earlier time is a time going back too.
    let dose_back = "ID,TIME,DV,AMT,EVID\nA,1,3.0,.,0\nA,0,.,100,1\n";
    let error = data::subjects(&table_request(dose_back)).unwrap_err();
    assert_eq!(error.code, PopErrorCode::TimeNotIncreasing);
    assert!(
        error.message.contains("row 2 of subject A (0 after 1)"),
        "{error}"
    );
    // Two subjects going back: both are named, in dataset order.
    let both = "ID,TIME,DV,AMT,EVID\nA,0,.,100,1\nA,3,1,.,0\nA,2,1,.,0\nB,0,.,50,1\nB,5,1,.,0\nB,4,1,.,0\n";
    let error = data::subjects(&table_request(both)).unwrap_err();
    assert!(error.message.contains("row 3 of subject A"), "{error}");
    assert!(error.message.contains("row 6 of subject B"), "{error}");
    assert!(error.message.find("subject A") < error.message.find("subject B"));
    // A subject with a repeated time before one going back: the code is that of the first
    // affected subject in dataset order (POP-INN-03 item 6), and both sentences are there.
    let mixed = "ID,TIME,DV,AMT,EVID\nA,0,.,100,1\nA,1,1,.,0\nA,1,2,.,0\nB,0,.,50,1\nB,5,1,.,0\nB,4,1,.,0\n";
    let error = data::subjects(&table_request(mixed)).unwrap_err();
    assert_eq!(error.code, PopErrorCode::DuplicateTimes, "{error}");
    assert!(
        error
            .message
            .contains("time 1 appears twice at row 3 of subject A"),
        "{error}"
    );
    assert!(
        error
            .message
            .contains("time goes back at row 6 of subject B"),
        "{error}"
    );
    // Two observation rows at one time, one of them missing (MDV 1): `duplicate_times`.
    let twice = "ID,TIME,DV,AMT,EVID,MDV\n\
                 A,0,.,100,1,1\n\
                 A,1,3.0,.,0,0\n\
                 A,1,2.9,.,0,1\n";
    let error = data::subjects(&table_request(twice)).unwrap_err();
    assert_eq!(error.code, PopErrorCode::DuplicateTimes);
    assert_eq!(
        error.message,
        "time 1 appears twice at row 3 of subject A; two observations of one subject at the same time are refused: keep one of them, or give them to different subjects."
    );
    // A dose and an observation at one time, in either order of the rows, are not a duplicate
    // (DAT-ORD-01); the observation at the dose time is used, at time 0 since the dose.
    for text in [
        "ID,TIME,DV,AMT,EVID\nA,2,0.5,.,0\nA,2,.,100,1\nA,3,4.0,.,0\n",
        "ID,TIME,DV,AMT,EVID\nA,2,.,100,1\nA,2,0.5,.,0\nA,3,4.0,.,0\n",
    ] {
        let subjects = data::subjects(&table_request(text)).unwrap();
        assert_eq!(subjects[0].times, vec![0.0, 1.0], "{text}");
        assert_eq!(subjects[0].y, vec![0.5, 4.0], "{text}");
    }
    // Rows of different subjects interleaved are fine; a subject excluded is not checked.
    let mut excluded = table_request(back);
    excluded.options.exclude_subjects = vec!["A".to_string()];
    let subjects = data::subjects(&excluded).unwrap();
    assert_eq!(subjects.len(), 1);
    assert_eq!(subjects[0].times, vec![1.0]);
}

#[test]
fn sorted_subjects_read_as_before() {
    // The same three subjects in the same order: the times, the observations and the answer are
    // those of the request (no sorting, no reordering).
    let request = linear_request();
    let subjects = data::subjects(&request).unwrap();
    for (s, given) in subjects.iter().zip(request.subjects.as_ref().unwrap()) {
        assert_eq!(s.id, given.id);
        assert_eq!(s.times, given.time);
        let y: Vec<f64> = given.y.iter().map(|y| y.unwrap()).collect();
        assert_eq!(s.y, y);
    }
    let answer = run(&request).unwrap();
    assert_eq!(answer.subjects[0].time, vec![0.5, 1.0, 2.0]);
}

#[test]
fn every_affected_subject_is_named_across_the_three_dataset_checks() {
    // The probe of the T-196 review: subject A (first) asks for additional doses, subject B's
    // times go back. POP-INN-03 item 6: the code of the first affected subject, one sentence per
    // affected subject in dataset order; before the fix only B's sentence came back.
    let addl_then_back = "ID,TIME,DV,AMT,EVID,ADDL\n\
                          A,0,.,100,1,2\n\
                          A,1,3.0,.,0,0\n\
                          B,0,.,50,1,0\n\
                          B,2,2.0,.,0,0\n\
                          B,1,2.5,.,0,0\n";
    let error = data::subjects(&table_request(addl_then_back)).unwrap_err();
    assert_eq!(error.code, PopErrorCode::UnsupportedHistory, "{error}");
    assert_eq!(
        error.message,
        "row 1 of subject A asks for additional doses or a steady state (`addl`), which are not supported in this version; give each dose on its own row. time goes back at row 5 of subject B (1 after 2); a profile is listed in time order: sort the rows by subject and time."
    );
    // The reverse order: B's time going back first, then A's additional doses, named at data row 5
    // of the table (B's rows come first).
    let back_then_addl = "ID,TIME,DV,AMT,EVID,ADDL\n\
                          B,0,.,50,1,0\n\
                          B,2,2.0,.,0,0\n\
                          B,1,2.5,.,0,0\n\
                          A,1,3.0,.,0,0\n\
                          A,2,.,100,1,2\n";
    let error = data::subjects(&table_request(back_then_addl)).unwrap_err();
    assert_eq!(error.code, PopErrorCode::TimeNotIncreasing, "{error}");
    assert_eq!(
        error.message,
        "time goes back at row 3 of subject B (1 after 2); a profile is listed in time order: sort the rows by subject and time. row 5 of subject A asks for additional doses or a steady state (`addl`), which are not supported in this version; give each dose on its own row."
    );
    // Two dose rows (item 7) before a time going back: both named, the code of the first.
    let two_doses_then_back = "ID,TIME,DV,AMT,EVID\n\
                               A,0,.,100,1\n\
                               A,1,3.0,.,0\n\
                               A,3,.,100,1\n\
                               B,0,.,50,1\n\
                               B,2,2.0,.,0\n\
                               B,1,2.5,.,0\n";
    let error = data::subjects(&table_request(two_doses_then_back)).unwrap_err();
    assert_eq!(error.code, PopErrorCode::UnsupportedHistory, "{error}");
    assert!(
        error.message.starts_with("subject A has 2 dose rows"),
        "{error}"
    );
    assert!(
        error
            .message
            .contains("time goes back at row 6 of subject B"),
        "{error}"
    );
    // One sentence per subject: a subject whose times go back and that asks for additional doses
    // is refused for its times only (the first check), and the run through `run` says the same.
    let both = "ID,TIME,DV,AMT,EVID,ADDL\nA,0,.,100,1,2\nA,2,2.0,.,0,0\nA,1,2.5,.,0,0\n";
    let mut request = linear_request();
    request.subjects = None;
    request.dataset_file = Some("table.csv".to_string());
    request.dataset_text = Some(both.to_string());
    let error = run(&request).unwrap_err();
    assert_eq!(error.code, PopErrorCode::TimeNotIncreasing, "{error}");
    assert_eq!(error.message.matches("subject A").count(), 1, "{error}");
    // Excluding the affected subjects lifts every refusal.
    let mut excluded = table_request(addl_then_back);
    excluded.options.exclude_subjects = vec!["A".to_string()];
    let error = data::subjects(&excluded).unwrap_err();
    assert_eq!(error.code, PopErrorCode::TimeNotIncreasing);
    assert!(!error.message.contains("subject A"), "{error}");
    excluded.options.exclude_subjects = vec!["A".to_string(), "B".to_string()];
    assert!(data::subjects(&excluded).unwrap().is_empty());
}

#[test]
fn what_the_two_stage_start_computes_is_named_by_model() {
    let given = |names: &[&str]| -> BTreeMap<String, f64> {
        names.iter().map(|n| ((*n).to_string(), 1.0)).collect()
    };
    let missing = |model: ModelId, theta: &[&str], effects: &[&str], fit: bool| {
        let effects: Vec<String> = effects.iter().map(|n| (*n).to_string()).collect();
        missing_theta(model, &given(theta), &effects, fit)
    };
    let lag = ModelId::from_id("pk1.oral_1_lag").unwrap();
    assert_eq!(missing(lag, &[], &["v"], true), ["v", "cl", "ka", "tlag"]);
    assert_eq!(missing(lag, &["k", "tlag"], &["v"], true), ["v", "ka"]);
    assert_eq!(missing(lag, &["ka", "tlag"], &["k"], true), ["k", "v"]);
    // An evaluation and a two-compartment model compute nothing; `dur` is never guessed.
    assert!(missing(lag, &["v", "cl"], &["v"], false).is_empty());
    let two = ModelId::from_id("pk2.oral_1").unwrap();
    assert!(missing(two, &["cl"], &["cl"], true).is_empty());
    let infusion = ModelId::from_id("pk1.iv_infusion").unwrap();
    assert_eq!(missing(infusion, &["v"], &["v"], true), ["cl"]);
}

#[test]
fn standard_errors_written_before_the_correlations_still_read() {
    let old = r#"{"cl":0.1,"omega_diagonal":{"cl":null},"omega_full":[[null]],"omega_sd":{"cl":null},"xi":{"a":0.2}}"#;
    let read: StandardErrors = serde_json::from_str(old).unwrap();
    assert!(read.omega_correlation.is_empty());
    assert_eq!(read.theta["cl"], Some(0.1));
}

/// Three subjects given 100 by infusion over 1, 2 and 4 (or `shared`), with observations around
/// cl = 10, 12, 9 and v = 18, 23, 21.
fn infusion_request(shared: Option<f64>, method: &str) -> PopRequest {
    let times = [0.5, 1.0, 2.0, 3.0, 4.0, 6.0, 8.0];
    let subjects = [
        ("1", 10.0, 18.0, 1.0),
        ("2", 12.0, 23.0, 2.0),
        ("3", 9.0, 21.0, 4.0),
    ]
    .into_iter()
    .map(|(id, cl, v, own)| {
        let dur = shared.unwrap_or(own);
        let y: Vec<f64> = times
            .iter()
            .enumerate()
            .map(|(i, t)| {
                naive_infusion(100.0, cl, v, dur, *t) * if i % 2 == 0 { 1.05 } else { 0.95 }
            })
            .collect();
        SubjectInput {
            dose: 100.0,
            duration: Some(dur),
            ..subject(id, &times, &y)
        }
    })
    .collect();
    PopRequest {
        model: Some("pk1.iv_infusion".to_string()),
        initial: [("cl".to_string(), 10.0), ("v".to_string(), 20.0)].into(),
        random_effects: Some(vec!["cl".to_string(), "v".to_string()]),
        omega: Some(vec![vec![0.04, 0.0], vec![0.0, 0.04]]),
        error_model: Some("additive".to_string()),
        error_init: Some(vec![0.2]),
        options: PopOptions {
            evaluate_only: true,
            method: Some(method.to_string()),
            ..PopOptions::default()
        },
        subjects: Some(subjects),
        ..PopRequest::default()
    }
}

/// The one-compartment infusion as the convolution integral of the input, by Simpson's rule:
/// nothing in common with the closed form of the engine.
fn naive_infusion(dose: f64, cl: f64, v: f64, dur: f64, t: f64) -> f64 {
    let end = t.min(dur);
    let n = 2000;
    let h = end / f64::from(n);
    let f = |s: f64| dose / dur / v * caladrius_math::exp(-(cl / v) * (t - s));
    let inner: f64 = (1..n)
        .map(|i| f(h * f64::from(i)) * if i % 2 == 1 { 4.0 } else { 2.0 })
        .sum();
    h / 3.0 * (f(0.0) + inner + f(end))
}

#[test]
fn subjects_with_their_own_infusion_durations_have_the_fo_objective_of_a_naive_computation() {
    let request = infusion_request(None, "fo");
    let total = naive_fo(&request, &|dur, cl, v, t| {
        naive_infusion(100.0, cl, v, dur, t)
    });
    let ofv = run(&request).unwrap().ofv;
    assert!((ofv - total).abs() < 1e-6, "{ofv} against {total}");
}

/// Two compartments (q = 5, vp = 30) with an infusion of 100, by the Runge-Kutta method on the
/// amounts; the end of the infusion falls on a step.
fn naive_two_compartments(dur: f64, cl: f64, vc: f64, t: f64) -> f64 {
    let (q, vp) = (5.0, 30.0);
    let flow = |a: [f64; 2], rate: f64| {
        let (out, back) = (q * a[0] / vc, q * a[1] / vp);
        [rate - cl * a[0] / vc - out + back, out - back]
    };
    let mut a = [0.0, 0.0];
    for (span, rate) in [(t.min(dur), 100.0 / dur), ((t - dur).max(0.0), 0.0)] {
        let h = span / 400.0;
        for _ in 0..400 {
            let add = |d: [f64; 2], w: f64| [a[0] + w * d[0], a[1] + w * d[1]];
            let k1 = flow(a, rate);
            let k2 = flow(add(k1, h / 2.0), rate);
            let k3 = flow(add(k2, h / 2.0), rate);
            let k4 = flow(add(k3, h), rate);
            for i in 0..2 {
                a[i] += h / 6.0 * (k1[i] + 2.0 * k2[i] + 2.0 * k3[i] + k4[i]);
            }
        }
    }
    a[0] / vc
}

#[test]
fn two_compartments_with_own_durations_have_the_fo_objective_of_a_naive_computation() {
    let mut request = infusion_request(None, "fo");
    request.model = Some("pk2.iv_infusion".to_string());
    request.initial = [("cl", 10.0), ("vc", 20.0), ("q", 5.0), ("vp", 30.0)]
        .map(|(k, x)| (k.to_string(), x))
        .into();
    request.random_effects = Some(vec!["cl".to_string(), "vc".to_string()]);
    let total = naive_fo(&request, &naive_two_compartments);
    let ofv = run(&request).unwrap().ofv;
    assert!((ofv - total).abs() < 1e-6, "{ofv} against {total}");
}

/// The FO objective from its definition, at typical values 10 and 20 of the two parameters with a
/// random effect, variances 0.04 and an additive error of 0.2.
fn naive_fo(request: &PopRequest, conc: &dyn Fn(f64, f64, f64, f64) -> f64) -> f64 {
    let mut total = 0.0;
    for s in request.subjects.as_ref().unwrap() {
        let dur = s.duration.unwrap();
        let at = |cl: f64, v: f64, t: f64| conc(dur, cl, v, t);
        let h = 1e-4;
        // V = G Omega G' + a2 I, eliminated without pivoting; the derivatives are differences in eta.
        let rows: Vec<[f64; 3]> = s
            .time
            .iter()
            .zip(&s.y)
            .map(|(&t, y)| {
                let up = caladrius_math::exp(h);
                [
                    (at(10.0 * up, 20.0, t) - at(10.0 / up, 20.0, t)) / (2.0 * h),
                    (at(10.0, 20.0 * up, t) - at(10.0, 20.0 / up, t)) / (2.0 * h),
                    y.unwrap() - at(10.0, 20.0, t),
                ]
            })
            .collect();
        let n = rows.len();
        let mut m: Vec<Vec<f64>> = (0..n)
            .map(|i| {
                let mut row: Vec<f64> = (0..n)
                    .map(|j| {
                        0.04 * (rows[i][0] * rows[j][0] + rows[i][1] * rows[j][1])
                            + if i == j { 0.04 } else { 0.0 }
                    })
                    .collect();
                row.push(rows[i][2]);
                row
            })
            .collect();
        for k in 0..n {
            let pivot = m[k].clone();
            total += caladrius_math::log(2.0 * std::f64::consts::PI * pivot[k])
                + pivot[n] * pivot[n] / pivot[k];
            for row in m.iter_mut().skip(k + 1) {
                let factor = row[k] / pivot[k];
                for (x, p) in row.iter_mut().zip(&pivot) {
                    *x -= factor * p;
                }
            }
        }
    }
    total
}

/// The values printed by `oracle/scripts/pop_infusion_durations.R`, which writes the linearised
/// objective from its definition and minimises it with `optim`.
#[test]
fn the_foce_i_fit_with_own_durations_is_that_of_an_independent_program() {
    let start = run(&infusion_request(None, "foce_i")).unwrap();
    assert!((start.ofv + 11.20805486503).abs() < 1e-7, "{}", start.ofv);
    let mut request = infusion_request(None, "foce_i");
    request.options.evaluate_only = false;
    let fit = run(&request).unwrap();
    assert!((fit.ofv + 25.91319301455).abs() < 1e-7, "{}", fit.ofv);
    let e = fit.estimate.unwrap();
    for (name, got, want) in [
        ("cl", e.theta["cl"], 10.24893894421),
        ("v", e.theta["v"], 20.35179095587),
        ("a", e.xi["a"], 0.09658277080),
        ("var cl", e.omega_diagonal["cl"], 0.01265549190),
        ("var v", e.omega_diagonal["v"], 0.00636387891),
    ] {
        assert!(
            (got / want - 1.0).abs() < 1e-4,
            "{name}: {got} against {want}"
        );
    }
}

#[test]
fn a_duration_carried_by_every_subject_is_the_same_fit_as_the_typical_value() {
    for (method, evaluate_only) in [("fo", true), ("foce_i", true), ("foce_i", false)] {
        let mut own = infusion_request(Some(2.0), method);
        own.options.evaluate_only = evaluate_only;
        let mut typical = own.clone();
        typical.fixed.insert("dur".to_string(), 2.0);
        for s in typical.subjects.as_mut().unwrap() {
            s.duration = None;
        }
        let (own, typical) = (run(&own).unwrap(), run(&typical).unwrap());
        assert_eq!(own.ofv.to_bits(), typical.ofv.to_bits());
        let (own, mut typical) = (own.estimate, typical.estimate);
        // The answer lists the typical `dur`; nothing else differs.
        if let Some(e) = typical.as_mut() {
            assert_eq!(e.theta.remove("dur"), Some(2.0));
        }
        assert_eq!(own, typical);
    }
}

#[test]
fn a_two_stage_start_and_a_fit_run_with_the_durations_of_the_subjects() {
    let mut request = infusion_request(None, "foce_i");
    request.options.evaluate_only = false;
    request.initial.clear();
    request.omega = None;
    request.error_init = None;
    let theta = run(&request).unwrap().estimate.unwrap().theta;
    // The data were made around the geometric means of 10, 12, 9 and of 18, 23, 21.
    assert!((theta["cl"] / 10.26 - 1.0).abs() < 0.05, "{:?}", theta);
    assert!((theta["v"] / 20.56 - 1.0).abs() < 0.05, "{:?}", theta);
}

#[test]
fn a_duration_that_is_missing_or_not_positive_is_refused() {
    let mut request = infusion_request(None, "fo");
    request.subjects.as_mut().unwrap()[2].duration = None;
    let error = run(&request).unwrap_err();
    assert!(
        error
            .message
            .contains("subject 3 gives no infusion duration"),
        "{}",
        error.message
    );
    request.options.exclude_subjects = vec!["3".to_string()];
    assert!(run(&request).is_ok());
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let mut request = infusion_request(None, "fo");
        request.subjects.as_mut().unwrap()[1].duration = Some(bad);
        let error = run(&request).unwrap_err();
        assert!(
            error.message.contains("the duration of subject 2"),
            "{}",
            error.message
        );
    }
    // The same in a table, where 0 is a bolus as in `caladrius-project`.
    for (dur, says) in [
        (
            "-2",
            "line 4 of the table: the duration `DUR` of subject 2 is -2",
        ),
        ("0", "subject 2 gives no infusion duration"),
    ] {
        let mut request = infusion_request(None, "fo");
        request.subjects = None;
        request.dataset_file = Some("table.csv".to_string());
        request.dataset_text = Some(format!(
            "ID,TIME,DV,AMT,DUR,EVID\n1,0,,100,1,1\n1,1,4,,,0\n2,0,,100,{dur},1\n2,1,3,,,0\n"
        ));
        let message = run(&request).unwrap_err().message;
        assert!(message.contains(says), "{message}");
    }
    let mut request = infusion_request(None, "fo");
    request.subjects = None;
    request.dataset_file = Some("table.csv".to_string());
    request.dataset_text = Some(
        "ID,TIME,DV,AMT,DUR,EVID\n1,0,,100,0,1\n1,1,4,,,0\n2,0,,100,0,1\n2,1,3,,,0\n".to_string(),
    );
    let message = run(&request).unwrap_err().message;
    assert!(message.contains("needs the parameter `dur`"), "{message}");
    request.fixed.insert("dur".to_string(), 2.0);
    assert!(run(&request).is_ok());
    // Nobody gives one: the parameter is asked for.
    let mut request = infusion_request(None, "fo");
    for s in request.subjects.as_mut().unwrap() {
        s.duration = None;
    }
    let message = run(&request).unwrap_err().message;
    assert!(message.contains("needs the parameter `dur`"), "{message}");
    // A zero-order absorption keeps its duration as a parameter.
    let mut request = infusion_request(None, "fo");
    request.model = Some("pk1.oral_0".to_string());
    assert!(
        run(&request)
            .unwrap_err()
            .message
            .contains("needs the parameter `dur`")
    );
}
