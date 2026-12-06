// SPDX-License-Identifier: GPL-3.0-or-later
//! The run's video: Windows Graphics Capture of the started game's own window (by its HWND, never
//! the desktop), scaled on the GPU and encoded to H.264 in an MP4 by Windows' own Media Foundation
//! encoder. No focus change, no input, no third-party binaries.
//!
//! Threads: the capture thread takes the newest compositor frame at each tick of a fixed clock
//! (`fps`), crops it to the client area, scales and converts it to NV12 with the D3D11 video
//! processor and reads that back (about 1.4 MB a frame at 1280x720). A static window sends no new
//! frames, so the last one is repeated: the video has one frame per tick and its time is the
//! harness clock minus `start_epoch`. Frames go to the encoder thread through a queue of
//! [`QUEUE`] frames; when it is full the frame is dropped (counted), never waited for. Stills are
//! kept in memory at their requested time and written as JPEG (WIC) with a contact sheet when the
//! recorder stops, after the game has closed.
//!
//! Stopping is bounded (defect 23: a run sat for 44 minutes in the recorder's stop after the game
//! window had gone, its MP4 never finished). The MP4 no longer depends on the capture: when the
//! capture loop ends (stop asked, or the window gone) it closes the encoder's queue before any
//! other call, and the encoder finishes the MP4 at once; Windows Graphics Capture's session and
//! frame pool are closed only after that. If the capture thread stops answering (a capture call
//! that never returns), [`Recorder::stop`] tells the encoder to finish the MP4 without it after
//! [`CAPTURE_GRACE`]. The whole stop waits at most [`VideoOptions::stop_timeout`] for the MP4; a
//! step that has not finished by then is named in `stuck` and its thread is left behind, the
//! video is `failed` when the MP4 could not be finished, and the stills (kept in memory) are
//! written all the same.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};
use windows::core::{Interface, PCWSTR};
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{FILETIME, HMODULE, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IsWindow};

use crate::util::wide;
use crate::Result;

/// Frames waiting for the encoder before new ones are dropped.
pub const QUEUE: usize = 4;
/// The default: the recorder's own CPU (capture, encoder and its worker threads) above this share
/// of one core flags `VIDEO_COST_HIGH` (`[video] cost_high_core_share`).
pub const COST_HIGH_CORE_SHARE: f64 = 0.25;
/// Dropped frames above this share of the ticks also flag `VIDEO_COST_HIGH`.
pub const COST_HIGH_DROP_SHARE: f64 = 0.05;
/// The default bound of [`Recorder::stop`]: the MP4 finished and the capture ended, or the video is
/// `failed` and the run goes on.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(20);
/// How long [`Recorder::stop`] waits for the capture loop to end before the encoder is told to
/// finish the MP4 without it (the loop normally ends within one tick).
pub const CAPTURE_GRACE: Duration = Duration::from_secs(5);
/// How long [`Recorder::stop`] waits for the capture to close once the MP4 is finished.
const TEARDOWN_WAIT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone)]
pub struct VideoOptions {
    pub fps: u32,
    pub max_width: u32,
    /// H.264 bits a second; `None`: about 0.12 bit a pixel a frame, 400 kbit/s to 4 Mbit/s.
    pub bitrate: Option<u32>,
    pub source: Source,
    pub cost_high_core_share: f64,
    /// The most [`Recorder::stop`] waits for the MP4 (default [`STOP_TIMEOUT`]); the stills are
    /// written after it.
    pub stop_timeout: Duration,
    /// Tests only: make one step of the recorder never return.
    #[doc(hidden)]
    pub fault: Option<Fault>,
}

/// A step that never returns, for the tests of the bounded stop.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The encoder's `Finalize` never returns.
    FinalizeHangs,
    /// Closing the capture (after the MP4 is finished) never returns.
    TeardownHangs,
    /// The capture loop stops answering a few frames in (a capture call that never returns).
    CaptureHangs,
}

/// Block this thread for good (a fault under test); the thread is abandoned by its waiter.
fn hang() -> ! {
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

/// Where the pictures come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Windows Graphics Capture of the window: the only source a run uses.
    Wgc,
    /// The window's own device context (GDI BitBlt of the client area), for tests on a private
    /// desktop, where Windows Graphics Capture refuses windows (the compositor does not draw a
    /// desktop that is not shown). It reads what the window painted; a busy window stalls it.
    WindowDc,
}

impl Default for VideoOptions {
    fn default() -> Self {
        VideoOptions { fps: 10, max_width: 1280, bitrate: None, source: Source::Wgc, cost_high_core_share: COST_HIGH_CORE_SHARE,
                       stop_timeout: STOP_TIMEOUT, fault: None }
    }
}

struct WgcGrab {
    rt_device: IDirect3DDevice,
    _item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    pool_size: SizeInt32,
    border_disabled: bool,
}

impl WgcGrab {
    unsafe fn new(hwnd: HWND, device: &ID3D11Device) -> Result<WgcGrab> {
        unsafe {
            if !GraphicsCaptureSession::IsSupported()? {
                return Err("Windows Graphics Capture is not supported on this system".into());
            }
            let dxgi: IDXGIDevice = device.cast()?;
            let rt_device: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
            let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem = interop.CreateForWindow(hwnd).map_err(|e| crate::Error(format!("capture item for the window: {}", crate::Error::from(e))))?;
            let mut size = item.Size()?;
            if size.Width <= 0 || size.Height <= 0 {
                // no compositor size yet: the window rectangle; the pool follows ContentSize later
                let mut r = RECT::default();
                let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut r);
                size = SizeInt32 { Width: (r.right - r.left).max(1), Height: (r.bottom - r.top).max(1) };
            }
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&rt_device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)
                .map_err(|e| crate::Error(format!("frame pool {}x{}: {}", size.Width, size.Height, crate::Error::from(e))))?;
            let session = pool.CreateCaptureSession(&item).map_err(|e| crate::Error(format!("capture session (a window on a desktop that is not shown cannot be captured): {}", crate::Error::from(e))))?;
            let _ = session.SetIsCursorCaptureEnabled(false);
            // no yellow capture border where Windows allows it
            let border_disabled = session.SetIsBorderRequired(false).is_ok() && !session.IsBorderRequired().unwrap_or(true);
            Ok(WgcGrab { rt_device, _item: item, pool, session, pool_size: size, border_disabled })
        }
    }
}

struct DcGrab {
    tex: Option<(ID3D11Texture2D, u32, u32)>,
}

enum Grab {
    Wgc(WgcGrab),
    Dc(DcGrab),
}

impl Grab {
    /// The newest picture as NV12, or None when the window sent nothing new.
    fn next(&mut self, hwnd: HWND, gpu: &mut Gpu) -> Result<Option<Vec<u8>>> {
        match self {
            Grab::Wgc(w) => {
                let mut newest = None;
                while let Ok(f) = w.pool.TryGetNextFrame() {
                    newest = Some(f);
                }
                let Some(f) = newest else { return Ok(None) };
                let cs = f.ContentSize()?;
                if cs.Width != w.pool_size.Width || cs.Height != w.pool_size.Height {
                    w.pool_size = SizeInt32 { Width: cs.Width.max(1), Height: cs.Height.max(1) };
                    w.pool.Recreate(&w.rt_device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, w.pool_size)?;
                }
                let tex: ID3D11Texture2D = unsafe { f.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()? };
                let crop = client_crop(hwnd).unwrap_or((0, 0, cs.Width, cs.Height));
                gpu.convert(&tex, crop).map(Some)
            }
            Grab::Dc(d) => unsafe {
                let mut cr = RECT::default();
                GetClientRect(hwnd, &mut cr)?;
                let (w, h) = (cr.right.max(1) as u32, cr.bottom.max(1) as u32);
                let px = window_dc_bgra(hwnd, w, h)?;
                if d.tex.as_ref().map(|t| (t.1, t.2) != (w, h)).unwrap_or(true) {
                    let td = D3D11_TEXTURE2D_DESC {
                        Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, CPUAccessFlags: 0, MiscFlags: 0,
                    };
                    let mut t = None;
                    gpu.device.CreateTexture2D(&td, None, Some(&mut t))?;
                    d.tex = Some((t.ok_or("no texture")?, w, h));
                }
                let (t, _, _) = d.tex.as_ref().unwrap();
                gpu.ctx.UpdateSubresource(t, 0, None, px.as_ptr() as *const _, w * 4, w * h * 4);
                gpu.convert(t, (0, 0, w as i32, h as i32)).map(Some)
            },
        }
    }
}

