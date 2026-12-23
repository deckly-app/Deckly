//! Small pieces every variant uses. Layout stays in the variants.

use crate::model::{self, Badge, Catalog, Installed, Job, Offer, Plugin, Review, Source, Stage};
use crate::theme::{
    self, DANGER, KEY_BORDER, LIST, SUCCESS, TEXT, TEXT_DIM, TEXT_FAINT, WARNING, bold, font,
};
use crate::{Cmd, Cx, Dialog};
use eframe::egui::{
    self, Align, Align2, Button, Color32, CornerRadius, CursorIcon, Frame, Layout, Margin, Rect,
    Response, RichText, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, WidgetType, pos2, vec2,
};
use egui_phosphor::regular as icon;

pub const PRIMARY: Color32 = Color32::from_rgb(0x2E, 0x73, 0xD8);
pub const CARD: Color32 = Color32::from_rgb(0x2A, 0x2B, 0x2D);
pub const CARD_HOVER: Color32 = Color32::from_rgb(0x32, 0x33, 0x36);
pub const LINE: Color32 = Color32::from_rgb(0x3A, 0x3B, 0x3E);
pub const DEEP: Color32 = Color32::from_rgb(0x19, 0x1A, 0x1C);
pub const LINK: Color32 = Color32::from_rgb(0x7F, 0xB2, 0xF5);
/// Room the prototype bar needs below scrolling content.
pub const BOTTOM: f32 = 84.0;

pub fn text(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).font(font(size)).color(color)
}

pub fn strong(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(bold(size)).color(TEXT)
}

/// A paragraph with comfortable line height.
pub fn para(ui: &mut Ui, value: impl Into<String>, size: f32, color: Color32) -> Response {
    ui.add(
        egui::Label::new(text(value, size, color).line_height(Some((size * 1.5).round()))).wrap(),
    )
}

/// One line that ends in an ellipsis when it does not fit.
pub fn line(ui: &mut Ui, value: RichText) -> Response {
    ui.add(egui::Label::new(value).truncate())
}

/// Text painted in a box: at most `rows` lines, then an ellipsis.
pub fn paint_text(
    ui: &Ui,
    rect: Rect,
    value: &str,
    id: egui::FontId,
    color: Color32,
    rows: usize,
) -> Rect {
    let mut job = egui::text::LayoutJob::simple(value.to_owned(), id.clone(), color, rect.width());
    job.wrap.max_rows = rows;
    if rows == 1 {
        job.wrap.break_anywhere = true;
    } else if let Some(section) = job.sections.first_mut() {
        section.format.line_height = Some((id.size * 1.45).round());
    }
    let galley = ui.painter().layout_job(job);
    let size = galley.size();
    ui.painter().galley(rect.min, galley, color);
    Rect::from_min_size(rect.min, size)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Primary,
    Quiet,
    Danger,
    Bare,
}

/// A button whose spoken label is `label`, without the icon.
pub fn button(
    ui: &mut Ui,
    look: Look,
    glyph: &str,
    label: &str,
    size: Vec2,
    enabled: bool,
) -> Response {
    let (fill, color) = match look {
        Look::Primary => (PRIMARY, Color32::WHITE),
        Look::Quiet => (Color32::from_rgb(0x3C, 0x3E, 0x42), TEXT),
        Look::Danger => (Color32::from_rgb(0x8E, 0x36, 0x3A), Color32::WHITE),
        Look::Bare => (Color32::TRANSPARENT, LINK),
    };
    let content = match (glyph.is_empty(), label.is_empty()) {
        (true, _) => label.to_owned(),
        (_, true) => glyph.to_owned(),
        _ => format!("{glyph}  {label}"),
    };
    let response = ui.add_enabled(
        enabled,
        // The growing ends keep the text centred in every layout.
        Button::new((
            egui::Atom::grow(),
            RichText::new(content).font(font(13.0)).color(color),
            egui::Atom::grow(),
        ))
        .gap(0.0)
        .fill(fill)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(8))
        .min_size(size),
    );
    let ring = response.has_focus().then_some(Color32::WHITE);
    if let Some(color) =
        ring.or((response.hovered() && enabled).then_some(Color32::from_white_alpha(40)))
    {
        ui.painter().rect_stroke(
            response.rect,
            CornerRadius::same(8),
            Stroke::new(1.0, color),
            StrokeKind::Inside,
        );
    }
    let label = label.to_owned();
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, &label));
    response
}

/// An icon-only button. `label` is its tooltip and spoken name.
pub fn icon_button(ui: &mut Ui, glyph: &str, label: &str) -> Response {
    let response = ui
        .add(
            Button::new(RichText::new(glyph).size(17.0).color(TEXT_DIM))
                .frame_when_inactive(false)
                .corner_radius(CornerRadius::same(7))
                .min_size(vec2(30.0, 30.0)),
        )
        .on_hover_text(label);
    let label = label.to_owned();
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &label));
    response
}

