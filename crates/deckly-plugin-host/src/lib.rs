//! Runs plugins: finds installed plugins, runs each one as its own process
//! and restarts it when it dies. Stream Deck SDK plugins talk to it over a
//! local WebSocket; Deckly plugins over pipes on their standard input and
//! output (see `pipe` and docs/plugin-sdk.md).
//!
//! Plugins are third-party programs. Nothing they send is trusted, and a
//! plugin that crashes, hangs or floods the host only affects itself. See
//! docs/clean-room/2026-10-28-plugin-host.md for the protocol notes.
//!
//! Deckly is an independent app and is not made, approved or supported by
//! Elgato or Corsair.

mod guard;
pub mod install;
pub mod manifest;
mod node;
mod pipe;
mod process;
pub mod protocol;
mod provenance;
mod server;
mod wine;

/// The Deckly plugin protocol, for the app's settings forms.
pub use deckly_plugin_protocol as proto;
pub use deckly_plugin_protocol::{Color, Face, HostMessage, ImageFormat};
pub use guard::{GUARD_ARG, run_guard};
pub use manifest::{Entry, Manifest};
pub use pipe::session;
pub use protocol::{AppInfo, Command, DeviceInfo, Instance, TitleParameters};
pub use provenance::{Declared, Origin, Provenance, Release, Revoked};

use protocol::{REGISTER_INSPECTOR, REGISTER_PLUGIN};
use server::{Server, ServerEvent};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// A plugin that has not registered this long after starting is restarted.
const REGISTER_DEADLINE: Duration = Duration::from_secs(30);
/// A Deckly plugin that has not answered `hello` this long after starting
/// is restarted.
const READY_DEADLINE: Duration = Duration::from_secs(10);
/// How long a plugin gets to exit after its input closed before it is
/// killed.
const EXIT_GRACE: Duration = Duration::from_secs(3);
/// Crashes within this window count towards giving up.
const CRASH_WINDOW: Duration = Duration::from_secs(600);
const MAX_CRASHES: usize = 5;
/// Host notes stop being added to a log larger than this.
const MAX_LOG_BYTES: u64 = 16 * 1024 * 1024;

pub struct Config {
    pub plugins_dir: PathBuf,
    pub logs_dir: PathBuf,
    /// `deckly-web`, which runs HTML plugins and property inspectors.
    pub web_helper: Option<PathBuf>,
    /// One Node.js for every plugin, overriding the version each manifest
    /// asks for (a developer setting).
    pub node: Option<PathBuf>,
    /// The Wine that runs Windows plugins on Linux and macOS, overriding the
    /// one found on the system (a developer setting).
    pub wine: Option<PathBuf>,
    /// Where Node.js builds downloaded for plugins are kept.
    pub runtimes_dir: PathBuf,
    /// Where each installed plugin came from and which files it came with
    /// (see `provenance`); outside the plugins folder.
    pub provenance_dir: PathBuf,
    /// A program that runs `<guard> --plugin-guard <plugin command>` (see
    /// [`run_guard`]); Deckly passes itself. Without one, plugins run
    /// directly and may outlive a host that crashed.
    pub guard: Option<PathBuf>,
    pub app: AppInfo,
    /// Development plugins: folders linked by the plugin tool. `None` runs
    /// none.
    pub dev: Option<DevConfig>,
    /// Finds out what is known to be revoked without asking anybody. Runs on
    /// the host's own thread before the first plugin starts. It only adds to
    /// what is blocked already; [`Host::set_revoked`] decides anew.
    pub revoked: Option<Box<dyn FnOnce() -> Vec<Revoked> + Send>>,
}

/// Where the plugin tool's links are, and where linked plugins run from.
#[derive(Clone, Debug)]
pub struct DevConfig {
    /// The link file (`dev-plugins.json`, see [`proto::dev::Links`]).
    pub links: PathBuf,
    /// Each linked plugin runs from a fresh copy in `<run_dir>/<id>`, so a
    /// build can replace the program while the old one still runs.
    pub run_dir: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Starting,
    Running,
    /// Waiting to start again after it stopped.
    Restarting(String),
    /// Waiting for what it needs to run (the Node.js it asks for).
    Installing(String),
    /// Turned off by the user ([`Host::set_enabled`]).
    Disabled,
    /// Its package was revoked, for this reason ([`Host::set_revoked`]). It
    /// does not start until that ends or another version is installed.
    Blocked(String),
    /// Not running, with the reason.
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct Plugin {
    /// The plugin id (`com.example.plugin`).
    pub id: String,
    pub dir: PathBuf,
    /// `None` for an unreadable manifest or an unconfirmed replacement.
    pub manifest: Option<Arc<Manifest>>,
    pub status: Status,
    /// A development plugin's linked folder; `dir` is then the copy it runs
    /// from.
    pub source: Option<PathBuf>,
    /// Where the copy that runs came from; `None` until it passed the check
    /// before its start, and for a copy that did not.
    pub provenance: Option<Provenance>,
    /// What the install record says about the installed copy, also when it
    /// was not started because its files differ from that record. To show,
    /// and to find what the copy saved; it is no proof of what is on disk.
    pub recorded: Option<Provenance>,
    /// The release before the installed one, when it can be gone back to
    /// ([`Host::roll_back`]): from the same publisher, and its files are the
    /// recorded ones.
    pub kept: Option<Provenance>,
    /// Whether the user lets the installed copy run. A development plugin
    /// always is: its link decides.
    pub enabled: bool,
}

impl Plugin {
    pub fn log_file(&self, logs_dir: &Path) -> PathBuf {
        logs_dir.join(format!("{}.log", self.id))
    }
}

#[derive(Debug)]
pub enum HostEvent {
    /// A plugin registered: tell it about the devices and its visible keys.
    Started(String),
    /// `origin` is that of the copy that sent it, which may no longer run
    /// by the time the event is handled. `withheld` when the process that
    /// sent it was started without the plugin's settings: what it saves
    /// comes from empty ones, even if the copy was allowed them since.
    Command {
        plugin: String,
        origin: Option<Origin>,
        withheld: bool,
        command: Command,
    },
    /// From the open property inspector, which belongs to `instance`.
    /// `withheld` when it, or its plugin, was started without settings.
    InspectorCommand {
        plugin: String,
        origin: Option<Origin>,
        withheld: bool,
        instance: Instance,
        command: Command,
    },
    /// An installed copy was found to be revoked just now, and stopped if it
    /// ran.
    Blocked { plugin: String, reason: String },
    /// The plugin list or a plugin's status changed.
    Changed,
}

struct OpenInspector {
    plugin: String,
    origin: Option<Origin>,
    /// Opened without the key's settings.
    withheld: bool,
    instance: Instance,
    token: String,
}

#[derive(Default)]
struct Shared {
    plugins: Vec<Plugin>,
    /// The supervisor needs these manifests to launch the candidates, but
    /// the editor must not see their actions or settings forms yet.
    pending: HashSet<String>,
    /// Registration token of each running plugin, and where its copy came
    /// from.
    live: HashMap<String, (String, Option<Origin>)>,
    /// The input of each running Deckly plugin, with its launch token.
    pipes: HashMap<String, (String, pipe::Pipe)>,
    devices: Vec<DeviceInfo>,
    inspector: Option<OpenInspector>,
    /// The editor window property inspectors belong to (a Windows HWND).
    owner: Option<i64>,
    /// Sees settings on their way to a Deckly plugin.
    filter: Option<SettingsFilter>,
    /// Installed plugins not started because their files changed. One that
    /// is linked meanwhile runs from its link, and is refused again once
    /// unlinked.
    changed: HashSet<String>,
    /// Whether a copy may have the settings Deckly keeps for the plugin.
    gate: Option<SettingsGate>,
    /// The key whose property inspector could not be opened, and why.
    inspector_error: Option<(String, String)>,
    /// Whether the version before an update is deleted once the new one has
    /// started.
    drop_previous: bool,
}

impl Shared {
    /// Whether nothing of this copy may reach the app: a replacement that
    /// has not started, or a copy refused for changed files, also while a
    /// rescan reads its manifest again.
    fn hidden(&self, p: &Plugin) -> bool {
        self.pending.contains(&p.id) || (p.source.is_none() && self.changed.contains(&p.id))
    }
}

/// Whether the copy of `plugin` from `origin` may have its settings. Asked
/// without the host's lock: the gate may read or write a file.
fn may_have_settings(gate: Option<SettingsGate>, plugin: &str, origin: Option<&Origin>) -> bool {
    gate.is_none_or(|gate| origin.is_some_and(|origin| gate(plugin, origin)))
}

/// `text`, an event for a plugin or its property inspector, without the
/// settings in it.
fn without_settings(text: &str) -> String {
    let Ok(mut event) = serde_json::from_str::<serde_json::Value>(text) else {
        return "{}".into();
    };
    if let Some(settings) = event.pointer_mut("/payload/settings") {
        *settings = serde_json::json!({});
    }
    event.to_string()
}

/// Changes the settings in a message on its way to a Deckly plugin, given
/// the plugin id and the origin of the running copy the message goes to.
/// The app uses it to put secrets back in, which the profile holds only as
/// references.
pub type SettingsFilter = Arc<dyn Fn(&str, &Origin, &mut serde_json::Value) + Send + Sync>;

/// Whether the copy of a plugin from an origin may have the settings Deckly
/// keeps for the plugin. One that may not is told of its keys with empty
/// settings.
pub type SettingsGate = Arc<dyn Fn(&str, &Origin) -> bool + Send + Sync>;

/// Asked on the host's own thread, right before the first change to what is
/// installed. An error stops the install. Every plugin waits for it, so it
/// must answer quickly.
pub type Approve = Box<dyn FnOnce() -> Result<(), String> + Send>;

/// What has to hold right before a Marketplace release is put in place.
struct Terms {
    origin: Origin,
    approve: Approve,
}

enum Ctl {
    Server(ServerEvent),
    Rescan,
    Restart(String),
    Reload(String, Sender<Result<String, String>>),
    Unlink(String, Sender<Result<(), String>>),
    Install(
        Box<(install::Staged, provenance::Copy, Option<Terms>)>,
        Sender<Result<String, String>>,
    ),
    SetEnabled(String, bool, Sender<Result<(), String>>),
    SetRevoked(Vec<Revoked>),
    KeepCopy(String, Sender<Result<(), String>>),
    Remove(String, Sender<Result<(), String>>),
    OpenInspector(Instance),
    CloseInspector,
    Shutdown(Sender<()>),
    PlaceInspector(Option<[i32; 4]>),
    NodeInstalled(String, Result<PathBuf, String>),
    /// From the reader thread of a Deckly plugin.
    Pipe {
        id: String,
        token: String,
        event: pipe::Incoming,
    },
    /// A Deckly plugin does not read what it is sent.
    PipeStuck {
        id: String,
        token: String,
    },
}

#[derive(Clone)]
pub struct Host {
    ctl: Sender<Ctl>,
    shared: Arc<Mutex<Shared>>,
    server: Server,
    plugins_dir: PathBuf,
    logs_dir: PathBuf,
    records: provenance::Store,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|p| p.into_inner())
}

impl Host {
    /// Starts the WebSocket server and every installed plugin.
    pub fn start(config: Config, events: Sender<HostEvent>) -> std::io::Result<Self> {
        Self::start_with(config, events, None)
    }

    /// [`Host::start`], with what decides whether a copy gets the settings
    /// in the events for it and its property inspector. It is asked at each
    /// start of a plugin too, so it is there before the first one.
    pub fn start_gated(
        config: Config,
        events: Sender<HostEvent>,
        gate: SettingsGate,
    ) -> std::io::Result<Self> {
        Self::start_with(config, events, Some(gate))
    }

