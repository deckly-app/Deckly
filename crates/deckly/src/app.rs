//! The editor window.
//!
//! Layout follows the official app (docs/clean-room/2026-10-25-main-window.md):
//! the canvas with the device header, key grid and page strip on the left,
//! the property inspector under it, and the action list on the right. The editor works on a copy
//! of the current profile each frame and writes it back when it changed.

use crate::actions::{self, ACTIONS, Category, LongPress, WebsiteMode};
use crate::audio::{self, Owner, Sound};
use crate::background::Background;
use crate::clipboard::{self, KeyClipboard};
use crate::history::{Direction, History, Location, shortcut as history_shortcut};
use crate::link::Link;
use crate::os::tray::Command;
use crate::os::{Hotkey, MediaKey};
use crate::plugins::{self, KeyImage, Overlay};
use crate::prefs::{self, Preferences};
use crate::render::{Backdrop, Live, Renderer};
use crate::runtime::{self, Msg, NOTICE_TIME, Shared};
use crate::store;
use crate::theme::*;
use crate::timer;
use crate::update::{self, Method};
use crate::wallpaper::{Layers, WallpaperEditor};
use deckly_core::profile::{self, MAX_FOLDER_DEPTH, MAX_GROUP_ACTIONS};
use deckly_core::{
    ActionDelays, AutoExit, DeviceKind, KeyConfig, Page, Profile, Protection, TitleStyle,
};
use deckly_plugin_host::{Host, Status};
use eframe::egui::{
    self, Align2, Color32, ColorImage, CornerRadius, Rect, RichText, Sense, Stroke, TextureHandle,
    TextureOptions, Ui, Vec2, emath::GuiRounding as _, pos2, vec2,
};
use egui_phosphor::regular as icon;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

const SAVE_DELAY: Duration = Duration::from_millis(400);
/// The official window gives the canvas about 58% of the left column.
const DEFAULT_SPLIT: f32 = 0.58;
const MIN_CANVAS: f32 = 260.0;
/// Of an action that nothing here has, shown in the inspector.
const MAX_ID_CHARS: usize = 60;
const MIN_INSPECTOR: f32 = 150.0;
const MAX_LIST_WIDTH: f32 = 560.0;
/// The canvas keeps at least this width when the action list is widened.
const MIN_CANVAS_WIDTH: f32 = 554.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListTab {
    Keys,
    Plugins,
}

/// Where the header and key grid sit in the canvas, following the official
/// window's resize behavior (docs/clean-room/2026-10-25-main-window.md):
/// the header stays at the top and widens with the canvas up to a limit, the
/// grid and page strip are centred below it, and keys grow from 70 to 76 px
/// as the canvas gets taller.
struct CanvasGeometry {
    top: f32,
    /// Key size relative to the 70 px base size.
    scale: f32,
    key: f32,
    pitch: f32,
    grid: Rect,
    header_left: f32,
    header_right: f32,
}

impl CanvasGeometry {
    const HEADER_BOTTOM: f32 = 84.0;
    const PAGER_GAP: f32 = 44.0;
    const PAGER_HEIGHT: f32 = 20.0;

    fn new(canvas: Rect, columns: u8, rows: u8, ppp: f32) -> Self {
        let t = ((canvas.height() - 428.0) / 102.0).clamp(0.0, 1.0);
        let (mut key, mut pitch) = (KEY_SIZE + 6.0 * t, KEY_PITCH + 10.0 * t);
        let span = |n: u8, key: f32, pitch: f32| f32::from(n.saturating_sub(1)) * pitch + key;
        // Shrink only when the grid does not fit (a dragged splitter).
        let block = |key: f32, pitch: f32| {
            span(rows, key, pitch) + Self::PAGER_GAP + Self::PAGER_HEIGHT / 2.0
        };
        let room_h = canvas.height() - Self::HEADER_BOTTOM - 8.0;
        let room_w = canvas.width() - 48.0;
        let fit = (room_h / block(key, pitch))
            .min(room_w / span(columns, key, pitch))
            .clamp(0.3, 1.0);
        // Whole pixels, so that a key's picture is drawn pixel for pixel. Between
        // pixels it would be blurred.
        let ppp = ppp.max(0.1);
        key = (key * fit * ppp).floor() / ppp;
        pitch = (pitch * fit * ppp).floor() / ppp;
        let size = vec2(span(columns, key, pitch), span(rows, key, pitch));
        let region_top = canvas.top() + Self::HEADER_BOTTOM;
        let free = (canvas.bottom() - region_top - block(key, pitch)).max(0.0);
        let top = region_top + (free / 2.0 - 7.0).max(4.0);
        let corner = pos2(canvas.center().x - size.x / 2.0, top).round_to_pixels(ppp);
        let grid = Rect::from_min_size(corner, size);
        let margin = (canvas.width() * 0.055).max(47.0);
        let half = ((canvas.width() - 2.0 * margin).min(1192.0) / 2.0).max(size.x / 2.0);
        Self {
            top: canvas.top(),
            scale: key / KEY_SIZE,
            key,
            pitch,
            grid,
            header_left: canvas.center().x - half,
            header_right: canvas.center().x + half,
        }
    }
}

/// A move between a page and its folders, applied after the frame's panels.
#[derive(Clone, Debug, PartialEq)]
enum FolderNav {
    Open(String),
    Up,
    /// Keep this many folders open (0 goes back to the page).
    Keep(usize),
}

/// What the canvas shows: a page, or a folder opened from it.
struct View {
    page: usize,
    /// The pinned actions are on the canvas, or the folders were opened
    /// from them.
    pinned: bool,
    /// Open folders, outermost first.
    path: Vec<String>,
    live: Live,
}

impl View {
    fn location(&self, key: Option<u8>) -> Location {
        Location {
            page: self.page,
            pinned: self.pinned,
            path: self.path.clone(),
            key,
        }
    }

    /// The page, folder or pinned actions on the canvas.
    fn shown<'a>(&self, profile: &'a Profile) -> Option<&'a Page> {
        match self.path.last() {
            Some(id) => profile.folder(id),
            None if self.pinned => profile.pinned.as_ref(),
            None => profile.pages.get(self.page),
        }
    }

    /// The keys of what is on the canvas, its own ones without pinned keys.
    fn keys<'a>(&self, profile: &'a mut Profile) -> Option<&'a mut BTreeMap<u8, KeyConfig>> {
        match self.path.last() {
            Some(id) => profile.folder_mut(id).map(|f| &mut f.keys),
            // Emptied pinned actions are dropped before the profile is kept.
            None if self.pinned => Some(&mut profile.pinned.get_or_insert_with(Page::new).keys),
            None => profile.pages.get_mut(self.page).map(|p| &mut p.keys),
        }
    }

    /// The canvas shows the pinned actions themselves.
    fn on_pinned(&self) -> bool {
        self.pinned && self.path.is_empty()
    }

    /// The id of what is on the canvas.
    fn page_id(&self, profile: &Profile) -> String {
        self.shown(profile)
            .map(|p| p.id.clone())
            .unwrap_or_default()
    }

    /// The key at `index` as the canvas shows it, pinned keys included.
    fn key<'a>(&self, profile: &'a Profile, index: u8) -> Option<deckly_core::ShownKey<'a>> {
        profile.resolve(self.shown(profile)?, index)
    }

    /// The key at `index` to edit: the canvas's own key, else the key pinned
    /// there, which is the same on every page.
    fn key_mut<'a>(&self, profile: &'a mut Profile, index: u8) -> Option<&'a mut KeyConfig> {
        let pinned = self.key(profile, index).is_some_and(|k| k.pinned) && !self.on_pinned();
        if pinned {
            profile.pinned.as_mut()?.keys.get_mut(&index)
        } else {
            self.keys(profile)?.get_mut(&index)
        }
    }

    /// The id plugins know the key at `index` by: the page that keeps it.
    fn owner(&self, profile: &Profile, index: u8) -> String {
        self.key(profile, index)
            .map(|k| k.page.id.clone())
            .unwrap_or_else(|| self.page_id(profile))
    }
}

/// The Multi Action or Key Logic key open in the canvas, in place of the key
/// grid. The key itself is `App::selected_key`.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct GroupEdit {
    /// The side of a Multi Action Switch, the press of a Key Logic key.
    list: usize,
    /// The action selected in the list; `None` edits the key itself.
    member: Option<usize>,
}

#[derive(Clone, Debug)]
enum DragPayload {
    /// A built-in or plugin action, by UUID.
    Action(String),
    /// A key, by the id of the page or folder it is on and its place there.
    Key { page: String, index: u8 },
    /// An action in the open Multi Action, by position.
    Member(usize),
}

/// The side of the key image in the drag preview, in points.
const DRAG_ICON: f32 = 36.0;

/// What the drag preview under the pointer shows, taken when a drag starts.
enum DragLook {
    /// A key's icon, without its title or wallpaper.
    Key(TextureHandle),
    /// A Multi Action step: its plugin image, or its glyph.
    Member {
        image: Option<egui::TextureId>,
        glyph: &'static str,
    },
}

enum KeyCommand {
    Copy(u8),
    /// Copy the key, then take it off its page or folder.
    Cut(u8),
    Paste(u8, Box<KeyClipboard>),
}

/// Pin the key at a place of a page or folder, or unpin the key pinned there
/// onto a page or folder.
enum PinCommand {
    Pin(u8, String),
    Unpin(u8, String),
}

/// How long a drag rests on a page chip before that page opens.
const PAGE_SPRING: Duration = Duration::from_millis(500);

/// Moves the key at `from` on the page `from_page` to `to` on the page
/// `to_page`; a key already at `to` goes to where the moved key was. Only
/// pages, not folders or the pinned actions, trade keys this way.
fn swap_across_pages(
    profile: &mut Profile,
    from_page: &str,
    from: u8,
    to_page: &str,
    to: u8,
) -> bool {
    let (Some(a), Some(b)) = (
        profile.pages.iter().position(|p| p.id == from_page),
        profile.pages.iter().position(|p| p.id == to_page),
    ) else {
        return false;
    };
    if a == b || to >= profile.model().key_count() {
        return false;
    }
    let Some(key) = profile.pages.get_mut(a).and_then(|p| p.keys.remove(&from)) else {
        return false;
    };
    let Some(target) = profile.pages.get_mut(b) else {
        return false;
    };
    let displaced = target.keys.insert(to, key);
    if let (Some(back), Some(source)) = (displaced, profile.pages.get_mut(a)) {
        source.keys.insert(from, back);
    }
    true
}

/// Whether what is on the canvas has a key of its own at `index`.
fn keys_has(profile: &Profile, view: &View, index: u8) -> bool {
    view.shown(profile)
        .is_some_and(|p| p.keys.contains_key(&index))
}

struct PendingPaste {
    profile: String,
    page: String,
    index: u8,
    original: KeyConfig,
    clipboard: KeyClipboard,
}

struct FolderExitReset {
    profile: String,
    folder: String,
    dont_ask_again: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResetDecision {
    Pending,
    Cancel,
    Reset,
}

impl PendingPaste {
    fn matches(&self, profile: &Profile, page_id: &str) -> bool {
        self.profile == profile.id
            && self.page == page_id
            && clipboard::page(profile, page_id).and_then(|p| p.keys.get(&self.index))
                == Some(&self.original)
    }
}

pub struct App {
    state: Shared,
    runtime: Sender<Msg>,
    renderer: Renderer,
    textures: HashMap<(u64, u32), TextureHandle>,
    /// Pictures of running timers, which are soon out of date.
    timer_textures: HashMap<(u64, u32), TextureHandle>,
    /// One texture per animated key and size, redrawn as its frames change,
    /// with the hash of the frame it holds.
    animated: HashMap<(u64, u32), (u64, TextureHandle)>,
    selected_device: Option<String>,
    offline_profile: Option<String>,
    selected_key: Option<u8>,
    /// How the key or Multi Action step being dragged looks.
    drag_look: Option<DragLook>,
    /// The page chip a drag rests on, and since when: after a moment the
    /// page opens, so the drag can end on one of its keys.
    page_hover: Option<(usize, Instant)>,
    /// The profile whose pinned actions are on the canvas.
    pinned_view: Option<String>,
    /// Open while `selected_key` holds actions and is being edited.
    group: Option<GroupEdit>,
    /// The action of the open group key; the list shows what fits in it.
    group_holder: Option<String>,
    search: String,
    tab: ListTab,
    /// Open categories in the action list: a built-in one by name, a
    /// plugin's by the plugin's id, since two plugins can share a name.
    expanded: HashSet<String>,
    /// `None` when the plugin host could not start.
    host: Option<Host>,
    /// Textures of plugin images, by image id.
    images: HashMap<(u64, u32), TextureHandle>,
    /// Where this frame's inspector panel shows a plugin's settings page.
    plugin_page_area: Option<Rect>,
    /// The key whose settings page was last asked for, so it is asked once.
    plugin_page_requested: Option<(String, String)>,
    /// The placement last sent to the settings page (None: not yet sent).
    plugin_page_placed: Option<Option<[i32; 4]>>,
    /// The editor window was handed to the plugin host as the owner of
    /// settings pages.
    owner_set: bool,
    recording_hotkey: bool,
    /// The settings form of the selected key's Deckly plugin action.
    key_form: crate::forms::FormState,
    /// The state whose look is edited, and the key it is for. Without one it
    /// is the state the key is in.
    edited_state: Option<(String, usize)>,
    /// The plugin-wide settings window: plugin id, its global settings and
    /// the form's own state.
    plugin_settings: Option<PluginSettings>,
    /// The question before a plugin of the plugin list is removed.
    removal: Option<crate::marketplace::Removal>,
    app_picker: Option<crate::app_picker::Picker>,
    /// The monitors the Open action's inspector offers.
    open_monitors: crate::open_window::Monitors,
    image_editor: Option<crate::image_editor::Editor>,
    /// Finds FFmpeg for video import, and offers to set it up.
    video_setup: crate::video_setup::VideoSetup,
    marketplace: crate::marketplace::Marketplace,
    wallpaper_editor: Option<WallpaperEditor>,
    clipboard: Option<KeyClipboard>,
    pending_paste: Option<PendingPaste>,
    pending_folder_exit_reset: Option<FolderExitReset>,
    history: History,
    history_shortcut: Option<Direction>,
    dirty: HashSet<String>,
    last_edit: Instant,
    prefs: Preferences,
    rename: Option<(String, String)>,
    folder_nav: Option<FolderNav>,
    /// Share of the left column given to the canvas.
    split: f32,
    /// Width of the action list; dragging its left edge changes it.
    list_width: f32,
    background: Rc<Background>,
    /// The tray asked for Preferences; they open with the next pass.
    prefs_after_show: bool,
    /// A link to open in the next pass, for the same reason.
    link_after_show: Option<Link>,
    /// Closing the window keeps Deckly running. Off without a tray, and once
    /// the user chose to quit.
    close_to_tray: bool,
    /// Started in the tray: the first pass hides the window.
    hide_at_start: bool,
    /// Transparent until first shown (macOS; see [`crate::os::window`]).
    concealed: Option<crate::os::window::Concealed>,
}

impl App {
    /// `start_hidden`: Deckly started in the tray, and this window stays
    /// hidden until the user asks for it. Without a tray it shows anyway.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        background: Rc<Background>,
        start_hidden: bool,
    ) -> Self {
        apply(&cc.egui_ctx);
        follow_system(&cc.egui_ctx);
        let prefs = Preferences::new();
        prefs.offer_import(&cc.egui_ctx, &background.state);
        let close_to_tray = background.attach(cc);
        let hide_at_start = start_hidden && close_to_tray;
        let concealed = if hide_at_start {
            crate::os::window::conceal(cc)
        } else {
            None
        };
        Self {
            state: background.state.clone(),
            runtime: background.runtime.clone(),
            renderer: Renderer::new(),
            textures: HashMap::new(),
            timer_textures: HashMap::new(),
            animated: HashMap::new(),
            selected_device: None,
            offline_profile: None,
            selected_key: None,
            drag_look: None,
            page_hover: None,
            pinned_view: None,
            group: None,
            group_holder: None,
            search: String::new(),
            tab: ListTab::Keys,
            expanded: HashSet::from([
                Category::MultiAction.label().to_owned(),
                Category::System.label().to_owned(),
            ]),
            host: background.host.clone(),
            images: HashMap::new(),
            plugin_page_area: None,
            plugin_page_requested: None,
            plugin_page_placed: None,
            owner_set: false,
            recording_hotkey: false,
            key_form: Default::default(),
            edited_state: None,
            plugin_settings: None,
            removal: None,
            app_picker: None,
            open_monitors: Default::default(),
            image_editor: None,
            video_setup: Default::default(),
            marketplace: Default::default(),
            wallpaper_editor: None,
            clipboard: None,
            pending_paste: None,
            pending_folder_exit_reset: None,
            history: History::default(),
            history_shortcut: None,
            dirty: HashSet::new(),
            last_edit: Instant::now(),
            prefs,
            rename: None,
            folder_nav: None,
            split: DEFAULT_SPLIT,
            list_width: LIST_WIDTH,
            close_to_tray,
            hide_at_start,
            concealed,
            background,
            prefs_after_show: false,
            link_after_show: None,
        }
    }

