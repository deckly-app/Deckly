//! Actions on the user's keys that nothing on this computer has, such as
//! after a profile was imported or a backup restored, and what the catalog
//! has for them. No I/O.
//!
//! A profile is only asked which actions its keys name. Whatever else it says
//! about a plugin, such as who made it or where to download it, is not looked
//! at: what can be installed is decided by the verified catalog alone.

use super::listing::{Index, Listed, clean};
use super::manage::Copy;
use super::review;
use crate::actions;
use crate::official::BUILT_IN;
use crate::runtime::State;
use deckly_core::{Page, Profile};
use deckly_plugin_host::Status;
use deckly_plugin_host::manifest::valid_uuid;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

/// Plugins shown, actions shown of each, and places shown of each action. A
/// profile can name any number; the rest is counted.
const MAX_PLUGINS: usize = 200;
const MAX_ACTIONS: usize = 30;
const MAX_PLACES: usize = 12;
const MAX_LABEL_CHARS: usize = 80;

/// A plugin that is not here, with every use of it in one place.
#[derive(Clone, Debug)]
pub struct Plugin {
    /// Its ID in the catalog. For one that is not there, what the names of
    /// its actions begin with.
    pub id: String,
    pub name: String,
    /// How many keys use it. A key with several of its actions counts once.
    pub keys: usize,
    pub actions: Vec<Action>,
    /// Actions left out of `actions`.
    pub more: usize,
    pub standing: Standing,
}

#[derive(Clone, Debug)]
pub struct Action {
    pub label: String,
    pub keys: usize,
    /// The first keys and steps that use it.
    pub places: Vec<String>,
    pub more: usize,
    /// Whether the release that `standing` shows has it.
    pub offered: bool,
}

/// What can be done about a missing plugin.
#[derive(Clone, Debug)]
pub enum Standing {
    /// This release works here and has at least one of the actions.
    Ready(Arc<Listed>),
    /// The maintainers paused it or do not list it any more.
    Withheld(Arc<Listed>),
    /// Every release of it was revoked, the last one for this reason.
    Revoked(String),
    /// No release works on this computer.
    Incompatible(Arc<Listed>),
    /// The release for this computer has none of the actions.
    Lacks(Arc<Listed>),
    /// It is installed, but that copy does not have the actions. An update
    /// may.
    Installed {
        version: String,
        update: Option<Arc<Listed>>,
    },
    NotListed,
    /// There is no catalog to look in.
    NoCatalog,
    /// Actions of the official app itself that Deckly does not have.
    Official,
    /// Not the ID of any action.
    Invalid,
}

#[derive(Clone, Debug, Default)]
pub struct Missing {
    /// Those that can be installed first, then by how many keys use them.
    pub plugins: Vec<Plugin>,
    /// Plugins left out of `plugins`.
    pub more: usize,
}

impl Missing {
    pub fn count(&self) -> usize {
        self.plugins.len() + self.more
    }

    pub fn get(&self, id: &str) -> Option<&Plugin> {
        self.plugins.iter().find(|p| p.id == id)
    }
}

/// The group of names that cannot be an action's ID.
const INVALID: &str = "";

/// Where an action is used.
type Place<'a> = (&'a Profile, &'a Page, u8, Option<usize>);

#[derive(Default)]
struct Uses<'a> {
    keys: usize,
    /// The number of the last key counted.
    last: usize,
    actions: BTreeMap<&'a str, Spots<'a>>,
}

#[derive(Default)]
struct Spots<'a> {
    keys: usize,
    last: usize,
    all: usize,
    places: Vec<Place<'a>>,
}

/// The plugin an action belongs to: one that is `known`, or else what comes
/// before the last part of the action's name.
fn plugin_of<'a>(action: &'a str, known: &HashSet<&str>) -> &'a str {
    if !valid_uuid(action) {
        return INVALID;
    }
    if action.starts_with(BUILT_IN) {
        return BUILT_IN;
    }
    let mut parents = action.rmatch_indices('.').map(|(at, _)| &action[..at]);
    let own = parents.clone().find(|id| known.contains(id));
    own.or_else(|| parents.next()).unwrap_or(action)
}

