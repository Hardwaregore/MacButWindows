//! The keyboard hook, the mouse hook that is there only while Command is held, and their thread. The callbacks allocate nothing, take no lock, write no log
//! and call into no other window.
//!
//! `Station` decides when to hook, unhook and `resync` (DESIGN 9.2 and 9.4). It knows Windows only through `Os`, so the tests run it against
//! a pretend one. The second half of the file only carries calls between Windows, the station and the other threads.
use crate::focus::{MODES, Probe};
use crate::pump::{self, Handler, Mailbox};
use crate::{Win, inject, launch, shared::Shared, shared::now_ms};
use mbw_core::cmd::Cmd;
use mbw_core::context::Env;
use mbw_core::engine::{Engine, MAX_STROKES, Out, Stroke, Verdict};
use mbw_core::key::{Chord, KeyEvent, Mods, Vk, vk};
use mbw_core::mouse::MouseEvent;
use mbw_core::rules::Rules;
use std::cell::{OnceCell, RefCell};
use std::os::windows::io::AsRawHandle;
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, Result};

#[derive(Clone, Copy, Debug)]
pub enum HookMsg {
    /// Off takes effect at once: every new key passes. The hook itself is removed as soon as no hidden key is held (`Engine::hiding`).
    /// `by_hotkey`: Windows' own hotkey fired, so the shortcut is still held down (`resync(true, ..)`).
    Enable { on: bool, by_hotkey: bool },
    /// Works from the next key on, also while keys are held: what is down keeps the treatment it got.
    /// `watch`: Windows' hotkey for the shortcut is not ours, so the hook stays while off and only looks for the shortcut.
    Rules { rules: Rules, watch: bool },
    /// Keys may have bypassed us: reinstall the hook, then `resync(false, ..)`. Main sends it for unlock, resume, session changes and a removed keyboard.
    /// Desktop switches, administrator windows and silent removal are noticed by the hook thread itself (DESIGN 9.2).
    Blind,
    Quit,
}

const BEAT_MS: u32 = 100;
/// Windows may drop a hook without a word. Installing it again shows whether it did.
const REHOOK_MS: u32 = 60_000;
/// A hidden key that has been silent this long was probably released while we could not see it.
const SILENT_MS: u32 = 30_000;
/// Command stops repeating when another key is pressed after it. So while the mouse is in use with it, silence says little for a while.
const SILENT_WITH_MOUSE_MS: u32 = 180_000;
/// No beat for so long: the thread stood still, and Windows may have gone on without us. The hook can survive that, so nothing else would tell.
/// Windows waits about this long for a hook, unless the registry says otherwise. A shorter pause loses nothing, and a longer one always shows here.
const GAP_MS: u32 = 300;
const _: () = assert!(GAP_MS <= 300 && GAP_MS >= 3 * BEAT_MS); // not later than Windows, and no false alarm when one beat is a little late
/// Windows waits only a limited time for the callback and then goes on without us. A callback this slow may have missed keys.
const SLOW: Duration = Duration::from_millis(250);
/// Until the agent reports that its overlay is open (DESIGN 11.7).
const OVERLAY_MS: u64 = 2000;
/// If live test 3 shows that sending inside the callback stalls, set this: one thread then does the sending (DESIGN 9.3).
const INJECT_ON_WORKER: bool = false;

/// What the station needs from Windows.
trait Os: Env {
    /// Once per key or mouse event.
    fn new_event(&mut self);
    /// `GetTickCount`, like `KeyEvent::time_ms`.
    fn tick(&self) -> u32;
    /// Puts a new hook in front of all others.
    fn hook(&mut self) -> Result<isize>;
    fn hook_mouse(&mut self) -> Result<isize>;
    /// Either of them. False: Windows had already removed it.
    fn unhook(&mut self, hook: isize) -> bool;
    /// Windows believes that the main mouse button is down.
    fn button_down(&self) -> bool;
}

struct Station<O: Os> {
    engine: Engine, os: O, shared: &'static Shared,
    watch: bool,
    hook: Option<isize>, hooked_at: u32,
    /// There only while `wants_mouse`. If Windows drops or refuses it, clicks are plain until Command is pressed again.
    mouse: Option<isize>,
    /// A window with higher rights is in front: Windows does not show us its keys and refuses ours.
    higher: bool,
    /// Time of the last `resync`, until a key comes. `Engine::stale` has nothing to count from in that time.
    resynced: Option<u32>,
    /// A callback took too long, or the thread stood still.
    missed: bool,
    /// Time of the last beat.
    beaten: u32,
    /// Time of the last click or turn of the wheel that got a Control key.
    clicked: Option<u32>,
    held: Arc<Held>,
}
impl<O: Os> Station<O> {
    fn new(rules: Rules, watch: bool, shared: &'static Shared, os: O) -> Station<O> {
        let mut engine = Engine::new(rules);
        if shared.enabled.load(Relaxed) == 0 { engine.set_enabled(false, &mut Out::default()) }
        let beaten = os.tick();
        Station { engine, os, shared, watch, hook: None, hooked_at: 0, mouse: None, higher: false, resynced: None, missed: false, beaten, clicked: None, held: Arc::default() }
    }
    /// The only thing that happens for an ordinary key.
    fn key(&mut self, ev: KeyEvent, out: &mut Out) -> Verdict {
        self.new_event(out); self.resynced = None; self.held.set(ev.vk, ev.down);
        self.engine.on_key(ev, &mut self.os, out)
    }
    fn click(&mut self, ev: MouseEvent, out: &mut Out) -> Verdict {
        self.new_event(out); let v = self.engine.on_mouse(ev, &mut self.os, out);
        if v == Verdict::Swallow { self.clicked = Some(self.os.tick()) }
        v
    }
    /// After a time in which the thread stood still, the first event may come before the next beat. It must not meet a Command key that is long up.
    fn new_event(&mut self, out: &mut Out) { self.os.new_event(); if self.stood_still() { self.resync(false, out) } }
    /// True once per gap: a Command that is pressed after it must not be taken away by the next beat.
    fn stood_still(&mut self) -> bool {
        let now = self.os.tick(); let gap = now.wrapping_sub(self.beaten);
        if gap < GAP_MS { return false }
        self.beaten = now; self.shared.worst_gap_ms.fetch_max(gap, Relaxed);
        !self.higher
    }
    fn start(&mut self, out: &mut Out) -> Result<()> { if self.wanted() { self.install()?; self.resync(false, out) } Ok(()) }
    fn wanted(&self) -> bool { self.engine.enabled() || self.watch }
    fn install(&mut self) -> Result<()> { self.hook = Some(self.os.hook()?); self.hooked_at = self.os.tick(); Ok(()) }
    fn remove(&mut self) { if let Some(h) = self.hook.take() && !self.os.unhook(h) { self.shared.dropped.fetch_add(1, Relaxed); } }
    fn resync(&mut self, win_is_real: bool, out: &mut Out) {
        self.resynced = Some(self.os.tick());
        self.engine.resync(win_is_real, &mut self.os, out);
        for k in Held::KEYS { self.held.set(k, self.os.sys_down(k)) }
    }
    /// The state is stored before anybody else hears of it, so it holds even when every other thread is stuck.
    fn switch(&mut self, on: bool, by_hotkey: bool, out: &mut Out) {
        self.engine.set_enabled(on, out);
        self.shared.enabled.store(on as u32, Relaxed);
        let fresh = on && self.hook.is_none() && self.install().is_ok();
        if self.hook.is_none() { return } // off, or refused: the next beat tries again
        // Hooked while off (`watch`), Windows was shown the Command key. From now on it is hidden, so Windows must believe it is up.
        let visible = on && (self.os.sys_down(vk::LWIN) || self.os.sys_down(vk::RWIN));
        if by_hotkey || fresh || visible { self.resync(by_hotkey || !fresh, out) }
    }
    fn toggle(&mut self, out: &mut Out) { self.switch(!self.engine.enabled(), false, out) }
    /// Installs or removes the hook if the state asks for it. Not inside the callback, which would remove its own hook while it runs.
    fn settle(&mut self, out: &mut Out) {
        if self.useless() { self.remove() }
        if self.hook.is_none() && self.wanted() && self.install().is_ok() { self.resync(false, out) }
        match self.mouse { None if self.wants_mouse() => self.mouse = self.os.hook_mouse().ok(), Some(_) if !self.wants_mouse() => self.remove_mouse(), _ => {} }
    }
    fn useless(&self) -> bool { self.hook.is_some() && !self.wanted() && !self.engine.hiding() }
    /// Switched on by the shortcut in an administrator window, Command counts as held, but nobody would tell us that it is released.
    fn wants_mouse(&self) -> bool { !self.higher && self.engine.wants_mouse() }
    fn unsettled(&self) -> bool { self.useless() || self.mouse.is_some() != self.wants_mouse() }
    fn remove_mouse(&mut self) { if let Some(h) = self.mouse.take() { self.os.unhook(h); } }
    /// First the new hook, then the old one goes. No message is handled in between, so no key is lost or seen twice.
    fn reinstall(&mut self, mut blind: bool, out: &mut Out) {
        let Some(old) = self.hook else { return };
        if self.install().is_ok() {
            self.shared.rehooks.fetch_add(1, Relaxed);
            if !self.os.unhook(old) { self.shared.dropped.fetch_add(1, Relaxed); blind = true }
        } else { self.hooked_at = self.os.tick().wrapping_sub(REHOOK_MS) } // keep the old one, try again with the next beat
        if blind { self.resync(false, out) }
    }
    fn foreground(&mut self, higher: bool, out: &mut Out) {
        if std::mem::replace(&mut self.higher, higher) == higher || self.hook.is_none() { return }
        // Going there: releases will not reach us, so let go of everything hidden. Coming back: Windows saw every key.
        self.resync(!higher, out);
    }
    fn beat(&mut self, out: &mut Out) {
        let now = self.os.tick(); self.shared.worst_gap_ms.fetch_max(now.wrapping_sub(self.beaten), Relaxed);
        self.missed |= self.stood_still(); self.beaten = now;
        if self.higher { return } // nothing is hidden, and what we send would be refused
        if self.engine.clicking() && !self.os.button_down() { self.engine.forget_click() } // its release bypassed us
        let limit = if self.clicked.is_some_and(|t| now.wrapping_sub(t) < SILENT_MS) { SILENT_WITH_MOUSE_MS } else { SILENT_MS };
        let silent = self.engine.hiding() && self.resynced.is_some_and(|t| now.wrapping_sub(t) >= limit);
        if std::mem::take(&mut self.missed) || silent || self.engine.stale(now, limit) { self.reinstall(true, out) }
        else if now.wrapping_sub(self.hooked_at) >= REHOOK_MS { self.reinstall(false, out) }
    }
    fn message(&mut self, m: HookMsg, out: &mut Out) {
        match m {
            HookMsg::Enable { on, by_hotkey } => if by_hotkey || on != self.engine.enabled() { self.switch(on, by_hotkey, out) },
            HookMsg::Rules { rules, watch } => { self.engine.set_rules(rules); self.watch = watch }
            HookMsg::Blind => self.reinstall(true, out),
            HookMsg::Quit => {}
        }
    }
    fn leave(&mut self, out: &mut Out) { self.engine.set_enabled(false, out); self.remove_mouse(); self.remove() }
}

