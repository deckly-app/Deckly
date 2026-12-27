//! What an update changes that the user has to look at first. No I/O.

use super::listing::{Listed, clean};
use crate::runtime::State;
use deckly_catalog::{Badge, Details};
use deckly_core::{KeyConfig, Page, Profile};
use deckly_plugin_host::Declared;
use std::collections::BTreeSet;

/// What `plugin` says about itself, to keep with its installed copy.
pub fn declared(plugin: &Listed, details: &Details) -> Declared {
    let offer = plugin.files();
    let access = details.access.iter();
    let actions = offer.release.actions.iter();
    Declared {
        publisher: offer.listing.publisher.name.clone(),
        badge: badge_name(offer.listing.badge).into(),
        repository: offer.listing.repository.clone(),
        access: access.map(|a| (a.what.clone(), a.why.clone())).collect(),
        paid_services: details.paid_services.clone(),
        actions: actions.map(|a| (a.id.clone(), a.name.clone())).collect(),
    }
}

/// The badge that a release was installed with.
pub fn badge_of(declared: &Declared) -> Badge {
    match declared.badge == badge_name(Badge::Deckly) {
        true => Badge::Deckly,
        false => Badge::Community,
    }
}

fn badge_name(badge: Badge) -> &'static str {
    match badge {
        Badge::Deckly => "deckly",
        Badge::Community => "community",
    }
}

/// One thing that needs the user's own yes. Texts are ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Concern {
    /// Nothing says what the installed version declared.
    Unknown,
    Publisher {
        from: String,
        to: String,
    },
    /// It was the Deckly project's and is a Community plugin now.
    Community,
    Repository {
        from: String,
        to: String,
    },
    Access {
        what: String,
        why: String,
    },
    /// It gives another reason for the same access.
    Reason {
        what: String,
        from: String,
        to: String,
    },
    Paid(String),
    /// An action that keys use is gone, and where they are.
    Removed {
        action: String,
        places: Vec<String>,
    },
}

/// Compares the release `new` with what the installed one declared.
/// `removed` are the actions in use that it does not have ([`removed`]).
pub fn review(installed: Option<&Declared>, new: &Declared, removed: Vec<Concern>) -> Vec<Concern> {
    let mut found = Vec::new();
    match installed {
        None => found.push(Concern::Unknown),
        Some(old) => compare(old, new, &mut found),
    }
    found.extend(removed);
    found
}

fn compare(old: &Declared, new: &Declared, found: &mut Vec<Concern>) {
    if old.publisher != new.publisher {
        found.push(Concern::Publisher {
            from: clean(&old.publisher),
            to: clean(&new.publisher),
        });
    }
    if old.badge != new.badge && new.badge != badge_name(Badge::Deckly) {
        found.push(Concern::Community);
    }
    if old.repository != new.repository {
        found.push(Concern::Repository {
            from: clean(&old.repository),
            to: clean(&new.repository),
        });
    }
    for entry in &new.access {
        if old.access.contains(entry) {
            continue;
        }
        let (what, why) = (clean(&entry.0), clean(&entry.1));
        found.push(match old.access.iter().find(|(w, _)| *w == entry.0) {
            Some((_, from)) => Concern::Reason {
                what,
                from: clean(from),
                to: why,
            },
            None => Concern::Access { what, why },
        });
    }
    let paid = new.paid_services.iter();
    let paid = paid.filter(|p| !old.paid_services.contains(p));
    found.extend(paid.map(|p| Concern::Paid(clean(p))));
}

/// The actions of the installed copy of `plugin` that keys use and that
/// `new` does not have. Steps inside other actions, folders and pinned keys
/// count too.
pub fn removed(
    state: &State,
    plugin: &str,
    installed: Option<&Declared>,
    new: &Declared,
) -> Vec<Concern> {
    let shown = state.catalog.plugins.iter().find(|p| p.id == plugin);
    let shown = shown.map(|p| p.actions.as_slice()).unwrap_or_default();
    let declared = installed.map(|d| d.actions.as_slice()).unwrap_or_default();
    // What a copy that cannot be read offers is not known; actions are named
    // after their plugin.
    let unknown = shown.is_empty() && declared.is_empty();
    let ours = |action: &str| {
        shown.iter().any(|a| a.uuid == action)
            || declared.iter().any(|(id, _)| id == action)
            || (unknown
                && action
                    .strip_prefix(plugin)
                    .is_some_and(|rest| rest.starts_with('.')))
    };
    let stays = |action: &str| new.actions.iter().any(|(id, _)| id == action);
    let mut gone = Vec::<(String, Vec<String>)>::new();
    for profile in &state.profiles {
        for page in profile.all_pages() {
            for (&index, key) in &page.keys {
                each_action(key, None, &mut |action, step| {
                    if !ours(action) || stays(action) {
                        return;
                    }
                    let place = place(profile, page, index, step);
                    match gone.iter_mut().find(|(id, _)| id == action) {
                        Some((_, places)) => places.push(place),
                        None => gone.push((action.to_owned(), vec![place])),
                    }
                });
            }
        }
    }
    gone.sort();
    gone.into_iter()
        .map(|(id, places)| {
            let name = declared.iter().find(|(a, _)| *a == id).map(|(_, n)| n);
            let name = name.or_else(|| shown.iter().find(|a| a.uuid == id).map(|a| &a.name));
            Concern::Removed {
                action: name.map_or(id.clone(), |n| clean(n)),
                places,
            }
        })
        .collect()
}

/// Calls `visit` with the action of a key and, by number, of each step
/// inside it.
pub fn each_action<'a>(
    key: &'a KeyConfig,
    step: Option<usize>,
    visit: &mut impl FnMut(&'a str, Option<usize>),
) {
    visit(&key.action, step);
    for (n, inner) in key.groups.iter().flatten().enumerate() {
        each_action(inner, Some(n + 1), visit);
    }
}

/// `Work, page 2, key 4, action 3 inside it`.
pub fn place(profile: &Profile, page: &Page, index: u8, step: Option<usize>) -> String {
    let on = match profile.pages.iter().position(|p| p.id == page.id) {
        Some(n) if page.name.is_empty() => format!("page {}", n + 1),
        Some(_) => format!("page {}", page.name),
        None if profile.is_pinned_page(&page.id) => "pinned".to_owned(),
        None if page.name.is_empty() => "a folder".to_owned(),
        None => format!("folder {}", page.name),
    };
    let mut place = format!("{}, {on}, key {}", profile.name, u32::from(index) + 1);
    if let Some(step) = step {
        place.push_str(&format!(", action {step} inside it"));
    }
    clean(&place)
}

/// The concerns in `now` that the user did not agree to.
pub fn not_agreed<'a>(now: &'a [Concern], agreed: &[Concern]) -> Vec<&'a Concern> {
    now.iter().filter(|c| !agreed.contains(c)).collect()
}

/// How many different keys the places name.
pub fn keys(places: &[String]) -> usize {
    let key = |place: &String| match place.rsplit_once(", action ") {
        Some((key, _)) => key.to_owned(),
        None => place.clone(),
    };
    places.iter().map(key).collect::<BTreeSet<_>>().len()
}
