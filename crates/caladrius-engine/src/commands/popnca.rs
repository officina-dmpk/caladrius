//! `popnca.run`: Pop-NCA V3 Laplace-EM, optional decoupled C3 peak estimation, and optional
//! diagonal proportional noise diagnostic.

use caladrius_popnca::{PeakPolicy, ResidualPolicy, Route};
use caladrius_project::{AnalysisId, AnalysisSpec, PopNcaSpec, PopNcaUnits, WorksheetId};
use serde::Deserialize;
use serde_json::{Value, json};

use super::analysis::{check_target, store, view};
use super::{CommandDef, parse};
use crate::Engine;
use crate::error::CommandError;
use crate::run;
use crate::schema::{array_of, boolean, described, nullable, number, reference, root, string};

fn default_ci_seed() -> u64 {
    42
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PopNcaRunParams {
    #[serde(default)]
    analysis: Option<AnalysisId>,
    #[serde(default)]
    name: Option<String>,
    worksheet: WorksheetId,
    #[serde(default)]
    route: Option<Route>,
    #[serde(default)]
    dose: Option<f64>,
    #[serde(default)]
    lloq: Option<f64>,
    #[serde(default, deserialize_with = "super::labels")]
    rich_subjects: Option<Vec<String>>,
    #[serde(default)]
    units: Option<PopNcaUnits>,
    #[serde(default)]
    residual: ResidualPolicy,
    #[serde(default)]
    peak: PeakPolicy,
    #[serde(default)]
    noise_diagnostic: bool,
    #[serde(default = "default_ci_seed")]
    ci_seed: u64,
    #[serde(default)]
    eval_times: Vec<f64>,
}

fn popnca_run(engine: &mut Engine, params: Value) -> Result<Value, CommandError> {
    let p: PopNcaRunParams = parse("popnca.run", params)?;
    check_target(&engine.project, p.analysis, "popnca")?;
    let spec = AnalysisSpec::PopNca(PopNcaSpec {
        worksheet: p.worksheet,
        route: p.route,
        dose: p.dose,
        lloq: p.lloq,
        rich_subjects: p.rich_subjects.unwrap_or_default(),
        units: p.units,
        residual: p.residual,
        peak: p.peak,
        noise_diagnostic: p.noise_diagnostic,
        ci_seed: p.ci_seed,
        eval_times: p.eval_times,
    });
    let result = run::run_spec(&engine.project, &spec)?;
    let id = store(
        &mut engine.project,
        p.analysis,
        p.name.as_deref(),
        spec,
        result,
    )?;
    view(&engine.project, id)
}

pub(crate) const POPNCA_RUN: CommandDef = CommandDef {
    id: "popnca.run",
    title: "Run Pop-NCA exposure and peak analysis",
    description: "Runs Population Non-Compartmental Analysis (Pop-NCA) on a single-dose cohort worksheet using the V3 Laplace-EM estimator with M3 left-censoring for BLQ observations, optional decoupled extravascular peak estimation (C3 NormBatErl), configurable proportional residual noise, and an optional diagonal proportional noise compatibility diagnostic. Stores the result in an analysis object (new, or `analysis` updated). Reads the worksheet dataset directly so BLQ rows and limits are preserved; subjects refused by worksheet checks are recorded in `refused_subjects`. Intravenous infusion routes and heterogeneous doses or LLOQs are refused with readable errors.",
    mutates: true,
    params: || {
        crate::schema::root(
            "popnca.run parameters",
            crate::schema::object(
                vec![
                    (
                        "analysis",
                        described(
                            reference("Id"),
                            "Update and re-run this Pop-NCA analysis instead of creating a new one.",
                        ),
                    ),
                    ("name", string()),
                    ("worksheet", reference("Id")),
                    (
                        "route",
                        described(
                            nullable(reference("PopNcaRoute")),
                            "Single-dose administration route (`oral`, `subcutaneous`, `iv_bolus`). Omitted or null reads the worksheet route column.",
                        ),
                    ),
                    (
                        "dose",
                        described(
                            nullable(number()),
                            "Common cohort dose override (> 0). Omitted or null requires all retained subjects to share one positive dose in the worksheet.",
                        ),
                    ),
                    (
                        "lloq",
                        described(
                            nullable(number()),
                            "Common LLOQ override (>= 0, > 0 when BLQ rows are present). Omitted or null requires BLQ rows to carry one common positive limit.",
                        ),
                    ),
                    (
                        "rich_subjects",
                        described(
                            array_of(string()),
                            "Subject labels in the rich-sampling subset used for population variance updates. Empty uses all retained subjects.",
                        ),
                    ),
                    (
                        "units",
                        described(
                            nullable(reference("PopNcaUnits")),
                            "Explicit time, concentration, and dose units overriding worksheet column units.",
                        ),
                    ),
                    ("residual", reference("PopNcaResidualPolicy")),
                    ("peak", reference("PopNcaPeakPolicy")),
                    (
                        "noise_diagnostic",
                        described(
                            boolean(),
                            "Run the informative diagonal proportional noise compatibility diagnostic without adapting sigma.",
                        ),
                    ),
                    (
                        "ci_seed",
                        described(
                            json!({ "type": "integer", "minimum": 0 }),
                            "Deterministic seed for posterior CI draws (SplitMix64 + Box-Muller).",
                        ),
                    ),
                    (
                        "eval_times",
                        described(
                            array_of(number()),
                            "Evaluation times for predicted V3 and C3 curves.",
                        ),
                    ),
                ],
                &["worksheet"],
            ),
        )
    },
    result: || root("popnca.run result", reference("AnalysisView")),
    example: || {
        json!({
            "worksheet": 1,
            "route": "oral",
            "ci_seed": 12345,
        })
    },
    run: popnca_run,
};
