//! The Marketplace window: browse, search and inspect the plugins of the
//! verified catalog, also without a network, install them, and turn off or
//! remove what is installed.
//!
//! `source` loads and verifies on its own threads, from the web through
//! `site`, `listing` decides what
//! to show, `view` draws it. `manage` changes what is installed, with
//! packages from `download`; that goes on when the window closes. `updates`
//! looks for revoked releases every few hours and for newer versions once a
//! day, without a window; `review` says what one changes that needs the
//! user's own yes. `update_all` updates many plugins after one question.
//! `missing` finds what the keys use and nothing here has.
//! `picture` scales pictures to the size they are shown at.
//! This module holds the window's state.

#[cfg(all(feature = "test-marketplace", not(debug_assertions)))]
compile_error!("`test-marketplace` trusts test keys and must not be in a release build");

mod download;
#[cfg(test)]
mod fixtures;
mod link;
mod listing;
mod manage;
mod missing;
mod picture;
mod review;
mod site;
mod source;
mod update_all;
mod updates;
mod view;

pub use listing::clean;
pub use manage::Manager;
pub use source::Source;
pub use updates::Updates;
pub use view::Removal;

use crate::logo;
use crate::runtime::{Msg, Shared};
use deckly_catalog::{Badge, Details};
use deckly_plugin_host::Host;
use eframe::egui::{self, Color32};
use listing::{Found, Index, Listed};
use manage::Copy;
use picture::Picture;
use review::Concern;
use source::{Done, Files, Job, Problem, Update};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use update_all::{Compared, Question};

const SIZE: [f32; 2] = [1180.0, 800.0];
const MIN_SIZE: [f32; 2] = [760.0, 520.0];
/// How long the window keeps its fixed size on Linux: after it got the focus,
/// and after its first frame when it gets none.
const FOCUSED: Duration = Duration::from_millis(300);
const UNFOCUSED: Duration = Duration::from_secs(2);
/// Icons waiting to be loaded. More are asked for as these arrive, so a
/// quick scroll does not leave a long queue behind.
const MAX_WAITING_ICONS: usize = 8;
/// Icons kept as textures; more than the largest window shows.
const MAX_ICONS: usize = 160;
/// A catalog this old that could not be refreshed may well be out of date.
const OLD: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The Marketplace this Deckly uses, if there is one. Asked for once: what
/// was checked with its host in this run counts for everything that uses it.
pub fn source() -> Option<Source> {
    Source::configured()
}

/// The Marketplace window, open or closed. Closing it stops loading and
/// frees its images; the saved catalog makes the next opening quick. Installs
/// and removals that run go on.
#[derive(Default)]
pub struct Marketplace {
    window: Option<Arc<Mutex<Window>>>,
}

/// How many plugins the keys of these profiles use that are not here.
pub fn missing_plugins(state: &Shared, host: Option<&Host>, profiles: &[String]) -> usize {
    if profiles.is_empty() {
        return 0;
    }
    let installed = host.map(Host::plugins).unwrap_or_default();
    let installed: Vec<String> = installed.into_iter().map(|p| p.id).collect();
    missing::count(&crate::runtime::lock(state), &installed, profiles)
}

impl Marketplace {
    /// Opens the window, or brings it to the front. `manager` outlives it.
    pub fn open(&mut self, ctx: &egui::Context, manager: &Manager) {
        if self.window.is_some() {
            ctx.send_viewport_cmd_to(viewport_id(), egui::ViewportCommand::Focus);
        } else {
            let source = manager.updates().source();
            let window = Window::new(ctx, source, manager.clone());
            self.window = Some(Arc::new(Mutex::new(window)));
        }
    }

    /// Opens the window on what is missing on the keys. Nothing is installed
    /// or removed by that.
    pub fn open_missing(&mut self, ctx: &egui::Context, manager: &Manager) {
        self.open(ctx, manager);
        if let Some(window) = &self.window {
            let mut window = lock(window);
            window.select(None);
            window.view = View::Missing;
        }
        wake(ctx);
    }

