//! The results of a fit, split into tab-ready views with right-aligned monospace numbers:
//! convergence, estimates with precision and confidence intervals, goodness of fit, flags in
//! words, matrices, eigenvalues, minimization trace, partial derivatives and predicted values.
//! Every number is the engine's; this file only lays them out.

use egui::{RichText, Ui};

use crate::fit::FitPage;
use crate::fmt;
use crate::model::{FitOk, FitOutcome, WorksheetInfo};
use crate::modelinfo;
use crate::modelpick;
use crate::theme::Tokens;
use crate::widgets::{error_box, num_cell};

/// The derived parameters, in the order shown.
const DERIVED: [&str; 3] = ["cl", "half_life", "auc_inf"];

/// The goodness-of-fit values of a maximum-likelihood fit: label, engine name. The likelihood
/// forms first; the least-squares forms (uniform weights at the estimate) follow, labelled as such,
/// and are never compared with them (`specs/fit.md` FIT-ML-16).
const GOODNESS_ML: [(&str, &str); 12] = [
    ("-2 log-likelihood", "m2ll"),
    ("Observations", "n"),
    ("AIC", "aic_ml"),
    ("BIC", "bic_ml"),
    ("IWRES mean", "iwres_mean"),
    ("IWRES SD", "iwres_sd"),
    ("|IWRES| above 2", "n_iwres_gt2"),
    ("|IWRES| above 3", "n_iwres_gt3"),
    ("Sum of squares (uniform)", "wrss"),
    ("Degrees of freedom", "df"),
    ("AIC, least-squares form", "aic"),
    ("SBC, least-squares form", "sbc"),
];

/// The goodness-of-fit values: label, engine name.
const GOODNESS: [(&str, &str); 7] = [
    ("Weighted sum of squares", "wrss"),
    ("Residual standard deviation S", "s"),
    ("Degrees of freedom", "df"),
    ("Observations", "n"),
    ("Correlation observed/predicted", "corr_obs_pred"),
    ("AIC", "aic"),
    ("SBC", "sbc"),
];

/// The text with its first letter in capitals.
fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn show(x: Option<f64>) -> String {
    x.map_or_else(|| "-".to_owned(), fmt::number)
}

fn interval(lo: Option<f64>, hi: Option<f64>) -> String {
    match (lo, hi) {
        (Some(a), Some(b)) => format!("{} to {}", fmt::number(a), fmt::number(b)),
        _ => "-".to_owned(),
    }
}

/// Summary tab content: convergence headline, warnings, parameter estimates, and goodness of fit.
pub fn summary(ui: &mut Ui, tokens: &Tokens, page: &FitPage, info: &WorksheetInfo) {
    let c = &tokens.colors;
    let Some(view) = &page.view else {
        ui.label(
            RichText::new("The results appear here once the model has been fitted.")
                .color(c.text_muted.color()),
        );
        return;
    };
    let ok = match &view.outcome {
        FitOutcome::Ok(ok) => ok,
        FitOutcome::Error(message) => {
            error_box(ui, tokens, message);
            return;
        }
        FitOutcome::Missing => {
            ui.label("This analysis has no result yet.");
            return;
        }
    };
    let stale = page.status().is_stale();
    let body = if stale {
        c.text_muted.color()
    } else {
        c.text.color()
    };

    // Convergence first: whether the numbers below can be trusted.
    let converged = ok.status == "converged";
    let status_color = if converged {
        c.ok.color()
    } else {
        c.warning.color()
    };
    let headline = if converged {
        "Converged".to_owned()
    } else {
        let message = if view.status_message.is_empty() {
            fmt::words(&ok.status)
        } else {
            view.status_message.clone()
        };
        sentence_case(&message)
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(headline).strong().color(status_color));
        let iterations = ok.trace.len().saturating_sub(1);
        ui.label(
            RichText::new(format!(
                "after {iterations} iteration{}, {} observations{}",
                if iterations == 1 { "" } else { "s" },
                view.n_observations,
                match (view.n_missing, view.n_blq) {
                    (0, 0) => String::new(),
                    (m, 0) => format!(" ({m} rows without a concentration left out)"),
                    (0, b) => format!(" ({b} rows below the limit of quantification left out)"),
                    (m, b) => format!(
                        " ({m} rows without a concentration and {b} below the limit of quantification left out)"
                    ),
                }
            ))
            .size(tokens.font.small)
            .color(c.text_muted.color()),
        );
    });
    ui.add_space(tokens.spacing.small);

    if !view.flag_messages.is_empty() {
        tokens.banner_frame(c.panel_alt, c.warning).show(ui, |ui| {
            ui.label(
                RichText::new("Check these")
                    .strong()
                    .color(c.warning.color()),
            );
            for m in &view.flag_messages {
                ui.label(
                    RichText::new(format!("• {m}"))
                        .size(tokens.font.small)
                        .color(c.text.color()),
                );
            }
        });
        ui.add_space(tokens.spacing.small);
    }

    estimates(ui, tokens, page, info, ok, body);
    goodness(ui, tokens, ok, body);
}

