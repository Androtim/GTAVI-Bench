// SPDX-License-Identifier: GPL-3.0-or-later
//! Still images for the run's file (docs/DESIGN.md, "One file per run"): decode a JPEG/PNG still
//! (WIC) to RGB, small JPEG thumbnails for the HTML, and JPEG files (the stills mosaic).

use std::path::Path;

use bench_core::canvas::{Canvas, Rgb, Rgba};
use windows::core::PCWSTR;
use windows::Win32::Graphics::Imaging::*;

use crate::util::wide;
use crate::video::{wic, write_jpeg, ComGuard};

/// An image file decoded to 8-bit RGB.
pub fn decode(path: &Path) -> Result<Rgb, String> {
    let _com = ComGuard::init();
    let run = || -> crate::Result<Rgb> {
        unsafe {
            let f = wic()?;
            let wp = wide(&path.to_string_lossy());
            let dec = f.CreateDecoderFromFilename(PCWSTR(wp.as_ptr()), None, windows::Win32::Foundation::GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
            let fr = dec.GetFrame(0)?;
            let conv = f.CreateFormatConverter()?;
            conv.Initialize(&fr, &GUID_WICPixelFormat24bppBGR, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            let (mut w, mut h) = (0, 0);
            conv.GetSize(&mut w, &mut h)?;
            let mut px = vec![0u8; (w * h * 3) as usize];
            conv.CopyPixels(std::ptr::null(), w * 3, &mut px)?;
            for c in px.chunks_exact_mut(3) {
                c.swap(0, 2);
            }
            Ok(Rgb { w, h, px })
        }
    };
    run().map_err(|e| format!("{}: {e}", path.display()))
}

/// Write `img` as a JPEG file.
pub fn write_jpeg_file(path: &Path, img: &Rgb) -> Result<(), String> {
    let _com = ComGuard::init();
    let bgr: Vec<u8> = img.px.chunks_exact(3).flat_map(|c| [c[2], c[1], c[0]]).collect();
    write_jpeg(path, &bgr, img.w, img.h, 3).map_err(|e| format!("{}: {e}", path.display()))
}

/// `img` as JPEG bytes (through a temporary file).
pub fn jpeg_bytes(img: &Rgb) -> Result<Vec<u8>, String> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = std::env::temp_dir().join(format!("gtavi-bench-{}-{}.jpg", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let r = write_jpeg_file(&tmp, img).and_then(|_| std::fs::read(&tmp).map_err(|e| e.to_string()));
    let _ = std::fs::remove_file(&tmp);
    r
}

/// A thumbnail `width` pixels wide (the still's shape), as JPEG bytes.
pub fn thumbnail(path: &Path, width: u32) -> Result<Vec<u8>, String> {
    scaled_jpeg(&decode(path)?, width)
}

/// `img` at most `width` pixels wide (its shape kept), as JPEG bytes.
pub fn scaled_jpeg(img: &Rgb, width: u32) -> Result<Vec<u8>, String> {
    if img.w <= width {
        return jpeg_bytes(img);
    }
    let h = ((width as f64) * img.h as f64 / img.w.max(1) as f64).round().max(1.0) as u32;
    let mut c = Canvas::new(width, h, 1.0, Rgba::hex(0));
    c.image_fit(img, 0.0, 0.0, width as f32, h as f32);
    jpeg_bytes(&c.to_rgb())
}

/// Decode image bytes (JPEG/PNG) through a temporary file.
pub fn decode_bytes(bytes: &[u8]) -> Result<Rgb, String> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = std::env::temp_dir().join(format!("gtavi-bench-dec-{}-{}.img", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    let r = decode(&tmp);
    let _ = std::fs::remove_file(&tmp);
    r
}

/// The result image's backdrop for a report whose stills are under `raw` (the folder holding
/// `stills/`): a hero shot's still, else the sharpest valid outdoor still
/// (bench_core::card::backdrop_candidates). None when the run has no usable still.
pub fn backdrop(rep: &serde_json::Value, raw: &Path) -> Option<Rgb> {
    let cands: Vec<(bool, Rgb)> = bench_core::card::backdrop_candidates(rep).into_iter().take(24)
        // 1.0.19: only stills inside `raw` (bench_core::runfolder::still_under)
        .filter_map(|(rel, hero)| decode(&bench_core::runfolder::still_under(raw, &rel)?).ok().map(|img| (hero, img)))
        .collect();
    bench_core::card::pick_backdrop(cands)
}

/// Every shot's still under `raw` (report order), decoded and scaled to at most `width` pixels
/// wide, for the result image's per-shot strip: (shot id, image).
pub fn shot_stills(rep: &serde_json::Value, raw: &Path, width: u32) -> Vec<(String, Rgb)> {
    rep.pointer("/recording/video/stills").and_then(serde_json::Value::as_array).into_iter().flatten()
        .filter_map(|v| v.as_str())
        .filter_map(|rel| {
            let id = bench_core::runfolder::still_shot_id(rel)?;
            let img = decode(&bench_core::runfolder::still_under(raw, rel)?).ok()?;
            Some((id, scaled(&img, width)))
        })
        .collect()
}

/// `img` at most `width` pixels wide (its shape kept).
pub fn scaled(img: &Rgb, width: u32) -> Rgb {
    if img.w <= width {
        return img.clone();
    }
    let h = ((width as f64) * img.h as f64 / img.w.max(1) as f64).round().max(1.0) as u32;
    let mut c = Canvas::new(width, h, 1.0, Rgba::hex(0));
    c.image_fit(img, 0.0, 0.0, width as f32, h as f32);
    c.to_rgb()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_round_trip_and_thumbnail() {
        let (w, h) = (320u32, 180u32);
        let mut px = vec![0u8; (w * h * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let o = ((y * w + x) * 3) as usize;
                px[o] = 200;
                px[o + 1] = (x * 255 / w) as u8;
                px[o + 2] = 40;
            }
        }
        let dir = std::env::temp_dir().join(format!("gtavi-bench-imageio-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("still.jpg");
        write_jpeg_file(&p, &Rgb { w, h, px }).unwrap();
        let back = decode(&p).unwrap();
        assert_eq!((back.w, back.h), (w, h));
        // red stays red (RGB order kept), within JPEG loss
        let c = &back.px[((90 * w + 10) * 3) as usize..((90 * w + 10) * 3 + 3) as usize];
        assert!(c[0] > 170 && c[2] < 80, "{c:?}");
        let t = thumbnail(&p, 64).unwrap();
        assert_eq!(&t[..2], &[0xff, 0xd8]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A sample result image and mosaic from a real report (not run by default):
/// `GTAVI_SAMPLE_REPORT=<report.json> GTAVI_SAMPLE_RAW=<folder with stills/> GTAVI_SAMPLE_OUT=<out.png>
/// cargo test -p bench-win --lib sample_card -- --ignored`
#[cfg(test)]
mod sample {
    use super::*;

    #[test]
    #[ignore]
    fn sample_card() {
        let rep: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(std::env::var("GTAVI_SAMPLE_REPORT").unwrap()).unwrap()).unwrap();
        let raw = std::path::PathBuf::from(std::env::var("GTAVI_SAMPLE_RAW").unwrap());
        let out = std::path::PathBuf::from(std::env::var("GTAVI_SAMPLE_OUT").unwrap());
        // GTAVI_SAMPLE_BACKDROP=<image> (and GTAVI_SAMPLE_BACKDROP_CROP_TOP=<rows>) replaces the
        // run's own pick, e.g. a hero frame from another capture
        let backdrop = match std::env::var("GTAVI_SAMPLE_BACKDROP") {
            Ok(p) => {
                let mut img = decode(std::path::Path::new(&p)).unwrap();
                let top: u32 = std::env::var("GTAVI_SAMPLE_BACKDROP_CROP_TOP").ok().and_then(|v| v.parse().ok()).unwrap_or(0).min(img.h - 1);
                img.px.drain(..(top * img.w * 3) as usize);
                img.h -= top;
                Some(img)
            }
            Err(_) => backdrop(&rep, &raw),
        };
        // GTAVI_SAMPLE_LAYER_EXE=<exe>: the port identity from that exe (older reports have none)
        let mut rep = rep;
        if let Ok(exe) = std::env::var("GTAVI_SAMPLE_LAYER_EXE") {
            let fam = std::env::var("GTAVI_SAMPLE_LAYER_FAMILY").ok();
            rep["provenance"]["layer"]["identity"] = crate::layerid::identify(std::path::Path::new(&exe), fam.as_deref(), None);
        }
        let thumbs = shot_stills(&rep, &raw, 480);
        // GTAVI_SAMPLE_TOOL: the footer's tool line (the run's own version)
        let tool = std::env::var("GTAVI_SAMPLE_TOOL").unwrap_or_else(|_| "GTAVI-Bench 0.3.0".into());
        let png = bench_core::card::render(&rep, backdrop.as_ref(), &thumbs, &tool).unwrap();
        std::fs::write(&out, png).unwrap();
        let tiles: Vec<(String, Rgb)> = bench_core::mosaic::tiles(&rep).into_iter().filter_map(|(p, l)| decode(&raw.join(p)).ok().map(|i| (l, i))).collect();
        if let Some(m) = bench_core::mosaic::render(&tiles) {
            write_jpeg_file(&out.with_extension("mosaic.jpg"), &m).unwrap();
        }
    }
}
