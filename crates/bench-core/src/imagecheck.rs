// SPDX-License-Identifier: GPL-3.0-or-later
//! Picture checks on the game-window capture, an independent backstop to memory-side checks
//! (2026-12-04). After about 50 s without controller input the title starts an idle cinematic
//! camera: letterbox bars, depth of field, an animated camera round the player and no HUD. Under a
//! pinned camera the bars and the softened picture still reach the rendered frame, so a measured
//! shot can silently show (and cost) something else than its pose.
//!
//! Each shot still (bench-win `stills`: grabs of the game window in the middle of each measured
//! segment and 1.5 s before its end, independent of the video) is reduced to a [`Sample`]: the
//! luma picture to a [`GRID_W`] x [`GRID_H`] grid for the bars (the fractions of the height wholly
//! dark from the top and from the bottom, judged on the middle half of each row, clear of the
//! layer's FPS box and the title's prompts) and the sharpness (the variance of a 4-neighbour
//! Laplacian between them; a depth-of-field picture loses most of it); the HUD on the full picture:
//! `hud_map` scores the minimap's straight panel edges (bottom left), `hud_text` the outlined white
//! money text (top right). [`judge_stills`] reduces a segment's stills ([`judge`] a sampled stream,
//! `image.csv` rows `t,bar_top,bar_bottom,sharpness,hud_map,hud_text`); the tool writes one
//! `image-check` event per measured segment from it: letterbox bars (the idle camera) make the shot
//! invalid (IDLE_CAMERA_ACTIVE), a sharpness well below the first still's is a warning
//! (IMAGE_SOFTENED), and `hud_visible` says whether the HUD was on screen.

use std::fmt::Write as _;

/// The grid every frame is reduced to (box average), whatever the capture size.
pub const GRID_W: usize = 320;
pub const GRID_H: usize = 180;
/// Samples a second the recorder keeps (new frames only).
pub const SAMPLE_HZ: f64 = 4.0;
/// A dark grid cell: luma below this (video-range black is 16).
pub const DARK_LUMA: u8 = 32;
/// A bar row: at least this share of its cells dark (an overlay may cover a little of it).
pub const DARK_ROW_SHARE: f64 = 0.97;
/// Columns left out at each side (window borders, capture edges).
pub const EDGE_COLS: usize = 2;
/// Bar rows are judged on the middle half of the width (the FPS box sits top left, prompts and
/// money on the right).
pub const BAR_COLS: (usize, usize) = (GRID_W / 4, GRID_W * 3 / 4);
/// The most a bar may cover: a run of dark rows that reaches this is a dark picture, not a bar.
pub const BAR_CAP_ROWS: usize = GRID_H / 4;
/// The title's bars are symmetric: top and bottom within this share of the height.
pub const BAR_SYMMETRY: f64 = 0.02;
/// A letterboxed picture: both bars at least this share of the height (the title's are 5.6%).
pub const BAR_MIN: f64 = 0.03;
/// IDLE_CAMERA_ACTIVE: letterboxed samples in a measured window, at least this many ...
pub const IDLE_MIN_SAMPLES: usize = 2;
/// ... and at least this share of its samples (the bars take about a second to slide in).
pub const IDLE_MIN_SHARE: f64 = 0.1;
/// IMAGE_SOFTENED: the rest of the window's median sharpness below this share of its first second
/// (or first still). Recorded at one flyover pose, the idle camera's depth of field keeps 0.56 of the
/// sharp picture's (424 against 751, `grid-aerial-*.pgm`), so 0.4 missed it; 0.7 leaves that margin
/// while a held pose's stills stay close to 1. The ratio is taken within one shot, whose clock is held:
/// night pictures score about half of day ones (Laplacian 140-210 against about 400), which never meets
/// here. A moving shot's view changes, so the report judges softening on held shots only.
pub const SOFTENED_RATIO: f64 = 0.7;
/// The reference: the window's first second.
pub const FIRST_S: f64 = 1.0;
/// HUD: a minimap edge score (`hud_map`) at least this ...
pub const HUD_MAP_MIN: f64 = 2.2;
/// ... or a money-text score (`hud_text`, % of the text box) at least this.
pub const HUD_TEXT_MIN: f64 = 0.3;
/// What the HUD check does not look for (1.0.16, in the `image-check` detail and HUD_VISIBLE's
/// reason): only the game's minimap and money text count as the HUD.
pub const HUD_SCOPE: &str = "on-screen prompts (phone, TV, button hints) and the port's own FPS counter are not looked for";
/// HUD_VISIBLE for a window: at least this share of its samples (and [`IDLE_MIN_SAMPLES`]).
pub const HUD_MIN_SHARE: f64 = 0.5;
/// Minimap panel edges as shares of the picture (1.0.2.1 at 16:9): left and right edge columns, top
/// edge row, and the rows / columns the edges are measured over.
const MAP_LEFT: f64 = 0.0164;
const MAP_RIGHT: f64 = 0.1734;
const MAP_TOP: f64 = 0.818;
const MAP_ROWS: (f64, f64) = (0.835, 0.955);
const MAP_COLS: (f64, f64) = (0.04, 0.15);
/// Money text box (top right) and its studio-range thresholds: text pixels, and the darker outline
/// that must touch them.
const TEXT_ROWS: (f64, f64) = (0.02, 0.10);
const TEXT_COLS: (f64, f64) = (0.905, 0.975);
const TEXT_BRIGHT: u8 = 201;
const TEXT_OUTLINE: u8 = 111;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub t: f64,
    pub bar_top: f64,
    pub bar_bottom: f64,
    pub sharpness: f64,
    pub hud_map: f64,
    pub hud_text: f64,
}

