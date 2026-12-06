//! Avatars and server icons: downloaded once, cut to a small square and
//! given their shape here (round for people, rounded square for servers),
//! so the window only draws finished pixels. 64 px covers 2x screens for
//! the largest picture (28 px). About 16 KB each, kept for the session.

use image::imageops::FilterType;
use slint::{Rgba8Pixel, SharedPixelBuffer};

pub const SIDE: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Circle,
    /// A rounded square, like server icons in the Zrzur app
    Rounded,
}

/// How much of the pixel (x, y) is inside the shape, 0..=1 (soft edge).
fn coverage(shape: Shape, x: u32, y: u32) -> f32 {
    let side = SIDE as f32;
    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
    let distance_outside = match shape {
        Shape::Circle => {
            let r = side / 2.0;
            ((px - r).powi(2) + (py - r).powi(2)).sqrt() - r
        }
        Shape::Rounded => {
            // 30 % corner radius, as the server icons in the app
            let r = side * 0.3;
            let cx = px.clamp(r, side - r);
            let cy = py.clamp(r, side - r);
            ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r
        }
    };
    (0.5 - distance_outside).clamp(0.0, 1.0)
}

/// Zrzur's own default pictures (assets/avatars, from the web app), in the
/// web app's order: an account without a picture gets one of these, never
/// the voice server's old one.
const DEFAULT_AVATARS: [&str; 20] = [
    include_str!("../assets/avatars/avatar-01-raspberry.svg"),
    include_str!("../assets/avatars/avatar-02-cherry.svg"),
    include_str!("../assets/avatars/avatar-03-coral.svg"),
    include_str!("../assets/avatars/avatar-04-tangerine.svg"),
    include_str!("../assets/avatars/avatar-05-amber.svg"),
    include_str!("../assets/avatars/avatar-06-lemon.svg"),
    include_str!("../assets/avatars/avatar-07-lime.svg"),
    include_str!("../assets/avatars/avatar-08-leaf.svg"),
    include_str!("../assets/avatars/avatar-09-mint.svg"),
    include_str!("../assets/avatars/avatar-10-teal.svg"),
    include_str!("../assets/avatars/avatar-11-cyan.svg"),
    include_str!("../assets/avatars/avatar-12-ocean.svg"),
    include_str!("../assets/avatars/avatar-13-royal.svg"),
    include_str!("../assets/avatars/avatar-14-indigo.svg"),
    include_str!("../assets/avatars/avatar-15-violet.svg"),
    include_str!("../assets/avatars/avatar-16-lavender.svg"),
    include_str!("../assets/avatars/avatar-17-rose.svg"),
    include_str!("../assets/avatars/avatar-18-berry.svg"),
    include_str!("../assets/avatars/avatar-19-slate.svg"),
    include_str!("../assets/avatars/avatar-20-midnight.svg"),
];

/// Which default picture an account gets, as in the web and phone apps
/// (`defaultAvatarIndex`): FNV-1a over `zrzur-default-v1:<id>`, so the same
/// account has the same face in every Zrzur app.
pub fn default_avatar_index(user_id: &str) -> usize {
    let mut hash: u32 = 2166136261;
    for byte in format!("zrzur-default-v1:{user_id}").bytes() {
        hash ^= byte as u32;
        hash = hash.wrapping_mul(16777619);
    }
    (hash % DEFAULT_AVATARS.len() as u32) as usize
}

/// The default picture `index`, as a vector image: the window draws it
/// sharp at any size (it is already a circle)
pub fn default_avatar(index: usize) -> Option<slint::Image> {
    let svg = DEFAULT_AVATARS.get(index)?;
    slint::Image::load_from_svg_data(svg.as_bytes()).map_err(|e| log::warn!("default avatar {index}: {e:?}")).ok()
}

/// The largest picture decoded (wider or taller: shown as the initial).
/// Avatars and icons are small; this keeps a broken or hostile file from
/// taking hundreds of MB while it is decoded.
const MAX_SIDE: u32 = 8192;
const MAX_DECODE_BYTES: u64 = 128 << 20;

