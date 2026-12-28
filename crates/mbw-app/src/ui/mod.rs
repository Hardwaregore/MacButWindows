//! The Slint windows, each in a process of its own with normal rights.
#![allow(unsafe_code)]
mod drives;
mod eject;
mod forcequit;
mod power;
#[cfg(all(test, debug_assertions))]
mod screen;
#[cfg(all(test, not(debug_assertions)))]
use i_slint_backend_testing as _; // or the compiler says that nobody needs it
mod settings;
slint::include_modules!();

use crate::pc::Pc;
use mbw_core::geom::Point;
use mbw_win::launch::{self, Claim, DesktopUser};
use mbw_win::{Win, apps, gdi, log, monitors};
use slint::ComponentHandle;
use slint::winit_030::{WinitWindowAccessor, winit};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::System::Threading::{CREATE_DEFAULT_ERROR_MODE, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::UI::Shell::FOLDERID_Windows;
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE};
use windows::core::{BOOL, PCWSTR, PWSTR};
use winit::platform::windows::{Color, WindowAttributesExtWindows, WindowExtWindows};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

pub fn settings() -> i32 { settings::run() }
pub fn force_quit() -> i32 { forcequit::run() }
pub fn eject() -> i32 { eject::run() }
pub fn power() -> i32 { power::run() }

const NO_WINDOW: &str = "This window could not be opened. Restart the PC and try again.";

/// What all windows do before they show anything. None: this process has nothing to do, because the window is open already or cannot be.
fn begin(claim: PCWSTR, title: &str) -> Option<Claim> {
    let Some(claim) = Claim::take(claim).or_else(|| take_over(claim, title, &launch::own_exe())) else { show_first(title); return None };
    if let Some(user) = DesktopUser::find() { log::start("ui", user) }
    if start_slint().is_ok() { return Some(claim) }
    launch::message(NO_WINDOW);
    None
}

/// The software renderer needs no graphics driver. The title bar has the colour of the window, as on a Mac.
fn start_slint() -> Result<(), slint::PlatformError> {
    let bar = if gdi::apps_use_dark() { DARK } else { LIGHT };
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(move |a| a.with_title_background_color(Some(bar)))
        .select()
}
/// `Look.window` in `look.slint`.
const DARK: Color = Color::from_rgb(0x1e, 0x1e, 0x20);
const LIGHT: Color = Color::from_rgb(0xff, 0xff, 0xff);
fn color_title(window: &slint::Window, c: slint::Color) { window.with_winit_window(|w| w.set_title_background_color(Some(Color::from_rgb(c.red(), c.green(), c.blue())))); }

/// In the middle of the monitor the user is working on. `size` is meant for 100 %. Call it before the window is shown.
fn centre(window: &slint::Window, size: (f32, f32)) {
    let at = middle(monitors::under_pointer(), size);
    window.set_position(slint::PhysicalPosition::new(at.x, at.y));
}
fn middle(m: monitors::Monitor, (w, h): (f32, f32)) -> Point {
    let (w, h) = ((w * m.dpi as f32 / 96.) as i32, (h * m.dpi as f32 / 96.) as i32);
    // The title bar must stay on the monitor even if the window is too big for it.
    Point { x: m.work.left + (m.work.width() - w).max(0) / 2, y: m.work.top + (m.work.height() - h).max(0) / 2 }
}

/// Windows gives the focus to a new window only while the user works with the program that has started it. The engine has no window, so ask for it.
fn come_to_front<T: ComponentHandle + 'static>(ui: slint::Weak<T>) { ask_for_focus(ui, 50) }
fn ask_for_focus<T: ComponentHandle + 'static>(ui: slint::Weak<T>, tries: u32) {
    slint::Timer::single_shot(Duration::from_millis(20), move || {
        let Some(shown) = ui.upgrade().map(|ui| ui.window().with_winit_window(|w| w.is_visible() == Some(true)).unwrap_or(false)) else { return };
        if shown { if let Some(w) = ui.upgrade().and_then(|ui| ui.window().with_winit_window(handle).flatten()) { apps::activate(w); } } else if tries > 0 { ask_for_focus(ui, tries - 1) }
    });
}
fn handle(w: &winit::window::Window) -> Option<Win> { match w.window_handle().ok()?.as_raw() { RawWindowHandle::Win32(h) => Some(Win(h.hwnd.get())), _ => None } }

/// When answers count. The keys of the shortcut are still held when a window opens, and the Eject key lies right above the one that deletes:
/// somebody who hits it by mistake goes on typing, and his next Return must not eject or shut down anything. So until he pauses, nothing counts except Cancel.
#[derive(Default)]
struct Settling { waited: Duration, quiet: Duration, held: Duration }
impl Settling {
    const FIRST: Duration = Duration::from_millis(400);
    const PAUSE: Duration = Duration::from_millis(300);
    /// Should Windows believe for ever that a key is held, the window must still work. It never takes the repeats of a held key.
    const STUCK: Duration = Duration::from_secs(3);
    const TICK: Duration = Duration::from_millis(100);
    /// Called every `TICK`. True when answers count.
    fn tick(&mut self, pc: &dyn Pc) -> bool {
        self.waited += Self::TICK;
        (self.quiet, self.held) = if pc.keys_held() { (Duration::ZERO, self.held + Self::TICK) } else { (self.quiet + Self::TICK, Duration::ZERO) };
        self.waited >= Self::FIRST && self.quiet >= Self::PAUSE || self.held >= Self::STUCK
    }
    /// A key has reached the window. `tick` does not see short ones.
    fn typed(&mut self) { self.quiet = Duration::ZERO }
}

