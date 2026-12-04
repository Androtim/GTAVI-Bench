// SPDX-License-Identifier: GPL-3.0-or-later
//! Pin the rendered camera of the process we started, in its memory only (the file on disk is
//! never changed). Sites are found by address (a local camera map for one game build, rebased on
//! the title image's actual base) or by byte signature in the title's module or committed
//! executable regions. Original bytes are verified exactly before patching (a mismatch refuses
//! the pin); the process is suspended only for the writes; `restore` puts the originals back.

use std::path::Path;

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Diagnostics::Debug::{FlushInstructionCache, ReadProcessMemory, WriteProcessMemory};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32};
use windows::Win32::System::Memory::{VirtualProtectEx, VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SUSPEND_RESUME, PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
};

use crate::util::{from_wide, OwnedHandle};

pub const MAP_SCHEMA: &str = "gtavi-bench/camera-map/1";
/// The fake game's camera marker, XOR-ed so the plain bytes are in no image (tests rebuild it).
pub const FAKE_MARKER_KEY: u8 = 0x5a;
pub const FAKE_MARKER_XORED: &[u8] = b"\x1d\x0e\x1b\x0c\x13\x77\x18\x1f\x14\x19\x12\x77\x1c\x1b\x11\x1f\x77\x19\x1b\x17";

// ------------------------------------------------------------------ signatures

/// A byte pattern with wildcards: "48 8B ?? 05" (`?` or `??` matches any byte).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature(pub Vec<Option<u8>>);

impl Signature {
    pub fn parse(text: &str) -> crate::Result<Signature> {
        let mut v = Vec::new();
        for tok in text.split_whitespace() {
            if tok == "?" || tok == "??" {
                v.push(None);
            } else {
                v.push(Some(u8::from_str_radix(tok, 16).map_err(|_| crate::Error(format!("bad signature byte {tok:?}")))?));
            }
        }
        if v.is_empty() || v.iter().all(|b| b.is_none()) {
            return Err("empty signature".into());
        }
        Ok(Signature(v))
    }

    pub fn exact(bytes: &[u8]) -> Signature {
        Signature(bytes.iter().map(|b| Some(*b)).collect())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn matches_at(&self, buf: &[u8], at: usize) -> bool {
        at + self.0.len() <= buf.len() && self.0.iter().enumerate().all(|(i, b)| b.map(|b| buf[at + i] == b).unwrap_or(true))
    }
}

/// Every offset in `buf` where `sig` matches.
pub fn find_signature(buf: &[u8], sig: &Signature) -> Vec<usize> {
    if sig.is_empty() || sig.len() > buf.len() {
        return vec![];
    }
    // anchor on the first concrete byte
    let (anchor_i, anchor) = sig.0.iter().enumerate().find_map(|(i, b)| b.map(|b| (i, b))).unwrap();
    let mut out = Vec::new();
    let last = buf.len() - sig.len();
    let mut i = anchor_i;
    while i <= last + anchor_i {
        match buf[i..=last + anchor_i].iter().position(|&b| b == anchor) {
            None => break,
            Some(p) => {
                let start = i + p - anchor_i;
                if sig.matches_at(buf, start) {
                    out.push(start);
                }
                i += p + 1;
            }
        }
    }
    out
}

// ------------------------------------------------------------------ process memory

#[link(name = "ntdll", kind = "raw-dylib")]
extern "system" {
    fn NtSuspendProcess(h: HANDLE) -> i32;
    fn NtResumeProcess(h: HANDLE) -> i32;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Region {
    pub base: u64,
    pub size: u64,
    pub protect: u32,
    pub executable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Module {
    pub name: String,
    pub base: u64,
    pub size: u64,
}

/// Read/write another process's memory. Only ever opened on a process this tool started.
pub struct ProcessMemory {
    pub pid: u32,
    h: OwnedHandle,
}

unsafe impl Send for ProcessMemory {}
unsafe impl Sync for ProcessMemory {}

/// Resumes the process when dropped.
pub struct Suspended<'a>(&'a ProcessMemory);

impl Drop for Suspended<'_> {
    fn drop(&mut self) {
        unsafe {
            NtResumeProcess(self.0.h.0);
        }
    }
}

impl ProcessMemory {
    pub fn open(pid: u32) -> crate::Result<ProcessMemory> {
        let access = PROCESS_VM_OPERATION | PROCESS_VM_READ | PROCESS_VM_WRITE | PROCESS_QUERY_INFORMATION | PROCESS_SUSPEND_RESUME;
        let h = unsafe { OpenProcess(access, false, pid) }.map_err(|e| crate::Error(format!("OpenProcess({pid}) failed: {e}")))?;
        Ok(ProcessMemory { pid, h: OwnedHandle(h) })
    }

    pub fn read(&self, addr: u64, n: usize) -> crate::Result<Vec<u8>> {
        let mut buf = vec![0u8; n];
        let mut got = 0usize;
        unsafe { ReadProcessMemory(self.h.0, addr as *const _, buf.as_mut_ptr() as *mut _, n, Some(&mut got)) }
            .map_err(|e| crate::Error(format!("read {n} bytes at {addr:#x} failed: {e}")))?;
        if got != n {
            return Err(format!("read {n} bytes at {addr:#x}: got {got}").into());
        }
        Ok(buf)
    }

    /// Write; `code`: make the range writable for the write, restore its protection, flush the
    /// instruction cache.
    pub fn write(&self, addr: u64, data: &[u8], code: bool) -> crate::Result<()> {
        let mut old = PAGE_PROTECTION_FLAGS(0);
        unsafe {
            if code {
                VirtualProtectEx(self.h.0, addr as *const _, data.len(), PAGE_EXECUTE_READWRITE, &mut old)
                    .map_err(|e| crate::Error(format!("VirtualProtectEx {addr:#x} failed: {e}")))?;
            }
            let mut got = 0usize;
            let r = WriteProcessMemory(self.h.0, addr as *const _, data.as_ptr() as *const _, data.len(), Some(&mut got));
            if code {
                let mut tmp = PAGE_PROTECTION_FLAGS(0);
                let _ = VirtualProtectEx(self.h.0, addr as *const _, data.len(), old, &mut tmp);
                let _ = FlushInstructionCache(self.h.0, Some(addr as *const _), data.len());
            }
            r.map_err(|e| crate::Error(format!("write {} bytes at {addr:#x} failed: {e}", data.len())))?;
            if got != data.len() {
                return Err(format!("write at {addr:#x}: wrote {got} of {}", data.len()).into());
            }
        }
        Ok(())
    }

    /// Suspend every thread of the process until the guard drops.
    pub fn suspend(&self) -> crate::Result<Suspended<'_>> {
        let st = unsafe { NtSuspendProcess(self.h.0) };
        if st < 0 {
            return Err(format!("NtSuspendProcess failed: {st:#x}").into());
        }
        Ok(Suspended(self))
    }

    /// Committed regions (all, or executable ones only).
    pub fn regions(&self, executable_only: bool) -> Vec<Region> {
        let mut out = Vec::new();
        let mut addr: u64 = 0;
        loop {
            let mut mbi = MEMORY_BASIC_INFORMATION::default();
            let n = unsafe { VirtualQueryEx(self.h.0, Some(addr as *const _), &mut mbi, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) };
            if n == 0 {
                break;
            }
            let base = mbi.BaseAddress as u64;
            let size = mbi.RegionSize as u64;
            let prot = mbi.Protect.0;
            let exec = prot & 0xf0 != 0; // PAGE_EXECUTE*
            let guard_or_noaccess = prot & 0x100 != 0 || prot & 0x01 != 0 || prot == 0;
            if mbi.State == MEM_COMMIT && !guard_or_noaccess && (!executable_only || exec) {
                out.push(Region { base, size, protect: prot, executable: exec });
            }
            let next = base.saturating_add(size);
            if next <= addr {
                break;
            }
            addr = next;
        }
        out
    }

