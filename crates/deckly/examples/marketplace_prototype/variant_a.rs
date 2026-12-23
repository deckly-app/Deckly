//! A, Storefront: a side bar, large artwork and cards. A plugin opens as
//! its own page.

use crate::art::{self, empty_key, slab};
use crate::fixtures::WEATHER;
use crate::model::{self, Plugin, Stage};
use crate::theme::{LIST, TEXT, TEXT_DIM, bold, font};
use crate::widgets::{
    self, CARD, CARD_HOVER, DEEP, LINE, LINK, Look, area, button, count, line, offer, paint_badge,
    paint_text, para, status, strong, text,
};
use crate::{Cmd, Cx, Dialog, View};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Frame, Layout, Margin, Rect, ScrollArea, Sense,
    Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2, vec2,
};
use egui_phosphor::regular as icon;

const SIDE: f32 = 214.0;

pub fn show(ui: &mut Ui, cx: &mut Cx) {
    egui::Panel::left("a-side")
        .exact_size(SIDE)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            Frame::new()
                .fill(DEEP)
                .inner_margin(Margin::symmetric(12, 18)),
        )
        .show(ui, |ui| side(ui, cx));
    egui::CentralPanel::no_frame()
        .frame(Frame::new().fill(LIST))
        .show(ui, |ui| {
            if let Some(p) = cx.state.selected.and_then(model::plugin) {
                page(ui, cx, p);
                return;
            }
            match cx.state.view {
                View::Discover => discover(ui, cx),
                View::Installed => installed(ui, cx),
                View::Updates => updates(ui, cx),
            }
        });
}

fn side(ui: &mut Ui, cx: &mut Cx) {
    if !cx.model.jobs.is_empty() {
        egui::Panel::bottom("a-queue")
            .exact_size(widgets::queue_height(cx.model, 320.0))
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(CARD)
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(10)),
            )
            .show(ui, |ui| {
                ui.label(text(widgets::queue_title(cx.model), 12.0, TEXT_DIM));
                ui.add_space(6.0);
                ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| widgets::queue(ui, cx));
            });
    }
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
        art::logo(cx.art, ui.painter(), rect);
        ui.add_space(2.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(strong("Deckly", 15.0));
            ui.label(text("Marketplace", 12.0, TEXT_DIM));
        });
    });
    ui.add_space(20.0);
    ui.spacing_mut().item_spacing.y = 3.0;
    for (view, glyph, n) in [
        (View::Discover, icon::STOREFRONT, 0),
        (View::Installed, icon::PUZZLE_PIECE, 0),
        (
            View::Updates,
            icon::ARROWS_CLOCKWISE,
            cx.model.update_count(),
        ),
    ] {
        let on = cx.state.view == view;
        if side_row(ui, glyph, view.name(), on, n) {
            cx.send(Cmd::View(view));
        }
    }
    if cx.state.view == View::Discover {
        let categories = cx.model.categories(cx.state.unavailable);
        if !categories.is_empty() {
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(text("Categories", 12.0, TEXT_DIM));
            });
            ui.add_space(2.0);
        }
        let all = categories.iter().map(|c| Some(*c));
        let options = (!categories.is_empty())
            .then_some(None)
            .into_iter()
            .chain(all);
        for c in options {
            let label = c.map_or("All plugins", |c| c.name());
            let on = cx.state.category == c;
            if side_row(ui, "", label, on, 0) {
                cx.state.category = c;
                cx.state.selected = None;
            }
        }
    }
}

fn side_row(ui: &mut Ui, glyph: &str, label: &str, on: bool, n: usize) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
    let r = area(ui, rect, ui.id().with(("side", label)), label, on, 8);
    if on || r.hovered() {
        let fill = if on { LINE } else { CARD };
        ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
    }
    let color = if on { TEXT } else { Color32::from_gray(0xBE) };
    let mut x = rect.left() + 12.0;
    if !glyph.is_empty() {
        ui.painter().text(
            pos2(x + 9.0, rect.center().y),
            Align2::CENTER_CENTER,
            glyph,
            font(18.0),
            color,
        );
        x += 28.0;
    }
    let id = if on { bold(13.0) } else { font(13.0) };
    ui.painter().text(
        pos2(x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        id,
        color,
    );
    count(ui, pos2(rect.right() - 18.0, rect.center().y), n);
    r.clicked()
}

