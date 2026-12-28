//! Sound and video in the preview, played by Windows' own media engine.
#![allow(unsafe_code)]
use mbw_core::geom::Rect;
use mbw_win::Win;
use std::cell::Cell;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};
use windows::Win32::Foundation::{E_NOINTERFACE, E_POINTER, LPARAM, S_OK, WPARAM};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, STGM_READ, STGM_SHARE_DENY_NONE};
use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BSTR, GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, PCWSTR, Result, w};

/// Posted to the parent window: `wp` is the `id` of the player, `lp` one of the three below.
pub(super) const NEWS: u32 = WM_APP + 1;
/// Size and length are known and it plays.
pub(super) const READY: isize = 1;
/// Windows cannot play this file.
pub(super) const FAILED: isize = 2;
/// Paused, went on or came to the end.
pub(super) const CHANGED: isize = 3;

/// `at` and `length` in seconds.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub(super) struct Progress { pub at: f64, pub length: f64, pub paused: bool }

/// Loads what Windows needs for media. The first time takes a while, so a worker calls it before `open` runs on the window thread.
pub(super) fn prepare() -> Result<()> {
    static STARTED: OnceLock<HRESULT> = OnceLock::new();
    STARTED.get_or_init(|| match unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) } { Ok(()) => S_OK, Err(e) => e.code() }).ok()
}

/// Plays sound and video inside `parent`.
pub struct Player { engine: IMFMediaEngineEx, screen: Screen, place: Cell<Rect>, pub(super) id: usize }
impl Player {
    /// It is silent and hidden until `READY` arrives, and then plays by itself. `place` shows the picture.
    pub fn open(parent: Win, file: &Path) -> Result<Player> {
        static LAST: AtomicUsize = AtomicUsize::new(0);
        let id = LAST.fetch_add(1, Relaxed) + 1;
        prepare()?;
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); // no harm if the thread has COM already
            let screen = Screen(CreateWindowExW(WS_EX_NOPARENTNOTIFY, w!("STATIC"), None, WS_CHILD | WS_DISABLED, 0, 0, 0, 0, Some(parent.h()), None, None, None)?.into());
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 3)?;
            let attributes = attributes.ok_or(E_POINTER)?;
            attributes.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &Listener::start(parent, id))?;
            attributes.SetUINT64(&MF_MEDIA_ENGINE_PLAYBACK_HWND, screen.0.0 as u64)?;
            attributes.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, 87)?; // DXGI_FORMAT_B8G8R8A8_UNORM
            let factory: IMFMediaEngineClassFactory = CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
            let player = Player { engine: factory.CreateInstance(0, &attributes)?.cast()?, screen, place: Cell::default(), id };
            // This way of opening leaves the user free to rename or delete the file.
            let path: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
            let stream = SHCreateStreamOnFileEx(PCWSTR(path.as_ptr()), (STGM_READ | STGM_SHARE_DENY_NONE).0, 0, false, None)?;
            let name = file.file_name().unwrap_or_default().to_string_lossy(); // its ending helps with a few formats
            player.engine.SetAutoPlay(true)?;
            player.engine.SetSourceFromByteStream(&MFCreateMFByteStreamOnStream(&stream)?, &BSTR::from(&*name))?;
            Ok(player)
        }
    }
    /// After the end it starts again.
    pub fn toggle(&self) { unsafe { let _ = if self.engine.IsPaused().as_bool() || self.engine.IsEnded().as_bool() { self.engine.Play() } else { self.engine.Pause() }; } }
    pub(super) fn pause(&self) { unsafe { let _ = self.engine.Pause(); } }
    /// From 0, the start, to 1.
    pub(super) fn seek(&self, to: f64) { unsafe { let _ = self.engine.SetCurrentTime(to.clamp(0.0, 1.0) * self.progress().length); } }
    pub(super) fn progress(&self) -> Progress {
        let e = &self.engine;
        let (at, length, paused) = unsafe { (e.GetCurrentTime(), e.GetDuration(), e.IsPaused().as_bool() || e.IsEnded().as_bool()) };
        // A broadcast has no length.
        Progress { at, length: if length.is_finite() { length } else { 0.0 }, paused }
    }
    /// Width and height of the picture, None if there is only sound. Known after `READY`.
    pub(super) fn video(&self) -> Option<(u32, u32)> {
        let (mut w, mut h) = (0, 0);
        unsafe { (self.engine.HasVideo().as_bool() && self.engine.GetNativeVideoSize(Some(&mut w), Some(&mut h)).is_ok() && w > 0 && h > 0).then_some((w, h)) }
    }
    /// Shows the picture at this place of the parent. The engine keeps its proportions.
    pub(super) fn place(&self, r: Rect) {
        if self.place.replace(r) == r { return }
        unsafe {
            let _ = SetWindowPos(self.screen.0.h(), None, r.left, r.top, r.width(), r.height(), SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW);
            let all = windows::Win32::Foundation::RECT { left: 0, top: 0, right: r.width(), bottom: r.height() };
            let _ = self.engine.UpdateVideoStream(None, Some(&all), None);
        }
    }
}
impl Drop for Player { fn drop(&mut self) { unsafe { let _ = self.engine.Shutdown(); } } }

