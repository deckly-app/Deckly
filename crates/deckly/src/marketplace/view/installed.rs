//! What changes the plugins on this computer: the install and update
//! controls on a plugin's page, the lists of installed plugins and of those
//! with a newer version, and the questions before a Community plugin is installed, an update that needs a
//! review is, a plugin goes back to its earlier version, or one is removed.

use super::*;
use crate::app::status_text;
use crate::marketplace::Manager;
use crate::marketplace::manage::{self, Also, Copy, Step, Task};
use crate::marketplace::review::{self, Concern};
use crate::{kept_settings, plugins, secrets};
use deckly_plugin_host::{Origin, Status};
use std::sync::mpsc::{Receiver, TryRecvError};

/// What the user pressed, done after everything is drawn.
pub(super) enum Pressed {
    Install(Arc<Listed>),
    /// The same release again; the user agreed to it already.
    Again(Arc<Listed>),
    Update(Arc<Listed>),
    /// The same update again, with what the user agreed to.
    UpdateAgain(Arc<Listed>, Vec<Concern>),
    /// Shows the plugin's page.
    Open(Arc<Listed>),
    GoBack(Copy),
    /// Asks the Marketplace for its catalog.
    Check,
    CheckDaily(bool),
    /// Asks before all updates.
    UpdateAll,
    CancelAll,
    RetryFailed,
    DismissAll,
    Cancel(String),
    Dismiss(String),
    Enable(Copy, bool),
    Remove(Copy),
}

impl Window {
    pub(super) fn refresh_copies(&mut self) {
        let before = std::mem::take(&mut self.copies);
        self.copies = self.manager.copies();
        // An update counts once it has started. Until then its row stays
        // where it is and says what it said.
        let mut moved = false;
        for copy in self.copies.iter_mut().filter(|c| c.is_new()) {
            if let Some(old) = before.iter().find(|c| c.id == copy.id && !c.is_new()) {
                *copy = Copy {
                    status: Status::Starting,
                    kept: None,
                    ..old.clone()
                };
                moved = true;
            }
        }
        if moved {
            manage::sort(&mut self.copies);
        }
        let copies = &self.copies;
        self.copy_icons
            .retain(|id, _| copies.iter().flat_map(|c| &c.icon).any(|i| i.id == *id));
    }

    pub(super) fn pressed(&mut self, ctx: &egui::Context, pressed: Option<Pressed>) {
        match pressed {
            None => {}
            Some(Pressed::Install(plugin)) => self.ask_to_install(&plugin),
            Some(Pressed::Again(plugin)) => self.install(&plugin),
            Some(Pressed::Update(plugin)) => self.ask_to_update(&plugin),
            Some(Pressed::UpdateAgain(plugin, agreed)) => {
                self.update_plugin(&plugin, agreed);
            }
            Some(Pressed::Open(plugin)) => self.select(Some(plugin)),
            Some(Pressed::GoBack(copy)) => {
                let kept = copy.kept.as_ref();
                let settings = kept.is_some_and(|k| kept_settings::has(&copy.id, &k.copy));
                self.going_back = Some((copy, settings));
            }
            Some(Pressed::Check) => self.reload(ctx),
            Some(Pressed::CheckDaily(on)) => self.manager.updates().set_enabled(on),
            Some(Pressed::UpdateAll) => self.ask_to_update_all(ctx),
            Some(Pressed::CancelAll) => self.manager.cancel_all(),
            Some(Pressed::RetryFailed) => {
                let ready = self.source.as_ref().filter(|_| self.blocked().is_none());
                if let (Some(source), Some(index)) = (ready, &self.index) {
                    self.manager.retry_failed(source, index);
                }
            }
            Some(Pressed::DismissAll) => self.manager.dismiss_all(),
            Some(Pressed::Cancel(id)) => self.manager.cancel(&id),
            Some(Pressed::Dismiss(id)) => self.manager.dismiss(&id),
            Some(Pressed::Enable(copy, on)) => self.manager.set_enabled(&copy, on),
            Some(Pressed::Remove(copy)) => {
                self.removal = Some(Removal::of(ctx, &self.manager, copy));
            }
        }
    }

    // ----- on a plugin's page --------------------------------------------

