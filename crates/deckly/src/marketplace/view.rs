//! Draws the Marketplace window: categories on the left, cards in the
//! middle, and a page of its own for each plugin. The layout is design A,
//! "Storefront" (deckly-app/Deckly#18).

use super::listing::{Listed, clean, explain};
use super::picture::Picture;
use super::source::Problem;
use super::{Phase, Slot, View, Window, date, last_checked};
use crate::logo;
use crate::theme::{
    ACCENT, KEY_BORDER, LIST, LIST_HEADER, POPUP, PREF_FIELD, PREF_STRIP, SUCCESS, TEXT, TEXT_DIM,
    TEXT_FAINT, WARNING, bold, font,
};
use deckly_catalog::{Badge, Details, Image};
use eframe::egui::{
    self, Align, Align2, Button, Color32, ColorImage, CornerRadius, CursorIcon, FontId, Frame, Id,
    Key, Label, Layout, Margin, Modifiers, Rect, Response, RichText, ScrollArea, Sense, Stroke,
    StrokeKind, TextureId, TextureOptions, Ui, Vec2, WidgetInfo, WidgetType,
    emath::GuiRounding as _, pos2, vec2,
};
use egui_phosphor::regular as icon;
use std::sync::Arc;
use std::time::SystemTime;

mod installed;
mod linked;
mod missing;
mod update_all;

pub use installed::Removal;
pub(super) use missing::Restore;

const SIDE: f32 = 208.0;
const CARD: Color32 = LIST_HEADER;
const CARD_HOVER: Color32 = POPUP;
/// The accent colour, light enough for small text.
const LINK: Color32 = Color32::from_rgb(0x7F, 0xB2, 0xF5);
const SOFT: Color32 = Color32::from_rgb(0xC4, 0xC4, 0xC4);
/// Behind the artwork of a plugin whose icon is not there.
pub const NO_ICON: Color32 = Color32::from_rgb(0x4A, 0x55, 0x66);
const CARD_WIDTH: f32 = 236.0;
const CARD_HEIGHT: f32 = 226.0;
const CARD_ART: f32 = 76.0;
const GAP: f32 = 16.0;
/// The most height a plugin's banner takes on its page.
const BANNER_HEIGHT: f32 = 320.0;
/// The banner `deckly-cli screenshot` makes; its room is kept while one loads.
const BANNER_SHAPE: Vec2 = vec2(1600.0, 560.0);
const MAX_QUERY_CHARS: usize = 200;
/// How long the button says that the link was copied.
const COPIED_SECONDS: f64 = 2.0;
/// Where the registry takes reports. The page also leads to the private way
/// for security problems.
const REPORT: &str = "https://github.com/deckly-app/marketplace/issues/new/choose";

