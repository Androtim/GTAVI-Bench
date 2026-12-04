// SPDX-License-Identifier: GPL-3.0-or-later
//! A small software canvas for the result image and the stills mosaic: anti-aliased rounded
//! rectangles and circles, linear gradients, text, images scaled to cover and blurred, and PNG
//! encoding. Pure Rust, offline.
//!
//! Fonts, bundled in the exe (`assets/fonts/`, SIL Open Font License 1.1, `LICENSE-Inter.txt`):
//! Inter Display Black for the huge playable %, Inter Display Bold for the headline and tile
//! values, Inter SemiBold/Medium for eyebrows and labels, Inter Regular for text. DejaVu Sans
//! (Bitstream Vera licence, `LICENSE-DejaVu.txt`) stands in only if one of them fails to load;
//! [`Fonts::used`] says which were used.

use ab_glyph::{Font, FontArc, PxScale, ScaleFont};

pub static DEJAVU_REGULAR: &[u8] = include_bytes!("../assets/fonts/DejaVuSans.ttf");
pub static DEJAVU_BOLD: &[u8] = include_bytes!("../assets/fonts/DejaVuSans-Bold.ttf");
pub static INTER_DISPLAY_BLACK: &[u8] = include_bytes!("../assets/fonts/InterDisplay-Black.ttf");
pub static INTER_DISPLAY_BOLD: &[u8] = include_bytes!("../assets/fonts/InterDisplay-Bold.ttf");
pub static INTER_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/Inter-SemiBold.ttf");
pub static INTER_MEDIUM: &[u8] = include_bytes!("../assets/fonts/Inter-Medium.ttf");
pub static INTER_REGULAR: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.ttf");

/// The faces the images use.
pub struct Fonts {
    /// the huge number (Inter Display Black)
    pub black: FontArc,
    /// headline and tile values (Inter Display Bold)
    pub display: FontArc,
    /// labels (Inter SemiBold)
    pub bold: FontArc,
    /// eyebrows (Inter Medium)
    pub medium: FontArc,
    /// text (Inter Regular)
    pub regular: FontArc,
    /// which font each role got, e.g. "numbers: Inter Display Black (bundled)"
    pub used: Vec<String>,
}

impl Fonts {
    pub fn load() -> Fonts {
        let mut used = vec![];
        let mut get = |role: &str, name: &str, bytes: &'static [u8], fb: &'static [u8], fb_name: &str| match FontArc::try_from_slice(bytes) {
            Ok(f) if f.glyph_id('8').0 != 0 => {
                used.push(format!("{role}: {name}"));
                f
            }
            _ => {
                used.push(format!("{role}: {fb_name} ({name} did not load)"));
                FontArc::try_from_slice(fb).expect("bundled DejaVu font")
            }
        };
        let black = get("huge number", "Inter Display Black", INTER_DISPLAY_BLACK, DEJAVU_BOLD, "DejaVu Sans Bold");
        let display = get("numbers", "Inter Display Bold", INTER_DISPLAY_BOLD, DEJAVU_BOLD, "DejaVu Sans Bold");
        let bold = get("labels", "Inter SemiBold", INTER_SEMIBOLD, DEJAVU_BOLD, "DejaVu Sans Bold");
        let medium = get("eyebrows", "Inter Medium", INTER_MEDIUM, DEJAVU_REGULAR, "DejaVu Sans");
        let regular = get("text", "Inter Regular", INTER_REGULAR, DEJAVU_REGULAR, "DejaVu Sans");
        Fonts { black, display, bold, medium, regular, used }
    }
}

/// An sRGB colour with alpha, components 0..1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba(pub f32, pub f32, pub f32, pub f32);

impl Rgba {
    pub fn hex(h: u32) -> Rgba {
        Rgba(((h >> 16) & 255) as f32 / 255.0, ((h >> 8) & 255) as f32 / 255.0, (h & 255) as f32 / 255.0, 1.0)
    }
    pub fn a(self, a: f32) -> Rgba {
        Rgba(self.0, self.1, self.2, a)
    }
    fn lerp(self, o: Rgba, t: f32) -> Rgba {
        let t = t.clamp(0.0, 1.0);
        Rgba(self.0 + (o.0 - self.0) * t, self.1 + (o.1 - self.1) * t, self.2 + (o.2 - self.2) * t, self.3 + (o.3 - self.3) * t)
    }
}

