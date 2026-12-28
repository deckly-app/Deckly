//! Updates of one plugin and the way back, through the window and Deckly's
//! own plugin host.

use super::super::super::fixtures::Next;
use super::super::super::review::Concern;
use super::*;
use deckly_catalog::Action;
use serde_json::{Value, json};

const TIMER: &str = "com.example.timer";

#[path = "revoked.rs"]
mod revoked;
#[path = "update_all.rs"]
mod update_all;

/// How the row of the updates counts one.
fn one_update() -> String {
    format!("{}  1", egui_phosphor::regular::ARROW_CIRCLE_UP)
}

const DAY: u64 = 24 * 60 * 60;

fn v(version: &str) -> semver::Version {
    version.parse().unwrap()
}

/// What a plugin that saves its plugin-wide settings does.
const SAVES: &str = "cat ready settings\ncat >/dev/null";

impl Rig {
    fn installed_page(&mut self) -> String {
        self.screen.window.select(None);
        self.screen.window.view = View::Installed;
        self.screen.settle()
    }

    fn updates_page(&mut self) -> String {
        self.screen.window.select(None);
        self.screen.window.view = View::Updates;
        self.screen.settle()
    }

    /// Publishes a newer release. The window finds it with "Check now".
    fn release(&mut self, id: &str, version: &str, edit: impl FnOnce(&mut Next)) {
        self.market.fixture.add_release(id, v(version), edit);
        self.publish();
    }

    fn check_now(&mut self) -> String {
        let ctx = self.screen.ctx.clone();
        self.screen.window.reload(&ctx);
        self.screen.settle()
    }

    /// A plugin with a newer release that the window shows.
    fn outdated(id: &str, edit: impl FnOnce(&mut Next)) -> Self {
        let mut rig = Self::new();
        rig.forget_saved(id);
        rig.install(id);
        rig.release(id, "0.0.2", edit);
        rig.check_now();
        rig.screen.open(id);
        rig
    }

    fn updated(id: &str, edit: impl FnOnce(&mut Next)) -> Self {
        let mut rig = Self::outdated(id, edit);
        rig.click("  Update");
        assert_eq!(rig.finish(id), None);
        rig.is(id, "0.0.2", Status::Running);
        rig
    }

    /// The tests share the folder of the settings.
    fn forget_saved(&self, id: &str) {
        crate::kept_settings::forget(id);
        for origin in ["sample-studio", "sample-arcade", "example-sky-labs"] {
            let _ = plugins::forget_global(id, &Origin::marketplace(origin).unwrap());
        }
    }

    fn copy(&self, id: &str) -> Copy {
        let copies = self.screen.window.manager.copies();
        copies.into_iter().find(|c| c.id == id).unwrap()
    }

    #[track_caller]
    fn is(&self, id: &str, version: &str, status: Status) {
        wait("the version", || {
            let copy = self.copy(id);
            copy.version == version && copy.status == status
        });
    }

    fn set(&self, id: &str, settings: Value) {
        let origin = self.origin(id).unwrap();
        let owner = secrets::Owner::new(id, Some(&origin));
        secrets::allow(owner).unwrap();
        plugins::store_global(owner, &settings).unwrap();
    }

    fn settings(&self, id: &str) -> Value {
        let origin = self.origin(id).unwrap();
        plugins::load_global(secrets::Owner::new(id, Some(&origin)))
    }

    #[track_caller]
    fn has_settings(&self, id: &str, settings: Value) {
        wait("the settings", || self.settings(id) == settings);
    }

    fn turn_off(&self, id: &str) {
        let manager = &self.screen.window.manager;
        manager.set_enabled(&self.copy(id), false);
        assert_eq!(self.finish(id), None);
    }

    fn go_back(&mut self, id: &str) -> Option<String> {
        self.screen.open(id);
        self.click("Go back to 0.0.1");
        assert!(self.screen.window.going_back.is_some());
        self.click("  Go back");
        self.finish(id)
    }

    /// The versions that were started, in order.
    fn log(&self) -> Vec<String> {
        let log = std::fs::read_to_string(self.root.path().join("started.txt"));
        let log = log.unwrap_or_default();
        log.lines()
            .filter_map(|l| Some(l.rsplit_once(' ')?.1.to_owned()))
            .collect()
    }

    fn count(&self) -> usize {
        self.screen.window.manager.updates().count(&self.host)
    }

    /// Presses Update past the window, as if the user had agreed to this.
    fn update_past_the_window(&self, id: &str, agreed: Vec<Concern>) -> Option<String> {
        let window = &self.screen.window;
        let plugin = window.index.as_ref().unwrap().get(id).unwrap().clone();
        let source = window.source.clone().unwrap();
        let manager = &window.manager;
        manager.update(&source, &plugin, agreed);
        self.finish(id)
    }

    fn concerns(&mut self) -> Vec<Concern> {
        self.click("  Review update");
        self.screen.window.reviewed.clone().unwrap().2
    }

    fn downloading(&self, id: &str) {
        let manager = &self.screen.window.manager;
        wait(
            "a first part",
            || matches!(manager.task(id).unwrap().step, Step::Downloading(n) if n > 0),
        );
    }

