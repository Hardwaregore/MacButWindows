//! Screen geometry in physical pixels. Origins may be negative: a second monitor can sit left of the first.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Point { pub x: i32, pub y: i32 }
/// Half open: `right` and `bottom` are the first pixel outside.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect { pub left: i32, pub top: i32, pub right: i32, pub bottom: i32 }
impl Rect {
    pub fn width(&self) -> i32 { self.right - self.left }
    pub fn height(&self) -> i32 { self.bottom - self.top }
    pub fn contains(&self, p: Point) -> bool { p.x >= self.left && p.x < self.right && p.y >= self.top && p.y < self.bottom }
    pub fn intersect(&self, o: &Rect) -> Option<Rect> {
        let r = Rect { left: self.left.max(o.left), top: self.top.max(o.top), right: self.right.min(o.right), bottom: self.bottom.min(o.bottom) };
        (r.width() > 0 && r.height() > 0).then_some(r)
    }
}

/// Keys held while dragging. Pass `shift` and `option` as false until they were seen released once: the shortcut itself contains them.
#[derive(Clone, Copy, Default, Debug)]
pub struct DragKeys { pub shift: bool, pub option: bool, pub space: bool }

/// One area selection, clamped to the monitor it started on.
#[derive(Clone, Copy, Debug)]
pub struct Drag { bounds: Rect, anchor: Point, cur: Point, last: Point, from_centre: bool, lock: Option<bool> }
impl Drag {
    pub fn new(bounds: Rect, at: Point) -> Drag { Drag { bounds, anchor: at, cur: at, last: at, from_centre: false, lock: None } }
    pub fn move_to(&mut self, p: Point, keys: DragKeys) {
        let p = Point { x: p.x.clamp(self.bounds.left, self.bounds.right - 1), y: p.y.clamp(self.bounds.top, self.bounds.bottom - 1) };
        let (dx, dy) = (p.x - self.last.x, p.y - self.last.y);
        self.last = p;
        self.from_centre = keys.option;
        if keys.space { // move the whole selection, but keep it on the monitor
            let r = self.raw();
            let dx = dx.clamp(self.bounds.left - r.left, self.bounds.right - r.right); let dy = dy.clamp(self.bounds.top - r.top, self.bounds.bottom - r.bottom);
            for q in [&mut self.anchor, &mut self.cur] { q.x += dx; q.y += dy; }
            return;
        }
        if !keys.shift { self.lock = None } else if self.lock.is_none() && (dx, dy) != (0, 0) { self.lock = Some(dx.abs() >= dy.abs()) }
        if self.lock != Some(false) { self.cur.x = p.x } // Some(true): only the width changes
        if self.lock != Some(true) { self.cur.y = p.y }
    }
    fn raw(&self) -> Rect {
        let (a, c) = (self.anchor, self.cur);
        let o = if self.from_centre { Point { x: 2 * a.x - c.x, y: 2 * a.y - c.y } } else { a };
        let r = Rect { left: o.x.min(c.x), top: o.y.min(c.y), right: o.x.max(c.x) + 1, bottom: o.y.max(c.y) + 1 }; // the pixel under the pointer counts
        r.intersect(&self.bounds).unwrap_or(r)
    }
    /// None for a plain click, which cancels, also when the hand slips a little. A long thin area counts: a line or a progress bar.
    pub fn rect(&self) -> Option<Rect> { let r = self.raw(); let (w, h) = (r.width(), r.height()); (w > 3 && h > 3 || w.max(h) > 20).then_some(r) }
}

#[cfg(test)]
mod tests {
    use super::*;
    const B: Rect = Rect { left: -3840, top: -325, right: 0, bottom: 1835 };
    fn p(x: i32, y: i32) -> Point { Point { x, y } }
    #[test] fn negative_monitor_and_clamp() { let mut d = Drag::new(B, p(-100, 0)); d.move_to(p(500, 99), DragKeys::default()); assert_eq!(d.rect(), Some(Rect { left: -100, top: 0, right: 0, bottom: 100 })); }
    #[test] fn space_moves_without_resizing() { let mut d = Drag::new(B, p(-1000, 0)); d.move_to(p(-901, 99), DragKeys::default()); let r = d.rect().unwrap(); d.move_to(p(-801, 199), DragKeys { space: true, ..Default::default() }); let q = d.rect().unwrap(); assert_eq!((q.width(), q.height(), q.left, q.top), (r.width(), r.height(), r.left + 100, r.top + 100)); }
    #[test] fn click_is_nothing() { assert_eq!(Drag::new(B, p(-5, 5)).rect(), None); }
    #[test] fn a_thin_area_is_not_a_click() {
        let size = |to: Point| { let mut d = Drag::new(B, p(-1000, 100)); d.move_to(to, DragKeys::default()); d.rect().map(|r| (r.width(), r.height())) };
        assert_eq!([size(p(-200, 102)), size(p(-998, 900)), size(p(-200, 100))], [Some((801, 3)), Some((3, 801)), Some((801, 1))]); for to in [p(-998, 102), p(-990, 101), p(-1000, 119)] { assert_eq!(size(to), None, "a hand that trembles") } assert_eq!(size(p(-996, 104)), Some((5, 5)));
    }
}
