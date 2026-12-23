//! C, Key first: starts from what a key should do. A deck you can press
//! stays on top; below it, every plugin is a row of its keys.

use crate::art::{self, color, empty_key, shade, slab};
use crate::fixtures::WEATHER;
use crate::model::{self, Offer, Plugin};
use crate::theme::{DANGER, LIST, SPLITTER, TEXT, TEXT_DIM, WARNING, bold, font};
use crate::widgets::{
    self, CARD, DEEP, LINE, LINK, Look, area, button, count, line, offer, paint_badge, paint_text,
    para, status, strong, text,
};
use crate::{Cmd, Cx, Dialog, View};
use eframe::egui::{
    self, Align, Align2, Area, Color32, CornerRadius, Frame, Id, Layout, Margin, Order, Popup,
    Rect, ScrollArea, Sense, Stroke, Ui, UiBuilder, Vec2, pos2, vec2,
};
use egui_phosphor::regular as icon;

const COLUMNS: usize = 5;
const ROWS: usize = 3;
const STAGE: f32 = 296.0;
const DRAWER: f32 = 400.0;

/// A key on the preview deck.
#[derive(Clone, Copy)]
struct Slot {
    plugin: &'static Plugin,
    action: usize,
    /// Drawn faded: off, blocked or not the subject.
    faded: bool,
}

pub fn show(ui: &mut Ui, cx: &mut Cx) {
    egui::Panel::top("c-nav")
        .exact_size(58.0)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            Frame::new()
                .fill(DEEP)
                .inner_margin(Margin::symmetric(22, 0)),
        )
        .show(ui, |ui| nav(ui, cx));
    let shown = if cx.state.view == View::Discover {
        !matches!(
            cx.model.catalog,
            model::Catalog::Loading | model::Catalog::Failed | model::Catalog::Empty
        )
    } else {
        true
    };
    if shown {
        egui::Panel::top("c-stage")
            .exact_size(STAGE)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(SPLITTER))
            .show(ui, |ui| stage(ui, cx));
    }
    egui::CentralPanel::no_frame()
        .frame(Frame::new().fill(LIST))
        .show(ui, |ui| {
            ScrollArea::vertical()
                .id_salt(("c", cx.state.view.name()))
                .auto_shrink(false)
                .show(ui, |ui| {
                    Frame::new()
                        .inner_margin(Margin::symmetric(28, 16))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            match cx.state.view {
                                View::Discover => discover(ui, cx),
                                View::Installed => installed(ui, cx),
                                View::Updates => updates(ui, cx),
                            }
                            widgets::end(ui);
                        });
                });
        });
    if cx.state.drawer
        && let Some(p) = subject(cx)
    {
        drawer(ui.ctx(), cx, p);
    }
}

/// The plugin on the stage: the selected one, or Weather to begin with.
fn subject(cx: &Cx) -> Option<&'static Plugin> {
    let first = match cx.state.view {
        View::Discover => {
            let (list, _) =
                cx.model
                    .listings(&cx.state.query, cx.state.category, cx.state.unavailable);
            list.iter()
                .find(|p| p.id == WEATHER)
                .or(list.first())
                .map(|p| p.id)
        }
        View::Installed => cx.model.installed.first().map(|i| i.id),
        View::Updates => {
            let plan = cx.model.plan();
            plan.routine.first().or(plan.review.first()).copied()
        }
    };
    cx.state.selected.or(first).and_then(model::plugin)
}