/// The client area of `hwnd` read from its device context, top-down BGRA.
unsafe fn window_dc_bgra(hwnd: HWND, w: u32, h: u32) -> Result<Vec<u8>> {
    unsafe {
        let wdc = GetDC(Some(hwnd));
        if wdc.is_invalid() {
            return Err("GetDC failed".into());
        }
        let mdc = CreateCompatibleDC(Some(wdc));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w as i32, biHeight: -(h as i32),
                biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let r = CreateDIBSection(Some(mdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
        let out = match r {
            Ok(bmp) => {
                let old = SelectObject(mdc, bmp.into());
                let ok = BitBlt(mdc, 0, 0, w as i32, h as i32, Some(wdc), 0, 0, SRCCOPY).is_ok();
                let _ = GdiFlush();
                let v = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize).to_vec();
                SelectObject(mdc, old);
                let _ = DeleteObject(bmp.into());
                if ok { Ok(v) } else { Err(crate::Error("BitBlt from the window failed".into())) }
            }
            Err(e) => Err(e.into()),
        };
        let _ = DeleteDC(mdc);
        ReleaseDC(Some(hwnd), wdc);
        out
    }
}

/// What the recorder did, for run.json's `video`.
#[derive(Debug, Clone, Serialize, Default)]
pub struct VideoResult {
    /// "recorded" or "failed".
    pub status: String,
    pub error: Option<String>,
    pub path: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub encoder: String,
    /// Harness clock (epoch seconds) of the video's time 0.
    pub start_epoch: Option<f64>,
    pub duration_s: f64,
    pub ticks: u64,
    pub frames_written: u64,
    pub frames_dropped: u64,
    /// New frames the compositor delivered (a static window delivers none; the last is repeated).
    pub frames_captured: u64,
    pub window_closed: bool,
    pub border_disabled: bool,
    pub capture_cpu_s: f64,
    pub encoder_cpu_s: f64,
    /// The encoder's worker threads and the graphics driver's threads started for the recorder
    /// (by thread start module; shared thread-pool threads are not counted).
    pub worker_cpu_s: f64,
    /// Capture, encoder and worker thread CPU over the recording, as a share of one core.
    pub cpu_core_share: f64,
    pub cost_high: bool,
    /// Seconds [`Recorder::stop`] took.
    pub stop_s: f64,
    /// A recorder step that did not finish within its bound; its thread was left behind. With
    /// `status` "recorded" the MP4 is still complete (the capture was stuck, not the encoder).
    pub stuck: Option<String>,
    /// The MP4's index was written (it plays); false leaves an unfinished file.
    pub mp4_finished: bool,
    pub stills: Vec<StillFile>,
    pub contact: Option<String>,
    pub still_errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StillFile {
    pub id: String,
    pub label: String,
    pub file: String,
    pub video_s: f64,
}

struct StillReq {
    id: String,
    label: String,
    t: f64,
    taken: Option<(Arc<Vec<u8>>, f64)>,
}

struct Shared {
    stills: Mutex<Vec<StillReq>>,
    start_epoch: Mutex<Option<f64>>,
    /// What the capture thread is doing (named in `stuck` when it does not answer).
    stage: Mutex<&'static str>,
    /// What the encoder thread is doing.
    enc_stage: Mutex<&'static str>,
    /// The output picture size, once known.
    size: Mutex<(u32, u32)>,
    ticks: AtomicU64,
    written: AtomicU64,
    window_closed: AtomicBool,
    /// Set by [`Recorder::stop`] when the capture thread does not answer: the encoder finishes the
    /// MP4 with the frames it has instead of waiting for the capture's queue to close.
    finish_now: AtomicBool,
    /// The newest captured picture (NV12, output size) and its harness time (epoch seconds): the
    /// runner's picture check (defect 30). An `Arc` swap per captured frame, no copy.
    latest: Mutex<Option<(f64, Arc<Vec<u8>>)>>,
}

impl Shared {
    fn new() -> Shared {
        Shared { stills: Mutex::new(vec![]), start_epoch: Mutex::new(None), stage: Mutex::new("starting"), enc_stage: Mutex::new("starting"),
                 size: Mutex::new((0, 0)), ticks: AtomicU64::new(0), written: AtomicU64::new(0), window_closed: AtomicBool::new(false),
                 finish_now: AtomicBool::new(false), latest: Mutex::new(None) }
    }
    fn set(m: &Mutex<&'static str>, s: &'static str) {
        *m.lock().unwrap_or_else(|e| e.into_inner()) = s;
    }
    fn get(m: &Mutex<&'static str>) -> &'static str {
        *m.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// What the capture loop measured, handed over when it ends (before the capture is closed).
struct CaptureEnd {
    ticks: u64,
    dropped: u64,
    captured: u64,
    window_closed: bool,
    error: Option<String>,
    capture_cpu_s: f64,
}

/// The capture thread's answer to [`Recorder::start`].
struct Ready {
    encoder: String,
    border_disabled: bool,
    out: (u32, u32),
    /// The encoder's result: the MP4 finished (or not), straight from the encoder thread.
    enc_done: Receiver<EncodeEnd>,
}

pub struct Recorder {
    stop: Arc<AtomicBool>,
    shared: Arc<Shared>,
    /// The capture loop's figures, sent when it ends.
    capture_done: Receiver<CaptureEnd>,
    enc_done: Receiver<EncodeEnd>,
    thread: Option<std::thread::JoinHandle<()>>,
    dir: PathBuf,
    file: String,
    opt: VideoOptions,
    encoder: String,
    border_disabled: bool,
    out: (u32, u32),
}

fn epoch() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn thread_cpu_s() -> f64 {
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe {
        if GetThreadTimes(GetCurrentThread(), &mut c, &mut e, &mut k, &mut u).is_err() {
            return 0.0;
        }
    }
    let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e7;
    t(k) + t(u)
}

/// The output size for a client area: at most `max_width` wide, aspect kept, both even.
pub fn output_size(client: (u32, u32), max_width: u32) -> (u32, u32) {
    let (w, h) = (client.0.max(2), client.1.max(2));
    let (ow, oh) = if w > max_width.max(16) {
        let ow = max_width.max(16);
        (ow, ((h as f64) * ow as f64 / w as f64).round() as u32)
    } else {
        (w, h)
    };
    (ow.max(2) & !1, oh.max(2) & !1)
}

/// The client area of `hwnd` inside its captured (DWM frame bounds) image: x, y, w, h.
fn client_crop(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    unsafe {
        let mut r = RECT::default();
        DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).ok()?;
        let mut pt = POINT { x: 0, y: 0 };
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt);
        let mut cr = RECT::default();
        GetClientRect(hwnd, &mut cr).ok()?;
        Some((pt.x - r.left, pt.y - r.top, cr.right, cr.bottom))
    }
}

impl Recorder {
    /// Start recording `hwnd` into `dir/file`. Fails (with the reason) when capture or the encoder
    /// cannot start; never touches focus or input. The capture thread joins the calling thread's
    /// desktop (a private test desktop in tests).
    pub fn start(hwnd: isize, dir: &Path, file: &str, opt: VideoOptions) -> Result<Recorder> {
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Shared::new());
        let (ready_tx, ready_rx) = sync_channel::<std::result::Result<Ready, String>>(1);
        let (done_tx, done_rx) = sync_channel::<CaptureEnd>(1);
        let path = dir.join(file);
        let desk = crate::desktop::current_thread_desktop();
        let before = thread_cpu_map();
        let (s2, sh2, opt2) = (stop.clone(), shared.clone(), opt.clone());
        let thread = std::thread::Builder::new()
            .name("video-capture".into())
            .spawn(move || {
                if let Some(d) = desk {
                    if crate::desktop::current_thread_desktop() != Some(d) {
                        let _ = crate::desktop::attach_thread(d);
                    }
                }
                capture_thread(HWND(hwnd as *mut _), path, opt2, s2, sh2, ready_tx, done_tx, before)
            })
            .map_err(|e| crate::Error(format!("video thread: {e}")))?;
        match ready_rx.recv_timeout(Duration::from_secs(15)) {
            Ok(Ok(r)) => Ok(Recorder { stop, shared, capture_done: done_rx, enc_done: r.enc_done, thread: Some(thread), dir: dir.to_path_buf(),
                                       file: file.into(), opt, encoder: r.encoder, border_disabled: r.border_disabled, out: r.out }),
            Ok(Err(e)) => {
                // the setup failed: the thread is ending (never waited for without a bound)
                stop.store(true, Ordering::SeqCst);
                shared.finish_now.store(true, Ordering::SeqCst);
                let t0 = Instant::now();
                while !thread.is_finished() && t0.elapsed() < Duration::from_secs(5) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(crate::Error(e))
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                shared.finish_now.store(true, Ordering::SeqCst);
                Err(crate::Error("the video recorder did not start within 15 s".into()))
            }
        }
    }

    /// Keep a still named `id` (file `stills/<id>.jpg`, `label` on the contact sheet) from the
    /// first tick at or after harness time `t` (epoch seconds).
    pub fn still_at(&self, id: &str, label: &str, t: f64) {
        let mut s = self.shared.stills.lock().unwrap_or_else(|e| e.into_inner());
        if !s.iter().any(|r| r.id == id) {
            s.push(StillReq { id: id.into(), label: label.into(), t, taken: None });
        }
    }

    /// The newest captured picture: (harness time, width, height, NV12 bytes), once a frame was
    /// captured. Cheap (an `Arc` clone).
    pub fn latest_frame(&self) -> Option<(f64, u32, u32, Arc<Vec<u8>>)> {
        let l = self.shared.latest.lock().unwrap_or_else(|e| e.into_inner()).clone();
        l.map(|(t, b)| (t, self.out.0, self.out.1, b))
    }

    /// The harness time of the video's first frame (once recording).
    pub fn start_epoch(&self) -> Option<f64> {
        *self.shared.start_epoch.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Stop, finish the MP4 and write the stills and the contact sheet. Bounded: the MP4 is waited
    /// for at most the recorder's `stop_timeout`, then the stills are written. A capture thread
    /// that does not answer within [`CAPTURE_GRACE`] is left behind (named in `stuck`) and the
    /// encoder finishes the MP4 without it; an encoder that does not finish in time leaves the
    /// video `failed` with an unfinished MP4.
    pub fn stop(mut self) -> VideoResult {
        let t0 = Instant::now();
        let limit = self.opt.stop_timeout;
        self.stop.store(true, Ordering::SeqCst);
        let mut stuck: Option<String> = None;
        let cap = match self.capture_done.recv_timeout(CAPTURE_GRACE.min(limit)) {
            Ok(c) => Some(c),
            Err(_) => {
                stuck = Some(format!("the window capture ({})", Shared::get(&self.shared.stage)));
                self.shared.finish_now.store(true, Ordering::SeqCst);
                None
            }
        };
        let enc = match self.enc_done.recv_timeout(limit.saturating_sub(t0.elapsed())) {
            Ok(e) => Ok(e),
            Err(RecvTimeoutError::Timeout) => {
                let step = Shared::get(&self.shared.enc_stage);
                stuck = Some(match stuck {
                    Some(s) => format!("{s}; the encoder ({step})"),
                    None => format!("the encoder ({step})"),
                });
                Err(format!("the MP4 was not finished within {} s (the encoder was {step}); the MP4 is unfinished", limit.as_secs_f64()))
            }
            Err(RecvTimeoutError::Disconnected) => Err(format!("the encoder thread ended without finishing the MP4 ({})", Shared::get(&self.shared.enc_stage))),
        };
        // the capture's teardown (closing the capture session and frame pool) follows the MP4:
        // waited for briefly, then left behind
        if let (Some(t), true) = (self.thread.take(), cap.is_some()) {
            let until = TEARDOWN_WAIT.min(limit.saturating_sub(t0.elapsed()));
            let t1 = Instant::now();
            while !t.is_finished() && t1.elapsed() < until {
                std::thread::sleep(Duration::from_millis(20));
            }
            if t.is_finished() {
                let _ = t.join();
            } else if stuck.is_none() {
                stuck = Some(format!("the window capture ({})", Shared::get(&self.shared.stage)));
            }
        }
        let fps = self.opt.fps.clamp(1, 60);
        let r3 = |v: f64| (v * 1000.0).round() / 1000.0;
        let (ticks, dropped, captured, window_closed, cap_error, capture_cpu) = match &cap {
            Some(c) => (c.ticks, c.dropped, c.captured, c.window_closed, c.error.clone(), c.capture_cpu_s),
            None => (self.shared.ticks.load(Ordering::SeqCst), 0, 0, self.shared.window_closed.load(Ordering::SeqCst), None, 0.0),
        };
        let (written, finalized, enc_error, enc_cpu, worker_cpu) = match &enc {
            Ok(e) => (e.written, e.finalized, e.error.clone(), e.cpu_s, e.worker_cpu_s),
            Err(why) => (self.shared.written.load(Ordering::SeqCst), false, Some(why.clone()), 0.0, 0.0),
        };
        // 1.0.22: "the encoder stopped" (the capture's view) carries the encoder's own reason (the
        // larp run of 2026-12-06: its encoder failed when Windows' commit ran out, and only the
        // capture's words were kept)
        let error = match (cap_error, enc_error) {
            (Some(c), Some(e)) if c == ENCODER_STOPPED => Some(format!("{c}: {e}")),
            (c, e) => c.or(e),
        }.or_else(|| (written == 0).then(|| "no frame was written".into()));
        // the capture loop's running time: one tick a period (late ticks counted as dropped)
        let wall = ticks as f64 / fps as f64;
        let cpu = capture_cpu + enc_cpu + worker_cpu;
        let share = if wall > 0.0 { cpu / wall } else { 0.0 };
        let drop_share = if ticks > 0 { dropped as f64 / ticks as f64 } else { 0.0 };
        let mut res = VideoResult {
            status: if error.is_none() { "recorded" } else { "failed" }.into(),
            error, path: Some(self.file.clone()), width: self.out.0, height: self.out.1, fps, encoder: self.encoder.clone(),
            start_epoch: self.start_epoch(), duration_s: r3(ticks as f64 / fps as f64), ticks, frames_written: written, frames_dropped: dropped,
            frames_captured: captured, window_closed, border_disabled: self.border_disabled,
            capture_cpu_s: r3(capture_cpu), encoder_cpu_s: r3(enc_cpu), worker_cpu_s: r3(worker_cpu), cpu_core_share: r3(share),
            cost_high: share > self.opt.cost_high_core_share || drop_share > COST_HIGH_DROP_SHARE,
            stop_s: r3(t0.elapsed().as_secs_f64()), stuck, mp4_finished: finalized, stills: vec![], contact: None, still_errors: vec![],
        };
        let reqs: Vec<StillReq> = std::mem::take(&mut *self.shared.stills.lock().unwrap_or_else(|e| e.into_inner()));
        let taken: Vec<(String, String, Arc<Vec<u8>>, f64)> = reqs.into_iter().filter_map(|r| r.taken.map(|(b, v)| (r.id, r.label, b, v))).collect();
        let (w, h) = self.out;
        if !taken.is_empty() && w > 0 && h > 0 {
            let sdir = self.dir.join("stills");
            let _ = std::fs::create_dir_all(&sdir);
            let _com = ComGuard::init();
            let mut thumbs = vec![];
            for (id, label, nv12, vs) in &taken {
                let bgr = nv12_to_bgr(nv12, w as usize, h as usize);
                let name = format!("{}.jpg", safe_name(id));
                match write_jpeg(&sdir.join(&name), &bgr, w, h, 3) {
                    Ok(()) => res.stills.push(StillFile { id: id.clone(), label: label.clone(), file: format!("stills/{name}"), video_s: (vs * 1000.0).round() / 1000.0 }),
                    Err(e) => res.still_errors.push(format!("{id}: {e}")),
                }
                thumbs.push((label.clone(), bgr));
            }
            match contact_sheet(&sdir.join("contact.jpg"), &thumbs, w, h) {
                Ok(()) => res.contact = Some("stills/contact.jpg".into()),
                Err(e) => res.still_errors.push(format!("contact sheet: {e}")),
            }
        }
        res
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        // never waits: a recorder dropped without stop() (an error path) is left to end by itself;
        // the encoder finishes the MP4 even if the capture does not answer
        self.stop.store(true, Ordering::SeqCst);
        self.shared.finish_now.store(true, Ordering::SeqCst);
    }
}

fn safe_name(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' }).collect()
}

pub(crate) struct ComGuard(bool);
impl ComGuard {
    pub(crate) fn init() -> ComGuard {
        // this thread's CoUninitialize must never be the MTA's last (defect 32: GraphicsCapture.dll
        // was unloaded under the windows crate's cached capture factory; the next launch crashed)
        crate::util::hold_mta();
        ComGuard(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() })
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct MfGuard;
impl MfGuard {
    fn start() -> Result<MfGuard> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL)? };
        Ok(MfGuard)
    }
}
impl Drop for MfGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

struct Gpu {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext,
    vp: ID3D11VideoProcessor,
    venum: ID3D11VideoProcessorEnumerator,
    out_view: ID3D11VideoProcessorOutputView,
    out_tex: ID3D11Texture2D,
    staging: ID3D11Texture2D,
    /// Our copy of the client area, the video processor's input; rebuilt when the client resizes.
    src: Option<(ID3D11Texture2D, ID3D11VideoProcessorInputView, u32, u32)>,
    out: (u32, u32),
}

impl Gpu {
    fn new(device: ID3D11Device, ctx: ID3D11DeviceContext, in_size: (u32, u32), out: (u32, u32)) -> Result<Gpu> {
        unsafe {
            let vdev: ID3D11VideoDevice = device.cast()?;
            let vctx: ID3D11VideoContext = ctx.cast()?;
            // the processor's nominal input size; any input size is scaled at Blt time
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                InputWidth: in_size.0.max(2),
                InputHeight: in_size.1.max(2),
                OutputFrameRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                OutputWidth: out.0,
                OutputHeight: out.1,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
            };
            let venum = vdev.CreateVideoProcessorEnumerator(&desc)?;
            let vp = vdev.CreateVideoProcessor(&venum, 0)?;
            let td = D3D11_TEXTURE2D_DESC {
                Width: out.0, Height: out.1, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32, CPUAccessFlags: 0, MiscFlags: 0,
            };
            let mut out_tex = None;
            device.CreateTexture2D(&td, None, Some(&mut out_tex))?;
            let out_tex = out_tex.ok_or("no output texture")?;
            let sd = D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..td };
            let mut staging = None;
            device.CreateTexture2D(&sd, None, Some(&mut staging))?;
            let staging = staging.ok_or("no staging texture")?;
            let ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC { ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D, ..Default::default() };
            let mut out_view = None;
            vdev.CreateVideoProcessorOutputView(&out_tex, &venum, &ovd, Some(&mut out_view))?;
            let out_view = out_view.ok_or("no output view")?;
            if let Ok(v1) = vctx.cast::<ID3D11VideoContext1>() {
                v1.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
                v1.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            }
            let black = D3D11_VIDEO_COLOR { Anonymous: D3D11_VIDEO_COLOR_0 { RGBA: D3D11_VIDEO_COLOR_RGBA { R: 0.0, G: 0.0, B: 0.0, A: 1.0 } } };
            vctx.VideoProcessorSetOutputBackgroundColor(&vp, false, &black);
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
            Ok(Gpu { device, ctx, vdev, vctx, vp, venum, out_view, out_tex, staging, src: None, out })
        }
    }

    /// Crop `frame` (the captured window image) to `crop`, scale it into the output (aspect kept,
    /// black bars) and read the NV12 picture back.
    fn convert(&mut self, frame: &ID3D11Texture2D, crop: (i32, i32, i32, i32)) -> Result<Vec<u8>> {
        unsafe {
            let mut fd = D3D11_TEXTURE2D_DESC::default();
            frame.GetDesc(&mut fd);
            let x0 = crop.0.clamp(0, fd.Width as i32 - 1) as u32;
            let y0 = crop.1.clamp(0, fd.Height as i32 - 1) as u32;
            let w = (crop.2.max(1) as u32).min(fd.Width - x0).max(1);
            let h = (crop.3.max(1) as u32).min(fd.Height - y0).max(1);
            if self.src.as_ref().map(|s| (s.2, s.3) != (w, h)).unwrap_or(true) {
                let td = D3D11_TEXTURE2D_DESC {
                    Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32, CPUAccessFlags: 0, MiscFlags: 0,
                };
                let mut t = None;
                self.device.CreateTexture2D(&td, None, Some(&mut t))?;
                let t = t.ok_or("no source texture")?;
                let ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0, ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
                };
                let mut v = None;
                self.vdev.CreateVideoProcessorInputView(&t, &self.venum, &ivd, Some(&mut v))?;
                self.src = Some((t, v.ok_or("no input view")?, w, h));
                // aspect kept: the picture centred, the rest black
                let (ow, oh) = (self.out.0 as f64, self.out.1 as f64);
                let s = (ow / w as f64).min(oh / h as f64);
                let (dw, dh) = ((w as f64 * s).round() as i32, (h as f64 * s).round() as i32);
                let (dx, dy) = ((self.out.0 as i32 - dw) / 2, (self.out.1 as i32 - dh) / 2);
                let src_rc = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
                let dst_rc = RECT { left: dx, top: dy, right: dx + dw, bottom: dy + dh };
                self.vctx.VideoProcessorSetStreamSourceRect(&self.vp, 0, true, Some(&src_rc));
                self.vctx.VideoProcessorSetStreamDestRect(&self.vp, 0, true, Some(&dst_rc));
            }
            let (src_tex, src_view, _, _) = self.src.as_ref().unwrap();
            let bx = D3D11_BOX { left: x0, top: y0, front: 0, right: x0 + w, bottom: y0 + h, back: 1 };
            self.ctx.CopySubresourceRegion(src_tex, 0, 0, 0, 0, frame, 0, Some(&bx));
            let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: std::mem::ManuallyDrop::new(Some(src_view.clone())),
                ..Default::default()
            };
            let streams = [stream];
            let r = self.vctx.VideoProcessorBlt(&self.vp, &self.out_view, 0, &streams);
            let [mut s] = streams;
            std::mem::ManuallyDrop::drop(&mut s.pInputSurface);
            r?;
            self.ctx.CopyResource(&self.staging, &self.out_tex);
            self.read_nv12()
        }
    }

    fn read_nv12(&self) -> Result<Vec<u8>> {
        let (w, h) = (self.out.0 as usize, self.out.1 as usize);
        let mut buf = vec![0u8; w * h * 3 / 2];
        unsafe {
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let pitch = m.RowPitch as usize;
            let base = m.pData as *const u8;
            for y in 0..h {
                std::ptr::copy_nonoverlapping(base.add(y * pitch), buf.as_mut_ptr().add(y * w), w);
            }
            let uv = base.add(pitch * h);
            for y in 0..h / 2 {
                std::ptr::copy_nonoverlapping(uv.add(y * pitch), buf.as_mut_ptr().add(w * h + y * w), w);
            }
            self.ctx.Unmap(&self.staging, 0);
        }
        Ok(buf)
    }
}

