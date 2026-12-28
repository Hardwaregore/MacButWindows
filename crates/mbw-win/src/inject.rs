//! Sending keys, and clicks and wheel turns with a Control key.
use mbw_core::engine::{MAX_STROKES, Stroke};
use mbw_core::key::{Vk, vk};
use std::sync::OnceLock;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};

/// Marks our own events. The hook lets any event with exactly this `dwExtraInfo` through before doing anything else.
pub const TAG: usize = 0x4D42_5701;
/// Marks our own events that the hook hides from everybody. They exist only for what Windows notes before it asks a hook: the state of Num Lock.
pub const HIDDEN: usize = 0x4D42_5702;
/// A typed character becomes two events.
pub const MAX_INPUTS: usize = 2 * MAX_STROKES;

fn event(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS, tag: usize) -> INPUT {
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: tag } } }
}
fn key(vk: Vk, down: bool, scan: u8, tag: usize) -> INPUT {
    let mut f = if down { KEYBD_EVENT_FLAGS(0) } else { KEYEVENTF_KEYUP };
    if vk.is_extended() { f |= KEYEVENTF_EXTENDEDKEY }
    event(vk.0 as u16, scan as u16, f, tag)
}
fn mouse(flags: MOUSE_EVENT_FLAGS, data: i32) -> INPUT {
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: flags, mouseData: data as u32, dwExtraInfo: TAG, ..Default::default() } } }
}
/// The user has made the right button the main one. Hooks and programs hear of the main button, `SendInput` wants to know which side to press.
pub(crate) fn swapped() -> bool { unsafe { GetSystemMetrics(SM_SWAPBUTTON) != 0 } }
/// Pure, so it can be tested without sending anything. `scan` maps a key to its scan code (a table built once with `MapVirtualKeyExW`).
/// The extended flag comes from `Vk::is_extended`, never from that table: it lacks the flag for arrows, Home, End, Insert and Delete.
/// `swapped`: the right mouse button is the main one.
pub fn inputs(strokes: &[Stroke], scan: impl Fn(Vk) -> u8, swapped: bool, buf: &mut [INPUT; MAX_INPUTS]) -> usize {
    let mut n = 0;
    for s in strokes {
        match *s {
            Stroke::Key { vk, down } => { buf[n] = key(vk, down, scan(vk), TAG); n += 1 }
            Stroke::NumLock { down } => { buf[n] = key(vk::NUM_LOCK, down, scan(vk::NUM_LOCK), HIDDEN); n += 1 }
            Stroke::Unit(u) => { buf[n] = event(0, u, KEYEVENTF_UNICODE, TAG); buf[n + 1] = event(0, u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP, TAG); n += 2 }
            Stroke::Button { down } => {
                buf[n] = mouse(match (swapped, down) { (false, true) => MOUSEEVENTF_LEFTDOWN, (false, false) => MOUSEEVENTF_LEFTUP, (true, true) => MOUSEEVENTF_RIGHTDOWN, (true, false) => MOUSEEVENTF_RIGHTUP }, 0); n += 1;
            }
            Stroke::Wheel { delta, horizontal } => { buf[n] = mouse(if horizontal { MOUSEEVENTF_HWHEEL } else { MOUSEEVENTF_WHEEL }, delta as i32); n += 1 }
        }
    }
    n
}
/// Scan codes of all keys. Building it takes 256 calls, so the hook thread does that before the first key.
pub(crate) fn scan_codes() -> &'static [u8; 256] {
    static TABLE: OnceLock<[u8; 256]> = OnceLock::new();
    TABLE.get_or_init(|| std::array::from_fn(|k| unsafe { MapVirtualKeyExW(k as u32, MAPVK_VK_TO_VSC, None) } as u8))
}
/// `inputs`, then one `SendInput` call, so nothing can come in between. False: Windows refused (another program runs with higher rights).
pub fn send(strokes: &[Stroke]) -> bool {
    if strokes.is_empty() { return true }
    if strokes.len() > MAX_STROKES { return false } // half a batch could leave a key down
    let mut buf = [INPUT::default(); MAX_INPUTS];
    let n = inputs(strokes, |k| scan_codes()[k.0 as usize], strokes.iter().any(|s| matches!(s, Stroke::Button { .. })) && swapped(), &mut buf);
    push(&buf[..n])
}
/// The tests run on a PC somebody is typing on: there nothing is ever sent, and `PRETEND` is what Windows answers.
#[cfg(test)]
fn push(_: &[INPUT]) -> bool { PRETEND.get() }
#[cfg(test)]
thread_local! { pub(crate) static PRETEND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) } }
#[cfg(not(test))]
fn push(mut events: &[INPUT]) -> bool {
    while !events.is_empty() {
        // Normally one round. If Windows takes only a part, the rest must follow, because it holds the key-ups.
        let taken = unsafe { SendInput(events, size_of::<INPUT>() as i32) } as usize;
        if taken == 0 { return false }
        events = &events[taken.min(events.len())..];
    }
    true
}

