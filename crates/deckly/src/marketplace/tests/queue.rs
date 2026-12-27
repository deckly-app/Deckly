//! One "Update all" in which everything goes wrong that can, while a key of
//! another plugin is used; then without a network, and tried again.

use super::*;
use deckly_device::ConnectedDevice;
use std::sync::atomic::AtomicBool;

/// Writes down what Deckly tells it.
const LISTENS: &str = "cat ready\ncat > ../../heard.txt";
const KEY: u8 = 11;

impl Rig {
    /// Serves the fixture's catalog; the packages stay as they are served.
    /// It is issued `issued` days from now and expires after `expires` days.
    fn publish_dated(&mut self, issued: u64, expires: u64) {
        self.generation += 1;
        let generation = self.generation;
        let files = self
            .market
            .fixture
            .publish(&self.market.authority, |edition| {
                edition.generation = generation;
                edition.revision = generation;
                edition.expires = edition.issued + Duration::from_secs(expires * DAY);
                edition.issued += Duration::from_secs(issued * DAY);
            });
        *self.market.served.lock().unwrap() = Some(files);
    }

    fn details_path(&self, id: &str) -> String {
        let listings = &self.market.fixture.catalog.listings;
        let listing = listings.iter().find(|l| l.id == id).unwrap();
        listing.releases.last().unwrap().details.details_path()
    }

    #[track_caller]
    fn failed(&self, id: &str, wanted: &str) {
        let State::Failed(why) = self.state(id) else {
            panic!("{id}: {:?}", self.state(id));
        };
        assert!(why.contains(wanted), "{id}: {why}");
    }
}

/// A key of one plugin on a device, pressed again and again.
struct Pressed {
    device: ConnectedDevice,
    times: usize,
}

impl Pressed {
    fn new(rig: &Rig) -> Self {
        let mut s = runtime::lock(&rig.state);
        let key = KeyConfig::new(format!("{DICE}.action0"), json!({"side": 6}));
        s.profiles[0].pages[0].keys.insert(KEY, key);
        let device = ConnectedDevice {
            handle: 1,
            model: s.profiles[0].model(),
            serial: "S1".into(),
            firmware: None,
        };
        s.devices.push(device.clone());
        let id = s.profiles[0].id.clone();
        s.settings.assignments.insert("S1".into(), id);
        Self { device, times: 0 }
    }

