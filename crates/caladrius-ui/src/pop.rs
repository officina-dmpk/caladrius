//! The state of the population-fit page, as data: what the person chose (worksheet, model, random
//! effects, error model, method, optional starting values) and the parameters of `pop.fit` built
//! from it. The answer of the engine is kept as it came (`serde(skip)`, never saved with the page)
//! and read by [`summary`], which the drawing and the tests share. Nothing here computes a number:
//! every value shown is a field of the engine's answer, or of the R outputs of the second look.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::fmt;
use crate::modelinfo::{self, Compartments, Input, ModelInfo};

/// The error models of the population fit, by engine id, with what the person reads.
pub const ERROR_MODELS: [(&str, &str); 4] = [
    ("additive", "Additive"),
    ("proportional", "Proportional"),
    ("combined", "Combined (variances add)"),
    ("combined_sd", "Combined (SDs add)"),
];

/// The standard deviation each error model gives, for the line beside the choice.
pub fn error_formula(id: &str) -> &'static str {
    match id {
        "additive" => "σ = a",
        "proportional" => "σ = b·IPRED",
        "combined" => "σ² = a² + b²·IPRED²",
        "combined_sd" => "σ = a + b·IPRED",
        _ => "",
    }
}

/// The methods of the objective, by engine id.
pub const METHODS: [(&str, &str); 4] = [
    ("foce_i", "FOCEI"),
    ("foce", "FOCE"),
    ("fo", "FO"),
    ("saem", "SAEM"),
];

/// The options that the engine takes with SAEM only, and refuses with another method.
const SAEM_ONLY: [&str; 2] = ["seed", "saem"];

/// The method the page starts on (the engine's default).
pub const DEFAULT_METHOD: &str = "foce_i";

/// The error model the page starts on. The engine has no default (the request must name one);
/// the page shows this choice and always sends it.
pub const DEFAULT_ERROR_MODEL: &str = "proportional";

/// The model the page starts on.
pub const DEFAULT_MODEL: &str = "pk1.oral_1";

/// The name of a method as the status line writes it.
pub fn method_label(id: &str) -> &str {
    METHODS
        .iter()
        .find(|(m, _)| *m == id)
        .map_or(id, |(_, label)| label)
}

/// The models the population fit takes: one and two compartments, every route.
pub fn models() -> impl Iterator<Item = &'static ModelInfo> {
    modelinfo::MODELS
        .iter()
        .filter(|m| m.compartments != Compartments::Three)
}

/// The model as the choice lists it: the route, the lag, the number of compartments.
pub fn model_label(model: &ModelInfo) -> String {
    let lag = if model.lag { " with a lag time" } else { "" };
    format!(
        "{}{lag}, {}",
        model.input.label(),
        model.compartments.label().to_lowercase()
    )
}

/// The structural parameters of a model in the population fit (POP-MOD-02, POP-MOD-04): `cl` and
/// `v` for one compartment, the clearance set for two, then the input. The duration of an
/// intravenous infusion is typed in its own field and held as `fixed.dur`, so it is not a
/// starting value here.
pub fn structural(model: &ModelInfo) -> Vec<&'static str> {
    let mut names: Vec<&'static str> = match model.compartments {
        Compartments::One => vec!["cl", "v"],
        _ => vec!["cl", "vc", "q", "vp"],
    };
    match model.input {
        Input::FirstOrder => names.push("ka"),
        Input::ZeroOrder => names.push("dur"),
        Input::Bolus | Input::Infusion => {}
    }
    if model.lag {
        names.push("tlag");
    }
    names
}

/// Whether a parameter may carry a random effect in this version: not the lag time and not the
/// duration of a zero-order input (POP-MOD-02 rule 3: the prediction has a kink there, and the
/// engine refuses such a request).
pub fn takes_random_effect(name: &str) -> bool {
    name != "tlag" && name != "dur"
}

/// The random effects ticked when a model is picked: every structural parameter that may carry
/// one ([`takes_random_effect`]).
pub fn default_random_effects(model: &ModelInfo) -> Vec<String> {
    structural(model)
        .into_iter()
        .filter(|n| takes_random_effect(n))
        .map(str::to_owned)
        .collect()
}

/// The keys of a stored `pop.fit` specification that the page does not edit and sends again as
/// stored; the options other than the method are kept under `options`. An infusion's `fixed.dur`
/// is edited in the duration field and leaves `fixed` when the page is read.
const KEPT_KEYS: [&str; 6] = [
    "name",
    "omega",
    "omega_shape",
    "error_init",
    "fixed",
    "bounds",
];

/// A stored value that says something: not null, not an empty map or list, not `false` (the
/// stored specification writes every field, its defaults included).
fn says_something(x: &Value) -> bool {
    match x {
        Value::Null | Value::Bool(false) => false,
        Value::Object(m) => !m.is_empty(),
        Value::Array(a) => !a.is_empty(),
        _ => true,
    }
}

/// The infusion durations that the dose rows give to the subjects of a population fit.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FileDurations {
    /// Subjects whose dose row gives a duration.
    pub given: usize,
    /// Subjects whose dose row gives none.
    pub without: usize,
    pub first_without: Option<String>,
    /// The shortest and the longest duration given.
    pub range: Option<(f64, f64)>,
}

impl FileDurations {
    /// Counts the durations, subject by subject.
    pub fn of(subjects: impl IntoIterator<Item = (String, Option<f64>)>) -> FileDurations {
        let mut out = FileDurations::default();
        for (subject, duration) in subjects {
            match duration {
                Some(d) => {
                    out.given += 1;
                    let (low, high) = out.range.unwrap_or((d, d));
                    out.range = Some((low.min(d), high.max(d)));
                }
                None => {
                    out.without += 1;
                    out.first_without.get_or_insert(subject);
                }
            }
        }
        out
    }

    /// Whether every subject has its own duration.
    pub fn complete(&self) -> bool {
        self.given > 0 && self.without == 0
    }

    /// The durations in words: `2`, or `0.5 to 2`. Empty when there is none.
    pub fn text(&self) -> String {
        match self.range {
            Some((low, high)) if low == high => fmt::exact(low),
            Some((low, high)) => format!("{} to {}", fmt::exact(low), fmt::exact(high)),
            None => String::new(),
        }
    }
}

/// The error parameters of an error model, as `fixed` names them.
fn error_parameters(error_model: &str) -> &'static [&'static str] {
    match error_model {
        "additive" => &["a"],
        "proportional" => &["b"],
        _ => &["a", "b"],
    }
}

/// One run of the engine: the request it answers and the answer as it came.
#[derive(Debug, Clone, PartialEq)]
pub struct PopRun {
    /// What was sent (`pop.fit`) or the stored specification (`analysis.get`): the model and the
    /// error model of the answer, which the answer itself does not repeat.
    pub request: Value,
    /// The answer: the fields of the population fit at the top level.
    pub answer: Value,
    /// Seconds the call took, measured by the page around it; never stored in the analysis.
    pub wall_seconds: Option<f64>,
    /// The seal of the command, right after the run (the first digits, and the stamp line).
    pub seal: Option<(String, String)>,
    /// The R outputs for the same case, when the fit is one of the reference cases: same model,
    /// error model, random effects and data (set by [`PopRun::match_reference`]).
    pub second_look: Option<SecondLook>,
    /// The reference case whose model, error model and random effects the fit has, when the fit's
    /// data are not that case's: R has no result for these data.
    pub other_data_case: Option<String>,
}

impl PopRun {
    pub fn new(request: Value, answer: Value, wall_seconds: Option<f64>) -> PopRun {
        PopRun {
            request,
            answer,
            wall_seconds,
            seal: None,
            second_look: None,
            other_data_case: None,
        }
    }

    /// Sets the second look or the line about other data, from the doses the fit read. Without
    /// doses (the page cannot tell what data the fit read) neither is set.
    pub fn match_reference(&mut self, doses: Option<&BTreeMap<String, f64>>) {
        self.second_look = None;
        self.other_data_case = None;
        let Some(doses) = doses else {
            return;
        };
        let Some(fingerprint) = data_fingerprint(&self.answer, doses) else {
            return;
        };
        let Some(model) = self.request.get("model").and_then(Value::as_str) else {
            return;
        };
        let Some(error_model) = self.request.get("error_model").and_then(Value::as_str) else {
            return;
        };
        let effects = strings(self.answer.get("random_effects"));
        let Some(case) = reference_case(model, error_model, &effects) else {
            return;
        };
        self.second_look = second_look(model, error_model, &effects, &fingerprint);
        if self.second_look.is_none() {
            self.other_data_case = Some(case.to_owned());
        }
    }

