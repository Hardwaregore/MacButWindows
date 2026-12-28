//! Key and mouse events in, keys to send and commands out. Pure and allocation-free.
//!
//! What must always hold (each has a test):
//! 1. The key-up of a key that Windows saw go down always reaches Windows.
//! 2. Everything we send in one step is balanced: nothing we pressed stays down. The one exception is a mouse button that the user holds down himself.
//! 3. Windows never sees Command, and never sees a lone Alt or Win tap it could open a menu for.
//! 4. A modifier the user holds, and that we lifted for a shortcut, is down again afterwards.
//! 5. The on/off shortcut works in every state.
//! 6. After a time in which keys bypassed us, Command is never believed to be held when it is not.
//! 7. The modifiers in a driver's chord are never taken for the user's.
//! 8. Clear never changes Num Lock, and no program hears of it.
//! 9. Displays off and sleep are asked for only when nothing of their shortcut is held any more.
use crate::cmd::{Cmd, OverlayKey, QuickLookOp, SwitchOp};
use crate::config::OptionChars;
use crate::context::{AppKind, Env, Place};
use crate::driver::DriverChords;
use crate::key::{Chord, KeyEvent, Mods, Vk, vk};
use crate::mouse::{Mouse, MouseEvent};
use crate::optkeys::{OptKeys, Typed};
use crate::rules::{self, A, Act, C, Combo, Hit, Rules, S, W};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict { Pass, Swallow }
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stroke { Key { vk: Vk, down: bool }, /** Typed character, sent as down and up. */ Unit(u16), /** The main mouse button, where the pointer is. */ Button { down: bool }, Wheel { delta: i16, horizontal: bool },
    /// The Num Lock key, for Windows' own note about it. Our hook hides this event from everybody.
    NumLock { down: bool },
}

pub const MAX_STROKES: usize = 48;
/// Result of one step. Send `strokes` in one `SendInput` call, then hand out `cmds`.
pub struct Out { strokes: [Stroke; MAX_STROKES], n: usize, /** Two from `resync`, which can come right before a key, and two from the key. */ cmds: [Option<Cmd>; 4] }
impl Default for Out { fn default() -> Self { Out { strokes: [Stroke::Unit(0); MAX_STROKES], n: 0, cmds: [None; 4] } } }
impl Out {
    pub fn strokes(&self) -> &[Stroke] { &self.strokes[..self.n] }
    pub fn cmds(&self) -> impl Iterator<Item = Cmd> + '_ { self.cmds.iter().flatten().copied() }
    fn put(&mut self, s: Stroke) { debug_assert!(self.n < MAX_STROKES); if self.n < MAX_STROKES { self.strokes[self.n] = s; self.n += 1; } }
    fn key(&mut self, vk: Vk, down: bool) { self.put(Stroke::Key { vk, down }) }
    fn cmd(&mut self, c: Cmd) { if let Some(s) = self.cmds.iter_mut().find(|s| s.is_none()) { *s = Some(c) } }
}

#[derive(Clone, Copy, PartialEq)]
enum Held {
    Up,
    /// Windows saw it go down.
    Passed,
    /// We hid it.
    Hidden,
    /// We hid it and repeat this while it is held, as long as the modifiers and (for select-and-delete) the focus stay the same.
    Repeats(Hit, Mods, Option<u64>),
    /// We hid it and type this character again while Option is held.
    Types(u16),
}
#[derive(Clone, Copy, PartialEq)]
enum Switcher { Closed, Open, /** Esc was pressed, Command is still down. */ Cancelled }
/// How much of a chord the driver has sent so far.
#[derive(Clone, Copy, PartialEq)]
enum Burst { None, Win, Ctrl, CtrlAlt }
/// What the last key selected. Only then do select-and-delete shortcuts know that there is nothing left to select. The mouse can do the same, and we do not see it.
#[derive(Clone, Copy, PartialEq)]
enum Selected { Nothing, /** Text where this has the focus. */ In(u64), /** The name in the rename box that Explorer is opening. */ NameInBox }
/// Magic Utilities' keys on the top row that arrive as a chord.
#[derive(Clone, Copy, PartialEq)]
enum DriverKey { MissionControl, Launchpad }

