// SPDX-License-Identifier: GPL-3.0-or-later
//! A cheap look at the game window's picture, from the video recorder's frames: is it a near-uniform
//! (black, faded) screen, or the same picture as the loading screen the run saw before the world?
//! Defect 30: a run declared ready behind longroad's loading screen measured five shots of loading
//! art and one black shot. Small luma thumbnails only; no image is kept.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Thumbnail size (columns, rows): 16:9, coarse enough to ignore encoder noise and small spinners.
pub const THUMB_W: usize = 32;
pub const THUMB_H: usize = 18;

/// A luma thumbnail (0..255 per cell, row-major).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Thumb {
    pub w: usize,
    pub h: usize,
    pub px: Vec<f32>,
}

impl Thumb {
    /// Box-average the luma plane `y` (`w` x `h`, row stride `w`) into `tw` x `th` cells.
    pub fn from_luma(y: &[u8], w: usize, h: usize, tw: usize, th: usize) -> Option<Thumb> {
        if w < tw || h < th || y.len() < w * h || tw == 0 || th == 0 {
            return None;
        }
        let mut px = vec![0f32; tw * th];
        for (cy, row) in px.chunks_mut(tw).enumerate() {
            let (y0, y1) = (cy * h / th, (cy + 1) * h / th);
            for (cx, cell) in row.iter_mut().enumerate() {
                let (x0, x1) = (cx * w / tw, (cx + 1) * w / tw);
                let mut sum = 0u64;
                for yy in y0..y1 {
                    sum += y[yy * w + x0..yy * w + x1].iter().map(|&v| u64::from(v)).sum::<u64>();
                }
                *cell = sum as f32 / ((y1 - y0) * (x1 - x0)) as f32;
            }
        }
        Some(Thumb { w: tw, h: th, px })
    }

    /// The default-size thumbnail of an NV12 picture (its first `w * h` bytes are the luma plane).
    pub fn from_nv12(nv12: &[u8], w: usize, h: usize) -> Option<Thumb> {
        Thumb::from_luma(nv12, w, h, THUMB_W, THUMB_H)
    }

    pub fn mean(&self) -> f32 {
        self.px.iter().sum::<f32>() / self.px.len().max(1) as f32
    }

    /// Standard deviation of the cells: near 0 for a uniform (black, faded, blank) picture.
    pub fn spread(&self) -> f32 {
        let m = self.mean();
        (self.px.iter().map(|v| (v - m) * (v - m)).sum::<f32>() / self.px.len().max(1) as f32).sqrt()
    }

    /// Mean absolute difference per cell with another thumbnail of the same size.
    pub fn diff(&self, o: &Thumb) -> Option<f32> {
        (self.w == o.w && self.h == o.h).then(|| self.px.iter().zip(&o.px).map(|(a, b)| (a - b).abs()).sum::<f32>() / self.px.len().max(1) as f32)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PictureCriteria {
    /// A picture whose cells spread less than this is uniform (black, faded or blank).
    pub uniform_spread: f32,
    /// A picture this close (mean absolute difference per cell) to one seen before the world is
    /// that screen (the loading art is a still picture).
    pub same_diff: f32,
}

impl Default for PictureCriteria {
    fn default() -> Self {
        PictureCriteria { uniform_spread: 4.0, same_diff: 6.0 }
    }
}

/// Pictures seen before the world (title, loading screen), kept to recognise them later. Uniform
/// pictures are not kept (the uniform test covers them); near-duplicates are kept once.
#[derive(Clone, Debug, Default)]
pub struct BeforeWorld {
    pub thumbs: Vec<(f64, Thumb)>,
}

impl BeforeWorld {
    /// Most kept: a loading screen shows a few pictures, each for a long time.
    pub const MAX: usize = 64;

    pub fn add(&mut self, t: f64, th: Thumb, c: &PictureCriteria) {
        if th.spread() < c.uniform_spread || self.thumbs.iter().any(|(_, k)| k.diff(&th).is_some_and(|d| d < c.same_diff / 2.0)) {
            return;
        }
        if self.thumbs.len() >= Self::MAX {
            self.thumbs.remove(0);
        }
        self.thumbs.push((t, th));
    }
}

/// What the picture check found.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub ok: bool,
    pub spread: f32,
    pub mean: f32,
    /// The closest picture seen before the world: (its time, difference).
    pub closest_before_world: Option<(f64, f32)>,
    pub why: Option<String>,
}

impl Verdict {
    pub fn record(&self) -> Value {
        json!({"ok": self.ok, "spread": (self.spread * 10.0).round() / 10.0, "mean": (self.mean * 10.0).round() / 10.0,
               "closest_before_world": self.closest_before_world.map(|(t, d)| json!({"t": t, "diff": (d * 10.0).round() / 10.0})),
               "why": self.why})
    }
}

/// Judge the current picture: not uniform, and not one of the pictures seen before the world.
pub fn judge(now: &Thumb, before: &BeforeWorld, c: &PictureCriteria) -> Verdict {
    let (spread, mean) = (now.spread(), now.mean());
    let closest = before.thumbs.iter().filter_map(|(t, b)| now.diff(b).map(|d| (*t, d))).min_by(|a, b| a.1.total_cmp(&b.1));
    let why = if spread < c.uniform_spread {
        Some(format!("the picture is uniform (spread {spread:.1}, mean {mean:.0} of 255): a black, faded or blank screen"))
    } else if let Some((_, d)) = closest.filter(|(_, d)| *d < c.same_diff) {
        Some(format!("the picture is the one shown before the world (difference {d:.1} of 255): still the loading screen"))
    } else {
        None
    };
    Verdict { ok: why.is_none(), spread, mean, closest_before_world: closest, why }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pic(w: usize, h: usize, f: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| f(x, y)).collect()
    }

