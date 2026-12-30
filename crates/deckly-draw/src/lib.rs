//! How Deckly draws what a plugin shows on a key, without the app: pictures,
//! faces and titles over the page's wallpaper. The app draws its keys with
//! it, and `deckly-cli screenshot` its pictures, so both look the same.
//!
//! Internal to Deckly: it can change with any version.

use ab_glyph::{Font, FontArc, PxScale, ScaleFont, point};
use deckly_plugin_protocol::{Face, ImageFormat};
use image::{RgbaImage, imageops};

pub mod fonts;

pub use image;
pub use resvg;

/// Titles with more lines are cut.
const MAX_TITLE_LINES: usize = 5;
/// The side SVG pictures are drawn at, unless asked otherwise.
pub const SVG_SIZE: u32 = 144;

/// Where a title stands on the key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    Top,
    Middle,
    #[default]
    Bottom,
}

/// How a title, or a face's text, is written.
#[derive(Clone, Copy, Debug)]
pub struct Title<'a> {
    pub color: [u8; 3],
    /// In points at the 72 px key size.
    pub size: u8,
    pub align: Align,
    /// Empty is the default font.
    pub font: &'a str,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

impl Default for Title<'_> {
    /// As new keys have it.
    fn default() -> Self {
        Self {
            color: [255; 3],
            size: 12,
            align: Align::Bottom,
            font: "",
            bold: true,
            italic: false,
            underline: false,
        }
    }
}

/// What a plugin shows on a key.
#[derive(Default)]
pub struct Shown<'a> {
    /// The plugin's picture, else the action's own.
    pub image: Option<&'a RgbaImage>,
    /// Shown when the plugin sent no picture of its own.
    pub face: Option<&'a Face>,
    pub icon: Option<&'a RgbaImage>,
    pub title: &'a str,
}

/// Draws a plugin's key over `tile`, its square piece of the wallpaper, as
/// the app does for a key whose user changed nothing.
pub fn draw_key(mut tile: RgbaImage, shown: &Shown) -> RgbaImage {
    let size = tile.width();
    let style = Title::default();
    let mut key = shown.image.map_or_else(
        || RgbaImage::new(size, size),
        |image| fit_layer(image, size),
    );
    if let Some(face) = shown.face {
        if let Some(background) = face.background {
            let [r, g, b] = background.0;
            key = RgbaImage::from_pixel(size, size, image::Rgba([r, g, b, 255]));
        }
        draw_face(&mut key, face, shown.icon, &style, size, Some(shown.title));
    } else if !shown.title.trim().is_empty() {
        draw_title(&mut key, shown.title, &style, size);
    }
    composite_layer(&mut tile, &key, 0);
    tile
}

/// Multiplies the colours with the opacity.
pub fn premultiply(img: &mut RgbaImage) {
    for px in img.pixels_mut() {
        let a = u32::from(px.0[3]);
        for c in &mut px.0[..3] {
            *c = ((u32::from(*c) * a + 127) / 255) as u8;
        }
    }
}

/// Resize a key's foreground without letting hidden colours bleed.
pub fn fit_layer(src: &RgbaImage, size: u32) -> RgbaImage {
    let mut layer = src.clone();
    premultiply(&mut layer);
    imageops::resize(&layer, size, size, imageops::FilterType::Lanczos3)
}

/// Places the premultiplied key contents on an opaque, stationary background.
pub fn composite_layer(out: &mut RgbaImage, layer: &RgbaImage, offset: u32) {
    for (x, y, s) in layer.enumerate_pixels() {
        let Some(o) = out.get_pixel_mut_checked(x + offset, y + offset) else {
            continue;
        };
        let keep = 255 - u32::from(s.0[3]);
        for (dst, &src) in o.0[..3].iter_mut().zip(&s.0[..3]) {
            let under = (u32::from(*dst) * keep + 127) / 255;
            *dst = (u32::from(src.min(s.0[3])) + under).min(255) as u8;
        }
    }
}

