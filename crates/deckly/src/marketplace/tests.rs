//! The window's states, drawn without a screen.

mod changes;
mod links;

use super::source::tests::TestHost;
use super::*;
use eframe::egui::{Event, Key, Modifiers, RawInput, Rect, Shape, pos2, vec2};

struct Screen {
    ctx: egui::Context,
    window: Window,
    size: egui::Vec2,
    time: f64,
    /// What was copied last.
    copied: Option<String>,
}

impl Screen {
    fn new(source: Option<Source>) -> Self {
        let state = crate::runtime::State::new(vec![], deckly_core::Settings::default());
        let state: Shared = Arc::new(std::sync::Mutex::new(state));
        let updates = Updates::new(source.clone(), state.clone(), Arc::new(|| {}));
        Self::with(source, Manager::new(None, state, updates, Arc::new(|| {})))
    }

    fn with(source: Option<Source>, manager: Manager) -> Self {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let window = Window::new(&ctx, source, manager);
        Self {
            ctx,
            window,
            size: SIZE.into(),
            time: 0.0,
            copied: None,
        }
    }

    /// Takes what has arrived, draws one frame and returns its texts.
    fn frame(&mut self, events: Vec<Event>) -> String {
        self.window.poll();
        self.draw(events)
    }

    /// Draws one frame and returns every text on it.
    fn draw(&mut self, events: Vec<Event>) -> String {
        let mut texts = String::new();
        for shape in self.shapes(events) {
            collect(&shape, &mut texts);
        }
        texts
    }

    fn shapes(&mut self, events: Vec<Event>) -> Vec<Shape> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), self.size)),
            events,
            time: Some(self.time),
            ..Default::default()
        };
        self.time += 0.05;
        let window = &mut self.window;
        let mut output = self.ctx.run_ui(input, |ui| window.contents(ui));
        output.textures_delta.clear();
        for command in &output.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                self.copied = Some(text.clone());
            }
        }
        output.shapes.into_iter().map(|s| s.shape).collect()
    }

    /// Draws until nothing loads any more.
    fn settle(&mut self) -> String {
        for _ in 0..2000 {
            let texts = self.frame(Vec::new());
            let window = &self.window;
            let loading = window.updates.is_some()
                || !window.waiting_icons.is_empty()
                || window.removal.as_ref().is_some_and(Removal::asked)
                || matches!(window.details, Some((_, Slot::Waiting)))
                || window.pictures.values().any(|p| matches!(p, Slot::Waiting));
            if !loading {
                // Once more, with what the last one asked for.
                return self.frame(Vec::new()) + &texts;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("still loading");
    }

    fn open(&mut self, id: &str) -> String {
        let plugin = self.window.index.as_ref().unwrap().get(id).unwrap().clone();
        self.window.select(Some(plugin));
        self.settle()
    }

    fn search(&mut self, query: &str) -> String {
        self.window.query = query.into();
        self.window.found = None;
        self.frame(Vec::new());
        self.frame(Vec::new())
    }
}

fn collect(shape: &Shape, texts: &mut String) {
    match shape {
        Shape::Text(t) => {
            texts.push_str(t.galley.text());
            texts.push('\n');
        }
        Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, texts)),
        _ => {}
    }
}

/// Whether there is an Install button.
fn offers_install(texts: &str) -> bool {
    texts.lines().any(|line| line.ends_with("  Install"))
}

#[track_caller]
fn assert_has(texts: &str, wanted: &[&str]) {
    for wanted in wanted {
        assert!(texts.contains(wanted), "no {wanted:?} in:\n{texts}");
    }
}

#[test]
fn without_a_marketplace_the_window_says_so_and_offers_nothing() {
    let mut screen = Screen::new(None);
    let texts = screen.settle();
    assert_eq!(screen.window.phase(), Phase::NotYet);
    assert_has(&texts, &["The Marketplace is not available yet"]);
    for word in ["Sample", "Try again", "Test catalog"] {
        assert!(!texts.contains(word), "{word}");
    }
    assert!(!offers_install(&texts));
    // What is installed can be managed all the same.
    screen.window.view = View::Installed;
    assert_has(&screen.frame(Vec::new()), &["No plugins installed"]);
}

#[test]
fn a_thousand_plugins_are_browsed_searched_and_filtered_offline() {
    let host = TestHost::new(1000);
    host.load().1.unwrap();
    host.set_offline();
    let mut screen = Screen::new(Some(host.source()));
    let texts = screen.settle();
    assert_eq!(screen.window.phase(), Phase::Browse);
    assert_has(
        &texts,
        &[
            "can't be reached",
            "saved on this computer",
            "All plugins",
            "Categories",
        ],
    );
    // Only the cards near the visible part ask for their icons.
    assert!(screen.window.icons.len() < 40);

    let texts = screen.search("number-777");
    assert_has(
        &texts,
        &["Results for \"number-777\"", "1 plugin", "Sample Lamp 777"],
    );
    assert!(!texts.contains("Sample Dice"));

    // An action is found too, and the card says so.
    assert_has(&screen.search("coin"), &["Has the action Flip a Coin"]);

    assert_has(&screen.search("zzz"), &["No plugins found", "Clear search"]);
    screen.search("");
    screen.window.show_category(Some("games".into()));
    let texts = screen.settle();
    assert_has(&texts, &["Sample Counter 103", "200 plugins"]);
    assert!(!texts.contains("Sample Captions"));
}