    /// The model id of the request.
    pub fn model(&self) -> &str {
        self.request
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default()
    }
}

/// Which part of the results the page scrolls to once (the links under the status line).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Estimates,
    SecondLook,
    Goodness,
    Individual,
}

/// The state of the population-fit page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PopPage {
    pub analysis: Option<u64>,
    pub worksheet: u64,
    /// The model id (`pk1.oral_1`).
    pub model: String,
    /// The parameters that carry a random effect.
    pub random_effects: Vec<String>,
    pub error_model: String,
    /// `foce_i`, `foce` or `fo`.
    pub method: String,
    /// Starting typical values as typed, by parameter; an empty text leaves the value to the
    /// engine's two-stage start.
    #[serde(default)]
    pub initial: BTreeMap<String, String>,
    /// The infusion duration as typed; read and sent only for an infusion model, as `fixed.dur`.
    /// Empty: each subject keeps the duration of its own dose row, and nothing is sent.
    #[serde(default)]
    pub duration: String,
    /// What the dose rows of the worksheet give.
    #[serde(default)]
    pub file_durations: FileDurations,
    /// What a stored fit was given that the page does not edit (`omega`, `fixed`, `bounds`,
    /// `error_init`, the options other than the method, set through the CLI or MCP): sent again
    /// as stored, so that "Run again" runs the same fit. A change on the page that makes one of
    /// them wrong drops it ([`PopPage::set_model`], [`PopPage::set_random_effect`],
    /// [`PopPage::set_error_model`]). An infusion's `fixed.dur` is not kept: the duration field
    /// holds it.
    #[serde(default)]
    pub kept: serde_json::Map<String, Value>,
    #[serde(skip)]
    pub run: Option<PopRun>,
    #[serde(skip)]
    pub error: Option<String>,
    #[serde(skip)]
    pub jump: Option<Section>,
}

impl PopPage {
    pub fn new(worksheet: u64) -> PopPage {
        PopPage {
            analysis: None,
            worksheet,
            model: DEFAULT_MODEL.to_owned(),
            random_effects: modelinfo::by_id(DEFAULT_MODEL)
                .map(default_random_effects)
                .unwrap_or_default(),
            error_model: DEFAULT_ERROR_MODEL.to_owned(),
            method: DEFAULT_METHOD.to_owned(),
            initial: BTreeMap::new(),
            duration: String::new(),
            file_durations: FileDurations::default(),
            kept: serde_json::Map::new(),
            run: None,
            error: None,
            jump: None,
        }
    }