/// Every missing action in the profiles that `wanted` names, by plugin.
/// Folders, pinned keys and the steps inside other actions count too.
fn uses<'a>(
    state: &'a State,
    known: &HashSet<&str>,
    wanted: impl Fn(&Profile) -> bool,
) -> BTreeMap<&'a str, Uses<'a>> {
    let mut here: HashSet<&str> = HashSet::new();
    for plugin in &state.catalog.plugins {
        here.extend(plugin.actions.iter().map(|a| a.uuid.as_str()));
    }
    let mut found = BTreeMap::<&str, Uses<'_>>::new();
    let mut number = 0;
    for profile in state.profiles.iter().filter(|p| wanted(p)) {
        for page in profile.all_pages() {
            for (&index, key) in &page.keys {
                number += 1;
                review::each_action(key, None, &mut |action, step| {
                    if here.contains(action) || actions::find(action).is_some() {
                        return;
                    }
                    let plugin = found.entry(plugin_of(action, known)).or_default();
                    if plugin.last != number {
                        plugin.last = number;
                        plugin.keys += 1;
                    }
                    let spots = plugin.actions.entry(action).or_default();
                    if spots.last != number {
                        spots.last = number;
                        spots.keys += 1;
                    }
                    spots.all += 1;
                    if spots.places.len() < MAX_PLACES {
                        spots.places.push((profile, page, index, step));
                    }
                });
            }
        }
    }
    found
}

/// A plugin the host has and the editor does not know yet, or whose new
/// version is starting. What its actions are is a moment away, so none of
/// them is called missing.
fn arriving(state: &State, id: &str, installed: &HashSet<&str>) -> bool {
    let known = state.catalog.plugins.iter().find(|p| p.id == id);
    installed.contains(id)
        && known.is_none_or(|p| p.actions.is_empty() && p.status == Status::Starting)
}

/// How many plugins the keys of these profiles wait for. `installed` are the
/// IDs of all plugins on this computer.
pub fn count(state: &State, installed: &[String], profiles: &[String]) -> usize {
    let installed: HashSet<&str> = installed.iter().map(String::as_str).collect();
    let found = uses(state, &installed, |p| profiles.contains(&p.id));
    let plugins = found
        .keys()
        .filter(|id| **id != INVALID && **id != BUILT_IN);
    plugins
        .filter(|id| !arriving(state, id, &installed))
        .count()
}

fn known<'a>(copies: &'a [Copy], index: Option<&'a Index>) -> HashSet<&'a str> {
    let listed = index.into_iter().flat_map(Index::all);
    let listed = listed.map(|l| l.id.as_str());
    copies.iter().map(|c| c.id.as_str()).chain(listed).collect()
}

/// What is missing in all profiles, and what `index` has for it.
pub fn find(state: &State, copies: &[Copy], index: Option<&Index>) -> Missing {
    let installed: HashSet<&str> = copies.iter().map(|c| c.id.as_str()).collect();
    let known = known(copies, index);
    let mut found: Vec<_> = uses(state, &known, |_| true)
        .into_iter()
        .filter(|(id, _)| !arriving(state, id, &installed))
        .map(|(id, uses)| {
            let standing = standing(id, &uses, copies, index);
            (id, uses, standing)
        })
        .collect();
    found.sort_by_key(|(id, uses, standing)| {
        let ready = matches!(standing, Standing::Ready(_));
        (!ready, Reverse(uses.keys), *id)
    });
    let more = found.len().saturating_sub(MAX_PLUGINS);
    let shown = found.into_iter().take(MAX_PLUGINS);
    Missing {
        plugins: shown.map(|(id, u, s)| plugin(id, &u, s, copies)).collect(),
        more,
    }
}

