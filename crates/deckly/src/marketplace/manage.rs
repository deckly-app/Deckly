//! Installs, updates, puts back, turns off and on, and removes plugins. What
//! runs belongs to Deckly and not to a window: closing the window changes
//! nothing, and the next one shows how far it got.
//!
//! Installs and updates stand in one line. At most three threads work on it,
//! so at most three releases are downloaded at a time, however long the line
//! is, and one at a time is put in place. The line ends with Deckly: what was
//! not put in place by then is simply not installed, and an update is offered
//! again after the next start.

use super::download::{self, Stop};
use super::listing::{Index, Listed, clean};
use super::review::{self, Concern};
use super::source::{Problem, Source};
use super::update_all::UpdateAll;
use super::updates::{self, Updates};
use crate::runtime::{self, Shared};
use crate::{kept_settings, plugins, secrets};
use deckly_catalog::Details;
use deckly_core::KeyConfig;
use deckly_plugin_host::{Declared, Host, Origin, Provenance, Release, Status};
use deckly_trust::Authorization;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How often a running download redraws the window.
const REDRAW: Duration = Duration::from_millis(100);
/// Releases that are downloaded at the same time.
pub(super) const MAX_AT_ONCE: usize = 3;
/// How long a removal waits for the plugin's last messages to be handled,
/// and an install for the plugin's first one.
const SETTLE: Duration = Duration::from_secs(5);

/// A plugin on this computer, as the window shows it.
#[derive(Clone)]
pub struct Copy {
    pub id: String,
    pub name: String,
    pub version: String,
    pub status: Status,
    pub enabled: bool,
    /// Where it came from; `None` while Deckly cannot tell.
    pub origin: Option<Origin>,
    /// The folder a development plugin is linked from.
    pub linked: Option<PathBuf>,
    /// It runs without what another copy saved.
    pub withheld: bool,
    /// What Deckly recorded when it was installed: its name in the record
    /// and what the release declared.
    pub recorded: Option<Provenance>,
    /// The version before it that the user can go back to.
    pub kept: Option<Provenance>,
    pub icon: Option<plugins::Image>,
    /// Whether its manifest can be read; the host hides that of a copy that
    /// was just put in place until it has started.
    pub readable: bool,
}

impl Copy {
    /// Whether this is the plugin's copy from the same publisher.
    pub fn is_from(&self, plugin: &Listed) -> bool {
        let publisher = self.origin.as_ref().and_then(Origin::publisher);
        self.linked.is_none()
            && publisher.is_some_and(|p| p.eq_ignore_ascii_case(&plugin.publisher_id))
    }

    /// Whether `plugin` is an update for it: from the same publisher, newer,
    /// and working here.
    pub fn is_older_than(&self, plugin: &Listed) -> bool {
        self.linked.is_none()
            && self.id == plugin.id
            && updates::is_update(plugin, self.origin.as_ref(), &self.version)
    }

    /// Whether it was just put in place and has not started yet.
    pub fn is_new(&self) -> bool {
        self.status == Status::Starting && self.linked.is_none() && !self.readable
    }

    /// What the installed release said about itself, if that was kept.
    pub fn declared(&self) -> Option<&Declared> {
        self.recorded.as_ref()?.declared.as_deref()
    }

    /// Why `plugin` cannot be installed while this copy is here. Deckly
    /// never replaces a copy only because its ID is the same.
    pub fn in_the_way(&self) -> String {
        let (what, then) = match &self.origin {
            _ if self.linked.is_some() => (
                "a plugin with this ID is linked from a project folder for development",
                "Unlink it in the Plugins panel first.",
            ),
            Some(Origin::Marketplace { .. }) => (
                "a plugin with this ID from another publisher is installed",
                "To change to this one, remove that one first. Its keys stay.",
            ),
            Some(Origin::Kept { .. }) => (
                "a copy that was changed on this computer and that you kept is installed",
                "To change to this one, remove that one first. Its keys stay.",
            ),
            Some(Origin::Development) | Some(Origin::Manual) => (
                "a copy that was added from a file or folder is installed, and Deckly cannot \
                 tell who made it",
                "To change to this one, remove that one first. Its keys stay.",
            ),
            None => (
                "a copy is installed and Deckly cannot tell where it came from",
                "To change to this one, remove that one first. Its keys stay.",
            ),
        };
        format!("Not installed from here: {what}. {then}")
    }
}

