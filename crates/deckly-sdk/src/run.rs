//! The run loop: the handshake, a reader thread for standard input, a
//! timer thread, and the dispatcher that calls the actions.

use crate::key::{KeyInner, Output, TimerCtl};
use crate::shared::{Running, Store, Waker};
use crate::{
    Action, ButtonHandler, ChoicesHandler, Error, Globals, GlobalsHandler, Key, Plugin, Result,
    SDK_VERSION, SearchHandler,
};
use deckly_plugin_protocol::limits::{MAX_CHOICES, MAX_ERROR_CHARS};
use deckly_plugin_protocol::{
    Choice, HostMessage, KeyInfo, MIN_PROTOCOL, PROTOCOL, PluginMessage, Reader, Received, truncate,
};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a plugin may take to stop after Deckly closed its input before
/// it exits anyway (the host kills it a little later).
const EXIT_GRACE: Duration = Duration::from_secs(2);

enum Event {
    Host(HostMessage),
    Tick {
        context: String,
        generation: u64,
    },
    /// A [`crate::Shared`] value changed.
    Redraw,
    End,
}

/// What every new key needs.
pub(crate) struct Common {
    out: Arc<Output>,
    timers: Sender<TimerCtl>,
    timer_ids: Arc<AtomicU64>,
    globals: Globals,
    store: Arc<Store>,
    waker: Arc<Waker>,
}

/// One key with its action value, behind a type-erased face.
pub(crate) trait Slot: Send {
    fn appear(&mut self);
    fn disappear(&mut self);
    fn down(&mut self, info: KeyInfo);
    fn up(&mut self, info: KeyInfo);
    fn settings(&mut self, info: KeyInfo);
    fn tick(&mut self, generation: u64);
    fn button(&mut self, info: KeyInfo, field: &str);
    fn globals_changed(&mut self);
    /// Asks the face again after a shared value changed.
    fn redraw(&self);
    /// Ends a key made only to answer a button, without `key_disappear`.
    fn discard(&mut self);
}

type SearchFn = fn(&str, &str, &Value, &Globals) -> std::result::Result<Vec<Choice>, String>;
type ChoicesFn = fn(&str, &Value, &Globals) -> std::result::Result<Vec<Choice>, String>;

/// What the SDK knows of one action type.
#[derive(Clone)]
pub(crate) struct Maker {
    /// The full action id.
    id: String,
    make: fn(KeyInfo, &Common, bool) -> Box<dyn Slot>,
    choices: ChoicesFn,
    search: SearchFn,
}

pub(crate) fn maker<A: Action>(id: String) -> Maker {
    Maker {
        id,
        make: make::<A>,
        choices: choices_of::<A>,
        search: search_of::<A>,
    }
}

fn search_of<A: Action>(
    field: &str,
    query: &str,
    settings: &Value,
    globals: &Globals,
) -> std::result::Result<Vec<Choice>, String> {
    let (settings, _) = crate::settings::read(settings);
    A::search(field, query, &settings, globals)
}

fn choices_of<A: Action>(
    field: &str,
    settings: &Value,
    globals: &Globals,
) -> std::result::Result<Vec<Choice>, String> {
    let (settings, _) = crate::settings::read(settings);
    A::choices(field, &settings, globals)
}

fn make<A: Action>(info: KeyInfo, shared: &Common, shown: bool) -> Box<dyn Slot> {
    let settings = read_settings::<A>(&info);
    let key = Key::<A>::new(KeyInner {
        context: info.context.clone(),
        info: Mutex::new(info),
        settings: Mutex::new(settings),
        alive: AtomicBool::new(true),
        shown,
        timer: AtomicU64::new(0),
        timer_ids: shared.timer_ids.clone(),
        out: shared.out.clone(),
        timers: shared.timers.clone(),
        globals: shared.globals.clone(),
        store: shared.store.clone(),
    });
    Box::new(Instance {
        action: A::default(),
        key,
    })
}

fn read_settings<A: Action>(info: &KeyInfo) -> A::Settings {
    let (settings, note) = crate::settings::read(&info.settings);
    if let Some(note) = note {
        eprintln!(
            "deckly-sdk: settings of key {} ({}): {note}",
            info.context, info.action
        );
    }
    settings
}

struct Instance<A: Action> {
    action: A,
    key: Key<A>,
}

impl<A: Action> Instance<A> {
    /// Takes what moved (place, device, state) from a newer description;
    /// settings stay as the plugin last knew them.
    fn update(&self, info: KeyInfo) {
        let mut mine = self
            .key
            .inner
            .info
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let settings = std::mem::take(&mut mine.settings);
        *mine = KeyInfo { settings, ..info };
    }