    /// Loaded modules (Toolhelp snapshot): name, base, size.
    pub fn modules(&self) -> Vec<Module> {
        let mut out = Vec::new();
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, self.pid) else { return out };
            let snap = OwnedHandle(snap);
            let mut e = MODULEENTRY32W { dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32, ..Default::default() };
            let mut ok = Module32FirstW(snap.0, &mut e).is_ok();
            while ok {
                out.push(Module { name: from_wide(&e.szModule), base: e.modBaseAddr as u64, size: e.modBaseSize as u64 });
                ok = Module32NextW(snap.0, &mut e).is_ok();
            }
        }
        out
    }

    /// Scan [start, start+len) for `sig` in 1 MiB chunks with overlap; unreadable pages are skipped.
    pub fn scan_range(&self, start: u64, len: u64, sig: &Signature, max_hits: usize) -> Vec<u64> {
        const CHUNK: u64 = 1 << 20;
        let overlap = sig.len() as u64 - 1;
        let mut hits = Vec::new();
        let mut at = start;
        let end = start + len;
        while at < end && hits.len() < max_hits {
            let n = (end - at).min(CHUNK + overlap);
            if let Ok(buf) = self.read(at, n as usize) {
                for o in find_signature(&buf, sig) {
                    let a = at + o as u64;
                    if !hits.contains(&a) {
                        hits.push(a);
                    }
                }
            }
            at += CHUNK;
        }
        hits
    }

    /// Find `sig` in the named module (case-insensitive name), else in all committed executable regions.
    pub fn find(&self, sig: &Signature, module: Option<&str>, max_hits: usize) -> Vec<u64> {
        if let Some(m) = module {
            if let Some(md) = self.modules().into_iter().find(|x| x.name.eq_ignore_ascii_case(m)) {
                return self.scan_range(md.base, md.size, sig, max_hits);
            }
        }
        let mut hits = Vec::new();
        for r in self.regions(true) {
            hits.extend(self.scan_range(r.base, r.size, sig, max_hits - hits.len()));
            if hits.len() >= max_hits {
                break;
            }
        }
        hits
    }
}

// ------------------------------------------------------------------ camera map and pin

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapSite {
    pub name: String,
    /// Address at the preferred base (hex string), or absent when located by signature.
    #[serde(default)]
    pub va: Option<String>,
    /// Byte signature locating the site (wildcards allowed); `signature_offset` is added to the hit.
    #[serde(default)]
    pub signature: Option<String>,
    #[serde(default)]
    pub signature_offset: i64,
    pub original: String,
    pub patch: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapFrame {
    #[serde(default)]
    pub va: Option<String>,
    /// Frame located relative to the first site instead (bytes after the site's address).
    #[serde(default)]
    pub site_relative: Option<i64>,
    #[serde(default = "default_frame")]
    pub size: usize,
    /// Floats left out of the comparison; default the position's w (the title keeps sector words
    /// there), as in the Python tool.
    #[serde(default = "default_skip")]
    pub compare_skip: Vec<usize>,
    /// Float indices of the position and of the forward and up rows in the frame (a 4x4 of rows
    /// right, forward, up, position; for camera-hold.csv).
    #[serde(default = "default_position")]
    pub position_floats: [usize; 3],
    #[serde(default = "default_forward")]
    pub forward_floats: [usize; 3],
    #[serde(default = "default_up")]
    pub up_floats: [usize; 3],
}

fn default_frame() -> usize {
    64
}
fn default_skip() -> Vec<usize> {
    vec![15]
}
fn default_position() -> [usize; 3] {
    [12, 13, 14]
}
fn default_forward() -> [usize; 3] {
    [4, 5, 6]
}
fn default_up() -> [usize; 3] {
    [8, 9, 10]
}

/// camera-hold.csv's header (the Python tool writes the same columns).
pub const HOLD_HEADER: &str = "t,elapsed,x,y,z,fx,fy,fz,fov,clock_flag,clock_hms,max_abs_dev,identical,ux,uy,uz";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraMap {
    pub schema: String,
    #[serde(default)]
    pub game_build: String,
    #[serde(default)]
    pub preferred_base: Option<String>,
    /// Module to search for signatures (the title image); empty: executable regions.
    #[serde(default)]
    pub module: Option<String>,
    pub frame: MapFrame,
    /// The rendered field of view (f32), outside the frame; camera-hold.csv leaves it blank without.
    #[serde(default)]
    pub fov_va: Option<String>,
    pub sites: Vec<MapSite>,
    /// The title's time-of-day pause flag (one byte, set to `paused_value` to pause the clock)
    /// and its hours/minutes/seconds (three i32), at the image's preferred base like `va` sites.
    #[serde(default)]
    pub clock: Option<MapClock>,
    #[serde(default)]
    pub weather: Option<MapWeather>,
    #[serde(default)]
    pub poses: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapClock {
    #[serde(default)]
    pub paused_flag_va: Option<String>,
    /// Hours, minutes, seconds: three little-endian i32, read for the report and written to set the time.
    #[serde(default)]
    pub hms_va: Option<String>,
    #[serde(default = "default_paused")]
    pub paused_value: u8,
    /// Further globals the title's own clock setter writes together with h/m/s (filled from static
    /// analysis per game build): each is written from the requested time with its `encoding`.
    #[serde(default)]
    pub set_fields: Vec<MapField>,
}

/// One field written when the time is set. `encoding`: `i32_hours`, `i32_minutes`, `i32_seconds`,
/// `i32_seconds_of_day`, `u32_ms_of_day`, `f32_hours` (h + m/60 + s/3600), or `bytes` (write `value`, hex).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapField {
    pub name: String,
    pub va: String,
    pub encoding: String,
    #[serde(default)]
    pub value: Option<String>,
    /// A pulse the title clears itself (e.g. its one-frame "clock was set" byte): written, saved and
    /// restored like the others, but not read back.
    #[serde(default)]
    pub optional: bool,
}

impl MapField {
    pub fn encode(&self, h: i32, m: i32, s: i32) -> crate::Result<Vec<u8>> {
        let sod = h * 3600 + m * 60 + s;
        Ok(match self.encoding.as_str() {
            "i32_hours" => h.to_le_bytes().to_vec(),
            "i32_minutes" => m.to_le_bytes().to_vec(),
            "i32_seconds" => s.to_le_bytes().to_vec(),
            "i32_seconds_of_day" => sod.to_le_bytes().to_vec(),
            "u32_ms_of_day" => ((sod as u32) * 1000).to_le_bytes().to_vec(),
            "f32_hours" => (h as f32 + m as f32 / 60.0 + s as f32 / 3600.0).to_le_bytes().to_vec(),
            "bytes" => parse_hex_bytes(self.value.as_deref().unwrap_or(""))?,
            e => return Err(format!("clock field {}: unknown encoding {e:?}", self.name).into()),
        })
    }
}

/// The weather globals and the bytes each named weather puts in them (per game build, from static
/// analysis). Setting writes every field of the named entry; the observed weather is the entry
/// whose bytes all match, else None.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapWeather {
    /// field name -> address (preferred base)
    pub fields: std::collections::BTreeMap<String, String>,
    /// weather name -> field name -> hex bytes
    pub values: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
}

/// The readback after setting the time or weather waits this long (several frames), so a value
/// the title rewrites on its next frame shows up as a mismatch.
pub const READBACK_SETTLE_MS: u64 = 1000;