/// How far something got.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// It stands in line; others are downloaded first.
    Waiting,
    /// Making sure that the catalog is current and lists the release.
    Checking,
    /// This many bytes are here.
    Downloading(u64),
    /// The package is here, and another one is being put in place.
    Ready,
    /// The package is being unpacked.
    Unpacking,
    /// Past the point where it can be cancelled.
    Activating,
    /// Another change, in words.
    Changing(&'static str),
    Failed(String),
}

#[derive(Clone)]
pub struct Task {
    pub name: String,
    /// The release being installed; `None` for another change.
    pub plugin: Option<Arc<Listed>>,
    /// For an update: what the user agreed to.
    pub agreed: Option<Vec<Concern>>,
    pub step: Step,
    pub cancelled: bool,
    /// Whether "Update all" started it.
    pub all: bool,
    /// It stopped at something that the user has to look at first.
    pub review: bool,
}

impl Task {
    fn new(name: &str, plugin: Option<&Arc<Listed>>, step: Step) -> Self {
        Self {
            name: name.to_owned(),
            plugin: plugin.cloned(),
            agreed: None,
            step,
            cancelled: false,
            all: false,
            review: false,
        }
    }

    pub fn runs(&self) -> bool {
        !matches!(self.step, Step::Failed(_))
    }

    pub fn can_cancel(&self) -> bool {
        let early = matches!(
            self.step,
            Step::Waiting | Step::Checking | Step::Downloading(_) | Step::Ready | Step::Unpacking
        );
        early && !self.cancelled
    }
}

/// By name, as they are listed.
pub fn sort(copies: &mut [Copy]) {
    copies.sort_by_cached_key(|c| (c.name.to_lowercase(), c.id.clone()));
}

/// What to delete together with a plugin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Also {
    pub settings: bool,
    pub credentials: bool,
}

#[derive(Clone)]
pub struct Manager(Arc<Inner>);

struct Inner {
    /// `None` when the plugin host could not start.
    host: Option<Host>,
    state: Shared,
    updates: Updates,
    repaint: runtime::Repaint,
    /// By plugin ID: at most one change at a time for each plugin.
    tasks: Mutex<BTreeMap<String, Task>>,
    line: Mutex<Line>,
    /// Whether a release is being put in place.
    placing: Mutex<bool>,
    /// Somebody who waits for that has a reason to look again.
    placed: Condvar,
    /// The last "Update all", until the user dismisses it.
    all: Mutex<Option<UpdateAll>>,
}

/// Installs and updates that wait for a thread, and the threads there are.
#[derive(Default)]
struct Line {
    jobs: VecDeque<Job>,
    workers: usize,
}

type Work = Box<dyn FnOnce(&Running) -> Result<String, Stop> + Send>;

struct Job {
    id: String,
    all: bool,
    work: Work,
}

/// The right to put a release in place, until it is dropped.
struct Placing(Manager);

impl Drop for Placing {
    fn drop(&mut self) {
        *lock(&self.0.0.placing) = false;
        self.0.0.placed.notify_all();
    }
}