    /// Handles closing the window and what the tray and later starts ask.
    fn tick(&mut self, ctx: &egui::Context) {
        // Before `ui` runs, so the first frame draws nothing.
        if std::mem::take(&mut self.hide_at_start) {
            self.hide(ctx);
        }
        if std::mem::take(&mut self.prefs_after_show) {
            self.prefs.open(ctx, self.selected_device.as_deref());
        }
        if let Some(link) = self.link_after_show.take() {
            self.open_link(ctx, link);
        }
        if self.close_to_tray && ctx.input(|i| i.viewport().close_requested()) {
            if self.background.reopens_window() {
                self.background.set_closing_to_tray(true);
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.hide(ctx);
            }
        }
        while let Some(command) = self.background.next_command() {
            match command {
                Command::Show => self.show(ctx),
                Command::Link(link) => {
                    self.show(ctx);
                    self.link_after_show = Some(link);
                    ctx.request_repaint();
                }
                Command::Preferences => {
                    self.show(ctx);
                    // A hidden window's pass cannot create windows: egui
                    // panics. By the next pass this window is shown.
                    self.prefs_after_show = true;
                    ctx.request_repaint();
                }
                Command::Profile { serial, id } => {
                    self.selected_key = None;
                    self.background.switch_profile(&serial, id);
                }
                Command::Refresh => {}
                Command::Quit => {
                    self.close_to_tray = false;
                    self.background.set_closing_to_tray(false);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        self.background.refresh_tray();
    }

    /// Puts the window in the tray. Devices and plugins run on their own
    /// threads and carry on; what floats over the window goes with it.
    fn hide(&mut self, ctx: &egui::Context) {
        self.save_pending(true);
        self.prefs.close();
        self.marketplace.close();
        self.prefs_after_show = false;
        self.link_after_show = None;
        if let Some(host) = &self.host {
            host.close_inspector();
        }
        self.plugin_page_requested = None;
        self.plugin_page_area = None;
        self.plugin_page_placed = None;
        self.background.hidden.store(true, Ordering::Relaxed);
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    fn show(&mut self, ctx: &egui::Context) {
        if let Some(concealed) = self.concealed.take() {
            concealed.reveal();
        }
        self.background.hidden.store(false, Ordering::Relaxed);
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    /// Shows what a link names. Nothing is installed by that.
    fn open_link(&mut self, ctx: &egui::Context, link: Link) {
        // An open Marketplace may cover a message in this window.
        if link == Link::Bad && !self.marketplace.is_open() {
            runtime::lock(&self.state).notify(crate::link::BAD_LINK);
            return;
        }
        // winit cannot bring another window to the front on Wayland; only a
        // new one comes there by itself.
        let new_window = self.background.raiser().is_wayland();
        let manager = &self.background.plugin_manager;
        self.marketplace.open_link(ctx, manager, link, new_window);
    }

    /// Picks the device and profile the editor shows this frame. Returns the
    /// selected device's handle (if connected) and the profile id.
    fn resolve(&mut self) -> (Option<deckly_device::ConnectedDevice>, String) {
        let mut s = runtime::lock(&self.state);
        let device = self
            .selected_device
            .as_ref()
            .and_then(|serial| s.devices.iter().find(|d| &d.serial == serial))
            .or_else(|| s.devices.first())
            .cloned();
        self.selected_device = device.as_ref().map(|d| d.serial.clone());
        let profile = match &device {
            Some(d) => s.assigned(&d.serial).map(|p| p.id.clone()),
            None => self
                .offline_profile
                .as_ref()
                .filter(|id| s.profile(id).is_some())
                .cloned()
                .or_else(|| s.profiles.first().map(|p| p.id.clone())),
        };
        let id = profile.unwrap_or_else(|| {
            s.ensure_profile(device.as_ref().map_or(DeviceKind::Mk2, |d| d.model.kind))
        });
        if device.is_none() {
            self.offline_profile = Some(id.clone());
        }
        (device, id)
    }

    fn mark_dirty(&mut self, profile_id: &str) {
        self.dirty.insert(profile_id.to_owned());
        self.last_edit = Instant::now();
        let _ = self.runtime.send(Msg::Refresh);
    }

    fn save_pending(&mut self, force: bool) {
        if self.dirty.is_empty() || (!force && self.last_edit.elapsed() < SAVE_DELAY) {
            return;
        }
        let mut s = runtime::lock(&self.state);
        for id in self.dirty.drain() {
            let result = s.profile(&id).map(store::save_profile);
            if let Some(Err(e)) = result {
                s.notify(format!("Cannot save profile: {e}"));
            }
        }
    }

    fn texture(
        &mut self,
        ctx: &egui::Context,
        key: Option<&KeyConfig>,
        px: u32,
        live: Live,
        overlay: Option<&Overlay>,
        backdrop: Option<Backdrop<'_>>,
    ) -> egui::TextureId {
        let px = px.clamp(32, 288);
        let now = std::time::Instant::now();
        let state = overlay.map_or(0, |o| o.state);
        let key = key.map(|key| key.in_state(state));
        let key = key.as_deref();
        let (live, next) = self.renderer.animate(key, live, now);
        let hash = self.renderer.key_hash_on(key, live, overlay, backdrop);
        if let Some(next) = next {
            ctx.request_repaint_after(next.saturating_duration_since(now));
            let slot = self
                .renderer
                .key_hash_on(key, Live { frame: 0, ..live }, overlay, backdrop);
            if let Some((shown, tex)) = self.animated.get_mut(&(slot, px)) {
                if *shown != hash {
                    let img = self.renderer.render_on(key, px, live, overlay, backdrop);
                    let size = [px as usize, px as usize];
                    let color = ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                    tex.set(color, TextureOptions::LINEAR);
                    *shown = hash;
                }
                return tex.id();
            }
            if self.animated.len() > 64 {
                self.animated.clear();
            }
            let img = self.renderer.render_on(key, px, live, overlay, backdrop);
            let color =
                ColorImage::from_rgba_unmultiplied([px as usize, px as usize], img.as_raw());
            let tex = ctx.load_texture(
                format!("key-{slot:x}-{px}-animated"),
                color,
                TextureOptions::LINEAR,
            );
            let id = tex.id();
            self.animated.insert((slot, px), (hash, tex));
            return id;
        }
        let (textures, most) = if live.timer.is_some() {
            (&mut self.timer_textures, 64)
        } else {
            (&mut self.textures, 512)
        };
        if let Some(t) = textures.get(&(hash, px)) {
            return t.id();
        }
        if textures.len() > most {
            textures.clear();
        }
        let img = self.renderer.render_on(key, px, live, overlay, backdrop);
        let color = ColorImage::from_rgba_unmultiplied([px as usize, px as usize], img.as_raw());
        let tex = ctx.load_texture(format!("key-{hash:x}-{px}"), color, TextureOptions::LINEAR);
        let id = tex.id();
        textures.insert((hash, px), tex);
        id
    }

    /// Draws what is being dragged under the pointer: a key's own image, or
    /// the icon of an action or Multi Action step.
    fn drag_preview(&mut self, ctx: &egui::Context) {
        let Some(payload) = egui::DragAndDrop::payload::<DragPayload>(ctx) else {
            self.drag_look = None;
            return;
        };
        let Some(pos) = ctx.pointer_interact_pos() else {
            return;
        };
        let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("drag-preview"));
        let p = ctx.layer_painter(layer);
        let look = match (&*payload, &self.drag_look) {
            (DragPayload::Key { .. }, Some(DragLook::Key(image))) => {
                let r = Rect::from_center_size(pos + vec2(20.0, 20.0), Vec2::splat(40.0));
                p.rect_filled(r, CornerRadius::same(8), KEY_BORDER);
                p.add(
                    egui::epaint::RectShape::filled(
                        r.shrink(2.0),
                        CornerRadius::same(6),
                        Color32::WHITE,
                    )
                    .with_texture(
                        image.id(),
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    ),
                );
                return;
            }
            (DragPayload::Member(_), Some(DragLook::Member { image, glyph })) => (*image, *glyph),
            (DragPayload::Action(uuid), _) => match actions::find(uuid) {
                Some(a) => (None, a.icon),
                None => {
                    let image = runtime::lock(&self.state)
                        .catalog
                        .action(uuid)
                        .and_then(|(_, a)| a.icon.clone());
                    let image = image.map(|img| self.image_texture(ctx, &img, 22.0));
                    (image, icon::PUZZLE_PIECE)
                }
            },
            (DragPayload::Key { .. } | DragPayload::Member(_), _) => (None, icon::SQUARE),
        };
        let r = Rect::from_center_size(pos + vec2(20.0, 20.0), Vec2::splat(40.0));
        p.rect_filled(r, CornerRadius::same(8), KEY_BORDER);
        p.rect_filled(r.shrink(2.0), CornerRadius::same(6), Color32::BLACK);
        match look {
            (Some(image), _) => draw_list_icon(&p, r.shrink(9.0), Some(image), TEXT),
            (None, glyph) => {
                p.text(r.center(), Align2::CENTER_CENTER, glyph, font(20.0), TEXT);
            }
        }
    }

    /// A texture for a plugin image (action and category icons), drawn `size`
    /// points wide. Each size gets its own: the graphics card would skip
    /// pixels of a large one drawn small.
    fn image_texture(
        &mut self,
        ctx: &egui::Context,
        image: &KeyImage,
        size: f32,
    ) -> egui::TextureId {
        let px = (size * ctx.pixels_per_point()).round().max(1.0) as u32;
        if self.images.len() > 512 {
            self.images.clear();
        }
        self.images
            .entry((image.id, px))
            .or_insert_with(|| {
                ctx.load_texture(
                    format!("plugin-{:x}-{px}", image.id),
                    crate::prefs::shrink_to(image.img.clone(), px),
                    TextureOptions::LINEAR,
                )
            })
            .id()
    }

    // ----- device header -------------------------------------------------

    /// Device name and profile name above the key grid, each opening a menu,
    /// and the preferences button at the right end.
    fn device_header(
        &mut self,
        ui: &mut Ui,
        geo: &CanvasGeometry,
        device: Option<&deckly_device::ConnectedDevice>,
        profile: &Profile,
    ) {
        let painter = ui.painter().clone();
        let left = geo.header_left;
        let title_y = geo.top + 47.0;
        let profile_y = geo.top + 72.0;

        // Device name.
        let name = match device {
            Some(d) => runtime::lock(&self.state).device_name(d),
            None => profile.model().name.to_owned(),
        };
        let title = format!("{name} {}", icon::CARET_DOWN);
        let galley = painter.layout_no_wrap(title, bold(17.0), TEXT);
        let rect = Rect::from_min_size(pos2(left, title_y - galley.size().y / 2.0), galley.size());
        painter.galley(rect.min, galley, TEXT);
        let resp = ui.interact(rect, ui.id().with("device-menu"), Sense::click());
        if device.is_none() {
            painter.text(
                pos2(rect.right() + 10.0, title_y),
                Align2::LEFT_CENTER,
                format!("{}  not connected", icon::PLUGS),
                font(12.0),
                TEXT_FAINT,
            );
        }
        let devices: Vec<(deckly_device::ConnectedDevice, String)> = {
            let s = runtime::lock(&self.state);
            s.devices
                .iter()
                .map(|d| (d.clone(), s.device_name(d)))
                .collect()
        };
        egui::Popup::menu(&resp).show(|ui| {
            if devices.is_empty() {
                ui.label(RichText::new("No device connected").color(TEXT_DIM));
            }
            for (other, other_name) in &devices {
                let current = device.is_some_and(|d| d.serial == other.serial);
                let text = format!("{other_name}  ({})", other.serial);
                if ui.selectable_label(current, text).clicked() {
                    self.selected_device = Some(other.serial.clone());
                    self.selected_key = None;
                }
            }
            if let Some(d) = device {
                ui.separator();
                ui.label(
                    RichText::new(format!(
                        "Firmware {}",
                        d.firmware.as_deref().unwrap_or("unknown")
                    ))
                    .color(TEXT_DIM),
                );
            }
        });

        // Profile name.
        let text = format!("{} {}", profile.name, icon::CARET_DOWN);
        let galley = painter.layout_no_wrap(text, font(13.0), TEXT);
        let rect =
            Rect::from_min_size(pos2(left, profile_y - galley.size().y / 2.0), galley.size());
        painter.galley(rect.min, galley, TEXT);
        let resp = ui.interact(rect, ui.id().with("profile-menu"), Sense::click());
        self.profile_menu(&resp, device, profile);

        // Preferences.
        let gear =
            Rect::from_center_size(pos2(geo.header_right - 13.0, title_y), Vec2::splat(26.0));
        let resp = ui
            .interact(gear, ui.id().with("preferences"), Sense::click())
            .on_hover_text("Preferences");
        if resp.hovered() {
            painter.circle_filled(gear.center(), 13.0, PAGER);
        }
        painter.text(
            gear.center(),
            Align2::CENTER_CENTER,
            icon::GEAR,
            font(19.0),
            TEXT,
        );
        if resp.clicked() {
            self.prefs.open(ui.ctx(), device.map(|d| d.serial.as_str()));
        }
    }

    fn profile_menu(
        &mut self,
        button: &egui::Response,
        device: Option<&deckly_device::ConnectedDevice>,
        profile: &Profile,
    ) {
        let choices: Vec<(String, String)> = runtime::lock(&self.state)
            .profiles
            .iter()
            .filter(|p| p.device == profile.device)
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        let mut pick: Option<String> = None;
        egui::Popup::menu(button).width(220.0).show(|ui| {
            for (id, name) in &choices {
                if ui.selectable_label(*id == profile.id, name).clicked() {
                    pick = Some(id.clone());
                }
            }
            ui.separator();
            if ui.button(format!("{}  New Profile", icon::PLUS)).clicked() {
                let id = runtime::lock(&self.state).add_profile("New Profile", profile.device);
                pick = Some(id.clone());
                self.rename = Some((id, "New Profile".to_owned()));
            }
            if ui
                .button(format!("{}  Rename", icon::PENCIL_SIMPLE))
                .clicked()
            {
                self.rename = Some((profile.id.clone(), profile.name.clone()));
            }
            if ui
                .add_enabled(
                    choices.len() > 1,
                    egui::Button::new(format!("{}  Delete", icon::TRASH)),
                )
                .clicked()
            {
                runtime::lock(&self.state).delete_profile(&profile.id);
                pick = choices
                    .iter()
                    .find(|(id, _)| *id != profile.id)
                    .map(|(id, _)| id.clone());
            }
        });
        if let Some(id) = pick {
            self.switch_profile(device, id);
        }
    }

    fn switch_profile(&mut self, device: Option<&deckly_device::ConnectedDevice>, id: String) {
        self.selected_key = None;
        match device {
            Some(d) => {
                let mut s = runtime::lock(&self.state);
                s.assign(&d.serial, id);
                drop(s);
                let _ = self.runtime.send(Msg::Refresh);
            }
            None => self.offline_profile = Some(id),
        }
    }

    // ----- action list ---------------------------------------------------

    fn action_list(&mut self, ui: &mut Ui) {
        let full = ui.max_rect();
        ui.painter().rect_filled(full, CornerRadius::ZERO, LIST);
        let header = Rect::from_min_size(full.min, vec2(full.width(), 80.0));
        ui.painter()
            .rect_filled(header, CornerRadius::ZERO, LIST_HEADER);

        // Search field.
        let search = Rect::from_min_size(
            pos2(header.left() + 17.0, header.top() + 12.0),
            vec2(header.width() - 34.0, 25.0),
        );
        ui.painter()
            .rect_filled(search, CornerRadius::same(4), SEARCH);
        ui.painter().text(
            pos2(search.left() + 14.0, search.center().y),
            Align2::CENTER_CENTER,
            icon::MAGNIFYING_GLASS,
            font(13.0),
            TEXT_FAINT,
        );
        let edit = Rect::from_min_max(
            pos2(search.left() + 26.0, search.top() + 4.0),
            pos2(search.right() - 6.0, search.bottom() - 2.0),
        );
        ui.put(
            edit,
            egui::TextEdit::singleline(&mut self.search)
                .hint_text(RichText::new("Search").color(TEXT_FAINT))
                .frame(egui::Frame::NONE)
                .font(font(13.0)),
        );

        // Keys / Plugins tabs.
        let tabs = Rect::from_min_size(
            pos2(header.left() + 17.0, header.top() + 49.0),
            vec2(header.width() - 34.0, 24.0),
        );
        let half = tabs.width() / 2.0;
        for (i, (tab, label)) in [
            (ListTab::Keys, format!("{}  Keys", icon::HAND_TAP)),
            (ListTab::Plugins, format!("{}  Plugins", icon::PUZZLE_PIECE)),
        ]
        .into_iter()
        .enumerate()
        {
            let r = Rect::from_min_size(
                pos2(tabs.left() + half * i as f32, tabs.top()),
                vec2(half, tabs.height()),
            );
            let resp = ui.interact(r, ui.id().with(("tab", i)), Sense::click());
            let selected = self.tab == tab;
            if selected {
                ui.painter()
                    .rect_filled(r, CornerRadius::same(12), TAB_SELECTED);
            }
            let color = if selected || resp.hovered() {
                TEXT
            } else {
                TEXT_DIM
            };
            ui.painter()
                .text(r.center(), Align2::CENTER_CENTER, label, font(13.0), color);
            if resp.clicked() {
                self.tab = tab;
            }
        }

        let body = Rect::from_min_max(pos2(full.left(), header.bottom() + 2.0), full.max);
        ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| match self.tab {
            ListTab::Keys => self.key_actions(ui),
            ListTab::Plugins => self.plugin_list(ui),
        });
    }

    /// Installed plugins with their status, and buttons to add more.
    fn plugin_list(&mut self, ui: &mut Ui) {
        let Some(host) = self.host.clone() else {
            hint(ui, "Plugins could not be started.");
            return;
        };
        let catalog: Vec<Arc<plugins::CatalogPlugin>> =
            runtime::lock(&self.state).catalog.plugins.clone();
        let query = self.search.trim().to_lowercase();
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(17.0);
            let manager = &self.background.plugin_manager;
            let label = match manager.updates().count(&host) {
                _ if manager.all().is_some_and(|all| all.runs()) => {
                    "Marketplace… (updating)".into()
                }
                0 => "Marketplace…".to_owned(),
                1 => "Marketplace… (1 update)".to_owned(),
                n => format!("Marketplace… ({n} updates)"),
            };
            let label = format!("{}  {label}", icon::STOREFRONT);
            let button = ui
                .button(label)
                .on_hover_text("Find, install and manage plugins in a window of its own");
            button.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Marketplace")
            });
            if button.clicked() {
                self.marketplace.open(ui.ctx(), manager);
            }
        });
        ui.horizontal(|ui| {
            ui.add_space(17.0);
            if ui
                .button(format!("{}  Add File…", icon::DOWNLOAD_SIMPLE))
                .on_hover_text(if self.background.raiser().is_wayland() {
                    // winit does not take dropped files there.
                    "Add a plugin file: .decklyPlugin, .streamDeckPlugin or .zip"
                } else {
                    "Add a plugin file: .decklyPlugin, .streamDeckPlugin or .zip \
                     (or drop one on the window)"
                })
                .clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Plugin", &["decklyPlugin", "streamDeckPlugin", "zip"])
                    .pick_file()
            {
                self.install(vec![path]);
            }
            if ui
                .button(format!("{}  Add Folder…", icon::FOLDER_PLUS))
                .on_hover_text(
                    "Install a Deckly plugin folder, a <plugin id>.sdPlugin folder, \
                     or a folder holding one",
                )
                .clicked()
                && let Some(path) = rfd::FileDialog::new().pick_folder()
            {
                self.install(vec![path]);
            }
            if ui
                .button(icon::FOLDER_OPEN)
                .on_hover_text("Open the plugins folder")
                .clicked()
            {
                open_path(&self.state, &host.plugins_dir().to_string_lossy());
            }
        });
        ui.add_space(8.0);
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                if catalog.is_empty() {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(icon::PUZZLE_PIECE)
                                .size(28.0)
                                .color(TEXT_FAINT),
                        );
                        ui.label(RichText::new("No plugins installed.").color(TEXT_DIM));
                    });
                }
                for p in catalog {
                    if !query.is_empty() && !p.name.to_lowercase().contains(&query) {
                        continue;
                    }
                    self.plugin_row(ui, &host, &p);
                }
            });
    }

    fn plugin_row(&mut self, ui: &mut Ui, host: &Host, p: &plugins::CatalogPlugin) {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::click());
        if resp.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::ZERO, LIST_HOVER);
        }
        let icon_rect =
            Rect::from_center_size(pos2(rect.left() + 38.0, rect.center().y), Vec2::splat(32.0));
        match &p.icon {
            Some(img) => {
                let tex = self.image_texture(ui.ctx(), img, 32.0);
                ui.painter().image(
                    tex,
                    icon_rect.round_to_pixels(ui.ctx().pixels_per_point()),
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            None => {
                ui.painter().text(
                    icon_rect.center(),
                    Align2::CENTER_CENTER,
                    icon::PUZZLE_PIECE,
                    font(24.0),
                    ITEM_ICON,
                );
            }
        }
        let x = rect.left() + 66.0;
        let name = if p.version.is_empty() {
            p.name.clone()
        } else {
            format!("{}  {}", p.name, p.version)
        };
        ui.painter().text(
            pos2(x, rect.top() + 16.0),
            Align2::LEFT_CENTER,
            name,
            bold(13.0),
            TEXT,
        );
        let stopped = matches!(p.status, Status::Failed(_) | Status::Blocked(_));
        let official_only = p.official_only && !stopped;
        let (mut status, color) = if official_only {
            (OFFICIAL_ONLY.to_owned(), WARNING)
        } else {
            status_text(&p.status)
        };
        // Why it gets no settings, once it is known where it came from.
        let origin = host.origin(&p.id);
        let owner = crate::secrets::Owner::new(&p.id, origin.as_ref());
        let withheld = origin
            .is_some()
            .then(|| crate::secrets::withheld(owner))
            .flatten();
        let color = if withheld.is_some() { WARNING } else { color };
        // Alone, since the row has no room for "Running" as well.
        if withheld.is_some() && p.status == Status::Running {
            status = "Needs permission".to_owned();
        }
        let may_allow = withheld.is_some() && crate::secrets::other_copy(owner).is_some();
        // The Allow button takes the room of the longer text.
        if p.dev_source.is_some() && !may_allow {
            status = format!("Development · {status}");
        }
        ui.painter().text(
            pos2(x, rect.top() + 35.0),
            Align2::LEFT_CENTER,
            status,
            font(11.0),
            color,
        );
        let mut hover = match &p.status {
            _ if official_only => OFFICIAL_ONLY_WHY.to_owned(),
            Status::Failed(why) | Status::Restarting(why) => why.clone(),
            Status::Blocked(why) => format!(
                "Version {} was revoked: {why}. Deckly does not start it. Its keys and settings \
                 stay. What you can do is in the Marketplace window, under Installed.",
                p.version
            ),
            _ if p.author.is_empty() => p.id.clone(),
            _ => format!("{}\nby {}", p.id, p.author),
        };
        if let Some(source) = &p.dev_source {
            hover.push_str(&format!(
                "\n\nDevelopment plugin, linked from\n{}\nIt restarts from a fresh copy \
                 after each build of deckly-cli dev.",
                source.display()
            ));
        }
        if let Some(why) = &withheld {
            hover.push_str(&format!(
                "\n\n{why} To allow it, right-click and choose \"{}\".",
                crate::secrets::ALLOW
            ));
        }
        let resp = resp.on_hover_text(hover);
        let log = host.logs_dir().join(format!("{}.log", p.id));
        let mut settings = false;
        if p.form.is_some() {
            let button = Rect::from_center_size(
                pos2(rect.right() - 26.0, rect.center().y),
                Vec2::splat(26.0),
            );
            settings = ui
                .put(button, egui::Button::new(icon::GEAR_SIX).frame(false))
                .on_hover_text("Settings")
                .clicked();
        }
        if may_allow {
            let right = rect.right() - if p.form.is_some() { 48.0 } else { 14.0 };
            let button = Rect::from_min_max(
                pos2(right - 62.0, rect.center().y - 12.0),
                pos2(right, rect.center().y + 12.0),
            );
            let allow = ui
                .put(
                    button,
                    crate::forms::allow_button().wrap_mode(egui::TextWrapMode::Extend),
                )
                .on_hover_text(crate::secrets::ALLOW_WHY);
            if allow.clicked() {
                crate::forms::allow(owner, Some(host), &self.state);
            }
        }
        resp.context_menu(|ui| {
            if p.form.is_some()
                && ui
                    .button(format!("{}  Settings…", icon::GEAR_SIX))
                    .clicked()
            {
                settings = true;
                ui.close();
            }
            if ui
                .button(format!("{}  Restart", icon::ARROW_CLOCKWISE))
                .clicked()
            {
                host.restart(&p.id);
                ui.close();
            }
            let off = p.status == Status::Disabled;
            let blocked = matches!(p.status, Status::Blocked(_));
            let (glyph, label) = if off {
                (icon::PLAY, "Turn On")
            } else {
                (icon::POWER, "Turn Off")
            };
            if p.dev_source.is_none()
                && !blocked
                && ui
                    .button(format!("{glyph}  {label}"))
                    .on_hover_text("A plugin that is turned off does not run. Its keys stay.")
                    .clicked()
            {
                let host = host.clone();
                let state = self.state.clone();
                let (id, name) = (p.id.clone(), p.name.clone());
                std::thread::spawn(move || {
                    if let Err(e) = host.set_enabled(&id, off) {
                        runtime::lock(&state).notify(format!("{name} was not changed: {e}"));
                    }
                });
                ui.close();
            }
            if withheld.is_some()
                && ui
                    .button(format!("{}  {}", icon::KEY, crate::secrets::ALLOW))
                    .on_hover_text(crate::secrets::ALLOW_WHY)
                    .clicked()
            {
                crate::forms::allow(owner, Some(host), &self.state);
                ui.close();
            }
            if !blocked
                && host.copy_changed(&p.id)
                && ui
                    .button(format!("{}  Keep Changed Copy", icon::SEAL_CHECK))
                    .on_hover_text(
                        "Run its files as they are now. It gets no settings and no secrets \
                         until you allow that too, and then only the settings of its keys: \
                         the secrets saved so far stay with the copy they were saved for.",
                    )
                    .clicked()
            {
                // Its files are read in full.
                let host = host.clone();
                let state = self.state.clone();
                let (id, name) = (p.id.clone(), p.name.clone());
                std::thread::spawn(move || {
                    let text = match host.keep_copy(&id) {
                        Ok(()) => format!(
                            "{name} was kept. It has no settings until you choose \"{}\" in \
                             its menu",
                            crate::secrets::ALLOW
                        ),
                        Err(e) => format!("{name} was not kept: {e}"),
                    };
                    runtime::lock(&state).notify(text);
                });
                ui.close();
            }
            if ui
                .button(format!("{}  Open Log", icon::FILE_TEXT))
                .clicked()
            {
                if log.is_file() {
                    open_path(&self.state, &log.to_string_lossy());
                } else {
                    let text = format!("{} has not written a log yet", p.name);
                    runtime::lock(&self.state).notify(text);
                }
                ui.close();
            }
            if ui
                .button(format!("{}  Open Folder", icon::FOLDER_OPEN))
                .clicked()
            {
                // A development plugin's own folder, not the copy it runs.
                let dir = p.dev_source.as_ref().unwrap_or(&p.dir);
                open_path(&self.state, &dir.to_string_lossy());
                ui.close();
            }
            ui.separator();
            if p.dev_source.is_some() {
                if ui
                    .button(format!("{}  Unlink", icon::LINK_BREAK))
                    .on_hover_text("Stop running the plugin from its project folder")
                    .clicked()
                {
                    let host = host.clone();
                    let state = self.state.clone();
                    let (id, name) = (p.id.clone(), p.name.clone());
                    std::thread::spawn(move || {
                        let text = match host.unlink(&id) {
                            Ok(()) => format!("{name} was unlinked"),
                            Err(e) => format!("Cannot unlink {name}: {e}"),
                        };
                        runtime::lock(&state).notify(text);
                    });
                    ui.close();
                }
            } else if ui.button(format!("{}  Uninstall…", icon::TRASH)).clicked() {
                let manager = &self.background.plugin_manager;
                self.removal = crate::marketplace::Removal::ask(ui.ctx(), manager, &p.id);
                ui.close();
            }
        });
        if settings {
            self.open_plugin_settings(&p.id);
        }
    }

    /// Opens a Deckly plugin's settings window with its stored settings.
    fn open_plugin_settings(&mut self, plugin: &str) {
        let origin = self.host.as_ref().and_then(|h| h.origin(plugin));
        let owner = crate::secrets::Owner::new(plugin, origin.as_ref());
        self.plugin_settings = Some(PluginSettings {
            plugin: plugin.to_owned(),
            version: runtime::lock(&self.state).globals_version,
            settings: plugins::load_global(owner),
            withheld: crate::secrets::withheld(owner).is_some(),
            origin,
            form: crate::forms::FormState::default(),
        });
    }

    /// Installs plugin archives or folders off the UI thread.
    fn install(&mut self, paths: Vec<PathBuf>) {
        let Some(host) = self.host.clone() else {
            return;
        };
        let state = self.state.clone();
        std::thread::spawn(move || {
            for path in paths {
                let text = match host.install(&path) {
                    Ok(id) => {
                        let found = host.plugins().into_iter().find(|p| p.id == id);
                        let official_only = found.as_ref().is_some_and(|p| {
                            deckly_plugin_host::manifest::needs_official_app(&p.dir)
                        });
                        let name = found
                            .and_then(|p| p.manifest.map(|m| m.name.clone()))
                            .unwrap_or(id);
                        if official_only {
                            format!("{name} was installed, but it works only in the official app")
                        } else {
                            format!("{name} was installed")
                        }
                    }
                    Err(e) => {
                        let file = path.file_name().map_or_else(
                            || path.display().to_string(),
                            |n| n.to_string_lossy().into_owned(),
                        );
                        format!("Cannot install {file}: {e}")
                    }
                };
                runtime::lock(&state).notify(text);
            }
        });
        self.tab = ListTab::Plugins;
    }

    fn key_actions(&mut self, ui: &mut Ui) {
        let query = self.search.trim().to_lowercase();
        let holder = self.group_holder.clone();
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                for category in Category::ALL {
                    let items: Vec<&'static actions::ActionDef> = ACTIONS
                        .iter()
                        .filter(|a| a.category == category)
                        .filter(|a| actions::listed(a.uuid, holder.as_deref()))
                        .filter(|a| query.is_empty() || a.name.to_lowercase().contains(&query))
                        .collect();
                    if items.is_empty() {
                        continue;
                    }
                    let open = self.category_row(
                        ui,
                        category.label(),
                        category.label(),
                        &query,
                        |p, r| {
                            p.text(
                                r.center(),
                                Align2::CENTER_CENTER,
                                category.icon(),
                                font(22.0),
                                TEXT,
                            );
                        },
                    );
                    if open {
                        for action in items {
                            let glyph = |p: &egui::Painter, r: Rect, color| {
                                p.text(
                                    r.center(),
                                    Align2::CENTER_CENTER,
                                    action.icon,
                                    font(19.0),
                                    color,
                                );
                            };
                            action_row(ui, action.uuid, action.name, action.tooltip, glyph);
                        }
                    }
                    ui.add_space(2.0);
                }
                // Plugin actions, one category per plugin.
                let catalog = runtime::lock(&self.state).catalog.plugins.clone();
                // Those of a plugin that is turned off or blocked would do
                // nothing.
                let on = |p: &Arc<plugins::CatalogPlugin>| {
                    !matches!(p.status, Status::Disabled | Status::Blocked(_))
                };
                for plugin in catalog.into_iter().filter(on) {
                    let items: Vec<&plugins::CatalogAction> = plugin
                        .actions
                        .iter()
                        .filter(|a| a.visible)
                        .filter(|a| match holder.as_deref() {
                            Some(actions::KEY_LOGIC) => a.in_key_logic,
                            Some(_) => a.in_multi_actions,
                            None => true,
                        })
                        .filter(|a| query.is_empty() || a.name.to_lowercase().contains(&query))
                        .collect();
                    if items.is_empty() {
                        continue;
                    }
                    let icon_tex = plugin
                        .category_icon
                        .as_ref()
                        .or(plugin.icon.as_ref())
                        .map(|img| self.image_texture(ui.ctx(), img, 16.0));
                    let open =
                        self.category_row(ui, &plugin.id, &plugin.category, &query, |p, r| {
                            draw_list_icon(p, r.shrink(4.0), icon_tex, TEXT);
                        });
                    if open {
                        for action in items {
                            let tex = action
                                .icon
                                .as_ref()
                                .map(|img| self.image_texture(ui.ctx(), img, 14.0));
                            let glyph = |p: &egui::Painter, r: Rect, color| {
                                draw_list_icon(p, r.shrink(5.0), tex, color);
                            };
                            action_row(ui, &action.uuid, &action.name, &action.tooltip, glyph);
                        }
                    }
                    ui.add_space(2.0);
                }
            });
    }

    /// A category header in the action list; returns whether it is open.
    /// Collapsed categories open while searching. `id` is what `expanded`
    /// remembers it by.
    fn category_row(
        &mut self,
        ui: &mut Ui,
        id: &str,
        label: &str,
        query: &str,
        draw_icon: impl FnOnce(&egui::Painter, Rect),
    ) -> bool {
        let open = !query.is_empty() || self.expanded.contains(id);
        let (rect, resp) =
            ui.allocate_exact_size(vec2(ui.available_width(), CATEGORY_ROW), Sense::click());
        let fill = if resp.hovered() {
            LIST_HOVER
        } else {
            LIST_HEADER
        };
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::ZERO, fill);
        let y = rect.center().y;
        let chevron = if open {
            icon::CARET_DOWN
        } else {
            icon::CARET_RIGHT
        };
        p.text(
            pos2(rect.left() + 23.0, y),
            Align2::CENTER_CENTER,
            chevron,
            font(13.0),
            CHEVRON,
        );
        draw_icon(
            p,
            Rect::from_center_size(pos2(rect.left() + 55.0, y), Vec2::splat(24.0)),
        );
        p.text(
            pos2(rect.left() + 76.0, y),
            Align2::LEFT_CENTER,
            label,
            bold(13.0),
            TEXT,
        );
        if resp.clicked() && !self.expanded.remove(id) {
            self.expanded.insert(id.to_owned());
        }
        open
    }

    // ----- key canvas ----------------------------------------------------

    fn canvas(
        &mut self,
        ui: &mut Ui,
        device: Option<&deckly_device::ConnectedDevice>,
        profile: &mut Profile,
        view: &mut View,
    ) {
        let model = profile.model();
        let ppp = ui.ctx().pixels_per_point();
        let geo = CanvasGeometry::new(ui.max_rect(), model.columns, model.rows, ppp);
        self.device_header(ui, &geo, device, profile);
        let painter = ui.painter().clone();
        let s = geo.scale;
        let key_size = geo.key;
        let border = ((KEY_BORDER_WIDTH * s).max(2.0) * ppp).round() / ppp;
        let outer_radius = CornerRadius::same((11.0 * s) as u8);
        let inner_radius = CornerRadius::same((8.0 * s) as u8);
        let tex_px = ((key_size - 2.0 * border) * ppp).round() as u32;
        let pressed: HashSet<u8> = match device {
            Some(d) => runtime::lock(&self.state)
                .pressed
                .iter()
                .filter(|(h, _)| *h == d.handle)
                .map(|&(_, k)| k)
                .collect(),
            None => HashSet::new(),
        };
        let mut changed = false;
        let mut open_group = false;
        let mut command = None;
        let mut pin_command = None;
        let mut cross_page = None;
        let live = view.live;
        if view.on_pinned() {
            profile.pinned.get_or_insert_with(Page::new);
        }
        let page_id = view.page_id(profile);
        let mut overlays: HashMap<u8, Overlay> = HashMap::new();
        let mut timers = HashMap::new();
        if let Some(page) = view.shown(profile) {
            let s = runtime::lock(&self.state);
            let now = Instant::now();
            for (i, k) in profile.shown_keys(page) {
                let context = plugins::context(&k.page.id, i);
                if let Some(overlay) = s.overlay(&context, k.key) {
                    overlays.insert(i, overlay);
                }
                if let Some(d) = device
                    && let Some(display) = s.timer_display(d.handle, &context, k.key, now)
                {
                    timers.insert(i, display);
                }
            }
        }
        // Pinned keys show, dimmed, where the canvas has no key of its own.
        let pins: BTreeMap<u8, KeyConfig> = profile
            .pinned
            .as_ref()
            .map(|p| p.keys.clone())
            .unwrap_or_default();
        let ghosts = if view.on_pinned() {
            BTreeMap::new()
        } else {
            pins.clone()
        };
        // Unpinning on the pinned actions puts the key on the current page.
        let unpin_page = profile.pages.get(view.page).map(|p| {
            (
                p.id.clone(),
                p.keys.keys().copied().collect::<HashSet<u8>>(),
            )
        });
        if overlays
            .values()
            .any(|o| self.renderer.shown_mark(Some(o)).is_some())
        {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
        let global = runtime::lock(&self.state).settings.wallpaper.clone();
        let wallpaper = view
            .shown(profile)
            .and_then(|p| profile.wallpaper_of(p, global.as_ref()))
            .map(|(w, _)| w.clone());
        // Pinned actions show on pages that bring their own wallpaper.
        if !view.on_pinned() {
            self.wallpaper_button(ui, &geo, profile, view, wallpaper.is_some());
        }
        let Some(keys) = view.keys(profile) else {
            return;
        };
        for index in 0..model.key_count() {
            let backdrop = wallpaper.as_ref().map(|wallpaper| Backdrop {
                wallpaper,
                model,
                index,
            });
            let (c, r) = (
                f32::from(index % model.columns),
                f32::from(index / model.columns),
            );
            let min = geo.grid.min + vec2(c, r) * geo.pitch;
            let rect = Rect::from_min_size(min, Vec2::splat(key_size));
            let response = ui.interact(rect, ui.id().with(("key", index)), Sense::click_and_drag());
            let config = keys.get(&index).cloned();
            let ghost = ghosts.get(&index).filter(|_| config.is_none());
            // The parent folder key stays in its folder; it can only move.
            let placed = config
                .as_ref()
                .is_some_and(|k| k.action == actions::PARENT_FOLDER);
            if let Some(key) = &config {
                response.dnd_set_drag_payload(DragPayload::Key {
                    page: page_id.clone(),
                    index,
                });
                if response.drag_started() {
                    // Only the key's icon: no title, no piece of the wallpaper.
                    let icon_only = KeyConfig {
                        title: String::new(),
                        ..key.clone()
                    };
                    let px = (DRAG_ICON * ppp).round().clamp(32.0, 288.0) as u32;
                    let img = self
                        .renderer
                        .render_on(Some(&icon_only), px, live, None, None);
                    let size = [px as usize, px as usize];
                    let color = ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                    let image = ui
                        .ctx()
                        .load_texture("drag-key", color, TextureOptions::LINEAR);
                    self.drag_look = Some(DragLook::Key(image));
                }
            }
            let hovered_drop = response.dnd_hover_payload::<DragPayload>().is_some();
            let border_color = if hovered_drop {
                KEY_DROP
            } else if self.selected_key == Some(index) {
                KEY_SELECTED
            } else if response.hovered() {
                TEXT_DIM
            } else {
                KEY_BORDER
            };
            painter.rect_filled(rect, outer_radius, border_color);
            let inner = rect.shrink(border);
            let live = Live {
                timer: timers.get(&index).copied(),
                ..live
            };
            match &config {
                Some(key) => {
                    let tex = self.texture(
                        ui.ctx(),
                        Some(key),
                        tex_px,
                        Live {
                            pressed: pressed.contains(&index),
                            ..live
                        },
                        overlays.get(&index),
                        backdrop,
                    );
                    painter.add(
                        egui::epaint::RectShape::filled(inner, inner_radius, Color32::WHITE)
                            .with_texture(tex, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))),
                    );
                    if key.protect.is_some() {
                        protect_badge(&painter, inner);
                    }
                }
                None if let Some(key) = ghost => {
                    let tex = self.texture(
                        ui.ctx(),
                        Some(key),
                        tex_px,
                        Live {
                            pressed: pressed.contains(&index),
                            ..live
                        },
                        overlays.get(&index),
                        backdrop,
                    );
                    painter.add(
                        egui::epaint::RectShape::filled(inner, inner_radius, PINNED_TINT)
                            .with_texture(tex, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))),
                    );
                    pin_badge(&painter, inner);
                }
                // An empty key shows its piece of the wallpaper.
                None if backdrop.is_some() => {
                    let tex = self.texture(ui.ctx(), None, tex_px, live, None, backdrop);
                    painter.add(
                        egui::epaint::RectShape::filled(inner, inner_radius, Color32::WHITE)
                            .with_texture(tex, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))),
                    );
                }
                None => {
                    painter.rect_filled(inner, inner_radius, KEY_EMPTY);
                }
            }

            if let Some(payload) = response.dnd_release_payload::<DragPayload>() {
                match &*payload {
                    DragPayload::Action(_) if placed => {}
                    DragPayload::Action(uuid) => {
                        keys.insert(index, new_key(uuid));
                        // The official app opens these when they land on a key.
                        if profile::group_count(uuid) > 0 {
                            open_group = true;
                        }
                    }
                    DragPayload::Key { page, index: from } if *page != page_id => {
                        // Applied after the loop, which holds this page's keys.
                        cross_page = Some((page.clone(), *from, index));
                    }
                    &DragPayload::Key { index: from, .. } if from != index => {
                        let a = keys.remove(&from);
                        let b = keys.remove(&index);
                        if let Some(a) = a {
                            keys.insert(index, a);
                        }
                        if let Some(b) = b {
                            keys.insert(from, b);
                        }
                    }
                    DragPayload::Key { .. } | DragPayload::Member(_) => {}
                }
                self.selected_key = Some(index);
                self.recording_hotkey = false;
                changed = true;
                if std::mem::take(&mut open_group) {
                    self.group = Some(GroupEdit {
                        list: 0,
                        member: None,
                    });
                }
            }
            if response.clicked() {
                self.selected_key = Some(index);
                self.recording_hotkey = false;
                response.request_focus();
            }
            // Double-clicking a folder opens it, as in the official app.
            if response.double_clicked()
                && let Some(key) = config.as_ref().or(ghost)
            {
                if placed {
                    self.folder_nav = Some(FolderNav::Up);
                } else if let Some(id) = key.folder().filter(|id| !id.is_empty()) {
                    self.folder_nav = Some(FolderNav::Open(id.to_owned()));
                } else if !key.groups.is_empty() {
                    self.group = Some(GroupEdit {
                        list: 0,
                        member: None,
                    });
                }
            }
            response.context_menu(|ui| {
                // A blank key can become a Multi Action or Key Logic key.
                if config.is_none() && ghost.is_none() {
                    for (uuid, text) in [
                        (actions::MULTI_ACTION, "Create Multi Action"),
                        (actions::KEY_LOGIC, "Create Key Logic Action"),
                    ] {
                        let glyph = actions::find(uuid).map_or(icon::STACK, |d| d.icon);
                        if ui.button(format!("{glyph}  {text}")).clicked() {
                            keys.insert(index, new_key(uuid));
                            self.selected_key = Some(index);
                            self.group = Some(GroupEdit {
                                list: 0,
                                member: None,
                            });
                            changed = true;
                            ui.close();
                        }
                    }
                    ui.separator();
                }
                if ui
                    .add_enabled(
                        config.is_some() && !placed,
                        egui::Button::new(format!("{}  Cut", icon::SCISSORS)).shortcut_text(
                            ui.ctx().format_shortcut(&egui::KeyboardShortcut::new(
                                egui::Modifiers::COMMAND,
                                egui::Key::X,
                            )),
                        ),
                    )
                    .clicked()
                {
                    command = Some(KeyCommand::Cut(index));
                    ui.close();
                }
                if ui
                    .add_enabled(
                        (config.is_some() || ghost.is_some()) && !placed,
                        egui::Button::new(format!("{}  Copy", icon::COPY)).shortcut_text(
                            ui.ctx().format_shortcut(&egui::KeyboardShortcut::new(
                                egui::Modifiers::COMMAND,
                                egui::Key::C,
                            )),
                        ),
                    )
                    .clicked()
                {
                    command = Some(KeyCommand::Copy(index));
                    ui.close();
                }
                if ui
                    .add_enabled(
                        self.clipboard.is_some() && !placed,
                        egui::Button::new(format!("{}  Paste", icon::CLIPBOARD)).shortcut_text(
                            ui.ctx().format_shortcut(&egui::KeyboardShortcut::new(
                                egui::Modifiers::COMMAND,
                                egui::Key::V,
                            )),
                        ),
                    )
                    .clicked()
                {
                    if let Some(c) = self.clipboard.clone() {
                        command = Some(KeyCommand::Paste(index, Box::new(c)));
                    }
                    ui.close();
                }
                if ui
                    .add_enabled(
                        config.is_some() && !placed,
                        egui::Button::new(format!("{}  Clear", icon::TRASH)),
                    )
                    .clicked()
                {
                    keys.remove(&index);
                    changed = true;
                    ui.close();
                }
                ui.separator();
                if ghost.is_some() {
                    if ui
                        .button(format!("{}  Unpin Action", icon::PUSH_PIN_SLASH))
                        .on_hover_text(
                            "Moves the action onto this page; other pages no longer show it",
                        )
                        .clicked()
                    {
                        pin_command = Some(PinCommand::Unpin(index, page_id.clone()));
                        ui.close();
                    }
                } else if view.on_pinned() {
                    let target = unpin_page
                        .as_ref()
                        .filter(|(_, taken)| !taken.contains(&index));
                    let resp = ui
                        .add_enabled(
                            config.is_some() && target.is_some(),
                            egui::Button::new(format!("{}  Unpin Action", icon::PUSH_PIN_SLASH)),
                        )
                        .on_hover_text("Moves the action onto the current page")
                        .on_disabled_hover_text(
                            "The current page has its own action at this place",
                        );
                    if resp.clicked()
                        && let Some((target, _)) = target
                    {
                        pin_command = Some(PinCommand::Unpin(index, target.clone()));
                        ui.close();
                    }
                } else {
                    let resp = ui
                        .add_enabled(
                            config.is_some() && !placed && !pins.contains_key(&index),
                            egui::Button::new(format!("{}  Pin Action", icon::PUSH_PIN)),
                        )
                        .on_hover_text(
                            "Shows the action at this place on every page and folder of the \
                             profile that has no action there",
                        )
                        .on_disabled_hover_text(if pins.contains_key(&index) {
                            "Another action is pinned at this place"
                        } else {
                            "Only an action on a key can be pinned"
                        });
                    if resp.clicked() {
                        pin_command = Some(PinCommand::Pin(index, page_id.clone()));
                        ui.close();
                    }
                }
                if let Some(key) = keys
                    .get_mut(&index)
                    .filter(|k| Protection::allowed(&k.action))
                {
                    ui.separator();
                    let glyph = if key.protect.is_some() {
                        icon::SHIELD_CHECK
                    } else {
                        icon::SHIELD
                    };
                    ui.menu_button(format!("{glyph}  Protect…"), |ui| {
                        ui.set_width(270.0);
                        let before = key.protect;
                        protect_controls(ui, &mut key.protect);
                        changed |= key.protect != before;
                    });
                }
            });
        }

        // Grid focus is distinct from text fields, buttons and hotkey recording.
        let grid_focus = self.selected_key.map(|index| ui.id().with(("key", index)));
        let editor_shortcuts = !self.recording_hotkey
            && !self.key_form.recording()
            && self.plugin_settings.is_none()
            && self.rename.is_none()
            && self.pending_paste.is_none()
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.ctx().memory(|m| m.top_modal_layer().is_none());
        let shortcuts = editor_shortcuts
            && ui
                .ctx()
                .memory(|m| m.focused().is_none_or(|id| Some(id) == grid_focus));
        if let Some(direction) =
            history_shortcut(ui.ctx(), editor_shortcuts && !ui.ctx().text_edit_focused())
        {
            self.history_shortcut = Some(direction);
        }
        if shortcuts
            && let Some(index) = self.selected_key
            && ui.input(|i| i.key_pressed(egui::Key::Delete))
            && keys
                .get(&index)
                .is_some_and(|k| k.action != actions::PARENT_FOLDER)
            && keys.remove(&index).is_some()
        {
            changed = true;
        }
        if let Some((from_page, from, to)) = cross_page
            && !view.on_pinned()
        {
            changed |= swap_across_pages(profile, &from_page, from, &page_id, to);
        }
        if let Some(pin) = pin_command {
            let done = match &pin {
                PinCommand::Pin(index, page) => profile.pin(page, *index),
                PinCommand::Unpin(index, page) => profile.unpin(*index, page),
            };
            match done {
                Ok(()) => changed = true,
                Err(e) => runtime::lock(&self.state).notify(e.to_string()),
            }
        }
        if changed {
            self.mark_dirty(&profile.id);
        }
        // A pinned key is copied from the pinned actions.
        let pinned_now = profile.pinned.as_ref().map(|p| p.id.clone());
        let ghost_shown: HashSet<u8> = match (&profile.pinned, view.on_pinned()) {
            (Some(pinned), false) => pinned
                .keys
                .keys()
                .copied()
                .filter(|&i| !keys_has(profile, view, i))
                .collect(),
            _ => HashSet::new(),
        };
        let copy_from = |index: u8| match &pinned_now {
            Some(pinned) if ghost_shown.contains(&index) => pinned.clone(),
            _ => page_id.clone(),
        };
        if let Some(command) = command {
            let from = match &command {
                KeyCommand::Copy(index) => copy_from(*index),
                KeyCommand::Cut(..) | KeyCommand::Paste(..) => page_id.clone(),
            };
            self.key_command(ui.ctx(), profile, &from, view.path.len(), command);
        }
        // winit maps Ctrl (Windows/Linux) or Cmd (macOS) to these events,
        // including the physical-key fallback for non-Latin layouts.
        for event in clipboard_events(ui.ctx(), shortcuts) {
            let Some(index) = self.selected_key else {
                continue;
            };
            match event {
                egui::Event::Copy => self.key_command(
                    ui.ctx(),
                    profile,
                    &copy_from(index),
                    view.path.len(),
                    KeyCommand::Copy(index),
                ),
                // A pinned key shown on this page is cut from the pinned
                // actions only by Unpin, as Delete leaves it too.
                egui::Event::Cut if keys_has(profile, view, index) => self.key_command(
                    ui.ctx(),
                    profile,
                    &page_id,
                    view.path.len(),
                    KeyCommand::Cut(index),
                ),
                egui::Event::Paste(text) => match KeyClipboard::from_text(&text) {
                    Ok(Some(copy)) => self.key_command(
                        ui.ctx(),
                        profile,
                        &page_id,
                        view.path.len(),
                        KeyCommand::Paste(index, Box::new(copy)),
                    ),
                    Ok(None) => {}
                    Err(e) => runtime::lock(&self.state).notify(e),
                },
                _ => {}
            }
        }

        if view.path.is_empty() {
            self.pager(ui, &geo, profile, &mut view.page, &mut view.pinned);
        } else {
            self.folder_strip(ui, &geo, profile, view);
        }

        self.drag_preview(ui.ctx());
    }

    /// The wallpaper button at the right end of the page strip's row. It
    /// opens the wallpaper of the page or folder on the canvas.
    fn wallpaper_button(
        &mut self,
        ui: &mut Ui,
        geo: &CanvasGeometry,
        profile: &Profile,
        view: &View,
        has_wallpaper: bool,
    ) {
        let Some(page) = view.shown(profile) else {
            return;
        };
        let y = geo.grid.bottom() + CanvasGeometry::PAGER_GAP * geo.scale.min(1.0);
        let r = Rect::from_center_size(pos2(geo.grid.right() - 12.0, y), vec2(24.0, 20.0));
        let resp = ui
            .interact(r, ui.id().with("wallpaper"), Sense::click())
            .on_hover_text("Wallpaper across all keys");
        let open = self
            .wallpaper_editor
            .as_ref()
            .is_some_and(|w| w.page == page.id);
        let color = if open || has_wallpaper || resp.hovered() {
            TEXT
        } else {
            TEXT_DIM
        };
        ui.painter().text(
            r.center(),
            Align2::CENTER_CENTER,
            icon::IMAGE_SQUARE,
            font(15.0),
            color,
        );
        if resp.clicked() {
            self.wallpaper_editor = (!open).then(|| WallpaperEditor::new(&profile.id, &page.id));
        }
    }

    /// The open Wallpaper window. Returns the undo group of its changes.
    fn wallpaper_window(&mut self, ctx: &egui::Context, profile: &mut Profile) -> Option<u64> {
        let editor = self.wallpaper_editor.as_mut()?;
        let model = profile.model();
        let page_id = editor.page.clone();
        let same_profile = editor.profile == profile.id;
        let Profile {
            wallpaper,
            wallpaper_disabled,
            pages,
            folders,
            ..
        } = profile;
        let (page, scope) = if same_profile {
            match pages.iter_mut().find(|p| p.id == page_id) {
                Some(page) => (Some(page), "Page"),
                None => (folders.iter_mut().find(|p| p.id == page_id), "Folder"),
            }
        } else {
            (None, "Page")
        };
        // The page went away or another profile is on the canvas.
        let Some(page) = page else {
            self.wallpaper_editor = None;
            return None;
        };
        let global = runtime::lock(&self.state).settings.wallpaper.clone();
        let layers = Layers {
            global: global.as_ref(),
            profile: wallpaper,
            profile_disabled: wallpaper_disabled,
            page,
        };
        let group = editor.show(ctx, layers, scope, model, &mut self.renderer);
        if group.is_none() {
            self.wallpaper_editor = None;
        }
        group
    }

    /// Page chips under the grid: one rounded strip with the page numbers
    /// and a "+" button. Right-click a page to delete it.
    fn pager(
        &mut self,
        ui: &mut Ui,
        geo: &CanvasGeometry,
        profile: &mut Profile,
        page: &mut usize,
        pinned: &mut bool,
    ) {
        const CHIP: f32 = 30.0;
        const HEIGHT: f32 = 20.0;
        const WINDOW: usize = 10;
        let pages = profile.pages.len();
        // Show at most WINDOW numbers, keeping the current page visible.
        let first = page
            .saturating_sub(WINDOW / 2)
            .min(pages.saturating_sub(WINDOW));
        let shown = first..pages.min(first + WINDOW);
        let can_add = pages < deckly_core::profile::MAX_PAGES;
        // The pinned actions come first, left of the page numbers.
        let width = (shown.len() + 1) as f32 * CHIP + if can_add { 26.0 } else { 0.0 } + 4.0;
        let strip = Rect::from_center_size(
            pos2(
                geo.grid.center().x,
                geo.grid.bottom() + CanvasGeometry::PAGER_GAP * geo.scale.min(1.0),
            ),
            vec2(width, HEIGHT),
        );
        let painter = ui.painter().clone();
        painter.rect_filled(strip, CornerRadius::same(10), PAGER);
        let mut new_page = *page;
        let mut new_pinned = *pinned;
        let mut delete = None;
        // An action or a key of a page can be dragged onto another page:
        // resting on its chip opens it.
        let springs =
            egui::DragAndDrop::payload::<DragPayload>(ui.ctx()).is_some_and(|p| match &*p {
                DragPayload::Action(_) => true,
                DragPayload::Key { page, .. } => profile.pages.iter().any(|p| p.id == *page),
                DragPayload::Member(_) => false,
            });
        let mut resting = None;
        // The pointer itself, not hover: a resting drag sends no events.
        let pointer = ui.ctx().pointer_latest_pos();
        {
            let r = Rect::from_min_size(pos2(strip.left() + 2.0, strip.top()), vec2(CHIP, HEIGHT));
            let resp = ui
                .interact(r, ui.id().with("pinned-page"), Sense::click())
                .on_hover_text(
                    "Pinned actions: each shows at its place on every page and folder \
                     of this profile that has no action there",
                );
            if *pinned {
                painter.rect_filled(r.shrink2(vec2(1.0, 1.0)), CornerRadius::same(9), PAGER_CHIP);
            }
            let color = if *pinned {
                PAGER_CHIP_TEXT
            } else if resp.hovered() {
                TEXT
            } else {
                TEXT_DIM
            };
            painter.text(
                r.center(),
                Align2::CENTER_CENTER,
                icon::PUSH_PIN,
                font(13.0),
                color,
            );
            if resp.clicked() {
                new_pinned = true;
            }
        }
        for (slot, i) in shown.enumerate() {
            let r = Rect::from_min_size(
                pos2(strip.left() + 2.0 + (slot + 1) as f32 * CHIP, strip.top()),
                vec2(CHIP, HEIGHT),
            );
            let mut resp = ui.interact(r, ui.id().with(("page", i)), Sense::click());
            let current = i == *page && !*pinned;
            if current {
                painter.rect_filled(r.shrink2(vec2(1.0, 1.0)), CornerRadius::same(9), PAGER_CHIP);
            } else if springs && pointer.is_some_and(|p| r.contains(p)) {
                resting = Some(i);
                painter.rect_stroke(
                    r.shrink2(vec2(1.0, 1.0)),
                    CornerRadius::same(9),
                    Stroke::new(2.0, KEY_DROP),
                    egui::StrokeKind::Inside,
                );
            }
            let color = if current {
                PAGER_CHIP_TEXT
            } else if resp.hovered() {
                TEXT
            } else {
                TEXT_DIM
            };
            let shown_page = profile.pages.get(i);
            let picture = shown_page
                .and_then(|p| p.icon.as_deref())
                .and_then(|path| prefs::page_picture(ui.ctx(), path, 14.0));
            if let Some(picture) = picture {
                prefs::paint_page_picture(&painter, &picture, r.center(), 14.0, color);
            } else {
                painter.text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    (i + 1).to_string(),
                    font(12.0),
                    color,
                );
            }
            if let Some(name) = shown_page
                .map(|p| p.name.as_str())
                .filter(|n| !n.is_empty())
            {
                resp = resp.on_hover_text(name);
            }
            if resp.clicked() {
                new_page = i;
                new_pinned = false;
            }
            resp.context_menu(|ui| {
                if ui
                    .add_enabled(
                        pages > 1,
                        egui::Button::new(format!("{}  Delete Page", icon::TRASH)),
                    )
                    .clicked()
                {
                    delete = Some(i);
                    ui.close();
                }
            });
        }
        match (resting, self.page_hover) {
            (Some(i), Some((was, since))) if i == was => {
                if since.elapsed() >= PAGE_SPRING {
                    new_page = i;
                    new_pinned = false;
                    self.page_hover = None;
                } else {
                    // A timed wake-up does not always come while the button
                    // is held, so keep drawing for these few frames.
                    ui.ctx().request_repaint();
                }
            }
            (Some(i), _) => {
                self.page_hover = Some((i, Instant::now()));
                ui.ctx().request_repaint();
            }
            (None, _) => self.page_hover = None,
        }
        if can_add {
            let r = Rect::from_min_max(
                pos2(strip.right() - 28.0, strip.top()),
                strip.right_bottom(),
            );
            let resp = ui
                .interact(r, ui.id().with("add-page"), Sense::click())
                .on_hover_text("Add page");
            let color = if resp.hovered() { TEXT } else { TEXT_DIM };
            painter.text(
                r.center(),
                Align2::CENTER_CENTER,
                icon::PLUS,
                font(13.0),
                color,
            );
            if resp.clicked() {
                profile.pages.insert(*page + 1, Page::new());
                new_page = *page + 1;
                new_pinned = false;
                self.mark_dirty(&profile.id);
            }
        }
        if let Some(i) = delete
            && profile.pages.len() > 1
        {
            if let Some(id) = profile.pages.get(i).map(|page| page.id.clone()) {
                profile.remove_page(&id);
            }
            new_page = if new_page > i || new_page >= profile.pages.len() {
                new_page.saturating_sub(1)
            } else {
                new_page
            };
            self.mark_dirty(&profile.id);
        }
        if new_page != *page || new_pinned != *pinned || delete.is_some() {
            *page = new_page.min(profile.pages.len().saturating_sub(1));
            *pinned = new_pinned;
            self.selected_key = None;
            self.recording_hotkey = false;
        }
    }

    /// Where the canvas is inside folders, in place of the page strip: the
    /// page the folders were opened from, then each folder. Clicking one
    /// goes back to it.
    fn folder_strip(&mut self, ui: &mut Ui, geo: &CanvasGeometry, profile: &Profile, view: &View) {
        const HEIGHT: f32 = 20.0;
        const PAD: f32 = 10.0;
        let mut parent = profile.pages.get(view.page);
        let mut crumbs = vec![format!(
            "{}  {}",
            icon::ARROW_BEND_LEFT_UP,
            parent.map(|p| p.title(view.page)).unwrap_or_default()
        )];
        for id in &view.path {
            let title = parent
                .and_then(|p| p.keys.values().find(|k| k.folder() == Some(id.as_str())))
                .and_then(|k| k.title.lines().map(str::trim).find(|l| !l.is_empty()))
                .map_or_else(|| "Folder".to_owned(), |t| t.chars().take(24).collect());
            crumbs.push(title);
            parent = profile.folder(id);
        }
        let painter = ui.painter().clone();
        let galleys: Vec<_> = crumbs
            .into_iter()
            .map(|c| painter.layout_no_wrap(c, font(12.0), TEXT))
            .collect();
        let sep = painter.layout_no_wrap(icon::CARET_RIGHT.to_owned(), font(10.0), TEXT_FAINT);
        let widths: Vec<f32> = galleys.iter().map(|g| g.size().x + 2.0 * PAD).collect();
        let width = widths.iter().sum::<f32>() + sep.size().x * (widths.len() - 1) as f32 + 4.0;
        let strip = Rect::from_center_size(
            pos2(
                geo.grid.center().x,
                geo.grid.bottom() + CanvasGeometry::PAGER_GAP * geo.scale.min(1.0),
            ),
            vec2(width, HEIGHT),
        );
        painter.rect_filled(strip, CornerRadius::same(10), PAGER);
        let last = galleys.len() - 1;
        let mut x = strip.left() + 2.0;
        for (i, (galley, w)) in galleys.into_iter().zip(widths).enumerate() {
            let r = Rect::from_min_size(pos2(x, strip.top()), vec2(w, HEIGHT));
            let resp = ui.interact(r, ui.id().with(("crumb", i)), Sense::click());
            let color = if i == last {
                painter.rect_filled(r.shrink2(vec2(1.0, 1.0)), CornerRadius::same(9), PAGER_CHIP);
                PAGER_CHIP_TEXT
            } else if resp.hovered() {
                TEXT
            } else {
                TEXT_DIM
            };
            let size = galley.size();
            painter.galley_with_override_text_color(r.center() - size / 2.0, galley, color);
            if resp.clicked() && i != last {
                self.folder_nav = Some(FolderNav::Keep(i));
            }
            x += w;
            if i != last {
                let at = pos2(x, strip.center().y - sep.size().y / 2.0);
                painter.galley(at, sep.clone(), TEXT_FAINT);
                x += sep.size().x;
            }
        }
    }

    // ----- Multi Action and Key Logic editor -------------------------------

    /// Keeps the open group valid and tells the action list what fits in it:
    /// undo, the device or another window may have changed the key meanwhile.
    fn check_group(&mut self, profile: &mut Profile, view: &View) {
        let holder = self
            .selected_key
            .and_then(|k| view.key(profile, k))
            .map(|k| k.key)
            .filter(|k| !k.groups.is_empty());
        match (holder, &mut self.group) {
            (Some(key), Some(group)) => {
                group.list = group.list.min(key.groups.len() - 1);
                let size = key.groups.get(group.list).map_or(0, Vec::len);
                if key.action != actions::KEY_LOGIC {
                    group.member = group.member.filter(|m| *m < size);
                }
                self.group_holder = Some(key.action.clone());
            }
            _ => {
                self.group = None;
                self.group_holder = None;
            }
        }
    }

    /// Removes the selected action from its group, or the whole key when no
    /// action is selected.
    fn remove_edited(&mut self, profile: &mut Profile, view: &View) {
        let (Some(index), Some(group)) = (self.selected_key, self.group) else {
            return;
        };
        match group.member {
            Some(member) => {
                if let Some(list) = view
                    .key_mut(profile, index)
                    .and_then(|k| k.groups.get_mut(group.list))
                    && member < list.len()
                {
                    list.remove(member);
                }
            }
            None => {
                // A pinned key goes from every page that shows it.
                let pinned = view.key(profile, index).is_some_and(|k| k.pinned);
                if pinned && let Some(p) = &mut profile.pinned {
                    p.keys.remove(&index);
                } else if let Some(keys) = view.keys(profile) {
                    keys.remove(&index);
                }
                self.group = None;
            }
        }
        if let Some(g) = &mut self.group {
            g.member = None;
        }
        self.mark_dirty(&profile.id);
    }

    /// What a Multi Action or Key Logic key holds, in place of the key grid.
    fn group_canvas(&mut self, ui: &mut Ui, profile: &mut Profile, view: &View) {
        let (Some(index), Some(mut group)) = (self.selected_key, self.group) else {
            return;
        };
        // Plugins know a pinned key by the pinned actions' id.
        let page_id = view.owner(profile, index);
        let live = view.live;
        let area = ui.max_rect();
        let mut remove = false;
        let device = profile.device;
        let Some(key) = view.key_mut(profile, index) else {
            return;
        };
        let before = key.clone();
        let name = actions::find(&key.action).map_or("Multi Action", |d| d.name);

        // Back arrow and title.
        let painter = ui.painter().clone();
        let title_y = area.top() + 48.0;
        let galley = painter.layout_no_wrap(name.to_owned(), bold(17.0), TEXT);
        let back = Rect::from_min_size(
            pos2(area.left() + 52.0, title_y - 14.0),
            vec2(galley.size().x + 32.0, 28.0),
        );
        let resp = ui
            .interact(back, ui.id().with("group-back"), Sense::click())
            .on_hover_text("Back to the keys");
        let color = if resp.hovered() { Color32::WHITE } else { TEXT };
        painter.text(
            pos2(back.left() + 12.0, title_y),
            Align2::CENTER_CENTER,
            icon::ARROW_ELBOW_LEFT_UP,
            font(16.0),
            color,
        );
        painter.galley_with_override_text_color(
            pos2(back.left() + 26.0, title_y - galley.size().y / 2.0),
            galley,
            color,
        );
        let close = resp.clicked();

        // The two sides of a Multi Action Switch.
        if key.groups.len() == 2 {
            for side in 0..2 {
                let r = Rect::from_min_size(
                    pos2(back.right() + 8.0 + side as f32 * 30.0, title_y - 11.0),
                    vec2(30.0, 22.0),
                );
                let resp = ui.interact(r, ui.id().with(("side", side)), Sense::click());
                let on = group.list == side;
                let corners = if side == 0 {
                    CornerRadius {
                        nw: 3,
                        sw: 3,
                        ..CornerRadius::ZERO
                    }
                } else {
                    CornerRadius {
                        ne: 3,
                        se: 3,
                        ..CornerRadius::ZERO
                    }
                };
                painter.rect_filled(
                    r,
                    corners,
                    if on { PREF_ROW_SELECTED } else { PREF_SEGMENT },
                );
                painter.text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    (side + 1).to_string(),
                    font(13.0),
                    if on { Color32::WHITE } else { TEXT },
                );
                if resp.clicked() && !on {
                    group = GroupEdit {
                        list: side,
                        member: None,
                    };
                }
            }
        }

        let body = Rect::from_min_max(
            pos2(area.left() + 56.0, area.top() + 95.0),
            pos2(area.right() - 36.0, area.bottom() - 8.0),
        );
        if key.action == actions::KEY_LOGIC {
            self.key_logic_slots(ui, area, key, &mut group, &page_id, index, live);
        } else if body.is_positive() {
            remove = self.member_rows(ui, body, key, &mut group);
        }

        let shortcuts = self.pending_paste.is_none()
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.ctx().memory(|m| m.focused().is_none());
        if shortcuts && group.member.is_some() && ui.input(|i| i.key_pressed(egui::Key::Delete)) {
            remove = true;
        }
        for event in clipboard_events(ui.ctx(), shortcuts) {
            match event {
                egui::Event::Copy | egui::Event::Cut => {
                    if let Some(member) = group
                        .member
                        .and_then(|m| key.groups.get(group.list)?.get(m))
                    {
                        let copy = KeyClipboard::of_key(device, member);
                        match copy.text() {
                            Ok(text) => {
                                ui.ctx().copy_text(text);
                                self.clipboard = Some(copy);
                                remove |= event == egui::Event::Cut;
                            }
                            Err(e) => runtime::lock(&self.state).notify(e),
                        }
                    }
                }
                egui::Event::Paste(text) => match KeyClipboard::from_text(&text) {
                    Ok(Some(copy)) => paste_member(key, &mut group, &copy),
                    Ok(None) => {}
                    Err(e) => runtime::lock(&self.state).notify(e),
                },
                _ => {}
            }
        }

        if let Some(direction) = history_shortcut(
            ui.ctx(),
            self.pending_paste.is_none() && !ui.ctx().text_edit_focused(),
        ) {
            self.history_shortcut = Some(direction);
        }
        self.drag_preview(ui.ctx());
        let changed = *key != before;
        self.group = (!close).then_some(group);
        if changed {
            self.mark_dirty(&profile.id);
        }
        if remove && group.member.is_some() {
            self.remove_edited(profile, view);
        }
    }

    /// The rows of a Multi Action, in running order. Actions are dropped
    /// between rows and rows are dragged by themselves. Returns whether the
    /// selected row should be removed.
    fn member_rows(
        &mut self,
        ui: &mut Ui,
        body: Rect,
        key: &mut KeyConfig,
        group: &mut GroupEdit,
    ) -> bool {
        const ROW: f32 = 40.0;
        let mut remove = false;
        let Some(list) = key.groups.get(group.list) else {
            return false;
        };
        let names: Vec<(String, String, Option<egui::TextureId>, &'static str)> = list
            .iter()
            .map(|m| self.member_label(ui.ctx(), m))
            .collect();
        let count = names.len();
        let painter = ui.painter().clone();
        let mut target = None;
        let dragging = egui::DragAndDrop::has_any_payload(ui.ctx());
        let pointer = ui.ctx().pointer_interact_pos();
        let mut scroll_ui = ui.new_child(egui::UiBuilder::new().max_rect(body));
        let scrolled = egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(&mut scroll_ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                for (i, (category, name, tex, glyph)) in names.iter().enumerate() {
                    let (rect, resp) = ui.allocate_exact_size(
                        vec2(ui.available_width(), ROW),
                        Sense::click_and_drag(),
                    );
                    resp.dnd_set_drag_payload(DragPayload::Member(i));
                    if resp.drag_started() {
                        self.drag_look = Some(DragLook::Member { image: *tex, glyph });
                    }
                    let on = group.member == Some(i);
                    let fill = if on {
                        PREF_ROW_SELECTED
                    } else if resp.hovered() {
                        LIST_HOVER
                    } else {
                        MEMBER_ROW
                    };
                    let p = ui.painter();
                    p.rect_filled(rect, CornerRadius::ZERO, fill);
                    let tint = if on { Color32::WHITE } else { ITEM_ICON };
                    let icon_rect = Rect::from_center_size(
                        pos2(rect.left() + 21.0, rect.center().y),
                        Vec2::splat(22.0),
                    );
                    match tex {
                        Some(_) => draw_list_icon(p, icon_rect, *tex, tint),
                        None => {
                            p.text(
                                icon_rect.center(),
                                Align2::CENTER_CENTER,
                                *glyph,
                                font(18.0),
                                tint,
                            );
                        }
                    }
                    p.text(
                        pos2(rect.left() + 45.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        format!("{category}: {name}"),
                        font(13.0),
                        if on { Color32::WHITE } else { TEXT },
                    );
                    p.text(
                        pos2(rect.right() - 29.0, rect.center().y),
                        Align2::CENTER_CENTER,
                        icon::LIST,
                        font(15.0),
                        if on { Color32::WHITE } else { TEXT_DIM },
                    );
                    if resp.clicked() {
                        group.member = Some(i);
                        self.recording_hotkey = false;
                    }
                    resp.context_menu(|ui| {
                        if ui.button(format!("{}  Remove", icon::TRASH)).clicked() {
                            group.member = Some(i);
                            remove = true;
                            ui.close();
                        }
                    });
                    if dragging
                        && let Some(pos) = pointer
                        && rect.contains(pos)
                    {
                        let below = pos.y > rect.center().y;
                        target = Some(i + usize::from(below));
                    }
                }
            });
        // Below the last row means at the end.
        if dragging && target.is_none() && pointer.is_some_and(|pos| body.contains(pos)) {
            target = Some(count);
        }
        if let Some(at) = target {
            let y = (body.top() + at as f32 * ROW - scrolled.state.offset.y)
                .clamp(body.top(), body.bottom());
            painter.hline(body.x_range(), y, Stroke::new(2.0, KEY_DROP));
        }
        if ui.input(|i| i.pointer.any_released())
            && let Some(at) = target
            && let Some(payload) = egui::DragAndDrop::take_payload::<DragPayload>(ui.ctx())
        {
            match &*payload {
                DragPayload::Action(uuid) if key.can_hold(uuid) => {
                    if let Some(list) = key.groups.get_mut(group.list)
                        && list.len() < MAX_GROUP_ACTIONS
                    {
                        let at = at.min(list.len());
                        list.insert(at, new_key(uuid));
                        group.member = Some(at);
                    }
                }
                &DragPayload::Member(from) => {
                    if let Some(list) = key.groups.get_mut(group.list)
                        && from < list.len()
                    {
                        let member = list.remove(from);
                        let to = if at > from { at - 1 } else { at }.min(list.len());
                        list.insert(to, member);
                        group.member = Some(to);
                    }
                }
                _ => {}
            }
        }
        remove
    }

    /// The three presses of a Key Logic key, each a slot for one action.
    #[allow(clippy::too_many_arguments)]
    fn key_logic_slots(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        key: &mut KeyConfig,
        group: &mut GroupEdit,
        page_id: &str,
        index: u8,
        live: Live,
    ) {
        const SLOT: f32 = 78.0;
        const PITCH: f32 = 98.0;
        const LABELS: [&[&str]; 3] = [&["Single", "Press"], &["Double", "Press"], &["Hold"]];
        let center = pos2(area.center().x, area.top() + area.height() * 0.42);
        let ppp = ui.ctx().pixels_per_point();
        let px = ((SLOT - 6.0) * ppp).round() as u32;
        let painter = ui.painter().clone();
        for (slot, lines) in LABELS.into_iter().enumerate() {
            let rect = Rect::from_center_size(
                center + vec2((slot as f32 - 1.0) * PITCH, 0.0),
                Vec2::splat(SLOT),
            );
            let resp = ui.interact(rect, ui.id().with(("slot", slot)), Sense::click());
            let on = group.list == slot && group.member == Some(0);
            let drop = resp.dnd_hover_payload::<DragPayload>().is_some();
            let border = if drop {
                KEY_DROP
            } else if on {
                KEY_SELECTED
            } else if resp.hovered() {
                TEXT_DIM
            } else {
                KEY_BORDER
            };
            painter.rect_filled(rect, CornerRadius::same(12), border);
            let inner = rect.shrink(3.0).round_to_pixels(ppp);
            match key.groups.get(slot).and_then(|l| l.first()) {
                Some(member) => {
                    let context = plugins::member_context(page_id, index, slot, 0);
                    let overlay = runtime::lock(&self.state).overlay(&context, member);
                    let tex =
                        self.texture(ui.ctx(), Some(member), px, live, overlay.as_ref(), None);
                    painter.add(
                        egui::epaint::RectShape::filled(
                            inner,
                            CornerRadius::same(9),
                            Color32::WHITE,
                        )
                        .with_texture(tex, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))),
                    );
                }
                None => {
                    painter.rect_filled(inner, CornerRadius::same(9), KEY_EMPTY);
                }
            }
            for (i, line) in lines.iter().enumerate() {
                painter.text(
                    pos2(rect.center().x, rect.bottom() + 12.0 + i as f32 * 16.0),
                    Align2::CENTER_TOP,
                    line,
                    font(12.0),
                    TEXT_DIM,
                );
            }
            if resp.clicked() {
                *group = GroupEdit {
                    list: slot,
                    member: Some(0),
                };
                self.recording_hotkey = false;
            }
            if let Some(payload) = resp.dnd_release_payload::<DragPayload>()
                && let DragPayload::Action(uuid) = &*payload
                && key.can_hold(uuid)
                && let Some(list) = key.groups.get_mut(slot)
            {
                *list = vec![new_key(uuid)];
                *group = GroupEdit {
                    list: slot,
                    member: Some(0),
                };
            }
            resp.context_menu(|ui| {
                let full = key.groups.get(slot).is_some_and(|l| !l.is_empty());
                if ui
                    .add_enabled(full, egui::Button::new(format!("{}  Clear", icon::TRASH)))
                    .clicked()
                {
                    if let Some(list) = key.groups.get_mut(slot) {
                        list.clear();
                    }
                    ui.close();
                }
            });
        }
    }

    /// How a row names an action, with its plugin icon or built-in glyph.
    fn member_label(
        &mut self,
        ctx: &egui::Context,
        member: &KeyConfig,
    ) -> (String, String, Option<egui::TextureId>, &'static str) {
        if let Some(def) = actions::find(&member.action) {
            return (
                def.category.label().to_owned(),
                def.name.to_owned(),
                None,
                actions::key_icon(member),
            );
        }
        let plugin = {
            let s = runtime::lock(&self.state);
            s.catalog
                .action(&member.action)
                .map(|(p, a)| (p.category.clone(), a.name.clone(), a.icon.clone()))
        };
        match plugin {
            Some((category, name, image)) => (
                category,
                name,
                image.map(|img| self.image_texture(ctx, &img, 22.0)),
                icon::PUZZLE_PIECE,
            ),
            None => (
                "Plugin not installed".to_owned(),
                member.action.clone(),
                None,
                icon::PUZZLE_PIECE,
            ),
        }
    }

    // ----- property inspector --------------------------------------------

    fn inspector(&mut self, ui: &mut Ui, profile: &mut Profile, view: &View) {
        let panel = ui.max_rect();
        let profile_id = profile.id.clone();
        // A pinned key is kept, and known to plugins, by the pinned actions.
        let page_id = match self.selected_key {
            Some(index) => view.owner(profile, index),
            None => view.page_id(profile),
        };
        let profiles: Vec<(String, String)> = runtime::lock(&self.state)
            .profiles
            .iter()
            .filter(|p| p.device == profile.device)
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        let pages: Vec<String> = profile
            .pages
            .iter()
            .enumerate()
            .map(|(i, page)| page.label(i))
            .collect();
        let Some(index) = self.selected_key else {
            self.app_picker = None;
            self.image_editor = None;
            hint(ui, "Select a key to edit its action.");
            return;
        };
        let group = self.group;
        let context = edited_context(&page_id, index, group);
        let top_level = group.is_none_or(|group| group.member.is_none());
        let image_context = format!("{profile_id}/{context}");
        if self
            .app_picker
            .as_ref()
            .is_some_and(|p| p.context != context)
        {
            self.app_picker = None;
        }
        let in_sequence = group.is_some_and(|g| g.member.is_some())
            && self.group_holder.as_deref() != Some(actions::KEY_LOGIC);
        let folder_exit = view.path.last().and_then(|id| {
            profile.folder(id)?.keys.values().find_map(|key| {
                (key.action == actions::PARENT_FOLDER).then(|| key.auto_exit.unwrap_or_default())
            })
        });
        let model = profile.model();
        let global = runtime::lock(&self.state).settings.wallpaper.clone();
        let wallpaper = view
            .shown(profile)
            .and_then(|p| profile.wallpaper_of(p, global.as_ref()))
            .map(|(w, _)| w.clone())
            .filter(|_| top_level);
        let Some(key) = edited_key(profile, view, index, group) else {
            self.app_picker = None;
            self.image_editor = None;
            let text = if group.is_some() {
                "Drag an action from the list onto this slot."
            } else {
                "Drag an action from the list onto this key."
            };
            hint(ui, text);
            return;
        };
        // Only a key of its own shows its states; what is inside a group key
        // asks for one of them instead.
        let states = runtime::lock(&self.state).state_names(key);
        let edits_states = group.is_none() && states.len() > 1;
        let state = if edits_states {
            let now = runtime::lock(&self.state)
                .plugin_keys
                .get(&context)
                .map_or(0, |k| k.state);
            let picked = self.edited_state.as_ref().filter(|(c, _)| *c == context);
            picked.map_or(now, |&(_, s)| s).min(states.len() - 1)
        } else {
            0
        };
        let image_context = if edits_states {
            format!("{image_context}/{state}")
        } else {
            image_context
        };
        if self
            .image_editor
            .as_ref()
            .is_some_and(|editor| !editor.matches(&image_context, &key.in_state(state)))
        {
            self.image_editor = None;
        }
        let before = key.clone();
        if !matches!(
            key.action.as_str(),
            actions::OPEN | actions::CLOSE | actions::WEBSITE
        ) {
            self.app_picker = None;
        }
        let defaults = self.renderer.title_defaults.clone();
        let def = actions::find(&key.action);
        let (overlay, plugin) = {
            let s = runtime::lock(&self.state);
            let plugin = s
                .catalog
                .action(&key.action)
                .filter(|(p, _)| {
                    !self
                        .host
                        .as_ref()
                        .is_some_and(|host| host.replacement_pending(&p.id))
                })
                .map(|(p, a)| PluginView {
                    id: p.id.clone(),
                    form: a.form.clone(),
                    own_settings: p.form.is_some(),
                    missing: s.missing_settings(p, a, key),
                    name: p.name.clone(),
                    action: a.name.clone(),
                    tooltip: a.tooltip.clone(),
                    icon: a.icon.clone(),
                    status: p.status.clone(),
                    official_only: p.official_only,
                    has_inspector: a.has_inspector,
                    instance: s.instance(&context, key),
                });
            let shown = edits_states.then_some(state);
            (s.overlay_in(&context, key, shown), plugin)
        };
        let mut remove = false;
        let mut reset_folder_exit = false;
        let mut find_plugin = false;
        let mut open_settings = false;
        // The header, preview and form sit centred in the panel. Their width
        // is known only once drawn, so this frame uses the last frame's.
        let width_id = egui::Id::new("inspector-body-width");
        let last_width = ui.ctx().data(|d| d.get_temp::<f32>(width_id));
        let indent =
            16.0 + last_width.map_or(0.0, |w| ((panel.width() - 32.0 - w) / 2.0).max(0.0).floor());
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.add_space(indent);
            match &plugin {
                Some(p) => {
                    let tex = p
                        .icon
                        .as_ref()
                        .map(|img| self.image_texture(ui.ctx(), img, 20.0));
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                    draw_list_icon(ui.painter(), r, tex, ITEM_ICON);
                    ui.label(RichText::new(&p.action).font(bold(14.0)));
                    ui.label(RichText::new(format!("{}  {}", p.name, p.tooltip)).color(TEXT_DIM));
                }
                None => {
                    let glyph = def.map_or(icon::PUZZLE_PIECE, |d| d.icon);
                    ui.label(RichText::new(glyph).size(18.0).color(ITEM_ICON));
                    // The ID of a missing action can be any length.
                    let id = || key.action.chars().take(MAX_ID_CHARS).collect();
                    let name: String = def.map_or_else(id, |d| d.name.to_owned());
                    ui.label(RichText::new(name).font(bold(14.0)));
                    match def {
                        Some(d) => ui.label(RichText::new(d.tooltip).color(TEXT_DIM)),
                        None => {
                            let r = ui.label(RichText::new("Plugin not installed").color(WARNING));
                            find_plugin = ui.button("Find it…").clicked();
                            r
                        }
                    };
                }
            }
            let protectable = top_level && Protection::allowed(&key.action);
            let own_settings = plugin.as_ref().filter(|p| p.own_settings);
            if group.is_some() || protectable || own_settings.is_some() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(16.0);
                    if group.is_some() {
                        remove = icon_button(ui, icon::TRASH, "Remove").clicked();
                        ui.add_space(4.0);
                    }
                    if protectable {
                        protect_button(ui, &mut key.protect);
                    }
                    if in_sequence && key.action != actions::DELAY {
                        delays_button(ui, &mut key.delays);
                    }
                    if let Some(p) = own_settings {
                        ui.add_space(8.0);
                        open_settings |= own_settings_button(ui, &p.name);
                    }
                });
            }
        });
        if find_plugin {
            self.find_missing(ui.ctx());
        }
        ui.add_space(8.0);
        ui.separator();
        ui.add_space(8.0);
        let ppp = ui.ctx().pixels_per_point();
        let mut form = Rect::NOTHING;
        let mut body_left = 0.0;
        ui.horizontal_top(|ui| {
            ui.add_space(indent);
            body_left = ui.cursor().left();
            // Key preview and image controls.
            ui.vertical(|ui| {
                ui.set_width(110.0);
                let backdrop = wallpaper.as_ref().map(|wallpaper| Backdrop {
                    wallpaper,
                    model,
                    index,
                });
                let tex = self.texture(
                    ui.ctx(),
                    Some(key),
                    (96.0 * ppp).round() as u32,
                    view.live,
                    overlay.as_ref(),
                    backdrop,
                );
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(96.0), Sense::hover());
                let rect = rect.round_to_pixels(ppp);
                ui.painter().add(
                    egui::epaint::RectShape::filled(rect, CornerRadius::same(12), Color32::WHITE)
                        .with_texture(tex, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))),
                );
                if edits_states {
                    ui.add_space(4.0);
                    if let Some(picked) = state_dots(ui, 96.0, &states, state) {
                        self.edited_state = Some((context.clone(), picked));
                    }
                }
                let has_image = key.in_state(state).image.is_some();
                ui.add_space(6.0);
                ui.menu_button(format!("{}  Image…", icon::IMAGE), |ui| {
                    use crate::image_editor::{self, Editor, ImageChoice, Mode};
                    if let Some(choice) = image_editor::image_menu(ui, has_image, true) {
                        // The key may change its state meanwhile.
                        self.edited_state = Some((context.clone(), state));
                        if choice == ImageChoice::Reset {
                            key.set_image(state, states.len(), None);
                        } else {
                            let mode = if choice == ImageChoice::Library {
                                Mode::Library
                            } else {
                                Mode::Create
                            };
                            let mut editor =
                                Editor::new(image_context.clone(), &key.in_state(state), mode);
                            let open = match choice {
                                ImageChoice::Upload => editor.upload(ui.ctx()),
                                ImageChoice::Video => {
                                    // The editor opens once FFmpeg is found.
                                    let chosen =
                                        runtime::lock(&self.state).settings.ffmpeg_path.clone();
                                    let pending = crate::video_setup::Pending {
                                        editor,
                                        profile: profile_id.clone(),
                                    };
                                    self.video_setup.begin_import(ui.ctx(), pending, chosen);
                                    return;
                                }
                                _ => true,
                            };
                            if open {
                                self.image_editor = Some(editor);
                            }
                        }
                    }
                });
                if ui
                    .add_enabled(
                        has_image,
                        egui::Button::new(format!("{}  Reset", icon::ARROW_COUNTER_CLOCKWISE)),
                    )
                    .on_hover_text("Restore the action's default image")
                    .clicked()
                {
                    key.set_image(state, states.len(), None);
                }
            });
            ui.add_space(16.0);
            form = ui
                .vertical(|ui| {
                    // A plugin's form can be longer than the panel.
                    egui::ScrollArea::vertical()
                        .id_salt("key-form-scroll")
                        .show(ui, |ui| {
                            if let Some(p) = plugin.as_ref().filter(|p| !p.missing.is_empty()) {
                                open_settings |= setup_notice(ui, &p.name, &p.missing);
                                ui.add_space(10.0);
                            }
                            egui::Grid::new("key-form")
                                .num_columns(2)
                                .spacing(vec2(14.0, 10.0))
                                .show(ui, |ui| {
                                    ui.label(RichText::new("Title").color(TEXT_DIM));
                                    ui.horizontal_top(|ui| {
                                        let linked =
                                            overlay.as_ref().and_then(|o| o.title.as_deref());
                                        // Room for the buttons beside it.
                                        let exit = top_level
                                            && key.action != actions::PARENT_FOLDER
                                            && folder_exit.is_some();
                                        let buttons = u8::from(exit) + u8::from(edits_states);
                                        let width = 260.0 - 32.0 * f32::from(buttons);
                                        ui.add(
                                            egui::TextEdit::multiline(key.title_mut(state).0)
                                                .hint_text(
                                                    RichText::new(linked.unwrap_or(""))
                                                        .color(TEXT_FAINT),
                                                )
                                                .desired_rows(1)
                                                .desired_width(width),
                                        );
                                        if edits_states {
                                            link_titles_button(ui, key, state, states.len());
                                        }
                                        title_style_button(ui, key.title_mut(state).1, &defaults);
                                        if top_level
                                            && key.action != actions::PARENT_FOLDER
                                            && let Some(folder_exit) = folder_exit
                                        {
                                            folder_exit_button(ui, &mut key.auto_exit, folder_exit);
                                        }
                                    });
                                    ui.end_row();
                                    if key.action == actions::PARENT_FOLDER {
                                        reset_folder_exit =
                                            parent_auto_exit_rows(ui, &mut key.auto_exit);
                                    }
                                    match &plugin {
                                        Some(p) if p.form.is_some() => {
                                            // Its settings say what a step does.
                                            open_settings |= self.deckly_form(ui, key, p, &context);
                                        }
                                        Some(p) => {
                                            self.plugin_form(ui, p);
                                            if in_sequence {
                                                desired_state_row(ui, key, &states);
                                            }
                                        }
                                        None => {
                                            self.action_form(ui, key, &profiles, &pages, &context)
                                        }
                                    }
                                });
                        });
                })
                .response
                .rect;
        });
        let width = (form.right() - body_left).max(0.0);
        if last_width.is_none_or(|w| (w - width).abs() > 0.5) {
            ui.ctx().data_mut(|d| d.insert_temp(width_id, width));
            ui.ctx().request_repaint();
        }
        if let Some(editor) = &mut self.image_editor {
            use crate::image_editor::Selection;
            match editor.show(ui.ctx(), &profile_id) {
                Selection::Image(path) => {
                    key.set_image(state, states.len(), Some(path));
                    self.image_editor = None;
                }
                Selection::Cancelled => self.image_editor = None,
                Selection::Pending => {}
            }
        }
        // A plugin's settings page fills the rest of the panel, framed and
        // labelled so it is clear this part is the plugin's own web page.
        if let Some(p) = plugin
            .as_ref()
            .filter(|p| p.has_inspector && INLINE_PLUGIN_PAGES)
        {
            let area = Rect::from_min_max(
                pos2(form.left(), form.bottom() + 30.0),
                pos2(panel.right() - 16.0, panel.bottom() - 12.0),
            );
            self.plugin_page(ui, area, p);
        }
        let mut changed = *key != before;
        if let Some(p) = plugin.as_ref().filter(|_| open_settings) {
            self.open_plugin_settings(&p.id);
        }
        if reset_folder_exit && let Some(folder) = view.path.last() {
            changed |= self.request_folder_exit_reset(ui.ctx(), profile, folder);
        }
        if remove {
            self.remove_edited(profile, view);
        } else if changed {
            self.mark_dirty(&profile.id);
        }
    }

    /// Where the running copy of a plugin came from and why it gets no
    /// settings; `None` when it does.
    fn withheld(&self, plugin: &str) -> Option<(crate::secrets::Origin, String)> {
        let origin = self.host.as_ref()?.origin(plugin)?;
        let owner = crate::secrets::Owner::new(plugin, Some(&origin));
        let why = crate::secrets::withheld(owner)?;
        Some((origin, why))
    }

    /// The inspector row of a plugin action. Its settings page, a web page
    /// of the plugin's, shows below the form where the editor can place it
    /// (`plugin_page`); elsewhere it opens in a window of its own.
    fn plugin_form(&mut self, ui: &mut Ui, p: &PluginView) {
        ui.label(RichText::new("Settings").color(TEXT_DIM));
        if let Some((origin, why)) = self.withheld(&p.id) {
            let owner = crate::secrets::Owner::new(&p.id, Some(&origin));
            crate::forms::withheld_row(ui, &why, owner, self.host.as_ref(), &self.state);
            ui.end_row();
            return;
        }
        ui.vertical(|ui| {
            if p.has_inspector && INLINE_PLUGIN_PAGES {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::PUZZLE_PIECE).color(TEXT_DIM));
                    ui.label(
                        RichText::new(format!(
                            "Web page from the {} plugin, not part of Deckly",
                            p.name
                        ))
                        .color(TEXT_DIM),
                    );
                });
            } else if p.has_inspector {
                let open = self
                    .host
                    .as_ref()
                    .and_then(Host::inspector)
                    .is_some_and(|i| i.context == p.instance.context);
                let text = if open {
                    format!("{}  Close Settings", icon::X)
                } else {
                    format!("{}  Open Settings", icon::SLIDERS_HORIZONTAL)
                };
                if ui.button(text).clicked()
                    && let Some(host) = &self.host
                {
                    if open {
                        host.close_inspector();
                    } else {
                        host.open_inspector(p.instance.clone());
                    }
                }
                let error = self
                    .host
                    .as_ref()
                    .and_then(|h| h.inspector_error(&p.instance.context));
                if let Some(why) = error {
                    let why = format!("The settings page was not opened: {why}");
                    ui.add(egui::Label::new(RichText::new(why).color(WARNING)).wrap());
                }
            } else {
                ui.label(RichText::new("This action has no settings.").color(TEXT_DIM));
            }
            let (status, color) = status_text(&p.status);
            if p.official_only && !matches!(p.status, Status::Failed(_) | Status::Blocked(_)) {
                ui.label(RichText::new(OFFICIAL_ONLY).color(WARNING))
                    .on_hover_text(OFFICIAL_ONLY_WHY);
            } else if p.status != Status::Running {
                ui.label(RichText::new(status).color(color));
            }
        });
        ui.end_row();
    }

    /// The settings form of a Deckly plugin action, drawn by Deckly in the
    /// rows of the key form. Edits go into the key's settings, and with them
    /// into the undo history; the plugin hears of each change. True when the
    /// user asked for the plugin's own settings.
    fn deckly_form(
        &mut self,
        ui: &mut Ui,
        key: &mut KeyConfig,
        p: &PluginView,
        context: &str,
    ) -> bool {
        let Some(form) = p.form.clone() else {
            return false;
        };
        self.key_form
            .follow(&format!("{}\n{}\n{context}", p.id, p.instance.action));
        let before = key.settings.clone();
        let place = crate::forms::Place {
            plugin: &p.id,
            host: self.host.as_ref(),
            instance: Some(&p.instance),
            state: &self.state,
        };
        let outcome = self.key_form.show(ui, &form, &mut key.settings, &place);
        if (outcome.secret_changed || key.settings != before)
            && let Some(host) = &self.host
        {
            let instance = deckly_plugin_host::Instance {
                settings: key.settings.clone(),
                ..p.instance.clone()
            };
            host.send(&p.id, instance.event("didReceiveSettings"));
        }
        if p.status != Status::Running {
            let (status, color) = status_text(&p.status);
            ui.label("");
            ui.label(RichText::new(status).color(color));
            ui.end_row();
        }
        outcome.open_settings
    }

    /// The window with a Deckly plugin's own settings form.
    fn plugin_settings_window(&mut self, ctx: &egui::Context) {
        let picture = self.plugin_settings.as_ref().and_then(|open| {
            let s = runtime::lock(&self.state);
            let plugin = s.catalog.plugins.iter().find(|p| p.id == open.plugin)?;
            plugin.icon.clone()
        });
        let picture = picture.map(|image| self.image_texture(ctx, &image, 56.0));
        let Some(open) = &mut self.plugin_settings else {
            return;
        };
        // A Changed event may still be on its way to the catalog.
        if self
            .host
            .as_ref()
            .is_some_and(|host| host.replacement_pending(&open.plugin))
        {
            self.plugin_settings = None;
            return;
        }
        let (form, version) = {
            let s = runtime::lock(&self.state);
            let form = s
                .catalog
                .plugins
                .iter()
                .find(|p| p.id == open.plugin)
                .and_then(|p| Some((p.name.clone(), p.form.clone()?)));
            (form, s.globals_version)
        };
        // The plugin stored settings of its own, or another copy runs now
        // or was allowed: show those.
        let origin = self.host.as_ref().and_then(|h| h.origin(&open.plugin));
        let owner = crate::secrets::Owner::new(&open.plugin, origin.as_ref());
        let withheld = crate::secrets::withheld(owner).is_some();
        if (open.version, &open.origin, open.withheld) != (version, &origin, withheld) {
            open.settings = plugins::load_global(owner);
            open.version = version;
            open.origin.clone_from(&origin);
            open.withheld = withheld;
        }
        let Some((name, form)) = form else {
            self.plugin_settings = None;
            return;
        };
        let mut keep_open = true;
        let mut changed = false;
        let mut not_now = false;
        egui::Window::new(format!("{name} Settings"))
            .id(egui::Id::new(("plugin-settings", &open.plugin)))
            .open(&mut keep_open)
            .collapsible(false)
            .resizable(false)
            .default_width(460.0)
            // A long form scrolls instead of growing past the window.
            .vscroll(true)
            .max_height((ctx.content_rect().height() - 80.0).max(100.0))
            .show(ctx, |ui| {
                if let Some(whose) = crate::secrets::other_copy(owner) {
                    let host = self.host.as_ref();
                    not_now = crate::forms::ask_window(
                        ui,
                        &name,
                        picture,
                        &whose,
                        owner,
                        host,
                        &self.state,
                    );
                    return;
                }
                egui::Grid::new("plugin-settings-form")
                    .num_columns(2)
                    .spacing(vec2(14.0, 10.0))
                    .show(ui, |ui| {
                        let place = crate::forms::Place {
                            plugin: &open.plugin,
                            host: self.host.as_ref(),
                            instance: None,
                            state: &self.state,
                        };
                        let before = open.settings.clone();
                        let outcome = open.form.show(ui, &form, &mut open.settings, &place);
                        changed = outcome.secret_changed || open.settings != before;
                    });
            });
        // Nothing of a copy without settings is stored; one allowed just now
        // shows its own from the next frame on.
        if changed && !withheld {
            match plugins::store_global(owner, &open.settings) {
                Ok(()) => {
                    if let Some(host) = &self.host {
                        let msg = deckly_plugin_host::protocol::did_receive_global_settings(
                            &open.settings,
                        );
                        host.send(&open.plugin, msg);
                        if plugins::refresh_shared(host, &self.state, Some(&open.plugin)) {
                            let _ = self.runtime.send(Msg::Redraw);
                        }
                    }
                }
                Err(e) => {
                    runtime::lock(&self.state).notify(format!("Cannot save the settings: {e}"));
                }
            }
        }
        if !keep_open || not_now {
            self.plugin_settings = None;
        }
    }

    /// Frames the area where a plugin's settings page is drawn and opens the
    /// page for this key. The page runs in `deckly-web`; its window is placed
    /// over this area after the frame (`place_plugin_page`).
    fn plugin_page(&mut self, ui: &mut Ui, area: Rect, p: &PluginView) {
        let area = area.intersect(ui.clip_rect());
        if !area.is_positive() {
            return;
        }
        let Some(host) = self.host.clone() else {
            return;
        };
        // The form says why, and how to allow it.
        if self.withheld(&p.id).is_some() {
            self.plugin_page_requested = None;
            return;
        }
        let requested = (p.instance.context.clone(), p.instance.action.clone());
        let open = host
            .inspector()
            .is_some_and(|i| i.context == p.instance.context && i.action == p.instance.action);
        if !open && self.plugin_page_requested.as_ref() != Some(&requested) {
            host.open_inspector(p.instance.clone());
            self.plugin_page_requested = Some(requested);
        }
        let painter = ui.painter();
        painter.rect_filled(area.expand(1.0), CornerRadius::same(4), KEY_BORDER);
        painter.rect_filled(area, CornerRadius::same(3), CANVAS);
        if open {
            self.plugin_page_area = Some(area);
        } else {
            let (text, color) = match host.inspector_error(&p.instance.context) {
                Some(why) => (format!("The settings page was not opened: {why}"), WARNING),
                None => ("Loading the plugin's settings page…".to_owned(), TEXT_DIM),
            };
            let text = painter.layout(text, font(12.0), color, (area.width() - 24.0).max(0.0));
            // Above the button, however many lines it takes.
            let at = area.center() - vec2(text.size().x / 2.0, text.size().y - 8.0);
            painter.galley(at, text, color);
            let retry = Rect::from_center_size(area.center() + vec2(0.0, 26.0), vec2(120.0, 24.0));
            if area.contains_rect(retry)
                && ui.put(retry, egui::Button::new("Retry settings")).clicked()
            {
                host.open_inspector(p.instance.clone());
            }
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }
    }

    /// Puts the plugin settings page window over its area of the panel, or
    /// hides it while something of Deckly's own would be under it.
    fn place_plugin_page(&mut self, ctx: &egui::Context) {
        let Some(host) = self.host.clone() else {
            return;
        };
        let covered = egui::Popup::is_any_open(ctx)
            || self.rename.is_some()
            || self.pending_paste.is_some()
            || ctx.memory(|m| m.top_modal_layer().is_some());
        let (inner, minimized) = ctx.input(|i| (i.viewport().inner_rect, i.viewport().minimized));
        let place = self
            .plugin_page_area
            .take()
            .filter(|_| !covered && minimized != Some(true))
            .zip(inner)
            .and_then(|(area, inner)| plugin_page_placement(area, inner, ctx.pixels_per_point()));
        if self.plugin_page_placed != Some(place) {
            host.place_inspector(place);
            self.plugin_page_placed = Some(place);
        }
    }

    fn timer_form(&mut self, ui: &mut Ui, settings: &mut Value, context: &str) {
        let label = |ui: &mut Ui, text: &str| {
            ui.label(RichText::new(text).color(TEXT_DIM));
        };
        let before = timer::Config::read(settings);
        let mut config = before.clone();
        label(ui, "Duration");
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                // All of them fit beside the labels in the narrowest window.
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.spacing_mut().button_padding.x = 5.0;
                for (name, seconds) in timer::PRESETS {
                    let button = egui::Button::selectable(config.seconds == seconds, name)
                        .min_size(vec2(34.0, 0.0))
                        .frame_when_inactive(true);
                    if ui.add(button).clicked() {
                        config.seconds = seconds;
                    }
                }
            });
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(config.seconds > 60, egui::Button::new("\u{2212}1m"))
                    .clicked()
                {
                    config.seconds -= 60;
                }
                duration_field(ui, &mut config.seconds, context);
                let room = config.seconds + 60 <= timer::MAX_SECONDS;
                if ui.add_enabled(room, egui::Button::new("+1m")).clicked() {
                    config.seconds += 60;
                }
            });
            ui.label(
                RichText::new("Type a time: 5, 1:30, 90s or 1h 20m")
                    .color(TEXT_FAINT)
                    .small(),
            );
        });
        ui.end_row();

        label(ui, "Sound");
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("timer-sound")
                .selected_text(config.sound.label())
                .width(200.0)
                .truncate()
                .show_ui(ui, |ui| {
                    for sound in Sound::BUILT_IN {
                        let name = sound.label();
                        ui.selectable_value(&mut config.sound, sound, name);
                    }
                    if let Sound::File(_) = &before.sound {
                        let name = before.sound.label();
                        ui.selectable_value(&mut config.sound, before.sound.clone(), name);
                    }
                    ui.separator();
                    if ui.button("Choose a file…").clicked() {
                        let mut dialog = rfd::FileDialog::new()
                            .set_title("Choose a sound")
                            .add_filter("Sounds", &audio::EXTENSIONS);
                        let near = match &before.sound {
                            Sound::File(path) => path.parent().map(Into::into),
                            _ => audio::system_sounds(),
                        };
                        if let Some(dir) = near {
                            dialog = dialog.set_directory(dir);
                        }
                        if let Some(path) = dialog.pick_file() {
                            config.sound = Sound::File(path);
                        }
                    }
                });
            let owner = Owner::Test(context.to_owned());
            let mut state = runtime::lock(&self.state);
            if state.sounds.owner() == Some(&owner) {
                if ui.button(format!("{}  Stop", icon::STOP)).clicked() {
                    state.sounds.stop_if(|_| true);
                }
            } else if ui
                .add_enabled(
                    config.sound != Sound::None,
                    egui::Button::new(format!("{}  Test", icon::PLAY)),
                )
                .clicked()
            {
                state
                    .sounds
                    .play(owner, config.sound.clone(), config.volume);
            }
        });
        ui.end_row();
        if config.sound != Sound::None {
            label(ui, "Volume");
            ui.add(egui::Slider::new(&mut config.volume, 0..=100).suffix("%"));
            ui.end_row();
        }

        label(ui, "When done");
        ui.checkbox(&mut config.flash, "Flash until pressed");
        ui.end_row();
        label(ui, "Ring");
        ui.vertical(|ui| {
            ui.checkbox(&mut config.smooth, "Smooth animation");
            ui.label(
                RichText::new("Uses a little more CPU on timers under 4 minutes")
                    .color(TEXT_FAINT)
                    .small(),
            );
        });
        ui.end_row();
        label(ui, "On the device");
        ui.add(
            egui::Label::new(RichText::new("Press to start or pause. Hold to reset.").weak())
                .wrap(),
        );
        ui.end_row();
        if config != before {
            *settings = config.settings();
        }
    }

    /// How a Website key opens its address.
    fn browser_rows(
        &mut self,
        ui: &mut Ui,
        key: &mut KeyConfig,
        context: &str,
        label: &dyn Fn(&mut Ui, &str),
    ) {
        let s = &mut key.settings;
        let mode = WebsiteMode::of(s);
        label(ui, "Open in");
        ui.vertical(|ui| {
            egui::ComboBox::from_id_salt("website-open")
                .selected_text(mode.label())
                .width(220.0)
                .show_ui(ui, |ui| {
                    for choice in WebsiteMode::ALL {
                        if ui
                            .selectable_label(choice == mode, choice.label())
                            .clicked()
                        {
                            actions::set_setting(s, "open", json!(choice.id()));
                        }
                    }
                });
            if mode == WebsiteMode::Request {
                weak_note(
                    ui,
                    "Asks the address for an answer without opening a browser, and \
                     ignores the answer. The key shows an alert when the request fails.",
                );
            }
        });
        ui.end_row();
        if mode != WebsiteMode::Browser {
            self.app_picker = None;
            return;
        }
        label(ui, "Browser");
        let mut selected_app = None;
        ui.vertical(|ui| {
            let name = actions::str_setting(s, "browser_name");
            if !name.is_empty() {
                ui.label(RichText::new(name).strong());
            }
            let mut browser = actions::str_setting(s, "browser").to_owned();
            if ui
                .add(
                    egui::TextEdit::singleline(&mut browser)
                        .hint_text("The browser's program")
                        .desired_width(320.0),
                )
                .changed()
            {
                actions::set_setting(s, "browser", json!(browser));
                actions::set_setting(s, "browser_name", json!(""));
            }
            ui.horizontal(|ui| {
                if ui
                    .button(format!("{}  Applications…", icon::APP_WINDOW))
                    .clicked()
                {
                    self.app_picker =
                        Some(crate::app_picker::Picker::new(ui.ctx(), context.to_owned()));
                }
                if ui.button("File…").clicked()
                    && let Some(p) = rfd::FileDialog::new()
                        .set_title("Choose the browser's program")
                        .pick_file()
                {
                    actions::set_setting(s, "browser", json!(p.to_string_lossy()));
                    actions::set_setting(s, "browser_name", json!(""));
                }
            });
            if let Some(picker) = &mut self.app_picker {
                match picker.show(ui.ctx()) {
                    crate::app_picker::Selection::Pending => {}
                    crate::app_picker::Selection::Cancelled => self.app_picker = None,
                    crate::app_picker::Selection::Application(app) => {
                        selected_app = Some(app);
                        self.app_picker = None;
                    }
                }
            }
        });
        if let Some(app) = selected_app {
            crate::app_picker::apply_browser(key, &app);
        }
        ui.end_row();
    }

    fn action_form(
        &mut self,
        ui: &mut Ui,
        key: &mut KeyConfig,
        profiles: &[(String, String)],
        pages: &[String],
        context: &str,
    ) {
        let s = &mut key.settings;
        let label = |ui: &mut Ui, text: &str| {
            ui.label(RichText::new(text).color(TEXT_DIM));
        };
        match key.action.as_str() {
            actions::HOTKEY => {
                label(ui, "Hotkey");
                ui.horizontal(|ui| {
                    let current = actions::hotkey_setting(s);
                    let text = if self.recording_hotkey {
                        "Press a key combination… (Esc cancels)".to_owned()
                    } else if current.key.is_empty() {
                        "Not set".to_owned()
                    } else {
                        actions::hotkey_label(&current)
                    };
                    ui.add(egui::Label::new(RichText::new(text).monospace()));
                    let button = if self.recording_hotkey {
                        "Cancel"
                    } else {
                        "Record"
                    };
                    if ui.button(button).clicked() {
                        self.recording_hotkey = !self.recording_hotkey;
                    }
                    if self.recording_hotkey
                        && let Some(hk) = capture_hotkey(ui.ctx())
                    {
                        if let Some(hk) = hk {
                            actions::set_hotkey(s, &hk);
                        }
                        self.recording_hotkey = false;
                    }
                    // The desktop keeps this key to itself, so recording
                    // cannot see it: egui reports it only on macOS.
                    let mut meta = actions::bool_setting(s, "meta");
                    if ui.checkbox(&mut meta, actions::meta_key_name()).changed() {
                        actions::set_setting(s, "meta", json!(meta));
                    }
                });
                ui.end_row();
            }
            actions::OPEN => {
                label(ui, "App / File");
                let mut selected_app = None;
                ui.vertical(|ui| {
                    let name = actions::str_setting(s, "application_name");
                    if !name.is_empty() {
                        ui.label(RichText::new(name).strong());
                    }
                    let mut path = actions::str_setting(s, "path").to_owned();
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut path)
                                .hint_text("Application, file or command")
                                .desired_width(320.0),
                        )
                        .changed()
                    {
                        set_open_path(s, &path);
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .button(format!("{}  Applications…", icon::APP_WINDOW))
                            .clicked()
                        {
                            self.app_picker =
                                Some(crate::app_picker::Picker::new(ui.ctx(), context.to_owned()));
                        }
                        if ui.button("File…").clicked()
                            && let Some(p) = rfd::FileDialog::new()
                                .set_title("Choose a file or program")
                                .pick_file()
                        {
                            set_open_path(s, &p.to_string_lossy());
                        }
                        if ui.button("Folder…").clicked()
                            && let Some(p) = rfd::FileDialog::new()
                                .set_title("Choose a folder")
                                .pick_folder()
                        {
                            set_open_path(s, &p.to_string_lossy());
                        }
                    });
                    if let Some(picker) = &mut self.app_picker {
                        match picker.show(ui.ctx()) {
                            crate::app_picker::Selection::Pending => {}
                            crate::app_picker::Selection::Cancelled => self.app_picker = None,
                            crate::app_picker::Selection::Application(app) => {
                                selected_app = Some(app);
                                self.app_picker = None;
                            }
                        }
                    }
                });
                if let Some(app) = selected_app {
                    crate::app_picker::apply(key, &app);
                }
                ui.end_row();
                crate::open_window::rows(ui, &mut key.settings, &mut self.open_monitors, &label);
                running_rows(ui, &mut key.settings, key.protect.is_some(), &label);
            }
            actions::CLOSE => {
                label(ui, "App");
                let mut selected_app = None;
                ui.vertical(|ui| {
                    let name = actions::str_setting(s, "application_name");
                    if !name.is_empty() {
                        ui.label(RichText::new(name).strong());
                    }
                    let mut app = actions::str_setting(s, "app").to_owned();
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut app)
                                .hint_text("Program, app or window class")
                                .desired_width(320.0),
                        )
                        .changed()
                    {
                        actions::set_setting(s, "app", json!(app));
                        actions::set_setting(s, "application_name", json!(""));
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .button(format!("{}  Applications…", icon::APP_WINDOW))
                            .clicked()
                        {
                            self.app_picker =
                                Some(crate::app_picker::Picker::new(ui.ctx(), context.to_owned()));
                        }
                        if ui.button("File…").clicked()
                            && let Some(p) = rfd::FileDialog::new()
                                .set_title("Choose the program to close")
                                .pick_file()
                        {
                            actions::set_setting(s, "app", json!(p.to_string_lossy()));
                            actions::set_setting(s, "application_name", json!(""));
                        }
                    });
                    if let Some(picker) = &mut self.app_picker {
                        match picker.show(ui.ctx()) {
                            crate::app_picker::Selection::Pending => {}
                            crate::app_picker::Selection::Cancelled => self.app_picker = None,
                            crate::app_picker::Selection::Application(app) => {
                                selected_app = Some(app);
                                self.app_picker = None;
                            }
                        }
                    }
                    let note = RichText::new(crate::os::close::note()).weak();
                    ui.add(egui::Label::new(note).wrap());
                });
                if let Some(app) = selected_app {
                    crate::app_picker::apply_close(key, &app);
                }
                ui.end_row();
            }
            actions::WEBSITE => {
                label(ui, "URL");
                let mut url = actions::str_setting(s, "url").to_owned();
                if ui
                    .add(egui::TextEdit::singleline(&mut url).desired_width(320.0))
                    .changed()
                {
                    actions::set_setting(s, "url", json!(url));
                }
                ui.end_row();
                self.browser_rows(ui, key, context, &label);
            }
            actions::TEXT => {
                label(ui, "Text");
                ui.vertical(|ui| {
                    let mut text = actions::str_setting(s, "text").to_owned();
                    if ui
                        .add(
                            egui::TextEdit::multiline(&mut text)
                                .desired_rows(3)
                                .desired_width(320.0),
                        )
                        .changed()
                    {
                        actions::set_setting(s, "text", json!(text));
                    }
                    let mut enter = actions::bool_setting(s, "enter");
                    if ui.checkbox(&mut enter, "Press Enter at the end").changed() {
                        actions::set_setting(s, "enter", json!(enter));
                    }
                });
                ui.end_row();
                label(ui, "Enter it by");
                ui.vertical(|ui| {
                    let paste = actions::bool_setting(s, "paste");
                    ui.horizontal(|ui| {
                        for (value, text) in [(false, "Typing"), (true, "Pasting")] {
                            if ui.selectable_label(paste == value, text).clicked() {
                                actions::set_setting(s, "paste", json!(value));
                            }
                        }
                    });
                    if paste {
                        weak_note(ui, crate::os::paste_note());
                    }
                });
                ui.end_row();
            }
            actions::MULTIMEDIA => {
                label(ui, "Action");
                let current = actions::media_setting(s).unwrap_or(MediaKey::PlayPause);
                egui::ComboBox::from_id_salt("media")
                    .selected_text(current.label())
                    .width(200.0)
                    .show_ui(ui, |ui| {
                        for m in MediaKey::ALL {
                            if media_option(ui, m, current, cfg!(target_os = "macos")).clicked() {
                                actions::set_setting(s, "media", json!(m.id()));
                            }
                        }
                    });
                ui.end_row();
                if cfg!(target_os = "macos") {
                    ui.label("");
                    ui.add(egui::Label::new(MediaKey::MACOS_STOP_NOTICE).wrap());
                    ui.end_row();
                }
            }
            actions::TIMER => self.timer_form(ui, s, context),
            actions::GO_TO_PAGE => {
                label(ui, "Page");
                let current = actions::int_setting(s, "page", 1);
                let name = usize::try_from(current - 1)
                    .ok()
                    .and_then(|i| pages.get(i))
                    .map_or("Choose a page", String::as_str);
                egui::ComboBox::from_id_salt("go-to-page")
                    .selected_text(name)
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        for (number, page) in (1i64..).zip(pages) {
                            if ui.selectable_label(number == current, page).clicked() {
                                actions::set_setting(s, "page", json!(number));
                            }
                        }
                    });
                ui.end_row();
            }
            actions::SWITCH_PROFILE => {
                label(ui, "Profile");
                let next = actions::bool_setting(s, "next");
                let current = actions::str_setting(s, "profile").to_owned();
                let name = if next {
                    NEXT_PROFILE
                } else {
                    profiles
                        .iter()
                        .find(|(id, _)| *id == current)
                        .map_or("Choose a profile", |(_, n)| n.as_str())
                };
                egui::ComboBox::from_id_salt("switch-profile")
                    .selected_text(name)
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(next, NEXT_PROFILE)
                            .on_hover_text("After the last profile comes the first one")
                            .clicked()
                        {
                            actions::set_setting(s, "next", json!(true));
                            actions::set_setting(s, "profile", json!(""));
                        }
                        ui.separator();
                        for (id, n) in profiles {
                            if ui.selectable_label(!next && *id == current, n).clicked() {
                                actions::set_setting(s, "next", json!(false));
                                actions::set_setting(s, "profile", json!(id));
                            }
                        }
                    });
                ui.end_row();
            }
            actions::BRIGHTNESS => {
                label(ui, "Brightness");
                ui.horizontal(|ui| {
                    let mode = actions::str_setting(s, "mode").to_owned();
                    for (id, text) in [("up", "Increase"), ("down", "Decrease"), ("set", "Set to")]
                    {
                        if ui
                            .selectable_label(mode == id || (mode.is_empty() && id == "up"), text)
                            .clicked()
                        {
                            actions::set_brightness_mode(s, id);
                        }
                    }
                });
                ui.end_row();
                // The same number means two things, so it says which.
                let level = actions::str_setting(s, "mode") == "set";
                let (name, hint) = if level {
                    ("Level", "How bright the keys become")
                } else {
                    ("Step", "How much one press changes the brightness")
                };
                label(ui, name);
                let mut v = actions::int_setting(s, "value", 10).clamp(0, 100);
                if ui
                    .add(egui::Slider::new(&mut v, 0..=100).suffix("%"))
                    .on_hover_text(hint)
                    .changed()
                {
                    actions::set_setting(s, "value", json!(v));
                }
                ui.end_row();
            }
            actions::CREATE_FOLDER => {
                label(ui, "Folder");
                let id = key.folder().filter(|id| !id.is_empty());
                if ui
                    .add_enabled(
                        id.is_some(),
                        egui::Button::new(format!("{}  Open Folder", icon::FOLDER_OPEN)),
                    )
                    .on_hover_text("Double-clicking the key opens it too")
                    .clicked()
                    && let Some(id) = id
                {
                    self.folder_nav = Some(FolderNav::Open(id.to_owned()));
                }
                ui.end_row();
            }
            actions::PARENT_FOLDER => {
                label(ui, "Folder");
                if ui
                    .button(format!("{}  Open Parent Folder", icon::ARROW_BEND_LEFT_UP))
                    .clicked()
                {
                    self.folder_nav = Some(FolderNav::Up);
                }
                ui.end_row();
            }
            actions::DELAY => {
                label(ui, "Delay");
                let mut ms = actions::int_setting(s, "delay", 1000).clamp(1, actions::MAX_DELAY_MS);
                if ui
                    .add(
                        egui::DragValue::new(&mut ms)
                            .range(1..=actions::MAX_DELAY_MS)
                            .suffix(" ms"),
                    )
                    .changed()
                {
                    actions::set_setting(s, "delay", json!(ms));
                }
                ui.end_row();
            }
            actions::SLEEP => {
                ui.label("");
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(
                            "Open Preferences to customize Sleep settings and select a \
                             screensaver image.",
                        )
                        .color(TEXT_DIM),
                    );
                    ui.add_space(4.0);
                    if ui.button("Open Preferences…").clicked() {
                        self.prefs
                            .open_devices(ui.ctx(), self.selected_device.as_deref());
                    }
                });
                ui.end_row();
            }
            _ => {}
        }
    }

    // ----- windows -------------------------------------------------------

    fn finish_edit(
        &mut self,
        ctx: &egui::Context,
        profile: &mut Profile,
        view: &mut View,
        original: &Profile,
        original_location: Location,
        group: Option<u64>,
    ) {
        if profile != original {
            profile.normalize_folders();
            if let Err(e) = self.history.record(
                original,
                profile,
                original_location,
                view.location(self.selected_key),
                group,
            ) {
                runtime::lock(&self.state).notify(e);
            }
        }
        if let Some(direction) = self.history_shortcut.take() {
            self.apply_history(ctx, profile, view, direction);
        }
    }

    fn apply_history(
        &mut self,
        ctx: &egui::Context,
        profile: &mut Profile,
        view: &mut View,
        direction: Direction,
    ) {
        match self.history.step(profile, direction) {
            Ok(Some((restored, location))) => {
                // Plugins keep their own copy of a key's settings; they hear
                // of the restored ones as of any other change.
                let restored_settings =
                    plugins::restored_settings(&runtime::lock(&self.state), profile, &restored);
                if let Some(host) = &self.host {
                    for (plugin, instance) in restored_settings {
                        host.send(&plugin, instance.event("didReceiveSettings"));
                    }
                }
                *profile = restored;
                // Input not saved yet belongs to the settings undo replaced.
                self.key_form = Default::default();
                view.page = location.page.min(profile.pages.len().saturating_sub(1));
                view.pinned = location.pinned;
                view.path = location.path;
                view.live.page = view.page + 1;
                self.selected_key = location.key.filter(|k| *k < profile.model().key_count());
                self.recording_hotkey = false;
                self.pending_paste = None;
                self.folder_nav = None;
                // Reopen the inspector from restored settings, even for the same UUID.
                if let Some(host) = &self.host {
                    host.close_inspector();
                }
                self.plugin_page_requested = None;
                self.plugin_page_area = None;
                self.mark_dirty(&profile.id);
                ctx.request_repaint();
            }
            Ok(None) => {}
            Err(e) => runtime::lock(&self.state).notify(e),
        }
    }

    /// Puts the key on the clipboard; returns whether it was copied.
    fn copy_key(
        &mut self,
        ctx: &egui::Context,
        profile: &Profile,
        page_id: &str,
        index: u8,
    ) -> bool {
        let Some(copy) = KeyClipboard::copy(profile, page_id, index) else {
            return false;
        };
        match copy.text() {
            Ok(text) => {
                ctx.copy_text(text);
                self.clipboard = Some(copy);
                true
            }
            Err(e) => {
                runtime::lock(&self.state).notify(e);
                false
            }
        }
    }

    fn key_command(
        &mut self,
        ctx: &egui::Context,
        profile: &mut Profile,
        page_id: &str,
        folder_depth: usize,
        command: KeyCommand,
    ) {
        if self.pending_paste.is_some() {
            return;
        }
        match command {
            KeyCommand::Copy(index) => {
                self.copy_key(ctx, profile, page_id, index);
            }
            KeyCommand::Cut(index) => {
                let removed = self.copy_key(ctx, profile, page_id, index)
                    && profile
                        .all_pages_mut()
                        .find(|p| p.id == page_id)
                        .is_some_and(|page| page.keys.remove(&index).is_some());
                if removed {
                    self.mark_dirty(&profile.id);
                }
            }
            KeyCommand::Paste(index, copy) => {
                let original = clipboard::page(profile, page_id).and_then(|p| p.keys.get(&index));
                if original.is_some_and(|k| k.action == actions::PARENT_FOLDER) {
                    return;
                }
                self.selected_key = Some(index);
                self.recording_hotkey = false;
                self.clipboard = Some((*copy).clone());
                if let Some(original) = original {
                    self.pending_paste = Some(PendingPaste {
                        profile: profile.id.clone(),
                        page: page_id.to_owned(),
                        index,
                        original: original.clone(),
                        clipboard: *copy,
                    });
                    ctx.request_repaint();
                } else {
                    match copy.paste(profile, page_id, index, folder_depth) {
                        Ok(()) => self.mark_dirty(&profile.id),
                        Err(e) => runtime::lock(&self.state).notify(e),
                    }
                }
            }
        }
    }

    fn request_folder_exit_reset(
        &mut self,
        ctx: &egui::Context,
        profile: &mut Profile,
        folder: &str,
    ) -> bool {
        if runtime::lock(&self.state)
            .settings
            .confirm_folder_auto_exit_reset
        {
            self.pending_folder_exit_reset = Some(FolderExitReset {
                profile: profile.id.clone(),
                folder: folder.to_owned(),
                dont_ask_again: false,
            });
            ctx.request_repaint();
            false
        } else {
            self.reset_folder_exit(profile, folder)
        }
    }

    fn reset_folder_exit(&mut self, profile: &mut Profile, folder: &str) -> bool {
        let changed = reset_folder_auto_exit(profile, folder);
        runtime::lock(&self.state).notify(if changed {
            "All actions now use the folder's Auto Exit settings."
        } else {
            "All actions already use the folder's Auto Exit settings."
        });
        changed
    }

    fn folder_exit_confirmation(
        &mut self,
        ctx: &egui::Context,
        profile: &mut Profile,
        view: &View,
    ) {
        let Some(mut pending) = self.pending_folder_exit_reset.take() else {
            return;
        };
        if pending.profile != profile.id
            || view.path.last() != Some(&pending.folder)
            || profile.folder(&pending.folder).is_none()
        {
            runtime::lock(&self.state).notify("Auto Exit reset cancelled: the folder changed");
            return;
        }
        let overrides = folder_exit_overrides(profile, &pending.folder);
        match folder_exit_reset_modal(ctx, &mut pending.dont_ask_again, overrides) {
            ResetDecision::Reset => {
                if pending.dont_ask_again {
                    let mut state = runtime::lock(&self.state);
                    state.settings.confirm_folder_auto_exit_reset = false;
                    state.save_settings();
                }
                if self.reset_folder_exit(profile, &pending.folder) {
                    self.mark_dirty(&profile.id);
                }
            }
            ResetDecision::Pending => self.pending_folder_exit_reset = Some(pending),
            ResetDecision::Cancel => {}
        }
    }

    fn paste_confirmation(&mut self, ctx: &egui::Context, profile: &mut Profile, view: &View) {
        let Some(pending) = self.pending_paste.take() else {
            return;
        };
        let page_id = view.page_id(profile);
        let page_id = page_id.as_str();
        if !pending.matches(profile, page_id) {
            runtime::lock(&self.state).notify("Paste cancelled: the destination changed");
            return;
        }
        let mut replace = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::new("replace-action")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.heading("Replace action?");
            ui.add_space(8.0);
            ui.label(format!(
                "Key {} already has an action. Are you sure you want to replace it?",
                usize::from(pending.index) + 1,
            ));
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                cancel = ui.button("Cancel").clicked();
                replace = ui.button("Replace").clicked();
            });
        });
        if replace {
            match pending
                .clipboard
                .paste(profile, &pending.page, pending.index, view.path.len())
            {
                Ok(()) => self.mark_dirty(&profile.id),
                Err(e) => runtime::lock(&self.state).notify(e),
            }
        } else if !cancel && !modal.should_close() {
            self.pending_paste = Some(pending);
        }
    }

    fn preferences(&mut self, ctx: &egui::Context, device: Option<&str>, kind: DeviceKind) {
        let mut env = prefs::Env {
            state: &self.state,
            runtime: &self.runtime,
            renderer: &mut self.renderer,
            device,
            kind,
            host: self.host.as_ref(),
            updater: &self.background.updater,
            plugin_updates: self.background.plugin_manager.updates(),
            video_setup: &mut self.video_setup,
        };
        self.prefs.show(ctx, &mut env);
        if std::mem::take(&mut self.prefs.find_missing) {
            self.find_missing(ctx);
        }
    }

    /// Opens the Marketplace window on the plugins that keys wait for.
    fn find_missing(&mut self, ctx: &egui::Context) {
        let manager = &self.background.plugin_manager;
        self.marketplace.open_missing(ctx, manager);
    }

    /// The "Turn on video import" window, and the video import it waits
    /// for.
    fn video_setup(&mut self, ctx: &egui::Context) {
        use crate::video_setup::{Event, Pending};
        let chosen = runtime::lock(&self.state).settings.ffmpeg_path.clone();
        match self.video_setup.show(ctx, chosen.as_deref()) {
            Some(Event::Import { pending, ffmpeg }) => {
                let Pending {
                    mut editor,
                    profile,
                } = *pending;
                if editor.upload_video(ctx, &profile, ffmpeg) {
                    self.image_editor = Some(editor);
                }
            }
            Some(Event::Choose(path)) => {
                let mut s = runtime::lock(&self.state);
                s.settings.ffmpeg_path = Some(path);
                s.save_settings();
            }
            None => {}
        }
    }

    fn rename_window(&mut self, ctx: &egui::Context) {
        let Some((id, mut name)) = self.rename.take() else {
            return;
        };
        let mut keep = true;
        let mut commit = false;
        egui::Window::new("Rename Profile")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(260.0));
                r.request_focus();
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    commit = true;
                }
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        commit = true;
                    }
                    if ui.button("Cancel").clicked()
                        || ui.input(|i| i.key_pressed(egui::Key::Escape))
                    {
                        keep = false;
                    }
                });
            });
        let trimmed = name.trim().chars().take(64).collect::<String>();
        if commit && !trimmed.is_empty() {
            if let Some(p) = runtime::lock(&self.state).profile_mut(&id) {
                p.name = trimmed;
            }
            self.mark_dirty(&id);
            keep = false;
        }
        if keep {
            self.rename = Some((id, name));
        }
    }

    /// Offers a newer release at the bottom of the window, and finishes an
    /// update the user started: Deckly starts the new version and quits.
    fn update_banner(&mut self, ctx: &egui::Context) {
        let updater = self.background.updater.clone();
        if let Some((release, finish)) = updater.take_ready() {
            match finish.start() {
                Ok(()) => self.background.send(Command::Quit),
                Err(e) => updater.fail(release, e),
            }
            return;
        }
        let status = updater.status();
        let skipped = runtime::lock(&self.state).settings.skipped_update.clone();
        let release = match &status {
            update::Status::Available(r) if r.version != skipped && !updater.dismissed() => r,
            update::Status::Downloading(r) => r,
            update::Status::InstallFailed(r, _) => r,
            _ => return,
        };
        let method = updater.method();
        let view = match &status {
            update::Status::Downloading(_) => BannerView::Downloading {
                latest: &release.version,
            },
            update::Status::InstallFailed(_, error) => BannerView::Failed {
                latest: &release.version,
                error,
            },
            _ => BannerView::Available {
                latest: &release.version,
                hint: match &method {
                    Method::Manual(hint) => Some(hint),
                    _ => None,
                },
            },
        };
        let max = (ctx.content_rect().width() - 64.0).clamp(240.0, 800.0);
        let mut click = None;
        egui::Area::new(egui::Id::new("update-banner"))
            .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -24.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(POPUP)
                    .stroke(Stroke::new(1.0, ACCENT))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        click = update_banner_body(ui, &view, max).click;
                    });
            });
        match click {
            Some(BannerButton::UpdateNow | BannerButton::TryAgain) => {
                updater.install(release.clone());
            }
            Some(BannerButton::WhatsNew) => {
                if let Err(e) = crate::os::open(&release.page()) {
                    runtime::lock(&self.state).notify(e);
                }
            }
            Some(BannerButton::Skip) => {
                let mut s = runtime::lock(&self.state);
                s.settings.skipped_update = release.version.clone();
                s.save_settings();
            }
            Some(BannerButton::Close) => updater.dismiss(),
            None => {}
        }
    }

    fn notice(&mut self, ctx: &egui::Context) {
        let mut s = runtime::lock(&self.state);
        let Some((text, at)) = s.notice.clone() else {
            return;
        };
        let left = NOTICE_TIME.saturating_sub(at.elapsed());
        if left.is_zero() {
            s.notice = None;
            // What waited for its turn can be shown now.
            ctx.request_repaint();
            return;
        }
        drop(s);
        let width = (ctx.content_rect().width() - 64.0).clamp(120.0, 440.0);
        egui::Area::new(egui::Id::new("notice"))
            .anchor(Align2::CENTER_TOP, vec2(0.0, 64.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(POPUP)
                    .stroke(Stroke::new(1.0, WARNING.gamma_multiply(0.6)))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        // Without a fixed width the anchored area shrinks to a narrow column.
                        ui.set_width(width);
                        ui.horizontal_top(|ui| {
                            ui.label(RichText::new(icon::WARNING).color(WARNING));
                            ui.add(egui::Label::new(RichText::new(&text).color(WARNING)).wrap());
                        });
                    });
            });
        ctx.request_repaint_after(left);
    }
}

