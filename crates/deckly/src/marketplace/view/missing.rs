//! Plugins that keys use and that are not on this computer, such as after a
//! profile was imported: which of them the Marketplace has, the choice of
//! what to install, and the questions before that and before their actions
//! are taken off the keys.

use super::installed::{Pressed, community_warning, dialog, install_button, progress, strip};
use super::*;
use crate::marketplace::listing::Index;
use crate::marketplace::missing::{self, Action, Missing, Plugin, Standing};
use crate::{runtime, store};
use std::collections::BTreeSet;

/// What the user does about missing plugins.
#[derive(Default)]
pub struct Restore {
    /// What is missing, as of this frame.
    missing: Missing,
    /// The IDs of the plugins to install. Nothing is chosen at first.
    chosen: BTreeSet<String>,
    /// The releases that the user is asked about before they are installed.
    review: Vec<Arc<Listed>>,
    /// A plugin whose actions the user is asked about before they are taken
    /// off the keys.
    removal: Option<Plugin>,
    /// Keys were changed.
    pub changed: bool,
}

impl Restore {
    /// Whether a question is in front of the window.
    pub fn asks(&self) -> bool {
        !self.review.is_empty() || self.removal.is_some()
    }

    #[cfg(all(test, unix))]
    pub fn removed_next(&self) -> Option<String> {
        self.removal.as_ref().map(|p| p.id.clone())
    }

    /// Nobody agrees to a release that the catalog does not offer any more.
    pub fn still_offered(&mut self, index: &Index) {
        let now = |asked: &Arc<Listed>| {
            let now = index.get(&asked.id);
            now.is_some_and(|now| now.installable() && now.same_offer(asked))
        };
        if !self.review.iter().all(now) {
            self.review.clear();
        }
    }
}

impl Window {
    pub(super) fn refresh_missing(&mut self) {
        let state = self.manager.state();
        let index = self.index.as_deref();
        self.restore.missing = missing::find(&runtime::lock(state), &self.copies, index);
        let missing = &self.restore.missing;
        self.restore
            .chosen
            .retain(|id| ready(missing, id).is_some());
    }

    /// Its row in the side bar, as long as something is missing.
    pub(super) fn missing_row(&mut self, ui: &mut Ui) {
        let on = self.view == View::Missing;
        let count = self.restore.missing.count();
        if count == 0 && !on {
            return;
        }
        let label = match count {
            0 => "Missing".to_owned(),
            n => format!("Missing ({n})"),
        };
        if side_row(ui, icon::PLUGS, &label, on, 0) {
            self.select(None);
            self.view = View::Missing;
        }
    }

    pub(super) fn missing(&mut self, ui: &mut Ui) {
        let missing = std::mem::take(&mut self.restore.missing);
        ScrollArea::vertical()
            .id_salt("marketplace-missing")
            .auto_shrink(false)
            .show(ui, |ui| {
                page_frame().show(ui, |ui| self.missing_page(ui, &missing));
            });
        self.restore.missing = missing;
    }

    fn missing_page(&mut self, ui: &mut Ui, missing: &Missing) {
        ui.label(strong("Missing plugins", 17.0));
        para(
            ui,
            "Your keys use these plugins, and they are not on this computer. The keys stay as \
             they are and work again once their plugin is installed. Deckly looks for it only in \
             the Marketplace, never at an address in a profile.",
            12.0,
            TEXT_DIM,
        );
        self.no_lookup(ui);
        ui.add_space(12.0);
        if missing.plugins.is_empty() {
            placeholder(
                ui,
                Some(icon::CHECK_CIRCLE),
                "Nothing is missing",
                "Every action on your keys is on this computer.",
                |_| {},
            );
            return;
        }
        let is_ready = |p: &&Plugin| matches!(p.standing, Standing::Ready(_));
        let mut pressed = None;
        let mut open = None;
        if missing.plugins.iter().any(|p| is_ready(&p)) {
            ui.label(strong("In the Marketplace", 15.0));
            ui.add_space(4.0);
            for plugin in missing.plugins.iter().filter(is_ready) {
                self.missing_plugin(ui, plugin, &mut pressed, &mut open);
                ui.add_space(8.0);
            }
            self.install_chosen(ui, missing);
            ui.add_space(18.0);
        }
        if missing.plugins.iter().any(|p| !is_ready(&p)) {
            ui.label(strong("Not available", 15.0));
            ui.add_space(4.0);
            for plugin in missing.plugins.iter().filter(|p| !is_ready(p)) {
                self.missing_plugin(ui, plugin, &mut pressed, &mut open);
                ui.add_space(8.0);
            }
        }
        if missing.more > 0 {
            let more = format!("And {} more plugins with fewer keys.", missing.more);
            para(ui, &more, 12.0, TEXT_DIM);
        }
        if let Some(plugin) = open {
            self.select(Some(plugin));
        }
        self.pressed(ui.ctx(), pressed);
    }

