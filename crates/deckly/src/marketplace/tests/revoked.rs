//! What a signed notice does to copies on this computer: from the served
//! catalog, through Deckly's own plugin host, to what the window says.

use super::*;
use deckly_trust::testing::TestKey;

const WHY: &str = "It sends your keys to a stranger.";
/// As it is said inside a sentence.
const REASON: &str = "It sends your keys to a stranger";

fn blocked() -> Status {
    Status::Blocked(REASON.into())
}

impl Rig {
    fn revoke(&mut self, id: &str, version: &str) {
        self.market.fixture.revoke(id, &v(version), WHY);
        self.publish();
    }

    /// The regular check, without a window.
    pub(super) fn look(&self) {
        self.screen.window.manager.updates().look();
    }

    /// Hours later, so that the next check is due.
    fn later(&self, hours: u64) {
        AHEAD.fetch_add(hours * 60 * 60, Ordering::Relaxed);
    }
}

#[test]
fn a_notice_stops_a_copy_although_updates_are_not_looked_for() {
    let mut rig = Rig::new();
    rig.forget_saved(TIMER);
    rig.install(TIMER);
    rig.install(DECKLY);
    rig.set(TIMER, json!({"minutes": 5}));
    let key = rig.key();
    rig.screen.window.manager.updates().set_enabled(false);
    rig.revoke(TIMER, "0.0.1");
    // Not before it is due.
    rig.later(3);
    rig.look();
    rig.is(TIMER, "0.0.1", Status::Running);
    rig.later(1);
    rig.look();
    rig.is(TIMER, "0.0.1", blocked());
    rig.is(DECKLY, "0.0.1", Status::Running);
    // The user is told, also without the window.
    wait("the message", || {
        let message = runtime::lock(&rig.state).notice.clone();
        message.is_some_and(|m| m.0.contains("was stopped") && m.0.contains(REASON))
    });
    let starts = rig.starts();

    // Without a network, and with a cache that cannot be read.
    rig.market.set_offline();
    rig.restart();
    rig.is(TIMER, "0.0.1", blocked());
    rig.running(DECKLY);
    let trust = rig.market.dir.path().join("trust");
    for entry in std::fs::read_dir(&trust).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            std::fs::write(path, "damaged").unwrap();
        }
    }
    rig.restart();
    rig.is(TIMER, "0.0.1", blocked());
    rig.running(DECKLY);
    assert_eq!(rig.starts(), starts + 2);

    // Nothing of the user's is gone.
    assert_eq!(rig.settings(TIMER), json!({"minutes": 5}));
    assert_eq!(rig.key(), key);
    let texts = rig.installed_page();
    let wanted = [
        "Blocked, its version was revoked",
        REASON,
        "Your keys and their settings stay",
        "There is no safe version",
    ];
    assert_has(&texts, &wanted);
}

#[test]
fn plugins_revoked_together_are_all_named() {
    let mut rig = Rig::new();
    for id in [TIMER, DECKLY, COMMUNITY] {
        rig.install(id);
    }
    rig.market.fixture.revoke(TIMER, &v("0.0.1"), WHY);
    rig.revoke(COMMUNITY, "0.0.1");
    rig.check_now();
    rig.is(TIMER, "0.0.1", blocked());
    rig.is(COMMUNITY, "0.0.1", blocked());
    wait("the message", || {
        let notice = runtime::lock(&rig.state).notice.clone();
        notice.is_some_and(|(text, _)| {
            [
                "2 plugins",
                "Sample Focus Timer (",
                "Sample Translator (",
                REASON,
            ]
            .iter()
            .all(|wanted| text.contains(wanted))
        })
    });
    rig.is(DECKLY, "0.0.1", Status::Running);
}

#[test]
fn a_start_asks_for_notices_at_once() {
    let mut rig = Rig::new();
    rig.install(TIMER);
    rig.revoke(TIMER, "0.0.1");
    let source = rig.screen.window.source.clone();
    let updates = Updates::with_clock(source, rig.state.clone(), Arc::new(|| {}), clock);
    updates.set_enabled(false);
    updates.look();
    rig.is(TIMER, "0.0.1", blocked());
}

#[test]
fn a_failed_check_changes_nothing_and_a_new_signer_can_lift_a_notice() {
    let mut rig = Rig::new();
    rig.install(TIMER);
    rig.install(DECKLY);
    rig.turn_off(DECKLY);
    let good = rig.market.fixture.catalog.clone();
    rig.revoke(TIMER, "0.0.1");
    rig.revoke(DECKLY, "0.0.1");
    rig.check_now();
    rig.is(TIMER, "0.0.1", blocked());
    rig.is(DECKLY, "0.0.1", blocked());
    rig.market.set_offline();
    rig.check_now();
    rig.is(TIMER, "0.0.1", blocked());

    // The same signer cannot take it back: the catalog is refused.
    rig.market.fixture.catalog = good;
    rig.market.fixture.revocations.revocations.clear();
    rig.publish();
    rig.check_now();
    assert!(matches!(
        rig.screen.window.problem,
        Some(Problem::Refused(_))
    ));
    rig.is(TIMER, "0.0.1", blocked());

    // It was a stolen one.
    rig.market.authority.publisher = TestKey::new().unwrap();
    rig.market.authority.issue_root().unwrap();
    rig.publish();
    rig.check_now();
    assert!(rig.screen.window.problem.is_none());
    rig.running(TIMER);
    rig.is(DECKLY, "0.0.1", Status::Disabled);
    rig.market.set_offline();
    rig.restart();
    rig.running(TIMER);
    rig.is(DECKLY, "0.0.1", Status::Disabled);
}