impl Window {
    pub(super) fn contents(&mut self, ui: &mut Ui) {
        self.refresh_copies();
        self.refresh_missing();
        self.shortcuts(ui);
        egui::Panel::left("marketplace-side")
            .exact_size(SIDE)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(PREF_STRIP)
                    .inner_margin(Margin::symmetric(12, 16)),
            )
            .show(ui, |ui| self.side(ui));
        egui::CentralPanel::no_frame()
            .frame(Frame::new().fill(LIST))
            .show(ui, |ui| match self.selected.clone() {
                Some(plugin) => self.page(ui, &plugin),
                None if self.linked.is_some() => self.not_found(ui),
                None if self.view == View::Installed => self.installed(ui),
                None if self.view == View::Updates => self.updates(ui),
                None if self.view == View::Missing => self.missing(ui),
                None => self.discover(ui),
            });
        self.enlarged_picture(ui);
        self.questions(ui);
    }

    fn shortcuts(&mut self, ui: &Ui) {
        let (find, back) = ui.ctx().input_mut(|i| {
            let find = i.consume_key(Modifiers::COMMAND, Key::F);
            // Escape closes what is in front of the page first.
            let front = self.enlarged.is_some()
                || self.consent.is_some()
                || self.removal.is_some()
                || self.reviewed.is_some()
                || self.going_back.is_some()
                || self.update_all.is_some()
                || self.restore.asks();
            let page = self.selected.is_some() && !front;
            let find = find && !front;
            (find, page && i.consume_key(Modifiers::NONE, Key::Escape))
        });
        if find || back {
            self.select(None);
            if find {
                self.view = View::Discover;
            }
            self.focus_search |= find;
        }
    }

    // ----- side bar ------------------------------------------------------

    fn side(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
            let id = Id::new("marketplace-logo");
            let logo = ui.data(|d| d.get_temp::<Picture>(id)).unwrap_or_else(|| {
                let icon = logo::window_icon();
                let size = [icon.width as usize, icon.height as usize];
                let image = ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
                let logo = Picture::new("marketplace-logo", image);
                ui.data_mut(|d| d.insert_temp(id, logo.clone()));
                logo
            });
            paint_picture(ui, rect, &logo, CornerRadius::ZERO, FULL);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(strong("Deckly", 15.0));
                ui.label(text("Marketplace", 12.0, TEXT_DIM));
            });
        });
        if self.source.as_ref().is_some_and(|s| s.test) {
            ui.add_space(10.0);
            para(ui, "Test catalog. Every listing is made up.", 12.0, WARNING);
        }
        ui.add_space(18.0);
        ui.spacing_mut().item_spacing.y = 3.0;
        let discover = self.view == View::Discover;
        let everything = discover && self.category.is_none();
        let mut pick = None;
        if side_row(ui, icon::STOREFRONT, "Discover", everything, 0) {
            pick = Some(None);
        }
        let installed = self.view == View::Installed;
        if side_row(ui, icon::PUZZLE_PIECE, "Installed", installed, 0) {
            self.select(None);
            self.view = View::Installed;
        }
        let (on, count) = (self.view == View::Updates, self.updates_to_tell());
        if side_row(ui, icon::ARROWS_CLOCKWISE, "Updates", on, count) {
            self.select(None);
            self.view = View::Updates;
        }
        self.missing_row(ui);
        let index = self.index.clone().filter(|i| !i.is_empty());
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let Some(index) = index else { return };
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(text("Categories", 12.0, TEXT_DIM));
            });
            for category in index.categories(self.unavailable) {
                let on = discover && self.category.as_ref() == Some(&category.key);
                if side_row(ui, "", &category.label, on, 0) {
                    pick = Some(Some(category.key.clone()));
                }
            }
        });
        if let Some(category) = pick {
            self.show_category(category);
        }
    }

    // ----- cards ---------------------------------------------------------

    fn discover(&mut self, ui: &mut Ui) {
        if self.phase() != Phase::Browse {
            page_frame().show(ui, |ui| self.no_catalog(ui));
            return;
        }
        // The search stays in place while the cards scroll.
        egui::Panel::top("marketplace-search")
            .show_separator_line(false)
            .frame(Frame::new().inner_margin(Margin {
                left: 28,
                right: 28,
                top: 20,
                bottom: 14,
            }))
            .show(ui, |ui| {
                let switch_width = 150.0;
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - switch_width - GAP).clamp(160.0, 520.0);
                    self.search_field(ui, width);
                    // After the field, so that no frame shows old results.
                    let unavailable = self.found().unavailable;
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        self.unavailable_switch(ui, unavailable);
                    });
                });
                self.catalog_notice(ui);
            });
        let found = self.found();
        ScrollArea::vertical()
            .id_salt(("marketplace-cards", &self.query, &self.category))
            .auto_shrink(false)
            .show(ui, |ui| {
                let margin = Margin {
                    left: 28,
                    right: 28,
                    top: 0,
                    bottom: 24,
                };
                Frame::new().inner_margin(margin).show(ui, |ui| {
                    if found.rows.is_empty() {
                        self.nothing_found(ui, found.unavailable);
                        return;
                    }
                    let title = self.title();
                    ui.horizontal(|ui| {
                        line(ui, strong(title, 17.0));
                        let n = found.rows.len();
                        let count = if n == 1 {
                            "1 plugin".into()
                        } else {
                            format!("{n} plugins")
                        };
                        ui.label(text(count, 12.0, TEXT_DIM));
                    });
                    ui.add_space(8.0);
                    self.cards(ui, &found.rows);
                });
            });
    }

    fn title(&self) -> String {
        let query = self.query.trim();
        let label = self.category.as_ref().and_then(|key| {
            let mut all = self.index.as_ref()?.categories(true);
            all.find(|c| c.key == *key).map(|c| c.label.clone())
        });
        match (query.is_empty(), label) {
            (true, None) => "All plugins".into(),
            (true, Some(label)) => label,
            (false, None) => format!("Results for \"{}\"", clean(query)),
            (false, Some(label)) => format!("Results for \"{}\" in {label}", clean(query)),
        }
    }

    fn cards(&mut self, ui: &mut Ui, rows: &[Arc<Listed>]) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let width = ui.available_width();
        let columns = ((width + GAP) / (CARD_WIDTH + GAP)).floor().max(1.0);
        let size = vec2((width - GAP * (columns - 1.0)) / columns, CARD_HEIGHT);
        // One row more on both sides, so that Tab can go on to it.
        let near = ui.clip_rect().expand2(vec2(0.0, CARD_HEIGHT + GAP));
        for row in rows.chunks(columns as usize) {
            let (rect, _) = ui.allocate_exact_size(vec2(width, CARD_HEIGHT), Sense::hover());
            if near.intersects(rect) {
                for (n, plugin) in row.iter().enumerate() {
                    let at = rect.min + vec2(n as f32 * (size.x + GAP), 0.0);
                    self.card(ui, Rect::from_min_size(at, size), plugin);
                }
            }
            ui.add_space(GAP);
        }
    }

    fn card(&mut self, ui: &mut Ui, rect: Rect, plugin: &Arc<Listed>) {
        let mut spoken = format!("{} by {}", plugin.name, plugin.publisher);
        let copy = self.copy_of(plugin).filter(|c| c.is_from(plugin));
        let here = copy.is_some();
        let update = copy.is_some_and(|c| c.is_older_than(plugin));
        if update {
            spoken.push_str(", installed, update available");
        } else if here {
            spoken.push_str(", installed");
        } else if plugin.suspended.is_some() {
            spoken.push_str(", paused by the maintainers");
        } else if !plugin.available() {
            spoken.push_str(", not available on this computer");
        }
        let r = area(ui, rect, Id::new(("card", &plugin.id)), &spoken, false);
        if r.gained_focus() {
            r.scroll_to_me(None);
        }
        if r.clicked() {
            self.focus_back = r.has_focus();
            self.select(Some(plugin.clone()));
        }
        if !ui.is_rect_visible(rect) {
            return;
        }
        let fill = if r.hovered() { CARD_HOVER } else { CARD };
        let line = if r.has_focus() { LINK } else { fill };
        let radius = CornerRadius::same(10);
        ui.painter().rect(
            rect,
            radius,
            fill,
            Stroke::new(1.5, line),
            StrokeKind::Inside,
        );
        let picture = self.icon(ui.ctx().cumulative_frame_nr(), &plugin.icon);
        let art = Rect::from_min_size(rect.min, vec2(rect.width(), CARD_ART)).shrink(1.5);
        let top = CornerRadius {
            sw: 0,
            se: 0,
            ..radius
        };
        artwork(ui, art, top, picture.as_ref());
        let pad = 14.0;
        let icon_rect = Rect::from_min_size(
            pos2(rect.left() + pad, art.bottom() - 22.0),
            Vec2::splat(46.0),
        );
        ui.painter()
            .rect_filled(icon_rect.expand(3.0), CornerRadius::same(11), fill);
        plugin_icon(ui, icon_rect, picture.as_ref());
        paint_badge(
            ui,
            pos2(icon_rect.right() + 10.0, art.bottom() + 6.0),
            plugin.badge,
        );
        let row = |y: f32, h: f32| {
            Rect::from_min_size(rect.min + vec2(pad, y), vec2(rect.width() - pad * 2.0, h))
        };
        paint_text(ui, row(109.0, 20.0), &plugin.name, bold(14.0), TEXT, 1);
        match plugin.matching_action(&self.query) {
            Some(action) => {
                let action = format!("Has the action {action}");
                paint_text(ui, row(130.0, 16.0), &action, font(12.0), LINK, 1);
            }
            None => paint_text(
                ui,
                row(130.0, 16.0),
                &plugin.publisher,
                font(12.0),
                TEXT_DIM,
                1,
            ),
        }
        paint_text(ui, row(150.0, 36.0), &plugin.summary, font(12.0), SOFT, 2);
        let foot = row(198.0, 16.0);
        if update {
            let label = format!("{}  Update to {}", icon::ARROW_CIRCLE_UP, plugin.version);
            paint_text(ui, foot, &label, font(12.0), LINK, 1);
        } else if here {
            let label = format!("{}  Installed", icon::CHECK_CIRCLE);
            paint_text(ui, foot, &label, font(12.0), SUCCESS, 1);
        } else if let Some(why) = &plugin.suspended {
            let label = format!("{}  Paused by the maintainers", icon::PAUSE_CIRCLE);
            paint_text(ui, foot, &label, font(12.0), WARNING, 1);
            r.on_hover_text(why);
        } else if plugin.available() {
            let categories = plugin.categories.join(", ");
            paint_text(ui, foot, &categories, font(12.0), TEXT_DIM, 1);
        } else {
            let label = format!("{}  Not available", icon::INFO);
            paint_text(ui, foot, &label, font(12.0), WARNING, 1);
            r.on_hover_text(explain(&plugin.reasons));
        }
    }

    fn search_field(&mut self, ui: &mut Ui, width: f32) {
        const HINT: &str = "Search plugins and actions";
        let (rect, _) = ui.allocate_exact_size(vec2(width, 34.0), Sense::hover());
        let id = Id::new("marketplace-query");
        let focused = ui.memory(|m| m.has_focus(id));
        ui.painter().rect(
            rect,
            CornerRadius::same(6),
            PREF_STRIP,
            Stroke::new(1.0, if focused { LINK } else { KEY_BORDER }),
            StrokeKind::Inside,
        );
        ui.painter().text(
            pos2(rect.left() + 18.0, rect.center().y),
            Align2::CENTER_CENTER,
            icon::MAGNIFYING_GLASS,
            font(15.0),
            TEXT_DIM,
        );
        let clear = !self.query.is_empty();
        let edit = Rect::from_min_max(
            pos2(rect.left() + 34.0, rect.top() + 9.0),
            pos2(
                rect.right() - if clear { 34.0 } else { 10.0 },
                rect.bottom() - 5.0,
            ),
        );
        let field = egui::TextEdit::singleline(&mut self.query)
            .id(id)
            .char_limit(MAX_QUERY_CHARS)
            .hint_text(text(HINT, 13.0, TEXT_DIM))
            .frame(Frame::NONE)
            .font(font(13.0));
        let r = place(ui, edit, "query", |ui| ui.add_sized(edit.size(), field));
        r.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, HINT));
        if std::mem::take(&mut self.focus_search) {
            r.request_focus();
        }
        let mut changed = r.changed();
        if clear {
            let at = pos2(rect.right() - 18.0, rect.center().y);
            let at = Rect::from_center_size(at, Vec2::splat(26.0));
            if place(ui, at, "clear", |ui| {
                icon_button(ui, icon::X, "Clear search")
            })
            .clicked()
            {
                self.query.clear();
                changed = true;
            }
        }
        if changed {
            self.found = None;
        }
    }

    /// Shows the plugins that do not work here too. Laid out from the right.
    fn unavailable_switch(&mut self, ui: &mut Ui, count: usize) {
        if count == 0 && !self.unavailable {
            return;
        }
        let hover = "Show plugins that don't work on this computer";
        ui.label(text(format!("Unavailable ({count})"), 12.0, TEXT_DIM))
            .on_hover_text(hover);
        if switch(ui, self.unavailable, hover).clicked() {
            self.unavailable = !self.unavailable;
            self.found = None;
            // Its category may have gone with the unavailable plugins.
            let gone = self.index.as_ref().is_some_and(|index| {
                let shown =
                    |key: &String| index.categories(self.unavailable).any(|c| c.key == *key);
                self.category.as_ref().is_some_and(|key| !shown(key))
            });
            if gone {
                self.category = None;
            }
        }
    }

    // ----- states --------------------------------------------------------

    /// Says that the catalog is a saved one, if it is.
    fn catalog_notice(&mut self, ui: &mut Ui) {
        if self.updates.is_some() {
            let saved = self.issued.map(date).unwrap_or_default();
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(13.0).color(TEXT_DIM));
                let what = format!("Catalog of {saved}. Looking for a newer one.");
                ui.label(text(what, 12.0, TEXT_DIM));
            });
            return;
        }
        let Some(notice) = self.notice(SystemTime::now()) else {
            return;
        };
        let (glyph, why) = match &self.problem {
            Some(Problem::Refused(why)) => (icon::SHIELD_WARNING, why.clone()),
            Some(Problem::Offline(why)) => (icon::WIFI_SLASH, why.clone()),
            None => return,
        };
        ui.add_space(12.0);
        if banner(ui, glyph, &notice, &why, Some("Try again")) {
            self.reload(ui.ctx());
        }
    }

    /// The main area when there is nothing to browse.
    fn no_catalog(&mut self, ui: &mut Ui) {
        const KEEPS: &str = "Your keys and installed plugins keep working.";
        let mut retry = false;
        match self.phase() {
            Phase::Browse => {}
            Phase::NotYet => placeholder(
                ui,
                Some(icon::STOREFRONT),
                "The Marketplace is not available yet",
                "This version of Deckly has no plugin catalog to show. You can add a plugin \
                 from a file or a folder in the Plugins panel.",
                |_| {},
            ),
            Phase::Loading => placeholder(ui, None, "Loading the catalog", KEEPS, |_| {}),
            Phase::Empty => {
                self.catalog_notice(ui);
                placeholder(
                    ui,
                    Some(icon::PACKAGE),
                    "No plugins yet",
                    "The Marketplace is empty right now. You can still add a plugin from a file \
                     or a folder in the Plugins panel.",
                    |_| {},
                );
            }
            Phase::Failed(problem) => {
                let (glyph, title, body, why) = match problem {
                    Problem::Offline(why) => (
                        icon::WIFI_SLASH,
                        "The Marketplace can't be reached",
                        "There is no catalog on this computer to show instead. Check your \
                         internet connection and try again.",
                        why,
                    ),
                    Problem::Refused(why) => (
                        icon::SHIELD_WARNING,
                        "The catalog could not be verified",
                        "Deckly shows plugins only from a catalog that it could check, and there \
                         is none right now.",
                        why,
                    ),
                };
                let why = short(why);
                placeholder(ui, Some(glyph), title, &format!("{body} {KEEPS}"), |ui| {
                    para(ui, &why, 11.0, TEXT_DIM);
                    ui.add_space(8.0);
                    retry = button(ui, "", "Try again").clicked();
                });
            }
        }
        if retry {
            self.problem = None;
            self.reload(ui.ctx());
        }
    }

    fn nothing_found(&mut self, ui: &mut Ui, unavailable: usize) {
        let body = match unavailable {
            0 => "Try another word, or search for what a key should do.".into(),
            1 => "1 matching plugin does not work on this computer.".into(),
            n => format!("{n} matching plugins do not work on this computer."),
        };
        let (mut reveal, mut clear) = (false, false);
        placeholder(
            ui,
            Some(icon::MAGNIFYING_GLASS),
            "No plugins found",
            &body,
            |ui| {
                if unavailable > 0 {
                    reveal = button(ui, icon::EYE, "Show them anyway").clicked();
                    ui.add_space(6.0);
                }
                if !self.query.is_empty() || self.category.is_some() {
                    clear = button(ui, icon::X, "Clear search").clicked();
                }
            },
        );
        if reveal {
            self.unavailable = true;
            self.found = None;
        }
        if clear {
            self.query.clear();
            self.show_category(None);
        }
    }

    // ----- one plugin ----------------------------------------------------

    fn page(&mut self, ui: &mut Ui, plugin: &Arc<Listed>) {
        self.want_details(plugin);
        ScrollArea::vertical()
            .id_salt(("marketplace-page", &plugin.id))
            .auto_shrink(false)
            .show(ui, |ui| {
                page_frame().show(ui, |ui| {
                    let to = match self.view {
                        View::Discover => "Back to Discover",
                        View::Installed => "Back to Installed",
                        View::Updates => "Back to Updates",
                        View::Missing => "Back to Missing",
                    };
                    let back = ui
                        .horizontal(|ui| {
                            let back = button(ui, icon::ARROW_LEFT, to);
                            // A test catalog has no website.
                            if self.source.as_ref().is_some_and(|s| !s.test) {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    self.share(ui, &plugin.id);
                                });
                            }
                            back
                        })
                        .inner;
                    if std::mem::take(&mut self.focus_back) {
                        back.request_focus();
                    }
                    if back.clicked() {
                        self.select(None);
                    }
                    self.catalog_notice(ui);
                    ui.add_space(12.0);
                    self.page_head(ui, plugin);
                    ui.add_space(14.0);
                    self.install_controls(ui, plugin);
                    self.standing(ui, plugin);
                    if !plugin.works_here() {
                        let why = format!(
                            "Not available on this computer. {}",
                            explain(&plugin.reasons)
                        );
                        banner(ui, icon::INFO, &why, "", None);
                        ui.add_space(14.0);
                    } else if let Some((version, why)) = &plugin.newer {
                        let why = format!(
                            "Version {version} is newer, but it does not work on this computer. {}",
                            explain(why)
                        );
                        banner(ui, icon::INFO, &why, "", None);
                        ui.add_space(14.0);
                    }
                    let details = match self.details.take() {
                        Some((hash, Slot::Ready(details))) => {
                            self.page_body(ui, plugin, Some(&details));
                            Some((hash, Slot::Ready(details)))
                        }
                        other => {
                            let failed = match &other {
                                Some((_, Slot::Failed(problem))) => Some(problem.clone()),
                                _ => None,
                            };
                            // Trying again clears it.
                            self.details = other;
                            self.details_missing(ui, failed);
                            self.page_body(ui, plugin, None);
                            self.details.take()
                        }
                    };
                    self.details = details;
                });
            });
    }

    /// The plugin's page on the website: to open it, and to send to somebody.
    fn share(&mut self, ui: &mut Ui, id: &str) {
        let address = super::site::web_page(id);
        let now = ui.input(|i| i.time);
        let left = self.copied.map_or(0.0, |at| at + COPIED_SECONDS - now);
        let (glyph, label) = if left > 0.0 {
            ui.ctx().request_repaint_after_secs(left as f32);
            (icon::CHECK, "Link copied")
        } else {
            (icon::LINK, "Copy link")
        };
        if button(ui, glyph, label).on_hover_text(&address).clicked() {
            ui.ctx().copy_text(address.clone());
            self.copied = Some(now);
        }
        let open = button(ui, icon::GLOBE, "Open on the web");
        if open.on_hover_text(&address).clicked() {
            self.link = Some(address);
        }
    }

    /// What the maintainers decided about the plugin.
    fn standing(&mut self, ui: &mut Ui, plugin: &Listed) {
        let here = self.copy_of(plugin).is_some_and(|c| c.is_from(plugin));
        if let Some(why) = &plugin.suspended {
            let then = match here {
                true => " The copy on this computer goes on as it is.",
                false => "",
            };
            let what = format!(
                "The maintainers paused this plugin: {}. For now nobody can install or update \
                 it.{then}",
                sentence(why)
            );
            banner(ui, icon::PAUSE_CIRCLE, &what, "", None);
            ui.add_space(14.0);
        }
        if let Some(why) = &plugin.unlisted {
            let what = format!(
                "This plugin is not listed any more: {}. Copies that are installed go on and \
                 still get updates; it cannot be installed anew.",
                sentence(why)
            );
            banner(ui, icon::INFO, &what, "", None);
            ui.add_space(14.0);
        }
        if let Some((why, instead)) = &plugin.deprecated {
            let index = self.index.as_ref();
            let instead = instead.as_ref().and_then(|id| index?.get(id));
            let instead = instead.filter(|p| p.installable()).cloned();
            let mut what = format!("This plugin is no longer recommended: {}.", sentence(why));
            if let Some(instead) = &instead {
                what.push_str(&format!(" Use {} instead.", instead.name));
            }
            let action = instead.as_ref().map(|_| "Show it");
            if banner(ui, icon::INFO, &what, "", action) {
                self.select(instead);
            }
            ui.add_space(14.0);
        }
    }

    /// Says why the description, access and screenshots are not there.
    fn details_missing(&mut self, ui: &mut Ui, problem: Option<Problem>) {
        let retry = match problem {
            None => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(16.0).color(LINK));
                    ui.label(text("Loading the details", 13.0, TEXT_DIM));
                });
                false
            }
            Some(Problem::Offline(why)) => banner(
                ui,
                icon::WIFI_SLASH,
                "The description, costs, declared access and screenshots are not saved on this \
                 computer, and the Marketplace can't be reached.",
                &why,
                Some("Try again"),
            ),
            Some(Problem::Refused(why)) => banner(
                ui,
                icon::SHIELD_WARNING,
                "The description, costs, declared access and screenshots did not match the \
                 catalog, so Deckly does not show them.",
                &why,
                Some("Try again"),
            ),
        };
        ui.add_space(14.0);
        if retry {
            self.reload(ui.ctx());
        }
    }

    fn page_head(&mut self, ui: &mut Ui, plugin: &Arc<Listed>) {
        let picture = self.icon(ui.ctx().cumulative_frame_nr(), &plugin.icon);
        let banner = match &self.details {
            Some((_, Slot::Ready(details))) => details.banner.clone(),
            _ => None,
        };
        if let Some(image) = &banner {
            self.want_picture(image);
        }
        // Without a banner there is nothing to see there but the icon again.
        if let Some(banner) = &banner {
            let radius = CornerRadius::same(12);
            let loaded = self.pictures.get(&banner.sha256);
            let shape = match loaded {
                Some(Slot::Ready(image)) => image.size(),
                _ => BANNER_SHAPE,
            };
            let size = whole(shape, vec2(ui.available_width(), BANNER_HEIGHT));
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            match loaded {
                Some(Slot::Ready(image)) => {
                    let uv = cover(image.size(), rect.size());
                    paint_picture(ui, rect, image, radius, uv);
                }
                _ => artwork(ui, rect, radius, picture.as_ref()),
            }
            ui.add_space(14.0);
        }
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(72.0), Sense::hover());
            plugin_icon(ui, rect, picture.as_ref());
            ui.add_space(6.0);
            let status_width = 190.0;
            ui.vertical(|ui| {
                ui.set_width((ui.available_width() - status_width).max(120.0));
                let size = if plugin.name.chars().count() > 34 {
                    18.0
                } else {
                    25.0
                };
                ui.add(Label::new(strong(&plugin.name, size)).wrap());
                ui.horizontal(|ui| {
                    badge(ui, plugin.badge);
                    let by = format!("by {}, version {}", plugin.publisher, plugin.version);
                    line(ui, text(by, 13.0, TEXT_DIM));
                });
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (glyph, label, color) = if plugin.suspended.is_some() {
                    (icon::PAUSE_CIRCLE, "Paused", WARNING)
                } else if plugin.available() {
                    (icon::CHECK_CIRCLE, "Works on this computer", SUCCESS)
                } else {
                    (icon::PROHIBIT, "Not available", WARNING)
                };
                ui.label(text(label, 13.0, color));
                ui.label(text(glyph, 17.0, color));
            });
        });
    }

    fn page_body(&mut self, ui: &mut Ui, plugin: &Arc<Listed>, details: Option<&Details>) {
        const FACTS: f32 = 270.0;
        const BETWEEN: f32 = 28.0;
        let full = ui.available_width();
        if full < 620.0 {
            self.about(ui, plugin, details);
            ui.add_space(20.0);
            self.facts(ui, plugin, details);
            return;
        }
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.vertical(|ui| {
                ui.set_width(full - FACTS - BETWEEN);
                self.about(ui, plugin, details);
            });
            ui.add_space(BETWEEN);
            ui.vertical(|ui| {
                ui.set_width(FACTS);
                self.facts(ui, plugin, details);
            });
        });
    }

    fn about(&mut self, ui: &mut Ui, plugin: &Listed, details: Option<&Details>) {
        ui.spacing_mut().item_spacing.x = 8.0;
        let description = details.map(|d| clean(&d.description)).unwrap_or_default();
        match description.trim() {
            "" => para(ui, &plugin.summary, 14.0, TEXT),
            description => para(ui, description, 14.0, TEXT),
        };
        if let Some(details) = details.filter(|d| !d.screenshots.is_empty()) {
            section(ui, "Screenshots");
            self.screenshots(ui, &plugin.name, &details.screenshots);
        }
        section(
            ui,
            &match plugin.actions.len() {
                1 => "1 action for your keys".into(),
                n => format!("{n} actions for your keys"),
            },
        );
        for (name, id) in &plugin.actions {
            ui.horizontal_top(|ui| {
                ui.label(text(icon::HAND_TAP, 15.0, TEXT_DIM));
                ui.add(Label::new(text(name, 13.0, TEXT)).wrap())
                    .on_hover_text(id);
            });
        }
        if let Some(details) = details {
            // For an update it is next to the button already.
            let copy = self.copy_of(plugin);
            if !copy.is_some_and(|c| c.is_older_than(plugin)) {
                section(ui, &format!("What's new in {}", plugin.version));
                changes(ui, details);
            }
        }
    }

    fn screenshots(&mut self, ui: &mut Ui, name: &str, images: &[Image]) {
        let width = ui.available_width();
        let columns = if images.len() == 1 || width < 380.0 {
            1
        } else {
            2
        };
        let gap = 10.0;
        let w = (width - gap * (columns - 1) as f32) / columns as f32;
        let w = w.min(520.0);
        let mut n = 0;
        for row in images.chunks(columns) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for image in row {
                    n += 1;
                    let label = format!("Screenshot {n} of {} of {name}", images.len());
                    self.screenshot(ui, w, image, &label);
                }
            });
            ui.add_space(gap - ui.spacing().item_spacing.y);
        }
    }

    fn screenshot(&mut self, ui: &mut Ui, width: f32, image: &Image, label: &str) {
        self.want_picture(image);
        // The size is known before the picture is, so nothing moves later.
        let (rect, _) = ui.allocate_exact_size(vec2(width, width * 0.625), Sense::hover());
        let radius = CornerRadius::same(8);
        ui.painter().rect_filled(rect, radius, PREF_STRIP);
        match self.pictures.get(&image.sha256) {
            Some(Slot::Ready(picture)) => {
                let size = picture.size();
                let scale = (rect.width() / size.x).min(rect.height() / size.y);
                let shown = Rect::from_center_size(rect.center(), size * scale);
                paint_picture(ui, shown, picture, radius, FULL);
                let id = ui.id().with(("screenshot", label));
                let r = area(ui, rect, id, label, true).on_hover_text("Show it larger");
                if r.clicked() {
                    self.enlarged = Some(image.sha256.clone());
                }
            }
            Some(Slot::Failed(problem)) => {
                let why = match problem {
                    Problem::Offline(_) => "Not saved on this computer",
                    Problem::Refused(_) => "This picture can't be shown",
                };
                let what = format!("{}  {why}", icon::IMAGE_BROKEN);
                place(ui, rect, label, |ui| {
                    ui.centered_and_justified(|ui| ui.label(text(what, 12.0, TEXT_DIM)))
                });
            }
            _ => {
                let at = Rect::from_center_size(rect.center(), Vec2::splat(22.0));
                place(ui, at, label, |ui| {
                    ui.add(egui::Spinner::new().size(22.0).color(TEXT_DIM))
                });
            }
        }
    }

    fn enlarged_picture(&mut self, ui: &mut Ui) {
        let shown = self.enlarged.as_ref().and_then(|e| self.pictures.get(e));
        let Some(Slot::Ready(picture)) = shown else {
            self.enlarged = None;
            return;
        };
        let room = ui.ctx().content_rect().size() - vec2(60.0, 110.0);
        let size = picture.size();
        // Larger than it is, a screenshot of small keys only gets blurry.
        let scale = (room.x / size.x).min(room.y / size.y).min(1.0);
        let modal = egui::Modal::new(Id::new("marketplace-picture"))
            .frame(
                Frame::new()
                    .fill(PREF_STRIP)
                    .inner_margin(10)
                    .corner_radius(10),
            )
            .show(ui.ctx(), |ui| {
                let (rect, _) = ui.allocate_exact_size(size * scale.max(0.05), Sense::hover());
                paint_picture(ui, rect, picture, CornerRadius::same(4), FULL);
                ui.vertical_centered(|ui| button(ui, icon::X, "Close").clicked())
                    .inner
            });
        if modal.inner || modal.should_close() {
            self.enlarged = None;
        }
    }

    fn facts(&mut self, ui: &mut Ui, plugin: &Listed, details: Option<&Details>) {
        ui.spacing_mut().item_spacing.x = 8.0;
        if let Some(details) = details {
            boxed(ui, "Costs", |ui| costs(ui, details));
            ui.add_space(8.0);
            boxed(ui, "Declared access", |ui| access(ui, details));
            ui.add_space(8.0);
        }
        boxed(ui, "Details", |ui| {
            fact(ui, "Version", &plugin.version);
            fact(ui, "Publisher", &plugin.publisher);
            // A display name alone does not say who somebody is.
            fact(ui, "Publisher ID", &plugin.publisher_id);
            fact(ui, "Runs on", &plugin.systems.join(", "));
            fact(ui, "License", &plugin.license);
            if let Some(bytes) = plugin.download {
                fact(ui, "Download", &size_text(bytes));
            }
            fact(ui, "Plugin ID", &plugin.id);
            fact(ui, "Reviewed source", &plugin.revision);
            ui.add_space(4.0);
            self.link(ui, icon::GIT_BRANCH, "Source code", &plugin.repository);
            if let Some(details) = details {
                self.link(ui, icon::LIFEBUOY, "Support", &details.support_url);
            }
            self.link(ui, icon::FLAG, "Report a problem", REPORT);
            para(
                ui,
                "For a listing that breaks a rule or a security problem, which you can report \
                 in private. If the plugin does not work, ask its publisher.",
                11.0,
                TEXT_DIM,
            );
        });
    }

    /// A link with its address in full: the publisher chose it.
    fn link(&mut self, ui: &mut Ui, glyph: &str, label: &str, url: &str) {
        let r = ui
            .add(
                Label::new(text(format!("{glyph}  {label}"), 13.0, LINK))
                    .selectable(false)
                    .sense(Sense::click()),
            )
            .on_hover_cursor(CursorIcon::PointingHand);
        r.widget_info(|| WidgetInfo::labeled(WidgetType::Link, true, format!("{label}: {url}")));
        focus_ring(ui, &r, 3);
        if r.clicked() {
            self.link = Some(url.to_owned());
        }
        ui.add(Label::new(text(url, 11.0, TEXT_DIM)).wrap());
        ui.add_space(4.0);
    }
}

