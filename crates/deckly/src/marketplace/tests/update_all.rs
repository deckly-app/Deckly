//! "Update all", from the button to the plugins that run after it.

use super::super::super::update_all::{State, UpdateAll};
use super::*;

#[path = "killed.rs"]
mod killed;
#[path = "queue.rs"]
mod queue;
#[path = "scale.rs"]
mod scale;

const DICE: &str = "com.example.dice";
const SCORE: &str = "com.example.score";
const CAPTIONS: &str = "com.example.captions";

/// Leaves a line in `overlap.txt` when another plugin with this script starts
/// at the same time.
const ALONE: &str = "mkdir ../../starting || echo no >> ../../overlap.txt\nsleep 0.02\n\
                     rmdir ../../starting\ncat ready\ncat >/dev/null";
/// Takes a while to say that it is ready.
const LATE: &str = "sleep 1\ncat ready\ncat >/dev/null";

impl Rig {
    /// Installs the first version of all of these, past the window.
    fn with_plugins(ids: &[&str]) -> Self {
        let mut rig = Self::new();
        rig.install_all(ids);
        rig
    }

    fn install_all(&mut self, ids: &[&str]) {
        let window = &self.screen.window;
        let index = window.index.clone().unwrap();
        for id in ids {
            window.install(index.get(id).unwrap());
        }
        for id in ids {
            assert_eq!(self.finish(id), None);
            self.is(id, "0.0.1", Status::Running);
        }
    }

    /// Lists version 0.0.2 of all of these. The window knows.
    fn newer(&mut self, ids: &[&str], run: &str) {
        for id in ids {
            let fixture = &mut self.market.fixture;
            fixture.add_release(id, v("0.0.2"), |new| new.run = run.into());
        }
        self.publish();
        self.check_now();
        self.updates_page();
    }

    /// Presses "Update all" and waits for what the question says.
    fn ask(&mut self) -> String {
        self.click("  Update all");
        let screen = &mut self.screen;
        wait("the comparison", || {
            screen.frame(Vec::new());
            let question = screen.window.update_all.as_ref();
            question.is_some_and(|q| q.waiting() == 0)
        });
        self.screen.settle()
    }

    fn update_all(&mut self, count: usize) {
        self.ask();
        self.click(&match count {
            1 => "  Update 1 plugin".to_owned(),
            n => format!("  Update {n} plugins"),
        });
        assert!(self.screen.window.update_all.is_none());
    }

    fn all(&self) -> UpdateAll {
        self.screen.window.manager.all().unwrap()
    }

    #[track_caller]
    fn all_done(&self) -> UpdateAll {
        wait("all updates", || !self.all().runs());
        self.all()
    }

    #[track_caller]
    fn state(&self, id: &str) -> State {
        self.all().get(id).unwrap().state.clone()
    }

    /// How often this version of the plugin was started.
    fn started(&self, id: &str, version: &str) -> usize {
        let log = std::fs::read_to_string(self.root.path().join("started.txt"));
        let line = format!("{id} {version}");
        log.unwrap_or_default()
            .lines()
            .filter(|l| *l == line)
            .count()
    }

    fn put(&self, id: &str, version: &str, serve: impl FnOnce(Vec<u8>) -> Serve) {
        let mut all = self.market.fixture.packages.iter();
        let ours = |path: &str| path.contains(&format!("v{version}/{id}."));
        let (path, bytes) = all.find(|(path, _)| ours(path)).unwrap();
        self.market.packages.put(path, serve(bytes.clone()));
    }

    fn told(&self) -> String {
        let notice = runtime::lock(&self.state).notice.clone();
        notice.map(|n| n.0).unwrap_or_default()
    }
}

/// Longer than any test, unless it is cancelled.
fn endless(bytes: Vec<u8>) -> Serve {
    let rate = (bytes.len() / 60).max(1);
    Serve::Slow(bytes, rate)
}