    /// Says when there is no catalog, or only a saved one.
    fn no_lookup(&mut self, ui: &mut Ui) {
        if self.index.is_some() {
            self.catalog_notice(ui);
            return;
        }
        ui.add_space(8.0);
        let (glyph, text, why, again) = match self.phase() {
            Phase::NotYet => (
                icon::STOREFRONT,
                "This version of Deckly has no Marketplace to look in. You can add a plugin from \
                 a file or a folder in the Plugins panel.",
                String::new(),
                None,
            ),
            Phase::Failed(Problem::Offline(why)) => (
                icon::WIFI_SLASH,
                "The Marketplace can't be reached, so Deckly cannot look for these plugins now.",
                why.clone(),
                Some("Try again"),
            ),
            Phase::Failed(Problem::Refused(why)) => (
                icon::SHIELD_WARNING,
                "The catalog could not be verified, so Deckly does not look for these plugins in \
                 it.",
                why.clone(),
                Some("Try again"),
            ),
            _ => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(13.0).color(TEXT_DIM));
                    ui.label(text("Loading the catalog", 12.0, TEXT_DIM));
                });
                return;
            }
        };
        if banner(ui, glyph, text, &why, again) {
            self.problem = None;
            self.reload(ui.ctx());
        }
    }

    fn install_chosen(&mut self, ui: &mut Ui, missing: &Missing) {
        let blocked = self.blocked();
        let chosen = self.restore.chosen.len();
        ui.horizontal(|ui| {
            let label = match chosen {
                0 => "Install selected".to_owned(),
                n => format!("Install selected ({n})"),
            };
            let on = blocked.is_none() && chosen > 0;
            if install_button(ui, &label, &label, on).clicked() {
                let chosen = self.restore.chosen.iter();
                self.restore.review = chosen.filter_map(|id| ready(missing, id)).collect();
            }
            let hint = blocked.unwrap_or(
                "Select the plugins you want. You see who makes them before anything is installed.",
            );
            ui.add(Label::new(text(hint, 12.0, TEXT_DIM)).wrap());
        });
    }

    fn missing_plugin(
        &mut self,
        ui: &mut Ui,
        plugin: &Plugin,
        pressed: &mut Option<Pressed>,
        open: &mut Option<Arc<Listed>>,
    ) {
        let task = self.manager.task(&plugin.id);
        let running = task.as_ref().is_some_and(|t| t.runs());
        strip(ui, |ui| {
            ui.horizontal(|ui| {
                if let Standing::Ready(listed) = &plugin.standing {
                    let mut on = self.restore.chosen.contains(&plugin.id);
                    let name = strong(&plugin.name, 14.0);
                    // An empty box is hard to see on this ground.
                    ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, TEXT_FAINT);
                    let r = ui.add_enabled(!running, egui::Checkbox::new(&mut on, name));
                    let spoken = format!("Select {} by {}", plugin.name, listed.publisher);
                    let enabled = !running;
                    r.widget_info(|| {
                        WidgetInfo::selected(WidgetType::Checkbox, enabled, on, &spoken)
                    });
                    if r.changed() {
                        if on {
                            self.restore.chosen.insert(plugin.id.clone());
                        } else {
                            self.restore.chosen.remove(&plugin.id);
                        }
                    }
                    badge(ui, listed.badge);
                } else {
                    line(ui, strong(&plugin.name, 14.0));
                }
            });
            if let Standing::Ready(l)
            | Standing::Withheld(l)
            | Standing::Incompatible(l)
            | Standing::Lacks(l) = &plugin.standing
            {
                let by = format!(
                    "by {} ({}), version {}",
                    l.publisher, l.publisher_id, l.version
                );
                ui.add(Label::new(text(by, 12.0, TEXT_DIM)).wrap());
            }
            if let Some(why) = why_not(&plugin.standing) {
                para(ui, &why, 12.0, WARNING);
            }
            ui.add_space(2.0);
            for action in &plugin.actions {
                self.missing_action(ui, plugin, action);
            }
            if plugin.more > 0 {
                let more = format!("and {} more actions", plugin.more);
                ui.label(text(more, 12.0, TEXT_DIM));
            }
            ui.add_space(4.0);
            match &task {
                Some(task) if running => progress(ui, &plugin.id, task, pressed),
                Some(task) => {
                    self.failure(ui, &plugin.id, task, pressed);
                    ui.add_space(4.0);
                }
                None => {}
            }
            if running {
                return;
            }
            ui.horizontal(|ui| {
                let listed = match &plugin.standing {
                    Standing::Ready(l)
                    | Standing::Withheld(l)
                    | Standing::Incompatible(l)
                    | Standing::Lacks(l) => Some((l, "Show details")),
                    Standing::Installed {
                        update: Some(l), ..
                    } => Some((l, "See the update")),
                    _ => None,
                };
                if let Some((listed, label)) = listed {
                    let r = button(ui, "", label);
                    let spoken = format!("{label}: {}", plugin.name);
                    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &spoken));
                    if r.clicked() {
                        *open = Some(listed.clone());
                    }
                }
                let r = button(ui, icon::TRASH, "Remove from keys");
                let spoken = format!("Remove {} from {}", plugin.name, keys(plugin.keys));
                r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &spoken));
                if r.clicked() {
                    self.restore.removal = Some(plugin.clone());
                }
            });
        });
    }

    fn missing_action(&self, ui: &mut Ui, plugin: &Plugin, action: &Action) {
        ui.horizontal(|ui| {
            ui.label(text(icon::HAND_TAP, 14.0, TEXT_DIM));
            let mut what = format!("{}, on {}", action.label, keys(action.keys));
            let mut color = SOFT;
            if matches!(plugin.standing, Standing::Ready(_)) && !action.offered {
                what.push_str(". The version for this computer does not have it.");
                color = WARNING;
            }
            ui.add(Label::new(text(what, 12.0, color)).wrap())
                .on_hover_text(places(action));
        });
    }

    // ----- questions -----------------------------------------------------

    pub(super) fn missing_questions(&mut self, ui: &mut Ui) {
        self.chosen_question(ui);
        self.take_off_question(ui);
    }

    /// Before the chosen plugins are installed.
    fn chosen_question(&mut self, ui: &mut Ui) {
        if self.restore.review.is_empty() {
            return;
        }
        let review = self.restore.review.clone();
        let blocked = self.blocked();
        let (mut install, mut cancel) = (false, false);
        let modal = dialog(ui, "marketplace-restore", |ui, scroll| {
            let title = match review.len() {
                1 => "Install 1 plugin?".to_owned(),
                n => format!("Install {n} plugins?"),
            };
            ui.label(strong(title, 18.0));
            ui.add_space(6.0);
            let names: Vec<_> = review.iter().map(|p| p.name.as_str()).collect();
            line(ui, text(names.join(", "), 13.0, TEXT)).on_hover_text(names.join("\n"));
            ui.add_space(8.0);
            scroll.show(ui, |ui| {
                if review.iter().any(|p| p.badge == Badge::Community) {
                    ui.label(strong("About each Community plugin", 14.0));
                    community_warning(ui);
                    ui.add_space(8.0);
                }
                for plugin in &review {
                    self.offer(ui, plugin);
                    ui.add_space(12.0);
                }
            });
            ui.add_space(10.0);
            if let Some(why) = blocked {
                para(ui, why, 12.0, WARNING);
            }
            ui.horizontal(|ui| {
                cancel = button(ui, "", "Cancel").clicked();
                let spoken = match review.len() {
                    1 => "Install 1 plugin".to_owned(),
                    n => format!("Install {n} plugins"),
                };
                install = install_button(ui, "Install", &spoken, blocked.is_none()).clicked();
            });
        });
        if install {
            self.restore.review.clear();
            self.restore.chosen.clear();
            for plugin in &review {
                self.install(ui.ctx(), plugin);
            }
        } else if cancel || modal {
            self.restore.review.clear();
        }
    }

    /// Before the actions of a missing plugin are taken off the keys.
    fn take_off_question(&mut self, ui: &mut Ui) {
        let Some(plugin) = self.restore.removal.take() else {
            return;
        };
        let (mut remove, mut cancel) = (false, false);
        let modal = dialog(ui, "marketplace-take-off", |ui, scroll| {
            let title = format!("Remove {} from your keys?", plugin.name);
            ui.add(Label::new(strong(title, 18.0)).wrap());
            ui.add_space(6.0);
            scroll.show(ui, |ui| {
                let what = format!(
                    "Its actions are deleted from {} in your profiles, with their titles, \
                     pictures and settings. A key with other actions inside keeps those. This \
                     cannot be undone.",
                    keys(plugin.keys)
                );
                para(ui, &what, 13.0, TEXT);
                ui.add_space(8.0);
                for action in &plugin.actions {
                    item(ui, icon::HAND_TAP, TEXT_DIM, &action.label, &places(action));
                }
                if plugin.more > 0 {
                    let more = format!("and {} more actions", plugin.more);
                    para(ui, &more, 12.0, TEXT_DIM);
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                cancel = button(ui, "", "Cancel").clicked();
                let spoken = format!("Remove {} from {}", plugin.name, keys(plugin.keys));
                let r = button(ui, icon::TRASH, "Remove");
                r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &spoken));
                remove = r.clicked();
            });
        });
        if remove {
            self.take_off(&plugin);
        } else if !cancel && !modal {
            self.restore.removal = Some(plugin);
        }
    }

    fn take_off(&mut self, plugin: &Plugin) {
        let mut state = runtime::lock(self.manager.state());
        let index = self.index.as_deref();
        let save = store::save_profile;
        let (changed, failed) = missing::remove(&mut state, &self.copies, index, &plugin.id, save);
        self.restore.changed |= changed > 0;
        if let Some(e) = failed {
            state.notify(format!("Cannot save profile: {e}"));
        } else if changed > 0 {
            state.notify(format!("{} was removed from your keys", plugin.name));
        }
    }
}

