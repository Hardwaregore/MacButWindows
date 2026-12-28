//! The row of app icons shown by cmd+Tab. Drawing and selection only; `desk` decides what happens with the choice.
//!
//! It looks like the one of macOS: a panel of frosted glass with big icons, a soft light behind the selected one and its name below.
//! Windows has no frosted glass for a window that never gets the focus. So a blurred picture of the screen behind the panel is taken when it appears.
use mbw_core::geom::{Point, Rect};
use mbw_win::apps::{self, App, AppKey};
use mbw_win::gdi::{self, Align, Color, Font, Image, Surface};
use mbw_win::monitors::{self, Monitor};
use mbw_win::{Win, pump};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use windows::Win32::UI::WindowsAndMessaging::*;

// Timers of the panel's window.
const SHOW: usize = 1;
const ICONS: usize = 2;
/// Whoever lets go of Command earlier sees nothing.
const DELAY_MS: u32 = 120;

// Sizes for 100 %.
const ICON: i32 = 104;
const SMALLEST_ICON: i32 = 48;
const PADDING: i32 = 18;
const LABEL: i32 = 30;
const FROM_THE_SIDES: i32 = 40;
/// Room for the shadow around the panel.
const SHADOW: i32 = 40;

pub struct Switcher {
    w: Win,
    /// Empty: closed.
    apps: Vec<App>,
    selected: usize,
    /// The first app of the row that can be seen. Only a very long row has to scroll.
    first: usize,
    /// None: not on the screen yet.
    shown: Option<Shown>,
    icons: Icons,
    /// Where the pointer was last. Windows also reports a "move" when a window appears under a pointer that lies still.
    pointer: Option<Point>,
}
struct Shown { monitor: Monitor, dark: bool, glass: Option<Glass>, layout: Layout, empty: Surface }

impl Switcher {
    /// Creates the hidden window on the calling thread.
    pub fn new() -> windows::core::Result<Switcher> { Switcher::with(apps::icon) }
    fn with(load: fn(&App, i32) -> Option<Image>) -> windows::core::Result<Switcher> {
        let w = pump::window(WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST, WS_POPUP, "MacButWindows app switcher")?;
        Ok(Switcher { w, apps: vec![], selected: 0, first: 0, shown: None, icons: Icons::new(load), pointer: None })
    }

    /// `apps` in most-recently-used order. Shows itself 120 ms later, so a quick tap draws nothing.
    pub fn open(&mut self, apps: Vec<App>, back: bool) {
        self.close();
        if apps.is_empty() { return }
        self.selected = if back { apps.len() - 1 } else { 1.min(apps.len() - 1) };
        self.apps = apps;
        self.icons.forget_all_but(&self.apps);
        let m = monitors::under_pointer();
        self.load_icons(Layout::new(self.apps.len(), &m).icon);
        pump::start_timer(self.w, SHOW, DELAY_MS);
    }
    pub fn is_open(&self) -> bool { !self.apps.is_empty() }

    /// Moves the selection. Wraps, except when `repeat` (the key is being held) at the end of the row.
    pub fn step(&mut self, back: bool, repeat: bool) {
        if !self.is_open() { return }
        let last = self.apps.len() - 1;
        self.selected = match self.selected {
            0 if back => if repeat { 0 } else { last },
            n if back => n - 1,
            n if n < last => n + 1,
            n => if repeat { n } else { 0 },
        };
        self.draw();
    }
    pub fn selected(&self) -> Option<&App> { self.apps.get(self.selected) }

    /// The app list changed while open. Keeps the selection on the same app if it is still there.
    /// The others keep their places as well, whatever has come to the front meanwhile; new ones go to the end.
    pub fn update(&mut self, mut apps: Vec<App>) {
        if !self.is_open() { return }
        if apps.is_empty() { return self.close() }
        apps.sort_by_key(|a| self.apps.iter().position(|b| b.key == a.key).unwrap_or(usize::MAX));
        let same = apps.iter().map(|a| &a.key).eq(self.apps.iter().map(|a| &a.key));
        let place = self.selected().and_then(|old| apps.iter().position(|a| a.key == old.key));
        self.selected = place.unwrap_or(self.selected).min(apps.len() - 1);
        self.apps = apps;
        if same { return }
        if let Some(s) = self.shown.take() { self.show(s.monitor, s.dark, s.glass) }
    }

    pub fn close(&mut self) {
        pump::stop_timer(self.w, SHOW);
        pump::stop_timer(self.w, ICONS);
        pump::hide(self.w);
        self.apps.clear();
        (self.selected, self.first, self.shown, self.pointer) = (0, 0, None, None);
    }

    /// Some(true): an icon was clicked and is now selected; the caller commits. Some(false): the message was ours. None: it was not.
    pub fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> Option<bool> {
        if w != self.w { return None }
        match msg {
            WM_TIMER if wp == SHOW => { pump::stop_timer(w, SHOW); self.appear() }
            WM_TIMER if wp == ICONS => {
                if self.icons.collect() { self.draw() }
                if self.icons.waiting.is_empty() { pump::stop_timer(w, ICONS) }
            }
            WM_MOUSEMOVE => {
                let Some(s) = &self.shown else { return Some(false) };
                let (p, at) = (position(lp), s.layout.window());
                let now = Point { x: p.x + at.left, y: p.y + at.top };
                let moved = self.pointer.replace(now).is_some_and(|before| before != now);
                if let Some(i) = self.hit(p).filter(|i| moved && *i != self.selected) { self.selected = i; self.draw() }
            }
            WM_LBUTTONUP => {
                let Some(i) = self.hit(position(lp)) else { return Some(false) };
                self.selected = i;
                return Some(true);
            }
            WM_DISPLAYCHANGE => if self.shown.take().is_some() { self.appear() },
            // The size is our own business.
            WM_DPICHANGED => {}
            _ => return None,
        }
        Some(false)
    }
    /// The app at a place in our window.
    fn hit(&self, p: Point) -> Option<usize> {
        let l = &self.shown.as_ref()?.layout;
        (0..l.cells).find(|i| l.cell(*i).contains(p)).map(|i| self.first + i)
    }

