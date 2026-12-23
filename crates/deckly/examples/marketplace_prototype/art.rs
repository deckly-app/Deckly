//! Original artwork: plugin icons, scenes and key faces. Shapes are SVG
//! written here and drawn once per size; text on keys is drawn by egui.

use crate::fixtures::{self as fx, DICE, WEATHER};
use crate::model::Plugin;
use crate::theme::{bold, font};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, Painter, Rect, Shape, Stroke, StrokeKind, TextureHandle,
    epaint::RectShape, pos2, vec2,
};
use egui_phosphor::regular as icon;
use std::collections::HashMap;

/// Width and height of a scene, in points and in its own units.
const SCENE: egui::Vec2 = vec2(480.0, 240.0);
const BANNER: egui::Vec2 = vec2(1080.0, 240.0);
const HERO: egui::Vec2 = vec2(1200.0, 480.0);

#[derive(Default)]
pub struct Art {
    textures: HashMap<(String, u32), TextureHandle>,
}

impl Art {
    /// `svg` drawn at `width` pixels. Broken artwork leaves a blank image.
    fn texture(
        &mut self,
        ctx: &egui::Context,
        key: &str,
        width: u32,
        svg: impl FnOnce() -> String,
    ) -> egui::TextureId {
        let width = width.clamp(8, 2400);
        self.textures
            .entry((key.to_owned(), width))
            .or_insert_with(|| {
                let image = rasterize(&svg(), width)
                    .unwrap_or_else(|| egui::ColorImage::filled([1, 1], Color32::TRANSPARENT));
                ctx.load_texture(key, image, egui::TextureOptions::LINEAR)
            })
            .id()
    }

    /// The square plugin icon.
    pub fn icon(&mut self, painter: &Painter, rect: Rect, plugin: &Plugin) {
        let px = (rect.width() * painter.pixels_per_point()).round() as u32;
        let key = format!("icon/{}", plugin.id);
        let id = self.texture(painter.ctx(), &key, px, || icon_svg(plugin));
        image(painter, rect, id, CornerRadius::ZERO, FULL);
        if !matches!(plugin.id, WEATHER | DICE) {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                plugin.glyph,
                font(rect.width() * 0.56),
                Color32::WHITE,
            );
        }
    }

    /// Wide artwork, cropped to fill `rect`. `anchor` is where the crop
    /// sits from left (0) to right (1).
    pub fn scene(
        &mut self,
        painter: &Painter,
        rect: Rect,
        radius: CornerRadius,
        plugin: &Plugin,
        anchor: f32,
    ) {
        let wide = rect.width() > 560.0;
        let (key, size) = match (wide, plugin.id) {
            (true, WEATHER) => ("hero".to_owned(), HERO),
            (true, id) => (format!("banner/{id}"), BANNER),
            (false, id) => (format!("scene/{id}"), SCENE),
        };
        let px = if wide { 2000 } else { 1100 };
        let id = self.texture(painter.ctx(), &key, px, || match (wide, plugin.id) {
            (true, WEATHER) => hero_svg(),
            _ => scene_svg(plugin, size.x),
        });
        image(painter, rect, id, radius, crop(size, rect.size(), anchor));
    }

    /// One action as it would look on a key. `presses` changes what it shows.
    pub fn key(
        &mut self,
        painter: &Painter,
        rect: Rect,
        plugin: &Plugin,
        action: usize,
        presses: u32,
    ) {
        let s = rect.width();
        let radius = CornerRadius::same((s * 0.13).round().clamp(2.0, 30.0) as u8);
        let px = (s * painter.pixels_per_point()).round() as u32;
        let (svg_key, texts) = face(plugin, action, presses);
        let id = self.texture(painter.ctx(), &svg_key, px, || {
            key_svg(plugin, action, presses)
        });
        image(painter, rect, id, radius, FULL);
        for t in texts {
            let at = rect.min + vec2(t.x, t.y) * s;
            let size = t.size * s;
            let id = if t.bold { bold(size) } else { font(size) };
            painter.text(at, Align2::CENTER_CENTER, t.text, id, t.color);
        }
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, Color32::from_white_alpha(22)),
            StrokeKind::Inside,
        );
    }
}

/// A key without an action.
pub fn empty_key(painter: &Painter, rect: Rect) {
    let radius = CornerRadius::same((rect.width() * 0.13).round().clamp(2.0, 30.0) as u8);
    painter.rect(
        rect,
        radius,
        Color32::from_rgb(0x15, 0x16, 0x18),
        Stroke::new(1.0, Color32::from_white_alpha(12)),
        StrokeKind::Inside,
    );
}

