// SPDX-License-Identifier: GPL-3.0-or-later
//! The result image: a 1920x1080 PNG card of a run (960x540 laid out at 2x density), drawn from
//! the report alone (docs/DESIGN.md, "Result image"). Dark backdrop (the run's own outdoor still,
//! darkened and blurred, when given), one rounded slate card, the playable % as the headline,
//! stat tiles, a playable bar with fps milestones, the five score parts and a footer.

use crate::canvas::{Canvas, Fonts, Paint, Rgb, Rgba};
use crate::score;
use serde_json::Value;

pub const W: u32 = 960;
pub const H: u32 = 540;
pub const SCALE: f32 = 2.0;
/// The game still shows above the card in this band (units).
const TOP_BAND: f32 = 54.0;

const BG: u32 = 0x0f1117;
const CARD: u32 = 0x13151d;
const TILE: u32 = 0x1b1f2a;
const TEAL: u32 = 0x14c8a8;
const BLUE: u32 = 0x3b82f6;
const GREY: u32 = 0xa4abbd;
const DIM: u32 = 0x7c8499;
const WHITE: u32 = 0xf3f5f9;
const TRACK: u32 = 0x1c2130;
const AMBER: u32 = 0xf5a524;
const VIOLET: u32 = 0x8b5cf6;
// the card's slate, tinted violet at its top-left
const CARD_TL: u32 = 0x1b1530;
const CARD_BR: u32 = 0x10131c;

fn f(v: &Value, p: &str) -> Option<f64> {
    v.pointer(p).and_then(Value::as_f64).filter(|x| x.is_finite())
}
fn s<'a>(v: &'a Value, p: &str) -> Option<&'a str> {
    v.pointer(p).and_then(Value::as_str)
}

/// Seconds from the launch to the first world frame: `run.loading` totals, else the timeline.
pub fn load_to_world_s(rep: &Value) -> Option<f64> {
    rep.pointer("/run/loading/totals").and_then(Value::as_array).into_iter().flatten()
        .find(|t| t["id"] == "launch_to_first_world_frame" && t["status"] == "measured").and_then(|t| t["s"].as_f64())
        .or_else(|| f(rep, "/run/timeline_s/launch_to_first_3d_frame_s"))
}