impl Sample {
    /// Both bars present, symmetric, and short of [`BAR_CAP_ROWS`] (a black or very dark picture
    /// fills the cap and is not a letterbox).
    pub fn letterboxed(&self) -> bool {
        let cap = BAR_CAP_ROWS as f64 / GRID_H as f64 - 0.5 / GRID_H as f64;
        self.bar_top >= BAR_MIN && self.bar_bottom >= BAR_MIN && self.bar_top < cap && self.bar_bottom < cap
            && (self.bar_top - self.bar_bottom).abs() <= BAR_SYMMETRY
    }
    pub fn hud_visible(&self) -> bool {
        self.hud_map >= HUD_MAP_MIN || self.hud_text >= HUD_TEXT_MIN
    }
}

/// Box-average a luma plane (`stride` bytes a row) to the [`GRID_W`] x [`GRID_H`] grid.
pub fn grid(luma: &[u8], w: usize, h: usize, stride: usize) -> Vec<u8> {
    let mut out = vec![0u8; GRID_W * GRID_H];
    if w == 0 || h == 0 || luma.len() < stride * (h - 1) + w {
        return out;
    }
    for gy in 0..GRID_H {
        let (y0, y1) = (gy * h / GRID_H, ((gy + 1) * h / GRID_H).max(gy * h / GRID_H + 1).min(h));
        for gx in 0..GRID_W {
            let (x0, x1) = (gx * w / GRID_W, ((gx + 1) * w / GRID_W).max(gx * w / GRID_W + 1).min(w));
            let mut sum = 0u64;
            for y in y0..y1 {
                let row = &luma[y * stride..y * stride + w];
                sum += row[x0..x1].iter().map(|&v| v as u64).sum::<u64>();
            }
            out[gy * GRID_W + gx] = (sum / ((y1 - y0) * (x1 - x0)) as u64) as u8;
        }
    }
    out
}

fn dark_row(g: &[u8], y: usize) -> bool {
    let row = &g[y * GRID_W + BAR_COLS.0..y * GRID_W + BAR_COLS.1];
    let dark = row.iter().filter(|&&v| v < DARK_LUMA).count();
    dark as f64 >= DARK_ROW_SHARE * row.len() as f64
}

