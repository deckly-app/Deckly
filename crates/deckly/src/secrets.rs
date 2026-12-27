//! Secrets of plugin settings forms (passwords, tokens).
//!
//! A secret's value never goes into a profile, a profile export, a backup or
//! a plugin's global settings file. Those hold a reference instead,
//! `{"deckly_secret": "<id>"}`, and the value lives in the system's secret
//! store (`os::secrets`) under the plugin's id and that reference. On a
//! system without a usable store, the values go into one file in Deckly's
//! data folder that only the user can read, and the form says so. When a
//! store is found later, the file's secrets move into it and the file goes.
//!
//! Deckly plugins never see references: [`reveal`] puts the values back on
//! the way to the plugin, and [`keep`] takes them out of settings a plugin
//! sends back.
//!
//! What a plugin saved belongs to the plugin as one [`Origin`] provides it
//! ([`Owner`]): a Marketplace publisher, a copy installed by hand, a changed
//! copy the user kept, or a development link. Only one origin of a plugin
//! may use it at a time: the first to ask, then whichever the user allows
//! ([`allow`]). Until then a copy from another origin gets neither secrets
//! nor settings, and cannot store any.
//!
//! Each origin keeps its secrets and the plugin's global settings under
//! names of its own, so an origin the user allows starts without any and
//! never sees another's, which stay kept for that origin. The settings of
//! the plugin's keys are part of the user's profiles and exist once: an
//! origin the user allows gets them, and the button says so. Which origin
//! may use a plugin's settings is kept in `secret-access.json` next to the
//! fallback file.
//!
//! What was stored before origins were told apart keeps its old names and
//! belongs to the copy installed by hand, or to the development link of a
//! plugin that was linked when this Deckly first ran, so the copy that used
//! it goes on using it.
//!
//! The editor never waits for the store: [`Vault::peek`] answers from the
//! cache and reads a missing value on the secrets thread, and
//! [`Vault::set_later`] puts a new value into the cache at once and writes it
//! on that thread. A write that fails takes its value back out of the cache
//! and leaves a message for the form ([`Vault::take_write_error`]).

use crate::os::secrets::{self as system, Name};
pub use deckly_plugin_host::Origin;
use deckly_plugin_host::manifest::valid_uuid;
use deckly_plugin_host::proto::Form;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// The property of a reference object.
pub const MARK: &str = "deckly_secret";
/// The fallback file's name in the data folder.
const FILE: &str = "secrets.json";
/// Which origin of each plugin may use its secrets, in the data folder.
const ACCESS_FILE: &str = "secret-access.json";
/// An access file larger than this is not read.
const MAX_ACCESS_BYTES: u64 = 1024 * 1024;
/// A fallback file larger than this is not read.
const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// A secret longer than this is refused.
const MAX_SECRET_BYTES: usize = 8 * 1024;
/// How long a store that failed is left alone before it is asked again, so
/// a locked keyring does not slow every frame down.
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// Reads and writes waiting for the secrets thread; more are refused.
const MAX_JOBS: usize = 128;

/// A reference to a secret, as the settings keep it.
pub fn reference(id: &str) -> Value {
    json!({ MARK: id })
}

/// The id in a reference.
pub fn reference_id(v: &Value) -> Option<&str> {
    let o = v.as_object().filter(|o| o.len() == 1)?;
    o.get(MARK)?.as_str().filter(|id| valid_id(id))
}

/// Ids are Deckly's own (UUIDs, `global.<field>`); anything else in a
/// reference was not written by Deckly and is ignored.
fn valid_id(id: &str) -> bool {
    (1..=96).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// A new id for a key's secret. Keys have no stable id of their own, so
/// the reference carries one; a copied key shares its secret until either
/// copy is given a new one.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// The id of a secret in a plugin's global settings.
pub fn global_id(field: &str) -> String {
    format!("global.{field}")
}

/// Where the values are kept.
enum Backend {
    System,
    File(PathBuf),
}

/// A secret as the editor can have it without waiting.
#[derive(Clone, Debug, PartialEq)]
pub enum Peek {
    /// The value; `None` when there is none.
    Ready(Option<String>),
    /// The store could not be read.
    Failed(String),
    /// Being read; ask again on a later frame.
    Loading,
    /// Kept from this copy of the plugin, and why.
    Withheld(String),
}

/// Whose secrets: a plugin, as the copy from `origin` provides it. `None`
/// while the origin of the running copy is not known; such an owner gets
/// no secrets.
#[derive(Clone, Copy, Debug)]
pub struct Owner<'a> {
    pub plugin: &'a str,
    pub origin: Option<&'a Origin>,
}

impl<'a> Owner<'a> {
    pub fn new(plugin: &'a str, origin: Option<&'a Origin>) -> Self {
        Self { plugin, origin }
    }
}

/// The plugin and the name a secret is stored under.
type Slot = (String, String);

/// The names an origin's secrets are stored under start with this, but for
/// the origin that owns the names from before origins were told apart.
fn scope(origin: &Origin) -> String {
    match origin {
        Origin::Marketplace { publisher } => format!("marketplace.{publisher}"),
        Origin::Manual => "manual".into(),
        Origin::Kept { id } => format!("kept.{id}"),
        Origin::Development => "development".into(),
    }
}

/// Whether `text` is a scope Deckly could have written.
pub fn valid_scope(text: &str) -> bool {
    let name = text
        .strip_prefix("marketplace.")
        .or_else(|| text.strip_prefix("kept."));
    match name {
        Some(name) => valid_uuid(name),
        None => matches!(text, "manual" | "development"),
    }
}

/// A name a secret is stored under: `<id>`, or `<scope>/<id>`.
fn valid_stored(name: &str) -> bool {
    match name.split_once('/') {
        Some((scope, id)) => valid_scope(scope) && valid_id(id),
        None => valid_id(name),
    }
}

/// Which origin of a plugin may use its secrets.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Grant {
    /// [`Origin::key`] of the origin allowed; none before any asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    allowed: Option<String>,
    /// The origin whose secrets have names without a scope; none for the
    /// copy installed by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    legacy: Option<String>,
}

impl Grant {
    fn legacy(&self) -> &str {
        self.legacy.as_deref().unwrap_or("manual")
    }
}

#[derive(Serialize, Deserialize)]
struct AccessFile {
    format: u32,
    plugins: BTreeMap<String, Grant>,
}

/// The grants of every plugin, and where they are kept.
struct Access {
    /// `None`: nowhere, so nothing is allowed that would have to be
    /// remembered.
    file: Option<PathBuf>,
    plugins: BTreeMap<String, Grant>,
    /// Why the file cannot be used; then no secret is given out.
    broken: Option<String>,
}

impl Access {
    /// Reads the access file. Without one, Deckly ran without origins
    /// before (or never ran): the secrets of plugins linked for development
    /// now (`linked`) are theirs.
    fn open(file: Option<PathBuf>, linked: impl FnOnce() -> Vec<String>) -> Self {
        let mut access = Self {
            file,
            plugins: BTreeMap::new(),
            broken: None,
        };
        let Some(path) = access.file.clone() else {
            return access;
        };
        match read_access(&path) {
            Ok(Some(plugins)) => access.plugins = plugins,
            Ok(None) => {
                for id in linked().into_iter().filter(|id| valid_uuid(id)) {
                    let legacy = Some(Origin::Development.key());
                    access.plugins.insert(
                        id,
                        Grant {
                            allowed: None,
                            legacy,
                        },
                    );
                }
                if let Err(e) = access.save() {
                    access.broken = Some(e);
                }
            }
            Err(e) => access.broken = Some(e),
        }
        access
    }

