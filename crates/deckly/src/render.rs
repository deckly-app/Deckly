//! Key image rendering, shared by the editor canvas and the device.
//!
//! A key is drawn from its configuration and the global title style: a
//! custom image or the action's icon, then the title on top. The same pixels go to the screen
//! (at a larger size) and to the device (as a JPEG at the key size).

use crate::actions;
use crate::animation::{self, Animation};
use crate::plugins::{self, Mark, Overlay, PageTile};
use crate::protect::Look;
use crate::timer;
use ab_glyph::{Font, FontArc, PxScale, point};
use deckly_core::{
    DeviceModel, FeedbackMarks, ImageFormat, KeyConfig, KeyPress, MarkStyle, Orientation,
    RingStyle, Rotation, TitleAlign, TitleStyle, Turn, Wallpaper,
};
use deckly_draw::{
    Align, Title, blend, composite_layer, draw_centred, draw_face, draw_outlined, draw_title,
    fit_layer, fonts, line_width, premultiply,
};
use image::{ImageReader, Limits, Rgba, RgbaImage, imageops};
use std::collections::HashMap;
use std::f32::consts::TAU;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

const EMPTY: Rgba<u8> = Rgba([0, 0, 0, 255]);
const ICON_BACKGROUND: Rgba<u8> = Rgba([0, 0, 0, 255]);
const ICON_COLOR: [u8; 3] = [0xE6, 0xE7, 0xEA];
const RING_TRACK: [u8; 3] = [0x48, 0x4A, 0x50];
/// A protected key waiting for its gesture.
const GUARD_COLOR: [u8; 3] = [0xF5, 0xA5, 0x24];
const YES_COLOR: [u8; 3] = [0x3D, 0xD6, 0x8C];
const NO_COLOR: [u8; 3] = [0xF2, 0x5C, 0x54];
/// A running countdown, one about to end, and a paused one.
const TIMER_COLOR: [u8; 3] = [0x4C, 0xC2, 0xFF];
const TIMER_LAST_COLOR: [u8; 3] = [0xFF, 0x7A, 0x33];
const TIMER_PAUSED_COLOR: [u8; 3] = [0xFF, 0xD6, 0x4A];
/// The seconds in which a countdown is about to end.
const TIMER_LAST: u32 = 10;
const MAX_IMAGE_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Wallpapers are kept at most this large: more than any device panel or
/// the editor's largest grid needs.
pub const MAX_WALLPAPER_SIDE: u32 = 2048;
/// Decoded wallpapers kept; more start the cache over.
const MAX_WALLPAPERS: usize = 8;

/// Where a key sits under its page's wallpaper.
#[derive(Clone, Copy)]
pub struct Backdrop<'a> {
    pub wallpaper: &'a Wallpaper,
    pub model: &'a DeviceModel,
    /// The key, row by row as the user sees the keys.
    pub index: u8,
}

/// What a key shows that is not in its configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Live {
    /// The current page number, counted from 1.
    pub page: usize,
    /// The key is held down.
    pub pressed: bool,
    /// How far the folder's Auto Exit countdown is, in percent.
    pub exit: Option<u8>,
    /// The frame an animated key image shows; see [`Renderer::animate`].
    pub frame: u32,
    /// A protected key's gesture in progress.
    pub guard: Option<Look>,
    /// The countdown shown on this Timer key, if it has been started.
    pub timer: Option<timer::Display>,
}

/// A key of a confirmation screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Answer {
    Yes,
    No,
    /// With how much of the time before the screen closes is left, in
    /// percent.
    Back(u8),
}

impl Default for Live {
    fn default() -> Self {
        Self {
            page: 1,
            pressed: false,
            exit: None,
            frame: 0,
            guard: None,
            timer: None,
        }
    }
}

/// A custom picture as read from its file.
#[derive(Clone)]
enum Picture {
    Still(Arc<RgbaImage>),
    Animated(Arc<Animation>),
    /// The file is there but cannot be shown; the key shows a warning.
    Broken,
    /// No such file: the key shows its action's icon.
    Missing,
}

impl Picture {
    fn load(path: &Path) -> Self {
        let broken = |e: String| {
            eprintln!("deckly: cannot load key image {}: {e}", path.display());
            if path.exists() {
                Picture::Broken
            } else {
                Picture::Missing
            }
        };
        if animation::may_animate(path) {
            match animation::load(path) {
                Ok(Some(animation)) => return Picture::Animated(animation),
                Ok(None) => {}
                // The first picture may still be readable.
                Err(e) => {
                    return decode_image(path)
                        .map_or_else(|_| broken(e), |img| Self::Still(Arc::new(img)));
                }
            }
        }
        decode_image(path).map_or_else(broken, |img| Self::Still(Arc::new(img)))
    }

    /// The picture to show at `frame`.
    fn at(&self, frame: u32) -> Option<&RgbaImage> {
        match self {
            Picture::Still(img) => Some(img),
            Picture::Animated(a) => a.frame(frame as usize),
            Picture::Broken | Picture::Missing => None,
        }
    }
}

pub struct Renderer {
    /// Title style of keys that do not set their own.
    pub title_defaults: TitleStyle,
    /// How held keys are drawn. The device has no press effect of its own;
    /// the host sends a smaller picture.
    pub key_press: KeyPress,
    /// How the failure, success and Auto Exit marks look.
    pub marks: FeedbackMarks,
    title_font: Option<FontArc>,
    icon_font: Option<FontArc>,
    images: HashMap<PathBuf, Picture>,
    wallpapers: HashMap<PathBuf, Option<Arc<RgbaImage>>>,
}

impl Renderer {
    pub fn new() -> Self {
        Self {
            title_defaults: TitleStyle::default(),
            key_press: KeyPress::default(),
            marks: FeedbackMarks::default(),
            title_font: load_title_font(),
            icon_font: FontArc::try_from_slice(egui_phosphor::Variant::Regular.font_bytes()).ok(),
            images: HashMap::new(),
            wallpapers: HashMap::new(),
        }
    }

    /// Forgets decoded custom images so changed files are read again.
    pub fn clear_image_cache(&mut self) {
        self.images.clear();
        self.wallpapers.clear();
        animation::clear_cache();
    }

    /// Sets the frame an animated key shows at `now` and returns when the
    /// next one is due. Keys that do not move get frame 0 and no time.
    pub fn animate(
        &mut self,
        key: Option<&KeyConfig>,
        live: Live,
        now: Instant,
    ) -> (Live, Option<Instant>) {
        let path = key.and_then(|k| k.image.as_deref());
        match path.map(|p| self.picture(p)) {
            Some(Picture::Animated(a)) => {
                let (frame, next) = a.at(now.saturating_duration_since(animation::clock()));
                let frame = u32::try_from(frame).unwrap_or(0);
                (Live { frame, ..live }, Some(now + next))
            }
            _ => (Live { frame: 0, ..live }, None),
        }
    }

    /// Draws a key. `overlay` is what its plugin shows, for plugin keys.
    pub fn render(
        &mut self,
        key: Option<&KeyConfig>,
        size: u32,
        live: Live,
        overlay: Option<&Overlay>,
    ) -> RgbaImage {
        self.render_on(key, size, live, overlay, None)
    }

    /// Draws a key over its piece of the page's wallpaper, if it has one.
    pub fn render_on(
        &mut self,
        key: Option<&KeyConfig>,
        size: u32,
        live: Live,
        overlay: Option<&Overlay>,
        backdrop: Option<Backdrop<'_>>,
    ) -> RgbaImage {
        let size = size.clamp(8, 1024);
        let tile = backdrop.and_then(|b| self.wallpaper_tile(b, size));
        let Some(key) = key else {
            return tile.unwrap_or_else(|| RgbaImage::from_pixel(size, size, EMPTY));
        };
        let style = self.title_style(key);
        let custom = key.image.as_deref().map(|p| self.picture(p));
        let broken = matches!(custom, Some(Picture::Broken));
        // The user's own image wins over the plugin's.
        let picture = custom
            .as_ref()
            .and_then(|p| p.at(live.frame))
            .map(|src| fit_layer(src, size))
            .or_else(|| overlay?.image.as_ref().map(|i| fit_layer(&i.img, size)))
            .or_else(|| Some(self.page_picture(overlay?.page.as_ref()?, size)));
        let face = overlay.and_then(|o| o.face.as_deref());
        let mut img = match picture {
            Some(img) => img,
            // A face is drawn on the key's background, without an icon.
            None if face.is_some() || key.action == actions::TIMER => RgbaImage::new(size, size),
            None => {
                let mut img = RgbaImage::new(size, size);
                if key.action == actions::PAGE_INDICATOR {
                    if let Some(font) = &self.title_font {
                        draw_number(&mut img, font, live.page);
                    }
                } else if let Some(font) = &self.icon_font {
                    draw_icon(&mut img, font, actions::key_icon(key), size as f32 * 0.5);
                }
                img
            }
        };
        let title = shown_title(key, overlay);
        let title_shown = style.show && !title.trim().is_empty();
        if let Some(face) = face {
            // The user's own picture wins over the face's background.
            if let Some(bg) = face.face.background
                && custom.is_none()
            {
                let [r, g, b] = bg.0;
                img = RgbaImage::from_pixel(size, size, Rgba([r, g, b, 255]));
            }
            // It takes the place of the plugin's icon as well.
            let own = custom.is_some() && !broken;
            let icon = face.icon.as_ref().filter(|_| !own).map(|icon| &icon.img);
            draw_face(
                &mut img,
                &face.face,
                icon,
                &title_look(&style),
                size,
                style.show.then_some(title),
            );
        }
        if key.action == actions::TIMER {
            self.draw_timer(
                &mut img,
                key,
                live.timer,
                title_shown.then_some(style.align),
            );
        }
        // A face came with its title.
        if title_shown && face.is_none() {
            if key.action == actions::TIMER {
                draw_title_in_ring(&mut img, title, &title_look(&style), size);
            } else {
                draw_title(&mut img, title, &title_look(&style), size);
            }
        }
        if let Some(percent) = self.shown_exit(key, live) {
            draw_ring(&mut img, percent, &self.marks.folder_exit);
        }
        if overlay.is_some_and(|o| o.setup) {
            draw_setup_badge(&mut img);
        }
        // A picture that cannot be read keeps the fixed warning: it reports
        // a broken file, not how an action went.
        let broken_mark = MarkStyle::failure();
        let mark = self.shown_mark(overlay).or(broken.then_some(&broken_mark));
        if let Some(style) = mark
            && let Some(font) = &self.icon_font
        {
            draw_mark(&mut img, font, style);
        }
        let mut out = tile.unwrap_or_else(|| RgbaImage::from_pixel(size, size, EMPTY));
        let offset = if let Some(percent) = self.pressed_size(live) {
            let small = (size * u32::from(percent) / 100).clamp(1, size);
            img = imageops::resize(&img, small, small, imageops::FilterType::Triangle);
            (size - small) / 2
        } else {
            0
        };
        composite_layer(&mut out, &img, offset);
        if let Some(look) = live.guard {
            self.draw_guard(&mut out, look);
        }
        out
    }