/// The settings words of the footer and caption: "2560x1440", "DLSS quality", "frame generation off".
fn settings_bits(rep: &Value) -> (Vec<String>, Option<String>) {
    let rs = &rep["run"]["settings"]["resolved"];
    let mut bits = vec![];
    if let Some(r) = rs.get("output_resolution").and_then(Value::as_str) {
        bits.push(r.to_string());
    }
    if let Some(u) = rs.get("upscaler").and_then(Value::as_str).filter(|u| *u != "off" && *u != "none") {
        let m = rs.get("upscaler_mode").and_then(Value::as_str).map(|m| format!(" {}", cap(m))).unwrap_or_default();
        bits.push(format!("{}{m}", u.to_uppercase()));
    }
    let fg = rs.get("framegen").and_then(Value::as_str).map(|v| format!("Frame gen {v}"));
    let rt = rs.get("ray_tracing").and_then(Value::as_str).map(|v| format!("RT {v}"));
    (bits, rt.or(fg))
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn short_cpu(m: &str) -> String {
    m.replace("AMD ", "").replace("Intel(R) Core(TM) ", "Core ").replace(" Processor", "").replace("-Core", "-core").trim().to_string()
}

/// The fps the playable bar runs to: 60 (200 %), or more for faster runs (never full at once).
fn bar_max_fps(fps: f64) -> f64 {
    if fps <= 57.0 { 60.0 } else { ((fps * 1.1) / 30.0).ceil() * 30.0 }
}

/// The fonts the image was drawn with (for the report's notes).
pub fn fonts_used() -> Vec<String> {
    Fonts::load().used
}

/// Render the card for `rep`. `backdrop` is the run's own still (darkened and blurred here);
/// `tool` the tool's version line for the footer.
/// `shots`: each shot's still (shot id, image; any size, shown as a small thumbnail in the
/// per-shot strip). The image grows taller with the strip (1920x1080 without shots).
pub fn render(rep: &Value, backdrop: Option<&Rgb>, shots: &[(String, Rgb)], tool: &str) -> Result<Vec<u8>, String> {
    let fonts = Fonts::load();
    let (k, dp, b, md, r) = (&fonts.black, &fonts.display, &fonts.bold, &fonts.medium, &fonts.regular);
    let d = score::display(rep);
    let sc = score::of(rep);
    let solid = |h: u32| Paint::Solid(Rgba::hex(h));
    let grad = |x0: f32, x1: f32| Paint::Linear { x0, y0: 0.0, x1, y1: 0.0, c0: Rgba::hex(TEAL), c1: Rgba::hex(BLUE) };
    let strip = Strip::of(rep);
    // vertical layout (units from the card's top); the strip's height is added to the image
    let strip_h = strip.as_ref().map(|t| t.height()).unwrap_or(0.0);
    let (bar_y, bh) = (322.0, 18.0);
    let strip_y = bar_y + bh + 44.0;
    let parts_y = if strip.is_some() { strip_y + strip_h + 14.0 } else { strip_y };
    // the badge legend (only the badges visible on this card) sits between the score parts and the footer
    let legend = strip.as_ref().map(|t| t.legend()).unwrap_or_default();
    let legend_h = if legend.is_empty() { 0.0 } else { LEGEND_HEAD + legend.len() as f32 * LEGEND_ROW + 6.0 };
    let foot_y = parts_y + 62.0 + 30.0 + legend_h;
    let (cx, cy, cw) = (32.0, TOP_BAND, 896.0);
    let ch = foot_y + 20.0;
    let hh = (cy + ch + 30.0).max(H as f32);
    let mut c = Canvas::new(W, hh.round() as u32, SCALE, Rgba::hex(BG));
    if let Some(img) = backdrop {
        // the run's own game still at full size: clearly visible in the band above the card and in
        // the margins (a light shade, more for bright daylight stills); inside the card only a
        // faint, strongly blurred hint under a nearly opaque slate
        let lum = crate::canvas::mean_luma(img).clamp(0.0, 1.0);
        c.image_cover(img, 0.0, 0.0, W as f32, hh, 0.0, 0.0);
        c.rounded_rect(0.0, 0.0, W as f32, hh, 0.0, Paint::Linear { x0: 0.0, y0: 0.0, x1: 0.0, y1: hh,
            c0: Rgba::hex(BG).a(0.05 + 0.2 * lum), c1: Rgba::hex(BG).a(0.35 + 0.25 * lum) });
        c.image_cover_clip(img, 0.0, 0.0, W as f32, hh, 14.0, 0.0, (cx, cy, cw, ch, 22.0));
        c.rounded_rect(cx, cy, cw, ch, 22.0, card_paint(cx, cy, cw, ch, 0.9));
    } else {
        // no still: the dark design
        c.rounded_rect(cx, cy, cw, ch, 22.0, card_paint(cx, cy, cw, ch, 0.93));
    }
    let tile = Rgba::hex(TILE).a(0.96);
    // the card: thin border, a faint glow along its top
    c.rounded_rect(cx, cy, cw, 90.0, 22.0, Paint::Linear { x0: 0.0, y0: cy, x1: 0.0, y1: cy + 90.0, c0: Rgba::hex(0xffffff).a(0.035), c1: Rgba::hex(0xffffff).a(0.0) });
    // a soft violet glow in the top-right corner, and a violet-to-teal hairline border
    c.rounded_rect(cx, cy, cw, ch, 22.0, Paint::Radial { cx: cx + cw, cy, r: 460.0, c0: Rgba::hex(VIOLET).a(0.10), c1: Rgba::hex(VIOLET).a(0.0) });
    c.rounded_border_paint(cx, cy, cw, ch, 22.0, 1.0, Paint::Linear { x0: cx, y0: cy, x1: cx + cw, y1: cy + ch,
        c0: Rgba::hex(VIOLET).a(0.38), c1: Rgba::hex(TEAL).a(0.22) });
    let (lx, rx) = (cx + 34.0, cx + cw - 34.0);

    // eyebrow
    let ew = c.text(md, 9.5, lx, cy + 40.0, "GTAVI-BENCH \u{00b7} PLAYABLE SCORE", solid(GREY), 0.8);
    // a short run says so by the score (owner, 2026-12-05): a teal chip "Short run · 4 of 10 scenes"
    if let Some(w) = crate::report::shot_set_words(rep) {
        shot_set_chip(&mut c, &fonts, lx + ew + 10.0, cy + 40.0, &w);
    }

    // the huge playable %
    let base_y = cy + 134.0;
    match d.playable_pct {
        Some(p) => {
            let num = format!("{p:.1}");
            let sp = -0.04 * 104.0;
            let wn = c.measure(k, 104.0, &num, sp);
            c.text(k, 104.0, lx - 4.0, base_y, &num, grad(lx, lx + wn), sp);
            c.text(dp, 36.0, lx + wn + 1.0, base_y - 48.0, "%", grad(lx + wn, lx + wn + 28.0), 0.0);
        }
        None => {
            c.text(dp, 48.0, lx, base_y - 20.0, "Not measured", solid(GREY), -1.5);
        }
    }
    // the port: its name (and release) as the most prominent text after the %, then its identity
    let (layer_head, layer_detail) = crate::layerid::card_lines(rep);
    let (hs, ht) = c.fit(dp, 18.0, 12.0, &layer_head, -0.3, 520.0);
    let hw = c.measure(dp, hs, &ht, -0.3);
    c.text(dp, hs, lx, cy + 164.0, &ht, Paint::Linear { x0: lx, y0: 0.0, x1: lx + hw.max(1.0), y1: 0.0, c0: Rgba::hex(TEAL), c1: Rgba::hex(VIOLET) }, -0.3);
    if !layer_detail.is_empty() {
        let (ds, dt) = c.fit(r, 10.5, 8.5, &layer_detail, 0.0, 520.0);
        c.text(r, ds, lx, cy + 181.0, &dt, solid(GREY), 0.0);
    }
    // preset and settings: names bold white, the rest grey, and a chip. A closest-PortWatch run
    // (owner, 2026-12-04): "PortWatch (closest)", an amber "Not exact" badge and the mismatches in
    // one short amber line instead of the settings words
    let closest = crate::portwatch::report_mismatches(rep);
    let preset = match &closest {
        Some(_) => crate::portwatch::CLOSEST_LABEL.to_string(),
        None => s(rep, "/run/preset/name").or(s(rep, "/run/preset/id")).unwrap_or("unknown").to_string(),
    };
    let (bits, chip) = settings_bits(rep);
    let chip = if closest.is_some() { None } else { chip };
    let y1 = cy + 201.0;
    let mut x = lx;
    let segs: Vec<(String, u8)> = vec![
        ("Preset: ".into(), 0), (preset, 1),
        (if bits.len() > 1 && closest.is_none() { format!("  \u{00b7}  {}", bits[1]) } else { String::new() }, 0),
    ];
    for (t, bold) in &segs {
        if t.is_empty() {
            continue;
        }
        let (font, col) = if *bold == 1 { (b, WHITE) } else { (r, GREY) };
        let w = c.text(font, 11.5, x, y1, t, solid(col), 0.0);
        if *bold == 1 {
            c.rounded_rect(x, y1 + 3.0, w, 1.0, 0.5, Paint::Solid(Rgba::hex(WHITE).a(0.35)));
        }
        x += w;
    }
    if let Some(chip) = chip {
        let tw = c.measure(b, 8.5, &chip, 0.2);
        let px = x + 10.0;
        c.rounded_rect(px, y1 - 11.5, tw + 12.0, 16.0, 5.0, Paint::Solid(Rgba::hex(0xffffff).a(0.09)));
        c.text(b, 8.5, px + 6.0, y1 - 0.5, &chip, solid(WHITE), 0.2);
    }
    if let Some(ms) = &closest {
        let bx = x + 10.0;
        let bw = not_exact_badge(&mut c, &fonts, bx, y1);
        let line = crate::portwatch::short_line(ms);
        let (ls, lt) = c.fit(md, 10.5, 7.5, &line, 0.0, rx - bx - bw - 10.0);
        c.text(md, ls, bx + bw + 10.0, y1 - 0.5, &lt, solid(AMBER), 0.0);
    }
    // the machine (GPU with its VRAM, CPU) and the bottleneck; then the frame-time numbers and
    // the game process's paging (amber when high); the PC's RAM on its own line
    let mut mach = vec![];
    if let Some(g) = &d.gpu {
        mach.push(g.clone());
    }
    if let Some(cpu) = s(rep, "/system/cpu/model") {
        mach.push(short_cpu(cpu));
    }
    if let Some(bn) = &d.bottleneck {
        mach.push(bn.text.clone());
    }
    let (sz, t) = c.fit(r, 10.5, 8.5, &mach.join("  \u{00b7}  "), 0.0, rx - lx);
    c.text(r, sz, lx, cy + 220.0, &t, solid(GREY), 0.0);
    let ft = &rep["run_summary"]["frame_time"];
    let mut timing = vec![];
    if let (Some(m), Some(p)) = (f(ft, "/median_ms"), f(ft, "/p95_ms")) {
        timing.push(format!("frame time {m:.1} ms median, {p:.1} ms p95"));
    }
    if let Some(l) = f(ft, "/low_1pct_fps") {
        timing.push(format!("1 % low {l:.1} fps"));
    }
    // the run's row leaves the streaming shots out (they are measured on their own): said here
    if !timing.is_empty() && crate::report::excludes_streaming(rep) {
        timing.push(crate::report::EXCLUDING_STREAMING.to_string());
    }
    let sep = "  \u{00b7}  ";
    let first = timing.join(sep);
    let page = d.paging.as_ref().map(|p| (if first.is_empty() { p.text.clone() } else { format!("{sep}{}", p.text) }, p.high));
    let full = format!("{first}{}", page.as_ref().map(|p| p.0.as_str()).unwrap_or(""));
    let (sz, _) = c.fit(r, 10.5, 8.5, &full, 0.0, rx - lx);
    let w0 = if first.is_empty() { 0.0 } else { c.text(r, sz, lx, cy + 236.0, &first, solid(GREY), 0.0) };
    if let Some((pt, high)) = page {
        c.text(r, sz, lx + w0, cy + 236.0, &pt, solid(if high { AMBER } else { GREY }), 0.0);
    }
    // the PC's available RAM (host context, never the game's usage): amber when it ran low
    if let Some(pc) = &d.pc_ram {
        let (col, extra) = if pc.low { (AMBER, "  \u{00b7}  low: explains hitches and paging") } else { (GREY, "") };
        let (sz, t) = c.fit(r, 10.0, 8.0, &format!("{}{extra}", pc.text), 0.0, rx - lx);
        c.text(r, sz, lx, cy + 252.0, &t, solid(col), 0.0);
    }

    // where the frame times came from; "(run as administrator)" only when Bench ran elevated and they are
    // its present events, nothing about elevation otherwise (owner, 2026-12-04)
    // what the run started with despite it (owner, 2026-12-04: "Yes, warnings"), amber, first on
    // that line: "camera not pinned: not comparable to pinned runs", the settings skipped, PortWatch
    // not matched
    let warn = crate::report::start_warning_words(rep).join("  \u{00b7}  ");
    let line = crate::report::frame_time_card_line(rep).unwrap_or_default();
    if !warn.is_empty() || !line.is_empty() {
        let sep = if warn.is_empty() || line.is_empty() { "" } else { "  \u{00b7}  " };
        let (sz, _) = c.fit(r, 10.0, 8.0, &format!("{warn}{sep}{line}"), 0.0, rx - lx);
        let mut x = lx;
        if !warn.is_empty() {
            let (ws, wt) = c.fit(r, sz, 7.0, &format!("{warn}{sep}"), 0.0, rx - lx);
            x += c.text(r, ws, x, cy + 268.0, &wt, solid(AMBER), 0.0);
        }
        if !line.is_empty() && x < rx - 40.0 {
            let (ls, lt) = c.fit(r, sz, 7.0, &line, 0.0, rx - x);
            c.text(r, ls, x, cy + 268.0, &lt, solid(GREY), 0.0);
        }
    }

    // stat tiles (right of the number): score, average fps, load to world, and the game's RAM
    let tiles: Vec<(String, String)> = vec![
        (d.total.map(|t| t.to_string()).unwrap_or_else(|| "\u{2013}".into()), "Score".into()),
        (sc["mean_fps"].as_f64().map(|v| format!("{v:.1}")).unwrap_or_else(|| "\u{2013}".into()), "Average fps".into()),
        (load_to_world_s(rep).map(|v| format!("{v:.0} s")).unwrap_or_else(|| "\u{2013}".into()), "Load to world".into()),
    ];
    let (tw, rw, th, gap) = (92.0, 250.0, 78.0, 7.0);
    let tx0 = rx - 3.0 * tw - rw - 3.0 * gap;
    let ty = cy + 56.0;
    for (i, (v, l)) in tiles.iter().enumerate() {
        let x = tx0 + i as f32 * (tw + gap);
        c.rounded_rect(x, ty, tw, th, 12.0, Paint::Solid(tile));
        let (vs, vt) = c.fit(dp, 21.0, 12.0, v, -0.6, tw - 20.0);
        c.text(dp, vs, x + 12.0, ty + 38.0, &vt, solid(WHITE), -0.6);
        let (ls, lt) = c.fit(r, 9.5, 7.5, l, 0.0, tw - 20.0);
        c.text(r, ls, x + 12.0, ty + 58.0, &lt, solid(GREY), 0.0);
        // the score tile when the frame rate was not measured: "\u{2013}", "not enough measured"
        if i == 0 && d.withheld {
            let (ns, nt) = c.fit(r, 8.0, 6.5, crate::score::NOT_ENOUGH, 0.0, tw - 20.0);
            c.text(r, ns, x + 12.0, ty + 70.0, &nt, solid(DIM), 0.0);
        }
    }
    // Game RAM: the exact game process (its private commit median, big: the backing it holds, a
    // guarantee and not residency), with its working set, private working set and dedicated VRAM
    // (median / peak) underneath; never the PC's free RAM.
    {
        let x = tx0 + 3.0 * (tw + gap);
        c.rounded_rect(x, ty, rw, th, 12.0, Paint::Solid(tile));
        let iw = rw - 24.0;
        match &d.game_ram {
            Some(g) => {
                let (vs, vt) = c.fit(dp, 21.0, 12.0, &g.value, -0.6, iw);
                c.text(dp, vs, x + 12.0, ty + 28.0, &vt, solid(if g.commit_median.is_some() || g.ws_median.is_some() || g.private_ws_median.is_some() { WHITE } else { DIM }), -0.6);
                let lab = match (g.commit_median, g.commit_peak) {
                    (Some(_), Some(p)) => format!("RAM committed \u{00b7} game process \u{00b7} peak {p:.1}"),
                    (Some(_), None) => "RAM committed \u{00b7} game process".to_string(),
                    _ => "RAM in use \u{00b7} game process".to_string(),
                };
                let (ls, lt) = c.fit(r, 9.5, 7.5, &lab, 0.0, iw);
                c.text(r, ls, x + 12.0, ty + 43.0, &lt, solid(GREY), 0.0);
                let pair = |a: Option<f64>, b: Option<f64>| match (a, b) {
                    (Some(a), Some(b)) => format!("{a:.1} / {b:.1}"),
                    (Some(a), None) | (None, Some(a)) => format!("{a:.1}"),
                    _ => "not measured".into(),
                };
                let l1 = format!("In RAM now {}  \u{00b7}  private {} GiB", pair(g.ws_median, g.ws_peak), pair(g.private_ws_median, g.private_ws_peak));
                let l2 = format!("Dedicated VRAM {} GiB  (median / peak)", pair(g.vram_median, g.vram_peak));
                let (s1, t1) = c.fit(r, 8.5, 7.0, &l1, 0.0, iw);
                c.text(r, s1, x + 12.0, ty + 57.0, &t1, solid(GREY), 0.0);
                let (s2, t2) = c.fit(r, 8.5, 7.0, &l2, 0.0, iw);
                c.text(r, s2, x + 12.0, ty + 69.0, &t2, solid(GREY), 0.0);
            }
            None => {
                c.text(dp, 15.0, x + 12.0, ty + 34.0, "not measured", solid(DIM), 0.0);
                c.text(r, 9.5, x + 12.0, ty + 54.0, "RAM committed \u{00b7} game process", solid(GREY), 0.0);
            }
        }
    }
    // partial / provisional: muted pills under the tiles
    let mut pills = vec![];
    if d.provisional {
        pills.push("PROVISIONAL".to_string());
    }
    if d.dropped > 0 {
        // an invalid shot drops only that shot (owner, 2026-12-04): the run stays valid
        pills.push(format!("{} SHOT{} DROPPED", d.dropped, if d.dropped == 1 { "" } else { "S" }));
    }
    if d.partial {
        let ns: Vec<String> = sc["not_scored_parts"].as_array().into_iter().flatten().filter_map(|v| v.as_str()).map(|v| v.replace('_', " ").to_uppercase()).collect();
        pills.push(format!("PARTIAL \u{00b7} {} NOT MEASURED", ns.join(", ")));
    }
    let mut px = rx;
    for p in pills.iter().rev() {
        let (ps, pt) = c.fit(md, 8.0, 6.5, p, 0.6, 300.0);
        let pw = c.measure(md, ps, &pt, 0.6) + 16.0;
        px -= pw;
        let y = ty + th + 8.0;
        c.rounded_rect(px, y, pw, 16.0, 8.0, Paint::Solid(Rgba::hex(0xffffff).a(0.06)));
        c.rounded_border(px, y, pw, 16.0, 8.0, 1.0, Rgba::hex(0xffffff).a(0.12));
        c.text(md, ps, px + 8.0, y + 11.3, &pt, solid(GREY), 0.6);
        px -= 6.0;
    }

    // the playable bar: fps milestones as segments, the run's fill, a callout with a connector
    let fps = sc["mean_fps"].as_f64();
    let maxf = bar_max_fps(fps.unwrap_or(0.0));
    let (bx, by, bw) = (lx, cy + bar_y, rx - lx);
    c.rounded_rect(bx, by, bw, bh, bh / 2.0, Paint::Solid(Rgba::hex(TRACK)));
    let mut miles: Vec<f64> = vec![10.0, 20.0, 30.0, 45.0, 60.0];
    let mut m = 90.0;
    while m <= maxf + 0.1 {
        miles.push(m);
        m += 30.0;
    }
    // every milestone up to the bar's end (the end itself included)
    let miles: Vec<f64> = miles.into_iter().filter(|m| *m <= maxf + 0.1).collect();
    let fill_end = fps.map(|v| bx + (bw * (v / maxf) as f32).clamp(bh, bw));
    if let Some(fe) = fill_end {
        // teal at the start, blue at the fill's end (as the reference)
        c.rounded_rect(bx, by, fe - bx, bh, bh / 2.0, grad(bx, fe.max(bx + bw * 0.3)));
    }
    // a tick at each milestone: a gap through the bar and a short mark under it
    for mf in miles.iter().filter(|m| **m < maxf - 0.1) {
        let mx = bx + bw * (*mf / maxf) as f32;
        let inside = fill_end.is_some_and(|fe| mx < fe - 2.0);
        c.rounded_rect(mx - 0.75, by, 1.5, bh, 0.0, Paint::Solid(if inside { Rgba::hex(CARD) } else { Rgba::hex(0xffffff).a(0.16) }));
        c.rounded_rect(mx - 0.6, by + bh + 2.0, 1.2, 4.0, 0.6, Paint::Solid(Rgba::hex(GREY)));
    }
    if let Some(fe) = fill_end {
        let label = format!("{} \u{00b7} {:.1} %", layer_head, d.playable_pct.unwrap_or(0.0));
        let (ls, lt) = c.fit(md, 9.0, 7.5, &label, 0.2, 300.0);
        let lw = c.measure(md, ls, &lt, 0.2) + 16.0;
        let (pyy, ph) = (by - 40.0, 17.0);
        let lx0 = (fe - lw / 2.0 + 20.0).clamp(bx, bx + bw - lw);
        c.rounded_rect(lx0, pyy, lw, ph, 8.5, Paint::Solid(Rgba::hex(TILE)));
        c.rounded_border(lx0, pyy, lw, ph, 8.5, 1.0, Rgba::hex(0xffffff).a(0.12));
        c.text(md, ls, lx0 + 8.0, pyy + 12.0, &lt, solid(WHITE), 0.2);
        // the connector: from under the pill down to the fill's end
        let (sx, sy) = (lx0 + lw / 2.0, pyy + ph);
        let (ex, ey) = (fe - 2.0, by + 2.0);
        c.curve([(sx, sy), (sx, sy + 10.0), (ex, ey - 12.0), (ex, ey)], 1.2, Rgba::hex(BLUE));
        c.circle(sx, sy + 0.5, 2.0, solid(BLUE));
        c.circle(ex, ey, 2.2, solid(BLUE));
    }
    // milestone labels on one row: the % (teal) over the fps (white, with a blue dot), centred on
    // the tick; the font shrinks rather than staggering when two would touch
    let label_w = |c: &Canvas, size: f32, mf: f64| {
        let pct = format!("{:.0} %", mf / score::PLAYABLE_FPS * 100.0);
        c.measure(b, size, &format!("{mf:.0} fps"), 0.0).max(c.measure(b, size, &pct, 0.0)) + 9.0
    };
    let centre = |mf: f64| bx + bw * (mf / maxf) as f32;
    let mut size = 9.5;
    while size > 7.0 && miles.windows(2).any(|w| centre(w[1]) - centre(w[0]) < (label_w(&c, size, w[0]) + label_w(&c, size, w[1])) / 2.0 + 6.0) {
        size -= 0.5;
    }
    for mf in &miles {
        let pct = format!("{:.0} %", mf / score::PLAYABLE_FPS * 100.0);
        let fl = format!("{mf:.0} fps");
        let (pw, fw) = (c.measure(b, size - 0.5, &pct, 0.0), c.measure(b, size, &fl, 0.0) + 9.0);
        let mx = centre(*mf);
        let gw = pw.max(fw);
        let left = (mx - gw / 2.0).clamp(bx, bx + bw - gw);
        let mid = left + gw / 2.0;
        let end = *mf >= maxf - 0.1;
        c.text(b, size - 0.5, mid - pw / 2.0, by + bh + 17.0, &pct, solid(if end { GREY } else { TEAL }), 0.0);
        let fx = mid - fw / 2.0;
        if end {
            c.rounded_border(fx, by + bh + 26.0, 4.8, 4.8, 2.4, 1.0, Rgba::hex(BLUE));
        } else {
            c.circle(fx + 2.4, by + bh + 28.4, 2.4, solid(BLUE));
        }
        c.text(b, size, fx + 9.0, by + bh + 32.0, &fl, solid(WHITE), 0.0);
    }

    // the per-shot strip: a thumbnail, the name and the average fps of every shot, in run order
    if let Some(t) = &strip {
        t.draw(&mut c, &fonts, shots, lx, cy + strip_y, tile);
    }
    // a layout preview (not a result): a chip in the header and a band across the strip
    if let Some(lp) = rep.get("layout_preview") {
        let label = lp["label"].as_str().unwrap_or("LAYOUT PREVIEW \u{00b7} NOT A RESULT");
        let note = lp["note"].as_str().unwrap_or("");
        let lw = c.measure(b, 9.5, label, 0.8) + 20.0;
        c.rounded_rect(rx - lw, cy + 24.0, lw, 20.0, 10.0, Paint::Solid(Rgba::hex(AMBER)));
        c.text(b, 9.5, rx - lw + 10.0, cy + 38.0, label, solid(0x111318), 0.8);
        if !note.is_empty() {
            let nw = c.measure(md, 9.0, note, 0.2);
            c.text(md, 9.0, rx - lw - nw - 10.0, cy + 38.0, note, solid(AMBER), 0.2);
        }
        if let Some(t) = &strip {
            let (sy, sh) = (cy + strip_y, t.height());
            let bandh = 30.0;
            let by0 = sy + sh / 2.0 - bandh / 2.0;
            c.rounded_rect(lx, by0, rx - lx, bandh, 8.0, Paint::Solid(Rgba::hex(BG).a(0.78)));
            c.rounded_border(lx, by0, rx - lx, bandh, 8.0, 1.0, Rgba::hex(AMBER).a(0.9));
            let tw = c.measure(dp, 15.0, label, 1.5);
            c.text(dp, 15.0, lx + (rx - lx - tw) / 2.0, by0 + 21.0, label, solid(AMBER), 1.5);
        }
    }
    // the score parts, a row of small tiles
    let parts = &d.parts;
    let n = parts.len().max(1) as f32;
    let (py, ph, pg) = (cy + parts_y, 62.0, 7.0);
    let pw = (rx - lx - (n - 1.0) * pg) / n;
    for (i, p) in parts.iter().enumerate() {
        let x = lx + i as f32 * (pw + pg);
        c.rounded_rect(x, py, pw, ph, 12.0, Paint::Solid(tile));
        // the part's name, and its judge word (coloured, top right) instead of the weight
        let label = p.label.split(" (").next().unwrap_or(&p.label).to_uppercase();
        let judged = p.points.map(score::judge);
        let jw = judged.map(|(w, _)| c.measure(b, 8.0, w, 0.6) + 8.0).unwrap_or(0.0);
        let (ls, lt) = c.fit(md, 8.0, 6.5, &label, 0.6, pw - 24.0 - jw);
        c.text(md, ls, x + 12.0, py + 17.0, &lt, solid(GREY), 0.6);
        if let Some((w, col)) = judged {
            let ww = c.measure(b, 8.0, w, 0.6);
            c.text(b, 8.0, x + pw - 12.0 - ww, py + 17.0, w, solid(col), 0.6);
        }
        match p.points {
            Some(v) => {
                let vt = format!("{}", v.round() as i64);
                let vw = c.text(dp, 18.0, x + 12.0, py + 40.0, &vt, solid(WHITE), -0.5);
                c.text(r, 9.0, x + 16.0 + vw, py + 40.0, "points", solid(GREY), 0.0);
                // 0..2000 points, the 1000 reference marked; the bar in the judge's colour
                let (mx, my, mw) = (x + 12.0, py + 49.0, pw - 24.0);
                c.rounded_rect(mx, my, mw, 4.0, 2.0, Paint::Solid(Rgba::hex(TRACK)));
                let fw = (mw * (v / 2000.0).min(1.0) as f32).max(4.0);
                c.rounded_rect(mx, my, fw, 4.0, 2.0, Paint::Solid(Rgba::hex(score::judge(v).1)));
                c.rounded_rect(mx + mw / 2.0 - 0.5, my - 2.0, 1.0, 8.0, 0.5, Paint::Solid(Rgba::hex(0xffffff).a(0.5)));
            }
            None => {
                c.text(dp, 13.0, x + 12.0, py + 40.0, "not measured", solid(DIM), 0.0);
            }
        }
    }

    // the badge legend: each visible badge as drawn on the shots, with a plain-words meaning
    if !legend.is_empty() {
        let ly = cy + parts_y + 62.0 + 16.0;
        c.text(md, 7.5, lx, ly + 6.0, "WHAT THE BADGES ON THE SHOTS MEAN", solid(DIM), 0.7);
        let col_w = legend.iter().map(|(l, _)| c.measure(b, 7.0, l, if *l == INVALID { 0.3 } else { 0.6 }) + 10.0).fold(0.0f32, f32::max);
        for (i, (label, meaning)) in legend.iter().enumerate() {
            let ry = ly + LEGEND_HEAD - 4.0 + i as f32 * LEGEND_ROW;
            chip_draw(&mut c, &fonts, lx, ry, label, chip_colour(label));
            let (ms, mt) = c.fit(r, 9.0, 7.0, meaning, 0.0, rx - lx - col_w - 10.0);
            c.text(r, ms, lx + col_w + 10.0, ry + 8.6, &mt, solid(GREY), 0.0);
        }
    }
    // footer: settings bold-ish, the rest grey
    let mut first = bits.clone();
    match rep.pointer("/run/settings/resolved/framegen").and_then(Value::as_str) {
        Some("off") => first.push("no frame generation".into()),
        Some(v) => first.push(format!("frame generation {v}")),
        None => {}
    }
    let first = first.join(" \u{00b7} ");
    let mut rest = vec![];
    if let Some(dt) = s(rep, "/run/started_utc") {
        rest.push(format!("{} UTC", dt.get(..16).unwrap_or(dt).replace('T', " ")));
    }
    rest.push(tool.to_string());
    if let Some(id) = s(rep, "/run/run_id") {
        rest.push(format!("run {id}"));
    }
    rest.push(format!("{}: 1000 points = 30 fps reference", score::VERSION));
    let fy = cy + foot_y;
    let w0 = if first.is_empty() { 0.0 } else { c.text(b, 9.5, lx, fy, &first, solid(0xd2d6e0), 0.0) + 14.0 };
    let (fs, ftxt) = c.fit(r, 9.5, 7.0, &rest.join("  \u{00b7}  "), 0.0, rx - lx - w0);
    c.text(r, fs, lx + w0, fy, &ftxt, solid(DIM), 0.0);
    c.to_png()
}

/// The amber "Not exact" badge after the preset's name (baseline `y`); returns its width.
fn not_exact_badge(c: &mut Canvas, fonts: &Fonts, x: f32, y: f32) -> f32 {
    let label = crate::portwatch::NOT_EXACT;
    let w = c.measure(&fonts.bold, 9.0, label, 0.3) + 16.0;
    c.rounded_rect(x, y - 12.5, w, 17.0, 8.5, Paint::Solid(Rgba::hex(AMBER)));
    c.text(&fonts.bold, 9.0, x + 8.0, y - 0.6, label, Paint::Solid(Rgba::hex(0x111318)), 0.3);
    w
}

/// The teal chip of a shot-set run after the eyebrow (baseline `y`): "Short run · 4 of 10 scenes";
/// returns its width.
fn shot_set_chip(c: &mut Canvas, fonts: &Fonts, x: f32, y: f32, words: &str) -> f32 {
    let w = c.measure(&fonts.bold, 9.5, words, 0.3) + 16.0;
    c.rounded_rect(x, y - 12.5, w, 17.0, 8.5, Paint::Solid(Rgba::hex(TEAL)));
    c.text(&fonts.bold, 9.5, x + 8.0, y - 0.6, words, Paint::Solid(Rgba::hex(0x111318)), 0.3);
    w
}

/// The card's fill: the dark slate with a faint diagonal violet tint (top-left to bottom-right).
fn card_paint(x: f32, y: f32, w: f32, h: f32, alpha: f32) -> Paint {
    Paint::Linear { x0: x, y0: y, x1: x + w, y1: y + h, c0: Rgba::hex(CARD_TL).a(alpha), c1: Rgba::hex(CARD_BR).a(alpha) }
}

/// Badge opacity over the shot's picture (owner, 2026-12-04: half transparent): the fill lets the
/// picture show through; the text stays opaque with a thin outline and a soft shadow for legibility.
pub const CHIP_ALPHA: f32 = 0.55;
const LEGEND_HEAD: f32 = 16.0;
const LEGEND_ROW: f32 = 15.0;

/// Draws one badge (12 units high) at (x, y); returns its width.
fn chip_draw(c: &mut Canvas, fonts: &Fonts, x: f32, y: f32, label: &str, colour: u32) -> f32 {
    let sp = if label == INVALID { 0.3 } else { 0.6 };
    let cw = c.measure(&fonts.bold, 7.0, label, sp) + 10.0;
    c.rounded_rect(x, y, cw, 12.0, 6.0, Paint::Solid(Rgba::hex(BG).a(0.3)));
    c.rounded_rect(x, y, cw, 12.0, 6.0, Paint::Solid(Rgba::hex(colour).a(CHIP_ALPHA)));
    c.rounded_border(x, y, cw, 12.0, 6.0, 0.8, Rgba::hex(colour).a(0.95));
    c.text(&fonts.bold, 7.0, x + 5.0 + 0.5, y + 8.9, label, Paint::Solid(Rgba::hex(BG).a(0.8)), sp);
    c.text(&fonts.bold, 7.0, x + 5.0, y + 8.4, label, Paint::Solid(Rgba::hex(WHITE)), sp);
    cw
}

fn chip_colour(label: &str) -> u32 {
    if label == INVALID { RED } else { AMBER }
}

/// The red badge of a shot left out of the score (owner, 2026-12-04: "Invalid", one word).
pub const INVALID: &str = "Invalid";

/// Why a shot was left out of the score, in plain words, for one invalidating flag.
pub fn invalid_reason(code: &str) -> String {
    match code {
        "SHOT_NOT_READY" => "scene not ready".into(),
        "CAMERA_PATH_UNAVAILABLE" => "camera path missing".into(),
        "CAMERA_OVERRIDDEN" => "camera moved".into(),
        "FOCUS_UNAVAILABLE" => "window lost focus".into(),
        "IMAGE_SOFTENED" => "image softened".into(),
        "NOT_MEASURED" => "not measured".into(),
        other => other.to_lowercase().replace('_', " "),
    }
}

/// A dropped shot's reasons: its invalid-severity flags (the report's `validity.dropped_shots`,
/// else its own flags whose run-level severity is invalid), at most two, then "+N".
fn invalid_reasons(rep: &Value, shot: &Value) -> String {
    let id = shot["id"].as_str().unwrap_or("");
    let invalid_codes: Vec<&str> = rep.pointer("/validity/flags").and_then(Value::as_array).into_iter().flatten()
        .filter(|f| f["severity"] == "invalid").filter_map(|f| f["code"].as_str()).collect();
    let mut codes: Vec<String> = rep.pointer("/validity/dropped_shots").and_then(Value::as_array).into_iter().flatten()
        .filter(|d| d["id"] == id).flat_map(|d| d["codes"].as_array().cloned().unwrap_or_default())
        .filter_map(|c| c.as_str().map(String::from)).collect();
    if codes.is_empty() {
        codes = shot["flags"].as_array().into_iter().flatten()
            .filter_map(|f| f.as_str().or(f["code"].as_str()))
            .filter(|c| invalid_codes.contains(c)).map(String::from).collect();
    }
    codes.dedup();
    if codes.is_empty() && f(shot, "/frame_time/mean_fps").is_none() {
        codes.push("NOT_MEASURED".into());
    }
    let mut words: Vec<String> = codes.iter().take(2).map(|c| invalid_reason(c)).collect();
    if codes.len() > 2 {
        words.push(format!("+{}", codes.len() - 2));
    }
    words.join(", ")
}

/// The plain-words meaning of a badge (from the flag table in DESIGN.md).
pub fn chip_meaning(label: &str) -> &'static str {
    match label {
        "STALL" => "a frame of 2 s or more inside the measured window; counted in the shot's numbers",
        "STREAMING" => "the world was still loading when the shot started",
        "INPUT" => "keyboard, mouse or controller input reached the game during the shot",
        INVALID => "the shot was dropped from the score",
        _ => "",
    }
}

