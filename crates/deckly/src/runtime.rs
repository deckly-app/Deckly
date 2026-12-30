//! The device runtime: connects devices to profiles, keeps key images in
//! sync and runs actions. It lives on its own thread so keys keep working
//! while the window is hidden or busy.
//!
//! The editor and the runtime share one [`State`]. The editor changes it and
//! sends [`Msg::Refresh`] (or [`Msg::Settings`] after a preference changed);
//! the runtime re-renders only keys whose image changed.

use crate::actions::{self, Outcome};
use crate::auto_switch::Follower;
use crate::lock_gate::Gate;
use crate::official::Preferred;
use crate::os::{active_window, screen_lock, tray};
use crate::plugins::{self, Overlay};
use crate::protect::{self, Verdict};
use crate::render::{self, Answer, Live, Renderer};
use crate::sequence::{self, Press, Step};
use crate::{audio, store, timer, web_request};
use deckly_core::profile::{DEFAULT_PROFILE_NAME, MAX_FOLDER_DEPTH};
use deckly_core::{
    DeviceKind, DeviceModel, KeyConfig, LockLook, Orientation, Page, Profile, Protection, Settings,
    TitleStyle, Wallpaper, WallpaperChoice, resolve_wallpaper,
};
use deckly_device::{ConnectedDevice, DeviceManager, Event, Handle};
use deckly_plugin_host::{Host, Instance, Status, protocol};
use image::RgbaImage;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

mod folder_exit;

pub type Shared = Arc<Mutex<State>>;

pub struct State {
    pub profiles: Vec<Profile>,
    pub settings: Settings,
    pub devices: Vec<ConnectedDevice>,
    /// Current page index per profile id.
    pub pages: HashMap<String, usize>,
    /// Open folders per profile id, outermost first.
    pub folders: HashMap<String, Vec<String>>,
    /// Keys held down right now, for the editor's live view.
    pub pressed: HashSet<(Handle, u8)>,
    pub notice: Option<(String, Instant)>,
    /// Installed plugins and their actions.
    pub catalog: plugins::Catalog,
    /// What plugins set on their keys, by context.
    pub plugin_keys: HashMap<String, plugins::PluginKey>,
    /// The profile a device showed before its current one, by serial.
    pub previous: HashMap<String, String>,
    /// Plugins' answers to the editor's choice requests.
    pub choices: crate::forms::Answers,
    /// Counts the times a plugin stored its global settings, so an open
    /// settings window reads them again.
    pub globals_version: u64,
    /// The own settings of Deckly plugins that have a form for them, by
    /// plugin ([`plugins::refresh_shared`]).
    pub shared: HashMap<String, Arc<plugins::SharedSettings>>,
    /// Holds actions back while the computer is locked.
    pub gate: Gate,
    /// Shows profiles by the application in the foreground.
    pub follower: Follower,
    folder_exit: folder_exit::Timers,
    timers: timer::Timers,
    /// The sound of a finished timer, or one being tried in the settings.
    pub sounds: audio::Sounds,
}

impl State {
    pub fn new(mut profiles: Vec<Profile>, settings: Settings) -> Self {
        settings.sort_profiles(&mut profiles);
        Self {
            gate: Gate::new(settings.lock_keys),
            follower: Follower::new(settings.switch_by_window),
            profiles,
            settings,
            devices: Vec::new(),
            pages: HashMap::new(),
            folders: HashMap::new(),
            pressed: HashSet::new(),
            notice: None,
            catalog: plugins::Catalog::default(),
            plugin_keys: HashMap::new(),
            previous: HashMap::new(),
            choices: crate::forms::Answers::default(),
            globals_version: 0,
            shared: HashMap::new(),
            folder_exit: folder_exit::Timers::default(),
            timers: timer::Timers::default(),
            sounds: audio::Sounds::default(),
        }
    }

    /// Shows a profile on a device and saves the choice. The profile it
    /// replaces is remembered for plugins that ask to go back.
    pub fn assign(&mut self, serial: &str, id: String) {
        self.choose(serial, id);
        self.save_settings();
    }

    fn choose(&mut self, serial: &str, id: String) {
        if let Some(old) = self.assigned(serial).map(|p| p.id.clone())
            && old != id
        {
            self.folder_exit.invalidate(&old);
        }
        let shown = self.follower.manual(serial);
        let old = self
            .settings
            .assignments
            .insert(serial.to_owned(), id.clone());
        if let Some(old) = shown.or(old).filter(|o| *o != id) {
            self.previous.insert(serial.to_owned(), old);
        }
    }

    /// Shows a device what the foreground asks for, without saving it.
    /// Returns whether the device's profile changed.
    pub fn follow_window(&mut self, serial: &str, kind: DeviceKind) -> bool {
        let before = self.assigned(serial).map(|p| p.id.clone());
        let assigned = self.settings.assignments.get(serial).map(String::as_str);
        if !self.follower.follow(serial, kind, assigned, &self.profiles) {
            return false;
        }
        let after = self.assigned(serial).map(|p| p.id.as_str());
        let Some(before) = before.filter(|b| Some(b.as_str()) != after) else {
            return false;
        };
        self.previous.insert(serial.to_owned(), before);
        if let Some(old) = self.previous.get(serial) {
            self.folder_exit.invalidate(old);
        }
        true
    }

    pub fn profile(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    pub fn profile_mut(&mut self, id: &str) -> Option<&mut Profile> {
        self.profiles.iter_mut().find(|p| p.id == id)
    }

    pub fn device(&self, handle: Handle) -> Option<&ConnectedDevice> {
        self.devices.iter().find(|d| d.handle == handle)
    }

    /// The profile a device shows, if it still exists: what a rule shows on
    /// it, else its own choice.
    pub fn assigned(&self, serial: &str) -> Option<&Profile> {
        let shown = self.follower.shown(serial).and_then(|id| self.profile(id));
        shown.or_else(|| self.chosen(serial))
    }

    /// The profile chosen for a device, if it still exists.
    fn chosen(&self, serial: &str) -> Option<&Profile> {
        self.profile(self.settings.assignments.get(serial)?)
    }

    pub fn page(&self, profile: &Profile) -> usize {
        let last = profile.pages.len().saturating_sub(1);
        self.pages.get(&profile.id).copied().unwrap_or(0).min(last)
    }

    pub fn set_page(&mut self, profile_id: &str, page: usize) {
        if let Some(p) = self.profile(profile_id) {
            let page = page.min(p.pages.len().saturating_sub(1));
            if self.page(p) != page {
                self.folder_exit.invalidate(profile_id);
            }
            self.pages.insert(profile_id.to_owned(), page);
        }
    }

    /// The folders open on a profile, outermost first. A folder that no
    /// longer exists closes, with the folders inside it.
    pub fn folder_path(&self, profile: &Profile) -> Vec<String> {
        let mut path = self.folders.get(&profile.id).cloned().unwrap_or_default();
        if let Some(gone) = path.iter().position(|id| profile.folder(id).is_none()) {
            path.truncate(gone);
        }
        path
    }

    pub fn set_folder_path(&mut self, profile_id: &str, mut path: Vec<String>) {
        path.truncate(MAX_FOLDER_DEPTH);
        if self
            .folders
            .get(profile_id)
            .map(Vec::as_slice)
            .unwrap_or_default()
            != path
        {
            self.folder_exit.invalidate(profile_id);
        }
        if path.is_empty() {
            self.folders.remove(profile_id);
        } else {
            self.folders.insert(profile_id.to_owned(), path);
        }
    }

    /// The keys a profile shows now: its innermost open folder, else its
    /// current page.
    pub fn shown<'a>(&self, profile: &'a Profile) -> Option<&'a Page> {
        match self.folder_path(profile).last() {
            Some(id) => profile.folder(id),
            None => profile.pages.get(self.page(profile)),
        }
    }

    /// What keys of a profile show besides their configuration.
    pub fn live(&self, profile: &Profile) -> Live {
        Live {
            page: self.page(profile) + 1,
            pressed: false,
            exit: self.folder_exit.progress(&profile.id, Instant::now()),
            ..Live::default()
        }
    }

    pub fn timer_display(
        &self,
        handle: Handle,
        context: &str,
        key: &KeyConfig,
        now: Instant,
    ) -> Option<timer::Display> {
        (key.action == actions::TIMER)
            .then(|| {
                let seconds = timer::Config::read(&key.settings).seconds;
                self.timers.display(handle, context, seconds, now)
            })
            .flatten()
    }

    /// The settings of the Timer key a context names, if it still is one.
    fn timer_config(&self, context: &str) -> Option<timer::Config> {
        self.key_at(context)
            .filter(|key| key.action == actions::TIMER)
            .map(|key| timer::Config::read(&key.settings))
    }

    /// A Timer key went down or up. It hears both on the runtime thread: a
    /// hold is timed from the press.
    fn timer_key(&mut self, handle: Handle, context: &str, key: &KeyConfig, pressed: bool) {
        if !pressed {
            self.timers.release(handle, context);
            return;
        }
        let now = Instant::now();
        let timer::Config {
            seconds, smooth, ..
        } = timer::Config::read(&key.settings);
        let owner = audio::Owner::Key(handle, context.to_owned());
        let silenced = self.sounds.stop_if(|o| *o == owner);
        // A press that ends a long sound does not start the timer again.
        if silenced && self.timers.display(handle, context, seconds, now).is_none() {
            return;
        }
        if let Err(e) = self.timers.press(handle, context, seconds, smooth, now) {
            self.fail(context, e);
        }
    }

    /// Ends the timers and sounds of keys that were removed or changed.
    fn prune_timers(&mut self) {
        let mut timers = std::mem::take(&mut self.timers);
        timers.retain(|context, seconds| {
            self.timer_config(context)
                .filter(|c| c.seconds == seconds)
                .map(|c| c.smooth)
        });
        self.timers = timers;
        if let Some(owner) = self.sounds.owner().cloned()
            && self.timer_config(owner.context()).is_none()
        {
            self.sounds.stop_if(|_| true);
        }
    }

    /// Ends the timers of a device that is gone or switched off.
    fn end_timers(&mut self, handle: Handle) {
        self.timers.remove_device(handle);
        self.sounds
            .stop_if(|o| matches!(o, audio::Owner::Key(h, _) if *h == handle));
    }

    /// Moves timers on and plays the sound of one that ended; returns
    /// whether keys may look different.
    fn update_timers(&mut self, now: Instant) -> bool {
        let mut timers = std::mem::take(&mut self.timers);
        let mut sound = None;
        let changed = timers.update(now, |handle, context, seconds| {
            let config = self
                .timer_config(context)
                .filter(|c| c.seconds == seconds)?;
            let flash = config.flash;
            // Timers that end together share one sound.
            if config.sound != audio::Sound::None {
                sound = Some((audio::Owner::Key(handle, context.to_owned()), config));
            }
            Some(flash)
        });
        self.timers = timers;
        if let Some((owner, config)) = sound {
            self.sounds.play(owner, config.sound, config.volume);
        }
        changed
    }

    /// Returns the first profile for this device model, creating a default
    /// one when there is none. The new profile is saved immediately.
    pub fn ensure_profile(&mut self, kind: DeviceKind) -> String {
        if let Some(p) = self.profiles.iter().find(|p| p.device == kind) {
            return p.id.clone();
        }
        self.add_profile(DEFAULT_PROFILE_NAME, kind)
    }

    /// Creates and saves an empty profile; returns its id.
    pub fn add_profile(&mut self, name: &str, kind: DeviceKind) -> String {
        let profile = Profile::new(name, kind);
        if let Err(e) = store::save_profile(&profile) {
            self.notify(format!("Cannot save profile: {e}"));
        }
        let id = profile.id.clone();
        self.profiles.push(profile);
        id
    }

    /// Deletes a profile and its file. Connected devices that showed it
    /// switch to another profile for their model.
    pub fn delete_profile(&mut self, id: &str) {
        let kind = self.profile(id).map(|p| p.device);
        self.profiles.retain(|p| p.id != id);
        self.pages.remove(id);
        self.folders.remove(id);
        self.folder_exit.invalidate(id);
        self.follower.forget_profile(id);
        if let Err(e) = store::delete_profile(id) {
            self.notify(format!("Cannot delete profile: {e}"));
        }
        // A device whose default was deleted takes the next profile for its
        // model as the new default.
        let replacement = kind
            .and_then(|k| self.profiles.iter().find(|p| p.device == k))
            .map(|p| p.id.clone());
        self.settings.forget_profile(id, replacement.as_deref());
        self.assign_orphans();
        self.save_settings();
    }

    /// Saves a page deletion before applying it, preserving the current page
    /// and any open folders that still exist. Returns a neighboring page id.
    pub fn delete_page(&mut self, profile: &str, page: &str) -> Result<Option<String>, String> {
        self.delete_page_saving(profile, page, store::save_profile)
    }

    fn delete_page_saving(
        &mut self,
        profile: &str,
        page: &str,
        save: impl FnOnce(&Profile) -> Result<(), String>,
    ) -> Result<Option<String>, String> {
        let Some(original) = self.profile(profile) else {
            return Ok(None);
        };
        let current = self.page(original);
        let mut edited = original.clone();
        let Some(removed) = edited.remove_page(page) else {
            return Ok(None);
        };
        let neighbor = edited
            .pages
            .get(removed.min(edited.pages.len().saturating_sub(1)))
            .map(|page| page.id.clone());
        save(&edited)?;
        let current = if current > removed {
            current.saturating_sub(1)
        } else {
            current
        };
        let folders = self.folder_path(&edited);
        if let Some(target) = self.profile_mut(profile) {
            *target = edited;
        }
        self.set_page(profile, current);
        self.set_folder_path(profile, folders);
        Ok(neighbor)
    }

    /// Takes in imported or restored profiles, replacing those with the same
    /// id. They are saved already.
    pub fn adopt_profiles(&mut self, profiles: Vec<Profile>) {
        for profile in profiles {
            self.profiles.retain(|p| p.id != profile.id);
            self.pages.remove(&profile.id);
            self.folders.remove(&profile.id);
            self.folder_exit.invalidate(&profile.id);
            self.profiles.push(profile);
        }
        self.settings.sort_profiles(&mut self.profiles);
    }

    /// The empty profiles made for devices that now have real ones.
    fn placeholders(&self) -> Vec<String> {
        self.profiles
            .iter()
            .filter(|p| p.is_placeholder())
            .filter(|p| {
                let same_model = |q: &&Profile| q.device == p.device;
                self.profiles
                    .iter()
                    .filter(same_model)
                    .any(|q| !q.is_placeholder())
            })
            .map(|p| p.id.clone())
            .collect()
    }

    /// Deletes those profiles after an import or restore, which would else
    /// leave an empty "Default Profile" beside the one that came in.
    pub fn drop_placeholders(&mut self) {
        for id in self.placeholders() {
            self.delete_profile(&id);
        }
    }

    /// Nothing of the user's is here yet, and they have not been asked.
    pub fn first_start(&self) -> bool {
        !self.settings.import_offered && self.profiles.iter().all(Profile::is_placeholder)
    }

    /// Puts devices that have no profile of the user's yet on the one the
    /// official app keeps for them.
    pub fn assign_preferred(&mut self, preferred: &[Preferred]) {
        for device in preferred {
            let free = self
                .chosen(&device.serial)
                .is_none_or(Profile::is_placeholder);
            let fits = self
                .profile(&device.profile)
                .is_some_and(|p| p.device == device.kind);
            if free && fits {
                let id = device.profile.clone();
                self.settings.assignments.insert(device.serial.clone(), id);
            }
        }
    }

    /// Saves a new order for the profiles in `ids`.
    pub fn reorder_profiles(&mut self, ids: &[String]) {
        self.settings.reorder_profiles(&mut self.profiles, ids);
        self.save_settings();
    }

    /// Saves imported profiles' order, behind the profiles already here.
    pub fn place_imported(&mut self, order: &[String]) {
        if order.is_empty() {
            return;
        }
        self.settings.place_profiles_last(&mut self.profiles, order);
        self.save_settings();
    }

    /// Replaces the settings with restored ones.
    pub fn adopt_settings(&mut self, settings: Settings) {
        self.settings = settings;
        self.settings.sort_profiles(&mut self.profiles);
        self.assign_orphans();
        self.save_settings();
    }

    /// Gives connected devices without a valid profile one for their model.
    fn assign_orphans(&mut self) {
        let orphans: Vec<(String, DeviceKind)> = self
            .devices
            .iter()
            .filter(|d| self.chosen(&d.serial).is_none())
            .map(|d| (d.serial.clone(), d.model.kind))
            .collect();
        for (serial, kind) in orphans {
            let next = self.ensure_profile(kind);
            self.settings.assignments.insert(serial, next);
        }
    }

    /// The name a device is shown with: its own name or the model name.
    pub fn device_name(&self, device: &ConnectedDevice) -> String {
        let name = self.settings.device(&device.serial).name;
        if name.is_empty() {
            device.model.name.to_owned()
        } else {
            name
        }
    }

    /// The profile after this one, among those for the same model in the
    /// order they are listed; the first one follows the last. `None` when
    /// there is no other.
    fn next_profile(&self, id: &str) -> Option<String> {
        let kind = self.profile(id)?.device;
        let same: Vec<&Profile> = self.profiles.iter().filter(|p| p.device == kind).collect();
        let at = same.iter().position(|p| p.id == id)?;
        let next = same.get(at + 1).or_else(|| same.first())?;
        (next.id != id).then(|| next.id.clone())
    }

    /// The connected devices as the tray menu lists them.
    pub fn tray_devices(&self) -> Vec<tray::Device> {
        self.devices
            .iter()
            .map(|d| tray::Device {
                serial: d.serial.clone(),
                name: self.device_name(d),
                profiles: self
                    .profiles
                    .iter()
                    .filter(|p| p.device == d.model.kind)
                    .map(|p| (p.id.clone(), p.name.clone()))
                    .collect(),
                active: self.assigned(&d.serial).map(|p| p.id.clone()),
            })
            .collect()
    }

    pub fn save_settings(&mut self) {
        if let Err(e) = store::save_settings(&self.settings) {
            self.notify(format!("Cannot save settings: {e}"));
        }
    }

    pub fn notify(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), Instant::now()));
    }

    /// An action failed: the editor says why, its key shows that it did.
    fn fail(&mut self, context: &str, why: impl Into<String>) {
        self.notify(why);
        self.mark_key(context, plugins::Mark::Alert);
    }

    fn key(&self, serial: &str, key: u8) -> Option<KeyConfig> {
        let profile = self.assigned(serial)?;
        Some(profile.resolve(self.shown(profile)?, key)?.key.clone())
    }

    /// A fingerprint of the page or folder a device shows: it changes with
    /// any edit to its keys, their places or what they do. Settings that
    /// plugins keep for their own actions are left out, since a plugin may
    /// store them at any time.
    fn page_stamp(&self, serial: &str) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let Some((profile, page)) = self
            .assigned(serial)
            .and_then(|p| Some((p, self.shown(p)?)))
        else {
            return 0;
        };
        // What the device shows, pinned keys included.
        let mut page = Page {
            keys: profile
                .shown_keys(page)
                .into_iter()
                .map(|(i, shown)| (i, shown.key.clone()))
                .collect(),
            ..page.clone()
        };
        let plugin = |k: &KeyConfig| self.catalog.action(&k.action).is_some();
        for key in page.keys.values_mut() {
            if plugin(key) {
                key.settings = serde_json::Value::Null;
            }
            for member in key.groups.iter_mut().flatten() {
                if plugin(member) {
                    member.settings = serde_json::Value::Null;
                }
            }
        }
        let mut h = DefaultHasher::new();
        serde_json::to_vec(&page).unwrap_or_default().hash(&mut h);
        h.finish()
    }

    /// Whether the key a context names is on the page a device shows.
    fn shows(&self, serial: &str, context: &str) -> bool {
        plugins::key_index(context)
            .and_then(|key| self.context(serial, key))
            .is_some_and(|shown| shown == context)
    }

    /// The context of a key on what a device shows now.
    pub(crate) fn context(&self, serial: &str, key: u8) -> Option<String> {
        let profile = self.assigned(serial)?;
        let page = self.shown(profile)?;
        // A pinned key is one instance on every page that shows it.
        let owner = profile.resolve(page, key).map_or(page, |k| k.page);
        Some(plugins::context(&owner.id, key))
    }
}

