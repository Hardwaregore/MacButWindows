//! Starts the engine, restarts it after a crash or a hang, and leaves a plain Windows keyboard when that does not help.
#![allow(unsafe_code)]
use mbw_win::launch::{self, Claim, DesktopUser, Helper};
use mbw_win::shared::{self, Shared, exit, now_ms};
use mbw_win::{inject, log, task};
use std::fs::File;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SHUTTINGDOWN};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Start { ByUser, AtLogin }

pub fn run(how: Start) -> i32 {
    let Some(mut claim) = Claim::take(launch::GUARD_MUTEX) else { return if how == Start::ByUser { open_settings() } else { exit::QUIT } };
    let own = launch::own_exe();
    if how == Start::ByUser && !launch::is_elevated() && let Some(exe) = installed(&own, task::install_folder(), |e| task::state(e) == task::TaskState::Ready) {
        // The task starts it with administrator rights and without a prompt. Its guard needs the claim.
        drop(claim);
        if task::run_now().is_ok() && comes_true(Duration::from_secs(10), launch::guard_runs) { return if exe == own { exit::QUIT } else { open_settings() } }
        let Some(again) = Claim::take(launch::GUARD_MUTEX) else { return exit::QUIT };
        claim = again; // the task did not work: go on with normal rights
    }
    let (handle, shared) = match shared::create() {
        Ok(s) => s,
        Err(_) => { launch::message("MacButWindows could not start. Your keyboard works normally. Restart the PC and try again."); return 1 }
    };
    shared.guard_pid.store(std::process::id(), Relaxed);
    log::note("guard started, administrator rights", launch::is_elevated() as i64);
    let end = watch(shared, &LIMITS, &mut Real { handle, logging: false });
    if end == Next::Exit { return exit::QUIT }
    // The box may stay open for hours. The log must be complete by then, and starting the app again must work.
    log::flush();
    drop(claim);
    launch::message("MacButWindows stopped after repeated errors. Your keyboard works normally.");
    1
}

/// The program that the task starts at login. If that is another copy than ours, usually an older version, it is the one to run: our settings window then asks whether to
/// replace it. Without this the new version ran beside the installed one, without administrator rights and until the next login only.
fn installed(own: &Path, folder: Option<PathBuf>, starts_at_login: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    [Some(own.to_owned()), folder.map(|f| f.join("MacButWindows.exe"))].into_iter().flatten().find(|e| starts_at_login(e))
}

/// Pure restart policy. `crashes` holds the times (ms) of earlier abnormal exits, oldest first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Next { Exit, Restart, GiveUp }
pub fn next(exit_code: i32, crashes: &[u64], now_ms: u64) -> Next {
    match exit_code {
        exit::QUIT => Next::Exit,
        exit::RESTART => Next::Restart,
        _ if crashes.iter().filter(|t| now_ms.saturating_sub(**t) < 60_000).count() >= 2 => Next::GiveUp, // this is the third
        _ => Next::Restart,
    }
}

/// How long the engine's threads may be silent, in ms.
struct Limits { check: u32, hook: u64, main: u64, /** A new program's first start can take more than 5 s. */ first: u64 }
const LIMITS: Limits = Limits { check: 500, hook: 1500, main: 10_000, first: 15_000 };