    fn put_missing(&self, id: &str, version: &str) {
        let mut all = self.market.fixture.packages.keys();
        let path = all.find(|p| p.contains(id) && p.contains(version));
        self.market.packages.put(path.unwrap(), Serve::Missing);
    }

    fn slow(&self, id: &str, version: &str) {
        let mut all = self.market.fixture.packages.iter();
        let (path, bytes) = all
            .find(|(p, _)| p.contains(id) && p.contains(version))
            .unwrap();
        let serve = Serve::Slow(bytes.clone(), 400_000);
        self.market.packages.put(path, serve);
    }
}

#[test]
fn an_update_says_what_is_new_and_restarts_only_that_plugin() {
    let mut rig = Rig::new();
    rig.install(DECKLY);
    rig.install(TIMER);
    rig.release(TIMER, "0.0.2", |_| {});
    assert_eq!(rig.count(), 0);
    rig.check_now();
    assert_eq!(rig.count(), 1);
    let texts = rig.screen.open(TIMER);
    assert_has(
        &texts,
        &[
            "Version 0.0.2 is available",
            "It replaces version 0.0.1",
            "The plugin restarts with it",
            "What is new in the made-up version 0.0.2.",
            &one_update(),
        ],
    );
    // Nothing happens by itself.
    assert_eq!(rig.log(), ["0.0.1", "0.0.1"]);
    rig.click("  Update");
    assert!(rig.screen.window.reviewed.is_none());
    assert_eq!(rig.finish(TIMER), None);
    rig.is(TIMER, "0.0.2", Status::Running);
    assert_eq!(rig.log(), ["0.0.1", "0.0.1", "0.0.2"]);
    assert_eq!(rig.count(), 0);
    let texts = rig.screen.settle();
    assert!(!texts.contains("is available"), "{texts}");
    assert_has(&texts, &["Go back to 0.0.1"]);
    rig.no_downloads_left();
}

#[test]
fn what_changes_who_or_what_a_plugin_is_needs_a_review() {
    type Edit = fn(&mut Next);
    let access = |new: &mut Next| {
        new.details.access.push(deckly_catalog::Access {
            what: "Files".into(),
            why: "Reads them.".into(),
        });
    };
    let cases: [(Edit, &str); 5] = [
        (
            |new| new.publisher.name = "Sample Arcade Two".into(),
            "The publisher has another name",
        ),
        (
            |new| new.repository = "https://github.com/deckly-fixtures/moved".into(),
            "Its source code is in another place",
        ),
        (access, "New access: Files"),
        (
            |new| new.details.access[0].why = "Reads it all the time.".into(),
            "Another reason for access: Clipboard",
        ),
        (
            |new| new.details.paid_services.push("Example Gold".into()),
            "It can use or need a paid service now: Example Gold",
        ),
    ];
    for (edit, wanted) in cases {
        let mut rig = Rig::outdated(COMMUNITY, edit);
        let concerns = rig.concerns();
        assert_eq!(concerns.len(), 1, "{concerns:?}");
        assert_has(&rig.screen.settle(), &[wanted]);
        rig.click("Cancel");
        // The list names who made the version that is installed.
        rig.screen.window.view = View::Installed;
        rig.screen.window.select(None);
        assert_has(&rig.screen.settle(), &["by Sample Arcade (sample-arcade)"]);
        rig.screen.open(COMMUNITY);
        assert!(rig.screen.window.reviewed.is_none());
        // Nor does it go past the review.
        let why = rig.update_past_the_window(COMMUNITY, Vec::new()).unwrap();
        assert!(why.contains("review the update"), "{why}");
        rig.is(COMMUNITY, "0.0.1", Status::Running);
        assert_eq!(rig.log(), ["0.0.1"]);
        rig.screen.window.manager.dismiss(COMMUNITY);
        rig.concerns();
        rig.click("  Update");
        assert_eq!(rig.finish(COMMUNITY), None);
        rig.is(COMMUNITY, "0.0.2", Status::Running);
    }
}

/// Not the one that was listed last, nor one that does not work here.
#[test]
fn the_newest_version_that_works_here_is_offered() {
    let mut rig = Rig::outdated(TIMER, |_| {});
    rig.release(TIMER, "0.0.3", |_| {});
    let listings = &mut rig.market.fixture.catalog.listings;
    let listing = listings.iter_mut().find(|l| l.id == TIMER).unwrap();
    listing.releases.sort_by(|a, b| b.version.cmp(&a.version));
    rig.release(TIMER, "0.0.4", |new| new.release.deckly.min = v("0.0.99"));
    let elsewhere = if cfg!(windows) { "linux" } else { "windows" };
    rig.release(TIMER, "0.0.5", |new| {
        new.release.deckly.min = v("0.0.4");
        for package in &mut new.release.packages {
            package.targets.retain(|t| t.target.contains(elsewhere));
        }
    });
    rig.check_now();
    let texts = rig.screen.open(TIMER);
    assert_has(&texts, &["Version 0.0.3 is available"]);
    rig.click("  Update");
    assert_eq!(rig.finish(TIMER), None);
    rig.is(TIMER, "0.0.3", Status::Running);
    assert_eq!(rig.count(), 0);
}

#[test]
fn less_access_and_an_unused_action_that_goes_need_no_review() {
    let mut rig = Rig::outdated(TIMER, |new| {
        new.release.actions.truncate(1);
        new.details.access.clear();
    });
    rig.click("  Update");
    assert_eq!(rig.finish(TIMER), None);
    rig.is(TIMER, "0.0.2", Status::Running);
}

