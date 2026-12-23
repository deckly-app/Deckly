//! B, Split view: a dense list and everything about the selected plugin
//! beside it. The same two columns serve all three views.

use crate::art;
use crate::dialogs::variant_b_list;
use crate::model::{self, Installed, Plugin};
use crate::theme::{
    CANVAS, CHEVRON, LIST, LIST_HEADER, LIST_HOVER, TEXT, TEXT_DIM, WARNING, bold, font,
};
use crate::widgets::{
    self, DEEP, LINE, LINK, Look, PRIMARY, area, button, count, line, offer, paint_text, para,
    status, strong, text,
};
use crate::{Cmd, Cx, Dialog, View};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Frame, Key, Layout, Margin, Modifiers, Rect,
    ScrollArea, Sense, Ui, UiBuilder, Vec2, pos2, vec2,
};
use egui_phosphor::regular as icon;

/// One heading and its plugins.
type Group = (String, Vec<&'static Plugin>);

pub fn show(ui: &mut Ui, cx: &mut Cx) {
    let window = ui.available_width();
    let groups = groups(cx);
    let flat: Vec<&'static Plugin> = groups.iter().flat_map(|(_, l)| l.iter().copied()).collect();
    // Something is always selected; the shared state changes on a click.
    let current = flat
        .iter()
        .copied()
        .find(|p| Some(p.id) == cx.state.selected)
        .or_else(|| flat.first().copied());
    keys(ui, cx, &flat, current);

    egui::Panel::left("b-list")
        .exact_size(variant_b_list(window))
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().fill(LIST))
        .show(ui, |ui| list(ui, cx, &groups, current));
    egui::CentralPanel::no_frame()
        .frame(Frame::new().fill(CANVAS))
        .show(ui, |ui| match current {
            Some(p) => details(ui, cx, p),
            None => {
                Frame::new().inner_margin(Margin::same(28)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if !widgets::catalog_state(ui, cx) || cx.state.view == View::Installed {
                        empty(ui, cx);
                    }
                });
            }
        });
}

fn empty(ui: &mut Ui, cx: &mut Cx) {
    match cx.state.view {
        View::Updates => widgets::placeholder(
            ui,
            Some(icon::CHECK_CIRCLE),
            "Everything is up to date",
            "Deckly looks for updates once a day.",
            |_| {},
        ),
        _ => {
            let (_, hidden) = cx.model.listings(&cx.state.query, cx.state.category, false);
            widgets::no_results(ui, cx, hidden);
        }
    }
}

/// Up and down move the selection, like in a file list.
fn keys(ui: &Ui, cx: &mut Cx, flat: &[&'static Plugin], current: Option<&'static Plugin>) {
    if ui.ctx().text_edit_focused() || cx.state.dialog.is_some() {
        return;
    }
    let at = flat
        .iter()
        .position(|p| Some(p.id) == current.map(|c| c.id))
        .unwrap_or(0);
    let (up, down) = ui.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::ArrowUp),
            i.consume_key(Modifiers::NONE, Key::ArrowDown),
        )
    });
    let to = match (up, down) {
        (true, false) => at.saturating_sub(1),
        (false, true) => at + 1,
        _ => return,
    };
    if let Some(p) = flat.get(to) {
        cx.send(Cmd::Open(p.id));
    }
}

