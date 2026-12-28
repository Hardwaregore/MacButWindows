//! The unelevated helper: screenshots, Quick Look, opening settings of other apps, displays off and sleep.
pub mod appsettings;
pub mod ql;
pub mod shot;
use mbw_core::cmd::{OverlayKey, QuickLookOp};
use mbw_core::proto::{BUILD, FromEngine, Role, ToEngine};
use mbw_win::battery::{self, Gauge};
use mbw_win::launch::DesktopUser;
use mbw_win::pipe::Client;
use mbw_win::pump::{self, Handler, Mailbox};
use mbw_win::{Win, log};
use std::rc::Rc;
use std::time::Duration;
use windows::Win32::UI::WindowsAndMessaging::{WM_CLOSE, WM_ENDSESSION, WM_TIMER};

/// Handed to the features so they can talk back to the engine.
#[derive(Clone)]
pub struct ToEngineLink { engine: Rc<dyn Fn(ToEngine)> }
impl ToEngineLink {
    /// Never waits. When the engine is gone nothing happens: `EngineGone` is on its way then.
    pub fn send(&self, m: ToEngine) { (self.engine)(m) }
}
pub enum AgentMsg { Engine(FromEngine), EngineGone, Shot(shot::ShotMsg), Ql(ql::QlMsg), /** For the engine, from the thread that reads the battery. */ Battery(ToEngine) }

pub fn run() -> i32 {
    if let Some(user) = DesktopUser::find() { log::start("agent", user) }
    let ended = pump::run("MacButWindows agent", |w, mail| {
        let to_us = mail.clone();
        let engine = Client::connect(move |m| deliver(&to_us, m)).map_err(|e| log::note("agent found no engine", e.code().0 as i64)).ok();
        if engine.is_none() { pump::quit(1) }
        let link = ToEngineLink { engine: Rc::new(move |m| if let Some(e) = &engine { e.send(&m); }) };
        // At once, because the engine waits only 2 s. What it sends from now on waits in the mailbox until the features are there.
        link.send(ToEngine::Hello { build: BUILD, role: Role::Agent });
        Agent { w, features: Real::new(link, mail) }
    });
    ended.unwrap_or_else(|e| { log::note("agent has no window", e.code().0 as i64); 1 })
}
/// Runs on the pipe's thread, which may wait. A message that got lost could leave the screen covered.
fn deliver(to_us: &Mailbox<AgentMsg>, m: Option<FromEngine>) {
    for _ in 0..100 {
        if to_us.post(m.map_or(AgentMsg::EngineGone, AgentMsg::Engine)) { return }
        std::thread::sleep(Duration::from_millis(50));
    }
    // Our window thread hangs, and with it perhaps an overlay. Only the end of the process removes that.
    log::note("agent hangs", 0);
    log::flush();
    std::process::exit(1)
}

/// What the agent can do. The tests put something else in its place, because the real thing looks at the screen and starts programs.
trait Features: 'static {
    fn shot(&mut self, area: bool, clipboard: bool);
    fn key(&mut self, k: OverlayKey);
    fn look(&mut self, op: QuickLookOp);
    fn app_settings(&mut self);
    fn displays_off(&mut self);
    fn sleep(&mut self);
    fn cancel_shot(&mut self);
    fn shot_done(&mut self, m: shot::ShotMsg);
    fn found(&mut self, m: ql::QlMsg);
    /// `log`: Magic Utilities' log may be read.
    fn look_at_battery(&mut self, log: bool);
    fn battery(&mut self, m: ToEngine);
    fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> Option<isize>;
}
struct Real { shot: shot::Shot, ql: ql::QuickLook, gauge: Gauge, link: ToEngineLink }
impl Real {
    fn new(link: ToEngineLink, mail: Mailbox<AgentMsg>) -> Real {
        let to_us = mail.clone();
        let gauge = battery::start(!cfg!(test), move |m| { to_us.post(AgentMsg::Battery(m)); });
        Real { shot: shot::Shot::new(link.clone(), mail.clone()), ql: ql::QuickLook::new(link.clone(), mail), gauge, link }
    }
}
impl Features for Real {
    fn shot(&mut self, area: bool, clipboard: bool) { self.shot.take(area, clipboard) }
    fn key(&mut self, k: OverlayKey) { self.shot.key(k) }
    fn look(&mut self, op: QuickLookOp) { self.ql.op(op) }
    fn app_settings(&mut self) {
        // Starting a program can take a while.
        let started = std::thread::Builder::new().name("appsettings".into()).spawn(appsettings::open_for_front_app);
        if started.is_err() { log::note("no thread for the settings of an app", 0) }
    }
    // The hook sends these when Command and Eject, which Windows does not see, are up. So here nothing hidden is held any more.
    fn displays_off(&mut self) { crate::pc::displays_off(|| false) }
    fn sleep(&mut self) { crate::pc::sleep(|| false) }
    fn cancel_shot(&mut self) { self.shot.cancel() }
    fn shot_done(&mut self, m: shot::ShotMsg) { self.shot.on_msg(m) }
    fn found(&mut self, m: ql::QlMsg) { self.ql.on_msg(m) }
    fn look_at_battery(&mut self, log: bool) { self.gauge.look(log) }
    fn battery(&mut self, m: ToEngine) { self.link.send(m) }
    /// Each looks only at its own windows.
    fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> Option<isize> { self.shot.on_window(w, msg, wp, lp).or_else(|| self.ql.on_window(w, msg, wp, lp)) }
}

