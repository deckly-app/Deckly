//! Restoring what a profile or backup needs: from the file that is imported
//! to a key that works, through the window and Deckly's own plugin host.

use super::super::super::missing::Standing;
use super::*;
use crate::transfer::{self, Progress};
use crate::{actions, backup};
use deckly_core::Page;
use deckly_device::ConnectedDevice;
use serde_json::{Value, json};
use std::io::Write;

const DICE: &str = "com.example.dice";
const TIMER: &str = "com.example.timer";
const FOLDER_KEY: u8 = 2;

/// Writes down what Deckly tells it.
const LISTENS: &str = "cat ready\ncat > ../../heard.txt";

fn action(plugin: &str) -> String {
    format!("{plugin}.action0")
}

/// Uses Sample Dice in every place an action can be, and four other plugins
/// once each. `link` is on every key.
fn shared_profile(link: &str) -> Profile {
    let key = |action: &str| {
        let mut key = KeyConfig::new(action, json!({"side": 6, "download": link, "url": link}));
        key.title = "Mine".into();
        key
    };
    let mut profile = Profile::new("Shared", deckly_core::DeviceKind::Mk2);
    let mut multi = KeyConfig::new(actions::MULTI_ACTION, json!({}));
    multi.groups = vec![vec![key(&action(DICE)), key(&format!("{DICE}.action1"))]];
    let keys = &mut profile.pages[0].keys;
    keys.insert(0, key(&action(DICE)));
    keys.insert(1, multi);
    keys.insert(
        FOLDER_KEY,
        KeyConfig::new(actions::CREATE_FOLDER, json!({})),
    );
    keys.insert(3, key(&action(TIMER)));
    keys.insert(4, key("com.example.future.action0"));
    keys.insert(5, key("com.example.score.gone"));
    keys.insert(6, key("org.elsewhere.lamp.toggle"));
    profile.normalize_folders();
    profile.folders[0].keys.insert(7, key(&action(DICE)));
    let mut pinned = Page::new();
    pinned.keys.insert(9, key(&action(DICE)));
    profile.pinned = Some(pinned);
    profile
}

/// A profile file that also names the plugin, its publisher and where to get
/// it, as a hostile one could.
fn write_profile(file: &std::path::Path, profile: &Profile, link: &str) {
    let mut value: Value = serde_json::from_str(&profile.to_json().unwrap()).unwrap();
    let claim = json!({"id": DICE, "publisher": "deckly", "url": link, "install": true});
    value["plugins"] = json!([claim]);
    value["pages"][0]["keys"]["0"]["plugin"] = claim;
    let mut zip = zip::ZipWriter::new(std::fs::File::create(file).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file(backup::PROFILE_FILE, options).unwrap();
    zip.write_all(value.to_string().as_bytes()).unwrap();
    zip.finish().unwrap();
}

/// Deckly with nothing on its keys, and an address that nobody may ask.
struct Import {
    rig: Rig,
    trap: std::net::TcpListener,
    profile: Profile,
}

impl Import {
    fn new() -> Self {
        Self::with(TestHost::new(12))
    }

    fn with(market: TestHost) -> Self {
        let mut rig = Rig::with(market);
        let mut s = runtime::lock(&rig.state);
        s.profiles.clear();
        drop(s);
        let version = semver::Version::new(0, 0, 2);
        let fixture = &mut rig.market.fixture;
        fixture.add_release(DICE, version, |new| new.run = LISTENS.into());
        if rig.market.served.lock().unwrap().is_some() {
            rig.publish();
        }
        let ctx = rig.screen.ctx.clone();
        rig.screen.window.reload(&ctx);
        rig.screen.settle();
        let trap = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        trap.set_nonblocking(true).unwrap();
        let link = format!("http://{}/dice.decklyPlugin", trap.local_addr().unwrap());
        let profile = shared_profile(&link);
        let file = rig.root.path().join("Shared.decklyProfile");
        write_profile(&file, &profile, &link);
        let (runtime, _inbox) = std::sync::mpsc::channel();
        let scan = transfer::scan(&file, None, &rig.state).unwrap();
        let (state, host) = (&rig.state, Some(&rig.host));
        let progress = Progress::unseen();
        let done = transfer::commit(scan, true, true, state, host, &runtime, &progress);
        assert_eq!(done.profiles, std::slice::from_ref(&profile.id));
        // Dice, the timer, the future one, the scoreboard and the lamp.
        assert_eq!(missing_plugins(state, host, &done.profiles), 5);
        let mut import = Self { rig, trap, profile };
        import.open();
        import
    }

    /// As "Find missing plugins" does.
    fn open(&mut self) {
        self.rig.screen.window.select(None);
        self.rig.screen.window.view = View::Missing;
        self.rig.screen.size = vec2(1180.0, 2400.0);
        self.rig.screen.settle();
    }

    fn missing(&self) -> Vec<String> {
        let window = &self.rig.screen.window;
        let index = window.index.as_deref();
        let copies = window.manager.copies();
        let found =
            super::super::super::missing::find(&runtime::lock(&self.rig.state), &copies, index);
        found.plugins.into_iter().map(|p| p.id).collect()
    }

    /// The profile in Deckly and on the disk is the one that was shared.
    #[track_caller]
    fn keys_are_intact(&self) {
        let s = runtime::lock(&self.rig.state);
        assert_eq!(s.profiles, std::slice::from_ref(&self.profile));
        let saved = crate::store::config_dir().unwrap().join("profiles");
        let saved = saved.join(format!("{}.json", self.profile.id));
        assert_eq!(Profile::load(&saved).unwrap(), self.profile);
    }

    #[track_caller]
    fn nobody_was_asked(&self) {
        let asked = self.trap.accept();
        assert!(asked.is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock));
    }

    fn tasks(&self) -> usize {
        self.rig.screen.window.manager.all_tasks().len()
    }
}