/// The badge legend of a report: the badges visible on its shots (see `Strip::legend`).
pub fn legend_of(rep: &Value) -> Vec<(&'static str, String)> {
    Strip::of(rep).map(|t| t.legend()).unwrap_or_default()
}

/// The per-shot strip's layout: one tile per shot, in run order, in one to three rows.
struct Strip {
    shots: Vec<StripShot>,
    rows: usize,
    cols: usize,
    /// a layout preview (`layout_preview` in the report): no fps, a hero chip
    preview: bool,
}

struct StripShot {
    id: String,
    name: String,
    fps: Option<f64>,
    valid: bool,
    /// why an invalid shot was left out, in plain words (the legend's Invalid line)
    reasons: String,
    hero: bool,
    /// small amber warning chips on the thumbnail (INPUT, STREAMING, STALL; [`shot_chips`])
    chips: Vec<&'static str>,
}

const STRIP_W: f32 = 828.0; // the card's inner width
const STRIP_GAP: f32 = 6.0;
const STRIP_TEXT_H: f32 = 42.0;
const RED: u32 = 0xef4444;

/// The colour of an fps on the playable scale: red under 20, amber 20 to 30, teal 30 and up.
fn fps_colour(fps: f64) -> u32 {
    if fps < 20.0 { RED } else if fps < 30.0 { AMBER } else { TEAL }
}

