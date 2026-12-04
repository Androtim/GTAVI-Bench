// SPDX-License-Identifier: GPL-3.0-or-later
//! Native present tracking: decode the present events of the Windows graphics stack
//! (Microsoft-Windows-DXGI, -DxgKrnl and -Win32k ETW providers) and follow each present of one
//! process to the screen or to its drop. Platform-independent: bench-win's real-time ETW session
//! feeds it raw events, tests feed it synthetic ones built with [`encode`].
//!
//! The event layouts below are the ones the providers' manifests define (read with TDH on Windows
//! 11 26200; bench-win's tests check them against the manifest of the machine they run on). The
//! tracking model is our own, after the public descriptions of the present pipeline:
//!
//! - a DXGI `Present::Start` / `Present::Stop` pair on a thread brackets one present call; the
//!   kernel events of that call arrive on the same thread in between;
//! - a flip-model present gets a composition token (Win32k `TokenCompositionSurfaceObject`, keyed by
//!   surface LUID, present count and bind id); the desktop compositor then moves the token through
//!   `InFrame` (picked for a frame; `IndependentFlip` set when it goes straight to the screen),
//!   `Confirmed` (that frame is on screen), `Retired` (replaced on screen) or `Discarded` (dropped);
//! - hardware flips (legacy and independent) are matched by submit sequence: DxgKrnl
//!   `QueuePacket::Start` (bPresent) or `IndependentFlip` names it, `MMIOFlip` /
//!   `MMIOFlipMultiPlaneOverlay` program it, `VSyncDPC` / `VSyncDPCMultiPlane` /
//!   `HSyncDPCMultiPlane` scan it out (the 64-bit fence / sequence values carry the submit
//!   sequence in their upper 32 bits).
//!
//! A present ends `displayed`, `discarded` or `unknown` (no outcome within [`PENDING_TIMEOUT_S`],
//! or the capture ended first). Unknown presents are counted, never guessed.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

// ------------------------------------------------------------------ providers and layouts

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Provider {
    Dxgi,
    DxgKrnl,
    Win32k,
}

impl Provider {
    /// The provider's GUID, as text (lower case, no braces).
    pub fn guid(self) -> &'static str {
        match self {
            Provider::Dxgi => "ca11c036-0102-4a2d-a6ad-f03cfed5d3c9",
            Provider::DxgKrnl => "802ec45a-1e99-4b83-9920-87c98277ba9d",
            Provider::Win32k => "8c416c79-d49b-4f01-a467-e56d3aa8234c",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Provider::Dxgi => "Microsoft-Windows-DXGI",
            Provider::DxgKrnl => "Microsoft-Windows-DxgKrnl",
            Provider::Win32k => "Microsoft-Windows-Win32k",
        }
    }
    pub const ALL: [Provider; 3] = [Provider::Dxgi, Provider::DxgKrnl, Provider::Win32k];
}

/// A property's in-memory type (TDH in-types: POINTER, UINT8, UINT16, UINT32/HEXINT32, INT32,
/// UINT64/INT64/HEXINT64, BOOLEAN (4 bytes)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ty {
    Ptr,
    U8,
    U16,
    U32,
    I32,
    U64,
    Bool,
}

impl Ty {
    pub fn size(self, ptr64: bool) -> usize {
        match self {
            Ty::Ptr => if ptr64 { 8 } else { 4 },
            Ty::U8 => 1,
            Ty::U16 => 2,
            Ty::U32 | Ty::I32 | Ty::Bool => 4,
            Ty::U64 => 8,
        }
    }
}

/// One property: a scalar, or an array whose length is the value of an earlier property.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: &'static str,
    pub ty: Ty,
    /// Index of the earlier property holding the element count (None: a scalar).
    pub count_of: Option<usize>,
}

const fn f(name: &'static str, ty: Ty) -> Field {
    Field { name, ty, count_of: None }
}
const fn a(name: &'static str, ty: Ty, count_of: usize) -> Field {
    Field { name, ty, count_of: Some(count_of) }
}

#[derive(Clone, Copy, Debug)]
pub struct Layout {
    pub provider: Provider,
    pub id: u16,
    pub version: u8,
    /// task and opcode, for messages
    pub name: &'static str,
    /// the properties up to the last one used here (later ones are not decoded)
    pub fields: &'static [Field],
}

pub mod ids {
    pub const DXGI_PRESENT_START: u16 = 42;
    pub const DXGI_PRESENT_STOP: u16 = 43;
    pub const DXGI_PRESENT_MPO_START: u16 = 55;
    pub const DXGI_PRESENT_MPO_STOP: u16 = 56;
    pub const DXGK_VSYNC_DPC: u16 = 17;
    pub const DXGK_MMIO_FLIP: u16 = 116;
    pub const DXGK_BLIT: u16 = 166;
    pub const DXGK_FLIP: u16 = 168;
    pub const DXGK_PRESENT_HISTORY_START: u16 = 171;
    pub const DXGK_QUEUE_PACKET_START: u16 = 178;
    pub const DXGK_QUEUE_PACKET_STOP: u16 = 180;
    pub const DXGK_PRESENT: u16 = 184;
    pub const DXGK_PRESENT_HISTORY_DETAILED_START: u16 = 215;
    pub const DXGK_FLIP_MPO: u16 = 252;
    pub const DXGK_MMIO_FLIP_MPO: u16 = 259;
    pub const DXGK_INDEPENDENT_FLIP: u16 = 266;
    pub const DXGK_VSYNC_DPC_MPO: u16 = 273;
    pub const DXGK_HSYNC_DPC_MPO: u16 = 382;
    pub const WIN32K_TOKEN_COMPOSITION_SURFACE_OBJECT: u16 = 201;
    pub const WIN32K_TOKEN_STATE_CHANGED: u16 = 301;
}

use Ty::*;

const L_DXGI_PRESENT_START: &[Field] = &[f("pIDXGISwapChain", Ptr), f("Flags", U32), f("SyncInterval", U32)];
const L_DXGI_PRESENT_STOP: &[Field] = &[f("Result", U32)];
const L_VSYNC_DPC: &[Field] = &[f("pDxgAdapter", Ptr), f("VidPnTargetId", U32), f("ScannedPhysicalAddress", U64), f("VidPnSourceId", U32),
    f("FrameNumber", U32), f("FrameQPCTime", U64), f("hFlipDevice", Ptr), f("FlipType", U32), f("FlipFenceId", U64)];
const L_MMIO_FLIP: &[Field] = &[f("pDxgAdapter", Ptr), f("VidPnSourceId", U32), f("FlipSubmitSequence", U32), f("FlipToDriverAllocation", Ptr),
    f("FlipToPhysicalAddress", U64), f("FlipToSegmentId", U32), f("FlipPresentId", U32), f("FlipPhysicalAdapterMask", U32), f("Flags", U32)];
const L_BLIT: &[Field] = &[f("hwnd", Ptr), f("pDmaBuffer", Ptr), f("PresentHistoryToken", U64), f("hSourceAllocation", Ptr),
    f("hDestAllocation", Ptr), f("bSubmit", Bool), f("bRedirectedPresent", Bool), f("Flags", U32)];
const L_FLIP: &[Field] = &[f("pDmaBuffer", Ptr), f("VidPnSourceId", U32), f("FlipToAllocation", Ptr), f("FlipInterval", U32),
    f("FlipWithNoWait", Bool), f("MMIOFlip", Bool)];
const L_PRESENT_HISTORY: &[Field] = &[f("hAdapter", Ptr), f("Token", Ptr), f("Model", U32), f("TokenSize", U32), f("TokenData", U64), f("Flags", U32)];
const L_QUEUE_PACKET_START: &[Field] = &[f("hContext", Ptr), f("PacketType", U32), f("SubmitSequence", U32), f("DmaBufferSize", U64),
    f("AllocationListSize", U32), f("PatchLocationListSize", U32), f("bPresent", Bool)];
const L_QUEUE_PACKET_STOP: &[Field] = &[f("hContext", Ptr), f("PacketType", U32), f("SubmitSequence", U32)];
const L_DXGK_PRESENT: &[Field] = &[f("hContext", U32), f("hWindow", Ptr), f("VidPnSourceId", U32), f("FlipInterval", U32), f("Flags", U32),
    f("ReturnStatus", U32)];
const L_FLIP_MPO: &[Field] = &[f("VidPnSourceId", U32), f("LayerIndex", U32), f("Enabled", U32), f("hAllocation", Ptr), f("Flags", U32)];
const L_MMIO_FLIP_MPO: &[Field] = &[f("pDxgAdapter", Ptr), f("VidPnSourceId", U32), f("LayerIndex", U32), f("FlipSubmitSequence", U64),
    f("FlipToDriverAllocation", Ptr), f("FlipToPhysicalAddress", U64), f("FlipToSegmentId", U32), f("FlipPresentId", U32),
    f("FlipPhysicalAdapterMask", U32), f("SrcRect.left", I32), f("SrcRect.right", I32), f("SrcRect.top", I32), f("SrcRect.bottom", I32),
    f("DstRect.left", I32), f("DstRect.right", I32), f("DstRect.top", I32), f("DstRect.bottom", I32), f("ClipRect.left", I32),
    f("ClipRect.right", I32), f("ClipRect.top", I32), f("ClipRect.bottom", I32), f("ColorSpace", U32), f("FlipEntryStatusAfterFlip", U32)];
