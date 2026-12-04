// SPDX-License-Identifier: GPL-3.0-or-later
//! Shot stills, independent of the video recorder (2026-12-04): a few full-resolution grabs of the
//! game window per measured segment ([`crate::video::grab_full_frame`], by the window's HWND, no
//! focus or desktop involved). Each still is reduced to a picture-check sample
//! ([`bench_core::imagecheck::measure`]: letterbox bars, sharpness, HUD) and saved as
//! `stills/<shot>-<n>.jpg`; the first of a shot (its middle) is also `stills/<shot>.jpg`, the
//! shot's still for the contact sheet, the stills mosaic and the score card.
//!
//! The runner only queues a grab and returns: one worker thread at below-normal priority grabs,
//! measures and encodes, so the run's own timing loop never waits on a capture or an encoder. One
//! copy is made (the client-area readback); the JPEG is at most [`MAX_JPEG_WIDTH`] wide.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use bench_core::imagecheck::{self, Sample, Verdict};
use serde::Serialize;

use crate::video::{contact_sheet, grab_full_frame, write_jpeg, ComGuard, FullFrame, Source};

/// Widest saved still: larger grabs are box-averaged down by a whole factor.
pub const MAX_JPEG_WIDTH: u32 = 1920;
/// How long one grab may wait for a compositor frame.
pub const GRAB_TIMEOUT: Duration = Duration::from_secs(4);

/// One still as taken.
#[derive(Debug, Clone, Serialize)]
pub struct Still {
    pub shot: String,
    pub segment: String,
    /// 0 for the shot's still (the segment's middle), then 1, 2 ...
    pub n: usize,
    /// Harness time (epoch s) the grab was asked for and the time it returned.
    pub asked: f64,
    pub taken: Option<f64>,
    /// The grab alone (capture start to readback), and the whole job with the JPEG.
    pub grab_ms: f64,
    pub job_ms: f64,
    pub width: u32,
    pub height: u32,
    /// `stills/<shot>-<n>.jpg`, relative to the run folder.
    pub file: Option<String>,
    #[serde(skip)]
    pub sample: Option<Sample>,
    pub error: Option<String>,
}

struct Job {
    shot: String,
    title: String,
    segment: String,
    n: usize,
    asked: f64,
}

#[derive(Default)]
struct State {
    queued: usize,
    done: Vec<Still>,
    /// The shot's still, downscaled BGR, for the contact sheet: (title, w, h, bgr).
    thumbs: Vec<(String, u32, u32, Vec<u8>)>,
}

/// The stills worker of one run.
pub struct Stills {
    tx: Option<Sender<Job>>,
    state: Arc<(Mutex<State>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
    dir: PathBuf,
}

fn epoch() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn safe_name(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' }).collect()
}

/// Box-average a BGRA picture down by a whole factor so it is at most `max_w` wide: BGR out.
pub fn shrink_bgr(bgra: &[u8], w: u32, h: u32, max_w: u32) -> (u32, u32, Vec<u8>) {
    let f = w.div_ceil(max_w.max(1)).max(1) as usize;
    let (w, h) = (w as usize, h as usize);
    let (ow, oh) = ((w / f).max(1), (h / f).max(1));
    let mut out = vec![0u8; ow * oh * 3];
    for oy in 0..oh {
        for ox in 0..ow {
            let mut acc = [0u32; 3];
            for y in oy * f..(oy * f + f).min(h) {
                for x in ox * f..(ox * f + f).min(w) {
                    let p = (y * w + x) * 4;
                    acc[0] += bgra[p] as u32;
                    acc[1] += bgra[p + 1] as u32;
                    acc[2] += bgra[p + 2] as u32;
                }
            }
            let n = (f * f) as u32;
            let o = (oy * ow + ox) * 3;
            out[o] = (acc[0] / n) as u8;
            out[o + 1] = (acc[1] / n) as u8;
            out[o + 2] = (acc[2] / n) as u8;
        }
    }
    (ow as u32, oh as u32, out)
}

fn below_normal() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

impl Stills {
    /// Start the worker for the window `hwnd`; stills go to `run_dir/stills`.
    pub fn start(hwnd: isize, source: Source, run_dir: &Path) -> Stills {
        Stills::start_with(run_dir, move |timeout| grab_full_frame(hwnd, source, timeout).map_err(|e| e.to_string()))
    }

