//! Reading and writing still and moving pictures (GIF, animated PNG and WebP), for emojis,
//! stickers and backgrounds. Built on the open-source `image` library.

use image::{AnimationDecoder, RgbaImage};
use std::io::Cursor;

#[derive(Clone)]
pub struct Frame {
    pub img: RgbaImage,
    /// How long it's shown, in milliseconds.
    pub ms: u32,
}

/// Decoded pictures may take this much memory at most (the rest of a very long GIF is left out).
const MAX_MEMORY: usize = 96 * 1024 * 1024;
const MAX_SIDE: u32 = 10_000;

/// All frames of a picture (one for a still), none larger than `side` pixels, at most `count`.
pub fn load(bytes: &[u8], side: u32, count: usize) -> Result<Vec<Frame>, String> {
    let e = |e: image::ImageError| format!("This picture can't be read: {e}");
    let mut out: Vec<Frame> = Vec::new();
    let mut take = |frames: image::Frames| -> Result<(), String> {
        let mut used = 0;
        for f in frames.take(count) {
            // A GIF that breaks off still shows what came before.
            let f = match f {
                Ok(f) => f,
                Err(_) if !out.is_empty() => break,
                Err(x) => return Err(e(x)),
            };
            let (n, d) = f.delay().numer_denom_ms();
            let ms = if d == 0 { 100 } else { n / d };
            // Like browsers: "no delay" means the usual tenth of a second.
            let ms = if ms < 20 { 100 } else { ms };
            let img = shrink(f.into_buffer(), side);
            used += img.as_raw().len();
            out.push(Frame { img, ms });
            if used > MAX_MEMORY {
                break;
            }
        }
        Ok(())
    };
    if bytes.starts_with(b"GIF8") {
        let d = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).map_err(e)?;
        check_size(&d)?;
        take(d.into_frames())?;
    } else if bytes.starts_with(b"\x89PNG") {
        let d = image::codecs::png::PngDecoder::new(Cursor::new(bytes)).map_err(e)?;
        check_size(&d)?;
        if d.is_apng().unwrap_or(false) {
            take(d.apng().map_err(e)?.into_frames())?;
        }
    } else if bytes.starts_with(b"RIFF") {
        let d = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).map_err(e)?;
        check_size(&d)?;
        if d.has_animation() {
            take(d.into_frames())?;
        }
    }
    if out.is_empty() {
        let mut r = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|e| e.to_string())?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_SIDE);
        limits.max_image_height = Some(MAX_SIDE);
        r.limits(limits);
        out.push(Frame { img: shrink(r.decode().map_err(e)?.to_rgba8(), side), ms: 0 });
    }
    Ok(out)
}

fn check_size(d: &impl image::ImageDecoder) -> Result<(), String> {
    let (w, h) = d.dimensions();
    if w > MAX_SIDE || h > MAX_SIDE || w as u64 * h as u64 > 50_000_000 {
        return Err("This picture is too large.".into());
    }
    Ok(())
}

