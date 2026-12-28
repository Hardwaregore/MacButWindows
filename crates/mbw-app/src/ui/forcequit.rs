//! The Force Quit window. A worker looks at the apps every second and ends them; the window only shows and asks.
#![allow(unsafe_code)]
use super::{AppRow, ForceQuitWindow, exe_of_process, explorer, explorer_exe, is_ours, own, owner, processes, raw, same_path};
use mbw_win::apps::{self, App, AppKey};
use mbw_win::gdi::Image;
use mbw_win::{Win, launch, log, monitors};
use slint::{ComponentHandle, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::os::windows::io::OwnedHandle;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{FILETIME, WAIT_OBJECT_0};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetShellWindow, IsHungAppWindow};
use windows::core::{BOOL, w};

const TITLE: &str = "Force Quit Apps";
const SIZE: (f32, f32) = (440., 460.);
const EXPLORER: &str = "File Explorer";
/// Sizes in `forcequit.slint`: in the list, in the question.
const ICONS: (i32, i32) = (24, 48);

/// 0 when the window was closed.
pub fn run() -> i32 {
    let Some(_claim) = super::begin(w!("Local\\MacButWindows.force-quit"), TITLE) else { return 0 };
    let Ok(ui) = ForceQuitWindow::new() else { launch::message(super::NO_WINDOW); return 1 };
    let (jobs, work) = channel();
    let (tx, news) = channel();
    let _view = View::open(&ui, jobs, news);
    let weak = ui.as_weak();
    let post = move |n| tx.send(n).is_ok() && weak.upgrade_in_event_loop(|ui| ui.invoke_news()).is_ok();
    let px = |n| n * monitors::under_pointer().dpi as i32 / 96;
    let source = Source { list: apps::list, protected: apps::is_protected, icon: apps::icon, px: (px(ICONS.0), px(ICONS.1)) };
    std::thread::spawn(move || worker(source, &work, post));
    super::centre(ui.window(), SIZE);
    super::come_to_front(ui.as_weak());
    log::note("force quit: open", 0);
    ui.run().is_err() as i32
}

/// One app in the list.
#[derive(Clone)]
struct Line { app: App, /** Explorer: always there, always last, and it starts again. */ apart: bool, /** Other apps in the list that run in the same process. */ shares: Vec<String> }
enum Job { Quit(AppKey), Relaunch }
enum News { List(Vec<Line>), Icon(AppKey, Image, Image), Done(Result<(), String>) }

// ---- The worker ----

/// Where the list comes from. The tests have their own.
struct Source { list: fn() -> Vec<App>, protected: fn(&App) -> bool, icon: fn(&App, i32) -> Option<Image>, px: (i32, i32) }