/// The bars of a grid: (top, bottom) as shares of the height, each capped at [`BAR_CAP_ROWS`].
pub fn bars(g: &[u8]) -> (f64, f64) {
    let cap = BAR_CAP_ROWS;
    let top = (0..cap).take_while(|&y| dark_row(g, y)).count();
    let bottom = (0..cap).take_while(|&k| dark_row(g, GRID_H - 1 - k)).count();
    (top as f64 / GRID_H as f64, bottom as f64 / GRID_H as f64)
}

/// The variance of the 4-neighbour Laplacian over the rows between the bars (2 cells in from them).
pub fn sharpness(g: &[u8], bars: (f64, f64)) -> f64 {
    let y0 = ((bars.0 * GRID_H as f64).round() as usize + 2).max(1);
    let y1 = GRID_H.saturating_sub((bars.1 * GRID_H as f64).round() as usize + 2).min(GRID_H - 1);
    let (x0, x1) = (EDGE_COLS + 1, GRID_W - EDGE_COLS - 1);
    if y1 <= y0 + 2 {
        return 0.0;
    }
    let (mut n, mut s, mut s2) = (0f64, 0f64, 0f64);
    for y in y0..y1 {
        for x in x0..x1 {
            let c = g[y * GRID_W + x] as f64;
            let l = g[y * GRID_W + x - 1] as f64 + g[y * GRID_W + x + 1] as f64 + g[(y - 1) * GRID_W + x] as f64
                + g[(y + 1) * GRID_W + x] as f64 - 4.0 * c;
            n += 1.0;
            s += l;
            s2 += l * l;
        }
    }
    let m = s / n;
    (s2 / n - m * m).max(0.0)
}

fn median_of(v: &mut [f64]) -> f64 {
    median(v).unwrap_or(0.0)
}

/// The minimap's panel edges: for each of its left, right and top edges, the mean luma step across
/// the expected edge line (best of a few pixels around it) over the step's median in a window
/// around it; the score is the geometric mean of the three. A straight panel edge stands out on any
/// background (2.4-78 on recorded frames with the minimap), a scene alone does not (0-1.9).
pub fn hud_map_score(luma: &[u8], w: usize, h: usize, stride: usize) -> f64 {
    let half = ((20 * w) / 1280).max(4);
    let pk = ((4 * w) / 1280).max(1);
    let (r0, r1) = ((MAP_ROWS.0 * h as f64) as usize, (MAP_ROWS.1 * h as f64) as usize);
    let px = |x: usize, y: usize| luma[y * stride + x] as f64;
    let mut ratios = vec![];
    for xc in [MAP_LEFT, MAP_RIGHT] {
        let xe = (xc * w as f64).round() as usize;
        if xe < half || xe + half + 1 >= w || r1 >= h || r1 <= r0 {
            return 0.0;
        }
        let prof: Vec<f64> = (xe - half..xe + half)
            .map(|x| (r0..r1).map(|y| (px(x + 1, y) - px(x, y)).abs()).sum::<f64>() / (r1 - r0) as f64)
            .collect();
        let peak = prof[half - pk..half + pk].iter().cloned().fold(0.0, f64::max);
        ratios.push(peak / median_of(&mut prof.clone()).max(0.5));
    }
    let ye = (MAP_TOP * h as f64).round() as usize;
    let (c0, c1) = ((MAP_COLS.0 * w as f64) as usize, (MAP_COLS.1 * w as f64) as usize);
    if ye < half || ye + half + 1 >= h || c1 <= c0 {
        return 0.0;
    }
    let prof: Vec<f64> = (ye - half..ye + half)
        .map(|y| (c0..c1).map(|x| (px(x, y + 1) - px(x, y)).abs()).sum::<f64>() / (c1 - c0) as f64)
        .collect();
    let peak = prof[half - pk..(half + pk + pk / 2).min(prof.len())].iter().cloned().fold(0.0, f64::max);
    ratios.push(peak / median_of(&mut prof.clone()).max(0.5));
    ratios.iter().product::<f64>().cbrt()
}