fn changes(ui: &mut Ui, details: &Details) {
    let changes = clean(&details.changelog);
    match changes.trim() {
        "" => para(ui, "The publisher wrote nothing about it.", 13.0, TEXT_DIM),
        changes => para(ui, changes, 13.0, TEXT),
    };
}

fn costs(ui: &mut Ui, details: &Details) {
    if details.paid_services.is_empty() {
        item(
            ui,
            icon::CHECK,
            SUCCESS,
            "Free",
            "The publisher names no paid service.",
        );
        return;
    }
    for service in &details.paid_services {
        item(ui, icon::CREDIT_CARD, WARNING, &clean(service), "");
    }
    para(
        ui,
        "The plugin is free. It can use or need the paid services above.",
        12.0,
        TEXT_DIM,
    );
}

fn access(ui: &mut Ui, details: &Details) {
    if details.access.is_empty() {
        item(ui, icon::CHECK, SUCCESS, "Nothing declared", "");
    }
    for access in &details.access {
        let (what, why) = (clean(&access.what), clean(&access.why));
        item(ui, icon::KEY, LINK, &what, &why);
    }
    para(
        ui,
        "This is what the publisher says. Deckly does not enforce it: a plugin runs with all \
         the rights of your user account.",
        11.0,
        TEXT_DIM,
    );
}