/// What fills a shape: one colour, a linear gradient from (x0, y0) to (x1, y1), or a radial
/// gradient from c0 at (cx, cy) to c1 at radius r.
#[derive(Clone, Copy, Debug)]
pub enum Paint {
    Solid(Rgba),
    Linear { x0: f32, y0: f32, x1: f32, y1: f32, c0: Rgba, c1: Rgba },
    Radial { cx: f32, cy: f32, r: f32, c0: Rgba, c1: Rgba },
}

impl Paint {
    fn at(&self, x: f32, y: f32) -> Rgba {
        match *self {
            Paint::Solid(c) => c,
            Paint::Linear { x0, y0, x1, y1, c0, c1 } => {
                let (dx, dy) = (x1 - x0, y1 - y0);
                let l2 = dx * dx + dy * dy;
                let t = if l2 > 0.0 { ((x - x0) * dx + (y - y0) * dy) / l2 } else { 0.0 };
                c0.lerp(c1, t)
            }
            Paint::Radial { cx, cy, r, c0, c1 } => {
                let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
                c0.lerp(c1, d / r.max(1e-3))
            }
        }
    }
}

/// An opaque RGB image (8 bits a channel, top-down rows).
#[derive(Clone, Debug, PartialEq)]
pub struct Rgb {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

pub struct Canvas {
    pub w: u32,
    pub h: u32,
    px: Vec<[f32; 3]>,
    /// every coordinate given to the drawing calls is multiplied by this (2.0: 2x density)
    pub scale: f32,
}

impl Canvas {
    /// A canvas of `w` x `h` logical units at `scale` pixels a unit, filled with `bg`.
    pub fn new(w: u32, h: u32, scale: f32, bg: Rgba) -> Canvas {
        let (pw, ph) = ((w as f32 * scale).round() as u32, (h as f32 * scale).round() as u32);
        Canvas { w: pw, h: ph, px: vec![[bg.0, bg.1, bg.2]; (pw * ph) as usize], scale }
    }

    #[inline]
    fn blend(&mut self, x: i64, y: i64, c: Rgba, cov: f32) {
        if x < 0 || y < 0 || x >= self.w as i64 || y >= self.h as i64 {
            return;
        }
        let a = (c.3 * cov).clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let p = &mut self.px[(y as u32 * self.w + x as u32) as usize];
        p[0] += (c.0 - p[0]) * a;
        p[1] += (c.1 - p[1]) * a;
        p[2] += (c.2 - p[2]) * a;
    }

    /// Fill a shape given by its signed distance (pixels; negative inside) over its bounds.
    fn fill_sdf(&mut self, bx: (f32, f32, f32, f32), paint: &Paint, sd: impl Fn(f32, f32) -> f32) {
        let s = self.scale;
        let (x0, y0) = (((bx.0 * s).floor() as i64 - 1).max(0), ((bx.1 * s).floor() as i64 - 1).max(0));
        let (x1, y1) = (((bx.2 * s).ceil() as i64 + 1).min(self.w as i64), ((bx.3 * s).ceil() as i64 + 1).min(self.h as i64));
        for y in y0..y1 {
            for x in x0..x1 {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let cov = (0.5 - sd(fx, fy)).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let c = paint.at(fx / s, fy / s);
                    self.blend(x, y, c, cov);
                }
            }
        }
    }

