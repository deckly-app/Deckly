//! The search field: a text box that asks the plugin while the user types and
//! lists what it found under itself. It shows the saved value whenever it is
//! not being typed into, so what is on the screen is what is used: leaving
//! without picking a result changes nothing.

use super::{FIELD_MARGIN, FIELD_WIDTH, FormState, Options, Place, set};
use crate::theme::{TEXT_DIM, TEXT_FAINT, WARNING};
use deckly_plugin_host::proto::limits::MAX_QUERY_CHARS;
use deckly_plugin_host::proto::{Choice, Field};
use eframe::egui::{self, Key, Modifiers, RichText, Ui};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// How long after no answer the name of a saved value is asked for again.
pub(super) const ASK_AGAIN: Duration = Duration::from_secs(2);

/// How long the user must stop typing before the plugin is asked.
const PAUSE: Duration = Duration::from_millis(250);
const RESULTS_HEIGHT: f32 = 240.0;

/// What is being typed into a search field.
pub(super) struct Search {
    text: String,
    changed: Instant,
    /// The text the last request was for, and where its answer stands.
    asked: Option<(String, Options)>,
    /// The last results, shown until newer ones arrive.
    results: Vec<Choice>,
    /// The result that Enter picks.
    at: usize,
}

impl Search {
    fn new(now: Instant) -> Self {
        Self {
            text: String::new(),
            changed: now,
            asked: None,
            results: Vec::new(),
            at: 0,
        }
    }

    fn query(&self) -> &str {
        self.text.trim()
    }

    fn typed(&mut self, text: String, now: Instant) {
        self.text = text;
        self.changed = now;
        self.at = 0;
    }

    /// Whether enough is typed to search for.
    fn enough(&self, field: &Field) -> bool {
        let min = field.min_length.unwrap_or(1).max(1) as usize;
        self.query().chars().count() >= min
    }

    /// The answer to what is typed now, if it was asked for.
    fn answer(&self) -> Option<&Options> {
        let (query, options) = self.asked.as_ref()?;
        (query == self.query()).then_some(options)
    }

    /// How long until the plugin should be asked; none when it need not be.
    fn wait(&self, field: &Field, now: Instant) -> Option<Duration> {
        (self.enough(field) && self.answer().is_none())
            .then(|| PAUSE.saturating_sub(now.duration_since(self.changed)))
    }

    /// Notes what the plugin answered.
    fn settle(&mut self) {
        match self.answer() {
            Some(Options::Ready(found)) => self.results = found.clone(),
            Some(Options::Failed(_)) => self.results.clear(),
            _ => {}
        }
        self.at = self.at.min(self.results.len().saturating_sub(1));
    }

    /// What Enter picks: only from the results for what is typed now.
    fn best(&self) -> Option<&Choice> {
        matches!(self.answer(), Some(Options::Ready(_)))
            .then(|| self.results.get(self.at))
            .flatten()
    }

    /// The list under the field; the result the user clicked.
    fn list(&self, ui: &mut Ui, moved: bool) -> Option<Choice> {
        let line = |ui: &mut Ui, text: &str, color| {
            ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
        };
        match self.answer() {
            Some(Options::Failed(why)) => line(ui, why, WARNING),
            Some(Options::Ready(found)) if found.is_empty() => {
                line(ui, "Nothing found. Check the spelling.", TEXT_DIM);
            }
            _ if self.results.is_empty() => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    line(ui, "Searching…", TEXT_DIM);
                });
            }
            _ => {}
        }
        let mut picked = None;
        egui::ScrollArea::vertical()
            .max_height(RESULTS_HEIGHT)
            .show(ui, |ui| {
                ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                    for (i, choice) in self.results.iter().enumerate() {
                        let row = ui.selectable_label(i == self.at, choice.text());
                        if row.clicked() {
                            picked = Some(choice.clone());
                        }
                        if moved && i == self.at {
                            row.scroll_to_me(None);
                        }
                    }
                });
            });
        picked
    }
}

impl FormState {
    /// The label of a search field's saved value, asked from the plugin; the
    /// value itself when the plugin does not know it. A plugin that is just
    /// starting does not answer, so it is asked again. The answer is kept
    /// under `slot`: the field's key, or another name for a field of the
    /// plugin-wide form.
    pub(super) fn saved_label(
        &mut self,
        slot: &str,
        key: &str,
        selected: &str,
        place: &Place<'_>,
        settings: &Value,
        now: Instant,
    ) -> String {
        if selected.is_empty() {
            return String::new();
        }
        let failed = matches!(self.options.get(slot), Some(Options::Failed(_)));
        let asked = self.named.get(slot).is_some_and(|(value, at)| {
            value == selected && !(failed && now.duration_since(*at) >= ASK_AGAIN)
        });
        if !asked {
            self.named
                .insert(slot.to_owned(), (selected.to_owned(), now));
            let options = self.request(key, None, place, settings);
            self.options.insert(slot.to_owned(), options);
        }
        let mut shared = crate::runtime::lock(place.state);
        self.poll(slot, &mut shared.choices, now);
        match self.options.get(slot) {
            Some(Options::Loading { .. } | Options::Failed(_)) => "…".to_owned(),
            Some(Options::Ready(options)) => options
                .iter()
                .find(|o| o.value == selected)
                .map_or(selected, Choice::text)
                .to_owned(),
            _ => selected.to_owned(),
        }
    }

