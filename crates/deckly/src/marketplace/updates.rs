//! Reading the signed catalog without a window, for two things:
//!
//! - Which releases were revoked: when Deckly starts and every few hours,
//!   whatever the user chose. [`Source`] passes that on to the plugin host,
//!   which stops their copies.
//! - Newer versions of installed plugins: once a day, unless the user turned
//!   that off, and whenever the Marketplace window loads the catalog. An
//!   update starts when the user asks for it.
//!
//! What was found belongs to Deckly and not to a window.

use super::listing::{Index, Listed, clean, this_host};
use super::source::{Problem, Source};
use crate::runtime::{self, Shared};
use deckly_core::Settings;
use deckly_plugin_host::{Host, Origin, Provenance};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const FILE: &str = "updates.json";
const FORMAT: u32 = 1;
const MAX_BYTES: u64 = 1024 * 1024;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How old the list of revoked releases may get while Deckly runs.
const SAFETY: Duration = Duration::from_secs(4 * 60 * 60);
/// After a check that failed, such as without a network.
const RETRY: Duration = Duration::from_secs(60 * 60);
/// So that starting Deckly at login does not compete with everything else.
const FIRST: Duration = Duration::from_secs(15);
/// How often the clock is looked at. A timer for a whole day would stop
/// while the computer sleeps.
const LOOK: Duration = Duration::from_secs(60 * 60);

/// What is remembered over restarts. Times are seconds since 1970.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Saved {
    format: u32,
    /// When updates were last looked for in a catalog that was verified.
    #[serde(default)]
    checked: u64,
    /// Versions the user went back from, by plugin ID.
    #[serde(default)]
    left: BTreeMap<String, Version>,
    /// Versions the user was told of, by plugin ID.
    #[serde(default)]
    told: BTreeMap<String, Version>,
}

/// What this run of Deckly did, in the same seconds. Each start asks anew.
#[derive(Clone, Copy, Debug, Default)]
struct Run {
    /// When the host last answered with a catalog that was verified.
    checked: Option<u64>,
    /// When it was last asked.
    tried: Option<u64>,
    /// The user wants to know now.
    asked: bool,
    /// The last answer to that was none.
    failed: bool,
}

/// The release a plugin has in the last catalog that was read.
struct Newest {
    id: String,
    publisher: String,
    version: String,
}

#[derive(Clone)]
pub struct Updates(Arc<Inner>);