    fn save(&self) -> Result<(), String> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let all = AccessFile {
            format: 1,
            plugins: self.plugins.clone(),
        };
        let text = serde_json::to_string(&all).map_err(|e| e.to_string())?;
        write_private(file, &text)
    }

    /// The scope of an owner's secrets: `Ok(None)` for names without one.
    /// The first origin to ask is allowed, unless the plugin has global
    /// settings from before origins were told apart: those are another's. So
    /// is all a changed copy the user kept finds, which is never the first.
    fn scope(&mut self, owner: Owner<'_>, ask: bool) -> Result<Option<String>, String> {
        if let Some(why) = &self.broken {
            return Err(format!(
                "Deckly gives this plugin none of its saved settings: {why}"
            ));
        }
        let origin = owner
            .origin
            .ok_or("Saved settings are given out once the plugin has started.")?;
        let key = origin.key();
        let remembered = self.file.is_some();
        let grant = self.plugins.entry(owner.plugin.to_owned()).or_default();
        let allowed = match &grant.allowed {
            Some(allowed) => allowed.clone(),
            // Nowhere to remember a choice: only what was always allowed.
            None if !remembered => grant.legacy().to_owned(),
            None if matches!(origin, Origin::Kept { .. })
                || (key != grant.legacy() && crate::plugins::has_older_global(owner.plugin)) =>
            {
                grant.legacy().to_owned()
            }
            None if !ask => key.clone(),
            None => {
                grant.allowed = Some(key.clone());
                if let Err(e) = self.save() {
                    eprintln!("deckly: cannot remember which plugin copy may use secrets: {e}");
                }
                key.clone()
            }
        };
        if allowed != key {
            return Err(format!(
                "This is a different copy of the plugin. It cannot use your saved settings \
                 until you allow it. {}",
                saved_by(&allowed, origin)
            ));
        }
        let grant = self.plugins.get(owner.plugin);
        let legacy = grant.map_or("manual", Grant::legacy);
        Ok((legacy != key).then(|| scope(origin)))
    }

    /// Whose settings a copy waits for, when the user can let it use them.
    fn other_copy(&mut self, owner: Owner<'_>) -> Option<String> {
        let origin = owner.origin?;
        if self.broken.is_some() || self.scope(owner, false).is_ok() {
            return None;
        }
        let grant = self.plugins.get(owner.plugin)?;
        let allowed = grant.allowed.as_deref().unwrap_or(grant.legacy());
        Some(saved_by(allowed, origin))
    }

    /// The scope what an origin saved is kept under, whether or not it may
    /// use that now.
    fn kept_under(&self, plugin: &str, origin: &Origin) -> Result<Option<String>, String> {
        if let Some(why) = &self.broken {
            return Err(why.clone());
        }
        let legacy = self.plugins.get(plugin).map_or("manual", Grant::legacy);
        Ok((legacy != origin.key()).then(|| scope(origin)))
    }

    fn allow(&mut self, owner: Owner<'_>) -> Result<(), String> {
        if let Some(why) = &self.broken {
            return Err(why.clone());
        }
        let origin = owner.origin.ok_or("the plugin has not started")?;
        if self.file.is_none() {
            return Err("Deckly has no data folder to remember this in".into());
        }
        let grant = self.plugins.entry(owner.plugin.to_owned()).or_default();
        let before = grant.allowed.replace(origin.key());
        self.save().inspect_err(|_| {
            if let Some(g) = self.plugins.get_mut(owner.plugin) {
                g.allowed = before;
            }
        })
    }
}

fn read_access(file: &Path) -> Result<Option<BTreeMap<String, Grant>>, String> {
    let text = match read_bounded(file, MAX_ACCESS_BYTES) {
        Ok(Some(text)) => text,
        Ok(None) => return Ok(None),
        Err(e) => return Err(e),
    };
    let all: AccessFile =
        serde_json::from_str(&text).map_err(|_| format!("{} is not valid", file.display()))?;
    let known = |key: &Option<String>| key.as_deref().is_none_or(|k| Origin::from_key(k).is_some());
    let valid = all.format == 1
        && all
            .plugins
            .iter()
            .all(|(id, g)| valid_uuid(id) && known(&g.allowed) && known(&g.legacy));
    if !valid {
        return Err(format!("{} is not one Deckly wrote", file.display()));
    }
    Ok(Some(all.plugins))
}

/// Says which copy saved a plugin's settings, by its [`Origin::key`], and
/// which one asks for them.
fn saved_by(allowed: &str, origin: &Origin) -> String {
    let owner = match Origin::from_key(allowed) {
        Some(Origin::Kept { .. }) if matches!(origin, Origin::Kept { .. }) => {
            "an earlier changed copy you kept".to_owned()
        }
        Some(owner) => owner.to_string(),
        None => "another copy".to_owned(),
    };
    format!("The settings were saved by {owner}. This is {origin}.")
}

/// The plugins linked for development, from the plugin tool's link file.
fn linked_plugins() -> Vec<String> {
    use deckly_plugin_host::proto::dev;
    let Some(file) = crate::store::config_dir().map(|d| d.join(dev::LINKS_FILE)) else {
        return Vec::new();
    };
    let Ok(Some(text)) = read_bounded(&file, dev::MAX_LINKS_BYTES as u64) else {
        return Vec::new();
    };
    dev::Links::parse(text.as_bytes())
        .map(|links| links.plugins.into_keys().collect())
        .unwrap_or_default()
}

pub struct Vault {
    backend: Backend,
    /// Held while the store itself is read or written, so the file
    /// backend's read-modify-write never interleaves.
    io: Mutex<()>,
    /// Why the system's store is not used; shown under secret fields.
    fallback: Option<String>,
    /// Which origin of each plugin may use its secrets.
    access: Arc<Mutex<Access>>,
    /// Values read or written, by plugin and stored name; `None` is known
    /// missing.
    cache: Mutex<HashMap<Slot, Option<String>>>,
    /// Reads that failed, with when and why.
    failed: Mutex<HashMap<Slot, (Instant, String)>>,
    /// Slots being read or written on the secrets thread.
    busy: Mutex<HashMap<Slot, usize>>,
    /// Writes that failed, until a form shows them.
    write_errors: Mutex<HashMap<Slot, String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Which origin of each plugin may use what the plugin saved, read on first
/// use. It is a small file, so asking does not wait for the system's store.
fn access() -> &'static Arc<Mutex<Access>> {
    static ACCESS: OnceLock<Arc<Mutex<Access>>> = OnceLock::new();
    ACCESS.get_or_init(|| {
        let file = crate::store::data_dir().map(|d| d.join(ACCESS_FILE));
        Arc::new(Mutex::new(Access::open(file, linked_plugins)))
    })
}

/// What the button that calls [`allow`] says.
pub const ALLOW: &str = "Allow Saved Settings";
/// What it does, in full.
pub const ALLOW_WHY: &str = "This copy gets the settings of all the plugin's keys, including any \
     logins saved in them. Passwords and the plugin's own settings are not shared: you enter \
     those again. Nothing is deleted.";