#[test]
fn more_than_a_hundred_are_updated_with_three_downloads_and_one_start_at_a_time() {
    const COUNT: usize = 104;
    let mut rig = Rig::with(TestHost::new(12 + COUNT));
    let ids: Vec<String> = (12..12 + COUNT)
        .map(|n| format!("com.example.number-{n}"))
        .collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    // An unrelated one, and one that is installed in between.
    rig.install_all(&[DECKLY]);
    rig.install_all(&ids);
    rig.newer(&[&ids[..], &[DICE]].concat(), ALONE);
    for id in &ids {
        rig.put(id, "0.0.2", |bytes| {
            let rate = bytes.len() * 20;
            Serve::Slow(bytes, rate)
        });
    }
    rig.market.packages.most_at_once();
    assert_eq!(rig.count(), COUNT);
    let texts = rig.ask();
    assert_has(
        &texts,
        &[
            "Update 104 plugins?",
            "Running plugins restart, each one once",
            "0.0.1 to 0.0.2",
        ],
    );
    // Nothing happens before the yes.
    assert!(rig.screen.window.manager.all().is_none());
    rig.click("  Update 104 plugins");
    let dice = rig.screen.window.index.as_ref().unwrap().get(DICE).cloned();
    let line = rig.screen.window.manager.clone();
    let (mut most_threads, mut asked, mut dice_at) = (0, false, None);
    let mut slowest = Duration::ZERO;
    // The first start of a new program takes long on macOS, and there are
    // more than a hundred, one after another.
    wait_up_to(Duration::from_secs(180), "all updates", || {
        most_threads = most_threads.max(line.workers());
        let start = Instant::now();
        rig.screen.frame(Vec::new());
        slowest = slowest.max(start.elapsed());
        let all = rig.all();
        let done = all.count(|s| *s == State::Updated);
        if done >= 5 && !asked {
            asked = true;
            rig.screen.window.install(dice.as_ref().unwrap());
        }
        if asked && dice_at.is_none() && rig.step(DICE).is_none() {
            dice_at = Some(done);
        }
        !all.runs()
    });
    let all = rig.all();
    assert_eq!(all.count(|s| *s == State::Updated), COUNT);
    assert_eq!(rig.told(), "Plugin updates: 104 updated");
    // What the user asked for by itself did not wait for all the others.
    assert!(dice_at.is_some_and(|at| at < 20), "{dice_at:?}");
    assert_eq!(rig.market.packages.most_at_once(), 3);
    assert!(most_threads <= 3, "{most_threads}");
    assert!(!rig.root.path().join("overlap.txt").exists());
    eprintln!("the slowest frame took {slowest:?}");
    for id in &ids {
        rig.is(id, "0.0.2", Status::Running);
        assert_eq!((rig.started(id, "0.0.1"), rig.started(id, "0.0.2")), (1, 1));
    }
    assert_eq!(rig.started(DECKLY, "0.0.1"), 1);
    assert_eq!(rig.status(DECKLY), Some(Status::Running));
    assert_eq!(rig.count(), 0);
    wait("the end of the threads", || line.workers() == 0);
    rig.no_downloads_left();
}

