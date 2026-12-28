//! Installs and other changes, through the window and Deckly's own plugin
//! host, with plugins that do nothing but leave a line in `started.txt`.

use super::super::fixtures::Serve;
use super::super::manage::{Also, Step};
use super::*;
use crate::runtime::{self, State};
use crate::{plugins, secrets};
use deckly_core::{KeyConfig, Profile, Settings};
use deckly_plugin_host::{AppInfo, Config, DevConfig, Origin, Status};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

/// By the Deckly project and by the community, both for this computer.
const DECKLY: &str = "com.deckly.sample-clock";
const COMMUNITY: &str = "com.example.translate";

/// The tests share plugin IDs, and with them Deckly's saved settings.
fn one_at_a_time() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Seconds that the Marketplace's clock is ahead.
static AHEAD: AtomicU64 = AtomicU64::new(0);

fn clock() -> SystemTime {
    SystemTime::now() + Duration::from_secs(AHEAD.load(Ordering::Relaxed))
}

struct Rig {
    screen: Screen,
    market: TestHost,
    host: Host,
    state: Shared,
    root: tempfile::TempDir,
    /// Of the catalog that is served.
    generation: u64,
    _one: MutexGuard<'static, ()>,
}

/// Deckly's own plugin host for this folder, with what handles its events.
fn start_host(root: &std::path::Path, state: &Shared, source: &Source) -> Host {
    let (tx, events) = std::sync::mpsc::channel();
    let config = Config {
        plugins_dir: root.join("plugins"),
        logs_dir: root.join("logs"),
        web_helper: None,
        node: None,
        wine: None,
        runtimes_dir: root.join("runtimes"),
        provenance_dir: root.join("installs"),
        guard: None,
        app: AppInfo {
            language: "en".into(),
            platform_version: String::new(),
            font: String::new(),
        },
        dev: Some(DevConfig {
            links: root.join("dev-plugins.json"),
            run_dir: root.join("dev"),
        }),
        revoked: Some({
            let source = source.clone();
            Box::new(move || source.revoked())
        }),
    };
    let host = Host::start(config, tx).unwrap();
    source.protect(&host);
    let (runtime, _) = std::sync::mpsc::channel();
    plugins::start(
        state.clone(),
        runtime,
        host.clone(),
        events,
        Arc::new(|| {}),
    );
    host
}

fn open_window(source: Source, host: &Host, state: &Shared) -> Screen {
    let updates = Updates::with_clock(Some(source.clone()), state.clone(), Arc::new(|| {}), clock);
    let manager = Manager::new(Some(host.clone()), state.clone(), updates, Arc::new(|| {}));
    let mut screen = Screen::with(Some(source), manager);
    screen.size = vec2(1180.0, 1400.0);
    screen.settle();
    screen
}

#[track_caller]
fn wait(what: &str, done: impl FnMut() -> bool) {
    wait_up_to(Duration::from_secs(20), what, done);
}

