// SPDX-License-Identifier: GPL-3.0-or-later
//! The title-press probe: the one measurement Bench's own title press ([`crate::mempress`]) needs
//! before a camera map can carry a `title_press` entry. A developer switch, off by default
//! ([`PROBE_ENV`], or `launch --probe-title-press`), for a port Bench can already press through
//! its key file. On the title screen, before Bench's first press, it:
//!
//! 1. snapshots the title image's writable sections several times at rest (chunked reads, diffed in
//!    memory: one copy of the sections and one bit per byte, never a snapshot on disk);
//! 2. holds `Enter` (A) through the port's key file (the port's own channel; nothing from the host)
//!    and snapshots again while it is held;
//! 3. lets go and watches the bytes that changed, for whether they went back by themselves;
//! 4. watches the title gate meanwhile: left during the hold is a press taken on the way down, left
//!    after the release one taken on the way up;
//! 5. scans the image's code (reads only, static) for RIP-relative instructions that store to or read
//!    around each top candidate: the store sites a deterministic press stops, when the title stores
//!    to the field directly.
//!
//! It only reads the process Bench started; it writes nothing into it. The result is
//! `title-press-probe.json` in the run folder; [`draft_entry`] turns it into a draft map entry
//! (`GTAVI-Bench.exe probe-draft`). Whatever goes wrong is a warning with its reason
//! ([`TITLE_PRESS_PROBE_FAILED`]); the run goes on and Bench's normal press passes the title.

use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};

use crate::camera::{find_signature, parse_hex_bytes, parse_hex_u64, MapLocator, MapSite, ProcessMemory, Signature};
use crate::mempress::MapTitlePress;

/// The developer switch: set (not empty, not "0" or "false") turns the probe on for the runs of this
/// process. `launch --probe-title-press` sets it.
pub const PROBE_ENV: &str = "GTAVI_BENCH_PROBE_TITLE_PRESS";
/// The probe's output, in the run folder.
pub const PROBE_FILE: &str = "title-press-probe.json";
pub const PROBE_SCHEMA: &str = "gtavi-bench.title-press-probe/1";
/// The run's warning when the probe could not measure (its reason with it); never a refusal.
pub const TITLE_PRESS_PROBE_FAILED: &str = "TITLE_PRESS_PROBE_FAILED";

/// The probe is switched on for this process.
pub fn enabled() -> bool {
    std::env::var(PROBE_ENV).is_ok_and(|v| {
        let v = v.trim();
        !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false")
    })
}

// ------------------------------------------------------------------ memory

/// The memory the probe reads (never writes): the started process's, or a test's.
pub trait ProbeMemory {
    /// `n` bytes at `addr`, all of them, else None.
    fn get(&self, addr: u64, n: usize) -> Option<Vec<u8>>;
    /// The readable parts of [lo, hi), in order.
    fn readable(&self, lo: u64, hi: u64) -> Vec<(u64, u64)>;
    /// The end of the committed region holding `addr`.
    fn region_end(&self, _addr: u64) -> Option<u64> {
        None
    }
}

impl ProbeMemory for ProcessMemory {
    fn get(&self, addr: u64, n: usize) -> Option<Vec<u8>> {
        self.read(addr, n).ok()
    }
    fn readable(&self, lo: u64, hi: u64) -> Vec<(u64, u64)> {
        self.readable_spans(lo, hi)
    }
    fn region_end(&self, addr: u64) -> Option<u64> {
        ProcessMemory::region_end(self, addr)
    }
}

/// [addr, addr+len) in `chunk`-byte reads, handed to `f` in order as readable pieces (`Some`) and
/// the gaps between them (`None`): a chunk that can't be read whole is read span by span.
fn for_each_segment(mem: &dyn ProbeMemory, addr: u64, len: u64, chunk: u64, f: &mut dyn FnMut(u64, u64, Option<&[u8]>)) {
    let end = addr.saturating_add(len);
    let mut at = addr;
    while at < end {
        let n = (end - at).min(chunk);
        match mem.get(at, n as usize) {
            Some(b) if b.len() as u64 == n => f(at, n, Some(&b)),
            _ => {
                let mut cur = at;
                for (lo, hi) in mem.readable(at, at + n) {
                    let (lo, hi) = (lo.max(cur), hi.min(at + n));
                    if hi <= lo {
                        continue;
                    }
                    if lo > cur {
                        f(cur, lo - cur, None);
                    }
                    match mem.get(lo, (hi - lo) as usize).filter(|b| b.len() as u64 == hi - lo) {
                        Some(b) => f(lo, hi - lo, Some(&b)),
                        None => f(lo, hi - lo, None),
                    }
                    cur = hi;
                }
                if cur < at + n {
                    f(cur, at + n - cur, None);
                }
            }
        }
        at += n;
    }
}

// ------------------------------------------------------------------ the image's sections

/// One section of the title image (from its PE header).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Section {
    pub name: String,
    pub rva: u64,
    pub size: u64,
    pub writable: bool,
    pub executable: bool,
}

fn u16_at(b: &[u8], o: usize) -> Option<usize> {
    b.get(o..o + 2).map(|x| u16::from_le_bytes([x[0], x[1]]) as usize)
}
fn u32_at(b: &[u8], o: usize) -> Option<u64> {
    b.get(o..o + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]) as u64)
}

/// The sections of a 64-bit PE header (its first page); empty when it is not one.
pub fn pe_sections(hdr: &[u8]) -> Vec<Section> {
    if !crate::camera::is_pe64_header(hdr) {
        return vec![];
    }
    let Some(lf) = u32_at(hdr, 0x3c).map(|v| v as usize) else { return vec![] };
    let (Some(n), Some(opt)) = (u16_at(hdr, lf + 6), u16_at(hdr, lf + 20)) else { return vec![] };
    let table = lf + 24 + opt;
    (0..n.min(96)).filter_map(|i| {
        let raw = hdr.get(table + 40 * i..table + 40 * i + 40)?;
        let name = String::from_utf8_lossy(&raw[0..8]).trim_end_matches('\0').to_string();
        let (vsize, rva, rawsize, ch) = (u32_at(raw, 8)?, u32_at(raw, 12)?, u32_at(raw, 16)?, u32_at(raw, 36)?);
        let size = if vsize > 0 { vsize } else { rawsize };
        (size > 0).then(|| Section { name, rva, size, writable: ch & 0x8000_0000 != 0, executable: ch & 0x2000_0000 != 0 || ch & 0x20 != 0 })
    }).collect()
}

/// Where the probe looks: the image's writable sections (data) and its code.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Layout {
    pub base: u64,
    pub how: String,
    pub data: Vec<Section>,
    pub code: Vec<Section>,
}

/// A title mapped without its PE header (and the test game, whose "image" is a block of its heap):
/// the committed region at the base, at most this much.
const REGION_MAX: u64 = 64 << 20;

pub fn layout(mem: &dyn ProbeMemory, base: u64) -> Result<Layout, String> {
    let hdr = mem.get(base, 0x1000).or_else(|| mem.get(base, 0x400));
    let secs = hdr.as_deref().map(pe_sections).unwrap_or_default();
    if !secs.is_empty() {
        let data: Vec<Section> = secs.iter().filter(|s| s.writable && !s.executable).cloned().collect();
        let code: Vec<Section> = secs.iter().filter(|s| s.executable).cloned().collect();
        if data.is_empty() {
            return Err("the title image's header names no writable section".into());
        }
        return Ok(Layout { base, how: "the image's PE sections".into(), data, code });
    }
    let end = mem.region_end(base).filter(|e| *e > base)
        .ok_or("no PE header at the title image's base, and no committed memory there")?;
    Ok(Layout { base, how: "no PE header at the base: the committed region there".into(),
                data: vec![Section { name: "(region)".into(), rva: 0, size: (end - base).min(REGION_MAX), writable: true, executable: false }],
                code: vec![] })
}

// ------------------------------------------------------------------ the diff

fn set_bits(bits: &mut [u64], lo: usize, hi: usize, v: bool) {
    let mut i = lo;
    while i < hi {
        if i % 64 == 0 && i + 64 <= hi {
            bits[i / 64] = if v { !0 } else { 0 };
            i += 64;
        } else {
            let m = 1u64 << (i % 64);
            if v { bits[i / 64] |= m } else { bits[i / 64] &= !m }
            i += 1;
        }
    }
}

