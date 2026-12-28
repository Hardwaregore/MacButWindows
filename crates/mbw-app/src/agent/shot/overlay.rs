//! One topmost, never-activated window per monitor, showing the frozen screen dimmed.
//!
//! The pointer is Windows' own, so it never lags. Only what changes is drawn: a whole 4K monitor would take too long for every move of the mouse.
#![allow(unsafe_code)]
use super::capture::{Frozen, Target, hit};
use mbw_core::cmd::OverlayKey;
use mbw_core::geom::{Drag, DragKeys, Point, Rect};
use mbw_win::gdi::{Align, Color, Font, Surface};
use mbw_win::{Win, pump};
use windows::Win32::Foundation::{E_FAIL, E_OUTOFMEMORY, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, ReleaseCapture, SetCapture, VIRTUAL_KEY, VK_MENU, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

/// This timer closes the overlay, so that nothing can leave the screen covered.
const LIMIT: usize = 1;
const LIMIT_MS: u32 = 60_000;

const SHADE: Color = Color(0x6600_0000);
const LINE: Color = Color(0xFFFF_FFFF);
const PICKED: Color = Color(0xFF0A_84FF);
const TINT: Color = Color(0x330A_84FF);
const LABEL: Color = Color(0xD91C_1C1E);

#[derive(Clone, Copy, Debug)]
pub enum Choice { Area { monitor: usize, rect: Rect }, Window(Target), Cancelled }

enum Doing {
    /// Nothing yet: the pointer is a crosshair.
    Aim,
    Drag { monitor: usize, drag: Drag },
    /// Choosing a window. `pressed`: the button went down here, so letting go is a click.
    Pick { pressed: bool },
}

/// `frozen` belongs to whoever has the result; the overlay does not need it any more once it has given one.
pub struct Overlay { pub frozen: Vec<Frozen>, panes: Vec<Pane>, targets: Vec<Target>, doing: Doing, at: Point, space: bool, shift: Fresh, option: Fresh }

impl Overlay {
    pub fn open(frozen: Vec<Frozen>, targets: Vec<Target>) -> windows::core::Result<Overlay> {
        let panes = frozen.iter().map(Pane::new).collect::<windows::core::Result<Vec<_>>>()?;
        let first = panes.first().ok_or(E_FAIL)?.w;
        let mut at = POINT::default();
        unsafe { let _ = GetCursorPos(&mut at); }
        let mut o = Overlay { frozen, panes, targets, doing: Doing::Aim, at: Point { x: at.x, y: at.y }, space: false, shift: Fresh::default(), option: Fresh::default() };
        o.keys();
        o.refresh();
        for (p, f) in o.panes.iter().zip(&o.frozen) { p.show(f.monitor.rect)? }
        // All at once, and only now that every window has its picture. Otherwise the screen would flash.
        for p in &o.panes { p.cloak(false)? }
        pump::start_timer(first, LIMIT, LIMIT_MS);
        Ok(o)
    }
    /// One of the overlay's windows, for timers that must not outlive it.
    pub fn window(&self) -> Win { self.panes[0].w }

    pub fn key(&mut self, k: OverlayKey) -> Option<Choice> {
        match (k, &self.doing) {
            (OverlayKey::Esc, _) => { self.hide(); return Some(Choice::Cancelled) }
            (OverlayKey::SpaceUp, _) => self.space = false,
            (OverlayKey::SpaceDown, Doing::Drag { .. }) => self.space = true,
            (OverlayKey::SpaceDown, Doing::Aim) => self.doing = Doing::Pick { pressed: false },
            (OverlayKey::SpaceDown, Doing::Pick { .. }) => self.doing = Doing::Aim,
        }
        self.pointer();
        self.refresh();
        None
    }

    /// Some: the overlay has already hidden itself.
    pub fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> (Option<isize>, Option<Choice>) {
        let Some(i) = self.panes.iter().position(|p| p.w == w) else { return (None, None) };
        let choice = match msg {
            WM_PAINT => { let p = &self.panes[i]; p.present(p.scene.bounds()); return (None, None) }
            WM_SETCURSOR => { self.pointer(); return (Some(1), None) }
            WM_MOUSEACTIVATE => return (Some(MA_NOACTIVATE as isize), None),
            WM_DPICHANGED => return (Some(0), None), // the window already has the size of its monitor
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
                // Relative to this window, also when the pointer is on another monitor.
                let origin = self.frozen[i].monitor.rect;
                let at = Point { x: origin.left + lp as i16 as i32, y: origin.top + (lp >> 16) as i16 as i32 };
                unsafe { match msg { WM_LBUTTONDOWN => { SetCapture(w.h()); } WM_LBUTTONUP => { let _ = ReleaseCapture(); } _ => {} } }
                let (shift, option) = self.keys();
                self.mouse(msg, at, shift, option)
            }
            // Not when the button goes down: its release would then open a menu in the window behind.
            WM_RBUTTONUP | WM_DISPLAYCHANGE | WM_CLOSE => Some(Choice::Cancelled),
            WM_TIMER if wp == LIMIT => Some(Choice::Cancelled),
            _ => return (None, None),
        };
        if choice.is_some() { self.hide() }
        (Some(0), choice)
    }

    fn mouse(&mut self, msg: u32, at: Point, shift: bool, option: bool) -> Option<Choice> {
        self.at = at;
        match (&mut self.doing, msg) {
            (Doing::Aim, WM_LBUTTONDOWN) => {
                let monitor = self.frozen.iter().position(|f| f.monitor.rect.contains(at))?;
                self.doing = Doing::Drag { monitor, drag: Drag::new(self.frozen[monitor].monitor.rect, at) };
            }
            (Doing::Drag { monitor, drag }, WM_MOUSEMOVE | WM_LBUTTONUP) => {
                drag.move_to(at, DragKeys { shift, option, space: self.space });
                if msg == WM_LBUTTONUP { return Some(drag.rect().map_or(Choice::Cancelled, |rect| Choice::Area { monitor: *monitor, rect })) }
            }
            (Doing::Pick { pressed }, WM_LBUTTONDOWN) => *pressed = true,
            (Doing::Pick { pressed }, WM_LBUTTONUP) => if std::mem::take(pressed) && let Some(t) = hit(&self.targets, at) { return Some(Choice::Window(t)) },
            _ => {}
        }
        self.refresh();
        None
    }
    /// Whether Shift and Option are held on purpose.
    fn keys(&mut self) -> (bool, bool) {
        let down = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(k.0 as i32) } < 0;
        (self.shift.counts(down(VK_SHIFT)), self.option.counts(down(VK_MENU)))
    }
    fn pointer(&self) {
        let shape = if matches!(self.doing, Doing::Pick { .. }) { IDC_HAND } else { IDC_CROSS };
        unsafe { SetCursor(LoadCursorW(None, shape).ok()); }
    }
    fn hide(&self) { for p in &self.panes { pump::hide(p.w) } }

    /// Draws and shows whatever differs from what is on the screen.
    fn refresh(&mut self) {
        for (i, f) in self.frozen.iter().enumerate() {
            let look = look(&self.doing, i, f.monitor.rect, self.at, &self.targets, &self.panes[i].scene);
            let changed = self.panes[i].scene.change(&f.screen, look);
            for r in changed { self.panes[i].present(r) }
        }
    }
}