fn nav(ui: &mut Ui, cx: &mut Cx) {
    let full = ui.max_rect();
    widgets::place(
        ui,
        UiBuilder::new()
            .max_rect(full)
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
            art::logo(cx.art, ui.painter(), rect);
            ui.add_space(2.0);
            ui.label(strong("Marketplace", 15.0));
            ui.add_space(24.0);
            for view in View::ALL {
                let on = cx.state.view == view;
                let id = if on { bold(14.0) } else { font(14.0) };
                let width = ui
                    .painter()
                    .layout_no_wrap(view.name().into(), id.clone(), TEXT)
                    .size()
                    .x;
                let updates = if view == View::Updates {
                    cx.model.update_count()
                } else {
                    0
                };
                let extra = if updates > 0 { 26.0 } else { 0.0 };
                let (rect, _) =
                    ui.allocate_exact_size(vec2(width + 22.0 + extra, 58.0), Sense::hover());
                let r = area(
                    ui,
                    rect,
                    ui.id().with(("nav", view.name())),
                    view.name(),
                    on,
                    4,
                );
                let color = if on || r.hovered() { TEXT } else { TEXT_DIM };
                let label = ui.painter().text(
                    rect.left_center() + vec2(11.0, 0.0),
                    Align2::LEFT_CENTER,
                    view.name(),
                    id,
                    color,
                );
                count(ui, pos2(label.right() + 17.0, rect.center().y), updates);
                if on {
                    let line = Rect::from_min_max(
                        pos2(rect.left() + 11.0, rect.bottom() - 3.0),
                        pos2(rect.right() - 11.0, rect.bottom()),
                    );
                    ui.painter().rect_filled(line, CornerRadius::same(2), LINK);
                }
                if r.clicked() {
                    cx.send(Cmd::View(view));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !cx.model.jobs.is_empty() {
                    let title = widgets::queue_title(cx.model);
                    let r = button(ui, Look::Quiet, icon::TRAY, &title, vec2(0.0, 32.0), true);
                    Popup::from_toggle_button_response(&r)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| {
                            ui.set_width(300.0);
                            ui.add_space(6.0);
                            widgets::queue(ui, cx);
                        });
                }
                let width = (ui.available_width() - 12.0).clamp(140.0, 330.0);
                let hint = match cx.state.view {
                    View::Discover => "What should a key do?",
                    _ => "Search this list",
                };
                widgets::search(ui, cx, width, hint);
            });
        },
    );
}

/// The deck on the left, the pressed key in words on the right.
fn stage(ui: &mut Ui, cx: &mut Cx) {
    let rect = ui.max_rect();
    let p = subject(cx);
    if let Some(p) = p {
        glow(ui, rect, color(shade(p.color, -0.45)));
    }
    let slots = slots(cx, p);
    let (key, gap) = (74.0, 10.0);
    let grid = vec2(
        COLUMNS as f32 * key + (COLUMNS - 1) as f32 * gap,
        ROWS as f32 * key + (ROWS - 1) as f32 * gap,
    );
    let body = Rect::from_center_size(
        pos2(rect.left() + 34.0 + (grid.x + 36.0) / 2.0, rect.center().y),
        grid + vec2(36.0, 28.0),
    );
    slab(ui.painter(), body, 22);
    for n in 0..COLUMNS * ROWS {
        let at = body.min
            + vec2(18.0, 14.0)
            + vec2(
                (n % COLUMNS) as f32 * (key + gap),
                (n / COLUMNS) as f32 * (key + gap),
            );
        let k = Rect::from_min_size(at, Vec2::splat(key));
        match slots.get(n).copied().flatten() {
            Some(slot) => stage_key(ui, cx, k, n, slot, p),
            None => empty_key(ui.painter(), k),
        }
    }
    let side = Rect::from_min_max(
        pos2(body.right() + 34.0, rect.top() + 44.0),
        pos2(
            (rect.right() - 28.0 - if cx.state.drawer { DRAWER } else { 0.0 })
                .min(body.right() + 34.0 + 560.0),
            rect.bottom() - 18.0,
        ),
    );
    widgets::place(ui, UiBuilder::new().max_rect(side), |ui| match p {
        Some(p) => caption(ui, cx, p),
        None => {
            ui.add_space(70.0);
            ui.label(strong("Everything is up to date", 19.0));
        }
    });
}

