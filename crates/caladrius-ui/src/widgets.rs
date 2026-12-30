//! Small controls shared by the analysis pages: a combo box that reports the new choice, a
//! threshold that can be switched off, a titled section, the units line and the error box.

use egui::{RichText, Ui};

use crate::model::WorksheetInfo;
use crate::theme::Tokens;

pub fn combo(ui: &mut Ui, id: &str, current: &str, choices: &[(&str, &str)]) -> Option<String> {
    let shown = choices
        .iter()
        .find(|(v, _)| *v == current)
        .map_or(current, |(_, l)| *l);
    let mut chosen = None;
    egui::ComboBox::from_id_salt(id)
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

/// A threshold that can be switched off: a checkbox and a number. Returns the new setting when it
/// changed (`Some(None)` for off).
pub fn threshold(
    ui: &mut Ui,
    label: &str,
    current: Option<f64>,
    when_on: f64,
    range: std::ops::RangeInclusive<f64>,
    speed: f64,
) -> Option<Option<f64>> {
    let mut changed = None;
    ui.horizontal(|ui| {
        let mut on = current.is_some();
        if ui.checkbox(&mut on, label).changed() {
            changed = Some(on.then_some(current.unwrap_or(when_on)));
        }
        if let Some(mut value) = current
            && ui
                .add(egui::DragValue::new(&mut value).range(range).speed(speed))
                .changed()
        {
            changed = Some(Some(value));
        }
    });
    changed
}

/// A number field with its unit written in it (`1 h`), so a quantity is never a bare number.
/// The value is shown as typed (exactly); an empty unit shows the number alone.
pub fn unit_field(
    ui: &mut Ui,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    unit: &str,
) -> bool {
    let speed = (value.abs() * 0.05).max(1.0e-6);
    let mut field = egui::DragValue::new(value)
        .range(range)
        .speed(speed)
        .custom_formatter(|n, _| crate::fmt::exact(n))
        .custom_parser(crate::fmt::parse_number);
    if !unit.is_empty() {
        field = field.suffix(format!(" {unit}"));
    }
    ui.add(field).changed()
}

pub fn section(ui: &mut Ui, tokens: &Tokens, title: &str, body: impl FnOnce(&mut Ui)) {
    ui.add_space(tokens.spacing.medium);
    ui.label(
        RichText::new(title)
            .size(tokens.font.heading)
            .color(tokens.colors.text.color()),
    );
    ui.separator();
    body(ui);
}

pub fn units_line(ui: &mut Ui, tokens: &Tokens, info: &WorksheetInfo) {
    let unit = |role: &str| info.unit_of(role).unwrap_or("not set").to_owned();
    ui.label(
        RichText::new(format!(
            "Units: time {}, concentration {}, dose {}",
            unit("time"),
            unit("concentration"),
            unit("dose")
        ))
        .color(tokens.colors.text_muted.color()),
    );
}

pub fn error_box(ui: &mut Ui, tokens: &Tokens, text: &str) {
    let c = &tokens.colors;
    tokens.banner_frame(c.panel_alt, c.error).show(ui, |ui| {
        ui.label(RichText::new(text).color(c.error.color()));
    });
}

/// The banner of a result that no longer matches its inputs, with the button to run it again.
pub fn stale_banner(
    ui: &mut Ui,
    tokens: &Tokens,
    status: &crate::model::Status,
    analysis: Option<u64>,
    actions: &mut Vec<crate::app::Action>,
) {
    let c = &tokens.colors;
    let Some(sentence) = status.sentence() else {
        return;
    };
    tokens
        .banner_frame(c.stale_background, c.stale)
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(sentence).strong().color(c.stale.color()));
                if let Some(id) = analysis
                    && ui.add(tokens.primary_button("Run again")).clicked()
                {
                    actions.push(crate::app::Action::RunAgain(id));
                }
            });
        });
}

/// Compact monospace badge identifying the kind of an object in the project tree.
pub fn kind_badge(ui: &mut Ui, tokens: &Tokens, kind: &str, active: bool) -> egui::Response {
    let label = match kind {
        "worksheet" => "DATA",
        "plot" => "PLOT",
        "nca" => "NCA",
        "fit" => "PK",
        "pop_fit" => "POP",
        "pop_nca" => "PNCA",
        "simulation" => "SIM",
        _ => "OBJ",
    };
    let c = &tokens.colors;
    let (stroke_color, text_color) = if active {
        (c.accent, c.accent.color())
    } else {
        (c.border, c.text_muted.color())
    };
    tokens
        .badge_frame(stroke_color)
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                tokens.badge_inner_size(),
                egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(label)
                                .monospace()
                                .size(tokens.font.small)
                                .strong()
                                .color(text_color),
                        )
                        .selectable(false),
                    );
                },
            );
        })
        .response
}

/// Flat underline tab strip (`panel_alt` background, `1px` bottom border, `2px` accent rule under
/// the active tab). Returns `true` when the selection changed.
pub fn tab_bar<T: Copy + PartialEq>(
    ui: &mut Ui,
    tokens: &Tokens,
    current: &mut T,
    tabs: &[(T, &str)],
) -> bool {
    let c = &tokens.colors;
    let mut changed = false;
    let inner = tokens.tab_bar_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        egui::ScrollArea::horizontal()
            .id_salt(ui.scope_id().with("tab-scroll"))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = tokens.spacing.small * 0.5;
                    for (value, label) in tabs {
                        let active = *current == *value;
                        let text_color = if active {
                            c.text.color()
                        } else {
                            c.text_muted.color()
                        };
                        let text = RichText::new(*label)
                            .size(tokens.font.small)
                            .color(text_color);
                        let text = if active { text.strong() } else { text };
                        let response = ui.add(tokens.tab_button(text, active));
                        if active {
                            let r = response.rect;
                            ui.painter().hline(
                                r.x_range(),
                                r.bottom() - tokens.stroke.thin,
                                egui::Stroke::new(tokens.stroke.thick, c.accent.color()),
                            );
                        }
                        if response.clicked() && !active {
                            *current = *value;
                            changed = true;
                        }
                    }
                });
            });
    });
    let r = inner.response.rect;
    ui.painter().hline(
        r.x_range(),
        r.bottom(),
        egui::Stroke::new(tokens.stroke.thin, c.border.color()),
    );
    changed
}

