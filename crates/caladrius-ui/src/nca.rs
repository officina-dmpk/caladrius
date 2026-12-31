//! The NCA page: one page read from top to bottom (data, route and dose, options, results) with the
//! profile plot always visible beside it. Every control changes the parameters of `nca.run` and the
//! page asks the engine again at once; nothing is computed here.

use egui::{RichText, Ui};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::app::Action;
use crate::fmt;
use crate::model::{
    Candidate, NcaOk, NcaView, Outcome, Status, SubjectResult, Table, WorksheetInfo,
};
use crate::plot::{self, Dot, LineSet, PointSet, Tone, Weight};
use crate::plotdata::{self, Pt};
use crate::theme::Tokens;
use crate::widgets::{
    combo, compact_threshold, error_box, inspector_section, num_cell, pane_header, tab_bar,
    units_line,
};

/// Active tab of the NCA results pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NcaTab {
    #[default]
    Summary,
    All,
    Candidates,
    Points,
    Data,
}

/// The route of administration as the page offers it.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteChoice {
    #[default]
    Extravascular,
    IvBolus,
    IvInfusion,
}

impl RouteChoice {
    fn label(self) -> &'static str {
        match self {
            RouteChoice::Extravascular => "Extravascular (oral, other)",
            RouteChoice::IvBolus => "IV bolus",
            RouteChoice::IvInfusion => "IV infusion",
        }
    }
}

/// The state of the NCA page: what the person chose, as data (serializable). The last answer of
/// the engine is a cache and is not saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NcaPage {
    pub analysis: Option<u64>,
    pub worksheet: u64,
    pub subject: String,
    pub route: RouteChoice,
    pub infusion_duration: f64,
    /// The infusion duration that the subject's dose row gives.
    #[serde(default)]
    pub file_duration: Option<f64>,
    /// The person chose the route or its duration, or the stored analysis held them: the dose row
    /// does not change them.
    #[serde(default)]
    pub route_chosen: bool,
    pub dose_override: Option<f64>,
    /// The options of the analysis, as the engine returned them after the last run; empty before.
    pub options: Value,
    /// The active tab inside the results pane.
    #[serde(default)]
    pub tab: NcaTab,
    #[serde(skip)]
    pub view: Option<NcaView>,
    #[serde(skip)]
    pub error: Option<String>,
}

impl NcaPage {
    pub fn new(worksheet: u64, subject: String) -> NcaPage {
        NcaPage {
            analysis: None,
            worksheet,
            subject,
            route: RouteChoice::default(),
            infusion_duration: 1.0,
            file_duration: None,
            route_chosen: false,
            dose_override: None,
            options: Value::Null,
            tab: NcaTab::default(),
            view: None,
            error: None,
        }
    }

    /// The page of an existing analysis, read from its stored options.
    pub fn from_view(view: &Value) -> Option<NcaPage> {
        let v = NcaView::from_value(view)?;
        let spec = &v.spec;
        let route = match spec.get("route") {
            Some(Value::String(s)) if s == "iv_bolus" => (RouteChoice::IvBolus, 1.0),
            Some(r) if r.get("iv_infusion").is_some() => (
                RouteChoice::IvInfusion,
                r.pointer("/iv_infusion/duration")
                    .and_then(Value::as_f64)
                    .unwrap_or(1.0),
            ),
            _ => (RouteChoice::Extravascular, 1.0),
        };
        Some(NcaPage {
            analysis: Some(v.id),
            worksheet: spec.get("worksheet").and_then(Value::as_u64).unwrap_or(0),
            subject: spec
                .get("subject")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            route: route.0,
            infusion_duration: route.1,
            file_duration: None,
            // A route the analysis was run with stays, whatever the dose row says.
            route_chosen: spec.get("route").is_some_and(|r| !r.is_null()),
            dose_override: spec.get("dose").and_then(Value::as_f64),
            options: spec.get("options").cloned().unwrap_or(Value::Null),
            tab: NcaTab::default(),
            view: Some(v),
            error: None,
        })
    }

    /// Takes the infusion duration that the dose row of the subject gives: the route is the one of
    /// the dose row unless the person has chosen one.
    pub fn follow_file_duration(&mut self, file: Option<f64>) {
        self.file_duration = file;
        if self.route_chosen {
            return;
        }
        match file {
            Some(d) => {
                self.route = RouteChoice::IvInfusion;
                self.infusion_duration = d;
            }
            None => self.route = RouteChoice::default(),
        }
    }

    /// The person goes back to the infusion of the dose row.
    pub fn use_file_route(&mut self) {
        self.route_chosen = false;
        self.follow_file_duration(self.file_duration);
    }

    /// Whether the route is the infusion of the dose row, which the engine then reads itself.
    pub fn route_from_file(&self) -> bool {
        !self.route_chosen && self.file_duration.is_some()
    }

    /// The parameters of `nca.run` for what the page holds.
    pub fn params(&self) -> Value {
        // The infusion of the dose row is not sent: the engine reads it again at every run.
        let route = match self.route {
            _ if self.route_from_file() => Value::Null,
            RouteChoice::Extravascular => json!("extravascular"),
            RouteChoice::IvBolus => json!("iv_bolus"),
            RouteChoice::IvInfusion => {
                json!({ "iv_infusion": { "duration": self.infusion_duration } })
            }
        };
        let mut params = json!({
            "worksheet": self.worksheet,
            "subject": self.subject,
            "route": route,
            "dose": self.dose_override,
        });
        if let Some(id) = self.analysis {
            params["analysis"] = json!(id);
        }
        if self.options.is_object() {
            params["options"] = self.options.clone();
        }
        params
    }

    /// Takes the engine's answer to a run.
    pub fn adopt(&mut self, view: &Value) {
        if let Some(v) = NcaView::from_value(view) {
            self.analysis = Some(v.id);
            if let Some(options) = v.spec.get("options") {
                self.options = options.clone();
            }
            self.view = Some(v);
            self.error = None;
        }
    }