    /// Opens the window on the page of the plugin that a link names. Nothing
    /// is installed by that. `new_window`: an open window can only come to
    /// the front as a new one, which keeps everything in it.
    pub fn open_link(
        &mut self,
        ctx: &egui::Context,
        manager: &Manager,
        link: crate::link::Link,
        new_window: bool,
    ) {
        let again = self.window.is_some() && new_window;
        self.open(ctx, manager);
        if let Some(window) = &self.window {
            let mut window = lock(window);
            window.follow(ctx, link);
            if again {
                window.flexible = None;
                WINDOW.fetch_add(1, Ordering::Relaxed);
            }
        }
        wake(ctx);
    }

    pub fn close(&mut self) {
        self.window = None;
    }

    pub fn is_open(&self) -> bool {
        self.window.is_some()
    }

    /// Runs with every frame of the main window. This one draws on its own:
    /// Wayland gives a covered main window no frames, so a window drawn
    /// together with it would stand still in full screen.
    pub fn show(&mut self, ctx: &egui::Context, state: &Shared, runtime: &Sender<Msg>) {
        if self.window.as_ref().is_some_and(|w| lock(w).closed) {
            self.close();
        }
        let Some(window) = self.window.clone() else {
            return;
        };
        let (state, runtime) = (state.clone(), runtime.clone());
        let mut builder = egui::ViewportBuilder::default()
            .with_title("Marketplace - Deckly")
            .with_icon(logo::window_icon())
            .with_inner_size(SIZE)
            .with_min_inner_size(MIN_SIZE);
        // Tiling compositors (Hyprland, Sway, niri, i3) let a window float
        // when its smallest size is its largest, and decide that when it
        // appears. So this one has only one size until then, and keeps
        // floating when it gets others. Not `with_resizable`: winit does not
        // bring the limits back after it.
        if cfg!(target_os = "linux") {
            builder = if lock(&window).opening() {
                builder.with_min_inner_size(SIZE).with_max_inner_size(SIZE)
            } else {
                builder.with_max_inner_size(egui::Vec2::INFINITY)
            };
        }
        ctx.show_viewport_deferred(viewport_id(), builder, move |ui, _class| {
            let ctx = ui.ctx().clone();
            let mut window = lock(&window);
            window.appear(&ctx);
            window.poll();
            window.contents(ui);
            if let Some(url) = window.link.take()
                && let Err(e) = crate::os::open_url(&url)
            {
                crate::runtime::lock(&state).notify(e);
            }
            if std::mem::take(&mut window.restore.changed) {
                let _ = runtime.send(Msg::Refresh);
            }
            if ctx.input(|i| i.viewport().close_requested()) {
                window.closed = true;
                // Only a frame of the main window removes this one, and it
                // gets none while this one covers the whole screen.
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
            // It shows what changes here. Also, a thread that asks for a
            // repaint during this frame means that window but gets this one.
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        });
    }
}

/// Repaints the main window and, if it is open, the Marketplace. From any
/// thread.
pub fn wake(ctx: &egui::Context) {
    ctx.request_repaint_of(egui::ViewportId::ROOT);
    if ctx.input(|i| i.raw.viewports.contains_key(&viewport_id())) {
        ctx.request_repaint_of(viewport_id());
    }
}

fn lock(window: &Mutex<Window>) -> MutexGuard<'_, Window> {
    window.lock().unwrap_or_else(|p| p.into_inner())
}

/// Counts the windows that took the place of an open one.
static WINDOW: AtomicU64 = AtomicU64::new(0);

fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("deckly-marketplace", WINDOW.load(Ordering::Relaxed)))
}

/// What the main area shows.
#[derive(Debug, PartialEq, Eq)]
enum Phase<'a> {
    /// This Deckly has no Marketplace to browse.
    NotYet,
    Loading,
    /// No catalog at all, and why.
    Failed(&'a Problem),
    /// A catalog without plugins.
    Empty,
    Browse,
}