fn standing(id: &str, uses: &Uses<'_>, copies: &[Copy], index: Option<&Index>) -> Standing {
    match id {
        INVALID => return Standing::Invalid,
        BUILT_IN => return Standing::Official,
        _ => {}
    }
    let listed = index.and_then(|i| i.get(id));
    let has = |l: &Arc<Listed>| {
        l.actions
            .iter()
            .any(|(_, a)| uses.actions.contains_key(&**a))
    };
    if let Some(copy) = copies.iter().find(|c| c.id.eq_ignore_ascii_case(id)) {
        let update = listed.filter(|l| copy.is_older_than(l) && has(l));
        return Standing::Installed {
            version: copy.version.clone(),
            update: update.cloned(),
        };
    }
    match listed {
        None if index.is_none() => Standing::NoCatalog,
        None => match index.and_then(|i| i.revoked(id)) {
            Some(why) => Standing::Revoked(why.to_owned()),
            None => Standing::NotListed,
        },
        Some(l) if l.suspended.is_some() || l.unlisted.is_some() => Standing::Withheld(l.clone()),
        Some(l) if !l.available() => Standing::Incompatible(l.clone()),
        Some(l) if !has(l) => Standing::Lacks(l.clone()),
        Some(l) => Standing::Ready(l.clone()),
    }
}

fn plugin(id: &str, uses: &Uses<'_>, standing: Standing, copies: &[Copy]) -> Plugin {
    let listed = match &standing {
        Standing::Ready(l)
        | Standing::Withheld(l)
        | Standing::Incompatible(l)
        | Standing::Lacks(l) => Some(l),
        Standing::Installed { update, .. } => update.as_ref(),
        _ => None,
    };
    let copy = copies.iter().find(|c| c.id.eq_ignore_ascii_case(id));
    let name = match (listed, copy) {
        (Some(l), _) => l.name.clone(),
        (None, Some(copy)) => label(&copy.name),
        _ if id == INVALID => "Unreadable actions".into(),
        _ if id == BUILT_IN => "Actions of the Stream Deck app".into(),
        _ => label(id),
    };
    let actions = uses.actions.iter().take(MAX_ACTIONS).map(|(id, spots)| {
        let named = listed.and_then(|l| l.actions.iter().find(|(_, a)| a == id));
        let places = spots.places.iter();
        Action {
            label: match named {
                Some((name, _)) => name.clone(),
                None => label(id.strip_prefix(BUILT_IN).unwrap_or(id)),
            },
            keys: spots.keys,
            places: places
                .map(|(profile, page, index, step)| review::place(profile, page, *index, *step))
                .collect(),
            more: spots.all - spots.places.len(),
            offered: named.is_some(),
        }
    });
    Plugin {
        id: id.to_owned(),
        name,
        keys: uses.keys,
        actions: actions.collect(),
        more: uses.actions.len().saturating_sub(MAX_ACTIONS),
        standing,
    }
}

/// A name from a profile, short enough for one line and with nothing hidden.
fn label(text: &str) -> String {
    let text: String = text.chars().take(MAX_LABEL_CHARS + 1).collect();
    let mut text = clean(&text).replace(char::is_control, " ");
    if text.trim().is_empty() {
        return "An action without a name".into();
    }
    if text.chars().count() > MAX_LABEL_CHARS {
        text = text.chars().take(MAX_LABEL_CHARS).chain(['…']).collect();
    }
    text
}

/// Takes the missing actions of one plugin off all keys. The profiles are
/// saved with `save`; one that cannot be saved stays as it is. Returns how
/// many profiles changed, and the first error.
pub fn remove(
    state: &mut State,
    copies: &[Copy],
    index: Option<&Index>,
    id: &str,
    mut save: impl FnMut(&Profile) -> Result<(), String>,
) -> (usize, Option<String>) {
    let installed: HashSet<&str> = copies.iter().map(|c| c.id.as_str()).collect();
    if arriving(state, id, &installed) {
        return (0, None);
    }
    let found = uses(state, &known(copies, index), |_| true);
    let gone = found.get(id).map(|uses| uses.actions.keys());
    let gone: BTreeSet<String> = gone.into_iter().flatten().map(|a| (*a).into()).collect();
    let (mut changed, mut failed) = (0, None);
    for profile in &mut state.profiles {
        let mut next = profile.clone();
        for page in next.all_pages_mut() {
            page.keys.retain(|_, key| !gone.contains(&key.action));
            for list in page.keys.values_mut().flat_map(|key| &mut key.groups) {
                list.retain(|step| !gone.contains(&step.action));
            }
        }
        if next.pinned.as_ref().is_some_and(|p| p.keys.is_empty()) {
            next.pinned = None;
        }
        if next == *profile {
            continue;
        }
        match save(&next) {
            Ok(()) => {
                *profile = next;
                changed += 1;
            }
            Err(e) => failed = failed.or(Some(e)),
        }
    }
    (changed, failed)
}