/// Draws a Deckly plugin's face and the key's title. An empty title gives
/// way to the face's label, which then looks and stands as a title does;
/// none shows neither. The icon, the value and the detail line stand
/// together in the middle of the key, whatever the title does. The progress
/// bar runs along the bottom.
pub fn draw_face(
    img: &mut RgbaImage,
    f: &Face,
    icon: Option<&RgbaImage>,
    style: &Title,
    size: u32,
    title: Option<&str>,
) {
    const PROGRESS_COLOR: [u8; 3] = [0x4c, 0xc2, 0xff];
    const TRACK: [u8; 3] = [0x48, 0x4A, 0x50];
    /// The height of a capital, of the size of its line.
    const CAPITAL: f32 = 0.53;
    let k = size as f32 / 72.0;
    let color = f.color.map_or(style.color, |c| c.0);
    let filled = |t: &&str| !t.trim().is_empty();

    let own = title.filter(filled);
    let label = f.label.as_deref().filter(filled);
    let shown = own.or(title.and(label));
    let asked = style;
    let style = &match shown {
        Some(text) if own.is_none() => fit_title(text, style, size),
        _ => *style,
    };
    let under = shown.is_some() && style.align == Align::Bottom;

    let regular = fonts::face(style.font, style.bold, style.italic);
    let bold = fonts::face(style.font, true, style.italic);
    let value = f.value.as_deref().filter(filled);
    let detail = f.detail.as_deref().filter(filled);
    let (value_px, detail_px) = match icon {
        Some(_) => (15.0, 9.0),
        None => (24.0, 10.0),
    };
    let heights = [
        icon.map(|_| 22.0),
        value.map(|_| value_px * CAPITAL),
        detail.map(|_| detail_px * CAPITAL),
    ];
    let parts = heights.iter().flatten().count();
    // Three stay clear of a title of the usual size.
    let gap = if parts > 2 { 3.0 } else { 6.0 };
    let high = heights.iter().flatten().sum::<f32>() + gap * parts.saturating_sub(1) as f32;
    let mut y = (72.0 - high) / 2.0;
    if let Some(icon) = icon {
        let side = ((22.0 * k).round() as u32).clamp(1, size);
        let fitted = fit_box(icon, side);
        let x = i64::from((size - fitted.width()) / 2);
        let top = (y * k).round() as i64 + i64::from((side - fitted.height()) / 2);
        imageops::overlay(img, &fitted, x, top);
        y += 22.0 + gap;
    }
    for (text, face, px) in [(value, &bold, value_px), (detail, &regular, detail_px)] {
        let Some(text) = text else { continue };
        y += px * CAPITAL;
        if let Some(face) = face {
            draw_outlined(img, &face.font, text, px * k, y * k, color);
        }
        y += gap;
    }
    if let Some(progress) = f.progress {
        let accent = f.accent.map_or(PROGRESS_COLOR, |c| c.0);
        let (x0, x1) = (6.0 * k, size as f32 - 6.0 * k);
        // Clear of the letters of a title at the bottom.
        let top = if under { 68.0 } else { 65.0 };
        let (y0, y1) = (top * k, (top + 3.0) * k);
        let fill = x0 + (x1 - x0) * progress.clamp(0.0, 1.0);
        for y in y0.round() as i32..y1.round() as i32 {
            for x in x0.round() as i32..x1.round() as i32 {
                let c = if (x as f32) < fill { accent } else { TRACK };
                blend(img, x, y, c, 1.0);
            }
        }
    }
    if let Some(text) = shown
        && let Some(face) = &regular
    {
        // Shrunk, it keeps to the middle of the line it would have had.
        let height = |style| title_place(&face.font, text, style, size).1;
        let shift = match style.align {
            Align::Top => (height(asked) - height(style)) / 2.0,
            Align::Middle => 0.0,
            Align::Bottom => (height(style) - height(asked)) / 2.0,
        };
        write_title(img, face, text, style, size, shift);
    }
}

