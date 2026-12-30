//! The plots of the fit workspace, always visible on the right: observed points with the live
//! curve of the starting values and, after a fit, the fitted curve plus a 2-column residual strip;
//! or a dedicated 2×2 Diagnostics grid (Observed vs Predicted with identity line, Residual vs Time,
//! and WRES/IWRES vs Time and vs Predicted).

use egui::{RichText, Ui};

use crate::fit::{FitPage, FitPlotTab};
use crate::model::WorksheetInfo;
use crate::plot::{self, Dot, LineSet, PointSet, Tone, Weight};
use crate::plotdata::Pt;
use crate::theme::Tokens;
use crate::widgets::pane_header;

pub fn axis_labels(info: &WorksheetInfo) -> (String, String) {
    (
        format!("Time ({})", info.unit_of("time").unwrap_or("time units")),
        format!(
            "Concentration ({})",
            info.unit_of("concentration")
                .unwrap_or("concentration units")
        ),
    )
}

/// The Style 4 fit plot pane: hairline header bar (`Curve` / `Diagnostics`, `Linear` / `Semi-log`)
/// and either the live curve + 2-column residual strip or the 2×2 diagnostics grid.
pub fn plot_pane(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &mut FitPage,
    info: &WorksheetInfo,
    observed: &[[f64; 2]],
    log_axis: &mut bool,
    forced_height: Option<f32>,
) {
    let c = &tokens.colors;
    pane_header(ui, tokens, "Observed and predicted", |ui| {
        ui.selectable_value(&mut page.plot_tab, FitPlotTab::Diagnostics, "Diagnostics");
        ui.selectable_value(&mut page.plot_tab, FitPlotTab::Curve, "Curve");
        ui.separator();
        ui.selectable_value(log_axis, true, "Semi-log");
        ui.selectable_value(log_axis, false, "Linear");
    });

    tokens.plot_body_frame().show(ui, |ui| {
        egui::ScrollArea::vertical()
            .id_salt("fit-plot-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if page.status().is_stale() {
                    ui.label(
                        RichText::new(
                            "Out of date: the fitted curve is the previous result. Fit again.",
                        )
                        .size(tokens.font.small)
                        .color(c.stale.color()),
                    );
                }
                match page.plot_tab {
                    FitPlotTab::Curve => {
                        curve_view(ui, tokens, page, info, observed, log_axis, forced_height)
                    }
                    FitPlotTab::Diagnostics => {
                        diagnostics_grid(ui, tokens, page, info, forced_height)
                    }
                }
            });
    });
}

