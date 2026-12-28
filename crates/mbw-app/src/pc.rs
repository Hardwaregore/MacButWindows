//! What interrupts the work of the whole PC, and ejecting. Everything goes through one trait, so that tests have a pretend PC.
//! The real calls are in `pc/real.rs`. That file is not part of a test program, so no test can reach them.
#[cfg(not(test))]
mod real;

use mbw_win::log;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;

pub trait Pc: Send + Sync {
    /// A key is held, as far as Windows knows. It does not know the keys that our own hook hides: Command and Eject.
    fn keys_held(&self) -> bool;
    /// False if Windows refused; so with `sleep`.
    fn displays_off(&self) -> bool;
    /// Returns when the PC has woken up again.
    fn sleep(&self) -> bool;
    /// Never forced: programs can ask about unsaved work, and the user can still cancel there. `Ok` means that Windows has begun.
    fn end(&self, how: End) -> Result<(), Stays>;
    /// `Ok` means that the drive can be unplugged, or the disc or card taken out.
    fn eject(&self, what: &Target) -> Result<(), Veto>;
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum End { Restart, ShutDown }
/// Why the PC stays on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stays { OthersSignedIn, EndsAlready, Refused }
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Target {
    /// A whole device, by its name in Windows' device tree.
    Device(String),
    /// The discs or cards in these drives, all together. The drives themselves stay.
    Medium(Vec<Unit>),
}
/// One drive for a disc or a card.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Unit { /** Its name in Windows' device tree. */ pub id: String, pub volumes: Vec<String> }
/// Why a drive was not ejected. The names come from Windows, which often does not tell them.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Veto { Program(String), Service(String), InUse, Rights, /** Of several drives in one device, some were ejected and some not. */ Partly, Other }

#[cfg(not(test))]
pub fn this_pc() -> &'static dyn Pc { &real::ThisPc }
#[cfg(test)]
pub fn this_pc() -> &'static dyn Pc { panic!("a test must bring its own PC") }

// ---- For the agent ----

/// One at a time: pressing the shortcut again while the first press is still waiting changes nothing.
static BUSY: AtomicBool = AtomicBool::new(false);
/// ctrl+shift+Eject. Returns at once and waits on a thread of its own. `hidden`: a key of the shortcut that Windows cannot see is still held.
pub fn displays_off(hidden: impl Fn() -> bool + Send + 'static) { later(this_pc(), &BUSY, hidden, "pc: displays off", |pc| pc.displays_off()) }
/// option+cmd+Eject. As above.
pub fn sleep(hidden: impl Fn() -> bool + Send + 'static) { later(this_pc(), &BUSY, hidden, "pc: sleep", |pc| pc.sleep()) }
fn later(pc: &'static dyn Pc, busy: &'static AtomicBool, hidden: impl Fn() -> bool + Send + 'static, event: &'static str, act: fn(&dyn Pc) -> bool) {
    if busy.swap(true, Ordering::AcqRel) { return }
    let started = std::thread::Builder::new().name("pc".into()).spawn(move || { after_release(pc, hidden, event, act); busy.store(false, Ordering::Release) });
    if started.is_err() { busy.store(false, Ordering::Release) }
}
/// The same for a caller that waits. False if Windows refused.
pub fn sleep_now(pc: &dyn Pc) -> bool { after_release(pc, || false, "pc: sleep", |pc| pc.sleep()) }

/// No key for this long means that the last release is over as well.
const QUIET: Duration = Duration::from_millis(150);
const LIMIT: Duration = Duration::from_secs(2);
/// Letting go of a key wakes the displays and the PC again, so first the keys of the shortcut must be up. After two seconds it happens anyway.
fn after_release(pc: &dyn Pc, hidden: impl Fn() -> bool, event: &'static str, act: fn(&dyn Pc) -> bool) -> bool {
    let start = Instant::now();
    let mut held = start;
    while held.elapsed() < QUIET && start.elapsed() < LIMIT {
        std::thread::sleep(Duration::from_millis(10));
        if pc.keys_held() || hidden() { held = Instant::now() }
    }
    log::note(event, start.elapsed().as_millis() as i64);
    let done = act(pc);
    if !done { log::note("pc: Windows refused", 0) }
    done
}

/// What Windows says when it keeps a device. Only programs and services are named; the other names mean nothing to people.
#[allow(non_upper_case_globals)] // the names are Microsoft's
fn veto(kind: PNP_VETO_TYPE, name: &str) -> Veto {
    let program = name.rsplit(['\\', '/']).next().unwrap_or_default().trim();
    let program = program.len().checked_sub(4).filter(|n| program.get(*n..).is_some_and(|e| e.eq_ignore_ascii_case(".exe"))).map_or(program, |n| &program[..n]);
    match kind {
        PNP_VetoWindowsApp if !program.is_empty() => Veto::Program(program.into()),
        PNP_VetoWindowsService if !name.trim().is_empty() => Veto::Service(name.trim().into()),
        PNP_VetoWindowsApp | PNP_VetoWindowsService | PNP_VetoOutstandingOpen | PNP_VetoPendingClose => Veto::InUse,
        PNP_VetoInsufficientRights => Veto::Rights,
        _ => Veto::Other,
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::Mutex;

    /// A PC that only writes down what it is asked to do.
    pub struct Pretend { pub did: Mutex<Vec<String>>, /** Answers to `keys_held`; the last one stays. */ pub keys: Mutex<Vec<bool>>, pub refuses: AtomicBool, /** Answers to `eject`; afterwards it agrees. */ pub vetoes: Mutex<Vec<Veto>>, pub stays: Mutex<Option<Stays>> }
    impl Pretend {
        pub fn new() -> &'static Pretend { Box::leak(Box::new(Pretend { did: Mutex::default(), keys: Mutex::new(vec![false]), refuses: AtomicBool::new(false), vetoes: Mutex::default(), stays: Mutex::default() })) }
        pub fn hold(&self, keys: bool) { *self.keys.lock().unwrap() = vec![keys] }
        pub fn take(&self) -> Vec<String> { std::mem::take(&mut self.did.lock().unwrap()) }
        fn note(&self, s: impl Into<String>) -> bool { self.did.lock().unwrap().push(s.into()); !self.refuses.load(Ordering::Relaxed) }
    }
    impl Pc for Pretend {
        fn keys_held(&self) -> bool { let mut k = self.keys.lock().unwrap(); if k.len() > 1 { k.remove(0) } else { k[0] } }
        fn displays_off(&self) -> bool { self.note("displays off") }
        fn sleep(&self) -> bool { self.note("sleep") }
        fn end(&self, how: End) -> Result<(), Stays> { self.note(format!("{how:?}")); self.stays.lock().unwrap().map_or(Ok(()), Err) }
        fn eject(&self, what: &Target) -> Result<(), Veto> { self.note(format!("{what:?}")); let mut v = self.vetoes.lock().unwrap(); if v.is_empty() { Ok(()) } else { Err(v.remove(0)) } }
    }

    #[test] fn it_waits_until_the_keys_are_released() {
        let pc = Pretend::new(); *pc.keys.lock().unwrap() = [vec![true; 20], vec![false]].concat(); let t = Instant::now();
        assert!(sleep_now(pc)); assert!(t.elapsed() >= Duration::from_millis(350), "{:?}", t.elapsed()); assert!(t.elapsed() < LIMIT); assert_eq!(pc.take(), ["sleep"]);
        // A key that comes again within the pause counts too.
        *pc.keys.lock().unwrap() = vec![true, false, false, false, true, false]; let t = Instant::now(); assert!(sleep_now(pc)); assert!(t.elapsed() >= Duration::from_millis(200));
        pc.refuses.store(true, Ordering::Relaxed); assert!(!sleep_now(pc));
    }
    #[test] fn it_waits_two_seconds_at_most() {
        let pc = Pretend::new(); *pc.keys.lock().unwrap() = vec![true]; let t = Instant::now(); assert!(sleep_now(pc)); let t = t.elapsed(); assert!(t >= LIMIT && t < LIMIT + Duration::from_millis(500), "{t:?}"); assert_eq!(pc.take(), ["sleep"]);
    }
    #[test] fn the_agent_does_not_wait_and_a_second_press_changes_nothing() {
        static BUSY: AtomicBool = AtomicBool::new(false); static HIDDEN: AtomicBool = AtomicBool::new(true);
        let pc = Pretend::new(); let t = Instant::now(); let press = || later(pc, &BUSY, || HIDDEN.load(Ordering::Relaxed), "test", |pc| pc.displays_off()); let idle = || !BUSY.load(Ordering::Acquire);
        for _ in 0..3 { press() } assert!(t.elapsed() < Duration::from_secs(1), "waiting here would take two"); std::thread::sleep(Duration::from_millis(400)); assert!(pc.take().is_empty(), "a hidden key is still held");
        let until = |f: &dyn Fn() -> bool| while !f() { assert!(t.elapsed() < Duration::from_secs(20)); std::thread::sleep(Duration::from_millis(5)) };
        HIDDEN.store(false, Ordering::Relaxed); until(&idle); assert_eq!(pc.take(), ["displays off"]); press(); until(&idle); assert_eq!(pc.take(), ["displays off"], "and it works again");
    }
    #[test] fn who_uses_the_drive() {
        assert_eq!(veto(PNP_VetoWindowsApp, r"C:\Program Files\VideoLAN\VLC\vlc.exe"), Veto::Program("vlc".into())); assert_eq!(veto(PNP_VetoWindowsApp, "Größe.EXE"), Veto::Program("Größe".into())); assert_eq!(veto(PNP_VetoWindowsApp, "é"), Veto::Program("é".into()));
        assert_eq!(veto(PNP_VetoWindowsApp, ""), Veto::InUse); assert_eq!(veto(PNP_VetoWindowsService, "WSearch"), Veto::Service("WSearch".into()));
        assert_eq!(veto(PNP_VetoOutstandingOpen, r"STORAGE\Volume\{1}"), Veto::InUse, "the name of a device says nothing to people"); assert_eq!(veto(PNP_VetoInsufficientRights, ""), Veto::Rights); assert_eq!(veto(PNP_VetoTypeUnknown, "x"), Veto::Other);
    }