impl Strip {
    fn of(rep: &Value) -> Option<Strip> {
        // a layout preview may bring its own shot list (the header keeps the report's numbers)
        let list = rep.pointer("/layout_preview/shots").or_else(|| rep.get("shots"));
        let shots: Vec<StripShot> = list.and_then(Value::as_array).into_iter().flatten().map(|s| StripShot {
            id: s["id"].as_str().unwrap_or("").to_string(),
            name: s["title"].as_str().filter(|t| !t.is_empty()).or(s["id"].as_str()).unwrap_or("shot").to_string(),
            fps: f(s, "/frame_time/mean_fps"),
            valid: s["valid"] == true,
            reasons: if s["valid"] == true { String::new() } else { invalid_reasons(rep, s) },
            hero: is_hero(s),
            chips: shot_chips(s),
        }).collect();
        if shots.is_empty() {
            return None;
        }
        // 10-12 shots: two rows of 5-6; 16: two rows of 8
        let rows = shots.len().div_ceil(8).clamp(1, 3);
        let cols = shots.len().div_ceil(rows);
        Some(Strip { shots, rows, cols, preview: rep.get("layout_preview").is_some() })
    }

    /// The legend: only the badges that appear on this card (deduplicated, in a fixed order:
    /// INPUT, STREAMING, STALL, Invalid), each with its meaning. The Invalid line names each
    /// dropped shot and why (owner, 2026-12-04): "the shot was dropped from the score — City
    /// centre intersection: scene not ready; Swamp: camera moved". Empty when none is shown.
    fn legend(&self) -> Vec<(&'static str, String)> {
        if self.preview {
            return vec![];
        }
        ["INPUT", "STREAMING", "STALL", INVALID].into_iter()
            .filter(|k| self.shots.iter().any(|s| if *k == INVALID { !s.valid } else { s.chips.contains(k) }))
            .map(|k| {
                let mut m = chip_meaning(k).to_string();
                if k == INVALID {
                    let why: Vec<String> = self.shots.iter().filter(|s| !s.valid && !s.reasons.is_empty())
                        .map(|s| format!("{}: {}", s.name, s.reasons)).collect();
                    if !why.is_empty() {
                        m = format!("{m} \u{2014} {}", why.join("; "));
                    }
                }
                (k, m)
            }).collect()
    }