/// A scrolled page with the same margins everywhere.
fn scroll(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui)) {
    ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink(false)
        .show(ui, |ui| {
            Frame::new()
                .inner_margin(Margin {
                    left: 28,
                    right: 28,
                    top: 20,
                    bottom: 0,
                })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    add(ui);
                    widgets::end(ui);
                });
        });
}

fn discover(ui: &mut Ui, cx: &mut Cx) {
    scroll(ui, "a-discover", |ui| {
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 190.0).min(520.0);
            widgets::search(ui, cx, width, "Search plugins and actions");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                widgets::unavailable_switch(ui, cx);
            });
        });
        ui.add_space(16.0);
        if widgets::catalog_state(ui, cx) {
            return;
        }
        let (list, hidden) =
            cx.model
                .listings(&cx.state.query, cx.state.category, cx.state.unavailable);
        if list.is_empty() {
            widgets::no_results(ui, cx, hidden);
            return;
        }
        let front = cx.state.query.trim().is_empty() && cx.state.category.is_none();
        if front && let Some(p) = list.iter().find(|p| p.id == WEATHER) {
            hero(ui, cx, p);
            ui.add_space(24.0);
        }
        let title = match cx.state.category {
            _ if !front && !cx.state.query.trim().is_empty() => {
                format!("Results for “{}”", cx.state.query.trim())
            }
            Some(c) => c.name().to_owned(),
            None => "More plugins".into(),
        };
        line(ui, strong(title, 17.0));
        ui.add_space(8.0);
        let rest: Vec<_> = list
            .into_iter()
            .filter(|p| !front || p.id != WEATHER)
            .collect();
        cards(ui, cx, &rest);
    });
}

fn hero(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 300.0), Sense::hover());
    let r = area(ui, rect, ui.id().with("hero"), "Weather details", false, 16);
    cx.art
        .scene(ui.painter(), rect, CornerRadius::same(16), p, 0.5);
    // Seven actions on a small deck.
    let (key, gap) = (66.0, 9.0);
    let grid = vec2(4.0 * key + 3.0 * gap, 2.0 * key + gap);
    let body = Rect::from_center_size(
        pos2(rect.right() - 36.0 - grid.x / 2.0 - 16.0, rect.center().y),
        grid + Vec2::splat(32.0),
    );
    slab(ui.painter(), body, 20);
    for n in 0..8 {
        let at = body.min
            + Vec2::splat(16.0)
            + vec2((n % 4) as f32 * (key + gap), (n / 4) as f32 * (key + gap));
        let k = Rect::from_min_size(at, Vec2::splat(key));
        if n < p.actions.len() {
            cx.art.key(ui.painter(), k, p, n, 0);
        } else {
            empty_key(ui.painter(), k);
        }
    }
    let left = Rect::from_min_max(
        rect.min + vec2(32.0, 48.0),
        pos2(body.left() - 24.0, rect.bottom() - 24.0),
    );
    widgets::place(ui, UiBuilder::new().max_rect(left), |ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        widgets::badge(ui, p.badge);
        ui.label(strong(p.name, 40.0).color(Color32::WHITE));
        ui.add_space(2.0);
        para(ui, p.tagline, 15.0, Color32::from_gray(0xEA));
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            offer(ui, cx, p, vec2(132.0, 38.0));
            if button(ui, Look::Quiet, "", "Details", vec2(92.0, 38.0), true).clicked() {
                cx.send(Cmd::Open(p.id));
            }
        });
    });
    if r.clicked() {
        cx.send(Cmd::Open(p.id));
    }
}

