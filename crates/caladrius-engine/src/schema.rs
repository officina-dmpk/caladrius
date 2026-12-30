//! JSON Schema (draft 2020-12) of the parameters and results of the commands, written by hand
//! next to the serde types they describe. The MCP server serves exactly these values
//! (`describe()`), so a machine sees the same contract as the UI.
//!
//! The schemas are not generated, so the tests check them against the serde types: the default
//! options and every real output must validate (see `tests/`), and the types reject what the
//! schema forbids.

use std::collections::BTreeSet;

use caladrius_models::ModelId;
use caladrius_project::ColumnRole;
use serde_json::{Map, Value, json};

pub(crate) const DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";

// ---- small builders ----------------------------------------------------------------------

pub(crate) fn string() -> Value {
    json!({ "type": "string" })
}

pub(crate) fn number() -> Value {
    json!({ "type": "number" })
}

pub(crate) fn integer() -> Value {
    json!({ "type": "integer" })
}

pub(crate) fn boolean() -> Value {
    json!({ "type": "boolean" })
}

pub(crate) fn nullable(inner: Value) -> Value {
    json!({ "anyOf": [inner, { "type": "null" }] })
}

/// A subject label: text or a number, or null for none.
pub(crate) fn subject() -> Value {
    json!({ "anyOf": [{ "type": "string" }, { "type": "integer" }, { "type": "number" }, { "type": "null" }] })
}

pub(crate) fn array_of(items: Value) -> Value {
    json!({ "type": "array", "items": items })
}

pub(crate) fn one_of_strings(values: &[&str]) -> Value {
    json!({ "type": "string", "enum": values })
}

pub(crate) fn reference(name: &str) -> Value {
    json!({ "$ref": format!("#/$defs/{name}") })
}

pub(crate) fn described(mut schema: Value, text: &str) -> Value {
    if let Some(map) = schema.as_object_mut() {
        map.insert("description".to_owned(), json!(text));
    }
    schema
}

/// An object with these properties; nothing else is accepted.
pub(crate) fn object(properties: Vec<(&str, Value)>, required: &[&str]) -> Value {
    let props: Map<String, Value> = properties
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
    json!({
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": false,
    })
}

/// An object whose listed properties are checked and which may carry others (used for the large
/// results of the numerical crates).
pub(crate) fn open_object(properties: Vec<(&str, Value)>, required: &[&str]) -> Value {
    let mut v = object(properties, required);
    if let Some(map) = v.as_object_mut() {
        map.insert("additionalProperties".to_owned(), json!(true));
    }
    v
}

/// The schema of a command: a root object with `$defs` holding the definitions it uses.
pub(crate) fn root(title: &str, body: Value) -> Value {
    let mut map = match body {
        Value::Object(m) => m,
        other => {
            let mut m = Map::new();
            m.insert("allOf".to_owned(), json!([other]));
            m
        }
    };
    map.insert("$schema".to_owned(), json!(DIALECT));
    map.insert("title".to_owned(), json!(title));
    let mut used = BTreeSet::new();
    let mut defs = Map::new();
    collect(&Value::Object(map.clone()), &mut used, &mut defs);
    if !defs.is_empty() {
        map.insert("$defs".to_owned(), Value::Object(defs));
    }
    Value::Object(map)
}

/// Adds the definitions referenced from `value`, and those they reference.
fn collect(value: &Value, used: &mut BTreeSet<String>, defs: &mut Map<String, Value>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(r)) = map.get("$ref") {
                if let Some(name) = r.strip_prefix("#/$defs/") {
                    if used.insert(name.to_owned()) {
                        if let Some(def) = definition(name) {
                            collect(&def, used, defs);
                            defs.insert(name.to_owned(), def);
                        }
                    }
                }
            }
            for v in map.values() {
                collect(v, used, defs);
            }
        }
        Value::Array(items) => {
            for v in items {
                collect(v, used, defs);
            }
        }
        _ => {}
    }
}

// ---- shared definitions -------------------------------------------------------------------

