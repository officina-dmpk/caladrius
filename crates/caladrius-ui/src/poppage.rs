//! The population-fit page in Style 4 flat hairline layout: a collapsible right `SETTINGS`
//! inspector (worksheet, model, random effects, error model, method, optional starting values),
//! a resizable left results pane (status line, quick section links, estimates, optional second
//! look in R), and a right plot pane (`Goodness of fit` / `Individual fits` with user-resizable
//! plots). Every number is a field of the engine's answer (or of the R outputs of the second
//! look), formatted by `fmt`; this file only lays them out.

use egui::{RichText, Ui};

use crate::app::Action;
use crate::fmt;
use crate::model::{AnalysisEntry, WorksheetEntry, WorksheetInfo};
use crate::modelinfo::{self, ParameterSet};
use crate::modelpick;
use crate::pop::{self, Estimate, PopPage, PopPlotTab, PopRun, SecondLook, Section, Summary};
use crate::popplots;
use crate::theme::Tokens;
use crate::widgets::{
    combo, error_box, inspector_section, mono_cell, num_cell, pane_header, stale_banner,
};

/// What the page reads from the project besides its own state.
pub struct Context<'a> {
    /// The analysis in the project tree, once run: its name and whether it is up to date.
    pub entry: Option<&'a AnalysisEntry>,
    /// The worksheet of the page (units, subjects), when it is loaded.
    pub info: Option<&'a WorksheetInfo>,
    pub worksheets: &'a [WorksheetEntry],
}