    /// The page of a stored population fit (`analysis.get`), read from its specification.
    pub fn from_view(view: &Value) -> Option<PopPage> {
        if view.get("kind").and_then(Value::as_str) != Some("pop_fit") {
            return None;
        }
        let spec = view.get("spec").cloned().unwrap_or(Value::Null);
        let text = |key: &str| spec.get(key).and_then(Value::as_str).map(str::to_owned);
        let model = text("model")?;
        let random_effects = spec
            .get("random_effects")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let initial = spec
            .get("initial")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, x)| x.as_f64().map(|x| (k.clone(), fmt::exact(x))))
                    .collect()
            })
            .unwrap_or_default();
        let mut kept = serde_json::Map::new();
        for key in KEPT_KEYS {
            if let Some(x) = spec.get(key).filter(|x| says_something(x)) {
                kept.insert(key.to_owned(), x.clone());
            }
        }
        if let Some(options) = spec.get("options").and_then(Value::as_object) {
            let others: serde_json::Map<String, Value> = options
                .iter()
                .filter(|(k, x)| k.as_str() != "method" && says_something(x))
                .map(|(k, x)| (k.clone(), x.clone()))
                .collect();
            if !others.is_empty() {
                kept.insert("options".to_owned(), Value::Object(others));
            }
        }
        // An infusion's held duration is edited in its own field, not kept as stored; one that was
        // estimated is not on the page and goes again as stored.
        let mut duration = String::new();
        if modelinfo::by_id(&model).is_some_and(|m| m.input == Input::Infusion) {
            if let Some(x) = spec.pointer("/initial/dur").and_then(Value::as_f64) {
                kept.insert("initial".to_owned(), json!({ "dur": x }));
            }
            let held = kept
                .get("fixed")
                .and_then(|f| f.get("dur"))
                .and_then(Value::as_f64);
            if let Some(x) = held {
                duration = fmt::exact(x);
                if let Some(map) = kept.get_mut("fixed").and_then(Value::as_object_mut) {
                    map.remove("dur");
                    if map.is_empty() {
                        kept.remove("fixed");
                    }
                }
            }
        }
        let mut page = PopPage {
            duration,
            file_durations: FileDurations::default(),
            analysis: view.get("id").and_then(Value::as_u64),
            worksheet: spec.get("worksheet").and_then(Value::as_u64).unwrap_or(0),
            model,
            random_effects,
            error_model: text("error_model").unwrap_or_else(|| DEFAULT_ERROR_MODEL.to_owned()),
            method: spec
                .pointer("/options/method")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_METHOD)
                .to_owned(),
            initial,
            kept,
            run: None,
            error: None,
            jump: None,
        };
        page.adopt_view(view, None);
        Some(page)
    }

    /// The model picked, from the catalogue of the interface.
    pub fn model_info(&self) -> Option<&'static ModelInfo> {
        modelinfo::by_id(&self.model)
    }

    /// The structural parameters of the model picked.
    pub fn parameters(&self) -> Vec<&'static str> {
        self.model_info().map(structural).unwrap_or_default()
    }

    /// Picks another model: the random effects go back to their defaults, and the starting values,
    /// fixed values and bounds of parameters the model does not have are dropped, with a stored
    /// starting Ω (its size was that of the old random effects).
    pub fn set_model(&mut self, id: &str) {
        let Some(model) = modelinfo::by_id(id) else {
            return;
        };
        if model.id == self.model {
            return;
        }
        self.model = model.id.to_owned();
        self.random_effects = default_random_effects(model);
        let names = structural(model);
        self.initial.retain(|k, _| names.contains(&k.as_str()));
        self.drop_omega();
        self.kept.remove("initial");
        let errors = error_parameters(&self.error_model);
        let effects = self.random_effects.clone();
        self.retain_kept("fixed", |k| {
            names.contains(&k)
                || errors.contains(&k)
                || k.strip_prefix("omega.")
                    .is_some_and(|p| effects.iter().any(|r| r == p))
        });
        self.retain_kept("bounds", |k| names.contains(&k));
    }

    /// Ticks or unticks the random effect of a parameter. A stored starting Ω no longer has the
    /// right size and is dropped, and so is a fixed variance of a random effect taken away.
    pub fn set_random_effect(&mut self, name: &str, on: bool) {
        let before = self.random_effects.iter().any(|n| n == name);
        self.random_effects.retain(|n| n != name);
        if on {
            self.random_effects.push(name.to_owned());
        }
        if before != on {
            self.drop_omega();
            if !on {
                let gone = format!("omega.{name}");
                self.retain_kept("fixed", |k| k != gone);
            }
        }
    }

    /// Picks another error model: stored starting error parameters and fixed error parameters
    /// that the new model does not have are dropped.
    pub fn set_error_model(&mut self, id: &str) {
        if id == self.error_model {
            return;
        }
        self.error_model = id.to_owned();
        self.kept.remove("error_init");
        let errors = error_parameters(id);
        self.retain_kept("fixed", |k| !matches!(k, "a" | "b") || errors.contains(&k));
    }

    fn drop_omega(&mut self) {
        self.kept.remove("omega");
        self.kept.remove("omega_shape");
    }

    /// Keeps the entries of a kept map (`fixed`, `bounds`) whose name passes; an empty map goes.
    fn retain_kept(&mut self, key: &str, keep: impl Fn(&str) -> bool) {
        if let Some(map) = self.kept.get_mut(key).and_then(Value::as_object_mut) {
            map.retain(|k, _| keep(k));
            if map.is_empty() {
                self.kept.remove(key);
            }
        }
    }

    /// What is sent as stored without being on the page, for the line under the form; `None`
    /// when nothing is.
    pub fn kept_summary(&self) -> Option<String> {
        let mut names = Vec::new();
        for (key, x) in &self.kept {
            match (key.as_str(), x.as_object()) {
                ("options", Some(options)) => {
                    let sent = options.keys().filter(|k| self.sends_option(k));
                    names.extend(sent.map(|k| format!("options.{k}")));
                }
                // A duration typed on the page replaces the estimated one.
                ("initial", _) if !self.estimates_duration() => {}
                ("fixed" | "bounds" | "initial", Some(map)) => {
                    let inner: Vec<&str> = map.keys().map(String::as_str).collect();
                    names.push(format!("{key} ({})", inner.join(", ")));
                }
                _ => names.push(key.clone()),
            }
        }
        (!names.is_empty()).then(|| names.join(", "))
    }

    /// The random effects in the order of the structural parameters (the order of the rows of Ω).
    pub fn ordered_random_effects(&self) -> Vec<String> {
        let names = self.parameters();
        let mut out: Vec<String> = names
            .iter()
            .filter(|n| self.random_effects.iter().any(|r| r == *n))
            .map(|n| (*n).to_owned())
            .collect();
        // A name the catalogue does not list (a stored analysis) keeps its place after them.
        for r in &self.random_effects {
            if !out.contains(r) {
                out.push(r.clone());
            }
        }
        out
    }

    /// The parameters that need a starting value and have none. The two-stage start computes those
    /// of a one-compartment model, except the duration of the input; with two compartments it
    /// computes none without a random effect.
    pub fn missing_values(&self) -> Vec<&'static str> {
        let one = self
            .model_info()
            .is_some_and(|m| m.compartments == Compartments::One);
        self.parameters()
            .into_iter()
            .filter(|n| !one || *n == "dur")
            .filter(|n| !self.random_effects.iter().any(|r| r == n))
            .filter(|n| self.initial.get(*n).is_none_or(|t| t.trim().is_empty()))
            .collect()
    }

    /// The starting values typed, read as numbers; a text that is not one is an error that names
    /// the parameter.
    pub fn starting_values(&self) -> Result<BTreeMap<String, f64>, String> {
        let names = self.parameters();
        let extravascular = self.model_info().is_some_and(|m| m.input.extravascular());
        let mut out = BTreeMap::new();
        for (name, text) in &self.initial {
            if text.trim().is_empty() || !names.contains(&name.as_str()) {
                continue;
            }
            match fmt::parse_number(text) {
                Some(x) => {
                    out.insert(name.clone(), x);
                }
                None => {
                    return Err(format!(
                        "The starting value of {} is not a number (`{}`): type a number, or leave the field empty for the engine's start.",
                        modelinfo::parameter_label(name, extravascular),
                        text.trim()
                    ));
                }
            }
        }
        Ok(out)
    }

    /// Whether the model picked is an intravenous infusion, whose duration the page asks for.
    pub fn takes_duration(&self) -> bool {
        self.model_info()
            .is_some_and(|m| m.input == Input::Infusion)
    }

    /// Whether the stored analysis estimates the duration of the infusion and none is typed.
    pub fn estimates_duration(&self) -> bool {
        self.kept.contains_key("initial") && self.duration.trim().is_empty()
    }

    /// Whether the duration is neither typed, nor estimated, nor given by every dose row.
    pub fn duration_missing(&self) -> bool {
        self.takes_duration()
            && self.duration.trim().is_empty()
            && !self.estimates_duration()
            && !self.file_durations.complete()
    }

    /// The subjects the person leaves out of the fit (`options.exclude_subjects`).
    pub fn excluded_subjects(&self) -> Vec<&str> {
        self.kept
            .get("options")
            .and_then(|o| o.get("exclude_subjects"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }

    /// The infusion duration typed: `None` for a model that has none and when every dose row gives
    /// its own, an error when it is missing or not a positive number.
    pub fn duration_value(&self) -> Result<Option<f64>, String> {
        if !self.takes_duration() {
            return Ok(None);
        }
        let text = self.duration.trim();
        if self.estimates_duration() {
            return Ok(None);
        }
        if text.is_empty() {
            let file = &self.file_durations;
            return match &file.first_without {
                None if file.given > 0 => Ok(None),
                Some(first) if file.given > 0 => Err(format!(
                    "The dose rows give no infusion duration for {} subject(s) (the first is {first}): add it to the worksheet, or type one duration held for every subject.",
                    file.without
                )),
                _ => Err(
                    "No infusion duration: type the duration of the infusion, held for every subject."
                        .to_owned(),
                ),
            };
        }
        match fmt::parse_number(text) {
            Some(x) if x > 0.0 => Ok(Some(x)),
            _ => Err(format!(
                "The infusion duration is not a positive number (`{text}`): type a positive number."
            )),
        }
    }

    /// Whether a stored option goes with the method of the page. The others stay in the page, for
    /// when its method is chosen again.
    fn sends_option(&self, key: &str) -> bool {
        self.method == "saem" || !SAEM_ONLY.contains(&key)
    }

    /// `pop.fit`.
    pub fn params(&self) -> Result<Value, String> {
        let mut params = json!({
            "worksheet": self.worksheet,
            "model": self.model,
            "random_effects": self.ordered_random_effects(),
            "error_model": self.error_model,
            "options": { "method": self.method },
        });
        let initial = self.starting_values()?;
        let duration = self.duration_value()?;
        if !initial.is_empty() {
            params["initial"] = json!(initial);
        }
        if let Some(id) = self.analysis {
            params["analysis"] = json!(id);
        }
        // What the page does not edit goes again as stored; the method of the page wins.
        for (key, x) in &self.kept {
            if key == "options" {
                if let (Some(sent), Some(stored)) =
                    (params["options"].as_object_mut(), x.as_object())
                {
                    for (k, v) in stored.iter().filter(|(k, _)| self.sends_option(k)) {
                        sent.entry(k.clone()).or_insert_with(|| v.clone());
                    }
                }
            } else if key == "initial" {
                if let (true, Some(stored)) = (self.estimates_duration(), x.as_object()) {
                    if !params["initial"].is_object() {
                        params["initial"] = json!({});
                    }
                    for (k, v) in stored {
                        params["initial"][k.as_str()] = v.clone();
                    }
                }
            } else {
                params[key.as_str()] = x.clone();
            }
        }
        if let Some(x) = duration {
            // A held duration has no bounds; those stored with an estimated one go.
            if let Some(bounds) = params.get_mut("bounds").and_then(Value::as_object_mut) {
                bounds.remove("dur");
            }
            if let Some(fixed) = params["fixed"].as_object_mut() {
                fixed.insert("dur".to_owned(), json!(x));
            } else {
                params["fixed"] = json!({ "dur": x });
            }
        }
        Ok(params)
    }

    /// Takes the answer of `pop.fit` to `request`.
    pub fn adopt_answer(&mut self, request: Value, answer: Value, wall_seconds: Option<f64>) {
        if let Some(id) = answer.get("analysis").and_then(Value::as_u64) {
            self.analysis = Some(id);
        }
        self.run = Some(PopRun::new(request, answer, wall_seconds));
        self.error = None;
    }

    /// Takes an analysis view (`analysis.get`, `analysis.run`): its stored specification and result.
    pub fn adopt_view(&mut self, view: &Value, wall_seconds: Option<f64>) {
        let spec = view.get("spec").cloned().unwrap_or(Value::Null);
        self.run = view
            .get("result")
            .filter(|r| r.is_object())
            .map(|result| PopRun::new(spec, result.clone(), wall_seconds));
        self.error = None;
    }
}

// ---- reading the answer ------------------------------------------------------------------------

/// One estimate with its standard error (`None` where the engine gives null).
#[derive(Debug, Clone, PartialEq)]
pub struct Estimate {
    pub name: String,
    pub value: Option<f64>,
    pub se: Option<f64>,
}

/// The variability of one random effect.
#[derive(Debug, Clone, PartialEq)]
pub struct Variability {
    pub name: String,
    /// Ω_kk and its standard error.
    pub variance: Option<f64>,
    pub variance_se: Option<f64>,
    /// ω_k = √Ω_kk and its standard error, as the engine gives them.
    pub sd: Option<f64>,
    pub sd_se: Option<f64>,
    /// η-shrinkage of this random effect.
    pub shrinkage: Option<f64>,
}

/// One observation of one subject.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Observation {
    pub time: f64,
    pub y: f64,
    pub pred: f64,
    pub ipred: Option<f64>,
    pub iwres: Option<f64>,
}

