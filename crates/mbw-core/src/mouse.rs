//! cmd+click and cmd+scroll act like Ctrl+click and Ctrl+scroll. This decides which events get the Control key; `Engine::on_mouse` presses it.
//!
//! Control is down only for the moment of the event, not while the button is held. So files that are dragged see no Control key, which would copy them where
//! a Mac moves them, keys typed meanwhile stay as they are, and nothing of ours can be left down.

/// One physical event of the mouse, exactly as the hook saw it. `Button` is the main button, whichever side it is on. The other buttons stay plain.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MouseEvent { Button { down: bool, x: i32, y: i32 }, Move { x: i32, y: i32 }, Wheel { delta: i16, horizontal: bool } }

/// In pixels. Farther than this it is a drag, whoever does the dragging: PowerPoint and Excel move shapes and sheets by themselves, where nobody can see it, and
/// a program that is slow may not have begun yet. Up to here a hand that clicks may slip: Chromium drags a link only after 40 points, and that is 60 pixels on a
/// monitor at 150 %.
const FAR: i32 = 60;

/// A press that got the Control key. Its release gets it too, whatever happened to Command in the meantime, or a browser would see a plain click.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Click { x: i32, y: i32, /** From here on Windows calls it a drag, and programs may begin one. */ slack: (i32, i32), /** The farthest it has been from there, to each side. */ way: (i32, i32) }
impl Click {
    fn moved(&mut self, x: i32, y: i32) { self.way = (self.way.0.max((x - self.x).abs()), self.way.1.max((y - self.y).abs())) }
    fn is_still(&self) -> bool { self.way.0 < self.slack.0.max(1) && self.way.1 < self.slack.1.max(1) }
    fn is_far(&self) -> bool { self.way.0.max(self.way.1) >= FAR }
}

/// Each question gets `control`: Windows sees a Control key that the user holds. Such an event has its Control already, and ours would let go of his.
/// The answer true means: hide the event and send it again with Control.
#[derive(Default)]
pub(crate) struct Mouse { click: Option<Click> }
impl Mouse {
    /// A press of ours is waiting for its release: the mouse hook must stay.
    pub fn holding(&self) -> bool { self.click.is_some() }
    pub fn forget(&mut self) { self.click = None }
    pub fn moved(&mut self, x: i32, y: i32) { if let Some(c) = &mut self.click { c.moved(x, y) } }
    /// `slack` is None if this press must stay plain, else `Env::drag_distance`.
    pub fn press(&mut self, x: i32, y: i32, control: bool, slack: impl FnOnce() -> Option<(i32, i32)>) -> bool {
        self.click = None; // the release of an earlier press was missed
        if !control { self.click = slack().map(|slack| Click { x, y, slack, way: (0, 0) }) }
        self.click.is_some()
    }
    /// `drags`: the program under the pointer is dragging something, and a Control key would turn that into a copy. Distance alone does not tell: a browser takes a
    /// press and a release on the same link for a click, however far the hand slipped, and looks for Control at the release.
    pub fn release(&mut self, x: i32, y: i32, control: bool, drags: impl FnOnce() -> bool) -> bool {
        let Some(mut c) = self.click.take() else { return false };
        c.moved(x, y);
        !control && (c.is_still() || !c.is_far() && !drags())
    }
    /// During a drag the wheel only scrolls the target.
    pub fn wheel(&self, control: bool, allowed: impl FnOnce() -> bool) -> bool { self.click.is_none() && !control && allowed() }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// `cmd`: Command is held. `drags`: the program answers that it is dragging something.
    struct Hand { m: Mouse, x: i32, y: i32, cmd: bool, drags: bool }
    impl Hand {
        fn new() -> Hand { Hand { m: Mouse::default(), x: 100, y: -50, cmd: true, drags: false } }
        fn press(&mut self) -> bool { let cmd = self.cmd; self.m.press(self.x, self.y, false, || cmd.then_some((4, 4))) }
        fn release(&mut self) -> bool { let d = self.drags; self.m.release(self.x, self.y, false, || d) }
        fn wheel(&self) -> bool { self.m.wheel(false, || self.cmd) }
        fn go(&mut self, x: i32, y: i32) { self.x += x; self.y += y; self.m.moved(self.x, self.y) }
    }
    const WAYS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

