// SPDX-License-Identifier: GPL-3.0-or-later
//! Bench's own title press: A written into the title's pad state in the memory of the process Bench
//! started, independent of the port's input channels (key file, timed pad script). The place is the
//! camera map's `title_press` entry (docs/DESIGN.md, "Bench's own title press"): the title's own
//! memory in its image, the same game build on every VIctory-family port, so one map entry serves
//! them all, as the camera sites do. Nothing is written into the port's own code or data.
//!
//! A press: optional code sites that stop the title's own store into the field are patched (their
//! original bytes verified exactly first, the process suspended for the writes); the field gets the
//! entry's bits (under its mask) for `hold_ms`, rewritten every `rewrite_ms`, read back after every
//! write; then its earlier bits for `release_ms`; then the sites are put back. Every exit path (an
//! error, Stop, the process ending, a panic) releases the field and puts every patched site back
//! ([`TitlePress::finish`], also run on drop). Without sites the title's own per-frame store races
//! the writes: a press counts only when at least one read-back showed it held.
//!
//! The entry is game-build data that has to be measured in one run (a field and, for the
//! deterministic form, its store sites); no shipped map has one yet, so nothing uses this until one
//! is measured. [`pad_candidates`] is the measurement's diff.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::camera::{image_extent, parse_hex_bytes, parse_hex_u64, patch_sites, rip_target, unpatch_sites, MapLocator, MapSite, ProcessMemory, Signature,
                    Site, SiteMemory};

/// The run's warning (and report flag) when Bench's memory press could not be made or was not
/// seen held: the port's own channel (its timed pad script) is what is left.
pub const MEMORY_PRESS_FAILED: &str = "MEMORY_PRESS_FAILED";

fn default_hold_ms() -> u64 {
    150
}
fn default_release_ms() -> u64 {
    150
}
fn default_rewrite_ms() -> u64 {
    2
}

/// The camera map's `title_press` entry: where the title keeps the pad buttons it acts on, and
/// what pressing A is there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapTitlePress {
    /// The field: `va` (at the map's preferred base) or `signature` (exactly one hit in the title
    /// image) then `rips`, then `deref` pointer hops (read at every press) and `add`.
    pub field: MapLocator,
    /// The field's size in bytes (1 to 16).
    pub size: usize,
    /// Hex, `size` bytes: the bits that are "A down", written under `mask`.
    pub value: String,
    /// Hex, `size` bytes: the bits Bench writes (absent: the bits set in `value`).
    #[serde(default)]
    pub mask: Option<String>,
    /// Code sites that store the title's own pad state into the field, stopped for the press
    /// (camera-site form: original bytes verified exactly, patch of the same length). Empty: the
    /// writes race the title's store (see the module notes).
    #[serde(default)]
    pub sites: Vec<MapSite>,
    #[serde(default = "default_hold_ms")]
    pub hold_ms: u64,
    #[serde(default = "default_release_ms")]
    pub release_ms: u64,
    #[serde(default = "default_rewrite_ms")]
    pub rewrite_ms: u64,
    /// Where the entry was measured (run folder or record, date). An entry without it is refused:
    /// no guessed place is ever written.
    pub measured: String,
}

impl MapTitlePress {
    pub fn value_bytes(&self) -> crate::Result<Vec<u8>> {
        parse_hex_bytes(&self.value)
    }

    pub fn mask_bytes(&self) -> crate::Result<Vec<u8>> {
        match &self.mask {
            Some(m) => parse_hex_bytes(m),
            None => self.value_bytes(),
        }
    }