/// The collapsible right `SETTINGS` inspector for a population fit.
pub fn inspector(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut PopPage,
    cx: Context,
    actions: &mut Vec<Action>,
) {
    let c = &tokens.colors;
    let muted = c.text_muted.color();
    let extravascular = page.model_info().is_some_and(|m| m.input.extravascular());

    let bar = tokens.hairline_bar_frame(c.panel_alt).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("SETTINGS")
                    .size(tokens.font.small)
                    .strong()
                    .color(muted),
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

    egui::ScrollArea::vertical()
        .id_salt("pop-inspector-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            inspector_section(ui, tokens, "Model & data", |ui| {
                ui.label(RichText::new("Worksheet").size(tokens.font.small).color(muted));
                let ids: Vec<(String, String)> = cx
                    .worksheets
                    .iter()
                    .map(|w| (w.id.to_string(), w.name.clone()))
                    .collect();
                let choices: Vec<(&str, &str)> = ids
                    .iter()
                    .map(|(id, name)| (id.as_str(), name.as_str()))
                    .collect();
                if let Some(id) = combo(ui, "pop-worksheet", &page.worksheet.to_string(), &choices)
                    .and_then(|id| id.parse::<u64>().ok())
                {
                    page.worksheet = id;
                    actions.push(Action::PopChanged);
                }
                if let Some(w) = cx.worksheets.iter().find(|w| w.id == page.worksheet) {
                    let n = w.subjects.len();
                    ui.label(
                        RichText::new(format!(
                            "{n} subject{}, {} rows",
                            if n == 1 { "" } else { "s" },
                            w.rows
                        ))
                        .size(tokens.font.small)
                        .color(muted),
                    );
                    if n < 2 {
                        ui.label(
                            RichText::new(
                                "a population fit needs several subjects (a subject column)",
                            )
                            .size(tokens.font.small)
                            .color(c.warning.color()),
                        );
                    }
                }

                ui.add_space(tokens.spacing.small);
                ui.label(RichText::new("Model").size(tokens.font.small).color(muted));
                let labels: Vec<(&str, String)> =
                    pop::models().map(|m| (m.id, pop::model_label(m))).collect();
                let choices: Vec<(&str, &str)> =
                    labels.iter().map(|(id, l)| (*id, l.as_str())).collect();
                if let Some(id) = combo(ui, "pop-model", &page.model, &choices) {
                    page.set_model(&id);
                }
                ui.label(
                    RichText::new(&page.model)
                        .size(tokens.font.small)
                        .monospace()
                        .color(muted),
                );

                if page.takes_duration() {
                    ui.add_space(tokens.spacing.small);
                    ui.label(
                        RichText::new("Infusion duration")
                            .size(tokens.font.small)
                            .color(muted),
                    );
                    let given = page.estimates_duration() || page.file_durations.complete();
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut page.duration)
                                .hint_text(if given { "auto" } else { "required" })
                                .desired_width(tokens.size.short_field_width),
                        );
                        let unit = modelpick::unit_of("time", cx.info);
                        if !unit.is_empty() {
                            ui.label(RichText::new(unit).size(tokens.font.small).color(muted));
                        }
                    });
                    let file = &page.file_durations;
                    let typed = !page.duration.trim().is_empty();
                    if page.estimates_duration() {
                        ui.label(
                            RichText::new("empty: estimated, as in the stored analysis")
                                .size(tokens.font.small)
                                .color(muted),
                        );
                    } else if !typed && file.complete() {
                        ui.label(
                            RichText::new(format!(
                                "empty: each subject's own, from its dose row ({})",
                                file.text()
                            ))
                            .size(tokens.font.small)
                            .color(muted),
                        );
                    } else {
                        ui.label(
                            RichText::new("held for every subject")
                                .size(tokens.font.small)
                                .color(muted),
                        );
                        if typed && file.given > 0 {
                            ui.label(
                                RichText::new(format!(
                                    "replaces the durations of the dose rows ({})",
                                    file.text()
                                ))
                                .size(tokens.font.small)
                                .color(c.warning.color()),
                            );
                        }
                    }
                }

                ui.add_space(tokens.spacing.small);
                ui.label(
                    RichText::new("Random effects")
                        .size(tokens.font.small)
                        .color(muted),
                );
                ui.horizontal_wrapped(|ui| {
                    for name in page.parameters() {
                        let label = modelinfo::parameter_label(name, extravascular);
                        let mut on = page.random_effects.iter().any(|r| r == name);
                        if !pop::takes_random_effect(name) {
                            let why = if name == "tlag" {
                                "No random effect on the lag time in this version: it is a shared typical value"
                            } else {
                                "No random effect on the duration of the zero-order input in this version: it is a shared typical value"
                            };
                            if ui
                                .add_enabled(on, egui::Checkbox::new(&mut on, label))
                                .on_disabled_hover_text(why)
                                .on_hover_text(why)
                                .changed()
                            {
                                page.set_random_effect(name, on);
                            }
                            continue;
                        }
                        if ui
                            .checkbox(&mut on, label)
                            .on_hover_text(modelinfo::parameter_meaning(name))
                            .changed()
                        {
                            page.set_random_effect(name, on);
                        }
                    }
                });
                let shape = if page.kept.get("omega_shape").and_then(|s| s.as_str()) == Some("block")
                {
                    "log-normal, block Ω (as stored)"
                } else {
                    "log-normal, diagonal Ω"
                };
                ui.label(RichText::new(shape).size(tokens.font.small).color(muted));
            });

            inspector_section(ui, tokens, "Estimation", |ui| {
                ui.label(
                    RichText::new("Error model")
                        .size(tokens.font.small)
                        .color(muted),
                );
                if let Some(id) =
                    combo(ui, "pop-error-model", &page.error_model, &pop::ERROR_MODELS)
                {
                    page.set_error_model(&id);
                }
                ui.label(
                    RichText::new(pop::error_formula(&page.error_model))
                        .size(tokens.font.small)
                        .color(muted),
                );

                ui.add_space(tokens.spacing.small);
                ui.label(RichText::new("Method").size(tokens.font.small).color(muted));
                ui.horizontal_wrapped(|ui| {
                    for (id, label) in pop::METHODS {
                        let hover = match id {
                            "foce_i" => "First-order conditional estimation with interaction",
                            "foce" => "First-order conditional estimation, without interaction",
                            _ => "First order: the random effects at 0",
                        };
                        ui.selectable_value(&mut page.method, id.to_owned(), label)
                            .on_hover_text(hover);
                    }
                });

                ui.add_space(tokens.spacing.small);
                ui.label(
                    RichText::new("Starting values")
                        .size(tokens.font.small)
                        .color(muted),
                );
                egui::Grid::new("pop-initial-grid")
                    .num_columns(3)
                    .spacing([tokens.spacing.medium, tokens.spacing.small])
                    .show(ui, |ui| {
                        for name in page.parameters() {
                            ui.label(modelinfo::parameter_label(name, extravascular));
                            let text = page.initial.entry(name.to_owned()).or_default();
                            ui.add(
                                egui::TextEdit::singleline(text)
                                    .hint_text("auto")
                                    .desired_width(tokens.size.short_field_width),
                            );
                            let unit = modelpick::unit_of(name, cx.info);
                            ui.label(RichText::new(unit).size(tokens.font.small).color(muted));
                            ui.end_row();
                        }
                    });
                ui.label(
                    RichText::new("optional; empty: the engine's two-stage start")
                        .size(tokens.font.small)
                        .color(muted),
                );

                // Unused fields stay empty in the state, not in the request.
                page.initial.retain(|_, t| !t.is_empty());
                let missing = page.missing_values();
                if !missing.is_empty() {
                    let names: Vec<String> = missing
                        .iter()
                        .map(|n| modelinfo::parameter_label(n, extravascular))
                        .collect();
                    ui.add_space(tokens.spacing.small);
                    ui.label(
                        RichText::new(format!(
                            "Give a starting value for {}: without a random effect, the two-stage start does not compute it.",
                            names.join(" and ")
                        ))
                        .size(tokens.font.small)
                        .color(c.warning.color()),
                    );
                }
                if let (true, Err(message)) = (page.duration_missing(), page.duration_value())
                    && page.error.as_ref() != Some(&message)
                {
                    ui.add_space(tokens.spacing.small);
                    ui.label(
                        RichText::new(message)
                            .size(tokens.font.small)
                            .color(c.warning.color()),
                    );
                }
                if let Some(kept) = page.kept_summary() {
                    ui.add_space(tokens.spacing.small);
                    ui.label(
                        RichText::new(format!(
                            "Also sent as stored, set outside this page: {kept}."
                        ))
                        .size(tokens.font.small)
                        .color(muted),
                    );
                }
                let subjects = cx
                    .worksheets
                    .iter()
                    .find(|w| w.id == page.worksheet)
                    .map_or(0, |w| w.subjects.len());
                ui.add_space(tokens.spacing.small);
                ui.label(
                    RichText::new(format!(
                        "Fits the {subjects} subjects together, in one call to pop.fit."
                    ))
                    .size(tokens.font.small)
                    .color(muted),
                );
            });
        });
}