/// Modifiers we let Windows see.
const VISIBLE: [Vk; 6] = [vk::LCTRL, vk::RCTRL, vk::LALT, vk::RALT, vk::LSHIFT, vk::RSHIFT];
/// A space this soon after a letter belongs to Explorer's "type a name to select".
const TYPE_AHEAD_MS: u32 = 1000;
/// Explorer opens its rename box a moment after F2. Until then its list still has the focus.
const RENAME_MS: u32 = 2000;
/// The longest time Windows can be set to wait before a key that is held repeats is 1 second.
const REPEAT_MS: u32 = 1100;
/// The editors wait 5 seconds for the second half of cmd+K cmd+C. After that Ctrl+C would interrupt what runs in their terminal.
const CHORD_MS: u32 = 4000;
/// The driver's events of one key press follow each other within 0.3 to 1.4 ms, two keys pressed by hand normally at 8 ms or more, because the keyboard
/// reports only that often [M]. A hand that lands on both keys within one report cannot be told from the driver.
const TOGETHER_US: u64 = 4000;
/// The same by Windows' own time stamps, which are coarse (16 ms steps). When the hook thread wakes up late, two keys that waited for it arrive at once.
const TOGETHER_MS: u32 = 20;
/// Displays off and sleep wait this long for the hand to let go. After that they are forgotten.
const LET_GO_MS: u32 = 10_000;

pub struct Engine { rules: Rules, on: bool, held: [Held; 256], alt_lone: bool, switcher: Switcher, cycling: bool, overlay_space: bool, toggled: bool, opt: OptKeys, last_char: Option<u32>, rename: Option<u32>, windows_switcher: bool, last_event: Option<u32>, /** The last key that is no modifier. Only this one repeats. */ last_key: Vk, /** `resync` lost sight of this shortcut key while it was held, and when it was last heard. */ lost: Option<(Vk, u32)>, selected: Selected, /** cmd+K was the last key in an editor with this focus, and when. */ chord: Option<(u64, u32)>, burst: (Burst, u64), /** `W`, or `C | A`: if these left-hand modifiers are down, the driver holds them. */ driver_mods: u8, mouse: Mouse, /** Displays off or sleep, and when it was asked for. */ waiting: Option<(Cmd, u32)>, /** The name under which each key of the number pad went down, or 0. */ pad: [u8; rules::PAD_PLACES] }

fn win_mod(k: Vk) -> u8 { match k { vk::LCTRL | vk::RCTRL => C, vk::LALT | vk::RALT => A, vk::LSHIFT | vk::RSHIFT => S, _ => 0 } }
/// The modifiers a driver uses.
fn driver_mod(k: Vk) -> u8 { match k { vk::LWIN => W, vk::LCTRL => C, vk::LALT => A, _ => 0 } }
/// With Shift these select.
fn moves(k: Vk) -> bool { matches!(k, vk::LEFT | vk::RIGHT | vk::UP | vk::DOWN | vk::HOME | vk::END | vk::PGUP | vk::PGDN) }
fn is_mod(k: Vk) -> bool { win_mod(k) != 0 || k == vk::LWIN || k == vk::RWIN }

impl Engine {
    pub fn new(rules: Rules) -> Engine {
        Engine { rules, on: true, held: [Held::Up; 256], alt_lone: false, switcher: Switcher::Closed, cycling: false, overlay_space: false, toggled: false, opt: OptKeys::default(), last_char: None, rename: None, windows_switcher: false, last_event: None, last_key: Vk(0), lost: None, selected: Selected::Nothing, chord: None, burst: (Burst::None, 0), driver_mods: 0, mouse: Mouse::default(), waiting: None, pad: [0; rules::PAD_PLACES] }
    }
    /// Safe at any time: a held key keeps the treatment its key-down got.
    pub fn set_rules(&mut self, rules: Rules) { self.rules = rules }
    pub fn enabled(&self) -> bool { self.on }
    /// A key that we hid is still held. Until it is released the hook must stay, or Windows sees its repeats.
    pub fn hiding(&self) -> bool { self.held.iter().any(|h| !matches!(h, Held::Up | Held::Passed)) }
    /// A hidden key has been silent for `after_ms`: we probably missed its release. Reinstall the hook and call `resync(false, ..)`.
    pub fn stale(&self, now_ms: u32, after_ms: u32) -> bool { self.hiding() && self.last_event.is_some_and(|t| now_ms.wrapping_sub(t) >= after_ms) }
    pub fn command_held(&self) -> bool { self.holds(vk::LWIN) || self.holds(vk::RWIN) }
    /// The mouse hook must be there: Command is held, or a press that got the Control key waits for its release.
    pub fn wants_mouse(&self) -> bool { self.on && (self.mouse.holding() || self.rules.mouse && self.command_held()) }
    /// A press that got the Control key waits for its release.
    pub fn clicking(&self) -> bool { self.mouse.holding() }
    /// The release was missed, or the press could not be sent. The release passes unchanged then.
    pub fn forget_click(&mut self) { self.mouse.forget() }
    /// Turn on or off without unhooking. Call `resync` instead after a real unhook.
    pub fn set_enabled(&mut self, on: bool, out: &mut Out) {
        self.on = on; self.cancel(out);
        if !on && std::mem::take(&mut self.alt_lone) { mask(out) } // Option may still be held: its release must not open a menu
    }

