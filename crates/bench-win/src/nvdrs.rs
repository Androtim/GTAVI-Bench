// SPDX-License-Identifier: GPL-3.0-or-later
//! NVIDIA's driver profiles (DRS), read only: the shader heap a program gets (driver setting
//! `0x001ABC0F`, the address space the driver reserves for compiled shaders; 512 MB for Direct3D 12
//! when nothing sets it). larp (which renders through Direct3D 12) asks for 1024 MB against "device
//! lost" crashes; Bench warns before Run when a port's profile asks for it
//! (`[launch] nv_shader_heap_min_mb`).
//!
//! Bench never changes a driver setting: this module calls only NVAPI's read functions
//! (Initialize, DRS_CreateSession, DRS_LoadSettings, DRS_FindApplicationByName,
//! DRS_GetCurrentGlobalProfile, DRS_GetSetting, DRS_DestroySession), through the driver's own
//! `nvapi64.dll` from System32, loaded once per process. The function numbers and structure
//! layouts are NVIDIA's public `nvapi_interface.h` and `nvapi.h` (github.com/NVIDIA/nvapi).

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

/// The driver setting: the shader heap's size in bytes (a DWORD).
pub const SHADER_HEAP_SETTING: u32 = 0x001A_BC0F;
/// What the driver reserves for Direct3D 12 when nothing sets it (NVIDIA Profile Inspector's
/// `CustomSettingNames.xml`: DEFAULT_DX12, 512 MB).
pub const DX12_DEFAULT_MB: u32 = 512;

/// Where the value a program gets comes from (NVDRS_SETTING_LOCATION, as the driver reports it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeapSource {
    /// Set in the driver profile that holds the program.
    Application,
    /// Set in the global profile (every program without its own value).
    Global,
    /// Set in the driver's base profile (under the global one).
    Base,
    /// The driver's own predefined value for the setting (no profile sets it).
    Default,
    /// Not set anywhere: the driver's default for the graphics interface.
    Unset,
}

/// The shader heap a program gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeapRead {
    /// The value in bytes; None when unset (the driver's default).
    pub bytes: Option<u32>,
    pub source: HeapSource,
    /// The program was found in a driver profile.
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
const INCOMPATIBLE_STRUCT_VERSION: i32 = -9;
const SETTING_NOT_FOUND: i32 = -160;
const EXECUTABLE_NOT_FOUND: i32 = -166;
const EXECUTABLE_PATH_IS_AMBIGUOUS: i32 = -182;

// Structure sizes (nvapi.h): NVDRS_APPLICATION_V4, and NVDRS_SETTING_V1 in its two layouts.
const UNICODE_BYTES: usize = 2048 * 2;
const APPLICATION_V4_SIZE: usize = 4 + 4 + 4 * UNICODE_BYTES + 4 + UNICODE_BYTES;
// NVDRS_SETTING_V1 fields: settingId after the name, then type, location, two flags, two unions
const SETTING_ID_AT: usize = 4 + UNICODE_BYTES;
const SETTING_TYPE_AT: usize = SETTING_ID_AT + 4;
const SETTING_LOCATION_AT: usize = SETTING_ID_AT + 8;
const SETTING_UNIONS_AT: usize = SETTING_ID_AT + 20;

/// One layout of NVDRS_SETTING_V1: its size and where the current value is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SettingLayout {
    size: usize,
    current_at: usize,
}

/// The two layouts in NVIDIA's headers: unions of 4 + 4096 bytes packed at 4 (the older header;
/// accepted by the drivers read so far), and the newest header's, whose unions hold 64-bit members
/// and are padded to 8 (4104 bytes each). A driver that refuses one (INCOMPATIBLE_STRUCT_VERSION)
/// is asked with the other.
const SETTING_LAYOUTS: [SettingLayout; 2] = [
    SettingLayout { size: SETTING_UNIONS_AT + 2 * (4 + 4096), current_at: SETTING_UNIONS_AT + (4 + 4096) },
    SettingLayout { size: SETTING_UNIONS_AT + 2 * 4104, current_at: SETTING_UNIONS_AT + 4104 },
];
const SETTING_TYPE_DWORD: u32 = 0;
const LOCATION_CURRENT_PROFILE: u32 = 0;
const LOCATION_GLOBAL_PROFILE: u32 = 1;
const LOCATION_BASE_PROFILE: u32 = 2;
const LOCATION_DEFAULT_PROFILE: u32 = 3;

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
/// NVAPI, loaded and initialised once per process (the library is never loaded again, so its
/// reference count does not grow with each read), or why it could not be.
static API: OnceLock<Result<Api, String>> = OnceLock::new();

fn version(size: usize, v: u32) -> u32 {
    size as u32 | (v << 16)
}

fn u32_at(buf: &[u32], byte: usize) -> u32 {
    buf[byte / 4]
}

