// SPDX-License-Identifier: GPL-3.0-or-later
//! NVIDIA's driver profiles (DRS), read only: the shader heap a program gets (driver setting
//! `0x001ABC0F`, the address space the driver reserves for compiled shaders; 512 MB for Direct3D 12
//! when nothing sets it). larp's authors advise 1024 MB against "device lost" crashes; Bench warns
//! before Run when a port's profile asks for it (`[launch] nv_shader_heap_min_mb`).
//!
//! Bench never changes a driver setting: this module calls only NVAPI's read functions
//! (Initialize, DRS_CreateSession, DRS_LoadSettings, DRS_FindApplicationByName,
//! DRS_GetCurrentGlobalProfile, DRS_GetSetting, DRS_DestroySession), through the driver's own
//! `nvapi64.dll` from System32. The function numbers and structure layouts are NVIDIA's public
//! `nvapi_interface.h` and `nvapi.h` (github.com/NVIDIA/nvapi).

use std::ffi::c_void;
use std::sync::Mutex;

/// The driver setting: the shader heap's size in bytes (a DWORD).
pub const SHADER_HEAP_SETTING: u32 = 0x001A_BC0F;
/// What the driver reserves for Direct3D 12 when nothing sets it (NVIDIA Profile Inspector's
/// `CustomSettingNames.xml`: DEFAULT_DX12, 512 MB).
pub const DX12_DEFAULT_MB: u32 = 512;

/// Where the value a program gets comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeapSource {
    /// Set in the driver profile that holds the program's executable name.
    Application,
    /// Set in the global profile (every program without its own value).
    Global,
    /// Not set anywhere: the driver's default.
    Unset,
}

/// The shader heap a program of this executable name gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeapRead {
    /// The value in bytes; None when unset (the driver's default).
    pub bytes: Option<u32>,
    pub source: HeapSource,
    /// The executable name was found in a driver profile.
    pub exe_in_profile: bool,
}

impl HeapRead {
    /// The size in MB a Direct3D 12 program gets: the value set, else the driver's default. A
    /// value of 0 is "the driver picks", the default too.
    pub fn effective_mb(&self) -> u32 {
        match self.bytes {
            Some(b) if b > 0 => b / (1024 * 1024),
            _ => DX12_DEFAULT_MB,
        }
    }
}

// NVAPI's function numbers (nvapi_interface.h). Read functions only.
const INITIALIZE: u32 = 0x0150_E828;
const DRS_CREATE_SESSION: u32 = 0x0694_D52E;
const DRS_DESTROY_SESSION: u32 = 0xDAD9_CFF8;
const DRS_LOAD_SETTINGS: u32 = 0x375D_BD6B;
const DRS_FIND_APPLICATION_BY_NAME: u32 = 0xEEE5_66B2;
const DRS_GET_CURRENT_GLOBAL_PROFILE: u32 = 0x617B_FF9F;
const DRS_GET_SETTING: u32 = 0x73BF_8338;

// NVAPI's status codes (nvapi_lite_common.h).
const OK: i32 = 0;
const SETTING_NOT_FOUND: i32 = -160;
const EXECUTABLE_NOT_FOUND: i32 = -166;

// Structure sizes (nvapi.h, pack 4): NVDRS_SETTING_V1 and NVDRS_APPLICATION_V4.
const UNICODE_BYTES: usize = 2048 * 2;
const SETTING_V1_SIZE: usize = 4 + UNICODE_BYTES + 5 * 4 + 2 * (4 + 4096);
const APPLICATION_V4_SIZE: usize = 4 + 4 + 4 * UNICODE_BYTES + 4 + UNICODE_BYTES;
// NVDRS_SETTING_V1 fields: settingId after the name, the current value after both unions' start
const SETTING_ID_AT: usize = 4 + UNICODE_BYTES;
const SETTING_TYPE_AT: usize = SETTING_ID_AT + 4;
const SETTING_LOCATION_AT: usize = SETTING_ID_AT + 8;
const SETTING_CURRENT_AT: usize = SETTING_ID_AT + 20 + (4 + 4096);
const SETTING_TYPE_DWORD: u32 = 0;
const LOCATION_CURRENT_PROFILE: u32 = 0;
const LOCATION_GLOBAL_PROFILE: u32 = 1;

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;

type Session = *mut c_void;
type ProfileHandle = *mut c_void;