    /// The countdown: a ring that empties clockwise around the time left.
    /// The time makes room for the title, wherever the user put that.
    fn draw_timer(
        &self,
        img: &mut RgbaImage,
        key: &KeyConfig,
        display: Option<timer::Display>,
        title: Option<TitleAlign>,
    ) {
        use egui_phosphor::regular as i;
        use timer::Display;
        let px = img.width() as f32;
        // A timer not started and a finished one have a whole ring.
        let (left, ring, color, glyph) = match display {
            None => {
                let seconds = timer::Config::read(&key.settings).seconds;
                (seconds, timer::RING, RING_TRACK, None)
            }
            Some(Display::Running { left, ring }) if left <= TIMER_LAST => {
                (left, ring, TIMER_LAST_COLOR, None)
            }
            Some(Display::Running { left, ring }) => (left, ring, TIMER_COLOR, None),
            Some(Display::Paused { left, ring }) => {
                (left, ring, TIMER_PAUSED_COLOR, Some(i::PAUSE))
            }
            Some(Display::Finished { lit }) => {
                let color = if lit { YES_COLOR } else { RING_TRACK };
                (0, timer::RING, color, Some(i::CHECK))
            }
        };
        let gone = (1.0 - f32::from(ring) / f32::from(timer::RING)) * TAU;
        draw_ring_with(img, RingStyle::MAX_SIZE, |angle| {
            if angle >= gone { color } else { RING_TRACK }
        });
        // The middle of the time and of the mark, as parts of the key.
        let (time_at, mark_at) = match title {
            None => (0.5, 0.25),
            Some(TitleAlign::Bottom) => (0.45, 0.22),
            Some(TitleAlign::Top) => (0.56, 0.8),
            Some(TitleAlign::Middle) => (0.72, 0.25),
        };
        if let Some(glyph) = glyph
            && let Some(font) = &self.icon_font
        {
            draw_icon_lifted(img, font, glyph, px * 0.2, color, 0.5 - mark_at);
        }
        if let Some(font) = &self.title_font {
            let text = timer::label(left);
            let room = if title == Some(TitleAlign::Middle) {
                0.6
            } else {
                0.76
            };
            let mut size = px * 0.28;
            let width = line_width(font, PxScale::from(size), &text);
            if width > px * room {
                size *= px * room / width;
            }
            let color = match display {
                Some(Display::Finished { lit: true }) => color,
                // Little of the ring is left to show it by then.
                Some(Display::Running { left, .. }) if left <= TIMER_LAST => color,
                _ => ICON_COLOR,
            };
            draw_outlined(img, font, &text, size, px * time_at + size * 0.35, color);
        }
    }

    /// A gesture over the key as the user designed it, at full size even
    /// while the key is drawn smaller for being held.
    fn draw_guard(&self, img: &mut RgbaImage, look: Look) {
        let ring = |color| RingStyle {
            visible: true,
            color,
            size: RingStyle::MAX_SIZE,
        };
        match look {
            Look::Hold(percent) => draw_ring(img, percent, &ring(GUARD_COLOR)),
            Look::Armed(left) => {
                dim(img);
                let size = img.width() as f32;
                if let Some(font) = &self.icon_font {
                    draw_icon_raised(
                        img,
                        font,
                        egui_phosphor::regular::HAND_TAP,
                        size * 0.4,
                        GUARD_COLOR,
                    );
                }
                if let Some(font) = &self.title_font {
                    draw_outlined(img, font, "Again", size * 0.17, size * 0.8, ICON_COLOR);
                }
                draw_ring(img, left, &ring(GUARD_COLOR));
            }
            Look::Done => draw_ring(img, 100, &ring(YES_COLOR)),
        }
    }

    /// A key of a confirmation screen: on black, or over its piece of the
    /// page's wallpaper on a dark plate that keeps it readable.
    pub fn answer(
        &mut self,
        answer: Answer,
        size: u32,
        backdrop: Option<Backdrop<'_>>,
    ) -> RgbaImage {
        use egui_phosphor::regular as i;
        let size = size.clamp(8, 1024);
        let mut img = match backdrop.and_then(|b| self.wallpaper_tile(b, size)) {
            Some(mut tile) => {
                draw_plate(&mut tile);
                tile
            }
            None => RgbaImage::from_pixel(size, size, EMPTY),
        };
        let (glyph, label, color) = match answer {
            Answer::Yes => (i::CHECK, "Yes", YES_COLOR),
            Answer::No => (i::X, "No", NO_COLOR),
            Answer::Back(_) => (i::ARROW_U_UP_LEFT, "Back", ICON_COLOR),
        };
        let px = size as f32;
        if let Some(font) = &self.icon_font {
            draw_icon_raised(&mut img, font, glyph, px * 0.42, color);
        }
        if let Some(font) = &self.title_font {
            draw_outlined(&mut img, font, label, px * 0.19, px * 0.82, ICON_COLOR);
        }
        if let Answer::Back(left) = answer {
            let track = RingStyle {
                visible: true,
                color: RING_TRACK,
                size: RingStyle::MAX_SIZE,
            };
            // The time left shows light on the dark track.
            draw_ring(&mut img, 100, &track);
            let light = RingStyle {
                color: ICON_COLOR,
                ..track
            };
            draw_ring(&mut img, left, &light);
        }
        img
    }

    /// [`Self::answer`] for the device.
    pub fn answer_image(
        &mut self,
        answer: Answer,
        model: &DeviceModel,
        orientation: Orientation,
        backdrop: Option<Backdrop<'_>>,
    ) -> Vec<u8> {
        let img = self.answer(answer, model.key_image_size, backdrop);
        encode_key(img, model, orientation)
    }

    /// The title style a key is drawn with.
    pub fn title_style(&self, key: &KeyConfig) -> TitleStyle {
        key.title_style
            .clone()
            .unwrap_or_else(|| self.title_defaults.clone())
    }

    /// Changes whenever anything that affects a key's pixels changes.
    pub fn key_hash(&self, key: Option<&KeyConfig>, live: Live, overlay: Option<&Overlay>) -> u64 {
        self.key_hash_on(key, live, overlay, None)
    }

    /// [`Self::key_hash`] for a key over a wallpaper.
    pub fn key_hash_on(
        &self,
        key: Option<&KeyConfig>,
        live: Live,
        overlay: Option<&Overlay>,
        backdrop: Option<Backdrop<'_>>,
    ) -> u64 {
        let mut h = DefaultHasher::new();
        hash_backdrop(backdrop, &mut h);
        if let Some(key) = key {
            // No overlay draws like an empty one, so a hidden mark that
            // comes and goes on a built-in key changes nothing.
            match overlay {
                Some(o) => o.hash(&mut h),
                None => Overlay::default().hash(&mut h),
            }
            // A hidden mark changes nothing; a shown one with its look.
            self.shown_mark(overlay).hash(&mut h);
            key.action.hash(&mut h);
            key.title.hash(&mut h);
            self.title_style(key).hash(&mut h);
            key.image.hash(&mut h);
            live.frame.hash(&mut h);
            // Multimedia icons and the switch below depend on settings.
            if key.action == actions::MULTIMEDIA {
                actions::str_setting(&key.settings, "media").hash(&mut h);
            }
            if key.action == actions::PAGE_INDICATOR {
                live.page.hash(&mut h);
            }
            if key.action == actions::TIMER {
                live.timer.hash(&mut h);
                if live.timer.is_none() {
                    timer::Config::read(&key.settings).seconds.hash(&mut h);
                }
            }
            if let Some(percent) = self.shown_exit(key, live) {
                percent.hash(&mut h);
                self.marks.folder_exit.hash(&mut h);
            }
            if key.action == actions::MULTI_ACTION_SWITCH {
                actions::switch_side(key).hash(&mut h);
            }
            self.pressed_size(live).hash(&mut h);
            live.guard.hash(&mut h);
        }
        h.finish()
    }

    /// Changes whenever a confirmation screen key's pixels change.
    pub fn answer_hash(&self, answer: Answer, backdrop: Option<Backdrop<'_>>) -> u64 {
        let mut h = DefaultHasher::new();
        hash_backdrop(backdrop, &mut h);
        ("confirm-answer", answer).hash(&mut h);
        h.finish()
    }

    /// The look of the failure or success mark a key shows, unless the user
    /// hid that mark.
    pub fn shown_mark(&self, overlay: Option<&Overlay>) -> Option<&MarkStyle> {
        let style = match overlay?.mark? {
            Mark::Alert => &self.marks.failure,
            Mark::Ok => &self.marks.success,
        };
        style.visible.then_some(style)
    }

    /// How far the Auto Exit ring on a folder's Exit key is, unless the user
    /// hid the ring.
    fn shown_exit(&self, key: &KeyConfig, live: Live) -> Option<u8> {
        if key.action != actions::PARENT_FOLDER || !self.marks.folder_exit.visible {
            return None;
        }
        live.exit
    }

    /// The size a key is drawn at in percent, when it is drawn smaller.
    fn pressed_size(&self, live: Live) -> Option<u8> {
        (live.pressed && self.key_press.shrink).then_some(self.key_press.size)
    }

    /// Key image for the device: its size, the model's and the user's
    /// orientation, and the model's file format.
    #[cfg(test)]
    pub fn device_image(
        &mut self,
        key: Option<&KeyConfig>,
        live: Live,
        overlay: Option<&Overlay>,
        model: &DeviceModel,
        orientation: Orientation,
    ) -> Vec<u8> {
        self.device_image_on(key, live, overlay, model, orientation, None)
    }

    /// [`Self::device_image`] for a key over a wallpaper.
    pub fn device_image_on(
        &mut self,
        key: Option<&KeyConfig>,
        live: Live,
        overlay: Option<&Overlay>,
        model: &DeviceModel,
        orientation: Orientation,
        backdrop: Option<Backdrop<'_>>,
    ) -> Vec<u8> {
        let img = self.render_on(key, model.key_image_size, live, overlay, backdrop);
        encode_key(img, model, orientation)
    }

    /// A page's wallpaper picture, decoded once.
    pub fn wallpaper(&mut self, path: &Path) -> Option<Arc<RgbaImage>> {
        if !self.wallpapers.contains_key(path) && self.wallpapers.len() >= MAX_WALLPAPERS {
            self.wallpapers.clear();
        }
        self.wallpapers
            .entry(path.to_owned())
            .or_insert_with(|| match decode_wallpaper(path) {
                Ok(img) => Some(Arc::new(img)),
                Err(e) => {
                    eprintln!("deckly: cannot load wallpaper {}: {e}", path.display());
                    None
                }
            })
            .clone()
    }

    fn wallpaper_tile(&mut self, backdrop: Backdrop<'_>, size: u32) -> Option<RgbaImage> {
        let src = self.wallpaper(&backdrop.wallpaper.image)?;
        wallpaper_tile(
            &src,
            backdrop.wallpaper,
            backdrop.model,
            backdrop.index,
            size,
        )
    }

    fn page_picture(&mut self, page: &PageTile, size: u32) -> RgbaImage {
        let icon = page.icon.as_deref().map(|path| self.picture(path));
        page_tile(
            icon.as_ref().and_then(|picture| picture.at(0)),
            page.number,
            self.title_font.as_ref(),
            size,
        )
    }

    fn picture(&mut self, path: &Path) -> Picture {
        if let Some(picture) = self.images.get(path) {
            return picture.clone();
        }
        let picture = Picture::load(path);
        // Keep animation frames only in the shared, bounded cache.
        if !matches!(picture, Picture::Animated(_)) {
            self.images.insert(path.to_owned(), picture.clone());
        }
        picture
    }
}

/// The part of a picture of `src` pixels a wallpaper shows across a panel
/// of `panel` pixels: left, top, width and height, in picture pixels.
pub fn wallpaper_view(src: (u32, u32), wallpaper: &Wallpaper, panel: (u32, u32)) -> [f32; 4] {
    let (sw, sh) = (src.0.max(1) as f32, src.1.max(1) as f32);
    let (pw, ph) = (panel.0.max(1) as f32, panel.1.max(1) as f32);
    // At the lowest zoom the picture just covers the panel.
    let cover = (pw / sw).max(ph / sh);
    let zoom = f32::from(
        wallpaper
            .zoom
            .clamp(Wallpaper::MIN_ZOOM, Wallpaper::MAX_ZOOM),
    ) / 100.0;
    let scale = cover * zoom;
    let (w, h) = ((pw / scale).min(sw), (ph / scale).min(sh));
    let end = f32::from(Wallpaper::END);
    let cx = f32::from(wallpaper.x.min(Wallpaper::END)) / end * sw;
    let cy = f32::from(wallpaper.y.min(Wallpaper::END)) / end * sh;
    let left = (cx - w / 2.0).clamp(0.0, sw - w);
    let top = (cy - h / 2.0).clamp(0.0, sh - h);
    [left, top, w, h]
}