/// A time to type. What is typed stays as it is until the field is left,
/// and counts as soon as it is a time.
fn duration_field(ui: &mut Ui, seconds: &mut u32, context: &str) {
    let id = ui.id().with(("timer-duration", context));
    let typed: Option<String> = ui.data(|d| d.get_temp(id));
    let mut text = typed.unwrap_or_else(|| timer::duration(*seconds));
    let wrong = timer::parse(&text).is_none();
    let mut edit = egui::TextEdit::singleline(&mut text)
        .id(id)
        .char_limit(24)
        .margin(egui::Margin::symmetric(10, 5))
        .horizontal_align(egui::Align::Center)
        .desired_width(110.0);
    if wrong {
        edit = edit.text_color(WARNING);
    }
    let response = ui.add(edit);
    if response.changed()
        && let Some(typed) = timer::parse(&text)
    {
        *seconds = typed;
    }
    if response.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, text));
    } else {
        ui.data_mut(|d| d.remove_temp::<String>(id));
    }
    if wrong {
        response.on_hover_text("Not a time from 0:01 to 99:59:59");
    }
}

/// What the update banner says, without the updater behind it.
enum BannerView<'a> {
    /// A newer release. `hint` says how to update when Deckly cannot do it
    /// itself; then there is no Update Now button.
    Available {
        latest: &'a str,
        hint: Option<&'a str>,
    },
    Downloading {
        latest: &'a str,
    },
    Failed {
        latest: &'a str,
        error: &'a str,
    },
}