const L_INDEPENDENT_FLIP: &[Field] = &[f("hContext", Ptr), f("SubmitSequence", U32), f("VidPnSourceId", U32), f("FlipToAllocation", Ptr),
    f("FlipInterval", U32), f("PlaneIndex", U32), f("SwapChainIndex", U32), f("CompositionSurfaceLuid", U64), f("BindId", U64),
    f("PresentCount", U32)];
const L_VSYNC_DPC_MPO: &[Field] = &[f("pDxgAdapter", Ptr), f("PlaneCount", U32), a("PresentIdOrPhysicalAddress", U64, 1), f("VidPnSourceId", U32),
    f("FrameNumber", U32), f("FlipEntryCount", U32), a("FlipSubmitSequence", U64, 5)];
const L_HSYNC_DPC_MPO: &[Field] = &[f("pDxgAdapter", Ptr), f("PlaneCount", U32), a("ScannedPhysicalAddress", U64, 1), f("VidPnSourceId", U32),
    f("FrameNumber", U32), f("FlipEntryCount", U32), a("FlipSubmitSequence", U64, 5)];
const L_TOKEN_CSO: &[Field] = &[f("pToken", Ptr), f("pCompositionSurfaceObject", Ptr), f("SwapChainIndex", U32), f("PresentCount", U64),
    f("CompositionSurfaceLuid", U64), f("BindId", U64)];
const L_TOKEN_STATE: &[Field] = &[f("pCompositionSurfaceObject", Ptr), f("SwapChainIndex", U32), f("PresentCount", U32), f("FenceValue", U64),
    f("NewState", U32), f("IndependentFlip", Bool), f("SkipIndependentFlip", Bool), f("CompositionSurfaceLuid", U64), f("BindId", U64)];

/// Every event the tracker reads.
pub const LAYOUTS: &[Layout] = &[
    Layout { provider: Provider::Dxgi, id: ids::DXGI_PRESENT_START, version: 0, name: "Present Start", fields: L_DXGI_PRESENT_START },
    Layout { provider: Provider::Dxgi, id: ids::DXGI_PRESENT_STOP, version: 0, name: "Present Stop", fields: L_DXGI_PRESENT_STOP },
    Layout { provider: Provider::Dxgi, id: ids::DXGI_PRESENT_MPO_START, version: 0, name: "PresentMultiplaneOverlay Start", fields: L_DXGI_PRESENT_START },
    Layout { provider: Provider::Dxgi, id: ids::DXGI_PRESENT_MPO_STOP, version: 0, name: "PresentMultiplaneOverlay Stop", fields: L_DXGI_PRESENT_STOP },
    Layout { provider: Provider::DxgKrnl, id: ids::DXGK_VSYNC_DPC, version: 0, name: "VSyncDPC", fields: L_VSYNC_DPC },
    Layout { provider: Provider::DxgKrnl, id: ids::DXGK_MMIO_FLIP, version: 0, name: "MMIOFlip", fields: L_MMIO_FLIP },
    Layout { provider: Provider::DxgKrnl, id: ids::DXGK_BLIT, version: 0, name: "Blit", fields: L_BLIT },
    Layout { provider: Provider::DxgKrnl, id: ids::DXGK_FLIP, version: 0, name: "Flip", fields: L_FLIP },
    Layout { provider: Provider::DxgKrnl, id: ids::DXGK_PRESENT_HISTORY_START, version: 2, name: "PresentHistory Start", fields: L_PRESENT_HISTORY },
    Layout { provider: Provider::DxgKrnl, id: ids::DXGK_QUEUE_PACKET_START, version: 1, name: "QueuePacket Start", fields: L_QUEUE_PACKET_START },
    Layout { provider: Provider::DxgKrnl, id: ids::DXGK_QUEUE_PACKET_STOP, version: 1, name: "QueuePacket Stop", fields: L_QUEUE_PACKET_STOP },
    Layout { provider: Provider::DxgKrnl, id: ids::DXGK_PRESENT, version: 1, name: "Present", fields: L_DXGK_PRESENT },
    Layout { provider: Provider::DxgKrnl, id: ids::DXGK_PRESENT_HISTORY_DETAILED_START, version: 2, name: "PresentHistoryDetailed Start", fields: L_PRESENT_HISTORY },
    Layout { provider: Provider::DxgKrnl, id: ids::DXGK_FLIP_MPO, version: 0, name: "FlipMultiPlaneOverlay", fields: L_FLIP_MPO },
    Layout { provider: Provider::DxgKrnl, id: ids::DXGK_MMIO_FLIP_MPO, version: 3, name: "MMIOFlipMultiPlaneOverlay", fields: L_MMIO_FLIP_MPO },
    Layout { provider: Provider::DxgKrnl, id: ids::DXGK_INDEPENDENT_FLIP, version: 3, name: "IndependentFlip", fields: L_INDEPENDENT_FLIP },
    Layout { provider: Provider::DxgKrnl, id: ids::DXGK_VSYNC_DPC_MPO, version: 4, name: "VSyncDPCMultiPlane", fields: L_VSYNC_DPC_MPO },
    Layout { provider: Provider::DxgKrnl, id: ids::DXGK_HSYNC_DPC_MPO, version: 2, name: "HSyncDPCMultiPlane", fields: L_HSYNC_DPC_MPO },
    Layout { provider: Provider::Win32k, id: ids::WIN32K_TOKEN_COMPOSITION_SURFACE_OBJECT, version: 1, name: "TokenCompositionSurfaceObject", fields: L_TOKEN_CSO },
    Layout { provider: Provider::Win32k, id: ids::WIN32K_TOKEN_STATE_CHANGED, version: 1, name: "TokenStateChanged", fields: L_TOKEN_STATE },
];

pub fn layout(provider: Provider, id: u16) -> Option<&'static Layout> {
    LAYOUTS.iter().find(|l| l.provider == provider && l.id == id)
}

/// The event ids to enable for a provider (the session's event-id filter).
pub fn event_ids(provider: Provider) -> Vec<u16> {
    LAYOUTS.iter().filter(|l| l.provider == provider).map(|l| l.id).collect()
}

// ------------------------------------------------------------------ decoding

#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    One(u64),
    Many(Vec<u64>),
}

/// The decoded properties of one event, in layout order (fewer when the payload was short).
#[derive(Clone, Debug)]
pub struct Decoded {
    fields: &'static [Field],
    vals: Vec<Val>,
}

impl Decoded {
    pub fn u(&self, name: &str) -> Option<u64> {
        let i = self.fields.iter().position(|f| f.name == name)?;
        match self.vals.get(i)? {
            Val::One(v) => Some(*v),
            Val::Many(_) => None,
        }
    }
    pub fn arr(&self, name: &str) -> Option<&[u64]> {
        let i = self.fields.iter().position(|f| f.name == name)?;
        match self.vals.get(i)? {
            Val::Many(v) => Some(v),
            Val::One(_) => None,
        }
    }
    /// Every layout field was present in the payload.
    pub fn complete(&self) -> bool {
        self.vals.len() == self.fields.len()
    }
}

fn read_le(data: &[u8], at: usize, n: usize) -> Option<u64> {
    let s = data.get(at..at + n)?;
    let mut b = [0u8; 8];
    b[..n].copy_from_slice(s);
    Some(u64::from_le_bytes(b))
}

/// Decode `data` (an event's user data) by `layout`; pointers are 8 bytes when `ptr64`. Arrays
/// over 4096 elements are refused (a corrupt count).
pub fn decode(layout: &Layout, data: &[u8], ptr64: bool) -> Decoded {
    let mut vals = Vec::with_capacity(layout.fields.len());
    let mut at = 0usize;
    for fd in layout.fields {
        let sz = fd.ty.size(ptr64);
        match fd.count_of {
            None => {
                let Some(v) = read_le(data, at, sz) else { break };
                vals.push(Val::One(v));
                at += sz;
            }
            Some(ci) => {
                let n = match vals.get(ci) { Some(Val::One(n)) if *n <= 4096 => *n as usize, _ => break };
                let mut out = Vec::with_capacity(n);
                for k in 0..n {
                    match read_le(data, at + k * sz, sz) {
                        Some(v) => out.push(v),
                        None => break,
                    }
                }
                if out.len() < n {
                    break;
                }
                vals.push(Val::Many(out));
                at += n * sz;
            }
        }
    }
    Decoded { fields: layout.fields, vals }
}

/// Build a payload for `layout` (tests and the synthetic source): fields in order, missing ones
/// zero, arrays as given (their count field must hold their length).
pub fn encode(layout: &Layout, vals: &[(&str, Val)], ptr64: bool) -> Vec<u8> {
    let mut out = vec![];
    for fd in layout.fields {
        let sz = fd.ty.size(ptr64);
        let v = vals.iter().find(|(n, _)| *n == fd.name).map(|x| x.1.clone());
        match (fd.count_of, v) {
            (None, Some(Val::One(x))) => out.extend_from_slice(&x.to_le_bytes()[..sz]),
            (None, _) => out.extend(vec![0u8; sz]),
            (Some(_), Some(Val::Many(xs))) => {
                for x in xs {
                    out.extend_from_slice(&x.to_le_bytes()[..sz]);
                }
            }
            (Some(_), _) => {}
        }
    }
    out
}

