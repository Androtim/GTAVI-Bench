// SPDX-License-Identifier: GPL-3.0-or-later
//! System specs for the report: hardware and OS facts, never user names, host names or serial
//! numbers. Sources: Win32 calls, the registry (read-only) and Windows' own CIM classes through a
//! read-only, windowless PowerShell query. Every field is a value or None; `unavailable` lists what
//! could not be read. Nothing here changes the system.

use std::path::Path;

use serde::{Deserialize, Serialize};
use windows::Win32::System::Registry::{RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_ANY};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

use crate::util::{from_wide, pcwstr, run_hidden, wide};

const GIB: f64 = (1u64 << 30) as f64;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct MemoryStatus {
    pub total_phys: u64,
    pub avail_phys: u64,
    pub commit_limit: u64,
    pub commit_avail: u64,
    pub load_pct: u32,
}

pub fn memory_status() -> Option<MemoryStatus> {
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut m) }.ok()?;
    Some(MemoryStatus {
        total_phys: m.ullTotalPhys,
        avail_phys: m.ullAvailPhys,
        commit_limit: m.ullTotalPageFile,
        commit_avail: m.ullAvailPageFile,
        load_pct: m.dwMemoryLoad,
    })
}

/// A registry value: REG_SZ/EXPAND_SZ as text, DWORD/QWORD as numbers, binary as bytes.
#[derive(Debug, Clone, PartialEq)]
pub enum RegValue {
    Text(String),
    Number(u64),
    Bytes(Vec<u8>),
}

pub fn reg_value(root: HKEY, key: &str, name: &str) -> Option<RegValue> {
    let (k, n) = (wide(key), wide(name));
    let mut ty = windows::Win32::System::Registry::REG_VALUE_TYPE::default();
    let mut size: u32 = 0;
    unsafe { RegGetValueW(root, pcwstr(&k), pcwstr(&n), RRF_RT_ANY, Some(&mut ty), None, Some(&mut size)) }.ok().ok()?;
    let mut buf = vec![0u8; size as usize + 2];
    let mut size2 = buf.len() as u32;
    unsafe { RegGetValueW(root, pcwstr(&k), pcwstr(&n), RRF_RT_ANY, Some(&mut ty), Some(buf.as_mut_ptr() as *mut _), Some(&mut size2)) }
        .ok()
        .ok()?;
    buf.truncate(size2 as usize);
    match ty.0 {
        1 | 2 => {
            let w: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            Some(RegValue::Text(from_wide(&w)))
        }
        4 if buf.len() >= 4 => Some(RegValue::Number(u32::from_le_bytes(buf[..4].try_into().ok()?) as u64)),
        11 if buf.len() >= 8 => Some(RegValue::Number(u64::from_le_bytes(buf[..8].try_into().ok()?))),
        _ => Some(RegValue::Bytes(buf)),
    }
}

fn reg_text(root: HKEY, key: &str, name: &str) -> Option<String> {
    match reg_value(root, key, name)? {
        RegValue::Text(s) => Some(s),
        _ => None,
    }
}

fn reg_num(root: HKEY, key: &str, name: &str) -> Option<u64> {
    match reg_value(root, key, name)? {
        RegValue::Number(n) => Some(n),
        RegValue::Bytes(b) if b.len() >= 8 => Some(u64::from_le_bytes(b[..8].try_into().ok()?)),
        _ => None,
    }
}