/// One read at a time (the launcher asks for the plan's warnings often, from several threads).
static LOCK: Mutex<()> = Mutex::new(());

fn version(size: usize, v: u32) -> u32 {
    size as u32 | (v << 16)
}

fn u32_at(buf: &[u32], byte: usize) -> u32 {
    buf[byte / 4]
}

struct Api {
    initialize: unsafe extern "C" fn() -> i32,
    create_session: unsafe extern "C" fn(*mut Session) -> i32,
    destroy_session: unsafe extern "C" fn(Session) -> i32,
    load_settings: unsafe extern "C" fn(Session) -> i32,
    find_application: unsafe extern "C" fn(Session, *const u16, *mut ProfileHandle, *mut c_void) -> i32,
    global_profile: unsafe extern "C" fn(Session, *mut ProfileHandle) -> i32,
    get_setting: unsafe extern "C" fn(Session, ProfileHandle, u32, *mut c_void) -> i32,
}

fn api() -> Result<Api, String> {
    let name: Vec<u16> = "nvapi64.dll\0".encode_utf16().collect();
    // SAFETY: a plain library load from System32 only (no planted copy beside the exe).
    let module = unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if module.is_null() {
        return Err("no nvapi64.dll in System32 (no NVIDIA driver)".into());
    }
    // SAFETY: NVAPI's one export, looked up by its name.
    let query = unsafe { GetProcAddress(module, c"nvapi_QueryInterface".as_ptr().cast()) };
    if query.is_null() {
        return Err("nvapi64.dll has no nvapi_QueryInterface".into());
    }
    // SAFETY: nvapi_QueryInterface takes a function number and returns its address or null.
    let query: unsafe extern "C" fn(u32) -> *mut c_void = unsafe { std::mem::transmute(query) };
    let get = |id: u32, what: &str| -> Result<*mut c_void, String> {
        // SAFETY: see above.
        let f = unsafe { query(id) };
        if f.is_null() { Err(format!("this driver's NVAPI has no {what}")) } else { Ok(f) }
    };
    // SAFETY: each is NVAPI's function of that number, with its signature from nvapi.h.
    unsafe {
        Ok(Api {
            initialize: std::mem::transmute::<*mut c_void, _>(get(INITIALIZE, "NvAPI_Initialize")?),
            create_session: std::mem::transmute::<*mut c_void, _>(get(DRS_CREATE_SESSION, "NvAPI_DRS_CreateSession")?),
            destroy_session: std::mem::transmute::<*mut c_void, _>(get(DRS_DESTROY_SESSION, "NvAPI_DRS_DestroySession")?),
            load_settings: std::mem::transmute::<*mut c_void, _>(get(DRS_LOAD_SETTINGS, "NvAPI_DRS_LoadSettings")?),
            find_application: std::mem::transmute::<*mut c_void, _>(get(DRS_FIND_APPLICATION_BY_NAME, "NvAPI_DRS_FindApplicationByName")?),
            global_profile: std::mem::transmute::<*mut c_void, _>(get(DRS_GET_CURRENT_GLOBAL_PROFILE, "NvAPI_DRS_GetCurrentGlobalProfile")?),
            get_setting: std::mem::transmute::<*mut c_void, _>(get(DRS_GET_SETTING, "NvAPI_DRS_GetSetting")?),
        })
    }
}

/// The setting in this profile: Some((bytes, location)) when the driver gives one, None when the
/// profile does not hold it.
fn setting_in(api: &Api, s: Session, p: ProfileHandle) -> Result<Option<(u32, u32)>, String> {
    let mut buf = vec![0u32; SETTING_V1_SIZE / 4];
    buf[0] = version(SETTING_V1_SIZE, 1);
    // SAFETY: a zeroed NVDRS_SETTING_V1 of the size its version names, owned for the call.
    let st = unsafe { (api.get_setting)(s, p, SHADER_HEAP_SETTING, buf.as_mut_ptr().cast()) };
    match st {
        OK if u32_at(&buf, SETTING_TYPE_AT) == SETTING_TYPE_DWORD =>
            Ok(Some((u32_at(&buf, SETTING_CURRENT_AT), u32_at(&buf, SETTING_LOCATION_AT)))),
        OK => Err(format!("setting {SHADER_HEAP_SETTING:#010x} is not a number in this driver")),
        SETTING_NOT_FOUND => Ok(None),
        st => Err(format!("NvAPI_DRS_GetSetting: status {st}")),
    }
}

