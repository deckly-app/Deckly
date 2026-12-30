//! Plugins inside the app: the catalog of installed plugin actions, what
//! plugins draw on their keys, and the thread that carries out what plugins
//! and their property inspectors ask for.
//!
//! The protocol and the plugin processes live in `deckly-plugin-host`; this
//! module ties them to profiles, keys and rendering. A key placed with a
//! plugin action is identified to the plugin by a context made of its page id
//! and key index.

use crate::actions;
use crate::os;
use crate::render;
use crate::runtime::{self, Msg, NOTICE_TIME, Repaint, Shared, State};
use crate::secrets;
use crate::store;
use deckly_core::{DeviceKind, FeedbackMarks, KeyConfig, MarkStyle, Page};
use deckly_device::ConnectedDevice;
use deckly_draw::{SVG_SIZE, render_svg};
use deckly_plugin_host::manifest::{image_file, safe_join};
use deckly_plugin_host::proto::Form;
use deckly_plugin_host::{Command, Face, Host, HostEvent, Instance, Origin, Status, protocol};
use image::RgbaImage;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

/// Plugin images are decoded at the largest key size used today.
const MAX_IMAGE_DATA: usize = 4 * 1024 * 1024;
const MAX_GLOBAL_SETTINGS_BYTES: usize = 1024 * 1024;

/// A decoded image with an id that changes with its pixels.
pub struct KeyImage {
    pub id: u64,
    pub img: RgbaImage,
}

pub type Image = Arc<KeyImage>;

fn key_image(img: RgbaImage) -> Image {
    let mut h = DefaultHasher::new();
    img.as_raw().hash(&mut h);
    Arc::new(KeyImage {
        id: h.finish(),
        img,
    })
}

/// The short feedback a plugin can show on a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mark {
    Alert,
    Ok,
}

impl Mark {
    /// How this mark looks and how long it stays.
    pub fn style(self, marks: &FeedbackMarks) -> &MarkStyle {
        match self {
            Mark::Alert => &marks.failure,
            Mark::Ok => &marks.success,
        }
    }
}

/// What a plugin key shows besides its configuration.
#[derive(Clone, Default)]
pub struct Overlay {
    pub image: Option<Image>,
    /// Shown when the user gave the key no title of their own.
    pub title: Option<String>,
    pub mark: Option<Mark>,
    /// The page a Go to Page key leads to.
    pub page: Option<PageTile>,
    /// What a Deckly plugin asked to draw on the key.
    pub face: Option<Arc<ShownFace>>,
    /// The plugin waits for settings the user has to enter first.
    pub setup: bool,
    /// The state all this is for; the user may have given it a look of its
    /// own ([`KeyConfig::in_state`]).
    pub state: usize,
}

/// A face a Deckly plugin shows, with its icon decoded.
pub struct ShownFace {
    pub face: Face,
    pub icon: Option<Image>,
}

impl Hash for ShownFace {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.face.hash(h);
        self.icon.as_ref().map(|i| i.id).hash(h);
    }
}

/// What a Go to Page key's picture shows of its page.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PageTile {
    /// Counted from 1; shown when the page has no icon.
    pub number: usize,
    pub icon: Option<PathBuf>,
}

/// Leaves out the state, which only picks the look of the key, and the mark: whether it shows, and how, depends on the user's
/// settings, so [`render::Renderer::key_hash`] adds it.
impl Hash for Overlay {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.image.as_ref().map(|i| i.id).hash(h);
        self.title.hash(h);
        self.page.hash(h);
        self.face.hash(h);
        self.setup.hash(h);
    }
}

#[derive(Clone)]
pub struct StateDef {
    pub name: String,
    pub image: Option<Image>,
    /// Drawn as a face's icon is.
    pub icon: Option<Image>,
    pub background: Option<deckly_plugin_host::proto::Color>,
    pub title: String,
}

#[derive(Clone)]
pub struct CatalogAction {
    pub uuid: String,
    pub name: String,
    pub tooltip: String,
    pub icon: Option<Image>,
    pub states: Vec<StateDef>,
    pub automatic_states: bool,
    pub has_inspector: bool,
    pub visible: bool,
    pub in_multi_actions: bool,
    pub in_key_logic: bool,
    /// The settings form of a Deckly plugin action, drawn by Deckly.
    pub form: Option<Arc<Form>>,
}

#[derive(Clone)]
pub struct CatalogPlugin {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub category: String,
    pub category_icon: Option<Image>,
    pub icon: Option<Image>,
    pub actions: Vec<CatalogAction>,
    pub status: Status,
    pub dir: PathBuf,
    /// The plugin refuses to work outside the official app.
    pub official_only: bool,
    /// A Deckly plugin's form for its global settings.
    pub form: Option<Arc<Form>>,
    /// A development plugin's linked folder (the plugin tool's build).
    pub dev_source: Option<PathBuf>,
    /// Identifies the manifest the images were decoded from.
    pub(crate) source: usize,
}

#[derive(Default)]
pub struct Catalog {
    pub plugins: Vec<Arc<CatalogPlugin>>,
}

impl Catalog {
    pub fn action(&self, uuid: &str) -> Option<(&CatalogPlugin, &CatalogAction)> {
        self.plugins.iter().find_map(|p| {
            let a = p.actions.iter().find(|a| a.uuid == uuid)?;
            Some((&**p, a))
        })
    }
}

/// What plugins changed on one placed key.
#[derive(Default)]
pub struct PluginKey {
    pub state: usize,
    pub titles: Vec<Option<String>>,
    pub images: Vec<Option<Image>>,
    pub mark: Option<(Mark, Instant)>,
    pub face: Option<Arc<ShownFace>>,
}

/// The id a plugin knows a placed key by.
pub fn context(page: &str, key: u8) -> String {
    format!("{page}.{key}")
}

/// The id a plugin knows an action inside a group key by.
pub fn member_context(page: &str, key: u8, list: usize, member: usize) -> String {
    member_context_of(&context(page, key), list, member)
}

/// The id of an action inside the group key with this context.
pub fn member_context_of(key_context: &str, list: usize, member: usize) -> String {
    format!("{key_context}.{list}.{member}")
}

/// Where a context points: a page, a key, and for an action inside a group
/// key its list and place in that list.
type Place<'a> = (&'a str, u8, Option<(usize, usize)>);

/// The key a context is on.
pub(crate) fn key_index(context: &str) -> Option<u8> {
    parse_context(context).map(|(_, key, _)| key)
}

fn parse_context(context: &str) -> Option<Place<'_>> {
    let mut parts = context.rsplitn(4, '.');
    if let (Some(member), Some(list), Some(key), Some(page)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
        && let (Ok(member), Ok(list), Ok(key)) = (member.parse(), list.parse(), key.parse())
    {
        return Some((page, key, Some((list, member))));
    }
    let (page, key) = context.rsplit_once('.')?;
    Some((page, key.parse().ok()?, None))
}

/// The action a context points to on a key: the key or one of its members.
fn at_place(key: &KeyConfig, member: Option<(usize, usize)>) -> Option<&KeyConfig> {
    match member {
        Some((list, i)) => key.groups.get(list)?.get(i),
        None => Some(key),
    }
}

/// The SDK's device type for a model (docs/clean-room/2026-10-28-plugin-host.md).
pub fn sdk_device_type(kind: DeviceKind) -> u8 {
    use DeviceKind as K;
    match kind {
        K::Mini | K::MiniV2 | K::MiniDiscord | K::Module6 => 1,
        K::Xl | K::XlV2 | K::Module32 => 2,
        K::Plus => 7,
        K::Neo => 9,
        K::PlusXl => 13,
        K::OriginalV2 | K::Mk2 | K::Mk2Scissor | K::Module15 => 0,
    }
}

pub fn device_info(state: &State, d: &ConnectedDevice) -> protocol::DeviceInfo {
    protocol::DeviceInfo {
        id: protocol::device_id(&d.serial),
        name: state.device_name(d),
        columns: d.model.columns,
        rows: d.model.rows,
        kind: sdk_device_type(d.model.kind),
    }
}

impl State {
    /// What a key shows besides its configuration: a plugin key what its
    /// plugin set, a Go to Page key its page, any other key how its action
    /// ended; `None` when there is nothing to show.
    pub fn overlay(&self, context: &str, key: &KeyConfig) -> Option<Overlay> {
        self.overlay_in(context, key, None)
    }