    fn ok(&self) -> Option<(&SubjectResult, &NcaOk)> {
        let s = self.view.as_ref()?.subject.as_ref()?;
        match &s.outcome {
            Outcome::Ok(ok) => Some((s, ok)),
            _ => None,
        }
    }

    fn status(&self) -> Status {
        self.view
            .as_ref()
            .map(|v| v.status.clone())
            .unwrap_or_default()
    }

    fn option_str(&self, path: &str) -> Option<&str> {
        self.options.pointer(path).and_then(Value::as_str)
    }

    /// Sets a value in the options, creating the objects on the way.
    fn set_option(&mut self, path: &[&str], value: Value) {
        if !self.options.is_object() {
            self.options = json!({});
        }
        let mut node = &mut self.options;
        for (i, key) in path.iter().enumerate() {
            if !node.is_object() {
                *node = json!({});
            }
            let Some(map) = node.as_object_mut() else {
                return;
            };
            if i + 1 == path.len() {
                map.insert((*key).to_owned(), value);
                return;
            }
            node = map.entry((*key).to_owned()).or_insert_with(|| json!({}));
        }
    }

    /// The sample times of the terminal phase the engine used, or the ones chosen by hand.
    pub fn used_times(&self) -> Vec<f64> {
        if let Some(times) = self
            .options
            .pointer("/lambda_z_selection/manual/times")
            .and_then(Value::as_array)
        {
            return times.iter().filter_map(Value::as_f64).collect();
        }
        let Some((_, ok)) = self.ok() else {
            return Vec::new();
        };
        let Some(sel) = ok.selected() else {
            return Vec::new();
        };
        ok.profile
            .iter()
            .filter(|p| {
                p.is_sample()
                    && p.conc > 0.0
                    && !p.is_replaced()
                    && p.time >= sel.time_first
                    && p.time <= sel.time_last
            })
            .map(|p| p.time)
            .collect()
    }

    /// A click on the point at `time`: it joins the hand-picked terminal phase or leaves it. The
    /// terminal phase keeps at least two points; the error says so and nothing changes.
    pub fn toggle_point(&mut self, time: f64) -> Result<(), String> {
        let next = plotdata::toggle_time(&self.used_times(), time);
        if next.len() < 2 {
            return Err(
                "The terminal phase needs at least 2 points: keep one more selected before removing this one."
                    .to_owned(),
            );
        }
        self.set_option(&["lambda_z_selection", "manual"], json!({ "times": next }));
        Ok(())
    }

    /// True when the terminal phase was chosen by hand.
    pub fn manual(&self) -> bool {
        self.options
            .pointer("/lambda_z_selection/manual")
            .is_some_and(|m| !m.is_null())
    }
}

// ---- small controls ----------------------------------------------------------------------

// ---- the page ----------------------------------------------------------------------------

const EXPOSURE_PARAMS: [&str; 5] = ["cmax", "tmax", "auclast", "aucinf.obs", "aucpext.obs"];
const TERMINAL_PARAMS: [&str; 5] = [
    "lambda.z",
    "half.life",
    "adj.r.squared",
    "span.ratio",
    "lambda.z.n.points",
];
const CLEARANCE_PARAMS: [&str; 3] = ["cl.obs", "vz.obs", "mrt.obs"];