/// A black NV12 frame (studio range).
fn black_nv12(w: u32, h: u32) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    let mut b = vec![16u8; w * h * 3 / 2];
    b[w * h..].fill(128);
    b
}

struct Frame {
    idx: u64,
    data: Arc<Vec<u8>>,
}

/// The capture loop's words when the encoder thread is gone (its own reason follows them).
const ENCODER_STOPPED: &str = "the encoder stopped";

struct EncodeEnd {
    written: u64,
    /// `Finalize` returned: the MP4 has its index.
    finalized: bool,
    error: Option<String>,
    cpu_s: f64,
    worker_cpu_s: f64,
}

#[allow(clippy::too_many_arguments)]
fn capture_thread(hwnd: HWND, path: PathBuf, opt: VideoOptions, stop: Arc<AtomicBool>, shared: Arc<Shared>,
                  ready: SyncSender<std::result::Result<Ready, String>>, done: SyncSender<CaptureEnd>, before: std::collections::HashMap<u32, f64>) {
    let my_tid = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
    let _com = ComGuard::init();
    // ---- setup: any failure here is the start error
    let setup = (|| -> Result<(Grab, Gpu)> {
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                return Err("the game window is gone".into());
            }
            // a minimized window sends no frames: the run's window guard puts it back behind the
            // other windows within a quarter second (crate::winguard)
            if !crate::winguard::wait_not_minimized(hwnd.0 as isize, crate::winguard::RESTORE_WAIT) {
                return Err(format!("the game window is minimized and was not put back within {} s", crate::winguard::RESTORE_WAIT.as_secs()).into());
            }
            let mut device = None;
            let mut ctx = None;
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(),
                              D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT, None, D3D11_SDK_VERSION,
                              Some(&mut device), None, Some(&mut ctx))?;
            let (device, ctx) = (device.ok_or("no D3D11 device")?, ctx.ok_or("no D3D11 context")?);
            let mut cr = RECT::default();
            GetClientRect(hwnd, &mut cr)?;
            let grab = match opt.source {
                Source::Wgc => Grab::Wgc(WgcGrab::new(hwnd, &device)?),
                Source::WindowDc => Grab::Dc(DcGrab { tex: None }),
            };
            let client = ((cr.right.max(2)) as u32, (cr.bottom.max(2)) as u32);
            let out = output_size(client, opt.max_width);
            let gpu = Gpu::new(device, ctx, client, out).map_err(|e| crate::Error(format!("video processor {client:?} -> {out:?}: {e}")))?;
            if let Grab::Wgc(w) = &grab {
                w.session.StartCapture().map_err(|e| crate::Error(format!("start capture: {}", crate::Error::from(e))))?;
            }
            Ok((grab, gpu))
        }
    })();
    let (mut grab, mut gpu) = match setup {
        Ok(s) => s,
        Err(e) => {
            let _ = ready.send(Err(format!("video capture could not start: {e}")));
            return;
        }
    };
    let border_disabled = match &grab {
        Grab::Wgc(w) => w.border_disabled,
        Grab::Dc(_) => true,
    };
    let out = gpu.out;
    let fps = opt.fps.clamp(1, 60);
    let bitrate = opt.bitrate.unwrap_or_else(|| ((out.0 as f64 * out.1 as f64 * fps as f64 * 0.12) as u32).clamp(400_000, 4_000_000));
    *shared.size.lock().unwrap_or_else(|e| e.into_inner()) = out;
    let (tx, rx) = sync_channel::<Frame>(QUEUE);
    let (enc_ready_tx, enc_ready_rx) = sync_channel::<std::result::Result<String, String>>(1);
    let (enc_done_tx, enc_done_rx) = sync_channel::<EncodeEnd>(1);
    let enc = {
        let (path, sh, fault) = (path.clone(), shared.clone(), opt.fault);
        std::thread::Builder::new().name("video-encode".into())
            .spawn(move || encode_thread(path, out, fps, bitrate, rx, enc_ready_tx, enc_done_tx, sh, fault, before, my_tid))
    };
    if let Err(e) = enc {
        let _ = ready.send(Err(format!("video encoder thread: {e}")));
        return;
    }
    let encoder = match enc_ready_rx.recv_timeout(Duration::from_secs(15)) {
        Ok(Ok(n)) => n,
        Ok(Err(e)) => {
            let _ = ready.send(Err(format!("video encoder could not start: {e}")));
            return;
        }
        Err(_) => {
            drop(tx);
            shared.finish_now.store(true, Ordering::SeqCst);
            let _ = ready.send(Err("the video encoder did not start within 15 s".into()));
            return;
        }
    };
    let cpu0 = thread_cpu_s();
    let period = Duration::from_secs_f64(1.0 / fps as f64);
    let t_start = Instant::now();
    let start_epoch = epoch();
    *shared.start_epoch.lock().unwrap_or_else(|e| e.into_inner()) = Some(start_epoch);
    Shared::set(&shared.stage, "capturing frames");
    let _ = ready.send(Ok(Ready { encoder, border_disabled, out, enc_done: enc_done_rx }));
    let mut current: Arc<Vec<u8>> = Arc::new(black_nv12(out.0, out.1));
    let (mut k, mut dropped, mut captured, mut window_closed) = (0u64, 0u64, 0u64, false);
    let mut error: Option<String> = None;
    let mut convert_errors = 0u32;
    'run: loop {
        let due = t_start + period * k as u32;
        loop {
            if stop.load(Ordering::SeqCst) {
                break 'run;
            }
            let now = Instant::now();
            if now >= due {
                break;
            }
            std::thread::sleep((due - now).min(Duration::from_millis(50)));
        }
        // late by more than a tick (the machine stalled): those ticks are dropped frames
        let behind = ((Instant::now() - t_start).as_secs_f64() / period.as_secs_f64()).floor() as u64;
        if behind > k {
            dropped += behind - k;
            k = behind;
        }
        if !unsafe { IsWindow(Some(hwnd)).as_bool() } {
            window_closed = true;
            shared.window_closed.store(true, Ordering::SeqCst);
            break;
        }
        if opt.fault == Some(Fault::CaptureHangs) && k >= 3 {
            hang();
        }
        match grab.next(hwnd, &mut gpu) {
            Ok(Some(b)) => {
                captured += 1;
                current = Arc::new(b);
                *shared.latest.lock().unwrap_or_else(|e| e.into_inner()) = Some((epoch(), current.clone()));
            }
            Ok(None) => {}
            Err(e) => {
                convert_errors += 1;
                if convert_errors > 50 {
                    error = Some(format!("frames could not be captured: {e}"));
                    break;
                }
            }
        }
        let tick_epoch = start_epoch + k as f64 / fps as f64;
        {
            let mut s = shared.stills.lock().unwrap_or_else(|e| e.into_inner());
            for r in s.iter_mut().filter(|r| r.taken.is_none() && tick_epoch >= r.t) {
                r.taken = Some((current.clone(), k as f64 / fps as f64));
            }
        }
        match tx.try_send(Frame { idx: k, data: current.clone() }) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => dropped += 1,
            Err(TrySendError::Disconnected(_)) => {
                error = Some(ENCODER_STOPPED.into());
                break;
            }
        }
        k += 1;
        shared.ticks.store(k, Ordering::SeqCst);
    }
    // the MP4 first: closing the queue lets the encoder finish it now, before any capture call
    // (defect 23: closing the capture of a window that had gone never returned, and the MP4,
    // finished only after it, was lost)
    drop(tx);
    let capture_cpu_s = thread_cpu_s() - cpu0;
    let _ = done.send(CaptureEnd { ticks: k, dropped, captured, window_closed, error, capture_cpu_s });
    // then the capture: Windows Graphics Capture's session and frame pool. Its figures are already
    // with the waiter, which leaves this thread behind if closing them never returns.
    Shared::set(&shared.stage, "closing the capture session");
    if opt.fault == Some(Fault::TeardownHangs) {
        hang();
    }
    if let Grab::Wgc(w) = &grab {
        let _ = w.session.Close();
        let _ = w.pool.Close();
    }
    drop(grab);
    drop(gpu);
    Shared::set(&shared.stage, "stopped");
}

