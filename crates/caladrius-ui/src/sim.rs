//! The simulation page: a model, a dose, the parameters and a time range give the curve of the
//! engine's `model.simulate` (no worksheet needed). It reuses the model and parameter controls of
//! the fit page. The curve is redrawn at every change; "Save as analysis" stores it in the project.
//! The dosing is one dose, n equal doses every tau, or the steady state of doses every tau: the
//! engine reads the regimen from the reserved parameters `tau` and `n_doses` (`specs/models.md`
//! MOD-MD-11, 14, 16).

use std::collections::{BTreeMap, BTreeSet};

use egui::{RichText, Ui};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::app::Action;
use crate::fit::defaults::PREVIEW_POINTS;
use crate::fmt;
use crate::model::{Simulation, WorksheetInfo, read};
use crate::modelinfo::{self, Compartments, Input, ModelInfo, ParameterSet};
use crate::modelpick;
use crate::plot::{self, Dot, LineSet, PointSet, Tone, Weight};
use crate::plotdata::Pt;
use crate::theme::Tokens;
use crate::widgets::{error_box, inspector_section, num_cell, pane_header, tab_bar, unit_field};

/// The values a new simulation starts from (the engine's own example).
pub mod example {
    pub const DOSE: f64 = 100.0;
    pub const V: f64 = 20.0;
    pub const K: f64 = 0.1;
    pub const KA: f64 = 1.2;
    pub const TLAG: f64 = 0.5;
    pub const DURATION: f64 = 1.0;
    pub const END: f64 = 24.0;
    /// The dosing interval offered when the person first chooses several doses.
    pub const TAU: f64 = 12.0;
    pub const N_DOSES: u32 = 5;
}

/// The most doses the page offers: the engine takes up to 10 000 (MOD-MD-15), and its limit of
/// evaluations (MOD-MD-17) stays far away with the grid below.
pub const MAX_DOSES: u32 = 1000;

/// Grid points per dose of a regimen, so that each peak of a short infusion falls near a point.
const POINTS_PER_DOSE: usize = 100;

/// The most grid points of a regimen.
const MAX_POINTS: usize = 4000;

/// How the doses are given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dosing {
    /// One dose at time 0.
    #[default]
    Single,
    /// `n_doses` equal doses every `tau`, the first at 0; times since the first dose.
    Repeated,
    /// Equal doses every `tau` for ever; one interval, times since the last dose.
    SteadyState,
}

impl Dosing {
    pub const ALL: [Dosing; 3] = [Dosing::Single, Dosing::Repeated, Dosing::SteadyState];

    pub fn label(self) -> &'static str {
        match self {
            Dosing::Single => "One dose",
            Dosing::Repeated => "Repeated doses",
            Dosing::SteadyState => "Steady state",
        }
    }
}

/// The derived values shown under the curve, in order.
const SECONDARY: [&str; 21] = [
    "half_life",
    "half_life_alpha",
    "cl",
    "vc",
    "q",
    "vp",
    "k10",
    "k12",
    "k21",
    "a",
    "b",
    "alpha",
    "beta",
    "auc_inf",
    "mrt",
    "mrt_system",
    "vss",
    "vz",
    "c0",
    "tmax_pred",
    "cmax_pred",
];

/// The values of a steady state, shown first when the dosing is the steady state.
const STEADY_STATE: [&str; 7] = [
    "cmax_ss",
    "tmax_ss",
    "cmin_ss",
    "cav_ss",
    "auc_tau_ss",
    "accum_cmax",
    "accum_auc",
];

/// The active tab in the simulation results pane (left).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimTab {
    #[default]
    Summary,
    Model,
}

