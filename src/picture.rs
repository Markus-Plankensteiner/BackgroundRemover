//! Pictures in memory: loading, saving, cropping and scaling.

use anyhow::{Context, Result, anyhow, bail};
use fast_image_resize as fr;
use std::path::Path;

/// 8 bit RGBA, colours not multiplied with the opacity.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Picture {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

/// One number per pixel, 0 to 1.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Plane {
    pub w: u32,
    pub h: u32,
    pub v: Vec<f32>,
}

/// Part of a picture. The right and bottom edges lie outside.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Area {
    pub fn all(w: u32, h: u32) -> Area {
        Area { x: 0, y: 0, w, h }
    }

    /// Grows by a number of pixels in every direction, but not beyond the picture.
    pub fn grow(self, by: u32, w: u32, h: u32) -> Area {
        let (x, y) = (self.x.saturating_sub(by), self.y.saturating_sub(by));
        Area { x, y, w: (self.x + self.w + by).min(w) - x, h: (self.y + self.h + by).min(h) - y }
    }
}

/// Larger pictures would need several gigabytes of memory while being worked on.
const MAX_SIDE: u32 = 16_384;
const MAX_PIXELS: u64 = 120_000_000;

impl Picture {
    pub fn new(w: u32, h: u32) -> Picture {
        Picture { w, h, px: vec![0; w as usize * h as usize * 4] }
    }

    /// Reads any common picture file. Formats we cannot read ourselves, such as AVIF and HEIC, go through Windows.
    pub fn decode(data: &[u8]) -> Result<Picture> {
        let own = Self::decode_own(data);
        let p = match own {
            Ok(p) => p,
            Err(e) => crate::winutil::decode_with_windows(data).map_err(|_| e)?,
        };
        if p.w == 0 || p.h == 0 {
            bail!("the picture is empty");
        }
        Ok(p)
    }

    fn decode_own(data: &[u8]) -> Result<Picture> {
        use image::{DynamicImage, ImageDecoder, ImageReader};
        let mut r = ImageReader::new(std::io::Cursor::new(data)).with_guessed_format()?;
        r.limits(image::Limits::no_limits());
        let mut d = r.into_decoder().context("this is not a picture the app can read")?;
        let (w, h) = d.dimensions();
        check_size(w, h)?;
        let turn = d.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut i = DynamicImage::from_decoder(d).context("the picture is damaged")?;
        i.apply_orientation(turn);
        let i = i.into_rgba8();
        Ok(Picture { w: i.width(), h: i.height(), px: i.into_raw() })
    }

    pub fn load(p: &Path) -> Result<Picture> {
        let data = std::fs::read(p).with_context(|| format!("could not open {}", p.display()))?;
        Self::decode(&data)
    }