/// Runs a read-only CIM query in a windowless PowerShell; returns the rows.
pub fn powershell_json(script: &str) -> Option<Vec<serde_json::Value>> {
    let cmd = format!("{script} | ConvertTo-Json -Depth 4 -Compress");
    let (code, out) = run_hidden("powershell", &["-NoProfile", "-NonInteractive", "-Command", &cmd], std::time::Duration::from_secs(20))?;
    if code != 0 || out.trim().is_empty() {
        return None;
    }
    match serde_json::from_str::<serde_json::Value>(out.trim()).ok()? {
        serde_json::Value::Array(a) => Some(a),
        v => Some(vec![v]),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Cpu {
    pub model: Option<String>,
    pub cores: Option<u32>,
    pub threads: Option<u32>,
    pub base_mhz: Option<u32>,
    pub max_mhz: Option<u32>,
}

pub fn cpu(use_cim: bool) -> Cpu {
    let key = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
    let mut c = Cpu {
        model: reg_text(HKEY_LOCAL_MACHINE, key, "ProcessorNameString").map(|s| s.trim().to_string()),
        threads: std::thread::available_parallelism().ok().map(|n| n.get() as u32),
        base_mhz: reg_num(HKEY_LOCAL_MACHINE, key, "~MHz").map(|n| n as u32),
        ..Default::default()
    };
    if use_cim {
        if let Some(rows) = powershell_json("Get-CimInstance Win32_Processor | Select-Object NumberOfCores,MaxClockSpeed") {
            let cores: u64 = rows.iter().filter_map(|r| r["NumberOfCores"].as_u64()).sum();
            c.cores = (cores > 0).then_some(cores as u32);
            c.max_mhz = rows.iter().filter_map(|r| r["MaxClockSpeed"].as_u64()).max().map(|v| v as u32);
        }
    }
    c
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Gpu {
    pub model: String,
    pub vram_mib: Option<u64>,
    pub driver_version: Option<String>,
}

/// Display adapters from the registry's display class (model, VRAM, driver version), deduplicated by model.
pub fn gpus() -> Vec<Gpu> {
    use windows::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, KEY_READ};
    let base = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let mut out: Vec<Gpu> = Vec::new();
    let wb = wide(base);
    let mut hk = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, pcwstr(&wb), None, KEY_READ, &mut hk) }.is_err() {
        return out;
    }
    let mut i = 0u32;
    loop {
        let mut name = [0u16; 256];
        let mut len = name.len() as u32;
        let r = unsafe { RegEnumKeyExW(hk, i, Some(windows::core::PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None) };
        if r.is_err() {
            break;
        }
        i += 1;
        let sub = from_wide(&name);
        if !sub.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let path = format!("{base}\\{sub}");
        let Some(desc) = reg_text(HKEY_LOCAL_MACHINE, &path, "DriverDesc") else { continue };
        let vram = reg_num(HKEY_LOCAL_MACHINE, &path, "HardwareInformation.qwMemorySize").filter(|v| *v > 0);
        if out.iter().any(|g| g.model == desc) {
            continue;
        }
        out.push(Gpu { model: desc, vram_mib: vram.map(|v| v >> 20), driver_version: reg_text(HKEY_LOCAL_MACHINE, &path, "DriverVersion") });
    }
    unsafe {
        let _ = RegCloseKey(hk);
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Ram {
    pub total_gib: Option<f64>,
    pub modules: Option<u32>,
    pub speed_mts: Option<u64>,
    pub configured_speed_mts: Option<u64>,
}

/// Total, speed and module count (no serial or part numbers).
pub fn ram(use_cim: bool) -> Ram {
    let mut r = Ram { total_gib: memory_status().map(|m| (m.total_phys as f64 / GIB * 100.0).round() / 100.0), ..Default::default() };
    if use_cim {
        if let Some(rows) = powershell_json("Get-CimInstance Win32_PhysicalMemory | Select-Object Capacity,Speed,ConfiguredClockSpeed") {
            r.modules = Some(rows.len() as u32);
            r.speed_mts = rows.iter().filter_map(|x| x["Speed"].as_u64()).max().filter(|v| *v > 0);
            r.configured_speed_mts = rows.iter().filter_map(|x| x["ConfiguredClockSpeed"].as_u64()).max().filter(|v| *v > 0);
        }
    }
    r
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Storage {
    pub status: String,
    pub volume_free_gib: Option<f64>,
    pub volume_total_gib: Option<f64>,
    pub model: Option<String>,
    pub media: Option<String>,
    pub bus: Option<String>,
}

/// Free space of the volume holding `path`; with `use_cim`, the physical disk's model, media and bus.
pub fn storage_for(path: Option<&Path>, use_cim: bool) -> Storage {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let Some(p) = path else { return Storage { status: "not_measured".into(), ..Default::default() } };
    let mut p = p.to_path_buf();
    while !p.exists() {
        match p.parent() {
            Some(q) if q != p => p = q.to_path_buf(),
            _ => break,
        }
    }
    let mut s = Storage { status: "measured".into(), ..Default::default() };
    let w = crate::util::wide_os(p.as_os_str());
    let (mut free, mut total) = (0u64, 0u64);
    if unsafe { GetDiskFreeSpaceExW(pcwstr(&w), Some(&mut free), Some(&mut total), None) }.is_ok() {
        s.volume_free_gib = Some((free as f64 / GIB * 10.0).round() / 10.0);
        s.volume_total_gib = Some((total as f64 / GIB * 10.0).round() / 10.0);
    }
    let drive = p.to_string_lossy().chars().next().filter(|c| c.is_ascii_alphabetic() && p.to_string_lossy().get(1..2) == Some(":"));
    if let (true, Some(d)) = (use_cim, drive) {
        let q = format!(
            "Get-Partition -DriveLetter {d} | Get-Disk | ForEach-Object {{ $n=$_.Number; Get-PhysicalDisk | Where-Object {{ $_.DeviceId -eq \"$n\" }} }} | Select-Object FriendlyName,MediaType,BusType"
        );
        if let Some(rows) = powershell_json(&q) {
            if let Some(r) = rows.first() {
                s.model = r["FriendlyName"].as_str().map(|x| x.to_string());
                s.media = r["MediaType"].as_u64().map(|m| match m { 0 => "unspecified".into(), 3 => "HDD".into(), 4 => "SSD".into(), 5 => "SCM".into(), o => o.to_string() });
                s.bus = r["BusType"].as_u64().map(|b| match b { 17 => "NVMe".into(), 11 => "SATA".into(), 7 => "USB".into(), 8 => "RAID".into(), 10 => "SAS".into(), o => o.to_string() });
            }
        }
    }
    s
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Display {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub refresh_hz: Option<u32>,
}

/// Primary display mode (EnumDisplaySettings; no window is created).
pub fn display() -> Display {
    use windows::Win32::Graphics::Gdi::{EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS};
    let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
    if unsafe { EnumDisplaySettingsW(windows::core::PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut dm) }.as_bool() {
        Display { width: Some(dm.dmPelsWidth), height: Some(dm.dmPelsHeight), refresh_hz: Some(dm.dmDisplayFrequency) }
    } else {
        Display::default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Toggles {
    pub hags: Option<bool>,
    pub game_mode: Option<bool>,
    pub vbs_running: Option<bool>,
    pub hvci_running: Option<bool>,
    pub power_plan: Option<String>,
    pub page_file_mib: Option<u64>,
    /// Not readable through standard Windows interfaces; always None.
    pub resizable_bar: Option<bool>,
}

pub fn toggles(use_cim: bool) -> Toggles {
    let mut t = Toggles {
        hags: reg_num(HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers", "HwSchMode").map(|v| v == 2),
        game_mode: Some(reg_num(HKEY_CURRENT_USER, r"Software\Microsoft\GameBar", "AutoGameModeEnabled").map(|v| v != 0).unwrap_or(true)),
        ..Default::default()
    };
    if let Some((0, out)) = run_hidden("powercfg", &["/getactivescheme"], std::time::Duration::from_secs(10)) {
        if let Some((_, rest)) = out.rsplit_once('(') {
            t.power_plan = rest.split(')').next().map(|s| s.trim().to_string());
        }
    }
    if let Some(m) = memory_status() {
        t.page_file_mib = Some(m.commit_limit.saturating_sub(m.total_phys) >> 20);
    }
    if use_cim {
        if let Some(rows) = powershell_json(
            "Get-CimInstance -Namespace root/Microsoft/Windows/DeviceGuard -ClassName Win32_DeviceGuard | Select-Object SecurityServicesRunning,VirtualizationBasedSecurityStatus",
        ) {
            if let Some(r) = rows.first() {
                t.vbs_running = Some(r["VirtualizationBasedSecurityStatus"].as_u64() == Some(2));
                t.hvci_running = Some(r["SecurityServicesRunning"].as_array().map(|a| a.iter().any(|v| v.as_u64() == Some(2))).unwrap_or(false));
            }
        }
    }
    t
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OsInfo {
    pub name: Option<String>,
    pub release: Option<String>,
    pub build: Option<String>,
}

pub fn os_info() -> OsInfo {
    let k = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let mut name = reg_text(HKEY_LOCAL_MACHINE, k, "ProductName");
    let build = reg_text(HKEY_LOCAL_MACHINE, k, "CurrentBuildNumber");
    let ubr = reg_num(HKEY_LOCAL_MACHINE, k, "UBR");
    if let (Some(b), Some(n)) = (&build, &name) {
        if b.parse::<u32>().unwrap_or(0) >= 22000 && n.contains("Windows 10") {
            name = Some(n.replace("Windows 10", "Windows 11")); // ProductName was never updated for 11
        }
    }
    OsInfo {
        name,
        release: reg_text(HKEY_LOCAL_MACHINE, k, "DisplayVersion"),
        build: build.map(|b| match ubr { Some(u) => format!("{b}.{u}"), None => b }),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StoragePair {
    pub game: Storage,
    pub cache: Storage,
}

/// The report's `system` section.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SystemSpecs {
    pub status: String,
    pub os: OsInfo,
    pub cpu: Cpu,
    pub ram: Ram,
    pub gpus: Vec<Gpu>,
    pub display: Display,
    pub toggles: Toggles,
    pub storage: StoragePair,
    pub unavailable: Vec<String>,
    pub sources: std::collections::BTreeMap<String, String>,
}

/// Collect everything. `use_cim` runs the read-only PowerShell CIM queries (a few seconds).
pub fn collect(game_dir: Option<&Path>, cache_dir: Option<&Path>, use_cim: bool) -> SystemSpecs {
    let mut s = SystemSpecs {
        status: "measured".into(),
        os: os_info(),
        cpu: cpu(use_cim),
        ram: ram(use_cim),
        gpus: gpus(),
        display: display(),
        toggles: toggles(use_cim),
        storage: StoragePair { game: storage_for(game_dir, use_cim), cache: storage_for(cache_dir, use_cim) },
        ..Default::default()
    };
    for (group, v) in [
        ("cpu", serde_json::to_value(&s.cpu)),
        ("ram", serde_json::to_value(&s.ram)),
        ("display", serde_json::to_value(&s.display)),
        ("toggles", serde_json::to_value(&s.toggles)),
        ("os", serde_json::to_value(&s.os)),
    ] {
        if let Ok(serde_json::Value::Object(m)) = v {
            for (k, v) in m {
                if v.is_null() {
                    s.unavailable.push(format!("{group}.{k}"));
                }
            }
        }
    }
    for (k, v) in [
        ("cpu", "registry CentralProcessor"),
        ("gpus", "registry display class"),
        ("ram", "GlobalMemoryStatusEx; CIM Win32_PhysicalMemory"),
        ("storage", "GetDiskFreeSpaceEx; CIM Get-PhysicalDisk"),
        ("display", "EnumDisplaySettings"),
        ("toggles", "registry GraphicsDrivers/GameBar; powercfg; CIM Win32_DeviceGuard"),
        ("resizable_bar", "not readable through standard Windows interfaces"),
    ] {
        s.sources.insert(k.into(), v.into());
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_specs_without_cim() {
        let m = memory_status().unwrap();
        assert!(m.total_phys > 0 && m.avail_phys <= m.total_phys);
        let s = collect(Some(Path::new("C:\\")), None, false);
        assert!(s.cpu.threads.unwrap() >= 1);
        assert!(s.os.build.is_some());
        assert_eq!(s.storage.game.status, "measured");
        assert!(s.storage.game.volume_total_gib.unwrap() > 0.0);
        assert_eq!(s.storage.cache.status, "not_measured");
        let j = serde_json::to_string(&s).unwrap();
        // no host name or user name may leak into the report
        if let Ok(user) = std::env::var("USERNAME") {
            assert!(!j.contains(&user) || user.len() < 3);
        }
        if let Ok(host) = std::env::var("COMPUTERNAME") {
            assert!(!j.contains(&host));
        }
    }
}
