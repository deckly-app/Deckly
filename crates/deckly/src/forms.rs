//! Settings forms of Deckly plugins, drawn by Deckly in egui: one per
//! action, in the key editor where a plugin's settings belong, and one per
//! plugin, for its global settings.
//!
//! The form edits a settings object in place. Input that does not pass the
//! field's checks stays in the field with a plain message under it and is
//! not saved. Secrets are stored in the secret store and the settings keep a
//! reference (see `crate::secrets`). Dynamic choices are asked from the
//! plugin when they are first shown; a plugin that is slow or gone shows a
//! loading line, then a failure with a retry, and never holds the form up.
//! A search field asks while the user types (see `search`).

use crate::actions;
use crate::secrets;
use crate::theme::{ACCENT, TEXT_DIM, TEXT_FAINT, WARNING};
use deckly_plugin_host::proto::{Choice, Color, Field, FieldKind, Form};
use deckly_plugin_host::{Host, Instance};
use eframe::egui::{self, RichText, Ui};
use egui_phosphor::regular as icon;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How long a plugin has to list a choice's options.
pub const CHOICES_TIMEOUT: Duration = Duration::from_secs(5);
/// Answers kept for the editor before old ones are dropped.
const MAX_ANSWERS: usize = 64;
/// Width of text fields, as in the built-in actions' settings.
const FIELD_WIDTH: f32 = 320.0;
/// Makes a text box as high as the lists and buttons beside it.
const FIELD_MARGIN: egui::Margin = egui::Margin::symmetric(10, 5);
const CHOICE_WIDTH: f32 = 220.0;
/// The most of a shared value shown next to a key's field.
const MAX_SHARED_CHARS: usize = 28;
/// The room the longest shared value and its link need beside the field.
const SHARED_WIDTH: f32 = 290.0;

mod search;

static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

/// Plugins' answers to choice requests, by request number; the plugin
/// thread fills it and the editor takes from it. Only a request the editor
/// made takes an answer, and only from the plugin it asked, so one plugin
/// cannot fill another's lists by guessing request numbers.
#[derive(Default)]
pub struct Answers {
    map: HashMap<u64, Pending>,
}

struct Pending {
    plugin: String,
    /// The form that asked (`FormState::owner`).
    owner: String,
    deadline: Instant,
    answer: Option<Result<Vec<Choice>, String>>,
}

impl Answers {
    /// Notes a request before it is sent; false when too many wait.
    fn register(&mut self, request: u64, plugin: &str, owner: &str, now: Instant) -> bool {
        // Requests nobody waits for any more must not pile up.
        self.map.retain(|_, p| p.deadline > now);
        if self.map.len() >= MAX_ANSWERS {
            return false;
        }
        self.map.insert(
            request,
            Pending {
                plugin: plugin.to_owned(),
                owner: owner.to_owned(),
                deadline: now + CHOICES_TIMEOUT,
                answer: None,
            },
        );
        true
    }

    pub fn answer(&mut self, plugin: &str, request: u64, answer: Result<Vec<Choice>, String>) {
        if let Some(p) = self.map.get_mut(&request)
            && p.plugin == plugin
            && p.answer.is_none()
        {
            p.answer = Some(answer);
        }
    }

    fn take(&mut self, request: u64, owner: &str) -> Option<Result<Vec<Choice>, String>> {
        let p = self.map.get_mut(&request).filter(|p| p.owner == owner)?;
        let answer = p.answer.take()?;
        self.map.remove(&request);
        Some(answer)
    }
}

/// Where a dynamic choice's options stand.
#[derive(Clone, Debug, PartialEq)]
pub enum Options {
    Loading { request: u64, since: Instant },
    Ready(Vec<Choice>),
    Failed(String),
}

impl Options {
    /// Takes the plugin's answer, or gives up after the timeout.
    fn poll(&mut self, owner: &str, answers: &mut Answers, now: Instant) {
        let Options::Loading { request, since } = *self else {
            return;
        };
        *self = match answers.take(request, owner) {
            Some(Ok(options)) => Options::Ready(options),
            Some(Err(why)) => Options::Failed(why),
            None if now.duration_since(since) >= CHOICES_TIMEOUT => {
                Options::Failed("The plugin did not answer in time.".into())
            }
            None => return,
        };
    }
}

/// What a form shows besides the settings: input not saved yet, messages,
/// options, the hotkey being recorded. Reset when the form shows something
/// else.
#[derive(Default)]
pub struct FormState {
    owner: String,
    edits: HashMap<String, String>,
    errors: HashMap<String, String>,
    secrets: HashMap<String, String>,
    options: HashMap<String, Options>,
    /// The search field being typed into, if any, by key.
    searches: HashMap<String, search::Search>,
    /// The saved value a search field's option was asked for, and when.
    named: HashMap<String, (String, Instant)>,
    /// Warnings the plugin shows for now, by key.
    notices: HashMap<String, Notice>,
    /// Collapsed sections the user opened or closed, by place in the form.
    sections: HashMap<usize, bool>,
    recording: Option<String>,
    /// The settings as the last frame left them, to tell which fields
    /// someone else (the plugin, undo) changed since.
    seen: Option<Value>,
}

/// A note that asks the plugin whether it has something to say.
struct Notice {
    asked: Instant,
    text: Option<String>,
}

/// What the form needs from around it.
pub struct Place<'a> {
    pub plugin: &'a str,
    pub host: Option<&'a Host>,
    /// The key the form belongs to; none for the plugin-wide form.
    pub instance: Option<&'a Instance>,
    pub state: &'a crate::runtime::Shared,
}