// ----- pieces ------------------------------------------------------------

fn page_frame() -> Frame {
    Frame::new().inner_margin(Margin {
        left: 28,
        right: 28,
        top: 18,
        bottom: 28,
    })
}

fn text(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).font(font(size)).color(color)
}

fn strong(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(bold(size)).color(TEXT)
}

/// A paragraph with room between its lines.
fn para(ui: &mut Ui, value: &str, size: f32, color: Color32) -> Response {
    let value = text(value, size, color).line_height(Some((size * 1.45).round()));
    ui.add(Label::new(value).wrap())
}

/// One line that ends in an ellipsis when it does not fit.
fn line(ui: &mut Ui, value: RichText) -> Response {
    ui.add(Label::new(value).truncate())
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(18.0);
    ui.label(strong(title, 16.0));
    ui.add_space(4.0);
}

fn boxed(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(CARD)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(strong(title, 14.0));
            ui.add_space(4.0);
            add(ui);
        });
}

fn fact(ui: &mut Ui, label: &str, value: &str) {
    ui.spacing_mut().item_spacing.y = 1.0;
    ui.label(text(label, 11.0, TEXT_DIM));
    ui.add(Label::new(text(value, 13.0, TEXT)).wrap());
    ui.add_space(6.0);
}

fn item(ui: &mut Ui, glyph: &str, color: Color32, title: &str, body: &str) {
    ui.horizontal_top(|ui| {
        ui.label(text(glyph, 16.0, color));
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add(Label::new(text(title, 13.0, TEXT)).wrap());
            if !body.is_empty() {
                para(ui, body, 12.0, TEXT_DIM);
            }
        });
    });
    ui.add_space(4.0);
}