/// The state of the simulation page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimPage {
    /// The stored analysis this page was opened from or saved as.
    pub analysis: Option<u64>,
    /// The worksheet whose units the page uses: the one selected when the page was opened.
    #[serde(default)]
    pub worksheet: Option<u64>,
    #[serde(default)]
    pub compartments: Compartments,
    pub input: Input,
    pub lag: bool,
    /// For two compartments: which complete set of parameters the values are in.
    #[serde(default)]
    pub set: ParameterSet,
    pub duration: f64,
    pub dose: f64,
    /// One dose, repeated doses or the steady state (absent in pages saved before: one dose).
    #[serde(default)]
    pub dosing: Dosing,
    /// The dosing interval of repeated doses and of the steady state.
    #[serde(default = "default_tau")]
    pub tau: f64,
    /// The number of repeated doses.
    #[serde(default = "default_n_doses")]
    pub n_doses: u32,
    /// Parameter values by engine name (`v`, `k`, `ka`, `tlag`; for two compartments the three
    /// sets, of which the chosen one is used).
    pub params: BTreeMap<String, f64>,
    /// The curve runs from 0 to this time.
    pub end: f64,
    /// Active tab in the left results pane.
    #[serde(default)]
    pub tab: SimTab,
    #[serde(skip)]
    pub result: Option<Simulation>,
    #[serde(skip)]
    pub error: Option<String>,
}

fn default_tau() -> f64 {
    example::TAU
}

fn default_n_doses() -> u32 {
    example::N_DOSES
}

impl Default for SimPage {
    fn default() -> Self {
        SimPage::new()
    }
}

impl SimPage {
    pub fn new() -> SimPage {
        let mut params = BTreeMap::from([
            ("v".to_owned(), example::V),
            ("k".to_owned(), example::K),
            ("ka".to_owned(), example::KA),
            ("tlag".to_owned(), example::TLAG),
        ]);
        // The three sets of two and of three compartments, from the public worked example of the specification.
        for compartments in [Compartments::Two, Compartments::Three] {
            for set in ParameterSet::ALL {
                for name in set.names_in(compartments) {
                    if let Some(x) = ParameterSet::example(name) {
                        params.insert((*name).to_owned(), x);
                    }
                }
            }
        }
        SimPage {
            analysis: None,
            worksheet: None,
            compartments: Compartments::default(),
            input: Input::default(),
            lag: false,
            set: ParameterSet::default(),
            duration: example::DURATION,
            dose: example::DOSE,
            dosing: Dosing::Single,
            tau: example::TAU,
            n_doses: example::N_DOSES,
            params,
            end: example::END,
            tab: SimTab::default(),
            result: None,
            error: None,
        }
    }

    /// The page of a stored simulation.
    pub fn from_view(view: &Value) -> Option<SimPage> {
        if view.get("kind").and_then(Value::as_str) != Some("simulation") {
            return None;
        }
        let input = view.pointer("/spec/input")?;
        let model = input
            .get("model")
            .and_then(Value::as_str)
            .and_then(modelinfo::by_id)?;
        let mut page = SimPage::new();
        page.analysis = view.get("id").and_then(Value::as_u64);
        page.compartments = model.compartments;
        page.input = model.input;
        page.lag = model.lag;
        // The regimen travels among the parameters under reserved names: they are not model
        // parameters, so they are read apart and kept out of the set.
        let regimen = |k: &str| k == "tau" || k == "n_doses";
        if let Some(map) = input.get("params").and_then(Value::as_object) {
            page.set = ParameterSet::of(map.keys().map(String::as_str).filter(|k| !regimen(k)));
        }
        page.dose = input.get("dose").and_then(Value::as_f64)?;
        if let Some(map) = input.get("params").and_then(Value::as_object) {
            for (k, x) in map {
                if let Some(x) = x.as_f64() {
                    match k.as_str() {
                        "dur" => page.duration = x,
                        "tau" => page.tau = x,
                        "n_doses" => page.n_doses = x as u32,
                        _ => {
                            page.params.insert(k.clone(), x);
                        }
                    }
                }
            }
            page.dosing = match (map.contains_key("tau"), map.contains_key("n_doses")) {
                (true, true) => Dosing::Repeated,
                (true, false) => Dosing::SteadyState,
                _ => Dosing::Single,
            };
        }
        page.end = input
            .get("times")
            .and_then(Value::as_array)
            .map(|t| t.iter().filter_map(Value::as_f64).fold(0.0_f64, f64::max))
            .filter(|t| *t > 0.0)
            .unwrap_or(example::END);
        Some(page)
    }