impl BannerView<'_> {
    fn buttons(&self) -> &'static [BannerButton] {
        match self {
            BannerView::Available { hint: None, .. } => &[
                BannerButton::UpdateNow,
                BannerButton::WhatsNew,
                BannerButton::Skip,
                BannerButton::Close,
            ],
            BannerView::Available { hint: Some(_), .. } => &[
                BannerButton::WhatsNew,
                BannerButton::Skip,
                BannerButton::Close,
            ],
            BannerView::Failed { .. } => &[BannerButton::TryAgain, BannerButton::Close],
            BannerView::Downloading { .. } => &[],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BannerButton {
    UpdateNow,
    WhatsNew,
    Skip,
    TryAgain,
    Close,
}

/// Where the banner put its parts, and the button clicked this frame.
/// Only the layout tests look past `click`.
#[cfg_attr(not(test), allow(dead_code))]
struct BannerLayout {
    click: Option<BannerButton>,
    rows: BannerRows,
    message: Rect,
    buttons: Vec<(BannerButton, Rect)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BannerRows {
    /// The message on the left, the buttons on the right.
    One,
    /// The message, wrapped if it must, and the buttons below it.
    Two,
}

/// Space between the message and the buttons on one row.
const BANNER_GAP: f32 = 24.0;

/// Picks the rows and the width of the banner from the unwrapped widths of
/// its message, hint line and buttons: the banner is as wide as its content
/// and never wider than `max`.
fn banner_shape(max: f32, message: f32, hint: f32, buttons: f32) -> (BannerRows, f32) {
    let one_row = if buttons > 0.0 {
        message + BANNER_GAP + buttons
    } else {
        message
    };
    if one_row <= max {
        (BannerRows::One, one_row.max(hint).min(max))
    } else {
        (BannerRows::Two, message.max(hint).max(buttons).min(max))
    }
}

/// Draws the banner at most `max` points wide and returns what was clicked.
fn update_banner_body(ui: &mut Ui, view: &BannerView, max: f32) -> BannerLayout {
    let buttons = view.buttons();
    let hint = match view {
        BannerView::Available { hint, .. } => *hint,
        _ => None,
    };
    // Natural widths from an invisible pass, so the decision matches the
    // widgets exactly.
    let measure = |ui: &mut Ui, salt: &str, add: &mut dyn FnMut(&mut Ui)| {
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(salt)
                .layout(egui::Layout::left_to_right(egui::Align::Center))
                .sizing_pass()
                .invisible(),
        );
        add(&mut child);
        child.min_rect().width()
    };
    let message_width = measure(ui, "banner-message", &mut |ui| {
        banner_message(ui, view, false);
    });
    let hint_width = match hint {
        Some(hint) => measure(ui, "banner-hint", &mut |ui| {
            banner_hint(ui, hint, false);
        }),
        None => 0.0,
    };
    let buttons_width = if buttons.is_empty() {
        0.0
    } else {
        measure(ui, "banner-buttons", &mut |ui| {
            banner_buttons(ui, view, &mut Vec::new());
        })
    };
    let (rows, width) = banner_shape(max, message_width, hint_width, buttons_width);
    ui.set_width(width);
    let mut placed = Vec::new();
    let message = match rows {
        BannerRows::One => {
            ui.horizontal(|ui| {
                let message = banner_message(ui, view, false);
                if !buttons.is_empty() {
                    ui.add_space((ui.available_width() - buttons_width).max(BANNER_GAP));
                    banner_buttons(ui, view, &mut placed);
                }
                message
            })
            .inner
        }
        BannerRows::Two => {
            let message = ui.horizontal(|ui| banner_message(ui, view, true)).inner;
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                // Right-aligned like dialog buttons, while they fit one line.
                let free = ui.available_width() - buttons_width;
                if free > 0.0 {
                    ui.add_space(free);
                }
                banner_buttons(ui, view, &mut placed);
            });
            message
        }
    };
    if let Some(hint) = hint {
        ui.horizontal(|ui| banner_hint(ui, hint, true));
    }
    BannerLayout {
        click: placed
            .iter()
            .find(|(_, response)| response.clicked())
            .map(|(button, _)| *button),
        rows,
        message,
        buttons: placed
            .iter()
            .map(|(button, response)| (*button, response.rect))
            .collect(),
    }
}

