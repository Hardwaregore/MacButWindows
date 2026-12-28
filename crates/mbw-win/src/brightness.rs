//! Brightness of the monitor under the pointer, set through the monitor's own controls (DDC/CI). One call takes about 60 ms.
use crate::monitors::{self, Monitor};
use mbw_core::geom::Rect;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::{Duration, Instant};
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, GetLastError};
use windows::Win32::Graphics::Gdi::HMONITOR;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BrightMsg { /** 64ths of the range. */ Step(i8), /** Monitors changed, or the PC woke up. */ Forget }
/// `level` is None when this monitor does not take brightness commands.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Shown { pub monitor: Rect, pub dpi: u32, pub level: Option<f32> }

/// One press of the key, in 64ths.
const NORMAL: i64 = 4;
/// Waits before the second, third and fourth try. Monitors often miss a command, above all just after waking up.
const PAUSES_MS: [u64; 3] = [50, 150, 400];
/// Afterwards the value is read again: the monitor has buttons of its own.
const FRESH_MS: u64 = 5000;
/// A monitor that refused is not asked again for this long, so that a held key does not build up a second of waiting per press.
const REFUSED_MS: u64 = 2000;

/// Starts the only thread that talks to monitors. `show` is called before the slow write.
pub fn start(show: impl Fn(Shown) + Send + 'static) -> SyncSender<BrightMsg> {
    let (tx, rx) = sync_channel(256);
    // Without the thread the receiver is gone and sending fails, which only means that the brightness keys do nothing.
    let _ = std::thread::Builder::new().name("bright".into()).spawn(move || work(rx, Worker::new(Cable { start: Instant::now() }), show));
    tx
}

/// A notebook's own display is switched on. Magic Utilities, or Windows itself, then changes it with the brightness keys that no program gets.
pub fn built_in_display() -> bool { outputs().into_iter().any(is_built_in) }
/// How the displays in use are connected.
fn outputs() -> Vec<DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY> {
    for _ in 0..3 { // the displays can change between the two calls
        let (mut paths, mut modes) = (0, 0);
        if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) } != ERROR_SUCCESS { return vec![] }
        let (mut p, mut m) = (vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize], vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize]);
        match unsafe { QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut paths, p.as_mut_ptr(), &mut modes, m.as_mut_ptr(), None) } {
            ERROR_SUCCESS => return p.iter().take(paths as usize).map(|p| p.targetInfo.outputTechnology).collect(),
            ERROR_INSUFFICIENT_BUFFER => {}
            _ => return vec![],
        }
    }
    vec![]
}
fn is_built_in(by: DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY) -> bool {
    [DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED].contains(&by)
}

fn work<M: Monitors>(rx: Receiver<BrightMsg>, mut worker: Worker<M>, show: impl Fn(Shown)) {
    while let Ok(first) = rx.recv() {
        // A held key is faster than the monitor. Take everything that waits and write once.
        let waiting: Vec<BrightMsg> = std::iter::once(first).chain(rx.try_iter()).collect();
        worker.handle(&waiting, &show);
    }
}

