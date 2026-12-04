// SPDX-License-Identifier: GPL-3.0-or-later
//! Mute the audio sessions of one process (the one we started) through Windows Core Audio. Only
//! sessions whose process ID matches are changed; other sessions are only read (their PID). The
//! mute is a per-session setting Windows may remember, so unmute the same PID before closing it.

use serde::{Deserialize, Serialize};
use windows::core::Interface;
use windows::Win32::Media::Audio::{
    eRender, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MuteResult {
    /// Sessions of the PID that were changed.
    pub sessions: u32,
    /// Active output devices looked at.
    pub devices: u32,
    pub error: Option<String>,
}

/// Mute (or unmute) every audio session of `pid` on every active output device.
pub fn set_process_mute(pid: u32, mute: bool) -> MuteResult {
    let mut res = MuteResult::default();
    crate::util::hold_mta(); // the apartment outlives this call (defect 32)
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let owns = hr.is_ok(); // S_OK or S_FALSE; RPC_E_CHANGED_MODE: COM already up in another mode, still usable
    if let Err(e) = (|| -> windows::core::Result<()> {
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let coll = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            for i in 0..coll.GetCount()? {
                let Ok(dev) = coll.Item(i) else { continue };
                res.devices += 1;
                let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
                let Ok(senum) = mgr.GetSessionEnumerator() else { continue };
                for j in 0..senum.GetCount()? {
                    let Ok(ctl) = senum.GetSession(j) else { continue };
                    let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
                    match ctl2.GetProcessId() {
                        Ok(p) if p == pid => {}
                        _ => continue,
                    }
                    let Ok(vol) = ctl.cast::<ISimpleAudioVolume>() else { continue };
                    if vol.SetMute(mute, std::ptr::null()).is_ok() {
                        res.sessions += 1;
                    }
                }
            }
        }
        Ok(())
    })() {
        res.error = Some(format!("{} ({:#010x})", e.message(), e.code().0 as u32));
    }
    if owns {
        unsafe { CoUninitialize() };
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_sessions_for_a_silent_process() {
        // our own test process plays no audio: nothing is changed, and nothing else is touched
        let r = set_process_mute(std::process::id(), false);
        assert_eq!(r.sessions, 0);
        assert!(r.error.is_none(), "{:?}", r.error);
    }
}