struct Inner {
    /// `None`: there is no Marketplace, and so nothing to look for.
    source: Option<Source>,
    state: Shared,
    repaint: runtime::Repaint,
    clock: fn() -> SystemTime,
    saved: Mutex<Saved>,
    run: Mutex<Run>,
    newest: Mutex<Vec<Newest>>,
    /// A catalog was read since the user was last told of updates.
    news: AtomicBool,
    /// Wakes the thread that waits for the next check.
    wake: Condvar,
    woken: Mutex<bool>,
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Updates {
    pub fn new(source: Option<Source>, state: Shared, repaint: runtime::Repaint) -> Self {
        Self::with_clock(source, state, repaint, SystemTime::now)
    }

    pub(super) fn with_clock(
        source: Option<Source>,
        state: Shared,
        repaint: runtime::Repaint,
        clock: fn() -> SystemTime,
    ) -> Self {
        let file = source.as_ref().map(|s| s.folder().join(FILE));
        let saved = file.and_then(|f| read(&f)).unwrap_or_default();
        Self(Arc::new(Inner {
            source,
            state,
            repaint,
            clock,
            saved: Mutex::new(saved),
            run: Mutex::default(),
            newest: Mutex::default(),
            news: AtomicBool::new(false),
            wake: Condvar::new(),
            woken: Mutex::default(),
        }))
    }

    pub fn source(&self) -> Option<Source> {
        self.0.source.clone()
    }

    fn now(&self) -> u64 {
        let now = (self.0.clock)().duration_since(UNIX_EPOCH);
        now.map_or(0, |t| t.as_secs())
    }

    /// Starts the regular checks, when there is a Marketplace to ask.
    pub fn start(&self) {
        let Some(source) = self.source() else { return };
        let this = self.clone();
        let started = std::thread::Builder::new()
            .name("deckly-plugin-updates".into())
            .spawn(move || {
                this.wait(FIRST);
                // Known without asking anybody.
                if let Some(index) = source.saved(&this_host()).filter(|_| this.enabled()) {
                    this.found(&index);
                }
                loop {
                    this.look();
                    this.wait(LOOK);
                }
            });
        if let Err(e) = started {
            eprintln!("deckly: cannot look for plugin updates: {e}");
        }
    }

    fn wait(&self, time: Duration) {
        let woken = lock(&self.0.woken);
        let waited = self.0.wake.wait_timeout_while(woken, time, |woken| !*woken);
        let mut woken = waited.unwrap_or_else(PoisonError::into_inner).0;
        *woken = false;
    }

    /// Asks for the catalog if that is due.
    pub(super) fn look(&self) {
        let Some(source) = &self.0.source else {
            return;
        };
        let now = self.now();
        // A time that is still to come was written before the clock was set
        // back. It must not stop the checks until it is reached again.
        let over = |at: u64, wait: Duration| at > now || now - at >= wait.as_secs();
        let asked = lock(&self.0.run).asked;
        let daily = asked || (self.enabled() && over(lock(&self.0.saved).checked, DAY));
        {
            let mut run = lock(&self.0.run);
            let due = |at: Option<u64>, wait| at.is_none_or(|at| over(at, wait));
            let due = (daily || due(run.checked, SAFETY)) && due(run.tried, RETRY);
            if !asked && !due {
                return;
            }
            run.tried = Some(now);
        }
        match source.check(&this_host()) {
            Ok(index) if daily => self.checked(&index),
            Ok(index) => {
                self.answered();
                self.still_offered(&index);
            }
            Err(Problem::Offline(why) | Problem::Refused(why)) => {
                eprintln!("deckly: cannot look for plugin updates: {why:.200}");
                let mut run = lock(&self.0.run);
                (run.asked, run.failed) = (false, asked || run.failed);
                drop(run);
                (self.0.repaint)();
            }
        }
    }

    fn answered(&self) {
        let now = Some(self.now());
        *lock(&self.0.run) = Run {
            checked: now,
            ..Run::default()
        };
    }

    /// The host just answered with this catalog, and updates were wanted.
    pub fn checked(&self, index: &Index) {
        self.answered();
        {
            let mut saved = lock(&self.0.saved);
            saved.checked = self.now();
            self.save(&saved);
        }
        self.found(index);
    }

    fn found(&self, index: &Index) {
        let newest = index.updates().map(|row| Newest {
            id: row.id.clone(),
            publisher: row.publisher_id.clone(),
            version: row.version.clone(),
        });
        *lock(&self.0.newest) = newest.collect();
        self.0.news.store(true, Ordering::Relaxed);
        (self.0.repaint)();
    }

    /// Forgets updates that were found before and are not on offer any more,
    /// such as revoked ones. It is not the day to tell of new ones.
    fn still_offered(&self, index: &Index) {
        lock(&self.0.newest).retain(|n| {
            let now = index.get(&n.id).filter(|row| row.available());
            now.is_some_and(|row| row.version == n.version && row.publisher_id == n.publisher)
        });
        (self.0.repaint)();
    }

    /// Looks for updates as soon as possible, also when that is off.
    pub fn check_now(&self) {
        lock(&self.0.run).asked = true;
        self.wake();
    }

    /// Whether the user still waits for [`Updates::check_now`].
    pub fn checking(&self) -> bool {
        lock(&self.0.run).asked
    }

    /// Whether the last [`Updates::check_now`] found no current catalog.
    pub fn failed(&self) -> bool {
        lock(&self.0.run).failed
    }

    fn wake(&self) {
        *lock(&self.0.woken) = true;
        self.0.wake.notify_all();
    }

    /// When updates were last looked for.
    pub fn last(&self) -> Option<SystemTime> {
        let at = lock(&self.0.saved).checked;
        (at > 0).then(|| UNIX_EPOCH + Duration::from_secs(at))
    }

    pub fn enabled(&self) -> bool {
        self.settings(|s| s.check_plugin_updates)
    }

    pub fn set_enabled(&self, on: bool) {
        self.change(|s| s.check_plugin_updates = on);
        if on {
            self.wake();
        }
    }

    /// Whether a notice tells of newer versions.
    pub fn notifies(&self) -> bool {
        self.settings(|s| s.notify_plugin_updates)
    }

    pub fn set_notifies(&self, on: bool) {
        self.change(|s| s.notify_plugin_updates = on);
    }

    /// Whether the version before an update is kept to go back to.
    pub fn keeps_previous(&self) -> bool {
        self.settings(|s| s.keep_previous_plugins)
    }

    pub fn set_keeps_previous(&self, on: bool) {
        self.change(|s| s.keep_previous_plugins = on);
    }

    fn settings<T>(&self, read: impl FnOnce(&Settings) -> T) -> T {
        read(&runtime::lock(&self.0.state).settings)
    }

    fn change(&self, change: impl FnOnce(&mut Settings)) {
        let mut state = runtime::lock(&self.0.state);
        change(&mut state.settings);
        state.save_settings();
    }

    /// Deletes the saved details and pictures, and says so when that is done.
    pub fn clear_cache(&self) {
        let Some(source) = self.source() else { return };
        let this = self.clone();
        let started = std::thread::Builder::new()
            .name("deckly-clear-cache".into())
            .spawn(move || {
                let text = match source.clear_cache() {
                    Ok(0) => "The Marketplace's cache is empty".to_owned(),
                    Ok(bytes) => format!(
                        "The Marketplace's cache was cleared ({:.1} MB)",
                        bytes as f64 / 1e6
                    ),
                    Err(e) => format!("The Marketplace's cache could not be cleared: {e}"),
                };
                runtime::lock(&this.0.state).notify(text);
                (this.0.repaint)();
            });
        if let Err(e) = started {
            let text = format!("The Marketplace's cache could not be cleared: {e}");
            runtime::lock(&self.0.state).notify(text);
        }
    }

    /// How many installed plugins have an update to tell about.
    pub fn count(&self, host: &Host) -> usize {
        self.waiting(host).len()
    }

    /// The installed plugins with an update to tell about: ID, name and the
    /// new version.
    fn waiting(&self, host: &Host) -> Vec<(String, String, String)> {
        let newest = lock(&self.0.newest);
        if newest.is_empty() {
            return Vec::new();
        }
        let plugins = host.plugins().into_iter().filter(|p| p.source.is_none());
        let waiting = plugins.filter_map(|p| {
            let copy = p.recorded?;
            let new = newest.iter().find(|n| {
                n.id == p.id
                    && from(&copy.origin, &n.publisher)
                    && is_newer(&n.version, &copy.version)
                    && !self.was_left(&n.id, &n.version)
            })?;
            let name = p.manifest.map_or_else(|| p.id.clone(), |m| clean(&m.name));
            Some((p.id, name, new.version.clone()))
        });
        waiting.collect()
    }

    /// What to tell the user about updates that were found since this was
    /// last asked. Each version is told once, also over restarts.
    pub fn news(&self, host: &Host) -> Option<String> {
        if !self.0.news.load(Ordering::Relaxed) || !self.notifies() {
            return None;
        }
        self.0.news.store(false, Ordering::Relaxed);
        let waiting = self.waiting(host);
        let versions = waiting.iter();
        let versions =
            versions.filter_map(|(id, _, v)| Some((id.clone(), Version::parse(v).ok()?)));
        let versions: BTreeMap<String, Version> = versions.collect();
        {
            let mut saved = lock(&self.0.saved);
            let known = |(id, new): (&String, &Version)| saved.told.get(id) == Some(new);
            if versions.iter().all(known) {
                return None;
            }
            saved.told = versions;
            self.save(&saved);
        }
        let what = match waiting.as_slice() {
            [(_, name, version)] => format!("Version {version} of {name} is available"),
            all => format!("{} plugin updates are available", all.len()),
        };
        Some(format!("{what}. See Updates in the Marketplace window"))
    }

    /// Whether the user went back from this version, or from a later one.
    /// They are not told of it again, but can still install it.
    pub fn was_left(&self, id: &str, version: &str) -> bool {
        let saved = lock(&self.0.saved);
        let left = saved.left.get(id).zip(Version::parse(version).ok());
        left.is_some_and(|(left, version)| version <= *left)
    }

    pub fn leave(&self, id: &str, version: &str) {
        if let Ok(version) = Version::parse(version) {
            let mut saved = lock(&self.0.saved);
            saved.left.insert(id.to_owned(), version);
            self.save(&saved);
        }
    }

    /// The user chose a version again, or removed the plugin.
    pub fn forget_left(&self, id: &str) {
        let mut saved = lock(&self.0.saved);
        if saved.left.remove(id).is_some() {
            self.save(&saved);
        }
    }

    /// Whether a version kept on this computer may take the place of the
    /// installed one: not when its package was revoked. The error is for the
    /// user.
    ///
    /// Everything that offers or does this asks here, and only here. `kept`
    /// is what the plugin host says now, so ask it again before a change.
    pub fn may_go_back(&self, kept: &Provenance) -> Result<(), String> {
        match &kept.blocked {
            Some(why) => Err(format!("it was revoked and is blocked: {why}")),
            None => Ok(()),
        }
    }

    /// Without the file the next start looks for updates once more; nothing
    /// else is lost.
    fn save(&self, saved: &Saved) {
        let Some(source) = &self.0.source else { return };
        let mut saved = saved.clone();
        saved.format = FORMAT;
        if let Err(e) = write(source.folder(), &saved) {
            eprintln!("deckly: cannot save when plugin updates were checked: {e}");
        }
    }
}

fn read(file: &Path) -> Option<Saved> {
    let mut bytes = Vec::new();
    let open = std::fs::File::open(file).ok()?;
    open.take(MAX_BYTES).read_to_end(&mut bytes).ok()?;
    let saved: Saved = serde_json::from_slice(&bytes).ok()?;
    (saved.format == FORMAT).then_some(saved)
}

fn write(dir: &Path, saved: &Saved) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&serde_json::to_vec(saved)?)?;
    let path: PathBuf = dir.join(FILE);
    file.persist(path).map(drop).map_err(|e| e.error)
}

fn from(origin: &Origin, publisher: &str) -> bool {
    let own = origin.publisher();
    own.is_some_and(|own| own.eq_ignore_ascii_case(publisher))
}

/// Whether `new` is a later version than `installed`. What cannot be
/// compared is not.
pub fn is_newer(new: &str, installed: &str) -> bool {
    match (Version::parse(new), Version::parse(installed)) {
        (Ok(new), Ok(installed)) => new > installed,
        _ => false,
    }
}

/// The update that `listed`, the release for this computer, is for an
/// installed copy of `version` from `origin`.
pub fn is_update(listed: &Listed, origin: Option<&Origin>, version: &str) -> bool {
    listed.available()
        && origin.is_some_and(|o| from(o, &listed.publisher_id))
        && is_newer(&listed.version, version)
}