/// The shortcut itself contains Shift and perhaps Option. Each counts only after it has been let go once.
#[derive(Default)]
struct Fresh(bool);
impl Fresh { fn counts(&mut self, down: bool) -> bool { self.0 |= !down; down && self.0 } }

/// What a monitor shows, besides its dimmed picture. In the monitor's own coordinates.
#[derive(Clone, PartialEq, Debug, Default)]
struct Look { bright: Option<Rect>, picking: bool, label: Option<(Rect, String)> }

fn look(doing: &Doing, i: usize, monitor: Rect, at: Point, targets: &[Target], scene: &Scene) -> Look {
    let local = |r: Rect| Rect { left: r.left - monitor.left, top: r.top - monitor.top, right: r.right - monitor.left, bottom: r.bottom - monitor.top };
    let at_local = Point { x: at.x - monitor.left, y: at.y - monitor.top };
    match doing {
        Doing::Aim if monitor.contains(at) => Look { label: Some(scene.label(format!("{}, {}", at_local.x, at_local.y), at_local)), ..Look::default() },
        Doing::Drag { monitor: m, drag } if *m == i => match drag.rect() {
            Some(r) => Look { bright: Some(local(r)), picking: false, label: Some(scene.label(format!("{} \u{D7} {}", r.width(), r.height()), at_local)) },
            None => Look::default(),
        },
        // A window can reach over several monitors.
        Doing::Pick { .. } => Look { bright: hit(targets, at).and_then(|t| t.frame.intersect(&monitor)).map(local), picking: true, label: None },
        _ => Look::default(),
    }
}

/// The picture of one monitor's window.
struct Scene { picture: Surface, look: Look, dpi: u32, font: Font }
impl Scene {
    fn new(screen: &Surface, dpi: u32) -> Option<Scene> {
        let (w, h) = screen.size();
        let mut s = Scene { picture: Surface::new(w, h)?, look: Look::default(), dpi, font: Font::new("Segoe UI", scaled(12, dpi), 600) };
        s.background(screen, s.bounds());
        Some(s)
    }
    fn bounds(&self) -> Rect { let (right, bottom) = self.picture.size(); Rect { left: 0, top: 0, right, bottom } }