pub fn link(ui: &mut Ui, cx: &mut Cx, glyph: &str, label: &str, url: &str) {
    let response = ui
        .add(
            egui::Label::new(text(format!("{glyph}  {label}"), 13.0, LINK))
                .truncate()
                .sense(Sense::click()),
        )
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(url);
    let name = label.to_owned();
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Link, true, &name));
    if response.clicked() {
        cx.send(Cmd::Link(url.to_owned()));
    }
}

/// A clickable area drawn by hand, with a focus ring and a spoken label.
pub fn area(
    ui: &mut Ui,
    rect: Rect,
    id: egui::Id,
    label: &str,
    selected: bool,
    radius: u8,
) -> Response {
    let response = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(radius),
            Stroke::new(1.5, LINK),
            StrokeKind::Inside,
        );
    }
    response.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, selected, label));
    response
}

/// Content at a fixed place inside a hand-drawn block. Unlike
/// `scope_builder` it leaves the parent's cursor where it is.
pub fn place(ui: &mut Ui, builder: egui::UiBuilder, add: impl FnOnce(&mut Ui)) {
    add(&mut ui.new_child(builder));
}

/// The Deckly or Community badge. Neither says the plugin is safe.
pub fn badge(ui: &mut Ui, badge: Badge) {
    let (_, label, _, _, hover) = badge_look(badge);
    let (rect, response) = ui.allocate_exact_size(badge_size(ui, badge), Sense::hover());
    paint_badge(ui, rect.min, badge);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, label));
    response.on_hover_text(hover);
}

fn badge_size(ui: &Ui, badge: Badge) -> Vec2 {
    let (glyph, label, color, ..) = badge_look(badge);
    let galley = ui
        .painter()
        .layout_no_wrap(format!("{glyph} {label}"), font(11.0), color);
    galley.size() + vec2(14.0, 5.0)
}

fn badge_look(badge: Badge) -> (&'static str, &'static str, Color32, Color32, &'static str) {
    match badge {
        Badge::Deckly => (
            icon::SEAL_CHECK,
            "Deckly",
            Color32::from_rgb(0xA9, 0xCC, 0xFF),
            Color32::from_rgb(0x1F, 0x3A, 0x63),
            "Made by the Deckly project",
        ),
        Badge::Community => (
            icon::USERS_THREE,
            "Community",
            Color32::from_rgb(0xD6, 0xC8, 0xF4),
            Color32::from_rgb(0x3C, 0x32, 0x55),
            "Made by someone outside the Deckly project. Deckly reviewed this release; \
             that is not a guarantee that it is safe.",
        ),
    }
}

/// The badge painted at a point.
pub fn paint_badge(ui: &Ui, at: egui::Pos2, badge: Badge) {
    let (glyph, label, color, fill, _) = badge_look(badge);
    let galley = ui
        .painter()
        .layout_no_wrap(format!("{glyph} {label}"), font(11.0), color);
    let rect = Rect::from_min_size(at, badge_size(ui, badge));
    ui.painter().rect_filled(rect, CornerRadius::same(5), fill);
    ui.painter().galley(at + vec2(7.0, 2.5), galley, color);
}

pub fn count(ui: &Ui, center: egui::Pos2, value: usize) {
    if value == 0 {
        return;
    }
    let galley = ui
        .painter()
        .layout_no_wrap(value.to_string(), bold(11.0), Color32::WHITE);
    let rect = Rect::from_center_size(center, vec2((galley.size().x + 11.0).max(19.0), 19.0));
    ui.painter()
        .rect_filled(rect, CornerRadius::same(10), PRIMARY);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, Color32::WHITE);
}

pub fn switch(ui: &mut Ui, on: bool, label: &str, enabled: bool) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(36.0, 20.0), sense);
    let t = ui.ctx().animate_bool(response.id, on);
    let fill = if on {
        PRIMARY
    } else {
        Color32::from_rgb(0x50, 0x52, 0x57)
    };
    let alpha = if enabled { 1.0 } else { 0.4 };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(10), fill.gamma_multiply(alpha));
    ui.painter().circle_filled(
        pos2(
            egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, t),
            rect.center().y,
        ),
        7.0,
        Color32::WHITE.gamma_multiply(alpha),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(12),
            Stroke::new(1.5, LINK),
            StrokeKind::Outside,
        );
    }
    let label = label.to_owned();
    response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, enabled, on, &label));
    response.on_hover_text(label)
}