/// The style with a size at which the text fits across the key. The user
/// did not write a label and cannot break it into lines.
fn fit_title<'a>(text: &str, style: &Title<'a>, size: u32) -> Title<'a> {
    let mut style = *style;
    if let Some(face) = fonts::face(style.font, style.bold, style.italic) {
        let room = size as f32 * 0.92;
        let scale = title_scale(&style, size);
        let widths = text.lines().map(|line| line_width(&face.font, scale, line));
        let width = widths.fold(0.0, f32::max);
        if width > room {
            style.size = (f32::from(style.size) * room / width).max(1.0) as u8;
        }
    }
    style
}

/// A line of text centred across the key, shrunk to fit its width, with a
/// dark outline so it reads on any picture.
pub fn draw_outlined(
    img: &mut RgbaImage,
    font: &FontArc,
    text: &str,
    px: f32,
    baseline: f32,
    color: [u8; 3],
) {
    let room = img.width() as f32 * 0.92;
    let mut scale = PxScale::from(px.max(1.0));
    let width = line_width(font, scale, text);
    if width > room {
        scale = PxScale::from((px * room / width).max(1.0));
    }
    let o = (img.width() as f32 / 72.0).max(1.0);
    for (dx, dy) in [(-o, 0.0), (o, 0.0), (0.0, -o), (0.0, o)] {
        draw_line(img, font, scale, text, (dx, baseline + dy), [0, 0, 0]);
    }
    draw_line(img, font, scale, text, (0.0, baseline), color);
}

/// Scales a picture to fit a square box, keeping its shape.
pub fn fit_box(src: &RgbaImage, side: u32) -> RgbaImage {
    let (w, h) = (src.width().max(1), src.height().max(1));
    let scale = side as f32 / w.max(h) as f32;
    let (nw, nh) = (
        ((w as f32 * scale).round() as u32).clamp(1, side),
        ((h as f32 * scale).round() as u32).clamp(1, side),
    );
    imageops::resize(src, nw, nh, imageops::FilterType::Triangle)
}

/// Mixes a colour into a pixel; outside the picture it does nothing.
pub fn blend(img: &mut RgbaImage, x: i32, y: i32, color: [u8; 3], coverage: f32) {
    if x < 0 || y < 0 {
        return;
    }
    let Some(px) = img.get_pixel_mut_checked(x as u32, y as u32) else {
        return;
    };
    let a = coverage.clamp(0.0, 1.0);
    for (dst, &src) in px.0.iter_mut().zip(color.iter()) {
        *dst = (f32::from(src) * a + f32::from(*dst) * (1.0 - a)).round() as u8;
    }
    px.0[3] = (255.0 * a + f32::from(px.0[3]) * (1.0 - a)).round() as u8;
}

/// Digits in the middle of the image.
pub fn draw_centred(img: &mut RgbaImage, font: &FontArc, text: &str, px: f32, color: [u8; 3]) {
    let scale = PxScale::from(px);
    let sf = font.as_scaled(scale);
    // Centre the digits' height (ascent only; digits have no descent).
    let baseline = (img.width() as f32 + sf.ascent() * 0.72) / 2.0;
    draw_line(img, font, scale, text, (0.0, baseline), color);
}

/// How wide a line of text is.
pub fn line_width(font: &FontArc, scale: PxScale, line: &str) -> f32 {
    let sf = font.as_scaled(scale);
    let mut width = 0.0;
    let mut prev = None;
    for c in line.chars() {
        let id = sf.glyph_id(c);
        if let Some(p) = prev {
            width += sf.kern(p, id);
        }
        width += sf.h_advance(id);
        prev = Some(id);
    }
    width
}