fn bit(bits: &[u64], i: usize) -> bool {
    bits[i / 64] & (1u64 << (i % 64)) != 0
}

struct Range {
    addr: u64,
    len: u64,
    flat: usize,
    section: String,
    rva: u64,
}

/// A byte that was steady at rest and differed in the first held pass.
#[derive(Clone, Copy)]
struct Changed {
    addr: u64,
    range: u32,
    rest: u8,
    held: u8,
    /// differed from rest in every held pass
    all_differ: bool,
    /// the same value in every held pass
    steady_held: bool,
}

/// The rest snapshot: one copy of the sections (first pass) and one bit per byte, set while the byte
/// was read in every pass and never changed.
struct Snap {
    ranges: Vec<Range>,
    rest: Vec<u8>,
    steady: Vec<u64>,
    chunk: u64,
    unreadable: u64,
}

impl Snap {
    fn new(layout: &Layout, max_bytes: u64, chunk: u64) -> (Snap, Vec<String>) {
        let mut ranges = vec![];
        let mut skipped = vec![];
        let mut flat = 0usize;
        for s in &layout.data {
            let room = max_bytes.saturating_sub(flat as u64);
            if room == 0 {
                skipped.push(format!("{} ({} bytes)", s.name, s.size));
                continue;
            }
            let len = s.size.min(room);
            if len < s.size {
                skipped.push(format!("{}: the last {} of its {} bytes", s.name, s.size - len, s.size));
            }
            ranges.push(Range { addr: layout.base + s.rva, len, flat, section: s.name.clone(), rva: s.rva });
            flat += len as usize;
        }
        (Snap { ranges, rest: vec![0; flat], steady: vec![0; flat.div_ceil(64)], chunk, unreadable: 0 }, skipped)
    }

    fn bytes(&self) -> u64 {
        self.rest.len() as u64
    }

    fn rest_pass(&mut self, mem: &dyn ProbeMemory, first: bool) {
        let (rest, steady, chunk) = (&mut self.rest, &mut self.steady, self.chunk);
        let mut unread = 0u64;
        for r in &self.ranges {
            for_each_segment(mem, r.addr, r.len, chunk, &mut |a, n, b| {
                let f = r.flat + (a - r.addr) as usize;
                let n = n as usize;
                match b {
                    Some(b) if first => {
                        rest[f..f + n].copy_from_slice(b);
                        set_bits(steady, f, f + n, true);
                    }
                    Some(b) => {
                        let old = &rest[f..f + n];
                        let mut i = 0;
                        while i < n {
                            let w = (n - i).min(8);
                            if old[i..i + w] != b[i..i + w] {
                                for k in i..i + w {
                                    if old[k] != b[k] {
                                        let m = 1u64 << ((f + k) % 64);
                                        steady[(f + k) / 64] &= !m;
                                    }
                                }
                            }
                            i += w;
                        }
                    }
                    None => {
                        set_bits(steady, f, f + n, false);
                        if first {
                            unread += n as u64;
                        }
                    }
                }
            });
        }
        if first {
            self.unreadable = unread;
        }
    }

    /// The first held pass: every byte steady at rest that differs now (at most `max`).
    fn held_first(&self, mem: &dyn ProbeMemory, max: usize) -> (Vec<Changed>, bool) {
        let mut out = vec![];
        let mut truncated = false;
        for (ri, r) in self.ranges.iter().enumerate() {
            for_each_segment(mem, r.addr, r.len, self.chunk, &mut |a, n, b| {
                let Some(b) = b else { return };
                let f = r.flat + (a - r.addr) as usize;
                let old = &self.rest[f..f + n as usize];
                let mut i = 0;
                while i < b.len() {
                    let w = (b.len() - i).min(8);
                    if old[i..i + w] != b[i..i + w] {
                        for k in i..i + w {
                            if old[k] != b[k] && bit(&self.steady, f + k) {
                                if out.len() >= max {
                                    truncated = true;
                                    return;
                                }
                                out.push(Changed { addr: a + k as u64, range: ri as u32, rest: old[k], held: b[k], all_differ: true, steady_held: true });
                            }
                        }
                    }
                    i += w;
                }
            });
        }
        (out, truncated)
    }

    /// A later held pass: only the chunks holding changed bytes are read.
    fn held_again(&self, mem: &dyn ProbeMemory, ch: &mut [Changed]) {
        let mut i = 0;
        while i < ch.len() {
            let r = &self.ranges[ch[i].range as usize];
            let start = ch[i].addr;
            let end = (start + self.chunk).min(r.addr + r.len);
            let mut j = i;
            while j < ch.len() && ch[j].range == ch[i].range && ch[j].addr < end {
                j += 1;
            }
            let need = ch[j - 1].addr + 1 - start;
            let buf = mem.get(start, need as usize).filter(|b| b.len() as u64 == need);
            for c in &mut ch[i..j] {
                let now = match &buf {
                    Some(b) => Some(b[(c.addr - start) as usize]),
                    None => mem.get(c.addr, 1).map(|b| b[0]),
                };
                match now {
                    Some(v) => {
                        c.all_differ &= v != c.rest;
                        c.steady_held &= v == c.held;
                    }
                    None => c.all_differ = false,
                }
            }
            i = j;
        }
    }

    fn rest_at(&self, range: u32, addr: u64, n: usize) -> Vec<u8> {
        let r = &self.ranges[range as usize];
        let f = r.flat + (addr - r.addr) as usize;
        self.rest[f..f + n].to_vec()
    }

    /// The rest bytes around [addr, addr+n): up to `k` before and after, within the range.
    fn context(&self, range: u32, addr: u64, n: usize, k: usize) -> (Vec<u8>, Vec<u8>) {
        let r = &self.ranges[range as usize];
        let off = (addr - r.addr) as usize;
        let before = off.min(k);
        let after = ((r.len as usize).saturating_sub(off + n)).min(k);
        (self.rest_at(range, addr - before as u64, before), self.rest_at(range, addr + n as u64, after))
    }
}

/// A run of changed bytes: one candidate field.
#[derive(Debug, Clone)]
struct Group {
    range: u32,
    addr: u64,
    rest: Vec<u8>,
    held: Vec<u8>,
    steady_held: bool,
    after: Option<Vec<u8>>,
    returned_s: Option<f64>,
}

impl Group {
    fn diff(&self) -> Vec<u8> {
        self.rest.iter().zip(&self.held).map(|(a, b)| a ^ b).collect()
    }
    fn bits(&self) -> u32 {
        self.diff().iter().map(|b| b.count_ones()).sum()
    }
    /// Ranked: back to rest after the release, steady while held, fewer changed bits, smaller, sooner back.
    fn key(&self) -> (bool, bool, u32, usize, u64) {
        (self.returned_s.is_none(), !self.steady_held, self.bits(), self.rest.len(), (self.returned_s.unwrap_or(1e9) * 1e6) as u64)
    }
}

/// The widest field a candidate is grouped into (a longer run is split).
const FIELD_MAX: usize = 16;

fn groups(ch: &[Changed]) -> Vec<Group> {
    let mut out: Vec<Group> = vec![];
    for c in ch.iter().filter(|c| c.all_differ) {
        match out.last_mut() {
            Some(g) if g.range == c.range && g.addr + g.rest.len() as u64 == c.addr && g.rest.len() < FIELD_MAX => {
                g.rest.push(c.rest);
                g.held.push(c.held);
                g.steady_held &= c.steady_held;
            }
            _ => out.push(Group { range: c.range, addr: c.addr, rest: vec![c.rest], held: vec![c.held], steady_held: c.steady_held, after: None, returned_s: None }),
        }
    }
    out
}

fn masked_eq(a: &[u8], b: &[u8], mask: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).zip(mask).all(|((x, y), m)| x & m == y & m)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn spaced(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
}

// ------------------------------------------------------------------ code references (static)

