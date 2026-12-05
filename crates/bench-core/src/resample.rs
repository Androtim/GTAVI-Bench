// SPDX-License-Identifier: GPL-3.0-or-later
//! The evidence screenshot's resize (owner, 2026-12-05): a window capture taken smaller than the
//! run's output resolution is resized to it with a Lanczos-3 filter (separable, two passes), and
//! the record says it was upscaled and from what size. A port's own full-size frame is used as is.

/// Lanczos-3 weight at distance `x` (pixels of the source, scaled when shrinking).
fn lanczos3(x: f64) -> f64 {
    let x = x.abs();
    if x < 1e-9 {
        1.0
    } else if x >= 3.0 {
        0.0
    } else {
        let px = std::f64::consts::PI * x;
        3.0 * px.sin() * (px / 3.0).sin() / (px * px)
    }
}

/// For each output index along one axis: the first source index and the normalised weights.
fn taps(src: usize, dst: usize) -> Vec<(usize, Vec<f32>)> {
    let scale = src as f64 / dst as f64;
    // shrinking widens the filter so every source pixel counts
    let support = 3.0 * scale.max(1.0);
    let stretch = scale.max(1.0);
    (0..dst).map(|i| {
        let centre = (i as f64 + 0.5) * scale - 0.5;
        let lo = (centre - support).floor().max(0.0) as usize;
        let hi = ((centre + support).ceil() as usize).min(src - 1);
        let mut w: Vec<f64> = (lo..=hi).map(|j| lanczos3((j as f64 - centre) / stretch)).collect();
        let sum: f64 = w.iter().sum();
        if sum.abs() > 1e-12 {
            w.iter_mut().for_each(|v| *v /= sum);
        }
        (lo, w.into_iter().map(|v| v as f32).collect())
    }).collect()
}

