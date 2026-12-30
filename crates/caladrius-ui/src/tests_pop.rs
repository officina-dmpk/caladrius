//! The population-fit page (demo of 2026-11-16): the Theoph table without its observations at time
//! 0 (the demo dataset), the demo request run through the page's own actions, and the numbers the
//! page shows checked against `pop.fit` called directly on another engine: the same to the bit.
//! The second look in R appears for that reference case and not for another fit.

use caladrius_engine::Engine;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};

use crate::app::{Action, Selection, UiApp};
use crate::fmt;
use crate::pop::{self, PopRun};
use crate::tests::harness;

/// The oracle's Theoph table in the event layout (12 subjects, a dose row each).
const THEOPH: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../oracle/data/population/event_theoph.csv"
));

/// The oracle's Indometh table in the profile layout (6 subjects, no dose rows).
const INDOMETH: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../oracle/data/indometh.csv"
));

/// The table with the observation rows at time 0 left out (EVID 0 and TIME 0): the demo dataset,
/// 12 dose rows and 120 observations.
fn demo_csv() -> String {
    let mut out = String::new();
    for (i, line) in THEOPH.lines().enumerate() {
        let fields: Vec<&str> = line.split(',').collect();
        let observation_at_zero = i > 0
            && fields.get(4).map(|f| f.trim()) == Some("0")
            && fields
                .get(1)
                .and_then(|t| t.trim().parse::<f64>().ok())
                .is_some_and(|t| t == 0.0);
        if !observation_at_zero {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

thread_local! {
    static TICKS: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
}

/// The program's clock in these tests: a quarter of a second more at each reading, so a call
/// timed by the page took 0.25 s exactly.
fn ticking() -> f64 {
    TICKS.with(|t| {
        let now = t.get() + 0.25;
        t.set(now);
        now
    })
}

/// An application with `csv` imported through the import screen, given the clock above.
fn imported(name: &str, csv: &str) -> UiApp {
    let mut app = UiApp::new();
    app.set_stopwatch(ticking);
    app.load_csv(name, csv.as_bytes());
    app.perform(vec![Action::ImportConfirm]);
    let sheet = app.overview.worksheets.first().cloned().unwrap();
    assert_eq!(sheet.subjects.len(), 12, "{:?}", app.notice_text());
    app
}

fn with_demo() -> UiApp {
    let app = imported("theophylline_pop.csv", &demo_csv());
    assert_eq!(app.overview.worksheets[0].rows, 132);
    app
}

/// The page's run after the actions a person takes: a new population fit, then Run.
fn run_demo() -> UiApp {
    let mut app = with_demo();
    app.perform(vec![Action::NewPopFit, Action::RunPopFit]);
    app
}

fn run_of(app: &UiApp) -> &PopRun {
    let page = app.pop_page().unwrap();
    assert_eq!(page.error, None);
    page.run.as_ref().unwrap()
}

fn without_analysis(mut v: Value) -> Value {
    if let Some(map) = v.as_object_mut() {
        map.remove("analysis");
    }
    v
}

/// The stored result has the answer's fields and its kind.
fn with_kind(mut v: Value) -> Value {
    if let Some(map) = v.as_object_mut() {
        map.insert("kind".to_owned(), json!("pop_fit"));
    }
    v
}

fn labels(h: &egui_kittest::Harness<'_, UiApp>, text: &str) -> usize {
    h.query_all_by_label(text).count()
}

#[test]
fn the_demo_table_is_the_theoph_table_without_its_samples_at_time_zero() {
    let csv = demo_csv();
    assert_eq!(csv.lines().count(), 1 + 12 + 120);
    assert_eq!(THEOPH.lines().count(), 1 + 12 + 132);
}

#[test]
fn the_demo_request_through_the_page_shows_the_engines_answer_bit_for_bit() {
    let mut app = run_demo();
    let run = run_of(&app);
    assert!(matches!(app.state.selection, Selection::Analysis(_)));
    // The request the page sent is the demo request.
    assert_eq!(
        run.request,
        json!({
            "worksheet": 1, "model": "pk1.oral_1", "random_effects": ["cl", "v", "ka"],
            "error_model": "proportional", "options": { "method": "foce_i" },
        })
    );
    // The same request to another engine, on the same table imported directly.
    let mut engine = Engine::new();
    engine
        .execute(
            "data.import",
            json!({ "name": "theophylline_pop", "csv": demo_csv() }),
        )
        .unwrap();
    let direct = engine.execute("pop.fit", run.request.clone()).unwrap();
    let ours = without_analysis(run.answer.clone());
    let theirs = without_analysis(direct.clone());
    assert_eq!(
        serde_json::to_string(&ours).unwrap(),
        serde_json::to_string(&theirs).unwrap()
    );

    // Every number of the tables is the engine's, to the bit.
    let order = ["cl", "v", "ka"];
    let s = pop::summary(&run.answer, &order);
    let bits = |x: Option<f64>| x.map(f64::to_bits);
    let at = |path: &str| direct.pointer(path).and_then(Value::as_f64);
    let names: Vec<&str> = s.typical.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, order);
    for e in &s.typical {
        assert_eq!(bits(e.value), bits(at(&format!("/estimate/{}", e.name))));
        assert_eq!(bits(e.se), bits(at(&format!("/se/{}", e.name))));
    }
    for (i, v) in s.variability.iter().enumerate() {
        assert_eq!(v.name, order[i]);
        for (got, path) in [
            (v.variance, format!("/estimate/omega_diagonal/{}", v.name)),
            (v.variance_se, format!("/se/omega_diagonal/{}", v.name)),
            (v.sd, format!("/estimate/omega_sd/{}", v.name)),
            (v.sd_se, format!("/se/omega_sd/{}", v.name)),
            (v.shrinkage, format!("/eta_shrinkage/{i}")),
        ] {
            assert_eq!(bits(got), bits(at(&path)), "{path}");
        }
    }
    assert_eq!(s.residual.len(), 1);
    assert_eq!(bits(s.residual[0].value), bits(at("/estimate/xi/b")));
    assert_eq!(bits(s.residual[0].se), bits(at("/se/xi/b")));
    for (got, path) in [
        (s.eps_shrinkage, "/eps_shrinkage"),
        (s.ofv, "/ofv"),
        (s.aic, "/aic"),
        (s.bic, "/bic"),
    ] {
        assert_eq!(bits(got), bits(at(path)), "{path}");
    }
    assert_eq!((s.n_subjects, s.n_observations), (Some(12), Some(120)));
    assert_eq!(s.status, "converged");
    assert_eq!(s.iterations, direct["iterations"].as_u64());

    // The result of the demo (the brief's figures, to their printed digits).
    let close = |x: Option<f64>, want: f64, tol: f64| {
        let x = x.unwrap();
        assert!((x - want).abs() <= tol, "{x} against {want}");
    };
    close(s.typical[0].value, 2.786, 5e-4);
    close(s.typical[1].value, 32.32, 5e-3);
    close(s.typical[2].value, 1.484, 5e-4);
    close(s.variability[0].variance, 0.0591, 5e-5);
    close(s.variability[1].variance, 0.0163, 5e-5);
    close(s.variability[2].variance, 0.418, 5e-4);
    close(s.residual[0].value, 0.1546, 5e-5);
    close(s.ofv, 346.29, 5e-3);
    close(s.aic, 360.29, 5e-3);
    close(s.bic, 379.80, 5e-3);
    close(s.variability[0].shrinkage, 0.003, 5e-4);
    close(s.variability[1].shrinkage, 0.147, 5e-4);
    close(s.variability[2].shrinkage, 0.033, 5e-4);
    close(s.eps_shrinkage, 0.099, 5e-4);

    // The wall time is the window's measure, kept beside the result and not in the analysis.
    assert_eq!(run.wall_seconds, Some(0.25));
    let id = app.pop_page().unwrap().analysis.unwrap();
    let stored = app
        .engine_mut()
        .execute("analysis.get", json!({ "analysis": id }))
        .unwrap();
    assert_eq!(
        serde_json::to_string(&without_analysis(stored["result"].clone())).unwrap(),
        serde_json::to_string(&with_kind(theirs)).unwrap()
    );

    // What the screen shows is the engine's number written by `fmt`.
    let mut h = harness(app);
    h.run();
    for x in [
        at("/estimate/cl"),
        at("/estimate/v"),
        at("/estimate/omega_diagonal/ka"),
        at("/estimate/xi/b"),
        at("/ofv"),
        at("/bic"),
        at("/eps_shrinkage"),
    ] {
        let text = fmt::number(x.unwrap());
        assert!(labels(&h, &text) >= 1, "{text} is not on the screen");
    }
    assert!(labels(&h, "in validation") == 1);
    assert!(labels(&h, "·  250 ms") == 1);
    assert!(labels(&h, "Converged") == 1);
}

#[test]
fn the_second_look_appears_for_the_reference_case_and_not_for_another_fit() {
    let app = run_demo();
    let look = run_of(&app).second_look.clone().unwrap();
    assert_eq!(look.case, "theoph_proportional");
    assert_eq!(run_of(&app).other_data_case, None);
    let mut h = harness(app);
    h.run();
    assert_eq!(
        labels(&h, "Second look in R"),
        2,
        "the heading and its link"
    );
    assert_eq!(labels(&h, "nlme 3.1.168 (Lindstrom-Bates)"), 1);
    assert_eq!(labels(&h, "saemix 3.5 (SAEM)"), 1);
    // nlme's Ω of ka, by its name `lka`, as the file writes it.
    assert!(labels(&h, &fmt::number(0.381401388765892)) >= 1);
    assert_eq!(h.query_all_by_label_contains(NO_LOOK).count(), 0);

    // The additive model on the whole table (the 12 samples at time 0 kept: 132 observations).
    let mut app = imported("theoph.csv", THEOPH);
    app.perform(vec![Action::NewPopFit]);
    if let Some(page) = app.state.pop.as_mut() {
        page.error_model = "additive".to_owned();
    }
    app.perform(vec![Action::RunPopFit]);
    let run = run_of(&app);
    assert_eq!(run.answer["n_observations"], 132);
    assert_eq!(run.second_look, None);
    assert_eq!(run.other_data_case.as_deref(), Some("theoph_additive"));
    let mut h = harness(app);
    h.run();
    assert_eq!(labels(&h, "Second look in R"), 0);
    assert_eq!(
        h.query_all_by_label_contains(&no_look_line("theoph_additive"))
            .count(),
        1
    );
}

const NO_LOOK: &str = "No second look in R exists";

fn no_look_line(case: &str) -> String {
    format!(
        "No second look in R exists for this data: R was run with this model, error model and random effects on the data of reference case {case} only."
    )
}

#[test]
fn a_sheet_with_other_samples_gets_no_second_look_and_says_so() {
    let csv = demo_csv();
    let changed = csv.replace("1,0.25,2.84,,0,79.6", "1,0.25,2.85,,0,79.6");
    assert_ne!(changed, csv);
    let mut app = imported("theoph_changed.csv", &changed);
    app.perform(vec![Action::NewPopFit, Action::RunPopFit]);
    let run = run_of(&app);
    assert_eq!(run.answer["n_subjects"], 12);
    assert_eq!(run.answer["n_observations"], 120);
    assert_eq!(run.second_look, None);
    assert_eq!(run.other_data_case.as_deref(), Some("theoph_proportional"));
    let mut h = harness(app);
    h.run();
    assert_eq!(labels(&h, "Second look in R"), 0);
    assert_eq!(
        h.query_all_by_label_contains(&no_look_line("theoph_proportional"))
            .count(),
        1
    );
}

#[test]
fn a_stored_fit_on_data_edited_since_shows_no_second_look_until_run_again() {
    let mut app = run_demo();
    let id = app.pop_page().unwrap().analysis.unwrap();
    app.perform(vec![
        Action::SetCell {
            worksheet: 1,
            row: 1,
            column: "DV".to_owned(),
            text: "2.85".to_owned(),
        },
        Action::Select(Selection::Analysis(id)),
    ]);
    let run = run_of(&app);
    assert_eq!(
        (run.second_look.is_some(), &run.other_data_case),
        (false, &None)
    );
    app.perform(vec![Action::RunAgain(id)]);
    let run = run_of(&app);
    assert_eq!(run.second_look, None);
    assert_eq!(run.other_data_case.as_deref(), Some("theoph_proportional"));
}

#[test]
fn a_refusal_says_what_to_change_and_stores_nothing() {
    let mut app = with_demo();
    app.perform(vec![Action::NewPopFit]);
    if let Some(page) = app.state.pop.as_mut() {
        // With two compartments the engine computes no starting value.
        page.set_model("pk2.oral_1");
        page.set_random_effect("ka", false);
        for (name, value) in [("cl", "3"), ("vc", "30"), ("q", "2"), ("vp", "20")] {
            page.initial.insert(name.to_owned(), value.to_owned());
        }
        assert_eq!(page.missing_values(), ["ka"]);
    }
    app.perform(vec![Action::RunPopFit]);
    let page = app.pop_page().unwrap();
    let error = page.error.clone().unwrap();
    assert!(
        error.contains("ka") && error.contains("give its value"),
        "{error}"
    );
    assert!(page.run.is_none() && page.analysis.is_none());
    assert!(app.overview.analyses.is_empty());
    assert_eq!(app.state.selection, Selection::NewPopFit);
    // A starting value that is not a number is refused by the page, before the engine.
    if let Some(page) = app.state.pop.as_mut() {
        page.initial.insert("ka".to_owned(), "fast".to_owned());
    }
    app.perform(vec![Action::RunPopFit]);
    assert!(
        app.pop_page()
            .unwrap()
            .error
            .clone()
            .unwrap()
            .contains("fast")
    );
    let mut h = harness(app);
    h.run();
}

#[test]
fn a_stored_fit_opens_with_its_result_and_the_palette_offers_a_new_one() {
    let mut app = run_demo();
    let id = app.pop_page().unwrap().analysis.unwrap();
    let before = pop::summary(&run_of(&app).answer, &["cl", "v", "ka"]);
    // Away to the worksheet, a new page, then back to the analysis from the tree.
    app.perform(vec![
        Action::Select(Selection::Worksheet(1)),
        Action::NewPopFit,
    ]);
    assert!(app.pop_page().unwrap().run.is_none());
    app.perform(vec![Action::Select(Selection::Analysis(id))]);
    let page = app.pop_page().unwrap();
    assert_eq!(page.analysis, Some(id));
    assert_eq!(
        (page.model.as_str(), page.error_model.as_str()),
        ("pk1.oral_1", "proportional")
    );
    let run = run_of(&app);
    assert_eq!(run.wall_seconds, None);
    assert_eq!(pop::summary(&run.answer, &["cl", "v", "ka"]), before);
    assert_eq!(
        run.second_look.as_ref().map(|l| l.case.as_str()),
        Some("theoph_proportional")
    );
    // The palette.
    let entries = app.palette_entries();
    let entry = entries.iter().find(|e| e.key == "ui:new_pop_fit").unwrap();
    assert!(entry.label.starts_with("New population fit"));
    assert_eq!(entry.action, Action::NewPopFit);
    let command = entries.iter().find(|e| e.key == "cmd:pop.fit").unwrap();
    assert_eq!(command.action, Action::NewPopFit);
    app.perform(vec![Action::PaletteRun("ui:new_pop_fit".to_owned())]);
    assert_eq!(app.state.selection, Selection::NewPopFit);
    // The state of the page is data.
    let text = serde_json::to_string(&app.state).unwrap();
    let back: crate::app::UiState = serde_json::from_str(&text).unwrap();
    assert_eq!(back.pop.map(|p| p.model), Some("pk1.oral_1".to_owned()));
}

#[test]
fn a_saem_fit_made_outside_the_page_runs_again_with_another_method_and_back() {
    let mut app = with_demo();
    let made = app
        .engine_mut()
        .execute(
            "pop.fit",
            json!({
                "worksheet": 1, "model": "pk1.oral_1", "random_effects": ["cl", "v", "ka"],
                "error_model": "proportional",
                "options": { "method": "saem", "seed": 42,
                             "saem": { "k1": 20, "k2": 10, "is_draws": 200 } },
            }),
        )
        .unwrap();
    app.refresh_overview();
    let id = made["analysis"].as_u64().unwrap();
    app.perform(vec![Action::Select(Selection::Analysis(id))]);
    for method in ["foce_i", "saem"] {
        app.state.pop.as_mut().unwrap().method = method.to_owned();
        app.perform(vec![Action::RunPopFit]);
        let run = run_of(&app);
        assert_eq!(run.answer["method"], method);
        assert_eq!(
            run.request["options"].get("seed").is_some(),
            method == "saem"
        );
    }
    // The same seed and options: the same answer as the fit made outside.
    assert_eq!(run_of(&app).answer["ofv"], made["ofv"]);
}

#[test]
fn run_again_on_a_fit_made_outside_the_page_runs_the_same_fit() {
    let mut app = with_demo();
    // A fit made through the engine, as the CLI or MCP make one, with what the page does not edit.
    let made = app
        .engine_mut()
        .execute(
            "pop.fit",
            json!({
                "worksheet": 1, "model": "pk1.oral_1", "random_effects": ["cl", "v", "ka"],
                "error_model": "proportional",
                "bounds": { "cl": { "lower": 0.5 } },
                "options": { "method": "foce_i", "exclude_subjects": ["12"] },
            }),
        )
        .unwrap();
    assert_eq!(made["n_subjects"], 11);
    let id = made["analysis"].as_u64().unwrap();
    app.refresh_overview();
    app.perform(vec![Action::Select(Selection::Analysis(id))]);
    let page = app.pop_page().unwrap();
    assert_eq!(page.analysis, Some(id));
    assert_eq!(
        page.kept_summary().as_deref(),
        Some("bounds (cl), options.exclude_subjects")
    );
    // Run again from the page: the same fit, not a fit of the 12 subjects without the bound.
    app.perform(vec![Action::RunPopFit]);
    let run = run_of(&app);
    assert_eq!(run.request["options"]["exclude_subjects"], json!(["12"]));
    assert_eq!(run.request["bounds"]["cl"]["lower"], 0.5);
    assert_eq!(run.answer["n_subjects"], 11);
    assert_eq!(
        pop::summary(&run.answer, &["cl", "v", "ka"]),
        pop::summary(&made, &["cl", "v", "ka"])
    );
    let view = app
        .engine_mut()
        .execute("analysis.get", json!({ "analysis": id }))
        .unwrap();
    assert_eq!(view["spec"]["options"]["exclude_subjects"], json!(["12"]));
    // The page says what it sends without showing it.
    let mut h = harness(app);
    h.run_steps(3);
    assert_eq!(
        labels(
            &h,
            "Also sent as stored, set outside this page: bounds (cl), options.exclude_subjects."
        ),
        1
    );
}

fn indometh_app() -> UiApp {
    let mut app = UiApp::new();
    app.set_stopwatch(ticking);
    app.load_csv("indometh.csv", INDOMETH.as_bytes());
    app.perform(vec![Action::ImportConfirm]);
    assert_eq!(
        app.overview.worksheets[0].subjects.len(),
        6,
        "{:?}",
        app.notice_text()
    );
    app
}

const NO_DURATION: &str =
    "No infusion duration: type the duration of the infusion, held for every subject.";

#[test]
fn an_infusion_on_a_worksheet_without_durations_asks_for_one_and_runs_with_it() {
    let mut app = indometh_app();
    app.perform(vec![Action::NewPopFit]);
    if let Some(page) = app.state.pop.as_mut() {
        page.set_model("pk1.iv_infusion");
    }
    app.perform(vec![Action::RunPopFit]);
    let page = app.pop_page().unwrap();
    assert_eq!(page.error.as_deref(), Some(NO_DURATION));
    assert!(page.run.is_none());
    assert!(app.overview.analyses.is_empty());
    assert!(
        !app.engine()
            .history()
            .entries()
            .iter()
            .any(|e| e.command == "pop.fit")
    );
    let mut h = harness(app);
    h.run_steps(3);
    assert_eq!(labels(&h, "Infusion duration"), 1);
    assert_eq!(labels(&h, NO_DURATION), 1);

    let mut app = indometh_app();
    let made = app
        .engine_mut()
        .execute(
            "pop.fit",
            json!({
                "worksheet": 1, "model": "pk1.iv_infusion", "random_effects": ["cl", "v"],
                "initial": { "cl": 10.0, "v": 15.0 }, "omega": [[0.1, 0.0], [0.0, 0.1]],
                "error_model": "additive", "error_init": [0.1], "fixed": { "dur": 0.25 },
                "options": { "method": "fo", "evaluate_only": true },
            }),
        )
        .unwrap();
    assert_eq!(made["status"], "evaluated");
    let id = made["analysis"].as_u64().unwrap();
    app.refresh_overview();
    app.perform(vec![Action::Select(Selection::Analysis(id))]);
    let page = app.pop_page().unwrap();
    assert_eq!(page.duration, "0.25");
    assert_eq!(
        page.kept_summary().as_deref(),
        Some("error_init, omega, options.evaluate_only")
    );
    app.perform(vec![Action::RunPopFit]);
    let run = run_of(&app);
    assert_eq!(run.request["fixed"], json!({ "dur": 0.25 }));
    assert_eq!(without_analysis(run.answer.clone()), without_analysis(made));
}

/// Three subjects given an infusion of 100 over 1, 2 and 4: clearances 10, 12 and 9, volume 20,
/// one-compartment closed form, each value multiplied by 1.05 or 0.95 in turn. `third` is the
/// duration written for subject 3.
fn infusion_csv(third: &str) -> String {
    let mut out = String::from("ID,TIME,DV,AMT,DUR,EVID\n");
    for (id, cl, dur) in [("1", 10.0, 1.0), ("2", 12.0, 2.0), ("3", 9.0, 4.0_f64)] {
        let written = if id == "3" {
            third.to_owned()
        } else {
            dur.to_string()
        };
        out.push_str(&format!("{id},0,,100,{written},1\n"));
        let k: f64 = cl / 20.0;
        for (i, t) in [0.5, 1.0, 2.0, 3.0, 4.0, 6.0, 8.0, 10.0_f64]
            .into_iter()
            .enumerate()
        {
            let end = t.min(dur);
            let c = 100.0 / dur / cl * (1.0 - (-k * end).exp()) * (-k * (t - end)).exp();
            let c = c * if i % 2 == 0 { 1.05 } else { 0.95 };
            out.push_str(&format!("{id},{t},{c:.6},,,0\n"));
        }
    }
    out
}

fn infusion_app(third: &str) -> UiApp {
    let mut app = UiApp::new();
    app.load_csv("infusion.csv", infusion_csv(third).as_bytes());
    app.perform(vec![Action::ImportConfirm]);
    assert_eq!(app.overview.worksheets[0].subjects, ["1", "2", "3"]);
    app
}

fn infusion_fit(app: &mut UiApp) {
    app.perform(vec![Action::NewPopFit]);
    if let Some(page) = app.state.pop.as_mut() {
        page.set_model("pk1.iv_infusion");
        page.method = "fo".to_owned();
        page.initial = [("cl", "10"), ("v", "20")]
            .map(|(k, x)| (k.to_owned(), x.to_owned()))
            .into();
    }
}

#[test]
fn an_empty_duration_leaves_each_subject_the_one_of_its_dose_row() {
    let mut app = infusion_app("4");
    infusion_fit(&mut app);
    let page = app.pop_page().unwrap();
    assert!(page.takes_duration() && !page.duration_missing());
    assert_eq!(page.file_durations.text(), "1 to 4");
    app.perform(vec![Action::RunPopFit]);
    let run = run_of(&app);
    assert!(run.request.get("fixed").is_none(), "{}", run.request);
    // The same request on another engine, and the durations matter: 1 for all is another fit.
    let mut engine = Engine::new();
    let made = |engine: &mut Engine, params: Value| {
        without_analysis(engine.execute("pop.fit", params).unwrap())
    };
    engine
        .execute(
            "data.import",
            json!({ "name": "infusion", "csv": infusion_csv("4") }),
        )
        .unwrap();
    let own = made(&mut engine, run.request.clone());
    assert_eq!(without_analysis(run.answer.clone()), own);
    let mut same = run.request.clone();
    same["fixed"] = json!({ "dur": 1.0 });
    assert_ne!(made(&mut engine, same)["ofv"], own["ofv"]);

    let mut h = harness(app);
    h.run_steps(3);
    assert_eq!(
        labels(&h, "empty: each subject's own, from its dose row (1 to 4)"),
        1
    );
}

#[test]
fn a_typed_duration_says_that_it_replaces_the_dose_rows() {
    let mut app = infusion_app("4");
    infusion_fit(&mut app);
    if let Some(page) = app.state.pop.as_mut() {
        page.duration = "2".to_owned();
    }
    assert_eq!(
        app.pop_page().unwrap().params().unwrap()["fixed"],
        json!({ "dur": 2.0 })
    );
    let mut h = harness(app);
    h.run_steps(3);
    assert_eq!(
        labels(&h, "replaces the durations of the dose rows (1 to 4)"),
        1
    );
}

#[test]
fn a_dose_row_without_duration_is_named_unless_its_subject_is_excluded() {
    let mut app = infusion_app("0");
    infusion_fit(&mut app);
    app.perform(vec![Action::RunPopFit]);
    let page = app.pop_page().unwrap();
    assert!(page.duration_missing() && page.run.is_none());
    let error = page.error.clone().unwrap();
    assert!(
        error.contains("for 1 subject(s) (the first is 3)"),
        "{error}"
    );
    if let Some(page) = app.state.pop.as_mut() {
        page.kept
            .insert("options".to_owned(), json!({ "exclude_subjects": ["3"] }));
    }
    app.perform(vec![Action::RunPopFit]);
    let run = run_of(&app);
    assert!(run.request.get("fixed").is_none());
    assert_eq!(run.answer["n_subjects"], 2);
}

#[test]
fn the_individual_fit_follows_the_duration_of_the_dose_row() {
    let mut app = infusion_app("4");
    app.perform(vec![Action::NewFit]);
    let set = |app: &mut UiApp, change: &dyn Fn(&mut crate::fit::FitPage)| {
        change(app.state.fit.as_mut().unwrap());
        app.perform(vec![Action::FitChanged { regenerate: true }]);
        app.state.fit.as_ref().unwrap().duration
    };
    let infusion = |p: &mut crate::fit::FitPage| p.input = crate::modelinfo::Input::Infusion;
    assert_eq!(set(&mut app, &infusion), 1.0);
    assert_eq!(set(&mut app, &|p| p.subject = "2".to_owned()), 2.0);
    // A typed value stays, also for another subject.
    assert_eq!(set(&mut app, &|p| p.type_duration(3.0)), 3.0);
    assert_eq!(set(&mut app, &|p| p.subject = "3".to_owned()), 3.0);
    assert_eq!(set(&mut app, &|p| p.type_duration(4.0)), 4.0);
    app.perform(vec![Action::RunFit]);
    let page = app.state.fit.as_ref().unwrap();
    let id = page.analysis.unwrap_or_else(|| panic!("{:?}", page.error));
    let view = app
        .engine_mut()
        .execute("analysis.get", json!({ "analysis": id }))
        .unwrap();
    assert_eq!(view["spec"]["options"]["fixed"], json!({ "dur": 4.0 }));
    // It stays even after a subject whose dose row gives the same value.
    assert_eq!(set(&mut app, &|p| p.subject = "1".to_owned()), 4.0);
    assert_eq!(set(&mut app, &|p| p.use_file_duration()), 1.0);
    // Typing the value that an untouched field would show is a choice too.
    assert_eq!(set(&mut app, &|p| p.type_duration(1.0)), 1.0);
    assert_eq!(set(&mut app, &|p| p.subject = "2".to_owned()), 1.0);
    // A stored fit keeps the duration it was run with; one stored without it takes the file's.
    for (fixed, shown) in [(json!({ "dur": 1.0 }), 1.0), (json!({}), 4.0)] {
        let made = app
            .engine_mut()
            .execute(
                "fit.run",
                json!({ "worksheet": 1, "subject": "3", "model": "pk1.iv_infusion",
                    "initial": { "cl": 9.0, "v": 20.0 }, "options": { "fixed": fixed } }),
            )
            .unwrap();
        let id = made["id"].as_u64().unwrap();
        app.refresh_overview();
        app.perform(vec![Action::Select(Selection::Analysis(id))]);
        let page = app.state.fit.as_ref().unwrap();
        assert_eq!((page.duration, page.file_duration), (shown, Some(4.0)));
    }
}

#[test]
fn the_nca_takes_the_infusion_of_the_dose_row_until_another_route_is_chosen() {
    use crate::nca::RouteChoice::{Extravascular, IvInfusion};
    let mut app = infusion_app("4");
    app.perform(vec![Action::NewAnalysis]);
    let route = |app: &UiApp| {
        let p = app.nca_page().unwrap();
        assert!(p.error.is_none(), "{:?}", p.error);
        (p.route, p.infusion_duration)
    };
    assert_eq!(route(&app), (IvInfusion, 1.0));
    app.state.nca.as_mut().unwrap().subject = "2".to_owned();
    app.perform(vec![Action::RunNca]);
    assert_eq!(route(&app), (IvInfusion, 2.0));
    let page = app.state.nca.as_mut().unwrap();
    (page.route, page.route_chosen) = (Extravascular, true);
    app.perform(vec![Action::RunNca]);
    assert_eq!(route(&app).0, Extravascular);
    let id = app.nca_page().unwrap().analysis.unwrap();
    app.perform(vec![
        Action::Select(Selection::Worksheet(1)),
        Action::Select(Selection::Analysis(id)),
        Action::RunNca,
    ]);
    assert_eq!(route(&app).0, Extravascular);
}

/// Writes the duration of the dose row of a subject, as the grid does.
fn set_dose_duration(app: &mut UiApp, subject: &str, text: &str) {
    let row = infusion_csv("4")
        .lines()
        .skip(1)
        .position(|l| l.starts_with(&format!("{subject},")) && l.contains(",100,"))
        .unwrap();
    let column = infusion_csv("4")
        .lines()
        .next()
        .and_then(|h| h.split(',').find(|c| c.eq_ignore_ascii_case("dur")))
        .unwrap()
        .to_owned();
    app.perform(vec![Action::SetCell {
        worksheet: 1,
        row,
        column,
        text: text.to_owned(),
    }]);
    assert!(app.rejected.is_none());
}

#[test]
fn a_chosen_route_stays_from_subject_to_subject_and_when_the_analysis_is_opened_again() {
    use crate::nca::RouteChoice::{Extravascular, IvInfusion};
    // Subject 1 has no duration: extravascular chosen there is also what the page shows untouched.
    let mut app = infusion_app("4");
    set_dose_duration(&mut app, "1", "0");
    app.perform(vec![Action::NewAnalysis]);
    let page = app.state.nca.as_mut().unwrap();
    assert_eq!((page.route, page.file_duration), (Extravascular, None));
    page.route_chosen = true;
    app.perform(vec![Action::RunNca]);
    let id = app.nca_page().unwrap().analysis.unwrap();
    app.perform(vec![
        Action::Select(Selection::Worksheet(1)),
        Action::Select(Selection::Analysis(id)),
    ]);
    for subject in ["2", "3"] {
        app.state.nca.as_mut().unwrap().subject = subject.to_owned();
        app.perform(vec![Action::RunNca]);
        assert_eq!(app.nca_page().unwrap().route, Extravascular);
    }
    app.state.nca.as_mut().unwrap().use_file_route();
    app.perform(vec![Action::RunNca]);
    let page = app.nca_page().unwrap();
    assert_eq!((page.route, page.infusion_duration), (IvInfusion, 4.0));
    // What follows the dose row is stored as such, and still follows when opened again.
    app.perform(vec![
        Action::Select(Selection::Worksheet(1)),
        Action::Select(Selection::Analysis(id)),
    ]);
    let page = app.nca_page().unwrap();
    assert!(page.route_from_file());
    assert_eq!((page.route, page.infusion_duration), (IvInfusion, 4.0));
}

#[test]
fn a_duration_edited_in_the_worksheet_is_the_one_the_pages_use() {
    // The infusion duration that the stored analysis is computed with, against a run that is told.
    let mut app = infusion_app("4");
    app.perform(vec![Action::NewAnalysis]);
    let id = app.nca_page().unwrap().analysis.unwrap();
    set_dose_duration(&mut app, "1", "3");
    assert_eq!(app.nca_page().unwrap().infusion_duration, 3.0);
    app.perform(vec![Action::RunAgain(id)]);
    let page = app.nca_page().unwrap();
    assert!(page.route_from_file() && page.infusion_duration == 3.0);
    let result = |app: &mut UiApp, command: &str, params: Value| {
        app.engine_mut().execute(command, params).unwrap()
    };
    let got = result(&mut app, "analysis.get", json!({ "analysis": id }));
    let route = json!({ "iv_infusion": { "duration": 3.0 } });
    let told = result(
        &mut app,
        "nca.run",
        json!({ "worksheet": 1, "subject": "1", "route": route }),
    );
    assert_eq!(got["result"], told["result"]);
    assert!(got["result"].to_string().contains("\"duration\":3.0"));

    app.perform(vec![Action::NewFit]);
    app.state.fit.as_mut().unwrap().input = crate::modelinfo::Input::Infusion;
    app.perform(vec![Action::FitChanged { regenerate: true }]);
    assert_eq!(app.fit_page().unwrap().duration, 3.0);
    set_dose_duration(&mut app, "1", "2");
    assert_eq!(app.fit_page().unwrap().duration, 2.0);
    app.perform(vec![Action::RunFit]);
    let page = app.fit_page().unwrap();
    let (id, model) = (page.analysis.unwrap(), page.model().id);
    let initial = json!(page.initial);
    let got = result(&mut app, "analysis.get", json!({ "analysis": id }));
    let told = result(
        &mut app,
        "fit.run",
        json!({ "worksheet": 1, "subject": "1", "model": model, "initial": initial,
            "options": { "fixed": { "dur": 2.0 } } }),
    );
    let parameters = |v: &Value| {
        crate::model::FitView::from_value(v)
            .unwrap()
            .ok()
            .unwrap()
            .parameters
            .clone()
    };
    assert_eq!(parameters(&got), parameters(&told));
}

#[test]
fn the_fit_button_starts_a_fit_that_follows_the_dose_row() {
    let mut app = infusion_app("4");
    app.perform(vec![Action::NewFit]);
    app.state.fit.as_mut().unwrap().input = crate::modelinfo::Input::Infusion;
    app.perform(vec![Action::FitChanged { regenerate: true }]);
    let page = app.fit_page().unwrap();
    assert!(page.duration_from_file());
    assert_eq!(page.preview.error, None);
    // The objective at the starting values is that of the same duration typed.
    let followed = page.preview.wrss;
    assert!(followed.is_some());
    app.state.fit.as_mut().unwrap().type_duration(1.0);
    app.perform(vec![Action::FitChanged { regenerate: false }]);
    assert_eq!(app.fit_page().unwrap().preview.wrss, followed);
    app.state.fit.as_mut().unwrap().use_file_duration();
    let mut h = harness(app);
    h.run_steps(3);
    h.get_by_label("Fit the model").click();
    h.run_steps(3);
    let page = h.state().fit_page().unwrap();
    assert!(
        page.analysis.is_some() && page.ok().is_some(),
        "{:?}",
        page.error
    );
}

#[test]
fn a_run_of_an_analysis_that_holds_its_route_or_duration_shows_them_as_held() {
    use crate::nca::RouteChoice::Extravascular;
    let mut app = infusion_app("4");
    set_dose_duration(&mut app, "1", "0");
    app.perform(vec![Action::NewAnalysis]);
    let id = app.nca_page().unwrap().analysis.unwrap();
    set_dose_duration(&mut app, "1", "2");
    app.perform(vec![Action::RunAgain(id)]);
    let page = app.nca_page().unwrap();
    assert_eq!((page.route, page.file_duration), (Extravascular, Some(2.0)));
    assert!(!page.route_from_file());

    set_dose_duration(&mut app, "1", "0");
    app.perform(vec![Action::NewFit]);
    app.state.fit.as_mut().unwrap().input = crate::modelinfo::Input::Infusion;
    app.perform(vec![
        Action::FitChanged { regenerate: true },
        Action::RunFit,
    ]);
    let id = app.fit_page().unwrap().analysis.unwrap();
    set_dose_duration(&mut app, "1", "2");
    app.perform(vec![Action::RunAgain(id)]);
    let page = app.fit_page().unwrap();
    assert_eq!((page.duration, page.file_duration), (1.0, Some(2.0)));
    assert!(!page.duration_from_file());
    // The curve and the objective are those of the duration shown.
    let shown = page.preview.wrss;
    app.perform(vec![Action::FitChanged { regenerate: false }]);
    assert_eq!(app.fit_page().unwrap().preview.wrss, shown);
}

#[test]
fn a_run_of_the_stored_analysis_leaves_what_was_typed_since() {
    let mut app = infusion_app("4");
    app.perform(vec![Action::NewFit]);
    app.state.fit.as_mut().unwrap().input = crate::modelinfo::Input::Infusion;
    app.perform(vec![
        Action::FitChanged { regenerate: true },
        Action::RunFit,
    ]);
    let id = app.fit_page().unwrap().analysis.unwrap();
    // Untouched on another subject, the page keeps following that subject's dose row.
    app.state.fit.as_mut().unwrap().subject = "3".to_owned();
    app.perform(vec![
        Action::FitChanged { regenerate: true },
        Action::RunAgain(id),
    ]);
    let page = app.fit_page().unwrap();
    assert!(page.duration_from_file() && page.duration == 4.0);
    for subject in ["1", "3"] {
        let page = app.state.fit.as_mut().unwrap();
        page.subject = subject.to_owned();
        page.type_duration(3.0);
        app.perform(vec![
            Action::FitChanged { regenerate: true },
            Action::RunAgain(id),
        ]);
        let page = app.fit_page().unwrap();
        assert!(page.duration_typed && page.duration == 3.0);
    }
}

#[test]
fn picking_the_route_already_shown_is_a_choice() {
    let mut app = infusion_app("4");
    set_dose_duration(&mut app, "1", "0");
    app.perform(vec![Action::NewAnalysis]);
    let mut h = harness(app);
    h.run_steps(3);
    let label = "Extravascular (oral, other)";
    // The lists have no name of their own: open each until the routes show.
    for n in 0..h.get_all_by_role(egui::accesskit::Role::ComboBox).count() {
        h.get_all_by_role(egui::accesskit::Role::ComboBox)
            .nth(n)
            .unwrap()
            .click();
        h.run_steps(3);
        if h.query_by_label("IV bolus").is_some() {
            break;
        }
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
    }
    assert!(!h.state().nca_page().unwrap().route_chosen);
    h.get_by_label(label).click();
    h.run_steps(3);
    assert!(h.state().nca_page().unwrap().route_chosen);
}

#[test]
fn a_stored_population_fit_that_estimates_the_duration_still_does_on_its_page() {
    let mut app = infusion_app("4");
    let answer = app
        .engine_mut()
        .execute(
            "pop.fit",
            json!({ "worksheet": 1, "model": "pk1.iv_infusion", "error_model": "additive",
                "random_effects": ["cl", "v"], "initial": { "cl": 10.0, "v": 20.0, "dur": 2.0 }, "omega": [[0.04, 0.0], [0.0, 0.04]], "error_init": [0.2],
                "options": { "method": "fo" } }),
        )
        .unwrap();
    let id = answer["analysis"].as_u64().unwrap();
    app.refresh_overview();
    app.perform(vec![Action::Select(Selection::Analysis(id))]);
    let page = app.pop_page().unwrap();
    assert!(page.estimates_duration() && !page.duration_missing());
    assert_eq!(page.params().unwrap()["initial"]["dur"], 2.0);
    assert!(page.kept_summary().unwrap().contains("initial (dur)"));
    // A typed duration replaces it, and another model forgets it.
    let page = app.state.pop.as_mut().unwrap();
    page.duration = "2".to_owned();
    page.kept
        .insert("bounds".to_owned(), json!({ "dur": { "upper": 5.0 } }));
    let params = page.params().unwrap();
    assert_eq!(params["fixed"]["dur"], 2.0);
    assert!(params["bounds"].get("dur").is_none());
    assert!(params["initial"].get("dur").is_none());
    page.duration.clear();
    page.set_model("pk1.oral_0");
    assert!(!page.estimates_duration());
}

#[test]
fn a_new_project_leaves_no_population_page_behind() {
    let mut app = run_demo();
    app.perform(vec![Action::NewProject, Action::GuardDiscard]);
    assert!(app.overview.worksheets.is_empty() && app.overview.analyses.is_empty());
    assert!(app.pop_page().is_none());
    app.load_csv("theophylline_pop.csv", demo_csv().as_bytes());
    app.perform(vec![Action::ImportConfirm, Action::NewAnalysis]);
    assert!(app.pop_page().is_none());
    assert!(app.nca_page().is_some());
    let mut h = harness(app);
    h.run();
}

#[test]
fn every_part_draws_after_fo_in_both_themes_and_both_axes() {
    let mut app = with_demo();
    app.perform(vec![Action::NewPopFit]);
    if let Some(page) = app.state.pop.as_mut() {
        page.method = "fo".to_owned();
    }
    app.perform(vec![Action::RunPopFit]);
    let run = run_of(&app);
    assert_eq!(run.answer["method"], "fo");
    let subjects = pop::subjects(&run.answer);
    // So that the check of IPRED below is not true of an empty list.
    assert_eq!(
        subjects.iter().map(|s| s.observations.len()).sum::<usize>(),
        120
    );
    assert!(
        subjects
            .iter()
            .all(|s| s.observations.iter().all(|o| o.ipred.is_none()))
    );
    let mut h = harness(app);
    for (dark, log) in [(false, false), (true, true), (false, true)] {
        h.state_mut().state.mode = if dark {
            crate::theme::ThemeMode::Dark
        } else {
            crate::theme::ThemeMode::Light
        };
        h.state_mut().state.log_axis = log;
        if let Some(page) = h.state_mut().state.pop.as_mut() {
            page.jump = Some(pop::Section::Individual);
        }
        h.run();
    }
    assert!(h.get_all_by_label("No individual prediction after FO (it fits with η = 0): run FOCE or FOCEI for this plot.").count() == 3);
}