    /// Install, how far it got, or what is installed already.
    pub(super) fn install_controls(&mut self, ui: &mut Ui, plugin: &Arc<Listed>) {
        let task = self.manager.task(&plugin.id);
        let copy = self.copy_of(plugin);
        let mut pressed = None;
        match (&task, copy) {
            (Some(task), _) if task.runs() => {
                strip(ui, |ui| progress(ui, &plugin.id, task, &mut pressed));
                ui.add_space(14.0);
            }
            (_, Some(copy)) if copy.is_from(plugin) => {
                let ways = self.ways_out(copy);
                strip(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(match ways {
                            Some(_) => text(icon::PROHIBIT, 18.0, WARNING),
                            None => text(icon::CHECK_CIRCLE, 18.0, SUCCESS),
                        });
                        let version = format!("Version {} is installed", copy.version);
                        ui.label(text(version, 13.0, TEXT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            controls(ui, copy, &mut pressed);
                        });
                    });
                    state(ui, copy, ways);
                    way_back(ui, copy, &mut pressed);
                });
                ui.add_space(14.0);
                if copy.is_older_than(plugin) {
                    self.update_controls(ui, copy, plugin, &mut pressed);
                    ui.add_space(14.0);
                }
            }
            (_, Some(copy)) => {
                banner(ui, icon::WARNING, &copy.in_the_way(), "", None);
                ui.add_space(14.0);
            }
            (_, None) if plugin.installable() => {
                let blocked = self.blocked();
                ui.horizontal(|ui| {
                    let label = format!("Install {}", plugin.name);
                    if install_button(ui, "Install", &label, blocked.is_none()).clicked() {
                        pressed = Some(Pressed::Install(plugin.clone()));
                    }
                    let size = plugin.download.map(size_text).unwrap_or_default();
                    let hint = match blocked {
                        Some(why) => why.to_owned(),
                        None => format!("Version {}, {size} to download", plugin.version),
                    };
                    ui.add(Label::new(text(hint, 12.0, TEXT_DIM)).wrap());
                });
                ui.add_space(14.0);
            }
            (_, None) => {}
        }
        if let Some(task) = task.filter(|t| !t.runs()) {
            self.failure(ui, &plugin.id, &task, &mut pressed);
            ui.add_space(14.0);
        }
        self.pressed(ui.ctx(), pressed);
    }

    /// The newer version, what is new in it, and Update.
    fn update_controls(
        &self,
        ui: &mut Ui,
        copy: &Copy,
        plugin: &Arc<Listed>,
        pressed: &mut Option<Pressed>,
    ) {
        let details = match &self.details {
            Some((_, Slot::Ready(details))) => Some(details),
            _ => None,
        };
        let concerns = details.map(|d| self.manager.review(copy, plugin, d));
        let review = concerns.as_ref().is_some_and(|c| !c.is_empty());
        let blocked = self.blocked().or(match &self.details {
            Some((_, Slot::Ready(_))) => None,
            Some((_, Slot::Failed(_))) => {
                Some("What this version declares could not be loaded, so it cannot be compared.")
            }
            _ => Some("Loading what this version declares."),
        });
        strip(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(text(icon::ARROW_CIRCLE_UP, 18.0, LINK));
                let title = format!("Version {} is available", plugin.version);
                ui.label(strong(title, 14.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = if review { "Review update" } else { "Update" };
                    let spoken = format!("{label}: {} {}", plugin.name, plugin.version);
                    let glyph = if review {
                        icon::MAGNIFYING_GLASS
                    } else {
                        icon::DOWNLOAD_SIMPLE
                    };
                    if main_button(ui, glyph, label, &spoken, blocked.is_none()).clicked() {
                        *pressed = Some(Pressed::Update(plugin.clone()));
                    }
                });
            });
            let size = plugin.download.map(size_text).unwrap_or_default();
            let then = if copy.enabled {
                "The plugin restarts with it; other plugins go on."
            } else {
                "The plugin is turned off and stays off."
            };
            let what = format!(
                "It replaces version {}, {size} to download. {then} Your keys and their settings \
                 stay.",
                copy.version
            );
            para(ui, &what, 12.0, TEXT_DIM);
            if self.manager.updates().was_left(&plugin.id, &plugin.version) {
                para(
                    ui,
                    "You went back from this version, so Deckly does not count it as an update.",
                    12.0,
                    TEXT_DIM,
                );
            }
            if let Some(why) = blocked {
                para(ui, why, 12.0, WARNING);
            }
            if review {
                para(
                    ui,
                    "It changes something that you have to look at before you update.",
                    12.0,
                    WARNING,
                );
            }
            if let Some(details) = details {
                ui.add_space(6.0);
                ui.label(strong(format!("What's new in {}", plugin.version), 13.0));
                changes(ui, details);
            }
        });
    }

    /// Says what went wrong, and offers another try while the catalog still
    /// has the plugin.
    pub(super) fn failure(
        &self,
        ui: &mut Ui,
        id: &str,
        task: &Task,
        pressed: &mut Option<Pressed>,
    ) {
        let Step::Failed(why) = &task.step else {
            return;
        };
        let now = self.index.as_ref().and_then(|i| i.get(id));
        let again = task.plugin.as_ref().and_then(|agreed| {
            let now = now.filter(|now| match task.agreed {
                Some(_) => now.available(),
                None => now.installable(),
            })?;
            Some(match (&task.agreed, now.same_offer(agreed)) {
                (Some(_), _) if task.review => Pressed::Open(now.clone()),
                (Some(yes), true) => Pressed::UpdateAgain(now.clone(), yes.clone()),
                // What is new and what changes is on its page.
                (Some(_), false) => Pressed::Open(now.clone()),
                (None, true) => Pressed::Again(now.clone()),
                (None, false) => Pressed::Install(now.clone()),
            })
        });
        let again = again.filter(|_| self.blocked().is_none());
        let tint = |amount| LIST.lerp_to_gamma(WARNING, amount);
        Frame::new()
            .fill(tint(0.10))
            .stroke(Stroke::new(1.0, tint(0.32)))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(12, 9))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    ui.label(text(icon::WARNING, 18.0, WARNING));
                    let message = format!("{}: {}", task.name, short(why));
                    ui.add(Label::new(text(message, 13.0, TEXT)).wrap());
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if let Some(again) = again
                        && button(ui, "", "Try again").clicked()
                    {
                        *pressed = Some(again);
                    }
                    if button(ui, "", "Dismiss").clicked() {
                        *pressed = Some(Pressed::Dismiss(id.to_owned()));
                    }
                });
            });
    }

    // ----- the lists of plugins on this computer ------------------------

    pub(super) fn installed(&mut self, ui: &mut Ui) {
        let mut pressed = None;
        let mut open = None;
        ScrollArea::vertical()
            .id_salt("marketplace-installed")
            .auto_shrink(false)
            .show(ui, |ui| {
                page_frame().show(ui, |ui| {
                    let mut tasks = self.manager.all_tasks();
                    ui.label(strong("Installed", 17.0));
                    para(
                        ui,
                        "Every plugin on this computer, wherever it came from. A plugin that is \
                         turned off or removed keeps its place on your keys.",
                        12.0,
                        TEXT_DIM,
                    );
                    ui.add_space(10.0);
                    self.tasks(ui, &tasks, &mut pressed);
                    if self.copies.is_empty() && tasks.is_empty() {
                        placeholder(
                            ui,
                            Some(icon::PUZZLE_PIECE),
                            "No plugins installed",
                            "Plugins from the Marketplace and those you add in the Plugins panel \
                             are listed here.",
                            |_| {},
                        );
                    }
                    tasks.retain(|(_, task)| task.runs());
                    open = self.rows(ui, self.copies.clone(), &tasks, &mut pressed);
                });
            });
        self.open_row(open);
        self.pressed(ui.ctx(), pressed);
    }

    /// The installed plugins that have a newer version, and "Update all".
    pub(super) fn updates(&mut self, ui: &mut Ui) {
        let mut pressed = None;
        let mut open = None;
        ScrollArea::vertical()
            .id_salt("marketplace-updates")
            .auto_shrink(false)
            .show(ui, |ui| {
                page_frame().show(ui, |ui| {
                    ui.label(strong("Updates", 17.0));
                    para(
                        ui,
                        "Newer versions of the plugins that you installed from the Marketplace. \
                         Nothing is updated until you say so.",
                        12.0,
                        TEXT_DIM,
                    );
                    self.update_check(ui, &mut pressed);
                    ui.add_space(10.0);
                    self.updates_panel(ui, &mut pressed);
                    let mut tasks = self.manager.all_tasks();
                    tasks.retain(|(_, task)| task.agreed.is_some());
                    self.tasks(ui, &tasks, &mut pressed);
                    tasks.retain(|(_, task)| task.runs());
                    let newer = |c: &&Copy| self.update_of(c).is_some();
                    let mut copies: Vec<Copy> = self.copies.iter().filter(newer).cloned().collect();
                    // Those the user went back from come last.
                    copies.sort_by_cached_key(|copy| {
                        let updates = self.manager.updates();
                        self.update_of(copy)
                            .is_some_and(|new| updates.was_left(&new.id, &new.version))
                    });
                    if copies.is_empty() && self.manager.all().is_none() {
                        self.no_updates(ui);
                    }
                    open = self.rows(ui, copies, &tasks, &mut pressed);
                });
            });
        self.open_row(open);
        self.pressed(ui.ctx(), pressed);
    }

    fn no_updates(&self, ui: &mut Ui) {
        let (title, body) = match (&self.source, &self.index) {
            (None, _) => (
                "The Marketplace is not available yet",
                "This version of Deckly has none to get updates from.",
            ),
            // What is wrong is said above.
            (_, None) => return,
            _ => (
                "No updates found",
                "Plugins with a newer version that works on this computer are listed here.",
            ),
        };
        placeholder(ui, Some(icon::CHECK_CIRCLE), title, body, |_| {});
    }

    /// Downloads and changes that go on or failed, without those that the
    /// panel of "Update all" shows.
    fn tasks(&self, ui: &mut Ui, tasks: &[(String, Task)], pressed: &mut Option<Pressed>) {
        let all = self.manager.all();
        let told = |id: &str| all.as_ref().is_some_and(|all| all.get(id).is_some());
        for (id, task) in tasks {
            if task.agreed.is_some() && told(id) {
                continue;
            }
            if !task.runs() {
                self.failure(ui, id, task, pressed);
                ui.add_space(8.0);
            } else if task.plugin.is_some() {
                strip(ui, |ui| {
                    ui.label(strong(&task.name, 14.0));
                    progress(ui, id, task, pressed);
                });
                ui.add_space(8.0);
            }
        }
    }

    /// Returns the ID of the plugin whose page to open. `tasks` are those
    /// that run.
    fn rows(
        &mut self,
        ui: &mut Ui,
        copies: Vec<Copy>,
        tasks: &[(String, Task)],
        pressed: &mut Option<Pressed>,
    ) -> Option<String> {
        let mut open = None;
        for copy in copies {
            let task = tasks.iter().find(|(id, _)| *id == copy.id);
            if self.row(ui, &copy, task.map(|(_, task)| task), pressed) {
                open = Some(copy.id);
            }
            ui.add_space(8.0);
        }
        open
    }

    fn open_row(&mut self, id: Option<String>) {
        let index = self.index.as_ref();
        if let Some(plugin) = id.and_then(|id| index?.get(&id).cloned()) {
            self.select(Some(plugin));
        }
    }

    /// When updates were looked for, and whether that happens by itself.
    fn update_check(&self, ui: &mut Ui, pressed: &mut Option<Pressed>) {
        if self.source.is_none() {
            return;
        }
        let updates = self.manager.updates();
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let on = updates.enabled();
            let what = "Look for plugin updates once a day";
            if switch(ui, on, what).clicked() {
                *pressed = Some(Pressed::CheckDaily(!on));
            }
            ui.label(text(what, 13.0, TEXT)).on_hover_text(
                "Reads the Marketplace's catalog. Nothing is installed until you press Update. \
                 Even when this is off, Deckly checks every few hours whether a plugin was \
                 revoked, to stop harmful ones.",
            );
            ui.add_space(12.0);
            if self.updates.is_some() {
                ui.add(egui::Spinner::new().size(14.0).color(TEXT_DIM));
                ui.label(text("Checking", 12.0, TEXT_DIM));
                return;
            }
            if button(ui, icon::ARROWS_CLOCKWISE, "Check now").clicked() {
                *pressed = Some(Pressed::Check);
            }
            ui.label(text(last_checked(updates), 12.0, TEXT_DIM));
        });
        match &self.problem {
            _ if self.updates.is_some() => {}
            Some(Problem::Offline(_)) => {
                para(
                    ui,
                    "The Marketplace can't be reached, so there may be newer versions than \
                     shown here.",
                    12.0,
                    WARNING,
                );
            }
            Some(Problem::Refused(_)) => {
                para(
                    ui,
                    "The current catalog could not be verified, so there may be newer versions \
                     than shown here.",
                    12.0,
                    WARNING,
                );
            }
            None => {}
        }
    }

    /// One installed plugin. Returns whether to open its page.
    fn row(
        &mut self,
        ui: &mut Ui,
        copy: &Copy,
        task: Option<&Task>,
        pressed: &mut Option<Pressed>,
    ) -> bool {
        // The badge and the publisher's name are those the catalog had for
        // the installed version, or else has now, and only for the copy that
        // came from there. A manifest can claim anything.
        let listed = self.index.as_ref().and_then(|i| i.get(&copy.id));
        let listed = listed.filter(|plugin| copy.is_from(plugin)).cloned();
        let update = self.update_of(copy).cloned();
        let picture = copy.icon.as_ref().map(|image| {
            let icon = self.copy_icons.entry(image.id).or_insert_with(|| {
                let size = [image.img.width() as usize, image.img.height() as usize];
                let pixels = ColorImage::from_rgba_unmultiplied(size, image.img.as_raw());
                let name = format!("installed-{}", image.id);
                Picture::new(name, pixels)
            });
            (icon.clone(), NO_ICON)
        });
        let mut open = false;
        strip(ui, |ui| {
            ui.horizontal_top(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
                plugin_icon(ui, rect, picture.as_ref());
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 210.0).max(160.0));
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.horizontal(|ui| {
                        if let Some(plugin) = &listed {
                            let own = copy.declared().map(review::badge_of);
                            badge(ui, own.unwrap_or(plugin.badge));
                        }
                        line(ui, strong(&copy.name, 14.0));
                    });
                    let version = match copy.version.as_str() {
                        "" => "Unknown version".to_owned(),
                        version => format!("Version {version}"),
                    };
                    ui.label(text(version, 12.0, TEXT_DIM));
                    let from = came_from(copy, listed.as_deref());
                    ui.add(Label::new(text(from, 12.0, TEXT_DIM)).wrap())
                        .on_hover_text(&copy.id);
                    state(ui, copy, self.ways_out(copy));
                    if let Some(new) = &update {
                        let left = self.manager.updates().was_left(&new.id, &new.version);
                        let what = match left {
                            false => format!("Version {} is available", new.version),
                            true => {
                                format!(
                                    "Version {} is available; you went back from it",
                                    new.version
                                )
                            }
                        };
                        let color = if left { TEXT_DIM } else { LINK };
                        ui.label(text(what, 12.0, color));
                    }
                    if task.is_none() {
                        way_back(ui, copy, pressed);
                    }
                    if listed.is_some() {
                        let label = match update {
                            Some(_) => "See the update",
                            None => "Show in Marketplace",
                        };
                        let r = button(ui, "", label);
                        r.widget_info(|| {
                            let label = match update {
                                Some(_) => format!("See the update of {}", copy.name),
                                None => format!("Show {} in the Marketplace", copy.name),
                            };
                            WidgetInfo::labeled(WidgetType::Button, true, label)
                        });
                        open = r.clicked();
                    }
                });
                let room = vec2(ui.available_width(), 28.0);
                let layout = Layout::right_to_left(Align::Center);
                ui.allocate_ui_with_layout(room, layout, |ui| match task {
                    Some(task) => {
                        ui.label(text(step_text(task), 12.0, TEXT_DIM));
                        if task.step != Step::Waiting {
                            ui.add(egui::Spinner::new().size(14.0).color(TEXT_DIM));
                        }
                    }
                    None => controls(ui, copy, pressed),
                });
            });
        });
        open
    }

    /// What the user can do about a copy that was revoked. `None`: it was
    /// not.
    fn ways_out(&self, copy: &Copy) -> Option<String> {
        let Status::Blocked(_) = &copy.status else {
            return None;
        };
        let listed = self.index.as_ref().and_then(|i| i.get(&copy.id));
        let mut ways = Vec::new();
        if let Some(new) = self.update_of(copy) {
            ways.push(format!("update to version {}", new.version));
        } else if let Some(new) = listed.filter(|new| new.installable() && !copy.is_from(new)) {
            ways.push(format!(
                "remove it and install version {} from the Marketplace",
                new.version
            ));
        }
        if let Some(kept) = &copy.kept {
            ways.push(format!("go back to version {}", clean(&kept.version)));
        }
        let what = match ways.is_empty() {
            true => "There is no safe version to change to right now. You can wait for one or \
                     remove the plugin."
                .to_owned(),
            false => format!("You can {}.", ways.join(", or ")),
        };
        Some(format!(
            "Deckly stopped it and does not start it again. Your keys and their settings stay. \
             {what}"
        ))
    }

    // ----- questions -----------------------------------------------------

    pub(super) fn questions(&mut self, ui: &mut Ui) {
        self.consent_question(ui);
        self.removal_question(ui);
        self.review_question(ui);
        self.back_question(ui);
        self.update_all_question(ui);
        self.missing_questions(ui);
    }

    /// Before an update that changes who makes the plugin, what it uses, or
    /// takes away an action in use.
    fn review_question(&mut self, ui: &mut Ui) {
        let Some((plugin, copy, concerns)) = self.reviewed.clone() else {
            return;
        };
        let blocked = self.blocked();
        let details = match &self.details {
            Some((_, Slot::Ready(details))) => Some(details.clone()),
            _ => None,
        };
        let (mut update, mut cancel) = (false, false);
        let modal = dialog(ui, "marketplace-review", |ui, scroll| {
            let title = strong(format!("Review the update of {}", copy.name), 18.0);
            ui.add(Label::new(title).wrap());
            ui.add_space(6.0);
            scroll.show(ui, |ui| {
                let from_to = format!(
                    "Version {} would replace version {}. It changes this:",
                    plugin.version, copy.version
                );
                para(ui, &from_to, 13.0, TEXT);
                ui.add_space(8.0);
                for concern in &concerns {
                    show(ui, concern);
                }
                if concerns.contains(&Concern::Unknown) {
                    ui.add_space(4.0);
                    ui.label(strong(format!("Version {}", plugin.version), 14.0));
                    ui.add_space(4.0);
                    fact(ui, "Publisher", &plugin.publisher);
                    fact(ui, "Publisher ID", &plugin.publisher_id);
                    self.link(ui, icon::GIT_BRANCH, "Source code", &plugin.repository);
                    if let Some(details) = &details {
                        costs(ui, details);
                        ui.add_space(6.0);
                        access(ui, details);
                    }
                }
            });
            ui.add_space(10.0);
            if let Some(why) = blocked {
                para(ui, why, 12.0, WARNING);
            }
            ui.horizontal(|ui| {
                cancel = button(ui, "", "Cancel").clicked();
                let spoken = format!("Update {} to {}", plugin.name, plugin.version);
                let glyph = icon::DOWNLOAD_SIMPLE;
                update = main_button(ui, glyph, "Update", &spoken, blocked.is_none()).clicked();
            });
        });
        if update {
            self.reviewed = None;
            self.update_plugin(&plugin, concerns);
        } else if cancel || modal {
            self.reviewed = None;
        }
    }

    /// Before a plugin goes back to the version that was kept.
    fn back_question(&mut self, ui: &mut Ui) {
        let Some((copy, settings)) = self.going_back.clone() else {
            return;
        };
        let Some(kept) = copy.kept.clone() else {
            self.going_back = None;
            return;
        };
        let (mut back, mut cancel) = (false, false);
        let modal = dialog(ui, "marketplace-back", |ui, scroll| {
            let (old, now) = (clean(&kept.version), &copy.version);
            let title = strong(format!("Go back to version {old} of {}?", copy.name), 18.0);
            ui.add(Label::new(title).wrap());
            ui.add_space(6.0);
            scroll.show(ui, |ui| {
                let runs = if copy.enabled {
                    "The plugin restarts. If the old version does not start, this one stays."
                } else {
                    "The plugin is turned off and stays off."
                };
                let what = format!(
                    "Version {old}, which was kept on this computer, takes the place of version \
                     {now}. {runs}"
                );
                para(ui, &what, 13.0, TEXT);
                ui.add_space(8.0);
                let (title, body) = if settings {
                    (
                        "The plugin's shared settings go back",
                        format!(
                            "They become what they were when version {now} was installed. \
                             Changes to them since then are lost."
                        ),
                    )
                } else {
                    (
                        "The plugin's shared settings stay as they are",
                        format!("Deckly did not keep those of version {old}."),
                    )
                };
                item(ui, icon::ARROW_COUNTER_CLOCKWISE, LINK, title, &body);
                item(
                    ui,
                    icon::CHECK,
                    SUCCESS,
                    "Your keys stay as they are now",
                    &format!(
                        "Everything you changed since the update stays, and so does what version \
                         {now} changed in the settings of its keys. Version {old} may not \
                         understand all of that."
                    ),
                );
                item(
                    ui,
                    icon::KEY,
                    LINK,
                    "Passwords and tokens do not go back",
                    "Deckly makes no copies of them. The plugin goes on with those saved now; \
                     enter them again if it asks.",
                );
                para(
                    ui,
                    &format!(
                        "Version {now} is deleted. Deckly will not count it as an update again, \
                         but you can still install it from the plugin's page."
                    ),
                    12.0,
                    TEXT_DIM,
                );
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                cancel = button(ui, "", "Cancel").clicked();
                let spoken = format!("Go back to version {old} of {}", copy.name);
                let glyph = icon::ARROW_COUNTER_CLOCKWISE;
                back = main_button(ui, glyph, "Go back", &spoken, true).clicked();
            });
        });
        if back {
            self.going_back = None;
            self.manager.roll_back(&copy);
        } else if cancel || modal {
            self.going_back = None;
        }
    }

    /// Exactly what would be installed, and from whom.
    pub(super) fn offer(&mut self, ui: &mut Ui, plugin: &Listed) {
        ui.horizontal(|ui| {
            badge(ui, plugin.badge);
            line(ui, strong(&plugin.name, 14.0));
        });
        ui.add_space(8.0);
        fact(ui, "Version", &plugin.version);
        fact(ui, "Publisher", &plugin.publisher);
        fact(ui, "Publisher ID", &plugin.publisher_id);
        self.link(ui, icon::GIT_BRANCH, "Source code", &plugin.repository);
        fact(ui, "Reviewed source", &plugin.revision);
    }

    /// Before a Community plugin is installed.
    fn consent_question(&mut self, ui: &mut Ui) {
        let Some(plugin) = self.consent.clone() else {
            return;
        };
        let blocked = self.blocked();
        let (mut install, mut cancel) = (false, false);
        let modal = dialog(ui, "marketplace-consent", |ui, scroll| {
            ui.label(strong("Install a Community plugin?", 18.0));
            ui.add_space(6.0);
            scroll.show(ui, |ui| {
                self.offer(ui, &plugin);
                community_warning(ui);
            });
            ui.add_space(10.0);
            if let Some(why) = blocked {
                para(ui, why, 12.0, WARNING);
            }
            ui.horizontal(|ui| {
                cancel = button(ui, "", "Cancel").clicked();
                let label = format!("Install {}", plugin.name);
                install = install_button(ui, "Install", &label, blocked.is_none()).clicked();
            });
        });
        if install {
            self.consent = None;
            self.install(&plugin);
        } else if cancel || modal {
            self.consent = None;
        }
    }

    fn removal_question(&mut self, ui: &mut Ui) {
        if let Some(mut removal) = self.removal.take()
            && removal.show(ui, &self.manager, false)
        {
            self.removal = Some(removal);
        }
    }
}