/// What `watch` does to the world outside. The tests start a program of their own and send no keys.
trait World {
    fn start(&mut self) -> std::io::Result<Child>;
    /// After every end that was not a clean one.
    fn clean_up(&mut self);
    fn note(&mut self, text: &'static str, n: i64);
    /// Now and then while the engine runs.
    fn idle(&mut self) {}
    /// Windows is ending the session, so nothing should be started or shown any more.
    fn signing_out(&self) -> bool { false }
}
struct Real { handle: isize, logging: bool }
impl World for Real {
    fn start(&mut self) -> std::io::Result<Child> {
        let (exe, _held) = program(launch::is_elevated())?;
        // The child gets the shared memory by inheriting its handle.
        Command::new(exe).args(["--engine", &self.handle.to_string()]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
    }
    fn clean_up(&mut self) { inject::release_modifiers() }
    fn note(&mut self, text: &'static str, n: i64) { log::note(text, n) }
    fn idle(&mut self) {
        // At sign-in Explorer, and with it the user's folder, may not be there yet. Earlier lines are kept.
        if !self.logging && let Some(user) = DesktopUser::find() { log::start("guard", user); self.logging = true }
    }
    fn signing_out(&self) -> bool { unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 } }
}

/// What the engine is started from. Asked each time: an update renames the running file.
/// With administrator rights it must be the very program that runs now. In a folder where normal programs can write, another file may stand under our name
/// after a while. While the file is held nobody can exchange it.
fn program(elevated: bool) -> std::io::Result<(PathBuf, Option<File>)> {
    if !elevated { return Ok((launch::own_exe(), None)) }
    let mut last = launch::hold_own_exe();
    for _ in 0..10 { if last.is_ok() { break } std::thread::sleep(Duration::from_millis(100)); last = launch::hold_own_exe() } // a virus scanner or the installer may have it for a moment
    last.map(|(exe, file)| (exe, Some(file)))
}

/// Runs engines until one ends for good (`Exit`) or three have failed within a minute (`GiveUp`).
fn watch(shared: &Shared, limits: &Limits, world: &mut impl World) -> Next {
    let mut crashes = vec![];
    loop {
        // `enabled` stays: a new engine goes on in the state of the old one.
        for a in [&shared.beat_ms, &shared.main_beat_ms] { a.store(0, Relaxed) }
        shared.leaving.store(0, Relaxed);
        shared.panic_line.store(0, Relaxed);
        for b in &shared.panic_file { b.store(0, Relaxed) }
        let code = match world.start() {
            Ok(mut child) => attend(&mut child, shared, limits, world),
            Err(e) => { world.note("engine could not be started, Windows' code", e.raw_os_error().unwrap_or(0) as i64); -1 }
        };
        world.note("engine ended with code", code as i64);
        let line = shared.panic_line.load(Relaxed);
        if line != 0 { world.note("engine panicked, the next line has the file and line", 0); world.note(source(&std::array::from_fn(|i| shared.panic_file[i].load(Relaxed))), line as i64) }
        let now = now_ms();
        let leaving = shared.leaving.load(Relaxed) != 0;
        if leaving && code != exit::QUIT { world.clean_up() } // it hung or crashed on its way out. The user wants it gone all the same
        let next = if leaving { Next::Exit } else { next(code, &crashes, now) };
        if next == Next::Exit || world.signing_out() { return Next::Exit }
        world.clean_up();
        if next == Next::GiveUp { world.note("gave up", crashes.len() as i64 + 1); return next }
        if code != exit::RESTART { crashes.push(now) }
    }
}
/// Until the engine ends, or hangs and is ended. Gives its exit code.
fn attend(child: &mut Child, shared: &Shared, limits: &Limits, world: &mut impl World) -> i32 {
    let mut pulse = Pulse { since: now_ms(), late: None };
    loop {
        world.idle();
        if let Some(code) = wait(child, limits.check) { return code }
        if let Some(why) = pulse.check(shared, now_ms(), limits) {
            world.note(why, 0);
            let _ = child.kill(); // fails if it has just ended by itself, and then its own code counts
            return wait(child, 5000).unwrap_or(-1);
        }
    }
}
fn wait(child: &mut Child, ms: u32) -> Option<i32> {
    match unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), ms) } {
        WAIT_OBJECT_0 => Some(child.try_wait().ok().flatten().and_then(|s| s.code()).unwrap_or(-1)),
        WAIT_TIMEOUT => None,
        _ => { std::thread::sleep(Duration::from_millis(ms as u64)); None }
    }
}