// ------------------------------------------------------------------ presents

/// How a present reached the screen (PresentMon's vocabulary).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Mode {
    Unknown,
    HardwareLegacyFlip,
    HardwareLegacyCopy,
    HardwareIndependentFlip,
    ComposedFlip,
    ComposedCopy,
    ComposedComposition,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Unknown => "Unknown",
            Mode::HardwareLegacyFlip => "Hardware: Legacy Flip",
            Mode::HardwareLegacyCopy => "Hardware: Legacy Copy",
            Mode::HardwareIndependentFlip => "Hardware: Independent Flip",
            Mode::ComposedFlip => "Composed: Flip",
            Mode::ComposedCopy => "Composed: Copy",
            Mode::ComposedComposition => "Composed: Composition",
        }
    }
    pub fn from_label(s: &str) -> Mode {
        [Mode::HardwareLegacyFlip, Mode::HardwareLegacyCopy, Mode::HardwareIndependentFlip, Mode::ComposedFlip, Mode::ComposedCopy, Mode::ComposedComposition]
            .into_iter().find(|m| m.label() == s).unwrap_or(Mode::Unknown)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum State {
    Pending,
    Displayed,
    Discarded,
    Unknown,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::Pending => "pending",
            State::Displayed => "displayed",
            State::Discarded => "discarded",
            State::Unknown => "unknown",
        }
    }
}

/// What the display time is based on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Basis {
    /// the scan-out interrupt that showed it (vsync or hsync DPC)
    Scanout,
    /// an immediate flip, or a copy to the front buffer
    Immediate,
    /// the compositor confirmed the frame holding it
    TokenConfirmed,
}

impl Basis {
    pub fn label(self) -> &'static str {
        match self {
            Basis::Scanout => "scanout",
            Basis::Immediate => "immediate",
            Basis::TokenConfirmed => "token-confirmed",
        }
    }
}

/// One present of the process, as finally known.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PresentRecord {
    /// QPC ticks at the start of the present call
    pub qpc_start: i64,
    pub qpc_stop: Option<i64>,
    pub tid: u32,
    /// "DXGI", or "Other" (kernel events without a DXGI call: Vulkan, OpenGL...)
    pub runtime: String,
    pub swapchain: u64,
    pub sync_interval: Option<u32>,
    pub flags: u32,
    pub mode: Mode,
    pub state: State,
    pub qpc_display: Option<i64>,
    pub basis: Option<Basis>,
    /// QPC ticks when the GPU finished the present's work: its present packet's DxgKrnl
    /// `QueuePacket::Stop` (PresentMon's `ReadyTime`, its `msUntilRenderComplete`)
    #[serde(default)]
    pub qpc_ready: Option<i64>,
    /// why the state is what it is, when not plain
    pub note: Option<String>,
}

#[derive(Clone, Debug)]
struct Present {
    rec: PresentRecord,
    test: bool,
    token: Option<(u64, u32, u64)>,
    submit: Option<u32>,
    /// the GPU context of the packet `submit` names, when known
    submit_ctx: Option<u64>,
    in_frame: bool,
    waiting_scanout: bool,
}

/// DXGI_PRESENT_TEST: a present call that only asks whether presenting would work.
const DXGI_PRESENT_TEST: u64 = 0x1;
/// DXGI_STATUS_OCCLUDED: nothing was shown (window hidden or minimised).
const DXGI_STATUS_OCCLUDED: u64 = 0x087A_0001;
/// MMIOFlip Flags: FlipImmediate.
const MMIO_FLIP_IMMEDIATE: u64 = 0x2;
/// MMIOFlipMultiPlaneOverlay FlipEntryStatusAfterFlip: FlipWaitVSync, FlipWaitHSync.
const FLIP_WAIT_VSYNC: u64 = 0x5;
const FLIP_WAIT_HSYNC: u64 = 0xf;
/// Win32k TokenState values.
const TOKEN_IN_FRAME: u64 = 3;
const TOKEN_CONFIRMED: u64 = 4;
const TOKEN_RETIRED: u64 = 5;
const TOKEN_DISCARDED: u64 = 6;

/// A present without an outcome this long after its start is closed as unknown.
pub const PENDING_TIMEOUT_S: f64 = 2.0;

/// One raw event.
#[derive(Clone, Copy, Debug)]
pub struct EventIn<'a> {
    pub provider: Provider,
    pub id: u16,
    pub version: u8,
    pub pid: u32,
    pub tid: u32,
    pub qpc: i64,
    pub ptr64: bool,
    pub data: &'a [u8],
}

/// Counters of what the tracker saw (for run.json; a large `kernel_unmatched` or many unknown
/// presents means the model did not fit this system).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TrackerStats {
    pub events: u64,
    pub events_used: u64,
    /// "<provider> <id> v<version>" seen with a version this build does not know
    pub unknown_versions: BTreeMap<String, u64>,
    pub short_payloads: u64,
    pub test_presents: u64,
    /// kernel events of the process on a thread with no open DXGI present
    pub kernel_unmatched: u64,
    pub presents_open_at_end: u64,
}

pub struct Tracker {
    pid: u32,
    freq: i64,
    next_id: u64,
    live: HashMap<u64, Present>,
    by_thread: HashMap<u32, u64>,
    by_token: HashMap<(u64, u32, u64), u64>,
    by_submit: HashMap<u32, u64>,
    /// legacy flips programmed for the next vsync, per VidPn source
    waiting_vsync: HashMap<u32, Vec<u64>>,
    dxgi_seen: bool,
    last_sweep: i64,
    done: Vec<PresentRecord>,
    /// Every present closed, (QPC at its call's start, swap chain), until [`Tracker::take_live`]
    /// takes them: the run screen's per-shot fps reads them while the capture runs.
    live_starts: Vec<(i64, u64)>,
    pub stats: TrackerStats,
}