/// The question before a plugin is removed, here and in the main window's
/// plugin list.
pub struct Removal {
    copy: Copy,
    /// How many keys use it.
    keys: usize,
    saved: Saved,
    also: Also,
}

impl Removal {
    pub(super) fn of(ctx: &egui::Context, manager: &Manager, copy: Copy) -> Self {
        Self {
            keys: manager.keys_of(&copy.id),
            saved: Saved::of(ctx, &copy),
            also: Also::default(),
            copy,
        }
    }

    /// The question about the plugin with this ID, if it is installed.
    pub fn ask(ctx: &egui::Context, manager: &Manager, id: &str) -> Option<Self> {
        let copy = manager.copies().into_iter().find(|c| c.id == id)?;
        Some(Self::of(ctx, manager, copy))
    }

    /// Draws the question, and removes the plugin when the user says so.
    /// False once it is answered. `tell`: a notice says how it went, where
    /// no row of the plugin does.
    pub fn show(&mut self, ui: &Ui, manager: &Manager, tell: bool) -> bool {
        self.saved.poll();
        let (has_settings, has_credentials) = (self.saved.settings, self.saved.credentials);
        let Self {
            copy, keys, also, ..
        } = self;
        let (mut remove, mut cancel) = (false, false);
        let modal = dialog(ui, "marketplace-remove", |ui, scroll| {
            let title = strong(format!("Remove {}?", copy.name), 18.0);
            ui.add(Label::new(title).wrap());
            ui.add_space(6.0);
            scroll.show(ui, |ui| {
                let stays = match *keys {
                    0 => "No key uses it.".to_owned(),
                    1 => "1 key uses it. The key stays where it is with its settings, shows that \
                          the plugin is missing, and works again once it is installed again."
                        .to_owned(),
                    n => format!(
                        "{n} keys use it. They stay where they are with their settings, show \
                         that the plugin is missing, and work again once it is installed again."
                    ),
                };
                para(ui, &stays, 13.0, TEXT);
                ui.add_space(10.0);
                if copy.origin.is_none() {
                    para(
                        ui,
                        "Deckly cannot tell where this copy came from, so it cannot tell which \
                         saved settings and credentials are its own. They stay.",
                        12.0,
                        TEXT_DIM,
                    );
                    return;
                }
                // A plugin that saved nothing leaves nothing to ask about.
                if !has_settings && !has_credentials {
                    return;
                }
                para(
                    ui,
                    "What it saved stays for the next time, unless you choose otherwise:",
                    12.0,
                    TEXT_DIM,
                );
                ui.add_space(4.0);
                if has_settings {
                    choice(
                        ui,
                        &mut also.settings,
                        "Also delete its saved settings",
                        "What it keeps for the whole plugin. Each key keeps its own settings.",
                    );
                }
                if has_credentials {
                    choice(
                        ui,
                        &mut also.credentials,
                        "Also delete its saved credentials",
                        "Passwords and tokens that this copy saved on this computer.",
                    );
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                cancel = button(ui, "", "Cancel").clicked();
                let r = button(ui, icon::TRASH, "Remove");
                r.widget_info(|| {
                    let label = format!("Remove {}", copy.name);
                    WidgetInfo::labeled(WidgetType::Button, true, label)
                });
                remove = r.clicked();
            });
        });
        if remove {
            manager.remove(copy, *also, tell);
        }
        !remove && !cancel && !modal
    }

    #[cfg(test)]
    pub fn chosen(&self) -> (Also, usize) {
        (self.also, self.keys)
    }

    #[cfg(test)]
    pub fn asked(&self) -> bool {
        self.saved.answer.is_some()
    }
}

/// What an installed plugin saved, for the question before it is removed.
#[derive(Default)]
struct Saved {
    settings: bool,
    credentials: bool,
    /// Open while the system's secret store is asked, which may take a while.
    answer: Option<Receiver<Result<bool, String>>>,
}

impl Saved {
    fn of(ctx: &egui::Context, copy: &Copy) -> Self {
        let Some(origin) = &copy.origin else {
            return Self::default();
        };
        let ctx = ctx.clone();
        let done = move || crate::marketplace::wake(&ctx);
        Self {
            settings: plugins::has_global(&copy.id, origin),
            credentials: false,
            answer: Some(secrets::has_any(&copy.id, origin, done)),
        }
    }

