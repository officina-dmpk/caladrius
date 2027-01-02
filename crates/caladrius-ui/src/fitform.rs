//! The Style 4 fit workspace: collapsible right `SETTINGS` inspector (model, dose, starting
//! values, objective/weighting, quality flags and presets), compact 1-line object header with
//! the primary `Fit the model` / `Fit again` button, and a hairline split between tabbed results
//! (left) and the live curve + residuals / 2×2 Diagnostics plots (right).

use egui::{RichText, Ui};
use serde_json::{Value, json};

use crate::app::Action;
use crate::fit::{
    CRITERIA, DERIVATIVES, FitPage, FitTab, OBJECTIVES, WEIGHTINGS, defaults, observed,
};
use crate::fitplots;
use crate::fitpreset;
use crate::fitresult;
use crate::fmt;
use crate::model::{FitOutcome, Table, WorksheetInfo};
use crate::modelinfo::{self, Compartments};
use crate::modelpick;
use crate::nca::unit_notes;
use crate::theme::Tokens;
use crate::widgets::{
    combo, compact_threshold, error_box, inspector_section, stale_banner, tab_bar, unit_field,
    units_line,
};

fn exact_field(
    ui: &mut Ui,
    tokens: &Tokens,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
) -> bool {
    let speed = (value.abs() * 0.05).max(1.0e-6);
    ui.add_sized(
        [tokens.size.text_box_width, tokens.size.row_height],
        egui::DragValue::new(value)
            .range(range)
            .speed(speed)
            .custom_formatter(|n, _| fmt::exact(n)),
    )
    .changed()
}

/// The collapsible right settings inspector for individual model fitting.
pub fn inspector(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut FitPage,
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

    // `regenerate`: the starting values must be generated again (the data, model or dose changed).
    let mut regenerate = false;
    let mut changed = false;

    egui::ScrollArea::vertical()
        .id_salt("fit-inspector-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            inspector_section(ui, tokens, "Model and dose", |ui| {
                let mut choice = page.choice();
                if modelpick::controls(ui, tokens, &mut choice, "Fitted") {
                    page.set_choice(choice);
                    regenerate = true;
                }
                if page.input.has_duration() {
                    ui.add_space(tokens.spacing.small);
                    ui.label(
                        RichText::new("Duration of the input (fixed, not fitted)")
                            .size(tokens.font.small)
                            .color(c.text_muted.color()),
                    );
                    let time = info.unit_of("time").unwrap_or("");
                    ui.horizontal(|ui| {
                        if unit_field(ui, &mut page.duration, 1.0e-4..=1.0e6, time) {
                            page.duration_typed = true;
                            regenerate = true;
                        }
                    });
                    match page.file_duration {
                        Some(_) if page.duration_from_file() => {
                            ui.label(
                                RichText::new("from the dose row")
                                    .size(tokens.font.small)
                                    .color(c.text_muted.color()),
                            );
                        }
                        Some(file) => {
                            ui.label(
                                RichText::new(format!(
                                    "replaces the {} of the dose row",
                                    fmt::exact(file)
                                ))
                                .size(tokens.font.small)
                                .color(c.warning.color()),
                            );
                            if ui.small_button("Use the dose row").clicked() {
                                page.use_file_duration();
                                regenerate = true;
                            }
                        }
                        None => {}
                    }
                }
                ui.add_space(tokens.spacing.small);
                let from_sheet = page.preview.dose.filter(|_| page.dose_override.is_none());
                let dose_unit = info.unit_of("dose").unwrap_or("");
                let mut override_on = page.dose_override.is_some();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Dose")
                            .size(tokens.font.small)
                            .color(c.text_muted.color()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(mut dose) = page.dose_override {
                            if !dose_unit.is_empty() {
                                ui.label(
                                    RichText::new(dose_unit)
                                        .size(tokens.font.small)
                                        .color(c.text_muted.color()),
                                );
                            }
                            if exact_field(ui, tokens, &mut dose, 0.0..=1.0e12) {
                                page.dose_override = Some(dose);
                                regenerate = true;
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
                        RichText::new("none in the worksheet: enter it here to fit a model")
                            .size(tokens.font.small)
                            .color(c.warning.color()),
                    );
                }
                if ui.checkbox(&mut override_on, "enter it here").changed() {
                    page.dose_override = override_on.then_some(page.preview.dose.unwrap_or(1.0));
                    regenerate = true;
                }
            });

            inspector_section(ui, tokens, "Starting values", |ui| {
                starting_values(ui, tokens, page, info, &mut changed, &mut regenerate);
            });

            inspector_section(ui, tokens, "Objective & weighting", |ui| {
                options_form(ui, tokens, page, &mut changed);
            });
        });

    if regenerate {
        actions.push(Action::FitChanged { regenerate: true });
    } else if changed {
        actions.push(Action::FitChanged { regenerate: false });
    }
}