/// The main Style 4 population-fit workspace: 1-line hairline header, optional stale/error strip,
/// resizable left results pane, and right plot pane (`Goodness of fit` / `Individual fits`).
pub fn workspace(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut PopPage,
    cx: Context,
    log_axis: &mut bool,
    actions: &mut Vec<Action>,
) {
    let c = &tokens.colors;
    let title = cx
        .entry
        .map_or_else(|| "New population fit".to_owned(), |e| e.label.clone());
    let header = tokens.hairline_bar_frame(c.panel).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(title)
                    .size(tokens.font.heading)
                    .strong()
                    .color(c.text.color()),
            );
            validation_tag(ui, tokens);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let text = if page.run.is_some() {
                    "Run again"
                } else {
                    "Run the population fit"
                };
                if ui.add(tokens.primary_button(text)).clicked() {
                    actions.push(Action::RunPopFit);
                }
            });
        });
    });
    let hr = header.response.rect;
    ui.painter().hline(
        hr.x_range(),
        hr.bottom(),
        egui::Stroke::new(tokens.stroke.thin, c.border.color()),
    );

    let status = cx.entry.map(|e| e.status.clone()).unwrap_or_default();
    if status.is_stale() || page.error.is_some() {
        let strip = tokens.strip_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            stale_banner(ui, tokens, &status, page.analysis, actions);
            if let Some(error) = &page.error {
                error_box(ui, tokens, error);
            }
        });
        let sr = strip.response.rect;
        ui.painter().hline(
            sr.x_range(),
            sr.bottom(),
            egui::Stroke::new(tokens.stroke.thin, c.border.color()),
        );
    }

    // Map jumps to plot tabs immediately so links and snapshots switch to the requested view.
    match page.jump {
        Some(Section::Goodness) => {
            page.plot_tab = PopPlotTab::Goodness;
            page.jump = None;
        }
        Some(Section::Individual) => {
            page.plot_tab = PopPlotTab::Individual;
            page.jump = None;
        }
        _ => {}
    }

    let avail = ui.available_width();
    let wide = avail >= tokens.size.plot_panel_min_width + tokens.size.results_panel_min_width;
    if wide {
        let min_w = tokens.size.results_panel_min_width;
        let max_w = tokens
            .size
            .sheet_data_max_width
            .min((avail - tokens.size.plot_panel_min_width).max(min_w));
        let default_w = tokens.size.pop_results_width.clamp(min_w, max_w);
        let left = egui::Panel::left("pop-results-pane")
            .default_size(default_w)
            .size_range(min_w..=max_w)
            .resizable(true)
            .frame(tokens.flat_panel_frame(c.panel))
            .show(ui, |ui| {
                results_pane(ui, tokens, page, cx.info);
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
                plots_pane(ui, tokens, page, cx.info, log_axis);
            });
    } else {
        egui::ScrollArea::vertical()
            .id_salt("pop-narrow-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                results_pane(ui, tokens, page, cx.info);
                ui.add_space(tokens.spacing.medium);
                plots_pane(ui, tokens, page, cx.info, log_axis);
            });
    }
}