/// The search field. Shares its text between variants.
pub fn search(ui: &mut Ui, cx: &mut Cx, width: f32, hint: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 36.0), Sense::hover());
    let id = egui::Id::new("marketplace-search");
    let focused = ui.memory(|m| m.has_focus(id));
    ui.painter().rect(
        rect,
        CornerRadius::same(9),
        DEEP,
        Stroke::new(1.0, if focused { LINK } else { LINE }),
        StrokeKind::Inside,
    );
    ui.painter().text(
        pos2(rect.left() + 20.0, rect.center().y),
        Align2::CENTER_CENTER,
        icon::MAGNIFYING_GLASS,
        font(16.0),
        TEXT_DIM,
    );
    let clear = !cx.state.query.is_empty();
    let edit = Rect::from_min_max(
        pos2(rect.left() + 38.0, rect.top() + 10.0),
        pos2(
            rect.right() - if clear { 36.0 } else { 12.0 },
            rect.bottom() - 6.0,
        ),
    );
    let mut field = ui.new_child(egui::UiBuilder::new().max_rect(edit).id_salt("search"));
    let response = field.add_sized(
        edit.size(),
        egui::TextEdit::singleline(&mut cx.state.query)
            .id(id)
            .char_limit(200)
            .hint_text(text(hint, 13.0, TEXT_DIM))
            .frame(Frame::NONE)
            .font(font(13.0)),
    );
    let label = hint.to_owned();
    response.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, &label));
    if std::mem::take(&mut cx.state.focus_search) {
        response.request_focus();
    }
    if clear {
        let at = Rect::from_center_size(
            pos2(rect.right() - 19.0, rect.center().y),
            Vec2::splat(26.0),
        );
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(at));
        if icon_button(&mut child, icon::X, "Clear search").clicked() {
            cx.state.query.clear();
        }
    }
}

/// The button for a listing: install, update, progress, retry or the reason
/// there is none.
pub fn offer(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin, size: Vec2) {
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        offer_button(ui, cx, p, size);
    });
}

fn offer_button(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin, size: Vec2) {
    let blocked = cx.model.catalog_block();
    let act = |ui: &mut Ui, look, glyph, label: &str| {
        let r = button(ui, look, glyph, label, size, blocked.is_none());
        match blocked {
            Some(why) => r.on_disabled_hover_text(why).clicked(),
            None => r.clicked(),
        }
    };
    match cx.model.offer(p) {
        Offer::Install => {
            if act(ui, Look::Primary, icon::DOWNLOAD_SIMPLE, "Install") {
                cx.send(Cmd::Install(p.id));
            }
        }
        Offer::Update => {
            if act(ui, Look::Primary, icon::ARROWS_CLOCKWISE, "Update") {
                cx.send(Cmd::Update(p.id));
            }
        }
        Offer::Review => {
            if act(ui, Look::Quiet, icon::EYE, "Review…") {
                cx.send(Cmd::Update(p.id));
            }
        }
        Offer::Working => {
            if let Some(job) = cx.model.job(p.id) {
                progress(ui, cx, job, size);
            }
        }
        Offer::Failed(why) => {
            if button(
                ui,
                Look::Quiet,
                icon::ARROW_COUNTER_CLOCKWISE,
                "Try again",
                size,
                blocked.is_none(),
            )
            .on_hover_text(why)
            .clicked()
            {
                cx.send(Cmd::Retry(p.id));
            }
        }
        Offer::Installed => state_label(ui, size, icon::CHECK, "Installed", SUCCESS),
        Offer::Own(Source::Development) => state_label(ui, size, icon::CODE, "Linked", TEXT_DIM),
        Offer::Own(_) => state_label(ui, size, icon::FOLDER_OPEN, "From a file", TEXT_DIM),
        Offer::Revoked(why) => {
            state_label(ui, size, icon::PROHIBIT, "Blocked", DANGER);
            let _ = why;
        }
        Offer::Unavailable(why) => {
            let r = button(ui, Look::Bare, icon::INFO, "Not available", size, true);
            if r.on_hover_text(why).clicked() {
                cx.send(Cmd::Open(p.id));
            }
        }
    }
}

fn state_label(ui: &mut Ui, size: Vec2, glyph: &str, label: &str, color: Color32) {
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        format!("{glyph}  {label}"),
        font(13.0),
        color,
    );
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, label));
}