impl Tracker {
    /// Track the presents of `pid`; `freq`: QPC ticks per second (event timestamps are QPC).
    pub fn new(pid: u32, freq: i64) -> Tracker {
        Tracker { pid, freq: freq.max(1), next_id: 0, live: HashMap::new(), by_thread: HashMap::new(), by_token: HashMap::new(),
                  by_submit: HashMap::new(), waiting_vsync: HashMap::new(), dxgi_seen: false, last_sweep: 0, done: vec![],
                  live_starts: vec![], stats: TrackerStats::default() }
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Feed one event.
    pub fn feed(&mut self, ev: &EventIn) {
        self.stats.events += 1;
        let Some(l) = layout(ev.provider, ev.id) else { return };
        if l.version != ev.version {
            *self.stats.unknown_versions.entry(format!("{} {} v{}", ev.provider.name(), ev.id, ev.version)).or_insert(0) += 1;
            return;
        }
        let d = decode(l, ev.data, ev.ptr64);
        if !d.complete() {
            self.stats.short_payloads += 1;
            return;
        }
        self.stats.events_used += 1;
        use ids::*;
        let mine = ev.pid == self.pid;
        match (ev.provider, ev.id) {
            (Provider::Dxgi, DXGI_PRESENT_START | DXGI_PRESENT_MPO_START) if mine => self.dxgi_start(ev, &d),
            (Provider::Dxgi, DXGI_PRESENT_STOP | DXGI_PRESENT_MPO_STOP) if mine => self.dxgi_stop(ev, &d),
            (Provider::DxgKrnl, DXGK_PRESENT_HISTORY_START | DXGK_PRESENT_HISTORY_DETAILED_START) if mine => {
                if let Some(p) = self.on_thread(ev, true) {
                    let m = match d.u("Model").unwrap_or(0) {
                        2 => Mode::ComposedFlip,
                        1 | 3 | 4 | 6 => Mode::ComposedCopy,
                        7 => Mode::ComposedComposition,
                        _ => Mode::Unknown,
                    };
                    self.set_mode_if_unknown(p, m);
                }
            }
            (Provider::DxgKrnl, DXGK_FLIP) if mine => {
                if let Some(p) = self.on_thread(ev, true) {
                    self.set_mode_if_unknown(p, Mode::HardwareLegacyFlip);
                }
            }
            (Provider::DxgKrnl, DXGK_FLIP_MPO) if mine => {
                if let Some(p) = self.on_thread(ev, true) {
                    self.set_mode_if_unknown(p, Mode::HardwareIndependentFlip);
                }
            }
            (Provider::DxgKrnl, DXGK_BLIT) if mine => {
                if let Some(p) = self.on_thread(ev, true) {
                    if d.u("bRedirectedPresent").unwrap_or(0) != 0 {
                        self.set_mode_if_unknown(p, Mode::ComposedCopy);
                    } else {
                        self.set_mode_if_unknown(p, Mode::HardwareLegacyCopy);
                        self.display(p, ev.qpc, Basis::Immediate);
                    }
                }
            }
            (Provider::DxgKrnl, DXGK_QUEUE_PACKET_START) if mine => {
                if d.u("bPresent").unwrap_or(0) != 0 {
                    if let Some(p) = self.on_thread(ev, false) {
                        let seq = d.u("SubmitSequence").unwrap_or(0) as u32;
                        self.link_submit(p, seq, d.u("hContext"));
                    }
                }
            }
            (Provider::DxgKrnl, DXGK_QUEUE_PACKET_STOP) => {
                // the GPU finished the present packet, so the work queued before it (PresentMon's
                // ReadyTime); it arrives in any process's context, hence matched by sequence and context
                let seq = d.u("SubmitSequence").unwrap_or(0) as u32;
                if let Some(p) = self.by_submit.get(&seq).copied() {
                    if let Some(x) = self.live.get_mut(&p) {
                        if x.submit_ctx.is_none_or(|c| Some(c) == d.u("hContext")) && x.rec.qpc_ready.is_none() {
                            x.rec.qpc_ready = Some(ev.qpc);
                        }
                    }
                }
            }
            (Provider::DxgKrnl, DXGK_PRESENT) if mine => {
                // the end of the kernel present call: closes a present that has no DXGI call
                if let Some(id) = self.by_thread.get(&ev.tid).copied() {
                    if self.live.get(&id).map(|p| p.rec.runtime != "DXGI").unwrap_or(false) {
                        self.by_thread.remove(&ev.tid);
                        if let Some(p) = self.live.get_mut(&id) {
                            p.rec.qpc_stop = Some(ev.qpc);
                        }
                    }
                } else if !self.dxgi_seen {
                    // a present call seen only here (a kernel event before any DXGI one)
                    let _ = self.on_thread(ev, true);
                    self.by_thread.remove(&ev.tid);
                }
            }
            (Provider::Win32k, WIN32K_TOKEN_COMPOSITION_SURFACE_OBJECT) if mine => {
                if let Some(p) = self.on_thread(ev, true) {
                    let key = (d.u("CompositionSurfaceLuid").unwrap_or(0), d.u("PresentCount").unwrap_or(0) as u32, d.u("BindId").unwrap_or(0));
                    if let Some(old) = self.live.get(&p).and_then(|x| x.token) {
                        self.by_token.remove(&old);
                    }
                    self.by_token.insert(key, p);
                    if let Some(x) = self.live.get_mut(&p) {
                        x.token = Some(key);
                        if matches!(x.rec.mode, Mode::Unknown | Mode::ComposedCopy) {
                            x.rec.mode = Mode::ComposedFlip;
                        }
                    }
                }
            }
            (Provider::Win32k, WIN32K_TOKEN_STATE_CHANGED) => {
                let key = (d.u("CompositionSurfaceLuid").unwrap_or(0), d.u("PresentCount").unwrap_or(0) as u32, d.u("BindId").unwrap_or(0));
                if let Some(p) = self.by_token.get(&key).copied() {
                    self.token_state(p, ev.qpc, d.u("NewState").unwrap_or(0), d.u("IndependentFlip").unwrap_or(0) != 0);
                }
            }
            (Provider::DxgKrnl, DXGK_INDEPENDENT_FLIP) => {
                let key = (d.u("CompositionSurfaceLuid").unwrap_or(0), d.u("PresentCount").unwrap_or(0) as u32, d.u("BindId").unwrap_or(0));
                if let Some(p) = self.by_token.get(&key).copied() {
                    if let Some(x) = self.live.get_mut(&p) {
                        x.rec.mode = Mode::HardwareIndependentFlip;
                    }
                    self.link_submit(p, d.u("SubmitSequence").unwrap_or(0) as u32, d.u("hContext"));
                }
            }
            (Provider::DxgKrnl, DXGK_MMIO_FLIP) => {
                let seq = d.u("FlipSubmitSequence").unwrap_or(0) as u32;
                if let Some(p) = self.by_submit.get(&seq).copied() {
                    if d.u("Flags").unwrap_or(0) & MMIO_FLIP_IMMEDIATE != 0 {
                        self.display(p, ev.qpc, Basis::Immediate);
                        self.finish_if_untokened(p);
                    } else {
                        let src = d.u("VidPnSourceId").unwrap_or(0) as u32;
                        if let Some(x) = self.live.get_mut(&p) {
                            x.waiting_scanout = true;
                        }
                        self.waiting_vsync.entry(src).or_default().push(p);
                    }
                }
            }
            (Provider::DxgKrnl, DXGK_MMIO_FLIP_MPO) => {
                let seq = (d.u("FlipSubmitSequence").unwrap_or(0) >> 32) as u32;
                if let Some(p) = self.by_submit.get(&seq).copied() {
                    let st = d.u("FlipEntryStatusAfterFlip").unwrap_or(0);
                    if st == FLIP_WAIT_VSYNC || st == FLIP_WAIT_HSYNC {
                        if let Some(x) = self.live.get_mut(&p) {
                            x.waiting_scanout = true;
                        }
                    } else {
                        self.display(p, ev.qpc, Basis::Immediate);
                        self.finish_if_untokened(p);
                    }
                }
            }
            (Provider::DxgKrnl, DXGK_VSYNC_DPC) => {
                let seq = (d.u("FlipFenceId").unwrap_or(0) >> 32) as u32;
                let src = d.u("VidPnSourceId").unwrap_or(0) as u32;
                let hit = if seq != 0 { self.by_submit.get(&seq).copied() } else { None };
                let waiting = self.waiting_vsync.remove(&src).unwrap_or_default();
                // the flip this vsync scanned out: the fence's, else the last one programmed
                let shown = hit.or_else(|| waiting.last().copied());
                if let Some(s) = shown {
                    let s_seq = self.live.get(&s).and_then(|x| x.submit).unwrap_or(0);
                    for w in waiting {
                        if w == s {
                            continue;
                        }
                        let w_seq = self.live.get(&w).and_then(|x| x.submit).unwrap_or(0);
                        if w_seq < s_seq {
                            self.discard(w, "replaced before scan-out");
                            self.finish_if_untokened(w);
                        } else {
                            self.waiting_vsync.entry(src).or_default().push(w);
                        }
                    }
                    self.display(s, ev.qpc, Basis::Scanout);
                    self.finish_if_untokened(s);
                }
            }
            (Provider::DxgKrnl, DXGK_VSYNC_DPC_MPO | DXGK_HSYNC_DPC_MPO) => {
                for v in d.arr("FlipSubmitSequence").unwrap_or(&[]).to_vec() {
                    let seq = (v >> 32) as u32;
                    if let Some(p) = self.by_submit.get(&seq).copied() {
                        if self.live.get(&p).map(|x| x.waiting_scanout).unwrap_or(false) {
                            self.display(p, ev.qpc, Basis::Scanout);
                            self.finish_if_untokened(p);
                        }
                    }
                }
            }
            (Provider::DxgKrnl, _) if mine && !self.by_thread.contains_key(&ev.tid) && self.dxgi_seen => {
                self.stats.kernel_unmatched += 1;
            }
            _ => {}
        }
        self.sweep(ev.qpc);
    }

    fn new_present(&mut self, ev: &EventIn, runtime: &str) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.live.insert(id, Present {
            rec: PresentRecord { qpc_start: ev.qpc, qpc_stop: None, tid: ev.tid, runtime: runtime.into(), swapchain: 0, sync_interval: None, flags: 0,
                                 mode: Mode::Unknown, state: State::Pending, qpc_display: None, basis: None, qpc_ready: None,
                                 note: None },
            test: false, token: None, submit: None, submit_ctx: None, in_frame: false, waiting_scanout: false,
        });
        id
    }

    fn dxgi_start(&mut self, ev: &EventIn, d: &Decoded) {
        self.dxgi_seen = true;
        let id = self.new_present(ev, "DXGI");
        let flags = d.u("Flags").unwrap_or(0);
        if let Some(p) = self.live.get_mut(&id) {
            p.rec.swapchain = d.u("pIDXGISwapChain").unwrap_or(0);
            p.rec.sync_interval = d.u("SyncInterval").map(|v| v as u32);
            p.rec.flags = flags as u32;
            p.test = flags & DXGI_PRESENT_TEST != 0;
        }
        // an earlier call on this thread that never stopped (a lost event) stays live on its keys
        self.by_thread.insert(ev.tid, id);
    }

    fn dxgi_stop(&mut self, ev: &EventIn, d: &Decoded) {
        let Some(id) = self.by_thread.remove(&ev.tid) else { return };
        let Some(p) = self.live.get_mut(&id) else { return };
        if p.test {
            self.stats.test_presents += 1;
            self.forget(id);
            return;
        }
        p.rec.qpc_stop = Some(ev.qpc);
        let r = d.u("Result").unwrap_or(0);
        if r & 0x8000_0000 != 0 {
            self.discard(id, &format!("the present call failed ({r:#010x})"));
            self.finish(id);
        } else if r == DXGI_STATUS_OCCLUDED {
            self.discard(id, "occluded (the window was hidden)");
            self.finish(id);
        }
    }