    fn tile_w(&self) -> f32 {
        (STRIP_W - (self.cols as f32 - 1.0) * STRIP_GAP) / self.cols as f32
    }

    fn thumb_h(&self) -> f32 {
        (self.tile_w() * 9.0 / 16.0).min(76.0)
    }

    fn tile_h(&self) -> f32 {
        self.thumb_h() + STRIP_TEXT_H
    }

    fn height(&self) -> f32 {
        self.rows as f32 * self.tile_h() + (self.rows as f32 - 1.0) * STRIP_GAP
    }

    fn draw(&self, c: &mut Canvas, fonts: &Fonts, stills: &[(String, Rgb)], x0: f32, y0: f32, tile: Rgba) {
        let (tw, th, ih) = (self.tile_w(), self.tile_h(), self.thumb_h());
        for (i, sh) in self.shots.iter().enumerate() {
            let (row, col) = (i / self.cols, i % self.cols);
            let (x, y) = (x0 + col as f32 * (tw + STRIP_GAP), y0 + row as f32 * (th + STRIP_GAP));
            c.rounded_rect(x, y, tw, th, 8.0, Paint::Solid(tile));
            // the still, rounded; a dark placeholder without one
            match stills.iter().find(|(id, _)| *id == sh.id) {
                Some((_, img)) => c.image_cover_clip(img, x, y, tw, ih, 0.0, 0.0, (x, y, tw, ih, 8.0)),
                None => {
                    c.rounded_rect(x, y, tw, ih, 8.0, Paint::Solid(Rgba::hex(TRACK)));
                    let (ns, nt) = c.fit(&fonts.regular, 7.0, 6.0, "no still", 0.0, tw - 12.0);
                    let nw = c.measure(&fonts.regular, ns, &nt, 0.0);
                    c.text(&fonts.regular, ns, x + (tw - nw) / 2.0, y + ih / 2.0 + 2.5, &nt, Paint::Solid(Rgba::hex(DIM)), 0.0);
                }
            }
            // name (grey) and the average fps (big, white)
            let (ns, nt) = c.fit(&fonts.medium, 8.5, 6.5, &sh.name, 0.0, tw - 14.0);
            c.text(&fonts.medium, ns, x + 7.0, y + ih + 12.0, &nt, Paint::Solid(Rgba::hex(GREY)), 0.0);
            match sh.fps {
                _ if self.preview => {
                    c.text(&fonts.display, 16.0, x + 7.0, y + ih + 30.0, "\u{2014}", Paint::Solid(Rgba::hex(DIM)), 0.0);
                }
                Some(v) => {
                    let vt = format!("{v:.1}");
                    // an invalid shot's fps stays readable but dimmed: it is not counted
                    let vcol = if sh.valid { WHITE } else { GREY };
                    let vw = c.text(&fonts.display, 16.0, x + 7.0, y + ih + 30.0, &vt, Paint::Solid(Rgba::hex(vcol)), -0.4);
                    c.text(&fonts.regular, 8.0, x + 10.0 + vw, y + ih + 30.0, "fps", Paint::Solid(Rgba::hex(GREY)), 0.0);
                    // the playable-scale bar along the bottom
                    c.rounded_rect(x + 7.0, y + th - 5.0, tw - 14.0, 2.5, 1.25, Paint::Solid(Rgba::hex(fps_colour(v))));
                }
                None => {
                    c.text(&fonts.regular, 9.0, x + 7.0, y + ih + 29.0, "not measured", Paint::Solid(Rgba::hex(DIM)), 0.0);
                }
            }
            if self.preview && sh.hero {
                let cw = c.measure(&fonts.bold, 7.0, "HERO", 0.6) + 10.0;
                c.rounded_rect(x + 5.0, y + ih - 17.0, cw, 12.0, 6.0, Paint::Solid(Rgba::hex(BLUE).a(0.92)));
                c.text(&fonts.bold, 7.0, x + 10.0, y + ih - 8.4, "HERO", Paint::Solid(Rgba::hex(WHITE)), 0.6);
            }
            if !self.preview {
                // warnings only (the shot stays in the score): small amber chips, left to right
                let mut cx = x + 5.0;
                for chip in &sh.chips {
                    let cw = chip_draw(c, fonts, cx, y + ih - 17.0, chip, AMBER);
                    cx += cw + 4.0;
                }
            }
            if !sh.valid && !self.preview {
                // dimmed, with the red Invalid chip (the reason is in the legend)
                c.rounded_rect(x, y, tw, th, 8.0, Paint::Solid(Rgba::hex(BG).a(0.45)));
                chip_draw(c, fonts, x + 5.0, y + 5.0, INVALID, RED);
            }
        }
    }
}