/// The window that is open belongs to another copy of the app, for example to the version before an update, and knows nothing of ours: it is closed.
/// None: it belongs to this copy, or does not close.
fn take_over(claim: PCWSTR, title: &str, own: &Path) -> Option<Claim> {
    let w = window_of_ours(title).filter(|w| exe_of(owner(*w)).is_some_and(|e| !same_path(&e, own)))?;
    unsafe { PostMessageW(Some(w.h()), WM_CLOSE, WPARAM(0), LPARAM(0)) }.ok()?;
    (0..60).find_map(|_| { std::thread::sleep(Duration::from_millis(50)); Claim::take(claim) })
}

/// The window is open already, in another process: bring it to the front.
fn show_first(title: &str) {
    for _ in 0..40 { // it may still be starting
        if let Some(w) = window_of_ours(title) { apps::activate(w); return }
        std::thread::sleep(Duration::from_millis(50));
    }
}
/// Any program can give its window our title, so the program's name must be right too.
fn window_of_ours(title: &str) -> Option<Win> {
    struct Search { title: Vec<u16>, found: Vec<HWND> }
    unsafe extern "system" fn each(w: HWND, search: LPARAM) -> BOOL {
        let search = unsafe { &mut *(search.0 as *mut Search) };
        let mut text = [0u16; 64];
        // Asks no other process: the text comes from Windows' own list.
        let n = unsafe { GetWindowTextW(w, &mut text) } as usize;
        if text[..n] == search.title[..] && unsafe { IsWindowVisible(w) }.as_bool() { search.found.push(w) }
        true.into()
    }
    let mut s = Search { title: title.encode_utf16().collect(), found: vec![] };
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&raw mut s as isize)) };
    s.found.into_iter().map(Win::from).find(|w| { let pid = owner(*w); pid != std::process::id() && exe_of(pid).is_some_and(|e| is_ours(&e)) })
}

/// The process of a window, 0 if the window is gone.
fn owner(w: Win) -> u32 { let mut pid = 0; unsafe { GetWindowThreadProcessId(w.h(), Some(&mut pid)) }; pid }
fn exe_of(pid: u32) -> Option<PathBuf> { exe_of_process(&own(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?)) }
fn exe_of_process(p: &OwnedHandle) -> Option<PathBuf> {
    let mut b = vec![0u16; 32768];
    let mut n = b.len() as u32;
    unsafe { QueryFullProcessImageNameW(raw(p), PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n) }.ok()?;
    Some(OsString::from_wide(&b[..n as usize]).into())
}
fn same_path(a: &Path, b: &Path) -> bool { !a.as_os_str().is_empty() && a.as_os_str().eq_ignore_ascii_case(b) }
/// One of our own processes, also from another copy of the app.
fn is_ours(exe: &Path) -> bool {
    // An update renames the program of a window that is open to "MacButWindows.<number>.old".
    let name = exe.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    name.strip_prefix("macbutwindows.").is_some_and(|n| n == "exe" || n.ends_with(".old")) || same_path(exe, &launch::own_exe())
}

/// Every process with the one that started it.
fn processes() -> Vec<(u32, u32)> {
    let Ok(list) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }).map(own) else { return vec![] };
    let mut p = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut all = vec![];
    let mut more = unsafe { Process32FirstW(raw(&list), &mut p) }.is_ok();
    while more {
        all.push((p.th32ProcessID, p.th32ParentProcessID));
        more = unsafe { Process32NextW(raw(&list), &mut p) }.is_ok();
    }
    all
}

/// Ready to start, by the rules of DESIGN 13.3: the full path, asked from Windows, and not our own "no error boxes" setting.
fn explorer() -> Option<Command> {
    let mut c = Command::new(explorer_exe()?);
    c.creation_flags(CREATE_DEFAULT_ERROR_MODE.0);
    Some(c)
}
fn explorer_exe() -> Option<PathBuf> { Some(launch::known_folder(&FOLDERID_Windows)?.join("explorer.exe")) }
/// False if there is no such folder.
fn open_folder(dir: &Path) -> bool { dir.is_dir() && explorer().is_some_and(|mut e| e.arg(dir).spawn().is_ok()) }

fn own(h: HANDLE) -> OwnedHandle { unsafe { OwnedHandle::from_raw_handle(h.0) } }
fn raw(h: &OwnedHandle) -> HANDLE { HANDLE(h.as_raw_handle()) }