struct Api {
    create_session: unsafe extern "C" fn(*mut Session) -> i32,
    destroy_session: unsafe extern "C" fn(Session) -> i32,
    load_settings: unsafe extern "C" fn(Session) -> i32,
    find_application: unsafe extern "C" fn(Session, *const u16, *mut ProfileHandle, *mut c_void) -> i32,
    global_profile: unsafe extern "C" fn(Session, *mut ProfileHandle) -> i32,
    get_setting: unsafe extern "C" fn(Session, ProfileHandle, u32, *mut c_void) -> i32,
}

fn load() -> Result<Api, String> {
    let name: Vec<u16> = "nvapi64.dll\0".encode_utf16().collect();
    // SAFETY: a plain library load from System32 only (no planted copy beside the exe). Done once
    // per process ([`API`]); the library stays loaded.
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
    let (initialize, api) = unsafe {
        let initialize: unsafe extern "C" fn() -> i32 = std::mem::transmute::<*mut c_void, _>(get(INITIALIZE, "NvAPI_Initialize")?);
        (initialize, Api {
            create_session: std::mem::transmute::<*mut c_void, _>(get(DRS_CREATE_SESSION, "NvAPI_DRS_CreateSession")?),
            destroy_session: std::mem::transmute::<*mut c_void, _>(get(DRS_DESTROY_SESSION, "NvAPI_DRS_DestroySession")?),
            load_settings: std::mem::transmute::<*mut c_void, _>(get(DRS_LOAD_SETTINGS, "NvAPI_DRS_LoadSettings")?),
            find_application: std::mem::transmute::<*mut c_void, _>(get(DRS_FIND_APPLICATION_BY_NAME, "NvAPI_DRS_FindApplicationByName")?),
            global_profile: std::mem::transmute::<*mut c_void, _>(get(DRS_GET_CURRENT_GLOBAL_PROFILE, "NvAPI_DRS_GetCurrentGlobalProfile")?),
            get_setting: std::mem::transmute::<*mut c_void, _>(get(DRS_GET_SETTING, "NvAPI_DRS_GetSetting")?),
        })
    };
    // SAFETY: NVAPI's initialisation, which takes nothing; once per process.
    let st = unsafe { initialize() };
    if st != OK {
        return Err(format!("NvAPI_Initialize: status {st} (no NVIDIA graphics card?)"));
    }
    Ok(api)
}

fn api() -> Result<&'static Api, String> {
    API.get_or_init(load).as_ref().map_err(Clone::clone)
}

/// The setting in this profile, as the driver resolves it for the profile: Some((bytes,
/// location)), None when neither the profile nor anything under it holds it.
fn setting_in(api: &Api, s: Session, p: ProfileHandle) -> Result<Option<(u32, u32)>, String> {
    for layout in SETTING_LAYOUTS {
        let mut buf = vec![0u32; layout.size / 4];
        buf[0] = version(layout.size, 1);
        // SAFETY: a zeroed NVDRS_SETTING_V1 of the size its version names, owned for the call.
        let st = unsafe { (api.get_setting)(s, p, SHADER_HEAP_SETTING, buf.as_mut_ptr().cast()) };
        return match st {
            INCOMPATIBLE_STRUCT_VERSION => continue,
            OK if u32_at(&buf, SETTING_TYPE_AT) == SETTING_TYPE_DWORD =>
                Ok(Some((u32_at(&buf, layout.current_at), u32_at(&buf, SETTING_LOCATION_AT)))),
            OK => Err(format!("setting {SHADER_HEAP_SETTING:#010x} is not a number in this driver")),
            SETTING_NOT_FOUND => Ok(None),
            st => Err(format!("NvAPI_DRS_GetSetting: status {st}")),
        };
    }
    Err("this driver takes neither layout of NVAPI's setting structure (NvAPI_DRS_GetSetting: status -9)".into())
}

fn source_of(location: u32, in_app_profile: bool) -> HeapSource {
    match location {
        LOCATION_CURRENT_PROFILE if in_app_profile => HeapSource::Application,
        LOCATION_CURRENT_PROFILE | LOCATION_GLOBAL_PROFILE => HeapSource::Global,
        LOCATION_BASE_PROFILE => HeapSource::Base,
        LOCATION_DEFAULT_PROFILE => HeapSource::Default,
        _ => HeapSource::Default,
    }
}

/// The profile that holds this program: by its full path first (NVIDIA: only a full path always
/// gives the profile the driver will apply), then by its bare name when no profile names the path.
fn find_app(api: &Api, s: Session, exe_path: &str) -> Result<Option<ProfileHandle>, String> {
    let name = exe_name(exe_path);
    let mut tries = vec![exe_path];
    if name != exe_path {
        tries.push(name);
    }
    for t in tries {
        let wide: Vec<u16> = t.encode_utf16().chain(std::iter::once(0)).collect();
        let mut app = vec![0u32; APPLICATION_V4_SIZE / 4];
        app[0] = version(APPLICATION_V4_SIZE, 4);
        let mut prof: ProfileHandle = std::ptr::null_mut();
        // SAFETY: a NUL-terminated name and a zeroed NVDRS_APPLICATION_V4 of the size its version names.
        let st = unsafe { (api.find_application)(s, wide.as_ptr(), &mut prof, app.as_mut_ptr().cast()) };
        match st {
            OK => return Ok(Some(prof)),
            EXECUTABLE_NOT_FOUND => continue,
            EXECUTABLE_PATH_IS_AMBIGUOUS => return Err(format!(
                "{name} is named in more than one driver profile (for different folders or command lines), so which one the driver \
                 applies to this copy could not be told")),
            st => return Err(format!("NvAPI_DRS_FindApplicationByName: status {st}")),
        }
    }
    Ok(None)
}