/// Ends its task, also when its thread ends without a result.
struct Running {
    manager: Manager,
    id: String,
    ended: bool,
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.ended {
            let why = "It stopped unexpectedly.".into();
            self.manager.end(&self.id, Err(Stop::Failed(why)));
        }
    }
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Manager {
    /// `repaint` shows the window again, if there is one.
    pub fn new(
        host: Option<Host>,
        state: Shared,
        updates: Updates,
        repaint: runtime::Repaint,
    ) -> Self {
        Self(Arc::new(Inner {
            host,
            state,
            updates,
            repaint,
            tasks: Mutex::default(),
            line: Mutex::default(),
            placing: Mutex::default(),
            placed: Condvar::new(),
            all: Mutex::default(),
        }))
    }

    pub fn state(&self) -> &Shared {
        &self.0.state
    }

    /// The window shows which updates there are, so no notice has to.
    pub fn updates_seen(&self) {
        if let Some(host) = &self.0.host {
            self.0.updates.news(host);
        }
    }

    pub fn updates(&self) -> &Updates {
        &self.0.updates
    }

    fn tasks(&self) -> MutexGuard<'_, BTreeMap<String, Task>> {
        lock(&self.0.tasks)
    }

    pub fn task(&self, id: &str) -> Option<Task> {
        self.tasks().get(id).cloned()
    }

    /// Everything running or failed, by plugin ID.
    pub fn all_tasks(&self) -> Vec<(String, Task)> {
        let tasks = self.tasks();
        tasks
            .iter()
            .map(|(id, t)| (id.clone(), t.clone()))
            .collect()
    }

    /// Forgets a failure.
    pub fn dismiss(&self, id: &str) {
        self.tasks().retain(|at, task| at != id || task.runs());
    }

    /// The plugins on this computer, by name.
    pub fn copies(&self) -> Vec<Copy> {
        let Some(host) = &self.0.host else {
            return Vec::new();
        };
        let catalog = runtime::lock(&self.0.state).catalog.plugins.clone();
        let mut copies: Vec<Copy> = host
            .plugins()
            .into_iter()
            .map(|p| {
                let shown = catalog.iter().find(|c| c.id == p.id);
                let origin = match p.source {
                    Some(_) => Some(Origin::Development),
                    None => p.recorded.as_ref().map(|r| r.origin.clone()),
                };
                let recorded = p.recorded.as_ref().map(|r| r.version.as_str());
                let version = p.manifest.as_ref().map(|m| m.version.as_str());
                let owner = secrets::Owner::new(&p.id, origin.as_ref());
                Copy {
                    name: match p.manifest.as_ref().map(|m| clean(&m.name)) {
                        Some(name) if !name.trim().is_empty() => name,
                        _ => p.id.clone(),
                    },
                    version: clean(version.or(recorded).unwrap_or_default()),
                    withheld: p.enabled
                        && p.manifest.is_some()
                        && origin.is_some()
                        && secrets::withheld(owner).is_some(),
                    icon: shown.and_then(|c| c.icon.clone()),
                    readable: p.manifest.is_some(),
                    status: p.status,
                    enabled: p.enabled,
                    linked: p.source,
                    origin,
                    recorded: p.recorded,
                    kept: p.kept.filter(|k| self.0.updates.may_go_back(k).is_ok()),
                    id: p.id,
                }
            })
            .collect();
        sort(&mut copies);
        copies
    }

    /// How many keys use the plugin, actions inside other actions included.
    pub fn keys_of(&self, id: &str) -> usize {
        fn count(key: &KeyConfig, uses: &dyn Fn(&str) -> bool) -> usize {
            let inner = key.groups.iter().flatten().map(|k| count(k, uses));
            usize::from(uses(&key.action)) + inner.sum::<usize>()
        }
        let s = runtime::lock(&self.0.state);
        let plugin = s.catalog.plugins.iter().find(|p| p.id == id);
        // What a copy that cannot be read offers is not known; actions are
        // named after their plugin.
        let uses = |action: &str| match plugin.filter(|p| !p.actions.is_empty()) {
            Some(p) => p.actions.iter().any(|a| a.uuid == action),
            None => action
                .strip_prefix(id)
                .is_some_and(|rest| rest.starts_with('.')),
        };
        let pages = s.profiles.iter().flat_map(|p| p.all_pages());
        pages
            .flat_map(|page| page.keys.values())
            .filter(|key| count(key, &uses) > 0)
            .count()
    }

    /// What the user has to look at before `plugin` takes the place of
    /// `copy`.
    pub fn review(&self, copy: &Copy, plugin: &Listed, details: &Details) -> Vec<Concern> {
        self.compare(
            &copy.id,
            copy.declared(),
            &review::declared(plugin, details),
        )
    }

    fn compare(&self, id: &str, installed: Option<&Declared>, new: &Declared) -> Vec<Concern> {
        let removed = review::removed(&runtime::lock(&self.0.state), id, installed, new);
        review::review(installed, new, removed)
    }

    /// The record name and the version of the installed copy. Quick, also on
    /// the host's own thread.
    fn installed(&self, id: &str) -> Option<(String, String)> {
        let plugins = self.0.host.as_ref()?.plugins();
        let plugin = plugins.into_iter().find(|p| p.id == id)?;
        plugin.recorded.map(|r| (r.copy, r.version))
    }

    /// The version that can be gone back to, as the host knows it now.
    fn kept(&self, id: &str) -> Option<Provenance> {
        let plugins = self.0.host.as_ref()?.plugins();
        plugins.into_iter().find(|p| p.id == id)?.kept
    }

    /// Puts a task on the list, unless something runs for the plugin already.
    fn claim(&self, id: &str, task: Task) -> bool {
        let mut tasks = self.tasks();
        if tasks.get(id).is_some_and(Task::runs) {
            return false;
        }
        tasks.insert(id.to_owned(), task);
        true
    }

    /// Runs `work` for a plugin at once, unless something runs for it already.
    fn start(
        &self,
        id: &str,
        task: Task,
        work: impl FnOnce(&Running) -> Result<String, Stop> + Send + 'static,
    ) {
        if !self.claim(id, task) {
            return;
        }
        let running = Running {
            manager: self.clone(),
            id: id.to_owned(),
            ended: false,
        };
        let spawned = std::thread::Builder::new()
            .name("deckly-plugin-change".into())
            .spawn(move || {
                let result = work(&running);
                running.end(result);
            });
        if let Err(e) = spawned {
            self.end(id, Err(no_thread(&e)));
        }
    }

    /// The same for an install or update, which waits for its turn. What
    /// belongs to "Update all" lets everything else go first.
    fn line_up(
        &self,
        id: &str,
        task: Task,
        work: impl FnOnce(&Running) -> Result<String, Stop> + Send + 'static,
    ) -> bool {
        let all = task.all;
        if !self.claim(id, task) {
            return false;
        }
        let mut line = lock(&self.0.line);
        let first = line.jobs.iter().position(|job| job.all && !all);
        let at = first.unwrap_or(line.jobs.len());
        let job = Job {
            id: id.to_owned(),
            all,
            work: Box::new(work),
        };
        line.jobs.insert(at, job);
        if line.workers >= MAX_AT_ONCE {
            return true;
        }
        let manager = self.clone();
        let spawned = std::thread::Builder::new()
            .name("deckly-plugin-install".into())
            .spawn(move || manager.work());
        match spawned {
            Ok(_) => line.workers += 1,
            // The others take over; without any, nobody would.
            Err(e) if line.workers == 0 => {
                let jobs = std::mem::take(&mut line.jobs);
                drop(line);
                for job in jobs {
                    self.end(&job.id, Err(no_thread(&e)));
                }
            }
            Err(_) => {}
        }
        true
    }

    /// How many threads work on the line. Names in `/proc` do not tell: a
    /// new thread has that of the one that started it for a moment.
    #[cfg(test)]
    pub fn workers(&self) -> usize {
        lock(&self.0.line).workers
    }

    /// What each thread of the line does until the line is empty.
    fn work(self) {
        let next = || {
            let mut line = lock(&self.0.line);
            let job = line.jobs.pop_front();
            if job.is_none() {
                line.workers = line.workers.saturating_sub(1);
            }
            job
        };
        while let Some(job) = next() {
            let running = Running {
                manager: self.clone(),
                id: job.id,
                ended: false,
            };
            let result = (job.work)(&running);
            running.end(result);
        }
    }

    /// Takes a task off the list, or leaves why it failed on it. A text is
    /// told in Deckly's main window.
    fn end(&self, id: &str, result: Result<String, Stop>) {
        let ended = {
            let mut tasks = self.tasks();
            let Some(task) = tasks.get_mut(id) else {
                return;
            };
            match &result {
                Err(Stop::Failed(why)) => {
                    task.step = Step::Failed(why.clone());
                    task.clone()
                }
                _ => {
                    let task = task.clone();
                    tasks.remove(id);
                    task
                }
            }
        };
        // Also an update that the user started from the plugin's page is one
        // that "Update all" need not wait for or complain about any more.
        let summary = ended.agreed.is_some().then(|| {
            let mut all = lock(&self.0.all);
            all.as_mut()?.ended(id, &result, ended.review)
        });
        let told = match result {
            // One message for all of them, at the end.
            _ if ended.all => summary.flatten().unwrap_or_default(),
            Ok(text) => text,
            Err(Stop::Cancelled) => String::new(),
            Err(Stop::Failed(why)) => format!("{}: {why}", ended.name),
        };
        if !told.is_empty() {
            runtime::lock(&self.0.state).notify(told);
        }
        (self.0.repaint)();
    }

    /// Shows a new step. An error when the user cancelled.
    fn go_on(&self, id: &str, step: Step) -> Result<(), Stop> {
        let mut tasks = self.tasks();
        let task = tasks.get_mut(id).ok_or(Stop::Cancelled)?;
        if task.cancelled {
            return Err(Stop::Cancelled);
        }
        task.step = step;
        drop(tasks);
        (self.0.repaint)();
        Ok(())
    }

    /// Installs the release that `plugin` shows. The user has agreed to it.
    pub fn install(&self, source: &Source, plugin: &Arc<Listed>) {
        let task = Task::new(&plugin.name, Some(plugin), Step::Waiting);
        let (source, plugin) = (source.clone(), plugin.clone());
        self.line_up(&plugin.id.clone(), task, move |running| {
            running.install(&source, &plugin)
        });
    }

    /// Puts the release that `plugin` shows in the place of the installed
    /// one. The user asked for it and has agreed to `agreed`; anything else
    /// that needs a review stops it.
    pub fn update(&self, source: &Source, plugin: &Arc<Listed>, agreed: Vec<Concern>) {
        self.line_up_update(source, plugin, agreed, false);
    }

    fn line_up_update(
        &self,
        source: &Source,
        plugin: &Arc<Listed>,
        agreed: Vec<Concern>,
        all: bool,
    ) -> bool {
        let task = Task {
            agreed: Some(agreed.clone()),
            all,
            ..Task::new(&plugin.name, Some(plugin), Step::Waiting)
        };
        let (source, plugin) = (source.clone(), plugin.clone());
        self.line_up(&plugin.id.clone(), task, move |running| {
            running.update(&source, &plugin, agreed)
        })
    }

    /// Goes back to the version before the installed one.
    pub fn roll_back(&self, copy: &Copy) {
        let copy = copy.clone();
        self.start(
            &copy.id.clone(),
            change(&copy, "Going back"),
            move |running| running.roll_back(&copy),
        );
    }

    /// Stops an install, unless the plugin is being put in place already.
    pub fn cancel(&self, id: &str) {
        let waiting = {
            let jobs = &mut lock(&self.0.line).jobs;
            let at = jobs.iter().position(|job| job.id == id);
            at.and_then(|at| jobs.remove(at)).is_some()
        };
        if waiting {
            return self.end(id, Err(Stop::Cancelled));
        }
        if let Some(task) = self.tasks().get_mut(id)
            && task.can_cancel()
        {
            task.cancelled = true;
        }
        // Held for a moment, so that nobody looks at the task before the
        // change and waits after the call.
        drop(lock(&self.0.placing));
        self.0.placed.notify_all();
    }

    // ----- "Update all" --------------------------------------------------

    /// The last "Update all", also a finished one.
    pub fn all(&self) -> Option<UpdateAll> {
        lock(&self.0.all).clone()
    }

    /// Starts what `all` has open, unless an earlier one is not done. The
    /// user has confirmed it once for all of them; each one that turns out
    /// to need a review stops there.
    pub fn update_all(&self, source: &Source, all: UpdateAll) {
        {
            let mut now = lock(&self.0.all);
            if now.as_ref().is_some_and(UpdateAll::runs) {
                return;
            }
            *now = Some(all);
        }
        self.start_open(source);
    }

    fn start_open(&self, source: &Source) {
        for plugin in self.all().iter().flat_map(UpdateAll::open) {
            if !self.line_up_update(source, plugin, Vec::new(), true) {
                let why = "Something else is changing this plugin right now.";
                if let Some(all) = &mut *lock(&self.0.all) {
                    all.ended(&plugin.id, &Err(why.into()), false);
                }
            }
        }
    }

    /// Tries once more what has failed, with the releases that `index` has
    /// now. What was updated stays as it is.
    pub fn retry_failed(&self, source: &Source, index: &Index) {
        let copies = self.copies();
        if let Some(all) = &mut *lock(&self.0.all) {
            all.reopen(|id| {
                let copy = copies.iter().find(|c| c.id == id)?;
                let now = index.get(id).filter(|now| copy.is_older_than(now))?;
                Some((now.clone(), copy.version.clone()))
            });
        }
        self.start_open(source);
    }

    /// Cancels what "Update all" has not put in place yet.
    pub fn cancel_all(&self) {
        // The last one first: otherwise each one that is cancelled makes
        // room for the next.
        let all = self.all();
        let open: Vec<_> = all.iter().flat_map(UpdateAll::open).collect();
        for plugin in open.into_iter().rev() {
            self.cancel(&plugin.id);
        }
    }

    /// Forgets a finished "Update all" and why its plugins failed.
    pub fn dismiss_all(&self) {
        let done = lock(&self.0.all).take_if(|all| !all.runs());
        for entry in done.iter().flat_map(|all| &all.entries) {
            self.dismiss(&entry.plugin.id);
        }
    }

    pub fn set_enabled(&self, copy: &Copy, enabled: bool) {
        let doing = if enabled { "Turning on" } else { "Turning off" };
        self.start(&copy.id, change(copy, doing), move |running| {
            let host = running.host()?;
            host.set_enabled(&running.id, enabled)
                .map_err(|e| format!("It was not changed: {e}."))?;
            Ok(String::new())
        });
    }

    /// Removes a plugin, and what `also` says of what this copy saved. Its
    /// keys stay in any case. `tell`: a notice in the main window says how it
    /// went.
    pub fn remove(&self, copy: &Copy, also: Also, tell: bool) {
        let copy = copy.clone();
        if tell && self.task(&copy.id).is_some_and(|task| task.runs()) {
            let text = format!("{} is being changed already. Try again soon.", copy.name);
            runtime::lock(&self.0.state).notify(text);
            return;
        }
        self.start(
            &copy.id.clone(),
            change(&copy, "Removing"),
            move |running| {
                let result = running.remove(&copy, also);
                let text = match &result {
                    Ok(done) => Some(done.clone()),
                    Err(Stop::Failed(why)) => Some(format!("{}: {why}", copy.name)),
                    Err(Stop::Cancelled) => None,
                };
                if let Some(text) = text.filter(|_| tell) {
                    runtime::lock(&running.manager.0.state).notify(text);
                }
                result
            },
        );
    }
}