#[test]
fn a_revoked_copy_can_be_updated_and_no_way_leads_back() {
    let mut rig = Rig::new();
    rig.forget_saved(TIMER);
    rig.install(TIMER);
    rig.set(TIMER, json!({"minutes": 5}));
    rig.release(TIMER, "0.0.2", |_| {});
    rig.revoke(TIMER, "0.0.1");
    rig.check_now();
    rig.is(TIMER, "0.0.1", blocked());
    assert_eq!(rig.count(), 1);
    let texts = rig.screen.open(TIMER);
    assert_has(&texts, &["You can update to version 0.0.2"]);
    rig.click("  Update");
    assert_eq!(rig.finish(TIMER), None);
    rig.is(TIMER, "0.0.2", Status::Running);
    assert_eq!(rig.settings(TIMER), json!({"minutes": 5}));
    assert!(rig.copy(TIMER).kept.is_none());
}

#[test]
fn going_back_is_offered_only_to_what_is_not_revoked() {
    let mut rig = Rig::updated(TIMER, |_| {});
    let asked = rig.copy(TIMER);
    assert!(asked.kept.is_some());
    rig.revoke(TIMER, "0.0.1");
    rig.check_now();
    wait("the notice", || rig.copy(TIMER).kept.is_none());
    rig.is(TIMER, "0.0.2", Status::Running);
    assert!(!rig.screen.open(TIMER).contains("Go back to"));
    // Nor done for somebody who asked before.
    let window = &rig.screen.window;
    window.manager.roll_back(&asked);
    let why = rig.finish(TIMER).unwrap();
    assert!(why.contains("was revoked and is blocked"), "{why}");
    rig.is(TIMER, "0.0.2", Status::Running);
    drop(rig);

    let mut rig = Rig::updated(TIMER, |_| {});
    rig.revoke(TIMER, "0.0.2");
    rig.check_now();
    rig.is(TIMER, "0.0.2", blocked());
    let texts = rig.screen.open(TIMER);
    assert_has(&texts, &["You can go back to version 0.0.1"]);
    assert_eq!(rig.go_back(TIMER), None);
    rig.is(TIMER, "0.0.1", Status::Running);
}

#[test]
fn a_copy_added_by_hand_is_known_by_its_package() {
    let mut rig = Rig::new();
    rig.install_by_hand(TIMER);
    rig.release(TIMER, "0.0.2", |_| {});
    rig.revoke(TIMER, "0.0.1");
    rig.check_now();
    rig.is(TIMER, "0.0.1", blocked());
    // It is not from there, so it is not updated from there either.
    let texts = rig.installed_page();
    assert_has(&texts, &["remove it and install version 0.0.2"]);
    let file = rig.root.path().join(format!("{TIMER}.decklyPlugin"));
    rig.host.remove(TIMER).unwrap();
    let why = rig.host.install(&file).unwrap_err();
    assert!(why.contains(REASON), "{why}");
    assert!(rig.host.plugins().is_empty());
}

/// A mistake or a stolen signer can list what the same snapshot revokes.
#[test]
fn a_revoked_release_that_is_still_listed_is_not_offered() {
    let mut rig = Rig::new();
    let good = rig.market.fixture.catalog.clone();
    rig.revoke(TIMER, "0.0.1");
    rig.market.fixture.catalog = good;
    rig.publish();
    let before = rig.screen.window.index.clone().unwrap();
    let old = before.get(TIMER).unwrap().clone();
    rig.check_now();
    assert!(rig.screen.window.problem.is_none());
    let index = rig.screen.window.index.clone().unwrap();
    assert!(index.get(TIMER).is_none());
    assert!(index.get(DECKLY).is_some());
    // Not even for a window that still shows it.
    let source = rig.screen.window.source.clone().unwrap();
    let window = &rig.screen.window;
    window.manager.install(&source, &old);
    assert!(rig.finish(TIMER).is_some());
    rig.untouched();
}

