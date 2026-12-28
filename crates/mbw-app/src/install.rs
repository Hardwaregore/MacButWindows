//! `--install` and `--uninstall`. A task with administrator rights must never point to a file that normal programs can replace,
//! so the program is copied to `Program Files` first (DESIGN 13.2).
use mbw_core::proto::{BUILD, FromEngine, Role, ToEngine};
use mbw_win::launch::{AsAdmin, DesktopUser, guard_runs, hold_own_exe, is_elevated, message, run_as_admin};
use mbw_win::pipe::Client;
use mbw_win::{log, task};
use std::fs::{self, File};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const EXE: &str = "MacButWindows.exe";
const NEW: &str = "MacButWindows.exe.new";
const STILL_RUNNING: &str = "MacButWindows is still running, so nothing was changed.\n\nRight-click its icon next to the clock, choose Quit, and try again.";

/// Both change the PC and exit with 0 on success. Without administrator rights they start themselves again with "runas" (one UAC prompt) and wait.
pub fn install() -> i32 { as_admin(AsAdmin::Install, install_here) }
pub fn uninstall() -> i32 { as_admin(AsAdmin::Uninstall, uninstall_here) }
/// From the settings window: runs `--install` of this very program. Also used to replace a running older version. False: refused or failed, nothing changed.
/// Waits for the user and the installer, so call it from a worker thread.
pub fn ask_to_install() -> bool { run_as_admin(AsAdmin::Install) == Some(0) }

fn as_admin(role: AsAdmin, work: fn() -> Result<(), &'static str>) -> i32 {
    if !is_elevated() { return run_as_admin(role).unwrap_or(1) }
    if let Some(user) = within(Duration::from_secs(5), DesktopUser::find) { log::start("install", user) }
    log::note(match role { AsAdmin::Install => "install: start", AsAdmin::Uninstall => "uninstall: start" }, BUILD as i64);
    let r = work();
    log::note("install: end, 1 is good", r.is_ok() as i64);
    log::flush();
    match r { Ok(()) => 0, Err(text) => { message(text); 1 } }
}

fn install_here() -> Result<(), &'static str> {
    const NO_DESKTOP: &str = "The Windows desktop is not ready, so nothing was changed.\n\nSign out, sign in again and try once more.";
    const NO_FOLDER: &str = "The folder MacButWindows in Program Files is not safe to use, so nothing was changed.\n\nDelete or rename that folder and try again.";
    const NOT_COPIED: &str = "MacButWindows could not be copied to Program Files, so nothing was changed.\n\nMove the program to your Downloads folder, start it from there and try again.";
    const NOT_REPLACED: &str = "The installed version could not be replaced. It was left as it is.\n\nRestart the PC and try again.";
    const NO_TASK: &str = "Windows did not accept the start at login.\n\nRestart the PC and try again. Until then, start MacButWindows by hand.";
    // The person at the desktop, even if somebody else has typed the administrator password.
    let user = DesktopUser::find().ok_or(NO_DESKTOP)?;
    let dir = task::install_folder().ok_or(NO_FOLDER)?;
    let made = fs::create_dir(&dir).is_ok();
    let undo_folder = || if made { let _ = fs::remove_dir(&dir); };
    if !task::is_safe_folder(&dir) { undo_folder(); return Err(NO_FOLDER) }
    let new = hold_own_exe().and_then(|(own, file)| copy_in(&dir, &own, file)).map_err(|e| { failed("install: copy", &e); undo_folder(); NOT_COPIED })?;
    if !stop_running() {
        if let Some(n) = new { let _ = fs::remove_file(n); }
        undo_folder();
        return Err(STILL_RUNNING);
    }
    let exe = dir.join(EXE);
    let swapped = match new.map(|n| swap(&dir, &n)).transpose() {
        Ok(s) => s,
        Err(e) => { failed("install: replace", &e); start_again(&exe); undo_folder(); return Err(NOT_REPLACED) }
    };
    if let Err(e) = task::register(&exe, &user.sid) {
        log::note("install: task", e.code().0 as i64);
        if let Some(s) = swapped { s.undo(&dir) }
        start_again(&exe); // the version from before, if its task is still there
        undo_folder();
        return Err(NO_TASK);
    }
    // From here on it is installed. What fails now is a small loss.
    if let Some(s) = swapped { s.keep(delete_later) }
    windows("install: Start menu", task::start_menu_entry().map_or(Ok(()), |link| task::add_shortcut(&link, &exe)));
    windows("install: list of apps", task::add_to_app_list(&exe));
    windows("install: start", task::run_now());
    Ok(())
}

