//! Screenshots: freeze the screen, let the user choose, then save or copy.
pub mod capture;
pub mod clip;
pub mod overlay;
pub mod save;
use super::{AgentMsg, ToEngineLink};
use capture::{Frozen, Target};
use mbw_core::cmd::OverlayKey;
use mbw_core::proto::{Problem, ToEngine};
use mbw_win::gdi::Image;
use mbw_win::pump::{self, Mailbox};
use mbw_win::{Win, log, monitors};
use overlay::{Choice, Overlay};
use std::path::PathBuf;
use std::time::Duration;
use windows::Win32::UI::WindowsAndMessaging::{WM_TIMER, WS_EX_TOOLWINDOW, WS_POPUP};

pub enum ShotMsg { /** A worker finished encoding, saving or copying. */ Done(Result<(), Problem>) }

/// While the overlay is open the engine has to hear it every second, or it takes Space and Esc back.
const BEAT: usize = 100;
const BEAT_MS: u32 = 1000;

/// Where pictures go. Tests put something else here.
#[derive(Clone, Copy)]
struct Exits { save: fn(&[u8]) -> std::io::Result<PathBuf>, copy: fn(Win, &[u8], &Picture) -> windows::core::Result<()> }

pub struct Shot {
    tell: Box<dyn Fn(ToEngine)>,
    mail: Mailbox<AgentMsg>,
    exits: Exits,
    /// Owns the clipboard after a copy.
    w: Win,
    /// `true`: the picture goes to the clipboard.
    open: Option<(Overlay, bool)>,
}
impl Shot {
    pub fn new(link: ToEngineLink, mail: Mailbox<AgentMsg>) -> Shot { Shot::with(Box::new(move |m| link.send(m)), mail, Exits { save: save::save, copy: clip::copy }) }
    fn with(tell: Box<dyn Fn(ToEngine)>, mail: Mailbox<AgentMsg>, exits: Exits) -> Shot {
        // Without this window copying may fail, and then says so. Everything else works.
        let w = pump::window(WS_EX_TOOLWINDOW, WS_POPUP, "MacButWindows clipboard").unwrap_or_default();
        Shot { tell, mail, exits, w, open: None }
    }

    /// For an area it returns with the overlay open: `key` calls that were waiting in the pipe then find it.
    pub fn take(&mut self, area: bool, clipboard: bool) {
        if self.open.is_some() { return } // it would be in the picture
        match (area, clipboard) {
            (true, _) => { let frozen = capture::freeze(); self.choose(frozen, capture::targets(), clipboard) }
            // Two pictures do not fit on the clipboard, so it gets the monitor the user is working on.
            (false, true) => { let one = capture::freeze_one(monitors::under_pointer()); self.deliver(one.into_iter().collect(), Job::Whole, true) }
            (false, false) => self.deliver(capture::freeze(), Job::Whole, false),
        }
    }
    fn choose(&mut self, frozen: Vec<Frozen>, targets: Vec<Target>, clipboard: bool) {
        if frozen.is_empty() { log::note("shot: could not read the screen", 0); return self.failed(Problem::CaptureFailed) }
        match Overlay::open(frozen, targets) {
            Ok(o) => {
                pump::start_timer(o.window(), BEAT, BEAT_MS);
                self.open = Some((o, clipboard));
                (self.tell)(ToEngine::OverlayActive(true));
            }
            Err(e) => { log::note("shot: could not open the overlay", e.code().0 as i64); self.failed(Problem::CaptureFailed) }
        }
    }
    pub fn key(&mut self, k: OverlayKey) {
        let choice = self.open.as_mut().and_then(|(o, _)| o.key(k));
        self.chosen(choice);
    }
    pub fn on_msg(&mut self, m: ShotMsg) {
        match m { ShotMsg::Done(Ok(())) => {} ShotMsg::Done(Err(p)) => self.failed(p) }
    }
    /// Closes the overlay without a picture: engine gone, monitors changed, session locked.
    pub fn cancel(&mut self) { self.chosen(Some(Choice::Cancelled)) }
    pub fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> Option<isize> {
        let (o, _) = self.open.as_mut()?;
        if (w, msg, wp) == (o.window(), WM_TIMER, BEAT) { (self.tell)(ToEngine::OverlayActive(true)); return Some(0) }
        let (answer, choice) = o.on_window(w, msg, wp, lp);
        self.chosen(choice);
        answer
    }