    fn appear(&mut self) {
        if !self.is_open() { return }
        let monitor = monitors::under_pointer();
        self.show(monitor, gdi::taskbar_is_dark(), Glass::take(&monitor));
        // Without a picture there is nothing to show. The keys still work.
        if let Some(s) = &self.shown { pump::show_on_top(self.w, s.layout.window()) }
    }
    fn show(&mut self, monitor: Monitor, dark: bool, glass: Option<Glass>) {
        let layout = Layout::new(self.apps.len(), &monitor);
        self.load_icons(layout.icon);
        self.shown = empty_panel(&layout, glass.as_ref(), dark).map(|empty| Shown { monitor, dark, glass, layout, empty });
        self.draw();
    }
    fn draw(&mut self) {
        let Some(s) = &self.shown else { return };
        self.first = scrolled(self.first, self.selected, s.layout.cells, self.apps.len());
        let row = &self.apps[self.first..(self.first + s.layout.cells).min(self.apps.len())];
        let icons: Vec<Option<&Image>> = row.iter().map(|a| self.icons.get(&a.key)).collect();
        let (at, name) = (self.selected - self.first, self.selected().map_or("", |a| &a.name));
        if let Some(picture) = panel(s, &icons, at, name) {
            let to = s.layout.window();
            picture.present_layered(self.w, Point { x: to.left, y: to.top });
        }
    }
    fn load_icons(&mut self, px: i32) {
        self.icons.want(&self.apps, px);
        if !self.icons.waiting.is_empty() { pump::start_timer(self.w, ICONS, 15) }
    }
}

/// The place in a mouse message. Two signed halves.
fn position(lp: isize) -> Point { Point { x: lp as i16 as i32, y: (lp >> 16) as i16 as i32 } }
/// The first app to show, so that the selected one can be seen and no place stays empty.
fn scrolled(first: usize, selected: usize, cells: usize, apps: usize) -> usize {
    first.min(selected).max((selected + 1).saturating_sub(cells)).min(apps.saturating_sub(cells))
}

/// The pictures of the running apps. They are loaded by a thread of their own, because the first time takes a while and a broken file or a slow
/// network drive must not stop the window commands.
struct Icons { load: fn(&App, i32) -> Option<Image>, have: HashMap<AppKey, (i32, Option<Image>)>, waiting: HashSet<AppKey>, tx: Sender<Loaded>, rx: Receiver<Loaded> }
type Loaded = (AppKey, i32, Option<Image>);
impl Icons {
    fn new(load: fn(&App, i32) -> Option<Image>) -> Icons {
        let (tx, rx) = channel();
        Icons { load, have: HashMap::new(), waiting: HashSet::new(), tx, rx }
    }
    /// Until a better size is there, one that is there is used.
    fn get(&self, key: &AppKey) -> Option<&Image> { self.have.get(key)?.1.as_ref() }
    fn forget_all_but(&mut self, apps: &[App]) { self.have.retain(|k, _| apps.iter().any(|a| a.key == *k)) }
    fn want(&mut self, apps: &[App], px: i32) {
        let missing = |a: &&App| !self.waiting.contains(&a.key) && self.have.get(&a.key).is_none_or(|(have, _)| *have != px);
        let missing: Vec<App> = apps.iter().filter(missing).cloned().collect();
        if missing.is_empty() { return }
        let keys: Vec<AppKey> = missing.iter().map(|a| a.key.clone()).collect();
        let (load, tx) = (self.load, self.tx.clone());
        let work = move || for app in missing {
            let image = load(&app, px);
            if tx.send((app.key, px, image)).is_err() { return }
        };
        if std::thread::Builder::new().name("icons".into()).spawn(work).is_ok() { self.waiting.extend(keys) }
    }
    /// True: there is something new to draw.
    fn collect(&mut self) -> bool {
        let before = self.waiting.len();
        for (key, px, image) in self.rx.try_iter() {
            self.waiting.remove(&key);
            self.have.insert(key, (px, image));
        }
        self.waiting.len() != before
    }
}

/// `n` is meant for 100 %.
fn scaled(n: i32, dpi: u32) -> i32 { (n * dpi as i32 + 48) / 96 }