/// The icon and the sentence; returns where the sentence went.
fn banner_message(ui: &mut Ui, view: &BannerView, wrap: bool) -> Rect {
    let text = match view {
        BannerView::Available { latest, .. } => {
            ui.label(RichText::new(icon::ARROW_CIRCLE_UP).color(ACCENT));
            RichText::new(format!(
                "Deckly {latest} is available. You have {}.",
                update::version_label()
            ))
        }
        BannerView::Downloading { latest } => {
            ui.add(egui::Spinner::new().color(ACCENT));
            RichText::new(format!("Downloading Deckly {latest}…"))
        }
        BannerView::Failed { latest, error } => {
            ui.label(RichText::new(icon::WARNING).color(WARNING));
            RichText::new(format!("Could not update to {latest}: {error}")).color(WARNING)
        }
    };
    let label = egui::Label::new(text);
    ui.add(if wrap { label.wrap() } else { label.extend() })
        .rect
}

fn banner_hint(ui: &mut Ui, hint: &str, wrap: bool) {
    ui.label(RichText::new(icon::INFO).color(TEXT_DIM));
    let label = egui::Label::new(RichText::new(hint).color(TEXT_DIM));
    ui.add(if wrap { label.wrap() } else { label.extend() });
}

fn banner_buttons(
    ui: &mut Ui,
    view: &BannerView,
    placed: &mut Vec<(BannerButton, egui::Response)>,
) {
    for &button in view.buttons() {
        let response = match button {
            BannerButton::UpdateNow => ui
                .add(
                    egui::Button::new(RichText::new("Update Now").color(Color32::WHITE))
                        .fill(ACCENT),
                )
                .on_hover_text(
                    "Download, install and restart Deckly. Your profiles stay as they are.",
                ),
            BannerButton::WhatsNew => ui.button("What's New"),
            BannerButton::Skip => ui.button("Skip This Version"),
            BannerButton::TryAgain => ui.button("Try Again"),
            BannerButton::Close => ui.button(icon::X).on_hover_text(match view {
                BannerView::Failed { .. } => "Close",
                _ => "Remind me later",
            }),
        };
        placed.push((button, response));
    }
}

impl eframe::App for App {
    /// Unlike `ui`, this also runs while the window is minimized.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.tick(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        // egui treats only minimized and covered windows as not visible, so
        // this runs for a hidden one too.
        if self.background.hidden.load(Ordering::Relaxed) {
            return;
        }
        let ctx = ui.ctx().clone();
        // By the second frame the first one is on the screen.
        if ctx.cumulative_frame_nr() < 2 {
            ctx.request_repaint();
        } else {
            self.background.raiser().shown();
        }
        self.plugin_page_area = None;
        // Set the owner before a selected key can request its settings page.
        if !self.owner_set
            && let Some(host) = &self.host
            && let Some(handle) = window_handle(frame)
        {
            host.set_owner_window(handle);
            self.owner_set = true;
        }
        {
            let s = runtime::lock(&self.state);
            self.renderer
                .title_defaults
                .clone_from(&s.settings.title_style);
            self.renderer.key_press = s.settings.key_press;
            self.renderer.marks.clone_from(&s.settings.feedback_marks);
        }
        let (device, profile_id) = self.resolve();
        let (mut profile, mut view) = {
            let s = runtime::lock(&self.state);
            match s.profile(&profile_id) {
                Some(p) => (
                    p.clone(),
                    View {
                        page: s.page(p),
                        pinned: self.pinned_view.as_deref() == Some(p.id.as_str()),
                        path: s.folder_path(p),
                        live: s.live(p),
                    },
                ),
                None => return,
            }
        };
        self.check_group(&mut profile, &view);
        let original = profile.clone();
        let original_location = view.location(self.selected_key);
        let (original_page, original_path) = (view.page, view.path.clone());