fn estimates(
    ui: &mut Ui,
    tokens: &Tokens,
    page: &FitPage,
    info: &WorksheetInfo,
    ok: &FitOk,
    body: egui::Color32,
) {
    let c = &tokens.colors;
    let level = page.option_f64("/confidence_level", crate::fit::defaults::CONFIDENCE_LEVEL);
    let percent = fmt::number(level * 100.0);
    let extravascular = page.input.extravascular();
    let flagged: Vec<&str> = ok.flags.iter().map(|f| f.concerns()).collect();
    // The engine gives no confidence intervals for a maximum-likelihood fit: no empty columns.
    let intervals = ok
        .parameters
        .iter()
        .any(|n| ok.value(&format!("ci_lo.{n}")).is_some());
    let heads = ["Parameter", "Estimate", "SE", "CV%"];
    let names: Vec<&str> = ok
        .parameters
        .iter()
        .map(String::as_str)
        .chain(DERIVED.into_iter().filter(|n| {
            ok.value(&format!("estimate.{n}")).is_some() && !ok.parameters.iter().any(|p| p == n)
        }))
        .collect();
    let label_of = |name: &str| {
        let unit = modelpick::unit_of(name, Some(info));
        let label = modelinfo::parameter_label(name, extravascular);
        if unit.is_empty() {
            label
        } else {
            format!("{label} ({unit})")
        }
    };

    egui::Grid::new("estimates-grid")
        .num_columns(heads.len())
        .spacing([tokens.spacing.large, tokens.spacing.small])
        .striped(true)
        .show(ui, |ui| {
            for (idx, h) in heads.iter().enumerate() {
                if idx == 0 {
                    ui.label(
                        RichText::new(*h)
                            .size(tokens.font.small)
                            .strong()
                            .color(c.text_muted.color()),
                    );
                } else {
                    num_cell(ui, *h, c.text_muted.color(), true);
                }
            }
            ui.end_row();
            for (i, name) in names.iter().enumerate() {
                if i == ok.parameters.len() {
                    // A thin break between what was fitted and what follows from it.
                    ui.label(
                        RichText::new("Derived")
                            .size(tokens.font.small)
                            .strong()
                            .color(c.text_muted.color()),
                    );
                    for _ in 1..heads.len() {
                        ui.label("");
                    }
                    ui.end_row();
                }
                let bad = flagged.contains(name);
                let value = |kind: &str| ok.value(&format!("{kind}.{name}"));
                ui.label(RichText::new(label_of(name)).color(body));
                num_cell(ui, show(value("estimate")), body, true);
                num_cell(ui, show(value("se")), body, false);
                let cv_color = if bad { c.warning.color() } else { body };
                num_cell(ui, show(value("cv_percent")), cv_color, bad);
                ui.end_row();
            }
        });

    if intervals {
        ui.add_space(tokens.spacing.medium);
        ui.label(RichText::new(format!("Confidence intervals ({percent}%)")).strong());
        egui::ScrollArea::horizontal()
            .id_salt("fit-intervals-scroll")
            .show(ui, |ui| {
                egui::Grid::new("intervals-grid")
                    .num_columns(3)
                    .spacing([tokens.spacing.medium, tokens.spacing.small])
                    .striped(true)
                    .show(ui, |ui| {
                        for h in ["Parameter", "Univariate", "Planar"] {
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
                        for (i, name) in names.iter().enumerate() {
                            if i == ok.parameters.len() {
                                ui.label(
                                    RichText::new("Derived")
                                        .size(tokens.font.small)
                                        .strong()
                                        .color(c.text_muted.color()),
                                );
                                ui.label("");
                                ui.label("");
                                ui.end_row();
                            }
                            let value = |kind: &str| ok.value(&format!("{kind}.{name}"));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(label_of(name))
                                        .size(tokens.font.small)
                                        .color(body),
                                )
                                .extend(),
                            );
                            mono_cell(
                                ui,
                                tokens,
                                interval(value("ci_lo"), value("ci_hi")),
                                body,
                                false,
                            );
                            mono_cell(
                                ui,
                                tokens,
                                interval(value("planar_lo"), value("planar_hi")),
                                body,
                                false,
                            );
                            ui.end_row();
                        }
                    });
            });
    }
}