    pub fn model(&self) -> &'static ModelInfo {
        modelinfo::pick(self.compartments, self.input, self.lag)
    }

    /// What the model controls hold.
    pub fn choice(&self) -> modelpick::Choice {
        modelpick::Choice {
            compartments: self.compartments,
            input: self.input,
            lag: self.lag,
            set: self.set,
        }
    }

    pub fn set_choice(&mut self, choice: modelpick::Choice) {
        self.compartments = choice.compartments;
        self.input = choice.input;
        self.lag = choice.lag;
        self.set = choice.set;
    }

    /// `model.simulate` for what the page holds.
    pub fn params(&self, store: bool) -> Value {
        let model = self.model();
        let mut params: BTreeMap<String, f64> = model
            .parameters_in(self.set)
            .into_iter()
            .filter_map(|n| self.params.get(n).map(|x| (n.to_owned(), *x)))
            .collect();
        if self.input.has_duration() {
            params.insert("dur".to_owned(), self.duration);
        }
        match self.dosing {
            Dosing::Single => {}
            Dosing::Repeated => {
                params.insert("tau".to_owned(), self.tau);
                params.insert("n_doses".to_owned(), f64::from(self.n_doses));
            }
            Dosing::SteadyState => {
                params.insert("tau".to_owned(), self.tau);
            }
        }
        let mut out = json!({
            "model": model.id,
            "dose": self.dose,
            "params": params,
            "grid": { "start": 0.0, "end": self.grid_end(), "points": self.grid_points() },
        });
        if store {
            out["store"] = json!(true);
            // A page that came from, or was saved as, an analysis updates that analysis.
            if let Some(id) = self.analysis {
                out["analysis"] = json!(id);
            }
        }
        out
    }

    /// The end of the curve: one interval at steady state (the engine takes times since the last
    /// dose, from 0 to tau), else the time the person chose.
    pub fn grid_end(&self) -> f64 {
        match self.dosing {
            Dosing::SteadyState => self.tau,
            _ => self.end,
        }
    }

    /// Points of the curve: more for repeated doses, so that every peak is drawn.
    pub fn grid_points(&self) -> usize {
        match self.dosing {
            Dosing::Repeated => {
                (self.n_doses as usize * POINTS_PER_DOSE).clamp(PREVIEW_POINTS, MAX_POINTS)
            }
            _ => PREVIEW_POINTS,
        }
    }

    /// Chooses the dosing. Repeated doses show all of them: the end moves out to cover the last
    /// interval when it would stop before.
    pub fn set_dosing(&mut self, dosing: Dosing) {
        self.dosing = dosing;
        self.fit_end_to_doses();
    }

    /// With repeated doses, the curve runs at least to the end of the last interval.
    pub fn fit_end_to_doses(&mut self) {
        if self.dosing == Dosing::Repeated {
            let last = self.tau * f64::from(self.n_doses);
            if self.end < last {
                self.end = last;
            }
        }
    }

    /// Takes the answer of `model.simulate`.
    pub fn adopt(&mut self, answer: Result<Value, String>) {
        match answer {
            Ok(v) => {
                let sim: Simulation = read(&v);
                if let Some(id) = sim.analysis {
                    self.analysis = Some(id);
                }
                self.result = Some(sim);
                self.error = None;
            }
            Err(message) => {
                self.result = None;
                self.error = Some(message);
            }
        }
    }
}

/// The units a simulation shows: those of the selected worksheet, empty when there is none.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Units {
    pub time: String,
    pub conc: String,
    pub dose: String,
}

impl Units {
    pub fn of(info: Option<&WorksheetInfo>) -> Units {
        let get = |role: &str| {
            info.and_then(|i| i.unit_of(role))
                .unwrap_or_default()
                .to_owned()
        };
        Units {
            time: get("time"),
            conc: get("concentration"),
            dose: get("dose"),
        }
    }

