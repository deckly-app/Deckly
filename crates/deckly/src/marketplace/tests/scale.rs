//! A catalog of a thousand plugins and a queue of more than a hundred
//! updates: what has to hold, and measurements for
//! docs/marketplace/stress-results.md. Those are for a release build:
//!
//! ```sh
//! cargo test --release -p deckly measure_ -- --ignored --nocapture --test-threads 1
//! ```

use super::*;
use crate::marketplace::fixtures;
use crate::marketplace::listing::this_host;
use std::collections::BTreeSet;

const LISTED: usize = 1000;

fn wheel(points: f32) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos2(700.0, 500.0)),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -points),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        },
    ]
}

/// Every one can be reached, and what is not near is not loaded.
#[test]
fn a_thousand_plugins_can_be_scrolled_through() {
    let host = TestHost::with(fixtures::catalog_with(LISTED, LISTED as u32));
    let mut screen = Screen::new(Some(host.source()));
    screen.settle();
    let index = screen.window.index.clone().unwrap();
    let mut left: BTreeSet<String> = index
        .find("", None, false)
        .rows
        .iter()
        .map(|r| r.name.clone())
        .collect();
    assert!(left.len() > 990);
    let mut most = 0;
    for _ in 0..3000 {
        let texts = screen.frame(wheel(400.0));
        for line in texts.lines() {
            left.remove(line);
        }
        most = most.max(screen.window.icons.len());
        assert!(screen.window.waiting_icons.len() <= MAX_WAITING_ICONS);
        if left.is_empty() {
            break;
        }
    }
    // Names that are cut off on their card end in an ellipsis.
    assert!(left.len() <= 1, "{left:?}");
    assert!(most <= MAX_ICONS, "{most}");
    screen.settle();
}

// ----- measurements ------------------------------------------------------

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

fn row(what: &str, mut times: Vec<Duration>) {
    times.sort();
    let (Some(median), Some(worst)) = (times.get(times.len() / 2), times.last()) else {
        return;
    };
    let p99 = times[(times.len() * 99 / 100).min(times.len() - 1)];
    println!(
        "| {what} | {} | {:.2} | {:.2} | {:.2} |",
        times.len(),
        ms(*median),
        ms(p99),
        ms(*worst)
    );
}

fn timed<T>(work: impl FnOnce() -> T) -> (Duration, T) {
    let start = Instant::now();
    let done = work();
    (start.elapsed(), done)
}

/// Everything that the processor does for one frame: taking what arrived,
/// the layout, and the triangles for the graphics card.
fn frame(screen: &mut Screen, events: Vec<Event>) -> Duration {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), screen.size)),
        events,
        time: Some(screen.time),
        ..Default::default()
    };
    screen.time += 0.016;
    let start = Instant::now();
    screen.window.poll(&screen.ctx);
    let window = &mut screen.window;
    let mut output = screen.ctx.run_ui(input, |ui| window.contents(ui));
    output.textures_delta.clear();
    let shapes = std::mem::take(&mut output.shapes);
    let triangles = screen.ctx.tessellate(shapes, output.pixels_per_point);
    let took = start.elapsed();
    drop(triangles);
    took
}

fn header() {
    assert!(!cfg!(debug_assertions), "measure a release build");
    println!("| What | Runs | Median ms | 99% ms | Worst ms |");
    println!("| --- | --- | --- | --- | --- |");
}