/// Progress as a filled button with a cancel cross on its right.
fn progress(ui: &mut Ui, cx: &mut Cx, job: &Job, size: Vec2) {
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let radius = CornerRadius::same(8);
    ui.painter().rect_filled(rect, radius, DEEP);
    let mut done = rect;
    done.set_width(rect.width() * job.progress());
    ui.painter()
        .with_clip_rect(done)
        .rect_filled(rect, radius, PRIMARY.gamma_multiply(0.55));
    ui.painter()
        .rect_stroke(rect, radius, Stroke::new(1.0, PRIMARY), StrokeKind::Inside);
    let short = match job.stage {
        Stage::Queued => "Waiting".into(),
        Stage::Downloading(p) => format!("{:.0}%", p * 100.0),
        Stage::Verifying(_) => "Checking".into(),
        Stage::Waiting => "Next up".into(),
        _ => "Starting".into(),
    };
    let label = if size.x > 240.0 { job.label() } else { short };
    let room = if job.cancelable() { 26.0 } else { 0.0 };
    ui.painter().text(
        rect.center() - vec2(room / 2.0, 0.0),
        Align2::CENTER_CENTER,
        &label,
        font(12.0),
        TEXT,
    );
    response.widget_info(|| WidgetInfo::labeled(WidgetType::ProgressIndicator, true, &label));
    if job.cancelable() {
        let at = Rect::from_center_size(
            pos2(rect.right() - 16.0, rect.center().y),
            Vec2::splat(26.0),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(at)
                .id_salt(("cancel", job.id)),
        );
        if icon_button(
            &mut child,
            icon::X,
            &format!("Cancel {}", model::name(job.id)),
        )
        .clicked()
        {
            cx.send(Cmd::Cancel(job.id));
        }
    }
}

/// One row per running or finished job, with cancel and retry.
pub fn queue(ui: &mut Ui, cx: &mut Cx) {
    let model = cx.model;
    for job in &model.jobs {
        ui.horizontal(|ui| {
            if let Some(p) = model::plugin(job.id) {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                cx.art.icon(ui.painter(), rect, p);
            }
            let buttons = if job.active() && !job.cancelable() {
                0.0
            } else {
                48.0
            };
            ui.vertical(|ui| {
                ui.set_width((ui.available_width() - buttons).max(40.0));
                ui.spacing_mut().item_spacing.y = 3.0;
                line(ui, strong(model::name(job.id), 12.0));
                let color = match job.stage {
                    Stage::Done => SUCCESS,
                    Stage::Failed(_) => WARNING,
                    _ => TEXT_DIM,
                };
                if matches!(job.stage, Stage::Failed(_)) {
                    let why = job.label();
                    let first = why.split_inclusive('.').next().unwrap_or_default();
                    para(ui, first, 11.0, color).on_hover_text(&why);
                } else {
                    // The bar below shows how far the download is.
                    let label = match job.stage {
                        Stage::Downloading(_) => "Downloading".into(),
                        _ => job.label(),
                    };
                    line(ui, text(label, 11.0, color));
                }
                if job.active() {
                    let (bar, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 3.0), Sense::hover());
                    ui.painter().rect_filled(bar, CornerRadius::same(2), LINE);
                    let mut done = bar;
                    done.set_width(bar.width() * job.progress());
                    ui.painter().rect_filled(done, CornerRadius::same(2), LINK);
                }
            });
            let name = model::name(job.id);
            if job.cancelable() {
                if icon_button(ui, icon::X, &format!("Cancel {name}")).clicked() {
                    cx.send(Cmd::Cancel(job.id));
                }
            } else if matches!(job.stage, Stage::Failed(_) | Stage::Canceled)
                && icon_button(
                    ui,
                    icon::ARROW_COUNTER_CLOCKWISE,
                    &format!("Try {name} again"),
                )
                .clicked()
            {
                cx.send(Cmd::Retry(job.id));
            }
        });
        ui.add_space(8.0);
    }
    let active = model.active_jobs();
    if active > 1
        && button(
            ui,
            Look::Quiet,
            "",
            "Cancel all",
            vec2(ui.available_width(), 30.0),
            true,
        )
        .clicked()
    {
        cx.send(Cmd::CancelAll);
    }
    if active == 0
        && !model.jobs.is_empty()
        && button(
            ui,
            Look::Quiet,
            "",
            "Clear list",
            vec2(ui.available_width(), 30.0),
            true,
        )
        .clicked()
    {
        cx.send(Cmd::Dismiss);
    }
}

/// Height the queue needs with its title, for a panel that fits it.
pub fn queue_height(model: &model::Model, max: f32) -> f32 {
    let rows: f32 = model
        .jobs
        .iter()
        .map(|j| match j.stage {
            Stage::Failed(_) => 84.0,
            _ => 47.0,
        })
        .sum();
    let button = if model.active_jobs() == 1 { 0.0 } else { 38.0 };
    (rows + button + 48.0).min(max)
}

pub fn queue_title(model: &model::Model) -> String {
    let failed = model
        .jobs
        .iter()
        .filter(|j| matches!(j.stage, Stage::Failed(_)))
        .count();
    match (model.active_jobs(), failed) {
        (0, 0) => "Finished".into(),
        (0, 1) => "1 needs attention".into(),
        (0, n) => format!("{n} need attention"),
        (1, _) => "1 in progress".into(),
        (n, _) => format!("{n} in progress"),
    }
}