/// The state of something loaded for one plugin or picture.
enum Slot<T> {
    Waiting,
    Ready(T),
    Failed(Problem),
}

struct IconSlot {
    /// `None` while it loads, and when it cannot be shown.
    picture: Option<(Picture, Color32)>,
    /// The frame that last drew it.
    used: u64,
}

/// The lists of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Discover,
    Installed,
    /// Installed plugins that have a newer version.
    Updates,
    /// Plugins that keys use and that are not here.
    Missing,
}

struct Window {
    manager: Manager,
    /// What is installed, as of this frame.
    copies: Vec<Copy>,
    view: View,
    /// A Community plugin waiting for the user's consent.
    consent: Option<Arc<Listed>>,
    /// A plugin the user is asked about before it is removed.
    removal: Option<Removal>,
    /// An update that changes what the user has to look at first, and what.
    reviewed: Option<(Arc<Listed>, Copy, Vec<Concern>)>,
    /// A plugin to go back to an earlier version of, and whether its own
    /// settings go back with it.
    going_back: Option<(Copy, bool)>,
    /// The question before many plugins are updated.
    update_all: Option<Question>,
    /// What is missing on the keys, and what the user does about it.
    restore: view::Restore,
    /// Icons of installed plugins, by picture.
    copy_icons: HashMap<u64, Picture>,

    source: Option<Source>,
    index: Option<Arc<Index>>,
    issued: Option<SystemTime>,
    /// Running while the catalog loads.
    updates: Option<Receiver<Update>>,
    problem: Option<Problem>,
    files: Option<Files>,

    query: String,
    category: Option<String>,
    unavailable: bool,
    /// What the three above find; `None` after one of them changed.
    found: Option<Arc<Found>>,
    selected: Option<Arc<Listed>>,
    /// The ID of a plugin that a link named and that is not found yet.
    linked: Option<crate::link::Link>,

    /// The selected plugin's details, by the hash that names them.
    details: Option<(String, Slot<Box<Details>>)>,
    /// Its screenshots and banner.
    pictures: HashMap<String, Slot<Picture>>,
    enlarged: Option<String>,
    icons: HashMap<String, IconSlot>,
    waiting_icons: HashSet<String>,

    focus_search: bool,
    focus_back: bool,
    /// A web address to open.
    link: Option<String>,
    /// When the address of the shown plugin was copied, in the time of egui.
    copied: Option<f64>,
    /// The user closed the window.
    closed: bool,
    /// From when on it may have any size.
    flexible: Option<Instant>,
}

impl Window {
    /// Whether the window is not there yet, or only just.
    fn opening(&self) -> bool {
        self.flexible.is_none_or(|from| Instant::now() < from)
    }

    /// The first frame is drawn before the window is there. One that has the
    /// focus is there for sure.
    fn appear(&mut self, ctx: &egui::Context) {
        if !self.opening() {
            return;
        }
        let now = Instant::now();
        let focused = ctx.input(|i| i.viewport().focused == Some(true));
        let wait = if focused { FOCUSED } else { UNFOCUSED };
        let from = self.flexible.map_or(now + wait, |f| f.min(now + wait));
        self.flexible = Some(from);
        // The main window lifts the limits, and draws after each frame here.
        ctx.request_repaint_after(from - now);
    }

    fn new(ctx: &egui::Context, source: Option<Source>, manager: Manager) -> Self {
        let mut window = Self {
            manager,
            copies: Vec::new(),
            view: View::Discover,
            consent: None,
            removal: None,
            reviewed: None,
            going_back: None,
            update_all: None,
            restore: Default::default(),
            copy_icons: HashMap::new(),
            source,
            index: None,
            issued: None,
            updates: None,
            problem: None,
            files: None,
            query: String::new(),
            category: None,
            unavailable: false,
            found: None,
            selected: None,
            linked: None,
            details: None,
            pictures: HashMap::new(),
            enlarged: None,
            icons: HashMap::new(),
            waiting_icons: HashSet::new(),
            focus_search: false,
            focus_back: false,
            link: None,
            copied: None,
            closed: false,
            flexible: None,
        };
        window.reload(ctx);
        window
    }