fn cards(ui: &mut Ui, cx: &mut Cx, list: &[&'static Plugin]) {
    let gap = 16.0;
    let width = ui.available_width();
    let columns = ((width + gap) / (240.0 + gap)).floor().max(1.0);
    let size = vec2((width - gap * (columns - 1.0)) / columns, 262.0);
    for row in list.chunks(columns as usize) {
        let (rect, _) = ui.allocate_exact_size(vec2(width, size.y), Sense::hover());
        for (n, p) in row.iter().enumerate() {
            let at = rect.min + vec2(n as f32 * (size.x + gap), 0.0);
            card(ui, cx, Rect::from_min_size(at, size), p);
        }
        ui.add_space(gap - ui.spacing().item_spacing.y);
    }
}

fn card(ui: &mut Ui, cx: &mut Cx, rect: Rect, p: &'static Plugin) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let r = area(ui, rect, ui.id().with(("card", p.id)), p.name, false, 12);
    let fill = if r.hovered() { CARD_HOVER } else { CARD };
    ui.painter().rect(
        rect,
        CornerRadius::same(12),
        fill,
        Stroke::new(1.0, if r.has_focus() { LINK } else { LINE }),
        StrokeKind::Inside,
    );
    let mut top = rect.shrink(1.0);
    top.set_height(112.0);
    let radius = CornerRadius {
        nw: 11,
        ne: 11,
        sw: 0,
        se: 0,
    };
    cx.art.scene(ui.painter(), top, radius, p, 0.75);
    let pad = 14.0;
    let icon_rect = Rect::from_min_size(
        pos2(rect.left() + pad, top.bottom() - 24.0),
        Vec2::splat(46.0),
    );
    ui.painter()
        .rect_filled(icon_rect.expand(3.0), CornerRadius::same(14), fill);
    cx.art.icon(ui.painter(), icon_rect, p);
    let inner = rect.width() - pad * 2.0;
    let x = rect.left() + pad;
    paint_badge(
        ui,
        pos2(icon_rect.right() + 10.0, top.bottom() + 7.0),
        p.badge,
    );
    let row = |y: f32, h: f32| Rect::from_min_size(pos2(x, rect.top() + y), vec2(inner, h));
    paint_text(ui, row(145.0, 20.0), p.name, bold(14.0), TEXT, 1);
    let why = model::search(p, &cx.state.query).flatten();
    match why {
        Some(action) => paint_text(
            ui,
            row(166.0, 16.0),
            &format!("Has the action {action}"),
            font(12.0),
            LINK,
            1,
        ),
        None => paint_text(ui, row(166.0, 16.0), p.publisher, font(12.0), TEXT_DIM, 1),
    };
    paint_text(
        ui,
        row(184.0, 34.0),
        p.tagline,
        font(12.0),
        Color32::from_gray(0xC4),
        2,
    );
    let foot = row(222.0, 30.0);
    ui.painter().text(
        foot.left_center(),
        Align2::LEFT_CENTER,
        if p.paid.is_some() {
            "Paid service"
        } else {
            p.category.name()
        },
        font(12.0),
        if p.paid.is_some() {
            crate::theme::WARNING
        } else {
            TEXT_DIM
        },
    );
    let at = Rect::from_min_max(pos2(foot.right() - 126.0, foot.top()), foot.max);
    widgets::place(
        ui,
        UiBuilder::new().max_rect(at).id_salt(("card-offer", p.id)),
        |ui| {
            offer(ui, cx, p, at.size());
        },
    );
    if r.clicked() {
        cx.send(Cmd::Open(p.id));
    }
}

/// A plugin's own page.
fn page(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin) {
    scroll(ui, p.id, |ui| {
        let back = format!("Back to {}", cx.state.view.name());
        if button(
            ui,
            Look::Bare,
            icon::ARROW_LEFT,
            &back,
            vec2(0.0, 30.0),
            true,
        )
        .clicked()
        {
            cx.send(Cmd::Back);
        }
        ui.add_space(4.0);
        if cx.state.view != View::Installed && widgets::catalog_state(ui, cx) {
            return;
        }
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 200.0), Sense::hover());
        cx.art
            .scene(ui.painter(), rect, CornerRadius::same(16), p, 0.6);
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(72.0), Sense::hover());
            cx.art.icon(ui.painter(), rect, p);
            ui.add_space(8.0);
            let button_width = 200.0;
            ui.vertical(|ui| {
                ui.set_width(ui.available_width() - button_width - 24.0);
                let long = p.name.len() > 34;
                ui.add(egui::Label::new(strong(p.name, if long { 18.0 } else { 26.0 })).wrap());
                ui.horizontal(|ui| {
                    widgets::badge(ui, p.badge);
                    line(
                        ui,
                        text(
                            widgets::publisher(p, cx.model.installed(p.id)),
                            13.0,
                            TEXT_DIM,
                        ),
                    );
                });
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                offer(ui, cx, p, vec2(button_width, 40.0));
            });
        });
        ui.add_space(16.0);
        widgets::explain(ui, cx, p);
        let model = cx.model;
        if let Some(i) = model.installed(p.id) {
            installed_bar(ui, cx, i);
        }
        let facts_width = 270.0;
        let full = ui.available_width();
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(full - facts_width - 32.0);
                para(ui, p.about, 14.0, TEXT);
                section(
                    ui,
                    &format!(
                        "{} on your keys",
                        if p.actions.len() == 1 {
                            "1 action".into()
                        } else {
                            format!("{} actions", p.actions.len())
                        }
                    ),
                );
                actions(ui, cx, p);
                section(ui, "Pictures");
                pictures(ui, cx, p);
                section(ui, "What's new");
                widgets::notes(ui, p, 3);
            });
            ui.add_space(24.0);
            ui.vertical(|ui| {
                ui.set_width(facts_width);
                boxed(ui, "What it uses", |ui| widgets::access(ui, p));
                ui.add_space(10.0);
                boxed(ui, "Details", |ui| {
                    for (label, value) in widgets::facts(p, cx.model.installed(p.id)) {
                        ui.label(text(label, 11.0, TEXT_DIM));
                        ui.add(egui::Label::new(text(value, 13.0, TEXT)).wrap());
                        ui.add_space(4.0);
                    }
                    if let Some(d) = p.disclosure {
                        para(ui, d, 12.0, TEXT_DIM);
                    }
                    ui.add_space(4.0);
                    widgets::links(ui, cx, p);
                });
            });
        });
    });
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(20.0);
    ui.label(strong(title, 16.0));
    ui.add_space(6.0);
}