/// The definition called `name`, if there is one.
pub(crate) fn definition(name: &str) -> Option<Value> {
    Some(match name {
        "Id" => described(
            json!({ "type": "integer", "minimum": 1 }),
            "Identifier of a worksheet or an analysis, as returned by the command that created it.",
        ),
        "ColumnRole" => {
            let ids: Vec<&str> = ColumnRole::ALL.iter().map(ColumnRole::id).collect();
            one_of_strings(&ids)
        }
        "Route" => json!({
            "description": "Route of administration.",
            "oneOf": [
                { "type": "string", "enum": ["extravascular", "iv_bolus"] },
                object(
                    vec![("iv_infusion", object(vec![("duration", json!({ "type": "number", "exclusiveMinimum": 0 }))], &["duration"]))],
                    &["iv_infusion"],
                ),
            ],
        }),
        "ModelId" => {
            let ids: Vec<&str> = ModelId::ALL
                .iter()
                .chain(ModelId::TWO_COMPARTMENT.iter())
                .chain(ModelId::THREE_COMPARTMENT.iter())
                .map(ModelId::id)
                .collect();
            described(
                one_of_strings(&ids),
                "Route and input. pk1: v and cl or k. pk2: one set of cl,vc,q,vp or k10,k12,k21,vc or a,b,alpha,beta. pk3: one set of cl,vc,q2,vp2,q3,vp3 or k10,k12,k21,k13,k31,vc or a,b,c,alpha,beta,gamma. The a,b(,c) sets need the dose.",
            )
        }
        "Weighting" => one_of_strings(&["uniform", "inv_y", "inv_y2", "inv_yhat", "inv_yhat2"]),
        "BlqAction" => json!({
            "oneOf": [
                { "type": "string", "enum": ["keep", "drop"] },
                object(vec![("set", number())], &["set"]),
            ]
        }),
        "BlqPolicy" => json!({
            "oneOf": [
                object(
                    vec![(
                        "position",
                        object(
                            vec![
                                ("first", reference("BlqAction")),
                                ("middle", reference("BlqAction")),
                                ("last", reference("BlqAction")),
                            ],
                            &["first", "middle", "last"],
                        ),
                    )],
                    &["position"],
                ),
                object(
                    vec![(
                        "tmax",
                        object(
                            vec![
                                ("before", reference("BlqAction")),
                                ("after", reference("BlqAction")),
                            ],
                            &["before", "after"],
                        ),
                    )],
                    &["tmax"],
                ),
            ]
        }),
        "NcaOptions" => described(
            object(
                vec![
                    (
                        "auc_method",
                        one_of_strings(&["linear", "lin_up_log_down", "lin_log"]),
                    ),
                    (
                        "lambda_z",
                        object(
                            vec![
                                ("min_points", json!({ "type": "integer", "minimum": 3 })),
                                ("allow_tmax", boolean()),
                                (
                                    "adj_r_squared_factor",
                                    json!({ "type": "number", "minimum": 0 }),
                                ),
                            ],
                            &[],
                        ),
                    ),
                    (
                        "missing",
                        json!({ "oneOf": [
                            { "type": "string", "enum": ["drop"] },
                            object(vec![("replace", json!({ "type": "number", "minimum": 0 }))], &["replace"]),
                        ] }),
                    ),
                    ("negative", one_of_strings(&["error", "allow", "set_zero"])),
                    ("blq", reference("BlqPolicy")),
                    ("start", one_of_strings(&["none", "zero", "c0"])),
                    ("tmax_tie", one_of_strings(&["first", "last"])),
                    (
                        "lambda_z_selection",
                        object(
                            vec![
                                ("tie_rule", one_of_strings(&["tolerance", "bonus"])),
                                ("positive_filter_first", boolean()),
                                ("exclude", array_of(number())),
                                (
                                    "manual",
                                    nullable(json!({ "oneOf": [
                                        object(vec![("times", array_of(number()))], &["times"]),
                                        object(
                                            vec![(
                                                "range",
                                                object(vec![("start", number()), ("end", number())], &["start", "end"]),
                                            )],
                                            &["range"],
                                        ),
                                    ] })),
                                ),
                                ("exclude_replaced", boolean()),
                            ],
                            &[],
                        ),
                    ),
                    (
                        "quality",
                        object(
                            vec![
                                ("min_adj_r_squared", nullable(number())),
                                ("min_span_ratio", nullable(number())),
                                ("max_extrapolated_percent", nullable(number())),
                                (
                                    "min_points",
                                    nullable(json!({ "type": "integer", "minimum": 0 })),
                                ),
                            ],
                            &[],
                        ),
                    ),
                    (
                        "units",
                        nullable(described(
                            object(
                                vec![
                                    ("time", one_of_strings(&["s", "min", "h", "d"])),
                                    ("concentration", string()),
                                    ("dose", string()),
                                ],
                                &["time", "concentration", "dose"],
                            ),
                            "Units of time, concentration (mass/volume: ng, µg (ug, mcg), mg, g per mL or L) and dose (a mass, or a mass per kg of body weight such as mg/kg). Results then carry a unit each; CL and volumes are in L, per kg with a dose per kg (L/h/kg, L/kg). Absent: unitless results, flagged units_missing.",
                        )),
                    ),
                ],
                &[],
            ),
            "Conventions of the NCA; every field is optional and defaults to the documented value.",
        ),
        "FitOptions" => {
            let bound = object(
                vec![("lower", nullable(number())), ("upper", nullable(number()))],
                &[],
            );
            described(
                object(
                    vec![
                        (
                            "preset",
                            one_of_strings(&["default", "reference_conventions"]),
                        ),
                        (
                            "derivatives",
                            one_of_strings(&["auto", "forward_difference", "analytic"]),
                        ),
                        (
                            "increment",
                            json!({ "type": "number", "exclusiveMinimum": 0, "maximum": 0.1 }),
                        ),
                        (
                            "criterion",
                            one_of_strings(&["relative_decrease", "relative_offset"]),
                        ),
                        (
                            "convergence",
                            json!({ "type": "number", "minimum": 0, "maximum": 0.1 }),
                        ),
                        (
                            "max_iterations",
                            json!({ "type": "integer", "minimum": 1, "maximum": 100_000 }),
                        ),
                        (
                            "confidence_level",
                            json!({ "type": "number", "exclusiveMinimum": 0, "exclusiveMaximum": 1 }),
                        ),
                        (
                            "n_curve",
                            json!({ "type": "integer", "minimum": 0, "maximum": 1_000_000 }),
                        ),
                        (
                            "fixed",
                            json!({ "type": "object", "additionalProperties": number() }),
                        ),
                        (
                            "bounds",
                            json!({ "type": "object", "additionalProperties": bound }),
                        ),
                        (
                            "flags",
                            object(
                                vec![
                                    ("max_cv_percent", nullable(number())),
                                    ("max_abs_correlation", nullable(number())),
                                    ("max_condition_number", nullable(number())),
                                    (
                                        "min_degrees_of_freedom",
                                        nullable(json!({ "type": "integer", "minimum": 0 })),
                                    ),
                                ],
                                &[],
                            ),
                        ),
                    ],
                    &[],
                ),
                "Options of the fit; every field is optional and defaults to the documented value.",
            )
        }
        "AnalysisStatus" => json!({
            "oneOf": [
                object(vec![("state", json!({ "const": "no_result" }))], &["state"]),
                object(vec![("state", json!({ "const": "fresh" }))], &["state"]),
                object(
                    vec![
                        ("state", json!({ "const": "stale" })),
                        ("reasons", array_of(open_object(vec![("code", one_of_strings(&["input_changed", "options_changed", "worksheet_missing", "source_changed", "source_stale", "source_missing"]))], &["code"]))),
                    ],
                    &["state", "reasons"],
                ),
            ]
        }),
        "NcaResult" => open_object(
            vec![
                (
                    "parameters",
                    array_of(object(
                        vec![
                            ("name", string()),
                            (
                                "value",
                                json!({ "type": "object", "minProperties": 1, "maxProperties": 1,
                                        "properties": { "value": number(), "not_calculated": string() } }),
                            ),
                            ("unit", string()),
                        ],
                        &["name", "value"],
                    )),
                ),
                ("units_missing", boolean()),
                ("profile", array_of(json!({ "type": "object" }))),
                ("removed", array_of(json!({ "type": "object" }))),
                ("lambda_z_candidates", array_of(json!({ "type": "object" }))),
                ("flags", array_of(json!({ "type": "object" }))),
            ],
            &["parameters", "profile", "removed", "lambda_z_candidates"],
        ),
        "FitResult" => open_object(
            vec![
                (
                    "status",
                    one_of_strings(&[
                        "converged",
                        "max_iterations",
                        "no_decrease",
                        "singular",
                        "non_finite",
                        "at_bound",
                    ]),
                ),
                ("parameters", array_of(string())),
                (
                    "values",
                    json!({ "type": "object", "additionalProperties": number() }),
                ),
                (
                    "observations",
                    array_of(open_object(
                        vec![
                            ("time", number()),
                            ("observed", number()),
                            ("predicted", number()),
                            ("residual", number()),
                        ],
                        &["time", "observed", "predicted", "residual"],
                    )),
                ),
                (
                    "curve",
                    array_of(object(
                        vec![("time", number()), ("conc", number())],
                        &["time", "conc"],
                    )),
                ),
                ("trace", array_of(json!({ "type": "object" }))),
                ("partials", array_of(array_of(number()))),
                ("flags", array_of(json!({ "type": "object" }))),
            ],
            &[
                "status",
                "parameters",
                "values",
                "observations",
                "curve",
                "trace",
                "partials",
            ],
        ),
        "ModelOutput" => object(
            vec![
                ("conc", array_of(number())),
                ("auc", array_of(number())),
                (
                    "secondary",
                    json!({ "type": "object", "additionalProperties": number() }),
                ),
            ],
            &["conc", "auc", "secondary"],
        ),
        "AnalysisResult" => {
            let outcome = |inner: Value| {
                json!({ "oneOf": [
                    object(vec![("ok", inner)], &["ok"]),
                    object(vec![("error", string())], &["error"]),
                ] })
            };
            json!({ "oneOf": [
                open_object(
                    vec![
                        ("kind", json!({ "const": "nca" })),
                        ("subjects", array_of(object(
                            vec![
                                ("subject", string()),
                                ("dose", nullable(number())),
                                ("route", nullable(reference("Route"))),
                                ("outcome", outcome(reference("NcaResult"))),
                                ("flag_messages", array_of(string())),
                                (
                                    "not_calculated_messages",
                                    json!({ "type": "object", "additionalProperties": string() }),
                                ),
                            ],
                            &["subject", "dose", "route", "outcome"],
                        ))),
                    ],
                    &["kind", "subjects"],
                ),
                open_object(
                    vec![
                        ("kind", json!({ "const": "fit" })),
                        ("subject", string()),
                        ("dose", nullable(number())),
                        ("n_observations", integer()),
                        ("n_missing", integer()),
                        ("n_blq", integer()),
                        ("flag_messages", array_of(string())),
                        ("status_message", string()),
                        ("outcome", outcome(reference("FitResult"))),
                    ],
                    &["kind", "subject", "n_observations", "n_missing", "outcome"],
                ),
                pop_fit_result(vec![("kind", json!({ "const": "pop_fit" }))], &["kind"]),
                open_object(
                    vec![
                        ("kind", json!({ "const": "popnca" })),
                        ("subjects", array_of(reference("PopNcaSubject"))),
                        (
                            "population",
                            open_object(
                                vec![
                                    ("auc_inf_mean", nullable(number())),
                                    ("auc_inf_ci95", nullable(reference("PopNcaInterval"))),
                                    ("auc_last_mean", nullable(number())),
                                    ("auc_last_ci95", nullable(reference("PopNcaInterval"))),
                                    ("d_eff", nullable(number())),
                                    ("bonferroni_width_mult", nullable(number())),
                                    ("t_quantile_975", nullable(number())),
                                ],
                                &[],
                            ),
                        ),
                        (
                            "noise_diagnostic",
                            nullable(open_object(
                                vec![
                                    (
                                        "status",
                                        one_of_strings(&[
                                            "unavailable_insufficient_data",
                                            "unavailable_degenerate",
                                            "solver_failed",
                                            "model_inadequate",
                                            "compatible_at_reference",
                                            "too_wide",
                                            "out_of_range",
                                            "within_operational_range",
                                        ]),
                                    ),
                                    ("configured_sigma", number()),
                                    ("compatible_with_configured", boolean()),
                                    ("b_min", nullable(number())),
                                    ("b_min_infinite", boolean()),
                                    ("b_max", nullable(number())),
                                    ("b_max_infinite", boolean()),
                                    ("b_opt", nullable(number())),
                                    ("b_opt_infinite", boolean()),
                                    ("best_r2", nullable(number())),
                                    ("threshold_r2", nullable(number())),
                                    ("ref_r2", nullable(number())),
                                    ("v_star", nullable(number())),
                                    ("n_moments_rows", integer()),
                                    ("n_groups_used", integer()),
                                    ("note", string()),
                                ],
                                &[
                                    "status",
                                    "configured_sigma",
                                    "compatible_with_configured",
                                    "b_min_infinite",
                                    "b_max_infinite",
                                    "b_opt_infinite",
                                    "n_moments_rows",
                                    "n_groups_used",
                                    "note",
                                ],
                            )),
                        ),
                        ("cohort_fail", boolean()),
                        ("failure_reason", nullable(string())),
                        ("warnings", array_of(string())),
                        (
                            "trace",
                            open_object(
                                vec![
                                    ("v3_algorithm", string()),
                                    ("c3_algorithm", nullable(string())),
                                    ("noise_algorithm", nullable(string())),
                                    ("route", reference("PopNcaRoute")),
                                    ("dose", number()),
                                    ("lloq", number()),
                                    ("t_scale", number()),
                                    ("y_scale", nullable(number())),
                                    ("r_lo", nullable(number())),
                                    ("r_hi", nullable(number())),
                                    ("rates", array_of(number())),
                                    ("residual_policy", reference("PopNcaResidualPolicy")),
                                    ("peak_policy", reference("PopNcaPeakPolicy")),
                                    ("ci_seed", integer()),
                                    ("rng_spec", string()),
                                    ("em_passes", integer()),
                                    ("budgets", string()),
                                    ("n_rich", integer()),
                                    ("t_grid_v3_len", integer()),
                                    ("t_grid_c3_len", integer()),
                                    ("has_blq", boolean()),
                                    ("p_star_sigma", number()),
                                ],
                                &[
                                    "v3_algorithm",
                                    "route",
                                    "dose",
                                    "lloq",
                                    "t_scale",
                                    "rates",
                                    "residual_policy",
                                    "peak_policy",
                                    "ci_seed",
                                    "rng_spec",
                                    "em_passes",
                                    "budgets",
                                    "n_rich",
                                    "t_grid_v3_len",
                                    "t_grid_c3_len",
                                    "has_blq",
                                    "p_star_sigma",
                                ],
                            ),
                        ),
                        (
                            "refused_subjects",
                            array_of(object(
                                vec![("subject", string()), ("message", string())],
                                &["subject", "message"],
                            )),
                        ),
                        (
                            "units",
                            json!({ "type": "object", "additionalProperties": string() }),
                        ),
                        ("notes", array_of(string())),
                    ],
                    &[
                        "kind",
                        "subjects",
                        "population",
                        "cohort_fail",
                        "warnings",
                        "trace",
                    ],
                ),
                open_object(
                    vec![
                        ("kind", json!({ "const": "simulation" })),
                        ("times", array_of(number())),
                        ("outcome", outcome(reference("ModelOutput"))),
                    ],
                    &["kind", "times", "outcome"],
                ),
                open_object(
                    vec![
                        ("kind", json!({ "const": "plot" })),
                        ("title", string()),
                        ("panels", array_of(reference("PlotPanel"))),
                        ("notes", array_of(string())),
                    ],
                    &["kind", "title", "panels", "notes"],
                ),
            ] })
        }
        "PlotPanel" => {
            let axis = object(
                vec![
                    ("label", string()),
                    ("unit", nullable(string())),
                    ("log", boolean()),
                ],
                &["label", "unit", "log"],
            );
            object(
                vec![
                    ("title", string()),
                    ("x", axis.clone()),
                    ("y", axis),
                    (
                        "series",
                        array_of(object(
                            vec![
                                ("name", string()),
                                (
                                    "role",
                                    one_of_strings(&["subject", "observed", "predicted"]),
                                ),
                                ("slot", integer()),
                                ("style", one_of_strings(&["points", "line", "line_points"])),
                                (
                                    "points",
                                    array_of(object(
                                        vec![("x", number()), ("y", number()), ("blq", boolean())],
                                        &["x", "y"],
                                    )),
                                ),
                            ],
                            &["name", "role", "style", "points"],
                        )),
                    ),
                    ("guide", one_of_strings(&["identity", "zero"])),
                ],
                &["title", "x", "y", "series"],
            )
        }
        "AnalysisSpec" => json!({ "type": "object", "required": ["kind"],
            "properties": { "kind": one_of_strings(&["nca", "fit", "pop_fit", "popnca", "simulation", "plot"]) } }),
        "AnalysisView" => object(
            vec![
                ("id", reference("Id")),
                ("label", string()),
                ("name", nullable(string())),
                (
                    "kind",
                    one_of_strings(&["nca", "fit", "pop_fit", "popnca", "simulation", "plot"]),
                ),
                ("spec", reference("AnalysisSpec")),
                ("status", reference("AnalysisStatus")),
                ("result", nullable(reference("AnalysisResult"))),
            ],
            &["id", "label", "name", "kind", "spec", "status", "result"],
        ),
        "PopNcaRoute" => one_of_strings(&["oral", "subcutaneous", "iv_bolus"]),
        "PopNcaUnits" => object(
            vec![
                ("time", string()),
                ("concentration", string()),
                ("dose", string()),
            ],
            &["time", "concentration", "dose"],
        ),
        "PopNcaResidualPolicy" => described(
            json!({
                "oneOf": [
                    object(vec![("kind", json!({ "const": "historical" }))], &["kind"]),
                    object(
                        vec![
                            ("kind", json!({ "const": "fixed_proportional" })),
                            ("fraction", json!({ "type": "number", "exclusiveMinimum": 0 })),
                        ],
                        &["kind", "fraction"],
                    ),
                ]
            }),
            "Residual variance model: `historical` (8% proportional) or `fixed_proportional` with custom `fraction` (> 0).",
        ),
        "PopNcaPeakPolicy" => described(
            one_of_strings(&["v3_only", "c3_extravascular"]),
            "Peak estimation policy: `v3_only` (81-pt V3 peak) or `c3_extravascular` (decoupled 1601-pt NormBatErl peak for oral/subcutaneous).",
        ),
        "PopNcaInterval" => object(vec![("lo", number()), ("hi", number())], &["lo", "hi"]),
        "PopNcaPeak" => open_object(
            vec![
                ("cmax", number()),
                ("cmax_81", number()),
                ("tmax", nullable(number())),
                ("tmax_81", nullable(number())),
                ("ci95", nullable(reference("PopNcaInterval"))),
                ("grid_len", integer()),
                ("horizon", number()),
                ("c_0_plus", number()),
                ("discretization_abs_err", nullable(number())),
                ("discretization_rel_err_pct", nullable(number())),
            ],
            &["cmax", "cmax_81", "grid_len", "horizon", "c_0_plus"],
        ),
        "PopNcaSubject" => {
            let curve_pt = object(
                vec![("time", number()), ("conc", number())],
                &["time", "conc"],
            );
            open_object(
                vec![
                    ("id", string()),
                    ("t_last", number()),
                    ("auc_inf", nullable(number())),
                    ("auc_inf_ci95", nullable(reference("PopNcaInterval"))),
                    ("auc_last", nullable(number())),
                    ("t_half", nullable(number())),
                    ("t_half_ci95", nullable(reference("PopNcaInterval"))),
                    ("t_half_fallback", boolean()),
                    ("part_info", nullable(number())),
                    ("d_mahal2", nullable(number())),
                    ("pwres_max", nullable(number())),
                    ("no_quantified_obs", boolean()),
                    ("peak_v3", nullable(reference("PopNcaPeak"))),
                    ("peak_c3", nullable(reference("PopNcaPeak"))),
                    (
                        "peak_status",
                        one_of_strings(&[
                            "not_requested",
                            "not_applicable",
                            "computed",
                            "unavailable",
                            "failed",
                        ]),
                    ),
                    ("compatibility_gap", nullable(number())),
                    ("geom_compat_ok", nullable(boolean())),
                    ("bonferroni_width_mult", nullable(number())),
                    ("curve_v3", array_of(curve_pt.clone())),
                    ("curve_c3", nullable(array_of(curve_pt))),
                    ("failed", boolean()),
                ],
                &[
                    "id",
                    "t_last",
                    "t_half_fallback",
                    "no_quantified_obs",
                    "peak_status",
                    "curve_v3",
                    "failed",
                ],
            )
        }
        "PopOptions" => described(
            object(
                vec![
                    (
                        "method",
                        nullable(one_of_strings(&["foce_i", "foce", "fo", "saem"])),
                    ),
                    (
                        "ofv_convention",
                        nullable(one_of_strings(&["full", "no_2pi"])),
                    ),
                    (
                        "covariance",
                        nullable(one_of_strings(&["sandwich", "r", "s"])),
                    ),
                    ("exclude_subjects", array_of(string())),
                    ("evaluate_only", boolean()),
                    ("seed", nullable(json!({ "type": "integer", "minimum": 0 }))),
                    ("saem", nullable(reference("SaemOptions"))),
                ],
                &[],
            ),
            "Options of the population fit; every field is optional. method: foce_i (FOCE with interaction, the default), foce, fo or saem. ofv_convention: full (the default, with N ln 2 pi) or no_2pi. covariance: the kind printed in `se`, sandwich (the default), r or s. exclude_subjects: labels of subjects left out. evaluate_only: the objective, the conditional modes and the diagnostics at the given parameters (`initial`, `omega`, `error_init`), with no iteration. seed and saem apply to method = saem only (refused for foce_i, foce and fo).",
        ),
        "SaemOptions" => described(
            object(
                vec![
                    (
                        "k1",
                        nullable(json!({ "type": "integer", "minimum": 1, "maximum": 10000 })),
                    ),
                    (
                        "k2",
                        nullable(json!({ "type": "integer", "minimum": 1, "maximum": 10000 })),
                    ),
                    (
                        "alpha",
                        nullable(
                            json!({ "type": "number", "exclusiveMinimum": 0.5, "maximum": 1.0 }),
                        ),
                    ),
                    (
                        "n_chains",
                        nullable(json!({ "type": "integer", "minimum": 1, "maximum": 32 })),
                    ),
                    (
                        "burn_in",
                        nullable(json!({ "type": "integer", "minimum": 0, "maximum": 100 })),
                    ),
                    (
                        "mcmc_steps",
                        nullable(json!({
                            "type": "array",
                            "items": { "type": "integer", "minimum": 0, "maximum": 20 },
                            "minItems": 3,
                            "maxItems": 3,
                        })),
                    ),
                    (
                        "is_draws",
                        nullable(json!({ "type": "integer", "minimum": 100, "maximum": 100000 })),
                    ),
                    (
                        "is_proposal",
                        nullable(one_of_strings(&["student_t", "gaussian"])),
                    ),
                    (
                        "is_df",
                        nullable(json!({ "type": "integer", "minimum": 3, "maximum": 100 })),
                    ),
                    ("simulated_annealing", nullable(boolean())),
                    (
                        "trace_stride",
                        nullable(json!({ "type": "integer", "minimum": 1, "maximum": 100 })),
                    ),
                ],
                &[],
            ),
            "Hyperparameters for method = saem; every field is optional. k1: exploratory iterations (gamma = 1, default 300). k2: smoothing iterations (default 150). alpha: Robbins-Monro exponent in (0.5, 1.0] (default 1.0). n_chains: parallel MCMC chains per subject (default auto). burn_in: initial frozen MCMC sweeps (default 5). mcmc_steps: sweeps per kernel [prior, mv_rw, 1d_rw] (default [2, 2, 2]). is_draws: Importance Sampling draws per subject (default 5000). is_proposal: student_t (default) or gaussian. is_df: Student-t degrees of freedom (default 5, refused for gaussian). simulated_annealing: variance floor during k <= k1 / 2 (default true). trace_stride: recorded iteration stride (default 1).",
        ),
        "SaemTraceRow" => object(
            vec![
                ("iteration", integer()),
                ("phase", one_of_strings(&["k1", "k2"])),
                ("gamma", number()),
                ("annealing_active", boolean()),
                (
                    "parameters",
                    json!({ "type": "object", "additionalProperties": number() }),
                ),
                (
                    "acceptance",
                    json!({
                        "type": "array",
                        "items": number(),
                        "minItems": 3,
                        "maxItems": 3,
                    }),
                ),
            ],
            &[
                "iteration",
                "phase",
                "gamma",
                "annealing_active",
                "parameters",
                "acceptance",
            ],
        ),
        "SaemMcmcSummary" => object(
            vec![
                (
                    "acceptance_k1",
                    json!({
                        "type": "array",
                        "items": number(),
                        "minItems": 3,
                        "maxItems": 3,
                    }),
                ),
                (
                    "acceptance_k2",
                    json!({
                        "type": "array",
                        "items": number(),
                        "minItems": 3,
                        "maxItems": 3,
                    }),
                ),
                ("tau_mv", number()),
                ("tau_1d", array_of(number())),
            ],
            &["acceptance_k1", "acceptance_k2", "tau_mv", "tau_1d"],
        ),
        "SaemSubjectIs" => object(
            vec![
                ("id", string()),
                ("ess", number()),
                ("mc_se_ofv", number()),
                ("ebe_fallback", boolean()),
            ],
            &["id", "ess", "mc_se_ofv", "ebe_fallback"],
        ),
        "SaemIsSummary" => object(
            vec![
                ("proposal", one_of_strings(&["student_t", "gaussian"])),
                ("df", integer()),
                ("draws", integer()),
                ("log_likelihood", number()),
                ("ofv", number()),
                ("mc_se_log_likelihood", number()),
                ("mc_se_ofv", number()),
                ("ess_min", number()),
                ("ess_median", number()),
                ("ess_ratio_min", number()),
                ("rejected_draws", integer()),
                ("per_subject", array_of(reference("SaemSubjectIs"))),
                ("flags", array_of(string())),
            ],
            &[
                "proposal",
                "draws",
                "log_likelihood",
                "ofv",
                "mc_se_log_likelihood",
                "mc_se_ofv",
                "ess_min",
                "ess_median",
                "ess_ratio_min",
                "rejected_draws",
                "per_subject",
                "flags",
            ],
        ),
        "SaemDiagnostics" => object(
            vec![
                ("seed", integer()),
                ("rng_spec", string()),
                ("k1", integer()),
                ("k2", integer()),
                ("alpha", number()),
                ("n_chains", integer()),
                ("burn_in", integer()),
                (
                    "mcmc_steps",
                    json!({
                        "type": "array",
                        "items": integer(),
                        "minItems": 3,
                        "maxItems": 3,
                    }),
                ),
                ("simulated_annealing", boolean()),
                ("ebe_fallbacks", integer()),
                ("predicted_ofv_decrease", number()),
                ("mcmc", reference("SaemMcmcSummary")),
                ("importance_sampling", reference("SaemIsSummary")),
                ("trace", array_of(reference("SaemTraceRow"))),
            ],
            &[
                "seed",
                "rng_spec",
                "k1",
                "k2",
                "alpha",
                "n_chains",
                "burn_in",
                "mcmc_steps",
                "simulated_annealing",
                "ebe_fallbacks",
                "importance_sampling",
            ],
        ),
        "PopEstimate" => described(
            json!({
                "type": "object",
                "properties": {
                    "omega_diagonal": { "type": "object", "additionalProperties": number() },
                    "omega_full": array_of(array_of(number())),
                    "omega_sd": { "type": "object", "additionalProperties": number() },
                    "omega_correlation": array_of(array_of(number())),
                    "xi": { "type": "object", "additionalProperties": number() },
                },
                "required": ["omega_diagonal", "omega_full", "omega_sd", "omega_correlation", "xi"],
                "additionalProperties": number(),
            }),
            "The estimates in the units of the data: each typical value by parameter name, the variances of omega by random effect (omega_diagonal), omega in the order of random_effects (omega_full), the standard deviations (omega_sd) and correlations of omega, and the error parameters by key a, b (xi).",
        ),
        "PopStandardErrors" => described(
            json!({
                "type": "object",
                "properties": {
                    "omega_diagonal": { "type": "object", "additionalProperties": nullable(number()) },
                    "omega_full": array_of(array_of(nullable(number()))),
                    "omega_sd": { "type": "object", "additionalProperties": nullable(number()) },
                    "omega_correlation": array_of(array_of(nullable(number()))),
                    "xi": { "type": "object", "additionalProperties": nullable(number()) },
                },
                "required": ["omega_diagonal", "omega_full", "omega_sd", "omega_correlation", "xi"],
                "additionalProperties": nullable(number()),
            }),
            "Standard errors with the keys of the estimates; null where not calculated, fixed, on a bound or held at 0.",
        ),
        "PopSubject" => described(
            object(
                vec![
                    ("id", string()),
                    ("n_observations", integer()),
                    ("ofv", number()),
                    ("eta_hat", nullable(array_of(number()))),
                    ("eta_hat_reason", one_of_strings(&["fo", "no_observations"])),
                    ("newton_decrement", nullable(number())),
                    ("time", array_of(number())),
                    ("y", array_of(number())),
                    ("pred", array_of(number())),
                    ("ipred", nullable(array_of(number()))),
                    ("iwres", nullable(array_of(nullable(number())))),
                    ("cwres_cholesky", nullable(array_of(nullable(number())))),
                    ("cwres_diagonal", nullable(array_of(nullable(number())))),
                ],
                &[
                    "id",
                    "n_observations",
                    "ofv",
                    "eta_hat",
                    "newton_decrement",
                    "time",
                    "y",
                    "pred",
                    "ipred",
                    "iwres",
                    "cwres_cholesky",
                    "cwres_diagonal",
                ],
            ),
            "One subject of the answer. time, y, pred, ipred and iwres are its diagnostics at the point of the answer, one element per observation used, in the order of the subject: the time since the dose, the observation, PRED (the typical individual), IPRED (at eta_hat) and IWRES = (y - IPRED)/sd(IPRED). ipred and iwres are null when eta_hat is null (after fo, or for a subject with no observation used); an element of iwres is null where it is not a finite number. cwres_cholesky is the default CWRES (POP-DIA-02): w = L^-1 (y - E) with C = L L^T the linearised covariance at eta_hat, in the order of the observations, so that the sum of w^2 is the squared-distance term of the subject's OFV. cwres_diagonal is the second column: (y - E)/sqrt(C_jj), each residual by its own marginal standard deviation, which does not depend on the order. Both are null after fo, where no eta_hat exists, and for a subject that diagnostics_note lists; an element is null where it is not a finite number. For a subject that diagnostics_note lists as having no PRED, IPRED, IWRES or CWRES, every one of these arrays that is not null is empty.",
        ),
        "PopSubjectInfluence" => object(
            vec![
                ("id", string()),
                ("n_observations", integer()),
                ("ofv", number()),
                ("score_norm", number()),
                ("leverage", nullable(number())),
                ("screen", reference("PopInfluenceScreen")),
                ("refit", nullable(reference("PopInfluenceRefit"))),
            ],
            &[
                "id",
                "n_observations",
                "ofv",
                "score_norm",
                "leverage",
                "screen",
                "refit",
            ],
        ),
        "PopInfluenceScreen" => described(
            object(
                vec![
                    (
                        "dfbeta",
                        nullable(json!({ "type": "object", "additionalProperties": number() })),
                    ),
                    ("cook_distance", nullable(number())),
                    ("delta_ofv", nullable(number())),
                    ("regularized", boolean()),
                ],
                &["dfbeta", "cook_distance", "delta_ofv", "regularized"],
            ),
            "The one-step screen of leaving a subject or a group out: one Newton step from the full-data fit, with no refit (POP-INF-04 to -07). It is an approximation used to decide what to refit, not an estimate of what a refit gives. dfbeta is the shifted estimate minus the full estimate on the user parameters; cook_distance is delta' H delta / (2 d); delta_ofv is the predicted change of the remaining cohort's OFV (not positive unless regularized); regularized says that H minus the removed curvature was not positive definite and the full H was used. Every number is null when no parameter is free or the removed set is empty or holds every subject.",
        ),
        "PopInfluenceRefit" => described(
            object(
                vec![
                    ("status", string()),
                    ("iterations", integer()),
                    (
                        "dfbeta",
                        nullable(json!({ "type": "object", "additionalProperties": number() })),
                    ),
                    ("cook_distance", nullable(number())),
                    ("delta_ofv", nullable(number())),
                    ("ofv", nullable(number())),
                ],
                &[
                    "status",
                    "iterations",
                    "dfbeta",
                    "cook_distance",
                    "delta_ofv",
                    "ofv",
                ],
            ),
            "A real leave-out refit (POP-INF-12): the model fitted again without the subject or the group, from the full-data estimate and modes, with the same method, options, fixed values and bounds. status is a status of the fit (converged, at_bound, max_iterations, no_decrease, singular, non_finite, inner_failed) or the code of the refusal of the remaining cohort (too_few_subjects, too_few_observations); the numbers are null unless it is converged or at_bound. dfbeta is the refit estimate minus the full estimate; cook_distance is the screen's formula on the real shift of phi over the free coordinates of the full fit; delta_ofv is the remaining cohort's OFV at the refit minus at the full estimate; ofv is the remaining cohort's OFV at the refit.",
        ),
        "PopGroupReceipt" => object(
            vec![
                ("subjects", array_of(string())),
                ("n_subjects", integer()),
                ("n_observations", integer()),
                ("ofv", number()),
                ("ofv_share", nullable(number())),
                ("score_norm", number()),
                ("leverage", nullable(number())),
                ("dimension_share", nullable(number())),
                ("screen", reference("PopInfluenceScreen")),
                ("refit", nullable(reference("PopInfluenceRefit"))),
            ],
            &[
                "subjects",
                "n_subjects",
                "n_observations",
                "ofv",
                "ofv_share",
                "score_norm",
                "leverage",
                "dimension_share",
                "screen",
                "refit",
            ],
        ),
        "UnitWarning" => object(
            vec![("code", string()), ("message", string())],
            &["code", "message"],
        ),
        "Seal" => described(
            object(
                vec![
                    ("format", json!({ "type": "integer", "minimum": 1 })),
                    (
                        "sha256",
                        json!({ "type": "string", "pattern": "^[0-9a-f]{64}$" }),
                    ),
                    ("engine", string()),
                    ("commit", string()),
                    (
                        "input",
                        json!({ "type": "string", "pattern": "^[0-9a-f]{64}$" }),
                    ),
                ],
                &["format", "sha256"],
            ),
            "The seal of a command: the SHA-256 of its canonical text (the command, the parameters as received and the result, or the code of the error), and where it was made. engine, commit and input are provenance and are not in the hash.",
        ),
        "ReplayStep" => object(
            vec![
                ("seq", json!({ "type": "integer", "minimum": 1 })),
                ("command", string()),
                (
                    "status",
                    one_of_strings(&["match", "diverged", "no_seal", "not_replayable", "blocked"]),
                ),
                (
                    "stored",
                    json!({ "type": "string", "pattern": "^[0-9a-f]{64}$" }),
                ),
                (
                    "recomputed",
                    json!({ "type": "string", "pattern": "^[0-9a-f]{64}$" }),
                ),
                ("note", string()),
            ],
            &["seq", "command", "status"],
        ),
        "EngineId" => described(
            object(vec![("version", string()), ("commit", string())], &[]),
            "An engine: its version, and the git commit it was built from when that was known.",
        ),
        _ => return None,
    })
}