fn goodness(ui: &mut Ui, tokens: &Tokens, ok: &FitOk, body: egui::Color32) {
    let c = &tokens.colors;
    ui.add_space(tokens.spacing.medium);
    ui.label(RichText::new("Goodness of fit").strong());
    if ok.maximum_likelihood() {
        let model = ok.error_model.as_deref().unwrap_or_default();
        let name = crate::pop::ERROR_MODELS
            .iter()
            .find(|(id, _)| *id == model)
            .map_or(model, |(_, label)| *label);
        ui.label(
            RichText::new(format!(
                "Maximum likelihood, {} error model ({}). The least-squares forms are shown for reference and are not comparable with the likelihood ones.",
                name.to_lowercase(),
                crate::pop::error_formula(model).replace("IPRED", "ŷ")
            ))
            .size(tokens.font.small)
            .color(c.text_muted.color()),
        );
    }
    egui::Grid::new("goodness-grid")
        .num_columns(2)
        .spacing([tokens.spacing.large, tokens.spacing.small])
        .striped(true)
        .show(ui, |ui| {
            let rows: &[(&str, &str)] = if ok.maximum_likelihood() {
                &GOODNESS_ML
            } else {
                &GOODNESS
            };
            for (label, key) in rows {
                if let Some(x) = ok.value(key) {
                    ui.label(RichText::new(*label).color(c.text_muted.color()));
                    let shown = if *key == "corr_obs_pred" {
                        fmt::fit_quality(x)
                    } else if *key == "iwres_mean" && x.abs() < 1e-9 {
                        // Zero by construction for a proportional model: the rounding is noise.
                        "0".to_owned()
                    } else {
                        fmt::number(x)
                    };
                    num_cell(ui, shown, body, true);
                    ui.end_row();
                }
            }
        });
}

/// Matrices tab: variance-covariance matrix, correlation matrix, and eigenvalues.
pub fn matrices(ui: &mut Ui, tokens: &Tokens, ok: &FitOk) {
    let c = &tokens.colors;
    ui.label(RichText::new("Variance-covariance matrix").strong());
    ui.add_space(tokens.spacing.small);
    matrix(ui, tokens, "covariance", ok);
    ui.add_space(tokens.spacing.medium);
    ui.label(RichText::new("Correlation matrix").strong());
    ui.add_space(tokens.spacing.small);
    matrix(ui, tokens, "correlation", ok);
    ui.add_space(tokens.spacing.medium);
    ui.label(RichText::new("Eigenvalues and condition number").strong());
    ui.add_space(tokens.spacing.small);
    eigenvalues(ui, tokens, ok);
    let _ = c;
}