    /// The same for a state the key may not be in now, for the editor.
    /// `None` is the one it is in.
    pub fn overlay_in(
        &self,
        context: &str,
        key: &KeyConfig,
        wanted: Option<usize>,
    ) -> Option<Overlay> {
        if key.action == actions::GO_TO_PAGE {
            return self.page_overlay(context, key);
        }
        let live = self.plugin_keys.get(context);
        let mark = live
            .and_then(|l| l.mark)
            .filter(|(_, until)| *until > Instant::now())
            .map(|(m, _)| m);
        let plugin = self.catalog.action(&key.action);
        let Some((owner, action)) = plugin.filter(|_| key.groups.is_empty()) else {
            return mark.map(|mark| Overlay {
                mark: Some(mark),
                ..Overlay::default()
            });
        };
        let last = action.states.len().saturating_sub(1);
        let now = live.map_or(0, |l| l.state).min(last);
        let state = wanted.map_or(now, |s| s.min(last));
        let def = action.states.get(state);
        let mut face = live.and_then(|l| l.face.clone());
        if state != now {
            // What the plugin draws is for the state the key is in; the name
            // of its thing holds in all of them.
            face = face.map(|f| {
                let label = f.face.label.clone();
                Arc::new(ShownFace {
                    face: Face {
                        label,
                        ..Face::new()
                    },
                    icon: None,
                })
            });
        }
        if let Some(def) = def.filter(|d| d.icon.is_some() || d.background.is_some()) {
            let mut face_icon = None;
            let mut shown = face.map_or_else(Face::new, |f| {
                face_icon.clone_from(&f.icon);
                f.face.clone()
            });
            shown.background = shown.background.or(def.background);
            face = Some(Arc::new(ShownFace {
                face: shown,
                icon: face_icon.or_else(|| def.icon.clone()),
            }));
        }
        // A face replaces the manifest's pictures; an image the plugin
        // sent still shows under it.
        let image = live
            .and_then(|l| l.images.get(state).cloned().flatten())
            .or_else(|| face.is_none().then(|| def.and_then(|d| d.image.clone()))?)
            .or_else(|| face.is_none().then(|| action.icon.clone())?);
        let title = live
            .and_then(|l| l.titles.get(state).cloned().flatten())
            .or_else(|| def.map(|d| d.title.clone()).filter(|t| !t.is_empty()));
        Some(Overlay {
            image,
            title,
            mark,
            face,
            setup: !self.missing_settings(owner, action, key).is_empty(),
            state,
            ..Overlay::default()
        })
    }

    /// The labels of the plugin's own settings a key waits for: required and
    /// not filled in, and not replaced by a value of the key's own.
    pub fn missing_settings(
        &self,
        plugin: &CatalogPlugin,
        action: &CatalogAction,
        key: &KeyConfig,
    ) -> Vec<String> {
        self.shared.get(&plugin.id).map_or_else(Vec::new, |shared| {
            shared.missing_for(action.form.as_deref(), &key.settings)
        })
    }

    /// The name and icon of the page a Go to Page key leads to, in the
    /// profile holding the page or folder the key is on.
    fn page_overlay(&self, context: &str, key: &KeyConfig) -> Option<Overlay> {
        let here = context.split('.').next()?;
        let profile = self
            .profiles
            .iter()
            .find(|p| p.all_pages().any(|page| page.id == here))?;
        let index = usize::try_from(actions::int_setting(&key.settings, "page", 1) - 1).ok()?;
        let page = profile.pages.get(index)?;
        Some(Overlay {
            title: Some(page.name.clone()).filter(|name| !name.is_empty()),
            page: Some(PageTile {
                number: index + 1,
                icon: page.icon.clone(),
            }),
            ..Overlay::default()
        })
    }

    /// Shows a short mark on a key.
    pub fn mark_key(&mut self, context: &str, mark: Mark) {
        let until = Instant::now() + mark.style(&self.settings.feedback_marks).duration();
        let key = self.plugin_keys.entry(context.to_owned()).or_default();
        key.mark = Some((mark, until));
    }

    /// Ends a Multi Action run on the key at `context`: a finished run shows
    /// OK, or an Alert when a step failed, and moves a switch to its other
    /// side. A cancelled run does neither.
    pub fn finish_run(&mut self, context: &str, cancelled: bool) {
        let Some(key) = self
            .key_at(context)
            .filter(|k| k.action != actions::KEY_LOGIC)
        else {
            return;
        };
        if cancelled {
            return;
        }
        let failed = self.plugin_keys.get(context).and_then(|k| k.mark);
        let failed = matches!(failed, Some((Mark::Alert, _)));
        self.mark_key(context, if failed { Mark::Alert } else { Mark::Ok });
        if key.action != actions::MULTI_ACTION_SWITCH {
            return;
        }
        let Some((page_id, index, None)) = parse_context(context) else {
            return;
        };
        let Some((profile_id, page)) = self.page_mut(page_id) else {
            return;
        };
        if let Some(key) = page.keys.get_mut(&index) {
            let side = actions::switch_side(key);
            actions::set_switch_side(key, 1 - side);
        }
        if let Some(Err(e)) = self.profile(&profile_id).map(store::save_profile) {
            self.notify(format!("Cannot save profile: {e}"));
        }
    }

    /// When the next Alert/OK mark should disappear. Hidden marks are not
    /// drawn, so nothing waits for them.
    pub fn next_mark_end(&self) -> Option<Instant> {
        let now = Instant::now();
        let marks = &self.settings.feedback_marks;
        self.plugin_keys
            .values()
            .filter_map(|k| k.mark)
            .filter(|(mark, _)| mark.style(marks).visible)
            .map(|(_, until)| until)
            .filter(|until| *until > now)
            .min()
    }

    /// The page (or folder) with this id and the profile it is in.
    fn page_mut(&mut self, page_id: &str) -> Option<(String, &mut Page)> {
        self.profiles.iter_mut().find_map(|p| {
            let id = p.id.clone();
            p.all_pages_mut()
                .find(|page| page.id == page_id)
                .map(|page| (id, page))
        })
    }

    pub(crate) fn key_at(&self, context: &str) -> Option<KeyConfig> {
        let (page_id, key, member) = parse_context(context)?;
        self.profiles.iter().find_map(|p| {
            let page = p.all_pages().find(|page| page.id == page_id)?;
            at_place(page.keys.get(&key)?, member).cloned()
        })
    }

    /// The key at `context` when it holds one of `plugin`'s actions; a
    /// plugin may only touch its own keys.
    fn own_key(&self, plugin: &str, context: &str) -> Option<KeyConfig> {
        let key = self.key_at(context)?;
        let (owner, _) = self.catalog.action(&key.action)?;
        (owner.id == plugin).then_some(key)
    }

    /// Describes a placed key to its plugin.
    pub fn instance(&self, context: &str, key: &KeyConfig) -> Instance {
        let (page_id, index, member) = parse_context(context).unwrap_or(("", 0, None));
        // The device showing the key, else the first of its model.
        let profile = self
            .profiles
            .iter()
            .find(|p| p.all_pages().any(|pg| pg.id == page_id));
        let columns = profile.map_or(5, |p| p.model().columns).max(1);
        let device = profile
            .and_then(|p| {
                self.devices
                    .iter()
                    .find(|d| self.assigned(&d.serial).is_some_and(|a| a.id == p.id))
            })
            .map(|d| protocol::device_id(&d.serial))
            .unwrap_or_default();
        let states = self
            .catalog
            .action(&key.action)
            .map_or(0, |(_, a)| a.states.len());
        // Key Logic actions stay on their key; Multi Action ones have no place.
        let in_multi_action = member.is_some()
            && profile
                .and_then(|p| p.all_pages().find(|pg| pg.id == page_id))
                .and_then(|pg| pg.keys.get(&index))
                .is_none_or(|k| k.action != actions::KEY_LOGIC);
        let desired = usize::from(key.desired_state.unwrap_or(0)).min(states.saturating_sub(1));
        let state = if in_multi_action {
            desired
        } else {
            self.plugin_keys.get(context).map_or(0, |k| k.state)
        };
        Instance {
            action: key.action.clone(),
            context: context.to_owned(),
            device,
            settings: key.settings.clone(),
            column: index % columns,
            row: index / columns,
            state: (states > 1).then_some(state),
            in_multi_action,
            desired_state: (in_multi_action && states > 1).then_some(desired),
        }
    }

    pub fn plugin_key(&mut self, context: &str, states: usize) -> &mut PluginKey {
        let k = self.plugin_keys.entry(context.to_owned()).or_default();
        let n = states.max(1);
        k.titles.resize(n, None);
        k.images.resize(n, None);
        k
    }

    /// Forgets what plugins drew on their keys once they are turned off or
    /// gone from `next`, so a key does not go on showing something old.
    fn forget_stopped(&mut self, next: &[Arc<CatalogPlugin>]) {
        let off = |p: &CatalogPlugin| matches!(p.status, Status::Disabled | Status::Blocked(_));
        let runs = |id: &str| {
            let plugin = next.iter().find(|p| p.id == id);
            plugin.is_some_and(|p| !off(p))
        };
        let stopped: HashSet<&str> = self
            .catalog
            .plugins
            .iter()
            .filter(|p| !off(p) && !runs(&p.id))
            .flat_map(|p| p.actions.iter().map(|a| a.uuid.as_str()))
            .collect();
        if stopped.is_empty() {
            return;
        }
        let gone: Vec<String> = self
            .plugin_keys
            .keys()
            .filter(|context| {
                self.key_at(context)
                    .is_some_and(|key| stopped.contains(key.action.as_str()))
            })
            .cloned()
            .collect();
        for context in gone {
            self.plugin_keys.remove(&context);
        }
    }

    /// What the states of a key's action are called: their names, else their
    /// numbers. Empty for an action without states.
    pub fn state_names(&self, key: &KeyConfig) -> Vec<String> {
        let action = self.catalog.action(&key.action);
        let states = action.map_or(&[][..], |(_, a)| &a.states);
        let name = |(i, state): (usize, &StateDef)| match state.name.trim() {
            "" => format!("State {}", i + 1),
            name => name.to_owned(),
        };
        states.iter().enumerate().map(name).collect()
    }

