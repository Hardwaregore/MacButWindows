//! The brightness keys while Magic Utilities' driver handles the top row. Its driver sends them as media keys that Windows gives to no program, so
//! this thread of the engine reads them where the keyboard reports them. It takes only brightness up and down; all else is not looked at.
//!
//! Without that driver the same keys arrive as F1 and F2 and belong to the hook. One `bool` decides for both (`set` here, `Rules` there), so a press
//! never counts twice. And a keyboard without such a driver does not declare these media keys at all, so nothing is opened then. On a notebook they
//! already change its own display, so while that is on they are not read either.
use crate::hid::{self, Answer, CLOSE_MS, LEAVE_MS, Layout, Slot, Watch};
use crate::launch::{own, raw};
use std::os::windows::io::OwnedHandle;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;
use windows::Win32::Devices::HumanInterfaceDevice::HidP_Input;
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_SHIFT};
use windows::core::PCWSTR;

/// Dropping it ends the thread and waits for that, 1 s at most.
pub struct Consumer { ctl: Arc<Control>, done: Receiver<()> }
impl Consumer {
    /// `step` gets 64ths of the range like `Cmd::Brightness`, on this thread. It must not wait. Nothing is read until `set(true)`.
    pub fn start(step: impl Fn(i8) + Send + 'static) -> windows::core::Result<Consumer> { Consumer::with(Apple, step, fine) }
    fn with(source: impl Source, step: impl Fn(i8) + Send + 'static, fine: fn() -> bool) -> windows::core::Result<Consumer> {
        let (ctl, (tx, done)) = (Arc::new(Control::new()?), channel());
        let c = ctl.clone();
        // Without the thread the brightness keys do nothing. `tx` goes with the thread, however it ends.
        let _ = std::thread::Builder::new().name("media keys".into()).spawn(move || { let _tx: std::sync::mpsc::Sender<()> = tx; work(&c, &source, step, fine) });
        Ok(Consumer { ctl, done })
    }
    /// True while the app is on, the integration with Magic Utilities is in effect, the PC is not locked, and no built-in display is on.
    /// Never blocks. False ends a held key at once; it counts again when it is pressed anew. Call it whenever one of these may have changed.
    pub fn set(&self, active: bool) {
        if !active { self.ctl.release.store(true, SeqCst) } // also if `true` follows before the thread has looked
        self.ctl.active.store(active, SeqCst);
        self.ctl.wake();
    }
}
impl Drop for Consumer {
    fn drop(&mut self) {
        self.ctl.stop.store(true, SeqCst);
        self.ctl.wake();
        let _ = self.done.recv_timeout(Duration::from_secs(1)); // answers at once when the thread is gone
    }
}

// ---- The rule for a held key, without Windows ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Dir { Down, Up }
/// Before the first repeat, and between repeats. A whole sweep then takes under 2 s, about as on a Mac.
const DELAY_MS: u64 = 400;
const EVERY_MS: u64 = 80;
/// Longer than the slowest useful press, a fine sweep over the whole range. If the release is ever lost, this ends it.
const LIMIT_MS: u64 = 6000;
/// A repeat this late means that the PC slept or stood still. Nobody knows what the key did meanwhile.
const LATE_MS: u64 = 500;

/// The keyboard reports a press and a release and nothing in between, so the repeats are ours. Times in ms.
#[derive(Default)]
struct Hold(Option<Held>);
struct Held { dir: Dir, since: u64, /** None: no more steps until the keyboard reports a key again. */ next: Option<u64> }
impl Hold {
    /// A report has arrived and says which key is down. Some: make a step.
    fn report(&mut self, dir: Option<Dir>, now: u64) -> Option<Dir> {
        // About another key; ours has not changed. After the end of the repeats the same key counts as pressed anew: its release may have been lost.
        if self.0.as_ref().is_some_and(|h| h.next.is_some() && Some(h.dir) == dir) { return None }
        self.0 = dir.map(|dir| Held { dir, since: now, next: Some(now + DELAY_MS) });
        dir
    }
    /// When `tick` has something to do.
    fn next(&self) -> Option<u64> { self.0.as_ref()?.next }
    /// Time has passed. Some: make a step. Never makes up for steps that were missed.
    fn tick(&mut self, now: u64) -> Option<Dir> {
        let h = self.0.as_mut()?;
        let due = h.next.filter(|t| now >= *t)?;
        h.next = (now - due <= LATE_MS && now - h.since <= LIMIT_MS).then_some(now + EVERY_MS);
        h.next.map(|_| h.dir)
    }
}
fn amount(dir: Dir, fine: bool) -> i8 { let n = if fine { 1 } else { 4 }; if dir == Dir::Up { n } else { -n } }
/// option+shift, as with the hook. The driver sends the same report whatever else is held.
fn fine() -> bool { is_fine(|k| unsafe { GetAsyncKeyState(k.0.into()) } < 0) }
fn is_fine(down: impl Fn(VIRTUAL_KEY) -> bool) -> bool { down(VK_MENU) && down(VK_SHIFT) && !down(VK_CONTROL) }

// ---- The thread ----

/// Between two looks for keyboards; each pause is twice the one before. Windows says when a keyboard arrives, but it may not be ready yet, and the notice may
/// be missing.
const RETRY_MS: std::ops::RangeInclusive<u64> = 1000..=30_000;
/// The last pause while a keyboard is open. Another one, or the same one over its other connection, may need this long.
const SETTLED_MS: u64 = 8000;

struct Control { active: AtomicBool, release: AtomicBool, stop: AtomicBool, leave: AtomicBool, wake: OwnedHandle, closed: OwnedHandle }
impl Control {
    fn new() -> windows::core::Result<Control> {
        let event = || unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.map(own);
        let no = || AtomicBool::new(false);
        Ok(Control { active: no(), release: no(), stop: no(), leave: no(), wake: event()?, closed: event()? })
    }
    fn wake(&self) { let _ = unsafe { SetEvent(raw(&self.wake)) }; }
    /// On a thread of Windows: a device can be removed, or its driver changed, only when nobody has it open.
    fn let_go(&self) {
        let _ = unsafe { ResetEvent(raw(&self.closed)) };
        self.leave.store(true, SeqCst);
        self.wake();
        unsafe { WaitForSingleObject(raw(&self.closed), CLOSE_MS) };
    }
    /// Files first: `let_go` waits for them, and dropping a `Watch` waits for `let_go`.
    fn close(&self, devices: Vec<Device>) {
        let watches: Vec<_> = devices.into_iter().map(|d| d.watch).collect(); // drops everything else
        if self.leave.swap(false, SeqCst) { let _ = unsafe { SetEvent(raw(&self.closed)) }; }
        drop(watches);
    }
}

/// Tells which brightness key a report says is down. None: the report is about something else.
type Keys = Box<dyn Fn(&mut [u8]) -> Option<Option<Dir>>>;
struct Device { path: String, slot: Slot, keys: Keys, hold: Hold, watch: Option<Watch> }
/// Where the reports come from. The tests have one of their own.
trait Source: Send + 'static {
    /// Opens the devices that are not in `open` yet.
    fn find(&self, open: &[&str]) -> Vec<(String, Slot, Keys)>;
}