fn size_text(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

/// A maintainer's reason without its full stop, to go into a sentence.
fn sentence(why: &str) -> &str {
    why.trim().trim_end_matches('.')
}

/// The start of an error text: it may quote what a host sent.
fn short(text: &str) -> String {
    let text = clean(text).replace(char::is_control, " ");
    text.chars().take(300).collect()
}

/// Content at a fixed place, leaving the layout around it alone.
fn place<R>(ui: &mut Ui, rect: Rect, id: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let builder = egui::UiBuilder::new().max_rect(rect).id_salt(id);
    add(&mut ui.new_child(builder))
}

/// Text painted in a box: at most `rows` lines, then an ellipsis.
fn paint_text(ui: &Ui, rect: Rect, value: &str, id: FontId, color: Color32, rows: usize) {
    let height = (id.size * 1.4).round();
    let mut job = egui::text::LayoutJob::simple(value.to_owned(), id, color, rect.width());
    job.wrap.max_rows = rows;
    job.wrap.break_anywhere = rows == 1;
    if let Some(section) = job.sections.first_mut().filter(|_| rows > 1) {
        section.format.line_height = Some(height);
    }
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(rect.min, galley, color);
}

const FULL: Rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));

/// `uv` is the part of the picture that fills `rect`.
fn paint_picture(ui: &Ui, rect: Rect, picture: &Picture, radius: CornerRadius, uv: Rect) {
    // Between two pixels even a picture of the right size gets blurry.
    let rect = rect.round_to_pixels(ui.pixels_per_point());
    let texture = picture.texture(ui.ctx(), rect.size() / uv.size());
    let shape = egui::epaint::RectShape::filled(rect, radius, Color32::WHITE);
    ui.painter().add(shape.with_texture(texture, uv));
}

