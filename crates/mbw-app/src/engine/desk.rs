#![allow(unsafe_code)]
//! Quit, close, minimise, hide, window cycling and the app switcher. Own thread with a message loop.
//!
//! Other windows only get posted messages and requests that do not wait: a program that hangs must not stop us.
use super::switcher::Switcher;
use mbw_core::cmd::SwitchOp;
use mbw_win::apps::{self, App, AppKey, key_of, main_window};
use mbw_win::pump::{self, Handler, Mailbox};
use mbw_win::{Win, log};
use std::sync::mpsc::sync_channel;
use std::time::Duration;
use windows::Win32::Foundation::{ERROR_TIMEOUT, HWND, LPARAM, WPARAM};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::Result;

// Timers of the desk's own window.
/// While the switcher is open: apps may come and go.
const REFRESH: usize = 1;
const REFRESH_MS: u32 = 250;
/// After Quit: a program may ask whether to save.
const QUESTION: usize = 2;
const QUESTION_MS: u32 = 300;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeskMsg { Switch(SwitchOp), Cycle { back: bool }, CycleEnd, Quit, Close, Minimize, Hide, /** Session locked, app switched off: close the switcher. */ Reset }

pub fn start() -> Result<Mailbox<DeskMsg>> {
    let (tx, rx) = sync_channel(1);
    let work = move || {
        let ready = tx.clone();
        if let Err(e) = run(REAL, move |mail| { let _ = ready.send(Ok(mail)); }) { let _ = tx.try_send(Err(e)); }
    };
    std::thread::Builder::new().name("desk".into()).spawn(work)?;
    rx.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| Err(ERROR_TIMEOUT.into()))
}
fn run(world: World, ready: impl FnOnce(Mailbox<DeskMsg>)) -> Result<()> {
    let switcher = Switcher::new()?;
    let _watch = Watch::start();
    pump::run("MacButWindows desk", |w, mail| { ready(mail); Desk::new(w, switcher, world) })?;
    Ok(())
}

/// What decides about the focus. Tests put something else in its place, because they must not take the focus from the user.
#[derive(Clone, Copy)]
struct World { front: fn() -> Option<Win>, activate: fn(Win) -> bool }
const REAL: World = World { front: apps::front, activate: apps::activate };

/// Tells the desk which window came to the front. Windows calls us between two messages of this thread.
struct Watch(HWINEVENTHOOK);
impl Watch {
    fn start() -> Watch {
        unsafe extern "system" fn came(_: HWINEVENTHOOK, _: u32, h: HWND, _: i32, _: i32, _: u32, _: u32) { pump::with::<Desk, _>(|d| d.used(h.into())); }
        let hook = unsafe { SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(came), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS) };
        if hook.is_invalid() { log::note("desk: the order of the apps is only a guess", 0) }
        Watch(hook)
    }
}
impl Drop for Watch { fn drop(&mut self) { if !self.0.is_invalid() { unsafe { let _ = UnhookWinEvent(self.0); } } } }

/// A window to come back to. Windows gives the same handle to a new window one day, so the process must match as well.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Known { w: Win, pid: u32 }
impl Known {
    fn new(w: Win) -> Known { Known { w, pid: process(w) } }
    fn exists(&self) -> bool { self.pid != 0 && process(self.w) == self.pid }
    fn is_minimised(&self) -> bool { self.exists() && is_minimised(self.w) }
}

struct Desk {
    w: Win,
    world: World,
    switcher: Switcher,
    /// Windows in the order they were last in front, newest first. A closed one stays, so that its app keeps its place.
    recent: Vec<(AppKey, Win)>,
    cycle: Option<Cycle>,
    /// What cmd+H minimised, front to back. Windows that the user had minimised before are not in it.
    hidden: Vec<(AppKey, Vec<Known>)>,
    /// The app that was asked to quit, and the windows it had.
    quitting: Option<(AppKey, Vec<Win>)>,
}
struct Cycle { windows: Vec<Known>, at: usize }

impl Handler for Desk {
    type Msg = DeskMsg;
    fn on_msg(&mut self, m: DeskMsg) {
        match m {
            DeskMsg::Switch(op) => self.switch(op),
            DeskMsg::Cycle { back } => self.step_windows(back),
            DeskMsg::CycleEnd => self.cycle = None,
            DeskMsg::Quit => if let Some(app) = self.front_app() { self.quit(&app) },
            DeskMsg::Close => if let Some(w) = (self.world.front)() { post(w, WM_CLOSE, 0) },
            DeskMsg::Minimize => self.minimise(),
            DeskMsg::Hide => if let Some(app) = self.front_app() { self.hide(&app) },
            DeskMsg::Reset => { self.close_switcher(); self.cycle = None }
        }
    }
    fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> Option<isize> {
        if let Some(clicked) = self.switcher.on_window(w, msg, wp, lp) {
            if clicked { self.commit() }
            return Some(0);
        }
        if (w, msg) != (self.w, WM_TIMER) { return None }
        match wp {
            REFRESH => self.refresh(),
            QUESTION => self.answer(),
            _ => return None,
        }
        Some(0)
    }
}

impl Desk {
    fn new(w: Win, switcher: Switcher, world: World) -> Desk {
        // Nobody knows yet what was used when. The order on the screen is a good guess.
        let recent = apps::list().into_iter().flat_map(|a| mains(&a).into_iter().map(move |w| (a.key.clone(), w))).collect();
        Desk { w, world, switcher, recent, cycle: None, hidden: vec![], quitting: None }
    }

    // ---- Which app comes first ----

    fn used(&mut self, w: Win) {
        let w = main_window(w);
        let Some(key) = key_of(w) else { return };
        self.recent.retain(|(_, old)| *old != w);
        self.recent.insert(0, (key, w));
        self.recent.truncate(300);
        // The user has brought it back without us. If it is minimised again later, that was not cmd+H.
        if !is_minimised(w) { for (_, windows) in &mut self.hidden { windows.retain(|k| k.w != w) } }
    }
    /// The last used app first. Those that never came to the front since we started stay in the order on the screen.
    fn apps(&self) -> Vec<App> {
        let mut apps = apps::list();
        apps.sort_by_key(|a| self.recent.iter().position(|(key, _)| *key == a.key).unwrap_or(usize::MAX));
        apps
    }
    fn front_app(&self) -> Option<App> {
        let key = key_of((self.world.front)()?)?;
        apps::list().into_iter().find(|a| a.key == key && !apps::is_protected(a))
    }