fn groups(cx: &Cx) -> Vec<Group> {
    let (model, state) = (cx.model, &cx.state);
    let find = |id: &str| model::plugin(id).filter(|p| model::search(p, &state.query).is_some());
    let mut out: Vec<Group> = match state.view {
        View::Discover => {
            let (list, _) = model.listings(&state.query, state.category, state.unavailable);
            model::Category::ALL
                .into_iter()
                .map(|c| {
                    let of = list.iter().copied().filter(|p| p.category == c).collect();
                    (c.name().to_owned(), of)
                })
                .collect()
        }
        View::Installed => {
            let mut stopped = Vec::new();
            let mut on = Vec::new();
            let mut off = Vec::new();
            for i in &model.installed {
                let Some(p) = find(i.id) else { continue };
                if model.revoked(i).is_some() {
                    stopped.push(p);
                } else if i.enabled {
                    on.push(p);
                } else {
                    off.push(p);
                }
            }
            vec![
                ("Stopped by Deckly".into(), stopped),
                ("On".into(), on),
                ("Off".into(), off),
            ]
        }
        View::Updates => {
            let plan = model.plan();
            let of = |ids: &[&'static str]| ids.iter().filter_map(|id| find(id)).collect();
            let excluded = plan
                .excluded
                .iter()
                .filter_map(|(id, _)| find(id))
                .collect();
            let done: Vec<_> = model
                .jobs
                .iter()
                .filter(|j| j.update && j.stage == model::Stage::Done)
                .filter_map(|j| find(j.id))
                .collect();
            vec![
                ("Ready".into(), of(&plan.routine)),
                ("Needs your review".into(), of(&plan.review)),
                ("Updated".into(), done),
                ("Not updated by the Marketplace".into(), excluded),
            ]
        }
    };
    out.retain(|(_, l)| !l.is_empty());
    out
}

fn list(ui: &mut Ui, cx: &mut Cx, groups: &[Group], current: Option<&'static Plugin>) {
    let width = ui.available_width();
    Frame::new()
        .fill(LIST_HEADER)
        .inner_margin(Margin::symmetric(14, 14))
        .show(ui, |ui| {
            ui.set_width(width - 28.0);
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                art::logo(cx.art, ui.painter(), rect);
                ui.label(strong("Deckly Marketplace", 14.0));
            });
            tabs(ui, cx);
            widgets::search(
                ui,
                cx,
                width - 28.0,
                match cx.state.view {
                    View::Discover => "Search plugins and actions",
                    _ => "Search this list",
                },
            );
            match cx.state.view {
                View::Discover => filters(ui, cx),
                View::Installed => {}
                View::Updates => update_all(ui, cx),
            }
        });
    if !cx.model.jobs.is_empty() {
        egui::Panel::bottom("b-queue")
            .exact_size(widgets::queue_height(cx.model, 220.0) + 8.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(DEEP).inner_margin(Margin::same(14)))
            .show(ui, |ui| {
                ui.label(text(widgets::queue_title(cx.model), 12.0, TEXT_DIM));
                ui.add_space(6.0);
                ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| widgets::queue(ui, cx));
            });
    }
    ScrollArea::vertical()
        .id_salt(("b-list", cx.state.view.name()))
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if groups.is_empty() {
                ui.add_space(24.0);
                ui.vertical_centered(|ui| ui.label(text("Nothing to list", 13.0, TEXT_DIM)));
            }
            for (title, plugins) in groups {
                let (rect, _) = ui.allocate_exact_size(vec2(width, 30.0), Sense::hover());
                ui.painter().text(
                    rect.left_center() + vec2(16.0, 3.0),
                    Align2::LEFT_CENTER,
                    title,
                    font(12.0),
                    TEXT_DIM,
                );
                for p in plugins {
                    row(ui, cx, p, current.is_some_and(|c| c.id == p.id));
                }
            }
            ui.add_space(30.0);
        });
}

fn tabs(ui: &mut Ui, cx: &mut Cx) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(9), DEEP);
    let w = rect.width() / 3.0;
    for (n, view) in View::ALL.into_iter().enumerate() {
        let r = Rect::from_min_size(rect.min + vec2(w * n as f32, 0.0), vec2(w, rect.height()));
        let on = cx.state.view == view;
        let resp = area(
            ui,
            r.shrink(2.0),
            ui.id().with(("tab", n)),
            view.name(),
            on,
            8,
        );
        if on {
            ui.painter()
                .rect_filled(r.shrink(3.0), CornerRadius::same(7), LINE);
        }
        let color = if on || resp.hovered() { TEXT } else { TEXT_DIM };
        let updates = if view == View::Updates {
            cx.model.update_count()
        } else {
            0
        };
        let shift = if updates > 0 { 10.0 } else { 0.0 };
        let label = ui.painter().text(
            r.center() - vec2(shift, 0.0),
            Align2::CENTER_CENTER,
            view.name(),
            if on { bold(12.0) } else { font(12.0) },
            color,
        );
        count(ui, pos2(label.right() + 16.0, r.center().y), updates);
        if resp.clicked() {
            cx.send(Cmd::View(view));
        }
    }
}

fn filters(ui: &mut Ui, cx: &mut Cx) {
    ui.horizontal(|ui| {
        let label = cx.state.category.map_or("All categories", |c| c.name());
        egui::ComboBox::from_id_salt("b-category")
            .selected_text(text(label, 12.0, TEXT))
            .width(140.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut cx.state.category, None, "All categories");
                for c in cx.model.categories(cx.state.unavailable) {
                    ui.selectable_value(&mut cx.state.category, Some(c), c.name());
                }
            });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            widgets::unavailable_switch(ui, cx);
        });
    });
}

fn update_all(ui: &mut Ui, cx: &mut Cx) {
    let n = cx.model.plan().routine.len();
    if n == 0 {
        return;
    }
    let ready = cx.model.active_jobs() == 0 && cx.model.catalog_block().is_none();
    let label = if n == 1 {
        "Update 1 plugin…".into()
    } else {
        format!("Update all {n}…")
    };
    let size = vec2(ui.available_width(), 34.0);
    if button(
        ui,
        Look::Primary,
        icon::ARROWS_CLOCKWISE,
        &label,
        size,
        ready,
    )
    .clicked()
    {
        cx.send(Cmd::Dialog(Dialog::UpdateAll));
    }
}