    /// The names are put together here, so that this list does not find itself.
    #[test] fn nothing_else_can_do_these_things() {
        let real: Vec<String> = [("Initiate", "Shutdown"), ("InitiateSystem", "Shutdown"), ("Exit", "Windows"), ("NtShutdown", "System"), ("Shutdown", "Windows"), ("shutdown", ".exe"), ("SetSuspend", "State"), ("SetSystemPower", "State"), ("SC_MONITOR", "POWER"), ("CM_Request_Device_", "Eject"), ("CM_Query_And_Remove_", "SubTree"), ("STORAGE_EJECT_", "MEDIA"), ("STORAGE_MEDIA_", "REMOVAL"), ("DISMOUNT_", "VOLUME"), ("FSCTL_LOCK_", "VOLUME")].map(|(a, b)| format!("{a}{b}")).into();
        // Whoever has the real PC can ask it, so these are counted as well.
        let only = [(["this_", "pc("].concat(), vec!["pc.rs", "ui/power.rs", "ui/eject.rs"]), (["End::", "ShutDown"].concat(), vec!["pc.rs", "pc/real.rs", "ui/power.rs"]), (["End::", "Restart"].concat(), vec!["pc.rs", "pc/real.rs", "ui/power.rs"])];
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap(); let (mut folders, mut seen) = (vec![crates.to_owned()], 0);
        while let Some(dir) = folders.pop() { for f in std::fs::read_dir(dir).unwrap() {
            let path = f.unwrap().path(); let name = path.strip_prefix(crates).unwrap().to_str().unwrap().replace('\\', "/");
            if path.is_dir() { if path.file_name().unwrap() != "target" { folders.push(path) } continue }
            if path.extension().is_none_or(|e| e != "rs") { continue }
            seen += 1; let text = std::fs::read_to_string(&path).unwrap(); let is_real = name == "mbw-app/src/pc/real.rs";
            for r in &real { assert!(is_real || !text.contains(r.as_str()), "{name} contains {r}") }
            if is_real { assert!(!text.to_uppercase().contains(&["FOR", "CE"].concat()), "programs must be able to ask about unsaved work"); assert!(!text.contains(&["HYB", "RID"].concat())) }
            for (what, files) in &only { assert!(!name.starts_with("mbw-app/") || !text.contains(what.as_str()) || files.iter().any(|f| name == format!("mbw-app/src/{f}")), "{name} contains {what}") }
        } }
        assert!(seen > 50, "{seen}"); assert!(include_str!("pc.rs").contains("#[cfg(not(test))]\nmod real;"));
    }
    #[test] #[should_panic(expected = "its own PC")] fn tests_have_no_real_pc() { this_pc(); }
}