#[track_caller]
fn wait_up_to(longest: Duration, what: &str, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + longest;
    while !done() {
        assert!(Instant::now() < until, "waited for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

impl Rig {
    fn new() -> Self {
        Self::with(TestHost::new(12))
    }

    fn with(market: TestHost) -> Self {
        let one = one_at_a_time();
        AHEAD.store(0, Ordering::Relaxed);
        let root = tempfile::tempdir().unwrap();
        let mut profile = Profile::new("Test", deckly_core::DeviceKind::Mk2);
        let key = KeyConfig::new(format!("{COMMUNITY}.action0"), serde_json::json!({"a": 1}));
        profile.pages[0].keys.insert(3, key);
        let mut state = State::new(vec![], Settings::default());
        state.profiles.push(profile);
        let state: Shared = Arc::new(Mutex::new(state));
        let source = market.source_at(clock);
        let host = start_host(root.path(), &state, &source);
        let screen = open_window(source, &host, &state);
        Self {
            screen,
            market,
            host,
            state,
            root,
            generation: 1,
            _one: one,
        }
    }

    /// Deckly ends and starts again.
    fn restart(&mut self) {
        self.host.shutdown();
        let source = self.market.source_at(clock);
        self.host = start_host(self.root.path(), &self.state, &source);
        self.screen = open_window(source, &self.host, &self.state);
    }

    /// Serves the fixture's catalog as it is now. The window does not know.
    fn publish(&mut self) {
        self.generation += 1;
        let generation = self.generation;
        let fixture = &self.market.fixture;
        let files = fixture.publish(&self.market.authority, |edition| {
            edition.generation = generation;
            edition.revision = generation;
            edition.expires += Duration::from_secs(28 * 24 * 60 * 60);
        });
        for (path, bytes) in &fixture.packages {
            self.market.packages.put(path, Serve::File(bytes.clone()));
        }
        *self.market.served.lock().unwrap() = Some(files);
    }

    /// Presses the button or switch with this text, the one in front.
    #[track_caller]
    fn click(&mut self, label: &str) {
        for _ in 0..3 {
            self.screen.frame(Vec::new());
        }
        let shapes = self.screen.shapes(Vec::new());
        let mut found = None;
        for shape in &shapes {
            find(shape, label, &mut found);
        }
        let at = found.unwrap_or_else(|| panic!("no {label:?} to press"));
        self.press(at);
    }

    fn press(&mut self, at: egui::Pos2) {
        let button = |pressed| Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.screen.frame(vec![Event::PointerMoved(at)]);
        self.screen.frame(vec![button(true)]);
        self.screen.frame(vec![button(false)]);
        self.screen.frame(vec![Event::PointerGone]);
    }

    fn step(&self, id: &str) -> Option<Step> {
        self.screen.window.manager.task(id).map(|t| t.step)
    }

    /// Waits until nothing changes any more; why it failed, if it did.
    #[track_caller]
    fn finish(&self, id: &str) -> Option<String> {
        let manager = &self.screen.window.manager;
        wait("the task", || !manager.task(id).is_some_and(|t| t.runs()));
        match self.step(id) {
            Some(Step::Failed(why)) => Some(why),
            _ => None,
        }
    }

    #[track_caller]
    fn running(&self, id: &str) {
        wait("the plugin", || self.status(id) == Some(Status::Running));
        // And its actions are there to put on a key.
        wait("its actions", || {
            let s = runtime::lock(&self.state);
            let plugin = s.catalog.plugins.iter().find(|p| p.id == id);
            plugin.is_some_and(|p| !p.actions.is_empty() && p.status == Status::Running)
        });
    }

    fn status(&self, id: &str) -> Option<Status> {
        let plugins = self.host.plugins();
        plugins.into_iter().find(|p| p.id == id).map(|p| p.status)
    }

    fn starts(&self) -> usize {
        let log = std::fs::read_to_string(self.root.path().join("started.txt"));
        log.map_or(0, |text| text.lines().count())
    }

    /// Nothing was put in place, started, or left behind.
    #[track_caller]
    fn untouched(&self) {
        assert!(self.host.plugins().is_empty());
        assert_eq!(self.starts(), 0);
        let count = |dir: PathBuf| std::fs::read_dir(dir).map_or(0, |d| d.count());
        assert_eq!(count(self.root.path().join("plugins")), 0);
        assert_eq!(count(self.root.path().join("installs")), 0);
        self.no_downloads_left();
    }

    #[track_caller]
    fn no_downloads_left(&self) {
        let left = std::fs::read_dir(self.market.dir.path()).unwrap();
        for entry in left {
            let name = entry.unwrap().file_name();
            let known = ["trust", "files", "updates.json"];
            assert!(known.iter().any(|k| name == *k), "{name:?} is left");
        }
    }

    fn package(&self, id: &str) -> (String, Vec<u8>) {
        let mut all = self.market.fixture.packages.iter();
        let (path, bytes) = all.find(|(path, _)| path.contains(id)).unwrap();
        (path.clone(), bytes.clone())
    }

    fn serve(&self, id: &str, serve: impl FnOnce(Vec<u8>) -> Serve) {
        let (path, bytes) = self.package(id);
        self.market.packages.put(&path, serve(bytes));
    }

    /// Installs by hand what the Marketplace has under this ID.
    fn install_by_hand(&self, id: &str) {
        let file = self.root.path().join(format!("{id}.decklyPlugin"));
        std::fs::write(&file, self.package(id).1).unwrap();
        self.host.install(&file).unwrap();
        self.running(id);
    }

    fn install(&mut self, id: &str) {
        self.screen.open(id);
        self.click("  Install");
        if self.screen.window.consent.is_some() {
            self.click("  Install");
        }
        assert_eq!(self.finish(id), None);
        self.running(id);
    }

    fn origin(&self, id: &str) -> Option<Origin> {
        let copies = self.screen.window.manager.copies();
        copies.into_iter().find(|c| c.id == id)?.origin
    }

    fn key(&self) -> KeyConfig {
        runtime::lock(&self.state).profiles[0].pages[0].keys[&3].clone()
    }
}

fn find(shape: &Shape, label: &str, found: &mut Option<egui::Pos2>) {
    match shape {
        Shape::Text(t) if t.galley.text().ends_with(label) => {
            *found = Some(t.pos + t.galley.rect.center().to_vec2());
        }
        Shape::Vec(shapes) => shapes.iter().for_each(|s| find(s, label, found)),
        _ => {}
    }
}

#[test]
fn a_deckly_plugin_is_installed_with_one_click_and_works_at_once() {
    let mut rig = Rig::new();
    let texts = rig.screen.open(DECKLY);
    assert!(offers_install(&texts));
    rig.click("  Install");
    assert!(rig.screen.window.consent.is_none());
    assert_eq!(rig.finish(DECKLY), None);
    rig.running(DECKLY);
    assert_eq!(rig.starts(), 1);
    let publisher = rig.screen.window.selected.as_ref().unwrap();
    let publisher = publisher.publisher_id.clone();
    assert_eq!(rig.origin(DECKLY), Origin::marketplace(&publisher));
    rig.no_downloads_left();
    let texts = rig.screen.settle();
    assert_has(&texts, &["is installed", "Running", "Remove"]);
    assert!(!offers_install(&texts));
}

#[test]
fn a_community_plugin_is_installed_only_after_consent() {
    let mut rig = Rig::new();
    rig.screen.open(COMMUNITY);
    rig.click("  Install");
    assert!(rig.screen.window.consent.is_some());
    let texts = rig.screen.settle();
    assert_has(
        &texts,
        &[
            "Install a Community plugin?",
            "Sample Arcade",
            "sample-arcade",
            "all the rights of your user account",
            "What the review means",
            "does not promise that the plugin is safe",
        ],
    );
    let asked = |rig: &Rig| rig.screen.window.manager.all_tasks().len();
    rig.click("Cancel");
    assert!(rig.screen.window.consent.is_none());
    assert_eq!(asked(&rig), 0);

    // Escape and closing the window say no as well.
    rig.click("  Install");
    let escape = Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    rig.screen.frame(vec![escape]);
    rig.screen.frame(Vec::new());
    assert!(rig.screen.window.consent.is_none());
    assert!(rig.screen.window.selected.is_some());
    assert_eq!(asked(&rig), 0);
    std::thread::sleep(Duration::from_millis(200));
    rig.untouched();

    rig.install(COMMUNITY);
    assert_eq!(rig.starts(), 1);
}

#[test]
fn a_cancelled_download_leaves_nothing_and_can_be_repeated() {
    let mut rig = Rig::new();
    rig.serve(DECKLY, |bytes| Serve::Slow(bytes, 100_000));
    rig.screen.open(DECKLY);
    rig.click("  Install");
    let manager = rig.screen.window.manager.clone();
    let loading = || matches!(manager.task(DECKLY).unwrap().step, Step::Downloading(n) if n > 0);
    wait("a first part", loading);
    assert_has(&rig.screen.frame(Vec::new()), &["Downloading, ", "Cancel"]);

    // The window closes and opens again: it goes on and is shown.
    let source = rig.screen.window.source.clone();
    rig.screen = Screen::with(source, manager.clone());
    rig.screen.settle();
    assert_has(&rig.screen.open(DECKLY), &["Downloading, "]);
    rig.screen.window.view = View::Installed;
    rig.screen.window.select(None);
    assert_has(&rig.screen.frame(Vec::new()), &["Downloading, "]);
    rig.click("Cancel");
    assert_eq!(rig.finish(DECKLY), None);
    rig.untouched();

    rig.serve(DECKLY, Serve::File);
    rig.install(DECKLY);
}

#[test]
fn a_package_that_is_not_the_listed_one_is_never_started() {
    let mut rig = Rig::new();
    let mut try_with = |serve: fn(Vec<u8>) -> Serve, wanted: &str| {
        rig.serve(COMMUNITY, serve);
        let window = &rig.screen.window;
        if window.manager.task(COMMUNITY).is_none() {
            rig.screen.open(COMMUNITY);
            rig.click("  Install");
            rig.click("  Install");
        } else {
            // Agreed to already, and still the same release.
            rig.click("Try again");
            assert!(rig.screen.window.consent.is_none());
        }
        let why = rig.finish(COMMUNITY).unwrap();
        assert!(why.contains(wanted), "{why}");
        assert_has(&rig.screen.frame(Vec::new()), &[wanted, "Try again"]);
        rig.untouched();
    };
    let changed = |mut bytes: Vec<u8>| {
        bytes[100] ^= 1;
        Serve::File(bytes)
    };
    try_with(changed, "SHA-256");
    let longer = |mut bytes: Vec<u8>| {
        bytes.push(0);
        Serve::File(bytes)
    };
    try_with(longer, "larger");
    try_with(|bytes| Serve::File(bytes[..99].to_vec()), "smaller");
    try_with(|bytes| Serve::Broken(bytes[..99].to_vec()), "stopped");
    try_with(|_| Serve::Missing, "no longer where");
    rig.serve(COMMUNITY, Serve::File);
    rig.click("Try again");
    assert_eq!(rig.finish(COMMUNITY), None);
    rig.running(COMMUNITY);
}

#[test]
fn a_catalog_that_expires_during_the_download_stops_the_install() {
    let mut rig = Rig::new();
    rig.serve(DECKLY, |bytes| Serve::Slow(bytes, 400_000));
    rig.screen.open(DECKLY);
    rig.click("  Install");
    let manager = rig.screen.window.manager.clone();
    let loading = || matches!(manager.task(DECKLY).unwrap().step, Step::Downloading(n) if n > 0);
    wait("a first part", loading);
    AHEAD.store(10 * 365 * 24 * 60 * 60, Ordering::Relaxed);
    let why = rig.finish(DECKLY).unwrap();
    assert!(why.contains("catalog"), "{why}");
    rig.untouched();
}

#[test]
fn a_release_withdrawn_during_the_download_is_not_installed() {
    let mut rig = Rig::new();
    rig.serve(DECKLY, |bytes| Serve::Slow(bytes, 400_000));
    rig.screen.open(DECKLY);
    rig.click("  Install");
    let manager = rig.screen.window.manager.clone();
    let loading = || matches!(manager.task(DECKLY).unwrap().step, Step::Downloading(n) if n > 0);
    wait("a first part", loading);
    // Another refresh meanwhile finds a catalog without it.
    let mut smaller = rig.market.fixture.catalog.clone();
    smaller.listings.retain(|l| l.id != DECKLY);
    let bytes = serde_json::to_vec(&smaller).unwrap();
    let next = rig
        .market
        .fixture
        .publish(&rig.market.authority, |edition| {
            edition.generation += 1;
            edition.revision += 1;
            edition.catalog = bytes;
        });
    *rig.market.served.lock().unwrap() = Some(next);
    let ctx = rig.screen.ctx.clone();
    rig.screen.window.reload(&ctx);
    rig.screen.settle();
    let why = rig.finish(DECKLY).unwrap();
    assert!(why.contains("does not allow it"), "{why}");
    rig.untouched();
}

#[test]
fn a_saved_catalog_can_be_browsed_but_not_installed_from() {
    let market = TestHost::new(12);
    market.load().1.unwrap();
    market.set_offline();
    let mut rig = Rig::with(market);
    let texts = rig.screen.open(DECKLY);
    assert_has(
        &texts,
        &[
            "Nothing can be installed",
            "only from a catalog that it has",
        ],
    );
    rig.click("  Install");
    assert!(rig.screen.window.manager.all_tasks().is_empty());
    // Nor when something asks for it past the button.
    let window = &rig.screen.window;
    let plugin = window.selected.clone().unwrap();
    let source = window.source.clone().unwrap();
    window.manager.install(&source, &plugin);
    let why = rig.finish(DECKLY).unwrap();
    assert!(why.contains("can't be reached"), "{why}");
    rig.untouched();
}

#[test]
fn an_incompatible_release_is_neither_offered_nor_installed() {
    let mut rig = Rig::new();
    let id = "com.example.future";
    let texts = rig.screen.open(id);
    assert!(!offers_install(&texts));
    let window = &rig.screen.window;
    let plugin = window.selected.clone().unwrap();
    let source = window.source.clone().unwrap();
    window.manager.install(&source, &plugin);
    let why = rig.finish(id).unwrap();
    assert!(why.contains("does not allow it"), "{why}");
    rig.untouched();
}

#[test]
fn a_copy_from_elsewhere_is_never_replaced() {
    let mut rig = Rig::new();
    rig.install_by_hand(DECKLY);
    let starts = rig.starts();
    let texts = rig.screen.open(DECKLY);
    assert_has(&texts, &["added from a file or folder", "remove that one"]);
    assert!(!offers_install(&texts));
    let try_it = |rig: &Rig| {
        let window = &rig.screen.window;
        let plugin = window.selected.clone().unwrap();
        let source = window.source.clone().unwrap();
        window.manager.install(&source, &plugin);
        rig.finish(DECKLY).unwrap()
    };
    let why = try_it(&rig);
    assert!(why.contains("added from a file or folder"), "{why}");
    assert_eq!(rig.origin(DECKLY), Some(Origin::Manual));
    assert_eq!(rig.starts(), starts);

    // Neither is a development link.
    let project = rig.root.path().join("project");
    let installed = rig.root.path().join("plugins").join(DECKLY);
    crate::marketplace::fixtures::plugin::copy_dir(&installed, &project);
    rig.host.remove(DECKLY).unwrap();
    let links = serde_json::json!({"plugins": {DECKLY: project}});
    let file = rig.root.path().join("dev-plugins.json");
    std::fs::write(file, links.to_string()).unwrap();
    rig.host.rescan();
    rig.running(DECKLY);
    let texts = rig.screen.settle();
    assert_has(&texts, &["linked from a project folder for development"]);
    let why = try_it(&rig);
    assert!(why.contains("linked from a project folder"), "{why}");
    assert_eq!(rig.origin(DECKLY), Some(Origin::Development));
    // The list has no controls for it: the plugin tool manages it.
    rig.screen.window.manager.dismiss(DECKLY);
    rig.screen.window.select(None);
    rig.screen.window.view = View::Installed;
    let texts = rig.screen.settle();
    assert_has(&texts, &["Linked for development from"]);
    assert!(!texts.lines().any(|l| l.ends_with("Remove")), "{texts}");
}

#[test]
fn a_plugin_is_turned_off_and_on_without_a_restart() {
    let mut rig = Rig::new();
    rig.install(COMMUNITY);
    let key = rig.key();
    let toggle = |rig: &Rig, on| {
        let manager = &rig.screen.window.manager;
        let copy = manager.copies().into_iter().find(|c| c.id == COMMUNITY);
        manager.set_enabled(&copy.unwrap(), on);
        assert_eq!(rig.finish(COMMUNITY), None);
    };
    toggle(&rig, false);
    assert_eq!(rig.status(COMMUNITY), Some(Status::Disabled));
    rig.screen.window.select(None);
    rig.screen.window.view = View::Installed;
    let texts = rig.screen.settle();
    assert_has(
        &texts,
        &["Sample Translator", "Turned off", "by Sample Arcade"],
    );
    assert_eq!(rig.key(), key);
    assert_eq!(rig.starts(), 1);
    toggle(&rig, true);
    rig.running(COMMUNITY);
    assert_eq!(rig.starts(), 2);
    assert_eq!(rig.key(), key);
}

/// Saves something for the installed copy and for one from another place.
fn save(rig: &Rig) -> (Origin, Origin) {
    let own = rig.origin(COMMUNITY).unwrap();
    let other = Origin::marketplace("somebody-else").unwrap();
    for origin in [&other, &own] {
        let owner = secrets::Owner::new(COMMUNITY, Some(origin));
        secrets::allow(owner).unwrap();
        let settings = serde_json::json!({"from": origin.to_string()});
        plugins::store_global(owner, &settings).unwrap();
        secrets::vault().set(owner, "token", "hidden").unwrap();
    }
    (own, other)
}

fn saved(origin: &Origin) -> (bool, bool) {
    let owner = secrets::Owner::new(COMMUNITY, Some(origin));
    secrets::allow(owner).unwrap();
    let settings = plugins::load_global(owner) != serde_json::json!({});
    let secret = secrets::vault().get(owner, "token").unwrap().is_some();
    (settings, secret)
}

#[test]
fn removing_keeps_the_keys_and_deletes_only_what_was_chosen() {
    let mut rig = Rig::new();
    let key = rig.key();
    for (settings, credentials) in [(false, false), (true, false), (false, true), (true, true)] {
        rig.install(COMMUNITY);
        let (own, other) = save(&rig);
        rig.click("  Remove");
        let (also, keys) = rig.screen.window.removal.as_ref().unwrap().chosen();
        assert_eq!((also, keys), (Also::default(), 1));
        assert_has(
            &rig.screen.settle(),
            &["1 key uses it.", "for the next time"],
        );
        if settings {
            rig.click("Also delete its saved settings");
        }
        if credentials {
            rig.click("Also delete its saved credentials");
        }
        let (also, _) = rig.screen.window.removal.as_ref().unwrap().chosen();
        let chosen = Also {
            settings,
            credentials,
        };
        assert_eq!(also, chosen);
        rig.click("  Remove");
        assert_eq!(rig.finish(COMMUNITY), None);
        assert!(rig.host.plugins().is_empty());
        assert_eq!(saved(&own), (!settings, !credentials));
        assert_eq!(saved(&other), (true, true));
        // The key is as it was and can still be edited.
        assert_eq!(rig.key(), key);
        assert!(offers_install(&rig.screen.settle()));
    }
}

/// Uninstall in the main window's plugin list once removed a plugin without a
/// word and left what it saved behind.
#[test]
fn the_plugin_list_asks_the_same_question() {
    let mut rig = Rig::new();
    rig.install(COMMUNITY);
    let (own, other) = save(&rig);
    let ctx = egui::Context::default();
    crate::theme::apply(&ctx);
    let manager = rig.screen.window.manager.clone();
    assert!(Removal::ask(&ctx, &manager, "com.example.not-here").is_none());
    let mut removal = Removal::ask(&ctx, &manager, COMMUNITY).unwrap();
    wait("the secret store", || !{
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            removal.show(ui, &manager, true);
        });
        output.textures_delta.clear();
        removal.asked()
    });
    for label in ["Also delete its saved settings", "  Remove"] {
        let mut open = true;
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(900.0, 700.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                open = open && removal.show(ui, &manager, true);
            });
            output.textures_delta.clear();
            output.shapes
        };
        for _ in 0..3 {
            frame(Vec::new());
        }
        let mut found = None;
        for shape in &frame(Vec::new()) {
            find(&shape.shape, label, &mut found);
        }
        let at = found.unwrap_or_else(|| panic!("no {label:?} to press"));
        frame(vec![Event::PointerMoved(at)]);
        for pressed in [true, false] {
            frame(vec![Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
        assert_eq!(open, label != "  Remove");
    }
    assert_eq!(rig.finish(COMMUNITY), None);
    assert!(rig.host.plugins().is_empty());
    assert_eq!(saved(&own), (false, true));
    assert_eq!(saved(&other), (true, true));
    // No row says so there, so a notice does.
    let notice = runtime::lock(&rig.state).notice.clone().unwrap().0;
    assert!(
        notice.contains("was removed with what it saved"),
        "{notice}"
    );
}

#[test]
fn only_what_a_plugin_saved_is_asked_about() {
    const SETTINGS: &str = "Also delete its saved settings";
    const CREDENTIALS: &str = "Also delete its saved credentials";
    let mut rig = Rig::new();
    rig.install(COMMUNITY);
    let own = rig.origin(COMMUNITY).unwrap();
    let owner = secrets::Owner::new(COMMUNITY, Some(&own));
    let ask = |rig: &mut Rig| {
        rig.click("  Remove");
        let texts = rig.screen.settle();
        rig.click("Cancel");
        assert!(texts.contains("1 key uses it."), "{texts}");
        let title = texts.contains("for the next time");
        let shown = (texts.contains(SETTINGS), texts.contains(CREDENTIALS));
        assert_eq!(title, shown.0 || shown.1);
        shown
    };
    // The tests share what is saved for this ID.
    plugins::forget_global(COMMUNITY, &own).unwrap();
    secrets::forget(COMMUNITY, &own).unwrap();
    assert_eq!(ask(&mut rig), (false, false));
    secrets::allow(owner).unwrap();
    secrets::vault().set(owner, "token", "hidden").unwrap();
    assert_eq!(ask(&mut rig), (false, true));
    plugins::store_global(owner, &serde_json::json!({"a": 1})).unwrap();
    assert_eq!(ask(&mut rig), (true, true));
    secrets::forget(COMMUNITY, &own).unwrap();
    assert_eq!(ask(&mut rig), (true, false));
}

#[test]
fn not_answering_the_question_removes_nothing() {
    let mut rig = Rig::new();
    rig.install(COMMUNITY);
    rig.click("  Remove");
    rig.click("Cancel");
    assert!(rig.screen.window.removal.is_none());
    assert!(rig.screen.window.manager.all_tasks().is_empty());
    assert_eq!(rig.status(COMMUNITY), Some(Status::Running));
}

#[path = "missing.rs"]
mod missing;
#[path = "updating.rs"]
mod updating;

#[test]
fn a_problem_is_reported_in_the_browser() {
    let mut rig = Rig::new();
    rig.screen.open(COMMUNITY);
    rig.click("Report a problem");
    let address = "https://github.com/deckly-app/marketplace/issues/new/choose";
    assert_eq!(rig.screen.window.link.as_deref(), Some(address));
}