impl Place<'_> {
    /// Where the running copy of the plugin came from: its secrets are
    /// that copy's.
    fn origin(&self) -> Option<secrets::Origin> {
        self.host.and_then(|h| h.origin(self.plugin))
    }
}

/// What happened in one frame.
#[derive(Default)]
pub struct Outcome {
    /// A secret changed: the settings look the same, but the plugin must
    /// hear of it.
    pub secret_changed: bool,
    /// The user asked for the plugin's own settings.
    pub open_settings: bool,
}

/// Asks whether this copy of a plugin may use the settings another copy
/// saved, or says why it gets none; true once allowed. The plugin starts
/// again, so it hears of its keys anew.
pub fn withheld_row(
    ui: &mut Ui,
    why: &str,
    owner: secrets::Owner<'_>,
    host: Option<&Host>,
    state: &crate::runtime::Shared,
) -> bool {
    let mut allowed = false;
    ui.vertical(|ui| {
        let Some(whose) = secrets::other_copy(owner) else {
            ui.horizontal_top(|ui| {
                ui.label(RichText::new(icon::LOCK_KEY).color(WARNING));
                ui.add(egui::Label::new(RichText::new(why).color(WARNING)).wrap());
            });
            return;
        };
        ui.add(egui::Label::new(RichText::new(OTHER_COPY).strong()).wrap());
        ui.add(egui::Label::new(MAY_USE).wrap());
        ui.add_space(4.0);
        if ui.add(allow_button()).clicked() {
            allowed = allow(owner, host, state);
        }
        more(ui, owner.plugin, &whose);
    });
    allowed
}

/// Fills a plugin's settings window with the question [`withheld_row`] asks,
/// instead of settings nobody can edit; true for "Not Now". `whose` is from
/// [`secrets::other_copy`].
pub fn ask_window(
    ui: &mut Ui,
    name: &str,
    picture: Option<egui::TextureId>,
    whose: &str,
    owner: secrets::Owner<'_>,
    host: Option<&Host>,
    state: &crate::runtime::Shared,
) -> bool {
    let mut not_now = false;
    ui.vertical_centered(|ui| {
        ui.add_space(18.0);
        if let Some(picture) = picture {
            ui.image((picture, egui::Vec2::splat(56.0)));
            ui.add_space(10.0);
        }
        let title = format!("This is a different copy of {name}");
        ui.add(egui::Label::new(RichText::new(title).strong().size(15.0)).wrap());
        ui.add_space(2.0);
        ui.add(egui::Label::new(RichText::new(MAY_USE).color(TEXT_DIM)).wrap());
        ui.add_space(14.0);
        let size = egui::vec2(104.0, 28.0);
        let gap = ui.spacing().item_spacing.x;
        ui.allocate_ui_with_layout(
            egui::vec2(size.x * 2.0 + gap, size.y),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                if ui.add(allow_button().min_size(size)).clicked() {
                    allow(owner, host, state);
                }
                not_now = ui
                    .add(egui::Button::new("Not Now").min_size(size))
                    .clicked();
            },
        );
        ui.add_space(10.0);
    });
    more(ui, owner.plugin, whose);
    ui.add_space(6.0);
    not_now
}

const OTHER_COPY: &str = "This is a different copy of the plugin";
const MAY_USE: &str = "Allow it to use your saved key settings?";

pub fn allow_button() -> egui::Button<'static> {
    egui::Button::new(RichText::new("Allow").color(egui::Color32::WHITE)).fill(ACCENT)
}

/// What allowing does, folded away.
fn more(ui: &mut Ui, plugin: &str, whose: &str) {
    egui::CollapsingHeader::new(RichText::new("More").color(TEXT_DIM))
        .id_salt(("other-copy", plugin))
        .show(ui, |ui| {
            for text in [secrets::ALLOW_WHY, whose] {
                ui.add(egui::Label::new(RichText::new(text).color(TEXT_DIM)).wrap());
            }
        });
}

/// Lets a copy use the settings of the plugin's keys and starts it again;
/// false, with a message to the user, when that cannot be remembered.
pub fn allow(
    owner: secrets::Owner<'_>,
    host: Option<&Host>,
    state: &crate::runtime::Shared,
) -> bool {
    match secrets::allow(owner) {
        Ok(()) => {
            if let Some(host) = host {
                host.restart(owner.plugin);
            }
            true
        }
        Err(e) => {
            crate::runtime::lock(state).notify(format!("This copy was not allowed: {e}"));
            false
        }
    }
}

impl FormState {
    /// Starts over when the form now shows `owner` (a key's context, or a
    /// plugin). True when it did.
    pub fn follow(&mut self, owner: &str) -> bool {
        if self.owner == owner {
            return false;
        }
        *self = Self {
            owner: owner.to_owned(),
            ..Self::default()
        };
        true
    }

    /// Whether a hotkey field is listening for keys.
    pub fn recording(&self) -> bool {
        self.recording.is_some()
    }

    /// Asks the plugin for a field's options.
    fn ask(&mut self, key: &str, place: &Place<'_>, settings: &Value) {
        let options = self.request(key, None, place, settings);
        self.options.insert(key.to_owned(), options);
    }

    /// Sends a request for options, or for what `query` finds.
    fn request(
        &self,
        key: &str,
        query: Option<&str>,
        place: &Place<'_>,
        settings: &Value,
    ) -> Options {
        let request = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
        let registered = crate::runtime::lock(place.state).choices.register(
            request,
            place.plugin,
            &self.owner,
            Instant::now(),
        );
        if !registered {
            return Options::Failed("Too many lists are loading. Try again.".into());
        }
        let instance = current_instance(place, settings);
        let sent = place
            .host
            .is_some_and(|h| h.ask_choices(place.plugin, request, key, query, instance.as_ref()));
        if sent {
            Options::Loading {
                request,
                since: Instant::now(),
            }
        } else {
            Options::Failed("The plugin is not running.".into())
        }
    }