/// An instruction in the image's code that addresses memory RIP-relative near a candidate.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CodeRef {
    /// The instruction's address and bytes.
    pub va: u64,
    pub bytes: Vec<u8>,
    /// Offset of its disp32 from the instruction's start; the address it refers to.
    pub disp_at: usize,
    pub target: u64,
    /// "store", "rmw" (read-modify-write: or, and, add, bts ...), "load", "lea" (its address taken).
    pub kind: &'static str,
    /// Bytes it reads or writes at `target` (lea: 0).
    pub size: u32,
}

/// Every RIP-relative instruction in `code` (at `code_va`) whose target falls in [lo, hi). A static
/// scan of known store, read-modify-write, load and lea forms (REX/66/F2/F3 prefixes); stores
/// through a register (a pointer to a struct) are not found this way.
pub fn rip_refs(code: &[u8], code_va: u64, lo: u64, hi: u64) -> Vec<CodeRef> {
    let mut out = vec![];
    if code.len() < 6 {
        return out;
    }
    for p in 1..code.len() - 4 {
        let m = code[p];
        if m & 0xC7 != 0x05 {
            continue;
        }
        let reg = (m >> 3) & 7;
        // the opcode before the ModRM byte: two-byte 0F xx first
        let (op_at, kind, imm, size): (usize, &'static str, usize, u32) = if p >= 2 && code[p - 2] == 0x0F {
            let (k, imm, size) = match code[p - 1] {
                0x11 | 0x29 | 0x7F | 0xE7 | 0x2B => ("store", 0, 16),
                0xD6 => ("store", 0, 8),
                0x90..=0x9F => ("store", 0, 1),
                0x10 | 0x28 | 0x6F => ("load", 0, 16),
                0xB6 | 0xBE => ("load", 0, 1),
                0xB7 | 0xBF => ("load", 0, 2),
                0xA3 => ("load", 0, 4),
                0xAB | 0xB3 | 0xBB => ("rmw", 0, 4),
                0xBA if reg == 4 => ("load", 1, 4),
                0xBA if reg >= 5 => ("rmw", 1, 4),
                _ => continue,
            };
            (p - 2, k, imm, size)
        } else {
            let op = code[p - 1];
            let w = |at: usize| -> (bool, bool) {
                // REX.W and 0x66 before the opcode at `at`
                let rex = at >= 1 && (0x40..=0x4F).contains(&code[at - 1]);
                let rw = rex && code[at - 1] & 0x08 != 0;
                let pre = if rex { at.saturating_sub(1) } else { at };
                let o16 = (pre >= 1 && code[pre - 1] == 0x66) || (pre >= 2 && code[pre - 2] == 0x66);
                (rw, o16)
            };
            let (rw, o16) = w(p - 1);
            let wide = if rw { 8 } else if o16 { 2 } else { 4 };
            let immz = if o16 { 2 } else { 4 };
            let (k, imm, size) = match op {
                0x88 => ("store", 0, 1),
                0x89 => ("store", 0, wide),
                0xC6 if reg == 0 => ("store", 1, 1),
                0xC7 if reg == 0 => ("store", immz, wide),
                0x80 | 0x82 => (if reg == 7 { "load" } else { "rmw" }, 1, 1),
                0x81 => (if reg == 7 { "load" } else { "rmw" }, immz, wide),
                0x83 => (if reg == 7 { "load" } else { "rmw" }, 1, wide),
                0x00 | 0x08 | 0x10 | 0x18 | 0x20 | 0x28 | 0x30 => ("rmw", 0, 1),
                0x01 | 0x09 | 0x11 | 0x19 | 0x21 | 0x29 | 0x31 => ("rmw", 0, wide),
                0x02 | 0x0A | 0x12 | 0x1A | 0x22 | 0x2A | 0x32 | 0x3A | 0x38 | 0x84 | 0x8A => ("load", 0, 1),
                0x03 | 0x0B | 0x13 | 0x1B | 0x23 | 0x2B | 0x33 | 0x3B | 0x39 | 0x85 | 0x8B => ("load", 0, wide),
                0xF6 if reg == 0 => ("load", 1, 1),
                0xF7 if reg == 0 => ("load", immz, wide),
                0xFE if reg <= 1 => ("rmw", 0, 1),
                0xFF if reg <= 1 => ("rmw", 0, wide),
                0x8D => ("lea", 0, 0),
                _ => continue,
            };
            (p - 1, k, imm, size)
        };
        let end = p + 5 + imm;
        if end > code.len() {
            continue;
        }
        let disp = i32::from_le_bytes([code[p + 1], code[p + 2], code[p + 3], code[p + 4]]) as i64;
        let target = (code_va as i64 + end as i64 + disp) as u64;
        if target < lo || target >= hi {
            continue;
        }
        // prefixes: one REX right before the opcode, then 66/F2/F3 (at most two)
        let mut start = op_at;
        if start >= 1 && (0x40..=0x4F).contains(&code[start - 1]) {
            start -= 1;
        }
        for _ in 0..2 {
            if start >= 1 && matches!(code[start - 1], 0x66 | 0xF2 | 0xF3) {
                start -= 1;
            }
        }
        out.push(CodeRef { va: code_va + start as u64, bytes: code[start..end].to_vec(), disp_at: p + 1 - start, target, kind, size });
    }
    out
}

/// A signature for `r`: its bytes with the disp32 wildcarded, then up to `follow` more bytes from
/// `code` (the instruction at `at` in it).
fn ref_signature(r: &CodeRef, code: &[u8], at: usize, follow: usize) -> Signature {
    let mut sig: Vec<Option<u8>> = r.bytes.iter().enumerate()
        .map(|(i, b)| (i < r.disp_at || i >= r.disp_at + 4).then_some(*b)).collect();
    let tail = at + r.bytes.len();
    sig.extend(code[tail.min(code.len())..(tail + follow).min(code.len())].iter().map(|b| Some(*b)));
    Signature(sig)
}

fn sig_text(s: &Signature) -> String {
    s.0.iter().map(|b| b.map(|b| format!("{b:02x}")).unwrap_or_else(|| "??".into())).collect::<Vec<_>>().join(" ")
}

// ------------------------------------------------------------------ the edge

/// Which way the title takes A, from when it was left against the hold: [start, end) of the hold
/// on the host's clock, `left` when the title gate saw it left, `watched` until when it looked.
pub fn edge(hold_start: f64, hold_end: f64, left: Option<f64>, watched: f64) -> (&'static str, String) {
    let hold = hold_end - hold_start;
    match left {
        None => ("unknown", format!("the title was not seen left within {:.1} s of the release: the press may not have been taken, \
                                     or the draw counts did not show it; Bench's normal press follows", (watched - hold_end).max(0.0))),
        Some(l) if l < hold_start => ("unknown", "the title was left before the hold began".into()),
        Some(l) if l < hold_end - 0.1 => ("down", format!("the title was left {:.2} s into the {hold:.1} s hold, before the release: it takes A on the way down", l - hold_start)),
        Some(l) if l <= hold_end + 1.5 => ("up", format!("the title was left {:.2} s after the release, not during the {hold:.1} s hold: it takes A on the way up \
                                                         (or it reacts more slowly than the hold)", l - hold_end)),
        Some(l) => ("unknown", format!("the title was left {:.1} s after the release: too late to tie to the press", l - hold_end)),
    }
}

// ------------------------------------------------------------------ the probe

#[derive(Debug, Clone, Serialize)]
pub struct ProbeConfig {
    /// Passes over the writable sections at rest, and while A is held (at least 2 each).
    pub rest_passes: u32,
    pub held_passes: u32,
    /// Between passes at rest.
    pub gap_s: f64,
    /// From writing the key-file line to the first held pass (the port reads its key file every
    /// frame or so).
    pub lead_s: f64,
    /// The hold: at least this, longer when the passes need it, at most `hold_max_s`.
    pub hold_s: f64,
    pub hold_max_s: f64,
    /// After the release: how long the candidates and the title are watched.
    pub after_s: f64,
    pub chunk: u64,
    /// At most this many bytes of writable sections are diffed (one copy and one bit each).
    pub max_bytes: u64,
    /// At most this many changed bytes are followed after the first held pass.
    pub max_changed: usize,
    /// At most this many candidates are watched after the release, written out, scanned for code.
    pub max_watch: usize,
    pub max_out: usize,
    pub max_code_groups: usize,
    /// Time allowed for the code scan (it stops there, saying so).
    pub code_budget_s: f64,
}