/// Where everything is. Only `panel` is on the screen, the rest is inside our window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Layout { panel: Rect, dpi: u32, icon: i32, /** How many apps can be seen at once. */ cells: usize }
impl Layout {
    fn new(apps: usize, m: &Monitor) -> Layout {
        let px = |n| scaled(n, m.dpi);
        let room = m.work.width() - 2 * px(FROM_THE_SIDES) - 2 * px(PADDING);
        let apps = apps.max(1);
        let icon = (room / apps as i32 * 3 / 4).clamp(px(SMALLEST_ICON), px(ICON));
        let cells = apps.min((room / side(icon)).max(1) as usize);
        let (w, h) = (cells as i32 * side(icon) + 2 * px(PADDING), height(icon, m.dpi));
        let (left, top) = (m.rect.left + (m.rect.width() - w) / 2, m.rect.top + (m.rect.height() - h) / 2);
        Layout { panel: Rect { left, top, right: left + w, bottom: top + h }, dpi: m.dpi, icon, cells }
    }
    fn px(&self, n: i32) -> i32 { scaled(n, self.dpi) }
    /// Panel and shadow, on the screen.
    fn window(&self) -> Rect { let s = self.px(SHADOW); Rect { left: self.panel.left - s, top: self.panel.top - s, right: self.panel.right + s, bottom: self.panel.bottom + s } }
    /// The panel in our window.
    fn inside(&self) -> Rect { let s = self.px(SHADOW); Rect { left: s, top: s, right: s + self.panel.width(), bottom: s + self.panel.height() } }
    /// The square around icon number `i`, in our window.
    fn cell(&self, i: usize) -> Rect {
        let (p, side) = (self.inside(), side(self.icon));
        let (left, top) = (p.left + self.px(PADDING) + i as i32 * side, p.top + self.px(PADDING));
        Rect { left, top, right: left + side, bottom: top + side }
    }
}
fn side(icon: i32) -> i32 { icon + icon / 3 }
fn height(icon: i32, dpi: u32) -> i32 { scaled(PADDING, dpi) + side(icon) + scaled(LABEL, dpi) + scaled(PADDING, dpi) / 2 }

/// A blurred picture of the screen, small, and where it belongs: the full width of the monitor, so that the panel can change its size.
struct Glass { image: Image, place: Rect }
impl Glass {
    /// None if Windows does not let us look, as on the lock screen.
    fn take(m: &Monitor) -> Option<Glass> {
        let h = height(scaled(ICON, m.dpi), m.dpi);
        let top = m.rect.top + (m.rect.height() - h) / 2;
        let place = Rect { top, bottom: top + h, ..m.rect };
        let mut screen = Surface::new(place.width(), h)?;
        if !screen.grab_screen(place) { return None }
        Glass::from(&screen, place, m.dpi)
    }
    fn from(screen: &Surface, place: Rect, dpi: u32) -> Option<Glass> {
        let shrink = scaled(8, dpi).max(1);
        let mut image = small(&picture(screen), shrink)?;
        blur(&mut image, 6);
        // Stronger colours, or it would look like dirty glass.
        for p in image.bgra.as_chunks_mut::<4>().0 {
            let grey = (p[0] as i32 * 29 + p[1] as i32 * 150 + p[2] as i32 * 77) / 256;
            for c in &mut p[..3] { *c = (grey + (*c as i32 - grey) * 8 / 5).clamp(0, 255) as u8 }
        }
        Some(Glass { image, place })
    }
}
fn picture(s: &Surface) -> Image { let (w, h) = s.size(); Image { w: w as u32, h: h as u32, bgra: s.pixels().to_vec() } }
fn small(image: &Image, shrink: i32) -> Option<Image> {
    let mut s = Surface::new((image.w as i32 / shrink).max(1), (image.h as i32 / shrink).max(1))?;
    let (right, bottom) = s.size();
    s.image(image, Rect { left: 0, top: 0, right, bottom });
    Some(picture(&s))
}
/// Three averages in a row look like a real lens. `radius` in pixels.
fn blur(image: &mut Image, radius: usize) {
    let (w, h) = (image.w as usize, image.h as usize);
    let px = image.bgra.as_chunks_mut::<4>().0;
    for _ in 0..3 {
        for y in 0..h { average(px, y * w, 1, w, radius) }
        for x in 0..w { average(px, x, w, h, radius) }
    }
}
/// Every pixel of one row or column becomes the average of its neighbours. The pixels at the ends count for those that are missing.
fn average(px: &mut [[u8; 4]], start: usize, step: usize, len: usize, radius: usize) {
    if len == 0 { return }
    let line: Vec<[u8; 4]> = (0..len).map(|i| px[start + i * step]).collect();
    let at = |i: isize| line[i.clamp(0, len as isize - 1) as usize];
    let (r, n) = (radius as isize, 2 * radius as u32 + 1);
    let mut sum = [0u32; 4];
    for i in -r..=r { for (s, c) in sum.iter_mut().zip(at(i)) { *s += c as u32 } }
    for i in 0..len {
        px[start + i * step] = sum.map(|s| ((s + n / 2) / n) as u8);
        let i = i as isize;
        for ((s, new), old) in sum.iter_mut().zip(at(i + r + 1)).zip(at(i - r)) { *s = *s + new as u32 - old as u32 }
    }
}

struct Colors { tint: Color, plain: Color, line: Color, light: Color, tile: Color, ink: Color }
fn colors(dark: bool) -> Colors {
    let [tint, plain, line, light, tile, ink] = if dark { [0x9E24_2426, 0xFF2E_2E30, 0x40FF_FFFF, 0x33FF_FFFF, 0x24FF_FFFF, 0xF2FF_FFFF] } else { [0xA8F4_F4F6, 0xFFEC_ECEE, 0x2E00_0000, 0x2400_0000, 0x1C00_0000, 0xD900_0000] }.map(Color);
    Colors { tint, plain, line, light, tile, ink }
}