    fn start_with(
        config: Config,
        events: Sender<HostEvent>,
        gate: Option<SettingsGate>,
    ) -> std::io::Result<Self> {
        std::fs::create_dir_all(&config.plugins_dir)?;
        std::fs::create_dir_all(&config.logs_dir)?;
        install::clean(&config.plugins_dir);
        let (ctl, rx) = channel();
        let server_ctl = Mutex::new(ctl.clone());
        let server = Server::start(move |e| {
            let _ = server_ctl
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .send(Ctl::Server(e));
        })?;
        let shared = Arc::new(Mutex::new(Shared {
            gate,
            ..Shared::default()
        }));
        let host = Self {
            ctl,
            shared: shared.clone(),
            server: server.clone(),
            plugins_dir: config.plugins_dir.clone(),
            logs_dir: config.logs_dir.clone(),
            records: provenance::Store::new(config.provenance_dir.clone()),
        };
        let mut supervisor = Supervisor {
            provenance: host.records.clone(),
            ctl: host.ctl.clone(),
            inspector_place: None,
            node_waiting: HashMap::new(),
            node_fallback: HashMap::new(),
            config,
            server,
            shared,
            events,
            slots: HashMap::new(),
            families: HashMap::new(),
            replacing: HashMap::new(),
            stuck: Vec::new(),
            inspector_child: None,
            inspector_waiting: None,
            revoked: provenance::Reasons::new(),
        };
        std::thread::Builder::new()
            .name("deckly-plugins".into())
            .spawn(move || {
                if let Some(known) = supervisor.config.revoked.take() {
                    supervisor.learn(known(), false);
                }
                supervisor.run(rx);
            })?;
        let _ = host.ctl.send(Ctl::Rescan);
        Ok(host)
    }

    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
    }

    pub fn logs_dir(&self) -> &Path {
        &self.logs_dir
    }

    pub fn plugins(&self) -> Vec<Plugin> {
        let s = lock(&self.shared);
        let mut plugins = s.plugins.clone();
        for p in &mut plugins {
            if s.hidden(p) {
                p.manifest = None;
            }
            if s.pending.contains(&p.id) {
                p.kept = None;
            }
        }
        plugins
    }

    /// The editor's catalog may still have the previous copy's forms.
    pub fn replacement_pending(&self, id: &str) -> bool {
        lock(&self.shared).pending.contains(id)
    }

    /// The plugin that owns an action.
    pub fn plugin_of(&self, action: &str) -> Option<String> {
        let s = lock(&self.shared);
        s.plugins
            .iter()
            .filter(|p| !s.hidden(p))
            .find(|p| {
                p.manifest
                    .as_ref()
                    .is_some_and(|m| m.action(action).is_some())
            })
            .map(|p| p.id.clone())
    }

    /// Sends an event to a running plugin; false when it is not running.
    /// Never blocks: a plugin that does not keep up is restarted.
    pub fn send(&self, plugin: &str, text: String) -> bool {
        let (live, piped, gate) = {
            let s = lock(&self.shared);
            let live = s.live.get(plugin).cloned();
            (live, s.pipes.get(plugin).cloned(), s.gate.clone())
        };
        // A Deckly plugin's settings pass the filter instead.
        let mut text = text;
        let token = live.map(|(token, origin)| {
            if !may_have_settings(gate, plugin, origin.as_ref()) {
                text = without_settings(&text);
            }
            token
        });
        if debug() {
            append_log(&self.logs_dir, plugin, &format!("-> {text}"));
        }
        if let Some((token, pipe)) = piped {
            return self.send_pipe(plugin, &token, &pipe, &text);
        }
        token.is_some_and(|t| self.server.send(&t, text))
    }

    /// Sets the filter every settings object passes on its way to a
    /// Deckly plugin.
    pub fn set_settings_filter(&self, filter: SettingsFilter) {
        lock(&self.shared).filter = Some(filter);
    }

    /// Sends a protocol message to a running Deckly plugin; false when it
    /// is not one or not running. Never blocks.
    pub fn send_message(&self, plugin: &str, message: HostMessage) -> bool {
        let piped = lock(&self.shared).pipes.get(plugin).cloned();
        match piped {
            Some((token, pipe)) => self.send_pipe_message(plugin, &token, &pipe, message),
            None => false,
        }
    }

    /// Asks a Deckly plugin for the options of a dynamic choice field, or
    /// for what a search field finds with `query`; the
    /// answer comes back as [`Command::Choices`]. Without an instance the
    /// field belongs to the plugin-wide form.
    pub fn ask_choices(
        &self,
        plugin: &str,
        request: u64,
        field: &str,
        query: Option<&str>,
        instance: Option<&Instance>,
    ) -> bool {
        let key = instance.and_then(pipe::key_of);
        if instance.is_some() && key.is_none() {
            return false;
        }
        let field = field.to_owned();
        let query = query.map(str::to_owned);
        self.send_message(
            plugin,
            HostMessage::GetChoices {
                request,
                field,
                query,
                key,
            },
        )
    }

    /// Tells a Deckly plugin that a button of a form was pressed.
    pub fn press_button(&self, plugin: &str, field: &str, instance: Option<&Instance>) -> bool {
        let key = instance.and_then(pipe::key_of);
        if instance.is_some() && key.is_none() {
            return false;
        }
        let field = field.to_owned();
        self.send_message(plugin, HostMessage::Button { field, key })
    }

    /// Sends an app event to a Deckly plugin, translated into the protocol.
    fn send_pipe(&self, plugin: &str, token: &str, pipe: &pipe::Pipe, text: &str) -> bool {
        let Some(message) = pipe::translate(text) else {
            // Not an event Deckly plugins get.
            return true;
        };
        self.send_pipe_message(plugin, token, pipe, message)
    }

    fn send_pipe_message(
        &self,
        plugin: &str,
        token: &str,
        pipe: &pipe::Pipe,
        message: HostMessage,
    ) -> bool {
        let filter = lock(&self.shared).filter.clone();
        use deckly_plugin_protocol::Validate;
        if let Err(e) = message.validate() {
            append_log(&self.logs_dir, plugin, &format!("not sent: {e}"));
            return true;
        }
        let sent = match filter {
            Some(filter) => pipe.send_filtered(message, plugin.to_owned(), filter),
            None => pipe.send(&message),
        };
        match sent {
            Ok(()) => true,
            Err(pipe::SendError::Full) => {
                let _ = self.ctl.send(Ctl::PipeStuck {
                    id: plugin.to_owned(),
                    token: token.to_owned(),
                });
                false
            }
            Err(pipe::SendError::Closed) => false,
        }
    }

    /// Sends an event to every running plugin.
    pub fn broadcast(&self, text: &str) {
        let (live, piped): (Vec<(String, String)>, Vec<_>) = {
            let s = lock(&self.shared);
            (
                s.live
                    .iter()
                    .map(|(id, (t, _))| (id.clone(), t.clone()))
                    .collect(),
                s.pipes
                    .iter()
                    .map(|(id, p)| (id.clone(), p.clone()))
                    .collect(),
            )
        };
        for (id, t) in live {
            if debug() {
                append_log(&self.logs_dir, &id, &format!("-> {text}"));
            }
            self.server.send(&t, text.to_owned());
        }
        for (id, (token, pipe)) in piped {
            if debug() {
                append_log(&self.logs_dir, &id, &format!("-> {text}"));
            }
            self.send_pipe(&id, &token, &pipe, text);
        }
    }

    /// The devices put into the registration info of plugins started later.
    pub fn set_devices(&self, devices: Vec<DeviceInfo>) {
        lock(&self.shared).devices = devices;
    }

    pub fn open_inspector(&self, instance: Instance) {
        let _ = self.ctl.send(Ctl::OpenInspector(instance));
    }

    pub fn close_inspector(&self) {
        let _ = self.ctl.send(Ctl::CloseInspector);
    }

    /// Makes property inspectors child windows of the editor (a Windows HWND),
    /// so they are clipped to its client area, move with it and hide with it.
    pub fn set_owner_window(&self, handle: i64) {
        lock(&self.shared).owner = Some(handle);
    }

    /// Where the open property inspector is drawn, as a client rectangle in
    /// physical pixels (x, y, width, height) inside the editor's inspector
    /// panel; `None` hides it. Only with an owner window.
    pub fn place_inspector(&self, place: Option<[i32; 4]>) {
        let _ = self.ctl.send(Ctl::PlaceInspector(place));
    }

    /// The key whose property inspector is open.
    pub fn inspector(&self) -> Option<Instance> {
        lock(&self.shared)
            .inspector
            .as_ref()
            .map(|i| i.instance.clone())
    }

    /// Sends an event to the open property inspector if it belongs to
    /// `context`.
    pub fn send_to_inspector(&self, context: &str, text: String) -> bool {
        let (open, gate) = {
            let s = lock(&self.shared);
            let open = s
                .inspector
                .as_ref()
                .filter(|i| i.instance.context == context)
                .map(|i| (i.token.clone(), i.plugin.clone(), i.origin.clone()));
            (open, s.gate.clone())
        };
        let Some((token, plugin, origin)) = open else {
            return false;
        };
        let text = if may_have_settings(gate, &plugin, origin.as_ref()) {
            text
        } else {
            without_settings(&text)
        };
        self.server.send(&token, text)
    }

    /// Why the property inspector of the key `context` could not be opened.
    pub fn inspector_error(&self, context: &str) -> Option<String> {
        lock(&self.shared)
            .inspector_error
            .as_ref()
            .filter(|(at, _)| at == context)
            .map(|(_, why)| why.clone())
    }

    pub fn restart(&self, plugin: &str) {
        let _ = self.ctl.send(Ctl::Restart(plugin.to_owned()));
    }

    /// Looks for added or removed plugin folders, and linked ones.
    pub fn rescan(&self) {
        let _ = self.ctl.send(Ctl::Rescan);
    }

    /// Looks for plugins again, then restarts `plugin`: from a fresh copy
    /// of its folder for a development plugin. Blocks until it was started
    /// (not until it runs); the text says what happened.
    pub fn reload(&self, plugin: &str) -> Result<String, String> {
        let (tx, rx) = channel();
        let _ = self.ctl.send(Ctl::Reload(plugin.to_owned(), tx));
        rx.recv()
            .unwrap_or_else(|_| Err("the plugin host stopped".into()))
    }

    /// Stops a development plugin and removes its link. Blocks until done.
    pub fn unlink(&self, plugin: &str) -> Result<(), String> {
        let (tx, rx) = channel();
        let _ = self.ctl.send(Ctl::Unlink(plugin.to_owned(), tx));
        rx.recv()
            .unwrap_or_else(|_| Err("the plugin host stopped".into()))
    }

    /// Installs a `.streamDeckPlugin` archive or a `.sdPlugin` folder the
    /// user picked, as a copy installed by hand ([`Origin::Manual`]), even
    /// when a Marketplace copy with the same id was installed before.
    /// Blocks until done; returns the plugin id. When it replaces an
    /// installed copy, it is done once the new copy has started, which may
    /// first need a Node.js download; one that does not start is an error,
    /// and the previous copy runs again.
    pub fn install(&self, path: &Path) -> Result<String, String> {
        let (staged, package) = if path.is_dir() {
            let staged = install::stage_folder(path, &self.plugins_dir);
            (staged.map_err(|e| e.to_string())?, None)
        } else {
            let mut file = File::open(path).map_err(|e| e.to_string())?;
            let hash = provenance::sha256_reader(&mut file).map_err(|e| e.to_string())?;
            let staged = install::stage_archive_file(file, &self.plugins_dir);
            (staged.map_err(|e| e.to_string())?, Some(hash))
        };
        let copy = provenance::record(&staged.dir, &staged.manifest, &Origin::Manual, package)?;
        self.install_staged(staged, copy, None)
    }

    /// Installs a Marketplace release from its downloaded package. The
    /// package must be the one `release` describes (size and SHA-256), and
    /// hold that plugin at that version, for this system; otherwise nothing
    /// is installed and the installed copy, if any, keeps running. The copy
    /// is recorded as the publisher's ([`Origin::Marketplace`]).
    ///
    /// A copy that is there already is replaced only when it is recorded as
    /// the same publisher's: never one added by hand, kept after a change,
    /// from another publisher or linked for development. That is decided on
    /// the host's thread together with `approve`, so nothing can come in
    /// between. Blocks like [`Host::install`].
    ///
    /// When it replaces an earlier release of the same publisher, that one is
    /// kept once the new one has started, for [`Host::roll_back`].
    pub fn install_release(
        &self,
        mut package: File,
        release: &Release,
        approve: Approve,
    ) -> Result<String, String> {
        let origin = Origin::marketplace(&release.publisher)
            .ok_or("the release names no valid publisher")?;
        if !manifest::valid_uuid(&release.plugin) {
            return Err("the release names no valid plugin".into());
        }
        if !provenance::is_sha256(&release.sha256) {
            return Err("the release has no valid SHA-256".into());
        }
        let size = package.metadata().map_err(|e| e.to_string())?.len();
        if size != release.size {
            return Err("the package is not the size the catalog lists".into());
        }
        let hash = hash_from_start(&mut package, release.size).map_err(|e| e.to_string())?;
        if !hash.eq_ignore_ascii_case(&release.sha256) {
            return Err("the package is not the one the catalog lists".into());
        }
        let staged =
            install::stage_archive_file(package, &self.plugins_dir).map_err(|e| e.to_string())?;
        let found = &staged.manifest;
        if found.uuid != release.plugin {
            return Err(format!(
                "the package holds the plugin {}, not {}",
                found.uuid, release.plugin
            ));
        }
        if found.version != release.version {
            return Err(format!(
                "the package holds version {}, not {}",
                found.version, release.version
            ));
        }
        // The catalog lists Deckly plugins only, each with its systems.
        let deckly = found
            .deckly
            .as_ref()
            .ok_or("the package does not hold a Deckly plugin")?;
        pipe::program(&staged.dir, deckly).map_err(|why| format!("the plugin {why}"))?;
        // What the user was told about removed actions came from the catalog.
        let declared = release.declared.iter().flat_map(|d| &d.actions);
        if let Some((id, _)) = declared
            .into_iter()
            .find(|(id, _)| found.action(id).is_none())
        {
            return Err(format!(
                "the package does not have the action {id} that the catalog lists"
            ));
        }
        let terms = Terms {
            origin: origin.clone(),
            approve,
        };
        let mut copy = provenance::record(&staged.dir, &staged.manifest, &origin, Some(hash))?;
        copy.declared.clone_from(&release.declared);
        self.install_staged(staged, copy, Some(terms))
    }

    /// Whether the updates that finish from now on keep the release before
    /// them for [`Host::roll_back`]. They do by default. Until the new release
    /// has started, the one before stays in any case and is put back when
    /// something fails.
    pub fn keep_previous(&self, keep: bool) {
        lock(&self.shared).drop_previous = !keep;
    }

    /// Goes back to the release before the installed one ([`Plugin::kept`]),
    /// which was kept on this computer. A copy of it goes through the same
    /// steps as an install: `approve` is asked last, and if it does not
    /// start, the installed release goes on. Once it has started, the
    /// release it replaced is deleted. Blocks like [`Host::install`].
    pub fn roll_back(&self, plugin: &str, approve: Approve) -> Result<String, String> {
        let kept = self.records.kept(plugin)?;
        let kept = kept.ok_or("no earlier version of it is kept")?;
        let origin = kept.origin().ok_or("its install record is damaged")?;
        let dir = install::kept_dir(&self.plugins_dir, plugin);
        if !pipe::is_plugin_dir(&dir) {
            return Err("the version that was kept is gone".into());
        }
        let staged = install::stage_folder(&dir, &self.plugins_dir).map_err(|e| e.to_string())?;
        // The copy is compared, so nothing can change it in between.
        let copy = kept
            .put_back(&staged.dir, &staged.manifest)
            .map_err(|why| format!("the version that was kept has changed ({why})"))?;
        if staged.manifest.uuid != plugin {
            return Err("the version that was kept is another plugin".into());
        }
        self.install_staged(staged, copy, Some(Terms { origin, approve }))
    }

    fn install_staged(
        &self,
        staged: install::Staged,
        copy: provenance::Copy,
        terms: Option<Terms>,
    ) -> Result<String, String> {
        let (tx, rx) = channel();
        let _ = self
            .ctl
            .send(Ctl::Install(Box::new((staged, copy, terms)), tx));
        rx.recv()
            .unwrap_or_else(|_| Err("the plugin host stopped".into()))
    }

    /// Where the running copy of a plugin came from; `None` while that is
    /// not known (not checked yet, or refused).
    pub fn origin(&self, plugin: &str) -> Option<Origin> {
        self.provenance(plugin).map(|p| p.origin)
    }

    /// What Deckly recorded about the copy of a plugin that runs.
    pub fn provenance(&self, plugin: &str) -> Option<Provenance> {
        lock(&self.shared)
            .plugins
            .iter()
            .find(|p| p.id == plugin)
            .and_then(|p| p.provenance.clone())
    }

    /// Whether an installed plugin was not started because its files
    /// changed since Deckly installed it.
    pub fn copy_changed(&self, plugin: &str) -> bool {
        let s = lock(&self.shared);
        s.changed.contains(plugin)
            && !s
                .plugins
                .iter()
                .any(|p| p.id == plugin && p.source.is_some())
    }

    /// Keeps an installed copy whose files changed as it is now, as an
    /// origin of its own ([`Origin::Kept`]), and starts it. Blocks until it
    /// was started (not until it runs).
    pub fn keep_copy(&self, plugin: &str) -> Result<(), String> {
        let (tx, rx) = channel();
        let _ = self.ctl.send(Ctl::KeepCopy(plugin.to_owned(), tx));
        rx.recv()
            .unwrap_or_else(|_| Err("the plugin host stopped".into()))
    }

    /// Lets an installed plugin run, or stops it and keeps it from starting,
    /// also after a restart of Deckly. Its keys and what it saved stay.
    /// Blocks until it was stopped or started (not until it runs).
    pub fn set_enabled(&self, plugin: &str, enabled: bool) -> Result<(), String> {
        let (tx, rx) = channel();
        let _ = self
            .ctl
            .send(Ctl::SetEnabled(plugin.to_owned(), enabled, tx));
        rx.recv()
            .unwrap_or_else(|_| Err("the plugin host stopped".into()))
    }

    /// Every package that is revoked now, from a list that was just checked.
    /// An installed copy of one is stopped and not started again, also after
    /// a restart without a network, and none is installed or gone back to.
    /// Copies blocked for a package that is not in the list may run again.
    /// What a plugin saved stays, and other copies go on. A copy linked for
    /// development is the user's own and not affected. Does not block; every
    /// later call sees the new list.
    pub fn set_revoked(&self, all: Vec<Revoked>) {
        let _ = self.ctl.send(Ctl::SetRevoked(all));
    }

    /// Stops and deletes an installed plugin. Blocks until done.
    pub fn remove(&self, plugin: &str) -> Result<(), String> {
        let (tx, rx) = channel();
        let _ = self.ctl.send(Ctl::Remove(plugin.to_owned(), tx));
        rx.recv()
            .unwrap_or_else(|_| Err("the plugin host stopped".into()))
    }

    /// Stops every plugin process. Blocks until they are gone.
    pub fn shutdown(&self) {
        let (tx, rx) = channel();
        if self.ctl.send(Ctl::Shutdown(tx)).is_ok() {
            let _ = rx.recv_timeout(Duration::from_secs(5));
        }
    }
}

