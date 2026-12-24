//! The Marketplace window: browse, search and inspect the plugins of the
//! verified catalog, also without a network. It installs nothing yet.
//!
//! `source` loads and verifies on its own threads, `listing` decides what
//! to show, `view` draws it. This module holds the window's state.

#[cfg(all(feature = "test-marketplace", not(debug_assertions)))]
compile_error!("`test-marketplace` trusts test keys and must not be in a release build");

#[cfg(test)]
mod fixtures;
mod listing;
mod source;
mod view;

use crate::logo;
use deckly_catalog::Details;
use eframe::egui::{self, Color32, TextureHandle, TextureOptions};
use listing::{Found, Index, Listed};
use source::{Done, Files, Job, Problem, Source, Update};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SIZE: [f32; 2] = [1180.0, 800.0];
const MIN_SIZE: [f32; 2] = [760.0, 520.0];
/// Icons waiting to be loaded. More are asked for as these arrive, so a
/// quick scroll does not leave a long queue behind.
const MAX_WAITING_ICONS: usize = 8;
/// Icons kept as textures; more than the largest window shows.
const MAX_ICONS: usize = 160;
/// A catalog this old that could not be refreshed may well be out of date.
const OLD: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The Marketplace window, open or closed. Closing it stops its threads and
/// frees its images; the saved catalog makes the next opening quick.
#[derive(Default)]
pub struct Marketplace {
    window: Option<Window>,
}

impl Marketplace {
    /// Opens the window, or brings it to the front.
    pub fn open(&mut self, ctx: &egui::Context) {
        if self.window.is_some() {
            ctx.send_viewport_cmd_to(viewport_id(), egui::ViewportCommand::Focus);
        } else {
            self.window = Some(Window::new(ctx, Source::configured()));
        }
    }

    pub fn close(&mut self) {
        self.window = None;
    }

    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        self.window.is_some()
    }

    /// Runs every frame. Returns a web address the user wants to open.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<String> {
        let window = self.window.as_mut()?;
        window.poll(ctx);
        let builder = egui::ViewportBuilder::default()
            .with_title("Marketplace - Deckly")
            .with_icon(logo::window_icon())
            .with_inner_size(SIZE)
            .with_min_inner_size(MIN_SIZE);
        let mut close = false;
        ctx.show_viewport_immediate(viewport_id(), builder, |ui, _class| {
            close |= ui.ctx().input(|i| i.viewport().close_requested());
            window.contents(ui);
        });
        let link = window.link.take();
        if close {
            self.close();
        }
        link
    }
}

fn viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("deckly-marketplace")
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
    texture: Option<(TextureHandle, Color32)>,
    /// The frame that last drew it.
    used: u64,
}

struct Window {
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

    /// The selected plugin's details, by the hash that names them.
    details: Option<(String, Slot<Box<Details>>)>,
    /// Its screenshots and banner.
    pictures: HashMap<String, Slot<TextureHandle>>,
    enlarged: Option<String>,
    icons: HashMap<String, IconSlot>,
    waiting_icons: HashSet<String>,

    focus_search: bool,
    focus_back: bool,
    /// A web address to open.
    link: Option<String>,
}

impl Window {
    fn new(ctx: &egui::Context, source: Option<Source>) -> Self {
        let mut window = Self {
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
            details: None,
            pictures: HashMap::new(),
            enlarged: None,
            icons: HashMap::new(),
            waiting_icons: HashSet::new(),
            focus_search: false,
            focus_back: false,
            link: None,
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
            .retain(|hash, icon| icon.texture.is_some() || waiting.contains(hash));
        if matches!(self.details, Some((_, Slot::Failed(_)))) {
            self.details = None;
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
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
                Ok(done) => self.done(ctx, done),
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
        let loaded = match update {
            // Trying again must not take away what is already shown.
            Update::Saved(saved) => saved.filter(|_| self.index.is_none()),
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
        let known = |key: &String| loaded.index.categories(true).any(|c| c.key == *key);
        self.category = self.category.take().filter(known);
        self.issued = Some(loaded.issued);
        self.index = Some(Arc::new(loaded.index));
        self.found = None;
    }

    fn done(&mut self, ctx: &egui::Context, done: Done) {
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
                        Ok(image) => {
                            Slot::Ready(ctx.load_texture(hash, image, TextureOptions::LINEAR))
                        }
                        Err(problem) => Slot::Failed(problem),
                    };
                }
            }
            Done::Icon(hash, result) => {
                self.waiting_icons.remove(&hash);
                if let (Some(slot), Some(icon)) = (self.icons.get_mut(&hash), result) {
                    let texture = ctx.load_texture(hash, icon.image, TextureOptions::LINEAR);
                    slot.texture = Some((texture, icon.ground));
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

    fn select(&mut self, plugin: Option<Arc<Listed>>) {
        self.selected = plugin;
        // Pictures are large; the ones still loading are dropped on arrival.
        self.pictures.clear();
        self.enlarged = None;
        self.details = None;
    }

    fn show_category(&mut self, category: Option<String>) {
        self.select(None);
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
    fn icon(
        &mut self,
        frame: u64,
        image: &deckly_catalog::Image,
    ) -> Option<(egui::TextureId, Color32)> {
        if let Some(slot) = self.icons.get_mut(&image.sha256) {
            slot.used = frame;
            return slot.texture.as_ref().map(|(t, ground)| (t.id(), *ground));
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
            texture: None,
            used: frame,
        };
        self.icons.insert(image.sha256.clone(), slot);
        None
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