    /// Takes the plugin's answer, or gives up after the timeout.
    fn poll(&mut self, key: &str, answers: &mut Answers, now: Instant) {
        if let Some(options) = self.options.get_mut(key) {
            options.poll(&self.owner, answers, now);
        }
    }

    /// What the plugin warns of now. The last answer stays while the plugin
    /// is asked again. When the reason is gone, the lists load anew: they
    /// may have been empty because of it.
    fn notice(
        &mut self,
        key: &str,
        place: &Place<'_>,
        settings: &Value,
        now: Instant,
    ) -> Option<String> {
        // No field's key has a colon.
        let slot = format!("notice:{key}");
        let waits = matches!(self.options.get(&slot), Some(Options::Loading { .. }));
        let old = self
            .notices
            .get(key)
            .is_none_or(|n| now.duration_since(n.asked) >= search::ASK_AGAIN);
        if old && !waits {
            let options = self.request(key, None, place, settings);
            self.options.insert(slot.clone(), options);
            let notice = Notice {
                asked: now,
                text: self.notices.remove(key).and_then(|n| n.text),
            };
            self.notices.insert(key.to_owned(), notice);
        }
        self.poll(&slot, &mut crate::runtime::lock(place.state).choices, now);
        let notice = self.notices.get_mut(key)?;
        match self.options.get(&slot) {
            Some(Options::Failed(why)) => notice.text = Some(why.clone()),
            Some(Options::Ready(_)) if notice.text.take().is_some() => {
                self.options.retain(|key, _| key.starts_with("notice:"));
                self.named.clear();
            }
            _ => {}
        }
        notice.text.clone()
    }

