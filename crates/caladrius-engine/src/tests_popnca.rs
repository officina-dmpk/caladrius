//! Integration tests for `popnca.run`: CSV/Event import -> `popnca.run` -> `analysis.get` ->
//! `analysis.run` -> `export.table` -> `project.save` -> `project.replay`, plus validation,
//! units, BLQ preservation, and bit-level invariances.

use caladrius_testkit::Tolerance;
use serde_json::{Value, json};

use crate::replay::{Report, Verdict};
use crate::schema::validate;
use crate::*;

fn ok(engine: &mut Engine, id: &str, params: Value) -> Value {
    match engine.execute(id, params) {
        Ok(v) => v,
        Err(e) => panic!("{id} failed: {e}"),
    }
}

fn err(engine: &mut Engine, id: &str, params: Value) -> CommandError {
    match engine.execute(id, params) {
        Ok(v) => panic!("{id} should have failed, gave {v}"),
        Err(e) => e,
    }
}

fn assert_valid(id: &str, instance: &Value) {
    let schema = describe()
        .into_iter()
        .find(|c| c.id == id)
        .map(|c| c.result_schema)
        .unwrap();
    if let Err(why) = validate::check(&schema, &schema, instance) {
        panic!("{id}: {why}\ninstance: {instance}");
    }
}

fn replay_of(document: &Value) -> Report {
    let mut verifier = Engine::new();
    let answer = ok(
        &mut verifier,
        "project.replay",
        json!({ "text": document.to_string() }),
    );
    serde_json::from_value(answer).unwrap()
}

fn annexe_a_iv_csv() -> &'static str {
    "Subject,Time (h),Conc (mg/L),Dose (mg)\n\
S1,0.25,11.0,100\nS1,2.0,6.0,100\nS1,8.0,2.0,100\nS1,18.0,0.5,100\n\
S2,0.25,9.0,100\nS2,2.0,5.0,100\nS2,8.0,1.5,100\nS2,18.0,0.4,100\n\
S3,0.25,10.0,100\nS3,2.0,6.5,100\nS3,8.0,2.1,100\nS3,18.0,0.55,100\n\
S4,0.25,14.0,100\nS4,2.0,7.0,100\nS4,8.0,2.8,100\nS4,18.0,0.8,100\n"
}

fn annexe_a_oral_csv() -> &'static str {
    "Subject,Time (h),Conc (mg/L),Dose (mg)\n\
S1,1.5,4.0,100\nS1,5.5,7.0,100\nS1,12.5,3.0,100\nS1,22.0,<1.0,100\n\
S2,1.5,3.0,100\nS2,5.5,5.0,100\nS2,12.5,3.2,100\nS2,22.0,<1.0,100\n\
S3,1.5,6.0,100\nS3,5.5,5.0,100\nS3,12.5,4.0,100\nS3,22.0,1.5,100\n\
S4,1.5,<1.0,100\nS4,5.5,4.0,100\nS4,12.5,2.0,100\nS4,22.0,<1.0,100\n"
}

fn same_bits(a: &Value, b: &Value, path: &str) {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (xf, yf) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            assert_eq!(xf.to_bits(), yf.to_bits(), "{path}: {xf:e} vs {yf:e}");
        }
        (Value::Array(x), Value::Array(y)) => {
            assert_eq!(x.len(), y.len(), "{path}: len");
            for (i, (u, v)) in x.iter().zip(y).enumerate() {
                same_bits(u, v, &format!("{path}[{i}]"));
            }
        }
        (Value::Object(x), Value::Object(y)) => {
            let keys = |m: &serde_json::Map<String, Value>| m.keys().cloned().collect::<Vec<_>>();
            assert_eq!(keys(x), keys(y), "{path}: keys");
            for (k, u) in x {
                same_bits(u, &y[k], &format!("{path}.{k}"));
            }
        }
        _ => assert_eq!(a, b, "{path}"),
    }
}