    // ---- The switcher ----

    fn switch(&mut self, op: SwitchOp) {
        match op {
            SwitchOp::Open { back } => self.open(back),
            SwitchOp::Step { back, repeat } if self.switcher.is_open() => self.switcher.step(back, repeat),
            // After a click the panel is gone, but Command is still held: Tab opens it again. A Tab that is still held does not.
            SwitchOp::Step { back, repeat } => if !repeat { self.open(back) },
            SwitchOp::Quit => if let Some(app) = self.switcher.selected().cloned() { self.quit(&app) },
            SwitchOp::Hide => if let Some(app) = self.switcher.selected().cloned() { self.hide_or_show(&app) },
            SwitchOp::Cancel => self.close_switcher(),
            SwitchOp::Commit => self.commit(),
        }
    }
    fn open(&mut self, back: bool) {
        let front = (self.world.front)();
        if let Some(w) = front { self.used(w) }
        let apps = self.apps();
        let is_first = front.and_then(key_of).is_some_and(|key| apps.first().is_some_and(|a| a.key == key));
        self.switcher.open(apps, back);
        // With nothing in front, as on the desktop, the last used app is the one to go to, not the one before.
        if !back && !is_first { self.switcher.step(true, true) }
        if self.switcher.is_open() { pump::start_timer(self.w, REFRESH, REFRESH_MS) }
    }
    fn close_switcher(&mut self) {
        pump::stop_timer(self.w, REFRESH);
        self.switcher.close();
    }
    fn refresh(&mut self) {
        let apps = self.apps();
        self.switcher.update(apps);
        if !self.switcher.is_open() { self.close_switcher() }
    }
    /// Does nothing when the panel is closed: a click may have committed already.
    fn commit(&mut self) {
        let Some(key) = self.switcher.selected().map(|a| a.key.clone()) else { return };
        self.close_switcher();
        if let Some(app) = self.apps().into_iter().find(|a| a.key == key) { self.choose(&app); }
    }

    /// Brings all windows of the app forward, the newest in front. Minimised ones stay as they are, unless cmd+H did it or there are no others.
    fn choose(&mut self, app: &App) -> bool {
        let hidden: Vec<Win> = self.take_hidden(&app.key).iter().map(|k| k.w).collect();
        let all = mains(app);
        let mut open: Vec<Win> = all.iter().copied().filter(|w| !is_minimised(*w) || hidden.contains(w)).collect();
        if open.is_empty() { open = all }
        let newest = self.recent.iter().map(|(_, w)| *w).find(|w| open.contains(w)).or(open.first().copied());
        let Some(newest) = newest else { return false };
        let others: Vec<Win> = open.into_iter().filter(|w| *w != newest).collect();
        // From back to front, so that they keep their order.
        for w in others.iter().rev().filter(|w| hidden.contains(w)) { restore(*w) }
        if !(self.world.activate)(newest) { return false }
        self.used(newest);
        for w in others.iter().rev() { put_behind(*w, newest) }
        true
    }

    // ---- Hide ----

    /// The windows of the app that we have minimised and nobody has brought back since. They are forgotten here.
    fn take_hidden(&mut self, key: &AppKey) -> Vec<Known> {
        let Some(i) = self.hidden.iter().position(|(k, _)| k == key) else { return vec![] };
        self.hidden.swap_remove(i).1.into_iter().filter(Known::is_minimised).collect()
    }
    /// Minimised, not hidden: should we crash, the user finds the windows in the taskbar.
    fn hide(&mut self, app: &App) {
        let open: Vec<Win> = mains(app).into_iter().filter(|w| !is_minimised(*w)).collect();
        if open.is_empty() || apps::is_protected(app) { return }
        let front = (self.world.front)().map(main_window);
        let mut hidden: Vec<Known> = open.iter().map(|w| Known::new(*w)).collect();
        hidden.extend(self.take_hidden(&app.key));
        self.hidden.retain(|(_, windows)| windows.iter().any(Known::exists));
        self.hidden.push((app.key.clone(), hidden));

        // The window in front goes last, or the focus would jump to one that is about to vanish.
        for w in open.iter().filter(|w| Some(**w) != front) { show(*w, SW_SHOWMINNOACTIVE) }
        let Some(front) = front.filter(|w| open.contains(w)) else { return };
        let next = self.apps().into_iter().find(|a| a.key != app.key && mains(a).iter().any(|w| !is_minimised(*w)));
        let moved_on = next.is_some_and(|next| self.choose(&next));
        // If there is no other app, Windows gives the focus to whatever is left.
        show(front, if moved_on { SW_SHOWMINNOACTIVE } else { SW_MINIMIZE });
    }
    fn hide_or_show(&mut self, app: &App) {
        if mains(app).iter().any(|w| !is_minimised(*w)) { return self.hide(app) }
        for k in self.take_hidden(&app.key).iter().rev() { restore(k.w) }
    }

    // ---- Quit, minimise, next window ----