    /// Draws the form's rows into a two-column grid (label, field) and
    /// edits `settings`.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        form: &Form,
        settings: &mut Value,
        place: &Place<'_>,
    ) -> Outcome {
        self.forget_overwritten(settings);
        let mut outcome = Outcome::default();
        if !settings.is_object() {
            *settings = Value::Object(Map::new());
        }
        let origin = place.origin();
        let owner = secrets::Owner::new(place.plugin, origin.as_ref());
        let withheld = secrets::withheld(owner);
        if let Some(why) = &withheld
            && (origin.is_some() || form.secrets().next().is_some())
        {
            ui.label("");
            if withheld_row(ui, why, owner, place.host, place.state) {
                self.secrets.clear();
                self.errors.clear();
                outcome.secret_changed = true;
            }
            ui.end_row();
        }
        if secrets::other_copy(owner).is_some() {
            return outcome;
        }
        // A copy that gets no settings has none to edit. A key's stay
        // editable while the plugin is only starting.
        let locked = withheld.is_some() && (origin.is_some() || place.instance.is_none());
        let mut folded = false;
        for (index, field) in form.fields.iter().enumerate() {
            if !form.is_visible(index, settings) || folded && field.kind != FieldKind::Section {
                continue;
            }
            match field.kind {
                FieldKind::Unknown => continue,
                FieldKind::Section => {
                    folded = field.collapsed && !self.section(ui, form, index, settings);
                    if !field.collapsed {
                        ui.label(RichText::new(&field.label).strong());
                    }
                    ui.label("");
                    ui.end_row();
                    continue;
                }
                FieldKind::Note if field.dynamic => {
                    let now = Instant::now();
                    if let Some(why) = self.notice(&field.key, place, settings, now) {
                        ui.label("");
                        warning(ui, &why);
                        ui.end_row();
                    }
                    ui.ctx().request_repaint_after(search::ASK_AGAIN);
                    continue;
                }
                FieldKind::Note => {
                    ui.label("");
                    ui.add(egui::Label::new(RichText::new(&field.label).color(TEXT_DIM)).wrap());
                    ui.end_row();
                    continue;
                }
                FieldKind::Checkbox | FieldKind::Button => {
                    ui.label("");
                }
                _ => {
                    ui.label(RichText::new(&field.label).color(TEXT_DIM));
                }
            }
            ui.vertical(|ui| {
                if locked {
                    ui.disable();
                }
                self.field(ui, form, field, settings, place, &mut outcome);
                self.below(ui, form, field, settings, place);
            });
            ui.end_row();
        }
        if self
            .options
            .values()
            .any(|o| matches!(o, Options::Loading { .. }))
        {
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }
        // A secret being read or written shows a spinner until it is done,
        // and a write that failed must get to its field.
        if form.secrets().next().is_some() && secrets::ready().is_none_or(secrets::Vault::busy) {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        self.seen = Some(settings.clone());
        outcome
    }

    /// Draws the heading of a collapsed section and says whether its fields
    /// show. Until the user decides, they do when one needs attention.
    fn section(&mut self, ui: &mut Ui, form: &Form, index: usize, settings: &Value) -> bool {
        let open = self.sections.get(&index).copied().unwrap_or_else(|| {
            let problems = form.problems(settings);
            form.fields[index + 1..]
                .iter()
                .take_while(|f| f.kind != FieldKind::Section)
                .any(|f| problems.iter().any(|(key, _)| *key == f.key))
        });
        let caret = if open {
            icon::CARET_DOWN
        } else {
            icon::CARET_RIGHT
        };
        let label = form.fields[index].label.as_str();
        let heading = RichText::new(format!("{caret}  {label}")).strong();
        if ui.add(egui::Button::new(heading).frame(false)).clicked() {
            self.sections.insert(index, !open);
        }
        open
    }

    /// Drops input not saved yet for fields whose saved value someone else
    /// changed since the last frame; the rest of the user's input stays.
    fn forget_overwritten(&mut self, settings: &Value) {
        let Some(seen) = &self.seen else {
            return;
        };
        let same = |key: &String| seen.get(key) == settings.get(key);
        self.edits.retain(|key, _| same(key));
        self.errors.retain(|key, _| same(key));
        self.secrets.retain(|key, _| same(key));
    }

    /// The help line, the message of input that was not saved, and the
    /// note about where secrets are kept.
    fn below(&self, ui: &mut Ui, form: &Form, field: &Field, settings: &Value, place: &Place<'_>) {
        let small = |text: &str, color| RichText::new(text.to_owned()).size(11.0).color(color);
        if !field.help.is_empty() {
            ui.add(egui::Label::new(small(&field.help, TEXT_FAINT)).wrap());
        }
        let shown_value = match field.kind {
            // A secret's stored value is checked through its buffer.
            FieldKind::Secret => self
                .secrets
                .get(&field.key)
                .cloned()
                .map(Value::String)
                .or_else(|| {
                    let origin = place.origin();
                    let owner = secrets::Owner::new(place.plugin, origin.as_ref());
                    match secrets::typed(secrets::ready(), owner, settings, &field.key) {
                        secrets::Peek::Ready(v) => Some(Value::String(v.unwrap_or_default())),
                        _ => None,
                    }
                }),
            _ => form.value(settings, &field.key).cloned(),
        };
        let problem = self
            .errors
            .get(&field.key)
            .cloned()
            .or_else(|| field.check(shown_value.as_ref()).err());
        if let Some(problem) = problem {
            ui.label(small(&problem, WARNING));
        }
        if field.kind == FieldKind::Secret
            && let Some(why) = secrets::ready().and_then(secrets::Vault::fallback)
        {
            ui.add(
                egui::Label::new(small(
                    "Kept in a file on this computer, without the system's protection.",
                    TEXT_FAINT,
                ))
                .wrap(),
            )
            .on_hover_text(format!("No system secret store is used: {why}"));
        }
    }

    fn field(
        &mut self,
        ui: &mut Ui,
        form: &Form,
        field: &Field,
        settings: &mut Value,
        place: &Place<'_>,
        outcome: &mut Outcome,
    ) {
        let key = field.key.as_str();
        let current = form.value(settings, key).cloned();
        match field.kind {
            FieldKind::Text => {
                let mut text = self.edits.get(key).cloned().unwrap_or_else(|| {
                    current
                        .as_ref()
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                });
                let edit = if field.multiline {
                    egui::TextEdit::multiline(&mut text).desired_rows(3)
                } else {
                    egui::TextEdit::singleline(&mut text)
                };
                let edit = edit
                    .hint_text(RichText::new(&field.placeholder).color(TEXT_FAINT))
                    .margin(FIELD_MARGIN)
                    .desired_width(FIELD_WIDTH);
                if ui.add(edit).changed() {
                    self.typed(field, settings, text);
                }
            }
            FieldKind::File | FieldKind::Folder => {
                ui.horizontal(|ui| {
                    let mut text = self.edits.get(key).cloned().unwrap_or_else(|| {
                        current
                            .as_ref()
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned()
                    });
                    let edit = egui::TextEdit::singleline(&mut text)
                        .hint_text(RichText::new(&field.placeholder).color(TEXT_FAINT))
                        .margin(FIELD_MARGIN)
                        .desired_width(FIELD_WIDTH - 90.0);
                    let mut changed = ui.add(edit).changed();
                    if ui.button("Choose…").clicked() {
                        let dialog = rfd::FileDialog::new().set_title(&field.label);
                        let picked = if field.kind == FieldKind::Folder {
                            dialog.pick_folder()
                        } else if field.extensions.is_empty() {
                            dialog.pick_file()
                        } else {
                            dialog
                                .add_filter(&field.label, &field.extensions)
                                .pick_file()
                        };
                        if let Some(p) = picked {
                            text = p.to_string_lossy().into_owned();
                            changed = true;
                        }
                    }
                    if changed {
                        self.typed(field, settings, text);
                    }
                });
            }
            FieldKind::Secret => self.secret(ui, field, settings, place, outcome),
            FieldKind::Number => {
                let mut n = current.as_ref().and_then(Value::as_f64).unwrap_or(0.0);
                let mut drag =
                    egui::DragValue::new(&mut n).speed(field.step.unwrap_or(1.0).max(0.01) / 4.0);
                drag = match (field.min, field.max) {
                    (Some(a), Some(b)) => drag.range(a..=b),
                    (Some(a), None) => drag.range(a..=f64::MAX),
                    (None, Some(b)) => drag.range(f64::MIN..=b),
                    (None, None) => drag,
                };
                if field.integer {
                    drag = drag.max_decimals(0);
                }
                if ui.add(drag).changed() {
                    set(settings, key, number(field, n));
                }
            }
            FieldKind::Slider => {
                let (min, max) = (field.min.unwrap_or(0.0), field.max.unwrap_or(100.0));
                let mut n = current.as_ref().and_then(Value::as_f64).unwrap_or(min);
                let mut slider = egui::Slider::new(&mut n, min..=max);
                if let Some(step) = field.step {
                    slider = slider.step_by(step);
                }
                if field.integer {
                    slider = slider.integer();
                }
                if ui.add(slider).changed() {
                    set(settings, key, number(field, n));
                }
            }
            FieldKind::Checkbox => {
                let mut on = current.as_ref().and_then(Value::as_bool).unwrap_or(false);
                if ui.checkbox(&mut on, &field.label).changed() {
                    set(settings, key, json!(on));
                }
            }
            FieldKind::Choice => {
                outcome.open_settings |= self.choice(ui, field, settings, current.as_ref(), place);
            }
            FieldKind::Search => self.search(ui, field, settings, current.as_ref(), place),
            FieldKind::Color => {
                let mut rgb = current
                    .as_ref()
                    .and_then(Value::as_str)
                    .and_then(|s| Color::try_from(s.to_owned()).ok())
                    .map_or([255, 255, 255], |c| c.0);
                if ui.color_edit_button_srgb(&mut rgb).changed() {
                    set(settings, key, json!(Color(rgb).to_string()));
                }
            }
            FieldKind::Hotkey => {
                ui.horizontal(|ui| {
                    let value = current.clone().unwrap_or_else(|| json!({}));
                    let hotkey = actions::hotkey_setting(&value);
                    let recording = self.recording.as_deref() == Some(key);
                    let text = if recording {
                        "Press a key combination… (Esc cancels)".to_owned()
                    } else if hotkey.key.is_empty() {
                        "Not set".to_owned()
                    } else {
                        actions::hotkey_label(&hotkey)
                    };
                    ui.add(egui::Label::new(RichText::new(text).monospace()));
                    let button = if recording { "Cancel" } else { "Record" };
                    if ui.button(button).clicked() {
                        self.recording = (!recording).then(|| key.to_owned());
                    }
                    if recording && let Some(got) = crate::app::capture_hotkey(ui.ctx()) {
                        if let Some(hk) = got {
                            let mut value = json!({});
                            actions::set_hotkey(&mut value, &hk);
                            set(settings, key, value);
                        }
                        self.recording = None;
                    }
                });
            }
            FieldKind::Button => {
                if ui.button(&field.label).clicked() {
                    let instance = current_instance(place, settings);
                    let pressed = place
                        .host
                        .is_some_and(|h| h.press_button(place.plugin, key, instance.as_ref()));
                    if pressed {
                        self.errors.remove(key);
                    } else {
                        self.errors
                            .insert(key.to_owned(), "The plugin is not running.".into());
                    }
                }
            }
            FieldKind::Section | FieldKind::Note | FieldKind::Unknown => {}
        }
    }

    /// Text typed into a field: saved when it passes, kept with a message
    /// when it does not.
    fn typed(&mut self, field: &Field, settings: &mut Value, text: String) {
        let value = Value::String(text.clone());
        match field.check(Some(&value)) {
            Ok(()) => {
                set(settings, &field.key, value);
                self.edits.remove(&field.key);
                self.errors.remove(&field.key);
            }
            Err(why) => {
                self.edits.insert(field.key.clone(), text);
                self.errors.insert(field.key.clone(), why);
            }
        }
    }

    /// A secret is stored when the field loses focus or Enter is pressed,
    /// not on every key, so the secret store is not asked each keystroke.
    fn secret(
        &mut self,
        ui: &mut Ui,
        field: &Field,
        settings: &mut Value,
        place: &Place<'_>,
        outcome: &mut Outcome,
    ) {
        let key = field.key.as_str();
        let vault = secrets::ready();
        let origin = place.origin();
        let owner = secrets::Owner::new(place.plugin, origin.as_ref());
        if let (Some(vault), Some(id)) = (vault, settings.get(key).and_then(secrets::reference_id))
            && let Some(why) = vault.take_write_error(owner, id)
        {
            self.errors
                .insert(key.to_owned(), format!("The secret was not stored: {why}"));
        }
        let stored = secrets::typed(vault, owner, settings, key);
        let loading = stored == secrets::Peek::Loading;
        // Said once, above the fields.
        let withheld =
            matches!(stored, secrets::Peek::Withheld(_)) || secrets::withheld(owner).is_some();
        let mut text = match (self.secrets.get(key), &stored) {
            (Some(t), _) => t.clone(),
            (None, secrets::Peek::Ready(t)) => t.clone().unwrap_or_default(),
            (None, _) => String::new(),
        };
        let resp = ui
            .horizontal(|ui| {
                let resp = ui.add_enabled(
                    !loading && !withheld,
                    egui::TextEdit::singleline(&mut text)
                        .password(true)
                        .hint_text(RichText::new(&field.placeholder).color(TEXT_FAINT))
                        .margin(FIELD_MARGIN)
                        .desired_width(FIELD_WIDTH),
                );
                if loading {
                    ui.spinner();
                }
                resp
            })
            .inner;
        if resp.changed() {
            self.secrets.insert(key.to_owned(), text.clone());
            self.errors.remove(key);
        }
        if let secrets::Peek::Failed(why) = &stored
            && !self.errors.contains_key(key)
        {
            self.errors
                .insert(key.to_owned(), format!("The secret cannot be read: {why}"));
        }
        if !resp.lost_focus() {
            return;
        }
        let Some(text) = self.secrets.get(key).cloned() else {
            return;
        };
        if let Err(why) = field.check(Some(&Value::String(text.clone()))) {
            self.errors.insert(key.to_owned(), why);
            return;
        }
        let Some(vault) = vault else {
            self.errors
                .insert(key.to_owned(), "The secret store is still starting.".into());
            return;
        };
        let id = |k: &str| {
            if place.instance.is_some() {
                secrets::new_id()
            } else {
                secrets::global_id(k)
            }
        };
        // Returns at once: the store is written on the secrets thread, and
        // a write that fails comes back to this field.
        match secrets::store_typed(vault, owner, settings, key, &text, &id) {
            Ok(()) => {
                self.secrets.remove(key);
                self.errors.remove(key);
                outcome.secret_changed = true;
            }
            Err(why) => {
                self.errors
                    .insert(key.to_owned(), format!("The secret was not stored: {why}"));
            }
        }
    }

    /// The value of the plugin's own settings an option stands for, and the
    /// link to change it there; true when that was clicked.
    fn shared_value(&mut self, ui: &mut Ui, option: &Choice, place: &Place<'_>) -> bool {
        let Some(form) = crate::plugins::global_form(place.state, place.plugin) else {
            return false;
        };
        let shared = crate::runtime::lock(place.state)
            .shared
            .get(place.plugin)
            .cloned();
        let shared = shared.unwrap_or_default();
        if let Some(field) = form.shared_field(option, &shared.settings) {
            let value = form.value(&shared.settings, &field.key);
            let named = field.kind == FieldKind::Search || field.dynamic;
            let text = match value
                .and_then(Value::as_str)
                .filter(|v| named && !v.is_empty())
            {
                // Only the plugin knows what the value is called.
                Some(value) => {
                    let place = Place {
                        instance: None,
                        ..*place
                    };
                    // No field's key has a colon.
                    let slot = format!("shared:{}", field.key);
                    let now = Instant::now();
                    let label =
                        self.saved_label(&slot, &field.key, value, &place, &shared.settings, now);
                    if matches!(self.options.get(&slot), Some(Options::Failed(_))) {
                        ui.ctx().request_repaint_after(search::ASK_AGAIN);
                    }
                    Some(shorten(&label))
                }
                None => plain_text(field, value),
            };
            if let Some(text) = text {
                ui.label(RichText::new(text).color(TEXT_DIM));
            }
        }
        ui.link("Change…")
            .on_hover_text("Opens the plugin's settings, which all its keys share")
            .clicked()
    }

    /// The other lists may depend on what was chosen in this one, as the
    /// sources do on the scene: they load again.
    fn chosen(&mut self, key: &str) {
        let named = &self.named;
        self.options
            .retain(|k, _| k == key || k.starts_with("notice:") || named.contains_key(k));
    }

    fn choice(
        &mut self,
        ui: &mut Ui,
        field: &Field,
        settings: &mut Value,
        current: Option<&Value>,
        place: &Place<'_>,
    ) -> bool {
        let key = field.key.as_str();
        let mut open_settings = false;
        let selected = current
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let options = if field.dynamic {
            if !self.options.contains_key(key) {
                self.ask(key, place, settings);
            }
            {
                let mut s = crate::runtime::lock(place.state);
                self.poll(key, &mut s.choices, Instant::now());
            }
            match self.options.get(key).cloned() {
                Some(Options::Ready(options)) => options,
                Some(Options::Loading { .. }) | None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Loading options…").color(TEXT_DIM));
                    });
                    return false;
                }
                Some(Options::Failed(why)) => {
                    warning(ui, &why);
                    // Under the text, which takes all the width it needs.
                    if ui
                        .button(format!("{}  Retry", icon::ARROW_CLOCKWISE))
                        .clicked()
                    {
                        self.ask(key, place, settings);
                    }
                    return false;
                }
            }
        } else {
            field.options.clone()
        };
        let text = options
            .iter()
            .find(|o| o.value == selected)
            .map(|o| o.text().to_owned())
            .unwrap_or_else(|| {
                if selected.is_empty() {
                    "Choose…".to_owned()
                } else {
                    selected.clone()
                }
            });
        let mut shared = options
            .iter()
            .find(|o| o.value == selected && !o.shared.is_empty());
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt(("plugin-form-choice", &self.owner, key))
                .selected_text(text)
                .width(CHOICE_WIDTH)
                .show_ui(ui, |ui| {
                    for o in &options {
                        if ui.selectable_label(o.value == selected, o.text()).clicked() {
                            set(settings, key, json!(o.value));
                            self.errors.remove(key);
                            if field.dynamic && o.value != selected {
                                self.chosen(key);
                            }
                        }
                    }
                });
            if let Some(option) = shared
                && ui.clip_rect().right() - ui.cursor().left() >= SHARED_WIDTH
            {
                open_settings = self.shared_value(ui, option, place);
                shared = None;
            }
            if field.dynamic
                && ui
                    .button(icon::ARROW_CLOCKWISE)
                    .on_hover_text("Ask the plugin for the options again")
                    .clicked()
            {
                self.ask(key, place, settings);
            }
        });
        // Under the field where the window has no room beside it.
        if let Some(option) = shared {
            ui.horizontal(|ui| open_settings = self.shared_value(ui, option, place));
        }
        open_settings
    }
}