fn set_ratio(t: &IMFMediaType, key: &windows::core::GUID, a: u32, b: u32) -> Result<()> {
    unsafe { t.SetUINT64(key, ((a as u64) << 32) | b as u64)? };
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn encode_thread(path: PathBuf, out: (u32, u32), fps: u32, bitrate: u32, rx: Receiver<Frame>,
                 ready: SyncSender<std::result::Result<String, String>>, done: SyncSender<EncodeEnd>, shared: Arc<Shared>, fault: Option<Fault>,
                 before: std::collections::HashMap<u32, f64>, capture_tid: u32) {
    let own = [capture_tid, unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }];
    let _com = ComGuard::init();
    let cpu0 = thread_cpu_s();
    let setup = (|| -> Result<(MfGuard, IMFSinkWriter, u32)> {
        let mf = MfGuard::start()?;
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 2)?;
            let attrs = attrs.ok_or("no attributes")?;
            // the software encoder: predictable, and no GPU encoder session taken from the game
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 0)?;
            attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            let _ = std::fs::remove_file(&path);
            let w = wide(&path.to_string_lossy());
            let writer = MFCreateSinkWriterFromURL(PCWSTR(w.as_ptr()), None, &attrs)?;
            let ot = MFCreateMediaType()?;
            ot.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            ot.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            ot.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            ot.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            set_ratio(&ot, &MF_MT_FRAME_SIZE, out.0, out.1)?;
            set_ratio(&ot, &MF_MT_FRAME_RATE, fps, 1)?;
            set_ratio(&ot, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
            let idx = writer.AddStream(&ot)?;
            let it = MFCreateMediaType()?;
            it.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            it.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            it.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            it.SetUINT32(&MF_MT_DEFAULT_STRIDE, out.0)?;
            set_ratio(&it, &MF_MT_FRAME_SIZE, out.0, out.1)?;
            set_ratio(&it, &MF_MT_FRAME_RATE, fps, 1)?;
            set_ratio(&it, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
            // the encoder's fastest setting: a benchmark video needs to show the picture, not archive it
            let mut enc = None;
            MFCreateAttributes(&mut enc, 1)?;
            let enc = enc.ok_or("no attributes")?;
            enc.SetUINT32(&CODECAPI_AVEncCommonQualityVsSpeed, 0)?;
            writer.SetInputMediaType(idx, &it, &enc)?;
            writer.BeginWriting()?;
            Ok((mf, writer, idx))
        }
    })();
    let (mf, writer, idx) = match setup {
        Ok(s) => s,
        Err(e) => {
            let _ = ready.send(Err(e.to_string()));
            return;
        }
    };
    let _ = ready.send(Ok(format!("Media Foundation H.264 (software), {} kbit/s", bitrate / 1000)));
    let dur = 10_000_000i64 / fps as i64;
    let (mut written, mut error) = (0u64, None);
    Shared::set(&shared.enc_stage, "writing frames");
    loop {
        // the queue closes when the capture loop ends; a capture thread that stops answering is
        // not waited for once the recorder's stop asks the encoder to finish without it
        let f = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(f) => f,
            Err(RecvTimeoutError::Timeout) if shared.finish_now.load(Ordering::SeqCst) => break,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let r = (|| -> Result<()> {
            unsafe {
                let n = f.data.len() as u32;
                let buf = MFCreateMemoryBuffer(n)?;
                let mut p = std::ptr::null_mut();
                buf.Lock(&mut p, None, None)?;
                std::ptr::copy_nonoverlapping(f.data.as_ptr(), p, f.data.len());
                buf.Unlock()?;
                buf.SetCurrentLength(n)?;
                let s = MFCreateSample()?;
                s.AddBuffer(&buf)?;
                s.SetSampleTime(f.idx as i64 * dur)?;
                s.SetSampleDuration(dur)?;
                writer.WriteSample(idx, &s)?;
            }
            Ok(())
        })();
        match r {
            Ok(()) => {
                written += 1;
                shared.written.store(written, Ordering::SeqCst);
            }
            Err(e) => {
                error = Some(format!("encoder: {e}"));
                break;
            }
        }
    }
    // before Finalize, while the encoder's worker threads still exist
    let worker_cpu_s = worker_cpu_since(&before, &own);
    Shared::set(&shared.enc_stage, "finishing the MP4 (Finalize)");
    let mut finalized = false;
    if written > 0 {
        if fault == Some(Fault::FinalizeHangs) {
            hang();
        }
        match unsafe { writer.Finalize() } {
            Ok(()) => finalized = true,
            Err(e) => error = error.or(Some(format!("finishing the MP4: {e}"))),
        }
    }
    // the result before Media Foundation shuts down (MFShutdown waits for its own work queues)
    let _ = done.send(EncodeEnd { written, finalized, error, cpu_s: thread_cpu_s() - cpu0, worker_cpu_s });
    Shared::set(&shared.enc_stage, "shutting down Media Foundation (after the MP4)");
    drop(writer);
    drop(mf);
    Shared::set(&shared.enc_stage, "stopped");
}