// ---- Windows ----

impl Os for Probe {
    fn new_event(&mut self) { Probe::new_event(self) }
    fn tick(&self) -> u32 { unsafe { GetTickCount() } }
    fn hook(&mut self) -> Result<isize> { set_hook(WH_KEYBOARD_LL, callback) }
    fn hook_mouse(&mut self) -> Result<isize> { set_hook(WH_MOUSE_LL, mouse_callback) }
    fn unhook(&mut self, hook: isize) -> bool { unsafe { UnhookWindowsHookEx(HHOOK(hook as *mut _)) }.is_ok() }
    /// This call wants to know the side, not the role.
    fn button_down(&self) -> bool { self.sys_down(Vk(if inject::swapped() { VK_RBUTTON } else { VK_LBUTTON }.0 as u8)) }
}
fn set_hook(kind: WINDOWS_HOOK_ID, proc: unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT) -> Result<isize> {
    if cfg!(test) { return Err(E_ACCESSDENIED.into()) } // the tests run on a PC somebody is typing on
    unsafe { Ok(SetWindowsHookExW(kind, Some(proc), Some(GetModuleHandleW(None)?.into()), 0)?.0 as isize) }
}

/// Everything the hook thread owns.
struct Here { station: RefCell<Station<Probe>>, held: Arc<Held>, sink: Box<dyn Fn(Cmd)>, window: Win, worker: Option<SyncSender<Batch>> }
thread_local! { static HERE: OnceCell<Here> = const { OnceCell::new() } }

fn here<R>(f: impl FnOnce(&Here) -> R) -> Option<R> { HERE.try_with(|h| h.get().map(f)).ok().flatten() }
/// Never send keys or call the sink in here: our own events come back through the callback, which needs the station.
fn station<R>(f: impl FnOnce(&mut Station<Probe>) -> R) -> Option<R> { here(|h| h.station.try_borrow_mut().ok().map(|mut s| f(&mut s))).flatten() }

/// Everything the thread does outside the callback.
fn act(f: impl FnOnce(&mut Station<Probe>, &mut Out)) {
    let mut out = Out::default();
    let blind = station(|s| { let before = s.resynced; f(s, &mut out); s.settle(&mut out); s.resynced.is_some() && s.resynced != before });
    inject::send(out.strokes());
    if blind == Some(true) { STATE_CHECK.look() }
    out.cmds().for_each(hand_out);
}
fn hand_out(c: Cmd) {
    if let Cmd::Shot { area: true, .. } = c { MODES.overlay.set(OVERLAY_MS) }
    here(|h| (h.sink)(c));
}

/// The time is taken before anything else: the distance to the previous key tells a driver from a hand.
unsafe extern "system" fn callback(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT { let start = Instant::now(); unsafe { key(start, code, wp, lp) } }
unsafe extern "system" fn mouse_callback(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT { let start = Instant::now(); unsafe { mouse(start, code, wp, lp) } }

unsafe fn key(start: Instant, code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let next = || unsafe { CallNextHookEx(None, code, wp, lp) };
    if code != HC_ACTION as i32 { return next() }
    let k = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
    if k.dwExtraInfo == inject::HIDDEN { return LRESULT(1) } // Windows has noted it, and that was all it was for
    let Some(ev) = key_event(k, start) else { return next() };
    if k.dwExtraInfo == inject::TAG || k.flags.contains(LLKHF_INJECTED) { // ours, or another program's: remote control, on-screen keyboard
        let r = next();
        if r.0 == 0 { STATE_CHECK.reached_windows(ev) }
        return r;
    }
    let before = STATE_CHECK.before(ev.vk);
    let verdict = physical(ev, start);
    let r = if verdict == Verdict::Swallow { LRESULT(1) } else { next() };
    if let Some(right) = before { STATE_CHECK.count(verdict == Verdict::Swallow, right) }
    if r.0 == 0 { STATE_CHECK.reached_windows(ev) }
    note_if_slow(start);
    r
}
fn key_event(k: &KBDLLHOOKSTRUCT, start: Instant) -> Option<KeyEvent> {
    Some(KeyEvent { vk: Vk(u8::try_from(k.vkCode).ok()?), scan: k.scanCode as u8, extended: k.flags.contains(LLKHF_EXTENDED), down: !k.flags.contains(LLKHF_UP), time_ms: k.time, at_us: micros(start) })
}
/// Both hooks live on one thread, so a slow click makes keys wait as well.
fn note_if_slow(start: Instant) { if start.elapsed() >= SLOW { station(|s| s.missed = true); } }
fn physical(ev: KeyEvent, start: Instant) -> Verdict {
    let mut out = Out::default();
    let Some(verdict) = station(|s| s.key(ev, &mut out)) else { return Verdict::Pass };
    deliver(out.strokes(), verdict);
    for c in out.cmds() {
        if c == Cmd::Toggle {
            let mut more = Out::default();
            station(|s| s.toggle(&mut more));
            inject::send(more.strokes());
            more.cmds().for_each(hand_out);
        }
        hand_out(c);
    }
    let unsettled = station(|s| {
        s.shared.events.fetch_add(1, Relaxed);
        s.shared.worst_callback_us.fetch_max(start.elapsed().as_micros() as u32, Relaxed);
        s.unsettled()
    });
    if unsettled == Some(true) { settle_later() }
    verdict
}
fn settle_later() { here(|h| unsafe { let _ = PostMessageW(Some(h.window.h()), SETTLE, WPARAM(0), LPARAM(0)); }); }
/// On Windows `Instant` is `QueryPerformanceCounter`.
fn micros(t: Instant) -> u64 {
    static ZERO: OnceLock<Instant> = OnceLock::new();
    t.saturating_duration_since(*ZERO.get_or_init(|| t)).as_micros() as u64
}

unsafe fn mouse(start: Instant, code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let next = || unsafe { CallNextHookEx(None, code, wp, lp) };
    if code != HC_ACTION as i32 { return next() }
    let Some(ev) = by_hand(wp.0 as u32, unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) }) else { return next() };
    let verdict = clicked(ev);
    note_if_slow(start);
    if verdict == Verdict::Swallow { LRESULT(1) } else { next() }
}
/// None: not for the engine, or sent by a program: by us, by remote control. Windows has already looked which side the main button is on.
fn by_hand(msg: u32, m: &MSLLHOOKSTRUCT) -> Option<MouseEvent> {
    if m.dwExtraInfo == inject::TAG || m.flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) != 0 { return None }
    let (x, y, delta) = (m.pt.x, m.pt.y, (m.mouseData >> 16) as i16);
    Some(match msg {
        WM_LBUTTONDOWN => MouseEvent::Button { down: true, x, y }, WM_LBUTTONUP => MouseEvent::Button { down: false, x, y },
        WM_MOUSEMOVE => MouseEvent::Move { x, y },
        WM_MOUSEWHEEL => MouseEvent::Wheel { delta, horizontal: false }, WM_MOUSEHWHEEL => MouseEvent::Wheel { delta, horizontal: true },
        _ => return None,
    })
}
fn clicked(ev: MouseEvent) -> Verdict {
    let mut out = Out::default();
    let Some(mut verdict) = station(|s| s.click(ev, &mut out)) else { return Verdict::Pass };
    // Also when the click itself passes: after a pause of the thread `resync` has something to send and to say.
    let sent = deliver(out.strokes(), verdict);
    // Refused: a plain click is better than none, and the button must not stay down.
    if verdict == Verdict::Swallow && !sent { verdict = Verdict::Pass; station(|s| s.engine.forget_click()); }
    out.cmds().for_each(hand_out);
    if station(|s| s.unsettled()) == Some(true) { settle_later() }
    verdict
}

/// None: we cannot tell, because no window is in front for the moment.
fn higher_in_front() -> Option<bool> {
    let (w, mut pid) = (unsafe { GetForegroundWindow() }, 0);
    if w.is_invalid() || unsafe { GetWindowThreadProcessId(w, Some(&mut pid)) } == 0 { return None }
    Some(launch::is_higher(pid))
}
unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    match event {
        EVENT_SYSTEM_DESKTOPSWITCH => act(|s, out| s.reinstall(true, out)),
        _ => if let Some(higher) = higher_in_front() { act(|s, out| s.foreground(higher, out)) },
    }
}

/// Posted by the callbacks: a hook can go now, or the mouse hook has to come.
const SETTLE: u32 = WM_APP + 1;
struct Loop;
impl Handler for Loop {
    type Msg = HookMsg;
    fn on_msg(&mut self, m: HookMsg) { if let HookMsg::Quit = m { pump::quit(0) } else { act(|s, out| s.message(m, out)) } }
    fn on_window(&mut self, _w: Win, msg: u32, _wp: usize, _lp: isize) -> Option<isize> {
        match msg {
            WM_TIMER => act(|s, out| { s.shared.beat_ms.store(now_ms(), Relaxed); s.beat(out) }),
            SETTLE => act(|_, _| {}),
            _ => return None,
        }
        Some(0)
    }
}

/// Unhooks when the thread leaves, whatever the reason.
struct Events(Vec<HWINEVENTHOOK>);
impl Events {
    fn listen(&mut self, event: u32) -> Result<()> {
        let h = unsafe { SetWinEventHook(event, event, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT) };
        if h.is_invalid() { return Err(Error::from_thread()) }
        self.0.push(h); Ok(())
    }
}
impl Drop for Events { fn drop(&mut self) { for h in &self.0 { unsafe { let _ = UnhookWinEvent(*h); } } } }