#[derive(Default)]
struct Slot {
    child: Option<Child>,
    /// The input of a Deckly plugin.
    pipe: Option<pipe::Pipe>,
    token: Option<String>,
    started: Option<Instant>,
    register_deadline: Duration,
    registered: bool,
    crashes: Vec<Instant>,
    retry_at: Option<Instant>,
    /// Where the copy started last came from.
    origin: Option<Origin>,
    /// Whether it was started without the plugin's settings. Allowing it
    /// later does not change that for the running process.
    withheld: bool,
}

/// A plugin whose new copy is in place but has not started yet. Until then
/// nothing of it reaches the app, so its settings are still the ones the
/// previous copy left.
struct Replacing {
    replacement: install::Replacement,
    reply: Sender<Result<String, String>>,
    /// The new copy's entry in the plugin's install record.
    copy: String,
}

struct Supervisor {
    config: Config,
    /// The install records.
    provenance: provenance::Store,
    server: Server,
    shared: Arc<Mutex<Shared>>,
    events: Sender<HostEvent>,
    slots: HashMap<String, Slot>,
    /// What runs, or was left running, of each plugin.
    families: HashMap<String, process::Family>,
    /// By plugin id.
    replacing: HashMap<String, Replacing>,
    /// Interrupted replacements that cannot be undone, and why. Their
    /// plugins stay stopped.
    stuck: Vec<(install::Replacement, String)>,
    inspector_child: Option<Child>,
    /// A property inspector to open once its plugin is no longer being
    /// replaced: the new copy's page could change settings.
    inspector_waiting: Option<(String, Instance)>,
    /// Where the editor wants the property inspector drawn.
    inspector_place: Option<[i32; 4]>,
    /// Plugins waiting for a Node.js major being installed.
    node_waiting: HashMap<String, Vec<String>>,
    /// A Node.js of another major used when a major could not be installed.
    node_fallback: HashMap<String, PathBuf>,
    ctl: Sender<Ctl>,
    /// What must not run, from the last list this host was given. The
    /// install records remember it for the copies that were there.
    revoked: provenance::Reasons,
}

impl Supervisor {
    fn run(&mut self, rx: Receiver<Ctl>) {
        loop {
            let msg = match self.next_deadline() {
                Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                    Ok(msg) => Some(msg),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None => match rx.recv() {
                    Ok(msg) => Some(msg),
                    Err(_) => break,
                },
            };
            match msg {
                None => self.timers(),
                Some(Ctl::Server(e)) => self.server_event(e),
                Some(Ctl::Rescan) => self.rescan(),
                Some(Ctl::Restart(id)) => self.restart(&id),
                Some(Ctl::Reload(id, reply)) => {
                    let _ = reply.send(self.reload(&id));
                }
                Some(Ctl::Unlink(id, reply)) => {
                    let _ = reply.send(self.unlink(&id));
                }
                Some(Ctl::Install(staged, reply)) => {
                    let (staged, copy, terms) = *staged;
                    self.install(staged, copy, terms, reply);
                }
                Some(Ctl::SetEnabled(id, enabled, reply)) => {
                    let _ = reply.send(self.set_enabled(&id, enabled));
                }
                Some(Ctl::SetRevoked(all)) => self.learn(all, true),
                Some(Ctl::KeepCopy(id, reply)) => {
                    let _ = reply.send(self.keep_copy(&id));
                }
                Some(Ctl::Remove(id, reply)) => {
                    if let Err(e) = install::check_remove(&self.config.plugins_dir, &id) {
                        let _ = reply.send(Err(e.to_string()));
                        continue;
                    }
                    if let Some(r) = self.replacing.remove(&id) {
                        let _ = r.reply.send(Err("it was uninstalled".into()));
                    }
                    self.stop(&id);
                    self.slots.remove(&id);
                    self.release(&id);
                    let result =
                        install::remove(&self.config.plugins_dir, &id).map_err(|e| e.to_string());
                    if result.is_ok() {
                        self.drop_kept(&id);
                    }
                    if result.is_ok()
                        && let Err(e) = self.provenance.remove(&id)
                    {
                        self.note(&id, &format!("cannot remove its install record: {e}"));
                    }
                    if result.is_ok() {
                        let _ = self.provenance.set_enabled(&id, true);
                    }
                    lock(&self.shared).changed.remove(&id);
                    self.rescan();
                    let _ = reply.send(result);
                }
                Some(Ctl::OpenInspector(instance)) => self.open_inspector(instance),
                Some(Ctl::CloseInspector) => self.close_inspector(),
                Some(Ctl::PlaceInspector(place)) => {
                    self.inspector_place = place;
                    self.send_place();
                }
                Some(Ctl::NodeInstalled(major, result)) => self.node_installed(&major, result),
                Some(Ctl::Pipe { id, token, event }) => self.pipe_event(&id, &token, event),
                Some(Ctl::PipeStuck { id, token }) => {
                    if self.is_current(&id, &token) {
                        self.note(&id, "protocol error: it does not read what Deckly sends");
                        self.crashed(&id);
                    }
                }
                Some(Ctl::Shutdown(reply)) => {
                    self.close_inspector();
                    let ids: Vec<String> = self.slots.keys().cloned().collect();
                    for id in ids {
                        self.stop(&id);
                    }
                    let _ = reply.send(());
                    break;
                }
            }
            self.settle();
        }
    }

    fn is_linked(&self, id: &str) -> bool {
        lock(&self.shared)
            .plugins
            .iter()
            .any(|p| p.id == id && p.source.is_some())
    }

