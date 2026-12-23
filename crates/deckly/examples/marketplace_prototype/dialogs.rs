//! Confirmations. The words are the same in every variant; each variant
//! puts them where its layout expects them.

use crate::model::{self, Plugin};
use crate::theme::{DANGER, TEXT, TEXT_DIM, WARNING};
use crate::widgets::{
    self, Look, badge, button, floating, item, line, link, para, review, strong, text,
};
use crate::{Cmd, Cx, Dialog, Variant};
use eframe::egui::{
    self, Align, Align2, Area, Color32, Id, Layout, Modal, Order, ScrollArea, Sense, Stroke, Ui,
    UiKind, Vec2, vec2,
};
use egui_phosphor::regular as icon;

pub fn show(ctx: &egui::Context, cx: &mut Cx) {
    let Some(dialog) = cx.state.dialog else {
        return;
    };
    let screen = ctx.content_rect();
    // A: centred. B: over the details, next to the list. C: a sheet from
    // the bottom, so the keys above stay in view.
    let (width, align, offset) = match cx.state.variant {
        Variant::A => (500.0, Align2::CENTER_CENTER, Vec2::ZERO),
        Variant::B => (
            (screen.width() - variant_b_list(screen.width())).min(560.0) - 48.0,
            Align2::RIGHT_CENTER,
            vec2(-24.0, 10.0),
        ),
        Variant::C => (
            (screen.width() - 120.0).min(820.0),
            Align2::CENTER_BOTTOM,
            vec2(0.0, -72.0),
        ),
    };
    // Its own id per dialog and layout: egui remembers sizes by id.
    let id = Id::new(("dialog", cx.state.variant.title(), format!("{dialog:?}")));
    let area = Area::new(id)
        .kind(UiKind::Modal)
        .order(Order::Foreground)
        .anchor(align, offset);
    let modal = Modal::new(id)
        .area(area)
        .frame(floating(Color32::from_rgb(0x2B, 0x2C, 0x2F)).inner_margin(24))
        .backdrop_color(Color32::from_black_alpha(150))
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 6.0;
            let height = (screen.height() - 260.0).max(240.0);
            let foot = ScrollArea::vertical()
                .max_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| match dialog {
                    Dialog::Consent(id) => model::plugin(id).map(|p| consent(ui, cx, p)),
                    Dialog::Review(id) => model::plugin(id).map(|p| changes(ui, cx, p)),
                    Dialog::UpdateAll => Some(update_all(ui, cx)),
                    Dialog::Uninstall(id) => model::plugin(id).map(|p| uninstall(ui, cx, p)),
                    Dialog::Report(id) => model::plugin(id).map(|p| report(ui, cx, p)),
                })
                .inner;
            ui.add_space(12.0);
            footer(ui, cx, foot.flatten());
        });
    if modal.should_close() {
        cx.send(Cmd::CloseDialog);
    }
}

/// Width of B's list column, which its dialogs leave visible.
pub fn variant_b_list(window: f32) -> f32 {
    (window * 0.34).clamp(330.0, 420.0)
}

/// The confirming button. `None` for dialogs that only inform.
type Confirm = Option<(Look, String, Cmd)>;

fn footer(ui: &mut Ui, cx: &mut Cx, confirm: Confirm) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.set_min_height(36.0);
        let mut close = "Close";
        if let Some((look, label, cmd)) = confirm {
            close = "Cancel";
            let blocked = match cmd {
                Cmd::Uninstall(_) => None,
                _ => cx.model.catalog_block(),
            };
            let r = button(ui, look, "", &label, vec2(120.0, 36.0), blocked.is_none());
            if r.on_disabled_hover_text(blocked.unwrap_or_default())
                .clicked()
            {
                cx.send(cmd);
            }
        }
        if button(ui, Look::Quiet, "", close, vec2(96.0, 36.0), true).clicked() {
            cx.send(Cmd::CloseDialog);
        }
    });
}

/// `installed`: name the copy on this computer instead of the listing.
fn heading(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin, title: &str, installed: bool) {
    let copy = cx.model.installed(p.id).filter(|_| installed);
    let version = copy.map_or(p.version, |i| i.version);
    let publisher = model::publisher(p, copy);
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(52.0), Sense::hover());
        cx.art.icon(ui.painter(), rect, p);
        ui.add_space(6.0);
        ui.vertical(|ui| {
            line(ui, strong(title, 19.0));
            ui.horizontal(|ui| {
                badge(ui, p.badge);
                line(
                    ui,
                    text(
                        format!("{} {version} by {publisher}", p.name),
                        12.0,
                        TEXT_DIM,
                    ),
                );
            });
        });
    });
    ui.add_space(12.0);
}

fn consent(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin) -> Confirm {
    heading(ui, cx, p, &format!("Install {}?", p.name), false);
    columns(ui, cx, |ui, cx, second| {
        if second {
            ui.label(strong("What it says it uses", 13.0));
            ui.add_space(4.0);
            if p.access.is_empty() {
                item(
                    ui,
                    icon::CHECK,
                    widgets::LINK,
                    "No network, files or credentials",
                    "",
                );
            }
            for a in p.access {
                item(ui, a.glyph, widgets::LINK, a.what, a.why);
            }
            if let Some(paid) = p.paid {
                item(ui, icon::CREDIT_CARD, WARNING, paid, "");
            }
            link(
                ui,
                cx,
                icon::GITHUB_LOGO,
                p.source.trim_start_matches("https://"),
                p.source,
            );
        } else {
            ui.label(strong("Before you install", 13.0));
            ui.add_space(4.0);
            item(
                ui,
                icon::WARNING,
                WARNING,
                "It runs with your account's rights",
                "Like any program you start, it can reach your files and the internet.",
            );
            item(
                ui,
                icon::EYE,
                widgets::LINK,
                "Deckly reviewed this release",
                "A review can miss things. Install it only if you trust the publisher.",
            );
            if let Some(d) = p.disclosure {
                item(ui, icon::INFO, widgets::LINK, "About the publisher", d);
            }
        }
    });
    Some((
        Look::Primary,
        format!("Install {}", short(p)),
        Cmd::ConfirmInstall(p.id),
    ))
}