impl Default for ProbeConfig {
    fn default() -> Self {
        ProbeConfig { rest_passes: 4, held_passes: 4, gap_s: 0.05, lead_s: 0.4, hold_s: 2.5, hold_max_s: 8.0, after_s: 2.0,
                      chunk: 1 << 20, max_bytes: 768 << 20, max_changed: 1_000_000, max_watch: 4096, max_out: 64,
                      max_code_groups: 8, code_budget_s: 6.0 }
    }
}

/// What the runner tells the probe between its steps.
#[derive(Debug, Clone, Default)]
pub struct ProbeTick {
    /// When the title gate saw the title left (host clock), once it has.
    pub left_t: Option<f64>,
    /// Stop now, and why (Stop pressed, the process ended).
    pub stop: Option<String>,
}

/// The probe's ties to the run: the process memory, the clock, the key file and the title gate.
pub struct ProbeIo<'a> {
    pub mem: &'a dyn ProbeMemory,
    pub base: u64,
    pub preferred: u64,
    /// Host clock, seconds.
    pub now: &'a dyn Fn() -> f64,
    /// Start holding A for the given seconds (the key file); the record of what was written.
    pub hold_begin: &'a mut dyn FnMut(f64) -> Result<String, String>,
    /// End the hold (a held-state key file; a queue file's hold ends by itself).
    pub hold_end: &'a mut dyn FnMut() -> Result<(), String>,
    /// Poll the port's logs and the title gate.
    pub tick: &'a mut dyn FnMut() -> ProbeTick,
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// Wait `s` seconds, ticking every 20 ms; Err with the reason when told to stop. Returns the newest
/// title-left time.
fn wait(io: &mut ProbeIo, s: f64, left: &mut Option<f64>) -> Result<(), String> {
    let until = (io.now)() + s;
    loop {
        let t = (io.tick)();
        if left.is_none() {
            *left = t.left_t;
        }
        if let Some(why) = t.stop {
            return Err(why);
        }
        let now = (io.now)();
        if now >= until {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs_f64((until - now).min(0.02)));
    }
}

fn tick(io: &mut ProbeIo, left: &mut Option<f64>) -> Result<(), String> {
    wait(io, 0.0, left)
}

/// Run the probe. Ok: the probe's record (the caller adds the run's facts and writes
/// [`PROBE_FILE`]); Err: why it measured nothing. Reads only; the hold is always ended.
pub fn run(io: &mut ProbeIo, cfg: &ProbeConfig) -> Result<Value, String> {
    let t_start = (io.now)();
    let lay = layout(io.mem, io.base)?;
    let (mut snap, skipped) = Snap::new(&lay, cfg.max_bytes, cfg.chunk);
    if snap.bytes() == 0 {
        return Err("the title image's writable sections are empty".into());
    }
    let mut left: Option<f64> = None;
    // ---- at rest
    let mut rest_t = vec![];
    let mut pass_s = vec![];
    for i in 0..cfg.rest_passes.max(2) {
        tick(io, &mut left)?;
        if left.is_some() {
            return Err("the title was left before the probe's press (someone else pressed, or the game moved on)".into());
        }
        let t0 = (io.now)();
        snap.rest_pass(io.mem, i == 0);
        let t1 = (io.now)();
        rest_t.push(t0);
        pass_s.push(t1 - t0);
        wait(io, cfg.gap_s, &mut left)?;
    }
    if snap.unreadable >= snap.bytes() {
        return Err("none of the title image's writable sections could be read".into());
    }
    let pass = pass_s.iter().cloned().fold(0.0, f64::max).max(0.001);
    // the hold: long enough for the held passes, within its cap (fewer passes when it isn't)
    let margin = 0.3;
    let mut held_passes = cfg.held_passes.max(2);
    let need = cfg.lead_s + held_passes as f64 * pass * 1.3 + margin;
    if need > cfg.hold_max_s {
        held_passes = ((cfg.hold_max_s - cfg.lead_s - margin) / (pass * 1.3)).floor().max(0.0) as u32;
        if held_passes < 2 {
            return Err(format!("one pass over the image's {} writable bytes takes {pass:.2} s: too slow for two passes in a hold of at most {:.0} s",
                               snap.bytes(), cfg.hold_max_s));
        }
    }
    let hold = (cfg.lead_s + held_passes as f64 * pass * 1.3 + margin).max(cfg.hold_s).min(cfg.hold_max_s);
    // ---- the hold, through the port's own channel
    tick(io, &mut left)?;
    if left.is_some() {
        return Err("the title was left before the probe's press".into());
    }
    let line = (io.hold_begin)(hold)?;
    let h0 = (io.now)();
    let held = (|| -> Result<(Vec<Changed>, bool, Vec<f64>), String> {
        wait(io, cfg.lead_s, &mut left)?;
        let mut held_t = vec![];
        let t = (io.now)();
        let (mut ch, truncated) = snap.held_first(io.mem, cfg.max_changed);
        held_t.push(t);
        tick(io, &mut left)?;
        while (held_t.len() as u32) < held_passes && (io.now)() + pass * 1.3 < h0 + hold - 0.15 {
            let t = (io.now)();
            snap.held_again(io.mem, &mut ch);
            held_t.push(t);
            tick(io, &mut left)?;
        }
        Ok((ch, truncated, held_t))
    })();
    // the rest of the hold, then the release (a held-state file: now; a queue file: by itself)
    let released = match &held {
        Ok(_) => wait(io, (h0 + hold - (io.now)()).max(0.0) + 0.02, &mut left),
        Err(_) => Ok(()),
    };
    let end_err = (io.hold_end)().err();
    let h1 = if held.is_ok() && released.is_ok() { (io.now)().min(h0 + hold + 0.05) } else { (io.now)() };
    let (ch, truncated, held_t) = held?;
    released?;
    if let Some(e) = end_err {
        return Err(format!("the hold could not be ended: {e}"));
    }
    if held_t.len() < 2 {
        return Err(format!("only {} pass(es) fit in the {hold:.1} s hold (one pass takes {pass:.2} s)", held_t.len()));
    }
    let changed = ch.len();
    let mut gs = groups(&ch);
    drop(ch);
    let found = gs.len();
    gs.sort_by_key(|g| (!g.steady_held, g.bits(), g.rest.len()));
    gs.truncate(cfg.max_watch);
    // ---- after the release: which went back by themselves, and when
    let after_until = h1 + cfg.after_s;
    loop {
        let now = (io.now)();
        for g in gs.iter_mut() {
            if let Some(b) = io.mem.get(g.addr, g.rest.len()) {
                if g.returned_s.is_none() && masked_eq(&b, &g.rest, &g.diff()) {
                    g.returned_s = Some(r3((now - h1).max(0.0)));
                }
                g.after = Some(b);
            }
        }
        if now >= after_until {
            break;
        }
        wait(io, 0.02, &mut left)?;
    }
    gs.sort_by_key(|g| g.key());
    gs.truncate(cfg.max_out);
    let (edge_word, edge_why) = edge(h0, h1, left, (io.now)());
    // ---- the code, for the top candidates (static: bytes read, nothing run)
    let code_t0 = (io.now)();
    let top = gs.len().min(cfg.max_code_groups);
    let (refs, uniq, code_note) = code_refs(io, cfg, &lay, &gs[..top]);
    let code_s = (io.now)() - code_t0;
    Ok(record(io, cfg, &lay, &snap, &skipped, &rest_t, &held_t, h0, h1, hold, pass, &line, left, edge_word, &edge_why,
              changed, truncated, found, &gs, &refs, &uniq, &code_note, t_start, code_s))
}

type Refs = Vec<Vec<(CodeRef, Signature)>>;