/// The collapsible right settings inspector (Style 4): route and dose, AUC & terminal phase,
/// single-line quality thresholds, and more options.
pub fn inspector(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut NcaPage,
    info: &WorksheetInfo,
    actions: &mut Vec<Action>,
) {
    let c = &tokens.colors;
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
        .id_salt("nca-inspector-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            inspector_section(ui, tokens, "Route and dose", |ui| {
                ui.label(
                    RichText::new("Route")
                        .size(tokens.font.small)
                        .color(c.text_muted.color()),
                );
                let before = page.route;
                egui::ComboBox::from_id_salt("route")
                    .width(ui.available_width() - tokens.spacing.small)
                    .selected_text(page.route.label())
                    .show_ui(ui, |ui| {
                        for r in [
                            RouteChoice::Extravascular,
                            RouteChoice::IvBolus,
                            RouteChoice::IvInfusion,
                        ] {
                            // Picking the route already shown is a choice too.
                            if ui.selectable_value(&mut page.route, r, r.label()).clicked() {
                                page.route_chosen = true;
                                changed = true;
                            }
                        }
                    });
                if page.route != before {
                    changed = true;
                }
                if page.route == RouteChoice::IvInfusion {
                    ui.add_space(tokens.spacing.small);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Duration")
                                .size(tokens.font.small)
                                .color(c.text_muted.color()),
                        );
                        let time = info.unit_of("time").unwrap_or("time units");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add_sized(
                                    [tokens.size.text_box_width, tokens.size.row_height],
                                    egui::DragValue::new(&mut page.infusion_duration)
                                        .range(0.0001..=1.0e6)
                                        .speed(0.05)
                                        .suffix(format!(" {time}")),
                                )
                                .changed()
                            {
                                changed = true;
                                page.route_chosen = true;
                            }
                        });
                    });
                }
                if let Some(file) = page.file_duration {
                    if page.route_from_file() {
                        ui.label(
                            RichText::new("From the dose row")
                                .size(tokens.font.small)
                                .color(c.text_muted.color()),
                        );
                    } else {
                        ui.label(
                            RichText::new(format!(
                                "Dose row is an infusion of duration {}",
                                fmt::exact(file)
                            ))
                            .size(tokens.font.small)
                            .color(c.warning.color()),
                        );
                        if ui.small_button("Use the dose row").clicked() {
                            page.use_file_route();
                            changed = true;
                        }
                    }
                }

                ui.add_space(tokens.spacing.small);
                let from_sheet = page
                    .view
                    .as_ref()
                    .and_then(|v| v.subject.as_ref())
                    .and_then(|s| s.dose);
                let mut override_on = page.dose_override.is_some();
                let dose_unit = info.unit_of("dose").unwrap_or("");
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Dose")
                            .size(tokens.font.small)
                            .color(c.text_muted.color()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if override_on {
                            let mut dose = page.dose_override.unwrap_or(0.0);
                            if ui
                                .add_sized(
                                    [tokens.size.cell_width, tokens.size.row_height],
                                    egui::DragValue::new(&mut dose)
                                        .range(0.0..=1.0e12)
                                        .speed(0.5)
                                        .suffix(format!(" {dose_unit}")),
                                )
                                .changed()
                            {
                                page.dose_override = Some(dose);
                                changed = true;
                            }
                        } else if let Some(d) = from_sheet {
                            ui.label(
                                RichText::new(format!("{} {dose_unit}", fmt::number(d)))
                                    .monospace()
                                    .strong()
                                    .color(c.text.color()),
                            );
                        } else {
                            ui.label(
                                RichText::new("none")
                                    .size(tokens.font.small)
                                    .color(c.warning.color()),
                            );
                        }
                    });
                });
                if !override_on && from_sheet.is_none() {
                    ui.label(
                        RichText::new("Clearance and volumes need a dose.")
                            .size(tokens.font.small)
                            .color(c.warning.color()),
                    );
                }
                if ui.checkbox(&mut override_on, "enter it here").changed() {
                    page.dose_override = override_on.then_some(from_sheet.unwrap_or(1.0));
                    changed = true;
                }
            });

            inspector_section(ui, tokens, "AUC & terminal phase", |ui| {
                options_form(ui, tokens, page, &mut changed);
            });

            if page.options.is_object() {
                inspector_section(ui, tokens, "Quality flags", |ui| {
                    let get = |page: &NcaPage, key: &str| {
                        page.options
                            .pointer(&format!("/quality/{key}"))
                            .and_then(Value::as_f64)
                    };
                    let limits = [
                        ("min_adj_r_squared", "Adj. R² >=", 0.9, 0.0..=1.0, 0.01),
                        ("min_span_ratio", "Span >=", 2.0, 0.0..=20.0, 0.1),
                        (
                            "max_extrapolated_percent",
                            "Extrap. (%) <=",
                            20.0,
                            0.0..=100.0,
                            0.5,
                        ),
                        ("min_points", "Points >=", 3.0, 2.0..=30.0, 1.0),
                    ];
                    for (key, label, when_on, range, speed) in limits {
                        if let Some(new) = compact_threshold(
                            ui,
                            tokens,
                            label,
                            get(page, key),
                            when_on,
                            range,
                            speed,
                        ) {
                            let value = new.map_or(Value::Null, |v| {
                                if key == "min_points" {
                                    json!(v.round() as u64)
                                } else {
                                    json!(v)
                                }
                            });
                            page.set_option(&["quality", key], value);
                            changed = true;
                        }
                    }
                });

                tokens.section_frame().show(ui, |ui| {
                    more_options(ui, tokens, page, &mut changed);
                });
            }
        });

    if changed {
        actions.push(Action::RunNca);
    }
}

/// The main NCA workspace: compact 1-line object header with the `Fit PK model` passerelle,
/// stale/error/unit strips when needed, and a hairline split between tabbed results (left) and the
/// full-height interactive profile plot (right).
#[allow(clippy::too_many_arguments)]
pub fn workspace(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut NcaPage,
    info: &WorksheetInfo,
    table: &Table,
    log_axis: &mut bool,
    actions: &mut Vec<Action>,
) {
    let c = &tokens.colors;
    let label = page
        .view
        .as_ref()
        .map_or_else(|| "New NCA".to_owned(), |v| v.label.clone());

    // Compact 1-line object header
    let mut subject_changed = false;
    let header = tokens.hairline_bar_frame(c.panel).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(label)
                    .size(tokens.font.heading)
                    .strong()
                    .color(c.text.color()),
            );
            if let Some((_, ok)) = page.ok() {
                if let Some(sel) = ok.selected() {
                    let how = if page.manual() { "manual" } else { "auto" };
                    let time_unit = info.unit_of("time").unwrap_or("");
                    let unit_suffix = if time_unit.is_empty() {
                        String::new()
                    } else {
                        format!(" {time_unit}")
                    };
                    ui.label(
                        RichText::new(format!(
                            "{} pts λz ({}-{}{unit_suffix}, {how})",
                            sel.n_points,
                            fmt::number(sel.time_first),
                            fmt::number(sel.time_last),
                        ))
                        .size(tokens.font.small)
                        .color(c.text_muted.color()),
                    );
                }
                let n_flags = ok.flags.len();
                if n_flags == 0 {
                    ui.label(
                        RichText::new("Quality OK")
                            .size(tokens.font.small)
                            .color(c.ok.color()),
                    );
                } else {
                    ui.label(
                        RichText::new(format!(
                            "{n_flags} flag{}",
                            if n_flags == 1 { "" } else { "s" }
                        ))
                        .size(tokens.font.small)
                        .strong()
                        .color(c.warning.color()),
                    );
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(tokens.primary_button("Fit PK model")).clicked() {
                    actions.push(Action::NewFitFromNca);
                }
                let can_export = page.analysis.is_some() && page.ok().is_some();
                if ui
                    .add_enabled(can_export, egui::Button::new("Export CSV…"))
                    .on_hover_text("Export NCA parameters table as CSV")
                    .clicked()
                {
                    actions.push(Action::ExportTable {
                        table: "nca.parameters".to_owned(),
                        analysis: page.analysis,
                        worksheet: None,
                    });
                }
                let subjects: Vec<(&str, &str)> = info
                    .subjects
                    .iter()
                    .map(|s| (s.as_str(), s.as_str()))
                    .collect();
                if !subjects.is_empty()
                    && let Some(chosen) = combo(ui, "subject", &page.subject, &subjects)
                {
                    page.subject = chosen;
                    // A hand-picked terminal phase belongs to one subject.
                    page.set_option(&["lambda_z_selection", "manual"], Value::Null);
                    subject_changed = true;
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
    if subject_changed {
        actions.push(Action::RunNca);
    }

    // Stale banner, error box, or unit warning strip
    let status = page.status();
    let unit_warnings = unit_notes(info);
    if status.is_stale() || page.error.is_some() || !unit_warnings.is_empty() {
        let strip = tokens.strip_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            if let Some(sentence) = status.sentence() {
                tokens
                    .banner_frame(c.stale_background, c.stale)
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(sentence).strong().color(c.stale.color()));
                            if let Some(id) = page.analysis
                                && ui.add(tokens.primary_button("Run again")).clicked()
                            {
                                actions.push(Action::RunAgain(id));
                            }
                        });
                    });
            }
            if let Some(error) = &page.error {
                error_box(ui, tokens, error);
            }
            for line in unit_warnings {
                ui.label(
                    RichText::new(line)
                        .size(tokens.font.small)
                        .color(c.warning.color()),
                );
            }
        });
        let r = strip.response.rect;
        ui.painter().hline(
            r.x_range(),
            r.bottom(),
            egui::Stroke::new(tokens.stroke.thin, c.border.color()),
        );
    }

    // Responsive split: side-by-side on desktop, stacked vertically when narrow
    let avail = ui.available_width();
    if avail >= 600.0 {
        let min_w = tokens.size.results_panel_min_width;
        let max_w = tokens
            .size
            .results_panel_max_width
            .min((avail - 280.0).max(min_w));
        let default_w = tokens
            .size
            .results_panel_width
            .min(avail * 0.44)
            .clamp(min_w, max_w);
        let left = egui::Panel::left("nca-results-pane")
            .default_size(default_w)
            .size_range(min_w..=max_w)
            .resizable(true)
            .frame(tokens.flat_panel_frame(c.panel))
            .show(ui, |ui| {
                results_pane(ui, tokens, page, info, table, actions);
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
                plot_pane(ui, tokens, page, info, log_axis, None, actions);
            });
    } else {
        egui::ScrollArea::vertical()
            .id_salt("nca-narrow-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                plot_pane(ui, tokens, page, info, log_axis, Some(320.0), actions);
                ui.separator();
                results_pane(ui, tokens, page, info, table, actions);
            });
    }
}