        let window = ui.available_rect_before_wrap();
        let max_list = (window.width() - MIN_CANVAS_WIDTH).clamp(LIST_WIDTH, MAX_LIST_WIDTH);
        let list_width = self.list_width.clamp(LIST_WIDTH, max_list);
        egui::Panel::right("actions")
            .exact_size(list_width)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(LIST))
            .show(ui, |ui| self.action_list(ui));
        // Canvas and inspector share the left column like a splitter: the
        // inspector keeps its share of the height when the window resizes,
        // and dragging the divider changes that share.
        let column = ui.available_rect_before_wrap();
        let max_inspector = (column.height() - MIN_CANVAS).max(MIN_INSPECTOR);
        let inspector_h =
            (column.height() * (1.0 - self.split)).clamp(MIN_INSPECTOR, max_inspector);
        egui::Panel::bottom("inspector")
            .resizable(false)
            .exact_size(inspector_h)
            .frame(egui::Frame::new().fill(CANVAS))
            .show(ui, |ui| self.inspector(ui, &mut profile, &view));
        let typing = ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Text(_)
                        | egui::Event::Paste(_)
                        | egui::Event::Key { pressed: true, .. }
                )
            })
        });
        let inspector_edit = (typing && profile != original)
            .then(|| ctx.memory(|m| m.focused()))
            .flatten()
            .map(|focus| {
                (
                    egui::Id::new((
                        &profile.id,
                        view.page,
                        &view.path,
                        self.selected_key,
                        self.group,
                        focus,
                    ))
                    .value(),
                    profile.clone(),
                )
            });
        egui::CentralPanel::no_frame().show(ui, |ui| {
            ui.painter()
                .rect_filled(ui.max_rect(), CornerRadius::ZERO, CANVAS);
            if self.group.is_some() {
                self.group_canvas(ui, &mut profile, &view);
            } else {
                self.canvas(ui, device.as_ref(), &mut profile, &mut view);
            }
        });
        let divider_y = column.bottom() - inspector_h;
        let handle = Rect::from_x_y_ranges(column.x_range(), divider_y - 4.0..=divider_y + 4.0);
        let resp = ui.interact(handle, ui.id().with("splitter"), Sense::drag());
        if resp.hovered() || resp.dragged() {
            ctx.set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
            && column.height() > 0.0
        {
            let h = (column.bottom() - pos.y).clamp(MIN_INSPECTOR, max_inspector);
            self.split = 1.0 - h / column.height();
        }
        // The action list's left edge works the same way.
        let edge_x = window.right() - list_width;
        let handle = Rect::from_x_y_ranges(edge_x - 4.0..=edge_x + 4.0, window.y_range());
        let resp = ui.interact(handle, ui.id().with("list-edge"), Sense::drag());
        if resp.hovered() || resp.dragged() {
            ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            self.list_width = (window.right() - pos.x).clamp(LIST_WIDTH, max_list);
        }

        if let Some(nav) = self.folder_nav.take() {
            match nav {
                FolderNav::Open(id) if view.path.len() < MAX_FOLDER_DEPTH => view.path.push(id),
                FolderNav::Open(_) => {}
                FolderNav::Up => {
                    view.path.pop();
                }
                FolderNav::Keep(n) => view.path.truncate(n),
            }
            self.selected_key = None;
            self.group = None;
            self.recording_hotkey = false;
        }

        self.paste_confirmation(&ctx, &mut profile, &view);
        self.folder_exit_confirmation(&ctx, &mut profile, &view);
        let wallpaper_edit = self.wallpaper_window(&ctx, &mut profile);
        // Showing the empty pinned actions is no edit.
        if profile.pinned.as_ref().is_some_and(|p| p.keys.is_empty()) {
            profile.pinned = None;
        }

        // Write the edited copy back. Profile switches made this frame
        // already changed which profile is current; only write if it still
        // exists.
        let group = inspector_edit
            .filter(|(_, edited)| edited == &profile)
            .map(|(id, _)| id)
            .or(wallpaper_edit);
        self.finish_edit(
            &ctx,
            &mut profile,
            &mut view,
            &original,
            original_location,
            group,
        );
        self.pinned_view = view.pinned.then(|| profile.id.clone());
        if profile != original || view.page != original_page || view.path != original_path {
            let mut s = runtime::lock(&self.state);
            if let Some(p) = s.profile_mut(&profile.id) {
                *p = profile.clone();
            }
            s.set_page(&profile.id, view.page);
            s.set_folder_path(&profile.id, view.path.clone());
            drop(s);
            let _ = self.runtime.send(Msg::Refresh);
        }

        self.plugin_settings_window(&ctx);
        if let Some(removal) = &mut self.removal
            && !removal.show(ui, &self.background.plugin_manager, true)
        {
            self.removal = None;
        }
        self.rename_window(&ctx);
        self.update_banner(&ctx);
        // News waits for its turn: the same check may have stopped a plugin,
        // and that must not disappear behind it.
        let quiet = runtime::lock(&self.state).notice.is_none();
        if quiet
            && let Some(host) = &self.host
            && let Some(news) = self.background.plugin_manager.updates().news(host)
        {
            runtime::lock(&self.state).notify(news);
        }
        self.notice(&ctx);
        // Windows of their own come last. New letters go to the window that
        // is drawn next, and eframe keeps those for this one to itself while
        // it is covered or on another workspace: the others would show gaps.
        self.preferences(
            &ctx,
            device.as_ref().map(|d| d.serial.as_str()),
            profile.device,
        );
        self.video_setup(&ctx);
        self.marketplace.show(&ctx, &self.state, &self.runtime);
        // Plugins dropped on the window are installed.
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| {
                    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or_default();
                    p.is_dir()
                        || ext.eq_ignore_ascii_case("decklyPlugin")
                        || ext.eq_ignore_ascii_case("streamDeckPlugin")
                        || ext.eq_ignore_ascii_case("zip")
                })
                .collect()
        });
        if !dropped.is_empty() {
            self.install(dropped);
        }
        // The settings window follows the selected key.
        if let Some(host) = &self.host {
            let selected = self.selected_key.and_then(|k| {
                let page_id = view.owner(&profile, k);
                let key = edited_key(&mut profile, &view, k, self.group)?;
                Some((edited_context(&page_id, k, self.group), key.action.clone()))
            });
            let stale_request = self
                .plugin_page_requested
                .as_ref()
                .is_some_and(|requested| Some(requested) != selected.as_ref());
            let stale_open = host.inspector().is_some_and(|open| {
                Some((open.context, open.action)) != selected
                    && (!INLINE_PLUGIN_PAGES || self.plugin_page_requested != selected)
            });
            if stale_request || stale_open {
                host.close_inspector();
                self.plugin_page_requested = None;
                self.plugin_page_area = None;
            }
        }
        if INLINE_PLUGIN_PAGES {
            self.place_plugin_page(&ctx);
        }
        self.save_pending(false);
        if !self.dirty.is_empty() {
            ctx.request_repaint_after(SAVE_DELAY);
        }
    }

    fn on_exit(&mut self) {
        self.save_pending(true);
        self.background.detach();
        if !self.background.closing_to_tray() {
            self.background.shutdown();
        } else if let Some(host) = &self.host {
            host.close_inspector();
        }
    }
}

/// One action in the list, dragged onto a key to place it.
fn action_row(
    ui: &mut Ui,
    uuid: &str,
    name: &str,
    tooltip: &str,
    draw_icon: impl FnOnce(&egui::Painter, Rect, Color32),
) {
    let id = egui::Id::new(("action", uuid));
    let resp = ui
        .dnd_drag_source(id, DragPayload::Action(uuid.to_owned()), |ui| {
            let (rect, resp) =
                ui.allocate_exact_size(vec2(ui.available_width(), ACTION_ROW), Sense::hover());
            let p = ui.painter();
            if resp.hovered() {
                p.rect_filled(rect, CornerRadius::ZERO, LIST_HOVER);
            }
            draw_icon(
                p,
                Rect::from_center_size(
                    pos2(rect.left() + 55.0, rect.center().y),
                    Vec2::splat(24.0),
                ),
                ITEM_ICON,
            );
            let color = if resp.hovered() { TEXT } else { TEXT_DIM };
            p.text(
                pos2(rect.left() + 76.0, rect.center().y),
                Align2::LEFT_CENTER,
                name,
                font(13.0),
                color,
            );
        })
        .response;
    if !tooltip.is_empty() {
        resp.on_hover_text(tooltip);
    }
}

/// A plugin image in the action list, tinted like the built-in icons; a
/// puzzle piece when the plugin has none.
fn draw_list_icon(p: &egui::Painter, rect: Rect, tex: Option<egui::TextureId>, tint: Color32) {
    match tex {
        Some(tex) => {
            p.image(
                tex,
                rect.round_to_pixels(p.pixels_per_point()),
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                tint,
            );
        }
        None => {
            p.text(
                rect.center(),
                Align2::CENTER_CENTER,
                icon::PUZZLE_PIECE,
                font(rect.height() * 0.8),
                tint,
            );
        }
    }
}

/// Plugin settings pages sit inside the inspector panel where the system
/// lets one process's window belong to another's (Windows).
// shortcut: macOS and Linux open them in a window of their own; embed them
// there too once the helper can follow the editor window on those systems.
const INLINE_PLUGIN_PAGES: bool = cfg!(windows);

/// Convert both edges to physical pixels so fractional scaling leaves no gap.
fn plugin_page_placement(area: Rect, inner: Rect, ppp: f32) -> Option<[i32; 4]> {
    let area = area.intersect(Rect::from_min_size(egui::Pos2::ZERO, inner.size()));
    if !area.is_positive() || !ppp.is_finite() || ppp <= 0.0 {
        return None;
    }
    let min = area.min * ppp;
    let max = area.max * ppp;
    let (x, y) = (min.x.round() as i32, min.y.round() as i32);
    let (w, h) = (max.x.round() as i32 - x, max.y.round() as i32 - y);
    (w > 0 && h > 0).then_some([x, y, w, h])
}

/// The editor window's native handle (a Windows HWND).
fn window_handle(frame: &eframe::Frame) -> Option<i64> {
    use eframe::egui_wgpu::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
    match frame.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as i64),
        _ => None,
    }
}

/// What the inspector shows for a plugin key.
struct PluginView {
    id: String,
    /// A Deckly plugin action's settings form.
    form: Option<Arc<deckly_plugin_host::proto::Form>>,
    /// Whether the plugin has settings of its own that Deckly draws.
    own_settings: bool,
    /// The labels of those this key waits for.
    missing: Vec<String>,
    name: String,
    action: String,
    tooltip: String,
    icon: Option<plugins::Image>,
    status: Status,
    official_only: bool,
    has_inspector: bool,
    instance: deckly_plugin_host::Instance,
}

/// The open settings window of a Deckly plugin.
struct PluginSettings {
    plugin: String,
    /// `globals_version` when the settings were read.
    version: u64,
    settings: serde_json::Value,
    /// The copy they were read for, and whether it may not have them.
    origin: Option<crate::secrets::Origin>,
    withheld: bool,
    form: crate::forms::FormState,
}

const OFFICIAL_ONLY: &str = "Works only in the official app";
const OFFICIAL_ONLY_WHY: &str = "This plugin checks that the official, signed Stream Deck \
    app started it, and turns itself off otherwise. Deckly does not work around that \
    check; only the plugin's author can change it.";

pub(crate) fn status_text(status: &Status) -> (String, Color32) {
    match status {
        Status::Running => ("Running".into(), TEXT_DIM),
        Status::Starting => ("Starting…".into(), TEXT_DIM),
        Status::Restarting(why) => (format!("Restarting: {why}"), WARNING),
        Status::Installing(what) => (format!("Installing {what}…"), TEXT_DIM),
        Status::Disabled => ("Turned off".into(), WARNING),
        Status::Blocked(why) => (format!("Blocked, its version was revoked: {why}"), WARNING),
        Status::Failed(why) => (format!("Not running: {why}"), WARNING),
    }
}

fn open_path(state: &Shared, path: &str) {
    if let Err(e) = crate::os::open(path) {
        runtime::lock(state).notify(e);
    }
}

/// The "T" button beside the title field. It opens the title's show,
/// position, size and colour, like the official app's. Editing makes the key
/// keep its own style; the reset button makes it follow the global style
/// again.
fn title_style_button(ui: &mut Ui, style: &mut Option<TitleStyle>, defaults: &TitleStyle) {
    let (rect, resp) = ui.allocate_exact_size(vec2(36.0, 24.0), Sense::click());
    let resp = resp.on_hover_text("Title style");
    // egui remembers one open popup at a time, and the font menu and the
    // colour picker inside are popups too, so this one keeps its own state.
    let open_id = resp.id.with("open");
    let mut open = ui.data(|d| d.get_temp::<bool>(open_id)).unwrap_or(false);
    if resp.clicked() {
        open = !open;
    }
    let lit = open || resp.hovered();
    let p = ui.painter();
    if lit {
        p.rect_filled(rect, CornerRadius::same(3), FIELD);
    }
    let color = if lit { TEXT } else { TEXT_DIM };
    let y = rect.center().y;
    p.text(
        pos2(rect.left() + 13.0, y),
        Align2::CENTER_CENTER,
        icon::TEXT_T,
        font(17.0),
        color,
    );
    p.text(
        pos2(rect.right() - 9.0, y),
        Align2::CENTER_CENTER,
        icon::CARET_DOWN,
        font(11.0),
        color,
    );

    let mut s = style.clone().unwrap_or_else(|| defaults.clone());
    let mut reset = false;
    let popup = egui::Popup::from_response(&resp)
        .open_bool(&mut open)
        // Clicks in the font menu and the colour picker must not close it.
        .close_behavior(egui::PopupCloseBehavior::IgnoreClicks)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(4.0)
        .frame(egui::Frame::popup(ui.style()).inner_margin(egui::Margin::same(12)));
    let shown = popup.show(|ui| {
        let size = prefs::TITLE_STYLE_SIZE + vec2(38.0, 0.0);
        let (area, _) = ui.allocate_exact_size(size, Sense::hover());
        prefs::title_style_controls(ui, area.min, &mut s);
        let r = Rect::from_min_size(area.min + vec2(228.0, 0.0), Vec2::splat(24.0));
        ui.painter().rect_stroke(
            r,
            CornerRadius::same(3),
            Stroke::new(1.0, PREF_SEGMENT),
            egui::StrokeKind::Inside,
        );
        reset = prefs::icon_button(ui, r, icon::ARROW_COUNTER_CLOCKWISE, style.is_some())
            .on_hover_text("Use the global title style from Preferences")
            .clicked();
    });
    // Close on a click in the window itself, not in this or another popup.
    if shown.is_some()
        && !resp.clicked()
        && let Some(pos) = ui.input(|i| {
            i.pointer
                .any_click()
                .then(|| i.pointer.interact_pos())
                .flatten()
        })
        && ui
            .ctx()
            .layer_id_at(pos)
            .is_none_or(|l| matches!(l.order, egui::Order::Background | egui::Order::Middle))
    {
        open = false;
    }
    ui.data_mut(|d| d.insert_temp(open_id, open));

    if reset {
        *style = None;
    } else if s != *style.as_ref().unwrap_or(defaults) {
        *style = Some(s);
    }
}

/// The folder's Exit key controls the default for every action in it.
fn parent_auto_exit_rows(ui: &mut Ui, setting: &mut Option<AutoExit>) -> bool {
    let mut value = setting.unwrap_or_default();
    let before = value;
    let mut reset = false;
    ui.label(RichText::new("Auto Exit").color(TEXT_DIM));
    ui.horizontal(|ui| {
        auto_exit_toggle(ui, &mut value.enabled)
            .on_hover_text("Return to the parent folder after executing an action in this folder");
        reset = icon_button(
            ui,
            icon::ARROW_COUNTER_CLOCKWISE,
            "Reset all actions to folder Auto Exit settings",
        )
        .clicked();
    });
    ui.end_row();
    auto_exit_delay_row(ui, &mut value);
    if value != before {
        *setting = Some(value);
    }
    reset
}

fn folder_exit_overrides(profile: &Profile, folder: &str) -> usize {
    profile.folder(folder).map_or(0, |folder| {
        folder
            .keys
            .values()
            .filter(|key| key.action != actions::PARENT_FOLDER && key.auto_exit.is_some())
            .count()
    })
}

fn folder_exit_reset_modal(
    ctx: &egui::Context,
    dont_ask_again: &mut bool,
    overrides: usize,
) -> ResetDecision {
    let mut decision = ResetDecision::Pending;
    let modal = egui::Modal::new(egui::Id::new("reset-folder-auto-exit")).show(ctx, |ui| {
        ui.set_width(360.0);
        ui.heading("Reset Auto Exit settings?");
        ui.add_space(8.0);
        if overrides == 0 {
            ui.label("All actions in this folder already follow its Auto Exit settings.");
        } else {
            ui.label("This replaces the individual Auto Exit settings of actions in this folder with the folder's settings.");
        }
        ui.add_space(8.0);
        ui.checkbox(dont_ask_again, "Don't ask me again");
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if ui.button("Cancel").clicked() {
                decision = ResetDecision::Cancel;
            }
            if ui.button("Reset").clicked() {
                decision = ResetDecision::Reset;
            }
        });
    });
    if decision == ResetDecision::Pending && modal.should_close() {
        ResetDecision::Cancel
    } else {
        decision
    }
}

fn reset_folder_auto_exit(profile: &mut Profile, folder: &str) -> bool {
    let Some(folder) = profile.folder_mut(folder) else {
        return false;
    };
    let mut changed = false;
    for key in folder
        .keys
        .values_mut()
        .filter(|key| key.action != actions::PARENT_FOLDER)
    {
        changed |= key.auto_exit.take().is_some();
    }
    changed
}

/// The modes of protection against accidental presses, in the order the
/// popup lists them: their name, short name and what each does.
const PROTECT_MODES: [(Option<Protection>, &str, &str, &str); 4] = [
    (
        Some(Protection::Hold {
            ms: Protection::HOLD_DEFAULT_MS,
        }),
        "Hold to run (recommended)",
        "Hold",
        "Runs once the key is held this long; letting go earlier does nothing.",
    ),
    (
        Some(Protection::Twice {
            ms: Protection::WINDOW_DEFAULT_MS,
        }),
        "Press twice",
        "Twice",
        "The first press arms the key; a second press within this time runs it.",
    ),
    (
        Some(Protection::Confirm {
            ms: Protection::TIMEOUT_DEFAULT_MS,
            shuffle: false,
        }),
        "Confirm screen",
        "Confirm",
        "Asks Yes or No on the device; it closes by itself after this time.",
    ),
    (None, "Off", "", "The action runs on a plain press."),
];

/// Which entry of [`PROTECT_MODES`] a setting is.
fn protect_mode(setting: Option<Protection>) -> usize {
    match setting {
        Some(Protection::Hold { .. }) => 0,
        Some(Protection::Twice { .. }) => 1,
        Some(Protection::Confirm { .. }) => 2,
        None => 3,
    }
}

/// The most of a plugin's name shown on a button or in a notice.
const MAX_SHOWN_NAME: usize = 24;

fn short_name(name: &str) -> String {
    if name.chars().count() <= MAX_SHOWN_NAME {
        return name.to_owned();
    }
    let start: String = name.chars().take(MAX_SHOWN_NAME - 1).collect();
    format!("{}…", start.trim_end())
}

/// Opens the settings all keys of a plugin share. Only the gear where the
/// header has no room for the name.
fn own_settings_button(ui: &mut Ui, plugin: &str) -> bool {
    let full = format!("{}  {} Settings", icon::GEAR_SIX, short_name(plugin));
    let wide = ui
        .painter()
        .layout_no_wrap(full.clone(), font(13.0), TEXT)
        .size()
        .x;
    let text = if ui.available_width() >= wide + 24.0 {
        full
    } else {
        icon::GEAR_SIX.to_owned()
    };
    ui.button(text)
        .on_hover_text(format!(
            "The settings all keys of {} share",
            short_name(plugin)
        ))
        .clicked()
}

/// Says over a key's form that its plugin still needs settings of its own,
/// and which; true when the user wants to enter them.
fn setup_notice(ui: &mut Ui, plugin: &str, missing: &[String]) -> bool {
    const NAMED: usize = 3;
    let mut needs = missing
        .iter()
        .take(NAMED)
        .map(|label| short_name(label))
        .collect::<Vec<_>>()
        .join(", ");
    if missing.len() > NAMED {
        needs.push_str(&format!(" and {} more", missing.len() - NAMED));
    }
    egui::Frame::new()
        .fill(WARNING.gamma_multiply(0.12))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    let title = format!("{} is not set up yet", short_name(plugin));
                    ui.label(RichText::new(title).strong().color(WARNING));
                    ui.label(format!("Still needed: {needs}"));
                });
                ui.add_space(20.0);
                let set_up = RichText::new("Set Up…").color(Color32::WHITE);
                ui.add(egui::Button::new(set_up).fill(ACCENT)).clicked()
            })
            .inner
        })
        .inner
}

/// The quiet shield of the key form. Off it is a dim icon; on, an amber
/// shield with the mode's short name. Its popup holds the settings.
fn protect_button(ui: &mut Ui, setting: &mut Option<Protection>) {
    let (_, _, short, _) = PROTECT_MODES[protect_mode(*setting)];
    let text = match setting {
        Some(_) => RichText::new(format!("{}  {short}", icon::SHIELD_CHECK)).color(WARNING),
        None => RichText::new(icon::SHIELD).size(17.0).color(TEXT_DIM),
    };
    let resp = ui
        .add(egui::Button::new(text).frame(false))
        .on_hover_text("Protect from accidental presses");
    egui::Popup::from_toggle_button_response(&resp)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(4.0)
        .frame(egui::Frame::popup(ui.style()).inner_margin(egui::Margin::same(14)))
        .show(|ui| {
            ui.set_width(270.0);
            ui.label(RichText::new("Protect from accidental presses").font(bold(13.0)));
            ui.separator();
            protect_controls(ui, setting);
        });
}

/// The settings of a key's protection: a mode, its time, and what it does.
fn protect_controls(ui: &mut Ui, setting: &mut Option<Protection>) {
    let current = protect_mode(*setting);
    for (i, (mode, name, _, _)) in PROTECT_MODES.iter().enumerate() {
        if ui.radio(i == current, *name).clicked() && i != current {
            *setting = *mode;
        }
    }
    if let Some(protect) = setting {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let label = match protect {
                Protection::Hold { .. } => "Hold for",
                Protection::Twice { .. } => "Second press within",
                Protection::Confirm { .. } => "Closes after",
            };
            ui.label(RichText::new(label).color(TEXT_DIM));
            let (min, max) = protect.range();
            let mut seconds = protect.ms() as f32 / 1000.0;
            let changed = ui
                .add(
                    egui::DragValue::new(&mut seconds)
                        .range(min as f32 / 1000.0..=max as f32 / 1000.0)
                        .speed(0.05)
                        .fixed_decimals(1)
                        .suffix(" s"),
                )
                .changed();
            if changed {
                *protect = protect.with_ms((seconds * 1000.0).round() as u32);
            }
        });
    }
    if let Some(Protection::Confirm { shuffle, .. }) = setting {
        ui.checkbox(shuffle, "Shuffle button positions")
            .on_hover_text("Place Yes, No and Back anew each time the screen opens");
    }
    ui.add_space(6.0);
    let (_, _, _, what) = PROTECT_MODES[protect_mode(*setting)];
    ui.label(RichText::new(what).small().color(TEXT_DIM));
}

/// Marks a protected key in the editor's grid.
/// Marks a pinned key shown on a page that has no key of its own there.
fn pin_badge(painter: &egui::Painter, key: Rect) {
    let radius = (key.width() * 0.12).clamp(7.0, 11.0);
    let center = pos2(key.left() + radius + 3.0, key.top() + radius + 3.0);
    painter.circle_filled(center, radius, Color32::from_black_alpha(200));
    painter.text(
        center,
        Align2::CENTER_CENTER,
        icon::PUSH_PIN,
        font(radius * 1.3),
        TEXT,
    );
}

fn protect_badge(painter: &egui::Painter, key: Rect) {
    let radius = (key.width() * 0.12).clamp(7.0, 11.0);
    let center = pos2(key.right() - radius - 3.0, key.top() + radius + 3.0);
    painter.circle_filled(center, radius, Color32::from_black_alpha(200));
    painter.text(
        center,
        Align2::CENTER_CENTER,
        icon::SHIELD_CHECK,
        font(radius * 1.3),
        WARNING,
    );
}

/// An individual action can follow its folder, opt out, or use its own delay.
fn folder_exit_button(ui: &mut Ui, setting: &mut Option<AutoExit>, inherited: AutoExit) {
    let response = icon_button(ui, icon::ARROW_BEND_LEFT_UP, "Folder Exit");
    egui::Popup::from_toggle_button_response(&response)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(4.0)
        .frame(egui::Frame::popup(ui.style()).inner_margin(egui::Margin::same(14)))
        .show(|ui| {
            ui.set_width(240.0);
            ui.label(RichText::new("Folder Exit").font(bold(13.0)));
            ui.separator();
            let mut follow = setting.is_none();
            if ui.checkbox(&mut follow, "Follow folder settings").changed() {
                *setting = (!follow).then_some(inherited);
            }
            ui.add_space(4.0);
            let mut value = setting.unwrap_or(inherited);
            let before = value;
            ui.add_enabled_ui(!follow, |ui| {
                egui::Grid::new("action-auto-exit")
                    .num_columns(2)
                    .spacing(vec2(14.0, 10.0))
                    .show(ui, |ui| {
                        ui.label(RichText::new("Auto Exit").color(TEXT_DIM));
                        auto_exit_toggle(ui, &mut value.enabled);
                        ui.end_row();
                        auto_exit_delay_row(ui, &mut value);
                    });
            });
            if !follow && value != before {
                *setting = Some(value);
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new("Returns one folder up after this action is executed.")
                    .small()
                    .color(TEXT_DIM),
            );
        });
}

fn auto_exit_delay_row(ui: &mut Ui, value: &mut AutoExit) {
    ui.label(RichText::new("Exit after").color(TEXT_DIM));
    ui.add_enabled(
        value.enabled,
        egui::DragValue::new(&mut value.delay)
            .range(0..=AutoExit::MAX_DELAY)
            .suffix(" s"),
    )
    .on_hover_text("0 seconds returns immediately after executing the action");
    ui.end_row();
}

/// A drawn switch, matching the switches in Preferences.
fn auto_exit_toggle(ui: &mut Ui, value: &mut bool) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(vec2(30.0, 20.0), Sense::click());
    if response.clicked() {
        *value = !*value;
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Checkbox,
            ui.is_enabled(),
            *value,
            "Auto Exit",
        )
    });
    let t = ui.ctx().animate_bool(response.id, *value);
    let track = Rect::from_center_size(rect.center(), vec2(30.0, 16.0));
    ui.painter().rect_filled(
        track,
        CornerRadius::same(8),
        PREF_SEGMENT.lerp_to_gamma(PREF_CHECK, t),
    );
    let x = egui::lerp(track.left() + 8.0..=track.right() - 8.0, t);
    ui.painter()
        .circle_filled(pos2(x, track.center().y), 6.0, TEXT);
    response
}

/// Puts a copied action in the open group: after the selected row, or in
/// the selected Key Logic slot in place of what it holds.
fn paste_member(key: &mut KeyConfig, group: &mut GroupEdit, copy: &KeyClipboard) {
    let Some(member) = copy.key().filter(|m| key.can_hold(&m.action)).cloned() else {
        return;
    };
    let logic = key.action == actions::KEY_LOGIC;
    let Some(list) = key.groups.get_mut(group.list) else {
        return;
    };
    if logic {
        if group.member.is_some() {
            *list = vec![member];
        }
    } else if list.len() < MAX_GROUP_ACTIONS {
        let at = group.member.map_or(list.len(), |m| m + 1).min(list.len());
        list.insert(at, member);
        group.member = Some(at);
    }
}

/// A new key or group member with an action's default settings.
fn new_key(uuid: &str) -> KeyConfig {
    match actions::find(uuid) {
        Some(def) => actions::new_key(def),
        None => KeyConfig::new(uuid, json!({})),
    }
}

/// What the inspector edits: the action selected in the open group, else the
/// key itself. `None` for an empty Key Logic slot.
fn edited_key<'a>(
    profile: &'a mut Profile,
    view: &View,
    index: u8,
    group: Option<GroupEdit>,
) -> Option<&'a mut KeyConfig> {
    let key = view.key_mut(profile, index)?;
    match group {
        Some(GroupEdit {
            list,
            member: Some(member),
        }) => key.groups.get_mut(list)?.get_mut(member),
        _ => Some(key),
    }
}

fn edited_context(page: &str, index: u8, group: Option<GroupEdit>) -> String {
    match group {
        Some(GroupEdit {
            list,
            member: Some(member),
        }) => plugins::member_context(page, index, list, member),
        _ => plugins::context(page, index),
    }
}

fn icon_button(ui: &mut Ui, glyph: &str, tip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
    let color = if resp.hovered() { TEXT } else { TEXT_DIM };
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        glyph,
        font(17.0),
        color,
    );
    resp.on_hover_text(tip)
}

/// The clock button of an action in a Multi Action and its popup.
fn delays_button(ui: &mut Ui, delays: &mut Option<ActionDelays>) {
    let resp = icon_button(ui, icon::CLOCK_COUNTDOWN, "Customize delays");
    let popup = egui::Popup::from_toggle_button_response(&resp)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(4.0)
        .frame(egui::Frame::popup(ui.style()).inner_margin(egui::Margin::same(14)));
    let mut d = delays.unwrap_or_default();
    let mut reset = false;
    popup.show(|ui| {
        ui.set_width(270.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Custom action delays").font(bold(13.0)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                reset = icon_button(
                    ui,
                    icon::ARROW_COUNTER_CLOCKWISE,
                    "Revert delays to defaults",
                )
                .clicked();
            });
        });
        ui.separator();
        ui.add_space(4.0);
        let row = |ui: &mut Ui, left: &str, right: &str, tip: &str, value: &mut u32| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{left} {} {right}", icon::DOTS_THREE)).color(TEXT_DIM),
                )
                .on_hover_text(tip);
                ui.spacing_mut().slider_width = 120.0;
                ui.add(
                    egui::Slider::new(value, ActionDelays::MIN..=ActionDelays::MAX)
                        .show_value(false),
                );
                ui.add(
                    egui::DragValue::new(value)
                        .range(ActionDelays::MIN..=ActionDelays::MAX)
                        .suffix(" ms"),
                );
            });
        };
        row(
            ui,
            icon::ARROW_LINE_DOWN,
            icon::ARROW_LINE_UP,
            "From the virtual key press to its release",
            &mut d.press,
        );
        row(
            ui,
            icon::NUMBER_SQUARE_ONE,
            icon::NUMBER_SQUARE_TWO,
            "From this action to the next one",
            &mut d.next,
        );
    });
    if reset {
        *delays = None;
    } else if d != delays.unwrap_or_default() {
        *delays = Some(d);
    }
}

/// A row of dots under a key's picture, one for each state of its action, to
/// pick the one to edit. More than fit go on in the next row.
fn state_dots(ui: &mut Ui, width: f32, names: &[String], state: usize) -> Option<usize> {
    const STEP: f32 = 16.0;
    let mut picked = None;
    let in_row = ((width / STEP) as usize).max(1);
    for (row, names) in names.chunks(in_row).enumerate() {
        let (area, _) = ui.allocate_exact_size(vec2(width, STEP), Sense::hover());
        let left = area.center().x - names.len() as f32 * STEP / 2.0;
        for (i, name) in names.iter().enumerate() {
            let index = row * in_row + i;
            let rect =
                Rect::from_min_size(pos2(left + i as f32 * STEP, area.top()), Vec2::splat(STEP));
            let id = ui.id().with(("state-dot", index));
            let dot = ui.interact(rect, id, Sense::click()).on_hover_text(name);
            let on = index == state;
            dot.widget_info(|| {
                egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, on, name)
            });
            let color = if on || dot.hovered() { TEXT } else { TEXT_DIM };
            let center = rect.center();
            // Not the icon set's radio button: its dot is lost at this size,
            // and a glyph sits up to a pixel beside the dot.
            ui.painter()
                .circle_stroke(center, 5.5, egui::Stroke::new(1.2, color));
            if on {
                ui.painter().circle_filled(center, 3.0, color);
            }
            if dot.clicked() {
                picked = Some(index);
            }
        }
    }
    picked
}

/// Whether the states share a title, or each has its own.
fn link_titles_button(ui: &mut Ui, key: &mut KeyConfig, state: usize, states: usize) {
    let (glyph, tip) = if key.titles_linked() {
        (
            icon::LINK_SIMPLE,
            "One title for all states. Click for one each.",
        )
    } else {
        (
            icon::LINK_SIMPLE_BREAK,
            "Each state has its own title. Click to use this one for all.",
        )
    };
    if icon_button(ui, glyph, tip).clicked() {
        if key.titles_linked() {
            key.unlink_titles(states);
        } else {
            key.link_titles(state);
        }
    }
}

/// Picks the state a many-state plugin action asks for in its Multi Action.
fn desired_state_row(ui: &mut Ui, key: &mut KeyConfig, states: &[String]) {
    if states.len() < 2 {
        return;
    }
    ui.label(RichText::new("State").color(TEXT_DIM));
    ui.horizontal_wrapped(|ui| {
        for (state, name) in (0..=u8::MAX).zip(states) {
            let on = key.desired_state.unwrap_or(0) == state;
            if ui.selectable_label(on, name).clicked() {
                key.desired_state = Some(state);
            }
        }
    });
    ui.end_row();
}

fn hint(ui: &mut Ui, text: &str) {
    ui.centered_and_justified(|ui| {
        ui.label(RichText::new(text).font(bold(12.0)).color(TEXT_DIM));
    });
}

fn clipboard_events(ctx: &egui::Context, enabled: bool) -> Vec<egui::Event> {
    if !enabled {
        return Vec::new();
    }
    ctx.input_mut(|i| {
        let mut events = Vec::new();
        i.events.retain(|event| {
            if matches!(
                event,
                egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_)
            ) {
                events.push(event.clone());
                false
            } else {
                true
            }
        });
        events
    })
}

/// Returns `Some(Some(hotkey))` when a combination was pressed,
/// `Some(None)` when recording was cancelled with Esc, `None` otherwise.
///
/// Ctrl, Shift, Alt and Super on their own do not finish the recording:
/// egui reports them as key presses too, and they only become part of the
/// combination once the main key is pressed while they are held.
pub(crate) fn capture_hotkey(ctx: &egui::Context) -> Option<Option<Hotkey>> {
    ctx.input(|i| hotkey_from_events(&i.events))
}

/// Whether `key` is a modifier key itself rather than a key it modifies.
fn is_modifier_key(key: egui::Key) -> bool {
    use egui::Key;
    matches!(
        key,
        Key::ShiftLeft
            | Key::ShiftRight
            | Key::ControlLeft
            | Key::ControlRight
            | Key::AltLeft
            | Key::AltRight
            | Key::SuperLeft
            | Key::SuperRight
    )
}

fn hotkey_from_events(events: &[egui::Event]) -> Option<Option<Hotkey>> {
    events.iter().find_map(|e| match e {
        egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } if !is_modifier_key(*key) => {
            if *key == egui::Key::Escape && modifiers.is_none() {
                return Some(None);
            }
            Some(Some(Hotkey {
                ctrl: modifiers.ctrl,
                shift: modifiers.shift,
                alt: modifiers.alt,
                // `command` is Ctrl on Windows/Linux; only `mac_cmd` is ⌘.
                meta: modifiers.mac_cmd,
                key: key.name().to_owned(),
            }))
        }
        _ => None,
    })
}

/// The entry of Switch Profile that names no profile.
const NEXT_PROFILE: &str = "Next Profile";

fn weak_note(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).weak()).wrap());
}