/// The frame that takes the typed text may be the last one for a while.
#[test]
fn typing_shows_its_results_in_the_same_frame() {
    let host = TestHost::new(12);
    let mut screen = Screen::new(Some(host.source()));
    screen.settle();
    screen.window.focus_search = true;
    screen.frame(Vec::new());
    let texts = screen.frame(vec![Event::Text("dice".into())]);
    assert_has(&texts, &["Results for \"dice\"", "1 plugin", "Sample Dice"]);
    assert!(!texts.contains("Sample Captions"));
}

#[test]
fn a_page_shows_everything_to_decide_with() {
    let host = TestHost::new(12);
    let mut screen = Screen::new(Some(host.source()));
    screen.size = vec2(1180.0, 3000.0);
    screen.settle();
    // Not a saved catalog, so no notice.
    assert_eq!(screen.window.notice(SystemTime::now()), None);
    let texts = screen.open("com.example.translate");
    assert_has(
        &texts,
        &[
            "Sample Translator",
            "by Sample Arcade, version 0.0.1",
            "sample-arcade",
            "Community",
            "Example Translate, from 5 euros a month",
            "It can use or need the paid services above",
            "Clipboard",
            "Reads the text to translate when you press the key.",
            "Deckly does not enforce it",
            "Translate Clipboard",
            "https://github.com/deckly-fixtures/com-example-translate",
            "db4dd16541df373c1cacab2a39e626d7d34b9358",
            "https://github.com/deckly-fixtures/support/issues",
            "Report a problem",
            "https://github.com/deckly-app/marketplace/issues/new/choose",
            "in private",
            "What's new in 0.0.1",
            "Works on this computer",
        ],
    );
    let texts = screen.open("com.example.dice");
    assert_has(
        &texts,
        &["Free", "Nothing declared", "Screenshots", "3 actions"],
    );
    let pictures = &screen.window.pictures;
    assert_eq!(pictures.len(), 1);
    assert!(pictures.values().all(|p| matches!(p, Slot::Ready(_))));
    // Escape goes back to the list.
    let escape = Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    screen.frame(vec![escape]);
    assert!(screen.window.selected.is_none());
    assert!(screen.window.pictures.is_empty());
}

#[test]
fn an_incompatible_plugin_is_hidden_then_explained_and_never_offered() {
    let host = TestHost::new(12);
    let mut screen = Screen::new(Some(host.source()));
    screen.size = vec2(1180.0, 3000.0);
    assert!(!screen.settle().contains("Sample From the Future"));
    let texts = screen.search("from the future");
    assert_has(
        &texts,
        &["does not work on this computer", "Show them anyway"],
    );
    screen.window.unavailable = true;
    let texts = screen.search("from the future");
    assert_has(&texts, &["Sample From the Future", "Not available"]);
    let texts = screen.open("com.example.future");
    assert_has(
        &texts,
        &[
            "Not available on this computer.",
            "It needs Deckly 0.0.99 or newer",
        ],
    );
    for word in ["Works on this computer", "Download"] {
        assert!(!texts.contains(word), "{word}");
    }
    assert!(!offers_install(&texts));
}

#[test]
fn details_that_were_never_loaded_say_why_when_offline() {
    let host = TestHost::new(12);
    host.load().1.unwrap();
    let served = host.served.lock().unwrap().take();
    let mut screen = Screen::new(Some(host.source()));
    screen.settle();
    let texts = screen.open("com.example.sky");
    // The catalog itself still has these.
    assert_has(
        &texts,
        &[
            "not saved on this computer",
            "Try again",
            "Storm Radar",
            "Example Sky Labs",
        ],
    );
    // Missing details never look like "nothing declared" or "free".
    for word in ["Nothing declared", "Free", "Costs"] {
        assert!(!texts.contains(word), "{word}");
    }
    // Back online, trying again loads them.
    *host.served.lock().unwrap() = served;
    let ctx = screen.ctx.clone();
    screen.window.reload(&ctx);
    screen.size.y = 3000.0;
    assert_has(&screen.settle(), &["Loads the made-up conditions.", "Free"]);
    assert_eq!(screen.window.notice(SystemTime::now()), None);
}