/// "HH:MM" or "HH:MM:SS" -> (h, m, s), checked.
pub fn parse_time_of_day(t: &str) -> crate::Result<(i32, i32, i32)> {
    let p: Vec<&str> = t.trim().split(':').collect();
    let n = |i: usize| p.get(i).map(|x| x.parse::<i32>()).unwrap_or(Ok(0));
    let bad = || crate::Error(format!("time of day {t:?} must be HH:MM or HH:MM:SS"));
    if !(2..=3).contains(&p.len()) {
        return Err(bad());
    }
    let (h, m, s) = (n(0).map_err(|_| bad())?, n(1).map_err(|_| bad())?, n(2).map_err(|_| bad())?);
    if !(0..24).contains(&h) || !(0..60).contains(&m) || !(0..60).contains(&s) {
        return Err(bad());
    }
    Ok((h, m, s))
}

fn default_paused() -> u8 {
    1
}

pub fn parse_hex_u64(s: &str) -> crate::Result<u64> {
    u64::from_str_radix(s.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).map_err(|_| crate::Error(format!("bad hex address {s:?}")))
}

pub fn parse_hex_bytes(s: &str) -> crate::Result<Vec<u8>> {
    hex::decode(s.replace(' ', "")).map_err(|_| crate::Error(format!("bad hex bytes {s:?}")))
}

impl CameraMap {
    pub fn load(path: &Path) -> crate::Result<CameraMap> {
        let m: CameraMap = serde_json::from_slice(&std::fs::read(path)?).map_err(|e| crate::Error(format!("camera map: {e}")))?;
        m.validate()?;
        Ok(m)
    }

    pub fn validate(&self) -> crate::Result<()> {
        let mut p = Vec::new();
        if self.schema != MAP_SCHEMA {
            p.push(format!("schema must be {MAP_SCHEMA}"));
        }
        if self.sites.is_empty() {
            p.push("no sites".into());
        }
        for s in &self.sites {
            match (parse_hex_bytes(&s.original), parse_hex_bytes(&s.patch)) {
                (Ok(a), Ok(b)) if a.len() == b.len() && !a.is_empty() => {}
                _ => p.push(format!("site {}: patch and original must be hex of the same length", s.name)),
            }
            if s.va.is_none() && s.signature.is_none() {
                p.push(format!("site {}: needs va or signature", s.name));
            }
        }
        if self.frame.va.is_none() && self.frame.site_relative.is_none() {
            p.push("frame needs va or site_relative".into());
        }
        if let Some(c) = &self.clock {
            for v in [&c.paused_flag_va, &c.hms_va].into_iter().flatten() {
                if parse_hex_u64(v).is_err() {
                    p.push(format!("clock: bad address {v:?}"));
                }
            }
            for f in &c.set_fields {
                if parse_hex_u64(&f.va).is_err() {
                    p.push(format!("clock field {}: bad address", f.name));
                }
                if let Err(e) = f.encode(0, 0, 0) {
                    p.push(e.0);
                }
            }
        }
        if let Some(w) = &self.weather {
            for (n, v) in &w.fields {
                if parse_hex_u64(v).is_err() {
                    p.push(format!("weather field {n}: bad address"));
                }
            }
            for (name, vals) in &w.values {
                for (f, hexv) in vals {
                    if !w.fields.contains_key(f) || parse_hex_bytes(hexv).map(|b| b.is_empty()).unwrap_or(true) {
                        p.push(format!("weather {name}: field {f} unknown or bad bytes"));
                    }
                }
            }
        }
        if p.is_empty() {
            Ok(())
        } else {
            Err(p.join("; ").into())
        }
    }
}

/// A resolved site in the running process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Site {
    pub name: String,
    pub addr: u64,
    pub original: Vec<u8>,
    pub patch: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SiteState {
    Original,
    Patched,
    Unknown,
}

pub struct CameraPin {
    pub mem: ProcessMemory,
    pub sites: Vec<Site>,
    pub frame_addr: u64,
    pub frame_size: usize,
    pub compare_skip: Vec<usize>,
    pub reference: Option<Vec<u8>>,
    pub position_floats: [usize; 3],
    pub forward_floats: [usize; 3],
    pub up_floats: [usize; 3],
    pub fov_addr: Option<u64>,
    /// The clock pause flag and hours/minutes/seconds, when the map has them.
    pub clock_flag_addr: Option<u64>,
    pub clock_hms_addr: Option<u64>,
    pub clock_paused_value: u8,
    /// The flag's byte before [`CameraPin::pause_clock`]; `Some` while the clock is held.
    pub clock_before: Option<u8>,
    /// Extra clock fields (resolved address, field), and the weather fields (name, address).
    pub clock_fields: Vec<(u64, MapField)>,
    pub weather_fields: Vec<(String, u64)>,
    pub weather_values: std::collections::BTreeMap<String, std::collections::BTreeMap<String, Vec<u8>>>,
    /// Bytes overwritten by `set_time_of_day` / `set_weather` (address, original), restored first.
    saved: Vec<(u64, Vec<u8>)>,
    /// Sites are patched: [`Drop`] restores them (and the clock) if `restore` was never reached.
    pinned: bool,
}

/// Why the clock could not be paused (the report's `CLOCK_NOT_PINNED` reason).
pub fn clock_unavailable_reason(map: Option<&CameraMap>, profile_has_clock_pin: bool, camera_pinned: bool) -> Option<String> {
    if !profile_has_clock_pin {
        return Some("the layer profile has no clock pin".into());
    }
    let Some(m) = map else { return Some("no camera map is configured ([camera] map), and the clock flag is in it".into()) };
    if m.clock.as_ref().and_then(|c| c.paused_flag_va.as_ref()).is_none() {
        return Some(format!("the camera map for {} has no clock section (clock.paused_flag_va)", if m.game_build.is_empty() { "this build" } else { &m.game_build }));
    }
    if !camera_pinned {
        return Some("the camera was not pinned, so the clock was not either".into());
    }
    None
}

/// How the title image's base was found in the started process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageLocation {
    pub base: u64,
    /// "module <name>" (Toolhelp) or "pe-header" (a committed region starting with a PE header)
    pub how: String,
    /// Candidates whose bytes were compared
    pub candidates: usize,
}

/// The map's address sites as (offset from the image base, original bytes): what a candidate base
/// must hold to be the title image. Signature sites are not used here.
pub fn site_probes(map: &CameraMap) -> crate::Result<Vec<(u64, Vec<u8>)>> {
    let pref = map.preferred_base.as_deref().map(parse_hex_u64).transpose()?
        .ok_or_else(|| crate::Error("the camera map has no preferred_base: the title image cannot be located by address".into()))?;
    let mut out = vec![];
    for s in &map.sites {
        if let Some(va) = &s.va {
            out.push((parse_hex_u64(va)?.wrapping_sub(pref), parse_hex_bytes(&s.original)?));
        }
    }
    if out.is_empty() {
        return Err("the camera map has no address sites to locate the title image with".into());
    }
    Ok(out)
}

/// Pick the title image among candidate bases (in order) by the map's own original bytes: every
/// address site must hold its original bytes at `base + offset`. Layer-independent: no log line,
/// module name or layer switch is needed. Several distinct matches are refused (ambiguous).
pub fn pick_image_base(candidates: &[(u64, String)], probes: &[(u64, Vec<u8>)], read: &dyn Fn(u64, usize) -> Option<Vec<u8>>)
    -> crate::Result<ImageLocation> {
    let mut seen = std::collections::BTreeSet::new();
    let mut hits: Vec<(u64, String)> = vec![];
    for (base, how) in candidates {
        if !seen.insert(*base) {
            continue;
        }
        if probes.iter().all(|(off, orig)| read(base.wrapping_add(*off), orig.len()).as_deref() == Some(orig.as_slice())) {
            hits.push((*base, how.clone()));
        }
    }
    match hits.as_slice() {
        [(base, how)] => Ok(ImageLocation { base: *base, how: how.clone(), candidates: seen.len() }),
        [] => Err(format!("no mapped image holds the camera map's original bytes ({} candidates): wrong game build, the layer changed                            those bytes, or the title is not mapped yet", seen.len()).into()),
        many => Err(format!("{} mapped images hold the camera map's original bytes: ambiguous; not patching", many.len()).into()),
    }
}