/// Outlined white text in the money box: the % of its pixels that are bright (studio Y >=
/// [`TEXT_BRIGHT`]) with a darker pixel (<= [`TEXT_OUTLINE`]) among their 8 neighbours.
pub fn hud_text_score(luma: &[u8], w: usize, h: usize, stride: usize) -> f64 {
    let (y0, y1) = ((TEXT_ROWS.0 * h as f64) as usize, (TEXT_ROWS.1 * h as f64) as usize);
    let (x0, x1) = ((TEXT_COLS.0 * w as f64) as usize, (TEXT_COLS.1 * w as f64) as usize);
    if y0 == 0 || x0 == 0 || y1 + 1 >= h || x1 + 1 >= w || y1 <= y0 || x1 <= x0 {
        return 0.0;
    }
    let px = |x: usize, y: usize| luma[y * stride + x];
    let mut hit = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            if px(x, y) < TEXT_BRIGHT {
                continue;
            }
            let outlined = (y - 1..=y + 1).any(|yy| (x - 1..=x + 1).any(|xx| px(xx, yy) <= TEXT_OUTLINE));
            hit += outlined as usize;
        }
    }
    100.0 * hit as f64 / ((y1 - y0) * (x1 - x0)) as f64
}

/// One sample from a luma plane (the capture's NV12 Y plane, studio range, or any 8-bit grey picture).
pub fn measure(t: f64, luma: &[u8], w: usize, h: usize, stride: usize) -> Sample {
    let g = grid(luma, w, h, stride);
    let b = bars(&g);
    let ok = w > 0 && h > 0 && luma.len() >= stride * (h - 1) + w;
    Sample { t, bar_top: b.0, bar_bottom: b.1, sharpness: sharpness(&g, b),
             hud_map: if ok { hud_map_score(luma, w, h, stride) } else { 0.0 },
             hud_text: if ok { hud_text_score(luma, w, h, stride) } else { 0.0 } }
}

pub const CSV_HEADER: &str = "t,bar_top,bar_bottom,sharpness,hud_map,hud_text";

pub fn to_csv(samples: &[Sample]) -> String {
    let mut s = String::from(CSV_HEADER);
    s.push('\n');
    for x in samples {
        let _ = writeln!(s, "{:.3},{:.4},{:.4},{:.2},{:.2},{:.3}", x.t, x.bar_top, x.bar_bottom, x.sharpness, x.hud_map, x.hud_text);
    }
    s
}

pub fn parse_csv(text: &str) -> Vec<Sample> {
    let mut lines = text.lines();
    let Some(head) = lines.next() else { return vec![] };
    let cols: Vec<&str> = head.trim().split(',').collect();
    let at = |name: &str| cols.iter().position(|c| *c == name);
    let (Some(it), Some(itop), Some(ibot), Some(ish)) = (at("t"), at("bar_top"), at("bar_bottom"), at("sharpness")) else { return vec![] };
    let (imap, itext) = (at("hud_map"), at("hud_text"));
    lines.filter_map(|l| {
        let v: Vec<&str> = l.trim().split(',').collect();
        let f = |i: usize| v.get(i).and_then(|s| s.parse::<f64>().ok());
        let opt = |i: Option<usize>| i.and_then(f).unwrap_or(0.0);
        Some(Sample { t: f(it)?, bar_top: f(itop)?, bar_bottom: f(ibot)?, sharpness: f(ish)?, hud_map: opt(imap), hud_text: opt(itext) })
    }).collect()
}

/// What the picture did in a measured window [a, b).
#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub samples: usize,
    pub letterboxed: usize,
    /// median sharpness in the window's first second, and in the rest of it
    pub sharpness_first: Option<f64>,
    pub sharpness_rest: Option<f64>,
    /// samples with the HUD on screen, and the window's median HUD scores
    pub hud: usize,
    pub hud_map: Option<f64>,
    pub hud_text: Option<f64>,
    /// Hits needed for the letterbox and HUD verdicts: [`IDLE_MIN_SAMPLES`] for a sampled stream,
    /// 1 for a segment's few stills ([`judge_stills`]).
    pub min_hits: usize,
}