    /// Shows the state the key is in and what [`Action::face`] draws now; the
    /// key skips what it shows already.
    fn draw(&self) {
        if let Some(state) = self.action.state(&self.key) {
            self.key.set_state(state);
        }
        if let Some(face) = self.action.face(&self.key) {
            self.key.set_face(face);
        }
    }
}

impl<A: Action> Slot for Instance<A> {
    fn appear(&mut self) {
        self.action.key_appear(&self.key);
        self.draw();
    }

    fn disappear(&mut self) {
        self.key.stop_timer();
        self.action.key_disappear(&self.key);
        self.key.inner.alive.store(false, Ordering::Relaxed);
        self.key.inner.out.forget(&self.key.inner.context);
    }

    fn down(&mut self, info: KeyInfo) {
        self.update(info);
        self.action.key_down(&self.key);
        self.draw();
    }

    fn up(&mut self, info: KeyInfo) {
        self.update(info);
        self.action.key_up(&self.key);
        self.draw();
    }

    fn settings(&mut self, info: KeyInfo) {
        let settings = read_settings::<A>(&info);
        *self
            .key
            .inner
            .settings
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = settings;
        self.update(info);
        self.action.settings_changed(&self.key);
        self.draw();
    }

    fn tick(&mut self, generation: u64) {
        if self.key.inner.timer.load(Ordering::Relaxed) == generation && self.key.is_visible() {
            self.action.tick(&self.key);
            self.draw();
        }
    }

    fn button(&mut self, info: KeyInfo, field: &str) {
        // The form edits settings the plugin may not have heard of yet.
        *self
            .key
            .inner
            .settings
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = read_settings::<A>(&info);
        self.update(info);
        self.action.button(&self.key, field);
        self.draw();
    }

    fn globals_changed(&mut self) {
        self.action.global_settings_changed(&self.key);
        self.draw();
    }

    fn redraw(&self) {
        self.draw();
    }

    fn discard(&mut self) {
        self.key.stop_timer();
        self.key.inner.alive.store(false, Ordering::Relaxed);
        self.key.inner.out.forget(&self.key.inner.context);
    }
}

pub(crate) fn run<R, W>(plugin: Plugin, input: R, output: W, real: bool) -> Result<()>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    let mut reader = Reader::new(input);
    let out = Arc::new(Output::new(Box::new(output)));
    // The handshake: hello, then ready.
    let hello = match reader.read::<HostMessage>()? {
        Some(Received {
            message: HostMessage::Hello(h),
            ..
        }) => h,
        Some(_) => return Err(Error::Protocol("Deckly did not start with hello".into())),
        None => {
            return Err(Error::Protocol(
                "standard input closed before hello; this program is a Deckly plugin, \
                 started by Deckly (run it with --describe to see its manifest)"
                    .into(),
            ));
        }
    };
    if hello.protocol < MIN_PROTOCOL || hello.protocol < plugin.manifest.protocol {
        return Err(Error::Protocol(format!(
            "this Deckly speaks protocol {}, the plugin needs {}",
            hello.protocol, plugin.manifest.protocol
        )));
    }
    out.send(
        &PluginMessage::Ready {
            protocol: PROTOCOL.min(hello.protocol),
            sdk: SDK_VERSION.to_owned(),
        },
        None,
    );
    out.send(&PluginMessage::GetGlobalSettings, None);
    let globals = Globals::new(out.clone());

    let (events, rx) = channel();
    let (timers, timer_rx) = channel();
    let (asks, ask_rx) = channel();
    spawn("deckly-sdk-forms", {
        let answerer = Answerer {
            makers: plugin.makers.clone(),
            plugin: plugin.on_choices.clone(),
            search: plugin.on_search.clone(),
            globals: globals.clone(),
            out: out.clone(),
        };
        move || answerer.run(ask_rx)
    })?;
    spawn("deckly-sdk-input", {
        let events = events.clone();
        move || read_input(reader, events, real)
    })?;
    spawn("deckly-sdk-timers", {
        let events = events.clone();
        move || run_timers(timer_rx, events)
    })?;
    // A handle may outlive the run loop; its wake then goes nowhere.
    let waker = Arc::new(Waker::new(move || {
        let _ = events.send(Event::Redraw);
    }));
    let store = Arc::new(Store::new(waker.clone()));
    let mut plugin = plugin;
    if let Some(start) = plugin.on_start.take() {
        start(&Running {
            store: store.clone(),
            globals: globals.clone(),
        });
    }
    let shared = Common {
        out,
        timers,
        timer_ids: Arc::new(AtomicU64::new(0)),
        globals,
        store,
        waker,
    };
    let handlers = Handlers {
        button: plugin.on_button.clone(),
        globals: plugin.on_globals.clone(),
        asks,
    };
    dispatch(&plugin.makers, &shared, &handlers, rx);
    Ok(())
}