/// The code's RIP-relative references near each of `gs` (the closest 16 each, covering stores
/// first), with how often each one's signature matches in the code (None: not counted); a note when
/// the scan was cut short. Reads the code sections twice, chunked, within `code_budget_s`.
fn code_refs(io: &mut ProbeIo, cfg: &ProbeConfig, lay: &Layout, gs: &[Group]) -> (Refs, Vec<Vec<Option<usize>>>, String) {
    let mut refs: Refs = vec![vec![]; gs.len()];
    let t0 = (io.now)();
    if gs.is_empty() {
        return (refs, vec![], String::new());
    }
    if lay.code.is_empty() {
        return (refs, vec![vec![]; gs.len()], "the image has no code section the probe could read (no PE header)".into());
    }
    let win = 0x40u64;
    let lo = gs.iter().map(|g| g.addr).min().unwrap_or(0).saturating_sub(win);
    let hi = gs.iter().map(|g| g.addr + g.rest.len() as u64).max().unwrap_or(0) + win;
    let overlap = 64u64;
    let over = |io: &ProbeIo<'_>| (io.now)() - t0 > cfg.code_budget_s;
    // every chunk of the code with the part it owns (the overlap only completes an instruction)
    let each_chunk = |io: &mut ProbeIo<'_>, f: &mut dyn FnMut(u64, &[u8], usize)| -> bool {
        for s in &lay.code {
            let (a0, len) = (lay.base + s.rva, s.size);
            let mut at = a0;
            while at < a0 + len {
                if over(io) {
                    return false;
                }
                let n = (a0 + len - at).min(cfg.chunk + overlap);
                if let Some(buf) = io.mem.get(at, n as usize) {
                    f(at, &buf, n.min(cfg.chunk) as usize);
                }
                at += cfg.chunk;
            }
        }
        true
    };
    let mut note = String::new();
    let complete = each_chunk(io, &mut |at, buf, own| {
        for r in rip_refs(buf, at, lo, hi) {
            let off = (r.va - at) as usize;
            if off >= own {
                continue;
            }
            for (gi, g) in gs.iter().enumerate() {
                let (ga, gb) = (g.addr.saturating_sub(win), g.addr + g.rest.len() as u64 + win);
                if r.target >= ga && r.target < gb && refs[gi].len() < 256 {
                    let sig = ref_signature(&r, buf, off, 12);
                    refs[gi].push((r.clone(), sig));
                }
            }
        }
    });
    if !complete {
        note = format!("the code scan stopped at its {:.0} s budget", cfg.code_budget_s);
    }
    for (gi, g) in gs.iter().enumerate() {
        refs[gi].sort_by_key(|(r, _)| (!covers(r, g), !matches!(r.kind, "store" | "rmw"), (r.target as i64 - g.addr as i64).unsigned_abs()));
        refs[gi].truncate(16);
    }
    // how often each signature matches in the code: unique ones can stand in a map
    let sigs: Vec<(usize, usize)> = refs.iter().enumerate().flat_map(|(gi, v)| (0..v.len()).map(move |ri| (gi, ri))).collect();
    let mut counts = vec![0usize; sigs.len()];
    let counted = complete && !sigs.is_empty() && each_chunk(io, &mut |_, buf, own| {
        for (k, (gi, ri)) in sigs.iter().enumerate() {
            counts[k] += find_signature(buf, &refs[*gi][*ri].1).into_iter().filter(|o| *o < own).count();
        }
    });
    if complete && !sigs.is_empty() && !counted {
        note = format!("the code scan stopped at its {:.0} s budget: signatures not checked for uniqueness", cfg.code_budget_s);
    }
    let mut uniq: Vec<Vec<Option<usize>>> = refs.iter().map(|v| vec![None; v.len()]).collect();
    if counted {
        for (k, (gi, ri)) in sigs.iter().enumerate() {
            uniq[*gi][*ri] = Some(counts[k]);
        }
    }
    (refs, uniq, note)
}

/// `r` reads or writes the field's first byte, or points into the field.
fn covers(r: &CodeRef, g: &Group) -> bool {
    (r.size > 0 && r.target <= g.addr && g.addr < r.target + r.size as u64) || (r.target >= g.addr && r.target < g.addr + g.rest.len() as u64)
}

#[allow(clippy::too_many_arguments)]
fn record(io: &mut ProbeIo, cfg: &ProbeConfig, lay: &Layout, snap: &Snap, skipped: &[String], rest_t: &[f64], held_t: &[f64], h0: f64, h1: f64,
          hold: f64, pass: f64, line: &str, left: Option<f64>, edge_word: &str, edge_why: &str, changed: usize, truncated: bool, found: usize,
          gs: &[Group], refs: &[Vec<(CodeRef, Signature)>], uniq: &[Vec<Option<usize>>], code_note: &str, t_start: f64, code_s: f64) -> Value {
    let rel = |t: f64| r3(t - h0);
    let pref = |a: u64| a.wrapping_sub(io.base).wrapping_add(io.preferred);
    let cands: Vec<Value> = gs.iter().enumerate().map(|(i, g)| {
        let r = &snap.ranges[g.range as usize];
        let rva = r.rva + (g.addr - r.addr);
        let (before, after) = snap.context(g.range, g.addr, g.rest.len(), 32);
        let diff = g.diff();
        let code: Vec<Value> = refs.get(i).map(|v| v.iter().enumerate().map(|(k, (c, sig))| {
            let count = uniq.get(i).and_then(|u| u.get(k)).copied().flatten();
            json!({"va": format!("{:#x}", pref(c.va)), "rva": format!("{:#x}", c.va - io.base), "kind": c.kind, "size": c.size,
                   "bytes": spaced(&c.bytes), "target_rva": format!("{:#x}", c.target - io.base), "field_offset": g.addr as i64 - c.target as i64,
                   "covers_field": covers(c, g),
                   "signature": sig_text(sig), "signature_matches": count, "unique": count.map(|n| n == 1),
                   "rips": [[c.disp_at, c.bytes.len()]]})
        }).collect()).unwrap_or_default();
        json!({
            "rank": i + 1, "rva": format!("{rva:#x}"), "va_at_preferred": format!("{:#x}", pref(g.addr)), "section": r.section,
            "size": g.rest.len(), "rest": hex(&g.rest), "held": hex(&g.held), "after": g.after.as_deref().map(hex),
            "diff": hex(&diff), "bits_changed": g.bits(),
            "steady_at_rest": true, "steady_held": g.steady_held,
            "returned_after_release": g.returned_s.is_some(), "returned_after_s": g.returned_s,
            "context": {"before": hex(&before), "after": hex(&after), "note": "the bytes around the field at rest (for a data signature; a code reference is the sturdier one)"},
            "code_scanned": i < refs.len(), "code_refs": code,
        })
    }).collect();
    // the answers the map entry needs
    let best = gs.first();
    let field = match best {
        Some(g) => {
            let r = &snap.ranges[g.range as usize];
            format!("rank 1: rva {:#x} in {} ({} byte(s)), {} while held, {}", r.rva + (g.addr - r.addr), r.section, g.rest.len(),
                    if g.steady_held { "steady" } else { "not steady" },
                    match g.returned_s { Some(s) => format!("back to rest {s:.3} s after the release"), None => "not back to rest after the release".into() })
        }
        None => "none: no byte of the image's writable sections followed the hold; the pad state may live on the heap behind a pointer \
                 (a second step: a pointer scan from the image to the heap), or the port did not take the hold".into(),
    };
    let encoding = best.map(|g| {
        let d = g.diff();
        let v: Vec<u8> = g.held.iter().zip(&d).map(|(h, m)| h & m).collect();
        json!({"value": hex(&v), "mask": hex(&d), "bits": g.bits(),
               "note": if g.bits() == 1 { "one bit: A's bit in a button field" } else { "several bits changed: A may be one of them, or the field holds a state or count" }})
    });
    let stores: Vec<String> = refs.first().map(|v| v.iter().filter(|(c, _)| matches!(c.kind, "store" | "rmw") && best.is_some_and(|g| covers(c, g)))
        .map(|(c, _)| format!("{} at rva {:#x} ({})", c.kind, c.va - io.base, spaced(&c.bytes))).collect()).unwrap_or_default();
    let store_site = if best.is_none() {
        "no field, so no store site".to_string()
    } else if !stores.is_empty() {
        format!("RIP-relative writes covering the field (static scan, unverified): {}", stores.join("; "))
    } else {
        "no RIP-relative store covers the field: the title writes it through a pointer (its struct's base in a register). A second step \
         would find it: a write watch on the field (hardware breakpoint through a debugger attach, not built), or reading the functions \
         that load the field's neighbours (the code references listed)".to_string()
    };
    let mut second = vec!["the shortest hold (this run held A once, for the whole hold): a second run pressing through the draft entry with decreasing hold_ms".to_string()];
    if edge_word == "unknown" {
        second.push("the edge (not settled by this run)".into());
    }
    if best.is_none() {
        second.push("the field (not in the image's writable sections)".into());
    } else if stores.is_empty() {
        second.push("the store site (not a RIP-relative store)".into());
    }
    json!({
        "schema": PROBE_SCHEMA,
        "image": {"base": format!("{:#x}", io.base), "preferred_base": format!("{:#x}", io.preferred), "how": lay.how,
                  "data_sections": lay.data, "code_sections": lay.code},
        "probe": {"config": cfg, "bytes_diffed": snap.bytes(), "bytes_unreadable": snap.unreadable, "not_diffed": skipped,
                  "pass_s": r3(pass), "rest_passes": rest_t.len(), "held_passes": held_t.len(),
                  "changed_bytes": changed, "changed_truncated": truncated, "candidates_found": found,
                  "extra_title_s": r3((io.now)() - t_start), "code_scan_s": r3(code_s), "code_note": code_note,
                  "reads_only": true},
        "key": {"name": "Enter", "pad": "A", "hold_s": r3(hold), "line": line},
        "timeline": {"zero": "the key-file line written", "rest_passes_s": rest_t.iter().map(|t| rel(*t)).collect::<Vec<_>>(),
                     "held_passes_s": held_t.iter().map(|t| rel(*t)).collect::<Vec<_>>(), "release_s": rel(h1),
                     "title_left_s": left.map(rel)},
        "title": {"edge": edge_word, "why": edge_why},
        "candidates": cands,
        "answers": {"field": field, "encoding": encoding, "edge": edge_word, "edge_why": edge_why,
                    "shortest_hold": format!("not measured: a hold of {hold:.1} s works when the title was left; the shortest needs a second run"),
                    "store_site": store_site, "second_run_for": second},
    })
}