    /// The present open on the event's thread, if the event is the tracked process's. `create`: a
    /// kernel present call with no DXGI one around it (Vulkan, OpenGL) starts a present, but only
    /// while the process has shown no DXGI present at all (else it is counted as unmatched).
    fn on_thread(&mut self, ev: &EventIn, create: bool) -> Option<u64> {
        match self.by_thread.get(&ev.tid).copied() {
            Some(id) => {
                if self.live.get(&id).map(|p| p.test).unwrap_or(true) {
                    None
                } else {
                    Some(id)
                }
            }
            None if create && !self.dxgi_seen => {
                let id = self.new_present(ev, "Other");
                self.by_thread.insert(ev.tid, id);
                Some(id)
            }
            None => {
                self.stats.kernel_unmatched += 1;
                None
            }
        }
    }

    fn set_mode_if_unknown(&mut self, id: u64, m: Mode) {
        if let Some(p) = self.live.get_mut(&id) {
            if p.rec.mode == Mode::Unknown {
                p.rec.mode = m;
            }
        }
    }

    fn link_submit(&mut self, id: u64, seq: u32, ctx: Option<u64>) {
        if let Some(p) = self.live.get_mut(&id) {
            p.submit_ctx = ctx;
            if let Some(old) = p.submit.replace(seq) {
                self.by_submit.remove(&old);
            }
            self.by_submit.insert(seq, id);
        }
    }

    fn display(&mut self, id: u64, qpc: i64, basis: Basis) {
        if let Some(p) = self.live.get_mut(&id) {
            if basis != Basis::TokenConfirmed {
                p.waiting_scanout = false;
            }
            match p.rec.state {
                State::Pending => {
                    p.rec.state = State::Displayed;
                    p.rec.qpc_display = Some(qpc);
                    p.rec.basis = Some(basis);
                }
                // a scan-out time is better than the compositor's confirmation
                State::Displayed if p.rec.basis == Some(Basis::TokenConfirmed) && basis != Basis::TokenConfirmed => {
                    p.rec.qpc_display = Some(qpc);
                    p.rec.basis = Some(basis);
                }
                _ => {}
            }
        }
    }

    fn discard(&mut self, id: u64, why: &str) {
        if let Some(p) = self.live.get_mut(&id) {
            if p.rec.state == State::Pending {
                p.rec.state = State::Discarded;
                p.rec.note = Some(why.into());
            }
        }
    }

    fn token_state(&mut self, id: u64, qpc: i64, state: u64, independent: bool) {
        match state {
            TOKEN_IN_FRAME => {
                if let Some(p) = self.live.get_mut(&id) {
                    p.in_frame = true;
                    if independent && p.rec.mode == Mode::ComposedFlip {
                        p.rec.mode = Mode::HardwareIndependentFlip;
                    }
                }
            }
            TOKEN_CONFIRMED => self.display(id, qpc, Basis::TokenConfirmed),
            TOKEN_RETIRED => {
                // replaced on screen: it was shown, even if the confirmation was not seen
                if let Some(p) = self.live.get_mut(&id) {
                    if p.rec.state == State::Pending {
                        p.rec.state = State::Displayed;
                        p.rec.note = Some("retired without a confirmed display time".into());
                    }
                }
                self.finish(id);
            }
            TOKEN_DISCARDED => {
                self.discard(id, "dropped by the compositor");
                self.finish(id);
            }
            _ => {}
        }
    }

    /// A present followed through tokens ends when its token is retired or discarded; others end
    /// at their scan-out or drop.
    fn finish_if_untokened(&mut self, id: u64) {
        if self.live.get(&id).map(|p| p.token.is_none()).unwrap_or(false) {
            self.finish(id);
        }
    }

    fn unlink(&mut self, id: u64) -> Option<Present> {
        let p = self.live.remove(&id)?;
        if let Some(k) = p.token {
            if self.by_token.get(&k) == Some(&id) {
                self.by_token.remove(&k);
            }
        }
        if let Some(s) = p.submit {
            if self.by_submit.get(&s) == Some(&id) {
                self.by_submit.remove(&s);
            }
        }
        if self.by_thread.get(&p.rec.tid) == Some(&id) {
            self.by_thread.remove(&p.rec.tid);
        }
        for v in self.waiting_vsync.values_mut() {
            v.retain(|x| *x != id);
        }
        Some(p)
    }

    fn forget(&mut self, id: u64) {
        self.unlink(id);
    }

    fn finish(&mut self, id: u64) {
        if let Some(p) = self.unlink(id) {
            self.live_starts.push((p.rec.qpc_start, p.rec.swapchain));
            if self.live_starts.len() > Self::LIVE_KEPT {
                let extra = self.live_starts.len() - Self::LIVE_KEPT;
                self.live_starts.drain(..extra);
            }
            self.done.push(p.rec);
        }
    }

    /// Presents kept for [`Tracker::take_live`] when nobody takes them (minutes at a high rate).
    const LIVE_KEPT: usize = 200_000;

    /// The presents closed since the last take, whatever their outcome: (QPC at the call's start,
    /// swap chain), in close order (not always start order).
    pub fn take_live(&mut self) -> Vec<(i64, u64)> {
        std::mem::take(&mut self.live_starts)
    }

    /// Close presents with no outcome [`PENDING_TIMEOUT_S`] after their start (at most 4 times a
    /// second); displayed ones still waiting for their token's end are closed as displayed.
    fn sweep(&mut self, now: i64) {
        if now - self.last_sweep < self.freq / 4 {
            return;
        }
        self.last_sweep = now;
        let limit = (PENDING_TIMEOUT_S * self.freq as f64) as i64;
        let old: Vec<u64> = self.live.iter().filter(|(_, p)| now - p.rec.qpc_start > limit).map(|(id, _)| *id).collect();
        for id in old {
            if let Some(p) = self.live.get_mut(&id) {
                if p.rec.state == State::Pending {
                    p.rec.state = State::Unknown;
                    p.rec.note = Some(format!("no outcome within {PENDING_TIMEOUT_S} s"));
                }
            }
            self.finish(id);
        }
    }

    /// Take the presents closed so far (in close order).
    pub fn drain(&mut self) -> Vec<PresentRecord> {
        std::mem::take(&mut self.done)
    }

    /// End of capture: every open present is closed (pending ones as unknown). Records sorted by start.
    pub fn finish_all(mut self) -> (Vec<PresentRecord>, TrackerStats) {
        let ids: Vec<u64> = self.live.keys().copied().collect();
        self.stats.presents_open_at_end = ids.iter().filter(|i| self.live.get(i).map(|p| p.rec.state == State::Pending && !p.test).unwrap_or(false)).count() as u64;
        for id in ids {
            if self.live.get(&id).map(|p| p.test).unwrap_or(false) {
                self.forget(id);
                continue;
            }
            if let Some(p) = self.live.get_mut(&id) {
                if p.rec.state == State::Pending {
                    p.rec.state = State::Unknown;
                    p.rec.note = Some("the capture ended before its outcome".into());
                }
            }
            self.finish(id);
        }
        let mut out = std::mem::take(&mut self.done);
        out.sort_by_key(|r| r.qpc_start);
        (out, self.stats)
    }
}

// ------------------------------------------------------------------ summaries and files

/// Counts over a set of presents.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Counts {
    pub presented: u64,
    pub displayed: u64,
    pub discarded: u64,
    pub unknown: u64,
    pub modes: BTreeMap<String, u64>,
}

pub fn counts<'a>(rows: impl IntoIterator<Item = (&'a str, Mode)>) -> Counts {
    let mut c = Counts::default();
    for (state, mode) in rows {
        c.presented += 1;
        match state {
            "displayed" => c.displayed += 1,
            "discarded" => c.discarded += 1,
            _ => c.unknown += 1,
        }
        *c.modes.entry(mode.label().to_string()).or_insert(0) += 1;
    }
    c
}

pub fn record_counts(recs: &[PresentRecord]) -> Counts {
    counts(recs.iter().map(|r| (r.state.label(), r.mode)))
}

/// `presents.csv`: one row per present of the process. `ready_ms`: from the call's start to the
/// GPU finishing the present's packet (empty when that was not seen).
pub const PRESENTS_HEADER: &str = "epoch_s,call_ms,ready_ms,display_latency_ms,state,mode,display_basis,runtime,swap_chain,sync_interval,flags,thread,note";

/// The rows of `presents.csv`; `to_epoch` maps QPC ticks to epoch seconds, `freq` ticks per second.
pub fn presents_csv(recs: &[PresentRecord], freq: i64, to_epoch: &dyn Fn(i64) -> f64) -> String {
    let ms = |a: i64, b: i64| format!("{:.3}", (b - a) as f64 * 1000.0 / freq.max(1) as f64);
    let mut out = String::from(PRESENTS_HEADER);
    out.push('\n');
    for r in recs {
        let note = r.note.as_deref().unwrap_or("").replace([',', '\n', '"'], " ");
        out.push_str(&format!("{:.6},{},{},{},{},{},{},{},{:#x},{},{:#x},{},{}\n",
            to_epoch(r.qpc_start), r.qpc_stop.map(|s| ms(r.qpc_start, s)).unwrap_or_default(),
            r.qpc_ready.map(|s| ms(r.qpc_start, s)).unwrap_or_default(),
            r.qpc_display.map(|d| ms(r.qpc_start, d)).unwrap_or_default(), r.state.label(), r.mode.label(),
            r.basis.map(|b| b.label()).unwrap_or(""), r.runtime, r.swapchain, r.sync_interval.map(|s| s.to_string()).unwrap_or_default(),
            r.flags, r.tid, note));
    }
    out
}

