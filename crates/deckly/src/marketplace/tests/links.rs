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

/// Presses the button whose text ends with `label`.
fn press(screen: &mut Screen, label: &str) {
    fn find(shape: &Shape, label: &str) -> Option<egui::Pos2> {
        match shape {
            Shape::Text(t) if t.galley.text().ends_with(label) => {
                Some(t.visual_bounding_rect().center())
            }
            Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, label)),
            _ => None,
        }
    }
    let shapes = screen.shapes(Vec::new());
    let at = shapes.iter().find_map(|s| find(s, label));
    let at = at.unwrap_or_else(|| panic!("no {label:?} to press"));
    let button = |pressed| Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    screen.frame(vec![Event::PointerMoved(at)]);
    screen.frame(vec![button(true)]);
    screen.frame(vec![button(false)]);
}

#[test]
fn a_plugins_web_page_can_be_opened_and_copied() {
    const SKY: &str = "https://deckly-app.github.io/marketplace/plugins/com.example.sky/";
    let host = TestHost::new(5);
    let mut source = host.source();
    source.test = false;
    let mut screen = Screen::new(Some(source));
    screen.settle();
    screen.open("com.example.sky");
    press(&mut screen, "Open on the web");
    assert_eq!(screen.window.link.take().as_deref(), Some(SKY));
    assert_eq!(screen.copied, None);

    press(&mut screen, "Copy link");
    assert_eq!(screen.copied.as_deref(), Some(SKY));
    assert_eq!(screen.window.link, None);
    assert_has(&screen.frame(Vec::new()), &["Link copied"]);
    screen.time += 3.0;
    assert_has(&screen.frame(Vec::new()), &["Copy link"]);

    // Another plugin's link was not copied.
    press(&mut screen, "Copy link");
    let texts = screen.open("com.example.dice");
    assert!(!texts.contains("Link copied"), "{texts}");
}

#[test]
fn a_test_catalog_has_no_web_pages() {
    let host = TestHost::new(5);
    let mut source = host.source();
    source.test = true;
    let mut screen = Screen::new(Some(source));
    screen.settle();
    let texts = screen.open("com.example.sky");
    assert!(!texts.contains("Open on the web") && !texts.contains("Copy link"));
}