/// True when `hdr` (the first bytes of a region) starts a 64-bit PE image.
pub fn is_pe64_header(hdr: &[u8]) -> bool {
    if hdr.len() < 0x40 || &hdr[0..2] != b"MZ" {
        return false;
    }
    let lfanew = u32::from_le_bytes([hdr[0x3c], hdr[0x3d], hdr[0x3e], hdr[0x3f]]) as usize;
    lfanew + 26 <= hdr.len() && &hdr[lfanew..lfanew + 4] == b"PE\0\0" && hdr[lfanew + 24..lfanew + 26] == [0x0b, 0x02]
}

/// Find the title image in the process we started, whatever the layer: its loaded modules first
/// (names with "-image-" before the rest: every VIctory-family layer and Leonida map the title as
/// `<prefix>-image-<hash>.dll`), then every committed region that starts with a 64-bit PE header.
/// The base is the candidate holding the map's original bytes at every address site.
pub fn locate_title_image(map: &CameraMap, pid: u32) -> crate::Result<ImageLocation> {
    let probes = site_probes(map)?;
    let mem = ProcessMemory::open(pid)?;
    let mut mods = mem.modules();
    mods.sort_by_key(|m| !m.name.to_ascii_lowercase().contains("-image-"));
    let mut cands: Vec<(u64, String)> = mods.iter().map(|m| (m.base, format!("module {}", m.name))).collect();
    let read = |a: u64, n: usize| mem.read(a, n).ok();
    if let Ok(loc) = pick_image_base(&cands, &probes, &read) {
        return Ok(loc);
    }
    for r in mem.regions(false) {
        if r.base & 0xffff == 0 && read(r.base, 0x400).is_some_and(|h| is_pe64_header(&h)) {
            cands.push((r.base, "pe-header".into()));
        }
    }
    pick_image_base(&cands, &probes, &read)
}

impl CameraPin {
    /// Resolve the map against the started process. `base`: the title image's actual base (from the
    /// layer log) for address sites; signature sites must match exactly once.
    pub fn resolve(map: &CameraMap, pid: u32, base: Option<u64>) -> crate::Result<CameraPin> {
        map.validate()?;
        let mem = ProcessMemory::open(pid)?;
        let pref = map.preferred_base.as_deref().map(parse_hex_u64).transpose()?.unwrap_or(0);
        let rebase = |va: u64| -> crate::Result<u64> {
            let b = base.ok_or_else(|| crate::Error("the image base is unknown: address sites cannot be placed".into()))?;
            Ok(b.wrapping_add(va.wrapping_sub(pref)))
        };
        let mut sites = Vec::new();
        for s in &map.sites {
            let addr = if let Some(sig) = &s.signature {
                let hits = mem.find(&Signature::parse(sig)?, map.module.as_deref(), 4);
                match hits.as_slice() {
                    [one] => one.wrapping_add(s.signature_offset as u64),
                    [] => return Err(format!("site {}: signature not found: wrong game build or map; not patching", s.name).into()),
                    _ => return Err(format!("site {}: signature found {} times: ambiguous; not patching", s.name, hits.len()).into()),
                }
            } else {
                rebase(parse_hex_u64(s.va.as_deref().unwrap_or("0"))?)?
            };
            sites.push(Site { name: s.name.clone(), addr, original: parse_hex_bytes(&s.original)?, patch: parse_hex_bytes(&s.patch)? });
        }
        let frame_addr = match (&map.frame.va, map.frame.site_relative) {
            (Some(va), _) => rebase(parse_hex_u64(va)?)?,
            (None, Some(off)) => sites[0].addr.wrapping_add(off as u64),
            _ => unreachable!(),
        };
        let clock_addr = |v: &Option<String>| -> crate::Result<Option<u64>> {
            v.as_deref().map(|s| rebase(parse_hex_u64(s)?)).transpose()
        };
        let (clock_flag_addr, clock_hms_addr, clock_paused_value) = match &map.clock {
            Some(c) => (clock_addr(&c.paused_flag_va)?, clock_addr(&c.hms_va)?, c.paused_value),
            None => (None, None, 1),
        };
        let mut clock_fields = vec![];
        for f in map.clock.as_ref().map(|c| c.set_fields.clone()).unwrap_or_default() {
            clock_fields.push((rebase(parse_hex_u64(&f.va)?)?, f));
        }
        let mut weather_fields = vec![];
        let mut weather_values = std::collections::BTreeMap::new();
        if let Some(w) = &map.weather {
            for (n, v) in &w.fields {
                weather_fields.push((n.clone(), rebase(parse_hex_u64(v)?)?));
            }
            for (name, vals) in &w.values {
                let mut m = std::collections::BTreeMap::new();
                for (f, hexv) in vals {
                    m.insert(f.clone(), parse_hex_bytes(hexv)?);
                }
                weather_values.insert(name.clone(), m);
            }
        }
        let fov_addr = clock_addr(&map.fov_va)?;
        Ok(CameraPin { mem, sites, frame_addr, frame_size: map.frame.size, compare_skip: map.frame.compare_skip.clone(), reference: None,
            position_floats: map.frame.position_floats, forward_floats: map.frame.forward_floats, up_floats: map.frame.up_floats, fov_addr,
            clock_flag_addr, clock_hms_addr, clock_paused_value, clock_before: None, clock_fields, weather_fields, weather_values,
            saved: vec![], pinned: false })
    }

    /// Write bytes, remembering the original the first time an address is written (restored by
    /// [`CameraPin::restore_clock`]). Caller holds the suspension.
    fn write_saved(mem: &ProcessMemory, saved: &mut Vec<(u64, Vec<u8>)>, addr: u64, data: &[u8]) -> crate::Result<()> {
        if !saved.iter().any(|(a, _)| *a == addr) {
            let orig = mem.read(addr, data.len())?;
            saved.push((addr, orig));
        }
        mem.write(addr, data, false)
    }

    /// One camera-hold.csv row after `t,elapsed,` (columns of [`HOLD_HEADER`]) from a frame read
    /// and its reference: position, forward row, FOV (own address, blank when unmapped), clock,
    /// the largest deviation outside `compare_skip`, identical, up row. Returns (row, deviation).
    pub fn hold_row(&self, raw: &[u8], reference: &[u8]) -> (String, f32) {
        let floats = |b: &[u8]| -> Vec<f32> { b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect() };
        let (fl, rf) = (floats(raw), floats(reference));
        let dev = fl.iter().zip(rf.iter()).enumerate().filter(|(i, _)| !self.compare_skip.contains(i))
            .map(|(_, (a, b))| (a - b).abs()).fold(0f32, f32::max);
        let g = |i: usize| fl.get(i).copied().unwrap_or(0.0);
        let three = |ix: [usize; 3], prec: usize| ix.iter().map(|&i| format!("{:.*}", prec, g(i))).collect::<Vec<_>>().join(",");
        let fov = self.fov_addr.and_then(|a| self.mem.read(a, 4).ok()).map(|b| format!("{:.4}", f32::from_le_bytes([b[0], b[1], b[2], b[3]])))
            .unwrap_or_default();
        let (cflag, chms) = self.clock();
        let row = format!("{},{},{fov},{},{},{dev},{},{}", three(self.position_floats, 4), three(self.forward_floats, 5),
            cflag.map(|v| v.to_string()).unwrap_or_default(), chms.unwrap_or_default(), u8::from(raw == reference), three(self.up_floats, 5));
        (row, dev)
    }