/// One row of `presents.csv`, as the report reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct PresentRow {
    pub t: f64,
    pub state: String,
    pub mode: Mode,
    pub display_latency_ms: Option<f64>,
    /// the swap chain's address as written (`0x...`); None in files without the column
    pub swap_chain: Option<String>,
}

pub fn read_presents_csv(text: &str) -> Vec<PresentRow> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let Some(h) = lines.next() else { return vec![] };
    let head: Vec<&str> = h.split(',').map(str::trim).collect();
    let col = |n: &str| head.iter().position(|x| *x == n);
    let (Some(ct), Some(cs), Some(cm)) = (col("epoch_s"), col("state"), col("mode")) else { return vec![] };
    let cl = col("display_latency_ms");
    let csc = col("swap_chain");
    lines.filter_map(|l| {
        let v: Vec<&str> = l.split(',').collect();
        Some(PresentRow { t: v.get(ct)?.trim().parse().ok()?, state: v.get(cs)?.trim().to_string(), mode: Mode::from_label(v.get(cm)?.trim()),
                          display_latency_ms: cl.and_then(|c| v.get(c)).and_then(|s| s.trim().parse().ok()),
                          swap_chain: csc.and_then(|c| v.get(c)).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) })
    }).collect()
}

/// Why the tool cannot capture present events without the rights (launcher, report, runner).
pub const NO_CAPTURE_RIGHTS: &str = "Bench can't measure frame times for this port: Windows only lets elevated programs or members of Performance Log Users read present events";

/// Fewer presents than this on the main swap chain: no frame times from the presents.
pub const MIN_PRESENT_FRAMES: usize = 2;

/// Frame times measured from the game's own presents (`presents.csv`, the tool's ETW capture),
/// for a port that logs none per frame: the time between consecutive Present calls on its main
/// swap chain (the one with the most presents), whatever became of each present (displayed,
/// discarded or unknown), like PresentMon's `MsBetweenPresents`. One `(t, ms)` per present after
/// the first, `t` its call time (epoch seconds), as a port's per-frame log gives them.
pub fn frames_from_presents(rows: &[PresentRow]) -> Vec<(f64, f64)> {
    let Some(main) = main_swap_chain(rows.iter().map(|r| r.swap_chain.as_deref().unwrap_or(""))) else { return vec![] };
    let mut t: Vec<f64> = rows.iter().filter(|r| r.swap_chain.as_deref().unwrap_or("") == main).map(|r| r.t).collect();
    t.sort_by(|a, b| a.total_cmp(b));
    if t.len() < MIN_PRESENT_FRAMES {
        return vec![];
    }
    t.windows(2).filter(|w| w[1] > w[0]).map(|w| (w[1], (w[1] - w[0]) * 1000.0)).collect()
}

/// The game's main swap chain among the swap chains of its presents (one entry per present, as
/// written in `presents.csv`): the one with the most presents; on a tie the first in address order
/// (deterministic). The report's frame times and the frame-time log both use it.
pub fn main_swap_chain<'a>(chains: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let mut per_chain: BTreeMap<&str, usize> = BTreeMap::new();
    for c in chains {
        *per_chain.entry(c).or_default() += 1;
    }
    per_chain.iter().fold(None::<(&str, usize)>, |best, (k, n)| match best {
        Some((_, bn)) if bn >= *n => best,
        _ => Some((k, *n)),
    }).map(|(k, _)| k)
}

/// How far before the capture's first present [`fill_capture_start`] takes the port's frames (the
/// frames that can still reach into the first measured segment; the loading before it stays out).
pub const FILL_BACK_S: f64 = 1.0;

/// The present events' frames with the time before the capture's first present filled from the
/// port's own per-frame log `log` (same clock): the capture knows nothing before its first
/// present, not even how long the frame it ends took. A game stalled when the capture started
/// (stillstall, 2026-12-04: a 10 s frame under way when Bench's ETW session started, presented
/// 3.3 s into the first shot) left the shot's start without presents, and the presents were called
/// too sparse there. The port's frames presented up to the first captured present (within a
/// quarter of the first present-to-present interval, at most 50 ms, for clock skew; that frame is
/// the first present's own), back to [`FILL_BACK_S`] before it, go before the presents; the
/// presents follow unchanged. Returns the frames and how many came from the log.
pub fn fill_capture_start(presents: Vec<(f64, f64)>, log: &[(f64, f64)]) -> (Vec<(f64, f64)>, usize) {
    let Some(first) = presents.first() else { return (presents, 0) };
    let t_first = first.0 - first.1 / 1000.0;
    let tol = (first.1 / 4000.0).clamp(0.001, 0.05);
    let prefix: Vec<(f64, f64)> = log.iter().filter(|f| f.0 <= t_first + tol && f.0 >= t_first - FILL_BACK_S).copied().collect();
    let n = prefix.len();
    if n == 0 {
        return (presents, 0);
    }
    let mut out = prefix;
    out.extend(presents);
    (out, n)
}

/// The displayed presents' call starts (QPC), ascending: the displayed series of `framegen`, like
/// PresentMon's `--qpc_time` CPUStartTime rows.
pub fn displayed_starts(recs: &[PresentRecord]) -> Vec<i64> {
    let mut v: Vec<i64> = recs.iter().filter(|r| r.state == State::Displayed).map(|r| r.qpc_start).collect();
    v.sort_unstable();
    v
}

// ------------------------------------------------------------------ synthetic events (tests, e2e)

/// A synthetic event: provider, id, version, pid, tid, QPC, payload (64-bit pointers).
pub type SynthEvent = (Provider, u16, u8, u32, u32, i64, Vec<u8>);