/// The unit warnings as sentences: the columns without a unit are named in one line.
pub fn unit_notes(info: &WorksheetInfo) -> Vec<String> {
    let mut missing: Vec<&str> = Vec::new();
    let mut lines = Vec::new();
    for w in &info.unit_warnings {
        if w.code == "missing_unit" {
            let what = ["time", "concentration", "dose"]
                .into_iter()
                .find(|what| w.message.starts_with(&format!("the {what} ")));
            if let Some(what) = what {
                missing.push(what);
                continue;
            }
        }
        lines.push(format!("Check the units: {}", w.message));
    }
    if !missing.is_empty() {
        lines.insert(
            0,
            format!(
                "Units are not set for the {} column{}: give them in the worksheet so that AUC, clearance and volume get their units.",
                missing.join(", "),
                if missing.len() == 1 { "" } else { "s" }
            ),
        );
    }
    lines
}

fn options_form(ui: &mut Ui, tokens: &Tokens, page: &mut NcaPage, changed: &mut bool) {
    let c = &tokens.colors;
    if !page.options.is_object() {
        ui.label(
            RichText::new("Options appear after the first run.")
                .size(tokens.font.small)
                .color(c.text_muted.color()),
        );
        return;
    }
    ui.label(
        RichText::new("AUC method")
            .size(tokens.font.small)
            .color(c.text_muted.color()),
    );
    let current = page
        .option_str("/auc_method")
        .unwrap_or("linear")
        .to_owned();
    let choices = [
        ("linear", "Linear trapezoid"),
        ("lin_up_log_down", "Linear up, log down"),
        ("lin_log", "Linear to Tmax, log after"),
    ];
    let shown = choices
        .iter()
        .find(|(v, _)| *v == current)
        .map_or(current.as_str(), |(_, l)| *l);
    egui::ComboBox::from_id_salt("auc_method")
        .width(ui.available_width() - tokens.spacing.small)
        .selected_text(shown)
        .show_ui(ui, |ui| {
            for (value, label) in choices {
                if ui.selectable_label(value == current, label).clicked() && value != current {
                    page.set_option(&["auc_method"], json!(value));
                    *changed = true;
                }
            }
        });
    ui.add_space(tokens.spacing.small);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Min points (λz)")
                .size(tokens.font.small)
                .color(c.text_muted.color()),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let min_points = page
                .options
                .pointer("/lambda_z/min_points")
                .and_then(Value::as_u64)
                .unwrap_or(3);
            let mut n = min_points as i64;
            if ui
                .add_sized(
                    [tokens.size.short_field_width, tokens.size.row_height],
                    egui::DragValue::new(&mut n).range(2..=30),
                )
                .changed()
            {
                page.set_option(&["lambda_z", "min_points"], json!(n));
                *changed = true;
            }
        });
    });
    let mut allow = page
        .options
        .pointer("/lambda_z/allow_tmax")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if ui.checkbox(&mut allow, "Allow Tmax in λz").changed() {
        page.set_option(&["lambda_z", "allow_tmax"], json!(allow));
        *changed = true;
    }
}