fn worker(source: Source, work: &Receiver<Job>, post: impl Fn(News) -> bool) {
    let mut kept: HashMap<AppKey, Vec<Process>> = HashMap::new();
    let mut with_icon = HashSet::new();
    loop {
        let lines = lines((source.list)(), source.protected, owner);
        keep(&mut kept, &lines);
        if !post(News::List(lines.clone())) { return }
        // Drawing an icon can take a while, so the list does not wait for it.
        for l in &lines {
            if with_icon.insert(l.app.key.clone()) && let (Some(small), Some(big)) = ((source.icon)(&l.app, source.px.0), (source.icon)(&l.app, source.px.1)) && !post(News::Icon(l.app.key.clone(), small, big)) { return }
        }
        let done = match work.recv_timeout(Duration::from_secs(1)) {
            Ok(Job::Quit(key)) => quit(lines.iter().find(|l| l.app.key == key), kept.get(&key).map_or(&[], |p| &p[..])),
            Ok(Job::Relaunch) => relaunch_explorer(),
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if !post(News::Done(done)) { return }
    }
}

/// The apps the user may see here, and Explorer.
fn lines(all: Vec<App>, protected: fn(&App) -> bool, owner: fn(Win) -> u32) -> Vec<Line> {
    let shell = explorer_exe().unwrap_or_default();
    let (explorers, apps): (Vec<App>, Vec<App>) = all.into_iter().filter(|a| !is_ours(&a.exe)).partition(|a| same_path(&a.exe, &shell));
    let mut lines: Vec<Line> = apps.into_iter().filter(|a| !protected(a)).map(|app| Line { app, apart: false, shares: vec![] }).collect();
    let pids: Vec<HashSet<u32>> = lines.iter().map(|l| pids(&l.app, owner)).collect();
    for i in 0..lines.len() {
        lines[i].shares = (0..lines.len()).filter(|j| *j != i && !pids[i].is_disjoint(&pids[*j])).map(|j| lines[j].app.name.clone()).collect();
    }
    lines.push(Line { app: the_explorer(explorers.into_iter().next(), shell), apart: true, shares: vec![] });
    lines
}
/// The process that shows the desktop and the taskbar, even while no folder is open.
fn the_explorer(listed: Option<App>, exe: PathBuf) -> App {
    let shell = Win::from(unsafe { GetShellWindow() });
    let pid = owner(shell);
    let hung = listed.as_ref().is_some_and(|a| a.hung) || !shell.is_none() && unsafe { IsHungAppWindow(shell.h()) }.as_bool();
    let key = listed.as_ref().map_or_else(|| AppKey(exe.to_string_lossy().to_lowercase()), |a| a.key.clone());
    App { key, name: EXPLORER.into(), exe, pid, windows: listed.map_or(vec![], |a| a.windows), hung, higher: pid != 0 && launch::is_higher(pid) }
}
/// An app can have several processes, one for each window. The frame around a Store app belongs to Windows; `keep` leaves it out because its program is another.
fn pids(app: &App, owner: fn(Win) -> u32) -> HashSet<u32> {
    app.windows.iter().map(|w| owner(*w)).chain([app.pid]).filter(|p| *p != 0).collect()
}
/// Handles from the time of listing. While one is open, Windows gives the number of that process to no other.
fn keep(kept: &mut HashMap<AppKey, Vec<Process>>, lines: &[Line]) {
    let mut old = std::mem::take(kept);
    for l in lines.iter().filter(|l| !l.apart && !l.app.higher) {
        let mut before = old.remove(&l.app.key).unwrap_or_default();
        before.retain(Process::runs);
        let now = pids(&l.app, owner);
        before.retain(|p| now.contains(&p.pid));
        for pid in now { if !before.iter().any(|p| p.pid == pid) && let Some(p) = Process::open(pid, &l.app.exe) { before.push(p) } }
        kept.insert(l.app.key.clone(), before);
    }
}

/// Opened for ending it.
struct Process { pid: u32, exe: PathBuf, born: u64, handle: OwnedHandle }
impl Process {
    /// None if it does not run `exe`, belongs to another session, or we may not end it.
    fn open(pid: u32, exe: &Path) -> Option<Process> {
        let rights = PROCESS_TERMINATE | PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
        if pid == std::process::id() || session(pid)? != session(std::process::id())? { return None }
        let handle = own(unsafe { OpenProcess(rights, false, pid) }.ok()?);
        let mut t = [FILETIME::default(); 4];
        let [born, ended, kernel, user] = &mut t;
        unsafe { GetProcessTimes(raw(&handle), born, ended, kernel, user) }.ok()?;
        let born = u64::from(born.dwHighDateTime) << 32 | u64::from(born.dwLowDateTime);
        let p = Process { pid, exe: exe_of_process(&handle)?, born, handle };
        (same_path(&p.exe, exe) && p.runs()).then_some(p)
    }
    fn runs(&self) -> bool { !self.ends_within(Duration::ZERO) }
    fn ends_within(&self, d: Duration) -> bool { unsafe { WaitForSingleObject(raw(&self.handle), d.as_millis() as u32) == WAIT_OBJECT_0 } }
    /// Windows stops with a blue screen if such a process ends. True as well if we cannot find out.
    fn is_critical(&self) -> bool { let mut yes = BOOL(1); unsafe { IsProcessCritical(raw(&self.handle), &mut yes) }.is_err() || yes.as_bool() }
    /// The program gets no chance to save.
    fn end(&self) { let _ = unsafe { TerminateProcess(raw(&self.handle), 1) }; }
}
fn session(pid: u32) -> Option<u32> { let mut s = 0; unsafe { ProcessIdToSessionId(pid, &mut s) }.ok()?; Some(s) }

fn quit(line: Option<&Line>, processes: &[Process]) -> Result<(), String> {
    let Some(line) = line else { return Ok(()) }; // it has ended by itself in the meantime
    let name = &line.app.name;
    if line.app.higher { return Err(format!("{name} runs as administrator. Use Task Manager.")) }
    if processes.iter().any(Process::is_critical) { return Err(format!("Windows needs {name}, so it was not ended.")) }
    if !processes.is_empty() && end_all(processes) { Ok(()) } else { Err(format!("{name} could not be ended. Use Task Manager.")) }
}
/// Ends them, then what they had started from the same program. False if one of them still runs after two seconds.
fn end_all(first: &[Process]) -> bool {
    // Looked up before the end and once more after it: a program may have started another process in between.
    let mut children = children(first);
    for p in first.iter().chain(&children) { p.end() }
    let limit = Instant::now() + Duration::from_secs(2);
    let gone = |all: &[Process]| all.iter().all(|p| p.ends_within(limit.saturating_duration_since(Instant::now())));
    let ended = gone(first);
    let late: Vec<Process> = self::children(first).into_iter().chain(self::children(&children)).collect();
    for p in &late { p.end() }
    children.extend(late);
    let all = ended && gone(&children);
    log::note("force quit: processes ended", (first.len() + children.len()) as i64);
    all
}
/// Children and their children, as long as they run the same program and are younger than the process that is said to have started them.
fn children(of: &[Process]) -> Vec<Process> {
    let all = processes();
    let mut found: Vec<Process> = vec![];
    let mut at = 0;
    while let Some((pid, exe, born)) = of.iter().chain(&found).nth(at).map(|p| (p.pid, p.exe.clone(), p.born)) {
        let new: Vec<Process> = all.iter().filter(|(child, parent)| *parent == pid && !of.iter().chain(&found).any(|p| p.pid == *child))
            .filter_map(|(child, _)| Process::open(*child, &exe)).filter(|c| c.born >= born && !c.is_critical()).collect();
        found.extend(new);
        at += 1;
    }
    found
}

fn relaunch_explorer() -> Result<(), String> {
    let exe = explorer_exe().unwrap_or_default();
    let pid = owner(Win::from(unsafe { GetShellWindow() })); // 0: no Explorer runs, so there is only something to start
    let shell = Process::open(pid, &exe);
    let old = shell.as_ref().map(|p| p.pid);
    let there = || unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.is_ok_and(|w| Some(owner(w.into())) != old);
    let end = || shell.as_ref().map_or(pid == 0, |p| { p.end(); p.ends_within(Duration::from_secs(2)) });
    relaunch(end, there, || explorer().is_some_and(|mut e| e.spawn().is_ok()), Duration::from_secs(3))
}
/// Windows usually starts Explorer again by itself. If it does not, we do.
fn relaunch(end: impl FnOnce() -> bool, there: impl Fn() -> bool, start: impl FnOnce() -> bool, wait: Duration) -> Result<(), String> {
    if !end() { return Err("File Explorer could not be ended. Use Task Manager.".into()) }
    let comes = || {
        let limit = Instant::now() + wait;
        while !there() { if Instant::now() >= limit { return false } std::thread::sleep(Duration::from_millis(50)) }
        true
    };
    if comes() || start() && comes() { return Ok(()) }
    Err("File Explorer did not start again. Press ctrl+shift+Esc, choose \"Run new task\" and type: explorer".into())
}

// ---- The window ----

struct View {
    ui: slint::Weak<ForceQuitWindow>, jobs: Sender<Job>, news: Receiver<News>,
    lines: Vec<Line>, rows: Rc<VecModel<AppRow>>, icons: HashMap<AppKey, (slint::Image, slint::Image)>,
    chosen: usize, /** The question is about this app. */ asked: Option<AppKey>, busy: bool, trouble: String,
}
impl View {
    fn open(ui: &ForceQuitWindow, jobs: Sender<Job>, news: Receiver<News>) -> Rc<RefCell<View>> {
        let rows = Rc::new(VecModel::default());
        ui.set_apps(ModelRc::from(rows.clone()));
        let view = Rc::new(RefCell::new(View { ui: ui.as_weak(), jobs, news, lines: vec![], rows, icons: HashMap::new(), chosen: 0, asked: None, busy: false, trouble: String::new() }));
        let on = |f: fn(&mut View)| { let me = Rc::downgrade(&view); move || act(&me, f) };
        ui.on_news(on(|v| while let Ok(n) = v.news.try_recv() { v.hear(n) }));
        ui.on_ask(on(|v| if v.can() { v.trouble.clear(); v.asked = v.lines.get(v.chosen).map(|l| l.app.key.clone()) }));
        ui.on_confirm(on(View::confirm));
        ui.on_cancel(on(|v| v.asked = None));
        let me = Rc::downgrade(&view); ui.on_choose(move |i| act(&me, |v| { v.chosen = i.max(0) as usize; v.trouble.clear() }));
        let w = ui.as_weak(); ui.on_leave(move || if let Some(ui) = w.upgrade() { let _ = ui.hide(); });
        let w = ui.as_weak(); ui.on_title_color_changed(move || if let Some(ui) = w.upgrade() { super::color_title(ui.window(), ui.get_title_color()) });
        view
    }
    fn can(&self) -> bool { !self.busy && self.lines.get(self.chosen).is_some_and(|l| !l.app.higher) }
    fn hear(&mut self, n: News) {
        match n {
            News::List(new) => {
                let chosen = self.lines.get(self.chosen).map(|l| l.app.key.clone());
                self.lines = settle(&self.lines, new);
                // If the chosen app is gone, the choice stays in its place.
                self.chosen = self.lines.iter().position(|l| Some(&l.app.key) == chosen.as_ref()).unwrap_or(self.chosen).min(self.lines.len().saturating_sub(1));
                if !self.lines.iter().any(|l| Some(&l.app.key) == self.asked.as_ref()) { self.asked = None }
            }
            News::Icon(key, small, big) => { self.icons.insert(key, (picture(&small), picture(&big))); }
            News::Done(r) => { self.busy = false; self.trouble = r.err().unwrap_or_default() }
        }
    }
    fn confirm(&mut self) {
        let Some(key) = self.asked.take() else { return };
        let Some(line) = self.lines.iter().find(|l| l.app.key == key) else { return };
        self.busy = self.jobs.send(if line.apart { Job::Relaunch } else { Job::Quit(key) }).is_ok();
    }
    fn show(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let icon = |l: &Line| self.icons.get(&l.app.key).cloned().unwrap_or_default();
        let rows: Vec<AppRow> = self.lines.iter().map(|l| AppRow { name: l.app.name.as_str().into(), icon: icon(l).0, hung: l.app.hung, admin: l.app.higher, apart: l.apart }).collect();
        if rows.len() == self.rows.row_count() {
            for (i, r) in rows.into_iter().enumerate() { if self.rows.row_data(i).as_ref() != Some(&r) { self.rows.set_row_data(i, r) } }
        } else { self.rows.set_vec(rows) }
        ui.set_chosen(if self.lines.is_empty() { -1 } else { self.chosen as i32 });
        ui.set_busy(self.busy);
        ui.set_trouble(self.trouble.as_str().into());
        if let Some(l) = self.lines.iter().find(|l| Some(&l.app.key) == self.asked.as_ref()) {
            let (question, warning, yes) = words(l);
            ui.set_question_icon(icon(l).1);
            ui.set_question(question.into());
            ui.set_warning(warning.into());
            ui.set_yes(yes.into());
        } else { ui.set_question("".into()) }
    }
}
fn act(me: &Weak<RefCell<View>>, f: impl FnOnce(&mut View)) {
    let Some(view) = me.upgrade() else { return };
    f(&mut view.borrow_mut());
    view.borrow().show();
}
/// The list must not jump under the pointer: known apps keep their place, new ones come before Explorer.
fn settle(old: &[Line], mut new: Vec<Line>) -> Vec<Line> {
    new.sort_by_key(|n| if n.apart { usize::MAX } else { old.iter().position(|o| o.app.key == n.app.key).unwrap_or(usize::MAX - 1) });
    new
}
/// The question, what it means, and the button.
fn words(l: &Line) -> (String, String, &'static str) {
    if l.apart { return ("Relaunch File Explorer?".into(), "The desktop and the taskbar disappear for a moment, and open folders close.".into(), "Relaunch") }
    let also = match &l.shares[..] {
        [] => String::new(),
        [one] => format!(" {one} runs in the same process and ends too."),
        [most @ .., last] => format!(" {} and {last} run in the same process and end too.", most.join(", ")),
    };
    (format!("Force Quit {}?", l.app.name), format!("Unsaved changes will be lost.{also}"), "Force Quit")
}
fn picture(i: &Image) -> slint::Image {
    let mut b = SharedPixelBuffer::<Rgba8Pixel>::new(i.w, i.h);
    for (to, from) in b.make_mut_slice().iter_mut().zip(i.bgra.as_chunks::<4>().0) { *to = Rgba8Pixel { r: from[2], g: from[1], b: from[0], a: from[3] } }
    slint::Image::from_rgba8_premultiplied(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command, Stdio};

    pub fn app(name: &str, pid: u32) -> App { App { key: AppKey(name.to_lowercase()), name: name.into(), exe: format!(r"C:\Apps\{name}.exe").into(), pid, windows: vec![], hung: false, higher: false } }
    pub fn line(a: App) -> Line { Line { app: a, apart: false, shares: vec![] } }
    pub fn finder() -> Line { Line { apart: true, ..line(app(EXPLORER, 9)) } }
    pub fn four() -> Vec<Line> { vec![line(app("Mail", 1)), Line { shares: vec!["Chat".into()], ..line(app("Browser", 2)) }, line(App { higher: true, ..app("Backup", 3) }), line(App { hung: true, ..app("Paint", 4) }), finder()] }

    #[test] fn what_the_question_says() {
        let with = |n: &[&str]| words(&Line { shares: n.iter().map(|s| s.to_string()).collect(), ..line(app("Browser", 2)) }).1;
        assert_eq!(with(&[]), "Unsaved changes will be lost."); assert_eq!(with(&["Mail", "Chat", "Music"]), "Unsaved changes will be lost. Mail, Chat and Music run in the same process and end too."); assert_eq!(words(&finder()).2, "Relaunch");
    }
    #[test] fn which_apps_are_listed() {
        let with = |a: App, w: &[isize]| App { windows: w.iter().map(|w| Win(*w)).collect(), ..a };
        let shell = App { exe: explorer_exe().unwrap(), ..app("Windows Explorer", 77) };
        let ours = App { exe: r"C:\Program Files\MacButWindows\MacButWindows.exe".into(), ..app("MacButWindows", 8) };
        let all = vec![shell, app("Search", 5), with(app("Browser", 2), &[20, 21]), ours, with(app("Mail", 3), &[20]), app("Paint", 4)];
        let l = lines(all, |a| a.name == "Search", |w| if w.0 == 20 { 2 } else { 6 });
        assert_eq!(l.iter().map(|l| &l.app.name[..]).collect::<Vec<_>>(), ["Browser", "Mail", "Paint", EXPLORER]); assert_eq!(l.iter().map(|l| l.shares.join(",")).collect::<Vec<_>>(), ["Mail", "Browser", "", ""]);
        assert!(l[3].apart && !l[2].apart); assert_eq!(l[3].app.key.0, "windows explorer", "the key it is listed with, so that its icon is found"); assert_eq!(lines(vec![], |_| false, |_| 0).len(), 1, "Explorer is there without a window");
        assert_eq!(pids(&with(app("Store app", 0), &[20]), |_| 6), HashSet::from([6]));
    }
    #[test] fn relaunching_in_the_right_order() {
        let ms = Duration::from_millis; let told = RefCell::new(vec![]); let say = |s: &'static str, r: bool| { told.borrow_mut().push(s); r }; let now = Instant::now();
        assert!(relaunch(|| say("end", true), || now.elapsed() > ms(100), || say("start", true), ms(5000)).is_ok()); assert_eq!(told.take(), ["end"], "Windows did it");
        let started = std::cell::Cell::new(false); assert!(relaunch(|| say("end", true), || started.get(), || { started.set(true); say("start", true) }, ms(60)).is_ok()); assert_eq!(told.take(), ["end", "start"]);
        assert!(relaunch(|| say("end", false), || true, || say("start", true), ms(60)).is_err()); assert_eq!(told.take(), ["end"], "still there, so nothing is started");
        assert!(relaunch(|| true, || false, || true, ms(60)).unwrap_err().contains("ctrl+shift+Esc")); assert!(relaunch(|| true, || false, || false, ms(60)).is_err());
    }

    // ---- Real processes, all started here: this test program again ----

    const PART: &str = "MBW_FORCE_QUIT_TEST";
    /// Does nothing in a normal test run. "2" starts another one with "1", and so on; then it waits to be ended.
    #[test] fn a_program_to_be_ended() {
        let Some(n) = std::env::var(PART).ok().and_then(|n| n.parse::<u32>().ok()) else { return };
        if n > 1 { drop(start(n - 1)) }
        std::thread::sleep(Duration::from_secs(60));
    }
    fn start(n: u32) -> Child {
        Command::new(std::env::current_exe().unwrap()).args(["--exact", "ui::forcequit::tests::a_program_to_be_ended"]).env(PART, n.to_string()).creation_flags(CREATE_NO_WINDOW.0).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()
    }
    /// For a process we have started, and for those it has started. Ends all of them, also if the test fails.
    struct Family(Child, Vec<Process>);
    impl Family {
        fn new(n: u32) -> Family {
            let mut f = Family(start(n), vec![]); let limit = Instant::now() + Duration::from_secs(20);
            while f.1.len() as u32 != n - 1 { assert!(Instant::now() < limit); std::thread::sleep(Duration::from_millis(20)); f.1 = children(&[f.first()]) }
            f
        }
        fn first(&self) -> Process { Process::open(self.0.id(), &std::env::current_exe().unwrap()).unwrap() }
    }
    impl Drop for Family { fn drop(&mut self) { let _ = self.0.kill(); for p in &self.1 { p.end() } } }

    #[test] fn a_program_ends_with_everything_it_started() {
        let mut f = Family::new(3); let other = Family::new(1); let mine = f.first(); assert!(mine.runs() && f.1.iter().all(Process::runs) && !mine.is_critical());
        let now = Instant::now(); assert_eq!(quit(Some(&line(app("Test", mine.pid))), &[mine]), Ok(())); assert!(now.elapsed() < Duration::from_secs(3));
        assert_eq!(f.0.wait().unwrap().code(), Some(1)); assert!(f.1.iter().all(|p| !p.runs())); assert!(other.first().runs(), "the same program, started by somebody else");
    }
    #[test] fn only_the_right_process_is_opened() {
        let f = Family::new(1); let me = std::env::current_exe().unwrap();
        assert!(Process::open(f.0.id(), &explorer_exe().unwrap()).is_none(), "the number belongs to another program"); assert!(Process::open(std::process::id(), &me).is_none(), "ourselves"); assert!(Process::open(0, &me).is_none() && Process::open(4, &me).is_none());
        assert!(children(&[Process { born: u64::MAX, ..f.first() }]).is_empty()); assert!(quit(Some(&line(app("Test", 1))), &[]).is_err()); assert!(quit(Some(&four()[2]), &[]).unwrap_err().contains("runs as administrator")); assert_eq!(quit(None, &[]), Ok(()));
    }
    #[test] fn handles_are_kept_from_the_time_of_listing() {
        let mut f = Family::new(1); let me = std::env::current_exe().unwrap(); let a = line(App { exe: me, ..app("Test", f.0.id()) }); let mut kept = HashMap::new(); let handle = |k: &HashMap<AppKey, Vec<Process>>| k[&a.app.key].first().map(|p| raw(&p.handle).0 as isize);
        keep(&mut kept, std::slice::from_ref(&a)); let first = handle(&kept); assert!(first.is_some()); keep(&mut kept, std::slice::from_ref(&a)); assert_eq!(handle(&kept), first);
        f.0.kill().unwrap(); f.0.wait().unwrap(); keep(&mut kept, std::slice::from_ref(&a)); assert_eq!(handle(&kept), None); keep(&mut kept, &[]); assert!(kept.is_empty());
        keep(&mut kept, &[Line { apart: true, ..a.clone() }, line(App { higher: true, ..a.app.clone() })]); assert!(kept.is_empty(), "never Explorer, never as administrator");
    }
    #[test] fn the_worker_lists_and_ends() {
        static PID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0); use std::sync::atomic::Ordering::Relaxed;
        fn ping() -> PathBuf { launch::known_folder(&windows::Win32::UI::Shell::FOLDERID_System).unwrap().join("ping.exe") } // our own program would not be listed
        let child = Command::new(ping()).args(["-n", "60", "127.0.0.1"]).creation_flags(CREATE_NO_WINDOW.0).stdout(Stdio::null()).spawn().unwrap();
        let mut f = Family(child, vec![]); PID.store(f.0.id(), Relaxed);
        let list = || Process::open(PID.load(Relaxed), &ping()).map(|p| App { exe: p.exe, ..app("Test", p.pid) }).into_iter().collect();
        let source = Source { list, protected: |_| false, icon: |a, px| (a.name == "Test").then(|| Image { w: px as u32, h: px as u32, bgra: vec![1; (px * px * 4) as usize] }), px: (24, 48) };
        let ((jobs, work), (tx, news)) = (channel(), channel()); let t = std::thread::spawn(move || worker(source, &work, |n| tx.send(n).is_ok())); let next = || news.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(matches!(next(), News::List(l) if l.len() == 2)); assert!(matches!(next(), News::Icon(k, small, big) if k.0 == "test" && (small.w, big.w) == (24, 48))); assert!(matches!(next(), News::List(_)), "every second");
        jobs.send(Job::Quit(AppKey("test".into()))).unwrap(); loop { match next() { News::Done(r) => { assert_eq!(r, Ok(())); break } News::List(l) => assert_eq!(l.len(), 2), _ => panic!("the icon is sent once") } }
        assert!(matches!(next(), News::List(l) if l.len() == 1)); assert_eq!(f.0.wait().unwrap().code(), Some(1)); drop(jobs); t.join().unwrap();
    }
    #[test] fn colours_of_an_icon() { let p = picture(&Image { w: 1, h: 1, bgra: vec![10, 20, 30, 40] }).to_rgba8_premultiplied().unwrap(); assert_eq!(p.as_slice()[0], Rgba8Pixel { r: 30, g: 20, b: 10, a: 40 }) }
}