    pub(super) fn search(
        &mut self,
        ui: &mut Ui,
        field: &Field,
        settings: &mut Value,
        current: Option<&Value>,
        place: &Place<'_>,
    ) {
        let key = field.key.as_str();
        let now = Instant::now();
        let selected = current.and_then(Value::as_str).unwrap_or_default();
        let saved = self.saved_label(key, key, selected, place, settings, now);
        if matches!(self.options.get(key), Some(Options::Failed(_))) {
            ui.ctx().request_repaint_after(ASK_AGAIN);
        }
        let mut search = self.searches.remove(key);

        // The list's keys, before the text box takes them.
        let (mut moved, mut enter) = (false, false);
        if let Some(search) = &mut search {
            ui.input_mut(|input| {
                let last = search.results.len().saturating_sub(1);
                if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    search.at = (search.at + 1).min(last);
                    moved = true;
                }
                if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    search.at = search.at.saturating_sub(1);
                    moved = true;
                }
                enter = input.consume_key(Modifiers::NONE, Key::Enter);
            });
        }

        // While typing, the saved value stays readable as the hint.
        let hint = if saved.is_empty() {
            field.placeholder.as_str()
        } else {
            saved.as_str()
        };
        let mut text = search.as_ref().map_or(saved.clone(), |s| s.text.clone());
        let max = field.max_length.map_or(MAX_QUERY_CHARS, |m| m as usize);
        let id = ui.make_persistent_id(("plugin-form-search", &self.owner, key));
        let edit = egui::TextEdit::singleline(&mut text)
            .id(id)
            .hint_text(RichText::new(hint).color(TEXT_FAINT))
            .margin(FIELD_MARGIN)
            .desired_width(FIELD_WIDTH);
        let edit = if search.is_some() {
            edit.char_limit(max.min(MAX_QUERY_CHARS))
        } else {
            edit
        };
        let box_ = ui.add(edit);
        let Some(mut search) = search.or_else(|| box_.has_focus().then(|| Search::new(now))) else {
            return;
        };
        if box_.changed() {
            search.typed(text, now);
        }

        if let Some(wait) = search.wait(field, now) {
            if wait.is_zero() {
                let query = search.query().to_owned();
                let answer = self.request(key, Some(&query), place, settings);
                search.asked = Some((query, answer));
            } else {
                ui.ctx().request_repaint_after(wait);
            }
        }
        if let Some((_, options)) = &mut search.asked {
            let mut shared = crate::runtime::lock(place.state);
            options.poll(&self.owner, &mut shared.choices, now);
            if matches!(options, Options::Loading { .. }) {
                ui.ctx().request_repaint_after(Duration::from_millis(50));
            }
        }
        search.settle();

        let mut picked = enter.then(|| search.best().cloned()).flatten();
        let mut on_list = false;
        if search.enough(field) {
            let list = egui::Popup::from_response(&box_)
                .id(id.with("results"))
                .open(true)
                .close_behavior(egui::PopupCloseBehavior::IgnoreClicks)
                .width(box_.rect.width())
                .gap(4.0)
                .show(|ui| {
                    ui.set_width(box_.rect.width());
                    search.list(ui, moved)
                });
            if let Some(list) = list {
                picked = picked.or(list.inner);
                on_list = ui
                    .ctx()
                    .pointer_latest_pos()
                    .is_some_and(|p| list.response.rect.contains(p));
            }
        }
        if let Some(choice) = picked {
            set(settings, key, json!(choice.value));
            self.named
                .insert(key.to_owned(), (choice.value.clone(), now));
            self.options
                .insert(key.to_owned(), Options::Ready(vec![choice]));
            self.errors.remove(key);
            box_.surrender_focus();
            ui.ctx().request_repaint();
            return;
        }
        if !box_.has_focus() {
            // Pressing the list, or its scroll bar, takes the focus away.
            if !(on_list && ui.input(|i| i.pointer.any_down() || i.pointer.any_released())) {
                ui.ctx().request_repaint();
                return;
            }
            box_.request_focus();
        }
        self.searches.insert(key.to_owned(), search);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deckly_plugin_host::proto::Form;

    fn form() -> Form {
        serde_json::from_value(json!({"fields": [
            {"kind": "search", "key": "city", "label": "City", "min_length": 2},
        ]}))
        .unwrap()
    }

    #[test]
    fn asks_after_a_pause_and_only_once_for_the_same_text() {
        let form = form();
        let field = form.field("city").unwrap();
        let start = Instant::now();
        let mut search = Search::new(start);
        search.typed(" v ".into(), start);
        assert_eq!(search.wait(field, start + PAUSE), None);
        search.typed("vi ".into(), start);
        assert_eq!(search.wait(field, start), Some(PAUSE));
        assert_eq!(search.wait(field, start + PAUSE), Some(Duration::ZERO));
        let vilnius = Choice::new("1", "Vilnius");
        search.asked = Some(("vi".into(), Options::Ready(vec![vilnius.clone()])));
        search.settle();
        assert_eq!(search.wait(field, start + PAUSE), None);
        assert_eq!(search.best(), Some(&vilnius));
        // Typing on keeps the list but Enter waits for the newer answer.
        search.typed("vie".into(), start);
        search.settle();
        assert_eq!(search.results, [vilnius]);
        assert_eq!(search.best(), None);
        search.asked = Some(("vie".into(), Options::Failed("Offline".into())));
        search.settle();
        assert!(search.results.is_empty());
    }

    /// Plays the field in a window: focus, typing, keys and leaving.
    #[test]
    fn enter_picks_a_result_and_leaving_keeps_the_saved_value() {
        let ctx = egui::Context::default();
        let shared = std::sync::Arc::new(std::sync::Mutex::new(crate::runtime::State::new(
            Vec::new(),
            deckly_core::Settings::default(),
        )));
        let key = deckly_plugin_host::Instance {
            action: "com.example.weather.now".into(),
            context: "p.0".into(),
            device: String::new(),
            settings: json!({}),
            column: 0,
            row: 0,
            state: None,
            in_multi_action: false,
            desired_state: None,
        };
        let place = Place {
            plugin: "com.example.weather",
            host: None,
            instance: Some(&key),
            state: &shared,
        };
        let form = form();
        let mut state = FormState::default();
        let mut settings = json!({"city": "old"});
        // Runs a frame and says where the texts in it are.
        let frame = |state: &mut FormState, settings: &mut Value, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                events,
                focused: true,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 500.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                state.show(ui, &form, settings, &place);
            });
            output.textures_delta.clear();
            let texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => {
                    let middle = text.galley.rect.center().to_vec2();
                    Some((text.galley.text().to_owned(), text.pos + middle))
                }
                _ => None,
            });
            texts.collect::<Vec<_>>()
        };
        let press = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let click = |state: &mut FormState, settings: &mut Value, at: egui::Pos2| {
            frame(state, settings, vec![egui::Event::PointerMoved(at)]);
            for pressed in [true, false] {
                let button = egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                frame(state, settings, vec![button]);
                frame(state, settings, vec![]);
            }
        };
        let find = |texts: &[(String, egui::Pos2)], text: &str| {
            let found = texts.iter().find(|(t, _)| t == text);
            found.unwrap_or_else(|| panic!("{text} in {texts:?}")).1
        };
        // Clicks the box, which shows `saved`, types and plays the answer.
        let search = |state: &mut FormState, settings: &mut Value, saved: &str| {
            let texts = frame(state, settings, vec![]);
            click(state, settings, find(&texts, saved));
            frame(state, settings, vec![egui::Event::Text("vil".into())]);
            let search = state.searches.get_mut("city").unwrap();
            assert_eq!(search.text, "vil");
            let found = vec![Choice::new("1", "Vilnius"), Choice::new("2", "Villa")];
            search.asked = Some(("vil".into(), Options::Ready(found)));
            frame(state, settings, vec![]);
            frame(state, settings, vec![])
        };
        let (state, settings) = (&mut state, &mut settings);
        frame(state, settings, vec![]);
        // Without an answer the name stays open, and is asked for again.
        assert!(matches!(state.options["city"], Options::Failed(_)));
        let first = Instant::now() - ASK_AGAIN;
        state.named.insert("city".into(), ("old".into(), first));
        frame(state, settings, vec![]);
        assert!(state.named["city"].1 > first);
        search(state, settings, "…");
        frame(state, settings, vec![press(Key::Escape)]);
        assert!(state.searches.is_empty());
        search(state, settings, "…");
        click(state, settings, egui::pos2(590.0, 490.0));
        assert!(state.searches.is_empty());
        assert_eq!(settings, &json!({"city": "old"}));

        search(state, settings, "…");
        frame(state, settings, vec![press(Key::ArrowDown)]);
        frame(state, settings, vec![press(Key::Enter)]);
        assert_eq!(settings, &json!({"city": "2"}));
        assert!(state.searches.is_empty());

        // The picked label shows without asking the plugin for it.
        let texts = search(state, settings, "Villa");
        click(state, settings, find(&texts, "Vilnius"));
        assert_eq!(settings, &json!({"city": "1"}));
        assert!(state.searches.is_empty());
    }
}