const MODIFIERS: [Vk; 8] = [vk::LSHIFT, vk::RSHIFT, vk::LCTRL, vk::RCTRL, vk::LALT, vk::RALT, vk::LWIN, vk::RWIN];
/// Key-ups for the modifiers that are `down`. A lone Alt or Win would open a menu, so another key is tapped first.
fn releases(down: impl Fn(Vk) -> bool) -> ([Stroke; MODIFIERS.len() + 2], usize) {
    let (mut s, mut n) = ([Stroke::Unit(0); MODIFIERS.len() + 2], 0);
    let mut put = |vk, down| { s[n] = Stroke::Key { vk, down }; n += 1 };
    if MODIFIERS[4..].iter().any(|k| down(*k)) { put(vk::MASK, true); put(vk::MASK, false) }
    for k in MODIFIERS { if down(k) { put(k, false) } }
    (s, n)
}
/// After a crash, from the guard: release every modifier Windows believes is down. A masking key goes before Alt and Win.
pub fn release_modifiers() {
    let (s, n) = releases(|k| unsafe { GetAsyncKeyState(k.0 as i32) } < 0);
    send(&s[..n]);
}
/// An empty mouse event. It moves nothing, but makes Windows accept our next `SetForegroundWindow`.
pub fn nudge() {
    push(&[mouse(MOUSE_EVENT_FLAGS(0), 0)]);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn flags_and_scan_codes() {
        let scan = |k: Vk| unsafe { MapVirtualKeyW(k.0 as u32, MAPVK_VK_TO_VSC) as u8 };
        let mut b = [INPUT::default(); MAX_INPUTS];
        for (k, code) in [(vk::HOME, 0x47), (vk::END, 0x4F), (vk::LEFT, 0x4B), (vk::RIGHT, 0x4D), (vk::UP, 0x48), (vk::DOWN, 0x50), (vk::INSERT, 0x52), (vk::DELETE, 0x53), (vk::PGUP, 0x49), (vk::PGDN, 0x51), (vk::LWIN, 0x5B), (vk::RWIN, 0x5C), (vk::RCTRL, 0x1D), (vk::RALT, 0x38)] {
            assert_eq!(inputs(&[Stroke::Key { vk: k, down: true }, Stroke::Key { vk: k, down: false }], scan, false, &mut b), 2);
            let (d, u) = unsafe { (b[0].Anonymous.ki, b[1].Anonymous.ki) };
            assert_eq!((d.wVk.0, d.wScan, d.dwFlags, d.dwExtraInfo), (k.0 as u16, code, KEYEVENTF_EXTENDEDKEY, TAG));
            assert_eq!(u.dwFlags, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP);
        }
        inputs(&[Stroke::Key { vk: Vk(b'C'), down: true }], scan, false, &mut b); let c = unsafe { b[0].Anonymous.ki }; assert_eq!((c.wScan, c.dwFlags), (0x2E, KEYBD_EVENT_FLAGS(0)));
        assert_eq!(inputs(&[Stroke::Unit(0xE9)], scan, true, &mut b), 2); let (d, u) = unsafe { (b[0].Anonymous.ki, b[1].Anonymous.ki) };
        assert_eq!((d.wVk.0, d.wScan, d.dwFlags, u.dwFlags), (0, 0xE9, KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
        // Looks like the real key, and carries the mark that makes the hook hide it. Num Lock that is sent like any key has the other one.
        assert_eq!(inputs(&[Stroke::NumLock { down: false }, Stroke::NumLock { down: true }, Stroke::Key { vk: vk::NUM_LOCK, down: true }], scan, false, &mut b), 3); let got = b[..3].iter().map(|i| unsafe { let k = i.Anonymous.ki; (k.wVk.0, k.wScan, k.dwFlags, k.dwExtraInfo) }).collect::<Vec<_>>();
        assert_eq!(got, [(0x90, 0x45, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP, HIDDEN), (0x90, 0x45, KEYEVENTF_EXTENDEDKEY, HIDDEN), (0x90, 0x45, KEYEVENTF_EXTENDEDKEY, TAG)]); assert_ne!(HIDDEN, TAG);
    }
    #[test] fn clicks_and_wheel() {
        let mut b = [INPUT::default(); MAX_INPUTS];
        let ctrl = |down| Stroke::Key { vk: vk::LCTRL, down };
        for (swapped, d, u) in [(false, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP), (true, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)] { for (down, flag) in [(true, d), (false, u)] {
            assert_eq!(inputs(&[ctrl(true), Stroke::Button { down }, ctrl(false)], |_| 0x1D, swapped, &mut b), 3);
            assert_eq!([b[0].r#type, b[1].r#type, b[2].r#type], [INPUT_KEYBOARD, INPUT_MOUSE, INPUT_KEYBOARD]);
            let m = unsafe { b[1].Anonymous.mi }; assert_eq!((m.dx, m.dy, m.mouseData, m.dwFlags, m.time, m.dwExtraInfo), (0, 0, 0, flag, 0, TAG), "where the pointer is, and marked as ours");
        } }
        for (delta, horizontal, flag) in [(120i16, false, MOUSEEVENTF_WHEEL), (-120, false, MOUSEEVENTF_WHEEL), (-1, true, MOUSEEVENTF_HWHEEL), (i16::MIN, true, MOUSEEVENTF_HWHEEL)] {
            inputs(&[Stroke::Wheel { delta, horizontal }], |_| 0, true, &mut b); let m = unsafe { b[0].Anonymous.mi };
            assert_eq!((m.mouseData as i32, m.dwFlags), (delta as i32, flag), "small steps and the direction are kept");
        }
        let _ = swapped();
    }
    #[test] fn the_table_agrees_with_windows() {
        let t = scan_codes();
        for (k, code) in [(vk::HOME, 0x47), (vk::RCTRL, 0x1D), (vk::RSHIFT, 0x36), (vk::SPACE, 0x39), (vk::RETURN, 0x1C), (Vk(0x67), 0x47), (vk::CLEAR, 0x4C), (vk::NUM_LOCK, 0x45), (vk::MASK, 0)] { assert_eq!(t[k.0 as usize], code); }
    }
    #[test] fn releasing_modifiers() {
        let run = |held: &[Vk]| { let (s, n) = releases(|k| held.contains(&k)); s[..n].to_vec() };
        let key = |vk, down| Stroke::Key { vk, down };
        assert_eq!(run(&[]), []);
        assert_eq!(run(&[vk::RCTRL, vk::LSHIFT]), [key(vk::LSHIFT, false), key(vk::RCTRL, false)]);
        for k in [vk::LALT, vk::RALT, vk::LWIN, vk::RWIN] { assert_eq!(run(&[k]), [key(vk::MASK, true), key(vk::MASK, false), key(k, false)]); }
        let all = run(&MODIFIERS); assert_eq!(all.len(), 10); assert_eq!(all[..2], [key(vk::MASK, true), key(vk::MASK, false)]);
        assert!(MODIFIERS.iter().all(|k| all.contains(&key(*k, false))));
    }
    #[test] fn a_batch_that_is_too_long_is_not_cut() { assert!(!send(&[Stroke::Unit(0); MAX_STROKES + 1])); assert!(send(&[])); }
}