/// The small amber warning chips of a shot (the card's thumbnails, the HTML report, the results
/// screen): INPUT for USER_INPUT_DURING_SHOT, STREAMING for STREAM_NOT_SETTLED, STALL for LONG_STALL
/// (a frame of 2 s or more in the shot). HUD_VISIBLE and the idle camera's flags never get one
/// (owner, 2026-12-04: "no HUD badge"); they stay in the report's flag list.
pub fn shot_chips(shot: &Value) -> Vec<&'static str> {
    let has = |code: &str| shot["flags"].as_array().into_iter().flatten().any(|f| f == code || f["code"] == code);
    [("USER_INPUT_DURING_SHOT", "INPUT"), ("STREAM_NOT_SETTLED", "STREAMING"), ("LONG_STALL", "STALL")].into_iter().filter(|(c, _)| has(c)).map(|(_, l)| l).collect()
}

/// The user's input reached the game during this shot (its USER_INPUT_DURING_SHOT flag).
pub fn had_input(shot: &Value) -> bool {
    shot["flags"].as_array().into_iter().flatten().any(|f| f == "USER_INPUT_DURING_SHOT")
}

/// The world had not finished streaming in when this shot began (its STREAM_NOT_SETTLED flag).
pub fn not_streamed(shot: &Value) -> bool {
    shot["flags"].as_array().into_iter().flatten().any(|f| f == "STREAM_NOT_SETTLED")
}