    /// Call after any time in which keys may have bypassed the hook: installed, unlocked, resumed, back from UAC.
    /// `win_is_real`: Windows' word on the Win key can be trusted (its hotkey has just fired, or an administrator window was in front),
    /// so a Win key that is down stays Command. Otherwise it is let go: a Command that is wrongly believed to be held turns typing into shortcuts.
    pub fn resync(&mut self, win_is_real: bool, env: &mut impl Env, out: &mut Out) {
        // Its shortcut is over, and Windows never saw it. Its repeats must not arrive as typed letters now.
        // A busy PC brings one `resync` after the other, so what was lost before stays lost, unless Windows has seen every key since then.
        let lost = self.last_event.filter(|_| !matches!(self.held[self.last_key.0 as usize], Held::Up | Held::Passed)).map(|t| (self.last_key, t)).or(self.lost.filter(|_| !win_is_real));
        self.cancel(out); self.last_event = None; self.driver_mods = 0; self.lost = lost;
        for i in 0..=255u8 { if i != vk::MASK.0 { self.held[i as usize] = if env.sys_down(Vk(i)) { Held::Passed } else { Held::Up } } }
        if self.on { for w in [vk::LWIN, vk::RWIN] { if self.held[w.0 as usize] == Held::Passed { // or every letter becomes a Win shortcut
            self.held[w.0 as usize] = if win_is_real { Held::Hidden } else { Held::Up }; mask(out); out.key(w, false);
        } } }
        let t = self.rules.toggle.key; // the shortcut that switched us on may still be held: its repeats must neither toggle again nor reach the program
        if self.on && win_is_real && self.is_toggle(t) && self.held[t.0 as usize] == Held::Passed { self.held[t.0 as usize] = Held::Hidden; self.toggled = true }
        self.alt_lone = self.sees(A) != 0;
    }
    fn cancel(&mut self, out: &mut Out) {
        if self.switcher == Switcher::Open { out.cmd(Cmd::Switch(SwitchOp::Cancel)) }
        if self.cycling { out.cmd(Cmd::CycleEnd) }
        (self.switcher, self.cycling, self.overlay_space) = (Switcher::Closed, false, false);
        self.opt.reset(); (self.last_char, self.rename, self.windows_switcher) = (None, None, false); (self.selected, self.chord) = (Selected::Nothing, None);
        self.burst.0 = Burst::None; self.mouse.forget(); self.waiting = None;
    }
    fn is_toggle(&self, k: Vk) -> bool { k == self.rules.toggle.key && self.mods() == self.rules.toggle.mods }
    fn down(&self, k: Vk) -> bool { self.held[k.0 as usize] != Held::Up }
    /// The user holds this modifier, not the driver.
    fn holds(&self, k: Vk) -> bool { self.down(k) && self.driver_mods & driver_mod(k) == 0 }
    /// The user's modifiers. With "left option only", right Option types no characters; everything else works with it as well.
    pub fn mods(&self) -> Mods {
        let mut m = Mods::NONE;
        if self.command_held() { m = m.or(Mods::CMD) }
        if self.holds(vk::LCTRL) || self.holds(vk::RCTRL) { m = m.or(Mods::CTRL) }
        if self.holds(vk::LALT) || self.holds(vk::RALT) { m = m.or(Mods::OPT) }
        if self.holds(vk::LSHIFT) || self.holds(vk::RSHIFT) { m = m.or(Mods::SHIFT) }
        m
    }
    /// Which of the wanted modifiers Windows believes are down.
    fn sees(&self, want: u8) -> u8 { VISIBLE.iter().filter(|k| self.held[k.0 as usize] == Held::Passed).fold(0, |m, k| m | win_mod(*k)) & want }