/// The result of Update All: what worked, what did not, what is left.
pub fn summary(ui: &mut Ui, cx: &mut Cx) {
    let Some(s) = cx.model.summary() else { return };
    let mut parts = Vec::new();
    for (n, what) in [
        (s.running, "in progress"),
        (s.updated, "updated"),
        (s.failed, "failed"),
        (s.canceled, "canceled"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {what}"));
        }
    }
    let review = cx.model.plan().review.len();
    if review > 0 {
        parts.push(format!("{review} waiting for your review"));
    }
    let (glyph, color) = if s.running > 0 {
        (icon::ARROWS_CLOCKWISE, LINK)
    } else if s.failed > 0 {
        (icon::WARNING, WARNING)
    } else {
        (icon::CHECK_CIRCLE, SUCCESS)
    };
    banner(ui, glyph, color, &parts.join(", "), |ui| {
        if s.running > 0
            && button(
                ui,
                Look::Quiet,
                "",
                "Cancel the rest",
                vec2(0.0, 30.0),
                true,
            )
            .clicked()
        {
            cx.send(Cmd::CancelAll);
        }
        if s.running == 0
            && s.failed > 0
            && button(ui, Look::Quiet, "", "Retry failed", vec2(0.0, 30.0), true).clicked()
        {
            cx.send(Cmd::RetryFailed);
        }
        if s.running == 0 && button(ui, Look::Bare, "", "Clear", vec2(0.0, 30.0), true).clicked() {
            cx.send(Cmd::Dismiss);
        }
    });
}

/// A message across the width with an icon and optional buttons.
pub fn banner(
    ui: &mut Ui,
    glyph: &str,
    color: Color32,
    message: &str,
    actions: impl FnOnce(&mut Ui),
) {
    Frame::new()
        .fill(tint(color, 0.13))
        .stroke(Stroke::new(1.0, tint(color, 0.35)))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::symmetric(14, 9))
        .show(ui, |ui| {
            // Tall enough for the lines the message needs.
            let width = ui.available_width();
            let lines = message.len() as f32 * 7.4 / (width * 0.75).max(1.0);
            let height = (lines.ceil() * 17.0 + 6.0).max(30.0);
            row(ui, height, |ui| {
                actions(ui);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.label(text(glyph, 18.0, color));
                    ui.add(egui::Label::new(text(message, 13.0, TEXT)).wrap());
                });
            });
        });
}

/// A full-width row of a fixed height, filled from the right.
pub fn row(ui: &mut Ui, height: f32, add: impl FnOnce(&mut Ui)) {
    let size = vec2(ui.available_width(), height);
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
        ui.set_min_size(size);
        add(ui);
    });
}

/// `color` mixed into the window background.
pub fn tint(color: Color32, amount: f32) -> Color32 {
    LIST.lerp_to_gamma(color, amount)
}

/// Offline, loading, failed and empty catalogs. `true` when there is no
/// list to show below.
pub fn catalog_state(ui: &mut Ui, cx: &mut Cx) -> bool {
    match cx.model.catalog {
        Catalog::Fresh => false,
        Catalog::Offline => {
            banner(
                ui,
                icon::WIFI_SLASH,
                WARNING,
                "You're offline. This is the catalog from 19 December. You can browse, but not install or update.",
                |ui| {
                    if button(ui, Look::Quiet, "", "Try again", vec2(0.0, 30.0), true).clicked() {
                        cx.send(Cmd::Catalog(Catalog::Loading));
                    }
                },
            );
            ui.add_space(14.0);
            false
        }
        Catalog::Loading => {
            placeholder(
                ui,
                None,
                "Loading the catalog",
                "Your keys and installed plugins keep working.",
                |_| {},
            );
            true
        }
        Catalog::Failed => {
            placeholder(
                ui,
                Some(icon::CLOUD_SLASH),
                "The catalog could not be loaded",
                "The server's answer could not be verified, so Deckly did not use it. Installed plugins keep working.",
                |ui| {
                    if button(ui, Look::Primary, "", "Try again", vec2(120.0, 34.0), true).clicked()
                    {
                        cx.send(Cmd::Catalog(Catalog::Loading));
                    }
                },
            );
            true
        }
        Catalog::Empty => {
            placeholder(
                ui,
                Some(icon::PACKAGE),
                "No plugins yet",
                "The Marketplace is empty right now. You can still add a plugin from a file.",
                |ui| {
                    if button(
                        ui,
                        Look::Quiet,
                        icon::FOLDER_OPEN,
                        "Add File…",
                        vec2(120.0, 34.0),
                        true,
                    )
                    .clicked()
                    {
                        cx.send(Cmd::Link("a file dialog".into()));
                    }
                },
            );
            true
        }
    }
}