/// Timer of the main window: runs out some time after the engine has gone.
const LEAVE: usize = 1;
/// A screenshot may still be on its way to the clipboard.
const LAST_WORK_MS: u32 = 2000;

struct Agent<F> { w: Win, features: F }
impl<F: Features> Agent<F> {
    fn engine_says(&mut self, m: FromEngine) {
        match m {
            FromEngine::Shot { area, clipboard } => self.features.shot(area, clipboard),
            FromEngine::Overlay(k) => self.features.key(k),
            FromEngine::QuickLook(op) => self.features.look(op),
            FromEngine::AppSettings => self.features.app_settings(),
            FromEngine::DisplaysOff => self.features.displays_off(),
            FromEngine::Sleep => self.features.sleep(),
            FromEngine::CloseAll => self.close_all(),
            FromEngine::Battery { log } => self.features.look_at_battery(log),
            // The program was replaced while an older engine runs. That one must not get a helper that speaks differently.
            FromEngine::WrongBuild { .. } => { log::note("agent has another version than the engine", 0); self.leave() }
            // Only the settings window gets these.
            FromEngine::State(_) | FromEngine::Recorded(_) | FromEngine::Rejected(_) => {}
        }
    }
    fn close_all(&mut self) {
        self.features.cancel_shot();
        self.features.look(QuickLookOp::Close);
    }
    fn leave(&mut self) {
        self.close_all();
        pump::start_timer(self.w, LEAVE, LAST_WORK_MS);
    }
}
impl<F: Features> Handler for Agent<F> {
    type Msg = AgentMsg;
    fn on_msg(&mut self, m: AgentMsg) {
        match m {
            AgentMsg::Engine(m) => self.engine_says(m),
            AgentMsg::EngineGone => self.leave(),
            AgentMsg::Shot(m) => self.features.shot_done(m),
            AgentMsg::Ql(m) => self.features.found(m),
            AgentMsg::Battery(m) => self.features.battery(m),
        }
    }
    fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> Option<isize> {
        if w != self.w { return self.features.on_window(w, msg, wp, lp) }
        match (msg, wp) {
            (WM_TIMER, LEAVE) => pump::quit(0),
            // By default Windows would destroy the window and leave the process behind.
            (WM_CLOSE, _) | (WM_ENDSESSION, 1..) => { self.close_all(); pump::quit(0) }
            _ => return None,
        }
        Some(0)
    }
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use super::*;
    use mbw_core::config::{Config, ConfigError};
    use mbw_core::proto::{Notes, Problem, State};
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::Instant;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::StationsAndDesktops::*;
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_SIZE};
    use windows::core::PCWSTR;

    const SOON: Duration = Duration::from_secs(10);
    struct Pretend(Sender<String>);
    /// Never panics: inside a window procedure that ends the whole test program. Nobody listens any more when the test has failed.
    impl Pretend { fn did(&self, s: String) { let _ = self.0.send(s); } }
    impl Features for Pretend {
        fn shot(&mut self, area: bool, clipboard: bool) { self.did(format!("shot {area} {clipboard}")) }
        fn key(&mut self, k: OverlayKey) { self.did(format!("key {k:?}")) }
        fn look(&mut self, op: QuickLookOp) { self.did(format!("look {op:?}")) }
        fn app_settings(&mut self) { self.did("app settings".into()) }
        fn displays_off(&mut self) { self.did("displays off".into()) }
        fn sleep(&mut self) { self.did("sleep".into()) }
        fn cancel_shot(&mut self) { self.did("cancel".into()) }
        fn shot_done(&mut self, _: shot::ShotMsg) { self.did("shot done".into()) }
        fn found(&mut self, _: ql::QlMsg) { self.did("found".into()) }
        fn look_at_battery(&mut self, log: bool) { self.did(format!("battery {log}")) }
        fn battery(&mut self, m: ToEngine) { self.did(format!("{m:?}")) }
        fn on_window(&mut self, _: Win, msg: u32, _: usize, _: isize) -> Option<isize> { if msg == WM_SIZE { self.did("window".into()) } None }
    }
    /// The main window, one window of the features, the mailbox, and in the end the exit code.
    type Running = (Win, Win, Mailbox<AgentMsg>, Receiver<i32>);
    /// On a desktop that is never shown.
    fn start<F: Features>(name: &'static str, make: impl FnOnce(Mailbox<AgentMsg>) -> F + Send + 'static) -> Running {
        let ((tx, rx), (ended, end)) = (channel(), channel());
        std::thread::spawn(move || {
            let title = mbw_win::wide(&format!("MacButWindows.agent.{name}"));
            unsafe { SetThreadDesktop(CreateDesktopW(PCWSTR(title.as_ptr()), PCWSTR::null(), None, DESKTOP_CONTROL_FLAGS(0), 0x1000_0000, None).unwrap()).unwrap() }
            let code = pump::run("agent test", |w, mail| {
                let other = pump::window(Default::default(), windows::Win32::UI::WindowsAndMessaging::WS_POPUP, "agent test, a feature").unwrap();
                let features = make(mail.clone()); tx.send((w, other, mail)).unwrap(); Agent { w, features }
            });
            ended.send(code.unwrap()).unwrap();
        });
        let (w, other, mail) = rx.recv_timeout(SOON).unwrap(); (w, other, mail, end)
    }
    fn post(w: Win, msg: u32, wp: usize) { unsafe { PostMessageW(Some(w.h()), msg, WPARAM(wp), LPARAM(0)).unwrap() } }

    #[test] fn every_message_reaches_its_feature_once() {
        let (tx, did) = channel(); let (w, other, mail, end) = start("route", move |_| Pretend(tx));
        let mut table = vec![(FromEngine::AppSettings, vec!["app settings".to_string()]), (FromEngine::DisplaysOff, vec!["displays off".into()]), (FromEngine::Sleep, vec!["sleep".into()]), (FromEngine::CloseAll, vec!["cancel".into(), "look Close".into()])];
        for (area, clipboard) in [(false, false), (false, true), (true, false), (true, true)] { table.push((FromEngine::Shot { area, clipboard }, vec![format!("shot {area} {clipboard}")])) }
        for k in [OverlayKey::SpaceDown, OverlayKey::SpaceUp, OverlayKey::Esc] { table.push((FromEngine::Overlay(k), vec![format!("key {k:?}")])) }
        for op in [QuickLookOp::Toggle, QuickLookOp::Close, QuickLookOp::SelectionMayHaveMoved] { table.push((FromEngine::QuickLook(op), vec![format!("look {op:?}")])) }
        for m in [FromEngine::State(State { enabled: true, elevated: false, config: Config::default(), notes: Notes::default(), battery: None }), FromEngine::Recorded(None), FromEngine::Rejected(ConfigError::TooBig)] { table.push((m, vec![])) }
        for log in [false, true] { table.push((FromEngine::Battery { log }, vec![format!("battery {log}")])) }
        for (m, want) in table {
            assert!(mail.post(AgentMsg::Engine(m)) && mail.post(AgentMsg::Ql(ql::QlMsg::Selection(None)))); // the second one marks the end of the first
            let got: Vec<_> = std::iter::from_fn(|| Some(did.recv_timeout(SOON).unwrap())).take_while(|d| d != "found").collect(); assert_eq!(got, want, "{m:?}");
        }
        let next = || did.recv_timeout(SOON).unwrap();
        mail.post(AgentMsg::Shot(shot::ShotMsg::Done(Ok(())))); assert_eq!(next(), "shot done"); mail.post(AgentMsg::Battery(ToEngine::Battery(None))); assert_eq!(next(), "Battery(None)");
        post(w, WM_SIZE, 0); post(other, WM_SIZE, 0); assert_eq!(next(), "window"); mail.post(AgentMsg::Ql(ql::QlMsg::Selection(None))); assert_eq!(next(), "found", "the main window is ours");
        post(other, WM_CLOSE, 0); post(other, WM_TIMER, LEAVE); assert!(end.recv_timeout(Duration::from_millis(300)).is_err(), "not our window, not our end");
        post(w, WM_CLOSE, 0); assert_eq!((next(), next(), end.recv_timeout(SOON)), ("cancel".into(), "look Close".into(), Ok(0)));
    }
    #[test] fn without_an_engine_it_closes_everything_and_leaves() {
        for (name, last) in [("gone", AgentMsg::EngineGone), ("build", AgentMsg::Engine(FromEngine::WrongBuild { running: 1 }))] {
            let (tx, did) = channel(); let (_, _, mail, end) = start(name, move |_| Pretend(tx)); let since = Instant::now(); mail.post(last);
            assert_eq!([did.recv_timeout(SOON).unwrap(), did.recv_timeout(SOON).unwrap()], ["cancel", "look Close"]);
            mail.post(AgentMsg::Shot(shot::ShotMsg::Done(Ok(())))); assert_eq!(did.recv_timeout(SOON).unwrap(), "shot done", "{name}: a last picture may still finish");
            assert_eq!(end.recv_timeout(SOON), Ok(0), "{name}"); assert!((1500..6000).contains(&since.elapsed().as_millis()), "{name}");
        }
    }
    #[test] fn sign_out_ends_it_at_once() {
        let (tx, did) = channel(); let (w, _, _mail, end) = start("sign-out", move |_| Pretend(tx)); post(w, WM_ENDSESSION, 0); assert!(end.recv_timeout(Duration::from_millis(200)).is_err(), "sign-out was cancelled");
        post(w, WM_ENDSESSION, 1); assert_eq!((did.recv_timeout(SOON).unwrap(), end.recv_timeout(SOON)), ("cancel".into(), Ok(0)));
    }
    /// The real features. Nothing in here takes a picture, opens a preview or starts a program.
    #[test] fn the_real_features_come_and_go() {
        let (told, news) = channel();
        let (_, _, mail, end) = start("real", move |mail| { let link = ToEngineLink { engine: Rc::new(move |m| { if !matches!(m, ToEngine::Battery(_)) { let _ = told.send(m); } }) }; Real::new(link, mail) });
        for m in [FromEngine::Overlay(OverlayKey::Esc), FromEngine::QuickLook(QuickLookOp::SelectionMayHaveMoved), FromEngine::CloseAll] { mail.post(AgentMsg::Engine(m)); }
        mail.post(AgentMsg::Shot(shot::ShotMsg::Done(Err(Problem::ClipboardBusy)))); assert_eq!(news.recv_timeout(SOON), Ok(ToEngine::Problem(Problem::ClipboardBusy)), "nothing was open, so nothing was closed");
        mail.post(AgentMsg::EngineGone); assert_eq!(end.recv_timeout(SOON), Ok(0)); assert!(news.recv_timeout(SOON).is_err());
    }
    #[test] fn a_full_mailbox_loses_nothing() {
        /// Stays in its first message until `go` is dropped.
        struct Slow { busy: Sender<()>, wait: Receiver<()>, got: Sender<bool> }
        impl Handler for Slow { type Msg = AgentMsg; fn on_msg(&mut self, m: AgentMsg) { let _ = self.busy.send(()); let _ = self.wait.recv(); let _ = self.got.send(matches!(m, AgentMsg::EngineGone)); } }
        let ((got, seen), (go, wait), (tx, rx), (busy, is_busy)) = (channel(), channel(), channel(), channel());
        std::thread::spawn(move || pump::run("agent test", |_, mail| { tx.send(mail).unwrap(); Slow { busy, wait, got } }));
        // Filled only when it takes no more out, or there would be room for one again.
        let mail = rx.recv_timeout(SOON).unwrap(); let more = || mail.post(AgentMsg::Engine(FromEngine::CloseAll)); assert!(more()); is_busy.recv_timeout(SOON).unwrap(); while more() {}
        let t = std::thread::spawn(move || deliver(&mail, None)); std::thread::sleep(Duration::from_millis(200)); assert!(!t.is_finished()); drop(go);
        while !seen.recv_timeout(SOON).expect("lost") {} t.join().unwrap();
    }
}
