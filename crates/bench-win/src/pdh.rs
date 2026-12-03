// SPDX-License-Identifier: GPL-3.0-or-later
//! Performance counters through PDH, with English (locale-independent) counter paths. A path with
//! a `*` instance reads as {instance: value} (values of equal instance names are summed).

use std::collections::BTreeMap;

use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhGetFormattedCounterValue,
    PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
};

use crate::util::{pcwstr, wide};

/// One counter reading.
#[derive(Debug, Clone, PartialEq)]
pub enum Reading {
    Single(Option<f64>),
    Instances(BTreeMap<String, f64>),
}

impl Reading {
    pub fn single(&self) -> Option<f64> {
        match self {
            Reading::Single(v) => *v,
            Reading::Instances(_) => None,
        }
    }
    pub fn instances(&self) -> BTreeMap<String, f64> {
        match self {
            Reading::Instances(m) => m.clone(),
            Reading::Single(_) => BTreeMap::new(),
        }
    }
}

pub struct Pdh {
    q: PDH_HQUERY,
    counters: Vec<(String, PDH_HCOUNTER)>,
}

// PDH query handles may be used from any one thread at a time.
unsafe impl Send for Pdh {}

const PDH_CSTATUS_VALID_DATA: u32 = 0;
const PDH_CSTATUS_NEW_DATA: u32 = 1;
const PDH_MORE_DATA: u32 = 0x8000_07D2;

impl Pdh {
    /// Opens a query with the given paths; paths PDH does not know are skipped (see [`Pdh::paths`]).
    pub fn new(paths: &[&str]) -> crate::Result<Pdh> {
        let mut q = PDH_HQUERY::default();
        let st = unsafe { windows::Win32::System::Performance::PdhOpenQueryW(windows::core::PCWSTR::null(), 0, &mut q) };
        if st != 0 {
            return Err(format!("PdhOpenQuery failed: {st:#x}").into());
        }
        let mut counters = Vec::new();
        for p in paths {
            let w = wide(p);
            let mut h = PDH_HCOUNTER::default();
            if unsafe { PdhAddEnglishCounterW(q, pcwstr(&w), 0, &mut h) } == 0 {
                counters.push((p.to_string(), h));
            }
        }
        unsafe {
            PdhCollectQueryData(q);
        }
        Ok(Pdh { q, counters })
    }

    /// The paths that were accepted.
    pub fn paths(&self) -> Vec<String> {
        self.counters.iter().map(|c| c.0.clone()).collect()
    }

    /// Collect and read every counter (rates need two collections: the first is made by `new`).
    pub fn read(&self) -> BTreeMap<String, Reading> {
        unsafe {
            PdhCollectQueryData(self.q);
        }
        let mut out = BTreeMap::new();
        for (p, h) in &self.counters {
            if p.contains('*') {
                out.insert(p.clone(), Reading::Instances(read_array(*h)));
            } else {
                let mut v = PDH_FMT_COUNTERVALUE::default();
                let ok = unsafe { PdhGetFormattedCounterValue(*h, PDH_FMT_DOUBLE, None, &mut v) } == 0;
                let val = if ok && (v.CStatus == PDH_CSTATUS_VALID_DATA || v.CStatus == PDH_CSTATUS_NEW_DATA) {
                    Some(unsafe { v.Anonymous.doubleValue })
                } else {
                    None
                };
                out.insert(p.clone(), Reading::Single(val));
            }
        }
        out
    }
}

fn read_array(h: PDH_HCOUNTER) -> BTreeMap<String, f64> {
    let mut vals = BTreeMap::new();
    let mut size: u32 = 0;
    let mut count: u32 = 0;
    let st = unsafe { PdhGetFormattedCounterArrayW(h, PDH_FMT_DOUBLE, &mut size, &mut count, None) };
    if (st != PDH_MORE_DATA && st != 0) || size == 0 {
        return vals;
    }
    // u64 backing keeps the item array aligned
    let mut buf = vec![0u64; (size as usize).div_ceil(8) + 1];
    let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
    if unsafe { PdhGetFormattedCounterArrayW(h, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) } != 0 {
        return vals;
    }
    for i in 0..count as usize {
        let it = unsafe { &*items.add(i) };
        if it.FmtValue.CStatus == PDH_CSTATUS_VALID_DATA || it.FmtValue.CStatus == PDH_CSTATUS_NEW_DATA {
            let name = unsafe { it.szName.to_string() }.unwrap_or_default();
            *vals.entry(name).or_insert(0.0) += unsafe { it.FmtValue.Anonymous.doubleValue };
        }
    }
    vals
}

impl Drop for Pdh {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.q);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_cpu_counter() {
        let p = Pdh::new(&[r"\Processor(_Total)\% Processor Time", r"\Processor(*)\% Processor Time", r"\No Such(*)\X"]).unwrap();
        assert_eq!(p.paths().len(), 2);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let r = p.read();
        assert!(r[r"\Processor(_Total)\% Processor Time"].single().is_some());
        assert!(!r[r"\Processor(*)\% Processor Time"].instances().is_empty());
    }
}