    fn poll(&mut self) {
        let Some(answer) = &self.answer else { return };
        self.credentials = match answer.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(Ok(any)) => any,
            // It may have some, so the user can still ask to delete them.
            Ok(Err(_)) | Err(TryRecvError::Disconnected) => true,
        };
        self.answer = None;
    }
}

/// What installing a Community plugin means.
pub(super) fn community_warning(ui: &mut Ui) {
    ui.add_space(6.0);
    item(
        ui,
        icon::WARNING,
        WARNING,
        "It runs with all the rights of your user account",
        "It can read and change your files, use the network and start programs. \
         Deckly does not limit it.",
    );
    item(
        ui,
        icon::MAGNIFYING_GLASS,
        LINK,
        "What the review means",
        "This release and its source were looked at before it was listed. The \
         review can miss things: it does not promise that the plugin is safe or \
         works well, and the Deckly project did not make it.",
    );
}

/// A question in front of the window. The part in the scroll area shrinks
/// until the buttons fit. Returns whether it was closed without an answer.
pub(super) fn dialog(ui: &Ui, id: &str, add: impl FnOnce(&mut Ui, ScrollArea)) -> bool {
    let room = ui.ctx().content_rect().size();
    let modal = egui::Modal::new(Id::new(id))
        .frame(
            Frame::new()
                .fill(PREF_STRIP)
                .stroke(Stroke::new(1.0, KEY_BORDER))
                .inner_margin(22)
                .corner_radius(12),
        )
        .show(ui.ctx(), |ui| {
            ui.set_width((room.x - 100.0).clamp(240.0, 460.0));
            // The least too: otherwise a dialog that gets more content keeps
            // the height that it had with less.
            let height = (room.y - 230.0).max(80.0);
            let scroll = ScrollArea::vertical()
                .auto_shrink([false, true])
                .min_scrolled_height(height)
                .max_height(height);
            add(ui, scroll);
        });
    modal.should_close()
}