/// A line of text centred across the picture, moved by `dx`.
pub fn draw_line(
    img: &mut RgbaImage,
    font: &FontArc,
    scale: PxScale,
    line: &str,
    (dx, baseline): (f32, f32),
    color: [u8; 3],
) {
    let sf = font.as_scaled(scale);
    let mut x = (img.width() as f32 - line_width(font, scale, line)) / 2.0 + dx;
    let mut prev = None;
    for c in line.chars() {
        let id = sf.glyph_id(c);
        if let Some(p) = prev {
            x += sf.kern(p, id);
        }
        let g = id.with_scale_and_position(scale, point(x, baseline));
        if let Some(outline) = font.outline_glyph(g) {
            let b = outline.px_bounds();
            let (bx, by) = (b.min.x as i32, b.min.y as i32);
            outline.draw(|gx, gy, cov| blend(img, bx + gx as i32, by + gy as i32, color, cov));
        }
        x += sf.h_advance(id);
        prev = Some(id);
    }
}

/// The key's title over everything else, at most five lines.
pub fn draw_title(img: &mut RgbaImage, title: &str, style: &Title, size: u32) {
    if let Some(face) = fonts::face(style.font, style.bold, style.italic) {
        write_title(img, &face, title, style, size, 0.0);
    }
}

fn title_scale(style: &Title, size: u32) -> PxScale {
    PxScale::from(f32::from(style.size) * 1.2 * size as f32 / 72.0)
}

/// Where the lines of a title begin, and how high they are together.
fn title_place(font: &FontArc, title: &str, style: &Title, size: u32) -> (f32, f32) {
    let sf = font.as_scaled(title_scale(style, size));
    let lines = title.lines().take(MAX_TITLE_LINES).count();
    let block = (sf.height() + sf.line_gap()) * lines as f32 - sf.line_gap();
    let pad = 4.0 * size as f32 / 72.0;
    let top = match style.align {
        Align::Top => pad,
        Align::Middle => (size as f32 - block) / 2.0,
        Align::Bottom => size as f32 - pad - block,
    };
    (top, block)
}

/// Writes the title, moved down by `shift` pixels.
fn write_title(
    img: &mut RgbaImage,
    face: &fonts::Face,
    title: &str,
    style: &Title,
    size: u32,
    shift: f32,
) {
    let font = &face.font;
    let scale = title_scale(style, size);
    let sf = font.as_scaled(scale);
    let line_height = sf.height() + sf.line_gap();
    let (top, _) = title_place(font, title, style, size);
    let ink = Ink {
        embolden: if face.embolden {
            (scale.y / 24.0).max(0.5)
        } else {
            0.0
        },
        slant: if face.slant { SLANT } else { 0.0 },
        underline: style.underline,
    };
    let o = (size as f32 / 72.0).max(1.0) as i32;
    let mut mask = Coverage::new(img.width(), img.height());
    for (i, line) in title.lines().take(MAX_TITLE_LINES).enumerate() {
        let baseline = top + shift + sf.ascent() + line_height * i as f32;
        mask.clear();
        mask.line(font, scale, line, baseline, ink);
        // A dark outline keeps titles readable on any image.
        for (dx, dy) in [(-o, 0), (o, 0), (0, -o), (0, o)] {
            mask.blend_onto(img, dx, dy, [0, 0, 0]);
        }
        mask.blend_onto(img, 0, 0, style.color);
    }
}

/// How far a slanted title leans: horizontal pixels per pixel of height.
const SLANT: f32 = 0.21;

/// What a title adds to its font's glyphs.
#[derive(Clone, Copy, Default)]
struct Ink {
    /// Extra stroke width in pixels, for a font without a bold face.
    embolden: f32,
    /// Shear for a font without an italic face.
    slant: f32,
    underline: bool,
}

/// How much of each pixel a line of text covers, so that its outline,
/// bolder strokes and underline are drawn once each.
struct Coverage {
    width: u32,
    height: u32,
    cover: Vec<f32>,
}