    fn states_of(&self, key: &KeyConfig) -> usize {
        self.catalog
            .action(&key.action)
            .map_or(1, |(_, a)| a.states.len().max(1))
    }
}

/// Starts the thread that carries out plugin requests.
pub fn start(
    state: Shared,
    runtime: Sender<Msg>,
    host: Host,
    events: Receiver<HostEvent>,
    repaint: Repaint,
) {
    let run = move || {
        let mut worker = Worker {
            state,
            runtime,
            host,
            repaint,
            face_icons: HashMap::new(),
            refused: HashSet::new(),
            blocked: Vec::new(),
            blocked_at: None,
        };
        worker.rebuild_catalog();
        while let Ok(event) = events.recv() {
            worker.handle(event);
        }
    };
    if let Err(e) = std::thread::Builder::new()
        .name("deckly-plugin-events".into())
        .spawn(run)
    {
        eprintln!("deckly: cannot start plugin thread: {e}");
    }
}

/// After another version of a plugin took its place: keeps the settings of
/// the one before, or puts those back that belong to this one. Before
/// anything this version sends is handled.
pub fn settle_settings(host: &Host, state: &Shared, id: &str) {
    let Some(plugin) = host.plugins().into_iter().find(|p| p.id == id) else {
        return;
    };
    let form = global_form(state, id);
    match crate::kept_settings::settle(&plugin, form.as_deref()) {
        Ok(false) => {}
        Ok(true) => runtime::lock(state).globals_version += 1,
        Err(e) => runtime::lock(state).notify(format!(
            "The settings that belong to this version of {id} could not be put back: {e}"
        )),
    }
}

/// What a plugin's own settings hold, for the keys that use them. Secrets are
/// references here, as in the file.
#[derive(Debug, Default, PartialEq)]
pub struct SharedSettings {
    pub settings: Value,
    /// Key and label of each required field that is not filled in.
    missing: Vec<(String, String)>,
}

impl SharedSettings {
    fn new(form: &Form, settings: Value) -> Self {
        let missing = form.missing(&settings);
        let missing = missing
            .into_iter()
            .map(|f| (f.key.clone(), f.label.clone()))
            .collect();
        Self { settings, missing }
    }

    /// The labels of what a key with this form and these settings waits for.
    fn missing_for(&self, form: Option<&Form>, settings: &Value) -> Vec<String> {
        // A choice that could use the shared value, but holds another.
        let replaced = |key: &str| {
            form.is_some_and(|form| {
                form.fields.iter().any(|f| {
                    let shares = |o: &&deckly_plugin_host::proto::Choice| {
                        o.shared.iter().any(|shared| shared == key)
                    };
                    f.options.iter().find(shares).is_some_and(|option| {
                        form.value(settings, &f.key).and_then(Value::as_str)
                            != Some(option.value.as_str())
                    })
                })
            })
        };
        self.missing
            .iter()
            .filter(|(key, _)| !replaced(key))
            .map(|(_, label)| label.clone())
            .collect()
    }
}

/// Reads the own settings of `only`, or of every plugin with a form for
/// them, into [`runtime::State::shared`]; true when that changed anything.
/// A copy that has not started or may not use them has none, and does not
/// count as waiting for any.
pub fn refresh_shared(host: &Host, state: &Shared, only: Option<&str>) -> bool {
    // One at a time, so an older reading never replaces a newer one.
    static READING: Mutex<()> = Mutex::new(());
    let _reading = READING.lock().unwrap_or_else(PoisonError::into_inner);
    let plugins = runtime::lock(state).catalog.plugins.clone();
    let mut changed = false;
    if only.is_none() {
        let has_form = |id: &String| plugins.iter().any(|p| p.id == *id && p.form.is_some());
        let shared = &mut runtime::lock(state).shared;
        let before = shared.len();
        shared.retain(|id, _| has_form(id));
        changed = shared.len() != before;
    }
    for plugin in plugins.iter().filter(|p| only.is_none_or(|id| p.id == id)) {
        let Some(form) = &plugin.form else {
            continue;
        };
        let origin = host.origin(&plugin.id);
        let owner = secrets::Owner::new(&plugin.id, origin.as_ref());
        let next = if origin.is_some() && secrets::withheld(owner).is_none() {
            SharedSettings::new(form, load_global(owner))
        } else {
            SharedSettings::default()
        };
        let shared = &mut runtime::lock(state).shared;
        if shared.get(&plugin.id).is_none_or(|old| **old != next) {
            shared.insert(plugin.id.clone(), Arc::new(next));
            changed = true;
        }
    }
    changed
}

/// The form of a plugin's own settings, as the catalog knows it.
pub fn global_form(state: &Shared, id: &str) -> Option<Arc<deckly_plugin_host::proto::Form>> {
    let s = runtime::lock(state);
    let plugin = s.catalog.plugins.iter().find(|p| p.id == id);
    plugin.and_then(|p| p.form.clone())
}

struct Worker {
    state: Shared,
    runtime: Sender<Msg>,
    host: Host,
    repaint: Repaint,
    /// Face icons by plugin and path, decoded once.
    face_icons: HashMap<(String, String), Option<Image>>,
    /// Plugins whose settings were refused since their last start, to say
    /// so once in their log.
    refused: HashSet<String>,
    /// The plugins that the notice about revoked versions names: ID, name
    /// and reason.
    blocked: Vec<(String, String, String)>,
    /// When the last of them was stopped.
    blocked_at: Option<Instant>,
}

/// Plugins that a notice about revoked versions names; more are counted.
const MAX_BLOCKED_NAMES: usize = 5;
/// Longest name or reason when a notice has several.
const MAX_BLOCKED_CHARS: usize = 60;

/// What the editor says about plugins (ID, name and reason) whose versions
/// were revoked.
fn blocked_notice(blocked: &[(String, String, String)]) -> String {
    let what_to_do = "The Marketplace window lists what you can do, under Installed";
    if let [(_, name, reason)] = blocked {
        return format!(
            "{name} was stopped: its version was revoked ({reason}). Its keys and settings stay. \
             {what_to_do}"
        );
    }
    let short = |text: &str| match text.char_indices().nth(MAX_BLOCKED_CHARS) {
        Some((end, _)) => format!("{}…", text.get(..end).unwrap_or_default().trim_end()),
        None => text.to_owned(),
    };
    let named = blocked.iter().take(MAX_BLOCKED_NAMES);
    let named = named.map(|(_, name, why)| format!("{} ({})", short(name), short(why)));
    let mut names = named.collect::<Vec<_>>().join(", ");
    let more = blocked.len().saturating_sub(MAX_BLOCKED_NAMES);
    if more > 0 {
        names.push_str(&format!(" and {more} more"));
    }
    format!(
        "{} plugins were stopped because their versions were revoked: {names}. Their keys and \
         settings stay. {what_to_do}",
        blocked.len()
    )
}

/// Face icons kept decoded; more start the cache over.
const MAX_FACE_ICONS: usize = 256;

impl Worker {
    fn redraw(&self) {
        let _ = self.runtime.send(Msg::Redraw);
        (self.repaint)();
    }

    fn handle(&mut self, event: HostEvent) {
        match event {
            HostEvent::Changed => self.rebuild_catalog(),
            HostEvent::Blocked { plugin, reason } => {
                // Several come one after another, and there is one notice.
                let shown = self.blocked_at.is_some_and(|at| at.elapsed() < NOTICE_TIME);
                if !shown {
                    self.blocked.clear();
                }
                self.blocked_at = Some(Instant::now());
                self.blocked.retain(|(id, ..)| *id != plugin);
                let mut state = runtime::lock(&self.state);
                let name = state.catalog.plugins.iter().find(|p| p.id == plugin);
                let name = name.map_or_else(|| plugin.clone(), |p| p.name.clone());
                self.blocked.push((plugin, name, reason));
                state.notify(blocked_notice(&self.blocked));
            }
            HostEvent::Started(id) => {
                self.refused.remove(&id);
                settle_settings(&self.host, &self.state, &id);
                let _ = self.runtime.send(Msg::PluginStarted(id));
            }
            HostEvent::Command {
                plugin,
                origin,
                withheld,
                command,
            } => {
                if !self.refuses(&plugin, origin.as_ref(), withheld, &command) {
                    self.command(&plugin, origin.as_ref(), command);
                }
            }
            HostEvent::InspectorCommand {
                plugin,
                origin,
                withheld,
                instance,
                command,
            } => {
                if !self.refuses(&plugin, origin.as_ref(), withheld, &command) {
                    self.inspector_command(&plugin, origin.as_ref(), &instance, command);
                }
            }
        }
    }