    /// Set the time of day: h/m/s and every `set_fields` entry, in one suspension, then read back.
    /// Returns the observed "h:m:s"; Err when unmapped, a write fails, or the readback differs.
    pub fn set_time_of_day(&mut self, h: i32, m: i32, s: i32) -> crate::Result<String> {
        let hms = self.clock_hms_addr.ok_or_else(|| crate::Error("the camera map has no clock.hms_va to write the time to".into()))?;
        // The title's own setter order: the extra fields as listed (millisecond, ms into the minute,
        // pulses), then second, minute, hour. All inside one suspension.
        let mut writes: Vec<(u64, Vec<u8>, bool)> = vec![];
        for (a, f) in &self.clock_fields {
            writes.push((*a, f.encode(h, m, s)?, !f.optional));
        }
        writes.push((hms + 8, s.to_le_bytes().to_vec(), true));
        writes.push((hms + 4, m.to_le_bytes().to_vec(), true));
        writes.push((hms, h.to_le_bytes().to_vec(), true));
        {
            let _s = self.mem.suspend()?;
            for (a, d, _) in &writes {
                Self::write_saved(&self.mem, &mut self.saved, *a, d).map_err(|e| crate::Error(format!("write failed: {e}")))?;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(READBACK_SETTLE_MS));
        for (a, d, _) in writes.iter().filter(|w| w.2) {
            if self.mem.read(*a, d.len())? != *d {
                return Err(format!("readback mismatch at {a:#x}: the title changed the value right after the write").into());
            }
        }
        Ok(self.clock().1.unwrap_or_default())
    }

    /// Set the time of day again during the path (a shot's own `time_of_day`, path 0.6.0): the same
    /// writes as [`CameraPin::set_time_of_day`], without `&mut self`, so the runner can call it
    /// while its pin check holds the pin. Every address must already have its original saved by a
    /// first [`CameraPin::set_time_of_day`] (the run's own time, set at the pin): the restore then
    /// puts back the title's own time, never a shot's.
    pub fn retime(&self, h: i32, m: i32, s: i32) -> crate::Result<String> {
        let hms = self.clock_hms_addr.ok_or_else(|| crate::Error("the camera map has no clock.hms_va to write the time to".into()))?;
        let mut writes: Vec<(u64, Vec<u8>, bool)> = vec![];
        for (a, f) in &self.clock_fields {
            writes.push((*a, f.encode(h, m, s)?, !f.optional));
        }
        writes.push((hms + 8, s.to_le_bytes().to_vec(), true));
        writes.push((hms + 4, m.to_le_bytes().to_vec(), true));
        writes.push((hms, h.to_le_bytes().to_vec(), true));
        if let Some((a, _, _)) = writes.iter().find(|w| !self.saved.iter().any(|(sa, _)| *sa == w.0)) {
            return Err(crate::Error(format!("the run's time of day was not set first ({a:#x} has no saved original)")));
        }
        {
            let _s = self.mem.suspend()?;
            for (a, d, _) in &writes {
                self.mem.write(*a, d, false).map_err(|e| crate::Error(format!("write failed: {e}")))?;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(READBACK_SETTLE_MS));
        for (a, d, _) in writes.iter().filter(|w| w.2) {
            if self.mem.read(*a, d.len())? != *d {
                return Err(format!("readback mismatch at {a:#x}: the title changed the value right after the write").into());
            }
        }
        Ok(self.clock().1.unwrap_or_default())
    }

    /// Set a named weather from the map's values (one suspension), then read it back.
    pub fn set_weather(&mut self, name: &str) -> crate::Result<String> {
        let vals = self.weather_values.get(name).cloned()
            .ok_or_else(|| crate::Error(format!("the camera map has no bytes for weather {name:?}")))?;
        let writes: Vec<(u64, Vec<u8>)> = vals.iter().filter_map(|(f, b)| self.weather_fields.iter().find(|w| w.0 == *f).map(|w| (w.1, b.clone()))).collect();
        {
            let _s = self.mem.suspend()?;
            for (a, d) in &writes {
                Self::write_saved(&self.mem, &mut self.saved, *a, d).map_err(|e| crate::Error(format!("write failed: {e}")))?;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(READBACK_SETTLE_MS));
        match self.weather() {
            Some(w) if w == name => Ok(w),
            other => Err(format!("readback mismatch: weather reads as {}", other.unwrap_or_else(|| "unknown".into())).into()),
        }
    }

    /// The weather whose mapped bytes all match now (None: unmapped or no entry matches).
    pub fn weather(&self) -> Option<String> {
        if self.weather_fields.is_empty() {
            return None;
        }
        self.weather_values.iter().find(|(_, vals)| vals.iter().all(|(f, b)| {
            self.weather_fields.iter().find(|w| w.0 == *f).and_then(|w| self.mem.read(w.1, b.len()).ok()).map(|cur| cur == *b).unwrap_or(false)
        })).map(|(n, _)| n.clone())
    }

    /// The clock pause flag and "h:m:s" as the title holds them now (None where the map has no address).
    pub fn clock(&self) -> (Option<u8>, Option<String>) {
        let flag = self.clock_flag_addr.and_then(|a| self.mem.read(a, 1).ok()).map(|b| b[0]);
        let hms = self.clock_hms_addr.and_then(|a| self.mem.read(a, 12).ok()).map(|b| {
            let g = |i: usize| i32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]);
            format!("{}:{}:{}", g(0), g(1), g(2))
        });
        (flag, hms)
    }

    /// Pause the game clock: remember the flag's byte, write the paused value (suspended for the
    /// write). Restored by [`CameraPin::restore_clock`], [`CameraPin::restore`] or on drop.
    pub fn pause_clock(&mut self) -> crate::Result<u8> {
        let a = self.clock_flag_addr.ok_or_else(|| crate::Error("the camera map has no clock flag".into()))?;
        let before = self.mem.read(a, 1)?[0];
        {
            let _s = self.mem.suspend()?;
            self.mem.write(a, &[self.clock_paused_value], false)?;
        }
        if self.clock_before.is_none() {
            self.clock_before = Some(before);
        }
        Ok(before)
    }

    /// Put back the original h/m/s, extra clock fields and weather, then the pause flag's byte
    /// (no-op when nothing was written).
    pub fn restore_clock(&mut self) -> crate::Result<()> {
        if self.saved.is_empty() && self.clock_before.is_none() {
            return Ok(());
        }
        {
            let _s = self.mem.suspend()?;
            for (a, orig) in self.saved.iter().rev() {
                self.mem.write(*a, orig, false)?;
            }
            if let (Some(a), Some(b)) = (self.clock_flag_addr, self.clock_before) {
                self.mem.write(a, &[b], false)?;
            }
        }
        self.saved.clear();
        self.clock_before = None;
        Ok(())
    }

    pub fn site_states(&self) -> Vec<(String, SiteState)> {
        self.sites
            .iter()
            .map(|s| {
                let st = match self.mem.read(s.addr, s.original.len()) {
                    Ok(cur) if cur == s.original => SiteState::Original,
                    Ok(cur) if cur == s.patch => SiteState::Patched,
                    _ => SiteState::Unknown,
                };
                (s.name.clone(), st)
            })
            .collect()
    }

    /// Patch the sites (after verifying every one holds its original or patch bytes exactly) and
    /// optionally set the frame to `pose` bytes; suspended only for the writes.
    pub fn pin(&mut self, pose: Option<&[u8]>) -> crate::Result<Vec<(String, SiteState)>> {
        let bad: Vec<String> = self.site_states().into_iter().filter(|s| s.1 == SiteState::Unknown).map(|s| s.0).collect();
        if !bad.is_empty() {
            return Err(format!("unexpected bytes at camera sites {bad:?}: wrong game build or map; not patching").into());
        }
        if let Some(p) = pose {
            if p.len() != self.frame_size {
                return Err(format!("pose: {} bytes, the frame has {}", p.len(), self.frame_size).into());
            }
        }
        {
            let _s = self.mem.suspend()?;
            for s in &self.sites {
                if self.mem.read(s.addr, s.original.len())? == s.original {
                    self.mem.write(s.addr, &s.patch, true)?;
                }
            }
            self.pinned = true;
            if let Some(p) = pose {
                self.mem.write(self.frame_addr, p, false)?;
            }
            self.reference = Some(self.mem.read(self.frame_addr, self.frame_size)?);
        }
        Ok(self.site_states())
    }

    /// Why the pin does not hold now, or `None` when every site holds its patch bytes (the title
    /// no longer writes the camera). Read from the process each call: a site put back, a changed
    /// byte or an unreadable address all count as lost.
    pub fn lost(&self) -> Option<String> {
        if !self.pinned {
            return Some("the camera was never pinned".into());
        }
        if self.sites.is_empty() {
            return Some("the camera map has no sites to patch".into());
        }
        let off: Vec<String> = self.site_states().into_iter().filter(|s| s.1 != SiteState::Patched).map(|s| format!("{}: {:?}", s.0, s.1)).collect();
        (!off.is_empty()).then(|| format!("camera sites no longer patched ({})", off.join(", ")))
    }

    /// Verify a fresh pin by reading it back (the game running, `settle` after [`CameraPin::pin`]):
    /// every site holds its patch bytes, the frame still holds the pinned reference, and that
    /// reference is the pose written (floats outside `compare_skip`). Err names what failed.
    pub fn verify(&self, pose: Option<&[u8]>, settle: std::time::Duration) -> crate::Result<f32> {
        std::thread::sleep(settle);
        if let Some(why) = self.lost() {
            return Err(why.into());
        }
        let reference = self.reference.clone().ok_or_else(|| crate::Error("no frame was read back after pinning".into()))?;
        let floats = |b: &[u8]| -> Vec<f32> { b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect() };
        let differs = |a: &[f32], b: &[f32]| a.iter().zip(b).enumerate().filter(|(i, _)| !self.compare_skip.contains(i))
            .map(|(_, (x, y))| (x - y).abs()).fold(0f32, f32::max);
        if let Some(p) = pose {
            let d = differs(&floats(p), &floats(&reference));
            if d > 1e-4 {
                return Err(format!("the frame read back after pinning is not the pose written (off by {d})").into());
            }
        }
        let (_, dev) = self.read_back()?;
        if dev > 1e-4 {
            return Err(format!("the camera still moves after pinning (off by {dev} within {} ms)", settle.as_millis()).into());
        }
        Ok(dev)
    }

    /// Current frame bytes and the largest float deviation from the pinned reference (skip indices excluded).
    pub fn read_back(&self) -> crate::Result<(Vec<u8>, f32)> {
        let raw = self.mem.read(self.frame_addr, self.frame_size)?;
        let dev = match &self.reference {
            Some(r) => raw
                .chunks_exact(4)
                .zip(r.chunks_exact(4))
                .enumerate()
                .filter(|(i, _)| !self.compare_skip.contains(i))
                .map(|(_, (a, b))| (f32::from_le_bytes(a.try_into().unwrap()) - f32::from_le_bytes(b.try_into().unwrap())).abs())
                .fold(0.0f32, f32::max),
            None => 0.0,
        };
        Ok((raw, dev))
    }

    /// Put the clock flag and the original bytes back where the patch is (suspended for the writes).
    pub fn restore(&mut self) -> crate::Result<Vec<(String, SiteState)>> {
        let clock = self.restore_clock();
        self.pinned = false;
        {
            let _s = self.mem.suspend()?;
            for s in &self.sites {
                if self.mem.read(s.addr, s.patch.len())? == s.patch {
                    self.mem.write(s.addr, &s.original, true)?;
                }
            }
        }
        self.reference = None;
        clock?;
        Ok(self.site_states())
    }
}

/// What [`CameraPin::restore`] would write back, as plain data another thread can apply with its
/// own process handle: the tool's fatal-error handler uses it when the run thread can no longer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UndoPlan {
    pub pid: u32,
    /// (address, original bytes, only when the current bytes equal these, code page)
    pub writes: Vec<(u64, Vec<u8>, Option<Vec<u8>>, bool)>,
}

