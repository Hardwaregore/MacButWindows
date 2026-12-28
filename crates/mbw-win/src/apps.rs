//! Which windows belong to which app, and bringing them forward.
//!
//! Nothing here sends a message to another window: a program that hangs must not stop us.
use crate::gdi::Image;
use crate::launch::{self, Com, own, raw, wide_path};
use crate::{Win, focus, inject, log, pump, wide};
use std::collections::HashMap;
use std::ffi::{OsString, c_void};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Interface, PCWSTR, PWSTR, s, w};

/// The desktop, the taskbars, Task View and Windows' own switcher. In lower case, like everything `focus::class` returns.
const SHELL: [&str; 6] = ["progman", "workerw", "shell_traywnd", "shell_secondarytraywnd", "xamlexplorerhostislandwindow", "xamlexplorerhostislandwindow_wasdk"];
const HOSTS: [&str; 13] = [
    "applicationframehost.exe", "consent.exe", "csrss.exe", "dwm.exe", "lockapp.exe", "logonui.exe", "searchapp.exe", "searchhost.exe", "shellexperiencehost.exe", "sihost.exe",
    "startmenuexperiencehost.exe", "textinputhost.exe", "winlogon.exe",
];
/// The frame around a Store app belongs to a system process. The app itself is the process behind its child window.
const FRAME: &str = "applicationframewindow";
const FRAME_CHILD: PCWSTR = w!("Windows.UI.Core.CoreWindow");

/// Window AppUserModelID, else process AppUserModelID, else the program's path in lower case.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct AppKey(pub String);
#[derive(Clone, Debug)]
pub struct App {
    pub key: AppKey,
    pub name: String,
    pub exe: PathBuf,
    /// The process that owns the app. For Store apps the one behind the frame, never the frame's; 0 if it cannot be found, as for some minimised ones.
    pub pid: u32,
    /// Front to back. Includes minimised windows, never "Ghost" windows.
    pub windows: Vec<Win>,
    pub hung: bool,
    /// `launch::is_higher`.
    pub higher: bool,
}

/// Every app with a window that Alt+Tab would show, front to back. About 1 ms; never call it on the hook thread.
pub fn list() -> Vec<App> {
    let mut apps: Vec<App> = vec![];
    for h in switchable(top_level) {
        let w = Win::from(h);
        if apps.iter().any(|a| a.windows.contains(&w)) { continue } // a hung window and its ghost
        let Some(owner) = Owner::of(h) else { continue }; // closed a moment ago
        let hung = unsafe { IsHungAppWindow(h) }.as_bool();
        match apps.iter_mut().find(|a| a.key == owner.key) {
            Some(app) => { app.windows.push(w); app.hung |= hung }
            None => apps.push(App { name: owner.name(h), higher: launch::is_higher(owner.pid), key: owner.key, exe: owner.exe, pid: owner.pid, windows: vec![w], hung }),
        }
    }
    apps
}
pub fn key_of(w: Win) -> Option<AppKey> { Owner::of(unghost(w.h())?).map(|o| o.key) }

/// None if nothing real is in front: desktop, taskbar, Start, a hidden or minimised window, or one of our `pump::CLASS` windows.
/// Settings and Force Quit are ordinary windows here.
pub fn front() -> Option<Win> { unghost(unsafe { GetForegroundWindow() }).filter(|h| is_real(*h)).map(Win::from) }
fn is_real(h: HWND) -> bool {
    let class = focus::class(h);
    let ours = class.as_str().eq_ignore_ascii_case(pump::CLASS);
    is_visible(h) && !unsafe { IsIconic(h) }.as_bool() && !ours && !SHELL.contains(&class.as_str()) && !is_host(process_behind(h))
}

/// The window a dialog or palette belongs to: its topmost owner that can be seen. For every other window the window itself.
pub fn main_window(w: Win) -> Win {
    let mut h = w.h();
    // An owner cannot be its own owner, but windows come and go while we look.
    for _ in 0..32 {
        match unsafe { GetWindow(h, GW_OWNER) } { Ok(o) if unsafe { IsWindowVisible(o) }.as_bool() => h = o, _ => break }
    }
    h.into()
}