pub fn lock(state: &Shared) -> MutexGuard<'_, State> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub enum Msg {
    Device(Event),
    /// Profiles or pages changed; resend images that differ.
    Refresh,
    /// Only what plugins show changed; custom images stay cached.
    Redraw,
    /// A plugin (re)started and needs to hear about devices and its keys.
    PluginStarted(String),
    /// Device preferences or the global title style changed.
    Settings,
    /// The computer locked or unlocked.
    ScreenLock,
    /// Another application reached the foreground, or that cannot be known
    /// here.
    ActiveWindow(Result<Vec<String>, String>),
    /// An action ended; the context is of the key that shows a failure.
    Outcome(Handle, String, Result<Outcome, String>),
    SoundEnded(audio::Ended),
    /// A sequence pressed or released a plugin action.
    PluginStep {
        handle: Handle,
        step: Box<Step>,
        pressed: bool,
    },
    /// A sequence ended or was cancelled.
    RunDone {
        context: String,
        cancelled: bool,
    },
    /// Store a standby picture (panel-sized) on the device with this serial.
    Standby {
        serial: String,
        image: RgbaImage,
    },
    /// Return devices to their own idle screen before the app exits.
    Shutdown,
}

pub type Repaint = Arc<dyn Fn() + Send + Sync>;

/// An action to run: the device, the context of the key that shows a failure,
/// and the action.
type Job = (Handle, String, KeyConfig, Run);

/// Which of a key's two behaviors a job is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Run {
    Press,
    /// The key was held; only some have something to do then.
    Hold,
}

/// What the runtime knows about one connected device.
struct Link {
    serial: String,
    model: &'static DeviceModel,
    /// Hash of the image last sent to each key, by key index as the user
    /// sees it.
    sent: Vec<Option<u64>>,
    /// Preferences last applied to the device.
    enabled: bool,
    orientation: Orientation,
    asleep: bool,
    /// The keys show the screensaver (only while asleep).
    screensaver: bool,
    /// The computer locking put it to sleep; unlocking wakes it.
    locked_asleep: bool,
    /// Last key press, for Sleep After.
    active_at: Instant,
    /// The plugin key shown on each key, as its plugin was told.
    shown: Vec<Option<Shown>>,
    /// Plugin actions inside the keys shown, by context.
    members: HashMap<String, Shown>,
    /// The press owns its release, even if navigation changed the visible keys.
    held: HashMap<u8, KeyHit>,
    /// When an animated key on it shows its next frame.
    next_frame: Option<Instant>,
    /// Gestures of protected keys in progress.
    guard: protect::Guard<KeyHit>,
}

/// A plugin key as its plugin last heard of it.
#[derive(Clone)]
struct Shown {
    plugin: String,
    instance: Instance,
    title: String,
    style: TitleStyle,
}

impl Link {
    fn new(info: &ConnectedDevice) -> Self {
        Self {
            serial: info.serial.clone(),
            model: info.model,
            sent: vec![None; usize::from(info.model.key_count())],
            enabled: true,
            orientation: Orientation::Standard,
            asleep: false,
            screensaver: false,
            locked_asleep: false,
            active_at: Instant::now(),
            shown: vec![None; usize::from(info.model.key_count())],
            members: HashMap::new(),
            held: HashMap::new(),
            next_frame: None,
            guard: protect::Guard::new(protect::Board {
                keys: info.model.key_count(),
                columns: info.model.columns,
            }),
        }
    }

    /// Ends sleep. Key images are sent again if the screensaver covered them.
    fn wake(&mut self) {
        self.asleep = false;
        if self.screensaver {
            self.screensaver = false;
            self.forget_images();
        }
    }

    fn forget_images(&mut self) {
        self.sent.fill(None);
    }
}

type Links = HashMap<Handle, Link>;

/// A Key Logic key between its press and what it turns out to be.
struct Pending {
    press: Press,
    handle: Handle,
    key: KeyConfig,
    exit: Option<folder_exit::Source>,
}

/// A pressed key that does something else when it is held.
struct Undecided {
    since: Instant,
    handle: Handle,
    key: KeyConfig,
}

/// What Multi Action, Key Logic and long press keys are doing, by context.
#[derive(Default)]
struct Groups {
    /// Running sequences and what cancels each.
    runs: HashMap<String, Sender<()>>,
    /// Pressed to cancel a run; the release must not start another.
    cancelling: HashSet<String>,
    presses: HashMap<String, Pending>,
    undecided: HashMap<String, Undecided>,
    exits: HashMap<String, folder_exit::Source>,
}