type Ready = SyncSender<Result<Mailbox<HookMsg>>>;
fn thread(rules: Rules, watch: bool, shared: &'static Shared, elevated: bool, sink: Box<dyn Fn(Cmd) + Send>, ready: Ready) {
    unsafe { let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL); }
    inject::scan_codes();
    let mut events = Events(vec![]);
    let looped = pump::run("Keyboard", |window, mail| {
        let station = Station::new(rules, watch, shared, Probe::default());
        let held = station.held.clone();
        let here = Here { worker: INJECT_ON_WORKER.then(|| start_worker(held.clone())), station: RefCell::new(station), held, sink, window };
        HERE.with(|h| { let _ = h.set(here); });
        let begun = begin(&mut events, window, elevated);
        let failed = begun.is_err();
        // If nobody waits for the answer any more, do not stay behind with a hook that nobody can switch off.
        if ready.send(begun.map(|()| mail)).is_err() || failed { pump::quit(1) }
        Loop
    });
    let mut out = Out::default();
    station(|s| s.leave(&mut out));
    inject::send(out.strokes());
    if let Err(e) = looped { let _ = ready.try_send(Err(e)); }
}
fn begin(events: &mut Events, window: Win, elevated: bool) -> Result<()> {
    events.listen(EVENT_SYSTEM_DESKTOPSWITCH)?;
    if !elevated { events.listen(EVENT_SYSTEM_FOREGROUND)? } // with administrator rights no window is out of reach
    let higher = !elevated && higher_in_front() == Some(true);
    if unsafe { SetTimer(Some(window.h()), 1, BEAT_MS, None) } == 0 { return Err(Error::from_thread()) }
    let mut out = Out::default();
    let started = station(|s| { s.higher = higher; s.shared.beat_ms.store(now_ms(), Relaxed); s.start(&mut out) });
    inject::send(out.strokes());
    STATE_CHECK.look();
    started.unwrap_or_else(|| Err(E_UNEXPECTED.into()))
}

pub struct Hook { mail: Mailbox<HookMsg>, thread: Option<JoinHandle<()>> }
impl Hook {
    /// `sink` runs inside the callback: it may only post to mailboxes.
    /// `Cmd::Toggle` is special: the hook thread switches itself first, stores the result in `shared.enabled`, and only then tells the sink.
    /// So the shortcut works even when every other thread is stuck.
    pub fn start(rules: Rules, watch: bool, shared: &'static Shared, sink: impl Fn(Cmd) + Send + 'static) -> Result<Hook> {
        Hook::start_as(rules, watch, shared, launch::is_elevated(), sink)
    }
    fn start_as(rules: Rules, watch: bool, shared: &'static Shared, elevated: bool, sink: impl Fn(Cmd) + Send + 'static) -> Result<Hook> {
        let (tx, rx) = sync_channel(1);
        let thread = std::thread::Builder::new().name("keyboard".into()).spawn(move || thread(rules, watch, shared, elevated, Box::new(sink), tx))?;
        let mail = rx.recv_timeout(Duration::from_secs(5)).map_err(|_| Error::from(ERROR_TIMEOUT))??;
        Ok(Hook { mail, thread: Some(thread) })
    }
    /// False: the hook thread is gone.
    pub fn send(&self, m: HookMsg) -> bool { self.mail.post(m) }
}
impl Drop for Hook {
    /// Waits up to 1 s, so that afterwards the hook is gone and nothing of ours is still being sent.
    fn drop(&mut self) {
        self.mail.post(HookMsg::Quit);
        if let Some(t) = self.thread.take() { unsafe { WaitForSingleObject(HANDLE(t.as_raw_handle()), 1000); } }
    }
}

// ---- Windows' own hotkey for the on/off shortcut ----

const HOTKEY_ID: i32 = 1;
fn hotkey_mods(m: Mods) -> HOT_KEY_MODIFIERS {
    [(Mods::CMD, MOD_WIN), (Mods::CTRL, MOD_CONTROL), (Mods::OPT, MOD_ALT), (Mods::SHIFT, MOD_SHIFT)].into_iter().filter(|(ours, _)| m.has(*ours)).fold(MOD_NOREPEAT, |all, (_, theirs)| all | theirs)
}
/// `RegisterHotKey` on the calling thread, id 1. Stays registered while on as well: Windows can only fire it when our hook is dead.
pub fn register_toggle(w: Win, chord: Chord) -> bool {
    unregister_toggle(w); // or an earlier shortcut would stay registered next to this one
    unsafe { RegisterHotKey(Some(w.h()), HOTKEY_ID, hotkey_mods(chord.mods), chord.key.0 as u32) }.is_ok()
}
pub fn unregister_toggle(w: Win) { unsafe { let _ = UnregisterHotKey(Some(w.h()), HOTKEY_ID); } }

// ---- Sending ----

/// The Shift, Control and Option keys the user holds, one bit each.
///
/// A batch may lift Shift and press it again. Normally no key can come in between. But if Windows loses patience with the callback, or if the worker
/// sends the batch, the user may have let go of Shift by then, and it would stay down for good. So every batch is followed by a look at this.
#[derive(Default)]
struct Held(AtomicU8);
impl Held {
    const KEYS: [Vk; 6] = [vk::LSHIFT, vk::RSHIFT, vk::LCTRL, vk::RCTRL, vk::LALT, vk::RALT];
    fn set(&self, k: Vk, down: bool) {
        if let Some(i) = Self::KEYS.iter().position(|m| *m == k) { if down { self.0.fetch_or(1 << i, SeqCst) } else { self.0.fetch_and(!(1 << i), SeqCst) }; }
    }
    /// What has to follow the batch. A release that comes after this check also reaches Windows after the batch, so none is lost.
    fn after(&self, batch: &[Stroke]) -> ([Stroke; 8], usize) {
        let (mut out, mut n) = ([Stroke::Unit(0); 8], 0);
        let mut put = |vk, down| { out[n] = Stroke::Key { vk, down }; n += 1 };
        let (held, mut masked) = (self.0.load(SeqCst), false);
        for (i, k) in Self::KEYS.into_iter().enumerate() {
            let left_down = batch.iter().rev().find_map(|s| match *s { Stroke::Key { vk, down } if vk == k => Some(down), _ => None }) == Some(true);
            if !left_down || held & (1 << i) != 0 { continue }
            if matches!(k, vk::LALT | vk::RALT) && !std::mem::replace(&mut masked, true) { put(vk::MASK, true); put(vk::MASK, false) } // no menu
            put(k, false);
        }
        (out, n)
    }
}
/// False: Windows did not take the batch.
fn send(batch: &[Stroke], held: &Held) -> bool {
    if batch.is_empty() { return true }
    let taken = inject::send(batch);
    let (more, n) = held.after(batch);
    inject::send(&more[..n]);
    taken
}

struct Batch { strokes: [Stroke; MAX_STROKES], n: usize }
/// What the callback sends. If the event itself passes, our keys have to arrive before it, so they cannot wait for the worker.
/// False: Windows did not take them.
fn deliver(strokes: &[Stroke], verdict: Verdict) -> bool {
    if INJECT_ON_WORKER && verdict == Verdict::Swallow && !strokes.is_empty() {
        let mut b = Batch { strokes: [Stroke::Unit(0); MAX_STROKES], n: strokes.len() };
        b.strokes[..b.n].copy_from_slice(strokes);
        if here(|h| h.worker.as_ref().is_some_and(|w| w.try_send(b).is_ok())) == Some(true) { return true }
    }
    here(|h| send(strokes, &h.held)).unwrap_or(false)
}
fn start_worker(held: Arc<Held>) -> SyncSender<Batch> {
    let (tx, rx): (_, Receiver<Batch>) = sync_channel(64);
    std::thread::spawn(move || {
        unsafe { let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL); }
        for b in rx { send(&b.strokes[..b.n], &held); }
    });
    tx
}

// ---- Check for the first live run ----

/// The engine relies on `GetAsyncKeyState` showing, inside the callback, the state before the event and without the keys we hide (DESIGN 18, first row).
/// `examples/live.rs` switches this on to find out. It compares and counts; which keys were pressed cannot be read from it.
#[doc(hidden)]
pub static STATE_CHECK: StateCheck = StateCheck { on: AtomicBool::new(false), believed: [const { AtomicBool::new(false) }; 256], passed: Tally::new(), hidden: Tally::new() };
#[doc(hidden)]
pub struct StateCheck {
    on: AtomicBool,
    /// What Windows should say about each key, from everything the hook let through.
    believed: [AtomicBool; 256],
    pub passed: Tally, pub hidden: Tally,
}
#[doc(hidden)]
pub struct Tally { right: AtomicU32, wrong: AtomicU32 }
impl Tally {
    const fn new() -> Tally { Tally { right: AtomicU32::new(0), wrong: AtomicU32::new(0) } }
    /// None: too few keys to say. A few wrong ones are allowed: keys may bypass the hook before anybody can notice.
    pub fn verdict(&self) -> Option<bool> { let (r, w) = (self.right.load(Relaxed), self.wrong.load(Relaxed)); (r + w >= 20).then_some(w <= (r + w) / 20) }
}
impl StateCheck {
    /// Call it before `Hook::start`.
    pub fn switch_on(&self) { self.on.store(true, Relaxed) }
    fn real(k: u8) -> bool { unsafe { GetAsyncKeyState(k as i32) < 0 } }
    /// After a time in which keys may have bypassed the hook.
    fn look(&self) { if self.on.load(Relaxed) { for k in 0..=255u8 { self.believed[k as usize].store(Self::real(k), Relaxed) } } }
    /// Some(true): Windows' answer is the expected one. Pause and Print Screen do not come in pairs of down and up.
    fn before(&self, k: Vk) -> Option<bool> { (self.on.load(Relaxed) && !matches!(k.0, 0x13 | 0x2C)).then(|| Self::real(k.0) == self.believed[k.0 as usize].load(Relaxed)) }
    fn count(&self, hidden: bool, right: bool) { let t = if hidden { &self.hidden } else { &self.passed }; (if right { &t.right } else { &t.wrong }).fetch_add(1, Relaxed); }
    fn reached_windows(&self, ev: KeyEvent) { if self.on.load(Relaxed) { self.believed[ev.vk.0 as usize].store(ev.down, Relaxed) } }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mbw_core::cmd::SwitchOp;
    use mbw_core::config::{Config, DriverIntegration, TopRow};
    use mbw_core::context::{AppKind, Place};
    use mbw_core::driver::Driver;
    use std::collections::{BTreeSet, VecDeque};

    const X: Vk = Vk(b'X');
    fn shared(on: u32) -> &'static Shared { let s: &Shared = Box::leak(Box::default()); s.enabled.store(on, Relaxed); s }
    fn rules() -> Rules { Rules::new(&Config::default(), true, Driver::None, true) }
    fn with_driver() -> Rules { Rules::new(&Config::default(), true, Driver::MagicUtilities, true) }