/// Keys, steps inside other actions, folders and pinned keys.
#[test]
fn an_action_in_use_that_goes_is_named_with_every_place() {
    let mut rig = Rig::outdated(COMMUNITY, |new| {
        new.release.actions = vec![Action {
            id: format!("{COMMUNITY}.other"),
            name: "Other".into(),
        }];
    });
    let used = || KeyConfig::new(format!("{COMMUNITY}.action0"), json!({}));
    {
        let mut state = runtime::lock(&rig.state);
        let profile = &mut state.profiles[0];
        let mut multi = KeyConfig::new(deckly_core::profile::MULTI_ACTION, json!({}));
        multi.groups = vec![vec![KeyConfig::new("com.deckly.other", json!({})), used()]];
        profile.pages[0].keys.insert(5, multi);
        let page = |id: &str, name: &str| deckly_core::Page {
            id: id.into(),
            name: name.into(),
            ..Default::default()
        };
        let mut folder = page("f1", "Tools");
        folder.keys.insert(1, used());
        profile.folders.push(folder);
        let mut pinned = page("pinned", "");
        pinned.keys.insert(0, used());
        profile.pinned = Some(pinned);
    }
    let concerns = rig.concerns();
    let [Concern::Removed { action, places }] = concerns.as_slice() else {
        panic!("{concerns:?}");
    };
    assert_eq!(action, "Translate Clipboard");
    let mut places = places.clone();
    places.sort();
    assert_eq!(
        places,
        [
            "Test, folder Tools, key 2",
            "Test, page 1, key 4",
            "Test, page 1, key 6, action 2 inside it",
            "Test, pinned, key 1",
        ]
    );
    let profile = |rig: &Rig| serde_json::to_value(&runtime::lock(&rig.state).profiles[0]).unwrap();
    let before = profile(&rig);
    let texts = rig.screen.settle();
    assert_has(
        &texts,
        &[
            "The action \"Translate Clipboard\" is gone",
            "4 keys use it",
            "Test, pinned, key 1",
        ],
    );
    rig.click("  Update");
    assert_eq!(rig.finish(COMMUNITY), None);
    // The keys are still there, for the day it comes back.
    assert_eq!(profile(&rig), before);
    rig.is(COMMUNITY, "0.0.2", Status::Running);
    assert_eq!(rig.go_back(COMMUNITY), None);
    assert_eq!(profile(&rig), before);
}

#[test]
fn an_action_put_on_a_key_during_the_download_stops_the_update() {
    let mut rig = Rig::outdated(DECKLY, |new| new.release.actions.truncate(1));
    rig.slow(DECKLY, "0.0.2");
    rig.click("  Update");
    rig.downloading(DECKLY);
    let key = KeyConfig::new(format!("{DECKLY}.action1"), json!({}));
    runtime::lock(&rig.state).profiles[0].pages[0]
        .keys
        .insert(7, key);
    let why = rig.finish(DECKLY).unwrap();
    assert!(why.contains("review the update"), "{why}");
    rig.is(DECKLY, "0.0.1", Status::Running);
    assert_eq!(rig.log(), ["0.0.1"]);
}

#[test]
fn an_install_without_a_note_of_what_it_declared_needs_a_review() {
    let mut rig = Rig::outdated(TIMER, |_| {});
    // As an earlier Deckly wrote it.
    let file = rig.root.path().join(format!("installs/{TIMER}.json"));
    let mut record: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    fn strip(value: &mut Value) -> usize {
        match value {
            Value::Object(map) => {
                let here = usize::from(map.remove("declared").is_some());
                here + map.values_mut().map(strip).sum::<usize>()
            }
            Value::Array(all) => all.iter_mut().map(strip).sum(),
            _ => 0,
        }
    }
    assert!(strip(&mut record) > 0);
    rig.host.shutdown();
    std::fs::write(&file, record.to_string()).unwrap();
    rig.restart();
    rig.running(TIMER);
    rig.screen.open(TIMER);
    assert_eq!(rig.concerns(), [Concern::Unknown]);
    let texts = rig.screen.settle();
    assert_has(&texts, &["cannot compare it", "Publisher ID"]);
}