/// Resize an interleaved 8-bit picture (`ch` channels a pixel, rows packed) from `w`x`h` to
/// `dw`x`dh` with Lanczos-3; values are clamped to 0..255.
pub fn lanczos3_resize(src: &[u8], w: u32, h: u32, ch: usize, dw: u32, dh: u32) -> Vec<u8> {
    let (w, h, dw, dh) = (w as usize, h as usize, dw.max(1) as usize, dh.max(1) as usize);
    if w == 0 || h == 0 || src.len() < w * h * ch {
        return vec![0; dw * dh * ch];
    }
    if (w, h) == (dw, dh) {
        return src[..w * h * ch].to_vec();
    }
    // horizontal pass into floats (h rows of dw), then vertical into bytes
    let tx = taps(w, dw);
    let mut mid = vec![0f32; h * dw * ch];
    for y in 0..h {
        let row = &src[y * w * ch..(y + 1) * w * ch];
        let out = &mut mid[y * dw * ch..(y + 1) * dw * ch];
        for (x, (lo, ws)) in tx.iter().enumerate() {
            for c in 0..ch {
                let mut acc = 0f32;
                for (k, wt) in ws.iter().enumerate() {
                    acc += wt * row[(lo + k) * ch + c] as f32;
                }
                out[x * ch + c] = acc;
            }
        }
    }
    let ty = taps(h, dh);
    let mut out = vec![0u8; dw * dh * ch];
    for (y, (lo, ws)) in ty.iter().enumerate() {
        let dst = &mut out[y * dw * ch..(y + 1) * dw * ch];
        for (i, d) in dst.iter_mut().enumerate() {
            let mut acc = 0f32;
            for (k, wt) in ws.iter().enumerate() {
                acc += wt * mid[(lo + k) * dw * ch + i];
            }
            *d = acc.round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// Aspect ratios this close (relative) are the same picture: a port that stretches its output to
/// a window a few pixels off 16:9 (DXGI's default scaling) gives a capture whose own shape is the
/// window's, not the frame's; resizing it to the output size undoes that stretch.
pub const SAME_ASPECT: f64 = 0.03;

/// The evidence screenshot's size for a capture of `w`x`h` and the run's output `target`: the
/// target itself when the capture is smaller and of (nearly) the same shape; a capture of another
/// shape fits inside the target keeping its own aspect; a capture at least as large stays as is.
pub fn evidence_size(w: u32, h: u32, target: Option<(u32, u32)>) -> (u32, u32) {
    let Some((tw, th)) = target.filter(|t| t.0 > 0 && t.1 > 0) else { return (w, h) };
    if w == 0 || h == 0 || w >= tw || h >= th {
        return (w, h);
    }
    let (a, ta) = (w as f64 / h as f64, tw as f64 / th as f64);
    if ((a - ta) / ta).abs() <= SAME_ASPECT {
        return (tw, th);
    }
    let s = (tw as f64 / w as f64).min(th as f64 / h as f64);
    (((w as f64 * s).round() as u32).max(1), ((h as f64 * s).round() as u32).max(1))
}

/// "3840x2160" into (3840, 2160).
pub fn parse_size(s: &str) -> Option<(u32, u32)> {
    let (a, b) = s.trim().split_once(['x', 'X', '\u{d7}'])?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?)).filter(|(w, h): &(u32, u32)| *w > 0 && *h > 0)
}

/// An RGB picture as a PNG file's bytes.
pub fn png_rgb(rgb: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut wr = enc.write_header().map_err(|e| e.to_string())?;
        wr.write_image_data(&rgb[..(w * h * 3) as usize]).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flat_picture_stays_flat_and_sizes_are_exact() {
        let src = vec![120u8; 20 * 10 * 3];
        let out = lanczos3_resize(&src, 20, 10, 3, 37, 19);
        assert_eq!(out.len(), 37 * 19 * 3);
        assert!(out.iter().all(|v| *v == 120));
        // the same size: unchanged
        assert_eq!(lanczos3_resize(&src, 20, 10, 3, 20, 10), src);
    }

    #[test]
    fn an_edge_stays_sharp_and_in_range() {
        // left half black, right half white, upscaled 2x: the far ends keep their values
        let (w, h) = (16u32, 4u32);
        let src: Vec<u8> = (0..w * h).flat_map(|i| { let v = if i % w < w / 2 { 0 } else { 255 }; [v] }).collect();
        let out = lanczos3_resize(&src, w, h, 1, 32, 8);
        assert_eq!(out[0], 0);
        assert_eq!(out[31], 255);
        // a sharp filter: the step is crossed within a few pixels
        let row: Vec<u8> = out[..32].to_vec();
        let mid = row.iter().position(|v| *v > 127).unwrap();
        assert!((14..=18).contains(&mid), "{row:?}");
    }

    #[test]
    fn evidence_sizes() {
        // the window a little off 16:9 (the port stretches its 16:9 output to it): the output size
        assert_eq!(evidence_size(2458, 1353, Some((3840, 2160))), (3840, 2160));
        assert_eq!(evidence_size(2560, 1440, Some((3840, 2160))), (3840, 2160));
        // another shape: fitted inside, its own aspect kept
        assert_eq!(evidence_size(1600, 1200, Some((3840, 2160))), (2880, 2160));
        // already as large, or no target: as is (never shrunk)
        assert_eq!(evidence_size(3840, 2160, Some((3840, 2160))), (3840, 2160));
        assert_eq!(evidence_size(3840, 2000, Some((2560, 1440))), (3840, 2000));
        assert_eq!(evidence_size(1280, 720, None), (1280, 720));
        assert_eq!(parse_size("3840x2160"), Some((3840, 2160)));
        assert_eq!(parse_size("bad"), None);
    }

    #[test]
    fn png_round_trip() {
        let png = png_rgb(&[10, 20, 30, 40, 50, 60], 2, 1).unwrap();
        let (w, h, px) = crate::canvas::decode_png_rgba(&png).unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(&px[..3], &[10, 20, 30]);
    }
}