impl Coverage {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            cover: vec![0.0; width as usize * height as usize],
        }
    }

    fn clear(&mut self) {
        self.cover.fill(0.0);
    }

    fn put(&mut self, x: i32, y: i32, cover: f32) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let i = y as usize * self.width as usize + x as usize;
        if let Some(v) = self.cover.get_mut(i) {
            *v = v.max(cover.clamp(0.0, 1.0));
        }
    }

    /// One line of text, centred across the image.
    fn line(&mut self, font: &FontArc, scale: PxScale, line: &str, baseline: f32, ink: Ink) {
        let sf = font.as_scaled(scale);
        let width = line_width(font, scale, line) + ink.embolden;
        let start = (self.width as f32 - width) / 2.0;
        let mut x = start;
        let mut prev = None;
        for c in line.chars() {
            let id = sf.glyph_id(c);
            if let Some(p) = prev {
                x += sf.kern(p, id);
            }
            let g = id.with_scale_and_position(scale, point(x, baseline));
            if let Some(outline) = font.outline_glyph(g) {
                let b = outline.px_bounds();
                let (bx, by) = (b.min.x as i32, b.min.y as i32);
                outline.draw(|gx, gy, cov| self.put(bx + gx as i32, by + gy as i32, cov));
            }
            x += sf.h_advance(id);
            prev = Some(id);
        }
        self.embolden(ink.embolden);
        // The shear turns around the middle of lowercase letters.
        self.shear(ink.slant, baseline - sf.ascent() * 0.35);
        if ink.underline {
            let thickness = (scale.y * 0.06).max(1.0);
            let top = baseline + (scale.y * 0.1).max(1.0);
            let (first, last) = (start.floor() as i32, (start + width).ceil() as i32);
            for y in top.floor() as i32..(top + thickness).ceil() as i32 {
                let row = (y as f32 + 1.0).min(top + thickness) - (y as f32).max(top);
                for x in first..last {
                    let column = (x as f32 + 1.0).min(start + width) - (x as f32).max(start);
                    self.put(x, y, row.clamp(0.0, 1.0) * column.clamp(0.0, 1.0));
                }
            }
        }
    }

    /// Widens strokes to the right by `amount` pixels, in steps of at most
    /// one pixel so that fractions stay smooth.
    fn embolden(&mut self, amount: f32) {
        if amount <= 0.0 {
            return;
        }
        let steps = amount.ceil().max(1.0);
        let step = amount / steps;
        let w = self.width as usize;
        for _ in 0..steps as u32 {
            for row in self.cover.chunks_mut(w.max(1)) {
                for x in (1..row.len()).rev() {
                    let moved = row[x] * (1.0 - step) + row[x - 1] * step;
                    row[x] = row[x].max(moved);
                }
            }
        }
    }

    /// Leans the text right by `slant` pixels per pixel above `pivot`.
    fn shear(&mut self, slant: f32, pivot: f32) {
        if slant == 0.0 {
            return;
        }
        let w = self.width as usize;
        let mut source = vec![0.0; w];
        for (y, row) in self.cover.chunks_mut(w.max(1)).enumerate() {
            let shift = (pivot - (y as f32 + 0.5)) * slant;
            let whole = shift.floor();
            let part = shift - whole;
            source.copy_from_slice(row);
            for (x, out) in row.iter_mut().enumerate() {
                let at = |i: f32| {
                    let i = x as f32 - whole - i;
                    if i >= 0.0 && i < w as f32 {
                        source[i as usize]
                    } else {
                        0.0
                    }
                };
                *out = at(0.0) * (1.0 - part) + at(1.0) * part;
            }
        }
    }

    /// Paints `color` where the text is, moved by `dx`, `dy`.
    fn blend_onto(&self, img: &mut RgbaImage, dx: i32, dy: i32, color: [u8; 3]) {
        for (i, &cover) in self.cover.iter().enumerate() {
            if cover > 0.0 {
                let x = (i % self.width as usize) as i32 + dx;
                let y = (i / self.width as usize) as i32 + dy;
                blend(img, x, y, color, cover);
            }
        }
    }
}