#[test]
fn annexe_a_iv_and_oral_end_to_end_export_and_replay() {
    let mut e = Engine::new();
    ok(
        &mut e,
        "data.import",
        json!({ "name": "iv_annexe_a", "csv": annexe_a_iv_csv() }),
    );
    let iv = ok(
        &mut e,
        "popnca.run",
        json!({
            "worksheet": 1,
            "route": "iv_bolus",
            "ci_seed": 12345,
            "eval_times": [0.25, 2.0, 8.0, 18.0],
        }),
    );
    assert_valid("popnca.run", &iv);
    assert_eq!(iv["kind"], "popnca");
    assert_eq!(iv["status"], json!({ "state": "fresh" }));
    assert_eq!(iv["label"], "Pop-NCA of iv_annexe_a");
    let iv_res = &iv["result"];
    assert_eq!(iv_res["cohort_fail"], false);
    assert_eq!(iv_res["units"]["auc"], "h*mg/L");
    assert_eq!(iv_res["units"]["half_life"], "h");
    assert_eq!(iv_res["units"]["cmax"], "mg/L");
    assert!(Tolerance::POPNCA_PARITY_V3.accepts(
        iv_res["subjects"][0]["auc_inf"].as_f64().unwrap(),
        53.48326164724922
    ));
    assert_eq!(iv_res["subjects"][0]["peak_status"], "not_applicable");
    assert!(iv_res["subjects"][0]["peak_c3"].is_null());

    // Oral Annexe A with `<1.0` BLQ cells (Profile layout stores BLQ flag without numeric limit; pass `lloq: 1.0`)
    let ws_oral = ok(
        &mut e,
        "data.import",
        json!({ "name": "oral_annexe_a", "csv": annexe_a_oral_csv() }),
    )["worksheet"]["id"]
        .as_u64()
        .unwrap();
    let oral = ok(
        &mut e,
        "popnca.run",
        json!({
            "worksheet": ws_oral,
            "route": "oral",
            "lloq": 1.0,
            "ci_seed": 12345,
            "eval_times": [1.5, 5.5, 12.5, 22.0],
        }),
    );
    assert_valid("popnca.run", &oral);
    let oral_id = oral["id"].as_u64().unwrap();
    let oral_res = &oral["result"];
    assert_eq!(oral_res["trace"]["lloq"], 1.0);
    assert_eq!(oral_res["trace"]["has_blq"], true);
    assert!(Tolerance::POPNCA_PARITY_V3.accepts(
        oral_res["subjects"][0]["auc_inf"].as_f64().unwrap(),
        85.16624614584717
    ));
    assert_eq!(oral_res["subjects"][0]["peak_status"], "computed");
    assert!(Tolerance::POPNCA_PARITY_C3.accepts(
        oral_res["subjects"][0]["peak_c3"]["cmax"].as_f64().unwrap(),
        7.225088388716179
    ));

    // `analysis.get` and `analysis.run`
    let got = ok(&mut e, "analysis.get", json!({ "analysis": oral_id }));
    assert_valid("analysis.get", &got);
    assert_eq!(got, oral);
    let rerun = ok(&mut e, "analysis.run", json!({ "analysis": oral_id }));
    assert_valid("analysis.run", &rerun);
    same_bits(&rerun["result"], oral_res, "rerun");

    // `export.table`: popnca.subjects & popnca.curve
    let tbl_subj = ok(
        &mut e,
        "export.table",
        json!({ "table": "popnca.subjects", "analysis": oral_id }),
    );
    assert_eq!(
        tbl_subj["columns"],
        json!([
            "subject",
            "auc_inf",
            "auc_inf_lo95",
            "auc_inf_hi95",
            "auc_last",
            "t_half",
            "t_half_lo95",
            "t_half_hi95",
            "t_half_fallback",
            "part_info",
            "d_mahal2",
            "pwres_max",
            "cmax_v3",
            "tmax_v3",
            "cmax_v3_lo95",
            "cmax_v3_hi95",
            "cmax_c3",
            "cmax_c3_81",
            "tmax_c3",
            "cmax_c3_lo95",
            "cmax_c3_hi95",
            "peak_status",
            "compatibility_gap",
            "geom_compat_ok",
            "bonferroni_width_mult",
            "c0_plus_v3",
        ])
    );
    assert_eq!(tbl_subj["rows"].as_array().unwrap().len(), 4);
    let tbl_curve = ok(
        &mut e,
        "export.table",
        json!({ "table": "popnca.curve", "analysis": oral_id }),
    );
    assert_eq!(
        tbl_curve["columns"],
        json!(["subject", "curve_kind", "time", "conc"])
    );
    // 4 subjects * (4 v3 points + 4 c3 points) = 32 rows
    assert_eq!(tbl_curve["rows"].as_array().unwrap().len(), 32);

    // `analysis.compare` rejects popnca cleanly with `wrong_kind`
    let cmp_err = err(
        &mut e,
        "analysis.compare",
        json!({ "a": oral_id, "b": iv["id"] }),
    );
    assert_eq!(cmp_err.code, "wrong_kind");

    // `project.save` and `project.replay` seal verification
    let bytes = e.save_bytes().unwrap();
    let doc: Value = serde_json::from_slice(&bytes).unwrap();
    let report = replay_of(&doc);
    assert_eq!(report.verdict, Verdict::Verified, "{}", report.summary);
}