    /// Loads the catalog, again after a problem.
    fn reload(&mut self, ctx: &egui::Context) {
        self.forget_failures();
        let Some(source) = self.source.as_ref().filter(|_| self.updates.is_none()) else {
            return;
        };
        let started = source.load(ctx, listing::this_host()).and_then(|updates| {
            if self.files.is_none() {
                self.files = Some(source.files(ctx)?);
            }
            Ok(updates)
        });
        match started {
            Ok(updates) => self.updates = Some(updates),
            Err(e) => self.problem = Some(Problem::Refused(format!("no thread: {e}"))),
        }
    }

    /// What could not be loaded is asked for again.
    fn forget_failures(&mut self) {
        self.pictures.retain(|_, p| !matches!(p, Slot::Failed(_)));
        let waiting = &self.waiting_icons;
        self.icons
            .retain(|hash, icon| icon.picture.is_some() || waiting.contains(hash));
        if matches!(self.details, Some((_, Slot::Failed(_)))) {
            self.details = None;
        }
    }

    fn poll(&mut self) {
        self.poll_catalog();
        self.find_linked();
    }

    fn poll_catalog(&mut self) {
        self.compare_updates();
        while let Some(updates) = &self.updates {
            match updates.try_recv() {
                Ok(update) => self.update(update),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    let why = "loading stopped unexpectedly".into();
                    self.problem = Some(Problem::Refused(why));
                    self.updates = None;
                }
            }
        }
        while let Some(files) = &self.files {
            match files.results.try_recv() {
                Ok(done) => self.done(done),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.files_stopped();
                    break;
                }
            }
        }
    }

    /// The loader is gone. Whatever still waits for it has failed; trying
    /// again starts a new one.
    fn files_stopped(&mut self) {
        self.files = None;
        self.waiting_icons.clear();
        let why = || Problem::Refused("loading stopped unexpectedly".into());
        if let Some((_, slot @ Slot::Waiting)) = &mut self.details {
            *slot = Slot::Failed(why());
        }
        for slot in self.pictures.values_mut() {
            if matches!(slot, Slot::Waiting) {
                *slot = Slot::Failed(why());
            }
        }
    }

    fn update(&mut self, update: Update) {
        let asked = matches!(&update, Update::Checked(Ok(_)));
        self.take(update);
        if let Some(index) = self.index.as_ref().filter(|_| asked) {
            self.manager.updates().checked(index);
            self.manager.updates_seen();
        }
    }

    fn take(&mut self, update: Update) {
        let loaded = match update {
            // Also when something is shown already: a check without the window
            // may have saved a newer one, which the next answer calls known.
            Update::Saved(saved) => saved,
            Update::Checked(result) => {
                self.updates = None;
                match result {
                    Ok(new) => {
                        self.problem = None;
                        self.forget_failures();
                        new
                    }
                    Err(problem) => {
                        self.problem = Some(problem);
                        None
                    }
                }
            }
        };
        let Some(loaded) = loaded else { return };
        self.selected = self
            .selected
            .take()
            .and_then(|s| loaded.index.get(&s.id).cloned());
        // Nobody agrees to a release that the page no longer shows.
        self.consent = self.consent.take().filter(|asked| {
            let now = loaded.index.get(&asked.id);
            now.is_some_and(|now| now.installable() && now.same_offer(asked))
        });
        self.reviewed = self.reviewed.take().filter(|(asked, ..)| {
            let now = loaded.index.get(&asked.id);
            now.is_some_and(|now| now.available() && now.same_offer(asked))
        });
        self.update_all = self
            .update_all
            .take()
            .filter(|q| q.still_offered(&loaded.index));
        self.restore.still_offered(&loaded.index);
        let known = |key: &String| loaded.index.categories(true).any(|c| c.key == *key);
        self.category = self.category.take().filter(known);
        self.issued = Some(loaded.issued);
        self.index = Some(Arc::new(loaded.index));
        self.found = None;
    }

    fn done(&mut self, done: Done) {
        match done {
            Done::Details(hash, result) => {
                // The user may have gone on to another plugin.
                if let Some((wanted, slot)) = &mut self.details
                    && *wanted == hash
                {
                    *slot = match result {
                        Ok(details) => Slot::Ready(details),
                        Err(problem) => Slot::Failed(problem),
                    };
                }
            }
            Done::Picture(hash, result) => {
                if let Some(slot) = self.pictures.get_mut(&hash) {
                    *slot = match result {
                        Ok(image) => Slot::Ready(Picture::new(hash, image)),
                        Err(problem) => Slot::Failed(problem),
                    };
                }
            }
            Done::Icon(hash, result) => {
                self.waiting_icons.remove(&hash);
                if let (Some(slot), Some(icon)) = (self.icons.get_mut(&hash), result) {
                    slot.picture = Some((Picture::new(hash, icon.image), icon.ground));
                }
            }
        }
    }

    fn phase(&self) -> Phase<'_> {
        match (&self.source, &self.index, &self.problem) {
            (None, ..) => Phase::NotYet,
            (_, Some(index), _) if index.is_empty() => Phase::Empty,
            (_, Some(_), _) => Phase::Browse,
            (_, None, Some(problem)) if self.updates.is_none() => Phase::Failed(problem),
            _ => Phase::Loading,
        }
    }

    /// What to say above a catalog that is not known to be current.
    fn notice(&self, now: SystemTime) -> Option<String> {
        let (problem, issued) = (self.problem.as_ref()?, self.issued?);
        let date = date(issued);
        let mut text = match problem {
            Problem::Offline(_) => format!(
                "The Marketplace can't be reached. You are browsing the catalog of {date}, \
                 saved on this computer."
            ),
            Problem::Refused(_) => format!(
                "The current catalog could not be loaded and verified, so Deckly does not use \
                 it. You are browsing the catalog of {date}, saved on this computer."
            ),
        };
        if now.duration_since(issued).is_ok_and(|age| age > OLD) {
            text.push_str(" It is old: plugins may have been updated or removed since.");
        }
        text.push_str(" Nothing can be installed from a saved catalog.");
        Some(text)
    }

    fn found(&mut self) -> Arc<Found> {
        let index = &self.index;
        let (query, category) = (&self.query, self.category.as_deref());
        let unavailable = self.unavailable;
        let find = || match index {
            Some(index) => Arc::new(index.find(query, category, unavailable)),
            None => Arc::default(),
        };
        self.found.get_or_insert_with(find).clone()
    }

    /// The copy with the plugin's ID on this computer.
    fn copy_of(&self, plugin: &Listed) -> Option<&Copy> {
        let same = |c: &&Copy| c.id.eq_ignore_ascii_case(&plugin.id);
        self.copies.iter().find(same)
    }

    /// The newer version of an installed plugin that works here.
    fn update_of(&self, copy: &Copy) -> Option<&Arc<Listed>> {
        let listed = self.index.as_ref()?.get(&copy.id)?;
        copy.is_older_than(listed).then_some(listed)
    }

    /// How many plugins have an update that the user did not go back from.
    fn updates_to_tell(&self) -> usize {
        let updates = self.manager.updates();
        let told = |new: &&Arc<Listed>| !updates.was_left(&new.id, &new.version);
        let new = self.copies.iter().filter_map(|c| self.update_of(c));
        new.filter(told).count()
    }

    /// The user pressed Update for the version whose details the page
    /// shows. What needs a review is asked first.
    fn ask_to_update(&mut self, plugin: &Arc<Listed>) {
        let Some(copy) = self.copy_of(plugin).cloned() else {
            return;
        };
        let Some((_, Slot::Ready(details))) = &self.details else {
            return;
        };
        let concerns = self.manager.review(&copy, plugin, details);
        if concerns.is_empty() {
            self.update_plugin(plugin, concerns);
        } else {
            self.reviewed = Some((plugin.clone(), copy, concerns));
        }
    }

    fn update_plugin(&self, plugin: &Arc<Listed>, agreed: Vec<Concern>) {
        let ready = plugin.available() && self.blocked().is_none();
        if let Some(source) = self.source.as_ref().filter(|_| ready) {
            self.manager.update(source, plugin, agreed);
        }
    }

    /// The user pressed "Update all". What the new versions declare is
    /// loaded and compared before they can say yes.
    fn ask_to_update_all(&mut self, ctx: &egui::Context) {
        let ready = self.source.as_ref().filter(|_| self.blocked().is_none());
        let (Some(source), Some(index)) = (ready, &self.index) else {
            return;
        };
        let question = Question::new(&self.copies, index, self.manager.updates());
        match source.compare(ctx, question.plugins()) {
            Ok(answers) => {
                self.update_all = Some(Question {
                    answers: Some(answers),
                    ..question
                });
            }
            Err(e) => {
                let why = format!("Deckly cannot start this: {e}");
                crate::runtime::lock(self.manager.state()).notify(why);
            }
        }
    }

    fn compare_updates(&mut self) {
        let Some(question) = &mut self.update_all else {
            return;
        };
        while let Some(answers) = &question.answers {
            match answers.try_recv() {
                Ok((at, details)) => {
                    let Some(asked) = question.updates.get_mut(at) else {
                        continue;
                    };
                    asked.compared = match details {
                        Ok(details) => {
                            let found = self.manager.review(&asked.copy, &asked.plugin, &details);
                            match found.is_empty() {
                                true => Compared::Same,
                                false => Compared::Review,
                            }
                        }
                        Err(_) => Compared::Unknown,
                    };
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => question.compared_all(),
            }
        }
    }

    /// The user said yes to the question that is shown.
    fn update_all(&mut self) {
        let question = self.update_all.take().filter(Question::is_ready);
        let ready = self.source.as_ref().filter(|_| self.blocked().is_none());
        if let (Some(question), Some(source)) = (question, ready) {
            self.manager.update_all(source, question.yes());
        }
    }

    /// Why nothing can be installed right now.
    fn blocked(&self) -> Option<&'static str> {
        match &self.problem {
            _ if self.updates.is_some() => Some("Deckly is checking that the catalog is current."),
            Some(Problem::Offline(_)) => Some(
                "The Marketplace can't be reached, and Deckly installs only from a catalog that \
                 it has just checked.",
            ),
            Some(Problem::Refused(_)) => Some(
                "The current catalog could not be verified, and Deckly installs only from one \
                 that was.",
            ),
            None => None,
        }
    }

    /// The user pressed Install. A Community plugin needs their consent
    /// first.
    fn ask_to_install(&mut self, plugin: &Arc<Listed>) {
        match plugin.badge {
            Badge::Deckly => self.install(plugin),
            Badge::Community => self.consent = Some(plugin.clone()),
        }
    }

    fn install(&self, plugin: &Arc<Listed>) {
        let ready = plugin.installable() && self.blocked().is_none();
        if let Some(source) = self.source.as_ref().filter(|_| ready) {
            self.manager.install(source, plugin);
        }
    }

    fn select(&mut self, plugin: Option<Arc<Listed>>) {
        self.selected = plugin;
        self.linked = None;
        // Pictures are large; the ones still loading are dropped on arrival.
        self.pictures.clear();
        self.enlarged = None;
        self.details = None;
        self.copied = None;
    }

    fn show_category(&mut self, category: Option<String>) {
        self.select(None);
        self.view = View::Discover;
        self.category = category;
        self.found = None;
    }

    /// Asks for the selected plugin's details once.
    fn want_details(&mut self, plugin: &Arc<Listed>) {
        let hash = &plugin.files().release.details.sha256;
        if matches!(&self.details, Some((have, _)) if have == hash) {
            return;
        }
        self.pictures.clear();
        self.enlarged = None;
        let slot = self.ask(Job::Details(plugin.clone()));
        self.details = Some((hash.clone(), slot));
    }

    fn want_picture(&mut self, image: &deckly_catalog::Image) {
        if !self.pictures.contains_key(&image.sha256) {
            let slot = self.ask(Job::Picture(image.clone()));
            self.pictures.insert(image.sha256.clone(), slot);
        }
    }

    fn ask<T>(&self, job: Job) -> Slot<T> {
        let sent = self.files.as_ref().map(|f| f.requests.send(job));
        match sent {
            Some(Ok(())) => Slot::Waiting,
            _ => Slot::Failed(Problem::Refused("loading stopped unexpectedly".into())),
        }
    }

    /// The icon if it is loaded, else asks for it. Drops the icons that were
    /// not drawn for the longest time when there are many.
    fn icon(&mut self, frame: u64, image: &deckly_catalog::Image) -> Option<(Picture, Color32)> {
        if let Some(slot) = self.icons.get_mut(&image.sha256) {
            slot.used = frame;
            return slot.picture.clone();
        }
        if self.waiting_icons.len() >= MAX_WAITING_ICONS {
            return None;
        }
        if self.icons.len() >= MAX_ICONS {
            let oldest = self.icons.iter().min_by_key(|(_, slot)| slot.used);
            let (hash, used) = oldest.map(|(hash, slot)| (hash.clone(), slot.used))?;
            if used >= frame.saturating_sub(1) {
                return None;
            }
            self.icons.remove(&hash);
        }
        if let Slot::Waiting = self.ask::<()>(Job::Icon(image.clone())) {
            self.waiting_icons.insert(image.sha256.clone());
        }
        let slot = IconSlot {
            picture: None,
            used: frame,
        };
        self.icons.insert(image.sha256.clone(), slot);
        None
    }
}