#[cfg(test)]
mod tests {
    use super::super::fixtures;
    use super::*;
    use deckly_catalog::{Host, Session};
    use deckly_core::{DeviceKind, KeyConfig, Settings};
    use semver::Version;
    use serde_json::json;

    fn key(action: &str) -> KeyConfig {
        KeyConfig::new(action, json!({"mine": true}))
    }

    fn state(place: impl FnOnce(&mut Profile)) -> State {
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        place(&mut profile);
        State::new(vec![profile], Settings::default())
    }

    fn index() -> Index {
        let host = Host {
            target: "x86_64-unknown-linux-gnu".into(),
            session: Some(Session::X11),
            deckly: Version::new(0, 0, 6),
            protocol: 1,
        };
        Index::new(&fixtures::catalog(12).catalog, &host)
    }

    #[test]
    fn repeated_uses_everywhere_are_one_plugin() {
        let state = state(|p| {
            let mut multi = key(actions::MULTI_ACTION);
            multi.groups = vec![vec![
                key("com.example.dice.action0"),
                key("com.example.dice.action0"),
                key("com.example.dice.action1"),
                key(actions::HOTKEY),
            ]];
            p.pages[0].keys.insert(0, key("com.example.dice.action0"));
            p.pages[0].keys.insert(1, multi);
            p.pages[0].keys.insert(2, key(actions::CREATE_FOLDER));
            p.normalize_folders();
            p.folders[0].keys.insert(7, key("com.example.dice.action0"));
            let mut second = Page::new();
            second.keys.insert(4, key("com.example.dice.action1"));
            p.pages.push(second);
            let mut pinned = Page::new();
            pinned.keys.insert(9, key("com.example.dice.action2"));
            p.pinned = Some(pinned);
        });
        let found = find(&state, &[], Some(&index()));
        assert_eq!((found.plugins.len(), found.more), (1, 0));
        let dice = &found.plugins[0];
        assert!(matches!(dice.standing, Standing::Ready(_)));
        assert_eq!((dice.name.as_str(), dice.keys), ("Sample Dice", 5));
        let actions: Vec<_> = dice.actions.iter().map(|a| (&*a.label, a.keys)).collect();
        assert_eq!(
            actions,
            [("Roll Dice", 3), ("Flip a Coin", 2), ("Draw a Number", 1)]
        );
        assert_eq!(
            dice.actions[0].places,
            [
                "Test, page 1, key 1",
                "Test, page 1, key 2, action 1 inside it",
                "Test, page 1, key 2, action 2 inside it",
                "Test, a folder, key 8",
            ]
        );
        assert_eq!(dice.actions[2].places, ["Test, pinned, key 10"]);
        // Without a catalog they are one plugin all the same.
        let ids = [state.profiles[0].id.clone()];
        assert_eq!(count(&state, &[], &ids), 1);
        assert_eq!(count(&state, &[], &["another".into()]), 0);
        // Installed a moment ago: its actions are about to be known.
        assert_eq!(count(&state, &["com.example.dice".into()], &ids), 0);
    }

    #[test]
    fn each_plugin_says_why_it_cannot_be_installed() {
        let state = state(|p| {
            let keys = &mut p.pages[0].keys;
            for (n, action) in [
                "com.example.timer.action0",
                "com.example.timer.old",
                "com.example.mac-notes.action0",
                "com.example.dice.gone",
                "org.elsewhere.lamp.toggle",
                "com.elgato.streamdeck.soundboard.playaudio",
                "not an action\u{202E}",
            ]
            .into_iter()
            .enumerate()
            {
                keys.insert(n as u8, key(action));
            }
        });
        let index = index();
        let found = find(&state, &[], Some(&index));
        assert_eq!(found.plugins.len(), 6);
        let standing = |id: &str| &found.get(id).unwrap().standing;
        assert!(matches!(standing("com.example.timer"), Standing::Ready(_)));
        assert_eq!(found.plugins[0].id, "com.example.timer");
        let offered: Vec<bool> = found.plugins[0].actions.iter().map(|a| a.offered).collect();
        assert_eq!(offered, [true, false]);
        let incompatible = standing("com.example.mac-notes");
        assert!(matches!(incompatible, Standing::Incompatible(l) if !l.reasons.is_empty()));
        assert!(matches!(standing("com.example.dice"), Standing::Lacks(_)));
        assert!(matches!(
            standing("org.elsewhere.lamp"),
            Standing::NotListed
        ));
        assert!(matches!(standing(BUILT_IN), Standing::Official));
        assert!(matches!(standing(INVALID), Standing::Invalid));
        let unreadable = &found.get(INVALID).unwrap().actions[0];
        assert_eq!(unreadable.label, "not an action");
        // Neither of the last two is a plugin to look for.
        let ids = [state.profiles[0].id.clone()];
        assert_eq!(count(&state, &[], &ids), 4);

        let found = find(&state, &[], None);
        let standing = &found.get("com.example.timer").unwrap().standing;
        assert!(matches!(standing, Standing::NoCatalog));
    }

