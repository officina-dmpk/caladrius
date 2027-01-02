#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: helpers panic on purpose
//! Oracle tests for blocker 1 of the review of T-154 (card T-188), written from `specs/population.md`
//! and the oracle, not from the engine. Rules cited as POP-*; a test that fails stays failing with its
//! numbers and its rule: the engine is fixed in another card.
//!
//! Items: (1) the three covariance kinds against the exact standard errors of `fit_exact/`;
//! (2) RSE, correlation, eigenvalues and condition number recomputed from the printed covariance;
//! (5) `bounds` and a fixed Omega; (4) the statuses; (3) the two-stage start.

use std::fmt;

use caladrius_testkit::{
    AbsoluteTolerance, PopFitCase, PopFitStart, PopModel, PopSubject, Tolerance, load_pop_fit_case,
    load_pop_sealed, load_pop_sealed_replicate,
};
use serde_json::{Value, json};

// ---------------------------------------------------------------- the adapter (same as `oracle_pop.rs`)

#[derive(Debug, Clone)]
struct PopError {
    code: String,
    message: String,
}

impl fmt::Display for PopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

fn population_fit(request: &Value) -> Result<Value, PopError> {
    let input: caladrius_fit::pop::PopRequest =
        serde_json::from_value(request.clone()).map_err(|e| PopError {
            code: "invalid_request".to_owned(),
            message: e.to_string(),
        })?;
    match caladrius_fit::pop::run(&input) {
        Ok(answer) => serde_json::to_value(&answer).map_err(|e| PopError {
            code: "invalid_answer".to_owned(),
            message: e.to_string(),
        }),
        Err(e) => Err(PopError {
            code: e.code.id().to_owned(),
            message: e.message,
        }),
    }
}

// ---------------------------------------------------------------- helpers

fn f(text: &str) -> f64 {
    text.trim()
        .parse::<f64>()
        .unwrap_or_else(|e| panic!("`{text}` is not a number: {e}"))
}

/// A request from a model block and subjects (the vocabulary of `oracle_pop.rs`).
fn request(model: &PopModel, shape: &str, subjects: &[PopSubject]) -> Value {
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
    let mut request = json!({
        "model": model.name,
        "initial": initial,
        "random_effects": model.random_effects,
        "omega": omega,
        "omega_shape": shape,
        "error_model": model.error_model,
        "error_init": error_init,
        "options": { "method": "foce_i", "ofv_convention": "full" },
        "subjects": subjects.iter().map(|s| json!({
            "id": s.id,
            "dose": f(&s.dose),
            "time": s.time.iter().map(|t| f(t)).collect::<Vec<_>>(),
            "y": s.y.iter().map(|t| f(t)).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    });
    if let Some(z) = &model.z_powers {
        request["model_options"] = json!({ "z_powers": z });
    }
    request
}

fn fit_case(name: &str) -> PopFitCase {
    load_pop_fit_case(name).expect("the fit case loads")
}

fn fit_start<'a>(case: &'a PopFitCase, start: &str) -> &'a PopFitStart {
    case.starts
        .iter()
        .find(|s| s.name == start)
        .unwrap_or_else(|| panic!("{}: no start named `{start}`", case.id))
}

fn case_request(case: &PopFitCase, start: &str) -> Value {
    request(
        &fit_start(case, start).model,
        &case.design.omega_shape,
        &case.subjects,
    )
}

fn fit_ok(request: &Value, what: &str) -> Value {
    population_fit(request)
        .unwrap_or_else(|e| panic!("{what}: the engine refuses a valid fit: {e}"))
}

/// Mismatches are collected so that one failing test prints every number.
struct Problems(Vec<String>);

impl Problems {
    fn new() -> Self {
        Problems(Vec::new())
    }
    fn say(&mut self, line: String) {
        self.0.push(line);
    }
    fn finish(self, what: &str) {
        assert!(
            self.0.is_empty(),
            "{what}: {} problem(s)\n  {}",
            self.0.len(),
            self.0.join("\n  ")
        );
    }
}

/// A labelled quantity of a block of the answer (`estimate`, `se`, or `se_by_kind.<kind>`): `theta1`,
/// `xi.a`, `omega_full[i][j]` (POP-API-01 item 13).
fn labelled(block: &Value, label: &str) -> Option<f64> {
    match label {
        "xi.a" => block["xi"]["a"].as_f64(),
        l if l.starts_with("omega_full") => {
            let idx: Vec<usize> = l
                .trim_start_matches("omega_full")
                .split(['[', ']'])
                .filter(|t| !t.is_empty())
                .map(|t| t.parse().expect("an index"))
                .collect();
            block["omega_full"][idx[0]][idx[1]].as_f64()
        }
        other => block[other].as_f64(),
    }
}

// ---------------------------------------------------------------- item 1: the three kinds, exact

const INTERIOR_CASES: [&str; 3] = ["fit_q1_h38", "fit_q2_diag", "fit_q2_block"];
const KINDS: [&str; 3] = ["sandwich", "r", "s"];

/// The oracle's guard, no engine: the exact `r` standard errors in `standard_errors` are the square roots of
/// `2 * rinv_diag` of `tolerance_basis` (the Hessian basis of the same case), so the two stored sets agree.
#[test]
fn the_stored_exact_r_standard_errors_agree_with_the_curvature_basis() {
    for name in INTERIOR_CASES {
        let case = fit_case(name);
        let labels: Vec<&str> = case.standard_errors["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(
            labels,
            case.tolerance_basis
                .parameters
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            "{name}: the two parameter lists"
        );
        for (i, label) in labels.iter().enumerate() {
            let r = case.standard_errors["r"][i].as_f64().unwrap();
            let basis = (2.0 * case.tolerance_basis.rinv_diag[i]).sqrt();
            assert!(
                Tolerance::MODEL_VALUES.accepts(basis, r),
                "{name} {label}: sqrt(2 rinv_diag) = {basis:e} but the stored exact r SE is {r:e}"
            );
        }
    }
}

fn check_se_kinds(name: &str, start: &str) -> [f64; 3] {
    let case = fit_case(name);
    let answer = fit_ok(
        &case_request(&case, start),
        &format!("{name} from `{start}`"),
    );
    let tol = Tolerance::POP_SE;
    let labels: Vec<&str> = case.standard_errors["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mut p = Problems::new();
    let mut worst = [0.0f64; 3];
    for (k, kind) in KINDS.iter().enumerate() {
        let block = &answer["se_by_kind"][*kind];
        for (i, label) in labels.iter().enumerate() {
            let expected = case.standard_errors[*kind][i].as_f64().unwrap();
            match labelled(block, label) {
                None => p.say(format!(
                    "{kind} {label}: the engine has no SE (NC), expected {expected:e}"
                )),
                Some(actual) => {
                    let err = tol.error(actual, expected);
                    worst[k] = worst[k].max(err);
                    if !tol.accepts(actual, expected) {
                        p.say(format!(
                            "{kind} {label}: engine {actual:e}, exact {expected:e}, relative error {err:.3e}, {tol}"
                        ));
                    }
                }
            }
        }
    }
    eprintln!(
        "{name} from `{start}`: worst relative SE error: sandwich {:.3e}, r {:.3e}, s {:.3e}",
        worst[0], worst[1], worst[2]
    );
    p.finish(&format!(
        "{name} from `{start}` (POP-COV-01, exact SEs of the three kinds)"
    ));
    worst
}

macro_rules! se_tests {
    ($($case:ident),* $(,)?) => {
        $(
            mod $case {
                #[test]
                fn se_of_the_three_kinds_from_the_generating_values() {
                    super::check_se_kinds(stringify!($case), "generating_values");
                }
                #[test]
                fn se_of_the_three_kinds_from_a_far_start() {
                    super::check_se_kinds(stringify!($case), "far");
                }
            }
        )*
    };
}

se_tests!(
    fit_q1_h38,
    fit_q2_diag,
    fit_q2_block,
    fit_q1_boundary,
    fit_q2_diag_boundary
);

/// A collapsed variance is held in the covariance (POP-COV-03): it has no standard error in any kind and is not
/// among the labels, the answer names its random effect, and the fit is `converged` with the flag.
#[test]
fn a_collapsed_variance_is_held_and_has_no_standard_error() {
    for (name, effect, label) in [
        ("fit_q1_boundary", "intercept", "omega_full[0][0]"),
        ("fit_q2_diag_boundary", "slope", "omega_full[1][1]"),
    ] {
        for start in ["generating_values", "far"] {
            let case = fit_case(name);
            let answer = fit_ok(&case_request(&case, start), name);
            let block = &answer["covariance"];
            assert_eq!(answer["status"], "converged", "{name}");
            assert_eq!(block["collapsed"], json!([effect]), "{name}: {block}");
            let flags = block["flags"].as_array().unwrap();
            assert!(flags.contains(&json!("omega_collapse")), "{flags:?}");
            assert!(!flags.contains(&json!("omega_singular")), "{flags:?}");
            let labels = block["labels"].as_array().unwrap();
            assert!(
                !labels.contains(&json!(format!("omega[{effect},{effect}]"))),
                "{labels:?}"
            );
            for kind in KINDS {
                let se = &answer["se_by_kind"][kind];
                assert_eq!(labelled(se, label), None, "{name} {kind}");
                assert!(se["omega_sd"][effect].is_null(), "{name} {kind}: {se}");
            }
        }
    }
    // Nothing is held, and nothing is said, at an interior maximum.
    let case = fit_case("fit_q2_diag");
    let answer = fit_ok(&case_request(&case, "far"), "fit_q2_diag");
    assert!(answer["covariance"].get("collapsed").is_none());
}

/// The curvature of a collapsed variance is rounding noise and its sign is chance: it does not decide the status
/// (POP-EST-03). 64 variants (the unit of the data, the start of the variance that collapses) all converge to the
/// exact maximum; when the sign decided, 94 of 240 variants of the diagonal case and 19 of the block were `singular`.
#[test]
fn the_rounding_of_a_collapsed_variance_does_not_make_a_fit_singular() {
    let mut p = Problems::new();
    for name in ["fit_q2_diag_boundary", "fit_q2_block_boundary"] {
        let case = fit_case(name);
        let n_obs: usize = case.subjects.iter().map(|s| s.y.len()).sum();
        for unit in [1.0, 0.37, 7.3, 12.7] {
            for step in 0..8 {
                let ratio = caladrius_math::pow(10.0, 0.5 * f64::from(step) - 0.5);
                let mut request = case_request(&case, "generating_values");
                let scale = |x: &mut Value, by: f64| *x = json!(x.as_f64().unwrap() * by);
                for subject in request["subjects"].as_array_mut().unwrap() {
                    for y in subject["y"].as_array_mut().unwrap() {
                        scale(y, unit);
                    }
                }
                for x in request["initial"].as_object_mut().unwrap().values_mut() {
                    scale(x, unit);
                }
                scale(&mut request["omega"][0][0], unit * unit);
                scale(&mut request["omega"][1][1], unit * unit * ratio);
                scale(&mut request["error_init"][0], unit);
                let answer = fit_ok(&request, name);
                let ofv = answer["ofv"].as_f64().unwrap()
                    - 2.0 * n_obs as f64 * caladrius_math::log(unit);
                let excess = (ofv - f(&case.expected.ofv_full)).abs();
                let held = &answer["covariance"]["collapsed"];
                if answer["status"] != "converged"
                    || excess > AbsoluteTolerance::POP_OFV.abs
                    || held != &json!(["slope"])
                {
                    p.say(format!(
                        "{name}, unit {unit}, start x {ratio:e}: {}, held {held}, OFV off by {excess:e}",
                        answer["status"]
                    ));
                }
            }
        }
    }
    p.finish("collapsed variance, status");
}

/// The rank-one maximum of a block Omega: the second effect adds nothing to the first (`omega_singular`), and the
/// standard errors are those of `Omega = l l'`. The values are printed by `oracle/scripts/pop_rank_one_se.R`.
#[test]
fn a_rank_one_block_has_the_standard_errors_of_an_independent_program() {
    let labels = [
        "theta1",
        "theta2",
        "omega_full[0][0]",
        "omega_full[1][0]",
        "omega_full[1][1]",
        "xi.a",
    ];
    let expected = [
        (
            "sandwich",
            [
                0.686813722014,
                0.0455637350756,
                2.15171338177,
                0.0755451989570,
                0.00232029056000,
                0.0838420763511,
            ],
        ),
        (
            "r",
            [
                0.689690020711,
                0.0490892876850,
                2.32613793834,
                0.1231757145730,
                0.00395040024501,
                0.1003057717297,
            ],
        ),
        (
            "s",
            [
                1.127211610965,
                0.0597432733641,
                3.34377273046,
                0.3382903296356,
                0.01123104438728,
                0.1351746414795,
            ],
        ),
    ];
    let case = fit_case("fit_q2_block_boundary");
    let mut p = Problems::new();
    for start in ["generating_values", "far"] {
        let answer = fit_ok(&case_request(&case, start), start);
        let block = &answer["covariance"];
        assert_eq!(answer["status"], "converged");
        assert_eq!(block["collapsed"], json!(["slope"]), "{block}");
        assert_eq!(block["flags"], json!(["omega_singular"]), "{block}");
        for (kind, values) in &expected {
            let se = &answer["se_by_kind"][*kind];
            for (label, value) in labels.iter().zip(values) {
                let actual = labelled(se, label).unwrap_or(f64::NAN);
                let error = Tolerance::POP_SE.error(actual, *value);
                eprintln!("{start} {kind} {label}: relative error {error:.2e}");
                if !Tolerance::POP_SE.accepts(actual, *value) {
                    p.say(format!(
                        "{start} {kind} {label}: engine {actual:e}, expected {value:e}, relative error {error:.2e}"
                    ));
                }
            }
            // A correlation at -1 because Omega is singular is held, not estimated.
            assert!(se["omega_correlation"][1][0].is_null(), "{kind}: {se}");
        }
    }
    p.finish("rank-one block");
}

/// The request of a case with the starting standard deviation of the random effects `which` multiplied by `by`.
fn from_sd(case: &PopFitCase, which: &[usize], by: f64) -> Value {
    let mut request = case_request(case, "generating_values");
    let n = request["omega"].as_array().unwrap().len();
    let factor = |k: usize| if which.contains(&k) { by } else { 1.0 };
    for i in 0..n {
        for j in 0..n {
            let x = request["omega"][i][j].as_f64().unwrap();
            request["omega"][i][j] = json!(x * factor(i) * factor(j));
        }
    }
    request
}

/// Evaluates `items` in parallel across available hardware threads using dynamic work-stealing,
/// returning results in the exact input order for deterministic diagnostics.
fn map_parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let n = items.len();
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(n);
    if threads <= 1 {
        return items.iter().map(work).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut chunks: Vec<Vec<(usize, R)>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut local = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(item) = items.get(i) else {
                            break;
                        };
                        local.push((i, work(item)));
                    }
                    local
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    });
    let mut combined: Vec<(usize, R)> = Vec::with_capacity(n);
    for chunk in &mut chunks {
        combined.append(chunk);
    }
    combined.sort_unstable_by_key(|(i, _)| *i);
    combined.into_iter().map(|(_, r)| r).collect()
}