fn uninstall_here() -> Result<(), &'static str> {
    if !stop_running() { return Err(STILL_RUNNING) }
    if let Err(e) = task::remove() {
        log::note("uninstall: task", e.code().0 as i64);
        return Err("The start at login could not be removed, so MacButWindows was left installed.\n\nRestart the PC and try again.");
    }
    if let Some(link) = task::start_menu_entry() && let Err(e) = fs::remove_file(link) && e.kind() != ErrorKind::NotFound { failed("uninstall: Start menu", &e) }
    windows("uninstall: list of apps", task::remove_from_app_list());
    // Files in a folder that is not ours alone are left alone.
    if let Some(dir) = task::install_folder().filter(|d| task::is_safe_folder(d)) { remove_files(&dir, delete_later) }
    Ok(())
}

fn failed(what: &'static str, e: &io::Error) { log::note(what, e.raw_os_error().unwrap_or(-1) as i64) }
fn windows<E: Into<io::Error>>(what: &'static str, r: Result<(), E>) { if let Err(e) = r { failed(what, &e.into()) } }
fn delete_later(p: &Path) { windows("delete at restart", task::delete_at_restart(p)) }
fn start_again(exe: &Path) { if task::state(exe) == task::TaskState::Ready { windows("install: start again", task::run_now()) } }

fn within<T>(limit: Duration, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let end = Instant::now() + limit;
    loop {
        let r = f();
        if r.is_some() || Instant::now() >= end { return r }
        std::thread::sleep(Duration::from_millis(100));
    }
}
/// Asks a running copy, of whatever version, to quit, and waits up to 5 s for its guard. False: it is still there.
fn stop_running() -> bool {
    let mut asked = None;
    within(Duration::from_secs(5), || {
        if !guard_runs() { return Some(()) }
        // The engine may be just starting, or starting again after a crash: ask until somebody listens.
        if asked.as_ref().is_none_or(|c: &Client| !c.send(&ToEngine::Quit)) {
            asked = Client::connect(|_: Option<FromEngine>| {}).ok().filter(|c| c.send(&ToEngine::Hello { build: BUILD, role: Role::Settings }) && c.send(&ToEngine::Quit));
        }
        None
    }).is_some()
}

/// Copies our program, `from`, whose path is `own`, into `dir`, under a name that nothing uses yet. None: it is the installed file itself.
fn copy_in(dir: &Path, own: &Path, mut from: File) -> io::Result<Option<PathBuf>> {
    if fs::canonicalize(dir.join(EXE)).is_ok_and(|t| fs::canonicalize(own).is_ok_and(|o| o == t)) { return Ok(None) }
    let new = dir.join(NEW);
    let r = File::create(&new).and_then(|mut to| { io::copy(&mut from, &mut to)?; to.sync_all() });
    if r.is_err() { let _ = fs::remove_file(&new); }
    r.map(|()| Some(new))
}
/// Windows keeps a list of paths to delete at the next start. A name used only once cannot hit a copy that was installed again before that.
fn aside(dir: &Path) -> PathBuf { dir.join(format!("MacButWindows.{:016x}.old", RandomState::new().build_hasher().finish())) }

fn is_aside(file: &Path) -> bool { file.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix("MacButWindows.")?.strip_suffix(".old")).is_some_and(|n| n.len() == 16 && n.bytes().all(|b| b.is_ascii_hexdigit())) }

/// A virus scanner may hold a new file for a moment, and so does the copy of us that has asked for administrator rights.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let mut last = Ok(());
    let _ = within(Duration::from_secs(2), || { last = fs::rename(from, to); (last.is_ok() || last.as_ref().is_err_and(|e| e.kind() == ErrorKind::NotFound)).then_some(()) });
    last
}