#[test]
#[ignore = "a measurement; see docs/marketplace/stress-results.md"]
fn measure_large_catalogs() {
    header();
    for count in [LISTED, 5000, 10_000] {
        let host = TestHost::with(fixtures::catalog_with(count, 24));
        let bytes = serde_json::to_vec(&host.fixture.catalog).unwrap().len();
        println!("| {count} plugins, {bytes} bytes | | | | |");
        let mut first = Vec::new();
        for _ in 0..10 {
            let _ = std::fs::remove_dir_all(host.dir.path().join("trust"));
            let source = host.source();
            let (took, checked) = timed(|| source.check(&this_host()));
            let index = checked.unwrap_or_else(|e| panic!("{e:?}"));
            assert_eq!(index.all().count(), count);
            first.push(took);
        }
        row("first load: verify, save, index", first);
        let again = || {
            let source = host.source();
            timed(|| source.check(&this_host()).map(drop).unwrap()).0
        };
        row(
            "check again, nothing new",
            (0..10).map(|_| again()).collect(),
        );
        host.set_offline();
        let open = || {
            let mut screen = Screen::new(Some(host.source()));
            timed(|| {
                while screen.window.index.is_none() {
                    frame(&mut screen, Vec::new());
                    std::thread::sleep(Duration::from_millis(1));
                }
                frame(&mut screen, Vec::new());
            })
            .0
        };
        row(
            "open the window offline until cards show",
            (0..10).map(|_| open()).collect(),
        );
        let mut screen = Screen::new(Some(host.source()));
        screen.settle();
        let index = screen.window.index.clone().unwrap();
        let queries = [
            "s",
            "sa",
            "sample",
            "timer 77",
            "number-999",
            "zzz",
            "toggle lamp",
            "",
        ];
        let find = |query: &str| timed(|| index.find(query, None, false)).0;
        let times = (0..50).flat_map(|_| queries.map(find)).collect();
        row("one search", times);
        row(
            "frame, nothing moves",
            (0..300).map(|_| frame(&mut screen, Vec::new())).collect(),
        );
        let mut scroll = Vec::new();
        for _ in 0..600 {
            scroll.push(frame(&mut screen, wheel(250.0)));
        }
        row("frame while scrolling", scroll);
        let mut typed = Vec::new();
        for _ in 0..10 {
            for end in 1..="sample timer 77".len() {
                screen.window.query = "sample timer 77"[..end].into();
                screen.window.found = None;
                typed.push(frame(&mut screen, Vec::new()));
            }
        }
        row("frame with a new search in it", typed);
    }
}

#[test]
#[ignore = "a measurement; see docs/marketplace/stress-results.md"]
fn measure_a_queue_of_120_updates() {
    const COUNT: usize = 120;
    header();
    let mut totals = Vec::new();
    for round in 0..3 {
        let market = TestHost::with(fixtures::catalog_with(LISTED, LISTED as u32));
        let mut rig = Rig::with(market);
        let ids: Vec<String> = (12..12 + COUNT)
            .map(|n| format!("com.example.number-{n}"))
            .collect();
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        let (install, ()) = timed(|| rig.install_all(&ids));
        rig.newer(&ids, RUNS);
        rig.screen.size = SIZE.into();
        rig.screen.settle();
        let still = |rig: &mut Rig| {
            (0..200)
                .map(|_| frame(&mut rig.screen, Vec::new()))
                .collect()
        };
        let installed = still(&mut rig);
        rig.screen.window.view = View::Discover;
        rig.screen.settle();
        let discover = still(&mut rig);
        rig.installed_page();
        rig.screen.size.y = 1400.0;
        let (compare, _) = timed(|| rig.ask());
        rig.click(&format!("  Update {COUNT} plugins"));
        rig.screen.size = SIZE.into();
        let start = Instant::now();
        let mut during = Vec::new();
        let mut most = 0;
        while rig.all().runs() {
            during.push(frame(
                &mut rig.screen,
                wheel(if during.len() % 200 < 100 {
                    60.0
                } else {
                    -60.0
                }),
            ));
            most = most.max(threads());
            std::thread::sleep(Duration::from_millis(8));
        }
        let total = start.elapsed();
        assert_eq!(rig.all().summary(), format!("{COUNT} updated"));
        assert_eq!(rig.market.packages.most_at_once().max(most), 3);
        for id in &ids {
            assert_eq!(rig.started(id, "0.0.2"), 1);
        }
        println!(
            "| run {}: install {COUNT} | 1 | {:.0} | | |",
            round + 1,
            ms(install)
        );
        println!(
            "| compare {COUNT} before the question | 1 | {:.0} | | |",
            ms(compare)
        );
        row("frame, Installed with all of them", installed);
        row("frame, Discover", discover);
        row("frame during the queue, scrolling", during);
        totals.push(total);
    }
    row("the whole queue of 120", totals);
}