/// The result of a population fit as the project stores it, with the `extra` properties (the `kind`
/// of an analysis result, the `analysis` of the answer of `pop.fit`).
pub(crate) fn pop_fit_result(extra: Vec<(&str, Value)>, extra_required: &[&str]) -> Value {
    let mut properties = vec![
        (
            "status",
            one_of_strings(&[
                "converged",
                "max_iterations",
                "no_decrease",
                "singular",
                "non_finite",
                "at_bound",
                "inner_failed",
                "evaluated",
            ]),
        ),
        ("method", one_of_strings(&["foce_i", "foce", "fo", "saem"])),
        ("ofv_convention", one_of_strings(&["full", "no_2pi"])),
        ("ofv", number()),
        ("n_subjects", integer()),
        ("n_observations", integer()),
        ("random_effects", array_of(string())),
        (
            "xi_used",
            json!({ "type": "object", "additionalProperties": object(
                vec![("value", number()), ("source", string())],
                &["value", "source"],
            ) }),
        ),
        ("subjects", array_of(reference("PopSubject"))),
        ("eta_shrinkage", array_of(nullable(number()))),
        ("eps_shrinkage", nullable(number())),
        ("k", integer()),
        ("aic", nullable(number())),
        ("bic", nullable(number())),
        ("bic_lme", nullable(number())),
        ("saem", reference("SaemDiagnostics")),
        ("estimate", reference("PopEstimate")),
        ("se", reference("PopStandardErrors")),
        (
            "se_by_kind",
            json!({ "type": "object", "additionalProperties": reference("PopStandardErrors") }),
        ),
        (
            "covariance",
            open_object(
                vec![
                    ("printed", one_of_strings(&["sandwich", "r", "s"])),
                    ("labels", array_of(string())),
                    ("correlation", nullable(array_of(array_of(number())))),
                    ("eigenvalues", nullable(array_of(number()))),
                    ("condition_number", nullable(number())),
                    (
                        "rse",
                        json!({ "type": "object", "additionalProperties": nullable(number()) }),
                    ),
                    ("flags", array_of(string())),
                    ("collapsed", array_of(string())),
                ],
                &["printed", "labels", "flags"],
            ),
        ),
        ("iterations", integer()),
        (
            "trace",
            array_of(open_object(
                vec![
                    ("iteration", integer()),
                    ("ofv", number()),
                    (
                        "parameters",
                        json!({ "type": "object", "additionalProperties": number() }),
                    ),
                ],
                &["iteration", "ofv", "parameters"],
            )),
        ),
        (
            "start",
            object(
                vec![
                    ("kind", one_of_strings(&["user", "two_stage", "mixed"])),
                    (
                        "sources",
                        json!({ "type": "object", "additionalProperties": string() }),
                    ),
                    ("left_out", array_of(string())),
                    ("note", string()),
                ],
                &["kind", "sources", "left_out"],
            ),
        ),
        (
            "diagnostics_note",
            described(
                string(),
                "Present only when the final re-evaluation of a fit at its estimate failed: why, and which subjects have empty diagnostics. The other values are those the fit computed at the estimate.",
            ),
        ),
        (
            "refused_subjects",
            array_of(object(
                vec![("subject", string()), ("message", string())],
                &["subject", "message"],
            )),
        ),
        ("notes", array_of(string())),
    ];
    properties.extend(extra);
    let mut required = vec![
        "status",
        "method",
        "ofv_convention",
        "ofv",
        "n_subjects",
        "n_observations",
        "random_effects",
        "xi_used",
        "subjects",
        "eta_shrinkage",
        "eps_shrinkage",
        "k",
        "aic",
        "bic",
    ];
    required.extend(extra_required);
    object(properties, &required)
}