/// Everything that has a newer version and must not get it this way.
#[test]
fn what_is_not_part_of_it_is_named_and_stays_as_it_is() {
    const LEFT: &str = "com.example.number-12";
    const PAUSED: &str = "com.example.number-13";
    const ELSEWHERE: &str = "com.example.number-14";
    const SOLD: &str = "com.example.number-15";
    const REVOKED: &str = "com.example.number-16";
    const MANUAL: &str = "com.example.number-17";
    const LINKED: &str = "com.example.number-18";
    let mut rig = Rig::with(TestHost::new(20));
    rig.forget_saved(LEFT);
    let here = [
        TIMER, DICE, COMMUNITY, SCORE, LEFT, PAUSED, ELSEWHERE, SOLD, REVOKED,
    ];
    rig.install_all(&here);
    rig.install_by_hand(MANUAL);
    // Linked as the plugin tool does it.
    rig.install_by_hand(LINKED);
    let project = rig.root.path().join("project");
    let installed = rig.root.path().join("plugins").join(LINKED);
    crate::marketplace::fixtures::plugin::copy_dir(&installed, &project);
    rig.host.remove(LINKED).unwrap();
    let links = json!({"plugins": {LINKED: project}});
    let file = rig.root.path().join("dev-plugins.json");
    std::fs::write(file, links.to_string()).unwrap();
    rig.host.rescan();
    rig.running(LINKED);
    rig.turn_off(DICE);
    let key = KeyConfig::new(format!("{SCORE}.action2"), json!({}));
    runtime::lock(&rig.state).profiles[0].pages[0]
        .keys
        .insert(9, key);

    let fixture = &mut rig.market.fixture;
    for id in [TIMER, DICE, LEFT, PAUSED, MANUAL, LINKED] {
        fixture.add_release(id, v("0.0.2"), |_| {});
    }
    fixture.add_release(COMMUNITY, v("0.0.2"), |new| {
        new.publisher.name = "Sample Arcade Two".into();
    });
    // Its action is on a key.
    fixture.add_release(SCORE, v("0.0.2"), |new| new.release.actions.truncate(1));
    fixture.add_release(ELSEWHERE, v("0.0.2"), |new| {
        new.release.deckly.min = v("0.0.99");
    });
    fixture.add_release(SOLD, v("0.0.2"), |new| {
        new.publisher.id = "somebody-else".into();
    });
    fixture.suspend(PAUSED, "Under review.");
    fixture.revoke(REVOKED, &v("0.0.1"), "It is harmful.");
    rig.publish();
    rig.screen.window.manager.updates().leave(LEFT, "0.0.2");
    rig.check_now();
    // High enough for the whole list.
    rig.screen.size.y = 2600.0;
    let texts = rig.updates_page();
    // With the two to review, and without the one the user went back from.
    assert_has(&texts, &["4 updates are available"]);

    let texts = rig.ask();
    assert_has(
        &texts,
        &[
            "Update 2 plugins?",
            "Plugins that are turned off stay off",
            "Not part of this: review them first",
            "Left out; they stay as they are",
            "You went back from version 0.0.2.",
            "The maintainers paused it: Under review.",
            "Version 0.0.2 does not work on this computer. It needs Deckly 0.0.99",
            "The newer version is from another publisher.",
            "It was revoked and has no other version: It is harmful.",
            "You added it from a file or folder.",
            "It is linked from a project folder for development.",
        ],
    );
    rig.click("  Update 2 plugins");
    let all = rig.all_done();
    assert_eq!((all.entries.len(), all.left_out.len()), (4, 7));
    assert_eq!(all.summary(), "2 updated, 2 to review");
    rig.is(TIMER, "0.0.2", Status::Running);
    // Never started only to see whether it would.
    rig.is(DICE, "0.0.2", Status::Disabled);
    assert_eq!(rig.started(DICE, "0.0.2"), 0);
    for id in [COMMUNITY, SCORE] {
        assert_eq!(rig.state(id), State::Review);
    }
    for id in [COMMUNITY, SCORE, LEFT, PAUSED, ELSEWHERE, SOLD, MANUAL] {
        rig.is(id, "0.0.1", Status::Running);
        assert_eq!((rig.started(id, "0.0.1"), rig.started(id, "0.0.2")), (1, 0));
    }
    rig.is(REVOKED, "0.0.1", Status::Blocked("It is harmful".into()));
    assert_eq!(rig.origin(MANUAL), Some(Origin::Manual));
    assert_eq!(rig.origin(LINKED), Some(Origin::Development));
    rig.is(LINKED, "0.0.1", Status::Running);

    // A review from its page ends in the same list.
    let texts = rig.screen.settle();
    assert_has(&texts, &["Updates: 2 updated, 2 to review", "To review"]);
    rig.screen.open(COMMUNITY);
    rig.concerns();
    rig.click("  Update");
    assert_eq!(rig.finish(COMMUNITY), None);
    assert_eq!(rig.state(COMMUNITY), State::Updated);
}