    /// Takes a new list of revoked packages: remembers those this computer
    /// has, stops their copies, and lets the others run again if the list is
    /// `complete`.
    fn learn(&mut self, all: Vec<Revoked>, complete: bool) {
        let all = all.into_iter();
        self.revoked = all
            .map(|r| (r.sha256.to_ascii_lowercase(), r.reason))
            .collect();
        for id in self.provenance.ids() {
            // Stopped all the same; only a later start would not know.
            if let Err(e) = self.provenance.mark(&id, &self.revoked, complete) {
                self.note(&id, &format!("cannot remember what is revoked: {e}"));
            }
        }
        let plugins = lock(&self.shared).plugins.clone();
        let mut changed = false;
        for p in plugins.iter().filter(|p| p.source.is_none()) {
            let copies = self.provenance.read(&p.id).unwrap_or_default();
            let installed = p.recorded.as_ref();
            let installed = installed.and_then(|r| copies.iter().find(|c| c.id == r.copy));
            let why = installed.and_then(|copy| self.why_blocked(&p.id, copy));
            let was = match &p.status {
                Status::Blocked(why) => Some(why),
                _ => None,
            };
            if was != why.as_ref() {
                changed = true;
                if let (None, Some(reason)) = (was, why) {
                    self.note(&p.id, &format!("blocked, because it was revoked: {reason}"));
                    self.stop(&p.id);
                    // The next look at the folder finds it blocked.
                    self.slots.remove(&p.id);
                    self.emit(HostEvent::Blocked {
                        plugin: p.id.clone(),
                        reason,
                    });
                }
            }
            let kept = p.kept.as_ref().and_then(|_| {
                let kept = self.provenance.kept(&p.id).ok()??;
                self.why_blocked(&p.id, &kept)
            });
            let mut s = lock(&self.shared);
            let p = s.plugins.iter_mut().find(|q| q.id == p.id);
            if let Some(now) = p.and_then(|p| p.kept.as_mut()) {
                now.blocked = kept;
            }
        }
        if changed {
            self.rescan();
        }
    }

    /// Why a copy must not run: its package is on the last list, or an
    /// earlier one said so and no complete one has ended that.
    fn why_blocked(&self, id: &str, copy: &provenance::Copy) -> Option<String> {
        let package = copy.package_sha256().map(str::to_ascii_lowercase);
        let listed = package.and_then(|p| self.revoked.get(&p).cloned());
        listed.or_else(|| self.provenance.why_blocked(id, copy))
    }

    fn install(
        &mut self,
        staged: install::Staged,
        mut copy: provenance::Copy,
        terms: Option<Terms>,
        reply: Sender<Result<String, String>>,
    ) {
        let id = staged.manifest.uuid.clone();
        copy.recognize(&self.provenance.read(&id).unwrap_or_default());
        // Both protocols share one process slot and one settings namespace.
        let ready = staged
            .check_destination(&self.config.plugins_dir)
            .map_err(|e| e.to_string())
            // Wherever it comes from: a file, a backup, the catalog or the
            // version kept to go back to.
            .and_then(|()| match self.why_blocked(&id, &copy) {
                Some(why) => Err(format!(
                    "version {} was revoked and is blocked: {why}",
                    copy.version()
                )),
                None => Ok(()),
            })
            .and_then(|()| match terms {
                Some(terms) => self
                    .check_replaceable(&id, &terms.origin)
                    .and_then(|()| self.check_kept(&id, &copy))
                    .and_then(|()| (terms.approve)()),
                None => Ok(()),
            });
        if let Err(e) = ready {
            drop(staged);
            let _ = reply.send(Err(e));
            return;
        }
        // Recorded before it is in place: a crash in between leaves an
        // entry no copy on disk matches, never a copy without one.
        if let Err(e) = self.provenance.push(&id, copy.clone()) {
            drop(staged);
            let _ = reply.send(Err(e));
            return;
        }
        if let Some(earlier) = self.replacing.remove(&id) {
            // Its files are replaced below. Left in the record, it would in
            // time push out the working copy.
            let _ = self.provenance.drop_copy(&id, &earlier.copy);
            let _ = earlier
                .reply
                .send(Err("another copy was installed before it started".into()));
        }
        // A development plugin runs from its own copy and goes on.
        if !self.is_linked(&id) {
            self.stop(&id);
            self.slots.remove(&id);
            self.release(&id);
        }
        match install::place(staged, &self.config.plugins_dir) {
            Ok(Some(replacement)) => {
                let copy = copy.id;
                let replacing = Replacing {
                    replacement,
                    reply,
                    copy,
                };
                self.replacing.insert(id, replacing);
                self.rescan();
            }
            Ok(None) => {
                // Copies recorded earlier are gone from the disk.
                let _ = self.provenance.keep_only(&id, &copy.id);
                self.drop_kept(&id);
                // So is what a copy removed without Deckly was set to.
                if let Err(e) = self.provenance.set_enabled(&id, true) {
                    self.note(&id, &format!("it stays turned off: {e}"));
                }
                lock(&self.shared).changed.remove(&id);
                self.rescan();
                let _ = reply.send(Ok(id));
            }
            Err(e) => {
                let _ = self.provenance.drop_copy(&id, &copy.id);
                self.rescan();
                let _ = reply.send(Err(e.to_string()));
            }
        }
    }

    /// Whether a Marketplace release from `origin` may take the place of
    /// what is there under its id: nothing, or a copy of the same origin.
    fn check_replaceable(&self, id: &str, origin: &Origin) -> Result<(), String> {
        let links = self.config.dev.as_ref().map(|dev| read_links(&dev.links));
        if self.is_linked(id) || links.is_some_and(|l| l.plugins.contains_key(id)) {
            return Err("it is linked for development; unlink it first".into());
        }
        if self.replacing.contains_key(id) {
            return Err("another copy of it is being installed".into());
        }
        // Ids that differ only in case share a folder on Windows and macOS.
        let twin = |p: &&Plugin| p.id != id && p.id.eq_ignore_ascii_case(id);
        if let Some(p) = lock(&self.shared).plugins.iter().find(twin) {
            return Err(format!("the plugin {} has almost the same id", p.id));
        }
        if !install::is_installed(&self.config.plugins_dir, id) {
            return Ok(());
        }
        let copies = self.provenance.read(id)?;
        // No record: nothing says that it is the publisher's.
        let other = match copies
            .iter()
            .map(provenance::Copy::origin)
            .find(|o| o.as_ref() != Some(origin))
        {
            Some(other) => other.unwrap_or(Origin::Manual),
            None if copies.is_empty() => Origin::Manual,
            None => return Ok(()),
        };
        Err(format!("{other} is in its place; remove that first"))
    }

    /// Whether `copy`, if it was put back from the kept one, still may be:
    /// another change can have come first.
    fn check_kept(&self, id: &str, copy: &provenance::Copy) -> Result<(), String> {
        if copy.came_back.is_none() {
            return Ok(());
        }
        let kept = self.provenance.kept(id)?.map(|k| k.id);
        if kept != copy.came_back || !install::is_installed(&self.config.plugins_dir, id) {
            return Err("the version that was kept is not there any more".into());
        }
        Ok(())
    }

    /// Notes which release `id` can go back to, for [`Host::plugins`].
    fn look_for_kept(&self, id: &str) {
        let installed = {
            let s = lock(&self.shared);
            let plugin = s.plugins.iter().find(|p| p.id == id);
            plugin.and_then(|p| p.recorded.clone())
        };
        let find = |installed: Provenance| {
            let kept = self.provenance.kept(id).ok()??;
            let found = kept.provenance()?;
            // A replacement or a way back that was interrupted can leave
            // the entry of the copy that is in place.
            let same =
                found.copy == installed.copy || installed.came_back.as_ref() == Some(&found.copy);
            if same || found.origin != installed.origin {
                return None;
            }
            let dir = install::kept_dir(&self.config.plugins_dir, id);
            let manifest = pipe::load(&dir).ok().filter(|m| m.uuid == id)?;
            provenance::compare(&dir, &manifest, &kept).ok()?;
            let blocked = self.why_blocked(id, &kept);
            Some(Provenance { blocked, ..found })
        };
        let kept = installed.and_then(find);
        if let Some(p) = lock(&self.shared).plugins.iter_mut().find(|p| p.id == id) {
            p.kept = kept;
        }
    }

    fn drop_kept(&self, id: &str) {
        let dropped = install::drop_kept(&self.config.plugins_dir, id)
            .map_err(|e| e.to_string())
            .and_then(|()| self.provenance.set_kept(id, None));
        if let Err(e) = dropped {
            self.note(id, &format!("cannot delete its earlier version: {e}"));
        }
    }

    fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), String> {
        if self.is_linked(id) {
            return Err(format!("{id} runs from a development link"));
        }
        if self.replacing.contains_key(id) {
            return Err("another copy of it is being installed".into());
        }
        if !lock(&self.shared).plugins.iter().any(|p| p.id == id) {
            return Err(format!("Deckly has no plugin {id}"));
        }
        self.provenance.set_enabled(id, enabled)?;
        self.note(id, if enabled { "turned on" } else { "turned off" });
        self.stop(id);
        self.slots.remove(id);
        self.rescan();
        Ok(())
    }

    /// Records an installed copy whose files changed as it is now, as one
    /// the user kept, and starts it.
    fn keep_copy(&mut self, id: &str) -> Result<(), String> {
        if self.is_linked(id) {
            return Err(format!("{id} runs from a development link"));
        }
        let dir = lock(&self.shared)
            .plugins
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.dir.clone())
            .ok_or_else(|| format!("Deckly has no plugin {id}"))?;
        // A change does not make a revoked copy a good one.
        let copies = self.provenance.read(id).unwrap_or_default();
        if let Some(why) = copies.iter().find_map(|c| self.why_blocked(id, c)) {
            return Err(format!("it was revoked and is blocked: {why}"));
        }
        let manifest = if pipe::is_plugin_dir(&dir) {
            pipe::load(&dir)?
        } else {
            Manifest::load(&dir).map_err(|e| e.to_string())?
        };
        if manifest.uuid != id || manifest.folder_name() != dir_name(&dir) {
            return Err(format!("the folder does not hold the plugin {id}"));
        }
        let copy = provenance::record(&dir, &manifest, &Origin::kept(), None)?;
        self.provenance.write(id, &[copy])?;
        lock(&self.shared).changed.remove(id);
        self.note(id, "its changed files were kept as they are");
        self.stop(id);
        self.slots.remove(id);
        self.rescan();
        Ok(())
    }

    /// Checks an installed copy against its install record before it
    /// starts; where it came from, or `None` when it may not start. A copy
    /// installed before Deckly kept records is recorded as it is now, as
    /// one installed by hand.
    fn verify(&mut self, id: &str, dir: &Path, manifest: &Manifest) -> Option<Provenance> {
        if self.is_linked(id) {
            return Some(Provenance {
                copy: String::new(),
                origin: Origin::Development,
                version: manifest.version.clone(),
                package_sha256: None,
                declared: None,
                came_back: None,
                blocked: None,
            });
        }
        let set_recorded = |recorded: Option<Provenance>| {
            if let Some(p) = lock(&self.shared).plugins.iter_mut().find(|p| p.id == id) {
                p.recorded = recorded;
            }
            self.look_for_kept(id);
        };
        let mut blocked = None;
        let refused = match self.provenance.check(id, dir, manifest) {
            provenance::Verdict::Same(copy, count) => match copy.provenance() {
                Some(mut found) => {
                    found.blocked = self.why_blocked(id, &copy);
                    if count > 1 && !self.replacing.contains_key(id) {
                        let _ = self.provenance.keep_only(id, &copy.id);
                    }
                    lock(&self.shared).changed.remove(id);
                    set_recorded(Some(found.clone()));
                    return Some(found);
                }
                None => "its install record is damaged; install it again".to_owned(),
            },
            provenance::Verdict::Unrecorded => {
                let mut found = Provenance {
                    copy: String::new(),
                    origin: Origin::Manual,
                    version: manifest.version.clone(),
                    package_sha256: None,
                    declared: None,
                    came_back: None,
                    blocked: None,
                };
                // Without a record it cannot be checked, as before Deckly
                // kept records; it still runs.
                let recorded =
                    provenance::record(dir, manifest, &Origin::Manual, None).and_then(|copy| {
                        // Its files, put back by hand after it was removed.
                        found.blocked = self.why_blocked(id, &copy);
                        let recorded = copy.id.clone();
                        self.provenance
                            .push(id, copy)
                            .map(|()| found.copy = recorded)
                    });
                lock(&self.shared).changed.remove(id);
                match recorded {
                    Ok(()) => self.note(id, "recorded its files as a copy installed by hand"),
                    Err(e) => self.note(id, &format!("cannot record its files: {e}")),
                }
                set_recorded(Some(found.clone()));
                return Some(found);
            }
            provenance::Verdict::Changed(why) => {
                let copies = self.provenance.read(id).unwrap_or_default();
                blocked = copies.last().and_then(|c| self.why_blocked(id, c));
                let recorded = copies.last().and_then(provenance::Copy::provenance);
                set_recorded(recorded.map(|found| Provenance {
                    blocked: blocked.clone(),
                    ..found
                }));
                why
            }
        };
        self.note(id, &format!("not started: {refused}"));
        {
            let mut s = lock(&self.shared);
            s.changed.insert(id.to_owned());
            if let Some(p) = s.plugins.iter_mut().find(|p| p.id == id) {
                p.manifest = None;
                p.provenance = None;
            }
        }
        // Checked again at the next look at the plugins folder.
        self.slots.remove(id);
        self.set_status(id, blocked.map_or(Status::Failed(refused), Status::Blocked));
        None
    }

    /// Keeps the new copy of a plugin being replaced.
    fn confirm(&mut self, id: &str) -> Result<(), String> {
        let Some(r) = self.replacing.get(id) else {
            return Ok(());
        };
        let fail = |e: &dyn std::fmt::Display| format!("cannot finish replacing it: {e}");
        let keep = !lock(&self.shared).drop_previous;
        match self.worth_keeping(id, r).filter(|_| keep) {
            // Nobody may go back to it. One kept earlier is still good.
            Some(previous) if self.why_blocked(id, &previous).is_some() => {
                r.replacement.confirm().map_err(|e| fail(&e))?;
            }
            Some(previous) => {
                let earlier = self.provenance.kept(id).unwrap_or_default();
                // Recorded first: a stop in between undoes the replacement,
                // and the entry then names the copy in place, which nobody
                // is offered to go back to.
                self.provenance.set_kept(id, Some(previous))?;
                if let Err(e) = r.replacement.keep() {
                    let _ = self.provenance.set_kept(id, earlier);
                    return Err(fail(&e));
                }
            }
            None => {
                r.replacement.confirm().map_err(|e| fail(&e))?;
                self.drop_kept(id);
            }
        }
        // The previous copy is not in its place any more; a failure here
        // only leaves an entry no copy matches.
        let _ = self.provenance.keep_only(id, &r.copy);
        self.look_for_kept(id);
        Ok(())
    }

    /// The record of the copy being replaced, if it is an earlier release of
    /// the same publisher whose files are still the recorded ones. The copy
    /// a way back leaves behind is not kept.
    fn worth_keeping(&self, id: &str, r: &Replacing) -> Option<provenance::Copy> {
        let copies = self.provenance.read(id).ok()?;
        let new = copies.iter().find(|c| c.id == r.copy)?;
        if new.came_back.is_some() {
            return None;
        }
        let (dir, manifest) = r.replacement.previous_manifest()?;
        let mut earlier = copies.iter().rev().filter(|c| c.precedes(new));
        earlier.find_map(|copy| {
            let same = provenance::compare(&dir, &manifest, copy).ok()?;
            Some(same.unwrap_or_else(|| copy.clone()))
        })
    }

    fn installed(&mut self, id: &str) {
        if let Some(r) = self.replacing.remove(id) {
            let _ = r.reply.send(Ok(id.to_owned()));
        }
    }

    /// A plugin said it is ready; false when it may not go on. The previous
    /// copy is given up before the app hears of the new one: from then on
    /// settings may no longer suit the previous copy.
    fn confirm_started(&mut self, id: &str) -> bool {
        let Err(e) = self.confirm(id) else {
            return true;
        };
        self.stop(id);
        self.set_status(id, Status::Failed(e));
        false
    }

    /// Ends the replacements whose new copy will not say it is ready.
    fn settle(&mut self) {
        let ids: Vec<String> = self.replacing.keys().cloned().collect();
        for id in ids {
            let why = if self.is_linked(&id) {
                // The link runs instead, so there is no start to wait for.
                self.confirm(&id).map(|()| self.installed(&id)).err()
            } else {
                let s = lock(&self.shared);
                match s.plugins.iter().find(|p| p.id == id).map(|p| &p.status) {
                    Some(Status::Failed(why)) => Some(why.clone()),
                    Some(Status::Blocked(why)) => Some(format!("it was revoked: {why}")),
                    // Never started only to see whether it would.
                    Some(Status::Disabled) => {
                        drop(s);
                        self.confirm(&id).map(|()| self.installed(&id)).err()
                    }
                    Some(_) => None,
                    None => Some("its files are gone".to_owned()),
                }
            };
            if let Some(why) = why {
                self.go_back(&id, &why);
            }
        }
        if let Some((_, instance)) = self
            .inspector_waiting
            .take_if(|(id, _)| !self.replacing.contains_key(id))
        {
            self.open_inspector(instance);
        }
    }

    /// Puts the previous copy of a plugin being replaced back and starts it.
    fn go_back(&mut self, id: &str, why: &str) {
        let Some(r) = self.replacing.remove(id) else {
            return;
        };
        if !self.is_linked(id) {
            self.stop(id);
            self.slots.remove(id);
            self.release(id);
        }
        let copies = self.provenance.read(id).unwrap_or_default();
        let back = copies
            .iter()
            .any(|c| c.id == r.copy && c.came_back.is_some());
        let (new, previous) = if back {
            ("earlier version", "installed one")
        } else {
            ("new copy", "previous one")
        };
        let result = match r.replacement.undo() {
            Ok(()) => {
                let _ = self.provenance.drop_copy(id, &r.copy);
                Err(format!(
                    "the {new} did not start ({why}), so the {previous} was put back"
                ))
            }
            Err(e) => Err(format!(
                "the {new} did not start ({why}), and the {previous} cannot be put back: {e}"
            )),
        };
        self.rescan();
        if let Err(text) = &result {
            self.note(id, text);
        }
        let _ = r.reply.send(result);
    }

    /// Undoes the replacements an earlier run of Deckly, or a full or
    /// write-protected disk, left unfinished.
    fn recover(&mut self) {
        self.stuck.clear();
        for r in install::unfinished(&self.config.plugins_dir) {
            if self.replacing.contains_key(r.id()) {
                continue;
            }
            match r.undo() {
                Ok(()) => eprintln!(
                    "deckly: replacing plugin {} was interrupted; restored its previous copy",
                    r.id()
                ),
                Err(e) => {
                    let why = format!(
                        "replacing it was interrupted, and the previous copy cannot be put \
                         back: {e}; restart it to try again"
                    );
                    self.stuck.push((r, why));
                }
            }
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.slots
            .values()
            .filter_map(|s| match (s.retry_at, s.started) {
                (Some(at), _) => Some(at),
                (None, Some(started)) if !s.registered && s.child.is_some() => {
                    Some(started + s.register_deadline)
                }
                _ => None,
            })
            .min()
    }

    fn timers(&mut self) {
        let now = Instant::now();
        let due: Vec<String> = self
            .slots
            .iter()
            .filter(|(_, s)| s.retry_at.is_some_and(|at| at <= now))
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            self.launch(&id);
        }
        let silent: Vec<String> = self
            .slots
            .iter()
            .filter(|(_, s)| {
                !s.registered
                    && s.child.is_some()
                    && s.started.is_some_and(|t| now >= t + s.register_deadline)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in silent {
            let piped = self.slots.get(&id).is_some_and(|s| s.pipe.is_some());
            let why = if piped {
                "did not answer Deckly's hello in time"
            } else {
                "did not connect in time"
            };
            self.note(&id, why);
            self.crashed(&id);
            if self.replacing.contains_key(&id) {
                self.set_status(&id, Status::Failed(why.into()));
            }
        }
    }

    fn emit(&self, e: HostEvent) {
        let _ = self.events.send(e);
    }

    fn set_status(&self, id: &str, status: Status) {
        let mut s = lock(&self.shared);
        if matches!(status, Status::Running | Status::Disabled) {
            s.pending.remove(id);
        }
        if let Some(p) = s.plugins.iter_mut().find(|p| p.id == id) {
            p.status = status;
        }
        drop(s);
        self.emit(HostEvent::Changed);
    }

    fn manifest(&self, id: &str) -> Option<(PathBuf, Arc<Manifest>)> {
        lock(&self.shared)
            .plugins
            .iter()
            .find(|p| p.id == id)
            .and_then(|p| Some((p.dir.clone(), p.manifest.clone()?)))
    }

    /// Reads the plugins folder; starts new plugins, stops removed ones.
    fn rescan(&mut self) {
        self.recover();
        let mut found = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&self.config.plugins_dir) {
            for entry in entries.flatten() {
                let dir = entry.path();
                let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                // Stream Deck plugins sit in `<id>.sdPlugin`, Deckly plugins
                // in `<id>` with a `deckly-plugin.json`.
                let (folder_id, loaded) = match name.strip_suffix(".sdPlugin") {
                    Some(id) => (id, Manifest::load(&dir).map_err(|e| e.to_string())),
                    None if pipe::is_plugin_dir(&dir) => (name, pipe::load(&dir)),
                    None => continue,
                };
                if !dir.is_dir() || !manifest::valid_uuid(folder_id) {
                    continue;
                }
                let (manifest, status) = match loaded {
                    Ok(m) if m.uuid == folder_id => (Some(Arc::new(m)), Status::Starting),
                    Ok(m) => (
                        None,
                        Status::Failed(format!("the folder should be named {}", m.folder_name())),
                    ),
                    Err(e) => (None, Status::Failed(e)),
                };
                let id = folder_id.to_owned();
                found.push(Plugin {
                    enabled: self.provenance.enabled(&id),
                    id,
                    dir,
                    manifest,
                    status,
                    source: None,
                    provenance: None,
                    recorded: None,
                    kept: None,
                });
            }
        }
        for (replacement, why) in &self.stuck {
            let dir = replacement.target();
            found.retain(|p| p.dir != dir);
            found.push(Plugin {
                id: replacement.id().to_owned(),
                dir,
                manifest: None,
                status: Status::Failed(why.clone()),
                source: None,
                provenance: None,
                recorded: None,
                kept: None,
                enabled: self.provenance.enabled(replacement.id()),
            });
        }
        if let Some(dev) = self.config.dev.clone() {
            let links = read_links(&dev.links);
            for (id, folder) in &links.plugins {
                // A link wins over an installed copy of the same plugin.
                found.retain(|p| &p.id != id);
                found.push(self.dev_plugin(id, Path::new(folder), &dev));
            }
            // Copies of plugins no longer linked.
            if let Ok(entries) = std::fs::read_dir(&dev.run_dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    if !links.plugins.contains_key(&*name.to_string_lossy()) {
                        let _ = std::fs::remove_dir_all(entry.path());
                    }
                }
            }
        }
        found.sort_by_key(|p| {
            p.manifest
                .as_ref()
                .map_or_else(|| p.id.to_lowercase(), |m| m.name.to_lowercase())
        });
        let gone: Vec<String> = self
            .slots
            .keys()
            .filter(|id| !found.iter().any(|p| &p.id == *id))
            .cloned()
            .collect();
        // A plugin that now runs from another folder (linked, or unlinked
        // back to its installed copy) starts over.
        let moved: Vec<String> = {
            let s = lock(&self.shared);
            found
                .iter()
                .filter(|p| s.plugins.iter().any(|o| o.id == p.id && o.dir != p.dir))
                .map(|p| p.id.clone())
                .collect()
        };
        for id in gone.into_iter().chain(moved) {
            self.stop(&id);
            self.slots.remove(&id);
        }
        let start: Vec<String> = found
            .iter()
            .filter(|p| p.manifest.is_some() && !self.slots.contains_key(&p.id))
            .map(|p| p.id.clone())
            .collect();
        {
            let mut s = lock(&self.shared);
            // Plugins that keep running keep their status.
            for p in &mut found {
                if let Some(old) = s.plugins.iter().find(|o| o.id == p.id)
                    && self.slots.contains_key(&p.id)
                {
                    p.status = old.status.clone();
                    p.provenance = old.provenance.clone();
                    p.recorded = old.recorded.clone();
                    p.kept = old.kept.clone();
                    // The manifest that was checked, too: one put in its
                    // place on disk meanwhile is checked at the next start.
                    if old.manifest.is_some() {
                        p.manifest = old.manifest.clone();
                    }
                }
            }
            s.pending = found
                .iter()
                .filter(|p| p.source.is_none() && self.replacing.contains_key(&p.id))
                .map(|p| p.id.clone())
                .collect();
            s.plugins = found;
        }
        for id in start {
            self.launch(&id);
        }
        self.emit(HostEvent::Changed);
    }

    /// A linked plugin: copied afresh unless it already runs from this
    /// folder.
    fn dev_plugin(&mut self, id: &str, source: &Path, dev: &DevConfig) -> Plugin {
        let run = dev.run_dir.join(id);
        let mut plugin = Plugin {
            id: id.to_owned(),
            dir: run.clone(),
            manifest: None,
            status: Status::Starting,
            source: Some(source.to_owned()),
            provenance: None,
            recorded: None,
            kept: None,
            enabled: true,
        };
        let same = lock(&self.shared)
            .plugins
            .iter()
            .any(|p| p.id == id && p.source.as_deref() == Some(source));
        let running = self.slots.contains_key(id);
        if !(same && running) {
            // Its program may run from the copy about to be replaced.
            if running {
                self.stop(id);
                self.slots.remove(id);
            }
            self.release(id);
            if let Err(e) = refresh_copy(source, &run) {
                plugin.status = Status::Failed(e);
                return plugin;
            }
        }
        match pipe::load(&run) {
            Ok(m) if m.uuid == id => plugin.manifest = Some(Arc::new(m)),
            Ok(m) => {
                plugin.status = Status::Failed(format!(
                    "the linked folder holds plugin {}, not {id}; link it again",
                    m.uuid
                ));
            }
            Err(e) => plugin.status = Status::Failed(e),
        }
        plugin
    }

    /// Stops a plugin and starts it again; a development plugin from a
    /// fresh copy of its folder.
    fn restart(&mut self, id: &str) {
        let stuck = self.stuck.iter().any(|(r, _)| r.id() == id);
        if !self.is_linked(id) && (stuck || self.manifest(id).is_none()) {
            // Tries to put its files right, or finds them put right (a copy
            // refused for changed files), and starts it if that works.
            self.rescan();
            return;
        }
        self.stop(id);
        if let Some(slot) = self.slots.get_mut(id) {
            slot.crashes.clear();
        }
        let dev = self.config.dev.clone();
        let source = lock(&self.shared)
            .plugins
            .iter()
            .find(|p| p.id == id)
            .and_then(|p| p.source.clone());
        if let (Some(dev), Some(source)) = (dev, source) {
            // Not running now, so this copies afresh.
            self.slots.remove(id);
            let fresh = self.dev_plugin(id, &source, &dev);
            let failed = fresh.manifest.is_none();
            let mut s = lock(&self.shared);
            if let Some(p) = s.plugins.iter_mut().find(|p| p.id == id) {
                *p = fresh;
            }
            drop(s);
            if failed {
                self.emit(HostEvent::Changed);
                return;
            }
        }
        self.launch(id);
    }

    fn reload(&mut self, id: &str) -> Result<String, String> {
        let existed = self.slots.contains_key(id);
        self.rescan();
        let status = |s: &Self| {
            lock(&s.shared)
                .plugins
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.status.clone())
        };
        let Some(before) = status(self) else {
            return Err(format!(
                "Deckly has no plugin {id}; link or install it first"
            ));
        };
        let started = if existed && !matches!(before, Status::Failed(_) | Status::Blocked(_)) {
            self.restart(id);
            "restarted"
        } else {
            "started"
        };
        match status(self) {
            Some(Status::Failed(e)) => Err(e),
            Some(Status::Blocked(why)) => Err(format!("it was revoked and is blocked: {why}")),
            _ => Ok(started.to_owned()),
        }
    }

    fn unlink(&mut self, id: &str) -> Result<(), String> {
        let dev = self
            .config
            .dev
            .clone()
            .ok_or("this Deckly runs no development plugins")?;
        let mut links = read_links(&dev.links);
        if links.plugins.remove(id).is_none() {
            return Err(format!("{id} is not linked"));
        }
        write_links(&dev.links, &links)?;
        self.stop(id);
        self.slots.remove(id);
        self.rescan();
        Ok(())
    }

    fn launch(&mut self, id: &str) {
        if let Some(slot) = self.slots.get_mut(id) {
            slot.retry_at = None;
        }
        // Without a manifest no slot either: one would keep a rescan from
        // starting the plugin once its files are right.
        let Some((dir, manifest)) = self.manifest(id) else {
            return;
        };
        let Some(provenance) = self.verify(id, &dir, &manifest) else {
            return;
        };
        let origin = provenance.origin.clone();
        let blocked = provenance.blocked.clone();
        if let Some(p) = lock(&self.shared).plugins.iter_mut().find(|p| p.id == id) {
            p.provenance = Some(provenance);
        }
        if let Some(why) = blocked {
            // Without a slot nothing starts it again, and the next look at
            // the folder checks it anew.
            self.slots.remove(id);
            self.set_status(id, Status::Blocked(why));
            return;
        }
        if !self.is_linked(id) && !self.provenance.enabled(id) {
            // Without a slot, the next look at the folder checks it again.
            self.slots.remove(id);
            self.set_status(id, Status::Disabled);
            return;
        }
        let gate = lock(&self.shared).gate.clone();
        let withheld = !may_have_settings(gate, id, Some(&origin));
        let slot = self.slots.entry(id.to_owned()).or_default();
        slot.origin = Some(origin.clone());
        slot.withheld = withheld;
        if let Some(deckly) = manifest.deckly.clone() {
            self.launch_pipe(id, &dir, &deckly, origin);
            return;
        }
        let token = uuid::Uuid::new_v4().simple().to_string();
        let entry = manifest.entry(&dir);
        let info = {
            let s = lock(&self.shared);
            let platform = plugin_platform(entry.as_ref().ok());
            protocol::registration_info(
                &self.config.app,
                platform,
                id,
                &manifest.version,
                &s.devices,
            )
        };
        let plugin_args = [
            "-port".to_owned(),
            self.server.port().to_string(),
            "-pluginUUID".to_owned(),
            token.clone(),
            "-registerEvent".to_owned(),
            REGISTER_PLUGIN.to_owned(),
            "-info".to_owned(),
            info.clone(),
        ];
        let web = matches!(entry, Ok(Entry::Html(_)));
        let register_deadline = match entry {
            Ok(Entry::Windows(_)) => wine::REGISTER_DEADLINE,
            _ => REGISTER_DEADLINE,
        };
        let plugin_args = plugin_args.map(OsString::from);
        let node = match &entry {
            Ok(Entry::Node(_)) => match self.node_for(id, &manifest) {
                Some(node) => Some(node),
                // Started again once Node.js is installed.
                None => return,
            },
            _ => None,
        };
        let command = match entry {
            Ok(Entry::Node(script)) => node.ok_or_else(String::new).map(|node| {
                let mut args: Vec<OsString> = vec![
                    "--no-global-search-paths".into(),
                    "--enable-source-maps".into(),
                ];
                match manifest.node_debug.as_str() {
                    "enabled" => args.push("--inspect=127.0.0.1:0".into()),
                    "break" => args.push("--inspect-brk=127.0.0.1:0".into()),
                    _ => {}
                }
                args.push(script.into());
                args.extend(plugin_args);
                self.guarded(node.into(), args)
            }),
            Ok(Entry::Native(program)) => {
                make_executable(&program);
                Ok(self.guarded(program.into(), plugin_args.to_vec()))
            }
            Ok(Entry::Windows(program)) => self
                .config
                .wine
                .clone()
                .or_else(wine::find)
                .ok_or_else(|| wine::MISSING.to_owned())
                .map(|wine| {
                    let args = wine::arguments(program, &plugin_args);
                    let mut c = self.guarded(wine.into(), args);
                    wine::configure(&mut c, &self.config.runtimes_dir);
                    c
                }),
            Ok(Entry::Html(page)) => self.web_helper().map(|helper| {
                let mut c = std::process::Command::new(helper);
                c.arg("plugin")
                    .arg(page)
                    .arg(self.server.port().to_string())
                    .arg(&token)
                    .arg(REGISTER_PLUGIN)
                    .arg(&info);
                c
            }),
            Err(e) => Err(e),
        };
        let mut command = match command {
            Ok(c) => c,
            Err(e) => {
                self.set_status(id, Status::Failed(e));
                return;
            }
        };
        let log = self.config.logs_dir.join(format!("{id}.log"));
        // The guard and deckly-web stop when this pipe closes, so plugins
        // never outlive Deckly.
        let lifeline = web || self.config.guard.is_some();
        command.current_dir(&dir).stdin(if lifeline {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        // shortcut: the plugin's own output is not size-limited; the log is
        // truncated at each start. Rotate it if plugins turn out to flood it.
        if let Ok(file) = File::create(&log)
            && let Ok(copy) = file.try_clone()
        {
            command.stdout(file).stderr(copy);
        } else {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
        hide_console(&mut command);
        self.server.allow(&token, REGISTER_PLUGIN);
        match command.spawn() {
            Ok(child) => {
                // Web views share processes of the system with those of other
                // plugins, and deckly-web ends its own.
                if !web {
                    self.started(id, &child);
                }
                let slot = self.slots.entry(id.to_owned()).or_default();
                slot.child = Some(child);
                slot.token = Some(token);
                slot.started = Some(Instant::now());
                slot.register_deadline = register_deadline;
                slot.registered = false;
                self.set_status(id, Status::Starting);
            }
            Err(e) => {
                self.server.forbid(&token);
                self.note(id, &format!("cannot start: {e}"));
                self.set_status(id, Status::Failed(format!("cannot start: {e}")));
            }
        }
    }

    /// Starts a Deckly plugin with pipes on its standard input and output
    /// and says `hello`. It needs no guard: when Deckly goes away its input
    /// closes and it exits.
    fn launch_pipe(
        &mut self,
        id: &str,
        dir: &Path,
        m: &deckly_plugin_protocol::Manifest,
        origin: Origin,
    ) {
        let program = match pipe::program(dir, m) {
            Ok(p) => p,
            Err(e) => {
                self.set_status(id, Status::Failed(e));
                return;
            }
        };
        make_executable(&program);
        let mut command = std::process::Command::new(&program);
        command
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        // Standard error is the plugin's log, truncated at each start.
        match File::create(self.config.logs_dir.join(format!("{id}.log"))) {
            Ok(file) => command.stderr(file),
            Err(_) => command.stderr(Stdio::null()),
        };
        hide_console(&mut command);
        let token = uuid::Uuid::new_v4().simple().to_string();
        let spawned = command.spawn();
        if let Ok(child) = &spawned {
            // At once: what it starts before this is not seen.
            self.started(id, child);
        }
        let started = spawned.and_then(|mut child| {
            let pipes = child.stdin.take().zip(child.stdout.take());
            let Some((stdin, stdout)) = pipes else {
                end_child(child, false);
                return Err(std::io::Error::other("no pipes to the plugin"));
            };
            let ctl = self.ctl.clone();
            let (pid, ptoken) = (id.to_owned(), token.clone());
            let report = move |event| {
                ctl.send(Ctl::Pipe {
                    id: pid.clone(),
                    token: ptoken.clone(),
                    event,
                })
                .is_ok()
            };
            let connected = pipe::Pipe::start(stdin, origin)
                .and_then(|p| pipe::read(stdout, report).map(|()| p));
            match connected {
                Ok(p) => Ok((child, p)),
                Err(e) => {
                    end_child(child, false);
                    Err(e)
                }
            }
        });
        let (child, pipe) = match started {
            Ok(c) => c,
            Err(e) => {
                self.note(id, &format!("cannot start: {e}"));
                self.set_status(id, Status::Failed(format!("cannot start: {e}")));
                return;
            }
        };
        let ctl = self.ctl.clone();
        let (pid, ptoken) = (id.to_owned(), token.clone());
        let exited = process::watch(&child, move || {
            // Nothing happens when the end of its output has said so.
            let _ = ctl.send(Ctl::Pipe {
                id: pid,
                token: ptoken,
                event: pipe::Incoming::Closed,
            });
        });
        if let Err(e) = exited {
            self.note(id, &format!("cannot watch for its exit: {e}"));
        }
        let hello = pipe::hello(&self.config.app.language, &lock(&self.shared).devices);
        if debug() {
            self.note(id, &format!("-> {hello:?}"));
        }
        let _ = pipe.send(&hello);
        let slot = self.slots.entry(id.to_owned()).or_default();
        slot.child = Some(child);
        slot.pipe = Some(pipe);
        slot.token = Some(token);
        slot.started = Some(Instant::now());
        slot.register_deadline = READY_DEADLINE;
        slot.registered = false;
        self.set_status(id, Status::Starting);
    }

    /// Where the copy of a plugin started last came from.
    fn origin_of(&self, id: &str) -> Option<Origin> {
        self.slots.get(id).and_then(|s| s.origin.clone())
    }

    /// Whether the copy of a plugin started last got none of its settings.
    fn withheld(&self, id: &str) -> bool {
        self.slots.get(id).is_none_or(|s| s.withheld)
    }

    /// Whether `token` belongs to the running copy of plugin `id`.
    fn is_current(&self, id: &str, token: &str) -> bool {
        self.slots
            .get(id)
            .is_some_and(|s| s.token.as_deref() == Some(token))
    }

    /// Something from a Deckly plugin's reader thread. A broken frame or
    /// rule is a protocol error: noted in plain words in the plugin's log,
    /// and the plugin restarts with the usual backoff.
    fn pipe_event(&mut self, id: &str, token: &str, event: pipe::Incoming) {
        if !self.is_current(id, token) {
            return;
        }
        let registered = self.slots.get(id).is_some_and(|s| s.registered);
        match event {
            pipe::Incoming::Message(received) => {
                if debug() {
                    // Only the kind: settings a plugin sends carry its
                    // secrets' values.
                    let kind = serde_json::to_value(&received.message)
                        .ok()
                        .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_owned))
                        .unwrap_or_default();
                    self.note(id, &format!("<- {kind}"));
                }
                if !registered {
                    if let Err(e) = pipe::check_ready(&received.message) {
                        self.note(id, &format!("protocol error: {e}"));
                        self.crashed(id);
                        return;
                    }
                    if !self.confirm_started(id) {
                        return;
                    }
                    let Some(slot) = self.slots.get_mut(id) else {
                        return;
                    };
                    slot.registered = true;
                    if let Some(p) = slot.pipe.clone() {
                        lock(&self.shared)
                            .pipes
                            .insert(id.to_owned(), (token.to_owned(), p));
                    }
                    self.set_status(id, Status::Running);
                    self.emit(HostEvent::Started(id.to_owned()));
                    self.installed(id);
                    return;
                }
                match pipe::command(received) {
                    Ok(Some(command)) => self.emit(HostEvent::Command {
                        plugin: id.to_owned(),
                        origin: self.origin_of(id),
                        withheld: self.withheld(id),
                        command,
                    }),
                    Ok(None) => {}
                    Err(e) => {
                        self.note(id, &format!("protocol error: {e}"));
                        self.crashed(id);
                    }
                }
            }
            pipe::Incoming::Error(e) => {
                self.note(id, &format!("protocol error: {e}"));
                self.crashed(id);
            }
            pipe::Incoming::Closed => {
                // The output closes as the process exits; give it a moment
                // so the exit code can be reported.
                if let Some(child) = self.slots.get_mut(id).and_then(|s| s.child.as_mut()) {
                    let deadline = Instant::now() + Duration::from_millis(200);
                    while Instant::now() < deadline && matches!(child.try_wait(), Ok(None)) {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                self.crashed(id);
            }
        }
    }

    /// A plugin command, run through the guard when there is one.
    fn guarded(&self, program: OsString, args: Vec<OsString>) -> std::process::Command {
        match &self.config.guard {
            Some(guard) => {
                let mut c = std::process::Command::new(guard);
                c.arg(GUARD_ARG).arg(program).args(args);
                c
            }
            None => {
                let mut c = std::process::Command::new(program);
                c.args(args);
                c
            }
        }
    }

    /// The Node.js a plugin asks for in its manifest, or `None` while it is
    /// being installed; the plugin starts when the install ends.
    fn node_for(&mut self, id: &str, manifest: &Manifest) -> Option<PathBuf> {
        if let Some(node) = &self.config.node {
            return Some(node.clone());
        }
        let major = manifest
            .node_version
            .as_deref()
            .and_then(node::major)
            .unwrap_or_else(|| node::DEFAULT_MAJOR.to_owned());
        if let Some(found) = node::find(&self.config.runtimes_dir, &major)
            .or_else(|| self.node_fallback.get(&major).cloned())
        {
            return Some(found);
        }
        let first = !self.node_waiting.contains_key(&major);
        let waiting = self.node_waiting.entry(major.clone()).or_default();
        if !waiting.iter().any(|w| w == id) {
            waiting.push(id.to_owned());
        }
        if first {
            let ctl = self.ctl.clone();
            let runtimes = self.config.runtimes_dir.clone();
            let m = major.clone();
            let spawned = std::thread::Builder::new()
                .name("deckly-node-install".into())
                .spawn(move || {
                    let result = node::install(&runtimes, &m);
                    let _ = ctl.send(Ctl::NodeInstalled(m, result));
                });
            if let Err(e) = spawned {
                self.node_installed(&major, Err(e.to_string()));
                return None;
            }
        }
        self.note(id, &format!("installing Node.js {major} from nodejs.org"));
        self.set_status(id, Status::Installing(format!("Node.js {major}")));
        None
    }

    /// Starts the plugins that waited for a Node.js install. When it failed
    /// they run on the `node` on `PATH`, if any, with a note in their log.
    fn node_installed(&mut self, major: &str, result: Result<PathBuf, String>) {
        let ids = self.node_waiting.remove(major).unwrap_or_default();
        if let Err(e) = &result {
            let Some(other) = node::on_path() else {
                for id in &ids {
                    self.note(id, &format!("cannot install Node.js {major}: {e}"));
                    let why = format!("needs Node.js {major}, which could not be installed: {e}");
                    self.set_status(id, Status::Failed(why));
                }
                return;
            };
            for id in &ids {
                let note = format!(
                    "cannot install Node.js {major} ({e}); using {} instead",
                    other.display()
                );
                self.note(id, &note);
            }
            self.node_fallback.insert(major.to_owned(), other);
        }
        for id in ids {
            self.launch(&id);
        }
    }

    fn web_helper(&self) -> Result<PathBuf, String> {
        self.config
            .web_helper
            .clone()
            .filter(|p| p.is_file())
            .ok_or_else(|| "needs the deckly-web helper, which is not installed".to_owned())
    }

    /// Remembers a plugin process that was just started, for
    /// [`Supervisor::release`].
    fn started(&mut self, id: &str, child: &Child) {
        let family = self.families.entry(id.to_owned()).or_default();
        if let Err(e) = family.add(child) {
            self.note(
                id,
                &format!("programs it leaves running are not ended: {e}"),
            );
        }
    }

    /// Ends what a stopped plugin left running, where that would keep its
    /// files from being moved or deleted (Windows).
    fn release(&mut self, id: &str) {
        if let Some(family) = self.families.remove(id) {
            family.end();
        }
    }

    /// Stops a plugin's process without restarting it.
    fn stop(&mut self, id: &str) {
        // Keep even empty entries: the download is still in flight, but
        // its completion must not start a later copy with the same id.
        for waiting in self.node_waiting.values_mut() {
            waiting.retain(|plugin| plugin != id);
        }
        if lock(&self.shared)
            .inspector
            .as_ref()
            .is_some_and(|i| i.plugin == id)
        {
            self.close_inspector();
        }
        let Some(slot) = self.slots.get_mut(id) else {
            return;
        };
        if let Some(token) = slot.token.take() {
            self.server.forbid(&token);
        }
        // Dropping the last handle to a Deckly plugin's input closes it once
        // what is queued is written; the plugin then exits.
        let piped = slot.pipe.take().is_some();
        let child = slot.child.take();
        slot.registered = false;
        slot.started = None;
        slot.retry_at = None;
        {
            let mut s = lock(&self.shared);
            s.live.remove(id);
            s.pipes.remove(id);
        }
        if let Some(child) = child {
            end_child(child, piped);
        }
    }

    /// A plugin stopped on its own: restart it after a pause that grows
    /// with each crash, or give up after too many.
    fn crashed(&mut self, id: &str) {
        let exit = self
            .slots
            .get_mut(id)
            .and_then(|s| s.child.as_mut())
            .and_then(|c| c.try_wait().ok().flatten());
        let reason = match exit.and_then(|s| s.code()) {
            Some(code) => format!("stopped with exit code {code}"),
            None => "stopped".to_owned(),
        };
        if self.replacing.contains_key(id) {
            // The previous copy comes back instead of another try, once
            // this one no longer holds its files.
            self.stop(id);
            self.set_status(id, Status::Failed(reason));
            return;
        }
        // A Deckly plugin is left to exit on its own in the background, so a
        // plugin that ignores its closed input cannot hold up the host.
        let piped = self.slots.get(id).is_some_and(|s| s.pipe.is_some());
        if piped
            && let Some(slot) = self.slots.get_mut(id)
            && let Some(child) = slot.child.take()
        {
            slot.pipe = None;
            lock(&self.shared).pipes.remove(id);
            let spawned = std::thread::Builder::new()
                .name("deckly-plugin-stop".into())
                .spawn(move || end_child(child, true));
            if let Err(e) = spawned {
                self.note(id, &format!("cannot stop in the background: {e}"));
            }
        }
        self.stop(id);
        let Some(slot) = self.slots.get_mut(id) else {
            return;
        };
        let now = Instant::now();
        slot.crashes
            .retain(|t| now.duration_since(*t) < CRASH_WINDOW);
        slot.crashes.push(now);
        let count = slot.crashes.len();
        if count >= MAX_CRASHES {
            self.note(id, &format!("{reason}; giving up after {count} crashes"));
            self.set_status(
                id,
                Status::Failed(format!("{reason} {count} times; see the log")),
            );
            return;
        }
        let delay = Duration::from_secs(1 << (count - 1).min(6));
        slot.retry_at = Some(now + delay);
        self.note(id, &format!("{reason}; restarting in {}s", delay.as_secs()));
        self.set_status(id, Status::Restarting(reason));
    }

    fn plugin_by_token(&self, token: &str) -> Option<String> {
        self.slots
            .iter()
            .find(|(_, s)| s.token.as_deref() == Some(token))
            .map(|(id, _)| id.clone())
    }

    fn server_event(&mut self, e: ServerEvent) {
        let inspector = {
            let s = lock(&self.shared);
            s.inspector
                .as_ref()
                .map(|i| (i.token.clone(), i.plugin.clone(), i.instance.clone()))
        };
        match e {
            ServerEvent::WrongRegistration { token } => {
                if let Some(id) = self.plugin_by_token(&token)
                    && self.replacing.contains_key(&id)
                {
                    self.go_back(&id, "wrong registration event");
                }
            }
            ServerEvent::Registered { token } => {
                if let Some((t, plugin, instance)) = &inspector
                    && *t == token
                {
                    self.send(
                        plugin,
                        instance.inspector_event("propertyInspectorDidAppear"),
                    );
                    return;
                }
                let Some(id) = self.plugin_by_token(&token) else {
                    return;
                };
                if !self.confirm_started(&id) {
                    return;
                }
                if let Some(slot) = self.slots.get_mut(&id) {
                    slot.registered = true;
                }
                let origin = self.origin_of(&id);
                lock(&self.shared).live.insert(id.clone(), (token, origin));
                self.set_status(&id, Status::Running);
                self.installed(&id);
                self.emit(HostEvent::Started(id));
            }
            ServerEvent::Message { token, text } => {
                if let Some((t, plugin, instance)) = inspector.clone()
                    && t == token
                {
                    if debug() {
                        self.note(&plugin, &format!("<- inspector {text}"));
                    }
                    let page_withheld = lock(&self.shared)
                        .inspector
                        .as_ref()
                        .is_none_or(|i| i.withheld);
                    match protocol::parse_command(&text) {
                        Ok(Command::SendToPlugin { payload, .. }) => {
                            let msg = protocol::forward(
                                "sendToPlugin",
                                &instance.action,
                                &instance.context,
                                &payload,
                            );
                            self.send(&plugin, msg);
                        }
                        Ok(command) => self.emit(HostEvent::InspectorCommand {
                            origin: self.origin_of(&plugin),
                            withheld: page_withheld,
                            plugin,
                            instance,
                            command,
                        }),
                        Err(e) => self.note(&plugin, &format!("bad inspector message: {e}")),
                    }
                    return;
                }
                let Some(id) = self.plugin_by_token(&token) else {
                    return;
                };
                if debug() {
                    self.note(&id, &format!("<- {text}"));
                }
                match protocol::parse_command(&text) {
                    Ok(Command::LogMessage { message }) => self.note(&id, &message),
                    Ok(Command::SendToPropertyInspector { context, payload }) => {
                        if let Some((t, plugin, instance)) = inspector
                            && plugin == id
                            && instance.context == context
                        {
                            let msg = protocol::forward(
                                "sendToPropertyInspector",
                                &instance.action,
                                &context,
                                &payload,
                            );
                            self.server.send(&t, msg);
                        }
                    }
                    Ok(command) => self.emit(HostEvent::Command {
                        origin: self.origin_of(&id),
                        withheld: self.withheld(&id),
                        plugin: id,
                        command,
                    }),
                    Err(e) => self.note(&id, &format!("bad message: {e}")),
                }
            }
            ServerEvent::Closed { token } => {
                if inspector.as_ref().is_some_and(|(t, _, _)| *t == token) {
                    self.close_inspector();
                    return;
                }
                if let Some(id) = self.plugin_by_token(&token) {
                    self.crashed(&id);
                }
            }
        }
    }

    fn send(&self, plugin: &str, text: String) {
        let live = lock(&self.shared).live.get(plugin).cloned();
        if debug() {
            self.note(plugin, &format!("-> {text}"));
        }
        if let Some((t, _)) = live {
            self.server.send(&t, text);
        }
    }

    /// Why a property inspector cannot be opened, for the plugin's log and
    /// the editor.
    fn no_inspector(&self, id: &str, context: &str, why: String) {
        self.note(id, &format!("cannot open settings: {why}"));
        lock(&self.shared).inspector_error = Some((context.to_owned(), why));
        self.emit(HostEvent::Changed);
    }

    /// Whether the settings page `page` is one the installed copy came
    /// with, unchanged. The page runs as the plugin does.
    fn check_page(
        &self,
        id: &str,
        dir: &Path,
        manifest: &Manifest,
        page: &Path,
    ) -> Result<(), String> {
        if self.is_linked(id) {
            return Ok(());
        }
        match self.provenance.check(id, dir, manifest) {
            provenance::Verdict::Same(copy, _) if self.why_blocked(id, &copy).is_some() => {
                Err("this version of the plugin was revoked and is blocked".into())
            }
            provenance::Verdict::Same(copy, _) if copy.holds(dir, page) => Ok(()),
            provenance::Verdict::Same(..) => {
                Err("the page was not there when Deckly installed the plugin".into())
            }
            // It could not be recorded, and runs unchecked.
            provenance::Verdict::Unrecorded => Ok(()),
            provenance::Verdict::Changed(why) => Err(format!(
                "{why}. Restart the plugin to be offered that in its menu"
            )),
        }
    }

    fn open_inspector(&mut self, mut instance: Instance) {
        self.close_inspector();
        lock(&self.shared).inspector_error = None;
        let found = lock(&self.shared).plugins.iter().find_map(|p| {
            let m = p.manifest.as_ref()?;
            let action = m.action(&instance.action)?;
            Some((p.id.clone(), p.dir.clone(), m.clone(), action.clone()))
        });
        let Some((id, dir, manifest, action)) = found else {
            return;
        };
        if self.replacing.contains_key(&id) {
            self.inspector_waiting = Some((id, instance));
            return;
        }
        let path = if action.property_inspector.is_empty() {
            &manifest.property_inspector
        } else {
            &action.property_inspector
        };
        let Some(page) = manifest::find_file(&dir, path) else {
            return;
        };
        let helper = match self.web_helper() {
            Ok(h) => h,
            Err(e) => return self.no_inspector(&id, &instance.context, e),
        };
        if let Err(e) = self.check_page(&id, &dir, &manifest, &page) {
            return self.no_inspector(&id, &instance.context, e);
        }
        let origin = self.origin_of(&id);
        let gate = lock(&self.shared).gate.clone();
        // A page opened between the permission and the restart waits for the
        // restart like its plugin.
        let withheld = self.withheld(&id) || !may_have_settings(gate, &id, origin.as_ref());
        if withheld {
            instance.settings = serde_json::json!({});
        }
        let token = uuid::Uuid::new_v4().simple().to_string();
        let info = {
            let s = lock(&self.shared);
            let platform = plugin_platform(manifest.entry(&dir).ok().as_ref());
            protocol::registration_info(
                &self.config.app,
                platform,
                &id,
                &manifest.version,
                &s.devices,
            )
        };
        let title = format!("{} - {}", action.name, manifest.name);
        let mut command = std::process::Command::new(helper);
        command
            .arg("inspector")
            .arg(page)
            .arg(self.server.port().to_string())
            .arg(&token)
            .arg(REGISTER_INSPECTOR)
            .arg(&info)
            .arg(instance.action_info())
            .arg(title)
            .args(lock(&self.shared).owner.map(|o| o.to_string()))
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_console(&mut command);
        self.server.allow(&token, REGISTER_INSPECTOR);
        match command.spawn() {
            Ok(child) => {
                self.inspector_child = Some(child);
                self.send_place();
                lock(&self.shared).inspector = Some(OpenInspector {
                    plugin: id,
                    origin,
                    withheld,
                    instance,
                    token,
                });
            }
            Err(e) => {
                self.server.forbid(&token);
                self.no_inspector(&id, &instance.context, e.to_string());
            }
        }
    }

    fn close_inspector(&mut self) {
        self.inspector_waiting = None;
        let open = lock(&self.shared).inspector.take();
        if let Some(child) = self.inspector_child.take() {
            end_child(child, false);
        }
        if let Some(i) = open {
            self.server.forbid(&i.token);
            self.send(
                &i.plugin,
                i.instance.inspector_event("propertyInspectorDidDisappear"),
            );
        }
    }

    /// Tells the property inspector helper where to draw itself, through
    /// its standard input (one line per change).
    fn send_place(&mut self) {
        // Standalone inspectors must stay visible on platforms without an owner.
        if lock(&self.shared).owner.is_none() {
            return;
        }
        let line = match self.inspector_place {
            Some([x, y, w, h]) => format!("place {x} {y} {w} {h}\n"),
            None => "hide\n".to_owned(),
        };
        if let Some(stdin) = self.inspector_child.as_mut().and_then(|c| c.stdin.as_mut()) {
            let _ = stdin.write_all(line.as_bytes());
            let _ = stdin.flush();
        }
    }

    fn note(&self, id: &str, text: &str) {
        append_log(&self.config.logs_dir, id, text);
    }
}

/// The platform a plugin is told it runs on: a Windows program under Wine
/// sees Windows, so its settings page must hear the same.
fn plugin_platform(entry: Option<&Entry>) -> &'static str {
    match entry {
        Some(Entry::Windows(_)) => "windows",
        _ => manifest::current_platform(),
    }
}

/// Plugin archives made on Windows hold no file modes, so a Unix program in
/// one unpacks without its executable bit.
fn make_executable(program: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(program) {
            let mode = meta.permissions().mode();
            if mode & 0o100 == 0 {
                let added = std::fs::Permissions::from_mode(mode | 0o100);
                let _ = std::fs::set_permissions(program, added);
            }
        }
    }
    #[cfg(not(unix))]
    let _ = program;
}