    /// What the page says about where its units come from.
    pub fn source(info: Option<&WorksheetInfo>) -> String {
        match info {
            None => "No worksheet: the units are not known, so the values carry none. Select a worksheet before opening a simulation to take its units.".to_owned(),
            Some(i) => {
                let u = Units::of(Some(i));
                let part = |label: &str, unit: &str| {
                    if unit.is_empty() {
                        format!("{label} (no unit set)")
                    } else {
                        format!("{label} {unit}")
                    }
                };
                format!(
                    "Units of the worksheet {}: {}, {}, {}.",
                    i.name,
                    part("time", &u.time),
                    part("concentration", &u.conc),
                    part("dose", &u.dose)
                )
            }
        }
    }
}

/// The collapsible right settings inspector for model simulation.
pub fn inspector(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut SimPage,
    info: Option<&WorksheetInfo>,
    actions: &mut Vec<Action>,
) {
    let c = &tokens.colors;
    let units = Units::of(info);
    let bar = tokens.hairline_bar_frame(c.panel_alt).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("SETTINGS")
                    .size(tokens.font.small)
                    .strong()
                    .color(c.text_muted.color()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .small_button("×")
                    .on_hover_text("Hide settings")
                    .clicked()
                {
                    actions.push(Action::ToggleInspector);
                }
            });
        });
    });
    let r = bar.response.rect;
    ui.painter().hline(
        r.x_range(),
        r.bottom(),
        egui::Stroke::new(tokens.stroke.thin, c.border.color()),
    );

    let mut changed = false;
    egui::ScrollArea::vertical()
        .id_salt("sim-inspector-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            inspector_section(ui, tokens, "Model", |ui| {
                let mut choice = page.choice();
                changed |= modelpick::controls(ui, tokens, &mut choice, "Parameters");
                page.set_choice(choice);
                if page.input.has_duration() {
                    ui.add_space(tokens.spacing.small);
                    ui.label(
                        RichText::new("Duration of the input")
                            .size(tokens.font.small)
                            .color(c.text_muted.color()),
                    );
                    changed |= unit_field(ui, &mut page.duration, 1.0e-4..=1.0e6, &units.time);
                }
            });

            inspector_section(ui, tokens, "Dosing & time", |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Dose")
                            .size(tokens.font.small)
                            .color(c.text_muted.color()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        changed |= unit_field(ui, &mut page.dose, 0.0..=1.0e12, &units.dose);
                    });
                });
                ui.add_space(tokens.spacing.small);
                ui.label(
                    RichText::new("Dosing")
                        .size(tokens.font.small)
                        .color(c.text_muted.color()),
                );
                ui.horizontal_wrapped(|ui| {
                    for dosing in Dosing::ALL {
                        let selected = page.dosing == dosing;
                        let response = ui.selectable_label(selected, dosing.label());
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::Role::Button,
                                true,
                                selected,
                                dosing.label(),
                            )
                        });
                        if response.clicked() && !selected {
                            page.set_dosing(dosing);
                            changed = true;
                        }
                    }
                });
                if page.dosing != Dosing::Single {
                    ui.add_space(tokens.spacing.small);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Every")
                                .size(tokens.font.small)
                                .color(c.text_muted.color()),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if unit_field(ui, &mut page.tau, 1.0e-4..=1.0e6, &units.time) {
                                page.fit_end_to_doses();
                                changed = true;
                            }
                        });
                    });
                    if page.dosing == Dosing::Repeated {
                        ui.add_space(tokens.spacing.small);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Number of doses")
                                    .size(tokens.font.small)
                                    .color(c.text_muted.color()),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    // A stored simulation with more doses than the field offers
                                    // keeps its number until the person changes it: drawing the
                                    // field never rewrites it.
                                    if ui
                                        .add_sized(
                                            [
                                                tokens.size.short_field_width,
                                                tokens.size.row_height,
                                            ],
                                            egui::DragValue::new(&mut page.n_doses)
                                                .range(1..=MAX_DOSES)
                                                .clamp_existing_to_range(false),
                                        )
                                        .changed()
                                    {
                                        page.fit_end_to_doses();
                                        changed = true;
                                    }
                                },
                            );
                        });
                        if page.n_doses > MAX_DOSES {
                            ui.label(
                                RichText::new(format!(
                                    "as stored: more than the {MAX_DOSES} this field offers"
                                ))
                                .size(tokens.font.small)
                                .color(c.text_muted.color()),
                            );
                        }
                    }
                    let note = match page.dosing {
                        Dosing::Repeated => {
                            "The first dose at time 0, the others every interval; times since the first dose."
                        }
                        _ => {
                            "After doses every interval for long enough: one interval, times since the last dose."
                        }
                    };
                    ui.label(
                        RichText::new(note)
                            .size(tokens.font.small)
                            .color(c.text_muted.color()),
                    );
                }
                ui.add_space(tokens.spacing.small);
                ui.horizontal(|ui| {
                    if page.dosing == Dosing::SteadyState {
                        ui.label(
                            RichText::new("One interval, from 0 to")
                                .size(tokens.font.small)
                                .color(c.text_muted.color()),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{} {}", fmt::number(page.tau), units.time))
                                    .monospace()
                                    .strong(),
                            );
                        });
                    } else {
                        ui.label(
                            RichText::new("From 0 to")
                                .size(tokens.font.small)
                                .color(c.text_muted.color()),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            changed |= unit_field(ui, &mut page.end, 1.0e-6..=1.0e9, &units.time);
                        });
                    }
                });
            });

            inspector_section(ui, tokens, "Parameters", |ui| {
                let rows = modelpick::Rows::of("simulation", &page.choice(), info);
                changed |= modelpick::parameter_rows(
                    ui,
                    tokens,
                    &rows,
                    &mut page.params,
                    None::<&mut BTreeSet<String>>,
                );
            });
        });

    if changed {
        actions.push(Action::SimChanged);
    }
}