    /// Re-reads the plugin list. Images are decoded again only for plugins
    /// whose manifest changed.
    fn rebuild_catalog(&mut self) {
        let old: HashMap<String, Arc<CatalogPlugin>> = runtime::lock(&self.state)
            .catalog
            .plugins
            .iter()
            .map(|p| (p.id.clone(), p.clone()))
            .collect();
        let mut plugins = Vec::new();
        for p in self.host.plugins() {
            let Some(m) = &p.manifest else {
                plugins.push(Arc::new(CatalogPlugin {
                    id: p.id.clone(),
                    name: p.id.clone(),
                    version: String::new(),
                    author: String::new(),
                    category: p.id.clone(),
                    category_icon: None,
                    icon: None,
                    actions: Vec::new(),
                    status: p.status.clone(),
                    dir: p.dir.clone(),
                    dev_source: p.source.clone(),
                    official_only: false,
                    form: None,
                    source: 0,
                }));
                continue;
            };
            if m.offers_nothing() {
                continue;
            }
            let source = Arc::as_ptr(m) as usize;
            if let Some(prev) = old.get(&p.id).filter(|o| o.source == source) {
                let mut next = (**prev).clone();
                next.status = p.status.clone();
                next.dev_source.clone_from(&p.source);
                plugins.push(Arc::new(next));
                continue;
            }
            let image = |rel: &str| load_file_image(&p.dir, rel).map(key_image);
            let form_of = |uuid: &str| {
                m.deckly
                    .as_ref()
                    .and_then(|d| d.action(uuid)?.form.clone())
                    .filter(|f| !f.is_empty())
                    .map(Arc::new)
            };
            let actions = m
                .actions
                .iter()
                .filter(|a| a.on_keys())
                .map(|a| CatalogAction {
                    uuid: a.uuid.clone(),
                    name: a.name.clone(),
                    tooltip: a.tooltip.clone(),
                    icon: image(&a.icon),
                    states: a
                        .states
                        .iter()
                        .map(|s| StateDef {
                            name: s.name.clone(),
                            image: image(&s.image),
                            icon: image(&s.icon),
                            background: s.background,
                            title: if s.show_title {
                                s.title.clone()
                            } else {
                                String::new()
                            },
                        })
                        .collect(),
                    automatic_states: a.automatic_states,
                    has_inspector: !a.property_inspector.is_empty()
                        || !m.property_inspector.is_empty(),
                    visible: a.visible,
                    in_multi_actions: a.in_multi_actions,
                    in_key_logic: a.in_key_logic,
                    form: form_of(&a.uuid),
                })
                .collect();
            plugins.push(Arc::new(CatalogPlugin {
                id: p.id.clone(),
                name: m.name.clone(),
                version: m.version.clone(),
                author: m.author.clone(),
                category: m.category_name().to_owned(),
                category_icon: image(&m.category_icon),
                icon: image(&m.icon),
                actions,
                status: p.status.clone(),
                dir: p.dir.clone(),
                dev_source: p.source.clone(),
                official_only: deckly_plugin_host::manifest::needs_official_app(&p.dir),
                form: m
                    .deckly
                    .as_ref()
                    .and_then(|d| d.form.clone())
                    .filter(|f| !f.is_empty())
                    .map(Arc::new),
                source,
            }));
        }
        let mut state = runtime::lock(&self.state);
        state.forget_stopped(&plugins);
        state.catalog = Catalog { plugins };
        drop(state);
        refresh_shared(&self.host, &self.state, None);
        self.redraw();
    }

    /// Whether a command would store settings from a copy that may not have
    /// the plugin's, or from a process started (`withheld`) before the copy
    /// was allowed them. It got empty ones, and storing what it makes of
    /// them would lose the ones there are.
    fn refuses(
        &mut self,
        plugin: &str,
        origin: Option<&Origin>,
        withheld: bool,
        command: &Command,
    ) -> bool {
        let stores = matches!(
            command,
            Command::SetSettings { .. } | Command::SetGlobalSettings { .. }
        );
        if !stores || (!withheld && secrets::may_use(secrets::Owner::new(plugin, origin))) {
            return false;
        }
        if self.refused.insert(plugin.to_owned()) {
            self.log(
                plugin,
                "its settings are not stored until you let this copy use the keys' settings \
                 and it has started again",
            );
        }
        true
    }

    /// `origin` is that of the copy that sent the command: the settings and
    /// secrets in what it sends are that copy's.
    fn command(&mut self, plugin: &str, origin: Option<&Origin>, command: Command) {
        let owner = secrets::Owner::new(plugin, origin);
        match command {
            Command::SetTitle {
                context,
                title,
                state,
            } => {
                let mut s = runtime::lock(&self.state);
                let Some(key) = s.own_key(plugin, &context) else {
                    return;
                };
                let n = s.states_of(&key);
                let k = s.plugin_key(&context, n);
                let title = title.filter(|t| !t.is_empty());
                set_for_states(&mut k.titles, state, title);
                drop(s);
                self.redraw();
            }
            Command::SetImage {
                context,
                image,
                state,
            } => {
                let Some(dir) = self.plugin_dir(plugin) else {
                    return;
                };
                if runtime::lock(&self.state)
                    .own_key(plugin, &context)
                    .is_none()
                {
                    return;
                }
                // Decoded without holding the lock.
                let image = match image {
                    Some(data) => match decode_plugin_image(&data, &dir) {
                        Ok(img) => Some(key_image(img)),
                        Err(e) => {
                            self.log(plugin, &format!("setImage: {e}"));
                            return;
                        }
                    },
                    None => None,
                };
                let mut s = runtime::lock(&self.state);
                let Some(key) = s.own_key(plugin, &context) else {
                    return;
                };
                let n = s.states_of(&key);
                let k = s.plugin_key(&context, n);
                set_for_states(&mut k.images, state, image);
                drop(s);
                self.redraw();
            }
            Command::SetImageData {
                context,
                format,
                data,
                state,
            } => {
                if runtime::lock(&self.state)
                    .own_key(plugin, &context)
                    .is_none()
                {
                    return;
                }
                let image = match deckly_draw::decode_plugin_image(format, data, SVG_SIZE) {
                    Ok(img) => key_image(img),
                    Err(e) => {
                        self.log(plugin, &format!("set_image: {e}"));
                        return;
                    }
                };
                let mut s = runtime::lock(&self.state);
                let Some(key) = s.own_key(plugin, &context) else {
                    return;
                };
                let n = s.states_of(&key);
                let k = s.plugin_key(&context, n);
                set_for_states(&mut k.images, state, Some(image));
                drop(s);
                self.redraw();
            }
            Command::SetFace { context, face } => {
                if runtime::lock(&self.state)
                    .own_key(plugin, &context)
                    .is_none()
                {
                    return;
                }
                let shown = face.map(|face| {
                    let icon = face.icon.as_deref().and_then(|p| self.face_icon(plugin, p));
                    Arc::new(ShownFace { face, icon })
                });
                let mut s = runtime::lock(&self.state);
                let Some(key) = s.own_key(plugin, &context) else {
                    return;
                };
                let n = s.states_of(&key);
                s.plugin_key(&context, n).face = shown;
                drop(s);
                self.redraw();
            }
            Command::SetState { context, state } => {
                let mut s = runtime::lock(&self.state);
                let Some(key) = s.own_key(plugin, &context) else {
                    return;
                };
                let n = s.states_of(&key);
                s.plugin_key(&context, n).state = state.min(n - 1);
                drop(s);
                self.redraw();
            }
            Command::ShowAlert { context } => self.mark(plugin, &context, Mark::Alert),
            Command::ShowOk { context } => self.mark(plugin, &context, Mark::Ok),
            Command::SetSettings { context, settings } => {
                if let Some(instance) = self.store_settings(plugin, origin, &context, settings) {
                    self.host
                        .send_to_inspector(&context, instance.event("didReceiveSettings"));
                }
            }
            Command::GetSettings { context } => {
                let s = runtime::lock(&self.state);
                if let Some(key) = s.own_key(plugin, &context) {
                    let msg = s.instance(&context, &key).event("didReceiveSettings");
                    drop(s);
                    self.host.send(plugin, msg);
                }
            }
            Command::SetGlobalSettings { mut settings } => {
                if let Err(e) = keep_global_secrets(&self.state, owner, &mut settings) {
                    self.log(plugin, &format!("a secret was not stored: {e}"));
                }
                self.save_global(owner, &settings);
                runtime::lock(&self.state).globals_version += 1;
                if refresh_shared(&self.host, &self.state, Some(plugin)) {
                    self.redraw();
                }
                (self.repaint)();
                if self
                    .host
                    .inspector()
                    .is_some_and(|i| self.owns_action(plugin, &i.action))
                {
                    let msg = protocol::did_receive_global_settings(&settings);
                    if let Some(i) = self.host.inspector() {
                        self.host.send_to_inspector(&i.context, msg);
                    }
                }
            }
            Command::GetGlobalSettings => {
                let msg = protocol::did_receive_global_settings(&load_global(owner));
                self.host.send(plugin, msg);
            }
            Command::OpenUrl { url } => self.open_url(plugin, &url),
            Command::SwitchToProfile {
                device,
                profile,
                page,
            } => {
                if let Err(e) = self.switch_to_profile(plugin, &device, profile, page) {
                    self.log(plugin, &format!("switchToProfile: {e}"));
                }
            }
            Command::LogMessage { .. }
            | Command::SendToPropertyInspector { .. }
            | Command::SendToPlugin { .. } => {}
            Command::Choices {
                request,
                options,
                error,
            } => {
                let answer = match error {
                    Some(e) => Err(e),
                    None => Ok(options),
                };
                runtime::lock(&self.state)
                    .choices
                    .answer(plugin, request, answer);
                (self.repaint)();
            }
            Command::Other(event) => self.log(plugin, &format!("{event} is not supported yet")),
        }
    }