    /// `ev` must be a physical event: our own and other programs' injected events do not belong here.
    pub fn on_key(&mut self, ev: KeyEvent, env: &mut impl Env, out: &mut Out) -> Verdict {
        let key = rules::digit(&ev).vk; let i = key.0 as usize; // a key of the number pad is its digit, also when Windows calls it Left: the real arrow is another key
        let before = self.last_event.replace(ev.time_ms);
        self.one_name(&ev, env, out);
        if !ev.down {
            if self.lost.is_some_and(|l| l.0 == key) { self.lost = None }
            if key != ev.vk && self.held[ev.vk.0 as usize] == Held::Hidden { self.held[ev.vk.0 as usize] = Held::Up } // `resync` knows only Windows' names
            let v = self.key_up(ev.vk, key, env, out); self.let_go(ev.time_ms, env, out); return v
        }
        if let Some((k, t)) = self.lost.take() && k == key && ev.time_ms.wrapping_sub(t) < REPEAT_MS { self.lost = Some((k, ev.time_ms)); return Verdict::Swallow }
        if !is_mod(ev.vk) { self.last_key = key }
        self.believe_windows(&[(vk::LWIN, vk::LWIN), (vk::RWIN, vk::RWIN), (key, ev.vk)], env);
        self.alt_lone &= self.sees(A) != 0; self.windows_switcher &= self.sees(A) != 0;
        self.driver_mods &= !driver_mod(ev.vk); // the driver's modifiers do not repeat. So this is a finger, and an earlier release was missed
        let driver = self.driver_key(&ev, before);
        if self.on && key != ev.vk && self.held[i] == Held::Passed && !self.mods().has(Mods::OPT) { self.held[i] = Held::Up } // it passed for an Alt code. Its repeats must not move the cursor or delete
        let before = self.held[i];
        let v = if before != Held::Passed && self.is_toggle(ev.vk) { // first of all, and also when this key looks like a repeat of a hidden one
            if !self.toggled { if !self.on { mask(out) } self.toggled = true; self.opt.reset(); out.cmd(Cmd::Toggle) }
            self.held[i] = Held::Hidden;
            Verdict::Swallow
        } else { match before {
            Held::Passed => Verdict::Pass, // auto-repeat, or a chord modifier pressed later: a plain key stays plain
            Held::Hidden => Verdict::Swallow,
            Held::Repeats(h, m, focus) => {
                if self.on && self.mods() == m && self.switcher != Switcher::Cancelled && focus.is_none_or(|f| f == env.focus_id()) { self.act(h.act, true, out) }
                Verdict::Swallow
            }
            Held::Types(u) => { if self.on && self.mods().without(Mods::SHIFT) == Mods::OPT { self.type_units(&[u], out) } Verdict::Swallow }
            Held::Up => {
                if !is_mod(ev.vk) { self.waiting = None } // the hand went on to something else
                let treat = if is_mod(ev.vk) { self.toggled = false; self.modifier_down(ev.vk) } else if let Some(k) = driver { self.driver_down(k, env, out) } else { self.key_down(&ev, env, out) };
                self.held[i] = treat;
                if treat == Held::Passed { Verdict::Pass } else { Verdict::Swallow }
            }
        } };
        if v == Verdict::Swallow && before == Held::Up && env.sys_down(ev.vk) {
            // Windows saw an earlier press that we did not. We will hide the key-up too, so release it now.
            if win_mod(ev.vk) == A || ev.vk == vk::LWIN || ev.vk == vk::RWIN { mask(out) }
            out.key(ev.vk, false);
        }
        if v == Verdict::Pass && !is_mod(ev.vk) { self.alt_lone = false }
        v
    }

    /// `k`: what Windows calls it. `key`: what it is.
    fn key_up(&mut self, k: Vk, key: Vk, env: &mut impl Env, out: &mut Out) -> Verdict {
        let was = std::mem::replace(&mut self.held[key.0 as usize], Held::Up);
        self.burst.0 = Burst::None;
        if k == vk::TAB { self.driver_mods = 0 } // the driver lets go of its modifiers first [M]. If Tab goes first it is a hand after all, and what it still holds counts
        if k == self.rules.toggle.key { self.toggled = false }
        if (k == vk::LWIN || k == vk::RWIN) && !self.command_held() {
            if self.switcher == Switcher::Open { out.cmd(Cmd::Switch(SwitchOp::Commit)) }
            if self.cycling { out.cmd(Cmd::CycleEnd) }
            (self.switcher, self.cycling) = (Switcher::Closed, false);
        }
        if win_mod(k) == A && was == Held::Passed && self.sees(A) == 0 && std::mem::take(&mut self.alt_lone) && self.on { mask(out) }
        if k == vk::SPACE && std::mem::take(&mut self.overlay_space) { out.cmd(Cmd::Overlay(OverlayKey::SpaceUp)) }
        match was {
            Held::Passed | Held::Up => Verdict::Pass, // includes a key-up we cannot explain
            _ if env.sys_down(k) => { if k == vk::LWIN || k == vk::RWIN { mask(out) } Verdict::Pass } // pressed again while the hook was blind
            _ => Verdict::Swallow,
        }
    }