    /// The overlay ends with the first choice.
    fn chosen(&mut self, choice: Option<Choice>) {
        let Some(choice) = choice else { return };
        let Some((mut overlay, clipboard)) = self.open.take() else { return };
        let frozen = std::mem::take(&mut overlay.frozen);
        drop(overlay);
        (self.tell)(ToEngine::OverlayActive(false));
        match choice {
            Choice::Area { monitor, rect } => self.deliver(frozen, Job::Area { monitor, rect }, clipboard),
            Choice::Window(t) => self.deliver(frozen, Job::Window(t), clipboard),
            Choice::Cancelled => {}
        }
    }
    /// The slow part, on a worker. It ends with `ShotMsg::Done`.
    fn deliver(&self, frozen: Vec<Frozen>, job: Job, clipboard: bool) {
        let (mail, exits, w) = (self.mail.clone(), self.exits, self.w);
        let work = move || {
            let done = exits.deliver(&job.pictures(&frozen), clipboard.then_some(w));
            drop(frozen); // up to 100 MB
            // A failure has to reach the user even if the mailbox is full for a moment.
            for _ in 0..40 {
                if mail.post(AgentMsg::Shot(ShotMsg::Done(done))) { break }
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        if let Err(e) = std::thread::Builder::new().name("shot".into()).spawn(work) {
            log::note("shot: could not start a worker", e.raw_os_error().unwrap_or(0) as i64);
            self.failed(Problem::CaptureFailed);
        }
    }
    fn failed(&self, p: Problem) { (self.tell)(ToEngine::Problem(p)) }
}

enum Job { /** Every monitor that was frozen. */ Whole, Area { monitor: usize, rect: mbw_core::geom::Rect }, Window(Target) }
impl Job {
    fn pictures(&self, frozen: &[Frozen]) -> Vec<Picture> {
        match self {
            Job::Whole => frozen.iter().map(|f| capture::crop(f, f.monitor.rect)).collect(),
            Job::Area { monitor, rect } => frozen.get(*monitor).map(|f| capture::crop(f, *rect)).into_iter().collect(),
            Job::Window(t) => {
                let seen = |f: &&Frozen| f.monitor.rect.intersect(&t.frame).map_or(0, |r| r.width() as i64 * r.height() as i64);
                capture::window(*t).or_else(|| frozen.iter().max_by_key(seen).map(|f| capture::crop(f, t.frame))).into_iter().collect()
            }
        }
    }
}
impl Exits {
    /// `clipboard`: the window that shall own it.
    fn deliver(self, pictures: &[Picture], clipboard: Option<Win>) -> Result<(), Problem> {
        let files: Vec<Vec<u8>> = pictures.iter().map(save::encode_png).collect();
        if files.is_empty() || files.iter().any(Vec::is_empty) { log::note("shot: no picture", files.len() as i64); return Err(Problem::CaptureFailed) }
        let mut done = Ok(());
        for (png, picture) in files.iter().zip(pictures) {
            match clipboard {
                Some(w) => if let Err(e) = (self.copy)(w, png, picture) { log::note("shot: could not copy", e.code().0 as i64); done = Err(Problem::ClipboardBusy) },
                // One that fails does not keep the others from being saved.
                None => if let Err(e) = (self.save)(png) { log::note("shot: could not save", e.raw_os_error().unwrap_or(0) as i64); done = Err(Problem::ScreenshotNotSaved) },
            }
        }
        done
    }
}

/// What the user chose. `opaque` false: window corners are transparent.
pub struct Picture { pub image: Image, pub opaque: bool }

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use super::*;
    use mbw_core::geom::Rect;
    use mbw_core::proto::FromEngine;
    use mbw_win::gdi::Surface;
    use mbw_win::monitors::Monitor;
    use mbw_win::pump::Handler;
    use mbw_win::wide;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::sync::Mutex;
    use windows::Win32::System::StationsAndDesktops::*;
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
    use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE};
    use windows::core::PCWSTR;

    // ---- Used by the tests of all files here ----