    /// A pretend Windows: which keys it believes are down, which hooks it still calls, and what is in front.
    struct Pc { down: BTreeSet<Vk>, hooks: BTreeSet<isize>, mice: BTreeSet<isize>, button: bool, higher: bool, last: isize, refuse: bool, now: u32, uac: bool, place: Place, app: AppKind, focus: u64, overlay: bool, dragging: bool }
    impl Env for Pc {
        fn place(&mut self) -> Place { self.place } fn app(&mut self) -> AppKind { self.app } fn focus_id(&mut self) -> u64 { self.focus }
        fn sys_down(&self, k: Vk) -> bool { !self.uac && self.down.contains(&k) } // from another desktop Windows answers "up"
        fn caps_lock(&self) -> bool { false } fn overlay_active(&self) -> bool { self.overlay } fn quick_look_open(&self) -> bool { false } fn recording(&self) -> bool { false }
        fn refuses_clicks(&mut self) -> bool { self.higher } fn drag_distance(&self) -> (i32, i32) { (4, 4) } fn dragging(&mut self) -> bool { self.dragging } fn sheet(&mut self) -> bool { false }
    }
    impl Os for Pc {
        fn new_event(&mut self) {}
        fn tick(&self) -> u32 { self.now }
        fn hook(&mut self) -> Result<isize> { if self.refuse { return Err(E_FAIL.into()) } self.last += 1; self.hooks.insert(self.last); Ok(self.last) }
        fn hook_mouse(&mut self) -> Result<isize> { if self.refuse { return Err(E_FAIL.into()) } self.last += 1; self.mice.insert(self.last); Ok(self.last) }
        fn unhook(&mut self, h: isize) -> bool { self.hooks.remove(&h) || self.mice.remove(&h) }
        fn button_down(&self) -> bool { !self.uac && self.button }
    }
    #[derive(Clone, Copy, Debug)]
    enum Note { Msg(HookMsg), Front(bool), Desktop, Settle }
    /// The PC, the station, the user's fingers, and the part of the main thread that owns Windows' hotkey.
    struct Rig { s: Station<Pc>, fingers: BTreeSet<Vk>, admin: bool, mail: VecDeque<Note>, cmds: Vec<Cmd>, log: Vec<(Vk, bool)>, toggled_at: Option<u32>, lone: u32, used: bool, stall: Option<Vk>, /** µs, and the distance to the next key. */ us: u64, gap: u64, /** The real button. */ finger: bool, x: i32, /** Presses and releases that Windows saw: with a Control key? */ clicks: Vec<(bool, bool)> }
    impl Rig {
        fn new(on: u32, watch: bool) -> Rig { Rig::holding(on, watch, &[]) }
        /// These keys were already down when the thread started.
        fn holding(on: u32, watch: bool, keys: &[Vk]) -> Rig {
            let pc = Pc { down: keys.iter().copied().collect(), hooks: Default::default(), mice: Default::default(), button: false, higher: false, last: 0, refuse: false, now: 1000, uac: false, place: Place::Other, app: AppKind::Normal, focus: 1, overlay: false, dragging: false };
            let mut r = Rig { s: Station::new(rules(), watch, shared(on), pc), fingers: keys.iter().copied().collect(), admin: false, mail: Default::default(), cmds: vec![], log: vec![], toggled_at: None, lone: 0, used: true, stall: None, us: 0, gap: 10_000, finger: false, x: 0, clicks: vec![] };
            r.act(|s, o| s.start(o).unwrap()); r
        }
        fn blind(&self) -> bool { self.admin || self.s.os.uac || self.s.hook.is_none_or(|h| !self.s.os.hooks.contains(&h)) }
        fn on(&self) -> bool { self.s.shared.enabled.load(Relaxed) == 1 }
        /// What Windows does with an event that no hook stopped.
        fn windows(&mut self, k: Vk, down: bool) {
            self.log.push((k, down));
            let menu = matches!(k, vk::LWIN | vk::RWIN | vk::LALT | vk::RALT);
            if !down { if self.s.os.down.remove(&k) && menu && !self.used { self.lone += 1 } return }
            let fresh = self.s.os.down.insert(k);
            if fresh && menu { self.used = false } else if !menu && !matches!(k.0, 0xA0..=0xA3) { self.used = true }
            let has = |a, b| self.s.os.down.contains(&a) || self.s.os.down.contains(&b);
            if fresh && k == vk::ESC && !self.s.watch && has(vk::LCTRL, vk::RCTRL) && has(vk::LALT, vk::RALT) && has(vk::LWIN, vk::RWIN) && !has(vk::LSHIFT, vk::RSHIFT)
                && self.toggled_at.is_none_or(|t| self.s.os.now - t >= 300) { let on = !self.on(); self.mail.push_back(Note::Msg(HookMsg::Enable { on, by_hotkey: true })) }
        }
        fn emit(&mut self, o: &Out) {
            self.cmds.extend(o.cmds());
            if self.admin || self.s.os.uac { return } // Windows refuses them
            let mut stalled = false;
            for (i, s) in o.strokes().iter().enumerate() {
                if i == o.strokes().len() / 2 && let Some(k) = self.stall.take() { stalled = true; let b = std::mem::replace(&mut self.s.beaten, self.s.os.now); self.press(k, false); self.s.beaten = b } // Windows has lost patience and goes on with the next key
                match *s { Stroke::Key { vk, down } => self.windows(vk, down), Stroke::Button { down } => self.windows_button(down), Stroke::NumLock { .. } => {} _ => self.used = true }
            }
            let (more, n) = self.s.held.after(o.strokes());
            assert!(stalled || n == 0, "a held key must stay down: {:?}", &more[..n]);
            for s in &more[..n] { if let Stroke::Key { vk, down } = *s { self.windows(vk, down) } }
        }
        fn act(&mut self, f: impl FnOnce(&mut Station<Pc>, &mut Out)) { let mut o = Out::default(); f(&mut self.s, &mut o); self.s.settle(&mut o); self.emit(&o) }
        fn press(&mut self, k: Vk, down: bool) {
            if !down && !self.fingers.contains(&k) { return }
            // The beat first: a release that comes in the middle of it is older than this press, and Windows keeps the order.
            self.s.os.now += 10; self.us += self.gap; if self.s.os.now - self.s.beaten >= BEAT_MS { self.act(|s, o| s.beat(o)) }
            if down { self.fingers.insert(k); } else if !self.fingers.remove(&k) { return }
            if self.blind() { if !(self.s.os.uac && down) { self.windows(k, down) } return }
            let mut o = Out::default();
            let (scan, extended) = match k { vk::INSERT => (0x52, true), vk::NUM_LOCK => (0x45, true), _ => (0x2D, false) };
            let v = self.s.key(KeyEvent { vk: k, scan, extended, down, time_ms: self.s.os.now, at_us: self.us }, &mut o);
            self.emit(&o);
            if o.cmds().any(|c| matches!(c, Cmd::DisplaysOff | Cmd::Sleep)) { assert!(self.fingers.iter().all(|k| !matches!(k.0, 0x5B | 0x5C | 0xA0..=0xA5) && *k != vk::INSERT), "too early") }
            for c in o.cmds() { if c == Cmd::Toggle { let mut more = Out::default(); self.s.toggle(&mut more); self.emit(&more); self.toggled_at = Some(self.s.os.now) } }
            if v == Verdict::Pass { self.windows(k, down) }
            if self.s.unsettled() { self.mail.push_back(Note::Settle) }
        }
        fn windows_button(&mut self, down: bool) { self.s.os.button = down; self.clicks.push((down, self.s.os.down.contains(&vk::LCTRL) || self.s.os.down.contains(&vk::RCTRL))) }
        fn mouse_hooked(&self) -> bool { self.s.mouse.is_some_and(|h| self.s.os.mice.contains(&h)) }
        fn mouse(&mut self, ev: MouseEvent) {
            if let MouseEvent::Button { down, .. } = ev { self.finger = down }
            let mut o = Out::default();
            if !self.blind() && self.mouse_hooked() {
                let v = self.s.click(ev, &mut o); self.emit(&o);
                if self.s.unsettled() { self.mail.push_back(Note::Settle) }
                if v == Verdict::Swallow { return }
            }
            if let MouseEvent::Button { down, .. } = ev && !(self.s.os.uac && down) { self.windows_button(down) }
        }
        fn button(&mut self, down: bool) { self.mouse(MouseEvent::Button { down, x: self.x, y: 0 }) }
        fn click(&mut self) -> Vec<(bool, bool)> { self.clicks.clear(); self.button(true); self.pump(); self.button(false); self.pump(); self.clicks.clone() }
        /// Magic Utilities' key: Win+Tab or Ctrl+Alt+Tab at once.
        fn driver_key(&mut self, chord: &[Vk], down: bool) { for k in chord { self.press(*k, down); self.gap = 1000 } self.gap = 10_000 }
        fn pump(&mut self) {
            while let Some(n) = self.mail.pop_front() { match n {
                Note::Msg(m) => self.act(|s, o| s.message(m, o)),
                Note::Front(higher) => self.act(|s, o| s.foreground(higher, o)),
                Note::Desktop => self.act(|s, o| s.reinstall(true, o)),
                Note::Settle => self.act(|_, _| {}),
            } }
        }
        fn wait(&mut self, ms: u32) { let end = self.s.os.now + ms; while self.s.os.now < end { self.s.os.now = end.min(self.s.os.now + BEAT_MS); self.act(|s, o| s.beat(o)); self.pump() } }
        /// The hook thread gets no time for so long. What the fingers do in `f` goes past us, and the hooks are still there afterwards. No beat has come yet.
        fn stand_still(&mut self, ms: u32, f: impl FnOnce(&mut Rig)) {
            self.s.beaten = self.s.os.now; let (keys, mice) = (std::mem::take(&mut self.s.os.hooks), std::mem::take(&mut self.s.os.mice));
            f(self); (self.s.os.hooks, self.s.os.mice) = (keys, mice); self.s.os.now += ms;
        }
        fn front(&mut self, admin: bool) { self.admin = admin; self.mail.push_back(Note::Front(admin)) }
        fn uac(&mut self, on: bool) { self.s.os.uac = on; self.mail.push_back(Note::Desktop) }
        fn drop_hook(&mut self) { self.s.os.hooks.clear(); self.s.os.mice.clear() }
        fn tray(&mut self, on: bool) { self.mail.push_back(Note::Msg(HookMsg::Enable { on, by_hotkey: false })); self.pump() }
        fn keys(&mut self, s: &[(Vk, bool)]) { for (k, d) in s { self.press(*k, *d); self.pump() } }
        fn hold(&mut self, ks: &[Vk]) { for k in ks { self.press(*k, true); self.pump() } }
        fn let_go(&mut self) { for k in self.fingers.clone() { self.press(k, false); self.pump() } }
        /// One tap; gives what Windows saw.
        fn tap(&mut self, k: Vk) -> Vec<(Vk, bool)> { self.log.clear(); self.keys(&[(k, true), (k, false)]); self.log.clone() }
        fn is_clean(&self) -> bool { self.s.mouse.is_none() && self.s.os.mice.is_empty() && self.s.os.button == self.finger && self.s.os.down.is_empty() && !self.s.engine.hiding() && self.s.os.hooks.len() == (self.on() || self.s.watch) as usize && self.s.hook.is_some() == (self.on() || self.s.watch) }
    }
    const SHORTCUT: [Vk; 3] = [vk::LCTRL, vk::LALT, vk::LWIN];
    fn plain(k: Vk) -> Vec<(Vk, bool)> { vec![(k, true), (k, false)] }
    fn with_ctrl(k: Vk) -> Vec<(Vk, bool)> { vec![(vk::LCTRL, true), (k, true), (k, false), (vk::LCTRL, false)] }

