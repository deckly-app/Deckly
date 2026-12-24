use deckly_sdk::prelude::*;
use deckly_sdk::testing::Harness;
use serde_json::json;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(10);
const SETTLE: Duration = Duration::from_millis(150);

/// The label of every tick received, in order.
static TICKS: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Held by a test to keep the dispatcher busy inside a `key_down`.
static GATE: Mutex<()> = Mutex::new(());

#[derive(Clone, Default, Serialize, Deserialize)]
struct Config {
    label: String,
    period_ms: u64,
    /// Second period, set on key down: replaces the timer.
    then_ms: Option<u64>,
    stop_on_down: bool,
    block_on_down: bool,
}

#[derive(Default)]
struct Ticker;

impl Action for Ticker {
    const ID: &'static str = "com.example.timers.ticker";
    const NAME: &'static str = "Ticker";
    type Settings = Config;

    fn key_appear(&mut self, key: &Key<Self>) {
        let config = key.settings();
        if config.period_ms > 0 {
            key.every(Duration::from_millis(config.period_ms));
        }
    }

    fn key_down(&mut self, key: &Key<Self>) {
        let config = key.settings();
        if config.block_on_down {
            drop(GATE.lock().unwrap_or_else(|p| p.into_inner()));
        }
        if config.stop_on_down {
            key.stop_timer();
        }
        if let Some(ms) = config.then_ms {
            key.every(Duration::from_millis(ms));
        }
    }

    fn tick(&mut self, key: &Key<Self>) {
        TICKS
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(key.settings().label);
    }
}

fn plugin() -> Plugin {
    Plugin::new("com.example.timers", "Timers").action::<Ticker>()
}

fn count(label: &str) -> usize {
    TICKS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .filter(|l| *l == label)
        .count()
}

fn wait_for_ticks(label: &str, at_least: usize) {
    let start = Instant::now();
    while count(label) < at_least {
        assert!(start.elapsed() < WAIT, "no ticks for {label}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_tick_of_the_old_key_does_not_reach_the_new_one() {
    let mut deck = Harness::start(plugin());
    deck.appear(
        "blocker",
        "ticker",
        json!({ "label": "blocker", "block_on_down": true }),
    );
    deck.appear(
        "key",
        "ticker",
        json!({ "label": "stale-old", "period_ms": 10 }),
    );
    wait_for_ticks("stale-old", 1);

    // Keep the dispatcher busy so the old timer queues ticks behind the
    // key's disappear and appear.
    let gate = GATE.lock().unwrap_or_else(|p| p.into_inner());
    deck.key_down("blocker");
    std::thread::sleep(SETTLE);
    deck.disappear("key");
    deck.appear(
        "key",
        "ticker",
        json!({ "label": "stale-new", "period_ms": 3_600_000 }),
    );
    std::thread::sleep(SETTLE);
    drop(gate);

    deck.finish().expect("the plugin ends cleanly");
    assert_eq!(
        count("stale-new"),
        0,
        "the new key got a tick of the old one"
    );
}

#[test]
fn a_new_timer_replaces_the_old_one() {
    let mut deck = Harness::start(plugin());
    deck.appear(
        "key",
        "ticker",
        json!({ "label": "replace", "period_ms": 3_600_000, "then_ms": 10 }),
    );
    assert_eq!(count("replace"), 0);
    deck.key_down("key");
    wait_for_ticks("replace", 2);
    deck.finish().expect("the plugin ends cleanly");
}

#[test]
fn stopping_a_timer_stops_its_ticks() {
    let mut deck = Harness::start(plugin());
    deck.appear(
        "key",
        "ticker",
        json!({ "label": "stop", "period_ms": 10, "stop_on_down": true }),
    );
    wait_for_ticks("stop", 1);
    deck.key_down("key");
    // Ticks queued before the stop may still arrive; then none.
    std::thread::sleep(SETTLE);
    let after = count("stop");
    std::thread::sleep(SETTLE * 2);
    assert_eq!(count("stop"), after);
    deck.finish().expect("the plugin ends cleanly");
}