/// One key's piece of a wallpaper at `size` pixels. The panel includes the
/// gaps between keys, so the picture runs on behind the frame between them.
pub fn wallpaper_tile(
    src: &RgbaImage,
    wallpaper: &Wallpaper,
    model: &DeviceModel,
    index: u8,
    size: u32,
) -> Option<RgbaImage> {
    let rect = *model.key_rects().get(usize::from(index))?;
    let panel = model.panel_size();
    let [left, top, w, h] = wallpaper_view(src.dimensions(), wallpaper, panel);
    let (fx, fy) = (w / panel.0.max(1) as f32, h / panel.1.max(1) as f32);
    let (x0, y0) = (left + rect.x as f32 * fx, top + rect.y as f32 * fy);
    let (x1, y1) = (x0 + rect.size as f32 * fx, y0 + rect.size as f32 * fy);
    let (sw, sh) = src.dimensions();
    let (cx, cy) = (x0.floor() as u32, y0.floor() as u32);
    if cx >= sw || cy >= sh {
        return None;
    }
    let cw = (x1.ceil() as u32).min(sw).saturating_sub(cx).max(1);
    let ch = (y1.ceil() as u32).min(sh).saturating_sub(cy).max(1);
    let mut piece = imageops::crop_imm(src, cx, cy, cw, ch).to_image();
    premultiply(&mut piece);
    for px in piece.pixels_mut() {
        px.0[3] = 255;
    }
    let size = size.clamp(1, 1024);
    Some(imageops::resize(
        &piece,
        size,
        size,
        imageops::FilterType::Triangle,
    ))
}

/// The whole panel of a wallpaper at `width` pixels, for the editor.
pub fn wallpaper_panel(
    src: &RgbaImage,
    wallpaper: &Wallpaper,
    model: &DeviceModel,
    width: u32,
) -> RgbaImage {
    let panel = model.panel_size();
    let width = width.clamp(1, MAX_WALLPAPER_SIDE);
    let height = ((width as f32 * panel.1 as f32 / panel.0.max(1) as f32).round() as u32).max(1);
    let [left, top, w, h] = wallpaper_view(src.dimensions(), wallpaper, panel);
    let (cx, cy) = (left.floor() as u32, top.floor() as u32);
    let cw = ((left + w).ceil() as u32)
        .min(src.width())
        .saturating_sub(cx)
        .max(1);
    let ch = ((top + h).ceil() as u32)
        .min(src.height())
        .saturating_sub(cy)
        .max(1);
    let piece = imageops::crop_imm(src, cx, cy, cw, ch).to_image();
    imageops::resize(&piece, width, height, imageops::FilterType::Triangle)
}

/// Reads a wallpaper and keeps it no larger than [`MAX_WALLPAPER_SIDE`].
pub fn decode_wallpaper(path: &Path) -> Result<RgbaImage, String> {
    let img = plugins::decode_picture(path)?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err("the picture is empty".into());
    }
    let longest = w.max(h);
    if longest <= MAX_WALLPAPER_SIDE {
        return Ok(img);
    }
    let scale = MAX_WALLPAPER_SIDE as f32 / longest as f32;
    let (nw, nh) = (
        ((w as f32 * scale).round() as u32).max(1),
        ((h as f32 * scale).round() as u32).max(1),
    );
    Ok(imageops::resize(
        &img,
        nw,
        nh,
        imageops::FilterType::Triangle,
    ))
}

/// A Go to Page key's picture: a white tile in the middle of the key with
/// the page's icon on it, or its number. Icons made of white lines turn black
/// to show on it. Sizes are the official app's, for a 72 px key.
fn page_tile(
    icon: Option<&RgbaImage>,
    number: usize,
    font: Option<&FontArc>,
    size: u32,
) -> RgbaImage {
    let unit = size as f32 / 72.0;
    let mut img = RgbaImage::from_pixel(size, size, ICON_BACKGROUND);
    let tile = ((28.0 * unit).round() as u32).clamp(1, size);
    let corner = (size - tile) / 2;
    let side = tile as f32;
    let radius = 3.0 * unit;
    for y in 0..tile {
        for x in 0..tile {
            // How far past the straight edges, towards a rounded corner.
            let past = |v: u32| (radius - v as f32 - 0.5).max(v as f32 + 0.5 - side + radius);
            let (dx, dy) = (past(x).max(0.0), past(y).max(0.0));
            let cover = (radius + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0);
            blend(
                &mut img,
                (corner + x) as i32,
                (corner + y) as i32,
                [255; 3],
                cover,
            );
        }
    }
    let inner = ((22.0 * unit).round() as u32).clamp(1, tile);
    if let Some(icon) = icon {
        let mut scaled = imageops::resize(icon, inner, inner, imageops::FilterType::Lanczos3);
        let white_lines = icon
            .pixels()
            .all(|p| p.0[3] < 32 || p.0[..3].iter().all(|&c| c >= 200));
        if white_lines {
            for px in scaled.pixels_mut() {
                px.0[..3].fill(0);
            }
        }
        let at = i64::from((size - inner) / 2);
        imageops::overlay(&mut img, &scaled, at, at);
    } else if let Some(font) = font {
        let text = number.to_string();
        let px = inner as f32 * if text.len() > 2 { 0.56 } else { 0.8 };
        draw_centred(&mut img, font, &text, px, [0; 3]);
    }
    img
}

/// A title style as the drawing crate takes it.
fn title_look(style: &TitleStyle) -> Title<'_> {
    Title {
        color: style.color,
        size: style.size,
        align: match style.align {
            TitleAlign::Top => Align::Top,
            TitleAlign::Middle => Align::Middle,
            TitleAlign::Bottom => Align::Bottom,
        },
        font: &style.font,
        bold: style.bold,
        italic: style.italic,
        underline: style.underline,
    }
}

/// The user's title, else the one the key's plugin set.
fn shown_title<'a>(key: &'a KeyConfig, overlay: Option<&'a Overlay>) -> &'a str {
    if key.title.trim().is_empty() {
        overlay.and_then(|o| o.title.as_deref()).unwrap_or("")
    } else {
        &key.title
    }
}

/// What of a wallpaper shows under a key, for its hash.
fn hash_backdrop(backdrop: Option<Backdrop<'_>>, h: &mut DefaultHasher) {
    if let Some(b) = backdrop {
        b.wallpaper.hash(h);
        (b.model.columns, b.model.rows, b.model.key_image_size).hash(h);
        b.model.panel_size().hash(h);
        b.index.hash(h);
    }
}

/// A dark rounded plate over a wallpaper slice, so a confirmation answer
/// reads on any picture while the wallpaper still shows around it.
fn draw_plate(img: &mut RgbaImage) {
    let size = img.width() as f32;
    let inset = size * 0.06;
    let radius = size * 0.2;
    let half = size / 2.0 - inset;
    let center = size / 2.0;
    for y in 0..img.height() {
        for x in 0..img.width() {
            let (dx, dy) = (
                (x as f32 + 0.5 - center).abs() - (half - radius),
                (y as f32 + 0.5 - center).abs() - (half - radius),
            );
            let outside = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius;
            let cover = (0.5 - outside).clamp(0.0, 1.0) * 0.85;
            if cover > 0.0 {
                blend(img, x as i32, y as i32, [0, 0, 0], cover);
            }
        }
    }
}

/// Darkens a picture so what is drawn over it stands out.
fn dim(img: &mut RgbaImage) {
    for px in img.pixels_mut() {
        for c in &mut px.0[..3] {
            *c /= 3;
        }
    }
}

/// An icon centred across the key and a little above its middle, leaving
/// room for a word below.
fn draw_icon_raised(img: &mut RgbaImage, font: &FontArc, glyph: &str, px: f32, color: [u8; 3]) {
    draw_icon_lifted(img, font, glyph, px, color, 0.12);
}

/// An icon above the middle by a part of the key, or below it.
fn draw_icon_lifted(
    img: &mut RgbaImage,
    font: &FontArc,
    glyph: &str,
    px: f32,
    color: [u8; 3],
    lift: f32,
) {
    let mut layer = RgbaImage::new(img.width(), img.height());
    draw_icon_colored(&mut layer, font, glyph, px, color);
    let lift = (img.height() as f32 * lift).round() as i64;
    imageops::overlay(img, &layer, 0, -lift);
}

/// A Timer key's title, moved in from the edge to sit inside the ring.
fn draw_title_in_ring(img: &mut RgbaImage, title: &str, look: &Title, size: u32) {
    let shift = (size as f32 * 0.13).round() as i64;
    let shift = match look.align {
        Align::Top => shift,
        Align::Middle => 0,
        Align::Bottom => -shift,
    };
    let mut layer = RgbaImage::new(size, size);
    draw_title(&mut layer, title, look, size);
    imageops::overlay(img, &layer, 0, shift);
}

/// Short feedback over the dimmed key: a failure or success icon.
fn draw_mark(img: &mut RgbaImage, font: &FontArc, style: &MarkStyle) {
    dim(img);
    let percent = style.size.clamp(MarkStyle::MIN_SIZE, MarkStyle::MAX_SIZE);
    let size = img.width() as f32 * f32::from(percent) / 100.0;
    draw_icon_colored(img, font, mark_glyph(&style.icon), size, style.color);
}

/// A small yellow badge with an exclamation mark in the top right corner:
/// the key's plugin waits to be set up.
fn draw_setup_badge(img: &mut RgbaImage) {
    const YELLOW: [u8; 3] = [255, 196, 46];
    const DARK: [u8; 3] = [38, 30, 8];
    let size = img.width() as f32;
    let radius = size * 0.13;
    let (cx, cy) = (size - radius * 1.45, radius * 1.45);
    let from = (cx - radius * 1.3).max(0.0) as u32;
    let to = (cy + radius * 1.3).ceil() as u32;
    for y in 0..to.min(img.height()) {
        for x in from..img.width() {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            let away = (dx * dx + dy * dy).sqrt();
            // How much of the pixel a shape covers, from its signed distance.
            let cover = |distance: f32| (0.5 - distance).clamp(0.0, 1.0);
            let bar = (dx.abs() - radius * 0.15).max((dy + radius * 0.2).abs() - radius * 0.38);
            let dot = (dx * dx + (dy - radius * 0.5).powi(2)).sqrt() - radius * 0.18;
            for (color, covered) in [
                (DARK, cover(away - radius * 1.18)),
                (YELLOW, cover(away - radius)),
                (DARK, cover(bar.min(dot))),
            ] {
                if covered > 0.0 {
                    blend(img, x as i32, y as i32, color, covered);
                }
            }
        }
    }
}

/// The glyph of a mark icon named in the settings; unknown names show the
/// warning sign.
pub fn mark_glyph(name: &str) -> &'static str {
    use egui_phosphor::regular as i;
    match name {
        "warning-circle" => i::WARNING_CIRCLE,
        "warning-octagon" => i::WARNING_OCTAGON,
        "x-circle" => i::X_CIRCLE,
        "x-square" => i::X_SQUARE,
        "x" => i::X,
        "prohibit" => i::PROHIBIT,
        "thumbs-down" => i::THUMBS_DOWN,
        "smiley-sad" => i::SMILEY_SAD,
        "bug" => i::BUG,
        "check-circle" => i::CHECK_CIRCLE,
        "check" => i::CHECK,
        "check-square" => i::CHECK_SQUARE,
        "check-fat" => i::CHECK_FAT,
        "seal-check" => i::SEAL_CHECK,
        "thumbs-up" => i::THUMBS_UP,
        "smiley" => i::SMILEY,
        "star" => i::STAR,
        "heart" => i::HEART,
        "sparkle" => i::SPARKLE,
        _ => i::WARNING,
    }
}