#[test]
fn a_failure_does_not_stop_the_others_and_only_failures_are_tried_again() {
    let ids = [TIMER, DICE, SCORE, CAPTIONS, DECKLY];
    let mut rig = Rig::with_plugins(&ids);
    let fixture = &mut rig.market.fixture;
    for id in ids {
        fixture.add_release(id, v("0.0.2"), |new| {
            if id == CAPTIONS {
                new.run = "exit 3".into();
            }
        });
    }
    rig.publish();
    rig.put(SCORE, "0.0.2", |_| Serve::Missing);
    rig.check_now();
    rig.updates_page();
    rig.update_all(5);
    let all = rig.all_done();
    assert_eq!(all.summary(), "3 updated, 2 failed");
    assert_eq!(rig.told(), "Plugin updates: 3 updated, 2 failed");
    let failed = |rig: &Rig, id: &str, wanted: &str| {
        let State::Failed(why) = rig.state(id) else {
            panic!("{id} did not fail");
        };
        assert!(why.contains(wanted), "{why}");
        rig.is(id, "0.0.1", Status::Running);
    };
    failed(&rig, SCORE, "no longer where");
    failed(&rig, CAPTIONS, "the previous one was put back");
    for id in [TIMER, DICE, DECKLY] {
        rig.is(id, "0.0.2", Status::Running);
    }
    let texts = rig.screen.settle();
    let wanted = [
        "Updates: 3 updated, 2 failed",
        "Failed; the version before stays",
        "Try failed again",
        "0.0.1 to 0.0.2: ",
    ];
    assert_has(&texts, &wanted);
    // Each failure is told once: `settle` returns two frames.
    assert_eq!(texts.matches("no longer where").count(), 2);

    // One can be downloaded now, the other one was repaired.
    rig.release(CAPTIONS, "0.0.3", |_| {});
    rig.check_now();
    rig.click("  Try failed again");
    let all = rig.all_done();
    assert_eq!(all.summary(), "5 updated");
    rig.is(SCORE, "0.0.2", Status::Running);
    rig.is(CAPTIONS, "0.0.3", Status::Running);
    for id in [TIMER, DICE, DECKLY] {
        assert_eq!(rig.started(id, "0.0.2"), 1);
    }
    rig.click("Dismiss");
    assert!(rig.screen.window.manager.all().is_none());
    assert!(rig.screen.window.manager.all_tasks().is_empty());
    rig.no_downloads_left();
}

#[test]
fn cancelling_keeps_what_is_done_and_leaves_the_rest_as_it_was() {
    let ids = [CAPTIONS, DECKLY, DICE, SCORE, TIMER, COMMUNITY];
    let mut rig = Rig::with_plugins(&ids);
    rig.newer(&ids, RUNS);
    // By name: Captions, Clock, Dice, Focus Timer, Scoreboard, Translator.
    for id in [DECKLY, DICE, TIMER, SCORE, COMMUNITY] {
        rig.put(id, "0.0.2", endless);
    }
    rig.update_all(6);
    let manager = rig.screen.window.manager.clone();
    let step = |id: &str| manager.task(id).map(|t| t.step);
    wait("three downloads and two that wait", || {
        let loads = |id: &&&str| matches!(step(id), Some(Step::Downloading(n)) if n > 0);
        let waits = |id: &&&str| step(id) == Some(Step::Waiting);
        let count = (
            ids.iter().filter(loads).count(),
            ids.iter().filter(waits).count(),
        );
        rig.all().count(|s| *s == State::Updated) == 1 && count == (3, 2)
    });
    let texts = rig.screen.frame(Vec::new());
    assert_has(&texts, &["Updating, 1 of 6 done", "2 waiting."]);
    let start = Instant::now();
    rig.click("  Cancel the rest");
    let all = rig.all_done();
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_eq!(all.summary(), "1 updated, 5 cancelled");
    rig.is(CAPTIONS, "0.0.2", Status::Running);
    for id in &ids[1..] {
        rig.is(id, "0.0.1", Status::Running);
        assert_eq!((rig.started(id, "0.0.1"), rig.started(id, "0.0.2")), (1, 0));
    }
    assert!(manager.all_tasks().is_empty());
    rig.no_downloads_left();

    // They are on offer as before.
    for id in &ids[1..] {
        rig.put(id, "0.0.2", Serve::File);
    }
    assert_has(&rig.screen.settle(), &["5 updates are available"]);
    rig.update_all(5);
    assert_eq!(rig.all_done().summary(), "5 updated");
    assert_eq!(rig.started(CAPTIONS, "0.0.2"), 1);
}