fn row(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin, on: bool) {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 54.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let click = area(ui, rect, r.id.with(p.id), p.name, on, 0);
    if on {
        ui.painter().rect_filled(
            rect,
            CornerRadius::ZERO,
            Color32::from_rgb(0x2B, 0x3C, 0x57),
        );
        let mut edge = rect;
        edge.set_width(3.0);
        ui.painter().rect_filled(edge, CornerRadius::ZERO, PRIMARY);
        if ui.input(|i| i.key_pressed(Key::ArrowDown) || i.key_pressed(Key::ArrowUp)) {
            ui.scroll_to_rect(rect, None);
        }
    } else if click.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, LIST_HOVER);
    }
    let icon_rect =
        Rect::from_center_size(pos2(rect.left() + 34.0, rect.center().y), Vec2::splat(36.0));
    cx.art.icon(ui.painter(), icon_rect, p);
    let left = rect.left() + 64.0;
    let (mark, color) = mark(cx, p);
    let marked = ui.painter().text(
        pos2(rect.right() - 14.0, rect.center().y),
        Align2::RIGHT_CENTER,
        &mark,
        font(12.0),
        color,
    );
    let right = marked.left() - 10.0;
    let at = |y: f32| {
        Rect::from_min_max(
            pos2(left, rect.top() + y),
            pos2(right, rect.top() + y + 18.0),
        )
    };
    paint_text(ui, at(9.0), p.name, bold(13.0), TEXT, 1);
    let action = model::search(p, &cx.state.query).flatten();
    let (sub, color) = match (cx.state.view, cx.model.installed(p.id), action) {
        (_, _, Some(a)) => (format!("Has the action {a}"), LINK),
        (View::Installed, Some(i), _) => status(cx, i),
        (View::Updates, Some(_), _) if !p.review.is_empty() => (widgets::review_short(p), WARNING),
        (View::Updates, Some(i), _) if i.version != p.version => {
            (format!("{} to {}", i.version, p.version), TEXT_DIM)
        }
        _ if p.badge == model::Badge::Deckly => (p.publisher.to_owned(), TEXT_DIM),
        _ => (format!("{}, Community", p.publisher), TEXT_DIM),
    };
    paint_text(ui, at(29.0), &sub, font(11.0), color, 1);
    if click.clicked() {
        cx.send(Cmd::Open(p.id));
    }
}

/// The short state at the end of a row.
fn mark(cx: &Cx, p: &Plugin) -> (String, Color32) {
    use crate::theme::{DANGER, SUCCESS};
    use model::Offer;
    match cx.model.offer(p) {
        Offer::Install => (icon::CARET_RIGHT.into(), CHEVRON),
        Offer::Update => ("Update".into(), LINK),
        Offer::Review => ("Review".into(), WARNING),
        Offer::Working => {
            let p = cx.model.job(p.id).map_or(0.0, model::Job::progress);
            (format!("{:.0}%", p * 100.0), LINK)
        }
        Offer::Failed(_) => ("Failed".into(), WARNING),
        Offer::Installed => ("Installed".into(), SUCCESS),
        Offer::Own(model::Source::Development) => ("Linked".into(), TEXT_DIM),
        Offer::Own(_) => ("From file".into(), TEXT_DIM),
        Offer::Revoked(_) => ("Blocked".into(), DANGER),
        Offer::Unavailable(_) => ("Unavailable".into(), TEXT_DIM),
    }
}

