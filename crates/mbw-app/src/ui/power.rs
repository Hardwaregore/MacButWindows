//! The question of ctrl+Eject: restart, sleep or shut down. Nothing else in the app can restart or shut down the PC.
use super::{PowerAct, PowerWindow, Settling};
use crate::pc::{self, End, Pc, Stays};
use mbw_win::{launch, log};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::mpsc::{Receiver, Sender, channel};
use windows::core::w;

const TITLE: &str = "Shut Down";
/// Fixed in `power.slint`.
const SIZE: (f32, f32) = (460., 188.);

/// 0 when the user has cancelled or Windows has done what he chose.
pub fn run() -> i32 {
    let Some(_claim) = super::begin(w!("Local\\MacButWindows.power"), TITLE) else { return 0 };
    let Ok(ui) = PowerWindow::new() else { launch::message(super::NO_WINDOW); return 1 };
    let ((jobs, work), (tx, news)) = (channel(), channel());
    let view = View::open(&ui, pc::this_pc(), jobs, news);
    let weak = ui.as_weak();
    std::thread::spawn(move || worker(pc::this_pc(), &work, move |r| tx.send(r).is_ok() && weak.upgrade_in_event_loop(|ui| ui.invoke_news()).is_ok()));
    super::centre(ui.window(), SIZE);
    super::come_to_front(ui.as_weak());
    log::note("power: open", 0);
    if ui.run().is_err() { return 1 }
    // The window is gone by now, so nobody finds it there after the PC has woken up.
    let sleeps = view.borrow().sleeps;
    if sleeps && !pc::sleep_now(pc::this_pc()) { launch::message(NO_SLEEP); return 1 }
    0
}
const NO_SLEEP: &str = "Windows did not put the PC to sleep. Try it with the Start menu.";

/// Asking Windows can take a moment. Meanwhile the window must go on.
fn worker(pc: &dyn Pc, work: &Receiver<End>, post: impl Fn(Result<(), Stays>) -> bool) {
    while let Ok(how) = work.recv() {
        log::note(match how { End::Restart => "power: restart", End::ShutDown => "power: shut down" }, 0);
        if !post(pc.end(how)) { return }
    }
}
fn words(why: Stays) -> &'static str {
    match why {
        Stays::OthersSignedIn => "Somebody else is still signed in to this PC and could lose unsaved work. Sign them out first.",
        Stays::EndsAlready => "Windows is already about to restart or shut down.",
        Stays::Refused => "Windows did not agree. Use the Start menu to restart or shut down.",
    }
}

struct View { ui: slint::Weak<PowerWindow>, pc: &'static dyn Pc, jobs: Sender<End>, news: Receiver<Result<(), Stays>>, clock: slint::Timer, settling: Settling, ready: bool, busy: bool, /** To be done when the window is gone. */ sleeps: bool }
impl View {
    fn open(ui: &PowerWindow, pc: &'static dyn Pc, jobs: Sender<End>, news: Receiver<Result<(), Stays>>) -> Rc<RefCell<View>> {
        let view = Rc::new(RefCell::new(View { ui: ui.as_weak(), pc, jobs, news, clock: slint::Timer::default(), settling: Settling::default(), ready: false, busy: false, sleeps: false }));
        let me = Rc::downgrade(&view); view.borrow().clock.start(slint::TimerMode::Repeated, Settling::TICK, move || act(&me, View::tick));
        let me = Rc::downgrade(&view); ui.on_news(move || act(&me, |v| while let Ok(r) = v.news.try_recv() { v.hear(r) }));
        let me = Rc::downgrade(&view); ui.on_typed(move || act(&me, |v| v.settling.typed()));
        let me = Rc::downgrade(&view); ui.on_choose(move |what| act(&me, |v| v.choose(what)));
        let w = ui.as_weak(); ui.on_leave(move || if let Some(ui) = w.upgrade() { let _ = ui.hide(); });
        let w = ui.as_weak(); ui.on_title_color_changed(move || if let Some(ui) = w.upgrade() { super::color_title(ui.window(), ui.get_title_color()) });
        view
    }
    fn tick(&mut self) {
        self.ready = self.settling.tick(self.pc);
        if self.ready { self.clock.stop() }
    }
    fn choose(&mut self, what: PowerAct) {
        let Some(ui) = self.ui.upgrade().filter(|_| self.ready && !self.busy) else { return };
        ui.set_trouble("".into());
        match what {
            PowerAct::Sleep => { self.sleeps = true; let _ = ui.hide(); }
            PowerAct::Restart => self.busy = self.jobs.send(End::Restart).is_ok(),
            PowerAct::ShutDown => self.busy = self.jobs.send(End::ShutDown).is_ok(),
        }
    }
    fn hear(&mut self, r: Result<(), Stays>) {
        self.busy = false;
        let Some(ui) = self.ui.upgrade() else { return };
        match r { Ok(()) => { let _ = ui.hide(); } Err(why) => ui.set_trouble(words(why).into()) }
    }
}
fn act(me: &Weak<RefCell<View>>, f: impl FnOnce(&mut View)) { if let Some(view) = me.upgrade() { f(&mut view.borrow_mut()) } }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pc::tests::Pretend;
    #[test] fn the_worker_asks_once_and_tells_what_windows_said() {
        let pc = Pretend::new(); let ((jobs, work), (tx, news)) = (channel(), channel()); *pc.stays.lock().unwrap() = Some(Stays::OthersSignedIn);
        jobs.send(End::ShutDown).unwrap(); jobs.send(End::Restart).unwrap(); drop(jobs); worker(pc, &work, |r| tx.send(r).is_ok()); assert_eq!(news.try_iter().collect::<Vec<_>>(), [Err(Stays::OthersSignedIn); 2]); assert_eq!(pc.take(), ["ShutDown", "Restart"]);
    }
    #[test] fn words_help() { for why in [Stays::OthersSignedIn, Stays::EndsAlready, Stays::Refused] { assert!(words(why).ends_with('.')) } }
}