/// Another target: what was known of the application chosen before is wrong.
fn set_open_path(s: &mut Value, path: &str) {
    actions::set_setting(s, "path", json!(path));
    actions::set_setting(s, "application_name", json!(""));
    actions::set_setting(s, "app", json!(""));
}

/// What an Open key does with an application that runs already.
fn running_rows(ui: &mut Ui, s: &mut Value, protected: bool, label: &dyn Fn(&mut Ui, &str)) {
    label(ui, "If running");
    ui.vertical(|ui| {
        let mut front = actions::bool_setting(s, "front");
        if ui.checkbox(&mut front, "Bring to front").changed() {
            actions::set_setting(s, "front", json!(front));
        }
        if let Some(note) = crate::os::close::front_note().filter(|_| front) {
            weak_note(ui, note);
        }
    });
    ui.end_row();
    label(ui, "Long press");
    ui.vertical(|ui| {
        let current = LongPress::of(s);
        egui::ComboBox::from_id_salt("open-long-press")
            .selected_text(current.label())
            .width(260.0)
            .show_ui(ui, |ui| {
                for choice in LongPress::ALL {
                    if ui
                        .selectable_label(choice == current, choice.label())
                        .clicked()
                    {
                        actions::set_setting(s, "long_press", json!(choice.id()));
                    }
                }
            });
        if current != LongPress::Nothing && protected {
            weak_note(
                ui,
                "A protected key only opens: holding it is its own gesture.",
            );
        }
        match current {
            LongPress::Nothing => {}
            LongPress::Quit => weak_note(ui, crate::os::close::note()),
            LongPress::ForceQuit => weak_note(
                ui,
                "Ended at once, without asking: anything not saved in it is lost.",
            ),
        }
    });
    ui.end_row();
}

fn media_option(ui: &mut Ui, key: MediaKey, current: MediaKey, macos: bool) -> egui::Response {
    ui.add_enabled(
        !(macos && key == MediaKey::Stop),
        egui::Button::selectable(key == current, key.label()),
    )
}

#[test]
fn only_stop_is_disabled_on_macos_even_when_imported() {
    let mut output = egui::Context::default().run_ui(Default::default(), |ui| {
        for current in [MediaKey::PlayPause, MediaKey::Stop] {
            for key in MediaKey::ALL {
                assert_eq!(
                    media_option(ui, key, current, true).enabled(),
                    key != MediaKey::Stop
                );
                assert!(media_option(ui, key, current, false).enabled());
            }
        }
    });
    output.textures_delta.clear();
}

#[cfg(test)]
mod capture_hotkey_tests {
    use super::*;
    use egui::{Event, Key, Modifiers};

    fn press(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn modifiers_alone_do_not_finish_the_recording() {
        let ctrl = Modifiers::CTRL;
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        assert_eq!(hotkey_from_events(&[press(Key::ControlLeft, ctrl)]), None);
        assert_eq!(
            hotkey_from_events(&[press(Key::ShiftRight, ctrl_shift)]),
            None
        );
    }

    #[test]
    fn ctrl_shift_r_pressed_in_order_is_recorded_whole() {
        let ctrl = Modifiers::CTRL;
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        // Ctrl, Shift and R all arrive within the same frame.
        let events = [
            press(Key::ControlLeft, ctrl),
            press(Key::ShiftLeft, ctrl_shift),
            press(Key::R, ctrl_shift),
        ];
        let got = hotkey_from_events(&events).flatten();
        assert_eq!(
            got,
            Some(Hotkey {
                ctrl: true,
                shift: true,
                key: "R".into(),
                ..Hotkey::default()
            })
        );
    }

    #[test]
    fn plain_escape_cancels() {
        assert_eq!(
            hotkey_from_events(&[press(Key::Escape, Modifiers::NONE)]),
            Some(None)
        );
    }
}

#[cfg(test)]
mod tray_tests {
    use super::clipboard_tests::editor;
    use super::*;
    use eframe::egui::{ViewportCommand, ViewportEvent, ViewportId};

    /// Runs what eframe runs for a hidden window: `tick`, without any ui.
    fn pass(app: &mut App, ctx: &egui::Context, close: bool) -> Vec<ViewportCommand> {
        let mut input = egui::RawInput::default();
        if close && let Some(root) = input.viewports.get_mut(&ViewportId::ROOT) {
            root.events.push(ViewportEvent::Close);
        }
        ctx.run_logic(&input, |ctx| app.tick(ctx))
            .viewport_commands
            .remove(&ViewportId::ROOT)
            .unwrap_or_default()
    }

    fn tray_editor(reopens_window: bool) -> App {
        App {
            background: Background::idle(reopens_window),
            close_to_tray: true,
            ..editor()
        }
    }

    #[test]
    fn closing_hides_the_window_and_what_floats_over_it() {
        let ctx = egui::Context::default();
        let mut app = tray_editor(false);
        app.prefs.open(&ctx, None);
        app.marketplace.open(&ctx, &app.background.plugin_manager);
        let commands = pass(&mut app, &ctx, true);
        assert!(!app.marketplace.is_open());
        assert!(commands.contains(&ViewportCommand::CancelClose));
        assert!(commands.contains(&ViewportCommand::Visible(false)));
        assert!(app.background.hidden.load(Ordering::Relaxed));
        assert!(!app.prefs.is_open());
    }

    #[test]
    fn closing_quits_without_a_tray() {
        let ctx = egui::Context::default();
        let mut app = editor();
        assert!(pass(&mut app, &ctx, true).is_empty());
        assert!(!app.background.closing_to_tray());
    }

    #[test]
    fn closing_really_closes_where_the_window_cannot_hide() {
        let ctx = egui::Context::default();
        let mut app = tray_editor(true);
        assert!(pass(&mut app, &ctx, true).is_empty());
        assert!(app.background.closing_to_tray());
        assert!(!app.background.hidden.load(Ordering::Relaxed));
    }

    #[test]
    fn quit_right_after_closing_still_quits() {
        let ctx = egui::Context::default();
        let mut app = tray_editor(true);
        app.background.send(Command::Quit);
        assert!(pass(&mut app, &ctx, true).contains(&ViewportCommand::Close));
        assert!(!app.background.closing_to_tray());
    }

    #[test]
    fn show_brings_a_hidden_or_minimized_window_back() {
        let ctx = egui::Context::default();
        let mut app = tray_editor(false);
        pass(&mut app, &ctx, true);
        app.background.send(Command::Show);
        let commands = pass(&mut app, &ctx, false);
        assert!(commands.contains(&ViewportCommand::Visible(true)));
        assert!(commands.contains(&ViewportCommand::Minimized(false)));
        assert!(commands.contains(&ViewportCommand::Focus));
        assert!(!app.background.hidden.load(Ordering::Relaxed));
        assert!(!app.prefs.is_open());
    }

    #[test]
    fn preferences_from_the_tray_show_the_hidden_window_too() {
        let ctx = egui::Context::default();
        let mut app = tray_editor(false);
        pass(&mut app, &ctx, true);
        app.background.send(Command::Preferences);
        let commands = pass(&mut app, &ctx, false);
        assert!(commands.contains(&ViewportCommand::Visible(true)));
        assert!(!app.background.hidden.load(Ordering::Relaxed));
        pass(&mut app, &ctx, false);
        assert!(app.prefs.is_open());
    }

    #[test]
    fn a_link_shows_the_hidden_window_and_then_the_marketplace() {
        let ctx = egui::Context::default();
        let mut app = tray_editor(false);
        pass(&mut app, &ctx, true);
        let link = Link::Plugin("com.example.a".into());
        app.background.send(Command::Link(link.clone()));
        let commands = pass(&mut app, &ctx, false);
        assert!(commands.contains(&ViewportCommand::Visible(true)));
        assert!(!app.marketplace.is_open());
        pass(&mut app, &ctx, false);
        assert!(app.marketplace.is_open());
        // Closing again cancels one that is on its way.
        app.background.send(Command::Link(link));
        pass(&mut app, &ctx, false);
        pass(&mut app, &ctx, true);
        pass(&mut app, &ctx, false);
        assert!(!app.marketplace.is_open());
    }

    #[test]
    fn a_bad_link_only_says_so() {
        let ctx = egui::Context::default();
        let mut app = tray_editor(false);
        app.background.send(Command::Link(Link::Bad));
        pass(&mut app, &ctx, false);
        pass(&mut app, &ctx, false);
        assert!(!app.marketplace.is_open());
        let notice = runtime::lock(&app.state).notice.clone();
        assert_eq!(notice.unwrap().0, crate::link::BAD_LINK);
    }

    /// Clicking Preferences in the tray with the window hidden crashed:
    /// `ui` follows `tick` in the same pass, and in a hidden window's pass
    /// eframe cannot create a window, so it never calls the viewport's
    /// callback and egui panics.
    #[test]
    fn preferences_wait_for_a_pass_that_can_create_their_window() {
        egui::Context::set_immediate_viewport_renderer(|_, _| {});
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(false);
        let mut app = tray_editor(false);
        pass(&mut app, &ctx, true);
        app.background.send(Command::Preferences);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.tick(ui.ctx());
            app.preferences(ui.ctx(), None, DeviceKind::Mk2);
        });
        output.textures_delta.clear();
        assert!(!app.prefs.is_open());
        pass(&mut app, &ctx, false);
        assert!(app.prefs.is_open());
    }

    /// With the main window covered, letters were missing in the Marketplace
    /// after a notice had used them first.
    #[test]
    fn other_windows_get_all_new_letters() {
        use std::cell::Cell;
        thread_local!(static CHILD: Cell<usize> = const { Cell::new(0) });
        egui::Context::set_immediate_viewport_renderer(|ctx, mut viewport| {
            let mut input = egui::RawInput {
                viewport_id: viewport.ids.this,
                ..Default::default()
            };
            input.viewports.entry(viewport.ids.this).or_default();
            let mut output = ctx.run_ui(input, |ui| (viewport.viewport_ui_cb)(ui));
            CHILD.set(CHILD.get() + output.textures_delta.set.len());
            output.textures_delta.clear();
        });
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        ctx.set_embed_viewports(false);
        let mut app = tray_editor(false);
        app.prefs.open(&ctx, None);
        let mut frame = eframe::Frame::_new_kittest();
        for notice in [None, Some("Plugin updates: 123 updated"), Some("%&@#[]{}")] {
            if let Some(text) = notice {
                runtime::lock(&app.state).notify(text.to_owned());
            }
            for _ in 0..3 {
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    eframe::App::ui(&mut app, ui, &mut frame);
                });
                let left = output.textures_delta.set.len();
                output.textures_delta.clear();
                assert_eq!(left, 0, "only the main window has them: {notice:?}");
            }
        }
        assert!(CHILD.get() > 0);
        assert!(app.prefs.is_open());
    }

    /// On Wayland a covered main window gets no frames, so in full screen the
    /// Marketplace took no clicks while it was drawn together with it.
    #[test]
    fn the_marketplace_draws_and_closes_without_the_main_window() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        ctx.set_embed_viewports(false);
        let mut app = tray_editor(false);
        app.marketplace.open(&ctx, &app.background.plugin_manager);
        let mut frame = eframe::Frame::_new_kittest();
        let mut main = |app: &mut App| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                eframe::App::ui(app, ui, &mut frame);
            });
            output.textures_delta.clear();
            let mut others = output.viewport_output.into_iter();
            others.find(|(id, _)| *id != ViewportId::ROOT)
        };
        let (id, window) = main(&mut app).unwrap();
        let draw = window.viewport_ui_cb.expect("it can draw on its own");
        let mut input = egui::RawInput {
            viewport_id: id,
            ..Default::default()
        };
        let info = input.viewports.entry(id).or_default();
        info.events.push(ViewportEvent::Close);
        let mut output = ctx.run_ui(input, |ui| draw(ui));
        output.textures_delta.clear();
        assert!(!output.shapes.is_empty());
        // Uncovers the main window, whose next frame removes this one.
        let commands = &output.viewport_output[&id].commands;
        assert!(commands.contains(&ViewportCommand::Fullscreen(false)));
        assert!(main(&mut app).is_none());
        assert!(!app.marketplace.is_open());
    }

    #[test]
    fn closing_again_cancels_preferences_that_are_on_their_way() {
        let ctx = egui::Context::default();
        let mut app = tray_editor(false);
        app.background.send(Command::Preferences);
        pass(&mut app, &ctx, false);
        pass(&mut app, &ctx, true);
        pass(&mut app, &ctx, false);
        assert!(!app.prefs.is_open());
    }

    #[test]
    fn a_window_started_in_the_tray_hides_before_its_first_frame() {
        let ctx = egui::Context::default();
        let mut app = App {
            hide_at_start: true,
            ..tray_editor(false)
        };
        let commands = pass(&mut app, &ctx, false);
        assert!(commands.contains(&ViewportCommand::Visible(false)));
        assert!(app.background.hidden.load(Ordering::Relaxed));
        // Only once.
        assert!(pass(&mut app, &ctx, false).is_empty());
        app.background.send(Command::Show);
        let commands = pass(&mut app, &ctx, false);
        assert!(commands.contains(&ViewportCommand::Visible(true)));
        assert!(commands.contains(&ViewportCommand::Focus));
        assert!(!app.background.hidden.load(Ordering::Relaxed));
    }

    #[test]
    fn quit_is_not_held_back_by_the_tray() {
        let ctx = egui::Context::default();
        let mut app = tray_editor(false);
        pass(&mut app, &ctx, true);
        app.background.send(Command::Quit);
        assert!(pass(&mut app, &ctx, false).contains(&ViewportCommand::Close));
        // eframe answers that command with a close request.
        assert!(pass(&mut app, &ctx, true).is_empty());
    }
}

#[cfg(test)]
mod auto_exit_tests {
    use super::*;

    type Shapes = Vec<egui::epaint::ClippedShape>;

    fn frame(
        ctx: &egui::Context,
        setting: &mut Option<AutoExit>,
        parent: bool,
        events: Vec<egui::Event>,
    ) -> Shapes {
        frame_result(ctx, setting, parent, events).0
    }

    fn frame_result(
        ctx: &egui::Context,
        setting: &mut Option<AutoExit>,
        parent: bool,
        events: Vec<egui::Event>,
    ) -> (Shapes, bool) {
        let mut reset = false;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(554.0, 310.0))),
                events,
                ..Default::default()
            },
            |ui| {
                if parent {
                    egui::Grid::new("parent-form")
                        .show(ui, |ui| reset = parent_auto_exit_rows(ui, setting));
                } else {
                    folder_exit_button(
                        ui,
                        setting,
                        AutoExit {
                            enabled: true,
                            delay: 3,
                        },
                    );
                }
            },
        );
        output.textures_delta.clear();
        (output.shapes, reset)
    }

    fn text_position(shapes: &Shapes, label: &str) -> egui::Pos2 {
        shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    Some(text.pos + text.galley.size() / 2.0)
                }
                _ => None,
            })
            .unwrap()
    }

    fn toggle_position(shapes: &Shapes) -> egui::Pos2 {
        shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Circle(circle) if circle.radius == 6.0 => Some(circle.center),
                _ => None,
            })
            .unwrap()
    }

    fn click(
        ctx: &egui::Context,
        setting: &mut Option<AutoExit>,
        parent: bool,
        pos: egui::Pos2,
    ) -> Shapes {
        click_result(ctx, setting, parent, pos).0
    }

    fn click_result(
        ctx: &egui::Context,
        setting: &mut Option<AutoExit>,
        parent: bool,
        pos: egui::Pos2,
    ) -> (Shapes, bool) {
        let mut shapes = Vec::new();
        let mut reset = false;
        for pressed in [true, false] {
            let result = frame_result(
                ctx,
                setting,
                parent,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            shapes = result.0;
            reset |= result.1;
        }
        (shapes, reset)
    }

    #[test]
    fn parent_auto_exit_reset_keeps_folder_settings() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut setting = Some(AutoExit {
            enabled: false,
            delay: 7,
        });
        frame(&ctx, &mut setting, true, Vec::new());
        let shapes = frame(&ctx, &mut setting, true, Vec::new());
        let pos = toggle_position(&shapes);
        let shapes = click(&ctx, &mut setting, true, pos);
        assert_eq!(
            setting,
            Some(AutoExit {
                enabled: true,
                delay: 7
            })
        );
        let pos = text_position(&shapes, icon::ARROW_COUNTER_CLOCKWISE);
        assert!(click_result(&ctx, &mut setting, true, pos).1);
        assert_eq!(
            setting,
            Some(AutoExit {
                enabled: true,
                delay: 7
            })
        );
    }

    #[test]
    fn individual_action_can_override_and_follow_its_folder_again() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut setting = None;
        frame(&ctx, &mut setting, false, Vec::new());
        let shapes = frame(&ctx, &mut setting, false, Vec::new());
        let pos = text_position(&shapes, icon::ARROW_BEND_LEFT_UP);
        click(&ctx, &mut setting, false, pos);
        let shapes = frame(&ctx, &mut setting, false, Vec::new());
        assert_eq!(setting, None);
        let pos = text_position(&shapes, "Follow folder settings");
        let shapes = click(&ctx, &mut setting, false, pos);
        assert_eq!(
            setting,
            Some(AutoExit {
                enabled: true,
                delay: 3
            })
        );
        let pos = toggle_position(&shapes);
        let shapes = click(&ctx, &mut setting, false, pos);
        assert_eq!(
            setting,
            Some(AutoExit {
                enabled: false,
                delay: 3
            })
        );
        let pos = text_position(&shapes, "Follow folder settings");
        click(&ctx, &mut setting, false, pos);
        assert_eq!(setting, None);
    }

    #[test]
    fn a_key_dragged_to_another_page_moves_there_and_trades_places() {
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        profile.add_page();
        let (one, two) = (profile.pages[0].id.clone(), profile.pages[1].id.clone());
        profile.pages[0].keys.insert(2, new_key(actions::WEBSITE));
        assert!(swap_across_pages(&mut profile, &one, 2, &two, 7));
        assert!(profile.pages[0].keys.is_empty());
        assert_eq!(profile.pages[1].keys[&7].action, actions::WEBSITE);

        // A key already in the target place goes back to the first page.
        profile.pages[0].keys.insert(3, new_key(actions::TEXT));
        assert!(swap_across_pages(&mut profile, &one, 3, &two, 7));
        assert_eq!(profile.pages[1].keys[&7].action, actions::TEXT);
        assert_eq!(profile.pages[0].keys[&3].action, actions::WEBSITE);
    }

    #[test]
    fn a_dragged_key_keeps_its_image_until_the_drag_ends() {
        let mut app = clipboard_tests::editor();
        let ctx = egui::Context::default();
        let color = ColorImage::new([4, 4], vec![Color32::WHITE; 16]);
        let image = ctx.load_texture("drag-key", color, TextureOptions::LINEAR);
        app.drag_look = Some(DragLook::Key(image));
        egui::DragAndDrop::set_payload(
            &ctx,
            DragPayload::Key {
                page: "p".to_owned(),
                index: 0,
            },
        );
        app.drag_preview(&ctx);
        assert!(app.drag_look.is_some());
        egui::DragAndDrop::clear_payload(&ctx);
        app.drag_preview(&ctx);
        assert!(app.drag_look.is_none());
    }

    #[test]
    fn a_cross_page_drag_ignores_missing_pages_keys_and_places() {
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        profile.add_page();
        let (one, two) = (profile.pages[0].id.clone(), profile.pages[1].id.clone());
        profile.pages[0].keys.insert(0, new_key(actions::WEBSITE));
        let before = profile.clone();
        assert!(!swap_across_pages(&mut profile, &one, 0, "gone", 1));
        assert!(!swap_across_pages(&mut profile, &one, 5, &two, 1));
        assert!(!swap_across_pages(&mut profile, &one, 0, &two, 200));
        assert!(!swap_across_pages(&mut profile, &one, 0, &one, 1));
        assert_eq!(profile, before);
    }

    #[test]
    fn a_group_key_has_its_own_folder_exit_control_but_members_do_not() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut app = super::clipboard_tests::editor();
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        profile.pages[0]
            .keys
            .insert(0, new_key(actions::CREATE_FOLDER));
        profile.normalize_folders();
        let folder = profile.pages[0].keys[&0].folder().unwrap().to_owned();
        let mut key = new_key(actions::MULTI_ACTION);
        key.groups[0].push(new_key(actions::WEBSITE));
        profile.folder_mut(&folder).unwrap().keys.insert(1, key);
        app.selected_key = Some(1);
        let view = View {
            pinned: false,
            page: 0,
            path: vec![folder],
            live: Live::default(),
        };
        for member in [None, Some(0)] {
            app.group = Some(GroupEdit { list: 0, member });
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(852.0, 742.0))),
                    ..Default::default()
                },
                |ui| app.inspector(ui, &mut profile, &view),
            );
            output.textures_delta.clear();
            let shown = output.shapes.iter().any(|shape| {
                matches!(&shape.shape,
                egui::Shape::Text(text) if text.galley.job.text==icon::ARROW_BEND_LEFT_UP)
            });
            assert_eq!(shown, member.is_none());
        }
    }

    #[test]
    fn a_typed_duration_counts_once_it_is_a_time() {
        let ctx = egui::Context::default();
        let mut seconds = 300;
        let mut frame = |events: Vec<egui::Event>, focus: bool| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    let id = ui.id().with(("timer-duration", "page.0"));
                    if focus {
                        ui.memory_mut(|m| m.request_focus(id));
                    } else {
                        ui.memory_mut(|m| m.surrender_focus(id));
                    }
                    duration_field(ui, &mut seconds, "page.0");
                },
            );
            output.textures_delta.clear();
            let shown = output.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            });
            (seconds, shown.unwrap_or_default())
        };
        let typed = |text: &str| {
            let mut events: Vec<_> = (0..8)
                .map(|_| egui::Event::Key {
                    key: egui::Key::Backspace,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                })
                .collect();
            events.push(egui::Event::Text(text.to_owned()));
            events
        };
        assert_eq!(frame(Vec::new(), true), (300, "5:00".to_owned()));
        frame(Vec::new(), true);
        assert_eq!(frame(typed("1h 20m"), true).0, 4800);
        // The text stays as typed, and what is no time changes nothing.
        assert_eq!(frame(Vec::new(), true), (4800, "1h 20m".to_owned()));
        assert_eq!(frame(typed("1:x"), true).0, 4800);
        assert_eq!(frame(Vec::new(), true), (4800, "1:x".to_owned()));
        frame(Vec::new(), false);
        assert_eq!(frame(Vec::new(), false), (4800, "1:20:00".to_owned()));
    }

    #[test]
    fn resetting_folder_overrides_is_local_cancelable_and_undoable() {
        fn frame(
            ctx: &egui::Context,
            app: &mut App,
            profile: &mut Profile,
            view: &mut View,
            events: Vec<egui::Event>,
        ) -> Shapes {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(852.0, 742.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let original = profile.clone();
                    let location = view.location(app.selected_key);
                    app.inspector(ui, profile, view);
                    app.folder_exit_confirmation(ctx, profile, view);
                    app.finish_edit(ctx, profile, view, &original, location, None);
                },
            );
            output.textures_delta.clear();
            output.shapes
        }
        fn click(
            ctx: &egui::Context,
            app: &mut App,
            profile: &mut Profile,
            view: &mut View,
            pos: egui::Pos2,
        ) {
            for pressed in [true, false] {
                frame(
                    ctx,
                    app,
                    profile,
                    view,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
        }
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut app = super::clipboard_tests::editor();
        // Settings saved before the question existed ask it too.
        let saved: deckly_core::Settings = serde_json::from_str("{}").unwrap();
        assert!(saved.confirm_folder_auto_exit_reset);
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        profile.pages[0]
            .keys
            .insert(0, new_key(actions::CREATE_FOLDER));
        profile.normalize_folders();
        let outer = profile.pages[0].keys[&0].folder().unwrap().to_owned();
        let mut action = new_key(actions::WEBSITE);
        action.auto_exit = Some(AutoExit {
            enabled: false,
            delay: 11,
        });
        let mut inner_key = new_key(actions::CREATE_FOLDER);
        inner_key.auto_exit = action.auto_exit;
        let folder = profile.folder_mut(&outer).unwrap();
        folder.keys.get_mut(&0).unwrap().auto_exit = Some(AutoExit {
            enabled: true,
            delay: 7,
        });
        folder.keys.insert(1, action.clone());
        folder.keys.insert(2, inner_key);
        profile.normalize_folders();
        let inner = profile.folder(&outer).unwrap().keys[&2]
            .folder()
            .unwrap()
            .to_owned();
        profile.folder_mut(&inner).unwrap().keys.insert(1, action);
        let original = profile.clone();
        let mut view = View {
            pinned: false,
            page: 0,
            path: vec![outer.clone()],
            live: Live::default(),
        };
        frame(&ctx, &mut app, &mut profile, &mut view, Vec::new());
        let shapes = frame(&ctx, &mut app, &mut profile, &mut view, Vec::new());
        let pos = text_position(&shapes, icon::ARROW_COUNTER_CLOCKWISE);
        click(&ctx, &mut app, &mut profile, &mut view, pos);
        let shapes = frame(&ctx, &mut app, &mut profile, &mut view, Vec::new());
        let pos = text_position(&shapes, "Cancel");
        click(&ctx, &mut app, &mut profile, &mut view, pos);
        assert_eq!(profile, original);
        let shapes = frame(&ctx, &mut app, &mut profile, &mut view, Vec::new());
        let pos = text_position(&shapes, icon::ARROW_COUNTER_CLOCKWISE);
        click(&ctx, &mut app, &mut profile, &mut view, pos);
        let shapes = frame(&ctx, &mut app, &mut profile, &mut view, Vec::new());
        let pos = text_position(&shapes, "Reset");
        click(&ctx, &mut app, &mut profile, &mut view, pos);
        let folder = profile.folder(&outer).unwrap();
        assert_eq!(
            folder.keys[&0].auto_exit,
            original.folder(&outer).unwrap().keys[&0].auto_exit
        );
        assert_eq!(folder.keys[&1].auto_exit, None);
        assert_eq!(folder.keys[&2].auto_exit, None);
        assert_eq!(profile.folder(&inner), original.folder(&inner));
        assert!(app.dirty.contains(&profile.id));
        assert_eq!(
            app.history
                .step(&profile, Direction::Undo)
                .unwrap()
                .unwrap()
                .0,
            original
        );
        // With the question turned off the button resets at once.
        runtime::lock(&app.state)
            .settings
            .confirm_folder_auto_exit_reset = false;
        let mut profile = original;
        let shapes = frame(&ctx, &mut app, &mut profile, &mut view, Vec::new());
        let pos = text_position(&shapes, icon::ARROW_COUNTER_CLOCKWISE);
        click(&ctx, &mut app, &mut profile, &mut view, pos);
        assert_eq!(profile.folder(&outer).unwrap().keys[&1].auto_exit, None);
    }
}

#[cfg(test)]
mod key_image_tests {
    use super::*;

    fn frame(
        ctx: &egui::Context,
        app: &mut App,
        profile: &mut Profile,
        events: Vec<egui::Event>,
    ) -> Vec<egui::epaint::ClippedShape> {
        let mut view = View {
            pinned: false,
            page: 0,
            path: Vec::new(),
            live: Live::default(),
        };
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(852.0, 742.0))),
                events,
                ..Default::default()
            },
            |ui| {
                let original = profile.clone();
                let location = view.location(app.selected_key);
                app.inspector(ui, profile, &view);
                app.finish_edit(ctx, profile, &mut view, &original, location, None);
            },
        );
        output.textures_delta.clear();
        output.shapes
    }

    #[test]
    fn reset_button_preserves_action_and_is_undoable() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut app = super::clipboard_tests::editor();
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        let mut key = KeyConfig::new(actions::WEBSITE, json!({"url":"https://example.com"}));
        key.image = Some("custom-key.png".into());
        key.title = "Keep title".into();
        profile.pages[0].keys.insert(0, key.clone());
        let before = profile.clone();
        frame(&ctx, &mut app, &mut profile, Vec::new());
        let shapes = frame(&ctx, &mut app, &mut profile, Vec::new());
        let pos = shapes
            .iter()
            .find_map(|s| {
                if let egui::Shape::Text(text) = &s.shape
                    && text.galley.job.text.ends_with("  Reset")
                {
                    Some(text.pos + text.galley.size() / 2.0)
                } else {
                    None
                }
            })
            .unwrap();
        for pressed in [true, false] {
            frame(
                &ctx,
                &mut app,
                &mut profile,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        key.image = None;
        assert_eq!(profile.pages[0].keys[&0], key);
        assert!(app.dirty.contains(&profile.id));
        let (restored, _) = app
            .history
            .step(&profile, Direction::Undo)
            .unwrap()
            .unwrap();
        assert_eq!(restored, before);
        assert_eq!(
            app.history
                .step(&restored, Direction::Redo)
                .unwrap()
                .unwrap()
                .0,
            profile
        );
    }

    #[test]
    fn image_editor_closes_when_selection_changes_and_keeps_profile() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut app = super::clipboard_tests::editor();
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        let key = KeyConfig::new(actions::WEBSITE, json!({}));
        profile.pages[0].keys.insert(0, key.clone());
        let context = format!("{}/{}.0", profile.id, profile.pages[0].id);
        app.image_editor = Some(crate::image_editor::Editor::new(
            context,
            &key,
            crate::image_editor::Mode::Create,
        ));
        let original = profile.clone();
        frame(&ctx, &mut app, &mut profile, Vec::new());
        assert!(app.image_editor.is_some());
        app.selected_key = None;
        frame(&ctx, &mut app, &mut profile, Vec::new());
        assert!(app.image_editor.is_none());
        assert_eq!(profile, original);
    }
}

#[cfg(test)]
mod action_list_tests {
    use super::*;

    fn plugin(id: &str, name: &str) -> Arc<plugins::CatalogPlugin> {
        Arc::new(plugins::CatalogPlugin {
            id: id.into(),
            name: name.into(),
            version: String::new(),
            author: String::new(),
            category: name.into(),
            category_icon: None,
            icon: None,
            actions: vec![plugins::CatalogAction {
                uuid: format!("{id}.a"),
                name: format!("Action of {id}"),
                tooltip: String::new(),
                icon: None,
                states: vec![],
                automatic_states: true,
                has_inspector: false,
                visible: true,
                in_multi_actions: true,
                in_key_logic: true,
                form: None,
            }],
            status: Status::Running,
            dir: std::path::PathBuf::new(),
            official_only: false,
            form: None,
            dev_source: None,
            source: 0,
        })
    }

    /// Draws the list and returns its texts with their centers.
    fn frame(
        ctx: &egui::Context,
        app: &mut App,
        events: Vec<egui::Event>,
    ) -> Vec<(String, egui::Pos2)> {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 900.0))),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| app.key_actions(ui));
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => {
                    Some((t.galley.job.text.clone(), t.pos + t.galley.size() / 2.0))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_dragged_plugin_action_shows_its_own_icon() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut app = super::clipboard_tests::editor();
        let image = Arc::new(plugins::KeyImage {
            id: 7,
            img: image::RgbaImage::from_pixel(40, 40, image::Rgba([255; 4])),
        });
        let mut with_icon = (*plugin("one", "One")).clone();
        with_icon.actions[0].icon = Some(image.clone());
        runtime::lock(&app.state).catalog.plugins = vec![Arc::new(with_icon), plugin("two", "Two")];

        // The textures and the texts drawn under the pointer.
        let mut drag = |uuid: &str| {
            let input = egui::RawInput {
                events: vec![egui::Event::PointerMoved(pos2(50.0, 50.0))],
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::DragAndDrop::set_payload(ui.ctx(), DragPayload::Action(uuid.to_owned()));
                app.drag_preview(ui.ctx());
            });
            output.textures_delta.clear();
            let icon = app.image_texture(&ctx, &image, 22.0);
            let drew_icon = output.shapes.iter().any(|s| s.shape.texture_id() == icon);
            let texts: Vec<String> = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
            (drew_icon, texts)
        };
        assert_eq!(drag("one.a"), (true, vec![]));
        assert_eq!(drag("two.a"), (false, vec![icon::PUZZLE_PIECE.to_owned()]));
        let brightness = actions::find(actions::BRIGHTNESS).unwrap().icon;
        assert_eq!(
            drag(actions::BRIGHTNESS),
            (false, vec![brightness.to_owned()])
        );
    }

    #[test]
    fn plugins_with_the_same_name_open_one_by_one() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut app = super::clipboard_tests::editor();
        runtime::lock(&app.state).catalog.plugins = vec![
            plugin("com.example.one", "Dice"),
            plugin("com.example.two", "Dice"),
        ];
        frame(&ctx, &mut app, Vec::new());
        let texts = frame(&ctx, &mut app, Vec::new());
        let headers: Vec<_> = texts.iter().filter(|(t, _)| t == "Dice").collect();
        assert_eq!(headers.len(), 2);
        let pos = headers[1].1;
        for pressed in [true, false] {
            let button = egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let events = vec![egui::Event::PointerMoved(pos), button];
            frame(&ctx, &mut app, events);
        }
        let texts = frame(&ctx, &mut app, Vec::new());
        let shown = |text: &str| texts.iter().any(|(t, _)| t == text);
        assert!(shown("Action of com.example.two"));
        assert!(!shown("Action of com.example.one"));
    }
}