#[test]
fn c3_noise_diagnostic_and_fixed_proportional_invariances() {
    let mut e = Engine::new();
    ok(
        &mut e,
        "data.import",
        json!({ "name": "oral", "csv": annexe_a_oral_csv() }),
    );

    let v3_only = ok(
        &mut e,
        "popnca.run",
        json!({ "worksheet": 1, "route": "oral", "lloq": 1.0, "peak": "v3_only", "ci_seed": 12345 }),
    );
    let c3_ext = ok(
        &mut e,
        "popnca.run",
        json!({ "worksheet": 1, "route": "oral", "lloq": 1.0, "peak": "c3_extravascular", "ci_seed": 12345 }),
    );
    let c3_diag = ok(
        &mut e,
        "popnca.run",
        json!({
            "worksheet": 1,
            "route": "oral",
            "lloq": 1.0,
            "peak": "c3_extravascular",
            "noise_diagnostic": true,
            "ci_seed": 12345,
        }),
    );

    // V3 fields stay bit-identical when C3Extravascular is enabled
    for i in 0..4 {
        for field in [
            "auc_inf",
            "auc_inf_ci95",
            "auc_last",
            "t_half",
            "t_half_ci95",
            "part_info",
            "d_mahal2",
            "pwres_max",
            "peak_v3",
            "curve_v3",
        ] {
            same_bits(
                &v3_only["result"]["subjects"][i][field],
                &c3_ext["result"]["subjects"][i][field],
                &format!("v3_vs_c3.subjects[{i}].{field}"),
            );
        }
    }
    same_bits(
        &v3_only["result"]["population"],
        &c3_ext["result"]["population"],
        "v3_vs_c3.population",
    );

    // V3 and C3 stay bit-identical when noise_diagnostic is enabled
    for i in 0..4 {
        for field in [
            "auc_inf",
            "auc_inf_ci95",
            "auc_last",
            "t_half",
            "t_half_ci95",
            "peak_v3",
            "peak_c3",
            "curve_v3",
            "curve_c3",
        ] {
            same_bits(
                &c3_ext["result"]["subjects"][i][field],
                &c3_diag["result"]["subjects"][i][field],
                &format!("diag.subjects[{i}].{field}"),
            );
        }
    }
    assert!(c3_diag["result"]["noise_diagnostic"].is_object());

    // FixedProportional(0.08) == Historical bit-for-bit; FixedProportional(0.15) differs
    let fixed_08 = ok(
        &mut e,
        "popnca.run",
        json!({
            "worksheet": 1,
            "route": "oral",
            "lloq": 1.0,
            "residual": { "kind": "fixed_proportional", "fraction": 0.08 },
            "ci_seed": 12345,
        }),
    );
    same_bits(
        &c3_ext["result"]["subjects"],
        &fixed_08["result"]["subjects"],
        "fixed_08_subjects",
    );

    let fixed_15 = ok(
        &mut e,
        "popnca.run",
        json!({
            "worksheet": 1,
            "route": "oral",
            "lloq": 1.0,
            "residual": { "kind": "fixed_proportional", "fraction": 0.15 },
            "ci_seed": 12345,
        }),
    );
    assert_ne!(
        fixed_15["result"]["subjects"][0]["auc_inf"],
        c3_ext["result"]["subjects"][0]["auc_inf"]
    );
}

