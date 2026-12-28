//! What Explorer and Windows' shell know: the selected file, its icon, its thumbnail and what kind of file it is.
#![allow(unsafe_code)]
use mbw_win::gdi::Image;
use mbw_win::{Win, log, wide};
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use windows::Win32::Foundation::{FILETIME, HANDLE, HWND, SIZE};
use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_IDEFAULTANSICODEPAGE, LOCALE_NAME_SYSTEM_DEFAULT, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::SystemServices::{SFGAO_FOLDER, SFGAO_STREAM};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, PCWSTR, PWSTR, Result, w};

/// The first of `count` selected things. `path` is None for things that are no files, such as "This PC".
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Item { pub path: Option<PathBuf>, pub name: String, pub folder: bool, /** Opening it would start a cloud download. */ pub online_only: bool, pub count: u32 }

/// Own COM thread that knows Explorer. `ask` answers through the callback, newest request wins.
pub struct Selector { /** None only if Windows gave us no event. */ bell: Option<Arc<Bell>> }
impl Selector {
    pub fn start(answer: impl Fn(Option<Item>) + Send + 'static) -> Selector {
        let bell = Bell::new().map(Arc::new);
        if let Some(bell) = bell.clone() {
            std::thread::spawn(move || {
                let _com = Com::start(FOR_EXPLORER);
                let mut windows = None;
                look(&mut windows); // the first time takes a quarter of a second
                while bell.wait() { answer(look(&mut windows)) }
            });
        }
        Selector { bell }
    }
    pub fn ask(&self) { if let Some(b) = &self.bell { b.ring() } }
}
impl Drop for Selector { fn drop(&mut self) { if let Some(b) = &self.bell { b.over.store(true, Relaxed); b.ring() } } }

/// Explorer says which tab a folder belongs to only to a thread of this kind. To the other kind the answer is always `RPC_E_CANTCALLOUT_ININPUTSYNCCALL`.
/// Such a thread has to take messages while it waits, so it cannot simply sleep on a channel.
const FOR_EXPLORER: COINIT = COINIT_APARTMENTTHREADED;
/// An event that resets itself: if one question is waiting already, its answer will be new enough.
struct Bell { event: OwnedHandle, over: AtomicBool }
impl Bell {
    fn new() -> Option<Bell> { Some(Bell { event: unsafe { OwnedHandle::from_raw_handle(CreateEventW(None, false, false, None).ok()?.0) }, over: AtomicBool::new(false) }) }
    fn handle(&self) -> HANDLE { HANDLE(self.event.as_raw_handle()) }
    fn ring(&self) { let _ = unsafe { SetEvent(self.handle()) }; }
    /// False: nobody will ask again.
    fn wait(&self) -> bool { unsafe { CoWaitForMultipleHandles((COWAIT_DISPATCH_CALLS.0 | COWAIT_DISPATCH_WINDOW_MESSAGES.0) as u32, INFINITE, &[self.handle()]) }.is_ok() && !self.over.load(Relaxed) }
}

/// COM for the current thread, for as long as this lives.
struct Com { started: bool }
impl Com { fn start(model: COINIT) -> Com { Com { started: unsafe { CoInitializeEx(None, model) }.is_ok() } } }
impl Drop for Com { fn drop(&mut self) { if self.started { unsafe { CoUninitialize() } } } }

/// What is in front of the user.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Front { /** A folder window. */ Folder(Win), Desktop(Win), /** For a moment, while windows change. */ Nobody, Other }
pub(super) fn front() -> Front {
    unsafe {
        let w = GetForegroundWindow();
        if w.is_invalid() { return Front::Nobody }
        // After Explorer has closed a window, a hidden one of the same class can be left in front.
        if !IsWindowVisible(w).as_bool() { return Front::Other }
        match class(w).as_str() { "CabinetWClass" | "ExploreWClass" => Front::Folder(w.into()), "Progman" | "WorkerW" => Front::Desktop(w.into()), _ => Front::Other }
    }
}
fn class(w: HWND) -> String { let mut b = [0; 64]; let n = unsafe { GetClassNameW(w, &mut b) }; String::from_utf16_lossy(&b[..n.max(0) as usize]) }

