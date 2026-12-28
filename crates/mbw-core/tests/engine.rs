//! A pretend Windows records what it saw. Tests are written as key sequences.
use mbw_core::{cmd::*, config::{Config, DriverIntegration, OptionChars, TopRow}, context::*, driver::{Driver, DriverChords, Integration}, engine::*, key::*, mouse::MouseEvent, rules::{Row, Rules}};
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

struct World { place: Place, app: AppKind, down: BTreeSet<Vk>, overlay: bool, ql: bool, rec: bool, focus: u64, caps: bool, higher: bool, /** Windows' drag and drop runs. */ dragging: bool, /** Google Sheets is in front, if that is a browser. */ sheet: bool }
impl Env for World {
    fn place(&mut self) -> Place { self.place } fn app(&mut self) -> AppKind { self.app } fn focus_id(&mut self) -> u64 { self.focus }
    fn sys_down(&self, vk: Vk) -> bool { self.down.contains(&vk) } fn caps_lock(&self) -> bool { self.caps }
    fn overlay_active(&self) -> bool { self.overlay } fn quick_look_open(&self) -> bool { self.ql } fn recording(&self) -> bool { self.rec }
    fn refuses_clicks(&mut self) -> bool { self.higher } fn drag_distance(&self) -> (i32, i32) { (4, 4) } fn dragging(&mut self) -> bool { self.dragging } fn sheet(&mut self) -> bool { self.sheet }
}
/// Windows keeps two notes about Num Lock, one for the keyboard and one for the programs: is the key down, and is Num Lock on. A key-down switches it only if the key was up.
/// `first`: this one is changed before a hook is asked, so also for keys that the hook hides. That is known of the first note [D], and the tests try every combination.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Lock { first: bool, down: bool, on: bool }
impl Lock { fn key(&mut self, down: bool) { self.on ^= down && !self.down; self.down = down } }
/// `phys` is what the keyboard reports as down, by a finger or by the driver. `button`: what Windows believes, `finger`: what is true. `gap`: time to the next key in µs.
struct Rig { e: Engine, w: World, phys: BTreeSet<Vk>, fingers: BTreeSet<Vk>, driver: Vec<Vk>, blind: bool, /** Every press and release that Windows saw: with a Control key? */ clicks: Vec<(bool, bool)>, log: Vec<String>, cmds: Vec<Cmd>, now: u32, us: u64, gap: u64, button: bool, finger: bool, at: (i32, i32), alt_used: bool, win_used: bool, lone: u32, max: usize, num: [Lock; 2], /** Keys of the number pad that are down: the names they went down under, and whether the hook missed that. */ pads: BTreeMap<char, Vec<(Vk, bool)>>, /** This Shift key is held, and Windows acts as if it were not. */ faked: Option<Vk> }
fn name(k: Vk) -> String { match k { vk::NUM_LOCK => "numlock".into(), vk::PAUSE => "pause".into(), Vk(0x6E) => "num.".into(), Vk(n @ 0x60..=0x69) => format!("num{}", n - 0x60), vk::LCTRL | vk::RCTRL => "ctrl".into(), vk::LALT | vk::RALT => "alt".into(), vk::LSHIFT | vk::RSHIFT => "shift".into(), vk::LWIN => "WIN".into(), vk::MASK => "mask".into(), vk::INSERT => "ins".into(), vk::CLEAR => "clear".into(), k => Chord { mods: Mods::NONE, key: k }.to_string() } }
fn key(n: &str) -> Vk { match n { "rcmd" => vk::RWIN, "rctrl" => vk::RCTRL, "cmd" => vk::LWIN, "ctrl" => vk::LCTRL, "opt" => vk::LALT, "ropt" => vk::RALT, "shift" => vk::LSHIFT, "rshift" => vk::RSHIFT, "eject" => vk::INSERT, "numlock" => vk::NUM_LOCK, n => n.parse::<Chord>().unwrap().key } }
fn scan(k: Vk) -> u8 { match k { Vk(b'E') => 0x12, Vk(b'G') => 0x22, Vk(b'2') => 0x03, Vk(b'X') => 0x2D, Vk(b'N') => 0x31, vk::SPACE => 0x39, vk::BACK => 0x0E, vk::INSERT => 0x52, vk::NUM_LOCK | vk::PAUSE => 0x45, _ => 0x7E } }
/// The number pad: what is printed on the key, its scan code, and its name as a cursor key.
const PAD: [(char, u8, Vk); 11] = [('0', 0x52, vk::INSERT), ('1', 0x4F, vk::END), ('2', 0x50, vk::DOWN), ('3', 0x51, vk::PGDN), ('4', 0x4B, vk::LEFT), ('5', 0x4C, vk::CLEAR), ('6', 0x4D, vk::RIGHT), ('7', 0x47, vk::HOME), ('8', 0x48, vk::UP), ('9', 0x49, vk::PGUP), ('.', 0x53, vk::DELETE)];
impl Rig {
    fn new() -> Rig { Rig::with(Config::default()) }
    fn with(c: Config) -> Rig { Rig::on(&c, Driver::None) }
    fn on(c: &Config, found: Driver) -> Rig { Rig { e: Engine::new(Rules::new(c, true, found, true)), w: World { place: Place::Other, app: AppKind::Normal, down: Default::default(), overlay: false, ql: false, rec: false, focus: 1, caps: false, higher: false, dragging: false, sheet: false }, phys: Default::default(), fingers: Default::default(), driver: vec![], blind: false, clicks: vec![], log: vec![], cmds: vec![], now: 0, us: 0, gap: 10_000, button: false, finger: false, at: (0, 0), alt_used: true, win_used: true, lone: 0, max: 0, num: [true, false].map(|first| Lock { first, down: false, on: false }), pads: Default::default(), faked: None } }
    fn at(app: AppKind, place: Place) -> Rig { let mut r = Rig::new(); (r.w.app, r.w.place) = (app, place); r }
    fn windows(&mut self, k: Vk, down: bool) {
        self.log.push(format!("{}{}", name(k), if down { '+' } else { '-' }));
        let (alt, win) = (k == vk::LALT || k == vk::RALT, k == vk::LWIN || k == vk::RWIN);
        if down {
            if self.w.down.insert(k) { self.alt_used &= !alt; self.win_used &= !win }
            if !alt && !win && !matches!(k.0, 0xA0..=0xA3) { self.alt_used = true; self.win_used = true }
        } else if self.w.down.remove(&k) && ((alt && !self.w.down.contains(&vk::LALT) && !self.w.down.contains(&vk::RALT) && !self.alt_used) || (win && !self.win_used)) { self.lone += 1 }
    }
    fn apply(&mut self, o: &Out) { self.max = self.max.max(o.strokes().len()); for s in o.strokes() { match *s { Stroke::Key { vk, down } => self.windows(vk, down), Stroke::NumLock { down } => for l in &mut self.num { if l.first { l.key(down) } }, Stroke::Unit(u) => { self.log.push(format!("'{}'", char::from_u32(u as u32).unwrap())); self.alt_used = true } Stroke::Button { down } => self.windows_button(down), Stroke::Wheel { delta, horizontal } => self.windows_wheel(delta, horizontal) } } self.cmds.extend(o.cmds()); }
    fn press(&mut self, k: Vk, down: bool) {
        self.shift_again(k);
        if down { self.phys.insert(k); } else if !self.phys.remove(&k) { return }
        if k == vk::NUM_LOCK { let control = self.w.down.contains(&vk::LCTRL) || self.w.down.contains(&vk::RCTRL); return self.two_names('L', if control { vk::PAUSE } else { k }, 0x45, !control, down) }
        self.event(k, scan(k), k == vk::INSERT, down)
    }
    /// One event reaches the hook.
    fn event(&mut self, k: Vk, scan: u8, extended: bool, down: bool) {
        self.now += 10; self.us += self.gap; let mut o = Out::default(); let lock = k == vk::NUM_LOCK;
        for l in &mut self.num { if lock && l.first { l.key(down) } }
        let v = self.e.on_key(KeyEvent { vk: k, scan, extended, down, time_ms: self.now, at_us: self.us }, &mut self.w, &mut o);
        self.apply(&o); if v == Verdict::Pass { for l in &mut self.num { if lock && !l.first { l.key(down) } } self.windows(k, down) }
    }
    /// A key of the number pad. Windows calls it by its digit or as a cursor key, as Num Lock and Shift are at that moment. With Num Lock on, Shift makes a cursor
    /// key of it, and Windows sends a Shift-up before it and a Shift-down after it, which nobody can tell from a finger.
    fn pad(&mut self, c: char, down: bool) {
        let (_, scan, cursor) = *PAD.iter().find(|p| p.0 == c).unwrap(); let digit = if c == '.' { Vk(0x6E) } else { Vk(0x30 + c as u8) };
        if !down && !self.pads.contains_key(&c) { return }
        let on = self.num[0].on; let shift = [vk::LSHIFT, vk::RSHIFT].into_iter().find(|s| self.phys.contains(s));
        if down && on && let Some(s) = shift { self.phys.remove(&s); self.any(s, 0x2A, false, false); if self.phys.contains(&vk::RSHIFT) { return self.pad(c, down) } self.faked = Some(s) } // of two only the last one comes back
        let vk = if on && self.faked.is_none() { digit } else { cursor };
        self.two_names(c, vk, scan, false, down);
        if self.pads.keys().all(|c| *c == 'L') { self.shift_again(vk::MASK) }
    }
    fn two_names(&mut self, c: char, vk: Vk, scan: u8, extended: bool, down: bool) {
        self.any(vk, scan, extended, down);
        if down { return self.pads.entry(c).or_default().push((vk, self.blind)) }
        // Windows itself does not notice that this is the same key. Where the hook was blind nobody can help it, so that is not counted against us.
        for (was, unseen) in self.pads.remove(&c).unwrap_or_default() { if was != vk && (unseen || self.blind) && self.w.down.contains(&was) { self.windows(was, false) } }
    }
    /// Any other key, or the end of the last one of the number pad: Shift counts as held again, unless it is `k` itself that comes now.
    fn shift_again(&mut self, k: Vk) { if let Some(s) = self.faked.take() && s != k { self.phys.insert(s); self.any(s, 0x2A, false, true) } }
    fn any(&mut self, k: Vk, scan: u8, extended: bool, down: bool) {
        if !self.blind { return self.event(k, scan, extended, down) }
        if k == vk::NUM_LOCK { for l in &mut self.num { l.key(down) } }
        self.windows(k, down)
    }
    fn windows_button(&mut self, down: bool) { assert!(self.button != down || !down, "two presses in a row"); self.button = down; self.clicks.push((down, self.w.down.contains(&vk::LCTRL) || self.w.down.contains(&vk::RCTRL))); self.log.push(if down { "click+" } else { "click-" }.into()) }
    fn windows_wheel(&mut self, delta: i16, horizontal: bool) { self.log.push(format!("{}{delta}", if horizontal { "hwheel" } else { "wheel" })) }
    /// Without the mouse hook the engine hears nothing of it.
    fn mouse(&mut self, ev: MouseEvent) {
        if let MouseEvent::Button { down, .. } = ev { self.finger = down }
        let mut o = Out::default();
        if !self.blind && self.e.wants_mouse() && self.e.on_mouse(ev, &mut self.w, &mut o) == Verdict::Swallow { return self.apply(&o) }
        assert!(o.strokes().is_empty());
        match ev { MouseEvent::Button { down, .. } => self.windows_button(down), MouseEvent::Wheel { delta, horizontal } => self.windows_wheel(delta, horizontal), MouseEvent::Move { .. } => {} }
    }
    fn button(&mut self, down: bool) { if self.finger != down { self.mouse(MouseEvent::Button { down, x: self.at.0, y: self.at.1 }) } }
    fn step(&mut self, by: i32) { self.at.0 += by; self.mouse(MouseEvent::Move { x: self.at.0, y: self.at.1 }) }
    /// Magic Utilities' key goes down. Driver and fingers share one report, so only what is not down already makes an event. The events follow each other at once.
    fn driver_press(&mut self, chord: &[Vk], gap: u64) {
        for k in chord { if !self.driver.contains(k) { self.driver.push(*k); if !self.fingers.contains(k) { self.any_key(*k, true); self.gap = gap } } }
        self.gap = 10_000;
    }
    /// And up: modifiers first, Tab last.
    fn driver_release(&mut self, gap: u64) { for k in std::mem::take(&mut self.driver) { if !self.fingers.contains(&k) { self.any_key(k, false); self.gap = gap } } self.gap = 10_000 }
    fn finger_key(&mut self, k: Vk, down: bool) {
        if down { self.fingers.insert(k); } else if !self.fingers.remove(&k) { return }
        if !self.driver.contains(&k) { self.any_key(k, down) }
    }
    /// Seen by the hook, or not.
    fn any_key(&mut self, k: Vk, down: bool) {
        if !self.blind || k == vk::NUM_LOCK { return self.press(k, down) }
        self.shift_again(k);
        if down { self.phys.insert(k); self.windows(k, true) } else if self.phys.remove(&k) { self.windows(k, false) }
    }
    /// The hook thread looks at this four times a second.
    fn beat(&mut self) { if self.e.clicking() && !self.button { self.e.forget_click() } }
    fn resync(&mut self, win_is_real: bool) { let mut o = Out::default(); self.e.resync(win_is_real, &mut self.w, &mut o); self.apply(&o); }
    /// Keys that bypass the hook: it was dropped, or an administrator window is in front.
    fn blind(&mut self, s: &str) { for t in s.split_whitespace() { let (k, down) = (key(&t[..t.len() - 1]), t.ends_with('+')); if down { self.phys.insert(k); self.windows(k, true) } else { self.phys.remove(&k); if self.w.down.contains(&k) { self.windows(k, false) } } } self.now += 1000; }
    fn enable(&mut self, on: bool) { let mut o = Out::default(); self.e.set_enabled(on, &mut o); self.apply(&o); }
    /// "cmd+ c+ c- cmd-": press and release. A bare name taps the key. "~" in front: it follows the event before by 1 ms, as a driver does it.
    /// `click`, `wheel`, `hwheel`, `move` (50 pixels), `slip` (6) and `shake` (2) are the mouse.
    fn run(&mut self, s: &str) -> String {
        self.log.clear();
        for t in s.split_whitespace() {
            let t = t.strip_prefix('~').inspect(|_| self.gap = 1000).unwrap_or(t);
            match t { "click+" => { self.button(true); continue } "click-" => { self.button(false); continue } "click" => { self.button(true); self.button(false); continue } "move" => { self.step(50); continue } "slip" => { self.step(6); continue } "shake" => { self.step(2); continue }
                "wheel" | "hwheel" => { self.mouse(MouseEvent::Wheel { delta: -120, horizontal: t == "hwheel" }); continue } _ => {} }
            if let Some(p) = t.strip_prefix("pad") { let c = p.chars().next().unwrap(); for down in [true, false] { if !p.ends_with(if down { '-' } else { '+' }) { self.pad(c, down) } } continue }
            match t.as_bytes()[t.len() - 1] { b'+' => self.press(key(&t[..t.len() - 1]), true), b'-' if t.len() > 1 => self.press(key(&t[..t.len() - 1]), false), _ => { self.press(key(t), true); self.press(key(t), false) } }
            self.gap = 10_000;
        }
        self.log.join(" ")
    }
}