pub fn start(state: Shared, repaint: Repaint, host: Option<Host>) -> Sender<Msg> {
    let (tx, rx) = channel::<Msg>();
    let device_tx = tx.clone();
    let action_tx = tx.clone();
    let step_tx = tx.clone();
    let gate = lock(&state).gate.clone();
    let lock_tx = tx.clone();
    gate.on_change(move || {
        let _ = lock_tx.send(Msg::ScreenLock);
    });
    screen_lock::watch(gate.clone());
    let window_tx = tx.clone();
    active_window::watch(move |names| {
        let _ = window_tx.send(Msg::ActiveWindow(names));
    });
    let run = move || {
        // DECKLY_NO_DEVICES=1 runs the editor without opening any device,
        // e.g. while the official app owns it.
        let devices = if std::env::var_os("DECKLY_NO_DEVICES").is_some() {
            DeviceManager::disabled()
        } else {
            DeviceManager::start(Arc::new(move |e| {
                let _ = device_tx.send(Msg::Device(e));
            }))
        };
        let sound_tx = action_tx.clone();
        lock(&state).sounds.start(move |ended| {
            let _ = sound_tx.send(Msg::SoundEnded(ended));
        });
        let actions = start_action_worker(action_tx, gate.clone());
        let mut renderer = Renderer::new();
        let mut links: Links = HashMap::new();
        let mut groups = Groups::default();
        let mut held_back = HashSet::new();
        // DECKLY_DEBUG=1 prints device events and action results to stderr.
        let debug = std::env::var_os("DECKLY_DEBUG").is_some();
        loop {
            let (guarded, fires) = guard_timers(&state, &mut links, Instant::now());
            let tools = Tools {
                state: &state,
                actions: &actions,
                host: host.as_ref(),
                links: &links,
                results: &step_tx,
            };
            for (handle, hit) in fires {
                fire(&tools, &mut groups, handle, hit);
            }
            let followed = follow_window(&state, &links);
            let pressed = press_timers(&tools, &mut groups);
            let exited = {
                let mut s = lock(&state);
                let counting = s.folder_exit.deadline();
                let exited = s.expire_folder_exits(Instant::now());
                // A cancelled countdown takes its ring off the key too.
                exited || s.folder_exit.deadline() != counting
            };
            let timer_changed = lock(&state).update_timers(Instant::now());
            if pressed || followed || exited || guarded || timer_changed {
                refresh(&state, &devices, &mut renderer, &mut links, host.as_ref());
                repaint();
            }
            let event = next_wake(&state, &links, &groups);
            let frame = links.values().filter_map(|l| l.next_frame).min();
            let msg = match event.into_iter().chain(frame).min() {
                Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(msg) => msg,
                    Err(RecvTimeoutError::Timeout) => {
                        // Only now that no message waits: after a slow redraw
                        // the release may be among them, and a short press
                        // must not quit an application.
                        let tools = Tools {
                            state: &state,
                            actions: &actions,
                            host: host.as_ref(),
                            links: &links,
                            results: &step_tx,
                        };
                        hold_timers(&tools, &mut groups, Instant::now());
                        fall_asleep(&state, &devices, &mut links);
                        refresh(&state, &devices, &mut renderer, &mut links, host.as_ref());
                        // The editor animates its keys itself.
                        if event.is_some_and(|e| e <= Instant::now()) {
                            repaint();
                        }
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None => match rx.recv() {
                    Ok(msg) => msg,
                    Err(_) => break,
                },
            };
            if debug {
                match &msg {
                    Msg::Device(e) => eprintln!("deckly: {e:?}"),
                    Msg::Outcome(h, _, r) => eprintln!("deckly: device {h} action result {r:?}"),
                    _ => {}
                }
            }
            match msg {
                Msg::Device(Event::Connected(info)) => {
                    connect(&state, &info);
                    if let Some(host) = &host {
                        let s = lock(&state);
                        let device = plugins::device_info(&s, &info);
                        let all = s
                            .devices
                            .iter()
                            .map(|d| plugins::device_info(&s, d))
                            .collect();
                        drop(s);
                        host.set_devices(all);
                        host.broadcast(&protocol::device_did_connect(&device));
                    }
                    links.insert(info.handle, Link::new(&info));
                    // Deckly runs Sleep After itself; a timer left in the
                    // device by another app would put it to sleep behind
                    // Deckly's back.
                    devices.set_sleep_timer(info.handle, 0);
                    apply_settings(&state, &devices, &mut links);
                    follow_lock(&state, &devices, &mut links);
                    refresh(&state, &devices, &mut renderer, &mut links, host.as_ref());
                    repaint();
                }
                Msg::Device(Event::Disconnected(handle)) => {
                    let mut s = lock(&state);
                    if let Some(serial) = s.device(handle).map(|d| d.serial.clone()) {
                        s.cancel_device_folder_exit(&serial);
                    }
                    s.end_timers(handle);
                    s.devices.retain(|d| d.handle != handle);
                    s.pressed.retain(|&(h, _)| h != handle);
                    let all = s
                        .devices
                        .iter()
                        .map(|d| plugins::device_info(&s, d))
                        .collect();
                    drop(s);
                    groups.presses.retain(|_, p| p.handle != handle);
                    groups.undecided.retain(|_, u| u.handle != handle);
                    held_back.retain(|&(h, _)| h != handle);
                    let link = links.remove(&handle);
                    if let (Some(host), Some(link)) = (&host, link) {
                        for shown in link.shown.iter().flatten().chain(link.members.values()) {
                            host.send(&shown.plugin, shown.instance.event("willDisappear"));
                        }
                        host.set_devices(all);
                        let id = protocol::device_id(&link.serial);
                        host.broadcast(&protocol::device_did_disconnect(&id));
                    }
                    repaint();
                }
                Msg::Device(Event::Key {
                    handle,
                    key,
                    pressed,
                }) => {
                    let mut hit = key_event(&state, &devices, &mut links, handle, key, pressed)
                        .filter(|hit| admitted(&gate, &mut held_back, handle, hit, pressed));
                    let verdict = guard_key(
                        &state,
                        &mut links,
                        &groups,
                        handle,
                        key,
                        hit.as_ref(),
                        pressed,
                    );
                    if pressed && let Some(hit) = hit.as_mut() {
                        if let Some(source) = hit.exit.as_mut() {
                            lock(&state).pause_folder_exit(source);
                        }
                        if let Some(held) =
                            links.get_mut(&handle).and_then(|l| l.held.get_mut(&key))
                        {
                            *held = hit.clone();
                        }
                    }
                    let tools = Tools {
                        state: &state,
                        actions: &actions,
                        host: host.as_ref(),
                        links: &links,
                        results: &step_tx,
                    };
                    match verdict {
                        Verdict::Pass => dispatch(&tools, &mut groups, handle, hit, pressed),
                        // A protected key waits for its gesture.
                        Verdict::Take => {}
                        Verdict::Fire(fired) => fire(&tools, &mut groups, handle, fired),
                    }
                    // Shows the held key smaller (or normal again), and the
                    // keys a screensaver covered.
                    refresh(&state, &devices, &mut renderer, &mut links, host.as_ref());
                    repaint();
                }
                Msg::Standby { serial, image } => {
                    store_standby(&state, &devices, &links, &serial, &image);
                }
                Msg::Refresh => {
                    lock(&state).prune_timers();
                    renderer.clear_image_cache();
                    refresh(&state, &devices, &mut renderer, &mut links, host.as_ref());
                }
                Msg::Redraw => {
                    refresh(&state, &devices, &mut renderer, &mut links, host.as_ref());
                }
                Msg::PluginStarted(id) => {
                    if let Some(host) = &host {
                        plugin_started(&state, host, &links, &id);
                    }
                }
                Msg::Settings => {
                    apply_settings(&state, &devices, &mut links);
                    follow_lock(&state, &devices, &mut links);
                    refresh(&state, &devices, &mut renderer, &mut links, host.as_ref());
                }
                Msg::ScreenLock => {
                    cancel_gestures(&mut links);
                    follow_lock(&state, &devices, &mut links);
                    refresh(&state, &devices, &mut renderer, &mut links, host.as_ref());
                    repaint();
                }
                Msg::ActiveWindow(Ok(names)) => {
                    lock(&state).follower.report(names, Instant::now());
                }
                Msg::ActiveWindow(Err(e)) => {
                    lock(&state).follower.set_error(e);
                    repaint();
                }
                Msg::Outcome(handle, _, Ok(Outcome::Sleep)) => {
                    let awake = links.get(&handle).is_some_and(|l| l.enabled && !l.asleep);
                    if awake {
                        put_to_sleep(&state, &devices, &mut links, vec![handle]);
                    }
                    repaint();
                }
                Msg::Outcome(handle, context, Ok(Outcome::Request(url))) => {
                    let results = step_tx.clone();
                    web_request::start(url, move |result| {
                        let result = result.map(|()| Outcome::Done);
                        let _ = results.send(Msg::Outcome(handle, context.clone(), result));
                    });
                }
                Msg::Outcome(handle, context, result) => {
                    apply_outcome(&state, &devices, handle, &context, result);
                    refresh(&state, &devices, &mut renderer, &mut links, host.as_ref());
                    repaint();
                }
                Msg::SoundEnded(audio::Ended { id, error }) => {
                    let mut s = lock(&state);
                    s.sounds.ended(id);
                    if let Some(e) = error {
                        s.notify(format!("Timer: could not play the sound: {e}"));
                    }
                    drop(s);
                    repaint();
                }
                Msg::PluginStep {
                    handle,
                    step,
                    pressed,
                } => plugin_step(&state, host.as_ref(), &links, handle, &step, pressed),
                Msg::RunDone { context, cancelled } => {
                    finish_group_run(&state, &mut groups, &context, cancelled, Instant::now());
                    refresh(&state, &devices, &mut renderer, &mut links, host.as_ref());
                    repaint();
                }
                Msg::Shutdown => {
                    cancel_gestures(&mut links);
                    for (&handle, link) in &links {
                        if link.enabled {
                            devices.reset(handle);
                        }
                    }
                }
            }
        }
    };
    if let Err(e) = std::thread::Builder::new()
        .name("deckly-runtime".into())
        .spawn(run)
    {
        eprintln!("deckly: cannot start runtime thread: {e}");
    }
    tx
}

/// Records a new device and picks its profile: the device's default
/// profile if it has one, else the profile it showed last. A device seen for
/// the first time takes the profile it shows as its default.
fn connect(state: &Shared, info: &ConnectedDevice) {
    let mut s = lock(state);
    let preferred = s
        .settings
        .device(&info.serial)
        .default_profile
        .filter(|id| s.profile(id).is_some());
    let current = s.chosen(&info.serial).map(|p| p.id.clone());
    let pick = match (preferred, &current) {
        (Some(id), _) => Some(id),
        (None, None) => Some(s.ensure_profile(info.model.kind)),
        (None, Some(_)) => None,
    };
    if let Some(id) = pick
        && current.as_ref() != Some(&id)
    {
        s.settings.assignments.insert(info.serial.clone(), id);
        s.save_settings();
    }
    if let Some(id) = s.settings.assignments.get(&info.serial).cloned()
        && s.settings.add_device(&info.serial, &id)
    {
        s.save_settings();
    }
    s.devices.retain(|d| d.serial != info.serial);
    s.devices.push(info.clone());
}

/// Brings each device in line with its preferences: enabled, orientation
/// and brightness. A disabled device goes back to its own idle screen.
/// Changing preferences also wakes a sleeping device.
fn apply_settings(state: &Shared, devices: &DeviceManager, links: &mut Links) {
    let mut s = lock(state);
    s.gate.set_enabled(s.settings.lock_keys);
    for (&handle, link) in links.iter_mut() {
        let prefs = s.settings.device(&link.serial);
        if !prefs.enabled {
            s.end_timers(handle);
            if link.enabled {
                devices.reset(handle);
            }
            link.enabled = false;
            link.forget_images();
            continue;
        }
        if !link.enabled || link.orientation != prefs.orientation {
            link.forget_images();
        }
        link.enabled = true;
        link.orientation = prefs.orientation;
        link.wake();
        link.active_at = Instant::now();
        devices.set_brightness(handle, prefs.brightness);
    }
}

/// Keeps devices asleep while the computer is locked, so their keys show
/// nothing of the profile, and wakes the ones this put to sleep once it
/// unlocks.
fn follow_lock(state: &Shared, devices: &DeviceManager, links: &mut Links) {
    let s = lock(state);
    if s.gate.locked_out() {
        let look = s.settings.lock_look;
        drop(s);
        let mut awake = Vec::new();
        for (&handle, link) in links.iter_mut() {
            if link.enabled && !link.asleep {
                link.locked_asleep = true;
                if look == LockLook::Standby {
                    // Like a screensaver, it keeps the keys until waking.
                    devices.reset(handle);
                    link.asleep = true;
                    link.screensaver = true;
                } else {
                    awake.push(handle);
                }
            }
        }
        put_to_sleep(state, devices, links, awake);
        return;
    }
    for (&handle, link) in links.iter_mut() {
        if std::mem::take(&mut link.locked_asleep) && link.enabled {
            link.wake();
            link.active_at = Instant::now();
            devices.set_brightness(handle, s.settings.device(&link.serial).brightness);
        }
    }
}

/// Brings devices up to date with the foreground; returns whether any changed
/// its profile. A device that is off or asleep, and all of them while the
/// computer is locked, stay as they are and catch up when they come back.
fn follow_window(state: &Shared, links: &Links) -> bool {
    let mut s = lock(state);
    let (enabled, locked) = (s.settings.switch_by_window, s.gate.locked());
    s.follower.settle(enabled, locked, Instant::now());
    if locked {
        return false;
    }
    let mut changed = false;
    for link in links.values().filter(|l| l.enabled && !l.asleep) {
        changed |= s.follow_window(&link.serial, link.model.kind);
    }
    changed
}

/// A key change that reaches an action.
#[derive(Clone)]
struct KeyHit {
    config: KeyConfig,
    /// Key index as the user sees it.
    index: u8,
    /// A plugin action, which hears releases too.
    plugin: bool,
    context: String,
    exit: Option<folder_exit::Source>,
}

/// Handles a key change; returns the key whose action should hear of it.
fn key_event(
    state: &Shared,
    devices: &DeviceManager,
    links: &mut Links,
    handle: Handle,
    physical: u8,
    pressed: bool,
) -> Option<KeyHit> {
    let link = links.get_mut(&handle)?;
    let key = link.orientation.map_key(physical, link.model.key_count());
    let mut s = lock(state);
    let hit = |s: &State, config: KeyConfig| KeyHit {
        plugin: s.catalog.action(&config.action).is_some(),
        context: s.context(&link.serial, key).unwrap_or_default(),
        exit: s.folder_exit_source(&link.serial, key, &config),
        config,
        index: key,
    };
    // A release always counts, so no key stays held after the device was
    // disabled with a key down. Plugins hear the release of a press they
    // heard, and Multi Actions run on it.
    if !pressed {
        let hit = link.held.remove(&physical);
        s.pressed
            .remove(&(handle, hit.as_ref().map_or(key, |h| h.index)));
        return hit;
    }
    if !link.enabled {
        return None;
    }
    link.active_at = Instant::now();
    // The first press only wakes a sleeping device, and the lock screen
    // keeps it asleep.
    if link.asleep {
        if !s.gate.locked_out() {
            link.wake();
            devices.set_brightness(handle, s.settings.device(&link.serial).brightness);
        }
        return None;
    }
    s.pressed.insert((handle, key));
    let found = s.key(&link.serial, key).map(|c| hit(&s, c));
    if let Some(hit) = &found {
        link.held.insert(physical, hit.clone());
    }
    found
}

/// Whether a key's action hears this change. Decided at the press and kept
/// through the release: a plugin must hear the release of a press it heard
/// and only that, whatever the lock did in between.
fn admitted(
    gate: &Gate,
    held_back: &mut HashSet<(Handle, u8)>,
    handle: Handle,
    hit: &KeyHit,
    pressed: bool,
) -> bool {
    let key = (handle, hit.index);
    if !pressed {
        return !held_back.remove(&key);
    }
    if gate.blocks(&hit.config.action) {
        held_back.insert(key);
        return false;
    }
    // A release lost to a page change must not silence a later one.
    held_back.remove(&key);
    true
}

/// Asks a device's guard about a key change: whether the key's action hears
/// it now, later or not at all. The one place a physical press of a
/// protected key is held back. A running Multi Action stays stoppable by a
/// plain press.
fn guard_key(
    state: &Shared,
    links: &mut Links,
    groups: &Groups,
    handle: Handle,
    physical: u8,
    hit: Option<&KeyHit>,
    pressed: bool,
) -> Verdict<KeyHit> {
    let Some(link) = links.get_mut(&handle) else {
        return Verdict::Pass;
    };
    if !pressed {
        return link.guard.release(physical);
    }
    let index = hit.map_or_else(
        || link.orientation.map_key(physical, link.model.key_count()),
        |h| h.index,
    );
    let protect = hit.and_then(|h| {
        let protect = h
            .config
            .protect
            .filter(|_| Protection::allowed(&h.config.action))?;
        (!groups.runs.contains_key(&h.context)).then(|| (protect, h.clone()))
    });
    let press = protect::Press {
        physical,
        index,
        context: hit.map(|h| h.context.clone()).unwrap_or_default(),
        stamp: lock(state).page_stamp(&link.serial),
        protect,
    };
    link.guard.press(press, protect::seed(), Instant::now())
}

/// Runs a key's action for a key change, as for any key: Multi Actions,
/// plugin actions and built-in actions each their own way.
fn dispatch(
    tools: &Tools,
    groups: &mut Groups,
    handle: Handle,
    hit: Option<KeyHit>,
    pressed: bool,
) {
    let exit = hit
        .as_ref()
        .filter(|h| h.config.groups.is_empty() && !pressed)
        .and_then(|h| h.exit.clone());
    match hit {
        Some(hit) if !hit.config.groups.is_empty() => {
            group_key(tools, groups, handle, hit, pressed);
        }
        Some(hit) if hit.plugin => {
            plugin_key(tools.state, tools.host, tools.links, handle, &hit, pressed);
        }
        Some(hit) if hit.config.action == actions::TIMER => {
            lock(tools.state).timer_key(handle, &hit.context, &hit.config, pressed);
        }
        Some(hit) if actions::has_long_press(&hit.config) => {
            long_press_key(tools, groups, handle, hit, pressed);
        }
        Some(hit) if pressed => {
            let _ = tools
                .actions
                .send((handle, hit.context, hit.config, Run::Press));
        }
        _ => {}
    }
    if let Some(source) = exit {
        lock(tools.state).arm_folder_exit(source, Instant::now());
    }
}

/// A key with a long press waits: released in time it was a press, else
/// [`hold_timers`] has decided already. A protected key had its own gesture
/// and is never held here, so it only does what a press does.
fn long_press_key(tools: &Tools, groups: &mut Groups, handle: Handle, hit: KeyHit, pressed: bool) {
    if pressed {
        let undecided = Undecided {
            since: Instant::now(),
            handle,
            key: hit.config,
        };
        groups.undecided.insert(hit.context, undecided);
    } else if let Some(press) = groups.undecided.remove(&hit.context) {
        let _ = tools
            .actions
            .send((handle, hit.context, press.key, Run::Press));
    }
}

/// Runs what holding does for the keys held long enough by `now`.
fn hold_timers(tools: &Tools, groups: &mut Groups, now: Instant) {
    let due = |u: &Undecided| now.saturating_duration_since(u.since) >= sequence::HOLD;
    for (context, held) in groups.undecided.extract_if(|_, u| due(u)) {
        let _ = tools
            .actions
            .send((held.handle, context, held.key, Run::Hold));
    }
}

/// Runs a protected key whose gesture is complete: a press and a release,
/// so a plugin hears its keyDown and keyUp only now.
fn fire(tools: &Tools, groups: &mut Groups, handle: Handle, mut hit: KeyHit) {
    {
        let mut s = lock(tools.state);
        if s.gate.blocks(&hit.config.action) {
            return;
        }
        if let Some(source) = hit.exit.as_mut() {
            s.pause_folder_exit(source);
        }
    }
    dispatch(tools, groups, handle, Some(hit.clone()), true);
    dispatch(tools, groups, handle, Some(hit), false);
}

/// Moves gestures of protected keys on: ends those whose key is no longer
/// where they started (another page, folder or profile, or the page was
/// edited: a key moved, removed or changed), on a device that is off or
/// asleep, or while the computer is locked; and returns the keys held long
/// enough. Returns too whether any gesture was in progress, so
/// its key is drawn again.
fn guard_timers(state: &Shared, links: &mut Links, now: Instant) -> (bool, Vec<(Handle, KeyHit)>) {
    let s = lock(state);
    let mut busy = false;
    let mut fires = Vec::new();
    for (&handle, link) in links.iter_mut() {
        let stale = match link.guard.pending_at() {
            None => continue,
            Some((index, context, stamp)) => {
                !link.enabled
                    || link.asleep
                    || s.gate.locked_out()
                    || s.context(&link.serial, index).as_deref() != Some(context)
                    || s.page_stamp(&link.serial) != stamp
            }
        };
        busy = true;
        if stale {
            link.guard.cancel();
            continue;
        }
        if let Some(mut hit) = link.guard.tick(now) {
            // The key as it is now, in case it was edited meanwhile.
            if let Some(config) = s.key(&link.serial, hit.index) {
                hit.config = config;
            }
            fires.push((handle, hit));
        }
    }
    (busy, fires)
}

/// Ends every gesture in progress without running anything.
fn cancel_gestures(links: &mut Links) {
    for link in links.values_mut() {
        link.guard.cancel();
    }
}

/// Sends a plugin key's press or release to its plugin. An action with
/// several states moves to the next one when released, after the plugin
/// heard the release.
fn plugin_key(
    state: &Shared,
    host: Option<&Host>,
    links: &Links,
    handle: Handle,
    hit: &KeyHit,
    pressed: bool,
) {
    let (Some(host), Some(link)) = (host, links.get(&handle)) else {
        return;
    };
    let mut s = lock(state);
    let context = &hit.context;
    let Some((plugin, states, automatic, running)) =
        s.catalog.action(&hit.config.action).map(|(p, a)| {
            let running = p.status == Status::Running;
            (p.id.clone(), a.states.len(), a.automatic_states, running)
        })
    else {
        return;
    };
    if pressed && !running {
        s.mark_key(context, plugins::Mark::Alert);
    }
    let mut instance = s.instance(context, &hit.config);
    instance.device = protocol::device_id(&link.serial);
    host.send(
        &plugin,
        instance.event(if pressed { "keyDown" } else { "keyUp" }),
    );
    if !pressed && automatic && states > 1 {
        let key = s.plugin_key(context, states);
        key.state = (key.state + 1) % states;
    }
}

/// Presses or releases a plugin action on behalf of its Multi Action or Key
/// Logic key.
fn plugin_step(
    state: &Shared,
    host: Option<&Host>,
    links: &Links,
    handle: Handle,
    step: &Step,
    pressed: bool,
) {
    let (Some(host), Some(link)) = (host, links.get(&handle)) else {
        return;
    };
    let mut s = lock(state);
    let Some((plugin, states, automatic)) = s
        .catalog
        .action(&step.key.action)
        .map(|(p, a)| (p.id.clone(), a.states.len(), a.automatic_states))
    else {
        return;
    };
    let mut instance = s.instance(&step.context, &step.key);
    instance.device = protocol::device_id(&link.serial);
    host.send(
        &plugin,
        instance.event(if pressed { "keyDown" } else { "keyUp" }),
    );
    if !pressed && automatic && states > 1 && !instance.in_multi_action {
        let key = s.plugin_key(&step.context, states);
        key.state = (key.state + 1) % states;
    }
}

/// What a Multi Action or Key Logic key needs from the runtime.
struct Tools<'a> {
    state: &'a Shared,
    actions: &'a Sender<Job>,
    host: Option<&'a Host>,
    links: &'a Links,
    results: &'a Sender<Msg>,
}