    /// Draws the new look over the old one. Gives the areas that are different now.
    fn change(&mut self, screen: &Surface, to: Look) -> Vec<Rect> {
        if to == self.look { return vec![] }
        let mut areas = self.marks();
        let from = std::mem::replace(&mut self.look, to);
        areas.extend(self.marks());
        let (old, new) = (from.bright.unwrap_or_default(), self.look.bright.unwrap_or_default());
        if from.picking == self.look.picking { areas.extend(minus(old, new)); areas.extend(minus(new, old)) } else { areas.extend([old, new]) }

        let all = self.bounds();
        let areas: Vec<Rect> = areas.iter().filter_map(|r| r.intersect(&all)).collect();
        for r in &areas { self.background(screen, *r) }
        // Every mark lies in `areas`, so each is drawn exactly once on a clean background.
        if let Some(r) = self.look.bright { for side in outline(r, self.line()) { self.picture.fill(side, if self.look.picking { PICKED } else { LINE }) } }
        if let Some((r, text)) = &self.look.label {
            self.picture.round_rect(*r, scaled(4, self.dpi), LABEL);
            self.picture.text(*r, text, &self.font, LINE, Align::Centre);
        }
        areas
    }
    /// The areas of the outline and the label.
    fn marks(&self) -> Vec<Rect> {
        self.look.bright.iter().flat_map(|r| outline(*r, self.line())).chain(self.look.label.iter().map(|l| l.0)).collect()
    }
    fn line(&self) -> i32 { scaled(if self.look.picking { 3 } else { 1 }, self.dpi) }

    /// The frozen screen: as it is in the bright area, dimmed elsewhere. `r` must be inside.
    fn background(&mut self, screen: &Surface, r: Rect) {
        let row = self.picture.size().0 as usize * 4;
        for y in r.top as usize..r.bottom as usize {
            let part = y * row + r.left as usize * 4..y * row + r.right as usize * 4;
            self.picture.pixels_mut()[part.clone()].copy_from_slice(&screen.pixels()[part]);
        }
        let bright = self.look.bright.unwrap_or_default();
        for dark in minus(r, bright) { self.picture.fill(dark, SHADE) }
        if self.look.picking && let Some(r) = r.intersect(&bright) { self.picture.fill(r, TINT) }
    }

    /// Where the label for the pointer at `at` goes: below and to the right, or on the other side where there is no room.
    fn label(&self, text: String, at: Point) -> (Rect, String) {
        let px = |n| scaled(n, self.dpi);
        // The width of a text does not depend on the surface it is measured with.
        let wide = Rect { left: 0, top: 0, right: px(400), bottom: px(24) };
        let w = Surface::new(1, 1).map_or(0, |mut s| s.text(wide, &text, &self.font, LINE, Align::Left)) + px(16);
        let (all, h, gap) = (self.bounds(), px(24), px(14));
        let beside = |at: i32, size: i32, end: i32| { let at = at.clamp(0, end); if at + gap + size <= end { at + gap } else { (at - gap - size).max(0) } };
        let (left, top) = (beside(at.x, w, all.right), beside(at.y, h, all.bottom));
        (Rect { left, top, right: left + w, bottom: top + h }, text)
    }
}

/// `n` is meant for 100 %.
fn scaled(n: i32, dpi: u32) -> i32 { (n * dpi as i32 + 48) / 96 }

/// Four strips of thickness `t` just outside `r`, so that nothing of the chosen area is covered.
fn outline(r: Rect, t: i32) -> [Rect; 4] {
    let o = Rect { left: r.left - t, top: r.top - t, right: r.right + t, bottom: r.bottom + t };
    [Rect { bottom: r.top, ..o }, Rect { top: r.bottom, ..o }, Rect { right: r.left, top: r.top, bottom: r.bottom, ..o }, Rect { left: r.right, top: r.top, bottom: r.bottom, ..o }]
}
/// The parts of `a` outside `b`, in up to four pieces.
fn minus(a: Rect, b: Rect) -> Vec<Rect> {
    let Some(b) = a.intersect(&b) else { return vec![a] };
    let pieces = [Rect { bottom: b.top, ..a }, Rect { top: b.bottom, ..a }, Rect { right: b.left, top: b.top, bottom: b.bottom, ..a }, Rect { left: b.right, top: b.top, bottom: b.bottom, ..a }];
    pieces.into_iter().filter(|r| r.width() > 0 && r.height() > 0).collect()
}