#[test]
fn a_first_start_without_a_network_can_be_tried_again() {
    let host = TestHost::new(12);
    let served = host.served.lock().unwrap().take();
    let mut screen = Screen::new(Some(host.source()));
    assert_eq!(screen.window.phase(), Phase::Loading);
    // Not `frame`: the answer may be here already.
    assert_has(&screen.draw(Vec::new()), &["Loading the catalog"]);
    assert_has(&screen.settle(), &["can't be reached", "Try again"]);
    assert!(matches!(
        screen.window.phase(),
        Phase::Failed(Problem::Offline(_))
    ));
    *host.served.lock().unwrap() = served;
    let ctx = screen.ctx.clone();
    screen.window.reload(&ctx);
    assert_has(&screen.settle(), &["All plugins"]);
}

#[test]
fn a_refused_answer_is_not_called_offline() {
    let host = TestHost::new(3);
    host.edit(|files| {
        files.insert("trust/timestamp.json".into(), b"{}".to_vec());
    });
    let mut screen = Screen::new(Some(host.source()));
    assert_has(&screen.settle(), &["could not be verified"]);
    assert!(matches!(
        screen.window.phase(),
        Phase::Failed(Problem::Refused(_))
    ));
}

#[test]
fn an_empty_catalog_is_not_an_error() {
    let host = TestHost::new(0);
    let mut screen = Screen::new(Some(host.source()));
    assert_has(&screen.settle(), &["No plugins yet"]);
    assert_eq!(screen.window.phase(), Phase::Empty);
}

#[test]
fn an_old_catalog_that_cannot_be_refreshed_says_it_is_old() {
    let host = TestHost::new(3);
    host.load().1.unwrap();
    host.set_offline();
    let mut screen = Screen::new(Some(host.source()));
    screen.settle();
    let now = SystemTime::now();
    assert!(!screen.window.notice(now).unwrap().contains("It is old"));
    let later = now + OLD + Duration::from_secs(60 * 60);
    assert!(screen.window.notice(later).unwrap().contains("It is old"));
}

#[test]
fn a_plugin_that_leaves_the_catalog_closes_its_page() {
    let host = TestHost::new(12);
    let mut screen = Screen::new(Some(host.source()));
    screen.settle();
    screen.open("com.example.dice");
    let smaller = TestHost::new(1);
    let Ok(Some(loaded)) = smaller.load().1 else {
        panic!("a new catalog");
    };
    screen.window.category = Some("games".into());
    screen.window.update(Update::Checked(Ok(Some(loaded))));
    assert!(screen.window.selected.is_none());
    assert_eq!(screen.window.category, None);
}

/// Every plugin's page and the list, at the smallest size and scaled up.
#[test]
fn long_texts_and_small_windows_draw() {
    let host = TestHost::new(12);
    for scale in [1.0, 2.0] {
        let mut screen = Screen::new(Some(host.source()));
        screen.ctx.set_pixels_per_point(scale);
        screen.size = MIN_SIZE.into();
        screen.window.unavailable = true;
        screen.settle();
        let ids: Vec<String> = host
            .fixture
            .catalog
            .listings
            .iter()
            .map(|l| l.id.clone())
            .collect();
        for id in ids {
            assert_has(&screen.open(&id), &["Back to Discover"]);
        }
    }
}

#[test]
fn icons_are_dropped_when_there_are_many() {
    let host = TestHost::new(1);
    let mut screen = Screen::new(Some(host.source()));
    screen.settle();
    let window = &mut screen.window;
    let icon = window
        .index
        .as_ref()
        .unwrap()
        .get("com.example.sky")
        .unwrap()
        .icon
        .clone();
    for n in 0..1000u64 {
        let other = deckly_catalog::Image {
            sha256: format!("{n:064}"),
            ..icon.clone()
        };
        window.icon(n * 10, &other);
        window.waiting_icons.clear();
        assert!(window.icons.len() <= MAX_ICONS);
    }
}

#[test]
fn dates_are_read_from_the_clock() {
    let day = |days: u64| date(UNIX_EPOCH + Duration::from_secs(days * 24 * 60 * 60 + 5));
    assert_eq!(day(0), "1 January 1970");
    assert_eq!(day(58), "28 February 1970");
    assert_eq!(day(59), "1 March 1970");
    assert_eq!(day(11_016), "29 February 2000");
    assert_eq!(day(20_811), "24 December 2026");
    assert_eq!(day(47_540), "28 February 2100");
    assert_eq!(day(47_541), "1 March 2100");
    assert_eq!(day(146_097), "1 January 2370");
    assert_eq!(date(UNIX_EPOCH - Duration::from_secs(1)), "1 January 1970");
}

#[test]
fn the_window_keeps_one_size_until_it_has_appeared() {
    let mut screen = Screen::new(None);
    assert!(screen.window.opening());
    let ctx = screen.ctx.clone();
    screen.window.appear(&ctx);
    assert!(screen.window.opening());
    let from = screen.window.flexible;
    // Later frames do not put it off.
    screen.window.appear(&ctx);
    assert_eq!(screen.window.flexible, from);
    screen.window.flexible = Some(std::time::Instant::now());
    assert!(!screen.window.opening());
}