/// From a start far too large the first step can overshoot to a variance of 1e-200, where the OFV is flat in its
/// log and tens of units above the optimum: that is never `converged` (POP-EST-03).
#[test]
fn a_far_start_is_never_converged_above_the_optimum() {
    let mut jobs: Vec<(&str, &[usize], f64, f64, Value)> = Vec::new();
    for (name, which) in [
        ("fit_q1_h38", &[0][..]),
        ("fit_q2_diag", &[0]),
        ("fit_q2_diag", &[1]),
        ("fit_q2_diag", &[0, 1]),
        ("fit_q2_block", &[0]),
        ("fit_q2_block", &[0, 1]),
        ("fit_q2_diag_boundary", &[0, 1]),
        ("fit_q2_block_boundary", &[0, 1]),
    ] {
        let case = fit_case(name);
        let optimum = f(&case.expected.ofv_full);
        for step in 0..20 {
            let by = caladrius_math::pow(10.0, 2.0 + 0.15 * f64::from(step));
            jobs.push((name, which, by, optimum, from_sd(&case, which, by)));
        }
    }
    let answers = map_parallel(&jobs, |(name, _, _, _, request)| fit_ok(request, name));
    let mut p = Problems::new();
    let mut converged = 0;
    for ((name, which, by, optimum, _), answer) in jobs.into_iter().zip(answers) {
        let excess = answer["ofv"].as_f64().unwrap() - optimum;
        if answer["status"] == "converged" {
            converged += 1;
            if excess > AbsoluteTolerance::POP_OFV.abs {
                p.say(format!(
                    "{name} {which:?} x {by:.0}: OFV {excess:.3e} above the optimum, Omega {}",
                    answer["estimate"]["omega_full"]
                ));
            }
        }
    }
    p.finish("far starts");
    assert!(converged >= 115, "{converged} of 160 converged");
}

/// A fit that overshot to a variance of 0 is taken back up (POP-EST-03): from starting standard deviations 100 to
/// 500 times too large (the slope of the diagonal case) and 100 to 10 000 times (the intercept of the block), every
/// fit reaches the exact optimum. Before, 24 of 29 such starts of the first did not converge.
#[test]
fn a_fit_that_overshot_to_a_variance_of_0_comes_back_to_the_optimum() {
    let mut p = Problems::new();
    for (name, which, last) in [("fit_q2_diag", &[1][..], 2.7), ("fit_q2_block", &[0], 4.0)] {
        let case = fit_case(name);
        for step in 0..15 {
            let exponent = 2.0 + (last - 2.0) * f64::from(step) / 14.0;
            let by = caladrius_math::pow(10.0, exponent);
            let answer = fit_ok(&from_sd(&case, which, by), name);
            let excess = answer["ofv"].as_f64().unwrap() - f(&case.expected.ofv_full);
            if answer["status"] != "converged" || excess.abs() > AbsoluteTolerance::POP_OFV.abs {
                p.say(format!(
                    "{name} {which:?} x {by:.0}: {}, OFV {excess:.3e} above the optimum",
                    answer["status"]
                ));
            }
        }
    }
    p.finish("back from a variance of 0");
}

/// In a block, a variance that overshot to 0 leaves the entries of L under it with any sign: raised with the wrong
/// one the fit looks no better, and it was called `converged` tens of units above the optimum. The effects in the
/// order (slope, intercept) for the exact case, and three effects with the optimum of an independent program.
#[test]
fn a_block_that_overshot_with_the_wrong_sign_is_not_converged_above_the_optimum() {
    let mut jobs: Vec<(String, Value, f64)> = Vec::new();
    let case = fit_case("fit_q2_block");
    let optimum = f(&case.expected.ofv_full);
    for which in [&[0][..], &[1], &[0, 1]] {
        for step in 0..12 {
            let by = caladrius_math::pow(10.0, 1.0 + 0.25 * f64::from(step));
            let mut request = from_sd(&case, which, by);
            let omega = request["omega"].clone();
            request["omega"] = json!([[omega[1][1], omega[1][0]], [omega[0][1], omega[0][0]]]);
            let effects = request["random_effects"].clone();
            request["random_effects"] = json!([effects[1], effects[0]]);
            request["model_options"] = json!({ "z_powers": [1, 0] });
            jobs.push((
                format!("fit_q2_block reversed {which:?} x {by:.0}"),
                request,
                optimum,
            ));
        }
    }
    let oracle: Value = serde_json::from_str(include_str!(
        "../../../oracle/expected/pop/rank_deficient_block.json"
    ))
    .unwrap();
    let optimum = oracle["rank_one"]["ofv"].as_f64().unwrap();
    for order in [[0usize, 1, 2], [2, 1, 0]] {
        for step in 0..9 {
            let by = caladrius_math::pow(10.0, 0.5 * f64::from(step));
            let variance = |k: usize| [4.0, 0.04, 0.0004][k] * by * by;
            let omega: Vec<Vec<f64>> = (0..3)
                .map(|i| {
                    (0..3)
                        .map(|j| if i == j { variance(order[i]) } else { 0.0 })
                        .collect()
                })
                .collect();
            let request = rank_deficient_request(&oracle, "rank_one", &order, &omega);
            jobs.push((format!("rank one {order:?} x {by:.0}"), request, optimum));
        }
    }
    let answers = map_parallel(&jobs, |(what, request, _)| fit_ok(request, what));
    let mut p = Problems::new();
    let mut converged = 0;
    for ((what, _, ofv), answer) in jobs.into_iter().zip(answers) {
        let excess = answer["ofv"].as_f64().unwrap() - ofv;
        if answer["status"] == "converged" {
            converged += 1;
            if excess > AbsoluteTolerance::POP_OFV.abs {
                p.say(format!("{what}: OFV {excess:.3e} above the optimum"));
            }
        }
        // A step that takes a variance back up has no nu, and every row lowers the OFV.
        let trace = answer["trace"].as_array().unwrap();
        for pair in trace.windows(2) {
            let (a, b) = (
                pair[0]["ofv"].as_f64().unwrap(),
                pair[1]["ofv"].as_f64().unwrap(),
            );
            assert!(b < a, "{what}: the OFV goes from {a} to {b}");
        }
    }
    p.finish("block, wrong sign");
    assert!(converged >= 38, "{converged} of 54 converged");
}

/// Where the correlation left by an overshoot hides the better point whatever its sign, the direction of growth is
/// read on Omega itself (POP-EST-03). Without it, fits of these data were `converged` 16 and 0.3 units too high. The
/// optima are those of `oracle/scripts/pop_block_ofv.R`.
#[test]
fn a_block_is_converged_only_where_no_larger_omega_is_better() {
    let oracle: Value = serde_json::from_str(include_str!(
        "../../../oracle/expected/pop/block_far_start.json"
    ))
    .unwrap();
    let sd = [2.0, 0.3, 0.05];
    let mut jobs: Vec<(&str, &[usize], f64, f64, Value)> = Vec::new();
    for (name, order, which) in [
        ("two", &[1usize, 0][..], 0),
        ("two", &[0, 1], 1),
        ("three", &[0, 1, 2], 1),
        ("three", &[2, 1, 0], 1),
    ] {
        let optimum = oracle[name]["ofv"].as_f64().unwrap();
        for step in 0..9 {
            let by = caladrius_math::pow(10.0, 0.5 * f64::from(step));
            let q = order.len();
            let start = |i: usize| sd[order[i]] * if i == which { by } else { 1.0 };
            let omega: Vec<Vec<f64>> = (0..q)
                .map(|i| {
                    (0..q)
                        .map(|j| if i == j { start(i) * start(i) } else { 0.0 })
                        .collect()
                })
                .collect();
            jobs.push((
                name,
                order,
                by,
                optimum,
                rank_deficient_request(&oracle, name, order, &omega),
            ));
        }
    }
    let answers = map_parallel(&jobs, |(name, _, _, _, request)| fit_ok(request, name));
    let mut p = Problems::new();
    let mut converged = 0;
    for ((name, order, by, optimum, _), answer) in jobs.into_iter().zip(answers) {
        let excess = answer["ofv"].as_f64().unwrap() - optimum;
        if answer["status"] == "converged" {
            converged += 1;
            if excess.abs() > AbsoluteTolerance::POP_OFV.abs {
                p.say(format!(
                    "{name} {order:?} x {by:.0}: OFV {excess:.3e} above the optimum"
                ));
            }
        }
    }
    p.finish("block, larger Omega");
    assert!(converged >= 20, "{converged} of 36 converged");
}

/// The request of `block_far_start.json` with only the times `keep` of each subject.
fn at_times(mut request: Value, keep: &[usize]) -> Value {
    for s in request["subjects"].as_array_mut().unwrap() {
        for key in ["time", "y"] {
            s[key] = keep.iter().map(|&k| s[key][k].clone()).collect();
        }
    }
    request
}