/// NV12 (BT.709, studio range) to packed BGR, top-down.
pub fn nv12_to_bgr(nv12: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 3];
    let (yp, uvp) = nv12.split_at(w * h);
    for y in 0..h {
        for x in 0..w {
            let yy = (yp[y * w + x] as f32 - 16.0) * 1.164_383;
            let i = (y / 2) * w + (x & !1);
            let (u, v) = (uvp[i] as f32 - 128.0, uvp[i + 1] as f32 - 128.0);
            let r = yy + 1.792_741 * v;
            let g = yy - 0.213_249 * u - 0.532_909 * v;
            let b = yy + 2.112_402 * u;
            let o = (y * w + x) * 3;
            out[o] = b.clamp(0.0, 255.0) as u8;
            out[o + 1] = g.clamp(0.0, 255.0) as u8;
            out[o + 2] = r.clamp(0.0, 255.0) as u8;
        }
    }
    out
}

pub(crate) fn wic() -> Result<IWICImagingFactory> {
    Ok(unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? })
}

/// A JPEG of `px` (BGR when `bpp` is 3, BGRA ignored alpha when 4), top-down.
///
/// The JPEG encoder takes 24 bpp BGR only: asked for 32 bpp, `SetPixelFormat` quietly answers
/// 24 bpp and then reads the 32 bpp rows as 24 bpp ones (defect 19: the contact sheet came out
/// grey and striped, its fourth column cut off). 4 bpp input is packed to 24 bpp here, and a
/// format the encoder will not take is an error, never a misread.
pub(crate) fn write_jpeg(path: &Path, px: &[u8], w: u32, h: u32, bpp: u32) -> Result<()> {
    let packed;
    let px = if bpp == 4 {
        packed = px.chunks_exact(4).flat_map(|c| [c[0], c[1], c[2]]).collect::<Vec<u8>>();
        &packed[..]
    } else {
        px
    };
    if px.len() != (w * h * 3) as usize {
        return Err(format!("JPEG: {} bytes for {w}x{h} at 24 bpp", px.len()).into());
    }
    unsafe {
        let f = wic()?;
        let stream = f.CreateStream()?;
        let wp = wide(&path.to_string_lossy());
        stream.InitializeFromFilename(PCWSTR(wp.as_ptr()), 0x4000_0000 /* GENERIC_WRITE */)?;
        let enc = f.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        let mut props = None;
        enc.CreateNewFrame(&mut frame, &mut props)?;
        let frame = frame.ok_or("no JPEG frame")?;
        frame.Initialize(props.as_ref())?;
        frame.SetSize(w, h)?;
        let mut fmt = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut fmt)?;
        if fmt != GUID_WICPixelFormat24bppBGR {
            return Err("the JPEG encoder does not take 24 bpp BGR".into());
        }
        frame.WritePixels(h, w * 3, px)?;
        frame.Commit()?;
        enc.Commit()?;
    }
    Ok(())
}

/// The contact sheet: every still as a thumbnail (4 across, 320 px wide) with its label under it.
pub(crate) fn contact_sheet(path: &Path, stills: &[(String, Vec<u8>)], w: u32, h: u32) -> Result<()> {
    const COLS: usize = 4;
    const TW: usize = 320;
    const LABEL: usize = 22;
    const PAD: usize = 6;
    let th = ((TW as f64) * h as f64 / w as f64).round().max(1.0) as usize;
    let cols = COLS.min(stills.len()).max(1);
    let rows = stills.len().div_ceil(cols);
    let (sw, sh) = (PAD + cols * (TW + PAD), PAD + rows * (th + LABEL + PAD));
    unsafe {
        let dc = CreateCompatibleDC(None);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: sw as i32, biHeight: -(sh as i32),
                biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(b) => b,
            Err(e) => {
                let _ = DeleteDC(dc);
                return Err(e.into());
            }
        };
        let px = std::slice::from_raw_parts_mut(bits as *mut u8, sw * sh * 4);
        for c in px.chunks_exact_mut(4) {
            c.copy_from_slice(&[24, 24, 24, 255]);
        }
        let (w, h) = (w as usize, h as usize);
        for (i, (_, bgr)) in stills.iter().enumerate() {
            let (ox, oy) = (PAD + (i % cols) * (TW + PAD), PAD + (i / cols) * (th + LABEL + PAD));
            for ty in 0..th {
                let sy = (ty * h / th).min(h - 1);
                for tx in 0..TW {
                    let sx = (tx * w / TW).min(w - 1);
                    let s = (sy * w + sx) * 3;
                    let d = ((oy + ty) * sw + ox + tx) * 4;
                    px[d..d + 3].copy_from_slice(&bgr[s..s + 3]);
                }
            }
        }
        let old = SelectObject(dc, bmp.into());
        let face = wide("Segoe UI");
        let font = CreateFontW(-15, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, PCWSTR(face.as_ptr()));
        let oldf = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, windows::Win32::Foundation::COLORREF(0x00F0_F0F0));
        for (i, (label, _)) in stills.iter().enumerate() {
            let (ox, oy) = (PAD + (i % cols) * (TW + PAD), PAD + (i / cols) * (th + LABEL + PAD) + th + 3);
            // one line inside the tile's width, ellipsized when longer (the full name stays in
            // video-markers.json); never past the tile's right edge (defect 21)
            let mut t: Vec<u16> = label.encode_utf16().collect();
            let mut rc = RECT { left: ox as i32 + 2, top: oy as i32, right: (ox + TW) as i32 - 2, bottom: oy as i32 + LABEL as i32 - 3 };
            DrawTextW(dc, &mut t, &mut rc, DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
        }
        let _ = GdiFlush();
        let copy = px.to_vec();
        SelectObject(dc, oldf);
        SelectObject(dc, old);
        let _ = DeleteObject(font.into());
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(dc);
        write_jpeg(path, &copy, sw as u32, sh as u32, 4)
    }
}

/// What an MP4 holds, read back with Media Foundation's source reader (every frame decoded).
#[derive(Debug, Clone, Serialize)]
pub struct Probe {
    pub frames: u64,
    pub width: u32,
    pub height: u32,
    pub duration_s: f64,
}

pub fn probe_mp4(path: &Path) -> Result<Probe> {
    let _com = ComGuard::init();
    let _mf = MfGuard::start()?;
    unsafe {
        let w = wide(&path.to_string_lossy());
        let reader = MFCreateSourceReaderFromURL(PCWSTR(w.as_ptr()), None)?;
        let first = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(first, true)?;
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        reader.SetCurrentMediaType(first, None, &t)?;
        let cur = reader.GetCurrentMediaType(first)?;
        let fs = cur.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let (mut frames, mut last_t) = (0u64, 0i64);
        loop {
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample = None;
            reader.ReadSample(first, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))?;
            if sample.is_some() {
                frames += 1;
                last_t = ts;
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 || frames > 1_000_000 {
                break;
            }
        }
        Ok(Probe { frames, width: (fs >> 32) as u32, height: fs as u32, duration_s: last_t as f64 / 1e7 })
    }
}