    pub fn check(&self) -> Result<(), String> {
        if !(1..=16).contains(&self.size) {
            return Err("size must be 1..16".into());
        }
        let v = self.value_bytes().map_err(|e| e.0)?;
        let m = self.mask_bytes().map_err(|e| e.0)?;
        if v.len() != self.size || m.len() != self.size {
            return Err("value and mask must have `size` bytes".into());
        }
        if m.iter().all(|b| *b == 0) {
            return Err("the mask (or value) sets no bit: nothing would be pressed".into());
        }
        if v.iter().zip(&m).any(|(v, m)| v & !m != 0) {
            return Err("value has bits outside the mask".into());
        }
        let l = &self.field;
        if l.frame_offset.is_some() || l.va.is_some() == l.signature.is_some() {
            return Err("field needs exactly one of va or signature".into());
        }
        if let Some(va) = &l.va {
            parse_hex_u64(va).map_err(|e| e.0)?;
        }
        if let Some(s) = &l.signature {
            Signature::parse(s).map_err(|e| e.0)?;
        }
        for s in &self.sites {
            match (parse_hex_bytes(&s.original), parse_hex_bytes(&s.patch)) {
                (Ok(a), Ok(b)) if a.len() == b.len() && !a.is_empty() && a != b => {}
                _ => return Err(format!("site {}: patch and original must be different hex of the same length", s.name)),
            }
            if s.va.is_some() == s.signature.is_some() {
                return Err(format!("site {}: needs exactly one of va or signature", s.name));
            }
        }
        if !(16..=2000).contains(&self.hold_ms) || self.release_ms > 2000 || !(1..=100).contains(&self.rewrite_ms) {
            return Err("hold_ms must be 16..2000, release_ms at most 2000, rewrite_ms 1..100".into());
        }
        if self.measured.trim().is_empty() {
            return Err("`measured` must say where the entry was measured: a guessed place is never written".into());
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ memory

/// The memory a press is made in: the started process's ([`GameMemory`]) or a test's.
pub(crate) trait PressMemory: SiteMemory {
    /// Every place `sig` matches in the title image, at most `max`.
    fn find(&self, sig: &Signature, max: usize) -> Vec<u64>;
    /// Run `f` with the process's threads stopped (code writes); an error when they can't be.
    fn paused(&self, f: &mut dyn FnMut()) -> crate::Result<()>;
    /// Itself as site memory (the camera's site patching).
    fn site(&self) -> &dyn SiteMemory;
}

/// The process Bench started, and its title image (base, size) where signatures are looked for.
pub struct GameMemory {
    mem: ProcessMemory,
    image: (u64, u64),
}

impl SiteMemory for GameMemory {
    fn read_bytes(&self, addr: u64, n: usize) -> crate::Result<Vec<u8>> {
        self.mem.read(addr, n)
    }
    fn write_bytes(&self, addr: u64, data: &[u8], code: bool) -> crate::Result<()> {
        self.mem.write(addr, data, code)
    }
}

impl PressMemory for GameMemory {
    fn find(&self, sig: &Signature, max: usize) -> Vec<u64> {
        self.mem.scan_range(self.image.0, self.image.1, sig, max)
    }
    fn paused(&self, f: &mut dyn FnMut()) -> crate::Result<()> {
        let _s = self.mem.suspend()?;
        f();
        Ok(())
    }
    fn site(&self) -> &dyn SiteMemory {
        self
    }
}

// ------------------------------------------------------------------ the press

/// What one press did.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PressReport {
    /// The field's address at this press.
    pub addr: u64,
    /// Writes made while held, and read-backs that showed the press held.
    pub writes: u32,
    pub held_reads: u32,
    pub reads: u32,
    /// Sites patched for the press (all put back when `Ok`).
    pub sites: usize,
    pub held_ms: u64,
}

/// A resolved memory press in one process. Nothing is written until [`TitlePress::press`].
pub struct TitlePress {
    mem: Box<dyn PressMemory>,
    /// The field before `deref` (resolved once) and its hops.
    field_base: u64,
    deref: Vec<i64>,
    add: i64,
    value: Vec<u8>,
    mask: Vec<u8>,
    sites: Vec<Site>,
    hold: Duration,
    release: Duration,
    rewrite: Duration,
    /// Sites may hold their patch (set before the first site write).
    patched: bool,
    /// The field is (or may be) held: its address and its bits before the press.
    held: Option<(u64, Vec<u8>)>,
}

/// `cur` with `value`'s bits under `mask`.
fn merged(cur: &[u8], value: &[u8], mask: &[u8]) -> Vec<u8> {
    cur.iter().zip(value).zip(mask).map(|((c, v), m)| (c & !m) | (v & m)).collect()
}

fn masked_eq(a: &[u8], b: &[u8], mask: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).zip(mask).all(|((x, y), m)| x & m == y & m)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// One place for `sig`: exactly one hit, else why not.
fn unique(mem: &dyn PressMemory, text: &str, what: &str) -> crate::Result<u64> {
    let sig = Signature::parse(text)?;
    match mem.find(&sig, 2).as_slice() {
        [one] => Ok(*one),
        [] => Err(format!("{what}: signature not found in the title image (another game build, or the map is wrong)").into()),
        many => Err(format!("{what}: signature found {} times or more: ambiguous", many.len()).into()),
    }
}

impl TitlePress {
    /// Resolve `m` in the process Bench started (`pid`), its title image at `base`
    /// (`preferred`: the map's preferred base). Reads only.
    pub fn resolve(m: &MapTitlePress, pid: u32, base: u64, preferred: u64) -> crate::Result<TitlePress> {
        let mem = ProcessMemory::open(pid)?;
        let size = image_extent(&mem, base).ok_or_else(|| crate::Error(format!("no title image header at {base:#x}")))?;
        Self::resolve_in(Box::new(GameMemory { mem, image: (base, size) }), m, base, preferred)
    }

    pub(crate) fn resolve_in(mem: Box<dyn PressMemory>, m: &MapTitlePress, base: u64, preferred: u64) -> crate::Result<TitlePress> {
        m.check().map_err(|e| crate::Error(format!("the map's title_press entry: {e}")))?;
        let rebase = |va: &str| -> crate::Result<u64> { Ok(base.wrapping_add(parse_hex_u64(va)?.wrapping_sub(preferred))) };
        let l = &m.field;
        let mut field_base = match (&l.va, &l.signature) {
            (Some(va), _) => rebase(va)?,
            (None, Some(sig)) => unique(mem.as_ref(), sig, "the pad field")?.wrapping_add(l.signature_offset as u64),
            _ => unreachable!("checked"),
        };
        for r in &l.rips {
            let code = mem.read_bytes(field_base, (r[1].max(0) as usize).max(8))?;
            field_base = rip_target(&code, field_base, *r)?;
        }
        let mut sites = vec![];
        for s in &m.sites {
            let addr = match (&s.va, &s.signature) {
                (Some(va), _) => rebase(va)?,
                (None, Some(sig)) => unique(mem.as_ref(), sig, &format!("site {}", s.name))?.wrapping_add(s.signature_offset as u64),
                _ => unreachable!("checked"),
            };
            let site = Site { name: s.name.clone(), addr, original: parse_hex_bytes(&s.original)?, patch: parse_hex_bytes(&s.patch)? };
            let cur = mem.read_bytes(addr, site.original.len())?;
            if cur != site.original {
                return Err(format!("site {}: holds {} where the map says {}: not patching", s.name, hex(&cur), hex(&site.original)).into());
            }
            sites.push(site);
        }
        Ok(TitlePress { mem, field_base, deref: l.deref.clone(), add: l.add, value: m.value_bytes()?, mask: m.mask_bytes()?, sites,
                        hold: Duration::from_millis(m.hold_ms), release: Duration::from_millis(m.release_ms),
                        rewrite: Duration::from_millis(m.rewrite_ms), patched: false, held: None })
    }

    /// The field's address now (its pointer hops read from the process).
    pub fn field_addr(&self) -> crate::Result<u64> {
        let mut a = self.field_base;
        for off in &self.deref {
            let p = self.mem.read_bytes(a, 8)?;
            let ptr = u64::from_le_bytes(p.try_into().map_err(|_| crate::Error("short pointer read".into()))?);
            if ptr == 0 {
                return Err("the pad field's pointer is null (the title has not made its pads yet)".into());
            }
            a = ptr.wrapping_add(*off as u64);
        }
        Ok(a.wrapping_add(self.add as u64))
    }

    /// Whether anything may still be written in the process (sites or the field).
    pub fn dirty(&self) -> bool {
        self.patched || self.held.is_some()
    }

    /// One press of A. `stop` (the run's Stop) ends it early, released and restored. Whatever
    /// happens, nothing stays patched or held when this returns, except where the process no longer
    /// lets Bench write (the error says so).
    pub fn press(&mut self, stop: &AtomicBool) -> Result<PressReport, String> {
        let out = self.press_inner(stop);
        let left = self.finish();
        match (out, left.is_empty()) {
            (Ok(r), true) => Ok(r),
            (Ok(_), false) => Err(format!("pressed, but not everything was put back: {}", left.join("; "))),
            (Err(e), true) => Err(e),
            (Err(e), false) => Err(format!("{e}; and not everything was put back: {}", left.join("; "))),
        }
    }

    fn press_inner(&mut self, stop: &AtomicBool) -> Result<PressReport, String> {
        let size = self.value.len();
        let addr = self.field_addr().map_err(|e| e.0)?;
        let before = self.mem.read_bytes(addr, size).map_err(|e| format!("the pad field could not be read: {e}"))?;
        let strict = !self.sites.is_empty();
        if strict {
            let mut res: crate::Result<()> = Ok(());
            let mut patched = self.patched;
            {
                let (mem, sites) = (&self.mem, &self.sites);
                mem.paused(&mut || { res = patch_sites(mem.site(), sites, &mut patched); }).map_err(|e| format!("the process could not be suspended: {e}"))?;
            }
            self.patched = patched;
            res.map_err(|e| format!("the title's own pad store could not be stopped: {e}"))?;
            if !self.sites.iter().all(|s| self.mem.read_bytes(s.addr, s.patch.len()).is_ok_and(|b| b == s.patch)) {
                return Err("a site did not read back as patched".into());
            }
        }
        // from the first write on, the field is put back by `finish`
        self.held = Some((addr, before.clone()));
        let (mut writes, mut held_reads, mut reads) = (0u32, 0u32, 0u32);
        let t0 = Instant::now();
        loop {
            if stop.load(Ordering::SeqCst) {
                return Err("cancelled".into());
            }
            let cur = self.mem.read_bytes(addr, size).map_err(|e| format!("the pad field could not be read while held (the process may have ended): {e}"))?;
            if !masked_eq(&cur, &self.value, &self.mask) {
                let want = merged(&cur, &self.value, &self.mask);
                self.mem.write_bytes(addr, &want, false).map_err(|e| format!("the write was refused: {e}"))?;
                writes += 1;
            }
            let back = self.mem.read_bytes(addr, size).map_err(|e| format!("the read-back failed: {e}"))?;
            reads += 1;
            if masked_eq(&back, &self.value, &self.mask) {
                held_reads += 1;
            } else if strict {
                // nothing else should write the field while its store is stopped
                return Err(format!("read back {} after writing {} under {}: the map's field or sites are wrong", hex(&back), hex(&self.value), hex(&self.mask)));
            }
            if t0.elapsed() >= self.hold {
                break;
            }
            std::thread::sleep(self.rewrite);
        }
        let held_ms = t0.elapsed().as_millis() as u64;
        // the release: the field's bits before the press, held as long with the store stopped
        let t1 = Instant::now();
        loop {
            let cur = self.mem.read_bytes(addr, size).map_err(|e| format!("the pad field could not be read for the release: {e}"))?;
            let want = merged(&cur, &before, &self.mask);
            if cur != want {
                self.mem.write_bytes(addr, &want, false).map_err(|e| format!("the release write was refused: {e}"))?;
            }
            if !strict || t1.elapsed() >= self.release || stop.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(self.rewrite);
        }
        self.held = None;
        if held_reads == 0 {
            return Err(format!("the title's own store replaced every one of Bench's {writes} writes: the press was never seen held"));
        }
        Ok(PressReport { addr, writes, held_reads, reads, sites: self.sites.len(), held_ms })
    }

    /// Release the field and put every patched site back; every step is tried. Returns what may
    /// still be left (empty: nothing). Run by [`TitlePress::press`] and on drop.
    pub fn finish(&mut self) -> Vec<String> {
        let mut left = vec![];
        if let Some((addr, before)) = self.held.clone() {
            let done = self.mem.read_bytes(addr, before.len()).and_then(|cur| {
                let want = merged(&cur, &before, &self.mask);
                if cur != want { self.mem.write_bytes(addr, &want, false) } else { Ok(()) }
            });
            match done {
                Ok(()) => self.held = None,
                Err(e) => left.push(format!("pad field: {e}")),
            }
        }
        if self.patched {
            let mut errors = vec![];
            let paused = {
                let (mem, sites) = (&self.mem, &self.sites);
                mem.paused(&mut || { errors = unpatch_sites(mem.site(), sites); })
            };
            match paused {
                Err(e) => left.push(format!("sites: the process could not be suspended: {e}")),
                Ok(()) if errors.is_empty() => self.patched = false,
                Ok(()) => left.extend(errors),
            }
        }
        left
    }
}

impl Drop for TitlePress {
    /// Every exit path (errors, early returns, a panic unwinding the run thread) puts the field and
    /// the sites back while the process still exists.
    fn drop(&mut self) {
        if self.dirty() {
            let _ = self.finish();
        }
    }
}

// ------------------------------------------------------------------ the port's input gate

/// A line in the port's play log that says the title takes input now (larp: its pipeline hold has
/// ended, "the title gets its input"); presses wait for it. The log is followed from where it was
/// last read, so a line far into a long log is found without reading it again.
pub struct LogGate {
    path: PathBuf,
    marker: String,
    offset: u64,
    carry: Vec<u8>,
    seen: bool,
    last: Option<Instant>,
}

impl LogGate {
    pub fn new(path: &Path, marker: &str) -> LogGate {
        LogGate { path: path.to_path_buf(), marker: marker.to_string(), offset: 0, carry: vec![], seen: marker.is_empty(), last: None }
    }

    /// Open: the line was seen. The log is read at most twice a second.
    pub fn open(&mut self) -> bool {
        if self.seen || self.last.is_some_and(|l| l.elapsed() < Duration::from_millis(500)) {
            return self.seen;
        }
        self.last = Some(Instant::now());
        self.check()
    }

    /// Read what the log has grown by and look for the line.
    pub fn check(&mut self) -> bool {
        if self.seen {
            return true;
        }
        let Ok(mut f) = std::fs::File::open(&self.path) else { return false };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if len < self.offset {
            // a new log: from its start
            self.offset = 0;
            self.carry.clear();
        }
        if len == self.offset || f.seek(SeekFrom::Start(self.offset)).is_err() {
            return false;
        }
        let mut new = vec![];
        if f.take(len - self.offset).read_to_end(&mut new).is_err() {
            return false;
        }
        self.offset += new.len() as u64;
        let mut hay = std::mem::take(&mut self.carry);
        hay.extend_from_slice(&new);
        let m = self.marker.as_bytes();
        if hay.windows(m.len()).any(|w| w == m) {
            self.seen = true;
            return true;
        }
        let keep = m.len().saturating_sub(1).min(hay.len());
        self.carry = hay[hay.len() - keep..].to_vec();
        false
    }

    pub fn marker(&self) -> &str {
        &self.marker
    }
}

// ------------------------------------------------------------------ measuring the field

/// A byte that tells a held button from rest: the same value in every sample at rest, another
/// same value in every sample while held.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PadCandidate {
    pub offset: usize,
    pub rest: u8,
    pub held: u8,
}

/// The measurement's diff (docs/DESIGN.md, "Bench's own title press"): snapshots of the same range
/// of the title image's writable memory, some at rest and some while A is held through a port's
/// own channel; the bytes that are steady in both and differ between them. Fewer than two samples
/// of either kind give nothing (one sample can't tell a steady byte from a counter).
pub fn pad_candidates(rest: &[Vec<u8>], held: &[Vec<u8>]) -> Vec<PadCandidate> {
    if rest.len() < 2 || held.len() < 2 {
        return vec![];
    }
    let n = rest.iter().chain(held).map(|s| s.len()).min().unwrap_or(0);
    (0..n).filter_map(|i| {
        let r = rest[0][i];
        let h = held[0][i];
        (r != h && rest.iter().all(|s| s[i] == r) && held.iter().all(|s| s[i] == h)).then_some(PadCandidate { offset: i, rest: r, held: h })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    const BASE: u64 = 0x1_4000_0000;

    /// Fake process memory: bytes from BASE; a "title" that stores `title_value` into the field at
    /// every read while its store site holds the original bytes (the per-frame race); blocked
    /// writes; a process that ends after a number of reads.
    #[derive(Clone)]
    struct Fake(Rc<FakeInner>);

    struct FakeInner {
        bytes: RefCell<Vec<u8>>,
        unwritable: RefCell<Vec<u64>>,
        title: Cell<Option<(u64, u8, u64, u8)>>, // field, value it stores, store site, site's original first byte
        reads_left: Cell<Option<u32>>,
        suspend_fails: Cell<bool>,
        paused: Cell<u32>,
    }

    impl Fake {
        fn new() -> Fake {
            Fake(Rc::new(FakeInner { bytes: RefCell::new(vec![0; 0x1000]), unwritable: RefCell::new(vec![]), title: Cell::new(None),
                                     reads_left: Cell::new(None), suspend_fails: Cell::new(false), paused: Cell::new(0) }))
        }
        fn put(&self, a: u64, d: &[u8]) {
            let o = (a - BASE) as usize;
            self.0.bytes.borrow_mut()[o..o + d.len()].copy_from_slice(d);
        }
        fn get(&self, a: u64, n: usize) -> Vec<u8> {
            let o = (a - BASE) as usize;
            self.0.bytes.borrow()[o..o + n].to_vec()
        }
    }

    impl SiteMemory for Fake {
        fn read_bytes(&self, a: u64, n: usize) -> crate::Result<Vec<u8>> {
            if let Some(left) = self.0.reads_left.get() {
                if left == 0 {
                    return Err("the process has ended".into());
                }
                self.0.reads_left.set(Some(left - 1));
            }
            // the title's frame: its store runs while its site is not patched
            if let Some((field, v, site, orig)) = self.0.title.get() {
                if self.get(site, 1)[0] == orig {
                    self.put(field, &[v]);
                }
            }
            if a < BASE || a + n as u64 > BASE + 0x1000 {
                return Err(format!("read at {a:#x} failed").into());
            }
            Ok(self.get(a, n))
        }
        fn write_bytes(&self, a: u64, d: &[u8], _code: bool) -> crate::Result<()> {
            if self.0.unwritable.borrow().contains(&a) || self.0.reads_left.get() == Some(0) {
                return Err(format!("write at {a:#x} failed").into());
            }
            self.put(a, d);
            Ok(())
        }
    }

    impl PressMemory for Fake {
        fn find(&self, sig: &Signature, max: usize) -> Vec<u64> {
            let b = self.0.bytes.borrow();
            crate::camera::find_signature(&b, sig).into_iter().take(max).map(|o| BASE + o as u64).collect()
        }
        fn paused(&self, f: &mut dyn FnMut()) -> crate::Result<()> {
            if self.0.suspend_fails.get() {
                return Err("NtSuspendProcess failed".into());
            }
            self.0.paused.set(self.0.paused.get() + 1);
            f();
            Ok(())
        }
        fn site(&self) -> &dyn SiteMemory {
            self
        }
    }

    const FIELD: u64 = BASE + 0x800;
    const SITE: u64 = BASE + 0x100;

    fn entry(sites: bool) -> MapTitlePress {
        let mut j = serde_json::json!({"field": {"va": format!("{:#x}", FIELD)}, "size": 1, "value": "04",
                                       "hold_ms": 20, "release_ms": 20, "rewrite_ms": 1, "measured": "test"});
        if sites {
            j["sites"] = serde_json::json!([{"name": "store", "va": format!("{:#x}", SITE), "original": "8805", "patch": "9090"}]);
        }
        serde_json::from_value(j).unwrap()
    }

    fn resolve(f: &Fake, m: &MapTitlePress) -> crate::Result<TitlePress> {
        TitlePress::resolve_in(Box::new(f.clone()), m, BASE, BASE)
    }

    #[test]
    fn an_entry_without_evidence_or_with_a_bad_shape_is_refused() {
        assert!(entry(true).check().is_ok());
        let mut m = entry(false);
        m.measured = " ".into();
        assert!(m.check().unwrap_err().contains("measured"));
        let mut m = entry(false);
        m.value = "00".into();
        assert!(m.check().is_err(), "a value that presses nothing");
        let mut m = entry(false);
        m.mask = Some("01".into());
        assert!(m.check().is_err(), "a value outside its mask");
        let mut m = entry(false);
        m.field.signature = Some("aa bb".into());
        assert!(m.check().is_err(), "both va and signature");
        let mut m = entry(true);
        m.sites[0].patch = "8805".into();
        assert!(m.check().is_err(), "a patch equal to the original");
        let mut m = entry(false);
        m.hold_ms = 5000;
        assert!(m.check().is_err());
    }

    #[test]
    fn a_signature_must_match_exactly_once() {
        let f = Fake::new();
        let mut m = entry(false);
        m.field = MapLocator { signature: Some("de ad be ef".into()), signature_offset: 4, ..Default::default() };
        // missing
        let e = resolve(&f, &m).err().unwrap().0;
        assert!(e.contains("not found"), "{e}");
        // unique
        f.put(BASE + 0x200, &[0xde, 0xad, 0xbe, 0xef]);
        assert_eq!(resolve(&f, &m).unwrap().field_addr().unwrap(), BASE + 0x204);
        // duplicated
        f.put(BASE + 0x300, &[0xde, 0xad, 0xbe, 0xef]);
        let e = resolve(&f, &m).err().unwrap().0;
        assert!(e.contains("ambiguous"), "{e}");
        assert!(f.get(BASE, 0x1000).iter().filter(|b| **b != 0).count() == 8, "resolving writes nothing");
    }

    #[test]
    fn a_site_that_does_not_hold_its_original_bytes_refuses_the_press() {
        let f = Fake::new();
        f.put(SITE, &[0x48, 0x89]);
        let e = resolve(&f, &entry(true)).err().unwrap().0;
        assert!(e.contains("not patching"), "{e}");
        assert_eq!(f.get(SITE, 2), vec![0x48, 0x89]);
    }

    #[test]
    fn the_deterministic_press_holds_releases_and_restores() {
        let f = Fake::new();
        f.put(SITE, &[0x88, 0x05]);
        f.put(FIELD, &[0x10]);
        // the title stores 0x10 (another button) at every frame while its store is in place
        f.0.title.set(Some((FIELD, 0x10, SITE, 0x88)));
        let mut p = resolve(&f, &entry(true)).unwrap();
        let r = p.press(&AtomicBool::new(false)).unwrap();
        assert!(r.held_reads >= 1 && r.held_reads == r.reads, "every read-back held with the store stopped: {r:?}");
        assert_eq!(r.sites, 1);
        assert_eq!(f.get(SITE, 2), vec![0x88, 0x05], "the store site is put back");
        assert_eq!(f.get(FIELD, 1), vec![0x10], "the field holds the title's own bits again");
        assert!(!p.dirty());
        assert_eq!(f.0.paused.get(), 2, "the process is suspended for the patch and for the restore");
    }

    #[test]
    fn the_racy_press_counts_only_a_press_seen_held() {
        let f = Fake::new();
        f.put(SITE, &[0x88, 0x05]);
        // no sites in the map: the title's store wins at every read, so the press is never seen held
        f.0.title.set(Some((FIELD, 0x00, SITE, 0x88)));
        let mut p = resolve(&f, &entry(false)).unwrap();
        let e = p.press(&AtomicBool::new(false)).unwrap_err();
        assert!(e.contains("never seen held"), "{e}");
        assert_eq!(f.get(FIELD, 1), vec![0x00]);
        assert!(!p.dirty());
        // a title that does not overwrite between frames: held
        f.0.title.set(None);
        let r = p.press(&AtomicBool::new(false)).unwrap();
        assert!(r.held_reads > 0);
        assert_eq!(f.get(FIELD, 1), vec![0x00], "released to the bits before");
    }

    #[test]
    fn the_other_bits_of_the_field_are_kept() {
        let f = Fake::new();
        f.put(SITE, &[0x88, 0x05]);
        f.put(FIELD, &[0xa1]);
        let mut p = resolve(&f, &entry(true)).unwrap();
        p.press(&AtomicBool::new(false)).unwrap();
        assert_eq!(f.get(FIELD, 1), vec![0xa1]);
    }

    #[test]
    fn a_refused_write_leaves_nothing_patched() {
        let f = Fake::new();
        f.put(SITE, &[0x88, 0x05]);
        f.0.unwritable.borrow_mut().push(FIELD);
        let mut p = resolve(&f, &entry(true)).unwrap();
        let e = p.press(&AtomicBool::new(false)).unwrap_err();
        assert!(e.contains("refused"), "{e}");
        assert_eq!(f.get(SITE, 2), vec![0x88, 0x05], "the site is put back after the refused field write");
        assert!(!p.dirty());
        // a site that can't be written: nothing held, nothing left
        let g = Fake::new();
        g.put(SITE, &[0x88, 0x05]);
        g.0.unwritable.borrow_mut().push(SITE);
        let mut p = resolve(&g, &entry(true)).unwrap();
        assert!(p.press(&AtomicBool::new(false)).is_err());
        assert_eq!(g.get(FIELD, 1), vec![0]);
        assert_eq!(g.get(SITE, 2), vec![0x88, 0x05]);
    }

    #[test]
    fn a_process_that_cannot_be_suspended_is_not_patched() {
        let f = Fake::new();
        f.put(SITE, &[0x88, 0x05]);
        f.0.suspend_fails.set(true);
        let mut p = resolve(&f, &entry(true)).unwrap();
        let e = p.press(&AtomicBool::new(false)).unwrap_err();
        assert!(e.contains("suspended"), "{e}");
        assert_eq!(f.get(SITE, 2), vec![0x88, 0x05]);
        assert_eq!(f.get(FIELD, 1), vec![0]);
        assert!(!p.dirty());
    }

    #[test]
    fn a_read_back_mismatch_with_the_store_stopped_is_an_error_and_restored() {
        let f = Fake::new();
        f.put(SITE, &[0x88, 0x05]);
        // another store the map does not name keeps writing the field
        f.0.title.set(Some((FIELD, 0x00, BASE + 0x10, 0x00)));
        let mut p = resolve(&f, &entry(true)).unwrap();
        let e = p.press(&AtomicBool::new(false)).unwrap_err();
        assert!(e.contains("read back"), "{e}");
        assert_eq!(f.get(SITE, 2), vec![0x88, 0x05]);
        assert!(!p.dirty());
    }

    #[test]
    fn cancel_releases_and_restores() {
        let f = Fake::new();
        f.put(SITE, &[0x88, 0x05]);
        let mut p = resolve(&f, &entry(true)).unwrap();
        let e = p.press(&AtomicBool::new(true)).unwrap_err();
        assert_eq!(e, "cancelled");
        assert_eq!(f.get(SITE, 2), vec![0x88, 0x05]);
        assert_eq!(f.get(FIELD, 1), vec![0]);
    }

    #[test]
    fn a_process_that_ends_mid_press_is_said_so() {
        let f = Fake::new();
        f.put(SITE, &[0x88, 0x05]);
        let mut p = resolve(&f, &entry(true)).unwrap();
        // field read, two site reads (patch check), one read in the hold, then gone
        f.0.reads_left.set(Some(5));
        let e = p.press(&AtomicBool::new(false)).unwrap_err();
        assert!(e.contains("not everything was put back"), "{e}");
        // nothing more to do once the process is gone; a later finish (drop) tries again harmlessly
        f.0.reads_left.set(None);
        assert!(p.finish().is_empty());
        assert_eq!(f.get(SITE, 2), vec![0x88, 0x05]);
        assert_eq!(f.get(FIELD, 1), vec![0]);
    }

    #[test]
    fn drop_puts_everything_back() {
        let f = Fake::new();
        f.put(SITE, &[0x88, 0x05]);
        {
            let mut p = resolve(&f, &entry(true)).unwrap();
            // as if a press were cut off half way (a panic between the writes)
            let mut patched = false;
            patch_sites(&f, &p.sites, &mut patched).unwrap();
            p.patched = patched;
            f.put(FIELD, &[0x04]);
            p.held = Some((FIELD, vec![0]));
            assert_eq!(f.get(SITE, 2), vec![0x90, 0x90]);
        }
        assert_eq!(f.get(SITE, 2), vec![0x88, 0x05]);
        assert_eq!(f.get(FIELD, 1), vec![0]);
    }

    #[test]
    fn a_field_behind_a_pointer_is_followed_at_each_press() {
        let f = Fake::new();
        let mut m = entry(false);
        m.field.deref = vec![0x10];
        // null pointer: said so, nothing written
        let mut p = resolve(&f, &m).unwrap();
        assert!(p.press(&AtomicBool::new(false)).unwrap_err().contains("null"));
        f.put(FIELD, &(BASE + 0x900).to_le_bytes());
        let r = p.press(&AtomicBool::new(false)).unwrap();
        assert_eq!(r.addr, BASE + 0x910);
    }

    #[test]
    fn the_log_gate_finds_its_line_across_reads() {
        let d = std::env::temp_dir().join(format!("gtavi-bench-loggate-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        let p = d.join("stdout.txt");
        let marker = "the title gets its input";
        std::fs::write(&p, "a line\npipelines: every queued one is made, the title ").unwrap();
        let mut g = LogGate::new(&p, marker);
        assert!(!g.check());
        use std::io::Write;
        std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b"gets its input made=5\n").unwrap();
        assert!(g.check(), "a line split across two reads is found");
        assert!(g.open());
        assert!(LogGate::new(&d.join("missing.txt"), "").open(), "no marker: open at once");
        assert!(!LogGate::new(&d.join("missing.txt"), marker).check());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn pad_candidates_need_steady_bytes_in_both_states() {
        let rest = vec![vec![0, 7, 1, 9], vec![0, 8, 1, 9]];
        let held = vec![vec![4, 9, 1, 9], vec![4, 10, 1, 9]];
        assert_eq!(pad_candidates(&rest, &held), vec![PadCandidate { offset: 0, rest: 0, held: 4 }]);
        assert!(pad_candidates(&rest[..1], &held).is_empty(), "one sample tells nothing");
    }
}