    /// The same with any picture source (tests).
    pub fn start_with<G>(run_dir: &Path, grab: G) -> Stills
    where
        G: Fn(Duration) -> std::result::Result<FullFrame, String> + Send + 'static,
    {
        let dir = run_dir.join("stills");
        let state: Arc<(Mutex<State>, Condvar)> = Arc::default();
        let (tx, rx) = channel::<Job>();
        let (st, d2) = (state.clone(), dir.clone());
        // the worker joins the caller's desktop (a private test desktop in tests), as the recorder does
        let desk = crate::desktop::current_thread_desktop();
        let thread = std::thread::Builder::new()
            .name("shot-stills".into())
            .spawn(move || {
                if let Some(d) = desk {
                    if crate::desktop::current_thread_desktop() != Some(d) {
                        let _ = crate::desktop::attach_thread(d);
                    }
                }
                below_normal();
                let _com = ComGuard::init();
                let _ = std::fs::create_dir_all(&d2);
                for job in rx {
                    let t0 = Instant::now();
                    let mut s = Still { shot: job.shot.clone(), segment: job.segment.clone(), n: job.n, asked: job.asked, taken: None,
                                        grab_ms: 0.0, job_ms: 0.0, width: 0, height: 0, file: None, sample: None, error: None };
                    let mut thumb = None;
                    match grab(GRAB_TIMEOUT) {
                        Ok(f) => {
                            s.grab_ms = t0.elapsed().as_secs_f64() * 1000.0;
                            s.taken = Some(epoch());
                            s.width = f.width;
                            s.height = f.height;
                            let (w, h) = (f.width as usize, f.height as usize);
                            let luma = imagecheck::bgra_luma(&f.bgra, w, h);
                            s.sample = Some(imagecheck::measure(job.asked, &luma, w, h, w));
                            drop(luma);
                            let (tw, th, bgr) = shrink_bgr(&f.bgra, f.width, f.height, MAX_JPEG_WIDTH);
                            drop(f);
                            let name = format!("{}-{}.jpg", safe_name(&job.shot), job.n);
                            match write_jpeg(&d2.join(&name), &bgr, tw, th, 3) {
                                Ok(()) => s.file = Some(format!("stills/{name}")),
                                Err(e) => s.error = Some(format!("JPEG: {e}")),
                            }
                            if job.n == 0 {
                                // `<shot>-0.jpg` is the shot's still (no `<shot>.jpg` copy: it was byte-identical)
                                thumb = Some((job.title.clone(), tw, th, bgr));
                            }
                        }
                        Err(e) => s.error = Some(e),
                    }
                    s.job_ms = t0.elapsed().as_secs_f64() * 1000.0;
                    let (m, cv) = &*st;
                    let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
                    g.done.push(s);
                    if let Some(t) = thumb {
                        g.thumbs.push(t);
                    }
                    g.queued = g.queued.saturating_sub(1);
                    cv.notify_all();
                }
            })
            .ok();
        Stills { tx: thread.as_ref().map(|_| tx), state, thread, dir }
    }

    /// Queue still `n` of `shot` (never waits). `title` labels the contact sheet.
    pub fn grab(&self, shot: &str, title: &str, segment: &str, n: usize) {
        if let Some(tx) = &self.tx {
            self.state.0.lock().unwrap_or_else(|e| e.into_inner()).queued += 1;
            if tx.send(Job { shot: shot.into(), title: title.into(), segment: segment.into(), n, asked: epoch() }).is_err() {
                self.state.0.lock().unwrap_or_else(|e| e.into_inner()).queued -= 1;
            }
        }
    }