/// Trace tab: iteration-by-iteration minimization trace.
pub fn trace_tab(ui: &mut Ui, tokens: &Tokens, ok: &FitOk) {
    ui.label(RichText::new(format!("Minimization trace ({} rows)", ok.trace.len())).strong());
    ui.add_space(tokens.spacing.small);
    trace(ui, tokens, ok);
}

/// Predicted tab: observed/predicted/residual table plus collapsible partial derivatives.
pub fn predicted_tab(ui: &mut Ui, tokens: &Tokens, ok: &FitOk) {
    ui.label(RichText::new(format!("Predicted values ({})", ok.observations.len())).strong());
    ui.add_space(tokens.spacing.small);
    predicted(ui, tokens, ok);
    ui.add_space(tokens.spacing.medium);
    egui::CollapsingHeader::new("Partial derivatives")
        .id_salt("partials")
        .default_open(false)
        .show(ui, |ui| partials(ui, tokens, ok));
}

/// Non-wrapping monospace cell for horizontally scrollable grids where `Layout::right_to_left`
/// would collide when the table is wider than the viewport.
fn mono_cell(
    ui: &mut Ui,
    tokens: &Tokens,
    text: impl Into<String>,
    color: egui::Color32,
    strong: bool,
) {
    let mut rich = RichText::new(text.into())
        .size(tokens.font.small)
        .monospace()
        .color(color);
    if strong {
        rich = rich.strong();
    }
    ui.add(egui::Label::new(rich).extend());
}