/// Which actions lie on the deck. Discover shows the plugin on stage, the
/// other views show the user's own keys.
fn slots(cx: &Cx, p: Option<&'static Plugin>) -> Vec<Option<Slot>> {
    if cx.state.view == View::Discover {
        let Some(p) = p else { return Vec::new() };
        return (0..p.actions.len())
            .map(|action| {
                Some(Slot {
                    plugin: p,
                    action,
                    faded: false,
                })
            })
            .collect();
    }
    let mut out = vec![None; COLUMNS * ROWS];
    let mut free = 0;
    for i in &cx.model.installed {
        let Some(plugin) = model::plugin(i.id) else {
            continue;
        };
        let updating =
            cx.model.update_for(i.id).is_some() || cx.model.job(i.id).is_some_and(|j| j.update);
        for n in 0..i.keys.len().max(1).min(plugin.actions.len()) {
            if let Some(slot) = out.get_mut(free) {
                *slot = Some(Slot {
                    plugin,
                    action: n,
                    faded: !i.enabled || (cx.state.view == View::Updates && !updating),
                });
            }
            free += 1;
        }
    }
    out
}

fn stage_key(ui: &mut Ui, cx: &mut Cx, k: Rect, n: usize, slot: Slot, on: Option<&'static Plugin>) {
    let name = slot.plugin.actions.get(slot.action).map_or("", |a| a.name);
    let r = area(ui, k, ui.id().with(("stage", n)), name, false, 10);
    let mut inner = k;
    if r.is_pointer_button_down_on() {
        inner = k.shrink(3.0);
    }
    let painter = ui.painter().clone();
    let mut faded = painter.clone();
    faded.multiply_opacity(if slot.faded { 0.28 } else { 1.0 });
    cx.art.key(
        &faded,
        inner,
        slot.plugin,
        slot.action,
        cx.state.presses(slot.plugin.id, slot.action),
    );
    let focus = on.is_some_and(|p| p.id == slot.plugin.id) && cx.state.key == slot.action;
    if focus {
        painter.rect_stroke(
            k.expand(3.0),
            CornerRadius::same(12),
            Stroke::new(2.0, Color32::from_gray(0xE8)),
            egui::StrokeKind::Inside,
        );
    }
    let mark = cx.model.installed(slot.plugin.id).and_then(|i| {
        if cx.model.revoked(i).is_some() {
            Some((icon::PROHIBIT, DANGER))
        } else {
            match cx.model.job(i.id).map(|j| &j.stage) {
                Some(model::Stage::Activating(_)) => Some((icon::ARROWS_CLOCKWISE, LINK)),
                Some(model::Stage::Failed(_)) => Some((icon::WARNING, WARNING)),
                _ => None,
            }
        }
    });
    if let Some((glyph, color)) = mark
        && cx.state.view != View::Discover
    {
        let at = inner.right_top() + vec2(-11.0, 11.0);
        painter.circle_filled(at, 10.0, DEEP);
        painter.text(at, Align2::CENTER_CENTER, glyph, font(14.0), color);
    }
    if r.on_hover_text(name).clicked() {
        cx.send(Cmd::PressKey(slot.plugin.id, slot.action));
    }
}

