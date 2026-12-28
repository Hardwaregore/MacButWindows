//! The Eject window. Two workers look at the drives every second and eject them; the window only shows and asks.
use super::drives::{self, Drive, Ejected, Kind};
use super::{DriveRow, EjectWindow, Settling};
use crate::pc::{self, Pc, Target, Veto};
use mbw_win::{launch, log};
use slint::{ComponentHandle, Model, ModelRc, SharedString, TimerMode, VecModel};
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;
use windows::core::w;

const TITLE: &str = "Eject";
const SIZE: (f32, f32) = (400., 320.);

/// 0 when the window was closed.
pub fn run() -> i32 {
    let Some(_claim) = super::begin(w!("Local\\MacButWindows.eject"), TITLE) else { return 0 };
    let Ok(ui) = EjectWindow::new() else { launch::message(super::NO_WINDOW); return 1 };
    let ((usb, usb_work), (discs, discs_work), (tx, news)) = (channel(), channel(), channel());
    let _view = View::open(&ui, pc::this_pc(), [usb, discs], news);
    for (part, look, work) in [(Part::Usb, drives::usb as Look, usb_work), (Part::Discs, drives::discs, discs_work)] {
        let (tx, weak) = (tx.clone(), ui.as_weak());
        let post = move |n| tx.send(n).is_ok() && weak.upgrade_in_event_loop(|ui| ui.invoke_news()).is_ok();
        let source = Source { look, is_there: drives::is_there, pc: pc::this_pc(), every: Duration::from_secs(1), again: Duration::from_millis(500) };
        std::thread::spawn(move || worker(part, source, &work, post));
    }
    super::centre(ui.window(), SIZE);
    super::come_to_front(ui.as_weak());
    log::note("eject: open", 0);
    ui.run().is_err() as i32
}

/// Discs have a worker of their own: a scratched one can keep Windows busy for a minute, and that must not hold up a USB stick.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Part { Usb, Discs }
fn part(d: &Drive) -> usize { (if d.kind == Kind::Disc { Part::Discs } else { Part::Usb }) as usize }
enum News { /** None: Windows did not say. */ List(Part, Option<Vec<Drive>>), Done(Part, Result<Drive, String>) }

// ---- The workers ----