    pub fn png(&self) -> Result<Vec<u8>> {
        use image::codecs::png::*;
        use image::{ExtendedColorType, ImageEncoder};
        let mut out = Vec::new();
        PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive).write_image(&self.px, self.w, self.h, ExtendedColorType::Rgba8)?;
        Ok(out)
    }

    /// Writes next to the target and swaps, so nobody ever sees half a file.
    pub fn save(&self, p: &Path) -> Result<()> {
        let tmp = p.with_extension("part");
        std::fs::write(&tmp, self.png()?).with_context(|| format!("could not write to {}", p.parent().unwrap_or(p).display()))?;
        std::fs::rename(&tmp, p).with_context(|| format!("could not write {}", p.display()))
    }

    pub fn crop(&self, a: Area) -> Picture {
        if a == Area::all(self.w, self.h) {
            return self.clone();
        }
        let mut px = Vec::with_capacity(a.w as usize * a.h as usize * 4);
        for y in a.y..a.y + a.h {
            let i = (y as usize * self.w as usize + a.x as usize) * 4;
            px.extend_from_slice(&self.px[i..i + a.w as usize * 4]);
        }
        Picture { w: a.w, h: a.h, px }
    }

    pub fn scale(&self, w: u32, h: u32) -> Picture {
        let (w, h) = (w.max(1), h.max(1));
        if (w, h) == (self.w, self.h) {
            return self.clone();
        }
        let src = fr::images::ImageRef::new(self.w, self.h, &self.px, fr::PixelType::U8x4).expect("picture size");
        let mut dst = fr::images::Image::new(w, h, fr::PixelType::U8x4);
        fr::Resizer::new().resize(&src, &mut dst, &options()).expect("scaling");
        Picture { w, h, px: dst.into_vec() }
    }

    /// Fits into a square without ever becoming larger.
    pub fn fit(&self, side: u32) -> Picture {
        let k = side as f32 / self.w.max(self.h) as f32;
        if k >= 1.0 { self.clone() } else { self.scale((self.w as f32 * k).round() as u32, (self.h as f32 * k).round() as u32) }
    }

    /// The smallest area that contains everything visible.
    pub fn visible(&self) -> Option<Area> {
        let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
        for (y, row) in self.px.chunks_exact(self.w as usize * 4).enumerate() {
            let Some(a) = row.chunks_exact(4).position(|p| p[3] > 7) else { continue };
            let b = row.chunks_exact(4).rposition(|p| p[3] > 7).unwrap_or(a);
            x0 = x0.min(a as u32);
            x1 = x1.max(b as u32 + 1);
            y0 = y0.min(y as u32);
            y1 = y as u32 + 1;
        }
        (x1 > x0).then(|| Area { x: x0, y: y0, w: x1 - x0, h: y1 - y0 })
    }

    pub fn has_transparency(&self) -> bool {
        self.px.chunks_exact(4).any(|p| p[3] < 250)
    }

    /// The picture on a plain colour.
    pub fn on(&self, c: [u8; 3]) -> Picture {
        let mut o = self.clone();
        for p in o.px.chunks_exact_mut(4) {
            let a = p[3] as u32;
            for i in 0..3 {
                p[i] = ((p[i] as u32 * a + c[i] as u32 * (255 - a) + 127) / 255) as u8;
            }
            p[3] = 255;
        }
        o
    }

    /// Puts another picture of the same size on top.
    pub fn over(&mut self, top: &Picture, at: (u32, u32)) {
        for y in 0..top.h.min(self.h.saturating_sub(at.1)) {
            for x in 0..top.w.min(self.w.saturating_sub(at.0)) {
                let (i, j) = ((y * top.w + x) as usize * 4, ((y + at.1) as usize * self.w as usize + (x + at.0) as usize) * 4);
                let (ta, ba) = (top.px[i + 3] as f32 / 255.0, self.px[j + 3] as f32 / 255.0);
                let a = ta + ba * (1.0 - ta);
                if a <= 0.0 {
                    continue;
                }
                for c in 0..3 {
                    let v = (top.px[i + c] as f32 * ta + self.px[j + c] as f32 * ba * (1.0 - ta)) / a;
                    self.px[j + c] = v.round() as u8;
                }
                self.px[j + 3] = (a * 255.0).round() as u8;
            }
        }
    }
}

pub fn check_size(w: u32, h: u32) -> Result<()> {
    if w > MAX_SIDE || h > MAX_SIDE || w as u64 * h as u64 > MAX_PIXELS {
        return Err(anyhow!("the picture is too large ({w} x {h} pixels)"));
    }
    Ok(())
}

fn options() -> fr::ResizeOptions {
    // The colours of transparent pixels must not bleed in, which the crate takes care of itself.
    fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Bilinear))
}

impl Plane {
    pub fn new(w: u32, h: u32) -> Plane {
        Plane { w, h, v: vec![0.0; w as usize * h as usize] }
    }

    pub fn from_values(w: u32, h: u32, v: Vec<f32>) -> Plane {
        assert_eq!(v.len(), w as usize * h as usize);
        Plane { w, h, v }
    }

    pub fn crop(&self, a: Area) -> Plane {
        let mut v = Vec::with_capacity(a.w as usize * a.h as usize);
        for y in a.y..a.y + a.h {
            let i = y as usize * self.w as usize + a.x as usize;
            v.extend_from_slice(&self.v[i..i + a.w as usize]);
        }
        Plane { w: a.w, h: a.h, v }
    }