/// The colour of the plugin on stage, fading out to the right and down.
fn glow(ui: &Ui, rect: Rect, color: Color32) {
    let mut mesh = egui::Mesh::default();
    for (pos, c) in [
        (rect.left_top(), color),
        (rect.right_top(), color.gamma_multiply(0.25)),
        (rect.right_bottom(), Color32::TRANSPARENT),
        (rect.left_bottom(), color.gamma_multiply(0.3)),
    ] {
        mesh.colored_vertex(pos, c);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(egui::Shape::mesh(mesh));
}

fn caption(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin) {
    ui.spacing_mut().item_spacing.y = 6.0;
    let action = p.actions.get(cx.state.key).or(p.actions.first());
    if let Some(a) = action {
        ui.add(
            egui::Label::new(strong(a.name, if a.name.len() > 28 { 17.0 } else { 26.0 })).wrap(),
        );
        para(ui, a.about, 14.0, TEXT);
    }
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(38.0), Sense::hover());
        cx.art.icon(ui.painter(), rect, p);
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            line(ui, strong(p.name, 13.0));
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
    });
    ui.add_space(8.0);
    match cx.model.offer(p) {
        Offer::Unavailable(why) | Offer::Failed(why) => {
            para(ui, why, 12.0, WARNING);
        }
        Offer::Revoked(why) => {
            para(
                ui,
                format!("Deckly stopped this plugin. {why}"),
                12.0,
                DANGER,
            );
        }
        _ => {
            if let Some(paid) = p.paid {
                para(ui, paid, 12.0, WARNING);
            }
        }
    }
    ui.horizontal(|ui| {
        offer(ui, cx, p, vec2(150.0, 38.0));
        if !cx.state.drawer
            && button(
                ui,
                Look::Quiet,
                "",
                "About this plugin",
                vec2(140.0, 38.0),
                true,
            )
            .clicked()
        {
            cx.send(Cmd::Open(p.id));
            cx.state.drawer = true;
        }
    });
}

fn discover(ui: &mut Ui, cx: &mut Cx) {
    if widgets::catalog_state(ui, cx) {
        return;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let mut options = vec![(None, "Everything")];
        options.extend(
            cx.model
                .categories(cx.state.unavailable)
                .into_iter()
                .map(|c| (Some(c), c.name())),
        );
        for (value, label) in options {
            let on = cx.state.category == value;
            let look = if on { Look::Primary } else { Look::Quiet };
            if button(ui, look, "", label, vec2(0.0, 28.0), true).clicked() {
                cx.state.category = value;
                cx.state.selected = None;
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            widgets::unavailable_switch(ui, cx);
        });
    });
    ui.add_space(12.0);
    let (list, hidden) =
        cx.model
            .listings(&cx.state.query, cx.state.category, cx.state.unavailable);
    if list.is_empty() {
        widgets::no_results(ui, cx, hidden);
    }
    for p in list {
        strip(ui, cx, p, |ui, cx| offer(ui, cx, p, vec2(124.0, 34.0)));
    }
}