/// Decode any picture the file server sends, crop the middle square,
/// scale it down and cut its shape.
pub fn prepare(bytes: &[u8], shape: Shape) -> anyhow::Result<SharedPixelBuffer<Rgba8Pixel>> {
    use image::GenericImageView;
    let small = one_of_few(|| -> anyhow::Result<image::RgbaImage> {
        let img = decode(bytes)?;
        let (w, h) = (img.width(), img.height());
        let side = w.min(h);
        // the middle square, read in place (no copy of the whole picture)
        let square = img.view((w - side) / 2, (h - side) / 2, side, side);
        Ok(image::imageops::resize(&*square, SIDE, SIDE, FilterType::CatmullRom))
    })?;

    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(SIDE, SIDE);
    for (out, (x, y, px)) in buf.make_mut_slice().iter_mut().zip(small.enumerate_pixels()) {
        let [r, g, b, a] = px.0;
        let a = (a as f32 * coverage(shape, x, y)).round() as u8;
        *out = Rgba8Pixel { r, g, b, a };
    }
    Ok(buf)
}

/// The box a picture in a message is shown in, in logical pixels, as the
/// web app (`fitMessageMedia`): at most `max` on each side, small ones made
/// at least 160 wide or 120 tall, the shape kept; unknown size: 160×120
pub fn fit_media(width: u32, height: u32, max: f32) -> (f32, f32) {
    if width == 0 || height == 0 {
        return (160f32.min(max), 120f32.min(max * 0.75));
    }
    let (w, h) = (width as f32, height as f32);
    let scale = (160.0 / w).max(120.0 / h).max(1.0).min(max / w).min(max / h);
    ((w * scale).round(), (h * scale).round())
}

/// At most two pictures are decoded at once: a chat full of photos would
/// otherwise hold every one at full size together (memory the system then
/// keeps from the game)
static DECODING: std::sync::Mutex<usize> = std::sync::Mutex::new(0);
static DECODED: std::sync::Condvar = std::sync::Condvar::new();
const AT_ONCE: usize = 2;

fn one_of_few<T>(f: impl FnOnce() -> T) -> T {
    {
        let mut n = DECODING.lock().unwrap_or_else(|e| e.into_inner());
        while *n >= AT_ONCE {
            n = DECODED.wait(n).unwrap_or_else(|e| e.into_inner());
        }
        *n += 1;
    }
    let out = f();
    *DECODING.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
    DECODED.notify_one();
    out
}

fn decode(bytes: &[u8]) -> anyhow::Result<image::DynamicImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    Ok(reader.decode()?)
}

/// A picture from a message: filling `width`×`height` pixels (already
/// multiplied by the screen's scale; the middle is kept when the shape
/// differs, never stretched), corners rounded by `radius`
pub fn prepare_media(bytes: &[u8], width: u32, height: u32, radius: f32) -> anyhow::Result<SharedPixelBuffer<Rgba8Pixel>> {
    use image::GenericImageView;
    let (width, height) = (width.clamp(1, 2048), height.clamp(1, 2048));
    let small = one_of_few(|| -> anyhow::Result<image::RgbaImage> {
        let img = decode(bytes)?;
        // the part of the picture with the box's shape, read in place
        let (iw, ih) = (img.width().max(1), img.height().max(1));
        let (cw, ch) = if iw as u64 * height as u64 > ih as u64 * width as u64 {
            (((ih as u64 * width as u64) / height as u64).max(1) as u32, ih)
        } else {
            (iw, ((iw as u64 * height as u64) / width as u64).max(1) as u32)
        };
        let part = img.view((iw - cw) / 2, (ih - ch) / 2, cw, ch);
        Ok(image::imageops::resize(&*part, width, height, FilterType::Triangle))
    })?;
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    let (w, h) = (width as f32, height as f32);
    let r = radius.min(w / 2.0).min(h / 2.0);
    for (out, (x, y, px)) in buf.make_mut_slice().iter_mut().zip(small.enumerate_pixels()) {
        let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
        let cx = fx.clamp(r, w - r);
        let cy = fy.clamp(r, h - r);
        let outside = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() - r;
        let [red, green, blue, a] = px.0;
        let a = (a as f32 * (0.5 - outside).clamp(0.0, 1.0)).round() as u8;
        *out = Rgba8Pixel { r: red, g: green, b: blue, a };
    }
    Ok(buf)
}