fn change(copy: &Copy, doing: &'static str) -> Task {
    Task::new(&copy.name, None, Step::Changing(doing))
}

fn no_thread(e: &std::io::Error) -> Stop {
    format!("Deckly cannot start this: {e}").into()
}

/// Why a release was not put in place.
enum Trouble {
    Stop(Stop),
    /// A reason to go into a sentence.
    Because(String),
}

impl<T: Into<Stop>> From<T> for Trouble {
    fn from(why: T) -> Self {
        Self::Stop(why.into())
    }
}

impl Trouble {
    /// `what` did not happen.
    fn about(self, what: &str) -> Stop {
        match self {
            Self::Stop(stop) => stop,
            Self::Because(why) => format!("{what}: {why}.").into(),
        }
    }
}

impl Running {
    fn end(mut self, result: Result<String, Stop>) {
        self.ended = true;
        self.manager.end(&self.id, result);
    }

    fn host(&self) -> Result<&Host, String> {
        let host = self.manager.0.host.as_ref();
        host.ok_or_else(|| "Deckly could not start its plugins, so it cannot change them.".into())
    }

    fn go_on(&self, step: Step) -> Result<(), Stop> {
        self.manager.go_on(&self.id, step)
    }

    fn cancelled(&self) -> bool {
        self.manager.task(&self.id).is_none_or(|t| t.cancelled)
    }