    #[test] fn a_press_and_its_release_go_together() {
        let mut h = Hand::new(); for _ in 0..2 { assert!(h.press() && h.m.holding() && h.release() && !h.m.holding()); } // a double click is two of them
        assert!(h.press()); h.cmd = false; assert!(h.release(), "Command is released first"); assert!(!h.press() && !h.release() && !h.wheel());
        h.cmd = true; assert!(!h.release(), "the press was missed"); assert!(h.press() && h.press() && h.release() && !h.release(), "a release was missed");
    }
    /// 6 pixels are an ordinary click by hand. The page would otherwise open the link in the same tab.
    #[test] fn a_hand_that_slips_still_clicks() {
        for (x, y) in WAYS { for by in [1, 3, 4, 6, 40, 59] {
            let mut h = Hand::new(); h.press(); h.go(x * by, y * by); assert!(h.release(), "{x} {y} by {by}");
            let mut h = Hand::new(); h.press(); h.go(x * by, y * by); h.go(-x * by, -y * by); assert!(h.release(), "there and back: {x} {y} by {by}");
        } }
        let mut h = Hand::new(); h.press(); h.go(59, -59); assert!(h.release());
    }
    #[test] fn a_drag_ends_without_control() {
        for (x, y) in WAYS { for (by, drags, click) in [(3, true, true), (4, true, false), (59, true, false), (60, false, false), (60, true, false), (900, false, false)] {
            let mut h = Hand::new(); h.drags = drags; h.press(); h.go(x * by, y * by); assert_eq!(h.release(), click, "{x} {y} by {by}, drags {drags}");
            let mut h = Hand::new(); h.drags = drags; h.press(); h.go(x * by, y * by); h.go(-x * by, -y * by); assert_eq!(h.release(), click, "there and back: {x} {y} by {by}, drags {drags}");
        } }
        let mut h = Hand::new(); h.press(); let (x, y) = (h.x + 60, h.y); assert!(!h.m.release(x, y, false, || false), "the release says where it is, too");
        let mut h = Hand::new(); h.press(); h.go(500, 0); assert!(!h.wheel()); assert!(!h.release()); assert!(h.wheel() && h.press() && h.release(), "the next click starts afresh");
    }
    #[test] fn the_users_own_control_key_is_enough() {
        let slack = || Some((4, 4)); let mut m = Mouse::default(); assert!(!m.press(0, 0, true, slack)); assert!(!m.release(0, 0, false, || false)); assert!(!m.wheel(true, || true));
        assert!(m.press(0, 0, false, slack)); assert!(!m.release(0, 0, true, || false), "pressed in the meantime"); assert!(!m.holding());
        assert!(m.press(0, 0, false, slack)); assert!(!m.press(0, 0, true, slack), "the release was missed"); assert!(!m.release(0, 0, false, || false), "and belongs to the plain press");
    }
    /// These questions cost time, so they are asked only when the answer matters.
    #[test] fn nothing_is_asked_without_need() {
        let slack = || Some((4, 4)); let no = || -> bool { panic!("asked") }; let mut m = Mouse::default(); m.moved(1, 1); m.release(0, 0, false, no); m.press(0, 0, true, || panic!("asked"));
        m.press(0, 0, false, slack); m.moved(3, -3); m.wheel(false, no); assert!(m.release(3, 3, false, no)); m.press(0, 0, false, slack); m.release(60, 0, false, no); m.wheel(true, no);
    }
    #[test] fn a_distance_of_zero_still_allows_a_click() { let mut m = Mouse::default(); m.press(0, 0, false, || Some((0, 0))); assert!(m.release(0, 0, false, || panic!("asked"))); }
}