/// Restores, picks the dialog in front of a disabled window, and tries `SetForegroundWindow`, then `inject::nudge` and again.
pub fn activate(w: Win) -> bool {
    let done = bring(w, |h| unsafe { SetForegroundWindow(h).as_bool().then(|| GetForegroundWindow()) }, inject::nudge);
    if !done && is_window(w) {
        log::note("apps: Windows kept another window in front", 0);
        let flash = FLASHWINFO { cbSize: size_of::<FLASHWINFO>() as u32, hwnd: w.h(), dwFlags: FLASHW_TRAY, uCount: 3, dwTimeout: 0 };
        unsafe { let _ = FlashWindowEx(&flash); }
    }
    done
}
/// `to_front` asks Windows. None: refused. Otherwise the window that is in front afterwards.
fn bring(w: Win, to_front: impl Fn(HWND) -> Option<HWND>, nudge: impl FnOnce()) -> bool {
    if !is_window(w) { return false }
    let (mut h, minimised) = (w.h(), unsafe { IsIconic(w.h()) }.as_bool());
    if minimised { unsafe { let _ = ShowWindowAsync(h, SW_RESTORE); } }
    if !unsafe { IsWindowEnabled(h) }.as_bool() {
        let dialog = unsafe { GetLastActivePopup(h) };
        // The dialog of a minimised window is hidden and comes back together with it.
        if minimised || unsafe { IsWindowVisible(dialog) }.as_bool() { h = dialog }
    }
    // Windows may say yes and only let the taskbar button blink, so look. Nothing in front means that the program has not reacted yet.
    // Some programs hand the focus on to another window of theirs. That is fine.
    let arrived = |front: HWND| front.is_invalid() || front == h || main_window(front.into()) == main_window(h.into());
    if to_front(h).is_some_and(arrived) { return true }
    nudge();
    to_front(h).is_some_and(arrived)
}

/// The shell and system hosts. Never closed, hidden or ended.
/// Explorer counts only for its desktop and taskbars, not for its folder windows.
pub fn is_protected(app: &App) -> bool {
    let program = app.exe.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    HOSTS.contains(&program.as_str()) || app.windows.iter().any(|w| SHELL.contains(&focus::class(w.h()).as_str()))
}

fn is_window(w: Win) -> bool { unsafe { IsWindow(Some(w.h())) }.as_bool() }
fn is_host(pid: u32) -> bool { HOSTS.contains(&focus::exe_name(pid).as_str()) }
/// Shown, and not kept back by Windows, like the windows on other desktops and Store apps in the background.
fn is_visible(h: HWND) -> bool {
    let mut cloaked = 0u32;
    unsafe {
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut cloaked).cast(), size_of_val(&cloaked) as u32);
        cloaked == 0 && IsWindowVisible(h).as_bool()
    }
}
/// The windows that count, front to back. `read` lists all windows there are.
fn switchable(mut read: impl FnMut() -> Vec<HWND>) -> Vec<HWND> {
    let mut found = vec![];
    // A dialog may open after `read`. Then the window behind it does not count any more and the dialog is not in the list, so the app
    // would be missing. Look again, but not for ever.
    for _ in 0..3 {
        let all = read();
        let mut newcomer = false;
        found.clear();
        for h in all.iter().filter_map(|h| unghost(*h)) {
            match stands_for(h) { Some(front) if front == h => found.push(h), Some(front) => newcomer |= !all.contains(&front), None => {} }
        }
        if !newcomer { break }
    }
    found
}
/// The rule of Alt+Tab: https://devblogs.microsoft.com/oldnewthing/20071008-00/?p=24863 . Our own panels are left out as well.
/// The window that counts for `h`: itself, or its dialog that was active last. None: `h` never counts.
fn stands_for(h: HWND) -> Option<HWND> {
    if !is_visible(h) || focus::class(h).as_str().eq_ignore_ascii_case(pump::CLASS) { return None }
    let style = WINDOW_EX_STYLE(unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } as u32);
    if style.contains(WS_EX_APPWINDOW) { return Some(h) }
    if style.contains(WS_EX_TOOLWINDOW) || style.contains(WS_EX_NOACTIVATE) { return None }
    // Of a window and its dialogs only the one in front counts.
    let mut last = unsafe { GetAncestor(h, GA_ROOTOWNER) };
    for _ in 0..32 {
        let next = unsafe { GetLastActivePopup(last) };
        if next == last { break }
        last = next;
        if unsafe { IsWindowVisible(next) }.as_bool() { break }
    }
    Some(last)
}
fn top_level() -> Vec<HWND> {
    unsafe extern "system" fn each(h: HWND, list: LPARAM) -> BOOL {
        unsafe { (*(list.0 as *mut Vec<HWND>)).push(h) };
        true.into()
    }
    let mut list: Vec<HWND> = vec![];
    unsafe { let _ = EnumWindows(Some(each), LPARAM(&raw mut list as isize)); }
    list
}
/// Windows covers a window that hangs with a picture of it, class `Ghost`, that belongs to a system process. This gives the real one.
/// The function that knows it is not documented. Without it such a picture is no window for us.
fn unghost(h: HWND) -> Option<HWND> {
    type RealWindow = unsafe extern "system" fn(HWND) -> HWND;
    static REAL: LazyLock<Option<RealWindow>> = LazyLock::new(|| unsafe {
        let f = GetProcAddress(GetModuleHandleW(w!("user32.dll")).ok()?, s!("HungWindowFromGhostWindow"))?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, RealWindow>(f))
    });
    if h.is_invalid() { return None }
    if focus::class(h).as_str() != "ghost" { return Some(h) }
    let real = unsafe { (*REAL)?(h) };
    (!real.is_invalid()).then_some(real)
}

fn is_explorer(exe: &Path) -> bool { exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("explorer.exe")) }