    /// Waits until no other release is being put in place.
    fn placing(&self) -> Result<Placing, Stop> {
        let inner = &self.manager.0;
        let busy = lock(&inner.placing);
        let waits = |busy: &mut bool| *busy && !self.cancelled();
        let waited = inner.placed.wait_while(busy, waits);
        let mut busy = waited.unwrap_or_else(PoisonError::into_inner);
        if self.cancelled() {
            return Err(Stop::Cancelled);
        }
        *busy = true;
        drop(busy);
        Ok(Placing(self.manager.clone()))
    }

    fn install(&self, source: &Source, plugin: &Listed) -> Result<String, Stop> {
        let copies = self.manager.copies();
        let same_id = |c: &&Copy| c.id.eq_ignore_ascii_case(&plugin.id);
        if let Some(copy) = copies.iter().find(same_id) {
            return Err(if copy.is_from(plugin) {
                "It is installed already.".into()
            } else {
                copy.in_the_way().into()
            });
        }
        let authorize = || source.authorize(plugin);
        self.place(source, plugin, authorize, |_| Ok(()), || Ok(()))
            .map_err(|e| e.about("It was not installed"))?;
        self.manager.0.updates.forget_left(&plugin.id);
        Ok(format!("{} was installed", plugin.name))
    }

    fn update(
        &self,
        source: &Source,
        plugin: &Listed,
        agreed: Vec<Concern>,
    ) -> Result<String, Stop> {
        let copies = self.manager.copies();
        let same_id = |c: &&Copy| c.id.eq_ignore_ascii_case(&plugin.id);
        let copy = copies.into_iter().find(|c| same_id(&c));
        let copy = copy.ok_or("It was not updated: it is not installed any more.")?;
        if !copy.is_from(plugin) {
            return Err(copy.in_the_way().into());
        }
        if !copy.is_older_than(plugin) {
            return Err(
                format!("It was not updated: version {} is installed.", copy.version).into(),
            );
        }
        let installed = copy.recorded.as_ref().map(|r| r.copy.clone());
        let origin = copy.origin.clone();
        let (Some(installed), Some(origin)) = (installed, origin) else {
            return Err("It was not updated: the installed copy has no install record.".into());
        };
        // Asked once the release is known, and again right before anything
        // changes: an action can be put on a key during the download.
        let review = {
            let (manager, copy) = (self.manager.clone(), copy.clone());
            move |new: &Declared| -> Result<(), String> {
                let now = manager.compare(&copy.id, copy.declared(), new);
                match review::not_agreed(&now, &agreed).is_empty() {
                    true => Ok(()),
                    false => {
                        if let Some(task) = manager.tasks().get_mut(&copy.id) {
                            task.review = true;
                        }
                        Err("it changes something that you have to look at first; \
                             open its page and review the update"
                            .into())
                    }
                }
            }
        };
        let keep_settings = || {
            let form = plugins::global_form(&self.manager.0.state, &copy.id);
            kept_settings::save(&copy.id, &installed, &origin, form.as_deref(), false)
                .map_err(|e| format!("its settings cannot be kept: {e}"))
        };
        let authorize = || source.authorize_update(plugin);
        let placed = self.place(source, plugin, authorize, review, keep_settings);
        if let Err(e) = placed {
            kept_settings::drop_copy(&copy.id, &installed);
            return Err(e.about("It was not updated"));
        }
        self.settle();
        self.manager.0.updates.forget_left(&copy.id);
        Ok(format!(
            "{} was updated to version {}",
            plugin.name, plugin.version
        ))
    }