fn choice(ui: &mut Ui, on: &mut bool, label: &str, what: &str) {
    ui.checkbox(on, text(label, 13.0, TEXT));
    ui.horizontal_top(|ui| {
        ui.add_space(24.0);
        para(ui, what, 12.0, TEXT_DIM);
    });
    ui.add_space(6.0);
}

pub(super) fn strip(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(CARD)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.x = 8.0;
            add(ui);
        });
}

/// The version before the installed one, if it can be gone back to.
fn way_back(ui: &mut Ui, copy: &Copy, pressed: &mut Option<Pressed>) {
    let Some(kept) = &copy.kept else { return };
    let version = clean(&kept.version);
    let r = button(
        ui,
        icon::ARROW_COUNTER_CLOCKWISE,
        &format!("Go back to {version}"),
    );
    r.widget_info(|| {
        let label = format!("Go back to version {version} of {}", copy.name);
        WidgetInfo::labeled(WidgetType::Button, true, label)
    });
    if r.clicked() {
        *pressed = Some(Pressed::GoBack(copy.clone()));
    }
}

/// One thing an update changes.
fn show(ui: &mut Ui, concern: &Concern) {
    let from_to = |from: &str, to: &str| format!("Before: {from}\nNow: {to}");
    match concern {
        Concern::Unknown => item(
            ui,
            icon::QUESTION,
            WARNING,
            "Deckly cannot compare it with the installed version",
            "It has no note of what the installed version declared. Look at who makes this one \
             and what it uses.",
        ),
        Concern::Publisher { from, to } => item(
            ui,
            icon::USER_SWITCH,
            WARNING,
            "The publisher has another name",
            &format!("{}\nThe publisher ID is the same.", from_to(from, to)),
        ),
        Concern::Community => item(
            ui,
            icon::USERS_THREE,
            WARNING,
            "It is a Community plugin now",
            "The installed version was made by the Deckly project; this one was not.",
        ),
        Concern::Repository { from, to } => item(
            ui,
            icon::GIT_BRANCH,
            WARNING,
            "Its source code is in another place",
            &from_to(from, to),
        ),
        Concern::Access { what, why } => {
            item(ui, icon::KEY, WARNING, &format!("New access: {what}"), why)
        }
        Concern::Reason { what, from, to } => item(
            ui,
            icon::KEY,
            WARNING,
            &format!("Another reason for access: {what}"),
            &from_to(from, to),
        ),
        Concern::Paid(service) => item(
            ui,
            icon::CREDIT_CARD,
            WARNING,
            &format!("It can use or need a paid service now: {service}"),
            "",
        ),
        Concern::Removed { action, places } => {
            const SHOWN: usize = 12;
            let on = match review::keys(places) {
                1 => "1 key uses it".to_owned(),
                n => format!("{n} keys use it"),
            };
            let mut body = format!("{on} and will stop working:");
            for place in places.iter().take(SHOWN) {
                body.push_str(&format!("\n{place}"));
            }
            if places.len() > SHOWN {
                body.push_str(&format!("\nand {} more", places.len() - SHOWN));
            }
            let title = format!("The action \"{action}\" is gone");
            item(ui, icon::TRASH, WARNING, &title, &body);
        }
    }
}