/// The main fit workspace: compact 1-line object header, stale/error/unit strips, and a hairline
/// split between tabbed results (left) and the live curve + residuals / Diagnostics pane (right).
#[allow(clippy::too_many_arguments)]
pub fn workspace(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut FitPage,
    info: &WorksheetInfo,
    table: &Table,
    log_axis: &mut bool,
    actions: &mut Vec<Action>,
) {
    let c = &tokens.colors;
    let label = page
        .view
        .as_ref()
        .map_or_else(|| "New model fit".to_owned(), |v| v.label.clone());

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
            ui.label(
                RichText::new(&info.name)
                    .size(tokens.font.small)
                    .color(c.text_muted.color()),
            );
            if let Some(view) = &page.view
                && let FitOutcome::Ok(ok) = &view.outcome
            {
                let n_flags = ok.flags.len();
                if n_flags > 0 {
                    ui.label(
                        RichText::new(format!(
                            "{n_flags} flag{}",
                            if n_flags == 1 { "" } else { "s" }
                        ))
                        .size(tokens.font.small)
                        .strong()
                        .color(c.warning.color()),
                    );
                } else if ok.status == "converged" {
                    ui.label(
                        RichText::new("OK")
                            .size(tokens.font.small)
                            .color(c.ok.color()),
                    );
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ready = page.preview.error.is_none() && page.starting_values_set();
                let text = if page.view.is_some() {
                    "Fit again"
                } else {
                    "Fit the model"
                };
                if ui
                    .add_enabled(ready, tokens.primary_button(text))
                    .on_disabled_hover_text(
                        "Set the starting values first (or fix the message above, if there is one)",
                    )
                    .clicked()
                {
                    actions.push(Action::RunFit);
                }
                let can_export = page.analysis.is_some() && page.ok().is_some();
                ui.add_enabled_ui(can_export, |ui| {
                    egui::containers::menu::MenuButton::new("Export CSV…").ui(ui, |ui| {
                        for (table, label) in [
                            ("fit.parameters", "Parameters"),
                            ("fit.observations", "Predicted & residuals"),
                            ("fit.trace", "Minimization trace"),
                        ] {
                            if ui.button(label).clicked() {
                                actions.push(Action::ExportTable {
                                    table: table.to_owned(),
                                    analysis: page.analysis,
                                    worksheet: None,
                                });
                            }
                        }
                    });
                });
                let subjects: Vec<(&str, &str)> = info
                    .subjects
                    .iter()
                    .map(|s| (s.as_str(), s.as_str()))
                    .collect();
                if !subjects.is_empty()
                    && let Some(chosen) = combo(ui, "fit-subject", &page.subject, &subjects)
                {
                    page.subject = chosen;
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
        actions.push(Action::FitChanged { regenerate: true });
    }

    // Stale banner, error box, or unit warning strip
    let status = page.status();
    let unit_warnings = unit_notes(info);
    if status.is_stale() || page.error.is_some() || !unit_warnings.is_empty() {
        let strip = tokens.strip_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            stale_banner(ui, tokens, &status, page.analysis, actions);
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

    let obs = observed(info, table, &page.subject);
    let avail = ui.available_width();
    if avail >= tokens.size.palette_width {
        let min_w = tokens.size.results_panel_min_width;
        let max_w = tokens
            .size
            .results_panel_max_width
            .min((avail - tokens.size.plot_panel_min_width).max(min_w));
        let default_w = tokens
            .size
            .fit_results_width
            .min(avail * 0.46)
            .clamp(min_w, max_w);
        let left = egui::Panel::left("fit-results-pane")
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
                egui::ScrollArea::vertical()
                    .id_salt("fit-plot-scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        fitplots::plot_pane(ui, tokens, page, info, &obs, log_axis, None);
                    });
            });
    } else {
        egui::ScrollArea::vertical()
            .id_salt("fit-narrow-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                fitplots::plot_pane(
                    ui,
                    tokens,
                    page,
                    info,
                    &obs,
                    log_axis,
                    Some(tokens.size.plot_min_height),
                );
                ui.separator();
                results_pane_body(ui, tokens, page, info, table, actions);
            });
    }
}

