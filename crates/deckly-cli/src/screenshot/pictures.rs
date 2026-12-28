//! Puts drawn keys together into one picture. Flat styles are SVGs; the 3D
//! ones lay the keys onto a picture of an empty deck, rendered once from
//! `docs/assets/deck-*.blend`. Both decks are Deckly's own drawing.

use deckly_draw::image::{
    self, ExtendedColorType, ImageEncoder, Rgba, RgbaImage,
    codecs::png::{CompressionType, FilterType, PngEncoder},
    imageops,
};
use deckly_draw::render_svg;
use deckly_draw::resvg::{self, tiny_skia, usvg};
use serde::Deserialize;
use std::fmt::Write;
use std::path::Path;
use std::sync::Arc;

pub const COLUMNS: usize = 5;
pub const ROWS: usize = 3;
pub const KEYS: usize = COLUMNS * ROWS;
/// The side a key is drawn at: four times a real one, for sharp pictures.
pub const KEY_SIZE: u32 = 288;
/// A key's rounded corners, as a part of its side.
const CORNER: f32 = 0.16;
/// Keys darken the wallpaper a little, so that they stand out.
const WALLPAPER_LIGHT: f32 = 0.8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Style {
    Grid,
    Panel,
    Banner,
    Desk,
    Dark,
}

/// What a banner says beside the keys.
pub struct Texts<'a> {
    pub name: &'a str,
    pub tagline: &'a str,
    pub icon: Option<RgbaImage>,
}

/// The wallpaper keys have unless the file names one.
pub fn wallpaper() -> Result<RgbaImage, String> {
    let svg = render_svg(include_bytes!("wallpaper.svg"), 1500)?;
    // The picture is wider than high; the rest of the square is clear.
    Ok(imageops::crop_imm(&svg, 0, 300, 1500, 900).to_image())
}

impl Style {
    /// The space between two keys, as a part of a key's side.
    fn gap(self) -> f32 {
        match self {
            Self::Grid => 40. / 240.,
            Self::Panel => 40. / 180.,
            Self::Banner => 25. / 150.,
            Self::Desk | Self::Dark => 0.6 / 1.35,
        }
    }
}

/// One key's piece of the wallpaper, which covers all keys and the space
/// between them.
pub fn tile(wall: &RgbaImage, style: Style, index: usize) -> RgbaImage {
    let step = 1. + style.gap();
    let across = (COLUMNS as f32 - 1.) * step + 1.;
    let down = (ROWS as f32 - 1.) * step + 1.;
    let (w, h) = (wall.width() as f32, wall.height() as f32);
    let side = (w / across).min(h / down);
    let x = (w - across * side) / 2. + (index % COLUMNS) as f32 * step * side;
    let y = (h - down * side) / 2. + (index / COLUMNS) as f32 * step * side;
    let size = (side as u32).max(1);
    let piece = imageops::crop_imm(wall, x as u32, y as u32, size, size).to_image();
    let mut tile = imageops::resize(&piece, KEY_SIZE, KEY_SIZE, imageops::FilterType::Triangle);
    for pixel in tile.pixels_mut() {
        let light = WALLPAPER_LIGHT * f32::from(pixel.0[3]) / 255.;
        for c in &mut pixel.0[..3] {
            *c = (f32::from(*c) * light) as u8;
        }
        pixel.0[3] = 255;
    }
    tile
}