/// The Auto Exit countdown: a ring around the key's picture that fills
/// clockwise from the top.
fn draw_ring(img: &mut RgbaImage, percent: u8, style: &RingStyle) {
    let filled = f32::from(percent.min(100)) / 100.0 * TAU;
    draw_ring_with(img, style.size, |angle| {
        if angle <= filled {
            style.color
        } else {
            RING_TRACK
        }
    });
}

/// A ring whose diameter is `size` percent of the key. `color` gets the
/// angle, clockwise from the top.
fn draw_ring_with(img: &mut RgbaImage, ring: u8, color: impl Fn(f32) -> [u8; 3]) {
    let size = img.width() as f32;
    let diameter = f32::from(ring.clamp(RingStyle::MIN_SIZE, RingStyle::MAX_SIZE)) / 100.0;
    let half_width = size * 0.03;
    // The whole ring stays on the key at the largest size.
    let radius = (size * diameter / 2.0).min(size / 2.0 - half_width);
    let center = size / 2.0;
    for y in 0..img.height() {
        for x in 0..img.width() {
            let (dx, dy) = (x as f32 + 0.5 - center, y as f32 + 0.5 - center);
            let cover = half_width + 0.5 - ((dx * dx + dy * dy).sqrt() - radius).abs();
            if cover > 0.0 {
                let angle = dx.atan2(-dy).rem_euclid(TAU);
                blend(img, x as i32, y as i32, color(angle), cover);
            }
        }
    }
}

/// Turns a key-sized image for the user's orientation and the model, then
/// encodes it in the model's format.
pub fn encode_key(img: RgbaImage, model: &DeviceModel, orientation: Orientation) -> Vec<u8> {
    let img = turn(turn_image(img, orientation.turn()), model.rotation);
    let rgb = image::DynamicImage::ImageRgba8(img).into_rgb8();
    let mut out = Vec::new();
    let result = match model.image_format() {
        ImageFormat::Jpeg => rgb.write_with_encoder(
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90),
        ),
        ImageFormat::Bmp => rgb.write_with_encoder(image::codecs::bmp::BmpEncoder::new(&mut out)),
    };
    if let Err(e) = result {
        eprintln!("deckly: key image encoding failed: {e}");
    }
    out
}

fn turn_image(img: RgbaImage, turn: Turn) -> RgbaImage {
    match turn {
        Turn::None => img,
        Turn::Quarter => imageops::rotate90(&img),
        Turn::Half => imageops::rotate180(&img),
        Turn::ThreeQuarters => imageops::rotate270(&img),
    }
}

/// Applies a model's upload rotation.
fn turn(img: RgbaImage, rotation: Rotation) -> RgbaImage {
    turn_image(
        img,
        match rotation {
            Rotation::None => Turn::None,
            Rotation::Half => Turn::Half,
            Rotation::Clockwise => Turn::Quarter,
            Rotation::CounterClockwise => Turn::ThreeQuarters,
        },
    )
}

/// Loads a screensaver picture and cuts it into one key-sized image per
/// key, row by row as the user sees the keys.
pub fn screensaver_keys(path: &Path, model: &DeviceModel) -> Result<Vec<RgbaImage>, String> {
    let img = decode_file(path)?;
    Ok(cut_keys(&img, model))
}

/// Cuts a panel-sized picture into key images. A picture of another size is
/// stretched to the panel first.
pub fn cut_keys(img: &RgbaImage, model: &DeviceModel) -> Vec<RgbaImage> {
    let (w, h) = model.panel_size();
    let resized;
    let panel = if img.dimensions() == (w, h) {
        img
    } else {
        resized = imageops::resize(img, w, h, imageops::FilterType::Triangle);
        &resized
    };
    model
        .key_rects()
        .iter()
        .map(|r| imageops::crop_imm(panel, r.x, r.y, r.size, r.size).to_image())
        .collect()
}

/// Highest JPEG quality tried for a standby image, the lowest, and the step
/// between tries (as the official app does).
const STANDBY_QUALITY: (u8, u8, u8) = (98, 71, 4);

/// Encodes a standby picture for a model's screen: stretched to the screen,
/// turned like key images (not by the user's orientation), and JPEG with
/// the best quality that fits the model's limit.
pub fn standby_jpeg(img: &RgbaImage, model: &DeviceModel) -> Result<Vec<u8>, String> {
    let screen = model
        .screen
        .ok_or_else(|| format!("{} has no standby image", model.name))?;
    let sized = imageops::resize(
        img,
        screen.width,
        screen.height,
        imageops::FilterType::Triangle,
    );
    let rgb = image::DynamicImage::ImageRgba8(turn(sized, model.rotation)).into_rgb8();
    let (top, bottom, step) = STANDBY_QUALITY;
    let mut quality = top;
    while quality >= bottom {
        let mut out = Vec::new();
        rgb.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
            &mut out, quality,
        ))
        .map_err(|e| e.to_string())?;
        if out.len() <= screen.standby_max_bytes as usize {
            return Ok(out);
        }
        quality -= step;
    }
    Err("the image does not fit on the device even at low quality".into())
}

/// Base colour of the standby picture where neither light reaches.
const STANDBY_BASE: [f32; 3] = [8.0, 8.0, 12.0];
/// Where the two standby lights sit, as fractions of the panel.
const STANDBY_LIGHTS: [(f32, f32); 2] = [(0.075, 0.05), (0.925, 0.95)];
/// Radius of each light, in half panel heights.
const STANDBY_LIGHT_RADIUS: f32 = 1.05;

/// Deckly's own standby picture, an aurora: blue light from the top left
/// and violet from the bottom right, the logo's colours, meeting in indigo
/// over a near-black screen. The screen shows only through the key windows,
/// so it is one smooth picture with no centre that any grid can frame.
pub fn default_standby(model: &DeviceModel) -> RgbaImage {
    let (w, h) = model.panel_size();
    let unit = (h as f32 / 2.0).max(1.0);
    let lights = STANDBY_LIGHTS.map(|(fx, fy)| (fx * w as f32, fy * h as f32));
    let colors = [crate::logo::FROM, crate::logo::TO].map(|c| c.map(f32::from));
    RgbaImage::from_fn(w, h, |x, y| {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let mut light = [0.0f32; 3];
        for ((lx, ly), color) in lights.iter().zip(&colors) {
            // Distances in half panel heights keep each light round.
            let d2 = ((px - lx) / unit).powi(2) + ((py - ly) / unit).powi(2);
            let strength = (-d2 / (STANDBY_LIGHT_RADIUS * STANDBY_LIGHT_RADIUS)).exp();
            for (l, c) in light.iter_mut().zip(color) {
                *l += c * strength;
            }
        }
        // Soft tone curve so the overlap mixes instead of clipping.
        let mut out = [0u8; 4];
        for ((o, base), l) in out.iter_mut().zip(STANDBY_BASE).zip(light) {
            let v = base + 255.0 * (1.0 - (-l / 255.0 * 1.1).exp());
            *o = v.round().clamp(0.0, 255.0) as u8;
        }
        out[3] = 255;
        Rgba(out)
    })
}

/// Decodes any supported picture file within the size limits.
pub fn decode_file(path: &Path) -> Result<RgbaImage, String> {
    let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if len > MAX_IMAGE_FILE_BYTES {
        return Err("file is too large".into());
    }
    let mut reader = ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader.decode().map_err(|e| e.to_string())?.into_rgba8())
}

fn decode_image(path: &Path) -> Result<RgbaImage, String> {
    let img = plugins::decode_picture(path)?;
    // Square crop from the center, like "fill".
    let (w, h) = img.dimensions();
    let side = w.min(h);
    Ok(imageops::crop_imm(&img, (w - side) / 2, (h - side) / 2, side, side).to_image())
}

/// The default title font, bold, as titles were drawn before they had a
/// font of their own.
pub(crate) fn load_title_font() -> Option<FontArc> {
    fonts::face("", true, false).map(|f| f.font)
}

fn draw_icon(img: &mut RgbaImage, font: &FontArc, glyph: &str, px: f32) {
    draw_icon_colored(img, font, glyph, px, ICON_COLOR);
}

fn draw_icon_colored(img: &mut RgbaImage, font: &FontArc, glyph: &str, px: f32, color: [u8; 3]) {
    let Some(c) = glyph.chars().next() else {
        return;
    };
    let g = font
        .glyph_id(c)
        .with_scale_and_position(PxScale::from(px), point(0.0, 0.0));
    let Some(outline) = font.outline_glyph(g) else {
        return;
    };
    let b = outline.px_bounds();
    let (w, h) = (img.width() as f32, img.height() as f32);
    let ox = ((w - b.width()) / 2.0).round() as i32;
    let oy = ((h - b.height()) / 2.0).round() as i32;
    outline.draw(|x, y, cov| blend(img, ox + x as i32, oy + y as i32, color, cov));
}