    /// Keys released while the hook was blind: for everything Windows was allowed to see, Windows knows better than we do.
    /// `others`: more keys, each with the name Windows has for it.
    fn believe_windows(&mut self, others: &[(Vk, Vk)], env: &mut impl Env) {
        for (key, k) in VISIBLE.map(|k| (k, k)).iter().chain(others) { let h = &mut self.held[key.0 as usize]; if *h == Held::Passed && !env.sys_down(*k) { *h = Held::Up } }
    }
    /// A key of the number pad can come up under another name than it went down, because Shift or Control changed in between. Then its first name is over
    /// as well: it must not stay down in Windows, or it would not work the next time.
    fn one_name(&mut self, ev: &KeyEvent, env: &mut impl Env, out: &mut Out) {
        let Some(place) = rules::pad_place(ev) else { return };
        let was = Vk(std::mem::replace(&mut self.pad[place], if ev.down { ev.vk.0 } else { 0 }));
        if was.0 == 0 || was == ev.vk { return }
        let digit = rules::digit(ev).vk; let clear = ev.scan == 0x45;
        let held = &mut self.held[if clear { was } else { digit }.0 as usize];
        if clear && was == vk::NUM_LOCK && *held == Held::Hidden { out.put(Stroke::NumLock { down: false }) }
        if matches!(held, Held::Passed | Held::Up) && env.sys_down(was) { out.key(was, false) } // Up: `resync` lost sight of it
        if clear { *held = Held::Up }
    }
    /// After every key-up. Our hook hides Eject and Command, so nobody else can know that they are up. Control, Option and Shift would wake the displays just the same.
    fn let_go(&mut self, now_ms: u32, env: &mut impl Env, out: &mut Out) {
        let Some((c, since)) = self.waiting else { return };
        self.believe_windows(&[], env);
        if now_ms.wrapping_sub(since) >= LET_GO_MS { self.waiting = None } else if !self.down(vk::INSERT) && self.mods().is_empty() { self.waiting = None; out.cmd(c) }
    }

    fn modifier_down(&mut self, k: Vk) -> Held {
        if !self.on { return Held::Passed }
        if k == vk::LWIN || k == vk::RWIN { return Held::Hidden }
        if win_mod(k) == A { self.alt_lone = true }
        Held::Passed
    }

    /// Recognises the chords of Magic Utilities. Called for every key-down, after keys that were released unseen have been forgotten.
    fn driver_key(&mut self, ev: &KeyEvent, before: Option<u32>) -> Option<DriverKey> {
        let (burst, at) = std::mem::replace(&mut self.burst, (Burst::None, ev.at_us));
        // Only fresh presses: a Command key that is held repeats, and Tab may follow such a repeat at any distance.
        if !self.on || self.rules.chords == DriverChords::Typed || self.down(ev.vk) { return None }
        let burst = if ev.at_us.wrapping_sub(at) <= TOGETHER_US && before.is_some_and(|t| ev.time_ms.wrapping_sub(t) <= TOGETHER_MS) { burst } else { Burst::None };
        match (ev.vk, burst) {
            (vk::LWIN, _) => self.burst.0 = Burst::Win,
            (vk::LCTRL, _) => self.burst.0 = Burst::Ctrl,
            (vk::LALT, Burst::Ctrl) => self.burst.0 = Burst::CtrlAlt,
            (vk::TAB, Burst::Win) => return Some(DriverKey::MissionControl),
            (vk::TAB, Burst::CtrlAlt) => return Some(DriverKey::Launchpad),
            _ => {}
        }
        None
    }
    /// The Tab of such a chord: do what is printed on the key, whatever has the focus.
    fn driver_down(&mut self, k: DriverKey, env: &mut impl Env, out: &mut Out) -> Held {
        // From here on its modifiers are not the user's.
        let (mods, combo) = match k { DriverKey::MissionControl => (W, rules::TASK_VIEW), DriverKey::Launchpad => (C | A, rules::START) };
        self.driver_mods |= mods;
        self.last_char = None; self.opt.reset();
        // What the key really sends, never F3 or F4: only fn sends those, so the shortcut would be on show and do nothing. With Tab it is refused
        // (`rules::is_taken`), and the window says so.
        if env.recording() { out.cmd(Cmd::Recorded(Chord { mods: self.mods(), key: vk::TAB })); return Held::Hidden }
        if env.overlay_active() || self.switcher != Switcher::Closed || self.windows_switcher { return Held::Hidden }
        if k == DriverKey::Launchpad {
            if self.rules.chords == DriverChords::LeaveToWindows { return Held::Passed }
            // Windows was shown Control and Option. It has to believe they are up, or this is not a tap of the Win key alone.
            mask(out); self.alt_lone = false;
            for m in [vk::LALT, vk::LCTRL] { if self.held[m.0 as usize] == Held::Passed { out.key(m, false); self.held[m.0 as usize] = Held::Hidden } }
        }
        // The Win key of the other chord was hidden from Windows, like any Command key. Sending both is also what the driver meant.
        self.send(&[combo], out);
        Held::Hidden
    }