/// Draws the picture; `keys` has one for each place, row by row.
pub fn draw(style: Style, keys: &[RgbaImage], texts: &Texts) -> Result<RgbaImage, String> {
    match style {
        Style::Grid => {
            let back = r##"<rect width="1600" height="1000" fill="#17171f"/>"##;
            flat((1600, 1000), keys, None, |svg| {
                svg.push_str(back);
                rows(svg, style, (120., 120.), 240.);
            })
        }
        Style::Panel => flat((1600, 1000), keys, None, |svg| {
            svg.push_str(PANEL);
            rows(svg, style, (270., 190.), 180.);
        }),
        Style::Banner => flat((1600, 560), keys, texts.icon.as_ref(), |svg| {
            svg.push_str(r##"<rect width="1600" height="560" fill="url(#back)"/>"##);
            if texts.icon.is_some() {
                svg.push_str(r#"<image href="icon" x="100" y="112" width="136" height="136"/>"#);
            }
            text(
                svg,
                texts.name,
                350.,
                92.,
                600.,
                r##"font-weight="bold" fill="#fff""##,
            );
            text(svg, texts.tagline, 415., 34., 640., r##"fill="#b9bccb""##);
            svg.push_str(r#"<g transform="rotate(-6 1250 280)">"#);
            rows(svg, style, (810., 30.), 150.);
            svg.push_str("</g>");
        }),
        Style::Desk => deck(include_bytes!("desk.jpg"), keys),
        Style::Dark => deck(include_bytes!("dark.jpg"), keys),
    }
}

const PANEL: &str = r##"<rect width="1600" height="1000" fill="url(#back)"/>
<rect x="190" y="150" width="1220" height="760" rx="60" fill="#000" opacity=".6" filter="url(#soft)"/>
<rect x="180" y="110" width="1240" height="780" rx="60" fill="url(#panel)" stroke="#4a4c5a" stroke-width="2"/>"##;

const DEFS: &str = r##"<defs>
<linearGradient id="back" x2="1" y2="1"><stop stop-color="#23233a"/><stop offset="1" stop-color="#12121d"/></linearGradient>
<linearGradient id="panel" x2="0" y2="1"><stop stop-color="#2c2d36"/><stop offset="1" stop-color="#17181e"/></linearGradient>
<filter id="soft" x="-20%" y="-20%" width="140%" height="150%"><feGaussianBlur stdDeviation="26"/></filter>
</defs>"##;

/// All keys, the first at `(left, top)`, each `side` wide.
fn rows(svg: &mut String, style: Style, (left, top): (f32, f32), side: f32) {
    let step = side * (1. + style.gap());
    let corner = side * CORNER;
    for i in 0..KEYS {
        let x = left + (i % COLUMNS) as f32 * step;
        let y = top + (i / COLUMNS) as f32 * step;
        let shape = format!(r#"x="{x}" y="{y}" width="{side}" height="{side}""#);
        // Writing to a String cannot fail.
        let _ = write!(
            svg,
            r##"<clipPath id="k{i}"><rect {shape} rx="{corner}"/></clipPath><image href="{i}" {shape} clip-path="url(#k{i})"/><rect {shape} rx="{corner}" fill="none" stroke="#fff" stroke-opacity=".16" stroke-width="2"/>"##
        );
    }
}

/// A line of text that starts at 100, smaller when it needs more `room`.
fn text(svg: &mut String, text: &str, y: f32, size: f32, room: f32, look: &str) {
    // The usual width of a letter; the font's own would need shaping here.
    let wide = text.chars().count() as f32 * size * 0.56;
    let size = size * (room / wide.max(1.)).min(1.);
    let text = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace(|c: char| c.is_control(), " ");
    let _ = write!(
        svg,
        r#"<text x="100" y="{y}" font-family="Noto Sans" font-size="{size}" {look}>{text}</text>"#
    );
}

/// Draws an SVG in which `<image href="3">` is the fourth key.
fn flat(
    (width, height): (u32, u32),
    keys: &[RgbaImage],
    icon: Option<&RgbaImage>,
    content: impl FnOnce(&mut String),
) -> Result<RgbaImage, String> {
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">{DEFS}"#
    );
    content(&mut svg);
    svg.push_str("</svg>");
    let mut named = Vec::new();
    for (i, key) in keys.iter().enumerate() {
        named.push((i.to_string(), Arc::new(png(key, CompressionType::Fast)?)));
    }
    if let Some(icon) = icon {
        named.push(("icon".into(), Arc::new(png(icon, CompressionType::Fast)?)));
    }
    let mut fonts = usvg::fontdb::Database::new();
    fonts.load_font_data(include_bytes!("Bold.ttf").to_vec());
    fonts.load_font_data(include_bytes!("Regular.ttf").to_vec());
    let options = usvg::Options {
        fontdb: Arc::new(fonts),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(move |href, _| {
                let (_, png) = named.iter().find(|(name, _)| name == href)?;
                Some(usvg::ImageKind::PNG(png.clone()))
            }),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(&svg, &options).map_err(|e| e.to_string())?;
    let mut pixels = tiny_skia::Pixmap::new(width, height).ok_or("cannot allocate the picture")?;
    resvg::render(&tree, Default::default(), &mut pixels.as_mut());
    // Nothing is clear in these pictures, so premultiplied is the same.
    RgbaImage::from_raw(width, height, pixels.take()).ok_or_else(|| "wrong picture size".into())
}

/// Where the screens' corners are in the empty deck's picture: top left, top
/// right, bottom right, bottom left.
const SCREENS: [[(f32, f32); 4]; KEYS] = [
    [
        (560.0, 199.0),
        (684.6, 208.0),
        (661.1, 333.4),
        (535.3, 322.9),
    ],
    [
        (740.9, 212.1),
        (869.6, 221.5),
        (848.0, 349.1),
        (718.0, 338.2),
    ],
    [
        (927.8, 225.7),
        (1060.8, 235.3),
        (1041.1, 365.3),
        (906.7, 354.0),
    ],
    [
        (1120.9, 239.7),
        (1258.5, 249.7),
        (1241.0, 382.0),
        (1101.9, 370.4),
    ],
    [
        (1320.6, 254.2),
        (1462.9, 264.5),
        (1447.7, 399.4),
        (1303.8, 387.3),
    ],
    [
        (524.1, 378.9),
        (650.5, 390.1),
        (626.2, 519.9),
        (498.6, 507.0),
    ],
    [
        (707.6, 395.2),
        (838.2, 406.8),
        (815.8, 539.0),
        (683.8, 525.7),
    ],
    [
        (897.2, 412.0),
        (1032.3, 424.1),
        (1011.9, 558.7),
        (875.4, 545.0),
    ],
    [
        (1093.3, 429.5),
        (1233.0, 441.9),
        (1214.9, 579.2),
        (1073.6, 564.9),
    ],
    [
        (1296.2, 447.5),
        (1440.9, 460.4),
        (1425.1, 600.3),
        (1278.8, 585.6),
    ],
    [
        (487.0, 565.0),
        (615.2, 578.6),
        (590.0, 713.0),
        (460.6, 697.7),
    ],
    [
        (673.1, 584.7),
        (805.6, 598.8),
        (782.4, 735.7),
        (648.5, 719.9),
    ],
    [
        (865.6, 605.1),
        (1002.7, 619.6),
        (981.6, 759.3),
        (843.0, 742.9),
    ],
    [
        (1064.7, 626.2),
        (1206.7, 641.3),
        (1187.8, 783.7),
        (1044.3, 766.7),
    ],
    [
        (1270.9, 648.1),
        (1417.9, 663.7),
        (1401.6, 809.0),
        (1252.8, 791.4),
    ],
];
/// How much of the room's reflections a lit screen still shows.
const REFLECTION: f32 = 0.3;
/// How bright the light around the screens is.
const GLOW: f32 = 0.55;

/// Lights the screens of an empty deck.
fn deck(empty: &[u8], keys: &[RgbaImage]) -> Result<RgbaImage, String> {
    let empty = image::load_from_memory(empty).map_err(|e| e.to_string())?;
    let mut picture = empty.into_rgba8();
    let mut light = RgbaImage::new(picture.width(), picture.height());
    for (key, corners) in keys.iter().zip(&SCREENS) {
        screen(&mut light, key, corners);
    }
    // A quarter of the size is enough for something this soft.
    let (w, h) = light.dimensions();
    let small = imageops::resize(&light, w / 4, h / 4, imageops::FilterType::Triangle);
    let soft = imageops::blur(&small, 4.);
    let glow = imageops::resize(&soft, w, h, imageops::FilterType::Triangle);
    for ((out, light), glow) in picture.pixels_mut().zip(light.pixels()).zip(glow.pixels()) {
        let covered = f32::from(light.0[3]) / 255.;
        for ((out, light), glow) in out.0.iter_mut().zip(light.0).zip(glow.0).take(3) {
            let mut value = f32::from(*out) / 255. * (1. - covered * (1. - REFLECTION));
            for added in [f32::from(glow) / 255. * GLOW, f32::from(light) / 255.] {
                value = 1. - (1. - value) * (1. - added);
            }
            *out = (value * 255.).round() as u8;
        }
        out.0[3] = 255;
    }
    Ok(picture)
}

/// Draws a key into four corners of `light`, seen in perspective. The colours
/// are multiplied with how much of the pixel it covers.
fn screen(light: &mut RgbaImage, key: &RgbaImage, corners: &[(f32, f32); 4]) {
    let Some(map) = unproject(corners) else {
        return;
    };
    let edge = |pick: fn(&(f32, f32)) -> f32| {
        let all = corners.iter().map(pick);
        let (low, high) = (all.clone().fold(f32::MAX, f32::min), all.fold(0., f32::max));
        low.floor().max(0.) as u32..high.ceil() as u32
    };
    // Three by three samples for each pixel keep edges and letters smooth.
    const SAMPLES: [f32; 3] = [1. / 6., 0.5, 5. / 6.];
    for y in edge(|c| c.1) {
        for x in edge(|c| c.0) {
            let mut sum = [0f32; 4];
            for dy in SAMPLES {
                for dx in SAMPLES {
                    let (u, v) = map(x as f32 + dx, y as f32 + dy);
                    if !inside(u, v) {
                        continue;
                    }
                    for (sum, c) in sum.iter_mut().zip(sample(key, u, v)) {
                        *sum += c;
                    }
                }
            }
            if sum[3] > 0.
                && let Some(out) = light.get_pixel_mut_checked(x, y)
            {
                *out = Rgba(sum.map(|c| (c / 9.).round() as u8));
            }
        }
    }
}

/// Whether a point of the unit square is inside the rounded key.
fn inside(u: f32, v: f32) -> bool {
    let past = |t: f32| (CORNER - t).max(t - 1. + CORNER).max(0.);
    (0. ..=1.).contains(&u) && (0. ..=1.).contains(&v) && past(u).hypot(past(v)) <= CORNER
}

/// The key's colour between four of its pixels.
fn sample(key: &RgbaImage, u: f32, v: f32) -> [f32; 4] {
    let at = |t: f32, size: u32| {
        let t = (t * size as f32 - 0.5).clamp(0., size as f32 - 1.);
        (t as u32, (t as u32 + 1).min(size - 1), t.fract())
    };
    let ((x0, x1, fx), (y0, y1, fy)) = (at(u, key.width()), at(v, key.height()));
    let mut out = [0.; 4];
    for (x, y, part) in [
        (x0, y0, (1. - fx) * (1. - fy)),
        (x1, y0, fx * (1. - fy)),
        (x0, y1, (1. - fx) * fy),
        (x1, y1, fx * fy),
    ] {
        if let Some(pixel) = key.get_pixel_checked(x, y) {
            for (out, c) in out.iter_mut().zip(pixel.0) {
                *out += f32::from(c) * part;
            }
        }
    }
    out
}

/// From a point of the picture to one of the unit square whose corners are
/// there: the inverse of a projective map.
fn unproject(corners: &[(f32, f32); 4]) -> Option<impl Fn(f32, f32) -> (f32, f32)> {
    let [(x0, y0), (x1, y1), (x2, y2), (x3, y3)] = *corners;
    let (dx1, dx2, sx) = (x1 - x2, x3 - x2, x0 - x1 + x2 - x3);
    let (dy1, dy2, sy) = (y1 - y2, y3 - y2, y0 - y1 + y2 - y3);
    let det = dx1 * dy2 - dx2 * dy1;
    if det.abs() < 1e-6 {
        return None;
    }
    let g = (sx * dy2 - dx2 * sy) / det;
    let h = (dx1 * sy - sx * dy1) / det;
    let (a, b, c) = (x1 - x0 + g * x1, x3 - x0 + h * x3, x0);
    let (d, e, f) = (y1 - y0 + g * y1, y3 - y0 + h * y3, y0);
    // The adjugate is the inverse up to a factor, which cancels out.
    let m = [
        [e - f * h, c * h - b, b * f - c * e],
        [f * g - d, a - c * g, c * d - a * f],
        [d * h - e * g, b * g - a * h, a * e - b * d],
    ];
    Some(move |x: f32, y: f32| {
        let [u, v, w] = m.map(|[p, q, r]| p * x + q * y + r);
        (u / w, v / w)
    })
}

fn png(picture: &RgbaImage, compression: CompressionType) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    PngEncoder::new_with_quality(&mut bytes, compression, FilterType::Adaptive)
        .write_image(
            picture,
            picture.width(),
            picture.height(),
            ExtendedColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}

pub fn save(picture: &RgbaImage, path: &Path) -> Result<(), String> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    }
    // Nothing in it is clear, and without that the file is smaller.
    let opaque = image::DynamicImage::ImageRgba8(picture.clone()).into_rgb8();
    let mut bytes = Vec::new();
    PngEncoder::new_with_quality(&mut bytes, CompressionType::Best, FilterType::Adaptive)
        .write_image(
            &opaque,
            opaque.width(),
            opaque.height(),
            ExtendedColorType::Rgb8,
        )
        .map_err(|e| e.to_string())?;
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> Vec<RgbaImage> {
        let color = |i: usize| Rgba([255, (i * 16) as u8, 0, 255]);
        (0..KEYS)
            .map(|i| RgbaImage::from_pixel(48, 48, color(i)))
            .collect()
    }

    #[test]
    fn every_style_shows_every_key_in_its_place() {
        let texts = Texts {
            name: "Dice & <Co>",
            tagline: "Roll",
            icon: Some(RgbaImage::from_pixel(9, 9, Rgba([0, 255, 0, 255]))),
        };
        let red = |picture: &RgbaImage, x: f32, y: f32| {
            let pixel = picture.get_pixel(x as u32, y as u32).0;
            (pixel[0] > 240).then_some(pixel[1])
        };
        let grid = draw(Style::Grid, &keys(), &texts).unwrap();
        assert_eq!(grid.dimensions(), (1600, 1000));
        assert_eq!(red(&grid, 240., 240.), Some(0));
        assert_eq!(red(&grid, 520., 520.), Some(6 * 16));
        assert_eq!(red(&grid, 122., 122.), None, "corners are round");
        let panel = draw(Style::Panel, &keys(), &texts).unwrap();
        assert_eq!(red(&panel, 1240., 720.), Some(14 * 16));
        let banner = draw(Style::Banner, &keys(), &texts).unwrap();
        assert_eq!(banner.dimensions(), (1600, 560));
        assert_eq!(banner.get_pixel(170, 180).0, [0, 255, 0, 255]);
        assert!(banner.enumerate_pixels().any(|(x, y, p)| {
            x < 700 && (280..350).contains(&y) && p.0[..3].iter().all(|&c| c > 240)
        }));
        // The dark deck differs in its picture only.
        let deck = draw(Style::Desk, &keys(), &texts).unwrap();
        for (i, corners) in SCREENS.iter().enumerate() {
            let x = corners.iter().map(|c| c.0).sum::<f32>() / 4.;
            let y = corners.iter().map(|c| c.1).sum::<f32>() / 4.;
            let green = red(&deck, x, y).unwrap_or_default();
            assert!(usize::from(green).abs_diff(i * 16) < 60, "{i} {green}");
        }
        let empty = image::load_from_memory(include_bytes!("dark.jpg")).unwrap();
        assert_eq!((empty.width(), empty.height()), deck.dimensions());
    }

    #[test]
    fn corners_map_to_corners() {
        for corners in &SCREENS {
            let map = unproject(corners).unwrap();
            let unit = [(0., 0.), (1., 0.), (1., 1.), (0., 1.)];
            for (&(x, y), (u, v)) in corners.iter().zip(unit) {
                let (a, b) = map(x, y);
                assert!((a - u).abs() < 0.01 && (b - v).abs() < 0.01, "{a} {b}");
            }
        }
        assert!(unproject(&[(1., 1.); 4]).is_none());
    }

    #[test]
    fn tiles_cover_the_wallpaper_from_edge_to_edge() {
        let wall = wallpaper().unwrap();
        assert_eq!(wall.dimensions(), (1500, 900));
        assert!(wall.pixels().all(|p| p.0[3] == 255));
        for style in [Style::Grid, Style::Desk] {
            assert_ne!(tile(&wall, style, 0), tile(&wall, style, 14));
        }
        // A tiny wallpaper is still one.
        assert_eq!(
            tile(&RgbaImage::new(1, 1), Style::Grid, 14).width(),
            KEY_SIZE
        );
    }
}