type Look = fn(&mut Ejected) -> Option<Vec<Drive>>;
/// The tests have their own.
struct Source { look: Look, is_there: fn(&Drive) -> bool, pc: &'static dyn Pc, every: Duration, /** Before the next try. */ again: Duration }

/// `work` brings the drive to eject.
fn worker(part: Part, s: Source, work: &Receiver<Drive>, post: impl Fn(News) -> bool) {
    let mut ejected = Ejected::new();
    loop {
        // Looking closes everything it opens. Otherwise our own handle could be what keeps a drive.
        if !post(News::List(part, (s.look)(&mut ejected))) { return }
        let d = match work.recv_timeout(s.every) { Ok(d) => d, Err(RecvTimeoutError::Timeout) => continue, Err(RecvTimeoutError::Disconnected) => return };
        // Looked at once more: it may be gone, or Windows may have moved its page file there.
        let done = match (s.look)(&mut ejected).map(|now| now.into_iter().find(|n| n.id == d.id)) {
            Some(Some(d)) => match eject(s.pc, &d.target, s.again) {
                Ok(()) => { if let Target::Medium(units) = &d.target { ejected.extend(units.iter().map(|u| u.id.clone())) } log::note("eject: done", 0); Ok(d) }
                Err(why) => { log::note("eject: not done", 0); Err(refused(&d, &why)) }
            },
            Some(None) if !(s.is_there)(&d) => Err(format!("“{}” is not connected any more.", d.name)),
            Some(None) => Err(format!("“{}” cannot be ejected now. Shut down the PC before you {}.", d.name, out(&d))),
            None => Err(format!("Windows did not say whether “{}” can be ejected. Do not {} yet. Try again.", d.name, out(&d))),
        };
        if !post(News::Done(part, done)) { return }
    }
}
/// A virus scanner or the search index is often still at work for a moment, so Windows is asked three times.
fn eject(pc: &dyn Pc, what: &Target, again: Duration) -> Result<(), Veto> {
    for _ in 0..2 {
        match pc.eject(what) { Ok(()) => return Ok(()), Err(why @ (Veto::Rights | Veto::Partly)) => return Err(why), Err(_) => std::thread::sleep(again) }
    }
    pc.eject(what)
}

// ---- Words ----

/// What must wait until the drive is ejected.
fn out(d: &Drive) -> &'static str { match d.kind { Kind::Stick | Kind::Disk | Kind::Device => "unplug it", Kind::Card | Kind::Disc => "take it out" } }
/// `others`: what is still listed.
fn done(d: &Drive, others: &[Drive]) -> String {
    let now = match d.kind { Kind::Stick | Kind::Disk | Kind::Device => "You can unplug it now.", Kind::Card => "You can take the card out now.", Kind::Disc => "You can take the disc out now." };
    // What counts as a reader can also be a camera or a phone with two cards, and those are unplugged as a whole.
    let other = others.iter().find(|o| d.kind == Kind::Card && o.kind == Kind::Card && o.usb == d.usb).map_or(String::new(), |o| format!(" Do not unplug the device yet: “{}” is still in use.", o.name));
    format!("“{}” is ejected. {now}{other}", d.name)
}
fn refused(d: &Drive, why: &Veto) -> String {
    let (name, out) = (&d.name, out(d));
    match why {
        Veto::Program(p) => format!("The program {p} still uses “{name}”. Close it and try again."),
        Veto::Service(s) => format!("The Windows service {s} still uses “{name}”. Wait a moment and try again."),
        Veto::InUse => format!("A program still uses “{name}”. Close its files and folders in all programs, then try again."),
        Veto::Rights => format!("Windows does not let you eject “{name}”. Shut down the PC before you {out}."),
        Veto::Partly => format!("Windows ejected only a part of “{name}”. Try again, or shut down the PC before you {out}."),
        Veto::Other => format!("Windows could not eject “{name}”. Try again, or shut down the PC before you {out}."),
    }
}
const UNKNOWN: &str = "Windows did not say which drives are connected. Use “Safely Remove Hardware” next to the clock.";
const SLOW: &str = "A drive does not answer yet. Wait a little longer, or use “Safely Remove Hardware” next to the clock.";
fn row(d: &Drive) -> DriveRow {
    let (sign, kind) = match d.kind { Kind::Stick => ("\u{E88E}", "USB stick"), Kind::Disk => ("\u{EDA2}", "USB disk"), Kind::Card => ("\u{E7F1}", "Memory card"), Kind::Device => ("\u{E88E}", "USB device"), Kind::Disc => ("\u{E958}", "Disc") };
    let size = if d.bytes > 0 { drives::size(d.bytes) } else { String::new() };
    let join = |parts: &[&str], with: &str| -> SharedString { parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(with).into() };
    DriveRow { name: d.name.as_str().into(), about: join(&[&d.letters, &size], "  ·  "), spoken: join(&[kind, &d.letters, &size], ", "), sign: sign.into() }
}

// ---- The window ----

/// Long enough to read it.
const NOTHING: Duration = Duration::from_millis(2500);
const AFTER_MESSAGE: Duration = Duration::from_millis(5000);
/// After this long without an answer the user learns what to do. Windows cannot be told to stop, so the worker goes on waiting.
const ANSWER: Duration = Duration::from_secs(30);
const FIRST_LOOK: Duration = Duration::from_secs(15);

/// A drive that is being ejected.
struct Job { name: String, out: &'static str, late: bool, /** Ends with the job. */ _limit: slint::Timer }
impl Job {
    fn says(&self) -> String {
        let Job { name, out, late, .. } = self;
        if *late { format!("“{name}” does not answer. Do not {out}. Close programs that use it, or shut down the PC first.") } else { format!("Ejecting “{name}”…") }
    }
}
/// The arrays have a place for each `Part`.
struct View {
    me: Weak<RefCell<View>>, ui: slint::Weak<EjectWindow>, pc: &'static dyn Pc, jobs: [Sender<Drive>; 2], news: Receiver<News>,
    /// What each worker said last.
    said: [Option<Option<Vec<Drive>>>; 2],
    list: Vec<Drive>, rows: Rc<VecModel<DriveRow>>,
    /// The `id` of a drive. When it is gone, nothing is chosen: Return must never eject a drive that the user has not seen as the chosen one.
    chosen: Option<String>,
    /// The first drive has been chosen for the user. That happens only once.
    offered: bool,
    /// Counts from the moment when drives appear.
    clock: slint::Timer, settling: Settling, ready: bool,
    busy: [Option<Job>; 2], message: String, good: bool,
    /// The first look takes too long.
    slow: bool, patience: slint::Timer,
    /// Closes the window when there is nothing to eject.
    closing: slint::Timer, closes: bool,
}
impl View {
    fn open(ui: &EjectWindow, pc: &'static dyn Pc, jobs: [Sender<Drive>; 2], news: Receiver<News>) -> Rc<RefCell<View>> {
        let rows = Rc::new(VecModel::default());
        ui.set_drives(ModelRc::from(rows.clone()));
        let view = Rc::new_cyclic(|me| RefCell::new(View {
            me: me.clone(), ui: ui.as_weak(), pc, jobs, news, said: [None, None], list: vec![], rows, chosen: None, offered: false, clock: slint::Timer::default(), settling: Settling::default(), ready: false,
            busy: [None, None], message: String::new(), good: false, slow: false, patience: slint::Timer::default(), closing: slint::Timer::default(), closes: false,
        }));
        let on = |f: fn(&mut View)| { let me = Rc::downgrade(&view); move || act(&me, f) };
        view.borrow().patience.start(TimerMode::SingleShot, FIRST_LOOK, on(|v| v.slow = true));
        ui.on_news(on(|v| while let Ok(n) = v.news.try_recv() { v.hear(n) }));
        ui.on_eject(on(View::eject));
        ui.on_typed(on(|v| v.settling.typed()));
        let me = Rc::downgrade(&view); ui.on_choose(move |i| act(&me, |v| v.choose(i)));
        let w = ui.as_weak(); ui.on_leave(move || if let Some(ui) = w.upgrade() { let _ = ui.hide(); });
        let w = ui.as_weak(); ui.on_title_color_changed(move || if let Some(ui) = w.upgrade() { super::color_title(ui.window(), ui.get_title_color()) });
        view
    }
    fn hear(&mut self, n: News) {
        match n {
            News::List(part, l) => { self.said[part as usize] = Some(l); self.merge() }
            News::Done(part, r) => {
                self.busy[part as usize] = None;
                self.good = r.is_ok();
                self.message = match r {
                    Ok(d) => {
                        // It must not stand there as if it were still connected until the next look.
                        for l in self.said.iter_mut().flatten().flatten() { l.retain(|o| o.id != d.id && !d.takes_along(o)) }
                        self.merge();
                        done(&d, &self.list)
                    }
                    Err(why) => why,
                };
            }
        }
    }
    /// The list must not jump under the pointer: known drives keep their place, new ones come last.
    fn merge(&mut self) {
        let [mut new, mut discs] = self.said.each_ref().map(|l| l.clone().flatten().unwrap_or_default());
        discs.retain(|d| !new.iter().any(|u| u.takes_along(d)));
        new.append(&mut discs);
        let place = |d: &Drive| self.list.iter().position(|o| o.id == d.id);
        // Somebody has plugged something in, perhaps the drive that "can be unplugged now".
        if new.iter().any(|d| place(d).is_none()) { self.message.clear() }
        new.sort_by_key(|d| place(d).unwrap_or(usize::MAX));
        if self.list.is_empty() && let Some(first) = new.first() {
            // Return or a click may have been meant for something else.
            (self.ready, self.settling) = (false, Settling::default());
            let me = self.me.clone();
            self.clock.start(TimerMode::Repeated, Settling::TICK, move || act(&me, View::tick));
            if !self.offered { (self.chosen, self.offered) = (Some(first.id.clone()), true) }
        }
        self.chosen = self.chosen.take().filter(|id| new.iter().any(|d| d.id == *id));
        self.list = new;
    }
    fn tick(&mut self) {
        self.ready = self.settling.tick(self.pc);
        if self.ready { self.clock.stop() }
    }
    fn choose(&mut self, i: i32) {
        let Some(d) = usize::try_from(i).ok().and_then(|i| self.list.get(i)) else { return };
        self.chosen = Some(d.id.clone());
        self.message.clear();
    }
    fn chosen(&self) -> Option<usize> { self.list.iter().position(|d| Some(&d.id) == self.chosen.as_ref()) }
    fn eject(&mut self) {
        let Some(d) = self.chosen().map(|i| &self.list[i]).filter(|d| self.ready && self.busy[part(d)].is_none()) else { return };
        self.message.clear();
        let part = part(d);
        if self.jobs[part].send(d.clone()).is_err() { return }
        let (me, limit) = (self.me.clone(), slint::Timer::default());
        limit.start(TimerMode::SingleShot, ANSWER, move || act(&me, |v| if let Some(job) = &mut v.busy[part] { job.late = true }));
        self.busy[part] = Some(Job { name: d.name.clone(), out: out(d), late: false, _limit: limit });
    }
    fn show(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let rows: Vec<DriveRow> = self.list.iter().map(row).collect();
        if rows.len() == self.rows.row_count() {
            for (i, r) in rows.into_iter().enumerate() { if self.rows.row_data(i).as_ref() != Some(&r) { self.rows.set_row_data(i, r) } }
        } else { self.rows.set_vec(rows) }
        let chosen = self.chosen();
        ui.set_chosen(chosen.map_or(-1, |i| i as i32));
        ui.set_busy(chosen.is_some_and(|i| self.busy[part(&self.list[i])].is_some()));
        let looking = self.said.iter().any(Option::is_none);
        let unknown = self.said.contains(&Some(None));
        ui.set_looking(looking);

        // One can be ejected while the other worker is still busy, or while its drive does not answer.
        let jobs: Vec<&Job> = self.busy.iter().flatten().collect();
        let mut lines: Vec<String> = jobs.iter().map(|j| j.says()).collect();
        if !self.message.is_empty() { lines.insert(0, self.message.clone()) }
        let doubt = lines.is_empty() && (unknown || looking && self.slow);
        if doubt { lines.push(if unknown { UNKNOWN } else { SLOW }.into()) }
        ui.set_good(self.good && !self.message.is_empty() && jobs.is_empty());
        ui.set_bad(doubt || !self.good && !self.message.is_empty() || jobs.iter().any(|j| j.late));
        ui.set_message(lines.join("\n").into());

        let closes = self.list.is_empty() && jobs.is_empty() && !looking && !unknown;
        if closes && !self.closes {
            let w = self.ui.clone();
            self.closing.start(TimerMode::SingleShot, if self.message.is_empty() { NOTHING } else { AFTER_MESSAGE }, move || if let Some(ui) = w.upgrade() { let _ = ui.hide(); });
        } else if !closes { self.closing.stop() }
        self.closes = closes;
    }
}
fn act(me: &Weak<RefCell<View>>, f: impl FnOnce(&mut View)) {
    let Some(view) = me.upgrade() else { return };
    let mut view = view.borrow_mut();
    f(&mut view);
    view.show();
}

#[cfg(test)]
mod tests {
    use super::super::drives::tests::{drive, inside};
    use super::*;
    use crate::pc::tests::Pretend;
    use std::sync::Mutex;

