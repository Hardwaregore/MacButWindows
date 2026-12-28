//! Answers the engine's questions about the outside world, inside the hook callback.
//! Only calls that send no window messages: another program that hangs cannot stall the keyboard here.
use crate::{Win, apps, launch};
use mbw_core::context::{AppKind, Env, Name, Place, classify_app, classify_place, names_a_sheet};
use mbw_core::key::Vk;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use windows::Win32::Foundation::{CloseHandle, HWND, POINT};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetKeyState};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PWSTR;

/// A flag that goes out by itself, so a lost message or a dead helper can never keep keys swallowed.
pub struct Until(AtomicU64);
impl Until {
    pub const fn never() -> Until { Until(AtomicU64::new(0)) }
    pub fn set(&self, ms: u64) { self.0.store(unsafe { GetTickCount64() } + ms, Relaxed) }
    pub fn clear(&self) { self.0.store(0, Relaxed) }
    pub fn is_on(&self) -> bool { let t = self.0.load(Relaxed); t != 0 && unsafe { GetTickCount64() } < t }
}
/// What the keyboard is lent to. `overlay` is set by the hook thread for 2 s when it asks for an area screenshot, then for 3 s at a time by the agent's reports.
/// `recording` counts only while a window of process `recorder` is in front.
pub struct Modes { pub overlay: Until, pub quick_look: Until, pub recording: Until, pub recorder: AtomicU32 }
pub static MODES: Modes = Modes { overlay: Until::never(), quick_look: Until::never(), recording: Until::never(), recorder: AtomicU32::new(0) };

/// Lives on the hook thread. `new_event` must be called once per key or mouse event.
pub struct Probe { cached: Option<(isize, u32, u32, AppKind)>, app: Option<AppKind>, place: Option<(Place, u64)>, /** `under_pointer`. The tests cannot move the pointer to where they need it. */ under: fn() -> Option<u32> }
impl Default for Probe { fn default() -> Probe { Probe { cached: None, app: None, place: None, under: under_pointer } } }

pub(crate) fn class(h: HWND) -> Name {
    if h.is_invalid() { return Name::EMPTY }
    let mut b = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut b) };
    Name::from_utf16(&b[..n.max(0) as usize])
}
/// File name of the program, lower case. Works on elevated programs too.
pub(crate) fn exe_name(pid: u32) -> Name {
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return Name::EMPTY };
        let (mut b, mut n) = ([0u16; 520], 520u32);
        let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n).is_ok();
        let _ = CloseHandle(p);
        if !ok { return Name::EMPTY }
        let s = &b[..n as usize];
        Name::from_utf16(&s[s.iter().rposition(|c| *c == b'\\' as u16).map_or(0, |i| i + 1)..])
    }
}

/// The process whose window is under the pointer.
fn under_pointer() -> Option<u32> {
    let (mut at, mut pid) = (POINT::default(), 0);
    unsafe { GetCursorPos(&mut at).is_ok() && GetWindowThreadProcessId(WindowFromPoint(at), Some(&mut pid)) != 0 }.then_some(pid)
}
/// Windows drops our click without an error if the window has higher rights, and the real one is already swallowed by then. So in doubt it is refused.
/// `elevated`: we have administrator rights, and no window is out of reach.
fn refuses(pid: impl FnOnce() -> Option<u32>, elevated: bool, is_higher: impl FnOnce(u32) -> bool) -> bool { !elevated && pid().is_none_or(is_higher) }
/// The window that gets every movement of the mouse while Windows' drag and drop runs [M]. The program that drags belongs to the thread in front, because the
/// press has just brought it there. None: Windows did not say.
fn is_drag(capture: Option<&str>) -> bool { capture.is_none_or(|class| class == "clipbrdwndclass") }
fn front_thread() -> Option<GUITHREADINFO> {
    let mut g = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    unsafe { GetGUIThreadInfo(0, &mut g) }.is_ok().then_some(g)
}