/// The small tag beside the title.
fn validation_tag(ui: &mut Ui, tokens: &Tokens) {
    let c = &tokens.colors;
    tokens
        .tag_frame()
        .show(ui, |ui| {
            ui.label(
                RichText::new("in validation")
                    .small()
                    .color(c.text_muted.color()),
            );
        })
        .response
        .on_hover_text(
            "The population fit is new in this version: its validation against the reference tools is in progress.",
        );
}

fn results_pane(ui: &mut Ui, tokens: &Tokens, page: &mut PopPage, info: Option<&WorksheetInfo>) {
    let c = &tokens.colors;
    pane_header(ui, tokens, "Results", |_| {});
    tokens.panel_frame(c.panel).show(ui, |ui| {
        egui::ScrollArea::vertical()
            .id_salt("pop-results-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let PopPage {
                    run,
                    jump,
                    plot_tab,
                    ..
                } = page;
                match run {
                    Some(run) => results(ui, tokens, run, jump, plot_tab, info),
                    None => {
                        if let Some(model) = modelinfo::by_id(&page.model) {
                            let choice = modelpick::Choice {
                                compartments: model.compartments,
                                input: model.input,
                                lag: model.lag,
                                set: ParameterSet::Clearance,
                            };
                            modelpick::diagram_and_equation(ui, tokens, &choice);
                            ui.add_space(tokens.spacing.medium);
                        }
                        ui.label(
                            RichText::new("The estimates, the goodness of fit and the individual fits appear here once the model has been fitted.")
                                .color(c.text_muted.color()),
                        );
                    }
                }
            });
    });
}

fn plots_pane(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut PopPage,
    info: Option<&WorksheetInfo>,
    log_axis: &mut bool,
) {
    let c = &tokens.colors;
    let title = match page.plot_tab {
        PopPlotTab::Goodness => "Goodness of fit",
        PopPlotTab::Individual => "Individual fits",
    };
    pane_header(ui, tokens, title, |ui| {
        ui.selectable_value(
            &mut page.plot_tab,
            PopPlotTab::Individual,
            "Individual fits",
        );
        ui.selectable_value(&mut page.plot_tab, PopPlotTab::Goodness, "Goodness of fit");
        if page.plot_tab == PopPlotTab::Individual {
            ui.separator();
            ui.selectable_value(log_axis, true, "Semi-log");
            ui.selectable_value(log_axis, false, "Linear");
        }
    });
    tokens.plot_body_frame().show(ui, |ui| {
        let inner_w = ui.available_width();
        let content_w = (inner_w - tokens.spacing.medium).max(tokens.size.subject_plot_min_width);
        egui::ScrollArea::vertical()
            .id_salt("pop-plot-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(content_w);
                ui.set_width(content_w);
                let Some(run) = &page.run else {
                    ui.add_space(tokens.spacing.large);
                    ui.label(
                        RichText::new("Diagnostic plots appear once the model has been fitted.")
                            .color(c.text_muted.color()),
                    );
                    return;
                };
                let subjects = pop::subjects(&run.answer);
                match page.plot_tab {
                    PopPlotTab::Goodness => popplots::goodness(ui, tokens, &subjects, info),
                    PopPlotTab::Individual => {
                        popplots::individual(ui, tokens, &subjects, info, *log_axis)
                    }
                }
            });
    });
}

// ---- results -----------------------------------------------------------------------------------