/// The SHA-256 of at most `max` bytes of a file, read from its start.
fn hash_from_start(file: &mut File, max: u64) -> std::io::Result<String> {
    use std::io::Seek;
    file.rewind()?;
    provenance::sha256_reader(file.take(max))
}

/// The link file; missing or damaged reads as no links (a damaged file is
/// noted on standard error, and the tool writes it whole again).
fn read_links(path: &Path) -> proto::dev::Links {
    let Ok(meta) = std::fs::metadata(path) else {
        return proto::dev::Links::default();
    };
    if meta.len() > proto::dev::MAX_LINKS_BYTES as u64 {
        eprintln!("deckly: {} is too large; no plugins linked", path.display());
        return proto::dev::Links::default();
    }
    match std::fs::read(path).map_err(|e| e.to_string()) {
        Ok(bytes) => proto::dev::Links::parse(&bytes).unwrap_or_else(|e| {
            eprintln!("deckly: {e}");
            proto::dev::Links::default()
        }),
        Err(e) => {
            eprintln!("deckly: cannot read {}: {e}", path.display());
            proto::dev::Links::default()
        }
    }
}

/// Writes the link file through a temporary name, so a reader never sees
/// half of it.
fn write_links(path: &Path, links: &proto::dev::Links) -> Result<(), String> {
    let temp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4().simple()));
    std::fs::write(&temp, links.to_json())
        .and_then(|()| std::fs::rename(&temp, path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&temp);
            format!("cannot write {}: {e}", path.display())
        })
}