fn more_options(ui: &mut Ui, tokens: &Tokens, page: &mut NcaPage, changed: &mut bool) {
    let c = &tokens.colors;
    egui::CollapsingHeader::new("More options")
        .id_salt("more-options")
        .default_open(false)
        .show(ui, |ui| {
            ui.label(
                RichText::new("Concentration at dose time")
                    .size(tokens.font.small)
                    .color(c.text_muted.color()),
            );
            let current = page.option_str("/start").unwrap_or("c0").to_owned();
            if let Some(v) = combo(
                ui,
                "start",
                &current,
                &[
                    ("c0", "Estimate (C0 IV bolus, 0 else)"),
                    ("zero", "Zero"),
                    ("none", "Leave out"),
                ],
            ) {
                page.set_option(&["start"], json!(v));
                *changed = true;
            }
            ui.add_space(tokens.spacing.small);
            ui.label(
                RichText::new("Negative concentrations")
                    .size(tokens.font.small)
                    .color(c.text_muted.color()),
            );
            let current = page.option_str("/negative").unwrap_or("error").to_owned();
            if let Some(v) = combo(
                ui,
                "negative",
                &current,
                &[
                    ("error", "Stop with an error"),
                    ("allow", "Keep them"),
                    ("set_zero", "Replace by zero"),
                ],
            ) {
                page.set_option(&["negative"], json!(v));
                *changed = true;
            }
            for (key, label) in [
                ("first", "BLQ before first quantified"),
                ("middle", "BLQ between quantified"),
                ("last", "BLQ after last quantified"),
            ] {
                ui.add_space(tokens.spacing.small);
                ui.label(
                    RichText::new(label)
                        .size(tokens.font.small)
                        .color(c.text_muted.color()),
                );
                let path = format!("/blq/position/{key}");
                match page
                    .options
                    .pointer(&path)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                {
                    Some(current) => {
                        if let Some(v) = combo(
                            ui,
                            &format!("blq-{key}"),
                            &current,
                            &[("keep", "Keep as zero"), ("drop", "Leave out")],
                        ) {
                            page.set_option(&["blq", "position", key], json!(v));
                            *changed = true;
                        }
                    }
                    None => {
                        ui.label(
                            RichText::new("set to a value (command options)")
                                .size(tokens.font.small)
                                .color(c.text_muted.color()),
                        );
                    }
                }
            }
            ui.add_space(tokens.spacing.small);
            let mut exclude = page
                .options
                .pointer("/lambda_z_selection/exclude_replaced")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if ui
                .checkbox(&mut exclude, "Exclude replaced values from λz")
                .changed()
            {
                page.set_option(&["lambda_z_selection", "exclude_replaced"], json!(exclude));
                *changed = true;
            }
        });
}

// ---- tabbed results pane -----------------------------------------------------------------

fn results_pane(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut NcaPage,
    info: &WorksheetInfo,
    table: &Table,
    actions: &mut Vec<Action>,
) {
    let n_cands = page.ok().map_or(0, |(_, ok)| ok.lambda_z_candidates.len());
    let cand_label = format!("λz ({n_cands})");
    let tabs = [
        (NcaTab::Summary, "Summary"),
        (NcaTab::All, "All"),
        (NcaTab::Candidates, cand_label.as_str()),
        (NcaTab::Points, "Points"),
        (NcaTab::Data, "Data"),
    ];
    tab_bar(ui, tokens, &mut page.tab, &tabs);

    let active_tab = page.tab;
    egui::ScrollArea::vertical()
        .id_salt("nca-results-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            tokens.panel_frame(tokens.colors.panel).show(ui, |ui| {
                ui.set_width(ui.available_width());
                match active_tab {
                    NcaTab::Summary => tab_summary(ui, tokens, page, info, actions),
                    NcaTab::All => tab_all(ui, tokens, page, info),
                    NcaTab::Candidates => tab_candidates(ui, tokens, page, actions),
                    NcaTab::Points => tab_points(ui, tokens, page),
                    NcaTab::Data => {
                        if info.unit_warnings.iter().all(|w| w.code != "missing_unit") {
                            units_line(ui, tokens, info);
                            ui.add_space(tokens.spacing.small);
                        }
                        crate::sheet::grid(
                            ui,
                            tokens,
                            info,
                            table,
                            Some(&page.subject),
                            20,
                            actions,
                        );
                    }
                }
            });
        });
}

fn require_ok<'a>(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &'a NcaPage,
    reset_manual: &mut bool,
) -> Option<(&'a SubjectResult, &'a NcaOk)> {
    let c = &tokens.colors;
    let Some(view) = &page.view else {
        ui.label("Nothing to show yet.");
        return None;
    };
    let Some(subject) = &view.subject else {
        ui.label("This analysis has no result yet.");
        return None;
    };
    match &subject.outcome {
        Outcome::Ok(ok) => Some((subject, ok)),
        Outcome::Error(message) => {
            error_box(ui, tokens, message);
            if page.manual() {
                ui.label(
                    RichText::new("The terminal phase is chosen by hand; the choice may be what the engine refuses.")
                        .color(c.text_muted.color()),
                );
                if ui.button("Back to automatic selection").clicked() {
                    *reset_manual = true;
                }
            }
            None
        }
        Outcome::Missing => {
            ui.label("No result.");
            None
        }
    }
}

