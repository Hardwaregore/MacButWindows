//! Puts a picture on the clipboard.
#![allow(unsafe_code)]
use super::Picture;
use mbw_win::Win;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{E_OUTOFMEMORY, GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::Graphics::Gdi::{BI_BITFIELDS, BITMAPV5HEADER, LCS_GM_IMAGES};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_DIBV5;
use windows::core::w;

/// "sRGB" as Windows writes it in a bitmap header (`LCS_sRGB`).
const SRGB: u32 = u32::from_be_bytes(*b"sRGB");

/// Puts "PNG" and CF_DIBV5 on the clipboard. Tries for 1 s if another program holds it.
///
/// Windows makes the older bitmap formats from the second one. `owner` must be a window whose thread handles its messages.
pub fn copy(owner: Win, png: &[u8], p: &Picture) -> windows::core::Result<()> {
    // Everything slow comes first: while we hold the clipboard nobody else can use it.
    let format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    let png = Memory::new(png.len(), |to| to.copy_from_slice(png))?;
    let bitmap = bitmap(p)?;
    let _open = Open::wait(owner)?;
    unsafe { EmptyClipboard()? };
    png.give(format)?;
    bitmap.give(CF_DIBV5.0 as u32)
}

/// The rows go from bottom to top, the only order that every program reads. Many programs ignore the alpha of a bitmap,
/// so transparent corners become white here. In the PNG they stay transparent.
fn bitmap(p: &Picture) -> windows::core::Result<Memory> {
    let header = BITMAPV5HEADER {
        bV5Size: size_of::<BITMAPV5HEADER>() as u32,
        bV5Width: p.image.w as i32,
        bV5Height: p.image.h as i32,
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5SizeImage: p.image.bgra.len() as u32,
        bV5RedMask: 0x00FF_0000,
        bV5GreenMask: 0x0000_FF00,
        bV5BlueMask: 0x0000_00FF,
        bV5AlphaMask: 0xFF00_0000,
        bV5CSType: SRGB,
        bV5Intent: LCS_GM_IMAGES as u32,
        ..Default::default()
    };
    let header = unsafe { std::slice::from_raw_parts((&raw const header).cast::<u8>(), size_of::<BITMAPV5HEADER>()) };
    let row = p.image.w as usize * 4;
    Memory::new(header.len() + p.image.bgra.len(), |to| {
        let (head, pixels) = to.split_at_mut(header.len());
        head.copy_from_slice(header);
        if row == 0 { return }
        for (to, from) in pixels.chunks_exact_mut(row).zip(p.image.bgra.chunks_exact(row).rev()) {
            to.copy_from_slice(from);
            if !p.opaque { for px in to.as_chunks_mut::<4>().0 { *px = [px[0], px[1], px[2], 255].map(|c| c.saturating_add(255 - px[3])) } }
        }
    })
}

/// Memory in the form the clipboard wants. Ours until `give`.
struct Memory(HGLOBAL);
impl Memory {
    fn new(len: usize, fill: impl FnOnce(&mut [u8])) -> windows::core::Result<Memory> {
        unsafe {
            let m = Memory(GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, len)?);
            let at = GlobalLock(m.0);
            if at.is_null() { return Err(E_OUTOFMEMORY.into()) }
            fill(std::slice::from_raw_parts_mut(at.cast(), len));
            let _ = GlobalUnlock(m.0);
            Ok(m)
        }
    }
    fn give(self, format: u32) -> windows::core::Result<()> {
        unsafe { SetClipboardData(format, Some(HANDLE(self.0.0)))? };
        std::mem::forget(self); // it belongs to Windows now
        Ok(())
    }
}
impl Drop for Memory { fn drop(&mut self) { unsafe { let _ = GlobalFree(Some(self.0)); } } }