/// One subject of the answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Subject {
    pub id: String,
    pub observations: Vec<Observation>,
}

/// What the page shows of an answer, read field by field; nothing is computed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Summary {
    pub status: String,
    pub method: String,
    pub ofv_convention: String,
    pub n_subjects: Option<u64>,
    pub n_observations: Option<u64>,
    pub iterations: Option<u64>,
    /// The typical values, in the order of the structural parameters.
    pub typical: Vec<Estimate>,
    /// One row per random effect, in the order of the answer's `random_effects`.
    pub variability: Vec<Variability>,
    /// The error parameters (`a`, `b`).
    pub residual: Vec<Estimate>,
    pub eps_shrinkage: Option<f64>,
    pub ofv: Option<f64>,
    pub aic: Option<f64>,
    pub bic: Option<f64>,
    /// Subjects the checks of the data left out, with the sentence of the check.
    pub refused: Vec<(String, String)>,
    pub notes: Vec<String>,
}

/// What the status `singular` means and what to do, in a sentence (POP-EST-03).
fn singular_note(answer: &Value) -> Vec<String> {
    if answer.get("status").and_then(Value::as_str) != Some("singular") {
        return Vec::new();
    }
    vec!["The data do not seem to determine all the parameters: other values can fit as well, so there are no standard errors. Try other starting values first; if the status stays, fix a parameter or use a simpler model (one random effect fewer, or a diagonal Ω).".to_owned()]
}

/// What to do when SAEM stopped before the optimum (POP-SAEM-10).
fn saem_stop_note(answer: &Value) -> Vec<String> {
    let is = |key: &str, x: &str| answer.get(key).and_then(Value::as_str) == Some(x);
    if !(is("method", "saem") && is("status", "max_iterations")) {
        return Vec::new();
    }
    vec!["SAEM ran all its iterations and the estimates are not at the optimum yet, so there are no standard errors. Start from values closer to these estimates, or give it more iterations (options.saem.k1 and k2, from the command line or an agent). If a note says that a variance fell to 0, remove that random effect first.".to_owned()]
}

/// What a collapsed variance means, in a sentence (`covariance.collapsed`, POP-COV-03).
fn collapse_notes(answer: &Value) -> Vec<String> {
    let block = answer.get("covariance");
    let list = |key: &str| -> Vec<&str> {
        block
            .and_then(|b| b.get(key))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    };
    let labels = list("labels");
    list("collapsed")
        .into_iter()
        .map(|name| {
            // Its variance still has a standard error: only its own part, beside the others, is 0.
            let shared = labels.contains(&format!("omega[{name},{name}]").as_str());
            let name = modelinfo::parameter_label(name, false);
            if shared {
                format!(
                    "The random effect on {name} varies only together with the others (Ω is singular): the data do not separate them. A correlation held at ±1 has no standard error; try a diagonal Ω or one random effect fewer."
                )
            } else {
                format!(
                    "The variance of the random effect on {name} fell to 0: the data do not show a difference between subjects for it beyond the residual error. It is held there and has no standard error; try the model without this random effect."
                )
            }
        })
        .collect()
}

/// The keys of `estimate` that are not typical values.
const NOT_TYPICAL: [&str; 5] = [
    "omega_diagonal",
    "omega_full",
    "omega_sd",
    "omega_correlation",
    "xi",
];

fn number(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64)
}

/// Reads an answer. `order` is the order of the structural parameters; a typical value it does not
/// name follows, in the order of the answer.
pub fn summary(answer: &Value, order: &[&str]) -> Summary {
    let text = |key: &str| {
        answer
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let estimate = answer.get("estimate");
    let se = answer.get("se");
    let pick = |root: Option<&Value>, group: Option<&str>, name: &str| {
        let node = match group {
            Some(g) => root.and_then(|r| r.get(g)),
            None => root,
        };
        number(node.and_then(|n| n.get(name)))
    };
    // Typical values: the keys of `estimate` that hold a number (the others are Ω and ξ).
    let mut typical_names: Vec<String> = Vec::new();
    if let Some(map) = estimate.and_then(Value::as_object) {
        for name in order {
            if map.get(*name).is_some_and(Value::is_number) {
                typical_names.push((*name).to_owned());
            }
        }
        for (name, value) in map {
            if value.is_number()
                && !NOT_TYPICAL.contains(&name.as_str())
                && !typical_names.contains(name)
            {
                typical_names.push(name.clone());
            }
        }
    }
    let typical = typical_names
        .into_iter()
        .map(|name| Estimate {
            value: pick(estimate, None, &name),
            se: pick(se, None, &name),
            name,
        })
        .collect();
    let effects: Vec<String> = answer
        .get("random_effects")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    // `eta_shrinkage` follows `random_effects`; Ω and its errors are keyed by name.
    let shrinkage = answer.get("eta_shrinkage").and_then(Value::as_array);
    let variability = effects
        .iter()
        .enumerate()
        .map(|(i, name)| Variability {
            name: name.clone(),
            variance: pick(estimate, Some("omega_diagonal"), name),
            variance_se: pick(se, Some("omega_diagonal"), name),
            sd: pick(estimate, Some("omega_sd"), name),
            sd_se: pick(se, Some("omega_sd"), name),
            shrinkage: number(shrinkage.and_then(|s| s.get(i))),
        })
        .collect();
    let mut residual = Vec::new();
    for key in ["a", "b"] {
        let value = pick(estimate, Some("xi"), key);
        if value.is_some() {
            residual.push(Estimate {
                name: key.to_owned(),
                value,
                se: pick(se, Some("xi"), key),
            });
        }
    }
    let count = |key: &str| answer.get(key).and_then(Value::as_u64);
    let refused = answer
        .get("refused_subjects")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|r| {
                    let field = |k: &str| {
                        r.get(k)
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned()
                    };
                    (field("subject"), fmt::plain(&field("message")))
                })
                .collect()
        })
        .unwrap_or_default();
    let notes: Vec<String> = answer
        .get("notes")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(fmt::plain).collect())
        .unwrap_or_default();
    Summary {
        status: text("status"),
        method: text("method"),
        ofv_convention: text("ofv_convention"),
        n_subjects: count("n_subjects"),
        n_observations: count("n_observations"),
        iterations: count("iterations"),
        typical,
        variability,
        residual,
        eps_shrinkage: number(answer.get("eps_shrinkage")),
        ofv: number(answer.get("ofv")),
        aic: number(answer.get("aic")),
        bic: number(answer.get("bic")),
        refused,
        notes: [
            singular_note(answer),
            saem_stop_note(answer),
            collapse_notes(answer),
            notes,
        ]
        .concat(),
    }
}

/// The i-th element of the array at `key` of `subject`; `None` when the key is absent or null, the
/// array is shorter, or the element is not a number.
fn element(subject: &Value, key: &str, i: usize) -> Option<f64> {
    number(subject.get(key).and_then(Value::as_array)?.get(i))
}

/// The subjects of an answer with their observations, one per index of the subject's `time` array
/// (with `y`, `pred`, `ipred` and `iwres` at the same index), in the order of the answer. An index
/// without a finite time, y or PRED is left out of the drawing.
pub fn subjects(answer: &Value) -> Vec<Subject> {
    let Some(list) = answer.get("subjects").and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .map(|s| {
            let n = s.get("time").and_then(Value::as_array).map_or(0, Vec::len);
            Subject {
                id: s
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                observations: (0..n)
                    .filter_map(|i| {
                        Some(Observation {
                            time: element(s, "time", i)?,
                            y: element(s, "y", i)?,
                            pred: element(s, "pred", i)?,
                            ipred: element(s, "ipred", i),
                            iwres: element(s, "iwres", i),
                        })
                    })
                    .collect(),
            }
        })
        .collect()
}

// ---- the second look in R ----------------------------------------------------------------------

const NLME: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../oracle/expected/pop/second_look/nlme.json"
));
const SAEMIX: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../oracle/expected/pop/second_look/saemix.json"
));