    #[test] fn three_tries() {
        let pc = Pretend::new(); let what = Target::Device("a".into()); let tries = |v: &[Veto]| { *pc.vetoes.lock().unwrap() = v.into(); let r = eject(pc, &what, Duration::ZERO); pc.vetoes.lock().unwrap().clear(); (pc.take().len(), r) };
        assert_eq!(tries(&[]), (1, Ok(()))); assert_eq!(tries(&[Veto::InUse, Veto::Other]), (3, Ok(()))); assert_eq!(tries(&[Veto::InUse, Veto::InUse, Veto::Program("vlc".into()), Veto::Other]), (3, Err(Veto::Program("vlc".into())))); for why in [Veto::Rights, Veto::Partly] { assert_eq!(tries(std::slice::from_ref(&why)), (1, Err(why)), "asking again does not help") }
    }
    #[test] fn what_the_user_reads() {
        let of = |kind| drive("a", kind, "PHOTOS", "E:", 64); let (stick, card) = (of(Kind::Stick), of(Kind::Card));
        let done = |d: &Drive| super::done(d, &[drive("x", Kind::Stick, "X", "X:", 8)]); assert_eq!(done(&stick), "“PHOTOS” is ejected. You can unplug it now."); assert_eq!(done(&card), "“PHOTOS” is ejected. You can take the card out now."); assert!([Kind::Disk, Kind::Device].iter().all(|k| done(&of(*k)).ends_with("You can unplug it now.")) && done(&of(Kind::Disc)).ends_with("take the disc out now."));
        let slot = |name, device| inside(drive(name, Kind::Card, name, "", 8), device); assert_eq!(super::done(&slot("A", "r"), &[slot("B", "r")]), "“A” is ejected. You can take the card out now. Do not unplug the device yet: “B” is still in use."); assert!(super::done(&slot("A", "r"), &[slot("B", "other")]).ends_with("card out now."));
        assert_eq!(refused(&stick, &Veto::Program("vlc".into())), "The program vlc still uses “PHOTOS”. Close it and try again."); assert_eq!(refused(&stick, &Veto::InUse), "A program still uses “PHOTOS”. Close its files and folders in all programs, then try again."); assert!(refused(&card, &Veto::Other).ends_with("before you take it out."));
        for why in [Veto::Service("WSearch".into()), Veto::Rights, Veto::Partly, Veto::Other, Veto::InUse] { assert!(!refused(&stick, &why).contains("unplug it now")) }
        let r = row(&stick); assert_eq!((&r.about[..], &r.spoken[..]), ("E:  ·  64 GB", "USB stick, E:, 64 GB")); let r = row(&Drive { letters: String::new(), bytes: 0, ..of(Kind::Disc) }); assert_eq!((&r.about[..], &r.spoken[..]), ("", "Disc"));
    }