/// The window the engine draws on.
struct Screen(Win);
impl Drop for Screen { fn drop(&mut self) { unsafe { let _ = DestroyWindow(self.0.h()); } } }

/// Hears the engine's events on threads of Windows and passes the important ones on.
/// This COM object is written by hand because the macro for it would need one more crate.
#[repr(C)]
struct Listener { table: &'static IMFMediaEngineNotify_Vtbl, owners: AtomicU32, parent: Win, id: usize }
impl Listener {
    fn start(parent: Win, id: usize) -> IMFMediaEngineNotify {
        let object = Box::into_raw(Box::new(Listener { table: &TABLE, owners: AtomicU32::new(1), parent, id }));
        unsafe { IMFMediaEngineNotify::from_raw(object.cast()) }
    }
}
static TABLE: IMFMediaEngineNotify_Vtbl = IMFMediaEngineNotify_Vtbl { base__: IUnknown_Vtbl { QueryInterface: query, AddRef: add, Release: release }, EventNotify: event };
unsafe extern "system" fn query(this: *mut c_void, wanted: *const GUID, answer: *mut *mut c_void) -> HRESULT {
    unsafe {
        if answer.is_null() || wanted.is_null() { return E_POINTER }
        let known = *wanted == IUnknown::IID || *wanted == IMFMediaEngineNotify::IID;
        *answer = if known { add(this); this } else { std::ptr::null_mut() };
        if known { S_OK } else { E_NOINTERFACE }
    }
}
unsafe extern "system" fn add(this: *mut c_void) -> u32 { unsafe { (*this.cast::<Listener>()).owners.fetch_add(1, Relaxed) + 1 } }
unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    unsafe {
        let left = (*this.cast::<Listener>()).owners.fetch_sub(1, AcqRel) - 1;
        if left == 0 { drop(Box::from_raw(this.cast::<Listener>())) }
        left
    }
}
unsafe extern "system" fn event(this: *mut c_void, event: u32, _: usize, _: u32) -> HRESULT {
    let me = unsafe { &*this.cast::<Listener>() };
    let news = match MF_MEDIA_ENGINE_EVENT(event as i32) {
        MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA => READY,
        MF_MEDIA_ENGINE_EVENT_ERROR => FAILED,
        MF_MEDIA_ENGINE_EVENT_PLAYING | MF_MEDIA_ENGINE_EVENT_PAUSE | MF_MEDIA_ENGINE_EVENT_ENDED => CHANGED,
        _ => return S_OK,
    };
    unsafe { let _ = PostMessageW(Some(me.parent.h()), NEWS, WPARAM(me.id), LPARAM(news)); }
    S_OK
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::decode::samples::Folder;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    /// Two seconds of 8-bit silence.
    pub fn wav() -> Vec<u8> {
        let (rate, len) = (8000u32, 16_000u32);
        let mut f = b"RIFF".to_vec();
        f.extend((36 + len).to_le_bytes()); f.extend(b"WAVEfmt "); f.extend(16u32.to_le_bytes()); f.extend(1u16.to_le_bytes()); f.extend(1u16.to_le_bytes());
        f.extend(rate.to_le_bytes()); f.extend(rate.to_le_bytes()); f.extend(1u16.to_le_bytes()); f.extend(8u16.to_le_bytes()); f.extend(b"data"); f.extend(len.to_le_bytes());
        f.extend(vec![128; len as usize]); f
    }
    /// Two seconds of a plain red film without sound, 320 x 180.
    pub fn mp4(to: &Path) -> Result<()> {
        prepare()?;
        let pair = |a: u32, b: u32| (a as u64) << 32 | b as u64;
        unsafe {
            let writer = MFCreateSinkWriterFromURL(PCWSTR(mbw_win::wide(to.to_str().unwrap()).as_ptr()), None, None)?;
            let kind = |format: &GUID| -> Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?; t.SetGUID(&MF_MT_SUBTYPE, format)?; t.SetUINT32(&MF_MT_AVG_BITRATE, 400_000)?; t.SetUINT32(&MF_MT_INTERLACE_MODE, 2)?;
                t.SetUINT64(&MF_MT_FRAME_SIZE, pair(320, 180))?; t.SetUINT64(&MF_MT_FRAME_RATE, pair(10, 1))?; t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?; Ok(t)
            };
            let stream = writer.AddStream(&kind(&MFVideoFormat_H264)?)?;
            writer.SetInputMediaType(stream, &kind(&MFVideoFormat_RGB32)?, None)?;
            writer.BeginWriting()?;
            for i in 0..20 {
                let len = 320 * 180 * 4; let buffer = MFCreateMemoryBuffer(len)?; let mut p = std::ptr::null_mut();
                buffer.Lock(&mut p, None, None)?; std::slice::from_raw_parts_mut(p.cast::<u32>(), len as usize / 4).fill(0xFFFF_0000); buffer.Unlock()?; buffer.SetCurrentLength(len)?;
                let sample = MFCreateSample()?; sample.AddBuffer(&buffer)?; sample.SetSampleTime(i * 1_000_000)?; sample.SetSampleDuration(1_000_000)?; writer.WriteSample(stream, &sample)?;
            }
            writer.Finalize()
        }
    }
    /// Handles this thread's messages until news of `player` arrives, and tells how long that took.
    fn next_news(id: usize, limit: Duration) -> Option<isize> {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            let mut m = MSG::default();
            while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() { if m.message == NEWS && m.wParam.0 == id { return Some(m.lParam.0) }
                unsafe { DispatchMessageW(&m); }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    }
    /// What Windows shows in the window, with everything other programs and the graphics card have drawn into it.
    fn seen<const N: usize>(w: Win, points: [(i32, i32); N]) -> [[u8; 3]; N] {
        use windows::Win32::Foundation::HWND; use windows::Win32::Graphics::Gdi::*;
        #[link(name = "user32")] unsafe extern "system" { fn PrintWindow(w: HWND, to: HDC, flags: u32) -> i32; }
        unsafe {
            let screen = GetDC(None); let dc = CreateCompatibleDC(Some(screen)); let b = CreateCompatibleBitmap(screen, 400, 400); let before = SelectObject(dc, b.into());
            assert_ne!(PrintWindow(w.h(), dc, 2), 0);
            let colours = points.map(|(x, y)| { let c = GetPixel(dc, x, y).0.to_le_bytes(); [c[0], c[1], c[2]] });
            SelectObject(dc, before); let _ = DeleteObject(b.into()); let _ = DeleteDC(dc); ReleaseDC(None, screen); colours
        }
    }
    fn window() -> Win { mbw_win::pump::window(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, WS_POPUP | WS_CLIPCHILDREN, "test").unwrap() }
    fn play(file: &Path) -> (Win, Option<Player>, Option<isize>) {
        let w = window(); let t = Instant::now();
        let p = match Player::open(w, file) { Ok(p) => p, Err(e) => { println!("open: {e:?}"); return (w, None, None) } };
        unsafe { p.engine.SetMuted(true).unwrap() }
        let news = next_news(p.id, Duration::from_secs(20)); println!("{news:?} after {:?}", t.elapsed());
        (w, Some(p), news)
    }

    #[test] fn sound_plays_pauses_and_ends() {
        let d = Folder::new("sound"); let file: PathBuf = d.file("a #1 100%.wav", wav());
        let (_w, p, news) = play(&file); let p = p.unwrap(); assert_eq!(news, Some(READY));
        println!("{:?} video {:?}", p.progress(), p.video());
        assert!((p.progress().length - 2.0).abs() < 0.1); assert_eq!(p.video(), None);
        let t = Instant::now(); while p.progress().at < 0.2 && t.elapsed().as_secs() < 10 { next_news(0, Duration::from_millis(20)); } println!("{:?}", p.progress());
        p.toggle(); next_news(0, Duration::from_millis(200)); let a = p.progress(); next_news(0, Duration::from_millis(200)); assert!(a.paused && a == p.progress(), "{a:?}");
        p.seek(0.95); p.toggle(); let t = Instant::now(); while !p.progress().paused && t.elapsed().as_secs() < 10 { next_news(0, Duration::from_millis(20)); } println!("end {:?}", p.progress());
        std::fs::remove_file(&file).unwrap(); println!("deleted while open");
    }
    #[test] fn video() {
        let d = Folder::new("video"); let file = d.0.join("a.mp4"); if let Err(e) = mp4(&file) { println!("no encoder: {e:?}"); return }
        let (w, p, news) = play(&file); let p = p.unwrap(); assert_eq!(news, Some(READY)); println!("{:?} video {:?}", p.progress(), p.video());
        assert_eq!(p.video(), Some((320, 180)));
        p.place(Rect { left: 0, top: 0, right: 320, bottom: 180 });
        // Beside all monitors, so that Windows really draws it but nobody sees it.
        let x = mbw_win::monitors::all().iter().map(|m| m.rect.right).max().unwrap() + 500;
        unsafe { SetWindowPos(w.h(), None, x, 0, 320, 180, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW).unwrap(); }
        next_news(0, Duration::from_millis(1000)); println!("{:?}", p.progress()); assert!(p.progress().at > 0.3);
        let seen = seen(w, [(5, 5), (160, 90), (310, 170)]); println!("{seen:02x?}"); assert!(seen.iter().all(|c| c[0] > 200 && c[1] < 60 && c[2] < 60), "red as in the file");
        unsafe { println!("rendered {:?} dropped {:?}", p.engine.GetStatistics(MF_MEDIA_ENGINE_STATISTIC(0)), p.engine.GetStatistics(MF_MEDIA_ENGINE_STATISTIC(1))); }
        std::fs::remove_file(&file).unwrap();
    }
    #[test] fn what_cannot_be_played() {
        let d = Folder::new("noplay"); let (_w, p, news) = play(&d.file("a.mp4", "this is no film")); println!("{} {news:?}", p.is_some()); assert!(p.is_none() || news == Some(FAILED));
        assert!(play(&d.0.join("missing.mp3")).1.is_none());
    }
}