/// A centred message for an area with nothing in it. No icon: a spinner.
pub fn placeholder(
    ui: &mut Ui,
    glyph: Option<&str>,
    title: &str,
    body: &str,
    actions: impl FnOnce(&mut Ui),
) {
    ui.add_space((ui.available_height() * 0.22).clamp(24.0, 150.0));
    ui.vertical_centered(|ui| {
        match glyph {
            Some(glyph) => ui.label(text(glyph, 44.0, TEXT_FAINT)),
            None => ui.add(egui::Spinner::new().size(34.0).color(LINK)),
        };
        ui.add_space(12.0);
        ui.label(strong(title, 17.0));
        ui.add_space(4.0);
        ui.scope(|ui| {
            ui.set_max_width(380.0);
            para(ui, body, 13.0, TEXT_DIM);
        });
        ui.add_space(14.0);
        actions(ui);
    });
}

/// Why Discover shows nothing for this search.
pub fn no_results(ui: &mut Ui, cx: &mut Cx, hidden: usize) {
    let body = if hidden > 0 {
        format!(
            "{hidden} matching {} not run on this computer.",
            if hidden == 1 {
                "plugin does"
            } else {
                "plugins do"
            }
        )
    } else {
        "Try another word, or search for what a key should do.".into()
    };
    placeholder(
        ui,
        Some(icon::MAGNIFYING_GLASS),
        "No plugins found",
        &body,
        |ui| {
            if hidden > 0
                && button(
                    ui,
                    Look::Quiet,
                    icon::EYE,
                    "Show them anyway",
                    vec2(0.0, 34.0),
                    true,
                )
                .clicked()
            {
                cx.state.unavailable = true;
            }
            if !cx.state.query.is_empty()
                && button(ui, Look::Bare, "", "Clear search", vec2(0.0, 34.0), true).clicked()
            {
                cx.state.query.clear();
                cx.state.category = None;
            }
        },
    );
}

/// "Show unavailable" with how many listings it hides.
pub fn unavailable_switch(ui: &mut Ui, cx: &mut Cx) {
    let (_, hidden) = cx
        .model
        .listings(&cx.state.query, cx.state.category, cx.state.unavailable);
    if hidden == 0 && !cx.state.unavailable {
        return;
    }
    let label = "Show plugins that don't run on this computer";
    let count = text(format!("Unavailable ({hidden})"), 12.0, TEXT_DIM);
    // The words stay right of the switch in both directions.
    let reversed = ui.layout().prefer_right_to_left();
    if reversed {
        ui.label(count.clone()).on_hover_text(label);
    }
    if switch(ui, cx.state.unavailable, label, true).clicked() {
        cx.state.unavailable = !cx.state.unavailable;
    }
    if !reversed {
        ui.label(count).on_hover_text(label);
    }
}

/// What the publisher says the plugin accesses, and what that means.
pub fn access(ui: &mut Ui, p: &Plugin) {
    if p.access.is_empty() {
        item(
            ui,
            icon::CHECK,
            SUCCESS,
            "No network, files or credentials",
            "The publisher says it needs none of them.",
        );
    }
    for a in p.access {
        item(ui, a.glyph, LINK, a.what, a.why);
    }
    ui.add_space(2.0);
    para(
        ui,
        "Declared by the publisher. Plugins run with your user account's rights, and Deckly doesn't enforce this list.",
        11.0,
        TEXT_DIM,
    );
}

pub fn item(ui: &mut Ui, glyph: &str, color: Color32, title: &str, body: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.add_sized([20.0, 20.0], egui::Label::new(text(glyph, 17.0, color)));
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add(egui::Label::new(text(title, 13.0, TEXT)).wrap());
            if !body.is_empty() {
                para(ui, body, 12.0, TEXT_DIM);
            }
        });
    });
    ui.add_space(6.0);
}

pub fn notes(ui: &mut Ui, p: &Plugin, limit: usize) {
    for n in p.notes.iter().take(limit) {
        ui.horizontal(|ui| {
            ui.label(strong(n.version, 13.0));
            ui.label(text(n.date, 12.0, TEXT_DIM));
        });
        for l in n.lines {
            bullet(ui, l);
        }
        ui.add_space(8.0);
    }
}

pub fn bullet(ui: &mut Ui, value: &str) {
    ui.horizontal_top(|ui| {
        let (dot, _) = ui.allocate_exact_size(vec2(8.0, 19.0), Sense::hover());
        ui.painter().circle_filled(dot.center(), 2.0, TEXT_DIM);
        para(ui, value, 13.0, TEXT);
    });
}