/// The video's picture at `at_s` seconds (the first frame at or after it, else the last one): a
/// shot's still when the game window gave none (stillstall, 2026-12-04). Media Foundation's own
/// H.264 decoder, as [`probe_mp4`]; `want` crops to the encoder's output size (the decoder may
/// pad the height to 16 rows). Top-down BGR, with its width and height.
pub fn frame_from_mp4(path: &Path, at_s: f64, want: Option<(u32, u32)>) -> Result<(u32, u32, Vec<u8>)> {
    let _com = ComGuard::init();
    let _mf = MfGuard::start()?;
    unsafe {
        let w = wide(&path.to_string_lossy());
        let reader = MFCreateSourceReaderFromURL(PCWSTR(w.as_ptr()), None)?;
        let first = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(first, true)?;
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        reader.SetCurrentMediaType(first, None, &t)?;
        let cur = reader.GetCurrentMediaType(first)?;
        let fs = cur.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let (fw, fh) = ((fs >> 32) as usize, (fs as u32) as usize);
        if fw == 0 || fh == 0 {
            return Err("the video has no picture size".into());
        }
        let target = (at_s.max(0.0) * 1e7) as i64;
        // seek near it (the reader goes to the key frame before), then decode up to it
        let pos = windows::Win32::System::Com::StructuredStorage::PROPVARIANT::from(target);
        reader.SetCurrentPosition(&windows::core::GUID::zeroed(), &pos)?;
        let mut last: Option<IMFSample> = None;
        for _ in 0..100_000 {
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample = None;
            reader.ReadSample(first, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))?;
            if let Some(smp) = sample {
                last = Some(smp);
                if ts >= target {
                    break;
                }
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                break;
            }
        }
        let smp = last.ok_or_else(|| crate::Error(format!("no video frame at {at_s:.1} s")))?;
        let buf = smp.ConvertToContiguousBuffer()?;
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        buf.Lock(&mut ptr, None, Some(&mut len))?;
        let data = std::slice::from_raw_parts(ptr, len as usize).to_vec();
        let _ = buf.Unlock();
        // the rows: the stride the media type gives, else the width; the planes' height from the length
        let stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|v| v as i32).unwrap_or(fw as i32).unsigned_abs() as usize;
        let stride = stride.max(fw);
        let rows = data.len() / stride;
        let plane_h = (rows * 2 / 3).max(fh);
        let (ow, oh) = match want {
            Some((a, b)) if a > 0 && b > 0 => ((a as usize).min(fw) & !1, (b as usize).min(fh) & !1),
            _ => (fw & !1, fh & !1),
        };
        if data.len() < stride * plane_h + stride * oh / 2 {
            return Err(format!("the decoded frame is {} bytes, short of {fw}x{fh} NV12", data.len()).into());
        }
        let mut nv12 = vec![0u8; ow * oh * 3 / 2];
        for y in 0..oh {
            nv12[y * ow..(y + 1) * ow].copy_from_slice(&data[y * stride..y * stride + ow]);
        }
        let uv0 = stride * plane_h;
        for y in 0..oh / 2 {
            let o = ow * oh + y * ow;
            nv12[o..o + ow].copy_from_slice(&data[uv0 + y * stride..uv0 + y * stride + ow]);
        }
        Ok((ow as u32, oh as u32, nv12_to_bgr(&nv12, ow, oh)))
    }
}

/// `video-markers.json`: the run's markers (markers.jsonl records with a harness time `t` or
/// `planned`) with their time in the video, and per measured shot its start, middle and end.
pub fn video_markers(markers: &[Value], start_epoch: f64, duration_s: f64, shots: &[(String, String)]) -> Value {
    let r3 = |v: f64| (v * 1000.0).round() / 1000.0;
    let at = |t: f64| {
        let v = t - start_epoch;
        json!({"video_s": r3(v), "in_video": v >= 0.0 && v <= duration_s})
    };
    let mut list = vec![];
    for m in markers {
        let Some(t) = m.get("t").and_then(Value::as_f64).or_else(|| m.get("planned").and_then(Value::as_f64)) else { continue };
        let mut e = json!({"event": m.get("event").cloned().unwrap_or(Value::Null), "t": t});
        for k in ["id", "shot", "role", "measured", "complete"] {
            if let Some(v) = m.get(k) {
                e[k] = v.clone();
            }
        }
        let a = at(t);
        e["video_s"] = a["video_s"].clone();
        e["in_video"] = a["in_video"].clone();
        list.push(e);
    }
    let mut per_shot = vec![];
    for (id, name) in shots {
        // the shot's measured segment (its settle segment is not part of the shot's numbers)
        let seg = markers.iter().find(|m| m["event"] == "segment-start" && m["shot"].as_str() == Some(id) && m["measured"] == json!(true))
            .or_else(|| markers.iter().find(|m| m["event"] == "segment-start" && m["shot"].as_str() == Some(id)));
        if let Some(sm) = seg {
            let seg_id = sm["id"].clone();
            let Some(s) = sm["planned"].as_f64() else { continue };
            let end = markers.iter().find(|m| m["event"] == "segment-end" && m["id"] == seg_id);
            let e = end.and_then(|m| m["planned"].as_f64()).unwrap_or(s);
            per_shot.push(json!({"id": id, "name": name, "segment": seg_id, "start_s": r3(s - start_epoch), "middle_s": r3((s + e) / 2.0 - start_epoch),
                                 "end_s": r3(e - start_epoch), "complete": end.map(|m| m["complete"].clone()).unwrap_or(json!(false)),
                                 "still": format!("stills/{}.jpg", safe_name(id))}));
        }
    }
    json!({"schema": "gtavi-bench/video-markers/1", "video": "video.mp4", "start_epoch": start_epoch, "duration_s": duration_s,
           "markers": list, "shots": per_shot})
}

// ---------------------------------------------------------------- the full-resolution evidence picture

/// One picture of a window's client area at its own size (no scaling): top-down BGRA.
pub struct FullFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// One picture of the game window's client area at full resolution (the PortWatch evidence): by
/// the window's HWND, never the desktop, no focus change. [`Source::Wgc`] is the run's source;
/// [`Source::WindowDc`] is for tests on a private desktop. Waits at most `timeout` for a fresh
/// compositor frame. Call it where a stuck capture can be abandoned (the run bounds it).
pub fn grab_full_frame(hwnd: isize, source: Source, timeout: Duration) -> Result<FullFrame> {
    let g = grab_frame(hwnd, source, timeout)?;
    if g.fresh {
        Ok(g.frame)
    } else {
        Err(crate::Error(format!("no frame from the game window within {} s", timeout.as_secs())))
    }
}

/// The game window is gone (its picture can never be grabbed again).
pub const WINDOW_GONE: &str = "the game window is gone";

/// A grab: the picture, and whether it is fresh (a frame the compositor delivered after the call)
/// or only the window's held picture (the first frame Windows Graphics Capture gives, which is the
/// window as it already was: during a game stall, the last frame the game presented).
pub struct Grabbed {
    pub frame: FullFrame,
    pub fresh: bool,
}

/// [`grab_full_frame`], keeping the window's held picture when no fresh frame comes within
/// `timeout` (a game stall: the shot stills, stillstall 2026-12-04).
pub fn grab_frame(hwnd: isize, source: Source, timeout: Duration) -> Result<Grabbed> {
    let _com = ComGuard::init();
    let hwnd = HWND(hwnd as *mut _);
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return Err(WINDOW_GONE.into());
        }
        // a minimized window sends no frames: wait for the run's window guard to put it back
        // behind the other windows (crate::winguard), then take the picture
        if !crate::winguard::wait_not_minimized(hwnd.0 as isize, crate::winguard::RESTORE_WAIT) {
            return Err(format!("the game window is minimized and was not put back within {} s", crate::winguard::RESTORE_WAIT.as_secs()).into());
        }
        let mut cr = RECT::default();
        GetClientRect(hwnd, &mut cr)?;
        let (cw, ch) = (cr.right.max(1) as u32, cr.bottom.max(1) as u32);
        if source == Source::WindowDc {
            return Ok(Grabbed { frame: FullFrame { width: cw, height: ch, bgra: window_dc_bgra(hwnd, cw, ch)? }, fresh: true });
        }
        let mut device = None;
        let mut ctx = None;
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION,
                          Some(&mut device), None, Some(&mut ctx))?;
        let (device, ctx) = (device.ok_or("no D3D11 device")?, ctx.ok_or("no D3D11 context")?);
        let grab = WgcGrab::new(hwnd, &device)?;
        grab.session.StartCapture().map_err(|e| crate::Error(format!("start capture: {}", crate::Error::from(e))))?;
        let t0 = Instant::now();
        let mut seen = 0;
        // the first frame, the window's held picture (the pool has two buffers: one stays free)
        let mut held = None;
        let out = loop {
            let mut newest = None;
            while let Ok(f) = grab.pool.TryGetNextFrame() {
                newest = Some(f);
            }
            if let Some(f) = newest {
                seen += 1;
                // the second frame: the first can be older than the call
                if seen >= 2 || t0.elapsed() > timeout / 2 {
                    break read_client(&device, &ctx, hwnd, &f).map(|frame| Grabbed { frame, fresh: true });
                }
                if held.is_none() {
                    held = Some(f);
                }
            }
            if t0.elapsed() > timeout {
                break match &held {
                    Some(f) => read_client(&device, &ctx, hwnd, f).map(|frame| Grabbed { frame, fresh: false }),
                    None => Err(crate::Error(format!("no frame from the game window within {} s", timeout.as_secs()))),
                };
            }
            std::thread::sleep(Duration::from_millis(15));
        };
        drop(held);
        let _ = grab.session.Close();
        let _ = grab.pool.Close();
        out
    }
}

/// The part of a captured image to copy: `crop` (x, y, w, h of the client area) trimmed to the
/// image's content size and to its texture's own size. None when nothing of it is in the image.
fn copy_box(crop: (i32, i32, i32, i32), content: (i32, i32), tex: (u32, u32)) -> Option<(u32, u32, u32, u32)> {
    let iw = (content.0.max(0) as u32).min(tex.0);
    let ih = (content.1.max(0) as u32).min(tex.1);
    let (x0, y0) = (crop.0.max(0) as u32, crop.1.max(0) as u32);
    if x0 >= iw || y0 >= ih {
        return None;
    }
    Some((x0, y0, (crop.2.max(1) as u32).min(iw - x0), (crop.3.max(1) as u32).min(ih - y0)))
}