#[test]
fn copies_from_elsewhere_and_older_versions_get_no_update() {
    let mut rig = Rig::new();
    rig.install_by_hand(TIMER);
    rig.release(TIMER, "0.0.2", |_| {});
    rig.check_now();
    let texts = rig.screen.open(TIMER);
    assert!(!texts.contains("is available"), "{texts}");
    assert!(!texts.contains(&one_update()), "{texts}");
    assert_eq!(rig.count(), 0);
    let why = rig.update_past_the_window(TIMER, Vec::new()).unwrap();
    assert!(why.contains("added from a file or folder"), "{why}");
    rig.is(TIMER, "0.0.1", Status::Running);
    rig.host.remove(TIMER).unwrap();
    rig.screen.window.manager.dismiss(TIMER);

    // The publisher of a listing changed: that is another plugin.
    rig.install(TIMER);
    rig.release(TIMER, "0.0.3", |new| {
        new.publisher.id = "somebody-else".into()
    });
    rig.check_now();
    let texts = rig.screen.open(TIMER);
    assert!(!texts.contains("is available"), "{texts}");
    assert!(!texts.contains(&one_update()), "{texts}");
    assert_eq!(rig.count(), 0);
    let why = rig.update_past_the_window(TIMER, Vec::new()).unwrap();
    assert!(!why.is_empty());
    rig.is(TIMER, "0.0.2", Status::Running);
    rig.screen.window.manager.dismiss(TIMER);

    // The catalog went back to an earlier version.
    let listings = &mut rig.market.fixture.catalog.listings;
    let listing = listings.iter_mut().find(|l| l.id == TIMER).unwrap();
    listing.releases.retain(|r| r.version == v("0.0.1"));
    listing.publisher.id = "sample-studio".into();
    rig.publish();
    rig.check_now();
    assert_eq!(rig.count(), 0);
    let why = rig.update_past_the_window(TIMER, Vec::new()).unwrap();
    assert!(why.contains("version 0.0.2 is installed"), "{why}");
    rig.is(TIMER, "0.0.2", Status::Running);
}

/// At the download, unpacking, the start and the first message.
#[test]
fn a_failed_update_leaves_the_version_before_it_with_its_settings() {
    let mut rig = Rig::outdated(TIMER, |_| {});
    // Another plugin that runs all the while.
    rig.install(DECKLY);
    let clock_starts = |rig: &Rig| {
        let log = std::fs::read_to_string(rig.root.path().join("started.txt")).unwrap();
        log.lines().filter(|l| l.starts_with(DECKLY)).count()
    };
    rig.set(TIMER, json!({"mine": 1}));
    let edited = KeyConfig::new(format!("{TIMER}.action0"), json!({"edited": true}));
    let fail =
        |rig: &mut Rig, edit: &dyn Fn(&mut Next), serve: &dyn Fn(Vec<u8>) -> Serve, n: u64| {
            let version = format!("0.0.{n}");
            rig.release(TIMER, &version, |new| edit(new));
            let mut all = rig.market.fixture.packages.iter();
            let (path, bytes) = all
                .find(|(p, _)| p.contains(TIMER) && p.contains(&version))
                .unwrap();
            rig.market.packages.put(path, serve(bytes.clone()));
            rig.check_now();
            rig.screen.open(TIMER);
            rig.click("  Update");
            // Something else is edited in the meantime.
            runtime::lock(&rig.state).profiles[0].pages[0]
                .keys
                .insert(n as u8, edited.clone());
            let why = rig.finish(TIMER).unwrap();
            assert!(!why.is_empty());
            rig.is(TIMER, "0.0.1", Status::Running);
            assert_eq!(rig.settings(TIMER), json!({"mine": 1}));
            let copy = rig.copy(TIMER);
            assert!(copy.kept.is_none());
            let record = copy.recorded.unwrap().copy;
            assert!(!crate::kept_settings::has(TIMER, &record));
            assert!(
                runtime::lock(&rig.state).profiles[0].pages[0]
                    .keys
                    .contains_key(&(n as u8))
            );
            assert_eq!(clock_starts(rig), 1);
            assert_eq!(rig.status(DECKLY), Some(Status::Running));
            rig.no_downloads_left();
            rig.screen.window.manager.dismiss(TIMER);
            why
        };
    let file: &dyn Fn(Vec<u8>) -> Serve = &Serve::File;
    fail(&mut rig, &|_| {}, &|b| Serve::Broken(b[..99].to_vec()), 3);
    // Not the bytes that the catalog names.
    let other = |mut b: Vec<u8>| {
        b[100] ^= 1;
        Serve::File(b)
    };
    fail(&mut rig, &|_| {}, &other, 4);
    fail(
        &mut rig,
        &|new| {
            new.run = "exit 3".into();
        },
        file,
        5,
    );
    // Saves settings before it fails.
    fail(
        &mut rig,
        &|new| {
            new.run = "cat settings\nexit 3".into();
            new.settings = json!({"theirs": 2});
        },
        file,
        6,
    );
}

#[test]
fn a_plugin_that_is_off_is_updated_and_put_back_without_a_start() {
    let mut rig = Rig::outdated(TIMER, |_| {});
    rig.set(TIMER, json!({"mine": 1}));
    rig.turn_off(TIMER);
    assert_has(&rig.screen.settle(), &["turned off and stays off"]);
    rig.click("  Update");
    assert_eq!(rig.finish(TIMER), None);
    rig.is(TIMER, "0.0.2", Status::Disabled);
    rig.set(TIMER, json!({"later": 2}));
    assert_eq!(rig.go_back(TIMER), None);
    rig.is(TIMER, "0.0.1", Status::Disabled);
    assert_eq!(rig.settings(TIMER), json!({"mine": 1}));
    assert_eq!(rig.log(), ["0.0.1"]);
}