/// Right-aligned monospace table cell for numeric values.
pub fn num_cell(
    ui: &mut Ui,
    text: impl Into<String>,
    color: egui::Color32,
    strong: bool,
) -> egui::Response {
    let mut rich = RichText::new(text.into()).monospace().color(color);
    if strong {
        rich = rich.strong();
    }
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.label(rich)
    })
    .inner
}

/// Compact section inside the right inspector, separated by a `1px` bottom hairline.
pub fn inspector_section(ui: &mut Ui, tokens: &Tokens, title: &str, body: impl FnOnce(&mut Ui)) {
    let c = &tokens.colors;
    let inner = tokens.section_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).strong().color(c.text.color()));
        ui.add_space(tokens.spacing.small);
        body(ui);
    });
    let r = inner.response.rect;
    ui.painter().hline(
        r.x_range(),
        r.bottom(),
        egui::Stroke::new(tokens.stroke.thin, c.border.color()),
    );
}

/// Single-line quality-threshold row for narrow inspector panels: checkbox + label left, compact
/// numeric field right. Returns the new setting when it changed (`Some(None)` for off).
pub fn compact_threshold(
    ui: &mut Ui,
    tokens: &Tokens,
    label: &str,
    current: Option<f64>,
    when_on: f64,
    range: std::ops::RangeInclusive<f64>,
    speed: f64,
) -> Option<Option<f64>> {
    let mut changed = None;
    ui.horizontal(|ui| {
        let mut on = current.is_some();
        if ui.checkbox(&mut on, label).changed() {
            changed = Some(on.then_some(current.unwrap_or(when_on)));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(mut value) = current
                && ui
                    .add_sized(
                        [tokens.size.short_field_width, tokens.size.row_height],
                        egui::DragValue::new(&mut value).range(range).speed(speed),
                    )
                    .changed()
            {
                changed = Some(Some(value));
            }
        });
    });
    changed
}

/// Flat `panel_alt` header bar with a `1px` bottom hairline, title on the left, controls right.
pub fn pane_header(ui: &mut Ui, tokens: &Tokens, title: &str, right: impl FnOnce(&mut Ui)) {
    let c = &tokens.colors;
    let inner = tokens.pane_bar_frame(c.panel_alt).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).strong().color(c.text.color()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right);
        });
    });
    let r = inner.response.rect;
    ui.painter().hline(
        r.x_range(),
        r.bottom(),
        egui::Stroke::new(tokens.stroke.thin, c.border.color()),
    );
}

/// Non-wrapping monospace cell for horizontally scrollable grids where `Layout::right_to_left`
/// would collide when the table is wider than the viewport.
pub fn mono_cell(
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

/// Balanced default height for a single primary plot, capped so tall windows keep good proportions.
pub fn balanced_plot_height(ui: &Ui, tokens: &Tokens, min_height: f32) -> f32 {
    let target = ui.available_width() * tokens.size.plot_aspect_ratio;
    target.clamp(
        min_height,
        tokens.size.plot_max_default_height.max(min_height),
    )
}

/// Reads the user's dragged plot height override if present, else returns the clamped default.
pub fn resizable_plot_height(
    ui: &Ui,
    id: egui::Id,
    tokens: &Tokens,
    min_height: f32,
    default_height: f32,
) -> f32 {
    let ceiling = tokens.size.plot_max_height.max(min_height);
    if let Some(saved) = ui.data(|d| d.get_temp::<f32>(id)) {
        saved.clamp(min_height, ceiling)
    } else {
        let def_cap = tokens.size.plot_max_default_height.max(min_height);
        default_height.clamp(min_height, def_cap)
    }
}

/// Draggable bottom resize strip under a plot. Drag vertically to resize; double-click to reset.
pub fn plot_resize_handle(
    ui: &mut Ui,
    tokens: &Tokens,
    id: egui::Id,
    current_height: f32,
    min_height: f32,
) {
    let c = &tokens.colors;
    let width = ui.available_width();
    let height = tokens.size.resize_handle_height;
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click_and_drag());
    let response = response.on_hover_text("Drag vertically to resize plot (double-click to reset)");
    let active = response.hovered() || response.dragged();
    if active {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    let line_color = if active {
        c.accent.color()
    } else {
        c.border.color()
    };
    let grip_color = if active {
        c.accent.color()
    } else {
        c.text_muted.color()
    };
    let cy = rect.center().y;
    let cx = rect.center().x;
    let half = tokens.size.resize_grip_width * 0.5;
    ui.painter().hline(
        rect.x_range(),
        cy,
        egui::Stroke::new(tokens.stroke.thin, line_color),
    );
    ui.painter().hline(
        (cx - half)..=(cx + half),
        cy,
        egui::Stroke::new(tokens.stroke.thick, grip_color),
    );
    if response.double_clicked() {
        ui.data_mut(|d| d.remove::<f32>(id));
    } else if response.dragged() {
        let ceiling = tokens.size.plot_max_height.max(min_height);
        let next = (current_height + response.drag_delta().y).clamp(min_height, ceiling);
        ui.data_mut(|d| d.insert_temp(id, next));
    }
}