fn curve_view(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &FitPage,
    info: &WorksheetInfo,
    observed: &[[f64; 2]],
    log_axis: &mut bool,
    forced_height: Option<f32>,
) {
    let c = &tokens.colors;
    if observed.is_empty() {
        ui.add_space(tokens.spacing.large);
        ui.label(
            RichText::new("This subject has no observation with a time and a concentration.")
                .color(c.text_muted.color()),
        );
        return;
    }
    let data: Vec<Pt> = observed
        .iter()
        .map(|p| Pt {
            time: p[0],
            conc: p[1],
            replaced: false,
        })
        .collect();
    if *log_axis && !plot::log_note(ui, tokens, "fit-observed", &data, log_axis) {
        return;
    }
    let point_sets = vec![PointSet::new(
        "Observed",
        observed.to_vec(),
        Tone::Observed,
        Dot::Medium,
    )];
    let mut line_sets = Vec::new();
    if !page.preview.curve.is_empty() {
        // The live curve is the main line until a fit exists; then it is the reference.
        let (tone, weight) = if page.ok().is_some() {
            (Tone::Other, Weight::Medium)
        } else {
            (Tone::Start, Weight::Thick)
        };
        line_sets.push(LineSet::new(
            "Starting values",
            page.preview.curve.clone(),
            tone,
            weight,
        ));
    }
    if let Some(ok) = page.ok() {
        let curve: Vec<[f64; 2]> = ok.curve.iter().map(|p| [p.time, p.conc]).collect();
        line_sets.push(LineSet::new("Fit", curve, Tone::Fit, Weight::Thick));
    }

    let main_id = egui::Id::unique("fit-main-plot-h");
    let default_h = crate::widgets::balanced_plot_height(ui, tokens, tokens.size.plot_min_height);
    let fit_height = forced_height.unwrap_or_else(|| {
        crate::widgets::resizable_plot_height(
            ui,
            main_id,
            tokens,
            tokens.size.plot_min_height,
            default_h,
        )
    });

    let _ = plot::profile(
        ui,
        tokens,
        "fit-plot",
        axis_labels(info),
        &point_sets,
        &line_sets,
        *log_axis,
        &[],
        fit_height,
    );
    if forced_height.is_none() {
        crate::widgets::plot_resize_handle(
            ui,
            tokens,
            main_id,
            fit_height,
            tokens.size.plot_min_height,
        );
    }

    if let Some(ok) = page.ok() {
        ui.add_space(tokens.spacing.small);
        let time = match info.unit_of("time") {
            Some(u) if !u.trim().is_empty() => format!("Time ({u})"),
            _ => "Time".to_owned(),
        };
        let (pred_label, res_label) = match info.unit_of("concentration") {
            Some(u) if !u.trim().is_empty() => {
                (format!("Predicted ({u})"), format!("Residual ({u})"))
            }
            _ => ("Predicted".to_owned(), "Residual".to_owned()),
        };
        let wres_title = if ok.maximum_likelihood() {
            "IWRES against predicted"
        } else {
            "Weighted residual against predicted"
        };
        let wres_axis = if ok.maximum_likelihood() {
            "IWRES"
        } else {
            "Weighted resid."
        };
        let res_time: Vec<[f64; 2]> = ok
            .observations
            .iter()
            .map(|o| [o.time, o.residual])
            .collect();
        let wres_pred: Vec<[f64; 2]> = ok
            .observations
            .iter()
            .map(|o| [o.predicted, o.weighted_residual])
            .collect();
        let res_id = egui::Id::unique("fit-res-plot-h");
        let height = crate::widgets::resizable_plot_height(
            ui,
            res_id,
            tokens,
            tokens.size.residual_plot_height,
            tokens.size.small_plot_height,
        );
        if ui.available_width() >= tokens.size.plot_panel_min_width {
            ui.columns(2, |cols| {
                if let [left, right] = cols {
                    left.label(
                        RichText::new("Residual against time")
                            .size(tokens.font.small)
                            .color(c.text_muted.color()),
                    );
                    plot::scatter(
                        left,
                        tokens,
                        "residual-time",
                        (&time, &res_label),
                        &res_time,
                        height,
                    );
                    right.label(
                        RichText::new(wres_title)
                            .size(tokens.font.small)
                            .color(c.text_muted.color()),
                    );
                    plot::scatter(
                        right,
                        tokens,
                        "residual-wres-predicted",
                        (&pred_label, wres_axis),
                        &wres_pred,
                        height,
                    );
                }
            });
        } else {
            ui.label(
                RichText::new("Residual against time")
                    .size(tokens.font.small)
                    .color(c.text_muted.color()),
            );
            plot::scatter(
                ui,
                tokens,
                "residual-time",
                (&time, &res_label),
                &res_time,
                height,
            );
            ui.label(
                RichText::new(wres_title)
                    .size(tokens.font.small)
                    .color(c.text_muted.color()),
            );
            plot::scatter(
                ui,
                tokens,
                "residual-wres-predicted",
                (&pred_label, wres_axis),
                &wres_pred,
                height,
            );
        }
        crate::widgets::plot_resize_handle(
            ui,
            tokens,
            res_id,
            height,
            tokens.size.residual_plot_height,
        );
    }
}