/// Why a copy of a plugin gets nothing the plugin saved; `None` when it does
/// (or will, as the first to ask).
pub fn withheld(owner: Owner<'_>) -> Option<String> {
    lock(access()).scope(owner, false).err()
}

/// Whose settings a copy waits for, when [`allow`] would give them to it;
/// `None` when it has them, or when allowing cannot help.
pub fn other_copy(owner: Owner<'_>) -> Option<String> {
    lock(access()).other_copy(owner)
}

/// Whether a copy of a plugin may have the plugin's settings and change
/// them; the first to ask may.
pub fn may_use(owner: Owner<'_>) -> bool {
    global_scope(owner).is_ok()
}

/// The scope a copy's global settings are kept under (`None`: the name from
/// before origins), or why it may not have any.
pub fn global_scope(owner: Owner<'_>) -> Result<Option<String>, String> {
    if !valid_uuid(owner.plugin) {
        return Err("not a known plugin".into());
    }
    lock(access()).scope(owner, true)
}

/// Lets the copy `owner` use the settings of the plugin's keys, and secrets
/// and global settings of its own, from now on; the other origin's stay
/// kept but out of its reach.
pub fn allow(owner: Owner<'_>) -> Result<(), String> {
    if !valid_uuid(owner.plugin) {
        return Err("not a known plugin".into());
    }
    lock(access()).allow(owner)
}

/// The scope the copy from `origin` saved under, to delete that. Unlike
/// [`global_scope`] this neither asks for nor needs the right to use it.
pub fn kept_under(plugin: &str, origin: &Origin) -> Result<Option<String>, String> {
    if !valid_uuid(plugin) {
        return Err("not a known plugin".into());
    }
    lock(access()).kept_under(plugin, origin)
}

/// Whether [`forget`] could delete the copy's secrets now, such as from a
/// keyring that may be locked. Waits for the store.
pub fn check_forget(plugin: &str, origin: &Origin) -> Result<(), String> {
    vault().kept(plugin, origin).map(drop)
}

/// Whether the copy of a plugin from `origin` saved any secret. Asks the
/// store on the secrets thread and calls `done` once the answer is there. No
/// answer, and an error, mean that nobody knows.
pub fn has_any(
    plugin: &str,
    origin: &Origin,
    done: impl FnOnce() + Send + 'static,
) -> std::sync::mpsc::Receiver<Result<bool, String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let (plugin, origin) = (plugin.to_owned(), origin.clone());
    // When it cannot run, `tx` is gone, which the receiver sees.
    let _ = run_later(Box::new(move || {
        let kept = vault().kept(&plugin, &origin);
        let _ = tx.send(kept.map(|names| !names.is_empty()));
        done();
    }));
    rx
}

/// Deletes every secret the copy of a plugin from `origin` saved, and none
/// of another origin's. Waits for the store, and for what is still being
/// written to it.
pub fn forget(plugin: &str, origin: &Origin) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let (plugin, origin) = (plugin.to_owned(), origin.clone());
    run_later(Box::new(move || {
        let _ = tx.send(vault().forget(&plugin, &origin));
    }))?;
    rx.recv()
        .unwrap_or_else(|_| Err("the secret store thread stopped".into()))
}

static VAULT: OnceLock<Vault> = OnceLock::new();

/// The vault, set up on first use. That first use may wait for the
/// system's store to answer (a few seconds at most), so the app starts it
/// on a thread of its own early ([`init`]).
pub fn vault() -> &'static Vault {
    VAULT.get_or_init(Vault::open)
}

/// The vault if it is set up; `None` while the system's store is still
/// being probed. The editor uses this so it never waits for the probe.
pub fn ready() -> Option<&'static Vault> {
    VAULT.get()
}

/// A read or write for the secrets thread.
type Job = Box<dyn FnOnce() + Send>;

/// Runs jobs one after another on the secrets thread.
fn run_later(job: Job) -> Result<(), String> {
    static JOBS: OnceLock<Option<SyncSender<Job>>> = OnceLock::new();
    let jobs = JOBS.get_or_init(|| {
        let (tx, rx) = sync_channel::<Job>(MAX_JOBS);
        std::thread::Builder::new()
            .name("deckly-secret-jobs".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job();
                }
            })
            .ok()
            .map(|_| tx)
    });
    let jobs = jobs
        .as_ref()
        .ok_or("The secret store thread did not start.")?;
    jobs.try_send(job)
        .map_err(|_| "The secret store is busy. Try again.".to_owned())
}

/// Sets the vault up off the UI thread.
pub fn init() {
    let _ = std::thread::Builder::new()
        .name("deckly-secrets".into())
        .spawn(|| {
            vault();
        });
}

fn fallback_file() -> Option<PathBuf> {
    crate::store::data_dir().map(|d| d.join(FILE))
}

impl Vault {
    fn open() -> Self {
        let Some(file) = fallback_file() else {
            // No data folder: nothing can be kept but by the system.
            return Self::with(Backend::System, None, access().clone());
        };
        let access = access().clone();
        // Tests never touch the user's keyring.
        if cfg!(test) {
            return Self::with(Backend::File(file), Some("tests".into()), access);
        }
        if std::env::var_os("DECKLY_SECRET_STORE").is_some_and(|v| v == "file") {
            let why = "DECKLY_SECRET_STORE is set to file".to_owned();
            return Self::with(Backend::File(file), Some(why), access);
        }
        match system::probe() {
            Ok(()) => match migrate(&file) {
                Ok(()) => Self::with(Backend::System, None, access),
                Err(e) => {
                    let why = format!("the secrets in {} could not be moved: {e}", file.display());
                    Self::with(Backend::File(file), Some(why), access)
                }
            },
            Err(e) => Self::with(Backend::File(file), Some(e), access),
        }
    }

    fn with(backend: Backend, fallback: Option<String>, access: Arc<Mutex<Access>>) -> Self {
        Self {
            backend,
            io: Mutex::new(()),
            fallback,
            access,
            cache: Mutex::new(HashMap::new()),
            failed: Mutex::new(HashMap::new()),
            busy: Mutex::new(HashMap::new()),
            write_errors: Mutex::new(HashMap::new()),
        }
    }

    /// A vault that keeps its secrets in `file`, for tests, and which
    /// origin may use them next to it; `linked` stands for the plugins
    /// linked when there is no access file yet.
    #[cfg(test)]
    pub fn in_file(file: PathBuf) -> Self {
        Self::in_file_linked(file, &[])
    }

    #[cfg(test)]
    fn in_file_linked(file: PathBuf, linked: &[&str]) -> Self {
        let linked = linked.iter().map(|s| s.to_string()).collect();
        let access = Access::open(Some(file.with_file_name(ACCESS_FILE)), || linked);
        let access = Arc::new(Mutex::new(access));
        Self::with(Backend::File(file), Some("tests".into()), access)
    }

    /// Why secrets are kept in Deckly's own file rather than the system's
    /// store; `None` when the system's store is used.
    pub fn fallback(&self) -> Option<&str> {
        self.fallback.as_deref()
    }

    #[cfg(test)]
    fn withheld(&self, owner: Owner<'_>) -> Option<String> {
        lock(&self.access).scope(owner, false).err()
    }

    #[cfg(test)]
    fn allow(&self, owner: Owner<'_>) -> Result<(), String> {
        lock(&self.access).allow(owner)
    }