    /// Asks every window to close, as its close button does. The program may ask back or refuse, and it is never ended.
    fn quit(&mut self, app: &App) {
        if apps::is_protected(app) { return }
        // The desktop and the taskbar are the same program.
        let is_explorer = app.exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("explorer.exe"));
        let windows = mains(app).into_iter().filter(|w| !is_explorer || class(*w) == "CabinetWClass");
        let (free, blocked): (Vec<Win>, Vec<Win>) = windows.partition(|w| unsafe { IsWindowEnabled(w.h()) }.as_bool());
        for w in free { post(w, WM_CLOSE, 0) }
        // A dialog is open there. Closing the window under it could crash the program, so the user has to answer first.
        if let Some(w) = blocked.first() && !self.switcher.is_open() { (self.world.activate)(*w); }
        self.quitting = Some((app.key.clone(), app.windows.clone()));
        pump::start_timer(self.w, QUESTION, QUESTION_MS);
    }
    /// The question of a program that was not in front may be hidden behind other windows.
    fn answer(&mut self) {
        pump::stop_timer(self.w, QUESTION);
        let Some((key, before)) = self.quitting.take() else { return };
        if self.switcher.is_open() { return } // the app is still in the row; choosing it shows the question
        let new = apps::list().into_iter().find(|a| a.key == key).and_then(|a| a.windows.into_iter().find(|w| !before.contains(w)));
        if let Some(w) = new { (self.world.activate)(w); }
    }
    fn minimise(&mut self) {
        let Some(front) = (self.world.front)() else { return };
        // A dialog has no such button. Its window has, and takes it along.
        let can = |w: &Win| WINDOW_STYLE(unsafe { GetWindowLongPtrW(w.h(), GWL_STYLE) } as u32).contains(WS_MINIMIZEBOX);
        if let Some(w) = [front, main_window(front)].into_iter().find(can) { post(w, WM_SYSCOMMAND, SC_MINIMIZE as usize) }
    }
    /// Walks a list made at the first step. The order on the screen changes with every step, so we would only go back and forth between two windows.
    fn step_windows(&mut self, back: bool) {
        if self.cycle.is_none() {
            let (Some(front), Some(app)) = ((self.world.front)().map(main_window), self.front_app()) else { return };
            let windows: Vec<Known> = mains(&app).into_iter().filter(|w| !is_minimised(*w)).map(Known::new).collect();
            let at = windows.iter().position(|k| k.w == front);
            self.cycle = Some(Cycle { at: at.unwrap_or(if back { 0 } else { windows.len().saturating_sub(1) }), windows });
        }
        let Some(c) = &mut self.cycle else { return };
        let n = c.windows.len();
        for _ in 1..n {
            c.at = if back { c.at + n - 1 } else { c.at + 1 } % n;
            let k = c.windows[c.at];
            if k.exists() && !is_minimised(k.w) { (self.world.activate)(k.w); return }
        }
    }
}