pub(super) fn install_button(ui: &mut Ui, label: &str, spoken: &str, enabled: bool) -> Response {
    main_button(ui, icon::DOWNLOAD_SIMPLE, label, spoken, enabled)
}

pub(super) fn main_button(
    ui: &mut Ui,
    glyph: &str,
    label: &str,
    spoken: &str,
    enabled: bool,
) -> Response {
    let content = format!("{glyph}  {label}");
    let r = ui.add_enabled(
        enabled,
        Button::new(
            RichText::new(content)
                .font(bold(13.0))
                .color(Color32::WHITE),
        )
        .fill(ACCENT)
        .corner_radius(CornerRadius::same(5))
        .min_size(vec2(96.0, 30.0)),
    );
    focus_ring(ui, &r, 5);
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, spoken));
    r
}

fn step_text(task: &Task) -> String {
    if task.cancelled {
        return "Cancelling".into();
    }
    match &task.step {
        Step::Waiting => "Waiting for other downloads".into(),
        Step::Checking => "Checking the catalog".into(),
        Step::Downloading(done) => {
            let size = task.plugin.as_ref().and_then(|p| p.download).unwrap_or(0);
            format!("Downloading, {} of {}", size_text(*done), size_text(size))
        }
        Step::Ready => "Downloaded, waiting for another plugin".into(),
        Step::Unpacking => "Unpacking".into(),
        Step::Activating => "Installing".into(),
        Step::Changing(what) => (*what).into(),
        Step::Failed(why) => short(why),
    }
}