fn tab_summary(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut NcaPage,
    info: &WorksheetInfo,
    actions: &mut Vec<Action>,
) {
    let c = &tokens.colors;
    let stale = page.status().is_stale();
    let mut reset_manual = false;
    let Some((subject, ok)) = require_ok(ui, tokens, page, &mut reset_manual) else {
        if reset_manual {
            page.set_option(&["lambda_z_selection", "manual"], Value::Null);
            actions.push(Action::RunNca);
        }
        return;
    };
    let body_color = if stale {
        c.text_muted.color()
    } else {
        c.text.color()
    };
    let extravascular = page.route == RouteChoice::Extravascular;
    let time_unit = info.unit_of("time");
    let conc_unit = info.unit_of("concentration");
    let flagged: Vec<&str> = ok.flags.iter().map(|f| f.concerns()).collect();

    if ok.selected().is_none() {
        ui.label(
            RichText::new(
                "No terminal phase could be chosen: λz and what depends on it are not calculated.",
            )
            .size(tokens.font.small)
            .color(c.warning.color()),
        );
        ui.add_space(tokens.spacing.small);
    }

    let groups: Vec<(&str, Vec<&str>)> = vec![
        ("Exposure", EXPOSURE_PARAMS.to_vec()),
        ("Terminal phase", TERMINAL_PARAMS.to_vec()),
        (
            "Clearance & Volume",
            CLEARANCE_PARAMS
                .into_iter()
                .chain(if page.route == RouteChoice::IvBolus {
                    ["c0", "vss.iv.obs"].into_iter().collect::<Vec<_>>()
                } else {
                    Vec::new()
                })
                .collect(),
        ),
    ];

    egui::Grid::new("summary-grid")
        .num_columns(3)
        .spacing([tokens.spacing.large, tokens.spacing.small])
        .min_col_width(tokens.size.short_field_width)
        .striped(true)
        .show(ui, |ui| {
            ui.label(
                RichText::new("Parameter")
                    .size(tokens.font.small)
                    .strong()
                    .color(c.text_muted.color()),
            );
            num_cell(ui, "Value", c.text_muted.color(), true);
            ui.label(
                RichText::new("Unit")
                    .size(tokens.font.small)
                    .strong()
                    .color(c.text_muted.color()),
            );
            ui.end_row();

            for (group_title, params) in groups {
                ui.label(
                    RichText::new(group_title)
                        .size(tokens.font.small)
                        .strong()
                        .color(c.text_muted.color()),
                );
                ui.label("");
                ui.label("");
                ui.end_row();

                for name in params {
                    let Some(value) = ok.get(name) else { continue };
                    let label = fmt::parameter_label(name, extravascular);
                    let flag = flagged.contains(&name);
                    ui.label(RichText::new(label).color(body_color));
                    match (value.value, &value.not_calculated) {
                        (Some(x), _) => {
                            let shown = if name.contains("r.squared") {
                                fmt::fit_quality(x)
                            } else {
                                fmt::number(x)
                            };
                            let val_color = if flag { c.warning.color() } else { body_color };
                            num_cell(ui, shown, val_color, true);
                            let unit = fmt::parameter_unit(
                                name,
                                time_unit,
                                conc_unit,
                                &info.derived_units,
                            );
                            ui.label(
                                RichText::new(unit.unwrap_or_default())
                                    .size(tokens.font.small)
                                    .color(c.text_muted.color()),
                            );
                        }
                        (None, reason) => {
                            let reason = reason.clone().unwrap_or_default();
                            let sentence = subject
                                .not_calculated_messages
                                .get(name)
                                .cloned()
                                .unwrap_or_else(|| fmt::words(&reason));
                            num_cell(ui, "-", c.text_muted.color(), false)
                                .on_hover_text(sentence.clone());
                            ui.label(
                                RichText::new(fmt::words(&reason))
                                    .size(tokens.font.small)
                                    .color(c.text_muted.color()),
                            )
                            .on_hover_text(sentence);
                        }
                    }
                    ui.end_row();
                }
            }
        });

    if !subject.flag_messages.is_empty() {
        ui.add_space(tokens.spacing.medium);
        tokens.banner_frame(c.panel_alt, c.warning).show(ui, |ui| {
            ui.label(
                RichText::new("Check these")
                    .strong()
                    .color(c.warning.color()),
            );
            for m in &subject.flag_messages {
                ui.label(
                    RichText::new(format!("• {}", fmt::with_labels(m)))
                        .size(tokens.font.small)
                        .color(c.text.color()),
                );
            }
        });
    }
}

fn tab_all(ui: &mut Ui, tokens: &Tokens, page: &NcaPage, info: &WorksheetInfo) {
    let c = &tokens.colors;
    let Some(view) = &page.view else {
        ui.label("Nothing to show yet.");
        return;
    };
    let Some(subject) = &view.subject else {
        ui.label("This analysis has no result yet.");
        return;
    };
    let Outcome::Ok(ok) = &subject.outcome else {
        ui.label("No result.");
        return;
    };
    let time_unit = info.unit_of("time");
    let conc_unit = info.unit_of("concentration");
    egui::Grid::new("all-params-grid")
        .striped(true)
        .num_columns(3)
        .spacing([tokens.spacing.large, tokens.spacing.small])
        .show(ui, |ui| {
            ui.label(
                RichText::new("Parameter")
                    .size(tokens.font.small)
                    .strong()
                    .color(c.text_muted.color()),
            );
            num_cell(ui, "Value", c.text_muted.color(), true);
            ui.label(
                RichText::new("Unit")
                    .size(tokens.font.small)
                    .strong()
                    .color(c.text_muted.color()),
            );
            ui.end_row();
            for p in &ok.parameters {
                ui.label(&p.name);
                match (p.value.value, &p.value.not_calculated) {
                    (Some(x), _) => {
                        num_cell(ui, fmt::number(x), c.text.color(), false);
                    }
                    (None, r) => {
                        num_cell(
                            ui,
                            fmt::words(&r.clone().unwrap_or_default()),
                            c.text_muted.color(),
                            false,
                        );
                    }
                }
                ui.label(
                    RichText::new(
                        fmt::parameter_unit(&p.name, time_unit, conc_unit, &info.derived_units)
                            .unwrap_or_default(),
                    )
                    .size(tokens.font.small)
                    .color(c.text_muted.color()),
                );
                ui.end_row();
            }
        });
}

fn tab_candidates(ui: &mut Ui, tokens: &Tokens, page: &mut NcaPage, actions: &mut Vec<Action>) {
    let c = &tokens.colors;
    let Some((_, ok)) = page.ok().map(|(s, o)| (s.clone(), o.clone())) else {
        ui.label(RichText::new("No result yet.").color(c.text_muted.color()));
        return;
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new("Terminal-phase candidates").strong());
        if page.manual() && ui.small_button("Back to automatic").clicked() {
            page.set_option(&["lambda_z_selection", "manual"], Value::Null);
            actions.push(Action::RunNca);
        }
    });
    ui.add_space(tokens.spacing.small);
    candidates_grid(ui, tokens, page, &ok.lambda_z_candidates, actions);
}