impl Verdict {
    pub fn idle_camera(&self) -> bool {
        self.letterboxed >= self.min_hits.max(1) && self.letterboxed as f64 >= IDLE_MIN_SHARE * self.samples as f64
    }
    pub fn softened(&self) -> bool {
        matches!((self.sharpness_first, self.sharpness_rest), (Some(f), Some(r)) if f > 0.0 && r < SOFTENED_RATIO * f)
    }
    pub fn hud_visible(&self) -> bool {
        self.hud >= self.min_hits.max(1) && self.hud as f64 >= HUD_MIN_SHARE * self.samples as f64
    }
    /// One line for the `image-check` event. 1.0.16: it says what the HUD check looks for (the
    /// game's minimap and money text), so a "no HUD" verdict is never read as "nothing drawn over
    /// the picture" (check-1015: phone and TV prompts and the port's FPS counter were in the stills).
    pub fn detail(&self) -> String {
        let f = |v: Option<f64>, p: usize| v.map(|x| format!("{x:.p$}")).unwrap_or_else(|| "-".into());
        format!("{} samples; letterbox in {}; game HUD (minimap or money text) in {} (minimap score {}, money text {}%; {}); sharpness {} first second, {} rest",
                self.samples, self.letterboxed, self.hud, f(self.hud_map, 1), f(self.hud_text, 2), HUD_SCOPE, f(self.sharpness_first, 0), f(self.sharpness_rest, 0))
    }
}

fn median(v: &mut [f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = v.len();
    Some(if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 })
}

pub fn judge(samples: &[Sample], a: f64, b: f64) -> Verdict {
    let inw: Vec<&Sample> = samples.iter().filter(|s| a <= s.t && s.t < b).collect();
    let mut first: Vec<f64> = inw.iter().filter(|s| s.t < a + FIRST_S).map(|s| s.sharpness).collect();
    let mut rest: Vec<f64> = inw.iter().filter(|s| s.t >= a + FIRST_S).map(|s| s.sharpness).collect();
    let mut maps: Vec<f64> = inw.iter().map(|s| s.hud_map).collect();
    let mut texts: Vec<f64> = inw.iter().map(|s| s.hud_text).collect();
    Verdict { samples: inw.len(), letterboxed: inw.iter().filter(|s| s.letterboxed()).count(),
              sharpness_first: median(&mut first), sharpness_rest: median(&mut rest),
              hud: inw.iter().filter(|s| s.hud_visible()).count(), hud_map: median(&mut maps), hud_text: median(&mut texts),
              min_hits: IDLE_MIN_SAMPLES }
}

/// A measured segment's few stills, in the order taken (the first, in the segment's middle, is the
/// reference): one letterboxed still is the idle camera (a black picture never reads as one), the
/// HUD on at least half of them is a visible HUD, and the later stills' median sharpness below
/// [`SOFTENED_RATIO`] of the first is a softened picture.
pub fn judge_stills(stills: &[Sample]) -> Verdict {
    let mut maps: Vec<f64> = stills.iter().map(|s| s.hud_map).collect();
    let mut texts: Vec<f64> = stills.iter().map(|s| s.hud_text).collect();
    let mut rest: Vec<f64> = stills.iter().skip(1).map(|s| s.sharpness).collect();
    Verdict { samples: stills.len(), letterboxed: stills.iter().filter(|s| s.letterboxed()).count(),
              sharpness_first: stills.first().map(|s| s.sharpness), sharpness_rest: median(&mut rest),
              hud: stills.iter().filter(|s| s.hud_visible()).count(), hud_map: median(&mut maps), hud_text: median(&mut texts), min_hits: 1 }
}