struct Owner { key: AppKey, pid: u32, exe: PathBuf }
impl Owner {
    /// None: the window is gone.
    fn of(h: HWND) -> Option<Owner> {
        let main = main_window(h.into()).h();
        let id = window_id(main);
        let mut pid = process_behind(main);
        if pid == 0 {
            if !is_window(h.into()) { return None }
            pid = id.as_deref().map_or(0, process_of_store_app);
        }
        let exe = program_of(pid);
        let key = id.or_else(|| process_id(pid)).unwrap_or_else(|| match exe.as_os_str().is_empty() {
            false => exe.to_string_lossy().to_lowercase(),
            true => format!("process {pid}"),
        });
        Some(Owner { key: AppKey(key), pid, exe })
    }
    /// What Start calls the app, else what the program calls itself. Looked up once per app.
    fn name(&self, h: HWND) -> String {
        static NAMES: Mutex<Option<HashMap<AppKey, String>>> = Mutex::new(None);
        let names = || NAMES.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(name) = names().as_ref().and_then(|n| n.get(&self.key)) { return name.clone() }
        let found = start_entry(&self.key, &self.exe).and_then(|e| entry_name(&e))
            .or_else(|| description(&self.exe))
            .or_else(|| self.exe.file_stem().map(|s| s.to_string_lossy().into_owned()));
        // Without a program there is only the title, and that changes.
        let Some(name) = found.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()) else { return title(h) };
        names().get_or_insert_default().insert(self.key.clone(), name.clone());
        name
    }
}
fn title(h: HWND) -> String {
    let mut b = [0u16; 128];
    let n = unsafe { GetWindowTextW(h, &mut b) }; // for windows of other programs Windows reads a copy and asks nobody
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}
/// 0 if the window is gone, and for the frame of a Store app that is not inside it at the moment. The hook asks this too: no call here waits for the other program.
pub(crate) fn process_behind(h: HWND) -> u32 {
    let mut pid = 0;
    let h = if focus::class(h).as_str() == FRAME { unsafe { FindWindowExW(Some(h), None, FRAME_CHILD, None) }.unwrap_or_default() } else { h };
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}
/// While a Store app is minimised its window is not in its frame but on its own, hidden.
fn process_of_store_app(id: &str) -> u32 {
    let class = FRAME_CHILD;
    let mut last = None;
    for _ in 0..64 {
        let Ok(h) = (unsafe { FindWindowExW(None, last, class, None) }) else { break };
        let pid = process_behind(h);
        if process_id(pid).as_deref() == Some(id) { return pid }
        last = Some(h);
    }
    0
}
fn window_id(h: HWND) -> Option<String> {
    let id = unsafe { SHGetPropertyStoreForWindow::<IPropertyStore>(h).ok()?.GetValue(&PKEY_AppUserModel_ID).ok()? }.to_string();
    (!id.is_empty()).then_some(id)
}
fn process_id(pid: u32) -> Option<String> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok().map(own)?;
    let (mut b, mut n) = ([0u16; 512], 512);
    unsafe { GetApplicationUserModelId(raw(&process), &mut n, Some(PWSTR(b.as_mut_ptr()))) }.ok().ok()?;
    Some(String::from_utf16_lossy(b.get(..(n as usize).checked_sub(1)?)?))
}
/// Empty if Windows does not say.
fn program_of(pid: u32) -> PathBuf {
    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }).map(own) else { return PathBuf::new() };
    let mut b = vec![0u16; 32768];
    let mut n = b.len() as u32;
    match unsafe { QueryFullProcessImageNameW(raw(&process), PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n) } { Ok(()) => OsString::from_wide(&b[..n as usize]).into(), Err(_) => PathBuf::new() }
}

/// The app in the Start menu's list of all apps. Needs COM for as long as it is used.
struct Entry { item: IShellItem, _com: Com } // dropped in this order
fn start_entry(key: &AppKey, exe: &Path) -> Option<Entry> {
    let id = if is_explorer(exe) { "Microsoft.Windows.Explorer" } else { &key.0 };
    // Any program can give its windows any id. One that looks like a path is not looked up, so that nobody can lead us to another place.
    if id.contains(['\\', '/', ':']) { return None }
    let com = Com::start();
    let item = unsafe { SHCreateItemInKnownFolder(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, PCWSTR(wide(id).as_ptr())) }.ok()?;
    Some(Entry { item, _com: com })
}
fn entry_name(e: &Entry) -> Option<String> {
    unsafe {
        let p = e.item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let name = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        name
    }
}
/// `FileDescription`, what the program file says about itself.
fn description(exe: &Path) -> Option<String> {
    let path = wide_path(exe);
    let path = PCWSTR(path.as_ptr());
    let size = unsafe { GetFileVersionInfoSizeW(path, None) };
    let mut info = vec![0u8; size as usize];
    if size == 0 { return None }
    unsafe { GetFileVersionInfoW(path, None, size, info.as_mut_ptr().cast()) }.ok()?;
    // Windows counts texts in letters and everything else in bytes. The file may be damaged, so the place must be inside.
    let look_up = |what: &str, unit: usize| {
        let (mut at, mut len) = (std::ptr::null_mut::<c_void>(), 0);
        let found = unsafe { VerQueryValueW(info.as_ptr().cast(), PCWSTR(wide(what).as_ptr()), &mut at, &mut len) }.as_bool();
        let start = (at as usize).checked_sub(info.as_ptr() as usize)?;
        if found { info.get(start..start.checked_add(len as usize * unit)?) } else { None }
    };
    look_up(r"\VarFileInfo\Translation", 1)?.as_chunks::<4>().0.iter().find_map(|&[a, b, c, d]| {
        let language = format!("{:04x}{:04x}", u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d]));
        let text = look_up(&format!(r"\StringFileInfo\{language}\FileDescription"), 2)?;
        let text: Vec<u16> = text.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|c| *c != 0).collect();
        Some(String::from_utf16_lossy(&text)).filter(|t| !t.trim().is_empty())
    })
}