    /// Presses it, and waits until its plugin has heard that.
    #[track_caller]
    fn press(&mut self, rig: &Rig) {
        runtime::press(&rig.state, &rig.host, &self.device, KEY).unwrap();
        self.times += 1;
        let heard = rig.root.path().join("heard.txt");
        wait("the key of another plugin", || {
            let text = std::fs::read(&heard).unwrap_or_default();
            let text = String::from_utf8_lossy(&text);
            text.matches(r#""type":"key_down""#).count() == self.times
        });
    }
}

#[test]
fn a_queue_in_which_everything_goes_wrong_changes_only_what_was_agreed_to() {
    let mut rig = Rig::with(TestHost::new(12 + 21));
    let fixture = &mut rig.market.fixture;
    fixture.add_release(DICE, v("0.0.2"), |new| new.run = LISTENS.into());
    rig.publish();
    rig.check_now();
    let ids: Vec<String> = (12..12 + 21)
        .map(|n| format!("com.example.number-{n}"))
        .collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    for id in &ids {
        rig.forget_saved(id);
    }
    rig.install(DICE);
    rig.install_all(&ids);
    let mut key = Pressed::new(&rig);
    key.press(&rig);

    // They are updated in the order in which they are listed.
    let copies = rig.screen.window.manager.copies();
    let ids: Vec<String> = copies.into_iter().map(|c| c.id).collect();
    let ids: Vec<&str> = ids
        .iter()
        .map(String::as_str)
        .filter(|id| *id != DICE)
        .collect();
    let [
        plain,
        same_size,
        longer,
        cut_off,
        broken,
        silent_access,
        held,
        revoked_while_loading,
        held_too,
        revoked_while_waiting,
        plain_too,
        saves_and_breaks,
        stale @ ..,
        access,
        removed,
        sold,
        renamed,
    ] = ids.as_slice()
    else {
        panic!("{ids:?}");
    };
    let [loading_a, loading_b, loading_c, waiting, asks_later] = stale else {
        panic!("{stale:?}");
    };
    for (n, id) in ids.iter().enumerate() {
        rig.set(id, json!({"mine": n}));
    }
    let used = KeyConfig::new(format!("{removed}.action0"), json!({"mine": true}));
    runtime::lock(&rig.state).profiles[0].pages[0]
        .keys
        .insert(9, used);
    let asks = |new: &mut Next| {
        new.details.access.push(deckly_catalog::Access {
            what: "Files".into(),
            why: "Reads them.".into(),
        });
    };
    let fixture = &mut rig.market.fixture;
    for id in &ids {
        fixture.add_release(id, v("0.0.2"), |new| match id {
            id if id == broken => new.run = "exit 3".into(),
            id if id == saves_and_breaks => {
                new.run = "cat settings\nexit 3".into();
                new.settings = json!({"theirs": 1});
            }
            id if id == access || id == silent_access => asks(new),
            id if id == removed => {
                new.release.actions = vec![Action {
                    id: format!("{removed}.other"),
                    name: "Other".into(),
                }];
            }
            id if id == sold => new.publisher.id = "somebody-else".into(),
            id if id == renamed => new.publisher.name = "Another Name".into(),
            _ => {}
        });
    }
    // It lasts for a day.
    rig.publish();
    rig.publish_dated(0, 1);
    rig.put(same_size, "0.0.2", |mut bytes| {
        let at = bytes.len() / 2;
        bytes[at] ^= 1;
        Serve::File(bytes)
    });
    rig.put(longer, "0.0.2", |mut bytes| {
        bytes.extend([0; 100]);
        Serve::File(bytes)
    });
    rig.put(cut_off, "0.0.2", |bytes| {
        Serve::Broken(bytes[..bytes.len() / 2].to_vec())
    });
    let (first, second) = (Arc::new(AtomicBool::new(false)), Arc::default());
    for id in [held, revoked_while_loading, held_too] {
        rig.put(id, "0.0.2", |bytes| Serve::Held(bytes, first.clone()));
    }
    for id in [loading_a, loading_b, loading_c] {
        rig.put(id, "0.0.2", |bytes| Serve::Held(bytes, Arc::clone(&second)));
    }
    rig.check_now();
    rig.updates_page();

    // What one of them declares cannot be loaded for the question.
    let path = rig.details_path(silent_access);
    let mut document = None;
    rig.market.edit(|files| document = files.remove(&path));
    rig.screen.size.y = 2600.0;
    let texts = rig.ask();
    assert_has(
        &texts,
        &[
            "Update 17 plugins?",
            "What 1 of them declare could not be loaded",
            "Not part of this: review them first",
            "The newer version is from another publisher.",
        ],
    );
    rig.market
        .edit(|files| drop(files.insert(path, document.unwrap())));
    rig.click("  Update 17 plugins");

    let loads = |rig: &Rig, ids: [&str; 3]| {
        ids.iter()
            .all(|id| matches!(rig.step(id), Some(Step::Downloading(n)) if n > 0))
    };
    wait("the first three that are held", || {
        loads(&rig, [held, revoked_while_loading, held_too])
    });
    // Those before them are through, the others wait.
    assert_eq!(rig.state(plain), State::Updated);
    rig.failed(same_size, "not the one");
    assert!(matches!(rig.state(longer), State::Failed(_)));
    assert!(matches!(rig.state(cut_off), State::Failed(_)));
    rig.failed(broken, "the previous one was put back");
    assert_eq!(rig.state(silent_access), State::Review);
    assert_eq!(rig.step(revoked_while_waiting), Some(Step::Waiting));
    key.press(&rig);

    let fixture = &mut rig.market.fixture;
    fixture.revoke(revoked_while_loading, &v("0.0.2"), "It is harmful.");
    fixture.revoke(revoked_while_waiting, &v("0.0.2"), "It is harmful.");
    // Of this one also the version that is installed.
    fixture.revoke(revoked_while_waiting, &v("0.0.1"), "It is harmful.");
    rig.publish_dated(0, 1);
    AHEAD.store(5 * 60 * 60, Ordering::Relaxed);
    rig.look();
    let blocked = Status::Blocked("It is harmful".into());
    rig.is(revoked_while_waiting, "0.0.1", blocked.clone());
    first.store(true, Ordering::Relaxed);

    wait("the next three that are held", || {
        loads(&rig, [loading_a, loading_b, loading_c])
    });
    for id in [held, held_too, plain_too] {
        assert_eq!(rig.state(id), State::Updated);
    }
    for id in [revoked_while_loading, revoked_while_waiting] {
        rig.failed(id, "does not allow it");
    }
    rig.failed(saves_and_breaks, "the previous one was put back");
    key.press(&rig);

    // Nobody has signed anything for days.
    AHEAD.store(3 * DAY, Ordering::Relaxed);
    second.store(true, Ordering::Relaxed);
    let all = rig.all_done();
    assert_eq!(all.summary(), "4 updated, 12 failed, 4 to review");
    for id in stale {
        rig.failed(id, "could not be loaded and verified");
    }
    key.press(&rig);

    let good = [plain, held, held_too, plain_too];
    let started = [broken, saves_and_breaks];
    let whole = |rig: &Rig| {
        for (n, id) in ids.iter().enumerate() {
            let new = good.contains(&id);
            let version = if new { "0.0.2" } else { "0.0.1" };
            let status = match id == revoked_while_waiting {
                true => blocked.clone(),
                false => Status::Running,
            };
            rig.is(id, version, status);
            assert_eq!(rig.settings(id), json!({"mine": n}), "{id}");
            let tries = usize::from(new || started.contains(&id));
            assert_eq!(rig.started(id, "0.0.2"), tries, "{id}");
        }
        assert_eq!(rig.started(DICE, "0.0.2"), 1);
    };
    whole(&rig);
    rig.no_downloads_left();

    // The line can be tried again, and what is revoked, out of date or needs
    // a review does not get in that way. One release has been replaced by
    // one that asks for more than the user has seen.
    let fixture = &mut rig.market.fixture;
    fixture.add_release(asks_later, v("0.0.3"), asks);
    for (path, bytes) in &fixture.packages {
        let serve = Serve::File(bytes.clone());
        rig.market.packages.put(path, serve);
    }
    rig.publish_dated(3, 3 + 7);
    rig.check_now();
    rig.click("  Try failed again");
    let all = rig.all_done();
    assert_eq!(all.summary(), "11 updated, 4 failed, 5 to review");
    for id in [
        same_size, longer, cut_off, loading_a, loading_b, loading_c, waiting,
    ] {
        rig.is(id, "0.0.2", Status::Running);
    }
    assert_eq!(rig.state(asks_later), State::Review);
    for id in [revoked_while_loading, revoked_while_waiting] {
        rig.failed(id, "no update for it any more");
    }
    for id in [silent_access, asks_later, access, removed, renamed, sold] {
        rig.is(id, "0.0.1", Status::Running);
        assert_eq!((rig.started(id, "0.0.2"), rig.started(id, "0.0.3")), (0, 0));
    }
    let used = KeyConfig::new(format!("{removed}.action0"), json!({"mine": true}));
    assert_eq!(
        runtime::lock(&rig.state).profiles[0].pages[0].keys[&9],
        used
    );
    key.press(&rig);
    assert_eq!(rig.started(DICE, "0.0.2"), 1);

    // Without a network after a restart: what is revoked stays blocked, and
    // everything else runs.
    rig.market.set_offline();
    // A version that was put back counts as running before its program has
    // left its line: at first, and after each of the two tries.
    for id in started {
        wait("its last start", || rig.started(id, "0.0.1") == 3);
    }
    let starts = rig.starts();
    rig.restart();
    rig.is(revoked_while_waiting, "0.0.1", blocked);
    for id in ids.iter().filter(|id| *id != revoked_while_waiting) {
        rig.running(id);
    }
    rig.running(DICE);
    assert_eq!(rig.starts(), starts + ids.len());
    key.times = 0;
    key.press(&rig);
}