/// The largest size in `room` that shows all of an image without distortion.
fn whole(image: Vec2, room: Vec2) -> Vec2 {
    let image = image.max(Vec2::splat(1.0));
    image * (room.x / image.x).min(room.y / image.y)
}

/// The middle part of an image that fills `room` without distortion.
fn cover(image: Vec2, room: Vec2) -> Rect {
    let scale = (room.x / image.x).max(room.y / image.y);
    Rect::from_center_size(pos2(0.5, 0.5), room / (image * scale))
}

/// A texture that is made once and kept as long as the app runs.
fn stored_texture(ctx: &egui::Context, name: &str, make: impl FnOnce() -> ColorImage) -> TextureId {
    let id = Id::new(name);
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return t.id();
    }
    let texture = ctx.load_texture(name, make(), TextureOptions::LINEAR);
    let made = texture.id();
    ctx.data_mut(|d| d.insert_temp(id, texture));
    made
}

/// A plugin's artwork: its icon's colour, with the icon large and faint.
fn artwork(ui: &Ui, rect: Rect, radius: CornerRadius, picture: Option<&(Picture, Color32)>) {
    // Darker towards the bottom left, multiplied with the colour.
    let shade = stored_texture(ui.ctx(), "marketplace-shade", || {
        let pixels = [150, 255, 90, 170].map(Color32::from_gray).to_vec();
        ColorImage::new([2, 2], pixels)
    });
    let ground = picture.map_or(NO_ICON, |(_, ground)| *ground);
    let between = Rect::from_min_max(pos2(0.25, 0.25), pos2(0.75, 0.75));
    let shape = egui::epaint::RectShape::filled(rect, radius, ground);
    ui.painter().add(shape.with_texture(shade, between));
    if let Some((icon, _)) = picture {
        let side = rect.height() * 1.5;
        let at = pos2(rect.right() - side * 0.55, rect.center().y);
        ui.painter()
            .with_clip_rect(rect.intersect(ui.clip_rect()))
            .image(
                icon.texture(ui.ctx(), Vec2::splat(side)),
                Rect::from_center_size(at, Vec2::splat(side)),
                FULL,
                Color32::from_white_alpha(36),
            );
    }
}