/// The fingerprint ([`data_fingerprint`]) of the data R fitted for the two Theoph cases: the
/// `subjects` of `oracle/expected/pop/ofv/theoph_*.json` (Theoph without its samples at time 0).
const THEOPH_DATA: &str = "348c6b0bae86e5f14999a5480877f43746a291fb65b7fa9c0bf9fd86e9c91c9e";
/// The same for the two Indometh cases (`oracle/expected/pop/ofv/indometh_*.json`).
const INDOMETH_DATA: &str = "ad8cf1619b2cd5e5026ec16afe0e99597e5c9385c49e8e9cac7f19507693a6ba";

/// The cases of the second look that the page shows, with the fingerprint of the data R fitted
/// (the `subjects` of `oracle/expected/pop/ofv/<case>.json`). A fit shows a case only on those
/// data: ids, doses, times and concentrations.
const CASES: [(&str, &str); 4] = [
    ("theoph_additive", THEOPH_DATA),
    ("theoph_proportional", THEOPH_DATA),
    ("indometh_additive", INDOMETH_DATA),
    ("indometh_proportional", INDOMETH_DATA),
];

/// What one R tool gave for a case, as its file writes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Reference {
    /// The column heading: the package, its version and its method.
    pub heading: String,
    /// The typical values on the natural scale, by parameter.
    pub theta: BTreeMap<String, f64>,
    /// The variances of Ω, by the parameter of the random effect.
    pub omega: BTreeMap<String, f64>,
    /// The residual parameter of the case's error model (`a` additive, `b` proportional).
    pub residual: Option<f64>,
}

/// The R outputs of the reference case that matches a fit.
#[derive(Debug, Clone, PartialEq)]
pub struct SecondLook {
    pub case: String,
    pub nlme: Reference,
    pub saemix: Reference,
}

fn reference_files() -> &'static Option<(Value, Value)> {
    static FILES: OnceLock<Option<(Value, Value)>> = OnceLock::new();
    FILES.get_or_init(|| {
        let nlme = serde_json::from_str(NLME).ok()?;
        let saemix = serde_json::from_str(SAEMIX).ok()?;
        Some((nlme, saemix))
    })
}

fn case_of<'a>(file: &'a Value, id: &str) -> Option<&'a Value> {
    file.get("cases")?
        .as_array()?
        .iter()
        .find(|c| c.get("id").and_then(Value::as_str) == Some(id))
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn numbers_by_name(v: Option<&Value>) -> BTreeMap<String, f64> {
    v.and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, x)| x.as_f64().map(|x| (k.clone(), x)))
                .collect()
        })
        .unwrap_or_default()
}

/// The diagonal of a matrix written as rows, by the names of its rows.
fn diagonal_by_name(matrix: Option<&Value>, names: &[String]) -> BTreeMap<String, f64> {
    let rows = matrix.and_then(Value::as_array);
    names
        .iter()
        .enumerate()
        .filter_map(|(i, name)| {
            let x = rows?.get(i)?.as_array()?.get(i)?.as_f64()?;
            Some((name.clone(), x))
        })
        .collect()
}