/// A request for the options of a dynamic choice or a search.
struct Ask {
    request: u64,
    field: String,
    query: Option<String>,
    key: Option<KeyInfo>,
}

impl Ask {
    /// Whether `later` searches the same field again.
    fn replaced_by(&self, later: &Ask) -> bool {
        let context = |ask: &Ask| ask.key.as_ref().map(|key| key.context.clone());
        self.query.is_some()
            && later.query.is_some()
            && self.field == later.field
            && context(self) == context(later)
    }
}

/// Answers choice requests on a thread of its own, so a slow handler (a
/// network lookup) does not hold up key events.
struct Answerer {
    makers: Vec<Maker>,
    plugin: Option<ChoicesHandler>,
    search: Option<SearchHandler>,
    globals: Globals,
    out: Arc<Output>,
}

impl Answerer {
    fn run(self, rx: Receiver<Ask>) {
        let mut waiting = VecDeque::new();
        loop {
            let ask = match waiting.pop_front() {
                Some(ask) => ask,
                None => match rx.recv() {
                    Ok(ask) => ask,
                    Err(_) => return,
                },
            };
            waiting.extend(rx.try_iter());
            // While a slow search ran, the user typed on: only the last text
            // of a field matters.
            if waiting.iter().any(|later| ask.replaced_by(later)) {
                continue;
            }
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.list(&ask)))
                .unwrap_or_else(|_| Err("the plugin failed while listing the options".into()));
            self.out.send(&choices_answer(ask.request, result), None);
        }
    }

    fn list(&self, ask: &Ask) -> std::result::Result<Vec<Choice>, String> {
        match &ask.key {
            Some(key) => {
                let maker = self
                    .makers
                    .iter()
                    .find(|m| m.id == key.action)
                    .ok_or("the plugin has no such action")?;
                match &ask.query {
                    Some(query) => (maker.search)(&ask.field, query, &key.settings, &self.globals),
                    None => (maker.choices)(&ask.field, &key.settings, &self.globals),
                }
            }
            None => match (&ask.query, &self.search, &self.plugin) {
                (Some(query), Some(handler), _) => handler(&ask.field, query, &self.globals),
                (None, _, Some(handler)) => handler(&ask.field, &self.globals),
                _ => Err(format!("no options for {}", ask.field)),
            },
        }
    }
}

/// The `choices` message for a handler's result, cut to the limits.
pub(crate) fn choices_answer(
    request: u64,
    result: std::result::Result<Vec<Choice>, String>,
) -> PluginMessage {
    match result {
        Ok(options) => {
            if options.len() > MAX_CHOICES {
                eprintln!("deckly-sdk: only the first {MAX_CHOICES} options are sent");
            }
            PluginMessage::Choices {
                request,
                options: options
                    .into_iter()
                    .take(MAX_CHOICES)
                    .map(|c| Choice::new(&c.value, &c.label))
                    .collect(),
                error: None,
            }
        }
        Err(e) => PluginMessage::Choices {
            request,
            options: Vec::new(),
            error: Some(truncate(&e, MAX_ERROR_CHARS).to_owned()),
        },
    }
}

/// The plugin's own handlers, called by the dispatcher.
struct Handlers {
    button: Option<ButtonHandler>,
    globals: Option<GlobalsHandler>,
    asks: Sender<Ask>,
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) -> Result<()> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(f)
        .map(drop)
        .map_err(Error::Io)
}

fn read_input<R: Read>(mut reader: Reader<R>, events: Sender<Event>, real: bool) {
    loop {
        match reader.read::<HostMessage>() {
            Ok(Some(r)) => {
                if events.send(Event::Host(r.message)).is_err() {
                    return;
                }
            }
            Ok(None) => break,
            Err(e) => {
                eprintln!("deckly-sdk: reading from Deckly: {e}");
                break;
            }
        }
    }
    let _ = events.send(Event::End);
    if real {
        // A handler that never returns must not keep the plugin alive.
        std::thread::sleep(EXIT_GRACE);
        std::process::exit(0);
    }
}