impl UndoPlan {
    pub fn is_empty(&self) -> bool {
        self.writes.is_empty()
    }

    /// Put the bytes back (process suspended for the writes). Returns the number written.
    pub fn apply(&self) -> crate::Result<usize> {
        if self.writes.is_empty() {
            return Ok(0);
        }
        let mem = ProcessMemory::open(self.pid)?;
        let _s = mem.suspend()?;
        let mut n = 0;
        for (addr, orig, only_if, code) in &self.writes {
            if let Some(expect) = only_if {
                if mem.read(*addr, expect.len()).ok().as_ref() != Some(expect) {
                    continue;
                }
            }
            mem.write(*addr, orig, *code)?;
            n += 1;
        }
        Ok(n)
    }
}

impl CameraPin {
    /// The restore as data (see [`UndoPlan`]); empty when nothing is pinned or held.
    pub fn undo_plan(&self) -> UndoPlan {
        let mut writes: Vec<(u64, Vec<u8>, Option<Vec<u8>>, bool)> = self.saved.iter().rev().map(|(a, o)| (*a, o.clone(), None, false)).collect();
        if let (Some(a), Some(b)) = (self.clock_flag_addr, self.clock_before) {
            writes.push((a, vec![b], None, false));
        }
        if self.pinned {
            for s in &self.sites {
                writes.push((s.addr, s.original.clone(), Some(s.patch.clone()), true));
            }
        }
        UndoPlan { pid: self.mem.pid, writes }
    }
}

// ------------------------------------------------------------------ the path player

/// camera-hold.csv's header when the path player owns the frame: [`HOLD_HEADER`] plus the
/// segment, its kind, the planned position, the deviation of the readback from the plan at the
/// moment of the read (`plan_dev`, floats the plan sets) and the player's write count so far.
/// `max_abs_dev` / `identical` compare with the bytes the player wrote last (a hold: its pose).
pub const PATH_HOLD_HEADER: &str = "t,elapsed,x,y,z,fx,fy,fz,fov,clock_flag,clock_hms,max_abs_dev,identical,ux,uy,uz,segment,kind,px,py,pz,plan_dev,writes";

#[derive(Debug, Clone, Copy)]
pub struct PlayerOptions {
    /// Frame writes per second during a move (no suspension: see docs/DESIGN.md, "Path player").
    pub write_hz: f64,
    /// Readback samples per second in holds and in moves.
    pub sample_hz_hold: f64,
    pub sample_hz_move: f64,
}

impl Default for PlayerOptions {
    fn default() -> Self {
        PlayerOptions { write_hz: 500.0, sample_hz_hold: 4.0, sample_hz_move: 10.0 }
    }
}