    /// Where an owner's secret is stored, or why the owner may not have it.
    fn slot(&self, owner: Owner<'_>, id: &str) -> Result<Slot, String> {
        if !valid_uuid(owner.plugin) || !valid_id(id) {
            return Err("not a secret of a known plugin".into());
        }
        let name = match lock(&self.access).scope(owner, true)? {
            Some(scope) => format!("{scope}/{id}"),
            None => id.to_owned(),
        };
        Ok((owner.plugin.to_owned(), name))
    }

    /// A secret's value; `Ok(None)` when there is none.
    pub fn get(&self, owner: Owner<'_>, id: &str) -> Result<Option<String>, String> {
        let slot = self.slot(owner, id)?;
        self.read_slot(slot)
    }

    fn read_slot(&self, slot: Slot) -> Result<Option<String>, String> {
        if let Some(v) = lock(&self.cache).get(&slot) {
            return Ok(v.clone());
        }
        if let Some((at, why)) = lock(&self.failed).get(&slot)
            && at.elapsed() < RETRY_AFTER
        {
            return Err(why.clone());
        }
        let (plugin, id) = (&slot.0, &slot.1);
        let name = Name { plugin, id };
        let read = {
            let _io = lock(&self.io);
            match &self.backend {
                Backend::System => system::read(name),
                Backend::File(file) => read_file(file).map(|all| file_value(&all, plugin, id)),
            }
        };
        match read {
            Ok(v) => {
                lock(&self.failed).remove(&slot);
                // A value set while this read waited is newer than the read.
                let v = lock(&self.cache).entry(slot).or_insert(v).clone();
                Ok(v)
            }
            Err(e) => {
                lock(&self.failed).insert(slot, (Instant::now(), e.clone()));
                Err(e)
            }
        }
    }

    /// Stores a value; an empty one removes the secret.
    pub fn set(&self, owner: Owner<'_>, id: &str, value: &str) -> Result<(), String> {
        if value.len() > MAX_SECRET_BYTES {
            return Err(format!("Use at most {MAX_SECRET_BYTES} bytes."));
        }
        let slot = self.slot(owner, id)?;
        self.write(&slot, value)?;
        lock(&self.failed).remove(&slot);
        lock(&self.cache).insert(slot, (!value.is_empty()).then(|| value.to_owned()));
        Ok(())
    }

    /// Writes to the store itself, without touching the cache.
    fn write(&self, slot: &Slot, value: &str) -> Result<(), String> {
        let (plugin, id) = (&slot.0, &slot.1);
        let name = Name { plugin, id };
        let _io = lock(&self.io);
        match (&self.backend, value.is_empty()) {
            (Backend::System, false) => system::write(name, value),
            (Backend::System, true) => system::delete(name),
            (Backend::File(file), _) => update_file(file, plugin, id, value),
        }
    }

    /// The names the store has for what the copy from `origin` saved.
    fn kept(&self, plugin: &str, origin: &Origin) -> Result<Vec<Slot>, String> {
        if !valid_uuid(plugin) {
            return Err("not a known plugin".into());
        }
        let scope = lock(&self.access).kept_under(plugin, origin)?;
        let names = {
            let _io = lock(&self.io);
            match &self.backend {
                Backend::System => system::list(plugin)?,
                Backend::File(file) => {
                    let all = read_file(file)?;
                    let own = all.get(plugin).and_then(Value::as_object);
                    own.map(|o| o.keys().cloned().collect()).unwrap_or_default()
                }
            }
        };
        let of = |name: &str| name.split_once('/').map(|(scope, _)| scope.to_owned());
        Ok(names
            .into_iter()
            .filter(|name| of(name) == scope)
            .map(|name| (plugin.to_owned(), name))
            .collect())
    }

    /// Deletes what the copy from `origin` saved. Goes on after a failure
    /// and then reports it.
    fn forget(&self, plugin: &str, origin: &Origin) -> Result<(), String> {
        let mut result = Ok(());
        for slot in self.kept(plugin, origin)? {
            match self.write(&slot, "") {
                Ok(()) => {
                    lock(&self.cache).insert(slot, None);
                }
                Err(e) => result = Err(e),
            }
        }
        result
    }

    /// A secret from the cache, never waiting: one not read yet is read on
    /// the secrets thread and is `Loading` until then.
    pub fn peek(&'static self, owner: Owner<'_>, id: &str) -> Peek {
        let slot = match self.slot(owner, id) {
            Ok(slot) => slot,
            Err(why) => return Peek::Withheld(why),
        };
        if let Some(v) = lock(&self.cache).get(&slot) {
            return Peek::Ready(v.clone());
        }
        if let Some((at, why)) = lock(&self.failed).get(&slot)
            && at.elapsed() < RETRY_AFTER
        {
            return Peek::Failed(why.clone());
        }
        if lock(&self.busy).contains_key(&slot) {
            return Peek::Loading;
        }
        let job_slot = slot.clone();
        self.start(slot.clone());
        let read = run_later(Box::new(move || {
            let _ = self.read_slot(job_slot.clone());
            self.finish(&job_slot);
        }));
        match read {
            Ok(()) => Peek::Loading,
            Err(why) => {
                self.finish(&slot);
                Peek::Failed(why)
            }
        }
    }

    /// Stores a value without waiting: the cache has it at once, so the
    /// plugin and the form see it, and the store gets it on the secrets
    /// thread. An empty value removes the secret.
    pub fn set_later(&'static self, owner: Owner<'_>, id: &str, value: &str) -> Result<(), String> {
        if value.len() > MAX_SECRET_BYTES {
            return Err(format!("Use at most {MAX_SECRET_BYTES} bytes."));
        }
        let slot = self.slot(owner, id)?;
        let stored = (!value.is_empty()).then(|| value.to_owned());
        // Into the cache before the job can run, so a failed write finds it.
        let previous = lock(&self.cache).insert(slot.clone(), stored.clone());
        self.start(slot.clone());
        let job_slot = slot.clone();
        let job_value = stored.clone();
        let queued = run_later(Box::new(move || {
            let written = self.write(&job_slot, job_value.as_deref().unwrap_or_default());
            match written {
                Ok(()) => {
                    lock(&self.write_errors).remove(&job_slot);
                }
                Err(e) => {
                    // Only this write's value leaves the cache; a later one
                    // stays until its own write ends.
                    let mut cache = lock(&self.cache);
                    if cache.get(&job_slot) == Some(&job_value) {
                        cache.remove(&job_slot);
                    }
                    drop(cache);
                    lock(&self.write_errors).insert(job_slot.clone(), e);
                }
            }
            self.finish(&job_slot);
        }));
        if let Err(why) = queued {
            self.finish(&slot);
            let mut cache = lock(&self.cache);
            match previous {
                Some(v) => cache.insert(slot, v),
                None => cache.remove(&slot),
            };
            return Err(why);
        }
        lock(&self.failed).remove(&slot);
        Ok(())
    }

    /// Why the last write of a secret failed, once.
    pub fn take_write_error(&self, owner: Owner<'_>, id: &str) -> Option<String> {
        let slot = self.slot(owner, id).ok()?;
        lock(&self.write_errors).remove(&slot)
    }

    /// Whether a read or write is still running on the secrets thread.
    pub fn busy(&self) -> bool {
        !lock(&self.busy).is_empty()
    }

    fn start(&self, slot: Slot) {
        *lock(&self.busy).entry(slot).or_default() += 1;
    }