#[test]
fn a_paused_plugin_says_why_and_its_copies_go_on() {
    let mut rig = Rig::outdated(TIMER, |_| {});
    rig.market.fixture.suspend(TIMER, "Under review.");
    rig.publish();
    rig.check_now();
    assert_eq!(rig.count(), 0);
    let texts = rig.screen.open(TIMER);
    let wanted = [
        "The maintainers paused this plugin: Under review. For now",
        "The copy on this computer goes on as it is.",
        "Version 0.0.1 is installed",
        "Running",
    ];
    assert_has(&texts, &wanted);
    assert!(!texts.contains("Version 0.0.2 is available"), "{texts}");
    assert!(!texts.contains("Not available on this computer"), "{texts}");
    let why = rig.update_past_the_window(TIMER, Vec::new());
    assert!(why.is_some());
    rig.is(TIMER, "0.0.1", Status::Running);

    // Everybody else sees it as well, and cannot install it.
    rig.host.remove(TIMER).unwrap();
    rig.restart();
    let texts = rig.screen.settle();
    assert_has(&texts, &["Paused by the maintainers"]);
    assert!(!offers_install(&rig.screen.open(TIMER)));
    let plugin = rig.screen.window.selected.clone().unwrap();
    let source = rig.screen.window.source.clone().unwrap();
    let window = &rig.screen.window;
    window.manager.install(&source, &plugin);
    assert!(rig.finish(TIMER).is_some());
    assert!(rig.host.plugins().is_empty());
}

#[test]
fn a_plugin_that_is_not_listed_any_more_still_gets_updates() {
    let mut rig = Rig::outdated(TIMER, |_| {});
    rig.market.fixture.unlist(TIMER, "It moved elsewhere.");
    rig.publish();
    rig.check_now();
    assert_eq!(rig.count(), 1);
    assert!(rig.screen.window.found().rows.iter().all(|r| r.id != TIMER));
    let texts = rig.screen.open(TIMER);
    assert_has(&texts, &["not listed any more: It moved elsewhere. Copies"]);
    let plugin = rig.screen.window.selected.clone().unwrap();
    rig.click("  Update");
    assert_eq!(rig.finish(TIMER), None);
    rig.is(TIMER, "0.0.2", Status::Running);

    // But it is not installed anew.
    rig.host.remove(TIMER).unwrap();
    rig.restart();
    assert!(!offers_install(&rig.screen.open(TIMER)));
    let source = rig.screen.window.source.clone().unwrap();
    let window = &rig.screen.window;
    window.manager.install(&source, &plugin);
    assert!(rig.finish(TIMER).is_some());
    assert!(rig.host.plugins().is_empty());
}

#[test]
fn a_plugin_nobody_looks_after_names_another_one() {
    let mut rig = Rig::new();
    let fixture = &mut rig.market.fixture;
    fixture.deprecate(TIMER, "Nobody looks after it.", DECKLY);
    rig.publish();
    rig.check_now();
    let texts = rig.screen.open(TIMER);
    assert_has(
        &texts,
        &["no longer recommended: Nobody looks after it. Use"],
    );
    // It can be installed all the same.
    assert!(offers_install(&texts));
    rig.click("Show it");
    assert_eq!(rig.screen.window.selected.as_ref().unwrap().id, DECKLY);
}

/// Three downloads at a time are under way and others wait for them.
#[test]
fn a_notice_does_not_wait_for_installs() {
    let mut rig = Rig::new();
    rig.install(TIMER);
    let ids = [
        "com.example.dice",
        "com.example.score",
        "com.example.captions",
        DECKLY,
        COMMUNITY,
    ];
    for id in ids {
        // Longer than the test, unless it is cancelled.
        rig.serve(id, |bytes| {
            let rate = bytes.len() / 60;
            Serve::Slow(bytes, rate.max(1))
        });
    }
    let window = &rig.screen.window;
    let index = window.index.clone().unwrap();
    for id in ids {
        window.install(index.get(id).unwrap());
    }
    let manager = window.manager.clone();
    let step = |id: &str| manager.task(id).map(|t| t.step);
    let waiting = || ids.into_iter().filter(|id| step(id) == Some(Step::Waiting));
    let loading = || {
        let loads = |id: &&str| matches!(step(id), Some(Step::Downloading(n)) if n > 0);
        ids.into_iter().filter(loads).count()
    };
    wait("the installs", || loading() == 3 && waiting().count() == 2);
    let next = waiting().next().unwrap();
    rig.market.fixture.revoke(TIMER, &v("0.0.1"), WHY);
    rig.market.fixture.revoke(next, &v("0.0.1"), WHY);
    let generation = rig.generation + 1;
    rig.generation = generation;
    let files = rig
        .market
        .fixture
        .publish(&rig.market.authority, |edition| {
            edition.generation = generation;
            edition.revision = generation;
            edition.expires += Duration::from_secs(DAY);
        });
    *rig.market.served.lock().unwrap() = Some(files);
    rig.later(4);
    rig.look();
    rig.is(TIMER, "0.0.1", blocked());
    assert_eq!((loading(), waiting().count()), (3, 2));

    // The one that waits and was revoked meanwhile is not installed.
    for id in ids.into_iter().filter(|id| *id != next) {
        manager.cancel(id);
    }
    assert!(rig.finish(next).is_some());
    for id in ids {
        rig.finish(id);
    }
    assert_eq!(rig.host.plugins().len(), 1);
}