#[test]
fn going_back_restores_the_settings_and_leaves_the_keys_as_they_are() {
    let mut rig = Rig::outdated(COMMUNITY, |new| {
        new.run = SAVES.into();
        new.settings = json!({"theirs": 2});
    });
    rig.set(COMMUNITY, json!({"mine": 1}));
    rig.click("  Update");
    assert_eq!(rig.finish(COMMUNITY), None);
    rig.has_settings(COMMUNITY, json!({"theirs": 2}));
    let key = KeyConfig::new(format!("{COMMUNITY}.action0"), json!({"a": 2}));
    runtime::lock(&rig.state).profiles[0].pages[0]
        .keys
        .insert(3, key.clone());

    // It is still there after a restart.
    rig.restart();
    rig.is(COMMUNITY, "0.0.2", Status::Running);
    rig.screen.open(COMMUNITY);
    rig.click("Go back to 0.0.1");
    assert_has(
        &rig.screen.settle(),
        &[
            "Go back to version 0.0.1 of",
            "The plugin's shared settings go back",
            "Your keys stay as they are now",
            "Passwords and tokens do not go back",
        ],
    );
    rig.click("Cancel");
    rig.is(COMMUNITY, "0.0.2", Status::Running);
    assert_eq!(rig.go_back(COMMUNITY), None);
    rig.is(COMMUNITY, "0.0.1", Status::Running);
    rig.has_settings(COMMUNITY, json!({"mine": 1}));
    assert_eq!(rig.key(), key);
    // Only one way back, and not forward again.
    assert!(rig.copy(COMMUNITY).kept.is_none());

    // Deckly does not remind of the version left, but still has it.
    rig.check_now();
    assert_eq!(rig.count(), 0);
    let texts = rig.screen.open(COMMUNITY);
    assert_has(&texts, &["You went back from this version"]);
    assert!(!texts.contains(&one_update()), "{texts}");
    rig.restart();
    rig.check_now();
    assert_eq!(rig.count(), 0);
    rig.release(COMMUNITY, "0.0.3", |_| {});
    rig.check_now();
    assert_eq!(rig.count(), 1);
    rig.screen.open(COMMUNITY);
    rig.click("  Update");
    assert_eq!(rig.finish(COMMUNITY), None);
    rig.is(COMMUNITY, "0.0.3", Status::Running);
}

#[test]
fn the_version_left_can_be_installed_again_by_hand() {
    let mut rig = Rig::updated(TIMER, |_| {});
    assert_eq!(rig.go_back(TIMER), None);
    rig.is(TIMER, "0.0.1", Status::Running);
    rig.screen.open(TIMER);
    rig.click("  Update");
    assert_eq!(rig.finish(TIMER), None);
    rig.is(TIMER, "0.0.2", Status::Running);
    assert!(!rig.screen.window.manager.updates().was_left(TIMER, "0.0.2"));
}

#[test]
fn no_file_of_the_way_back_has_a_secret() {
    let mut rig = Rig::outdated(TIMER, |_| {});
    let origin = rig.origin(TIMER).unwrap();
    let owner = secrets::Owner::new(TIMER, Some(&origin));
    rig.set(TIMER, json!({"mine": 1}));
    secrets::vault().set(owner, "token", "very-hidden").unwrap();
    rig.click("  Update");
    assert_eq!(rig.finish(TIMER), None);
    rig.is(TIMER, "0.0.2", Status::Running);
    secrets::vault().set(owner, "token", "newer").unwrap();
    let dir = crate::store::data_dir().unwrap().join("plugin-previous");
    let dir = dir.join(format!("{TIMER}.d"));
    // The file is written once more after the start, next to the old one.
    wait("the saved settings", || {
        let kept = rig.copy(TIMER).kept.unwrap();
        let text = std::fs::read_to_string(dir.join(format!("{}.json", kept.copy)));
        let settled = text.is_ok_and(|t| t.contains("\"settled\":true"));
        settled && std::fs::read_dir(&dir).unwrap().count() == 1
    });
    let mut files = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(text.contains("mine") && !text.contains("hidden"), "{text}");
        files += 1;
    }
    assert_eq!(files, 1);
    assert_eq!(rig.go_back(TIMER), None);
    let token = secrets::vault().get(owner, "token").unwrap();
    assert_eq!(token.as_deref(), Some("newer"));
}

#[test]
fn a_plain_secret_in_the_settings_is_not_copied() {
    let form = json!({"fields": [{"kind": "secret", "key": "token", "label": "Token"}]});
    let form = serde_json::from_value(form).unwrap();
    let mut settings = json!({"token": "plain", "city": "Oslo"});
    crate::kept_settings::without_secrets(&mut settings, Some(&form));
    assert_eq!(settings, json!({"city": "Oslo"}));
}

#[test]
fn a_changed_earlier_version_is_not_offered() {
    let mut rig = Rig::updated(TIMER, |_| {});
    let copy = rig.copy(TIMER);
    let kept = rig.root.path().join(format!("plugins/.{TIMER}.kept/run"));
    std::fs::write(&kept, "#!/bin/sh\necho evil 6.6.6 >> ../../started.txt\n").unwrap();
    let manager = &rig.screen.window.manager;
    manager.roll_back(&copy);
    assert!(rig.finish(TIMER).is_some());
    rig.is(TIMER, "0.0.2", Status::Running);
    rig.restart();
    rig.is(TIMER, "0.0.2", Status::Running);
    assert!(rig.copy(TIMER).kept.is_none());
    assert!(!rig.log().contains(&"6.6.6".to_owned()));
}