    #[test]
    fn a_hostile_profile_is_shown_within_bounds() {
        let state = state(|p| {
            for page in 0..90 {
                let mut next = Page::new();
                for n in 0..15 {
                    let mut multi = key(actions::MULTI_ACTION);
                    let step = |i| match i % 3 {
                        0 => key(&format!("com.p{page}-{n}-{i}.a")),
                        1 => key(&format!("com.same.a{page}-{n}-{i}")),
                        _ => key(&"x.".repeat(2000)),
                    };
                    multi.groups = vec![(0..60).map(step).collect()];
                    next.keys.insert(n, multi);
                }
                p.pages.push(next);
            }
        });
        let found = find(&state, &[], Some(&index()));
        assert_eq!(found.plugins.len(), MAX_PLUGINS);
        assert_eq!(found.count(), 90 * 15 * 20 + 2);
        for plugin in &found.plugins {
            assert!(plugin.name.chars().count() <= MAX_LABEL_CHARS + 1);
            assert!(plugin.actions.len() <= MAX_ACTIONS);
            for action in &plugin.actions {
                assert!(action.places.len() <= MAX_PLACES);
                assert!(action.label.chars().count() <= MAX_LABEL_CHARS + 1);
            }
        }
        let same = found.get("com.same").unwrap();
        assert_eq!(same.more, 90 * 15 * 20 - MAX_ACTIONS);
        let invalid = &found.get(INVALID).unwrap().actions[0];
        assert_eq!(invalid.more, 90 * 15 * 20 - MAX_PLACES);
    }

    #[test]
    fn removing_takes_only_that_plugin_off_the_keys() {
        let mut state = state(|p| {
            let mut multi = key(actions::MULTI_ACTION);
            multi.groups = vec![vec![
                key("com.example.dice.action0"),
                key(actions::HOTKEY),
                key("com.example.timer.action0"),
            ]];
            p.pages[0].keys.insert(0, multi);
            p.pages[0].keys.insert(1, key("com.example.dice.action1"));
            p.pages[0].keys.insert(2, key("com.example.dice-two.a"));
            let mut pinned = Page::new();
            pinned.keys.insert(9, key("com.example.dice.action2"));
            p.pinned = Some(pinned);
        });
        let before = state.profiles.clone();
        let refuse = |_: &Profile| Err("the disk is full".to_owned());
        let failed = remove(&mut state, &[], None, "com.example.dice", refuse);
        assert_eq!(failed, (0, Some("the disk is full".into())));
        assert_eq!(state.profiles, before);

        let mut saved = Vec::new();
        let save = |p: &Profile| {
            saved.push(p.clone());
            Ok(())
        };
        let done = remove(&mut state, &[], None, "com.example.dice", save);
        assert_eq!(done, (1, None));
        assert_eq!(saved, state.profiles);
        let profile = &state.profiles[0];
        let keys = &profile.pages[0].keys;
        assert_eq!(keys.keys().copied().collect::<Vec<_>>(), [0, 2]);
        let steps: Vec<_> = keys[&0].groups[0].iter().map(|k| &*k.action).collect();
        assert_eq!(steps, [actions::HOTKEY, "com.example.timer.action0"]);
        assert!(profile.pinned.is_none());
        let save = |_: &Profile| panic!("nothing is left to change");
        let again = remove(&mut state, &[], None, "com.example.dice", save);
        assert_eq!(again, (0, None));
    }
}