    /// Scales a part of the plane. The part is given in fractions of its size, so it need not lie on whole pixels.
    pub fn scale_part(&self, part: [f64; 4], w: u32, h: u32) -> Plane {
        let bytes: Vec<u8> = self.v.iter().flat_map(|f| f.to_ne_bytes()).collect();
        let src = fr::images::Image::from_vec_u8(self.w, self.h, bytes, fr::PixelType::F32).expect("plane size");
        let (w, h) = (w.max(1), h.max(1));
        let (sw, sh) = (self.w as f64, self.h as f64);
        let (x, y) = ((part[0] * sw).clamp(0.0, sw - 0.01), (part[1] * sh).clamp(0.0, sh - 0.01));
        let (pw, ph) = ((part[2] * sw).clamp(0.01, sw - x), (part[3] * sh).clamp(0.01, sh - y));
        // One direction after the other. When fast_image_resize 5.5 does both at once, it takes the first row it needs
        // for the topmost one. At some positions that is wrong by one, and the rows get mixed up without any error.
        let pass = |src: &fr::images::Image, w: u32, h: u32, part: [f64; 4]| {
            let mut dst = fr::images::Image::new(w, h, fr::PixelType::F32);
            let o = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::CatmullRom)).crop(part[0], part[1], part[2], part[3]);
            fr::Resizer::new().resize(src, &mut dst, &o).expect("scaling");
            dst
        };
        let wide = pass(&src, w, self.h, [x, 0.0, pw, sh]);
        let dst = pass(&wide, w, h, [0.0, y, w as f64, ph]);
        let v = dst.buffer().chunks_exact(4).map(|b| f32::from_ne_bytes([b[0], b[1], b[2], b[3]])).collect();
        Plane { w, h, v }
    }

    pub fn scale(&self, w: u32, h: u32) -> Plane {
        if (w, h) == (self.w, self.h) { self.clone() } else { self.scale_part([0.0, 0.0, 1.0, 1.0], w, h) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Picture {
        let mut p = Picture::new(5, 4);
        for (i, c) in p.px.chunks_exact_mut(4).enumerate() {
            c.copy_from_slice(&[i as u8 * 10, 200, 255 - i as u8, 255]);
        }
        p
    }

    /// The library gets rows wrong at some positions if it scales both ways at once.
    #[test]
    fn parts_are_scaled_right_at_every_position() {
        let n = 288usize;
        let slope = Plane::from_values(n as u32, n as u32, (0..n * n).map(|i| (i / n) as f32 + (i % n) as f32 * 0.5).collect());
        let mut wrong = vec![];
        for side in [480usize, 1080, 1440] {
            for at in (0..side - 100).step_by(if side == 480 { 1 } else { 3 }) {
                let (k, f) = (n as f64 / side as f64, at as f64 / side as f64);
                let o = slope.scale_part([f, f, 40.0 / side as f64, 40.0 / side as f64], 40, 40);
                let off = (0..1600).map(|i| {
                    let (x, y) = ((at + i % 40) as f64 + 0.5, (at + i / 40) as f64 + 0.5);
                    // At the borders of the plane there is nothing to interpolate with.
                    if y * k < 2.0 || x * k < 2.0 { 0.0 } else { (o.v[i] as f64 - (y * k - 0.5) - (x * k - 0.5) * 0.5).abs() }
                });
                let off = off.fold(0.0, f64::max);
                if off > 0.01 {
                    wrong.push((side, at, off.round()));
                }
            }
        }
        assert!(wrong.is_empty(), "{} positions, for example {:?}", wrong.len(), &wrong[..wrong.len().min(6)]);
    }

    #[test]
    fn png_keeps_every_pixel() {
        let mut p = sample();
        p.px[3] = 0;
        p.px[7] = 128;
        assert_eq!(Picture::decode(&p.png().unwrap()).unwrap(), p);
    }

    #[test]
    fn crop_and_visible_area_match() {
        let mut p = Picture::new(6, 5);
        p.px[(2 * 6 + 1) * 4 + 3] = 255;
        p.px[(3 * 6 + 4) * 4 + 3] = 200;
        let a = p.visible().unwrap();
        assert_eq!(a, Area { x: 1, y: 2, w: 4, h: 2 });
        let c = p.crop(a);
        assert_eq!((c.w, c.h, c.px[3], c.px[(4 + 3) * 4 + 3]), (4, 2, 255, 200));
        assert_eq!(Picture::new(3, 3).visible(), None);
    }

    #[test]
    fn areas_stay_inside_the_picture() {
        assert_eq!(Area { x: 2, y: 0, w: 5, h: 5 }.grow(3, 9, 9), Area { x: 0, y: 0, w: 9, h: 8 });
    }

    #[test]
    fn scaling_a_part_keeps_its_position() {
        // The right half on its own has to look exactly like the right half of the whole.
        let p = Plane::from_values(8, 2, (0..16).map(|i| if i % 8 < 4 { 0.0 } else { 1.0 }).collect());
        let (part, whole) = (p.scale_part([0.5, 0.0, 0.5, 1.0], 16, 4), p.scale(32, 4));
        for i in 0..64 {
            assert!((part.v[i] - whole.v[i / 16 * 32 + 16 + i % 16]).abs() < 1e-4, "pixel {i}");
        }
        let all = p.scale(80, 20);
        assert!(all.v[5].abs() < 1e-4 && (all.v[75] - 1.0).abs() < 1e-4);
    }

    #[test]
    fn rejects_what_is_no_picture() {
        assert!(Picture::decode(b"<html>not a picture</html>").is_err());
        assert!(check_size(20_000, 10).is_err() && check_size(16_000, 16_000).is_err() && check_size(7680, 4320).is_ok());
    }
}