/// A valley of equal OFV is `singular` (POP-EST-03). With two times per subject the data give three moments of the
/// covariance of y, and a block Omega of two effects with sigma^2 has four parameters; the same count holds for three
/// effects and three times (6 against 7), and for an effect entered twice, block or diagonal, whatever the times. With
/// one more time the parameters are determined, and the same fits must be `converged`.
#[test]
fn a_valley_of_equal_ofv_is_singular_and_one_more_time_is_converged() {
    let oracle: Value = serde_json::from_str(include_str!(
        "../../../oracle/expected/pop/block_far_start.json"
    ))
    .unwrap();
    let sd = [2.0, 0.3, 0.05];
    let all: &[usize] = &[0, 1, 2, 3, 4, 5];
    let mut p = Problems::new();
    let (mut flat, mut determined) = (0, 0);
    for (name, powers, shape, times, is_flat) in [
        ("two", &[0usize, 1][..], "block", &[1usize, 4][..], true),
        ("two", &[0, 1], "block", &[1, 3, 5], false),
        ("three", &[0, 1, 2], "block", &[1, 3, 5], true),
        ("three", &[0, 1, 2], "block", &[1, 2, 3, 5], false),
        ("two", &[0, 0], "block", all, true),
        ("two", &[0, 0], "diagonal", all, true),
        ("two", &[0, 1], "diagonal", all, false),
    ] {
        for by in [0.3, 1.0, 1.7] {
            let omega: Vec<Vec<f64>> = (0..powers.len())
                .map(|i| {
                    let mut row = vec![0.0; powers.len()];
                    let start = sd[powers[i]] * by * (1.0 + 0.2 * i as f64);
                    row[i] = start * start;
                    row
                })
                .collect();
            let mut request =
                at_times(rank_deficient_request(&oracle, name, powers, &omega), times);
            request["omega_shape"] = json!(shape);
            request["random_effects"] = (0..powers.len()).map(|i| json!(format!("e{i}"))).collect();
            let answer = fit_ok(&request, name);
            let status = answer["status"].as_str().unwrap();
            let what = format!(
                "{name} {powers:?} {shape} {} times x {by}: {status}",
                times.len()
            );
            if is_flat {
                flat += usize::from(status == "singular");
                if status == "converged" || !answer["covariance"]["r"]["matrix"].is_null() {
                    p.say(what);
                }
            } else {
                determined += usize::from(status == "converged");
                if status == "singular" {
                    p.say(what);
                }
            }
        }
    }
    p.finish("valley of equal OFV");
    assert!(
        flat >= 9 && determined >= 8,
        "{flat} of 12 singular, {determined} of 9 converged"
    );
}

/// A slope at times far from 0 is almost confounded with the intercept, but the data determine it: the optimum is
/// one point, whose OFV does not depend on the origin of the times, and is not a valley (POP-EST-03).
#[test]
fn a_far_origin_of_the_times_is_not_a_valley() {
    let case = fit_case("fit_q1_h38");
    let mut p = Problems::new();
    let mut converged = 0;
    for origin in [0.0, 1e3, 1e4, 3e4, 4.5e4] {
        for by in [0.3, 1.0, 2.0] {
            let mut request = case_request(&case, "generating_values");
            scale_all(&mut request["omega"], by);
            for s in request["subjects"].as_array_mut().unwrap() {
                for t in s["time"].as_array_mut().unwrap() {
                    *t = json!(t.as_f64().unwrap() + origin);
                }
            }
            let slope = request["initial"]["theta2"].as_f64().unwrap();
            let intercept = request["initial"]["theta1"].as_f64().unwrap();
            request["initial"]["theta1"] = json!(intercept - slope * origin);
            let answer = fit_ok(&request, "times moved");
            let status = answer["status"].as_str().unwrap().to_owned();
            converged += usize::from(status == "converged");
            if status == "singular" {
                p.say(format!("origin {origin}, variance x {by}: {status}"));
            }
        }
    }
    p.finish("far origin of the times");
    assert!(converged >= 12, "{converged} of 15 converged");
}

/// A start of Omega near 0 looks like a variance at 0. When the test of a valley finds a lower OFV, the fit goes on
/// from there: it is neither `singular` nor `converged` above the optimum (POP-EST-03).
#[test]
fn a_start_of_omega_near_0_goes_on_to_the_optimum() {
    let mut p = Problems::new();
    let mut converged = 0;
    for name in ["fit_q1_h38", "fit_q2_diag"] {
        let case = fit_case(name);
        let optimum = f(&case.expected.ofv_full);
        for step in 0..13 {
            let mut request = case_request(&case, "generating_values");
            scale_all(
                &mut request["omega"],
                caladrius_math::pow(10.0, -f64::from(step)),
            );
            let answer = fit_ok(&request, name);
            let status = answer["status"].as_str().unwrap().to_owned();
            let excess = answer["ofv"].as_f64().unwrap() - optimum;
            converged += usize::from(status == "converged");
            if status == "singular"
                || (status == "converged" && excess.abs() > AbsoluteTolerance::POP_OFV.abs)
            {
                p.say(format!(
                    "{name} variances x 1e-{step}: {status}, OFV {excess:.3e} above"
                ));
            }
        }
    }
    // A PK model, against its fit from the ordinary start.
    let mut request = sealed_user_start();
    request["options"]["method"] = json!("foce");
    let best = fit_ok(&request, "sealed")["ofv"].as_f64().unwrap();
    scale_all(&mut request["omega"], 1e-12);
    let answer = fit_ok(&request, "sealed, Omega x 1e-12");
    let excess = answer["ofv"].as_f64().unwrap() - best;
    if answer["status"] != "converged" || excess.abs() > AbsoluteTolerance::POP_OFV.abs {
        p.say(format!(
            "sealed: {}, OFV {excess:.3e} above",
            answer["status"]
        ));
    }
    p.finish("start of Omega near 0");
    assert!(converged >= 20, "{converged} of 26 converged");
}

/// A variance that goes to 0 is an optimum, not a valley, although its logarithm no longer changes the OFV: from
/// starts so small that it is not a collapse (POP-EST-04) the fit stays `converged` (POP-EST-03).
#[test]
fn a_variance_near_0_is_not_a_valley() {
    let mut p = Problems::new();
    let mut converged = 0;
    for name in ["fit_q1_boundary", "fit_q2_diag_boundary"] {
        let case = fit_case(name);
        for step in 0..16 {
            let mut request = case_request(&case, "generating_values");
            scale_all(
                &mut request["omega"],
                caladrius_math::pow(10.0, -0.5 * f64::from(step)),
            );
            let answer = fit_ok(&request, name);
            let status = answer["status"].as_str().unwrap().to_owned();
            converged += usize::from(status == "converged");
            if status == "singular" {
                p.say(format!(
                    "{name} variances x 1e-{}: {status}",
                    0.5 * f64::from(step)
                ));
            }
        }
    }
    p.finish("variance near 0");
    assert!(converged == 32, "{converged} of 32 converged");
}

/// The fit of a data set of `rank_deficient_block.json` with the random effects in `order`.
fn rank_deficient_request(
    oracle: &Value,
    name: &str,
    order: &[usize],
    omega: &[Vec<f64>],
) -> Value {
    let subjects: Vec<Value> = oracle[name]["y"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(i, y)| json!({ "id": format!("S{i}"), "dose": 1.0, "time": oracle["time"], "y": y }))
        .collect();
    json!({
        "model": "identity_linear", "initial": { "theta1": 10.0, "theta2": -0.8 },
        "random_effects": order.iter().map(|k| format!("t{k}")).collect::<Vec<_>>(),
        "omega": omega, "omega_shape": "block", "error_model": "additive", "error_init": [1.0],
        "options": { "method": "foce_i", "ofv_convention": "full" },
        "model_options": { "z_powers": order }, "subjects": subjects,
    })
}

/// A variance under the ratio of its start is not at 0 when the start was far too large: it keeps its exact
/// standard errors, and nothing is said of a collapse (POP-COV-03).
#[test]
fn an_estimable_variance_far_under_its_start_keeps_its_standard_errors() {
    let mut p = Problems::new();
    let mut checked = 0;
    for (name, which) in [
        ("fit_q1_h38", &[0][..]),
        ("fit_q2_diag", &[1]),
        ("fit_q2_block", &[0]),
        ("fit_q2_block", &[1]),
    ] {
        let case = fit_case(name);
        for by in [100.0, 178.0, 316.0, 1000.0, 10_000.0] {
            let answer = fit_ok(&from_sd(&case, which, by), name);
            if answer["status"] != "converged" {
                continue;
            }
            checked += 1;
            let block = &answer["covariance"];
            if block.get("collapsed").is_some() || block["flags"].to_string().contains("omega_") {
                p.say(format!("{name} {which:?} x {by}: {}", block["flags"]));
            }
            let labels = case.standard_errors["parameters"].as_array().unwrap();
            for kind in KINDS {
                for (i, label) in labels.iter().enumerate() {
                    let expected = case.standard_errors[kind][i].as_f64().unwrap();
                    let label = label.as_str().unwrap();
                    let actual = labelled(&answer["se_by_kind"][kind], label).unwrap_or(f64::NAN);
                    if !Tolerance::POP_SE.accepts(actual, expected) {
                        p.say(format!(
                            "{name} {which:?} x {by} {kind} {label}: engine {actual:e}, exact {expected:e}"
                        ));
                    }
                }
            }
        }
    }
    p.finish("estimable variance, far start");
    assert!(checked >= 10, "{checked} of 20 fits converged");
}

/// A block that has lost two ranks, or all of them: the standard errors do not depend on the order of the random
/// effects and are those of an independent program (`oracle/scripts/pop_rank_one_se.R`).
#[test]
fn a_block_that_lost_several_ranks_has_the_same_standard_errors_in_every_order() {
    let oracle: Value = serde_json::from_str(include_str!(
        "../../../oracle/expected/pop/rank_deficient_block.json"
    ))
    .unwrap();
    let start = [4.0, 0.04, 0.0004];
    let mut p = Problems::new();
    for (name, orders) in [
        (
            "rank_one",
            &[&[0, 1, 2][..], &[2, 1, 0], &[1, 0, 2], &[2, 0, 1]][..],
        ),
        ("zero", &[&[0, 1], &[1, 0]]),
    ] {
        let reference = &oracle[name];
        let expected = |kind: &str, label: &str| {
            let names = reference["parameters"].as_array().unwrap();
            let i = names.iter().position(|n| n == label).unwrap();
            reference[kind][i].as_f64().unwrap()
        };
        for order in orders {
            let q = order.len();
            let omega: Vec<Vec<f64>> = (0..q)
                .map(|i| {
                    (0..q)
                        .map(|j| if i == j { start[order[i]] } else { 0.0 })
                        .collect()
                })
                .collect();
            let answer = fit_ok(&rank_deficient_request(&oracle, name, order, &omega), name);
            let what = format!("{name} {order:?}");
            let block = &answer["covariance"];
            let lost = if name == "zero" { q } else { q - 1 };
            if answer["status"] != "converged"
                || block["collapsed"].as_array().map(Vec::len) != Some(lost)
                || !block["flags"].to_string().contains("omega_singular")
            {
                p.say(format!(
                    "{what}: {}, {}, {}",
                    answer["status"], block["flags"], block["collapsed"]
                ));
                continue;
            }
            let ofv = answer["ofv"].as_f64().unwrap() - reference["ofv"].as_f64().unwrap();
            if ofv.abs() > AbsoluteTolerance::POP_OFV.abs {
                p.say(format!("{what}: OFV off by {ofv:e}"));
            }
            assert!(
                !block["correlation"].to_string().contains("null"),
                "{block}"
            );
            assert!(
                !block["eigenvalues"].to_string().contains("null"),
                "{block}"
            );
            for kind in KINDS {
                let se = &answer["se_by_kind"][kind];
                let mut check = |label: &str, actual: &Value| {
                    let (actual, expected) =
                        (actual.as_f64().unwrap_or(f64::NAN), expected(kind, label));
                    if !Tolerance::POP_SE.accepts(actual, expected) {
                        p.say(format!(
                            "{what} {kind} {label}: engine {actual:e}, expected {expected:e}"
                        ));
                    }
                };
                check("theta1", &se["theta1"]);
                check("theta2", &se["theta2"]);
                check("sigma", &se["xi"]["a"]);
                for i in 0..q {
                    for j in 0..=i {
                        let actual = &se["omega_full"][i][j];
                        assert!(name != "zero" || actual.is_null(), "{what} {kind}: {se}");
                        // `r` and `sandwich` of Omega hold the step error of R (wiki/open.md).
                        if name == "rank_one" && kind == "s" {
                            let (a, b) = (order[i].max(order[j]), order[i].min(order[j]));
                            check(&format!("omega[{a},{b}]"), actual);
                        }
                    }
                }
            }
        }
    }
    p.finish("rank-deficient block");
}