/// 32-bit premultiplied pixels, `px` square. Slow the first time; call from a worker.
/// The picture from the Start menu, else the one in the program file, else Windows' picture for programs without one.
pub fn icon(app: &App, px: i32) -> Option<Image> {
    if !(1..=1024).contains(&px) { return None }
    let entry = start_entry(&app.key, &app.exe).and_then(|e| entry_icon(&e, px));
    entry.or_else(|| program_icon(&app.exe, px)).or_else(|| standard_icon(px))
}
fn entry_icon(e: &Entry, px: i32) -> Option<Image> {
    let factory: IShellItemImageFactory = e.item.cast().ok()?;
    let bitmap = Gdi(unsafe { factory.GetImage(SIZE { cx: px, cy: px }, SIIGBF_ICONONLY) }.ok()?);
    let mut image = read(&bitmap)?;
    // Not documented, and seen here: the colours are not premultiplied. A colour above its alpha proves it.
    if image.bgra.as_chunks::<4>().0.iter().any(|p| p[..3].iter().any(|c| *c > p[3])) { premultiply(&mut image.bgra) }
    Some(image)
}
fn program_icon(exe: &Path, px: i32) -> Option<Image> {
    let (path, mut file) = (wide_path(exe), [0u16; 260]);
    file.get_mut(..path.len())?.copy_from_slice(&path); // Windows takes no longer path here
    file_icon(&file, 0, px)
}
fn standard_icon(px: i32) -> Option<Image> {
    let mut place = SHSTOCKICONINFO { cbSize: size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() };
    unsafe { SHGetStockIconInfo(SIID_APPLICATION, SHGSI_ICONLOCATION, &mut place) }.ok()?;
    file_icon(&place.szPath, place.iIcon, px)
}
/// Windows picks the best size in the file and scales it smoothly.
fn file_icon(file: &[u16; 260], index: i32, px: i32) -> Option<Image> {
    let mut icon = [HICON::default()];
    let n = unsafe { PrivateExtractIconsW(file, index, px, px, Some(&mut icon), None, 0) };
    if n == 1 { icon_pixels(icon[0]) } else { None }
}

/// A bitmap that is deleted with this.
struct Gdi(HBITMAP);
impl Drop for Gdi { fn drop(&mut self) { unsafe { let _ = DeleteObject(self.0.into()); } } }