fn results_pane(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut FitPage,
    info: &WorksheetInfo,
    table: &Table,
    actions: &mut Vec<Action>,
) {
    let tabs = [
        (FitTab::Summary, "Summary"),
        (FitTab::Model, "Model"),
        (FitTab::Matrices, "Matrices"),
        (FitTab::Trace, "Trace"),
        (FitTab::Predicted, "Predicted"),
        (FitTab::Data, "Data"),
    ];
    tab_bar(ui, tokens, &mut page.tab, &tabs);
    egui::ScrollArea::vertical()
        .id_salt("fit-results-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            results_pane_body(ui, tokens, page, info, table, actions);
        });
}

fn results_pane_body(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut FitPage,
    info: &WorksheetInfo,
    table: &Table,
    actions: &mut Vec<Action>,
) {
    let c = &tokens.colors;
    let active_tab = page.tab;
    tokens.panel_frame(c.panel).show(ui, |ui| {
        ui.set_width(ui.available_width());
        match active_tab {
            FitTab::Summary => {
                if page.view.is_none() {
                    let choice = page.choice();
                    modelpick::diagram_and_equation(ui, tokens, &choice);
                    ui.add_space(tokens.spacing.medium);
                    ui.label(
                        RichText::new("The fit starts from the values in Settings.")
                            .size(tokens.font.small)
                            .color(c.text_muted.color()),
                    );
                    ui.add_space(tokens.spacing.small);
                }
                fitresult::summary(ui, tokens, page, info);
                // The diagnostic plots of a stored fit, as plot objects of the project (T-110).
                if let (Some(fit), Some(_)) = (page.analysis, page.ok()) {
                    ui.add_space(tokens.spacing.medium);
                    ui.label(
                        RichText::new("Keep a plot of this fit:")
                            .size(tokens.font.small)
                            .color(c.text_muted.color()),
                    );
                    ui.horizontal_wrapped(|ui| {
                        for view in caladrius_engine::project::FitView::ALL {
                            if ui
                                .small_button(view.title())
                                .on_hover_text(
                                    "A plot object of the project, drawn from this result, exportable as SVG",
                                )
                                .clicked()
                            {
                                actions.push(Action::NewFitPlot {
                                    fit,
                                    view: view.id().to_owned(),
                                });
                            }
                        }
                    });
                }
            }
            FitTab::Model => {
                let choice = page.choice();
                modelpick::diagram_and_equation(ui, tokens, &choice);
                ui.add_space(tokens.spacing.medium);
                ui.label(RichText::new("Parameters").strong());
                ui.add_space(tokens.spacing.small);
                egui::Grid::new("fit-model-params")
                    .num_columns(2)
                    .striped(true)
                    .spacing([tokens.spacing.large, tokens.spacing.small])
                    .show(ui, |ui| {
                        for name in page.parameters() {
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
            FitTab::Matrices => match page.ok() {
                Some(ok) => fitresult::matrices(ui, tokens, ok),
                None => {
                    ui.label(RichText::new("No result yet.").color(c.text_muted.color()));
                }
            },
            FitTab::Trace => match page.ok() {
                Some(ok) => fitresult::trace_tab(ui, tokens, ok),
                None => {
                    ui.label(RichText::new("No result yet.").color(c.text_muted.color()));
                }
            },
            FitTab::Predicted => match page.ok() {
                Some(ok) => fitresult::predicted_tab(ui, tokens, ok),
                None => {
                    ui.label(RichText::new("No result yet.").color(c.text_muted.color()));
                }
            },
            FitTab::Data => {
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
}

fn starting_values(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut FitPage,
    info: &WorksheetInfo,
    changed: &mut bool,
    regenerate: &mut bool,
) {
    let c = &tokens.colors;
    if let Some(message) = &page.start_error
        && page.error.as_deref() != Some(message.as_str())
    {
        error_box(ui, tokens, message);
    }
    let automatic = page.automatic_estimates();
    if !automatic {
        // One sentence, and every value is asked for (specs/fit.md OF-08).
        let count = if page.compartments == Compartments::Three {
            "three"
        } else {
            "two"
        };
        ui.label(
            RichText::new(format!(
                "Starting values cannot be generated from the data for {count} compartments: set a value for every parameter below."
            ))
            .size(tokens.font.small)
            .color(c.text.color()),
        );
    }
    if page.initial.is_empty() && page.start_error.is_none() {
        ui.label(
            RichText::new("No starting values yet: they are generated from the data.")
                .size(tokens.font.small)
                .color(c.text_muted.color()),
        );
    } else {
        let rows = modelpick::Rows::of("starting", &page.choice(), Some(info));
        let FitPage {
            initial, pending, ..
        } = &mut *page;
        if modelpick::parameter_rows(ui, tokens, &rows, initial, Some(pending)) {
            *changed = true;
        }
    }
    ui.add_space(tokens.spacing.small);
    if automatic {
        if ui.small_button("Generate from the data").clicked() {
            *regenerate = true;
        }
        ui.label(
            RichText::new("Edit a value and the curve on the plot follows.")
                .size(tokens.font.small)
                .color(c.text_muted.color()),
        );
    } else {
        let waiting = page.pending.len();
        if waiting > 0
            && ui
                .small_button("Use the values shown")
                .on_hover_text(
                    "They come from the worked example of the specification, not from your data",
                )
                .clicked()
        {
            page.accept_placeholders();
            *changed = true;
        }
        let hint = if waiting > 0 {
            format!("{waiting} still to set (shown muted); the curve follows each edit.")
        } else {
            "Edit a value and the curve on the plot follows.".to_owned()
        };
        ui.label(
            RichText::new(hint)
                .size(tokens.font.small)
                .color(c.text_muted.color()),
        );
    }
    if let Some(message) = page
        .preview
        .error
        .as_ref()
        .filter(|_| page.start_error.is_none())
    {
        ui.label(
            RichText::new(message)
                .size(tokens.font.small)
                .color(c.warning.color()),
        );
    }
    let mut notes: Vec<String> = Vec::new();
    if let Some(wrss) = page.preview.wrss {
        let what = if page.maximum_likelihood() {
            "Sum of squares (uniform)"
        } else {
            "WRSS"
        };
        notes.push(format!("{what}: {}", fmt::number(wrss)));
    }
    let time = info.unit_of("time").unwrap_or("");
    if let Some(t) = page.preview.secondary.get("half_life") {
        notes.push(format!("t½ {} {time}", fmt::number(*t)));
    }
    if let (Some(t), Some(cm)) = (
        page.preview.secondary.get("tmax_pred"),
        page.preview.secondary.get("cmax_pred"),
    ) {
        notes.push(format!(
            "peak {} at {} {time}",
            fmt::number(*cm),
            fmt::number(*t)
        ));
    }
    if !notes.is_empty() {
        ui.add_space(tokens.spacing.small);
        ui.label(
            RichText::new(notes.join(" · "))
                .size(tokens.font.small)
                .color(c.text.color()),
        );
    }
}

fn options_form(ui: &mut Ui, tokens: &Tokens, page: &mut FitPage, changed: &mut bool) {
    let c = &tokens.colors;
    ui.label(
        RichText::new("Objective")
            .size(tokens.font.small)
            .color(c.text_muted.color()),
    );
    let current = if page.maximum_likelihood() {
        "ml"
    } else {
        "wls"
    };
    if let Some(v) = combo_full(ui, tokens, "objective", current, &OBJECTIVES) {
        page.set_maximum_likelihood(v == "ml");
        *changed = true;
    }
    ui.add_space(tokens.spacing.small);
    if page.maximum_likelihood() {
        ui.label(
            RichText::new("Error model")
                .size(tokens.font.small)
                .color(c.text_muted.color()),
        );
        if let Some(v) = combo_full(
            ui,
            tokens,
            "fit-error-model",
            &page.error_model(),
            &crate::pop::ERROR_MODELS,
        ) {
            page.set_option(&["error_model"], json!(v));
            *changed = true;
        }
        let formula = crate::pop::error_formula(&page.error_model()).replace("IPRED", "ŷ");
        ui.label(
            RichText::new(formula)
                .size(tokens.font.small)
                .color(c.text_muted.color()),
        );
        ui.label(
            RichText::new(
                "The error parameters are estimated with the model; the weights follow from them, so there is no weighting to choose.",
            )
            .size(tokens.font.small)
            .color(c.text_muted.color()),
        );
    } else {
        ui.label(
            RichText::new("Weighting")
                .size(tokens.font.small)
                .color(c.text_muted.color()),
        );
        if let Some(v) = combo_full(
            ui,
            tokens,
            "weighting",
            &page.weighting.clone(),
            &WEIGHTINGS,
        ) {
            page.weighting = v;
            *changed = true;
        }
        if page.weighting.contains("yhat") {
            ui.label(
                RichText::new("Weights from the predictions are recomputed at every iteration.")
                    .size(tokens.font.small)
                    .color(c.text_muted.color()),
            );
        }
    }
    ui.add_space(tokens.spacing.small);
    egui::CollapsingHeader::new("More options")
        .id_salt("fit-more-options")
        .default_open(false)
        .show(ui, |ui| {
            preset_choice(ui, tokens, page, changed);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Maximum iterations")
                        .size(tokens.font.small)
                        .color(c.text_muted.color()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut n = page
                        .option_f64("/max_iterations", page.default_max_iterations() as f64)
                        as i64;
                    if ui
                        .add_sized(
                            [tokens.size.short_field_width, tokens.size.row_height],
                            egui::DragValue::new(&mut n).range(1..=1000),
                        )
                        .changed()
                    {
                        page.set_option(&["max_iterations"], json!(n));
                        *changed = true;
                    }
                });
            });
            ui.add_space(tokens.spacing.small);
            ui.label(
                RichText::new("Convergence criterion")
                    .size(tokens.font.small)
                    .color(c.text_muted.color()),
            );
            let current = page.option_str("/criterion", "relative_decrease");
            if let Some(v) = combo_full(ui, tokens, "criterion", &current, &CRITERIA) {
                page.set_option(&["criterion"], json!(v));
                *changed = true;
            }
            ui.add_space(tokens.spacing.small);
            ui.label(
                RichText::new("Stop when it falls below")
                    .size(tokens.font.small)
                    .color(c.text_muted.color()),
            );
            let mut x = page.option_f64("/convergence", defaults::CONVERGENCE);
            if exact_field(ui, tokens, &mut x, 0.0..=0.1) {
                page.set_option(&["convergence"], json!(x));
                *changed = true;
            }
            ui.add_space(tokens.spacing.small);
            ui.label(
                RichText::new("Partial derivatives")
                    .size(tokens.font.small)
                    .color(c.text_muted.color()),
            );
            let current = page.option_str("/derivatives", defaults::DERIVATIVES);
            if let Some(v) = combo_full(ui, tokens, "derivatives", &current, &DERIVATIVES) {
                page.set_option(&["derivatives"], json!(v));
                *changed = true;
            }
            ui.add_space(tokens.spacing.small);
            ui.label(
                RichText::new("Increment of the differences")
                    .size(tokens.font.small)
                    .color(c.text_muted.color()),
            );
            let mut x = page.option_f64("/increment", defaults::INCREMENT);
            if exact_field(ui, tokens, &mut x, 1.0e-9..=0.1) {
                page.set_option(&["increment"], json!(x));
                *changed = true;
            }
            ui.add_space(tokens.spacing.small);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Confidence level")
                        .size(tokens.font.small)
                        .color(c.text_muted.color()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut x = page.option_f64("/confidence_level", defaults::CONFIDENCE_LEVEL);
                    if exact_field(ui, tokens, &mut x, 0.5..=0.9999) {
                        page.set_option(&["confidence_level"], json!(x));
                        *changed = true;
                    }
                });
            });
            ui.add_space(tokens.spacing.small);
            ui.label(
                RichText::new("Quality flags")
                    .size(tokens.font.small)
                    .strong()
                    .color(c.text_muted.color()),
            );
            let limits = [
                (
                    "max_cv_percent",
                    "CV% >",
                    defaults::MAX_CV_PERCENT,
                    0.0..=1000.0,
                    1.0,
                ),
                (
                    "max_abs_correlation",
                    "|corr| >",
                    defaults::MAX_ABS_CORRELATION,
                    0.0..=1.0,
                    0.01,
                ),
                (
                    "max_condition_number",
                    "cond. >",
                    defaults::MAX_CONDITION_NUMBER,
                    1.0..=1.0e12,
                    1000.0,
                ),
                (
                    "min_degrees_of_freedom",
                    "DF <",
                    defaults::MIN_DEGREES_OF_FREEDOM,
                    0.0..=100.0,
                    1.0,
                ),
            ];
            for (key, label, when_on, range, speed) in limits {
                if let Some(new) = compact_threshold(
                    ui,
                    tokens,
                    label,
                    page.threshold(key, when_on),
                    when_on,
                    range,
                    speed,
                ) {
                    let value = new.map_or(Value::Null, |v| {
                        if key == "min_degrees_of_freedom" {
                            json!(v.round() as u64)
                        } else {
                            json!(v)
                        }
                    });
                    page.set_option(&["flags", key], value);
                    *changed = true;
                }
            }
        });
}

fn combo_full(
    ui: &mut Ui,
    tokens: &Tokens,
    id: &str,
    current: &str,
    choices: &[(&str, &str)],
) -> Option<String> {
    let shown = choices
        .iter()
        .find(|(v, _)| *v == current)
        .map_or(current, |(_, l)| *l);
    let mut chosen = None;
    egui::ComboBox::from_id_salt(id)
        .width(ui.available_width() - tokens.spacing.small)
        .selected_text(shown)
        .show_ui(ui, |ui| {
            for (value, label) in choices {
                if ui.selectable_label(*value == current, *label).clicked() && *value != current {
                    chosen = Some((*value).to_owned());
                }
            }
        });
    chosen
}

/// The preset of the iteration settings: choosing one fills the fields below with the engine's
/// values; they stay editable and the choice then reads "Custom".
fn preset_choice(ui: &mut Ui, tokens: &Tokens, page: &mut FitPage, changed: &mut bool) {
    let presets = fitpreset::all();
    if presets.is_empty() {
        return;
    }
    let current = fitpreset::matching(&page.options).map(|p| p.id.as_str());
    ui.horizontal_wrapped(|ui| {
        ui.label("Preset");
        for preset in presets {
            let selected = current == Some(preset.id.as_str());
            if choice(ui, selected, &preset.label).clicked()
                && !selected
                && fitpreset::apply(&mut page.options, &preset.id)
            {
                // A preset's iteration limit is the one of least squares: maximum likelihood keeps
                // the engine's own (500).
                if page.maximum_likelihood() {
                    page.remove_option("max_iterations");
                }
                *changed = true;
            }
        }
        // No preset has these values: the person edited a field.
        if current.is_none() {
            choice(ui, true, fitpreset::CUSTOM);
        }
    });
    ui.label(
        RichText::new(fitpreset::sentence())
            .small()
            .color(tokens.colors.text_muted.color()),
    );
    ui.add_space(tokens.spacing.small);
}

/// One name of a choice; the selection is also told to assistive technology.
fn choice(ui: &mut Ui, selected: bool, label: &str) -> egui::Response {
    let response = ui.selectable_label(selected, label);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
    response
}
