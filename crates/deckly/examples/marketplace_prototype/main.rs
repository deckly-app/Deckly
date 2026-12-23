//! PROTOTYPE, throwaway. Which layout should the Marketplace window have?
//!
//! Three layouts over one simulated Marketplace (issue #18):
//! A "Storefront" (artwork and cards, detail pages), B "Split view" (dense
//! list next to its details), C "Key first" (a deck of keys you can press).
//!
//! `cargo run -p deckly --example marketplace_prototype -- --variant A`
//!
//! All data is made up. The prototype never installs, downloads, saves or
//! opens anything and does not talk to a device. It is not production code:
//! the chosen layout is written again in the app.

mod art;
mod dialogs;
mod fixtures;
#[allow(dead_code)]
#[path = "../../src/logo.rs"]
mod logo;
mod model;
mod prototype;
mod stub;
#[allow(dead_code)]
#[path = "../../src/theme.rs"]
mod theme;
mod variant_a;
mod variant_b;
mod variant_c;
mod widgets;

use art::Art;
use eframe::egui::{self, Key, Modifiers, Ui, ViewportBuilder, vec2};
use model::{Catalog, Category, Computer, Install, Model, Outcome};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Variant {
    A,
    B,
    C,
}

impl Variant {
    const ALL: [Self; 3] = [Self::A, Self::B, Self::C];

    fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_uppercase().as_str() {
            "A" => Some(Self::A),
            "B" => Some(Self::B),
            "C" => Some(Self::C),
            _ => None,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::A => "A   Storefront",
            Self::B => "B   Split view",
            Self::C => "C   Key first",
        }
    }

    fn step(self, by: usize) -> Self {
        let at = Self::ALL.iter().position(|v| *v == self).unwrap_or(0);
        Self::ALL
            .get((at + by) % Self::ALL.len())
            .copied()
            .unwrap_or(self)
    }

    pub fn next(self) -> Self {
        self.step(1)
    }

    pub fn previous(self) -> Self {
        self.step(Self::ALL.len() - 1)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Discover,
    Installed,
    Updates,
}

impl View {
    pub const ALL: [Self; 3] = [Self::Discover, Self::Installed, Self::Updates];