#[test]
fn an_import_lists_each_missing_plugin_once_and_installs_nothing() {
    let mut import = Import::new();
    let texts = import.rig.screen.settle();
    assert_has(
        &texts,
        &[
            "Missing (5)",
            "In the Marketplace",
            "Sample Dice",
            "Roll Dice, on 4 keys",
            "Flip a Coin, on 1 key",
            "Sample Focus Timer",
            "Not available",
            "no version that works on this computer",
            "does not have the actions that your keys use",
            "org.elsewhere.lamp",
            "It is not in the Marketplace",
            "Install selected",
        ],
    );
    let named = |name: &str| texts.lines().filter(|l| *l == name).count();
    // `settle` returns the last two frames.
    assert_eq!(named("Sample Dice"), 2);
    // Nothing is selected, so the button does nothing.
    import.rig.click("  Install selected");
    assert!(!import.rig.screen.window.restore.asks());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(import.tasks(), 0);
    import.rig.untouched();
    import.keys_are_intact();
    import.nobody_was_asked();
}

#[test]
fn cancelling_the_review_installs_nothing_and_keeps_every_key() {
    let mut import = Import::new();
    import.rig.click("Sample Dice");
    import.rig.click("  Install selected (1)");
    assert_has(
        &import.rig.screen.settle(),
        &[
            "Install 1 plugin?",
            "About each Community plugin",
            "all the rights of your user account",
            "does not promise that the plugin is safe",
            "Sample Studio",
            "sample-studio",
            "https://github.com/deckly-fixtures/com-example-dice",
        ],
    );
    import.rig.click("Cancel");
    assert!(!import.rig.screen.window.restore.asks());

    // Escape says no as well, and stays on the list.
    import.rig.click("  Install selected (1)");
    let escape = Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    import.rig.screen.frame(vec![escape]);
    import.rig.screen.frame(Vec::new());
    assert!(!import.rig.screen.window.restore.asks());
    assert_eq!(import.rig.screen.window.view, View::Missing);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(import.tasks(), 0);
    import.rig.untouched();
    import.keys_are_intact();
    import.nobody_was_asked();
}