/// Decodes image bytes a Deckly plugin sent as a blob; an SVG at `svg_size`.
pub fn decode_plugin_image(
    format: ImageFormat,
    data: Vec<u8>,
    svg_size: u32,
) -> Result<RgbaImage, String> {
    match format {
        ImageFormat::Svg => render_svg(&data, svg_size),
        ImageFormat::Rgba { width, height } => {
            RgbaImage::from_raw(width, height, data).ok_or_else(|| "wrong raw image size".into())
        }
        ImageFormat::Png | ImageFormat::Jpeg => {
            let kind = if format == ImageFormat::Png {
                image::ImageFormat::Png
            } else {
                image::ImageFormat::Jpeg
            };
            let mut reader = image::ImageReader::with_format(std::io::Cursor::new(data), kind);
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(2048);
            limits.max_image_height = Some(2048);
            limits.max_alloc = Some(64 * 1024 * 1024);
            reader.limits(limits);
            reader
                .decode()
                .map(|img| img.into_rgba8())
                .map_err(|e| e.to_string())
        }
    }
}

/// Draws an SVG into a square of `size` pixels, keeping its shape.
pub fn render_svg(bytes: &[u8], size: u32) -> Result<RgbaImage, String> {
    use resvg::{tiny_skia, usvg};
    let options = usvg::Options {
        fontdb: fonts::system(),
        ..Default::default()
    };
    let tree = usvg::Tree::from_data(bytes, &options).map_err(|e| e.to_string())?;
    let mut pixmap = tiny_skia::Pixmap::new(size, size).ok_or("cannot allocate image")?;
    let s = tree.size();
    let scale = (size as f32 / s.width()).min(size as f32 / s.height());
    let (dx, dy) = (
        (size as f32 - s.width() * scale) / 2.0,
        (size as f32 - s.height() * scale) / 2.0,
    );
    let transform = tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, dx, dy);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    let mut img = RgbaImage::new(size, size);
    for (dst, src) in img.pixels_mut().zip(pixmap.pixels()) {
        let c = src.demultiply();
        *dst = image::Rgba([c.red(), c.green(), c.blue(), c.alpha()]);
    }
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn lit(img: &RgbaImage) -> usize {
        img.pixels().filter(|p| p.0[0] > 100).count()
    }

    #[test]
    fn synthetic_bold_and_slant_stay_inside_the_key() {
        let face = fonts::face("", false, false).unwrap();
        let synthetic = fonts::Face {
            embolden: true,
            slant: true,
            ..face.clone()
        };
        let style = Title {
            color: [255; 3],
            size: 40,
            align: Align::Bottom,
            font: "",
            bold: true,
            italic: false,
            underline: true,
        };
        let long = "WWWWWWWWWWWWWWWWWWWW\nW\nW\nW\nW\nW\nW";
        for size in [8, 72, 1024] {
            let mut plain = RgbaImage::from_pixel(size, size, Rgba([0, 0, 0, 255]));
            write_title(&mut plain, &face, long, &style, size, 0.0);
            let mut bold = RgbaImage::from_pixel(size, size, Rgba([0, 0, 0, 255]));
            write_title(&mut bold, &synthetic, long, &style, size, 0.0);
            assert_eq!(bold.dimensions(), (size, size));
            if size >= 72 {
                assert!(lit(&bold) > lit(&plain));
            }
        }
    }

    fn faced(face: &Face, style: &Title, size: u32, title: Option<&str>) -> RgbaImage {
        let mut key = RgbaImage::from_pixel(size, size, Rgba([0, 0, 0, 255]));
        let icon = RgbaImage::from_pixel(8, 8, Rgba([255, 0, 0, 255]));
        draw_face(&mut key, face, Some(&icon), style, size, title);
        key
    }

    /// The first and the last row with a pixel that `good` wants.
    fn rows(img: &RgbaImage, good: impl Fn([u8; 4]) -> bool) -> (u32, u32) {
        let mut found = img.enumerate_pixels().filter(|(_, _, p)| good(p.0));
        let first = found.next().unwrap().1;
        (first, found.last().map_or(first, |(_, y, _)| y))
    }

    const ALIGNS: [Align; 3] = [Align::Top, Align::Middle, Align::Bottom];

    #[test]
    fn a_label_looks_and_stands_as_a_title_does() {
        let plain = Face::new().value("5%");
        let labelled = plain.clone().label("CPU");
        for align in ALIGNS {
            for (px, underline) in [(12, false), (9, true)] {
                let style = Title {
                    align,
                    size: px,
                    underline,
                    ..Title::default()
                };
                let label = faced(&labelled, &style, 144, Some(""));
                assert_eq!(label, faced(&plain, &style, 144, Some("CPU")));
                // The user's title takes its place, and hidden is hidden.
                assert_eq!(
                    faced(&labelled, &style, 144, Some("Mine")),
                    faced(&plain, &style, 144, Some("Mine"))
                );
                assert_eq!(
                    faced(&labelled, &style, 144, None),
                    faced(&plain, &style, 144, None)
                );
            }
        }
    }

    #[test]
    fn a_long_label_shrinks_to_the_width_of_the_key() {
        let label = "A very long name of a scene";
        let style = Title::default();
        let fitted = fit_title(label, &style, 72);
        let face = fonts::face("", true, false).unwrap();
        assert!(line_width(&face.font, title_scale(&fitted, 72), label) <= 72.0);
        assert_eq!(fit_title("CPU", &style, 72).size, style.size);
    }

    #[test]
    fn what_a_face_shows_stays_in_the_middle_wherever_the_title_is() {
        let green = deckly_plugin_protocol::Color::rgb(0, 255, 0);
        let ours = |p: [u8; 4]| p == [255, 0, 0, 255] || (p[1] > 100 && p[0] < 50);
        let faces = [
            Face::new(),
            Face::new().value("5").color(green),
            Face::new().value("5").detail("5").color(green),
        ];
        for size in [72, 96, 144] {
            for face in &faces {
                let bare = rows(&faced(face, &Title::default(), size, None), ours);
                assert!(
                    bare.0.abs_diff(size - 1 - bare.1) <= 2,
                    "{bare:?} of {size}"
                );
                for align in [Align::Top, Align::Bottom] {
                    let style = Title {
                        align,
                        ..Title::default()
                    };
                    let titled = faced(face, &style, size, Some("Hop"));
                    assert_eq!(rows(&titled, ours), bare, "{align:?} at {size}");
                }
            }
        }
        // Titles as big as the key, and tiny keys, only must not panic.
        for size in [8, 72] {
            let style = Title {
                size: 40,
                ..Title::default()
            };
            faced(&faces[2], &style, size, Some("W\nW\nW\nW"));
        }
    }

    #[test]
    fn image_blobs_decode_by_their_format() {
        let rgba = decode_plugin_image(
            ImageFormat::Rgba {
                width: 2,
                height: 1,
            },
            vec![9; 8],
            144,
        )
        .unwrap();
        assert_eq!(rgba.dimensions(), (2, 1));
        assert!(
            decode_plugin_image(
                ImageFormat::Rgba {
                    width: 2,
                    height: 2
                },
                vec![9; 8],
                144
            )
            .is_err()
        );
        let mut png = Vec::new();
        RgbaImage::from_pixel(3, 4, Rgba([1, 2, 3, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert_eq!(
            decode_plugin_image(ImageFormat::Png, png.clone(), 144)
                .unwrap()
                .dimensions(),
            (3, 4)
        );
        // Bytes that do not match the format are an error, not a crash.
        assert!(decode_plugin_image(ImageFormat::Jpeg, png, 144).is_err());
        assert!(decode_plugin_image(ImageFormat::Png, b"junk".to_vec(), 144).is_err());
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 4"><rect width="4" height="4" fill="red"/></svg>"#;
        assert!(decode_plugin_image(ImageFormat::Svg, svg.to_vec(), 144).is_ok());
    }
}