/// The new file is in place, the old one still there under another name.
struct Swapped { old: Option<PathBuf> }
/// A running program cannot be overwritten, but it can be renamed. After an error everything is as before.
fn swap(dir: &Path, new: &Path) -> io::Result<Swapped> {
    let (exe, old) = (dir.join(EXE), aside(dir));
    let old = match rename(&exe, &old) { Ok(()) => Some(old), Err(e) if e.kind() == ErrorKind::NotFound => None, Err(e) => { let _ = fs::remove_file(new); return Err(e) } };
    if let Err(e) = rename(new, &exe) {
        if let Some(old) = &old { let _ = rename(old, &exe); }
        let _ = fs::remove_file(new);
        return Err(e);
    }
    Ok(Swapped { old })
}
impl Swapped {
    fn keep(self, later: impl Fn(&Path)) { if let Some(old) = self.old { delete(&old, later) } }
    fn undo(self, dir: &Path) {
        let exe = dir.join(EXE);
        let _ = fs::remove_file(&exe);
        if let Some(old) = self.old { let _ = rename(&old, &exe); }
    }
}
/// At once if nobody is running it.
fn delete(file: &Path, later: impl Fn(&Path)) { if fs::remove_file(file).is_err_and(|e| e.kind() != ErrorKind::NotFound) { later(file) } }
/// We may be running from `dir` ourselves.
fn remove_files(dir: &Path, later: impl Fn(&Path)) {
    let old = aside(dir);
    if rename(&dir.join(EXE), &old).is_ok() { delete(&old, &later) }
    delete(&dir.join(NEW), &later);
    // An installation that was cut off may have left the version before it.
    for f in fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path()) { if is_aside(&f) && f != old { delete(&f, &later) } }
    if fs::remove_dir(dir).is_err() { later(dir) } // after its files: Windows goes through its list in order
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};

    struct Temp(PathBuf);
    impl Temp { fn new(name: &str) -> Temp { let d = std::env::temp_dir().join(format!("mbw-install-{name}-{}", std::process::id())); let _ = fs::remove_dir_all(&d); fs::create_dir_all(&d).unwrap(); Temp(fs::canonicalize(d).unwrap()) } }
    impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
    struct Running(Child);
    impl Running { fn start(exe: &Path) -> Running {
        const NO_WINDOW: u32 = 0x0800_0000;
        Running(Command::new(exe).args(["--ignored", "--exact", "install::tests::a_running_copy"]).stdout(std::process::Stdio::null()).creation_flags(NO_WINDOW).spawn().unwrap())
    } }
    impl Drop for Running { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
    #[test] #[ignore = "started by the other tests"] fn a_running_copy() { std::thread::sleep(Duration::from_secs(30)) }

    fn names(d: &Path) -> Vec<String> { let mut v: Vec<_> = fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect(); v.sort(); v }
    fn put(p: PathBuf, text: &str) -> PathBuf { fs::write(&p, text).unwrap(); p }
    fn text(p: &Path) -> String { fs::read_to_string(p).unwrap() }

    #[test] fn a_running_copy_is_replaced_twice() {
        let (t, later) = (Temp::new("twice"), RefCell::new(Vec::new()));
        fs::copy(std::env::current_exe().unwrap(), t.0.join(EXE)).unwrap();
        let mut running = Running::start(&t.0.join(EXE));
        std::thread::sleep(Duration::from_millis(300));
        assert!(fs::remove_file(t.0.join(EXE)).is_err(), "the copy must be running, or this test shows nothing");
        for version in ["two", "three"] {
            let own = put(t.0.join("download.exe"), version);
            let new = copy_in(&t.0, &own, File::open(&own).unwrap()).unwrap().unwrap();
            swap(&t.0, &new).unwrap().keep(|p| later.borrow_mut().push(p.to_owned()));
            assert_eq!(text(&t.0.join(EXE)), version);
        }
        assert!(running.0.try_wait().unwrap().is_none());
        // Only the version that is still running has to wait for the restart. The second was deleted at once.
        let later = later.into_inner();
        assert_eq!(later.len(), 1);
        assert_eq!(names(&t.0).len(), 3, "{:?}", names(&t.0));
        assert!(later[0].exists() && later[0].extension().unwrap() == "old");
    }
    #[test] fn the_installed_file_is_not_copied_onto_itself() {
        let t = Temp::new("own");
        let own = put(t.0.join(EXE), "one");
        assert_eq!(copy_in(&t.0, &own, File::open(&own).unwrap()).unwrap(), None);
        assert_eq!(copy_in(&t.0, Path::new(&own.to_str().unwrap().to_uppercase()), File::open(&own).unwrap()).unwrap(), None);
        assert_eq!(names(&t.0), [EXE]);
    }
    #[test] fn the_copy_is_complete() {
        let t = Temp::new("copy");
        let (own, file) = hold_own_exe().unwrap();
        let new = copy_in(&t.0, &own, file).unwrap().unwrap();
        assert!(fs::read(new).unwrap() == fs::read(own).unwrap());
    }
    #[test] fn a_busy_file_is_waited_for() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = Temp::new("busy"); let exe = put(t.0.join(EXE), "one"); let new = put(t.0.join(NEW), "two");
        let held = File::options().read(true).share_mode(1).open(&exe).unwrap();
        let h = std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(300)); drop(held) });
        swap(&t.0, &new).unwrap().keep(|_| {}); assert_eq!(text(&exe), "two"); h.join().unwrap();
    }
    #[test] fn a_failed_swap_and_undo_leave_the_old_version() {
        let t = Temp::new("undo");
        put(t.0.join(EXE), "one");
        assert!(swap(&t.0, &t.0.join(NEW)).is_err()); // there is no new file
        assert_eq!((names(&t.0), text(&t.0.join(EXE))), (vec![EXE.to_string()], "one".into()));
        let new = put(t.0.join(NEW), "two");
        swap(&t.0, &new).unwrap().undo(&t.0);
        assert_eq!((names(&t.0), text(&t.0.join(EXE))), (vec![EXE.to_string()], "one".into()));
    }
    #[test] fn the_first_installation_has_nothing_to_replace() {
        let t = Temp::new("first");
        let new = put(t.0.join(NEW), "one");
        swap(&t.0, &new).unwrap().keep(|_| panic!("nothing to delete"));
        assert_eq!(names(&t.0), [EXE]);
        let new = put(t.0.join(NEW), "two"); fs::remove_file(t.0.join(EXE)).unwrap();
        swap(&t.0, &new).unwrap().undo(&t.0);
        assert_eq!(names(&t.0), [""; 0]);
    }
    #[test] fn removing() {
        let (t, later) = (Temp::new("remove"), RefCell::new(Vec::new()));
        let dir = t.0.join("a"); fs::create_dir(&dir).unwrap(); put(dir.join(EXE), "x");
        remove_files(&dir, |_| panic!("nobody runs it"));
        assert!(!dir.exists());
        // The installer was ended between the two renames: no program, and the old one under its other name. A file that is not ours stays.
        fs::create_dir(&dir).unwrap(); put(aside(&dir), "old"); put(aside(&dir), "older"); put(dir.join(NEW), "new"); remove_files(&dir, |_| panic!("nobody runs it")); assert!(!dir.exists());
        fs::create_dir(&dir).unwrap(); put(aside(&dir), "old"); put(dir.join("MacButWindows.notes.old"), "the user's"); remove_files(&dir, |p| assert_eq!(p, dir)); assert_eq!(names(&dir), ["MacButWindows.notes.old"]); fs::remove_dir_all(&dir).unwrap();
        fs::create_dir(&dir).unwrap(); fs::copy(std::env::current_exe().unwrap(), dir.join(EXE)).unwrap();
        let running = Running::start(&dir.join(EXE));
        std::thread::sleep(Duration::from_millis(300));
        remove_files(&dir, |p| later.borrow_mut().push(p.to_owned()));
        let later = later.into_inner();
        assert_eq!(later.len(), 2);
        assert!(!dir.join(EXE).exists() && later[0].parent() == Some(&dir) && later[1] == dir, "{later:?}");
        drop(running);
    }
    #[test] fn waiting_has_an_end() {
        let s = Instant::now(); assert_eq!(within(Duration::from_millis(250), || None::<()>), None); assert!(s.elapsed() < Duration::from_secs(2));
        let mut n = 0; assert_eq!(within(Duration::from_secs(5), || { n += 1; (n == 3).then_some(n) }), Some(3));
    }
}