#[test]
fn only_the_selected_plugin_is_installed_and_its_keys_work() {
    let mut import = Import::new();
    import.rig.click("Sample Dice");
    import.rig.click("  Install selected (1)");
    import.rig.click("  Install");
    assert_eq!(import.rig.finish(DICE), None);
    import.rig.running(DICE);
    // Once, for its five uses, and nothing else.
    assert_eq!(import.rig.starts(), 1);
    assert_eq!(import.rig.host.plugins().len(), 1);
    // Who made it is what the catalog says, not the profile.
    let origin = Origin::marketplace("sample-studio");
    assert_eq!(import.rig.origin(DICE), origin);
    import.nobody_was_asked();
    import.keys_are_intact();
    assert!(!import.missing().contains(&DICE.to_owned()));
    assert_eq!(import.missing().len(), 4);

    let device = ConnectedDevice {
        handle: 1,
        model: import.profile.model(),
        serial: "S1".into(),
        firmware: None,
    };
    {
        let mut s = runtime::lock(&import.rig.state);
        s.devices.push(device.clone());
        let id = import.profile.id.clone();
        s.settings.assignments.insert("S1".into(), id);
    }
    let heard = import.rig.root.path().join("heard.txt");
    // Its messages come one after another, each behind a short header.
    let presses = |action: &str| {
        let text = std::fs::read(&heard).unwrap_or_default();
        let text = String::from_utf8_lossy(&text).into_owned();
        let down = text.split(r#"{"type":"#);
        let down = down.filter(|m| m.starts_with(r#""key_down""#) && m.contains(r#""side":6"#));
        down.filter(|m| m.contains(&format!(r#""action":"{action}""#)))
            .count()
    };
    let press = |key| runtime::press(&import.rig.state, &import.rig.host, &device, key).unwrap();
    let (first, second) = (action(DICE), format!("{DICE}.action1"));
    press(0);
    wait("a key on the page", || presses(&first) == 1);
    press(1);
    wait("both steps", || {
        presses(&first) == 2 && presses(&second) == 1
    });
    press(9);
    wait("the pinned key", || presses(&first) == 3);
    let folder = import.profile.folders[0].id.clone();
    runtime::lock(&import.rig.state).set_folder_path(&import.profile.id, vec![folder]);
    press(7);
    wait("the key in the folder", || presses(&first) == 4);
}

#[test]
fn several_selected_plugins_need_one_review() {
    let mut import = Import::new();
    import.rig.click("Sample Dice");
    import.rig.click("Sample Focus Timer");
    import.rig.click("  Install selected (2)");
    assert_has(&import.rig.screen.settle(), &["Install 2 plugins?"]);
    import.rig.click("  Install");
    for id in [DICE, TIMER] {
        assert_eq!(import.rig.finish(id), None);
        import.rig.running(id);
    }
    assert_eq!(import.rig.starts(), 2);
    import.keys_are_intact();
    let texts = import.rig.screen.settle();
    assert_has(&texts, &["Missing (3)"]);
    assert!(!texts.contains("In the Marketplace\n"), "{texts}");
}

#[test]
fn a_failed_install_keeps_the_keys_and_can_be_tried_again() {
    let mut import = Import::new();
    let mut served = import.rig.market.fixture.packages.iter();
    let (path, bytes) = served
        .find(|(path, _)| path.contains("dice/releases/download/v0.0.2"))
        .unwrap();
    let (path, bytes) = (path.clone(), bytes.clone());
    import.rig.market.packages.put(&path, Serve::Missing);
    import.rig.click("Sample Dice");
    import.rig.click("  Install selected (1)");
    import.rig.click("  Install");
    assert!(import.rig.finish(DICE).unwrap().contains("no longer where"));
    import.rig.untouched();
    import.keys_are_intact();
    import.rig.market.packages.put(&path, Serve::File(bytes));
    import.rig.click("Try again");
    assert_eq!(import.rig.finish(DICE), None);
    import.rig.running(DICE);
    import.keys_are_intact();
}

#[test]
fn a_saved_catalog_says_so_and_installs_nothing() {
    let market = TestHost::new(12);
    market.load().1.unwrap();
    market.set_offline();
    let mut import = Import::with(market);
    assert_has(
        &import.rig.screen.settle(),
        &["can't be reached", "saved on this computer", "Sample Dice"],
    );
    import.rig.click("Sample Dice");
    import.rig.click("  Install selected (1)");
    assert!(!import.rig.screen.window.restore.asks());
    assert_eq!(import.tasks(), 0);
    import.rig.untouched();
    import.keys_are_intact();
}

#[test]
fn without_any_catalog_the_missing_plugins_are_still_listed() {
    let market = TestHost::new(12);
    market.set_offline();
    let mut import = Import::with(market);
    let texts = import.rig.screen.settle();
    assert_has(
        &texts,
        &[
            "cannot look for these plugins now",
            "Try again",
            "com.example.dice",
            "no catalog to look it up in",
        ],
    );
    assert!(!texts.contains("Install selected"));
    import.keys_are_intact();
    // Back online, they are found.
    import.rig.publish();
    import.rig.click("Try again");
    assert_has(&import.rig.screen.settle(), &["In the Marketplace"]);
}

#[test]
fn a_release_that_changed_during_the_review_is_not_agreed_to() {
    let mut import = Import::new();
    import.rig.click("Sample Dice");
    import.rig.click("  Install selected (1)");
    let version = semver::Version::new(0, 0, 3);
    import.rig.market.fixture.add_release(DICE, version, |_| {});
    import.rig.publish();
    let ctx = import.rig.screen.ctx.clone();
    import.rig.screen.window.reload(&ctx);
    import.rig.screen.settle();
    assert!(!import.rig.screen.window.restore.asks());
    assert_eq!(import.tasks(), 0);
    import.rig.untouched();
}

#[test]
fn a_restored_backup_offers_its_missing_plugins() {
    let mut import = Import::new();
    let file = import.rig.root.path().join("Deckly.decklyBackup");
    let progress = Progress::unseen();
    // The backup has no Marketplace plugins in it, only what they are needed for.
    backup::create(&file, &import.rig.state, Some(&import.rig.host), &progress).unwrap();
    runtime::lock(&import.rig.state).profiles.clear();
    assert!(import.missing().is_empty());
    let (runtime, _inbox) = std::sync::mpsc::channel();
    let (state, host) = (&import.rig.state, Some(&import.rig.host));
    let done = backup::restore(&file, state, host, &runtime, &progress).unwrap();
    assert_eq!(done.profiles, [import.profile.id.clone()]);
    assert_eq!(missing_plugins(state, host, &done.profiles), 5);
    import.rig.untouched();
    import.keys_are_intact();
    import.open();
    import.rig.click("Sample Dice");
    import.rig.click("  Install selected (1)");
    import.rig.click("  Install");
    assert_eq!(import.rig.finish(DICE), None);
    import.rig.running(DICE);
    import.keys_are_intact();
    import.nobody_was_asked();
}

#[test]
fn a_copy_added_by_hand_is_not_replaced_to_get_an_action() {
    let mut import = Import::new();
    // The first version, from a file; a key uses an action it does not have.
    import.rig.install_by_hand("com.example.score");
    import.rig.screen.settle();
    let window = &import.rig.screen.window;
    let copies = window.manager.copies();
    let found = super::super::super::missing::find(
        &runtime::lock(&import.rig.state),
        &copies,
        window.index.as_deref(),
    );
    let standing = &found.get("com.example.score").unwrap().standing;
    assert!(matches!(standing, Standing::Installed { update: None, .. }));
    assert_has(
        &import.rig.screen.frame(Vec::new()),
        &["The installed version 0.0.1 does not have these actions."],
    );
}

#[test]
fn removing_asks_first_and_takes_only_that_plugin_off_the_keys() {
    let mut import = Import::new();
    // The last row's button.
    import.rig.click("  Remove from keys");
    let plugin = import.rig.screen.window.restore.removed_next().unwrap();
    assert_has(
        &import.rig.screen.settle(),
        &[
            "from your keys?",
            "This cannot be undone",
            "Shared, page 1, key",
        ],
    );
    import.rig.click("Cancel");
    assert!(!import.rig.screen.window.restore.asks());
    import.keys_are_intact();

    let before = import.missing();
    import.rig.click("  Remove from keys");
    import.rig.click("  Remove");
    let left: Vec<_> = before.iter().filter(|id| **id != plugin).cloned().collect();
    assert_eq!(left.len(), 4);
    assert_eq!(import.missing(), left);
    assert!(import.rig.screen.window.restore.changed);
    let s = runtime::lock(&import.rig.state);
    let profile = &s.profiles[0];
    assert_eq!(
        profile.pages[0].keys.len(),
        import.profile.pages[0].keys.len() - 1
    );
    assert_eq!(profile.folders, import.profile.folders);
    assert_eq!(profile.pinned, import.profile.pinned);
}

/// More installs than may run at once: the others wait and can be cancelled.
#[test]
fn a_long_selection_is_installed_a_few_at_a_time() {
    let rig = Rig::new();
    let ids: Vec<String> = [
        DICE,
        TIMER,
        "com.example.score",
        "com.example.captions",
        COMMUNITY,
    ]
    .map(String::from)
    .to_vec();
    for id in &ids {
        rig.serve(id, |bytes| {
            let rate = bytes.len();
            Serve::Slow(bytes, rate)
        });
    }
    let window = &rig.screen.window;
    let index = window.index.clone().unwrap();
    for id in &ids {
        window.install(&rig.screen.ctx, index.get(id).unwrap());
    }
    let manager = window.manager.clone();
    let steps = || {
        ids.iter()
            .filter_map(|id| Some((id, manager.task(id)?.step)))
    };
    let mut waiting = Vec::new();
    wait("two that wait", || {
        waiting = steps()
            .filter(|(_, s)| *s == Step::Waiting)
            .map(|(id, _)| id.clone())
            .collect();
        waiting.len() == 2
    });
    let loading = steps()
        .filter(|(_, s)| matches!(s, Step::Downloading(_)))
        .count();
    assert!(loading <= 3);
    manager.cancel(&waiting[0]);
    for id in &ids {
        assert_eq!(rig.finish(id), None);
    }
    assert!(rig.status(&waiting[0]).is_none());
    assert_eq!(rig.host.plugins().len(), 4);
    rig.running(&waiting[1]);
}

fn check_now(import: &mut Import) -> String {
    let ctx = import.rig.screen.ctx.clone();
    import.rig.screen.window.reload(&ctx);
    import.rig.screen.settle()
}

#[test]
fn a_revoked_plugin_is_not_offered_for_the_keys_that_miss_it() {
    let mut import = Import::new();
    import.rig.click("Sample Dice");
    import.rig.click("  Install selected (1)");
    let agreed = import.rig.screen.window.index.clone().unwrap();
    let agreed = agreed.get(DICE).unwrap().clone();
    let fixture = &mut import.rig.market.fixture;
    fixture.revoke(DICE, &semver::Version::new(0, 0, 2), "It spies.");
    import.rig.publish();
    // The older version is what is left, and nobody has agreed to that.
    check_now(&mut import);
    assert!(!import.rig.screen.window.restore.asks());
    let index = import.rig.screen.window.index.clone().unwrap();
    assert_eq!(index.get(DICE).unwrap().version, "0.0.1");

    let fixture = &mut import.rig.market.fixture;
    fixture.revoke(DICE, &semver::Version::new(0, 0, 1), "It spies.");
    import.rig.publish();
    let texts = check_now(&mut import);
    assert_has(&texts, &["Missing (5)", "It was revoked: It spies."]);
    assert!(!texts.contains("  Install selected (1)"), "{texts}");
    // Nor for a window that still shows it.
    let window = &import.rig.screen.window;
    window.install(&import.rig.screen.ctx, &agreed);
    assert!(import.rig.finish(DICE).is_some());
    import.rig.untouched();
    import.keys_are_intact();
}

#[test]
fn a_paused_or_unlisted_plugin_says_why_and_is_not_offered() {
    let mut import = Import::new();
    import.rig.click("Sample Dice");
    import.rig.click("  Install selected (1)");
    let fixture = &mut import.rig.market.fixture;
    fixture.suspend(DICE, "Under review.");
    fixture.unlist(TIMER, "It moved elsewhere.");
    import.rig.publish();
    let texts = check_now(&mut import);
    assert!(!import.rig.screen.window.restore.asks());
    let wanted = [
        "paused it: Under review. For now",
        "does not list it any more: It moved elsewhere. It cannot",
        "Sample Dice",
        "Roll Dice, on 4 keys",
    ];
    assert_has(&texts, &wanted);
    assert!(!texts.contains("In the Marketplace\n"), "{texts}");
    assert!(!texts.contains("It was revoked"), "{texts}");
    let window = &import.rig.screen.window;
    let index = window.index.clone().unwrap();
    for id in [DICE, TIMER] {
        window.install(&import.rig.screen.ctx, index.get(id).unwrap());
    }
    assert_eq!(import.tasks(), 0);
    import.rig.untouched();
    import.keys_are_intact();
}
