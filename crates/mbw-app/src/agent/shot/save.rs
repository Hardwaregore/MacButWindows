//! PNG files in the user's Screenshots folder.
#![allow(unsafe_code)]
use super::Picture;
use mbw_core::names::{LocalTime, screenshot};
use std::ffi::OsString;
use std::io::{Error, ErrorKind, Result};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_SSHORTTIME};
use windows::Win32::Storage::FileSystem::MoveFileW;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{FOLDERID_Screenshots, KF_FLAG_CREATE, SHGetKnownFolderPath};
use windows::core::PCWSTR;

/// Empty if the picture is empty.
pub fn encode_png(p: &Picture) -> Vec<u8> {
    let mut file = vec![];
    match encode(p, &mut file) { Ok(()) => file, Err(_) => vec![] }
}
fn encode(p: &Picture, file: &mut Vec<u8>) -> std::result::Result<(), png::EncodingError> {
    let pixels = p.image.bgra.as_chunks::<4>().0;
    let mut data = vec![0; pixels.len() * if p.opaque { 3 } else { 4 }];
    let color = if p.opaque {
        for (to, &[b, g, r, _]) in data.as_chunks_mut::<3>().0.iter_mut().zip(pixels) { *to = [r, g, b] }
        png::ColorType::Rgb
    } else {
        // Our pictures hold colours already multiplied by their alpha. PNG wants them plain.
        let plain = |c: u8, a: u8| if a == 0 { 0 } else { ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8 };
        for (to, &[b, g, r, a]) in data.as_chunks_mut::<4>().0.iter_mut().zip(pixels) { *to = [plain(r, a), plain(g, a), plain(b, a), a] }
        png::ColorType::Rgba
    };
    let mut e = png::Encoder::new(file, p.image.w, p.image.h);
    e.set_color(color);
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::Fast);
    e.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut e = e.write_header()?;
    e.write_image_data(&data)?;
    e.finish()
}

/// Into the user's Screenshots folder, never over an existing file.
pub fn save(png: &[u8]) -> Result<PathBuf> { save_in(&folder()?, png, now(), clock_24h()) }

/// The file appears under its name only when it is complete.
fn save_in(dir: &Path, png: &[u8], at: LocalTime, clock_24h: bool) -> Result<PathBuf> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let part = dir.join(format!("~MacButWindows-{}-{}.tmp", std::process::id(), COUNT.fetch_add(1, Relaxed)));
    let done = std::fs::write(&part, png).and_then(|()| {
        (1..1000).map(|n| dir.join(screenshot(at, clock_24h, n)))
            .find_map(|to| match rename(&part, &to) { Err(e) if e.kind() == ErrorKind::AlreadyExists => None, r => Some(r.map(|()| to)) })
            .unwrap_or_else(|| Err(ErrorKind::AlreadyExists.into()))
    });
    if done.is_err() { let _ = std::fs::remove_file(&part); }
    done
}
/// Fails if `to` exists. `std::fs::rename` would replace it.
fn rename(from: &Path, to: &Path) -> Result<()> {
    let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() };
    let (from, to) = (wide(from), wide(to));
    // The lower half of the HRESULT is Windows' own error number.
    unsafe { MoveFileW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr())) }.map_err(|e| Error::from_raw_os_error(e.code().0 & 0xFFFF))
}