    /// Shows one of the plugin's own profiles on a device, bringing it in on
    /// first use; no name goes back to the profile shown before.
    fn switch_to_profile(
        &self,
        plugin: &str,
        device: &str,
        name: Option<String>,
        page: Option<usize>,
    ) -> Result<(), String> {
        let (serial, kind) = runtime::lock(&self.state)
            .devices
            .iter()
            .find(|d| protocol::device_id(&d.serial) == device)
            .map(|d| (d.serial.clone(), d.model.kind))
            .ok_or("unknown device")?;
        let id = match name {
            Some(name) => {
                let dir = self.plugin_dir(plugin).ok_or("unknown plugin")?;
                // Only profiles the manifest lists, so a plugin cannot point
                // Deckly at other files.
                let listed = self.host.plugins().iter().any(|p| {
                    p.id == plugin
                        && p.manifest
                            .as_ref()
                            .is_some_and(|m| m.profiles.contains(&name))
                });
                if !listed {
                    return Err(format!("{name} is not a profile of this plugin"));
                }
                let file = deckly_plugin_host::manifest::find_file(
                    &dir,
                    &format!("{name}.streamDeckProfile"),
                )
                .ok_or(format!("the file of profile {name} is missing"))?;
                crate::transfer::import_bundled(&file, &self.state)?
            }
            None => runtime::lock(&self.state)
                .previous
                .get(&serial)
                .cloned()
                .ok_or("there is no previous profile")?,
        };
        let mut s = runtime::lock(&self.state);
        let profile = s.profile(&id).ok_or("that profile no longer exists")?;
        if profile.device != kind {
            return Err("that profile is for another device model".into());
        }
        s.assign(&serial, id.clone());
        s.set_folder_path(&id, Vec::new());
        if let Some(page) = page {
            s.set_page(&id, page);
        }
        drop(s);
        let _ = self.runtime.send(Msg::Refresh);
        (self.repaint)();
        Ok(())
    }

    fn inspector_command(
        &mut self,
        plugin: &str,
        origin: Option<&Origin>,
        instance: &Instance,
        command: Command,
    ) {
        let owner = secrets::Owner::new(plugin, origin);
        let context = &instance.context;
        match command {
            Command::SetSettings { settings, .. } => {
                if let Some(updated) = self.store_settings(plugin, origin, context, settings) {
                    self.host.send(plugin, updated.event("didReceiveSettings"));
                }
            }
            Command::GetSettings { .. } => {
                let s = runtime::lock(&self.state);
                if let Some(key) = s.own_key(plugin, context) {
                    let msg = s.instance(context, &key).event("didReceiveSettings");
                    drop(s);
                    self.host.send_to_inspector(context, msg);
                }
            }
            Command::SetGlobalSettings { settings } => {
                self.save_global(owner, &settings);
                self.host
                    .send(plugin, protocol::did_receive_global_settings(&settings));
            }
            Command::GetGlobalSettings => {
                let msg = protocol::did_receive_global_settings(&load_global(owner));
                self.host.send_to_inspector(context, msg);
            }
            Command::OpenUrl { url } => self.open_url(plugin, &url),
            _ => {}
        }
    }

    fn owns_action(&self, plugin: &str, action: &str) -> bool {
        runtime::lock(&self.state)
            .catalog
            .action(action)
            .is_some_and(|(p, _)| p.id == plugin)
    }

    /// A face icon from the plugin's folder, decoded once.
    fn face_icon(&mut self, plugin: &str, path: &str) -> Option<Image> {
        let id = (plugin.to_owned(), path.to_owned());
        if let Some(icon) = self.face_icons.get(&id) {
            return icon.clone();
        }
        let icon = self
            .plugin_dir(plugin)
            .and_then(|dir| load_file_image(&dir, path))
            .map(key_image);
        if icon.is_none() {
            self.log(plugin, &format!("face icon {path} cannot be read"));
        }
        if self.face_icons.len() >= MAX_FACE_ICONS {
            self.face_icons.clear();
        }
        self.face_icons.insert(id, icon.clone());
        icon
    }

    fn plugin_dir(&self, plugin: &str) -> Option<PathBuf> {
        runtime::lock(&self.state)
            .catalog
            .plugins
            .iter()
            .find(|p| p.id == plugin)
            .map(|p| p.dir.clone())
    }

    fn mark(&self, plugin: &str, context: &str, mark: Mark) {
        let mut s = runtime::lock(&self.state);
        let Some(key) = s.own_key(plugin, context) else {
            return;
        };
        let n = s.states_of(&key);
        let until = Instant::now() + mark.style(&s.settings.feedback_marks).duration();
        s.plugin_key(context, n).mark = Some((mark, until));
        drop(s);
        self.redraw();
    }

    /// Saves new settings into the key's profile; returns the updated key
    /// as its plugin sees it.
    fn store_settings(
        &self,
        plugin: &str,
        origin: Option<&Origin>,
        context: &str,
        mut settings: Value,
    ) -> Option<Instance> {
        let s = runtime::lock(&self.state);
        let own = s.own_key(plugin, context)?;
        let form = s
            .catalog
            .action(&own.action)
            .and_then(|(_, a)| a.form.clone());
        // The store may take seconds to answer; the editor and the device
        // must not wait for it behind the state lock.
        drop(s);
        // A Deckly plugin's secrets go to the secret store, not the profile.
        if let Some(form) = form.filter(|f| f.secrets().next().is_some())
            && let Err(e) = secrets::keep(
                secrets::vault(),
                secrets::Owner::new(plugin, origin),
                &form,
                &own.settings,
                &mut settings,
                &|_| secrets::new_id(),
            )
        {
            self.log(plugin, &format!("a secret was not stored: {e}"));
        }
        let mut s = runtime::lock(&self.state);
        // The key changed while the lock was free (the user edited or
        // removed it): the plugin's settings were for the old one.
        if s.own_key(plugin, context).as_ref() != Some(&own) {
            return None;
        }
        let (page_id, index, member) = parse_context(context)?;
        let (profile_id, page) = s.page_mut(page_id)?;
        let key = page.keys.get_mut(&index)?;
        let key = match member {
            Some((list, i)) => key.groups.get_mut(list)?.get_mut(i)?,
            None => key,
        };
        key.settings = settings;
        let key = key.clone();
        if let Some(Err(e)) = s.profile(&profile_id).map(store::save_profile) {
            s.notify(format!("Cannot save profile: {e}"));
        }
        Some(s.instance(context, &key))
    }

    fn save_global(&self, owner: secrets::Owner<'_>, settings: &Value) {
        if let Err(e) = store_global(owner, settings) {
            self.log(owner.plugin, &format!("cannot save global settings: {e}"));
        }
    }

    fn open_url(&self, plugin: &str, url: &str) {
        let url = url.trim();
        // Plugins may open web pages only, not files or programs.
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            self.log(plugin, &format!("openUrl refused: {url}"));
            return;
        }
        if let Err(e) = os::open_url(url) {
            self.log(plugin, &format!("openUrl: {e}"));
        }
    }

    fn log(&self, plugin: &str, text: &str) {
        use std::io::Write;
        let path = self.host.logs_dir().join(format!("{plugin}.log"));
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "[deckly] {text}");
        }
    }
}

/// Keys of `after` whose action or settings differ from `before`'s, by
/// context, folder keys and Multi Action members included.
fn changed_keys(
    before: &deckly_core::Profile,
    after: &deckly_core::Profile,
) -> Vec<(String, KeyConfig)> {
    fn keys(profile: &deckly_core::Profile) -> HashMap<String, &KeyConfig> {
        let mut out = HashMap::new();
        for page in profile.all_pages() {
            for (&index, key) in &page.keys {
                out.insert(context(&page.id, index), key);
                for (list, members) in key.groups.iter().enumerate() {
                    for (member, key) in members.iter().enumerate() {
                        out.insert(member_context(&page.id, index, list, member), key);
                    }
                }
            }
        }
        out
    }
    let old = keys(before);
    keys(after)
        .into_iter()
        .filter(|(context, key)| {
            old.get(context)
                .is_none_or(|was| was.action != key.action || was.settings != key.settings)
        })
        .map(|(context, key)| (context, key.clone()))
        .collect()
}

/// What plugins must hear after undo or redo replaced `before` with
/// `after`: each of their keys whose settings came back, by plugin. Built
/// under the state lock; sent after it.
pub fn restored_settings(
    state: &State,
    before: &deckly_core::Profile,
    after: &deckly_core::Profile,
) -> Vec<(String, Instance)> {
    changed_keys(before, after)
        .into_iter()
        .filter_map(|(context, key)| {
            let (plugin, _) = state.catalog.action(&key.action)?;
            Some((plugin.id.clone(), state.instance(&context, &key)))
        })
        .collect()
}

/// Sets one state's value, or every state's when no state is given.
fn set_for_states<T: Clone>(slots: &mut [Option<T>], state: Option<usize>, value: Option<T>) {
    match state {
        Some(i) => {
            if let Some(slot) = slots.get_mut(i) {
                *slot = value;
            }
        }
        None => slots.fill(value),
    }
}

/// Takes the secrets out of global settings a Deckly plugin sent, keeping
/// references in the file instead.
fn keep_global_secrets(
    state: &Shared,
    owner: secrets::Owner<'_>,
    settings: &mut Value,
) -> Result<(), String> {
    let plugin = owner.plugin;
    let form = global_form(state, plugin);
    match form.filter(|f| f.secrets().next().is_some()) {
        Some(form) => secrets::keep(
            secrets::vault(),
            owner,
            &form,
            &load_global(owner),
            settings,
            &secrets::global_id,
        ),
        None => Ok(()),
    }
}

