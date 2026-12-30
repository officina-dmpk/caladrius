//! `pop.fit`: the population fit (`specs/population.md`, FOCE with interaction by default) of a model
//! to every subject of a worksheet.

use std::collections::BTreeMap;

use caladrius_fit::Bounds;
use caladrius_fit::pop::{DEFAULT_REFIT_TOP, PopOptions, RefitPlan};
use caladrius_models::ModelId;
use caladrius_project::{
    AnalysisId, AnalysisResult, AnalysisSpec, PopFitSpec, Project, WorksheetId,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::analysis::{check_target, store};
use super::{CommandDef, parse, respond};
use crate::Engine;
use crate::error::CommandError;
use crate::run;
use crate::schema::{
    array_of, boolean, described, nullable, number, object, one_of_strings, pop_fit_result,
    pop_influence_result, reference, root, string,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PopFitParams {
    #[serde(default)]
    analysis: Option<AnalysisId>,
    #[serde(default)]
    name: Option<String>,
    worksheet: WorksheetId,
    model: ModelId,
    #[serde(default)]
    initial: BTreeMap<String, f64>,
    #[serde(default)]
    random_effects: Option<Vec<String>>,
    #[serde(default)]
    omega: Option<Vec<Vec<f64>>>,
    #[serde(default)]
    omega_shape: Option<String>,
    #[serde(default)]
    error_model: Option<String>,
    #[serde(default)]
    error_init: Option<Vec<f64>>,
    #[serde(default)]
    fixed: BTreeMap<String, f64>,
    #[serde(default)]
    bounds: BTreeMap<String, Bounds>,
    #[serde(default)]
    options: PopOptions,
}

/// `execute("pop.fit")`: reads the subjects, fits, stores the analysis and answers with its result.
/// Synchronous: no job, no progress, no cancel.
fn pop_fit(engine: &mut Engine, params: Value) -> Result<Value, CommandError> {
    let p: PopFitParams = parse("pop.fit", params)?;
    check_target(&engine.project, p.analysis, "pop_fit")?;
    let spec = PopFitSpec {
        worksheet: p.worksheet,
        model: p.model,
        initial: p.initial,
        random_effects: p.random_effects,
        omega: p.omega,
        omega_shape: p.omega_shape,
        error_model: p.error_model,
        error_init: p.error_init,
        fixed: p.fixed,
        bounds: p.bounds,
        options: p.options,
    };
    let result = run::run_pop_fit(&engine.project, &spec)?;
    let id = store(
        &mut engine.project,
        p.analysis,
        p.name.as_deref(),
        AnalysisSpec::PopFit(spec),
        result,
    )?;
    answer(&engine.project, id)
}

/// The stored result, its fields at the top level, with the id of the analysis (`analysis`).
fn answer(project: &Project, id: AnalysisId) -> Result<Value, CommandError> {
    let Some(AnalysisResult::PopFit(run)) = project.analysis(id)?.result() else {
        return Err(CommandError::new(
            "internal_error",
            format!("analysis {id} holds no population fit after the fit was stored"),
        ));
    };
    let mut value = respond(run)?;
    match value.as_object_mut() {
        Some(map) => {
            map.insert("analysis".to_owned(), json!(id));
            Ok(value)
        }
        None => Err(CommandError::new(
            "internal_error",
            "the result of the population fit is not an object",
        )),
    }
}

pub(crate) const POP_FIT: CommandDef = CommandDef {
    id: "pop.fit",
    title: "Fit a population model",
    description: "Population fit of one model to every subject of a worksheet, by FOCE with interaction by default. The subjects are read as `fit.run` reads them (one dose row each, the time measured from the dose, rows without a concentration or below the limit of quantification left out); a subject that the data check refused is left out of the fit and listed in `refused_subjects` with the sentence of its check, and the others are fitted. The other parameters are those of the population request: `model`; `random_effects`, the parameters that carry a log-normal random effect, in the order of the rows of omega; `omega` (q by q) and `omega_shape` (diagonal or block); `error_model` (additive, proportional, combined or combined_sd; required, there is no default) and `error_init` in the units of the data ([a], [b] or [a, b]); `initial`, the starting typical values; `fixed` (a typical value, `a`, `b`, or `omega.<parameter>` held at a value); `bounds`; and `options` (`method` foce_i, foce, fo or saem; `ofv_convention`; `covariance`, the kind printed in `se`; `exclude_subjects`; `evaluate_only`, the objective and the diagnostics at the given parameters with no iteration; and for `saem` only, `seed` and `saem` hyperparameters for K1/K2, alpha, MCMC chains/burn-in/steps, Importance Sampling draws/proposal/df, simulated annealing and trace stride). A typical value left out of `initial` (one-compartment models; `dur` excepted), an `omega` or an `error_init` left out comes from a two-stage start (one fit per subject; `start` says where each starting value came from). For an intravenous infusion model, a `dur` in `fixed` or in `initial` wins over the duration of a subject's dose row: the dose row's duration is then not used, and a note says so (for `fixed.dur`, only when the two differ). A request for an infusion model where neither gives `dur` and a subject's data give no duration is refused with `duration_required`, and stores nothing. The answer has the status, the OFV, AIC and BIC (and `bic_lme` plus the `saem` diagnostics block with MCMC acceptance summary, Importance Sampling OFV/ESS/MC-SE/flags and iteration trajectory after `saem`), `estimate` (each typical value by name, `omega_diagonal`, `omega_full`, `omega_sd`, `omega_correlation`, `xi`) and `se` with the same keys (`se_by_kind` has the sandwich, r and s kinds), the covariance block, the trace (absent after `saem`, which reports `saem.trace`), the eta- and epsilon-shrinkage, and per subject its OFV, its conditional mode `eta_hat` and its diagnostics as arrays with one element per observation used (`time`, `y`, `pred`, `ipred`, `iwres`; `ipred` and `iwres` are null after fo), with the id of the analysis in `analysis`; the result is stored in an analysis object, as `fit.run` stores one. A refusal is an error with the code of the population fit (`invalid_option`, `too_few_subjects`, `too_few_observations`, `non_positive_sigma`, `unbounded_likelihood`, `unsupported_history`, `inner_failed`, and `not_converged`, which `pop.influence` gives for a fit that did not converge) and a sentence that says what to change; it stores nothing. It is not a job: it runs in one step, with no progress and no cancel.",
    mutates: true,
    params: || {
        let bound = object(
            vec![("lower", nullable(number())), ("upper", nullable(number()))],
            &[],
        );
        root(
            "pop.fit parameters",
            object(
                vec![
                    (
                        "analysis",
                        described(
                            reference("Id"),
                            "Update and re-run this population fit instead of creating a new analysis.",
                        ),
                    ),
                    ("name", string()),
                    ("worksheet", reference("Id")),
                    ("model", reference("ModelId")),
                    (
                        "initial",
                        described(
                            json!({ "type": "object", "additionalProperties": number() }),
                            "Starting typical values by parameter name. A parameter left out starts at the two-stage value, except `dur`; a two-compartment model needs every value.",
                        ),
                    ),
                    (
                        "random_effects",
                        described(
                            array_of(string()),
                            "The parameters that carry a random effect, in the order of the rows of omega.",
                        ),
                    ),
                    (
                        "omega",
                        described(
                            nullable(array_of(array_of(number()))),
                            "The starting covariance matrix of the random effects, q by q, in the order of random_effects. Omitted or null: the two-stage start.",
                        ),
                    ),
                    (
                        "omega_shape",
                        nullable(one_of_strings(&["diagonal", "block"])),
                    ),
                    (
                        "error_model",
                        one_of_strings(&["additive", "proportional", "combined", "combined_sd"]),
                    ),
                    (
                        "error_init",
                        described(
                            nullable(array_of(number())),
                            "The starting error parameters in the units of the data: [a] (additive), [b] (proportional) or [a, b]. Omitted or null: the two-stage start, or the residuals at the typical values when it cannot be built.",
                        ),
                    ),
                    (
                        "fixed",
                        described(
                            json!({ "type": "object", "additionalProperties": number() }),
                            "Values held during the fit: a typical value by name, the error parameters a and b, a variance of omega as omega.<parameter>.",
                        ),
                    ),
                    (
                        "bounds",
                        json!({ "type": "object", "additionalProperties": bound }),
                    ),
                    ("options", reference("PopOptions")),
                ],
                &["worksheet", "model", "random_effects", "error_model"],
            ),
        )
    },
    result: || {
        root(
            "pop.fit result",
            pop_fit_result(vec![("analysis", reference("Id"))], &["analysis"]),
        )
    },
    // The examples run on the one-subject worksheet of `data.import`: a fit needs two subjects at
    // least, so the example evaluates the objective and the diagnostics at the given parameters.
    example: || {
        json!({
            "worksheet": 1,
            "model": "pk1.oral_1",
            "initial": { "v": 30.0, "cl": 3.0, "ka": 1.5 },
            "random_effects": ["cl", "v"],
            "omega": [[0.09, 0.0], [0.0, 0.04]],
            "error_model": "additive",
            "error_init": [0.2],
            "options": { "evaluate_only": true },
        })
    },
    run: pop_fit,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PopInfluenceParams {
    #[serde(default)]
    analysis: Option<AnalysisId>,
    #[serde(default)]
    worksheet: Option<WorksheetId>,
    #[serde(default)]
    model: Option<ModelId>,
    #[serde(default)]
    initial: BTreeMap<String, f64>,
    #[serde(default)]
    random_effects: Option<Vec<String>>,
    #[serde(default)]
    omega: Option<Vec<Vec<f64>>>,
    #[serde(default)]
    omega_shape: Option<String>,
    #[serde(default)]
    error_model: Option<String>,
    #[serde(default)]
    error_init: Option<Vec<f64>>,
    #[serde(default)]
    fixed: BTreeMap<String, f64>,
    #[serde(default)]
    bounds: BTreeMap<String, Bounds>,
    #[serde(default)]
    options: PopOptions,
    #[serde(default)]
    groups: BTreeMap<String, Vec<String>>,
    /// Read by [`refit_plan`], so that a wrong value gets the sentence of an option.
    #[serde(default)]
    refit_top: Option<Value>,
    #[serde(default)]
    refit_groups: Option<Value>,
}

/// The refits of `pop.influence` (POP-INF-12) from the two options; a missing or null option takes
/// its default. `refit_top` is a whole number of subjects from 0 up (capped at the number of
/// fitted subjects by the influence itself); `refit_groups` is true or false.
fn refit_plan(top: Option<&Value>, groups: Option<&Value>) -> Result<RefitPlan, CommandError> {
    let mut plan = RefitPlan::default();
    match top {
        None | Some(Value::Null) => {}
        Some(value) => {
            // JSON Schema's `integer` takes 3.0 as well as 3.
            let whole = value
                .as_f64()
                .filter(|x| x.is_finite() && *x >= 0.0 && x.fract() == 0.0);
            let Some(k) = value.as_u64().or_else(|| whole.map(|x| x as u64)) else {
                return Err(CommandError::new(
                    "invalid_option",
                    format!(
                        "option `refit_top`: {value} is not a whole number of subjects; give an integer from 0 (no subject is refitted) upward, {DEFAULT_REFIT_TOP} by default"
                    ),
                ));
            };
            // A count above the address space of the platform is more than any cohort, and it is
            // capped at the number of subjects anyway: saturating keeps wasm32 and 64-bit alike.
            plan.top = usize::try_from(k).unwrap_or(usize::MAX);
        }
    }
    match groups {
        None | Some(Value::Null) => {}
        Some(Value::Bool(b)) => plan.groups = *b,
        Some(value) => {
            return Err(CommandError::new(
                "invalid_option",
                format!(
                    "option `refit_groups`: {value} is not true or false; give true (each group is refitted, the default) or false"
                ),
            ));
        }
    }
    Ok(plan)
}

/// `execute("pop.influence")`: computes Mubble per-subject and per-group influence diagnostics for
/// a stored population fit or a direct worksheet specification, without mutating the project.
fn pop_influence(engine: &mut Engine, params: Value) -> Result<Value, CommandError> {
    let p: PopInfluenceParams = parse("pop.influence", params)?;
    let plan = refit_plan(p.refit_top.as_ref(), p.refit_groups.as_ref())?;
    if let Some(id) = p.analysis {
        if p.worksheet.is_some()
            || p.model.is_some()
            || !p.initial.is_empty()
            || p.random_effects.is_some()
            || p.omega.is_some()
            || p.omega_shape.is_some()
            || p.error_model.is_some()
            || p.error_init.is_some()
            || !p.fixed.is_empty()
            || !p.bounds.is_empty()
            || p.options != PopOptions::default()
        {
            return Err(CommandError::invalid(
                "pop.influence",
                "give either `analysis` (with optional `groups`, `refit_top` and `refit_groups`) or a direct worksheet specification, not both",
            ));
        }
        let result = run::run_pop_influence_stored(&engine.project, id, p.groups, plan)?;
        let mut value = respond(&result)?;
        if let Some(map) = value.as_object_mut() {
            map.insert("analysis".to_owned(), json!(id));
        }
        return Ok(value);
    }
    let (Some(worksheet), Some(model)) = (p.worksheet, p.model) else {
        return Err(CommandError::invalid(
            "pop.influence",
            "give either `analysis` or both `worksheet` and `model`",
        ));
    };
    let spec = PopFitSpec {
        worksheet,
        model,
        initial: p.initial,
        random_effects: p.random_effects,
        omega: p.omega,
        omega_shape: p.omega_shape,
        error_model: p.error_model,
        error_init: p.error_init,
        fixed: p.fixed,
        bounds: p.bounds,
        options: p.options,
    };
    respond(&run::run_pop_influence(
        &engine.project,
        &spec,
        p.groups,
        plan,
    )?)
}

pub(crate) const POP_INFLUENCE: CommandDef = CommandDef {
    id: "pop.influence",
    title: "Compute subject and group influence",
    description: "Computes Mubble per-subject and per-group influence diagnostics of a population fit, without mutating the project, in three layers. Exact: the OFV partition (`ofv`, and for a group `ofv_share`), the outer score norm and the leverage tr(H^-1 H_i). Screen (`screen`): `dfbeta` on the user parameters, `cook_distance`, `delta_ofv` (the predicted change of the remaining cohort's OFV, not positive unless `regularized`) and `regularized`, all from one Newton step built on the full-data fit with no refit; the screen is a one-step approximation used to decide what to refit, not an estimate of what a refit gives (it is off by large factors for the most influential subject). Refit (`refit`): the model fitted again without a subject or a group, with the same method, options, fixed values and bounds, started from the full-data estimate and modes: `status`, `iterations`, and, when the refit converged, `dfbeta` (refit minus full estimate), `cook_distance` (the screen's formula on the real shift), `delta_ofv` (the remaining cohort's OFV at the refit minus at the full estimate) and `ofv`; a refit that fails or does not converge is reported with its status and null numbers, never as an error. `refit_top` (an integer from 0, default 3, capped at the number of subjects) refits the subjects with the most negative screen `delta_ofv` (the largest predicted drop; a positive value, possible only when `regularized`, after every negative one; a null or non-finite value last; ties in the order of the data), listed in that order in `refit_ranking`; `refit_groups` (default true) refits without each group, so every group is refitted by default. Each refit, of a subject or of a group, costs about one fit. It needs a converged fit: the status of the fit must be `converged` or `at_bound`, `method` = `saem` is refused (`invalid_option`), and `options.evaluate_only` is refused (`invalid_option`, `not_converged` for any other status). Give either an existing `pop_fit` `analysis` id (plus optional `groups`, `refit_top` and `refit_groups`) or a direct `worksheet` and `model` population specification. With `analysis`, the analysis must have a fresh result (`no_result` if it was never run, `stale_analysis` if the data or options changed since: run `analysis.run` again) whose stored status is `converged` or `at_bound` (`not_converged` for any other status, or for a stored evaluation without estimates); the fit is then run again from the stored estimates, a variance held by `fixed` taken from there, and a note says if the refit reached another OFV than the stored fit. The notes are those of the stored fit.",
    mutates: false,
    params: || {
        let bound = object(
            vec![("lower", nullable(number())), ("upper", nullable(number()))],
            &[],
        );
        root(
            "pop.influence parameters",
            object(
                vec![
                    (
                        "analysis",
                        described(
                            reference("Id"),
                            "Inspect an existing population fit analysis instead of supplying worksheet and model fields. Its result must be fresh and converged; the fit is run again from its stored estimates.",
                        ),
                    ),
                    ("worksheet", reference("Id")),
                    ("model", reference("ModelId")),
                    (
                        "initial",
                        json!({ "type": "object", "additionalProperties": number() }),
                    ),
                    ("random_effects", array_of(string())),
                    ("omega", nullable(array_of(array_of(number())))),
                    (
                        "omega_shape",
                        nullable(one_of_strings(&["diagonal", "block"])),
                    ),
                    (
                        "error_model",
                        one_of_strings(&["additive", "proportional", "combined", "combined_sd"]),
                    ),
                    ("error_init", nullable(array_of(number()))),
                    (
                        "fixed",
                        json!({ "type": "object", "additionalProperties": number() }),
                    ),
                    (
                        "bounds",
                        json!({ "type": "object", "additionalProperties": bound }),
                    ),
                    ("options", reference("PopOptions")),
                    (
                        "groups",
                        described(
                            json!({ "type": "object", "additionalProperties": array_of(string()) }),
                            "Named cohorts of subject labels for exact group receipts (sums of the OFV partition), the one-step screen and the real refit of leaving each group out.",
                        ),
                    ),
                    (
                        "refit_top",
                        described(
                            nullable(json!({ "type": "integer", "minimum": 0 })),
                            "How many subjects to refit, taken by the screen's largest predicted drop of the remaining cohort's OFV (refit_ranking); 3 by default (null takes the default), capped at the number of subjects, 0 for none.",
                        ),
                    ),
                    (
                        "refit_groups",
                        described(
                            nullable(boolean()),
                            "Refit without each group of `groups` (default true, so every group is refitted; each group refit costs about one fit). Null takes the default.",
                        ),
                    ),
                ],
                &[],
            ),
        )
    },
    result: || root("pop.influence result", pop_influence_result()),
    // A correct call, refused with `too_few_subjects` on the one-subject worksheet of the
    // `data.import` example: the influence needs a converged fit, and a fit needs two subjects at
    // least. The result is checked against its schema by the tests of `pop.influence` on Theoph.
    example: || {
        json!({
            "worksheet": 1,
            "model": "pk1.oral_1",
            "initial": { "v": 30.0, "cl": 3.0, "ka": 1.5 },
            "random_effects": ["cl", "v"],
            "omega": [[0.09, 0.0], [0.0, 0.04]],
            "error_model": "additive",
            "error_init": [0.2],
            "options": { "method": "fo" },
            "refit_top": 3,
            "refit_groups": true,
        })
    },
    run: pop_influence,
};