#[cfg(test)]
mod geometry_tests {
    use super::*;

    #[test]
    fn keys_are_drawn_on_whole_pixels() {
        for ppp in [1.0, 1.25, 1.5, 2.0] {
            for (width, height) in [(554.0, 474.0), (1621.0, 590.0), (903.7, 333.3)] {
                let canvas = Rect::from_min_size(pos2(0.0, 0.0), vec2(width, height));
                let geo = CanvasGeometry::new(canvas, 5, 3, ppp);
                for points in [geo.key, geo.pitch, geo.grid.left(), geo.grid.top()] {
                    let pixels = points * ppp;
                    assert!((pixels - pixels.round()).abs() < 0.01, "{pixels} at {ppp}");
                }
            }
        }
    }
}

#[cfg(test)]
mod clipboard_tests {
    use super::*;

    pub(super) fn editor() -> App {
        let background = Background::idle(false);
        App {
            state: background.state.clone(),
            runtime: background.runtime.clone(),
            renderer: Renderer::new(),
            textures: HashMap::new(),
            timer_textures: HashMap::new(),
            animated: HashMap::new(),
            selected_device: None,
            offline_profile: None,
            selected_key: Some(0),
            drag_look: None,
            page_hover: None,
            pinned_view: None,
            group: None,
            group_holder: None,
            search: String::new(),
            tab: ListTab::Keys,
            expanded: HashSet::new(),
            host: None,
            images: HashMap::new(),
            plugin_page_area: None,
            plugin_page_requested: None,
            plugin_page_placed: None,
            owner_set: false,
            recording_hotkey: false,
            key_form: Default::default(),
            edited_state: None,
            plugin_settings: None,
            removal: None,
            app_picker: None,
            open_monitors: Default::default(),
            image_editor: None,
            video_setup: Default::default(),
            marketplace: Default::default(),
            wallpaper_editor: None,
            clipboard: None,
            pending_paste: None,
            pending_folder_exit_reset: None,
            history: History::default(),
            history_shortcut: None,
            dirty: HashSet::new(),
            last_edit: Instant::now(),
            prefs: Preferences::new(),
            rename: None,
            folder_nav: None,
            split: DEFAULT_SPLIT,
            list_width: LIST_WIDTH,
            background,
            prefs_after_show: false,
            link_after_show: None,
            close_to_tray: false,
            hide_at_start: false,
            concealed: None,
        }
    }

    fn frame(
        ctx: &egui::Context,
        app: &mut App,
        profile: &mut Profile,
        events: Vec<egui::Event>,
        text_focus: bool,
    ) -> Vec<egui::epaint::ClippedShape> {
        let mut view = View {
            pinned: false,
            page: 0,
            path: Vec::new(),
            live: Live::default(),
        };
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(852.0, 742.0))),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            let original = profile.clone();
            let original_location = view.location(app.selected_key);
            if text_focus {
                ui.text_edit_singleline(&mut app.search).request_focus();
            }
            app.canvas(ui, None, profile, &mut view);
            app.paste_confirmation(ctx, profile, &view);
            app.finish_edit(ctx, profile, &mut view, &original, original_location, None);
        });
        output.textures_delta.clear();
        output.shapes
    }

    fn shortcut(key: egui::Key, mac: bool, shift: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers {
                command: true,
                ctrl: !mac,
                mac_cmd: mac,
                shift,
                ..Default::default()
            },
        }
    }

    /// Runs `edit` as the editor would within one frame, so it is recorded.
    fn edit_frame(
        ctx: &egui::Context,
        app: &mut App,
        profile: &mut Profile,
        edit: impl FnOnce(&mut Profile),
    ) {
        let mut view = View {
            pinned: false,
            page: 0,
            path: Vec::new(),
            live: Live::default(),
        };
        let mut edit = Some(edit);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {
            let original = profile.clone();
            let original_location = view.location(app.selected_key);
            if let Some(edit) = edit.take() {
                edit(profile);
            }
            app.finish_edit(ctx, profile, &mut view, &original, original_location, None);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn pin_override_and_unpin_are_undone_and_redone() {
        let ctx = egui::Context::default();
        ctx.set_os(egui::os::OperatingSystem::Windows);
        apply(&ctx);
        let mut app = editor();
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        let key = KeyConfig::new(actions::WEBSITE, json!({"url": "https://example.com"}));
        profile.pages[0].keys.insert(1, key.clone());
        let page = profile.pages[0].id.clone();
        let undo = || shortcut(egui::Key::Z, false, false);
        let redo = || shortcut(egui::Key::Y, false, false);

        edit_frame(&ctx, &mut app, &mut profile, |p| p.pin(&page, 1).unwrap());
        assert_eq!(profile.pinned_key(1), Some(&key));
        frame(&ctx, &mut app, &mut profile, vec![undo()], false);
        assert_eq!(profile.pinned, None);
        assert_eq!(profile.pages[0].keys[&1], key);
        frame(&ctx, &mut app, &mut profile, vec![redo()], false);
        assert_eq!(profile.pinned_key(1), Some(&key));

        // Copying the pinned key on a page copies the pin; pasting it there
        // is a key of the page's own that overrides the pin.
        app.selected_key = Some(1);
        frame(&ctx, &mut app, &mut profile, vec![egui::Event::Copy], false);
        assert_eq!(app.clipboard.as_ref().and_then(|c| c.key()), Some(&key));
        let other = KeyConfig::new(actions::TEXT, json!({}));
        let copy = KeyClipboard::of_key(profile.device, &other);
        frame(
            &ctx,
            &mut app,
            &mut profile,
            vec![egui::Event::Paste(copy.text().unwrap())],
            false,
        );
        assert_eq!(profile.pages[0].keys[&1].action, actions::TEXT);
        assert_eq!(profile.pinned_key(1), Some(&key), "the pin stays");
        frame(&ctx, &mut app, &mut profile, vec![undo()], false);
        assert!(!profile.pages[0].keys.contains_key(&1));
        assert_eq!(profile.pinned_key(1), Some(&key));

        edit_frame(&ctx, &mut app, &mut profile, |p| p.unpin(1, &page).unwrap());
        assert_eq!(profile.pinned, None);
        frame(&ctx, &mut app, &mut profile, vec![undo()], false);
        assert_eq!(profile.pinned_key(1), Some(&key));
        assert!(!profile.pages[0].keys.contains_key(&1));
    }

    #[test]
    fn the_inspector_edits_the_pin_under_an_empty_key() {
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        profile.add_page();
        profile.pages[0]
            .keys
            .insert(3, KeyConfig::new(actions::TEXT, json!({})));
        let first = profile.pages[0].id.clone();
        profile.pin(&first, 3).unwrap();
        let pinned = profile.pinned.as_ref().unwrap().id.clone();
        let view = View {
            pinned: false,
            page: 1,
            path: Vec::new(),
            live: Live::default(),
        };
        assert_eq!(view.owner(&profile, 3), pinned);
        assert_eq!(view.owner(&profile, 4), profile.pages[1].id);
        edited_key(&mut profile, &view, 3, None).unwrap().title = "Shared".into();
        assert_eq!(profile.pinned_key(3).unwrap().title, "Shared");
        assert!(profile.pages[1].keys.is_empty());
        // On the pinned actions themselves the keys are their own.
        let on_pinned = View {
            pinned: true,
            page: 1,
            path: Vec::new(),
            live: Live::default(),
        };
        assert!(on_pinned.on_pinned());
        assert_eq!(on_pinned.page_id(&profile), pinned);
        assert_eq!(on_pinned.key(&profile, 3).map(|k| k.pinned), Some(true));
    }

    #[test]
    fn undo_redo_keyboard_restores_paste_and_delete_without_touching_the_source() {
        for mac in [false, true] {
            let ctx = egui::Context::default();
            ctx.set_os(if mac {
                egui::os::OperatingSystem::Mac
            } else {
                egui::os::OperatingSystem::Windows
            });
            apply(&ctx);
            let mut app = editor();
            let mut profile = Profile::new("Test", DeviceKind::Mk2);
            let key = KeyConfig::new(actions::WEBSITE, json!({"url": "https://example.com"}));
            profile.pages[0].keys.insert(0, key.clone());
            let copy = KeyClipboard::copy(&profile, &profile.pages[0].id, 0).unwrap();
            app.selected_key = Some(1);
            frame(
                &ctx,
                &mut app,
                &mut profile,
                vec![egui::Event::Paste(copy.text().unwrap())],
                false,
            );
            frame(
                &ctx,
                &mut app,
                &mut profile,
                vec![shortcut(egui::Key::Z, mac, false)],
                false,
            );
            assert!(!profile.pages[0].keys.contains_key(&1));
            let redo = if mac {
                shortcut(egui::Key::Z, true, true)
            } else {
                shortcut(egui::Key::Y, false, false)
            };
            frame(&ctx, &mut app, &mut profile, vec![redo], false);
            assert_eq!(profile.pages[0].keys[&1], key);
            frame(
                &ctx,
                &mut app,
                &mut profile,
                vec![egui::Event::Key {
                    key: egui::Key::Delete,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                false,
            );
            assert!(!profile.pages[0].keys.contains_key(&1));
            frame(
                &ctx,
                &mut app,
                &mut profile,
                vec![shortcut(egui::Key::Z, mac, false)],
                false,
            );
            assert_eq!(profile.pages[0].keys[&1], key);
            assert_eq!(profile.pages[0].keys[&0], key);
        }
    }

    #[test]
    fn undo_is_blocked_in_text_fields_and_hotkey_recording_but_button_focus_is_allowed() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut app = editor();
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        let original = profile.clone();
        profile.pages[0]
            .keys
            .insert(0, KeyConfig::new(actions::WEBSITE, json!({})));
        app.history
            .record(
                &original,
                &profile,
                Location::default(),
                Location::default(),
                None,
            )
            .unwrap();
        let edited = profile.clone();
        frame(
            &ctx,
            &mut app,
            &mut profile,
            vec![shortcut(egui::Key::Z, false, false)],
            true,
        );
        assert_eq!(profile, edited);
        app.recording_hotkey = true;
        frame(
            &ctx,
            &mut app,
            &mut profile,
            vec![shortcut(egui::Key::Z, false, false)],
            false,
        );
        assert_eq!(profile, edited);
        app.recording_hotkey = false;
        let mut view = View {
            pinned: false,
            page: 0,
            path: Vec::new(),
            live: Live::default(),
        };
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![shortcut(egui::Key::Z, false, false)],
                ..Default::default()
            },
            |ui| {
                ui.push_id("page-control", |ui| {
                    ui.button("Page control").request_focus()
                });
                app.canvas(ui, None, &mut profile, &mut view);
                let location = view.location(app.selected_key);
                app.finish_edit(&ctx, &mut profile, &mut view, &edited, location, None);
            },
        );
        output.textures_delta.clear();
        assert_eq!(profile, original);
    }

    #[test]
    fn keyboard_copy_pastes_empty_keys_and_cancel_preserves_occupied_keys() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut app = editor();
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        let key = KeyConfig::new(actions::WEBSITE, json!({"url": "https://example.com"}));
        profile.pages[0].keys.insert(0, key.clone());
        frame(&ctx, &mut app, &mut profile, vec![egui::Event::Copy], false);
        let text = app.clipboard.as_ref().unwrap().text().unwrap();
        app.selected_key = Some(1);
        frame(
            &ctx,
            &mut app,
            &mut profile,
            vec![egui::Event::Paste(text.clone())],
            false,
        );
        assert_eq!(profile.pages[0].keys[&1], key);
        assert!(app.pending_paste.is_none());
        app.dirty.clear();
        let original = profile.clone();
        frame(
            &ctx,
            &mut app,
            &mut profile,
            vec![egui::Event::Paste(text)],
            false,
        );
        assert!(app.pending_paste.is_some());
        assert_eq!(profile, original);
        assert!(app.dirty.is_empty());
        frame(
            &ctx,
            &mut app,
            &mut profile,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            false,
        );
        assert!(app.pending_paste.is_none());
        assert_eq!(profile, original);
        assert!(app.dirty.is_empty());
    }

    #[test]
    fn keyboard_cut_moves_a_key_and_is_undone() {
        let ctx = egui::Context::default();
        ctx.set_os(egui::os::OperatingSystem::Windows);
        apply(&ctx);
        let mut app = editor();
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        let key = KeyConfig::new(actions::WEBSITE, json!({"url": "https://example.com"}));
        profile.pages[0].keys.insert(0, key.clone());
        app.selected_key = Some(0);
        frame(&ctx, &mut app, &mut profile, vec![egui::Event::Cut], false);
        assert!(!profile.pages[0].keys.contains_key(&0));
        assert_eq!(app.clipboard.as_ref().and_then(|c| c.key()), Some(&key));
        assert!(app.dirty.contains(&profile.id));

        let text = app.clipboard.as_ref().unwrap().text().unwrap();
        app.selected_key = Some(2);
        frame(
            &ctx,
            &mut app,
            &mut profile,
            vec![egui::Event::Paste(text)],
            false,
        );
        assert_eq!(profile.pages[0].keys[&2], key);

        let undo = || shortcut(egui::Key::Z, false, false);
        frame(&ctx, &mut app, &mut profile, vec![undo()], false);
        frame(&ctx, &mut app, &mut profile, vec![undo()], false);
        assert_eq!(profile.pages[0].keys[&0], key);
        assert!(!profile.pages[0].keys.contains_key(&2));
    }

    #[test]
    fn cut_leaves_blank_keys_pinned_keys_and_text_fields_alone() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut app = editor();
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        let key = KeyConfig::new(actions::WEBSITE, json!({}));
        profile.pages[0].keys.insert(0, key.clone());
        let page = profile.pages[0].id.clone();
        profile.pages[0].keys.insert(1, key.clone());
        profile.pin(&page, 1).unwrap();
        let original = profile.clone();
        for (index, text_focus) in [(0, true), (1, false), (3, false)] {
            app.selected_key = Some(index);
            frame(
                &ctx,
                &mut app,
                &mut profile,
                vec![egui::Event::Cut],
                text_focus,
            );
            assert_eq!(profile, original, "key {index}");
            assert!(app.clipboard.is_none(), "key {index}");
        }
    }

    #[test]
    fn keyboard_cut_moves_an_action_out_of_a_multi_action() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut app = editor();
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        let mut key = new_key(actions::MULTI_ACTION);
        let first = KeyConfig::new(actions::WEBSITE, json!({"url": "https://example.com"}));
        let second = KeyConfig::new(actions::TEXT, json!({}));
        key.groups[0].push(first.clone());
        key.groups[0].push(second.clone());
        profile.pages[0].keys.insert(0, key);
        app.selected_key = Some(0);
        app.group = Some(GroupEdit {
            list: 0,
            member: Some(0),
        });
        let view = View {
            pinned: false,
            page: 0,
            path: Vec::new(),
            live: Live::default(),
        };
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(852.0, 742.0))),
                events: vec![egui::Event::Cut],
                ..Default::default()
            },
            |ui| app.group_canvas(ui, &mut profile, &view),
        );
        output.textures_delta.clear();
        assert_eq!(profile.pages[0].keys[&0].groups[0], vec![second]);
        assert_eq!(app.clipboard.as_ref().and_then(|c| c.key()), Some(&first));
    }

    #[test]
    fn text_focus_and_hotkey_recording_do_not_copy_or_paste_actions() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut app = editor();
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        profile.pages[0]
            .keys
            .insert(0, KeyConfig::new(actions::WEBSITE, json!({})));
        frame(&ctx, &mut app, &mut profile, vec![egui::Event::Copy], true);
        assert!(app.clipboard.is_none());
        app.recording_hotkey = true;
        frame(&ctx, &mut app, &mut profile, vec![egui::Event::Copy], false);
        assert!(app.clipboard.is_none());
        app.recording_hotkey = false;
        let original = profile.clone();
        let copy = KeyClipboard::copy(&profile, &profile.pages[0].id, 0).unwrap();
        frame(
            &ctx,
            &mut app,
            &mut profile,
            vec![egui::Event::Paste(copy.text().unwrap())],
            true,
        );
        assert_eq!(profile, original);
        assert!(app.pending_paste.is_none());
    }

    #[test]
    fn confirmation_is_bound_to_the_original_profile_page_and_action() {
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        let key = KeyConfig::new(actions::WEBSITE, json!({}));
        profile.pages[0].keys.insert(0, key.clone());
        let page = profile.pages[0].id.clone();
        let pending = PendingPaste {
            profile: profile.id.clone(),
            page: page.clone(),
            index: 0,
            original: key,
            clipboard: KeyClipboard::copy(&profile, &page, 0).unwrap(),
        };
        assert!(pending.matches(&profile, &page));
        assert!(!pending.matches(&profile, "another-page"));
        let mut other = profile.clone();
        other.id = "another-profile".into();
        assert!(!pending.matches(&other, &page));
        profile.pages[0].keys.get_mut(&0).unwrap().title = "Changed by plugin".into();
        assert!(!pending.matches(&profile, &page));
    }

    #[test]
    fn clicking_replace_applies_only_the_confirmed_action() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut app = editor();
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        let key = KeyConfig::new(actions::WEBSITE, json!({"url": "https://example.com"}));
        profile.pages[0].keys.insert(0, key.clone());
        profile.pages[0]
            .keys
            .insert(1, KeyConfig::new(actions::HOTKEY, json!({})));
        let copy = KeyClipboard::copy(&profile, &profile.pages[0].id, 0).unwrap();
        app.selected_key = Some(1);
        frame(
            &ctx,
            &mut app,
            &mut profile,
            vec![egui::Event::Paste(copy.text().unwrap())],
            false,
        );
        let shapes = frame(&ctx, &mut app, &mut profile, Vec::new(), false);
        let pos = shapes
            .iter()
            .find_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape
                    && text.galley.job.text == "Replace"
                {
                    Some(text.pos + text.galley.size() / 2.0)
                } else {
                    None
                }
            })
            .unwrap();
        for pressed in [true, false] {
            frame(
                &ctx,
                &mut app,
                &mut profile,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                false,
            );
        }
        assert!(app.pending_paste.is_none());
        assert_eq!(profile.pages[0].keys[&1], key);
        assert_eq!(profile.pages[0].keys[&0], key);
        assert!(app.dirty.contains(&profile.id));
    }

    /// The inspector for one key: what it says, and where.
    struct Form {
        ctx: egui::Context,
        app: App,
        profile: Profile,
        texts: Vec<(String, egui::Pos2)>,
    }

    impl Form {
        fn new(action: &str, settings: Value) -> Self {
            let ctx = egui::Context::default();
            apply(&ctx);
            let mut profile = Profile::new("First", DeviceKind::Mk2);
            let key = KeyConfig::new(action, settings);
            profile.pages[0].keys.insert(0, key);
            let mut form = Self {
                ctx,
                app: editor(),
                profile,
                texts: Vec::new(),
            };
            form.frame(Vec::new());
            form
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            let view = View {
                pinned: false,
                page: 0,
                path: Vec::new(),
                live: Live::default(),
            };
            let (app, profile) = (&mut self.app, &mut self.profile);
            let mut output = self.ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(852.0, 1400.0))),
                    events,
                    ..Default::default()
                },
                |ui| app.inspector(ui, profile, &view),
            );
            output.textures_delta.clear();
            fn collect(shape: &egui::Shape, texts: &mut Vec<(String, egui::Pos2)>) {
                match shape {
                    egui::Shape::Text(t) => {
                        texts.push((t.galley.job.text.clone(), t.pos + t.galley.size() / 2.0))
                    }
                    egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, texts)),
                    _ => {}
                }
            }
            self.texts.clear();
            for shape in &output.shapes {
                collect(&shape.shape, &mut self.texts);
            }
        }

        fn shows(&self, text: &str) -> bool {
            self.texts.iter().any(|(t, _)| t.contains(text))
        }

        /// Clicks the last drawn, so the open list wins over what it covers.
        fn click(&mut self, text: &str) {
            let found = self.texts.iter().rev().find(|(t, _)| t == text);
            let pos = found
                .unwrap_or_else(|| panic!("no {text}: {:?}", self.texts))
                .1;
            for pressed in [true, false] {
                self.frame(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
            }
            // A list opens, and closes, over some frames.
            for _ in 0..3 {
                self.frame(Vec::new());
            }
        }

        fn setting(&self, name: &str) -> Value {
            self.profile.pages[0].keys[&0].settings[name].clone()
        }
    }

    #[test]
    fn the_inspector_sets_next_profile_and_back() {
        let id = Profile::new("Second", DeviceKind::Mk2).id;
        let mut form = Form::new(actions::SWITCH_PROFILE, json!({"profile": id}));
        assert!(form.shows("Choose a profile"));
        form.click("Choose a profile");
        form.click(NEXT_PROFILE);
        assert_eq!(form.setting("next"), json!(true));
        assert_eq!(form.setting("profile"), json!(""));
        assert!(form.shows(NEXT_PROFILE));
        // A key made before the choice existed looks as it did.
        assert!(!Form::new(actions::SWITCH_PROFILE, json!({"profile": ""})).shows(NEXT_PROFILE));
    }

    #[test]
    fn the_inspector_chooses_how_a_website_opens() {
        let mut form = Form::new(actions::WEBSITE, json!({"url": "https://example.com"}));
        assert!(!form.shows("Applications…"));
        form.click("Default browser");
        form.click("Chosen browser");
        assert_eq!(form.setting("open"), json!("browser"));
        assert!(form.shows("Applications…"));
        form.click("Chosen browser");
        form.click("Background request (GET)");
        assert_eq!(form.setting("open"), json!("get"));
        assert!(form.shows("without opening a browser"));
        assert_eq!(form.setting("url"), json!("https://example.com"));
    }

    #[test]
    fn the_inspector_chooses_pasting_and_says_what_it_does() {
        let mut form = Form::new(actions::TEXT, json!({"text": "test"}));
        let note = crate::os::paste_note();
        assert!(!form.shows(note));
        form.click("Pasting");
        assert_eq!(form.setting("paste"), json!(true));
        assert!(form.shows(note));
        form.click("Typing");
        assert_eq!(form.setting("paste"), json!(false));
    }

    #[test]
    fn the_inspector_sets_what_a_running_application_does() {
        let mut form = Form::new(actions::OPEN, json!({"path": "notepad"}));
        form.click("Bring to front");
        assert_eq!(form.setting("front"), json!(true));
        form.click("Do nothing");
        form.click("Force quit");
        assert_eq!(form.setting("long_press"), json!("force_quit"));
        assert!(form.shows("not saved in it is lost"));
        assert_eq!(form.setting("path"), json!("notepad"));
    }

    #[test]
    fn the_inspector_tells_a_brightness_step_from_a_level() {
        let mut form = Form::new(actions::BRIGHTNESS, json!({"mode": "set", "value": 100}));
        assert!(form.shows("Level") && !form.shows("Step"));
        form.click("Decrease");
        assert_eq!(form.setting("mode"), json!("down"));
        assert_eq!(form.setting("value"), json!(10));
        assert!(form.shows("Step") && !form.shows("Level"));
    }

    #[test]
    fn another_path_forgets_the_application_chosen_before() {
        let mut settings = json!({"path": "a", "app": "a.exe", "application_name": "A"});
        set_open_path(&mut settings, "b");
        let wanted = json!({"path": "b", "app": "", "application_name": ""});
        assert_eq!(settings, wanted);
    }

    #[test]
    fn dots_pick_the_state_whose_look_is_edited() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut app = editor();
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        let action = "com.example.rec";
        profile.pages[0]
            .keys
            .insert(0, KeyConfig::new(action, json!({})));
        let context = plugins::context(&profile.pages[0].id, 0);
        plugins::tests::with_states(&mut runtime::lock(&app.state), action);
        let mut frame = |events: Vec<egui::Event>| {
            let view = View {
                pinned: false,
                page: 0,
                path: Vec::new(),
                live: Live::default(),
            };
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(852.0, 742.0))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| app.inspector(ui, &mut profile, &view));
            output.textures_delta.clear();
            let dots: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Circle(c) if !c.stroke.is_empty() => Some(c.center),
                    _ => None,
                })
                .collect();
            (dots, app.edited_state.clone())
        };
        let (dots, picked) = frame(Vec::new());
        assert_eq!((dots.len(), picked), (3, None));
        for pressed in [true, false] {
            frame(vec![
                egui::Event::PointerMoved(dots[2]),
                egui::Event::PointerButton {
                    pos: dots[2],
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
        assert_eq!(frame(Vec::new()).1, Some((context, 2)));
    }

    #[test]
    fn opening_and_cancelling_application_picker_keeps_the_action() {
        fn inspector_frame(
            ctx: &egui::Context,
            app: &mut App,
            profile: &mut Profile,
            events: Vec<egui::Event>,
        ) -> Vec<egui::epaint::ClippedShape> {
            let view = View {
                pinned: false,
                page: 0,
                path: Vec::new(),
                live: Live::default(),
            };
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(852.0, 742.0))),
                    events,
                    ..Default::default()
                },
                |ui| app.inspector(ui, profile, &view),
            );
            output.textures_delta.clear();
            output.shapes
        }
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut app = editor();
        let mut profile = Profile::new("Test", DeviceKind::Mk2);
        profile.pages[0].keys.insert(
            0,
            KeyConfig::new(actions::OPEN, json!({"path":"existing command"})),
        );
        let before = profile.clone();
        let shapes = inspector_frame(&ctx, &mut app, &mut profile, Vec::new());
        let pos = shapes
            .iter()
            .find_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape
                    && text.galley.job.text.contains("Applications…")
                {
                    Some(text.pos + text.galley.size() / 2.0)
                } else {
                    None
                }
            })
            .unwrap();
        for pressed in [true, false] {
            inspector_frame(
                &ctx,
                &mut app,
                &mut profile,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert!(app.app_picker.is_some());
        inspector_frame(&ctx, &mut app, &mut profile, Vec::new());
        inspector_frame(
            &ctx,
            &mut app,
            &mut profile,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(app.app_picker.is_none());
        assert_eq!(profile, before);
        assert!(app.dirty.is_empty());
    }
}

#[cfg(test)]
mod plugin_page_tests {
    use super::*;

    #[test]
    fn placement_uses_client_coordinates_and_scales_panel_edges() {
        let inner = Rect::from_min_size(pos2(38.0, 37.0), vec2(960.0, 800.0));
        let area = Rect::from_min_max(pos2(146.0, 622.0), pos2(534.0, 750.0));
        assert_eq!(
            plugin_page_placement(area, inner, 1.0),
            Some([146, 622, 388, 128])
        );

        let inner = Rect::from_min_size(pos2(-1000.0, 80.0), vec2(960.0, 640.0));
        let area = Rect::from_min_max(pos2(10.5, 20.5), pos2(111.5, 121.5));
        assert_eq!(
            plugin_page_placement(area, inner, 1.25),
            Some([13, 26, 126, 126])
        );
        let oversized = Rect::from_min_max(pos2(-20.0, -20.0), pos2(1200.0, 1000.0));
        assert_eq!(
            plugin_page_placement(oversized, inner, 1.0),
            Some([0, 0, 960, 640])
        );
    }

    #[test]
    fn collapsed_or_offscreen_panels_are_hidden() {
        let inner = Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 640.0));
        for area in [
            Rect::NOTHING,
            Rect::from_min_max(pos2(100.0, 200.0), pos2(100.0, 200.0)),
            Rect::from_min_max(pos2(10.0, 700.0), pos2(100.0, 800.0)),
        ] {
            assert_eq!(plugin_page_placement(area, inner, 1.0), None);
        }
    }
}

#[cfg(test)]
mod update_banner_tests {
    use super::*;

    /// Lays the banner out at most `max` wide, with the app's fonts.
    /// Returns the strip the banner may use and what it drew.
    fn layout(view: &BannerView, max: f32) -> (Rect, BannerLayout) {
        let ctx = egui::Context::default();
        apply(&ctx);
        let mut result = None;
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 800.0))),
            ..Default::default()
        };
        // The first pass loads the fonts; measure the second.
        for _ in 0..2 {
            let mut output = ctx.run_ui(input(), |ui| {
                ui.scope(|ui| {
                    let left = ui.min_rect().left();
                    let body = update_banner_body(ui, view, max);
                    let area =
                        Rect::from_x_y_ranges(left..=left + max, f32::NEG_INFINITY..=f32::INFINITY);
                    result = Some((area, body));
                });
            });
            output.textures_delta.clear();
        }
        result.expect("the banner was laid out")
    }

    fn views() -> Vec<BannerView<'static>> {
        vec![
            BannerView::Available {
                latest: "10.10.10",
                hint: None,
            },
            BannerView::Available {
                latest: "10.10.10",
                hint: Some("Download the new version from the release page."),
            },
            BannerView::Downloading { latest: "10.10.10" },
            BannerView::Failed {
                latest: "10.10.10",
                error: "curl failed: curl: (22) The requested URL returned error: 404",
            },
        ]
    }

    #[test]
    fn message_and_buttons_never_overlap() {
        // The banner may use 240..800 points.
        for max in [240.0, 320.0, 480.0, 640.0, 788.0, 800.0] {
            for view in views() {
                let (area, body) = layout(&view, max);
                let inside =
                    |r: Rect| r.left() >= area.left() - 0.5 && r.right() <= area.right() + 0.5;
                assert!(inside(body.message), "message leaves the banner at {max}");
                for (i, &(button, rect)) in body.buttons.iter().enumerate() {
                    assert!(inside(rect), "{button:?} leaves the banner at {max}");
                    assert!(
                        !rect.intersects(body.message),
                        "{button:?} covers the message at {max}"
                    );
                    for &(other, other_rect) in &body.buttons[i + 1..] {
                        assert!(
                            !rect.intersects(other_rect),
                            "{button:?} and {other:?} overlap at {max}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_smallest_window_fits_the_offer_on_one_row() {
        // The window is at least 852 wide, which leaves the banner 788.
        let views = views();
        let (_, wide) = layout(&views[0], 788.0);
        assert_eq!(wide.rows, BannerRows::One);
        let (_, narrow) = layout(&views[0], 240.0);
        assert_eq!(narrow.rows, BannerRows::Two);
    }

    #[test]
    fn the_banner_hugs_its_content() {
        assert_eq!(
            banner_shape(800.0, 300.0, 0.0, 350.0),
            (BannerRows::One, 674.0)
        );
        // Without buttons there is no gap to keep.
        assert_eq!(
            banner_shape(800.0, 300.0, 0.0, 0.0),
            (BannerRows::One, 300.0)
        );
        // A longer hint line widens the banner but does not split the row.
        assert_eq!(
            banner_shape(800.0, 200.0, 500.0, 200.0),
            (BannerRows::One, 500.0)
        );
    }

    #[test]
    fn a_narrow_banner_puts_the_buttons_under_the_message() {
        assert_eq!(
            banner_shape(640.0, 300.0, 0.0, 350.0),
            (BannerRows::Two, 350.0)
        );
        // Never wider than allowed; the message wraps instead.
        assert_eq!(
            banner_shape(240.0, 300.0, 0.0, 350.0),
            (BannerRows::Two, 240.0)
        );
        assert_eq!(
            banner_shape(240.0, 900.0, 0.0, 0.0),
            (BannerRows::Two, 240.0)
        );
    }

    #[test]
    fn buttons_depend_on_the_state_and_update_method() {
        let names = |view: &BannerView| -> Vec<BannerButton> {
            layout(view, 640.0).1.buttons.iter().map(|b| b.0).collect()
        };
        let views = views();
        let [available, manual, downloading, failed] = &views[..] else {
            panic!("four banner states");
        };
        assert_eq!(
            names(available),
            [
                BannerButton::UpdateNow,
                BannerButton::WhatsNew,
                BannerButton::Skip,
                BannerButton::Close
            ]
        );
        assert_eq!(
            names(manual),
            [
                BannerButton::WhatsNew,
                BannerButton::Skip,
                BannerButton::Close
            ]
        );
        assert!(names(downloading).is_empty());
        assert_eq!(names(failed), [BannerButton::TryAgain, BannerButton::Close]);
    }
}