/// What a plugin of the fixtures does.
const RUNS: &str = "cat ready\ncat >/dev/null";

/// The one that is being put in place finishes; those that are downloaded and
/// wait for it do not start.
#[test]
fn cancelling_stops_at_a_safe_point() {
    let ids = [CAPTIONS, DICE, TIMER];
    let mut rig = Rig::with_plugins(&ids);
    rig.newer(&ids, LATE);
    rig.update_all(3);
    let manager = rig.screen.window.manager.clone();
    let count = |step: &Step| {
        let tasks = manager.all_tasks();
        tasks.iter().filter(|(_, t)| t.step == *step).count()
    };
    wait("one that starts and two that are ready", || {
        count(&Step::Activating) == 1 && count(&Step::Ready) == 2
    });
    manager.cancel_all();
    // At once, not after the start.
    wait("the other two", || {
        rig.all().count(|s| *s == State::Cancelled) == 2
    });
    assert!(rig.all().runs());
    assert_eq!(rig.all_done().summary(), "1 updated, 2 cancelled");
    let new = ids.iter().filter(|id| rig.copy(id).version == "0.0.2");
    assert_eq!(new.count(), 1);
    assert_eq!(rig.log().iter().filter(|v| *v == "0.0.2").count(), 1);
    rig.no_downloads_left();
}

#[test]
fn a_release_that_is_revoked_meanwhile_is_not_installed_and_the_rest_goes_on() {
    let ids = [CAPTIONS, DECKLY, DICE, SCORE, TIMER];
    let mut rig = Rig::with_plugins(&ids);
    rig.newer(&ids, RUNS);
    for id in [CAPTIONS, DECKLY, DICE] {
        rig.put(id, "0.0.2", |bytes| {
            let rate = bytes.len();
            Serve::Slow(bytes, rate)
        });
    }
    rig.update_all(5);
    wait("one that waits", || rig.step(TIMER) == Some(Step::Waiting));
    // Of one the new version, of another one the installed one.
    let fixture = &mut rig.market.fixture;
    fixture.revoke(TIMER, &v("0.0.2"), "It is harmful.");
    fixture.revoke(SCORE, &v("0.0.1"), "It is harmful too.");
    let generation = rig.generation + 1;
    rig.generation = generation;
    let files = fixture.publish(&rig.market.authority, |edition| {
        edition.generation = generation;
        edition.revision = generation;
        edition.expires += Duration::from_secs(DAY);
    });
    *rig.market.served.lock().unwrap() = Some(files);
    AHEAD.store(5 * 60 * 60, Ordering::Relaxed);
    rig.screen.window.manager.updates().look();
    let all = rig.all_done();
    assert_eq!(all.summary(), "4 updated, 1 failed");
    assert!(matches!(rig.state(TIMER), State::Failed(why) if why.contains("does not allow it")));
    rig.is(TIMER, "0.0.1", Status::Running);
    assert_eq!(rig.started(TIMER, "0.0.2"), 0);
    for id in [CAPTIONS, DECKLY, DICE, SCORE] {
        rig.is(id, "0.0.2", Status::Running);
    }
    // Trying again does not get around that.
    rig.check_now();
    rig.click("  Try failed again");
    assert_eq!(rig.all_done().summary(), "4 updated, 1 failed");
    assert_has(&rig.screen.settle(), &["has no update for it any more"]);
}