/// The body of a key grid: a dark slab with a soft shadow.
pub fn slab(painter: &Painter, rect: Rect, radius: u8) {
    painter.add(
        egui::Shadow {
            offset: [0, 14],
            blur: 34,
            spread: 0,
            color: Color32::from_black_alpha(130),
        }
        .as_shape(rect, CornerRadius::same(radius)),
    );
    painter.rect(
        rect,
        CornerRadius::same(radius),
        Color32::from_rgb(0x0C, 0x0D, 0x0F),
        Stroke::new(1.0, Color32::from_white_alpha(26)),
        StrokeKind::Inside,
    );
}

const FULL: Rect = Rect {
    min: pos2(0.0, 0.0),
    max: pos2(1.0, 1.0),
};

fn image(painter: &Painter, rect: Rect, id: egui::TextureId, radius: CornerRadius, uv: Rect) {
    painter.add(Shape::Rect(
        RectShape::filled(rect, radius, Color32::WHITE).with_texture(id, uv),
    ));
}

/// The part of an image of size `from` that fills `to` without stretching.
fn crop(from: egui::Vec2, to: egui::Vec2, anchor: f32) -> Rect {
    if to.x <= 0.0 || to.y <= 0.0 {
        return FULL;
    }
    let (a, b) = (from.x / from.y, to.x / to.y);
    if b > a {
        let h = a / b;
        let top = (1.0 - h) * 0.85;
        Rect::from_min_size(pos2(0.0, top), vec2(1.0, h))
    } else {
        let w = b / a;
        Rect::from_min_size(pos2((1.0 - w) * anchor, 0.0), vec2(w, 1.0))
    }
}

fn rasterize(svg: &str, width: u32) -> Option<egui::ColorImage> {
    use resvg::{tiny_skia, usvg};
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default())
        .inspect_err(|e| eprintln!("prototype artwork: {e}"))
        .ok()?;
    let scale = width as f32 / tree.size().width();
    let height = (tree.size().height() * scale).round().max(1.0) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Some(egui::ColorImage::from_rgba_premultiplied(
        [width as usize, height as usize],
        pixmap.data(),
    ))
}