/// How far a running task got, with Cancel as long as that is possible.
pub(super) fn progress(ui: &mut Ui, id: &str, task: &Task, pressed: &mut Option<Pressed>) {
    ui.horizontal(|ui| {
        ui.add(egui::Spinner::new().size(16.0).color(LINK));
        ui.label(text(step_text(task), 13.0, TEXT));
        if task.can_cancel() {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let r = button(ui, "", "Cancel");
                r.widget_info(|| {
                    let label = format!("Cancel installing {}", task.name);
                    WidgetInfo::labeled(WidgetType::Button, true, label)
                });
                if r.clicked() {
                    *pressed = Some(Pressed::Cancel(id.to_owned()));
                }
            });
        }
    });
    let size = task.plugin.as_ref().and_then(|p| p.download);
    if let (Step::Downloading(done), Some(size)) = (&task.step, size) {
        ui.add_space(4.0);
        let part = *done as f32 / size.max(1) as f32;
        ui.add(
            egui::ProgressBar::new(part)
                .desired_height(6.0)
                .fill(ACCENT),
        );
    }
}

/// On or off, and Remove. Laid out from the right.
fn controls(ui: &mut Ui, copy: &Copy, pressed: &mut Option<Pressed>) {
    if copy.linked.is_some() {
        return;
    }
    let r = button(ui, icon::TRASH, "Remove");
    r.widget_info(|| {
        let label = format!("Remove {}", copy.name);
        WidgetInfo::labeled(WidgetType::Button, true, label)
    });
    if r.clicked() {
        *pressed = Some(Pressed::Remove(copy.clone()));
    }
    ui.add_space(6.0);
    let hover = match copy.enabled {
        true => format!("Turn {} off", copy.name),
        false => format!("Turn {} on", copy.name),
    };
    if switch(ui, copy.enabled, &hover).clicked() {
        *pressed = Some(Pressed::Enable(copy.clone(), !copy.enabled));
    }
}