fn tab_points(ui: &mut Ui, tokens: &Tokens, page: &NcaPage) {
    let c = &tokens.colors;
    let Some((_, ok)) = page.ok() else {
        ui.label(RichText::new("No result yet.").color(c.text_muted.color()));
        return;
    };
    egui::Grid::new("profile-grid")
        .striped(true)
        .num_columns(3)
        .spacing([tokens.spacing.large, tokens.spacing.small])
        .show(ui, |ui| {
            num_cell(ui, "Time", c.text_muted.color(), true);
            num_cell(ui, "Conc.", c.text_muted.color(), true);
            ui.label(
                RichText::new("Origin")
                    .size(tokens.font.small)
                    .strong()
                    .color(c.text_muted.color()),
            );
            ui.end_row();
            for p in &ok.profile {
                num_cell(ui, fmt::exact(p.time), c.text.color(), false);
                num_cell(ui, fmt::exact(p.conc), c.text.color(), false);
                ui.label(fmt::words(&p.origin));
                ui.end_row();
            }
        });
    if !ok.removed.is_empty() {
        ui.add_space(tokens.spacing.medium);
        ui.label(
            RichText::new(format!("Points left out ({})", ok.removed.len()))
                .strong()
                .color(c.text_muted.color()),
        );
        for r in &ok.removed {
            ui.label(
                RichText::new(format!(
                    "row {} at time {}: {}",
                    r.index + 1,
                    fmt::exact(r.time),
                    fmt::words(&r.reason)
                ))
                .size(tokens.font.small),
            );
        }
    }
}

// ---- the plot ----------------------------------------------------------------------------

fn profile_points(ok: &NcaOk) -> Vec<Pt> {
    ok.profile
        .iter()
        .filter(|p| p.is_sample())
        .map(|p| Pt {
            time: p.time,
            conc: p.conc,
            replaced: p.is_replaced(),
        })
        .collect()
}

/// The plot pane: hairline header bar (`Linear` / `Semi-log` + `Auto λz` when manual), full-height
/// interactive profile plot, and concise footer hint.
pub fn plot_pane(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut NcaPage,
    info: &WorksheetInfo,
    log_axis: &mut bool,
    forced_height: Option<f32>,
    actions: &mut Vec<Action>,
) {
    let c = &tokens.colors;
    let mut reset_auto = false;
    pane_header(ui, tokens, "Concentration over time", |ui| {
        ui.selectable_value(log_axis, true, "Semi-log");
        ui.selectable_value(log_axis, false, "Linear");
        if page.manual() && ui.small_button("Auto λz").clicked() {
            reset_auto = true;
        }
    });
    if reset_auto {
        page.set_option(&["lambda_z_selection", "manual"], Value::Null);
        actions.push(Action::RunNca);
    }

    tokens.plot_body_frame().show(ui, |ui| {
        egui::ScrollArea::vertical()
            .id_salt("nca-plot-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if page.status().is_stale() {
                    ui.label(
                        RichText::new(
                            "Out of date: this plot shows the previous result. Run the analysis again.",
                        )
                        .size(tokens.font.small)
                        .color(c.stale.color()),
                    );
                }
                let Some((_, ok)) = page.ok().map(|(s, o)| (s.clone(), o.clone())) else {
                    ui.add_space(tokens.spacing.large);
                    let text = match page
                        .view
                        .as_ref()
                        .and_then(|v| v.subject.as_ref())
                        .map(|s| &s.outcome)
                    {
                        Some(Outcome::Error(message)) => {
                            format!(
                                "The analysis could not run, so there is no profile to draw: {message}"
                            )
                        }
                        _ => "The profile appears here once the analysis has run.".to_owned(),
                    };
                    ui.label(RichText::new(text).color(c.text_muted.color()));
                    return;
                };
                let points = profile_points(&ok);
                let used = page.used_times();
                let labels = (
                    format!("Time ({})", info.unit_of("time").unwrap_or("time units")),
                    format!(
                        "Concentration ({})",
                        info.unit_of("concentration")
                            .unwrap_or("concentration units")
                    ),
                );
                if *log_axis && !plot::log_note(ui, tokens, "profile", &points, log_axis) {
                    return;
                }
                let log = *log_axis;
                let as_pairs = |keep: &dyn Fn(&Pt) -> bool| -> Vec<[f64; 2]> {
                    points
                        .iter()
                        .filter(|p| keep(p))
                        .map(|p| [p.time, p.conc])
                        .collect()
                };
                let point_sets = vec![
                    PointSet::new(
                        "Observed",
                        as_pairs(&|p| !p.replaced && !used.contains(&p.time)),
                        Tone::Observed,
                        Dot::Small,
                    ),
                    PointSet::new(
                        "Replaced value",
                        as_pairs(&|p| p.replaced),
                        Tone::Replaced,
                        Dot::Medium,
                    )
                    .shaped(egui_plot::MarkerShape::Diamond),
                    PointSet::new(
                        "Used for λz",
                        as_pairs(&|p| used.contains(&p.time)),
                        Tone::Selected,
                        Dot::Large,
                    ),
                ];
                let mut line_sets = vec![LineSet::new(
                    "Profile",
                    as_pairs(&|_| true),
                    Tone::Other,
                    Weight::Medium,
                )];
                // The terminal-phase line: the engine's intercept and λz, drawn from the first
                // point of the phase to the last time (a rendering of two engine values).
                if let Some(sel) = ok.selected() {
                    let tlast = points.iter().map(|p| p.time).fold(0.0_f64, f64::max);
                    let span = (tlast - sel.time_first).max(f64::MIN_POSITIVE);
                    let steps = 60;
                    let curve: Vec<[f64; 2]> = (0..=steps)
                        .map(|i| {
                            let t = sel.time_first + span * f64::from(i) / f64::from(steps);
                            [t, (sel.intercept - sel.lambda_z * t).exp()]
                        })
                        .collect();
                    line_sets.push(LineSet::new("λz fit", curve, Tone::Fit, Weight::Thick));
                }
                let nca_id = egui::Id::unique("nca-main-plot-h");
                let default_h =
                    crate::widgets::balanced_plot_height(ui, tokens, tokens.size.plot_min_height);
                let height = forced_height.unwrap_or_else(|| {
                    crate::widgets::resizable_plot_height(
                        ui,
                        nca_id,
                        tokens,
                        tokens.size.plot_min_height,
                        default_h,
                    )
                });
                let clicked = plot::profile(
                    ui,
                    tokens,
                    "profile-plot",
                    labels,
                    &point_sets,
                    &line_sets,
                    log,
                    &[0, 1, 2],
                    height,
                );
                let clicked_time = clicked.map(|c| c.point[0]);
                if forced_height.is_none() {
                    crate::widgets::plot_resize_handle(
                        ui,
                        tokens,
                        nca_id,
                        height,
                        tokens.size.plot_min_height,
                    );
                }
                ui.add_space(tokens.spacing.small);
                ui.label(
                    RichText::new("Click a point to add it to the terminal phase or take it out.")
                        .size(tokens.font.small)
                        .color(c.text_muted.color()),
                );
                if let Some(t) = clicked_time {
                    match page.toggle_point(t) {
                        Ok(()) => actions.push(Action::RunNca),
                        Err(message) => actions.push(Action::Notice(message)),
                    }
                }
            });
    });
}