    /// Without a start nothing else brings the settings in line.
    fn settle(&self) {
        let host = self.manager.0.host.as_ref();
        if let Some(host) = host.filter(|h| {
            let plugins = h.plugins();
            plugins.iter().any(|p| p.id == self.id && !p.enabled)
        }) {
            plugins::settle_settings(host, &self.manager.0.state, &self.id);
        }
    }

    fn roll_back(&self, copy: &Copy) -> Result<String, Stop> {
        let host = self.host()?;
        let kept = copy.kept.clone();
        let kept = kept.ok_or("Deckly has no earlier version of it.")?;
        let approve = {
            let (manager, id, kept) = (self.manager.clone(), self.id.clone(), kept.clone());
            let installed = copy.recorded.as_ref().map(|r| r.copy.clone());
            move || {
                let now = manager.installed(&id);
                if now.as_ref().map(|n| &n.0) != installed.as_ref() {
                    return Err("another version has been installed since".into());
                }
                match manager.kept(&id).filter(|now| now.copy == kept.copy) {
                    Some(now) => manager.0.updates.may_go_back(&now),
                    None => Err("it is not there any more".into()),
                }
            }
        };
        let _placing = self.placing()?;
        host.roll_back(&copy.id, Box::new(approve))
            .map_err(|why| format!("Deckly did not go back to version {}: {why}.", kept.version))?;
        self.settle();
        self.manager.0.updates.leave(&copy.id, &copy.version);
        Ok(format!(
            "{} is at version {} again",
            copy.name, kept.version
        ))
    }