/// Shadow, glass and edge. It stays the same while the selection moves.
fn empty_panel(l: &Layout, glass: Option<&Glass>, dark: bool) -> Option<Surface> {
    let (window, inside, c) = (l.window(), l.inside(), colors(dark));
    let (w, h, radius) = (inside.width(), inside.height(), l.px(26));
    let all = Rect { left: 0, top: 0, right: window.width(), bottom: window.height() };
    let mut s = Surface::new(all.right, all.bottom)?;

    let shrink = l.px(4).max(1);
    let part = |n: i32| n / shrink;
    let mut shadow = Surface::new(part(all.right).max(1), part(all.bottom).max(1))?;
    let down = l.px(8);
    shadow.round_rect(Rect { left: part(inside.left), top: part(inside.top + down), right: part(inside.right), bottom: part(inside.bottom + down) }, part(radius), Color(0x6600_0000));
    let mut shadow = picture(&shadow);
    blur(&mut shadow, 2);
    s.image(&shadow, all);

    let area = Rect { left: 0, top: 0, right: w, bottom: h };
    let mut body = Surface::new(w, h)?;
    body.fill(area, c.plain);
    if let Some(g) = glass {
        let (dx, dy) = (g.place.left - l.panel.left, g.place.top - l.panel.top);
        body.image(&g.image, Rect { left: dx, top: dy, right: dx + g.place.width(), bottom: dy + g.place.height() });
        body.fill(area, c.tint);
    }
    // A thin line along the edge, and everything outside the round corners is cut off.
    let mut framed = Surface::new(w, h)?;
    framed.pixels_mut().copy_from_slice(body.pixels());
    framed.fill(area, c.line);
    let line = l.px(1).max(1);
    let shape = |by: i32| { let mut s = Surface::new(w, h)?; s.round_rect(Rect { left: by, top: by, right: w - by, bottom: h - by }, radius - by, Color(0xFFFF_FFFF)); Some(s) };
    let (outer, inner) = (shape(0)?, shape(line)?);
    let shapes = outer.pixels().as_chunks::<4>().0.iter().zip(inner.pixels().as_chunks::<4>().0);
    for ((p, f), (o, i)) in body.pixels_mut().as_chunks_mut::<4>().0.iter_mut().zip(framed.pixels().as_chunks::<4>().0).zip(shapes) {
        let (o, i) = (o[3] as u32, i[3] as u32);
        for (p, f) in p.iter_mut().zip(f) { *p = ((*p as u32 * i + *f as u32 * (255 - i)) / 255 * o / 255) as u8 }
    }
    s.image(&picture(&body), inside);
    Some(s)
}