#[test]
fn event_layout_handles_predose_missing_blq_cens_and_refused_subjects() {
    let mut e = Engine::new();
    // Event layout:
    // - S1: dose at t=1.0, pre-dose obs at t=0.5 (dropped with note), missing obs (mdv=1), cens=1 BLQ with limit 0.5
    // - S2: dose at t=0.0, normal obs + cens=1 BLQ with limit 0.5
    // - S3: refused by worksheet check (time goes back)
    let csv = "\
id,time,amt,evid,conc,mdv,cens,route\n\
S1,0.5,,0,0.2,0,0,oral\n\
S1,1.0,100,1,,0,0,oral\n\
S1,2.0,,0,5.0,0,0,oral\n\
S1,4.0,,0,6.0,0,0,oral\n\
S1,6.0,,0,99.0,1,0,oral\n\
S1,8.0,,0,3.0,0,0,oral\n\
S1,12.0,,0,0.5,0,1,oral\n\
S2,0.0,100,1,,0,0,oral\n\
S2,1.0,,0,4.5,0,0,oral\n\
S2,3.0,,0,5.5,0,0,oral\n\
S2,7.0,,0,2.5,0,0,oral\n\
S2,11.0,,0,0.5,0,1,oral\n\
S3,0.0,100,1,,0,0,oral\n\
S3,3.0,,0,4.0,0,0,oral\n\
S3,1.0,,0,2.0,0,0,oral\n";

    ok(&mut e, "data.import", json!({ "name": "ev", "csv": csv }));
    let res = ok(
        &mut e,
        "popnca.run",
        json!({ "worksheet": 1, "ci_seed": 7 }),
    );
    assert_valid("popnca.run", &res);
    let r = &res["result"];
    assert_eq!(r["trace"]["route"], "oral");
    assert_eq!(r["trace"]["lloq"], 0.5);
    assert_eq!(r["subjects"].as_array().unwrap().len(), 2);
    assert_eq!(r["subjects"][0]["id"], "S1");
    assert_eq!(r["subjects"][0]["t_last"], 11.0); // 12.0 - 1.0
    assert_eq!(r["refused_subjects"].as_array().unwrap().len(), 1);
    assert_eq!(r["refused_subjects"][0]["subject"], "S3");
    assert!(
        r["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n.as_str().unwrap().contains("before_dose"))
    );
}

#[test]
fn validation_refuses_incompatible_units_heterogeneous_dose_lloq_infusion_and_unknown_rich() {
    let mut e = Engine::new();

    // 1. Unitless worksheet proceeds cleanly
    let ws_unitless = ok(
        &mut e,
        "data.import",
        json!({
            "name": "unitless",
            "csv": "Subject,Time,Conc,Dose\nS1,1,5,100\nS1,4,2,100\nS2,1,4,100\nS2,4,1.5,100\n"
        }),
    )["worksheet"]["id"]
        .as_u64()
        .unwrap();
    let unitless_ok = ok(
        &mut e,
        "popnca.run",
        json!({ "worksheet": ws_unitless, "route": "oral" }),
    );
    assert!(unitless_ok["result"].get("units").is_none());

    // 2. Mass mismatch refused
    let ws_mismatch = ok(
        &mut e,
        "data.import",
        json!({
            "name": "mismatch",
            "csv": "Time (h),Conc (ng/mL),Dose (mg)\n1,5,100\n4,2,100\n"
        }),
    )["worksheet"]["id"]
        .as_u64()
        .unwrap();
    assert_eq!(
        err(
            &mut e,
            "popnca.run",
            json!({ "worksheet": ws_mismatch, "route": "oral" })
        )
        .code,
        "incompatible_units"
    );

    // 3. Dose per body surface area refused
    let ws_bsa = ok(
        &mut e,
        "data.import",
        json!({
            "name": "bsa",
            "csv": "Time (h),Conc (mg/L),Dose (mg/m2)\n1,5,100\n4,2,100\n"
        }),
    )["worksheet"]["id"]
        .as_u64()
        .unwrap();
    assert_eq!(
        err(
            &mut e,
            "popnca.run",
            json!({ "worksheet": ws_bsa, "route": "oral" })
        )
        .code,
        "incompatible_units"
    );

    // 4. Molar concentration + mass dose refused
    let ws_molar = ok(
        &mut e,
        "data.import",
        json!({
            "name": "molar",
            "csv": "Time (h),Conc (nmol/L),Dose (mg)\n1,5,100\n4,2,100\n"
        }),
    )["worksheet"]["id"]
        .as_u64()
        .unwrap();
    assert_eq!(
        err(
            &mut e,
            "popnca.run",
            json!({ "worksheet": ws_molar, "route": "oral" })
        )
        .code,
        "incompatible_units"
    );

    // 5. Heterogeneous dose refused when spec.dose is None
    let ws_het_dose = ok(
        &mut e,
        "data.import",
        json!({
            "name": "het_dose",
            "csv": "Subject,Time (h),Conc (mg/L),Dose (mg)\nS1,1,5,100\nS1,4,2,100\nS2,1,4,200\nS2,4,1.5,200\n"
        }),
    )["worksheet"]["id"]
        .as_u64()
        .unwrap();
    assert_eq!(
        err(
            &mut e,
            "popnca.run",
            json!({ "worksheet": ws_het_dose, "route": "oral" })
        )
        .code,
        "heterogeneous_dose"
    );

    // 6. Heterogeneous LLOQ refused when spec.lloq is None (Event layout with cens=1)
    let ws_het_lloq = ok(
        &mut e,
        "data.import",
        json!({
            "name": "het_lloq",
            "csv": "id,time,amt,evid,conc,cens\nS1,0,100,1,,\nS1,1,,0,5,0\nS1,4,,0,0.5,1\nS2,0,100,1,,\nS2,1,,0,4,0\nS2,4,,0,1.0,1\n"
        }),
    )["worksheet"]["id"]
        .as_u64()
        .unwrap();
    assert_eq!(
        err(
            &mut e,
            "popnca.run",
            json!({ "worksheet": ws_het_lloq, "route": "oral" })
        )
        .code,
        "heterogeneous_lloq"
    );

    // 7. BLQ without limit refused when spec.lloq is None
    let ws_no_lloq = ok(
        &mut e,
        "data.import",
        json!({
            "name": "no_lloq",
            "csv": "Subject,Time (h),Conc (mg/L),Dose (mg)\nS1,1,5,100\nS1,4,BLQ,100\n"
        }),
    )["worksheet"]["id"]
        .as_u64()
        .unwrap();
    assert_eq!(
        err(
            &mut e,
            "popnca.run",
            json!({ "worksheet": ws_no_lloq, "route": "oral" })
        )
        .code,
        "censoring_without_lloq"
    );

    // 8. Unknown rich_subjects refused
    assert_eq!(
        err(
            &mut e,
            "popnca.run",
            json!({ "worksheet": ws_unitless, "route": "oral", "rich_subjects": ["NOPE"] })
        )
        .code,
        "unknown_subject"
    );

    // 9. Infusion route refused (explicit or via route column or via infusion dose row)
    assert_eq!(
        err(
            &mut e,
            "popnca.run",
            json!({ "worksheet": ws_unitless, "route": "iv_infusion" })
        )
        .code,
        "unsupported_route"
    );
    let ws_inf_row = ok(
        &mut e,
        "data.import",
        json!({
            "name": "inf_row",
            "csv": "id,time,amt,evid,dur,conc\nS1,0,100,1,1.0,\nS1,1,,0,,5\nS1,4,,0,,2\n"
        }),
    )["worksheet"]["id"]
        .as_u64()
        .unwrap();
    assert_eq!(
        err(
            &mut e,
            "popnca.run",
            json!({ "worksheet": ws_inf_row, "route": "iv_bolus" })
        )
        .code,
        "unsupported_route"
    );

    // 10. Multi-dose subject refused
    let ws_multi_dose = ok(
        &mut e,
        "data.import",
        json!({
            "name": "multi_dose",
            "csv": "id,time,amt,evid,conc\nS1,0,100,1,\nS1,1,,0,5\nS1,2,100,1,\nS1,4,,0,6\n"
        }),
    )["worksheet"]["id"]
        .as_u64()
        .unwrap();
    assert_eq!(
        err(
            &mut e,
            "popnca.run",
            json!({ "worksheet": ws_multi_dose, "route": "oral" })
        )
        .code,
        "several_doses"
    );
}