/// The main simulation workspace: compact 1-line object header, units strip, and hairline split
/// between secondary parameters / model diagram (left) and the full-height simulated curve (right).
pub fn workspace(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut SimPage,
    info: Option<&WorksheetInfo>,
    log_axis: &mut bool,
    actions: &mut Vec<Action>,
) {
    let c = &tokens.colors;
    let header = tokens.hairline_bar_frame(c.panel).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Model simulation")
                    .size(tokens.font.heading)
                    .strong()
                    .color(c.text.color()),
            );
            ui.label(
                RichText::new(format!("{} · {}", page.model().id, page.dosing.label()))
                    .size(tokens.font.small)
                    .color(c.text_muted.color()),
            );
            if let Some(id) = page.analysis {
                ui.label(
                    RichText::new(format!("saved as analysis {id}"))
                        .size(tokens.font.small)
                        .color(c.text_muted.color()),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let text = if page.analysis.is_some() {
                    "Update the saved analysis"
                } else {
                    "Save as analysis"
                };
                if ui.add(tokens.primary_button(text)).clicked() {
                    actions.push(Action::SimSave);
                }
                let can_export = page.analysis.is_some() && page.result.is_some();
                if ui
                    .add_enabled(can_export, egui::Button::new("Export CSV…"))
                    .on_hover_text("Export simulated concentration-time curve as CSV")
                    .clicked()
                {
                    actions.push(Action::ExportTable {
                        table: "simulation".to_owned(),
                        analysis: page.analysis,
                        worksheet: None,
                    });
                }
            });
        });
    });
    let r = header.response.rect;
    ui.painter().hline(
        r.x_range(),
        r.bottom(),
        egui::Stroke::new(tokens.stroke.thin, c.border.color()),
    );

    let strip = tokens.strip_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new(Units::source(info))
                .size(tokens.font.small)
                .color(if info.is_some() {
                    c.text_muted.color()
                } else {
                    c.warning.color()
                }),
        );
    });
    let sr = strip.response.rect;
    ui.painter().hline(
        sr.x_range(),
        sr.bottom(),
        egui::Stroke::new(tokens.stroke.thin, c.border.color()),
    );

    let avail = ui.available_width();
    if avail >= tokens.size.palette_width {
        let min_w = tokens.size.results_panel_min_width;
        let max_w = tokens
            .size
            .results_panel_max_width
            .min((avail - tokens.size.plot_panel_min_width).max(min_w));
        let default_w = tokens
            .size
            .results_panel_width
            .min(avail * 0.44)
            .clamp(min_w, max_w);
        let left = egui::Panel::left("sim-results-pane")
            .default_size(default_w)
            .size_range(min_w..=max_w)
            .resizable(true)
            .frame(tokens.flat_panel_frame(c.panel))
            .show(ui, |ui| {
                results_pane(ui, tokens, page, info);
            });
        let lr = left.response.rect;
        ui.painter().vline(
            lr.right(),
            lr.y_range(),
            egui::Stroke::new(tokens.stroke.thin, c.border.color()),
        );
        egui::CentralPanel::default()
            .frame(tokens.flat_panel_frame(c.panel))
            .show(ui, |ui| {
                plot_pane(ui, tokens, page, info, log_axis, None);
            });
    } else {
        egui::ScrollArea::vertical()
            .id_salt("sim-narrow-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                plot_pane(
                    ui,
                    tokens,
                    page,
                    info,
                    log_axis,
                    Some(tokens.size.plot_min_height),
                );
                ui.separator();
                results_pane_body(ui, tokens, page, info);
            });
    }
}

