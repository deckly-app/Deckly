//! The prototype's own controls: the fixture notice, the variant switcher
//! and the scenario panel. Not part of any design.

use crate::model::{Catalog, Computer, Outcome};
use crate::theme::{TEXT, TEXT_DIM, WARNING, bold, font};
use crate::widgets::{Look, button, floating, segments, text};
use crate::{Cmd, Cx, State};
use eframe::egui::{
    self, Align2, Area, Button, Color32, CornerRadius, Frame, Id, Margin, Order, RichText, Sense,
    Ui, WidgetInfo, WidgetType, vec2,
};
use egui_phosphor::regular as icon;

const PAPER: Color32 = Color32::from_rgb(0xF4, 0xF1, 0xEA);
const INK: Color32 = Color32::from_rgb(0x1B, 0x1C, 0x20);

pub fn fixture_strip(ui: &mut Ui) {
    egui::Panel::top("fixtures")
        .exact_size(26.0)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().fill(Color32::from_rgb(0x3A, 0x2E, 0x14)))
        .show(ui, |ui| {
            ui.painter().text(
                ui.max_rect().center(),
                Align2::CENTER_CENTER,
                format!(
                    "{}  Prototype with made-up listings. Nothing is downloaded, installed or saved.",
                    icon::FLASK
                ),
                font(12.0),
                WARNING,
            );
        });
}

pub fn notice(ctx: &egui::Context, cx: &Cx) {
    let Some((message, _)) = &cx.state.notice else {
        return;
    };
    Area::new(Id::new("notice"))
        .order(Order::Tooltip)
        .anchor(Align2::CENTER_TOP, vec2(0.0, 40.0))
        .show(ctx, |ui| {
            floating(Color32::from_rgb(0x36, 0x38, 0x3D)).show(ui, |ui| {
                ui.set_max_width(560.0);
                ui.label(text(message, 13.0, TEXT));
            });
        });
}

pub fn switcher(ctx: &egui::Context, cx: &mut Cx) {
    if cx.state.scenarios {
        scenarios(ctx, cx);
    }
    Area::new(Id::new("switcher"))
        .order(Order::Tooltip)
        .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -14.0))
        .show(ctx, |ui| {
            Frame::new()
                .fill(PAPER)
                .corner_radius(CornerRadius::same(22))
                .inner_margin(Margin::symmetric(8, 6))
                .shadow(egui::Shadow {
                    offset: [0, 6],
                    blur: 22,
                    spread: 0,
                    color: Color32::from_black_alpha(170),
                })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if paper(ui, icon::ARROW_LEFT, "Previous layout").clicked() {
                            cx.state.variant = cx.state.variant.previous();
                        }
                        let (rect, _) = ui.allocate_exact_size(vec2(140.0, 30.0), Sense::hover());
                        ui.painter().text(
                            rect.center(),
                            Align2::CENTER_CENTER,
                            cx.state.variant.title(),
                            bold(13.0),
                            INK,
                        );
                        if paper(ui, icon::ARROW_RIGHT, "Next layout").clicked() {
                            cx.state.variant = cx.state.variant.next();
                        }
                        ui.add_space(6.0);
                        let label = format!("{}  Scenarios", icon::FLASK);
                        if paper(ui, &label, "Try offline, failures and other computers").clicked()
                        {
                            cx.state.scenarios = !cx.state.scenarios;
                        }
                    });
                });
        });
}

fn paper(ui: &mut Ui, label: &str, hover: &str) -> egui::Response {
    let r = ui
        .add(
            Button::new(RichText::new(label).font(font(13.0)).color(INK))
                .fill(Color32::from_rgb(0xE0, 0xDB, 0xCF))
                .corner_radius(CornerRadius::same(15))
                .min_size(vec2(32.0, 30.0)),
        )
        .on_hover_text(hover);
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, hover));
    r
}

fn scenarios(ctx: &egui::Context, cx: &mut Cx) {
    Area::new(Id::new("scenarios"))
        .order(Order::Tooltip)
        .anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -70.0))
        .show(ctx, |ui| {
            floating(Color32::from_rgb(0x2B, 0x29, 0x24)).show(ui, |ui| {
                ui.set_width(380.0);
                ui.spacing_mut().item_spacing.y = 7.0;
                let w = 380.0;
                ui.label(text("Catalog", 12.0, TEXT_DIM));
                let options = Catalog::ALL.map(|c| (c, c.name()));
                if let Some(c) = segments(ui, "catalog", cx.model.catalog, &options, w) {
                    cx.send(Cmd::Catalog(c));
                }
                ui.label(text("The next install or update", 12.0, TEXT_DIM));
                let options = Outcome::ALL.map(|o| (o, o.name()));
                if let Some(o) = segments(ui, "outcome", cx.model.next, &options, w) {
                    cx.send(Cmd::NextJob(o));
                }
                ui.label(text("This computer", 12.0, TEXT_DIM));
                let options = Computer::ALL.map(|c| (c, c.short()));
                if let Some(c) = segments(ui, "computer", cx.model.computer, &options, w) {
                    cx.send(Cmd::Computer(c));
                }
                ui.label(text("Simulation speed", 12.0, TEXT_DIM));
                let options = [
                    (0.0, "Paused"),
                    (0.25, "Slow"),
                    (1.0, "Normal"),
                    (4.0, "Fast"),
                ];
                if let Some(s) = segments(ui, "speed", cx.state.speed, &options, w) {
                    cx.state.speed = s;
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if cx.state.closed {
                        if button(
                            ui,
                            Look::Quiet,
                            "",
                            "Reopen Marketplace",
                            vec2(0.0, 30.0),
                            true,
                        )
                        .clicked()
                        {
                            cx.state.closed = false;
                        }
                    } else if button(
                        ui,
                        Look::Quiet,
                        "",
                        "Close Marketplace",
                        vec2(0.0, 30.0),
                        true,
                    )
                    .on_hover_text("Shows a stand-in for the editor. The queue keeps running.")
                    .clicked()
                    {
                        cx.state.closed = true;
                        cx.state.dialog = None;
                    }
                    if button(ui, Look::Quiet, "", "Start over", vec2(0.0, 30.0), true).clicked() {
                        cx.send(Cmd::Reset);
                    }
                });
                ui.add_space(2.0);
                ui.separator();
                ui.label(text(state_line(cx.state, cx), 11.0, TEXT_DIM));
                // Always four lines, so the controls stay where they are.
                let mut log = cx.model.log.iter().rev();
                for _ in 0..4 {
                    let entry = log.next().map_or(" ", |e| e.as_str());
                    ui.add(egui::Label::new(text(entry, 11.0, TEXT)).truncate());
                }
            });
        });
}

/// The shared state in words, to see what an action changed.
fn state_line(state: &State, cx: &Cx) -> String {
    let m = cx.model;
    format!(
        "{}, {} installed, {} updates, {} jobs, {} running. Selected: {}.",
        state.view.name(),
        m.installed.len(),
        m.update_count(),
        m.jobs.len(),
        m.active_jobs(),
        state.selected.map_or("none", crate::model::name),
    )
}