fn boxed(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(CARD)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(strong(title, 14.0));
            ui.add_space(6.0);
            add(ui);
        });
}

fn actions(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin) {
    for (n, a) in p.actions.iter().enumerate() {
        ui.horizontal(|ui| {
            let (rect, r) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::click());
            cx.art
                .key(ui.painter(), rect, p, n, cx.state.presses(p.id, n));
            if r.on_hover_text("Press to preview").clicked() {
                cx.send(Cmd::PressKey(p.id, n));
            }
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.add_space(8.0);
                ui.spacing_mut().item_spacing.y = 3.0;
                ui.add(egui::Label::new(strong(a.name, 13.0)).wrap());
                para(ui, a.about, 12.0, TEXT_DIM);
            });
        });
        ui.add_space(4.0);
    }
}

/// Stand-ins for the publisher's screenshots.
fn pictures(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin) {
    let gap = 12.0;
    let w = (ui.available_width() - gap) / 2.0;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), w * 0.62), Sense::hover());
    let left = Rect::from_min_size(rect.min, vec2(w, rect.height()));
    cx.art
        .scene(ui.painter(), left, CornerRadius::same(10), p, 0.2);
    let shown = p.actions.len().min(3);
    let k = (w * 0.24).min(84.0);
    let total = shown as f32 * k + shown.saturating_sub(1) as f32 * 8.0;
    let body = Rect::from_center_size(left.center(), vec2(total + 24.0, k + 24.0));
    slab(ui.painter(), body, 14);
    for n in 0..shown {
        let at = body.min + vec2(12.0 + n as f32 * (k + 8.0), 12.0);
        cx.art.key(
            ui.painter(),
            Rect::from_min_size(at, Vec2::splat(k)),
            p,
            n,
            1,
        );
    }
    // A sketch of the settings form.
    let right = Rect::from_min_size(left.right_top() + vec2(gap, 0.0), left.size());
    ui.painter()
        .rect_filled(right, CornerRadius::same(10), DEEP);
    let mut y = right.top() + 18.0;
    for (n, a) in p.actions.iter().take(4).enumerate() {
        if y + 22.0 > right.bottom() - 8.0 {
            break;
        }
        let label = Rect::from_min_size(pos2(right.left() + 16.0, y + 4.0), vec2(w * 0.36, 16.0));
        paint_text(ui, label, a.name, font(11.0), TEXT_DIM, 1);
        let field = Rect::from_min_max(
            pos2(right.left() + w * 0.36 + 24.0, y),
            pos2(right.right() - 16.0, y + 22.0),
        );
        ui.painter().rect_filled(field, CornerRadius::same(5), LINE);
        ui.painter().text(
            field.left_center() + vec2(8.0, 0.0),
            Align2::LEFT_CENTER,
            ["Default", "Standard", "Automatic", "On"]
                .get(n)
                .copied()
                .unwrap_or("Default"),
            font(11.0),
            TEXT,
        );
        y += 32.0;
    }
}