    pub fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect { Rect { left, top, right, bottom } }
    /// The pixel at a place of a pretend screen: different everywhere, opaque.
    pub fn pattern(x: i32, y: i32) -> u32 { 0xFF00_0000 | (x as u32 & 0xFF) << 16 | (y as u32 & 0xFF) << 8 | (x as u32 >> 8) << 4 | y as u32 >> 8 }
    pub fn pretend(at: Rect, dpi: u32) -> Frozen {
        let mut screen = Surface::new(at.width(), at.height()).unwrap();
        for (i, p) in screen.pixels_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() { *p = pattern(i as i32 % at.width(), i as i32 / at.width()).to_le_bytes() }
        Frozen { monitor: Monitor { handle: 0, rect: at, work: at, dpi, primary: false }, screen }
    }
    /// Test programs have no manifest, so they must ask for physical pixels themselves.
    pub fn physical() { unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); } }
    /// Runs `f` on a desktop that is never shown, so its windows can be visible without anybody seeing them.
    pub fn on_private_desktop(name: &str, f: impl FnOnce() + Send + 'static) {
        let name = wide(&format!("MacButWindows.shot.{name}.{}", std::process::id()));
        let t = std::thread::spawn(move || unsafe {
            physical();
            let d = CreateDesktopW(PCWSTR(name.as_ptr()), PCWSTR::null(), None, DESKTOP_CONTROL_FLAGS(0), 0x1000_0000, None).unwrap();
            SetThreadDesktop(d).unwrap();
            f();
            let _ = CloseDesktop(d); // it goes away with this thread
        });
        let start = std::time::Instant::now();
        while !t.is_finished() { assert!(start.elapsed().as_secs() < 60, "it hangs"); std::thread::sleep(Duration::from_millis(5)) }
        if let Err(e) = t.join() { std::panic::resume_unwind(e) }
    }

    // ---- The whole way from the shortcut to the file, on two pretend monitors ----

    /// What the pretend exits got: "file" or "clipboard", and the picture's size.
    static OUT: Mutex<Vec<(&str, u32, u32)>> = Mutex::new(vec![]);
    fn note(to: &'static str, png: &[u8]) { let r = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap(); OUT.lock().unwrap().push((to, r.info().width, r.info().height)); }
    const GOOD: Exits = Exits { save: |b| { note("file", b); Ok(PathBuf::new()) }, copy: |w, b, p| { assert!(!w.is_none() && p.opaque); note("clipboard", b); Ok(()) } };
    const BAD: Exits = Exits { save: |b| { note("file", b); Err(std::io::ErrorKind::StorageFull.into()) }, copy: |_, b, _| { note("clipboard", b); Err(windows::Win32::Foundation::E_FAIL.into()) } };

    type Step = fn(&mut T);
    struct T { shot: Shot, told: Rc<RefCell<Vec<ToEngine>>>, steps: VecDeque<Step>, since: std::time::Instant }
    impl T {
        fn next(&mut self) {
            let Some(s) = self.steps.pop_front() else { return pump::quit(0) };
            // A panic must not leave a window procedure: that would end the whole test program.
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s(self))).is_err() { pump::quit(1) }
        }
        /// The next step comes at once, not when a worker is done.
        fn go_on(&self) { self.shot.mail.post(AgentMsg::Engine(FromEngine::CloseAll)); }
        fn open(&mut self, clipboard: bool) {
            // The window does not exist, so its picture is cut out of the screen. It lies mostly on the second monitor.
            let t = Target { window: Win(0), frame: rect(-90, 0, 10, 60) };
            self.shot.choose(vec![pretend(rect(0, 0, 400, 300), 96), pretend(rect(-300, 0, 0, 200), 144)], vec![t], clipboard);
            assert_eq!(self.told(), [ToEngine::OverlayActive(true)]); assert!(self.shot.open.is_some());
        }
        fn mouse(&mut self, msg: u32, x: isize, y: isize) { let w = self.shot.open.as_ref().unwrap().0.window(); assert_eq!(self.shot.on_window(w, msg, 0, y << 16 | x), Some(0)) }
        fn told(&self) -> Vec<ToEngine> { std::mem::take(&mut *self.told.borrow_mut()) }
        fn out(&self) -> Vec<(&'static str, u32, u32)> { std::mem::take(&mut *OUT.lock().unwrap()) }
    }
    impl Handler for T {
        type Msg = AgentMsg;
        fn on_msg(&mut self, m: AgentMsg) { if let AgentMsg::Shot(m) = m { self.shot.on_msg(m) } self.next() }
        fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> Option<isize> {
            let r = self.shot.on_window(w, msg, wp, lp);
            if (msg, wp) == (WM_TIMER, BEAT) && self.told.borrow().len() == 2 { self.next() }
            r
        }
    }
    #[test] fn from_the_shortcut_to_the_file() {
        use ToEngine::OverlayActive;
        const STEPS: &[Step] = &[
            // An area into a file.
            |t| { t.open(false); t.mouse(WM_LBUTTONDOWN, 10, 10); t.mouse(WM_MOUSEMOVE, 109, 59); t.mouse(WM_LBUTTONUP, 109, 59); assert_eq!(t.told(), [OverlayActive(false)]); assert!(t.shot.open.is_none()) },
            // A window onto the clipboard, with Space pressed at once.
            |t| { assert_eq!((t.out(), t.told()), (vec![("file", 100, 50)], vec![])); t.open(true); t.shot.key(OverlayKey::SpaceDown); t.shot.key(OverlayKey::SpaceUp); t.mouse(WM_LBUTTONDOWN, 5, 5); t.mouse(WM_LBUTTONUP, 5, 5); assert_eq!(t.told(), [OverlayActive(false)]) },
            // Esc, and what else closes it, each twice.
            |t| { assert_eq!((t.out(), t.told()), (vec![("clipboard", 90, 60)], vec![])); t.open(false); t.shot.key(OverlayKey::Esc); t.shot.key(OverlayKey::Esc); assert_eq!(t.told(), [OverlayActive(false)]);
                t.open(false); t.shot.cancel(); t.shot.cancel(); assert_eq!(t.told(), [OverlayActive(false)]); t.go_on() },
            // A second screenshot while one is being chosen would show the overlay. It is ignored, and the engine goes on hearing of the first.
            |t| { t.open(false); for (area, clipboard) in [(true, false), (false, false), (false, true)] { t.shot.take(area, clipboard) } assert_eq!(t.told(), []); t.since = std::time::Instant::now() },
            // After the second beat.
            |t| { let s = t.since.elapsed().as_secs_f32(); assert!((1.8..5.0).contains(&s), "{s}"); assert_eq!(t.told(), [OverlayActive(true); 2]); t.shot.cancel(); assert_eq!(t.told(), [OverlayActive(false)]); t.go_on() },
            // What goes wrong is said.
            |t| { assert_eq!(t.out(), []); t.shot.choose(vec![], vec![], false); assert_eq!(t.told(), [ToEngine::Problem(Problem::CaptureFailed)]); t.shot.deliver(vec![], Job::Whole, false) },
            |t| { assert_eq!((t.out(), t.told()), (vec![], vec![ToEngine::Problem(Problem::CaptureFailed)])); t.shot.exits = BAD; t.shot.deliver(vec![pretend(rect(0, 0, 9, 9), 96), pretend(rect(-9, 0, -1, 5), 96)], Job::Whole, false) },
            |t| { assert_eq!((t.out(), t.told()), (vec![("file", 9, 9), ("file", 8, 5)], vec![ToEngine::Problem(Problem::ScreenshotNotSaved)])); t.shot.deliver(vec![pretend(rect(0, 0, 9, 9), 96)], Job::Whole, true) },
            |t| { assert_eq!((t.out(), t.told()), (vec![("clipboard", 9, 9)], vec![ToEngine::Problem(Problem::ClipboardBusy)])); t.go_on() },
        ];
        on_private_desktop("way", || {
            let told = Rc::new(RefCell::new(vec![])); let t = told.clone();
            let code = pump::run("shot test", |_, mail| {
                mail.post(AgentMsg::Engine(FromEngine::CloseAll));
                T { shot: Shot::with(Box::new(move |m| t.borrow_mut().push(m)), mail, GOOD), told, steps: STEPS.iter().copied().collect(), since: std::time::Instant::now() }
            }).unwrap();
            assert_eq!(code, 0, "a step failed");
        });
    }

    /// Reads the real screen, turns it into PNG files in memory and forgets them.
    #[test] fn the_whole_screen_gives_one_picture_per_monitor() {
        static SIZES: Mutex<Vec<(u32, u32)>> = Mutex::new(vec![]);
        fn size(png: &[u8]) { let r = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap(); SIZES.lock().unwrap().push((r.info().width, r.info().height)); }
        struct T { shot: Shot, left: u32 }
        impl Handler for T {
            type Msg = AgentMsg;
            fn on_msg(&mut self, m: AgentMsg) {
                if let AgentMsg::Shot(m) = m { self.shot.on_msg(m) }
                match self.left { 2 => self.shot.take(false, false), 1 => { SIZES.lock().unwrap().push((0, 0)); self.shot.take(false, true) } _ => return pump::quit(0) }
                self.left -= 1;
            }
        }
        std::thread::spawn(|| {
            physical();
            let before = monitors::all();
            let told = Rc::new(RefCell::new(vec![])); let t = told.clone(); let exits = Exits { save: |b| { size(b); Ok(PathBuf::new()) }, copy: |_, b, _| { size(b); Ok(()) } };
            pump::run("whole", |_, mail| { mail.post(AgentMsg::EngineGone); T { shot: Shot::with(Box::new(move |m| t.borrow_mut().push(m)), mail, exits), left: 2 } }).unwrap();
            if told.borrow().contains(&ToEngine::Problem(Problem::CaptureFailed)) || monitors::all() != before { return } // Windows refuses while the PC is locked, and monitors come and go when they wake up
            let sizes: Vec<(u32, u32)> = SIZES.lock().unwrap().clone(); let mut parts = sizes.split(|s| *s == (0, 0)); let (mut files, copied) = (parts.next().unwrap().to_vec(), parts.next().unwrap());
            let mut all: Vec<(u32, u32)> = before.iter().map(|m| (m.rect.width() as u32, m.rect.height() as u32)).collect(); assert_eq!(copied.len(), 1); assert!(all.contains(&copied[0]));
            files.sort(); all.sort(); assert_eq!(files, all); assert_eq!(*told.borrow(), []);
        }).join().unwrap();
    }
}