/// The windows of an app, front to back. A dialog stands for the window behind it.
fn mains(app: &App) -> Vec<Win> {
    let mut all: Vec<Win> = vec![];
    for w in app.windows.iter().map(|w| main_window(*w)) { if !all.contains(&w) { all.push(w) } }
    all
}
fn process(w: Win) -> u32 { let mut pid = 0; unsafe { GetWindowThreadProcessId(w.h(), Some(&mut pid)) }; pid }
fn is_minimised(w: Win) -> bool { unsafe { IsIconic(w.h()) }.as_bool() }
fn class(w: Win) -> String {
    let mut b = [0u16; 64];
    let n = unsafe { GetClassNameW(w.h(), &mut b) };
    String::from_utf16_lossy(&b[..n.max(0) as usize])
}
/// Fails without harm if the window is gone or its program has higher rights than we do.
fn post(w: Win, msg: u32, wp: usize) { unsafe { let _ = PostMessageW(Some(w.h()), msg, WPARAM(wp), LPARAM(0)); } }
fn show(w: Win, how: SHOW_WINDOW_CMD) { unsafe { let _ = ShowWindowAsync(w.h(), how); } }
/// As it was before it was minimised, without the focus.
fn restore(w: Win) { show(w, SW_SHOWNOACTIVATE) }
/// Directly behind `front`, which has just come to the front. Simply to the top would do nothing: Windows ignores that from a program in the background.
fn put_behind(w: Win, front: Win) {
    let always_on_top = |h: HWND| WINDOW_EX_STYLE(unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } as u32).contains(WS_EX_TOPMOST);
    if always_on_top(w.h()) { return } // it is in front of all others anyway, and would lose that
    let mut after = front.h();
    // Between two windows that are always on top it would become one of them for good. So it goes behind the last.
    if always_on_top(after) {
        for _ in 0..1000 { match unsafe { GetWindow(after, GW_HWNDNEXT) } { Ok(next) if always_on_top(next) => after = next, _ => break } }
    }
    unsafe { let _ = SetWindowPos(w.h(), Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mbw_win::wide;
    use std::cell::{Cell, RefCell};
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering::Relaxed};
    use std::sync::mpsc::channel;
    use std::time::Instant;
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::StationsAndDesktops::*;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Accessibility::NotifyWinEvent;
    use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
    use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
    use windows::core::{PCWSTR, w};

    // ---- A desktop that is never shown, with pretend programs ----

    fn enter(desktop: &str) { unsafe { let d = CreateDesktopW(PCWSTR(wide(desktop).as_ptr()), PCWSTR::null(), None, DESKTOP_CONTROL_FLAGS(0), 0x1000_0000, None).unwrap(); SetThreadDesktop(d).unwrap(); } }
    /// Runs `test` on a desktop of its own. What the desk does there cannot reach the user's windows.
    fn on_stage(test: impl FnOnce(&Stage) + Send + 'static) {
        static N: AtomicU32 = AtomicU32::new(0);
        let desktop = format!("mbw.desk.{}.{}", std::process::id(), N.fetch_add(1, Relaxed));
        std::thread::spawn(move || { enter(&desktop); test(&Stage { desktop, programs: RefCell::default() }) }).join().unwrap();
    }
    struct Stage { desktop: String, programs: RefCell<Vec<(u32, std::thread::JoinHandle<()>)>> }
    impl Stage {
        /// A program with these windows, on a thread of its own as in real life. The last one is in front. Later programs are in front of earlier ones.
        fn program(&self, id: &str, windows: &[Kind]) -> Vec<Win> {
            let (desktop, id, windows, (tx, rx)) = (self.desktop.clone(), id.to_owned(), windows.to_vec(), channel());
            let t = std::thread::spawn(move || unsafe {
                enter(&desktop); let made = windows.iter().map(|k| k.make(&id)).collect::<Vec<_>>(); tx.send((GetCurrentThreadId(), made)).unwrap();
                SetTimer(None, 0, 60_000, None); let mut m = MSG::default();
                while GetMessageW(&mut m, None, 0, 0).as_bool() && !(m.message == WM_TIMER && m.hwnd.is_invalid()) { DispatchMessageW(&m); }
            });
            let (thread, made) = rx.recv().unwrap(); self.programs.borrow_mut().push((thread, t)); made
        }
        fn desk(&self) -> Desk { Desk::new(pump::window(WS_EX_TOOLWINDOW, WS_POPUP, "desk test").unwrap(), Switcher::new().unwrap(), PRETEND) }
    }
    impl Drop for Stage { fn drop(&mut self) { for (id, t) in self.programs.take() { unsafe { let _ = PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)); } let _ = t.join(); } } }

    #[derive(Clone, Copy, PartialEq)]
    enum Kind { Plain, Minimised, Maximised, NoButton, OnTop, Dialog, /** Asks before it closes. */ Asks, Explorer, OtherOfExplorer }
    unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT { unsafe {
        if m == WM_CLOSE && class(h.into()) == "MbwAsks" { let _ = EnableWindow(h, false); new("MbwDialog", WINDOW_EX_STYLE(0), WS_POPUP | WS_CAPTION | WS_VISIBLE, Some(h)); return LRESULT(0) }
        DefWindowProcW(h, m, wp, lp)
    } }
    fn new(class: &str, ex: WINDOW_EX_STYLE, style: WINDOW_STYLE, owner: Option<HWND>) -> Win { unsafe {
        let (c, i) = (wide(class), GetModuleHandleW(None).unwrap());
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: i.into(), lpszClassName: PCWSTR(c.as_ptr()), ..Default::default() });
        CreateWindowExW(ex, PCWSTR(c.as_ptr()), w!("test"), style, 40, 40, 300, 200, owner, None, Some(i.into()), None).unwrap().into()
    } }
    impl Kind {
        fn make(self, id: &str) -> Win { unsafe {
            let (class, style) = (match self { Kind::Asks => "MbwAsks", Kind::Explorer => "CabinetWClass", Kind::OtherOfExplorer => "OperationStatusWindow", _ => "MbwPlain" }, match self { Kind::Minimised => WS_MINIMIZE, Kind::Maximised => WS_MAXIMIZE, _ => WINDOW_STYLE(0) });
            let button = if self == Kind::NoButton { WINDOW_STYLE(0) } else { WS_MINIMIZEBOX };
            let w = new(class, if self == Kind::OnTop { WS_EX_TOPMOST } else { WINDOW_EX_STYLE(0) }, WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_VISIBLE | button | style, None);
            let s: IPropertyStore = SHGetPropertyStoreForWindow(w.h()).unwrap(); s.SetValue(&PKEY_AppUserModel_ID, &PROPVARIANT::from(id)).unwrap(); s.Commit().unwrap();
            if self == Kind::Dialog { let _ = EnableWindow(w.h(), false); new("MbwDialog", WINDOW_EX_STYLE(0), WS_POPUP | WS_CAPTION | WS_VISIBLE, Some(w.h())); }
            w
        } }
    }

    // Plays the part of Windows that decides about the focus. Each test has its own thread, so also its own copy.
    thread_local! { static FRONT: Cell<Win> = const { Cell::new(Win(0)) }; static ACTIVATED: RefCell<Vec<Win>> = const { RefCell::new(vec![]) }; static REFUSE: Cell<bool> = const { Cell::new(false) }; }
    const PRETEND: World = World {
        front: || Some(FRONT.get()).filter(|w| exists(*w) && !is_minimised(*w)),
        activate: |w| {
            ACTIVATED.with_borrow_mut(|a| a.push(w)); if REFUSE.get() { return false }
            if is_minimised(w) { show(w, SW_RESTORE) }
            FRONT.set(w); true
        },
    };
    fn activated() -> Vec<Win> { ACTIVATED.take() }
    fn exists(w: Win) -> bool { unsafe { IsWindow(Some(w.h())) }.as_bool() }
    #[track_caller] fn soon(what: &str, mut f: impl FnMut() -> bool) { let end = Instant::now() + Duration::from_secs(10); while !f() { assert!(Instant::now() < end, "never: {what}"); std::thread::sleep(Duration::from_millis(5)) } }
    /// Nothing happens for a while. Only for what must not happen.
    fn a_moment() { std::thread::sleep(Duration::from_millis(80)) }
    fn app_of(w: Win) -> App { let key = key_of(w); apps::list().into_iter().find(|a| Some(&a.key) == key.as_ref()).unwrap() }
    fn chosen(d: &Desk) -> &str { d.switcher.selected().map_or("", |a| &a.key.0) }
    const NEXT: SwitchOp = SwitchOp::Step { back: false, repeat: false };
    use Kind::*;

    // ---- The switcher ----

    #[test] fn the_first_tab_goes_to_the_app_used_before() {
        on_stage(|s| {
            let (a, b, c) = (s.program("Mbw.A", &[Plain, Plain]), s.program("Mbw.B", &[Plain]), s.program("Mbw.C", &[Plain]));
            let mut d = s.desk(); FRONT.set(c[0]);
            d.switch(SwitchOp::Open { back: false }); assert_eq!(chosen(&d), "Mbw.B", "the order on the screen is where it starts"); d.switch(SwitchOp::Commit); assert_eq!(activated(), b); assert!(!d.switcher.is_open());
            // Tap, tap: back and forth between the last two.
            d.switch(SwitchOp::Open { back: false }); assert_eq!(chosen(&d), "Mbw.C"); d.switch(SwitchOp::Commit); assert_eq!(activated(), c);
            d.used(a[0]); FRONT.set(a[0]);
            d.switch(SwitchOp::Open { back: false }); assert_eq!(chosen(&d), "Mbw.C"); d.switch(NEXT); assert_eq!(chosen(&d), "Mbw.B"); d.switch(NEXT); assert_eq!(chosen(&d), "Mbw.A"); d.switch(NEXT); assert_eq!(chosen(&d), "Mbw.C");
            d.switch(SwitchOp::Cancel); d.switch(SwitchOp::Commit); assert_eq!(activated(), []);
            d.switch(SwitchOp::Open { back: true }); assert_eq!(chosen(&d), "Mbw.B"); d.on_msg(DeskMsg::Reset); assert!(!d.switcher.is_open());
            // The app that we were never told about is still the first one.
            FRONT.set(b[0]); d.switch(SwitchOp::Open { back: false }); assert_eq!(chosen(&d), "Mbw.A"); d.switch(SwitchOp::Commit); assert_eq!(activated(), [a[0]], "its newest window");
            // On the desktop, or when the last window was minimised, a tap goes to the last used app.
            FRONT.set(Win(0)); d.switch(SwitchOp::Open { back: false }); assert_eq!(chosen(&d), "Mbw.A"); d.switch(NEXT); assert_eq!(chosen(&d), "Mbw.B"); d.switch(SwitchOp::Cancel);
            d.switch(SwitchOp::Open { back: true }); assert_eq!(chosen(&d), "Mbw.C"); d.switch(SwitchOp::Cancel);
        });
    }
    #[test] fn a_closed_window_does_not_cost_the_app_its_place() {
        on_stage(|s| {
            let (a, b, c) = (s.program("Mbw.A", &[Plain, Plain]), s.program("Mbw.B", &[Plain]), s.program("Mbw.C", &[Plain]));
            let mut d = s.desk(); for w in [a[0], b[0], c[0], a[1], b[0]] { d.used(w) } FRONT.set(b[0]);
            post(a[1], WM_CLOSE, 0); soon("closed", || !exists(a[1]));
            d.switch(SwitchOp::Open { back: false }); assert_eq!(chosen(&d), "Mbw.A"); d.switch(SwitchOp::Commit); assert_eq!(activated(), [a[0]]);
        });
    }
    #[test] fn after_a_click_tab_opens_the_panel_again_but_a_held_one_does_not() {
        on_stage(|s| {
            let (_a, b) = (s.program("Mbw.A", &[Plain]), s.program("Mbw.B", &[Plain])); let mut d = s.desk(); FRONT.set(b[0]);
            d.switch(SwitchOp::Step { back: false, repeat: true }); assert!(!d.switcher.is_open());
            d.switch(NEXT); assert!(d.switcher.is_open()); assert_eq!(chosen(&d), "Mbw.A"); d.switch(SwitchOp::Cancel);
            for op in [SwitchOp::Commit, SwitchOp::Quit, SwitchOp::Hide, SwitchOp::Cancel] { d.switch(op); assert!(!d.switcher.is_open()) } a_moment(); assert!(exists(b[0]) && activated().is_empty());
        });
    }
    #[test] fn without_any_app_there_is_no_panel() {
        on_stage(|s| { let mut d = s.desk(); for op in [SwitchOp::Open { back: false }, SwitchOp::Open { back: true }, NEXT, SwitchOp::Commit] { d.switch(op); assert!(!d.switcher.is_open()) } });
    }
    #[test] fn all_windows_of_the_app_come_forward() {
        on_stage(|s| {
            let a = s.program("Mbw.A", &[Plain, Plain, Minimised, Plain, OnTop]); let b = s.program("Mbw.B", &[Plain, Plain]);
            let mut d = s.desk(); for w in [a[3], a[0], a[1], b[1]] { d.used(w) } FRONT.set(b[1]);
            d.switch(SwitchOp::Open { back: false }); d.switch(SwitchOp::Commit); assert_eq!(activated(), [a[1]], "the newest");
            // The others follow in their old order, the one that is always on top stays there, and the minimised one stays minimised.
            let order = |w: Win| { let mut l = app_of(w).windows; l.retain(|w| !is_minimised(*w)); l };
            soon("order", || order(a[0]) == [a[4], a[1], a[3], a[0]] && order(b[0]) == [b[1], b[0]]);
            assert!(is_minimised(a[2])); let ex = |w: Win| WINDOW_EX_STYLE(unsafe { GetWindowLongPtrW(w.h(), GWL_EXSTYLE) } as u32); assert!(ex(a[4]).contains(WS_EX_TOPMOST) && [a[0], a[1], a[3]].iter().all(|w| !ex(*w).contains(WS_EX_TOPMOST)));
            // Windows refuses: nothing is shuffled around.
            REFUSE.set(true); d.switch(SwitchOp::Open { back: false }); d.switch(SwitchOp::Commit); assert_eq!(activated(), [b[1]]); a_moment(); assert_eq!((order(b[0]), order(a[0])), (vec![b[1], b[0]], vec![a[4], a[1], a[3], a[0]]));
        });
    }
    #[test] fn a_window_that_is_always_on_top_does_not_make_others_so() {
        on_stage(|s| {
            let (x, b) = (s.program("Mbw.X", &[OnTop]), s.program("Mbw.B", &[Plain])); let a = s.program("Mbw.A", &[Plain, Plain, OnTop]); let y = s.program("Mbw.Y", &[Plain]);
            let mut d = s.desk(); for w in [a[2], y[0]] { d.used(w) } FRONT.set(y[0]); d.switch(SwitchOp::Open { back: false }); d.switch(SwitchOp::Commit); assert_eq!(activated(), [a[2]]);
            // Everything on this desktop, front to back: `x` is on top as well, and the ordinary windows of `a` are the first ordinary ones.
            let order = || { let (mut all, mut h) = (vec![], unsafe { GetTopWindow(None) }.ok()); while let Some(w) = h { all.push(Win::from(w)); h = unsafe { GetWindow(w, GW_HWNDNEXT) }.ok(); } all.retain(|w| [&x, &b, &a, &y].iter().any(|v| v.contains(w))); all };
            soon("order", || order() == [a[2], x[0], a[1], a[0], y[0], b[0]]); for w in [a[0], a[1]] { assert!(!WINDOW_EX_STYLE(unsafe { GetWindowLongPtrW(w.h(), GWL_EXSTYLE) } as u32).contains(WS_EX_TOPMOST)) }
        });
    }
    #[test] fn an_app_with_only_minimised_windows_shows_its_newest() {
        on_stage(|s| {
            let a = s.program("Mbw.A", &[Minimised, Minimised, Minimised]); let b = s.program("Mbw.B", &[Plain]);
            let mut d = s.desk(); for w in [a[0], a[1], b[0]] { d.used(w) } FRONT.set(b[0]);
            d.switch(SwitchOp::Open { back: false }); d.switch(SwitchOp::Commit); assert_eq!(activated(), [a[1]]); soon("restored", || !is_minimised(a[1])); a_moment(); assert!(is_minimised(a[0]) && is_minimised(a[2]));
        });
    }
    #[test] fn the_row_follows_the_apps_while_it_is_open() {
        on_stage(|s| {
            let (a, b, c) = (s.program("Mbw.A", &[Plain]), s.program("Mbw.B", &[Plain]), s.program("Mbw.C", &[Plain])); let mut d = s.desk(); FRONT.set(c[0]);
            d.switch(SwitchOp::Open { back: false }); assert_eq!(chosen(&d), "Mbw.B"); d.switch(SwitchOp::Quit); soon("closed", || !exists(b[0])); assert!(d.switcher.is_open());
            assert_eq!(d.on_window(d.w, WM_TIMER, REFRESH, 0), Some(0)); assert_eq!(chosen(&d), "Mbw.A", "the next one");
            // Another app comes to the front: the icons stay where they are.
            d.used(a[0]); d.refresh(); d.switch(NEXT); assert_eq!(chosen(&d), "Mbw.C");
            for w in [a[0], c[0]] { post(w, WM_CLOSE, 0); soon("closed", || !exists(w)) } d.refresh(); assert!(!d.switcher.is_open()); assert!(activated().is_empty());
            assert_eq!(d.on_window(d.w, WM_TIMER, 99, 0), None); assert_eq!(d.on_window(d.w, WM_PAINT, 0, 0), None);
        });
    }

    // ---- Hide ----

    #[test] fn hiding_minimises_and_choosing_brings_exactly_those_back() {
        on_stage(|s| {
            let (c, b, a) = (s.program("Mbw.C", &[Plain]), s.program("Mbw.B", &[Plain, Plain]), s.program("Mbw.A", &[Plain, Minimised, Maximised, Plain]));
            let mut d = s.desk(); for w in [c[0], b[0], a[0]] { d.used(w) } FRONT.set(a[0]);
            d.on_msg(DeskMsg::Hide); soon("hidden", || a.iter().all(|w| is_minimised(*w))); assert_eq!(activated(), [b[0]], "the app used before"); assert!(!is_minimised(b[1]));
            // Still in the row. Choosing it restores what was open before, not the one the user had minimised.
            d.switch(SwitchOp::Open { back: false }); assert_eq!(chosen(&d), "Mbw.A"); d.switch(SwitchOp::Commit); assert_eq!(activated(), [a[0]]);
            soon("restored", || [a[0], a[2], a[3]].iter().all(|w| !is_minimised(*w))); a_moment(); assert!(is_minimised(a[1])); assert!(unsafe { IsZoomed(a[2].h()) }.as_bool() && !unsafe { IsZoomed(a[3].h()) }.as_bool());
            soon("order", || apps::list()[0].windows == [a[0], a[3], a[2], a[1]]); assert!(d.hidden.is_empty());
        });
    }
    #[test] fn a_window_the_user_brought_back_is_no_longer_hidden() {
        on_stage(|s| {
            let (b, a) = (s.program("Mbw.B", &[Plain]), s.program("Mbw.A", &[Plain, Plain])); let mut d = s.desk(); FRONT.set(a[1]); d.used(a[1]);
            d.on_msg(DeskMsg::Hide); soon("hidden", || a.iter().all(|w| is_minimised(*w)));
            // From the taskbar, and later minimised by hand.
            show(a[0], SW_RESTORE); soon("restored", || !is_minimised(a[0])); d.used(a[0]); show(a[0], SW_MINIMIZE); soon("minimised", || is_minimised(a[0]));
            d.used(b[0]); FRONT.set(b[0]); activated(); d.switch(SwitchOp::Open { back: false }); d.switch(SwitchOp::Commit); assert_eq!(activated(), [a[1]]); soon("restored", || !is_minimised(a[1])); a_moment(); assert!(is_minimised(a[0]));
        });
    }
    #[test] fn hiding_the_only_app_and_hiding_twice() {
        on_stage(|s| {
            let a = s.program("Mbw.A", &[Plain, Plain]); let mut d = s.desk(); FRONT.set(a[1]);
            d.on_msg(DeskMsg::Hide); soon("hidden", || a.iter().all(|w| is_minimised(*w))); assert!(activated().is_empty()); assert_eq!((d.world.front)(), None);
            d.on_msg(DeskMsg::Hide); d.on_msg(DeskMsg::Quit); d.on_msg(DeskMsg::Close); d.on_msg(DeskMsg::Minimize); d.on_msg(DeskMsg::Cycle { back: false }); a_moment(); assert!(a.iter().all(|w| exists(*w)), "nothing is in front, so nothing happens");
            // One comes back, and the app is hidden again: both are remembered.
            show(a[0], SW_RESTORE); soon("restored", || !is_minimised(a[0])); d.used(a[0]); FRONT.set(a[0]); d.on_msg(DeskMsg::Hide); soon("hidden", || is_minimised(a[0]));
            d.switch(SwitchOp::Open { back: false }); d.switch(SwitchOp::Commit); soon("restored", || a.iter().all(|w| !is_minimised(*w)));
        });
    }
    #[test] fn h_in_the_switcher_hides_and_shows() {
        on_stage(|s| {
            let (b, a) = (s.program("Mbw.B", &[Plain, Minimised, Plain]), s.program("Mbw.A", &[Plain])); let mut d = s.desk(); FRONT.set(a[0]);
            d.switch(SwitchOp::Open { back: false }); d.switch(SwitchOp::Hide); soon("hidden", || b.iter().all(|w| is_minimised(*w))); assert!(activated().is_empty(), "it was not in front"); assert!(d.switcher.is_open());
            d.switch(SwitchOp::Hide); soon("shown", || !is_minimised(b[0]) && !is_minimised(b[2])); a_moment(); assert!(is_minimised(b[1]) && activated().is_empty()); assert_eq!(chosen(&d), "Mbw.B");
            // The one in front: the next app gets the focus.
            d.switch(NEXT); assert_eq!(chosen(&d), "Mbw.A"); d.switch(SwitchOp::Hide); soon("hidden", || is_minimised(a[0])); assert_eq!(activated().len(), 1); assert_eq!(key_of(FRONT.get()), key_of(b[0]));
            // Everything was minimised by the user: there is nothing to show again.
            show(b[0], SW_MINIMIZE); show(b[2], SW_MINIMIZE); soon("minimised", || is_minimised(b[0]) && is_minimised(b[2])); d.switch(NEXT); assert_eq!(chosen(&d), "Mbw.B"); d.switch(SwitchOp::Hide); a_moment(); assert!(b.iter().all(|w| is_minimised(*w)));
        });
    }

    // ---- Quit, close, minimise, next window ----

    #[test] fn quit_asks_every_window_of_the_app() {
        on_stage(|s| {
            let (b, a) = (s.program("Mbw.B", &[Plain]), s.program("Mbw.A", &[Plain, Minimised, Plain])); let mut d = s.desk(); FRONT.set(a[2]);
            d.on_msg(DeskMsg::Quit); soon("closed", || a.iter().all(|w| !exists(*w))); d.answer(); a_moment(); assert!(exists(b[0]) && activated().is_empty());
        });
    }
    #[test] fn a_question_comes_forward() {
        on_stage(|s| {
            let a = s.program("Mbw.A", &[Asks, Plain]); let b = s.program("Mbw.B", &[Plain]); let mut d = s.desk(); FRONT.set(a[1]);
            d.on_msg(DeskMsg::Quit); soon("asks", || !exists(a[1]) && app_of(a[0]).windows != [a[0]]); assert!(activated().is_empty());
            let question = app_of(a[0]).windows[0]; assert_eq!(main_window(question), a[0]); assert_eq!(d.on_window(d.w, WM_TIMER, QUESTION, 0), Some(0)); assert_eq!(activated(), [question]); d.answer(); assert!(activated().is_empty(), "once");
            // Again, while the question is open: the window is left alone.
            d.on_msg(DeskMsg::Quit); assert_eq!(activated(), [a[0]]); d.answer(); a_moment(); assert!(activated().is_empty()); assert!(exists(a[0]) && exists(question) && exists(b[0])); assert_eq!(app_of(a[0]).windows, [question]);
            // In the switcher the row stays in charge.
            FRONT.set(b[0]); d.used(b[0]); d.switch(SwitchOp::Open { back: false }); assert_eq!(chosen(&d), "Mbw.A"); d.switch(SwitchOp::Quit); d.answer(); assert!(activated().is_empty()); d.switch(SwitchOp::Commit); assert_eq!(activated(), [a[0]]);
        });
    }
    #[test] fn a_window_with_a_dialog_is_not_closed() {
        on_stage(|s| { let a = s.program("Mbw.A", &[Plain, Dialog]); let mut d = s.desk(); FRONT.set(a[0]); d.on_msg(DeskMsg::Quit); soon("closed", || !exists(a[0])); a_moment(); assert!(exists(a[1])); assert_eq!(activated(), [a[1]]); });
    }
    #[test] fn of_explorer_only_folder_windows_close_and_windows_own_programs_never_do() {
        on_stage(|s| {
            let e = s.program("Mbw.E", &[OtherOfExplorer, Explorer, Explorer]); let mut d = s.desk(); let app = |exe: &str| App { exe: exe.into(), ..app_of(e[0]) };
            for exe in [r"C:\Windows\System32\dwm.exe", r"C:\Windows\SystemApps\X\SearchHost.exe"] { d.quit(&app(exe)); d.hide(&app(exe)) } a_moment(); assert!(e.iter().all(|w| exists(*w) && !is_minimised(*w))); assert!(d.quitting.is_none());
            d.quit(&app(r"C:\Windows\Explorer.EXE")); soon("closed", || !exists(e[1]) && !exists(e[2])); a_moment(); assert!(exists(e[0]));
        });
    }
    #[test] fn close_and_minimise_act_on_the_window_in_front() {
        on_stage(|s| {
            let a = s.program("Mbw.A", &[Plain, Plain, NoButton]); let b = s.program("Mbw.B", &[Dialog]); let mut d = s.desk();
            FRONT.set(a[0]); d.on_msg(DeskMsg::Minimize); soon("minimised", || is_minimised(a[0])); FRONT.set(a[2]); d.on_msg(DeskMsg::Minimize); a_moment(); assert!(!is_minimised(a[1]) && !is_minimised(a[2]), "no button, no minimising");
            FRONT.set(a[1]); d.on_msg(DeskMsg::Close); soon("closed", || !exists(a[1])); assert!(exists(a[0]) && exists(a[2]));
            let dialog = app_of(b[0]).windows[0]; FRONT.set(dialog); d.on_msg(DeskMsg::Close); soon("closed", || !exists(dialog)); assert!(exists(b[0]), "only the dialog"); assert!(activated().is_empty());
        });
    }
    #[test] fn cycling_visits_every_window() {
        on_stage(|s| {
            let (_b, a) = (s.program("Mbw.B", &[Plain, Plain]), s.program("Mbw.A", &[Plain, Plain, Minimised, Plain, Plain])); let mut d = s.desk(); FRONT.set(a[4]);
            let go = |d: &mut Desk, back| { d.on_msg(DeskMsg::Cycle { back }); a_moment(); activated() };
            for want in [3, 1, 0, 4, 3] { assert_eq!(go(&mut d, false), [a[want]]) } assert_eq!(go(&mut d, true), [a[4]]); assert_eq!(go(&mut d, true), [a[0]]);
            // One is closed on the way, another one minimised.
            post(a[1], WM_CLOSE, 0); show(a[3], SW_MINIMIZE); soon("gone", || !exists(a[1]) && is_minimised(a[3])); assert_eq!(go(&mut d, true), [a[4]]);
            // Command released, pressed again: the two last used ones change places.
            d.on_msg(DeskMsg::CycleEnd); assert_eq!(go(&mut d, false), [a[0]]); d.on_msg(DeskMsg::CycleEnd); assert_eq!(go(&mut d, false), [a[4]]); d.on_msg(DeskMsg::Reset); assert!(d.cycle.is_none());
            show(a[0], SW_MINIMIZE); soon("minimised", || is_minimised(a[0])); assert!(go(&mut d, false).is_empty(), "only one is left");
        });
    }

    // ---- The real thread ----

    #[test] fn the_whole_thread_from_the_first_tab_to_a_click() {
        static FOCUS: AtomicIsize = AtomicIsize::new(0); // seen by both threads
        const WORLD: World = World { front: || Some(Win(FOCUS.load(Relaxed))), activate: |w| { FOCUS.store(w.0, Relaxed); true } };
        on_stage(|s| {
            let (a, b) = (s.program("Mbw.A", &[Plain])[0], s.program("Mbw.B", &[Plain])[0]); let ((tx, rx), desktop) = (channel(), s.desktop.clone()); FOCUS.store(b.0, Relaxed);
            std::thread::spawn(move || { enter(&desktop); let _ = run(WORLD, move |mail| tx.send(mail).unwrap()); });
            let mail = rx.recv_timeout(Duration::from_secs(10)).unwrap(); let front = |w: Win| FOCUS.load(Relaxed) == w.0; let post_op = |op| assert!(mail.post(DeskMsg::Switch(op)));
            let panel = || unsafe { FindWindowW(w!("MacButWindows"), w!("MacButWindows app switcher")) }.map_or(Win(0), Win::from); let visible = || unsafe { IsWindowVisible(panel().h()) }.as_bool();
            // A quick tap draws nothing.
            post_op(SwitchOp::Open { back: false }); post_op(SwitchOp::Commit); soon("A in front", || front(a)); for _ in 0..25 { assert!(!visible()); std::thread::sleep(Duration::from_millis(10)) }
            // The key is held: the panel appears. A is the first icon now and B the second, which gets a click.
            let t = Instant::now(); post_op(SwitchOp::Open { back: false }); soon("the panel", visible); assert!(t.elapsed() >= Duration::from_millis(100), "{:?}", t.elapsed()); assert!(front(a));
            let mut r = windows::Win32::Foundation::RECT::default(); unsafe { GetWindowRect(panel().h(), &mut r).unwrap() }; let (x, y) = ((r.right - r.left) / 2, (r.bottom - r.top) / 2);
            let click = |x: i32| unsafe { PostMessageW(Some(panel().h()), WM_LBUTTONUP, WPARAM(0), LPARAM((y << 16 | x) as isize)).unwrap() };
            click(3); a_moment(); assert!(visible(), "beside the panel"); click(x + 60); soon("B in front", || front(b)); soon("closed", || !visible());
            // Command is still held. Letting go does nothing more, but Tab opens the panel again.
            post_op(SwitchOp::Commit); a_moment(); assert!(front(b) && !visible()); post_op(NEXT); soon("the panel", visible); post_op(SwitchOp::Commit); soon("A in front", || front(a)); soon("closed", || !visible());
            assert!(mail.post(DeskMsg::Quit)); soon("closed", || !exists(a)); assert!(exists(b));
        });
    }
    /// Windows reports a new front window only of other programs, so this needs one. It says "X came to the front" without taking any focus.
    #[test] fn windows_tells_which_app_was_used_last() {
        static FOCUS: AtomicIsize = AtomicIsize::new(0);
        const WORLD: World = World { front: || Some(Win(FOCUS.load(Relaxed))), activate: |w| { FOCUS.store(w.0, Relaxed); true } };
        on_stage(|s| {
            let a = s.program("Mbw.A", &[Plain])[0]; let ((tx, rx), desktop) = (channel(), s.desktop.clone()); FOCUS.store(a.0, Relaxed);
            std::thread::spawn(move || { enter(&desktop); let _ = run(WORLD, move |mail| tx.send(mail).unwrap()); }); let mail = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            let mut child = Command::new(std::env::current_exe().unwrap()).args(["--ignored", "--exact", "--nocapture", "engine::desk::tests::another_program"]).env("MBW_STAGE", &s.desktop).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            let mut lines = BufReader::new(child.stdout.take().unwrap()).lines(); let x: isize = lines.by_ref().map_while(std::io::Result::ok).find_map(|l| l.split("X is ").nth(1)?.trim().parse().ok()).unwrap(); std::thread::sleep(Duration::from_millis(300));
            assert_eq!(apps::list().iter().map(|a| a.key.0.as_str()).collect::<Vec<_>>(), ["Mbw.Y", "Mbw.X", "Mbw.A"], "by the order on the screen it would be Y");
            for op in [SwitchOp::Open { back: false }, SwitchOp::Commit] { assert!(mail.post(DeskMsg::Switch(op))) } soon("a choice", || FOCUS.load(Relaxed) != a.0); assert_eq!(FOCUS.load(Relaxed), x);
            drop(child.stdin.take()); child.wait().unwrap();
        });
    }
    /// Part of the test above.
    #[test] #[ignore] fn another_program() {
        let Ok(desktop) = std::env::var("MBW_STAGE") else { return };
        std::thread::spawn(move || {
            enter(&desktop); let s = Stage { desktop, programs: RefCell::default() }; let x = s.program("Mbw.X", &[Plain])[0]; s.program("Mbw.Y", &[Plain]);
            unsafe { NotifyWinEvent(EVENT_SYSTEM_FOREGROUND, x.h(), OBJID_WINDOW.0, CHILDID_SELF as i32) }; println!("X is {}", x.0);
            let _ = std::io::stdin().read_line(&mut String::new()); // until the test is over
        }).join().unwrap();
    }
    /// The real desk, on the user's desktop. It creates hidden windows and looks at the others, and does nothing without a message.
    #[test] fn it_starts() { let mail = start().unwrap(); assert!(mail.post(DeskMsg::Reset) && mail.post(DeskMsg::CycleEnd)); }
}