/// The client area of a captured frame, read back at full size.
unsafe fn read_client(device: &ID3D11Device, ctx: &ID3D11DeviceContext,
                      hwnd: HWND, f: &windows::Graphics::Capture::Direct3D11CaptureFrame) -> Result<FullFrame> {
    unsafe {
        let cs = f.ContentSize()?;
        let tex: ID3D11Texture2D = f.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?;
        let crop = client_crop(hwnd).unwrap_or((0, 0, cs.Width, cs.Height));
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut desc);
        // trimmed to the captured image itself (after a resize the window's size and the image's
        // differ): a box outside the image copies nothing, which would be a black picture
        let (cx, cy, w, h) = copy_box(crop, (cs.Width, cs.Height), (desc.Width, desc.Height)).ok_or_else(|| crate::Error(format!(
            "the game window's client area ({},{} {}x{}) lies outside the captured image ({}x{}, content {}x{}): the window was resized",
            crop.0, crop.1, crop.2, crop.3, desc.Width, desc.Height, cs.Width, cs.Height)))?;
        let (cx, cy, w, h) = (cx as i32, cy as i32, w as i32, h as i32);
        let sd = D3D11_TEXTURE2D_DESC {
            Width: w as u32, Height: h as u32, MipLevels: 1, ArraySize: 1, Format: desc.Format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING, BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0,
        };
        let mut st = None;
        device.CreateTexture2D(&sd, None, Some(&mut st))?;
        let st = st.ok_or("no staging texture")?;
        let b = D3D11_BOX { left: cx as u32, top: cy as u32, front: 0, right: (cx + w) as u32, bottom: (cy + h) as u32, back: 1 };
        ctx.CopySubresourceRegion(&st, 0, 0, 0, 0, &tex, 0, Some(&b));
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        let (wu, hu) = (w as usize, h as usize);
        let mut bgra = vec![0u8; wu * hu * 4];
        for y in 0..hu {
            let src = std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), wu * 4);
            bgra[y * wu * 4..(y + 1) * wu * 4].copy_from_slice(src);
        }
        ctx.Unmap(&st, 0);
        // an opaque picture (the window's alpha is not meaningful)
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Ok(FullFrame { width: w as u32, height: h as u32, bgra })
    }
}

/// Draw `text` in a dark box in the top-left corner of a top-down BGRA picture (GDI text, Segoe UI;
/// the box is sized to the picture: 1/54 of its height per line).
pub fn stamp_bgra(px: &mut [u8], w: u32, h: u32, text: &str) -> Result<()> {
    if px.len() != (w as usize) * (h as usize) * 4 {
        return Err(format!("stamp: {} bytes for {w}x{h} at 32 bpp", px.len()).into());
    }
    unsafe {
        let dc = CreateCompatibleDC(None);
        let fh = ((h as f64) / 54.0).round().clamp(14.0, 64.0) as i32;
        let face = wide("Segoe UI");
        let font = CreateFontW(-fh, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, PCWSTR(face.as_ptr()));
        let oldf = SelectObject(dc, font.into());
        let mut t: Vec<u16> = text.encode_utf16().collect();
        let mut rc = RECT::default();
        DrawTextW(dc, &mut t, &mut rc, DT_SINGLELINE | DT_NOPREFIX | DT_CALCRECT);
        let pad = fh / 2;
        let (bw, bh) = ((rc.right - rc.left + 2 * pad).max(1) as usize, (rc.bottom - rc.top + 2 * pad).max(1) as usize);
        let margin = fh as usize;
        let cleanup = |dc: HDC, oldf: HGDIOBJ, font: HFONT| {
            SelectObject(dc, oldf);
            let _ = DeleteObject(font.into());
            let _ = DeleteDC(dc);
        };
        if bw + margin > w as usize || bh + margin > h as usize {
            cleanup(dc, oldf, font);
            return Err(format!("the stamp ({bw}x{bh}) does not fit a {w}x{h} picture").into());
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: bw as i32, biHeight: -(bh as i32),
                biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(b) => b,
            Err(e) => {
                cleanup(dc, oldf, font);
                return Err(e.into());
            }
        };
        let old = SelectObject(dc, bmp.into());
        let boxpx = std::slice::from_raw_parts_mut(bits as *mut u8, bw * bh * 4);
        for c in boxpx.chunks_exact_mut(4) {
            c.copy_from_slice(&[20, 20, 20, 255]);
        }
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, windows::Win32::Foundation::COLORREF(0x00FF_FFFF));
        let mut r2 = RECT { left: pad, top: pad, right: bw as i32 - pad, bottom: bh as i32 - pad };
        DrawTextW(dc, &mut t, &mut r2, DT_SINGLELINE | DT_NOPREFIX);
        let _ = GdiFlush();
        for y in 0..bh {
            let d = ((margin + y) * w as usize + margin) * 4;
            for x in 0..bw {
                px[d + x * 4..d + x * 4 + 3].copy_from_slice(&boxpx[(y * bw + x) * 4..(y * bw + x) * 4 + 3]);
            }
        }
        SelectObject(dc, old);
        let _ = DeleteObject(bmp.into());
        cleanup(dc, oldf, font);
    }
    Ok(())
}

/// A PNG (WIC) of a top-down BGRA picture; the alpha is dropped (24 bpp), the size is exactly `w` x `h`.
pub fn write_png_bgra(path: &Path, px: &[u8], w: u32, h: u32) -> Result<()> {
    if px.len() != (w as usize) * (h as usize) * 4 {
        return Err(format!("PNG: {} bytes for {w}x{h} at 32 bpp", px.len()).into());
    }
    let packed: Vec<u8> = px.chunks_exact(4).flat_map(|c| [c[0], c[1], c[2]]).collect();
    let _com = ComGuard::init();
    unsafe {
        let f = wic()?;
        let stream = f.CreateStream()?;
        let wp = wide(&path.to_string_lossy());
        stream.InitializeFromFilename(PCWSTR(wp.as_ptr()), 0x4000_0000 /* GENERIC_WRITE */)?;
        let enc = f.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        let mut props = None;
        enc.CreateNewFrame(&mut frame, &mut props)?;
        let frame = frame.ok_or("no PNG frame")?;
        frame.Initialize(props.as_ref())?;
        frame.SetSize(w, h)?;
        let mut fmt = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut fmt)?;
        if fmt != GUID_WICPixelFormat24bppBGR {
            return Err("the PNG encoder does not take 24 bpp BGR".into());
        }
        frame.WritePixels(h, w * 3, &packed)?;
        frame.Commit()?;
        enc.Commit()?;
    }
    Ok(())
}