/// The result of `pop.influence`: exact additive OFV/leverage receipts, the one-step screen of each
/// leave-out (DFBETA, Cook's distance, predicted OFV change; no refit) and the real refits of the
/// subjects in `refit_ranking` and of the groups (POP-INF-12).
pub(crate) fn pop_influence_result() -> Value {
    object(
        vec![
            ("analysis", reference("Id")),
            ("status", one_of_strings(&["converged", "at_bound"])),
            ("method", one_of_strings(&["foce_i", "foce", "fo"])),
            ("ofv_convention", one_of_strings(&["full", "no_2pi"])),
            ("ofv", number()),
            ("n_subjects", integer()),
            ("n_observations", integer()),
            ("free_parameters", integer()),
            ("total_leverage", nullable(number())),
            (
                "parameters",
                json!({ "type": "object", "additionalProperties": number() }),
            ),
            ("subjects", array_of(reference("PopSubjectInfluence"))),
            (
                "groups",
                json!({ "type": "object", "additionalProperties": reference("PopGroupReceipt") }),
            ),
            (
                "refit_ranking",
                described(
                    array_of(string()),
                    "The ids of the subjects that were refitted, in the order of the screen's predicted drop of the remaining cohort's OFV (largest first).",
                ),
            ),
            (
                "refused_subjects",
                array_of(object(
                    vec![("subject", string()), ("message", string())],
                    &["subject", "message"],
                )),
            ),
            ("notes", array_of(string())),
        ],
        &[
            "status",
            "method",
            "ofv_convention",
            "ofv",
            "n_subjects",
            "n_observations",
            "free_parameters",
            "total_leverage",
            "parameters",
            "subjects",
            "groups",
            "refit_ranking",
        ],
    )
}