/// The page number, large and centred, for Page Indicator keys.
fn draw_number(img: &mut RgbaImage, font: &FontArc, number: usize) {
    let text = number.to_string();
    let px = img.width() as f32 * if text.len() > 2 { 0.36 } else { 0.48 };
    draw_centred(img, font, &text, px, ICON_COLOR);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transparent_pixels_become_black() {
        let mut src = RgbaImage::from_pixel(64, 64, Rgba([255, 255, 255, 0]));
        for y in 24..40 {
            for x in 24..40 {
                src.put_pixel(x, y, Rgba([0, 200, 0, 255]));
            }
        }
        let mut out = RgbaImage::from_pixel(32, 32, EMPTY);
        composite_layer(&mut out, &fit_layer(&src, 32), 0);
        assert_eq!(out.get_pixel(1, 1).0, [0, 0, 0, 255]);
        assert_eq!(out.get_pixel(16, 16).0, [0, 200, 0, 255]);
    }

    #[test]
    fn renders_requested_sizes() {
        let mut r = Renderer::new();
        assert_eq!(
            r.render(None, 72, Live::default(), None).dimensions(),
            (72, 72)
        );
        let mut key = KeyConfig::new(actions::WEBSITE, json!({}));
        key.title = "Hello\nWorld".into();
        assert_eq!(
            r.render(Some(&key), 96, Live::default(), None).dimensions(),
            (96, 96)
        );
        assert_eq!(
            r.render(Some(&key), 0, Live::default(), None).dimensions(),
            (8, 8)
        );
    }

    fn titled(style: TitleStyle) -> KeyConfig {
        let mut key = KeyConfig::new(actions::HOTKEY, json!({}));
        key.title = "Agh".into();
        key.title_style = Some(TitleStyle {
            align: TitleAlign::Middle,
            ..style
        });
        key
    }

    fn lit(img: &RgbaImage) -> usize {
        img.pixels().filter(|p| p.0[0] > 128).count()
    }

    fn faced(face: deckly_plugin_host::Face, icon: Option<plugins::Image>) -> Overlay {
        Overlay {
            face: Some(Arc::new(plugins::ShownFace { face, icon })),
            ..Overlay::default()
        }
    }

    #[test]
    fn faces_are_drawn_and_change_the_hash() {
        use deckly_plugin_host::{Color, Face};
        let mut r = Renderer::new();
        let key = KeyConfig::new("com.example.counter.count", json!({}));
        let draw =
            |r: &mut Renderer, o: &Overlay| r.render(Some(&key), 72, Live::default(), Some(o));
        let hash = |r: &Renderer, o: &Overlay| r.key_hash(Some(&key), Live::default(), Some(o));
        let empty = draw(&mut r, &faced(Face::new(), None));
        // An empty face draws nothing, not even the action's fallback icon.
        assert_eq!(lit(&empty), 0);
        let one = faced(Face::new().value("1").label("Count"), None);
        let two = faced(Face::new().value("2").label("Count"), None);
        assert!(lit(&draw(&mut r, &one)) > 0);
        assert_ne!(draw(&mut r, &one), draw(&mut r, &two));
        assert_ne!(hash(&r, &one), hash(&r, &two));
        assert_eq!(
            hash(&r, &one),
            hash(&r, &faced(Face::new().value("1").label("Count"), None))
        );
        // A long value shrinks to fit instead of running off the key.
        let long = draw(
            &mut r,
            &faced(Face::new().value("12345678901234567890"), None),
        );
        let edge = |img: &RgbaImage| (0..72).filter(|&y| img.get_pixel(0, y).0[0] > 128).count();
        assert_eq!(edge(&long), 0);
        // The progress bar fills from the left in the accent colour.
        let bar = faced(
            Face::new().progress(0.5).accent(Color::rgb(0, 255, 0)),
            None,
        );
        let img = draw(&mut r, &bar);
        assert_eq!(img.get_pixel(10, 66).0[..3], [0, 255, 0]);
        assert_ne!(img.get_pixel(60, 66).0[..3], [0, 255, 0]);
        // A background fills the key.
        let red = draw(
            &mut r,
            &faced(Face::new().background(Color::rgb(200, 0, 0)), None),
        );
        assert_eq!(red.get_pixel(36, 5).0[..3], [200, 0, 0]);
        // An icon shows above the value.
        let white = Arc::new(plugins::KeyImage {
            id: 7,
            img: RgbaImage::from_pixel(8, 8, Rgba([255, 255, 255, 255])),
        });
        let with_icon = draw(&mut r, &faced(Face::new(), Some(white)));
        assert_eq!(with_icon.get_pixel(36, 28).0[..3], [255, 255, 255]);
    }

    #[test]
    fn a_face_label_follows_the_title_style_until_the_user_types_a_title() {
        use deckly_plugin_host::Face;
        let mut r = Renderer::new();
        let labelled = faced(Face::new().label("LABEL"), None);
        let bare = faced(Face::new(), None);
        let mut draw = |title: &str, align, show, overlay: &Overlay| {
            let mut key = KeyConfig::new("com.example.counter.count", json!({}));
            key.title = title.into();
            key.title_style = Some(TitleStyle {
                align,
                show,
                ..TitleStyle::default()
            });
            r.render(Some(&key), 72, Live::default(), Some(overlay))
        };
        for align in TitleAlign::ALL {
            let label = draw("", align, true, &labelled);
            assert_eq!(label, draw("LABEL", align, true, &bare));
            assert_ne!(label, draw("", align, true, &bare));
            assert_eq!(
                draw("T", align, true, &labelled),
                draw("T", align, true, &bare)
            );
            assert_eq!(
                draw("", align, false, &labelled),
                draw("", align, false, &bare)
            );
        }
        assert_ne!(
            draw("", TitleAlign::Top, true, &labelled),
            draw("", TitleAlign::Bottom, true, &labelled)
        );
    }

    #[test]
    fn font_options_change_the_pixels_and_the_hash() {
        let mut r = Renderer::new();
        let plain = titled(TitleStyle::default());
        let base = r.render(Some(&plain), 144, Live::default(), None);
        let base_hash = r.key_hash(Some(&plain), Live::default(), None);
        let variants = [
            TitleStyle {
                bold: false,
                ..TitleStyle::default()
            },
            TitleStyle {
                italic: true,
                ..TitleStyle::default()
            },
            TitleStyle {
                underline: true,
                ..TitleStyle::default()
            },
        ];
        for style in variants {
            let key = titled(style.clone());
            assert_ne!(r.render(Some(&key), 144, Live::default(), None), base);
            assert_ne!(r.key_hash(Some(&key), Live::default(), None), base_hash);
        }
        let underlined = titled(TitleStyle {
            underline: true,
            ..TitleStyle::default()
        });
        let img = r.render(Some(&underlined), 144, Live::default(), None);
        assert!(lit(&img) > lit(&base));
    }

    #[test]
    fn pictures_of_plugins_look_as_their_keys_do_here() {
        let style = TitleStyle::default();
        let (ours, theirs) = (title_look(&style), Title::default());
        assert_eq!(format!("{ours:?}"), format!("{theirs:?}"));

        let mut r = Renderer::new();
        let key = KeyConfig::new("com.example.a.b".to_owned(), json!({}));
        let face = deckly_plugin_host::Face::new().label("CPU").value("42%");
        let overlay = Overlay {
            title: Some("Load".into()),
            face: Some(Arc::new(plugins::ShownFace {
                face: face.clone(),
                icon: None,
            })),
            ..Overlay::default()
        };
        let shown = deckly_draw::Shown {
            face: Some(&face),
            title: "Load",
            ..Default::default()
        };
        assert_eq!(
            r.render(Some(&key), 144, Live::default(), Some(&overlay)),
            deckly_draw::draw_key(RgbaImage::from_pixel(144, 144, EMPTY), &shown)
        );
    }

    #[test]
    fn a_missing_font_family_draws_with_the_default_font() {
        let mut r = Renderer::new();
        let default = titled(TitleStyle::default());
        let missing = titled(TitleStyle {
            font: "No Such Font Family 1234".into(),
            ..TitleStyle::default()
        });
        assert_eq!(
            r.render(Some(&missing), 72, Live::default(), None),
            r.render(Some(&default), 72, Live::default(), None)
        );
        // Still a different style, so choosing the font re-renders the key.
        assert_ne!(
            r.key_hash(Some(&missing), Live::default(), None),
            r.key_hash(Some(&default), Live::default(), None)
        );
    }

    #[test]
    fn animated_keys_show_the_frame_of_the_moment() {
        use crate::animation::testing;
        let path = testing::temp("key.gif");
        testing::gif(&path, 32, &[([255, 0, 0], 100), ([0, 0, 255], 100)]);
        let mut r = Renderer::new();
        let mut key = KeyConfig::new(actions::HOTKEY, json!({}));
        key.image = Some(path.clone());
        let start = animation::clock();
        let (first, next) = r.animate(Some(&key), Live::default(), start);
        assert_eq!(first.frame, 0);
        assert_eq!(next, Some(start + std::time::Duration::from_millis(100)));
        let later = start + std::time::Duration::from_millis(150);
        let (second, next) = r.animate(Some(&key), Live::default(), later);
        assert_eq!(second.frame, 1);
        assert_eq!(next, Some(start + std::time::Duration::from_millis(200)));
        assert_ne!(
            r.key_hash(Some(&key), first, None),
            r.key_hash(Some(&key), second, None)
        );
        let red = r.render(Some(&key), 72, first, None);
        let blue = r.render(Some(&key), 72, second, None);
        assert_eq!(red.get_pixel(4, 4).0, [255, 0, 0, 255]);
        assert_eq!(blue.get_pixel(4, 4).0, [0, 0, 255, 255]);
        for model in DeviceModel::ALL {
            let data = r.device_image(Some(&key), second, None, model, Orientation::Standard);
            let decoded = image::load_from_memory(&data).unwrap();
            assert_eq!(decoded.width(), model.key_image_size);
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn keys_that_do_not_move_ask_for_no_wakeups() {
        let mut r = Renderer::new();
        let still = KeyConfig::new(actions::HOTKEY, json!({}));
        let live = Live {
            frame: 7,
            ..Live::default()
        };
        let now = Instant::now();
        assert_eq!(r.animate(Some(&still), live, now), (Live::default(), None));
        assert_eq!(r.animate(None, live, now).1, None);
    }

    #[test]
    fn a_broken_picture_shows_a_warning() {
        use crate::animation::testing;
        let path = testing::temp("broken.gif");
        std::fs::write(&path, b"GIF89a broken").unwrap();
        let mut r = Renderer::new();
        let mut key = KeyConfig::new(actions::HOTKEY, json!({}));
        key.image = Some(path.clone());
        let (live, next) = r.animate(Some(&key), Live::default(), Instant::now());
        assert_eq!(next, None);
        let img = r.render(Some(&key), 72, live, None);
        let amber = img
            .pixels()
            .filter(|p| p.0[0] > 200 && p.0[1] > 140 && p.0[2] < 100)
            .count();
        assert!(amber > 20, "no warning sign drawn");
        // A missing file is not broken: the action's icon, no warning.
        key.image = Some(testing::temp("missing.gif"));
        let img = r.render(Some(&key), 72, live, None);
        assert_eq!(
            img.pixels()
                .filter(|p| p.0[0] > 200 && p.0[1] > 140 && p.0[2] < 100)
                .count(),
            0
        );
        let _ = std::fs::remove_file(path);
    }

    /// A picture whose red channel counts across and green down.
    fn ramp(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| {
            Rgba([
                (x * 255 / w.max(2)) as u8,
                (y * 255 / h.max(2)) as u8,
                0,
                255,
            ])
        })
    }

    #[test]
    fn the_wallpaper_view_covers_the_panel_and_stays_inside_the_picture() {
        let mut wall = Wallpaper::new("w.png".into());
        // A square picture on a wide panel: full width, a band of height.
        let [l, t, w, h] = wallpaper_view((1000, 1000), &wall, (480, 272));
        assert_eq!((l, w), (0.0, 1000.0));
        assert!((h - 1000.0 * 272.0 / 480.0).abs() < 0.01);
        assert!((t - (1000.0 - h) / 2.0).abs() < 0.01);
        wall.zoom = 200;
        let [_, _, w2, h2] = wallpaper_view((1000, 1000), &wall, (480, 272));
        assert!((w2 - 500.0).abs() < 0.01 && (h2 - h / 2.0).abs() < 0.01);
        // Far corners stop at the picture's edges.
        wall.x = 0;
        wall.y = Wallpaper::END;
        let [l, t, w, h] = wallpaper_view((1000, 1000), &wall, (480, 272));
        assert_eq!(l, 0.0);
        assert!((t + h - 1000.0).abs() < 0.01 && w <= 1000.0);
        // Out-of-range values and empty sizes do not escape either.
        let wild = Wallpaper {
            zoom: 0,
            x: u16::MAX,
            y: u16::MAX,
            ..Wallpaper::new("w.png".into())
        };
        let [l, t, w, h] = wallpaper_view((0, 0), &wild, (0, 0));
        assert!(l >= 0.0 && t >= 0.0 && l + w <= 1.0 && t + h <= 1.0);
    }

    #[test]
    fn wallpapers_split_across_the_keys_of_every_model() {
        let src = ramp(960, 540);
        let wall = Wallpaper::new("w.png".into());
        for model in DeviceModel::ALL {
            let count = model.key_count();
            let tiles: Vec<RgbaImage> = (0..count)
                .map(|i| wallpaper_tile(&src, &wall, model, i, 72).unwrap())
                .collect();
            assert!(
                tiles.iter().all(|t| t.dimensions() == (72, 72)),
                "{}",
                model.name
            );
            assert!(wallpaper_tile(&src, &wall, model, count, 72).is_none());
            let at = |i: u8| tiles[usize::from(i)].get_pixel(36, 36).0;
            let cols = model.columns;
            for i in 0..count {
                // Left to right the picture runs on; top to bottom too.
                if i % cols + 1 < cols {
                    assert!(at(i)[0] < at(i + 1)[0], "{} key {i}", model.name);
                }
                if i + cols < count && model.rows > 1 {
                    assert!(at(i)[1] < at(i + cols)[1], "{} key {i}", model.name);
                }
            }
        }
    }

    #[test]
    fn confirmation_answers_keep_the_wallpaper_and_stay_readable() {
        let path = std::env::temp_dir().join(format!("deckly-wall-{}.png", uuid::Uuid::new_v4()));
        // A bright, busy picture: stripes of white and yellow.
        let mut busy = RgbaImage::new(400, 300);
        for (x, _, px) in busy.enumerate_pixels_mut() {
            *px = if (x / 6) % 2 == 0 {
                Rgba([255, 255, 255, 255])
            } else {
                Rgba([250, 220, 40, 255])
            };
        }
        busy.save(&path).unwrap();
        let wall = Wallpaper::new(path.clone());
        let model = DeviceModel::of(deckly_core::DeviceKind::Mk2);
        let backdrop = |index| {
            Some(Backdrop {
                wallpaper: &wall,
                model,
                index,
            })
        };
        let mut r = Renderer::new();
        let empty = r.render_on(None, 72, Live::default(), None, backdrop(4));
        for answer in [Answer::Yes, Answer::No, Answer::Back(40)] {
            let img = r.answer(answer, 72, backdrop(4));
            assert_eq!(img.dimensions(), (72, 72));
            // The corner still shows the wallpaper, as an empty key would.
            assert_eq!(img.get_pixel(0, 0), empty.get_pixel(0, 0));
            // Inside, a dark plate sits under the answer.
            let center = img.get_pixel(36, 8).0;
            assert!(center[..3].iter().all(|&c| c < 80), "{answer:?} {center:?}");
            // The wallpaper and its place change the hash; no wallpaper
            // draws exactly as before.
            assert_ne!(
                r.answer_hash(answer, backdrop(4)),
                r.answer_hash(answer, None)
            );
            assert_ne!(
                r.answer_hash(answer, backdrop(4)),
                r.answer_hash(answer, backdrop(5))
            );
            let plain = r.answer(answer, 72, None);
            assert_eq!(plain.get_pixel(0, 0).0, [0, 0, 0, 255]);
            let jpeg = r.answer_image(answer, model, Orientation::Standard, backdrop(4));
            assert_eq!(
                image::load_from_memory(&jpeg).unwrap().width(),
                model.key_image_size
            );
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn keys_draw_over_their_piece_of_the_wallpaper() {
        let path = std::env::temp_dir().join(format!("deckly-wall-{}.png", uuid::Uuid::new_v4()));
        RgbaImage::from_pixel(400, 300, Rgba([20, 160, 90, 255]))
            .save(&path)
            .unwrap();
        let wall = Wallpaper::new(path.clone());
        let model = DeviceModel::of(deckly_core::DeviceKind::Mk2);
        let backdrop = |index| {
            Some(Backdrop {
                wallpaper: &wall,
                model,
                index,
            })
        };
        let mut r = Renderer::new();
        // Empty keys and action icons show it; the title still draws.
        let empty = r.render_on(None, 72, Live::default(), None, backdrop(0));
        assert_eq!(empty.get_pixel(2, 2).0, [20, 160, 90, 255]);
        let mut key = KeyConfig::new(actions::HOTKEY, json!({}));
        key.title = "Hi".into();
        let drawn = r.render_on(Some(&key), 72, Live::default(), None, backdrop(1));
        assert_eq!(drawn.get_pixel(2, 2).0, [20, 160, 90, 255]);
        assert_ne!(drawn, empty);
        // A see-through key picture lets it through; an opaque one covers it.
        let half = std::env::temp_dir().join(format!("deckly-half-{}.png", uuid::Uuid::new_v4()));
        let mut picture = RgbaImage::from_pixel(64, 64, Rgba([255, 255, 255, 0]));
        for y in 0..64 {
            for x in 32..64 {
                picture.put_pixel(x, y, Rgba([200, 0, 0, 255]));
            }
        }
        picture.save(&half).unwrap();
        key.title.clear();
        key.image = Some(half.clone());
        let mixed = r.render_on(Some(&key), 72, Live::default(), None, backdrop(2));
        assert_eq!(mixed.get_pixel(4, 36).0, [20, 160, 90, 255]);
        assert_eq!(mixed.get_pixel(68, 36).0, [200, 0, 0, 255]);
        // The piece, the page's wallpaper and its place all change the hash.
        let plain = r.key_hash(Some(&key), Live::default(), None);
        let first = r.key_hash_on(Some(&key), Live::default(), None, backdrop(2));
        let other = r.key_hash_on(Some(&key), Live::default(), None, backdrop(3));
        assert!(plain != first && first != other);
        let moved = Wallpaper {
            x: 0,
            ..wall.clone()
        };
        let moved_hash = r.key_hash_on(
            Some(&key),
            Live::default(),
            None,
            Some(Backdrop {
                wallpaper: &moved,
                model,
                index: 2,
            }),
        );
        assert_ne!(moved_hash, first);
        // Device images keep their size and format.
        let data = r.device_image_on(
            None,
            Live::default(),
            None,
            model,
            Orientation::Standard,
            backdrop(14),
        );
        let decoded = image::load_from_memory(&data).unwrap();
        assert_eq!(decoded.width(), model.key_image_size);
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(half);
    }

    #[test]
    fn held_actions_leave_the_wallpaper_in_place() {
        let files = tempfile::tempdir().unwrap();
        let wall_path = files.path().join("wall.png");
        RgbaImage::from_fn(256, 256, |x, y| Rgba([x as u8, y as u8, 160, 255]))
            .save(&wall_path)
            .unwrap();
        let wallpaper = Wallpaper::new(wall_path);
        let model = DeviceModel::of(deckly_core::DeviceKind::Mini);
        let size = model.key_image_size;
        let backdrop = Some(Backdrop {
            wallpaper: &wallpaper,
            model,
            index: 0,
        });
        let mut r = Renderer::new();
        r.key_press.size = 60;
        let down = Live {
            pressed: true,
            ..Live::default()
        };
        let background = r.render_on(None, size, down, None, backdrop);
        let mut key = KeyConfig::new(actions::HOTKEY, json!({}));
        let held = r.render_on(Some(&key), size, down, None, backdrop);
        assert_eq!(
            held.get_pixel(4, size / 2),
            background.get_pixel(4, size / 2)
        );
        assert_ne!(held, background);

        // An opaque image with a baked-in red background and yellow icon
        // shrinks as one piece, revealing the wallpaper around it.
        let opaque = files.path().join("opaque.png");
        RgbaImage::from_fn(size, size, |x, y| {
            if (size / 3..size * 2 / 3).contains(&x) && (size / 3..size * 2 / 3).contains(&y) {
                Rgba([250, 240, 0, 255])
            } else {
                Rgba([220, 0, 0, 255])
            }
        })
        .save(&opaque)
        .unwrap();
        key.image = Some(opaque);
        let held = r.render_on(Some(&key), size, down, None, backdrop);
        assert_eq!(
            held.get_pixel(4, size / 2),
            background.get_pixel(4, size / 2)
        );
        assert_eq!(held.get_pixel(size / 4, size / 2).0, [220, 0, 0, 255]);
        assert_eq!(held.get_pixel(size / 2, size / 2).0, [250, 240, 0, 255]);
        let device = r.device_image_on(
            Some(&key),
            down,
            None,
            model,
            Orientation::Standard,
            backdrop,
        );
        assert_eq!(
            image::load_from_memory(&device).unwrap().into_rgba8(),
            turn(held, model.rotation),
        );
        let transparent = files.path().join("transparent.png");
        let mut picture = image::open(key.image.as_ref().unwrap())
            .unwrap()
            .into_rgba8();
        for pixel in picture.pixels_mut().filter(|p| p.0[1] == 0) {
            pixel.0[3] = 0;
        }
        picture.save(&transparent).unwrap();
        key.image = Some(transparent);
        let held = r.render_on(Some(&key), size, down, None, backdrop);
        assert_eq!(
            held.get_pixel(size / 4, size / 2),
            background.get_pixel(size / 4, size / 2)
        );
        assert_eq!(held.get_pixel(size / 2, size / 2).0, [250, 240, 0, 255]);
    }

    #[test]
    fn a_missing_wallpaper_leaves_the_keys_as_they_were() {
        let wall = Wallpaper::new("does/not/exist.png".into());
        let model = DeviceModel::of(deckly_core::DeviceKind::Mk2);
        let backdrop = Some(Backdrop {
            wallpaper: &wall,
            model,
            index: 0,
        });
        let mut r = Renderer::new();
        let key = KeyConfig::new(actions::HOTKEY, json!({}));
        assert_eq!(
            r.render_on(Some(&key), 72, Live::default(), None, backdrop),
            r.render(Some(&key), 72, Live::default(), None)
        );
        assert_eq!(
            r.render_on(None, 72, Live::default(), None, backdrop),
            r.render(None, 72, Live::default(), None)
        );
    }

    #[test]
    fn large_wallpapers_are_kept_small() {
        let path = std::env::temp_dir().join(format!("deckly-big-{}.png", uuid::Uuid::new_v4()));
        RgbaImage::from_pixel(4000, 100, Rgba([1, 2, 3, 255]))
            .save(&path)
            .unwrap();
        let img = decode_wallpaper(&path).unwrap();
        assert_eq!(img.width(), MAX_WALLPAPER_SIDE);
        assert_eq!(img.height(), 51);
        let panel = wallpaper_panel(
            &img,
            &Wallpaper::new(path.clone()),
            &DeviceModel::ALL[0],
            380,
        );
        assert_eq!(panel.width(), 380);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn missing_custom_image_falls_back_to_icon() {
        let mut r = Renderer::new();
        let mut key = KeyConfig::new(actions::HOTKEY, json!({}));
        key.image = Some("does/not/exist.png".into());
        let img = r.render(Some(&key), 72, Live::default(), None);
        assert_eq!(img.get_pixel(0, 0), &ICON_BACKGROUND);
    }

    #[test]
    fn resetting_custom_image_restores_builtin_and_live_plugin_pixels() {
        let path = std::env::temp_dir().join(format!("deckly-reset-{}.png", uuid::Uuid::new_v4()));
        RgbaImage::from_pixel(288, 288, Rgba([150, 30, 40, 255]))
            .save(&path)
            .unwrap();
        let mut renderer = Renderer::new();
        for action in [actions::HOTKEY, "test.plugin.action"] {
            let mut key = KeyConfig::new(action, json!({"keep":"settings"}));
            let plugin = (action == "test.plugin.action").then(|| Overlay {
                image: Some(std::sync::Arc::new(plugins::KeyImage {
                    id: 17,
                    img: RgbaImage::from_pixel(72, 72, Rgba([10, 60, 200, 255])),
                })),
                ..Default::default()
            });
            let default = renderer.render(Some(&key), 72, Live::default(), plugin.as_ref());
            let default_hash = renderer.key_hash(Some(&key), Live::default(), plugin.as_ref());
            key.image = Some(path.clone());
            let custom = renderer.render(Some(&key), 72, Live::default(), plugin.as_ref());
            assert_ne!(custom, default);
            assert_ne!(
                renderer.key_hash(Some(&key), Live::default(), plugin.as_ref()),
                default_hash
            );
            key.image = None;
            assert_eq!(
                renderer.render(Some(&key), 72, Live::default(), plugin.as_ref()),
                default
            );
            assert_eq!(
                renderer.key_hash(Some(&key), Live::default(), plugin.as_ref()),
                default_hash
            );
            assert_eq!(key.settings, json!({"keep":"settings"}));
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn device_images_fit_every_model() {
        let mut r = Renderer::new();
        let mut key = KeyConfig::new(actions::HOTKEY, json!({}));
        key.title = "Title".into();
        for model in DeviceModel::ALL {
            let data = r.device_image(
                Some(&key),
                Live::default(),
                None,
                model,
                Orientation::Standard,
            );
            let magic: &[u8] = match model.image_format() {
                ImageFormat::Jpeg => &[0xFF, 0xD8],
                ImageFormat::Bmp => b"BM",
            };
            assert_eq!(&data[..2], magic, "{}", model.name);
            assert!(data.len() < deckly_device::protocol::MAX_IMAGE_BYTES);
            let decoded = image::load_from_memory(&data).unwrap();
            assert_eq!(decoded.width(), model.key_image_size);
            assert_eq!(decoded.height(), model.key_image_size);
        }
    }

    #[test]
    fn device_images_are_turned_per_model() {
        // A key with a white top-left corner shows where that corner lands.
        let path = std::env::temp_dir().join(format!("deckly-corner-{}.png", std::process::id()));
        let mut src = RgbaImage::from_pixel(80, 80, Rgba([0, 0, 0, 255]));
        for y in 0..20 {
            for x in 0..20 {
                src.put_pixel(x, y, Rgba([255, 255, 255, 255]));
            }
        }
        src.save(&path).unwrap();
        let mut key = KeyConfig::new(actions::HOTKEY, json!({}));
        key.image = Some(path.clone());
        let mut r = Renderer::new();
        let mut corner = |kind, orientation| {
            let model = DeviceModel::of(kind);
            let img = image::load_from_memory(&r.device_image(
                Some(&key),
                Live::default(),
                None,
                model,
                orientation,
            ))
            .unwrap()
            .into_luma8();
            let s = model.key_image_size - 1;
            let bright = |x, y| img.get_pixel(x, y)[0] > 128;
            [bright(0, 0), bright(s, 0), bright(s, s), bright(0, s)]
        };
        use deckly_core::DeviceKind as K;
        // Corners in order: top left, top right, bottom right, bottom left.
        let standard = Orientation::Standard;
        assert_eq!(corner(K::Plus, standard), [true, false, false, false]);
        assert_eq!(corner(K::Mk2, standard), [false, false, true, false]);
        assert_eq!(corner(K::Mini, standard), [false, true, false, false]);
        assert_eq!(corner(K::PlusXl, standard), [false, false, false, true]);
        // Upside down adds half a turn on top of the model's own.
        let flipped = Orientation::UpsideDown;
        assert_eq!(corner(K::Plus, flipped), [false, false, true, false]);
        assert_eq!(corner(K::Mk2, flipped), [true, false, false, false]);
        assert_eq!(corner(K::Mini, flipped), [false, false, false, true]);
        // Icon turns: 90° turns content a quarter counter-clockwise, 270° a
        // quarter clockwise, on top of the MK.2's half turn.
        assert_eq!(
            corner(K::Mk2, Orientation::Rotate90),
            [false, true, false, false]
        );
        assert_eq!(
            corner(K::Mk2, Orientation::Rotate180),
            [true, false, false, false]
        );
        assert_eq!(
            corner(K::Mk2, Orientation::Rotate270),
            [false, false, false, true]
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn screensaver_is_cut_at_key_positions() {
        let model = DeviceModel::of(deckly_core::DeviceKind::Mk2);
        let mut panel = RgbaImage::from_pixel(480, 272, Rgba([0, 0, 0, 255]));
        // Mark the top-left pixel of the last key's window.
        panel.put_pixel(408, 200, Rgba([255, 0, 0, 255]));
        let keys = cut_keys(&panel, model);
        assert_eq!(keys.len(), 15);
        assert!(keys.iter().all(|k| k.dimensions() == (72, 72)));
        assert_eq!(keys[14].get_pixel(0, 0), &Rgba([255, 0, 0, 255]));
        assert_eq!(keys[0].get_pixel(0, 0), &Rgba([0, 0, 0, 255]));
        // Any picture size is stretched to the panel.
        let small = RgbaImage::new(10, 10);
        assert_eq!(cut_keys(&small, model).len(), 15);
        let missing = screensaver_keys(Path::new("does/not/exist.png"), model);
        assert!(missing.is_err());
    }

    #[test]
    fn default_standby_is_an_aurora_on_every_model() {
        for model in DeviceModel::ALL {
            let img = default_standby(model);
            assert_eq!(img.dimensions(), model.panel_size(), "{}", model.name);
            let keys = cut_keys(&img, model);
            let mid = model.key_image_size / 2;
            let first = keys[0].get_pixel(mid, mid).0;
            let last = keys[keys.len() - 1].get_pixel(mid, mid).0;
            // Blue leads at the top left, violet at the bottom right.
            assert!(first[2] > first[0] && first[1] > first[0], "{}", model.name);
            assert!(last[0] > last[1] && last[2] > last[0], "{}", model.name);
            // No key window is left pitch black.
            for key in &keys {
                assert!(key.pixels().all(|p| p.0[2] >= 12), "{}", model.name);
            }
        }
    }

    #[test]
    fn standby_image_fits_the_screen() {
        let mk2 = DeviceModel::of(deckly_core::DeviceKind::Mk2);
        let jpeg = standby_jpeg(&default_standby(mk2), mk2).unwrap();
        assert!(jpeg.len() <= 194_560);
        let decoded = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (480, 272));
        // Noise needs lower quality but still fits.
        let mut noise = RgbaImage::new(480, 272);
        let mut seed = 1u32;
        for px in noise.pixels_mut() {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let [a, b, c, _] = seed.to_le_bytes();
            *px = Rgba([a, b, c, 255]);
        }
        assert!(standby_jpeg(&noise, mk2).unwrap().len() <= 194_560);
        let plus = DeviceModel::of(deckly_core::DeviceKind::Plus);
        assert!(standby_jpeg(&noise, plus).is_err());
    }

    #[test]
    fn a_page_icon_sits_dark_on_a_white_tile() {
        let mut icon = RgbaImage::from_pixel(32, 32, Rgba([255, 255, 255, 0]));
        for x in 0..32 {
            for y in 12..20 {
                icon.put_pixel(x, y, Rgba([255, 255, 255, 255]));
            }
        }
        let img = page_tile(Some(&icon), 1, None, 72);
        assert_eq!(*img.get_pixel(2, 2), ICON_BACKGROUND);
        // The tile above the icon's bar, and the bar itself, turned black.
        assert_eq!(*img.get_pixel(36, 24), Rgba([255, 255, 255, 255]));
        assert!(img.get_pixel(36, 36).0[0] < 64);
        // A picture in colour keeps them.
        let photo = RgbaImage::from_pixel(32, 32, Rgba([200, 30, 30, 255]));
        assert!(page_tile(Some(&photo), 1, None, 72).get_pixel(36, 36).0[0] > 150);
    }

    #[test]
    fn a_page_without_a_usable_icon_shows_its_number() {
        let mut r = Renderer::new();
        let key = KeyConfig::new(actions::GO_TO_PAGE, json!({"page": 2}));
        let page = |number, icon: Option<&str>| Overlay {
            page: Some(PageTile {
                number,
                icon: icon.map(PathBuf::from),
            }),
            ..Overlay::default()
        };
        let mut draw = |overlay: &Overlay| r.render(Some(&key), 72, Live::default(), Some(overlay));
        let two = draw(&page(2, None));
        assert_eq!(*two.get_pixel(25, 25), Rgba([255, 255, 255, 255]));
        assert_ne!(two, draw(&page(3, None)));
        assert_eq!(two, draw(&page(2, Some("no/such/icon.svg"))));
    }

    #[test]
    fn a_key_with_its_own_image_shows_no_tile() {
        let mut r = Renderer::new();
        let dir = std::env::temp_dir().join(format!("deckly-tile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("own.png");
        RgbaImage::from_pixel(8, 8, Rgba([10, 200, 10, 255]))
            .save(&file)
            .unwrap();
        let mut key = KeyConfig::new(actions::GO_TO_PAGE, json!({"page": 2}));
        key.image = Some(file);
        let overlay = Overlay {
            page: Some(PageTile {
                number: 2,
                icon: None,
            }),
            ..Overlay::default()
        };
        let img = r.render(Some(&key), 72, Live::default(), Some(&overlay));
        assert!(img.get_pixel(36, 36).0[1] > 150);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn page_indicator_shows_the_live_page() {
        let mut r = Renderer::new();
        let key = KeyConfig::new(actions::PAGE_INDICATOR, json!({}));
        let one = Live::default();
        let two = Live { page: 2, ..one };
        assert_ne!(
            r.key_hash(Some(&key), one, None),
            r.key_hash(Some(&key), two, None)
        );
        assert_ne!(
            r.render(Some(&key), 72, one, None),
            r.render(Some(&key), 72, two, None)
        );
        // A three-digit page still fits.
        assert_eq!(
            r.render(Some(&key), 72, Live { page: 100, ..one }, None)
                .width(),
            72
        );
        // Other keys do not depend on the page.
        let other = KeyConfig::new(actions::HOTKEY, json!({}));
        assert_eq!(
            r.key_hash(Some(&other), one, None),
            r.key_hash(Some(&other), two, None)
        );
    }

    #[test]
    fn timer_draws_and_hashes_each_second_and_state() {
        let mut r = Renderer::new();
        let key = KeyConfig::new(actions::TIMER, json!({ "seconds": 60 }));
        let live = |timer| Live {
            timer,
            ..Live::default()
        };
        let views = [
            None,
            Some(timer::Display::Running {
                left: 60,
                ring: 9000,
            }),
            Some(timer::Display::Running {
                left: 59,
                ring: 9000,
            }),
            Some(timer::Display::Paused {
                left: 59,
                ring: 9000,
            }),
            Some(timer::Display::Finished { lit: true }),
            Some(timer::Display::Finished { lit: false }),
        ];
        for [a, b] in views.array_windows() {
            assert_ne!(
                r.key_hash(Some(&key), live(*a), None),
                r.key_hash(Some(&key), live(*b), None)
            );
            assert_ne!(
                r.render(Some(&key), 72, live(*a), None),
                r.render(Some(&key), 72, live(*b), None)
            );
        }
        let different_preset = KeyConfig::new(actions::TIMER, json!({ "seconds": 61 }));
        assert_ne!(
            r.key_hash(Some(&key), Live::default(), None),
            r.key_hash(Some(&different_preset), Live::default(), None)
        );
    }

    #[test]
    fn a_protected_key_shows_its_gesture_over_its_picture() {
        let mut r = Renderer::new();
        let key = KeyConfig::new(actions::HOTKEY, json!({}));
        let at = |look| Live {
            guard: Some(look),
            ..Live::default()
        };
        let idle = r.render(Some(&key), 72, Live::default(), None);
        for look in [Look::Hold(0), Look::Hold(50), Look::Armed(70), Look::Done] {
            let img = r.render(Some(&key), 72, at(look), None);
            assert_eq!(img.dimensions(), (72, 72));
            assert_ne!(img, idle, "{look:?}");
            assert_ne!(
                r.key_hash(Some(&key), at(look), None),
                r.key_hash(Some(&key), Live::default(), None)
            );
        }
        assert_ne!(
            r.key_hash(Some(&key), at(Look::Hold(40)), None),
            r.key_hash(Some(&key), at(Look::Hold(41)), None)
        );
        // The hold ring fills clockwise from the top in the guard colour.
        let half = r.render(Some(&key), 72, at(Look::Hold(50)), None);
        let px = |img: &RgbaImage, x, y| img.get_pixel(x, y).0;
        assert!(px(&half, 69, 36)[0] > 200 && px(&half, 69, 36)[2] < 100);
        // The rest is the dark track.
        assert!(px(&half, 2, 36)[0] < 128);
        // On a key drawn smaller while held the ring stays at full size.
        let held = Live {
            pressed: true,
            guard: Some(Look::Hold(100)),
            ..Live::default()
        };
        let img = r.render(Some(&key), 72, held, None);
        assert!(px(&img, 36, 2)[0] > 200);
        // Device images come out at the model's size.
        let model = DeviceModel::of(deckly_core::DeviceKind::Mk2);
        let jpeg = r.device_image(
            Some(&key),
            at(Look::Done),
            None,
            model,
            Orientation::Standard,
        );
        let decoded = image::load_from_memory(&jpeg).unwrap();
        assert_eq!(decoded.width(), model.key_image_size);
    }

    #[test]
    fn confirmation_answers_are_distinct_and_key_sized() {
        let mut r = Renderer::new();
        let model = DeviceModel::of(deckly_core::DeviceKind::Mini);
        let answers = [Answer::Yes, Answer::No, Answer::Back(100), Answer::Back(50)];
        let images: Vec<RgbaImage> = answers.iter().map(|&a| r.answer(a, 80, None)).collect();
        for (i, img) in images.iter().enumerate() {
            assert_eq!(img.dimensions(), (80, 80));
            // Something is drawn on the black key.
            assert!(img.pixels().any(|p| p.0[..3] != [0, 0, 0]));
            for other in &images[i + 1..] {
                assert_ne!(img, other);
            }
        }
        let hashes: std::collections::HashSet<u64> =
            answers.iter().map(|&a| r.answer_hash(a, None)).collect();
        assert_eq!(hashes.len(), answers.len());
        let bmp = r.answer_image(Answer::Yes, model, Orientation::Standard, None);
        let decoded = image::load_from_memory(&bmp).unwrap();
        assert_eq!(decoded.width(), model.key_image_size);
    }

    #[test]
    fn the_exit_key_shows_its_countdown_as_a_ring() {
        let mut r = Renderer::new();
        let key = KeyConfig::new(actions::PARENT_FOLDER, json!({}));
        let other = KeyConfig::new(actions::HOTKEY, json!({}));
        let at = |percent| Live {
            exit: Some(percent),
            ..Live::default()
        };
        assert_ne!(
            r.key_hash(Some(&key), at(40), None),
            r.key_hash(Some(&key), at(41), None)
        );
        assert_ne!(
            r.key_hash(Some(&key), Live::default(), None),
            r.key_hash(Some(&key), at(0), None)
        );
        let bright = |img: &RgbaImage, x, y| img.get_pixel(x, y).0[0] > 128;
        // It fills clockwise from the top, so half of it is the right side.
        let half = r.render(Some(&key), 72, at(50), None);
        assert!(bright(&half, 64, 36));
        assert!(!bright(&half, 7, 36));
        assert!(bright(&r.render(Some(&key), 72, at(100), None), 7, 36));
        // Other keys do not depend on the countdown.
        assert_eq!(
            r.key_hash(Some(&other), Live::default(), None),
            r.key_hash(Some(&other), at(50), None)
        );
        assert_eq!(
            r.render(Some(&other), 72, Live::default(), None),
            r.render(Some(&other), 72, at(50), None)
        );
    }

    fn marked(mark: Mark) -> Overlay {
        Overlay {
            mark: Some(mark),
            ..Overlay::default()
        }
    }

    #[test]
    fn hidden_marks_are_not_drawn_and_send_nothing() {
        let mut r = Renderer::new();
        let key = KeyConfig::new(actions::HOTKEY, json!({}));
        let live = Live::default();
        let plain = r.render(Some(&key), 72, live, None);
        let plain_hash = r.key_hash(Some(&key), live, None);
        for mark in [Mark::Alert, Mark::Ok] {
            let overlay = marked(mark);
            r.marks = FeedbackMarks::default();
            assert_ne!(r.render(Some(&key), 72, live, Some(&overlay)), plain);
            assert_ne!(r.key_hash(Some(&key), live, Some(&overlay)), plain_hash);
            r.marks.failure.visible = false;
            r.marks.success.visible = false;
            assert_eq!(r.render(Some(&key), 72, live, Some(&overlay)), plain);
            // The same hash: the device gets no new image.
            assert_eq!(r.key_hash(Some(&key), live, Some(&overlay)), plain_hash);
        }
        // Hiding one leaves the other.
        r.marks = FeedbackMarks::default();
        r.marks.failure.visible = false;
        assert!(r.shown_mark(Some(&marked(Mark::Alert))).is_none());
        assert!(r.shown_mark(Some(&marked(Mark::Ok))).is_some());
    }

    #[test]
    fn a_key_whose_plugin_is_not_set_up_shows_a_badge() {
        let mut r = Renderer::new();
        let key = KeyConfig::new(actions::HOTKEY, json!({}));
        let live = Live::default();
        let (plain, waiting) = (
            Overlay::default(),
            Overlay {
                setup: true,
                ..Overlay::default()
            },
        );
        let hash = |r: &Renderer, o| r.key_hash(Some(&key), live, Some(o));
        assert_ne!(hash(&r, &plain), hash(&r, &waiting));
        for size in [8, 72, 96, 144] {
            let before = r.render(Some(&key), size, live, Some(&plain));
            let after = r.render(Some(&key), size, live, Some(&waiting));
            assert_ne!(before, after);
            // Only the corner changes.
            for (x, y, px) in after.enumerate_pixels() {
                if x < size / 2 || y > size / 2 {
                    assert_eq!(px, before.get_pixel(x, y));
                }
            }
        }
    }

    #[test]
    fn marks_are_drawn_in_their_style() {
        let mut r = Renderer::new();
        let key = KeyConfig::new(actions::HOTKEY, json!({}));
        let live = Live::default();
        let ok = marked(Mark::Ok);
        let hash = |r: &Renderer| r.key_hash(Some(&key), live, Some(&ok));
        let default_hash = hash(&r);
        let red = |img: &RgbaImage| {
            img.pixels()
                .filter(|p| p.0[0] > 200 && p.0[1] < 40 && p.0[2] < 40)
                .count()
        };
        let before = r.render(Some(&key), 72, live, Some(&ok));
        assert_eq!(red(&before), 0);
        r.marks.success.color = [255, 0, 0];
        assert_ne!(hash(&r), default_hash);
        let colored = r.render(Some(&key), 72, live, Some(&ok));
        assert!(red(&colored) > 0);
        // A larger icon covers more of the key.
        r.marks.success.size = MarkStyle::MAX_SIZE;
        let large = r.render(Some(&key), 72, live, Some(&ok));
        assert!(red(&large) > red(&colored));
        r.marks.success.icon = "star".into();
        let star = r.render(Some(&key), 72, live, Some(&ok));
        assert_ne!(star, large);
        // Stored data is not trusted: bad values still draw.
        r.marks.success.icon = "no-such-icon".into();
        r.marks.success.size = 255;
        assert_eq!(r.render(Some(&key), 72, live, Some(&ok)).width(), 72);
        // A failure style does not change a success mark.
        r.marks = FeedbackMarks::default();
        r.marks.failure.color = [1, 2, 3];
        assert_eq!(hash(&r), default_hash);
    }

    #[test]
    fn every_listed_mark_icon_has_its_own_glyph() {
        let glyphs: std::collections::HashSet<&str> = deckly_core::MARK_ICONS
            .iter()
            .map(|n| mark_glyph(n))
            .collect();
        assert_eq!(glyphs.len(), deckly_core::MARK_ICONS.len());
        assert_eq!(mark_glyph("anything"), egui_phosphor::regular::WARNING);
    }

    #[test]
    fn a_broken_picture_keeps_its_warning_when_failure_marks_are_hidden() {
        let path = std::env::temp_dir().join(format!("deckly-broken-{}.png", std::process::id()));
        std::fs::write(&path, b"not a png").unwrap();
        let mut key = KeyConfig::new(actions::HOTKEY, json!({}));
        key.image = Some(path.clone());
        let mut r = Renderer::new();
        let shown = r.render(Some(&key), 72, Live::default(), None);
        r.marks.failure.visible = false;
        r.marks.failure.color = [255, 0, 0];
        assert_eq!(r.render(Some(&key), 72, Live::default(), None), shown);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_exit_ring_follows_its_style_and_can_be_hidden() {
        let mut r = Renderer::new();
        let key = KeyConfig::new(actions::PARENT_FOLDER, json!({}));
        let at = |percent| Live {
            exit: Some(percent),
            ..Live::default()
        };
        let idle = r.render(Some(&key), 72, Live::default(), None);
        r.marks.folder_exit.color = [255, 0, 0];
        let red = r.render(Some(&key), 72, at(100), None);
        let px = red.get_pixel(64, 36).0;
        assert!(px[0] > 200 && px[1] < 60, "{px:?}");
        // A smaller ring leaves the old place empty.
        r.marks.folder_exit.size = RingStyle::MIN_SIZE;
        let small = r.render(Some(&key), 72, at(100), None);
        assert!(small.get_pixel(64, 36).0[0] < 60);
        assert!(small.get_pixel(54, 36).0[0] > 200);
        // At full size the ring stays on the key.
        r.marks.folder_exit.size = RingStyle::MAX_SIZE;
        let full = r.render(Some(&key), 72, at(100), None);
        assert!(full.get_pixel(69, 36).0[0] > 200);
        // Hidden: no ring and no new image as the countdown moves.
        r.marks.folder_exit.visible = false;
        assert_eq!(r.render(Some(&key), 72, at(60), None), idle);
        assert_eq!(
            r.key_hash(Some(&key), at(40), None),
            r.key_hash(Some(&key), at(41), None)
        );
        assert_eq!(
            r.key_hash(Some(&key), at(40), None),
            r.key_hash(Some(&key), Live::default(), None)
        );
    }

    #[test]
    fn held_keys_are_drawn_smaller() {
        let mut r = Renderer::new();
        let path = std::env::temp_dir().join(format!("deckly-pressed-{}.png", std::process::id()));
        RgbaImage::from_pixel(80, 80, Rgba([255, 255, 255, 255]))
            .save(&path)
            .unwrap();
        let mut key = KeyConfig::new(actions::HOTKEY, json!({}));
        key.image = Some(path.clone());
        let up = Live::default();
        let down = Live {
            pressed: true,
            ..up
        };
        assert_ne!(
            r.key_hash(Some(&key), up, None),
            r.key_hash(Some(&key), down, None)
        );
        let normal = r.render(Some(&key), 72, up, None);
        let held = r.render(Some(&key), 72, down, None);
        assert_eq!(held.dimensions(), (72, 72));
        // The picture fills the key normally and leaves a black frame held.
        assert_eq!(normal.get_pixel(1, 1).0, [255, 255, 255, 255]);
        assert_eq!(held.get_pixel(1, 1), &EMPTY);
        assert_eq!(held.get_pixel(36, 36).0, [255, 255, 255, 255]);
        // An empty key looks the same either way, so nothing is resent.
        assert_eq!(r.key_hash(None, up, None), r.key_hash(None, down, None));
        // A larger shrink leaves a wider frame.
        let frame = |img: &RgbaImage| {
            (0..36)
                .take_while(|&x| img.get_pixel(x, 36) == &EMPTY)
                .count()
        };
        let before = frame(&held);
        r.key_press.size = 60;
        assert_ne!(
            r.key_hash(Some(&key), down, None),
            r.key_hash(Some(&key), up, None)
        );
        assert!(frame(&r.render(Some(&key), 72, down, None)) > before);
        // With the effect off a held key looks like any other.
        r.key_press.shrink = false;
        assert_eq!(
            r.key_hash(Some(&key), up, None),
            r.key_hash(Some(&key), down, None)
        );
        assert_eq!(r.render(Some(&key), 72, down, None), normal);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn hash_tracks_visible_changes() {
        let mut r = Renderer::new();
        let mut key = KeyConfig::new(actions::HOTKEY, json!({}));
        let a = r.key_hash(Some(&key), Live::default(), None);
        key.title = "x".into();
        let b = r.key_hash(Some(&key), Live::default(), None);
        assert_ne!(a, b);
        assert_ne!(r.key_hash(None, Live::default(), None), b);
        // Keys without their own style change with the global one...
        r.title_defaults.size = 20;
        let c = r.key_hash(Some(&key), Live::default(), None);
        assert_ne!(b, c);
        // ...keys with their own style do not.
        key.title_style = Some(TitleStyle::default());
        let d = r.key_hash(Some(&key), Live::default(), None);
        r.title_defaults.size = 9;
        assert_eq!(d, r.key_hash(Some(&key), Live::default(), None));
    }
}