/// The studio-range luma (BT.709, Y 16-235, as the recorder's NV12) of a top-down BGRA picture.
pub fn bgra_luma(bgra: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![16u8; w * h];
    for (o, px) in out.iter_mut().zip(bgra.chunks_exact(4)) {
        let y = 0.0722 * px[0] as f32 + 0.7152 * px[1] as f32 + 0.2126 * px[2] as f32;
        *o = (16.0 + y * (219.0 / 255.0)).round().clamp(0.0, 255.0) as u8;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(v: u8) -> Vec<u8> {
        vec![v; GRID_W * GRID_H]
    }

    #[test]
    fn bars_and_sharpness_on_synthetic_grids() {
        let mut g = flat(120);
        for y in 0..GRID_H {
            for x in 0..GRID_W {
                g[y * GRID_W + x] = if (x / 4 + y / 4) % 2 == 0 { 40 } else { 200 };
            }
        }
        assert_eq!(bars(&g), (0.0, 0.0));
        let sharp = sharpness(&g, (0.0, 0.0));
        for y in (0..10).chain(GRID_H - 10..GRID_H) {
            for x in 0..GRID_W {
                g[y * GRID_W + x] = 16;
            }
        }
        // an overlay's few bright cells in a bar row do not break it
        g[3 * GRID_W + 100] = 250;
        let b = bars(&g);
        assert!((b.0 - 10.0 / GRID_H as f64).abs() < 1e-9 && (b.1 - 10.0 / GRID_H as f64).abs() < 1e-9, "{b:?}");
        assert!(sharpness(&flat(90), (0.0, 0.0)) < 1e-9 && sharp > 1000.0, "{sharp}");
    }

    #[test]
    fn judge_flags_bars_and_a_softened_rest() {
        let s = |t: f64, bar: f64, sh: f64| Sample { t, bar_top: bar, bar_bottom: bar, sharpness: sh, hud_map: 1.0, hud_text: 0.0 };
        let clean: Vec<Sample> = (0..48).map(|i| s(i as f64 * 0.25, 0.0, 300.0)).collect();
        let v = judge(&clean, 0.0, 12.0);
        assert_eq!((v.samples, v.letterboxed, v.idle_camera(), v.softened()), (48, 0, false, false));
        // bars from 6 s on, and the picture softened with them
        let idle: Vec<Sample> = (0..48).map(|i| { let t = i as f64 * 0.25; if t < 6.0 { s(t, 0.0, 300.0) } else { s(t, 0.056, 20.0) } }).collect();
        let v = judge(&idle, 0.0, 12.0);
        assert!(v.idle_camera() && v.softened(), "{v:?}");
        // one stray dark frame (a cut) is not the idle camera
        let mut one = clean.clone();
        one[20].bar_top = 0.056;
        one[20].bar_bottom = 0.056;
        assert!(!judge(&one, 0.0, 12.0).idle_camera());
        assert_eq!(parse_csv(&to_csv(&idle)).len(), 48);
    }

    #[test]
    fn stills_verdict_takes_one_letterboxed_still() {
        let s = |bar: f64, sh: f64, map: f64| Sample { t: 0.0, bar_top: bar, bar_bottom: bar, sharpness: sh, hud_map: map, hud_text: 0.0 };
        let v = judge_stills(&[s(0.0, 300.0, 0.5), s(0.0, 290.0, 0.4)]);
        assert!(!v.idle_camera() && !v.softened() && !v.hud_visible(), "{v:?}");
        // the idle camera came in between the two stills: bars and depth of field on the second
        let v = judge_stills(&[s(0.0, 300.0, 0.5), s(0.056, 40.0, 0.4)]);
        assert!(v.idle_camera() && v.softened(), "{v:?}");
        // the HUD on either still
        assert!(judge_stills(&[s(0.0, 300.0, 5.0), s(0.0, 300.0, 0.4)]).hud_visible());
        // black and white BGRA come out at studio black and white
        assert_eq!(bgra_luma(&[0, 0, 0, 255, 255, 255, 255, 255], 2, 1), vec![16, 235]);
    }
    /// An 8-bit PGM (P5, one optional comment line) from tests/fixtures/imagecheck: (w, h, comment, pixels).
    fn pgm(name: &str) -> (usize, usize, String, Vec<u8>) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/imagecheck").join(name);
        let b = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let mut pos = 0;
        let mut line = || {
            let end = b[pos..].iter().position(|&c| c == b'\n').unwrap() + pos;
            let l = String::from_utf8_lossy(&b[pos..end]).into_owned();
            pos = end + 1;
            l
        };
        assert_eq!(line(), "P5");
        let mut l = line();
        let mut comment = String::new();
        if l.starts_with('#') {
            comment = l[1..].trim().to_string();
            l = line();
        }
        let wh: Vec<usize> = l.split_whitespace().map(|x| x.parse().unwrap()).collect();
        assert_eq!(line(), "255");
        (wh[0], wh[1], comment, b[pos..pos + wh[0] * wh[1]].to_vec())
    }

    /// Recorded frames (make_image_fixtures.py): the idle camera's letterbox against a clean frame
    /// and a black one, and its depth of field against the same pose sharp.
    #[test]
    fn letterbox_and_softening_on_recorded_frames() {
        let sample = |name: &str| {
            let (w, h, _, g) = pgm(name);
            assert_eq!((w, h), (GRID_W, GRID_H));
            let b = bars(&g);
            Sample { t: 0.0, bar_top: b.0, bar_bottom: b.1, sharpness: sharpness(&g, b), hud_map: 0.0, hud_text: 0.0 }
        };
        let clean = sample("grid-kitchen-clean.pgm");
        let idle = sample("grid-kitchen-idlecam.pgm");
        let black = sample("grid-black.pgm");
        assert!(!clean.letterboxed(), "{clean:?}");
        assert!(idle.letterboxed() && (idle.bar_top - 0.056).abs() < 0.015, "{idle:?}");
        assert!(!black.letterboxed(), "a black frame is not a letterbox: {black:?}");
        let (dof, sharp) = (sample("grid-aerial-dof.pgm"), sample("grid-aerial-sharp.pgm"));
        assert!(dof.letterboxed() && !sharp.letterboxed(), "{dof:?} {sharp:?}");
        assert!(dof.sharpness < SOFTENED_RATIO * sharp.sharpness, "{} vs {}", dof.sharpness, sharp.sharpness);
        // as the stills verdict sees it: the sharp still first, the depth of field after it
        assert!(judge_stills(&[sharp, dof]).softened());
        assert!(!judge_stills(&[sharp, sharp]).softened());
    }

    /// Recorded frames with the HUD (minimap, money text) and without it (idle camera, pinned bench
    /// view, night aerial): the two crops are put back where they were in a frame of the original size.
    #[test]
    fn hud_on_recorded_frames() {
        for (name, on) in [("on-city-minimap", true), ("on-swamp-minimap", true), ("on-kitchen-money", true), ("on-street-money", true),
                           ("off-idlecam-swamp", false), ("off-pinned-swamp", false), ("off-idlecam-kitchen", false), ("off-night-aerial", false)] {
            let (cw, _, comment, px) = pgm(&format!("hud-{name}.pgm"));
            let v: Vec<usize> = comment.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            let (w, h, bl, tr) = (v[0], v[1], &v[2..6], &v[6..10]);
            let mut frame = vec![16u8; w * h];
            let mut paste = |r: &[usize], row0: usize| {
                for y in 0..r[3] {
                    frame[(r[1] + y) * w + r[0]..(r[1] + y) * w + r[0] + r[2]].copy_from_slice(&px[(row0 + y) * cw..(row0 + y) * cw + r[2]]);
                }
            };
            paste(bl, 0);
            paste(tr, bl[3]);
            let s = measure(0.0, &frame, w, h, w);
            assert_eq!(s.hud_visible(), on, "{name}: minimap {:.2}, money text {:.3}", s.hud_map, s.hud_text);
        }
    }
}