/// Play `plan` into the pinned frame from `t0` (seconds on `clock`) until `stop`, writing
/// camera-hold.csv rows ([`PATH_HOLD_HEADER`]) to `csv`. A hold writes its pose's 64 bytes once
/// at the segment's start (a pose without bytes: nothing, the frame keeps what it holds); a move
/// writes its planned frame's first 60 bytes every 1/`write_hz` s, never the sector words. The
/// caller pins the camera first and joins this before restoring the sites. Returns a summary.
pub fn play_path(rp: &CameraPin, plan: &bench_core::campath::CameraPlan, t0: f64, clock: &dyn Fn() -> f64, stop: &std::sync::atomic::AtomicBool,
                 csv: &mut dyn std::io::Write, opts: PlayerOptions) -> serde_json::Value {
    use bench_core::campath::{deviation, SegPlan, TICK_BYTES};
    use std::sync::atomic::Ordering;
    let _ = writeln!(csv, "{PATH_HOLD_HEADER}");
    let write_dt = 1.0 / opts.write_hz.max(1.0);
    let (mut samples, mut changed, mut max_dev, mut max_plan_dev, mut writes, mut write_errors) = (0u64, 0u64, 0f32, 0f64, 0u64, 0u64);
    let (mut max_gap, mut move_ticks) = (0f64, 0u64);
    let mut cur: Option<usize> = None;
    // the bytes the frame should hold: what we wrote last, or the frame at a pose-less hold's start
    let mut reference: Option<Vec<u8>> = None;
    let mut last_move_write: Option<f64> = None;
    let mut next_write = 0f64;
    let mut next_sample = 0f64;
    let mut per_seg: Vec<serde_json::Value> = vec![];
    let mut seg_stats = (0u64, 0u64, 0f64); // samples, changed, max plan dev in the current segment
    let flush_seg = |i: Option<usize>, st: (u64, u64, f64), per: &mut Vec<serde_json::Value>| {
        if let Some(i) = i {
            let s = &plan.segs[i];
            per.push(serde_json::json!({"segment": s.id, "mode": match &s.plan { SegPlan::Hold(Some(_)) => "hold", SegPlan::Hold(None) => "hold-unmapped",
                SegPlan::Move(_) => "path", SegPlan::Unavailable(_) => "unavailable" }, "samples": st.0, "changed": st.1,
                "max_plan_dev": if st.2.is_finite() { serde_json::json!(st.2) } else { serde_json::Value::Null }}));
        }
    };
    let start = clock();
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let now = clock();
        let t = now - t0;
        let at = plan.at(t);
        let idx = at.as_ref().map(|a| a.0);
        if idx != cur && idx.is_some() {
            flush_seg(cur, seg_stats, &mut per_seg);
            seg_stats = (0, 0, 0.0);
            cur = idx;
            last_move_write = None;
            let (i, planned) = at.unwrap();
            match (planned, &plan.segs[i].plan) {
                (Some(f), _) => {
                    // the segment's first frame: all 64 bytes (a hold's pose, a move's first keyframe
                    // with its sector words), in one write
                    if rp.mem.write(rp.frame_addr, &f, false).is_ok() {
                        writes += 1;
                    } else {
                        write_errors += 1;
                    }
                    reference = Some(f.to_vec());
                }
                (None, _) => reference = rp.mem.read(rp.frame_addr, rp.frame_size).ok(),
            }
            next_sample = now;
            next_write = now + write_dt;
        }
        let moving = cur.map(|i| matches!(plan.segs[i].plan, SegPlan::Move(_))).unwrap_or(false);
        if moving && now >= next_write {
            if let Some((_, Some(f))) = &at {
                if rp.mem.write(rp.frame_addr, &f[..TICK_BYTES], false).is_ok() {
                    writes += 1;
                    move_ticks += 1;
                    if let Some(l) = last_move_write {
                        max_gap = max_gap.max(now - l);
                    }
                    last_move_write = Some(now);
                    if let Some(r) = reference.as_mut() {
                        r[..TICK_BYTES].copy_from_slice(&f[..TICK_BYTES]);
                    }
                } else {
                    write_errors += 1;
                }
            }
            next_write += write_dt;
            if next_write < now {
                next_write = now + write_dt; // late (scheduling): no burst of catch-up writes
            }
        }
        if now >= next_sample {
            let Ok(raw) = rp.mem.read(rp.frame_addr, rp.frame_size) else { break };
            let tr = clock();
            let r = reference.get_or_insert_with(|| raw.clone()).clone();
            let (row, dev) = rp.hold_row(&raw, &r);
            let planned = cur.and_then(|i| match &plan.segs[i].plan {
                SegPlan::Hold(f) => *f,
                SegPlan::Move(m) => Some(m.at(tr - t0 - plan.segs[i].start)),
                SegPlan::Unavailable(_) => None,
            });
            let plan_dev = planned.map(|p| deviation(&raw, &p));
            if raw != r {
                changed += 1;
                seg_stats.1 += 1;
            }
            seg_stats.0 += 1;
            if let Some(d) = plan_dev {
                max_plan_dev = max_plan_dev.max(d);
                seg_stats.2 = seg_stats.2.max(d);
            }
            max_dev = max_dev.max(dev);
            let (seg, kind) = cur.map(|i| (plan.segs[i].id.as_str(), match &plan.segs[i].plan {
                SegPlan::Hold(_) => "hold", SegPlan::Move(_) => "move", SegPlan::Unavailable(_) => "unavailable" })).unwrap_or(("", ""));
            let pp = planned.map(|p| {
                let g = |i: usize| f32::from_le_bytes([p[i * 4], p[i * 4 + 1], p[i * 4 + 2], p[i * 4 + 3]]);
                format!("{:.4},{:.4},{:.4}", g(12), g(13), g(14))
            }).unwrap_or_else(|| ",,".into());
            let _ = writeln!(csv, "{tr:.3},{:.3},{row},{seg},{kind},{pp},{},{writes}", tr - start, plan_dev.map(|d| format!("{d:.6}")).unwrap_or_default());
            let _ = csv.flush();
            samples += 1;
            next_sample += 1.0 / if moving { opts.sample_hz_move } else { opts.sample_hz_hold };
            if next_sample < tr {
                next_sample = tr;
            }
        }
        // sleep to the next due tick (a write in a move, else the next sample or segment start),
        // in at most 50 ms steps so a stop is seen quickly
        let seg_end = cur.map(|i| plan.segs[i].end + t0).unwrap_or(f64::MAX);
        let next_start = plan.segs.iter().map(|s| s.start + t0).filter(|&s| s > now).fold(f64::MAX, f64::min);
        let mut due = next_sample.min(seg_end).min(next_start);
        if moving {
            due = due.min(next_write);
        }
        let wait = (due - clock()).clamp(0.0, 0.05);
        if wait > 0.0002 {
            std::thread::sleep(std::time::Duration::from_secs_f64(wait));
        }
    }
    flush_seg(cur, seg_stats, &mut per_seg);
    serde_json::json!({"samples": samples, "changed_samples": changed, "max_abs_dev": max_dev, "max_plan_dev": max_plan_dev,
                       "writes": writes, "write_errors": write_errors, "move_writes": move_ticks, "max_move_write_gap_ms": max_gap * 1e3,
                       "write_hz": opts.write_hz, "segments": per_seg})
}