/// Copies a linked folder to where it runs from.
fn refresh_copy(source: &Path, run: &Path) -> Result<(), String> {
    if !source.is_dir() {
        return Err(format!(
            "the linked folder {} is missing; build the plugin again, or unlink it",
            source.display()
        ));
    }
    if !pipe::is_plugin_dir(source) {
        return Err(format!(
            "the linked folder {} holds no {}; build the plugin, or unlink it",
            source.display(),
            proto::MANIFEST_FILE
        ));
    }
    install::copy_fresh(source, run).map_err(|e| format!("cannot copy the linked folder: {e}"))
}

fn dir_name(dir: &Path) -> &str {
    dir.file_name().and_then(|n| n.to_str()).unwrap_or_default()
}

/// Adds a line of Deckly's own to a plugin's log.
fn append_log(logs_dir: &Path, id: &str, text: &str) {
    let path = logs_dir.join(format!("{id}.log"));
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
        return;
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let line: String = text.chars().take(4096).collect();
        let _ = writeln!(f, "[deckly] {line}");
    }
}

/// DECKLY_PLUGIN_DEBUG=1 writes messages to and from plugins into their
/// logs; what a Deckly plugin sends only by kind, since it may hold secrets.
fn debug() -> bool {
    static DEBUG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DEBUG.get_or_init(|| std::env::var_os("DECKLY_PLUGIN_DEBUG").is_some())
}