    /// Rounded-rectangle signed distance (pixels).
    fn rr_sd(&self, x: f32, y: f32, w: f32, h: f32, r: f32) -> impl Fn(f32, f32) -> f32 {
        let s = self.scale;
        let (cx, cy, hw, hh, r) = ((x + w / 2.0) * s, (y + h / 2.0) * s, w / 2.0 * s, h / 2.0 * s, (r * s).min(w.min(h) / 2.0 * s));
        move |px: f32, py: f32| {
            let qx = (px - cx).abs() - (hw - r);
            let qy = (py - cy).abs() - (hh - r);
            let ox = qx.max(0.0);
            let oy = qy.max(0.0);
            (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
        }
    }

    pub fn rounded_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, paint: Paint) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let sd = self.rr_sd(x, y, w, h, r);
        self.fill_sdf((x, y, x + w, y + h), &paint, sd);
    }

    /// A rounded rectangle's outline, `t` units thick, inside its bounds.
    pub fn rounded_border(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, t: f32, c: Rgba) {
        self.rounded_border_paint(x, y, w, h, r, t, Paint::Solid(c));
    }

    /// A rounded rectangle's border `t` units thick, filled with `paint` (e.g. a gradient).
    pub fn rounded_border_paint(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, t: f32, paint: Paint) {
        let sd = self.rr_sd(x, y, w, h, r);
        let tp = t * self.scale;
        self.fill_sdf((x, y, x + w, y + h), &paint, move |px, py| {
            let d = sd(px, py);
            // inside the band [-tp, 0]
            (d).max(-d - tp)
        });
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, paint: Paint) {
        let s = self.scale;
        let (pcx, pcy, pr) = (cx * s, cy * s, r * s);
        self.fill_sdf((cx - r, cy - r, cx + r, cy + r), &paint, move |px, py| ((px - pcx).powi(2) + (py - pcy).powi(2)).sqrt() - pr);
    }

    /// A line `w` units wide with round ends.
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, w: f32, c: Rgba) {
        let s = self.scale;
        let (ax, ay, bx, by, r) = (x0 * s, y0 * s, x1 * s, y1 * s, w * s / 2.0);
        let bounds = (x0.min(x1) - w, y0.min(y1) - w, x0.max(x1) + w, y0.max(y1) + w);
        self.fill_sdf(bounds, &Paint::Solid(c), move |px, py| {
            let (pax, pay, bax, bay) = (px - ax, py - ay, bx - ax, by - ay);
            let l2 = bax * bax + bay * bay;
            let h = if l2 > 0.0 { ((pax * bax + pay * bay) / l2).clamp(0.0, 1.0) } else { 0.0 };
            ((pax - bax * h).powi(2) + (pay - bay * h).powi(2)).sqrt() - r
        });
    }

    /// A cubic Bezier curve as short lines.
    pub fn curve(&mut self, p: [(f32, f32); 4], w: f32, c: Rgba) {
        let at = |t: f32| {
            let u = 1.0 - t;
            let k = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            (k.iter().zip(p.iter()).map(|(k, q)| k * q.0).sum::<f32>(), k.iter().zip(p.iter()).map(|(k, q)| k * q.1).sum::<f32>())
        };
        let n = 24;
        for i in 0..n {
            let (a, b) = (at(i as f32 / n as f32), at((i + 1) as f32 / n as f32));
            self.line(a.0, a.1, b.0, b.1, w, c);
        }
    }

    /// Draw `img` scaled to cover (x, y, w, h) (centre crop), darkened by `dim` (0..1 of black
    /// over it) and blurred by about `blur` units.
    pub fn image_cover(&mut self, img: &Rgb, x: f32, y: f32, w: f32, h: f32, blur: f32, dim: f32) {
        self.cover(img, x, y, w, h, blur, dim, None);
    }

    /// [`Canvas::image_cover`], drawn only inside the rounded rectangle `clip` (x, y, w, h, radius):
    /// the frosted glass behind a card (the same image placement, blurred inside the card only).
    #[allow(clippy::too_many_arguments)]
    pub fn image_cover_clip(&mut self, img: &Rgb, x: f32, y: f32, w: f32, h: f32, blur: f32, dim: f32, clip: (f32, f32, f32, f32, f32)) {
        self.cover(img, x, y, w, h, blur, dim, Some(clip));
    }

    #[allow(clippy::too_many_arguments)]
    fn cover(&mut self, img: &Rgb, x: f32, y: f32, w: f32, h: f32, blur: f32, dim: f32, clip: Option<(f32, f32, f32, f32, f32)>) {
        if img.w == 0 || img.h == 0 {
            return;
        }
        let clip_sd = clip.map(|(cx, cy, cw, ch, cr)| self.rr_sd(cx, cy, cw, ch, cr));
        let s = self.scale;
        let (pw, ph) = ((w * s).round().max(1.0) as u32, (h * s).round().max(1.0) as u32);
        // a small copy (one pixel per `step`), blurred there and sampled back bilinearly
        let step = (blur * s / 2.0).max(1.0);
        let (sw, sh) = (((pw as f32 / step).ceil() as u32).max(1), ((ph as f32 / step).ceil() as u32).max(1));
        let k = (img.w as f32 / pw as f32).min(img.h as f32 / ph as f32);
        let (ox, oy) = ((img.w as f32 - pw as f32 * k) / 2.0, (img.h as f32 - ph as f32 * k) / 2.0);
        let mut small = vec![[0f32; 3]; (sw * sh) as usize];
        for j in 0..sh {
            for i in 0..sw {
                // box-average the source area of this small pixel (a few samples)
                let mut acc = [0f32; 3];
                let n = 3;
                for a in 0..n {
                    for b in 0..n {
                        let fx = ox + ((i as f32 + (a as f32 + 0.5) / n as f32) * step) * k;
                        let fy = oy + ((j as f32 + (b as f32 + 0.5) / n as f32) * step) * k;
                        let (sx, sy) = ((fx as u32).min(img.w - 1), (fy as u32).min(img.h - 1));
                        let o = ((sy * img.w + sx) * 3) as usize;
                        for c in 0..3 {
                            acc[c] += img.px[o + c] as f32 / 255.0;
                        }
                    }
                }
                small[(j * sw + i) as usize] = acc.map(|v| v / (n * n) as f32);
            }
        }
        if blur > 0.0 {
            for _ in 0..3 {
                box_blur(&mut small, sw, sh, 2);
            }
        }
        let (x0, y0) = ((x * s).round() as i64, (y * s).round() as i64);
        for py in 0..ph {
            for px in 0..pw {
                let cov = match &clip_sd {
                    Some(sd) => (0.5 - sd((x0 + px as i64) as f32 + 0.5, (y0 + py as i64) as f32 + 0.5)).clamp(0.0, 1.0),
                    None => 1.0,
                };
                if cov <= 0.0 {
                    continue;
                }
                let fx = ((px as f32 + 0.5) / step - 0.5).clamp(0.0, (sw - 1) as f32);
                let fy = ((py as f32 + 0.5) / step - 0.5).clamp(0.0, (sh - 1) as f32);
                let (ix, iy) = (fx as u32, fy as u32);
                let (ix1, iy1) = ((ix + 1).min(sw - 1), (iy + 1).min(sh - 1));
                let (tx, ty) = (fx - ix as f32, fy - iy as f32);
                let g = |a: u32, b: u32| small[(b * sw + a) as usize];
                let mut c = [0f32; 3];
                for ch in 0..3 {
                    let top = g(ix, iy)[ch] * (1.0 - tx) + g(ix1, iy)[ch] * tx;
                    let bot = g(ix, iy1)[ch] * (1.0 - tx) + g(ix1, iy1)[ch] * tx;
                    c[ch] = (top * (1.0 - ty) + bot * ty) * (1.0 - dim);
                }
                self.blend(x0 + px as i64, y0 + py as i64, Rgba(c[0], c[1], c[2], 1.0), cov);
            }
        }
    }

    /// Draw `img` scaled to fit exactly into (x, y, w, h) (area-averaged, sharp).
    pub fn image_fit(&mut self, img: &Rgb, x: f32, y: f32, w: f32, h: f32) {
        self.image_cover(img, x, y, w, h, 0.0, 0.0);
    }

    /// The width of `text` at `size` units with `spacing` units between letters.
    pub fn measure(&self, font: &FontArc, size: f32, text: &str, spacing: f32) -> f32 {
        let sf = font.as_scaled(PxScale::from(size));
        let mut w = 0.0;
        let mut prev = None;
        for ch in text.chars() {
            let g = sf.glyph_id(ch);
            if let Some(p) = prev {
                w += sf.kern(p, g);
            }
            w += sf.h_advance(g) + spacing;
            prev = Some(g);
        }
        (w - spacing).max(0.0)
    }

    /// Draw `text` with its baseline at (x, y) (units); returns the width drawn.
    pub fn text(&mut self, font: &FontArc, size: f32, x: f32, y: f32, text: &str, paint: Paint, spacing: f32) -> f32 {
        let s = self.scale;
        let sf = font.as_scaled(PxScale::from(size * s));
        let mut pen = x * s;
        let mut prev = None;
        for ch in text.chars() {
            let gid = sf.glyph_id(ch);
            if let Some(p) = prev {
                pen += sf.kern(p, gid);
            }
            let g = gid.with_scale_and_position(PxScale::from(size * s), ab_glyph::point(pen, y * s));
            if let Some(o) = font.outline_glyph(g) {
                let b = o.px_bounds();
                let mut hits = vec![];
                o.draw(|gx, gy, c| hits.push((b.min.x as i64 + gx as i64, b.min.y as i64 + gy as i64, c)));
                for (px, py, c) in hits {
                    let col = paint.at((px as f32 + 0.5) / s, (py as f32 + 0.5) / s);
                    self.blend(px, py, col, c);
                }
            }
            pen += sf.h_advance(gid) + spacing * s;
            prev = Some(gid);
        }
        (pen / s - x - spacing).max(0.0)
    }

    /// `text` shrunk down to `min` size, then cut with an ellipsis, to fit `max_w` units.
    pub fn fit(&self, font: &FontArc, size: f32, min: f32, text: &str, spacing: f32, max_w: f32) -> (f32, String) {
        let mut sz = size;
        while sz > min && self.measure(font, sz, text, spacing) > max_w {
            sz -= 0.5;
        }
        if self.measure(font, sz, text, spacing) <= max_w {
            return (sz, text.to_string());
        }
        let mut t: Vec<char> = text.chars().collect();
        while !t.is_empty() {
            t.pop();
            let s: String = t.iter().collect::<String>().trim_end().to_string() + "\u{2026}";
            if self.measure(font, sz, &s, spacing) <= max_w {
                return (sz, s);
            }
        }
        (sz, String::new())
    }

    /// The pixels as 8-bit RGB.
    pub fn to_rgb(&self) -> Rgb {
        let mut px = Vec::with_capacity((self.w * self.h * 3) as usize);
        for p in &self.px {
            for c in p {
                px.push((c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            }
        }
        Rgb { w: self.w, h: self.h, px }
    }

    pub fn to_png(&self) -> Result<Vec<u8>, String> {
        encode_png(&self.to_rgb())
    }
}

fn box_blur(v: &mut [[f32; 3]], w: u32, h: u32, r: i64) {
    let (w, h) = (w as i64, h as i64);
    let mut tmp = v.to_vec();
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0f32; 3];
            let mut n = 0.0;
            for d in -r..=r {
                let xx = (x + d).clamp(0, w - 1);
                let p = v[(y * w + xx) as usize];
                for c in 0..3 {
                    acc[c] += p[c];
                }
                n += 1.0;
            }
            tmp[(y * w + x) as usize] = acc.map(|a| a / n);
        }
    }
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0f32; 3];
            let mut n = 0.0;
            for d in -r..=r {
                let yy = (y + d).clamp(0, h - 1);
                let p = tmp[(yy * w + x) as usize];
                for c in 0..3 {
                    acc[c] += p[c];
                }
                n += 1.0;
            }
            v[(y * w + x) as usize] = acc.map(|a| a / n);
        }
    }
}