/// A number as the field keeps it: whole numbers without a fraction.
fn number(field: &Field, n: f64) -> Value {
    if field.integer && n.is_finite() && n.abs() < 9e15 {
        json!(n.round() as i64)
    } else {
        json!(n)
    }
}

/// The key as the plugin should see it now: with the settings as edited so
/// far this frame, not as they were when the frame began.
/// What a value of the plugin's own settings reads as next to a key's field;
/// none for a kind with nothing short or fit to show.
fn plain_text(field: &Field, value: Option<&Value>) -> Option<String> {
    let text = match (field.kind, value) {
        (FieldKind::Secret | FieldKind::Hotkey | FieldKind::Color, _) => return None,
        (FieldKind::Checkbox, value) => {
            let on = value.and_then(Value::as_bool).unwrap_or(false);
            if on { "On" } else { "Off" }.to_owned()
        }
        (_, Some(Value::Number(n))) => n.to_string(),
        (_, Some(Value::String(s))) if !s.is_empty() => {
            let option = field.options.iter().find(|o| o.value == *s);
            option.map_or(s.as_str(), Choice::text).to_owned()
        }
        _ => "Not set".to_owned(),
    };
    Some(shorten(&text))
}

/// One short line of a text of any length.
fn shorten(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    if line.chars().count() <= MAX_SHARED_CHARS {
        return line.to_owned();
    }
    let start: String = line.chars().take(MAX_SHARED_CHARS - 1).collect();
    format!("{}…", start.trim_end())
}