    #[test] fn off_means_unhooked() {
        let mut r = Rig::new(1, false); assert!(r.is_clean() && r.s.hook.is_some());
        r.tray(false); assert!(r.is_clean() && r.s.hook.is_none() && !r.on());
        assert_eq!(r.tap(X), plain(X)); r.tray(true); assert!(r.is_clean() && r.on());
        let mut r = Rig::new(0, false); assert!(r.s.hook.is_none()); r.wait(100_000); assert!(r.s.hook.is_none());
        r.tray(true); r.hold(&[vk::LWIN]); assert_eq!(r.tap(X), with_ctrl(X));
    }
    #[test] fn switched_off_while_command_is_held() {
        let mut r = Rig::new(1, false); r.hold(&[vk::LWIN]); r.tray(false);
        assert!(!r.on() && r.s.hook.is_some(), "Windows never saw Command go down, so its release must be hidden as well");
        assert_eq!(r.tap(X), plain(X)); r.log.clear(); r.let_go(); assert!(r.log.is_empty()); assert!(r.is_clean() && r.s.hook.is_none());
        // The release is missed: half a minute later the hook goes anyway.
        let mut r = Rig::new(1, false); r.hold(&[vk::LWIN]); r.tray(false); r.drop_hook(); r.let_go(); r.wait(29_000); assert!(r.s.hook.is_some()); r.wait(2000); assert!(r.is_clean());
    }
    /// Sleep is asked for once the hand has let go. Whatever comes in between ends that, or the PC would go to sleep out of the blue: switched off, UAC, an
    /// administrator window, a new hook.
    #[test] fn a_waiting_sleep_ends_with_the_hook() {
        type Between = fn(&mut Rig); let between: [Between; 5] = [|_| {}, |r| { r.tray(false); r.tray(true) }, |r| { r.uac(true); r.pump(); r.uac(false); r.pump() }, |r| { r.front(true); r.pump(); r.front(false); r.pump() }, |r| { r.mail.push_back(Note::Msg(HookMsg::Blind)); r.pump() }];
        for (n, f) in between.iter().enumerate() {
            let mut r = Rig::new(1, false); r.s.engine.set_rules(with_driver()); r.hold(&[vk::LALT, vk::LWIN]); r.tap(vk::INSERT); f(&mut r); assert!(r.cmds.is_empty()); r.let_go(); r.tap(X); assert_eq!(r.cmds, if n == 0 { vec![Cmd::Sleep] } else { vec![] }, "{n}"); assert!(r.is_clean());
        }
        // Eject is still held while the app is switched off: the hook stays, or its repeats would be Insert.
        let mut r = Rig::new(1, false); r.s.engine.set_rules(with_driver()); r.hold(&[vk::INSERT]); r.tray(false); assert!(r.s.hook.is_some()); r.log.clear(); r.keys(&[(vk::INSERT, true)]); r.let_go(); assert!(r.log.is_empty() && r.is_clean()); assert_eq!(r.tap(vk::INSERT), plain(vk::INSERT)); assert_eq!(r.cmds, [Cmd::EjectDrives]);
    }
    /// Six taps with the modifiers held, with Windows' hotkey and without it.
    #[test] fn the_shortcut_toggles_every_time() {
        for on in [0, 1] { for watch in [false, true] { for pause in [0, 400, 5000] { for gap in [None, Some(vk::LWIN), Some(vk::LALT)] {
            let mut r = Rig::new(on, watch); let mut want = on == 1; r.hold(&SHORTCUT);
            for i in 0..6 {
                r.keys(&[(vk::ESC, true), (vk::ESC, true), (vk::ESC, false)]); want = !want;
                assert_eq!((r.on(), r.s.engine.enabled()), (want, want), "tap {i}, started {on}, watch {watch}, pause {pause}, {}", gap.is_some());
                if want { assert!(!r.s.os.down.contains(&vk::LWIN)); }
                r.wait(pause); if let Some(k) = gap { r.keys(&[(k, false), (k, true)]); r.wait(300) } // main's 300 ms rule (DESIGN 9.4) needs human speed
            }
            r.let_go(); assert!(r.is_clean(), "started {on}, watch {watch}, pause {pause}");
            if gap.is_none() { assert_eq!(r.lone, 0) } // with a gap the user really taps Alt or Win alone, and while off that opens a menu as always
        } } } }
    }
    #[test] fn modifiers_go_on_working_after_switching_on_by_shortcut() {
        for watch in [false, true] { let mut r = Rig::new(0, watch); r.hold(&SHORTCUT); r.tap(vk::ESC); r.keys(&[(vk::LCTRL, false), (vk::LALT, false)]); assert_eq!(r.tap(X), with_ctrl(X), "{watch}"); r.let_go(); assert!(r.is_clean()); }
    }
    /// The engine must learn of them, whichever way the hook comes back.
    #[test] fn keys_that_are_already_held_when_the_hook_comes() {
        let home = |r: &mut Rig| r.tap(Vk(b'A')).contains(&(vk::HOME, true));
        let mut r = Rig::holding(1, false, &[vk::LCTRL]); assert!(home(&mut r), "start");
        let mut r = Rig::new(0, false); r.hold(&[vk::LCTRL]); r.tray(true); assert!(home(&mut r), "tray");
        let mut r = Rig::new(0, false); r.s.os.refuse = true; r.tray(true); r.hold(&[vk::LCTRL]); r.s.os.refuse = false; r.wait(BEAT_MS); assert!(home(&mut r), "later");
        let mut r = Rig::new(1, false); r.drop_hook(); r.hold(&[vk::LCTRL]); r.wait(REHOOK_MS); assert!(home(&mut r), "dropped");
        // A Command from before is let go, in Windows as well.
        let mut a = Rig::holding(1, false, &[vk::LWIN]); let mut b = Rig::new(0, false); b.hold(&[vk::LWIN]); b.tray(true);
        for r in [&mut a, &mut b] { assert_eq!(r.tap(X), plain(X)); r.let_go(); assert!(r.is_clean()); assert_eq!(r.lone, 0); }
    }
    /// Releases will not reach us there, so nothing may stay believed, not even a Command key that Windows was shown. Windows sees that release itself.
    #[test] fn going_to_an_administrator_window_forgets_every_key() {
        let mut r = Rig::new(1, false); r.drop_hook(); r.hold(&[vk::LWIN]); r.front(true); r.pump(); assert!(!r.s.engine.command_held() && !r.s.engine.hiding());
        r.let_go(); assert!(r.s.os.down.is_empty()); r.front(false); r.pump(); assert_eq!(r.tap(X), plain(X)); r.wait(REHOOK_MS); assert!(r.is_clean());
    }
    #[test] fn a_dead_hook_and_the_hotkey() {
        let mut r = Rig::new(1, false); r.hold(&[vk::RWIN]); r.drop_hook(); r.let_go(); r.hold(&SHORTCUT); r.tap(vk::ESC); assert!(!r.on() && r.s.hook.is_none(), "no waiting for a release that was missed");
        let mut r = Rig::new(1, false); r.drop_hook(); r.hold(&SHORTCUT); r.tap(vk::ESC); assert!(!r.on()); r.let_go(); assert!(r.is_clean());
        assert_eq!(r.s.shared.dropped.load(Relaxed), 1);
    }
    #[test] fn a_dropped_hook_comes_back_within_a_minute() {
        let mut r = Rig::new(1, false); r.hold(&[vk::LWIN]); r.drop_hook(); r.keys(&[(vk::LWIN, false)]); assert!(r.s.engine.command_held());
        r.wait(REHOOK_MS); assert!(!r.blind() && !r.s.engine.command_held()); assert_eq!((r.s.shared.dropped.load(Relaxed), r.s.shared.rehooks.load(Relaxed)), (1, 1)); assert_eq!(r.tap(X), plain(X));
        // A healthy hook is replaced as well, and nothing that is held is forgotten.
        r.hold(&[vk::LWIN]); r.s.engine.set_rules(rules()); r.wait(100); let n = r.s.hook; for _ in 0..7 { r.press(vk::LWIN, true); r.wait(10_000); assert!(r.s.engine.command_held()) } assert_ne!(r.s.hook, n); assert_eq!(r.s.shared.dropped.load(Relaxed), 1); assert_eq!(r.tap(X), with_ctrl(X));
        r.let_go(); assert!(r.is_clean());
    }
    #[test] fn windows_refuses_a_hook_for_a_while() {
        let mut r = Rig::new(0, false); r.s.os.refuse = true; r.tray(true); assert!(r.on() && r.s.hook.is_none()); r.wait(250); assert!(r.s.hook.is_none());
        r.s.os.refuse = false; r.wait(250); assert!(r.is_clean());
        r.s.os.refuse = true; r.wait(REHOOK_MS); assert!(r.is_clean(), "the old hook stays"); let n = r.s.hook; r.s.os.refuse = false; r.wait(250); assert_ne!(r.s.hook, n); assert!(r.is_clean());
        let n = r.s.hook; r.s.os.refuse = true; r.mail.push_back(Note::Msg(HookMsg::Blind)); r.pump(); assert_eq!(r.s.hook, n); r.s.os.refuse = false; r.wait(BEAT_MS); assert_ne!(r.s.hook, n, "not only after a minute"); assert!(r.is_clean());
    }
    #[test] fn command_released_in_an_administrator_window() {
        let q = Vk(b'Q');
        let mut r = Rig::new(1, false); r.hold(&[vk::LWIN, q]); r.front(true); r.pump(); r.let_go(); r.front(false); r.pump(); r.cmds.clear(); assert_eq!(r.tap(q), plain(q)); assert!(r.cmds.is_empty());
        // Pressed there and still held on return: Windows' view is right.
        r.front(true); r.pump(); r.hold(&[vk::LWIN]); r.front(false); r.pump(); assert!(!r.s.os.down.contains(&vk::LWIN)); assert_eq!(r.tap(X), with_ctrl(X)); r.let_go(); assert!(r.is_clean());
        // Pressed and released there: Windows does with it what it likes, and we know nothing of it.
        r.front(true); r.pump(); r.keys(&plain(vk::LWIN)); r.front(false); r.pump(); assert_eq!(r.tap(X), plain(X));
    }
    #[test] fn command_released_during_uac_or_lock() {
        let mut r = Rig::new(1, false); r.hold(&[vk::LWIN, vk::LSHIFT]); r.uac(true); r.pump(); r.let_go(); r.uac(false); r.pump(); assert!(r.is_clean()); assert_eq!(r.tap(X), plain(X));
        // Unlock and resume are reported by the main thread.
        r.hold(&[vk::LWIN]); r.s.os.uac = true; r.let_go(); r.s.os.uac = false; r.mail.push_back(Note::Msg(HookMsg::Blind)); r.pump(); assert!(r.is_clean()); assert_eq!(r.tap(X), plain(X));
    }
    #[test] fn a_slow_callback_counts_as_missed_keys() {
        let mut r = Rig::new(1, false); r.hold(&[vk::LWIN]); r.s.missed = true; r.wait(250); assert!(!r.s.engine.command_held()); r.let_go(); assert!(r.is_clean());
    }
    /// The release of Command goes past a hook that Windows keeps. Before, every q that was typed after that ended a program.
    #[test] fn a_release_missed_while_the_thread_stood_still() {
        let q = Vk(b'Q');
        for beat_first in [false, true] {
            let new = || { let mut r = Rig::new(1, false); r.hold(&[vk::LWIN]); r.tap(X); r }; let first = |r: &mut Rig| if beat_first { r.act(|s, o| s.beat(o)); r.pump() };
            let mut r = new(); r.stand_still(GAP_MS, |r| r.let_go()); assert!(!r.blind() && r.s.engine.command_held()); first(&mut r);
            assert_eq!(r.tap(q), plain(q)); assert!(r.cmds.is_empty()); assert_eq!(r.click(), PLAIN); r.wait(1000); assert!(r.is_clean()); assert_eq!(r.s.shared.dropped.load(Relaxed), 0); assert!(r.s.shared.worst_gap_ms.load(Relaxed) >= GAP_MS);
            let mut r = new(); r.stand_still(GAP_MS, |r| r.let_go()); first(&mut r); assert_eq!(r.click(), PLAIN, "a click comes first"); r.wait(1000); assert!(r.is_clean());
            // Command is the first key after it: it counts, and the next beat does not take it away.
            let mut r = new(); r.stand_still(GAP_MS, |r| r.let_go()); first(&mut r); r.hold(&[vk::LWIN]); r.wait(BEAT_MS); assert_eq!(r.tap(X), with_ctrl(X)); r.let_go(); assert!(r.is_clean());
        }
        // The app switcher is open at that moment, and the on/off shortcut has no Command in it.
        let mut r = Rig::new(1, false); r.s.engine.set_rules(Rules { toggle: "ctrl+option+esc".parse().unwrap(), ..rules() }); r.hold(&[vk::LWIN, vk::GRAVE, vk::TAB]); r.stand_still(GAP_MS, |r| { r.let_go(); r.keys(&[(vk::LCTRL, true), (vk::LALT, true)]) }); r.press(vk::ESC, true); assert!(!r.on(), "the shortcut works at once");
        // Nothing happens to a Command key that is held in peace.
        let mut r = Rig::new(1, false); r.hold(&[vk::LWIN]); r.tap(X); r.wait(20_000); assert_eq!(r.tap(X), with_ctrl(X)); r.let_go(); assert!(r.is_clean()); assert_eq!(r.s.shared.rehooks.load(Relaxed), 0); assert!((BEAT_MS..GAP_MS).contains(&r.s.shared.worst_gap_ms.load(Relaxed)));
    }
    /// Select all, then take files out of the selection with cmd+click: after A the Command key does not repeat any more, and a plain click would lose the selection.
    #[test] fn command_held_for_a_long_time_with_the_mouse() {
        let mut r = Rig::new(1, false); r.hold(&[vk::LWIN]); r.tap(Vk(b'A')); for s in 1..=60 { r.wait(1000); if s % 2 == 0 { assert_eq!(r.click(), CTRL, "second {s}"); } else { r.mouse(MouseEvent::Wheel { delta: 120, horizontal: false }) } } r.let_go(); assert!(r.is_clean());
        // Its release is missed in a way that nobody notices. Without the mouse half a minute, with clicks 3 minutes.
        for clicks in [false, true] {
            let mut r = Rig::new(1, false); r.hold(&[vk::LWIN]); r.tap(Vk(b'A')); r.fingers.clear(); let mut s = 0;
            while r.s.engine.command_held() { r.wait(1000); s += 1; if clicks { r.click(); } assert!(s < 200) }
            assert_eq!(s, if clicks { 180 } else { 30 }); assert_eq!(r.click(), PLAIN); assert!(r.is_clean());
        }
    }
    /// `Engine::stale` counts from the last key, and right after a `resync` there was none.
    #[test] fn a_release_missed_right_after_switching_on() {
        let mut r = Rig::new(0, false); r.hold(&SHORTCUT); r.hold(&[vk::ESC]); assert!(r.on() && r.s.engine.command_held());
        r.drop_hook(); r.fingers.clear(); r.s.os.down.clear(); // the keyboard dropped out without a word
        r.wait(29_000); assert!(r.s.engine.command_held()); r.wait(2000); assert!(!r.s.engine.command_held()); assert!(r.is_clean());
    }
    #[test] fn new_rules_while_off() {
        let mut r = Rig::new(0, false); let rules = rules(); let send = |r: &mut Rig, watch| { r.mail.push_back(Note::Msg(HookMsg::Rules { rules, watch })); r.pump() };
        send(&mut r, true); assert!(r.is_clean() && r.s.hook.is_some()); assert_eq!(r.tap(X), plain(X)); send(&mut r, false); assert!(r.is_clean() && r.s.hook.is_none());
    }

    // ---- The mouse hook ----

    const CTRL: [(bool, bool); 2] = [(true, true), (false, true)];
    const PLAIN: [(bool, bool); 2] = [(true, false), (false, false)];
    #[test] fn the_mouse_hook_comes_and_goes_with_command() {
        let mut r = Rig::new(1, false); assert!(!r.mouse_hooked()); assert_eq!(r.click(), PLAIN);
        for k in [vk::LWIN, vk::RWIN] { r.hold(&[k]); assert!(r.mouse_hooked()); assert_eq!(r.click(), CTRL); assert_eq!(r.tap(X), with_ctrl(X)); r.let_go(); assert!(r.is_clean()); }
        r.hold(&[vk::LSHIFT, vk::LCTRL, vk::LALT]); assert!(!r.mouse_hooked()); r.let_go();
        // Released before the button: the hook waits for it.
        r.hold(&[vk::LWIN]); r.button(true); r.let_go(); assert!(r.mouse_hooked()); r.wait(100_000); assert!(r.mouse_hooked() && r.s.os.button); r.clicks.clear(); r.button(false); r.pump(); assert_eq!(r.clicks, [(false, true)]); assert!(r.is_clean());
        // Switched off in settings, also while Command is held.
        r.hold(&[vk::LWIN]); let mut no = rules(); no.mouse = false; r.mail.push_back(Note::Msg(HookMsg::Rules { rules: no, watch: false })); r.pump(); assert!(!r.mouse_hooked()); assert_eq!(r.click(), PLAIN); r.let_go(); assert!(r.is_clean());
        // Never while the app is off, not even when the keyboard hook stays.
        let mut r = Rig::new(0, true); r.hold(&[vk::LWIN]); assert!(!r.mouse_hooked()); assert_eq!(r.click(), PLAIN); r.let_go(); assert!(r.is_clean());
    }
    #[test] fn switched_on_in_an_administrator_window_a_click_elsewhere_is_plain() {
        let mut r = Rig::new(0, false); r.front(true); r.pump(); r.hold(&SHORTCUT); r.tap(vk::ESC); r.let_go(); assert!(r.on() && r.s.higher && r.s.engine.command_held(), "Windows did not show us the release");
        assert!(!r.mouse_hooked()); assert_eq!(r.click(), PLAIN); r.front(false); r.pump(); assert!(!r.s.engine.command_held()); r.wait(REHOOK_MS); assert!(r.is_clean());
        r.hold(&[vk::LWIN]); assert_eq!(r.click(), CTRL); r.let_go(); assert!(r.is_clean());
    }
    #[test] fn a_drivers_key_is_no_command_for_the_mouse() {
        let mut r = Rig::new(1, false); r.mail.push_back(Note::Msg(HookMsg::Rules { rules: with_driver(), watch: false })); r.pump(); r.log.clear();
        r.driver_key(&[vk::LWIN, vk::TAB], true); r.pump(); assert!(!r.mouse_hooked() && !r.s.engine.command_held()); assert_eq!(r.log, [(vk::LWIN, true), (vk::TAB, true), (vk::TAB, false), (vk::LWIN, false)]); assert_eq!(r.click(), PLAIN);
        r.driver_key(&[vk::LWIN, vk::TAB], false); r.pump(); assert!(r.is_clean() && r.cmds.is_empty()); assert_eq!(r.lone, 0);
    }
    #[test] fn a_click_in_the_middle_of_everything() {
        for what in 0..6 {
            let mut r = Rig::new(1, false); r.hold(&[vk::LWIN]); r.button(true); r.pump(); assert!(r.s.engine.clicking()); r.clicks.clear();
            match what { 0 => r.tray(false), 1 => r.uac(true), 2 => r.front(true), 3 => r.mail.push_back(Note::Msg(HookMsg::Blind)), 4 => { r.hold(&[vk::LCTRL, vk::LALT]); r.tap(vk::ESC); } _ => r.s.missed = true }
            r.pump(); if what == 5 { r.wait(BEAT_MS) }
            assert!(!r.mouse_hooked() && !r.s.engine.clicking(), "{what}"); r.button(false); assert!(!r.s.os.button);
            match what { 1 => r.uac(false), 2 => r.front(false), _ => {} }
            r.pump(); r.let_go(); r.wait(REHOOK_MS); assert!(r.is_clean(), "{what}");
        }
        let mut r = Rig::new(1, false); r.hold(&[vk::LWIN]); r.s.leave(&mut Out::default()); assert!(r.s.os.hooks.is_empty() && r.s.os.mice.is_empty(), "the thread ends");
        // Windows dropped both hooks without a word, and the release went by.
        let mut r = Rig::new(1, false); r.hold(&[vk::LWIN]); r.button(true); r.drop_hook(); r.button(false); r.wait(BEAT_MS); assert!(!r.s.engine.clicking()); r.let_go(); r.wait(REHOOK_MS); assert!(r.is_clean());
        // Only the mouse hook: plain clicks until Command is pressed again.
        r.hold(&[vk::LWIN]); r.s.os.mice.clear(); assert_eq!(r.click(), PLAIN); r.let_go(); r.hold(&[vk::LWIN]); assert_eq!(r.click(), CTRL); r.let_go(); assert!(r.is_clean());
        // Windows refuses it for a while.
        r.s.os.refuse = true; r.hold(&[vk::LWIN]); assert_eq!(r.click(), PLAIN); r.s.os.refuse = false; r.wait(BEAT_MS); assert_eq!(r.click(), CTRL); r.let_go(); assert!(r.is_clean());
    }
    #[test] fn what_the_mouse_hook_hears() {
        let m = |data: u32, flags, extra| MSLLHOOKSTRUCT { pt: POINT { x: -5, y: 7 }, mouseData: data, flags, time: 0, dwExtraInfo: extra };
        assert_eq!(by_hand(WM_LBUTTONDOWN, &m(0, 0, 0)), Some(MouseEvent::Button { down: true, x: -5, y: 7 })); assert_eq!(by_hand(WM_LBUTTONUP, &m(0, 0, 0)), Some(MouseEvent::Button { down: false, x: -5, y: 7 }));
        assert_eq!(by_hand(WM_MOUSEMOVE, &m(0, 0, 0)), Some(MouseEvent::Move { x: -5, y: 7 }));
        for (up, delta) in [(0xFF88_0000, -120), (0x0078_0000, 120), (0xFFFF_0000, -1)] { assert_eq!(by_hand(WM_MOUSEWHEEL, &m(up, 0, 0)), Some(MouseEvent::Wheel { delta, horizontal: false })); assert_eq!(by_hand(WM_MOUSEHWHEEL, &m(up, 0, 0)), Some(MouseEvent::Wheel { delta, horizontal: true })); }
        for other in [WM_RBUTTONDOWN, WM_RBUTTONUP, WM_MBUTTONDOWN, WM_XBUTTONDOWN] { assert_eq!(by_hand(other, &m(0, 0, 0)), None); }
        for sent in [m(0, LLMHF_INJECTED, 0), m(0, LLMHF_LOWER_IL_INJECTED, 0), m(0, 0, inject::TAG)] { for msg in [WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL] { assert_eq!(by_hand(msg, &sent), None, "from a program"); } }
    }
    /// In tests nothing can be sent. Then the real click must go through, or it would be lost and the button could stay down.
    #[test] fn a_click_that_cannot_be_sent_stays_plain() {
        on_a_hook_thread(rules(), |_| {
            press(vk::LWIN, true); assert_eq!(super::station(|s| s.engine.wants_mouse()), Some(true));
            for ev in [MouseEvent::Button { down: true, x: 0, y: 0 }, MouseEvent::Button { down: false, x: 0, y: 0 }, MouseEvent::Wheel { delta: 120, horizontal: false }] { assert_eq!(clicked(ev), Verdict::Pass); assert_eq!(super::station(|s| s.engine.clicking()), Some(false)); }
        });
    }

    // ---- The two callbacks, called by the test instead of by Windows. There is no hook, and nothing is sent ----

    /// Like the hook thread, with the real answers of Windows. No window of the user counts as one that refuses clicks.
    fn on_a_hook_thread(rules: Rules, test: impl FnOnce(&std::sync::mpsc::Receiver<Cmd>) + Send + 'static) {
        std::thread::spawn(move || {
            let mut station = Station::new(rules, false, shared(1), Probe::over_our_own_window()); station.hook = Some(0); let held = station.held.clone(); let (tx, rx) = std::sync::mpsc::channel();
            HERE.with(|h| assert!(h.set(Here { worker: None, station: RefCell::new(station), held, sink: Box::new(move |c| { let _ = tx.send(c); }), window: Win(0) }).is_ok()));
            test(&rx)
        }).join().unwrap()
    }
    /// These threads have no timer, and the PC may be busy.
    fn beat() { super::station(|s| s.beaten = s.os.tick()); }
    fn key_data(k: Vk, down: bool) -> KBDLLHOOKSTRUCT { KBDLLHOOKSTRUCT { vkCode: k.0 as u32, scanCode: 0x7E, flags: if down { KBDLLHOOKSTRUCT_FLAGS(0) } else { LLKHF_UP }, time: 5000, dwExtraInfo: 0 } }
    fn mouse_data(x: i32) -> MSLLHOOKSTRUCT { MSLLHOOKSTRUCT { pt: POINT { x, y: 0 }, mouseData: 0, flags: 0, time: 5000, dwExtraInfo: 0 } }
    /// True: Windows is told to forget the event.
    fn key_at(at: Instant, k: Vk, down: bool) -> bool { beat(); let d = key_data(k, down); unsafe { super::key(at, HC_ACTION as i32, WPARAM(0), LPARAM(&raw const d as isize)).0 == 1 } }
    fn mouse_at(at: Instant, msg: u32, x: i32) -> bool { beat(); let d = mouse_data(x); unsafe { super::mouse(at, HC_ACTION as i32, WPARAM(msg as usize), LPARAM(&raw const d as isize)).0 == 1 } }
    fn press(k: Vk, down: bool) -> bool { beat(); let d = key_data(k, down); unsafe { callback(HC_ACTION as i32, WPARAM(0), LPARAM(&raw const d as isize)).0 == 1 } }
    fn button(msg: u32, x: i32) -> bool { beat(); let d = mouse_data(x); unsafe { mouse_callback(HC_ACTION as i32, WPARAM(msg as usize), LPARAM(&raw const d as isize)).0 == 1 } }

    #[test] fn what_the_keyboard_hook_hears() {
        let now = Instant::now(); let first = key_event(&key_data(X, true), now).unwrap(); assert_eq!((first.vk, first.scan, first.extended, first.down, first.time_ms), (X, 0x7E, false, true, 5000));
        for us in [300, 1400, 9000] { assert_eq!(key_event(&key_data(X, true), now + Duration::from_micros(us)).unwrap().at_us - first.at_us, us); }
        let up = key_event(&KBDLLHOOKSTRUCT { flags: LLKHF_UP | LLKHF_EXTENDED, ..key_data(X, true) }, now).unwrap(); assert!(!up.down && up.extended);
        assert_eq!(key_event(&KBDLLHOOKSTRUCT { vkCode: 256, ..key_data(X, true) }, now), None);
    }
    /// The time of the callback reaches the engine, or a quick hand on cmd+Tab would open Task View.
    #[test] fn the_callback_tells_a_driver_from_a_hand() {
        for (us, hand) in [(1000, false), (9000, true)] { on_a_hook_thread(with_driver(), move |cmds| {
            inject::PRETEND.set(true); let t = Instant::now(); assert!(key_at(t, vk::LWIN, true) && key_at(t + Duration::from_micros(us), vk::TAB, true));
            assert_eq!(super::station(|s| s.engine.command_held()), Some(hand), "{us}"); assert_eq!(cmds.try_iter().count(), hand as usize, "{us}: the app switcher");
        }) }
        // Through the function that Windows calls, with its own look at the clock.
        on_a_hook_thread(with_driver(), |cmds| { inject::PRETEND.set(true); press(vk::LWIN, true); std::thread::sleep(Duration::from_millis(12)); press(vk::TAB, true); assert_eq!(cmds.try_iter().count(), 1); });
    }
    /// The app switcher was open while the thread stood still, and the first thing after it is a click. The panel must hear that it is over.
    #[test] fn a_click_after_a_pause_closes_the_switcher() {
        on_a_hook_thread(rules(), |cmds| {
            inject::PRETEND.set(true); assert!(press(vk::LWIN, true) && press(vk::TAB, true)); assert_eq!(cmds.try_iter().count(), 1);
            super::station(|s| s.beaten = s.os.tick().wrapping_sub(GAP_MS)); let d = mouse_data(0); unsafe { assert_eq!(mouse_callback(HC_ACTION as i32, WPARAM(WM_LBUTTONDOWN as usize), LPARAM(&raw const d as isize)).0, 0) };
            assert_eq!(cmds.try_iter().collect::<Vec<_>>(), [Cmd::Switch(SwitchOp::Cancel)]); assert_eq!(super::station(|s| s.engine.command_held()), Some(false));
        });
    }
    #[test] fn what_the_callbacks_answer() {
        on_a_hook_thread(rules(), |_| {
            inject::PRETEND.set(true); assert!(!press(X, true) && !press(X, false)); assert!(!button(WM_LBUTTONDOWN, 0) && !button(WM_LBUTTONUP, 0));
            assert!(press(vk::LWIN, true) && press(X, true)); assert!(button(WM_LBUTTONDOWN, 0) && !button(WM_MOUSEMOVE, 1) && button(WM_LBUTTONUP, 1) && button(WM_MOUSEWHEEL, 0)); assert!(!button(WM_RBUTTONDOWN, 0));
            let d = MSLLHOOKSTRUCT { dwExtraInfo: inject::TAG, ..mouse_data(0) }; unsafe { assert_eq!(mouse_callback(HC_ACTION as i32, WPARAM(WM_LBUTTONDOWN as usize), LPARAM(&raw const d as isize)).0, 0, "our own"); }
            let d = KBDLLHOOKSTRUCT { dwExtraInfo: inject::TAG, ..key_data(X, true) }; unsafe { assert_eq!(callback(HC_ACTION as i32, WPARAM(0), LPARAM(&raw const d as isize)).0, 0, "our own"); }
            assert!(press(X, false) && press(vk::LWIN, false)); assert_eq!(super::station(|s| s.engine.hiding()), Some(false));
        });
    }
    /// Eject and Clear on the way through the callback, and what of ours comes back: Insert for a terminal passes, and the second press of Num Lock is seen by nobody.
    #[test] fn eject_clear_and_our_own_insert() {
        on_a_hook_thread(with_driver(), |cmds| {
            inject::PRETEND.set(true); let event = |k: Vk, scan, flags, tag| { beat(); let d = KBDLLHOOKSTRUCT { vkCode: k.0 as u32, scanCode: scan, flags, time: 5000, dwExtraInfo: tag }; unsafe { callback(HC_ACTION as i32, WPARAM(0), LPARAM(&raw const d as isize)).0 == 1 } };
            let up = LLKHF_UP | LLKHF_EXTENDED;
            for tag in [inject::TAG, 0] { for flags in [LLKHF_EXTENDED, up] { assert!(!event(vk::INSERT, 0x52, flags | LLKHF_INJECTED, tag), "sent by us, or by another program"); } } assert_eq!(cmds.try_iter().count(), 0);
            assert!(event(vk::INSERT, 0x52, LLKHF_EXTENDED, 0) && event(vk::INSERT, 0x52, LLKHF_EXTENDED, 0) && event(vk::INSERT, 0x52, up, 0)); assert_eq!(cmds.try_iter().collect::<Vec<_>>(), [Cmd::EjectDrives]);
            assert!(event(vk::INSERT, 0x52, KBDLLHOOKSTRUCT_FLAGS(0), 0) && event(vk::INSERT, 0x52, LLKHF_UP, 0), "0 on the number pad"); assert_eq!(cmds.try_iter().count(), 0);
            for flags in [LLKHF_EXTENDED, up] { assert!(event(vk::NUM_LOCK, 0x45, flags, 0)); assert!(event(vk::NUM_LOCK, 0x45, flags | LLKHF_INJECTED, inject::HIDDEN)); assert!(!event(vk::NUM_LOCK, 0x45, flags | LLKHF_INJECTED, 0), "a program may switch Num Lock"); }
            assert_eq!(super::station(|s| s.engine.hiding()), Some(false));
        });
    }
    /// A slow answer to the mouse counts as well, because keys wait for the same thread.
    #[test] fn a_slow_callback_is_reported() {
        on_a_hook_thread(rules(), |_| {
            let missed = || super::station(|s| std::mem::take(&mut s.missed)).unwrap(); let (now, long_ago) = (Instant::now(), Instant::now() - SLOW);
            key_at(now, X, true); mouse_at(now, WM_MOUSEMOVE, 0); assert!(!missed()); key_at(long_ago, X, true); assert!(missed()); mouse_at(long_ago, WM_MOUSEMOVE, 0); assert!(missed());
        });
    }

    /// Small and repeatable; the number of the failing run is enough to see it again.
    struct Dice(u64);
    impl Dice { fn roll(&mut self, n: usize) -> usize { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; (self.0 >> 20) as usize % n } }
    fn any_rules(d: &mut Dice) -> Rules {
        let c = Config { driver_integration: [DriverIntegration::Auto, DriverIntegration::MagicUtilities, DriverIntegration::Off][d.roll(3)], top_row: [TopRow::Media, TopRow::Function][d.roll(2)], command_mouse: d.roll(5) != 0, insert_is_eject: d.roll(8) != 0, ..Default::default() };
        Rules::new(&c, d.roll(9) != 0, [Driver::None, Driver::KeyMagic2, Driver::MagicUtilities][d.roll(3)], true)
    }
    /// Random typing and clicking while everything goes wrong that DESIGN 9.2 lists, with messages that arrive late. In the end nothing may be stuck.
    #[test] fn nothing_stays_down_whatever_happens() {
        const KEYS: [Vk; 23] = [vk::INSERT, vk::INSERT, vk::NUM_LOCK, vk::LWIN, vk::RWIN, vk::LCTRL, vk::RCTRL, vk::LALT, vk::RALT, vk::LSHIFT, vk::RSHIFT, vk::ESC, vk::ESC, vk::TAB, vk::SPACE, vk::LEFT, vk::BACK, vk::F3, vk::F4, Vk(b'C'), Vk(b'W'), Vk(b'K'), Vk(b'4')];
        for seed in 1..=20_000u64 {
            let mut d = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15)); let mut r = Rig::new(d.roll(2) as u32, d.roll(4) == 0);
            for _ in 0..60 {
                match d.roll(60) {
                    0 | 1 => { let a = !r.admin; r.front(a) }
                    2 | 3 => { let on = !r.s.os.uac; r.uac(on) }
                    4 => r.drop_hook(),
                    5 | 6 => { let on = !r.on(); r.tray(on) }
                    7 => { let watch = d.roll(2) == 0; r.mail.push_back(Note::Msg(HookMsg::Rules { rules: any_rules(&mut d), watch })) }
                    8 => r.mail.push_back(Note::Msg(HookMsg::Blind)),
                    9 => r.s.missed = true,
                    10 | 11 => { let ms = [250, 1000, 31_000, 61_000][d.roll(4)]; r.wait(ms) }
                    12 => r.s.os.refuse ^= true,
                    13 => { r.s.os.focus += 1; r.s.os.app = [AppKind::Normal, AppKind::WindowsTerminal, AppKind::Explorer][d.roll(3)]; r.s.os.place = [Place::Other, Place::Items, Place::ClassicEdit][d.roll(3)] }
                    14 => r.s.os.overlay ^= true,
                    18 => r.stall = Some(KEYS[d.roll(KEYS.len())]),
                    19..=22 => { let down = !r.finger; r.button(down) }
                    23 => { let x = [1, -1, 6, 90][d.roll(4)]; r.x += x; r.mouse(MouseEvent::Move { x: r.x, y: 0 }) }
                    24 => r.mouse(MouseEvent::Wheel { delta: 120, horizontal: false }),
                    25 => if d.roll(2) == 0 { r.s.os.higher ^= true } else { r.s.os.dragging ^= true },
                    26..=28 => { let chord: &[Vk] = if d.roll(2) == 0 { &[vk::LWIN, vk::TAB] } else { &[vk::LCTRL, vk::LALT, vk::TAB] }; r.driver_key(chord, true); if d.roll(3) != 0 { r.pump(); r.driver_key(chord, false) } }
                    29 | 30 => {
                        let keys = [0; 2].map(|_| KEYS[d.roll(KEYS.len())]); let down = d.roll(3) == 0; r.stand_still(GAP_MS, |r| for k in keys { r.press(k, down) });
                        r.press(X, true); r.press(X, false); assert!(r.blind() || r.s.higher || !r.s.engine.command_held() || r.fingers.contains(&vk::LWIN) || r.fingers.contains(&vk::RWIN), "run {seed}: Command is believed to be held");
                    }
                    15..=17 if !r.admin && !r.s.os.uac => { r.hold(&SHORTCUT); r.tap(vk::ESC); }
                    n => r.press(KEYS[d.roll(KEYS.len())], n % 2 == 0),
                }
                assert!(!r.s.os.button || r.finger, "run {seed}: Windows believes the button is down");
                if d.roll(10) != 0 { r.pump(); assert!(r.s.mouse.is_none() || r.s.hook.is_some() && !r.s.higher, "run {seed}: nobody would tell us that Command is released") }
            }
            if r.admin { r.front(false) }
            if r.s.os.uac { r.uac(false) }
            (r.s.os.refuse, r.s.os.overlay, r.s.os.higher, r.s.os.app, r.s.os.place) = (false, false, false, AppKind::Normal, Place::Other);
            r.pump(); if r.finger { r.button(false) } r.pump(); r.let_go(); r.wait(REHOOK_MS); r.wait(BEAT_MS);
            assert!(r.is_clean(), "run {seed}: {} keys down, hiding {}, hooks {}, on {}", r.s.os.down.len(), r.s.engine.hiding(), r.s.os.hooks.len(), r.on());
            assert_eq!(r.on(), r.s.engine.enabled(), "run {seed}");
            r.tap(X); assert_eq!(r.tap(X), plain(X), "run {seed}"); assert_eq!(r.click(), PLAIN, "run {seed}"); // the first one may complete a waiting accent
            let on = r.on(); r.wait(1000); r.hold(&SHORTCUT); r.tap(vk::ESC); r.let_go(); assert_eq!(r.on(), !on, "run {seed}: the shortcut works"); assert!(r.is_clean(), "run {seed}");
        }
    }

    // ---- The real thread, without a hook: `Probe::hook` refuses in tests ----

    #[test] fn the_thread_starts_beats_and_stops() {
        let s = shared(0); let t = now_ms(); let h = Hook::start_as(rules(), false, s, true, |_| {}).unwrap();
        assert!(s.beat_ms.load(Relaxed) >= t); let first = s.beat_ms.load(Relaxed);
        for m in [HookMsg::Blind, HookMsg::Rules { rules: rules(), watch: false }, HookMsg::Enable { on: false, by_hotkey: false }] { assert!(h.send(m)); }
        std::thread::sleep(Duration::from_millis(700)); assert!(s.beat_ms.load(Relaxed) >= first + 400);
        let mail = h.mail.clone(); drop(h); assert!(!mail.post(HookMsg::Blind)); let last = s.beat_ms.load(Relaxed); std::thread::sleep(Duration::from_millis(400)); assert_eq!(s.beat_ms.load(Relaxed), last);
    }
    #[test] fn a_refused_hook_is_an_error_at_the_start() {
        assert!(Hook::start_as(rules(), false, shared(1), true, |_| {}).is_err()); assert!(Hook::start_as(rules(), true, shared(0), true, |_| {}).is_err());
    }
    #[test] fn hotkey() {
        assert_eq!(hotkey_mods(Mods::CMD.or(Mods::CTRL).or(Mods::OPT)), MOD_WIN | MOD_CONTROL | MOD_ALT | MOD_NOREPEAT); assert_eq!(hotkey_mods(Mods::SHIFT), MOD_SHIFT | MOD_NOREPEAT);
        // For a moment, with a key that no keyboard here has. F20 to F24, so that two test runs at the same time rarely meet.
        let (a, b) = (window(), window()); let far = Chord { mods: Mods(15), key: Vk(vk::F24.0 - (std::process::id() / 4 % 5) as u8) };
        assert!(register_toggle(a, far)); assert!(register_toggle(a, far), "again is fine"); assert!(!register_toggle(b, far), "taken");
        unregister_toggle(a); assert!(register_toggle(b, far)); unregister_toggle(b);
    }
    fn window() -> Win { pump::window(WS_EX_TOOLWINDOW, WS_POPUP, "test").unwrap() }

    #[test] fn a_modifier_released_while_its_batch_is_on_the_way() {
        let mut r = Rig::new(1, false); r.hold(&[vk::LSHIFT, vk::LWIN]); r.stall = Some(vk::LSHIFT); r.tap(Vk(b'Z')); assert!(r.s.os.down.is_empty()); r.let_go(); assert!(r.is_clean());
        // Without a stall nothing is added, also for a Shift that was pressed while the hook was away.
        let mut r = Rig::new(0, false); r.hold(&[vk::LSHIFT]); r.tray(true); r.hold(&[vk::LWIN]); r.tap(Vk(b'Z')); assert!(r.s.os.down.contains(&vk::LSHIFT)); r.let_go(); assert!(r.is_clean());
        let key = |vk, down| Stroke::Key { vk, down }; let held = Held::default(); let run = |s: &[Stroke]| { let (o, n) = held.after(s); o[..n].to_vec() };
        assert_eq!(run(&[Stroke::Unit(65), key(vk::LCTRL, true), key(vk::LCTRL, false), key(X, true)]), []);
        let both = [key(vk::LALT, false), key(vk::RALT, false), key(vk::LALT, true), key(vk::RALT, true)]; let up = [key(vk::MASK, true), key(vk::MASK, false), key(vk::LALT, false), key(vk::RALT, false)];
        assert_eq!(run(&both), up); held.set(vk::LALT, true); held.set(X, true); assert_eq!(run(&both), [up[0], up[1], up[3]]); held.set(vk::LALT, false); assert_eq!(run(&both), up);
    }
    #[test] fn the_state_check() {
        let c = StateCheck { on: AtomicBool::new(false), believed: [const { AtomicBool::new(false) }; 256], passed: Tally::new(), hidden: Tally::new() };
        assert_eq!(c.before(X), None); c.switch_on(); assert_eq!((c.before(Vk(0x13)), c.passed.verdict()), (None, None));
        for i in 0..40 { c.count(false, true); c.count(true, i % 2 == 0) } assert_eq!((c.passed.verdict(), c.hidden.verdict()), (Some(true), Some(false)));
        c.count(false, false); assert_eq!(c.passed.verdict(), Some(true));
    }
}