impl Probe {
    pub fn new_event(&mut self) { (self.app, self.place) = (None, None) }
    fn look(&mut self) -> (Place, u64) {
        *self.place.get_or_insert_with(|| unsafe {
            let Some(g) = front_thread().filter(|g| !g.hwndFocus.is_invalid()) else { return (Place::Other, 0) };
            let (f, menu) = (g.hwndFocus, (g.flags & (GUI_INMENUMODE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE)).0 != 0);
            (classify_place(class(f).as_str(), class(GetAncestor(f, GA_PARENT)).as_str(), class(GetAncestor(f, GA_ROOT)).as_str(), menu), f.0 as u64)
        })
    }
    /// Handles are reused, so the thread and the process must match as well. For a Store app that is the program inside the frame: it comes into its frame later
    /// than the frame comes up, and until then it is nobody's.
    pub(crate) fn kind(&mut self, h: HWND) -> AppKind {
        let (tid, pid) = (unsafe { GetWindowThreadProcessId(h, None) }, apps::process_behind(h));
        match self.cached {
            Some((w, t, p, a)) if (w, t, p) == (h.0 as isize, tid, pid) => a,
            _ => { let a = if tid == 0 { AppKind::Normal } else { classify_app(class(h).as_str(), exe_name(pid).as_str()) }; self.cached = Some((h.0 as isize, tid, pid, a)); a }
        }
    }
    pub fn foreground(&self) -> Win { unsafe { GetForegroundWindow() }.into() }
}
#[cfg(test)]
impl Probe { /** Wherever the pointer of the user is. */ pub(crate) fn over_our_own_window() -> Probe { Probe { under: || Some(std::process::id()), ..Probe::default() } } }
impl Env for Probe {
    fn place(&mut self) -> Place { self.look().0 }
    fn focus_id(&mut self) -> u64 { self.look().1 }
    fn app(&mut self) -> AppKind {
        if let Some(a) = self.app { return a }
        let a = self.kind(self.foreground().h()); self.app = Some(a);
        a
    }
    fn sys_down(&self, vk: Vk) -> bool { unsafe { GetAsyncKeyState(vk.0 as i32) < 0 } }
    fn caps_lock(&self) -> bool { unsafe { GetKeyState(0x14) & 1 != 0 } }
    fn overlay_active(&self) -> bool { MODES.overlay.is_on() }
    fn quick_look_open(&self) -> bool { MODES.quick_look.is_on() }
    fn recording(&self) -> bool {
        let mut pid = 0;
        MODES.recording.is_on() && unsafe { GetWindowThreadProcessId(self.foreground().h(), Some(&mut pid)) } != 0 && pid == MODES.recorder.load(Relaxed)
    }
    fn refuses_clicks(&mut self) -> bool {
        static ELEVATED: OnceLock<bool> = OnceLock::new();
        refuses(self.under, *ELEVATED.get_or_init(launch::is_elevated), launch::is_higher)
    }
    fn drag_distance(&self) -> (i32, i32) { unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) } }
    fn dragging(&mut self) -> bool { is_drag(front_thread().map(|g| class(g.hwndCapture)).as_ref().map(Name::as_str)) }
    fn sheet(&mut self) -> bool { names_a_sheet(title(self.foreground().h(), &mut [0; 512])) }
}
/// Reads Windows' own copy, so the program is not asked and cannot stall us.
fn title(h: HWND, b: &mut [u16; 512]) -> &[u16] { let n = unsafe { InternalGetWindowText(h, b) }; &b[..n.max(0) as usize] }

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn who_refuses_a_click() {
        for (pid, elevated, higher, want) in [(Some(7), false, true, true), (Some(7), false, false, false), (None, false, false, true), (Some(7), true, true, false), (None, true, true, false)] {
            assert_eq!(refuses(|| pid, elevated, |p| { assert_eq!(p, 7); higher }), want, "{pid:?}, elevated {elevated}, higher {higher}");
        }
        refuses(|| panic!("asked"), true, |_| panic!("asked"));
        // The same with Windows' own answers. Process 4 is the system, which has higher rights than any program, and this one is ours.
        let ask = |under| Probe { under, ..Probe::default() }.refuses_clicks(); let normal = !launch::is_elevated();
        assert_eq!([ask(|| Some(4)), ask(|| None), ask(|| Some(std::process::id()))], [normal, normal, false]);
    }
    /// Only reads. What is under the pointer and in front can change at any moment, because somebody is working here: so ask before and after.
    #[test] fn the_answers_are_those_of_windows() {
        let mut p = Probe::default(); assert_eq!(p.drag_distance(), unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) });
        fn steady<T: PartialEq, R>(what: impl Fn() -> T, mut answer: impl FnMut() -> R) -> Option<(T, R)> { (0..200).find_map(|_| { let before = what(); let a = answer(); if what() == before { Some((before, a)) } else { std::thread::sleep(std::time::Duration::from_millis(5)); None } }) }
        let pid = || unsafe { let (mut at, mut pid) = (POINT::default(), 0); GetCursorPos(&mut at).unwrap_or_default(); GetWindowThreadProcessId(WindowFromPoint(at), Some(&mut pid)); pid };
        let (under, refused) = steady(pid, || p.refuses_clicks()).unwrap(); assert_eq!(refused, !launch::is_elevated() && (under == 0 || launch::is_higher(under)));
        let (under, ours) = steady(pid, under_pointer).unwrap(); assert_eq!(ours.unwrap_or(0), under);
        let capture = || unsafe { let mut g = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() }; GetGUIThreadInfo(0, &mut g).ok().map(|_| class(g.hwndCapture).as_str().to_string()) };
        let (seen, drags) = steady(capture, || p.dragging()).unwrap(); assert_eq!(drags, seen.is_none_or(|c| c == "clipbrdwndclass"));
    }
    #[test] fn the_window_of_a_drag() { assert!(is_drag(Some(Name::from_utf16(&"CLIPBRDWNDCLASS".encode_utf16().collect::<Vec<_>>()).as_str())) && is_drag(None)); for other in ["", "directuihwnd", "chrome_widgetwin_1", "clipbrdwndclass2"] { assert!(!is_drag(Some(other))) } }
    /// These run in the hook.
    #[test] fn questions_for_a_click_are_quick() {
        let mut p = Probe::default(); let mut median = |f: fn(&mut Probe) -> bool| { f(&mut p); let mut t: Vec<_> = (0..2000).map(|_| { let s = std::time::Instant::now(); f(&mut p); s.elapsed() }).collect(); t.sort(); t[1000] };
        let t = [median(Env::refuses_clicks), median(Env::dragging)]; assert!(t.iter().all(|t| t.as_millis() < 5), "{t:?}");
    }
    /// A window that is never shown, of a thread that does not answer messages.
    #[test] fn the_title_of_a_window_that_hangs() {
        let (tell, told) = std::sync::mpsc::channel(); let (done, wait) = std::sync::mpsc::channel::<()>();
        let t = std::thread::spawn(move || unsafe { let h = CreateWindowExW(Default::default(), windows::core::w!("STATIC"), windows::core::w!("Budget - Google Sheets \u{2014} Mozilla Firefox"), WS_OVERLAPPED, 0, 0, 9, 9, None, None, None, None).unwrap(); tell.send(h.0 as isize).unwrap(); let _ = wait.recv(); let _ = DestroyWindow(h); });
        let h = HWND(told.recv().unwrap() as _); let start = std::time::Instant::now(); let mut b = [0; 512];
        assert!(names_a_sheet(title(h, &mut b))); assert!(start.elapsed().as_millis() < 100); assert!(title(HWND::default(), &mut b).is_empty()); drop(done); t.join().unwrap();
    }
    #[test] fn flags_go_out_by_themselves() {
        let u = Until::never(); assert!(!u.is_on()); u.set(80); assert!(u.is_on()); std::thread::sleep(std::time::Duration::from_millis(120)); assert!(!u.is_on());
        u.set(10_000); u.clear(); assert!(!u.is_on());
    }
}