/// A press of a Multi Action key cancels its run; a release starts one. Key
/// Logic keys work out which press this was.
fn group_key(tools: &Tools, groups: &mut Groups, handle: Handle, hit: KeyHit, pressed: bool) {
    let context = hit.context.clone();
    if hit.config.action == actions::KEY_LOGIC {
        key_logic(tools, groups, handle, hit, pressed);
    } else if pressed {
        if let Some(run) = groups.runs.get(&context) {
            let _ = run.send(());
            groups.cancelling.insert(context);
        }
    } else if !groups.cancelling.remove(&context) && !groups.runs.contains_key(&context) {
        start_run(tools, groups, handle, &hit);
    }
}

fn start_run(tools: &Tools, groups: &mut Groups, handle: Handle, hit: &KeyHit) {
    let Some((list, members)) = sequence::chosen(&hit.config) else {
        lock(tools.state).mark_key(&hit.context, plugins::Mark::Alert);
        return;
    };
    let mut s = lock(tools.state);
    // An Alert from an earlier run says nothing about this one.
    if let Some(key) = s.plugin_keys.get_mut(&hit.context) {
        key.mark = None;
    }
    let steps = members
        .into_iter()
        .filter_map(|i| {
            let key = hit.config.groups.get(list)?.get(i)?.clone();
            Some(Step {
                plugin: s.catalog.action(&key.action).is_some(),
                context: format!("{}.{list}.{i}", hit.context),
                key,
            })
        })
        .collect();
    let gate = s.gate.clone();
    drop(s);
    let results = tools.results.clone();
    if let Some(run) = sequence::start(steps, handle, hit.context.clone(), results, gate) {
        if let Some(source) = &hit.exit {
            groups.exits.insert(hit.context.clone(), source.clone());
        }
        groups.runs.insert(hit.context.clone(), run);
    }
}

fn finish_group_run(
    state: &Shared,
    groups: &mut Groups,
    context: &str,
    cancelled: bool,
    now: Instant,
) {
    groups.runs.remove(context);
    let mut s = lock(state);
    if let Some(source) = groups.exits.remove(context)
        && !cancelled
    {
        s.arm_folder_exit(source, now);
    }
    s.finish_run(context, cancelled);
}

fn key_logic(tools: &Tools, groups: &mut Groups, handle: Handle, hit: KeyHit, pressed: bool) {
    let now = Instant::now();
    let pending = groups
        .presses
        .entry(hit.context.clone())
        .or_insert_with(|| Pending {
            press: Press::default(),
            handle,
            key: hit.config,
            exit: hit.exit.clone(),
        });
    if pressed {
        pending.exit = hit.exit;
    }
    let slot = if pressed {
        pending.press.down(now)
    } else {
        let held = pending.press.take_down();
        if let Some(slot) = held {
            release_slot(tools, handle, &pending.key, &hit.context, slot);
            if let Some(source) = pending.exit.clone() {
                lock(tools.state).arm_folder_exit(source, now);
            }
        }
        pending.press.up(now)
    };
    if let Some(slot) = slot {
        let key = pending.key.clone();
        let exit = pending.exit.clone();
        trigger(tools, groups, handle, &key, &hit.context, slot, exit);
    }
    if groups
        .presses
        .get(&hit.context)
        .is_some_and(|p| p.press.idle())
    {
        groups.presses.remove(&hit.context);
    }
}

fn member_step(state: &Shared, key: &KeyConfig, context: &str, slot: usize) -> Option<Step> {
    let member = key.groups.get(slot)?.first()?.clone();
    Some(Step {
        plugin: lock(state).catalog.action(&member.action).is_some(),
        context: plugins::member_context_of(context, slot, 0),
        key: member,
    })
}

/// Runs a Key Logic slot. A single press taps its action; the others hold it
/// until the key comes up. An empty slot shows an alert.
fn trigger(
    tools: &Tools,
    groups: &mut Groups,
    handle: Handle,
    key: &KeyConfig,
    context: &str,
    slot: usize,
    exit: Option<folder_exit::Source>,
) {
    let Some(mut step) = member_step(tools.state, key, context, slot) else {
        lock(tools.state).mark_key(context, plugins::Mark::Alert);
        if let Some(pending) = groups.presses.get_mut(context) {
            pending.press.take_down();
        }
        return;
    };
    let gate = lock(tools.state).gate.clone();
    if slot == sequence::SINGLE {
        step.key.delays = Some(deckly_core::ActionDelays {
            press: sequence::TAP,
            next: deckly_core::ActionDelays::MIN,
        });
        if let Some(run) = sequence::start(
            vec![step],
            handle,
            context.to_owned(),
            tools.results.clone(),
            gate,
        ) {
            if let Some(source) = exit {
                groups.exits.insert(context.to_owned(), source);
            }
            groups.runs.insert(context.to_owned(), run);
        }
    } else if gate.blocks(&step.key.action) {
        // Its release must not reach a plugin that never heard the press.
        if let Some(pending) = groups.presses.get_mut(context) {
            pending.press.take_down();
        }
    } else if step.plugin {
        plugin_step(tools.state, tools.host, tools.links, handle, &step, true);
    } else {
        let _ = tools
            .actions
            .send((handle, context.to_owned(), step.key, Run::Press));
    }
}

fn release_slot(tools: &Tools, handle: Handle, key: &KeyConfig, context: &str, slot: usize) {
    if let Some(step) = member_step(tools.state, key, context, slot)
        && step.plugin
    {
        plugin_step(tools.state, tools.host, tools.links, handle, &step, false);
    }
}

/// Decides Key Logic presses whose time ran out; returns whether any was.
fn press_timers(tools: &Tools, groups: &mut Groups) -> bool {
    let now = Instant::now();
    let due: Vec<_> = groups
        .presses
        .iter_mut()
        .filter_map(|(context, p)| {
            let slot = p.press.tick(now)?;
            Some((
                context.clone(),
                p.handle,
                p.key.clone(),
                slot,
                p.exit.clone(),
            ))
        })
        .collect();
    groups.presses.retain(|_, p| !p.press.idle());
    let fired = !due.is_empty();
    for (context, handle, key, slot, exit) in due {
        trigger(tools, groups, handle, &key, &context, slot, exit);
    }
    fired
}

/// Tells a plugin that just registered about the devices and its keys.
fn plugin_started(state: &Shared, host: &Host, links: &Links, plugin: &str) {
    let s = lock(state);
    for d in &s.devices {
        host.send(
            plugin,
            protocol::device_did_connect(&plugins::device_info(&s, d)),
        );
    }
    drop(s);
    let keys = links.values().flat_map(|l| l.shown.iter().flatten());
    let members = links.values().flat_map(|l| l.members.values());
    for shown in keys.chain(members) {
        if shown.plugin == plugin {
            host.send(plugin, shown.instance.event("willAppear"));
        }
    }
}

/// Tells plugins when actions inside shown keys appear and disappear; they
/// expect that before a Multi Action presses them.
fn update_members(host: Option<&Host>, link: &mut Link, new: HashMap<String, Shown>) {
    if let Some(host) = host {
        for (context, old) in &link.members {
            if new.get(context).is_none_or(|n| n.plugin != old.plugin) {
                host.send(&old.plugin, old.instance.event("willDisappear"));
            }
        }
        for (context, n) in &new {
            if link
                .members
                .get(context)
                .is_none_or(|o| o.plugin != n.plugin)
            {
                host.send(&n.plugin, n.instance.event("willAppear"));
            }
        }
    }
    link.members = new;
}

/// Tells plugins when their keys appear, disappear or get a new title.
fn update_shown(host: Option<&Host>, slot: &mut Option<Shown>, new: Option<Shown>) {
    if let Some(host) = host {
        match (slot.as_ref(), new.as_ref()) {
            (Some(old), Some(n)) if same_instance(old, n) => {
                if old.title != n.title || old.style != n.style {
                    let align = match n.style.align {
                        deckly_core::TitleAlign::Top => "top",
                        deckly_core::TitleAlign::Middle => "middle",
                        deckly_core::TitleAlign::Bottom => "bottom",
                    };
                    let params = deckly_plugin_host::TitleParameters {
                        family: &n.style.font,
                        size: n.style.size,
                        bold: n.style.bold,
                        italic: n.style.italic,
                        underline: n.style.underline,
                        show: n.style.show,
                        align,
                        color: n.style.color,
                    };
                    let msg = n.instance.title_parameters(&n.title, &params);
                    host.send(&n.plugin, msg);
                }
            }
            _ => {
                if let Some(old) = slot.as_ref() {
                    host.send(&old.plugin, old.instance.event("willDisappear"));
                }
                if let Some(n) = new.as_ref() {
                    host.send(&n.plugin, n.instance.event("willAppear"));
                }
            }
        }
    }
    *slot = new;
}

/// Whether a key shows the same plugin instance as before: its plugin then
/// hears no willDisappear/willAppear. A pinned key keeps its context on every
/// page and folder of its profile, so moving between them is no change.
fn same_instance(old: &Shown, new: &Shown) -> bool {
    old.instance.context == new.instance.context
        && old.instance.action == new.instance.action
        && old.instance.device == new.instance.device
}

/// When the next awake device should fall asleep, if any should.
fn next_sleep(state: &Shared, links: &Links) -> Option<Instant> {
    let s = lock(state);
    links
        .values()
        .filter(|l| l.enabled && !l.asleep)
        .filter_map(|l| {
            let idle = sleep_after(&s.settings, &l.serial)?;
            Some(l.active_at + idle)
        })
        .min()
}

/// How long the event loop waits for the next message: until a device should
/// sleep, until a plugin's Alert/OK mark ends, until a Key Logic press
/// or a long press is decided, until the foreground has settled, or until a folder's countdown
/// moves on. Animated keys add their next frame to this.
fn next_wake(state: &Shared, links: &Links, groups: &Groups) -> Option<Instant> {
    let sleep = next_sleep(state, links);
    let s = lock(state);
    sleep
        .into_iter()
        .chain(s.next_mark_end())
        .chain(s.follower.deadline())
        .chain(s.folder_exit.deadline())
        .chain(s.timers.next_wake(Instant::now(), |handle, context| {
            links
                .get(&handle)
                .is_some_and(|l| l.enabled && !l.asleep && s.shows(&l.serial, context))
        }))
        // A hidden ring has nothing to redraw.
        .chain(
            s.settings
                .feedback_marks
                .folder_exit
                .visible
                .then(|| s.folder_exit.next_frame(Instant::now()))
                .flatten(),
        )
        .chain(groups.presses.values().filter_map(|p| p.press.deadline()))
        .chain(groups.undecided.values().map(|u| u.since + sequence::HOLD))
        .chain(
            links
                .values()
                .filter_map(|l| l.guard.deadline(Instant::now())),
        )
        .min()
}

/// Puts devices idle for longer than Sleep After to sleep.
fn fall_asleep(state: &Shared, devices: &DeviceManager, links: &mut Links) {
    let idle: Vec<Handle> = {
        let s = lock(state);
        links
            .iter()
            .filter(|(_, link)| {
                sleep_after(&s.settings, &link.serial).is_some_and(|idle| {
                    link.enabled && !link.asleep && link.active_at.elapsed() >= idle
                })
            })
            .map(|(&handle, _)| handle)
            .collect()
    };
    put_to_sleep(state, devices, links, idle);
}

/// Puts devices to sleep: their screensaver is shown if they have one,
/// else the backlight goes off.
fn put_to_sleep(state: &Shared, devices: &DeviceManager, links: &mut Links, handles: Vec<Handle>) {
    let sleepers: Vec<(Handle, Option<std::path::PathBuf>)> = {
        let s = lock(state);
        handles
            .into_iter()
            .filter_map(|h| {
                let serial = &links.get(&h)?.serial;
                Some((h, s.settings.device(serial).screensaver))
            })
            .collect()
    };
    // Pictures are decoded without holding the lock.
    for (handle, screensaver) in sleepers {
        let Some(link) = links.get_mut(&handle) else {
            continue;
        };
        link.asleep = true;
        let keys = screensaver.map(|path| render::screensaver_keys(&path, link.model));
        match keys {
            Some(Ok(keys)) => {
                let count = link.model.key_count();
                for (index, img) in keys.into_iter().enumerate() {
                    // index < key_count, which is a u8.
                    let physical = link.orientation.map_key(index as u8, count);
                    let image = render::encode_key(img, link.model, link.orientation);
                    devices.set_image(handle, physical, image);
                }
                link.forget_images();
                link.screensaver = true;
            }
            other => {
                if let Some(Err(e)) = other {
                    lock(state).notify(format!("Cannot show screensaver: {e}"));
                }
                devices.set_brightness(handle, 0);
            }
        }
    }
}

/// Encodes a standby picture for the device and stores it there.
fn store_standby(
    state: &Shared,
    devices: &DeviceManager,
    links: &Links,
    serial: &str,
    image: &RgbaImage,
) {
    let Some((&handle, link)) = links.iter().find(|(_, l)| l.serial == serial) else {
        lock(state).notify("Standby image: the device is not connected");
        return;
    };
    match render::standby_jpeg(image, link.model) {
        Ok(jpeg) => {
            devices.set_standby_image(handle, jpeg);
            let mut s = lock(state);
            let name = s
                .devices
                .iter()
                .find(|d| d.handle == handle)
                .map(|d| s.device_name(d))
                .unwrap_or_else(|| link.model.name.to_owned());
            s.notify(format!("Standby image sent to {name}"));
        }
        Err(e) => lock(state).notify(format!("Standby image: {e}")),
    }
}

fn sleep_after(settings: &Settings, serial: &str) -> Option<Duration> {
    let minutes = settings.device(serial).sleep_minutes;
    (minutes > 0).then(|| Duration::from_secs(u64::from(minutes) * 60))
}

/// Runs actions off the runtime thread: opening a program can take a while
/// and must not delay key images or other key presses. The gate is asked here
/// too, for the computer locking while an action waits in the queue.
fn start_action_worker(results: Sender<Msg>, gate: Gate) -> Sender<Job> {
    let (tx, rx) = channel::<Job>();
    let run = move || {
        while let Ok((handle, context, key, run)) = rx.recv() {
            if gate.blocks(&key.action) {
                continue;
            }
            let outcome = match run {
                Run::Press => actions::run(&key),
                Run::Hold => actions::run_held(&key),
            };
            if results
                .send(Msg::Outcome(handle, context, outcome))
                .is_err()
            {
                return;
            }
        }
    };
    if let Err(e) = std::thread::Builder::new()
        .name("deckly-actions".into())
        .spawn(run)
    {
        eprintln!("deckly: cannot start action thread: {e}");
    }
    tx
}