    fn finish(&self, slot: &Slot) {
        let mut busy = lock(&self.busy);
        if let Some(n) = busy.get_mut(slot) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                busy.remove(slot);
            }
        }
    }
}

/// The fallback file: `{"plugin id": {"secret id": "value"}}`.
fn read_file(file: &Path) -> Result<Map<String, Value>, String> {
    let Some(text) = read_bounded(file, MAX_FILE_BYTES)? else {
        return Ok(Map::new());
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(all)) => Ok(all),
        _ => Err(format!("{} is not valid", file.display())),
    }
}

/// A text file of at most `max` bytes; `None` when there is none.
fn read_bounded(file: &Path, max: u64) -> Result<Option<String>, String> {
    let len = match std::fs::metadata(file) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
    };
    if len > max {
        return Err(format!("{} is too large", file.display()));
    }
    // The file may grow after the size check.
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(file)
        .and_then(|f| f.take(max + 1).read_to_string(&mut text))
        .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    if text.len() as u64 > max {
        return Err(format!("{} is too large", file.display()));
    }
    Ok(Some(text))
}

fn file_value(all: &Map<String, Value>, plugin: &str, id: &str) -> Option<String> {
    all.get(plugin)?.get(id)?.as_str().map(str::to_owned)
}

fn update_file(file: &Path, plugin: &str, id: &str, value: &str) -> Result<(), String> {
    let mut all = read_file(file)?;
    let entry = all
        .entry(plugin.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    if let Some(secrets) = entry.as_object_mut() {
        if value.is_empty() {
            secrets.remove(id);
        } else {
            secrets.insert(id.to_owned(), Value::String(value.to_owned()));
        }
    }
    all.retain(|_, v| v.as_object().is_some_and(|o| !o.is_empty()));
    write_private(file, &Value::Object(all).to_string())
}

/// Writes a file only the user can read, through a temporary file so a
/// crash leaves the old one whole.
fn write_private(file: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    let fail = |e: std::io::Error| format!("cannot write {}: {e}", file.display());
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let dir = file.parent().ok_or("the secret file has no folder")?;
    // An unpredictable name, opened exclusively, 0600 on Unix; on Windows
    // the data folder is inside the user's own profile, which other users
    // cannot read. Persisting replaces the old file in one step.
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(fail)?;
    tmp.write_all(text.as_bytes())
        .and_then(|()| tmp.as_file().sync_all())
        .map_err(fail)?;
    tmp.persist(file).map_err(|e| fail(e.error))?;
    Ok(())
}

/// Moves the fallback file's secrets into the system's store and removes
/// the file. Leaves the file alone if any secret cannot be moved.
fn migrate(file: &Path) -> Result<(), String> {
    if !file.exists() {
        return Ok(());
    }
    let all = read_file(file)?;
    // Nothing moves unless every entry is one Deckly could have written.
    for (plugin, values) in &all {
        let values = values
            .as_object()
            .filter(|_| valid_uuid(plugin))
            .ok_or("it holds an entry Deckly did not write")?;
        for (id, value) in values {
            if !valid_stored(id) || value.as_str().is_none_or(|v| v.len() > MAX_SECRET_BYTES) {
                return Err("it holds an entry Deckly did not write".into());
            }
        }
    }
    for (plugin, secrets) in &all {
        let Some(secrets) = secrets.as_object() else {
            continue;
        };
        for (id, value) in secrets {
            if let Some(value) = value.as_str().filter(|v| !v.is_empty()) {
                system::write(Name { plugin, id }, value)?;
            }
        }
    }
    std::fs::remove_file(file).map_err(|e| format!("cannot remove {}: {e}", file.display()))
}

/// Settings on their way to a Deckly plugin: with the secrets in them put
/// back, or none at all for a copy that may not use what the plugin saved.
pub fn send(vault: &Vault, owner: Owner<'_>, settings: &mut Value) {
    let allowed = lock(&vault.access).scope(owner, true).is_ok();
    if allowed {
        reveal(vault, owner, settings);
    } else {
        *settings = json!({});
    }
}

/// Puts secret values in place of the references in a Deckly plugin's
/// settings, on their way to the plugin. A secret that cannot be read
/// reaches the plugin as an empty string.
/// A copy whose origin may not use the plugin's secrets gets empty strings.
fn reveal(vault: &Vault, owner: Owner<'_>, settings: &mut Value) {
    let Some(map) = settings.as_object_mut() else {
        return;
    };
    for value in map.values_mut() {
        if let Some(id) = reference_id(value) {
            let secret = vault.get(owner, id).ok().flatten().unwrap_or_default();
            *value = Value::String(secret);
        }
    }
}

/// Takes the values of the form's secret fields out of settings a plugin
/// sent (`new`), stores them, and leaves references in their place. `old`
/// is what Deckly held before, so a key keeps its reference. A value equal
/// to the stored one, or one sent while the store could not be read, does
/// not overwrite the store, and neither does one from a copy that may not
/// use the plugin's secrets. `make_id` names a secret that has no reference
/// yet.
pub fn keep(
    vault: &Vault,
    owner: Owner<'_>,
    form: &Form,
    old: &Value,
    new: &mut Value,
    make_id: &dyn Fn(&str) -> String,
) -> Result<(), String> {
    let Some(map) = new.as_object_mut() else {
        return Ok(());
    };
    let mut result = Ok(());
    for key in form.secrets() {
        let id = old.get(key).and_then(reference_id).map(str::to_owned);
        match map.get(key) {
            Some(Value::String(text)) => {
                let text = text.clone();
                let id = match id {
                    Some(id) => id,
                    None if text.is_empty() => {
                        map.remove(key);
                        continue;
                    }
                    None => make_id(key),
                };
                match vault.get(owner, &id) {
                    Ok(stored) if stored.as_deref().unwrap_or_default() == text => {}
                    Ok(_) => {
                        if let Err(e) = vault.set(owner, &id, &text) {
                            result = Err(e);
                        }
                    }
                    // What the plugin holds may be the empty stand-in, and
                    // a copy that may not have the secret may not set it.
                    Err(_) => {}
                }
                map.insert(key.to_owned(), reference(&id));
            }
            // A reference stays as long as it is the key's own.
            Some(v) if reference_id(v).is_some() && reference_id(v) == id.as_deref() => {}
            _ => match id {
                Some(id) => {
                    map.insert(key.to_owned(), reference(&id));
                }
                None => {
                    map.remove(key);
                }
            },
        }
    }
    result
}

/// Stores a secret the user typed into a form and puts its reference into
/// the settings. An empty value removes the secret but keeps the reference.
pub fn store_typed(
    vault: &'static Vault,
    owner: Owner<'_>,
    settings: &mut Value,
    key: &str,
    value: &str,
    make_id: &dyn Fn(&str) -> String,
) -> Result<(), String> {
    let id = settings
        .get(key)
        .and_then(reference_id)
        .map_or_else(|| make_id(key), str::to_owned);
    vault.set_later(owner, &id, value)?;
    if !settings.is_object() {
        *settings = Value::Object(Map::new());
    }
    if let Some(map) = settings.as_object_mut() {
        map.insert(key.to_owned(), reference(&id));
    }
    Ok(())
}

/// The value of a secret field as the form shows it, without waiting;
/// `Loading` while the vault itself is being set up.
pub fn typed(vault: Option<&'static Vault>, owner: Owner<'_>, settings: &Value, key: &str) -> Peek {
    match (settings.get(key).and_then(reference_id), vault) {
        (None, _) => Peek::Ready(None),
        (Some(_), None) => Peek::Loading,
        (Some(id), Some(vault)) => vault.peek(owner, id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLUGIN: &str = "com.example.obs";
    static MANUAL: Origin = Origin::Manual;
    static DEV: Origin = Origin::Development;
    /// The copy installed by hand, which owns the names from before.
    const OWNER: Owner<'static> = Owner {
        plugin: PLUGIN,
        origin: Some(&MANUAL),
    };

    fn form() -> Form {
        serde_json::from_value(json!({"fields": [
            {"kind": "text", "key": "address"},
            {"kind": "secret", "key": "password"}
        ]}))
        .unwrap()
    }

    /// Leaked, as the app's vault lives for the whole run.
    fn temp_vault(name: &str) -> (&'static Vault, PathBuf) {
        let dir = crate::store::data_dir()
            .unwrap()
            .join(format!("secrets-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join(FILE);
        (Box::leak(Box::new(Vault::in_file(file.clone()))), file)
    }

    #[test]
    fn the_global_vault_in_tests_never_uses_the_system_store() {
        let v = vault();
        assert_eq!(v.fallback(), Some("tests"));
        assert!(
            matches!(&v.backend, Backend::File(f) if f.starts_with(crate::store::data_dir().unwrap()))
        );
    }

    #[test]
    fn the_fallback_file_keeps_secrets_for_the_user_only() {
        let (vault, file) = temp_vault("file");
        assert_eq!(vault.get(OWNER, "a").unwrap(), None);
        vault.set(OWNER, "a", "hunter2").unwrap();
        vault.set(OWNER, "b", "other").unwrap();
        // A fresh vault reads the same file.
        let again = Vault::in_file(file.clone());
        assert_eq!(again.get(OWNER, "a").unwrap().as_deref(), Some("hunter2"));
        again.set(OWNER, "a", "").unwrap();
        assert_eq!(Vault::in_file(file.clone()).get(OWNER, "a").unwrap(), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Bad names and huge values are refused.
        assert!(
            vault
                .set(Owner::new("../x", Some(&MANUAL)), "a", "v")
                .is_err()
        );
        assert!(vault.set(OWNER, "../a", "v").is_err());
        assert!(
            vault
                .set(OWNER, "a", &"x".repeat(MAX_SECRET_BYTES + 1))
                .is_err()
        );
        // A broken file is an error, not a crash, and is not overwritten.
        std::fs::write(&file, "not json").unwrap();
        let broken = Vault::in_file(file.clone());
        assert!(broken.get(OWNER, "z").is_err());
        assert!(broken.set(OWNER, "z", "v").is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "not json");
    }

    #[test]
    fn forgetting_deletes_what_one_origin_saved_and_nothing_else() {
        let (vault, file) = temp_vault("forget");
        let acme = Origin::marketplace("acme").unwrap();
        let other = Origin::marketplace("acme.other").unwrap();
        let owner = |origin| Owner::new(PLUGIN, Some(origin));
        for origin in [&acme, &other, &MANUAL] {
            vault.allow(owner(origin)).unwrap();
            vault.set(owner(origin), "global.token", "x").unwrap();
            vault.set(owner(origin), "a-key", "y").unwrap();
        }
        let elsewhere = Owner::new("com.example.other", Some(&acme));
        vault.set(elsewhere, "a-key", "z").unwrap();

        // Not the origin that may use them now, and still deleted.
        vault.forget(PLUGIN, &acme).unwrap();
        assert!(vault.kept(PLUGIN, &acme).unwrap().is_empty());
        assert_eq!(vault.kept(PLUGIN, &other).unwrap().len(), 2);
        assert_eq!(
            vault.get(owner(&MANUAL), "a-key").unwrap().as_deref(),
            Some("y")
        );
        // The names without a scope are the hand-installed copy's.
        vault.forget(PLUGIN, &MANUAL).unwrap();
        assert_eq!(vault.get(owner(&MANUAL), "a-key").unwrap(), None);
        assert_eq!(vault.kept(PLUGIN, &other).unwrap().len(), 2);
        assert_eq!(vault.get(elsewhere, "a-key").unwrap().as_deref(), Some("z"));
        let again = Vault::in_file(file.clone());
        assert!(again.kept(PLUGIN, &acme).unwrap().is_empty());
        assert!(again.kept("../x", &acme).is_err());
        std::fs::write(&file, "not json").unwrap();
        assert!(Vault::in_file(file).forget(PLUGIN, &other).is_err());
    }

    #[test]
    fn references_hide_values_from_settings() {
        let (vault, _) = temp_vault("refs");
        let ids = |_: &str| "id-1".to_owned();
        let mut settings = json!({"address": "localhost"});
        store_typed(vault, OWNER, &mut settings, "password", "pw", &ids).unwrap();
        assert_eq!(
            settings,
            json!({"address": "localhost", "password": {MARK: "id-1"}})
        );
        assert!(!settings.to_string().contains("pw\""));
        assert_eq!(
            typed(Some(vault), OWNER, &settings, "password"),
            Peek::Ready(Some("pw".into()))
        );
        // The plugin sees the value...
        let mut shown = settings.clone();
        reveal(vault, OWNER, &mut shown);
        assert_eq!(shown, json!({"address": "localhost", "password": "pw"}));
        // ...and only the plugin it belongs to.
        let mut other = settings.clone();
        reveal(
            vault,
            Owner::new("com.example.other", Some(&MANUAL)),
            &mut other,
        );
        assert_eq!(other["password"], "");
        // What the plugin sends back loses the value again.
        let mut back = json!({"address": "remote", "password": "pw"});
        keep(vault, OWNER, &form(), &settings, &mut back, &ids).unwrap();
        assert_eq!(
            back,
            json!({"address": "remote", "password": {MARK: "id-1"}})
        );
        // A new value from the plugin is stored under the same reference.
        let mut changed = json!({"password": "new"});
        keep(vault, OWNER, &form(), &settings, &mut changed, &ids).unwrap();
        assert_eq!(changed["password"], json!({MARK: "id-1"}));
        assert_eq!(vault.get(OWNER, "id-1").unwrap().as_deref(), Some("new"));
        // Settings that leave the secret out keep the reference.
        let mut without = json!({"address": "x"});
        keep(vault, OWNER, &form(), &settings, &mut without, &ids).unwrap();
        assert_eq!(without["password"], json!({MARK: "id-1"}));
        // A secret first set by the plugin gets a reference of its own.
        let fresh = |_: &str| "id-2".to_owned();
        let mut first = json!({"password": "from plugin"});
        keep(vault, OWNER, &form(), &json!({}), &mut first, &fresh).unwrap();
        assert_eq!(first["password"], json!({MARK: "id-2"}));
        // Something that is not text never lands in the settings.
        let mut odd = json!({"password": 12});
        keep(vault, OWNER, &form(), &json!({}), &mut odd, &fresh).unwrap();
        assert_eq!(odd, json!({}));
    }

    #[test]
    fn a_store_that_cannot_be_read_is_not_overwritten_by_the_stand_in() {
        let (vault, file) = temp_vault("unreadable");
        vault.set(OWNER, "id-1", "real").unwrap();
        std::fs::write(&file, "broken").unwrap();
        let broken = Vault::in_file(file.clone());
        let settings = json!({"password": {MARK: "id-1"}});
        let mut shown = settings.clone();
        reveal(&broken, OWNER, &mut shown);
        assert_eq!(shown["password"], "");
        // The plugin echoes the empty stand-in back.
        let mut echoed = shown.clone();
        keep(&broken, OWNER, &form(), &settings, &mut echoed, &|_| {
            "x".into()
        })
        .unwrap();
        assert_eq!(echoed, settings);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "broken");
    }

    /// Waits for the secrets thread to finish this vault's jobs.
    fn settle(vault: &Vault) {
        let start = Instant::now();
        while vault.busy() {
            assert!(start.elapsed() < Duration::from_secs(10), "jobs hang");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_editor_reads_without_waiting() {
        let (vault, file) = temp_vault("peek");
        vault.set(OWNER, "a", "hunter2").unwrap();
        // A fresh vault has nothing cached: the first look starts a read.
        let fresh: &'static Vault = Box::leak(Box::new(Vault::in_file(file)));
        assert_eq!(fresh.peek(OWNER, "a"), Peek::Loading);
        settle(fresh);
        assert_eq!(fresh.peek(OWNER, "a"), Peek::Ready(Some("hunter2".into())));
        assert_eq!(fresh.peek(OWNER, "none"), Peek::Loading);
        settle(fresh);
        assert_eq!(fresh.peek(OWNER, "none"), Peek::Ready(None));
        // No vault yet: loading, not a wait.
        let settings = json!({"password": {MARK: "a"}});
        assert_eq!(typed(None, OWNER, &settings, "password"), Peek::Loading);
        assert_eq!(
            typed(None, OWNER, &json!({}), "password"),
            Peek::Ready(None)
        );
    }

    #[test]
    fn a_secret_set_later_is_seen_at_once_and_stored_after() {
        let (vault, file) = temp_vault("later");
        vault.set_later(OWNER, "a", "new").unwrap();
        // The plugin's settings filter sees the new value right away.
        assert_eq!(vault.get(OWNER, "a").unwrap().as_deref(), Some("new"));
        assert_eq!(vault.peek(OWNER, "a"), Peek::Ready(Some("new".into())));
        settle(vault);
        let again = Vault::in_file(file);
        assert_eq!(again.get(OWNER, "a").unwrap().as_deref(), Some("new"));
        assert_eq!(vault.take_write_error(OWNER, "a"), None);
        // Bad names and huge values are refused before anything is queued.
        assert!(
            vault
                .set_later(Owner::new("../x", Some(&MANUAL)), "a", "v")
                .is_err()
        );
        assert!(
            vault
                .set_later(OWNER, "a", &"x".repeat(MAX_SECRET_BYTES + 1))
                .is_err()
        );
    }

    #[test]
    fn a_failed_write_takes_its_value_back_and_says_why() {
        let (vault, file) = temp_vault("failed-write");
        vault.set(OWNER, "a", "old").unwrap();
        std::fs::write(&file, "broken").unwrap();
        vault.set_later(OWNER, "a", "new").unwrap();
        settle(vault);
        assert!(vault.take_write_error(OWNER, "a").is_some());
        // Shown once, then gone.
        assert_eq!(vault.take_write_error(OWNER, "a"), None);
        // The value that was not stored is not shown or sent as if it were.
        assert_ne!(vault.peek(OWNER, "a"), Peek::Ready(Some("new".into())));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "broken");
    }

    #[test]
    fn the_fallback_file_is_bounded_and_moves_only_when_every_entry_is_deckly_s() {
        let (_, file) = temp_vault("bounds");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let big = format!(
            "{{\"{PLUGIN}\": {{\"a\": \"{}\"}}}}",
            "x".repeat(MAX_FILE_BYTES as usize)
        );
        std::fs::write(&file, big).unwrap();
        assert!(read_file(&file).is_err());
        // Checked before anything is written to the system's store.
        for bad in [
            json!({"../evil": {"a": "v"}}),
            json!({PLUGIN: {"../a": "v"}}),
            json!({PLUGIN: {"a": 5}}),
            json!({PLUGIN: "v"}),
        ] {
            std::fs::write(&file, bad.to_string()).unwrap();
            assert!(migrate(&file).is_err(), "{bad}");
            assert!(file.exists());
        }
    }

    #[test]
    fn another_origin_gets_none_of_the_secrets_until_allowed_and_then_only_its_own() {
        let (vault, file) = temp_vault("origins");
        let acme = Origin::marketplace("acme").unwrap();
        let new = Owner::new(PLUGIN, Some(&acme));
        let settings = json!({"password": {MARK: "id-1"}});
        // The copy installed by hand stores a password.
        vault.set(OWNER, "id-1", "hunter2").unwrap();
        // A Marketplace copy with the same id gets none of it...
        assert!(vault.withheld(new).is_some());
        let whose = lock(&vault.access).other_copy(new).unwrap();
        assert!(whose.contains("acme"), "{whose}");
        let mut shown = settings.clone();
        reveal(vault, new, &mut shown);
        assert_eq!(shown["password"], "");
        assert!(matches!(vault.peek(new, "id-1"), Peek::Withheld(_)));
        assert!(vault.get(new, "id-1").is_err());
        // ...and stores nothing, neither through the form nor by itself.
        assert!(vault.set_later(new, "id-1", "x").is_err());
        assert!(vault.set(new, "id-1", "x").is_err());
        let mut sent = json!({"password": "from the new copy"});
        keep(vault, new, &form(), &settings, &mut sent, &|_| "x".into()).unwrap();
        assert_eq!(sent, settings);
        assert_eq!(
            vault.get(OWNER, "id-1").unwrap().as_deref(),
            Some("hunter2")
        );

        // Allowed, it starts with no secrets of its own.
        vault.allow(new).unwrap();
        assert_eq!(vault.withheld(new), None);
        assert_eq!(lock(&vault.access).other_copy(new), None);
        assert_eq!(vault.get(new, "id-1").unwrap(), None);
        let mut shown = settings.clone();
        reveal(vault, new, &mut shown);
        assert_eq!(shown["password"], "");
        vault.set(new, "id-1", "fresh").unwrap();
        // The first copy's value is kept, out of reach of both.
        assert!(vault.get(OWNER, "id-1").is_err());
        let all = read_file(&file).unwrap();
        assert_eq!(all[PLUGIN]["id-1"], "hunter2");
        assert_eq!(all[PLUGIN]["marketplace.acme/id-1"], "fresh");

        // Remembered after a restart; going back asks again, and then the
        // first copy finds its own value.
        let again = Vault::in_file(file.clone());
        assert!(again.withheld(OWNER).is_some());
        assert_eq!(again.get(new, "id-1").unwrap().as_deref(), Some("fresh"));
        again.allow(OWNER).unwrap();
        assert_eq!(
            again.get(OWNER, "id-1").unwrap().as_deref(),
            Some("hunter2")
        );
        assert!(again.get(new, "id-1").is_err());
    }

    /// Regression: only declared secrets were withheld, while a token in a
    /// key's plain settings went to a copy from anywhere.
    #[test]
    fn a_copy_from_elsewhere_gets_no_settings_until_allowed() {
        let (vault, _) = temp_vault("settings");
        vault.set(OWNER, "id-1", "hunter2").unwrap();
        let acme = Origin::marketplace("acme").unwrap();
        let new = Owner::new(PLUGIN, Some(&acme));
        let settings = json!({"token": "t", "password": {MARK: "id-1"}});
        let sent = |owner| {
            let mut sent = settings.clone();
            send(vault, owner, &mut sent);
            sent
        };
        assert_eq!(sent(OWNER), json!({"token": "t", "password": "hunter2"}));
        assert_eq!(sent(new), json!({}));
        vault.allow(new).unwrap();
        // The key's settings are passed on, the secret is not.
        assert_eq!(sent(new), json!({"token": "t", "password": ""}));
        assert_eq!(sent(OWNER), json!({}));
    }

    /// Regression: a changed copy the user kept counted as the copy
    /// installed by hand, and got its secrets.
    #[test]
    fn each_changed_copy_the_user_keeps_asks_again() {
        let (vault, _) = temp_vault("kept");
        vault.set(OWNER, "a", "hunter2").unwrap();
        let kept = |c: &str| Origin::from_key(&format!("kept:{}", c.repeat(32))).unwrap();
        let (one, two) = (kept("1"), kept("2"));
        let (one, two) = (
            Owner::new(PLUGIN, Some(&one)),
            Owner::new(PLUGIN, Some(&two)),
        );
        assert!(vault.withheld(one).is_some());
        assert!(vault.get(one, "a").is_err());
        // Even when no copy has asked yet: the keys may hold settings.
        let unasked = Owner::new("com.example.unasked", one.origin);
        assert!(vault.withheld(unasked).is_some());
        let mut settings = json!({"token": "t"});
        send(vault, unasked, &mut settings);
        assert_eq!(settings, json!({}));
        vault.allow(one).unwrap();
        assert_eq!(vault.get(one, "a").unwrap(), None);
        assert!(vault.withheld(two).unwrap().contains("earlier"));
        // The proper copy installed again is asked about once, and has its
        // secrets back.
        vault.allow(OWNER).unwrap();
        assert_eq!(vault.get(OWNER, "a").unwrap().as_deref(), Some("hunter2"));
    }

    /// Regression: the first origin to ask was allowed without a word even
    /// when an earlier copy, now gone, had left settings.
    #[test]
    fn settings_from_before_origins_are_not_given_up_silently() {
        let (vault, file) = temp_vault("older");
        let plugin = "com.example.older-settings";
        let older = crate::store::config_dir()
            .unwrap()
            .join(format!("plugin-data/{plugin}.json"));
        std::fs::create_dir_all(older.parent().unwrap()).unwrap();
        std::fs::write(&older, r#"{"token":"t"}"#).unwrap();
        let acme = Origin::marketplace("acme").unwrap();
        let new = Owner::new(plugin, Some(&acme));
        assert!(vault.withheld(new).is_some());
        assert!(vault.get(new, "a").is_err());
        vault.allow(new).unwrap();
        assert_eq!(vault.withheld(new), None);
        // The copy installed by hand owns them, and is not asked about.
        let fresh = Vault::in_file(file.with_file_name("other/secrets.json"));
        let by_hand = Owner::new(plugin, Some(&MANUAL));
        assert_eq!(fresh.withheld(by_hand), None);
    }

    #[test]
    fn the_first_origin_to_ask_may_use_secrets_and_an_unknown_one_never() {
        let (vault, _) = temp_vault("first");
        let dev = Owner::new(PLUGIN, Some(&DEV));
        assert!(vault.get(Owner::new(PLUGIN, None), "a").is_err());
        assert_eq!(vault.withheld(dev), None);
        vault.set(dev, "a", "v").unwrap();
        assert!(vault.withheld(OWNER).is_some());
        assert!(vault.allow(Owner::new(PLUGIN, None)).is_err());
    }

    #[test]
    fn secrets_from_before_origins_stay_with_the_copy_that_used_them() {
        let (_, file) = temp_vault("upgrade");
        // As left by a Deckly that kept no access file.
        std::fs::remove_file(file.with_file_name(ACCESS_FILE)).unwrap();
        // Stored by plugin id alone, as before.
        let before = json!({
            PLUGIN: {"a": "by hand"},
            "com.example.dev": {"a": "linked"},
            "com.example.gone": {"a": "old"},
        });
        std::fs::write(&file, before.to_string()).unwrap();
        let vault = Vault::in_file_linked(file.clone(), &["com.example.dev"]);
        assert_eq!(vault.get(OWNER, "a").unwrap().as_deref(), Some("by hand"));
        let linked = Owner::new("com.example.dev", Some(&DEV));
        assert_eq!(vault.get(linked, "a").unwrap().as_deref(), Some("linked"));
        // Decided once: a plugin linked later does not take them over.
        let later = Vault::in_file_linked(file.clone(), &[PLUGIN]);
        let dev = Owner::new(PLUGIN, Some(&DEV));
        assert!(later.withheld(dev).is_some());
        // A Marketplace copy of a plugin not installed then gets none of
        // what is left of it; a copy installed by hand gets it back once
        // the user allows it.
        let acme = Origin::marketplace("acme").unwrap();
        let fresh = Owner::new("com.example.gone", Some(&acme));
        assert_eq!(later.get(fresh, "a").unwrap(), None);
        let by_hand = Owner::new("com.example.gone", Some(&MANUAL));
        assert!(later.get(by_hand, "a").is_err());
        later.allow(by_hand).unwrap();
        assert_eq!(later.get(by_hand, "a").unwrap().as_deref(), Some("old"));
    }

    #[test]
    fn a_damaged_access_file_gives_out_nothing_and_is_kept() {
        let (vault, file) = temp_vault("access-damaged");
        vault.set(OWNER, "a", "v").unwrap();
        let access = file.with_file_name(ACCESS_FILE);
        for damaged in [
            "{".to_owned(),
            json!({"format": 1, "plugins": {PLUGIN: {"allowed": "someone"}}}).to_string(),
            json!({"format": 1, "plugins": {"../x": {}}}).to_string(),
        ] {
            std::fs::write(&access, &damaged).unwrap();
            let broken = Vault::in_file(file.clone());
            assert!(broken.get(OWNER, "a").is_err());
            assert!(broken.withheld(OWNER).is_some());
            assert!(broken.allow(OWNER).is_err());
            assert_eq!(std::fs::read_to_string(&access).unwrap(), damaged);
        }
    }

    #[test]
    fn stored_names_are_an_id_or_a_scope_and_an_id() {
        assert!(valid_stored("a"));
        assert!(valid_stored("marketplace.acme/a"));
        assert!(!valid_stored("a/b/c"));
        assert!(!valid_stored("../a"));
        assert!(!valid_stored("/a"));
        assert!(!valid_stored("other/a"));
        let longest = Origin::marketplace(&"p".repeat(128)).unwrap();
        assert!(valid_stored(&format!("{}/a", scope(&longest))));
        assert_eq!(
            scope(&Origin::marketplace("Acme").unwrap()),
            "marketplace.acme"
        );
    }

    #[test]
    fn references_that_deckly_did_not_write_are_left_alone() {
        assert_eq!(reference_id(&json!({MARK: "a/b"})), None);
        assert_eq!(reference_id(&json!({MARK: "ok", "more": 1})), None);
        assert_eq!(reference_id(&json!({MARK: 5})), None);
        assert_eq!(
            reference_id(&json!({MARK: global_id("password")})),
            Some("global.password")
        );
    }
}