/// The whole picture: the row, the light behind icon number `at`, and its name.
fn panel(s: &Shown, icons: &[Option<&Image>], at: usize, name: &str) -> Option<Surface> {
    let (l, c) = (&s.layout, colors(s.dark));
    let (w, h) = s.empty.size();
    let mut out = Surface::new(w, h)?;
    out.pixels_mut().copy_from_slice(s.empty.pixels());

    let chosen = l.cell(at);
    out.round_rect(chosen, chosen.width() / 6, c.light);
    for (i, icon) in icons.iter().enumerate() {
        let (cell, edge) = (l.cell(i), (side(l.icon) - l.icon) / 2);
        let place = Rect { left: cell.left + edge, top: cell.top + edge, right: cell.left + edge + l.icon, bottom: cell.top + edge + l.icon };
        match icon { Some(icon) => out.image(icon, place), None => out.round_rect(place, l.icon / 5, c.tile) }
    }

    // The name may be wider than its icon, but it stays inside the panel.
    let font = Font::new("Segoe UI", l.px(15), 600);
    let (panel, gap) = (l.inside(), l.px(PADDING) * 2 / 3);
    let most = panel.width() - 2 * gap;
    let height = l.px(LABEL);
    // The width of a text does not depend on the surface it is measured with.
    let width = (Surface::new(1, 1)?.text(Rect { left: 0, top: 0, right: most, bottom: height }, name, &font, c.ink, Align::Left) + 2).min(most);
    let left = (chosen.left + (chosen.width() - width) / 2).clamp(panel.left + gap, panel.right - gap - width);
    out.text(Rect { left, top: chosen.bottom, right: left + width, bottom: chosen.bottom + height }, name, &font, c.ink, Align::Centre);
    Some(out)
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::RECT;
    use windows::Win32::System::StationsAndDesktops::*;
    use windows::core::PCWSTR;

    fn monitor(left: i32, top: i32, w: i32, h: i32, dpi: u32) -> Monitor { let rect = Rect { left, top, right: left + w, bottom: top + h }; Monitor { handle: 1, rect, work: Rect { bottom: rect.bottom - 48, ..rect }, dpi, primary: left == 0 } }
    const WIDE: Monitor = Monitor { handle: 1, rect: Rect { left: 0, top: 0, right: 3440, bottom: 1440 }, work: Rect { left: 0, top: 0, right: 3440, bottom: 1380 }, dpi: 120, primary: true };
    fn app(key: &str, name: &str) -> App { App { key: AppKey(key.into()), name: name.into(), exe: "".into(), pid: 1, windows: vec![], hung: false, higher: false } }
    /// One app per letter.
    fn row(keys: &str) -> Vec<App> { keys.chars().map(|c| app(&c.to_string(), &format!("App {c}"))).collect() }
    fn plain(px: i32, colour: u32) -> Image { Image { w: px as u32, h: px as u32, bgra: colour.to_le_bytes().repeat((px * px) as usize) } }
    fn at(s: &Surface, x: i32, y: i32) -> [u8; 4] { let i = ((y * s.size().0 + x) * 4) as usize; s.pixels()[i..i + 4].try_into().unwrap() }
    /// On a desktop that is never shown, because the panel appears.
    fn off_screen(f: impl FnOnce() + Send + 'static) {
        static N: AtomicU32 = AtomicU32::new(0);
        std::thread::spawn(move || unsafe {
            let name = mbw_win::wide(&format!("mbw.switcher.{}.{}", std::process::id(), N.fetch_add(1, Relaxed)));
            SetThreadDesktop(CreateDesktopW(PCWSTR(name.as_ptr()), PCWSTR::null(), None, DESKTOP_CONTROL_FLAGS(0), 0x1000_0000, None).unwrap()).unwrap(); f()
        }).join().unwrap();
    }
    fn switcher() -> Switcher { Switcher::with(|_, px| Some(plain(px, 0xFF00_80FF))).unwrap() }
    fn chosen(s: &Switcher) -> &str { s.selected().map_or("", |a| &a.key.0) }
    fn keys(s: &Switcher) -> String { s.apps.iter().map(|a| a.key.0.as_str()).collect() }

    // ---- Selection ----

    #[test] fn the_first_tab_selects_the_second_app() {
        let mut s = switcher(); assert!(!s.is_open()); assert_eq!(chosen(&s), "");
        for (apps, back, want) in [("ABC", false, "B"), ("ABC", true, "C"), ("AB", false, "B"), ("AB", true, "B"), ("A", false, "A"), ("A", true, "A")] { s.open(row(apps), back); assert!(s.is_open()); assert_eq!(chosen(&s), want, "{apps} {back}") }
        s.open(vec![], false); assert!(!s.is_open(), "an old row must not stay"); assert_eq!(chosen(&s), "");
        for back in [true, false] { s.step(back, false); s.update(row("AB")); assert!(!s.is_open()) }
    }
    #[test] fn the_row_wraps_but_a_held_key_stops_at_its_end() {
        let mut s = switcher(); s.open(row("ABC"), false);
        let walk = |s: &mut Switcher, back, repeat| (0..5).map(|_| { s.step(back, repeat); chosen(s).to_owned() }).collect::<String>();
        assert_eq!(walk(&mut s, false, false), "CABCA"); assert_eq!(walk(&mut s, true, false), "CBACB"); assert_eq!(walk(&mut s, false, true), "CCCCC"); assert_eq!(walk(&mut s, true, true), "BAAAA");
        s.open(row("A"), false); assert_eq!(walk(&mut s, false, false) + &walk(&mut s, true, true), "AAAAAAAAAA");
    }
    #[test] fn a_change_of_the_apps_keeps_the_selection_and_the_places() {
        let mut s = switcher(); s.open(row("ABCD"), false); s.step(false, false); assert_eq!(chosen(&s), "C");
        s.update(row("DCBA")); assert_eq!((keys(&s).as_str(), chosen(&s)), ("ABCD", "C")); s.update(row("XCDA")); assert_eq!((keys(&s).as_str(), chosen(&s)), ("ACDX", "C"));
        s.update(row("ADX")); assert_eq!((keys(&s).as_str(), chosen(&s)), ("ADX", "D"), "the next one takes its place"); s.step(false, false); s.update(row("AD")); assert_eq!(chosen(&s), "D", "it was the last one");
        let mut windows = row("AD"); windows[1].windows = vec![Win(7)]; s.update(windows); assert_eq!(s.selected().unwrap().windows, [Win(7)]); s.update(vec![]); assert!(!s.is_open());
    }
    #[test] fn a_long_row_scrolls_only_as_far_as_it_must() {
        for apps in 1..40usize { for cells in 1..=apps { let mut first = 0; for selected in (0..apps).chain((0..apps).rev()).chain([apps - 1, 0, apps / 2]) {
            let new = scrolled(first, selected, cells, apps); assert!(new <= selected && selected < new + cells && new + cells <= apps);
            if (first..first + cells).contains(&selected) { assert_eq!(new, first, "it was visible already") } first = new;
        } } }
        assert_eq!(scrolled(30, 3, 5, 6), 1, "the row became shorter");
    }

    // ---- Places ----

    #[test] fn the_panel_fits_every_monitor() {
        for m in [WIDE, monitor(-3840, -325, 3840, 2160, 144), monitor(0, 0, 1366, 768, 96), monitor(2560, 300, 1080, 1920, 192), monitor(0, 0, 640, 480, 96)] { for n in 1..=80 {
            let l = Layout::new(n, &m); let (p, w) = (l.panel, l.window()); assert!(p.left >= m.work.left && p.right <= m.work.right && p.top >= m.rect.top && p.bottom <= m.rect.bottom, "{n} on {m:?}: {l:?}");
            assert!(((p.left + p.right) - (m.rect.left + m.rect.right)).abs() <= 1 && ((p.top + p.bottom) - (m.rect.top + m.rect.bottom)).abs() <= 1, "not in the middle");
            assert!((scaled(SMALLEST_ICON, m.dpi)..=scaled(ICON, m.dpi)).contains(&l.icon) && (1..=n).contains(&l.cells)); if l.cells < n { assert_eq!(l.icon, scaled(SMALLEST_ICON, m.dpi), "smaller icons first, then scrolling") }
            let i = l.inside(); assert_eq!((i.width(), i.height(), i.left + w.left, i.top + w.top), (p.width(), p.height(), p.left, p.top)); for c in 0..l.cells { let c = l.cell(c); assert_eq!(i.intersect(&c), Some(c)); assert_eq!(c.width(), c.height()) }
            assert_eq!(l.cell(l.cells - 1).right + l.px(PADDING), i.right); if l.cells > 1 { assert_eq!(l.cell(0).right, l.cell(1).left) }
        } }
        let l = Layout::new(5, &WIDE); assert_eq!((l.icon, l.cells), (130, 5)); assert!(Layout::new(26, &WIDE).icon < 130);
    }
    #[test] fn a_place_in_a_message_can_be_negative() { assert_eq!(position(0xFFFF_FFFFu32 as i32 as isize), Point { x: -1, y: -1 }); assert_eq!(position((300 << 16 | 5) as isize), Point { x: 5, y: 300 }); assert_eq!(position(((-7i32) << 16 | 9) as isize), Point { x: 9, y: -7 }) }

    // ---- Drawing ----

    #[test] fn blurring_keeps_a_plain_colour_and_spreads_a_spot() {
        for (w, h) in [(1, 1), (1, 9), (40, 1), (33, 20)] { let mut i = Image { w, h, bgra: [9, 90, 200, 255].repeat((w * h) as usize) }; let before = i.bgra.clone(); blur(&mut i, 4); assert_eq!(i.bgra, before) }
        let mut i = plain(41, 0xFF00_0000); i.bgra[(20 * 41 + 20) * 4] = 255; blur(&mut i, 2); let v = |x: usize, y: usize| i.bgra[(y * 41 + x) * 4] as i32;
        assert!(v(20, 20) < 20 && v(20, 20) >= v(22, 20) && v(20, 20) > 0 && v(30, 20) == 0); assert_eq!(v(18, 20), v(22, 20)); assert_eq!(v(20, 18), v(20, 22)); blur(&mut Image::default(), 3);
    }
    fn shown(n: usize, m: Monitor, dark: bool, glass: Option<Glass>) -> Shown { let layout = Layout::new(n, &m); let empty = empty_panel(&layout, glass.as_ref(), dark).unwrap(); Shown { monitor: m, dark, glass, layout, empty } }
    #[test] fn the_panel_is_solid_with_round_corners_and_a_shadow() {
        for (m, dark) in [(WIDE, true), (WIDE, false), (monitor(-3840, 0, 3840, 2160, 144), true), (monitor(0, 0, 1366, 768, 96), false)] { for frosted in [true, false] {
            let middle = m.rect.top + m.rect.height() / 2; let place = Rect { top: middle - 350, bottom: middle + 350, ..m.rect }; let mut screen = Surface::new(place.width(), 700).unwrap(); screen.fill(Rect { left: 0, top: 0, right: place.width(), bottom: 700 }, Color(0xFF80_8080));
            let s = shown(3, m, dark, frosted.then(|| Glass::from(&screen, place, m.dpi).unwrap())); let (i, (w, h)) = (s.layout.inside(), s.empty.size());
            for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] { assert!(at(&s.empty, x, y)[3] < 8, "the window ends hard") }
            for (x, y) in [(i.left, i.top), (i.right - 1, i.top), (i.left, i.bottom - 1), (i.right - 1, i.bottom - 1)] { assert!(at(&s.empty, x, y)[3] < 200, "a sharp corner") }
            for (x, y) in [(w / 2, i.top), (w / 2, i.bottom - 1), (i.left, h / 2), (i.right - 1, h / 2), (w / 2, h / 2)] { assert_eq!(at(&s.empty, x, y)[3], 255) }
            assert!((20..200).contains(&at(&s.empty, w / 2, i.bottom + 2)[3]), "no shadow"); let middle = at(&s.empty, w / 2, h / 2)[1]; assert_eq!(middle < 128, dark, "{middle}"); assert_ne!(at(&s.empty, w / 2, i.top), at(&s.empty, w / 2, i.top + 5), "no line at the edge");
        } }
    }
    #[test] fn the_glass_shows_what_is_behind_the_panel() {
        let m = monitor(-3840, -325, 3840, 2160, 144); let place = Rect { top: 500, bottom: 1000, ..m.rect }; let mut screen = Surface::new(3840, 500).unwrap();
        for (left, c) in [(0, 0xFFFF_0000), (1920, 0xFF00_00FF)] { screen.fill(Rect { left, top: 0, right: left + 1920, bottom: 500 }, Color(c)) }
        for n in [1, 4, 40] { let s = shown(n, m, true, Glass::from(&screen, place, 144)); let (i, y) = (s.layout.inside(), s.empty.size().1 / 2); let (l, r) = (at(&s.empty, i.left + 20, y), at(&s.empty, i.right - 20, y)); assert!(l[2] > l[0] + 20 && r[0] > r[2] + 20, "{n}: {l:?} {r:?}") }
    }
    #[test] fn the_selected_icon_has_a_light_and_a_name() {
        for dark in [true, false] { for m in [WIDE, monitor(0, 0, 1366, 768, 96)] {
            let s = shown(4, m, dark, None); let icon = plain(s.layout.icon, 0xFF00_80FF); let icons = [Some(&icon), Some(&icon), None, Some(&icon)];
            let ink = |out: &Surface, x: i32| { let c = s.layout.cell(0); (c.bottom..c.bottom + s.layout.px(LABEL)).filter(|y| at(out, x, *y) != at(&s.empty, x, *y)).count() };
            for chosen in 0..4 { for name in ["Paint", "A name that is much too long for the icon but still fits into the panel", &"Endless ".repeat(40), ""] {
                let out = panel(&s, &icons, chosen, name).unwrap(); let i = s.layout.inside();
                for k in 0..4 { let c = s.layout.cell(k); let side = (c.left + 3, c.top + c.height() / 2); assert_eq!(at(&out, side.0, side.1) != at(&s.empty, side.0, side.1), k == chosen, "light {k}");
                    let middle = at(&out, c.left + c.width() / 2, c.top + c.height() / 2); if k == 2 { assert_ne!(middle, at(&s.empty, c.left + c.width() / 2, c.top + c.height() / 2), "no tile") } else { assert_eq!(middle, [0xFF, 0x80, 0, 0xFF]) } }
                let used: Vec<i32> = (0..out.size().0).filter(|x| ink(&out, *x) > 0).collect(); assert_eq!(used.is_empty(), name.is_empty());
                if let (Some(l), Some(r)) = (used.first(), used.last()) { assert!(*l > i.left + 5 && *r < i.right - 5, "outside: {l} {r}"); if name == "Paint" { let c = s.layout.cell(chosen); assert!(((l + r) - (c.left + c.right)).abs() <= 6, "not below its icon") } }
            } }
        } }
    }

    // ---- Icons ----

    #[test] fn icons_are_loaded_once_by_another_thread() {
        static LOADED: AtomicU32 = AtomicU32::new(0); static HERE: std::sync::Mutex<Vec<std::thread::ThreadId>> = std::sync::Mutex::new(vec![]);
        let mut i = Icons::new(|a, px| { LOADED.fetch_add(1, Relaxed); HERE.lock().unwrap().push(std::thread::current().id()); (a.key.0 != "B").then(|| plain(px, 0xFFFF_FFFF)) }); let (abc, key) = (row("ABC"), |k: &str| AppKey(k.into()));
        let all = |i: &mut Icons| { let end = Instant::now() + Duration::from_secs(9); let mut news = false; while !i.waiting.is_empty() { assert!(Instant::now() < end); news |= i.collect(); std::thread::sleep(Duration::from_millis(1)) } news };
        i.want(&abc, 32); assert_eq!(i.waiting.len(), 3); i.want(&abc, 32); assert!(all(&mut i)); assert_eq!(LOADED.load(Relaxed), 3); assert!(!i.collect());
        assert_eq!(i.get(&key("A")).unwrap().w, 32); assert!(i.get(&key("B")).is_none() && i.get(&key("X")).is_none()); i.want(&abc, 32); assert!(i.waiting.is_empty(), "one without a picture is not tried for ever");
        // Another monitor: the old size stays until the new one is there.
        i.want(&abc[..1], 48); assert_eq!(i.get(&key("A")).unwrap().w, 32); all(&mut i); assert_eq!(i.get(&key("A")).unwrap().w, 48); assert_eq!(i.get(&key("C")).unwrap().w, 32); assert_eq!(LOADED.load(Relaxed), 4);
        i.forget_all_but(&abc[2..]); assert!(i.get(&key("A")).is_none() && i.get(&key("C")).is_some()); assert!(!HERE.lock().unwrap().contains(&std::thread::current().id()));
    }

    // ---- The window ----

    #[test] fn the_window_appears_follows_the_mouse_and_goes_away() {
        off_screen(|| {
            let mut s = switcher(); let look = |s: &Switcher| unsafe { let mut r = RECT::default(); GetWindowRect(s.w.h(), &mut r).unwrap(); (IsWindowVisible(s.w.h()).as_bool(), Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom }) };
            s.open(row("ABCDE"), false); assert!(!look(&s).0); assert_eq!(s.on_window(s.w, WM_LBUTTONUP, 0, 0), Some(false), "not on the screen yet");
            let before = unsafe { GetForegroundWindow() }; assert_eq!(s.on_window(s.w, WM_TIMER, SHOW, 0), Some(false)); let window = s.shown.as_ref().unwrap().layout.window(); assert_eq!(look(&s), (true, window)); assert_eq!(unsafe { GetForegroundWindow() }, before);
            let style = WINDOW_EX_STYLE(unsafe { GetWindowLongPtrW(s.w.h(), GWL_EXSTYLE) } as u32); for x in [WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST] { assert!(style.contains(x)) }
            // Icons arrive later.
            let end = Instant::now() + Duration::from_secs(9); while !s.icons.waiting.is_empty() { assert!(Instant::now() < end); assert_eq!(s.on_window(s.w, WM_TIMER, ICONS, 0), Some(false)); std::thread::sleep(Duration::from_millis(1)) } assert!(s.icons.get(&AppKey("E".into())).is_some());
            // The panel appeared under a pointer that lies still. Only a real movement selects.
            let over = |s: &Switcher, i: usize, dx: i32| { let c = s.shown.as_ref().unwrap().layout.cell(i); (((c.top + 9) << 16) | (c.left + 9 + dx)) as isize };
            let p = over(&s, 3, 0); for _ in 0..3 { assert_eq!(s.on_window(s.w, WM_MOUSEMOVE, 0, p), Some(false)); assert_eq!(chosen(&s), "B") } let p = over(&s, 3, 1); s.on_window(s.w, WM_MOUSEMOVE, 0, p); assert_eq!(chosen(&s), "D");
            s.on_window(s.w, WM_MOUSEMOVE, 0, (5 << 16) | 5); assert_eq!(chosen(&s), "D", "beside the icons"); s.step(false, false); assert_eq!(chosen(&s), "E"); s.on_window(s.w, WM_MOUSEMOVE, 0, (5 << 16) | 5); assert_eq!(chosen(&s), "E");
            // Two apps go, the panel shrinks under the pointer.
            s.update(row("ACE")); let now = s.shown.as_ref().unwrap().layout.window(); assert!(now.width() < window.width()); assert_eq!(look(&s), (true, now)); assert_eq!(s.on_window(s.w, WM_DISPLAYCHANGE, 0, 0), Some(false)); assert_eq!(look(&s), (true, now)); assert_eq!(chosen(&s), "E");
            assert_eq!(s.on_window(s.w, WM_LBUTTONUP, 0, (5 << 16) | 5), Some(false)); let p = over(&s, 0, 0); assert_eq!(s.on_window(s.w, WM_LBUTTONUP, 0, p), Some(true)); assert_eq!(chosen(&s), "A");
            assert_eq!(s.on_window(Win(1), WM_TIMER, SHOW, 0), None); assert_eq!(s.on_window(s.w, WM_PAINT, 0, 0), None);
            s.close(); assert!(!look(&s).0 && !s.is_open() && s.shown.is_none()); s.on_window(s.w, WM_TIMER, SHOW, 0); s.on_window(s.w, WM_DISPLAYCHANGE, 0, 0); assert!(!look(&s).0, "a late timer");
        });
    }

    /// Not a check: writes pictures into the folder MBW_LOOK, to be looked at. The background and the apps are made up.
    #[test] #[ignore] fn look() {
        let dir = std::path::PathBuf::from(std::env::var("MBW_LOOK").unwrap());
        let known = [("explorer.exe", "File Explorer"), ("System32/mspaint.exe", "Paint"), ("regedit.exe", "Registry Editor"), ("System32/Taskmgr.exe", "Task Manager"), ("System32/charmap.exe", "Character Map"), ("System32/mmc.exe", "Microsoft Management Console"), ("System32/cmd.exe", "Command Prompt"), ("System32/dxdiag.exe", "DirectX"), ("System32/msinfo32.exe", "System Information")];
        for (file, dpi, n, at, dark, frosted) in [("dark", 120, 6, 1, true, true), ("light", 120, 6, 1, false, true), ("one", 120, 1, 0, true, true), ("plain", 144, 4, 3, true, false), ("plain-light", 96, 4, 0, false, false), ("many", 120, 26, 25, true, true), ("full", 120, 60, 30, false, true)] {
            let m = Monitor { dpi, ..WIDE }; let l = Layout::new(n, &m); let win = l.window(); let mut screen = Surface::new(m.rect.width(), 520).unwrap();
            let top = (m.rect.height() - 520) / 2;
            for x in 0..m.rect.width() { let t = x * 255 / m.rect.width(); screen.fill(Rect { left: x, top: 0, right: x + 1, bottom: 520 }, Color(0xFF00_0000 | (t as u32) << 16 | 0x5000 | (255 - t as u32))) }
            for i in 0..12 { screen.fill(Rect { left: 200 + i * 260, top: 60 + i % 3 * 90, right: 380 + i * 260, bottom: 300 + i % 3 * 60 }, Color([0xFFFF_FFFF, 0xFF1E_1E1E, 0xFFF2_B705][i as usize % 3])); screen.text(Rect { left: 210 + i * 260, top: 80, right: 420 + i * 260, bottom: 460 }, "Some text here", &Font::new("Segoe UI", 28, 400), Color(0xFF80_4040), Align::Left); }
            let h = height(scaled(ICON, dpi), dpi); let place = Rect { left: 0, top: (m.rect.height() - h) / 2, right: m.rect.width(), bottom: (m.rect.height() - h) / 2 + h };
            let mut part = Surface::new(place.width(), h).unwrap(); part.image(&picture(&screen), Rect { left: 0, top: top - place.top, right: m.rect.width(), bottom: top - place.top + 520 });
            let t = Instant::now(); let glass = frosted.then(|| Glass::from(&part, place, dpi).unwrap()); let t1 = t.elapsed();
            let empty = empty_panel(&l, glass.as_ref(), dark).unwrap(); let t2 = t.elapsed();
            let icons: Vec<Option<Image>> = (0..l.cells).map(|i| if i == 4 { None } else { apps::icon(&App { exe: std::path::Path::new("C:/Windows").join(known[i % known.len()].0), ..app("x", "") }, l.icon) }).collect();
            let s = Shown { monitor: m, dark, glass, layout: l, empty }; let icons: Vec<_> = icons.iter().map(Option::as_ref).collect();
            let t = Instant::now(); let out = panel(&s, &icons, at.min(l.cells - 1), known[at % known.len()].1).unwrap(); println!("{file}: {l:?}, glass {t1:?}, empty {:?}, draw {:?}", t2 - t1, t.elapsed());
            screen.image(&picture(&out), Rect { left: win.left, top: win.top - top, right: win.right, bottom: win.bottom - top });
            let seen = Rect { left: (win.left - 60).max(0), top: 0, right: (win.right + 60).min(m.rect.width()), bottom: 520 };
            let mut cut = Surface::new(seen.width(), 520).unwrap(); cut.image(&picture(&screen), Rect { left: -seen.left, top: 0, right: m.rect.width() - seen.left, bottom: 520 });
            let rgba: Vec<u8> = cut.pixels().as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]).collect();
            let mut e = png::Encoder::new(std::fs::File::create(dir.join(format!("{file}.png"))).unwrap(), seen.width() as u32, 520); e.set_color(png::ColorType::Rgb); e.write_header().unwrap().write_image_data(&rgba).unwrap();
        }
    }
}