fn plugin_icon(ui: &Ui, rect: Rect, picture: Option<&(Picture, Color32)>) {
    let radius = CornerRadius::same((rect.width() * 0.2) as u8);
    match picture {
        Some((icon, _)) => paint_picture(ui, rect, icon, radius, FULL),
        None => {
            ui.painter().rect_filled(rect, radius, PREF_FIELD);
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                icon::PUZZLE_PIECE,
                font(rect.width() * 0.55),
                TEXT_DIM,
            );
        }
    }
}

fn focus_ring(ui: &Ui, r: &Response, radius: u8) {
    if r.has_focus() {
        ui.painter().rect_stroke(
            r.rect,
            CornerRadius::same(radius),
            Stroke::new(1.5, LINK),
            StrokeKind::Inside,
        );
    }
}

/// A clickable area with a spoken name. `ring`: draw the focus here.
fn area(ui: &Ui, rect: Rect, id: Id, label: &str, ring: bool) -> Response {
    let r = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if ring {
        focus_ring(ui, &r, 8);
    }
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
    r
}

/// A button whose spoken name is `label`, without the icon.
fn button(ui: &mut Ui, glyph: &str, label: &str) -> Response {
    let content = match glyph {
        "" => label.to_owned(),
        glyph => format!("{glyph}  {label}"),
    };
    let r = ui.add(
        Button::new(text(content, 13.0, TEXT))
            .fill(PREF_FIELD)
            .corner_radius(CornerRadius::same(5))
            .min_size(vec2(0.0, 28.0)),
    );
    focus_ring(ui, &r, 5);
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
    r
}

fn icon_button(ui: &mut Ui, glyph: &str, label: &str) -> Response {
    let r = ui
        .add(
            Button::new(RichText::new(glyph).size(14.0).color(TEXT_DIM))
                .frame_when_inactive(false)
                .min_size(Vec2::splat(24.0)),
        )
        .on_hover_text(label);
    focus_ring(ui, &r, 4);
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
    r
}

fn switch(ui: &mut Ui, on: bool, label: &str) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(34.0, 18.0), Sense::click());
    let t = ui.ctx().animate_bool(r.id, on);
    let fill = if on { ACCENT } else { KEY_BORDER };
    ui.painter().rect_filled(rect, CornerRadius::same(9), fill);
    let x = egui::lerp(rect.left() + 9.0..=rect.right() - 9.0, t);
    ui.painter()
        .circle_filled(pos2(x, rect.center().y), 6.5, Color32::WHITE);
    focus_ring(ui, &r, 9);
    r.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, on, label));
    r.on_hover_text(label)
}