/// A shot marked as the result image's backdrop: `"hero"` in its `tags` (or `hero: true`).
pub fn is_hero(shot: &Value) -> bool {
    shot["hero"] == true || shot["tags"].as_array().into_iter().flatten().any(|t| t == "hero")
}

/// The stills that may be the result image's backdrop, best first, as (path relative to the
/// folder holding `stills/`, hero): hero shots first, then valid outdoor shots (none flagged as
/// left out of the score), then any valid shot's still. [`pick_backdrop`] chooses among them.
pub fn backdrop_candidates(rep: &Value) -> Vec<(String, bool)> {
    let stills: Vec<&str> = rep.pointer("/recording/video/stills").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let still_of = |id: &str| stills.iter().find(|p| crate::runfolder::still_shot_id(p).as_deref() == Some(id)).map(|p| p.to_string());
    let shots: Vec<&Value> = rep.get("shots").and_then(Value::as_array).into_iter().flatten().collect();
    // the HUD (a warning since 2026-12-04, still in the score) keeps a still off the backdrop
    let clean = |s: &Value| s["valid"] == true && !score::flag_codes(s).iter().any(|c| score::EXCLUDE_FLAGS.contains(&c.as_str()) || c == "HUD_VISIBLE");
    let mut out: Vec<(String, bool)> = vec![];
    let add = |p: Option<String>, hero: bool, out: &mut Vec<(String, bool)>| {
        if let Some(p) = p {
            if !out.iter().any(|(q, _)| *q == p) {
                out.push((p, hero));
            }
        }
    };
    // the run's hero still (stills.json "hero", as recording.video.hero_still), unless it is only
    // the stills worker's fallback (no hero shot in the path)
    let v = &rep["recording"]["video"];
    if v["hero_fallback"] != true {
        add(v["hero_still"].as_str().map(String::from), true, &mut out);
    }
    for s in shots.iter().filter(|s| is_hero(s) && s["valid"] == true) {
        add(s["id"].as_str().and_then(still_of), true, &mut out);
    }
    for s in shots.iter().filter(|s| s["area"] == "outdoor" && clean(s)) {
        add(s["id"].as_str().and_then(still_of), false, &mut out);
    }
    if out.is_empty() {
        for s in shots.iter().filter(|s| clean(s)) {
            add(s["id"].as_str().and_then(still_of), false, &mut out);
        }
    }
    out
}

/// The backdrop among decoded candidates (hero flag, image): the first hero, else the sharpest.
pub fn pick_backdrop(cands: Vec<(bool, Rgb)>) -> Option<Rgb> {
    if let Some(i) = cands.iter().position(|(h, _)| *h) {
        return cands.into_iter().nth(i).map(|c| c.1);
    }
    cands.into_iter().map(|(_, img)| (crate::canvas::sharpness(&img), img)).max_by(|a, b| a.0.total_cmp(&b.0)).map(|c| c.1)
}