/// Takes the icon and destroys it.
fn icon_pixels(icon: HICON) -> Option<Image> {
    if icon.is_invalid() { return None }
    let mut info = ICONINFO::default();
    let known = unsafe { GetIconInfo(icon, &mut info) };
    unsafe { let _ = DestroyIcon(icon); }
    known.ok()?;
    let (colour, mask) = (Gdi(info.hbmColor), Gdi(info.hbmMask));
    let mut image = read(&colour)?;
    if image.bgra.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
        // An icon from before Windows XP: a second picture says where it can be seen, black for yes.
        let mask = read(&mask).filter(|m| m.bgra.len() == image.bgra.len())?;
        for (p, m) in image.bgra.as_chunks_mut::<4>().0.iter_mut().zip(mask.bgra.as_chunks::<4>().0) { p[3] = if m[0] == 0 { 255 } else { 0 } }
    }
    premultiply(&mut image.bgra);
    Some(image)
}
fn premultiply(bgra: &mut [u8]) {
    for p in bgra.as_chunks_mut::<4>().0 {
        let a = p[3] as u32;
        for c in &mut p[..3] { *c = ((*c as u32 * a + 127) / 255) as u8 }
    }
}
/// The pixels as they are, top row first.
fn read(bitmap: &Gdi) -> Option<Image> {
    let mut b = BITMAP::default();
    unsafe { GetObjectW(bitmap.0.into(), size_of::<BITMAP>() as i32, Some((&raw mut b).cast())) };
    let (w, h) = (u32::try_from(b.bmWidth).ok()?, u32::try_from(b.bmHeight).ok()?);
    if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) { return None }
    let header = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w as i32, biHeight: -(h as i32), biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() };
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    let rows = unsafe {
        let screen = GetDC(None);
        let rows = GetDIBits(screen, bitmap.0, 0, h, Some(bgra.as_mut_ptr().cast()), &mut BITMAPINFO { bmiHeader: header, ..Default::default() }, DIB_RGB_COLORS);
        ReleaseDC(None, screen);
        rows
    };
    (rows == h as i32).then_some(Image { w, h, bgra })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    use std::time::{Duration, Instant};
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;

    // Declared here, so that the crate needs no extra Windows feature for its tests.
    #[link(name = "user32")]
    unsafe extern "system" {
        fn CreateDesktopW(name: PCWSTR, device: PCWSTR, mode: *const u8, flags: u32, access: u32, security: *const u8) -> *mut u8;
        fn SetThreadDesktop(desktop: *mut u8) -> BOOL;
    }
    /// Runs `f` on a desktop that is never shown. Its windows can be visible without anybody seeing them, and `list` finds no others.
    fn on_private_desktop(f: impl FnOnce(&str) + Send + 'static) {
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!("mbw.apps.{}.{}", std::process::id(), N.fetch_add(1, Relaxed));
        std::thread::spawn(move || { enter(&name); f(&name) }).join().unwrap();
    }
    /// Makes the desktop, or opens it if it is there. It goes away with the last process that uses it.
    fn enter(name: &str) { assert!(unsafe { SetThreadDesktop(CreateDesktopW(PCWSTR(wide(name).as_ptr()), PCWSTR::null(), std::ptr::null(), 0, 0x1000_0000, std::ptr::null())) }.as_bool()) }
    fn wait_for(mut f: impl FnMut() -> bool) -> bool { let end = Instant::now() + Duration::from_secs(20); while Instant::now() < end { if f() { return true } std::thread::sleep(Duration::from_millis(10)) } false }

    const NORMAL: WINDOW_STYLE = WINDOW_STYLE(WS_OVERLAPPEDWINDOW.0 | WS_VISIBLE.0);
    const PLAIN: WINDOW_EX_STYLE = WINDOW_EX_STYLE(0);
    unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT { unsafe { DefWindowProcW(h, m, wp, lp) } }
    fn window(class: &str, ex: WINDOW_EX_STYLE, style: WINDOW_STYLE, parent: Option<HWND>) -> Win {
        // The first one to register a class decides for the whole process. With `proc` from here the message loops of the other tests would be deaf.
        if class == pump::CLASS { let _ = pump::window(WS_EX_TOOLWINDOW, WS_POPUP, "test").unwrap(); }
        unsafe {
            let (c, i) = (wide(class), GetModuleHandleW(None).unwrap());
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: i.into(), lpszClassName: PCWSTR(c.as_ptr()), ..Default::default() });
            CreateWindowExW(ex, PCWSTR(c.as_ptr()), w!("test"), style, 40, 40, 300, 200, parent, None, Some(i.into()), None).unwrap().into()
        }
    }
    fn set_id(w: Win, id: &str) { unsafe { let s: IPropertyStore = SHGetPropertyStoreForWindow(w.h()).unwrap(); s.SetValue(&PKEY_AppUserModel_ID, &PROPVARIANT::from(id)).unwrap(); s.Commit().unwrap(); } }
    /// The program names of the tests, so that `icon` and `is_protected` can be asked about apps that do not run.
    fn app(key: &str, exe: PathBuf) -> App { App { key: AppKey(key.into()), name: String::new(), exe, pid: 0, windows: vec![], hung: false, higher: false } }
    fn system(file: &str) -> PathBuf { launch::known_folder(&FOLDERID_Windows).unwrap().join(file) }

    /// Another program with a window on our desktop: a copy of this test program.
    struct Other { child: Child, dir: PathBuf }
    impl Other {
        fn start(desktop: &str, what: &str, parent: Win) -> Other { Other::named("Other App.exe", desktop, what, parent) }
        fn named(file: &str, desktop: &str, what: &str, parent: Win) -> Other {
            let dir = std::env::temp_dir().join(desktop); std::fs::create_dir_all(&dir).unwrap();
            let exe = dir.join(file); std::fs::copy(launch::own_exe(), &exe).unwrap();
            let child = Command::new(exe).args(["--ignored", "--exact", "apps::tests::other_program"]).envs([("MBW_DESKTOP", desktop), ("MBW_WHAT", what), ("MBW_PARENT", &parent.0.to_string())]).stdout(Stdio::null()).creation_flags(CREATE_NO_WINDOW.0).spawn().unwrap();
            Other { child, dir }
        }
    }
    impl Drop for Other { fn drop(&mut self) { let _ = self.child.kill(); let _ = self.child.wait(); wait_for(|| std::fs::remove_dir_all(&self.dir).is_ok()); } }
    #[test] #[ignore = "started by the other tests"] fn other_program() {
        let Ok(desktop) = std::env::var("MBW_DESKTOP") else { return };
        std::thread::spawn(move || unsafe {
            enter(&desktop);
            let parent = Win(std::env::var("MBW_PARENT").unwrap().parse().unwrap());
            match std::env::var("MBW_WHAT").unwrap().as_str() {
                "core" => { window("Windows.UI.Core.CoreWindow", PLAIN, WS_CHILD | WS_VISIBLE, Some(parent.h())); }
                _ => { window("MbwOther", PLAIN, NORMAL, None); }
            }
            SetTimer(None, 0, 30_000, None); let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).as_bool() && m.message != WM_TIMER { DispatchMessageW(&m); }
        }).join().unwrap();
    }

    #[test] fn only_real_windows_count() {
        on_private_desktop(|_| {
            let first = window("MbwA", PLAIN, NORMAL, None);
            let small = window("MbwA", PLAIN, NORMAL | WS_MINIMIZE, None);
            let tool = window("MbwA", WS_EX_TOOLWINDOW | WS_EX_APPWINDOW, NORMAL, None);
            window("MbwA", WS_EX_TOOLWINDOW, NORMAL, None); window("MbwA", WS_EX_NOACTIVATE, NORMAL, None); window("MbwA", PLAIN, WS_OVERLAPPEDWINDOW, None);
            window("Ghost", PLAIN, NORMAL, None); window(pump::CLASS, WS_EX_APPWINDOW, NORMAL, None); window("MbwA", PLAIN, NORMAL, Some(first.h()));
            let last = window("MbwA", PLAIN, NORMAL, None);
            let l = list(); assert_eq!(l.len(), 1, "{l:#?}"); let a = &l[0];
            // The window that `first` owns was active last, so it stands for both.
            assert_eq!(a.windows.iter().collect::<HashSet<_>>().len(), a.windows.len()); assert_eq!(a.windows[0], last); assert_eq!(a.windows.len(), 4); assert!(a.windows.contains(&small) && a.windows.contains(&tool));
            let popup = *a.windows.iter().find(|w| ![last, small, tool].contains(w)).unwrap(); assert!(popup != first && main_window(popup) == first && main_window(first) == first);
            assert_eq!((a.pid, &a.exe, a.hung, a.higher), (std::process::id(), &launch::own_exe(), false, false));
            assert_eq!(a.key.0, launch::own_exe().to_str().unwrap().to_lowercase()); assert_eq!(a.name, launch::own_exe().file_stem().unwrap().to_str().unwrap()); assert!(!is_protected(a));
            // The order is the one on the screen. A window takes its palettes along.
            unsafe { SetWindowPos(first.h(), Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE).unwrap() }; assert_eq!(list()[0].windows[0], popup);
        });
    }
    #[test] fn a_dialog_that_opens_while_we_look_hides_nothing() {
        on_private_desktop(|_| {
            let main = window("MbwA", PLAIN, NORMAL, None); let before = top_level(); let dialog = window("MbwA", PLAIN, NORMAL, Some(main.h()));
            let mut reads = 0; let found = switchable(|| { reads += 1; if reads == 1 { before.clone() } else { top_level() } });
            assert_eq!((found, reads), (vec![dialog.h()], 2));
            reads = 0; assert_eq!(switchable(|| { reads += 1; before.clone() }), []); assert_eq!(reads, 3, "it has to end");
            reads = 0; switchable(|| { reads += 1; top_level() }); assert_eq!(reads, 1, "normally one look is enough");
        });
    }
    #[test] fn windows_with_an_id_are_an_app_of_their_own() {
        on_private_desktop(|_| {
            let a = window("MbwA", PLAIN, NORMAL, None); let b = window("MbwA", PLAIN, NORMAL, None); let dialog = window("MbwA", PLAIN, NORMAL, Some(b.h()));
            set_id(b, "MacButWindows.Test.B"); let ids: Vec<_> = list().into_iter().map(|a| (a.key.0, a.windows)).collect();
            assert_eq!(ids, [("MacButWindows.Test.B".to_owned(), vec![dialog]), (launch::own_exe().to_str().unwrap().to_lowercase(), vec![a])]);
            assert_eq!(key_of(dialog), key_of(b)); assert_ne!(key_of(a), key_of(b));
            unsafe { DestroyWindow(b.h()).unwrap() }; assert_eq!(key_of(b), None); assert_eq!(key_of(Win(0)), None); assert_eq!(list().len(), 1);
        });
    }
    #[test] fn other_programs_and_store_apps() {
        on_private_desktop(|desktop| {
            let frame = window("ApplicationFrameWindow", PLAIN, NORMAL, None); set_id(frame, "MacButWindows.Test.Store");
            assert_eq!((list()[0].pid, list()[0].exe.clone()), (0, PathBuf::new()), "never the frame's own process");
            let (store, other) = (Other::start(&format!("{desktop}s"), "", Win(0)), Other::start(desktop, "other", Win(0))); drop(store);
            assert!(wait_for(|| list().len() == 2)); let l = list();
            let a = l.iter().find(|a| a.pid == other.child.id()).unwrap(); assert_eq!((a.name.as_str(), a.windows.len()), ("Other App", 1)); assert!(a.key.0.ends_with(r"\other app.exe") && a.exe.ends_with("Other App.exe"));
            drop(other); assert!(wait_for(|| list().len() == 1));
            let inside = Other::start(desktop, "core", frame); assert!(wait_for(|| list()[0].pid == inside.child.id())); assert_eq!(list()[0].key.0, "MacButWindows.Test.Store"); assert!(list()[0].exe.ends_with("Other App.exe"));
        });
    }
    /// How the hook recognises Windows' calculator: by the program inside the frame, as soon as it is there and only as long as it is.
    #[test] fn the_kind_of_a_store_app() {
        on_private_desktop(|desktop| {
            use mbw_core::context::AppKind::{Calculator, Normal};
            let frame = window("ApplicationFrameWindow", PLAIN, NORMAL, None); let mut p = focus::Probe::default(); assert_eq!([p.kind(frame.h()), p.kind(frame.h())], [Normal; 2], "still empty");
            let inside = Other::named("CalculatorApp.exe", desktop, "core", frame); assert!(wait_for(|| p.kind(frame.h()) == Calculator)); assert_eq!(p.kind(frame.h()), Calculator);
            assert_eq!(p.kind(window("MbwA", PLAIN, NORMAL, None).h()), Normal); assert_eq!((p.kind(frame.h()), p.kind(HWND::default())), (Calculator, Normal)); drop(inside); assert!(wait_for(|| p.kind(frame.h()) == Normal));
        });
    }
    #[test] fn a_window_that_hangs_is_reported() {
        on_private_desktop(|desktop| {
            let (desktop, (tx, rx)) = (desktop.to_owned(), std::sync::mpsc::channel());
            let hanging = std::thread::spawn(move || { enter(&desktop); let w = window("MbwA", PLAIN, NORMAL, None); tx.send(w).unwrap(); std::thread::sleep(Duration::from_secs(9)); });
            let w = rx.recv().unwrap(); assert!(!list()[0].hung);
            assert!(wait_for(|| list().iter().any(|a| a.hung))); let l = list(); assert_eq!((l.len(), &l[0].windows), (1, &vec![w])); hanging.join().unwrap();
        });
    }
    #[test] fn what_is_real_in_front() {
        on_private_desktop(|_| {
            let real = |class: &str, style| is_real(window(class, PLAIN, style, None).h());
            assert!(real("MbwA", NORMAL)); assert!(real("#32770", WS_POPUP | WS_VISIBLE));
            assert!(!real("MbwA", WS_OVERLAPPEDWINDOW), "hidden"); assert!(!real("MbwA", NORMAL | WS_MINIMIZE), "minimised");
            for class in ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "XamlExplorerHostIslandWindow", "XamlExplorerHostIslandWindow_WASDK", pump::CLASS] { assert!(!real(class, NORMAL), "{class}") }
            assert!(!is_real(HWND::default())); assert_eq!(unghost(window("Ghost", PLAIN, NORMAL, None).h()), None);
        });
    }
    #[test] fn bringing_a_window_forward() {
        on_private_desktop(|_| {
            // Plays Windows: writes down what it is asked for. `yes` says from which try on it agrees.
            let go = |w: Win, yes: usize, other: HWND| {
                let (tried, nudges) = (std::cell::RefCell::new(vec![]), std::cell::Cell::new(0));
                let done = bring(w, |h| { tried.borrow_mut().push(Win::from(h)); if tried.borrow().len() >= yes { Some(h) } else if other.is_invalid() { None } else { Some(other) } }, || nudges.set(nudges.get() + 1));
                (done, tried.into_inner(), nudges.get())
            };
            let (w, other) = (window("MbwA", PLAIN, NORMAL, None), window("MbwA", PLAIN, NORMAL, None)); let none = HWND::default();
            assert_eq!(go(w, 1, none), (true, vec![w], 0)); assert_eq!(go(w, 2, none), (true, vec![w; 2], 1)); assert_eq!(go(w, 3, none), (false, vec![w; 2], 1));
            assert_eq!(go(w, 2, other.h()), (true, vec![w; 2], 1), "it said yes, but another window stayed in front"); assert_eq!(go(w, 3, other.h()), (false, vec![w; 2], 1));
            assert!(bring(w, |_| Some(none), || panic!("the program has not reacted yet")));
            // A dialog takes the place of the window behind it, unless it cannot be seen.
            let dialog = window("MbwA", PLAIN, NORMAL, Some(w.h())); assert_eq!(go(w, 1, none).1, [w], "a palette does not");
            unsafe { let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(w.h(), false); } assert_eq!(go(w, 1, none).1, [dialog]); assert_eq!(go(w, 1, dialog.h()), (true, vec![dialog], 0));
            unsafe { let _ = ShowWindow(w.h(), SW_MINIMIZE); assert!(!IsWindowVisible(dialog.h()).as_bool()); } assert_eq!(go(w, 1, none).1, [dialog]);
            assert!(wait_for(|| { let mut m = MSG::default(); unsafe { while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); } !IsIconic(w.h()).as_bool() && IsWindowVisible(dialog.h()).as_bool() } }), "not restored");
            unsafe { DestroyWindow(w.h()).unwrap() }; assert_eq!(go(w, 1, none), (false, vec![], 0));
        });
    }
    #[test] fn windows_own_programs_are_protected() {
        for (exe, yes) in [(r"C:\Windows\System32\dwm.exe", true), (r"C:\X\SearchHost.exe", true), (r"C:\Windows\explorer.exe", false), (r"C:\X\dwm.exe.exe", false), ("", false)] { assert_eq!(is_protected(&app("x", exe.into())), yes, "{exe}") }
        on_private_desktop(|_| { let a = |class| App { windows: vec![window("MbwA", PLAIN, NORMAL, None), window(class, PLAIN, NORMAL, None)], ..app("x", r"C:\Windows\explorer.exe".into()) }; assert!(is_protected(&a("Shell_TrayWnd")) && is_protected(&a("Progman")) && !is_protected(&a("CabinetWClass"))) });
    }

    /// Only looks at the windows of this PC.
    #[test] fn the_apps_of_this_pc_make_sense() {
        let l = list(); let all: Vec<Win> = l.iter().flat_map(|a| a.windows.clone()).collect();
        assert_eq!(all.iter().collect::<HashSet<_>>().len(), all.len()); assert_eq!(l.iter().map(|a| &a.key).collect::<HashSet<_>>().len(), l.len());
        for a in &l { assert!(!a.name.is_empty() && !a.key.0.is_empty() && !a.windows.is_empty() && !is_protected(a)) }
        if let Some(w) = front() { assert!(key_of(w).is_some() || !is_window(w)) }
    }
    #[test] fn names_come_from_start_or_the_program() {
        let entry = |key: &str, exe| start_entry(&AppKey(key.into()), exe).and_then(|e| entry_name(&e));
        assert!(entry(r"c:\windows\explorer.exe", Path::new(r"C:\Windows\Explorer.EXE")).is_some_and(|n| !n.is_empty()));
        for id in ["Nobody.Has.This.Id", "", r"\\nowhere\x", "file://nowhere/x", r"c:\windows\system32\cmd.exe", "..", "\u{1F600}\u{0}"] { assert_eq!(entry(id, Path::new("")), None, "{id}") }
        assert!(description(&system("explorer.exe")).is_some_and(|n| n.contains("Explorer"))); for f in ["win.ini", "nothing.exe", ""] { assert_eq!(description(&system(f)), None) }
    }
    #[test] fn icons_have_the_right_size_and_are_premultiplied() {
        let is_good = |i: &Image, px: u32| (i.w, i.h, i.bgra.len()) == (px, px, (px * px * 4) as usize) && i.bgra.as_chunks::<4>().0.iter().all(|p| p[..3].iter().all(|c| *c <= p[3]));
        let seen = |i: &Image| i.bgra.as_chunks::<4>().0.iter().filter(|p| p[3] > 0).count() as u32 * 100 / (i.w * i.h);
        // A new icon, one from before Windows XP, one from the Start menu, and a program without any.
        for px in [16, 48, 120, 160, 256] { for (key, file) in [("x", "regedit.exe"), ("x", "winhlp32.exe"), ("x", "explorer.exe"), ("x", "System32/where.exe"), ("x", "nothing.exe"), ("x", "")] {
            let i = icon(&app(key, system(file)), px).unwrap_or_else(|| panic!("{file} {px}")); assert!(is_good(&i, px as u32) && (15..95).contains(&seen(&i)), "{file} {px}: {} %", seen(&i));
        } }
        let start = entry_icon(&start_entry(&AppKey(String::new()), Path::new("explorer.exe")).unwrap(), 160).unwrap(); assert!(is_good(&start, 160) && seen(&start) > 40);
        for px in [0, -5, 5000] { assert!(icon(&app("x", system("regedit.exe")), px).is_none()) }
        let mut p = [200, 100, 0, 128, 9, 9, 9, 0, 1, 2, 255, 255]; premultiply(&mut p); assert_eq!(p, [100, 50, 0, 128, 0, 0, 0, 0, 1, 2, 255, 255]);
    }
    /// Not a check: `cargo test --release -p mbw-win apps::tests::timings -- --ignored --nocapture`. Prints no names.
    #[test] #[ignore] fn timings() {
        let t = Instant::now(); let l = list(); println!("first: {} apps in {:?}", l.len(), t.elapsed());
        let mut v: Vec<_> = (0..500).map(|_| { let t = Instant::now(); list(); t.elapsed() }).collect(); v.sort(); println!("then: median {:?}, worst {:?}", v[250], v[499]);
        let mut v: Vec<_> = (0..500).map(|_| { let t = Instant::now(); key_of(l[0].windows[0]); t.elapsed() }).collect(); v.sort(); println!("key_of: median {:?}, worst {:?}", v[250], v[499]);
        for a in &l { let t = Instant::now(); let i = icon(a, 160); println!("icon: {:?}, {}", t.elapsed(), i.is_some()) }
    }
}