/// A plugin as a row of its keys. A key that matches the search is lit.
fn strip(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin, controls: impl FnOnce(&mut Ui, &mut Cx)) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 104.0), Sense::hover());
    ui.add_space(4.0);
    if !ui.is_rect_visible(rect) {
        return;
    }
    let on = subject(cx).is_some_and(|s| s.id == p.id);
    let r = area(ui, rect, ui.id().with(("strip", p.id)), p.name, on, 12);
    if on || r.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(12), if on { CARD } else { DEEP });
    }
    let info = Rect::from_min_size(rect.min + vec2(14.0, 20.0), vec2(218.0, 64.0));
    let icon_rect = Rect::from_min_size(info.min + vec2(0.0, 10.0), Vec2::splat(44.0));
    cx.art.icon(ui.painter(), icon_rect, p);
    let x = icon_rect.right() + 12.0;
    let at = |y: f32| {
        Rect::from_min_max(
            pos2(x, info.top() + y),
            pos2(info.right(), info.top() + y + 18.0),
        )
    };
    paint_text(ui, at(0.0), p.name, bold(13.0), TEXT, 1);
    let (sub, tone) = match cx.model.installed(p.id) {
        Some(i) if cx.state.view != View::Discover => status(cx, i),
        _ => (p.publisher.to_owned(), TEXT_DIM),
    };
    paint_text(ui, at(20.0), &sub, font(11.0), tone, 1);
    paint_badge(ui, pos2(x, info.top() + 42.0), p.badge);
    // Keys, as many as fit.
    let (key, pitch) = (56.0, 78.0);
    let left = info.right() + 22.0;
    let right = rect.right() - 154.0;
    let fit = (((right - left) / pitch).floor().max(1.0) as usize).min(p.actions.len());
    let query = cx.state.query.trim().to_lowercase();
    for (n, a) in p.actions.iter().take(fit).enumerate() {
        let k = Rect::from_min_size(
            pos2(
                left + n as f32 * pitch + (pitch - key) / 2.0,
                rect.top() + 9.0,
            ),
            Vec2::splat(key),
        );
        let kr = area(ui, k, ui.id().with(("key", p.id, n)), a.name, false, 8);
        cx.art.key(ui.painter(), k, p, n, cx.state.presses(p.id, n));
        let hit = !query.is_empty() && a.name.to_lowercase().contains(&query);
        if hit {
            ui.painter().rect_stroke(
                k.expand(3.0),
                CornerRadius::same(10),
                Stroke::new(2.0, LINK),
                egui::StrokeKind::Inside,
            );
        }
        let more = p.actions.len() - fit;
        let label = Rect::from_min_size(
            pos2(k.center().x - pitch / 2.0 + 2.0, k.bottom() + 6.0),
            vec2(pitch - 4.0, 14.0),
        );
        let mut job = egui::text::LayoutJob::simple(
            if n + 1 == fit && more > 0 {
                format!("+{more} more")
            } else {
                a.name.to_owned()
            },
            font(10.0),
            if hit { LINK } else { TEXT_DIM },
            label.width(),
        );
        job.wrap.max_rows = 2;
        job.halign = Align::Center;
        let galley = ui.painter().layout_job(job);
        ui.painter().galley(label.center_top(), galley, TEXT_DIM);
        if kr.on_hover_text(a.name).clicked() {
            cx.send(Cmd::PressKey(p.id, n));
        }
    }
    // In Updates, what changes fills the room beside the keys.
    if cx.state.view == View::Updates {
        let from = cx.model.installed(p.id).map_or("", |i| i.version);
        let lines = p.notes.first().map_or(&[][..], |n| n.lines).join(" ");
        let x = left + fit as f32 * pitch + 18.0;
        let mut y = rect.top() + 12.0;
        if !p.review.is_empty() {
            let line = Rect::from_min_max(pos2(x, y), pos2(right - 16.0, y + 16.0));
            paint_text(ui, line, &widgets::review_short(p), font(12.0), WARNING, 1);
            y += 20.0;
        }
        let rest = Rect::from_min_max(pos2(x, y), pos2(right - 16.0, rect.bottom()));
        let notes = format!("{from} to {}. {lines}", p.version);
        paint_text(ui, rest, &notes, font(12.0), TEXT_DIM, 3);
    }
    let at = Rect::from_min_max(
        pos2(right, rect.top()),
        pos2(rect.right() - 14.0, rect.bottom()),
    );
    widgets::place(
        ui,
        UiBuilder::new()
            .max_rect(at)
            .id_salt(("c-controls", p.id))
            .layout(Layout::right_to_left(Align::Center)),
        |ui| controls(ui, cx),
    );
    if r.clicked() {
        cx.send(Cmd::Open(p.id));
    }
}

fn installed(ui: &mut Ui, cx: &mut Cx) {
    widgets::revoked_notice(ui, cx, None);
    ui.label(text(
        "The deck shows every key that uses a plugin, gathered from all your pages.",
        12.0,
        TEXT_DIM,
    ));
    ui.add_space(6.0);
    let model = cx.model;
    let mut any = false;
    for i in &model.installed {
        let Some(p) = model::plugin(i.id).filter(|p| model::search(p, &cx.state.query).is_some())
        else {
            continue;
        };
        any = true;
        strip(ui, cx, p, |ui, cx| widgets::manage(ui, cx, i));
    }
    if !any {
        widgets::no_results(ui, cx, 0);
    }
}