#[cfg(test)]
mod tests {
    use super::*;
    use mbw_core::geom::Rect;
    #[test] fn the_window_opens_in_the_middle_and_never_above_the_monitor() {
        let m = |left, top, right, bottom, dpi| monitors::Monitor { handle: 0, rect: Rect { left, top, right, bottom }, work: Rect { left, top, right, bottom }, dpi, primary: false };
        assert_eq!(middle(m(0, 0, 3440, 1380, 120), (800., 400.)), Point { x: 1220, y: 440 });
        assert_eq!(middle(m(-3840, -200, 0, 1960, 144), (800., 400.)), Point { x: -2520, y: 580 });
        assert_eq!(middle(m(-3840, -200, 0, 1960, 144), (8000., 4000.)), Point { x: -3840, y: -200 });
    }
    #[test] fn nothing_counts_until_the_user_pauses() {
        // Each letter is 100 ms: `.` no key is held, `H` one is, `t` a short one has come between two looks. The result: when answers count.
        let ready = |keys: &str| { let (pc, mut s) = (crate::pc::tests::Pretend::new(), Settling::default()); keys.chars().position(|k| { pc.hold(k == 'H'); if k == 't' { s.typed() } s.tick(pc) }).map(|i| (i + 1) * 100) };
        assert_eq!(ready("........"), Some(400)); assert_eq!(ready("HH......"), Some(500), "the shortcut is released"); assert_eq!(ready(&"H.".repeat(50)), None, "all keys are up in between"); assert_eq!(ready(&"t.".repeat(50)), None);
        assert_eq!(ready(&format!("{}...", "t.H..".repeat(9))), Some(4600), "300 ms after the last key"); assert_eq!(ready(&"H".repeat(40)), Some(3000), "a key that never comes up"); assert_eq!(ready(&"HHHHHHHHHHHHHHHHHHHHHHHHHHHHH.".repeat(2)), None);
    }
    #[test] fn processes_and_their_programs() {
        let me = std::process::id();
        assert!(processes().iter().any(|(pid, parent)| *pid == me && *parent != 0));
        assert!(same_path(&exe_of(me).unwrap(), &launch::own_exe())); assert!(is_ours(&launch::own_exe())); assert!(is_ours(Path::new(r"D:\Old\macbutwindows.EXE"))); assert!(is_ours(Path::new(r"C:\Program Files\MacButWindows\MacButWindows.0123456789abcdef.old"))); assert!(!is_ours(Path::new(r"C:\x\MacButWindows.txt")));
        assert!(!is_ours(Path::new(r"C:\Windows\explorer.exe"))); assert!(!same_path(Path::new(""), Path::new(""))); assert_eq!(exe_of(0), None);
    }
    #[test] fn explorer_is_started_by_its_full_path() {
        let e = explorer_exe().unwrap(); assert!(e.is_absolute() && e.is_file()); assert_eq!(explorer().unwrap().get_program(), e.as_os_str());
        assert!(!open_folder(Path::new(r"C:\there\is\no\such\folder")));
    }
    /// This program again, as another copy of the app: it shows a window beside all monitors and holds the claim until the window is closed.
    #[test] #[ignore = "started by the other tests"] fn a_window_of_another_copy() {
        use windows::Win32::UI::WindowsAndMessaging::*;
        let Ok(title) = std::env::var("MBW_TEST_TITLE") else { return };
        let name = mbw_win::wide(&format!("Local\\{title}")); let _claim = Claim::take(PCWSTR(name.as_ptr())).unwrap();
        let w = mbw_win::pump::window(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, WS_POPUP, &title).unwrap();
        unsafe { SetWindowPos(w.h(), None, -32000, -32000, 10, 10, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW).unwrap() }
        let end = std::time::Instant::now() + Duration::from_secs(20); let mut m = MSG::default();
        while std::time::Instant::now() < end { while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
            if m.message == WM_CLOSE { return }
            unsafe { DispatchMessageW(&m); }
        } std::thread::sleep(Duration::from_millis(5)) }
    }
    #[test] fn a_window_of_the_version_before_is_closed() {
        let title = format!("mbw-test-window-{}", std::process::id()); let name = mbw_win::wide(&format!("Local\\{title}")); let name = PCWSTR(name.as_ptr()); let own = launch::own_exe();
        let mut c = Command::new(&own).args(["--ignored", "--exact", "ui::tests::a_window_of_another_copy"]).env("MBW_TEST_TITLE", &title).stdout(std::process::Stdio::null()).spawn().unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(10); while window_of_ours(&title).is_none() && std::time::Instant::now() < end { std::thread::sleep(Duration::from_millis(20)) }
        assert!(take_over(name, &title, &own).is_none(), "this copy's own window stays"); assert!(window_of_ours(&title).is_some() && c.try_wait().unwrap().is_none());
        assert!(take_over(name, &title, Path::new(r"C:\another\MacButWindows.exe")).is_some()); assert!(c.wait().unwrap().success());
    }
    #[test] fn a_title_alone_does_not_make_a_window_ours() { assert!(window_of_ours("MacButWindows test: no window has this title").is_none()); assert_eq!(owner(Win(0)), 0); }
}