fn results_pane(ui: &mut Ui, tokens: &Tokens, page: &mut SimPage, info: Option<&WorksheetInfo>) {
    let tabs = [(SimTab::Summary, "Summary"), (SimTab::Model, "Model")];
    tab_bar(ui, tokens, &mut page.tab, &tabs);
    egui::ScrollArea::vertical()
        .id_salt("sim-results-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            results_pane_body(ui, tokens, page, info);
        });
}

fn results_pane_body(ui: &mut Ui, tokens: &Tokens, page: &SimPage, info: Option<&WorksheetInfo>) {
    let c = &tokens.colors;
    tokens.panel_frame(c.panel).show(ui, |ui| {
        ui.set_width(ui.available_width());
        match page.tab {
            SimTab::Summary => {
                if let Some(error) = &page.error {
                    error_box(ui, tokens, error);
                    return;
                }
                let Some(result) = &page.result else {
                    ui.label(
                        RichText::new("No data needed: choose a model, give a dose and parameters, and see the curve.")
                            .color(c.text_muted.color()),
                    );
                    return;
                };
                let extravascular = page.input.extravascular();
                let worksheet_units = info.is_some();
                egui::Grid::new("simulation-secondary")
                    .num_columns(2)
                    .spacing([tokens.spacing.large, tokens.spacing.small])
                    .striped(true)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Parameter")
                                .size(tokens.font.small)
                                .strong()
                                .color(c.text_muted.color()),
                        );
                        num_cell(ui, "Value", c.text_muted.color(), true);
                        ui.end_row();
                        for name in STEADY_STATE.into_iter().chain(SECONDARY) {
                            if let Some(x) = result.secondary.get(name) {
                                let mut label = if name == "auc_inf" && page.dosing == Dosing::Repeated {
                                    "AUC to infinity, all doses".to_owned()
                                } else {
                                    modelinfo::parameter_label(name, extravascular)
                                };
                                let unit = modelpick::unit_of(name, info);
                                if worksheet_units && !unit.is_empty() {
                                    label = format!("{label} ({unit})");
                                }
                                ui.label(label);
                                num_cell(ui, fmt::number(*x), c.text.color(), true);
                                ui.end_row();
                            }
                        }
                    });
            }
            SimTab::Model => {
                let choice = page.choice();
                modelpick::diagram_and_equation(ui, tokens, &choice);
                ui.add_space(tokens.spacing.medium);
                ui.label(RichText::new("Parameters").strong());
                ui.add_space(tokens.spacing.small);
                egui::Grid::new("sim-model-params")
                    .num_columns(2)
                    .striped(true)
                    .spacing([tokens.spacing.large, tokens.spacing.small])
                    .show(ui, |ui| {
                        for name in page.model().parameters_in(page.set) {
                            ui.label(
                                RichText::new(modelinfo::parameter_label(
                                    name,
                                    page.input.extravascular(),
                                ))
                                .strong(),
                            );
                            ui.label(
                                RichText::new(modelinfo::parameter_meaning(name))
                                    .size(tokens.font.small)
                                    .color(c.text_muted.color()),
                            );
                            ui.end_row();
                        }
                    });
            }
        }
    });
}