/// The window on one monitor.
struct Pane { w: Win, scene: Scene }
impl Drop for Pane { fn drop(&mut self) { unsafe { let _ = DestroyWindow(self.w.h()); } } }
impl Pane {
    /// Hidden.
    fn new(f: &Frozen) -> windows::core::Result<Pane> {
        let scene = Scene::new(&f.screen, f.monitor.dpi).ok_or(E_OUTOFMEMORY)?;
        let w = pump::window(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, WS_POPUP, "MacButWindows screenshot")?;
        Ok(Pane { w, scene })
    }
    /// Shows the window for Windows, but not yet for the user.
    fn show(&self, r: Rect) -> windows::core::Result<()> {
        let _ = self.cloak(true); // without it the window only appears a moment too early
        pump::show_on_top(self.w, r);
        let mut real = RECT::default();
        unsafe { GetWindowRect(self.w.h(), &mut real)? };
        // Every pixel of the monitor must be covered, and the mouse positions must fit.
        if (Rect { left: real.left, top: real.top, right: real.right, bottom: real.bottom }) != r { return Err(E_FAIL.into()) }
        self.present(self.scene.bounds());
        Ok(())
    }
    fn cloak(&self, on: bool) -> windows::core::Result<()> {
        let on = BOOL::from(on);
        unsafe { DwmSetWindowAttribute(self.w.h(), DWMWA_CLOAK, (&raw const on).cast(), size_of_val(&on) as u32) }
    }
    fn present(&self, r: Rect) { self.scene.picture.present(self.w, r, Point { x: r.left, y: r.top }) }
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;
    use windows::Win32::Graphics::Gdi::{CLR_INVALID, GetDC, GetPixel, ReleaseDC};

    fn px(s: &Surface, x: i32, y: i32) -> u32 { let i = ((y * s.size().0 + x) * 4) as usize; u32::from_le_bytes(s.pixels()[i..i + 4].try_into().unwrap()) }
    fn plain(w: i32, h: i32, c: Color) -> Surface { let mut s = Surface::new(w, h).unwrap(); s.fill(rect(0, 0, w, h), c); s }
    /// `c` lies over `below`, both 0xAARRGGBB.
    fn mixed(below: u32, c: Color) -> u32 { let mut s = Surface::new(1, 1).unwrap(); s.pixels_mut().copy_from_slice(&below.to_le_bytes()); s.fill(rect(0, 0, 1, 1), c); px(&s, 0, 0) }