/// Two parts, side by side when the dialog is wide.
fn columns(ui: &mut Ui, cx: &mut Cx, mut part: impl FnMut(&mut Ui, &mut Cx, bool)) {
    if ui.available_width() > 640.0 {
        ui.columns(2, |cols| {
            for (n, ui) in cols.iter_mut().enumerate() {
                part(ui, cx, n == 1);
            }
        });
    } else {
        part(ui, cx, false);
        ui.add_space(6.0);
        part(ui, cx, true);
    }
}

fn short(p: &Plugin) -> &'static str {
    if p.name.len() > 24 { "plugin" } else { p.name }
}

fn changes(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin) -> Confirm {
    heading(
        ui,
        cx,
        p,
        &format!("Review the update to {}", p.version),
        false,
    );
    review(ui, p);
    ui.add_space(4.0);
    ui.label(strong("Release notes", 13.0));
    widgets::notes(ui, p, 1);
    para(
        ui,
        "If you don't update, the version you have keeps working.",
        12.0,
        TEXT_DIM,
    );
    Some((
        Look::Primary,
        "Accept and update".into(),
        Cmd::ConfirmUpdate(p.id),
    ))
}

fn update_all(ui: &mut Ui, cx: &mut Cx) -> Confirm {
    let plan = cx.model.plan();
    let n = plan.routine.len();
    let title = if n == 1 {
        "Update 1 plugin?".into()
    } else {
        format!("Update {n} plugins?")
    };
    ui.label(strong(title, 19.0));
    ui.add_space(4.0);
    para(
        ui,
        "Plugins restart one at a time. While one restarts, its keys pause for a few seconds. All other keys keep working.",
        13.0,
        TEXT,
    );
    ui.add_space(8.0);
    for id in &plan.routine {
        let Some(p) = model::plugin(id) else { continue };
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
            cx.art.icon(ui.painter(), rect, p);
            ui.add_space(4.0);
            ui.label(text(p.name, 13.0, TEXT));
            if let Some(i) = cx.model.installed(id) {
                let off = if i.enabled { "" } else { ", stays off" };
                ui.label(text(
                    format!("{} to {}{off}", i.version, p.version),
                    12.0,
                    TEXT_DIM,
                ));
            }
        });
    }
    if !plan.review.is_empty() || !plan.excluded.is_empty() {
        ui.add_space(10.0);
        ui.label(strong("Not included", 13.0));
        for id in &plan.review {
            let Some(p) = model::plugin(id) else { continue };
            item(
                ui,
                icon::EYE,
                WARNING,
                p.name,
                &format!("{}. Review it on its own.", widgets::review_short(p)),
            );
        }
        for (id, why) in &plan.excluded {
            item(ui, icon::MINUS, TEXT_DIM, model::name(id), why);
        }
    }
    (n > 0).then(|| (Look::Primary, format!("Update {n}"), Cmd::UpdateAll))
}

fn uninstall(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin) -> Confirm {
    heading(ui, cx, p, &format!("Uninstall {}?", p.name), true);
    let keys = cx.model.installed(p.id).map_or(0, |i| i.keys.len());
    let revoked = cx
        .model
        .installed(p.id)
        .is_some_and(|i| cx.model.revoked(i).is_some());
    let (keys, stay) = match keys {
        0 => ("It isn't on any key.".to_owned(), ""),
        1 => ("1 key uses it.".into(), "The key stays where it is"),
        n => (format!("{n} keys use it."), "They stay where they are"),
    };
    let later = match (stay, revoked) {
        ("", _) => "",
        (_, true) => ", but this version can't be installed again.",
        (_, false) => ", for when you install the plugin again.",
    };
    let message = format!("{keys} {stay}{later}");
    para(ui, message, 13.0, TEXT);
    ui.add_space(8.0);
    ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, TEXT_DIM);
    ui.checkbox(
        &mut cx.state.remove_data,
        text("Also remove its data", 13.0, TEXT),
    );
    ui.checkbox(
        &mut cx.state.remove_secrets,
        text("Also remove its saved credentials", 13.0, TEXT),
    );
    Some((Look::Danger, "Uninstall".into(), Cmd::Uninstall(p.id)))
}

fn report(ui: &mut Ui, cx: &mut Cx, p: &'static Plugin) -> Confirm {
    heading(ui, cx, p, "Report a problem", true);
    columns(ui, cx, |ui, cx, second| {
        if second {
            item(
                ui,
                icon::SHIELD_WARNING,
                DANGER,
                "Security or trust concern",
                "Send it privately to Deckly's maintainers. Please don't post details in public until it's fixed.",
            );
            link(
                ui,
                cx,
                icon::LOCK_KEY,
                "Report privately",
                "https://github.com/deckly-app/Deckly/security/advisories/new",
            );
        } else {
            let (body, url) = if p.source.is_empty() {
                (
                    "This plugin was added from a file, so Deckly doesn't know where its publisher takes reports.",
                    String::new(),
                )
            } else {
                (
                    "Something doesn't work or looks wrong. This opens the publisher's public issue list.",
                    format!("{}/issues", p.source),
                )
            };
            item(ui, icon::BUG, widgets::LINK, "Bug or question", body);
            if !url.is_empty() {
                link(ui, cx, icon::ARROW_SQUARE_OUT, "Open public issues", &url);
            }
        }
    });
    None
}