/// The simulated curve pane on the right.
fn plot_pane(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &SimPage,
    info: Option<&WorksheetInfo>,
    log_axis: &mut bool,
    forced_height: Option<f32>,
) {
    let c = &tokens.colors;
    let units = Units::of(info);
    let axis = |name: &str, unit: &str| {
        if unit.is_empty() {
            name.to_owned()
        } else {
            format!("{name} ({unit})")
        }
    };
    pane_header(ui, tokens, "Concentration over time", |ui| {
        ui.selectable_value(log_axis, true, "Semi-log");
        ui.selectable_value(log_axis, false, "Linear");
    });
    tokens.plot_body_frame().show(ui, |ui| {
        egui::ScrollArea::vertical()
            .id_salt("sim-plot-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let time_name = match page.dosing {
                    Dosing::Single => "Time",
                    Dosing::Repeated => "Time since the first dose",
                    Dosing::SteadyState => "Time since the last dose",
                };
                let Some(result) = &page.result else {
                    ui.label(RichText::new("The curve appears here.").color(c.text_muted.color()));
                    return;
                };
                let curve = result.curve();
                let data: Vec<Pt> = curve
                    .iter()
                    .map(|p| Pt {
                        time: p[0],
                        conc: p[1],
                        replaced: false,
                    })
                    .collect();
                if *log_axis && !plot::log_note(ui, tokens, "simulation", &data, log_axis) {
                    return;
                }
                let sim_id = egui::Id::unique("sim-main-plot-h");
                let default_h =
                    crate::widgets::balanced_plot_height(ui, tokens, tokens.size.plot_min_height);
                let height = forced_height.unwrap_or_else(|| {
                    crate::widgets::resizable_plot_height(
                        ui,
                        sim_id,
                        tokens,
                        tokens.size.plot_min_height,
                        default_h,
                    )
                });
                let _ = plot::profile(
                    ui,
                    tokens,
                    "simulation-plot",
                    (
                        axis(time_name, &units.time),
                        axis("Concentration", &units.conc),
                    ),
                    &[PointSet::new("Peak", peak(&curve), Tone::Fit, Dot::Large)],
                    &[LineSet::new(
                        "Simulated",
                        curve,
                        Tone::Selected,
                        Weight::Thick,
                    )],
                    *log_axis,
                    &[],
                    height,
                );
                if forced_height.is_none() {
                    crate::widgets::plot_resize_handle(
                        ui,
                        tokens,
                        sim_id,
                        height,
                        tokens.size.plot_min_height,
                    );
                }
            });
    });
}