fn details(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin) {
    // The heading and its button stay put while the rest scrolls.
    egui::Panel::top("b-head")
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().inner_margin(Margin {
            left: 28,
            right: 28,
            top: 22,
            bottom: 16,
        }))
        .show(ui, |ui| {
            if cx.model.catalog == model::Catalog::Offline {
                widgets::catalog_state(ui, cx);
            }
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(64.0), Sense::hover());
                cx.art.icon(ui.painter(), rect, p);
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 180.0).max(80.0));
                    let size = if p.name.len() > 34 { 16.0 } else { 23.0 };
                    ui.add(egui::Label::new(strong(p.name, size)).wrap());
                    ui.horizontal(|ui| {
                        widgets::badge(ui, p.badge);
                        line(
                            ui,
                            text(
                                widgets::publisher(p, cx.model.installed(p.id)),
                                12.0,
                                TEXT_DIM,
                            ),
                        );
                    });
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    offer(ui, cx, p, vec2(150.0, 38.0));
                });
            });
        });
    ScrollArea::vertical()
        .id_salt(("b-details", p.id))
        .auto_shrink(false)
        .show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin::symmetric(28, 4))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    widgets::explain(ui, cx, p);
                    let model = cx.model;
                    if let Some(i) = model.installed(p.id) {
                        installed(ui, cx, i);
                    }
                    if cx.state.view == View::Updates {
                        update(ui, cx, p);
                    }
                    para(ui, p.about, 14.0, TEXT);
                    ui.add_space(12.0);
                    strip(ui, cx, p);
                    rule(ui);
                    part(ui, "Actions", |ui| {
                        for a in p.actions {
                            ui.add(egui::Label::new(text(a.name, 13.0, TEXT)).wrap());
                            para(ui, a.about, 12.0, TEXT_DIM);
                            ui.add_space(4.0);
                        }
                    });
                    rule(ui);
                    part(ui, "What it uses", |ui| widgets::access(ui, p));
                    rule(ui);
                    if cx.state.view != View::Updates {
                        part(ui, "What's new", |ui| widgets::notes(ui, p, 3));
                        rule(ui);
                    }
                    part(ui, "Details", |ui| {
                        widgets::fact_rows(ui, p, cx.model.installed(p.id));
                        if let Some(d) = p.disclosure {
                            ui.add_space(4.0);
                            para(ui, d, 12.0, TEXT_DIM);
                        }
                    });
                    rule(ui);
                    part(ui, "Links", |ui| widgets::links(ui, cx, p));
                    widgets::end(ui);
                });
        });
}

/// A label in a left column and its content beside it.
fn part(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    let full = ui.available_width();
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(vec2(116.0, 20.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(116.0);
            ui.label(strong(title, 13.0));
        });
        ui.vertical(|ui| {
            ui.set_width(full - 116.0 - 8.0);
            add(ui);
        });
    });
}

fn rule(ui: &mut Ui) {
    ui.add_space(10.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, LINE);
    ui.add_space(10.0);
}

/// The actions as a single row of keys.
fn strip(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin) {
    let (gap, count) = (8.0, p.actions.len().max(5) as f32);
    let key = ((ui.available_width() - gap * (count - 1.0)) / count).min(72.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), key), Sense::hover());
    for (n, a) in p.actions.iter().enumerate() {
        let k = Rect::from_min_size(
            rect.min + vec2(n as f32 * (key + gap), 0.0),
            Vec2::splat(key),
        );
        let r = area(ui, k, ui.id().with(("strip", p.id, n)), a.name, false, 9);
        cx.art.key(ui.painter(), k, p, n, cx.state.presses(p.id, n));
        if r.on_hover_text(a.name).clicked() {
            cx.send(Cmd::PressKey(p.id, n));
        }
    }
}

fn installed(ui: &mut Ui, cx: &mut Cx, i: &Installed) {
    Frame::new()
        .fill(LIST_HEADER)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 8))
        .show(ui, |ui| {
            let (rect, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
            let (label, color) = status(cx, i);
            let to = rect.right() - 230.0;
            paint_text(
                ui,
                Rect::from_min_max(
                    pos2(rect.left(), rect.center().y - 8.0),
                    pos2(to, rect.bottom()),
                ),
                &label,
                font(13.0),
                color,
                1,
            );
            widgets::place(
                ui,
                UiBuilder::new()
                    .max_rect(Rect::from_min_max(pos2(to, rect.top()), rect.max))
                    .layout(Layout::right_to_left(Align::Center)),
                |ui| {
                    widgets::manage(ui, cx, i);
                    if let Some(v) = cx.model.rollback_target(i.id)
                        && button(
                            ui,
                            Look::Quiet,
                            "",
                            &format!("Go back to {v}"),
                            vec2(0.0, 28.0),
                            true,
                        )
                        .clicked()
                    {
                        cx.send(Cmd::RollBack(i.id));
                    }
                },
            );
            if cx.state.view == View::Installed {
                for key in i.keys {
                    ui.label(text(
                        format!("{}  {key}", icon::SQUARES_FOUR),
                        12.0,
                        TEXT_DIM,
                    ));
                }
            }
        });
    ui.add_space(14.0);
}

/// In Updates the changes come before the description.
fn update(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin) {
    widgets::summary(ui, cx);
    ui.add_space(6.0);
    if cx.model.update_for(p.id).is_some() && !p.review.is_empty() {
        ui.label(strong("Review before updating", 15.0));
        ui.add_space(4.0);
        widgets::review(ui, p);
        ui.add_space(6.0);
    }
    ui.label(strong("What's new", 15.0));
    ui.add_space(4.0);
    widgets::notes(ui, p, 3);
    rule(ui);
}