/// The mean luma of an image (0..1), from a sparse grid of samples.
pub fn mean_luma(img: &Rgb) -> f32 {
    if img.w == 0 || img.h == 0 {
        return 0.0;
    }
    let (mut acc, mut n) = (0f64, 0u32);
    for y in (0..img.h).step_by(((img.h / 64).max(1)) as usize) {
        for x in (0..img.w).step_by(((img.w / 64).max(1)) as usize) {
            let o = ((y * img.w + x) * 3) as usize;
            acc += 0.2126 * img.px[o] as f64 + 0.7152 * img.px[o + 1] as f64 + 0.0722 * img.px[o + 2] as f64;
            n += 1;
        }
    }
    (acc / (n.max(1) as f64 * 255.0)) as f32
}

/// How sharp an image is: the mean absolute Laplacian of its luma at about 480 pixels wide
/// (higher is sharper; comparable between stills of the same run).
pub fn sharpness(img: &Rgb) -> f64 {
    if img.w < 3 || img.h < 3 {
        return 0.0;
    }
    let step = (img.w / 480).max(1);
    let (w, h) = (img.w / step, img.h / step);
    if w < 3 || h < 3 {
        return 0.0;
    }
    let luma = |x: u32, y: u32| {
        let o = (((y * step) * img.w + x * step) * 3) as usize;
        0.2126 * img.px[o] as f64 + 0.7152 * img.px[o + 1] as f64 + 0.0722 * img.px[o + 2] as f64
    };
    let mut acc = 0f64;
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            acc += (4.0 * luma(x, y) - luma(x - 1, y) - luma(x + 1, y) - luma(x, y - 1) - luma(x, y + 1)).abs();
        }
    }
    acc / ((w - 2) * (h - 2)) as f64
}