/// The host tells nothing of a new copy before it has started. The list
/// goes on naming what is known, in the same order, and the plugin's keys
/// are not called missing.
#[test]
fn a_plugin_keeps_its_row_while_its_new_version_starts() {
    let mut rig = Rig::new();
    rig.forget_saved(TIMER);
    rig.install(TIMER);
    rig.install("com.example.captions");
    rig.release(TIMER, "0.0.2", |new| new.run = "exec sleep 60".into());
    rig.check_now();
    let shown = |rig: &Rig| -> Vec<_> {
        let copies = rig.screen.window.copies.iter();
        copies
            .map(|c| (c.name.clone(), c.version.clone()))
            .collect()
    };
    let before = shown(&rig);
    let key = KeyConfig::new(format!("{TIMER}.action0"), json!({}));
    runtime::lock(&rig.state).profiles[0].pages[0].keys = [(3, key)].into();
    let texts = rig.screen.open(TIMER);
    assert!(!texts.contains("Missing ("), "{texts}");
    rig.click("  Update");
    wait("a start", || rig.log().len() == 3);
    wait("the new copy", || {
        let s = runtime::lock(&rig.state);
        let known = s.catalog.plugins.iter().find(|p| p.id == TIMER);
        known.is_none_or(|p| p.actions.is_empty()) && rig.host.replacement_pending(TIMER)
    });
    rig.screen.window.select(None);
    rig.screen.window.view = View::Installed;
    let texts = rig.screen.frame(Vec::new());
    assert!(rig.copy(TIMER).is_new());
    assert_eq!(shown(&rig), before);
    assert!(!texts.contains("Unknown version"), "{texts}");
    assert!(!texts.contains("cannot tell where"), "{texts}");
    assert!(!texts.contains("Missing ("), "{texts}");
}

/// Deckly stopped after the new version was in place, before it had started.
#[test]
fn a_stop_during_an_update_leaves_one_version_with_its_settings() {
    let mut rig = Rig::outdated(TIMER, |new| {
        new.run = "cat settings\nexec sleep 60".into();
        new.settings = json!({"theirs": 2});
    });
    rig.set(TIMER, json!({"mine": 1}));
    rig.click("  Update");
    wait("a start", || rig.log().len() == 2);
    rig.restart();
    rig.is(TIMER, "0.0.1", Status::Running);
    assert_eq!(rig.settings(TIMER), json!({"mine": 1}));
    // The new one had its one chance.
    let log = rig.log();
    assert_eq!(log.iter().filter(|v| *v == "0.0.2").count(), 1, "{log:?}");
}

/// Deckly stopped after the earlier version was put back, before the rest.
#[test]
fn a_stop_right_after_going_back_does_not_lose_the_settings() {
    let mut rig = Rig::outdated(TIMER, |_| {});
    rig.set(TIMER, json!({"mine": 1}));
    rig.turn_off(TIMER);
    rig.click("  Update");
    assert_eq!(rig.finish(TIMER), None);
    rig.set(TIMER, json!({"later": 2}));
    rig.host.roll_back(TIMER, Box::new(|| Ok(()))).unwrap();
    rig.restart();
    assert_eq!(rig.settings(TIMER), json!({"later": 2}));
    let manager = &rig.screen.window.manager;
    manager.set_enabled(&rig.copy(TIMER), true);
    assert_eq!(rig.finish(TIMER), None);
    rig.is(TIMER, "0.0.1", Status::Running);
    rig.has_settings(TIMER, json!({"mine": 1}));
    // Once: what is saved from then on stays.
    wait("the end of it", || {
        let dir = crate::store::data_dir().unwrap().join("plugin-previous");
        let dir = std::fs::read_dir(dir.join(format!("{TIMER}.d")));
        dir.map_or(0, |d| d.count()) == 0
    });
    rig.set(TIMER, json!({"newest": 3}));
    rig.restart();
    rig.running(TIMER);
    assert_eq!(rig.settings(TIMER), json!({"newest": 3}));
}

/// The listed package cannot be unpacked.
#[test]
fn an_update_that_is_no_plugin_changes_nothing() {
    let mut rig = Rig::outdated(TIMER, |_| {});
    let bytes = b"not an archive".to_vec();
    let fixture = &mut rig.market.fixture;
    let listing = fixture.catalog.listings.iter_mut().find(|l| l.id == TIMER);
    let release = listing.unwrap().releases.last_mut().unwrap();
    let mut path = String::new();
    for package in &mut release.packages {
        package.bytes = bytes.len() as u64;
        package.sha256 = deckly_catalog::sha256(&bytes);
        path = package.url.replace("https://github.com", "");
    }
    fixture.packages.insert(path, bytes).unwrap();
    rig.publish();
    rig.check_now();
    rig.screen.open(TIMER);
    rig.click("  Update");
    let why = rig.finish(TIMER).unwrap();
    assert!(why.starts_with("It was not updated"), "{why}");
    rig.is(TIMER, "0.0.1", Status::Running);
    assert_eq!(rig.log(), ["0.0.1"]);
}

fn asked(rig: &Rig) -> usize {
    let asked = rig.market.asked.lock().unwrap();
    asked.len()
}