    /// `ev` must come from a hand: our own and other programs' injected events do not belong here.
    /// If the result is `Swallow` and the strokes cannot be sent, call `forget_click` and let the event pass, or a click would be lost.
    pub fn on_mouse(&mut self, ev: MouseEvent, env: &mut impl Env, out: &mut Out) -> Verdict {
        let command = self.on && self.rules.mouse && self.command_held() && self.switcher == Switcher::Closed;
        let control = self.sees(C) != 0;
        let (ours, stroke) = match ev {
            MouseEvent::Move { x, y } => { self.mouse.moved(x, y); return Verdict::Pass }
            MouseEvent::Button { down: true, x, y } => (self.mouse.press(x, y, control, || (command && takes_control(env)).then(|| env.drag_distance())), Stroke::Button { down: true }),
            // Asked again, because another window may have come up under the pointer.
            MouseEvent::Button { down: false, x, y } => (self.mouse.release(x, y, control, || drags(env)) && !env.refuses_clicks(), Stroke::Button { down: false }),
            MouseEvent::Wheel { delta, horizontal } => (self.mouse.wheel(control, || command && takes_control(env)), Stroke::Wheel { delta, horizontal }),
        };
        if !ours { return Verdict::Pass }
        out.key(vk::LCTRL, true); mask(out); // a lone Control means something to some programs, twice in a row even more: finding the pointer, changing the keyboard layout
        out.put(stroke);
        out.key(vk::LCTRL, false);
        self.alt_lone = false; // Option was used for this click, and the mask came while it was down
        Verdict::Swallow
    }