    /// What is connected to the pretend PC. A `Look` cannot carry anything, so every test has its own thread-safe place for it.
    static SHELF: Mutex<Option<Vec<Drive>>> = Mutex::new(None);
    /// Still connected, but not offered.
    static BEHIND: Mutex<Vec<String>> = Mutex::new(vec![]);
    #[test] fn the_worker_looks_again_before_it_ejects() {
        fn look(ejected: &mut Ejected) -> Option<Vec<Drive>> { SHELF.lock().unwrap().as_ref().map(|s| s.iter().filter(|d| !ejected.contains(&d.id)).cloned().collect()) }
        let is_there = |d: &Drive| BEHIND.lock().unwrap().contains(&d.id); let pc = Pretend::new(); let put = |d: Vec<Drive>| *SHELF.lock().unwrap() = Some(d); let (a, b) = (drive("a", Kind::Stick, "A", "E:", 8), drive("b", Kind::Card, "B", "F:", 8)); put(vec![drive("a", Kind::Stick, "A", "E:", 8), drive("b", Kind::Card, "B", "F:", 8)]);
        let ((jobs, work), (tx, news)) = (channel::<Drive>(), channel()); let t = std::thread::spawn(move || worker(Part::Usb, Source { look, is_there, pc, every: Duration::from_millis(20), again: Duration::ZERO }, &work, |n| tx.send(n).is_ok()));
        let next = || news.recv_timeout(Duration::from_secs(20)).unwrap(); let len = || loop { if let News::List(Part::Usb, l) = next() { return l.unwrap().len() } }; let result = || { let t = std::time::Instant::now(); loop { assert!(t.elapsed() < Duration::from_secs(30)); if let News::Done(Part::Usb, r) = next() { return r } } }; let send = |d: &Drive| jobs.send(d.clone()).unwrap();
        assert_eq!((len(), len()), (2, 2), "again and again"); send(&b); assert_eq!(result().unwrap().name, "B"); assert_eq!(pc.take(), [r#"Medium([Unit { id: "b", volumes: ["volume of b"] }])"#]); assert_eq!(len(), 1, "the card is still in the reader, but not offered again");
        send(&a); assert_eq!(result().unwrap().name, "A"); assert_eq!(pc.take(), [r#"Device("a")"#]);
        *pc.vetoes.lock().unwrap() = vec![Veto::InUse; 3]; send(&a); assert!(result().unwrap_err().starts_with("A program still uses “A”")); assert_eq!(pc.take().len(), 3);
        // Gone, or not to be offered any more: the PC is not even asked.
        put(vec![]); send(&a); assert_eq!(result().unwrap_err(), "“A” is not connected any more.");
        // Still there: nobody may be told to unplug it.
        *BEHIND.lock().unwrap() = vec!["a".into(), "b".into()]; send(&a); assert_eq!(result().unwrap_err(), "“A” cannot be ejected now. Shut down the PC before you unplug it."); send(&b); assert!(result().unwrap_err().ends_with("before you take it out."));
        *SHELF.lock().unwrap() = None; send(&a); assert_eq!(result().unwrap_err(), "Windows did not say whether “A” can be ejected. Do not unplug it yet. Try again."); assert!(pc.take().is_empty()); drop(jobs); t.join().unwrap();
    }
}

#[cfg(all(test, debug_assertions))] // see `screen`
mod window_tests {
    use super::super::drives::tests::{drive, inside};
    use super::super::screen::{Screen, picture_folder};
    use super::*;
    use crate::pc::tests::Pretend;
    use i_slint_backend_testing::AccessibleRole as Is;
    use slint::language::ColorScheme;
    use slint::platform::Key;

    struct Bench { s: Screen<EjectWindow>, view: Rc<RefCell<View>>, pc: &'static Pretend, tx: Sender<News>, usb: Receiver<Drive>, discs: Receiver<Drive> }
    fn four() -> Vec<Drive> { vec![drive("a", Kind::Stick, "PHOTOS", "E:", 64), drive("b", Kind::Disk, "Backup, Archive", "F:, G:", 2000), drive("c", Kind::Card, "CAMERA", "H:", 32)] }
    fn disc() -> Drive { Drive { bytes: 700_000_000, ..drive("d", Kind::Disc, "MUSIC", "D:", 0) } }
    impl Bench {
        /// With drives, and ready for an answer.
        fn new() -> Bench { let b = Bench::early(); b.s.wait(500); b }
        fn early() -> Bench { let b = Bench::sized(1.); b.usb(four()); b.discs(vec![disc()]); b }
        fn sized(scale: f32) -> Bench {
            let s = Screen::new(EjectWindow::new, SIZE, scale); let ((u, usb), (d, discs), (tx, news)) = (channel(), channel(), channel());
            let pc = Pretend::new(); let view = View::open(&s.ui, pc, [u, d], news); act(&Rc::downgrade(&view), |_| {}); s.wait(0); Bench { s, view, pc, tx, usb, discs }
        }
        fn hear(&self, n: News) { assert!(self.tx.send(n).is_ok()); self.s.ui.invoke_news(); self.s.wait(0) }
        fn usb(&self, d: Vec<Drive>) { self.hear(News::List(Part::Usb, Some(d))) }
        fn discs(&self, d: Vec<Drive>) { self.hear(News::List(Part::Discs, Some(d))) }
        fn done(&self, r: Result<Drive, String>) { self.hear(News::Done(Part::Usb, r)) }
        fn jobs(&self) -> (Vec<String>, Vec<String>) { let ids = |r: &Receiver<Drive>| r.try_iter().map(|d| d.id).collect(); (ids(&self.usb), ids(&self.discs)) }
        fn names(&self) -> Vec<String> { self.s.all(Is::ListItem).iter().map(|e| e.accessible_label().unwrap().into()).collect() }
        /// Empty if nothing is chosen.
        fn chosen(&self) -> String { self.s.all(Is::ListItem).iter().find(|e| e.accessible_item_selected() == Some(true)).map(|e| e.accessible_label().unwrap().into()).unwrap_or_default() }
        fn enabled(&self) -> bool { self.s.find(Is::Button, "Eject").unwrap().accessible_enabled().unwrap() }
    }
    fn none() -> (Vec<String>, Vec<String>) { (vec![], vec![]) }

    #[test] fn arrows_and_return() {
        let b = Bench::new(); assert_eq!(b.names(), ["PHOTOS", "Backup, Archive", "CAMERA", "MUSIC"]); assert_eq!(b.chosen(), "PHOTOS"); b.s.press(Key::UpArrow); b.s.press(Key::DownArrow); assert_eq!(b.chosen(), "Backup, Archive"); assert_eq!(b.jobs(), none());
        b.s.press(Key::Return); assert_eq!(b.jobs(), (vec!["b".into()], vec![])); assert!(b.s.says("Ejecting “Backup, Archive”…")); assert!(!b.enabled(), "one after the other");
        b.s.press(Key::Return); b.s.ui.invoke_eject(); for i in [-1, 9] { b.s.ui.invoke_choose(i) } assert_eq!((b.jobs(), b.chosen()), (none(), "Backup, Archive".into()));
        b.done(Ok(four().remove(1))); assert!(b.s.says("“Backup, Archive” is ejected. You can unplug it now.")); assert_eq!(b.names(), ["PHOTOS", "CAMERA", "MUSIC"]); assert_eq!(b.chosen(), "", "the user has not chosen another one"); b.s.wait(20_000); assert!(b.s.is_open(), "there are others");
        b.s.press(Key::End); b.s.press(Key::Return); assert_eq!(b.jobs(), (vec![], vec!["d".into()]), "discs have their own worker"); b.hear(News::Done(Part::Discs, Ok(disc()))); assert!(b.s.says("You can take the disc out now."));
    }
    #[test] fn return_ejects_only_what_the_user_has_chosen() {
        // To say "I have read it" is not to eject the next one.
        let b = Bench::new(); b.s.press(Key::Return); assert_eq!(b.jobs().0, ["a"]); b.done(Ok(four().remove(0))); assert!(b.s.says("You can unplug it now.") && !b.enabled()); for _ in 0..3 { b.s.press(Key::Return) } b.s.ui.invoke_eject(); assert_eq!((b.jobs(), b.chosen()), (none(), String::new())); assert!(b.s.says("You can unplug it now."));
        b.s.press(Key::DownArrow); assert_eq!(b.chosen(), "Backup, Archive"); b.s.press(Key::Return); assert_eq!(b.jobs().0, ["b"]); b.done(Ok(four().remove(1))); b.s.press(Key::UpArrow); assert_eq!(b.chosen(), "MUSIC", "from below");
        // Gone just before Return, chosen by the window or by the user. When it comes back, the user chooses again.
        for downs in 0..3 { let b = Bench::new(); for _ in 0..downs { b.s.press(Key::DownArrow) } let mut left = four(); left.remove(downs); b.usb(left); b.s.press(Key::Return); assert_eq!((b.jobs(), b.chosen()), (none(), String::new())); b.usb(four()); b.s.wait(500); b.s.press(Key::Return); assert_eq!(b.jobs(), none()) }
    }
    #[test] fn a_key_for_another_program_ejects_nothing() {
        let b = Bench::early(); let all = || { b.s.press(Key::Return); b.s.click(Is::Button, "Eject"); for _ in 0..2 { b.s.click(Is::ListItem, "PHOTOS") } assert_eq!(b.jobs(), none()) };
        all(); b.s.wait(300); all(); b.pc.hold(true); b.s.wait(1000); all(); b.pc.hold(false); b.s.wait(200); all(); b.s.wait(200); all(); b.s.wait(300); b.s.press(Key::Return); assert_eq!(b.jobs().0, ["a"]);
        // Eject was hit instead of the key below it, and the typing goes on. Only a pause shows that Return is meant for this window.
        let b = Bench::early(); for key in [Key::Space, Key::Backspace, Key::Return, Key::Shift, Key::Return].into_iter().cycle().take(50) { b.s.press(key); b.s.wait(200) } assert_eq!((b.jobs(), b.chosen()), (none(), "PHOTOS".into())); b.s.wait(100); b.s.press(Key::Return); assert_eq!(b.jobs().0, ["a"]);
        let b = Bench::early(); b.pc.hold(true); b.s.wait(2900); b.s.press(Key::Return); assert_eq!(b.jobs(), none()); b.s.wait(100); b.s.press(Key::Return); assert_eq!(b.jobs().0, ["a"], "a key that never comes up does not lock the window");
        // Drives that come later: "Eject" appears where "Close" was, perhaps under the finger.
        let b = Bench::sized(1.); b.usb(vec![]); b.discs(vec![]); b.s.wait(2000); b.usb(four()); b.s.click(Is::Button, "Eject"); b.s.press(Key::Return); assert_eq!(b.jobs(), none()); b.s.wait(500); b.s.click(Is::Button, "Eject"); assert_eq!(b.jobs().0, ["a"]);
        // The same when all were gone and come back: a double-click that was already on its way.
        let b = Bench::new(); b.usb(vec![]); b.discs(vec![]); b.usb(four()); let twice = || for _ in 0..2 { b.s.click(Is::ListItem, "PHOTOS") }; twice(); assert_eq!(b.jobs(), none()); b.s.wait(600); twice(); assert_eq!(b.jobs().0, ["a"]);
    }
    #[test] fn both_clicks_must_meet_the_same_drive() {
        let b = Bench::new(); for _ in 0..2 { b.s.click(Is::ListItem, "Backup, Archive") } assert_eq!(b.jobs().0, ["b"]);
        let b = Bench::new(); b.s.click(Is::ListItem, "Backup, Archive"); let mut left = four(); left.remove(1); b.usb(left); b.s.click(Is::ListItem, "CAMERA"); assert_eq!((b.jobs(), b.chosen()), (none(), "CAMERA".into()), "it has moved to the same place");
        // As many as before: then the row is still the same one for Slint, which goes on counting the clicks.
        let b = Bench::new(); b.s.click(Is::ListItem, "Backup, Archive"); let mut other = four(); other[1] = drive("n", Kind::Stick, "NEW", "I:", 8); b.usb(other); assert_eq!(b.names(), ["PHOTOS", "CAMERA", "MUSIC", "NEW"]); b.s.click(Is::ListItem, "CAMERA"); assert_eq!((b.jobs(), b.chosen()), (none(), "CAMERA".into()));
    }
    #[test] fn the_focus_does_not_vanish_with_a_button() {
        let b = Bench::sized(1.); b.s.press(Key::Tab); b.usb(four()); b.discs(vec![]); b.s.press(Key::DownArrow); assert_eq!(b.chosen(), "Backup, Archive", "Close is gone");
        let b = Bench::sized(1.); b.usb(vec![four().remove(0)]); b.discs(vec![]); b.s.wait(500); b.s.press(Key::Tab); b.s.press(Key::Return); assert_eq!(b.jobs().0, ["a"]); b.done(Ok(four().remove(0))); assert!(b.s.is_open()); b.s.press(Key::Escape); assert!(!b.s.is_open(), "Eject is gone");
        // It stays, but nothing is chosen, so it is switched off.
        let b = Bench::new(); b.s.press(Key::Tab); b.s.press(Key::Return); b.done(Ok(four().remove(0))); b.s.press(Key::DownArrow); assert_eq!(b.chosen(), "Backup, Archive"); b.s.press(Key::Return); assert_eq!(b.jobs().0, ["a", "b"]); b.s.press(Key::Escape); assert!(!b.s.is_open());
    }
    #[test] fn a_drive_that_does_not_answer() {
        let b = Bench::new(); b.s.press(Key::Return); b.jobs(); b.s.wait(29_900); assert!(b.s.says("Ejecting “PHOTOS”…")); b.s.wait(100); assert!(b.s.says("“PHOTOS” does not answer. Do not unplug it. Close programs that use it, or shut down the PC first.") && !b.s.says("Ejecting")); assert!(!b.enabled());
        // The other worker is free, and the warning stays.
        b.s.press(Key::End); assert!(b.enabled()); b.s.press(Key::Return); assert_eq!(b.jobs(), (vec![], vec!["d".into()])); assert!(b.s.says("PHOTOS” does not answer") && b.s.says("Ejecting “MUSIC”…")); b.hear(News::Done(Part::Discs, Ok(disc()))); assert!(b.s.says("take the disc out now.") && b.s.says("PHOTOS” does not answer")); assert!(b.s.ui.get_bad() && !b.s.ui.get_good());
        b.s.press(Key::DownArrow); b.s.press(Key::DownArrow); assert_eq!(b.chosen(), "Backup, Archive"); b.s.press(Key::Return); assert_eq!(b.jobs(), none(), "the same worker"); b.s.wait(600_000); assert!(b.s.is_open());
        // It answers after all. The next drive has its own time.
        b.done(Ok(four().remove(0))); assert!(b.s.says("You can unplug it now.") && !b.s.says("does not answer") && b.s.ui.get_good()); assert_eq!(b.chosen(), "Backup, Archive"); b.s.press(Key::Return); assert_eq!(b.jobs().0, ["b"]); b.s.wait(20_000); assert!(b.s.says("Ejecting “Backup, Archive”…"));
    }
    #[test] fn looking_takes_too_long() {
        let b = Bench::sized(1.); b.discs(vec![]); b.s.wait(14_900); assert!(b.s.says("Looking for drives")); b.s.wait(100); assert!(b.s.says("A drive does not answer yet.") && b.s.is_open()); b.usb(four()); assert!(!b.s.says("does not answer") && b.names().len() == 3);
        let b = Bench::sized(1.); b.usb(four()); b.s.wait(15_000); assert!(b.s.says("A drive does not answer yet."), "a disc, while the sticks are there"); b.s.press(Key::Return); assert_eq!(b.jobs().0, ["a"]); assert!(b.s.says("Ejecting “PHOTOS”…") && !b.s.says("does not answer")); b.done(Ok(four().remove(0))); b.discs(vec![]); assert!(b.s.says("You can unplug it now."));
        let b = Bench::new(); b.s.wait(600_000); assert!(!b.s.says("does not answer"));
    }
    #[test] fn a_key_held_down_ejects_nothing_more() {
        use slint::platform::WindowEvent::{KeyPressRepeated, KeyPressed}; let b = Bench::new(); let text = SharedString::from(Key::Return); let again = || for _ in 0..5 { b.s.ui.window().dispatch_event(KeyPressRepeated { text: text.clone() }); b.s.wait(30) };
        again(); assert_eq!(b.jobs(), none(), "held since before the window came"); b.s.ui.window().dispatch_event(KeyPressed { text: text.clone() }); b.done(Ok(four().remove(0))); b.jobs(); again(); assert_eq!(b.jobs(), none());
    }
    #[test] fn with_the_mouse_and_a_screen_reader() {
        let b = Bench::new(); b.s.click(Is::ListItem, "CAMERA"); b.s.click(Is::Button, "Eject"); assert_eq!(b.jobs().0, ["c"]); b.done(Err("A program still uses “CAMERA”.".into())); assert!(b.s.says("still uses")); assert!(b.enabled() && b.names().len() == 4); b.s.press(Key::DownArrow); assert!(!b.s.says("still uses"));
        let e = b.s.find(Is::ListItem, "PHOTOS").unwrap(); assert_eq!(e.accessible_description().unwrap(), "USB stick, E:, 64 GB"); e.invoke_accessible_default_action(); b.s.wait(0); assert_eq!(b.chosen(), "PHOTOS"); b.s.find(Is::Button, "Eject").unwrap().invoke_accessible_default_action(); assert_eq!(b.jobs().0, ["a"]);
        for role in [Is::Button, Is::List, Is::ListItem] { for e in b.s.all(role) { assert!(e.accessible_label().is_some_and(|l| !l.is_empty())) } }
    }
    #[test] fn escape_closes_the_window() { let b = Bench::new(); b.s.press(Key::Escape); assert!(!b.s.is_open()); assert_eq!(b.jobs(), none()) }
    #[test] fn nothing_to_eject() {
        let b = Bench::sized(1.); assert!(b.s.says("Looking for drives")); b.usb(vec![]); b.s.wait(14_000); assert!(b.s.is_open() && b.s.says("Looking for drives"), "a disc may still be starting"); assert!(!b.s.says("There is no"));
        b.discs(vec![]); assert!(b.s.says("There is no USB drive or disc to eject.")); b.s.wait(2000); b.usb(vec![]); assert!(b.s.is_open()); b.s.wait(600); assert!(!b.s.is_open(), "looking again does not start the time over");
    }
    #[test] fn a_drive_that_comes_just_in_time() {
        let b = Bench::sized(1.); b.usb(vec![]); b.discs(vec![]); b.s.wait(2000); b.usb(vec![four().remove(0)]); b.s.wait(20_000); assert!(b.s.is_open()); assert_eq!(b.chosen(), "PHOTOS");
        b.s.press(Key::Return); b.usb(vec![]); b.s.wait(20_000); assert!(b.s.is_open(), "still waiting for the answer"); b.done(Ok(four().remove(0))); assert!(b.s.says("You can unplug it now.")); b.s.wait(4000); assert!(b.s.is_open()); b.s.wait(1100); assert!(!b.s.is_open());
    }
    #[test] fn the_message_goes_when_the_drive_is_plugged_in_again() { let b = Bench::new(); b.s.press(Key::Return); b.done(Ok(four().remove(0))); b.usb(four()[1..].to_vec()); assert!(b.s.says("You can unplug it now.")); b.usb(four()); assert!(!b.s.says("You can unplug it now.")); assert_eq!(b.names().last().unwrap(), "PHOTOS", "new ones come last") }
    #[test] fn the_list_stays_calm() {
        let b = Bench::new(); b.s.press(Key::DownArrow); let mut new = four(); new.reverse(); new.insert(0, drive("n", Kind::Stick, "NEW", "I:", 8)); b.usb(new); assert_eq!(b.names(), ["PHOTOS", "Backup, Archive", "CAMERA", "MUSIC", "NEW"]); assert_eq!(b.chosen(), "Backup, Archive");
        b.usb(vec![four().remove(0)]); assert_eq!((b.names().len(), b.chosen()), (2, String::new())); b.s.press(Key::DownArrow); b.discs(vec![]); assert_eq!(b.chosen(), "PHOTOS"); b.usb((0..30).map(|n| drive(&format!("n{n}"), Kind::Stick, &format!("Stick {n}"), "", 8)).collect()); for _ in 0..25 { b.s.press(Key::DownArrow) } assert_eq!(b.chosen(), "Stick 24"); b.s.press(Key::Home); assert_eq!(b.chosen(), "Stick 0");
    }
    #[test] fn a_stick_that_also_pretends_to_be_a_disc() { let b = Bench::sized(1.); b.discs(vec![inside(disc(), "a")]); assert_eq!(b.names(), ["MUSIC"]); b.usb(four()); assert_eq!(b.names().len(), 3); b.usb(vec![]); assert_eq!(b.names().len(), 1); assert_eq!(b.view.borrow().list[0].id, "d"); b.usb(four()); b.done(Ok(four().remove(0))); assert_eq!(b.names(), ["Backup, Archive", "CAMERA"], "it went together with the stick") }
    #[test] fn windows_does_not_say() {
        let b = Bench::sized(1.); b.discs(vec![]); b.hear(News::List(Part::Usb, None)); assert!(b.s.says("Safely Remove Hardware")); b.s.wait(20_000); assert!(b.s.is_open()); b.usb(four()); assert!(!b.s.says("Safely Remove Hardware") && b.names().len() == 3);
        b.hear(News::List(Part::Usb, None)); assert!(b.names().is_empty(), "nothing is offered that is not certain");
    }

    /// Draws the window for a person to look at: `MBW_PICTURES=folder cargo test pictures -- --ignored`
    #[test] #[ignore] fn pictures_of_eject() {
        let dir = picture_folder();
        for scale in [1., 1.25, 1.5] { for (theme, scheme) in [("light", ColorScheme::Light), ("dark", ColorScheme::Dark)] {
            let b = Bench::sized(scale); b.s.ui.set_colors(scheme); let shot = |name: &str| { b.s.wait(400); b.s.picture(&dir.join(format!("ej-{name}-{theme}-{}.png", (scale * 100.) as u32))) };
            shot("looking"); b.usb(four()); b.discs(vec![disc()]); shot("list"); b.s.press(Key::Return); shot("busy"); b.s.wait(30_000); b.s.press(Key::End); b.s.press(Key::Return); b.hear(News::Done(Part::Discs, Ok(disc()))); shot("late"); b.done(Err(refused(&four()[0], &Veto::InUse))); shot("refused"); b.s.press(Key::Home); b.s.press(Key::Return); b.done(Ok(four().remove(0))); shot("done");
            b.usb((0..12).map(|n| drive(&format!("n{n}"), Kind::Stick, &format!("A drive with a name that is much too long for this window, number {n}"), "E:, F:, G:", 8)).collect()); shot("long"); b.discs(vec![]); b.usb(vec![four().remove(0)]); b.s.press(Key::Home); b.s.press(Key::Return); b.done(Ok(four().remove(0))); shot("last"); b.usb(four()); b.usb(vec![]); shot("none"); b.hear(News::List(Part::Usb, None)); shot("unknown");
        } }
    }
}