/// `ways`: what to do about a revoked copy.
fn state(ui: &mut Ui, copy: &Copy, ways: Option<String>) {
    let (label, color) = status_text(&copy.status);
    let color = if copy.status == Status::Running {
        SUCCESS
    } else {
        color
    };
    ui.add(Label::new(text(short(&label), 12.0, color)).wrap());
    if let Some(ways) = ways {
        para(ui, &ways, 12.0, TEXT);
    } else if copy.withheld {
        para(
            ui,
            "It runs without the settings and credentials that another copy saved. You can \
             allow them in the Plugins panel.",
            12.0,
            WARNING,
        );
    }
}

fn came_from(copy: &Copy, listed: Option<&Listed>) -> String {
    if let Some(folder) = &copy.linked {
        return format!(
            "Linked for development from {}. Unlink it in the Plugins panel or with the plugin \
             tool.",
            folder.display()
        );
    }
    let own = copy.declared().map(|d| clean(&d.publisher));
    let name = own.or_else(|| listed.map(|plugin| plugin.publisher.clone()));
    match (&copy.origin, name) {
        (Some(Origin::Marketplace { publisher }), Some(name)) => {
            format!("From the Marketplace, by {name} ({})", clean(publisher))
        }
        (Some(Origin::Marketplace { publisher }), None) => {
            format!("From the Marketplace, publisher {}", clean(publisher))
        }
        (Some(Origin::Kept { .. }), _) => "A changed copy that you kept".into(),
        (Some(_), _) => "Added from a file or folder; Deckly cannot tell who made it".into(),
        (None, _) => "Deckly cannot tell where this copy came from".into(),
    }
}
