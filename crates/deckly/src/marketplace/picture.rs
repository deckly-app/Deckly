//! Pictures that stay sharp at the size they are shown.
//!
//! egui-wgpu has no mipmaps: a picture drawn at much less than its size loses
//! whole rows of pixels, and text in it falls apart. So a picture is scaled
//! here, to exactly the pixels it covers, and drawn one to one.

use eframe::egui::{self, ColorImage, TextureHandle, TextureId, TextureOptions, Vec2, vec2};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// Sizes kept of one picture. An icon is shown at up to four.
const MAX_SIZES: usize = 5;
/// How long a new size must last before the picture is scaled again. While
/// the window is being resized, every frame asks for another one.
const SETTLE: f64 = 0.12;

#[derive(Clone)]
pub struct Picture(Arc<Inner>);

struct Inner {
    name: String,
    image: ColorImage,
    sizes: Mutex<Sizes>,
}

#[derive(Default)]
struct Sizes {
    /// The one used last is at the end.
    made: Vec<([usize; 2], TextureHandle)>,
    /// A size that is not made yet, and since when it is asked for.
    wanted: Option<([usize; 2], f64)>,
}

impl Picture {
    pub fn new(name: impl Into<String>, image: ColorImage) -> Self {
        Self(Arc::new(Inner {
            name: name.into(),
            image,
            sizes: Mutex::default(),
        }))
    }

    /// Its own size in pixels.
    pub fn size(&self) -> Vec2 {
        let [width, height] = self.0.image.size;
        vec2(width as f32, height as f32)
    }

    /// The picture for an area of this many points.
    pub fn texture(&self, ctx: &egui::Context, points: Vec2) -> TextureId {
        let size = self.pixels(points * ctx.pixels_per_point());
        let now = ctx.input(|i| i.time);
        let mut sizes = self.0.sizes.lock().unwrap_or_else(PoisonError::into_inner);
        let sizes = &mut *sizes;
        if let Some(at) = sizes.made.iter().position(|(s, _)| *s == size) {
            let used = sizes.made.remove(at);
            let id = used.1.id();
            sizes.made.push(used);
            return id;
        }
        // Until the size settles, one that is there already does. An icon is
        // small enough to be scaled at once, for each place that shows it.
        let large = size[0].max(size[1]) > 256;
        if let Some((_, near)) = sizes.made.last().filter(|_| large) {
            let since = match sizes.wanted {
                Some((wanted, since)) if wanted == size => since,
                _ => now,
            };
            if now - since < SETTLE {
                sizes.wanted = Some((size, since));
                ctx.request_repaint_after(Duration::from_secs_f64(SETTLE));
                return near.id();
            }
        }
        sizes.wanted = None;
        let image = scaled(&self.0.image, size);
        let texture = ctx.load_texture(&self.0.name, image, TextureOptions::LINEAR);
        let id = texture.id();
        if sizes.made.len() >= MAX_SIZES {
            drop(sizes.made.remove(0));
        }
        sizes.made.push((size, texture));
        id
    }

    /// The size to scale to. Never larger than the picture: the graphics
    /// card can enlarge it as well.
    fn pixels(&self, pixels: Vec2) -> [usize; 2] {
        let [width, height] = self.0.image.size;
        let side = |wanted: f32, own: usize| (wanted.round() as usize).clamp(1, own.max(1));
        [side(pixels.x, width), side(pixels.y, height)]
    }
}

fn scaled(image: &ColorImage, size: [usize; 2]) -> ColorImage {
    if image.size == size {
        return image.clone();
    }
    // The pixels are premultiplied, so transparent ones leave no dark edge.
    let bytes = image.pixels.iter().flat_map(|p| p.to_array()).collect();
    let [width, height] = image.size.map(|side| side as u32);
    let Some(from) = image::RgbaImage::from_raw(width, height, bytes) else {
        return image.clone();
    };
    let filter = image::imageops::FilterType::Lanczos3;
    let mut to = image::imageops::resize(&from, size[0] as u32, size[1] as u32, filter);
    for pixel in to.pixels_mut() {
        // The filter overshoots a little at hard edges.
        let [r, g, b, a] = pixel.0;
        pixel.0 = [r.min(a), g.min(a), b.min(a), a];
    }
    ColorImage::from_rgba_premultiplied(size, to.as_raw())
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Color32;

    fn stripes() -> Picture {
        // Rows of white and black, which skipping rows turns into one colour.
        let pixels = (0..1000 * 1000)
            .map(|i| Color32::from_gray(if (i / 1000) % 2 == 0 { 255 } else { 0 }))
            .collect();
        Picture::new("stripes", ColorImage::new([1000, 1000], pixels))
    }

    fn at(ctx: &egui::Context, picture: &Picture, time: f64, side: f32) -> TextureId {
        let mut id = None;
        let input = egui::RawInput {
            time: Some(time),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            id = Some(picture.texture(ui.ctx(), Vec2::splat(side)));
        });
        output.textures_delta.clear();
        id.unwrap()
    }

    #[test]
    fn every_row_counts_when_a_picture_gets_smaller() {
        let small = scaled(&stripes().0.image, [100, 100]);
        assert_eq!(small.size, [100, 100]);
        let middle = small.pixels[50 * 100 + 50].r();
        assert!((100..156).contains(&middle), "{middle}");
    }

    #[test]
    fn it_is_scaled_to_the_pixels_it_covers_and_not_enlarged() {
        let picture = stripes();
        assert_eq!(picture.pixels(vec2(140.4, 325.6)), [140, 326]);
        assert_eq!(picture.pixels(vec2(4000.0, 0.0)), [1000, 1]);
    }

    #[test]
    fn a_large_picture_waits_until_its_size_settles() {
        let (ctx, picture) = (egui::Context::default(), stripes());
        let first = at(&ctx, &picture, 0.0, 500.0);
        assert_eq!(at(&ctx, &picture, 0.05, 510.0), first);
        assert_eq!(at(&ctx, &picture, 0.10, 520.0), first);
        assert_ne!(at(&ctx, &picture, 0.30, 520.0), first);
        assert_eq!(at(&ctx, &picture, 0.35, 500.0), first);
        for side in 0..20 {
            at(&ctx, &picture, 1.0, 20.0 + side as f32);
        }
        assert!(picture.0.sizes.lock().unwrap().made.len() <= MAX_SIZES);
    }
}