fn apply_outcome(
    state: &Shared,
    devices: &DeviceManager,
    handle: Handle,
    context: &str,
    result: Result<Outcome, String>,
) {
    let mut s = lock(state);
    let Some(serial) = s.device(handle).map(|d| d.serial.clone()) else {
        return;
    };
    let Some((profile_id, page, pages, mut path)) = s
        .assigned(&serial)
        .map(|p| (p.id.clone(), s.page(p), p.pages.len(), s.folder_path(p)))
    else {
        return;
    };
    // Page actions leave any open folder for the page they go to.
    let go_to_page = |s: &mut State, n: usize| {
        s.set_folder_path(&profile_id, Vec::new());
        s.set_page(&profile_id, n);
    };
    match result {
        // Sleep is handled by the runtime loop, which owns the device links,
        // and so is a request, which reports back later.
        Ok(Outcome::Done | Outcome::Sleep | Outcome::Request(_)) => {}
        Ok(Outcome::NextPage) => go_to_page(&mut s, (page + 1) % pages.max(1)),
        Ok(Outcome::PreviousPage) => go_to_page(
            &mut s,
            page.checked_sub(1).unwrap_or(pages.saturating_sub(1)),
        ),
        Ok(Outcome::GoToPage(n)) => go_to_page(&mut s, n),
        Ok(Outcome::OpenFolder(id)) => {
            let exists = s
                .profile(&profile_id)
                .is_some_and(|p| p.folder(&id).is_some());
            if exists && path.len() < MAX_FOLDER_DEPTH {
                path.push(id);
                s.set_folder_path(&profile_id, path);
            } else {
                s.fail(context, "Folder: this folder cannot be opened");
            }
        }
        Ok(Outcome::ParentFolder) => {
            path.pop();
            s.set_folder_path(&profile_id, path);
        }
        Ok(Outcome::SwitchProfile(id)) => {
            if s.profile(&id).is_some() {
                s.assign(&serial, id);
            } else {
                s.fail(context, "Switch Profile: that profile no longer exists");
            }
        }
        Ok(Outcome::NextProfile) => {
            // The only profile for this model stays.
            if let Some(id) = s.next_profile(&profile_id) {
                s.assign(&serial, id);
            }
        }
        Ok(Outcome::Brightness(change)) => {
            let prefs = s.settings.device_mut(&serial);
            prefs.brightness = change.apply(prefs.brightness);
            let brightness = prefs.brightness;
            devices.set_brightness(handle, brightness);
            s.save_settings();
        }
        Err(e) => s.fail(context, e),
    }
}

/// A key's configuration and what it shows besides, as sent to a device.
struct KeyView {
    key: Option<KeyConfig>,
    live: Live,
    overlay: Option<Overlay>,
    shown: Option<Shown>,
    /// What a confirmation screen shows in place of the key.
    cover: Option<Cover>,
}

/// A key of a confirmation screen other than the protected key itself.
#[derive(Clone, Copy)]
enum Cover {
    Answer(Answer),
    /// Blank and inert while the screen is up.
    Blank,
}

/// What a confirmation screen puts on the key at `index`, if anything.
fn cover(screen: Option<protect::Screen>, index: u8) -> Option<Cover> {
    let screen = screen.filter(|s| s.origin != index)?;
    let layout = screen.layout;
    Some(if index == layout.yes {
        Cover::Answer(Answer::Yes)
    } else if index == layout.no {
        Cover::Answer(Answer::No)
    } else if index == layout.back {
        Cover::Answer(Answer::Back(screen.left))
    } else {
        Cover::Blank
    })
}

/// The plugin actions inside a key.
fn member_views(
    s: &State,
    page: &str,
    index: u8,
    key: &KeyConfig,
    device: &str,
) -> Vec<(String, Shown)> {
    let mut views = Vec::new();
    for (l, list) in key.groups.iter().enumerate() {
        for (i, member) in list.iter().enumerate() {
            let Some((plugin, _)) = s.catalog.action(&member.action) else {
                continue;
            };
            let context = plugins::member_context(page, index, l, i);
            let mut instance = s.instance(&context, member);
            instance.device = device.to_owned();
            views.push((
                context,
                Shown {
                    plugin: plugin.id.clone(),
                    instance,
                    title: member.title.clone(),
                    style: TitleStyle::default(),
                },
            ));
        }
    }
    views
}

/// What one device shows: its keys, the plugin actions inside them, the
/// wallpaper of its page, and whether a confirmation screen covers it.
type DeviceWork = (
    Handle,
    Vec<KeyView>,
    HashMap<String, Shown>,
    Option<Wallpaper>,
    bool,
);

fn refresh(
    state: &Shared,
    devices: &DeviceManager,
    renderer: &mut Renderer,
    links: &mut Links,
    host: Option<&Host>,
) {
    // Collect the work under the lock, render without it.
    let mut work: Vec<DeviceWork> = Vec::new();
    {
        let s = lock(state);
        renderer.title_defaults = s.settings.title_style.clone();
        renderer.key_press = s.settings.key_press;
        renderer.marks.clone_from(&s.settings.feedback_marks);
        let now = Instant::now();
        for d in &s.devices {
            // A screensaver keeps its keys until the device wakes.
            let Some(link) = links.get(&d.handle).filter(|l| l.enabled && !l.screensaver) else {
                continue;
            };
            let screen = link.guard.screen(now);
            let look = link.guard.look(now);
            let profile = s.assigned(&d.serial);
            let page = profile
                .and_then(|p| s.shown(p))
                .cloned()
                .unwrap_or_default();
            let live = profile.map(|p| s.live(p)).unwrap_or_default();
            let device_id = protocol::device_id(&d.serial);
            // Each key as the device shows it, with the page that keeps it.
            let shown: BTreeMap<u8, (String, KeyConfig)> = match profile {
                Some(p) => p
                    .shown_keys(&page)
                    .into_iter()
                    .map(|(i, k)| (i, (k.page.id.clone(), k.key.clone())))
                    .collect(),
                None => page
                    .keys
                    .iter()
                    .map(|(&i, k)| (i, (page.id.clone(), k.clone())))
                    .collect(),
            };
            let members = shown
                .iter()
                .flat_map(|(&k, (owner, key))| member_views(&s, owner, k, key, &device_id))
                .collect();
            let keys = (0..d.model.key_count())
                .map(|k| {
                    let pressed = s.pressed.contains(&(d.handle, k));
                    let (owner, key) = match shown.get(&k) {
                        Some((owner, key)) => (owner.as_str(), Some(key.clone())),
                        None => (page.id.as_str(), None),
                    };
                    let context = plugins::context(owner, k);
                    let overlay = key.as_ref().and_then(|c| s.overlay(&context, c));
                    // From here on the key as it looks in its state.
                    let state = overlay.as_ref().map_or(0, |o| o.state);
                    let key = key.map(|c| c.in_state(state).into_owned());
                    let timer = key
                        .as_ref()
                        .filter(|_| !link.asleep)
                        .and_then(|c| s.timer_display(d.handle, &context, c, now));
                    let shown = key.as_ref().filter(|_| overlay.is_some()).and_then(|c| {
                        let (plugin, _) = s.catalog.action(&c.action)?;
                        let mut instance = s.instance(&context, c);
                        instance.device = device_id.clone();
                        Some(Shown {
                            plugin: plugin.id.clone(),
                            instance,
                            title: c.title.clone(),
                            style: renderer.title_style(c),
                        })
                    });
                    KeyView {
                        key,
                        live: Live {
                            pressed,
                            timer,
                            guard: look.filter(|&(i, _)| i == k).map(|(_, l)| l),
                            ..live
                        },
                        overlay,
                        shown,
                        cover: cover(screen, k),
                    }
                })
                .collect();
            let global = s.settings.wallpaper.as_ref();
            let wallpaper = match profile {
                Some(p) => p.wallpaper_of(&page, global),
                None => {
                    resolve_wallpaper(global, WallpaperChoice::Inherit, page.wallpaper_choice())
                }
            }
            .map(|(w, _)| w.clone());
            work.push((d.handle, keys, members, wallpaper, screen.is_some()));
        }
    }
    // Only keys refreshed now may ask for the next frame.
    for link in links.values_mut() {
        link.next_frame = None;
    }
    let now = Instant::now();
    for (handle, keys, members, wallpaper, covered) in work {
        let Some(link) = links.get_mut(&handle) else {
            continue;
        };
        // Under a confirmation screen the page stays as its plugins know it.
        if !covered {
            update_members(host, link, members);
        }
        let count = link.model.key_count();
        for (index, view) in keys.into_iter().enumerate() {
            if !covered && let Some(slot) = link.shown.get_mut(index) {
                update_shown(host, slot, view.shown);
            }
            // index < key_count, which is a u8.
            let physical = link.orientation.map_key(index as u8, count);
            let backdrop = wallpaper.as_ref().map(|wallpaper| render::Backdrop {
                wallpaper,
                model: link.model,
                // index < key_count, which is a u8.
                index: index as u8,
            });
            if let Some(cover) = view.cover {
                // Blank keys show the wallpaper as an empty key does.
                let (hash, answer) = match cover {
                    Cover::Answer(a) => (renderer.answer_hash(a, backdrop), Some(a)),
                    Cover::Blank => (
                        renderer.key_hash_on(None, Live::default(), None, backdrop),
                        None,
                    ),
                };
                let Some(slot) = link.sent.get_mut(index) else {
                    continue;
                };
                if *slot != Some(hash) {
                    *slot = Some(hash);
                    let image = match answer {
                        Some(a) => renderer.answer_image(a, link.model, link.orientation, backdrop),
                        None => renderer.device_image_on(
                            None,
                            Live::default(),
                            None,
                            link.model,
                            link.orientation,
                            backdrop,
                        ),
                    };
                    devices.set_image(handle, physical, image);
                }
                continue;
            }
            let (key, overlay) = (view.key, view.overlay);
            // A sleeping device shows nothing; its keys stand still.
            let (live, next) = if link.asleep {
                (view.live, None)
            } else {
                renderer.animate(key.as_ref(), view.live, now)
            };
            if let Some(next) = next {
                link.next_frame = Some(link.next_frame.map_or(next, |n| n.min(next)));
            }
            let hash = renderer.key_hash_on(key.as_ref(), live, overlay.as_ref(), backdrop);
            let Some(slot) = link.sent.get_mut(index) else {
                continue;
            };
            if *slot == Some(hash) {
                continue;
            }
            *slot = Some(hash);
            let image = renderer.device_image_on(
                key.as_ref(),
                live,
                overlay.as_ref(),
                link.model,
                link.orientation,
                backdrop,
            );
            devices.set_image(handle, physical, image);
        }
    }
}

/// How long a notice stays visible in the editor.
pub const NOTICE_TIME: Duration = Duration::from_secs(6);