/// The changes that keep an update out of Update All.
pub fn review(ui: &mut Ui, p: &Plugin) {
    for r in p.review {
        match r {
            Review::NewAccess(a) => item(
                ui,
                a.glyph,
                WARNING,
                &format!("New access: {}", a.what),
                a.why,
            ),
            Review::NewPublisher { from, to } => item(
                ui,
                icon::USERS_THREE,
                WARNING,
                &format!("New publisher: {to}"),
                &format!(
                    "Was {from}. Credentials you saved for {} stay locked until you enter them again.",
                    p.name
                ),
            ),
            Review::RemovesAction { name, keys } => {
                item(
                    ui,
                    icon::WARNING,
                    WARNING,
                    &format!("Removes “{name}”, used on {} keys", keys.len()),
                    &format!("These keys stop working:\n{}", keys.join("\n")),
                );
            }
        }
    }
}

pub fn review_short(p: &Plugin) -> String {
    let parts: Vec<_> = p
        .review
        .iter()
        .map(|r| match r {
            Review::NewAccess(_) => "asks for new access",
            Review::NewPublisher { .. } => "has a new publisher",
            Review::RemovesAction { .. } => "removes an action you use",
        })
        .collect();
    let mut out = parts.join(", ");
    if let Some(first) = out.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    out
}

/// One line on an installed plugin and its colour.
pub fn status(cx: &Cx, i: &Installed) -> (String, Color32) {
    if let Some(job) = cx
        .model
        .job(i.id)
        .filter(|j| j.stage != Stage::Canceled && j.stage != Stage::Done)
    {
        if job.active() {
            return (job.label(), LINK);
        }
        return (format!("Update failed, still on {}", i.version), WARNING);
    }
    if cx.model.revoked(i).is_some() {
        return ("Stopped: this version was revoked".into(), DANGER);
    }
    let keys = match i.keys.len() {
        0 => "not on a key yet".into(),
        1 => "on 1 key".into(),
        n => format!("on {n} keys"),
    };
    let source = match i.source {
        Source::Marketplace => "",
        Source::Manual => "From a file, ",
        Source::Development => "Development link, ",
    };
    if i.enabled {
        let running = if source.is_empty() {
            "Running, "
        } else {
            "running, "
        };
        (format!("{source}{running}{keys}"), TEXT_DIM)
    } else {
        ("Off, its keys do nothing".into(), TEXT_DIM)
    }
}

/// Switch and menu for an installed plugin.
pub fn manage(ui: &mut Ui, cx: &mut Cx, i: &Installed) {
    let name = model::name(i.id);
    let revoked = cx.model.revoked(i).is_some();
    let busy = cx.model.job(i.id).is_some_and(Job::active);
    ui.menu_button(text(icon::DOTS_THREE, 20.0, TEXT_DIM), |ui| {
        ui.set_min_width(210.0);
        if let Some(version) = cx.model.rollback_target(i.id)
            && ui
                .button(format!(
                    "{}  Go back to {version}",
                    icon::ARROW_COUNTER_CLOCKWISE
                ))
                .clicked()
        {
            cx.send(Cmd::RollBack(i.id));
            ui.close();
        }
        if ui
            .button(format!("{}  Report a problem…", icon::FLAG))
            .clicked()
        {
            cx.send(Cmd::Dialog(Dialog::Report(i.id)));
            ui.close();
        }
        if i.source == Source::Development {
            ui.add_enabled(
                false,
                Button::new(format!("{}  Unlink with deckly-cli", icon::CODE)),
            );
        } else if ui
            .add_enabled(!busy, Button::new(format!("{}  Uninstall…", icon::TRASH)))
            .clicked()
        {
            cx.send(Cmd::Dialog(Dialog::Uninstall(i.id)));
            ui.close();
        }
    })
    .response
    .widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, format!("More for {name}")));
    let label = if revoked {
        format!("{name} is blocked and can't be turned on")
    } else if i.enabled {
        format!("Turn {name} off")
    } else {
        format!("Turn {name} on")
    };
    if switch(ui, i.enabled, &label, !revoked && !busy).clicked() {
        cx.send(Cmd::Enable(i.id, !i.enabled));
    }
}

/// The security notice for revoked copies, or for `only` one on its own
/// page. Not part of routine updates.
pub fn revoked_notice(ui: &mut Ui, cx: &mut Cx, only: Option<&str>) {
    let model = cx.model;
    for i in &model.installed {
        if only.is_some_and(|id| id != i.id) {
            continue;
        }
        let Some(why) = model.revoked(i) else {
            continue;
        };
        banner(
            ui,
            icon::SHIELD_WARNING,
            DANGER,
            &format!(
                "Deckly stopped {} {}. {why} Your keys and settings are kept, and there is no safe version yet.",
                model::name(i.id),
                i.version
            ),
            |ui| {
                if button(ui, Look::Danger, "", "Uninstall…", vec2(0.0, 30.0), true).clicked() {
                    cx.send(Cmd::Dialog(Dialog::Uninstall(i.id)));
                }
                if only.is_none()
                    && button(ui, Look::Quiet, "", "Details", vec2(0.0, 30.0), true).clicked()
                {
                    cx.send(Cmd::Open(i.id));
                }
            },
        );
        ui.add_space(12.0);
    }
}