/// Looks for a thread that has stopped. It must be late twice in a row, because once may only mean that the PC was busy.
struct Pulse { since: u64, late: Option<&'static str> }
impl Pulse {
    fn check(&mut self, s: &Shared, now: u64, l: &Limits) -> Option<&'static str> {
        let (hook, main) = (s.beat_ms.load(Relaxed), s.main_beat_ms.load(Relaxed));
        let late = if main == 0 { (now.saturating_sub(self.since) > l.first).then_some("engine did not come up, ending it") }
            else if hook != 0 && s.leaving.load(Relaxed) == 0 && now.saturating_sub(hook) > l.hook { Some("keyboard thread hangs, ending the engine") } // 0: no hook yet, it waits for Explorer
            else if now.saturating_sub(main) > l.main { Some("main thread hangs, ending the engine") }
            else { None };
        let before = std::mem::replace(&mut self.late, late);
        late.filter(|_| late == before)
    }
}

/// Log lines are fixed texts, so the name is looked up here and not copied from the shared memory.
const SOURCES: [&str; 37] = [
    "core/src/cmd.rs", "core/src/config.rs", "core/src/context.rs", "core/src/driver.rs", "core/src/engine.rs", "core/src/geom.rs", "core/src/key.rs", "core/src/lib.rs", "core/src/mouse.rs", "core/src/names.rs", "core/src/optkeys.rs", "core/src/proto.rs", "core/src/rules.rs",
    "win/src/apps.rs", "win/src/battery.rs", "win/src/brightness.rs", "win/src/consumer.rs", "win/src/devices.rs", "win/src/focus.rs", "win/src/gdi.rs", "win/src/hid.rs", "win/src/hook.rs", "win/src/inject.rs", "win/src/launch.rs", "win/src/lib.rs", "win/src/log.rs", "win/src/monitors.rs", "win/src/pipe.rs", "win/src/pump.rs", "win/src/shared.rs", "win/src/store.rs", "win/src/task.rs",
    "src/engine/desk.rs", "src/engine/mod.rs", "src/engine/osd.rs", "src/engine/switcher.rs", "src/engine/tray.rs",
];
/// `file` holds the end of the path, filled up with zeros.
fn source(file: &[u8; 32]) -> &'static str {
    let path = file.map(|b| if b == b'\\' { b'/' } else { b });
    let path = path.split(|b| *b == 0).find(|p| !p.is_empty()).unwrap_or(&[]);
    SOURCES.into_iter().find(|s| path.ends_with(s.as_bytes())).unwrap_or("a file that is not ours")
}