/// A section heading the links can scroll to.
fn heading(ui: &mut Ui, tokens: &Tokens, title: &str, me: Section, jump: &mut Option<Section>) {
    ui.add_space(tokens.spacing.medium);
    let response = ui.label(
        RichText::new(title)
            .size(tokens.font.heading)
            .color(tokens.colors.text.color()),
    );
    scroll_if(ui, &response, me, jump);
    ui.separator();
}

fn scroll_if(ui: &Ui, response: &egui::Response, me: Section, jump: &mut Option<Section>) {
    if *jump == Some(me) {
        ui.scroll_to_rect(response.rect, Some(egui::Align::TOP));
        *jump = None;
    }
}

/// `-` for a value the engine did not give (null: not calculated, fixed, or after FO).
fn show(x: Option<f64>) -> String {
    x.map_or_else(|| "-".to_owned(), fmt::number)
}

/// The wall time of the call: milliseconds under a second.
fn wall(seconds: f64) -> String {
    if seconds < 1.0 {
        format!("{} ms", (seconds * 1000.0).round())
    } else {
        format!("{} s", fmt::number((seconds * 100.0).round() / 100.0))
    }
}

fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn results(
    ui: &mut Ui,
    tokens: &Tokens,
    run: &PopRun,
    jump: &mut Option<Section>,
    plot_tab: &mut PopPlotTab,
    info: Option<&WorksheetInfo>,
) {
    let c = &tokens.colors;
    let model = modelinfo::by_id(run.model());
    let order = model.map(pop::structural).unwrap_or_default();
    let extravascular = model.is_some_and(|m| m.input.extravascular());
    let s = pop::summary(&run.answer, &order);
    status_line(ui, tokens, run, &s);
    // Links to the parts below (and plot tabs on the right).
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = tokens.spacing.large;
        let mut parts = vec![(Section::Estimates, "Estimates")];
        if run.second_look.is_some() {
            parts.push((Section::SecondLook, "Second look in R"));
        }
        parts.push((Section::Goodness, "Goodness of fit"));
        parts.push((Section::Individual, "Individual fits"));
        for (section, text) in parts {
            if ui
                .link(RichText::new(text).small().color(c.accent.color()))
                .clicked()
            {
                match section {
                    Section::Goodness => *plot_tab = PopPlotTab::Goodness,
                    Section::Individual => *plot_tab = PopPlotTab::Individual,
                    _ => *jump = Some(section),
                }
            }
        }
    });
    for (subject, message) in &s.refused {
        ui.label(
            RichText::new(format!("Subject {subject} left out: {message}"))
                .color(c.warning.color()),
        );
    }
    for note in &s.notes {
        ui.label(RichText::new(note).small().color(c.text_muted.color()));
    }
    if let Some(case) = &run.other_data_case {
        ui.label(
            RichText::new(format!(
                "No second look in R exists for this data: R was run with this model, error model and random effects on the data of reference case {case} only."
            ))
            .small()
            .color(c.text_muted.color()),
        );
    }

    heading(ui, tokens, "Estimates", Section::Estimates, jump);
    estimates(ui, tokens, &s, info, extravascular);

    if let Some(look) = &run.second_look {
        heading(ui, tokens, "Second look in R", Section::SecondLook, jump);
        second_look(ui, tokens, &s, look, extravascular);
    }
}

fn status_line(ui: &mut Ui, tokens: &Tokens, run: &PopRun, s: &Summary) {
    let c = &tokens.colors;
    let muted = c.text_muted.color();
    let converged = s.status == "converged";
    let (headline, color) = if converged {
        ("Converged".to_owned(), c.ok.color())
    } else {
        (sentence_case(&fmt::words(&s.status)), c.warning.color())
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(headline).strong().color(color));
        let count = |n: Option<u64>, one: &str, many: &str| {
            n.map(|n| format!("{n} {}", if n == 1 { one } else { many }))
        };
        let parts: Vec<String> = [
            Some(pop::method_label(&s.method).to_owned()),
            count(s.n_subjects, "subject", "subjects"),
            count(s.n_observations, "observation", "observations"),
            count(s.iterations, "iteration", "iterations"),
        ]
        .into_iter()
        .flatten()
        .collect();
        ui.label(RichText::new(parts.join("  ·  ")).color(muted));
        if let Some(seconds) = run.wall_seconds {
            ui.label(RichText::new(format!("·  {}", wall(seconds))).color(muted))
                .on_hover_text("How long the call took, measured by this window. It is not part of the analysis, whose seal covers the answer only.");
        }
        if let Some((short, stamp)) = &run.seal {
            ui.label(
                RichText::new(format!("seal {short}"))
                    .small()
                    .monospace()
                    .color(muted),
            )
            .on_hover_text(stamp);
        }
    });
}