/// Saves the global settings of a plugin's copy, as its plugin-wide form
/// edits them; refused for a copy that may not use what the plugin saved.
/// Written next to the old ones and swapped in, so a write that fails or is
/// interrupted leaves those whole.
pub fn store_global(owner: secrets::Owner<'_>, settings: &Value) -> Result<(), String> {
    let path = global_settings_file(owner)?;
    let text = settings.to_string();
    if text.len() > MAX_GLOBAL_SETTINGS_BYTES {
        return Err("the settings are too large".into());
    }
    let dir = path.parent().ok_or("no configuration folder")?;
    std::fs::create_dir_all(dir)
        .and_then(|()| tempfile::NamedTempFile::new_in(dir))
        .and_then(|mut file| {
            // The form saves on every edit. Write the entire temporary
            // file before the atomic rename, without an fsync per keystroke.
            std::io::Write::write_all(&mut file, text.as_bytes())?;
            swap_in(file, &path)
        })
        .map_err(|e| e.to_string())
}

/// Held while a file with global settings is read or swapped: Windows does
/// not replace a file that is open.
static GLOBAL_FILES: RwLock<()> = RwLock::new(());

/// Puts the written file in the place of the old one. Another program, such
/// as a virus scanner, may have that open for a moment.
fn swap_in(mut file: tempfile::NamedTempFile, path: &Path) -> std::io::Result<()> {
    const TRIES: u32 = 20;
    let _swapping = GLOBAL_FILES.write().unwrap_or_else(PoisonError::into_inner);
    for _ in 1..TRIES {
        match file.persist(path) {
            Err(e) if cfg!(windows) && e.error.kind() == std::io::ErrorKind::PermissionDenied => {
                file = e.file;
                std::thread::sleep(Duration::from_millis(10));
            }
            done => return done.map(drop).map_err(|e| e.error),
        }
    }
    file.persist(path).map(drop).map_err(|e| e.error)
}

/// The folder in the configuration folder that holds global settings.
pub const GLOBALS_FOLDER: &str = "plugin-data";
/// The folder in there for those with a scope, `<plugin id>.d/<scope>.json`.
/// The suffixes keep names apart that differ only in a dot at the end,
/// which Windows drops.
const BY_ORIGIN: &str = "by-origin";

/// Where the global settings of a plugin's copy are, or why the copy may
/// not have any.
fn global_settings_file(owner: secrets::Owner<'_>) -> Result<PathBuf, String> {
    let scope = secrets::global_scope(owner)?;
    global_settings_path(owner.plugin, scope)
}

fn global_settings_path(plugin: &str, scope: Option<String>) -> Result<PathBuf, String> {
    let dir = store::config_dir()
        .ok_or("no configuration folder")?
        .join(GLOBALS_FOLDER);
    Ok(match scope {
        None => dir.join(format!("{plugin}.json")),
        Some(scope) => dir
            .join(BY_ORIGIN)
            .join(format!("{plugin}.d"))
            .join(format!("{scope}.json")),
    })
}

/// Whether the plugin's copy from `origin` has global settings. If that
/// cannot be told, it may have some.
pub fn has_global(plugin: &str, origin: &Origin) -> bool {
    secrets::kept_under(plugin, origin)
        .and_then(|scope| global_settings_path(plugin, scope))
        .map_or(true, |path| path.try_exists().unwrap_or(true))
}

/// Deletes the global settings of the plugin's copy from `origin`; those of
/// other copies and the settings of its keys stay.
pub fn forget_global(plugin: &str, origin: &Origin) -> Result<(), String> {
    let path = global_settings_path(plugin, secrets::kept_under(plugin, origin)?)?;
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("cannot delete {}: {e}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Whether `name`, inside [`GLOBALS_FOLDER`], is a file Deckly keeps global
/// settings in.
pub fn is_global_settings_name(name: &str) -> bool {
    use deckly_plugin_host::manifest::valid_uuid;
    let Some(name) = name.strip_suffix(".json") else {
        return false;
    };
    let mut parts = name.split('/');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(id), None, None, None) => valid_uuid(id),
        (Some(BY_ORIGIN), Some(folder), Some(scope), None) => {
            folder.strip_suffix(".d").is_some_and(valid_uuid) && secrets::valid_scope(scope)
        }
        _ => false,
    }
}

/// Whether there are global settings of a plugin (a valid id) under the
/// name from before origins were told apart.
pub fn has_older_global(plugin: &str) -> bool {
    store::config_dir().is_some_and(|d| {
        d.join(GLOBALS_FOLDER)
            .join(format!("{plugin}.json"))
            .is_file()
    })
}