fn read_in(api: &Api, s: Session, exe_path: &str) -> Result<HeapRead, String> {
    // SAFETY: a session NVAPI made, read only.
    let st = unsafe { (api.load_settings)(s) };
    if st != OK {
        return Err(format!("NvAPI_DRS_LoadSettings: status {st}"));
    }
    let app = find_app(api, s, exe_path)?;
    let exe_in_profile = app.is_some();
    if let Some(prof) = app {
        // the driver resolves the value for the program's profile (its own, else the global's,
        // the base profile's or its predefined one) and says where it came from
        if let Some((bytes, loc)) = setting_in(api, s, prof)? {
            return Ok(HeapRead { bytes: Some(bytes), source: source_of(loc, true), exe_in_profile });
        }
    }
    let mut global: ProfileHandle = std::ptr::null_mut();
    // SAFETY: as above.
    let st = unsafe { (api.global_profile)(s, &mut global) };
    if st != OK {
        return Err(format!("NvAPI_DRS_GetCurrentGlobalProfile: status {st}"));
    }
    Ok(match setting_in(api, s, global)? {
        Some((bytes, loc)) => HeapRead { bytes: Some(bytes), source: source_of(loc, false), exe_in_profile },
        None => HeapRead { bytes: None, source: HeapSource::Unset, exe_in_profile },
    })
}

/// The program's file name (`larp.exe`) from its path, either separator.
pub fn exe_name(exe_path: &str) -> &str {
    exe_path.rsplit(['\\', '/']).next().unwrap_or(exe_path)
}

/// The shader heap the program at `exe_path` gets from the driver's profiles: its own profile's
/// value (found by the full path, else by the file name), else the global profile's, the base
/// profile's or the driver's predefined one, else unset. Read only. Err with the reason when it
/// can't be read (no NVIDIA driver, an NVAPI without these functions, a failed call, a program
/// named in several profiles).
pub fn shader_heap(exe_path: &str) -> Result<HeapRead, String> {
    let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let api = api()?;
    let mut s: Session = std::ptr::null_mut();
    // SAFETY: NVAPI fills the handle.
    let st = unsafe { (api.create_session)(&mut s) };
    if st != OK {
        return Err(format!("NvAPI_DRS_CreateSession: status {st}"));
    }
    let r = read_in(api, s, exe_path);
    // SAFETY: the session made above, ended once; nothing was changed in it, nothing is saved.
    unsafe { (api.destroy_session)(s) };
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layouts_are_nvapi_h_s() {
        assert_eq!(APPLICATION_V4_SIZE, 20492);
        assert_eq!(SETTING_LOCATION_AT, 4108);
        assert_eq!(SETTING_LAYOUTS[0], SettingLayout { size: 12320, current_at: 8220 });
        assert_eq!(SETTING_LAYOUTS[1], SettingLayout { size: 12328, current_at: 8224 });
    }

    #[test]
    fn unset_and_zero_are_the_dx12_default() {
        let r = |bytes| HeapRead { bytes, source: HeapSource::Unset, exe_in_profile: false };
        assert_eq!(r(None).effective_mb(), 512);
        assert_eq!(r(Some(0)).effective_mb(), 512);
        assert_eq!(r(Some(0x4000_0000)).effective_mb(), 1024);
        assert_eq!(r(Some(0x8000_0000)).effective_mb(), 2048);
    }

    #[test]
    fn every_location_has_its_own_source() {
        assert_eq!(source_of(0, true), HeapSource::Application);
        assert_eq!(source_of(0, false), HeapSource::Global);
        assert_eq!(source_of(1, true), HeapSource::Global);
        assert_eq!(source_of(2, true), HeapSource::Base);
        assert_eq!(source_of(3, false), HeapSource::Default);
    }

    #[test]
    fn the_file_name_is_taken_from_either_separator() {
        assert_eq!(exe_name(r"C:\Users\Alex\larp\bin\larp.exe"), "larp.exe");
        assert_eq!(exe_name("C:/Users/Alex/larp/bin/larp.exe"), "larp.exe");
        assert_eq!(exe_name("larp.exe"), "larp.exe");
    }

    /// Reads the driver of this PC when it has one (read only); never fails for a PC without.
    #[test]
    #[ignore = "reads the real NVIDIA driver"]
    fn a_read_never_fails_loudly() {
        match shader_heap(r"C:\gtavi-bench-test-none\gtavi-bench-test-none.exe") {
            Ok(r) => assert!(!r.exe_in_profile),
            Err(why) => assert!(!why.is_empty()),
        }
    }
}
