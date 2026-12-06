// SPDX-License-Identifier: GPL-3.0-or-later
//! The stills mosaic (on by default, `[output] stills_mosaic`): one tile per shot still in shot order,
//! each labelled with the shot's name and its average fps, on a grid sized to the shot count,
//! about 3840 px wide. The caller decodes the stills and encodes the result (JPEG).

use crate::canvas::{Canvas, Fonts, Paint, Rgb, Rgba};
use serde_json::Value;

pub const WIDTH: u32 = 3840;
const PAD: f32 = 12.0;
const LABEL: f32 = 64.0;

/// Columns for `n` tiles: as square a grid as 16:9 tiles allow (16 -> 4, 9 -> 3, 5 -> 3).
pub fn columns(n: usize) -> usize {
    match n {
        0..=3 => n.max(1),
        _ => (n as f64).sqrt().ceil() as usize,
    }
}

/// The mosaic's tiles from the report: (still path relative to the run folder, label), in shot
/// order. A shot without a still is skipped.
pub fn tiles(rep: &Value) -> Vec<(String, String)> {
    let stills: Vec<&str> = rep.pointer("/recording/video/stills").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    rep.get("shots").and_then(Value::as_array).into_iter().flatten().filter_map(|s| {
        let id = s.get("id")?.as_str()?;
        let path = stills.iter().find(|p| crate::runfolder::still_shot_id(p).as_deref() == Some(id))?;
        let name = s.get("title").and_then(Value::as_str).unwrap_or(id);
        let mean = s.pointer("/frame_time/mean_fps").and_then(Value::as_f64);
        let fps = mean.map(|v| format!("{v:.1} fps average")).unwrap_or_else(|| "fps not measured".into());
        // no verdict words (Bench warns, it never invalidates): a measured shot an older report
        // tagged invalid says it has warnings (their reasons are on the card and in the report)
        let bad = if mean.is_some() && s.get("valid").and_then(Value::as_bool) == Some(false) { " (with warnings)" } else { "" };
        Some((path.to_string(), format!("{name}  \u{00b7}  {fps}{bad}")))
    }).collect()
}

/// Render the mosaic: `stills` as (label, image); every tile is the first image's shape.
pub fn render(stills: &[(String, Rgb)]) -> Option<Rgb> {
    let first = stills.first()?;
    let cols = columns(stills.len());
    let rows = stills.len().div_ceil(cols);
    let tw = (WIDTH as f32 - PAD * (cols as f32 + 1.0)) / cols as f32;
    let th = (tw * first.1.h as f32 / first.1.w.max(1) as f32).round();
    let h = PAD + rows as f32 * (th + LABEL + PAD);
    let fonts = Fonts::load();
    let mut c = Canvas::new(WIDTH, h.ceil() as u32, 1.0, Rgba::hex(0x0f1117));
    for (i, (label, img)) in stills.iter().enumerate() {
        let x = PAD + (i % cols) as f32 * (tw + PAD);
        let y = PAD + (i / cols) as f32 * (th + LABEL + PAD);
        c.image_fit(img, x, y, tw, th);
        let (sz, t) = c.fit(&fonts.bold, 30.0, 18.0, label, 0.0, tw - 16.0);
        c.text(&fonts.bold, sz, x + 8.0, y + th + 44.0, &t, Paint::Solid(Rgba::hex(0xf3f5f9)), 0.0);
    }
    Some(c.to_rgb())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn grid_is_sized_to_the_shot_count() {
        assert_eq!(columns(16), 4);
        assert_eq!(columns(9), 3);
        assert_eq!(columns(4), 2);
        assert_eq!(columns(3), 3);
        assert_eq!(columns(20), 5);
        let img = Rgb { w: 64, h: 36, px: vec![128; 64 * 36 * 3] };
        let tiles: Vec<(String, Rgb)> = (0..16).map(|i| (format!("shot {i}  \u{00b7}  30.0 fps average"), img.clone())).collect();
        let m = render(&tiles).unwrap();
        assert_eq!(m.w, WIDTH);
        let tw = (3840.0 - 12.0 * 5.0) / 4.0;
        let th = (tw * 36.0 / 64.0f32).round();
        assert_eq!(m.h, (12.0 + 4.0 * (th + 64.0 + 12.0)) as u32);
        assert!(render(&[]).is_none());
    }

    #[test]
    fn tiles_follow_shot_order_with_fps() {
        let rep = json!({"recording": {"video": {"stills": ["stills/b.jpg", "stills/a.jpg"]}},
            "shots": [{"id": "a", "title": "Shot A", "frame_time": {"mean_fps": 33.33}}, {"id": "c"}, {"id": "b", "valid": false}]});
        let t = tiles(&rep);
        assert_eq!(t, vec![("stills/a.jpg".to_string(), "Shot A  \u{00b7}  33.3 fps average".to_string()),
                           ("stills/b.jpg".to_string(), "b  \u{00b7}  fps not measured".to_string())]);
        // a measured shot an older report tagged invalid: a warning, never "invalid"
        let old = json!({"recording": {"video": {"stills": ["stills/a.jpg"]}},
            "shots": [{"id": "a", "title": "Shot A", "valid": false, "frame_time": {"mean_fps": 33.33}}]});
        assert_eq!(tiles(&old)[0].1, "Shot A  \u{00b7}  33.3 fps average (with warnings)");
    }
}