#[test] fn basic_table() {
    use {AppKind::*, Place::*};
    for (app, place, keys, want) in [
        (Normal, Other, "cmd", ""),
        (Normal, Other, "cmd+ c cmd-", "ctrl+ c+ c- ctrl-"),
        (Normal, Other, "cmd+ c+ cmd- c-", "ctrl+ c+ c- ctrl-"),
        (Normal, Other, "ctrl+ c ctrl-", "ctrl+ c+ c- ctrl-"),
        (Normal, Other, "shift+ cmd+ z cmd- shift-", "shift+ shift- ctrl+ y+ y- ctrl- shift+ shift-"),
        (WindowsTerminal, Other, "cmd+ c v z s d cmd-", "ctrl+ ins+ ins- ctrl- shift+ ins+ ins- shift-"),
        (WindowsTerminal, Other, "ctrl+ c ctrl-", "ctrl+ c+ c- ctrl-"),
        (WindowsTerminal, Other, "ctrl+ a ctrl-", "ctrl+ a+ a- ctrl-"),
        (Console, Other, "cmd+ up cmd-", ""), // Ctrl+Home would erase the typed command
        (Normal, Other, "cmd+ up cmd-", "ctrl+ home+ home- ctrl-"),
        (Normal, Other, "shift+ cmd+ left cmd- shift-", "shift+ home+ home- shift-"),
        (Normal, Other, "cmd+ backspace cmd-", "shift+ home+ home- shift- backspace+ backspace-"),
        (Normal, Other, "ctrl+ k ctrl-", "ctrl+ ctrl- shift+ end+ end- shift- delete+ delete- ctrl+ ctrl-"),
        (Normal, Other, "opt+ left opt-", "alt+ mask+ mask- alt- ctrl+ left+ left- ctrl- alt+ mask+ mask- alt-"),
        (Normal, Other, "opt+ opt-", "alt+ mask+ mask- alt-"),
        (Normal, Other, "opt+ f4 opt-", "alt+ f4+ f4- alt-"),
        (Normal, Other, "opt+ tab opt-", "alt+ tab+ tab- alt-"),
        (Normal, Other, "opt+ g opt-", "alt+ mask+ mask- alt- '©' alt+ mask+ mask- alt-"),
        (Normal, Other, "opt+ g+ g+ g- opt-", "alt+ mask+ mask- alt- '©' alt+ mask+ mask- alt- '©' alt+ mask+ mask- alt-"), // a held character repeats
        (Normal, Other, "opt+ tab right g opt-", "alt+ tab+ tab- right+ right- g+ g- alt-"), // Windows' own switcher keeps its Alt
        (OwnKeys, Other, "opt+ g opt-", "alt+ g+ g- alt-"),
        (OwnKeys, Other, "ctrl+ a+ a+ a- ctrl-", "ctrl+ a+ a+ a- ctrl-"),
        (Normal, List, "ctrl+ k ctrl-", "ctrl+ k+ k- ctrl-"),
        (Normal, List, "cmd+ backspace cmd-", ""),
        (Tool, Other, "ctrl+ k ctrl- cmd+ backspace cmd-", "ctrl+ k+ k- ctrl-"),
        (Dialog, DialogItems, "cmd+ d cmd-", ""),
        (Dialog, Tree, "cmd+ d backspace cmd-", ""),
        (Explorer, Other, "ctrl+ k ctrl-", "ctrl+ k+ k- ctrl-"),
        (Claude, Other, "cmd+ d cmd-", ""),
        (CodeEditor, Other, "shift+ cmd+ ] cmd- shift-", "shift+ shift- ctrl+ pagedown+ pagedown- ctrl- shift+ shift-"),
        (VisualStudio, Other, "cmd+ w c cmd-", "ctrl+ f4+ f4- ctrl- ctrl+ ins+ ins- ctrl-"),
        (Excel, Other, "cmd+ right cmd-", "ctrl+ right+ right- ctrl-"),
        (Excel, Other, "cmd+ backspace cmd-", ""),
        (Mail, Other, "cmd+ backspace cmd- ctrl+ k ctrl-", "ctrl+ k+ k- ctrl-"), (Outlook, Other, "cmd+ backspace cmd- ctrl+ k ctrl-", "ctrl+ k+ k- ctrl-"),
        (Mail, Other, "cmd+ f d cmd-", "ctrl+ f+ f- ctrl-"), (Outlook, Other, "cmd+ f d cmd- shift+ cmd+ d cmd- shift-", "ctrl+ e+ e- ctrl- shift+ shift-"), // there Ctrl+F forwards the message
        (Normal, Other, "ctrl+ cmd+ f cmd- ctrl-", "ctrl+ ctrl- f11+ f11- ctrl+ ctrl-"), (OwnKeys, Other, "ctrl+ cmd+ f cmd- ctrl-", "ctrl+ ctrl- f11+ f11- ctrl+ ctrl-"),
        (VisualStudio, Other, "ctrl+ cmd+ f cmd- ctrl-", "ctrl+ ctrl- alt+ shift+ return+ return- shift- alt- ctrl+ ctrl-"), (Excel, Other, "ctrl+ cmd+ f cmd- ctrl-", "ctrl+ ctrl-"),
        (JetBrains, Other, "shift+ cmd+ z cmd- shift-", "shift+ ctrl+ z+ z- ctrl- shift-"), // Ctrl+Y deletes the line there
        (Mintty, Other, "cmd+ backspace cmd-", "ctrl+ u+ u- ctrl-"),
        (WindowsTerminal, Other, "cmd+ 1 cmd-", "ctrl+ alt+ 1+ 1- alt- ctrl-"),
        (CodeEditor, Other, "cmd+ c v cmd-", "ctrl+ ins+ ins- ctrl- shift+ ins+ ins- shift-"),
        (Chromium, Other, "cmd+ [ comma cmd-", "alt+ left+ left- alt- ctrl+ comma+ comma- ctrl-"),
        (Explorer, Items, "return", "f2+ f2-"),
        (Explorer, ClassicEdit, "return", "return+ return-"),
        (Explorer, Other, "return", "return+ return-"),
        (Explorer, Items, "cmd+ backspace cmd-", "delete+ delete-"),
        (Explorer, Items, "shift+ cmd+ backspace cmd- shift-", "shift+ shift-"),
        (Explorer, Tree, "cmd+ backspace cmd-", ""),
        (Explorer, Items, "cmd+ d cmd-", ""),
        (Explorer, Items, "cmd+ down cmd-", "return+ return-"),
        (Explorer, Items, "cmd+ up cmd-", "alt+ up+ up- alt-"),
        (Explorer, ClassicEdit, "cmd+ backspace cmd-", "shift+ home+ home- shift- backspace+ backspace-"),
        (Normal, Other, "f3", "WIN+ tab+ tab- WIN-"),
        (Normal, Other, "f4", "WIN+ WIN-"),
        (Normal, Other, "opt+ f4 opt-", "alt+ f4+ f4- alt-"),
        (Normal, Other, "ctrl+ f5 ctrl-", "ctrl+ f5+ f5- ctrl-"),
        (Normal, Other, "f5", "f5+ f5-"),
        (Normal, Other, "cmd+ space cmd-", "WIN+ s+ s- WIN-"),
        (Normal, Other, "ctrl+ cmd+ space cmd- ctrl-", "ctrl+ ctrl- WIN+ .+ .- WIN- ctrl+ ctrl-"),
        (Firefox, Other, "cmd+ q cmd-", "ctrl+ shift+ q+ q- shift- ctrl-"),
        (Normal, Other, "cmd+ pageup cmd-", ""),
        (Excel, Other, "shift+ cmd+ 5+ 5+ 5- cmd- shift-", "shift+ WIN+ s+ s- WIN- shift-"),
    ] { let mut r = Rig::at(app, place); assert_eq!(r.run(keys), want, "{app:?} {place:?} {keys}"); assert!(r.w.down.is_empty()); }
}
#[test] fn commands() {
    let shot = |area, clipboard| Cmd::Shot { area, clipboard };
    let step = |back, repeat| SwitchOp::Step { back, repeat };
    for (keys, want) in [
        ("cmd+ q+ q+ q+ q- cmd-", vec![Cmd::QuitApp]), ("cmd+ h cmd-", vec![Cmd::HideApp]), ("cmd+ m cmd-", vec![Cmd::Minimize]), ("shift+ cmd+ q cmd- shift-", vec![]),
        ("ctrl+ cmd+ q cmd- ctrl-", vec![Cmd::Lock]), ("opt+ cmd+ esc cmd- opt-", vec![Cmd::ForceQuit]), ("ctrl+ opt+ cmd+ esc cmd- opt- ctrl-", vec![Cmd::Toggle]),
        ("shift+ cmd+ 3 4 cmd- shift-", vec![shot(false, true), shot(true, true)]), ("ctrl+ shift+ cmd+ 3 4 cmd- shift- ctrl-", vec![shot(false, true), shot(true, true)]), ("opt+ shift+ cmd+ 4 cmd- shift- opt-", vec![shot(true, true)]),
        ("cmd+ tab+ tab- tab q left cmd-", [SwitchOp::Open { back: false }, step(false, false), SwitchOp::Quit, step(true, false), SwitchOp::Commit].map(Cmd::Switch).to_vec()),
        ("cmd+ tab+ tab+ tab- tab+ tab+ tab- cmd-", [SwitchOp::Open { back: false }, step(false, true), step(false, false), step(false, true), SwitchOp::Commit].map(Cmd::Switch).to_vec()),
        ("cmd+ tab esc tab x cmd-", [SwitchOp::Open { back: false }, SwitchOp::Cancel].map(Cmd::Switch).to_vec()),
        ("cmd+ ` ` cmd-", vec![Cmd::Cycle { back: false }, Cmd::Cycle { back: false }, Cmd::CycleEnd]),
        ("f1+ f1+ f1-", vec![Cmd::Brightness(-4), Cmd::Brightness(-4)]), ("opt+ shift+ f2 shift- opt-", vec![Cmd::Brightness(1)]),
    ] { let mut r = Rig::new(); r.run(keys); assert_eq!(r.cmds, want, "{keys}"); assert_eq!(r.lone, 0, "{keys}"); assert!(!r.log.contains(&"WIN+".into())); }
}
#[test] fn dead_keys() {
    let mut r = Rig::new(); assert!(r.run("opt+ e opt- e").ends_with("'é'")); assert!(r.run("opt+ n opt- shift+ n shift-").contains("'Ñ'"));
    assert!(r.run("opt+ e opt- x").ends_with("'´' x+ x-")); assert!(r.run("opt+ e opt- space").ends_with("'´'")); assert!(r.run("opt+ e opt- backspace e").ends_with("mask- alt- e+ e-"));
    r.run("opt+ e opt-"); r.w.focus = 2; assert_eq!(r.run("e"), "e+ e-"); r.w.caps = true; assert!(r.run("opt+ e opt- e").ends_with("'É'"));
}
#[test] fn explorer_opens_its_rename_box_late() {
    // The list still has the focus while the user types the name.
    let mut r = Rig::at(AppKind::Explorer, Place::Items); assert!(r.run("shift+ cmd+ n cmd- shift- a b return").ends_with("a+ a- b+ b- return+ return-"));
    assert_eq!(r.run("return"), "f2+ f2-"); assert_eq!(r.run("cmd+ backspace down o cmd-"), ""); assert_eq!(r.run("cmd+ v cmd-"), "ctrl+ v+ v- ctrl-");
    r.now += 3000; assert_eq!(r.run("cmd+ backspace cmd-"), "delete+ delete-");
    assert_eq!(r.run("return"), "f2+ f2-"); r.w.place = Place::ClassicEdit; r.run("a"); r.w.place = Place::Items; assert_eq!(r.run("return"), "f2+ f2-");
}
const TO_LINE_START: &str = "shift+ home+ home- shift- backspace+ backspace-";
/// Shift+Home and the like move only the free end of a selection. So with one these shortcuts must only delete, as on a Mac.
#[test] fn what_is_selected_is_deleted_and_nothing_else() {
    let at = || Rig::at(AppKind::Explorer, Place::ClassicEdit); let all = "ctrl+ a+ a- ctrl-";
    assert_eq!(at().run("cmd+ a backspace backspace cmd-"), format!("{all} backspace+ backspace- {TO_LINE_START}")); assert_eq!(at().run("cmd+ a backspace+ backspace+ backspace- cmd-"), format!("{all} backspace+ backspace-"), "held, it does not go on");
    assert_eq!(at().run("cmd+ a c backspace cmd-"), format!("{all} ctrl+ c+ c- ctrl- backspace+ backspace-"), "copying changes nothing");
    for select in ["opt+ shift+ right shift- opt-", "shift+ left left shift-", "shift+ cmd+ up cmd- shift-", "shift+ pagedown shift-"] {
        for (delete, want) in [("cmd+ backspace cmd-", "backspace+ backspace-"), ("opt+ backspace opt-", "alt+ mask+ mask- alt- backspace+ backspace- alt+ mask+ mask- alt-"), ("opt+ delete opt-", "alt+ mask+ mask- alt- delete+ delete- alt+ mask+ mask- alt-"), ("ctrl+ k ctrl-", "ctrl+ ctrl- delete+ delete- ctrl+ ctrl-")] {
            let mut r = at(); r.run(select); assert_eq!(r.run(delete), want, "{select}, {delete}"); assert!(r.run(delete).contains("shift+"), "now it is gone");
            // Another key, another place, or time in which we saw nothing: then nobody knows.
            for n in 0..3 { r.run(select); match n { 0 => { r.run("x"); } 1 => r.w.focus += 1, _ => r.resync(false) } assert!(r.run(delete).contains("shift+"), "{select}, {delete}, {n}"); }
        }
    }
    // The box is not there yet: the shortcut does nothing, and the name is still selected. The same after the real F2.
    for open in ["return", "f2"] { let mut r = Rig::on(&Config { top_row: mbw_core::config::TopRow::Function, ..Default::default() }, Driver::None); (r.w.app, r.w.place) = (AppKind::Explorer, Place::Items); r.run(open); assert_eq!(r.run("cmd+ backspace cmd-"), "", "{open}"); (r.w.place, r.w.focus) = (Place::ClassicEdit, 2); assert_eq!(r.run("cmd+ backspace cmd-"), "backspace+ backspace-", "{open}"); assert_eq!(r.run("return"), "return+ return-"); }
    // The name in a new rename box is selected, but only until something is typed.
    for open in ["return", "shift+ cmd+ n cmd- shift-"] { for (typed, want) in [("", "backspace+ backspace-"), ("a", TO_LINE_START), ("opt+ g opt-", TO_LINE_START)] {
        let mut r = Rig::at(AppKind::Explorer, Place::Items); r.run(open); (r.w.place, r.w.focus) = (Place::ClassicEdit, 2); r.run(typed); assert_eq!(r.run("cmd+ backspace cmd-"), want, "{open} {typed}");
    } }
}
/// cmd+K cmd+C in an editor. Everywhere else copying stays what it is, or it would interrupt a program in the editor's terminal.
#[test] fn the_second_half_of_an_editors_shortcut() {
    const COPY: &str = "ctrl+ ins+ ins- ctrl-"; const REAL: &str = "ctrl+ c+ c- ctrl-";
    for app in [AppKind::CodeEditor, AppKind::VisualStudio] {
        let mut r = Rig::at(app, Place::Other); assert_eq!(r.run("cmd+ k c c cmd-"), format!("ctrl+ k+ k- ctrl- {REAL} {COPY}")); r.run("cmd+ k cmd-"); assert_eq!(r.run("cmd+ c cmd-"), REAL, "Command may be let go in between");
        r.run("cmd+ k x cmd-"); assert_eq!(r.run("cmd+ c cmd-"), COPY); r.run("cmd+ k cmd-"); r.w.focus += 1; assert_eq!(r.run("cmd+ c cmd-"), COPY); r.run("cmd+ k cmd-"); r.now += 5000; assert_eq!(r.run("cmd+ c cmd-"), COPY); r.run("cmd+ k cmd-"); r.resync(false); assert_eq!(r.run("cmd+ c cmd-"), COPY);
    }
    let mut r = Rig::at(AppKind::Claude, Place::Other); r.run("cmd+ k cmd-"); assert_eq!(r.run("cmd+ c cmd-"), COPY);
}
#[test] fn select_and_delete_stops_when_the_focus_moves() {
    let mut r = Rig::at(AppKind::Explorer, Place::ClassicEdit); assert!(r.run("ctrl+ k+").contains("delete")); assert!(r.run("k+").contains("delete"));
    (r.w.place, r.w.focus) = (Place::Items, 2); assert_eq!(r.run("k+ k+ k- ctrl-"), "ctrl-");
}
#[test] fn release_seen_only_by_an_administrator_window() {
    let mut r = Rig::new(); r.run("cmd+ w+"); r.blind("w- cmd-"); r.resync(false); r.cmds.clear();
    assert_eq!(r.run("q w m"), "q+ q- w+ w- m+ m-"); assert!(r.cmds.is_empty());
    // Command pressed in that window and still held when a normal one comes forward: Windows' view is right, so it stays Command.
    r.blind("cmd+"); r.resync(true); assert_eq!(r.run("c cmd- c"), "ctrl+ c+ c- ctrl- c+ c-"); assert_eq!(r.lone, 0);
}
/// Windows never saw the key that is held, so after a new start its repeats look like typing. cmd+Z would go on as "zzz".
#[test] fn a_held_shortcut_does_not_turn_into_typing() {
    for (keys, k) in [("cmd+ z+ z+", "z"), ("cmd+ v+", "v"), ("cmd+ w+", "w"), ("cmd+ backspace+", "backspace"), ("cmd+ left+ left+", "left"), ("opt+ g+", "g")] {
        let start = || { let mut r = Rig::new(); r.run(keys); r.resync(false); r }; let typed = format!("{k}+ {k}-");
        let mut r = start(); assert_eq!(r.run(&format!("{k}+ {k}+ {k}-")), format!("{k}-"), "{keys}: only a release, which does nothing"); let again = r.run(k); assert!(again == typed || keys == "opt+ g+" && again.contains("'©'"), "{keys}: a new press counts, {again}"); // Windows knows that Option is still held
        // Its release was missed. Another key, or a pause longer than any between two repeats, and it is a new press.
        let mut r = start(); r.phys.clear(); r.w.down.clear(); r.run("x"); assert_eq!(r.run(k), typed, "{keys}"); let mut r = start(); r.phys.clear(); r.w.down.clear(); r.now += 1100; assert_eq!(r.run(k), typed, "{keys}");
    }
    let mut r = Rig::new(); r.run("a+"); r.resync(false); assert_eq!(r.run("a+ a-"), "a+ a-", "a letter goes on repeating");
    // One start after the other, with and without a repeat in between.
    let mut r = Rig::new(); r.run("cmd+ z+ z+"); for _ in 0..3 { r.resync(false); r.resync(false); assert_eq!(r.run("z+ z+"), "") } assert_eq!(r.run("z- z"), "z- z+ z-");
}
#[test] fn hook_dropped_without_a_word() {
    for (before, after) in [("cmd+ c+", "c- cmd-"), ("a+", "a-"), ("shift+ a+", "a- shift-"), ("opt+ g+", "g- opt-")] {
        let mut r = Rig::new(); r.run(before); r.blind(after); assert!(!r.e.stale(r.now, 30_000)); r.now += 30_000;
        if r.e.stale(r.now, 30_000) { r.resync(false) }
        assert!(!r.e.hiding(), "{before}"); assert_eq!(r.run("a q cmd+ c cmd-"), "a+ a- q+ q- ctrl+ c+ c- ctrl-", "{before}"); assert!(r.cmds.is_empty());
    }
}
/// The hook thread's rules of section 9.4: off removes the hook as soon as nothing is hidden, and then Windows' hotkey switches on.
#[test] fn the_shortcut_toggles_every_time() {
    for start_on in [true, false] { for gap in ["", "opt- opt+", "cmd- cmd+"] {
        let (mut r, mut hook) = (Rig::new(), start_on); if !start_on { r.enable(false) }
        let mut on = start_on;
        let go = |r: &mut Rig, hook: &mut bool, k: Vk, down: bool| {
            if *hook {
                r.cmds.clear(); r.press(k, down); if r.cmds.contains(&Cmd::Toggle) { let to = !r.e.enabled(); r.enable(to) }
                if !r.e.enabled() && !r.e.hiding() { *hook = false }
            } else {
                r.now += 10; if down { r.phys.insert(k); } else { r.phys.remove(&k); }
                r.windows(k, down);
                if down && k == vk::ESC && [vk::LCTRL, vk::LALT, vk::LWIN].iter().all(|m| r.w.down.contains(m)) { r.enable(true); r.resync(true); *hook = true }
            }
        };
        for k in [vk::LCTRL, vk::LALT, vk::LWIN] { go(&mut r, &mut hook, k, true) }
        for i in 0..6 {
            go(&mut r, &mut hook, vk::ESC, true); go(&mut r, &mut hook, vk::ESC, true); go(&mut r, &mut hook, vk::ESC, false); on = !on;
            assert_eq!(r.e.enabled(), on, "tap {i}, started {start_on}, {gap}");
            r.now += 40_000 * (i % 2); // slow fingers
            for t in gap.split_whitespace() { go(&mut r, &mut hook, key(&t[..t.len() - 1]), t.ends_with('+')) }
        }
        for k in [vk::LWIN, vk::LALT, vk::LCTRL] { go(&mut r, &mut hook, k, false) }
        assert!(r.w.down.is_empty(), "{:?}", r.w.down.iter().map(|k| name(*k)).collect::<Vec<_>>());
    } }
}
#[test] fn left_option_only() { let mut r = Rig::with(Config { option_chars: mbw_core::config::OptionChars::Left, ..Default::default() }); assert_eq!(r.run("ropt+ g ropt-"), "alt+ g+ g- alt-"); assert!(r.run("opt+ g opt-").contains("'©'")); assert!(r.run("ropt+ left ropt-").contains("ctrl+ left+"), "it is only about the characters"); }
#[test] fn quick_look() {
    let mut r = Rig::at(AppKind::Explorer, Place::Items); assert_eq!(r.run("space"), ""); assert_eq!(r.cmds, [Cmd::QuickLook(QuickLookOp::Toggle)]);
    r.cmds.clear(); assert_eq!(r.run("a space"), "a+ a- space+ space-"); r.w.place = Place::ClassicEdit; r.now += 5000; assert_eq!(r.run("space"), "space+ space-"); assert!(r.cmds.is_empty());
    r.w.place = Place::Items; r.w.ql = true; assert_eq!(r.run("down return esc"), "down+ down-"); assert_eq!(r.cmds, [Cmd::QuickLook(QuickLookOp::SelectionMayHaveMoved), Cmd::QuickLook(QuickLookOp::Close)]);
}
#[test] fn overlay_and_recorder_swallow_everything_but_the_off_switch() {
    let mut r = Rig::new(); r.w.overlay = true; assert_eq!(r.run("a return space esc"), ""); assert_eq!(r.cmds, [OverlayKey::SpaceDown, OverlayKey::SpaceUp, OverlayKey::Esc].map(Cmd::Overlay));
    r.cmds.clear(); r.run("ctrl+ opt+ cmd+ esc cmd- opt- ctrl-"); assert_eq!(r.cmds, [Cmd::Toggle]);
    r.w.overlay = false; r.w.rec = true; r.cmds.clear(); r.run("cmd+ f19 cmd-"); assert_eq!(r.cmds, [Cmd::Recorded("cmd+f19".parse().unwrap())]);
}
#[test] fn off_is_off() {
    let mut r = Rig::new(); r.enable(false); assert_eq!(r.run("cmd+ c cmd- opt+ g opt- f3 ctrl+ a ctrl-"), "WIN+ c+ c- WIN- alt+ g+ g- alt- f3+ f3- ctrl+ a+ a- ctrl-");
    r.cmds.clear(); assert_eq!(r.run("ctrl+ opt+ cmd+ esc cmd- opt- ctrl-"), "ctrl+ alt+ WIN+ mask+ mask- WIN- alt- ctrl-"); assert_eq!((r.cmds.as_slice(), r.lone), (&[Cmd::Toggle][..], 0));
}
#[test] fn win_pressed_while_blind_does_not_stick() {
    let mut r = Rig::new(); r.phys.insert(vk::LWIN); r.windows(vk::LWIN, true); r.press(vk::LWIN, true); assert!(r.w.down.is_empty()); r.press(vk::LWIN, false); assert!(r.w.down.is_empty()); assert_eq!(r.lone, 0);
}
#[test] fn keys_held_while_switching_off_do_not_leak() {
    let mut r = Rig::new(); r.run("ctrl+ opt+ cmd+ esc+"); r.enable(false);
    assert_eq!(r.run("esc+ esc+ cmd- esc-"), ""); r.run("opt- ctrl-"); assert!(r.w.down.is_empty() && !r.e.hiding()); assert_eq!(r.run("esc"), "esc+ esc-");
}
#[test] fn resync_takes_win_away_from_windows_without_a_menu() {
    let mut r = Rig::new(); r.phys.insert(vk::LWIN); r.phys.insert(vk::LSHIFT); r.windows(vk::LWIN, true); r.windows(vk::LSHIFT, true); r.log.clear(); r.resync(false);
    assert_eq!(r.log.join(" "), "mask+ mask- WIN-"); assert_eq!(r.lone, 0); r.run("shift- cmd-"); assert!(r.w.down.is_empty());
}
/// The keys of Magic Utilities, as measured: modifiers first, Tab last, also when they are released.
const MISSION: &str = "cmd+ ~tab+ cmd- ~tab-";
const LAUNCHPAD: &str = "ctrl+ ~opt+ ~tab+ ctrl- ~opt- ~tab-";
const MISSION_KEYS: [Vk; 2] = [vk::LWIN, vk::TAB];
const LAUNCHPAD_KEYS: [Vk; 3] = [vk::LCTRL, vk::LALT, vk::TAB];
const TASK_VIEW: &str = "WIN+ tab+ tab- WIN-";
const START: &str = "ctrl+ alt+ mask+ mask- alt- ctrl- WIN+ WIN-";
/// Windows' own list of windows, as the driver meant it.
const WINDOW_LIST: &str = "ctrl+ alt+ tab+ ctrl- alt- tab-";
fn mu(driver_integration: DriverIntegration) -> Rig { Rig::on(&Config { driver_integration, ..Default::default() }, Driver::MagicUtilities) }