// ---- a minimal validator, for the tests ---------------------------------------------------

#[cfg(test)]
pub(crate) mod validate {
    //! Just enough of JSON Schema to check the schemas of this crate against real values.

    use serde_json::Value;

    /// Checks `instance` against `schema` (whose `$defs` resolve `$ref`).
    pub(crate) fn check(root: &Value, schema: &Value, instance: &Value) -> Result<(), String> {
        walk(root, schema, instance, "$")
    }

    fn type_matches(name: &str, v: &Value) -> bool {
        match name {
            "object" => v.is_object(),
            "array" => v.is_array(),
            "string" => v.is_string(),
            "boolean" => v.is_boolean(),
            "null" => v.is_null(),
            "number" => v.is_number(),
            "integer" => v.is_i64() || v.is_u64() || v.as_f64().is_some_and(|x| x.fract() == 0.0),
            _ => false,
        }
    }

    fn walk(root: &Value, schema: &Value, v: &Value, path: &str) -> Result<(), String> {
        let Some(s) = schema.as_object() else {
            return match schema {
                Value::Bool(true) => Ok(()),
                _ => Err(format!("{path}: schema is not an object")),
            };
        };
        if let Some(Value::String(r)) = s.get("$ref") {
            let name = r
                .strip_prefix("#/$defs/")
                .ok_or_else(|| format!("{path}: unsupported $ref {r}"))?;
            let target = root
                .pointer(&format!("/$defs/{name}"))
                .ok_or_else(|| format!("{path}: unresolved $ref {r}"))?;
            return walk(root, target, v, path);
        }
        if let Some(t) = s.get("type") {
            let ok = match t {
                Value::String(n) => type_matches(n, v),
                Value::Array(ns) => ns
                    .iter()
                    .any(|n| n.as_str().is_some_and(|n| type_matches(n, v))),
                _ => false,
            };
            if !ok {
                return Err(format!("{path}: expected type {t}, got {v}"));
            }
        }
        if let Some(Value::Array(options)) = s.get("enum") {
            if !options.contains(v) {
                return Err(format!("{path}: {v} is not one of {options:?}"));
            }
        }
        if let Some(c) = s.get("const") {
            if c != v {
                return Err(format!("{path}: expected {c}, got {v}"));
            }
        }
        if let Some(x) = v.as_f64() {
            let bound = |key: &str| s.get(key).and_then(Value::as_f64);
            if bound("minimum").is_some_and(|m| x < m) {
                return Err(format!("{path}: {x} below minimum"));
            }
            if bound("maximum").is_some_and(|m| x > m) {
                return Err(format!("{path}: {x} above maximum"));
            }
            if bound("exclusiveMinimum").is_some_and(|m| x <= m) {
                return Err(format!("{path}: {x} not above exclusive minimum"));
            }
            if bound("exclusiveMaximum").is_some_and(|m| x >= m) {
                return Err(format!("{path}: {x} not below exclusive maximum"));
            }
        }
        if let Some(text) = v.as_str() {
            let len = |key: &str| s.get(key).and_then(Value::as_u64);
            let n = text.chars().count() as u64;
            if len("minLength").is_some_and(|m| n < m) || len("maxLength").is_some_and(|m| n > m) {
                return Err(format!("{path}: length {n} out of range"));
            }
        }
        if let Some(items) = v.as_array() {
            let count = |key: &str| s.get(key).and_then(Value::as_u64);
            let n = items.len() as u64;
            if count("minItems").is_some_and(|m| n < m) || count("maxItems").is_some_and(|m| n > m)
            {
                return Err(format!("{path}: {n} items out of range"));
            }
            if let Some(item_schema) = s.get("items") {
                for (i, item) in items.iter().enumerate() {
                    walk(root, item_schema, item, &format!("{path}[{i}]"))?;
                }
            }
        }
        if let Some(map) = v.as_object() {
            let n = map.len() as u64;
            let count = |key: &str| s.get(key).and_then(Value::as_u64);
            if count("minProperties").is_some_and(|m| n < m)
                || count("maxProperties").is_some_and(|m| n > m)
            {
                return Err(format!("{path}: {n} properties out of range"));
            }
            if let Some(Value::Array(required)) = s.get("required") {
                for r in required.iter().filter_map(Value::as_str) {
                    if !map.contains_key(r) {
                        return Err(format!("{path}: missing required property `{r}`"));
                    }
                }
            }
            let props = s.get("properties").and_then(Value::as_object);
            for (k, item) in map {
                match props.and_then(|p| p.get(k)) {
                    Some(prop_schema) => walk(root, prop_schema, item, &format!("{path}.{k}"))?,
                    None => match s.get("additionalProperties") {
                        Some(Value::Bool(false)) => {
                            return Err(format!("{path}: unexpected property `{k}`"));
                        }
                        Some(extra @ Value::Object(_)) => {
                            walk(root, extra, item, &format!("{path}.{k}"))?;
                        }
                        _ => {}
                    },
                }
            }
        }
        if let Some(Value::Array(subs)) = s.get("allOf") {
            for sub in subs {
                walk(root, sub, v, path)?;
            }
        }
        if let Some(Value::Array(subs)) = s.get("anyOf") {
            if !subs.iter().any(|sub| walk(root, sub, v, path).is_ok()) {
                return Err(format!("{path}: {v} matches none of the alternatives"));
            }
        }
        if let Some(Value::Array(subs)) = s.get("oneOf") {
            let n = subs
                .iter()
                .filter(|sub| walk(root, sub, v, path).is_ok())
                .count();
            if n != 1 {
                return Err(format!(
                    "{path}: {v} matches {n} alternatives, expected exactly one"
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod column_role_tests {
    use caladrius_project::ColumnRole;

    use super::{definition, validate};

    /// `data.import` and `data.preview` return the id of any role a column can have (the event
    /// layout and the declared covariates added several), so the schema must accept all of them.
    #[test]
    fn the_schema_lists_every_column_role() {
        let Some(def) = definition("ColumnRole") else {
            panic!("no ColumnRole definition");
        };
        let listed: Vec<&str> = def["enum"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        for role in ColumnRole::ALL {
            let id = role.id();
            assert!(
                listed.contains(&id),
                "role `{id}` is missing from the schema"
            );
            let value = serde_json::to_value(role).unwrap();
            assert!(
                validate::check(&serde_json::json!({}), &def, &value).is_ok(),
                "`{id}` does not validate"
            );
        }
        assert_eq!(listed.len(), ColumnRole::ALL.len());
    }
}