/// When updates were last looked for, in words.
pub fn last_checked(updates: &Updates) -> String {
    match updates.last() {
        Some(at) => format!("Last checked {}", ago(SystemTime::now(), at)),
        None => "Not checked yet".to_owned(),
    }
}

/// How long ago something was, in words.
fn ago(now: SystemTime, at: SystemTime) -> String {
    let hours = now.duration_since(at).map_or(0, |d| d.as_secs() / 3600);
    match hours {
        0 => "less than an hour ago".into(),
        1 => "an hour ago".into(),
        2..48 => format!("{hours} hours ago"),
        _ => format!("on {}", date(at)),
    }
}

/// `24 December 2026`, in UTC.
fn date(time: SystemTime) -> String {
    const MONTHS: [(&str, u64); 12] = [
        ("January", 31),
        ("February", 28),
        ("March", 31),
        ("April", 30),
        ("May", 31),
        ("June", 30),
        ("July", 31),
        ("August", 31),
        ("September", 30),
        ("October", 31),
        ("November", 30),
        ("December", 31),
    ];
    let seconds = time.duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs());
    let mut days = seconds / (24 * 60 * 60);
    // Every 400 years are the same; what is left is quick to count.
    let mut year = 1970 + days / 146_097 * 400;
    days %= 146_097;
    let leap = |y: u64| y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400));
    while days >= 365 + u64::from(leap(year)) {
        days -= 365 + u64::from(leap(year));
        year += 1;
    }
    for (month, length) in MONTHS {
        let length = length + u64::from(month == "February" && leap(year));
        if days < length {
            return format!("{} {month} {year}", days + 1);
        }
        days -= length;
    }
    year.to_string()
}

#[cfg(test)]
mod tests;