#[test] fn drivers_chords_in_every_app_and_place() {
    for app in APPS { for place in PLACES { for c in [DriverIntegration::Auto, DriverIntegration::MagicUtilities] {
        let mut r = mu(c); (r.w.app, r.w.place) = (app, place); r.w.ql = place == Place::Items;
        for _ in 0..2 { assert_eq!(r.run(MISSION), TASK_VIEW); assert_eq!(r.lone, 0); assert_eq!(r.run(LAUNCHPAD), START); assert_eq!(std::mem::take(&mut r.lone), 1, "the Start menu and nothing else"); }
        assert!(r.cmds.is_empty() && r.w.down.is_empty() && !r.e.hiding(), "{app:?} {place:?}");
        assert_eq!(r.run("f1 f3 f4 f11 opt+ shift+ f2 opt- shift-"), "f1+ f1- f3+ f3- f4+ f4- f11+ f11- alt+ shift+ f2+ f2- alt- shift-", "fn+F3 stays F3"); assert!(r.cmds.is_empty());
    } } }
}
/// Off: the chords do what they do on a Windows keyboard, the bare F-keys are ours, and nothing acts as cmd+Tab.
#[test] fn drivers_chords_with_the_dropdown_on_off() {
    let mut r = mu(DriverIntegration::Off); assert_eq!(r.run(MISSION), TASK_VIEW); assert_eq!(r.run(LAUNCHPAD), WINDOW_LIST); assert_eq!(r.run("ctrl+ ~opt+ ~tab+ tab+ x ctrl- ~opt- ~tab-"), "ctrl+ alt+ tab+ tab+ x+ x- ctrl- alt- tab-");
    assert_eq!((r.cmds.len(), r.lone), (0, 0)); assert_eq!(r.run("f3 f4"), "WIN+ tab+ tab- WIN- WIN+ WIN-"); r.run("f1"); assert_eq!(r.cmds, [Cmd::Brightness(-4)]);
}
#[test] fn everything_passes_while_the_app_is_off() {
    for c in [DriverIntegration::Auto, DriverIntegration::Off] { let mut r = mu(c); r.enable(false); assert_eq!(r.run(MISSION), "WIN+ tab+ WIN- tab-"); assert_eq!(r.run(LAUNCHPAD), WINDOW_LIST); assert_eq!(r.run("cmd+ click wheel cmd-"), "WIN+ click+ click- wheel-120 WIN-"); assert!(r.cmds.is_empty()); }
}
const SWITCH: [Cmd; 2] = [Cmd::Switch(SwitchOp::Open { back: false }), Cmd::Switch(SwitchOp::Commit)];
#[test] fn a_hand_on_command_and_tab_opens_the_app_switcher() {
    for c in [DriverIntegration::Auto, DriverIntegration::Off] {
        let mut r = mu(c); assert_eq!(r.run("cmd+ tab cmd-"), ""); assert_eq!(r.cmds, SWITCH);
        // Command is held and repeats, and Tab happens to follow a repeat at once.
        let mut r = mu(c); assert_eq!(r.run("cmd+ cmd+ cmd+ ~tab+ tab- cmd-"), ""); assert_eq!(r.cmds, SWITCH);
        // Something came in between, or the keys come in another order.
        for keys in ["cmd+ ~shift+ ~tab+ shift- tab- cmd-", "tab+ ~cmd+ tab- cmd-", "cmd+ cmd- ~tab", "ctrl+ opt+ ~tab+ tab- opt- ctrl-", "ctrl+ ~opt+ tab+ tab- opt- ctrl-", "opt+ ~ctrl+ ~tab+ tab- ctrl- opt-", "opt+ ~tab+ tab- opt-"] { let mut r = mu(c); assert!(!r.run(keys).contains("WIN"), "{keys}"); assert_eq!(r.lone, 0); assert!(r.w.down.is_empty()); }
        // The limit itself.
        for (gap, driver) in [(300, true), (1400, true), (4000, true), (4001, false), (8000, false)] {
            let mut r = mu(c); r.driver_press(&MISSION_KEYS, gap); r.driver_release(gap); assert_eq!((r.cmds.is_empty(), r.log.join(" ") == TASK_VIEW), (driver, driver), "{gap}");
        }
    }
    // The hook thread was late: both keys reach it at once, but Windows' time stamps know better.
    let mut r = mu(DriverIntegration::Auto); r.press(vk::LWIN, true); r.now += 50; r.gap = 300; r.press(vk::TAB, true); r.gap = 10_000; assert_eq!(r.run("tab- cmd-"), ""); assert_eq!(r.cmds, SWITCH);
    // Without the driver even the quickest hand is a hand.
    for found in [Driver::None, Driver::Other, Driver::KeyMagic2] { let mut r = Rig::on(&Config::default(), found); assert_eq!(r.run(MISSION), ""); assert_eq!(r.cmds, SWITCH, "{found:?}"); assert_eq!(r.run(LAUNCHPAD), WINDOW_LIST); }
}
/// The edge: a hand that hits both keys within one report of the keyboard. Task View opens once; a hand lets go of Tab first, and from then on it is Command again.
#[test] fn a_hand_as_quick_as_the_driver() {
    let mut r = mu(DriverIntegration::Auto); assert_eq!(r.run("cmd+ ~tab+ tab-"), TASK_VIEW); assert!(r.cmds.is_empty() && r.e.command_held());
    assert_eq!(r.run("tab cmd-"), ""); assert_eq!(r.cmds, SWITCH); assert_eq!(r.run("cmd+ ~tab+ tab- c cmd-"), format!("{TASK_VIEW} ctrl+ c+ c- ctrl-")); assert!(!r.e.hiding());
    let mut r = mu(DriverIntegration::Auto); r.run("ctrl+ ~opt+ ~tab+ tab- cmd+ esc cmd- opt- ctrl-"); assert_eq!(r.cmds, [Cmd::Toggle], "the off switch works from there, too"); assert!(r.w.down.is_empty());
}
#[test] fn a_missed_release_of_a_drivers_key() {
    for chord in CHORDS {
        let mut r = mu(DriverIntegration::Auto); r.driver_press(chord, 1000); r.blind = true; r.driver_release(1000); r.blind = false; r.lone = 0;
        r.run("ctrl+ opt+ cmd+ esc cmd- opt- ctrl-"); assert_eq!(r.cmds, [Cmd::Toggle]); assert!(r.w.down.is_empty()); assert_eq!(r.lone, 0);
    }
    // Command was pressed as well before the hook came back.
    let mut r = mu(DriverIntegration::Auto); r.driver_press(&MISSION_KEYS, 1000); r.blind = true; r.driver_release(1000); r.finger_key(vk::LWIN, true); r.blind = false; r.resync(true); assert_eq!(r.run("c"), "ctrl+ c+ c- ctrl-"); r.finger_key(vk::LWIN, false); assert!(r.w.down.is_empty());
}
/// Its modifiers are nobody's Command, Control or Option while it is held, however long.
#[test] fn typing_while_a_drivers_key_is_held() {
    for option_chars in [OptionChars::Both, OptionChars::Left, OptionChars::Off] { for (press, release) in [("cmd+ ~tab+", "cmd- ~tab-"), ("ctrl+ ~opt+ ~tab+", "ctrl- ~opt- ~tab-")] {
        let mut r = Rig::on(&Config { option_chars, ..Default::default() }, Driver::MagicUtilities); r.run(press); assert_eq!(r.run("tab+ tab+ q w a e g k left esc backspace"), "q+ q- w+ w- a+ a- e+ e- g+ g- k+ k- left+ left- esc+ esc- backspace+ backspace-");
        assert_eq!(r.e.mods(), Mods::NONE); assert!(!r.e.command_held() && !r.e.wants_mouse() && r.e.hiding()); assert_eq!(r.run("click wheel"), "click+ click- wheel-120");
        assert_eq!(r.run("shift+ a shift-"), "shift+ a+ a- shift-"); assert_eq!(r.run(release), ""); assert!(r.cmds.is_empty() && !r.e.hiding() && r.w.down.is_empty());
        assert_eq!(r.run("cmd+ c cmd-"), "ctrl+ c+ c- ctrl-");
    } }
}
#[test] fn drivers_keys_together_with_the_users_modifiers() {
    for (held, name) in [("shift", "shift"), ("rctrl", "ctrl")] {
        let mut r = mu(DriverIntegration::Auto); r.run(&format!("{held}+"));
        assert_eq!(r.run(MISSION), format!("{name}- {TASK_VIEW} {name}+")); assert_eq!(r.run(LAUNCHPAD), START.replace("WIN+ WIN-", &format!("{name}- WIN+ WIN- {name}+"))); assert_eq!(r.lone, 1);
        r.run(&format!("{held}-")); assert!(r.w.down.is_empty());
    }
    let mut r = mu(DriverIntegration::Auto); r.run("ropt+"); r.run(MISSION); r.run(LAUNCHPAD); assert_eq!(r.w.down, [vk::RALT].into()); r.run("ropt-"); assert_eq!((r.lone, r.w.down.len(), r.cmds.len()), (1, 0, 0), "only the Start menu");
    // The other Command key is held: it stays Command, and an open switcher neither moves nor closes.
    let mut r = mu(DriverIntegration::Auto); r.run("rcmd+"); assert_eq!(r.run(MISSION), TASK_VIEW); assert!(r.e.command_held()); r.run("tab"); assert_eq!(r.run(&format!("{MISSION} {LAUNCHPAD}")), "ctrl+ alt+ ctrl- mask+ mask- alt-"); assert_eq!(r.cmds, SWITCH[..1]); r.run("rcmd-"); assert_eq!(r.cmds, SWITCH);
}
#[test] fn drivers_keys_while_the_keyboard_is_lent() {
    let mut r = mu(DriverIntegration::Auto); r.w.overlay = true; for k in [MISSION, LAUNCHPAD] { assert!(!r.run(k).contains("WIN")); } assert_eq!((r.cmds.len(), r.lone, r.w.down.len()), (0, 0, 0));
    r.w.overlay = false; r.w.rec = true; r.run(MISSION); r.run(LAUNCHPAD); assert_eq!(r.cmds, [Cmd::Recorded("tab".parse().unwrap()); 2]); assert_eq!((r.lone, r.w.down.len()), (0, 0));
    r.w.rec = false; assert_eq!(r.run("ropt+ tab cmd+ ~tab+ cmd- ~tab- right ropt-"), "alt+ tab+ tab- right+ right- alt-", "Windows' own switcher keeps its Alt"); 
}
/// Every shortcut that the settings window accepts while it records must switch the app when the same keys are pressed again. A driver's key sends its chord, not F3
/// or F4, so nothing with it may be accepted.
#[test] fn what_can_be_recorded_with_a_drivers_key_works() {
    for c in [DriverIntegration::Auto, DriverIntegration::MagicUtilities, DriverIntegration::Off] { for (chord, held) in [(MISSION, "ctrl opt"), (MISSION, "rctrl ropt shift"), (MISSION, "rcmd opt"), (LAUNCHPAD, "rctrl ropt"), (LAUNCHPAD, "rcmd ropt"), ("f3", "ctrl opt"), ("f4", "rctrl cmd"), ("f19", "")] {
        let keys = format!("{} {chord} {}", held.split_whitespace().map(|m| format!("{m}+")).collect::<Vec<_>>().join(" "), held.split_whitespace().map(|m| format!("{m}-")).collect::<Vec<_>>().join(" "));
        let mut r = mu(c); r.w.rec = true; r.run(&keys); let [Cmd::Recorded(got)] = r.cmds[..] else { panic!("{keys}: {} commands", r.cmds.len()) }; assert!(r.w.down.is_empty() && r.lone == 0, "{keys}");
        let accepted = Config { driver_integration: c, toggle: got, ..Default::default() }.check(); assert_eq!(accepted.is_ok(), chord.starts_with('f'), "{keys} gives {got}");
        if let Ok(config) = accepted { let mut r = Rig::on(&config, Driver::MagicUtilities); r.run(&keys); assert_eq!(r.cmds, [Cmd::Toggle], "{keys}"); }
    } }
}
/// Installing, removing, the dropdown and the switch, each from every state to every other, while a key is held. What is down keeps its treatment, nothing
/// gets stuck, and the next key follows the new rules.
#[test] fn every_change_while_a_key_is_held() {
    let mut states = vec![];
    for driver_integration in [DriverIntegration::Auto, DriverIntegration::MagicUtilities, DriverIntegration::Off] { for top_row in [TopRow::Media, TopRow::Function] { for found in [Driver::None, Driver::Other, Driver::KeyMagic2, Driver::MagicUtilities] { for apple in [true, false] {
        let c = Config { driver_integration, top_row, ..Default::default() }; states.push((Rules::new(&c, apple, found, true), Integration::new(&c, apple, found), format!("{driver_integration:?} {top_row:?} {found:?} {apple}")));
    } } } }
    assert_eq!(states.len(), 48);
    for (from, _, a) in &states { for (to, now, b) in &states {
        for (press, release) in [("f1+ f1+", "f1+ f1-"), ("f3+", "f3+ f3-"), ("f4+", "f4+ f4-"), ("cmd+", "cmd-"), ("cmd+ tab+", "tab+ tab- cmd-"), ("cmd+ ~tab+", "tab+ cmd- ~tab-"), ("ctrl+ ~opt+ ~tab+", "tab+ ctrl- ~opt- ~tab-"), ("cmd+", "~tab+ cmd- ~tab-"), ("ctrl+ ~opt+", "~tab+ ctrl- ~opt- ~tab-"), ("cmd+ click+", "cmd- click-"), ("eject+ eject+", "eject+ eject-"), ("numlock+", "numlock+ numlock-"), ("pad1+", "pad1+ pad1-")] {
            let at = format!("{press} from {a} to {b}");
            let mut r = Rig::new(); r.e.set_rules(*from); r.run(press); let seen = r.w.down.clone(); r.e.set_rules(*to); assert_eq!(r.w.down, seen);
            let held = press == "cmd+"; assert!(!held || r.e.command_held()); if release == "cmd-" { assert_eq!(r.run("c"), "ctrl+ c+ c- ctrl-", "{at}") }
            r.run(release); assert!(r.w.down.is_empty() && !r.e.hiding() && !r.button && !r.e.wants_mouse(), "{at}: stuck");
            r.cmds.clear(); r.lone = 0;
            let (f3, f4, mission, launchpad) = (r.run("f3"), r.run("f4"), r.run(MISSION), r.run(LAUNCHPAD));
            let ours = now.row != Row::Function; assert_eq!((f3.as_str(), f4.as_str()), if ours { (TASK_VIEW, "WIN+ WIN-") } else { ("f3+ f3-", "f4+ f4-") }, "{at}");
            match now.chords {
                DriverChords::Typed => { assert_eq!((mission.as_str(), launchpad.as_str()), ("", WINDOW_LIST), "{at}"); assert_eq!(r.cmds, SWITCH, "{at}") }
                DriverChords::Act => { assert_eq!((mission.as_str(), launchpad.as_str()), (TASK_VIEW, START), "{at}"); assert!(r.cmds.is_empty(), "{at}") }
                DriverChords::LeaveToWindows => { assert_eq!((mission.as_str(), launchpad.as_str()), (TASK_VIEW, WINDOW_LIST), "{at}"); assert!(r.cmds.is_empty(), "{at}") }
            }
            r.cmds.clear(); r.run("f1"); assert_eq!(r.cmds.len(), (now.row == Row::Media) as usize, "{at}: brightness");
            r.cmds.clear(); let ejects = to.eject; assert_eq!(r.run("eject"), if ejects { "" } else { "ins+ ins-" }, "{at}"); assert_eq!(r.cmds.len(), ejects as usize, "{at}"); assert_eq!(ejects, now.hears_eject()); assert_eq!(r.run("pad1"), "num1+ num1-", "{at}");
            assert!(r.w.down.is_empty() && !r.e.hiding(), "{at}");
        }
    } }
}