    #[test] fn pieces_of_a_rectangle() {
        let a = rect(-3, -3, 9, 7);
        for b in [rect(0, 0, 4, 4), rect(-9, -9, 0, 0), rect(-3, -3, 9, 7), rect(-20, 2, 20, 3), rect(5, -20, 6, 20), rect(20, 20, 30, 30), Rect::default(), rect(-20, -20, 20, 20)] {
            let parts = minus(a, b);
            for y in -5..12 { for x in -5..12 { let p = Point { x, y }; assert_eq!(parts.iter().filter(|r| r.contains(p)).count(), (a.contains(p) && !b.contains(p)) as usize, "{b:?} at {x},{y}"); } }
        }
        let o = outline(rect(2, 2, 4, 5), 2);
        for y in -2..9 { for x in -2..9 { let p = Point { x, y }; assert_eq!(o.iter().filter(|r| r.contains(p)).count(), (rect(0, 0, 6, 7).contains(p) && !rect(2, 2, 4, 5).contains(p)) as usize, "{x},{y}"); } }
    }

    /// The stored pictures. `.` dimmed, `#` as it was, `t` tinted, `|` the line of a selection, `@` the line around a window.
    #[test] fn what_it_looks_like() {
        let screen = plain(20, 9, Color(0xFF64_90C8));
        let draw = |look: Look, dpi| {
            let mut s = Scene::new(&screen, dpi).unwrap(); s.change(&screen, look);
            let (as_is, dim, tint) = (0xFF64_90C8, mixed(0xFF64_90C8, SHADE), mixed(0xFF64_90C8, TINT));
            assert!([dim, tint, LINE.0, PICKED.0].iter().all(|c| *c != as_is && c >> 24 == 255));
            (0..9).map(|y| (0..20).map(|x| match px(&s.picture, x, y) { p if p == as_is => '#', p if p == dim => '.', p if p == tint => 't', p if p == LINE.0 => '|', p if p == PICKED.0 => '@', _ => '?' }).collect::<String>()).collect::<Vec<_>>()
        };
        assert_eq!(draw(Look::default(), 96), vec![".".repeat(20); 9]);
        assert_eq!(draw(Look { bright: Some(rect(3, 2, 9, 6)), ..Look::default() }, 96), [
            "....................",
            "..||||||||..........",
            "..|######|..........",
            "..|######|..........",
            "..|######|..........",
            "..|######|..........",
            "..||||||||..........",
            "....................",
            "...................."]);
        // At the edge of the monitor, at 200 %.
        assert_eq!(draw(Look { bright: Some(rect(15, 0, 20, 4)), ..Look::default() }, 192), [
            ".............||#####",
            ".............||#####",
            ".............||#####",
            ".............||#####",
            ".............|||||||",
            ".............|||||||",
            "....................",
            "....................",
            "...................."]);
        assert_eq!(draw(Look { bright: Some(rect(4, 4, 10, 9)), picking: true, label: None }, 96), [
            "....................",
            ".@@@@@@@@@@@@.......",
            ".@@@@@@@@@@@@.......",
            ".@@@@@@@@@@@@.......",
            ".@@@tttttt@@@.......",
            ".@@@tttttt@@@.......",
            ".@@@tttttt@@@.......",
            ".@@@tttttt@@@.......",
            ".@@@tttttt@@@......."]);
    }

    /// Any order of changes must end in the picture that one change alone gives, and must report every pixel it touched.
    #[test] fn drawing_only_the_changes_is_the_same_as_drawing_everything() {
        const W: i32 = 220; const H: i32 = 130;
        let screen = pretend(rect(0, 0, W, H), 96).screen;
        let mut n = 7u32; let mut random = |below: i32| { n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (n >> 8) as i32 % below };
        for dpi in [96, 144] {
            let mut scene = Scene::new(&screen, dpi).unwrap();
            for step in 0..150 {
                let (x, y) = (random(W + 20) - 10, random(H + 20) - 10); let area = rect(x, y, x + 1 + random(120), y + 1 + random(90));
                let bright = if random(4) > 0 { area.intersect(&rect(0, 0, W, H)) } else { None };
                let label = (random(3) > 0).then(|| scene.label(format!("{} × {}", random(4000), random(3000)), Point { x: random(W + 40) - 20, y: random(H + 40) - 20 }));
                // Often only a little changes, as when the mouse moves.
                let to = if random(3) == 0 { Look { bright: scene.look.bright.map(|r| Rect { right: r.right + 1, bottom: r.bottom - 1, ..r }).filter(|r| r.height() > 0), ..scene.look.clone() } } else { Look { bright, picking: random(4) == 0, label } };
                let before = scene.picture.pixels().to_vec();
                let areas = scene.change(&screen, to.clone()); assert_eq!(scene.look, to);
                let mut fresh = Scene::new(&screen, dpi).unwrap(); fresh.change(&screen, to.clone());
                assert!(scene.picture.pixels() == fresh.picture.pixels(), "step {step} at {dpi}: {to:?}");
                for (i, (a, b)) in before.as_chunks::<4>().0.iter().zip(scene.picture.pixels().as_chunks::<4>().0).enumerate() { if a != b { let p = Point { x: i as i32 % W, y: i as i32 / W }; assert!(areas.iter().any(|r| r.contains(p)), "step {step}: {p:?} changed unseen") } }
                assert!(areas.iter().all(|r| r.intersect(&scene.bounds()) == Some(*r))); assert!(scene.change(&screen, to).is_empty());
            }
        }
    }
    #[test] fn the_label_stays_on_the_monitor_and_off_the_pointer() {
        for (dpi, w, h) in [(96, 1920, 1080), (120, 3440, 1440), (144, 3840, 2160)] {
            let s = Scene { picture: Surface::new(w, h).unwrap(), look: Look::default(), dpi, font: Font::new("Segoe UI", scaled(12, dpi), 600) };
            for x in [-50, 0, 1, w / 2, w - 120, w - 1, w + 900] { for y in [-9, 0, h / 2, h - 30, h - 1, h + 5] {
                let (r, text) = s.label("3840 × 2160".into(), Point { x, y }); assert_eq!(text, "3840 × 2160");
                assert_eq!(r.intersect(&s.bounds()), Some(r), "{x},{y}"); assert!(!r.contains(Point { x, y })); assert!((scaled(70, dpi)..scaled(130, dpi)).contains(&r.width()), "{r:?}");
            } }
            let (r, _) = s.label("1, 2".into(), Point { x: 100, y: 100 }); assert_eq!((r.left, r.top), (100 + scaled(14, dpi), 100 + scaled(14, dpi)));
        }
        // All of the text is there: the same letters as in a box with room to spare.
        let mut s = Scene::new(&plain(400, 100, Color(0xFF00_0000)), 96).unwrap();
        let (r, text) = s.label("1234 × 1080".into(), Point { x: 100, y: 10 }); let room = Rect { left: r.left - 50, right: r.right + 50, ..r };
        let mut ink = |r: Rect| { s.picture.pixels_mut().fill(0); s.picture.text(r, &text, &s.font, LINE, Align::Centre); s.picture.pixels().to_vec() }; assert!(ink(r) == ink(room));
    }
    #[test] fn keys_of_the_shortcut_count_after_they_were_let_go() {
        let mut f = Fresh::default(); assert_eq!([true, true, false, true, true, false, true].map(|d| f.counts(d)), [false, false, false, true, true, false, true]);
        let mut f = Fresh::default(); f.counts(false); assert!(f.counts(true));
    }

    fn at(x: i32, y: i32) -> isize { (y as u16 as isize) << 16 | x as u16 as isize }
    /// Two pretend monitors with different scaling, one left of and above the main one.
    fn two() -> Vec<Frozen> { vec![pretend(rect(0, 0, 400, 300), 96), pretend(rect(-300, -100, 0, 150), 144)] }
    const WINDOWS: [Target; 2] = [Target { window: Win(1), frame: Rect { left: -100, top: 20, right: 60, bottom: 90 } }, Target { window: Win(2), frame: Rect { left: -300, top: -100, right: 0, bottom: 150 } }];
    fn open() -> Overlay { Overlay::open(two(), WINDOWS.to_vec()).unwrap() }
    impl Overlay {
        fn send(&mut self, i: usize, msg: u32, lp: isize) -> Option<Choice> { let (answer, choice) = self.on_window(self.panes[i].w, msg, 0, lp); assert_eq!(answer, Some(0)); choice }
        fn visible(&self) -> Vec<bool> { self.panes.iter().map(|p| unsafe { IsWindowVisible(p.w.h()) }.as_bool()).collect() }
        fn bright(&self) -> [Option<Rect>; 2] { [0, 1].map(|i| self.panes[i].scene.look.bright) }
    }
    /// What the window shows there. None where no real monitor is, because Windows does not draw there: the pretend ones may lie beside it.
    fn on_screen(w: Win, x: i32, y: i32) -> Option<u32> { unsafe { let dc = GetDC(Some(w.h())); let c = GetPixel(dc, x, y); ReleaseDC(Some(w.h()), dc); (c.0 != CLR_INVALID).then_some(0xFF00_0000 | (c.0 & 0xFF) << 16 | c.0 & 0xFF00 | c.0 >> 16 & 0xFF) } }

    #[test] fn the_windows_cover_every_monitor_without_the_focus() {
        on_private_desktop("cover", || unsafe {
            let before = GetForegroundWindow();
            // Also the real monitors: their size and scaling are what can go wrong.
            for frozen in [two(), mbw_win::monitors::all().into_iter().map(|m| Frozen { monitor: m, screen: plain(m.rect.width(), m.rect.height(), Color(0xFF30_6090)) }).collect()] {
                let o = Overlay::open(frozen, vec![]).unwrap(); assert_eq!(GetForegroundWindow(), before);
                for (p, f) in o.panes.iter().zip(&o.frozen) {
                    let (mut r, mut client, m) = (RECT::default(), RECT::default(), f.monitor.rect);
                    GetWindowRect(p.w.h(), &mut r).unwrap(); GetClientRect(p.w.h(), &mut client).unwrap();
                    assert_eq!((r.left, r.top, r.right, r.bottom), (m.left, m.top, m.right, m.bottom)); assert_eq!((client.right, client.bottom), (m.width(), m.height()));
                    let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(p.w.h(), GWL_EXSTYLE) as u32); assert!(ex.contains(WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW)); assert!(IsWindowVisible(p.w.h()).as_bool());
                    for (x, y) in [(0, 0), (m.width() - 1, m.height() - 1), (m.width() / 2, 7)] { assert!(on_screen(p.w, x, y).is_none_or(|c| c == px(&p.scene.picture, x, y)), "{m:?} at {x},{y}") }
                }
                let all: Vec<Win> = o.panes.iter().map(|p| p.w).collect(); assert_eq!(o.window(), all[0]);
                drop(o); assert!(all.iter().all(|w| !IsWindow(Some(w.h())).as_bool()));
            }
            assert!(Overlay::open(vec![], vec![]).is_err());
        });
    }
    /// On the user's desktop, but beyond every monitor. Only there does Windows really hide and show windows this way.
    #[test] fn in_the_end_nothing_is_cloaked() {
        use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
        physical();
        let far = rect(-30_000, -30_000, -29_800, -29_900); let mut o = Overlay::open(vec![pretend(far, 96)], vec![]).unwrap();
        let mut hidden = 9u32; unsafe { DwmGetWindowAttribute(o.window().h(), DWMWA_CLOAKED, (&raw mut hidden).cast(), 4) }.unwrap(); assert_eq!((hidden, o.visible()), (0, vec![true]));
        o.panes[0].cloak(true).unwrap(); unsafe { DwmGetWindowAttribute(o.window().h(), DWMWA_CLOAKED, (&raw mut hidden).cast(), 4) }.unwrap(); assert_eq!(hidden, 1);
        o.key(OverlayKey::Esc); assert_eq!(o.visible(), [false]);
    }
    #[test] fn dragging_selects_an_area_on_the_monitor_where_it_began() {
        on_private_desktop("drag", || {
            let mut o = open();
            assert!(o.send(1, WM_MOUSEMOVE, at(100, 50)).is_none()); assert_eq!(o.panes[1].scene.look.label.clone().unwrap().1, "100, 50"); assert!(o.panes[0].scene.look.label.is_none());
            assert!(o.send(1, WM_LBUTTONDOWN, at(100, 50)).is_none()); assert!(o.send(1, WM_MOUSEMOVE, at(149, 89)).is_none());
            let look = o.panes[1].scene.look.clone(); assert_eq!((look.bright, look.label.unwrap().1.as_str()), (Some(rect(100, 50, 150, 90)), "50 × 40"));
            // What the user sees: the area as it was, the rest dimmed.
            for (x, y, c) in [(100, 50, pattern(100, 50)), (98, 48, LINE.0), (20, 20, mixed(pattern(20, 20), SHADE))] { assert!(on_screen(o.panes[1].w, x, y).is_none_or(|s| s == c), "{x},{y}") }
            // Space moves it.
            assert!(o.key(OverlayKey::SpaceDown).is_none()); assert!(o.send(1, WM_MOUSEMOVE, at(139, 99)).is_none()); assert!(o.key(OverlayKey::SpaceUp).is_none());
            assert_eq!(o.bright(), [None, Some(rect(90, 60, 140, 100))]);
            // On to the other monitor: it stops at the edge. The button comes up there, reported by the other window.
            assert!(o.send(1, WM_MOUSEMOVE, at(500, 109)).is_none()); assert_eq!(o.bright(), [None, Some(rect(90, 60, 300, 110))]); assert_eq!(o.panes[0].scene.look, Look::default());
            assert!(o.send(0, WM_MOUSEMOVE, at(-150, -20)).is_none()); assert_eq!(o.bright(), [None, Some(rect(90, 60, 151, 81))]);
            assert_eq!(o.visible(), [true; 2]);
            let Some(Choice::Area { monitor, rect: r }) = o.send(0, WM_LBUTTONUP, at(200, 9)) else { panic!() };
            assert_eq!((monitor, r), (1, rect(-210, -40, 0, 10))); assert_eq!(o.visible(), [false; 2]);
        });
    }
    #[test] fn shift_and_option_change_the_drag() {
        on_private_desktop("held", || {
            let mut o = open(); let p = |x, y| Point { x, y };
            o.mouse(WM_LBUTTONDOWN, p(200, 100), false, false); o.mouse(WM_MOUSEMOVE, p(220, 110), false, true); assert_eq!(o.bright()[0], Some(rect(180, 90, 221, 111)));
            o.mouse(WM_MOUSEMOVE, p(219, 109), false, false); o.mouse(WM_MOUSEMOVE, p(259, 114), true, false); assert_eq!(o.bright()[0], Some(rect(200, 100, 260, 110)));
        });
    }
    #[test] fn space_picks_a_window() {
        on_private_desktop("pick", || {
            let mut o = open(); o.send(0, WM_MOUSEMOVE, at(30, 50));
            assert!(o.key(OverlayKey::SpaceDown).is_none()); assert!(o.key(OverlayKey::SpaceUp).is_none());
            assert!(o.send(0, WM_LBUTTONUP, at(30, 50)).is_none(), "the button was down before, for something else");
            // It lies on both monitors and is lit up on both.
            assert_eq!(o.bright(), [Some(rect(0, 20, 60, 90)), Some(rect(200, 120, 300, 190))]); assert_eq!([on_screen(o.panes[0].w, 30, 50), on_screen(o.panes[0].w, 300, 9)], [mixed(pattern(30, 50), TINT), mixed(pattern(300, 9), SHADE)].map(Some));
            o.send(1, WM_MOUSEMOVE, at(10, 10)); assert_eq!(o.bright(), [None, Some(rect(0, 0, 300, 250))]);
            o.send(0, WM_MOUSEMOVE, at(390, 290)); assert_eq!(o.bright(), [None, None]);
            // A click beside every window does nothing, and is over when the button comes up.
            assert!(o.send(0, WM_LBUTTONDOWN, at(390, 290)).is_none()); assert!(o.send(0, WM_LBUTTONUP, at(390, 290)).is_none()); assert!(o.send(0, WM_LBUTTONUP, at(30, 50)).is_none());
            // Space again goes back, and forth.
            o.key(OverlayKey::SpaceDown); assert_eq!(o.bright(), [None, None]); assert!(o.panes[0].scene.look.label.is_some()); o.key(OverlayKey::SpaceDown); assert!(o.panes[0].scene.look.label.is_none());
            assert!(o.send(0, WM_LBUTTONDOWN, at(30, 50)).is_none());
            let Some(Choice::Window(t)) = o.send(0, WM_LBUTTONUP, at(31, 50)) else { panic!() }; assert_eq!(t, WINDOWS[0]); assert_eq!(o.visible(), [false; 2]);
        });
    }
    #[test] fn it_can_always_be_left() {
        on_private_desktop("leave", || {
            let mut o = open(); assert!(matches!(o.key(OverlayKey::Esc), Some(Choice::Cancelled))); assert_eq!(o.visible(), [false; 2]);
            for (i, msg) in [(0, WM_RBUTTONUP), (1, WM_RBUTTONUP), (1, WM_DISPLAYCHANGE), (0, WM_CLOSE)] { for busy in [false, true] {
                let mut o = open(); if busy { o.send(0, WM_LBUTTONDOWN, at(5, 5)); o.send(0, WM_MOUSEMOVE, at(50, 50)); }
                assert!(matches!(o.send(i, msg, 0), Some(Choice::Cancelled)), "{msg}"); assert_eq!(o.visible(), [false; 2]);
            } }
            let mut o = open(); let w = o.window(); assert!(matches!(o.on_window(w, WM_TIMER, LIMIT, 0), (Some(0), Some(Choice::Cancelled))));
            // A plain click, and one that trembles a little.
            for to in [at(40, 40), at(42, 42)] { let mut o = open(); assert!(o.send(0, WM_LBUTTONDOWN, at(40, 40)).is_none()); assert!(matches!(o.send(0, WM_LBUTTONUP, to), Some(Choice::Cancelled))); }
            // The right button only counts when it comes up, and other timers and windows are not ours.
            let mut o = open(); let w = o.window(); for (w, msg, wp) in [(w, WM_RBUTTONDOWN, 0), (w, WM_TIMER, 99), (Win(5), WM_LBUTTONUP, 0)] { assert!(matches!(o.on_window(w, msg, wp, 0), (None, None))); } assert_eq!(o.visible(), [true; 2]);
            assert!(matches!(o.on_window(w, WM_MOUSEACTIVATE, 0, 0), (Some(3), None)));
        });
    }
    /// The time limit is a real timer.
    #[test] fn the_limit_is_set() {
        on_private_desktop("limit", || unsafe {
            let o = open(); let w = o.window(); assert!(KillTimer(Some(w.h()), LIMIT).is_ok(), "no timer"); assert!(KillTimer(Some(w.h()), LIMIT).is_err());
        });
    }
    /// Not a check. `cargo test --release -p mbw-app shot -- --ignored --nocapture`
    #[test] #[ignore] fn timings() {
        on_private_desktop("timing", || {
            let all = rect(0, 0, 3840, 2160); let screen = plain(all.right, all.bottom, Color(0xFF30_6090)); let f = Frozen { monitor: mbw_win::monitors::Monitor { rect: all, ..pretend(rect(0, 0, 1, 1), 144).monitor }, screen };
            let time = |n: &str, f: &mut dyn FnMut(i32)| { let t = std::time::Instant::now(); for i in 0..20 { f(i) } println!("{n}: {:.2} ms", t.elapsed().as_secs_f64() * 50.0) };
            let t = std::time::Instant::now(); let mut o = Overlay::open(vec![f], vec![Target { window: Win(1), frame: rect(0, 0, 3000, 2160) }]).unwrap(); println!("open: {:.1?}", t.elapsed());
            time("move the pointer", &mut |i| { o.mouse(WM_MOUSEMOVE, Point { x: 500 + i * 9, y: 400 + i }, false, false); });
            o.mouse(WM_LBUTTONDOWN, Point { x: 100, y: 100 }, false, false); time("drag a big area", &mut |i| { o.mouse(WM_MOUSEMOVE, Point { x: 3500 + i * 9, y: 1900 + i * 5 }, false, false); });
            o.doing = Doing::Pick { pressed: false }; time("light up a big window", &mut |i| { o.mouse(WM_MOUSEMOVE, Point { x: if i % 2 == 0 { 10 } else { 3500 }, y: 10 }, false, false); });
        });
    }
}