fn header(ui: &mut Ui, tokens: &Tokens, names: &[String]) {
    let c = &tokens.colors;
    for h in names {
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
}

fn matrix(ui: &mut Ui, tokens: &Tokens, prefix: &str, ok: &FitOk) {
    let c = &tokens.colors;
    if ok.parameters.is_empty() {
        ui.label("Not calculated.");
        return;
    }
    egui::ScrollArea::horizontal()
        .id_salt(("matrix-scroll", prefix))
        .show(ui, |ui| {
            egui::Grid::new(("matrix", prefix))
                .striped(true)
                .spacing([tokens.spacing.medium, tokens.spacing.small])
                .show(ui, |ui| {
                    let mut head = vec![String::new()];
                    head.extend(ok.parameters.iter().cloned());
                    header(ui, tokens, &head);
                    for a in &ok.parameters {
                        ui.label(RichText::new(a).size(tokens.font.small).strong());
                        for b in &ok.parameters {
                            mono_cell(
                                ui,
                                tokens,
                                show(ok.value(&format!("{prefix}.{a}.{b}"))),
                                c.text.color(),
                                false,
                            );
                        }
                        ui.end_row();
                    }
                });
        });
}

fn eigenvalues(ui: &mut Ui, tokens: &Tokens, ok: &FitOk) {
    let c = &tokens.colors;
    egui::Grid::new("eigen-grid")
        .num_columns(2)
        .striped(true)
        .spacing([tokens.spacing.large, tokens.spacing.small])
        .show(ui, |ui| {
            for i in 1..=ok.parameters.len() {
                ui.label(format!("Eigenvalue {i}"));
                num_cell(
                    ui,
                    show(ok.value(&format!("eigenvalue.{i}"))),
                    c.text.color(),
                    false,
                );
                ui.end_row();
            }
            ui.label("Condition number (correlation matrix)");
            num_cell(
                ui,
                show(ok.value("condition_number")),
                c.text.color(),
                false,
            );
            ui.end_row();
            ui.label("Condition number (Jacobian)");
            num_cell(ui, show(ok.value("kappa_jacobian")), c.text.color(), false);
            ui.end_row();
        });
}

fn trace(ui: &mut Ui, tokens: &Tokens, ok: &FitOk) {
    let c = &tokens.colors;
    egui::ScrollArea::horizontal()
        .id_salt("trace-scroll-x")
        .show(ui, |ui| {
            egui::Grid::new("trace-grid")
                .striped(true)
                .spacing([tokens.spacing.medium, tokens.spacing.small])
                .show(ui, |ui| {
                    let ml = ok.maximum_likelihood();
                    let objective = if ml { "-2LL" } else { "WRSS" };
                    let mut head = vec!["iter".to_owned(), objective.to_owned()];
                    head.extend(ok.parameters.iter().cloned());
                    head.extend(["damping".to_owned(), "step".to_owned()]);
                    header(ui, tokens, &head);
                    for row in &ok.trace {
                        mono_cell(ui, tokens, row.iteration.to_string(), c.text.color(), false);
                        if ml {
                            mono_cell(ui, tokens, show(row.m2ll), c.text.color(), false);
                        } else {
                            mono_cell(ui, tokens, fmt::number(row.wrss), c.text.color(), false);
                        }
                        for j in 0..ok.parameters.len() {
                            mono_cell(
                                ui,
                                tokens,
                                show(row.estimates.get(j).copied()),
                                c.text.color(),
                                false,
                            );
                        }
                        mono_cell(ui, tokens, fmt::number(row.lambda), c.text.color(), false);
                        mono_cell(ui, tokens, show(row.step), c.text.color(), false);
                        ui.end_row();
                    }
                });
        });
}

fn partials(ui: &mut Ui, tokens: &Tokens, ok: &FitOk) {
    let c = &tokens.colors;
    egui::ScrollArea::horizontal()
        .id_salt("partials-scroll-x")
        .show(ui, |ui| {
            egui::Grid::new("partials-grid")
                .striped(true)
                .spacing([tokens.spacing.medium, tokens.spacing.small])
                .show(ui, |ui| {
                    let mut head = vec!["time".to_owned()];
                    // One column per model parameter: the error parameters have none.
                    head.extend(
                        ok.parameters
                            .iter()
                            .take(ok.partials.len())
                            .map(|p| format!("d/d {p}")),
                    );
                    header(ui, tokens, &head);
                    for (i, o) in ok.observations.iter().enumerate() {
                        mono_cell(ui, tokens, fmt::number(o.time), c.text.color(), false);
                        for column in &ok.partials {
                            mono_cell(
                                ui,
                                tokens,
                                show(column.get(i).copied()),
                                c.text.color(),
                                false,
                            );
                        }
                        ui.end_row();
                    }
                });
        });
}

fn predicted(ui: &mut Ui, tokens: &Tokens, ok: &FitOk) {
    let c = &tokens.colors;
    egui::ScrollArea::horizontal()
        .id_salt("predicted-scroll-x")
        .show(ui, |ui| {
            egui::Grid::new("predicted-grid")
                .striped(true)
                .spacing([tokens.spacing.medium, tokens.spacing.small])
                .show(ui, |ui| {
                    let ml = ok.maximum_likelihood();
                    let (fifth, sixth) = if ml {
                        ("σ", "IWRES")
                    } else {
                        ("w. res.", "weight")
                    };
                    header(
                        ui,
                        tokens,
                        &[
                            "time".to_owned(),
                            "observed".to_owned(),
                            "predicted".to_owned(),
                            "residual".to_owned(),
                            fifth.to_owned(),
                            sixth.to_owned(),
                        ],
                    );
                    for o in &ok.observations {
                        for x in [o.time, o.observed, o.predicted, o.residual] {
                            mono_cell(ui, tokens, fmt::number(x), c.text.color(), false);
                        }
                        if ml {
                            mono_cell(ui, tokens, show(o.sigma), c.text.color(), false);
                            mono_cell(ui, tokens, show(o.iwres), c.text.color(), false);
                        } else {
                            mono_cell(
                                ui,
                                tokens,
                                fmt::number(o.weighted_residual),
                                c.text.color(),
                                false,
                            );
                            mono_cell(ui, tokens, fmt::number(o.weight), c.text.color(), false);
                        }
                        ui.end_row();
                    }
                });
        });
}
