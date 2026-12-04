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

const BG: u32 = 0x0f1117;
const CARD: u32 = 0x13151d;
const TILE: u32 = 0x1b1f2a;
const TEAL: u32 = 0x14c8a8;
const BLUE: u32 = 0x3b82f6;
const GREY: u32 = 0x8f96a8;
const DIM: u32 = 0x5d6578;
const WHITE: u32 = 0xf3f5f9;
const TRACK: u32 = 0x1c2130;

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

fn short_gpu(m: &str) -> String {
    m.replace("NVIDIA GeForce ", "").replace("AMD Radeon ", "Radeon ").replace("(TM)", "").replace("(R)", "")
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
pub fn render(rep: &Value, backdrop: Option<&Rgb>, tool: &str) -> Result<Vec<u8>, String> {
    let fonts = Fonts::load();
    let (k, dp, b, md, r) = (&fonts.black, &fonts.display, &fonts.bold, &fonts.medium, &fonts.regular);
    let d = score::display(rep);
    let sc = score::of(rep);
    let solid = |h: u32| Paint::Solid(Rgba::hex(h));
    let grad = |x0: f32, x1: f32| Paint::Linear { x0, y0: 0.0, x1, y1: 0.0, c0: Rgba::hex(TEAL), c1: Rgba::hex(BLUE) };
    let mut c = Canvas::new(W, H, SCALE, Rgba::hex(BG));
    if let Some(img) = backdrop {
        // the run's own still, blurred and darkened, fading into the background at the bottom
        c.image_cover(img, 0.0, 0.0, W as f32, H as f32, 7.0, 0.45);
        c.rounded_rect(0.0, 0.0, W as f32, H as f32, 0.0, Paint::Linear { x0: 0.0, y0: 0.0, x1: 0.0, y1: H as f32,
            c0: Rgba::hex(BG).a(0.15), c1: Rgba::hex(BG).a(0.9) });
    }
    // the card: dark slate, thin border, a faint glow along its top
    let (cx, cy, cw, ch) = (32.0, 30.0, 896.0, 480.0);
    c.rounded_rect(cx, cy, cw, ch, 22.0, Paint::Solid(Rgba::hex(CARD).a(0.93)));
    c.rounded_rect(cx, cy, cw, 90.0, 22.0, Paint::Linear { x0: 0.0, y0: cy, x1: 0.0, y1: cy + 90.0, c0: Rgba::hex(0xffffff).a(0.035), c1: Rgba::hex(0xffffff).a(0.0) });
    c.rounded_border(cx, cy, cw, ch, 22.0, 1.0, Rgba::hex(0xffffff).a(0.08));
    let (lx, rx) = (cx + 34.0, cx + cw - 34.0);

    // eyebrow
    let layer = s(rep, "/provenance/layer/name").or(s(rep, "/provenance/layer/profile/id")).unwrap_or("unknown layer").to_string();
    let eb = format!("GTAVI-BENCH \u{00b7} PLAYABLE SCORE \u{00b7} {}", layer.to_uppercase());
    let (es, et) = c.fit(md, 9.5, 8.0, &eb, 0.8, 420.0);
    c.text(md, es, lx, cy + 40.0, &et, solid(GREY), 0.8);

    // the huge playable %
    let base_y = cy + 134.0;
    let mut num_right = lx;
    match d.playable_pct {
        Some(p) => {
            let num = format!("{p:.1}");
            let sp = -0.04 * 104.0;
            let wn = c.measure(k, 104.0, &num, sp);
            c.text(k, 104.0, lx - 4.0, base_y, &num, grad(lx, lx + wn), sp);
            c.text(dp, 36.0, lx + wn + 1.0, base_y - 48.0, "%", grad(lx + wn, lx + wn + 28.0), 0.0);
            num_right = lx + wn + 30.0;
        }
        None => {
            c.text(dp, 48.0, lx, base_y - 20.0, "Not measured", solid(GREY), -1.5);
        }
    }
    let _ = num_right;
    // caption: names bold white, the rest grey, and a chip
    let build = s(rep, "/provenance/layer/exe_sha256").map(|h| h.chars().take(8).collect::<String>());
    let preset = s(rep, "/run/preset/name").or(s(rep, "/run/preset/id")).unwrap_or("unknown").to_string();
    let (bits, chip) = settings_bits(rep);
    let y1 = cy + 168.0;
    let mut x = lx;
    let segs: Vec<(String, u8)> = vec![
        ("Layer: ".into(), 0), (layer.clone(), 1), (build.map(|b| format!(" build {b}")).unwrap_or_default(), 0),
        ("  \u{00b7}  Preset: ".into(), 0), (preset, 1),
        (if bits.len() > 1 { format!("  \u{00b7}  {}", bits[1]) } else { String::new() }, 0),
    ];
    for (t, bold) in &segs {
        if t.is_empty() {
            continue;
        }
        let (font, col) = if *bold == 1 { (b, WHITE) } else { (r, GREY) };
        let w = c.text(font, 12.5, x, y1, t, solid(col), 0.0);
        if *bold == 1 {
            c.rounded_rect(x, y1 + 3.0, w, 1.0, 0.5, Paint::Solid(Rgba::hex(WHITE).a(0.35)));
        }
        x += w;
    }
    if let Some(chip) = chip {
        let tw = c.measure(b, 8.5, &chip, 0.2);
        let px = x + 10.0;
        c.rounded_rect(px, y1 - 11.5, tw + 12.0, 16.0, 5.0, Paint::Solid(Rgba::hex(0xffffff).a(0.08)));
        c.text(b, 8.5, px + 6.0, y1 - 0.5, &chip, solid(WHITE), 0.2);
    }
    // machine and key numbers (grey)
    let mut mach = vec![];
    if let Some(g) = s(rep, "/system/gpus/0/model").or(s(rep, "/provenance/machine/gpu")) {
        mach.push(short_gpu(g));
    }
    if let Some(cpu) = s(rep, "/system/cpu/model") {
        mach.push(short_cpu(cpu));
    }
    if let Some(ram) = f(rep, "/system/ram/total_gib") {
        mach.push(format!("{ram:.0} GB RAM"));
    }
    let ft = &rep["run_summary"]["frame_time"];
    let mem = &rep["run_summary"]["memory"];
    if let (Some(m), Some(p)) = (f(ft, "/median_ms"), f(ft, "/p95_ms")) {
        mach.push(format!("frame time {m:.1} ms median, {p:.1} ms p95"));
    }
    if let Some(cm) = f(mem, "/private_commit_gib/peak") {
        mach.push(format!("commit peak {cm:.1} GiB"));
    }
    if let Some(ws) = f(mem, "/working_set_gib/peak") {
        mach.push(format!("working set peak {ws:.1} GiB"));
    }
    let (sz, t) = c.fit(r, 10.5, 8.5, &mach.join("  \u{00b7}  "), 0.0, rx - lx);
    c.text(r, sz, lx, cy + 190.0, &t, solid(GREY), 0.0);

    // stat tiles (right of the number)
    let tiles: Vec<(String, String)> = vec![
        (d.total.map(|t| t.to_string()).unwrap_or_else(|| "\u{2013}".into()), "Score".into()),
        (sc["mean_fps"].as_f64().map(|v| format!("{v:.1}")).unwrap_or_else(|| "\u{2013}".into()), "Average fps".into()),
        (f(ft, "/low_1pct_fps").map(|v| format!("{v:.1}")).unwrap_or_else(|| "\u{2013}".into()), "1 % low fps".into()),
        (load_to_world_s(rep).map(|v| format!("{v:.0} s")).unwrap_or_else(|| "\u{2013}".into()), "Load to world".into()),
    ];
    let (tw, th, gap) = (98.0, 62.0, 7.0);
    let tx0 = rx - 4.0 * tw - 3.0 * gap;
    let ty = cy + 64.0;
    for (i, (v, l)) in tiles.iter().enumerate() {
        let x = tx0 + i as f32 * (tw + gap);
        c.rounded_rect(x, ty, tw, th, 12.0, Paint::Solid(Rgba::hex(TILE)));
        let (vs, vt) = c.fit(dp, 21.0, 12.0, v, -0.6, tw - 20.0);
        c.text(dp, vs, x + 12.0, ty + 30.0, &vt, solid(WHITE), -0.6);
        let (ls, lt) = c.fit(r, 9.0, 7.0, l, 0.0, tw - 20.0);
        c.text(r, ls, x + 12.0, ty + 48.0, &lt, solid(GREY), 0.0);
    }
    // partial / provisional: muted pills under the tiles
    let mut pills = vec![];
    if d.provisional {
        pills.push("PROVISIONAL".to_string());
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
        let y = ty + th + 10.0;
        c.rounded_rect(px, y, pw, 16.0, 8.0, Paint::Solid(Rgba::hex(0xffffff).a(0.05)));
        c.rounded_border(px, y, pw, 16.0, 8.0, 1.0, Rgba::hex(0xffffff).a(0.10));
        c.text(md, ps, px + 8.0, y + 11.3, &pt, solid(GREY), 0.6);
        px -= 6.0;
    }

    // the playable bar: fps milestones as segments, the run's fill, a callout with a connector
    let fps = sc["mean_fps"].as_f64();
    let maxf = bar_max_fps(fps.unwrap_or(0.0));
    let (bx, by, bw, bh) = (lx, cy + 268.0, rx - lx, 18.0);
    c.rounded_rect(bx, by, bw, bh, bh / 2.0, Paint::Solid(Rgba::hex(TRACK)));
    let mut miles: Vec<f64> = vec![10.0, 20.0, 30.0, 45.0, 60.0];
    let mut m = 90.0;
    while m <= maxf + 0.1 {
        miles.push(m);
        m += 30.0;
    }
    let miles: Vec<f64> = miles.into_iter().filter(|m| *m < maxf - 0.1).collect();
    let fill_end = fps.map(|v| bx + (bw * (v / maxf) as f32).clamp(bh, bw));
    if let Some(fe) = fill_end {
        // teal at the start, blue at the fill's end (as the reference)
        c.rounded_rect(bx, by, fe - bx, bh, bh / 2.0, grad(bx, fe.max(bx + bw * 0.3)));
        // segment gaps inside the fill
        for mf in &miles {
            let mx = bx + bw * (*mf / maxf) as f32;
            if mx < fe - 2.0 {
                c.rounded_rect(mx - 0.75, by, 1.5, bh, 0.0, Paint::Solid(Rgba::hex(CARD)));
            }
        }
        let label = format!("{} \u{00b7} {:.1} %", layer, d.playable_pct.unwrap_or(0.0));
        let (ls, lt) = c.fit(md, 9.0, 7.5, &label, 0.2, 240.0);
        let lw = c.measure(md, ls, &lt, 0.2) + 16.0;
        let (pyy, ph) = (by - 46.0, 17.0);
        let lx0 = (fe - lw / 2.0 + 20.0).clamp(bx, bx + bw - lw);
        c.rounded_rect(lx0, pyy, lw, ph, 8.5, Paint::Solid(Rgba::hex(TILE)));
        c.rounded_border(lx0, pyy, lw, ph, 8.5, 1.0, Rgba::hex(0xffffff).a(0.10));
        c.text(md, ls, lx0 + 8.0, pyy + 12.0, &lt, solid(WHITE), 0.2);
        // the connector: from under the pill down to the fill's end
        let (sx, sy) = (lx0 + lw / 2.0, pyy + ph);
        let (ex, ey) = (fe - 2.0, by + 2.0);
        c.curve([(sx, sy), (sx, sy + 14.0), (ex, ey - 16.0), (ex, ey)], 1.2, Rgba::hex(BLUE));
        c.circle(sx, sy + 0.5, 2.0, solid(BLUE));
        c.circle(ex, ey, 2.2, solid(BLUE));
    }
    // milestone labels: teal % over a white label with a blue dot, on two staggered rows
    for (i, mf) in miles.iter().enumerate() {
        let mx = bx + bw * (*mf / maxf) as f32;
        let row = (i % 2) as f32 * 30.0;
        let pct = format!("{:.0} %", mf / score::PLAYABLE_FPS * 100.0);
        let fl = format!("{mf:.0} fps");
        let w = c.measure(b, 9.0, &fl, 0.0).max(c.measure(b, 8.5, &pct, 0.0)) + 10.0;
        let ax = (mx - 6.0).clamp(bx, bx + bw - w);
        c.text(b, 8.5, ax + 10.0, by + bh + 16.0 + row, &pct, solid(TEAL), 0.0);
        c.circle(ax + 3.0, by + bh + 26.5 + row, 2.4, solid(BLUE));
        c.text(b, 9.0, ax + 10.0, by + bh + 30.0 + row, &fl, solid(WHITE), 0.0);
    }
    // the right end: what a full bar means
    let end = format!("{:.0} %", maxf / score::PLAYABLE_FPS * 100.0);
    let ew = c.measure(b, 8.5, &end, 0.0);
    c.text(b, 8.5, rx - ew, by + bh + 46.0, &end, solid(GREY), 0.0);
    let el = format!("{maxf:.0} fps");
    let elw = c.measure(b, 9.0, &el, 0.0);
    c.circle(rx - elw - 8.0, by + bh + 56.5, 2.4, Paint::Solid(Rgba::hex(BLUE).a(0.0)));
    c.rounded_border(rx - elw - 10.4, by + bh + 54.1, 4.8, 4.8, 2.4, 1.0, Rgba::hex(BLUE));
    c.text(b, 9.0, rx - elw, by + bh + 60.0, &el, solid(WHITE), 0.0);

    // the score parts, a muted row of small tiles
    let parts = &d.parts;
    let n = parts.len().max(1) as f32;
    let (py, ph, pg) = (cy + 372.0, 62.0, 7.0);
    let pw = (rx - lx - (n - 1.0) * pg) / n;
    for (i, p) in parts.iter().enumerate() {
        let x = lx + i as f32 * (pw + pg);
        c.rounded_rect(x, py, pw, ph, 12.0, Paint::Solid(Rgba::hex(TILE).a(0.75)));
        let label = p.label.split(" (").next().unwrap_or(&p.label).to_uppercase();
        let (ls, lt) = c.fit(md, 7.5, 6.5, &format!("{label} \u{00b7} {}%", p.weight_pct), 0.6, pw - 24.0);
        c.text(md, ls, x + 12.0, py + 17.0, &lt, solid(GREY), 0.6);
        match p.points {
            Some(v) => {
                let vt = format!("{}", v.round() as i64);
                let vw = c.text(dp, 18.0, x + 12.0, py + 40.0, &vt, solid(WHITE), -0.5);
                c.text(r, 8.5, x + 16.0 + vw, py + 40.0, "points", solid(GREY), 0.0);
                // 0..2000 points, the 1000 reference marked
                let (mx, my, mw) = (x + 12.0, py + 49.0, pw - 24.0);
                c.rounded_rect(mx, my, mw, 4.0, 2.0, Paint::Solid(Rgba::hex(TRACK)));
                let fw = (mw * (v / 2000.0).min(1.0) as f32).max(4.0);
                c.rounded_rect(mx, my, fw, 4.0, 2.0, grad(mx, mx + mw));
                c.rounded_rect(mx + mw / 2.0 - 0.5, my - 2.0, 1.0, 8.0, 0.5, Paint::Solid(Rgba::hex(0xffffff).a(0.45)));
            }
            None => {
                c.text(dp, 13.0, x + 12.0, py + 40.0, "not measured", solid(DIM), 0.0);
            }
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
    let fy = cy + ch - 20.0;
    let w0 = if first.is_empty() { 0.0 } else { c.text(b, 9.5, lx, fy, &first, solid(0xc9ced9), 0.0) + 14.0 };
    let (fs, ftxt) = c.fit(r, 9.5, 7.0, &rest.join("  \u{00b7}  "), 0.0, rx - lx - w0);
    c.text(r, fs, lx + w0, fy, &ftxt, solid(DIM), 0.0);
    c.to_png()
}

/// The backdrop still: the steady outdoor shot with the most frames a second (bright and sharp),
/// else any shot's still; the still's path relative to the folder holding `stills/`.
pub fn backdrop_still(rep: &Value) -> Option<String> {
    let stills: Vec<&str> = rep.pointer("/recording/video/stills").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let still_of = |id: &str| stills.iter().find(|p| p.rsplit('/').next().map(|n| n.trim_end_matches(".jpg")) == Some(id)).map(|p| p.to_string());
    let mut shots: Vec<&Value> = rep.get("shots").and_then(Value::as_array).into_iter().flatten()
        .filter(|s| s["area"] == "outdoor" && s["valid"] == true).collect();
    shots.sort_by(|a, b| f(b, "/frame_time/mean_fps").unwrap_or(0.0).total_cmp(&f(a, "/frame_time/mean_fps").unwrap_or(0.0)));
    shots.iter().filter_map(|s| s["id"].as_str()).find_map(still_of).or_else(|| stills.first().map(|s| s.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_a_1920x1080_png_from_a_bare_report() {
        let png = render(&json!({}), None, "GTAVI-Bench test").unwrap();
        let (w, h, px) = crate::canvas::decode_png_rgba(&png).unwrap();
        assert_eq!((w, h), (W * 2, H * 2));
        // not one flat colour: the card and its text were drawn
        let first = &px[..4];
        assert!(px.chunks_exact(4).any(|p| p != first));
    }

    #[test]
    fn bar_scale_never_saturates() {
        assert_eq!(bar_max_fps(17.9), 60.0);
        assert_eq!(bar_max_fps(60.0), 90.0);
        assert!(bar_max_fps(144.0) > 144.0);
    }
}