impl Drop for CameraPin {
    /// Every exit path (errors, early returns, a panic unwinding the run thread) puts the clock and
    /// the sites back while the process still exists.
    fn drop(&mut self) {
        if self.pinned || self.clock_before.is_some() || !self.saved.is_empty() {
            let _ = self.restore();
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn hold_row_uses_forward_up_position_and_own_fov() {
        // a frame of rows right / forward / up / position; float 15 holds sector words (skipped)
        let mut f = [0f32; 16];
        f[..4].copy_from_slice(&[1.0, 0.0, 0.0, 0.0]);
        f[4..8].copy_from_slice(&[0.0, 1.0, 0.0, 0.0]);
        f[8..12].copy_from_slice(&[0.0, 0.0, 1.0, 0.0]);
        f[12..16].copy_from_slice(&[10.5, -20.25, 30.0, 7.0]);
        let raw: Vec<u8> = f.iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut moved = f;
        moved[15] = 99.0; // only the skipped float differs
        let moved: Vec<u8> = moved.iter().flat_map(|v| v.to_le_bytes()).collect();
        let fov: Box<f32> = Box::new(0.8125);
        let mem = ProcessMemory::open(std::process::id()).unwrap();
        let mut pin = CameraPin { mem, sites: vec![], frame_addr: 0, frame_size: 64, compare_skip: vec![15], reference: None,
            position_floats: [12, 13, 14], forward_floats: [4, 5, 6], up_floats: [8, 9, 10],
            fov_addr: Some(&*fov as *const f32 as u64), clock_flag_addr: None, clock_hms_addr: None, clock_paused_value: 1,
            clock_before: None, clock_fields: vec![], weather_fields: vec![], weather_values: Default::default(), saved: vec![], pinned: false };
        let (row, dev) = pin.hold_row(&moved, &raw);
        assert_eq!(dev, 0.0);
        let cols: Vec<&str> = HOLD_HEADER.split(',').skip(2).collect();
        let vals: Vec<&str> = row.split(',').collect();
        assert_eq!(cols.len(), vals.len());
        let get = |c: &str| vals[cols.iter().position(|x| *x == c).unwrap()];
        assert_eq!((get("x"), get("y"), get("z")), ("10.5000", "-20.2500", "30.0000"));
        assert_eq!((get("fx"), get("fy"), get("fz")), ("0.00000", "1.00000", "0.00000"));
        assert_eq!((get("ux"), get("uy"), get("uz")), ("0.00000", "0.00000", "1.00000"));
        assert_eq!(get("fov"), "0.8125");
        assert_eq!(get("identical"), "0");
        pin.fov_addr = None;
        assert_eq!(get_col(&pin.hold_row(&raw, &raw).0, "fov"), "");
        assert_eq!(get_col(&pin.hold_row(&raw, &raw).0, "identical"), "1");
    }

    fn get_col(row: &str, col: &str) -> String {
        let cols: Vec<&str> = HOLD_HEADER.split(',').skip(2).collect();
        row.split(',').nth(cols.iter().position(|x| *x == col).unwrap()).unwrap().to_string()
    }
    use super::*;

    fn probe_map() -> CameraMap {
        serde_json::from_value(serde_json::json!({
            "schema": MAP_SCHEMA, "game_build": "t", "preferred_base": "0x140000000",
            "frame": {"va": "0x140002000", "size": 64},
            "sites": [{"name": "main", "va": "0x140001010", "original": "e881d84504", "patch": "0f1f440000"},
                      {"name": "alt", "va": "0x140001100", "original": "e8dd", "patch": "9090"}]})).unwrap()
    }

    /// A fake address space: (base, bytes) images.
    fn fake_read(images: &[(u64, Vec<u8>)]) -> impl Fn(u64, usize) -> Option<Vec<u8>> + '_ {
        move |a, n| images.iter().find(|(b, v)| a >= *b && a + n as u64 <= b + v.len() as u64)
            .map(|(b, v)| v[(a - b) as usize..(a - b) as usize + n].to_vec())
    }

    fn image_with_sites() -> Vec<u8> {
        let mut v = vec![0u8; 0x2000];
        v[0x1010..0x1015].copy_from_slice(&[0xe8, 0x81, 0xd8, 0x45, 0x04]);
        v[0x1100..0x1102].copy_from_slice(&[0xe8, 0xdd]);
        v
    }

    #[test]
    fn title_image_found_by_its_original_bytes_whatever_the_module_name() {
        let probes = site_probes(&probe_map()).unwrap();
        assert_eq!(probes[0].0, 0x1010);
        // Darner-like: the title is `darner-image-<hash>.dll`; another module holds other bytes
        let images = vec![(0x7ff6_0000_0000u64, vec![0u8; 0x2000]), (0x2_4000_0000u64, image_with_sites())];
        let read = fake_read(&images);
        let cands = vec![(0x7ff6_0000_0000, "module darner.exe".to_string()), (0x2_4000_0000, "module darner-image-0123456789abcdef.dll".to_string())];
        let loc = pick_image_base(&cands, &probes, &read).unwrap();
        assert_eq!(loc.base, 0x2_4000_0000);
        assert!(loc.how.contains("darner-image"));
        assert_eq!(loc.candidates, 2);
        // a layer that changed a site's bytes: no match, refused
        let mut changed = image_with_sites();
        changed[0x1010] = 0x90;
        let images2 = vec![(0x2_4000_0000u64, changed)];
        let e = pick_image_base(&[(0x2_4000_0000, "pe-header".into())], &probes, &fake_read(&images2)).unwrap_err();
        assert!(e.to_string().contains("no mapped image"), "{e}");
        // two copies holding the bytes: ambiguous, refused; the same base listed twice is one candidate
        let images3 = vec![(0x1_0000_0000u64, image_with_sites()), (0x2_0000_0000u64, image_with_sites())];
        let r3 = fake_read(&images3);
        assert!(pick_image_base(&[(0x1_0000_0000, "a".into()), (0x2_0000_0000, "b".into())], &probes, &r3).unwrap_err().to_string().contains("ambiguous"));
        assert_eq!(pick_image_base(&[(0x1_0000_0000, "a".into()), (0x1_0000_0000, "pe-header".into())], &probes, &r3).unwrap().base, 0x1_0000_0000);
        // no address sites, or no preferred base: cannot locate
        let mut m = probe_map();
        m.preferred_base = None;
        assert!(site_probes(&m).is_err());
    }

    #[test]
    fn pe64_header_check() {
        let mut h = vec![0u8; 0x400];
        h[0..2].copy_from_slice(b"MZ");
        h[0x3c] = 0x80;
        h[0x84 - 4..0x84].copy_from_slice(b"PE\0\0");
        h[0x98..0x9a].copy_from_slice(&[0x0b, 0x02]);
        assert!(is_pe64_header(&h));
        h[0x99] = 0x01; // PE32
        assert!(!is_pe64_header(&h));
        assert!(!is_pe64_header(b"MZ"));
    }

    #[test]
    fn locate_title_image_in_this_process() {
        // this test binary's own image stands in for the title: 8 bytes of its header as the site
        let me = std::process::id();
        let mem = ProcessMemory::open(me).unwrap();
        let exe = mem.modules().into_iter().next().unwrap();
        let hdr = mem.read(exe.base, 0x400).unwrap();
        assert!(is_pe64_header(&hdr));
        let mut m = probe_map();
        m.sites.truncate(1);
        let lfanew = u32::from_le_bytes([hdr[0x3c], hdr[0x3d], hdr[0x3e], hdr[0x3f]]) as usize;
        m.sites[0].va = Some(format!("{:#x}", 0x140000000u64 + lfanew as u64));
        m.sites[0].original = hdr[lfanew..lfanew + 24].iter().map(|b| format!("{b:02x}")).collect();
        let loc = locate_title_image(&m, me).unwrap();
        assert_eq!(loc.base, exe.base);
    }

    #[test]
    fn signature_parse_and_find() {
        let s = Signature::parse("48 8B ?? 05").unwrap();
        assert_eq!(s.0, vec![Some(0x48), Some(0x8b), None, Some(0x05)]);
        assert!(Signature::parse("?? ??").is_err());
        assert!(Signature::parse("4G").is_err());
        let buf = [0x00, 0x48, 0x8b, 0x11, 0x05, 0x48, 0x8b, 0x22, 0x05, 0x48, 0x8b];
        assert_eq!(find_signature(&buf, &s), vec![1, 5]);
        // leading wildcard
        let w = Signature::parse("? 8B").unwrap();
        assert_eq!(find_signature(&buf, &w), vec![1, 5, 9]);
        assert_eq!(find_signature(&buf[..3], &s), Vec::<usize>::new());
        // a synthetic 3 MiB "image" with one site near a chunk edge
        let mut big = vec![0xccu8; 3 << 20];
        let site = [0x0f, 0x11, 0x41, 0x30, 0x0f, 0x11, 0x49, 0x40];
        big[(1 << 20) - 3..(1 << 20) + 5].copy_from_slice(&site);
        assert_eq!(find_signature(&big, &Signature::exact(&site)), vec![(1 << 20) - 3]);
    }

    #[test]
    fn map_validation() {
        let m: CameraMap = serde_json::from_value(serde_json::json!({
            "schema": MAP_SCHEMA, "frame": {"site_relative": 8},
            "sites": [{"name": "s", "signature": "0f 11", "original": "0f11", "patch": "9090"}]
        }))
        .unwrap();
        assert!(m.validate().is_ok());
        let mut bad = m.clone();
        bad.sites[0].patch = "90".into();
        assert!(bad.validate().is_err());
    }
}