fn work(ctl: &Arc<Control>, source: &impl Source, step: impl Fn(i8), fine: fn() -> bool) {
    let c = ctl.clone();
    let _watch = Watch::collections(move || c.wake());
    let mut devices: Vec<Device> = vec![];
    // `look`: when to look for keyboards again. `away`: not before this time.
    let (mut look, mut away, mut pause) = (Some(0), 0, *RETRY_MS.start());
    loop {
        if ctl.stop.load(SeqCst) { return ctl.close(devices) }
        let (leave, off) = (ctl.leave.load(SeqCst), ctl.release.swap(false, SeqCst) | !ctl.active.load(SeqCst));
        if leave { away = ticks() + LEAVE_MS }
        if leave || off { ctl.close(std::mem::take(&mut devices)); (look, pause) = (Some(away), *RETRY_MS.start()) }
        if !ctl.active.load(SeqCst) { ctl.wait(&[], None); continue } // `set`, `let_go` and `drop` wake it
        if look.is_some_and(|t| ticks() >= t) {
            let open: Vec<&str> = devices.iter().map(|d| d.path.as_str()).collect();
            for (path, mut slot, keys) in source.find(&open) {
                if !slot.read() { continue }
                let c = ctl.clone();
                let watch = Watch::removal(slot.file(), move || c.let_go());
                devices.push(Device { path, slot, keys, hold: Hold::default(), watch });
            }
            look = (devices.is_empty() || pause <= SETTLED_MS).then(|| ticks() + pause);
            pause = (pause * 2).min(*RETRY_MS.end());
        }
        let now = ticks();
        let mut gone = vec![];
        for i in (0..devices.len()).rev() {
            let d = &mut devices[i];
            let alive = match d.slot.finish(0) {
                Answer::Waiting => true,
                Answer::Got => {
                    if let Some(dir) = d.slot.report().and_then(|r| (d.keys)(r)) && let Some(dir) = d.hold.report(dir, now) { step(amount(dir, fine())) }
                    d.slot.read()
                }
                Answer::Gone => false,
            };
            if !alive { gone.push(devices.swap_remove(i)) } else if let Some(dir) = d.hold.tick(now) { step(amount(dir, fine())) }
        }
        if !gone.is_empty() { ctl.close(gone); (look, pause) = (Some(away.max(now + RETRY_MS.start())), *RETRY_MS.start()) }
        let events: Vec<HANDLE> = devices.iter().map(|d| d.slot.event()).collect();
        let next = devices.iter().filter_map(|d| d.hold.next()).chain(look).min();
        if ctl.wait(&events, next.map(|t| t.saturating_sub(ticks()))) { (look, pause) = (Some(away), *RETRY_MS.start()) }
    }
}
impl Control {
    /// True: somebody called `wake`.
    fn wait(&self, events: &[HANDLE], ms: Option<u64>) -> bool {
        let all: Vec<HANDLE> = std::iter::once(raw(&self.wake)).chain(events.iter().copied()).collect();
        unsafe { WaitForMultipleObjects(&all, false, ms.map_or(INFINITE, |t| t.min(60_000) as u32)) == WAIT_OBJECT_0 }
    }
}
/// Counts sleep too, so that a repeat after waking up is seen to be late.
fn ticks() -> u64 { unsafe { GetTickCount64() } }