/// Only looks: a `Claim` of our own would turn the new guard away.
fn comes_true(limit: Duration, check: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    loop {
        if check() { return true }
        if start.elapsed() >= limit { return false }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn open_settings() -> i32 {
    for _ in 0..10 { // Explorer may be starting again right now
        if let Some(user) = DesktopUser::find() { if launch::start_helper(&user, Helper::Settings).is_ok() { return exit::QUIT } break }
        std::thread::sleep(Duration::from_millis(500));
    }
    launch::message("MacButWindows is running, but its settings did not open. Try the icon next to the clock.");
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicU64;

    #[test] fn which_copy_is_started() {
        let (new, folder) = (Path::new(r"D:\new\MacButWindows.exe"), Path::new(r"C:\Program Files\MacButWindows")); let old = folder.join("MacButWindows.exe");
        let pick = |own: &Path, at_login: Option<&Path>| installed(own, Some(folder.into()), |e| Some(e) == at_login);
        assert_eq!(pick(new, Some(&old)), Some(old.clone()), "an update is offered"); assert_eq!(pick(&old, Some(&old)), Some(old.clone())); assert_eq!(pick(new, Some(new)), Some(new.into()));
        assert_eq!(pick(new, None), None, "nothing is installed, or its start at login is off"); assert_eq!(installed(new, None, |_| false), None);
    }
    #[test] fn policy() {
        use Next::*;
        for (code, crashes, now, want) in [
            (exit::QUIT, &[][..], 0, Exit), (exit::QUIT, &[1, 2, 3], 4, Exit), (exit::STARTED_ELSEWHERE, &[], 0, Restart), (exit::STARTED_ELSEWHERE, &[1, 2], 3, GiveUp),
            (exit::RESTART, &[], 0, Restart), (exit::RESTART, &[1, 2, 3], 4, Restart),
            (exit::PANIC, &[], 0, Restart), (1, &[5000], 6000, Restart), (1, &[5000, 5500], 6000, GiveUp), (-1073740791, &[5000, 5500], 64_999, GiveUp),
            (1, &[5000, 5500], 65_000, Restart), (1, &[0, 0, 0, 100_000], 100_001, Restart), (1, &[0, 0, 90_000, 100_000], 100_001, GiveUp), (1, &[7000, 7000], 6000, GiveUp),
        ] { assert_eq!(next(code, crashes, now), want, "{code} {crashes:?} {now}"); }
    }
    #[test] fn a_thread_must_be_late_twice() {
        let s = Shared::default(); let set = |hook: u64, main: u64| { s.beat_ms.store(hook, Relaxed); s.main_beat_ms.store(main, Relaxed) };
        let new = || Pulse { since: 100_000, late: None };
        let mut p = new(); // starting
        assert_eq!(p.check(&s, 115_000, &LIMITS), None); assert_eq!(p.check(&s, 115_500, &LIMITS), None); assert!(p.check(&s, 116_000, &LIMITS).unwrap().contains("come up"));
        let mut p = new(); set(0, 200_000); // no hook yet, for as long as it takes
        for _ in 0..3 { assert_eq!(p.check(&s, 209_000, &LIMITS), None) }
        set(200_000, 201_400); assert_eq!(p.check(&s, 201_500, &LIMITS), None); assert_eq!(p.check(&s, 201_501, &LIMITS), None);
        set(201_600, 201_600); assert_eq!(p.check(&s, 202_000, &LIMITS), None); // it was only slow
        assert_eq!(p.check(&s, 203_200, &LIMITS), None); assert!(p.check(&s, 203_700, &LIMITS).unwrap().contains("keyboard"));
        let mut p = new(); set(300_000, 280_000); assert_eq!(p.check(&s, 300_100, &LIMITS), None); assert!(p.check(&s, 300_600, &LIMITS).unwrap().contains("main"));
        let mut p = new(); set(300_000, 300_000); assert_eq!(p.check(&s, 299_999, &LIMITS), None); // written after our clock was read
        // The user has quit: the keyboard thread has gone first. The main thread still has its limit.
        s.leaving.store(1, Relaxed); let mut p = new(); for now in [302_000, 302_500, 310_000, 310_001] { assert_eq!(p.check(&s, now, &LIMITS), None) } assert!(p.check(&s, 310_500, &LIMITS).unwrap().contains("main"));
    }
    #[test] fn where_it_panicked() {
        let tail = |s: &str| { let mut b = [0; 32]; let s = &s.as_bytes()[s.len().saturating_sub(32)..]; b[..s.len()].copy_from_slice(s); b };
        assert_eq!(source(&tail(r"crates\mbw-win\src\hook.rs")), "win/src/hook.rs"); assert_eq!(source(&tail(r"crates\mbw-app\src\engine\mod.rs")), "src/engine/mod.rs");
        assert_eq!(source(&tail("/registry/src/slab/src/lib.rs")), "a file that is not ours"); assert_eq!(source(&[0; 32]), "a file that is not ours"); assert_eq!(source(&[255; 32]), "a file that is not ours");
        // Every file that runs in the engine is listed.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        for dir in ["mbw-core/src", "mbw-win/src", "mbw-app/src/engine"] { for f in std::fs::read_dir(root.join(dir)).unwrap() {
            let path = f.unwrap().path(); assert!(source(&tail(path.to_str().unwrap())) != "a file that is not ours" || path.is_dir(), "{} is missing in SOURCES", path.display());
        } }
    }
    #[test] fn waiting_for_the_new_guard() {
        let start = Instant::now(); assert!(comes_true(Duration::from_secs(9), || start.elapsed().as_millis() > 120)); assert!(start.elapsed().as_secs() < 5);
        assert!(!comes_true(Duration::from_millis(60), || false)); assert!(comes_true(Duration::ZERO, || true));
    }

    // ---- A real child process: this test program again, playing the engine ----

    const PART: &str = "MBW_TEST_PART";
    const HANDLE_NUMBER: &str = "MBW_TEST_HANDLE";
    /// Does nothing in a normal test run.
    #[test] fn pretend_engine() {
        let (Ok(part), Ok(handle)) = (std::env::var(PART), std::env::var(HANDLE_NUMBER)) else { return };
        let Some(s) = shared::open(handle.parse().unwrap()) else { std::process::exit(99) };
        let beat = |both: &[&AtomicU64], ms: u64| for _ in 0..ms / 10 { for b in both { b.store(now_ms(), Relaxed) } std::thread::sleep(Duration::from_millis(10)) };
        let (hook, main) = (&s.beat_ms, &s.main_beat_ms);
        if !["never comes up", "waits for Explorer"].contains(&part.as_str()) { beat(&[hook, main], 50) }
        match part.as_str() {
            "panic" => { s.enabled.store(0, Relaxed); panic!("on purpose") }
            "abort" => { s.panic_line.store(42, Relaxed); for (to, from) in s.panic_file.iter().zip(br"mbw-win\src\hook.rs") { to.store(*from, Relaxed) } std::process::abort() }
            "keyboard thread hangs" => beat(&[main], 20_000),
            "main thread hangs" => beat(&[hook], 20_000),
            "never comes up" => beat(&[], 20_000),
            "waits for Explorer" => beat(&[main], 1500),
            "leaves slowly" => { s.leaving.store(1, Relaxed); beat(&[main], 1500) }
            "hangs while leaving" => { s.leaving.store(1, Relaxed); beat(&[], 20_000) }
            "crashes while leaving" => { s.leaving.store(1, Relaxed); std::process::abort() }
            "still off?" => std::process::exit(if s.enabled.load(Relaxed) == 0 { exit::QUIT } else { 98 }),
            code => std::process::exit(code.parse().unwrap()),
        }
        std::process::exit(exit::QUIT)
    }
    struct Play { handle: isize, parts: VecDeque<&'static str>, notes: Vec<(&'static str, i64)>, cleaned: u32, out: bool }
    impl World for Play {
        fn start(&mut self) -> std::io::Result<Child> {
            let Some(part) = self.parts.pop_front() else { return Err(std::io::Error::from_raw_os_error(2)) };
            Command::new(std::env::current_exe()?).args(["--exact", "guard::tests::pretend_engine", "--test-threads=1"]).env(PART, part).env(HANDLE_NUMBER, self.handle.to_string()).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
        }
        fn clean_up(&mut self) { self.cleaned += 1 }
        fn note(&mut self, text: &'static str, n: i64) { self.notes.push((text, n)) }
        fn signing_out(&self) -> bool { self.out }
    }
    const FAST: Limits = Limits { check: 150, hook: 500, main: 900, first: 6000 };
    fn play(parts: &[&'static str], limits: &Limits) -> (Next, Play) {
        let (handle, s) = shared::create().unwrap();
        let mut p = Play { handle, parts: parts.iter().copied().collect(), notes: vec![], cleaned: 0, out: false };
        (watch(s, limits, &mut p), p)
    }
    fn codes(p: &Play) -> Vec<i64> { p.notes.iter().filter(|n| n.0.starts_with("engine ended")).map(|n| n.1).collect() }

    #[test] fn a_clean_end_ends_the_guard() { let (n, p) = play(&["0", "0"], &FAST); assert_eq!((n, p.cleaned, p.parts.len()), (Next::Exit, 0, 1)); }
    /// Somebody else has the name of the pipe: an engine that Windows could not end yet, or another program. The user must hear of it when it stays so.
    #[test] fn a_taken_pipe_is_no_clean_end() { assert_eq!(play(&["11", "11", "11", "0"], &FAST).0, Next::GiveUp); let (n, p) = play(&["11", "0"], &FAST); assert_eq!((n, p.parts.len()), (Next::Exit, 0)); }
    /// The app must not come back after the user has quit it, however long the end takes and however it ends.
    #[test] fn quitting_is_final() {
        for (part, code, cleaned) in [("leaves slowly", Some(0), 0), ("hangs while leaving", Some(1), 1), ("crashes while leaving", None, 1)] {
            let (n, p) = play(&[part, "0"], &FAST); assert_eq!((n, p.cleaned, p.parts.len()), (Next::Exit, cleaned, 1), "{part}"); if let Some(c) = code { assert_eq!(codes(&p), [c], "{part}") }
        }
        let (n, p) = play(&["7", "leaves slowly", "0"], &FAST); assert_eq!((n, p.parts.len()), (Next::Exit, 1));
    }
    /// That another file under our name is refused stands in `launch::tests::a_planted_program_is_not_ours`.
    #[test] fn with_administrator_rights_the_file_is_held() {
        assert!(matches!(program(false), Ok((exe, None)) if exe == launch::own_exe())); let (exe, held) = program(true).unwrap(); assert_eq!(exe, launch::own_exe());
        let writable = || File::options().write(true).open(&exe).is_ok(); assert!(held.is_some() && !writable());
        // And it can be started meanwhile, or an installed copy would never get an engine.
        let o = Command::new(&exe).args(["--exact", "guard::tests::pretend_engine"]).output().unwrap(); assert!(o.status.success() && held.is_some());
    }
    #[test] fn restarts_on_request_do_not_count() { let (n, p) = play(&["10", "10", "10", "10", "0"], &FAST); assert_eq!((n, p.cleaned), (Next::Exit, 4)); assert_eq!(codes(&p), [10, 10, 10, 10, 0]); }
    #[test] fn after_a_panic_and_an_abort_it_goes_on_in_the_same_state() {
        let (n, p) = play(&["panic", "abort", "still off?"], &FAST); assert_eq!((n, p.cleaned), (Next::Exit, 2), "{:?}", p.notes);
        assert!(p.notes.contains(&("win/src/hook.rs", 42))); assert_eq!(p.notes.iter().filter(|n| n.0.starts_with("engine panicked")).count(), 1); assert_eq!(codes(&p).last(), Some(&0));
    }
    #[test] fn three_crashes_are_enough() { let (n, p) = play(&["7", "7", "10", "7", "0"], &FAST); assert_eq!((n, p.cleaned, p.parts.len()), (Next::GiveUp, 4, 1)); assert_eq!(p.notes.last(), Some(&("gave up", 3))); }
    #[test] fn a_program_that_cannot_be_started() { let (n, p) = play(&[], &FAST); assert_eq!(n, Next::GiveUp); assert_eq!(codes(&p), [-1, -1, -1]); }
    #[test] fn hanging_threads() {
        for part in ["keyboard thread hangs", "main thread hangs"] { let (n, p) = play(&[part, "0"], &FAST); assert_eq!((n, p.cleaned), (Next::Exit, 1)); assert!(p.notes[0].0.starts_with(part), "{:?}", p.notes); assert_eq!(codes(&p), [1, 0]); }
    }
    // Both also after an engine that has left its last beats behind.
    #[test] fn an_engine_that_never_comes_up() { let (n, p) = play(&["7", "never comes up", "0"], &Limits { first: 1500, ..FAST }); assert_eq!((n, p.cleaned), (Next::Exit, 2)); assert!(p.notes[1].0.contains("come up"), "{:?}", p.notes); }
    #[test] fn waiting_for_explorer_is_no_hang() { let (n, p) = play(&["7", "waits for Explorer"], &FAST); assert_eq!((n, p.cleaned), (Next::Exit, 1)); assert_eq!(codes(&p), [7, 0]); }
    #[test] fn nothing_is_restarted_while_signing_out() {
        let (handle, s) = shared::create().unwrap(); let mut p = Play { handle, parts: ["7", "7"].into(), notes: vec![], cleaned: 0, out: true };
        assert_eq!(watch(s, &FAST, &mut p), Next::Exit); assert_eq!((p.cleaned, p.parts.len()), (0, 1));
    }
}