// ---- Eject, Clear and the number pad ----

const EJECT: [(&[&str], Cmd); 4] = [(&[], Cmd::EjectDrives), (&["ctrl"], Cmd::PowerDialog), (&["ctrl", "shift"], Cmd::DisplaysOff), (&["opt", "cmd"], Cmd::Sleep)];
fn held(names: &[&str], sign: char) -> String { names.iter().map(|n| format!("{n}{sign}")).collect::<Vec<_>>().join(" ") }
/// Every set of modifiers, left and right, in every program and place. Never twice for one press, and Insert never reaches the program.
#[test] fn eject_does_its_four_things_everywhere() {
    for app in APPS { for place in PLACES { for right in [false, true] { for m in 0..16u8 {
        let mods: Vec<&str> = [("cmd", "rcmd"), ("ctrl", "rctrl"), ("opt", "ropt"), ("shift", "rshift")].iter().enumerate().filter(|(i, _)| m >> i & 1 != 0).map(|(_, (l, r))| if right { *r } else { *l }).collect();
        let want: Vec<Cmd> = EJECT.iter().filter(|(k, _)| k.len() == mods.len() && k.iter().all(|k| mods.iter().any(|m| m.trim_start_matches('r') == *k))).map(|(_, c)| *c).collect();
        let mut r = mu(DriverIntegration::Auto); (r.w.app, r.w.place, r.w.ql) = (app, place, place == Place::Items);
        let log = r.run(&format!("{} eject+ eject+ eject+ eject- {}", held(&mods, '+'), held(&mods, '-')));
        assert_eq!(r.cmds, want, "{mods:?} {app:?} {place:?}"); assert!(!log.contains("ins"), "{log}"); assert!(r.w.down.is_empty() && !r.e.hiding() && r.lone == 0);
    } } } }
}
/// Displays off and sleep come with the last release, whichever key that is. The other two come at once.
#[test] fn displays_off_and_sleep_wait_for_the_hand() {
    for (mods, want) in EJECT {
        let keys: Vec<&str> = mods.iter().copied().chain(["eject"]).collect();
        let orders: Vec<Vec<usize>> = match keys.len() { 1 => vec![vec![0]], 2 => vec![vec![0, 1], vec![1, 0]], _ => vec![vec![0, 1, 2], vec![0, 2, 1], vec![1, 0, 2], vec![1, 2, 0], vec![2, 0, 1], vec![2, 1, 0]] };
        for order in orders {
            let mut r = mu(DriverIntegration::Auto); r.run(&format!("{} eject+ eject+", held(mods, '+'))); let wait = mods.len() == 2; assert_eq!(r.cmds.len(), !wait as usize);
            for (n, i) in order.iter().enumerate() { if wait { assert!(r.cmds.is_empty(), "{n} of {order:?}") } r.run(&format!("{}-", keys[*i])); }
            assert_eq!(r.cmds, [want], "{order:?}"); assert!(r.w.down.is_empty() && !r.e.hiding()); r.run("cmd+ c cmd- opt+ opt- eject- a"); assert_eq!(r.cmds, [want]);
        }
    }
}
#[test] fn a_waiting_sleep_can_be_forgotten() {
    let sleep = |then: &str| { let mut r = mu(DriverIntegration::Auto); r.run("opt+ cmd+ eject"); r.run(then); r };
    assert_eq!(sleep("cmd- opt-").cmds, [Cmd::Sleep]); assert_eq!(sleep("shift+ shift- cmd- opt-").cmds, [Cmd::Sleep]);
    // The hand went on to something else. A second Eject counts anew, with the modifiers of now.
    let mut r = sleep("c cmd- opt- a"); assert!(r.cmds.is_empty()); assert_eq!(r.run("a"), "a+ a-"); assert_eq!(sleep("left cmd- opt-").cmds, []); assert_eq!(sleep("numlock cmd- opt-").cmds, []);
    assert_eq!(sleep("eject cmd- opt-").cmds, [Cmd::Sleep]); assert_eq!(sleep("cmd- eject opt-").cmds, []); assert_eq!(sleep("opt- cmd- ctrl+ shift+ eject ctrl- shift-").cmds, [Cmd::Sleep, Cmd::DisplaysOff]);
    // Too long ago, switched off, locked.
    for (ms, want) in [(9_000, vec![Cmd::Sleep]), (10_000, vec![])] { let mut r = sleep(""); r.now += ms; r.run("cmd- opt-"); assert_eq!(r.cmds, want, "{ms}"); }
    let mut r = sleep(""); r.now += 9_000; r.run("eject"); r.now += 9_000; r.run("cmd- opt-"); assert_eq!(r.cmds, [Cmd::Sleep]);
    let mut r = sleep(""); r.enable(false); r.run("cmd- opt-"); r.enable(true); r.run("a"); assert!(r.cmds.is_empty()); let mut r = sleep(""); r.resync(true); r.run("cmd- opt- a"); assert!(r.cmds.is_empty());
    // Option was released where the hook does not see it. The next key finds out, also if that is only a release.
    let mut r = mu(DriverIntegration::Auto); r.run("opt+ cmd+ eject+ cmd-"); r.blind("opt-"); r.run("eject-"); assert_eq!(r.cmds, [Cmd::Sleep]); let mut r = sleep("cmd-"); r.blind("opt-"); assert!(r.cmds.is_empty()); r.run("shift+ shift-"); assert_eq!(r.cmds, [Cmd::Sleep]); assert!(r.w.down.is_empty());
    // Command's release is missed: nothing happens, however long it takes.
    let mut r = sleep(""); r.blind = true; r.finger_key(vk::LWIN, false); r.phys.remove(&vk::LWIN); r.blind = false; r.run("opt- shift+ shift-"); assert!(r.cmds.is_empty());
}
/// Without the driver, with another driver, with the dropdown or the switch on off, and while the app is off, Insert is Insert. So is Insert that we send ourselves.
#[test] fn insert_stays_insert() {
    let paste = "ins+ ins- ins+ ins- shift+ ins+ ins- shift- ctrl+ ins+ ins- ctrl-"; let keys = "eject eject shift+ eject shift- ctrl+ eject ctrl-";
    for (c, found) in [(Config::default(), Driver::None), (Config::default(), Driver::Other), (Config::default(), Driver::KeyMagic2), (Config { driver_integration: DriverIntegration::MagicUtilities, ..Default::default() }, Driver::None), (Config { driver_integration: DriverIntegration::Off, ..Default::default() }, Driver::MagicUtilities), (Config { insert_is_eject: false, ..Default::default() }, Driver::MagicUtilities)] {
        let mut r = Rig::on(&c, found); assert_eq!(r.run(keys), paste, "{found:?}"); assert!(r.cmds.is_empty());
    }
    let mut r = mu(DriverIntegration::Auto); r.enable(false); assert_eq!(r.run(keys), paste); assert!(r.cmds.is_empty()); r.run("eject+"); r.enable(true); assert_eq!(r.run("eject+ eject-"), "ins+ ins-", "pressed while the app was off"); assert!(r.cmds.is_empty());
    let mut r = mu(DriverIntegration::Auto); r.run("eject+"); r.enable(false); assert_eq!(r.run("eject+ eject- eject"), "ins+ ins-"); assert_eq!(r.cmds, [Cmd::EjectDrives]);
    let mut r = mu(DriverIntegration::Auto); r.w.app = AppKind::WindowsTerminal; assert_eq!(r.run("cmd+ c v cmd-"), "ctrl+ ins+ ins- ctrl- shift+ ins+ ins- shift-");
}
/// The screenshot overlay, the app switcher, Windows' own switcher and the shortcut recorder: Eject is hidden and does nothing. A waiting accent waits on.
#[test] fn eject_while_the_keyboard_is_lent() {
    let all = "eject ctrl+ eject ctrl- ctrl+ shift+ eject shift- ctrl- opt+ cmd+ eject cmd- opt-";
    let mut r = mu(DriverIntegration::Auto); r.w.overlay = true; assert!(!r.run(all).contains("ins")); assert!(r.cmds.is_empty()); r.w.overlay = false; r.run("a"); assert!(r.cmds.is_empty(), "not later, either");
    let mut r = mu(DriverIntegration::Auto); r.run("cmd+ tab eject opt+ eject opt- cmd-"); assert_eq!(r.cmds, SWITCH); let mut r = mu(DriverIntegration::Auto); r.run("cmd+ tab esc eject cmd-"); assert_eq!(r.cmds.len(), 2);
    let mut r = mu(DriverIntegration::Auto); assert_eq!(r.run("opt+ tab eject right opt-"), "alt+ tab+ tab- right+ right- alt-"); assert!(r.cmds.is_empty());
    let mut r = mu(DriverIntegration::Auto); r.w.rec = true; r.run("ctrl+ opt+ eject opt- ctrl-"); let [Cmd::Recorded(c)] = r.cmds[..] else { panic!() }; assert!(Config { toggle: c, ..Default::default() }.check().is_err());
    let mut r = mu(DriverIntegration::Auto); assert!(!r.run("opt+ e opt- eject").contains(['i', '\''])); assert_eq!(r.run("e"), "'é'");
}
#[test] fn clear_in_programs() {
    for sheet in [false, true] { for c in [Driver::None, Driver::MagicUtilities] { for place in [Place::Other, Place::Items, Place::List, Place::Menu, Place::ClassicEdit] { for app in APPS.into_iter().chain([AppKind::Calculator, AppKind::Excel]) {
        let mut r = Rig::on(&Config::default(), c); (r.w.app, r.w.place, r.w.sheet) = (app, place, sheet);
        let what = match app { AppKind::Calculator => "esc", AppKind::Firefox | AppKind::Chromium if sheet && place != Place::Menu => "delete", AppKind::Excel if matches!(place, Place::Other | Place::ClassicEdit) => "delete", _ => "clear" }; let tap = format!("{what}+ {what}-");
        assert_eq!(r.run("numlock"), tap, "{app:?} {place:?}"); assert_eq!(r.run("shift+ numlock shift-"), format!("shift+ shift- {tap} shift+ shift-"), "never shift+Delete"); assert_eq!(r.run("numlock+ numlock+ numlock+ numlock-"), tap, "once");
        for (keys, want) in [("cmd+ numlock cmd-", ""), ("opt+ numlock opt-", "alt+ mask+ mask- alt-"), ("ctrl+ numlock ctrl-", "ctrl+ pause+ pause- ctrl-")] { assert_eq!(r.run(keys), want, "with ctrl Windows makes another key of it"); } assert!(r.cmds.is_empty() && r.w.down.is_empty() && !r.e.hiding());
    } } } }
}
/// After each event, also a repeat, both notes say what they said before.
#[test] fn clear_never_changes_num_lock() {
    for on in [false, true] { for first in [[true, false], [false, true], [true, true], [false, false]] {
        let start = |c: bool| { let mut r = Rig::new(); r.enable(c); for (l, f) in r.num.iter_mut().zip(first) { (l.on, l.first) = (on, f) } r };
        let mut r = start(true); let same = |r: &Rig, at: &str| assert!(r.num.iter().all(|l| l.on == on), "{at} {first:?} {on}");
        for keys in ["numlock+", "numlock+", "numlock+", "numlock-", "numlock+", "numlock-", "shift+", "numlock+", "shift-", "numlock-", "cmd+", "numlock", "cmd-", "opt+", "numlock", "opt-", "ctrl+", "numlock", "ctrl-", "numlock+", "ctrl+", "numlock-", "ctrl-", "numlock", "ctrl+", "numlock+", "ctrl-", "numlock-", "numlock"] { r.run(keys); same(&r, keys) }
        for lent in 0..5 { match lent { 0 => r.w.overlay = true, 1 => (r.w.overlay, r.w.rec) = (false, true), 2 => { r.w.rec = false; r.run("cmd+ tab"); } 3 => { r.run("esc"); } _ => { r.run("cmd- opt+ tab"); } } r.run("numlock+"); same(&r, "lent"); r.run("numlock+ numlock-"); same(&r, "lent"); } r.run("opt-"); assert!(r.w.down.is_empty());
        // Switched off while it is held.
        let mut r = start(true); r.run("numlock+"); r.enable(false); assert!(r.e.hiding(), "the hook stays"); assert_eq!(r.run("numlock+ numlock-"), ""); same(&r, "off"); assert!(!r.e.hiding());
        // Off: it is Num Lock again.
        let mut r = start(false); assert_eq!(r.run("numlock"), "numlock+ numlock-"); assert!(r.num.iter().all(|l| l.on != on));
    } }
}
#[test] fn clear_while_the_keyboard_is_lent() {
    let mut r = Rig::new(); r.w.overlay = true; assert_eq!(r.run("numlock"), ""); (r.w.overlay, r.w.rec) = (false, true); r.run("numlock"); let [Cmd::Recorded(c)] = r.cmds[..] else { panic!() }; assert!(Config { toggle: c, ..Default::default() }.check().is_err());
    let mut r = Rig::new(); r.run("cmd+ tab"); assert_eq!(r.run("numlock"), ""); r.run("cmd-"); assert_eq!(r.cmds, SWITCH);
    let mut r = Rig::new(); assert!(!r.run("opt+ e opt- numlock").contains('\'')); assert_eq!(r.run("e"), "e+ e-", "Clear also clears a waiting accent"); let mut r = Rig::new(); assert_eq!(r.run("opt+ tab numlock right opt-"), "alt+ tab+ tab- right+ right- alt-");
}
/// Windows calls a key by another name when it is released with Control held, and the other way round. It must work again the next time.
#[test] fn clear_with_control_in_between() {
    for keys in ["numlock+ ctrl+ numlock- ctrl-", "numlock+ rctrl+ numlock- rctrl-", "ctrl+ numlock+ ctrl- numlock-"] { let mut r = Rig::new(); r.run(keys); assert!(r.w.down.is_empty() && !r.e.hiding(), "{keys}"); assert_eq!(r.run("numlock"), "clear+ clear-"); }
}
/// Digits on every keyboard, in every program, with Num Lock on and off, with Shift pressed and released at any moment.
#[test] fn the_number_pad_always_types_digits() {
    for apple in [true, false] { for on in [true, false] { for app in APPS { for place in PLACES { for (c, ..) in PAD {
        let new = || { let mut r = Rig::at(app, place); r.e.set_rules(Rules::new(&Config::default(), apple, Driver::None, true)); r.num.iter_mut().for_each(|l| l.on = on); r };
        let digit = format!("num{c}+"); let (mut r, at) = (new(), format!("{c} {on} {app:?} {place:?}"));
        for keys in ["pad", "shift+ pad shift-", "shift+ pad+ shift- pad-", "pad+ shift+ pad- shift-", "rshift+ pad+ rshift- pad-", "shift+ rshift+ pad shift- rshift-"] {
            let keys = keys.split(' ').map(|k| k.replace("pad", &format!("pad{c}"))).collect::<Vec<_>>().join(" "); let log = r.run(&keys);
            assert_eq!(log.matches(&digit).count(), 1, "{keys} gave {log}, {at}"); for (.., cursor) in PAD { assert!(!log.contains(&format!("{}+", name(cursor))), "{keys} gave {log}, {at}"); }
            assert!(r.w.down.is_empty() && !r.e.hiding() && r.cmds.is_empty(), "{keys}: stuck, {at}");
        }
        // Held: it repeats. And the cursor key of the same name is still itself afterwards.
        assert_eq!(r.run(&format!("pad{c}+ pad{c}+ pad{c}+ pad{c}-")).matches(&digit).count(), 3, "{at}"); if c == '1' { assert_eq!(r.run("shift+ pad1+ shift- pad1- end"), if on { "shift+ shift- num1+ num1- end+ end-" } else { "shift+ shift- num1+ num1- shift+ shift- end+ end-" }); }
        let log = r.run(&format!("ctrl+ pad{c} ctrl-")); assert_eq!(log, format!("ctrl+ num{c}+ num{c}- ctrl-"), "{at}");
        // With Option it is the digit with Alt, for Windows' Alt codes: with Num Lock off the 4 would otherwise be Alt+Left. With Command only cmd+0 is a shortcut.
        let log = r.run(&format!("opt+ pad{c} opt-")); assert_eq!(log, format!("alt+ num{c}+ num{c}- alt-"), "{at}");
        let log = new().run(&format!("cmd+ pad{c} cmd-")); assert_eq!(log, if c == '0' && !app.is_terminal() { "ctrl+ num0+ num0- ctrl-" } else { "" }, "{at}");
    } } } } }
    // An accent is waiting, the app switcher is open, a preview, a name being typed in a list of files.
    let mut r = Rig::new(); assert!(r.run("opt+ e opt- pad1").ends_with("'´' num1+ num1-")); r.run("cmd+ tab pad4 pad6 cmd-"); assert_eq!(r.cmds, SWITCH);
    let mut r = Rig::at(AppKind::Explorer, Place::Items); assert_eq!(r.run("pad1 space"), "num1+ num1- space+ space-"); assert!(r.cmds.is_empty()); r.w.ql = true; r.run("pad1"); assert_eq!(r.cmds, [Cmd::QuickLook(QuickLookOp::SelectionMayHaveMoved)]);
    // The real cursor key of the same name is held: they are two keys.
    let mut r = Rig::new(); assert_eq!(r.run("left+ pad4+ pad4+ pad4- left+ left-"), "left+ num4+ num4- left- num4+ num4- left+ left-"); assert!(r.w.down.is_empty() && !r.e.hiding());
    // A whole Alt code. Nothing comes between its digits, or Windows would forget it.
    let mut r = Rig::new(); assert_eq!(r.run("opt+ pad0 pad1 pad6 pad4 opt-"), "alt+ num0+ num0- num1+ num1- num6+ num6- num4+ num4- alt-");
    // Option is released first. The digit does not repeat then, and the next press is an ordinary one.
    let mut r = Rig::new(); assert_eq!(r.run("opt+ pad.+ opt- pad.+ pad.+ pad.- pad."), "alt+ num.+ num.- alt- num.+ num.-"); assert!(r.w.down.is_empty() && !r.e.hiding());
    // The on/off shortcut can lie on the number pad: it is recorded from the real End key, and Windows' hotkey also hears the other one.
    let mut r = Rig::with(Config { toggle: "ctrl+option+end".parse().unwrap(), ..Default::default() }); r.enable(false); r.blind("ctrl+ opt+"); r.blind = true; r.pad('1', true); r.blind = false; r.enable(true); r.resync(true); assert_eq!(r.run("pad1+ pad1+ pad1- opt- ctrl-"), "end- mask+ mask- alt- ctrl-"); assert!(r.cmds.is_empty() && !r.e.hiding() && r.w.down.is_empty()); assert_eq!(r.run("end"), "end+ end-");
    // Off: Windows' business.
    let mut r = Rig::new(); r.enable(false); assert_eq!(r.run("pad1 numlock pad1"), "end+ end- numlock+ numlock- num1+ num1-");
}