    fn key_down(&mut self, ev: &KeyEvent, env: &mut impl Env, out: &mut Out) -> Held {
        let mods = self.mods(); let (selected, chord) = (std::mem::replace(&mut self.selected, Selected::Nothing), self.chord.take());
        if !self.on { return Held::Passed }
        if ev.vk == vk::NUM_LOCK { return self.clear_key(mods, env, out) }
        let eject = self.rules.eject && ev.vk == vk::INSERT && ev.extended;
        // Option+Tab is Windows' own switcher. Any lifted Alt would end it, so everything passes until Option is released.
        if self.windows_switcher && !mods.has(Mods::CMD) && !eject { return Held::Passed }
        let (raw, ev) = (ev, &rules::digit(ev));
        if env.recording() { out.cmd(Cmd::Recorded(Chord { mods, key: ev.vk })); return Held::Hidden }
        if env.overlay_active() {
            match ev.vk { vk::SPACE => { self.overlay_space = true; out.cmd(Cmd::Overlay(OverlayKey::SpaceDown)) } vk::ESC => out.cmd(Cmd::Overlay(OverlayKey::Esc)), _ => {} }
            return Held::Hidden;
        }
        match self.switcher {
            Switcher::Cancelled => return Held::Hidden,
            Switcher::Open => return self.switcher_key(ev.vk, mods, out),
            Switcher::Closed => {}
        }
        if eject { // hidden in any case, also by the lines above: it must not paste into a terminal or switch to overwriting
            match rules::eject(mods) { Some(c @ (Cmd::DisplaysOff | Cmd::Sleep)) => self.waiting = Some((c, ev.time_ms)), Some(c) => out.cmd(c), None => {} }
            return Held::Hidden;
        }
        if env.quick_look_open() && matches!(env.place(), Place::Items | Place::Desktop) {
            match (ev.vk, mods) {
                (vk::SPACE | vk::ESC, Mods::NONE) | (Vk(b'W'), Mods::CMD) => { out.cmd(Cmd::QuickLook(QuickLookOp::Close)); return Held::Hidden }
                (vk::RETURN, Mods::NONE) => return Held::Hidden,
                (Vk(0x21..=0x28 | 0x30..=0x5A | 0x60..=0x6F), _) => out.cmd(Cmd::QuickLook(QuickLookOp::SelectionMayHaveMoved)), // and handle the key as usual
                _ => {}
            }
        }
        if let Some(h) = self.option_char(ev, mods, env, out) { return h }
        if ev.vk == vk::TAB && mods.has(Mods::OPT) && !mods.has(Mods::CMD) { self.windows_switcher = true; return Held::Passed }
        if let Some(t) = self.rename.take() && ev.time_ms.wrapping_sub(t) < RENAME_MS && matches!(env.place(), Place::Items | Place::Desktop) {
            if !matches!(ev.vk, vk::RETURN | vk::ESC | vk::TAB) { self.rename = Some(ev.time_ms) } // still typing the name
            if matches!(ev.vk, vk::RETURN | vk::SPACE) && mods.without(Mods::SHIFT).is_empty() { return Held::Passed }
            if matches!(ev.vk, vk::BACK | vk::DOWN | vk::UP | Vk(b'O') | Vk(b'I') | Vk(b'K')) && (mods.has(Mods::CMD) || mods.has(Mods::CTRL)) { self.selected = selected; return Held::Hidden } // meant for the name, would act on the file
        }
        if ev.vk == vk::SPACE && mods.is_empty() && self.last_char.is_some_and(|t| ev.time_ms.wrapping_sub(t) < TYPE_AHEAD_MS) { self.last_char = Some(ev.time_ms); return Held::Passed }
        let printable = matches!(ev.vk.0, b'0'..=b'9' | b'A'..=b'Z' | 0x60..=0x6F | 0xBA..=0xC0 | 0xDB..=0xDE);
        self.last_char = (printable && mods.without(Mods::SHIFT).is_empty()).then_some(ev.time_ms);
        match rules::lookup(&self.rules, mods, raw, env) {
            Some(mut hit) => {
                // Selecting more would keep the free end of the selection and delete the wrong text. A Mac deletes what is selected.
                let has_selection = match selected { Selected::Nothing => false, Selected::In(f) => f == env.focus_id(), Selected::NameInBox => env.place() == Place::ClassicEdit };
                if let Act::Send2(_, delete) = hit.act && has_selection { hit = Hit { act: Act::Send(delete), repeat: false } }
                // cmd+K cmd+C comments lines. Only here do these editors need the real Ctrl+C (`rules::command`, copy and paste).
                if ev.vk == Vk(b'C') && mods == Mods::CMD && chord.is_some_and(|(f, t)| f == env.focus_id() && ev.time_ms.wrapping_sub(t) < CHORD_MS) { hit.act = Act::Send(Combo { mods: C, vk: ev.vk, times: 1 }) }
                self.act(hit.act, false, out);
                if let Act::Send(c) = hit.act {
                    if c.mods == C && c.vk == Vk(b'A') || c.mods & S != 0 && moves(c.vk) { self.selected = Selected::In(env.focus_id()) }
                    if c.mods == C && matches!(c.vk, Vk(b'C') | vk::INSERT) { self.selected = selected } // copying leaves it selected
                    if c.mods == C && c.vk == Vk(b'K') && matches!(env.app(), AppKind::CodeEditor | AppKind::VisualStudio) { self.chord = Some((env.focus_id(), ev.time_ms)) }
                }
                if let Act::Send(c) = hit.act && (c == rules::RENAME || c == rules::NEW_FOLDER) && matches!(env.place(), Place::Items | Place::Desktop) { self.rename = Some(ev.time_ms); self.selected = Selected::NameInBox }
                let focus = if let Act::Send2(..) = hit.act { Some(env.focus_id()) } else { None };
                if hit.repeat { Held::Repeats(hit, mods, focus) } else { Held::Hidden }
            }
            None => {
                if mods.has(Mods::SHIFT) && moves(ev.vk) { self.selected = Selected::In(env.focus_id()) }
                // The user's own F2, on an ordinary keyboard or with fn: the same box opens.
                if ev.vk == vk::F2 && mods.is_empty() && matches!(env.place(), Place::Items | Place::Desktop) { self.rename = Some(ev.time_ms); self.selected = Selected::NameInBox }
                Held::Passed
            }
        }
    }
    /// Windows switches Num Lock before it asks the hook, so hiding the key is not enough: a second press, which nobody sees either, switches it back.
    /// It stays down like the finger, so the repeats switch nothing.
    fn clear_key(&mut self, mods: Mods, env: &mut impl Env, out: &mut Out) -> Held {
        for down in [false, true] { out.put(Stroke::NumLock { down }) }
        if env.recording() { out.cmd(Cmd::Recorded(Chord { mods, key: vk::NUM_LOCK })) }
        else if !env.overlay_active() && let Some(c) = rules::clear(mods, env) { self.opt.reset(); self.last_char = None; self.send(&[c], out) }
        Held::Hidden
    }

    fn switcher_key(&mut self, k: Vk, mods: Mods, out: &mut Out) -> Held {
        let (op, repeat) = match k {
            vk::TAB => (SwitchOp::Step { back: mods.has(Mods::SHIFT), repeat: false }, true),
            vk::RIGHT => (SwitchOp::Step { back: false, repeat: false }, true), vk::GRAVE | vk::LEFT => (SwitchOp::Step { back: true, repeat: false }, true),
            Vk(b'Q') => (SwitchOp::Quit, false), Vk(b'H') => (SwitchOp::Hide, false),
            vk::ESC => { self.switcher = Switcher::Cancelled; (SwitchOp::Cancel, false) }
            _ => return Held::Hidden,
        };
        out.cmd(Cmd::Switch(op));
        if repeat { Held::Repeats(Hit { act: Act::Do(Cmd::Switch(op)), repeat }, mods, None) } else { Held::Hidden }
    }

