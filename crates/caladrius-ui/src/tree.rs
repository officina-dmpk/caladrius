//! Lineage-aware project tree rendered inside the left sidebar: worksheets act as parent nodes
//! with a `+` menu to launch analyses directly on that worksheet, dependent analyses are indented
//! beneath their source with painted `1px` tree lines and monospace kind badges, and plots derived
//! from a fit nest one level deeper under that fit.

use egui::{RichText, Stroke, Ui};

use crate::app::{Action, Selection};
use crate::model::{AnalysisEntry, Overview, Status};
use crate::theme::Tokens;
use crate::widgets::kind_badge;

/// Renders the project tree sidebar content.
#[allow(clippy::too_many_arguments)]
pub fn panel(
    ui: &mut Ui,
    tokens: &Tokens,
    overview: &Overview,
    selection: &Selection,
    file_name: Option<&str>,
    dirty: bool,
    actions: &mut Vec<Action>,
) {
    let c = &tokens.colors;

    // Header
    let header = egui::Panel::top("tree-header")
        .frame(tokens.panel_frame(c.panel_alt))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Project")
                        .strong()
                        .size(tokens.font.heading)
                        .color(c.text.color()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let counts = format!(
                        "{} · {}",
                        overview.worksheets.len(),
                        overview.analyses.len()
                    );
                    ui.label(
                        RichText::new(counts)
                            .size(tokens.font.small)
                            .color(c.text_muted.color()),
                    );
                });
            });

            let marker = if dirty { " *" } else { "" };
            let title = match file_name {
                Some(file) => format!("{}{marker}  ({file})", overview.name),
                None => format!("{}{marker}", overview.name),
            };
            ui.label(
                RichText::new(title)
                    .size(tokens.font.small)
                    .color(c.text_muted.color()),
            );

            let stale = overview
                .analyses
                .iter()
                .filter(|a| a.status.is_stale())
                .count();
            if stale > 0 {
                ui.label(
                    RichText::new(format!("{stale} analysis result(s) out of date"))
                        .size(tokens.font.small)
                        .color(c.stale.color()),
                );
            }
        });
    let hr = header.response.rect;
    ui.painter().hline(
        hr.x_range(),
        hr.bottom(),
        Stroke::new(tokens.stroke.thin, c.border.color()),
    );

    // Footer pinned cleanly to the bottom of the sidebar
    let footer = egui::Panel::bottom("tree-footer")
        .frame(tokens.panel_frame(c.panel_alt))
        .show(ui, |ui| {
            if ui
                .button(RichText::new("+ Type or paste data").color(c.accent.color()))
                .clicked()
            {
                actions.push(Action::OpenEntry);
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = tokens.spacing.small;
                draw_dot(ui, tokens, true, c.ok.color());
                ui.label(
                    RichText::new("Fresh")
                        .size(tokens.font.small)
                        .color(c.text_muted.color()),
                );
                ui.add_space(tokens.spacing.small);
                draw_dot(ui, tokens, true, c.stale.color());
                ui.label(
                    RichText::new("Out of date")
                        .size(tokens.font.small)
                        .color(c.text_muted.color()),
                );
            });
        });
    let fr = footer.response.rect;
    ui.painter().hline(
        fr.x_range(),
        fr.top(),
        Stroke::new(tokens.stroke.thin, c.border.color()),
    );

    egui::CentralPanel::default()
        .frame(tokens.panel_frame(c.panel_alt))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("project-tree-scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if overview.worksheets.is_empty() && overview.analyses.is_empty() {
                        ui.label(
                            RichText::new("No data yet")
                                .size(tokens.font.small)
                                .color(c.text_muted.color()),
                        );
                        ui.add_space(tokens.spacing.small);
                    }

                    let mut placed: Vec<u64> = Vec::new();
                    for w in &overview.worksheets {
                        ui.push_id(("ws", w.id), |ui| {
                            let selected = *selection == Selection::Worksheet(w.id);
                            ui.horizontal(|ui| {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let plus_btn = egui::Button::new(
                                            RichText::new("+").strong().color(c.accent.color()),
                                        )
                                        .small();
                                        egui::containers::menu::MenuButton::from_button(plus_btn)
                                            .ui(ui, |ui| {
                                                if ui
                                                    .button("Non-compartmental analysis (NCA)")
                                                    .clicked()
                                                {
                                                    actions.push(Action::NewAnalysisFor(w.id));
                                                }
                                                if ui.button("Model fit").clicked() {
                                                    actions.push(Action::NewFitFor {
                                                        worksheet: w.id,
                                                        subject: None,
                                                        route: None,
                                                        infusion_duration: None,
                                                        dose: None,
                                                    });
                                                }
                                                if ui.button("XY plot of the data").clicked() {
                                                    actions.push(Action::NewPlotFor(w.id));
                                                }
                                                if ui
                                                    .button("Population fit (all subjects)")
                                                    .clicked()
                                                {
                                                    actions.push(Action::NewPopFitFor(w.id));
                                                }
                                            });
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.x = 5.0;
                                                kind_badge(ui, tokens, "worksheet", selected);
                                                let resp = ui.add(
                                                    egui::Button::selectable(
                                                        selected,
                                                        RichText::new(&w.name)
                                                            .strong()
                                                            .color(c.text.color()),
                                                    )
                                                    .truncate(),
                                                );
                                                if resp.clicked() {
                                                    actions.push(Action::Select(
                                                        Selection::Worksheet(w.id),
                                                    ));
                                                }
                                            },
                                        );
                                    },
                                );
                            });

                            let n_subj = w.subjects.len();
                            let meta = if n_subj > 0 {
                                format!(
                                    "{} row{} · {} subject{}",
                                    w.rows,
                                    if w.rows == 1 { "" } else { "s" },
                                    n_subj,
                                    if n_subj == 1 { "" } else { "s" },
                                )
                            } else {
                                format!("{} × {}", w.rows, w.columns)
                            };
                            ui.horizontal(|ui| {
                                ui.add_space(tokens.size.badge_min_width + tokens.spacing.small);
                                ui.label(
                                    RichText::new(meta)
                                        .size(tokens.font.small)
                                        .color(c.text_muted.color()),
                                );
                            });

                            // Direct children belonging to this worksheet
                            let children: Vec<&AnalysisEntry> = overview
                                .analyses
                                .iter()
                                .filter(|a| {
                                    a.worksheet == Some(w.id) && a.source_analysis.is_none()
                                })
                                .collect();
                            if !children.is_empty() {
                                draw_branch(ui, tokens, |ui| {
                                    for child in children {
                                        placed.push(child.id);
                                        draw_analysis_row(ui, tokens, child, selection, actions);
                                        let nested: Vec<&AnalysisEntry> = overview
                                            .analyses
                                            .iter()
                                            .filter(|a| a.source_analysis == Some(child.id))
                                            .collect();
                                        if !nested.is_empty() {
                                            draw_branch(ui, tokens, |ui| {
                                                for leaf in nested {
                                                    placed.push(leaf.id);
                                                    draw_analysis_row(
                                                        ui, tokens, leaf, selection, actions,
                                                    );
                                                }
                                            });
                                        }
                                    }
                                });
                            }
                            ui.add_space(tokens.spacing.small);
                        });
                    }

                    // Standalone analyses (simulations, or derived objects whose source worksheet is gone)
                    let rest: Vec<&AnalysisEntry> = overview
                        .analyses
                        .iter()
                        .filter(|a| !placed.contains(&a.id))
                        .collect();
                    if !rest.is_empty() {
                        if !overview.worksheets.is_empty() {
                            ui.separator();
                            ui.add_space(tokens.spacing.small);
                        }
                        let has_sim = rest.iter().any(|a| a.kind == "simulation");
                        let heading = if has_sim && rest.iter().all(|a| a.kind == "simulation") {
                            "SIMULATIONS"
                        } else {
                            "ANALYSES"
                        };
                        ui.label(
                            RichText::new(heading)
                                .size(tokens.font.small)
                                .strong()
                                .color(c.text_muted.color()),
                        );
                        ui.add_space(tokens.spacing.small);
                        for a in rest {
                            draw_analysis_row(ui, tokens, a, selection, actions);
                        }
                    }
                });
        });
}