// ---- The mouse ----

const PRESS: &str = "ctrl+ mask+ mask- click+ ctrl-";
const RELEASE: &str = "ctrl+ mask+ mask- click- ctrl-";
#[test] fn command_click_and_command_scroll() {
    for app in APPS { for place in PLACES { let mut r = Rig::at(app, place);
        assert_eq!(r.run("click wheel"), "click+ click- wheel-120");
        assert_eq!(r.run("cmd+ click cmd-"), format!("{PRESS} {RELEASE}"));
        assert_eq!(r.run("cmd+ click click cmd-"), format!("{PRESS} {RELEASE} {PRESS} {RELEASE}")); // a double click
        assert_eq!(r.run("cmd+ wheel hwheel cmd-"), "ctrl+ mask+ mask- wheel-120 ctrl- ctrl+ mask+ mask- hwheel-120 ctrl-");
        assert!(r.cmds.is_empty() && !r.e.wants_mouse());
    } }
    let mut r = Rig::new(); assert_eq!(r.run("rcmd+ click rcmd-"), format!("{PRESS} {RELEASE}"));
    assert_eq!(r.run("shift+ cmd+ click wheel cmd- shift-"), format!("shift+ {PRESS} {RELEASE} ctrl+ mask+ mask- wheel-120 ctrl- shift-"));
    assert_eq!(r.run("opt+ cmd+ click cmd- opt-"), format!("alt+ {PRESS} {RELEASE} alt-")); assert_eq!(r.lone, 0);
    for m in ["ctrl", "rctrl"] { assert_eq!(r.run(&format!("{m}+ cmd+ click wheel cmd- {m}-")), "ctrl+ click+ click- wheel-120 ctrl-", "Windows sees the user's own Control already"); }
    let mut r = Rig::with(Config { command_mouse: false, ..Default::default() }); assert_eq!(r.run("cmd+ click wheel cmd-"), "click+ click- wheel-120"); r.run("cmd+"); assert!(!r.e.wants_mouse());
    // The mouse hook may still be there for a moment after the setting has changed.
    for ev in [MouseEvent::Button { down: true, x: 0, y: 0 }, MouseEvent::Wheel { delta: 1, horizontal: false }] { assert_eq!(r.e.on_mouse(ev, &mut r.w, &mut Out::default()), Verdict::Pass); }
}
#[test] fn a_click_keeps_what_its_press_got() {
    let mut r = Rig::new(); assert_eq!(r.run("cmd+ click+ cmd- click-"), format!("{PRESS} {RELEASE}")); assert_eq!(r.run("click+ cmd+ click- cmd-"), "click+ click-");
    assert_eq!(r.run("cmd+ click+ cmd- a"), format!("{PRESS} a+ a-"), "Control is not down while the button is held"); assert!(r.e.wants_mouse()); r.run("click-"); assert!(!r.e.wants_mouse());
    r.run("cmd+ click+"); r.e.set_rules(Rules { mouse: false, ..Rules::new(&Config::default(), true, Driver::None, true) }); assert!(r.e.wants_mouse()); assert_eq!(r.run("click- cmd-"), RELEASE);
    // The user presses Control in the meantime: it must not be let go of for him.
    let mut r = Rig::new(); r.run("cmd+ click+ ctrl+"); assert_eq!(r.run("click-"), "click-"); assert_eq!(r.w.down, [vk::LCTRL].into()); r.run("ctrl- cmd-"); assert!(r.w.down.is_empty());
}
/// Ctrl+drag copies files on Windows, cmd+drag moves them on a Mac.
#[test] fn a_drag_never_sees_control() {
    let mut r = Rig::new(); r.w.dragging = true; assert_eq!(r.run("cmd+ click+ move cmd- click-"), format!("{PRESS} click-")); assert_eq!(r.run("cmd+ click+ move wheel click- cmd-"), format!("{PRESS} wheel-120 click-"));
    assert_eq!(r.run("cmd+ click+ slip click- cmd-"), format!("{PRESS} click-")); assert_eq!(r.run("cmd+ click+ shake click- cmd-"), format!("{PRESS} {RELEASE}"), "a hand is never quite still");
    r.run("cmd+ click+ move"); r.step(-50); assert_eq!(r.run("click- cmd-"), "click-", "there and back is a drag as well");
    // Nobody says that something is dragged: because the program does it by itself, or because it is slow. Far away it is one all the same.
    r.w.dragging = false; assert_eq!(r.run("cmd+ click+ move move click- cmd-"), format!("{PRESS} click-"));
    // Files, before Explorer has begun to drag them. Anywhere in these programs.
    for app in [AppKind::Explorer, AppKind::Dialog, AppKind::Excel] { for place in PLACES { let mut r = Rig::at(app, place); assert_eq!(r.run("cmd+ click+ slip click- cmd-"), format!("{PRESS} click-"), "{app:?}"); assert_eq!(r.run("cmd+ click+ shake click- cmd-"), format!("{PRESS} {RELEASE}")); } }
}
/// The hand slips a little while it clicks on a link. Without Control at the release the page would open it in the same tab.
#[test] fn a_click_that_slips_is_still_a_command_click() {
    for app in [AppKind::Normal, AppKind::Tabs, AppKind::Firefox, AppKind::Chromium, AppKind::CodeEditor, AppKind::Claude, AppKind::Mail] {
        let mut r = Rig::at(app, Place::Other); for keys in ["cmd+ click+ slip click- cmd-", "cmd+ click+ slip cmd- click-", "cmd+ click+ move click- cmd-"] { assert_eq!(r.run(keys), format!("{PRESS} {RELEASE}"), "{app:?} {keys}"); }
        r.run("cmd+ click+ slip ctrl+"); assert_eq!(r.run("click-"), "click-", "the user's own Control"); r.run("ctrl- cmd-"); assert!(r.w.down.is_empty() && !r.e.wants_mouse());
    }
}
#[test] fn clicks_stay_plain_where_they_belong_to_somebody_else() {
    let plain = "click+ click- wheel-120";
    let mut r = Rig::new(); r.w.overlay = true; r.run("cmd+"); assert_eq!(r.run("click wheel"), plain, "screenshot"); (r.w.overlay, r.w.rec) = (false, true); assert_eq!(r.run("click wheel"), plain, "recording a shortcut");
    (r.w.rec, r.w.higher) = (false, true); assert_eq!(r.run("click wheel"), plain, "a window that would refuse ours"); r.w.higher = false; r.run("click+"); r.w.higher = true; assert_eq!(r.run("click-"), "click-"); assert!(!r.e.clicking()); r.w.higher = false;
    r.run("tab"); assert_eq!(r.run("click wheel"), plain, "app switcher"); r.run("esc"); assert_eq!(r.run("click wheel"), plain, "closed with Esc, Command still held"); r.run("cmd- cmd+"); assert_eq!(r.run("click"), format!("{PRESS} {RELEASE}")); r.run("cmd-");
    let mut r = Rig::new(); assert_eq!(r.run("cmd+ ` click"), format!("{PRESS} {RELEASE}")); // cycling windows shows nothing to click on
}
/// Off, lock and a dropped hook in the middle of a click: the real release passes and that is all.
#[test] fn a_click_that_is_interrupted() {
    for how in 0..4 {
        let mut r = Rig::new(); assert_eq!(r.run("cmd+ click+"), PRESS);
        match how { 0 => r.enable(false), 1 => r.resync(false), 2 => { r.enable(false); r.enable(true) } _ => r.e.forget_click() }
        assert!(!r.e.clicking()); assert_eq!(r.run("click-"), "click-", "{how}"); r.run("cmd-"); assert!(!r.button && r.w.down.is_empty() && !r.e.wants_mouse());
    }
    // The release was missed. The next press starts afresh.
    let mut r = Rig::new(); r.run("cmd+ click+"); (r.finger, r.button) = (false, false); assert_eq!(r.run("cmd- click"), "click+ click-"); assert!(!r.e.wants_mouse());
}