/// Usually `Pictures\Screenshots`, but the user or OneDrive may have moved it. Windows makes it if it is missing.
fn folder() -> Result<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Screenshots, KF_FLAG_CREATE, None)?;
        let s = OsString::from_wide(p.as_wide());
        CoTaskMemFree(Some(p.0.cast()));
        Ok(s.into())
    }
}
fn now() -> LocalTime {
    let t = unsafe { GetLocalTime() };
    LocalTime { year: t.wYear, month: t.wMonth as u8, day: t.wDay as u8, hour: t.wHour as u8, minute: t.wMinute as u8, second: t.wSecond as u8 }
}
/// Whether the taskbar's clock counts to 24.
fn clock_24h() -> bool {
    let mut b = [0u16; 80]; // Windows' limit for this text
    let n = unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_SSHORTTIME, Some(&mut b)) };
    is_24h(&String::from_utf16_lossy(&b[..(n - 1).max(0) as usize]))
}
/// `h` counts to 12, `H` to 24. Text between quotes is shown as it is.
fn is_24h(format: &str) -> bool { format.split('\'').step_by(2).any(|s| s.contains('H')) }

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;
    use mbw_win::gdi::Image;
    use std::fs;

    /// Reads a PNG back: colour type, size, bytes.
    fn read(file: &[u8]) -> (png::ColorType, (u32, u32), Vec<u8>) {
        let mut r = png::Decoder::new(std::io::Cursor::new(file)).read_info().unwrap();
        let mut b = vec![0; r.output_buffer_size().unwrap()]; let i = r.next_frame(&mut b).unwrap();
        assert!(r.info().srgb.is_some()); assert_eq!(i.bit_depth, png::BitDepth::Eight);
        (i.color_type, (i.width, i.height), b)
    }
    #[test] fn an_opaque_picture_comes_back_as_it_was() {
        let f = pretend(rect(0, 0, 301, 97), 96); let p = Picture { image: Image { w: 301, h: 97, bgra: f.screen.pixels().to_vec() }, opaque: true };
        let (color, size, data) = read(&encode_png(&p)); assert_eq!((color, size), (png::ColorType::Rgb, (301, 97)));
        let expected: Vec<u8> = (0..97).flat_map(|y| (0..301).flat_map(move |x| { let [b, g, r, _] = pattern(x, y).to_le_bytes(); [r, g, b] })).collect(); assert!(data == expected);
    }
    #[test] fn transparent_colours_are_written_plain() {
        // Blue, green, red, alpha, multiplied. 0x40 of 0x80 is half, which is 0x80 again.
        let bgra = [[0, 0, 255, 255], [0x40, 0, 0x80, 0x80], [0, 0, 0, 0], [1, 2, 3, 3], [255, 9, 0, 9]].concat();
        let (color, size, data) = read(&encode_png(&Picture { image: Image { w: 5, h: 1, bgra }, opaque: false }));
        assert_eq!((color, size), (png::ColorType::Rgba, (5, 1)));
        assert_eq!(data, [[255, 0, 0, 255], [255, 0, 128, 0x80], [0, 0, 0, 0], [255, 170, 85, 3], [0, 255, 255, 9]].concat());
    }
    #[test] fn a_picture_without_pixels_gives_no_file() {
        for opaque in [true, false] { for image in [Image::default(), Image { w: 5, h: 5, bgra: vec![0; 8] }] { assert!(encode_png(&Picture { image, opaque }).is_empty()); } }
    }

    struct Temp(PathBuf);
    impl Temp { fn new(name: &str) -> Temp { let d = std::env::temp_dir().join(format!("mbw-shot-{name}-{}", std::process::id())); let _ = fs::remove_dir_all(&d); fs::create_dir_all(&d).unwrap(); Temp(d) } }
    impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
    fn names(d: &Path) -> Vec<String> { let mut v: Vec<_> = fs::read_dir(d).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect(); v.sort(); v }
    const T: LocalTime = LocalTime { year: 2026, month: 12, day: 27, hour: 13, minute: 5, second: 33 };

    #[test] fn nothing_is_ever_overwritten() {
        let d = Temp::new("names"); let save = |b: &[u8]| save_in(&d.0, b, T, false).unwrap().file_name().unwrap().to_str().unwrap().to_string();
        assert_eq!(save(b"one"), "Screenshot 2026-12-27 at 1.05.33 PM.png"); assert_eq!(save(b"two"), "Screenshot 2026-12-27 at 1.05.33 PM (2).png");
        fs::create_dir(d.0.join("Screenshot 2026-12-27 at 1.05.33 PM (3).png")).unwrap(); assert_eq!(save(b"four"), "Screenshot 2026-12-27 at 1.05.33 PM (4).png");
        assert_eq!(fs::read(d.0.join("Screenshot 2026-12-27 at 1.05.33 PM.png")).unwrap(), b"one");
        assert_eq!(names(&d.0).len(), 4, "something was left behind: {:?}", names(&d.0));
        assert_eq!(save_in(&d.0, b"24", T, true).unwrap(), d.0.join("Screenshot 2026-12-27 at 13.05.33.png"));
    }
    #[test] fn it_gives_up_when_every_name_is_taken() {
        let d = Temp::new("full"); for n in 1..1000 { fs::write(d.0.join(screenshot(T, true, n)), b"").unwrap(); }
        assert!(save_in(&d.0, b"x", T, true).is_err()); let n = names(&d.0); assert_eq!(n.len(), 999); assert!(n.iter().all(|n| n.ends_with(".png")), "something was left behind");
    }
    #[test] fn many_at_once_each_get_a_name() {
        let d = Temp::new("many");
        std::thread::scope(|s| for i in 0..8u8 { let d = &d.0; s.spawn(move || for j in 0..10 { let p = save_in(d, &[i, j], T, true).unwrap(); assert_eq!(fs::read(p).unwrap(), [i, j]); }); });
        let n = names(&d.0); assert_eq!(n.len(), 80); assert!(n.iter().all(|n| n.ends_with(".png")));
    }
    #[test] fn a_folder_that_cannot_be_written_is_an_error() {
        let d = Temp::new("bad"); assert!(save_in(&d.0.join("gone"), b"x", T, true).is_err());
        fs::write(d.0.join("file"), b"").unwrap(); assert!(save_in(&d.0.join("file"), b"x", T, true).is_err()); assert_eq!(names(&d.0), ["file"]);
    }
    /// Only looks. Nothing is saved there.
    #[test] fn the_folder_exists() { let f = folder().unwrap(); assert!(f.is_absolute() && f.is_dir()); }
    #[test] fn the_clock() {
        for (f, h) in [("HH:mm", true), ("H.mm", true), ("h:mm tt", false), ("tt h:mm", false), ("hh'H'mm", false), ("HH'h'mm", true), ("H 'Uhr' mm", true), ("", false)] { assert_eq!(is_24h(f), h, "{f}"); }
        let t = now(); assert!(t.year >= 2026 && (1..=12).contains(&t.month) && (1..=31).contains(&t.day) && t.hour < 24 && t.minute < 60); clock_24h();
    }
}
