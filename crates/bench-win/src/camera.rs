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
    #[serde(default)]
    pub compare_skip: Vec<usize>,
}

fn default_frame() -> usize {
    64
}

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
    pub sites: Vec<MapSite>,
    /// The title's time-of-day pause flag (one byte, set to `paused_value` to pause the clock)
    /// and its hours/minutes/seconds (three i32), at the image's preferred base like `va` sites.
    #[serde(default)]
    pub clock: Option<MapClock>,
    #[serde(default)]
    pub poses: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapClock {
    #[serde(default)]
    pub paused_flag_va: Option<String>,
    #[serde(default)]
    pub hms_va: Option<String>,
    #[serde(default = "default_paused")]
    pub paused_value: u8,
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
    /// The clock pause flag and hours/minutes/seconds, when the map has them.
    pub clock_flag_addr: Option<u64>,
    pub clock_hms_addr: Option<u64>,
    pub clock_paused_value: u8,
    /// The flag's byte before [`CameraPin::pause_clock`]; `Some` while the clock is held.
    pub clock_before: Option<u8>,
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
        Ok(CameraPin { mem, sites, frame_addr, frame_size: map.frame.size, compare_skip: map.frame.compare_skip.clone(), reference: None,
            clock_flag_addr, clock_hms_addr, clock_paused_value, clock_before: None, pinned: false })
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

    /// Put the clock flag's original byte back (no-op when the clock was not paused).
    pub fn restore_clock(&mut self) -> crate::Result<()> {
        if let (Some(a), Some(b)) = (self.clock_flag_addr, self.clock_before) {
            let _s = self.mem.suspend()?;
            self.mem.write(a, &[b], false)?;
        }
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

impl Drop for CameraPin {
    /// Every exit path (errors, early returns, a panic unwinding the run thread) puts the clock and
    /// the sites back while the process still exists.
    fn drop(&mut self) {
        if self.pinned || self.clock_before.is_some() {
            let _ = self.restore();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