fn look(windows: &mut Option<IShellWindows>) -> Option<Item> {
    for _ in 0..2 {
        if windows.is_none() { *windows = unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER) }.ok() }
        match selected(windows.as_ref()?, front()) {
            Ok(item) => return item,
            Err(_) => *windows = None, // Explorer has been restarted: once more with a new connection
        }
    }
    None
}
/// An error means that Explorer does not answer.
fn selected(windows: &IShellWindows, front: Front) -> Result<Option<Item>> {
    unsafe {
        match front {
            Front::Folder(w) => {
                let tab = FindWindowExW(Some(w.h()), None, w!("ShellTabWindowClass"), None).unwrap_or_default(); // the first one is the active one
                for i in 0..windows.Count()? {
                    let Ok(entry) = windows.Item(&VARIANT::from(i)) else { continue };
                    let is_front = entry.cast::<IWebBrowserApp>().and_then(|b| b.HWND()).is_ok_and(|h| h.0 == w.0);
                    if !is_front { continue }
                    let Ok(browser) = browser(&entry) else { continue };
                    if tab.is_invalid() || window_of(&browser) == Some(tab) { return Ok(view(&browser).and_then(|v| first_item(&v)).ok()) }
                }
                Ok(None)
            }
            Front::Desktop(_) => {
                let (empty, mut w) = (VARIANT::default(), 0);
                let entry = windows.FindWindowSW(&empty, &empty, SWC_DESKTOP, &mut w, SWFO_NEEDDISPATCH)?;
                Ok(browser(&entry).and_then(|b| view(&b)).and_then(|v| first_item(&v)).ok())
            }
            Front::Nobody | Front::Other => Ok(None),
        }
    }
}
fn browser(entry: &IDispatch) -> Result<IShellBrowser> { unsafe { entry.cast::<IServiceProvider>()?.QueryService(&SID_STopLevelBrowser) } }
/// The window of the tab. If Explorer does not say, Quick Look cannot work in folders, so that goes into the log, once.
fn window_of(browser: &IShellBrowser) -> Option<HWND> {
    static SAID: AtomicBool = AtomicBool::new(false);
    unsafe { browser.GetWindow() }.map_err(|e| if !SAID.swap(true, Relaxed) { log::note("Explorer does not say which tab this is", e.code().0 as i64) }).ok()
}
fn view(browser: &IShellBrowser) -> Result<IFolderView2> { unsafe { browser.QueryActiveShellView()?.cast() } }
/// An error also if nothing is selected.
fn first_item(view: &IFolderView2) -> Result<Item> { first_of(&unsafe { view.GetSelection(false) }?) }
fn first_of(items: &IShellItemArray) -> Result<Item> {
    unsafe {
        let (count, item) = (items.GetCount()?, items.GetItemAt(0)?);
        let what = item.GetAttributes(SFGAO_FOLDER | SFGAO_STREAM)?;
        let path = item.GetDisplayName(SIGDN_FILESYSPATH).ok().map(|p| PathBuf::from(take(p)));
        Ok(Item {
            name: take(item.GetDisplayName(SIGDN_NORMALDISPLAY)?).to_string_lossy().into_owned(),
            folder: what.contains(SFGAO_FOLDER) && !what.contains(SFGAO_STREAM), // a ZIP file is both
            online_only: path.as_deref().is_some_and(online_only),
            path, count,
        })
    }
}
fn take(p: PWSTR) -> OsString { unsafe { let s = OsString::from_wide(p.as_wide()); CoTaskMemFree(Some(p.0.cast())); s } }
/// Asks only the folder, so nothing is downloaded.
fn online_only(path: &Path) -> bool {
    let attributes = unsafe { GetFileAttributesW(PCWSTR(wide_path(path).as_ptr())) };
    attributes != INVALID_FILE_ATTRIBUTES && attributes & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_OFFLINE).0 != 0
}
fn wide_path(p: &Path) -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() }

// ---- Facts about one file. All of these can be slow: call them from a worker ----