/// The first backdrop candidate (no decoding): see [`backdrop_candidates`].
pub fn backdrop_still(rep: &Value) -> Option<String> {
    backdrop_candidates(rep).into_iter().next().map(|c| c.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_a_1920x1080_png_from_a_bare_report() {
        let png = render(&json!({}), None, &[], "GTAVI-Bench test").unwrap();
        let (w, h, px) = crate::canvas::decode_png_rgba(&png).unwrap();
        assert_eq!(w, W * 2);
        assert!(h >= H * 2);
        // not one flat colour: the card and its text were drawn
        let first = &px[..4];
        assert!(px.chunks_exact(4).any(|p| p != first));
    }

    #[test]
    fn backdrop_prefers_hero_then_clean_outdoor() {
        let rep = json!({
            "recording": {"video": {"stills": ["stills/in.jpg", "stills/out-hud.jpg", "stills/out.jpg", "stills/night.jpg"]}},
            "shots": [
                {"id": "in", "area": "indoor", "valid": true, "flags": []},
                {"id": "out-hud", "area": "outdoor", "valid": true, "flags": ["HUD_VISIBLE"]},
                {"id": "out", "area": "outdoor", "valid": true, "flags": []},
                {"id": "night", "area": "outdoor", "valid": true, "tags": ["hero"]}
            ]});
        let c = backdrop_candidates(&rep);
        assert_eq!(c, vec![("stills/night.jpg".to_string(), true), ("stills/out.jpg".to_string(), false)]);
        // no hero: the sharpest wins
        let flat = Rgb { w: 8, h: 8, px: vec![100; 192] };
        let mut px = vec![0u8; 192];
        for (i, p) in px.chunks_exact_mut(3).enumerate() {
            p.fill(if i % 2 == 0 { 255 } else { 0 });
        }
        let sharp = Rgb { w: 8, h: 8, px };
        assert_eq!(pick_backdrop(vec![(false, flat.clone()), (false, sharp.clone())]).unwrap().px, sharp.px);
        assert_eq!(pick_backdrop(vec![(false, sharp), (true, flat.clone())]).unwrap().px, flat.px);
        assert!(backdrop_candidates(&json!({})).is_empty());
    }

    #[test]
    fn renders_with_a_backdrop_and_ram() {
        let mut px = vec![0u8; 64 * 36 * 3];
        for (i, p) in px.iter_mut().enumerate() {
            *p = (i % 251) as u8;
        }
        let img = Rgb { w: 64, h: 36, px };
        let rep = json!({"run_summary": {"memory": {"private_working_set_gib": {"median": 6.6, "peak": 6.8},
            "private_commit_gib": {"median": 24.5, "peak": 25.0},
            "working_set_gib": {"median": 16.1, "peak": 16.4}}},
            "host_context": {"available_physical_mib": {"median": 524.0}, "available_physical_lowest_mib": 400.0},
            "system": {"ram": {"total_gib": 31.9}}});
        let d = score::display(&rep);
        assert_eq!(d.game_ram.as_ref().unwrap().value, "24.5 GiB");
        assert!(d.game_ram.as_ref().unwrap().detail.contains("private working set 6.6 / 6.8 GiB") && d.game_ram.as_ref().unwrap().detail.starts_with("Private commit 24.5 / 25.0 GiB"));
        assert!(d.pc_ram.as_ref().unwrap().low);
        let png = render(&rep, Some(&img), &[], "GTAVI-Bench test").unwrap();
        assert_eq!(crate::canvas::decode_png_rgba(&png).unwrap().0, W * 2);
    }

    #[test]
    fn strip_grows_the_image() {
        let shots: Vec<Value> = (0..16).map(|i| json!({"id": format!("s{i}"), "title": format!("Shot {i}"), "valid": i != 3,
            "frame_time": {"mean_fps": 10.0 + i as f64 * 2.0}, "time_of_day": {"observed_at_end": "21:0:0"}})).collect();
        let rep = json!({"shots": shots});
        let t = Strip::of(&rep).unwrap();
        assert_eq!((t.rows, t.cols), (2, 8));
        let img = Rgb { w: 32, h: 18, px: vec![90; 32 * 18 * 3] };
        let png = render(&rep, None, &[("s0".into(), img)], "GTAVI-Bench test").unwrap();
        let (w, h, _) = crate::canvas::decode_png_rgba(&png).unwrap();
        assert_eq!(w, W * 2);
        assert!(h > H * 2, "the strip makes the image taller");
        assert_eq!(fps_colour(19.9), RED);
        assert_eq!(fps_colour(25.0), AMBER);
        assert_eq!(fps_colour(30.0), TEAL);
    }

    fn shot(id: &str, valid: bool, flags: &[&str]) -> Value {
        json!({"id": id, "valid": valid, "flags": flags, "frame_time": {"mean_fps": 60.0}})
    }

    #[test]
    fn legend_lists_exactly_the_visible_badges_once_in_stable_order() {
        let rep = json!({"shots": [
            shot("a", true, &["LONG_STALL", "HUD_VISIBLE"]),
            shot("b", false, &["HUD_VISIBLE", "USER_INPUT_DURING_SHOT"]),
            shot("c", true, &["STREAM_NOT_SETTLED", "IDLE_CAMERA_ACTIVE"]),
        ]});
        let kinds: Vec<&str> = legend_of(&rep).into_iter().map(|(k, _)| k).collect();
        assert_eq!(kinds, ["INPUT", "STREAMING", "STALL", "Invalid"]);
        assert!(legend_of(&rep).iter().all(|(_, m)| !m.is_empty()));
        let only_hud = json!({"shots": [shot("a", true, &["HUD_VISIBLE"]), shot("b", true, &["HUD_VISIBLE"])]});
        // no HUD badge (owner, 2026-12-04): HUD_VISIBLE alone gives no legend
        assert!(legend_of(&only_hud).is_empty());
    }

    #[test]
    fn legend_is_absent_without_badges_and_the_card_grows_with_it() {
        let clean = json!({"shots": [shot("a", true, &[]), shot("b", true, &["IDLE_CAMERA_ACTIVE"])]});
        assert!(legend_of(&clean).is_empty());
        let busy = json!({"shots": [shot("a", true, &["HUD_VISIBLE", "LONG_STALL"]), shot("b", true, &[])]});
        let (_, h0, _) = crate::canvas::decode_png_rgba(&render(&clean, None, &[], "t").unwrap()).unwrap();
        let (_, h1, _) = crate::canvas::decode_png_rgba(&render(&busy, None, &[], "t").unwrap()).unwrap();
        assert!(h1 >= h0);
    }

    /// Pixels close to `colour` (within `tol` per channel) in a region (units, 2x density).
    fn count_colour(png: &[u8], colour: u32, region: (f32, f32, f32, f32), tol: i32) -> usize {
        let (w, _h, px) = crate::canvas::decode_png_rgba(png).unwrap();
        let (r, g, b) = (((colour >> 16) & 255) as i32, ((colour >> 8) & 255) as i32, (colour & 255) as i32);
        let (x0, y0, x1, y1) = ((region.0 * SCALE) as u32, (region.1 * SCALE) as u32, (region.2 * SCALE) as u32, (region.3 * SCALE) as u32);
        let mut n = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                let i = ((y * w + x) * 4) as usize;
                if i + 2 < px.len() && (px[i] as i32 - r).abs() <= tol && (px[i + 1] as i32 - g).abs() <= tol && (px[i + 2] as i32 - b).abs() <= tol {
                    n += 1;
                }
            }
        }
        n
    }

    fn closest_report() -> Value {
        json!({"run": {"preset": {"id": "portwatch", "name": "portwatch", "kind": "base", "match": "closest",
            "mismatches": [{"setting": "upscaler", "asked": "DLSS Quality", "used": "FSR Quality", "why": "this port has no DLSS the tool can set"},
                           {"setting": "output_resolution", "asked": "3840x2160", "used": "2560x1440 (desktop)", "why": "the desktop is 2560x1440"}]},
            "settings": {"resolved": {"output_resolution": "2560x1440", "upscaler": "fsr", "upscaler_mode": "quality", "framegen": "off"}}}})
    }

    #[test]
    fn a_closest_portwatch_run_shows_the_not_exact_badge_next_to_the_preset() {
        // the preset line: "Preset: PortWatch (closest)" at y = TOP_BAND + 201, the amber badge after it
        let line = (66.0, TOP_BAND + 186.0, 894.0, TOP_BAND + 206.0);
        let png = render(&closest_report(), None, &[], "t").unwrap();
        let amber = count_colour(&png, AMBER, line, 6);
        assert!(amber > 400, "an amber badge and line on the preset row: {amber} amber pixels");
        // the exact PortWatch: no badge, no amber on that row
        let mut exact = closest_report();
        exact["run"]["preset"].as_object_mut().unwrap().remove("match");
        let png = render(&exact, None, &[], "t").unwrap();
        assert_eq!(count_colour(&png, AMBER, line, 6), 0);
        // the label and the line the badge stands with
        let ms = crate::portwatch::report_mismatches(&closest_report()).unwrap();
        assert_eq!(crate::portwatch::short_line(&ms), "DLSS Quality \u{2192} FSR Quality; output 3840x2160 \u{2192} 2560x1440 (desktop)");
        assert!(crate::portwatch::report_mismatches(&exact).is_none());
    }

    #[test]
    fn an_invalid_shot_has_the_red_chip_and_its_reason_is_in_the_legend() {
        let rep = json!({
            "validity": {"valid": true, "flags": [
                {"code": "SHOT_NOT_READY", "severity": "invalid", "detail": "x", "segments": ["seg-a"]},
                {"code": "CAMERA_OVERRIDDEN", "severity": "invalid", "detail": "x", "segments": ["seg-b"]},
                {"code": "IMAGE_SOFTENED", "severity": "invalid", "detail": "x", "segments": ["seg-b"]},
                {"code": "FOCUS_UNAVAILABLE", "severity": "invalid", "detail": "x", "segments": ["seg-b"]},
                {"code": "LONG_STALL", "severity": "warn", "detail": "x", "segments": ["seg-a"]}],
                "dropped_shots": [{"id": "city", "codes": ["SHOT_NOT_READY"]}]},
            "shots": [
                {"id": "city", "title": "City centre intersection", "valid": false, "flags": ["SHOT_NOT_READY", "LONG_STALL"], "frame_time": {"mean_fps": 41.0}},
                {"id": "swamp", "title": "Swamp", "valid": false, "flags": ["CAMERA_OVERRIDDEN", "IMAGE_SOFTENED", "FOCUS_UNAVAILABLE"], "frame_time": {"mean_fps": 38.0}},
                {"id": "beach", "title": "Beach", "valid": true, "flags": [], "frame_time": {"mean_fps": 50.0}}]});
        let leg = legend_of(&rep);
        let inv = leg.iter().find(|(k, _)| *k == INVALID).expect("an Invalid line");
        assert_eq!(inv.1, "the shot was dropped from the score \u{2014} City centre intersection: scene not ready; \
                           Swamp: camera moved, image softened, +1");
        // only invalid-severity flags give a reason (LONG_STALL is a warning: its own STALL badge)
        assert!(!inv.1.contains("stall"), "{}", inv.1);
        assert_eq!(invalid_reason("STREAMING_NOT_READY"), "streaming not ready");
        // the tile: a red chip on the dropped shot, none on the valid one
        let png = render(&rep, None, &[], "t").unwrap();
        let t = Strip::of(&rep).unwrap();
        let (tw, sy) = (t.tile_w(), TOP_BAND + 322.0 + 18.0 + 44.0);
        let red = |col: f32| count_colour(&png, RED, (34.0 + 32.0 + col * (tw + STRIP_GAP), sy, 34.0 + 32.0 + col * (tw + STRIP_GAP) + 60.0, sy + 20.0), 40);
        assert!(red(0.0) > 20 && red(1.0) > 20, "red chips on the dropped shots: {} {}", red(0.0), red(1.0));
        assert_eq!(red(2.0), 0, "no chip on the valid shot");
    }

    #[test]
    fn badges_are_half_transparent() {
        assert!(CHIP_ALPHA > 0.4 && CHIP_ALPHA < 0.7 && CHIP_ALPHA < 1.0);
    }

    #[test]
    fn bar_scale_never_saturates() {
        assert_eq!(bar_max_fps(17.9), 60.0);
        assert_eq!(bar_max_fps(60.0), 90.0);
        assert!(bar_max_fps(144.0) > 144.0);
    }
}