/// The label of a parameter with its unit.
fn parameter(name: &str, info: Option<&WorksheetInfo>, extravascular: bool) -> String {
    let label = modelinfo::parameter_label(name, extravascular);
    let unit = modelpick::unit_of(name, info);
    if unit.is_empty() {
        label
    } else {
        format!("{label} ({unit})")
    }
}

/// The label of an error parameter.
fn residual_label(e: &Estimate, info: Option<&WorksheetInfo>) -> String {
    match e.name.as_str() {
        "a" => match info.and_then(|i| i.unit_of("concentration")) {
            Some(unit) => format!("a, additive ({unit})"),
            None => "a, additive".to_owned(),
        },
        "b" => "b, proportional".to_owned(),
        other => other.to_owned(),
    }
}

fn estimates(
    ui: &mut Ui,
    tokens: &Tokens,
    s: &Summary,
    info: Option<&WorksheetInfo>,
    extravascular: bool,
) {
    let c = &tokens.colors;
    let body = c.text.color();

    ui.label(RichText::new("Typical values").strong());
    egui::Grid::new("pop-typical")
        .num_columns(3)
        .spacing([tokens.spacing.large, tokens.spacing.small])
        .striped(true)
        .show(ui, |ui| {
            ui.label(
                RichText::new("Parameter")
                    .small()
                    .color(c.text_muted.color()),
            );
            num_cell(ui, "Estimate", c.text_muted.color(), true);
            num_cell(ui, "SE", c.text_muted.color(), true);
            ui.end_row();
            for e in &s.typical {
                ui.label(parameter(&e.name, info, extravascular));
                num_cell(ui, show(e.value), body, true);
                num_cell(ui, show(e.se), body, false);
                ui.end_row();
            }
        });

    ui.add_space(tokens.spacing.medium);
    ui.label(RichText::new("Between-subject variability").strong());
    egui::ScrollArea::horizontal()
        .id_salt("pop-variability-scroll")
        .show(ui, |ui| {
            egui::Grid::new("pop-variability")
                .num_columns(6)
                .spacing([tokens.spacing.medium, tokens.spacing.small])
                .striped(true)
                .show(ui, |ui| {
                    for h in ["Random effect", "ω²", "SE", "ω (SD)", "SE", "η-shrinkage"] {
                        ui.add(
                            egui::Label::new(
                                RichText::new(h)
                                    .size(tokens.font.small)
                                    .strong()
                                    .color(c.text_muted.color()),
                            )
                            .extend(),
                        );
                    }
                    ui.end_row();
                    for v in &s.variability {
                        ui.add(
                            egui::Label::new(
                                RichText::new(modelinfo::parameter_label(&v.name, extravascular))
                                    .size(tokens.font.small),
                            )
                            .extend(),
                        );
                        mono_cell(ui, tokens, show(v.variance), body, true);
                        mono_cell(ui, tokens, show(v.variance_se), body, false);
                        mono_cell(ui, tokens, show(v.sd), body, false);
                        mono_cell(ui, tokens, show(v.sd_se), body, false);
                        mono_cell(ui, tokens, show(v.shrinkage), body, false);
                        ui.end_row();
                    }
                });
        });

    ui.add_space(tokens.spacing.medium);
    ui.label(RichText::new("Residual error").strong());
    egui::ScrollArea::horizontal()
        .id_salt("pop-residual-scroll")
        .show(ui, |ui| {
            egui::Grid::new("pop-residual")
                .num_columns(4)
                .spacing([tokens.spacing.medium, tokens.spacing.small])
                .striped(true)
                .show(ui, |ui| {
                    for h in ["Parameter", "Estimate", "SE", "ε-shrinkage"] {
                        ui.add(
                            egui::Label::new(
                                RichText::new(h)
                                    .size(tokens.font.small)
                                    .strong()
                                    .color(c.text_muted.color()),
                            )
                            .extend(),
                        );
                    }
                    ui.end_row();
                    for (i, e) in s.residual.iter().enumerate() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(residual_label(e, info)).size(tokens.font.small),
                            )
                            .extend(),
                        );
                        mono_cell(ui, tokens, show(e.value), body, true);
                        mono_cell(ui, tokens, show(e.se), body, false);
                        let eps = if i == 0 {
                            show(s.eps_shrinkage)
                        } else {
                            String::new()
                        };
                        mono_cell(ui, tokens, eps, body, false);
                        ui.end_row();
                    }
                });
        });

    ui.add_space(tokens.spacing.medium);
    let convention = if s.ofv_convention == "no_2pi" {
        "−2 log-likelihood without the constant N·ln(2π)"
    } else {
        "−2 log-likelihood, the constant N·ln(2π) included"
    };
    ui.label(RichText::new("Objective").strong());
    egui::Grid::new("pop-objective")
        .num_columns(2)
        .spacing([tokens.spacing.large, tokens.spacing.small])
        .striped(true)
        .show(ui, |ui| {
            ui.label("");
            num_cell(ui, "Value", c.text_muted.color(), true);
            ui.end_row();
            ui.label("OFV").on_hover_text(convention);
            num_cell(ui, show(s.ofv), body, true);
            ui.end_row();
            ui.label("AIC");
            num_cell(ui, show(s.aic), body, false);
            ui.end_row();
            ui.label("BIC");
            num_cell(ui, show(s.bic), body, false);
            ui.end_row();
        });
}