/// Windows' small picture of the content. `cached`: only if it exists already, which takes about 10 ms. Otherwise it can take seconds.
pub(super) fn thumbnail(path: &Path, px: i32, cached: bool) -> Option<Image> { shell_image(path, px, if cached { SIIGBF_THUMBNAILONLY | SIIGBF_INCACHEONLY } else { SIIGBF_THUMBNAILONLY }) }
/// The icon Explorer shows for this file or folder.
pub(super) fn icon(path: &Path, px: i32) -> Option<Image> { shell_image(path, px, SIIGBF_ICONONLY) }
fn shell_image(path: &Path, px: i32, flags: SIIGBF) -> Option<Image> {
    let _com = Com::start(COINIT_APARTMENTTHREADED);
    unsafe {
        let source: IShellItemImageFactory = SHCreateItemFromParsingName(PCWSTR(wide_path(path).as_ptr()), None).ok()?;
        image_of(Bitmap(source.GetImage(SIZE { cx: px, cy: px }, flags).ok()?))
    }
}
/// The icon and the name of this kind of file. Only the name counts, the file is not touched and need not exist.
pub(super) fn kind(name: &str, folder: bool) -> (Option<Image>, String) {
    let _com = Com::start(COINIT_APARTMENTTHREADED);
    unsafe {
        let mut info = SHFILEINFOW::default();
        let attributes = if folder { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
        SHGetFileInfoW(PCWSTR(wide(name).as_ptr()), attributes, Some(&mut info), size_of::<SHFILEINFOW>() as u32, SHGFI_USEFILEATTRIBUTES | SHGFI_TYPENAME | SHGFI_SYSICONINDEX);
        let picture = || {
            let icon = SHGetImageList::<IImageList>(SHIL_JUMBO as i32).ok()?.GetIcon(info.iIcon, ILD_TRANSPARENT.0).ok()?;
            let mut parts = ICONINFO::default();
            let read = GetIconInfo(icon, &mut parts);
            let _ = DestroyIcon(icon);
            read.ok()?;
            let _mask = Bitmap(parts.hbmMask);
            image_of(Bitmap(parts.hbmColor))
        };
        (picture(), text(&info.szTypeName))
    }
}

struct Bitmap(HBITMAP);
impl Drop for Bitmap { fn drop(&mut self) { unsafe { let _ = DeleteObject(self.0.into()); } } }
fn image_of(bitmap: Bitmap) -> Option<Image> {
    unsafe {
        let mut b = BITMAP::default();
        if GetObjectW(bitmap.0.into(), size_of::<BITMAP>() as i32, Some((&raw mut b).cast())) == 0 { return None }
        let (w, h) = (b.bmWidth, b.bmHeight.abs());
        if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) { return None }
        let mut header = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() }, ..Default::default() };
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        let dc = GetDC(None);
        let rows = GetDIBits(dc, bitmap.0, 0, h as u32, Some(bgra.as_mut_ptr().cast()), &mut header, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        if rows != h { return None }
        repair_alpha(&mut bgra);
        Some(Image { w: w as u32, h: h as u32, bgra })
    }
}
/// Some of these pictures have no transparency at all, and in some the colours are not multiplied with it yet.
fn repair_alpha(bgra: &mut [u8]) {
    let pixels = bgra.as_chunks_mut::<4>().0;
    if pixels.iter().all(|p| p[3] == 0) { for p in pixels { p[3] = 255 } return }
    if !pixels.iter().any(|p| p[..3].iter().any(|c| *c > p[3])) { return }
    for p in pixels { for i in 0..3 { p[i] = ((p[i] as u32 * p[3] as u32 + 127) / 255) as u8 } }
}