    /// Wait (at most `limit`) for the queued stills, then judge `segment`'s.
    pub fn verdict(&self, segment: &str, limit: Duration) -> Verdict {
        let (m, cv) = &*self.state;
        let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
        let until = Instant::now() + limit;
        while g.queued > 0 {
            let now = Instant::now();
            if now >= until {
                break;
            }
            g = cv.wait_timeout(g, until - now).map(|r| r.0).unwrap_or_else(|e| e.into_inner().0);
        }
        let mut mine: Vec<&Still> = g.done.iter().filter(|s| s.segment == segment && s.sample.is_some()).collect();
        mine.sort_by_key(|s| s.n);
        let samples: Vec<Sample> = mine.iter().filter_map(|s| s.sample).collect();
        imagecheck::judge_stills(&samples)
    }

    /// Stop the worker (waiting at most `limit` for queued stills), write `stills/contact.jpg`
    /// and return every still.
    pub fn finish(mut self, limit: Duration) -> (Vec<Still>, Option<String>) {
        drop(self.tx.take());
        if let Some(t) = self.thread.take() {
            let t0 = Instant::now();
            while !t.is_finished() && t0.elapsed() < limit {
                std::thread::sleep(Duration::from_millis(20));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
        let g = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut contact = None;
        if let Some((_, w, h, _)) = g.thumbs.first() {
            let (w, h) = (*w, *h);
            let same: Vec<(String, Vec<u8>)> = g.thumbs.iter().filter(|t| t.1 == w && t.2 == h).map(|t| (t.0.clone(), t.3.clone())).collect();
            let _com = ComGuard::init();
            if contact_sheet(&self.dir.join("contact.jpg"), &same, w, h).is_ok() {
                contact = Some("stills/contact.jpg".to_string());
            }
        }
        (g.done.clone(), contact)
    }
}

impl Drop for Stills {
    fn drop(&mut self) {
        // never waits: the worker ends when its queue closes
        drop(self.tx.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: u32, h: u32, bars: u32) -> FullFrame {
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let p = ((y * w + x) * 4) as usize;
                let v = if y < bars || y >= h - bars { 0 } else if (x / 8 + y / 8) % 2 == 0 { 60 } else { 200 };
                bgra[p..p + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        FullFrame { width: w, height: h, bgra }
    }

    #[test]
    fn stills_are_judged_saved_and_sheeted() {
        let dir = std::env::temp_dir().join(format!("bench-win-stills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let calls = Arc::new(Mutex::new(0usize));
        let c2 = calls.clone();
        let st = Stills::start_with(&dir, move |_| {
            let mut c = c2.lock().unwrap();
            *c += 1;
            // the fourth grab: the idle camera's bars (5.6% of 720)
            Ok(frame(1280, 720, if *c == 4 { 40 } else { 0 }))
        });
        st.grab("a-shot", "A shot", "a-shot", 0);
        st.grab("a-shot", "A shot", "a-shot", 1);
        let v = st.verdict("a-shot", Duration::from_secs(20));
        assert_eq!(v.samples, 2);
        assert!(!v.idle_camera() && !v.softened(), "{v:?}");
        st.grab("b-shot", "B shot", "b-shot", 0);
        st.grab("b-shot", "B shot", "b-shot", 1);
        let v = st.verdict("b-shot", Duration::from_secs(20));
        assert!(v.idle_camera(), "{v:?}");
        let (all, contact) = st.finish(Duration::from_secs(20));
        assert_eq!(all.len(), 4);
        assert!(all.iter().all(|s| s.error.is_none() && s.file.is_some()), "{all:?}");
        for f in ["stills/a-shot-0.jpg", "stills/a-shot-1.jpg", "stills/b-shot-0.jpg", "stills/contact.jpg"] {
            assert!(dir.join(f).is_file(), "{f}");
        }
        assert!(!dir.join("stills/a-shot.jpg").exists(), "no copy of the first still");
        assert_eq!(contact.as_deref(), Some("stills/contact.jpg"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shrink_keeps_small_pictures_and_halves_4k() {
        let f = frame(64, 36, 0);
        assert_eq!(shrink_bgr(&f.bgra, 64, 36, 1920).0, 64);
        let (w, h, px) = shrink_bgr(&vec![255u8; 3840 * 2160 * 4], 3840, 2160, 1920);
        assert_eq!((w, h, px.len()), (1920, 1080, 1920 * 1080 * 3));
    }
}