    /// Downloads the release that `plugin` shows and puts it in place.
    /// `authorize` asks the current catalog whether that may be. `review` is
    /// asked before the download and right before the change,
    /// `prepare` before the host does anything.
    fn place(
        &self,
        source: &Source,
        plugin: &Listed,
        authorize: impl Fn() -> Result<Authorization, String>,
        review: impl Fn(&Declared) -> Result<(), String> + Send + 'static,
        prepare: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), Trouble> {
        let host = self.host()?;
        self.go_on(Step::Checking)?;
        let before = self.manager.installed(&plugin.id);
        let mut allowed = authorize()?;
        let details = source.details(plugin).map_err(|problem| match problem {
            Problem::Offline(_) => "The Marketplace can't be reached.".to_owned(),
            Problem::Refused(why) => {
                format!("What it declares could not be loaded and verified: {why:.200}.")
            }
        })?;
        let declared = review::declared(plugin, &details);
        review(&declared).map_err(Trouble::Because)?;
        let size = allowed.package().bytes;
        self.go_on(Step::Downloading(0))?;
        let mut file = source
            .scratch()
            .map_err(|e| format!("The download cannot be saved: {e}"))?;
        let mut shown = Instant::now();
        let mut progress = |done: u64| {
            if done == size || shown.elapsed() >= REDRAW {
                shown = Instant::now();
                return self.go_on(Step::Downloading(done)).is_ok();
            }
            !self.cancelled()
        };
        let package = allowed.package();
        download::package(
            &source.route,
            &package.url,
            package.bytes,
            &package.sha256,
            &mut file,
            &mut progress,
        )?;
        self.go_on(Step::Ready)?;
        let _placing = self.placing()?;
        self.go_on(Step::Unpacking)?;
        // The download and the wait may have outlasted the catalog. A newer one can still
        // list the very same package.
        if allowed.check().is_err() {
            allowed = authorize()?;
        }
        let release = Release {
            plugin: allowed.plugin().to_owned(),
            publisher: allowed.publisher().id.clone(),
            version: allowed.release().version.to_string(),
            sha256: allowed.package().sha256.clone(),
            size: allowed.package().bytes,
            declared: Some(declared.clone()),
        };
        prepare().map_err(Trouble::Because)?;
        let (manager, id) = (self.manager.clone(), self.id.clone());
        let approve = move || {
            allowed
                .check()
                .map_err(|why| format!("the catalog does not allow it any more: {why}"))?;
            if manager.installed(&id) != before {
                return Err("another version has been installed since".into());
            }
            review(&declared)?;
            // From here on it cannot be cancelled.
            manager
                .go_on(&id, Step::Activating)
                .map_err(|_| "it was cancelled".to_owned())
        };
        host.keep_previous(self.manager.0.updates.keeps_previous());
        match host.install_release(file, &release, Box::new(approve)) {
            Ok(_) => {
                self.started(host);
                Ok(())
            }
            Err(_) if self.cancelled() => Err(Stop::Cancelled.into()),
            Err(why) => Err(Trouble::Because(why)),
        }
    }