fn ready(missing: &Missing, id: &str) -> Option<Arc<Listed>> {
    match &missing.get(id)?.standing {
        Standing::Ready(listed) => Some(listed.clone()),
        _ => None,
    }
}

fn keys(n: usize) -> String {
    match n {
        1 => "1 key".into(),
        n => format!("{n} keys"),
    }
}

/// Where an action is used, one place a line.
fn places(action: &Action) -> String {
    let mut text = action.places.join("\n");
    if action.more > 0 {
        text.push_str(&format!("\nand {} more", action.more));
    }
    text
}

/// Why a missing plugin cannot be installed from here.
fn why_not(standing: &Standing) -> Option<String> {
    Some(match standing {
        Standing::Ready(_) => return None,
        Standing::Withheld(listed) => match (&listed.suspended, &listed.unlisted) {
            (Some(why), _) => format!(
                "The maintainers of the Marketplace paused it: {}. For now nobody can install \
                 it.",
                sentence(why)
            ),
            (None, why) => format!(
                "The Marketplace does not list it any more: {}. It cannot be installed anew.",
                sentence(why.as_deref().unwrap_or_default())
            ),
        },
        Standing::Revoked(why) => format!(
            "It was revoked: {}. Deckly does not run it, and there is no other version.",
            sentence(why)
        ),
        Standing::Incompatible(listed) => format!(
            "The Marketplace has no version that works on this computer. {}",
            explain(&listed.reasons)
        ),
        Standing::Lacks(listed) => format!(
            "The Marketplace has it, but version {}, the one for this computer, does not have \
             the actions that your keys use.",
            listed.version
        ),
        Standing::Installed { version, update } => {
            let version = match version.as_str() {
                "" => "The installed copy".to_owned(),
                version => format!("The installed version {version}"),
            };
            match update {
                Some(new) => format!(
                    "{version} does not have these actions. Version {} does.",
                    new.version
                ),
                None => format!("{version} does not have these actions."),
            }
        }
        Standing::NotListed => "It is not in the Marketplace. If you have it as a file, you can \
                                add it in the Plugins panel."
            .into(),
        Standing::NoCatalog => "Deckly has no catalog to look it up in.".into(),
        Standing::Official => "Deckly does not have these actions yet.".into(),
        Standing::Invalid => "These are not names that an action can have.".into(),
    })
}
