//! Updating many plugins after one question: which ones are part of it, which
//! are not and why, and how each one went. `manage` does the work. No I/O.

use super::download::Stop;
use super::listing::{Index, Listed, explain};
use super::manage::Copy;
use super::updates::{Updates, is_newer};
use deckly_catalog::Details;
use deckly_plugin_host::Origin;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

/// How far the update of one plugin is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// It waits or runs.
    Open,
    Updated,
    Failed(String),
    Cancelled,
    /// It changes something that the user has to look at by itself.
    Review,
}

#[derive(Clone)]
pub struct Entry {
    pub plugin: Arc<Listed>,
    /// The version that was installed.
    pub from: String,
    pub state: State,
}

/// A plugin with a newer version that it does not get, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftOut {
    pub name: String,
    pub why: String,
}

/// One "Update all", running or finished.
#[derive(Clone)]
pub struct UpdateAll {
    pub entries: Vec<Entry>,
    pub left_out: Vec<LeftOut>,
}

impl UpdateAll {
    pub fn runs(&self) -> bool {
        self.entries.iter().any(|e| e.state == State::Open)
    }

    pub fn open(&self) -> impl Iterator<Item = &Arc<Listed>> {
        let open = self.entries.iter().filter(|e| e.state == State::Open);
        open.map(|e| &e.plugin)
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.plugin.id == id)
    }

    pub fn count(&self, state: impl Fn(&State) -> bool) -> usize {
        self.entries.iter().filter(|e| state(&e.state)).count()
    }

    /// Those that were asked to be updated, without the ones to review.
    pub fn asked(&self) -> usize {
        self.count(|s| *s != State::Review)
    }

    /// Notes how the update of a plugin ended. Returns what to tell when it
    /// was the last one.
    pub fn ended(&mut self, id: &str, how: &Result<String, Stop>, review: bool) -> Option<String> {
        let entry = self.entries.iter_mut().find(|e| e.plugin.id == id)?;
        let was_open = entry.state == State::Open;
        entry.state = match how {
            Ok(_) => State::Updated,
            // One that the user started by itself does not undo the result.
            Err(Stop::Cancelled) if !was_open => return None,
            Err(Stop::Cancelled) => State::Cancelled,
            Err(Stop::Failed(_)) if review => State::Review,
            Err(Stop::Failed(why)) => State::Failed(why.clone()),
        };
        (was_open && !self.runs()).then(|| format!("Plugin updates: {}", self.summary()))
    }

    /// Opens what has failed once more, with the release and the installed
    /// version that `now` has for its ID.
    pub fn reopen(&mut self, now: impl Fn(&str) -> Option<(Arc<Listed>, String)>) {
        for entry in &mut self.entries {
            let State::Failed(why) = &mut entry.state else {
                continue;
            };
            match now(&entry.plugin.id) {
                Some((plugin, from)) => {
                    *entry = Entry {
                        plugin,
                        from,
                        state: State::Open,
                    };
                }
                None => *why = "The Marketplace has no update for it any more.".into(),
            }
        }
    }

    /// `3 updated, 1 failed, 1 to review`.
    pub fn summary(&self) -> String {
        let counts = [
            (self.count(|s| *s == State::Updated), "updated"),
            (self.count(|s| matches!(s, State::Failed(_))), "failed"),
            (self.count(|s| *s == State::Review), "to review"),
            (self.count(|s| *s == State::Cancelled), "cancelled"),
        ];
        let some = counts.iter().filter(|(n, _)| *n > 0);
        let some: Vec<_> = some.map(|(n, what)| format!("{n} {what}")).collect();
        some.join(", ")
    }
}

/// What a new version changes, as far as that is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compared {
    /// What it declares is being loaded.
    Waiting,
    /// Nothing that needs a review.
    Same,
    Review,
    /// It could not be loaded. The update tries again and does not go on
    /// without it.
    Unknown,
}

/// A plugin that can be updated.
pub struct Asked {
    pub plugin: Arc<Listed>,
    pub copy: Copy,
    pub compared: Compared,
}

/// What the user is asked before many plugins are updated.
pub struct Question {
    pub updates: Vec<Asked>,
    pub left_out: Vec<LeftOut>,
    /// Running until every one is compared.
    pub answers: Option<Receiver<(usize, Result<Details, super::Problem>)>>,
}