/// Pure step arithmetic: current value and maximum to new value and shown level.
///
/// Normal steps end on 16ths of the range, like on a Mac, so all 16 marks can be reached from any value. Every step changes something, also on
/// a monitor with fewer than 64 levels, until the end of the range is reached.
pub fn step(cur: u32, max: u32, delta: i32) -> (u32, f32) {
    if max == 0 { return (cur, 0.0) }
    let (cur, max, delta) = (cur.min(max) as i64, max as i64, delta as i64);
    let moved = (cur * 64 + max / 2) / max + delta;
    let marks = match delta {
        _ if delta % NORMAL != 0 => moved,
        1.. => moved.div_euclid(NORMAL) * NORMAL,
        _ => -(-moved).div_euclid(NORMAL) * NORMAL,
    };
    let mut new = (marks.clamp(0, 64) * max + 32) / 64;
    if new == cur || delta == 0 { new = (cur + delta.signum()).clamp(0, max) }
    (new as u32, new as f32 / max as f32)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fault {
    /// Worth another try.
    Busy,
    /// The handle is no longer valid. The monitor may answer to a new one.
    Gone,
    /// The monitor says that it has no brightness control.
    Never,
}
/// The world outside, so that tests can use pretend monitors and a pretend clock.
trait Monitors {
    type Panel: Panel;
    fn under_pointer(&self) -> Monitor;
    fn open(&self, handle: isize) -> Result<Self::Panel, Fault>;
    fn now_ms(&self) -> u64;
    fn pause(&self, ms: u64);
}
trait Panel {
    /// Current value and maximum. The maximum is never 0.
    fn read(&self) -> Result<(u32, u32), Fault>;
    fn write(&self, value: u32) -> Result<(), Fault>;
}

struct Open<P> { handle: isize, panel: P, cur: u32, max: u32, read_ms: u64 }
struct Worker<M: Monitors> { monitors: M, open: Vec<Open<M::Panel>>, refused: Vec<(isize, u64)> }
impl<M: Monitors> Worker<M> {
    fn new(monitors: M) -> Self { Worker { monitors, open: vec![], refused: vec![] } }

    fn handle(&mut self, waiting: &[BrightMsg], show: &impl Fn(Shown)) {
        if waiting.contains(&BrightMsg::Forget) { self.open.clear(); self.refused.clear() }
        let steps: Vec<i8> = waiting.iter().filter_map(|m| if let BrightMsg::Step(d) = m { Some(*d) } else { None }).collect();
        if steps.is_empty() { return }
        let m = self.monitors.under_pointer();
        let show = |level| show(Shown { monitor: m.rect, dpi: m.dpi, level });

        let now = self.monitors.now_ms();
        self.refused.retain(|(_, at)| now - at < REFUSED_MS);
        if self.refused.iter().any(|(h, _)| *h == m.handle) { return show(None) }
        for _ in 0..2 {
            match self.apply(m.handle, &steps, &show) {
                Ok(()) => return,
                // What the monitor shows now is unknown, so start from scratch next time.
                Err(fault) => { self.open.retain(|o| o.handle != m.handle); if fault != Fault::Gone { break } }
            }
        }
        self.refused.push((m.handle, self.monitors.now_ms()));
        show(None);
    }

    fn apply(&mut self, handle: isize, steps: &[i8], show: &impl Fn(Option<f32>)) -> Result<(), Fault> {
        let Worker { monitors, open, .. } = self;
        let i = match open.iter().position(|o| o.handle == handle) {
            Some(i) => i,
            None => {
                let panel = retry(monitors, || monitors.open(handle))?;
                let (cur, max) = retry(monitors, || panel.read())?;
                open.push(Open { handle, panel, cur, max, read_ms: monitors.now_ms() });
                open.len() - 1
            }
        };
        let o = &mut open[i];
        if monitors.now_ms() - o.read_ms > FRESH_MS { (o.cur, o.max) = retry(monitors, || o.panel.read())? }
        // One after the other: four fine steps are not the same as one normal step.
        let (value, level) = steps.iter().fold((o.cur, 0.0), |(v, _), &d| step(v, o.max, d.into()));
        show(Some(level));
        if value != o.cur { retry(monitors, || o.panel.write(value))?; o.cur = value }
        o.read_ms = monitors.now_ms();
        Ok(())
    }
}

fn retry<T>(monitors: &impl Monitors, f: impl Fn() -> Result<T, Fault>) -> Result<T, Fault> {
    for ms in PAUSES_MS {
        match f() { Err(Fault::Busy) => monitors.pause(ms), done => return done }
    }
    f()
}

/// The real monitors.
struct Cable { start: Instant }
impl Monitors for Cable {
    type Panel = Ddc;
    fn under_pointer(&self) -> Monitor { monitors::under_pointer() }
    fn open(&self, handle: isize) -> Result<Ddc, Fault> {
        let h = HMONITOR(handle as *mut _);
        let mut n = 0;
        unsafe {
            GetNumberOfPhysicalMonitorsFromHMONITOR(h, &mut n).map_err(|_| Fault::Busy)?;
            if n == 0 { return Err(Fault::Never) }
            let mut all = vec![PHYSICAL_MONITOR::default(); n as usize];
            GetPhysicalMonitorsFromHMONITOR(h, &mut all).map_err(|_| Fault::Busy)?;
            // Several only when monitors show the same picture. The first one stands for all.
            if n > 1 { let _ = DestroyPhysicalMonitors(&all[1..]); }
            Ok(Ddc(all[0]))
        }
    }
    fn now_ms(&self) -> u64 { self.start.elapsed().as_millis() as u64 }
    fn pause(&self, ms: u64) { std::thread::sleep(Duration::from_millis(ms)) }
}

/// The handle inside may be 0 and work: both monitors of the PC this was written on do that. So it is never checked.
struct Ddc(PHYSICAL_MONITOR);
impl Drop for Ddc {
    fn drop(&mut self) { unsafe { let _ = DestroyPhysicalMonitors(&[self.0]); } }
}
const BRIGHTNESS: u8 = 0x10;
impl Panel for Ddc {
    // GetMonitorCapabilities would be the proper question to ask first. It takes 2 s, and fails on monitors whose brightness works.
    fn read(&self) -> Result<(u32, u32), Fault> {
        let (mut cur, mut max) = (0, 0);
        let ok = unsafe { GetVCPFeatureAndVCPFeatureReply(self.0.hPhysicalMonitor, BRIGHTNESS, None, &mut cur, Some(&mut max)) };
        if ok == 0 { Err(last_fault()) } else if max == 0 { Err(Fault::Busy) } else { Ok((cur, max)) }
    }
    fn write(&self, value: u32) -> Result<(), Fault> {
        if unsafe { SetVCPFeature(self.0.hPhysicalMonitor, BRIGHTNESS, value) } == 0 { Err(last_fault()) } else { Ok(()) }
    }
}
fn last_fault() -> Fault {
    match unsafe { GetLastError() }.0 {
        0xC026_258C | 0xC026_258D => Fault::Gone, // ERROR_GRAPHICS_INVALID_PHYSICAL_MONITOR_HANDLE, _MONITOR_NO_LONGER_EXISTS
        0xC026_2584 => Fault::Never,              // ERROR_GRAPHICS_DDCCI_VCP_NOT_SUPPORTED
        _ => Fault::Busy,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test] fn sixteen_steps_from_end_to_end() {
        for max in [100u32, 255, 64, 80, 1000, 65535] {
            let (mut v, mut n) = (max, 0);
            while v > 0 { let (w, level) = step(v, max, -4); assert!(w < v && level == w as f32 / max as f32); v = w; n += 1 }
            assert_eq!(n, 16, "down, {max}");
            while v < max { v = step(v, max, 4).0; n += 1 }
            assert_eq!(n, 32, "up, {max}");
            while v > 0 { v = step(v, max, -1).0; n += 1 }
            assert_eq!(n, 96, "fine, {max}");
        }
    }
    #[test] fn every_step_goes_the_right_way_and_never_too_far() {
        for max in [1u32, 2, 10, 63, 64, 100, 255, 65535] {
            for cur in (0..=max).step_by((max as usize / 300).max(1)) {
                for d in [1, 4, 8, 127] {
                    let (up, down) = (step(cur, max, d).0, step(cur, max, -d).0);
                    assert!(up > cur || cur == max, "{cur}/{max} +{d}"); assert!(down < cur || cur == 0, "{cur}/{max} -{d}"); assert!(up <= max);
                    let far = ((d as u32 + 1) * max).div_ceil(64); assert!(up - cur <= far && cur - down <= far, "{cur}/{max} {d}");
                }
                assert_eq!(step(cur, max, 0).0, cur);
            }
        }
        // From a value between two marks to the next mark, in both directions.
        assert_eq!((step(78, 100, 4).0, step(78, 100, -4).0), (81, 75));
        // What a monitor should never say.
        assert_eq!(step(7, 0, 4), (7, 0.0)); assert_eq!(step(200, 100, 4), (100, 1.0)); assert_eq!(step(u32::MAX, u32::MAX, -4).0, 4026531839);
    }

    /// A pretend monitor. `faults` are given out first, one per call.
    #[derive(Default)]
    struct State { at: isize, clock: u64, value: [u32; 2], faults: Vec<Fault>, log: Vec<String> }
    #[derive(Clone, Default)]
    struct Fake(Rc<RefCell<State>>);
    struct FakePanel(Fake, usize);
    impl Fake {
        fn next(&self, what: String) -> Result<(), Fault> { let mut s = self.0.borrow_mut(); s.clock += 60; s.log.push(what); if s.faults.is_empty() { Ok(()) } else { Err(s.faults.remove(0)) } }
        fn log(&self) -> String { std::mem::take(&mut self.0.borrow_mut().log).join(" ") }
        fn set(&self, f: impl FnOnce(&mut State)) { f(&mut self.0.borrow_mut()) }
    }
    impl Monitors for Fake {
        type Panel = FakePanel;
        fn under_pointer(&self) -> Monitor { let i = self.0.borrow().at; let r = Rect { left: i as i32 * -3840, top: 0, right: 0, bottom: 9 }; Monitor { handle: i, rect: r, work: r, dpi: 96 + i as u32, primary: i == 0 } }
        fn open(&self, h: isize) -> Result<FakePanel, Fault> { self.next(format!("open{h}")).map(|_| FakePanel(self.clone(), h as usize)) }
        fn now_ms(&self) -> u64 { self.0.borrow().clock }
        fn pause(&self, ms: u64) { let mut s = self.0.borrow_mut(); s.clock += ms; s.log.push(format!("{ms}ms")) }
    }
    impl Panel for FakePanel {
        fn read(&self) -> Result<(u32, u32), Fault> { self.0.next("read".into()).map(|_| (self.0.0.borrow().value[self.1], 100)) }
        fn write(&self, v: u32) -> Result<(), Fault> { self.0.next(format!("write{v}"))?; self.0.0.borrow_mut().value[self.1] = v; Ok(()) }
    }
    fn rig() -> (Fake, Worker<Fake>, impl Fn(Shown)) {
        let f = Fake::default(); f.set(|s| s.value = [100, 50]);
        let g = f.clone();
        (f.clone(), Worker::new(f), move |s: Shown| g.0.borrow_mut().log.push(match s.level { Some(l) => format!("[{}:{:.0}]", s.dpi - 96, l * 100.0), None => format!("[{}:no]", s.dpi - 96) }))
    }
    use BrightMsg::{Forget, Step};

    #[test] fn shows_first_and_writes_once_for_many_steps() {
        let (f, mut w, show) = rig();
        w.handle(&[Step(-4)], &show); assert_eq!(f.log(), "open0 read [0:94] write94");
        w.handle(&[Step(-4), Step(-4), Step(-4), Step(4)], &show); assert_eq!(f.log(), "[0:81] write81");
        w.handle(&[Step(-1)], &show); assert_eq!(f.log(), "[0:80] write80");
        w.handle(&[Step(4), Step(4), Step(4), Step(4)], &show); assert_eq!(f.log(), "[0:100] write100");
        w.handle(&[Step(4)], &show); assert_eq!(f.log(), "[0:100]", "nothing to write at the end of the range");
    }
    #[test] fn the_monitors_own_buttons_are_noticed_after_five_seconds() {
        let (f, mut w, show) = rig(); w.handle(&[Step(-4)], &show); f.log();
        f.set(|s| { s.value[0] = 50; s.clock += 4000 }); w.handle(&[Step(-4)], &show); assert_eq!(f.log(), "[0:88] write88");
        f.set(|s| { s.value[0] = 50; s.clock += 5001 }); w.handle(&[Step(-4)], &show); assert_eq!(f.log(), "read [0:44] write44");
    }
    #[test] fn each_monitor_has_its_own_value_and_forget_forgets_all() {
        let (f, mut w, show) = rig(); w.handle(&[Step(-4)], &show); f.log();
        f.set(|s| s.at = 1); w.handle(&[Step(4)], &show); assert_eq!(f.log(), "open1 read [1:56] write56");
        f.set(|s| s.at = 0); w.handle(&[Step(-4)], &show); assert_eq!(f.log(), "[0:88] write88");
        w.handle(&[Forget], &show); assert_eq!(f.log(), "");
        w.handle(&[Step(-4), Forget], &show); assert_eq!(f.log(), "open0 read [0:81] write81");
    }
    #[test] fn a_busy_monitor_gets_time() {
        let (f, mut w, show) = rig(); f.set(|s| s.faults = vec![Fault::Busy; 3]);
        w.handle(&[Step(-4)], &show); assert_eq!(f.log(), "open0 50ms open0 150ms open0 400ms open0 read [0:94] write94");
        f.set(|s| s.faults = vec![Fault::Busy]); w.handle(&[Step(-4)], &show); assert_eq!(f.log(), "[0:88] write88 50ms write88");
    }
    #[test] fn a_monitor_that_refuses_is_not_asked_all_the_time() {
        let (f, mut w, show) = rig(); f.set(|s| s.faults = vec![Fault::Busy; 4]);
        w.handle(&[Step(-4)], &show); assert_eq!(f.log(), "open0 50ms open0 150ms open0 400ms open0 [0:no]");
        w.handle(&[Step(-4)], &show); assert_eq!(f.log(), "[0:no]");
        f.set(|s| s.at = 1); w.handle(&[Step(4)], &show); assert_eq!(f.log(), "open1 read [1:56] write56", "the other one still works"); f.set(|s| s.at = 0);
        f.set(|s| s.clock += 2000); w.handle(&[Step(-4)], &show); assert_eq!(f.log(), "open0 read [0:94] write94");
        f.set(|s| { s.faults = vec![Fault::Never]; s.clock += 9000 }); w.handle(&[Step(-4)], &show); assert_eq!(f.log(), "read [0:no]");
        w.handle(&[Forget, Step(-4)], &show); assert_eq!(f.log(), "open0 read [0:88] write88", "after waking up it gets a new chance");
    }
    #[test] fn a_dead_handle_is_replaced_once() {
        let (f, mut w, show) = rig(); w.handle(&[Step(-4)], &show); f.log();
        f.set(|s| s.faults = vec![Fault::Gone]); w.handle(&[Step(-4)], &show); assert_eq!(f.log(), "[0:88] write88 open0 read [0:88] write88");
        f.set(|s| s.faults = vec![Fault::Gone, Fault::Gone]); w.handle(&[Step(-4)], &show); assert_eq!(f.log(), "[0:81] write81 open0 [0:no]");
    }
    #[test] fn the_thread_ends_with_its_sender() {
        let (tx, rx) = sync_channel(4); tx.send(Step(-4)).unwrap(); tx.send(Step(-4)).unwrap(); drop(tx);
        let (f, w, show) = rig(); work(rx, w, show); assert_eq!(f.log(), "open0 read [0:88] write88");
    }
    #[test] fn a_notebooks_own_display() {
        for own in [DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED] { assert!(is_built_in(own)) }
        for cable in [DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DVI, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_OTHER] { assert!(!is_built_in(cable)) }
        let t = Instant::now(); let here = outputs(); println!("{here:?} in {:?}, built in: {}", t.elapsed(), built_in_display()); assert!(!here.is_empty() || monitors::all().is_empty(), "Windows says how they are connected");
    }
    /// Asks the monitors of this PC, and changes nothing. A monitor that does not answer is no error.
    #[test] fn reading_real_monitors() {
        let cable = Cable { start: Instant::now() };
        for m in monitors::all() {
            let t = Instant::now();
            let r = cable.open(m.handle).and_then(|p| retry(&cable, || p.read())); println!("{:?}: {r:?} in {:?}", m.rect, t.elapsed());
            if let Ok((cur, max)) = r { assert!(max > 0 && cur <= max) }
        }
    }
}