fn run_timers(rx: Receiver<TimerCtl>, events: Sender<Event>) {
    // context -> (generation, next, period)
    let mut timers: HashMap<String, (u64, Instant, Duration)> = HashMap::new();
    loop {
        let next = timers.values().map(|t| t.1).min();
        let ctl = match next {
            Some(at) => match rx.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            },
            None => match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => return,
            },
        };
        match ctl {
            Some(TimerCtl::Set {
                context,
                generation,
                period,
            }) => {
                timers.insert(context, (generation, Instant::now() + period, period));
            }
            Some(TimerCtl::Cancel { context }) => {
                timers.remove(&context);
            }
            None => {
                let now = Instant::now();
                for (context, (generation, next, period)) in &mut timers {
                    if *next > now {
                        continue;
                    }
                    // A late tick is not repeated to catch up.
                    *next = (*next + *period).max(now);
                    let tick = Event::Tick {
                        context: context.clone(),
                        generation: *generation,
                    };
                    if events.send(tick).is_err() {
                        return;
                    }
                }
            }
        }
    }
}

fn dispatch(makers: &[Maker], shared: &Common, handlers: &Handlers, rx: Receiver<Event>) {
    let mut keys: HashMap<String, Box<dyn Slot>> = HashMap::new();
    let make = |info: &KeyInfo, shown: bool| {
        makers
            .iter()
            .find(|m| m.id == info.action)
            .map(|m| (m.make)(info.clone(), shared, shown))
    };
    let create = |info: &KeyInfo| make(info, true);
    while let Ok(event) = rx.recv() {
        match event {
            Event::Host(HostMessage::KeyAppear { key }) => {
                if let Some(mut old) = keys.remove(&key.context) {
                    old.disappear();
                }
                if let Some(mut slot) = create(&key) {
                    slot.appear();
                    keys.insert(key.context, slot);
                }
            }
            Event::Host(HostMessage::KeyDisappear { key }) => {
                if let Some(mut slot) = keys.remove(&key.context) {
                    slot.disappear();
                }
            }
            Event::Host(HostMessage::KeyDown { key }) => {
                // A key pressed before it appeared (a Multi Action step).
                if !keys.contains_key(&key.context)
                    && let Some(mut slot) = create(&key)
                {
                    slot.appear();
                    keys.insert(key.context.clone(), slot);
                }
                if let Some(slot) = keys.get_mut(&key.context) {
                    slot.down(key);
                }
            }
            Event::Host(HostMessage::KeyUp { key }) => {
                if let Some(slot) = keys.get_mut(&key.context) {
                    slot.up(key);
                }
            }
            Event::Host(HostMessage::Settings { key }) => {
                if let Some(slot) = keys.get_mut(&key.context) {
                    slot.settings(key);
                }
            }
            Event::Host(HostMessage::GlobalSettings { settings }) => {
                shared.globals.received(settings);
                if let Some(handler) = &handlers.globals {
                    handler(&shared.globals);
                }
                for slot in keys.values_mut() {
                    slot.globals_changed();
                }
            }
            Event::Host(HostMessage::GetChoices {
                request,
                field,
                query,
                key,
            }) => {
                let _ = handlers.asks.send(Ask {
                    request,
                    field,
                    query,
                    key,
                });
            }
            Event::Host(HostMessage::Button {
                field,
                key: Some(key),
            }) => {
                if let Some(slot) = keys.get_mut(&key.context) {
                    slot.button(key, &field);
                } else if let Some(mut slot) = make(&key, false) {
                    // A key in the editor only: made for the press, then dropped.
                    slot.button(key, &field);
                    slot.discard();
                }
            }
            Event::Host(HostMessage::Button { field, key: None }) => {
                if let Some(handler) = &handlers.button {
                    handler(&field, &shared.globals);
                }
            }
            Event::Host(_) => {}
            Event::Tick {
                context,
                generation,
            } => {
                if let Some(slot) = keys.get_mut(&context) {
                    slot.tick(generation);
                }
            }
            // Changes from another thread; handlers' own changes are drawn
            // below, so this one may find nothing to do.
            Event::Redraw => {}
            Event::End => break,
        }
        // A handler that changed a shared value has the keys drawn before
        // the next event, rather than after whatever is already queued.
        if shared.waker.take() {
            for slot in keys.values() {
                slot.redraw();
            }
        }
    }
    for (_, mut slot) in keys.drain() {
        slot.disappear();
    }
}