fn read_in(api: &Api, s: Session, exe_name: &str) -> Result<HeapRead, String> {
    // SAFETY: a session NVAPI made, read only.
    let st = unsafe { (api.load_settings)(s) };
    if st != OK {
        return Err(format!("NvAPI_DRS_LoadSettings: status {st}"));
    }
    let wide: Vec<u16> = exe_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut app = vec![0u32; APPLICATION_V4_SIZE / 4];
    app[0] = version(APPLICATION_V4_SIZE, 4);
    let mut prof: ProfileHandle = std::ptr::null_mut();
    // SAFETY: a NUL-terminated name and a zeroed NVDRS_APPLICATION_V4 of the size its version names.
    let st = unsafe { (api.find_application)(s, wide.as_ptr(), &mut prof, app.as_mut_ptr().cast()) };
    let exe_in_profile = match st {
        OK => true,
        EXECUTABLE_NOT_FOUND => false,
        st => return Err(format!("NvAPI_DRS_FindApplicationByName: status {st}")),
    };
    if exe_in_profile {
        if let Some((bytes, loc)) = setting_in(api, s, prof)? {
            let source = match loc {
                LOCATION_CURRENT_PROFILE => HeapSource::Application,
                LOCATION_GLOBAL_PROFILE => HeapSource::Global,
                _ => HeapSource::Unset,
            };
            if source != HeapSource::Unset {
                return Ok(HeapRead { bytes: Some(bytes), source, exe_in_profile });
            }
        }
    }
    let mut global: ProfileHandle = std::ptr::null_mut();
    // SAFETY: as above.
    let st = unsafe { (api.global_profile)(s, &mut global) };
    if st != OK {
        return Err(format!("NvAPI_DRS_GetCurrentGlobalProfile: status {st}"));
    }
    Ok(match setting_in(api, s, global)? {
        Some((bytes, _)) => HeapRead { bytes: Some(bytes), source: HeapSource::Global, exe_in_profile },
        None => HeapRead { bytes: None, source: HeapSource::Unset, exe_in_profile },
    })
}

/// The shader heap a program named `exe_name` (as `larp.exe`) gets from the driver's profiles:
/// its own profile's value, else the global profile's, else unset. Read only. Err with the reason
/// when it can't be read (no NVIDIA driver, an NVAPI without these functions, a failed call).
pub fn shader_heap(exe_name: &str) -> Result<HeapRead, String> {
    let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let api = api()?;
    // SAFETY: NVAPI's initialisation, which takes nothing (again is harmless).
    let st = unsafe { (api.initialize)() };
    if st != OK {
        return Err(format!("NvAPI_Initialize: status {st} (no NVIDIA graphics card?)"));
    }
    let mut s: Session = std::ptr::null_mut();
    // SAFETY: NVAPI fills the handle.
    let st = unsafe { (api.create_session)(&mut s) };
    if st != OK {
        return Err(format!("NvAPI_DRS_CreateSession: status {st}"));
    }
    let r = read_in(&api, s, exe_name);
    // SAFETY: the session made above, ended once; nothing was changed in it, nothing is saved.
    unsafe { (api.destroy_session)(s) };
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layouts_are_nvapi_h_s() {
        assert_eq!(SETTING_V1_SIZE, 12320);
        assert_eq!(APPLICATION_V4_SIZE, 20492);
        assert_eq!(SETTING_CURRENT_AT, 8220);
        assert_eq!(SETTING_LOCATION_AT, 4108);
    }

    #[test]
    fn unset_and_zero_are_the_dx12_default() {
        let r = |bytes| HeapRead { bytes, source: HeapSource::Unset, exe_in_profile: false };
        assert_eq!(r(None).effective_mb(), 512);
        assert_eq!(r(Some(0)).effective_mb(), 512);
        assert_eq!(r(Some(0x4000_0000)).effective_mb(), 1024);
        assert_eq!(r(Some(0x8000_0000)).effective_mb(), 2048);
    }

    /// Reads the driver of this PC when it has one (read only); never fails for a PC without.
    #[test]
    fn a_read_never_fails_loudly() {
        match shader_heap("gtavi-bench-test-none.exe") {
            Ok(r) => assert!(!r.exe_in_profile),
            Err(why) => assert!(!why.is_empty()),
        }
    }
}