#[cfg(all(test, debug_assertions))] // see `screen`
mod window_tests {
    use super::super::screen::{Screen, picture_folder};
    use super::tests::{app, finder, four, line};
    use super::*;
    use i_slint_backend_testing::AccessibleRole as Is;
    use slint::language::ColorScheme;
    use slint::platform::Key;
    use std::sync::mpsc::TryRecvError;

    struct Bench { s: Screen<ForceQuitWindow>, view: Rc<RefCell<View>>, tx: Sender<News>, jobs: Receiver<Job> }
    impl Bench {
        fn new() -> Bench { let b = Bench::sized(1.); b.hear(News::List(four())); b }
        fn sized(scale: f32) -> Bench {
            let s = Screen::new(ForceQuitWindow::new, SIZE, scale);
            let ((jobs, work), (tx, news)) = (channel(), channel());
            let view = View::open(&s.ui, jobs, news);
            Bench { s, view, tx, jobs: work }
        }
        fn hear(&self, n: News) { assert!(self.tx.send(n).is_ok()); self.s.ui.invoke_news(); self.s.wait(0) }
        fn job(&self) -> Option<String> { match self.jobs.try_recv() { Ok(Job::Quit(k)) => Some(k.0), Ok(Job::Relaunch) => Some("relaunch".into()), Err(e) => { assert_eq!(e, TryRecvError::Empty); None } } }
        fn chosen(&self) -> String { self.s.all(Is::ListItem).iter().find(|e| e.accessible_item_selected() == Some(true)).unwrap().accessible_label().unwrap().into() }
        fn asks(&self) -> Option<String> { self.view.borrow().asked.as_ref()?; Some(self.s.ui.get_question().into()) }
        fn enabled(&self, button: &str) -> bool { self.s.find(Is::Button, button).unwrap().accessible_enabled().unwrap() }
    }