fn installed_bar(ui: &mut Ui, cx: &mut Cx, i: &model::Installed) {
    Frame::new()
        .fill(CARD)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(16, 10))
        .show(ui, |ui| {
            widgets::row(ui, 32.0, |ui| {
                widgets::manage(ui, cx, i);
                if let Some(v) = cx.model.rollback_target(i.id)
                    && button(
                        ui,
                        Look::Quiet,
                        icon::ARROW_COUNTER_CLOCKWISE,
                        &format!("Go back to {v}"),
                        vec2(0.0, 30.0),
                        true,
                    )
                    .clicked()
                {
                    cx.send(Cmd::RollBack(i.id));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.set_width(ui.available_width());
                    let (label, color) = status(cx, i);
                    line(ui, text(label, 13.0, color)).on_hover_text(i.keys.join("\n"));
                });
            });
        });
    ui.add_space(16.0);
}

fn installed(ui: &mut Ui, cx: &mut Cx) {
    scroll(ui, "a-installed", |ui| {
        ui.horizontal(|ui| {
            ui.label(strong("Installed", 24.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                widgets::search(ui, cx, 280.0, "Search installed plugins");
            });
        });
        ui.add_space(12.0);
        widgets::revoked_notice(ui, cx, None);
        let model = cx.model;
        let mut any = false;
        for i in &model.installed {
            let Some(p) =
                model::plugin(i.id).filter(|p| model::search(p, &cx.state.query).is_some())
            else {
                continue;
            };
            any = true;
            let row = row(ui, cx, p, |ui, cx| {
                widgets::manage(ui, cx, i);
                if model.update_for(i.id).is_some()
                    || model.job(i.id).is_some_and(model::Job::active)
                {
                    offer(ui, cx, p, vec2(120.0, 32.0));
                }
            });
            if row {
                cx.send(Cmd::Open(p.id));
            }
        }
        if !any {
            widgets::no_results(ui, cx, 0);
        }
    });
}