/// A server emoji: at most `side` pixels each way, its shape kept
pub fn prepare_fit(bytes: &[u8], side: u32) -> anyhow::Result<SharedPixelBuffer<Rgba8Pixel>> {
    let small = one_of_few(|| decode(bytes).map(|i| i.resize(side, side, FilterType::CatmullRom).to_rgba8()))?;
    Ok(SharedPixelBuffer::clone_from_slice(small.as_raw(), small.width(), small.height()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_pictures_fit_like_the_web_app() {
        // big ones fit in 420 × 420, keeping their shape
        assert_eq!(fit_media(1600, 900, 420.0), (420.0, 236.0));
        assert_eq!(fit_media(600, 2400, 420.0), (105.0, 420.0));
        // small ones grow to 160 wide or 120 tall
        assert_eq!(fit_media(40, 40, 420.0), (160.0, 160.0));
        // a narrow window: smaller box
        assert_eq!(fit_media(1600, 900, 240.0), (240.0, 135.0));
        assert_eq!(fit_media(0, 0, 420.0), (160.0, 120.0));
    }

    #[test]
    fn message_pictures_are_cut_not_stretched() {
        // left half red, right half blue: a square box keeps the middle
        let mut png = Vec::new();
        let img = image::RgbaImage::from_fn(200, 100, |x, _| {
            if x < 100 { image::Rgba([255, 0, 0, 255]) } else { image::Rgba([0, 0, 255, 255]) }
        });
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let buf = prepare_media(&png, 40, 40, 0.0).unwrap();
        assert_eq!((buf.width(), buf.height()), (40, 40));
        let px = buf.as_slice();
        assert_eq!((px[20 * 40 + 5].r, px[20 * 40 + 35].b), (255, 255));
        let emoji = prepare_fit(&png, 48).unwrap();
        assert_eq!((emoji.width(), emoji.height()), (48, 24));
    }

    /// The same face as the web and phone apps give this account (the
    /// phone app's test, avatarFallbacks.test.ts, checks the same pair)
    #[test]
    fn default_avatar_matches_the_other_apps() {
        assert_eq!(default_avatar_index("01M7TDQNX1B66KSZFG40TFZG46"), 11);
        assert!(DEFAULT_AVATARS.iter().all(|svg| svg.starts_with("<svg")));
    }

    #[test]
    fn circle_is_round() {
        // corners are outside, the middle is inside, edges are soft
        assert_eq!(coverage(Shape::Circle, 0, 0), 0.0);
        assert_eq!(coverage(Shape::Circle, 32, 32), 1.0);
        assert!(coverage(Shape::Circle, 32, 0) > 0.99);
        assert_eq!(coverage(Shape::Rounded, 0, 0), 0.0);
        assert_eq!(coverage(Shape::Rounded, 32, 0), 1.0);
        assert_eq!(coverage(Shape::Rounded, 2, 32), 1.0);
    }

    #[test]
    fn prepares_a_png() {
        let mut png = Vec::new();
        let img = image::RgbaImage::from_pixel(100, 80, image::Rgba([200, 10, 90, 255]));
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let buf = prepare(&png, Shape::Circle).unwrap();
        assert_eq!((buf.width(), buf.height()), (SIDE, SIDE));
        let px = buf.as_slice();
        assert_eq!(px[0].a, 0); // corner cut away
        assert_eq!(px[(32 * SIDE + 32) as usize].a, 255);
    }

    #[test]
    fn refuses_huge_pictures() {
        let mut png = Vec::new();
        let img = image::RgbaImage::from_pixel(MAX_SIDE + 1, 1, image::Rgba([0, 0, 0, 255]));
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        assert!(prepare(&png, Shape::Circle).is_err());
        assert!(prepare(b"not a picture", Shape::Circle).is_err());
    }
}