fn second_look(ui: &mut Ui, tokens: &Tokens, s: &Summary, look: &SecondLook, extravascular: bool) {
    let c = &tokens.colors;
    let body = c.text.color();
    let ours = format!(
        "Caladrius {} ({})",
        crate::VERSION,
        pop::method_label(&s.method)
    );
    egui::ScrollArea::horizontal()
        .id_salt("pop-second-look-scroll")
        .show(ui, |ui| {
            egui::Grid::new("pop-second-look")
                .num_columns(4)
                .spacing([tokens.spacing.small, tokens.spacing.small])
                .striped(true)
                .show(ui, |ui| {
                    for h in [
                        "",
                        ours.as_str(),
                        look.nlme.heading.as_str(),
                        look.saemix.heading.as_str(),
                    ] {
                        ui.add(
                            egui::Label::new(
                                RichText::new(h)
                                    .size(tokens.font.small)
                                    .strong()
                                    .color(c.text_muted.color()),
                            )
                            .extend(),
                        );
                    }
                    ui.end_row();
                    for e in &s.typical {
                        ui.add(
                            egui::Label::new(
                                RichText::new(modelinfo::parameter_label(&e.name, extravascular))
                                    .size(tokens.font.small),
                            )
                            .extend(),
                        );
                        mono_cell(ui, tokens, show(e.value), body, true);
                        mono_cell(
                            ui,
                            tokens,
                            show(look.nlme.theta.get(&e.name).copied()),
                            body,
                            false,
                        );
                        mono_cell(
                            ui,
                            tokens,
                            show(look.saemix.theta.get(&e.name).copied()),
                            body,
                            false,
                        );
                        ui.end_row();
                    }
                    for v in &s.variability {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "ω² {}",
                                    modelinfo::parameter_label(&v.name, extravascular)
                                ))
                                .size(tokens.font.small),
                            )
                            .extend(),
                        );
                        mono_cell(ui, tokens, show(v.variance), body, true);
                        mono_cell(
                            ui,
                            tokens,
                            show(look.nlme.omega.get(&v.name).copied()),
                            body,
                            false,
                        );
                        mono_cell(
                            ui,
                            tokens,
                            show(look.saemix.omega.get(&v.name).copied()),
                            body,
                            false,
                        );
                        ui.end_row();
                    }
                    if let Some(e) = s.residual.first() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(residual_label(e, None)).size(tokens.font.small),
                            )
                            .extend(),
                        );
                        mono_cell(ui, tokens, show(e.value), body, true);
                        mono_cell(ui, tokens, show(look.nlme.residual), body, false);
                        mono_cell(ui, tokens, show(look.saemix.residual), body, false);
                        ui.end_row();
                    }
                });
        });
    ui.label(
        RichText::new(
            "The three use different approximations, and their −2LL are not comparable, so they are not shown.",
        )
        .small()
        .color(c.text_muted.color()),
    )
    .on_hover_text(format!(
        "Reference case {} of oracle/expected/pop/second_look (same model, error model, random effects and data: subjects, doses, times and concentrations).",
        look.case
    ));
}