// ---------------------------------------------------------------- item 1b: the printed kind (POP-COV-01)

fn with_covariance_kind(mut request: Value, kind: &str) -> Value {
    request["options"]["covariance"] = json!(kind);
    request
}

/// `options.covariance` picks only the kind that is printed: `se` is `se_by_kind[kind]`, `covariance.printed` names
/// it, and the three kinds are returned whatever the option is (POP-COV-01).
#[test]
fn the_option_covariance_picks_the_printed_kind_and_the_three_are_always_returned() {
    let case = fit_case("fit_q2_diag");
    let base = case_request(&case, "generating_values");
    let default = fit_ok(&base, "default printed kind");
    assert_eq!(
        default["covariance"]["printed"].as_str(),
        Some("sandwich"),
        "POP-COV-01: the sandwich is printed by default"
    );
    let mut p = Problems::new();
    for kind in KINDS {
        let answer = fit_ok(&with_covariance_kind(base.clone(), kind), kind);
        if answer["covariance"]["printed"].as_str() != Some(kind) {
            p.say(format!(
                "covariance = {kind}: `covariance.printed` is {}",
                answer["covariance"]["printed"]
            ));
        }
        if answer["se"] != answer["se_by_kind"][kind] {
            p.say(format!(
                "covariance = {kind}: `se` is not `se_by_kind.{kind}`: {} against {}",
                answer["se"], answer["se_by_kind"][kind]
            ));
        }
        for other in KINDS {
            if answer["se_by_kind"][other].is_null()
                || answer["covariance"][other]["matrix"].is_null()
            {
                p.say(format!(
                    "covariance = {kind}: the kind `{other}` is not returned"
                ));
            }
            if default["se_by_kind"][other] != answer["se_by_kind"][other] {
                p.say(format!(
                    "covariance = {kind}: `se_by_kind.{other}` changes with the printed kind"
                ));
            }
        }
    }
    let mut bad = base.clone();
    bad["options"]["covariance"] = json!("banana");
    match population_fit(&bad) {
        Err(e) if e.code == "invalid_option" => {}
        other => p.say(format!(
            "covariance = banana: POP-COV-01 says `invalid_option`, got {other:?}"
        )),
    }
    p.finish("printed kind (POP-COV-01)");
}

// ---------------------------------------------------------------- item 2: derived statistics (POP-COV-04)

/// Eigenvalues of a symmetric matrix by cyclic Jacobi rotations (independent of the engine), decreasing.
#[allow(clippy::needless_range_loop)] // index arithmetic of a rotation reads better with indices
fn jacobi_eigenvalues(a: &[Vec<f64>]) -> Vec<f64> {
    let n = a.len();
    let mut m: Vec<Vec<f64>> = a.to_vec();
    for _ in 0..100 {
        let off: f64 = (0..n)
            .flat_map(|i| (0..n).filter(move |&j| j != i).map(move |j| (i, j)))
            .map(|(i, j)| m[i][j] * m[i][j])
            .sum();
        if off == 0.0 {
            break;
        }
        for p in 0..n {
            for q in (p + 1)..n {
                if m[p][q] == 0.0 {
                    continue;
                }
                let theta = (m[q][q] - m[p][p]) / (2.0 * m[p][q]);
                let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for k in 0..n {
                    let (kp, kq) = (m[k][p], m[k][q]);
                    m[k][p] = c * kp - s * kq;
                    m[k][q] = s * kp + c * kq;
                }
                for k in 0..n {
                    let (pk, qk) = (m[p][k], m[q][k]);
                    m[p][k] = c * pk - s * qk;
                    m[q][k] = s * pk + c * qk;
                }
            }
        }
    }
    let mut ev: Vec<f64> = (0..n).map(|i| m[i][i]).collect();
    ev.sort_by(|x, y| y.partial_cmp(x).unwrap());
    ev
}

fn matrix_of(v: &Value) -> Vec<Vec<f64>> {
    v.as_array()
        .unwrap_or_else(|| panic!("a matrix is expected, got {v}"))
        .iter()
        .map(|r| {
            r.as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_f64().unwrap())
                .collect()
        })
        .collect()
}