#[test] fn plain_key_stays_plain() { let mut r = Rig::new(); assert_eq!(r.run("q+ cmd+ q+ q- cmd-"), "q+ q+ q-"); assert!(r.cmds.is_empty()); }
#[test] fn chord_key_does_not_type_after_command_is_released() { let mut r = Rig::new(); assert_eq!(r.run("cmd+ z+ z+ cmd- z+ z+ z-"), "ctrl+ z+ z- ctrl- ctrl+ z+ z- ctrl-"); }

fn keys() -> impl Strategy<Value = Vk> {
    prop_oneof![4 => prop::sample::select(vec![vk::LWIN, vk::RWIN, vk::LCTRL, vk::RCTRL, vk::LALT, vk::RALT, vk::LSHIFT, vk::RSHIFT]),
        5 => prop::sample::select(vec![vk::TAB, vk::ESC, vk::SPACE, vk::RETURN, vk::LEFT, vk::UP, vk::BACK, vk::DELETE, vk::GRAVE, vk::F1, vk::F3, vk::F4, vk::F12, Vk(b'A'), Vk(b'C'), Vk(b'E'), Vk(b'G'), Vk(b'K'), Vk(b'L'), Vk(b'Q'), Vk(b'W'), Vk(b'Z'), Vk(b'4'), vk::COMMA, vk::PGUP, vk::INSERT, vk::INSERT, vk::NUM_LOCK])]
}
const APPS: [AppKind; 6] = [AppKind::Normal, AppKind::WindowsTerminal, AppKind::Explorer, AppKind::OwnKeys, AppKind::Mintty, AppKind::CodeEditor];
const PLACES: [Place; 6] = [Place::Other, Place::Items, Place::Tree, Place::Menu, Place::ClassicEdit, Place::Desktop];
/// Every driver, dropdown choice and position of the switch.
fn any_rules(n: usize) -> Rules {
    let c = Config { driver_integration: [DriverIntegration::Auto, DriverIntegration::MagicUtilities, DriverIntegration::Off][n % 3], top_row: [TopRow::Media, TopRow::Function][n / 3 % 2], command_mouse: n % 7 != 0, insert_is_eject: n % 13 != 0, ..Default::default() };
    Rules::new(&c, n % 11 != 0, [Driver::MagicUtilities, Driver::None, Driver::MagicUtilities, Driver::KeyMagic2, Driver::Other][n % 5], true)
}
const CHORDS: [&[Vk]; 2] = [&MISSION_KEYS, &LAUNCHPAD_KEYS];
proptest! {
    #![proptest_config(ProptestConfig::with_cases(20_000))]
    /// Random typing, clicks and driver's keys, app changes, new rules, on/off, and stretches where events bypass the hooks. Then everything is released.
    #[test] fn nothing_stays_down(ev in prop::collection::vec((keys(), any::<bool>(), 0..85u8, 0..330usize), 0..80), first in 0..330usize) {
        let mut r = Rig::new(); r.e.set_rules(any_rules(first));
        for (k, d, x, c) in ev {
            match x {
                0 => { let on = !r.e.enabled(); r.enable(on) }
                1 => { if r.blind { let real = c % 2 == 0; r.resync(real); let held = r.phys.contains(&vk::LWIN) || r.phys.contains(&vk::RWIN); prop_assert!(!r.e.command_held() || (held && real) || !r.e.enabled()) } r.blind ^= true }
                8 => r.blind ^= true, // Windows dropped or restored the hook and nobody told us
                2..=5 => { r.w.app = APPS[c % 6]; r.w.place = PLACES[c / 6 % 6]; r.w.focus += 1 }
                6 => r.w.overlay ^= true, 7 => r.w.ql ^= true,
                9 => r.e.set_rules(any_rules(c)),
                10..=12 => if r.driver.is_empty() { r.driver_press(CHORDS[c % 2], [300, 1400, 1000, 9000][c % 4]) } else { r.driver_release(1000) },
                13..=16 => { let down = !r.finger; r.button(down) }
                17 | 18 => r.step([1, 3, 50, -50][c % 4]),
                19 => r.mouse(MouseEvent::Wheel { delta: c as i16 - 100, horizontal: d }),
                21..=30 => r.pad(PAD[c % 11].0, d),
                20 => match c % 4 { 0 => r.w.higher ^= true, 1 => r.w.dragging ^= true, _ => r.beat() },
                _ => r.finger_key(k, d),
            }
            prop_assert_eq!(r.button, r.finger); // whatever we did with the event: Windows and the finger agree about the button
        }
        if r.blind { r.blind = false; r.resync(false) }
        for (c, ..) in PAD { r.pad(c, false) } r.driver_release(1000); for k in r.fingers.clone() { r.finger_key(k, false) } r.button(false); r.beat();
        prop_assert!(r.phys.is_empty() && r.w.down.is_empty() && !r.button, "stuck: {:?}", r.w.down.iter().map(|k| name(*k)).collect::<Vec<_>>());
        prop_assert!(r.max < MAX_STROKES);
        // The off switch works at once, whatever was missed.
        r.w.overlay = false; r.cmds.clear(); r.run("ctrl+ opt+ cmd+ esc cmd- opt- ctrl-");
        prop_assert_eq!(r.cmds.iter().filter(|c| **c == Cmd::Toggle).count(), 1);
        // Half a minute later nothing is believed to be held, either.
        r.now += 30_000; if r.e.stale(r.now, 30_000) { r.resync(false) }
        prop_assert!(!r.e.hiding() && !r.e.wants_mouse()); r.w.overlay = false; r.w.ql = false; r.w.app = AppKind::Normal; r.w.place = Place::Other;
        r.run("x"); prop_assert_eq!(r.run("x"), "x+ x-"); prop_assert!(!r.e.command_held()); // the first one may complete a waiting accent
        prop_assert_eq!(r.run("click wheel"), "click+ click- wheel-120");
    }
    /// While on and never blind: Windows sees exactly the modifiers the user holds, no menu opens by accident, and a release has our Control key exactly when
    /// its press had it and nothing is being dragged.
    #[test] fn modifiers_match_and_no_lone_alt_or_win(ev in prop::collection::vec((keys(), any::<bool>(), 0..32u8, 0..330usize), 0..80), rules in 0..330usize) {
        let mut r = Rig::new(); let ejects = any_rules(rules).eject; r.e.set_rules(any_rules(rules)); let lock = rules % 2 == 0; for (i, l) in r.num.iter_mut().enumerate() { (l.on, l.first) = (lock, rules >> i & 2 != 0) }
        let mut starts = 0; let (mut pressed, mut way, mut ours) = (0, 0, false);
        for (k, d, x, c) in ev {
            let before = r.lone; let mut start = false; r.log.clear(); r.cmds.clear(); let user = r.e.mods();
            match x {
                0 => { r.w.app = APPS[c % 6]; r.w.place = PLACES[c / 6 % 6]; r.w.dragging = d }
                1 | 2 => {
                    // One press of a driver's key, and typing while it is held.
                    if CHORDS.concat().iter().any(|k| r.phys.contains(k)) { continue }
                    start = c % 2 == 1; r.driver_press(CHORDS[c % 2], 1400); if !matches!(k, vk::LWIN | vk::LCTRL | vk::LALT | vk::TAB) && !r.phys.contains(&k) { r.press(k, true); r.press(k, false); start |= k == vk::F4 } r.driver_release(300);
                }
                3 | 4 => {
                    let down = !r.finger; let own = [vk::LCTRL, vk::RCTRL].iter().any(|k| r.phys.contains(k)); r.button(down); let (_, with) = *r.clicks.last().unwrap();
                    if down { (pressed, way, ours) = (r.at.0, 0, with && !own) } else if !own { prop_assert_eq!(with, ours && (way < 4 || way < 60 && !r.w.dragging && r.w.app != AppKind::Explorer), "after {} pixels", way) }
                }
                5 | 6 => { r.step([1, -2, 5, -5, 40, -40][c % 6]); way = way.max((r.at.0 - pressed).abs()) }
                7 => r.mouse(MouseEvent::Wheel { delta: 120, horizontal: d }),
                8..=11 => {
                    let c = PAD[c % 11].0; let fresh = d && !r.pads.contains_key(&c); r.pad(c, d); let log = r.log.join(" ");
                    if !user.has(Mods::OPT) { for (.., cursor) in PAD { prop_assert!(!log.contains(&format!("{}+", name(cursor))), "{} gave {}", c, log) } if fresh && !user.has(Mods::CMD) { prop_assert!(log.contains(&format!("num{c}+")), "{} gave {}", c, log) } }
                }
                _ => { start = k == vk::F4; r.press(k, d) }
            }
            if start && r.lone > before { starts += r.lone - before }
            prop_assert!(r.num.iter().all(|l| l.on == lock), "Num Lock changed");
            if k == vk::INSERT && ejects && x > 11 { prop_assert!(!r.log.contains(&"ins+".into())) }
            // Whatever would wake the PC is up when it goes to sleep.
            if r.cmds.iter().any(|c| matches!(c, Cmd::DisplaysOff | Cmd::Sleep)) { prop_assert!(!r.phys.iter().any(|k| matches!(k.0, 0x2D | 0x5B | 0x5C | 0xA0..=0xA5)), "asked for too early") }
            prop_assert_eq!(r.button, r.finger);
            // Task View comes from the driver's key and from F3, never from a hand on Command and Tab.
            if r.log.join(" ").contains("WIN+ tab+") { prop_assert!(matches!(x, 1 | 2) || k == vk::F3) }
            let seen: BTreeSet<Vk> = r.w.down.iter().copied().filter(|k| matches!(k.0, 0x5B | 0x5C | 0xA0..=0xA5)).collect();
            let held: BTreeSet<Vk> = r.phys.iter().copied().filter(|k| matches!(k.0, 0xA0..=0xA5)).collect();
            prop_assert!(seen == held, "seen {:?} held {:?}", seen.iter().map(|k| name(*k)).collect::<Vec<_>>(), held.iter().map(|k| name(*k)).collect::<Vec<_>>());
            prop_assert_eq!(r.e.command_held(), r.phys.contains(&vk::LWIN) || r.phys.contains(&vk::RWIN));
        }
        prop_assert_eq!(r.lone, starts);
    }
    /// The same keys and clicks, once while a driver's key is held and once without it: no difference.
    #[test] fn a_held_drivers_key_changes_nothing(mods in prop::collection::vec(prop::sample::select(vec![vk::RSHIFT, vk::RCTRL, vk::RALT, vk::RWIN]), 0..3), ev in prop::collection::vec((keys(), any::<bool>(), 0..12u8), 1..20), which in 0..2usize, place in 0..36usize) {
        let play = |chord: bool| {
            let mut r = mu(DriverIntegration::Auto); (r.w.app, r.w.place) = (APPS[place % 6], PLACES[place / 6]);
            for m in &mods { r.press(*m, true) }
            if chord { r.driver_press(CHORDS[which], 1000) }
            r.log.clear(); let mut heard = vec![];
            for (k, d, x) in &ev { match x {
                0 => { let down = !r.finger; r.button(down) } 1 => r.mouse(MouseEvent::Wheel { delta: 1, horizontal: *d }),
                _ if matches!(*k, vk::LWIN | vk::LCTRL | vk::LALT | vk::TAB) => {}
                _ => r.press(*k, *d),
            } heard.push(r.e.mods()) }
            (r.log, r.cmds, heard)
        };
        prop_assert_eq!(play(true), play(false));
    }
}