// ---- The keyboard ----

const CONSUMER: u16 = 0x0C;
const BRIGHTER: u16 = 0x6F;
const DARKER: u16 = 0x70;
/// More keyboards than anybody has.
const MOST: usize = 8;

/// For the example: what this module would read now, without anything that names the one keyboard.
#[doc(hidden)]
pub fn declared() -> Vec<String> {
    hid::keyboards().iter().flat_map(|k| &k.collections).filter_map(|path| {
        let (_, l) = hid::open(path, true)?;
        Some(format!("media keys: collection {:#06x}:{:#06x}, brightness in report {:?}", l.caps.UsagePage, l.caps.Usage, report_number(&l)?))
    }).collect()
}

struct Apple;
impl Source for Apple {
    fn find(&self, open: &[&str]) -> Vec<(String, Slot, Keys)> {
        let paths = hid::keyboards().into_iter().flat_map(|k| k.collections).filter(|p| !open.contains(&p.as_str()));
        paths.filter_map(|path| {
            let (file, layout) = hid::open(&path, true)?;
            let number = report_number(&layout)?;
            Some((path, Slot::new(file, layout.length(HidP_Input))?, Box::new(move |r: &mut [u8]| key(&layout, number, r)) as Keys))
        }).take(MOST - open.len().min(MOST)).collect()
    }
}
/// The report that carries both brightness keys. None: this collection has no such keys.
fn report_number(l: &Layout) -> Option<u8> {
    if l.carries_keys() || (l.caps.UsagePage, l.caps.Usage) != (CONSUMER, 1) { return None }
    let number = |key| l.button_report(HidP_Input, CONSUMER, key);
    number(DARKER).filter(|n| number(BRIGHTER) == Some(*n))
}
fn key(l: &Layout, number: u8, report: &mut [u8]) -> Option<Option<Dir>> {
    if report.first() != Some(&number) { return None }
    let down = l.pressed(HidP_Input, CONSUMER, report)?;
    Some(match (down.contains(&DARKER), down.contains(&BRIGHTER)) { (true, false) => Some(Dir::Down), (false, true) => Some(Dir::Up), _ => None })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::DRIVERS;
    use crate::hid::tests::{Part, Reports, battery, made, media, media_without_driver, pretend_device};
    use mbw_core::driver::Driver;
    use std::sync::Mutex;
    use std::time::Instant;

    // ---- The rule ----

    /// Lets time pass in steps of `every` ms up to `end`. Gives the times at which the key counted.
    fn pass(h: &mut Hold, from: u64, end: u64, every: u64) -> Vec<u64> { (from..=end).step_by(every as usize).filter(|t| h.tick(*t).is_some()).collect() }
    #[test] fn one_step_then_a_delay_then_a_steady_rate() {
        let mut h = Hold::default(); assert_eq!((h.next(), h.tick(5)), (None, None));
        assert_eq!(h.report(Some(Dir::Up), 1000), Some(Dir::Up)); assert_eq!(h.next(), Some(1400));
        let steps = pass(&mut h, 1000, 3000, 1); assert_eq!(steps[..3], [1400, 1480, 1560]); assert_eq!(steps.len(), 21); assert_eq!(h.next(), Some(3080));
        assert_eq!(h.report(None, 3001), None); assert_eq!(h.next(), None); assert!(pass(&mut h, 3001, 9000, 1).is_empty());
        // 16 normal steps are the whole range: under 2 s. 64 fine ones fit in as well.
        const { assert!(DELAY_MS + 15 * EVERY_MS < 2000 && DELAY_MS + 63 * EVERY_MS < LIMIT_MS) } assert_eq!([amount(Dir::Up, false), amount(Dir::Down, false), amount(Dir::Up, true), amount(Dir::Down, true)], [4, -4, 1, -1]);
    }
    #[test] fn it_cannot_run_away() {
        // The release never comes.
        let mut h = Hold::default(); h.report(Some(Dir::Down), 0); let steps = pass(&mut h, 0, 100_000, 1); assert!(*steps.last().unwrap() <= LIMIT_MS && steps.len() < 80); assert_eq!(h.next(), None);
        // The next press counts, though Windows never heard of the end of the first.
        assert_eq!(h.report(Some(Dir::Down), 100_001), Some(Dir::Down)); assert_eq!(h.next(), Some(100_001 + DELAY_MS)); assert_eq!(h.report(Some(Dir::Down), 100_002), None, "still the same press"); assert_eq!(h.report(None, 100_003), None); assert_eq!(h.next(), None);
        // The PC slept, or the thread stood still: no step for that time, and none after it.
        let mut h = Hold::default(); h.report(Some(Dir::Down), 0); assert!(h.tick(400).is_some()); assert_eq!(h.tick(480 + LATE_MS + 1), None); assert_eq!(h.next(), None); assert!(pass(&mut h, 1000, 9000, 1).is_empty());
        // A little late is fine, but nothing is made up for.
        let mut h = Hold::default(); h.report(Some(Dir::Down), 0); assert!(h.tick(700).is_some()); assert_eq!(h.tick(701), None); assert_eq!(h.next(), Some(780));
    }
    #[test] fn option_and_shift_make_it_fine() {
        let with = |keys: &[VIRTUAL_KEY]| is_fine(|k| keys.contains(&k)); assert!(with(&[VK_MENU, VK_SHIFT]));
        for no in [&[][..], &[VK_MENU], &[VK_SHIFT], &[VK_CONTROL], &[VK_MENU, VK_CONTROL], &[VK_MENU, VK_SHIFT, VK_CONTROL]] { assert!(!with(no), "{no:?}") }
    }
    #[test] fn other_keys_and_changing_over() {
        let mut h = Hold::default(); h.report(Some(Dir::Down), 0);
        // Volume pressed and let go while brightness is held: more reports, the same key.
        for t in [100, 200] { assert_eq!(h.report(Some(Dir::Down), t), None) } assert_eq!(h.next(), Some(400));
        assert_eq!(h.report(Some(Dir::Up), 300), Some(Dir::Up)); assert_eq!(h.next(), Some(700)); assert_eq!(h.report(None, 350), None); assert_eq!(h.report(None, 360), None);
    }
    /// Random presses and pauses: steps come only while a key is held, in its direction, and never faster than the rate.
    #[test] fn random_presses() {
        let mut n = 11u32; let mut random = |below: u64| { n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (n >> 8) as u64 % below };
        let (mut h, mut now, mut held, mut last, mut steps) = (Hold::default(), 0, None, 0, 0);
        for _ in 0..200_000 {
            now += match random(50) { 0 => random(20_000), 1..=9 => random(600), _ => random(40) };
            if random(8) == 0 { let dir = [None, Some(Dir::Down), Some(Dir::Up)][random(3) as usize]; let pressed = dir.is_some() && (dir != held.map(|(d, _)| d) || h.next().is_none()); let s = h.report(dir, now); assert_eq!(s.is_some(), pressed); if pressed { held = dir.map(|d| (d, now)); last = now } else if dir.is_none() { held = None } }
            if let Some(d) = h.tick(now) { let (dir, since) = held.expect("nothing is held"); assert!(d == dir && now - since >= DELAY_MS && now - since <= LIMIT_MS && now - last >= EVERY_MS); last = now; steps += 1 }
            assert!(h.next().is_none_or(|t| held.is_some() && t <= now + DELAY_MS));
        }
        assert!(steps > 5000, "{steps}");
    }

    // ---- Which reports count ----

    #[test] fn only_brightness_counts() {
        let l = media(); let n = report_number(&l).unwrap(); assert_eq!(n, 3); let says = |r: &[u8]| key(&l, n, &mut r.to_vec());
        // The three reports as they were measured, then volume, eject, a report with another number, and a broken one.
        assert_eq!([says(&[3, 0x70, 0]), says(&[3, 0x6F, 0]), says(&[3, 0, 0])], [Some(Some(Dir::Down)), Some(Some(Dir::Up)), Some(None)]);
        assert_eq!([says(&[3, 0xEA, 0]), says(&[3, 0xB8, 0]), says(&[3, 0x70, 1])], [Some(None); 3]); assert_eq!([says(&[4, 0x70, 0]), says(&[3, 0x70]), says(&[])], [None; 3]);
    }
    /// Without the driver F1 and F2 are the hook's. Then nothing may be opened here, or a press could count twice.
    #[test] fn a_keyboard_without_the_driver_is_not_read() {
        assert_eq!(report_number(&media_without_driver()), None); assert_eq!(report_number(&battery()), None); assert_eq!(report_number(&made(1, 6, &[], &[])), None);
        let part = |report, usage, bit| Part { report, page: CONSUMER, usages: (usage, usage), at: (1, bit), bits: 1, keys: true };
        for usage in [BRIGHTER, DARKER] { assert_eq!(report_number(&made(CONSUMER, 1, &[part(3, usage, 0)], &[])), None, "both keys or none") } assert_eq!(report_number(&made(CONSUMER, 1, &[part(3, DARKER, 0), part(4, BRIGHTER, 0)], &[])), None);
        // Two reports with media keys: a press of play in the other one is no release of brightness.
        let l = made(CONSUMER, 1, &[part(3, DARKER, 0), part(3, BRIGHTER, 1), part(0x52, 0xCD, 0)], &[]); let n = report_number(&l).unwrap(); let says = |r: [u8; 2]| key(&l, n, &mut r.clone());
        assert_eq!([says([3, 1]), says([3, 2]), says([3, 3]), says([0x52, 1]), says([0x52, 0])], [Some(Some(Dir::Down)), Some(Some(Dir::Up)), Some(None), None, None]);
    }

    // ---- The thread, with a pretend keyboard ----

    type Plugged = (u32, Vec<(String, OwnedHandle)>);
    #[derive(Clone, Default)] struct Plug(Arc<Mutex<Plugged>>);
    impl Plug {
        /// Connects a keyboard. The file stands for its keys.
        fn plug(&self) -> Reports { let (device, keyboard) = pretend_device(); let mut p = self.0.lock().unwrap(); p.0 += 1; let name = p.0.to_string(); p.1.push((name, device)); keyboard }
        fn waiting(&self) -> usize { self.0.lock().unwrap().1.len() }
    }
    impl Source for Plug {
        fn find(&self, open: &[&str]) -> Vec<(String, Slot, Keys)> {
            self.0.lock().unwrap().1.drain(..).map(|(name, device)| { assert!(!open.contains(&name.as_str())); let l = media(); (name, Slot::new(device, 3).unwrap(), Box::new(move |r: &mut [u8]| key(&l, 3, r)) as Keys) }).collect()
        }
    }
    struct Bench { plug: Plug, steps: Arc<Mutex<Vec<i8>>>, c: Consumer }
    const PRESS: [u8; 3] = [3, 0x70, 0]; const RELEASE: [u8; 3] = [3, 0, 0];
    impl Bench {
        fn new(fine: fn() -> bool) -> Bench { let (plug, steps) = (Plug::default(), Arc::new(Mutex::new(vec![]))); let s = steps.clone(); Bench { c: Consumer::with(plug.clone(), move |n| s.lock().unwrap().push(n), fine).unwrap(), plug, steps } }
        fn count(&self) -> usize { self.steps.lock().unwrap().len() }
        fn wait(&self, what: &str, f: impl Fn(&Bench) -> bool) { let t = Instant::now(); while !f(self) { assert!(t.elapsed() < Duration::from_secs(20), "{what}"); std::thread::sleep(Duration::from_millis(5)) } }
        /// Connects a keyboard and waits until it is open.
        fn plug(&self) -> Reports { let k = self.plug.plug(); self.c.set(true); self.wait("opened", |b| b.plug.waiting() == 0); k }
        /// Holds a key until it repeats. On a busy PC a repeat may come so late that it counts as sleep; then the key is pressed again.
        fn hold(&self, k: &Reports) { for _ in 0..10 { let n = self.count(); k.send(&RELEASE).unwrap(); k.send(&PRESS).unwrap(); let t = Instant::now(); while t.elapsed() < Duration::from_secs(3) { if self.count() >= n + 4 { return } std::thread::sleep(Duration::from_millis(5)) } } panic!("no repeats") }
        fn quiet(&self, what: &str) { std::thread::sleep(Duration::from_millis(150)); let n = self.count(); std::thread::sleep(Duration::from_millis(700)); assert_eq!(self.count(), n, "{what}") }
    }
    #[test] fn a_press_repeats_until_it_is_released() {
        let b = Bench::new(|| false); let k = b.plug(); k.send(&PRESS).unwrap(); k.send(&RELEASE).unwrap(); b.wait("one step", |b| b.count() == 1); b.quiet("one press, one step");
        k.send(&[3, 0x6F, 0]).unwrap(); k.send(&RELEASE).unwrap(); b.wait("up", |b| b.count() == 2); assert_eq!(*b.steps.lock().unwrap(), [-4, 4]);
        b.hold(&k); k.send(&RELEASE).unwrap(); b.quiet("released"); assert!(b.steps.lock().unwrap()[2..].iter().all(|n| *n == -4));
        for other in [[3, 0xEA, 0], [3, 0xCD, 0], [9, 0x70, 0]] { k.send(&other).unwrap(); } b.quiet("other keys");
        let fine = Bench::new(|| true); let k = fine.plug(); k.send(&PRESS).unwrap(); fine.wait("fine", |b| b.count() > 0); assert_eq!(fine.steps.lock().unwrap()[0], -1);
    }
    #[test] fn unplugging_and_plugging_in_again() {
        let b = Bench::new(|| false); let k = b.plug(); b.hold(&k); drop(k); b.quiet("unplugged while held");
        // From USB to Bluetooth: another device, found without a restart. Two at once work too.
        let (one, two) = (b.plug(), b.plug()); for k in [&one, &two] { let n = b.count(); k.send(&PRESS).unwrap(); k.send(&RELEASE).unwrap(); b.wait("found again", |b| b.count() > n); }
        // Nobody says that this one arrived: it is found by looking now and then.
        drop((one, two)); let k = b.plug.plug(); b.wait("found by itself", |b| b.plug.waiting() == 0); drop(k);
        // Nor of the very first one.
        let b = Bench::new(|| false); b.c.set(true); std::thread::sleep(Duration::from_millis(300)); let _k = b.plug.plug(); b.wait("the first one", |b| b.plug.waiting() == 0);
    }
    /// A second one is announced while the first is open, but it is not ready yet. Nobody says when it is.
    #[test] fn a_second_keyboard_may_take_its_time() {
        let b = Bench::new(|| false); let _one = b.plug(); b.c.ctl.wake(); std::thread::sleep(Duration::from_millis(500)); let two = b.plug.plug(); b.wait("found by itself", |b| b.plug.waiting() == 0);
        two.send(&PRESS).unwrap(); b.wait("it works", |b| b.count() > 0);
    }
    #[test] fn off_takes_effect_while_a_key_is_held() {
        let b = Bench::new(|| false); let k = b.plug(); b.hold(&k); b.c.set(false); b.quiet("off");
        let t = Instant::now(); while k.send(&PRESS).is_ok() { assert!(t.elapsed() < Duration::from_secs(20), "the keyboard is still open"); std::thread::sleep(Duration::from_millis(5)) }
        let waiting = b.plug.plug(); std::thread::sleep(Duration::from_millis(200)); assert_eq!(b.plug.waiting(), 1, "nothing is opened while off"); drop(waiting);
        // Off and on again at once, as at sleep and waking up: the held key does not go on.
        let k = b.plug(); b.hold(&k); b.c.set(false); b.c.set(true); b.quiet("off and on");
    }
    #[test] fn a_driver_can_be_changed_meanwhile() {
        let b = Bench::new(|| false); let k = b.plug(); b.hold(&k); let t = Instant::now(); b.c.ctl.let_go(); assert!(t.elapsed() < Duration::from_millis(CLOSE_MS as u64 - 100), "it does not wait for the time limit");
        assert!(k.send(&PRESS).is_err(), "closed before the answer to Windows"); b.quiet("let go");
        let _k = b.plug.plug(); b.c.set(true); std::thread::sleep(Duration::from_millis(500)); assert_eq!(b.plug.waiting(), 1, "it stays away for a while"); b.wait("and comes back", |b| b.plug.waiting() == 0);
        // While off, and after the end, Windows is not kept waiting for ever either.
        b.c.set(false); let t = Instant::now(); b.c.ctl.let_go(); assert!(t.elapsed() < Duration::from_millis(CLOSE_MS as u64 + 2000));
    }
    #[test] fn it_ends_at_once() {
        for active in [false, true] { for held in [false, true] {
            let b = Bench::new(|| false); let k = active.then(|| b.plug()); if let Some(k) = &k && held { b.hold(k) }
            let steps = b.steps.clone(); let t = Instant::now(); drop(b); assert!(t.elapsed() < Duration::from_millis(900)); let n = steps.lock().unwrap().len(); std::thread::sleep(Duration::from_millis(200)); assert_eq!(steps.lock().unwrap().len(), n);
        } }
    }
    /// The real keyboard, if one is connected. Nobody is asked to press anything, and the brightness is not changed.
    #[test] fn this_pc() {
        for _ in 0..3 { let c = Consumer::start(|_| {}).unwrap(); c.set(true); std::thread::sleep(Duration::from_millis(50)); let t = Instant::now(); drop(c); assert!(t.elapsed() < Duration::from_millis(900)); }
        // Only Magic Utilities' driver is known to add these keys. Nobody knows what those of others do.
        let of = |d: &String| DRIVERS.iter().find(|known| known.0.eq_ignore_ascii_case(d)).map(|known| known.1);
        for k in hid::keyboards() { match k.drivers.iter().filter_map(of).max() { None => assert!(declared().is_empty(), "no driver adds these keys"), Some(Driver::MagicUtilities) => assert!(!declared().is_empty()), _ => {} } }
        fine();
    }
}