fn svg(w: f32, h: f32, defs: &str, body: &str) -> String {
    format!(
        "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 {w} {h}' width='{w}' height='{h}'>\
         <defs>{defs}</defs>{body}</svg>"
    )
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// `color` moved towards black (negative) or white (positive).
pub fn shade(color: [u8; 3], amount: f32) -> [u8; 3] {
    let target = if amount < 0.0 { 0.0 } else { 255.0 };
    color.map(|c| (f32::from(c) + (target - f32::from(c)) * amount.abs()).round() as u8)
}

pub fn color(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn vertical(id: &str, stops: &[(f32, &str)]) -> String {
    let stops: String = stops
        .iter()
        .map(|(at, c)| format!("<stop offset='{at}' stop-color='{c}'/>"))
        .collect();
    format!("<linearGradient id='{id}' x1='0' y1='0' x2='0' y2='1'>{stops}</linearGradient>")
}

fn glow(id: &str, color: &str, strength: f32) -> String {
    format!(
        "<radialGradient id='{id}'><stop offset='0' stop-color='{color}' stop-opacity='{strength}'/>\
         <stop offset='1' stop-color='{color}' stop-opacity='0'/></radialGradient>"
    )
}

/// A cloud 100 units wide at scale 1, its base at `y`.
fn cloud(x: f32, y: f32, scale: f32, fill: &str, opacity: f32) -> String {
    format!(
        "<path transform='translate({x} {y}) scale({scale}) translate(-50 -60)' fill='{fill}' \
         fill-opacity='{opacity}' d='M22 60 a20 20 0 0 1 -1 -39.9 a27 27 0 0 1 51 -5 \
         a22.5 22.5 0 0 1 6 44.9 z'/>"
    )
}

fn sun(x: f32, y: f32, r: f32, rays: bool) -> String {
    let mut out = format!("<circle cx='{x}' cy='{y}' r='{r}' fill='url(#sun)'/>");
    if rays {
        for i in 0..8 {
            let a = i as f32 * std::f32::consts::TAU / 8.0;
            let (c, s) = (a.cos(), a.sin());
            out += &format!(
                "<line x1='{}' y1='{}' x2='{}' y2='{}' stroke='#ffd166' stroke-width='{}' stroke-linecap='round'/>",
                x + c * r * 1.42,
                y + s * r * 1.42,
                x + c * r * 1.78,
                y + s * r * 1.78,
                r * 0.2
            );
        }
    }
    out
}

fn drops(points: &[(f32, f32)], len: f32, width: f32, color: &str) -> String {
    points
        .iter()
        .map(|(x, y)| {
            format!(
                "<line x1='{x}' y1='{y}' x2='{}' y2='{}' stroke='{color}' stroke-width='{width}' stroke-linecap='round'/>",
                x - len * 0.35,
                y + len
            )
        })
        .collect()
}

fn weather_defs() -> String {
    vertical("sun", &[(0.0, "#ffe08a"), (1.0, "#ffb03b")])
        + &vertical("cloud", &[(0.0, "#ffffff"), (1.0, "#c9d8f2")])
        + &vertical("dusk", &[(0.0, "#f7ecf6"), (1.0, "#a9a5dd")])
}

fn hero_svg() -> String {
    let defs = weather_defs()
        + &vertical(
            "sky",
            &[
                (0.0, "#0f1c45"),
                (0.38, "#2a57a8"),
                (0.68, "#8c86d6"),
                (0.88, "#f3a98a"),
                (1.0, "#ffd39a"),
            ],
        )
        + &glow("halo", "#ffd58a", 0.75)
        + &vertical("far", &[(0.0, "#5a5aa8"), (1.0, "#3b3f86")])
        + &vertical("near", &[(0.0, "#28306b"), (1.0, "#141a40")])
        + "<linearGradient id='read'><stop offset='0' stop-color='#080e26' stop-opacity='.86'/>\
           <stop offset='.62' stop-color='#080e26' stop-opacity='0'/></linearGradient>";
    let stars: String = [
        (60, 50),
        (140, 96),
        (228, 40),
        (330, 84),
        (418, 36),
        (520, 70),
        (640, 34),
        (96, 150),
        (276, 132),
        (760, 58),
        (900, 30),
        (1010, 66),
        (1120, 40),
    ]
    .iter()
    .map(|(x, y)| format!("<circle cx='{x}' cy='{y}' r='1.7' fill='#fff' fill-opacity='.65'/>"))
    .collect();
    let body = format!(
        "<rect width='1200' height='480' fill='url(#sky)'/>{stars}\
         <circle cx='610' cy='318' r='250' fill='url(#halo)'/>{}{}{}{}{}\
         <path d='M0 392 C130 330 250 350 370 384 S640 330 780 366 S1040 320 1200 372 V480 H0Z' fill='url(#far)'/>\
         <path d='M0 440 C180 384 330 420 500 434 S820 392 960 424 S1130 410 1200 424 V480 H0Z' fill='url(#near)'/>\
         <rect width='1200' height='480' fill='url(#read)'/>",
        sun(610.0, 318.0, 58.0, false),
        cloud(700.0, 330.0, 1.9, "url(#dusk)", 0.95),
        cloud(505.0, 210.0, 1.2, "url(#dusk)", 0.55),
        cloud(960.0, 170.0, 2.3, "url(#dusk)", 0.35),
        cloud(250.0, 330.0, 1.6, "url(#dusk)", 0.3),
    );
    svg(HERO.x, HERO.y, &defs, &body)
}

/// The nine visible faces of a D20 around (50, 50), lit from the top left.
fn d20(x: f32, y: f32, scale: f32, base: [u8; 3]) -> String {
    let faces: [(&str, f32); 10] = [
        ("50,4 10,27 50,22", 0.34),
        ("50,4 90,27 50,22", 0.16),
        ("10,27 50,22 22,70", 0.22),
        ("90,27 50,22 78,70", -0.12),
        ("10,27 10,73 22,70", 0.02),
        ("90,27 90,73 78,70", -0.36),
        ("10,73 22,70 50,96", -0.2),
        ("90,73 78,70 50,96", -0.46),
        ("22,70 78,70 50,96", -0.3),
        ("50,22 78,70 22,70", 0.08),
    ];
    let body: String = faces
        .iter()
        .map(|(points, light)| {
            let c = hex(shade(base, *light));
            format!("<polygon points='{points}' fill='{c}' stroke='#fff' stroke-opacity='.28' stroke-width='.8' stroke-linejoin='round'/>")
        })
        .collect();
    format!("<g transform='translate({x} {y}) scale({scale}) translate(-50 -50)'>{body}</g>")
}

/// A D6 seen from a corner, 100 units high.
fn d6(x: f32, y: f32, scale: f32, base: [u8; 3]) -> String {
    let (top, left, right) = (
        hex(shade(base, 0.5)),
        hex(shade(base, 0.12)),
        hex(shade(base, -0.28)),
    );
    let pip = |x: f32, y: f32, m: &str| {
        format!(
            "<circle r='5.4' fill='#fff' fill-opacity='.95' transform='translate({x} {y}) matrix({m})'/>"
        )
    };
    // Each face squashes and shears its round pips.
    let (t, l, r) = ("1 0 0 .55 0 0", ".72 .36 0 1 0 0", ".72 -.36 0 1 0 0");
    let pips = [
        pip(50.0, 26.0, t),
        pip(20.0, 48.0, l),
        pip(40.0, 80.0, l),
        pip(30.0, 64.0, l),
        pip(62.0, 58.0, r),
        pip(82.0, 48.0, r),
        pip(62.0, 81.0, r),
        pip(82.0, 71.0, r),
    ]
    .concat();
    format!(
        "<g transform='translate({x} {y}) scale({scale}) translate(-50 -50)' stroke-linejoin='round'>\
         <polygon points='50,4 92,26 50,48 8,26' fill='{top}' stroke='{top}' stroke-width='3'/>\
         <polygon points='8,26 50,48 50,96 8,74' fill='{left}' stroke='{left}' stroke-width='3'/>\
         <polygon points='92,26 50,48 50,96 92,74' fill='{right}' stroke='{right}' stroke-width='3'/>{pips}</g>"
    )
}

fn icon_svg(p: &Plugin) -> String {
    let c = p.color;
    let tile = |defs: String, body: String| {
        svg(
            100.0,
            100.0,
            &(defs
                + &vertical(
                    "tile",
                    &[(0.0, &hex(shade(c, 0.12))), (1.0, &hex(shade(c, -0.38)))],
                )),
            &format!(
                "<rect width='100' height='100' rx='23' fill='url(#tile)'/>{body}\
                <rect x='1' y='1' width='98' height='98' rx='22' fill='none' stroke='#fff' stroke-opacity='.16' stroke-width='2'/>"
            ),
        )
    };
    match p.id {
        WEATHER => tile(
            weather_defs(),
            sun(62.0, 40.0, 17.0, true) + &cloud(46.0, 76.0, 0.66, "url(#cloud)", 1.0),
        ),
        DICE => tile(String::new(), d20(50.0, 50.0, 0.76, shade(c, 0.35))),
        _ => tile(String::new(), String::new()),
    }
}

/// Artwork for cards and page headers. The subject sits right of centre, so
/// the left edge can carry text.
fn scene_svg(p: &Plugin, width: f32) -> String {
    let shift = width - SCENE.x;
    let c = p.color;
    let (dark, mid, light) = (
        hex(shade(c, -0.72)),
        hex(shade(c, -0.34)),
        hex(shade(c, 0.3)),
    );
    let mut defs = weather_defs()
        + &format!(
            "<linearGradient id='bg' x1='0' y1='0' x2='1' y2='1'><stop offset='0' stop-color='{dark}'/>\
             <stop offset='1' stop-color='{mid}'/></linearGradient>"
        )
        + &glow("halo", &light, 0.5);
    let base = format!("<rect width='{width}' height='240' fill='url(#bg)'/>");
    let rect = |x: f32, y: f32, w: f32, h: f32, r: f32, o: f32| {
        format!(
            "<rect x='{x}' y='{y}' width='{w}' height='{h}' rx='{r}' fill='#fff' fill-opacity='{o}'/>"
        )
    };
    let ring = |r: f32, o: f32| {
        format!(
            "<circle cx='300' cy='116' r='{r}' fill='none' stroke='#fff' stroke-opacity='{o}' stroke-width='9'/>"
        )
    };
    let motif = match p.id {
        WEATHER => {
            defs += &vertical(
                "sky",
                &[(0.0, "#16306e"), (0.6, "#4d86d8"), (1.0, "#b9cdf5")],
            );
            defs += &glow("warm", "#ffe3a1", 0.7);
            "<rect width='480' height='240' fill='url(#sky)'/>\
             <circle cx='330' cy='86' r='130' fill='url(#warm)'/>"
                .to_owned()
                + &sun(330.0, 86.0, 38.0, true)
                + &cloud(255.0, 176.0, 1.65, "url(#cloud)", 1.0)
                + &cloud(410.0, 190.0, 1.0, "url(#cloud)", 0.75)
                + &cloud(80.0, 110.0, 0.9, "#ffffff", 0.22)
                + &drops(
                    &[
                        (212.0, 190.0),
                        (242.0, 196.0),
                        (272.0, 190.0),
                        (302.0, 196.0),
                    ],
                    24.0,
                    4.5,
                    "#dbe8ff",
                )
        }
        DICE => {
            "<ellipse cx='280' cy='208' rx='170' ry='16' fill='#000' fill-opacity='.28'/>"
                .to_owned()
                + &d6(178.0, 154.0, 0.92, [0xE8, 0x5C, 0x9A])
                + &d20(296.0, 116.0, 1.72, shade(c, 0.22))
                + &d6(404.0, 166.0, 0.66, [0x4C, 0x8C, 0xF4])
        }
        fx::FOCUS_TIMER => {
            ring(78.0, 0.16)
                + "<path d='M300 38 A78 78 0 1 1 228 146' fill='none' stroke='#fff' stroke-opacity='.92' stroke-width='9' stroke-linecap='round'/>\
                   <path d='M300 74 V116 L328 134' fill='none' stroke='#fff' stroke-width='8' stroke-linecap='round' stroke-linejoin='round'/>"
        }
        fx::SCOREBOARD => {
            rect(196.0, 54.0, 92.0, 124.0, 12.0, 0.16)
                + &rect(312.0, 54.0, 92.0, 124.0, 12.0, 0.16)
                + "<g fill='none' stroke='#fff' stroke-width='12' stroke-linecap='round' stroke-linejoin='round'>\
                   <path d='M220 82 H264 V150 H220 M264 116 H226'/><path d='M336 82 H380 V116 H336 V150 H380'/></g>"
        }
        fx::DESK_LIGHTS => "<path d='M306 72 L188 214 H424Z' fill='#ffe9b0' fill-opacity='.28'/>\
             <path d='M270 74 L288 40 H324 L342 74Z' fill='#fff' fill-opacity='.92'/>\
             <circle cx='306' cy='80' r='12' fill='#ffe9b0'/>\
             <rect x='150' y='212' width='310' height='7' rx='3.5' fill='#fff' fill-opacity='.4'/>"
            .into(),
        fx::STREAM_MARKERS => {
            (0..13)
                .map(|i| {
                    let h = [
                        26.0, 54.0, 38.0, 78.0, 46.0, 92.0, 60.0, 34.0, 82.0, 50.0, 70.0, 30.0,
                        48.0,
                    ][i as usize % 13];
                    rect(160.0 + i as f32 * 22.0, 136.0 - h / 2.0, 9.0, h, 4.5, 0.38)
                })
                .collect::<String>()
                + "<path d='M262 46 h38 v58 l-19 -15 l-19 15z M372 46 h38 v58 l-19 -15 l-19 15z' fill='#fff'/>"
        }
        fx::KEY_NOTES => {
            let note = |x: f32, a: f32, o: f32| {
                format!(
                    "<g transform='translate({x} 120) rotate({a})'><rect x='-56' y='-62' width='112' height='124' rx='10' fill='#fff' fill-opacity='{o}'/></g>"
                )
            };
            note(238.0, -12.0, 0.25)
                + &note(362.0, 10.0, 0.25)
                + &note(300.0, 0.0, 0.94)
                + "<g stroke='#5a4a14' stroke-opacity='.7' stroke-width='7' stroke-linecap='round'>\
                   <path d='M266 90 H334 M266 114 H334 M266 138 H310'/></g>"
        }
        fx::CLIP_RELAY => {
            rect(176.0, 62.0, 248.0, 112.0, 12.0, 0.16)
                + &(0..8)
                    .map(|i| {
                        rect(188.0 + i as f32 * 29.0, 70.0, 16.0, 11.0, 3.0, 0.5)
                            + &rect(188.0 + i as f32 * 29.0, 155.0, 16.0, 11.0, 3.0, 0.5)
                    })
                    .collect::<String>()
                + "<path d='M282 94 L328 118 L282 142Z' fill='#fff'/>"
        }
        fx::CAPTIONS => {
            rect(180.0, 50.0, 240.0, 136.0, 16.0, 0.14)
                + &rect(204.0, 122.0, 132.0, 14.0, 7.0, 0.92)
                + &rect(344.0, 122.0, 52.0, 14.0, 7.0, 0.5)
                + &rect(204.0, 148.0, 76.0, 14.0, 7.0, 0.5)
                + &rect(288.0, 148.0, 108.0, 14.0, 7.0, 0.92)
        }
        fx::PIXEL_CLOCK => {
            // "12:4" in 3 by 5 pixels each, a colon between.
            let rows = [
                "010.111.0.101",
                "110.001.1.101",
                "010.111.0.111",
                "010.100.1.001",
                "111.111.0.001",
            ];
            rows.iter()
                .enumerate()
                .flat_map(|(y, row)| {
                    row.chars()
                        .enumerate()
                        .filter(|(_, c)| *c == '1')
                        .map(move |(x, _)| (168.0 + x as f32 * 19.0, 72.0 + y as f32 * 19.0))
                })
                .map(|(x, y)| rect(x, y, 16.0, 16.0, 3.0, 0.92))
                .collect()
        }
        "com.example.window-snapper" => {
            rect(176.0, 48.0, 120.0, 140.0, 10.0, 0.9)
                + &rect(304.0, 48.0, 120.0, 66.0, 10.0, 0.36)
                + &rect(304.0, 122.0, 120.0, 66.0, 10.0, 0.2)
        }
        "com.example.orbit-dials" => {
            ring(92.0, 0.18)
                + &ring(60.0, 0.32)
                + "<circle cx='300' cy='116' r='28' fill='#fff' fill-opacity='.94'/>\
                   <circle cx='365' cy='51' r='12' fill='#fff'/><circle cx='247' cy='144' r='9' fill='#fff'/>"
        }
        "com.example.taskbar-tint" => {
            rect(168.0, 48.0, 264.0, 146.0, 12.0, 0.14)
                + &rect(168.0, 168.0, 264.0, 26.0, 8.0, 0.85)
                + &(0..4)
                    .map(|i| rect(254.0 + i as f32 * 24.0, 174.0, 14.0, 14.0, 4.0, 0.0))
                    .collect::<String>()
                + "<path d='M262 174h14v14h-14z M286 174h14v14h-14z M310 174h14v14h-14z' fill='#1c3a55'/>"
        }
        _ => [(150.0, 0.85), (250.0, 0.5), (200.0, 0.5), (120.0, 0.3)]
            .iter()
            .enumerate()
            .map(|(i, (w, o))| rect(180.0, 62.0 + i as f32 * 32.0, *w, 14.0, 7.0, *o))
            .collect(),
    };
    svg(
        width,
        SCENE.y,
        &defs,
        &format!(
            "{base}<g transform='translate({shift} 0)'>\
             <circle cx='300' cy='110' r='210' fill='url(#halo)'/>{motif}</g>"
        ),
    )
}

struct Text {
    text: String,
    x: f32,
    y: f32,
    size: f32,
    bold: bool,
    color: Color32,
}

fn text(text: impl Into<String>, y: f32, size: f32) -> Text {
    Text {
        text: text.into(),
        x: 0.5,
        y,
        size,
        bold: false,
        color: Color32::from_white_alpha(205),
    }
}

fn strong(value: impl Into<String>, y: f32, size: f32) -> Text {
    Text {
        bold: true,
        color: Color32::WHITE,
        ..text(value, y, size)
    }
}

const DAYS: [(&str, &str, u8); 4] = [
    ("Now", "7°", 0),
    ("Thu", "9°", 1),
    ("Fri", "5°", 2),
    ("Sat", "3°", 3),
];
const ROLLS: [u32; 9] = [17, 4, 20, 11, 8, 1, 15, 13, 6];
const NUMBERS: [u32; 7] = [42, 7, 88, 19, 63, 100, 31];

fn pick<T: Copy>(list: &[T], presses: u32, fallback: T) -> T {
    list.get(presses as usize % list.len().max(1))
        .copied()
        .unwrap_or(fallback)
}

/// The cache name of a key's picture and the text on top of it.
fn face(p: &Plugin, action: usize, presses: u32) -> (String, Vec<Text>) {
    let (mut variant, texts) = match (p.id, action) {
        (WEATHER, 0) => {
            let (day, temp, sky) = pick(&DAYS, presses, DAYS[0]);
            (
                u32::from(sky),
                vec![
                    strong(temp, 0.70, 0.23),
                    text(
                        if presses.is_multiple_of(4) {
                            "Vilnius"
                        } else {
                            day
                        },
                        0.89,
                        0.13,
                    ),
                ],
            )
        }
        (WEATHER, 1) => {
            let (day, temp, sky) = pick(&DAYS, presses + 1, DAYS[1]);
            (
                u32::from(sky),
                vec![
                    text(day, 0.13, 0.13),
                    strong(temp, 0.71, 0.19),
                    text("2° low", 0.88, 0.12),
                ],
            )
        }
        (WEATHER, 2) => (
            0,
            vec![
                strong(
                    if presses.is_multiple_of(2) {
                        "7°C"
                    } else {
                        "45°F"
                    },
                    0.62,
                    0.25,
                ),
                text(
                    if presses.is_multiple_of(2) {
                        "Feels 4°"
                    } else {
                        "Feels 39°"
                    },
                    0.85,
                    0.12,
                ),
            ],
        ),
        (WEATHER, 3) => (0, vec![strong("40%", 0.72, 0.22), text("Rain", 0.89, 0.12)]),
        (WEATHER, 4) => (0, vec![strong("5 m/s", 0.72, 0.2), text("SW", 0.89, 0.12)]),
        (WEATHER, 5) => (
            0,
            vec![strong("63%", 0.72, 0.22), text("Humidity", 0.89, 0.12)],
        ),
        (WEATHER, 6) => (
            0,
            vec![strong("15:54", 0.74, 0.2), text("Sunset", 0.9, 0.12)],
        ),
        (DICE, 0) => {
            let roll = pick(&ROLLS, presses, 17);
            let mut t = strong(roll.to_string(), 0.475, 0.22);
            if roll == 20 {
                t.color = Color32::from_rgb(0xFF, 0xE0, 0x7A);
            }
            (0, vec![t, text("D20", 0.9, 0.12)])
        }
        (DICE, 1) => {
            let heads = presses.is_multiple_of(2);
            (
                0,
                vec![text(if heads { "Heads" } else { "Tails" }, 0.86, 0.15)],
            )
        }
        (DICE, 2) => (
            0,
            vec![
                strong(pick(&NUMBERS, presses, 42).to_string(), 0.45, 0.36),
                text("1 to 100", 0.82, 0.12),
            ],
        ),
        (fx::FOCUS_TIMER, 1) => (0, vec![strong("18:24", 0.5, 0.22)]),
        (fx::SCOREBOARD, 0) => (
            0,
            vec![
                strong((3 + presses).to_string(), 0.46, 0.4),
                text("Home", 0.85, 0.13),
            ],
        ),
        (fx::SCOREBOARD, 1) => (
            0,
            vec![
                strong((2 + presses).to_string(), 0.46, 0.4),
                text("Away", 0.85, 0.13),
            ],
        ),
        (fx::PIXEL_CLOCK, 0) => (0, vec![strong("14:02", 0.5, 0.26)]),
        (fx::STREAM_MARKERS, 1) => (
            0,
            vec![
                strong((12 + presses).to_string(), 0.46, 0.34),
                text("Markers", 0.85, 0.13),
            ],
        ),
        _ => {
            let glyph = p
                .actions
                .get(action)
                .map_or(icon::PUZZLE_PIECE, |a| a.glyph);
            (
                0,
                vec![Text {
                    color: Color32::WHITE,
                    ..text(glyph, 0.5, 0.46)
                }],
            )
        }
    };
    if (p.id, action) == (DICE, 1) {
        variant = presses % 2;
    }
    (format!("key/{}/{action}/{variant}", p.id), texts)
}

fn key_svg(p: &Plugin, action: usize, presses: u32) -> String {
    let c = p.color;
    let mut defs = weather_defs()
        + &vertical(
            "bg",
            &[(0.0, &hex(shade(c, -0.55))), (1.0, &hex(shade(c, -0.8)))],
        );
    let art = match (p.id, action) {
        (WEATHER, 0 | 1) => {
            let day = if action == 1 { presses + 1 } else { presses };
            let sky = pick(&DAYS, day, DAYS[0]).2;
            defs += &match sky {
                1 => vertical("sky", &[(0.0, "#3f8de0"), (1.0, "#1d4f94")]),
                2 => vertical("sky", &[(0.0, "#3f5478"), (1.0, "#1e2b45")]),
                3 => vertical("sky", &[(0.0, "#6f86ad"), (1.0, "#33456a")]),
                _ => vertical("sky", &[(0.0, "#3577c8"), (1.0, "#1b3f7a")]),
            };
            let dy = if action == 1 { 9.0 } else { 0.0 };
            let picture = match sky {
                1 => sun(50.0, 33.0, 13.0, true),
                2 => cloud(50.0, 44.0, 0.5, "url(#cloud)", 1.0) + &drops(&[(38.0, 48.0), (50.0, 50.0), (62.0, 48.0)], 8.0, 2.6, "#8fc0ff"),
                3 => {
                    cloud(50.0, 42.0, 0.5, "url(#cloud)", 1.0)
                        + &[(37.0, 51.0), (50.0, 54.0), (63.0, 51.0)]
                            .iter()
                            .map(|(x, y)| format!("<circle cx='{x}' cy='{y}' r='2.6' fill='#fff'/>"))
                            .collect::<String>()
                }
                _ => sun(61.0, 25.0, 11.0, true) + &cloud(46.0, 50.0, 0.48, "url(#cloud)", 1.0),
            };
            format!("<rect width='100' height='100' fill='url(#sky)'/><g transform='translate(7 {dy}) scale(.86)'>{picture}</g>")
        }
        (WEATHER, 2) => {
            "<path d='M44 13 a6 6 0 0 1 12 0 V29 a10 10 0 1 1 -12 0Z' fill='none' stroke='#fff' stroke-width='3'/>\
             <circle cx='50' cy='37' r='5.4' fill='#ff7a5c'/><path d='M50 37 V20' stroke='#ff7a5c' stroke-width='4' stroke-linecap='round'/>".into()
        }
        (WEATHER, 3) => {
            "<path d='M50 10 C50 10 32 32 32 43 a18 18 0 0 0 36 0 C68 32 50 10 50 10Z' fill='#6db1ff' fill-opacity='.32'/>\
             <path d='M33 39 Q42 33 50 39 T67 39 Q69 46 65 52 A18 18 0 0 1 35 52 Q31 46 33 39Z' fill='#6db1ff'/>".into()
        }
        (WEATHER, 4) => {
            "<g fill='none' stroke='#cfe4ff' stroke-width='4.4' stroke-linecap='round'>\
             <path d='M20 28 H56 a8.5 8.5 0 1 0 -8 -11'/><path d='M20 40 H74 a8.5 8.5 0 1 0 -8 -11'/><path d='M28 52 H58'/></g>".into()
        }
        (WEATHER, 5) => {
            "<g transform='translate(-10 2)'><path d='M50 12 C50 12 36 29 36 38 a14 14 0 0 0 28 0 C64 29 50 12 50 12Z' fill='#6db1ff'/></g>\
             <path d='M68 22 C68 22 60 32 60 37.500 a8 8 0 0 0 16 0 C76 32 68 22 68 22Z' fill='#b9dbff'/>".into()
        }
        (WEATHER, 6) => {
            defs += &vertical("set", &[(0.0, "#3a3f8c"), (0.45, "#d9788a"), (0.58, "#ffb866"), (0.581, "#232a5c"), (1.0, "#171c40")]);
            "<rect width='100' height='100' fill='url(#set)'/><path d='M31 58 a19 19 0 0 1 38 0Z' fill='url(#sun)'/>".into()
        }
        (DICE, 0) => d20(50.0, 44.0, 0.78, shade(c, 0.05)),
        (DICE, 1) => {
            defs += &vertical("coin", &[(0.0, "#ffe08a"), (1.0, "#d99a2b")]);
            let mark = if presses.is_multiple_of(2) {
                "<path d='M50 24 l5.300 10.700 11.800 1.700 -8.500 8.300 2 11.700 -10.600 -5.500 -10.600 5.500 2 -11.700 -8.500 -8.300 11.800 -1.700z' fill='#9a6412'/>"
            } else {
                "<path d='M34 48 L50 28 L66 48 M41 44 V54 H59 V44' fill='none' stroke='#9a6412' stroke-width='5' stroke-linejoin='round' stroke-linecap='round'/>"
            };
            format!("<circle cx='50' cy='43' r='29' fill='#8a5a10'/><circle cx='50' cy='40' r='29' fill='url(#coin)'/>\
                <circle cx='50' cy='40' r='23' fill='none' stroke='#9a6412' stroke-opacity='.55' stroke-width='2'/>{mark}")
        }
        (fx::FOCUS_TIMER, 1) => {
            "<circle cx='50' cy='50' r='40' fill='none' stroke='#fff' stroke-opacity='.18' stroke-width='6'/>\
             <path d='M50 10 A40 40 0 1 1 12 62' fill='none' stroke='#ff9a7a' stroke-width='6' stroke-linecap='round'/>".into()
        }
        _ => String::new(),
    };
    // Pictures above two lines of text.
    let art = if p.id == WEATHER && matches!(action, 2..=5) {
        format!("<g transform='translate(9 1) scale(.82)'>{art}</g>")
    } else {
        art
    };
    svg(
        100.0,
        100.0,
        &defs,
        &format!("<rect width='100' height='100' fill='url(#bg)'/>{art}"),
    )
}

/// The Deckly mark from `logo.rs`, as a texture.
pub fn logo(art: &mut Art, painter: &Painter, rect: Rect) {
    let px = (rect.width() * painter.pixels_per_point()).round() as u32;
    let key = ("logo".to_owned(), px);
    let texture = art.textures.entry(key).or_insert_with(|| {
        let data = crate::logo::icon(px);
        painter.ctx().load_texture(
            "logo",
            egui::ColorImage::from_rgba_unmultiplied(
                [data.width as usize, data.height as usize],
                &data.rgba,
            ),
            egui::TextureOptions::LINEAR,
        )
    });
    let id = texture.id();
    image(painter, rect, id, CornerRadius::ZERO, FULL);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::PLUGINS;

    #[test]
    fn all_artwork_parses() {
        assert!(rasterize(&hero_svg(), 64).is_some());
        for p in PLUGINS {
            assert!(rasterize(&icon_svg(p), 32).is_some());
            assert!(rasterize(&scene_svg(p, SCENE.x), 64).is_some());
            assert!(rasterize(&scene_svg(p, BANNER.x), 64).is_some());
            for action in 0..p.actions.len() {
                for presses in 0..4 {
                    assert!(rasterize(&key_svg(p, action, presses), 32).is_some());
                }
            }
        }
    }

    #[test]
    fn crops_keep_the_aspect_ratio() {
        for to in [vec2(900.0, 100.0), vec2(100.0, 300.0), vec2(480.0, 240.0)] {
            let uv = crop(SCENE, to, 0.6);
            let shown = uv.width() * SCENE.x / (uv.height() * SCENE.y);
            assert!((shown - to.x / to.y).abs() < 0.01);
            assert!(FULL.contains_rect(uv));
        }
    }
}