/// A wide row for an installed plugin. True when it was clicked.
fn row(
    ui: &mut Ui,
    cx: &mut Cx,
    p: &'static Plugin,
    controls: impl FnOnce(&mut Ui, &mut Cx),
) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), Sense::hover());
    let r = area(ui, rect, ui.id().with(("row", p.id)), p.name, false, 12);
    let fill = if r.hovered() { CARD_HOVER } else { CARD };
    ui.painter().rect_filled(rect, CornerRadius::same(12), fill);
    let icon_rect =
        Rect::from_center_size(pos2(rect.left() + 38.0, rect.center().y), Vec2::splat(46.0));
    cx.art.icon(ui.painter(), icon_rect, p);
    let left = rect.left() + 76.0;
    let right = rect.right() - 240.0;
    let version = cx.model.installed(p.id).map_or(p.version, |i| i.version);
    let name = paint_text(
        ui,
        Rect::from_min_max(
            pos2(left, rect.top() + 15.0),
            pos2(right - 90.0, rect.top() + 36.0),
        ),
        p.name,
        bold(14.0),
        TEXT,
        1,
    );
    ui.painter().text(
        pos2(name.right() + 10.0, name.center().y),
        Align2::LEFT_CENTER,
        version,
        font(12.0),
        TEXT_DIM,
    );
    if let Some(i) = cx.model.installed(p.id) {
        let (label, color) = status(cx, i);
        paint_text(
            ui,
            Rect::from_min_max(pos2(left, rect.top() + 39.0), pos2(right, rect.bottom())),
            &label,
            font(12.0),
            color,
            1,
        );
    }
    let at = Rect::from_min_max(
        pos2(right, rect.top()),
        pos2(rect.right() - 16.0, rect.bottom()),
    );
    widgets::place(
        ui,
        UiBuilder::new()
            .max_rect(at)
            .id_salt(("controls", p.id))
            .layout(Layout::right_to_left(Align::Center)),
        |ui| controls(ui, cx),
    );
    r.clicked()
}

fn updates(ui: &mut Ui, cx: &mut Cx) {
    scroll(ui, "a-updates", |ui| {
        let plan = cx.model.plan();
        ui.horizontal(|ui| {
            ui.label(strong("Updates", 24.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let running = cx.model.active_jobs() > 0;
                if plan.routine.len() > 1 {
                    let ready = !running && cx.model.catalog_block().is_none();
                    if button(
                        ui,
                        Look::Primary,
                        icon::ARROWS_CLOCKWISE,
                        "Update all…",
                        vec2(140.0, 36.0),
                        ready,
                    )
                    .clicked()
                    {
                        cx.send(Cmd::Dialog(Dialog::UpdateAll));
                    }
                }
                ui.label(text("Checked today at 14:02", 12.0, TEXT_DIM));
            });
        });
        ui.add_space(12.0);
        if widgets::catalog_state(ui, cx) {
            return;
        }
        widgets::summary(ui, cx);
        ui.add_space(10.0);
        if plan.routine.is_empty() && plan.review.is_empty() {
            widgets::placeholder(
                ui,
                Some(icon::CHECK_CIRCLE),
                "Everything is up to date",
                "Deckly looks for updates once a day.",
                |_| {},
            );
        }
        for (title, ids) in [
            ("Ready", &plan.routine),
            ("Needs your review", &plan.review),
        ] {
            if ids.is_empty() {
                continue;
            }
            ui.label(strong(title, 15.0));
            ui.add_space(4.0);
            for p in ids.iter().filter_map(|id| model::plugin(id)) {
                update_card(ui, cx, p);
                ui.add_space(6.0);
            }
            ui.add_space(12.0);
        }
        if !plan.excluded.is_empty() {
            ui.label(strong("Not updated by the Marketplace", 15.0));
            ui.add_space(4.0);
            for (id, why) in &plan.excluded {
                ui.label(text(format!("{}: {why}", model::name(id)), 13.0, TEXT_DIM));
            }
        }
    });
}

fn update_card(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin) {
    let from = cx.model.installed(p.id).map_or("", |i| i.version);
    Frame::new()
        .fill(CARD)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(46.0), Sense::hover());
                cx.art.icon(ui.painter(), rect, p);
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width() - 150.0);
                    line(ui, strong(p.name, 14.0));
                    ui.label(text(format!("{from} to {}", p.version), 12.0, TEXT_DIM));
                    ui.add_space(4.0);
                    if let Some(Stage::Failed(why)) = cx.model.job(p.id).map(|j| &j.stage) {
                        para(ui, why.clone(), 12.0, crate::theme::WARNING);
                        ui.add_space(4.0);
                    }
                    if !p.review.is_empty() {
                        para(ui, widgets::review_short(p), 13.0, crate::theme::WARNING);
                    }
                    for l in p.notes.first().map_or(&[][..], |n| n.lines) {
                        widgets::bullet(ui, l);
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
                    offer(ui, cx, p, vec2(128.0, 34.0));
                });
            });
        });
}
