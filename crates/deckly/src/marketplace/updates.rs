//! Looking for newer versions of installed plugins: once a day, unless the
//! user turned that off, and whenever the Marketplace window loads the
//! catalog. It only reads the signed catalog; an update starts when the user
//! asks for it. What was found belongs to Deckly and not to a window.

use super::listing::{Index, Listed, this_host};
use super::source::{Problem, Source};
use crate::runtime::{self, Shared};
use deckly_plugin_host::{Host, Origin, Provenance};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const FILE: &str = "updates.json";
const FORMAT: u32 = 1;
const MAX_BYTES: u64 = 1024 * 1024;
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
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
    /// When the host last answered with a catalog that was verified.
    #[serde(default)]
    checked: u64,
    /// When it was last asked.
    #[serde(default)]
    tried: u64,
    /// Versions the user went back from, by plugin ID.
    #[serde(default)]
    left: BTreeMap<String, Version>,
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
    newest: Mutex<Vec<Newest>>,
    /// Wakes the thread that waits for the next check.
    wake: Condvar,
    woken: Mutex<bool>,
    /// Packages that must not run any more, by SHA-256.
    #[cfg(test)]
    pub blocked: Mutex<Vec<String>>,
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
            newest: Mutex::default(),
            wake: Condvar::new(),
            woken: Mutex::default(),
            #[cfg(test)]
            blocked: Mutex::default(),
        }))
    }

    pub fn source(&self) -> Option<Source> {
        self.0.source.clone()
    }

    fn now(&self) -> u64 {
        let now = (self.0.clock)().duration_since(UNIX_EPOCH);
        now.map_or(0, |t| t.as_secs())
    }

    /// Starts the daily check, when there is a Marketplace to ask.
    pub fn start_daily(&self) {
        let Some(source) = self.source() else { return };
        let this = self.clone();
        let started = std::thread::Builder::new()
            .name("deckly-plugin-updates".into())
            .spawn(move || {
                this.wait(FIRST);
                // Known without asking anybody.
                if let Some(index) = source.saved(&this_host()) {
                    this.found(&index);
                }
                loop {
                    this.daily();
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

    /// Asks for the catalog if that is on and due.
    pub(super) fn daily(&self) {
        let on = runtime::lock(&self.0.state).settings.check_plugin_updates;
        let Some(source) = self.0.source.as_ref().filter(|_| on) else {
            return;
        };
        let now = self.now();
        // A time that is still to come was written before the clock was set
        // back. It must not stop the checks until it is reached again.
        let over = |at: u64, wait: Duration| at > now || now - at >= wait.as_secs();
        {
            let mut saved = lock(&self.0.saved);
            if !over(saved.checked, DAY) || !over(saved.tried, RETRY) {
                return;
            }
            saved.tried = now;
            self.save(&saved);
        }
        match source.check(&this_host()) {
            Ok(index) => self.checked(&index),
            Err(Problem::Offline(why) | Problem::Refused(why)) => {
                eprintln!("deckly: cannot look for plugin updates: {why:.200}");
            }
        }
    }

    /// The host just answered with this catalog.
    pub fn checked(&self, index: &Index) {
        {
            let mut saved = lock(&self.0.saved);
            saved.checked = self.now();
            saved.tried = saved.checked;
            self.save(&saved);
        }
        self.found(index);
    }

    fn found(&self, index: &Index) {
        let rows = index.all().iter().filter(|row| row.available());
        let newest = rows.map(|row| Newest {
            id: row.id.clone(),
            publisher: row.publisher_id.clone(),
            version: row.version.clone(),
        });
        *lock(&self.0.newest) = newest.collect();
        (self.0.repaint)();
    }

    /// When the catalog was last checked with the host.
    pub fn last(&self) -> Option<SystemTime> {
        let at = lock(&self.0.saved).checked;
        (at > 0).then(|| UNIX_EPOCH + Duration::from_secs(at))
    }

    pub fn enabled(&self) -> bool {
        runtime::lock(&self.0.state).settings.check_plugin_updates
    }

    pub fn set_enabled(&self, on: bool) {
        {
            let mut state = runtime::lock(&self.0.state);
            state.settings.check_plugin_updates = on;
            state.save_settings();
        }
        if on {
            *lock(&self.0.woken) = true;
            self.0.wake.notify_all();
        }
    }

    /// How many installed plugins have an update to tell about.
    pub fn count(&self, host: &Host) -> usize {
        let newest = lock(&self.0.newest);
        if newest.is_empty() {
            return 0;
        }
        let plugins = host.plugins();
        let waiting = plugins.iter().filter(|p| p.source.is_none()).filter(|p| {
            let Some(copy) = &p.recorded else {
                return false;
            };
            newest.iter().any(|n| {
                n.id == p.id
                    && from(&copy.origin, &n.publisher)
                    && is_newer(&n.version, &copy.version)
                    && !self.was_left(&n.id, &n.version)
            })
        });
        waiting.count()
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
    /// installed one. The error is for the user.
    ///
    /// Everything that offers or does this asks here, and only here. The
    /// catalog cannot name revoked releases yet; once it can, they belong
    /// here.
    pub fn may_go_back(&self, _plugin: &str, kept: &Provenance) -> Result<(), String> {
        #[cfg(test)]
        if let Some(package) = &kept.package_sha256
            && lock(&self.0.blocked).contains(package)
        {
            return Err(format!("version {} is blocked", kept.version));
        }
        let _ = kept;
        Ok(())
    }

    #[cfg(all(test, unix))]
    pub fn block(&self, package: &str) {
        lock(&self.0.blocked).push(package.to_owned());
    }

    /// Without the file the next start checks once more; nothing else is
    /// lost.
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