// ------------------------------------------------------------------ the draft map entry

/// A draft `title_press` entry from a probe record: candidate `pick` (its rank, default 1), its
/// RIP-relative covering stores as sites (NOPed for the press) unless `no_sites`. Returns the entry
/// (checked like a map's) and notes to read before using it. Nothing in it is verified until a run
/// presses with it.
pub fn draft_entry(probe: &Value, pick: Option<usize>, no_sites: bool) -> Result<(MapTitlePress, Vec<String>), String> {
    if probe["schema"].as_str() != Some(PROBE_SCHEMA) {
        return Err(format!("not a title-press probe record (schema {:?}, expected {PROBE_SCHEMA:?})", probe["schema"]));
    }
    let cands = probe["candidates"].as_array().ok_or("the probe record has no candidates list")?;
    if cands.is_empty() {
        return Err(format!("the probe found no candidate: {}", probe["answers"]["field"].as_str().unwrap_or("")));
    }
    let rank = pick.unwrap_or(1);
    let c = cands.iter().find(|c| c["rank"].as_u64() == Some(rank as u64)).ok_or(format!("no candidate of rank {rank} (1 to {})", cands.len()))?;
    let pref = parse_hex_u64(probe["image"]["preferred_base"].as_str().unwrap_or("")).map_err(|e| e.0)?;
    let rva = parse_hex_u64(c["rva"].as_str().unwrap_or("")).map_err(|e| e.0)?;
    let rest = parse_hex_bytes(c["rest"].as_str().unwrap_or("")).map_err(|e| e.0)?;
    let held = parse_hex_bytes(c["held"].as_str().unwrap_or("")).map_err(|e| e.0)?;
    if rest.len() != held.len() || rest.is_empty() {
        return Err("the candidate's rest and held bytes differ in length".into());
    }
    let mask: Vec<u8> = rest.iter().zip(&held).map(|(a, b)| a ^ b).collect();
    let value: Vec<u8> = held.iter().zip(&mask).map(|(h, m)| h & m).collect();
    let mut notes = vec![];
    if rank != 1 {
        notes.push(format!("candidate {rank} picked, not the top one"));
    }
    if c["returned_after_release"] != true {
        notes.push("the field did not go back to rest after the release: it may be a screen state, not the pad".into());
    }
    if c["steady_held"] != true {
        notes.push("the field was not steady while held".into());
    }
    if c["bits_changed"].as_u64().unwrap_or(0) > 1 {
        notes.push("several bits changed: value and mask cover all of them; narrow them to A's bit if another run shows which".into());
    }
    let edge = probe["title"]["edge"].as_str().unwrap_or("unknown");
    if edge == "unknown" {
        notes.push(format!("the edge is unknown ({}): Bench's press goes down then up, which serves either", probe["title"]["why"].as_str().unwrap_or("")));
    }
    let mut sites = vec![];
    if !no_sites {
        for (i, r) in c["code_refs"].as_array().into_iter().flatten().enumerate() {
            if r["covers_field"] != true || !matches!(r["kind"].as_str(), Some("store" | "rmw")) {
                continue;
            }
            if r["unique"] != true {
                notes.push(format!("store {} not used as a site: its signature is not unique in the code", r["rva"].as_str().unwrap_or("?")));
                continue;
            }
            let bytes = parse_hex_bytes(r["bytes"].as_str().unwrap_or("")).map_err(|e| e.0)?;
            let rrva = parse_hex_u64(r["rva"].as_str().unwrap_or("")).map_err(|e| e.0)?;
            sites.push(MapSite { name: format!("title-pad-store-{}", i + 1), va: Some(format!("{:#x}", pref + rrva)), signature: None, signature_offset: 0,
                                 original: spaced(&bytes), patch: spaced(&vec![0x90; bytes.len()]) });
        }
        if sites.is_empty() {
            notes.push("no store site: the press races the title's own store (it counts only when seen held); a site makes it deterministic".into());
        } else {
            notes.push(format!("{} store site(s) from the static scan, NOPed for each press and put back: unverified", sites.len()));
        }
    }
    let run = &probe["run"];
    let s = |k: &str| run[k].as_str().filter(|s| !s.is_empty()).unwrap_or("?").to_string();
    let measured = format!("measured on {} ({}) game build {} {}, run {}, probe candidate {rank}; draft, unverified until a run presses with it",
                           s("port"), s("port_exe"), s("game_build"), s("date"), s("run_folder"));
    let entry = MapTitlePress {
        field: MapLocator { va: Some(format!("{:#x}", pref + rva)), ..Default::default() },
        size: rest.len(), value: hex(&value), mask: Some(hex(&mask)), sites,
        hold_ms: 150, release_ms: 150, rewrite_ms: 2, measured,
    };
    entry.check().map_err(|e| format!("the draft entry does not check: {e}"))?;
    Ok((entry, notes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    const BASE: u64 = 0x2_0000_0000;
    const PREF: u64 = 0x1_4000_0000;
    const PAD: u64 = 0x2800;
    const SCREEN: u64 = 0x2900;
    const COUNTER: u64 = 0x2a00;
    const STORE: u64 = 0x1100;
    const LOAD: u64 = 0x1180;

    fn pe_header() -> Vec<u8> {
        let mut h = vec![0u8; 0x400];
        h[0..2].copy_from_slice(b"MZ");
        h[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        h[0x80..0x84].copy_from_slice(b"PE\0\0");
        h[0x86..0x88].copy_from_slice(&2u16.to_le_bytes());
        h[0x94..0x96].copy_from_slice(&0xF0u16.to_le_bytes());
        h[0x98..0x9a].copy_from_slice(&[0x0b, 0x02]);
        let table = 0x80 + 24 + 0xF0;
        for (i, (name, rva, ch)) in [(".text", 0x1000u32, 0x6000_0020u32), (".data", 0x2000, 0xC000_0040)].iter().enumerate() {
            let o = table + 40 * i;
            h[o..o + name.len()].copy_from_slice(name.as_bytes());
            h[o + 8..o + 12].copy_from_slice(&0x1000u32.to_le_bytes());
            h[o + 12..o + 16].copy_from_slice(&rva.to_le_bytes());
            h[o + 36..o + 40].copy_from_slice(&ch.to_le_bytes());
        }
        h
    }

    /// A title image: a PE header, code that stores to and loads the pad byte, data with the pad
    /// (0x10 while A is held), a screen byte that flips at the press and stays, and a counter.
    struct Fake {
        bytes: RefCell<Vec<u8>>,
        held_until: Cell<f64>,
        clock: Rc<dyn Fn() -> f64>,
        screen_on_press: bool,
        reads: Cell<u64>,
    }

    impl Fake {
        fn new(clock: Rc<dyn Fn() -> f64>) -> Fake {
            let mut b = vec![0u8; 0x3000];
            b[..0x400].copy_from_slice(&pe_header());
            // mov [rip+disp], al at STORE; mov al, [rip+disp] at LOAD (REX-less)
            let st = |at: u64, op: u8, b: &mut Vec<u8>| {
                let end = at + 6;
                let disp = (PAD as i64 - end as i64) as i32;
                b[at as usize] = op;
                b[at as usize + 1] = 0x05;
                b[at as usize + 2..at as usize + 6].copy_from_slice(&disp.to_le_bytes());
                b[at as usize + 6..at as usize + 10].copy_from_slice(&[0xc3, 0xcc, 0x48, 0x31]);
            };
            st(STORE, 0x88, &mut b);
            st(LOAD, 0x8a, &mut b);
            b[PAD as usize - 4..PAD as usize].copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
            Fake { bytes: RefCell::new(b), held_until: Cell::new(0.0), clock, screen_on_press: true, reads: Cell::new(0) }
        }
    }

    impl ProbeMemory for Fake {
        fn get(&self, addr: u64, n: usize) -> Option<Vec<u8>> {
            let held = (self.clock)() < self.held_until.get();
            {
                let mut b = self.bytes.borrow_mut();
                b[PAD as usize] = if held { 0x10 } else { 0x00 };
                if held && self.screen_on_press {
                    b[SCREEN as usize] = 3;
                }
                self.reads.set(self.reads.get() + 1);
                b[COUNTER as usize] = self.reads.get() as u8;
            }
            let o = addr.checked_sub(BASE)? as usize;
            let b = self.bytes.borrow();
            (o + n <= b.len()).then(|| b[o..o + n].to_vec())
        }
        fn readable(&self, lo: u64, hi: u64) -> Vec<(u64, u64)> {
            let (a, b) = (lo.max(BASE), hi.min(BASE + 0x3000));
            if b > a { vec![(a, b)] } else { vec![] }
        }
    }

    fn quick() -> ProbeConfig {
        ProbeConfig { rest_passes: 3, held_passes: 3, gap_s: 0.005, lead_s: 0.05, hold_s: 0.4, hold_max_s: 2.0, after_s: 0.2, chunk: 0x400,
                      code_budget_s: 2.0, ..Default::default() }
    }

    fn clock() -> Rc<dyn Fn() -> f64> {
        let t0 = std::time::Instant::now();
        Rc::new(move || t0.elapsed().as_secs_f64())
    }

    /// The probe against the fake: `left_after` the title is left this long after the hold began
    /// (None: never).
    fn probe(left_after: Option<f64>) -> (Value, Vec<String>) {
        let c = clock();
        let f = Rc::new(Fake::new(c.clone()));
        let writes = Rc::new(RefCell::new(vec![]));
        let hold_at = Rc::new(Cell::new(None::<f64>));
        let (f2, w2, h2, c2) = (f.clone(), writes.clone(), hold_at.clone(), c.clone());
        let mut begin = move |s: f64| -> Result<String, String> {
            let now = c2();
            f2.held_until.set(now + s);
            h2.set(Some(now));
            w2.borrow_mut().push(format!("Enter {s}"));
            Ok(format!("Enter {s}"))
        };
        let mut end = || Ok(());
        let (h3, c3) = (hold_at.clone(), c.clone());
        let mut tick = move || ProbeTick { left_t: match (h3.get(), left_after) { (Some(h), Some(d)) if c3() >= h + d => Some(h + d), _ => None }, stop: None };
        let now = move || c();
        let mut io = ProbeIo { mem: f.as_ref(), base: BASE, preferred: PREF, now: &now, hold_begin: &mut begin, hold_end: &mut end, tick: &mut tick };
        let v = run(&mut io, &quick()).unwrap();
        let w = writes.borrow().clone();
        (v, w)
    }

    #[test]
    fn the_probe_finds_the_pad_field_its_store_and_the_down_edge() {
        let (v, writes) = probe(Some(0.1));
        assert_eq!(writes.len(), 1, "one hold through the key file: {writes:?}");
        let top = &v["candidates"][0];
        assert_eq!(top["rva"], "0x2800", "{v:#}");
        assert_eq!(top["va_at_preferred"], "0x140002800");
        assert_eq!(top["section"], ".data");
        assert_eq!((top["rest"].as_str(), top["held"].as_str(), top["after"].as_str()), (Some("00"), Some("10"), Some("00")));
        assert_eq!(top["returned_after_release"], true);
        assert_eq!(top["steady_held"], true);
        assert_eq!(top["context"]["before"].as_str().unwrap().len() % 2, 0);
        assert!(top["context"]["before"].as_str().unwrap().ends_with("deadbeef"));
        // the screen byte changed too, but never went back: ranked below
        let screen = v["candidates"].as_array().unwrap().iter().find(|c| c["rva"] == "0x2900").expect("screen byte");
        assert_eq!(screen["returned_after_release"], false);
        assert!(screen["rank"].as_u64() > top["rank"].as_u64());
        // the counter changes at every read: never a candidate
        assert!(!v["candidates"].as_array().unwrap().iter().any(|c| c["rva"] == "0x2a00"));
        assert_eq!(v["title"]["edge"], "down", "{}", v["title"]);
        let refs = top["code_refs"].as_array().unwrap();
        let store = refs.iter().find(|r| r["kind"] == "store").expect("the store");
        assert_eq!(store["rva"], "0x1100");
        assert_eq!(store["covers_field"], true);
        assert_eq!(store["unique"], true, "{store}");
        assert_eq!(store["bytes"], format!("88 05 {}", spaced(&((PAD as i64 - (STORE as i64 + 6)) as i32).to_le_bytes())));
        assert!(refs.iter().any(|r| r["kind"] == "load" && r["rva"] == "0x1180"));
        assert_eq!(v["answers"]["encoding"]["value"], "10");
        assert_eq!(v["answers"]["encoding"]["mask"], "10");
        assert!(v["probe"]["extra_title_s"].as_f64().unwrap() < 3.0);
        assert_eq!(v["probe"]["reads_only"], true);
    }

    #[test]
    fn a_title_left_after_the_release_is_the_up_edge_and_never_left_is_unknown() {
        let (v, _) = probe(None);
        assert_eq!(v["title"]["edge"], "unknown");
        assert!(v["answers"]["second_run_for"].as_array().unwrap().iter().any(|s| s.as_str().unwrap().contains("edge")));
        assert_eq!(edge(10.0, 12.5, Some(12.6), 15.0).0, "up");
        assert_eq!(edge(10.0, 12.5, Some(10.3), 15.0).0, "down");
        assert_eq!(edge(10.0, 12.5, Some(9.0), 15.0).0, "unknown");
        assert_eq!(edge(10.0, 12.5, Some(20.0), 21.0).0, "unknown");
    }

    #[test]
    fn the_draft_entry_is_mechanical_and_checks() {
        let (mut v, _) = probe(Some(0.1));
        v["run"] = json!({"port": "victory", "port_exe": "play.exe", "game_build": "1.0.2.1", "date": "2026-12-06", "run_folder": "r1"});
        let (e, notes) = draft_entry(&v, None, false).unwrap();
        assert_eq!(e.field.va.as_deref(), Some("0x140002800"));
        assert_eq!((e.size, e.value.as_str(), e.mask.as_deref()), (1, "10", Some("10")));
        assert_eq!(e.sites.len(), 1, "{notes:?}");
        assert_eq!(e.sites[0].va.as_deref(), Some("0x140001100"));
        assert_eq!(e.sites[0].patch, "90 90 90 90 90 90");
        assert!(e.measured.starts_with("measured on victory (play.exe) game build 1.0.2.1 2026-12-06, run r1"), "{}", e.measured);
        assert!(e.check().is_ok());
        let (e, _) = draft_entry(&v, None, true).unwrap();
        assert!(e.sites.is_empty());
        // a candidate that never went back is said so
        let screen = v["candidates"].as_array().unwrap().iter().find(|c| c["rva"] == "0x2900").unwrap()["rank"].as_u64().unwrap();
        let (_, notes) = draft_entry(&v, Some(screen as usize), true).unwrap();
        assert!(notes.iter().any(|n| n.contains("did not go back")), "{notes:?}");
        // the draft entry survives a camera map's JSON round trip
        let j = serde_json::to_value(&e).unwrap();
        let back: MapTitlePress = serde_json::from_value(j).unwrap();
        assert_eq!(back, e);
        // nothing found: no entry, the probe's reason
        let mut none = v.clone();
        none["candidates"] = json!([]);
        assert!(draft_entry(&none, None, false).unwrap_err().contains("no candidate"));
        assert!(draft_entry(&json!({"schema": "x"}), None, false).is_err());
    }

    #[test]
    fn stop_ends_the_hold_and_measures_nothing() {
        let c = clock();
        let f = Fake::new(c.clone());
        let ended = Rc::new(Cell::new(false));
        let e2 = ended.clone();
        let began = Rc::new(Cell::new(false));
        let b2 = began.clone();
        let mut begin = move |_s: f64| -> Result<String, String> {
            b2.set(true);
            Ok("Enter".into())
        };
        let mut end = move || {
            e2.set(true);
            Ok(())
        };
        let b3 = began.clone();
        let mut tick = move || ProbeTick { left_t: None, stop: b3.get().then(|| "cancelled".to_string()) };
        let now = move || c();
        let mut io = ProbeIo { mem: &f, base: BASE, preferred: PREF, now: &now, hold_begin: &mut begin, hold_end: &mut end, tick: &mut tick };
        assert_eq!(run(&mut io, &quick()).unwrap_err(), "cancelled");
        assert!(ended.get(), "the hold is ended on the way out");
    }

    #[test]
    fn a_title_left_before_the_press_is_not_probed() {
        let c = clock();
        let f = Fake::new(c.clone());
        let mut begin = |_s: f64| -> Result<String, String> { panic!("no hold") };
        let mut end = || Ok(());
        let mut tick = || ProbeTick { left_t: Some(1.0), stop: None };
        let now = move || c();
        let mut io = ProbeIo { mem: &f, base: BASE, preferred: PREF, now: &now, hold_begin: &mut begin, hold_end: &mut end, tick: &mut tick };
        assert!(run(&mut io, &quick()).unwrap_err().contains("before the probe's press"));
    }

    #[test]
    fn memory_is_bounded_and_unread_bytes_are_never_candidates() {
        let lay = Layout { base: BASE, how: "t".into(), code: vec![],
                           data: vec![Section { name: "a".into(), rva: 0x2000, size: 0x800, writable: true, executable: false },
                                      Section { name: "b".into(), rva: 0x2800, size: 0x800, writable: true, executable: false }] };
        let (s, skipped) = Snap::new(&lay, 0xa00, 0x100);
        assert_eq!(s.bytes(), 0xa00);
        assert_eq!(s.rest.len(), 0xa00);
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        // a gap in the readable memory: never steady
        struct Gappy;
        impl ProbeMemory for Gappy {
            fn get(&self, a: u64, n: usize) -> Option<Vec<u8>> {
                (a >= BASE + 0x2100 || a + n as u64 <= BASE + 0x2080).then(|| vec![1; n])
            }
            fn readable(&self, lo: u64, hi: u64) -> Vec<(u64, u64)> {
                let mut v = vec![];
                if lo < BASE + 0x2080 { v.push((lo, hi.min(BASE + 0x2080))) }
                if hi > BASE + 0x2100 { v.push((lo.max(BASE + 0x2100), hi)) }
                v
            }
        }
        let mut s = s;
        s.rest_pass(&Gappy, true);
        assert_eq!(s.unreadable, 0x80);
        assert!(!bit(&s.steady, 0x90) && bit(&s.steady, 0x10) && bit(&s.steady, 0x110));
    }

    #[test]
    fn pe_sections_and_rip_refs() {
        let secs = pe_sections(&pe_header());
        assert_eq!(secs.len(), 2);
        assert_eq!((secs[0].name.as_str(), secs[0].executable, secs[0].writable), (".text", true, false));
        assert_eq!((secs[1].name.as_str(), secs[1].rva, secs[1].writable), (".data", 0x2000, true));
        assert!(pe_sections(b"not a header").is_empty());
        // REX.W mov [rip+0x10], rax; or byte [rip+0x20], 0x10; mov dword [rip+0x30], 1; movzx eax, byte [rip+0x40]; lea rcx, [rip+0x50]
        let code: Vec<u8> = [
            vec![0x48, 0x89, 0x05], 0x10i32.to_le_bytes().to_vec(),
            vec![0x80, 0x0d], 0x20i32.to_le_bytes().to_vec(), vec![0x10],
            vec![0xc7, 0x05], 0x30i32.to_le_bytes().to_vec(), 1u32.to_le_bytes().to_vec(),
            vec![0x0f, 0xb6, 0x05], 0x40i32.to_le_bytes().to_vec(),
            vec![0x48, 0x8d, 0x0d], 0x50i32.to_le_bytes().to_vec(),
            vec![0xc3; 8],
        ].concat();
        let r = rip_refs(&code, 0x1000, 0, u64::MAX);
        let kinds: Vec<(&str, u64, u32, usize)> = r.iter().map(|r| (r.kind, r.target, r.size, r.bytes.len())).collect();
        assert_eq!(kinds, vec![("store", 0x1000 + 7 + 0x10, 8, 7), ("rmw", 0x1000 + 14 + 0x20, 1, 7), ("store", 0x1000 + 24 + 0x30, 4, 10),
                               ("load", 0x1000 + 31 + 0x40, 1, 7), ("lea", 0x1000 + 38 + 0x50, 0, 7)]);
        assert_eq!(r[0].va, 0x1000);
        assert_eq!(r[0].disp_at, 3);
        // only targets in the window
        assert_eq!(rip_refs(&code, 0x1000, 0x1000 + 14 + 0x20, 0x1000 + 14 + 0x21).len(), 1);
    }

    /// The probe on this test process's own image: its PE sections read through ProcessMemory, a
    /// byte in its .data that a "hold" sets.
    #[test]
    fn the_probe_reads_a_real_image() {
        use std::sync::atomic::{AtomicU8, Ordering};
        static PAD_REAL: AtomicU8 = AtomicU8::new(0x5a);
        let base = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }.unwrap().0 as u64;
        let rva = &PAD_REAL as *const AtomicU8 as u64 - base;
        let mem = ProcessMemory::open(std::process::id()).unwrap();
        let lay = layout(&mem, base).unwrap();
        assert!(lay.data.iter().any(|s| rva >= s.rva && rva < s.rva + s.size), "PAD_REAL in a writable section: {lay:?}");
        assert!(!lay.code.is_empty());
        let t0 = std::time::Instant::now();
        let now = move || t0.elapsed().as_secs_f64();
        let mut begin = |_s: f64| -> Result<String, String> {
            PAD_REAL.store(0x5b, Ordering::SeqCst);
            Ok("Enter".into())
        };
        let mut end = || {
            PAD_REAL.store(0x5a, Ordering::SeqCst);
            Ok(())
        };
        let mut tick = || ProbeTick::default();
        let cfg = ProbeConfig { rest_passes: 3, held_passes: 3, gap_s: 0.01, lead_s: 0.05, hold_s: 0.3, hold_max_s: 8.0, after_s: 0.1,
                                max_code_groups: 0, ..Default::default() };
        let mut io = ProbeIo { mem: &mem, base, preferred: base, now: &now, hold_begin: &mut begin, hold_end: &mut end, tick: &mut tick };
        let v = run(&mut io, &cfg).unwrap();
        let want = format!("{rva:#x}");
        let c = v["candidates"].as_array().unwrap().iter().find(|c| c["rva"] == want.as_str()).unwrap_or_else(|| panic!("{want} in {v:#}"));
        assert_eq!((c["rest"].as_str(), c["held"].as_str()), (Some("5a"), Some("5b")));
        assert_eq!(c["returned_after_release"], true);
    }
}