fn current_instance(place: &Place<'_>, settings: &Value) -> Option<Instance> {
    place.instance.map(|i| Instance {
        settings: settings.clone(),
        ..i.clone()
    })
}

fn warning(ui: &mut Ui, why: &str) {
    ui.horizontal_top(|ui| {
        ui.label(RichText::new(icon::WARNING).color(WARNING));
        ui.add(egui::Label::new(RichText::new(why).color(WARNING)).wrap());
    });
}

fn set(settings: &mut Value, key: &str, value: Value) {
    if let Some(map) = settings.as_object_mut() {
        map.insert(key.to_owned(), value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLUGIN: &str = "com.example.obs";

    fn form() -> Form {
        serde_json::from_value(json!({"fields": [
            {"kind": "text", "key": "name", "label": "Name", "max_length": 3, "required": true},
            {"kind": "number", "key": "step", "label": "Step", "integer": true}
        ]}))
        .unwrap()
    }

    #[test]
    fn typed_text_is_saved_only_when_it_passes() {
        let form = form();
        let field = form.field("name").unwrap();
        let mut state = FormState::default();
        let mut settings = json!({"name": "ok"});
        state.typed(field, &mut settings, "toolong".into());
        assert_eq!(settings, json!({"name": "ok"}));
        assert_eq!(state.edits["name"], "toolong");
        assert_eq!(state.errors["name"], "Use at most 3 characters.");
        state.typed(field, &mut settings, String::new());
        assert_eq!(settings["name"], "ok");
        assert_eq!(state.errors["name"], "This field is required.");
        state.typed(field, &mut settings, "abc".into());
        assert_eq!(settings["name"], "abc");
        assert!(state.edits.is_empty() && state.errors.is_empty());
    }

    #[test]
    fn shared_values_read_short_and_never_show_a_secret() {
        let field = |v: Value| serde_json::from_value::<Field>(v).unwrap();
        let text = |f: &Field, v: Value| plain_text(f, Some(&v));
        let units = field(json!({"kind": "choice", "key": "u",
            "options": [{"value": "c", "label": "Celsius"}]}));
        assert_eq!(text(&units, json!("c")).as_deref(), Some("Celsius"));
        let address = field(json!({"kind": "text", "key": "a"}));
        assert_eq!(plain_text(&address, None).as_deref(), Some("Not set"));
        let long = text(&address, json!("ж".repeat(200))).unwrap();
        assert_eq!(long.chars().count(), MAX_SHARED_CHARS);
        assert_eq!(text(&address, json!("a\nb")).as_deref(), Some("a"));
        let sound = field(json!({"kind": "checkbox", "key": "s"}));
        assert_eq!(text(&sound, json!(true)).as_deref(), Some("On"));
        let password = field(json!({"kind": "secret", "key": "p"}));
        assert_eq!(text(&password, json!("hunter2")), None);
    }

    #[test]
    fn numbers_keep_whole_numbers_whole() {
        let form = form();
        let step = form.field("step").unwrap();
        assert_eq!(number(step, 3.0), json!(3));
        assert_eq!(number(step, 2.6), json!(3));
        let name = form.field("name").unwrap();
        assert_eq!(number(name, 2.5), json!(2.5));
    }

    #[test]
    fn choices_load_answer_fail_and_time_out() {
        let mut state = FormState::default();
        let mut answers = Answers::default();
        let start = Instant::now();
        let loading = |request| Options::Loading {
            request,
            since: start,
        };
        for request in [1, 2, 3] {
            assert!(answers.register(request, PLUGIN, "", start));
        }
        state.options.insert("a".into(), loading(1));
        state.options.insert("b".into(), loading(2));
        state.options.insert("c".into(), loading(3));
        answers.answer(PLUGIN, 1, Ok(vec![Choice::new("x", "X")]));
        answers.answer(PLUGIN, 2, Err("OBS is not running".into()));
        // An answer for a request nobody waits for is ignored.
        answers.answer(PLUGIN, 99, Ok(Vec::new()));
        assert!(!answers.map.contains_key(&99));
        for key in ["a", "b", "c"] {
            state.poll(key, &mut answers, start + Duration::from_secs(1));
        }
        assert_eq!(
            state.options["a"],
            Options::Ready(vec![Choice::new("x", "X")])
        );
        assert_eq!(
            state.options["b"],
            Options::Failed("OBS is not running".into())
        );
        assert_eq!(state.options["c"], loading(3));
        state.poll("c", &mut answers, start + CHOICES_TIMEOUT);
        assert!(matches!(&state.options["c"], Options::Failed(why) if why.contains("in time")));
        // A late answer changes nothing.
        answers.answer(PLUGIN, 3, Ok(Vec::new()));
        state.poll("c", &mut answers, start + CHOICES_TIMEOUT * 2);
        assert!(matches!(state.options["c"], Options::Failed(_)));
    }

    #[test]
    fn asking_a_plugin_that_is_not_running_fails_at_once() {
        let state = std::sync::Arc::new(std::sync::Mutex::new(crate::runtime::State::new(
            Vec::new(),
            deckly_core::Settings::default(),
        )));
        let place = Place {
            plugin: "com.example.x",
            host: None,
            instance: None,
            state: &state,
        };
        let mut form = FormState::default();
        form.ask("scene", &place, &json!({}));
        assert!(
            matches!(&form.options["scene"], Options::Failed(why) if why.contains("not running"))
        );
    }

    #[test]
    fn a_notice_stays_until_its_reason_is_gone_and_then_the_lists_load_anew() {
        let state = std::sync::Arc::new(std::sync::Mutex::new(crate::runtime::State::new(
            Vec::new(),
            deckly_core::Settings::default(),
        )));
        let place = Place {
            plugin: PLUGIN,
            host: None,
            instance: None,
            state: &state,
        };
        let mut form = FormState::default();
        let start = Instant::now();
        let at = |form: &mut FormState, answer: Option<Options>, after: u64| {
            if let Some(answer) = answer {
                form.options.insert("notice:link".into(), answer);
            }
            let now = start + Duration::from_millis(after);
            form.notice("link", &place, &json!({}), now)
        };
        // Without the plugin the question itself fails.
        let why = at(&mut form, None, 0).unwrap();
        assert!(why.contains("not running"), "{why}");
        let closed = Options::Failed("OBS is closed".into());
        let shown = at(&mut form, Some(closed), 100);
        assert_eq!(shown.as_deref(), Some("OBS is closed"));
        // While it is asked again the line stays.
        let loading = Options::Loading {
            request: 0,
            since: start + Duration::from_secs(3),
        };
        let shown = at(&mut form, Some(loading), 3000);
        assert_eq!(shown.as_deref(), Some("OBS is closed"));

        form.options
            .insert("scene".into(), Options::Ready(Vec::new()));
        assert_eq!(at(&mut form, Some(Options::Ready(Vec::new())), 100), None);
        assert!(!form.options.contains_key("scene"));
        // With nothing to warn of the lists stay as they are.
        form.options
            .insert("scene".into(), Options::Ready(Vec::new()));
        assert_eq!(at(&mut form, None, 200), None);
        assert!(form.options.contains_key("scene"));
    }

    #[test]
    fn a_choice_makes_the_other_lists_load_again() {
        let mut form = FormState::default();
        for key in ["scene", "source", "song", "notice:link"] {
            let why = Options::Failed("Choose a scene first.".into());
            form.options.insert(key.into(), why);
        }
        // What a search field's value is called does not depend on it.
        form.named
            .insert("song".into(), ("x".into(), Instant::now()));
        form.chosen("scene");
        assert!(!form.options.contains_key("source"));
        assert_eq!(form.options.len(), 3);
    }

    #[test]
    fn answers_do_not_pile_up() {
        let mut answers = Answers::default();
        let start = Instant::now();
        for i in 0..(MAX_ANSWERS as u64 * 3) {
            answers.register(i, PLUGIN, "", start);
            answers.answer(PLUGIN, i, Ok(Vec::new()));
        }
        assert!(answers.map.len() <= MAX_ANSWERS);
        // Requests nobody waits for any more make room again.
        assert!(answers.register(1000, PLUGIN, "", start + CHOICES_TIMEOUT));
        assert_eq!(answers.map.len(), 1);
    }

    #[test]
    fn only_the_plugin_asked_answers_and_only_the_form_that_asked_takes_it() {
        let mut answers = Answers::default();
        let start = Instant::now();
        assert!(answers.register(7, PLUGIN, "page.1", start));
        // Another plugin guessing the request number is ignored.
        answers.answer(
            "com.example.other",
            7,
            Ok(vec![Choice::new("evil", "Evil")]),
        );
        assert_eq!(answers.take(7, "page.1"), None);
        answers.answer(PLUGIN, 7, Ok(vec![Choice::new("x", "X")]));
        // A form showing another key does not take it.
        assert_eq!(answers.take(7, "page.2"), None);
        // The first answer counts; a second one does not replace it.
        answers.answer(PLUGIN, 7, Ok(Vec::new()));
        assert_eq!(
            answers.take(7, "page.1"),
            Some(Ok(vec![Choice::new("x", "X")]))
        );
        assert_eq!(answers.take(7, "page.1"), None);
    }

    #[test]
    fn a_plugin_changing_one_field_keeps_input_in_the_others() {
        let mut state = FormState::default();
        let mut settings = json!({"name": "a", "step": 1});
        state.forget_overwritten(&settings);
        state.seen = Some(settings.clone());
        state.edits.insert("name".into(), "not valid yet".into());
        state.edits.insert("step".into(), "x".into());
        state.errors.insert("step".into(), "Enter a number.".into());
        // The plugin stores a new step; the name draft stays.
        settings["step"] = json!(5);
        state.forget_overwritten(&settings);
        assert_eq!(
            state.edits.get("name").map(String::as_str),
            Some("not valid yet")
        );
        assert!(!state.edits.contains_key("step") && !state.errors.contains_key("step"));
    }

    #[test]
    fn following_another_owner_starts_over() {
        let mut state = FormState::default();
        assert!(state.follow("page.1"));
        state.errors.insert("a".into(), "x".into());
        state.recording = Some("k".into());
        assert!(!state.follow("page.1"));
        assert!(state.recording());
        assert!(state.follow("page.2"));
        assert!(state.errors.is_empty() && !state.recording());
    }
}