/// Stops a plugin process. A guard or deckly-web gets its pipe closed so it
/// can stop what it runs first; it is killed if it does not exit in time.
/// `input_closed` is for a Deckly plugin, whose input the host already
/// closed.
fn end_child(mut child: Child, input_closed: bool) {
    if child.stdin.take().is_some() || input_closed {
        let deadline = Instant::now() + EXIT_GRACE;
        while Instant::now() < deadline {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn late_node_install_only_starts_current_waiters() {
    let scratch = std::env::temp_dir().join(format!("deckly-late-node-{}", std::process::id()));
    // No runtime download: simulate a shared install already in flight.
    let mut supervisor = Supervisor {
        config: Config {
            plugins_dir: PathBuf::new(),
            logs_dir: scratch.join("logs"),
            web_helper: None,
            node: None,
            wine: None,
            runtimes_dir: PathBuf::new(),
            provenance_dir: scratch.join("installs"),
            guard: None,
            dev: None,
            revoked: None,
            app: AppInfo {
                language: "en".into(),
                platform_version: String::new(),
                font: String::new(),
            },
        },
        provenance: provenance::Store::new(scratch.join("installs")),
        server: Server::start(|_| {}).unwrap(),
        shared: Default::default(),
        events: channel().0,
        ctl: channel().0,
        slots: HashMap::new(),
        families: HashMap::new(),
        replacing: HashMap::new(),
        stuck: vec![],
        inspector_child: None,
        inspector_waiting: None,
        inspector_place: None,
        node_waiting: HashMap::from([(
            "22".into(),
            vec!["com.example.old".into(), "com.example.other".into()],
        )]),
        node_fallback: HashMap::new(),
        revoked: Default::default(),
    };
    supervisor.stop("com.example.old");
    // A launch attempt would fail (no program). The new same-ID copy
    // must keep its status; the other waiter should get its attempt.
    for (id, status) in [
        ("com.example.old", Status::Running),
        ("com.example.other", Status::Installing("Node.js 22".into())),
    ] {
        let manifest = Manifest::parse(br#"{"Name":"Test"}"#, id).unwrap();
        lock(&supervisor.shared).plugins.push(Plugin {
            id: id.into(),
            dir: PathBuf::new(),
            manifest: Some(Arc::new(manifest)),
            status,
            source: None,
            provenance: None,
            recorded: None,
            kept: None,
            enabled: true,
        });
    }
    supervisor.node_installed("22", Ok(PathBuf::new()));
    let shared = lock(&supervisor.shared);
    assert_eq!(shared.plugins[0].status, Status::Running);
    assert!(matches!(shared.plugins[1].status, Status::Failed(_)));
    let _ = std::fs::remove_dir_all(scratch);
}

/// Console programs would open a window each on Windows.
pub(crate) fn hide_console(command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}