/// The version of a package as its file records it.
fn version(file: &Value, package: &str) -> String {
    file.pointer(&format!("/versions/{package}"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn nlme_reference(file: &Value, case: &Value, error_model: &str) -> Reference {
    // nlme names the rows of Ω by its log-scale parameters (`lcl`): the name of the parameter
    // follows the `l`.
    let names: Vec<String> = strings(case.get("omega_names"))
        .into_iter()
        .map(|n| n.strip_prefix('l').map_or(n.clone(), str::to_owned))
        .collect();
    let residual = match error_model {
        "additive" | "proportional" => number(case.get("sigma_hat")),
        _ => None,
    };
    Reference {
        heading: format!("nlme {} (Lindstrom-Bates)", version(file, "nlme")),
        theta: numbers_by_name(case.get("theta_hat")),
        omega: diagonal_by_name(case.get("omega_hat"), &names),
        residual,
    }
}

fn saemix_reference(file: &Value, case: &Value, error_model: &str) -> Reference {
    // saemix gives Ω in the order of the case's random effects, and `respar` as [a, b].
    let names = strings(case.get("random_effects"));
    let respar = case.get("respar").and_then(Value::as_array);
    let residual = match error_model {
        "additive" => number(respar.and_then(|r| r.first())),
        "proportional" => number(respar.and_then(|r| r.get(1))),
        _ => None,
    };
    Reference {
        heading: format!("saemix {} (SAEM)", version(file, "saemix")),
        theta: numbers_by_name(case.get("theta_hat")),
        omega: diagonal_by_name(case.get("omega_hat"), &names),
        residual,
    }
}

/// The text that the fingerprint of a fit's data hashes: the canonical JSON of one object per
/// subject of the answer (`dose`, `id`, `time`, `y`), in the order of the answer. `None` when the
/// answer lacks what it needs, `time` and `y` of a subject differ in length, or the observations
/// do not add up to `n_observations` (the diagnostics are missing).
fn data_text(answer: &Value, doses: &BTreeMap<String, f64>) -> Option<String> {
    let list = answer.get("subjects")?.as_array()?;
    let mut total: u64 = 0;
    let mut out = Vec::with_capacity(list.len());
    for s in list {
        let id = s.get("id")?.as_str()?;
        let dose = *doses.get(id)?;
        let array = |key: &str| {
            s.get(key)
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice)
        };
        let (times, ys) = (array("time"), array("y"));
        if times.len() != ys.len() {
            return None;
        }
        let mut time = Vec::new();
        let mut y = Vec::new();
        for (t, v) in times.iter().zip(ys) {
            time.push(json!(t.as_f64()?));
            y.push(json!(v.as_f64()?));
            total += 1;
        }
        out.push(json!({ "dose": dose, "id": id, "time": time, "y": y }));
    }
    if answer.get("n_observations")?.as_u64()? != total {
        return None;
    }
    Some(caladrius_engine::seal::canonical_json(&Value::Array(out)).0)
}

/// The fingerprint of the data a fit read: the SHA-256 of [`data_text`], in lower-case hexadecimal.
pub fn data_fingerprint(answer: &Value, doses: &BTreeMap<String, f64>) -> Option<String> {
    let text = data_text(answer, doses)?;
    Some(caladrius_engine::seal::sha256_hex(text.as_bytes()))
}

/// The id of the reference case with this model, error model and set of random effects (order
/// ignored), whatever the data. `None` when no case has them.
pub fn reference_case(
    model: &str,
    error_model: &str,
    random_effects: &[String],
) -> Option<&'static str> {
    let (nlme, _) = reference_files().as_ref()?;
    let mut wanted: Vec<&str> = random_effects.iter().map(String::as_str).collect();
    wanted.sort_unstable();
    for (id, _) in CASES {
        let Some(case) = case_of(nlme, id) else {
            continue;
        };
        let text = |key: &str| case.get(key).and_then(Value::as_str);
        let mut effects = strings(case.get("random_effects"));
        effects.sort_unstable();
        let same = text("model") == Some(model)
            && text("error_model") == Some(error_model)
            && effects
                .iter()
                .map(String::as_str)
                .eq(wanted.iter().copied());
        if same {
            return Some(id);
        }
    }
    None
}

/// The R outputs for a fit: the case [`reference_case`] gives, when `data` (the fingerprint of the
/// fit's data) is that of the data R fitted. `None` otherwise.
pub fn second_look(
    model: &str,
    error_model: &str,
    random_effects: &[String],
    data: &str,
) -> Option<SecondLook> {
    let (nlme, saemix) = reference_files().as_ref()?;
    let id = reference_case(model, error_model, random_effects)?;
    let (_, fingerprint) = CASES.iter().find(|(case, _)| *case == id)?;
    if *fingerprint != data {
        return None;
    }
    let case = case_of(nlme, id)?;
    let other = case_of(saemix, id)?;
    Some(SecondLook {
        case: id.to_owned(),
        nlme: nlme_reference(nlme, case, error_model),
        saemix: saemix_reference(saemix, other, error_model),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_page_builds_the_demo_request() {
        let page = PopPage::new(1);
        assert_eq!(
            page.params().unwrap(),
            json!({
                "worksheet": 1,
                "model": "pk1.oral_1",
                "random_effects": ["cl", "v", "ka"],
                "error_model": "proportional",
                "options": { "method": "foce_i" },
            })
        );
    }

    #[test]
    fn the_structural_parameters_are_those_of_the_population_fit() {
        let names = |id: &str| structural(modelinfo::by_id(id).unwrap());
        assert_eq!(names("pk1.oral_1"), ["cl", "v", "ka"]);
        assert_eq!(names("pk1.oral_1_lag"), ["cl", "v", "ka", "tlag"]);
        assert_eq!(names("pk1.iv_infusion"), ["cl", "v"]);
        assert_eq!(names("pk1.oral_0"), ["cl", "v", "dur"]);
        assert_eq!(names("pk2.iv_bolus"), ["cl", "vc", "q", "vp"]);
        assert_eq!(
            names("pk2.oral_1_lag"),
            ["cl", "vc", "q", "vp", "ka", "tlag"]
        );
        assert_eq!(
            default_random_effects(modelinfo::by_id("pk1.oral_1_lag").unwrap()),
            ["cl", "v", "ka"]
        );
        assert!(models().all(|m| m.compartments != Compartments::Three));
        assert_eq!(models().count(), 12);
    }

    #[test]
    fn starting_values_are_optional_text_and_only_what_the_engine_cannot_start_is_missing() {
        let mut page = PopPage::new(1);
        page.set_model("pk1.oral_1_lag");
        assert!(page.missing_values().is_empty());
        page.set_model("pk2.oral_1");
        page.set_random_effect("ka", false);
        assert_eq!(page.missing_values(), ["ka"]);
        page.set_model("pk1.oral_1_lag");
        page.initial.insert("tlag".to_owned(), "0,5".to_owned());
        page.initial.insert("cl".to_owned(), "  ".to_owned());
        assert!(page.missing_values().is_empty());
        let params = page.params().unwrap();
        assert_eq!(params["initial"], json!({ "tlag": 0.5 }));
        // The order of Ω follows the parameters, whatever the order of the ticks.
        page.set_random_effect("cl", false);
        page.set_random_effect("cl", true);
        assert_eq!(page.ordered_random_effects(), ["cl", "v", "ka"]);
        page.initial.insert("v".to_owned(), "abc".to_owned());
        let e = page.params().unwrap_err();
        assert!(e.contains("V/F") && e.contains("abc"), "{e}");
        // A model change drops the values of parameters it does not have.
        page.set_model("pk1.oral_1");
        assert!(!page.initial.contains_key("tlag"));
        page.analysis = Some(4);
        page.method = "fo".to_owned();
        page.initial.clear();
        let params = page.params().unwrap();
        assert_eq!(
            (
                params["analysis"].as_u64(),
                params["options"]["method"].as_str()
            ),
            (Some(4), Some("fo"))
        );
    }

    #[test]
    fn the_state_of_the_page_round_trips_as_data() {
        let mut page = PopPage::new(3);
        page.initial.insert("cl".to_owned(), "2.5".to_owned());
        let text = serde_json::to_string(&page).unwrap();
        let back: PopPage = serde_json::from_str(&text).unwrap();
        assert_eq!(back, page);
    }

    const OFV_FILES: [(&str, &str); 4] = [
        (
            "theoph_additive",
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../oracle/expected/pop/ofv/theoph_additive.json"
            )),
        ),
        (
            "theoph_proportional",
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../oracle/expected/pop/ofv/theoph_proportional.json"
            )),
        ),
        (
            "indometh_additive",
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../oracle/expected/pop/ofv/indometh_additive.json"
            )),
        ),
        (
            "indometh_proportional",
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../oracle/expected/pop/ofv/indometh_proportional.json"
            )),
        ),
    ];

    /// The answer of a case as the page reads it, and the doses by id, from the data R fitted.
    fn case_answer(case: &str) -> (Value, BTreeMap<String, f64>) {
        let text = OFV_FILES.iter().find(|(id, _)| *id == case).unwrap().1;
        let file: Value = serde_json::from_str(text).unwrap();
        let number = |v: &Value| v.as_str().unwrap().parse::<f64>().unwrap();
        let mut doses = BTreeMap::new();
        let mut total = 0;
        let mut subjects = Vec::new();
        for s in file["subjects"].as_array().unwrap() {
            let id = s["id"].as_str().unwrap().to_owned();
            doses.insert(id.clone(), number(&s["dose"]));
            let time: Vec<f64> = s["time"].as_array().unwrap().iter().map(number).collect();
            let y: Vec<f64> = s["y"].as_array().unwrap().iter().map(number).collect();
            assert_eq!(time.len(), y.len(), "{id}");
            total += time.len();
            subjects.push(json!({ "id": id, "time": time, "y": y }));
        }
        let answer = json!({
            "n_observations": total, "random_effects": ["cl", "v", "ka"], "subjects": subjects,
        });
        (answer, doses)
    }

    #[test]
    fn the_data_fingerprint_is_that_of_ids_doses_times_and_concentrations() {
        let answer = json!({"n_observations": 2, "subjects": [{"id": "1",
            "time": [0.5, 1], "y": [2.0, 1.5], "pred": [1.9, 1.4]}]});
        let doses = BTreeMap::from([("1".to_owned(), 100.0)]);
        assert_eq!(
            data_text(&answer, &doses).unwrap(),
            r#"[{"dose":100.0,"id":"1","time":[0.5,1.0],"y":[2.0,1.5]}]"#
        );
        let fingerprint = data_fingerprint(&answer, &doses).unwrap();
        assert_eq!(
            fingerprint,
            "2ef4305c359908f29eb32c8682cb66c58a87381e1faf317cdc054e4b59680144"
        );
        let mut other = answer.clone();
        other["subjects"][0]["pred"][0] = json!(5.0);
        assert_eq!(data_fingerprint(&other, &doses), Some(fingerprint.clone()));
        let mut other = answer.clone();
        other["subjects"][0]["y"][1] = json!(1.6);
        assert_ne!(data_fingerprint(&other, &doses), Some(fingerprint.clone()));
        let other_dose = BTreeMap::from([("1".to_owned(), 4.02)]);
        let changed = data_fingerprint(&answer, &other_dose);
        assert!(changed.is_some() && changed != Some(fingerprint));
        assert_eq!(data_fingerprint(&answer, &BTreeMap::new()), None);
        let mut other = answer.clone();
        other["n_observations"] = json!(3);
        assert_eq!(data_fingerprint(&other, &doses), None);
        assert_eq!(data_fingerprint(&json!({}), &doses), None);
    }

    #[test]
    fn the_fingerprints_of_the_cases_are_those_of_the_data_r_fitted() {
        for (case, fingerprint) in CASES {
            let (answer, doses) = case_answer(case);
            assert_eq!(
                data_fingerprint(&answer, &doses).as_deref(),
                Some(fingerprint),
                "{case}"
            );
        }
        assert_eq!(
            THEOPH_DATA,
            "348c6b0bae86e5f14999a5480877f43746a291fb65b7fa9c0bf9fd86e9c91c9e"
        );
        assert_eq!(
            INDOMETH_DATA,
            "ad8cf1619b2cd5e5026ec16afe0e99597e5c9385c49e8e9cac7f19507693a6ba"
        );
    }

    #[test]
    fn a_run_matches_the_reference_only_on_its_data_and_doses() {
        let request = json!({"model": "pk1.oral_1", "error_model": "proportional"});
        let (answer, doses) = case_answer("theoph_proportional");
        let run_with = |request: &Value, answer: &Value, doses: Option<&BTreeMap<String, f64>>| {
            let mut run = PopRun::new(request.clone(), answer.clone(), None);
            run.match_reference(doses);
            run
        };
        let run = run_with(&request, &answer, Some(&doses));
        assert_eq!(
            run.second_look.as_ref().map(|l| l.case.as_str()),
            Some("theoph_proportional")
        );
        assert_eq!(run.other_data_case, None);

        let mut changed = answer.clone();
        changed["subjects"][0]["y"][0] = json!(2.85);
        let run = run_with(&request, &changed, Some(&doses));
        assert_eq!(run.second_look, None);
        assert_eq!(run.other_data_case.as_deref(), Some("theoph_proportional"));

        let mut other_doses = doses.clone();
        other_doses.insert("1".to_owned(), 4.02);
        let run = run_with(&request, &answer, Some(&other_doses));
        assert_eq!(run.second_look, None);
        assert_eq!(run.other_data_case.as_deref(), Some("theoph_proportional"));

        let run = run_with(&request, &answer, None);
        assert_eq!((run.second_look, run.other_data_case), (None, None));

        let combined = json!({"model": "pk1.oral_1", "error_model": "combined"});
        let run = run_with(&combined, &answer, Some(&doses));
        assert_eq!((run.second_look, run.other_data_case), (None, None));
    }

    #[test]
    fn the_second_look_maps_omega_by_name_and_matches_on_every_field() {
        let effects = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        let look = second_look(
            "pk1.oral_1",
            "proportional",
            &effects(&["ka", "cl", "v"]),
            THEOPH_DATA,
        )
        .unwrap();
        assert_eq!(look.case, "theoph_proportional");
        assert_eq!(look.nlme.heading, "nlme 3.1.168 (Lindstrom-Bates)");
        assert_eq!(look.saemix.heading, "saemix 3.5 (SAEM)");
        assert_eq!(look.nlme.omega["ka"], 0.381401388765892);
        assert_eq!(look.nlme.omega["cl"], 0.0551777436426188);
        assert_eq!(look.saemix.omega["v"], 0.0140442484055292);
        assert_eq!(look.nlme.theta["cl"], 2.75135779404378);
        assert_eq!(look.nlme.residual, Some(0.166126153771662));
        assert_eq!(look.saemix.residual, Some(0.160761512401916));
        let additive = second_look(
            "pk1.oral_1",
            "additive",
            &effects(&["cl", "v", "ka"]),
            THEOPH_DATA,
        )
        .unwrap();
        assert_eq!(additive.saemix.residual, Some(0.739020737749894));
        let all = effects(&["cl", "v", "ka"]);
        assert!(second_look("pk1.oral_1", "additive", &all, INDOMETH_DATA).is_none());
        assert!(second_look("pk1.oral_1", "additive", &all, &"0".repeat(64)).is_none());
        assert!(second_look("pk1.oral_1", "combined", &all, THEOPH_DATA).is_none());
        assert!(second_look("pk1.oral_1_lag", "additive", &all, THEOPH_DATA).is_none());
        assert!(
            second_look(
                "pk1.oral_1",
                "additive",
                &effects(&["cl", "v"]),
                THEOPH_DATA
            )
            .is_none()
        );
        // The synthetic cases are not shown (their data are not those of a case).
        assert!(
            second_look(
                "pk1.iv_bolus",
                "additive",
                &effects(&["cl", "v"]),
                THEOPH_DATA
            )
            .is_none()
        );
        let indometh = second_look(
            "pk2.iv_bolus",
            "additive",
            &effects(&["cl", "vc"]),
            INDOMETH_DATA,
        )
        .unwrap();
        assert_eq!(indometh.nlme.omega["vc"], 0.0557237754370592);
        assert_eq!(
            reference_case("pk1.oral_1", "proportional", &effects(&["ka", "cl", "v"])),
            Some("theoph_proportional")
        );
        assert_eq!(
            reference_case("pk1.oral_1", "combined", &effects(&["ka", "cl", "v"])),
            None
        );
        assert_eq!(
            reference_case("pk2.iv_bolus", "proportional", &effects(&["vc", "cl"])),
            Some("indometh_proportional")
        );
    }

    #[test]
    fn no_default_random_effect_on_the_lag_time_or_the_zero_order_duration() {
        let zero_order: Vec<&ModelInfo> =
            models().filter(|m| m.input == Input::ZeroOrder).collect();
        assert!(!zero_order.is_empty());
        for model in models() {
            let effects = default_random_effects(model);
            assert!(
                !effects.iter().any(|n| n == "dur" || n == "tlag"),
                "{}: {effects:?}",
                model.id
            );
            assert!(!effects.is_empty(), "{}", model.id);
        }
        for model in zero_order {
            assert!(structural(model).contains(&"dur"), "{}", model.id);
            let mut page = PopPage::new(1);
            page.set_model(model.id);
            let sent = page.params().unwrap();
            assert!(
                !sent["random_effects"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|n| n == "dur"),
                "{}",
                model.id
            );
            // Without a random effect the engine needs a starting value for dur: the page says so.
            assert!(page.missing_values().contains(&"dur"), "{}", model.id);
        }
        assert!(
            takes_random_effect("cl")
                && !takes_random_effect("dur")
                && !takes_random_effect("tlag")
        );
    }

    #[test]
    fn an_infusion_sends_the_typed_duration_as_a_held_value() {
        let none =
            "No infusion duration: type the duration of the infusion, held for every subject.";
        let mut page = PopPage::new(1);
        page.set_model("pk1.iv_infusion");
        assert!(page.takes_duration() && page.duration_missing());
        assert_eq!(page.params().unwrap_err(), none);
        page.duration = "  ".to_owned();
        assert_eq!(page.params().unwrap_err(), none);
        page.duration = "0,5".to_owned();
        assert!(!page.duration_missing());
        assert_eq!(page.params().unwrap()["fixed"], json!({ "dur": 0.5 }));
        for text in ["abc", "0", "-1"] {
            page.duration = text.to_owned();
            let e = page.params().unwrap_err();
            assert!(
                e.contains("not a positive number") && e.contains(text),
                "{e}"
            );
        }
        page.set_model("pk2.iv_infusion");
        assert!(page.takes_duration());
        page.set_model("pk1.oral_0");
        page.duration = "0.5".to_owned();
        assert!(!page.takes_duration() && !page.duration_missing());
        let params = page.params().unwrap();
        assert!(params.get("fixed").is_none());
        assert!(page.missing_values().contains(&"dur"));
    }

    #[test]
    fn a_stored_infusion_fit_puts_its_held_duration_in_the_field() {
        let view = |model: &str, fixed: Value| {
            json!({ "id": 5, "kind": "pop_fit", "spec": {
                "worksheet": 1, "model": model, "random_effects": ["cl", "v"],
                "initial": { "cl": 10.0, "v": 15.0 }, "error_model": "proportional",
                "fixed": fixed, "options": { "method": "foce_i" } }, "result": null })
        };
        let page =
            PopPage::from_view(&view("pk1.iv_infusion", json!({ "dur": 2.0, "b": 0.15 }))).unwrap();
        assert_eq!(page.duration, "2");
        assert_eq!(page.kept_summary().as_deref(), Some("fixed (b)"));
        assert_eq!(
            page.params().unwrap()["fixed"],
            json!({ "b": 0.15, "dur": 2.0 })
        );
        let page = PopPage::from_view(&view("pk1.iv_infusion", json!({ "dur": 2.0 }))).unwrap();
        assert_eq!(page.kept_summary(), None);
        assert_eq!(page.params().unwrap()["fixed"], json!({ "dur": 2.0 }));
        let page = PopPage::from_view(&view("pk1.oral_0", json!({ "dur": 1.5 }))).unwrap();
        assert!(page.duration.is_empty());
        assert_eq!(page.kept_summary().as_deref(), Some("fixed (dur)"));
        assert_eq!(page.params().unwrap()["fixed"], json!({ "dur": 1.5 }));
    }

    fn stored_view() -> Value {
        json!({
            "id": 4, "kind": "pop_fit",
            "spec": {
                "worksheet": 1, "model": "pk1.oral_1", "random_effects": ["cl", "v", "ka"],
                "initial": { "cl": 2.8, "v": 32.0, "ka": 1.5 },
                "omega": [[0.06, 0.0, 0.0], [0.0, 0.016, 0.0], [0.0, 0.0, 0.4]],
                "omega_shape": null, "error_model": "proportional", "error_init": [0.15],
                "fixed": { "omega.ka": 0.4, "b": 0.15 }, "bounds": { "cl": { "lower": 1.0, "upper": null } },
                "options": { "method": "foce", "ofv_convention": null, "covariance": "r",
                             "exclude_subjects": ["12"], "evaluate_only": false },
            },
            "result": null,
        })
    }

    #[test]
    fn the_saem_options_go_with_saem_only() {
        let mut view = stored_view();
        view["spec"]["options"] = json!({ "method": "saem", "seed": 42, "covariance": "r",
                                          "saem": { "k1": 20, "k2": 10 } });
        let mut page = PopPage::from_view(&view).unwrap();
        let options = page.params().unwrap()["options"].clone();
        assert_eq!(options, view["spec"]["options"]);
        page.method = "foce_i".to_owned();
        let options = page.params().unwrap()["options"].clone();
        assert_eq!(options, json!({ "method": "foce_i", "covariance": "r" }));
        assert!(!page.kept_summary().unwrap().contains("saem"));
        assert!(!page.kept_summary().unwrap().contains("seed"));
        // Back to SAEM: the stored options are still there.
        page.method = "saem".to_owned();
        assert_eq!(page.params().unwrap()["options"], view["spec"]["options"]);
    }

    #[test]
    fn a_saem_fit_that_stopped_early_says_what_to_do() {
        let notes = |method: &str, status: &str| {
            summary(&json!({ "method": method, "status": status }), &[]).notes
        };
        assert!(notes("saem", "max_iterations")[0].contains("more iterations"));
        assert!(notes("saem", "converged").is_empty());
        assert!(notes("foce_i", "max_iterations").is_empty());
    }

    #[test]
    fn a_stored_fit_keeps_what_the_page_does_not_edit_and_sends_it_again() {
        let page = PopPage::from_view(&stored_view()).unwrap();
        let sent = page.params().unwrap();
        assert_eq!(sent["omega"], stored_view()["spec"]["omega"]);
        assert_eq!(sent["error_init"], json!([0.15]));
        assert_eq!(sent["fixed"], json!({ "omega.ka": 0.4, "b": 0.15 }));
        assert_eq!(sent["bounds"]["cl"]["lower"], 1.0);
        assert_eq!(sent["options"]["method"], "foce");
        assert_eq!(sent["options"]["covariance"], "r");
        assert_eq!(sent["options"]["exclude_subjects"], json!(["12"]));
        assert_eq!(sent["analysis"], 4);
        // The defaults the stored specification writes are not sent as if someone had set them.
        for key in ["omega_shape", "kind"] {
            assert!(sent.get(key).is_none(), "{key}");
        }
        for key in ["ofv_convention", "evaluate_only"] {
            assert!(sent["options"].get(key).is_none(), "{key}");
        }
        assert_eq!(
            page.kept_summary().as_deref(),
            Some(
                "bounds (cl), error_init, fixed (b, omega.ka), omega, options.covariance, options.exclude_subjects"
            )
        );
        // A page made here has nothing kept.
        assert_eq!(PopPage::new(1).kept_summary(), None);
    }

    #[test]
    fn a_change_on_the_page_drops_what_it_makes_wrong() {
        // A random effect taken away: Omega no longer has the right size, its fixed variance goes.
        let mut page = PopPage::from_view(&stored_view()).unwrap();
        page.set_random_effect("ka", false);
        let sent = page.params().unwrap();
        assert!(sent.get("omega").is_none());
        assert_eq!(sent["fixed"], json!({ "b": 0.15 }));
        assert_eq!(sent["options"]["exclude_subjects"], json!(["12"]));
        // Ticking what is already ticked changes nothing.
        let mut same = PopPage::from_view(&stored_view()).unwrap();
        same.set_random_effect("cl", true);
        assert!(same.params().unwrap().get("omega").is_some());
        // Another error model: its starting values and the fixed b go.
        let mut page = PopPage::from_view(&stored_view()).unwrap();
        page.set_error_model("additive");
        let sent = page.params().unwrap();
        assert!(sent.get("error_init").is_none());
        assert_eq!(sent["fixed"], json!({ "omega.ka": 0.4 }));
        // Another model: Omega goes, and the fixed and bounds of parameters it does not have.
        let mut page = PopPage::from_view(&stored_view()).unwrap();
        page.set_model("pk1.iv_bolus");
        let sent = page.params().unwrap();
        assert!(sent.get("omega").is_none());
        assert_eq!(sent["fixed"], json!({ "b": 0.15 }));
        assert_eq!(sent["bounds"]["cl"]["lower"], 1.0);
        assert_eq!(sent["options"]["covariance"], "r");
        // Picking the model already there changes nothing.
        let mut page = PopPage::from_view(&stored_view()).unwrap();
        page.set_model("pk1.oral_1");
        assert!(page.params().unwrap().get("omega").is_some());
    }

    #[test]
    fn a_collapsed_variance_is_said_in_a_sentence() {
        let answer = |label: &str| {
            json!({ "notes": ["kept"],
                "covariance": { "flags": [], "labels": [label], "collapsed": ["v"] } })
        };
        let notes = collapse_notes(&answer("omega[cl,cl]"));
        assert_eq!(notes.len(), 1);
        assert!(
            notes[0].contains("random effect on V fell to 0"),
            "{notes:?}"
        );
        let notes = collapse_notes(&answer("omega[v,v]"));
        assert!(notes[0].contains("Ω is singular"), "{notes:?}");
        assert!(collapse_notes(&json!({ "covariance": { "flags": [] } })).is_empty());
        assert_eq!(summary(&answer("omega[cl,cl]"), &[]).notes.len(), 2);
    }

    #[test]
    fn a_singular_fit_says_what_to_do() {
        let notes = summary(&json!({ "status": "singular", "notes": ["kept"] }), &[]).notes;
        assert_eq!(notes.len(), 2);
        assert!(notes[0].contains("Try other starting values"), "{notes:?}");
        assert!(singular_note(&json!({ "status": "converged" })).is_empty());
        assert!(singular_note(&json!({ "status": "no_decrease" })).is_empty());
    }

    #[test]
    fn the_summary_reads_omega_by_name_and_shrinkage_by_position() {
        let answer = json!({
            "status": "converged", "method": "foce_i", "ofv": 10.5, "aic": 12.0, "bic": null,
            "n_subjects": 3, "n_observations": 20, "iterations": 4,
            "random_effects": ["v", "cl"],
            "eta_shrinkage": [0.2, null],
            "eps_shrinkage": 0.1,
            "estimate": { "cl": 2.0, "v": 30.0, "omega_diagonal": { "cl": 0.04, "v": 0.09 },
                          "omega_sd": { "cl": 0.2, "v": 0.3 }, "omega_full": [[0.09, 0], [0, 0.04]],
                          "omega_correlation": [[1, 0], [0, 1]], "xi": { "b": 0.15 } },
            "se": { "cl": 0.1, "v": null, "omega_diagonal": { "cl": 0.01, "v": 0.02 },
                    "omega_sd": { "cl": 0.025, "v": null }, "omega_full": [[null, null], [null, null]],
                    "xi": { "b": 0.01 } },
            "refused_subjects": [{ "subject": "9", "message": "no `dose` row" }],
        });
        let s = summary(&answer, &["cl", "v"]);
        let names: Vec<&str> = s.typical.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["cl", "v"]);
        assert_eq!(s.typical[1].se, None);
        assert_eq!(s.variability[0].name, "v");
        assert_eq!(s.variability[0].variance, Some(0.09));
        assert_eq!(s.variability[0].shrinkage, Some(0.2));
        assert_eq!(s.variability[1].shrinkage, None);
        assert_eq!(
            s.residual,
            vec![Estimate {
                name: "b".to_owned(),
                value: Some(0.15),
                se: Some(0.01)
            }]
        );
        assert_eq!((s.aic, s.bic), (Some(12.0), None));
        assert_eq!(s.refused, vec![("9".to_owned(), "no dose row".to_owned())]);
        assert!(summary(&Value::Null, &[]).typical.is_empty());
    }

    #[test]
    fn the_subjects_are_read_from_the_arrays_of_each_subject() {
        let answer = json!({ "subjects": [
            { "id": "1", "time": [0.5, 1.0], "y": [2.0, 3.0], "pred": [1.5, 2.5], "ipred": [1.75, 2.75], "iwres": [0.25, null] },
            { "id": "2", "time": [1.0], "y": [4.0], "pred": [3.5], "ipred": null, "iwres": null },
            { "id": "3", "time": [1.0, 2.0], "y": [1.0, 2.0], "pred": [0.5], "ipred": [0.75, 1.5], "iwres": [0.5] }
        ] });
        let o = |time, y, pred, ipred, iwres| Observation {
            time,
            y,
            pred,
            ipred,
            iwres,
        };
        let subject = |id: &str, observations| Subject {
            id: id.to_owned(),
            observations,
        };
        // Copies of the text, so exact.
        assert_eq!(
            subjects(&answer),
            vec![
                subject(
                    "1",
                    vec![
                        o(0.5, 2.0, 1.5, Some(1.75), Some(0.25)),
                        o(1.0, 3.0, 2.5, Some(2.75), None),
                    ]
                ),
                subject("2", vec![o(1.0, 4.0, 3.5, None, None)]),
                // Index 1 has no PRED: left out.
                subject("3", vec![o(1.0, 1.0, 0.5, Some(0.75), Some(0.5))]),
            ]
        );
    }
}