#[test]
fn it_goes_on_without_the_window_and_the_next_one_shows_the_result() {
    let ids = [CAPTIONS, DICE, TIMER];
    let mut rig = Rig::with_plugins(&ids);
    rig.newer(&ids, RUNS);
    rig.put(CAPTIONS, "0.0.2", |_| Serve::Missing);
    rig.put(DICE, "0.0.2", |bytes| {
        let rate = bytes.len();
        Serve::Slow(bytes, rate)
    });
    rig.update_all(3);
    let manager = rig.screen.window.manager.clone();
    let source = rig.screen.window.source.clone();
    let reopen = |rig: &mut Rig| {
        rig.screen = Screen::with(source.clone(), manager.clone());
        rig.screen.size = vec2(1180.0, 1400.0);
        rig.updates_page()
    };
    rig.downloading(DICE);
    assert_has(&reopen(&mut rig), &["Updating, ", "of 3 done"]);
    // No window at all.
    rig.screen = Screen::new(None);
    wait("all updates", || !manager.all().unwrap().runs());
    let texts = reopen(&mut rig);
    let wanted = ["Updates: 2 updated, 1 failed", "no longer where"];
    assert_has(&texts, &wanted);
    rig.is(DICE, "0.0.2", Status::Running);
}

/// The question before it can be closed, which is a no.
#[test]
fn an_action_put_on_a_key_after_the_yes_stops_only_that_update() {
    let ids = [CAPTIONS, DECKLY];
    let mut rig = Rig::with_plugins(&ids);
    rig.market.fixture.add_release(DECKLY, v("0.0.2"), |new| {
        new.release.actions.truncate(1);
    });
    rig.newer(&[CAPTIONS], RUNS);
    rig.ask();
    rig.click("Cancel");
    assert!(rig.screen.window.update_all.is_none());
    assert!(rig.screen.window.manager.all().is_none());

    rig.put(DECKLY, "0.0.2", |bytes| Serve::Slow(bytes, 400_000));
    rig.update_all(2);
    rig.downloading(DECKLY);
    let key = KeyConfig::new(format!("{DECKLY}.action1"), json!({}));
    runtime::lock(&rig.state).profiles[0].pages[0]
        .keys
        .insert(7, key);
    assert_eq!(rig.all_done().summary(), "1 updated, 1 to review");
    rig.is(DECKLY, "0.0.1", Status::Running);
    assert_eq!(rig.started(DECKLY, "0.0.2"), 0);
    rig.click("See the update");
    assert_eq!(rig.screen.window.selected.as_ref().unwrap().id, DECKLY);
}

/// The line is not kept: what was not done is on offer after the next start.
#[test]
fn a_stop_of_deckly_leaves_whole_versions_and_the_updates_on_offer() {
    let ids = [CAPTIONS, DICE, SCORE, TIMER, DECKLY];
    let mut rig = Rig::with_plugins(&ids);
    rig.newer(&ids, RUNS);
    for id in [SCORE, TIMER, DECKLY] {
        rig.put(id, "0.0.2", endless);
    }
    // It has been started and not said anything when Deckly stops.
    let late = |new: &mut Next| new.run = "exec sleep 60".into();
    rig.release(DICE, "0.0.3", late);
    for id in [SCORE, TIMER, DECKLY] {
        rig.put(id, "0.0.2", endless);
    }
    rig.check_now();
    rig.update_all(5);
    wait("one that is done and one that starts", || {
        rig.state(CAPTIONS) == State::Updated && rig.started(DICE, "0.0.3") == 1
    });
    let before = rig.screen.window.manager.clone();
    rig.restart();
    rig.is(CAPTIONS, "0.0.2", Status::Running);
    for id in [DICE, SCORE, TIMER, DECKLY] {
        rig.is(id, "0.0.1", Status::Running);
    }
    assert!(rig.screen.window.manager.all().is_none());
    assert_has(&rig.updates_page(), &["4 updates are available"]);
    // Only for this test: a Deckly that ended has no threads.
    before.cancel_all();
    wait("the old line", || !before.all().unwrap().runs());
    rig.is(SCORE, "0.0.1", Status::Running);
}