    pub fn name(self) -> &'static str {
        match self {
            Self::Discover => "Discover",
            Self::Installed => "Installed",
            Self::Updates => "Updates",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dialog {
    Consent(&'static str),
    Review(&'static str),
    UpdateAll,
    Uninstall(&'static str),
    Report(&'static str),
}

/// Preferences the window would read. In memory only.
pub struct Prefs {
    pub check_daily: bool,
    pub notify: bool,
    pub keep_previous: bool,
}

/// What the user looks at. Shared by all variants, so switching keeps it.
pub struct State {
    pub variant: Variant,
    pub view: View,
    pub query: String,
    pub category: Option<Category>,
    pub unavailable: bool,
    pub selected: Option<&'static str>,
    pub key: usize,
    pub presses: HashMap<(&'static str, usize), u32>,
    pub dialog: Option<Dialog>,
    /// C: the panel with everything about the selected plugin.
    pub drawer: bool,
    pub scenarios: bool,
    pub closed: bool,
    pub focus_search: bool,
    pub remove_data: bool,
    pub remove_secrets: bool,
    pub notice: Option<(String, f64)>,
    pub speed: f32,
    pub prefs: Prefs,
}

impl State {
    fn new(variant: Variant) -> Self {
        Self {
            variant,
            view: View::Discover,
            query: String::new(),
            category: None,
            unavailable: false,
            selected: None,
            key: 0,
            presses: HashMap::new(),
            dialog: None,
            drawer: false,
            scenarios: false,
            closed: false,
            focus_search: false,
            remove_data: false,
            remove_secrets: false,
            notice: None,
            speed: 1.0,
            prefs: Prefs {
                check_daily: true,
                notify: true,
                keep_previous: true,
            },
        }
    }

    pub fn presses(&self, id: &'static str, key: usize) -> u32 {
        self.presses.get(&(id, key)).copied().unwrap_or(0)
    }
}

/// What a click asks for. Applied after drawing.
pub enum Cmd {
    View(View),
    Open(&'static str),
    Back,
    PressKey(&'static str, usize),
    Install(&'static str),
    ConfirmInstall(&'static str),
    Update(&'static str),
    ConfirmUpdate(&'static str),
    UpdateAll,
    Cancel(&'static str),
    CancelAll,
    Retry(&'static str),
    RetryFailed,
    Dismiss,
    Enable(&'static str, bool),
    RollBack(&'static str),
    Uninstall(&'static str),
    Dialog(Dialog),
    CloseDialog,
    /// Pretends to open a web page.
    Link(String),
    Say(String),
    Catalog(Catalog),
    Computer(Computer),
    NextJob(Outcome),
    Reset,
}

pub struct Cx<'a> {
    pub model: &'a Model,
    pub state: &'a mut State,
    pub art: &'a mut Art,
    pub cmds: &'a mut Vec<Cmd>,
}

impl Cx<'_> {
    pub fn send(&mut self, cmd: Cmd) {
        self.cmds.push(cmd);
    }
}

struct App {
    model: Model,
    state: State,
    art: Art,
    /// Seconds a simulated catalog load still takes.
    loading: f32,
}

impl App {
    fn apply(&mut self, cmd: Cmd, now: f64) {
        let mut notice = None;
        let (model, state) = (&mut self.model, &mut self.state);
        match cmd {
            Cmd::View(view) => {
                state.view = view;
                state.selected = None;
                state.drawer = false;
                state.key = 0;
            }
            Cmd::Open(id) => {
                if state.selected != Some(id) {
                    state.key = 0;
                }
                state.selected = Some(id);
            }
            Cmd::Back => {
                state.selected = None;
                state.drawer = false;
            }
            Cmd::PressKey(id, key) => {
                state.selected = Some(id);
                state.key = key;
                *state.presses.entry((id, key)).or_default() += 1;
            }
            Cmd::Install(id) => match model.install(id, false) {
                Install::Started => {}
                Install::NeedsConsent => state.dialog = Some(Dialog::Consent(id)),
                Install::Refused(why) => notice = Some(why),
            },
            Cmd::ConfirmInstall(id) => {
                state.dialog = None;
                if let Install::Refused(why) = model.install(id, true) {
                    notice = Some(why);
                }
            }
            Cmd::Update(id) => {
                if model::plugin(id).is_some_and(|p| !p.review.is_empty()) {
                    state.dialog = Some(Dialog::Review(id));
                } else if !model.update(id, false) {
                    notice = model.catalog_block().map(Into::into);
                }
            }
            Cmd::ConfirmUpdate(id) => {
                state.dialog = None;
                if !model.update(id, true) {
                    notice = model.catalog_block().map(Into::into);
                }
            }
            Cmd::UpdateAll => {
                state.dialog = None;
                model.update_all();
            }
            Cmd::Cancel(id) => model.cancel(id),
            Cmd::CancelAll => model.cancel_all(),
            Cmd::Retry(id) => {
                notice = model.catalog_block().map(Into::into);
                model.retry(id);
            }
            Cmd::RetryFailed => {
                notice = model.catalog_block().map(Into::into);
                model.retry_failed();
            }
            Cmd::Dismiss => model.dismiss_finished(),
            Cmd::Enable(id, on) => model.set_enabled(id, on),
            Cmd::RollBack(id) => {
                if let Some(version) = model.roll_back(id) {
                    notice = Some(format!(
                        "{} is back on {version} with the settings it had before.",
                        model::name(id)
                    ));
                }
            }
            Cmd::Uninstall(id) => {
                state.dialog = None;
                model.uninstall(id);
                notice = Some(format!(
                    "{} was uninstalled. Its keys stay where they are.",
                    model::name(id)
                ));
            }
            Cmd::Dialog(dialog) => {
                state.remove_data = false;
                state.remove_secrets = false;
                state.dialog = Some(dialog);
            }
            Cmd::CloseDialog => state.dialog = None,
            Cmd::Link(url) => notice = Some(format!("Prototype: this would open {url}")),
            Cmd::Say(text) => notice = Some(text),
            Cmd::Catalog(catalog) => {
                self.loading = if catalog == Catalog::Loading {
                    4.0
                } else {
                    0.0
                };
                model.set_catalog(catalog);
            }
            Cmd::Computer(computer) => {
                model.computer = computer;
                model.note(format!("This computer: {}", computer.name()));
            }
            Cmd::NextJob(outcome) => model.next = outcome,
            Cmd::Reset => {
                let variant = state.variant;
                *model = Model::new();
                *state = State {
                    scenarios: true,
                    ..State::new(variant)
                };
            }
        }
        if let Some(text) = notice {
            model.note(text.clone());
            state.notice = Some((text, now + 5.0));
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let typing = ctx.text_edit_focused();
        ctx.input_mut(|i| {
            if !typing && i.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                self.state.variant = self.state.variant.previous();
            }
            if !typing && i.consume_key(Modifiers::NONE, Key::ArrowRight) {
                self.state.variant = self.state.variant.next();
            }
            if i.consume_key(Modifiers::COMMAND, Key::F)
                || (!typing && i.consume_key(Modifiers::NONE, Key::Slash))
            {
                self.state.focus_search = true;
            }
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let (dt, now) = ctx.input(|i| (i.stable_dt.min(0.1), i.time));
        self.shortcuts(&ctx);
        if self.model.active_jobs() > 0 && self.state.speed > 0.0 {
            self.model.tick(dt * self.state.speed);
            ctx.request_repaint();
        }
        if self.loading > 0.0 {
            self.loading -= dt;
            if self.loading <= 0.0 {
                self.model.set_catalog(Catalog::Fresh);
            }
            ctx.request_repaint();
        }
        if let Some((_, until)) = &self.state.notice {
            if *until <= now {
                self.state.notice = None;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(until - now));
            }
        }

        let mut cmds = Vec::new();
        let mut cx = Cx {
            model: &self.model,
            state: &mut self.state,
            art: &mut self.art,
            cmds: &mut cmds,
        };
        prototype::fixture_strip(ui);
        if cx.state.closed {
            stub::show(ui, &mut cx);
        } else {
            match cx.state.variant {
                Variant::A => variant_a::show(ui, &mut cx),
                Variant::B => variant_b::show(ui, &mut cx),
                Variant::C => variant_c::show(ui, &mut cx),
            }
            dialogs::show(&ctx, &mut cx);
        }
        prototype::notice(&ctx, &cx);
        prototype::switcher(&ctx, &mut cx);
        // Escape closes the innermost thing that is open.
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            let state = &mut cx.state;
            if state.dialog.is_some() {
                state.dialog = None;
            } else if state.drawer {
                state.drawer = false;
            } else if state.scenarios {
                state.scenarios = false;
            } else {
                state.selected = None;
            }
        }
        for cmd in cmds {
            self.apply(cmd, now);
            ctx.request_repaint();
        }
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut variant = Variant::A;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let value = match arg.split_once('=') {
            Some(("--variant", value)) => Some(value.to_owned()),
            None if arg == "--variant" => args.next().cloned(),
            _ => None,
        };
        match value.as_deref().and_then(Variant::parse) {
            Some(v) => variant = v,
            None => {
                eprintln!("usage: marketplace_prototype [--variant A|B|C]");
                std::process::exit(2);
            }
        }
    }
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("Deckly Marketplace (prototype)")
            .with_app_id("deckly-marketplace-prototype")
            .with_icon(logo::icon(256))
            .with_inner_size(vec2(1180.0, 800.0))
            .with_min_inner_size(vec2(940.0, 640.0)),
        ..Default::default()
    };
    eframe::run_native(
        "Deckly Marketplace (prototype)",
        options,
        Box::new(move |cc| {
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(App {
                model: Model::new(),
                state: State::new(variant),
                art: Art::default(),
                loading: 0.0,
            }))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants_parse_and_cycle_both_ways() {
        assert_eq!(Variant::parse("b"), Some(Variant::B));
        assert_eq!(Variant::parse("D"), None);
        for v in Variant::ALL {
            assert_eq!(v.next().previous(), v);
            assert_eq!(v.next().next().next(), v);
        }
    }

    #[test]
    fn switching_variants_keeps_the_state() {
        let mut app = App {
            model: Model::new(),
            state: State::new(Variant::A),
            art: Art::default(),
            loading: 0.0,
        };
        app.state.query = "dice".into();
        app.apply(Cmd::Open(fixtures::DICE), 0.0);
        app.apply(Cmd::Install(fixtures::DICE), 0.0);
        app.state.variant = app.state.variant.next();
        assert_eq!(app.state.query, "dice");
        assert_eq!(app.state.selected, Some(fixtures::DICE));
        assert_eq!(app.state.dialog, Some(Dialog::Consent(fixtures::DICE)));
        app.apply(Cmd::CloseDialog, 0.0);
        assert!(app.model.jobs.is_empty(), "canceling starts nothing");
    }
}
