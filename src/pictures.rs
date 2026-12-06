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
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let img = reader.decode()?;
    let (w, h) = (img.width(), img.height());
    let side = w.min(h);
    let square = img.crop_imm((w - side) / 2, (h - side) / 2, side, side);
    let small = square.resize_exact(SIDE, SIDE, FilterType::CatmullRom).to_rgba8();

    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(SIDE, SIDE);
    for (out, (x, y, px)) in buf.make_mut_slice().iter_mut().zip(small.enumerate_pixels()) {
        let [r, g, b, a] = px.0;
        let a = (a as f32 * coverage(shape, x, y)).round() as u8;
        *out = Rgba8Pixel { r, g, b, a };
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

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