/// The reason a listing cannot be installed or a job failed, in full.
pub fn explain(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin) {
    match cx.model.offer(p) {
        Offer::Unavailable(why) => {
            banner(ui, icon::INFO, WARNING, &why, |_| {});
            ui.add_space(12.0);
        }
        Offer::Failed(why) => {
            banner(ui, icon::WARNING, WARNING, &why, |_| {});
            ui.add_space(12.0);
        }
        Offer::Revoked(_) => revoked_notice(ui, cx, Some(p.id)),
        _ => {
            if let Some(paid) = p.paid {
                banner(ui, icon::CREDIT_CARD, WARNING, paid, |_| {});
                ui.add_space(12.0);
            }
        }
    }
}

pub fn publisher(p: &Plugin, installed: Option<&Installed>) -> String {
    let version = installed.map_or(p.version, |i| i.version);
    let name = model::publisher(p, installed);
    format!("by {name}, version {version}")
}

/// Source and support links, and the way to report a concern.
pub fn links(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin) {
    if !p.source.is_empty() {
        link(ui, cx, icon::GITHUB_LOGO, "Source code", p.source);
        link(
            ui,
            cx,
            icon::BUG,
            "Support",
            &format!("{}/issues", p.source),
        );
    }
    let r = ui
        .add(
            egui::Label::new(text(
                format!("{}  Report a problem", icon::FLAG),
                13.0,
                LINK,
            ))
            .sense(Sense::click()),
        )
        .on_hover_cursor(CursorIcon::PointingHand);
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Report a problem"));
    if r.clicked() {
        cx.send(Cmd::Dialog(Dialog::Report(p.id)));
    }
}

/// Facts that do not need a sentence.
pub fn facts(p: &Plugin, installed: Option<&Installed>) -> Vec<(&'static str, String)> {
    let version = match installed {
        Some(i) if i.version != p.version => format!("{} (you have {})", p.version, i.version),
        _ => p.version.to_owned(),
    };
    let publisher = match model::publisher(p, installed) {
        now if now != p.publisher => format!("{} (your copy: {now})", p.publisher),
        now => now.to_owned(),
    };
    let size = if p.kilobytes >= 1000 {
        format!("{:.1} MB", p.kilobytes as f32 / 1000.0)
    } else {
        format!("{} KB", p.kilobytes)
    };
    let mut out = vec![
        ("Version", version),
        ("Publisher", publisher),
        ("Runs on", p.systems.list()),
        ("License", p.license.to_owned()),
        ("Download", size),
        ("Plugin ID", p.id.to_owned()),
    ];
    if let Some(credits) = p.credits {
        out.push(("Data", credits.to_owned()));
    }
    out
}

/// The facts with their labels in a column.
pub fn fact_rows(ui: &mut Ui, p: &Plugin, installed: Option<&Installed>) {
    for (label, value) in facts(p, installed) {
        ui.horizontal_top(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(84.0, 18.0), Sense::hover());
            ui.painter().text(
                rect.left_top(),
                Align2::LEFT_TOP,
                label,
                font(12.0),
                TEXT_DIM,
            );
            ui.add(egui::Label::new(text(value, 13.0, TEXT)).wrap());
        });
    }
}

/// A row of tabs drawn as one control.
pub fn segments<T: Copy + PartialEq>(
    ui: &mut Ui,
    id: &str,
    current: T,
    options: &[(T, &str)],
    width: f32,
) -> Option<T> {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 30.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(8), DEEP);
    let w = rect.width() / options.len().max(1) as f32;
    let mut picked = None;
    for (n, (value, label)) in options.iter().enumerate() {
        let r = Rect::from_min_size(rect.min + vec2(w * n as f32, 0.0), vec2(w, rect.height()));
        let on = *value == current;
        let resp = area(ui, r.shrink(2.0), ui.id().with((id, n)), label, on, 7);
        if on {
            ui.painter()
                .rect_filled(r.shrink(3.0), CornerRadius::same(6), theme::PREF_TAB_BORDER);
        }
        let color = if on || resp.hovered() { TEXT } else { TEXT_DIM };
        ui.painter()
            .text(r.center(), Align2::CENTER_CENTER, *label, font(12.0), color);
        if resp.clicked() {
            picked = Some(*value);
        }
    }
    picked
}

/// A panel over everything else.
pub fn floating(fill: Color32) -> Frame {
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, KEY_BORDER))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(14))
        .shadow(egui::Shadow {
            offset: [0, 10],
            blur: 30,
            spread: 0,
            color: Color32::from_black_alpha(150),
        })
}

/// Space at the end of a scrolled page.
pub fn end(ui: &mut Ui) {
    ui.add_space(BOTTOM);
}
