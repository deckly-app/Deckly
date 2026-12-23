//! A stand-in for the editor's Plugins tab and Preferences, shown while the
//! Marketplace is closed. It shows the way in, the update count and that the
//! queue keeps running. Not a proposal for the editor itself.

use crate::model::{self, Offer};
use crate::theme::{CANVAS, LIST, LIST_HEADER, TEXT, TEXT_DIM};
use crate::widgets::{self, Look, button, count, line, para, status, strong, switch, text};
use crate::{Cx, View};
use eframe::egui::{self, CornerRadius, Frame, Margin, ScrollArea, Sense, Ui, Vec2, vec2};
use egui_phosphor::regular as icon;

pub fn show(ui: &mut Ui, cx: &mut Cx) {
    egui::Panel::right("stub-plugins")
        .exact_size(320.0)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().fill(LIST).inner_margin(Margin::same(18)))
        .show(ui, |ui| plugins(ui, cx));
    egui::CentralPanel::no_frame()
        .frame(Frame::new().fill(CANVAS).inner_margin(Margin::same(40)))
        .show(ui, |ui| preferences(ui, cx));
}

fn plugins(ui: &mut Ui, cx: &mut Cx) {
    ui.label(strong("Plugins", 15.0));
    ui.add_space(8.0);
    let updates = cx.model.update_count();
    let r = button(
        ui,
        Look::Primary,
        icon::PUZZLE_PIECE,
        "Open Marketplace",
        vec2(ui.available_width(), 38.0),
        true,
    );
    if r.clicked() {
        cx.state.closed = false;
    }
    ui.horizontal(|ui| {
        if button(
            ui,
            Look::Quiet,
            icon::DOWNLOAD_SIMPLE,
            "Add File…",
            vec2(0.0, 28.0),
            true,
        )
        .clicked()
        {
            cx.send(crate::Cmd::Link("a file dialog".into()));
        }
        if updates > 0 {
            let label = if updates == 1 {
                "1 update".into()
            } else {
                format!("{updates} updates")
            };
            if button(
                ui,
                Look::Bare,
                icon::ARROWS_CLOCKWISE,
                &label,
                vec2(0.0, 28.0),
                true,
            )
            .clicked()
            {
                cx.state.closed = false;
                cx.state.view = View::Updates;
                cx.state.selected = None;
            }
        }
    });
    ui.add_space(10.0);
    if !cx.model.jobs.is_empty() {
        Frame::new()
            .fill(LIST_HEADER)
            .corner_radius(CornerRadius::same(9))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.label(text(widgets::queue_title(cx.model), 12.0, TEXT_DIM));
                ui.add_space(6.0);
                widgets::queue(ui, cx);
            });
        ui.add_space(10.0);
    }
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let model = cx.model;
        for i in &model.installed {
            let Some(p) = model::plugin(i.id) else {
                continue;
            };
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                cx.art.icon(ui.painter(), rect, p);
                if matches!(model.offer(p), Offer::Update | Offer::Review) {
                    count(ui, rect.right_top(), 1);
                }
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    line(ui, strong(format!("{}  {}", p.name, i.version), 13.0));
                    let (label, color) = status(cx, i);
                    line(ui, text(label, 11.0, color));
                });
            });
            ui.add_space(8.0);
        }
    });
}

fn preferences(ui: &mut Ui, cx: &mut Cx) {
    ui.set_max_width(440.0);
    ui.label(strong("The Marketplace window is closed", 19.0));
    para(
        ui,
        "This stands in for Deckly's editor. Running downloads and updates continue, and the result is there when you open the window again.",
        13.0,
        TEXT_DIM,
    );
    ui.add_space(24.0);
    ui.label(strong("Preferences: Plugins", 15.0));
    ui.add_space(6.0);
    let prefs = &mut cx.state.prefs;
    for (on, label, hint) in [
        (
            &mut prefs.check_daily,
            "Check for updates every day",
            "Security notices arrive even when this is off.",
        ),
        (
            &mut prefs.notify,
            "Tell me about new updates",
            "Deckly never installs one by itself.",
        ),
        (
            &mut prefs.keep_previous,
            "Keep one previous version",
            "Lets you go back after an update.",
        ),
    ] {
        ui.horizontal(|ui| {
            if switch(ui, *on, label, true).clicked() {
                *on = !*on;
            }
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(text(label, 13.0, TEXT));
                ui.label(text(hint, 12.0, TEXT_DIM));
            });
        });
        ui.add_space(8.0);
    }
    if button(
        ui,
        Look::Quiet,
        "",
        "Clear download cache (12 MB)",
        vec2(0.0, 32.0),
        true,
    )
    .clicked()
    {
        cx.send(crate::Cmd::Say(
            "Prototype: this would delete downloaded packages. Installed plugins stay.".into(),
        ));
    }
}