pub fn encode_png(img: &Rgb) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, img.w, img.h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().map_err(|e| e.to_string())?;
        wr.write_image_data(&img.px).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// A PNG decoded to 8-bit RGBA (for the clipboard and the tests).
pub fn decode_png_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; r.output_buffer_size().ok_or("PNG too large")?];
    let info = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let (w, h) = (info.width, info.height);
    let px = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => px.to_vec(),
        png::ColorType::Rgb => px.chunks_exact(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => px.chunks_exact(2).flat_map(|c| [c[0], c[0], c[0], c[1]]).collect(),
        png::ColorType::Grayscale => px.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return Err("indexed PNG not expanded".into()),
    };
    Ok((w, h, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_text_and_png_round_trip() {
        let f = Fonts::load();
        let mut c = Canvas::new(100, 50, 2.0, Rgba::hex(0x000000));
        c.rounded_rect(10.0, 10.0, 40.0, 20.0, 6.0, Paint::Solid(Rgba::hex(0xff0000)));
        let w = c.text(&f.bold, 12.0, 55.0, 30.0, "Hi", Paint::Solid(Rgba::hex(0xffffff)), 0.0);
        assert!(w > 5.0 && w < 30.0, "{w}");
        let rgb = c.to_rgb();
        assert_eq!((rgb.w, rgb.h), (200, 100));
        // inside the rect: red; a corner outside the rounding: black
        let at = |x: u32, y: u32| &rgb.px[((y * rgb.w + x) * 3) as usize..((y * rgb.w + x) * 3 + 3) as usize];
        assert_eq!(at(60, 40), &[255, 0, 0]);
        assert_eq!(at(20, 20), &[0, 0, 0]);
        let png = c.to_png().unwrap();
        let (w, h, px) = decode_png_rgba(&png).unwrap();
        assert_eq!((w, h), (200, 100));
        assert_eq!(&px[((40 * 200 + 60) * 4) as usize..((40 * 200 + 60) * 4 + 4) as usize], &[255, 0, 0, 255]);
        // the text drew something white-ish
        assert!(px.chunks_exact(4).any(|p| p[0] > 200 && p[1] > 200 && p[2] > 200));
    }

    #[test]
    fn clipped_cover_stays_inside_the_clip_and_sharpness_orders() {
        let (w, h) = (40u32, 20u32);
        let mut px = vec![0u8; (w * h * 3) as usize];
        for (i, p) in px.chunks_exact_mut(3).enumerate() {
            let v = if (i as u32 % w) % 2 == 0 { 255 } else { 0 };
            p.copy_from_slice(&[v, v, v]);
        }
        let img = Rgb { w, h, px };
        let mut c = Canvas::new(40, 20, 1.0, Rgba::hex(0x102030));
        c.image_cover_clip(&img, 0.0, 0.0, 40.0, 20.0, 0.0, 0.0, (10.0, 5.0, 20.0, 10.0, 2.0));
        let rgb = c.to_rgb();
        let at = |x: u32, y: u32| rgb.px[((y * rgb.w + x) * 3) as usize];
        assert_eq!(at(2, 2), 0x10); // outside: untouched
        assert!(at(20, 10) == 255 || at(21, 10) == 255); // inside: the image
        let flat = Rgb { w, h, px: vec![128; (w * h * 3) as usize] };
        assert!(sharpness(&img) > sharpness(&flat));
        assert!((mean_luma(&flat) - 128.0 / 255.0).abs() < 0.01);
    }

    #[test]
    fn fit_shrinks_then_ellipsizes() {
        let f = Fonts::load();
        let c = Canvas::new(10, 10, 1.0, Rgba::hex(0));
        let (sz, t) = c.fit(&f.regular, 20.0, 10.0, "a fairly long line of text here that cannot fit at any size", 0.0, 120.0);
        assert!(sz >= 10.0);
        assert!(c.measure(&f.regular, sz, &t, 0.0) <= 120.0);
        assert!(t.ends_with('\u{2026}'));
    }
}