/// Date and time as the user has set them in Windows. `filetime` counts 100 ns from 1601, as in `MetadataExt::last_write_time`.
pub(super) fn date(filetime: u64) -> String {
    let t = FILETIME { dwLowDateTime: filetime as u32, dwHighDateTime: (filetime >> 32) as u32 };
    let mut flags = FDTF_LONGDATE | FDTF_SHORTTIME;
    let mut b = [0u16; 200];
    unsafe { SHFormatDateTimeW(&t, Some(&mut flags), &mut b) };
    // Without the invisible marks for the direction of writing.
    text(&b).replace(['\u{200E}', '\u{200F}'], "")
}
/// Up to the closing zero.
fn text(b: &[u16]) -> String { String::from_utf16_lossy(b.split(|c| *c == 0).next().unwrap_or_default()) }
/// Text in the code page of this PC. `CP_ACP` would be wrong: our manifest makes it UTF-8.
pub(super) fn from_ansi(bytes: &[u8]) -> String {
    unsafe {
        let mut b = [0u16; 8];
        GetLocaleInfoEx(LOCALE_NAME_SYSTEM_DEFAULT, LOCALE_IDEFAULTANSICODEPAGE, Some(&mut b));
        let page = text(&b).parse().ok().filter(|p| *p != 0).unwrap_or(1252); // 0: this language has none
        let len = MultiByteToWideChar(page, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None).max(0) as usize;
        let mut wide = vec![0u16; len];
        MultiByteToWideChar(page, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, Some(&mut wide));
        String::from_utf16_lossy(&wide)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::samples::{self, Folder};
    use std::time::{Duration, Instant};
    use windows::Win32::Graphics::Imaging::GUID_ContainerFormatPng;

    /// Only reads what Explorer says, and prints no names.
    #[test] fn explorer_answers() {
        println!("front: {:?}", front());
        let (tx, rx) = std::sync::mpsc::channel();
        let s = Selector::start(move |i| tx.send(i.map(|i| (i.path.is_some(), i.folder, i.online_only, i.count))).unwrap());
        for _ in 0..3 { let t = Instant::now(); s.ask(); println!("{:?} after {:?}", rx.recv_timeout(Duration::from_secs(20)).unwrap(), t.elapsed()) }
        // Many questions at once get at least one answer, and few are left over.
        for _ in 0..100 { s.ask() } rx.recv_timeout(Duration::from_secs(20)).unwrap(); let more = std::iter::from_fn(|| rx.recv_timeout(Duration::from_millis(300)).ok()).count(); assert!(more < 100, "{more}");
    }
    /// The desktop and every folder window can be asked, whatever is in front now.
    #[test] fn the_desktop_and_open_windows_can_be_read() {
        let _com = Com::start(FOR_EXPLORER);
        let windows: IShellWindows = unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER) }.unwrap();
        let t = Instant::now(); let item = selected(&windows, Front::Desktop(Win::default())).unwrap(); println!("desktop: something selected: {} after {:?}", item.is_some(), t.elapsed());
        unsafe {
            // The same way as for the selection, but with all things on the desktop, since nothing may be selected now.
            let v = VARIANT::default(); let mut w = 0; let desktop = browser(&windows.FindWindowSW(&v, &v, SWC_DESKTOP, &mut w, SWFO_NEEDDISPATCH).unwrap()).unwrap();
            // Folders are told apart by this answer. It depends on the kind of thread, not on the folder, so the desktop shows it even if no folder is open.
            assert!(window_of(&desktop).is_some_and(|w| !w.is_invalid())); let desktop = view(&desktop).unwrap();
            println!("selection: {:?}", desktop.GetSelection(false).map(|_| ()));
            if desktop.ItemCount(SVGIO_ALLVIEW).unwrap() > 0 { let i = first_of(&desktop.Items(SVGIO_ALLVIEW).unwrap()).unwrap(); println!("on the desktop: {} things", i.count); assert!(i.count > 0 && !i.name.is_empty()) }
            for i in 0..windows.Count().unwrap() {
                let Ok(h) = windows.Item(&VARIANT::from(i)).and_then(|e| e.cast::<IWebBrowserApp>()).and_then(|b| b.HWND()) else { continue };
                let t = Instant::now(); let item = selected(&windows, Front::Folder(Win(h.0))).unwrap(); println!("window: {:?} after {:?}", item.map(|i| (i.path.is_some(), i.folder, i.count)), t.elapsed());
            }
        }
        assert_eq!(selected(&windows, Front::Other).unwrap(), None); assert_eq!(selected(&windows, Front::Folder(Win(1))).unwrap(), None);
    }
    /// A folder view of our own in a hidden window, because the user's windows are only read.
    #[test] fn the_selection_of_a_folder_view() {
        let d = Folder::new("view"); d.file("a.png", ""); d.file("b ü.txt", ""); std::fs::create_dir(d.0.join("c folder")).unwrap(); d.file("d.zip", b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
        let _com = Com::start(COINIT_APARTMENTTHREADED);
        unsafe {
            let w = mbw_win::pump::window(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, WS_POPUP, "test").unwrap();
            let b: IExplorerBrowser = CoCreateInstance(&ExplorerBrowser, None, CLSCTX_INPROC_SERVER).unwrap();
            b.Initialize(w.h(), &windows::Win32::Foundation::RECT { left: 0, top: 0, right: 400, bottom: 300 }, None).unwrap();
            b.BrowseToObject(&SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide_path(&d.0).as_ptr()), None).unwrap(), 0).unwrap();
            let end = Instant::now() + Duration::from_secs(10);
            let v: IFolderView2 = loop {
                let mut m = MSG::default(); while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); }
                if let Ok(v) = b.GetCurrentView::<IFolderView2>() && v.ItemCount(SVGIO_ALLVIEW).unwrap_or(0) == 4 { break v }
                assert!(Instant::now() < end, "the view did not fill"); std::thread::sleep(Duration::from_millis(20));
            };
            assert!(first_item(&v).is_err(), "nothing is selected");
            let mut seen = vec![];
            for i in 0..4 { v.SelectItem(i, (SVSI_SELECT.0 | SVSI_DESELECTOTHERS.0) as u32).unwrap(); let it = first_item(&v).unwrap(); assert_eq!(it.count, 1); assert!(!it.online_only); seen.push((it.path.unwrap(), it.folder)) }
            seen.sort(); assert_eq!(seen, ["a.png", "b ü.txt", "c folder", "d.zip"].map(|n| (d.0.join(n), n == "c folder")));
            for i in 0..3 { v.SelectItem(i, SVSI_SELECT.0 as u32).unwrap() } assert_eq!(first_item(&v).unwrap().count, 4);
            let _ = b.Destroy(); let _ = DestroyWindow(w.h());
        }
    }
    #[test] fn icons_and_kinds() {
        let filled = |i: &Image| i.bgra.as_chunks::<4>().0.iter().filter(|p| p[3] > 200).count() * 100 / (i.w * i.h) as usize;
        for (name, folder) in [("a.txt", false), ("no such kind.xyzzy", false), ("Holiday", true)] {
            let (i, kind) = kind(name, folder); let i = i.unwrap(); println!("{name}: {kind}, {} x {}, {} %", i.w, i.h, filled(&i)); assert!(!kind.is_empty() && i.w == i.h && i.w >= 48 && filled(&i) > 5);
            assert!(i.bgra.as_chunks::<4>().0.iter().all(|p| p[..3].iter().all(|c| *c <= p[3])));
        }
        let d = Folder::new("icons"); let f = d.file("a.txt", "x"); let i = icon(&f, 256).unwrap(); assert!(i.w <= 256 && filled(&i) > 5); assert!(icon(&d.0, 128).is_some()); assert!(icon(&d.0.join("missing"), 128).is_none());
        assert!(thumbnail(&f, 256, true).is_none());
        let png = d.file("a.png", samples::picture(&GUID_ContainerFormatPng, 600, 300, None).unwrap()); let t = Instant::now(); let i = thumbnail(&png, 256, false).unwrap(); println!("thumbnail after {:?}", t.elapsed());
        assert_eq!((i.w, i.h), (256, 128)); assert_eq!(&i.bgra[..4], [0, 0, 255, 255]);
        let t = Instant::now(); assert!(thumbnail(&png, 256, true).is_some()); println!("again after {:?}", t.elapsed());
    }
    #[test] fn alpha_is_repaired() {
        let repaired = |mut b: Vec<u8>| { repair_alpha(&mut b); b };
        assert_eq!(repaired(vec![1, 2, 3, 0, 9, 9, 9, 0]), [1, 2, 3, 255, 9, 9, 9, 255]);
        assert_eq!(repaired(vec![255, 0, 255, 128, 0, 0, 0, 0]), [128, 0, 128, 128, 0, 0, 0, 0]);
        assert_eq!(repaired(vec![100, 0, 128, 128, 7, 7, 7, 255]), [100, 0, 128, 128, 7, 7, 7, 255]);
    }
    #[test] fn dates_and_old_text() {
        let d = date(133_800_000_000_000_000); println!("{d}"); assert!(d.contains("24") && !d.contains('\0'), "{d}"); assert!(!d.contains('\u{200E}'));
        date(0); date(u64::MAX);
        println!("{}", from_ansi(b"Gr\xF6\xDFe \x80")); assert_eq!(from_ansi(b"plain"), "plain"); assert_eq!(from_ansi(b""), "");
    }
    #[test] fn files_in_the_cloud_are_recognised_by_their_attributes() {
        let d = Folder::new("cloud"); let f = d.file("a.txt", "x"); assert!(!online_only(&f)); assert!(!online_only(&d.0.join("missing")));
        // This is the one of the three marks that a program may set itself.
        unsafe { SetFileAttributesW(PCWSTR(wide_path(&f).as_ptr()), FILE_ATTRIBUTE_OFFLINE) }.unwrap(); assert!(online_only(&f));
    }
}