    /// Option characters, and the key after a dead key.
    fn option_char(&mut self, ev: &KeyEvent, mods: Mods, env: &mut impl Env, out: &mut Out) -> Option<Held> {
        if mods.has(Mods::CMD) || mods.has(Mods::CTRL) { self.opt.reset(); return None }
        let held = match self.rules.option_chars { OptionChars::Both => mods.has(Mods::OPT), OptionChars::Left => self.holds(vk::LALT) && !self.holds(vk::RALT), OptionChars::Off => false };
        if !held && !self.opt.is_pending() { return None }
        let types = held && env.app() != AppKind::OwnKeys && env.place() != Place::Menu;
        if !types && !self.opt.is_pending() { return None }
        let (focus, waiting) = (env.focus_id(), self.opt.is_pending());
        match self.opt.key(ev, types, mods, env.caps_lock(), focus) {
            Typed::NotOurs => None,
            Typed::Quiet => Some(Held::Hidden),
            Typed::Text { units, len, then_key } => {
                self.type_units(&units[..len as usize], out);
                if then_key { out.key(ev.vk, true); out.key(ev.vk, false) } // same batch, so the order is certain
                Some(if waiting || then_key { Held::Hidden } else { Held::Types(units[0]) })
            }
        }
    }
    fn type_units(&mut self, units: &[u16], out: &mut Out) {
        let lifted = self.lift(S, out);
        for u in units { out.put(Stroke::Unit(*u)) }
        self.restore(lifted, out);
    }

    fn act(&mut self, a: Act, repeat: bool, out: &mut Out) {
        match a {
            Act::Drop => {}
            Act::Send(c) => self.send(&[c], out),
            Act::Send2(a, b) => self.send(&[a, b], out),
            Act::Do(Cmd::Switch(SwitchOp::Step { back, .. })) => out.cmd(Cmd::Switch(SwitchOp::Step { back, repeat })),
            Act::Do(c) => out.cmd(c),
            Act::Switcher { back } => match self.switcher {
                Switcher::Closed => { self.switcher = Switcher::Open; out.cmd(Cmd::Switch(SwitchOp::Open { back })) }
                Switcher::Open => out.cmd(Cmd::Switch(SwitchOp::Step { back, repeat })),
                Switcher::Cancelled => {}
            },
            Act::Cycle { back } => { self.cycling = true; out.cmd(Cmd::Cycle { back }) }
        }
    }
    fn send(&mut self, combos: &[Combo], out: &mut Out) {
        let lifted = self.lift(combos.iter().fold(!0, |m, c| m & c.mods), out);
        let kept = self.sees(!0) & !lifted_mods(&lifted);
        for c in combos {
            let need = c.mods & !kept;
            let extra = [(C, vk::LCTRL), (A, vk::LALT), (S, vk::LSHIFT), (W, vk::LWIN)];
            for (m, k) in extra { if need & m != 0 { out.key(k, true) } }
            for _ in 0..c.times { out.key(c.vk, true); out.key(c.vk, false) }
            for (m, k) in extra.into_iter().rev() { if need & m != 0 { out.key(k, false) } }
        }
        if kept & A != 0 { self.alt_lone = false }
        self.restore(lifted, out);
    }
    /// Release the visible modifiers that are not in `keep`.
    fn lift(&mut self, keep: u8, out: &mut Out) -> [bool; 6] {
        let mut lifted = [false; 6];
        for (l, k) in lifted.iter_mut().zip(VISIBLE) {
            if self.held[k.0 as usize] != Held::Passed || win_mod(k) & keep != 0 { continue }
            if win_mod(k) == A && std::mem::take(&mut self.alt_lone) { mask(out) }
            *l = true; out.key(k, false);
        }
        lifted
    }
    fn restore(&mut self, lifted: [bool; 6], out: &mut Out) {
        for (l, k) in lifted.into_iter().zip(VISIBLE) { if l { out.key(k, true); if win_mod(k) == A { self.alt_lone = true } } }
    }
}
fn lifted_mods(l: &[bool; 6]) -> u8 { l.iter().zip(VISIBLE).filter(|(l, _)| **l).fold(0, |m, (_, k)| m | win_mod(k)) }
/// A click or a turn of the wheel here may get a Control key.
fn takes_control(env: &mut impl Env) -> bool { !env.overlay_active() && !env.recording() && !env.refuses_clicks() }
/// Something is being dragged, and Control would make a copy of it. Asked only when the pointer has moved farther than Windows allows for a click. In a list of
/// files that is always a drag, also when a busy Explorer has not begun it yet. Excel moves cells by itself, without Windows' drag and drop.
fn drags(env: &mut impl Env) -> bool { matches!(env.app(), AppKind::Explorer | AppKind::Dialog | AppKind::Excel) || env.dragging() }
fn mask(out: &mut Out) { out.key(vk::MASK, true); out.key(vk::MASK, false) }