/// The clipboard, held by us.
struct Open;
impl Open {
    fn wait(owner: Win) -> windows::core::Result<Open> {
        let end = Instant::now() + Duration::from_secs(1);
        while let Err(e) = unsafe { OpenClipboard(Some(owner.h())) } {
            if Instant::now() >= end { return Err(e) }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(Open)
    }
}
impl Drop for Open { fn drop(&mut self) { unsafe { let _ = CloseClipboard(); } } }

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;
    use mbw_win::{gdi::Image, pump, wide};
    use std::process::Command;
    use std::sync::mpsc;
    use windows::Win32::Foundation::{HANDLE, WAIT_TIMEOUT};
    use windows::Win32::Graphics::Gdi::BITMAPINFOHEADER;
    use windows::Win32::System::Memory::GlobalSize;
    use windows::Win32::System::Ole::{CF_BITMAP, CF_DIB};
    use windows::Win32::System::StationsAndDesktops::*;
    use windows::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
    use windows::Win32::UI::WindowsAndMessaging::{DestroyWindow, WS_EX_TOOLWINDOW, WS_POPUP};
    use windows::core::PCWSTR;

    const PART: &str = "MBW_TEST_CLIPBOARD";
    /// The whole process moves to another window station, so this has a process of its own.
    #[test] fn the_clipboard_gets_both_formats() {
        let r = Command::new(std::env::current_exe().unwrap()).args(["--exact", "agent::shot::clip::tests::on_a_clipboard_of_its_own", "--nocapture", "--test-threads=1"]).env(PART, "1").output().unwrap();
        let text = String::from_utf8_lossy(&r.stdout); assert!(r.status.success() && text.contains("checked everything"), "{text}\n{}", String::from_utf8_lossy(&r.stderr));
    }
    fn station() -> String {
        let (mut b, mut n) = ([0u16; 128], 0);
        unsafe { GetUserObjectInformationW(HANDLE(GetProcessWindowStation().unwrap().0), UOI_NAME, Some(b.as_mut_ptr().cast()), 256, Some(&mut n)).unwrap(); }
        String::from_utf16_lossy(&b[..(n as usize / 2).saturating_sub(1)])
    }
    fn formats() -> Vec<u32> { let (mut v, mut f) = (vec![], 0); loop { f = unsafe { EnumClipboardFormats(f) }; if f == 0 { return v } v.push(f) } }
    fn data(format: u32) -> Vec<u8> { unsafe { let m = HGLOBAL(GetClipboardData(format).unwrap().0); let v = std::slice::from_raw_parts(GlobalLock(m).cast::<u8>(), GlobalSize(m)).to_vec(); let _ = GlobalUnlock(m); v } }

    /// Does nothing in a normal test run.
    #[test] fn on_a_clipboard_of_its_own() {
        if std::env::var(PART).is_err() { return }
        unsafe {
            // All programs of this sign-in that ask for a nameless station get the same one, so two test runs must take turns.
            let turn = CreateMutexW(None, false, w!("MacButWindows.clipboard.test")).unwrap(); assert_ne!(WaitForSingleObject(turn, 60_000), WAIT_TIMEOUT);
            SetProcessWindowStation(CreateWindowStationW(PCWSTR::null(), 0, 0x37F, None).unwrap()).unwrap();
            // Before anything else: this must not be the user's clipboard.
            assert!(!station().eq_ignore_ascii_case("WinSta0"));
            let name = wide("clip"); let desktop = CreateDesktopW(PCWSTR(name.as_ptr()), PCWSTR::null(), None, DESKTOP_CONTROL_FLAGS(0), 0x1000_0000, None).unwrap(); SetThreadDesktop(desktop).unwrap();
            let desktop = desktop.0 as usize; let there = move || SetThreadDesktop(HDESK(desktop as _)).unwrap();

            // The owner belongs to a thread that handles messages, and copying happens on another one, as in the app.
            struct Idle; impl pump::Handler for Idle { type Msg = (); fn on_msg(&mut self, _: ()) {} }
            let (tx, rx) = mpsc::channel(); std::thread::spawn(move || { there(); pump::run("owner", |w, _| { tx.send(w).unwrap(); Idle }) }); let owner = rx.recv().unwrap();
            let png_format = RegisterClipboardFormatW(w!("PNG"));

            let (w, h) = (301usize, 97usize); let f = pretend(rect(0, 0, w as i32, h as i32), 96); let p = Picture { image: Image { w: w as u32, h: h as u32, bgra: f.screen.pixels().to_vec() }, opaque: true };
            let png = super::super::save::encode_png(&p); copy(owner, &png, &p).unwrap();
            OpenClipboard(None).unwrap();
            assert_eq!(formats()[..2], [png_format, CF_DIBV5.0 as u32]); assert!([CF_DIB, CF_BITMAP].iter().all(|f| formats().contains(&(f.0 as u32)))); assert_eq!(formats().len(), 4);
            assert_eq!(data(png_format)[..png.len()], png);
            let v5 = data(CF_DIBV5.0 as u32); let (head, pixels) = v5.split_at(124); assert_eq!(head[..4], 124u32.to_le_bytes()); assert_eq!(&head[56..60], b"BGRs");
            for y in 0..h { let row = &pixels[(h - 1 - y) * w * 4..][..w * 4]; assert_eq!(row, &p.image.bgra[y * w * 4..][..w * 4], "row {y}") }
            // What older programs read is made by Windows.
            let dib = data(CF_DIB.0 as u32); let head = *(dib.as_ptr().cast::<BITMAPINFOHEADER>()); assert_eq!((head.biWidth, head.biHeight, head.biBitCount), (w as i32, h as i32, 32));
            let start = dib.len() - w * h * 4; assert_eq!(dib[start..][..3], p.image.bgra[(h - 1) * w * 4..][..3]);
            CloseClipboard().unwrap();

            // Transparent corners: white in the bitmap.
            let soft = Picture { image: Image { w: 3, h: 1, bgra: [[0, 0, 0, 0], [0, 0, 0x80, 0x80], [1, 2, 3, 255]].concat() }, opaque: false }; copy(owner, b"png", &soft).unwrap();
            OpenClipboard(None).unwrap(); assert_eq!(data(CF_DIBV5.0 as u32)[124..136], [[255, 255, 255, 255], [0x7F, 0x7F, 0xFF, 255], [1, 2, 3, 255]].concat()); assert_eq!(formats()[0], png_format); CloseClipboard().unwrap();

            // Another program holds the clipboard, first for a moment, then for good.
            let hold = |ms: u64| { let (tx, rx) = mpsc::channel(); let t = std::thread::spawn(move || { there(); let w = pump::window(WS_EX_TOOLWINDOW, WS_POPUP, "other").unwrap(); OpenClipboard(Some(w.h())).unwrap(); tx.send(()).unwrap(); std::thread::sleep(Duration::from_millis(ms)); CloseClipboard().unwrap(); DestroyWindow(w.h()).unwrap(); }); rx.recv().unwrap(); t };
            let (other, start) = (hold(150), Instant::now()); copy(owner, &png, &p).unwrap(); assert!((100..900).contains(&start.elapsed().as_millis()), "{:?}", start.elapsed()); other.join().unwrap();
            let (other, start) = (hold(1500), Instant::now()); assert!(copy(owner, b"never", &soft).is_err()); assert!((1000..1400).contains(&start.elapsed().as_millis()), "{:?}", start.elapsed()); other.join().unwrap();
            OpenClipboard(None).unwrap(); assert_eq!(data(png_format)[..png.len()], png, "a failed copy must leave the old content"); CloseClipboard().unwrap();

            // Without an owner it may fail [D], but it always lets go of the clipboard.
            let _ = copy(Win(0), &png, &p); copy(owner, &png, &p).unwrap();
        }
        println!("checked everything");
    }
}