impl Question {
    pub fn new(copies: &[Copy], index: &Index, updates: &Updates) -> Self {
        let mut question = Self {
            updates: Vec::new(),
            left_out: Vec::new(),
            answers: None,
        };
        for copy in copies {
            if let Some(why) = why_not(copy, index, updates) {
                let name = copy.name.clone();
                question.left_out.push(LeftOut { name, why });
                continue;
            }
            let newer = index.get(&copy.id).filter(|l| copy.is_older_than(l));
            question.updates.extend(newer.map(|plugin| Asked {
                plugin: plugin.clone(),
                copy: copy.clone(),
                compared: Compared::Waiting,
            }));
        }
        question
    }

    pub fn plugins(&self) -> Vec<Arc<Listed>> {
        self.updates.iter().map(|a| a.plugin.clone()).collect()
    }

    /// Nothing more comes: what has no answer by now has none.
    pub fn compared_all(&mut self) {
        self.answers = None;
        for asked in &mut self.updates {
            if asked.compared == Compared::Waiting {
                asked.compared = Compared::Unknown;
            }
        }
    }

    pub fn waiting(&self) -> usize {
        let waits = |a: &&Asked| a.compared == Compared::Waiting;
        self.updates.iter().filter(waits).count()
    }

    /// What a yes updates.
    pub fn ready(&self) -> impl Iterator<Item = &Asked> {
        let ready = |a: &&Asked| a.compared != Compared::Review;
        self.updates.iter().filter(ready)
    }

    pub fn to_review(&self) -> impl Iterator<Item = &Asked> {
        let review = |a: &&Asked| a.compared == Compared::Review;
        self.updates.iter().filter(review)
    }

    pub fn is_ready(&self) -> bool {
        self.waiting() == 0 && self.ready().next().is_some()
    }

    /// Nobody agrees to releases other than the ones that were shown.
    pub fn still_offered(&self, index: &Index) -> bool {
        self.updates.iter().all(|asked| {
            let now = index.get(&asked.plugin.id);
            now.is_some_and(|now| now.available() && now.same_offer(&asked.plugin))
        })
    }

    pub fn yes(self) -> UpdateAll {
        let entries = self.updates.into_iter().map(|asked| Entry {
            state: match asked.compared {
                Compared::Review => State::Review,
                _ => State::Open,
            },
            plugin: asked.plugin,
            from: asked.copy.version,
        });
        UpdateAll {
            entries: entries.collect(),
            left_out: self.left_out,
        }
    }
}

/// Why a plugin does not get the newer version that the catalog has. `None`:
/// it does, or there is none.
fn why_not(copy: &Copy, index: &Index, updates: &Updates) -> Option<String> {
    let from_there = matches!(copy.origin, Some(Origin::Marketplace { .. }));
    let Some(new) = index.get(&copy.id) else {
        let why = index.revoked(&copy.id).filter(|_| from_there)?;
        let why = why.trim().trim_end_matches('.');
        return Some(format!("It was revoked and has no other version: {why}."));
    };
    if copy.is_older_than(new) {
        let left = updates.was_left(&new.id, &new.version);
        return left.then(|| format!("You went back from version {}.", new.version));
    }
    let newest = new.newer.as_ref().map_or(&new.version, |(v, _)| v);
    if !is_newer(newest, &copy.version) {
        return None;
    }
    Some(match &copy.origin {
        _ if copy.linked.is_some() => "It is linked from a project folder for development.".into(),
        Some(Origin::Marketplace { .. }) if !copy.is_from(new) => {
            "The newer version is from another publisher.".into()
        }
        Some(Origin::Marketplace { .. }) => match (&new.suspended, &new.newer) {
            (Some(why), _) => {
                let why = why.trim().trim_end_matches('.');
                format!("The maintainers paused it: {why}.")
            }
            (None, Some((version, why))) => {
                format!(
                    "Version {version} does not work on this computer. {}",
                    explain(why)
                )
            }
            (None, None) => format!(
                "Version {newest} does not work on this computer. {}",
                explain(&new.reasons)
            ),
        },
        Some(Origin::Kept { .. }) => "It is a changed copy that you kept.".into(),
        Some(_) => "You added it from a file or folder.".into(),
        None => "Deckly cannot tell where it came from.".into(),
    })
}