/// Events of a synthetic process presenting at `fps` through a composed flip swap chain: presents
/// `first .. first + n`, present `i` starting at QPC `qpc0 + i * freq / fps`. Every present is
/// displayed except each `drop_every`-th (0: none), which the compositor discards. In time order.
#[allow(clippy::too_many_arguments)]
pub fn synthetic_composed_flip(pid: u32, tid: u32, qpc0: i64, freq: i64, fps: f64, first: u64, n: u64, drop_every: u64) -> Vec<SynthEvent> {
    let mut out = vec![];
    let step = freq as f64 / fps;
    let ev = |p: Provider, id: u16, pid: u32, tid: u32, q: i64, vals: &[(&str, Val)]| {
        let l = layout(p, id).unwrap();
        (p, id, l.version, pid, tid, q, encode(l, vals, true))
    };
    let luid = 0x0000_0001_0000_abcd_u64;
    for i in first..first + n {
        let q = qpc0 + (i as f64 * step) as i64;
        let key = [("CompositionSurfaceLuid", Val::One(luid)), ("PresentCount", Val::One(i + 1)), ("BindId", Val::One(7))];
        out.push(ev(Provider::Dxgi, ids::DXGI_PRESENT_START, pid, tid, q, &[("pIDXGISwapChain", Val::One(0x1234)), ("SyncInterval", Val::One(0))]));
        out.push(ev(Provider::DxgKrnl, ids::DXGK_PRESENT_HISTORY_DETAILED_START, pid, tid, q + 10, &[("Token", Val::One(0x9000 + i)), ("Model", Val::One(2))]));
        out.push(ev(Provider::Win32k, ids::WIN32K_TOKEN_COMPOSITION_SURFACE_OBJECT, pid, tid, q + 20, &key));
        // the present packet, queued in the call; the GPU finishes it a quarter frame later
        let pkt = [("hContext", Val::One(0xc000 + pid as u64)), ("SubmitSequence", Val::One(((pid as u64) << 20) + i + 1))];
        let mut start = pkt.to_vec();
        start.push(("bPresent", Val::One(1)));
        out.push(ev(Provider::DxgKrnl, ids::DXGK_QUEUE_PACKET_START, pid, tid, q + 25, &start));
        out.push(ev(Provider::DxgKrnl, ids::DXGK_QUEUE_PACKET_STOP, 4, 0, q + (step * 0.25) as i64, &pkt));
        out.push(ev(Provider::DxgKrnl, ids::DXGK_PRESENT, pid, tid, q + 30, &[("Flags", Val::One(0x8000))]));
        out.push(ev(Provider::Dxgi, ids::DXGI_PRESENT_STOP, pid, tid, q + 40, &[("Result", Val::One(0))]));
        let dwm = (pid + 1, 99);
        let st = |state: u64, at: i64, out: &mut Vec<_>| {
            let mut v = key.to_vec();
            v.push(("NewState", Val::One(state)));
            out.push(ev(Provider::Win32k, ids::WIN32K_TOKEN_STATE_CHANGED, dwm.0, dwm.1, at, &v));
        };
        if drop_every > 0 && (i + 1) % drop_every == 0 {
            st(TOKEN_DISCARDED, q + (step * 0.5) as i64, &mut out);
        } else {
            st(TOKEN_IN_FRAME, q + (step * 0.3) as i64, &mut out);
            st(TOKEN_CONFIRMED, q + (step * 0.6) as i64, &mut out);
            st(TOKEN_RETIRED, q + (step * 1.6) as i64, &mut out);
        }
    }
    out.sort_by_key(|e| e.5);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const F: i64 = 10_000_000;

    struct Feed {
        t: Tracker,
    }
    impl Feed {
        fn new(pid: u32) -> Feed {
            Feed { t: Tracker::new(pid, F) }
        }
        fn ev(&mut self, p: Provider, id: u16, pid: u32, tid: u32, q: i64, vals: &[(&str, Val)]) {
            let l = layout(p, id).unwrap();
            let data = encode(l, vals, true);
            self.t.feed(&EventIn { provider: p, id, version: l.version, pid, tid, qpc: q, ptr64: true, data: &data });
        }
    }
    fn one(v: u64) -> Val {
        Val::One(v)
    }

    #[test]
    fn decode_reads_scalars_arrays_and_pointer_widths() {
        let l = layout(Provider::DxgKrnl, ids::DXGK_VSYNC_DPC_MPO).unwrap();
        let data = encode(l, &[("PlaneCount", one(2)), ("PresentIdOrPhysicalAddress", Val::Many(vec![5, 6])), ("VidPnSourceId", one(1)),
                               ("FlipEntryCount", one(3)), ("FlipSubmitSequence", Val::Many(vec![7 << 32, 8 << 32, 9 << 32]))], true);
        assert_eq!(data.len(), 8 + 4 + 16 + 4 + 4 + 4 + 24);
        let d = decode(l, &data, true);
        assert!(d.complete());
        assert_eq!(d.arr("FlipSubmitSequence").unwrap(), &[7 << 32, 8 << 32, 9 << 32]);
        assert_eq!(d.u("VidPnSourceId"), Some(1));
        // a 32-bit producer: 4-byte pointers
        let l = layout(Provider::Dxgi, ids::DXGI_PRESENT_START).unwrap();
        let data = encode(l, &[("pIDXGISwapChain", one(0xdead_beef)), ("Flags", one(1)), ("SyncInterval", one(2))], false);
        assert_eq!(data.len(), 12);
        let d = decode(l, &data, false);
        assert_eq!((d.u("pIDXGISwapChain"), d.u("Flags"), d.u("SyncInterval")), (Some(0xdead_beef), Some(1), Some(2)));
        // short payload: incomplete, never read past the end; a corrupt count stops decoding
        let d = decode(l, &data[..6], false);
        assert!(!d.complete());
        assert_eq!(d.u("Flags"), None);
        let l = layout(Provider::DxgKrnl, ids::DXGK_HSYNC_DPC_MPO).unwrap();
        let d = decode(l, &encode(l, &[("PlaneCount", one(100_000))], true), true);
        assert!(!d.complete() && d.arr("ScannedPhysicalAddress").is_none());
    }

    #[test]
    fn layouts_are_unique_and_ids_listed() {
        for (i, a) in LAYOUTS.iter().enumerate() {
            assert!(!LAYOUTS[i + 1..].iter().any(|b| b.provider == a.provider && b.id == a.id), "{} {}", a.provider.name(), a.id);
            for (k, fd) in a.fields.iter().enumerate() {
                if let Some(c) = fd.count_of {
                    assert!(c < k && a.fields[c].count_of.is_none(), "{} {}", a.name, fd.name);
                }
            }
        }
        assert_eq!(event_ids(Provider::Win32k), vec![201, 301]);
        assert_eq!(event_ids(Provider::Dxgi), vec![42, 43, 55, 56]);
    }

    #[test]
    fn composed_flip_displayed_discarded_and_other_processes_ignored() {
        let evs = synthetic_composed_flip(100, 7, 1_000_000, F, 100.0, 0, 100, 10);
        let mut t = Tracker::new(100, F);
        for e in &evs {
            t.feed(&EventIn { provider: e.0, id: e.1, version: e.2, pid: e.3, tid: e.4, qpc: e.5, ptr64: true, data: &e.6 });
        }
        // another process's presents on the same machine
        for e in synthetic_composed_flip(555, 8, 1_000_000, F, 60.0, 0, 60, 0) {
            t.feed(&EventIn { provider: e.0, id: e.1, version: e.2, pid: e.3, tid: e.4, qpc: e.5, ptr64: true, data: &e.6 });
        }
        let (recs, st) = t.finish_all();
        let c = record_counts(&recs);
        assert_eq!((c.presented, c.displayed, c.discarded, c.unknown), (100, 90, 10, 0), "{c:?} {st:?}");
        assert_eq!(c.modes.get("Composed: Flip"), Some(&100));
        assert!(recs.iter().filter(|r| r.state == State::Displayed).all(|r| r.basis == Some(Basis::TokenConfirmed) && r.qpc_display.unwrap() > r.qpc_start));
        assert_eq!(st.kernel_unmatched, 0);
        assert_eq!(displayed_starts(&recs).len(), 90);
    }

    #[test]
    fn ready_time_from_the_present_packet_stop_matched_by_sequence_and_context() {
        // 100 fps: the GPU finishes each present's packet a quarter frame (2.5 ms) after the call,
        // the stop coming in another process's context; dropped presents get theirs too
        let evs = synthetic_composed_flip(100, 7, 1_000_000, F, 100.0, 0, 50, 10);
        let mut t = Tracker::new(100, F);
        for e in &evs {
            t.feed(&EventIn { provider: e.0, id: e.1, version: e.2, pid: e.3, tid: e.4, qpc: e.5, ptr64: true, data: &e.6 });
        }
        let (recs, _) = t.finish_all();
        assert_eq!(recs.len(), 50);
        assert!(recs.iter().all(|r| r.qpc_ready.map(|q| q - r.qpc_start) == Some(25_000)), "{recs:?}");
        let text = presents_csv(&recs, F, &|q| 1000.0 + q as f64 / F as f64);
        assert!(text.lines().nth(1).unwrap().split(',').nth(2) == Some("2.500"), "{text}");

        // a stop of the same sequence on another GPU context, or a second stop: not the present's
        let mut f = Feed::new(1);
        f.ev(Provider::Dxgi, ids::DXGI_PRESENT_START, 1, 5, 100, &[("pIDXGISwapChain", one(0xa))]);
        f.ev(Provider::DxgKrnl, ids::DXGK_QUEUE_PACKET_START, 1, 5, 110, &[("hContext", one(0xc1)), ("SubmitSequence", one(77)), ("bPresent", one(1))]);
        f.ev(Provider::Dxgi, ids::DXGI_PRESENT_STOP, 1, 5, 120, &[("Result", one(0))]);
        f.ev(Provider::DxgKrnl, ids::DXGK_QUEUE_PACKET_STOP, 4, 0, 150, &[("hContext", one(0xc2)), ("SubmitSequence", one(77))]);
        f.ev(Provider::DxgKrnl, ids::DXGK_QUEUE_PACKET_STOP, 4, 0, 300, &[("hContext", one(0xc1)), ("SubmitSequence", one(77))]);
        f.ev(Provider::DxgKrnl, ids::DXGK_QUEUE_PACKET_STOP, 4, 0, 400, &[("hContext", one(0xc1)), ("SubmitSequence", one(77))]);
        let (recs, _) = f.t.finish_all();
        assert_eq!(recs[0].qpc_ready, Some(300));
        // without a packet: none
        let mut f = Feed::new(1);
        f.ev(Provider::Dxgi, ids::DXGI_PRESENT_START, 1, 5, 100, &[("pIDXGISwapChain", one(0xa))]);
        f.ev(Provider::Dxgi, ids::DXGI_PRESENT_STOP, 1, 5, 120, &[("Result", one(0))]);
        f.ev(Provider::DxgKrnl, ids::DXGK_QUEUE_PACKET_STOP, 4, 0, 300, &[("hContext", one(0xc1)), ("SubmitSequence", one(77))]);
        assert_eq!(f.t.finish_all().0[0].qpc_ready, None);
    }

    #[test]
    fn independent_flip_scanout_time_and_test_presents() {
        let mut f = Feed::new(1);
        let key = |n: u64| vec![("CompositionSurfaceLuid", one(42)), ("PresentCount", one(n)), ("BindId", one(3))];
        // a DXGI_PRESENT_TEST call: not a present
        f.ev(Provider::Dxgi, ids::DXGI_PRESENT_START, 1, 5, 100, &[("Flags", one(1))]);
        f.ev(Provider::Dxgi, ids::DXGI_PRESENT_STOP, 1, 5, 110, &[]);
        f.ev(Provider::Dxgi, ids::DXGI_PRESENT_START, 1, 5, 1000, &[("SyncInterval", one(1))]);
        f.ev(Provider::Win32k, ids::WIN32K_TOKEN_COMPOSITION_SURFACE_OBJECT, 1, 5, 1010, &key(1));
        f.ev(Provider::Dxgi, ids::DXGI_PRESENT_STOP, 1, 5, 1020, &[]);
        let mut s = key(1);
        s.extend([("NewState", one(TOKEN_IN_FRAME)), ("IndependentFlip", one(1))]);
        f.ev(Provider::Win32k, ids::WIN32K_TOKEN_STATE_CHANGED, 2, 9, 1100, &s);
        let mut fl = key(1);
        fl.push(("SubmitSequence", one(77)));
        f.ev(Provider::DxgKrnl, ids::DXGK_INDEPENDENT_FLIP, 0, 0, 1110, &fl);
        f.ev(Provider::DxgKrnl, ids::DXGK_MMIO_FLIP_MPO, 0, 0, 1200, &[("FlipSubmitSequence", one(77 << 32 | 1)), ("FlipEntryStatusAfterFlip", one(FLIP_WAIT_VSYNC))]);
        // the compositor confirms before the scan-out interrupt is seen; the scan-out time wins
        let mut c = key(1);
        c.push(("NewState", one(TOKEN_CONFIRMED)));
        f.ev(Provider::Win32k, ids::WIN32K_TOKEN_STATE_CHANGED, 2, 9, 1250, &c);
        f.ev(Provider::DxgKrnl, ids::DXGK_VSYNC_DPC_MPO, 0, 0, 1300, &[("PlaneCount", one(1)), ("PresentIdOrPhysicalAddress", Val::Many(vec![0])),
            ("FlipEntryCount", one(1)), ("FlipSubmitSequence", Val::Many(vec![77 << 32 | 1]))]);
        let (recs, st) = f.t.finish_all();
        assert_eq!(st.test_presents, 1);
        assert_eq!(recs.len(), 1, "{recs:?}");
        let r = &recs[0];
        assert_eq!((r.mode, r.state, r.qpc_display, r.basis), (Mode::HardwareIndependentFlip, State::Displayed, Some(1300), Some(Basis::Scanout)));
        assert_eq!(r.sync_interval, Some(1));
    }

    #[test]
    fn legacy_flip_vsync_replacement_and_immediate() {
        let mut f = Feed::new(1);
        // three flips submitted; the first two programmed before one vsync: the older is replaced
        for (i, seq) in [(0u64, 10u64), (1, 11), (2, 12)] {
            let q = 1000 + i as i64 * 100;
            f.ev(Provider::Dxgi, ids::DXGI_PRESENT_START, 1, 5, q, &[]);
            f.ev(Provider::DxgKrnl, ids::DXGK_FLIP, 1, 5, q + 1, &[]);
            f.ev(Provider::DxgKrnl, ids::DXGK_QUEUE_PACKET_START, 1, 5, q + 2, &[("SubmitSequence", one(seq)), ("bPresent", one(1))]);
            f.ev(Provider::Dxgi, ids::DXGI_PRESENT_STOP, 1, 5, q + 3, &[]);
        }
        // a render packet on the same thread outside a present: not linked
        f.ev(Provider::DxgKrnl, ids::DXGK_QUEUE_PACKET_START, 1, 5, 1400, &[("SubmitSequence", one(99)), ("bPresent", one(0))]);
        f.ev(Provider::DxgKrnl, ids::DXGK_MMIO_FLIP, 4, 0, 1500, &[("FlipSubmitSequence", one(10)), ("VidPnSourceId", one(0))]);
        f.ev(Provider::DxgKrnl, ids::DXGK_MMIO_FLIP, 4, 0, 1510, &[("FlipSubmitSequence", one(11)), ("VidPnSourceId", one(0))]);
        f.ev(Provider::DxgKrnl, ids::DXGK_VSYNC_DPC, 4, 0, 1600, &[("VidPnSourceId", one(0)), ("FlipFenceId", one(0))]);
        f.ev(Provider::DxgKrnl, ids::DXGK_MMIO_FLIP, 4, 0, 1700, &[("FlipSubmitSequence", one(12)), ("Flags", one(MMIO_FLIP_IMMEDIATE))]);
        let (recs, _) = f.t.finish_all();
        let st: Vec<(State, Option<i64>)> = recs.iter().map(|r| (r.state, r.qpc_display)).collect();
        assert_eq!(st, vec![(State::Discarded, None), (State::Displayed, Some(1600)), (State::Displayed, Some(1700))], "{recs:?}");
        assert!(recs.iter().all(|r| r.mode == Mode::HardwareLegacyFlip));
        assert_eq!(recs[2].basis, Some(Basis::Immediate));
    }

    #[test]
    fn unknown_failed_and_occluded_presents_and_versions() {
        let mut f = Feed::new(1);
        // no kernel identity: unknown after the timeout (a later event triggers the sweep)
        f.ev(Provider::Dxgi, ids::DXGI_PRESENT_START, 1, 5, 0, &[]);
        f.ev(Provider::Dxgi, ids::DXGI_PRESENT_STOP, 1, 5, 10, &[]);
        f.ev(Provider::Dxgi, ids::DXGI_PRESENT_START, 1, 5, 20, &[]);
        f.ev(Provider::Dxgi, ids::DXGI_PRESENT_STOP, 1, 5, 30, &[("Result", one(0x887A_0005))]);
        f.ev(Provider::Dxgi, ids::DXGI_PRESENT_START, 1, 5, 40, &[]);
        f.ev(Provider::Dxgi, ids::DXGI_PRESENT_STOP, 1, 5, 50, &[("Result", one(DXGI_STATUS_OCCLUDED))]);
        f.ev(Provider::DxgKrnl, ids::DXGK_VSYNC_DPC, 0, 0, 3 * F, &[]);
        let drained = f.t.drain();
        assert_eq!(drained.len(), 3);
        assert_eq!(drained.iter().filter(|r| r.state == State::Unknown).count(), 1);
        assert_eq!(drained.iter().filter(|r| r.state == State::Discarded).count(), 2);
        // an event version this build does not know is counted, not decoded
        let l = layout(Provider::Dxgi, ids::DXGI_PRESENT_START).unwrap();
        let data = encode(l, &[], true);
        f.t.feed(&EventIn { provider: Provider::Dxgi, id: 42, version: 1, pid: 1, tid: 5, qpc: 3 * F + 1, ptr64: true, data: &data });
        f.t.feed(&EventIn { provider: Provider::Dxgi, id: 42, version: 0, pid: 1, tid: 5, qpc: 3 * F + 2, ptr64: true, data: &data[..3] });
        let (recs, st) = f.t.finish_all();
        assert!(recs.is_empty());
        assert_eq!(st.unknown_versions.get("Microsoft-Windows-DXGI 42 v1"), Some(&1));
        assert_eq!(st.short_payloads, 1);
    }

    #[test]
    fn kernel_only_runtime_and_unmatched_kernel_events() {
        // no DXGI at all (Vulkan): the kernel present call is the present; a blt to the front buffer is shown at once
        let mut f = Feed::new(3);
        f.ev(Provider::DxgKrnl, ids::DXGK_BLIT, 3, 1, 100, &[("bRedirectedPresent", one(0))]);
        f.ev(Provider::DxgKrnl, ids::DXGK_PRESENT, 3, 1, 110, &[]);
        let (recs, st) = f.t.finish_all();
        assert_eq!(recs.len(), 1);
        assert_eq!((recs[0].runtime.as_str(), recs[0].mode, recs[0].state), ("Other", Mode::HardwareLegacyCopy, State::Displayed));
        assert_eq!(st.kernel_unmatched, 0);
        // with DXGI presents seen, kernel events off their thread are not new presents
        let mut f = Feed::new(3);
        f.ev(Provider::Dxgi, ids::DXGI_PRESENT_START, 3, 1, 100, &[]);
        f.ev(Provider::Dxgi, ids::DXGI_PRESENT_STOP, 3, 1, 110, &[]);
        f.ev(Provider::DxgKrnl, ids::DXGK_PRESENT_HISTORY_DETAILED_START, 3, 2, 120, &[("Model", one(2))]);
        let (recs, st) = f.t.finish_all();
        assert_eq!(recs.len(), 1);
        assert_eq!(st.kernel_unmatched, 1);
    }

    #[test]
    fn csv_round_trip_and_counts() {
        let evs = synthetic_composed_flip(9, 1, 0, F, 50.0, 0, 25, 5);
        let mut t = Tracker::new(9, F);
        for e in &evs {
            t.feed(&EventIn { provider: e.0, id: e.1, version: e.2, pid: e.3, tid: e.4, qpc: e.5, ptr64: true, data: &e.6 });
        }
        let (recs, _) = t.finish_all();
        let text = presents_csv(&recs, F, &|q| 1000.0 + q as f64 / F as f64);
        assert!(text.starts_with(PRESENTS_HEADER));
        let rows = read_presents_csv(&text);
        assert_eq!(rows.len(), recs.len());
        assert!((rows[1].t - 1000.02).abs() < 1e-9, "{}", rows[1].t);
        let c = counts(rows.iter().map(|r| (r.state.as_str(), r.mode)));
        assert_eq!(c, record_counts(&recs));
        assert_eq!((c.presented, c.displayed, c.discarded), (25, 20, 5));
        assert!(rows.iter().filter(|r| r.state == "displayed").all(|r| r.display_latency_ms.unwrap() > 0.0));
    }
}