/// The (row, column) of an Omega label `omega[a,b]` in the order of `random_effects`.
fn omega_position(answer: &Value, label: &str) -> Option<(usize, usize)> {
    let inner = label.strip_prefix("omega[")?;
    let names: Vec<&str> = inner.trim_end_matches(']').split(',').collect();
    let re: Vec<&str> = answer["random_effects"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    Some((
        re.iter().position(|r| *r == names[0])?,
        re.iter().position(|r| *r == names[1])?,
    ))
}

/// A quantity of `estimate`, `se` or one `se_by_kind` block, by the covariance label (`theta1`, `omega[a,b]`,
/// `xi.a`).
fn by_label(block: &Value, answer: &Value, label: &str) -> Option<f64> {
    if let Some((i, j)) = omega_position(answer, label) {
        block["omega_full"][i][j].as_f64()
    } else if label == "xi.a" {
        block["xi"]["a"].as_f64()
    } else {
        block[label].as_f64()
    }
}

/// RSE, correlation, eigenvalues and condition number are those of the printed kind (POP-COV-04), recomputed here
/// from the printed matrix: SE_j = sqrt(C_jj); RSE_j = 100 SE_j / |estimate_j|; Corr = C_jk / (SE_j SE_k); the
/// eigenvalues of the correlation matrix, decreasing, and kappa = largest / smallest (FIT-OUT-05).
fn check_derived(name: &str, kind: &str) {
    let case = fit_case(name);
    let request = with_covariance_kind(case_request(&case, "generating_values"), kind);
    let answer = fit_ok(&request, &format!("{name} printing `{kind}`"));
    let cov = &answer["covariance"];
    let labels: Vec<String> = cov["labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap().to_owned())
        .collect();
    let c = matrix_of(&cov[kind]["matrix"]);
    let p = labels.len();
    let tol = Tolerance::FIT_PARAMETERS_SMALL_CASE;
    let mut probs = Problems::new();
    let se: Vec<f64> = (0..p).map(|j| c[j][j].sqrt()).collect();
    for (j, label) in labels.iter().enumerate() {
        match by_label(&answer["se"], &answer, label) {
            Some(v) if tol.accepts(v, se[j]) => {}
            other => probs.say(format!(
                "se {label}: sqrt(C_jj) = {:e}, the answer's `se` has {other:?}",
                se[j]
            )),
        }
    }
    for (j, label) in labels.iter().enumerate() {
        let estimate = by_label(&answer["estimate"], &answer, label).unwrap();
        let expected = 100.0 * se[j] / estimate.abs();
        match cov["rse"][label.as_str()].as_f64() {
            Some(v) if tol.accepts(v, expected) => {}
            other => probs.say(format!(
                "rse {label}: 100 SE/|estimate| = {expected:e}, the answer has {other:?}"
            )),
        }
    }
    let corr: Vec<Vec<f64>> = (0..p)
        .map(|j| (0..p).map(|k| c[j][k] / (se[j] * se[k])).collect())
        .collect();
    let engine_corr = matrix_of(&cov["correlation"]);
    for j in 0..p {
        for k in 0..p {
            let (a, e) = (engine_corr[j][k], corr[j][k]);
            if !tol.accepts(a, e) {
                probs.say(format!(
                    "correlation [{}][{}]: recomputed {e:e}, the answer has {a:e}",
                    labels[j], labels[k]
                ));
            }
        }
    }
    let ev = jacobi_eigenvalues(&corr);
    let engine_ev: Vec<f64> = cov["eigenvalues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_f64().unwrap())
        .collect();
    if engine_ev.len() != ev.len() {
        probs.say(format!(
            "eigenvalues: {} expected, {} returned",
            ev.len(),
            engine_ev.len()
        ));
    } else {
        for (i, (a, e)) in engine_ev.iter().zip(&ev).enumerate() {
            if !tol.accepts(*a, *e) {
                probs.say(format!(
                    "eigenvalue {}: recomputed {e:e}, the answer has {a:e}",
                    i + 1
                ));
            }
        }
    }
    let kappa = ev[0] / ev[p - 1];
    match cov["condition_number"].as_f64() {
        Some(v) if tol.accepts(v, kappa) => {}
        other => probs.say(format!(
            "condition number: largest/smallest eigenvalue of the correlation matrix = {kappa:e}, the answer has {other:?}"
        )),
    }
    probs.finish(&format!(
        "{name}, printed kind `{kind}` (POP-COV-04, FIT-OUT-05)"
    ));
}

macro_rules! derived_tests {
    ($($case:ident),* $(,)?) => {
        $(
            mod $case {
                #[test]
                fn derived_statistics_of_the_sandwich() { super::super::check_derived(stringify!($case), "sandwich"); }
                #[test]
                fn derived_statistics_of_r() { super::super::check_derived(stringify!($case), "r"); }
                #[test]
                fn derived_statistics_of_s() { super::super::check_derived(stringify!($case), "s"); }
            }
        )*
    };
}

mod derived {
    derived_tests!(fit_q1_h38, fit_q2_diag, fit_q2_block);
}

/// The fit of `fit_q2_block` with its sandwich covariance and the positions of the three Omega elements in it.
fn block_fit() -> (Value, Vec<Vec<f64>>, [usize; 3], [f64; 3]) {
    let case = fit_case("fit_q2_block");
    let answer = fit_ok(&case_request(&case, "generating_values"), "fit_q2_block");
    let labels: Vec<String> = answer["covariance"]["labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap().to_owned())
        .collect();
    let c = matrix_of(&answer["covariance"]["sandwich"]["matrix"]);
    let ix = |l: &str| labels.iter().position(|x| x == l).unwrap();
    let idx = [
        ix("omega[intercept,intercept]"),
        ix("omega[slope,intercept]"),
        ix("omega[slope,slope]"),
    ];
    let v = [
        answer["estimate"]["omega_full"][0][0].as_f64().unwrap(),
        answer["estimate"]["omega_full"][1][0].as_f64().unwrap(),
        answer["estimate"]["omega_full"][1][1].as_f64().unwrap(),
    ];
    (answer, c, idx, v)
}

/// The standard deviation of a random effect has the delta-method SE of the variance divided by 2 sd (POP-COV-04:
/// "derived values with their own delta-method standard errors").
#[test]
fn the_standard_error_of_an_omega_standard_deviation_follows_the_delta_method() {
    let (answer, c, idx, v) = block_fit();
    let tol = Tolerance::FIT_PARAMETERS_SMALL_CASE;
    let mut p = Problems::new();
    for (name, i, var) in [("intercept", idx[0], v[0]), ("slope", idx[2], v[2])] {
        let expected = c[i][i].sqrt() / (2.0 * var.sqrt());
        match answer["se"]["omega_sd"][name].as_f64() {
            Some(a) if tol.accepts(a, expected) => {}
            other => p.say(format!(
                "se.omega_sd.{name}: SE(variance) / (2 sd) = {expected:e}, the answer has {other:?}"
            )),
        }
    }
    p.finish("derived Omega standard deviations (POP-COV-04)");
}

/// The correlation of a block has the delta-method SE of C_12 / sqrt(C_11 C_22) from the 3 by 3 covariance of
/// (Omega_11, Omega_21, Omega_22) (POP-COV-04). The key `se.omega_correlation` mirrors `estimate.omega_correlation`;
/// its name is the plainest.
#[test]
fn the_standard_error_of_an_omega_correlation_follows_the_delta_method() {
    let (answer, c, idx, v) = block_fit();
    let (v1, c12, v2) = (v[0], v[1], v[2]);
    let rho = c12 / (v1 * v2).sqrt();
    let g = [-rho / (2.0 * v1), 1.0 / (v1 * v2).sqrt(), -rho / (2.0 * v2)];
    let mut var = 0.0;
    for a in 0..3 {
        for b in 0..3 {
            var += g[a] * c[idx[a]][idx[b]] * g[b];
        }
    }
    let expected = var.sqrt();
    match answer["se"]["omega_correlation"][1][0].as_f64() {
        Some(a) if Tolerance::FIT_PARAMETERS_SMALL_CASE.accepts(a, expected) => {}
        other => panic!(
            "se.omega_correlation[1][0]: the delta-method SE of the correlation is {expected:e}, the answer has {other:?} (POP-COV-04)"
        ),
    }
}

// ---------------------------------------------------------------- item 5: bounds and a fixed Omega (POP-EST-02)

/// The exact optimum of an interior case against an answer: theta, the elements of Omega and sigma within the
/// curvature bound of `POP_OFV` (the rule of `oracle_pop.rs`), the objective within `POP_OFV`. `skip` lists labels not
/// compared (a parameter held somewhere else).
fn compare_exact(case: &PopFitCase, answer: &Value, skip: &[&str], p: &mut Problems) {
    for label in case.labels() {
        if skip.contains(&label.as_str()) {
            continue;
        }
        let expected = case.expected_value(&label).unwrap();
        let abs = case
            .curvature_bound(&label, AbsoluteTolerance::POP_OFV)
            .unwrap();
        match labelled(&answer["estimate"], &label) {
            Some(actual) if (actual - expected).abs() <= abs => {}
            other => p.say(format!(
                "{label}: engine {other:?}, exact {expected:e} (allowed difference {abs:e})"
            )),
        }
    }
    let exact_ofv = f(&case.expected.ofv_full);
    match answer["ofv"].as_f64() {
        Some(a) if AbsoluteTolerance::POP_OFV.accepts(a, exact_ofv) => {}
        other => p.say(format!("ofv: engine {other:?}, exact {exact_ofv:e}")),
    }
}

/// A binding bound: the value comes back on the bound, the status and the flag say `at_bound`, its SE is null (never
/// 0) in every kind, the others are conditional and have one, and the optimum is the one with that parameter held
/// there (a different request, `fixed`, of the same problem: the active-set condition of FIT-BND-01).
fn check_binding_bound(parameter: &str, bound: Value, on: f64, start: f64) {
    let case = fit_case("fit_q2_diag");
    let mut req = case_request(&case, "generating_values");
    req["initial"][parameter] = json!(start);
    req["bounds"] = json!({ parameter: bound });
    let what = format!("{parameter} bound at {on}");
    let answer = fit_ok(&req, &what);
    let mut p = Problems::new();
    if answer["status"].as_str() != Some("at_bound") {
        p.say(format!(
            "status {}, expected `at_bound` (POP-EST-02)",
            answer["status"]
        ));
    }
    if !answer["covariance"]["flags"]
        .as_array()
        .is_some_and(|a| a.iter().any(|x| x == "at_bound"))
    {
        p.say(format!(
            "the flag `at_bound` is missing: {}",
            answer["covariance"]["flags"]
        ));
    }
    if answer["estimate"][parameter].as_f64() != Some(on) {
        p.say(format!(
            "estimate.{parameter} is {}, expected exactly {on} (on the bound)",
            answer["estimate"][parameter]
        ));
    }
    for block in [
        &answer["se"],
        &answer["se_by_kind"]["sandwich"],
        &answer["se_by_kind"]["r"],
        &answer["se_by_kind"]["s"],
    ] {
        if !block[parameter].is_null() {
            p.say(format!(
                "SE of the parameter on its bound is {}, expected null (NC, POP-COV-03 `at_bound`, never 0)",
                block[parameter]
            ));
        }
        if block["xi"]["a"].is_null() || block["omega_full"][0][0].is_null() {
            p.say(format!(
                "the other parameters are conditional on the bound and have an SE (POP-EST-02, FIT-BND-02): {block}"
            ));
        }
    }
    // the unconstrained optimum is the minimum: a constrained one cannot be lower
    let exact_ofv = f(&case.expected.ofv_full);
    match answer["ofv"].as_f64() {
        Some(o) if o >= exact_ofv - AbsoluteTolerance::POP_OFV.abs => {}
        other => p.say(format!(
            "ofv {other:?} is below the unconstrained exact minimum {exact_ofv:e}"
        )),
    }
    // the same problem with the parameter fixed on the bound
    let mut fixed = case_request(&case, "generating_values");
    fixed["initial"].as_object_mut().unwrap().remove(parameter);
    fixed["fixed"] = json!({ parameter: on });
    match population_fit(&fixed) {
        Err(e) => p.say(format!("the control with `fixed` is refused: {e}")),
        Ok(control) => {
            match (answer["ofv"].as_f64(), control["ofv"].as_f64()) {
                (Some(a), Some(c)) if AbsoluteTolerance::POP_OFV.accepts(a, c) => {}
                (a, c) => p.say(format!(
                    "ofv with the bound {a:?}, with the parameter fixed there {c:?}: they must agree to POP_OFV"
                )),
            }
            for label in [
                "theta1",
                "theta2",
                "omega_full[0][0]",
                "omega_full[1][1]",
                "xi.a",
            ] {
                if label == parameter {
                    continue;
                }
                match (
                    labelled(&answer["estimate"], label),
                    labelled(&control["estimate"], label),
                ) {
                    (Some(a), Some(c)) if Tolerance::FIT_PARAMETERS.accepts(a, c) => {}
                    (a, c) => p.say(format!(
                        "{label}: with the bound {a:?}, with the parameter fixed there {c:?} ({})",
                        Tolerance::FIT_PARAMETERS
                    )),
                }
            }
        }
    }
    p.finish(&format!("{what} (POP-EST-02)"));
}

#[test]
fn an_upper_bound_that_binds_holds_theta1_on_it() {
    check_binding_bound("theta1", json!({ "upper": 9.0 }), 9.0, 8.5);
}

#[test]
fn a_lower_bound_that_binds_holds_theta1_on_it() {
    check_binding_bound("theta1", json!({ "lower": 11.0 }), 11.0, 12.0);
}

#[test]
fn an_upper_bound_that_binds_holds_theta2_on_it() {
    check_binding_bound("theta2", json!({ "upper": -0.9 }), -0.9, -1.0);
}

/// A bound that does not bind changes nothing: the exact optimum, status `converged`, no `at_bound`, an SE for theta1.
#[test]
fn a_bound_that_does_not_bind_gives_the_exact_optimum() {
    let case = fit_case("fit_q2_diag");
    let mut req = case_request(&case, "generating_values");
    req["bounds"] = json!({ "theta1": { "lower": 5.0, "upper": 15.0 } });
    let answer = fit_ok(&req, "theta1 in [5, 15]");
    let mut p = Problems::new();
    compare_exact(&case, &answer, &[], &mut p);
    if answer["status"].as_str() != Some("converged") {
        p.say(format!("status {}, expected `converged`", answer["status"]));
    }
    if answer["covariance"]["flags"]
        .as_array()
        .is_some_and(|a| a.iter().any(|x| x == "at_bound"))
    {
        p.say("the flag `at_bound` is raised for a bound that does not bind".to_owned());
    }
    if answer["se"]["theta1"].is_null() {
        p.say("the SE of theta1 is null although its bound does not bind".to_owned());
    }
    p.finish("a bound that does not bind (POP-EST-02)");
}

/// The fit of `fit_q2_diag` from the far start with the diagonal Omega fixed at the exact optimum. The key
/// `omega.<random effect>` is the variance and the engine's, the spec is silent (POP-API-01 item 12 names `fixed`
/// for typical values and error parameters only).
fn fixed_diagonal_fit(case: &PopFitCase) -> (Value, f64, f64) {
    let v1 = case.expected_value("omega_full[0][0]").unwrap();
    let v2 = case.expected_value("omega_full[1][1]").unwrap();
    let mut req = case_request(case, "far");
    req["omega"] = json!([[v1, 0.0], [0.0, v2]]);
    req["fixed"] = json!({ "omega.intercept": v1, "omega.slope": v2 });
    (
        fit_ok(&req, "diagonal Omega fixed at the exact optimum"),
        v1,
        v2,
    )
}

/// POP-EST-02: a fixed diagonal Omega comes back exactly (the card: to the last bit).
#[test]
fn a_fixed_diagonal_omega_comes_back_exactly() {
    let case = fit_case("fit_q2_diag");
    let (answer, v1, v2) = fixed_diagonal_fit(&case);
    let mut p = Problems::new();
    for (label, want) in [("omega_full[0][0]", v1), ("omega_full[1][1]", v2)] {
        let got = labelled(&answer["estimate"], label);
        if got != Some(want) {
            p.say(format!(
                "{label} is {got:?}, a fixed value must come back exactly ({want:e})"
            ));
        }
    }
    p.finish("a fixed diagonal Omega comes back exactly (POP-EST-02)");
}

/// A maximum with Omega held at its own optimum is the same point: theta, sigma and the objective are the exact
/// ones, from a far start, and the SE of a fixed element is null (NC), never 0.
#[test]
fn with_a_fixed_diagonal_omega_the_rest_is_the_exact_optimum_and_its_se_is_null() {
    let case = fit_case("fit_q2_diag");
    let (answer, _, _) = fixed_diagonal_fit(&case);
    let mut p = Problems::new();
    compare_exact(
        &case,
        &answer,
        &["omega_full[0][0]", "omega_full[1][1]"],
        &mut p,
    );
    for block in [&answer["se"], &answer["se_by_kind"]["r"]] {
        for label in ["omega_full[0][0]", "omega_full[1][1]"] {
            if labelled(block, label).is_some() {
                p.say(format!(
                    "SE of the fixed {label} is {:?}, expected null (NC, POP-COV-03 `at_bound`)",
                    labelled(block, label)
                ));
            }
        }
    }
    p.finish("a fixed diagonal Omega, the rest (POP-EST-02)");
}

/// One value fixed that is not round, so that a round trip through a logarithm shows: the reviewer saw 0.16 come
/// back as 0.16000000000000003.
#[test]
fn a_fixed_variance_that_is_not_round_comes_back_to_the_last_bit() {
    let case = fit_case("fit_q2_diag");
    let mut req = case_request(&case, "generating_values");
    req["omega"] = json!([[4.0, 0.0], [0.0, 0.16]]);
    req["fixed"] = json!({ "omega.slope": 0.16 });
    let answer = fit_ok(&req, "omega.slope fixed at 0.16");
    assert_eq!(
        answer["estimate"]["omega_full"][1][1].as_f64(),
        Some(0.16),
        "POP-EST-02: a fixed variance comes back exactly"
    );
    assert_eq!(
        answer["estimate"]["omega_diagonal"]["slope"].as_f64(),
        Some(0.16),
        "POP-EST-02: a fixed variance comes back exactly (omega_diagonal)"
    );
}

/// The fit of `fit_q2_block` from the far start with the whole block fixed at the exact optimum. The engine's rule
/// for a whole block is "every `omega.<parameter>` equal to the diagonal of `omega`" (its own message; the spec says
/// only "all of its log-Cholesky entries together").
fn fixed_block_fit(case: &PopFitCase) -> (Value, [f64; 3]) {
    let v1 = case.expected_value("omega_full[0][0]").unwrap();
    let c = case.expected_value("omega_full[1][0]").unwrap();
    let v2 = case.expected_value("omega_full[1][1]").unwrap();
    let mut req = case_request(case, "far");
    req["omega"] = json!([[v1, c], [c, v2]]);
    req["fixed"] = json!({ "omega.intercept": v1, "omega.slope": v2 });
    (
        fit_ok(&req, "block Omega fixed at the exact optimum"),
        [v1, c, v2],
    )
}

/// POP-EST-02: a fixed whole block comes back exactly, every element (the card: to the last bit). The covariance is
/// rebuilt from log-Cholesky entries (POP-EST-01), so a 1-ulp difference there would be a design cost;
/// the engine keeps the given elements, so none is expected.
#[test]
fn a_fixed_whole_block_comes_back_exactly() {
    let case = fit_case("fit_q2_block");
    let (answer, [v1, c, v2]) = fixed_block_fit(&case);
    let mut p = Problems::new();
    for (i, j, want) in [(0, 0, v1), (1, 0, c), (0, 1, c), (1, 1, v2)] {
        let got = answer["estimate"]["omega_full"][i][j].as_f64();
        if got != Some(want) {
            p.say(format!(
                "omega_full[{i}][{j}] is {got:?}, a fixed value must come back exactly ({want:e})"
            ));
        }
    }
    p.finish("a fixed whole block comes back exactly (POP-EST-02)");
}

/// With the whole block held at its own optimum, theta, sigma and the objective are the exact ones.
#[test]
fn with_a_fixed_whole_block_the_rest_is_the_exact_optimum() {
    let case = fit_case("fit_q2_block");
    let (answer, _) = fixed_block_fit(&case);
    let mut p = Problems::new();
    compare_exact(
        &case,
        &answer,
        &["omega_full[0][0]", "omega_full[1][0]", "omega_full[1][1]"],
        &mut p,
    );
    p.finish("a fixed whole block, the rest (POP-EST-02)");
}

/// Fixing one element of a block is `later` (POP-EST-02): refused with `invalid_option` that names `fixed`.
#[test]
fn fixing_one_element_of_a_block_is_refused_with_the_option_named() {
    let case = fit_case("fit_q2_block");
    let mut req = case_request(&case, "generating_values");
    req["fixed"] = json!({ "omega.intercept": 4.0 });
    match population_fit(&req) {
        Err(e) if e.code == "invalid_option" && e.message.contains("fixed") => {}
        other => panic!(
            "POP-EST-02 and POP-INN-03 item 5: fixing one element of a block is `invalid_option` naming `fixed`, got {other:?}"
        ),
    }
}

// ---------------------------------------------------------------- item 4: statuses (POP-EST-03, -04)

/// The names of POP-EST-03 and POP-API-01 item 9.
const STATUSES: [&str; 8] = [
    "converged",
    "max_iterations",
    "no_decrease",
    "singular",
    "non_finite",
    "at_bound",
    "inner_failed",
    "evaluated",
];

fn has_zero(v: &Value) -> bool {
    match v {
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::Array(a) => a.iter().any(has_zero),
        Value::Object(o) => o.values().any(has_zero),
        _ => false,
    }
}

fn has_number(v: &Value) -> bool {
    match v {
        Value::Number(_) => true,
        Value::Array(a) => a.iter().any(has_number),
        Value::Object(o) => o.values().any(has_number),
        _ => false,
    }
}

/// What a fit that did not converge must show (POP-EST-03, POP-COV-03): a status of the list, the last trace row
/// carrying it, no standard error equal to 0 and the reason `not_converged` in every kind (the first bullet of
/// POP-COV-03; its parenthesis, "shown with the mark" of FIT-CNV-03, leaves open whether a number is also shown, so
/// the test does not ask for null). With `expected`, the status itself.
fn check_not_converged(answer: &Value, expected: Option<&str>, what: &str) {
    let status = answer["status"].as_str().unwrap_or("");
    let mut p = Problems::new();
    if !STATUSES.contains(&status) {
        p.say(format!(
            "status `{status}` is not one of POP-EST-03: {STATUSES:?}"
        ));
    }
    if let Some(e) = expected {
        if status != e {
            p.say(format!("status `{status}`, expected `{e}`"));
        }
    } else if ["converged", "at_bound", "evaluated"].contains(&status) {
        p.say(format!(
            "status `{status}`: a fit that cannot converge is reported as converged"
        ));
    }
    let last = answer["trace"].as_array().and_then(|t| t.last());
    if last.and_then(|r| r["status"].as_str()) != Some(status) {
        p.say(format!(
            "the last trace row carries the status {:?}, the answer says `{status}` (POP-EST-03: \"the last row carries the status\")",
            last.map(|r| &r["status"])
        ));
    }
    if has_zero(&answer["se"]) {
        p.say(format!(
            "`se` holds a 0 after `{status}`: {} (POP-COV-03: a standard error is NC, never 0)",
            answer["se"]
        ));
    }
    for kind in KINDS {
        let nc = &answer["covariance"][kind]["nc"];
        if !nc
            .as_array()
            .is_some_and(|a| a.iter().any(|r| r == "not_converged"))
        {
            p.say(format!(
                "covariance.{kind}.nc is {nc}, POP-COV-03 says `not_converged` after `{status}`"
            ));
        }
        if has_zero(&answer["se_by_kind"][kind]) {
            p.say(format!("`se_by_kind.{kind}` holds a 0 after `{status}`"));
        }
    }
    p.finish(&format!("{what}, status `{status}`"));
}

fn sealed_replicate_request(
    ids: Option<&[&str]>,
    two_observations: &[&str],
) -> (Value, Vec<String>) {
    let sealed = load_pop_sealed("accurate").expect("the sealed design loads");
    let subjects = load_pop_sealed_replicate(&sealed, 1).expect("replicate 1 loads");
    let mut list = Vec::new();
    let mut all = Vec::new();
    for s in &subjects {
        all.push(s.id.clone());
        let truncated = two_observations.contains(&s.id.as_str());
        if ids.is_some_and(|ids| !ids.contains(&s.id.as_str())) && !truncated {
            continue;
        }
        let n = if truncated { 2 } else { s.time.len() };
        list.push(json!({
            "id": s.id,
            "dose": f(&s.dose),
            "time": s.time.iter().take(n).map(|t| f(t)).collect::<Vec<_>>(),
            "y": s.y.iter().take(n).map(|t| f(t)).collect::<Vec<_>>(),
        }));
    }
    (
        json!({
            "model": sealed.model.name,
            "random_effects": ["cl", "v"],
            "omega_shape": "diagonal",
            "error_model": sealed.model.error_model,
            "options": { "method": "foce_i", "ofv_convention": "full" },
            "subjects": list,
        }),
        all,
    )
}

/// The request of a whole replicate with the user's start, in the vocabulary of the sealed test.
fn sealed_user_start() -> Value {
    let (mut req, _) = sealed_replicate_request(None, &[]);
    req["initial"] = json!({ "cl": 5.0, "v": 50.0, "ka": 1.5 });
    req["omega"] = json!([[0.1, 0.0], [0.0, 0.1]]);
    req["error_init"] = json!([0.01, 0.1]);
    req
}

/// POP-EST-03: a second-order condition that fails at the candidate (R not positive definite) and a return to the
/// same point is `singular`. The request is valid under the spec (DAT-ORD-01 refuses repeated times of one subject,
/// not one observation per subject): each subject of `fit_q2_diag` keeps only its first observation, so every row
/// is at the same time t. In the identity-linear model of POP-MOD-05 the mean theta1 + theta2.t and the design
/// (1, t) are then the same for all rows, so theta1 and theta2 enter only through theta1 + theta2.t, and omega_1,
/// omega_2 and sigma^2 only through the single variance omega_1 + omega_2.t^2 + sigma^2: the objective is flat along
/// several directions at every point, and R is singular there.
#[test]
fn an_unidentifiable_slope_ends_with_the_status_singular() {
    let case = fit_case("fit_q2_diag");
    let mut req = case_request(&case, "generating_values");
    for s in req["subjects"].as_array_mut().unwrap() {
        for k in ["time", "y"] {
            let first = s[k][0].clone();
            s[k] = json!([first]);
        }
    }
    let answer = fit_ok(&req, "one observation per subject, all at the same time");
    check_not_converged(&answer, Some("singular"), "one common time (R singular)");
}

/// DAT-ORD-01: two observations of one subject at the same time are `duplicate_times`, and the sentence names the
/// subject (the former way to reach `singular`: every time set to 0).
#[test]
fn all_times_zero_is_refused_with_duplicate_times_naming_the_subject() {
    let case = fit_case("fit_q2_diag");
    let mut req = case_request(&case, "generating_values");
    for s in req["subjects"].as_array_mut().unwrap() {
        let n = s["time"].as_array().unwrap().len();
        s["time"] = json!(vec![0.0; n]);
    }
    // Every subject is affected, so every subject is named (POP-INN-03 item 6), each followed by `;`
    // so that `S1` is not matched inside `S10`.
    let ids: Vec<String> = req["subjects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_owned())
        .collect();
    match population_fit(&req) {
        Err(e)
            if e.code == "duplicate_times"
                && ids
                    .iter()
                    .all(|id| e.message.contains(&format!("of subject {id};"))) => {}
        other => panic!(
            "DAT-ORD-01: all times 0 is `duplicate_times` naming every subject ({ids:?}), got {other:?}"
        ),
    }
}

/// POP-EST-03: `inner_failed` when every trial point of the line search has an inner problem that fails. A start
/// at cl = 5e8 and v = 5e-8 (the request is accepted, the inner problems of the first iterations fail).
#[test]
fn a_start_far_outside_the_data_ends_with_the_status_inner_failed() {
    let mut req = sealed_user_start();
    req["initial"]["cl"] = json!(5e8);
    req["initial"]["v"] = json!(5e-8);
    let answer = fit_ok(&req, "cl 5e8, v 5e-8");
    check_not_converged(
        &answer,
        Some("inner_failed"),
        "a start far outside the data",
    );
}

/// `no_decrease` is a name of POP-EST-03 and FIT-ML-08, and the spec gives no trigger. Reached through the public
/// request with data that are all 0 (the objective has no minimum: sigma tends to 0). Only the consequences are
/// asserted, plus the status the engine gives, as a record of what is reachable (card T-188 item 4).
#[test]
fn data_of_all_zeros_do_not_end_as_converged() {
    let case = fit_case("fit_q2_diag");
    let mut req = case_request(&case, "generating_values");
    for s in req["subjects"].as_array_mut().unwrap() {
        let n = s["y"].as_array().unwrap().len();
        s["y"] = json!(vec![0.0; n]);
    }
    let answer = fit_ok(&req, "y all 0");
    check_not_converged(&answer, None, "y all 0");
}

/// `max_iterations` and `non_finite`: not reachable through the public request (`PopRequest` has no iteration
/// limit, and every non-finite start tried (y x 1e150, theta1 1e150, omega 1e300) is refused before
/// the first iteration with `inner_failed`, POP-INN-03 item 4). The test says so and asserts what is true: those
/// requests are refusals with a code and a sentence, never a panic and never a status.
#[test]
fn non_finite_requests_are_refused_before_any_iteration() {
    let case = fit_case("fit_q2_diag");
    let base = case_request(&case, "generating_values");
    let mut cases: Vec<(&str, Value)> = Vec::new();
    let mut big_y = base.clone();
    for s in big_y["subjects"].as_array_mut().unwrap() {
        let y: Vec<f64> = s["y"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap() * 1e150)
            .collect();
        s["y"] = json!(y);
    }
    cases.push(("y x 1e150", big_y));
    let mut big_theta = base.clone();
    big_theta["initial"]["theta1"] = json!(1e150);
    cases.push(("theta1 1e150", big_theta));
    let mut big_omega = base.clone();
    big_omega["omega"] = json!([[1e300, 0.0], [0.0, 1e300]]);
    cases.push(("omega 1e300", big_omega));
    for (what, req) in cases {
        match population_fit(&req) {
            Err(e) if e.code == "inner_failed" => {
                assert!(!e.message.is_empty(), "{what}: the refusal has no sentence");
            }
            other => {
                if let Ok(a) = &other {
                    eprintln!("{what}: status {}", a["status"]);
                }
                panic!(
                    "{what}: POP-INN-03 item 4: the inner problem has no finite h_i at the starting values, code `inner_failed`; got {other:?}"
                );
            }
        }
    }
}

/// `a_request_without_evaluate_only_fits`: a request without `evaluate_only` is a fit and says so by its status (a
/// status of the fit, not `evaluated`), with a trace and iterations; with `evaluate_only` the status is `evaluated`
/// (POP-API-01 item 6), with no standard errors and no outer iteration.
#[test]
fn a_request_without_evaluate_only_fits_and_one_with_it_is_evaluated() {
    let case = fit_case("fit_q2_diag");
    let base = case_request(&case, "generating_values");
    let fitted = fit_ok(&base, "no evaluate_only");
    assert_eq!(
        fitted["status"].as_str(),
        Some("converged"),
        "a fit of an interior exact case from the generating values: status"
    );
    assert!(
        fitted["trace"].as_array().is_some_and(|t| t.len() >= 2),
        "a fit has a trace with iteration 0 and the last row (POP-EST-03)"
    );
    let mut ev = base.clone();
    ev["options"]["evaluate_only"] = json!(true);
    let evaluated = fit_ok(&ev, "evaluate_only");
    let mut p = Problems::new();
    if evaluated["status"].as_str() != Some("evaluated") {
        p.say(format!(
            "evaluate_only: status {}, expected `evaluated`",
            evaluated["status"]
        ));
    }
    if has_number(&evaluated["se"]) || has_number(&evaluated["se_by_kind"]) {
        p.say(
            "evaluate_only: the answer has standard errors (POP-API-01 item 6: no covariance)"
                .to_owned(),
        );
    }
    if evaluated["iterations"].as_u64().is_some_and(|i| i > 0) {
        p.say(format!(
            "evaluate_only: {} outer iterations (POP-API-01 item 6: no outer iteration)",
            evaluated["iterations"]
        ));
    }
    p.finish("evaluate_only (POP-API-01 item 6)");
}

// ---------------------------------------------------------------- item 3: the two-stage start (POP-EST-05)

/// A request with no `initial`, no `omega` and no `error_init` of the sealed replicate 1 (`pk1.oral_1`, combined
/// error): `ids` keeps only those subjects, `two_observations` adds subjects cut to two observations (an
/// individual fit of three parameters is refused for them, FIT-ML-14, so they are certainly left out of the means).
fn bare_request(
    ids: Option<&[&str]>,
    two_observations: &[&str],
    random_effects: &[&str],
    shape: &str,
) -> Value {
    let (mut req, _) = sealed_replicate_request(ids, two_observations);
    req["random_effects"] = json!(random_effects);
    req["omega_shape"] = json!(shape);
    req
}

fn subject_ids(req: &Value) -> Vec<String> {
    req["subjects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_owned())
        .collect()
}

fn left_out(answer: &Value) -> Vec<String> {
    answer["start"]["left_out"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Sources a start may name (POP-EST-05: `user`, `two_stage`; a fixed parameter is not started; `error_init` is the
/// request key of a user value). Anything else, such as the engine's `moments`, is not in the spec.
const SOURCES: [&str; 4] = ["user", "two_stage", "fixed", "error_init"];

fn check_sources(answer: &Value, what: &str, p: &mut Problems) {
    match answer["start"]["sources"].as_object() {
        None => p.say(format!("{what}: the answer has no `start.sources`")),
        Some(map) => {
            for (k, v) in map {
                if !v.as_str().is_some_and(|s| SOURCES.contains(&s)) {
                    p.say(format!(
                        "{what}: start.sources[{k}] is {v}, not a source of POP-EST-05 ({SOURCES:?})"
                    ));
                }
            }
        }
    }
}

/// POP-EST-05: no start given anywhere. The fit runs, `start.kind` is `two_stage`, every parameter says
/// `two_stage`, the subjects that do not survive are listed (the truncated ones certainly), still take part in the
/// fit (every subject is in the answer) and are not more than the subjects.
#[test]
fn a_request_with_no_start_is_started_by_the_two_stage_method() {
    let req = bare_request(None, &[], &["cl", "ka", "v"], "diagonal");
    let ids = subject_ids(&req);
    let answer = fit_ok(&req, "no start");
    let mut p = Problems::new();
    if answer["start"]["kind"].as_str() != Some("two_stage") {
        p.say(format!(
            "start.kind is {}, expected `two_stage`",
            answer["start"]["kind"]
        ));
    }
    check_sources(&answer, "no start", &mut p);
    for k in [
        "cl",
        "ka",
        "v",
        "omega[cl,cl]",
        "omega[ka,ka]",
        "omega[v,v]",
        "xi.a",
        "xi.b",
    ] {
        if answer["start"]["sources"][k].as_str() != Some("two_stage") {
            p.say(format!(
                "start.sources[{k}] is {}, expected `two_stage`",
                answer["start"]["sources"][k]
            ));
        }
    }
    let out = left_out(&answer);
    if !out.iter().all(|o| ids.contains(o)) {
        p.say(format!(
            "left_out {out:?} names a subject that is not in the data"
        ));
    }
    if ids.len() - out.len().min(ids.len()) < 2 {
        p.say(format!(
            "{} of {} subjects left out: fewer than 2 survive",
            out.len(),
            ids.len()
        ));
    }
    let answered: Vec<&str> = answer["subjects"]
        .as_array()
        .map(|a| a.iter().filter_map(|s| s["id"].as_str()).collect())
        .unwrap_or_default();
    for o in &out {
        if !answered.contains(&o.as_str()) {
            p.say(format!(
                "subject {o} was left out of the means and must still take part in the fit (POP-EST-05 item 1), but it is not in the answer"
            ));
        }
    }
    p.finish("two-stage start, nothing given (POP-EST-05)");
}

/// Subjects cut to two observations cannot have an individual fit of three parameters: they are in `left_out`.
#[test]
fn subjects_with_two_observations_are_left_out_of_the_means() {
    let req = bare_request(
        Some(&["6", "18"]),
        &["1", "2", "3"],
        &["cl", "ka", "v"],
        "diagonal",
    );
    let answer = fit_ok(&req, "two survivors");
    let out = left_out(&answer);
    for must in ["1", "2", "3"] {
        assert!(
            out.iter().any(|o| o == must),
            "POP-EST-05 item 1: subject {must} has two observations, its individual fit is refused, it is left out; left_out = {out:?}"
        );
    }
    let mut p = Problems::new();
    check_sources(&answer, "two survivors", &mut p);
    if answer["start"].get("note").is_some_and(|n| !n.is_null()) {
        p.say(format!(
            "a diagonal Omega has no block note, the answer has {}",
            answer["start"]["note"]
        ));
    }
    p.finish("left_out (POP-EST-05 item 1)");
}

/// POP-EST-05 item 2: a parameter without a random effect has the natural-scale mean as start. `ka` has none here
/// and is not given: the spec asks for a start, not a refusal.
#[test]
fn a_parameter_without_a_random_effect_is_started_by_its_natural_scale_mean() {
    let req = bare_request(None, &[], &["cl", "v"], "diagonal");
    match population_fit(&req) {
        Ok(answer) => {
            assert_eq!(
                answer["start"]["sources"]["ka"].as_str(),
                Some("two_stage"),
                "POP-EST-05 item 2: `ka` is started by the two-stage mean"
            );
        }
        Err(e) => panic!(
            "POP-EST-05 item 2 (\"the natural-scale mean for a parameter without [a random effect]\"): the request is refused: {e}"
        ),
    }
}

/// Everything given: the start is the user's (kind `user`), nothing is left out.
#[test]
fn a_start_given_in_full_is_the_users() {
    let mut p = Problems::new();
    let mut full = bare_request(None, &[], &["cl", "v"], "diagonal");
    full["initial"] = json!({ "cl": 5.0, "v": 50.0, "ka": 1.5 });
    full["omega"] = json!([[0.1, 0.0], [0.0, 0.1]]);
    full["error_init"] = json!([0.01, 0.1]);
    let a = fit_ok(&full, "everything given");
    if a["start"]["kind"].as_str() != Some("user") {
        p.say(format!(
            "everything given: kind {}, expected `user`",
            a["start"]["kind"]
        ));
    }
    check_sources(&a, "everything given", &mut p);
    if !left_out(&a).is_empty() {
        p.say(format!(
            "everything given: left_out {:?}, expected none",
            left_out(&a)
        ));
    }
    p.finish("start given in full (POP-EST-05)");
}

/// Typical values given, `omega` and `error_init` not: kind `mixed`, theta `user`, Omega and xi `two_stage`.
#[test]
fn typical_values_given_and_nothing_else_make_a_mixed_start() {
    let mut p = Problems::new();
    let a = fit_ok(&theta_only_request(), "theta given");
    if a["start"]["kind"].as_str() != Some("mixed") {
        p.say(format!(
            "theta given: kind {}, expected `mixed`",
            a["start"]["kind"]
        ));
    }
    for (k, want) in [
        ("cl", "user"),
        ("v", "user"),
        ("ka", "user"),
        ("omega[cl,cl]", "two_stage"),
        ("omega[v,v]", "two_stage"),
        ("xi.a", "two_stage"),
        ("xi.b", "two_stage"),
    ] {
        if a["start"]["sources"][k].as_str() != Some(want) {
            p.say(format!(
                "theta given: start.sources[{k}] is {}, expected `{want}`",
                a["start"]["sources"][k]
            ));
        }
    }
    check_sources(&a, "theta given", &mut p);
    p.finish("start with theta given (POP-EST-05)");
}

fn theta_only_request() -> Value {
    let mut theta = bare_request(None, &[], &["cl", "v"], "diagonal");
    theta["initial"] = json!({ "cl": 5.0, "v": 50.0, "ka": 1.5 });
    theta
}

/// `initial` and `omega` given, `error_init` not: the error parameters are the two-stage means (POP-EST-05 item 2),
/// so the start is `mixed` and `xi.a`, `xi.b` say `two_stage`.
#[test]
fn error_parameters_not_given_are_started_by_the_two_stage_method() {
    let mut p = Problems::new();
    let mut two = theta_only_request();
    two["omega"] = json!([[0.1, 0.0], [0.0, 0.1]]);
    let a = fit_ok(&two, "theta and omega given");
    if a["start"]["kind"].as_str() != Some("mixed") {
        p.say(format!(
            "theta and omega given: kind {}, expected `mixed` (the error parameters are started by the two-stage method)",
            a["start"]["kind"]
        ));
    }
    for k in ["xi.a", "xi.b"] {
        if a["start"]["sources"][k].as_str() != Some("two_stage") {
            p.say(format!(
                "theta and omega given: start.sources[{k}] is {}, expected `two_stage`",
                a["start"]["sources"][k]
            ));
        }
    }
    check_sources(&a, "theta and omega given", &mut p);
    p.finish("start with theta and omega given (POP-EST-05)");
}

/// The three sentences of POP-EST-05 item 3 say what to give: option form (POP-INN-03 item 5), the option named and
/// something to give.
fn check_start_refusal(req: &Value, words: &[&str], what: &str) {
    match population_fit(req) {
        Ok(a) => panic!(
            "{what}: POP-EST-05 item 3 says this start cannot be built and is an error; the fit ran with status {}",
            a["status"]
        ),
        Err(e) => {
            let mut p = Problems::new();
            if e.code != "invalid_option" {
                p.say(format!(
                    "code `{}`, expected `invalid_option` (POP-INN-03 item 5)",
                    e.code
                ));
            }
            if !e.message.starts_with("option `") {
                p.say(format!(
                    "the sentence does not start with option `name`: {}",
                    e.message
                ));
            }
            if !e.message.contains("give") {
                p.say(format!(
                    "the sentence does not say what to give: {}",
                    e.message
                ));
            }
            let lower = e.message.to_lowercase();
            for w in words {
                if !lower.contains(w) {
                    p.say(format!(
                        "the sentence does not mention `{w}`: {}",
                        e.message
                    ));
                }
            }
            p.finish(&format!("{what} (POP-EST-05 item 3)"));
        }
    }
}

/// Item 3, first sentence: fewer than 2 surviving subjects. Subject 6 survives and the others have two observations
/// (an individual fit of three parameters is refused for them), so exactly one subject survives.
#[test]
fn fewer_than_two_surviving_subjects_is_an_error_that_says_what_to_give() {
    let req = bare_request(
        Some(&["6"]),
        &["1", "2", "3"],
        &["cl", "ka", "v"],
        "diagonal",
    );
    check_start_refusal(&req, &["subject", "2"], "one surviving subject");
}

/// Item 3, first sentence again, with no survivor at all: every subject has two observations.
#[test]
fn no_surviving_subject_is_an_error_that_says_what_to_give() {
    let req = bare_request(
        Some(&[]),
        &["1", "2", "3", "4", "5", "6", "7", "8"],
        &["cl", "ka", "v"],
        "diagonal",
    );
    check_start_refusal(&req, &["subject", "2"], "no surviving subject");
}

/// Item 3, second sentence: a diagonal element of Omega0 equal to 0 because every subject returned the same value.
/// Six copies of one subject give the same individual fit.
#[test]
fn identical_subjects_give_a_zero_variance_and_an_error_that_says_what_to_give() {
    let mut req = bare_request(Some(&["6"]), &[], &["cl", "ka", "v"], "diagonal");
    let s6 = req["subjects"][0].clone();
    req["subjects"] = json!(
        (0..6)
            .map(|i| {
                let mut s = s6.clone();
                s["id"] = json!(format!("copy{i}"));
                s
            })
            .collect::<Vec<_>>()
    );
    check_start_refusal(&req, &["variance", "omega"], "identical subjects");
}

/// Item 3, third sentence, which is not an error: a block whose sample covariance is not positive definite uses the
/// diagonal for the start and says so in a note. Three surviving subjects for three random effects (rank 2).
#[test]
fn a_block_start_that_is_not_positive_definite_uses_the_diagonal_and_says_so() {
    let req = bare_request(
        Some(&["6", "18", "28"]),
        &["1", "2", "3"],
        &["cl", "ka", "v"],
        "block",
    );
    let answer = fit_ok(&req, "block, three survivors");
    let note = answer["start"]["note"].as_str().unwrap_or("");
    assert!(
        note.to_lowercase().contains("diagonal"),
        "POP-EST-05 item 3: a note says that the diagonal is used for the start; start.note is {:?}",
        answer["start"]["note"]
    );
    assert_eq!(
        answer["start"]["kind"].as_str(),
        Some("two_stage"),
        "the start is still two-stage"
    );
}

/// A flat direction is `singular` whatever the rounding: 240 variants of the case above, with the common time and
/// the observations moved. The sign of the last pivot of R is noise there, so a test on that sign alone calls some
/// of them `converged` and prints standard errors that mean nothing.
#[test]
fn an_unidentifiable_slope_is_never_converged_whatever_the_rounding() {
    let case = fit_case("fit_q2_diag");
    let base = case_request(&case, "generating_values");
    let mut wrong = Vec::new();
    for variant in 0..240_usize {
        let time = [0.25, 0.5, 1.0, 2.0][variant % 4];
        let spread = [0.1, 0.3, 1.0][variant % 3];
        let mut req = base.clone();
        for (i, s) in req["subjects"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .enumerate()
        {
            let y = s["y"][0].as_f64().unwrap();
            let shift = spread * (((i * 7 + variant * 13) % 11) as f64 / 10.0 - 0.5);
            s["time"] = json!([time]);
            s["y"] = json!([y + shift]);
        }
        let answer = fit_ok(&req, "one observation per subject, all at the same time");
        let status = answer["status"].as_str().unwrap().to_owned();
        if status == "converged" || !answer["covariance"]["r"]["matrix"].is_null() {
            wrong.push((variant, status));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of 240 variants: {wrong:?}",
        wrong.len()
    );
}

/// Every number of a nested array times `by`.
fn scale_all(v: &mut Value, by: f64) {
    match v {
        Value::Array(items) => items.iter_mut().for_each(|item| scale_all(item, by)),
        other => *other = json!(by * other.as_f64().unwrap()),
    }
}

/// The same flat model in other concentration units: y, theta, the standard deviations of the random effects and of
/// the error are multiplied by c (the variances by c squared). The size of the objective moves with c (its log-variance terms do, and can cancel
/// the quadratic ones), the answer does not.
#[test]
fn an_unidentifiable_slope_is_never_converged_in_any_unit() {
    let case = fit_case("fit_q2_diag");
    let base = case_request(&case, "generating_values");
    let mut wrong = Vec::new();
    for variant in 0..120_usize {
        let c = [0.01, 0.05, 0.3, 0.7, 2.0, 5.0, 20.0, 100.0][variant % 8];
        let mut req = base.clone();
        for (i, s) in req["subjects"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .enumerate()
        {
            let y = s["y"][0].as_f64().unwrap();
            let shift = 0.3 * (((i * 7 + variant * 13) % 11) as f64 / 10.0 - 0.5);
            let first = s["time"][0].clone();
            s["time"] = json!([first]);
            s["y"] = json!([c * (y + shift)]);
        }
        for v in req["initial"].as_object_mut().unwrap().values_mut() {
            *v = json!(c * v.as_f64().unwrap());
        }
        for key in ["omega", "error_init"] {
            scale_all(&mut req[key], c * c);
        }
        let answer = fit_ok(&req, "one observation per subject, scaled");
        let status = answer["status"].as_str().unwrap().to_owned();
        if status == "converged" || !answer["covariance"]["r"]["matrix"].is_null() {
            wrong.push((variant, c, status));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of 120 variants: {wrong:?}",
        wrong.len()
    );
}

/// POP-EST-05: the volume, the clearance and `ka` of a model whose only random effect is on `v` are all started.
#[test]
fn every_typical_value_left_out_is_started_by_the_two_stage_method() {
    let answer = fit_ok(
        &bare_request(None, &[], &["v"], "diagonal"),
        "only v varies",
    );
    for k in ["cl", "v", "ka", "omega[v,v]", "xi.a", "xi.b"] {
        assert_eq!(
            answer["start"]["sources"][k].as_str(),
            Some("two_stage"),
            "start.sources[{k}]"
        );
    }
}

/// POP-EST-05 item 3: with theta and Omega given, too few individual fits do not refuse the fit. The error parameters
/// start from the residuals and the answer says so.
/// Six subjects of `pk1.oral_1`, with a lag per subject and a 3 % proportional pattern of fixed signs
/// as the error (no random number).
fn start_request(model: &str, lags: [f64; 6], times: impl Fn(usize) -> Vec<f64>) -> Value {
    let subjects: Vec<Value> = lags
        .iter()
        .enumerate()
        .map(|(i, lag)| {
            let spread = [0.8, 1.25, 0.9, 1.1, 1.3, 0.75][i];
            let (cl, v, ka) = (5.0 * spread, 50.0 * (2.0 - spread), 1.5);
            let k: f64 = cl / v;
            let time = times(i);
            let conc: Vec<f64> = time
                .iter()
                .enumerate()
                .map(|(j, t)| {
                    let s = (t - lag).max(0.0);
                    let sign = [1.0, -1.0, -1.0, 1.0][(i + j) % 4];
                    100.0 * ka / (v * (ka - k))
                        * (caladrius_math::exp(-k * s) - caladrius_math::exp(-ka * s))
                        * (1.0 + 0.03 * sign)
                })
                .collect();
            json!({ "id": format!("{}", i + 1), "dose": 100.0, "time": time, "y": conc })
        })
        .collect();
    json!({
        "model": model, "subjects": subjects, "random_effects": ["cl", "v"],
        "omega_shape": "diagonal", "error_model": "proportional",
    })
}

fn full_times(_: usize) -> Vec<f64> {
    vec![0.25, 0.5, 1.0, 1.5, 2.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0]
}

#[test]
fn a_value_left_out_is_started_whatever_the_request_fixes() {
    for (fixed, value, re) in [
        ("ka", 1.5, "v"),
        ("cl", 5.0, "v"),
        ("k", 0.1, "v"),
        ("v", 50.0, "cl"),
    ] {
        let mut req = start_request("pk1.oral_1", [0.0; 6], full_times);
        req["random_effects"] = json!([re]);
        req["fixed"] = json!({ fixed: value });
        let answer = fit_ok(&req, &format!("`{fixed}` fixed"));
        assert_eq!(answer["estimate"][fixed].as_f64(), Some(value), "{fixed}");
        assert_eq!(answer["start"]["sources"][fixed].as_str(), Some("fixed"));
        assert_eq!(answer["start"]["sources"][re].as_str(), Some("two_stage"));
    }
}

#[test]
fn a_computed_lag_does_not_pass_the_first_samples() {
    let lags = [0.1, 0.1, 0.9, 0.9, 0.9, 0.9];
    let req = start_request("pk1.oral_1_lag", lags, |i| {
        let mut t = full_times(i);
        if i > 1 {
            t.drain(..2); // sampled from 1 h, after the lag
        }
        t
    });
    let answer = fit_ok(&req, "lags on both sides of the first sample");
    assert_eq!(
        answer["start"]["sources"]["tlag"].as_str(),
        Some("two_stage")
    );
}

#[test]
fn the_computed_start_respects_the_bounds() {
    let mut req = start_request("pk1.oral_1", [0.0; 6], full_times);
    req["bounds"] = json!({ "ka": { "lower": 2.0, "upper": 6.0 } });
    let answer = fit_ok(&req, "`ka` bounded away from its individual values");
    let ka = answer["estimate"]["ka"].as_f64().unwrap();
    assert!((2.0..=6.0).contains(&ka), "ka {ka}");

    // The refusal of a 0 before the first positive observation says to bound `tlag`: it must work.
    let mut req = start_request("pk1.oral_1_lag", [0.3; 6], full_times);
    let refused = population_fit(&req).unwrap_err();
    assert!(
        refused.to_string().contains("bound or fix `tlag`"),
        "{refused}"
    );
    req["bounds"] = json!({ "tlag": { "upper": 0.2 } });
    match population_fit(&req) {
        Ok(a) => assert!(a["estimate"]["tlag"].as_f64().unwrap() <= 0.2),
        Err(e) => panic!("`tlag` bounded as the message says: {e}"),
    }
}

#[test]
fn a_missing_duration_is_named_whatever_else_is_missing() {
    let mut req = start_request("pk1.iv_infusion", [0.0; 6], full_times);
    req["random_effects"] = json!(["v"]);
    for initial in [
        json!({}),
        json!({ "v": 50.0 }),
        json!({ "v": 50.0, "cl": 5.0 }),
    ] {
        req["initial"] = initial;
        let refused = population_fit(&req).unwrap_err().to_string();
        assert!(refused.contains("needs the parameter `dur`"), "{refused}");
    }
}

#[test]
fn error_parameters_start_from_the_residuals_when_no_individual_fit_converges() {
    let ids = ["1", "2", "3", "4", "5", "6", "7", "8"];
    let mut req = bare_request(Some(&[]), &ids, &["cl", "v"], "diagonal");
    req["initial"] = json!({ "cl": 5.0, "v": 50.0, "ka": 1.5 });
    req["omega"] = json!([[0.1, 0.0], [0.0, 0.1]]);
    let answer = fit_ok(&req, "two observations per subject");
    for k in ["xi.a", "xi.b"] {
        assert_eq!(answer["start"]["sources"][k].as_str(), Some("moments"));
    }
    let note = answer["start"]["note"].as_str().unwrap_or_default();
    assert!(note.contains("error_init"), "note: {note:?}");
}

/// POP-COV-04: no standard error on the diagonal of the correlations, none for a diagonal Omega, none for a fixed
/// block, and the matrix is symmetric in the three kinds.
#[test]
fn the_correlations_that_are_not_estimated_have_no_standard_error() {
    let (block, ..) = block_fit();
    for kind in KINDS {
        let m = &block["se_by_kind"][kind]["omega_correlation"];
        assert!(m[0][0].is_null() && m[1][1].is_null(), "{kind}: {m}");
        assert!(m[0][1].as_f64().is_some_and(|x| x > 0.0), "{kind}: {m}");
        assert_eq!(m[0][1], m[1][0], "{kind}");
    }
    let diagonal = fit_ok(
        &case_request(&fit_case("fit_q2_diag"), "generating_values"),
        "diagonal",
    );
    let (fixed, _) = fixed_block_fit(&fit_case("fit_q2_block"));
    for answer in [&diagonal, &fixed] {
        let m = &answer["se"]["omega_correlation"];
        assert_eq!(m.as_array().map(Vec::len), Some(2), "{m}");
        assert!(!has_number(m), "{m}");
    }
}
