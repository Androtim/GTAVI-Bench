// SPDX-License-Identifier: GPL-3.0-or-later
//! The result image on the Windows clipboard: as "PNG" (the registered format browsers, Discord
//! and Office paste) and as CF_DIB (32 bpp, every other program). Only on the user's own click
//! ("Copy image") or command; nothing else here touches the clipboard.

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW, SetClipboardData};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};

use crate::util::wide;

pub const CF_DIB: u32 = 8;

/// The registered "PNG" clipboard format.
pub fn png_format() -> u32 {
    let n = wide("PNG");
    unsafe { RegisterClipboardFormatW(windows::core::PCWSTR(n.as_ptr())) }
}

/// A packed DIB (BITMAPINFOHEADER + bottom-up BGRA rows) of an RGBA image.
pub fn dib_of_rgba(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut d = Vec::with_capacity(40 + (w * h * 4) as usize);
    for v in [40u32] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    d.extend_from_slice(&(w as i32).to_le_bytes());
    d.extend_from_slice(&(h as i32).to_le_bytes()); // positive: bottom-up
    d.extend_from_slice(&1u16.to_le_bytes()); // planes
    d.extend_from_slice(&32u16.to_le_bytes()); // bits
    d.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    d.extend_from_slice(&(w * h * 4).to_le_bytes());
    d.extend_from_slice(&2835i32.to_le_bytes()); // 72 dpi
    d.extend_from_slice(&2835i32.to_le_bytes());
    d.extend_from_slice(&0u32.to_le_bytes());
    d.extend_from_slice(&0u32.to_le_bytes());
    for y in (0..h).rev() {
        let row = &rgba[(y * w * 4) as usize..((y + 1) * w * 4) as usize];
        for p in row.chunks_exact(4) {
            d.extend_from_slice(&[p[2], p[1], p[0], 255]);
        }
    }
    d
}

fn open() -> Result<(), String> {
    // another program may hold the clipboard for a moment
    for i in 0..20 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(25 + i * 10));
    }
    Err("the clipboard is busy (another program has it open)".into())
}

fn global(bytes: &[u8]) -> Result<HGLOBAL, String> {
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|e| e.to_string())?;
        let p = GlobalLock(h) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(h));
            return Err("GlobalLock failed".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(h);
        Ok(h)
    }
}

/// Put a PNG on the clipboard (PNG and CF_DIB).
pub fn copy_png(png: &[u8]) -> Result<(), String> {
    let (w, h, rgba) = bench_core::canvas::decode_png_rgba(png)?;
    let dib = dib_of_rgba(w, h, &rgba);
    open()?;
    let r = (|| -> Result<(), String> {
        unsafe {
            EmptyClipboard().map_err(|e| format!("the clipboard could not be emptied: {e}"))?;
            for (fmt, bytes) in [(png_format(), png), (CF_DIB, &dib[..])] {
                let g = global(bytes)?;
                if let Err(e) = SetClipboardData(fmt, Some(HANDLE(g.0))) {
                    // the clipboard did not take it: it is still ours to free
                    let _ = GlobalFree(Some(g));
                    return Err(format!("the clipboard did not take the image: {e}"));
                }
            }
        }
        Ok(())
    })();
    unsafe {
        let _ = CloseClipboard();
    }
    r
}

/// The clipboard's bytes in `fmt`, if any (for the tests).
pub fn read(fmt: u32) -> Result<Option<Vec<u8>>, String> {
    open()?;
    let r = unsafe {
        match GetClipboardData(fmt) {
            Ok(h) if !h.is_invalid() => {
                let g = HGLOBAL(h.0);
                let n = GlobalSize(g);
                let p = GlobalLock(g) as *const u8;
                let v = if p.is_null() { None } else { Some(std::slice::from_raw_parts(p, n).to_vec()) };
                let _ = GlobalUnlock(g);
                v
            }
            _ => None,
        }
    };
    unsafe {
        let _ = CloseClipboard();
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dib_is_bottom_up_bgra() {
        // 2x2: top row red, green; bottom row blue, white
        let rgba = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];
        let d = dib_of_rgba(2, 2, &rgba);
        assert_eq!(d.len(), 40 + 16);
        assert_eq!(&d[0..4], &40u32.to_le_bytes());
        // first stored row is the bottom one: blue (BGRA 255,0,0), white
        assert_eq!(&d[40..48], &[255, 0, 0, 255, 255, 255, 255, 255]);
        assert_eq!(&d[48..56], &[0, 0, 255, 255, 0, 255, 0, 255]);
    }
}