    fn art() -> Vec<u8> {
        pic(320, 180, |x, y| ((x * 7 + y * 3) % 200) as u8 + 20)
    }

    #[test]
    fn thumbnails_average_the_luma() {
        let t = Thumb::from_luma(&pic(64, 36, |x, _| if x < 32 { 0 } else { 200 }), 64, 36, 32, 18).unwrap();
        assert_eq!(t.px[0], 0.0);
        assert_eq!(t.px[31], 200.0);
        assert!((t.mean() - 100.0).abs() < 1e-3);
        assert!(Thumb::from_luma(&[0; 10], 4, 2, 32, 18).is_none());
    }

    #[test]
    fn black_and_faded_pictures_are_uniform() {
        let c = PictureCriteria::default();
        let black = Thumb::from_nv12(&pic(320, 180, |_, _| 16), 320, 180).unwrap();
        let v = judge(&black, &BeforeWorld::default(), &c);
        assert!(!v.ok && v.why.unwrap().contains("uniform"));
        // light noise on black (encoder) is still uniform
        let noisy = Thumb::from_nv12(&pic(320, 180, |x, y| 16 + ((x + y) % 3) as u8), 320, 180).unwrap();
        assert!(!judge(&noisy, &BeforeWorld::default(), &c).ok);
    }

    #[test]
    fn the_loading_art_is_recognised_and_the_world_is_not() {
        let c = PictureCriteria::default();
        let mut before = BeforeWorld::default();
        before.add(1.0, Thumb::from_nv12(&art(), 320, 180).unwrap(), &c);
        before.add(1.5, Thumb::from_nv12(&art(), 320, 180).unwrap(), &c); // a duplicate is kept once
        before.add(2.0, Thumb::from_nv12(&pic(320, 180, |_, _| 0), 320, 180).unwrap(), &c); // uniform: not kept
        assert_eq!(before.thumbs.len(), 1);
        // the same art later, with a small spinner and encoder noise
        let later = pic(320, 180, |x, y| {
            let v = ((x * 7 + y * 3) % 200) as u8 + 20;
            if x > 300 && y > 160 { 255 } else { v.saturating_add(((x ^ y) % 3) as u8) }
        });
        let v = judge(&Thumb::from_nv12(&later, 320, 180).unwrap(), &before, &c);
        assert!(!v.ok, "{v:?}");
        assert!(v.why.unwrap().contains("loading screen"));
        // a world picture: a sky over ground, unrelated to the art
        let world = pic(320, 180, |x, y| if y < 80 { 180 - (y / 2) as u8 } else { 60 + ((x / 10) % 5 * 15) as u8 });
        let v = judge(&Thumb::from_nv12(&world, 320, 180).unwrap(), &before, &c);
        assert!(v.ok, "{v:?}");
        assert!(v.closest_before_world.unwrap().1 > c.same_diff);
    }
}
