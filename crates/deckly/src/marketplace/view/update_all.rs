//! "Update all": what is on offer, the question before it, and how far it
//! got, at the top of the installed plugins.

use super::installed::{Pressed, dialog, main_button, progress, strip};
use super::*;
use crate::marketplace::manage::Step;
use crate::marketplace::update_all::{Compared, LeftOut, State, UpdateAll};

impl Window {
    /// The updates on offer, and the last "Update all" until it is dismissed.
    pub(super) fn updates_panel(&self, ui: &mut Ui, pressed: &mut Option<Pressed>) {
        let all = self.manager.all();
        if let Some(all) = &all {
            strip(ui, |ui| match all.runs() {
                true => self.running(ui, all, pressed),
                false => self.finished(ui, all, pressed),
            });
            ui.add_space(8.0);
        }
        let updates = self.updates_to_tell();
        if updates == 0 || all.is_some_and(|all| all.runs()) {
            return;
        }
        let blocked = self.blocked();
        strip(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(text(icon::ARROW_CIRCLE_UP, 18.0, LINK));
                let what = match updates {
                    1 => "1 update is available".to_owned(),
                    n => format!("{n} updates are available"),
                };
                ui.label(strong(what, 14.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let glyph = icon::DOWNLOAD_SIMPLE;
                    let ready = blocked.is_none();
                    if main_button(ui, glyph, "Update all", "Update all plugins", ready).clicked() {
                        *pressed = Some(Pressed::UpdateAll);
                    }
                });
            });
            let hint = blocked.unwrap_or("You see what would change before anything is installed.");
            para(ui, hint, 12.0, TEXT_DIM);
        });
        ui.add_space(8.0);
    }

    fn running(&self, ui: &mut Ui, all: &UpdateAll, pressed: &mut Option<Pressed>) {
        let asked = all.asked();
        let done = asked - all.count(|s| *s == State::Open);
        ui.horizontal(|ui| {
            ui.label(text(icon::ARROW_CIRCLE_UP, 18.0, LINK));
            ui.label(strong(format!("Updating, {done} of {asked} done"), 14.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if button(ui, icon::X, "Cancel the rest")
                    .on_hover_text(
                        "Stops everything that is not being put in place yet. What is updated \
                         stays updated.",
                    )
                    .clicked()
                {
                    *pressed = Some(Pressed::CancelAll);
                }
            });
        });
        let part = done as f32 / asked.max(1) as f32;
        let bar = egui::ProgressBar::new(part).desired_height(6.0);
        ui.add(bar.fill(ACCENT));
        let tasks = all
            .open()
            .filter_map(|p| Some((p, self.manager.task(&p.id)?)));
        let (waiting, active): (Vec<_>, Vec<_>) =
            tasks.partition(|(_, task)| task.step == Step::Waiting);
        for (plugin, task) in active {
            ui.add_space(6.0);
            line(ui, strong(&task.name, 13.0));
            progress(ui, &plugin.id, &task, pressed);
        }
        ui.add_space(4.0);
        let waiting = match waiting.len() {
            0 => String::new(),
            n => format!("{n} waiting. "),
        };
        let what = format!("{waiting}You can close this window; the updates go on.");
        para(ui, &what, 12.0, TEXT_DIM);
        self.outcomes(ui, all, pressed);
    }

    fn finished(&self, ui: &mut Ui, all: &UpdateAll, pressed: &mut Option<Pressed>) {
        let failed = all.count(|s| matches!(s, State::Failed(_)));
        let good = failed == 0;
        ui.horizontal(|ui| {
            ui.label(match good {
                true => text(icon::CHECK_CIRCLE, 18.0, SUCCESS),
                false => text(icon::WARNING, 18.0, WARNING),
            });
            ui.label(strong(format!("Updates: {}", all.summary()), 14.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if button(ui, "", "Dismiss").clicked() {
                    *pressed = Some(Pressed::DismissAll);
                }
                if !good
                    && ui
                        .add_enabled_ui(self.blocked().is_none(), |ui| {
                            button(ui, icon::ARROWS_CLOCKWISE, "Try failed again")
                        })
                        .inner
                        .on_hover_text("Only the ones that failed; the others stay as they are.")
                        .clicked()
                {
                    *pressed = Some(Pressed::RetryFailed);
                }
            });
        });
        self.outcomes(ui, all, pressed);
    }

    /// What did not go through by itself, each kind on its own.
    fn outcomes(&self, ui: &mut Ui, all: &UpdateAll, pressed: &mut Option<Pressed>) {
        let mut title = Some("Failed; the version before stays");
        for entry in &all.entries {
            if let State::Failed(why) = &entry.state {
                heading(ui, title.take());
                let body = format!("{} to {}: {}", entry.from, entry.plugin.version, short(why));
                item(ui, icon::WARNING, WARNING, &entry.plugin.name, &body);
            }
        }
        let mut title = Some("To review; not updated");
        for entry in all.entries.iter().filter(|e| e.state == State::Review) {
            heading(ui, title.take());
            ui.horizontal(|ui| {
                ui.label(text(icon::MAGNIFYING_GLASS, 16.0, LINK));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let r = button(ui, "", "See the update");
                    let spoken = format!("See the update of {}", entry.plugin.name);
                    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &spoken));
                    let now = self.index.as_ref().and_then(|i| i.get(&entry.plugin.id));
                    if let Some(now) = now.filter(|_| r.clicked()) {
                        *pressed = Some(Pressed::Open(now.clone()));
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        line(ui, text(&entry.plugin.name, 13.0, TEXT));
                    });
                });
            });
        }
        left_out(ui, &all.left_out);
    }

    /// Before many plugins are updated.
    pub(super) fn update_all_question(&mut self, ui: &mut Ui) {
        let Some(question) = &self.update_all else {
            return;
        };
        let blocked = self.blocked();
        let (waiting, updates) = (question.waiting(), question.ready().count());
        let (mut update, mut cancel) = (false, false);
        let modal = dialog(ui, "marketplace-update-all", |ui, scroll| {
            let title = match (waiting, updates) {
                (0, 0) => "Nothing can be updated together".to_owned(),
                (_, 1) => "Update 1 plugin?".to_owned(),
                (_, n) => format!("Update {n} plugins?"),
            };
            ui.add(Label::new(strong(title, 18.0)).wrap());
            ui.add_space(6.0);
            scroll.show(ui, |ui| {
                if updates > 0 {
                    para(
                        ui,
                        "Running plugins restart, each one once and one after another. While one \
                         restarts, its keys do not respond; all other keys go on. Plugins that \
                         are turned off stay off. If an update fails, the version before stays \
                         and the next one is updated.",
                        13.0,
                        TEXT,
                    );
                    ui.add_space(8.0);
                }
                // Close together: there can be hundreds.
                ui.spacing_mut().interact_size.y = 16.0;
                for asked in question.ready() {
                    ui.horizontal(|ui| {
                        let versions =
                            format!("{} to {}", asked.copy.version, asked.plugin.version);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(text(versions, 12.0, TEXT_DIM));
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                line(ui, text(&asked.plugin.name, 13.0, TEXT));
                            });
                        });
                    });
                }
                let unknown = question.ready().filter(|a| a.compared == Compared::Unknown);
                let unknown = unknown.count();
                if unknown > 0 {
                    let what = format!(
                        "What {unknown} of them declare could not be loaded. Deckly tries again, \
                         and does not update them without it."
                    );
                    para(ui, &what, 12.0, WARNING);
                }
                let mut title = Some("Not part of this: review them first");
                for asked in question.to_review() {
                    heading(ui, title.take());
                    let body = "It changes who makes it, what it uses, or an action on your keys.";
                    let name = &asked.plugin.name;
                    item(ui, icon::MAGNIFYING_GLASS, LINK, name, body);
                }
                left_out(ui, &question.left_out);
            });
            ui.add_space(10.0);
            if waiting > 0 {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(14.0).color(TEXT_DIM));
                    let all = question.updates.len();
                    let what = format!("Looking at what changes, {} of {all}", all - waiting);
                    ui.label(text(what, 12.0, TEXT_DIM));
                });
            } else if let Some(why) = blocked {
                para(ui, why, 12.0, WARNING);
            }
            ui.horizontal(|ui| {
                let nothing = waiting == 0 && updates == 0;
                cancel = button(ui, "", if nothing { "Close" } else { "Cancel" }).clicked();
                if !nothing {
                    let label = match updates {
                        1 => "Update 1 plugin".to_owned(),
                        n => format!("Update {n} plugins"),
                    };
                    let ready = question.is_ready() && blocked.is_none();
                    let glyph = icon::DOWNLOAD_SIMPLE;
                    update = main_button(ui, glyph, &label, &label, ready).clicked();
                }
            });
        });
        if update {
            self.update_all();
        } else if cancel || modal {
            self.update_all = None;
        }
    }
}

fn heading(ui: &mut Ui, title: Option<&str>) {
    if let Some(title) = title {
        ui.add_space(8.0);
        ui.label(strong(title, 13.0));
    }
}

fn left_out(ui: &mut Ui, all: &[LeftOut]) {
    let mut title = Some("Left out; they stay as they are");
    for one in all {
        heading(ui, title.take());
        item(ui, icon::MINUS_CIRCLE, TEXT_DIM, &one.name, &one.why);
    }
}