fn candidates_grid(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut NcaPage,
    list: &[Candidate],
    actions: &mut Vec<Action>,
) {
    let c = &tokens.colors;
    if list.is_empty() {
        ui.label(
            RichText::new("No candidate: too few points after Tmax.").color(c.text_muted.color()),
        );
        return;
    }
    egui::Grid::new("candidates-grid")
        .striped(true)
        .num_columns(6)
        .spacing([tokens.spacing.medium, tokens.spacing.small])
        .show(ui, |ui| {
            for h in ["Pts", "From", "To", "λz", "Adj. R²"] {
                num_cell(ui, h, c.text_muted.color(), true);
            }
            ui.label("");
            ui.end_row();
            for cand in list {
                let text = |s: String| {
                    let color = if cand.selected {
                        c.accent.color()
                    } else if !cand.valid {
                        c.text_muted.color()
                    } else {
                        c.text.color()
                    };
                    (s, color, cand.selected)
                };
                let mut row_clicked = false;
                let (s, col, strong) = text(cand.n_points.to_string());
                row_clicked |= ui
                    .selectable_label(cand.selected, RichText::new(s).monospace().color(col))
                    .clicked();
                let (s, col, _) = text(fmt::number(cand.time_first));
                row_clicked |= num_cell(ui, s, col, strong).clicked();
                let (s, col, _) = text(fmt::number(cand.time_last));
                row_clicked |= num_cell(ui, s, col, strong).clicked();
                let (s, col, _) = text(fmt::number(cand.lambda_z));
                row_clicked |= num_cell(ui, s, col, strong).clicked();
                let (s, col, _) = text(
                    cand.adj_r_squared
                        .map_or_else(|| "-".to_owned(), fmt::fit_quality),
                );
                row_clicked |= num_cell(ui, s, col, strong).clicked();
                ui.label(
                    RichText::new(if cand.selected {
                        "selected"
                    } else if cand.valid {
                        ""
                    } else {
                        "rising"
                    })
                    .size(tokens.font.small)
                    .color(if cand.selected {
                        c.accent.color()
                    } else {
                        c.text_muted.color()
                    }),
                );
                ui.end_row();
                if row_clicked && !cand.selected {
                    page.set_option(
                        &["lambda_z_selection", "manual"],
                        json!({ "range": { "start": cand.time_first, "end": cand.time_last } }),
                    );
                    actions.push(Action::RunNca);
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_builds_the_parameters_of_nca_run() {
        let mut page = NcaPage::new(3, "A".to_owned());
        let p = page.params();
        assert_eq!(p["worksheet"], 3);
        assert_eq!(p["subject"], "A");
        assert_eq!(p["route"], "extravascular");
        assert!(p.get("analysis").is_none() && p.get("options").is_none());
        page.analysis = Some(7);
        page.route = RouteChoice::IvInfusion;
        page.infusion_duration = 2.5;
        page.dose_override = Some(50.0);
        page.set_option(&["lambda_z", "min_points"], json!(4));
        page.set_option(
            &["lambda_z_selection", "manual"],
            json!({ "times": [4.0, 6.0] }),
        );
        let p = page.params();
        assert_eq!(p["analysis"], 7);
        assert_eq!(p["route"]["iv_infusion"]["duration"], 2.5);
        assert_eq!(p["dose"], 50.0);
        assert_eq!(p["options"]["lambda_z"]["min_points"], 4);
        assert_eq!(page.used_times(), [4.0, 6.0]);
        assert!(page.manual());
        page.set_option(&["lambda_z_selection", "manual"], Value::Null);
        assert!(!page.manual());
    }

    #[test]
    fn the_state_of_the_page_round_trips_as_data() {
        let mut page = NcaPage::new(1, "2".to_owned());
        page.route = RouteChoice::IvBolus;
        page.set_option(&["auc_method"], json!("linear"));
        let text = serde_json::to_string(&page).unwrap();
        let back: NcaPage = serde_json::from_str(&text).unwrap();
        assert_eq!(back, page);
    }

    #[test]
    fn a_stored_analysis_gives_back_its_page() {
        let view = json!({
            "id": 5, "label": "NCA", "kind": "nca", "status": { "state": "fresh" },
            "spec": { "kind": "nca", "worksheet": 2, "subject": "7",
                      "route": { "iv_infusion": { "duration": 0.5 } }, "dose": null,
                      "options": { "auc_method": "linear" } },
            "result": null,
        });
        let page = NcaPage::from_view(&view).unwrap();
        assert_eq!(
            (page.analysis, page.worksheet, page.subject.as_str()),
            (Some(5), 2, "7")
        );
        assert_eq!(page.route, RouteChoice::IvInfusion);
        assert_eq!(page.infusion_duration, 0.5);
        assert_eq!(page.dose_override, None);
        assert_eq!(page.option_str("/auc_method"), Some("linear"));
        assert!(NcaPage::from_view(&json!({ "kind": "fit" })).is_none());
    }
}