fn diagnostics_grid(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &FitPage,
    info: &WorksheetInfo,
    forced_height: Option<f32>,
) {
    let c = &tokens.colors;
    let Some(ok) = page.ok() else {
        ui.add_space(tokens.spacing.large);
        ui.label(
            RichText::new("The diagnostic plots appear once the model has been fitted.")
                .color(c.text_muted.color()),
        );
        return;
    };
    let time = match info.unit_of("time") {
        Some(u) if !u.trim().is_empty() => format!("Time ({u})"),
        _ => "Time".to_owned(),
    };
    let (pred_label, obs_label, res_label) = match info.unit_of("concentration") {
        Some(u) if !u.trim().is_empty() => (
            format!("Predicted ({u})"),
            format!("Observed ({u})"),
            format!("Residual ({u})"),
        ),
        _ => (
            "Predicted".to_owned(),
            "Observed".to_owned(),
            "Residual".to_owned(),
        ),
    };
    let (wres_time_title, wres_pred_title, wres_axis) = if ok.maximum_likelihood() {
        ("IWRES against time", "IWRES against predicted", "IWRES")
    } else {
        (
            "Weighted residual against time",
            "Weighted residual against predicted",
            "Weighted resid.",
        )
    };
    let obs_pred: Vec<[f64; 2]> = ok
        .observations
        .iter()
        .map(|o| [o.predicted, o.observed])
        .collect();
    let res_time: Vec<[f64; 2]> = ok
        .observations
        .iter()
        .map(|o| [o.time, o.residual])
        .collect();
    let wres_time: Vec<[f64; 2]> = ok
        .observations
        .iter()
        .map(|o| [o.time, o.weighted_residual])
        .collect();
    let wres_pred: Vec<[f64; 2]> = ok
        .observations
        .iter()
        .map(|o| [o.predicted, o.weighted_residual])
        .collect();

    let diag_id = egui::Id::unique("fit-diag-plot-h");
    let cell_height = forced_height.unwrap_or_else(|| {
        crate::widgets::resizable_plot_height(
            ui,
            diag_id,
            tokens,
            tokens.size.residual_plot_height,
            tokens.size.plot_min_height,
        )
    });

    if ui.available_width() >= tokens.size.plot_panel_min_width {
        ui.columns(2, |cols| {
            if let [left, right] = cols {
                left.label(
                    RichText::new("Observed against predicted")
                        .size(tokens.font.small)
                        .color(c.text_muted.color()),
                );
                plot::identity_scatter(
                    left,
                    tokens,
                    "diag-obs-pred",
                    (&pred_label, &obs_label),
                    &obs_pred,
                    cell_height,
                );
                right.label(
                    RichText::new("Residual against time")
                        .size(tokens.font.small)
                        .color(c.text_muted.color()),
                );
                plot::scatter(
                    right,
                    tokens,
                    "diag-res-time",
                    (&time, &res_label),
                    &res_time,
                    cell_height,
                );
            }
        });
        ui.add_space(tokens.spacing.medium);
        ui.columns(2, |cols| {
            if let [left, right] = cols {
                left.label(
                    RichText::new(wres_time_title)
                        .size(tokens.font.small)
                        .color(c.text_muted.color()),
                );
                plot::scatter(
                    left,
                    tokens,
                    "diag-wres-time",
                    (&time, wres_axis),
                    &wres_time,
                    cell_height,
                );
                right.label(
                    RichText::new(wres_pred_title)
                        .size(tokens.font.small)
                        .color(c.text_muted.color()),
                );
                plot::scatter(
                    right,
                    tokens,
                    "diag-wres-pred",
                    (&pred_label, wres_axis),
                    &wres_pred,
                    cell_height,
                );
            }
        });
    } else {
        ui.label(
            RichText::new("Observed against predicted")
                .size(tokens.font.small)
                .color(c.text_muted.color()),
        );
        plot::identity_scatter(
            ui,
            tokens,
            "diag-obs-pred",
            (&pred_label, &obs_label),
            &obs_pred,
            cell_height,
        );
        ui.label(
            RichText::new("Residual against time")
                .size(tokens.font.small)
                .color(c.text_muted.color()),
        );
        plot::scatter(
            ui,
            tokens,
            "diag-res-time",
            (&time, &res_label),
            &res_time,
            cell_height,
        );
        ui.label(
            RichText::new(wres_time_title)
                .size(tokens.font.small)
                .color(c.text_muted.color()),
        );
        plot::scatter(
            ui,
            tokens,
            "diag-wres-time",
            (&time, wres_axis),
            &wres_time,
            cell_height,
        );
        ui.label(
            RichText::new(wres_pred_title)
                .size(tokens.font.small)
                .color(c.text_muted.color()),
        );
        plot::scatter(
            ui,
            tokens,
            "diag-wres-pred",
            (&pred_label, wres_axis),
            &wres_pred,
            cell_height,
        );
    }
    if forced_height.is_none() {
        crate::widgets::plot_resize_handle(
            ui,
            tokens,
            diag_id,
            cell_height,
            tokens.size.residual_plot_height,
        );
    }
}