#[cfg(all(test, debug_assertions))] // see `screen`
mod window_tests {
    use super::super::screen::{Screen, picture_folder};
    use super::*;
    use crate::pc::tests::Pretend;
    use i_slint_backend_testing::AccessibleRole as Is;
    use slint::SharedString;
    use slint::language::ColorScheme;
    use slint::platform::{Key, WindowEvent};

    const QUESTION: &str = "Are you sure you want to shut down your computer now?";
    struct Bench { s: Screen<PowerWindow>, view: Rc<RefCell<View>>, pc: &'static Pretend, jobs: Receiver<End>, tx: Sender<Result<(), Stays>> }
    impl Bench {
        /// Ready for an answer.
        fn new() -> Bench { let b = Bench::early(1.); b.s.wait(500); b }
        fn early(scale: f32) -> Bench {
            let s = Screen::new(PowerWindow::new, SIZE, scale); let (pc, (jobs, work), (tx, news)) = (Pretend::new(), channel(), channel());
            Bench { view: View::open(&s.ui, pc, jobs, news), s, pc, jobs: work, tx }
        }
        fn asked(&self) -> Vec<End> { self.jobs.try_iter().collect() }
        fn sleeps(&self) -> bool { self.view.borrow().sleeps }
        fn typed(&self, c: char) { let text = SharedString::from(c); let w = self.s.ui.window(); w.dispatch_event(WindowEvent::KeyPressed { text: text.clone() }); w.dispatch_event(WindowEvent::KeyReleased { text }); self.s.wait(0) }
        fn hear(&self, r: Result<(), Stays>) { self.tx.send(r).unwrap(); self.s.ui.invoke_news(); self.s.wait(0) }
    }
    #[test] fn keys_as_on_a_mac() {
        for (key, end) in [('r', End::Restart), ('R', End::Restart)] { let b = Bench::new(); assert!(b.s.says(QUESTION)); b.typed(key); assert_eq!(b.asked(), [end]); assert!(!b.sleeps() && b.s.is_open()); }
        let b = Bench::new(); b.s.press(Key::Return); assert_eq!(b.asked(), [End::ShutDown]);
        for key in ['s', 'S'] { let b = Bench::new(); b.typed(key); assert!(b.sleeps()); assert_eq!(b.asked(), []); assert!(!b.s.is_open(), "it sleeps when the window is gone"); }
        let b = Bench::new(); b.s.press(Key::Escape); assert!(!b.s.is_open() && !b.sleeps()); assert_eq!(b.asked(), []);
        let b = Bench::new(); for c in ['a', 'x', ' ', '1'] { b.typed(c) } b.s.press(Key::Tab); assert_eq!(b.asked(), []); assert!(b.s.is_open() && !b.sleeps());
    }
    #[test] fn with_the_mouse() {
        for (name, end) in [("Restart", End::Restart), ("Shut Down", End::ShutDown)] { let b = Bench::new(); b.s.click(Is::Button, name); assert_eq!(b.asked(), [end]); b.s.click(Is::Button, name); assert_eq!(b.asked(), [], "once is enough"); }
        let b = Bench::new(); b.s.click(Is::Button, "Cancel"); assert!(!b.s.is_open()); let b = Bench::new(); b.s.click(Is::Button, "Sleep"); assert!(b.sleeps() && !b.s.is_open());
        let b = Bench::new(); assert_eq!(b.s.all(Is::Button).iter().map(|e| e.accessible_label().unwrap().to_string()).collect::<Vec<_>>(), ["Restart", "Sleep", "Cancel", "Shut Down"]);
    }
    #[test] fn the_button_with_the_focus_is_the_one_that_counts() {
        let b = Bench::new(); for _ in 0..3 { b.s.press(Key::Tab) } b.s.press(Key::Return); assert!(!b.s.is_open(), "Cancel"); assert_eq!(b.asked(), []);
        let b = Bench::new(); b.s.press(Key::Tab); b.s.press(Key::Space); assert_eq!(b.asked(), [End::Restart]); let b = Bench::new(); b.s.press(Key::Tab); b.typed('s'); assert!(b.sleeps()); let b = Bench::new(); b.s.press(Key::Tab); b.s.press(Key::Escape); assert!(!b.s.is_open());
    }
    #[test] fn held_keys_press_nothing() {
        let b = Bench::early(1.); let all = || { b.typed('r'); b.typed('s'); b.s.press(Key::Return); b.s.click(Is::Button, "Shut Down"); assert_eq!(b.asked(), []); assert!(b.s.is_open() && !b.sleeps()) };
        all(); b.s.wait(300); all(); b.pc.hold(true); b.s.wait(1000); all(); b.pc.hold(false); b.s.wait(200); all(); b.s.wait(200); all(); b.s.wait(300); b.typed('r'); assert_eq!(b.asked(), [End::Restart]);
        // Somebody who goes on typing, with and without the focus on a button.
        for tabs in [0, 1, 4] { let b = Bench::early(1.); for _ in 0..tabs { b.s.press(Key::Tab) } for c in "shut down or restart\nyes\n".chars().cycle().take(100) { b.typed(c); b.s.wait(100) } assert_eq!(b.asked(), []); assert!(b.s.is_open() && !b.sleeps()); b.s.wait(200); b.typed('r'); assert_eq!(b.asked(), [End::Restart]) }
        // Repeats of a key that is held, and keys together with ctrl, option or cmd.
        let b = Bench::new(); for k in ["r", "s", "\n"] { for _ in 0..3 { b.s.ui.window().dispatch_event(WindowEvent::KeyPressRepeated { text: k.into() }) } } assert_eq!(b.asked(), []);
        for m in [Key::Control, Key::Alt, Key::Meta] { let m = SharedString::from(m); b.s.ui.window().dispatch_event(WindowEvent::KeyPressed { text: m.clone() }); b.typed('r'); b.typed('s'); b.s.press(Key::Return); b.s.ui.window().dispatch_event(WindowEvent::KeyReleased { text: m }); } assert_eq!(b.asked(), []); assert!(b.s.is_open() && !b.sleeps()); b.typed('r'); assert_eq!(b.asked(), [End::Restart]);
        // The same when a button has the focus.
        for tabs in 1..=4 { for m in [Key::Control, Key::Alt, Key::Meta] {
            let b = Bench::new(); for _ in 0..tabs { b.s.press(Key::Tab) } let m = SharedString::from(m); b.s.ui.window().dispatch_event(WindowEvent::KeyPressed { text: m.clone() }); b.s.press(Key::Return); b.s.press(Key::Space); assert_eq!(b.asked(), []); assert!(b.s.is_open() && !b.sleeps());
            b.s.ui.window().dispatch_event(WindowEvent::KeyReleased { text: m }); b.s.press(Key::Space); assert!(!b.asked().is_empty() || !b.s.is_open(), "alone it presses the button");
        } }
        let b = Bench::new(); b.s.press(Key::Tab); for k in [Key::Return, Key::Space] { for _ in 0..3 { b.s.ui.window().dispatch_event(WindowEvent::KeyPressRepeated { text: SharedString::from(k) }) } } assert_eq!(b.asked(), [], "held on a button");
        let b = Bench::early(1.); b.pc.hold(true); b.s.press(Key::Escape); assert!(!b.s.is_open(), "Cancel always works");
    }
    #[test] fn a_key_that_never_comes_up_does_not_lock_the_window() { let b = Bench::early(1.); b.pc.hold(true); b.s.wait(2900); b.typed('r'); assert_eq!(b.asked(), []); b.s.wait(100); b.typed('r'); assert_eq!(b.asked(), [End::Restart]) }
    #[test] fn no_countdown() { let b = Bench::new(); b.s.wait(600_000); assert!(b.s.is_open()); assert_eq!(b.asked(), []); assert!(b.pc.take().is_empty()) }
    #[test] fn what_windows_says() {
        let b = Bench::new(); b.s.press(Key::Return); b.hear(Err(Stays::OthersSignedIn)); assert!(b.s.says("Somebody else is still signed in") && b.s.is_open()); b.asked(); b.typed('r'); assert_eq!(b.asked(), [End::Restart], "try again"); assert!(!b.s.says("Somebody else")); b.hear(Ok(())); assert!(!b.s.is_open());
        assert!(b.pc.take().is_empty(), "the window itself does nothing");
    }

    /// Draws the window for a person to look at: `MBW_PICTURES=folder cargo test pictures -- --ignored`
    #[test] #[ignore] fn pictures_of_power() {
        let dir = picture_folder();
        for scale in [1., 1.25, 1.5] { for (theme, scheme) in [("light", ColorScheme::Light), ("dark", ColorScheme::Dark)] {
            let b = Bench::early(scale); b.s.ui.set_colors(scheme); let shot = |name: &str| { b.s.wait(400); b.s.picture(&dir.join(format!("pw-{name}-{theme}-{}.png", (scale * 100.) as u32))) };
            shot("question"); b.s.press(Key::Tab); shot("focus"); b.hear(Err(Stays::OthersSignedIn)); shot("trouble");
        } }
    }
}