fn updates(ui: &mut Ui, cx: &mut Cx) {
    if widgets::catalog_state(ui, cx) {
        return;
    }
    widgets::summary(ui, cx);
    let plan = cx.model.plan();
    ui.add_space(6.0);
    for (title, ids) in [
        ("Ready", &plan.routine),
        ("Needs your review", &plan.review),
    ] {
        if ids.is_empty() {
            continue;
        }
        ui.horizontal(|ui| {
            ui.set_min_height(34.0);
            ui.label(strong(title, 15.0));
            if title == "Ready" {
                ui.label(text(
                    "The lit keys above pause while their plugin restarts.",
                    12.0,
                    TEXT_DIM,
                ));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let ready = cx.model.active_jobs() == 0 && cx.model.catalog_block().is_none();
                    if button(
                        ui,
                        Look::Primary,
                        icon::ARROWS_CLOCKWISE,
                        "Update all…",
                        vec2(136.0, 34.0),
                        ready,
                    )
                    .clicked()
                    {
                        cx.send(Cmd::Dialog(Dialog::UpdateAll));
                    }
                });
            }
        });
        ui.add_space(4.0);
        for p in ids.iter().filter_map(|id| model::plugin(id)) {
            strip(ui, cx, p, |ui, cx| offer(ui, cx, p, vec2(124.0, 34.0)));
        }
        ui.add_space(8.0);
    }
    if !plan.excluded.is_empty() {
        ui.label(strong("Not updated by the Marketplace", 15.0));
        for (id, why) in &plan.excluded {
            ui.label(text(format!("{}: {why}", model::name(id)), 12.0, TEXT_DIM));
        }
    }
}

/// Everything about a plugin, from the right edge over the list.
fn drawer(ctx: &egui::Context, cx: &mut Cx, p: &'static Plugin) {
    let screen = ctx.content_rect();
    let width = DRAWER;
    let top = 26.0 + 58.0;
    let rect = Rect::from_min_max(pos2(screen.right() - width, top), screen.max);
    Area::new(Id::new("drawer"))
        .order(Order::Middle)
        .fixed_pos(rect.min)
        .constrain(false)
        .show(ctx, |ui| {
            Frame::new()
                .fill(CARD)
                .stroke(Stroke::new(1.0, LINE))
                .shadow(egui::Shadow {
                    offset: [-10, 0],
                    blur: 30,
                    spread: 0,
                    color: Color32::from_black_alpha(120),
                })
                .inner_margin(Margin::same(20))
                .show(ui, |ui| {
                    ui.set_width(width - 42.0);
                    ui.set_height(rect.height() - 42.0);
                    ui.horizontal(|ui| {
                        let w = ui.available_width() - 40.0;
                        ui.vertical(|ui| {
                            ui.set_width(w);
                            ui.add(egui::Label::new(strong(p.name, 17.0)).wrap());
                        });
                        if widgets::icon_button(ui, icon::X, "Close").clicked() {
                            cx.state.drawer = false;
                        }
                    });
                    ScrollArea::vertical()
                        .id_salt(p.id)
                        .auto_shrink(false)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width() - 6.0);
                            para(ui, p.about, 13.0, TEXT);
                            head(ui, "What it uses");
                            widgets::access(ui, p);
                            head(ui, "What's new");
                            widgets::notes(ui, p, 3);
                            head(ui, "Details");
                            widgets::fact_rows(ui, p, cx.model.installed(p.id));
                            if let Some(d) = p.disclosure {
                                para(ui, d, 12.0, TEXT_DIM);
                            }
                            head(ui, "Links");
                            widgets::links(ui, cx, p);
                            widgets::end(ui);
                        });
                });
        });
}

fn head(ui: &mut Ui, title: &str) {
    ui.add_space(14.0);
    ui.label(strong(title, 14.0));
    ui.add_space(4.0);
}