/// The global settings of a plugin's copy; none for one that may not use
/// what the plugin saved.
pub fn load_global(owner: secrets::Owner<'_>) -> Value {
    let path = global_settings_file(owner);
    let _reading = GLOBAL_FILES.read().unwrap_or_else(PoisonError::into_inner);
    path.ok()
        .filter(|p| std::fs::metadata(p).is_ok_and(|m| m.len() <= MAX_GLOBAL_SETTINGS_BYTES as u64))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

/// Loads a manifest image (PNG or SVG).
fn load_file_image(dir: &Path, relative: &str) -> Option<RgbaImage> {
    let path = image_file(dir, relative)?;
    match decode_picture(&path) {
        Ok(img) => Some(img),
        Err(e) => {
            eprintln!("deckly: plugin image {}: {e}", path.display());
            None
        }
    }
}

/// Decodes a picture file: an SVG or anything [`render::decode_file`] reads.
pub fn decode_picture(path: &Path) -> Result<RgbaImage, String> {
    if path.extension().is_none_or(|e| e != "svg") {
        return render::decode_file(path);
    }
    let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if len > MAX_IMAGE_DATA as u64 {
        return Err("file is too large".into());
    }
    std::fs::read(path)
        .map_err(|e| e.to_string())
        .and_then(|bytes| render_svg(&bytes, SVG_SIZE))
}

/// Decodes what a plugin sends with `setImage`: a data URL (PNG, JPEG, SVG;
/// base64 or URL-encoded) or a path inside the plugin folder.
pub fn decode_plugin_image(data: &str, dir: &Path) -> Result<RgbaImage, String> {
    if data.len() > MAX_IMAGE_DATA {
        return Err("image is too large".into());
    }
    let Some(rest) = data.strip_prefix("data:") else {
        let path = safe_join(dir, data).ok_or("image path outside the plugin")?;
        return load_file_image(dir, data)
            .or_else(|| render::decode_file(&path).ok())
            .ok_or_else(|| "cannot read the image file".into());
    };
    let (meta, payload) = rest.split_once(',').ok_or("malformed data URL")?;
    let bytes = if meta.ends_with(";base64") {
        base64(payload).ok_or("bad base64 data")?
    } else {
        percent_decode(payload)
    };
    if meta.starts_with("image/svg") {
        render_svg(&bytes, SVG_SIZE)
    } else {
        let img = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
        if img.width() > 2048 || img.height() > 2048 {
            return Err("image is too large".into());
        }
        Ok(img.into_rgba8())
    }
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match (bytes[i], bytes.get(i + 1), bytes.get(i + 2)) {
            (b'%', Some(&h), Some(&l)) if hex(h).is_some() && hex(l).is_some() => {
                out.push((hex(h).unwrap_or(0) * 16 + hex(l).unwrap_or(0)) as u8);
                i += 3;
            }
            (b, _, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn a_key_waits_only_for_settings_it_uses() {
        let own: Form = serde_json::from_value(json!({"fields": [
            {"kind": "text", "key": "address", "label": "Address", "required": true},
            {"kind": "secret", "key": "password", "label": "Password", "required": true}
        ]}))
        .unwrap();
        let shared = SharedSettings::new(&own, json!({}));
        assert_eq!(
            shared.missing_for(None, &json!({})),
            ["Address", "Password"]
        );
        // A key with a connection of its own does not wait for the shared one.
        let form: Form = serde_json::from_value(json!({"fields": [
            {"kind": "choice", "key": "at", "label": "Connection", "default": "inherit",
             "options": [
                {"value": "inherit", "shared": ["address", "password"]},
                {"value": "own", "label": "Another"}
             ]}
        ]}))
        .unwrap();
        assert_eq!(shared.missing_for(Some(&form), &json!({})).len(), 2);
        assert!(
            shared
                .missing_for(Some(&form), &json!({"at": "own"}))
                .is_empty()
        );
        // Filled in, the secret by its reference.
        let filled =
            json!({"address": "localhost", "password": {"deckly_secret": "global.password"}});
        assert!(
            SharedSettings::new(&own, filled)
                .missing_for(None, &json!({}))
                .is_empty()
        );
    }

    /// Regression: the settings file was cut short first and written after,
    /// so a full disk emptied it.
    #[cfg(unix)]
    #[test]
    fn global_settings_survive_a_write_that_fails_halfway() {
        // A file size limit fails the write as a full disk does; it is set
        // for a process of its own.
        let done = std::process::Command::new("sh")
            .args(["-c", "trap '' XFSZ; ulimit -f 8; exec \"$@\"", "sh"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "plugins::tests::on_a_small_file_limit"])
            .args(["--ignored", "--nocapture"])
            .env("DECKLY_SMALL_FILE_LIMIT", "1")
            // Not inherited: when this output goes to a file that is over
            // the limit already, the other process could not write there.
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    }

    #[test]
    #[ignore = "run by another test, with a file size limit"]
    fn on_a_small_file_limit() {
        if std::env::var_os("DECKLY_SMALL_FILE_LIMIT").is_none() {
            return;
        }
        let plugin = secrets::Owner::new("com.example.halfway", Some(&Origin::Manual));
        let old = json!({"city": "Vilnius"});
        store_global(plugin, &old).unwrap();
        let large = json!({"city": "x".repeat(64 * 1024)});
        store_global(plugin, &large).unwrap_err();
        assert_eq!(load_global(plugin), old);
    }

    /// Regression: on Windows, settings that something else in Deckly was
    /// reading at that moment could not be replaced.
    #[test]
    fn settings_are_saved_while_they_are_read() {
        let plugin = secrets::Owner::new("com.example.busy", Some(&Origin::Manual));
        store_global(plugin, &json!({"n": 0})).unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    while !done.load(std::sync::atomic::Ordering::Relaxed) {
                        assert!(load_global(plugin)["n"].is_number());
                    }
                });
            }
            let saved = (1..=200).try_for_each(|n| store_global(plugin, &json!({"n": n})));
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            saved.unwrap();
        });
        assert_eq!(load_global(plugin), json!({"n": 200}));
    }

    /// Regression: global settings were kept by plugin id alone, so a copy
    /// from elsewhere read the tokens another had saved and could replace
    /// them, and so it was with the settings of keys.
    #[test]
    fn a_copy_from_elsewhere_neither_reads_nor_replaces_what_a_plugin_saved() {
        let plugin = "com.example.globals";
        let root = store::config_dir().unwrap().join("globals-test");
        let (tx, _events) = std::sync::mpsc::channel();
        let host = Host::start(
            deckly_plugin_host::Config {
                plugins_dir: root.join("plugins"),
                logs_dir: root.join("logs"),
                web_helper: None,
                node: None,
                wine: None,
                runtimes_dir: root.join("runtimes"),
                provenance_dir: root.join("installs"),
                guard: None,
                app: deckly_plugin_host::AppInfo {
                    language: "en".into(),
                    platform_version: String::new(),
                    font: String::new(),
                },
                dev: None,
                revoked: None,
            },
            tx,
        )
        .unwrap();
        let mut state = State::new(vec![], deckly_core::Settings::default());
        let action = CatalogAction {
            uuid: format!("{plugin}.a"),
            name: "A".into(),
            tooltip: String::new(),
            icon: None,
            states: vec![],
            automatic_states: true,
            has_inspector: false,
            visible: true,
            in_multi_actions: true,
            in_key_logic: true,
            form: None,
        };
        state.catalog.plugins.push(Arc::new(CatalogPlugin {
            id: plugin.into(),
            name: plugin.into(),
            version: String::new(),
            author: String::new(),
            category: String::new(),
            category_icon: None,
            icon: None,
            actions: vec![action],
            status: Status::Running,
            dir: PathBuf::new(),
            official_only: false,
            form: None,
            dev_source: None,
            source: 0,
        }));
        let mut profile = deckly_core::Profile::new("Globals", DeviceKind::Mk2);
        let key = context(&profile.pages[0].id, 0);
        profile.pages[0]
            .keys
            .insert(0, KeyConfig::new(format!("{plugin}.a"), json!({})));
        state.profiles.push(profile);
        let (runtime, _msgs) = std::sync::mpsc::channel();
        let mut worker = Worker {
            state: Arc::new(std::sync::Mutex::new(state)),
            runtime,
            host,
            repaint: Arc::new(|| {}),
            face_icons: HashMap::new(),
            refused: HashSet::new(),
            blocked: Vec::new(),
            blocked_at: None,
        };
        let key_settings = |w: &Worker| {
            let s = runtime::lock(&w.state);
            s.key_at(&key).unwrap().settings
        };
        // `withheld`: from a process started without settings.
        let save = |w: &mut Worker, origin: &Origin, withheld: bool, token: &str| {
            let settings = json!({"token": token});
            let command = Command::SetGlobalSettings {
                settings: settings.clone(),
            };
            let sent = |command| HostEvent::Command {
                plugin: plugin.into(),
                origin: Some(origin.clone()),
                withheld,
                command,
            };
            w.handle(sent(command));
            let command = Command::SetSettings {
                context: key.clone(),
                settings: settings.clone(),
            };
            w.handle(sent(command));
            // And from its settings page.
            let instance = {
                let s = runtime::lock(&w.state);
                s.instance(&key, &s.key_at(&key).unwrap())
            };
            w.handle(HostEvent::InspectorCommand {
                plugin: plugin.into(),
                origin: Some(origin.clone()),
                withheld,
                instance,
                command: Command::SetGlobalSettings { settings },
            });
        };
        let acme = Origin::marketplace("acme").unwrap();
        let old = secrets::Owner::new(plugin, Some(&Origin::Manual));
        let new = secrets::Owner::new(plugin, Some(&acme));

        // The copy that was there before goes on with the file from before.
        store_global(old, &json!({"token": "before"})).unwrap();
        assert!(has_older_global(plugin));
        save(&mut worker, &Origin::Manual, false, "old");
        assert_eq!(load_global(old), json!({"token": "old"}));
        assert_eq!(key_settings(&worker), json!({"token": "old"}));

        assert_eq!(load_global(new), json!({}));
        save(&mut worker, &acme, true, "new");
        assert_eq!(load_global(old), json!({"token": "old"}));
        assert_eq!(key_settings(&worker), json!({"token": "old"}));

        // Allowed, it starts without global settings; the other copy's are
        // there when that one comes back.
        secrets::allow(new).unwrap();
        assert_eq!(load_global(new), json!({}));
        assert_eq!(load_global(old), json!({}));
        // Until it restarts, it still works with the empty settings it got.
        save(&mut worker, &acme, true, "too soon");
        assert_eq!(load_global(new), json!({}));
        assert_eq!(key_settings(&worker), json!({"token": "old"}));
        save(&mut worker, &acme, false, "new");
        assert_eq!(load_global(new), json!({"token": "new"}));
        assert_eq!(key_settings(&worker), json!({"token": "new"}));
        // What the first copy sent before it was replaced comes too late.
        save(&mut worker, &Origin::Manual, false, "late");
        assert_eq!(key_settings(&worker), json!({"token": "new"}));
        // The same when that copy comes back.
        secrets::allow(old).unwrap();
        save(&mut worker, &Origin::Manual, true, "too soon");
        assert_eq!(load_global(old), json!({"token": "old"}));
        assert_eq!(key_settings(&worker), json!({"token": "new"}));
        worker.host.shutdown();
    }

    #[test]
    fn only_files_of_global_settings_are_taken_from_a_backup() {
        for good in [
            "com.example.a.json",
            "by-origin/com.example.a.d/marketplace.acme.json",
            "by-origin/com.example.a.d/development.json",
        ] {
            assert!(is_global_settings_name(good), "{good}");
        }
        for bad in [
            "com.example.a.txt",
            "x/com.example.a.json",
            "by-origin/com.example.a.json",
            "by-origin/com.example.a/manual.json",
            "by-origin/../manual.json",
            "by-origin/com.example.a.d/other.json",
            "by-origin/com.example.a.d/manual/x.json",
        ] {
            assert!(!is_global_settings_name(bad), "{bad}");
        }
    }

    #[test]
    fn a_notice_names_every_revoked_plugin_up_to_a_limit() {
        let blocked = |n: usize| -> Vec<_> {
            let one = |n| {
                (
                    format!("com.example.p{n}"),
                    format!("P{n}"),
                    "It is bad".into(),
                )
            };
            (1..=n).map(one).collect()
        };
        let one = blocked_notice(&blocked(1));
        assert!(one.starts_with("P1 was stopped: its version was revoked (It is bad)."));
        let two = blocked_notice(&blocked(2));
        assert!(two.starts_with("2 plugins were stopped"), "{two}");
        assert!(
            two.contains("P1 (It is bad), P2 (It is bad). Their keys"),
            "{two}"
        );
        let many = blocked_notice(&blocked(1000));
        assert!(many.contains("P5 (It is bad) and 995 more."), "{many}");
        assert!(!many.contains("P6"), "{many}");
        // However long the texts are.
        let long: Vec<_> = (0..1000)
            .map(|n| (n.to_string(), "ä".repeat(500), "ö".repeat(500)))
            .collect();
        assert!(blocked_notice(&long).chars().count() < 1000);
    }

    #[test]
    fn contexts_round_trip() {
        let c = context("5f0c-11", 14);
        assert_eq!(parse_context(&c), Some(("5f0c-11", 14, None)));
        assert_eq!(parse_context("nodot"), None);
        assert_eq!(parse_context("a.999"), None);
        let c = member_context("5f0c-11", 14, 1, 3);
        assert_eq!(parse_context(&c), Some(("5f0c-11", 14, Some((1, 3)))));
        assert_eq!(parse_context("p.1.2"), Some(("p.1", 2, None)));
        assert_eq!(parse_context("p.1.2.x"), None);
    }

    fn state_with(key: KeyConfig) -> (State, String) {
        let mut profile = deckly_core::Profile::new("Test", DeviceKind::Mk2);
        let page = profile.pages[0].id.clone();
        profile.pages[0].keys.insert(3, key);
        (State::new(vec![profile], Default::default()), page)
    }

    /// A plugin's action whose three states have an icon each, and the last
    /// a background too.
    pub(crate) fn with_states(state: &mut State, action: &str) {
        let icon = |n: u8| Some(key_image(RgbaImage::from_pixel(1, 1, image::Rgba([n; 4]))));
        let def = |name: &str, n: u8| StateDef {
            name: name.into(),
            image: None,
            icon: icon(n),
            background: (n == 3).then_some(deckly_plugin_host::proto::Color::rgb(9, 9, 9)),
            title: String::new(),
        };
        let action = CatalogAction {
            uuid: action.into(),
            name: "Record".into(),
            tooltip: String::new(),
            icon: None,
            states: vec![def("Off", 1), def("", 2), def("Paused", 3)],
            automatic_states: false,
            has_inspector: false,
            visible: true,
            in_multi_actions: true,
            in_key_logic: true,
            form: None,
        };
        state.catalog.plugins.push(Arc::new(CatalogPlugin {
            id: "com.example".into(),
            name: "Example".into(),
            version: String::new(),
            author: String::new(),
            category: String::new(),
            category_icon: None,
            icon: None,
            actions: vec![action],
            status: Status::Running,
            dir: PathBuf::new(),
            official_only: false,
            form: None,
            dev_source: None,
            source: 0,
        }));
    }

    #[test]
    fn a_state_gives_a_face_what_it_lacks_and_shows_without_being_live() {
        let key = KeyConfig::new("com.example.rec", json!({}));
        let (mut s, page) = state_with(key.clone());
        with_states(&mut s, "com.example.rec");
        assert_eq!(s.state_names(&key), ["Off", "State 2", "Paused"]);
        let at = context(&page, 3);
        let icon = |face: &Arc<ShownFace>| face.icon.as_ref().unwrap().img.get_pixel(0, 0).0[0];
        let look = |s: &State, state| {
            let overlay = s.overlay_in(&at, &key, state).unwrap();
            let face = overlay.face.unwrap();
            (overlay.state, icon(&face), face.face.clone())
        };
        // Before the plugin says anything the first state shows.
        assert_eq!(look(&s, None), (0, 1, Face::new()));

        let shown = |face, icon| Some(Arc::new(ShownFace { face, icon }));
        let live = s.plugin_key(&at, 3);
        live.state = 2;
        live.face = shown(Face::new().label("Rec").detail("0:12"), None);
        let (state, drawn, face) = look(&s, None);
        assert_eq!((state, drawn), (2, 3));
        assert_eq!(face.detail.as_deref(), Some("0:12"));
        assert!(face.background.is_some());
        // Another state in the editor has no clock and no colour.
        let other = look(&s, Some(1));
        assert_eq!(other, (1, 2, Face::new().label("Rec")));
        assert_eq!(look(&s, Some(40)).0, 2);

        // What the plugin draws itself wins.
        let own = Some(key_image(RgbaImage::from_pixel(1, 1, image::Rgba([7; 4]))));
        let red = deckly_plugin_host::proto::Color::rgb(255, 0, 0);
        s.plugin_key(&at, 3).face = shown(Face::new().background(red), own);
        let (_, drawn, face) = look(&s, None);
        assert_eq!((drawn, face.background), (7, Some(red)));
    }

    #[test]
    fn undo_finds_every_key_whose_settings_came_back() {
        let mut before = deckly_core::Profile::new("Test", DeviceKind::Mk2);
        let page = before.pages[0].id.clone();
        let mut multi = KeyConfig::new(actions::MULTI_ACTION, json!({}));
        multi.groups[0].push(KeyConfig::new("com.example.a", json!({"n": 1})));
        before.pages[0].keys.insert(2, multi);
        before.pages[0]
            .keys
            .insert(3, KeyConfig::new("com.example.a", json!({"n": 1})));
        before.pages[0]
            .keys
            .insert(4, KeyConfig::new("com.example.a", json!({"n": 1})));
        let mut after = before.clone();
        assert!(changed_keys(&before, &after).is_empty());
        after.pages[0].keys.get_mut(&3).unwrap().settings = json!({"n": 2});
        after.pages[0].keys.get_mut(&2).unwrap().groups[0][0].settings = json!({"n": 5});
        // A key undo brings back counts as changed too.
        after.pages[0]
            .keys
            .insert(5, KeyConfig::new("com.example.a", json!({})));
        let mut changed: Vec<String> = changed_keys(&before, &after)
            .into_iter()
            .map(|(context, _)| context)
            .collect();
        changed.sort();
        let mut expected = vec![
            member_context(&page, 2, 0, 0),
            context(&page, 3),
            context(&page, 5),
        ];
        expected.sort();
        assert_eq!(changed, expected);
    }

    #[test]
    fn contexts_reach_the_actions_inside_a_key() {
        let mut key = KeyConfig::new(actions::MULTI_ACTION, json!({}));
        key.groups[0].push(KeyConfig::new("com.example.a", json!({"n": 1})));
        let (s, page) = state_with(key);
        let member = member_context(&page, 3, 0, 0);
        assert_eq!(
            s.key_at(&member).map(|k| k.action),
            Some("com.example.a".to_owned())
        );
        assert!(s.key_at(&member_context(&page, 3, 0, 1)).is_none());
        assert!(s.key_at(&member_context(&page, 3, 7, 0)).is_none());
        let instance = s.instance(&member, &s.key_at(&member).unwrap());
        assert!(instance.in_multi_action);
        let holder = context(&page, 3);
        assert!(
            !s.instance(&holder, &s.key_at(&holder).unwrap())
                .in_multi_action
        );
    }

    #[test]
    fn key_logic_actions_keep_their_place_on_the_key() {
        let mut key = KeyConfig::new(actions::KEY_LOGIC, json!({}));
        key.groups[1].push(KeyConfig::new("com.example.a", json!({})));
        let (s, page) = state_with(key);
        let member = member_context(&page, 3, 1, 0);
        let instance = s.instance(&member, &s.key_at(&member).unwrap());
        assert!(!instance.in_multi_action);
        assert_eq!((instance.column, instance.row), (3, 0));
    }

    #[test]
    fn a_finished_run_turns_a_switch_and_a_cancelled_one_does_not() {
        let (mut s, page) = state_with(KeyConfig::new(actions::MULTI_ACTION_SWITCH, json!({})));
        let key = context(&page, 3);
        let side = |s: &State| actions::switch_side(&s.key_at(&key).unwrap());
        s.finish_run(&key, true);
        assert_eq!(side(&s), 0);
        assert!(s.plugin_keys.is_empty());
        s.finish_run(&key, false);
        assert_eq!(side(&s), 1);
        assert_eq!(
            s.overlay(&key, &s.key_at(&key).unwrap())
                .and_then(|o| o.mark),
            Some(Mark::Ok)
        );
        s.finish_run(&key, false);
        assert_eq!(side(&s), 0);
        // A key removed during its run is no reason to stop.
        s.finish_run("gone.1", false);
    }

    #[test]
    fn decodes_data_urls() {
        let dir = Path::new(".");
        let svg = "data:image/svg+xml;charset=utf8,%3Csvg xmlns='http://www.w3.org/2000/svg' \
                   width='72' height='72'%3E%3Crect width='72' height='72' fill='%23ff0000'/%3E%3C/svg%3E";
        let img = decode_plugin_image(svg, dir).unwrap();
        assert_eq!(img.dimensions(), (SVG_SIZE, SVG_SIZE));
        assert_eq!(img.get_pixel(70, 70).0, [255, 0, 0, 255]);
        // A 1x1 green PNG in base64.
        let mut png = Vec::new();
        RgbaImage::from_pixel(1, 1, image::Rgba([0, 255, 0, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let b64 = encode_base64(&png);
        let img = decode_plugin_image(&format!("data:image/png;base64,{b64}"), dir).unwrap();
        assert_eq!(img.get_pixel(0, 0).0, [0, 255, 0, 255]);
        assert!(decode_plugin_image("data:image/png;base64,!!!", dir).is_err());
        assert!(decode_plugin_image("data:nocomma", dir).is_err());
        assert!(decode_plugin_image("../../etc/passwd", dir).is_err());
        assert!(decode_plugin_image("data:image/svg+xml,<svg", dir).is_err());
    }

    fn encode_base64(bytes: &[u8]) -> String {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let n = chunk
                .iter()
                .enumerate()
                .fold(0u32, |acc, (i, &b)| acc | (u32::from(b) << (16 - 8 * i)));
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64("aGVs\nbG8").unwrap(), b"hello");
        assert_eq!(percent_decode("a%20b%zz"), b"a b%zz");
    }

    #[test]
    fn set_for_states_targets_one_or_all() {
        let mut v = vec![None, None];
        set_for_states(&mut v, Some(1), Some(3));
        assert_eq!(v, [None, Some(3)]);
        set_for_states(&mut v, None, Some(5));
        assert_eq!(v, [Some(5), Some(5)]);
        set_for_states(&mut v, Some(9), Some(1));
        assert_eq!(v, [Some(5), Some(5)]);
    }
}