/// Presses and releases a key of a device that is not there, and runs what is
/// on it to its end.
#[cfg(test)]
pub fn press(
    state: &Shared,
    host: &Host,
    device: &ConnectedDevice,
    key: u8,
) -> Result<(), RecvTimeoutError> {
    let devices = DeviceManager::disabled();
    let mut links = Links::from([(device.handle, Link::new(device))]);
    let mut groups = Groups::default();
    let (actions, _jobs) = channel();
    let (results, steps) = channel();
    for pressed in [true, false] {
        let hit = key_event(state, &devices, &mut links, device.handle, key, pressed);
        let tools = Tools {
            state,
            actions: &actions,
            host: Some(host),
            links: &links,
            results: &results,
        };
        dispatch(&tools, &mut groups, device.handle, hit, pressed);
    }
    while !groups.runs.is_empty() {
        match steps.recv_timeout(Duration::from_secs(20))? {
            Msg::PluginStep {
                handle,
                step,
                pressed,
            } => plugin_step(state, Some(host), &links, handle, &step, pressed),
            Msg::RunDone { context, .. } => {
                groups.runs.remove(&context);
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tray_lists_the_profiles_of_each_device() {
        let first = Profile::new("First", DeviceKind::Mk2);
        let second = Profile::new("Second", DeviceKind::Mk2);
        let other_model = Profile::new("Mini", DeviceKind::Mini);
        let (first_id, second_id) = (first.id.clone(), second.id.clone());
        let model = first.model();
        let mut state = State::new(vec![first, second, other_model], Settings::default());
        assert!(state.tray_devices().is_empty());
        state.devices.push(ConnectedDevice {
            handle: 1,
            model,
            serial: "S1".into(),
            firmware: None,
        });
        state
            .settings
            .assignments
            .insert("S1".into(), second_id.clone());
        let devices = state.tray_devices();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].serial, "S1");
        assert_eq!(devices[0].name, model.name);
        assert_eq!(
            devices[0].profiles,
            vec![
                (first_id, "First".to_owned()),
                (second_id.clone(), "Second".to_owned())
            ]
        );
        assert_eq!(devices[0].active, Some(second_id));
    }

    struct Bench {
        state: Shared,
        actions: Sender<Job>,
        actions_rx: std::sync::mpsc::Receiver<Job>,
        results: Sender<Msg>,
        results_rx: std::sync::mpsc::Receiver<Msg>,
        links: Links,
        groups: Groups,
    }

    impl Bench {
        fn new() -> Self {
            let (actions, actions_rx) = channel();
            let (results, results_rx) = channel();
            Self {
                state: Arc::new(Mutex::new(State::new(Vec::new(), Settings::default()))),
                actions,
                actions_rx,
                results,
                results_rx,
                links: Links::new(),
                groups: Groups::default(),
            }
        }

        fn key(&mut self, config: &KeyConfig, pressed: bool) {
            let tools = Tools {
                state: &self.state,
                actions: &self.actions,
                host: None,
                links: &self.links,
                results: &self.results,
            };
            let hit = KeyHit {
                config: config.clone(),
                index: 0,
                plugin: false,
                context: "p.0".into(),
                exit: None,
            };
            group_key(&tools, &mut self.groups, 1, hit, pressed);
        }
    }

    #[test]
    fn a_release_starts_a_run_and_a_press_cancels_it() {
        let mut bench = Bench::new();
        let mut key = KeyConfig::new(actions::MULTI_ACTION, json!({}));
        key.groups[0].push(KeyConfig::new(actions::DELAY, json!({"delay": 60_000})));
        bench.key(&key, true);
        assert!(bench.groups.runs.is_empty());
        bench.key(&key, false);
        assert!(bench.groups.runs.contains_key("p.0"));
        bench.key(&key, true);
        // The release of the cancelling press starts nothing.
        bench.key(&key, false);
        assert!(bench.groups.cancelling.is_empty());
        assert!(matches!(
            bench.results_rx.recv(),
            Ok(Msg::RunDone {
                cancelled: true,
                ..
            })
        ));
    }

    #[test]
    fn an_empty_multi_action_shows_an_alert() {
        let mut bench = Bench::new();
        let key = KeyConfig::new(actions::MULTI_ACTION, json!({}));
        bench.key(&key, true);
        bench.key(&key, false);
        assert!(bench.groups.runs.is_empty());
        let s = lock(&bench.state);
        assert_eq!(
            s.overlay("p.0", &key).and_then(|o| o.mark),
            Some(plugins::Mark::Alert)
        );
    }

    #[test]
    fn a_failed_action_shows_an_alert_on_any_kind_of_key() {
        let (state, devices, _) = one_device(Settings::default());
        {
            let mut s = lock(&state);
            let (id, model) = (s.profiles[0].id.clone(), s.profiles[0].model());
            s.devices.push(ConnectedDevice {
                handle: 1,
                model,
                serial: "S1".into(),
                firmware: None,
            });
            s.settings.assignments.insert("S1".into(), id);
        }
        let empty_url = KeyConfig::new(actions::WEBSITE, json!({"url": "https://"}));
        let gone = KeyConfig::new(actions::SWITCH_PROFILE, json!({"profile": "gone"}));
        let empty_text = KeyConfig::new(actions::TEXT, json!({}));
        for (context, key) in [("p.0", empty_url), ("p.1", gone), ("p.2", empty_text)] {
            apply_outcome(&state, &devices, 1, context, actions::run(&key));
            let mut s = lock(&state);
            assert_eq!(
                s.overlay(context, &key).and_then(|o| o.mark),
                Some(plugins::Mark::Alert)
            );
            assert!(s.notice.take().is_some());
        }
        // A key that worked shows nothing.
        let fine = KeyConfig::new(actions::NEXT_PAGE, json!({}));
        apply_outcome(&state, &devices, 1, "p.3", actions::run(&fine));
        assert!(lock(&state).overlay("p.3", &fine).is_none());
    }

    #[test]
    fn a_run_with_a_failed_step_ends_on_an_alert_until_the_next_run() {
        let mut bench = Bench::new();
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        let mut key = KeyConfig::new(actions::MULTI_ACTION, json!({}));
        key.groups[0].push(KeyConfig::new(actions::NEXT_PAGE, json!({})));
        profile.pages[0].keys.insert(0, key.clone());
        let context = plugins::context(&profile.pages[0].id, 0);
        lock(&bench.state).profiles.push(profile);
        let mark = |state: &Shared| lock(state).overlay(&context, &key).and_then(|o| o.mark);
        lock(&bench.state).fail(&context, "step failed");
        lock(&bench.state).finish_run(&context, false);
        assert_eq!(mark(&bench.state), Some(plugins::Mark::Alert));
        let tools = Tools {
            state: &bench.state,
            actions: &bench.actions,
            host: None,
            links: &bench.links,
            results: &bench.results,
        };
        let hit = KeyHit {
            config: key.clone(),
            index: 0,
            plugin: false,
            context: context.clone(),
            exit: None,
        };
        start_run(&tools, &mut bench.groups, 1, &hit);
        assert_eq!(mark(&bench.state), None);
        lock(&bench.state).finish_run(&context, false);
        assert_eq!(mark(&bench.state), Some(plugins::Mark::Ok));
    }

    #[test]
    fn marks_last_as_long_as_the_settings_say() {
        let mut settings = Settings::default();
        settings.feedback_marks.failure.duration_ms = 4000;
        settings.feedback_marks.success.duration_ms = 250;
        let mut s = State::new(Vec::new(), settings);
        let before = Instant::now();
        s.mark_key("p.0", plugins::Mark::Alert);
        s.mark_key("p.1", plugins::Mark::Ok);
        let after = Instant::now();
        let until = |s: &State, context: &str| s.plugin_keys[context].mark.map(|(_, t)| t);
        let alert = until(&s, "p.0").unwrap();
        let ok = until(&s, "p.1").unwrap();
        assert!(alert >= before + Duration::from_millis(4000));
        assert!(alert <= after + Duration::from_millis(4000));
        assert!(ok >= before + Duration::from_millis(250));
        assert!(ok <= after + Duration::from_millis(250));
        assert_eq!(s.next_mark_end(), Some(ok));
        // Hidden marks wait for nothing.
        s.settings.feedback_marks.success.visible = false;
        assert_eq!(s.next_mark_end(), Some(alert));
        s.settings.feedback_marks.failure.visible = false;
        assert_eq!(s.next_mark_end(), None);
    }

    #[test]
    fn a_hidden_failure_mark_still_ends_a_run_as_failed() {
        let mut settings = Settings::default();
        settings.feedback_marks.failure.visible = false;
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        let mut key = KeyConfig::new(actions::MULTI_ACTION, json!({}));
        key.groups[0].push(KeyConfig::new(actions::NEXT_PAGE, json!({})));
        profile.pages[0].keys.insert(0, key.clone());
        let context = plugins::context(&profile.pages[0].id, 0);
        let mut s = State::new(vec![profile], settings);
        s.fail(&context, "step failed");
        s.notice = None;
        s.finish_run(&context, false);
        // Recorded, not a success, and drawn as nothing.
        let overlay = s.overlay(&context, &key);
        assert_eq!(
            overlay.as_ref().and_then(|o| o.mark),
            Some(plugins::Mark::Alert)
        );
        let mut r = Renderer::new();
        r.marks = s.settings.feedback_marks.clone();
        assert!(r.shown_mark(overlay.as_ref()).is_none());
    }

    #[test]
    fn key_logic_runs_the_action_of_a_double_press() {
        let mut bench = Bench::new();
        let mut key = KeyConfig::new(actions::KEY_LOGIC, json!({}));
        key.groups[sequence::DOUBLE].push(KeyConfig::new(actions::NEXT_PAGE, json!({})));
        for pressed in [true, false, true] {
            bench.key(&key, pressed);
        }
        let (_, _, member, _) = bench.actions_rx.try_recv().unwrap();
        assert_eq!(member.action, actions::NEXT_PAGE);
        bench.key(&key, false);
        assert!(bench.groups.presses.is_empty());
        assert!(bench.groups.runs.is_empty());
    }

    fn hit(action: &str) -> KeyHit {
        KeyHit {
            config: KeyConfig::new(action, json!({})),
            index: 0,
            plugin: false,
            context: "p.0".into(),
            exit: None,
        }
    }

    fn one_device(settings: Settings) -> (Shared, DeviceManager, Links) {
        let profile = Profile::new("Test", DeviceKind::Mk2);
        let info = ConnectedDevice {
            handle: 1,
            model: profile.model(),
            serial: "S1".into(),
            firmware: None,
        };
        let state = Arc::new(Mutex::new(State::new(vec![profile], settings)));
        let links = Links::from([(1, Link::new(&info))]);
        (state, DeviceManager::disabled(), links)
    }

    /// A device on `Home` with a `Game` profile that lists game.exe.
    fn following_device(settings: Settings) -> (Shared, Links, String, String) {
        let (state, _, links) = one_device(settings);
        let mut game = Profile::new("Game", DeviceKind::Mk2);
        game.applications
            .push(deckly_core::AppRule::new("Game", "game.exe"));
        let game_id = game.id.clone();
        let mut s = lock(&state);
        let home = s.profiles[0].id.clone();
        s.profiles.push(game);
        s.settings.assignments.insert("S1".into(), home.clone());
        drop(s);
        (state, links, home, game_id)
    }

    /// Reports an application as settled already.
    fn reach_foreground(state: &Shared, program: &str) {
        let now = Instant::now();
        let then = now.checked_sub(crate::auto_switch::SETTLE).unwrap_or(now);
        lock(state)
            .follower
            .report(vec![format!("C:\\Apps\\{program}")], then);
    }

    fn showing(state: &Shared) -> Option<String> {
        lock(state).assigned("S1").map(|p| p.id.clone())
    }

    #[test]
    fn a_rule_shows_on_the_device_and_in_the_tray_without_being_saved() {
        let (state, links, home, game) = following_device(Settings::default());
        reach_foreground(&state, "game.exe");
        assert!(follow_window(&state, &links));
        assert_eq!(showing(&state).as_ref(), Some(&game));
        let mut s = lock(&state);
        assert_eq!(s.settings.assignments["S1"], home);
        assert_eq!(s.previous["S1"], home);
        s.devices.push(ConnectedDevice {
            handle: 1,
            model: links[&1].model,
            serial: "S1".into(),
            firmware: None,
        });
        assert_eq!(s.tray_devices()[0].active.as_ref(), Some(&game));
        drop(s);
        reach_foreground(&state, "other.exe");
        assert!(follow_window(&state, &links));
        assert_eq!(showing(&state).as_ref(), Some(&home));
        assert!(!follow_window(&state, &links), "nothing left to send");
    }

    #[test]
    fn a_switch_by_hand_ends_the_rule_and_stays() {
        let (state, links, home, game) = following_device(Settings::default());
        reach_foreground(&state, "game.exe");
        follow_window(&state, &links);
        lock(&state).choose("S1", home.clone());
        assert_eq!(showing(&state).as_ref(), Some(&home));
        assert_eq!(lock(&state).previous["S1"], game);
        reach_foreground(&state, "other.exe");
        assert!(!follow_window(&state, &links));
        assert_eq!(showing(&state).as_ref(), Some(&home));
    }

    #[test]
    fn a_sleeping_device_is_left_alone_and_catches_up_when_it_wakes() {
        let (state, mut links, home, game) = following_device(Settings::default());
        links.get_mut(&1).unwrap().asleep = true;
        reach_foreground(&state, "game.exe");
        assert!(!follow_window(&state, &links));
        assert_eq!(showing(&state).as_ref(), Some(&home));
        links.get_mut(&1).unwrap().asleep = false;
        assert!(follow_window(&state, &links));
        assert_eq!(showing(&state).as_ref(), Some(&game));
    }

    /// Also with the setting off, when devices stay awake on the lock screen.
    #[test]
    fn a_locked_computer_holds_devices_where_they_are() {
        let settings = Settings {
            lock_keys: false,
            ..Settings::default()
        };
        let (state, links, home, game) = following_device(settings);
        let gate = lock(&state).gate.clone();
        gate.set_locked(true);
        reach_foreground(&state, "game.exe");
        assert!(!follow_window(&state, &links));
        assert_eq!(showing(&state).as_ref(), Some(&home));
        gate.set_locked(false);
        assert!(!follow_window(&state, &links));
        reach_foreground(&state, "game.exe");
        assert!(follow_window(&state, &links));
        assert_eq!(showing(&state).as_ref(), Some(&game));
    }

    #[test]
    fn a_disabled_or_absent_device_is_left_alone() {
        let (state, mut links, home, _) = following_device(Settings::default());
        links.get_mut(&1).unwrap().enabled = false;
        reach_foreground(&state, "game.exe");
        assert!(!follow_window(&state, &links));
        assert!(!follow_window(&state, &Links::new()));
        assert_eq!(showing(&state).as_ref(), Some(&home));
    }

    #[test]
    fn the_setting_turns_following_off_and_back_on() {
        let (state, links, home, game) = following_device(Settings::default());
        reach_foreground(&state, "game.exe");
        follow_window(&state, &links);
        lock(&state).settings.switch_by_window = false;
        assert!(follow_window(&state, &links));
        assert_eq!(showing(&state).as_ref(), Some(&home));
        lock(&state).settings.switch_by_window = true;
        assert!(follow_window(&state, &links));
        assert_eq!(showing(&state).as_ref(), Some(&game));
    }

    #[test]
    fn a_shown_profile_that_is_gone_falls_back_to_the_choice() {
        let (state, links, home, game) = following_device(Settings::default());
        reach_foreground(&state, "game.exe");
        follow_window(&state, &links);
        let mut s = lock(&state);
        s.profiles.retain(|p| p.id != game);
        assert_eq!(s.assigned("S1").map(|p| p.id.clone()), Some(home));
    }

    #[test]
    fn locking_puts_devices_to_sleep_and_unlocking_wakes_them() {
        let (state, devices, mut links) = one_device(Settings::default());
        let gate = lock(&state).gate.clone();
        gate.set_locked(true);
        follow_lock(&state, &devices, &mut links);
        assert!(links[&1].asleep);
        gate.set_locked(false);
        follow_lock(&state, &devices, &mut links);
        assert!(!links[&1].asleep);
    }

    #[test]
    fn the_standby_look_gives_the_keys_back_on_unlocking() {
        let settings = Settings {
            lock_look: LockLook::Standby,
            ..Settings::default()
        };
        let (state, devices, mut links) = one_device(settings);
        links.get_mut(&1).unwrap().sent[0] = Some(7);
        let gate = lock(&state).gate.clone();
        gate.set_locked(true);
        follow_lock(&state, &devices, &mut links);
        assert!(links[&1].asleep && links[&1].screensaver);
        gate.set_locked(false);
        follow_lock(&state, &devices, &mut links);
        assert!(!links[&1].asleep && !links[&1].screensaver);
        // Its pictures were replaced, so they all go out again.
        assert_eq!(links[&1].sent[0], None);
    }

    #[test]
    fn a_press_does_not_wake_a_device_while_locked() {
        let (state, devices, mut links) = one_device(Settings::default());
        let gate = lock(&state).gate.clone();
        gate.set_locked(true);
        follow_lock(&state, &devices, &mut links);
        assert!(key_event(&state, &devices, &mut links, 1, 0, true).is_none());
        assert!(links[&1].asleep);
        // A release after unlocking leaves nothing behind.
        assert!(key_event(&state, &devices, &mut links, 1, 0, false).is_none());
    }

    #[test]
    fn a_device_asleep_before_the_lock_stays_asleep_after_it() {
        let (state, devices, mut links) = one_device(Settings::default());
        links.get_mut(&1).unwrap().asleep = true;
        let gate = lock(&state).gate.clone();
        gate.set_locked(true);
        follow_lock(&state, &devices, &mut links);
        gate.set_locked(false);
        follow_lock(&state, &devices, &mut links);
        assert!(links[&1].asleep);
        // Its first press wakes it as usual.
        assert!(key_event(&state, &devices, &mut links, 1, 0, true).is_none());
        assert!(!links[&1].asleep);
    }

    #[test]
    fn with_the_setting_off_locking_leaves_devices_awake() {
        let settings = Settings {
            lock_keys: false,
            ..Settings::default()
        };
        let (state, devices, mut links) = one_device(settings);
        lock(&state).gate.set_locked(true);
        follow_lock(&state, &devices, &mut links);
        assert!(!links[&1].asleep);
    }

    #[test]
    fn a_disabled_device_stays_out_of_the_lock() {
        let (state, devices, mut links) = one_device(Settings::default());
        links.get_mut(&1).unwrap().enabled = false;
        lock(&state).gate.set_locked(true);
        follow_lock(&state, &devices, &mut links);
        assert!(!links[&1].asleep);
    }

    #[test]
    fn settings_applied_while_locked_leave_the_device_asleep() {
        let (state, devices, mut links) = one_device(Settings::default());
        let gate = lock(&state).gate.clone();
        gate.set_locked(true);
        follow_lock(&state, &devices, &mut links);
        apply_settings(&state, &devices, &mut links);
        follow_lock(&state, &devices, &mut links);
        assert!(links[&1].asleep);
        gate.set_locked(false);
        follow_lock(&state, &devices, &mut links);
        assert!(!links[&1].asleep);
    }

    #[test]
    fn a_press_held_back_stays_held_back_through_its_release() {
        let gate = Gate::new(true);
        let mut held = HashSet::new();
        let plugin = hit("com.example.plugin");
        gate.set_locked(true);
        assert!(!admitted(&gate, &mut held, 1, &plugin, true));
        gate.set_locked(false);
        assert!(!admitted(&gate, &mut held, 1, &plugin, false));
        // Unlocked, the same key works in full again.
        assert!(admitted(&gate, &mut held, 1, &plugin, true));
        assert!(admitted(&gate, &mut held, 1, &plugin, false));
    }

    #[test]
    fn a_release_after_locking_still_reaches_a_press_heard_before() {
        let gate = Gate::new(true);
        let mut held = HashSet::new();
        let plugin = hit("com.example.plugin");
        assert!(admitted(&gate, &mut held, 1, &plugin, true));
        gate.set_locked(true);
        assert!(admitted(&gate, &mut held, 1, &plugin, false));
    }

    #[test]
    fn a_lost_release_does_not_silence_the_next_one() {
        let gate = Gate::new(true);
        let mut held = HashSet::new();
        let plugin = hit("com.example.plugin");
        gate.set_locked(true);
        admitted(&gate, &mut held, 1, &plugin, true);
        gate.set_locked(false);
        // The page changed under the key, so its release never came here.
        assert!(admitted(&gate, &mut held, 1, &plugin, true));
        assert!(admitted(&gate, &mut held, 1, &plugin, false));
    }

    #[test]
    fn device_keys_and_sequences_are_admitted_while_locked() {
        let gate = Gate::new(true);
        let mut held = HashSet::new();
        gate.set_locked(true);
        for action in [
            actions::NEXT_PAGE,
            actions::MULTI_ACTION,
            actions::KEY_LOGIC,
        ] {
            assert!(
                admitted(&gate, &mut held, 1, &hit(action), true),
                "{action}"
            );
        }
    }

    #[test]
    fn the_action_worker_passes_over_what_the_gate_blocks() {
        let (results, outcomes) = channel();
        let gate = Gate::new(true);
        gate.set_locked(true);
        let worker = start_action_worker(results, gate.clone());
        // No key is recorded, so even a failure types nothing.
        let blocked = KeyConfig::new(actions::HOTKEY, json!({}));
        let held = (1, "p.0".into(), blocked.clone(), Run::Hold);
        worker.send(held).unwrap();
        worker
            .send((1, "p.0".into(), blocked.clone(), Run::Press))
            .unwrap();
        let next = KeyConfig::new(actions::NEXT_PAGE, json!({}));
        worker.send((1, "p.1".into(), next, Run::Press)).unwrap();
        assert!(matches!(
            outcomes.recv(),
            Ok(Msg::Outcome(1, _, Ok(Outcome::NextPage)))
        ));
        gate.set_locked(false);
        worker.send((1, "p.0".into(), blocked, Run::Press)).unwrap();
        assert!(matches!(
            outcomes.recv(),
            Ok(Msg::Outcome(1, context, Err(_))) if context == "p.0"
        ));
    }

    #[test]
    fn key_logic_holds_back_a_blocked_slot_and_its_release() {
        let mut bench = Bench::new();
        let mut key = KeyConfig::new(actions::KEY_LOGIC, json!({}));
        key.groups[sequence::DOUBLE].push(KeyConfig::new(actions::HOTKEY, json!({})));
        lock(&bench.state).gate.set_locked(true);
        for pressed in [true, false, true] {
            bench.key(&key, pressed);
        }
        assert!(bench.actions_rx.try_recv().is_err());
        assert!(bench.groups.presses.is_empty());
        bench.key(&key, false);
        assert!(bench.groups.presses.is_empty());
    }

    #[test]
    fn key_logic_still_runs_device_actions_while_locked() {
        let mut bench = Bench::new();
        let mut key = KeyConfig::new(actions::KEY_LOGIC, json!({}));
        key.groups[sequence::DOUBLE].push(KeyConfig::new(actions::NEXT_PAGE, json!({})));
        lock(&bench.state).gate.set_locked(true);
        for pressed in [true, false, true] {
            bench.key(&key, pressed);
        }
        let (_, _, member, _) = bench.actions_rx.try_recv().unwrap();
        assert_eq!(member.action, actions::NEXT_PAGE);
    }

    #[test]
    fn go_to_page_keys_show_the_page_they_lead_to() {
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        profile.pages.push(deckly_core::Page::new());
        profile.pages[1].name = "Scenes".into();
        profile.pages[1].icon = Some("icon.svg".into());
        let here = format!("{}.3", profile.pages[0].id);
        let s = State::new(vec![profile], Settings::default());
        let key = |page: i64| KeyConfig::new(actions::GO_TO_PAGE, json!({ "page": page }));

        let named = s.overlay(&here, &key(2)).unwrap();
        assert_eq!(named.title.as_deref(), Some("Scenes"));
        let tile = named.page.unwrap();
        assert_eq!((tile.number, tile.icon), (2, Some("icon.svg".into())));
        // Without a name the key has no title; its number is on the tile.
        let plain = s.overlay(&here, &key(1)).unwrap();
        assert_eq!(plain.title, None);
        let tile = plain.page.unwrap();
        assert_eq!((tile.number, tile.icon), (1, None));
        assert!(s.overlay(&here, &key(3)).is_none());
        assert!(s.overlay(&here, &key(-1)).is_none());
        assert!(s.overlay("elsewhere.3", &key(1)).is_none());
    }

    #[test]
    fn an_empty_default_profile_gives_way_to_real_ones_of_its_model() {
        let empty = Profile::new(DEFAULT_PROFILE_NAME, DeviceKind::Mk2);
        let other_model = Profile::new(DEFAULT_PROFILE_NAME, DeviceKind::Mini);
        let mut imported = Profile::new(DEFAULT_PROFILE_NAME, DeviceKind::Mk2);
        imported.pages.push(deckly_core::Page::new());
        let (empty_id, other_id) = (empty.id.clone(), other_model.id.clone());
        let s = State::new(vec![empty, other_model, imported], Settings::default());
        assert_eq!(s.placeholders(), [empty_id]);
        assert!(s.profile(&other_id).is_some());

        // Alone, it stays: the device needs a profile to show.
        let alone = State::new(
            vec![Profile::new(DEFAULT_PROFILE_NAME, DeviceKind::Mk2)],
            Settings::default(),
        );
        assert!(alone.placeholders().is_empty());
    }

    #[test]
    fn only_an_empty_deckly_counts_as_a_first_start() {
        let empty = || Profile::new(DEFAULT_PROFILE_NAME, DeviceKind::Mk2);
        assert!(State::new(Vec::new(), Settings::default()).first_start());
        assert!(State::new(vec![empty()], Settings::default()).first_start());
        let mine = Profile::new("Mine", DeviceKind::Mk2);
        assert!(!State::new(vec![empty(), mine], Settings::default()).first_start());
        let answered = Settings {
            import_offered: true,
            ..Settings::default()
        };
        assert!(!State::new(vec![empty()], answered).first_start());
    }

    #[test]
    fn a_device_takes_its_official_profile_unless_it_has_one_of_the_users() {
        let empty = Profile::new(DEFAULT_PROFILE_NAME, DeviceKind::Mk2);
        let mine = Profile::new("Mine", DeviceKind::Mk2);
        let official = Profile::new("Official", DeviceKind::Mk2);
        let mini = Profile::new("Mini", DeviceKind::Mini);
        let (empty_id, mine_id) = (empty.id.clone(), mine.id.clone());
        let (official_id, mini_id) = (official.id.clone(), mini.id.clone());
        let mut settings = Settings::default();
        for (serial, id) in [("EMPTY", &empty_id), ("MINE", &mine_id)] {
            settings.assignments.insert(serial.into(), id.clone());
        }
        let mut s = State::new(vec![empty, mine, official, mini], settings);
        let preferred = |serial: &str, kind, profile: &str| Preferred {
            serial: serial.into(),
            kind,
            profile: profile.into(),
        };
        s.assign_preferred(&[
            preferred("EMPTY", DeviceKind::Mk2, &official_id),
            preferred("MINE", DeviceKind::Mk2, &official_id),
            preferred("NEW", DeviceKind::Mk2, &official_id),
            preferred("WRONGMODEL", DeviceKind::Mk2, &mini_id),
            preferred("GONE", DeviceKind::Mk2, "not-a-profile"),
        ]);
        let assigned = &s.settings.assignments;
        assert_eq!(assigned["EMPTY"], official_id);
        assert_eq!(assigned["MINE"], mine_id);
        assert_eq!(assigned["NEW"], official_id);
        assert_eq!(assigned.len(), 3);
    }

    #[test]
    fn deleting_a_page_preserves_live_selection_and_rolls_back_failed_saves() {
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        let first = profile.pages[0].id.clone();
        let middle = profile.add_page().unwrap();
        let last = profile.add_page().unwrap();
        profile.pages[1]
            .keys
            .insert(0, KeyConfig::new(actions::CREATE_FOLDER, json!({})));
        profile.normalize_folders();
        let folder = profile.pages[1].keys[&0].folder().unwrap().to_owned();
        let id = profile.id.clone();
        let mut state = State::new(vec![profile.clone()], Settings::default());
        state.set_page(&id, 1);
        state.set_folder_path(&id, vec![folder.clone()]);
        assert!(
            state
                .delete_page_saving(&id, &first, |_| Err("disk full".into()))
                .is_err()
        );
        assert_eq!(state.profile(&id), Some(&profile));
        assert_eq!(state.page(&profile), 1);
        assert_eq!(
            state.folder_path(&profile).as_slice(),
            std::slice::from_ref(&folder)
        );
        assert_eq!(
            state
                .delete_page_saving(&id, &first, |saved| {
                    assert_eq!(saved.pages.len(), 2);
                    Ok(())
                })
                .unwrap(),
            Some(middle.clone())
        );
        let edited = state.profile(&id).unwrap();
        assert_eq!(state.page(edited), 0);
        assert_eq!(state.folder_path(edited), [folder]);
        assert_eq!(
            state.delete_page_saving(&id, &middle, |_| Ok(())).unwrap(),
            Some(last.clone())
        );
        let edited = state.profile(&id).unwrap();
        assert_eq!(state.page(edited), 0);
        assert!(state.folder_path(edited).is_empty());
        assert!(edited.folders.is_empty());
        assert_eq!(
            state
                .delete_page_saving(&id, &last, |_| panic!("last page must not be saved"))
                .unwrap(),
            None
        );
        assert_eq!(
            state
                .delete_page_saving("missing", &last, |_| panic!(
                    "missing profile must not be saved"
                ))
                .unwrap(),
            None
        );
    }

    #[test]
    fn open_folders_are_shown_and_close_when_deleted() {
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        profile.pages.push(deckly_core::Page::new());
        profile.pages[1]
            .keys
            .insert(2, KeyConfig::new(actions::CREATE_FOLDER, json!({})));
        profile.normalize_folders();
        let folder = profile.pages[1].keys[&2]
            .folder()
            .unwrap_or_default()
            .to_owned();
        let id = profile.id.clone();
        let mut s = State::new(vec![profile], Settings::default());
        s.set_page(&id, 1);
        s.set_folder_path(&id, vec![folder.clone()]);
        let p = s.profile(&id).unwrap();
        assert_eq!(s.shown(p).map(|f| f.id.as_str()), Some(folder.as_str()));
        // The page indicator still counts the page the folder is on.
        assert_eq!(s.live(p).page, 2);
        // Deleting the folder key closes the folder.
        let p = s.profile_mut(&id).unwrap();
        p.pages[1].keys.clear();
        p.normalize_folders();
        let p = s.profile(&id).unwrap();
        assert!(s.folder_path(p).is_empty());
        assert_eq!(
            s.shown(p).map(|f| f.id.as_str()),
            Some(p.pages[1].id.as_str())
        );
    }

    /// A connected MK.2 showing a profile whose key 0 is `key`.
    struct Deck {
        state: Shared,
        devices: DeviceManager,
        links: Links,
        groups: Groups,
        actions: Sender<Job>,
        jobs: std::sync::mpsc::Receiver<Job>,
        results: Sender<Msg>,
        renderer: Renderer,
    }

    impl Deck {
        fn new(key: KeyConfig) -> Self {
            let (state, devices, links) = one_device(Settings::default());
            {
                let mut s = lock(&state);
                let (id, model) = (s.profiles[0].id.clone(), s.profiles[0].model());
                s.profiles[0].pages[0].keys.insert(0, key);
                s.profiles[0].add_page();
                s.devices.push(ConnectedDevice {
                    handle: 1,
                    model,
                    serial: "S1".into(),
                    firmware: None,
                });
                s.settings.assignments.insert("S1".into(), id);
            }
            let (actions, jobs) = channel();
            let (results, _) = channel();
            Self {
                state,
                devices,
                links,
                groups: Groups::default(),
                actions,
                jobs,
                results,
                renderer: Renderer::new(),
            }
        }

        /// A key change as the event loop handles it.
        fn key(&mut self, physical: u8, pressed: bool) {
            let hit = key_event(
                &self.state,
                &self.devices,
                &mut self.links,
                1,
                physical,
                pressed,
            );
            let verdict = guard_key(
                &self.state,
                &mut self.links,
                &self.groups,
                1,
                physical,
                hit.as_ref(),
                pressed,
            );
            let tools = Tools {
                state: &self.state,
                actions: &self.actions,
                host: None,
                links: &self.links,
                results: &self.results,
            };
            match verdict {
                Verdict::Pass => dispatch(&tools, &mut self.groups, 1, hit, pressed),
                Verdict::Take => {}
                Verdict::Fire(hit) => fire(&tools, &mut self.groups, 1, hit),
            }
        }

        /// The loop waking `later` after now.
        fn wake(&mut self, later: Duration) -> bool {
            let (busy, fires) = guard_timers(&self.state, &mut self.links, Instant::now() + later);
            let tools = Tools {
                state: &self.state,
                actions: &self.actions,
                host: None,
                links: &self.links,
                results: &self.results,
            };
            for (handle, hit) in fires {
                fire(&tools, &mut self.groups, handle, hit);
            }
            busy
        }

        fn ran(&self) -> Vec<String> {
            self.jobs
                .try_iter()
                .map(|(_, _, key, _)| key.action)
                .collect()
        }

        fn refresh(&mut self) {
            refresh(
                &self.state,
                &self.devices,
                &mut self.renderer,
                &mut self.links,
                None,
            );
        }

        fn screen(&self) -> Option<protect::Screen> {
            self.links[&1].guard.screen(Instant::now())
        }
    }

    fn protected(protect: Protection) -> KeyConfig {
        let mut key = KeyConfig::new(actions::NEXT_PAGE, json!({}));
        key.protect = Some(protect);
        key
    }

    fn timer(seconds: u32, sound: audio::Sound) -> KeyConfig {
        let config = timer::Config {
            seconds,
            sound,
            ..timer::Config::default()
        };
        KeyConfig::new(actions::TIMER, config.settings())
    }

    #[test]
    fn a_timer_key_starts_pauses_and_resets_when_held() {
        let key = timer(60, audio::Sound::None);
        let mut deck = Deck::new(key.clone());
        let context = lock(&deck.state).context("S1", 0).unwrap();
        let shown =
            |deck: &Deck| lock(&deck.state).timer_display(1, &context, &key, Instant::now());
        let tap = |deck: &mut Deck| {
            deck.key(0, true);
            deck.key(0, false);
        };
        tap(&mut deck);
        assert!(matches!(shown(&deck), Some(timer::Display::Running { .. })));
        tap(&mut deck);
        assert!(matches!(shown(&deck), Some(timer::Display::Paused { .. })));
        tap(&mut deck);
        assert!(matches!(shown(&deck), Some(timer::Display::Running { .. })));
        deck.key(0, true);
        assert!(lock(&deck.state).update_timers(Instant::now() + timer::HOLD));
        assert_eq!(shown(&deck), None);
        deck.key(0, false);
        assert_eq!(shown(&deck), None);
        // Nothing went through the action worker.
        assert!(deck.jobs.try_recv().is_err());
    }

    #[test]
    fn a_timer_can_finish_on_another_page() {
        let key = timer(5, audio::Sound::None);
        let mut deck = Deck::new(key.clone());
        deck.key(0, true);
        deck.key(0, false);
        let mut s = lock(&deck.state);
        let context = s.context("S1", 0).unwrap();
        let id = s.profiles[0].id.clone();
        s.set_page(&id, 1);
        let later = Instant::now() + Duration::from_secs(5);
        assert!(!s.shows("S1", &context));
        s.set_page(&id, 0);
        assert!(s.shows("S1", &context));
        s.set_page(&id, 1);
        assert!(s.update_timers(later));
        assert_eq!(
            s.timer_display(1, &context, &key, later),
            Some(timer::Display::Finished { lit: true })
        );
        assert!(!s.update_timers(later));
    }

    #[test]
    fn an_edited_timer_ends_unless_only_its_sound_changed() {
        let deck = Deck::new(timer(5, audio::Sound::Bell));
        let mut s = lock(&deck.state);
        let context = s.context("S1", 0).unwrap();
        let now = Instant::now();
        s.timers.press(1, &context, 5, true, now).unwrap();
        let quiet = timer(5, audio::Sound::None);
        s.profiles[0].pages[0].keys.insert(0, quiet.clone());
        s.prune_timers();
        assert!(s.timer_display(1, &context, &quiet, now).is_some());
        s.profiles[0].pages[0]
            .keys
            .insert(0, timer(6, audio::Sound::Bell));
        // Even before the queued edit notification is processed.
        assert!(s.update_timers(now + Duration::from_secs(5)));
        assert_eq!(s.timers.next_wake(now, |_, _| true), None);
        assert_eq!(s.sounds.owner(), None);
    }

    #[test]
    fn a_protected_key_runs_only_after_its_hold() {
        let mut deck = Deck::new(protected(Protection::hold()));
        deck.key(0, true);
        assert!(deck.ran().is_empty());
        assert!(deck.wake(Duration::from_millis(500)));
        assert!(deck.ran().is_empty());
        deck.wake(Duration::from_millis(1_000));
        assert_eq!(deck.ran(), vec![actions::NEXT_PAGE.to_owned()]);
        deck.key(0, false);
        deck.wake(Duration::from_secs(5));
        assert!(deck.ran().is_empty());
        // Released early, nothing runs.
        deck.key(0, true);
        deck.key(0, false);
        deck.wake(Duration::from_secs(5));
        assert!(deck.ran().is_empty());
    }

    #[test]
    fn an_unprotected_key_runs_on_its_press() {
        let mut deck = Deck::new(KeyConfig::new(actions::NEXT_PAGE, json!({})));
        deck.key(0, true);
        assert_eq!(deck.ran().len(), 1);
        assert!(!deck.wake(Duration::ZERO));
    }

    fn open_key(long_press: &str) -> KeyConfig {
        let settings = json!({"path": "deckly-no-such-program", "long_press": long_press});
        KeyConfig::new(actions::OPEN, settings)
    }

    impl Deck {
        /// The loop deciding long presses `later` after now.
        fn hold(&mut self, later: Duration) {
            let tools = Tools {
                state: &self.state,
                actions: &self.actions,
                host: None,
                links: &self.links,
                results: &self.results,
            };
            hold_timers(&tools, &mut self.groups, Instant::now() + later);
        }

        fn runs(&self) -> Vec<Run> {
            self.jobs.try_iter().map(|(_, _, _, run)| run).collect()
        }
    }

    #[test]
    fn a_long_press_key_opens_on_release_and_quits_when_held() {
        let mut deck = Deck::new(open_key("quit"));
        deck.key(0, true);
        assert!(deck.runs().is_empty());
        let wake = next_wake(&deck.state, &deck.links, &deck.groups).unwrap();
        assert!(wake <= Instant::now() + sequence::HOLD);
        deck.hold(Duration::ZERO);
        deck.key(0, false);
        assert_eq!(deck.runs(), [Run::Press]);
        // Held, it quits once, and the release opens nothing.
        deck.key(0, true);
        deck.hold(sequence::HOLD);
        assert_eq!(deck.runs(), [Run::Hold]);
        deck.hold(sequence::HOLD * 3);
        deck.key(0, false);
        assert!(deck.runs().is_empty());
        assert!(deck.groups.undecided.is_empty());
    }

    #[test]
    fn an_open_key_without_a_long_press_opens_at_once() {
        let mut deck = Deck::new(open_key(""));
        deck.key(0, true);
        assert_eq!(deck.runs(), [Run::Press]);
        deck.hold(sequence::HOLD);
        deck.key(0, false);
        assert!(deck.runs().is_empty());
    }

    #[test]
    fn a_protected_long_press_key_opens_after_its_gesture() {
        let mut key = open_key("force_quit");
        key.protect = Some(Protection::hold());
        let mut deck = Deck::new(key);
        deck.key(0, true);
        deck.wake(Duration::from_secs(2));
        assert_eq!(deck.runs(), [Run::Press]);
        deck.hold(sequence::HOLD);
        deck.key(0, false);
        assert!(deck.runs().is_empty());
    }

    #[test]
    fn next_profile_goes_round_the_profiles_of_the_device() {
        let deck = Deck::new(KeyConfig::new(
            actions::SWITCH_PROFILE,
            json!({"next": true}),
        ));
        let next = |deck: &Deck| {
            let result = Ok(Outcome::NextProfile);
            apply_outcome(&deck.state, &deck.devices, 1, "x", result);
            let s = lock(&deck.state);
            s.assigned("S1").unwrap().name.clone()
        };
        let kind = {
            let mut s = lock(&deck.state);
            s.profiles[0].name = "A".into();
            s.profiles[0].device
        };
        // Alone, it stays, and that is no failure.
        assert_eq!(next(&deck), "A");
        assert!(lock(&deck.state).notice.is_none());
        let other = DeviceKind::Mini;
        assert_ne!(kind, other);
        lock(&deck.state).profiles.extend([
            Profile::new("Other model", other),
            Profile::new("B", kind),
            Profile::new("C", kind),
        ]);
        assert_eq!(next(&deck), "B");
        assert_eq!(next(&deck), "C");
        assert_eq!(next(&deck), "A");
    }

    #[test]
    fn a_page_switch_ends_a_gesture_without_running() {
        let mut deck = Deck::new(protected(Protection::hold()));
        deck.key(0, true);
        let id = lock(&deck.state).profiles[0].id.clone();
        lock(&deck.state).set_page(&id, 1);
        assert!(deck.wake(Duration::from_secs(5)));
        assert!(deck.ran().is_empty());
        assert_eq!(deck.links[&1].guard.pending_at(), None);
        // Coming back does not bring the gesture back either.
        lock(&deck.state).set_page(&id, 0);
        assert!(!deck.wake(Duration::from_secs(5)));
        assert!(deck.ran().is_empty());
    }

    #[test]
    fn locking_the_computer_ends_a_gesture() {
        let mut deck = Deck::new(protected(Protection::twice()));
        deck.key(0, true);
        deck.key(0, false);
        lock(&deck.state).gate.set_locked(true);
        deck.wake(Duration::ZERO);
        assert_eq!(deck.links[&1].guard.pending_at(), None);
        lock(&deck.state).gate.set_locked(false);
        // The next press arms again instead of running.
        deck.key(0, true);
        assert!(deck.ran().is_empty());
    }

    #[test]
    fn a_running_multi_action_stops_on_a_plain_press() {
        let mut key = KeyConfig::new(actions::MULTI_ACTION, json!({}));
        key.groups[0].push(KeyConfig::new(actions::DELAY, json!({"delay": 60_000})));
        key.protect = Some(Protection::hold());
        let mut deck = Deck::new(key);
        let context = lock(&deck.state).context("S1", 0).unwrap();
        deck.key(0, true);
        deck.wake(Duration::from_secs(2));
        deck.key(0, false);
        assert!(deck.groups.runs.contains_key(&context));
        deck.key(0, true);
        assert!(deck.groups.cancelling.contains(&context));
        deck.key(0, false);
    }

    #[test]
    fn a_confirmation_screen_runs_on_yes_and_gives_the_page_back() {
        let mut deck = Deck::new(protected(Protection::confirm()));
        deck.refresh();
        let before = deck.links[&1].sent.clone();
        deck.key(0, true);
        let layout = deck.screen().unwrap().layout;
        assert_ne!(layout.yes, 0);
        deck.refresh();
        let yes = usize::from(layout.yes);
        assert_eq!(
            deck.links[&1].sent[yes],
            Some(deck.renderer.answer_hash(Answer::Yes, None))
        );
        // Yes does nothing while the opening press lasts.
        deck.key(layout.yes, true);
        deck.key(layout.yes, false);
        assert!(deck.ran().is_empty());
        deck.key(0, false);
        // Released, the protected key itself shows as it is.
        deck.refresh();
        assert_eq!(deck.links[&1].sent[0], before[0]);
        deck.key(layout.yes, true);
        assert_eq!(deck.ran(), vec![actions::NEXT_PAGE.to_owned()]);
        deck.key(layout.yes, false);
        assert!(deck.screen().is_none());
        deck.wake(Duration::from_secs(1));
        deck.refresh();
        assert_eq!(deck.links[&1].sent, before);
    }

    #[test]
    fn a_confirmation_screen_ends_without_running() {
        let ends: [fn(&mut Deck, protect::Layout); 4] = [
            |deck, layout| {
                deck.key(layout.no, true);
                deck.key(layout.no, false);
            },
            |deck, layout| {
                deck.key(layout.back, true);
                deck.key(layout.back, false);
            },
            |deck, _| {
                deck.wake(Duration::from_secs(11));
            },
            |deck, _| {
                let id = lock(&deck.state).profiles[0].id.clone();
                lock(&deck.state).set_page(&id, 1);
                deck.wake(Duration::ZERO);
            },
        ];
        for end in ends {
            let mut deck = Deck::new(protected(Protection::confirm()));
            deck.refresh();
            let before = deck.links[&1].sent.clone();
            deck.key(0, true);
            deck.key(0, false);
            let layout = deck.screen().unwrap().layout;
            deck.refresh();
            end(&mut deck, layout);
            assert!(deck.screen().is_none());
            assert!(deck.ran().is_empty());
            let id = lock(&deck.state).profiles[0].id.clone();
            lock(&deck.state).set_page(&id, 0);
            deck.refresh();
            assert_eq!(deck.links[&1].sent, before);
        }
    }

    /// Edits the page the device shows, as the editor does.
    fn edit(deck: &Deck, change: impl FnOnce(&mut std::collections::BTreeMap<u8, KeyConfig>)) {
        change(&mut lock(&deck.state).profiles[0].pages[0].keys);
    }

    /// Every key on the device as a fresh render of what the page is now.
    fn shows_the_page_in_full(deck: &mut Deck) {
        let sent = deck.links[&1].sent.clone();
        assert!(sent.iter().all(Option::is_some));
        deck.links.get_mut(&1).unwrap().forget_images();
        deck.refresh();
        assert_eq!(deck.links[&1].sent, sent);
    }

    #[test]
    fn moving_the_key_under_a_confirmation_screen_ends_it() {
        let mut deck = Deck::new(protected(Protection::confirm()));
        deck.refresh();
        deck.key(0, true);
        deck.key(0, false);
        let layout = deck.screen().unwrap().layout;
        deck.refresh();
        edit(&deck, |keys| {
            let key = keys.remove(&0).unwrap();
            keys.insert(3, key);
        });
        // The editor's refresh comes first, then the loop moves on.
        deck.refresh();
        deck.wake(Duration::ZERO);
        assert!(deck.screen().is_none());
        deck.refresh();
        shows_the_page_in_full(&mut deck);
        // The old Yes is just a key again and nothing ran.
        deck.key(layout.yes, true);
        deck.key(layout.yes, false);
        assert!(deck.ran().is_empty());
        // At its new place the key asks again.
        deck.key(3, true);
        assert!(deck.screen().is_some());
        assert!(deck.ran().is_empty());
    }

    #[test]
    fn editing_the_page_disarms_a_key() {
        // Moved: the armed state does not follow it, nor stay behind.
        let mut deck = Deck::new(protected(Protection::twice()));
        deck.refresh();
        deck.key(0, true);
        deck.key(0, false);
        deck.refresh();
        edit(&deck, |keys| {
            let key = keys.remove(&0).unwrap();
            keys.insert(7, key);
        });
        deck.refresh();
        assert!(deck.wake(Duration::ZERO));
        assert_eq!(deck.links[&1].guard.pending_at(), None);
        deck.refresh();
        shows_the_page_in_full(&mut deck);
        deck.key(7, true);
        deck.key(7, false);
        assert!(deck.ran().is_empty());
        // Deleted: dropped, and nothing runs later.
        edit(&deck, |keys| {
            keys.remove(&7);
        });
        deck.wake(Duration::ZERO);
        assert_eq!(deck.links[&1].guard.pending_at(), None);
        deck.wake(Duration::from_secs(10));
        assert!(deck.ran().is_empty());
        deck.refresh();
        shows_the_page_in_full(&mut deck);
        // Any other edit to the page counts too, such as a new title.
        let mut deck = Deck::new(protected(Protection::hold()));
        deck.key(0, true);
        edit(&deck, |keys| {
            keys.insert(9, KeyConfig::new(actions::HOTKEY, json!({})));
        });
        deck.wake(Duration::from_secs(5));
        assert!(deck.ran().is_empty());
    }

    #[test]
    fn a_confirmation_screen_keeps_the_wallpaper_on_blank_keys() {
        let path = std::env::temp_dir().join(format!("deckly-wall-{}.png", uuid::Uuid::new_v4()));
        RgbaImage::from_pixel(400, 300, image::Rgba([20, 160, 90, 255]))
            .save(&path)
            .unwrap();
        let mut deck = Deck::new(protected(Protection::confirm()));
        lock(&deck.state).profiles[0].wallpaper = Some(Wallpaper::new(path.clone()));
        deck.refresh();
        let before = deck.links[&1].sent.clone();
        deck.key(0, true);
        deck.key(0, false);
        let layout = deck.screen().unwrap().layout;
        deck.refresh();
        let sent = deck.links[&1].sent.clone();
        for index in 1..15 {
            if [layout.yes, layout.no, layout.back].contains(&index) {
                continue;
            }
            // Empty keys look the same with the screen up and without.
            assert_eq!(sent[usize::from(index)], before[usize::from(index)]);
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_disconnect_takes_the_gesture_with_it() {
        let mut deck = Deck::new(protected(Protection::confirm()));
        deck.key(0, true);
        assert!(deck.screen().is_some());
        deck.links.remove(&1);
        assert!(!deck.wake(Duration::from_secs(60)));
        assert!(deck.ran().is_empty());
    }
    #[test]
    fn a_pinned_key_stays_one_instance_across_pages_and_folders() {
        let mut home = Profile::new("Home", DeviceKind::Mk2);
        home.add_page();
        home.pages[0].keys.insert(
            4,
            KeyConfig::new(deckly_core::profile::FOLDER_ACTION, json!({})),
        );
        home.normalize_folders();
        home.pages[0]
            .keys
            .insert(2, KeyConfig::new("com.example.counter", json!({"n": 1})));
        let first = home.pages[0].id.clone();
        home.pin(&first, 2).unwrap();
        let folder = home.folders[0].id.clone();
        let mut other = Profile::new("Other", DeviceKind::Mk2);
        other.pages[0]
            .keys
            .insert(2, KeyConfig::new("com.example.counter", json!({})));
        let other_first = other.pages[0].id.clone();
        other.pin(&other_first, 2).unwrap();
        let (home_id, other_id) = (home.id.clone(), other.id.clone());
        let mut s = State::new(vec![home, other], Settings::default());
        s.settings.assignments.insert("S1".into(), home_id.clone());

        let pinned = s.context("S1", 2).unwrap();
        assert_eq!(s.key("S1", 2).unwrap().action, "com.example.counter");
        s.set_page(&home_id, 1);
        assert_eq!(s.context("S1", 2).as_deref(), Some(&*pinned));
        // An edit to the pin is an edit to every page that shows it.
        let stamp = s.page_stamp("S1");
        if let Some(pin) = s.profile_mut(&home_id).unwrap().pinned.as_mut() {
            pin.keys.get_mut(&2).unwrap().title = "Count".into();
        }
        assert_ne!(s.page_stamp("S1"), stamp);
        s.set_folder_path(&home_id, vec![folder]);
        assert_eq!(s.context("S1", 2).as_deref(), Some(&*pinned));
        assert!(s.key("S1", 2).is_some());
        s.set_folder_path(&home_id, Vec::new());

        // A key of the page's own is another instance; the pin comes back.
        let second = s.profile(&home_id).unwrap().pages[1].id.clone();
        s.profile_mut(&home_id).unwrap().pages[1]
            .keys
            .insert(2, KeyConfig::new(actions::TEXT, json!({})));
        assert_eq!(s.context("S1", 2), Some(plugins::context(&second, 2)));
        assert_eq!(s.key("S1", 2).unwrap().action, actions::TEXT);
        s.profile_mut(&home_id).unwrap().pages[1].keys.remove(&2);
        assert_eq!(s.context("S1", 2).as_deref(), Some(&*pinned));

        // Another profile's pin is another instance.
        s.settings.assignments.insert("S1".into(), other_id);
        assert_ne!(s.context("S1", 2).as_deref(), Some(&*pinned));
    }

    #[test]
    fn plugins_hear_of_a_key_only_when_its_instance_changes() {
        let shown = |context: &str| Shown {
            plugin: "com.example".into(),
            instance: Instance {
                action: "com.example.counter".into(),
                context: context.into(),
                device: "D".into(),
                settings: json!({}),
                column: 2,
                row: 0,
                state: None,
                in_multi_action: false,
                desired_state: None,
            },
            title: String::new(),
            style: TitleStyle::default(),
        };
        assert!(same_instance(&shown("pin.2"), &shown("pin.2")));
        assert!(!same_instance(&shown("pin.2"), &shown("page.2")));
    }
}