/// Indents a block of child rows and paints a crisp `1px` vertical guide line along the left edge.
fn draw_branch(ui: &mut Ui, tokens: &Tokens, body: impl FnOnce(&mut Ui)) {
    let indent = tokens.spacing.tree_indent;
    let line_color = tokens.colors.border.color();
    let start_y = ui.cursor().top();
    let line_x = ui.cursor().left() + 8.0;
    ui.horizontal(|ui| {
        ui.add_space(indent);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            body(ui);
        });
    });
    let end_y = ui.cursor().top() - 2.0;
    if end_y > start_y {
        ui.painter().vline(
            line_x,
            start_y..=end_y,
            Stroke::new(tokens.stroke.thin, line_color),
        );
    }
}

fn draw_dot(ui: &mut Ui, tokens: &Tokens, filled: bool, color: egui::Color32) {
    let radius = tokens.size.marker_small;
    let (rect, _) =
        ui.allocate_exact_size(egui::Vec2::splat(radius * 2.0 + 2.0), egui::Sense::hover());
    if filled {
        ui.painter().circle_filled(rect.center(), radius, color);
    } else {
        ui.painter().circle_stroke(
            rect.center(),
            radius,
            Stroke::new(tokens.stroke.medium, color),
        );
    }
}

fn draw_analysis_row(
    ui: &mut Ui,
    tokens: &Tokens,
    a: &AnalysisEntry,
    selection: &Selection,
    actions: &mut Vec<Action>,
) {
    let c = &tokens.colors;
    let selected = *selection == Selection::Analysis(a.id);
    let stale = a.status.is_stale();
    let (filled, dot_color) = match &a.status {
        Status::Fresh => (true, c.ok.color()),
        Status::Stale { .. } => (true, c.stale.color()),
        Status::NoResult => (false, c.text_muted.color()),
    };
    ui.push_id(("an", a.id), |ui| {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                draw_dot(ui, tokens, filled, dot_color);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    kind_badge(ui, tokens, &a.kind, selected);
                    let text = if stale {
                        RichText::new(&a.label)
                            .size(tokens.font.small)
                            .color(c.stale.color())
                    } else {
                        RichText::new(&a.label)
                            .size(tokens.font.small)
                            .color(c.text.color())
                    };
                    let label_resp = ui.add(egui::Button::selectable(selected, text).truncate());
                    let label_resp = match a.status.sentence() {
                        Some(sentence) => {
                            label_resp.on_hover_text(format!("{}\n{sentence}", a.label))
                        }
                        None => label_resp.on_hover_text(&a.label),
                    };
                    if label_resp.clicked() {
                        actions.push(Action::Select(Selection::Analysis(a.id)));
                    }
                });
            });
        });
        if stale {
            ui.horizontal(|ui| {
                ui.add_space(tokens.size.badge_min_width + tokens.spacing.small);
                ui.label(
                    RichText::new("out of date")
                        .size(tokens.font.small)
                        .color(c.stale.color()),
                );
                if ui.small_button("Run again").clicked() {
                    actions.push(Action::RunAgain(a.id));
                }
            });
        }
    });
}