/// `updates` are counted at its end, unless there are none.
fn side_row(ui: &mut Ui, glyph: &str, label: &str, on: bool, updates: usize) -> bool {
    let size = vec2(ui.available_width(), 32.0);
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    let r = r.on_hover_cursor(CursorIcon::PointingHand);
    let spoken = match updates {
        0 => label.to_owned(),
        n => format!("{label}, {n} available"),
    };
    r.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, on, &spoken));
    if ui.is_rect_visible(rect) {
        if on || r.hovered() {
            let fill = if on { PREF_FIELD } else { CARD };
            ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
        }
        focus_ring(ui, &r, 8);
        let color = if on { TEXT } else { SOFT };
        let mut inner = rect.shrink2(vec2(12.0, 0.0));
        if !glyph.is_empty() {
            let at = pos2(inner.left() + 8.0, rect.center().y);
            ui.painter()
                .text(at, Align2::CENTER_CENTER, glyph, font(17.0), color);
            inner.min.x += 27.0;
        }
        if updates > 0 {
            let count = format!("{}  {updates}", icon::ARROW_CIRCLE_UP);
            let at = pos2(inner.right(), rect.center().y);
            let place = ui
                .painter()
                .text(at, Align2::RIGHT_CENTER, count, font(12.0), LINK);
            inner.max.x = place.left() - 8.0;
        }
        inner.min.y = rect.center().y - 8.0;
        let id = if on { bold(13.0) } else { font(13.0) };
        paint_text(ui, inner, label, id, color, 1);
    }
    r.clicked()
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
            "Made by someone outside the Deckly project. Its release was reviewed; that does \
             not guarantee that it is safe.",
        ),
    }
}

const BADGE_ROOM: Vec2 = vec2(14.0, 5.0);

fn badge_galley(ui: &Ui, badge: Badge) -> Arc<egui::Galley> {
    let (glyph, label, color, ..) = badge_look(badge);
    let content = format!("{glyph} {label}");
    ui.painter().layout_no_wrap(content, font(11.0), color)
}

fn paint_badge(ui: &Ui, at: egui::Pos2, badge: Badge) {
    let (_, _, color, fill, _) = badge_look(badge);
    let galley = badge_galley(ui, badge);
    let rect = Rect::from_min_size(at, galley.size() + BADGE_ROOM);
    ui.painter().rect_filled(rect, CornerRadius::same(5), fill);
    ui.painter().galley(at + BADGE_ROOM / 2.0, galley, color);
}

fn badge(ui: &mut Ui, badge: Badge) {
    let (_, label, _, _, hover) = badge_look(badge);
    let size = badge_galley(ui, badge).size() + BADGE_ROOM;
    let (rect, r) = ui.allocate_exact_size(size, Sense::hover());
    paint_badge(ui, rect.min, badge);
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, format!("{label}. {hover}")));
    r.on_hover_text(hover);
}

/// A message across the width. `why` is shown on hover. Returns whether its
/// button was pressed.
fn banner(ui: &mut Ui, glyph: &str, message: &str, why: &str, action: Option<&str>) -> bool {
    let tint = |amount| LIST.lerp_to_gamma(WARNING, amount);
    let mut pressed = false;
    Frame::new()
        .fill(tint(0.10))
        .stroke(Stroke::new(1.0, tint(0.32)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            let width = ui.available_width();
            let button_width = if action.is_some() { 92.0 } else { 0.0 };
            let text_width = (width - 30.0 - button_width).max(80.0);
            let galley = ui
                .painter()
                .layout(message.to_owned(), font(13.0), TEXT, text_width);
            let height = galley
                .size()
                .y
                .max(if action.is_some() { 28.0 } else { 20.0 });
            let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
            ui.painter().text(
                pos2(rect.left() + 9.0, rect.center().y),
                Align2::CENTER_CENTER,
                glyph,
                font(18.0),
                WARNING,
            );
            let at = Rect::from_center_size(
                pos2(rect.left() + 30.0 + text_width / 2.0, rect.center().y),
                vec2(text_width, galley.size().y),
            );
            let label = Label::new(text(message, 13.0, TEXT)).wrap();
            let r = place(ui, at, "message", |ui| ui.add(label));
            if !why.is_empty() {
                r.on_hover_text(short(why));
            }
            if let Some(action) = action {
                let at = Rect::from_min_size(
                    pos2(rect.right() - button_width + 8.0, rect.center().y - 14.0),
                    vec2(button_width - 8.0, 28.0),
                );
                pressed = place(ui, at, "action", |ui| button(ui, "", action)).clicked();
            }
        });
    pressed
}

/// A centred message for an area with nothing in it. No icon: a spinner.
fn placeholder(
    ui: &mut Ui,
    glyph: Option<&str>,
    title: &str,
    body: &str,
    actions: impl FnOnce(&mut Ui),
) {
    ui.add_space((ui.available_height() * 0.22).clamp(24.0, 150.0));
    ui.vertical_centered(|ui| {
        ui.set_max_width(400.0_f32.min(ui.available_width()));
        match glyph {
            Some(glyph) => ui.label(text(glyph, 44.0, TEXT_FAINT)),
            None => ui.add(egui::Spinner::new().size(34.0).color(LINK)),
        };
        ui.add_space(10.0);
        ui.label(strong(title, 17.0));
        ui.add_space(4.0);
        para(ui, body, 13.0, TEXT_DIM);
        ui.add_space(12.0);
        actions(ui);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_banner_is_shown_whole() {
        let near = |a: Vec2, b: Vec2| assert!((a - b).length() < 0.01, "{a:?} {b:?}");
        let narrow = whole(BANNER_SHAPE, vec2(600.0, BANNER_HEIGHT));
        near(narrow, vec2(600.0, 210.0));
        near(
            whole(BANNER_SHAPE, vec2(1600.0, BANNER_HEIGHT)),
            vec2(914.286, 320.0),
        );
        near(
            whole(vec2(10.0, 1000.0), vec2(600.0, 280.0)),
            vec2(2.8, 280.0),
        );
        assert!(whole(Vec2::ZERO, vec2(600.0, 280.0)).is_finite());
        let uv = cover(BANNER_SHAPE, narrow);
        near(uv.size(), Vec2::splat(1.0));
    }
}