/// The size a PNG file says it has (its IHDR), or None when the file is not a PNG. Read from the
/// file's own bytes, so it checks what was saved, not what was meant to be.
pub fn png_size(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut head = [0u8; 24];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if head[..8] != [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a] || &head[12..16] != b"IHDR" {
        return None;
    }
    Some((u32::from_be_bytes(head[16..20].try_into().ok()?), u32::from_be_bytes(head[20..24].try_into().ok()?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_copy_box_stays_inside_the_captured_image() {
        // the window as captured: client area at (8,31), 1920x1080 in a 1936x1119 image
        assert_eq!(copy_box((8, 31, 1920, 1080), (1936, 1119), (1936, 1119)), Some((8, 31, 1920, 1080)));
        // the window grew, the pool's texture did not: trimmed to the texture, not the content size
        assert_eq!(copy_box((8, 31, 2560, 1440), (2576, 1479), (1936, 1119)), Some((8, 31, 1928, 1088)));
        // the window shrank: trimmed to the content
        assert_eq!(copy_box((8, 31, 1920, 1080), (1296, 759), (1936, 1119)), Some((8, 31, 1288, 728)));
        // the client area starts outside the image: nothing to copy, no black picture
        assert_eq!(copy_box((2000, 31, 100, 100), (1936, 1119), (1936, 1119)), None);
        assert_eq!(copy_box((0, 0, 100, 100), (0, 0), (1936, 1119)), None);
        // a negative origin counts from the image's edge
        assert_eq!(copy_box((-4, -4, 10, 10), (100, 100), (100, 100)), Some((0, 0, 10, 10)));
    }

    #[test]
    fn output_size_caps_width_keeps_aspect_and_is_even() {
        assert_eq!(output_size((1920, 1080), 1280), (1280, 720));
        assert_eq!(output_size((640, 361), 1280), (640, 360));
        assert_eq!(output_size((2560, 1440), 1280), (1280, 720));
        assert_eq!(output_size((1281, 721), 1280), (1280, 720));
    }

    #[test]
    fn nv12_grey_and_black_convert() {
        let b = black_nv12(4, 2);
        let bgr = nv12_to_bgr(&b, 4, 2);
        assert!(bgr.iter().all(|&v| v == 0));
        let mut g = vec![235u8; 4 * 2 * 3 / 2];
        g[8..].fill(128);
        assert!(nv12_to_bgr(&g, 4, 2).iter().all(|&v| v >= 254));
    }

    /// A decoded image as 24 bpp BGR (WIC), for the tests.
    fn read_bgr(path: &Path) -> (u32, u32, Vec<u8>) {
        unsafe {
            let f = wic().unwrap();
            let wp = wide(&path.to_string_lossy());
            let dec = f.CreateDecoderFromFilename(PCWSTR(wp.as_ptr()), None, windows::Win32::Foundation::GENERIC_READ, WICDecodeMetadataCacheOnDemand).unwrap();
            let fr = dec.GetFrame(0).unwrap();
            let conv = f.CreateFormatConverter().unwrap();
            conv.Initialize(&fr, &GUID_WICPixelFormat24bppBGR, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).unwrap();
            let (mut w, mut h) = (0, 0);
            conv.GetSize(&mut w, &mut h).unwrap();
            let mut px = vec![0u8; (w * h * 3) as usize];
            conv.CopyPixels(std::ptr::null(), w * 3, &mut px).unwrap();
            (w, h, px)
        }
    }

    #[test]
    fn a_4k_picture_is_saved_as_a_4k_png_and_stamped_in_the_corner() {
        let (w, h) = (3840u32, 2160u32);
        let mut px = vec![0u8; (w * h * 4) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let p = (y * w as usize + x) * 4;
                px[p..p + 4].copy_from_slice(&[(x * 255 / 3840) as u8, (y * 255 / 2160) as u8, 128, 255]);
            }
        }
        let original = px.clone();
        let text = "GTAVI-Bench \u{b7} 33.6 fps average \u{b7} DLSS Quality \u{b7} 3840\u{d7}2160";
        stamp_bgra(&mut px, w, h, text).unwrap();
        let at = |v: &[u8], x: usize, y: usize| v[(y * w as usize + x) * 4..(y * w as usize + x) * 4 + 3].to_vec();
        let margin = 40; // 2160/54
        // inside the box: the dark background; some text pixels are light
        assert_eq!(at(&px, margin + 2, margin + 2), vec![20, 20, 20]);
        let light = (margin..margin + 60).flat_map(|y| (margin..margin + 1400).map(move |x| (x, y))).filter(|&(x, y)| at(&px, x, y).iter().all(|&c| c > 200)).count();
        assert!(light > 300, "the text is drawn light on the box ({light} light pixels)");
        // everything away from the box is untouched, including the far corner and the row above it
        for &(x, y) in &[(0usize, 0usize), (margin - 1, margin - 1), (3839, 2159), (1920, 1080), (3000, 5), (2000, 400)] {
            assert_eq!(at(&px, x, y), at(&original, x, y), "({x}, {y})");
        }
        let dir = std::env::temp_dir().join(format!("bench-win-png-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("e.png");
        write_png_bgra(&png, &px, w, h).unwrap();
        assert_eq!(png_size(&png), Some((3840, 2160)));
        let (rw, rh, bgr) = read_bgr(&png);
        assert_eq!((rw, rh), (3840, 2160));
        assert_eq!(&bgr[(1080 * 3840 + 1920) * 3..(1080 * 3840 + 1920) * 3 + 3], &at(&original, 1920, 1080)[..], "lossless");
        // a file that is not a PNG, and a missing file, have no size
        std::fs::write(dir.join("x.png"), b"not a png at all, not at all").unwrap();
        assert_eq!(png_size(&dir.join("x.png")), None);
        assert_eq!(png_size(&dir.join("missing.png")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stamp_that_does_not_fit_is_an_error_not_a_crash() {
        let mut px = vec![0u8; 100 * 60 * 4];
        assert!(stamp_bgra(&mut px, 100, 60, "GTAVI-Bench \u{b7} 33.6 fps average").is_err());
        assert!(stamp_bgra(&mut px, 100, 61, "x").is_err(), "the size and the buffer must agree");
    }

    /// Defect 19: 16 stills shaped like the real ones (1280x704) make a 4x4 sheet whose every tile
    /// is its still, scaled (the 4th column was missing and every tile grey and striped).
    #[test]
    fn the_contact_sheet_holds_every_still() {
        let _com = ComGuard::init();
        let (w, h) = (1280usize, 704usize);
        // a different colour per still, a horizontal and a vertical ramp: a stride or channel
        // mix-up shows as wrong colours, a shift as wrong ramps
        let still = |i: usize| -> Vec<u8> {
            let mut v = vec![0u8; w * h * 3];
            for y in 0..h {
                for x in 0..w {
                    let p = (y * w + x) * 3;
                    v[p] = (40 + (i * 13) % 180) as u8;
                    v[p + 1] = (20 + x * 200 / w) as u8;
                    v[p + 2] = (30 + y * 200 / h) as u8;
                }
            }
            v
        };
        // long captions in every column: none may reach past its tile (defect 21)
        let stills: Vec<(String, Vec<u8>)> = (0..16)
            .map(|i| (if i % 4 == 3 { format!("Shot {}: a long caption that would run on past the tile's right edge (traffic)", i + 1) } else { format!("Shot {}", i + 1) }, still(i)))
            .collect();
        let dir = std::env::temp_dir().join(format!("bench-win-contact-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("contact.jpg");
        contact_sheet(&p, &stills, w as u32, h as u32).unwrap();
        let (sw, sh, px) = read_bgr(&p);
        let (tw, th, label, pad) = (320usize, 176usize, 22usize, 6usize);
        assert_eq!((sw as usize, sh as usize), (pad + 4 * (tw + pad), pad + 4 * (th + label + pad)));
        let mut tiles = 0;
        for (i, (_, src)) in stills.iter().enumerate() {
            let (ox, oy) = (pad + (i % 4) * (tw + pad), pad + (i / 4) * (th + label + pad));
            let mut diff = 0u64;
            let mut n = 0u64;
            // the tile's inside (JPEG blocks at its edges blend with the background)
            for ty in (8..th - 8).step_by(3) {
                for tx in (8..tw - 8).step_by(3) {
                    let s = ((ty * h / th) * w + tx * w / tw) * 3;
                    let d = ((oy + ty) * sw as usize + ox + tx) * 3;
                    for c in 0..3 {
                        diff += (px[d + c] as i64 - src[s + c] as i64).unsigned_abs();
                        n += 1;
                    }
                }
            }
            // the caption band: nothing but background right of the tile (to the next tile / the sheet's edge)
            let mut ink = 0usize;
            for y in oy + th + 3..oy + th + label {
                for x in ox + tw..(ox + tw + pad).min(sw as usize) {
                    let d = (y * sw as usize + x) * 3;
                    if (0..3).any(|c| (px[d + c] as i32 - 24).abs() > 40) {
                        ink += 1;
                    }
                }
            }
            assert_eq!(ink, 0, "tile {i}: caption ink right of the tile");
            let mean = diff as f64 / n as f64;
            assert!(mean < 4.0, "tile {i}: mean difference {mean:.1} from its still");
            tiles += 1;
        }
        assert_eq!(tiles, 16);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn markers_map_to_video_time() {
        let m = vec![
            json!({"event": "t0", "t": 1010.0}),
            json!({"event": "segment-start", "id": "a-settle", "planned": 1011.0, "shot": "a", "measured": false}),
            json!({"event": "segment-end", "id": "a-settle", "planned": 1012.0, "complete": true}),
            json!({"event": "segment-start", "id": "a-measure", "planned": 1012.0, "shot": "a", "measured": true}),
            json!({"event": "segment-end", "id": "a-measure", "planned": 1020.0, "complete": true}),
        ];
        let v = video_markers(&m, 1000.0, 30.0, &[("a".into(), "Kitchen".into()), ("b".into(), "B".into())]);
        assert_eq!(v["markers"][0]["video_s"], json!(10.0));
        assert_eq!(v["markers"][3]["video_s"], json!(12.0));
        assert_eq!(v["shots"][0]["segment"], json!("a-measure"));
        assert_eq!(v["shots"].as_array().unwrap().len(), 1);
        assert_eq!(v["shots"][0]["middle_s"], json!(16.0));
        assert_eq!(v["shots"][0]["still"], json!("stills/a.jpg"));
    }
}

/// This process's threads: id, the module their start address is in (lower case), CPU seconds.
fn thread_snapshot() -> Vec<(u32, String, f64)> {
    use windows::Wdk::System::Threading::{NtQueryInformationThread, ThreadQuerySetWin32StartAddress};
    use windows::Win32::Foundation::{CloseHandle, HMODULE};
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32};
    use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT};
    use windows::Win32::System::Threading::{OpenThread, GetThreadTimes, THREAD_QUERY_INFORMATION};
    let pid = std::process::id();
    let mut out = vec![];
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) else { return out };
        let mut te = THREADENTRY32 { dwSize: std::mem::size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut ok = Thread32First(snap, &mut te).is_ok();
        while ok {
            if te.th32OwnerProcessID == pid {
                if let Ok(h) = OpenThread(THREAD_QUERY_INFORMATION, false, te.th32ThreadID) {
                    let mut addr: usize = 0;
                    let _ = NtQueryInformationThread(h, ThreadQuerySetWin32StartAddress, &mut addr as *mut _ as *mut _, std::mem::size_of::<usize>() as u32, std::ptr::null_mut());
                    let mut m = HMODULE::default();
                    let mut name = String::from("?");
                    if GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, PCWSTR(addr as *const u16), &mut m).is_ok() {
                        let mut buf = [0u16; 260];
                        let n = GetModuleFileNameW(Some(m), &mut buf) as usize;
                        name = String::from_utf16_lossy(&buf[..n]).rsplit(['\\', '/']).next().unwrap_or("?").to_lowercase();
                    }
                    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
                    let _ = GetThreadTimes(h, &mut c, &mut e, &mut k, &mut u);
                    let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e7;
                    out.push((te.th32ThreadID, name, t(k) + t(u)));
                    let _ = CloseHandle(h);
                }
            }
            ok = Thread32Next(snap, &mut te).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// Modules whose threads are the encoder's own workers (always counted, as a delta).
const ENCODER_MODULES: [&str; 6] = ["mfh264enc.dll", "msmpeg2venc.dll", "mfplat.dll", "rtworkq.dll", "mfreadwrite.dll", "mf.dll"];
/// Start modules of threads that are not attributed when new (the harness's own threads start in
/// its exe; shared thread-pool threads start in ntdll).
const HOST_MODULES: [&str; 8] = ["ntdll.dll", "kernel32.dll", "kernelbase.dll", "combase.dll", "ucrtbase.dll", "msvcrt.dll", "rpcrt4.dll", "?"];

/// CPU seconds since `before` of the threads Media Foundation's encoder and the graphics driver
/// started for the recorder: threads starting in an encoder module, and threads that did not exist
/// in `before` whose start module is neither the program itself nor a shared host module.
fn worker_cpu_since(before: &std::collections::HashMap<u32, f64>, own: &[u32]) -> f64 {
    let exe = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase())).unwrap_or_default();
    thread_snapshot().into_iter().filter(|(tid, _, _)| !own.contains(tid)).map(|(tid, m, cpu)| {
        if ENCODER_MODULES.contains(&m.as_str()) {
            cpu - before.get(&tid).copied().unwrap_or(0.0)
        } else if !before.contains_key(&tid) && m != exe && !HOST_MODULES.contains(&m.as_str()) {
            cpu
        } else {
            0.0
        }
    }).map(|v| v.max(0.0)).sum()
}

fn thread_cpu_map() -> std::collections::HashMap<u32, f64> {
    thread_snapshot().into_iter().map(|(t, _, c)| (t, c)).collect()
}