    /// Waits for the first start of a plugin that was not here before; the
    /// host waits for that of an update. The next one starts only then.
    fn started(&self, host: &Host) {
        let until = Instant::now() + SETTLE;
        let starts = || {
            let plugins = host.plugins();
            let plugin = plugins.iter().find(|p| p.id == self.id);
            plugin.is_some_and(|p| p.status == Status::Starting)
        };
        while starts() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn remove(&self, copy: &Copy, also: Also) -> Result<String, Stop> {
        let host = self.host()?;
        let now = self.manager.copies().into_iter().find(|c| c.id == copy.id);
        let same = |now: &Copy| now.origin == copy.origin && now.linked == copy.linked;
        if !now.as_ref().is_some_and(same) {
            return Err("It was not removed: another copy has taken its place.".into());
        }
        if copy.linked.is_some() {
            return Err("It was not removed: it is linked for development.".into());
        }
        let saved = Also::default() != also;
        let origin = match &copy.origin {
            None if saved => {
                return Err(
                    "It was not removed: Deckly cannot tell which saved data is this copy's."
                        .into(),
                );
            }
            origin => origin.as_ref(),
        };
        // Better to learn now that the keyring is locked than half way.
        if let Some(origin) = origin.filter(|_| also.credentials) {
            secrets::check_forget(&copy.id, origin).map_err(|e| {
                format!("It was not removed, because its credentials cannot be deleted now: {e}.")
            })?;
        }
        host.remove(&copy.id)
            .map_err(|e| format!("It was not removed: {e}."))?;
        // They belong to a version that is gone too.
        kept_settings::forget(&copy.id);
        self.manager.0.updates.forget_left(&copy.id);
        let Some(origin) = origin.filter(|_| saved) else {
            return Ok(format!("{} was removed", copy.name));
        };
        self.last_messages();
        let mut left = Vec::new();
        if also.settings
            && let Err(e) = plugins::forget_global(&copy.id, origin)
        {
            left.push(format!("its saved settings are still there: {e}"));
        }
        if also.credentials
            && let Err(e) = secrets::forget(&copy.id, origin)
        {
            left.push(format!("some of its credentials are still there: {e}"));
        }
        if left.is_empty() {
            return Ok(format!("{} was removed with what it saved", copy.name));
        }
        Err(format!("It was removed, but {}.", left.join(", and ")).into())
    }

    /// Waits until the plugin is gone from the editor's catalog: then
    /// everything it sent before it was stopped has been handled, and
    /// nothing of it is saved again.
    fn last_messages(&self) {
        let until = Instant::now() + SETTLE;
        let known = || {
            let s = runtime::lock(&self.manager.0.state);
            s.catalog.plugins.iter().any(|p| p.id == self.id)
        };
        while known() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
