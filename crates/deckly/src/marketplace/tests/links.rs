//! Links that open a plugin's page.

use super::*;
use crate::link::Link;

const NOT_LISTED: &str = "This plugin is not in the Marketplace";

fn follow(screen: &mut Screen, id: &str) {
    let ctx = screen.ctx.clone();
    screen.window.follow(&ctx, Link::Plugin(id.into()));
}

#[test]
fn a_link_opens_the_page_and_installs_nothing() {
    let host = TestHost::new(5);
    let mut screen = Screen::new(Some(host.source()));
    // Before any catalog is there.
    follow(&mut screen, "com.example.sky");
    let texts = screen.settle();
    assert_has(&texts, &["Back to Discover"]);
    assert!(offers_install(&texts), "{texts}");
    assert!(screen.window.consent.is_none());
    assert_eq!(
        screen.window.selected.as_ref().unwrap().id,
        "com.example.sky"
    );
    assert_eq!(screen.window.linked, None);
    // And another one, with the catalog there.
    follow(&mut screen, "com.example.dice");
    assert_eq!(
        screen.window.selected.as_ref().unwrap().id,
        "com.example.dice"
    );
}

#[test]
fn a_plugin_that_is_not_listed_is_said_so() {
    let host = TestHost::new(5);
    let mut screen = Screen::new(Some(host.source()));
    follow(&mut screen, "com.example.unknown");
    assert_has(&screen.frame(Vec::new()), &["Looking for the plugin"]);
    let texts = screen.settle();
    assert_has(
        &texts,
        &[NOT_LISTED, "com.example.unknown", "Browse plugins"],
    );
    screen.window.show_category(None);
    assert!(!screen.settle().contains(NOT_LISTED));
}

#[test]
fn without_a_network_a_saved_plugin_still_opens() {
    let host = TestHost::new(5);
    Screen::new(Some(host.source())).settle();
    host.set_offline();
    let mut screen = Screen::new(Some(host.source()));
    follow(&mut screen, "com.example.sky");
    assert_has(&screen.settle(), &["Back to Discover", "can't be reached"]);
    follow(&mut screen, "com.example.unknown");
    let texts = screen.settle();
    assert_has(&texts, &["The Marketplace can't be reached", "Try again"]);
    assert!(!texts.contains(NOT_LISTED), "{texts}");
}

#[test]
fn a_deckly_without_a_marketplace_says_so() {
    let mut screen = Screen::new(None);
    follow(&mut screen, "com.example.sky");
    assert_has(
        &screen.settle(),
        &["The Marketplace is not available yet", "com.example.sky"],
    );
}

#[test]
fn a_bad_link_is_said_so_in_an_open_marketplace() {
    let host = TestHost::new(5);
    let mut screen = Screen::new(Some(host.source()));
    screen.settle();
    let ctx = screen.ctx.clone();
    screen.window.follow(&ctx, Link::Bad);
    let texts = screen.settle();
    assert_has(&texts, &["Deckly can't open that link", "Browse plugins"]);
    assert!(!texts.contains(NOT_LISTED), "{texts}");
}
