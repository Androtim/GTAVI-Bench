// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared by the recorder tests (`mod support;`): GitHub's Windows runners have no GPU, and their
//! basic display driver gives no D3D11 video processor (`ID3D11VideoDevice`: E_NOINTERFACE), so
//! the recorder cannot start there. Those tests skip on CI for that reason only; on any other
//! machine, or for any other error, they still fail.

/// Running on CI: `GITHUB_ACTIONS` or `CI` set (and not "false" or "0").
pub fn on_ci() -> bool {
    ["GITHUB_ACTIONS", "CI"].iter().any(|v| {
        std::env::var(v).is_ok_and(|x| {
            let x = x.trim();
            !x.is_empty() && !x.eq_ignore_ascii_case("false") && x != "0"
        })
    })
}

/// `err` says Media Foundation or the D3D11 video processor is not available on this machine:
/// a recorder setup step (video processor, encoder, Media Foundation, MFT) that failed with
/// E_NOINTERFACE, class not registered, no suitable transform, or not supported by the driver.
pub fn mf_unavailable(err: &str) -> bool {
    let e = err.to_ascii_lowercase();
    let setup = ["video processor", "video encoder", "media foundation", "mft"].iter().any(|s| e.contains(s));
    let codes = [
        "0x80004002", // E_NOINTERFACE: no ID3D11VideoDevice on the basic display driver
        "0x80040154", // REGDB_E_CLASSNOTREG: the Media Foundation class is not registered
        "0xc00d5212", // MF_E_TOPO_CODEC_NOT_FOUND: no suitable (hardware) transform
        "0x887a0004", // DXGI_ERROR_UNSUPPORTED: the driver has no video processor
    ];
    setup && codes.iter().any(|c| e.contains(c))
}

/// True (after printing why) when the test should skip: on CI and `err` is Media Foundation
/// unavailability. Locally always false, so the caller fails hard.
pub fn skip_without_mf_on_ci(err: &str) -> bool {
    if !(on_ci() && mf_unavailable(err)) {
        return false;
    }
    let line = format!("skipped: Media Foundation video processor unavailable on this machine ({err})");
    // straight to stderr: the test harness captures println!/eprintln! of a passing test, so the
    // skip would not show in the CI log
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{line}");
    true
}