    #[test] fn return_asks_once_and_then_ends_the_app() {
        let b = Bench::new(); assert_eq!(b.chosen(), "Mail"); b.s.press(Key::Return); assert_eq!(b.asks().unwrap(), "Force Quit Mail?"); assert!(b.s.says("Unsaved changes will be lost.")); assert_eq!(b.job(), None);
        b.s.press(Key::Return); assert_eq!(b.job().unwrap(), "mail"); assert_eq!(b.asks(), None); assert!(!b.enabled("Force Quit"), "one after the other"); b.s.press(Key::Return); assert_eq!(b.asks(), None);
        b.hear(News::Done(Ok(()))); assert!(b.enabled("Force Quit")); assert_eq!(b.job(), None);
    }
    #[test] fn a_key_held_down_does_not_answer_the_question() {
        use slint::platform::WindowEvent::{KeyPressRepeated, KeyPressed}; let b = Bench::new(); let text = slint::SharedString::from(Key::Return);
        b.s.ui.window().dispatch_event(KeyPressed { text: text.clone() }); for _ in 0..5 { b.s.ui.window().dispatch_event(KeyPressRepeated { text: text.clone() }); b.s.wait(30) } assert!(b.asks().is_some()); assert_eq!(b.job(), None);
    }
    #[test] fn escape_closes_the_question_and_then_the_window() { let b = Bench::new(); b.s.press(Key::Return); b.s.press(Key::Escape); assert_eq!((b.asks(), b.job()), (None, None)); assert!(b.s.is_open()); b.s.press(Key::Escape); assert!(!b.s.is_open()) }
    #[test] fn with_the_mouse() {
        let b = Bench::new(); b.s.click(Is::ListItem, "Browser"); b.s.click(Is::Button, "Force Quit"); assert!(b.s.says("Unsaved changes will be lost. Chat runs in the same process and ends too."));
        b.s.click(Is::ListItem, "Paint"); assert_eq!(b.asks().unwrap(), "Force Quit Browser?", "the list is locked"); b.s.click(Is::Button, "Cancel"); assert_eq!((b.asks(), b.job()), (None, None));
        b.s.click(Is::Button, "Force Quit"); b.s.all(Is::Button).iter().rfind(|e| e.accessible_label().as_deref() == Some("Force Quit")).unwrap().invoke_accessible_default_action(); b.s.wait(0); assert_eq!(b.job().unwrap(), "browser");
    }
    #[test] fn administrator_apps_cannot_be_chosen_for_ending() {
        let b = Bench::new(); b.s.press(Key::DownArrow); b.s.press(Key::DownArrow); assert_eq!(b.chosen(), "Backup"); assert_eq!(b.s.find(Is::ListItem, "Backup").unwrap().accessible_description().unwrap(), "Runs as administrator. Use Task Manager.");
        b.s.press(Key::Return); assert_eq!(b.asks(), None); assert!(!b.enabled("Force Quit")); b.s.ui.invoke_ask(); assert_eq!(b.asks(), None);
    }
    #[test] fn explorer_is_last_and_starts_again() {
        let b = Bench::new(); b.s.press(Key::End); assert_eq!(b.chosen(), EXPLORER); b.s.press(Key::DownArrow); assert_eq!(b.chosen(), EXPLORER); b.s.click(Is::Button, "Relaunch"); assert_eq!(b.asks().unwrap(), "Relaunch File Explorer?"); b.s.press(Key::Return); assert_eq!(b.job().unwrap(), "relaunch");
    }
    #[test] fn the_list_stays_calm_when_it_is_refreshed() {
        let b = Bench::new(); b.s.click(Is::ListItem, "Paint"); let names = || b.s.all(Is::ListItem).iter().map(|e| e.accessible_label().unwrap().to_string()).collect::<Vec<_>>();
        let mut new = four(); new.swap(0, 3); new.insert(0, line(app("New", 5))); b.hear(News::List(new)); assert_eq!(names(), ["Mail", "Browser", "Backup", "Paint", "New", EXPLORER]); assert_eq!(b.chosen(), "Paint");
        let mut less = four(); less.remove(3); b.hear(News::List(less)); assert_eq!(b.chosen(), EXPLORER); assert_eq!(names().len(), 4);
        b.hear(News::List(vec![finder()])); assert_eq!(b.chosen(), EXPLORER);
    }
    #[test] fn an_app_that_ends_by_itself_takes_its_question_along() { let b = Bench::new(); b.s.press(Key::Return); b.hear(News::List(four())); assert!(b.asks().is_some()); b.hear(News::List(four()[1..].to_vec())); assert_eq!(b.asks(), None); b.s.ui.invoke_confirm(); assert_eq!(b.job(), None) }
    #[test] fn failures_are_told() { let b = Bench::new(); b.hear(News::Done(Err("Mail could not be ended. Use Task Manager.".into()))); assert!(b.s.says("could not be ended")); b.s.press(Key::DownArrow); assert!(!b.s.says("could not be ended")) }
    #[test] fn not_responding() { let b = Bench::new(); assert_eq!(b.s.find(Is::ListItem, "Paint").unwrap().accessible_description().unwrap(), "Not responding"); assert_eq!(b.s.find(Is::ListItem, "Mail").unwrap().accessible_description().unwrap(), "") }
    #[test] fn a_long_list_follows_the_choice() { let b = Bench::new(); b.hear(News::List((1..=30).map(|n| line(app(&format!("App {n}"), n))).chain([finder()]).collect())); for _ in 0..25 { b.s.press(Key::DownArrow) } assert_eq!(b.chosen(), "App 26"); b.s.press(Key::Home); assert_eq!(b.chosen(), "App 1") }

    /// Draws the window for a person to look at: `MBW_PICTURES=folder cargo test pictures -- --ignored`
    #[test] #[ignore] fn pictures_of_force_quit() {
        let dir = picture_folder();
        let icon = |px: u32, c: [u8; 3]| Image { w: px, h: px, bgra: (0..px * px).flat_map(|i| { let e = |v: u32| v.min(px - 1 - v); let (x, y) = (e(i % px), e(i / px)); if x + y < px / 6 { [0; 4] } else { [c[0], c[1], c[2], 255] } }).collect() };
        for scale in [1., 1.25, 1.5] { for (theme, scheme) in [("light", ColorScheme::Light), ("dark", ColorScheme::Dark)] {
            let b = Bench::sized(scale); b.s.ui.set_colors(scheme); b.hear(News::List(four()));
            for (l, c) in four().iter().zip([[240, 140, 30], [60, 60, 230], [120, 120, 120], [80, 180, 60], [60, 200, 250]]) { b.hear(News::Icon(l.app.key.clone(), icon((24. * scale) as u32, c), icon((48. * scale) as u32, c))) }
            let shot = |name: &str| { b.s.wait(400); b.s.picture(&dir.join(format!("fq-{name}-{theme}-{}.png", (scale * 100.) as u32))) };
            shot("list"); b.s.press(Key::DownArrow); b.s.press(Key::Return); shot("question"); b.s.press(Key::Escape); b.hear(News::Done(Err("Mail could not be ended. Use Task Manager.".into()))); shot("trouble");
        } }
    }
}