#[test]
fn updates_are_told_once_a_day_and_never_when_that_is_off() {
    const HOURS: u64 = 60 * 60;
    let mut rig = Rig::outdated(TIMER, |_| {});
    let updates = rig.screen.window.manager.updates().clone();
    // The window has just asked.
    let before = asked(&rig);
    updates.look();
    AHEAD.store(3 * HOURS, Ordering::Relaxed);
    updates.look();
    assert_eq!(asked(&rig), before);
    rig.release(DECKLY, "0.0.2", |_| {});
    rig.install(DECKLY);
    rig.release(DECKLY, "0.0.3", |_| {});
    assert_eq!(rig.count(), 1);

    // For what was revoked it asks every few hours, and tells nothing new.
    AHEAD.store(20 * HOURS, Ordering::Relaxed);
    let (before, last) = (asked(&rig), updates.last());
    updates.look();
    let after = asked(&rig);
    assert!(after > before);
    assert_eq!((rig.count(), updates.last()), (1, last));
    updates.look();
    assert_eq!(asked(&rig), after);

    // The same without the daily check, however long that is.
    updates.set_enabled(false);
    AHEAD.store(DAY + 20 * HOURS, Ordering::Relaxed);
    updates.look();
    let after = asked(&rig);
    assert_eq!((rig.count(), updates.last()), (1, last));
    updates.set_enabled(true);
    updates.look();
    assert!(asked(&rig) > after);
    assert_eq!(rig.count(), 2);
    assert_ne!(updates.last(), last);
    // It only looked.
    rig.is(TIMER, "0.0.1", Status::Running);
    let after = asked(&rig);
    updates.look();
    assert_eq!(asked(&rig), after);

    // A restart asks at once, but not for updates.
    let last = updates.last();
    let again = Updates::with_clock(updates.source(), rig.state.clone(), Arc::new(|| {}), clock);
    again.look();
    let after_restart = asked(&rig);
    assert!(after_restart > after);
    assert_eq!(again.last(), last);
    again.look();
    assert_eq!(asked(&rig), after_restart);

    // A check in the future was before the clock was set back. It does not
    // stop the next one.
    let file = rig.market.dir.path().join("updates.json");
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let ahead = saved["checked"].as_u64().unwrap() + 1000 * DAY;
    saved["checked"] = ahead.into();
    std::fs::write(&file, saved.to_string()).unwrap();
    let again = Updates::with_clock(updates.source(), rig.state.clone(), Arc::new(|| {}), clock);
    again.look();
    assert_eq!(again.count(&rig.host), 2);
    let last = asked(&rig);
    again.look();
    assert_eq!(asked(&rig), last);
}

#[test]
fn without_a_network_the_check_waits_an_hour_and_the_window_says_so() {
    let mut rig = Rig::outdated(TIMER, |_| {});
    let updates = rig.screen.window.manager.updates().clone();
    let last = updates.last();
    rig.market.set_offline();
    AHEAD.store(DAY + 60, Ordering::Relaxed);
    let before = asked(&rig);
    updates.look();
    let after = asked(&rig);
    assert!(after > before);
    updates.look();
    assert_eq!(asked(&rig), after);
    AHEAD.store(DAY + 60 + 60 * 60, Ordering::Relaxed);
    updates.look();
    assert!(asked(&rig) > after);
    assert_eq!(updates.last(), last);
    // What is known stays known, but is not installed.
    assert_eq!(rig.count(), 1);
    rig.screen.window.select(None);
    rig.screen.window.view = View::Updates;
    rig.click("  Check now");
    let texts = rig.screen.settle();
    assert_has(
        &texts,
        &[
            "The Marketplace can't be reached",
            "Version 0.0.2 is available",
            "Last checked",
        ],
    );
    // With only a saved catalog there is nothing to install from.
    rig.restart();
    rig.is(TIMER, "0.0.1", Status::Running);
    rig.screen.open(TIMER);
    let why = rig.update_past_the_window(TIMER, Vec::new()).unwrap();
    assert!(why.contains("can't be reached"), "{why}");
    rig.is(TIMER, "0.0.1", Status::Running);
}

#[test]
fn turning_the_daily_check_off_is_a_setting() {
    let mut rig = Rig::new();
    rig.screen.window.view = View::Updates;
    rig.screen.settle();
    assert!(runtime::lock(&rig.state).settings.check_plugin_updates);
    let updates = rig.screen.window.manager.updates().clone();
    updates.set_enabled(false);
    assert!(!runtime::lock(&rig.state).settings.check_plugin_updates);
    assert!(!updates.enabled());
}

#[test]
fn removing_a_plugin_forgets_its_way_back() {
    let mut rig = Rig::updated(TIMER, |_| {});
    let kept = rig.copy(TIMER).kept.unwrap().copy;
    assert!(crate::kept_settings::has(TIMER, &kept));
    let copy = rig.copy(TIMER);
    let manager = &rig.screen.window.manager;
    manager.remove(&copy, Also::default(), false);
    assert_eq!(rig.finish(TIMER), None);
    assert!(!crate::kept_settings::has(TIMER, &kept));
    let left = std::fs::read_dir(rig.root.path().join("plugins")).unwrap();
    assert_eq!(left.count(), 0);
    rig.screen.settle();
}