/// The highest point of the curve the engine gave, to mark it (a pick, not a calculation).
fn peak(curve: &[[f64; 2]]) -> Vec<[f64; 2]> {
    curve
        .iter()
        .copied()
        .filter(|p| p[1].is_finite())
        .fold(None, |best: Option<[f64; 2]>, p| match best {
            Some(b) if b[1] >= p[1] => Some(b),
            _ => Some(p),
        })
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_builds_the_parameters_of_model_simulate() {
        let mut p = SimPage::new();
        let q = p.params(false);
        assert_eq!(q["model"], "pk1.oral_1");
        assert_eq!(q["params"], json!({ "v": 20.0, "k": 0.1, "ka": 1.2 }));
        assert_eq!(q["grid"]["end"], 24.0);
        assert!(q.get("store").is_none());
        p.input = Input::ZeroOrder;
        p.lag = true;
        p.duration = 3.0;
        let q = p.params(true);
        assert_eq!(q["model"], "pk1.oral_0_lag");
        assert_eq!(
            q["params"],
            json!({ "v": 20.0, "k": 0.1, "tlag": 0.5, "dur": 3.0 })
        );
        assert_eq!(q["store"], true);
    }

    #[test]
    fn a_stored_simulation_gives_back_its_page_and_the_state_round_trips() {
        let view = json!({ "id": 4, "kind": "simulation", "spec": { "kind": "simulation",
            "input": { "model": "pk1.iv_infusion", "dose": 50.0,
                       "params": { "v": 10.0, "k": 0.2, "dur": 2.0 },
                       "times": [0.0, 6.0, 12.0] } } });
        let p = SimPage::from_view(&view).unwrap();
        assert_eq!(
            (p.analysis, p.input, p.dose, p.duration, p.end),
            (Some(4), Input::Infusion, 50.0, 2.0, 12.0)
        );
        assert_eq!(p.params.get("v"), Some(&10.0));
        let text = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<SimPage>(&text).unwrap(), p);
        assert!(SimPage::from_view(&json!({ "kind": "fit" })).is_none());
    }

    #[test]
    fn the_dosing_goes_to_the_engine_as_its_regimen_and_comes_back_from_a_stored_simulation() {
        let mut p = SimPage::new();
        p.input = Input::Bolus;
        assert!(p.params(false)["params"].get("tau").is_none());
        // Repeated doses: tau and n_doses, the curve over every dose with more points.
        p.end = 24.0;
        p.tau = 6.0;
        p.n_doses = 10;
        p.set_dosing(Dosing::Repeated);
        let q = p.params(false);
        assert_eq!(q["params"]["tau"], 6.0);
        assert_eq!(q["params"]["n_doses"], 10.0);
        assert_eq!(q["grid"]["end"], 60.0);
        assert_eq!(q["grid"]["points"], 1000);
        // Steady state: tau alone, and one interval from 0 to tau.
        p.set_dosing(Dosing::SteadyState);
        let q = p.params(true);
        assert_eq!(q["params"]["tau"], 6.0);
        assert!(q["params"].get("n_doses").is_none());
        assert_eq!(q["grid"]["end"], 6.0);
        assert_eq!(q["grid"]["points"], PREVIEW_POINTS);
        // A stored steady state opens on the steady state; the regimen is not a model parameter.
        let view = json!({ "id": 7, "kind": "simulation", "spec": { "kind": "simulation",
            "input": { "model": "pk1.iv_bolus", "dose": 100.0,
                       "params": { "v": 20.0, "k": 0.1, "tau": 6.0 },
                       "times": [0.0, 3.0, 6.0] } } });
        let back = SimPage::from_view(&view).unwrap();
        assert_eq!((back.dosing, back.tau), (Dosing::SteadyState, 6.0));
        assert!(!back.params.contains_key("tau"));
        assert_eq!(
            back.params(false)["params"],
            json!({ "v": 20.0, "k": 0.1, "tau": 6.0 })
        );
        let view = json!({ "id": 8, "kind": "simulation", "spec": { "kind": "simulation",
            "input": { "model": "pk1.iv_bolus", "dose": 100.0,
                       "params": { "v": 20.0, "k": 0.1, "tau": 12.0, "n_doses": 3.0 },
                       "times": [0.0, 36.0] } } });
        let back = SimPage::from_view(&view).unwrap();
        assert_eq!(
            (back.dosing, back.n_doses, back.end),
            (Dosing::Repeated, 3, 36.0)
        );
        // A page saved before the regimen existed still opens, on one dose.
        let mut old = serde_json::to_value(SimPage::new()).unwrap();
        for key in ["dosing", "tau", "n_doses"] {
            old.as_object_mut().unwrap().remove(key);
        }
        let read: SimPage = serde_json::from_value(old).unwrap();
        assert_eq!(
            (read.dosing, read.tau, read.n_doses),
            (Dosing::Single, 12.0, 5)
        );
    }

    #[test]
    fn the_peak_is_picked_from_the_engine_curve() {
        assert_eq!(
            peak(&[[0.0, 0.0], [1.0, 3.0], [2.0, 2.0]]),
            vec![[1.0, 3.0]]
        );
        assert!(peak(&[]).is_empty());
    }
}