#[test]
fn preferences_look_for_updates_now_and_once_a_day() {
    let mut rig = Rig::outdated(TIMER, |_| {});
    let updates = rig.screen.window.manager.updates().clone();
    let draw = |updates: &Updates, events: Vec<Event>| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(740.0, 541.0))),
            events,
            ..Default::default()
        };
        let mut output = rig.screen.ctx.run_ui(input, |ui| {
            crate::prefs::plugin_updates(ui, pos2(0.0, 0.0), updates);
        });
        output.textures_delta.clear();
        let mut texts = String::new();
        for shape in &output.shapes {
            collect(&shape.shape, &mut texts);
        }
        texts
    };
    let press = |updates: &Updates, at: egui::Pos2| {
        for pressed in [true, false] {
            let event = Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            draw(updates, vec![Event::PointerMoved(at), event]);
        }
    };
    draw(&updates, Vec::new());
    let wanted = [
        "Plugin Updates:",
        "Check Now",
        "once a day",
        "Last checked less than an hour ago",
    ];
    assert_has(&draw(&updates, Vec::new()), &wanted);

    // The other choices, and back.
    let wanted = [
        "Notify me about updates",
        "Keep the previous version",
        "Clear Cache",
    ];
    assert_has(&draw(&updates, Vec::new()), &wanted);
    for on in [false, true] {
        press(&updates, pos2(232.0, 131.0));
        press(&updates, pos2(432.0, 131.0));
        let settings = &runtime::lock(&rig.state).settings;
        assert_eq!(settings.notify_plugin_updates, on);
        assert_eq!(settings.keep_previous_plugins, on);
        assert!(settings.check_plugin_updates);
    }
    let files = rig.market.dir.path().join("files");
    let count = || std::fs::read_dir(&files).unwrap().count();
    assert!(count() > 0);
    press(&updates, pos2(650.0, 106.0));
    wait("the end of it", || rig.told().contains("cache was cleared"));
    assert_eq!(count(), 0);

    // The daily check can be turned off, and asking works all the same.
    press(&updates, pos2(350.0, 106.0));
    assert!(!runtime::lock(&rig.state).settings.check_plugin_updates);
    let generation = rig.generation + 1;
    let fixture = &mut rig.market.fixture;
    fixture.add_release(TIMER, v("0.0.3"), |_| {});
    let files = fixture.publish(&rig.market.authority, |edition| {
        edition.generation = generation;
        edition.revision = generation;
        edition.expires += Duration::from_secs(DAY);
    });
    *rig.market.served.lock().unwrap() = Some(files);
    updates.leave(TIMER, "0.0.2");
    assert_eq!(rig.screen.window.manager.updates().count(&rig.host), 0);
    updates.look();
    assert_eq!(updates.count(&rig.host), 0);
    press(&updates, pos2(270.0, 106.0));
    assert!(updates.checking());
    assert_has(&draw(&updates, Vec::new()), &["Checking"]);
    updates.look();
    assert!(!updates.checking() && !updates.failed());
    assert_eq!(updates.count(&rig.host), 1);
    // It only looked.
    rig.is(TIMER, "0.0.1", Status::Running);

    rig.market.set_offline();
    updates.check_now();
    updates.look();
    assert!(!updates.checking() && updates.failed());
    let wanted = ["could not be read", "Last checked"];
    assert_has(&draw(&updates, Vec::new()), &wanted);
}