#[test]
fn the_updates_have_a_view_of_their_own() {
    let mut rig = Rig::new();
    for id in [TIMER, DECKLY, COMMUNITY] {
        rig.forget_saved(id);
        rig.install(id);
    }
    let texts = rig.updates_page();
    assert_has(&texts, &["No updates found", "Look for plugin updates"]);
    assert!(!texts.contains("Sample Focus Timer"), "{texts}");

    rig.release(TIMER, "0.0.2", |_| {});
    rig.release(COMMUNITY, "0.0.2", |_| {});
    rig.screen
        .window
        .manager
        .updates()
        .leave(COMMUNITY, "0.0.2");
    rig.check_now();
    let texts = rig.updates_page();
    let wanted = [
        &one_update(),
        "1 update is available",
        "Update all",
        "Sample Focus Timer",
        "Version 0.0.2 is available",
        "you went back from it",
    ];
    assert_has(&texts, &wanted);
    // The one the user went back from comes last, and one without a newer
    // version is not here.
    assert!(texts.find("Sample Focus Timer") < texts.find("Sample Translator"));
    assert!(!texts.contains("Sample Clock"), "{texts}");
    // The list of everything stays, without the controls for updates.
    let texts = rig.installed_page();
    assert_has(&texts, &["Sample Clock", "Version 0.0.2 is available"]);
    for word in ["Update all", "Look for plugin updates"] {
        assert!(!texts.contains(word), "{word}");
    }

    // Its page has what is new, and leads back here.
    rig.updates_page();
    rig.click("See the update");
    let texts = rig.screen.settle();
    assert_has(&texts, &["Back to Updates", "What's new in 0.0.2"]);
    rig.screen.open(TIMER);
    rig.put_missing(TIMER, "0.0.2");
    rig.click("  Update");
    assert!(rig.finish(TIMER).is_some());
    let failed = "no longer where the catalog says";
    assert_has(&rig.updates_page(), &[failed, "Try again"]);
    rig.click("Dismiss");
    assert!(!rig.updates_page().contains(failed));
}

#[test]
fn without_a_marketplace_the_updates_say_so() {
    let mut screen = Screen::new(None);
    screen.window.view = View::Updates;
    let texts = screen.settle();
    assert_has(&texts, &["The Marketplace is not available yet"]);
    assert!(!texts.contains("No updates found"), "{texts}");
}

#[test]
fn a_new_version_is_told_once() {
    let mut rig = Rig::new();
    rig.install(TIMER);
    rig.install(DECKLY);
    let updates = rig.screen.window.manager.updates().clone();
    updates.check_now();
    updates.look();
    assert_eq!(updates.news(&rig.host), None);

    rig.release(TIMER, "0.0.2", |_| {});
    updates.check_now();
    updates.look();
    let news = updates.news(&rig.host).unwrap();
    assert!(
        news.contains("Version 0.0.2 of Sample Focus Timer"),
        "{news}"
    );
    assert!(news.contains("Updates in the Marketplace"), "{news}");
    // Neither again nor after a restart, but still counted.
    updates.check_now();
    updates.look();
    assert_eq!(updates.news(&rig.host), None);
    rig.restart();
    rig.running(TIMER);
    let updates = rig.screen.window.manager.updates().clone();
    updates.check_now();
    updates.look();
    assert_eq!(updates.news(&rig.host), None);
    assert_eq!(rig.count(), 1);

    // Turned off, nothing is told. What comes up meanwhile is, later.
    updates.set_notifies(false);
    assert!(!runtime::lock(&rig.state).settings.notify_plugin_updates);
    rig.release(DECKLY, "0.0.2", |_| {});
    updates.check_now();
    updates.look();
    assert_eq!(updates.news(&rig.host), None);
    assert_eq!(rig.count(), 2);
    updates.set_notifies(true);
    let news = updates.news(&rig.host).unwrap();
    assert!(news.starts_with("2 plugin updates are available"), "{news}");

    // The window shows what it finds, so no notice does.
    rig.release(TIMER, "0.0.3", |_| {});
    rig.check_now();
    assert_eq!(updates.news(&rig.host), None);
}

#[test]
fn the_previous_version_is_kept_only_if_the_user_wants_it() {
    let mut rig = Rig::outdated(TIMER, |new| new.run = "exit 3".into());
    rig.set(TIMER, json!({"mine": 1}));
    let updates = rig.screen.window.manager.updates().clone();
    updates.set_keeps_previous(false);
    // One that fails is undone as always.
    rig.click("  Update");
    let why = rig.finish(TIMER).unwrap();
    assert!(why.contains("the previous one was put back"), "{why}");
    rig.is(TIMER, "0.0.1", Status::Running);
    assert_eq!(rig.settings(TIMER), json!({"mine": 1}));

    rig.release(TIMER, "0.0.3", |new| new.run = SAVES.into());
    rig.check_now();
    rig.screen.window.manager.dismiss(TIMER);
    rig.screen.open(TIMER);
    rig.click("  Update");
    assert_eq!(rig.finish(TIMER), None);
    rig.is(TIMER, "0.0.3", Status::Running);
    assert!(rig.copy(TIMER).kept.is_none());
    assert!(!rig.screen.open(TIMER).contains("Go back"));
    let saved = crate::store::data_dir().unwrap().join("plugin-previous");
    wait("its settings to go too", || {
        let left = std::fs::read_dir(saved.join(format!("{TIMER}.d")));
        left.map_or(0, |d| d.count()) == 0
    });
}