fn shrink(img: RgbaImage, side: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w <= side && h <= side {
        return img;
    }
    let k = side as f32 / w.max(h) as f32;
    resize(&img, ((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1))
}

/// Resize without dark fringes around see-through parts (colours are weighted by their opacity).
pub fn resize(img: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    if img.dimensions() == (w, h) {
        return img.clone();
    }
    let see_through = img.pixels().any(|p| p[3] < 255);
    if !see_through {
        return image::imageops::resize(img, w, h, image::imageops::FilterType::CatmullRom);
    }
    let mut pre = img.clone();
    for p in pre.pixels_mut() {
        for c in 0..3 {
            p[c] = (p[c] as u32 * p[3] as u32 / 255) as u8;
        }
    }
    let mut out = image::imageops::resize(&pre, w, h, image::imageops::FilterType::Triangle);
    for p in out.pixels_mut() {
        if p[3] > 0 {
            for c in 0..3 {
                p[c] = (p[c] as u32 * 255 / p[3] as u32).min(255) as u8;
            }
        }
    }
    out
}

/// Write frames as a file: PNG for one, GIF for several.
pub fn save(frames: &[Frame]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    match frames {
        [] => return Err("There's no picture.".into()),
        [f] => f.img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).map_err(|e| e.to_string())?,
        _ => {
            let mut enc = image::codecs::gif::GifEncoder::new_with_speed(&mut out, 10);
            enc.set_repeat(image::codecs::gif::Repeat::Infinite).map_err(|e| e.to_string())?;
            for f in frames {
                let mut img = f.img.clone();
                // GIFs know only "there" and "not there".
                for p in img.pixels_mut() {
                    if p[3] < 128 {
                        *p = image::Rgba([0, 0, 0, 0]);
                    } else {
                        p[3] = 255;
                    }
                }
                let delay = image::Delay::from_numer_denom_ms(f.ms.max(20), 1);
                enc.encode_frame(image::Frame::from_parts(img, 0, 0, delay)).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(out)
}

/// Make a background from any picture file: sharp for stills, smaller for moving ones, and
/// always small enough to pass around.
pub fn background(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let frames = load(bytes, 1920, 1)?;
    let moving = load(bytes, 16, 2)?.len() > 1;
    if !moving {
        let rgb = image::DynamicImage::ImageRgba8(frames[0].img.clone());
        let see_through = frames[0].img.pixels().any(|p| p[3] < 250);
        for (side, quality) in [(1920, 88), (1920, 75), (1280, 75), (960, 70)] {
            let img = image::DynamicImage::ImageRgba8(shrink(rgb.to_rgba8(), side));
            let mut out = Vec::new();
            if see_through {
                img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).map_err(|e| e.to_string())?;
            } else {
                let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
                img.to_rgb8().write_with_encoder(enc).map_err(|e| e.to_string())?;
            }
            if out.len() <= crate::pictures::MAX_BYTES / 2 {
                return Ok(out);
            }
        }
        return Err("This picture is too detailed to use as a background.".into());
    }
    smallest(bytes, &[480, 360, 270, 200], 90)
}

/// The largest of these sizes whose file is small enough.
fn smallest(bytes: &[u8], sides: &[u32], count: usize) -> Result<Vec<u8>, String> {
    let frames = load(bytes, sides[0], count)?;
    for s in sides {
        let small: Vec<Frame> = frames.iter().map(|f| Frame { img: shrink(f.img.clone(), *s), ms: f.ms }).collect();
        let out = save(&small)?;
        if out.len() <= crate::pictures::MAX_BYTES {
            return Ok(out);
        }
    }
    Err("This GIF is too long to use. Try a shorter one.".into())
}

/// Make a small square server picture.
pub fn icon(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut frames = load(bytes, 256, 60)?;
    for f in &mut frames {
        let (w, h) = f.img.dimensions();
        let s = w.min(h);
        let sq = image::imageops::crop_imm(&f.img, (w - s) / 2, (h - s) / 2, s, s).to_image();
        f.img = resize(&sq, 96, 96);
    }
    save(&frames)
}

/// Make the plain colour around a picture see-through, starting from its edges (so the same
/// colour inside the picture stays). `tolerance` 0..100.
pub fn cut_out(img: &mut RgbaImage, tolerance: u32) {
    let (w, h) = img.dimensions();
    if w < 2 || h < 2 {
        return;
    }
    let edge = img.get_pixel(0, 0).0;
    let limit = (tolerance as i32 * 4).pow(2);
    let like = |p: &image::Rgba<u8>| p[3] < 8 || (0..3).map(|c| (p[c] as i32 - edge[c] as i32).pow(2)).sum::<i32>() <= limit;
    let mut todo: Vec<(u32, u32)> = (0..w).flat_map(|x| [(x, 0), (x, h - 1)]).chain((0..h).flat_map(|y| [(0, y), (w - 1, y)])).collect();
    let mut seen = vec![false; (w * h) as usize];
    while let Some((x, y)) = todo.pop() {
        let i = (y * w + x) as usize;
        if seen[i] || !like(img.get_pixel(x, y)) {
            continue;
        }
        seen[i] = true;
        img.get_pixel_mut(x, y)[3] = 0;
        if x > 0 {
            todo.push((x - 1, y));
        }
        if y > 0 {
            todo.push((x, y - 1));
        }
        if x + 1 < w {
            todo.push((x + 1, y));
        }
        if y + 1 < h {
            todo.push((x, y + 1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn moving(n: u32, w: u32, h: u32) -> Vec<Frame> {
        (0..n).map(|i| Frame { img: RgbaImage::from_fn(w, h, |x, _| if x / 8 == i { Rgba([220, 30, 30, 255]) } else { Rgba([0, 0, 0, 0]) }), ms: 50 }).collect()
    }

    #[test]
    fn gifs_keep_their_frames_speed_and_see_through_parts() {
        let bytes = save(&moving(5, 64, 48)).unwrap();
        assert!(bytes.starts_with(b"GIF8"));
        let back = load(&bytes, 512, 100).unwrap();
        assert_eq!((back.len(), back[0].ms, back[0].img.dimensions()), (5, 50, (64, 48)));
        assert_eq!((back[2].img.get_pixel(20, 5)[3], back[2].img.get_pixel(60, 5)[3]), (255, 0));
        assert!(back[2].img.get_pixel(20, 5)[0] > 180);
        assert_eq!(load(&bytes, 32, 3).unwrap().len(), 3);
        assert_eq!(load(&bytes, 32, 3).unwrap()[0].img.dimensions(), (32, 24));
    }

    #[test]
    fn plain_backgrounds_are_cut_out_from_the_edges() {
        // White, with a red ring that has white inside.
        let mut img = RgbaImage::from_fn(40, 40, |x, y| {
            let d = ((x as f32 - 20.0).powi(2) + (y as f32 - 20.0).powi(2)).sqrt();
            if (8.0..14.0).contains(&d) { Rgba([200, 0, 0, 255]) } else { Rgba([250, 250, 250, 255]) }
        });
        cut_out(&mut img, 10);
        assert_eq!((img.get_pixel(1, 1)[3], img.get_pixel(20, 20)[3], img.get_pixel(20, 9)[3]), (0, 255, 255));
    }

    #[test]
    fn rubbish_and_bombs_are_refused() {
        assert!(load(b"GIF89a not really", 100, 10).is_err());
        assert!(load(b"hello", 100, 10).is_err());
        // A tiny GIF file that claims to be 60000 x 60000.
        let mut g = save(&moving(2, 16, 16)).unwrap();
        g[6..10].copy_from_slice(&[0x60, 0xea, 0x60, 0xea]);
        assert!(load(&g, 100, 10).is_err());
    }

    #[test]
    fn backgrounds_fit_the_limit() {
        // Noise is the hardest thing to make small.
        let mut n = 1u32;
        let img = RgbaImage::from_fn(2600, 1500, |_, _| {
            n = n.wrapping_mul(1664525).wrapping_add(1013904223);
            Rgba([(n >> 24) as u8, (n >> 16) as u8, (n >> 8) as u8, 255])
        });
        let b = background(&save(&[Frame { img, ms: 0 }]).unwrap()).unwrap();
        assert!(b.len() <= crate::pictures::MAX_BYTES && b.starts_with(&[0xff, 0xd8]));
        let g = background(&save(&moving(6, 64, 64)).unwrap()).unwrap();
        assert!(g.starts_with(b"GIF8"));
    }
}
